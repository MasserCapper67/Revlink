//! What the game server answers.
//!
//! Every call gets a reply built from the response message the game's own
//! definitions name, with every required field filled in, which is enough
//! for most screens. The calls that carry a player's cars and results are
//! answered from the local saves instead.

use super::schema::{Schema, fill_required, normalize};
use super::store::{CarRecord, Store, User, card_key};
use prost_reflect::{DeserializeOptions, DynamicMessage, Kind, MessageDescriptor, MethodDescriptor, ReflectMessage, SerializeOptions, Value};
use serde_json::json;

pub struct Api<'a> {
    pub schema: &'a Schema,
    pub store: &'a Store,
}

pub fn to_json(message: &DynamicMessage) -> serde_json::Value {
    message
        .serialize_with_options(serde_json::value::Serializer, &SerializeOptions::new().use_proto_field_name(true))
        .unwrap_or(serde_json::Value::Null)
}

fn from_json(descriptor: &MessageDescriptor, value: &serde_json::Value) -> DynamicMessage {
    let options = DeserializeOptions::new().deny_unknown_fields(false);
    DynamicMessage::deserialize_with_options(descriptor.clone(), value.clone(), &options).unwrap_or_else(|_| DynamicMessage::new(descriptor.clone()))
}

fn text(message: &DynamicMessage, name: &str) -> String {
    message.get_field_by_name(name).and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn number(message: &DynamicMessage, name: &str) -> Option<u32> {
    let field = message.descriptor().get_field_by_name(name)?;
    if !message.has_field(&field) {
        return None;
    }
    message.get_field(&field).as_u32()
}

/// Sets a field if the message has it; a name the game's definitions do
/// not know is ignored rather than fatal.
fn set(message: &mut DynamicMessage, name: &str, value: Value) {
    if message.descriptor().get_field_by_name(name).is_some() {
        message.set_field_by_name(name, value);
    }
}

fn messages(message: &DynamicMessage, name: &str) -> Vec<DynamicMessage> {
    message
        .get_field_by_name(name)
        .and_then(|v| v.as_list().map(|l| l.iter().filter_map(|i| i.as_message().cloned()).collect()))
        .unwrap_or_default()
}

/// Copies every plain field of `source` (and of the result messages inside
/// it) that the car's saved totals also have, under the same name and type.
fn collect_totals(source: &DynamicMessage, totals: &mut DynamicMessage) {
    let target = totals.descriptor();
    for (field, value) in source.fields() {
        if let Some(own) = target.get_field_by_name(field.name()) {
            if !matches!(field.kind(), Kind::Message(_)) && own.kind() == field.kind() && own.is_list() == field.is_list() {
                totals.set_field(&own, value.clone());
            }
        } else if let Value::Message(inner) = value
            && !field.is_list()
        {
            collect_totals(inner, totals);
        }
    }
}

impl Api<'_> {
    fn message(&self, name: &str) -> Option<MessageDescriptor> {
        self.schema.message(&format!("wm.protobuf.{name}"))
    }

    /// The reply to `request`, ready to encode.
    pub fn respond(&self, method: &MethodDescriptor, request: &DynamicMessage) -> DynamicMessage {
        let mut reply = DynamicMessage::new(method.output());
        let handled = match normalize(method.name()).as_str() {
            "loaduser" => self.load_user(request, &mut reply),
            "createuser" => self.create_user(request, &mut reply),
            "createcar" => self.create_car(request, &mut reply),
            "loadcar" => self.load_car(request, &mut reply),
            "savegameresult" | "updatecar" => self.save_car(request),
            _ => None,
        };
        if handled.is_none() {
            reply = DynamicMessage::new(method.output());
        }
        fill_required(&mut reply);
        reply
    }

    fn car_message(&self, record: &CarRecord, user_id: u32) -> Option<DynamicMessage> {
        let mut car = from_json(&self.message("Car")?, &record.car);
        set(&mut car, "car_id", Value::U32(record.car_id));
        set(&mut car, "user_id", Value::U32(user_id));
        Some(car)
    }

    fn load_user(&self, request: &DynamicMessage, reply: &mut DynamicMessage) -> Option<()> {
        // An unknown card gets the default reply: a player without cars,
        // which the game answers with its registration screens.
        let user = self.store.by_card(&text(request, "access_code"))?;
        set(reply, "user_id", Value::U32(user.user_id));
        set(reply, "access_code", Value::String(user.access_code.clone()));
        set(reply, "num_of_owned_cars", Value::U32(user.cars.len() as u32));
        let state = self.message("LoadUserResponse.CarState")?;
        let mut cars = Vec::new();
        for record in &user.cars {
            cars.push(Value::Message(self.car_message(record, user.user_id)?));
        }
        let states = user.cars.iter().map(|_| Value::Message(DynamicMessage::new(state.clone()))).collect();
        set(reply, "cars", Value::List(cars));
        set(reply, "car_states", Value::List(states));
        // One flag per tutorial number.
        let tutorials = self.schema.pool.get_enum_by_name("wm.protobuf.TutorialType")?;
        let count = tutorials.values().map(|v| v.number()).max().unwrap_or(0) as usize + 1;
        let flags = (0..count).map(|n| Value::Bool(user.tutorials.contains(&(n as i32)))).collect();
        set(reply, "tutorials", Value::List(flags));
        Some(())
    }

    fn create_user(&self, request: &DynamicMessage, reply: &mut DynamicMessage) -> Option<()> {
        let code = text(request, "access_code");
        card_key(&code)?;
        let user = match self.store.by_card(&code) {
            Some(user) => user,
            None => User { access_code: code.clone(), chip_id: text(request, "card_chip_id"), user_id: self.store.new_id(), ..Default::default() },
        };
        self.store.save(&user).ok()?;
        set(reply, "user_id", Value::U32(user.user_id));
        set(reply, "access_code", Value::String(code));
        Some(())
    }

    fn create_car(&self, request: &DynamicMessage, reply: &mut DynamicMessage) -> Option<()> {
        let code = text(request, "access_code");
        let known = number(request, "user_id").and_then(|id| self.store.by_user(id)).or_else(|| self.store.by_card(&code));
        let mut user = match known {
            Some(user) => user,
            None => {
                card_key(&code)?;
                User { access_code: code, chip_id: text(request, "card_chip_id"), user_id: self.store.new_id(), ..Default::default() }
            }
        };
        let car = request.get_field_by_name("car")?.as_message()?.clone();
        // The first settings a new car has: what the game itself uses.
        let mut setting = DynamicMessage::new(self.message("CarSetting")?);
        set(&mut setting, "view", Value::Bool(true));
        set(&mut setting, "navigation_map", Value::Bool(true));
        set(&mut setting, "volume", Value::U32(2));
        let transmission = request.get_field_by_name("transmission").and_then(|v| v.as_bool()).unwrap_or(false);
        set(&mut setting, "transmission", Value::Bool(transmission));
        let car_id = self.store.new_id();
        if let Some(old) = number(request, "deleted_car_id") {
            user.cars.retain(|c| c.car_id != old);
        }
        user.cars.push(CarRecord { car_id, car: to_json(&car), setting: to_json(&setting), state: json!({}), items: Vec::new() });
        self.store.save(&user).ok()?;
        set(reply, "user_id", Value::U32(user.user_id));
        set(reply, "car_id", Value::U32(car_id));
        set(reply, "access_code", Value::String(user.access_code));
        Some(())
    }

    fn load_car(&self, request: &DynamicMessage, reply: &mut DynamicMessage) -> Option<()> {
        let car_id = number(request, "car_id")?;
        let user = self.store.by_car(car_id)?;
        let record = user.cars.iter().find(|c| c.car_id == car_id)?;
        let mut answer = from_json(&reply.descriptor(), &record.state);
        set(&mut answer, "car", Value::Message(self.car_message(record, user.user_id)?));
        let mut setting = from_json(&self.message("CarSetting")?, &record.setting);
        set(&mut setting, "car_id", Value::U32(car_id));
        set(&mut answer, "setting", Value::Message(setting));
        let items = self.message("CarItem")?;
        set(&mut answer, "owned_items", Value::List(record.items.iter().map(|i| Value::Message(from_json(&items, i))).collect()));
        *reply = answer;
        Some(())
    }

    /// `SaveGameResult` and `UpdateCar`: both carry the car's new state.
    fn save_car(&self, request: &DynamicMessage) -> Option<()> {
        let car_id = number(request, "car_id")?;
        let mut user = self.store.by_car(car_id)?;
        let record = user.car_mut(car_id)?;
        if let Some(sent) = request.get_field_by_name("car").and_then(|v| v.as_message().cloned()) {
            let mut stored = from_json(&sent.descriptor(), &record.car);
            for (field, value) in sent.fields() {
                stored.set_field(&field, value.clone());
            }
            record.car = to_json(&stored);
        }
        if let Some(sent) = request.get_field_by_name("setting").and_then(|v| v.as_message().cloned()) {
            let mut stored = from_json(&sent.descriptor(), &record.setting);
            for (field, value) in sent.fields() {
                stored.set_field(&field, value.clone());
            }
            record.setting = to_json(&stored);
        }
        let mut totals = from_json(&self.message("LoadCarResponse")?, &record.state);
        collect_totals(request, &mut totals);
        record.state = to_json(&totals);
        for item in messages(request, "earned_items") {
            let key = |m: &DynamicMessage| (number(m, "category"), number(m, "item_id"));
            let json = to_json(&item);
            let items = self.message("CarItem")?;
            match record.items.iter().position(|i| key(&from_json(&items, i)) == key(&item)) {
                Some(at) => record.items[at] = json,
                None => record.items.push(json),
            }
        }
        if let Some(confirmed) = request.get_field_by_name("confirmed_tutorials").and_then(|v| v.as_list().map(<[Value]>::to_vec)) {
            for tutorial in confirmed.iter().filter_map(Value::as_enum_number) {
                if !user.tutorials.contains(&tutorial) {
                    user.tutorials.push(tutorial);
                }
            }
        }
        self.store.save(&user).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    /// The game's own executable, when this machine has it.
    fn real_schema() -> Option<Schema> {
        let exe = std::env::var_os("REVLINK_WM_EXE").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../games/WanganMaximumTune6RR/wmn6r.exe")
        });
        Schema::from_exe(&exe).ok()
    }

    fn request(schema: &Schema, call: &str, fill: impl FnOnce(&mut DynamicMessage)) -> (MethodDescriptor, DynamicMessage) {
        let method = schema.method(call).unwrap().clone();
        let mut message = DynamicMessage::new(method.input());
        fill(&mut message);
        (method, message)
    }

    #[test]
    fn a_new_card_plays_saves_and_comes_back() {
        let Some(schema) = real_schema() else { return };
        assert!(schema.method("load_user").is_some() && schema.method("save_game_result").is_some());
        let dir = std::env::temp_dir().join(format!("revlink-wmapi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let api = Api { schema: &schema, store: &store };
        let code = "30764352518498791337";

        // Unknown card: no cars.
        let (method, message) = request(&schema, "load_user", |m| set(m, "access_code", Value::String(code.into())));
        let reply = api.respond(&method, &message);
        assert_eq!(reply.get_field_by_name("num_of_owned_cars").unwrap().as_u32(), Some(0));

        // Registration creates the player and the car.
        let (method, message) = request(&schema, "create_car", |m| {
            set(m, "access_code", Value::String(code.into()));
            set(m, "card_chip_id", Value::String("CHIP".into()));
            let mut car = DynamicMessage::new(m.descriptor().get_field_by_name("car").and_then(|f| f.kind().as_message().cloned()).unwrap());
            set(&mut car, "name", Value::String("TEST".into()));
            set(&mut car, "model", Value::U32(8));
            set(m, "car", Value::Message(car));
        });
        let reply = api.respond(&method, &message);
        let car_id = reply.get_field_by_name("car_id").unwrap().as_u32().unwrap();
        let user_id = reply.get_field_by_name("user_id").unwrap().as_u32().unwrap();
        assert!(car_id != 0 && user_id != 0);

        // A result with totals, items and a settings change.
        let (method, message) = request(&schema, "save_game_result", |m| {
            set(m, "car_id", Value::U32(car_id));
            set(m, "play_count", Value::U32(3));
            set(m, "odometer", Value::U32(42));
            let story = m.descriptor().get_field_by_name("st_result").and_then(|f| f.kind().as_message().cloned()).unwrap();
            let mut result = DynamicMessage::new(story);
            set(&mut result, "st_play_count", Value::U32(7));
            set(&mut result, "tuning_point", Value::U32(60));
            set(m, "st_result", Value::Message(result));
            let mut setting = DynamicMessage::new(m.descriptor().get_field_by_name("setting").and_then(|f| f.kind().as_message().cloned()).unwrap());
            set(&mut setting, "volume", Value::U32(5));
            set(m, "setting", Value::Message(setting));
        });
        api.respond(&method, &message);

        // Next session: the card brings the car back with everything.
        let (method, message) = request(&schema, "load_user", |m| set(m, "access_code", Value::String(code.into())));
        let reply = api.respond(&method, &message);
        assert_eq!(reply.get_field_by_name("num_of_owned_cars").unwrap().as_u32(), Some(1));
        assert_eq!(reply.get_field_by_name("user_id").unwrap().as_u32(), Some(user_id));
        let (method, message) = request(&schema, "load_car", |m| set(m, "car_id", Value::U32(car_id)));
        let reply = api.respond(&method, &message);
        let number = |name: &str| reply.get_field_by_name(name).unwrap().as_u32().unwrap();
        assert_eq!((number("play_count"), number("odometer"), number("st_play_count"), number("tuning_point")), (3, 42, 7, 60));
        let car = reply.get_field_by_name("car").unwrap().as_message().unwrap().clone();
        assert_eq!(car.get_field_by_name("name").unwrap().as_str(), Some("TEST"));
        assert_eq!(car.get_field_by_name("car_id").unwrap().as_u32(), Some(car_id));
        let setting = reply.get_field_by_name("setting").unwrap().as_message().unwrap().clone();
        assert_eq!(setting.get_field_by_name("volume").unwrap().as_u32(), Some(5));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn calls_without_saves_get_complete_defaults() {
        let Some(schema) = real_schema() else { return };
        let dir = std::env::temp_dir().join(format!("revlink-wmapi-defaults-{}", std::process::id()));
        let store = Store::open(&dir).unwrap();
        let api = Api { schema: &schema, store: &store };
        for call in ["register_system_info", "place_list", "file_list", "ranking", "crown_list", "load_drive_information"] {
            let (method, message) = request(&schema, call, |_| {});
            let reply = api.respond(&method, &message);
            // Re-reading what was encoded proves it is well formed.
            let bytes = reply.encode_to_vec();
            DynamicMessage::decode(method.output(), bytes.as_slice()).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

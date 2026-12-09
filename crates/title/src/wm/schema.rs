//! The message definitions of the game server protocol.
//!
//! The game carries its own protobuf schema: every `.proto` file it was
//! built with sits in the executable as a serialized `FileDescriptorProto`.
//! This module finds them there at run time, so nothing of the game's
//! protocol is copied into this repository; the definitions only ever come
//! from the copy of the game the player owns.

use prost::Message;
use prost_reflect::{Cardinality, DescriptorPool, DynamicMessage, MethodDescriptor, ReflectMessage, Value};
use prost_types::FileDescriptorProto;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum SchemaError {
    #[error("{path}: {source}")]
    Io { path: std::path::PathBuf, source: std::io::Error },
    #[error("no protobuf definitions found in the game executable")]
    NotFound,
}

pub struct Schema {
    pub pool: DescriptorPool,
    methods: HashMap<String, MethodDescriptor>,
}

fn varint(data: &[u8], at: &mut usize) -> Option<u64> {
    let (mut value, mut shift) = (0u64, 0);
    loop {
        let byte = *data.get(*at)?;
        *at += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte < 0x80 {
            return Some(value);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// How far a run of length-delimited `FileDescriptorProto` fields reaches
/// from `start`.
fn descriptor_end(data: &[u8], start: usize) -> usize {
    let (mut at, mut end) = (start, start);
    while let Some(tag) = varint(data, &mut at) {
        // Every field of a file descriptor that matters here is a
        // length-delimited one with a small field number.
        if tag & 7 != 2 || !(1..=12).contains(&(tag >> 3)) {
            break;
        }
        let Some(len) = varint(data, &mut at) else { break };
        let Some(next) = at.checked_add(len as usize).filter(|n| *n <= data.len()) else { break };
        at = next;
        end = next;
    }
    end
}

/// Every file descriptor found in `data`, in order of appearance.
pub fn find_descriptors(data: &[u8]) -> Vec<FileDescriptorProto> {
    let mut found: Vec<FileDescriptorProto> = Vec::new();
    let mut seen = HashSet::new();
    let mut position = 0;
    while let Some(offset) = data[position..].iter().position(|b| *b == 0x0A) {
        let start = position + offset;
        position = start + 1;
        // Field 1 is the file name: `0a <len> <name>.proto`.
        let Some(&len) = data.get(start + 1) else { break };
        let len = len as usize;
        let Some(name) = data.get(start + 2..start + 2 + len) else { continue };
        if !(4..=64).contains(&len) || !name.ends_with(b".proto") || !name.iter().all(|b| b.is_ascii_alphanumeric() || b"_/.".contains(b)) {
            continue;
        }
        let end = descriptor_end(data, start);
        let Ok(file) = FileDescriptorProto::decode(&data[start..end]) else { continue };
        if seen.insert(file.name().to_owned()) {
            found.push(file);
            // Skip the bytes just consumed.
            position = position.max(end);
        }
    }
    found
}

/// `LoadUser`, `load_user` and `loaduser` are the same name.
pub fn normalize(name: &str) -> String {
    name.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect()
}

impl Schema {
    pub fn from_exe(path: &Path) -> Result<Schema, SchemaError> {
        let data = std::fs::read(path).map_err(|source| SchemaError::Io { path: path.to_owned(), source })?;
        Schema::from_bytes(&data)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Schema, SchemaError> {
        let mut pending = find_descriptors(data);
        let mut pool = DescriptorPool::new();
        // Files may only be added after what they import; keep going until
        // a pass adds nothing (files that never fit are left out).
        loop {
            let before = pending.len();
            pending.retain(|file| pool.add_file_descriptor_proto(file.clone()).is_err());
            if pending.is_empty() || pending.len() == before {
                break;
            }
        }
        let mut methods = HashMap::new();
        for service in pool.services() {
            for method in service.methods() {
                methods.insert(normalize(method.name()), method);
            }
        }
        if methods.is_empty() {
            return Err(SchemaError::NotFound);
        }
        Ok(Schema { pool, methods })
    }

    /// The call named like the last part of a request path.
    pub fn method(&self, path_name: &str) -> Option<&MethodDescriptor> {
        self.methods.get(&normalize(path_name))
    }

    pub fn message(&self, full_name: &str) -> Option<prost_reflect::MessageDescriptor> {
        self.pool.get_message_by_name(full_name)
    }
}

/// Fills every required field that is still unset (numbers 0, text empty,
/// enums their first value, messages recursively): the game's decoder
/// rejects a message that lacks one.
pub fn fill_required(message: &mut DynamicMessage) {
    let descriptor = message.descriptor();
    for field in descriptor.fields() {
        if field.cardinality() == Cardinality::Required && !message.has_field(&field) {
            message.set_field(&field, Value::default_value_for_field(&field));
        }
        if field.is_map() || !message.has_field(&field) {
            continue;
        }
        match message.get_field_mut(&field) {
            Value::Message(inner) => fill_required(inner),
            Value::List(items) => {
                for item in items {
                    if let Value::Message(inner) = item {
                        fill_required(inner);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use prost_types::field_descriptor_proto::{Label, Type};
    use prost_types::{DescriptorProto, EnumDescriptorProto, EnumValueDescriptorProto, FieldDescriptorProto, MethodDescriptorProto, ServiceDescriptorProto};

    fn field(name: &str, number: i32, label: Label, kind: Type, type_name: Option<&str>) -> FieldDescriptorProto {
        FieldDescriptorProto {
            name: Some(name.into()),
            number: Some(number),
            label: Some(label as i32),
            r#type: Some(kind as i32),
            type_name: type_name.map(Into::into),
            ..Default::default()
        }
    }

    /// A small file in the shape the game's own definitions have.
    pub(crate) fn sample_file() -> FileDescriptorProto {
        FileDescriptorProto {
            name: Some("sample.proto".into()),
            package: Some("wm.protobuf".into()),
            message_type: vec![
                DescriptorProto {
                    name: Some("Inner".into()),
                    field: vec![field("value", 1, Label::Required, Type::Uint32, None)],
                    ..Default::default()
                },
                DescriptorProto {
                    name: Some("PingRequest".into()),
                    field: vec![field("text", 1, Label::Optional, Type::String, None)],
                    ..Default::default()
                },
                DescriptorProto {
                    name: Some("PingResponse".into()),
                    field: vec![
                        field("error", 1, Label::Required, Type::Enum, Some(".wm.protobuf.Code")),
                        field("inner", 2, Label::Required, Type::Message, Some(".wm.protobuf.Inner")),
                        field("name", 3, Label::Required, Type::String, None),
                        field("more", 4, Label::Repeated, Type::Message, Some(".wm.protobuf.Inner")),
                    ],
                    ..Default::default()
                },
            ],
            enum_type: vec![EnumDescriptorProto {
                name: Some("Code".into()),
                value: vec![
                    EnumValueDescriptorProto { name: Some("OK".into()), number: Some(0), ..Default::default() },
                    EnumValueDescriptorProto { name: Some("BAD".into()), number: Some(5), ..Default::default() },
                ],
                ..Default::default()
            }],
            service: vec![ServiceDescriptorProto {
                name: Some("Rpc".into()),
                method: vec![MethodDescriptorProto {
                    name: Some("PingIt".into()),
                    input_type: Some(".wm.protobuf.PingRequest".into()),
                    output_type: Some(".wm.protobuf.PingResponse".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            syntax: None,
            ..Default::default()
        }
    }

    pub(crate) fn sample_schema() -> Schema {
        let mut data = vec![0x0A, 0xFF, 0x00, 0x0A, 0x05, b'a', b'b'];
        data.extend(sample_file().encode_to_vec());
        data.extend([0x0A, 0x01, 0x02]);
        Schema::from_bytes(&data).unwrap()
    }

    #[test]
    fn finds_descriptors_between_other_bytes() {
        let mut data = vec![0u8, 0x0A, 0x03, 1, 2, 3, 0x0A];
        data.extend(sample_file().encode_to_vec());
        data.extend([9, 9, 9, 0x0A, 0x40]);
        let files = find_descriptors(&data);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name(), "sample.proto");
        assert_eq!(files[0].message_type.len(), 3);
    }

    #[test]
    fn methods_match_by_any_spelling() {
        let schema = sample_schema();
        assert_eq!(schema.method("ping_it").unwrap().name(), "PingIt");
        assert_eq!(schema.method("PingIt").unwrap().name(), "PingIt");
        assert!(schema.method("nothing").is_none());
        assert!(Schema::from_bytes(b"not a game").is_err());
    }

    #[test]
    fn required_fields_are_filled_in_depth() {
        let schema = sample_schema();
        let method = schema.method("ping_it").unwrap();
        let mut reply = DynamicMessage::new(method.output());
        // One list item that lacks its required field too.
        reply.get_field_by_name_mut("more").unwrap().as_list_mut().unwrap().push(Value::Message(DynamicMessage::new(schema.message("wm.protobuf.Inner").unwrap())));
        fill_required(&mut reply);
        let bytes = reply.encode_to_vec();
        let back = DynamicMessage::decode(method.output(), bytes.as_slice()).unwrap();
        for name in ["error", "inner", "name"] {
            assert!(back.has_field_by_name(name), "{name} missing");
        }
        let more = back.get_field_by_name("more").unwrap();
        assert!(more.as_list().unwrap()[0].as_message().unwrap().has_field_by_name("value"));
    }
}

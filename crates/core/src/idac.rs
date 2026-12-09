//! Initial D THE ARCADE (Season 5): the files segatools' `idachook` and
//! `amdaemon` need around the game, as the cabinet's own `boot.bat` and
//! segatools' `dist/idac` files set it up.

use crate::input::InputConfig;

/// Where `amdaemon`, its configs and our files live in the dump.
pub const DAEMON_DIR: &str = "App/DAC/AMDaemon";
/// The game, as `amdaemon`'s folder sees it.
pub const GAME_EXE: &str = r"..\WindowsNoEditor\GameProject\Binaries\Win64\GameProject-Win64-Shipping.exe";
/// The game, from the dump's root.
pub const GAME_EXE_PATH: &str = "App/DAC/WindowsNoEditor/GameProject/Binaries/Win64/GameProject-Win64-Shipping.exe";
/// Our overrides for `amdaemon`, read after the game's own configs.
pub const DAEMON_OVERRIDES: &str = "config_revlink.json";
/// DHCP instead of the shop's fixed addresses (segatools' `config_hook.json`),
/// and no network delivery of updates.
pub const DAEMON_OVERRIDES_JSON: &str = "{\n\t\"network\" :\n\t{\n\t\t\"property\" :\n\t\t{\n\t\t\t\"dhcp\" : true\n\t\t}\n\t},\n\t\"net_delivery\" :\n\t{\n\t\t\"enable\" : false\n\t}\n}\n";

/// The game's own `amdaemon` configs, in the order segatools' launcher
/// passes them (each one applies only under its region and DIP switches).
pub const DAEMON_CONFIGS: [&str; 21] = [
    "config_common.json",
    "config_ex.json",
    "config_jp.json",
    "config_laninstall_client_ex.json",
    "config_laninstall_client_jp.json",
    "config_laninstall_server_ex.json",
    "config_laninstall_server_jp.json",
    "config_aime_high_ex.json",
    "config_aime_high_jp.json",
    "config_aime_normal_ex.json",
    "config_aime_normal_jp.json",
    "config_seat_1_ex.json",
    "config_seat_1_jp.json",
    "config_seat_2_ex.json",
    "config_seat_2_jp.json",
    "config_seat_3_ex.json",
    "config_seat_3_jp.json",
    "config_seat_4_ex.json",
    "config_seat_4_jp.json",
    "config_seat_single_ex.json",
    "config_seat_single_jp.json",
];

/// Keychip id segatools ships for this game; region 4 is export (English).
const KEYCHIP_ID: &str = "A69E-01A88888888";

pub struct SegatoolsIni {
    pub amfs: String,
    pub appdata: String,
    pub option: String,
    pub aime_card: String,
    pub service_ip: String,
    pub input: InputConfig,
}

impl SegatoolsIni {
    pub fn render(&self) -> String {
        // The I/O board here is an io4 (USB); the input keys are the same
        // as Initial D Zero's io3.
        // idacio reads autoNeutral under [io4], not [xinput].
        let input = self
            .input
            .render_ini()
            .replacen("[io3]", "[io4]\r\ntest=0x70\r\nservice=0x71\r\ncoin=0x72\r\nautoNeutral=1", 1)
            .replacen("[xinput]\r\nautoNeutral=1\r\n", "[xinput]\r\n", 1);
        format!(
            "; Written by revlink. Changes are overwritten on every launch.\r\n\
             [vfs]\r\namfs={}\r\nappdata={}\r\noption={}\r\n\r\n\
             [aime]\r\nenable=1\r\naimePath={}\r\nscan=0x0D\r\n\r\n\
             [dns]\r\ndefault={}\r\n\r\n\
             [netenv]\r\nenable=1\r\n\r\n\
             [keychip]\r\nid={KEYCHIP_ID}\r\nsubnet=192.168.158.0\r\nregion=4\r\n\r\n\
             [system]\r\nenable=1\r\nfreeplay=1\r\n\
             ; DIP switch 1: the server cabinet; switch 3: a single cabinet.\r\n\
             dipsw1=1\r\ndipsw2=0\r\ndipsw3=1\r\ndipsw4=0\r\ndipsw5=0\r\n\r\n\
             [ffb]\r\nenable=1\r\n\r\n\
             [led15070]\r\nenable=1\r\n\r\n\
             [indrun]\r\nenable=1\r\n\r\n\
             {input}",
            self.amfs, self.appdata, self.option, self.aime_card, self.service_ip,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ini_has_the_idac_sections() {
        let ini = SegatoolsIni {
            amfs: r"Z:\amfs".into(),
            appdata: r"Z:\appdata".into(),
            option: r"Z:\option".into(),
            aime_card: r"Z:\aime.txt".into(),
            service_ip: "10.0.0.1".into(),
            input: InputConfig::default(),
        }
        .render();
        for part in ["[vfs]\r\namfs=Z:\\amfs", "[keychip]\r\nid=A69E-01A88888888", "region=4", "[io4]\r\ntest=0x70", "autoNeutral=1\r\nmode=", "[indrun]\r\nenable=1", "[dns]\r\ndefault=10.0.0.1", "dipsw3=1"] {
            assert!(ini.contains(part), "missing {part:?}");
        }
        assert!(!ini.contains("[io3]"));
        assert!(ini.contains("[xinput]\r\nsingleStickSteering"));
        assert!(DAEMON_OVERRIDES_JSON.contains("\"dhcp\" : true"));
    }
}

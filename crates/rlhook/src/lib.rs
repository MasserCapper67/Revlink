//! `rlhook.dll`: revlink's own in-process hook.
//!
//! Arcade titles reach their network services on fixed, mostly privileged
//! ports (80, 443, ...). The launcher's built-in services listen on
//! whatever unprivileged ports are free, and this hook rewrites the port
//! of outgoing connections accordingly. The mapping comes from the
//! `REVLINK_PORTMAP` environment variable, e.g. `80=27481,8443=27482`.

pub mod pe;

/// Parses `from=to` pairs separated by commas. Malformed pairs are skipped
/// so that one typo cannot disable every redirect.
pub fn parse_port_map(text: &str) -> Vec<(u16, u16)> {
    text.split(',')
        .filter_map(|pair| {
            let (from, to) = pair.split_once('=')?;
            Some((from.trim().parse().ok()?, to.trim().parse().ok()?))
        })
        .collect()
}

pub fn remap(map: &[(u16, u16)], port: u16) -> u16 {
    map.iter().find(|(from, _)| *from == port).map_or(port, |(_, to)| *to)
}

/// Offset added to privileged local ports the game tries to bind.
pub const PRIVILEGED_PORT_OFFSET: u16 = 41_000;

/// Where a bind to `port` should really go: `None` leaves it alone
/// (port 0 means "any", and 1024 and above need no privilege).
pub fn lift_privileged_port(port: u16) -> Option<u16> {
    (1..1024).contains(&port).then(|| port + PRIVILEGED_PORT_OFFSET)
}

#[cfg(windows)]
mod hook;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_maps() {
        let map = parse_port_map("80=27481, 8443 = 27482,bogus,=1,70000=1,22345=27483");
        assert_eq!(map, [(80, 27481), (8443, 27482), (22345, 27483)]);
        assert_eq!(remap(&map, 80), 27481);
        assert_eq!(remap(&map, 81), 81);
        assert!(parse_port_map("").is_empty());
    }

    #[test]
    fn privileged_ports() {
        assert_eq!(lift_privileged_port(0), None);
        assert_eq!(lift_privileged_port(1), Some(41_001));
        assert_eq!(lift_privileged_port(1023), Some(42_023));
        assert_eq!(lift_privileged_port(1024), None);
        assert_eq!(lift_privileged_port(51457), None);
    }
}

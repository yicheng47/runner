use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Lan,
    Tailscale,
    Relay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectEndpoint {
    pub address: String,
    pub port: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ComputerRoutePolicy {
    pub use_default: bool,
    pub order: Vec<RouteKind>,
    pub disabled: Vec<RouteKind>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Computer {
    /// The same fingerprint used to pin the host's public key.
    pub id: String,
    #[serde(default)]
    pub relay_host_id: Option<String>,
    /// Other IDs for this fingerprint in the current list, for legacy requests and settings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub relay_host_aliases: Vec<String>,
    pub name: String,
    pub info: super::HostInfo,
    pub fingerprint: String,
    pub online: bool,
    pub connected_at: Option<String>,
    pub last_seen_at: Option<String>,
    #[serde(rename = "self")]
    pub is_self: bool,
    pub paired: bool,
}

impl Computer {
    pub fn matches_relay_id(&self, id: &str) -> bool {
        self.relay_host_id.as_deref() == Some(id)
            || self.relay_host_aliases.iter().any(|alias| alias == id)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Computers {
    #[serde(deserialize_with = "relay_hosts")]
    pub hosts: Vec<Computer>,
}

pub fn valid_fingerprint(value: &str) -> bool {
    value.len() == 24
        && value.bytes().enumerate().all(|(i, byte)| {
            if i % 5 == 4 {
                byte == b' '
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

fn relay_hosts<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Computer>, D::Error> {
    let mut hosts = Vec::<Computer>::deserialize(deserializer)?;
    for host in &mut hosts {
        if !valid_fingerprint(&host.fingerprint) || host.id.parse::<u64>().is_err() {
            return Err(serde::de::Error::custom("Invalid relay computer identity"));
        }
        host.relay_host_id = Some(std::mem::replace(&mut host.id, host.fingerprint.clone()));
        host.relay_host_aliases.clear();
    }
    Ok(hosts)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteTerminal {
    pub computer: String,
    pub session: String,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub cell_width: u16,
    #[serde(default)]
    pub cell_height: u16,
    pub take_control: bool,
}

impl RemoteTerminal {
    pub fn address(&self) -> String {
        terminal_address(&self.computer, &self.session)
    }
}
pub fn terminal_address(computer: &str, session: &str) -> String {
    format!("remote:{computer}:{session}")
}
pub fn terminal_target(address: &str) -> Option<(&str, &str)> {
    address.strip_prefix("remote:")?.split_once(':')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_invalid_relay_identity_fails_the_listing() {
        for row in [
            r#"{"id":"42","fingerprint":""}"#,
            r#"{"id":"42","fingerprint":"630d cd29 66c4 3366 911:"}"#,
            r#"{"id":"other","fingerprint":"630d cd29 66c4 3366 9112"}"#,
        ] {
            assert!(serde_json::from_str::<Computers>(&format!(r#"{{"hosts":[{row}]}}"#)).is_err());
        }
    }

    #[test]
    fn decodes_account_host_proto_json_and_preserves_terminal_address() {
        let response: Computers = serde_json::from_str(r#"{"hosts":[{"id":"18446744073709551615","name":"Studio","info":{},"fingerprint":"630d cd29 66c4 3366 9112","online":true,"connectedAt":"2026-10-23T00:00:00Z","lastSeenAt":"2026-10-22T00:00:00Z","self":true,"relayHostAliases":["2"]}]}"#).unwrap();
        let computer = &response.hosts[0];
        assert!(computer.is_self);
        assert!(computer.online);
        assert!(!computer.paired);
        assert_eq!(computer.id, computer.fingerprint);
        assert_eq!(
            computer.relay_host_id.as_deref(),
            Some("18446744073709551615")
        );
        assert!(!computer.matches_relay_id("2"));
        let mut merged = computer.clone();
        merged.relay_host_aliases.push("2".into());
        let local: Computer =
            serde_json::from_value(serde_json::to_value(merged).unwrap()).unwrap();
        assert!(local.matches_relay_id("2"));
        assert_eq!(local.id, computer.id);
        assert_eq!(local.relay_host_id, computer.relay_host_id);
        assert!(computer.connected_at.is_some());
        assert!(computer.last_seen_at.is_some());
        let config = RemoteTerminal {
            computer: computer.id.clone(),
            session: "session".into(),
            cols: 80,
            rows: 24,
            cell_width: 16,
            cell_height: 32,
            take_control: true,
        };
        assert_eq!(
            terminal_target(&config.address()),
            Some((computer.id.as_str(), "session"))
        );
        assert_eq!(
            terminal_target("remote:42:session"),
            Some(("42", "session"))
        );
        assert_eq!(terminal_target("local-session"), None);
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RemoteOverview(pub crate::companion::Overview);
impl std::fmt::Debug for RemoteOverview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteOverview([redacted])")
    }
}

#[cfg(test)]
#[test]
fn client_debug_keeps_snapshot_output_and_overview_bodies_private() {
    use crate::protocol::terminal::{TerminalController, TerminalFrame, TerminalSnapshot};
    let frame = TerminalFrame::Output {
        seq: 1,
        bytes: b"terminal-canary".into(),
    };
    let snapshot = TerminalSnapshot {
        seq: 1,
        activity: None,
        format: Default::default(),
        unavailable: false,
        cols: 80,
        rows: 24,
        cell_width: 0,
        cell_height: 0,
        controller: TerminalController::Desktop,
        title_stack: Vec::new(),
        bytes: b"terminal-canary".to_vec(),
        stream: None,
        unfinished_len: 0,
        preceding_char: Some('x'),
    };
    assert_eq!(format!("{frame:?}"), "TerminalFrame([redacted])");
    assert_eq!(format!("{snapshot:?}"), "TerminalSnapshot([redacted])");
    let overview: RemoteOverview = serde_json::from_str(
        r#"{"projects":[{"id":"1","name":"body-canary"}],"tabs":[],"missions":[],"sessions":{}}"#,
    )
    .unwrap();
    assert_eq!(format!("{overview:?}"), "RemoteOverview([redacted])");
    assert!(serde_json::to_string(&overview)
        .unwrap()
        .contains("body-canary"));
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RemoteResult {
    pub result: serde_json::Value,
    pub features: Vec<String>,
}
impl std::fmt::Debug for RemoteResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteResult([redacted])")
    }
}

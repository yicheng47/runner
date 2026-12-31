use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Lan,
    Tailscale,
    Relay,
}

impl RouteKind {
    pub const ALL: [Self; 3] = [Self::Lan, Self::Tailscale, Self::Relay];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
            Self::Relay => "relay",
        }
    }

    pub fn default_priority() -> Vec<Self> {
        Self::ALL.to_vec()
    }

    pub fn normalize_priority(order: &[Self]) -> Vec<Self> {
        let mut out = Vec::with_capacity(Self::ALL.len());
        for route in order {
            if !out.contains(route) {
                out.push(*route);
            }
        }
        for route in Self::ALL {
            if !out.contains(&route) {
                out.push(route);
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectEndpoint {
    pub address: String,
    pub port: u16,
}

impl DirectEndpoint {
    pub fn format_host_port(&self) -> String {
        if self.address.contains(':') && !self.address.starts_with('[') {
            format!("[{}]:{}", self.address, self.port)
        } else {
            format!("{}:{}", self.address, self.port)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectProbeFailureKind {
    TimedOut,
    ConnectionRefused,
    HostMismatch,
    Unreachable,
}

impl DirectProbeFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TimedOut => "timed_out",
            Self::ConnectionRefused => "connection_refused",
            Self::HostMismatch => "host_mismatch",
            Self::Unreachable => "unreachable",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectRouteDiagnostic {
    pub kind: DirectProbeFailureKind,
    pub endpoint: DirectEndpoint,
    pub failed_at: String,
    #[serde(default)]
    pub manual_or_explicit: bool,
}

pub const SLEEPING_ERROR: &str = "Remote access is suspended while this computer is sleeping.";
pub const WORKTREE_UNSUPPORTED_ERROR: &str =
    "The remote computer no longer supports that worktree action. Refresh and choose again.";
pub const CREWLESS_MISSION_UNSUPPORTED_ERROR: &str =
    "The remote computer requires a newer Runner version to start a mission without a crew. Pass --crew <name> or update Runner on that computer.";
pub const START_CHAT_PROMPT_UNSUPPORTED_ERROR: &str =
    "The remote computer requires a newer Runner version to start a chat with an initial prompt. Omit --prompt/--prompt-file or update Runner on that computer.";
pub const CREATE_TAB_UNSUPPORTED_ERROR: &str =
    "The remote computer requires a newer Runner version to create a tab for a remote session launch. Update Runner on that computer.";
pub const FEED_INCLUDE_ALL_UNSUPPORTED_ERROR: &str =
    "The remote computer requires a newer Runner version to return the full mission feed or hidden event types. Update Runner on that computer.";
pub const ANSWER_NOTE_UNSUPPORTED_ERROR: &str =
    "The remote computer requires a newer Runner version to send an answer note. Omit --note/--note-file or update Runner on that computer.";
pub const OUTGOING_TURNED_OFF_ERROR: &str =
    "Outgoing connections to this computer are turned off. Turn on a route in Remote access settings to reconnect.";
pub const POST_ATTACHMENTS_UNSUPPORTED_ERROR: &str =
    "Update Runner on the remote computer to send or view Mission Feed attachments.";

pub fn normalize_direct_host(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#'))
    {
        return Err("Enter a valid IP address or hostname.");
    }
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner
            .parse::<std::net::Ipv6Addr>()
            .map(|ip| ip.to_string())
            .map_err(|_| "Enter a valid IP address or hostname.");
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return Ok(ip.to_string());
    }
    let normalized = trimmed.trim_end_matches('.');
    if normalized.is_empty()
        || normalized.len() > 253
        || normalized.contains(':')
        || normalized.starts_with('.')
    {
        return Err("Enter a valid IP address or hostname.");
    }
    for label in normalized.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("Enter a valid IP address or hostname.");
        }
    }
    Ok(normalized.to_owned())
}

pub fn normalize_direct_endpoint(
    route: RouteKind,
    address: &str,
    port: u16,
) -> Result<DirectEndpoint, &'static str> {
    if route == RouteKind::Relay {
        return Err("Only direct routes can have a manual address.");
    }
    let host = normalize_direct_host(address)?;
    if port == 0 {
        return Err("Port must be between 1 and 65535.");
    }
    Ok(DirectEndpoint {
        address: host,
        port,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MagicDnsTarget {
    pub name: String,
    pub is_short_label: bool,
    pub port: u16,
}

const MAGICDNS_INPUT_ERROR: &str =
    "Enter a Tailscale machine name or MagicDNS name, with an optional :port (1–65535).";

fn valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn looks_like_numeric_host_literal(label: &str) -> bool {
    if label.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(rest) = label
        .strip_prefix("0x")
        .or_else(|| label.strip_prefix("0X"))
    {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return true;
        }
    }
    false
}

/// Parses a Tailscale short machine name or full MagicDNS name with an optional
/// trailing dot (for full names) and optional decimal `:port` (1–65535, default 41920).
/// Rejects IP literals, pairing links, credentials, paths, malformed labels, and extra delimiters.
pub fn parse_magicdns_input(raw: &str) -> Result<MagicDnsTarget, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '/' | '?' | '#' | '@' | '[' | ']' | '%' | '\\' | ',')
        })
    {
        return Err(MAGICDNS_INPUT_ERROR);
    }

    let (host_part, port) = match trimmed.split_once(':') {
        None => (trimmed, super::DEFAULT_DIRECT_PORT),
        Some((host, port_str)) => {
            if port_str.is_empty()
                || port_str.contains(':')
                || port_str.starts_with('0')
                || !port_str.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(MAGICDNS_INPUT_ERROR);
            }
            let parsed_port = port_str.parse::<u16>().map_err(|_| MAGICDNS_INPUT_ERROR)?;
            if parsed_port == 0 {
                return Err(MAGICDNS_INPUT_ERROR);
            }
            (host, parsed_port)
        }
    };

    if host_part.is_empty()
        || host_part.starts_with('.')
        || host_part.ends_with("..")
        || host_part.parse::<std::net::IpAddr>().is_ok()
    {
        return Err(MAGICDNS_INPUT_ERROR);
    }

    let had_trailing_dot = host_part.ends_with('.');
    let host = if had_trailing_dot {
        &host_part[..host_part.len() - 1]
    } else {
        host_part
    };
    if host.is_empty() || host.len() > 253 || host.parse::<std::net::IpAddr>().is_ok() {
        return Err(MAGICDNS_INPUT_ERROR);
    }

    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|label| !valid_dns_label(label)) {
        return Err(MAGICDNS_INPUT_ERROR);
    }

    let is_short_label = labels.len() == 1;
    if is_short_label {
        if had_trailing_dot || looks_like_numeric_host_literal(labels[0]) {
            return Err(MAGICDNS_INPUT_ERROR);
        }
    } else {
        // Multi-label names must have a non-numeric TLD (rejects dotted numeric IP forms like 100.64 or 127.1).
        if !labels
            .last()
            .is_some_and(|tld| tld.bytes().any(|b| b.is_ascii_alphabetic()))
        {
            return Err(MAGICDNS_INPUT_ERROR);
        }
    }

    Ok(MagicDnsTarget {
        name: host.to_ascii_lowercase(),
        is_short_label,
        port,
    })
}

/// Normalizes a tailnet's MagicDNS suffix (e.g. `tail1a2b.ts.net`).
pub fn normalize_magicdns_suffix(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('.').trim_end_matches('.');
    if trimmed.is_empty()
        || trimmed.len() > 253
        || !trimmed.contains('.')
        || trimmed.parse::<std::net::IpAddr>().is_ok()
    {
        return None;
    }
    let labels: Vec<&str> = trimmed.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| !valid_dns_label(l)) {
        return None;
    }
    if !labels
        .last()
        .is_some_and(|tld| tld.bytes().any(|b| b.is_ascii_alphabetic()))
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Qualifies a parsed `MagicDnsTarget` with the active tailnet's `MagicDNSSuffix`.
/// Short labels expand to `<label>.<suffix>`. Full names must already belong to `<suffix>`.
pub fn qualify_magicdns_name(
    target: &MagicDnsTarget,
    suffix: &str,
) -> Result<String, &'static str> {
    let suffix =
        normalize_magicdns_suffix(suffix).ok_or("Tailscale MagicDNS suffix is unavailable.")?;
    if target.is_short_label {
        let fqdn = format!("{}.{suffix}", target.name);
        if fqdn.len() > 253 {
            return Err(MAGICDNS_INPUT_ERROR);
        }
        return Ok(fqdn);
    }
    let dot_suffix = format!(".{suffix}");
    if !target.name.ends_with(&dot_suffix) || target.name.len() <= dot_suffix.len() {
        return Err("Enter a MagicDNS name in your active Tailscale network.");
    }
    Ok(target.name.clone())
}

/// Splits a pasted direct Tailscale/LAN host input containing an optional `:port`
/// into `(host, Some(port))` while leaving bare IPv6 literals, pairing links, and
/// host-only inputs untouched (`(trimmed, None)`).
pub fn split_direct_host_port(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return (trimmed.to_owned(), None);
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            if after.is_empty() {
                return (host.to_owned(), None);
            }
            if let Some(port) = after.strip_prefix(':') {
                if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
                    return (host.to_owned(), Some(port.to_owned()));
                }
            }
        }
        return (trimmed.to_owned(), None);
    }
    if let Some((host, port)) = trimmed.split_once(':') {
        if !host.is_empty()
            && !port.is_empty()
            && !port.contains(':')
            && port.bytes().all(|b| b.is_ascii_digit())
        {
            return (host.to_owned(), Some(port.to_owned()));
        }
    }
    (trimmed.to_owned(), None)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DirectEndpointTestResult {
    Reachable {
        #[serde(rename = "rttMs")]
        rtt_ms: u32,
    },
    Failed {
        kind: DirectProbeFailureKind,
        message: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DirectEndpointSaveResult {
    Saved {
        #[serde(rename = "rttMs")]
        rtt_ms: u32,
        computer: Box<Computer>,
    },
    Failed {
        kind: DirectProbeFailureKind,
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ComputerRoutePolicy {
    pub use_default: bool,
    pub order: Vec<RouteKind>,
    pub disabled: Vec<RouteKind>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turned_off: bool,
}

impl Default for ComputerRoutePolicy {
    fn default() -> Self {
        Self {
            use_default: true,
            order: Vec::new(),
            disabled: Vec::new(),
            turned_off: false,
        }
    }
}

impl ComputerRoutePolicy {
    pub fn is_default(&self) -> bool {
        self.use_default && self.disabled.is_empty() && !self.turned_off
    }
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
    #[serde(default)]
    pub paired_at: Option<String>,
    #[serde(rename = "self")]
    pub is_self: bool,
    pub paired: bool,
    #[serde(default)]
    pub relay_configured: bool,
    #[serde(default)]
    pub available_routes: Vec<RouteKind>,
    #[serde(default)]
    pub active_route: Option<RouteKind>,
    #[serde(default)]
    pub active_rtt_ms: Option<u32>,
    #[serde(default)]
    pub lan_endpoint: Option<DirectEndpoint>,
    #[serde(default)]
    pub tailscale_endpoint: Option<DirectEndpoint>,
    #[serde(default)]
    pub lan_auto_learned: Option<bool>,
    #[serde(default)]
    pub tailscale_auto_learned: Option<bool>,
    #[serde(default)]
    pub lan_diagnostic: Option<DirectRouteDiagnostic>,
    #[serde(default)]
    pub tailscale_diagnostic: Option<DirectRouteDiagnostic>,
    #[serde(default)]
    pub route_pinned: bool,
    #[serde(default)]
    pub route_override: Option<ComputerRoutePolicy>,
}

impl Computer {
    pub fn matches_relay_id(&self, id: &str) -> bool {
        self.relay_host_id.as_deref() == Some(id)
            || self.relay_host_aliases.iter().any(|alias| alias == id)
    }

    pub fn is_turned_off(&self) -> bool {
        self.route_override.as_ref().is_some_and(|p| p.turned_off)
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
        // Strip client-local fields at the relay list boundary: only pairing links
        // and explicit user edits may set dial addresses or policy.
        host.paired = false;
        host.paired_at = None;
        host.relay_configured = false;
        host.available_routes.clear();
        host.active_route = None;
        host.active_rtt_ms = None;
        host.lan_endpoint = None;
        host.tailscale_endpoint = None;
        host.lan_auto_learned = None;
        host.tailscale_auto_learned = None;
        host.lan_diagnostic = None;
        host.tailscale_diagnostic = None;
        host.route_pinned = false;
        host.route_override = None;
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
    #[serde(default)]
    pub passive: bool,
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
            passive: false,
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

    #[test]
    fn parse_magicdns_input_accepts_short_full_and_optional_port_and_rejects_invalid() {
        assert_eq!(
            parse_magicdns_input("  Mac-Studio  "),
            Ok(MagicDnsTarget {
                name: "mac-studio".into(),
                is_short_label: true,
                port: super::super::DEFAULT_DIRECT_PORT,
            })
        );
        assert_eq!(
            parse_magicdns_input("mac-studio:41921"),
            Ok(MagicDnsTarget {
                name: "mac-studio".into(),
                is_short_label: true,
                port: 41921,
            })
        );
        assert_eq!(
            parse_magicdns_input("Mac-Studio.Tail1A2B.ts.net."),
            Ok(MagicDnsTarget {
                name: "mac-studio.tail1a2b.ts.net".into(),
                is_short_label: false,
                port: super::super::DEFAULT_DIRECT_PORT,
            })
        );
        assert_eq!(
            parse_magicdns_input("mac-studio.tail1a2b.ts.net.:1"),
            Ok(MagicDnsTarget {
                name: "mac-studio.tail1a2b.ts.net".into(),
                is_short_label: false,
                port: 1,
            })
        );
        assert_eq!(
            parse_magicdns_input("node1.tail1a2b.ts.net:65535"),
            Ok(MagicDnsTarget {
                name: "node1.tail1a2b.ts.net".into(),
                is_short_label: false,
                port: 65535,
            })
        );

        for invalid in [
            "",
            "   ",
            "100.64.0.1",
            "100.64.0.1:41920",
            "127.1",
            "100.64",
            "12345",
            "0x7f000001",
            "[fd7a:115c:a1e0::1]:41920",
            "fd7a:115c:a1e0::1",
            "runner://pair?v=1&fp=abc&k=secret",
            "https://mac-studio.tail1a2b.ts.net",
            "user@mac-studio",
            "mac-studio/path",
            "mac-studio?q=1",
            "mac-studio#frag",
            "mac-studio.",
            "mac-studio.tail1a2b.ts.net..",
            ".mac-studio.tail1a2b.ts.net",
            "-mac-studio",
            "mac-studio-",
            "mac_studio",
            "mac studio",
            "mac-studio:",
            "mac-studio:0",
            "mac-studio:041920",
            "mac-studio:65536",
            "mac-studio:-1",
            "mac-studio:41920:41920",
            &"a".repeat(64),
        ] {
            assert!(
                parse_magicdns_input(invalid).is_err(),
                "expected invalid input to be rejected: {invalid:?}"
            );
        }

        let short = parse_magicdns_input("Mac-Studio").unwrap();
        assert_eq!(
            qualify_magicdns_name(&short, "Tail1A2B.ts.net."),
            Ok("mac-studio.tail1a2b.ts.net".into())
        );
        let full = parse_magicdns_input("mac-studio.tail1a2b.ts.net.").unwrap();
        assert_eq!(
            qualify_magicdns_name(&full, "tail1a2b.ts.net"),
            Ok("mac-studio.tail1a2b.ts.net".into())
        );
        let wrong_tailnet = parse_magicdns_input("mac-studio.other.ts.net").unwrap();
        assert!(qualify_magicdns_name(&wrong_tailnet, "tail1a2b.ts.net").is_err());
        let suffix_only = parse_magicdns_input("tail1a2b.ts.net").unwrap();
        assert!(qualify_magicdns_name(&suffix_only, "tail1a2b.ts.net").is_err());
    }

    #[test]
    fn split_direct_host_port_handles_names_ipv4_ipv6_and_links() {
        assert_eq!(
            split_direct_host_port(" mac-studio.tail1a2b.ts.net:41921 "),
            ("mac-studio.tail1a2b.ts.net".into(), Some("41921".into()))
        );
        assert_eq!(
            split_direct_host_port("mac-studio:41921"),
            ("mac-studio".into(), Some("41921".into()))
        );
        assert_eq!(
            split_direct_host_port("mac-studio.tail1a2b.ts.net"),
            ("mac-studio.tail1a2b.ts.net".into(), None)
        );
        assert_eq!(
            split_direct_host_port("100.64.0.9:41922"),
            ("100.64.0.9".into(), Some("41922".into()))
        );
        assert_eq!(
            split_direct_host_port("fd7a:115c:a1e0::1"),
            ("fd7a:115c:a1e0::1".into(), None)
        );
        assert_eq!(
            split_direct_host_port("[fd7a:115c:a1e0::1]:41923"),
            ("fd7a:115c:a1e0::1".into(), Some("41923".into()))
        );
        assert_eq!(
            split_direct_host_port("[fd7a:115c:a1e0::1]"),
            ("fd7a:115c:a1e0::1".into(), None)
        );
        assert_eq!(
            split_direct_host_port("runner://pair?v=1&fp=a&k=b"),
            ("runner://pair?v=1&fp=a&k=b".into(), None)
        );
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MagicDnsErrorKind {
    InvalidInput,
    TailscaleUnavailable,
    IpForwardingEnabled,
    TunnelVerificationUnavailable,
    MagicDnsDisabled,
    ResolutionFailed,
    SelfConnection,
    NoResponse,
    HostDeclined,
    OwnerMismatch,
    AccessRevoked,
    PolicyChanged,
    HostKeyChanged,
    HandleExpired,
    AlreadyPaired,
    Cancelled,
    Sleeping,
    ResetPending,
    Transport,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MagicDnsPreviewResult {
    Review {
        review_handle: super::Secret,
        host_name: String,
        destination_host: String,
        port: u16,
        fingerprint: String,
        platform: String,
        runner_version: String,
    },
    AlreadyPaired {
        computer_id: String,
        computer_name: String,
        fingerprint: String,
        tailscale_address: String,
        port: u16,
    },
    Failed {
        error: MagicDnsErrorKind,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempted_port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matching_computer_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matching_computer_name: Option<String>,
    },
}

impl std::fmt::Debug for MagicDnsPreviewResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Review {
                review_handle,
                port,
                fingerprint,
                platform,
                runner_version,
                ..
            } => f
                .debug_struct("MagicDnsPreviewResult::Review")
                .field("review_handle", review_handle)
                .field("port", port)
                .field("fingerprint", fingerprint)
                .field("platform", platform)
                .field("runner_version", runner_version)
                .finish_non_exhaustive(),
            Self::AlreadyPaired {
                computer_id,
                fingerprint,
                port,
                ..
            } => f
                .debug_struct("MagicDnsPreviewResult::AlreadyPaired")
                .field("computer_id", computer_id)
                .field("fingerprint", fingerprint)
                .field("port", port)
                .finish_non_exhaustive(),
            Self::Failed {
                error,
                attempted_port,
                matching_computer_id,
                ..
            } => f
                .debug_struct("MagicDnsPreviewResult::Failed")
                .field("error", error)
                .field("attempted_port", attempted_port)
                .field("has_matching_computer", &matching_computer_id.is_some())
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MagicDnsConfirmResult {
    Paired {
        computer: Box<Computer>,
    },
    Failed {
        error: MagicDnsErrorKind,
        message: String,
        #[serde(default)]
        safe_to_retry: bool,
    },
    Interrupted {
        message: String,
        attempted_fingerprint: String,
        host_name: String,
        destination_host: String,
        port: u16,
        #[serde(default)]
        local_save_failed: bool,
    },
}

impl std::fmt::Debug for MagicDnsConfirmResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Paired { computer } => f
                .debug_struct("MagicDnsConfirmResult::Paired")
                .field("computer_id", &computer.id)
                .field("fingerprint", &computer.fingerprint)
                .finish_non_exhaustive(),
            Self::Failed {
                error,
                safe_to_retry,
                ..
            } => f
                .debug_struct("MagicDnsConfirmResult::Failed")
                .field("error", error)
                .field("safe_to_retry", safe_to_retry)
                .finish_non_exhaustive(),
            Self::Interrupted {
                attempted_fingerprint,
                port,
                local_save_failed,
                ..
            } => f
                .debug_struct("MagicDnsConfirmResult::Interrupted")
                .field("attempted_fingerprint", attempted_fingerprint)
                .field("port", port)
                .field("local_save_failed", local_save_failed)
                .finish_non_exhaustive(),
        }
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
        graphics_owner: false,
        remote_graphics: false,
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

#[cfg(test)]
#[test]
fn relay_list_strips_client_local_fields_and_route_policy_defaults_to_use_default() {
    let policy = ComputerRoutePolicy::default();
    assert!(policy.use_default);
    assert!(!policy.turned_off);
    assert!(policy.is_default());
    let empty_json: ComputerRoutePolicy = serde_json::from_str("{}").unwrap();
    assert!(empty_json.use_default);
    assert!(!empty_json.turned_off);
    assert!(empty_json.is_default());
    let turned_off = ComputerRoutePolicy {
        turned_off: true,
        ..Default::default()
    };
    assert!(!turned_off.is_default());
    let encoded = serde_json::to_string(&turned_off).unwrap();
    assert!(encoded.contains("\"turnedOff\":true"));
    let decoded: ComputerRoutePolicy = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, turned_off);
    assert!(!serde_json::to_string(&policy)
        .unwrap()
        .contains("turnedOff"));

    let parsed: Computers = serde_json::from_str(
        r#"{
            "hosts": [{
                "id": "42",
                "fingerprint": "300c 9c96 03b9 2a4b 39ed",
                "name": "Studio",
                "online": true,
                "paired": true,
                "pairedAt": "2026-12-12T00:00:00Z",
                "relayConfigured": true,
                "availableRoutes": ["lan", "relay"],
                "activeRoute": "lan",
                "activeRttMs": 3,
                "lanEndpoint": { "address": "10.99.99.99", "port": 41920 },
                "tailscaleEndpoint": { "address": "100.64.0.9", "port": 41920 },
                "lanAutoLearned": false,
                "tailscaleAutoLearned": true,
                "lanDiagnostic": {
                    "kind": "timed_out",
                    "endpoint": { "address": "10.99.99.99", "port": 41920 },
                    "failedAt": "2026-12-14T00:00:00Z",
                    "manualOrExplicit": true
                },
                "tailscaleDiagnostic": {
                    "kind": "connection_refused",
                    "endpoint": { "address": "100.64.0.9", "port": 41920 },
                    "failedAt": "2026-12-14T00:00:00Z",
                    "manualOrExplicit": false
                },
                "routePinned": true,
                "routeOverride": { "useDefault": false, "order": ["lan"], "disabled": ["relay"] }
            }]
        }"#,
    )
    .unwrap();
    assert_eq!(parsed.hosts.len(), 1);
    let host = &parsed.hosts[0];
    assert_eq!(host.id, "300c 9c96 03b9 2a4b 39ed");
    assert_eq!(host.relay_host_id.as_deref(), Some("42"));
    assert!(!host.paired);
    assert_eq!(host.paired_at, None);
    assert!(!host.relay_configured);
    assert!(host.available_routes.is_empty());
    assert_eq!(host.active_route, None);
    assert_eq!(host.active_rtt_ms, None);
    assert_eq!(host.lan_endpoint, None);
    assert_eq!(host.tailscale_endpoint, None);
    assert_eq!(host.lan_auto_learned, None);
    assert_eq!(host.tailscale_auto_learned, None);
    assert_eq!(host.lan_diagnostic, None);
    assert_eq!(host.tailscale_diagnostic, None);
    assert!(!host.route_pinned);
    assert_eq!(host.route_override, None);

    // Backwards compatibility: older serialized Computer payloads without diagnostic/auto-learned
    // fields decode cleanly with defaults.
    let legacy: Computer = serde_json::from_str(
        r#"{
            "id": "300c 9c96 03b9 2a4b 39ed",
            "fingerprint": "300c 9c96 03b9 2a4b 39ed",
            "name": "Studio",
            "online": true,
            "paired": true,
            "lanEndpoint": { "address": "192.168.1.42", "port": 41920 }
        }"#,
    )
    .unwrap();
    assert_eq!(legacy.lan_auto_learned, None);
    assert_eq!(legacy.tailscale_auto_learned, None);
    assert_eq!(legacy.lan_diagnostic, None);
    assert_eq!(legacy.tailscale_diagnostic, None);

    let reachable = DirectEndpointTestResult::Reachable { rtt_ms: 4 };
    let reachable_json = serde_json::to_string(&reachable).unwrap();
    assert_eq!(
        serde_json::from_str::<DirectEndpointTestResult>(&reachable_json).unwrap(),
        reachable
    );
    let failed = DirectEndpointTestResult::Failed {
        kind: DirectProbeFailureKind::HostMismatch,
        message: "Different computer answered.".into(),
    };
    let failed_json = serde_json::to_string(&failed).unwrap();
    assert_eq!(
        serde_json::from_str::<DirectEndpointTestResult>(&failed_json).unwrap(),
        failed
    );
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RemoteResult {
    pub result: serde_json::Value,
    pub features: Vec<String>,
    /// Set by local daemons whose `ActionRequest` decoder forwards `#1807`
    /// remote session launch options (`initialPrompt` and `createTab`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_remote_session_launch: bool,
    /// Set by local daemons whose companion decoder forwards `#1806`
    /// remote mission CLI options (`FeedRequest.includeAll` and `AnswerRequest.note`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_remote_mission_extensions: bool,
}
impl std::fmt::Debug for RemoteResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteResult([redacted])")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemoteAttachmentVariant {
    Thumbnail,
    Original,
}

impl From<RemoteAttachmentVariant> for crate::companion::AttachmentFetchVariant {
    fn from(value: RemoteAttachmentVariant) -> Self {
        match value {
            RemoteAttachmentVariant::Thumbnail => Self::Thumbnail,
            RemoteAttachmentVariant::Original => Self::Original,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAttachmentFile {
    pub path: std::path::PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteMissionUploadProgress {
    pub op_id: String,
    pub computer: String,
    pub mission: String,
    pub completed_items: usize,
    pub total_items: usize,
    pub sent_bytes: u64,
    pub total_bytes: u64,
    #[serde(default)]
    pub committing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAttachmentDownloadProgress {
    pub op_id: String,
    pub computer: String,
    pub mission: String,
    pub event_id: String,
    pub index: u32,
    pub received_bytes: u64,
    pub total_bytes: u64,
}

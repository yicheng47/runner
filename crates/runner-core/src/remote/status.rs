use super::{RouteKind, Secret, StopReason, DEFAULT_DIRECT_PORT, DEFAULT_ORIGIN};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LanListenerStatus {
    #[default]
    Off,
    Listening {
        interface: String,
        ipv4: String,
        port: u16,
    },
    NoNetwork,
    PortConflict {
        port: u16,
        error: String,
    },
    Error {
        message: String,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TailscaleListenerStatus {
    #[default]
    Off,
    Listening {
        interface: String,
        magic_dns: Option<String>,
        ipv4: String,
        port: u16,
    },
    NotInstalled,
    Disconnected,
    PortConflict {
        port: u16,
        error: String,
    },
    Error {
        message: String,
    },
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TailscaleAdmissionState {
    #[default]
    Off,
    Active,
    Suspended,
    Unavailable,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleAdmissionStatus {
    #[serde(default)]
    pub first_use_suggestion: bool,
    #[serde(default)]
    pub saved_allowed: bool,
    #[serde(default)]
    pub state: TailscaleAdmissionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TailscaleOwnerUnavailableReason>,
    #[serde(default)]
    pub can_disable: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TailscaleOwnerUnavailableReason {
    NotInstalled,
    NotRunning,
    MagicDnsDisabled,
    TaggedDevice,
    UserspaceNetworking,
    ProfileAccessDenied,
    UnverifiedControlAuthority,
    NoPersonalOwner,
    IpForwardingEnabled,
    TunnelVerificationUnavailable,
    TrustHistoryUnavailable,
    ResetPending,
    Unavailable,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TailscaleVerifiedOwnerInfo {
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic_dns_name: Option<String>,
    pub probe_ref: Secret,
}

impl std::fmt::Debug for TailscaleVerifiedOwnerInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TailscaleVerifiedOwnerInfo")
            .field("has_login_name", &self.login_name.is_some())
            .field("has_magic_dns_name", &self.magic_dns_name.is_some())
            .field("probe_ref", &self.probe_ref)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TailscaleAdmissionProbe {
    pub listener_enabled: bool,
    pub direct_port: u16,
    pub first_use_suggestion: bool,
    pub saved_allowed: bool,
    pub effective: TailscaleAdmissionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_owner: Option<TailscaleVerifiedOwnerInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TailscaleOwnerUnavailableReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_message: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleAdmissionSetResult {
    pub status: RemoteStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copyable_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent_error: Option<String>,
}

impl std::fmt::Debug for TailscaleAdmissionSetResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TailscaleAdmissionSetResult")
            .field("status", &self.status)
            .field("has_copyable_name", &self.copyable_name.is_some())
            .field("consent_error", &self.consent_error)
            .finish()
    }
}

fn default_direct_port() -> u16 {
    DEFAULT_DIRECT_PORT
}

fn default_route_priority() -> Vec<RouteKind> {
    RouteKind::default_priority()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PairingWindowStatus {
    #[default]
    Closed,
    Open {
        expires_at: DateTime<Utc>,
        routes: Vec<RouteKind>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairingWindowOpen {
    pub link: Secret,
    pub fingerprint: String,
    pub expires_at: DateTime<Utc>,
    pub routes: Vec<RouteKind>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteAccount {
    pub username: String,
    pub display_name: String,
}
impl From<super::Account> for RemoteAccount {
    fn from(value: super::Account) -> Self {
        Self {
            username: value.username,
            display_name: value.display_name,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteState {
    #[default]
    Off,
    Enrolling {
        user_code: String,
        verification_uri: String,
        verification_uri_complete: String,
        expires_at: DateTime<Utc>,
    },
    Confirming {
        account: RemoteAccount,
        expires_at: DateTime<Utc>,
    },
    Connecting {
        attempt: u32,
    },
    Connected {
        since: DateTime<Utc>,
    },
    Reconnecting {
        attempt: u32,
        next_retry_at: DateTime<Utc>,
    },
    Paused,
    Stopped {
        reason: StopReason,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteStatus {
    pub state: RemoteState,
    pub origin: String,
    pub account: Option<RemoteAccount>,
    pub host_name: Option<String>,
    pub host_id: Option<String>,
    pub fingerprint: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub pairing_window: PairingWindowStatus,
    #[serde(default)]
    pub lan: LanListenerStatus,
    #[serde(default)]
    pub tailscale: TailscaleListenerStatus,
    #[serde(default)]
    pub tailscale_admission: TailscaleAdmissionStatus,
    #[serde(default = "default_direct_port")]
    pub direct_port: u16,
    #[serde(default = "default_route_priority")]
    pub route_priority: Vec<RouteKind>,
}
impl Default for RemoteStatus {
    fn default() -> Self {
        Self {
            state: RemoteState::Off,
            origin: DEFAULT_ORIGIN.into(),
            account: None,
            host_name: None,
            host_id: None,
            fingerprint: None,
            last_error: None,
            pairing_window: PairingWindowStatus::Closed,
            lan: LanListenerStatus::Off,
            tailscale: TailscaleListenerStatus::Off,
            tailscale_admission: TailscaleAdmissionStatus::default(),
            direct_port: DEFAULT_DIRECT_PORT,
            route_priority: RouteKind::default_priority(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum RemoteLogout {
    Removed,
    StillListed { error: String },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteTrust {
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub pin_set: bool,
    #[serde(default)]
    pub pin_locked: bool,
    pub devices: Vec<PairedDevice>,
}

/// What a paired device says it is. The value is self-reported in the companion `Hello`, so it only
/// chooses how a device is shown; it never decides what the device may do.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    #[default]
    Unknown,
    Phone,
    Computer,
}
impl DeviceKind {
    pub fn from_client(client: &str) -> Self {
        match client {
            "ios" | "android" => Self::Phone,
            "runner" => Self::Computer,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairedDevice {
    pub fingerprint: String,
    pub name: String,
    pub public_key: String,
    pub paired_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub connected_route: Option<RouteKind>,
    #[serde(default)]
    pub kind: DeviceKind,
}

pub const REMOTE_DEVICE_MATCHES_CHANGED_EVENT: &str = "remote/device_matches_changed";
pub const REMOTE_IDENTITY_RESET_EVENT: &str = "remote/identity_reset";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteDeviceMatch {
    pub computer_id: String,
    pub device_fingerprint: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteDeviceMatches {
    pub revision: u64,
    pub matches: Vec<RemoteDeviceMatch>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteRevokeResult {
    pub trust: RemoteTrust,
    pub installation_blocked: bool,
    pub tailscale_node_blocked: bool,
}

/// Whether Settings and `runner remote status` should display this computer's hosting fingerprint.
/// Hides the fingerprint when both direct routes are off and there is no host enrollment,
/// active pairing window, or incoming paired device so lazy client-only identity creation never
/// makes an unused host appear enabled.
pub fn shows_hosting_fingerprint(status: &RemoteStatus, trust: &RemoteTrust) -> bool {
    status.lan != LanListenerStatus::Off
        || status.tailscale != TailscaleListenerStatus::Off
        || !matches!(status.state, RemoteState::Off)
        || status.host_id.is_some()
        || status.account.is_some()
        || !matches!(status.pairing_window, PairingWindowStatus::Closed)
        || !trust.devices.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_names_map_to_kinds_and_anything_else_is_unknown() {
        assert_eq!(DeviceKind::from_client("ios"), DeviceKind::Phone);
        assert_eq!(DeviceKind::from_client("android"), DeviceKind::Phone);
        assert_eq!(DeviceKind::from_client("runner"), DeviceKind::Computer);
        for client in ["", "iOS", "Android", "test", "runner "] {
            assert_eq!(DeviceKind::from_client(client), DeviceKind::Unknown);
        }
    }

    #[test]
    fn a_device_saved_before_kinds_existed_loads_as_unknown() {
        let device: PairedDevice = serde_json::from_str(
            r#"{"fingerprint":"ab","name":"Phone","public_key":"k",
                "paired_at":"2026-10-01T00:00:00Z","last_seen_at":"2026-10-02T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(device.kind, DeviceKind::Unknown);
        assert!(!device.connected);
        assert_eq!(device.connected_route, None);
    }

    #[test]
    fn remote_status_saved_without_direct_fields_loads_with_defaults() {
        let status: RemoteStatus = serde_json::from_str(
            r#"{"state":{"kind":"off"},"origin":"https://runner.yeelinks.com.cn","account":null,"host_name":null,"host_id":null,"fingerprint":null,"last_error":null}"#,
        )
        .unwrap();
        assert_eq!(status.lan, LanListenerStatus::Off);
        assert_eq!(status.tailscale, TailscaleListenerStatus::Off);
        assert_eq!(
            status.tailscale_admission,
            TailscaleAdmissionStatus::default()
        );
        assert_eq!(status.direct_port, DEFAULT_DIRECT_PORT);
        assert_eq!(status.route_priority, RouteKind::default_priority());
        assert_eq!(status.tailscale_admission.unavailable_reason, None);

        let with_forwarding: TailscaleAdmissionStatus = serde_json::from_str(
            r#"{"saved_allowed":true,"state":"unavailable","reason":"forwarding","unavailable_reason":"ip_forwarding_enabled","can_disable":true}"#,
        )
        .unwrap();
        assert_eq!(
            with_forwarding.unavailable_reason,
            Some(TailscaleOwnerUnavailableReason::IpForwardingEnabled)
        );
        let legacy_status: TailscaleAdmissionStatus = serde_json::from_str(
            r#"{"saved_allowed":true,"state":"unavailable","reason":"legacy","can_disable":true}"#,
        )
        .unwrap();
        assert_eq!(legacy_status.unavailable_reason, None);
    }

    #[test]
    fn shows_hosting_fingerprint_hides_client_only_profile_and_shows_active_host_states() {
        let client_only_status = RemoteStatus {
            fingerprint: Some("1111 2222 3333 4444 5555".into()),
            ..Default::default()
        };
        let client_only_trust = RemoteTrust {
            fingerprint: Some("1111 2222 3333 4444 5555".into()),
            ..Default::default()
        };
        assert!(!shows_hosting_fingerprint(
            &client_only_status,
            &client_only_trust
        ));

        let mut lan_on = client_only_status.clone();
        lan_on.lan = LanListenerStatus::NoNetwork;
        assert!(shows_hosting_fingerprint(&lan_on, &client_only_trust));

        let mut ts_on = client_only_status.clone();
        ts_on.tailscale = TailscaleListenerStatus::Disconnected;
        assert!(shows_hosting_fingerprint(&ts_on, &client_only_trust));

        let mut paused = client_only_status.clone();
        paused.state = RemoteState::Paused;
        assert!(shows_hosting_fingerprint(&paused, &client_only_trust));

        let mut host_id_set = client_only_status.clone();
        host_id_set.host_id = Some("42".into());
        assert!(shows_hosting_fingerprint(&host_id_set, &client_only_trust));

        let mut window_open = client_only_status.clone();
        window_open.pairing_window = PairingWindowStatus::Open {
            expires_at: chrono::Utc::now(),
            routes: vec![RouteKind::Lan],
        };
        assert!(shows_hosting_fingerprint(&window_open, &client_only_trust));

        let mut has_incoming = client_only_trust.clone();
        has_incoming.devices.push(PairedDevice {
            fingerprint: "aaaa bbbb cccc dddd eeee".into(),
            name: "Laptop".into(),
            public_key: "key".into(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: false,
            connected_route: None,
            kind: DeviceKind::Computer,
        });
        assert!(shows_hosting_fingerprint(
            &client_only_status,
            &has_incoming
        ));
    }
}

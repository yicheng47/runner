use super::tailscale::{canonicalize_control_authority, TailscaleOwnerScope};
use chrono::{DateTime, Utc};
use runner_core::remote::{decode_key, encode_key, fingerprint, DeviceKind, PairedDevice};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Write,
    path::Path,
};

pub const TAILSCALE_ADMISSION_FIELD: &str = "tailscale_admission";

#[derive(Debug)]
pub enum SaveFencedError<E> {
    Io(&'static str),
    Aborted(E),
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TailscaleNodeId {
    pub control_authority: String,
    pub tailnet_stable_id: String,
    pub node_id: String,
}

impl TailscaleNodeId {
    pub fn is_valid(&self) -> bool {
        canonicalize_control_authority(&self.control_authority)
            .is_some_and(|canonical| canonical == self.control_authority)
            && !self.tailnet_stable_id.trim().is_empty()
            && self.tailnet_stable_id == self.tailnet_stable_id.trim()
            && !self.node_id.trim().is_empty()
            && self.node_id == self.node_id.trim()
    }
}

impl fmt::Debug for TailscaleNodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TailscaleNodeId([redacted])")
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleOwnerGrant {
    pub profile_id: String,
    pub control_authority: String,
    pub tailnet_stable_id: String,
    pub owner_user_id: u64,
    pub self_node_id: String,
    pub granted_at: DateTime<Utc>,
}

impl TailscaleOwnerGrant {
    pub fn from_scope(scope: &TailscaleOwnerScope, granted_at: DateTime<Utc>) -> Self {
        Self {
            profile_id: scope.profile_id.clone(),
            control_authority: scope.control_authority.clone(),
            tailnet_stable_id: scope.tailnet_stable_id.clone(),
            owner_user_id: scope.owner_user_id,
            self_node_id: scope.self_node_id.clone(),
            granted_at,
        }
    }

    pub fn scope(&self) -> TailscaleOwnerScope {
        TailscaleOwnerScope {
            profile_id: self.profile_id.clone(),
            control_authority: self.control_authority.clone(),
            tailnet_stable_id: self.tailnet_stable_id.clone(),
            owner_user_id: self.owner_user_id,
            self_node_id: self.self_node_id.clone(),
        }
    }

    pub fn is_valid(&self) -> bool {
        !self.profile_id.trim().is_empty()
            && self.profile_id == self.profile_id.trim()
            && canonicalize_control_authority(&self.control_authority)
                .is_some_and(|canonical| canonical == self.control_authority)
            && !self.tailnet_stable_id.trim().is_empty()
            && self.tailnet_stable_id == self.tailnet_stable_id.trim()
            && self.owner_user_id != 0
            && !self.self_node_id.trim().is_empty()
            && self.self_node_id == self.self_node_id.trim()
    }
}

impl fmt::Debug for TailscaleOwnerGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TailscaleOwnerGrant")
            .field("granted_at", &self.granted_at)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleAdmissionRecord {
    pub version: u8,
    pub host_public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_grant: Option<TailscaleOwnerGrant>,
    pub node_bindings: BTreeMap<String, Vec<TailscaleNodeId>>,
    pub blocked_nodes: BTreeSet<TailscaleNodeId>,
}

impl fmt::Debug for TailscaleAdmissionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TailscaleAdmissionRecord")
            .field("version", &self.version)
            .field("has_owner_grant", &self.owner_grant.is_some())
            .field("node_bindings", &self.node_bindings.len())
            .field("blocked_nodes", &self.blocked_nodes.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MagicDnsCommitError {
    Disabled,
    Revoked,
    PolicyChanged,
    BadHandshake,
    Unreadable(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollbackReconcileOutcome {
    NoChange,
    Updated,
    Unreadable(&'static str),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationBindingsRecord {
    pub version: u8,
    pub host_public_key: String,
    pub bindings: BTreeMap<String, String>,
}

impl fmt::Debug for InstallationBindingsRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstallationBindingsRecord")
            .field("version", &self.version)
            .field("bindings", &self.bindings.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationsRecord {
    pub version: u8,
    pub host_public_key: String,
    pub revoked_keys: BTreeSet<String>,
    pub blocked_installations: BTreeSet<String>,
}

impl fmt::Debug for RevocationsRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevocationsRecord")
            .field("version", &self.version)
            .field("revoked_keys", &self.revoked_keys.len())
            .field("blocked_installations", &self.blocked_installations.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldState<T> {
    Absent,
    Valid(T),
    Unreadable(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnOutcome {
    Inserted,
    AlreadyBound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnBindingError {
    InvalidKey(&'static str),
    SelfBinding,
    PairingKeyAsInstallation,
    DeviceNotTrusted,
    KeyRevoked,
    ConflictingBinding,
    Cancelled,
    Unreadable(&'static str),
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallationAdmissionCheck {
    Allowed,
    Blocked,
    Unavailable,
}

#[derive(Clone, PartialEq, Eq)]
pub enum InstallationBindingLookup {
    Known(String),
    Unknown,
    Unavailable,
}

impl fmt::Debug for InstallationBindingLookup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Known(_) => f.write_str("InstallationBindingLookup::Known([redacted])"),
            Self::Unknown => f.write_str("InstallationBindingLookup::Unknown"),
            Self::Unavailable => f.write_str("InstallationBindingLookup::Unavailable"),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct RevokeMutation {
    pub removed_device: bool,
    pub installation_blocked: bool,
    pub blocked_installation: Option<String>,
    pub tailscale_node_blocked: bool,
    pub blocked_nodes: Vec<TailscaleNodeId>,
}

impl fmt::Debug for RevokeMutation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevokeMutation")
            .field("removed_device", &self.removed_device)
            .field("installation_blocked", &self.installation_blocked)
            .field(
                "has_blocked_installation",
                &self.blocked_installation.is_some(),
            )
            .field("tailscale_node_blocked", &self.tailscale_node_blocked)
            .field("blocked_nodes_count", &self.blocked_nodes.len())
            .finish()
    }
}

fn deserialize_present_value<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Trust {
    pub version: u8,
    pub devices: Vec<PairedDevice>,
    pub failed_pins: u8,
    pub pin_locked: bool,
    #[serde(
        default,
        deserialize_with = "deserialize_present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub installation_bindings: Option<serde_json::Value>,
    #[serde(
        default,
        deserialize_with = "deserialize_present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub revocations: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl fmt::Debug for Trust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trust")
            .field("version", &self.version)
            .field("devices", &self.devices.len())
            .field("failed_pins", &self.failed_pins)
            .field("pin_locked", &self.pin_locked)
            .field(
                "installation_bindings",
                &self.installation_bindings.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "revocations",
                &self.revocations.as_ref().map(|_| "[redacted]"),
            )
            .field("extra_keys", &self.extra.len())
            .finish()
    }
}
impl Default for Trust {
    fn default() -> Self {
        Self {
            version: 1,
            devices: Vec::new(),
            failed_pins: 0,
            pin_locked: false,
            installation_bindings: None,
            revocations: None,
            extra: BTreeMap::new(),
        }
    }
}
impl Trust {
    pub fn load(root: &Path) -> Result<Self, &'static str> {
        Self::load_checked(root).map(|(trust, _)| trust)
    }
    /// Strict read-only loader used when checking whether a previously unreadable trust file
    /// has been genuinely repaired on disk. Never renames files and never treats missing or
    /// damaged files as empty default state.
    pub fn load_strict_existing(root: &Path) -> Result<Self, &'static str> {
        let path = root.join("remote-trust.json");
        let bytes = std::fs::read(&path).map_err(|_| "Could not read remote-trust.json")?;
        let mut value = serde_json::from_slice::<Self>(&bytes)
            .ok()
            .filter(|v| {
                v.version == 1 && v.failed_pins <= 5 && (v.failed_pins == 5) == v.pin_locked
            })
            .ok_or("Invalid remote-trust.json")?;
        for device in &mut value.devices {
            device.connected = false;
            device.connected_route = None;
        }
        Ok(value)
    }
    pub fn load_checked(root: &Path) -> Result<(Self, bool), &'static str> {
        let path = root.join("remote-trust.json");
        let bad_path = root.join("remote-trust.json.bad");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let has_bad = bad_path.try_exists().unwrap_or(true);
                return Ok((Self::default(), has_bad));
            }
            Err(_) => return Err("Could not read remote-trust.json"),
        };
        let value = serde_json::from_slice::<Self>(&bytes).ok().filter(|v| {
            v.version == 1 && v.failed_pins <= 5 && (v.failed_pins == 5) == v.pin_locked
        });
        match value {
            Some(mut value) => {
                for device in &mut value.devices {
                    device.connected = false;
                    device.connected_route = None;
                }
                let has_bad = bad_path.try_exists().unwrap_or(true);
                Ok((value, has_bad))
            }
            None => {
                log::warn!(
                    "remote: invalid remote-trust.json; preserving as remote-trust.json.bad"
                );
                std::fs::rename(path, &bad_path)
                    .map_err(|_| "Could not preserve invalid remote-trust.json")?;
                Ok((Self::default(), true))
            }
        }
    }
    pub fn has_host_history(&self) -> bool {
        !self.devices.is_empty()
            || self.failed_pins > 0
            || self.pin_locked
            || self.installation_bindings.is_some()
            || self.revocations.is_some()
            || !self.extra.is_empty()
    }
    #[cfg(test)]
    pub fn save(&self, root: &Path) -> Result<(), &'static str> {
        match self.save_fenced(root, || Ok::<(), std::convert::Infallible>(())) {
            Ok(()) => Ok(()),
            Err(SaveFencedError::Io(err)) => Err(err),
            Err(SaveFencedError::Aborted(never)) => match never {},
        }
    }

    /// Writes `remote-trust.json` to a synced temp file first, then acquires the caller's fence
    /// immediately before each atomic `persist` replacement attempt (releasing it before any
    /// Windows retry sleep). If `before_persist` returns `Err(e)`, the temp file is discarded
    /// without touching `remote-trust.json`.
    pub fn save_fenced<G, E, F>(
        &self,
        root: &Path,
        mut before_persist: F,
    ) -> Result<(), SaveFencedError<E>>
    where
        F: FnMut() -> Result<G, E>,
    {
        std::fs::create_dir_all(root)
            .map_err(|_| SaveFencedError::Io("Could not create remote trust directory"))?;
        let builder = tempfile::Builder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::PermissionsExt;
            let mut builder = builder;
            builder.permissions(std::fs::Permissions::from_mode(0o600));
            builder
        };
        let mut file = builder
            .tempfile_in(root)
            .map_err(|_| SaveFencedError::Io("Could not create remote trust file"))?;
        let mut saved = self.clone();
        for device in &mut saved.devices {
            device.connected = false;
            device.connected_route = None;
        }
        serde_json::to_writer(&mut file, &saved)
            .map_err(|_| SaveFencedError::Io("Could not serialize remote trust"))?;
        file.flush()
            .map_err(|_| SaveFencedError::Io("Could not write remote trust"))?;
        file.as_file()
            .sync_all()
            .map_err(|_| SaveFencedError::Io("Could not sync remote trust"))?;
        // Windows refuses to replace a file while anything holds it open, as a
        // reader or a virus scanner checking the last write briefly does.
        let mut attempts = if cfg!(windows) { 50 } else { 1 };
        loop {
            attempts -= 1;
            let guard = before_persist().map_err(SaveFencedError::Aborted)?;
            let persist_res = file.persist(root.join("remote-trust.json"));
            drop(guard);
            match persist_res {
                Ok(_) => return Ok(()),
                Err(error) if attempts > 0 => {
                    file = error.file;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return Err(SaveFencedError::Io("Could not replace remote trust")),
            }
        }
    }

    pub fn parse_installation_bindings(
        &self,
        host_public_key: &str,
    ) -> FieldState<InstallationBindingsRecord> {
        let Some(raw) = &self.installation_bindings else {
            return FieldState::Absent;
        };
        if decode_key(host_public_key).is_err() {
            return FieldState::Unreadable("Invalid local host public key");
        }
        let Ok(record) = serde_json::from_value::<InstallationBindingsRecord>(raw.clone()) else {
            return FieldState::Unreadable("Remote installation bindings are damaged");
        };
        if record.version != 1 {
            return FieldState::Unreadable("Unsupported installation bindings version");
        }
        if decode_key(&record.host_public_key).is_err() || record.host_public_key != host_public_key
        {
            return FieldState::Unreadable(
                "Installation bindings belong to a different host identity",
            );
        }
        for (pairing_key, installation_key) in &record.bindings {
            if decode_key(pairing_key).is_err()
                || decode_key(installation_key).is_err()
                || installation_key == host_public_key
                || installation_key == pairing_key
            {
                return FieldState::Unreadable("Invalid key in installation bindings");
            }
        }
        FieldState::Valid(record)
    }

    pub fn parse_revocations(&self, host_public_key: &str) -> FieldState<RevocationsRecord> {
        let Some(raw) = &self.revocations else {
            return FieldState::Absent;
        };
        if decode_key(host_public_key).is_err() {
            return FieldState::Unreadable("Invalid local host public key");
        }
        let Ok(record) = serde_json::from_value::<RevocationsRecord>(raw.clone()) else {
            return FieldState::Unreadable("Remote revocation history is damaged");
        };
        if record.version != 1 {
            return FieldState::Unreadable("Unsupported remote revocation history version");
        }
        if decode_key(&record.host_public_key).is_err() || record.host_public_key != host_public_key
        {
            return FieldState::Unreadable(
                "Remote revocation history belongs to a different host identity",
            );
        }
        for key in record
            .revoked_keys
            .iter()
            .chain(record.blocked_installations.iter())
        {
            if decode_key(key).is_err() {
                return FieldState::Unreadable("Invalid key in remote revocation history");
            }
        }
        FieldState::Valid(record)
    }

    pub fn parse_tailscale_admission(
        &self,
        host_public_key: &str,
    ) -> FieldState<TailscaleAdmissionRecord> {
        let Some(raw) = self.extra.get(TAILSCALE_ADMISSION_FIELD) else {
            return FieldState::Absent;
        };
        if decode_key(host_public_key).is_err() {
            return FieldState::Unreadable("Invalid local host public key");
        }
        let Ok(record) = serde_json::from_value::<TailscaleAdmissionRecord>(raw.clone()) else {
            return FieldState::Unreadable("Tailscale admission history is damaged");
        };
        if record.version != 1 {
            return FieldState::Unreadable("Unsupported Tailscale admission history version");
        }
        if decode_key(&record.host_public_key).is_err() || record.host_public_key != host_public_key
        {
            return FieldState::Unreadable(
                "Tailscale admission history belongs to a different host identity",
            );
        }
        if let Some(ref grant) = record.owner_grant {
            if !grant.is_valid() {
                return FieldState::Unreadable("Tailscale owner grant is incomplete");
            }
        }
        for (pairing_key, nodes) in &record.node_bindings {
            if decode_key(pairing_key).is_err() || nodes.iter().any(|node| !node.is_valid()) {
                return FieldState::Unreadable("Invalid Tailscale node binding");
            }
        }
        if record.blocked_nodes.iter().any(|node| !node.is_valid()) {
            return FieldState::Unreadable("Invalid Tailscale blocked node");
        }
        FieldState::Valid(record)
    }

    pub fn tailscale_nodes_for_key(
        &self,
        host_public_key: &str,
        pairing_public_key: &str,
    ) -> FieldState<Vec<TailscaleNodeId>> {
        match self.parse_tailscale_admission(host_public_key) {
            FieldState::Absent => FieldState::Absent,
            FieldState::Valid(record) => match record.node_bindings.get(pairing_public_key) {
                Some(nodes) if !nodes.is_empty() => FieldState::Valid(nodes.clone()),
                _ => FieldState::Absent,
            },
            FieldState::Unreadable(reason) => FieldState::Unreadable(reason),
        }
    }

    pub fn check_tailscale_node_admission(
        &self,
        host_public_key: &str,
        node: &TailscaleNodeId,
    ) -> InstallationAdmissionCheck {
        if decode_key(host_public_key).is_err() || !node.is_valid() {
            return InstallationAdmissionCheck::Unavailable;
        }
        if matches!(
            self.parse_installation_bindings(host_public_key),
            FieldState::Unreadable(_)
        ) {
            return InstallationAdmissionCheck::Unavailable;
        }
        let revocations = match self.parse_revocations(host_public_key) {
            FieldState::Unreadable(_) => return InstallationAdmissionCheck::Unavailable,
            FieldState::Absent => None,
            FieldState::Valid(record) => Some(record),
        };
        match self.parse_tailscale_admission(host_public_key) {
            FieldState::Unreadable(_) => InstallationAdmissionCheck::Unavailable,
            FieldState::Absent => InstallationAdmissionCheck::Allowed,
            FieldState::Valid(record) => {
                if record.blocked_nodes.contains(node) {
                    return InstallationAdmissionCheck::Blocked;
                }
                if let Some(rev) = revocations {
                    if record.node_bindings.iter().any(|(pairing_key, nodes)| {
                        rev.revoked_keys.contains(pairing_key) && nodes.contains(node)
                    }) {
                        return InstallationAdmissionCheck::Blocked;
                    }
                }
                InstallationAdmissionCheck::Allowed
            }
        }
    }

    pub fn set_tailscale_owner_grant(
        &mut self,
        host_public_key: &str,
        grant: Option<TailscaleOwnerGrant>,
    ) -> Result<bool, &'static str> {
        decode_key(host_public_key)?;
        if let Some(ref g) = grant {
            if !g.is_valid() {
                return Err("Tailscale owner grant is incomplete");
            }
            if let FieldState::Unreadable(reason) = self.parse_revocations(host_public_key) {
                return Err(reason);
            }
            if let FieldState::Unreadable(reason) =
                self.parse_installation_bindings(host_public_key)
            {
                return Err(reason);
            }
        }
        let mut record = match self.parse_tailscale_admission(host_public_key) {
            FieldState::Absent => {
                if grant.is_none() {
                    return Ok(false);
                }
                TailscaleAdmissionRecord {
                    version: 1,
                    host_public_key: host_public_key.to_owned(),
                    owner_grant: None,
                    node_bindings: BTreeMap::new(),
                    blocked_nodes: BTreeSet::new(),
                }
            }
            FieldState::Valid(record) => record,
            FieldState::Unreadable(reason) => return Err(reason),
        };
        if record.owner_grant == grant {
            return Ok(false);
        }
        record.owner_grant = grant;
        self.write_tailscale_admission(record)?;
        Ok(true)
    }

    fn write_tailscale_admission(
        &mut self,
        record: TailscaleAdmissionRecord,
    ) -> Result<(), &'static str> {
        if record.owner_grant.is_none()
            && record.node_bindings.is_empty()
            && record.blocked_nodes.is_empty()
        {
            self.extra.remove(TAILSCALE_ADMISSION_FIELD);
        } else {
            let value = serde_json::to_value(&record)
                .map_err(|_| "Could not encode Tailscale admission history")?;
            self.extra.insert(TAILSCALE_ADMISSION_FIELD.into(), value);
        }
        Ok(())
    }

    pub fn learn_tailscale_node_binding(
        &mut self,
        host_public_key: &str,
        pairing_public_key: &str,
        node: TailscaleNodeId,
    ) -> Result<LearnOutcome, LearnBindingError> {
        if decode_key(host_public_key).is_err() || decode_key(pairing_public_key).is_err() {
            return Err(LearnBindingError::InvalidKey("Invalid public key"));
        }
        if !node.is_valid() {
            return Err(LearnBindingError::InvalidKey("Invalid Tailscale node ID"));
        }
        if !self
            .devices
            .iter()
            .any(|device| device.public_key == pairing_public_key)
        {
            return Err(LearnBindingError::DeviceNotTrusted);
        }
        if self.is_key_revoked(host_public_key, pairing_public_key) {
            return Err(LearnBindingError::KeyRevoked);
        }
        let mut record = match self.parse_tailscale_admission(host_public_key) {
            FieldState::Absent => TailscaleAdmissionRecord {
                version: 1,
                host_public_key: host_public_key.to_owned(),
                owner_grant: None,
                node_bindings: BTreeMap::new(),
                blocked_nodes: BTreeSet::new(),
            },
            FieldState::Valid(record) => record,
            FieldState::Unreadable(reason) => return Err(LearnBindingError::Unreadable(reason)),
        };
        let nodes = record
            .node_bindings
            .entry(pairing_public_key.to_owned())
            .or_default();
        if nodes.contains(&node) {
            return Ok(LearnOutcome::AlreadyBound);
        }
        nodes.push(node);
        nodes.sort();
        nodes.dedup();
        self.write_tailscale_admission(record)
            .map_err(LearnBindingError::Unreadable)?;
        Ok(LearnOutcome::Inserted)
    }

    pub fn reconcile_tailscale_rollback(
        &mut self,
        host_public_key: &str,
    ) -> RollbackReconcileOutcome {
        let rev = match self.parse_revocations(host_public_key) {
            FieldState::Unreadable(reason) => return RollbackReconcileOutcome::Unreadable(reason),
            FieldState::Absent => return RollbackReconcileOutcome::NoChange,
            FieldState::Valid(rev) => rev,
        };
        let mut ts = match self.parse_tailscale_admission(host_public_key) {
            FieldState::Unreadable(reason) => return RollbackReconcileOutcome::Unreadable(reason),
            FieldState::Absent => return RollbackReconcileOutcome::NoChange,
            FieldState::Valid(ts) => ts,
        };
        let mut changed = false;
        let revoked_bound_keys: Vec<String> = ts
            .node_bindings
            .keys()
            .filter(|key| rev.revoked_keys.contains(*key))
            .cloned()
            .collect();
        for key in revoked_bound_keys {
            if let Some(nodes) = ts.node_bindings.remove(&key) {
                changed = true;
                for node in nodes {
                    ts.blocked_nodes.insert(node);
                }
            }
        }
        if !changed {
            return RollbackReconcileOutcome::NoChange;
        }
        match self.write_tailscale_admission(ts) {
            Ok(()) => RollbackReconcileOutcome::Updated,
            Err(reason) => RollbackReconcileOutcome::Unreadable(reason),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_magicdns_confirmed_pairing(
        &mut self,
        host_public_key: &str,
        pairing_public_key: &[u8],
        name: String,
        now: DateTime<Utc>,
        installation_public_key: &str,
        peer_node: &TailscaleNodeId,
        expected_grant_scope: &TailscaleOwnerScope,
    ) -> Result<(), MagicDnsCommitError> {
        if pairing_public_key.len() != 32
            || decode_key(host_public_key).is_err()
            || decode_key(installation_public_key).is_err()
            || !peer_node.is_valid()
        {
            return Err(MagicDnsCommitError::BadHandshake);
        }
        let encoded_pairing = encode_key(pairing_public_key);
        if installation_public_key == host_public_key || installation_public_key == encoded_pairing
        {
            return Err(MagicDnsCommitError::BadHandshake);
        }
        if let FieldState::Unreadable(reason) = self.parse_revocations(host_public_key) {
            return Err(MagicDnsCommitError::Unreadable(reason));
        }
        if let FieldState::Unreadable(reason) = self.parse_installation_bindings(host_public_key) {
            return Err(MagicDnsCommitError::Unreadable(reason));
        }
        let ts_record = match self.parse_tailscale_admission(host_public_key) {
            FieldState::Valid(record) => record,
            FieldState::Absent => return Err(MagicDnsCommitError::Disabled),
            FieldState::Unreadable(reason) => return Err(MagicDnsCommitError::Unreadable(reason)),
        };
        let Some(ref grant) = ts_record.owner_grant else {
            return Err(MagicDnsCommitError::Disabled);
        };
        if grant.scope() != *expected_grant_scope {
            return Err(MagicDnsCommitError::PolicyChanged);
        }
        if self.is_key_revoked(host_public_key, &encoded_pairing) {
            return Err(MagicDnsCommitError::Revoked);
        }
        match self.check_installation_admission(host_public_key, installation_public_key) {
            InstallationAdmissionCheck::Allowed => {}
            InstallationAdmissionCheck::Blocked => return Err(MagicDnsCommitError::Revoked),
            InstallationAdmissionCheck::Unavailable => return Err(MagicDnsCommitError::Disabled),
        }
        match self.check_tailscale_node_admission(host_public_key, peer_node) {
            InstallationAdmissionCheck::Allowed => {}
            InstallationAdmissionCheck::Blocked => return Err(MagicDnsCommitError::Revoked),
            InstallationAdmissionCheck::Unavailable => return Err(MagicDnsCommitError::Disabled),
        }
        let mut next = self.clone();
        next.record_paired_for_host(Some(host_public_key), pairing_public_key, name, now)
            .map_err(|_| MagicDnsCommitError::BadHandshake)?;
        next.learn_installation_binding(host_public_key, &encoded_pairing, installation_public_key)
            .map_err(|err| match err {
                LearnBindingError::KeyRevoked => MagicDnsCommitError::Revoked,
                LearnBindingError::Unreadable(reason) => MagicDnsCommitError::Unreadable(reason),
                _ => MagicDnsCommitError::BadHandshake,
            })?;
        next.learn_tailscale_node_binding(host_public_key, &encoded_pairing, peer_node.clone())
            .map_err(|err| match err {
                LearnBindingError::KeyRevoked => MagicDnsCommitError::Revoked,
                LearnBindingError::Unreadable(reason) => MagicDnsCommitError::Unreadable(reason),
                _ => MagicDnsCommitError::BadHandshake,
            })?;
        *self = next;
        Ok(())
    }

    pub fn is_key_revoked(&self, host_public_key: &str, pairing_public_key: &str) -> bool {
        matches!(
            self.parse_revocations(host_public_key),
            FieldState::Valid(record) if record.revoked_keys.contains(pairing_public_key)
        )
    }

    pub fn binding_for_key(
        &self,
        host_public_key: &str,
        pairing_public_key: &str,
    ) -> InstallationBindingLookup {
        match self.parse_installation_bindings(host_public_key) {
            FieldState::Absent => InstallationBindingLookup::Unknown,
            FieldState::Valid(record) => match record.bindings.get(pairing_public_key) {
                Some(installation) => InstallationBindingLookup::Known(installation.clone()),
                None => InstallationBindingLookup::Unknown,
            },
            FieldState::Unreadable(_) => InstallationBindingLookup::Unavailable,
        }
    }

    pub fn check_installation_admission(
        &self,
        host_public_key: &str,
        installation_public_key: &str,
    ) -> InstallationAdmissionCheck {
        if decode_key(host_public_key).is_err()
            || decode_key(installation_public_key).is_err()
            || host_public_key == installation_public_key
        {
            return InstallationAdmissionCheck::Unavailable;
        }
        let bindings = match self.parse_installation_bindings(host_public_key) {
            FieldState::Unreadable(_) => return InstallationAdmissionCheck::Unavailable,
            FieldState::Absent => None,
            FieldState::Valid(record) => Some(record),
        };
        match self.parse_revocations(host_public_key) {
            FieldState::Unreadable(_) => InstallationAdmissionCheck::Unavailable,
            FieldState::Valid(record) => {
                if record
                    .blocked_installations
                    .contains(installation_public_key)
                {
                    return InstallationAdmissionCheck::Blocked;
                }
                // Reconcile any recovered binding for an already-revoked pairing key before
                // permitting automatic admission.
                if let Some(bindings) = bindings {
                    if bindings.bindings.iter().any(|(pairing_key, bound_inst)| {
                        bound_inst == installation_public_key
                            && record.revoked_keys.contains(pairing_key)
                    }) {
                        return InstallationAdmissionCheck::Blocked;
                    }
                }
                InstallationAdmissionCheck::Allowed
            }
            FieldState::Absent => InstallationAdmissionCheck::Allowed,
        }
    }

    pub fn resolve_unique_device_key(&self, target_fingerprint: &str) -> Result<String, String> {
        let mut matches = self
            .devices
            .iter()
            .filter(|device| device.fingerprint == target_fingerprint);
        let Some(first) = matches.next() else {
            return Err(format!(
                "No paired device has fingerprint {target_fingerprint}."
            ));
        };
        if matches.next().is_some() {
            return Err(format!(
                "Multiple paired devices share fingerprint {target_fingerprint}."
            ));
        }
        let decoded = decode_key(&first.public_key)
            .map_err(|_| format!("Paired device {target_fingerprint} has an invalid key."))?;
        if fingerprint(&decoded) != target_fingerprint {
            return Err(format!(
                "Paired device {target_fingerprint} has a mismatched key."
            ));
        }
        Ok(first.public_key.clone())
    }

    pub fn learn_installation_binding(
        &mut self,
        host_public_key: &str,
        pairing_public_key: &str,
        installation_public_key: &str,
    ) -> Result<LearnOutcome, LearnBindingError> {
        if decode_key(host_public_key).is_err()
            || decode_key(pairing_public_key).is_err()
            || decode_key(installation_public_key).is_err()
        {
            return Err(LearnBindingError::InvalidKey("Invalid public key"));
        }
        if installation_public_key == host_public_key {
            return Err(LearnBindingError::SelfBinding);
        }
        if installation_public_key == pairing_public_key {
            return Err(LearnBindingError::PairingKeyAsInstallation);
        }
        if !self
            .devices
            .iter()
            .any(|device| device.public_key == pairing_public_key)
        {
            return Err(LearnBindingError::DeviceNotTrusted);
        }
        if self.is_key_revoked(host_public_key, pairing_public_key) {
            return Err(LearnBindingError::KeyRevoked);
        }
        let mut record = match self.parse_installation_bindings(host_public_key) {
            FieldState::Absent => InstallationBindingsRecord {
                version: 1,
                host_public_key: host_public_key.to_owned(),
                bindings: BTreeMap::new(),
            },
            FieldState::Valid(record) => record,
            FieldState::Unreadable(reason) => return Err(LearnBindingError::Unreadable(reason)),
        };
        if let Some(existing) = record.bindings.get(pairing_public_key) {
            return if existing == installation_public_key {
                Ok(LearnOutcome::AlreadyBound)
            } else {
                Err(LearnBindingError::ConflictingBinding)
            };
        }
        record.bindings.insert(
            pairing_public_key.to_owned(),
            installation_public_key.to_owned(),
        );
        self.installation_bindings = Some(
            serde_json::to_value(&record)
                .map_err(|_| LearnBindingError::Unreadable("Could not encode bindings"))?,
        );
        Ok(LearnOutcome::Inserted)
    }

    pub fn apply_revoke_key(
        &mut self,
        host_public_key: &str,
        pairing_public_key: &str,
        known_installation_key: Option<&str>,
    ) -> Result<RevokeMutation, &'static str> {
        self.apply_revoke_key_with_nodes(
            host_public_key,
            pairing_public_key,
            known_installation_key,
            &[],
        )
    }

    pub fn apply_revoke_key_with_nodes(
        &mut self,
        host_public_key: &str,
        pairing_public_key: &str,
        known_installation_key: Option<&str>,
        known_nodes: &[TailscaleNodeId],
    ) -> Result<RevokeMutation, &'static str> {
        decode_key(host_public_key)?;
        decode_key(pairing_public_key)?;
        let mut revocations = match self.parse_revocations(host_public_key) {
            FieldState::Absent => RevocationsRecord {
                version: 1,
                host_public_key: host_public_key.to_owned(),
                revoked_keys: BTreeSet::new(),
                blocked_installations: BTreeSet::new(),
            },
            FieldState::Valid(record) => record,
            FieldState::Unreadable(reason) => return Err(reason),
        };
        let valid_known_inst = known_installation_key
            .filter(|inst| decode_key(inst).is_ok() && *inst != host_public_key)
            .map(str::to_owned);
        let blocked_installation = match self.parse_installation_bindings(host_public_key) {
            FieldState::Valid(mut bindings) => {
                let bound = bindings.bindings.remove(pairing_public_key);
                self.installation_bindings = if bindings.bindings.is_empty() {
                    None
                } else {
                    Some(
                        serde_json::to_value(&bindings)
                            .map_err(|_| "Could not encode installation bindings")?,
                    )
                };
                bound.or(valid_known_inst)
            }
            FieldState::Absent => valid_known_inst,
            // Preserve damaged, newer, or foreign bindings untouched.
            FieldState::Unreadable(_) => valid_known_inst,
        };
        let valid_known_nodes: Vec<TailscaleNodeId> = known_nodes
            .iter()
            .filter(|node| node.is_valid())
            .cloned()
            .collect();
        let mut blocked_nodes: BTreeSet<TailscaleNodeId> = BTreeSet::new();
        let tailscale_node_blocked = match self.parse_tailscale_admission(host_public_key) {
            FieldState::Valid(mut ts) => {
                if let Some(bound_nodes) = ts.node_bindings.remove(pairing_public_key) {
                    for node in bound_nodes {
                        blocked_nodes.insert(node);
                    }
                }
                for node in valid_known_nodes {
                    blocked_nodes.insert(node);
                }
                let blocked_any = !blocked_nodes.is_empty();
                for node in &blocked_nodes {
                    ts.blocked_nodes.insert(node.clone());
                }
                self.write_tailscale_admission(ts)?;
                blocked_any
            }
            FieldState::Absent => {
                if valid_known_nodes.is_empty() {
                    false
                } else {
                    let mut ts = TailscaleAdmissionRecord {
                        version: 1,
                        host_public_key: host_public_key.to_owned(),
                        owner_grant: None,
                        node_bindings: BTreeMap::new(),
                        blocked_nodes: BTreeSet::new(),
                    };
                    for node in valid_known_nodes {
                        blocked_nodes.insert(node.clone());
                        ts.blocked_nodes.insert(node);
                    }
                    self.write_tailscale_admission(ts)?;
                    true
                }
            }
            // Preserve damaged, newer, or foreign Tailscale history untouched while still revoking
            // the exact key and any known installation block.
            FieldState::Unreadable(_) => false,
        };
        let before = self.devices.len();
        self.devices
            .retain(|device| device.public_key != pairing_public_key);
        let removed_device = self.devices.len() != before;
        revocations
            .revoked_keys
            .insert(pairing_public_key.to_owned());
        let installation_blocked = if let Some(inst) = &blocked_installation {
            revocations.blocked_installations.insert(inst.clone());
            true
        } else {
            false
        };
        self.revocations = Some(
            serde_json::to_value(&revocations)
                .map_err(|_| "Could not encode remote revocation history")?,
        );
        Ok(RevokeMutation {
            removed_device,
            installation_blocked,
            blocked_installation,
            tailscale_node_blocked,
            blocked_nodes: blocked_nodes.into_iter().collect(),
        })
    }

    pub fn record_failed_pin(&mut self) {
        self.failed_pins = (self.failed_pins + 1).min(5);
        self.pin_locked = self.failed_pins == 5;
    }
    pub fn unlock(&mut self) {
        self.failed_pins = 0;
        self.pin_locked = false;
    }
    #[cfg(test)]
    pub fn record_paired_pin(
        &mut self,
        public_key: &[u8],
        name: String,
        now: DateTime<Utc>,
    ) -> Result<(), &'static str> {
        self.record_paired_pin_for_host(None, public_key, name, now)
    }
    pub fn record_paired_pin_for_host(
        &mut self,
        host_public_key: Option<&str>,
        public_key: &[u8],
        name: String,
        now: DateTime<Utc>,
    ) -> Result<(), &'static str> {
        if self.pin_locked {
            return Err("PIN entry is locked. Unlock it in Settings.");
        }
        self.record_paired_for_host(host_public_key, public_key, name, now)?;
        self.failed_pins = 0;
        Ok(())
    }
    #[cfg(test)]
    pub fn record_paired(
        &mut self,
        public_key: &[u8],
        name: String,
        now: DateTime<Utc>,
    ) -> Result<(), &'static str> {
        self.record_paired_for_host(None, public_key, name, now)
    }
    pub fn record_paired_for_host(
        &mut self,
        host_public_key: Option<&str>,
        public_key: &[u8],
        name: String,
        now: DateTime<Utc>,
    ) -> Result<(), &'static str> {
        if public_key.len() != 32 {
            return Err("Invalid device public key");
        }
        let encoded = encode_key(public_key);
        if let Some(host_pub) = host_public_key {
            match self.parse_revocations(host_pub) {
                FieldState::Unreadable(_) => {
                    return Err(
                        "Cannot pair a new device while remote revocation history is unreadable.",
                    );
                }
                FieldState::Valid(record) if record.revoked_keys.contains(&encoded) => {
                    return Err("This device key was revoked and cannot be paired again.");
                }
                FieldState::Absent | FieldState::Valid(_) => {}
            }
        }
        let fingerprint = fingerprint(public_key);
        if let Some(device) = self.devices.iter_mut().find(|d| d.public_key == encoded) {
            device.name = name;
            device.last_seen_at = now;
        } else {
            self.devices.push(PairedDevice {
                fingerprint,
                name,
                public_key: encoded,
                paired_at: now,
                last_seen_at: now,
                connected: false,
                connected_route: None,
                kind: DeviceKind::Unknown,
            });
        }
        Ok(())
    }
    pub fn revoke(&mut self, fingerprint: &str) -> bool {
        let count = self.devices.len();
        self.devices.retain(|d| d.fingerprint != fingerprint);
        self.devices.len() != count
    }
}

pub fn validate_pin(pin: &str) -> Result<(), &'static str> {
    runner_core::remote::validate_pin_format(pin).map_err(runner_core::remote::PinError::message)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v021_locked_trust_loads_and_record_paired_preserves_file_invariant() {
        let root = tempfile::tempdir().unwrap();
        let legacy = br#"{
            "version": 1,
            "devices": [{
                "name": "Existing",
                "fingerprint": "f35e 5616 160a 30bf 3c6e",
                "public_key": "3p7bfXt9wbTTW2HC7OQ1Nz+DQ8hbeGdNrfx+FG+IK08=",
                "paired_at": "2026-10-22T00:00:00Z",
                "last_seen_at": "2026-10-23T00:00:00Z",
                "kind": "computer",
                "connected": false
            }],
            "failed_pins": 5,
            "pin_locked": true
        }"#;
        std::fs::write(root.path().join("remote-trust.json"), legacy).unwrap();
        let mut trust = Trust::load(root.path()).unwrap();
        assert_eq!(trust.failed_pins, 5);
        assert!(trust.pin_locked);
        assert_eq!(trust.devices.len(), 1);

        let now = Utc::now();
        // PIN pairing is blocked while locked, while link pairing still succeeds without unlocking.
        assert!(trust
            .record_paired_pin(&[3; 32], "PIN Laptop".into(), now)
            .is_err());
        trust
            .record_paired(&[3; 32], "New Laptop".into(), now)
            .unwrap();
        assert_eq!(trust.failed_pins, 5);
        assert!(trust.pin_locked);
        assert_eq!(trust.devices.len(), 2);
        trust.save(root.path()).unwrap();

        let mut restored = Trust::load(root.path()).unwrap();
        assert!(!root.path().join("remote-trust.json.bad").exists());
        assert_eq!(restored.devices, trust.devices);
        assert_eq!(restored.failed_pins, 5);
        assert!(restored.pin_locked);
        assert!(restored.revoke(&fingerprint(&[3; 32])));
        restored.save(root.path()).unwrap();
        assert_eq!(Trust::load(root.path()).unwrap().devices.len(), 1);
    }

    #[test]
    fn pin_validation_requires_six_ascii_digits() {
        for pin in ["001234", "019438", "000000", "123456", "121212", "987654"] {
            assert!(validate_pin(pin).is_ok());
        }
        for pin in [
            "",
            "12345",
            "1234567",
            "0123456789",
            "１２３４５６",
            " 123456",
            "123456\n",
            "12345a",
        ] {
            assert_eq!(
                validate_pin(pin),
                Err("The PIN must be exactly six digits.")
            );
        }
    }

    #[test]
    fn failures_survive_restart_lock_at_five_and_success_resets_the_count() {
        let root = tempfile::tempdir().unwrap();
        let mut trust = Trust::default();
        for count in 1..=5 {
            trust.record_failed_pin();
            trust.save(root.path()).unwrap();
            trust = Trust::load(root.path()).unwrap();
            assert_eq!(trust.failed_pins, count);
            assert_eq!(trust.pin_locked, count == 5);
        }
        let now = Utc::now();
        assert!(trust
            .record_paired_pin(&[3; 32], "Browser".into(), now)
            .is_err());
        trust.record_failed_pin();
        assert_eq!(trust.failed_pins, 5);
        trust.unlock();
        assert_eq!(trust.failed_pins, 0);
        assert!(!trust.pin_locked);
        trust.record_failed_pin();
        assert_eq!(trust.failed_pins, 1);
        // Link pairing preserves failed_pins without resetting it.
        trust.record_paired(&[4; 32], "Link".into(), now).unwrap();
        assert_eq!(trust.failed_pins, 1);
        // PIN pairing resets failed_pins on success.
        trust
            .record_paired_pin(&[3; 32], "Browser".into(), now)
            .unwrap();
        assert_eq!(trust.failed_pins, 0);
        trust.save(root.path()).unwrap();
        let mut restored = Trust::load(root.path()).unwrap();
        assert_eq!(restored.devices, trust.devices);
        assert!(restored.revoke(&fingerprint(&[3; 32])));
        assert!(restored.revoke(&fingerprint(&[4; 32])));
        restored.save(root.path()).unwrap();
        assert!(Trust::load(root.path()).unwrap().devices.is_empty());
    }
    #[test]
    fn kinds_survive_a_restart_and_a_trust_file_from_before_them_loads_as_unknown() {
        let root = tempfile::tempdir().unwrap();
        let mut trust = Trust::default();
        trust
            .record_paired(&[3; 32], "Phone".into(), Utc::now())
            .unwrap();
        assert_eq!(trust.devices[0].kind, DeviceKind::Unknown);
        trust.devices[0].kind = DeviceKind::Phone;
        trust.save(root.path()).unwrap();
        let restored = Trust::load(root.path()).unwrap();
        assert_eq!(restored.devices[0].kind, DeviceKind::Phone);
        trust
            .record_paired(&[3; 32], "Renamed".into(), Utc::now())
            .unwrap();
        assert_eq!(trust.devices[0].kind, DeviceKind::Phone);

        let mut value = serde_json::to_value(&restored).unwrap();
        value["devices"][0].as_object_mut().unwrap().remove("kind");
        std::fs::write(root.path().join("remote-trust.json"), value.to_string()).unwrap();
        let legacy = Trust::load(root.path()).unwrap();
        assert_eq!(legacy.devices.len(), 1);
        assert_eq!(legacy.devices[0].kind, DeviceKind::Unknown);
        assert!(!root.path().join("remote-trust.json.bad").exists());
    }
    #[test]
    fn trust_file_is_replaced_privately_and_bad_data_preserved() {
        let root = tempfile::tempdir().unwrap();
        let mut trust = Trust::default();
        trust.save(root.path()).unwrap();
        trust
            .record_paired(&[3; 32], "Laptop".into(), Utc::now())
            .unwrap();
        trust.save(root.path()).unwrap();
        assert_eq!(Trust::load(root.path()).unwrap().devices.len(), 1);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(root.path().join("remote-trust.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        for bad in [
            "{",
            r#"{"version":2,"devices":[],"failed_pins":0,"pin_locked":false}"#,
        ] {
            std::fs::write(root.path().join("remote-trust.json"), bad).unwrap();
            assert!(Trust::load(root.path()).unwrap().devices.is_empty());
            assert_eq!(
                std::fs::read_to_string(root.path().join("remote-trust.json.bad")).unwrap(),
                bad
            );
        }
    }

    #[test]
    fn save_replaces_the_file_once_a_reader_lets_go() {
        let root = tempfile::tempdir().unwrap();
        let mut trust = Trust::default();
        trust.save(root.path()).unwrap();
        let reader = std::fs::File::open(root.path().join("remote-trust.json")).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(reader);
        });
        trust.failed_pins = 1;
        trust.save(root.path()).unwrap();
        release.join().unwrap();
        assert_eq!(Trust::load(root.path()).unwrap().failed_pins, 1);
    }

    #[test]
    fn bindings_revocations_rollback_round_trip_and_two_keys_per_installation() {
        let root = tempfile::tempdir().unwrap();
        let host = runner_core::remote::HostKey::generate().unwrap();
        let host_pub = encode_key(&host.public);
        let inst = runner_core::remote::HostKey::generate().unwrap();
        let inst_pub = encode_key(&inst.public);
        let other_inst = runner_core::remote::HostKey::generate().unwrap();
        let other_inst_pub = encode_key(&other_inst.public);
        let key1 = runner_core::remote::HostKey::generate().unwrap();
        let key2 = runner_core::remote::HostKey::generate().unwrap();
        let key3 = runner_core::remote::HostKey::generate().unwrap();
        let k1 = encode_key(&key1.public);
        let k2 = encode_key(&key2.public);

        // Seed a #1867-shaped file with extra opaque Tailscale fields alongside v1 trust.
        let ts_bindings = serde_json::json!({
            "version": 1,
            "host_public_key": &host_pub,
            "nodes": { &k1: "node-abc" }
        });
        let ts_revocations = serde_json::json!({
            "version": 1,
            "host_public_key": &host_pub,
            "blocked_nodes": ["node-old"]
        });
        let initial_json = serde_json::json!({
            "version": 1,
            "devices": [],
            "failed_pins": 0,
            "pin_locked": false,
            "tailscale_node_bindings": ts_bindings,
            "tailscale_revocations": ts_revocations
        });
        std::fs::write(
            root.path().join("remote-trust.json"),
            serde_json::to_vec(&initial_json).unwrap(),
        )
        .unwrap();

        let mut trust = Trust::load(root.path()).unwrap();
        assert!(trust.has_host_history());
        let now = Utc::now();
        // Two keys from the SAME installation with duplicate names: both coexist cleanly.
        trust
            .record_paired_for_host(Some(&host_pub), &key1.public, "MacBook Pro".into(), now)
            .unwrap();
        trust
            .record_paired_for_host(Some(&host_pub), &key2.public, "MacBook Pro".into(), now)
            .unwrap();
        assert_eq!(trust.devices.len(), 2);

        // Self-binding is rejected.
        assert_eq!(
            trust.learn_installation_binding(&host_pub, &k1, &host_pub),
            Err(LearnBindingError::SelfBinding)
        );
        // Learn same installation on both keys; repeat is a no-op; conflicting reassignment fails.
        assert_eq!(
            trust.learn_installation_binding(&host_pub, &k1, &inst_pub),
            Ok(LearnOutcome::Inserted)
        );
        assert_eq!(
            trust.learn_installation_binding(&host_pub, &k1, &inst_pub),
            Ok(LearnOutcome::AlreadyBound)
        );
        assert_eq!(
            trust.learn_installation_binding(&host_pub, &k1, &other_inst_pub),
            Err(LearnBindingError::ConflictingBinding)
        );
        assert_eq!(
            trust.learn_installation_binding(&host_pub, &k2, &inst_pub),
            Ok(LearnOutcome::Inserted)
        );
        assert_eq!(
            trust.check_installation_admission(&host_pub, &inst_pub),
            InstallationAdmissionCheck::Allowed
        );

        // Revoke ONLY key1: sibling key2 remains trusted, while installation is blocked from
        // future automatic admission and exact key1 is rejected on explicit re-pair.
        let mutation = trust.apply_revoke_key(&host_pub, &k1, None).unwrap();
        assert!(mutation.removed_device);
        assert!(mutation.installation_blocked);
        assert_eq!(
            mutation.blocked_installation.as_deref(),
            Some(inst_pub.as_str())
        );
        assert_eq!(trust.devices.len(), 1);
        assert_eq!(trust.devices[0].public_key, k2);
        assert!(trust.is_key_revoked(&host_pub, &k1));
        assert!(!trust.is_key_revoked(&host_pub, &k2));
        assert_eq!(
            trust.check_installation_admission(&host_pub, &inst_pub),
            InstallationAdmissionCheck::Blocked
        );
        assert!(trust
            .record_paired_for_host(Some(&host_pub), &key1.public, "Replay".into(), now)
            .is_err());

        // A fresh explicit key (key3) can still be paired without clearing the installation block.
        trust
            .record_paired_for_host(Some(&host_pub), &key3.public, "MacBook Pro".into(), now)
            .unwrap();
        assert_eq!(
            trust.check_installation_admission(&host_pub, &inst_pub),
            InstallationAdmissionCheck::Blocked
        );
        trust.save(root.path()).unwrap();

        // Reload (#1867 -> #1924 -> #1867 round trip): all three records survive intact!
        let mut reloaded = Trust::load(root.path()).unwrap();
        assert_eq!(reloaded.extra["tailscale_node_bindings"], ts_bindings);
        assert_eq!(reloaded.extra["tailscale_revocations"], ts_revocations);
        assert!(reloaded.is_key_revoked(&host_pub, &k1));
        assert_eq!(
            reloaded.check_installation_admission(&host_pub, &inst_pub),
            InstallationAdmissionCheck::Blocked
        );
        assert_eq!(
            reloaded.binding_for_key(&host_pub, &k2),
            InstallationBindingLookup::Known(inst_pub)
        );

        // Full #1867 -> #1924 -> #1867 rollback reconciliation:
        // 1. On #1867, set owner grant and learn Tailscale node for k2 (and a fresh key4).
        let scope = TailscaleOwnerScope {
            profile_id: "prof-rollback".into(),
            control_authority: "https://controlplane.tailscale.com".into(),
            tailnet_stable_id: "T-rollback".into(),
            owner_user_id: 42,
            self_node_id: "node-host".into(),
        };
        let node_client = TailscaleNodeId {
            control_authority: "https://controlplane.tailscale.com".into(),
            tailnet_stable_id: "T-rollback".into(),
            node_id: "node-client-1".into(),
        };
        assert!(reloaded
            .set_tailscale_owner_grant(
                &host_pub,
                Some(TailscaleOwnerGrant::from_scope(&scope, now))
            )
            .unwrap());
        assert_eq!(
            reloaded
                .learn_tailscale_node_binding(&host_pub, &k2, node_client.clone())
                .unwrap(),
            LearnOutcome::Inserted
        );
        reloaded.save(root.path()).unwrap();

        // 2. Simulate downgrade to #1924: #1924 preserves unknown `extra["tailscale_admission"]`
        //    untouched while revoking k2 via `revocations.revoked_keys` without updating node blocks.
        let mut downgraded = Trust::load(root.path()).unwrap();
        let raw_before_1924 = downgraded
            .extra
            .get(TAILSCALE_ADMISSION_FIELD)
            .cloned()
            .unwrap();
        downgraded.devices.retain(|d| d.public_key != k2);
        let mut rev_1924 = match downgraded.parse_revocations(&host_pub) {
            FieldState::Valid(r) => r,
            _ => panic!("expected valid revocations"),
        };
        rev_1924.revoked_keys.insert(k2.clone());
        downgraded.revocations = Some(serde_json::to_value(rev_1924).unwrap());
        downgraded.save(root.path()).unwrap();

        // 3. Upgrade back to #1867: before any new connection, startup rollback reconciliation
        //    detects k2 in `revocations.revoked_keys`, persists `node_client` into `blocked_nodes`,
        //    and blocks automatic pairing even if the client rotates to a brand-new installation key!
        let mut upgraded = Trust::load(root.path()).unwrap();
        assert_eq!(
            upgraded.extra.get(TAILSCALE_ADMISSION_FIELD),
            Some(&raw_before_1924)
        );
        assert_eq!(
            upgraded.reconcile_tailscale_rollback(&host_pub),
            RollbackReconcileOutcome::Updated
        );
        upgraded.save(root.path()).unwrap();
        let after_restart = Trust::load(root.path()).unwrap();
        let rotated_inst = runner_core::remote::HostKey::generate().unwrap();
        let rotated_inst_pub = encode_key(&rotated_inst.public);
        assert_eq!(
            after_restart.check_installation_admission(&host_pub, &rotated_inst_pub),
            InstallationAdmissionCheck::Allowed
        );
        assert_eq!(
            after_restart.check_tailscale_node_admission(&host_pub, &node_client),
            InstallationAdmissionCheck::Blocked,
            "retained Tailscale node from #1924 revoke must block automatic pairing even with a rotated installation key"
        );
    }

    #[test]
    fn unreadable_bindings_and_revocations_variants_preserve_raw_fields_and_enforce_policy() {
        let root = tempfile::tempdir().unwrap();
        let host = runner_core::remote::HostKey::generate().unwrap();
        let foreign = runner_core::remote::HostKey::generate().unwrap();
        let inst = runner_core::remote::HostKey::generate().unwrap();
        let key1 = runner_core::remote::HostKey::generate().unwrap();
        let key2 = runner_core::remote::HostKey::generate().unwrap();
        let host_pub = encode_key(&host.public);
        let foreign_pub = encode_key(&foreign.public);
        let inst_pub = encode_key(&inst.public);
        let k1 = encode_key(&key1.public);

        let bad_values = [
            ("damaged", serde_json::json!("not-an-object")),
            (
                "future_version",
                serde_json::json!({ "version": 2, "host_public_key": &host_pub }),
            ),
            (
                "foreign_host",
                serde_json::json!({ "version": 1, "host_public_key": &foreign_pub }),
            ),
        ];

        // 1. Unreadable bindings with writable revocations: preserve raw bindings, disable
        //    automatic admission, still allow exact-key revoke (and include known in-memory inst if provided).
        for (label, raw_bindings) in &bad_values {
            let mut trust = Trust::default();
            trust
                .record_paired_for_host(Some(&host_pub), &key1.public, "Laptop".into(), Utc::now())
                .unwrap();
            trust.installation_bindings = Some(raw_bindings.clone());
            trust.save(root.path()).unwrap();

            let mut loaded = Trust::load(root.path()).unwrap();
            assert_eq!(loaded.devices.len(), 1, "{label}");
            assert_eq!(
                loaded.check_installation_admission(&host_pub, &inst_pub),
                InstallationAdmissionCheck::Unavailable,
                "{label}"
            );
            assert_eq!(
                loaded.binding_for_key(&host_pub, &k1),
                InstallationBindingLookup::Unavailable,
                "{label}"
            );
            let m = loaded.apply_revoke_key(&host_pub, &k1, None).unwrap();
            assert!(m.removed_device, "{label}");
            assert!(
                !m.installation_blocked,
                "{label}: unknown binding must report false"
            );
            assert_eq!(
                loaded.installation_bindings.as_ref(),
                Some(raw_bindings),
                "{label}: raw bindings must be preserved untouched"
            );
            loaded.save(root.path()).unwrap();
            let after = Trust::load(root.path()).unwrap();
            assert_eq!(after.installation_bindings.as_ref(), Some(raw_bindings));
            assert!(after.is_key_revoked(&host_pub, &k1));
        }

        // 2. Unreadable revocations: preserve raw value, refuse new grants & revoke mutation,
        //    disable automatic admission, keep existing valid device rows readable.
        for (label, raw_revocations) in &bad_values {
            let mut trust = Trust::default();
            trust
                .record_paired_for_host(Some(&host_pub), &key1.public, "Laptop".into(), Utc::now())
                .unwrap();
            trust.revocations = Some(raw_revocations.clone());
            trust.save(root.path()).unwrap();

            let mut loaded = Trust::load(root.path()).unwrap();
            assert_eq!(loaded.devices.len(), 1, "{label}");
            assert_eq!(
                loaded.check_installation_admission(&host_pub, &inst_pub),
                InstallationAdmissionCheck::Unavailable,
                "{label}"
            );
            assert!(
                loaded
                    .record_paired_for_host(
                        Some(&host_pub),
                        &key2.public,
                        "New Peer".into(),
                        Utc::now()
                    )
                    .is_err(),
                "{label}: must refuse new grants while revocations are unreadable"
            );
            assert!(
                loaded
                    .apply_revoke_key(&host_pub, &k1, Some(&inst_pub))
                    .is_err(),
                "{label}: must fail revoke rather than dropping row without saving revocation"
            );
            assert_eq!(loaded.devices.len(), 1, "{label}: row must remain intact");
            assert_eq!(loaded.revocations.as_ref(), Some(raw_revocations));
        }
    }

    #[test]
    fn damaged_null_incomplete_records_pairing_key_rejection_recovered_block_and_redaction() {
        let root = tempfile::tempdir().unwrap();
        let host = runner_core::remote::HostKey::generate().unwrap();
        let inst = runner_core::remote::HostKey::generate().unwrap();
        let key1 = runner_core::remote::HostKey::generate().unwrap();
        let host_pub = encode_key(&host.public);
        let inst_pub = encode_key(&inst.public);
        let k1 = encode_key(&key1.public);

        // 1. Explicit JSON null is preserved as Unreadable (never interpreted as Absent).
        let null_json = serde_json::json!({
            "version": 1,
            "devices": [],
            "failed_pins": 0,
            "pin_locked": false,
            "installation_bindings": null,
            "revocations": null
        });
        std::fs::write(
            root.path().join("remote-trust.json"),
            serde_json::to_vec(&null_json).unwrap(),
        )
        .unwrap();
        let loaded_null = Trust::load(root.path()).unwrap();
        assert_eq!(
            loaded_null.installation_bindings,
            Some(serde_json::Value::Null)
        );
        assert_eq!(loaded_null.revocations, Some(serde_json::Value::Null));
        assert!(matches!(
            loaded_null.parse_installation_bindings(&host_pub),
            FieldState::Unreadable(_)
        ));
        assert!(matches!(
            loaded_null.parse_revocations(&host_pub),
            FieldState::Unreadable(_)
        ));
        assert_eq!(
            loaded_null.check_installation_admission(&host_pub, &inst_pub),
            InstallationAdmissionCheck::Unavailable
        );
        loaded_null.save(root.path()).unwrap();
        let saved_null: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.path().join("remote-trust.json")).unwrap())
                .unwrap();
        assert_eq!(
            saved_null.get("installation_bindings"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(
            saved_null.get("revocations"),
            Some(&serde_json::Value::Null)
        );

        // 2. Incomplete v1 records missing required collections are Unreadable (never empty).
        for incomplete in [
            serde_json::json!({"version": 1, "host_public_key": &host_pub}),
            serde_json::json!({"version": 1, "host_public_key": &host_pub, "bindings": null}),
        ] {
            let t = Trust {
                installation_bindings: Some(incomplete),
                ..Trust::default()
            };
            assert!(matches!(
                t.parse_installation_bindings(&host_pub),
                FieldState::Unreadable(_)
            ));
        }
        for incomplete in [
            serde_json::json!({"version": 1, "host_public_key": &host_pub}),
            serde_json::json!({"version": 1, "host_public_key": &host_pub, "revoked_keys": []}),
            serde_json::json!({"version": 1, "host_public_key": &host_pub, "blocked_installations": []}),
        ] {
            let t = Trust {
                revocations: Some(incomplete),
                ..Trust::default()
            };
            assert!(matches!(
                t.parse_revocations(&host_pub),
                FieldState::Unreadable(_)
            ));
        }

        // 3. load_strict_existing fails closed on missing or corrupt file without creating .bad.
        let strict_root = tempfile::tempdir().unwrap();
        assert!(Trust::load_strict_existing(strict_root.path()).is_err());
        std::fs::write(strict_root.path().join("remote-trust.json"), "{").unwrap();
        assert!(Trust::load_strict_existing(strict_root.path()).is_err());
        assert!(!strict_root.path().join("remote-trust.json.bad").exists());

        // 4. Pairing key cannot equal installation key in learn or persisted bindings.
        let mut trust = Trust::default();
        trust
            .record_paired_for_host(Some(&host_pub), &key1.public, "Laptop".into(), Utc::now())
            .unwrap();
        assert_eq!(
            trust
                .learn_installation_binding(&host_pub, &k1, &k1)
                .unwrap_err(),
            LearnBindingError::PairingKeyAsInstallation
        );
        let mut bad_self_pair_binding = BTreeMap::new();
        bad_self_pair_binding.insert(k1.clone(), k1.clone());
        let bad_binding_trust = Trust {
            installation_bindings: Some(
                serde_json::to_value(InstallationBindingsRecord {
                    version: 1,
                    host_public_key: host_pub.clone(),
                    bindings: bad_self_pair_binding,
                })
                .unwrap(),
            ),
            ..Trust::default()
        };
        assert!(matches!(
            bad_binding_trust.parse_installation_bindings(&host_pub),
            FieldState::Unreadable(_)
        ));

        // 5. Recovered binding for an already-revoked pairing key restores Blocked admission.
        let mut recovered = Trust::default();
        let mut bindings = BTreeMap::new();
        bindings.insert(k1.clone(), inst_pub.clone());
        recovered.installation_bindings = Some(
            serde_json::to_value(InstallationBindingsRecord {
                version: 1,
                host_public_key: host_pub.clone(),
                bindings,
            })
            .unwrap(),
        );
        let mut revoked_keys = BTreeSet::new();
        revoked_keys.insert(k1.clone());
        recovered.revocations = Some(
            serde_json::to_value(RevocationsRecord {
                version: 1,
                host_public_key: host_pub.clone(),
                revoked_keys,
                blocked_installations: BTreeSet::new(),
            })
            .unwrap(),
        );
        assert_eq!(
            recovered.check_installation_admission(&host_pub, &inst_pub),
            InstallationAdmissionCheck::Blocked
        );

        // 6. Debug output for Trust and private records redacts keys and private values.
        let bindings_rec = match recovered.parse_installation_bindings(&host_pub) {
            FieldState::Valid(r) => r,
            other => panic!("expected valid bindings, got {other:?}"),
        };
        let rev_rec = match recovered.parse_revocations(&host_pub) {
            FieldState::Valid(r) => r,
            other => panic!("expected valid revocations, got {other:?}"),
        };
        let lookup = InstallationBindingLookup::Known(inst_pub.clone());
        let mutation = RevokeMutation {
            removed_device: true,
            installation_blocked: true,
            blocked_installation: Some(inst_pub.clone()),
            tailscale_node_blocked: true,
            blocked_nodes: vec![TailscaleNodeId {
                control_authority: "https://controlplane.tailscale.com".into(),
                tailnet_stable_id: "T-secret-tailnet".into(),
                node_id: "node-secret-peer".into(),
            }],
        };
        for dbg in [
            format!("{recovered:?}"),
            format!("{bindings_rec:?}"),
            format!("{rev_rec:?}"),
            format!("{lookup:?}"),
            format!("{mutation:?}"),
        ] {
            assert!(!dbg.contains(&host_pub), "leaked host_pub in {dbg}");
            assert!(!dbg.contains(&k1), "leaked pairing key in {dbg}");
            assert!(!dbg.contains(&inst_pub), "leaked inst_pub in {dbg}");
            assert!(
                !dbg.contains("T-secret-tailnet") && !dbg.contains("node-secret-peer"),
                "leaked tailscale id in {dbg}"
            );
        }
    }

    #[test]
    fn tailscale_admission_grant_multi_node_revoke_rollback_and_damaged_preservation() {
        let root = tempfile::tempdir().unwrap();
        let host = runner_core::remote::HostKey::generate().unwrap();
        let other_host = runner_core::remote::HostKey::generate().unwrap();
        let host_pub = encode_key(&host.public);
        let other_host_pub = encode_key(&other_host.public);
        let inst1 = runner_core::remote::HostKey::generate().unwrap();
        let inst2 = runner_core::remote::HostKey::generate().unwrap();
        let inst1_pub = encode_key(&inst1.public);
        let inst2_pub = encode_key(&inst2.public);
        let k1 = runner_core::remote::HostKey::generate().unwrap();
        let k2 = runner_core::remote::HostKey::generate().unwrap();
        let k1_pub = encode_key(&k1.public);
        let k2_pub = encode_key(&k2.public);
        let now = Utc::now();

        let scope = TailscaleOwnerScope {
            profile_id: "prof-1".into(),
            control_authority: "https://controlplane.tailscale.com".into(),
            tailnet_stable_id: "T-self-1".into(),
            owner_user_id: 42,
            self_node_id: "node-host".into(),
        };
        let node_a = TailscaleNodeId {
            control_authority: "https://controlplane.tailscale.com".into(),
            tailnet_stable_id: "T-self-1".into(),
            node_id: "node-client-a".into(),
        };
        let node_b = TailscaleNodeId {
            control_authority: "https://controlplane.tailscale.com".into(),
            tailnet_stable_id: "T-self-1".into(),
            node_id: "node-client-b".into(),
        };

        // 1. #1867 host sets grant, pairs k1 on node_a, also learns earlier/second node_b.
        let mut trust = Trust::default();
        assert!(trust
            .set_tailscale_owner_grant(
                &host_pub,
                Some(TailscaleOwnerGrant::from_scope(&scope, now))
            )
            .unwrap());
        trust
            .record_magicdns_confirmed_pairing(
                &host_pub,
                &k1.public,
                "Laptop".into(),
                now,
                &inst1_pub,
                &node_a,
                &scope,
            )
            .unwrap();
        assert_eq!(
            trust.learn_tailscale_node_binding(&host_pub, &k1_pub, node_b.clone()),
            Ok(LearnOutcome::Inserted)
        );
        // Repeat learn is idempotent.
        assert_eq!(
            trust.learn_tailscale_node_binding(&host_pub, &k1_pub, node_a.clone()),
            Ok(LearnOutcome::AlreadyBound)
        );
        trust.save(root.path()).unwrap();

        // 2. Simulate rollback to #1924: #1924 loads Trust, preserves extra["tailscale_admission"]
        //    untouched, and revokes k1 (updating only revocations.revoked_keys + blocked_installations).
        let mut rolled_back = Trust::load(root.path()).unwrap();
        let saved_ts_extra = rolled_back
            .extra
            .get(TAILSCALE_ADMISSION_FIELD)
            .cloned()
            .unwrap();
        let _ = rolled_back
            .apply_revoke_key(&host_pub, &k1_pub, None)
            .unwrap();
        // Restore pre-1867 extra field as #1924 would have left it (node_bindings still has k1,
        // blocked_nodes is still empty).
        rolled_back
            .extra
            .insert(TAILSCALE_ADMISSION_FIELD.into(), saved_ts_extra);
        rolled_back.save(root.path()).unwrap();

        // 3. Upgrade back to #1867: even BEFORE reconciliation writes disk, check_tailscale_node_admission
        //    already treats retained nodes of revoked k1 as Blocked, and reconcile_tailscale_rollback
        //    moves BOTH node_a and node_b into permanent blocked_nodes!
        let mut upgraded = Trust::load(root.path()).unwrap();
        assert_eq!(
            upgraded.check_tailscale_node_admission(&host_pub, &node_a),
            InstallationAdmissionCheck::Blocked
        );
        assert_eq!(
            upgraded.check_tailscale_node_admission(&host_pub, &node_b),
            InstallationAdmissionCheck::Blocked
        );
        assert_eq!(
            upgraded.reconcile_tailscale_rollback(&host_pub),
            RollbackReconcileOutcome::Updated
        );
        assert_eq!(
            upgraded.reconcile_tailscale_rollback(&host_pub),
            RollbackReconcileOutcome::NoChange
        );
        upgraded.save(root.path()).unwrap();

        // Even with a fresh installation key (inst2_pub) and fresh pairing key (k2), BOTH node_a
        // and node_b remain blocked for MagicDNS automatic pairing!
        for blocked_node in [&node_a, &node_b] {
            assert_eq!(
                upgraded.record_magicdns_confirmed_pairing(
                    &host_pub,
                    &k2.public,
                    "Laptop".into(),
                    now,
                    &inst2_pub,
                    blocked_node,
                    &scope,
                ),
                Err(MagicDnsCommitError::Revoked)
            );
        }
        // Conversely, the blocked installation (inst1_pub) on a brand-new Tailscale node is also blocked!
        let node_c = TailscaleNodeId {
            control_authority: "https://controlplane.tailscale.com".into(),
            tailnet_stable_id: "T-self-1".into(),
            node_id: "node-client-c".into(),
        };
        assert_eq!(
            upgraded.record_magicdns_confirmed_pairing(
                &host_pub,
                &k2.public,
                "Laptop".into(),
                now,
                &inst1_pub,
                &node_c,
                &scope,
            ),
            Err(MagicDnsCommitError::Revoked)
        );
        // Explicit link pairing for k2 still succeeds without erasing blocks or the owner grant.
        upgraded
            .record_paired_for_host(Some(&host_pub), &k2.public, "Laptop".into(), now)
            .unwrap();
        assert_eq!(
            upgraded.check_tailscale_node_admission(&host_pub, &node_a),
            InstallationAdmissionCheck::Blocked
        );

        // 4. Damaged, foreign-host, or unknown-version tailscale_admission disables name pairing
        //    and new grants while being preserved untouched across unrelated saves and revokes.
        for bad in [
            serde_json::json!("corrupt"),
            serde_json::json!({"version": 2, "host_public_key": &host_pub, "node_bindings": {}, "blocked_nodes": []}),
            serde_json::json!({"version": 1, "host_public_key": &other_host_pub, "node_bindings": {}, "blocked_nodes": []}),
            serde_json::json!({"version": 1, "host_public_key": &host_pub}),
            serde_json::json!({"version": 1, "host_public_key": &host_pub, "owner_grant": {"control_authority": "", "tailnet_stable_id": "T", "owner_user_id": 0, "self_node_id": "n", "granted_at": now}, "node_bindings": {}, "blocked_nodes": []}),
        ] {
            let mut damaged = Trust::default();
            damaged
                .record_paired_for_host(Some(&host_pub), &k2.public, "Legacy".into(), now)
                .unwrap();
            damaged
                .extra
                .insert(TAILSCALE_ADMISSION_FIELD.into(), bad.clone());
            assert!(matches!(
                damaged.parse_tailscale_admission(&host_pub),
                FieldState::Unreadable(_)
            ));
            assert_eq!(
                damaged.check_tailscale_node_admission(&host_pub, &node_c),
                InstallationAdmissionCheck::Unavailable
            );
            assert!(damaged
                .set_tailscale_owner_grant(
                    &host_pub,
                    Some(TailscaleOwnerGrant::from_scope(&scope, now))
                )
                .is_err());
            // Unrelated revoke still removes k2 and preserves raw damaged extra untouched.
            let rev = damaged
                .apply_revoke_key_with_nodes(
                    &host_pub,
                    &k2_pub,
                    None,
                    std::slice::from_ref(&node_c),
                )
                .unwrap();
            assert!(rev.removed_device);
            assert!(!rev.tailscale_node_blocked);
            assert_eq!(damaged.extra.get(TAILSCALE_ADMISSION_FIELD), Some(&bad));
        }

        // 5. Debug redacts TailscaleNodeId, TailscaleOwnerGrant, TailscaleAdmissionRecord.
        let grant = TailscaleOwnerGrant::from_scope(&scope, now);
        let rec = match upgraded.parse_tailscale_admission(&host_pub) {
            FieldState::Valid(r) => r,
            other => panic!("expected valid tailscale record, got {other:?}"),
        };
        for dbg in [
            format!("{node_a:?}"),
            format!("{grant:?}"),
            format!("{rec:?}"),
        ] {
            assert!(!dbg.contains("T-self-1"), "leaked tailnet in {dbg}");
            assert!(!dbg.contains("node-client-a"), "leaked node in {dbg}");
            assert!(!dbg.contains("prof-1"), "leaked profile in {dbg}");
            assert!(!dbg.contains("node-host"), "leaked self node in {dbg}");
            assert!(!dbg.contains(&host_pub), "leaked host_pub in {dbg}");
        }
    }
}

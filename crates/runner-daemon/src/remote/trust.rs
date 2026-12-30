use chrono::{DateTime, Utc};
use runner_core::remote::{decode_key, encode_key, fingerprint, DeviceKind, PairedDevice};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Write,
    path::Path,
};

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

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnOutcome {
    Inserted,
    AlreadyBound,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnBindingError {
    InvalidKey(&'static str),
    SelfBinding,
    PairingKeyAsInstallation,
    DeviceNotTrusted,
    KeyRevoked,
    ConflictingBinding,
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
    pub fn save(&self, root: &Path) -> Result<(), &'static str> {
        std::fs::create_dir_all(root).map_err(|_| "Could not create remote trust directory")?;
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
            .map_err(|_| "Could not create remote trust file")?;
        let mut saved = self.clone();
        for device in &mut saved.devices {
            device.connected = false;
            device.connected_route = None;
        }
        serde_json::to_writer(&mut file, &saved).map_err(|_| "Could not serialize remote trust")?;
        file.flush().map_err(|_| "Could not write remote trust")?;
        file.as_file()
            .sync_all()
            .map_err(|_| "Could not sync remote trust")?;
        // Windows refuses to replace a file while anything holds it open, as a
        // reader or a virus scanner checking the last write briefly does.
        let mut attempts = if cfg!(windows) { 50 } else { 1 };
        loop {
            attempts -= 1;
            match file.persist(root.join("remote-trust.json")) {
                Ok(_) => return Ok(()),
                Err(error) if attempts > 0 => {
                    file = error.file;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return Err("Could not replace remote trust"),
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

    #[allow(dead_code)]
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

    #[allow(dead_code)]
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
        let reloaded = Trust::load(root.path()).unwrap();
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
        }
    }
}

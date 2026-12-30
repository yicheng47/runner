use chrono::{DateTime, Utc};
use runner_core::remote::{encode_key, fingerprint, DeviceKind, PairedDevice};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trust {
    pub version: u8,
    pub devices: Vec<PairedDevice>,
    pub failed_pins: u8,
    pub pin_locked: bool,
}
impl Default for Trust {
    fn default() -> Self {
        Self {
            version: 1,
            devices: Vec::new(),
            failed_pins: 0,
            pin_locked: false,
        }
    }
}
impl Trust {
    pub fn load(root: &Path) -> Result<Self, &'static str> {
        Self::load_checked(root).map(|(trust, _)| trust)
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
        !self.devices.is_empty() || self.failed_pins > 0 || self.pin_locked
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
    pub fn record_failed_pin(&mut self) {
        self.failed_pins = (self.failed_pins + 1).min(5);
        self.pin_locked = self.failed_pins == 5;
    }
    pub fn unlock(&mut self) {
        self.failed_pins = 0;
        self.pin_locked = false;
    }
    pub fn record_paired_pin(
        &mut self,
        public_key: &[u8],
        name: String,
        now: DateTime<Utc>,
    ) -> Result<(), &'static str> {
        if self.pin_locked {
            return Err("PIN entry is locked. Unlock it in Settings.");
        }
        self.record_paired(public_key, name, now)?;
        self.failed_pins = 0;
        Ok(())
    }
    pub fn record_paired(
        &mut self,
        public_key: &[u8],
        name: String,
        now: DateTime<Utc>,
    ) -> Result<(), &'static str> {
        if public_key.len() != 32 {
            return Err("Invalid device public key");
        }
        let fingerprint = fingerprint(public_key);
        if let Some(device) = self
            .devices
            .iter_mut()
            .find(|d| d.fingerprint == fingerprint)
        {
            device.name = name;
            device.last_seen_at = now;
        } else {
            self.devices.push(PairedDevice {
                fingerprint,
                name,
                public_key: encode_key(public_key),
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
}

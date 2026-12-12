use super::ClientKeys;
use chrono::{DateTime, Utc};
use runner_core::remote::{self, Computer, ComputerRoutePolicy, DirectEndpoint, HostInfo};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io::Write,
    path::Path,
};

pub(super) fn select_relay_hosts(hosts: Vec<Computer>) -> Vec<Computer> {
    fn rank(host: &Computer) -> impl Ord {
        let latest = [host.connected_at.as_ref(), host.last_seen_at.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|time| DateTime::parse_from_rfc3339(time).ok())
            .max();
        (
            host.is_self,
            host.online,
            latest,
            host.relay_host_id
                .as_ref()
                .and_then(|id| id.parse::<u64>().ok()),
        )
    }

    // Re-enrollment can leave a second row for the same key. Preserve the list's display order.
    let mut selected: Vec<Computer> = Vec::new();
    let mut positions = BTreeMap::<String, usize>::new();
    for mut host in hosts {
        let Some(&index) = positions.get(&host.id) else {
            positions.insert(host.id.clone(), selected.len());
            selected.push(host);
            continue;
        };
        let current = &mut selected[index];
        if rank(&host) > rank(current) {
            host.relay_host_aliases = std::mem::take(&mut current.relay_host_aliases);
            std::mem::swap(current, &mut host);
        }
        if let Some(id) = host.relay_host_id {
            if !current.matches_relay_id(&id) {
                current.relay_host_aliases.push(id);
            }
        }
    }
    selected
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RelayRef {
    host_id: String,
    origin: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct LearnedEndpoint {
    endpoint: DirectEndpoint,
    auto_learned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct LocalComputer {
    name: String,
    info: HostInfo,
    paired_at: DateTime<Utc>,
    last_seen_at: Option<String>,
    relay: Option<RelayRef>,
    lan: Option<LearnedEndpoint>,
    tailscale: Option<LearnedEndpoint>,
    route_override: Option<ComputerRoutePolicy>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LocalDirectory {
    version: u8,
    computers: BTreeMap<String, LocalComputer>,
}

impl Default for LocalDirectory {
    fn default() -> Self {
        Self {
            version: 1,
            computers: BTreeMap::new(),
        }
    }
}

impl LocalDirectory {
    pub fn load(root: &Path) -> Result<Self, &'static str> {
        let path = root.join("remote-computers.json");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err("Could not read remote-computers.json"),
        };
        if let Some(directory) = serde_json::from_slice::<Self>(&bytes).ok().filter(|d| {
            d.version == 1
                && d.computers.iter().all(|(id, host)| {
                    remote::valid_fingerprint(id)
                        && host.relay.as_ref().is_none_or(|relay| {
                            relay.host_id.parse::<u64>().is_ok()
                                && remote::canonical_origin(&relay.origin)
                                    .is_ok_and(|o| o == relay.origin)
                        })
                })
        }) {
            return Ok(directory);
        }
        log::warn!(
            "remote: invalid remote-computers.json, preserving as remote-computers.json.bad"
        );
        std::fs::rename(path, root.join("remote-computers.json.bad"))
            .map_err(|_| "Could not preserve invalid remote-computers.json")?;
        Ok(Self::default())
    }

    pub fn save(&self, root: &Path) -> Result<(), &'static str> {
        std::fs::create_dir_all(root).map_err(|_| "Could not create remote directory")?;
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
            .map_err(|_| "Could not create remote-computers.json")?;
        serde_json::to_writer(&mut file, self)
            .map_err(|_| "Could not serialize remote computers")?;
        file.flush()
            .map_err(|_| "Could not write remote computers")?;
        file.as_file()
            .sync_all()
            .map_err(|_| "Could not sync remote computers")?;
        let mut attempts = if cfg!(windows) { 50 } else { 1 };
        loop {
            attempts -= 1;
            match file.persist(root.join("remote-computers.json")) {
                Ok(_) => return Ok(()),
                Err(error) if attempts > 0 => {
                    file = error.file;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return Err("Could not replace remote-computers.json"),
            }
        }
    }

    pub fn update(&mut self, origin: &str, hosts: &[Computer], keys: &ClientKeys) -> bool {
        let count = self.computers.len();
        self.computers.retain(|id, _| keys.0.contains_key(id));
        let mut changed = self.computers.len() != count;
        for host in hosts {
            let (Some(key), Some(host_id)) = (keys.0.get(&host.id), &host.relay_host_id) else {
                continue;
            };
            if host.is_self {
                continue;
            }
            let saved = self.computers.get(&host.id);
            let entry = LocalComputer {
                name: host.name.clone(),
                info: host.info.clone(),
                paired_at: key.paired_at,
                last_seen_at: host
                    .last_seen_at
                    .clone()
                    .or_else(|| saved?.last_seen_at.clone()),
                relay: Some(RelayRef {
                    host_id: host_id.clone(),
                    origin: origin.to_owned(),
                }),
                lan: saved.and_then(|s| s.lan.clone()),
                tailscale: saved.and_then(|s| s.tailscale.clone()),
                route_override: saved.and_then(|s| s.route_override.clone()),
            };
            if Some(&entry) != saved {
                self.computers.insert(host.id.clone(), entry);
                changed = true;
            }
        }
        changed
    }

    pub fn relay_id(&self, fingerprint: &str) -> Option<&str> {
        self.computers
            .get(fingerprint)?
            .relay
            .as_ref()
            .map(|r| r.host_id.as_str())
    }

    pub fn fingerprint_for_relay(&self, origin: &str, host_id: &str) -> Option<&str> {
        self.computers.iter().find_map(|(id, host)| {
            let relay = host.relay.as_ref()?;
            (relay.origin == origin && relay.host_id == host_id).then_some(id.as_str())
        })
    }

    pub fn merge(&self, origin: &str, hosts: &mut Vec<Computer>, keys: &ClientKeys) {
        let mut seen = HashSet::new();
        for host in hosts.iter_mut() {
            host.paired = keys.0.contains_key(&host.id);
            seen.insert(host.id.clone());
        }
        for (id, local) in &self.computers {
            if seen.contains(id) || !keys.0.contains_key(id) {
                continue;
            }
            // Only the current account list can vouch for a numeric relay address.
            if let Some(relay) = &local.relay {
                if relay.origin != origin
                    || hosts.iter().any(|h| h.matches_relay_id(&relay.host_id))
                {
                    continue;
                }
            }
            hosts.push(Computer {
                id: id.clone(),
                fingerprint: id.clone(),
                name: local.name.clone(),
                info: local.info.clone(),
                last_seen_at: local.last_seen_at.clone(),
                paired: true,
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{
        store::{Identity, MemoryStore, SecretStore},
        trust::Trust,
    };
    use remote::RouteKind;

    const HOST: &str = "300c 9c96 03b9 2a4b 39ed";
    const CLIENT_KEYS: &[u8] = br#"{
        "300c 9c96 03b9 2a4b 39ed": {
            "private":"XasIfmJKikt54X+Lg4AO5m87sSkmGLb9HC+LJ/+I4Os=",
            "public":[133,32,240,9,137,48,167,84,116,139,125,220,180,62,247,90,13,191,58,13,38,56,26,244,235,164,169,142,170,155,78,106],
            "name":"Studio","paired_at":"2026-10-22T00:00:00Z"
        }
    }"#;

    fn relay_host() -> Computer {
        Computer {
            id: HOST.into(),
            fingerprint: HOST.into(),
            relay_host_id: Some("2".into()),
            name: "Studio".into(),
            online: true,
            last_seen_at: Some("2026-10-23T00:00:00Z".into()),
            ..Default::default()
        }
    }

    #[test]
    fn v021_identity_pin_and_pairing_load_without_rewriting_secrets_or_trust() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let identity =
            br#"{"v":1,"key":"dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo=","pin":"012345"}"#;
        let trust = br#"{
            "version":1,"failed_pins":2,"pin_locked":false,
            "devices":[{"name":"Laptop","fingerprint":"f35e 5616 160a 30bf 3c6e","public_key":"3p7bfXt9wbTTW2HC7OQ1Nz+DQ8hbeGdNrfx+FG+IK08=",
                "paired_at":"2026-10-22T00:00:00Z","last_seen_at":"2026-10-23T00:00:00Z","kind":"computer","connected":false}]
        }"#;
        store.put("host-identity", identity).unwrap();
        store.put("client-keys", CLIENT_KEYS).unwrap();
        let path = root.path().join("remote-trust.json");
        std::fs::write(&path, trust).unwrap();

        let host = Identity::load(&store).unwrap().unwrap();
        let host_key = host.host_key().unwrap();
        assert_eq!(remote::fingerprint(&host_key.public), HOST);
        assert_eq!(host.pin.unwrap().0, "012345");
        let saved = Trust::load(root.path()).unwrap();
        assert_eq!(saved.failed_pins, 2);
        assert_eq!(saved.devices.len(), 1);
        let keys = ClientKeys::load(&store).unwrap();
        assert_eq!(keys.0[HOST].public, host_key.public);
        let device = remote::HostKey::from_private(&keys.0[HOST].private.0).unwrap();
        assert_eq!(
            saved.devices[0].public_key,
            remote::encode_key(&device.public)
        );
        assert_eq!(
            saved.devices[0].fingerprint,
            remote::fingerprint(&device.public)
        );
        assert_eq!(store.get("host-identity").unwrap().unwrap(), identity);
        assert_eq!(store.get("client-keys").unwrap().unwrap(), CLIENT_KEYS);
        assert_eq!(std::fs::read(path).unwrap(), trust);
    }

    #[test]
    fn duplicate_relay_rows_keep_the_current_enrollment_while_paused() {
        let current = Computer {
            is_self: true,
            online: false,
            last_seen_at: None,
            relay_host_id: Some("50".into()),
            ..relay_host()
        };
        let stale = Computer {
            online: false,
            ..relay_host()
        };
        for rows in [vec![stale.clone(), current.clone()], vec![current, stale]] {
            let selected = select_relay_hosts(rows);
            assert_eq!(selected.len(), 1);
            assert!(selected[0].is_self);
            assert_eq!(selected[0].relay_host_id.as_deref(), Some("50"));
            assert!(selected[0].matches_relay_id("2"));
        }
    }

    #[test]
    fn duplicate_relay_rows_prefer_online_then_latest_activity_in_either_order() {
        let mut older = relay_host();
        older.relay_host_id = Some("42".into());
        let mut newer = relay_host();
        newer.connected_at = Some("2026-10-24T00:00:00Z".into());
        for (a, b, expected) in [
            (older.clone(), newer.clone(), "2"),
            (
                Computer {
                    online: false,
                    ..newer.clone()
                },
                older.clone(),
                "42",
            ),
            (
                Computer {
                    online: false,
                    ..older.clone()
                },
                Computer {
                    online: false,
                    last_seen_at: Some("2026-10-25T00:00:00Z".into()),
                    ..newer
                },
                "2",
            ),
            (older, relay_host(), "42"),
        ] {
            for rows in [vec![a.clone(), b.clone()], vec![b, a]] {
                let selected = select_relay_hosts(rows);
                assert_eq!(selected.len(), 1);
                assert_eq!(selected[0].relay_host_id.as_deref(), Some(expected));
                assert!(selected[0].matches_relay_id("2") && selected[0].matches_relay_id("42"));
            }
        }
    }

    #[test]
    fn relay_refresh_merges_by_fingerprint_preserving_direct_routes_and_pairing_time() {
        let keys = serde_json::from_slice::<ClientKeys>(CLIENT_KEYS).unwrap();
        let mut directory = LocalDirectory::default();
        let mut host = relay_host();
        let origin = remote::DEFAULT_ORIGIN;
        assert!(directory.update(origin, &[host.clone()], &keys));
        assert!(!directory.update(origin, &[host.clone()], &keys));
        let saved = directory.computers.get_mut(HOST).unwrap();
        saved.lan = Some(LearnedEndpoint {
            endpoint: DirectEndpoint {
                address: "192.168.0.3".into(),
                port: 41920,
            },
            auto_learned: true,
        });
        saved.route_override = Some(ComputerRoutePolicy {
            order: vec![RouteKind::Lan, RouteKind::Relay],
            disabled: vec![RouteKind::Tailscale],
            ..Default::default()
        });
        host.name = "Renamed".into();
        host.relay_host_id = Some("42".into());
        let mut hosts = select_relay_hosts(vec![
            host.clone(),
            Computer {
                online: false,
                ..relay_host()
            },
        ]);
        assert!(directory.update(origin, &hosts, &keys));
        directory.merge(origin, &mut hosts, &keys);
        assert_eq!(hosts.len(), 1);
        assert!(hosts[0].paired && hosts[0].online);
        assert_eq!(hosts[0].id, HOST);
        assert_eq!(hosts[0].relay_host_id.as_deref(), Some("42"));
        let saved = &directory.computers[HOST];
        assert_eq!(saved.paired_at, keys.0[HOST].paired_at);
        assert_eq!(saved.relay.as_ref().unwrap().host_id, "42");
        assert_eq!(directory.fingerprint_for_relay(origin, "42"), Some(HOST));
        assert_eq!(
            directory.fingerprint_for_relay("https://other.invalid", "42"),
            None
        );
        assert_eq!(saved.name, "Renamed");
        assert!(saved.lan.is_some() && saved.route_override.is_some());

        let root = tempfile::tempdir().unwrap();
        directory.save(root.path()).unwrap();
        assert_eq!(LocalDirectory::load(root.path()).unwrap(), directory);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = std::fs::metadata(root.path().join("remote-computers.json")).unwrap();
            assert_eq!(file.permissions().mode() & 0o777, 0o600);
        }
        let mut offline = vec![];
        directory.merge(origin, &mut offline, &keys);
        assert_eq!(offline.len(), 1);
        assert!(offline[0].paired && !offline[0].online);
        assert!(offline[0].relay_host_id.is_none());
        assert!(directory.update(origin, &hosts, &ClientKeys::default()));
        assert!(directory.computers.is_empty());
    }

    #[test]
    fn bad_directory_is_set_aside_without_losing_the_pinned_key() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        store.put("client-keys", CLIENT_KEYS).unwrap();
        for bad in [
            "{",
            r#"{"version":2,"computers":{}}"#,
            r#"{"version":1,"computers":{"2":{}}}"#,
        ] {
            std::fs::write(root.path().join("remote-computers.json"), bad).unwrap();
            let mut directory = LocalDirectory::load(root.path()).unwrap();
            assert_eq!(directory, LocalDirectory::default());
            assert_eq!(
                std::fs::read_to_string(root.path().join("remote-computers.json.bad")).unwrap(),
                bad
            );
            let keys = ClientKeys::load(&store).unwrap();
            assert!(directory.update(remote::DEFAULT_ORIGIN, &[relay_host()], &keys));
            assert!(directory.computers.contains_key(HOST));
            assert_eq!(store.get("client-keys").unwrap().unwrap(), CLIENT_KEYS);
        }
    }
}

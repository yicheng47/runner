use super::ClientKeys;
use chrono::{DateTime, Utc};
use runner_core::remote::{
    self, Computer, ComputerRoutePolicy, DirectEndpoint, HostInfo, RouteKind, DEFAULT_DIRECT_PORT,
};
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
pub(super) struct RelayRef {
    pub host_id: String,
    pub origin: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LearnedEndpoint {
    pub endpoint: DirectEndpoint,
    pub auto_learned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LocalComputer {
    pub name: String,
    pub info: HostInfo,
    pub paired_at: DateTime<Utc>,
    pub last_seen_at: Option<String>,
    pub relay: Option<RelayRef>,
    pub lan: Option<LearnedEndpoint>,
    pub tailscale: Option<LearnedEndpoint>,
    pub route_override: Option<ComputerRoutePolicy>,
}

pub(super) fn effective_routes(
    local: Option<&LocalComputer>,
    relay_host_id: Option<&str>,
    global_priority: &[RouteKind],
    signed_in: bool,
) -> Vec<RouteKind> {
    let policy = local.and_then(|l| l.route_override.as_ref());
    let base_order = match policy {
        Some(policy) if !policy.use_default && !policy.order.is_empty() => {
            RouteKind::normalize_priority(&policy.order)
        }
        _ => RouteKind::normalize_priority(global_priority),
    };
    let disabled = policy.map(|p| p.disabled.as_slice()).unwrap_or(&[]);
    base_order
        .into_iter()
        .filter(|route| !disabled.contains(route))
        .filter(|route| match route {
            RouteKind::Lan => local.and_then(|l| l.lan.as_ref()).is_some(),
            RouteKind::Tailscale => local.and_then(|l| l.tailscale.as_ref()).is_some(),
            RouteKind::Relay => signed_in && relay_host_id.is_some(),
        })
        .collect()
}

pub(super) fn available_routes(
    lan: Option<&DirectEndpoint>,
    tailscale: Option<&DirectEndpoint>,
    relay_host_id: Option<&str>,
) -> Vec<RouteKind> {
    let mut routes = Vec::new();
    if lan.is_some() {
        routes.push(RouteKind::Lan);
    }
    if tailscale.is_some() {
        routes.push(RouteKind::Tailscale);
    }
    if relay_host_id.is_some() {
        routes.push(RouteKind::Relay);
    }
    routes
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LearnOutcome {
    pub endpoints_changed: bool,
    pub dirty: bool,
}

pub(super) fn normalize_direct_endpoint(
    route: RouteKind,
    address: &str,
    port: u16,
) -> Result<DirectEndpoint, &'static str> {
    if route == RouteKind::Relay {
        return Err("Only direct routes can have a manual address.");
    }
    let trimmed = address.trim();
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.chars().any(char::is_whitespace) {
        return Err("Enter a host IP address or hostname without a scheme or spaces.");
    }
    let normalized = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .filter(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok())
        .unwrap_or(trimmed);
    if port == 0 {
        return Err("Port must be between 1 and 65535.");
    }
    Ok(DirectEndpoint {
        address: normalized.to_owned(),
        port,
    })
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

    pub fn get(&self, fingerprint: &str) -> Option<&LocalComputer> {
        self.computers.get(fingerprint)
    }

    pub fn is_empty(&self) -> bool {
        self.computers.is_empty()
    }

    pub fn update(&mut self, origin: &str, hosts: &[Computer], keys: &ClientKeys) -> bool {
        let count = self.computers.len();
        self.computers.retain(|id, _| keys.0.contains_key(id));
        let mut changed = self.computers.len() != count;
        for host in hosts {
            let Some(key) = keys.0.get(&host.id) else {
                continue;
            };
            if host.is_self {
                continue;
            }
            let saved = self.computers.get(&host.id);
            let relay = match &host.relay_host_id {
                Some(host_id) if !origin.is_empty() => Some(RelayRef {
                    host_id: host_id.clone(),
                    origin: origin.to_owned(),
                }),
                _ => saved.and_then(|s| s.relay.clone()),
            };
            // Directory refreshes from the relay must never set or overwrite direct
            // endpoints: only authenticated Welcome, pairing, and manual edits may do so.
            let lan = saved.and_then(|s| s.lan.clone());
            let tailscale = saved.and_then(|s| s.tailscale.clone());
            let entry = LocalComputer {
                name: host.name.clone(),
                info: host.info.clone(),
                paired_at: key.paired_at,
                last_seen_at: host
                    .last_seen_at
                    .clone()
                    .or_else(|| saved.and_then(|s| s.last_seen_at.clone())),
                relay,
                lan,
                tailscale,
                route_override: saved.and_then(|s| s.route_override.clone()),
            };
            if Some(&entry) != saved {
                self.computers.insert(host.id.clone(), entry);
                changed = true;
            }
        }
        changed
    }

    pub fn learn_endpoints(
        &mut self,
        fingerprint: &str,
        lan: Option<DirectEndpoint>,
        tailscale: Option<DirectEndpoint>,
        last_seen_at: Option<String>,
    ) -> LearnOutcome {
        let Some(entry) = self.computers.get_mut(fingerprint) else {
            return LearnOutcome::default();
        };
        let mut outcome = LearnOutcome::default();
        if let Some(ep) = lan {
            if entry.lan.as_ref().is_none_or(|cur| cur.auto_learned) {
                let next = LearnedEndpoint {
                    endpoint: ep,
                    auto_learned: true,
                };
                if entry.lan.as_ref() != Some(&next) {
                    entry.lan = Some(next);
                    outcome.endpoints_changed = true;
                    outcome.dirty = true;
                }
            }
        }
        if let Some(ep) = tailscale {
            if entry.tailscale.as_ref().is_none_or(|cur| cur.auto_learned) {
                let next = LearnedEndpoint {
                    endpoint: ep,
                    auto_learned: true,
                };
                if entry.tailscale.as_ref() != Some(&next) {
                    entry.tailscale = Some(next);
                    outcome.endpoints_changed = true;
                    outcome.dirty = true;
                }
            }
        }
        if let Some(ts) = last_seen_at {
            if entry.last_seen_at.as_deref() != Some(ts.as_str()) {
                entry.last_seen_at = Some(ts);
                outcome.dirty = true;
            }
        }
        outcome
    }

    pub fn set_route_override(
        &mut self,
        fingerprint: &str,
        mut policy: ComputerRoutePolicy,
        has_usable_relay: bool,
    ) -> Result<(), &'static str> {
        let entry = self
            .computers
            .get_mut(fingerprint)
            .ok_or("Computer is not paired.")?;
        let mut dedup_disabled = Vec::new();
        for route in &policy.disabled {
            if !dedup_disabled.contains(route) {
                dedup_disabled.push(*route);
            }
        }
        policy.disabled = dedup_disabled;
        policy.order = RouteKind::normalize_priority(&policy.order);

        let supported = RouteKind::ALL;
        let configured: Vec<RouteKind> = supported
            .into_iter()
            .filter(|r| match r {
                RouteKind::Lan => entry.lan.is_some(),
                RouteKind::Tailscale => entry.tailscale.is_some(),
                RouteKind::Relay => has_usable_relay,
            })
            .collect();
        let all_disabled = if configured.is_empty() {
            supported.iter().all(|r| policy.disabled.contains(r))
        } else {
            configured.iter().all(|r| policy.disabled.contains(r))
        };
        if all_disabled {
            return Err("At least one route must stay enabled for this computer.");
        }
        entry.route_override = if policy.is_default() {
            None
        } else {
            Some(policy)
        };
        Ok(())
    }

    pub fn set_manual_endpoint(
        &mut self,
        fingerprint: &str,
        route: RouteKind,
        address: Option<String>,
        port: Option<u16>,
        has_usable_relay: bool,
    ) -> Result<(), &'static str> {
        if route == RouteKind::Relay {
            return Err("Only direct routes can have a manual address.");
        }
        let entry = self
            .computers
            .get_mut(fingerprint)
            .ok_or("Computer is not paired.")?;
        let trimmed = address.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let next = match trimmed {
            Some(addr) => {
                let endpoint =
                    normalize_direct_endpoint(route, addr, port.unwrap_or(DEFAULT_DIRECT_PORT))?;
                Some(LearnedEndpoint {
                    endpoint,
                    auto_learned: false,
                })
            }
            None => {
                // Restoring auto-learning clears the endpoint only when another usable,
                // enabled route exists; otherwise preserve the address and flip
                // `auto_learned = true` so the computer stays reachable and learns updates.
                let disabled = entry
                    .route_override
                    .as_ref()
                    .map(|p| p.disabled.as_slice())
                    .unwrap_or(&[]);
                let other_route_usable = match route {
                    RouteKind::Lan => {
                        (entry.tailscale.is_some() && !disabled.contains(&RouteKind::Tailscale))
                            || (has_usable_relay && !disabled.contains(&RouteKind::Relay))
                    }
                    RouteKind::Tailscale => {
                        (entry.lan.is_some() && !disabled.contains(&RouteKind::Lan))
                            || (has_usable_relay && !disabled.contains(&RouteKind::Relay))
                    }
                    RouteKind::Relay => unreachable!(),
                };
                if other_route_usable {
                    None
                } else {
                    let current = match route {
                        RouteKind::Lan => entry.lan.as_ref(),
                        RouteKind::Tailscale => entry.tailscale.as_ref(),
                        RouteKind::Relay => unreachable!(),
                    };
                    current.map(|existing| LearnedEndpoint {
                        endpoint: existing.endpoint.clone(),
                        auto_learned: true,
                    })
                }
            }
        };
        match route {
            RouteKind::Lan => entry.lan = next,
            RouteKind::Tailscale => entry.tailscale = next,
            RouteKind::Relay => unreachable!(),
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn relay_id(&self, fingerprint: &str) -> Option<&str> {
        self.computers
            .get(fingerprint)?
            .relay
            .as_ref()
            .map(|r| r.host_id.as_str())
    }

    pub fn relay_id_for_origin(&self, fingerprint: &str, origin: &str) -> Option<&str> {
        let relay = self.computers.get(fingerprint)?.relay.as_ref()?;
        (relay.origin == origin).then_some(relay.host_id.as_str())
    }

    pub fn fingerprint_for_relay(&self, origin: &str, host_id: &str) -> Option<&str> {
        self.computers.iter().find_map(|(id, host)| {
            let relay = host.relay.as_ref()?;
            (relay.origin == origin && relay.host_id == host_id).then_some(id.as_str())
        })
    }

    pub fn merge(&self, origin: Option<&str>, hosts: &mut Vec<Computer>, keys: &ClientKeys) {
        let mut seen = HashSet::new();
        for host in hosts.iter_mut() {
            host.paired = keys.0.contains_key(&host.id);
            if let Some(local) = self.computers.get(&host.id) {
                apply_local_metadata(host, local);
            } else {
                host.available_routes = available_routes(None, None, host.relay_host_id.as_deref());
            }
            seen.insert(host.id.clone());
        }
        for (id, local) in &self.computers {
            if seen.contains(id) || !keys.0.contains_key(id) {
                continue;
            }
            let has_direct = local.lan.is_some() || local.tailscale.is_some();
            // Only the current account list can vouch for a numeric relay address on this origin.
            if let Some(origin) = origin {
                if let Some(relay) = &local.relay {
                    if relay.origin != origin {
                        if !has_direct {
                            continue;
                        }
                    } else if hosts.iter().any(|h| h.matches_relay_id(&relay.host_id)) {
                        continue;
                    }
                }
            }
            let mut computer = Computer {
                id: id.clone(),
                fingerprint: id.clone(),
                name: local.name.clone(),
                info: local.info.clone(),
                last_seen_at: local.last_seen_at.clone(),
                paired: true,
                ..Default::default()
            };
            apply_local_metadata(&mut computer, local);
            hosts.push(computer);
        }
    }
}

fn apply_local_metadata(host: &mut Computer, local: &LocalComputer) {
    host.lan_endpoint = local.lan.as_ref().map(|e| e.endpoint.clone());
    host.tailscale_endpoint = local.tailscale.as_ref().map(|e| e.endpoint.clone());
    host.lan_auto_learned = local.lan.as_ref().map(|e| e.auto_learned);
    host.tailscale_auto_learned = local.tailscale.as_ref().map(|e| e.auto_learned);
    host.route_override = local.route_override.clone();
    host.route_pinned = local
        .route_override
        .as_ref()
        .is_some_and(|policy| !policy.is_default());
    host.available_routes = available_routes(
        host.lan_endpoint.as_ref(),
        host.tailscale_endpoint.as_ref(),
        host.relay_host_id.as_deref(),
    );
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
        directory.merge(Some(origin), &mut hosts, &keys);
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
        directory.merge(Some(origin), &mut offline, &keys);
        assert_eq!(offline.len(), 1);
        assert!(offline[0].paired && !offline[0].online);
        assert!(offline[0].relay_host_id.is_none());
        assert_eq!(offline[0].available_routes, vec![RouteKind::Lan]);
        assert!(offline[0].route_pinned);
        assert!(directory.update(origin, &hosts, &ClientKeys::default()));
        assert!(directory.computers.is_empty());
    }

    #[test]
    fn effective_routes_honors_use_default_custom_order_disabled_and_sign_in() {
        let local = LocalComputer {
            name: "Studio".into(),
            info: HostInfo::default(),
            paired_at: Utc::now(),
            last_seen_at: None,
            relay: Some(RelayRef {
                host_id: "42".into(),
                origin: remote::DEFAULT_ORIGIN.into(),
            }),
            lan: Some(LearnedEndpoint {
                endpoint: DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                },
                auto_learned: true,
            }),
            tailscale: None,
            route_override: None,
        };
        let default_prio = vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay];
        assert_eq!(
            effective_routes(Some(&local), Some("42"), &default_prio, true),
            vec![RouteKind::Lan, RouteKind::Relay]
        );
        // Signed out drops Relay while keeping LAN.
        assert_eq!(
            effective_routes(Some(&local), Some("42"), &default_prio, false),
            vec![RouteKind::Lan]
        );
        // Global priority reversed puts Relay ahead of LAN.
        assert_eq!(
            effective_routes(
                Some(&local),
                Some("42"),
                &[RouteKind::Relay, RouteKind::Lan],
                true
            ),
            vec![RouteKind::Relay, RouteKind::Lan]
        );
        // Per-computer override with use_default=false uses custom order & skips disabled.
        let mut custom = local.clone();
        custom.route_override = Some(ComputerRoutePolicy {
            use_default: false,
            order: vec![RouteKind::Relay, RouteKind::Lan],
            disabled: vec![],
        });
        assert_eq!(
            effective_routes(Some(&custom), Some("42"), &default_prio, true),
            vec![RouteKind::Relay, RouteKind::Lan]
        );
        custom.route_override = Some(ComputerRoutePolicy {
            use_default: true,
            order: vec![],
            disabled: vec![RouteKind::Relay],
        });
        assert_eq!(
            effective_routes(
                Some(&custom),
                Some("42"),
                &[RouteKind::Relay, RouteKind::Lan],
                true
            ),
            vec![RouteKind::Lan]
        );
    }

    #[test]
    fn manual_endpoint_blocks_auto_learned_welcome_overwrite_and_policy_keeps_one_route() {
        let keys = serde_json::from_slice::<ClientKeys>(CLIENT_KEYS).unwrap();
        let mut directory = LocalDirectory::default();
        let direct_only = Computer {
            id: HOST.into(),
            fingerprint: HOST.into(),
            name: "Studio".into(),
            lan_endpoint: Some(DirectEndpoint {
                address: "192.168.1.40".into(),
                port: 41920,
            }),
            paired: true,
            ..Default::default()
        };
        assert!(directory.update("", &[direct_only], &keys));
        assert!(
            directory
                .learn_endpoints(
                    HOST,
                    Some(DirectEndpoint {
                        address: "192.168.1.42".into(),
                        port: 41921,
                    }),
                    None,
                    None,
                )
                .endpoints_changed
        );
        assert_eq!(
            directory.get(HOST).unwrap().lan.as_ref().unwrap().endpoint,
            DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41921,
            }
        );
        // Manual override disables auto-learning overwrites.
        directory
            .set_manual_endpoint(
                HOST,
                RouteKind::Lan,
                Some("10.0.0.5".into()),
                Some(41925),
                false,
            )
            .unwrap();
        assert!(
            !directory
                .learn_endpoints(
                    HOST,
                    Some(DirectEndpoint {
                        address: "192.168.1.99".into(),
                        port: 41920,
                    }),
                    None,
                    None,
                )
                .endpoints_changed
        );
        assert_eq!(
            directory.get(HOST).unwrap().lan.as_ref().unwrap().endpoint,
            DirectEndpoint {
                address: "10.0.0.5".into(),
                port: 41925,
            }
        );
        // Relay list update must NEVER overwrite or inject a learned/manual endpoint.
        let mut forged = relay_host();
        forged.lan_endpoint = Some(DirectEndpoint {
            address: "10.99.99.99".into(),
            port: 41920,
        });
        assert!(directory.update(remote::DEFAULT_ORIGIN, &[forged.clone()], &keys));
        assert_eq!(
            directory.get(HOST).unwrap().lan.as_ref().unwrap().endpoint,
            DirectEndpoint {
                address: "10.0.0.5".into(),
                port: 41925,
            }
        );
        // Restoring auto-learning when no other usable route exists keeps the address and flips auto_learned=true.
        directory
            .set_manual_endpoint(HOST, RouteKind::Lan, None, None, false)
            .unwrap();
        let kept = directory.get(HOST).unwrap().lan.as_ref().unwrap();
        assert_eq!(kept.endpoint.address, "10.0.0.5");
        assert!(kept.auto_learned);
        // Even with auto_learned=true, a relay list update still cannot overwrite it.
        assert!(!directory.update(remote::DEFAULT_ORIGIN, &[forged], &keys));
        assert_eq!(
            directory
                .get(HOST)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "10.0.0.5"
        );
        // Authenticated Welcome can now update the restored auto-learned endpoint.
        assert!(
            directory
                .learn_endpoints(
                    HOST,
                    Some(DirectEndpoint {
                        address: "192.168.1.77".into(),
                        port: 41920,
                    }),
                    None,
                    None,
                )
                .endpoints_changed
        );
        assert_eq!(
            directory
                .get(HOST)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.77"
        );
        // With relay disabled in policy, restoring auto-learning also keeps the sole LAN address.
        directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Relay],
                },
                true,
            )
            .unwrap();
        directory
            .set_manual_endpoint(
                HOST,
                RouteKind::Lan,
                Some("10.0.0.5".into()),
                Some(41925),
                true,
            )
            .unwrap();
        directory
            .set_manual_endpoint(HOST, RouteKind::Lan, None, None, true)
            .unwrap();
        let kept_when_relay_disabled = directory.get(HOST).unwrap().lan.as_ref().unwrap();
        assert_eq!(kept_when_relay_disabled.endpoint.address, "10.0.0.5");
        assert!(kept_when_relay_disabled.auto_learned);
        // Disabling the only usable route is rejected even when a stale relay ref exists.
        assert!(directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Lan],
                    disabled: vec![RouteKind::Lan],
                },
                false,
            )
            .is_err());
        // Signed-out merge still returns direct-only computers.
        let mut signed_out = Vec::new();
        directory.merge(None, &mut signed_out, &keys);
        assert_eq!(signed_out.len(), 1);
        assert_eq!(signed_out[0].available_routes, vec![RouteKind::Lan]);
        assert_eq!(
            signed_out[0].lan_endpoint.as_ref().unwrap().address,
            "10.0.0.5"
        );
        // Populating Tailscale enables disabling LAN alone (while Tailscale stays usable),
        // and still rejects disabling BOTH LAN and Tailscale when Relay is unusable.
        directory
            .set_manual_endpoint(
                HOST,
                RouteKind::Tailscale,
                Some("100.64.0.9".into()),
                Some(41920),
                false,
            )
            .unwrap();
        assert!(directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![RouteKind::Lan],
                },
                false,
            )
            .is_ok());
        assert!(directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![RouteKind::Lan, RouteKind::Tailscale],
                },
                false,
            )
            .is_err());
        // With Tailscale usable and enabled, clearing LAN removes the LAN endpoint,
        // while subsequently clearing Tailscale (now the sole usable route) keeps it and flips auto_learned=true.
        directory
            .set_manual_endpoint(HOST, RouteKind::Lan, None, None, false)
            .unwrap();
        assert_eq!(directory.get(HOST).unwrap().lan, None);
        directory
            .set_manual_endpoint(HOST, RouteKind::Tailscale, None, None, false)
            .unwrap();
        let kept_ts = directory.get(HOST).unwrap().tailscale.as_ref().unwrap();
        assert_eq!(kept_ts.endpoint.address, "100.64.0.9");
        assert!(kept_ts.auto_learned);

        // When relay IS usable and enabled, clearing Tailscale clears the endpoint so relay re-learns it.
        directory
            .set_route_override(HOST, ComputerRoutePolicy::default(), true)
            .unwrap();
        directory
            .set_manual_endpoint(HOST, RouteKind::Tailscale, None, None, true)
            .unwrap();
        assert_eq!(directory.get(HOST).unwrap().tailscale, None);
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

    #[test]
    fn learn_endpoints_marks_dirty_for_last_seen_at_without_endpoint_change_and_persists() {
        let root = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        store.put("client-keys", CLIENT_KEYS).unwrap();
        let keys = ClientKeys::load(&store).unwrap();

        let mut directory = LocalDirectory::default();
        assert!(directory.update(remote::DEFAULT_ORIGIN, &[relay_host()], &keys));
        let ep = DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        };
        assert_eq!(
            directory.learn_endpoints(HOST, Some(ep.clone()), None, None),
            LearnOutcome {
                endpoints_changed: true,
                dirty: true,
            }
        );

        let ts = "2026-12-13T12:00:00Z".to_owned();
        assert_eq!(
            directory.learn_endpoints(HOST, Some(ep), None, Some(ts.clone())),
            LearnOutcome {
                endpoints_changed: false,
                dirty: true,
            }
        );
        directory.save(root.path()).unwrap();
        let reloaded = LocalDirectory::load(root.path()).unwrap();
        assert_eq!(
            reloaded.get(HOST).unwrap().last_seen_at.as_deref(),
            Some(ts.as_str())
        );
    }

    #[test]
    fn merge_keeps_foreign_origin_lan_peer_even_when_numeric_relay_id_collides() {
        let store = MemoryStore::default();
        store.put("client-keys", CLIENT_KEYS).unwrap();
        let keys = ClientKeys::load(&store).unwrap();

        let foreign_origin = "https://other.example.com";
        let mut directory = LocalDirectory::default();
        let mut foreign_host = relay_host();
        foreign_host.relay_host_id = Some("2".into());
        assert!(directory.update(foreign_origin, &[foreign_host], &keys));
        let _ = directory.learn_endpoints(
            HOST,
            Some(DirectEndpoint {
                address: "192.168.1.44".into(),
                port: 41920,
            }),
            None,
            None,
        );
        assert_eq!(
            directory.relay_id_for_origin(HOST, foreign_origin),
            Some("2")
        );
        assert_eq!(
            directory.relay_id_for_origin(HOST, remote::DEFAULT_ORIGIN),
            None
        );

        // Current origin lists a completely different computer that also happens to have numeric ID "2".
        let current_other = Computer {
            id: "aaaa bbbb cccc dddd eeee".into(),
            fingerprint: "aaaa bbbb cccc dddd eeee".into(),
            relay_host_id: Some("2".into()),
            name: "Other".into(),
            online: true,
            ..Default::default()
        };
        let mut merged = vec![current_other];
        directory.merge(Some(remote::DEFAULT_ORIGIN), &mut merged, &keys);

        assert_eq!(
            merged.len(),
            2,
            "foreign-origin LAN peer must not be hidden by a colliding numeric relay ID on another origin"
        );
        let kept = merged.iter().find(|c| c.id == HOST).unwrap();
        assert_eq!(kept.relay_host_id, None);
        assert_eq!(
            kept.lan_endpoint.as_ref().map(|e| e.address.as_str()),
            Some("192.168.1.44")
        );
        assert_eq!(kept.available_routes, vec![RouteKind::Lan]);
    }
}

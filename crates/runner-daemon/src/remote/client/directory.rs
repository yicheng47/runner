use super::ClientKeys;
use chrono::{DateTime, Utc};
use runner_core::remote::{
    self, Computer, ComputerRoutePolicy, DirectEndpoint, HostInfo, RouteKind,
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
    // Kept in storage so downgrading to an older build still opens remote-computers.json.
    #[serde(default)]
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

fn configured_routes(entry: &LocalComputer) -> Vec<RouteKind> {
    let mut routes = Vec::new();
    if entry.lan.is_some() {
        routes.push(RouteKind::Lan);
    }
    if entry.tailscale.is_some() {
        routes.push(RouteKind::Tailscale);
    }
    if entry.relay.is_some() {
        routes.push(RouteKind::Relay);
    }
    routes
}

fn disable_route_if_turned_off(policy: &mut Option<ComputerRoutePolicy>, route: RouteKind) {
    if let Some(policy) = policy.as_mut().filter(|p| p.turned_off) {
        if !policy.disabled.contains(&route) {
            policy.disabled.push(route);
        }
    }
}

pub(super) fn effective_routes(
    local: Option<&LocalComputer>,
    relay_host_id: Option<&str>,
    _global_priority: &[RouteKind],
    signed_in: bool,
) -> Vec<RouteKind> {
    let policy = local.and_then(|l| l.route_override.as_ref());
    if policy.is_some_and(|p| p.turned_off) {
        return Vec::new();
    }
    let base_order = match policy {
        Some(policy) if !policy.use_default && !policy.order.is_empty() => {
            RouteKind::normalize_priority(&policy.order)
        }
        _ => RouteKind::default_priority(),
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
pub(super) struct ImportEndpointsOutcome {
    pub lan_changed: bool,
    pub tailscale_changed: bool,
}

impl ImportEndpointsOutcome {
    pub fn any_changed(self) -> bool {
        self.lan_changed || self.tailscale_changed
    }
}

pub(super) fn normalize_direct_endpoint(
    route: RouteKind,
    address: &str,
    port: u16,
) -> Result<DirectEndpoint, &'static str> {
    remote::normalize_direct_endpoint(route, address, port)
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

    pub fn is_turned_off(&self, fingerprint: &str) -> bool {
        self.computers
            .get(fingerprint)
            .and_then(|entry| entry.route_override.as_ref())
            .is_some_and(|policy| policy.turned_off)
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
            let had_relay = saved.is_some_and(|s| s.relay.is_some());
            let relay = match &host.relay_host_id {
                Some(host_id) if !origin.is_empty() => Some(RelayRef {
                    host_id: host_id.clone(),
                    origin: origin.to_owned(),
                }),
                _ => saved.and_then(|s| s.relay.clone()),
            };
            // Directory refreshes from the relay must never set or overwrite direct
            // endpoints: only accepted pairing links and verified manual edits may do so.
            let lan = saved.and_then(|s| s.lan.clone());
            let tailscale = saved.and_then(|s| s.tailscale.clone());
            let mut route_override = saved.and_then(|s| s.route_override.clone());
            if !had_relay && relay.is_some() {
                disable_route_if_turned_off(&mut route_override, RouteKind::Relay);
            }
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
                route_override,
            };
            if Some(&entry) != saved {
                self.computers.insert(host.id.clone(), entry);
                changed = true;
            }
        }
        changed
    }

    pub fn record_welcome_metadata(
        &mut self,
        fingerprint: &str,
        name: &str,
        platform: &str,
        runner_version: &str,
        last_seen_at: Option<String>,
    ) -> bool {
        let Some(entry) = self.computers.get_mut(fingerprint) else {
            return false;
        };
        let mut dirty = false;
        let trimmed_name = name.trim();
        if !trimmed_name.is_empty() && entry.name != trimmed_name {
            entry.name = trimmed_name.to_owned();
            dirty = true;
        }
        let trimmed_platform = platform.trim();
        if !trimmed_platform.is_empty() && entry.info.platform != trimmed_platform {
            entry.info.platform = trimmed_platform.to_owned();
            dirty = true;
        }
        let trimmed_version = runner_version.trim();
        if !trimmed_version.is_empty() && entry.info.runner_version != trimmed_version {
            entry.info.runner_version = trimmed_version.to_owned();
            dirty = true;
        }
        if let Some(ts) = last_seen_at {
            if entry.last_seen_at.as_deref() != Some(ts.as_str()) {
                entry.last_seen_at = Some(ts);
                dirty = true;
            }
        }
        dirty
    }

    pub fn set_initial_endpoints(
        &mut self,
        fingerprint: &str,
        lan: Option<DirectEndpoint>,
        tailscale: Option<DirectEndpoint>,
        last_seen_at: Option<String>,
    ) {
        let Some(entry) = self.computers.get_mut(fingerprint) else {
            return;
        };
        entry.lan = lan.map(|endpoint| LearnedEndpoint {
            endpoint,
            auto_learned: false,
        });
        entry.tailscale = tailscale.map(|endpoint| LearnedEndpoint {
            endpoint,
            auto_learned: false,
        });
        if let Some(ts) = last_seen_at {
            entry.last_seen_at = Some(ts);
        }
    }

    pub fn set_saved_endpoint(
        &mut self,
        fingerprint: &str,
        route: RouteKind,
        endpoint: DirectEndpoint,
    ) -> Result<(), &'static str> {
        if route == RouteKind::Relay {
            return Err("Only direct routes can have a manual address.");
        }
        let entry = self
            .computers
            .get_mut(fingerprint)
            .ok_or("Computer is not paired.")?;
        let next = Some(LearnedEndpoint {
            endpoint,
            auto_learned: false,
        });
        match route {
            RouteKind::Lan => entry.lan = next,
            RouteKind::Tailscale => entry.tailscale = next,
            RouteKind::Relay => unreachable!(),
        }
        disable_route_if_turned_off(&mut entry.route_override, route);
        Ok(())
    }

    pub fn import_endpoints(
        &mut self,
        fingerprint: &str,
        lan: Option<DirectEndpoint>,
        tailscale: Option<DirectEndpoint>,
    ) -> Result<ImportEndpointsOutcome, &'static str> {
        let entry = self
            .computers
            .get_mut(fingerprint)
            .ok_or("Computer is not paired.")?;
        let mut outcome = ImportEndpointsOutcome::default();
        if let Some(ep) = lan {
            if entry.lan.as_ref().map(|cur| &cur.endpoint) != Some(&ep) {
                entry.lan = Some(LearnedEndpoint {
                    endpoint: ep,
                    auto_learned: false,
                });
                disable_route_if_turned_off(&mut entry.route_override, RouteKind::Lan);
                outcome.lan_changed = true;
            }
        }
        if let Some(ep) = tailscale {
            if entry.tailscale.as_ref().map(|cur| &cur.endpoint) != Some(&ep) {
                entry.tailscale = Some(LearnedEndpoint {
                    endpoint: ep,
                    auto_learned: false,
                });
                disable_route_if_turned_off(&mut entry.route_override, RouteKind::Tailscale);
                outcome.tailscale_changed = true;
            }
        }
        Ok(outcome)
    }

    pub fn set_route_override(
        &mut self,
        fingerprint: &str,
        mut policy: ComputerRoutePolicy,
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

        let configured = configured_routes(entry);
        if policy.turned_off {
            for route in &configured {
                if !policy.disabled.contains(route) {
                    policy.disabled.push(*route);
                }
            }
        } else {
            policy.turned_off = if configured.is_empty() {
                RouteKind::ALL.iter().all(|r| policy.disabled.contains(r))
            } else {
                configured.iter().all(|r| policy.disabled.contains(r))
            };
        }
        entry.route_override = if policy.is_default() {
            None
        } else {
            Some(policy)
        };
        Ok(())
    }

    #[cfg(test)]
    pub fn set_manual_endpoint(
        &mut self,
        fingerprint: &str,
        route: RouteKind,
        address: Option<String>,
        port: Option<u16>,
    ) -> Result<(), &'static str> {
        let addr = address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("Enter a valid IP address or hostname.")?;
        let endpoint =
            normalize_direct_endpoint(route, addr, port.unwrap_or(remote::DEFAULT_DIRECT_PORT))?;
        self.set_saved_endpoint(fingerprint, route, endpoint)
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
                host.paired_at = keys.0.get(&host.id).map(|k| k.paired_at.to_rfc3339());
                host.relay_configured = host.relay_host_id.is_some();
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
    host.paired_at = Some(local.paired_at.to_rfc3339());
    host.relay_configured = local.relay.is_some() || host.relay_host_id.is_some();
    host.lan_endpoint = local.lan.as_ref().map(|e| e.endpoint.clone());
    host.tailscale_endpoint = local.tailscale.as_ref().map(|e| e.endpoint.clone());
    host.lan_auto_learned = None;
    host.tailscale_auto_learned = None;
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
        // Saved Relay-first global priority is ignored: default computers always use LAN -> Tailscale -> Relay.
        assert_eq!(
            effective_routes(
                Some(&local),
                Some("42"),
                &[RouteKind::Relay, RouteKind::Lan],
                true
            ),
            vec![RouteKind::Lan, RouteKind::Relay]
        );
        // Per-computer override with use_default=false uses custom order & skips disabled.
        let mut custom = local.clone();
        custom.route_override = Some(ComputerRoutePolicy {
            use_default: false,
            order: vec![RouteKind::Relay, RouteKind::Lan],
            disabled: vec![],
            turned_off: false,
        });
        assert_eq!(
            effective_routes(Some(&custom), Some("42"), &default_prio, true),
            vec![RouteKind::Relay, RouteKind::Lan]
        );
        // Explicit use_default=true with a stale custom order still follows fixed LAN -> Tailscale -> Relay
        // while preserving disabled routes.
        custom.route_override = Some(ComputerRoutePolicy {
            use_default: true,
            order: vec![RouteKind::Relay, RouteKind::Lan],
            disabled: vec![RouteKind::Relay],
            turned_off: false,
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
        custom.route_override = Some(ComputerRoutePolicy {
            use_default: true,
            order: vec![],
            disabled: vec![RouteKind::Lan, RouteKind::Relay],
            turned_off: true,
        });
        assert_eq!(
            effective_routes(Some(&custom), Some("42"), &default_prio, true),
            Vec::<RouteKind>::new()
        );
    }

    #[test]
    fn turned_off_survives_added_routes_account_updates_and_order_resets_while_sign_out_never_turns_off(
    ) {
        let keys = serde_json::from_slice::<ClientKeys>(CLIENT_KEYS).unwrap();
        let mut directory = LocalDirectory::default();
        let mut relay_only_host = relay_host();
        relay_only_host.relay_host_id = Some("2".into());
        assert!(directory.update(remote::DEFAULT_ORIGIN, &[relay_only_host.clone()], &keys));

        // Relay-only pairing: turning off Relay sets turned_off = true.
        directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Relay],
                    turned_off: false,
                },
            )
            .unwrap();
        assert!(directory.is_turned_off(HOST));
        assert_eq!(
            effective_routes(
                directory.get(HOST),
                Some("2"),
                &RouteKind::default_priority(),
                true
            ),
            Vec::<RouteKind>::new()
        );

        // Adding LAN via Test & Save while turned off keeps turned_off = true and leaves LAN disabled.
        directory
            .set_saved_endpoint(
                HOST,
                RouteKind::Lan,
                DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                },
            )
            .unwrap();
        assert!(directory.is_turned_off(HOST));
        assert!(directory
            .get(HOST)
            .unwrap()
            .route_override
            .as_ref()
            .unwrap()
            .disabled
            .contains(&RouteKind::Lan));

        // Importing Tailscale via pairing link while turned off also keeps turned_off = true and leaves Tailscale disabled.
        let outcome = directory
            .import_endpoints(
                HOST,
                None,
                Some(DirectEndpoint {
                    address: "studio.tail.ts.net".into(),
                    port: 41920,
                }),
            )
            .unwrap();
        assert!(outcome.tailscale_changed);
        assert!(directory.is_turned_off(HOST));
        let disabled = &directory
            .get(HOST)
            .unwrap()
            .route_override
            .as_ref()
            .unwrap()
            .disabled;
        assert!(disabled.contains(&RouteKind::Relay));
        assert!(disabled.contains(&RouteKind::Lan));
        assert!(disabled.contains(&RouteKind::Tailscale));

        // Reordering and resetting to default keep turned_off = true and every switch off.
        directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay],
                    disabled: disabled.clone(),
                    turned_off: false,
                },
            )
            .unwrap();
        assert!(directory.is_turned_off(HOST));
        directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    turned_off: false,
                },
            )
            .unwrap();
        assert!(directory.is_turned_off(HOST));

        // Turning ONLY Tailscale back on clears turned_off while keeping LAN and Relay disabled.
        directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Relay, RouteKind::Lan],
                    turned_off: false,
                },
            )
            .unwrap();
        assert!(!directory.is_turned_off(HOST));
        assert_eq!(
            effective_routes(
                directory.get(HOST),
                Some("2"),
                &RouteKind::default_priority(),
                true
            ),
            vec![RouteKind::Tailscale]
        );

        // Disabling LAN and Tailscale while Relay remains enabled is NOT turned_off even when signed out.
        directory
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay],
                    disabled: vec![RouteKind::Lan, RouteKind::Tailscale],
                    turned_off: false,
                },
            )
            .unwrap();
        assert!(!directory.is_turned_off(HOST));
        assert_eq!(
            effective_routes(
                directory.get(HOST),
                Some("2"),
                &RouteKind::default_priority(),
                false
            ),
            Vec::<RouteKind>::new()
        );
        assert_eq!(
            effective_routes(
                directory.get(HOST),
                Some("2"),
                &RouteKind::default_priority(),
                true
            ),
            vec![RouteKind::Relay]
        );

        // Direct-only pairing turned off stays turned off when Relay later appears via directory.update.
        let mut direct_only = LocalDirectory::default();
        let mut lan_host = relay_host();
        lan_host.relay_host_id = None;
        assert!(direct_only.update("", &[lan_host], &keys));
        direct_only
            .set_saved_endpoint(
                HOST,
                RouteKind::Lan,
                DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                },
            )
            .unwrap();
        direct_only
            .set_route_override(
                HOST,
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .unwrap();
        assert!(direct_only.is_turned_off(HOST));
        assert!(direct_only.update(remote::DEFAULT_ORIGIN, &[relay_only_host], &keys));
        assert!(direct_only.is_turned_off(HOST));
        assert!(direct_only
            .get(HOST)
            .unwrap()
            .route_override
            .as_ref()
            .unwrap()
            .disabled
            .contains(&RouteKind::Relay));
    }

    #[test]
    fn legacy_endpoints_persist_welcome_never_writes_addresses_and_blank_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let keys = serde_json::from_slice::<ClientKeys>(CLIENT_KEYS).unwrap();
        // Legacy directory containing both auto_learned=true (LAN) and auto_learned=false (Tailscale).
        let legacy_json = serde_json::json!({
            "version": 1,
            "computers": {
                HOST: {
                    "name": "Studio",
                    "info": { "hostname": "Studio", "platform": "macos", "arch": "arm64", "os_version": "15", "runner_version": "0.21.0" },
                    "paired_at": "2026-10-22T00:00:00Z",
                    "last_seen_at": "2026-10-23T00:00:00Z",
                    "relay": { "host_id": "2", "origin": remote::DEFAULT_ORIGIN },
                    "lan": { "endpoint": { "address": "192.168.1.42", "port": 41921 }, "auto_learned": true },
                    "tailscale": { "endpoint": { "address": "studio.tail.ts.net", "port": 41920 }, "auto_learned": false },
                    "route_override": { "useDefault": false, "order": ["tailscale", "lan", "relay"], "disabled": ["relay"] }
                }
            }
        });
        std::fs::write(
            root.path().join("remote-computers.json"),
            serde_json::to_vec(&legacy_json).unwrap(),
        )
        .unwrap();

        let mut directory = LocalDirectory::load(root.path()).unwrap();
        let saved = directory.get(HOST).unwrap();
        assert_eq!(saved.lan.as_ref().unwrap().endpoint.address, "192.168.1.42");
        assert_eq!(saved.lan.as_ref().unwrap().endpoint.port, 41921);
        assert_eq!(
            saved.tailscale.as_ref().unwrap().endpoint.address,
            "studio.tail.ts.net"
        );
        assert_eq!(
            saved.route_override.as_ref().unwrap().order,
            vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay]
        );
        assert_eq!(
            saved.route_override.as_ref().unwrap().disabled,
            vec![RouteKind::Relay]
        );

        // Welcome metadata updates last_seen_at / host metadata without touching direct endpoints.
        assert!(directory.record_welcome_metadata(
            HOST,
            "Studio Pro",
            "macos",
            "0.22.0",
            Some("2026-12-17T10:00:00Z".into()),
        ));
        assert!(!directory.record_welcome_metadata(
            HOST,
            "Studio Pro",
            "macos",
            "0.22.0",
            Some("2026-12-17T10:00:00Z".into()),
        ));
        let after_meta = directory.get(HOST).unwrap();
        assert_eq!(after_meta.name, "Studio Pro");
        assert_eq!(after_meta.info.runner_version, "0.22.0");
        assert_eq!(
            after_meta.last_seen_at.as_deref(),
            Some("2026-12-17T10:00:00Z")
        );
        assert_eq!(
            after_meta.lan.as_ref().unwrap().endpoint.address,
            "192.168.1.42"
        );
        assert_eq!(
            after_meta.tailscale.as_ref().unwrap().endpoint.address,
            "studio.tail.ts.net"
        );

        // Relay list refresh never overwrites direct endpoints.
        let mut forged = relay_host();
        forged.lan_endpoint = Some(DirectEndpoint {
            address: "10.99.99.99".into(),
            port: 41920,
        });
        assert!(directory.update(remote::DEFAULT_ORIGIN, &[forged], &keys));
        assert_eq!(
            directory
                .get(HOST)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.42"
        );

        // Blank address cannot be saved or clear an endpoint.
        assert!(directory
            .set_manual_endpoint(HOST, RouteKind::Lan, None, None)
            .is_err());
        assert!(directory
            .set_manual_endpoint(HOST, RouteKind::Lan, Some("   ".into()), Some(41920))
            .is_err());
        assert_eq!(
            directory
                .get(HOST)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.42"
        );

        // Explicit edit saves with auto_learned=false and serializes auto_learned for downgrade safety.
        directory
            .set_saved_endpoint(
                HOST,
                RouteKind::Lan,
                DirectEndpoint {
                    address: "10.0.0.5".into(),
                    port: 41925,
                },
            )
            .unwrap();
        directory.save(root.path()).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.path().join("remote-computers.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["computers"][HOST]["lan"]["auto_learned"], false);
        assert_eq!(raw["computers"][HOST]["tailscale"]["auto_learned"], false);

        // Grouped link import updates changed routes, keeps omitted routes, and detects no-op imports.
        let noop = directory
            .import_endpoints(
                HOST,
                Some(DirectEndpoint {
                    address: "10.0.0.5".into(),
                    port: 41925,
                }),
                None,
            )
            .unwrap();
        assert!(!noop.any_changed());
        let both = directory
            .import_endpoints(
                HOST,
                Some(DirectEndpoint {
                    address: "192.168.2.10".into(),
                    port: 41930,
                }),
                Some(DirectEndpoint {
                    address: "100.88.14.9".into(),
                    port: 41930,
                }),
            )
            .unwrap();
        assert!(both.lan_changed && both.tailscale_changed);
        let updated = directory.get(HOST).unwrap();
        assert_eq!(
            updated.lan.as_ref().unwrap().endpoint.address,
            "192.168.2.10"
        );
        assert_eq!(updated.lan.as_ref().unwrap().endpoint.port, 41930);
        assert_eq!(
            updated.tailscale.as_ref().unwrap().endpoint.address,
            "100.88.14.9"
        );
        assert_eq!(
            updated.route_override.as_ref().unwrap().disabled,
            vec![RouteKind::Relay]
        );

        // Signed-out merge preserves paired_at, direct routes, and relay_configured.
        let mut signed_out = Vec::new();
        directory.merge(None, &mut signed_out, &keys);
        assert_eq!(signed_out.len(), 1);
        assert_eq!(
            signed_out[0].available_routes,
            vec![RouteKind::Lan, RouteKind::Tailscale]
        );
        assert!(signed_out[0].relay_configured);
        assert!(signed_out[0].paired_at.is_some());
        assert_eq!(signed_out[0].lan_auto_learned, None);
        assert_eq!(signed_out[0].tailscale_auto_learned, None);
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
    fn record_welcome_metadata_marks_dirty_for_last_seen_at_and_persists() {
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
        directory.set_initial_endpoints(HOST, Some(ep.clone()), None, None);

        let ts = "2026-12-13T12:00:00Z".to_owned();
        assert!(directory.record_welcome_metadata(
            HOST,
            "Studio",
            "macos",
            "0.22.0",
            Some(ts.clone())
        ));
        assert!(!directory.record_welcome_metadata(
            HOST,
            "Studio",
            "macos",
            "0.22.0",
            Some(ts.clone())
        ));
        directory.save(root.path()).unwrap();
        let reloaded = LocalDirectory::load(root.path()).unwrap();
        assert_eq!(
            reloaded.get(HOST).unwrap().last_seen_at.as_deref(),
            Some(ts.as_str())
        );
        assert_eq!(
            reloaded.get(HOST).unwrap().lan.as_ref().unwrap().endpoint,
            ep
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
        directory.set_initial_endpoints(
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

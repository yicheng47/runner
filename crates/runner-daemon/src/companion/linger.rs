use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, Weak},
};
use tokio::{
    sync::Notify,
    time::{Duration, Instant},
};

use super::Stream;

pub const RESUME_BUFFER_SIZE: usize = 256 * 1024;
pub const LINGER_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LingerToken {
    global_epoch: u64,
    device_epoch: u64,
}

pub(super) struct LingeringStream {
    pub(super) old_channel: u64,
    pub(super) stream: Stream,
}

impl LingeringStream {
    pub(super) fn can_resume(&self, resume_seq: u64, graphics: bool) -> bool {
        self.stream.can_resume(resume_seq, graphics)
    }
}

pub(super) struct ActiveClaim {
    store: Arc<LingerStore>,
    fingerprint: String,
    session: String,
    claim_id: u64,
    disarmed: bool,
}

impl ActiveClaim {
    fn disarm(mut self) -> u64 {
        self.disarmed = true;
        self.claim_id
    }
}

impl Drop for ActiveClaim {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let mut state = self.store.state.lock().unwrap();
        let key = (self.fingerprint.clone(), self.session.clone());
        state.remove_active(&key, self.claim_id);
        state.prune_owner_if_idle(&key);
    }
}

struct LingerEntry {
    old_channel: u64,
    stream: Stream,
    expires_at: Instant,
}

#[derive(Default)]
struct LingerState {
    global_epoch: u64,
    device_epochs: HashMap<String, u64>,
    next_claim: u64,
    active: HashMap<(String, String), HashSet<u64>>,
    latest_owner: HashMap<(String, String), u64>,
    entries: HashMap<(String, String), LingerEntry>,
    reaper_running: bool,
}

impl LingerState {
    fn remove_active(&mut self, key: &(String, String), claim_id: u64) -> bool {
        let mut now_empty = true;
        if let Some(set) = self.active.get_mut(key) {
            set.remove(&claim_id);
            if set.is_empty() {
                self.active.remove(key);
            } else {
                now_empty = false;
            }
        }
        now_empty
    }

    fn prune_owner_if_idle(&mut self, key: &(String, String)) {
        if !self.active.contains_key(key) && !self.entries.contains_key(key) {
            self.latest_owner.remove(key);
        }
    }
}

pub struct LingerStore {
    state: Mutex<LingerState>,
    wake: Arc<Notify>,
}

impl LingerStore {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LingerState::default()),
            wake: Arc::new(Notify::new()),
        })
    }

    pub fn token(&self, fingerprint: &str) -> LingerToken {
        let state = self.state.lock().unwrap();
        LingerToken {
            global_epoch: state.global_epoch,
            device_epoch: state.device_epochs.get(fingerprint).copied().unwrap_or(0),
        }
    }

    pub(super) fn begin_attach(
        self: &Arc<Self>,
        fingerprint: &str,
        session: &str,
        already_attached: bool,
    ) -> (ActiveClaim, Option<LingeringStream>) {
        let key = (fingerprint.to_owned(), session.to_owned());
        let (claim_id, candidate, drop_entry) = {
            let mut state = self.state.lock().unwrap();
            let had_active = state.active.get(&key).is_some_and(|set| !set.is_empty());
            state.next_claim += 1;
            let claim_id = state.next_claim;
            state
                .active
                .entry(key.clone())
                .or_default()
                .insert(claim_id);
            state.latest_owner.insert(key.clone(), claim_id);
            let entry = state.entries.remove(&key);
            if already_attached || had_active {
                (claim_id, None, entry)
            } else {
                (claim_id, entry, None)
            }
        };
        drop(drop_entry);
        let claim = ActiveClaim {
            store: self.clone(),
            fingerprint: fingerprint.to_owned(),
            session: session.to_owned(),
            claim_id,
            disarmed: false,
        };
        let lingering = candidate.and_then(|entry| {
            if entry.expires_at <= Instant::now() || entry.stream.is_linger_dead() {
                drop(entry);
                None
            } else {
                Some(LingeringStream {
                    old_channel: entry.old_channel,
                    stream: entry.stream,
                })
            }
        });
        (claim, lingering)
    }

    pub(super) fn park(
        self: &Arc<Self>,
        fingerprint: &str,
        token: LingerToken,
        streams: VecDeque<Stream>,
    ) {
        if streams.is_empty() {
            return;
        }
        // Require a live Tokio runtime so the 60s reaper can run; otherwise detach immediately.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            drop(streams);
            return;
        };
        let now = Instant::now();
        let expires_at = now + LINGER_TIMEOUT;
        let mut replaced = Vec::new();
        let mut rejected = Vec::new();
        let mut released_leases = Vec::new();
        let mut spawn_reaper = false;
        {
            let mut state = self.state.lock().unwrap();
            let current_device_epoch = state.device_epochs.get(fingerprint).copied().unwrap_or(0);
            if state.global_epoch != token.global_epoch
                || current_device_epoch != token.device_epoch
            {
                drop(state);
                drop(streams);
                return;
            }
            let stale: Vec<_> = state
                .entries
                .iter()
                .filter(|(_, entry)| entry.expires_at <= now || entry.stream.is_linger_dead())
                .map(|(key, _)| key.clone())
                .collect();
            for key in stale {
                if let Some(entry) = state.entries.remove(&key) {
                    replaced.push(entry);
                }
                state.prune_owner_if_idle(&key);
            }
            let mut parked_any = false;
            for mut stream in streams {
                let old_channel = stream.channel;
                let session = stream.session.clone();
                let key = (fingerprint.to_owned(), session);
                let claim_id = stream.claim.take().map(ActiveClaim::disarm);
                let sole_remaining = claim_id.is_some_and(|id| state.remove_active(&key, id))
                    && claim_id.is_some_and(|id| state.latest_owner.get(&key) == Some(&id));
                if !sole_remaining {
                    if let Some(prev) = state.entries.remove(&key) {
                        replaced.push(prev);
                    }
                    state.prune_owner_if_idle(&key);
                    rejected.push(stream);
                    continue;
                }
                if let Some(lease) = stream.enter_linger(self.wake.clone()) {
                    released_leases.push(lease);
                    parked_any = true;
                    if let Some(prev) = state.entries.insert(
                        key,
                        LingerEntry {
                            old_channel,
                            stream,
                            expires_at,
                        },
                    ) {
                        replaced.push(prev);
                    }
                } else {
                    if let Some(prev) = state.entries.remove(&key) {
                        replaced.push(prev);
                    }
                    state.prune_owner_if_idle(&key);
                    rejected.push(stream);
                }
            }
            if parked_any && !state.reaper_running {
                state.reaper_running = true;
                spawn_reaper = true;
            }
        }
        drop(released_leases);
        drop(replaced);
        drop(rejected);
        if spawn_reaper {
            let weak = Arc::downgrade(self);
            runtime.spawn(async move {
                reap_loop(weak).await;
            });
        } else {
            self.wake.notify_one();
        }
    }

    pub(super) fn drop_stream(&self, fingerprint: &str, session: &str) {
        let removed = {
            let mut state = self.state.lock().unwrap();
            let key = (fingerprint.to_owned(), session.to_owned());
            let removed = state.entries.remove(&key);
            state.prune_owner_if_idle(&key);
            removed
        };
        drop(removed);
    }

    pub fn revoke_device(&self, fingerprint: &str) {
        let removed: Vec<_> = {
            let state = &mut *self.state.lock().unwrap();
            let epoch = state
                .device_epochs
                .entry(fingerprint.to_owned())
                .or_insert(0);
            *epoch += 1;
            let removed = state.entries.drain().map(|(_, entry)| entry).collect();
            let active = &state.active;
            state.latest_owner.retain(|key, _| active.contains_key(key));
            removed
        };
        drop(removed);
        self.wake.notify_one();
    }

    pub fn drop_all(&self) {
        let removed: Vec<_> = {
            let state = &mut *self.state.lock().unwrap();
            state.global_epoch += 1;
            let removed = state.entries.drain().map(|(_, entry)| entry).collect();
            let active = &state.active;
            state.latest_owner.retain(|key, _| active.contains_key(key));
            removed
        };
        drop(removed);
        self.wake.notify_one();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.state.lock().unwrap().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, fingerprint: &str, session: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .entries
            .contains_key(&(fingerprint.to_owned(), session.to_owned()))
    }
}

impl Drop for LingerStore {
    fn drop(&mut self) {
        self.drop_all();
    }
}

async fn reap_loop(weak: Weak<LingerStore>) {
    loop {
        let Some(store) = weak.upgrade() else {
            return;
        };
        let (expired, next_deadline) = {
            let mut state = store.state.lock().unwrap();
            let now = Instant::now();
            let stale: Vec<_> = state
                .entries
                .iter()
                .filter(|(_, entry)| entry.expires_at <= now || entry.stream.is_linger_dead())
                .map(|(key, _)| key.clone())
                .collect();
            let mut expired = Vec::with_capacity(stale.len());
            for key in stale {
                if let Some(entry) = state.entries.remove(&key) {
                    expired.push(entry);
                }
                state.prune_owner_if_idle(&key);
            }
            let next = state.entries.values().map(|entry| entry.expires_at).min();
            if next.is_none() {
                state.reaper_running = false;
            }
            (expired, next)
        };
        drop(expired);
        let Some(deadline) = next_deadline else {
            return;
        };
        let wake = store.wake.clone();
        drop(store);
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {}
            _ = wake.notified() => {}
        }
    }
}

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use gpui::{Context, EventEmitter};
use runner_core::remote::{Computer, RemoteDeviceMatches, RemoteState, RemoteStatus, RemoteTrust};

use super::AppStore;

#[derive(Clone, serde::Deserialize)]
pub(crate) struct RemotePairing {
    pub name: String,
    pub fingerprint: String,
    #[serde(default)]
    pub consumed_window: bool,
}

impl EventEmitter<RemotePairing> for AppStore {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RemoteMatchesFetchToken {
    pub(crate) connection_epoch: u64,
    pub(crate) clear_seq: u64,
    pub(crate) trust_generation: u64,
    pub(crate) observed_revision: u64,
}

pub(super) enum RemoteUpdate {
    Status(Box<RemoteStatus>),
    Trust(RemoteTrust),
    IdentityReset(RemoteTrust),
    DeviceMatches {
        connection_epoch: u64,
        clear_seq: u64,
        matches: RemoteDeviceMatches,
    },
    ClearDeviceMatches {
        connection_epoch: u64,
        clear_seq: u64,
        advance_epoch: bool,
    },
    Paired(RemotePairing),
}

#[derive(Clone)]
pub(crate) enum RemoteWarning {
    Stopped(Box<RemoteStatus>),
    PinLocked,
}

/// Shared atomic handles coordinating `AppStore`'s foreground remote-device
/// transitions with its background `remote_events_task`.
#[derive(Clone)]
pub(super) struct RemoteDeviceMatchAtomics {
    min_revision: Arc<AtomicU64>,
    connection_epoch: Arc<AtomicU64>,
    clear_seq: Arc<AtomicU64>,
}

impl RemoteDeviceMatchAtomics {
    fn new() -> Self {
        Self {
            min_revision: Arc::new(AtomicU64::new(0)),
            connection_epoch: Arc::new(AtomicU64::new(1)),
            clear_seq: Arc::new(AtomicU64::new(1)),
        }
    }

    pub(super) fn snapshot_epoch_and_clear(&self) -> (u64, u64) {
        (
            self.connection_epoch.load(Ordering::Acquire),
            self.clear_seq.load(Ordering::Acquire),
        )
    }

    fn min_revision(&self) -> u64 {
        self.min_revision.load(Ordering::Acquire)
    }

    pub(super) fn record_min_revision(&self, revision: u64) {
        self.min_revision.fetch_max(revision, Ordering::AcqRel);
    }

    pub(super) fn advance_connection_epoch(&self) -> (u64, u64) {
        let next_epoch = self.connection_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let next_clear = self.clear_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.min_revision.store(0, Ordering::Release);
        (next_epoch, next_clear)
    }

    pub(super) fn advance_clear_seq(&self) -> (u64, u64) {
        let cur_epoch = self.connection_epoch.load(Ordering::Acquire);
        let next_clear = self.clear_seq.fetch_add(1, Ordering::AcqRel) + 1;
        (cur_epoch, next_clear)
    }

    fn bump_clear_seq(&self) {
        self.clear_seq.fetch_add(1, Ordering::AcqRel);
    }

    fn clear_and_maybe_advance_epoch(&self, advance_epoch: bool) {
        self.clear_seq.fetch_add(1, Ordering::AcqRel);
        if advance_epoch {
            self.connection_epoch.fetch_add(1, Ordering::AcqRel);
            self.min_revision.store(0, Ordering::Release);
        }
    }
}

struct RemoteRefreshGuard {
    trust_fresh: bool,
    matches_fresh: bool,
}

struct RemoteStatusOutcome {
    enrollment_ended: bool,
    warning: Option<RemoteWarning>,
}

/// Ephemeral remote-device generations, reset deduplication, revision tracking,
/// and shared background-task atomics owned by `AppStore`, kept separate from
/// persisted `AppSettings`.
pub(super) struct RemoteDeviceState {
    trust_generation: u64,
    status_generation: u64,
    reset_seq: u64,
    last_applied_reset_fingerprint: Option<String>,
    matches_revision: u64,
    atomics: RemoteDeviceMatchAtomics,
}

impl RemoteDeviceState {
    pub(super) fn new() -> Self {
        Self {
            trust_generation: 0,
            status_generation: 0,
            reset_seq: 0,
            last_applied_reset_fingerprint: None,
            matches_revision: 0,
            atomics: RemoteDeviceMatchAtomics::new(),
        }
    }

    pub(super) fn shared_atomics(&self) -> RemoteDeviceMatchAtomics {
        self.atomics.clone()
    }

    fn reset_seq(&self) -> u64 {
        self.reset_seq
    }

    fn status_generation(&self) -> u64 {
        self.status_generation
    }

    fn record_identity_reset(&mut self, fingerprint: Option<&str>) -> bool {
        if fingerprint.is_some() && self.last_applied_reset_fingerprint.as_deref() == fingerprint {
            return false;
        }
        self.last_applied_reset_fingerprint = fingerprint.map(str::to_owned);
        self.reset_seq = self.reset_seq.wrapping_add(1);
        true
    }

    fn begin_matches_fetch(&self) -> RemoteMatchesFetchToken {
        let (connection_epoch, clear_seq) = self.atomics.snapshot_epoch_and_clear();
        RemoteMatchesFetchToken {
            connection_epoch,
            clear_seq,
            trust_generation: self.trust_generation,
            observed_revision: self.matches_revision,
        }
    }

    fn check_guarded_refresh(&self, token: RemoteMatchesFetchToken) -> RemoteRefreshGuard {
        let (current_epoch, current_clear) = self.atomics.snapshot_epoch_and_clear();
        let trust_fresh = token.connection_epoch == current_epoch
            && token.trust_generation == self.trust_generation;
        let matches_fresh = trust_fresh
            && token.clear_seq == current_clear
            && self.matches_revision <= token.observed_revision;
        RemoteRefreshGuard {
            trust_fresh,
            matches_fresh,
        }
    }

    fn apply_device_matches(
        &mut self,
        connection_epoch: u64,
        clear_seq: u64,
        incoming: RemoteDeviceMatches,
        trust: Option<&RemoteTrust>,
        matches_cache: &mut HashMap<String, String>,
    ) {
        let (current_epoch, current_clear) = self.atomics.snapshot_epoch_and_clear();
        if connection_epoch != current_epoch || clear_seq != current_clear {
            return;
        }
        let min_revision = self.atomics.min_revision();
        if incoming.revision < self.matches_revision || incoming.revision < min_revision {
            return;
        }
        self.matches_revision = incoming.revision;
        let mut by_computer: HashMap<String, usize> = HashMap::new();
        let mut by_device: HashMap<String, usize> = HashMap::new();
        for pair in &incoming.matches {
            *by_computer.entry(pair.computer_id.clone()).or_default() += 1;
            *by_device
                .entry(pair.device_fingerprint.clone())
                .or_default() += 1;
        }
        let mut next: HashMap<String, String> = incoming
            .matches
            .into_iter()
            .filter(|pair| {
                !pair.computer_id.is_empty()
                    && !pair.device_fingerprint.is_empty()
                    && by_computer.get(&pair.computer_id).copied() == Some(1)
                    && by_device.get(&pair.device_fingerprint).copied() == Some(1)
            })
            .map(|pair| (pair.computer_id, pair.device_fingerprint))
            .collect();
        if let Some(trust) = trust {
            retain_live_trust_matches(&mut next, trust);
        }
        *matches_cache = next;
    }

    fn apply_clear_device_matches_event(
        &mut self,
        connection_epoch: u64,
        clear_seq: u64,
        advance_epoch: bool,
        matches_cache: &mut HashMap<String, String>,
    ) {
        let (current_epoch, current_clear) = self.atomics.snapshot_epoch_and_clear();
        if connection_epoch == current_epoch && (advance_epoch || clear_seq == current_clear) {
            matches_cache.clear();
            if advance_epoch {
                self.matches_revision = 0;
                self.trust_generation = self.trust_generation.wrapping_add(1);
            }
        }
    }

    fn clear_device_matches(
        &mut self,
        advance_epoch: bool,
        matches_cache: &mut HashMap<String, String>,
    ) {
        matches_cache.clear();
        self.atomics.clear_and_maybe_advance_epoch(advance_epoch);
        if advance_epoch {
            self.matches_revision = 0;
            self.trust_generation = self.trust_generation.wrapping_add(1);
        }
    }

    fn clear_match_for_device(
        &mut self,
        fingerprint: &str,
        matches_cache: &mut HashMap<String, String>,
    ) {
        self.atomics.bump_clear_seq();
        matches_cache.retain(|_, fp| fp != fingerprint);
    }

    fn clear_match_for_computer(
        &mut self,
        computer_id: &str,
        matches_cache: &mut HashMap<String, String>,
    ) {
        self.atomics.bump_clear_seq();
        matches_cache.remove(computer_id);
    }

    fn apply_status(
        &mut self,
        slot: &mut Option<RemoteStatus>,
        status: RemoteStatus,
        live: bool,
    ) -> RemoteStatusOutcome {
        let enrollment_ended =
            live && slot.as_ref().is_some_and(|previous| {
                matches!(
                    previous.state,
                    RemoteState::Enrolling { .. } | RemoteState::Confirming { .. }
                )
            }) && !matches!(
                status.state,
                RemoteState::Enrolling { .. } | RemoteState::Confirming { .. }
            );
        let warning = (live
            && crate::surfaces::settings::remote::warn_transition(slot.as_ref(), &status))
        .then(|| RemoteWarning::Stopped(Box::new(status.clone())));
        self.status_generation = self.status_generation.wrapping_add(1);
        *slot = Some(status);
        RemoteStatusOutcome {
            enrollment_ended,
            warning,
        }
    }

    fn apply_trust(
        &mut self,
        slot: &mut Option<RemoteTrust>,
        matches_cache: &mut HashMap<String, String>,
        trust: RemoteTrust,
        live: bool,
    ) -> Option<RemoteWarning> {
        let prev_fp = slot
            .as_ref()
            .and_then(|previous| previous.fingerprint.as_deref());
        let host_identity_changed = prev_fp.is_some() && trust.fingerprint.as_deref() != prev_fp;
        let warning = (live
            && crate::surfaces::settings::remote::warn_pin_lock(slot.as_ref(), &trust))
        .then_some(RemoteWarning::PinLocked);
        if host_identity_changed {
            self.clear_device_matches(true, matches_cache);
        } else {
            retain_live_trust_matches(matches_cache, &trust);
        }
        self.trust_generation = self.trust_generation.wrapping_add(1);
        *slot = Some(trust);
        warning
    }
}

fn retain_live_trust_matches(matches: &mut HashMap<String, String>, trust: &RemoteTrust) {
    if matches.is_empty() {
        return;
    }
    let mut fp_counts: HashMap<&str, usize> = HashMap::new();
    for device in &trust.devices {
        *fp_counts.entry(device.fingerprint.as_str()).or_default() += 1;
    }
    matches.retain(|_, fp| fp_counts.get(fp.as_str()).copied() == Some(1));
}

impl AppStore {
    pub(crate) fn remote_signed_in(&self) -> bool {
        self.remote_status
            .as_ref()
            .is_some_and(crate::surfaces::settings::remote::account::signed_in)
    }

    pub(crate) fn apply_remote_status(&mut self, status: RemoteStatus, live: bool) {
        self.apply_remote_update(RemoteUpdate::Status(Box::new(status)), live);
    }

    pub(crate) fn apply_remote_trust(&mut self, trust: RemoteTrust, live: bool) {
        self.apply_remote_update(RemoteUpdate::Trust(trust), live);
    }

    pub(crate) fn remote_reset_seq(&self) -> u64 {
        self.remote_devices.reset_seq()
    }

    pub(crate) fn remote_status_generation(&self) -> u64 {
        self.remote_devices.status_generation()
    }

    /// Processes a confirmed remote-identity reset once across both the Settings RPC reply and
    /// live daemon events. Deduplicates duplicate notifications carrying the same replacement
    /// fingerprint so a delayed reply or event never clears a newer pairing/workspace.
    pub(crate) fn apply_remote_identity_reset(
        &mut self,
        trust: RemoteTrust,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self
            .remote_devices
            .record_identity_reset(trust.fingerprint.as_deref())
        {
            return false;
        }
        self.apply_remote_update(RemoteUpdate::Trust(trust), false);
        self.clear_remote_device_matches(true);
        self.remote_clients.update(cx, |clients, cx| {
            clients.clear_for_reset(cx);
            clients.refresh(cx);
        });
        true
    }

    pub(crate) fn begin_remote_matches_fetch(&self) -> RemoteMatchesFetchToken {
        self.remote_devices.begin_matches_fetch()
    }

    pub(crate) fn apply_remote_device_matches(
        &mut self,
        connection_epoch: u64,
        clear_seq: u64,
        incoming: RemoteDeviceMatches,
    ) {
        self.remote_devices.apply_device_matches(
            connection_epoch,
            clear_seq,
            incoming,
            self.remote_trust.as_ref(),
            &mut self.remote_device_matches,
        );
    }

    pub(crate) fn apply_guarded_remote_refresh(
        &mut self,
        token: RemoteMatchesFetchToken,
        trust: Option<RemoteTrust>,
        matches: Option<RemoteDeviceMatches>,
    ) {
        let guard = self.remote_devices.check_guarded_refresh(token);
        if guard.trust_fresh {
            if let Some(trust) = trust {
                self.apply_remote_trust(trust, false);
            }
        }
        match matches {
            Some(incoming) => {
                self.apply_remote_device_matches(token.connection_epoch, token.clear_seq, incoming);
            }
            None if guard.matches_fresh => {
                self.clear_remote_device_matches(false);
            }
            None => {}
        }
    }

    pub(crate) fn clear_remote_device_matches(&mut self, advance_epoch: bool) {
        self.remote_devices
            .clear_device_matches(advance_epoch, &mut self.remote_device_matches);
    }

    pub(crate) fn clear_remote_device_match_for_device(&mut self, fingerprint: &str) {
        self.remote_devices
            .clear_match_for_device(fingerprint, &mut self.remote_device_matches);
    }

    pub(crate) fn clear_remote_device_match_for_computer(&mut self, computer_id: &str) {
        self.remote_devices
            .clear_match_for_computer(computer_id, &mut self.remote_device_matches);
    }

    pub(crate) fn prune_remote_device_matches_for_computers(&mut self, computers: &[Computer]) {
        if self.remote_device_matches.is_empty() {
            return;
        }
        let mut paired_counts: HashMap<&str, usize> = HashMap::new();
        for computer in computers.iter().filter(|c| !c.is_self && c.paired) {
            *paired_counts.entry(computer.id.as_str()).or_default() += 1;
        }
        self.remote_device_matches
            .retain(|computer_id, _| paired_counts.get(computer_id.as_str()).copied() == Some(1));
    }

    pub(super) fn apply_remote_update(&mut self, update: RemoteUpdate, live: bool) {
        let was_signed_in = self.remote_signed_in();
        let warning = match update {
            RemoteUpdate::Paired(_) | RemoteUpdate::IdentityReset(_) => return,
            RemoteUpdate::DeviceMatches {
                connection_epoch,
                clear_seq,
                matches,
            } => {
                self.apply_remote_device_matches(connection_epoch, clear_seq, matches);
                return;
            }
            RemoteUpdate::ClearDeviceMatches {
                connection_epoch,
                clear_seq,
                advance_epoch,
            } => {
                self.remote_devices.apply_clear_device_matches_event(
                    connection_epoch,
                    clear_seq,
                    advance_epoch,
                    &mut self.remote_device_matches,
                );
                return;
            }
            RemoteUpdate::Status(status) => {
                let outcome =
                    self.remote_devices
                        .apply_status(&mut self.remote_status, *status, live);
                if outcome.enrollment_ended {
                    self.revisions.remote_enrollment =
                        self.revisions.remote_enrollment.wrapping_add(1);
                }
                outcome.warning
            }
            RemoteUpdate::Trust(trust) => self.remote_devices.apply_trust(
                &mut self.remote_trust,
                &mut self.remote_device_matches,
                trust,
                live,
            ),
        };
        if self.remote_signed_in() != was_signed_in {
            self.revisions.shell_settings = self.revisions.shell_settings.wrapping_add(1);
        }
        if let Some(warning) = warning {
            self.remote_warning = Some(warning);
            self.revisions.remote_notice = self.revisions.remote_notice.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::remote::RemoteDeviceMatch;

    #[test]
    fn shared_atomics_alias_exact_arcs_and_clear_event_honors_epoch_and_clear_seq_1954() {
        let mut state = RemoteDeviceState::new();
        let bg = state.shared_atomics();
        assert!(Arc::ptr_eq(
            &state.atomics.connection_epoch,
            &bg.connection_epoch
        ));
        assert!(Arc::ptr_eq(&state.atomics.clear_seq, &bg.clear_seq));
        assert!(Arc::ptr_eq(&state.atomics.min_revision, &bg.min_revision));
        assert_eq!(bg.snapshot_epoch_and_clear(), (1, 1));
        assert_eq!(bg.min_revision(), 0);

        let mut cache = HashMap::new();
        state.apply_device_matches(
            1,
            1,
            RemoteDeviceMatches {
                revision: 4,
                matches: vec![RemoteDeviceMatch {
                    computer_id: "comp-1".into(),
                    device_fingerprint: "fp-1".into(),
                }],
            },
            None,
            &mut cache,
        );
        assert_eq!(cache.get("comp-1").map(String::as_str), Some("fp-1"));

        // Stale non-epoch clear event from an older clear_seq is ignored.
        bg.advance_clear_seq();
        state.apply_clear_device_matches_event(1, 1, false, &mut cache);
        assert_eq!(cache.get("comp-1").map(String::as_str), Some("fp-1"));

        // Background epoch advance clears cache, resets matches_revision, and bumps trust_generation
        // even if a subsequent clear_seq bump happened before the foreground event arrived.
        let tok_before = state.begin_matches_fetch();
        let (next_epoch, next_clear) = bg.advance_connection_epoch();
        bg.advance_clear_seq();
        state.apply_clear_device_matches_event(next_epoch, next_clear, true, &mut cache);
        assert!(cache.is_empty());
        let tok_after = state.begin_matches_fetch();
        assert_eq!(tok_after.connection_epoch, next_epoch);
        assert_eq!(tok_after.observed_revision, 0);
        assert_eq!(tok_after.trust_generation, tok_before.trust_generation + 1);
    }
}

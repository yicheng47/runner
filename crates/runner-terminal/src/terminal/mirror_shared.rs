use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use runner_core::protocol::terminal::{TerminalAttachment, TerminalController, TerminalMetadata};
use runner_core::protocol::{ClientError, DaemonClient};

use crate::input_state::InputEvent;
use crate::kitty::CellSize;
use crate::screen::ViewportSnapshot;
use crate::types::{CursorShape, SelectionKind};

use super::find;
use super::mirror_actor::MirrorCommand;
use super::rpc_pool::BoundedRpcPool;
use super::{MirrorGraphicsObserver, TerminalControl, TerminalOutputActivity};

#[derive(Default)]
pub(super) struct ConfigureState {
    pub(super) local: Option<(usize, CursorShape, bool)>,
    pub(super) daemon_applied: Option<(usize, &'static str)>,
    pub(super) desired_version: u64,
    attempted_version: u64,
    pub(super) in_flight: bool,
}

pub(super) const MAX_METADATA_RETRIES: usize = 3;
const METADATA_BACKOFF_MS: [u64; MAX_METADATA_RETRIES] = [50, 150, 500];

#[derive(Default)]
pub(super) struct MetadataState {
    pub(super) consecutive_failures: u8,
    pub(super) max_failed_seq: Option<u64>,
    pub(super) current: TerminalMetadata,
    next_seq: u64,
    applied_seq: u64,
    pub(super) requested_seq: u64,
    pub(super) in_flight: bool,
    // None while the latest request is queued, even if an older RPC is still running.
    latest_refresh_seq: Option<u64>,
    wake_always_req_seq: u64,
    woken_always_req_seq: u64,
}

impl MetadataState {
    fn newer_refresh_pending(&self, failed_seq: u64) -> bool {
        self.in_flight && self.latest_refresh_seq.is_none_or(|seq| seq > failed_seq)
    }
}

#[derive(Default)]
pub(super) struct MirrorGraphicsObserverState {
    pub(super) observer: Option<Arc<dyn MirrorGraphicsObserver>>,
    pub(super) bridge_version: u64,
}

#[derive(Default)]
pub(super) struct CompositionClearState {
    pub(super) pending: bool,
    pub(super) generation: u64,
    pub(super) retry_running: bool,
    retry_immediate: bool,
}

pub(super) fn cursor_shape_wire(cursor_shape: CursorShape) -> &'static str {
    match cursor_shape {
        CursorShape::Block => "block",
        CursorShape::Underline => "underline",
        CursorShape::Beam => "beam",
        CursorShape::HollowBlock => "hollow",
        CursorShape::Hidden => "hidden",
    }
}

pub(super) struct MirrorShared {
    pub(super) mirror_id: u64,
    pub(super) published: Mutex<Arc<ViewportSnapshot>>,
    pub(super) viewport_dirty: AtomicBool,
    pub(super) size: Mutex<(u16, u16)>,
    pub(super) cell_size: Mutex<CellSize>,
    pub(super) scroll_mark: Mutex<find::ScrollMark>,
    pub(super) activity: Mutex<TerminalOutputActivity>,
    pub(super) sync_snapshot: Mutex<(Option<Instant>, usize, bool)>,
    pub(super) sync_open: Arc<AtomicBool>,
    pub(super) selection_kind: Mutex<Option<SelectionKind>>,
    pub(super) primary_selection_owner: AtomicU64,
    pub(super) pane_selection_kinds: Mutex<HashMap<u64, SelectionKind>>,
    pub(super) viewport_holds: Arc<AtomicUsize>,
    pub(super) viewers: Arc<AtomicUsize>,
    pub(super) waker: Arc<dyn Fn() + Send + Sync>,
    pub(super) client: DaemonClient,
    pub(super) rpc_pool: Arc<BoundedRpcPool>,
    pub(super) session_id: String,
    pub(super) subscriber_id: AtomicU64,
    pub(super) is_remote: bool,
    pub(super) attach_epoch: AtomicU64,
    pub(super) resize_epoch: AtomicU64,
    pub(super) graphics_observer: Mutex<MirrorGraphicsObserverState>,
    pub(super) metadata_state: Mutex<MetadataState>,
    pub(super) cmd_tx: Sender<MirrorCommand>,
    pub(super) remote_vt_title: Mutex<Option<String>>,
    pub(super) configure: Mutex<ConfigureState>,
    pub(super) control: Mutex<TerminalControl>,
    pub(super) composition_rpc: Mutex<()>,
    pub(super) composition_clear: Arc<(Mutex<CompositionClearState>, Condvar)>,
    pub(super) shutting_down: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) metadata_refreshes_stopped: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) actor_thread: Mutex<Option<thread::ThreadId>>,
    #[cfg(test)]
    pub(super) render_state_updates: AtomicUsize,
    #[cfg(test)]
    pub(super) selection_formats: AtomicUsize,
    #[cfg(test)]
    pub(super) actor_commands_handled: AtomicUsize,
    #[cfg(test)]
    pub(super) after_drain_slice: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl MirrorShared {
    pub(super) fn attach_for_sync(&self) -> std::result::Result<TerminalAttachment, ClientError> {
        if self.is_remote {
            self.client.attach(&self.session_id)
        } else {
            self.client.attach_with_graphics(
                &self.session_id,
                true,
                self.subscriber_id.load(Ordering::Acquire),
            )
        }
    }

    pub(super) fn wake_viewers(&self) {
        if self.viewers.load(Ordering::Acquire) > 0 {
            (self.waker)();
        }
    }

    pub(super) fn graphics_observer(&self) -> Option<Arc<dyn MirrorGraphicsObserver>> {
        self.graphics_observer.lock().unwrap().observer.clone()
    }

    fn metadata_changed(current: &TerminalMetadata, metadata: &TerminalMetadata) -> bool {
        current.delivery != metadata.delivery
            || current.title != metadata.title
            || current.live_cwd != metadata.live_cwd
            || current.link_cwd != metadata.link_cwd
            || current.controller != metadata.controller
    }

    fn begin_metadata_fetch(&self) -> u64 {
        let mut state = self.metadata_state.lock().unwrap();
        state.consecutive_failures = 0;
        state.next_seq = state.next_seq.wrapping_add(1);
        state.next_seq
    }

    pub(super) fn advance_metadata_barrier(&self) {
        let mut state = self.metadata_state.lock().unwrap();
        state.next_seq = state.next_seq.wrapping_add(1);
        state.applied_seq = state.next_seq;
    }

    fn apply_metadata_if_current(
        &self,
        state: &mut MetadataState,
        seq: u64,
        metadata: Option<TerminalMetadata>,
    ) -> Option<bool> {
        if seq < state.applied_seq {
            return None;
        }
        let Some(metadata) = metadata else {
            if state.max_failed_seq.is_none_or(|failed| seq > failed) {
                state.max_failed_seq = Some(seq);
                if state.newer_refresh_pending(seq) || self.shutting_down.load(Ordering::Acquire) {
                    return None;
                }
                if let Some(ms) = METADATA_BACKOFF_MS.get(usize::from(state.consecutive_failures)) {
                    let deadline = Instant::now() + Duration::from_millis(*ms);
                    let _ = self
                        .cmd_tx
                        .send(MirrorCommand::ScheduleMetadataRetry(Some((deadline, seq))));
                }
            }
            return None;
        };
        // An older resync can still improve the snapshot without covering a newer lost change.
        if state.max_failed_seq.is_some_and(|failed| seq >= failed) {
            state.max_failed_seq = None;
            state.consecutive_failures = 0;
            let _ = self.cmd_tx.send(MirrorCommand::ScheduleMetadataRetry(None));
        }
        let changed = Self::metadata_changed(&state.current, &metadata);
        state.current = metadata;
        state.applied_seq = seq;
        Some(changed)
    }

    pub(super) fn fetch_metadata(&self) -> (u64, Option<TerminalMetadata>) {
        let seq = self.begin_metadata_fetch();
        (seq, self.client.terminal_metadata(&self.session_id).ok())
    }

    pub(super) fn finish_metadata(&self, (seq, metadata): (u64, Option<TerminalMetadata>)) -> bool {
        let mut state = self.metadata_state.lock().unwrap();
        self.apply_metadata_if_current(&mut state, seq, metadata)
            .unwrap_or(false)
    }

    pub(super) fn refresh_metadata(&self) -> bool {
        self.finish_metadata(self.fetch_metadata())
    }

    pub(super) fn request_metadata_refresh(self: &Arc<Self>, wake_always_on_change: bool) {
        self.queue_metadata_refresh(wake_always_on_change, None);
    }

    pub(super) fn queue_metadata_refresh(
        self: &Arc<Self>,
        wake_always_on_change: bool,
        retry_for: Option<u64>,
    ) {
        #[cfg(any(test, feature = "test-support"))]
        if self.metadata_refreshes_stopped.load(Ordering::Acquire) {
            return;
        }
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let spawn = {
            let mut state = self.metadata_state.lock().unwrap();
            if let Some(failed_seq) = retry_for {
                if state.max_failed_seq != Some(failed_seq)
                    || state.applied_seq >= failed_seq
                    || state.newer_refresh_pending(failed_seq)
                {
                    return;
                }
                state.consecutive_failures += 1;
            } else {
                state.consecutive_failures = 0;
                if state.max_failed_seq.is_some() {
                    let _ = self.cmd_tx.send(MirrorCommand::ScheduleMetadataRetry(None));
                }
            }
            state.latest_refresh_seq = None;
            state.requested_seq = state.requested_seq.wrapping_add(1);
            if wake_always_on_change {
                state.wake_always_req_seq = state.requested_seq;
            }
            if state.in_flight {
                false
            } else {
                state.in_flight = true;
                true
            }
        };
        if spawn {
            self.spawn_metadata_refresh_step();
        }
    }

    fn spawn_metadata_refresh_step(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.rpc_pool.spawn(move || {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let (started_req_seq, rpc_seq) = {
                let mut state = shared.metadata_state.lock().unwrap();
                if shared.shutting_down.load(Ordering::Acquire) {
                    state.in_flight = false;
                    return;
                }
                state.next_seq = state.next_seq.wrapping_add(1);
                state.latest_refresh_seq = Some(state.next_seq);
                (state.requested_seq, state.next_seq)
            };

            let fetched = shared.client.terminal_metadata(&shared.session_id).ok();

            let (wake_always, wake_viewers, requeue) = {
                let mut state = shared.metadata_state.lock().unwrap();
                let applied = shared.apply_metadata_if_current(&mut state, rpc_seq, fetched);
                let changed = applied.unwrap_or(false);
                let pending_lifecycle_wake = state.wake_always_req_seq > state.woken_always_req_seq;
                let wake_always = changed && pending_lifecycle_wake;
                let wake_viewers = changed && !wake_always;
                if applied.is_some() {
                    let covered = started_req_seq.min(state.wake_always_req_seq);
                    if covered > state.woken_always_req_seq {
                        state.woken_always_req_seq = covered;
                    }
                }
                let requeue = !shared.shutting_down.load(Ordering::Acquire)
                    && state.requested_seq != started_req_seq;
                if !requeue {
                    state.in_flight = false;
                }
                (wake_always, wake_viewers, requeue)
            };

            if wake_always {
                (shared.waker)();
            } else if wake_viewers {
                shared.wake_viewers();
            }

            // Yield back to the FIFO pool queue before running any follow-up refresh
            // so busy mirrors cannot starve `session/spawned` or resync jobs.
            if requeue {
                shared.spawn_metadata_refresh_step();
            }
        });
    }

    pub(super) fn replay_configure_rpc(self: &Arc<Self>) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let spawn = {
            let mut state = self.configure.lock().unwrap();
            if state.local.is_none() {
                return;
            }
            state.daemon_applied = None;
            state.desired_version = state.desired_version.wrapping_add(1);
            if state.in_flight {
                false
            } else {
                state.in_flight = true;
                true
            }
        };
        if spawn {
            self.spawn_configure_worker();
        }
    }

    pub(super) fn spawn_configure_worker(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.rpc_pool.spawn(move || {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let next = {
                let mut state = shared.configure.lock().unwrap();
                if shared.shutting_down.load(Ordering::Acquire) {
                    state.in_flight = false;
                    return;
                }
                match state.local {
                    Some((scrollback, cursor_shape, _))
                        if state.desired_version != state.attempted_version =>
                    {
                        (
                            state.desired_version,
                            scrollback,
                            cursor_shape_wire(cursor_shape),
                        )
                    }
                    _ => {
                        state.in_flight = false;
                        return;
                    }
                }
            };
            let ok = shared
                .client
                .terminal_configure(&shared.session_id, next.1, next.2)
                .is_ok();
            let requeue = {
                let mut state = shared.configure.lock().unwrap();
                state.attempted_version = next.0;
                if ok {
                    state.daemon_applied = Some((next.1, next.2));
                } else {
                    // The daemon may still have applied the timed-out request, so its
                    // current config is now unknown; reverting to the previous config
                    // must still send an RPC.
                    state.daemon_applied = None;
                }
                let requeue = !shared.shutting_down.load(Ordering::Acquire)
                    && state.desired_version != state.attempted_version;
                if !requeue {
                    state.in_flight = false;
                }
                requeue
            };
            if requeue {
                shared.spawn_configure_worker();
            }
        });
    }

    pub(super) fn control(&self) -> TerminalControl {
        self.control.lock().unwrap().clone()
    }

    pub(super) fn apply_controller(self: &Arc<Self>, controller: TerminalController) -> bool {
        let changed = {
            let mut control = self.control.lock().unwrap();
            let changed = control.controller != controller;
            control.apply(controller);
            changed
        };
        if changed && self.control().desktop() {
            self.resize_epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.retry_composition_clear_inner(true);
        changed
    }

    pub(super) fn retry_composition_clear(self: &Arc<Self>) {
        self.retry_composition_clear_inner(false);
    }

    fn retry_composition_clear_inner(self: &Arc<Self>, immediate: bool) {
        if !self.control().desktop() || self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        // Only touches the leaf `composition_clear` mutex (never `composition_rpc`),
        // so `apply_controller` on `MirrorActor` never blocks behind a foreground RPC.
        let spawn = {
            let mut state = self.composition_clear.0.lock().unwrap();
            if !state.pending {
                return;
            }
            if immediate {
                state.retry_immediate = true;
            }
            if state.retry_running {
                if immediate {
                    self.composition_clear.1.notify_one();
                }
                false
            } else {
                state.retry_running = true;
                true
            }
        };
        if !spawn {
            return;
        }
        let weak = Arc::downgrade(self);
        thread::spawn(move || loop {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            {
                let mut state = shared.composition_clear.0.lock().unwrap();
                if !state.retry_immediate && !shared.shutting_down.load(Ordering::Acquire) {
                    let (next, _) = shared
                        .composition_clear
                        .1
                        .wait_timeout(state, Duration::from_millis(100))
                        .unwrap();
                    state = next;
                }
                state.retry_immediate = false;
                if shared.shutting_down.load(Ordering::Acquire)
                    || !state.pending
                    || !shared.control().desktop()
                {
                    state.retry_running = false;
                    return;
                }
            }
            // Serialize with `set_composing` across the RPC so a retried clear can
            // never overtake a newer `Composing { composing: true }` or erase a newer
            // pending clear.
            let _rpc_guard = shared.composition_rpc.lock().unwrap();
            let clear_gen = {
                let mut state = shared.composition_clear.0.lock().unwrap();
                if shared.shutting_down.load(Ordering::Acquire)
                    || !state.pending
                    || !shared.control().desktop()
                {
                    state.retry_running = false;
                    return;
                }
                state.generation
            };
            let ok = shared
                .client
                .terminal_observe_input(
                    &shared.session_id,
                    InputEvent::Composing { composing: false },
                )
                .is_ok();
            let done = {
                let mut state = shared.composition_clear.0.lock().unwrap();
                if ok && state.generation == clear_gen {
                    state.pending = false;
                }
                let done = shared.shutting_down.load(Ordering::Acquire)
                    || !state.pending
                    || !shared.control().desktop();
                if done {
                    state.retry_running = false;
                }
                done
            };
            drop(_rpc_guard);
            if done {
                return;
            }
        });
    }
}

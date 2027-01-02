use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::Mutex;

use runner_core::protocol::terminal::TerminalFrame;

use super::MirrorCommand;

pub(super) const LOCAL_PUSH_MAILBOX_MAX_BYTES: usize = 64 * 1024 * 1024;
pub(super) const PUSH_DRAIN_SLICE: usize = 8;

fn frame_byte_cost(frame: &TerminalFrame) -> usize {
    match frame {
        TerminalFrame::Output { bytes, .. } => bytes.len(),
        TerminalFrame::Graphics { graphics, .. } => graphics.byte_len().saturating_add(64),
        TerminalFrame::RawStaticGraphics { raw, .. } => raw.byte_len().saturating_add(64),
        TerminalFrame::Resized { .. }
        | TerminalFrame::Resync
        | TerminalFrame::GraphicsSync { .. } => 64,
    }
}

#[derive(Default)]
struct PushMailboxState {
    generation: u64,
    frames: VecDeque<TerminalFrame>,
    bytes: usize,
    eof: bool,
    closed: bool,
    wake_pending: bool,
}

/// Bounded non-blocking mailbox for push-delivered stream frames. Enforces
/// per-mirror frame and byte caps without blocking the transport producer,
/// collapsing overflow to a single `TerminalFrame::Resync` and coalescing
/// actor wakeups so UI commands and `Shutdown` never queue behind a PTY flood.
pub(super) struct PushMailbox {
    max_frames: usize,
    max_bytes: usize,
    state: Mutex<PushMailboxState>,
}

impl PushMailbox {
    pub(super) fn new(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            max_frames,
            max_bytes,
            state: Mutex::default(),
        }
    }

    pub(super) fn reset(&self, generation: u64) {
        let mut state = self.state.lock().unwrap();
        state.generation = generation;
        state.frames.clear();
        state.bytes = 0;
        state.eof = false;
        state.closed = false;
    }

    pub(super) fn push(
        &self,
        generation: u64,
        event: Option<TerminalFrame>,
        wake_tx: &Sender<MirrorCommand>,
    ) -> bool {
        let (keep, should_wake) = {
            let mut state = self.state.lock().unwrap();
            if generation != state.generation || state.closed {
                return false;
            }
            let keep = match event {
                None => {
                    state.eof = true;
                    state.closed = true;
                    false
                }
                Some(frame) => {
                    let size = frame_byte_cost(&frame);
                    let overflow = matches!(frame, TerminalFrame::Resync)
                        || state.frames.len() >= self.max_frames
                        || state.bytes.saturating_add(size) > self.max_bytes;
                    if overflow {
                        state.frames.clear();
                        state.bytes = 0;
                        state.frames.push_back(TerminalFrame::Resync);
                        state.closed = true;
                        false
                    } else {
                        #[cfg(all(unix, feature = "test-support"))]
                        runner_core::protocol::terminal::graphics_bench::mark(
                            "mailbox",
                            state.frames.len() as u64 + 1,
                        );
                        state.bytes += size;
                        state.frames.push_back(frame);
                        true
                    }
                }
            };
            let should_wake = !std::mem::replace(&mut state.wake_pending, true);
            (keep, should_wake)
        };
        if should_wake && wake_tx.send(MirrorCommand::WakeStream).is_err() {
            return false;
        }
        keep
    }

    pub(super) fn pop(&self, current_generation: u64) -> Option<Option<TerminalFrame>> {
        let mut state = self.state.lock().unwrap();
        if state.generation != current_generation {
            state.wake_pending = false;
            return None;
        }
        if let Some(frame) = state.frames.pop_front() {
            state.bytes = state.bytes.saturating_sub(frame_byte_cost(&frame));
            return Some(Some(frame));
        }
        if state.eof {
            state.eof = false;
            state.wake_pending = false;
            return Some(None);
        }
        state.wake_pending = false;
        None
    }
}

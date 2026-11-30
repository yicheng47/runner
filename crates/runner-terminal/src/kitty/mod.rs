//! Kitty graphics protocol relay, framing scanner, and pixel handoff transport.
//!
//! `libghostty-vt` executes all Kitty graphics commands, storage, eviction,
//! placements, animation state, replies, and snapshots. This module implements
//! Runner's daemon-to-mirror relay layer on top of `vt::Terminal`.

pub mod relay;
pub mod scanner;
pub mod transport;

pub use relay::{split_relayed_frames, split_relayed_frames_default, KittyRelay};
pub use scanner::{strip_graphics_commands, ScanItem, ScanOutput, Scanner, MAX_COMMAND_BYTES};
pub use transport::{PixelTransportMode, RelayStore};

/// Per-screen Kitty graphics storage limit in `runnerd` (Ghostty's default: 320 MB).
pub const KITTY_PER_SCREEN_LIMIT: u64 = 320_000_000;

/// Per-screen Kitty graphics storage limit in local mirrors (2x `runnerd` so
/// mirrors never evict on their own ahead of `runnerd`'s explicit deletes).
pub const MIRROR_KITTY_PER_SCREEN_LIMIT: u64 = 2 * KITTY_PER_SCREEN_LIMIT;

/// Maximum byte size of a single relayed `TerminalFrame::Output` frame (1 MiB).
pub const MAX_RELAY_FRAME_BYTES: usize = 1024 * 1024;

/// Session cell size in device pixels (`0` means unknown).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct CellSize {
    pub width: u16,
    pub height: u16,
}

impl CellSize {
    pub const ZERO: Self = Self {
        width: 0,
        height: 0,
    };

    pub const fn new(width: u16, height: u16) -> Self {
        Self { width, height }
    }

    pub fn normalized(width: u16, height: u16) -> Self {
        match runner_core::protocol::terminal::normalize_cell_size(width, height) {
            Some((width, height)) => Self { width, height },
            None => Self::ZERO,
        }
    }

    pub fn from_px((width, height): (u32, u32)) -> Self {
        Self::normalized(
            u16::try_from(width).unwrap_or(u16::MAX),
            u16::try_from(height).unwrap_or(u16::MAX),
        )
    }

    pub const fn is_known(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

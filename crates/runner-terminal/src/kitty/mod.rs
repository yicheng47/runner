//! Streaming Kitty command boundaries and local graphics routing.

pub mod remote;
mod routing;
pub mod scanner;
#[cfg(all(unix, any(test, feature = "test-support")))]
pub mod transport;

pub(crate) use remote::{encode_safe_static_kitty, RemoteGraphicsExtractor};
pub use remote::{valid_delete_selector, validate_and_encode_static_graphics, validate_remote_png};
pub(crate) use routing::GraphicsRouting;
pub use routing::{GraphicsBatch, RemoteBatchItem};
pub use scanner::{strip_graphics_commands, ScanItem, ScanOutput, Scanner, MAX_COMMAND_BYTES};

/// Ghostty's default storage limit per screen on the owning mirror.
pub const KITTY_PER_SCREEN_LIMIT: u64 = 320_000_000;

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

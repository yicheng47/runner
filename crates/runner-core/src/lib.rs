// Runner shared core — types and event-log primitives used by both the GPUI
// app binary and the `runner` CLI.

pub mod addressing;
pub mod app_paths;
pub mod attachments;
pub mod cli_install;
pub mod command_install;
pub mod companion;
pub mod daemon_process;
pub mod error;
pub mod event_log;
pub mod local_host;
pub mod logging;
pub mod mission_roster;
pub mod model;
pub mod runtime;
pub mod slot_handle;
pub mod template;
pub mod wsl_paths;
pub use runtime::Runtime;

/// Cap on a role's `system_prompt` byte length (16 KiB). Shared by role
/// persistence in `runner-daemon` and template validation in `runner-core`.
pub const MAX_SYSTEM_PROMPT_BYTES: usize = 16 * 1024;

pub use error::{Error, Result};
pub use event_log::{EventLog, EVENTS_FILENAME};
pub use model::{
    Event, EventDraft, EventKind, Recipients, SignalKind, SignalType, Timestamp, Ulid,
};

pub const RUNNER_SKILL_ROOTS: &[&str] = &[
    ".claude/skills",
    ".agents/skills",
    ".trae/skills",
    ".gemini/antigravity-cli/skills",
];
pub const RUNNER_SKILL_MARKER: &str = ".runner-managed";

pub const fn runner_skill_name(debug: bool) -> &'static str {
    if debug {
        "runner-dev"
    } else {
        "runner"
    }
}

pub mod protocol;

pub mod version;

pub mod remote;

pub mod pane_layout;

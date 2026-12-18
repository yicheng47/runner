use super::*;
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRow {
    #[serde(flatten)]
    pub session: Session,
    pub live_title: Option<String>,
    /// Mission slot handle — denormalized so the
    /// frontend can render `@coder`-style labels without a second lookup.
    pub handle: String,
    /// Handle of the underlying reusable role.
    #[serde(default)]
    pub role_handle: String,
    /// Effective runtime kind for this session (`"claude-code"`,
    /// `"codex"`, `"shell"`, …): `sessions.agent_runtime` when the row
    /// recorded one (runtime-override spawns), else the role row's
    /// `runtime`. Denormalized onto SessionRow so the frontend's
    /// terminal pane can gate per-runtime UX decisions
    /// (clear-on-resize for full-screen TUIs, etc.) without a second
    /// role lookup. See docs/impls/archive/0011 §"Per-runtime clear-on-resize".
    pub runtime: String,
    /// Effective model from the session's launch definition, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<String>,
    /// Effective reasoning effort from the session's launch definition, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_effort: Option<String>,
    /// Legacy compatibility field; always false.
    pub lead: bool,
    /// Native agent conversation key captured from the spawned agent.
    /// NULL means capture is pending, unavailable, or intentionally
    /// failed closed.
    pub agent_session_key: Option<String>,
    /// Execution target pinned at creation (`Native` or `Wsl2 { distro, user }`).
    #[serde(default, skip_serializing_if = "ExecutionTarget::is_native")]
    pub execution_target: ExecutionTarget,
}

/// One row per direct-chat *session* in the sidebar SESSION tray. Each
/// role can host multiple parallel chats — see
/// docs/impls/archive/0003-direct-chats.md — so the tray is flat (not collapsed per
/// role). Stopped/crashed rows stay listed because they can be
/// resumed via `session_resume`, which preserves the row's id and
/// `agent_session_key`.
///
/// Click behavior on the frontend:
///   - `status = "running"` → attach to the live PTY.
///   - `status = "stopped" | "crashed"` → call `session_resume` (the
///     respawn happens server-side; the row stays the same), then
///     attach.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectSessionEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<super::ClaudeSessionAccount>,
    pub session_id: String,
    pub project_id: Option<String>,
    pub role_id: Option<String>,
    pub handle: Option<String>,
    pub agent_runtime: String,
    pub agent_command: String,
    /// Effective model on resume, with blank values normalized to None.
    /// Filled by `session_get`; recent and archived lists return None.
    pub agent_model: Option<String>,
    /// Effective effort on resume, with blank values normalized to None.
    /// Filled by `session_get`; recent and archived lists return None.
    pub agent_effort: Option<String>,
    pub display_name: String,
    pub status: SessionStatus,
    /// User-authored label. NULL → frontend derives a default from
    /// handle + start time. Set via `session_rename`.
    pub title: Option<String>,
    pub live_title: Option<String>,
    /// Per-chat cwd override stored on the row at spawn. NULL means
    /// the chat falls back to the role's `working_dir` on
    /// resume/spawn. Surfaced for the chat header's meta line.
    pub cwd: Option<String>,
    pub started_at: Option<Timestamp>,
    pub stopped_at: Option<Timestamp>,
    /// `true` iff `agent_session_key IS NOT NULL`. Lets the UI
    /// distinguish "stopped but resumable" from "stopped and
    /// forgotten" without shipping the raw key down.
    pub resumable: bool,
    pub native_fork: bool,
    pub forkable: bool,
    /// Native agent conversation key for the active direct chat.
    /// `session_list_recent_direct` intentionally returns NULL here;
    /// `session_get` is the full-detail path RoleChat uses for the
    /// visible row.
    pub agent_session_key: Option<String>,
    /// `true` iff `pinned_at IS NOT NULL`. Pinned rows render with a
    /// pin glyph and sort to the top of the tray.
    pub pinned: bool,
    /// When set, the session has been archived: hidden from the SESSION
    /// tray and `session_list_recent_direct`. Returned here so
    /// `session_get` (unfiltered) can tell the chat page to render
    /// read-only when the user navigates to an archived session by
    /// direct URL. `listRecentDirect` filters these out at SQL, so
    /// rows from that surface always carry `archived_at: None`.
    pub archived_at: Option<Timestamp>,
    /// Execution target pinned at creation (`Native` or `Wsl2 { distro, user }`).
    #[serde(default, skip_serializing_if = "ExecutionTarget::is_native")]
    pub execution_target: ExecutionTarget,
}

impl DirectSessionEntry {
    pub fn preferred_title(&self, live: Option<&str>) -> Option<String> {
        super::session_title::preferred_title(
            self.title.as_deref(),
            live,
            self.live_title.as_deref(),
            &self.agent_runtime,
            self.cwd.as_deref(),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartDirectSessionOutput {
    #[serde(flatten)]
    pub session: SpawnedSession,
    pub project_id: Option<String>,
    pub cwd: Option<String>,
}
/// Row returned to the frontend after a spawn. Subset of the DB `sessions`
/// row with the role handle denormalized so the debug page can render
/// `@coder`-style labels without a separate lookup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnedSession {
    pub id: String,
    pub mission_id: Option<String>,
    pub role_id: Option<String>,
    pub handle: String,
    pub pid: Option<u32>,
}
/// Busy/idle of one session. The forwarder infers it from PTY-byte
/// activity (issue #124), hook adapters may report it, the router projects
/// it per handle, and the UI reads the same projection. Serialized lowercase
/// in `session/status` events and in `session_status` rows on the mission log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionActivityState {
    Busy,
    Idle,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoResumeReport {
    pub resumed: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct StartDirectSessionArgs {
    /// Optional role ID. Omit it for a role-free runtime chat.
    #[serde(default)]
    pub role_id: Option<String>,
    /// Optional runtime registry name. With a role, this overrides the
    /// role's runtime; without a role, it starts a role-free chat.
    #[serde(default)]
    pub runtime: Option<super::model::Runtime>,
    /// Optional model for the selected role or runtime.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional reasoning effort for the selected role or runtime.
    #[serde(default)]
    pub effort: Option<String>,
    /// Optional per-chat Codex Speed. Omit or null to inherit.
    #[serde(default)]
    pub speed: Option<super::model::CodexSpeed>,
    /// Optional project membership. Its cwd is used when cwd is omitted.
    #[serde(default)]
    pub project_id: Option<String>,
    /// Optional working-directory override.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional git worktree to create (or reuse) before starting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<super::worktree::WorktreeSpec>,
    /// Optional project scope for membership and cwd inference.
    #[serde(default)]
    pub scope: Option<super::project::ProjectScope>,
    /// Optional initial terminal width in columns.
    #[serde(default)]
    pub cols: Option<u16>,
    /// Optional initial terminal height in rows.
    #[serde(default)]
    pub rows: Option<u16>,
    /// Optional first user turn sent once the direct chat starts.
    #[serde(default)]
    pub initial_prompt: Option<String>,
    /// Optional explicit execution target override (`--target native|wsl`).
    /// When omitted, inherits the runtime's configured preference in Settings → Agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_target: Option<TargetOverride>,
}

/// Maximum formatted byte length returned by `runner session capture`.
pub const CAPTURE_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionCaller {
    Operator {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    Mission {
        mission_id: String,
        handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionKind {
    Chat,
    Shell,
    Member,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListFilter {
    #[serde(default)]
    pub live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionEntry {
    pub session_id: String,
    pub status: SessionStatus,
    pub kind: SessionKind,
    pub title: Option<String>,
    pub runtime: String,
    pub project_id: Option<String>,
    pub tab_id: Option<String>,
    pub pane_id: Option<String>,
    pub mission_id: Option<String>,
    pub handle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTarget {
    pub session_id: String,
    pub started_at: Timestamp,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionCaptureFormat {
    #[default]
    Plain,
    Vt,
    Html,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionCaptureScreen {
    Primary,
    Alternate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCaptureArgs {
    pub caller: SessionCaller,
    pub session_id: String,
    pub started_at: Timestamp,
    #[serde(default)]
    pub history: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<usize>,
    #[serde(default)]
    pub format: SessionCaptureFormat,
    #[serde(default)]
    pub trim: bool,
    #[serde(default)]
    pub unwrap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCaptureOutput {
    pub session_id: String,
    pub screen: SessionCaptureScreen,
    pub cols: u16,
    pub rows: u16,
    pub history_rows: usize,
    pub format: SessionCaptureFormat,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message", rename_all = "snake_case")]
pub enum SessionOpError {
    Usage(String),
    Refused(String),
}

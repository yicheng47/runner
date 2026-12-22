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
    /// Set when `launch_definition_json` uses a newer schema version that this
    /// build cannot decode; the slot is shown read-only and cannot be resumed
    /// or restarted until Runner is upgraded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_launch_definition_version: Option<u32>,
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

impl DaemonClient {
    pub fn start_chat(
        &self,
        args: StartDirectSessionArgs,
    ) -> Result<StartDirectSessionOutput, ClientError> {
        // An older daemon would silently ignore `execution_target` on the legacy request.
        if args.execution_target.is_none() {
            self.session_start_chat(args)
        } else {
            self.session_start_chat_with_target(args)
        }
    }
}

/// Maximum formatted byte length returned by `runner session capture`.
pub const CAPTURE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Maximum input byte length accepted by `runner session send` before encoding.
pub const INPUT_MAX_BYTES: usize = 1024 * 1024;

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
    pub kind: Option<SessionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionEntry {
    pub session_id: String,
    pub status: SessionStatus,
    #[serde(default)]
    pub activity: Option<super::status::Activity>,
    pub kind: SessionKind,
    pub title: Option<String>,
    pub runtime: String,
    #[serde(default)]
    pub role_handle: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub project_id: Option<String>,
    pub tab_id: Option<String>,
    pub pane_id: Option<String>,
    pub mission_id: Option<String>,
    pub handle: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ScopedSessionStartTarget {
    Role {
        role_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<super::model::CodexSpeed>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_target: Option<TargetOverride>,
    },
    Runtime {
        runtime: super::model::Runtime,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<super::model::CodexSpeed>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_target: Option<TargetOverride>,
    },
    Shell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionStartArgs {
    pub caller: SessionCaller,
    pub target: ScopedSessionStartTarget,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<super::worktree::WorktreeSpec>,
    #[serde(default)]
    pub scope: Option<super::project::ProjectScope>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionStartOutput {
    pub session_id: String,
    pub kind: SessionKind,
    pub tab_id: Option<String>,
    pub pane_id: Option<String>,
    pub runtime: String,
    pub role_id: Option<String>,
    pub handle: String,
    pub project_id: Option<String>,
    pub cwd: Option<String>,
    pub execution_target: ExecutionTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionShow {
    pub session_id: String,
    pub kind: SessionKind,
    pub title: Option<String>,
    pub live_title: Option<String>,
    pub runtime: String,
    pub command: Option<String>,
    pub role_handle: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<super::model::CodexSpeed>,
    pub execution_target: ExecutionTarget,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub mission_id: Option<String>,
    pub handle: Option<String>,
    pub tab_id: Option<String>,
    pub pane_id: Option<String>,
    pub pinned: bool,
    pub archived_at: Option<Timestamp>,
    pub resumable: bool,
    pub forkable: bool,
    pub agent_session_key: Option<String>,
    pub cwd: Option<String>,
    pub status: SessionStatus,
    pub lifecycle: super::status::Lifecycle,
    pub activity: Option<super::status::Activity>,
    pub agent_status: super::status::AgentStatus,
    pub live_cwd: Option<String>,
    pub has_foreground_process: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionIdOutput {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionArchiveOutput {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_mission_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionRenameOutput {
    pub session_id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionPinOutput {
    pub session_id: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedSessionForkOutput {
    pub session_id: String,
    pub tab_id: Option<String>,
    pub pane_id: Option<String>,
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
    Unknown(String),
}

#[derive(Clone, PartialEq, Eq)]
pub struct SessionRawBytes(pub Vec<u8>);

impl std::fmt::Debug for SessionRawBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SessionRawBytes({} bytes)", self.0.len())
    }
}

impl Serialize for SessionRawBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use base64::Engine as _;
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for SessionRawBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use base64::Engine as _;
        let encoded = String::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD
            .decode(encoded.as_bytes())
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum SessionSendPayload {
    Text(String),
    Raw(SessionRawBytes),
}

impl std::fmt::Debug for SessionSendPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(text) => write!(f, "SessionSendPayload::Text({} bytes)", text.len()),
            Self::Raw(bytes) => write!(f, "SessionSendPayload::Raw({} bytes)", bytes.0.len()),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSendArgs {
    pub caller: SessionCaller,
    pub session_id: String,
    pub started_at: Timestamp,
    pub payload: SessionSendPayload,
}

impl std::fmt::Debug for SessionSendArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionSendArgs")
            .field("caller", &self.caller)
            .field("session_id", &self.session_id)
            .field("started_at", &self.started_at)
            .field("payload", &self.payload)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSendKeyArgs {
    pub caller: SessionCaller,
    pub session_id: String,
    pub started_at: Timestamp,
    pub key: String,
}

impl std::fmt::Debug for SessionSendKeyArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionSendKeyArgs")
            .field("caller", &self.caller)
            .field("session_id", &self.session_id)
            .field("started_at", &self.started_at)
            .field("key", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionWriteOutcome {
    Written,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWriteOutput {
    pub session_id: String,
    pub outcome: SessionWriteOutcome,
    pub bytes_written: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedKey {
    pub key: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl ParsedKey {
    /// Keys allowed while a managed agent is actively working: exact Ctrl+C or Escape.
    pub fn is_working_agent_allowed(&self) -> bool {
        (self.ctrl && !self.alt && !self.shift && self.key == "c")
            || (!self.ctrl && !self.alt && !self.shift && self.key == "escape")
    }

    /// The shifted ASCII letter text for Shift-only letter chords (e.g. `Shift+A` -> `"A"`),
    /// matching GPUI's `key_char` passed to `encode_key` and `classify_key`.
    pub fn key_char(&self) -> Option<String> {
        if self.shift
            && !self.ctrl
            && !self.alt
            && self.key.len() == 1
            && self.key.as_bytes()[0].is_ascii_alphabetic()
        {
            Some(self.key.to_ascii_uppercase())
        } else {
            None
        }
    }
}

pub fn validate_text_input(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("input must not be empty".into());
    }
    if text.len() > INPUT_MAX_BYTES {
        return Err(format!(
            "input exceeds the {} MiB limit",
            INPUT_MAX_BYTES / (1024 * 1024)
        ));
    }
    if text
        .as_bytes()
        .iter()
        .any(|&b| b == 0x7F || (b < 0x20 && !matches!(b, b'\t' | b'\r' | b'\n')))
    {
        return Err(
            "text input contains disallowed control characters; use send-key or --raw --stdin"
                .into(),
        );
    }
    Ok(())
}

pub fn validate_raw_input(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("input must not be empty".into());
    }
    if bytes.len() > INPUT_MAX_BYTES {
        return Err(format!(
            "input exceeds the {} MiB limit",
            INPUT_MAX_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

pub fn text_has_control_whitespace(text: &str) -> bool {
    text.as_bytes()
        .iter()
        .any(|&b| matches!(b, b'\t' | b'\r' | b'\n'))
}

/// Upper bound on any valid key chord (longest valid is `Shift+Ctrl+Alt+PageDown`, 23 bytes).
const MAX_KEY_CHORD_LEN: usize = 64;

pub fn parse_key_chord(input: &str) -> Result<ParsedKey, String> {
    if input.is_empty()
        || input.len() > MAX_KEY_CHORD_LEN
        || input
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, ',' | ';'))
    {
        return Err("invalid key chord; pass one key such as Enter, Shift+Enter, or Ctrl+C".into());
    }
    let mut parts = [""; 4];
    let mut count = 0usize;
    for part in input.split('+') {
        if part.is_empty() || count >= parts.len() {
            return Err(
                "invalid key chord; pass one key such as Enter, Shift+Enter, or Ctrl+C".into(),
            );
        }
        parts[count] = part;
        count += 1;
    }
    let raw_key = parts[count - 1];
    let modifiers = &parts[..count - 1];
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    for modifier in modifiers {
        if !modifier.is_ascii() {
            return Err(
                "invalid key modifier; supported modifiers are Ctrl, Alt, and Shift".into(),
            );
        }
        match modifier.to_ascii_lowercase().as_str() {
            "ctrl" => {
                if ctrl {
                    return Err("repeated modifier in key chord".into());
                }
                ctrl = true;
            }
            "alt" => {
                if alt {
                    return Err("repeated modifier in key chord".into());
                }
                alt = true;
            }
            "shift" => {
                if shift {
                    return Err("repeated modifier in key chord".into());
                }
                shift = true;
            }
            _ => {
                return Err(
                    "invalid key modifier; supported modifiers are Ctrl, Alt, and Shift".into(),
                );
            }
        }
    }
    if !raw_key.is_ascii() {
        return Err("unsupported key name; use session send for text input".into());
    }
    let key = raw_key.to_ascii_lowercase();
    let named = matches!(
        key.as_str(),
        "enter"
            | "escape"
            | "tab"
            | "backspace"
            | "delete"
            | "insert"
            | "up"
            | "down"
            | "left"
            | "right"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
    );
    if !named {
        let is_ascii_letter = key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic();
        if !is_ascii_letter {
            return Err("unsupported key name; use --help to see supported keys".into());
        }
        if !ctrl && !alt && !shift {
            return Err(
                "unmodified letters are not supported by send-key; use session send".into(),
            );
        }
    }
    if ctrl && matches!(key.as_str(), "tab" | "backspace" | "escape") {
        return Err("unsupported key combination".into());
    }
    Ok(ParsedKey {
        key,
        ctrl,
        alt,
        shift,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_text_input_enforces_bounds_and_controls() {
        assert!(validate_text_input("").is_err());
        assert!(validate_text_input(&"a".repeat(INPUT_MAX_BYTES)).is_ok());
        assert!(validate_text_input(&"a".repeat(INPUT_MAX_BYTES + 1)).is_err());
        assert!(validate_text_input("hello\tworld\r\n你好 🚀").is_ok());

        for bad in ["\0", "\x1b", "\x01", "\x07", "\x1f", "\x7f", "ok\x1b[31m"] {
            let err = validate_text_input(bad).unwrap_err();
            assert!(!err.contains(bad), "error must not echo input: {err}");
        }
        assert!(text_has_control_whitespace("a\nb"));
        assert!(text_has_control_whitespace("a\r"));
        assert!(text_has_control_whitespace("a\tb"));
        assert!(!text_has_control_whitespace("plain text 你好"));
    }

    #[test]
    fn validate_raw_input_allows_arbitrary_bytes_within_limit() {
        assert!(validate_raw_input(b"").is_err());
        assert!(validate_raw_input(&[0x00, 0x1b, 0xff, 0x80, 0x7f, b'\r', b'\n']).is_ok());
        assert!(validate_raw_input(&vec![0xaa; INPUT_MAX_BYTES]).is_ok());
        assert!(validate_raw_input(&vec![0xaa; INPUT_MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn parse_key_chord_accepts_supported_keys_and_modifiers() {
        assert_eq!(
            parse_key_chord("Enter").unwrap(),
            ParsedKey {
                key: "enter".into(),
                ctrl: false,
                alt: false,
                shift: false,
            }
        );
        assert_eq!(
            parse_key_chord("shift+ctrl+c").unwrap(),
            ParsedKey {
                key: "c".into(),
                ctrl: true,
                alt: false,
                shift: true,
            }
        );
        assert_eq!(
            parse_key_chord("ALT+Shift+PageUp").unwrap(),
            ParsedKey {
                key: "pageup".into(),
                ctrl: false,
                alt: true,
                shift: true,
            }
        );
        assert_eq!(
            parse_key_chord("Ctrl+Alt+F12").unwrap(),
            ParsedKey {
                key: "f12".into(),
                ctrl: true,
                alt: true,
                shift: false,
            }
        );
        assert!(parse_key_chord("Ctrl+C")
            .unwrap()
            .is_working_agent_allowed());
        assert!(parse_key_chord("Escape")
            .unwrap()
            .is_working_agent_allowed());
        assert!(!parse_key_chord("Ctrl+Shift+C")
            .unwrap()
            .is_working_agent_allowed());
        assert!(!parse_key_chord("Alt+Escape")
            .unwrap()
            .is_working_agent_allowed());
        assert!(!parse_key_chord("Ctrl+Enter")
            .unwrap()
            .is_working_agent_allowed());
        assert!(!parse_key_chord("Enter").unwrap().is_working_agent_allowed());
    }

    #[test]
    fn parse_key_chord_rejects_invalid_and_unsupported_inputs_without_echoing() {
        for bad in [
            "",
            " ",
            "Enter Up",
            "Enter,Up",
            "Enter;Up",
            "Ctrl+",
            "+Enter",
            "Ctrl++C",
            "Ctrl+Ctrl+C",
            "Shift+Shift+Enter",
            "Meta+C",
            "Cmd+C",
            "UnknownKey",
            "F13",
            "a",
            "Z",
            "Ctrl+Tab",
            "Ctrl+Backspace",
            "Ctrl+Escape",
            "Ctrl+Alt+Tab",
            "Enter+Up",
            "Ctrl+1",
            "Ctrl+你",
            "Ctrl+Alt+Shift+Extra+A",
        ] {
            let err = parse_key_chord(bad).unwrap_err();
            if bad.contains("Unknown")
                || bad.contains("Meta")
                || bad.contains("Cmd")
                || bad.contains("F13")
                || bad.contains('你')
            {
                assert!(
                    !err.contains(bad),
                    "error for {bad:?} must not echo raw input: {err}"
                );
            }
        }
        // Shift-only ASCII letters are valid modified letters and expose key_char.
        let shift_a = parse_key_chord("Shift+A").unwrap();
        assert_eq!(shift_a.key, "a");
        assert!(shift_a.shift && !shift_a.ctrl && !shift_a.alt);
        assert_eq!(shift_a.key_char().as_deref(), Some("A"));
        assert!(!shift_a.is_working_agent_allowed());

        let ctrl_shift_a = parse_key_chord("Ctrl+Shift+A").unwrap();
        assert_eq!(ctrl_shift_a.key_char(), None);

        // Near-frame-limit '+' spam is rejected upfront without allocating slices.
        let huge = "+".repeat(1024 * 1024);
        assert!(parse_key_chord(&huge).is_err());
    }

    #[test]
    fn debug_impls_redact_input_payloads_and_keys() {
        let send = SessionSendArgs {
            caller: SessionCaller::Operator { session_id: None },
            session_id: "s1".into(),
            started_at: chrono::Utc::now(),
            payload: SessionSendPayload::Text("super-secret-token".into()),
        };
        let send_dbg = format!("{send:?}");
        assert!(!send_dbg.contains("super-secret-token"), "{send_dbg}");

        let raw = SessionSendArgs {
            caller: SessionCaller::Operator { session_id: None },
            session_id: "s1".into(),
            started_at: chrono::Utc::now(),
            payload: SessionSendPayload::Raw(SessionRawBytes(b"raw-secret".to_vec())),
        };
        let raw_dbg = format!("{raw:?}");
        assert!(!raw_dbg.contains("raw-secret"), "{raw_dbg}");

        let key = SessionSendKeyArgs {
            caller: SessionCaller::Operator { session_id: None },
            session_id: "s1".into(),
            started_at: chrono::Utc::now(),
            key: "Ctrl+SecretKey".into(),
        };
        let key_dbg = format!("{key:?}");
        assert!(!key_dbg.contains("SecretKey"), "{key_dbg}");
    }

    #[test]
    fn raw_bytes_roundtrip_via_base64_preserving_arbitrary_bytes() {
        let original = SessionRawBytes(vec![0x00, 0x1b, 0xff, 0x80, 0x7f, b'\r', b'\n']);
        let json = serde_json::to_string(&original).unwrap();
        let decoded: SessionRawBytes = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, original);
    }
}

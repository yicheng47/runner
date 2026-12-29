use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};

#[derive(Parser, Debug)]
#[command(
    name = "runner",
    bin_name = "runner",
    about = "Operate Runner missions, crews, roles, projects, and chats.",
    version,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Print the tool result as exact JSON.
    #[arg(long, global = true, conflicts_with = "quiet")]
    pub(super) json: bool,
    /// Print only result IDs.
    #[arg(short = 'q', global = true, conflicts_with = "json")]
    pub(super) quiet: bool,
    /// Target a paired remote node (or `local`) by name, fingerprint, or unique hex prefix.
    #[arg(long, global = true, value_name = "NODE")]
    pub(super) node: Option<String>,
    #[command(subcommand)]
    pub(super) command: Command,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub(super) enum TargetArg {
    /// Run natively on the host OS.
    Native,
    /// Run inside the default WSL2 distribution (Windows only).
    Wsl,
}

impl TargetArg {
    pub(super) fn protocol_value(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Wsl => "wsl2",
        }
    }
}

#[derive(Subcommand, Debug)]
pub(super) enum Command {
    /// Connect this computer to your remote access account.
    Remote {
        #[command(subcommand)]
        command: crate::remote::RemoteCommand,
    },
    #[command(hide = true)]
    Hook {
        #[command(subcommand)]
        command: runner_cli::hook::Command,
    },
    /// Inspect or stop the local daemon.
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Check whether Runner is running.
    Status,
    /// List accessible nodes or inspect a node's projects, crews, roles, and runtimes.
    #[command(visible_alias = "nodes")]
    Node {
        #[command(subcommand)]
        command: Option<NodeCommand>,
    },
    /// Manage projects.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Manage git worktrees.
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Manage reusable agent roles.
    Role {
        #[command(subcommand)]
        command: RoleCommand,
    },
    /// Manage crews and their slots.
    Crew {
        #[command(subcommand)]
        command: CrewCommand,
    },
    /// Manage crew missions.
    Mission {
        #[command(subcommand)]
        command: MissionCommand,
    },
    /// Start, inspect, and manage sessions.
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Post to or read a mission log.
    Msg {
        #[command(subcommand)]
        command: MsgCommand,
    },
    /// Ask the person at the app.
    Ask(AskArgs),
    /// Call any registered socket tool.
    Call {
        tool: String,
        arguments: Option<String>,
    },
    /// Print the command reference.
    Help { topic: Option<String> },
}

#[derive(Subcommand, Debug)]
pub(super) enum DaemonCommand {
    Status,
    Stop,
}

#[derive(Subcommand, Debug)]
pub(super) enum NodeCommand {
    /// List the current computer and paired remote computers.
    List,
    /// Show one node and its projects, crews, roles, and runtimes.
    Show {
        /// Node name, fingerprint, unique hex prefix, or `local`.
        #[arg(value_name = "NODE")]
        target: String,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum ProjectCommand {
    /// List projects.
    List,
    /// Show one project by ID or exact name.
    Show { project: String },
    /// Create a project.
    Create {
        name: String,
        /// Optional default directory for the project.
        #[arg(long)]
        path: Option<PathBuf>,
    },
    /// Update a project's name or default directory.
    Update {
        project: String,
        /// New project name.
        #[arg(long)]
        name: Option<String>,
        /// Set or change the project's default directory.
        #[arg(long, conflicts_with = "clear_path")]
        path: Option<PathBuf>,
        /// Remove the project's default directory.
        #[arg(long, conflicts_with = "path")]
        clear_path: bool,
    },
    /// Rename a project.
    Rename { project: String, name: String },
    /// Delete a project, archiving its members or moving them to Recents.
    Delete {
        project: String,
        /// Move member tabs and missions to Recents without stopping them.
        #[arg(long, conflicts_with = "force")]
        keep_members: bool,
        /// Allow deletion when the project has running members.
        #[arg(long, conflicts_with = "keep_members")]
        force: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum WorktreeCommand {
    /// Create or reuse a linked git worktree under .worktrees/.
    Create {
        /// Branch name for the worktree.
        branch: String,
        /// Project ID or exact name whose directory holds the repository.
        #[arg(long, conflicts_with = "cwd")]
        project: Option<String>,
        /// Directory inside the repository; defaults to the current directory.
        #[arg(long, conflicts_with = "project")]
        cwd: Option<PathBuf>,
        /// Base ref for a new branch; defaults to origin/HEAD or the main checkout's HEAD.
        #[arg(long)]
        base: Option<String>,
    },
    /// List worktrees in the repository.
    List {
        /// Project ID or exact name whose repository to inspect.
        #[arg(long, conflicts_with = "cwd")]
        project: Option<String>,
        /// Directory inside the repository; defaults to the current directory.
        #[arg(long, conflicts_with = "project")]
        cwd: Option<PathBuf>,
    },
    /// Remove a linked git worktree under .worktrees/.
    Remove {
        /// Branch name or path of the worktree to remove.
        target: String,
        /// Project ID or exact name whose repository holds the worktree.
        #[arg(long, conflicts_with = "cwd")]
        project: Option<String>,
        /// Directory inside the repository; defaults to the current directory.
        #[arg(long, conflicts_with = "project")]
        cwd: Option<PathBuf>,
    },
}

#[derive(Args, Debug, Default)]
pub(super) struct RoleFields {
    /// Display name.
    #[arg(long)]
    pub(super) name: Option<String>,
    /// Agent runtime registry name.
    #[arg(long)]
    pub(super) runtime: Option<String>,
    /// Model override; pass an empty value to clear it.
    #[arg(long)]
    pub(super) model: Option<String>,
    /// Reasoning effort; pass an empty value to clear it.
    #[arg(long)]
    pub(super) effort: Option<String>,
    /// Codex Speed: inherit, standard, or fast.
    #[arg(long)]
    pub(super) speed: Option<SpeedArg>,
    /// Permission mode: default, accept_edits, auto, or bypass.
    #[arg(long)]
    pub(super) permission: Option<String>,
    /// Inline system prompt; pass an empty value to clear it.
    #[arg(long, conflicts_with = "prompt_file")]
    pub(super) prompt: Option<String>,
    /// Read the system prompt from a file, or - for stdin.
    #[arg(long, conflicts_with = "prompt")]
    pub(super) prompt_file: Option<PathBuf>,
    /// Set one KEY=VALUE environment entry; repeat as needed.
    #[arg(long = "env")]
    pub(super) env: Vec<String>,
    /// Working directory; pass an empty value to clear it.
    #[arg(long)]
    pub(super) cwd: Option<String>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(super) enum SpeedArg {
    Inherit,
    Standard,
    Fast,
}

impl SpeedArg {
    pub(super) fn value(self) -> Value {
        match self {
            Self::Inherit => Value::Null,
            Self::Standard => json!("standard"),
            Self::Fast => json!("fast"),
        }
    }
}

#[derive(Subcommand, Debug)]
pub(super) enum RoleCommand {
    /// List reusable roles.
    List,
    /// Show a role by handle.
    Show { handle: String },
    /// Create a role.
    Create {
        handle: String,
        #[command(flatten)]
        fields: RoleFields,
    },
    /// Update a role.
    Update {
        handle: String,
        #[command(flatten)]
        fields: RoleFields,
    },
    /// Delete a role.
    Delete { handle: String },
    /// Export a role to a `.role.toml` template.
    Export {
        role: String,
        /// Write the template atomically to this file instead of stdout.
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
    },
    /// Import a standalone `.role.toml` template offline.
    Import {
        /// Path to a local `.role.toml` file, or `-` for stdin.
        file: PathBuf,
        /// Override the imported role handle.
        #[arg(long)]
        handle: Option<String>,
        /// Replace the template runtime; resets model, effort, and speed when changed.
        #[arg(long)]
        runtime: Option<String>,
        /// Print the import plan without creating anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Args, Debug, Default)]
pub(super) struct CrewCreateFields {
    /// Read crew conventions from a file, or - for stdin.
    #[arg(long)]
    pub(super) conventions_file: Option<PathBuf>,
}

#[derive(Args, Debug, Default)]
pub(super) struct CrewFields {
    /// New crew name.
    #[arg(long)]
    pub(super) name: Option<String>,
    /// Read crew conventions from a file, or - for stdin.
    #[arg(long)]
    pub(super) conventions_file: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub(super) enum CrewCommand {
    /// List crews.
    List,
    /// Show one crew and its slots.
    Show { crew: String },
    /// Create a crew.
    Create {
        name: String,
        #[command(flatten)]
        fields: CrewCreateFields,
    },
    /// Update a crew.
    Update {
        crew: String,
        #[command(flatten)]
        fields: CrewFields,
    },
    /// Delete a crew.
    Delete { crew: String },
    /// Add a role to a crew.
    Add {
        crew: String,
        role: String,
        /// Assign this in-crew handle.
        #[arg(long = "as")]
        handle: Option<String>,
        /// Override the role runtime for this slot.
        #[arg(long)]
        runtime: Option<String>,
        /// Override the role model for this slot.
        #[arg(long)]
        model: Option<String>,
        /// Override the role effort for this slot.
        #[arg(long)]
        effort: Option<String>,
        /// Codex Speed override: inherit, standard, or fast.
        #[arg(long)]
        speed: Option<SpeedArg>,
    },
    /// Update one crew slot by handle.
    Set {
        crew: String,
        handle: String,
        /// Rename the in-crew handle.
        #[arg(long = "as")]
        new_handle: Option<String>,
        /// Override the runtime; pass an empty value to inherit.
        #[arg(long)]
        runtime: Option<String>,
        /// Override the model; pass an empty value to inherit.
        #[arg(long)]
        model: Option<String>,
        /// Override the effort; pass an empty value to inherit.
        #[arg(long)]
        effort: Option<String>,
        /// Codex Speed override: inherit, standard, or fast.
        #[arg(long)]
        speed: Option<SpeedArg>,
    },
    /// Remove a slot from a crew.
    Remove { crew: String, handle: String },
    /// Reorder every crew slot by handle.
    Order {
        crew: String,
        #[arg(required = true, num_args = 1..)]
        handles: Vec<String>,
    },
    /// Export a crew and its referenced roles to a `.crew.toml` template.
    Export {
        crew: String,
        /// Write the template atomically to this file instead of stdout.
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
    },
    /// Import a `.crew.toml` template offline, creating all roles fresh.
    Import {
        /// Path to a local `.crew.toml` file, or `-` for stdin.
        file: PathBuf,
        /// Override the imported crew name.
        #[arg(long)]
        name: Option<String>,
        /// Map a runtime (<from>=<to>); repeat as needed.
        #[arg(long = "map-runtime", value_name = "FROM=TO")]
        map_runtime: Vec<String>,
        /// Print the import plan without creating anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum MissionCommand {
    /// List active missions.
    List {
        /// Filter by crew ID or exact name.
        #[arg(long, conflicts_with = "linked_here")]
        crew: Option<String>,
        /// List the missions linked to this chat.
        #[arg(long)]
        linked_here: bool,
    },
    /// Show an operational mission snapshot.
    Show { mission: Option<String> },
    /// Start a mission.
    Start {
        /// Crew ID or exact name.
        #[arg(long)]
        crew: Option<String>,
        /// Mission goal text.
        #[arg(long, conflicts_with = "goal_file")]
        goal: Option<String>,
        /// Read the mission goal from a file, or - for stdin.
        #[arg(long, conflicts_with = "goal")]
        goal_file: Option<PathBuf>,
        /// Mission title.
        #[arg(long)]
        title: String,
        /// Project ID or exact name to file the mission under.
        #[arg(long)]
        project: Option<String>,
        /// Mission directory; defaults to --project's directory or the current directory.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Create or reuse a linked git worktree for the mission.
        #[arg(long)]
        worktree: Option<String>,
        /// Base ref for a new worktree branch; requires --worktree.
        #[arg(long, requires = "worktree")]
        base: Option<String>,
        /// Link the mission to this chat without typing reports into it.
        #[arg(long)]
        no_report: bool,
    },
    /// Add a configured worker role to a running mission (person only).
    AddRole {
        mission: String,
        role: String,
        #[arg(long)]
        handle: Option<String>,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        speed: Option<SpeedArg>,
        #[arg(long, conflicts_with = "task_file")]
        task: Option<String>,
        #[arg(long, conflicts_with = "task")]
        task_file: Option<PathBuf>,
        /// Execution environment override on Windows: native or wsl.
        #[arg(long)]
        target: Option<TargetArg>,
    },
    /// Remove a worker from a running mission (person only).
    RemoveRole { mission: String, handle: String },
    /// Stop a running mission.
    Stop { mission: Option<String> },
    /// Resume every stopped session in a mission.
    Resume { mission: Option<String> },
    /// Archive a mission.
    Archive { mission: Option<String> },
    /// Restore an archived mission to active lists.
    Unarchive { mission: Option<String> },
    /// Rename a mission.
    Rename { mission: String, title: String },
    /// Pin a mission.
    Pin { mission: Option<String> },
    /// Unpin a mission.
    Unpin { mission: Option<String> },
    /// Move a mission into a project or unfile it.
    Move {
        mission: Option<String>,
        /// Destination project ID or exact name.
        #[arg(long, conflicts_with = "unfile")]
        project: Option<String>,
        /// Remove the mission from its project.
        #[arg(long, conflicts_with = "project")]
        unfile: bool,
    },
    /// Link a mission to a chat, which Runner then tells when it needs you, fails or settles.
    Link {
        mission: String,
        /// Direct chat session ID or unique prefix; defaults to this chat locally (required for remote targets).
        #[arg(long)]
        chat: Option<String>,
        /// Link without typing reports into the chat (local only).
        #[arg(long)]
        no_report: bool,
    },
    /// Remove a mission's link to its chat.
    Unlink { mission: String },
    /// Print a window from the mission event feed.
    ///
    /// Hides routine session_status, inbox_read and answer copies by default, including with --from or --watch. Unfiltered one-shot --json returns raw events.
    Feed {
        mission: Option<String>,
        /// Watch pushed events until the mission ends or all its sessions exit (local only).
        #[arg(long, alias = "follow")]
        watch: bool,
        /// Start after this byte offset (local only).
        #[arg(long)]
        since: Option<u64>,
        /// Maximum events to return.
        #[arg(long)]
        limit: Option<usize>,
        /// Ask the backend for chronological order (local only).
        #[arg(long)]
        oldest_first: bool,
        /// Comma-separated signal kinds (or message) to include.
        #[arg(long, conflicts_with = "all")]
        types: Option<String>,
        /// Include only events from this handle.
        #[arg(long)]
        from: Option<String>,
        /// Include routine session_status, inbox_read and answer copies.
        #[arg(long)]
        all: bool,
    },
    /// Block until a mission settles, needs you, fails, is interrupted, or ends.
    Wait {
        /// Mission ID or unique prefix.
        mission: String,
        /// Maximum duration to wait (for example 30s, 5m, 1h30m, 500ms).
        #[arg(long, value_name = "DURATION")]
        timeout: Option<String>,
    },
    /// Dismiss a pending question without replying (person only).
    DismissQuestion {
        mission: String,
        question_id: String,
    },
    /// Restore a dismissed question (person only).
    ReopenQuestion {
        mission: String,
        question_id: String,
    },
    /// Answer a pending person question.
    Answer {
        mission: String,
        question_id: String,
        choice: String,
        /// A condition the choice does not carry, delivered with the answer.
        #[arg(long, conflicts_with = "note_file")]
        note: Option<String>,
        /// Read the note from a file, or from stdin with `-`.
        #[arg(long, conflicts_with = "note")]
        note_file: Option<PathBuf>,
    },
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionKindArg {
    Chat,
    Member,
    Shell,
}

impl From<SessionKindArg> for runner_core::protocol::SessionKind {
    fn from(value: SessionKindArg) -> Self {
        match value {
            SessionKindArg::Chat => Self::Chat,
            SessionKindArg::Member => Self::Member,
            SessionKindArg::Shell => Self::Shell,
        }
    }
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptureFormatArg {
    Plain,
    Vt,
    Html,
}

impl From<CaptureFormatArg> for runner_core::protocol::SessionCaptureFormat {
    fn from(value: CaptureFormatArg) -> Self {
        match value {
            CaptureFormatArg::Plain => Self::Plain,
            CaptureFormatArg::Vt => Self::Vt,
            CaptureFormatArg::Html => Self::Html,
        }
    }
}

#[derive(Subcommand, Debug)]
pub(super) enum SessionCommand {
    /// Start a role-backed chat, runtime-only chat, or standalone terminal tab.
    #[command(group(
        clap::ArgGroup::new("start_target")
            .args(["role", "runtime", "shell"])
            .required(true)
    ))]
    Start {
        /// Role handle to start a direct chat for.
        role: Option<String>,
        /// Start a role-free chat with this runtime, or `shell` for a standalone terminal tab.
        #[arg(long, conflicts_with_all = ["role", "shell"])]
        runtime: Option<String>,
        /// Open a standalone terminal tab running the login shell.
        #[arg(long, conflicts_with_all = ["role", "runtime"])]
        shell: bool,
        /// Model override (agent chats only).
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort override (agent chats only).
        #[arg(long)]
        effort: Option<String>,
        /// Codex Speed override: inherit, standard, or fast (agent chats only).
        #[arg(long)]
        speed: Option<SpeedArg>,
        /// Project ID or exact name to file the session under.
        #[arg(long)]
        project: Option<String>,
        /// Working directory; defaults to --project's directory or the current directory locally (remote requires --project or --cwd).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Create or reuse a linked git worktree for the session.
        #[arg(long)]
        worktree: Option<String>,
        /// Base ref for a new worktree branch; requires --worktree.
        #[arg(long, requires = "worktree")]
        base: Option<String>,
        /// Execution environment override on Windows: native or wsl (local agent chats only).
        #[arg(long)]
        target: Option<TargetArg>,
        /// First user turn sent once the direct chat starts (agent chats only).
        #[arg(long, conflicts_with = "prompt_file")]
        prompt: Option<String>,
        /// Read the first user turn from a file, or `-` for stdin (agent chats only).
        #[arg(long, conflicts_with = "prompt")]
        prompt_file: Option<PathBuf>,
    },
    /// List visible sessions across projects, missions, and tabs (or archived direct chats).
    List {
        /// Show only sessions with a live process.
        #[arg(long)]
        live: bool,
        /// Filter by session kind: chat, member, or shell.
        #[arg(long, value_enum)]
        kind: Option<SessionKindArg>,
        /// Filter by project ID or exact project name.
        #[arg(long, value_name = "ID_OR_NAME")]
        project: Option<String>,
        /// Filter by mission ID or unique nonempty prefix.
        #[arg(long, value_name = "ID_OR_PREFIX")]
        mission: Option<String>,
        /// Filter by saved tab ID, or `here` for the calling local chat's tab.
        #[arg(long, value_name = "TAB_ID")]
        tab: Option<String>,
        /// Case-insensitive literal match on session title, member handle or runtime.
        #[arg(long, value_name = "TEXT")]
        search: Option<String>,
        /// List archived direct chats instead of unarchived sessions (local, outside a mission only).
        #[arg(long, conflicts_with_all = ["live", "mission", "tab"])]
        archived: bool,
    },
    /// Show one session with its live status and details.
    Show {
        /// Session ID or unique prefix; defaults to this session locally (required for remote targets).
        session: Option<String>,
    },
    /// Capture the active screen and optional history of a live local session.
    #[command(
        after_help = "Note: `-q` is rejected for capture. Redirect `--format vt` output to a file or prepared consumer."
    )]
    Capture {
        /// Live session ID or unique ID prefix.
        session: String,
        /// Retained scrollback rows immediately preceding the grid to include.
        #[arg(long, default_value_t = 0, value_name = "ROWS")]
        history: usize,
        /// Keep only the last N physical rows of the selected range (must be greater than zero).
        #[arg(long, value_name = "ROWS")]
        lines: Option<usize>,
        /// Output format (redirect `vt` to a file or prepared consumer).
        #[arg(long, value_enum, default_value_t = CaptureFormatArg::Plain)]
        format: CaptureFormatArg,
        /// Strip trailing spaces on populated rows.
        #[arg(long)]
        trim: bool,
        /// Join soft-wrapped lines inside the captured range.
        #[arg(long)]
        unwrap: bool,
    },
    /// Paste text or write raw stdin bytes into a live local session (capped at 1 MiB).
    #[command(
        after_help = "Examples:\n  runner session send <session> \"Read the last error\"\n  runner session send <session> -- -leading-dash\n  printf '%s' 'Read the last error' | runner session send <session> --stdin\n  printf '\\003' | runner session send <session> --raw --stdin\n\nNotes: Text mode uses the target's bracketed-paste mode and never appends Enter. Use `--stdin` for sensitive text so it stays out of shell history and process listings. Inside a mission, writes are limited to your own mission's drawer shells; use `runner msg post` for another member."
    )]
    Send {
        /// Live session ID or unique ID prefix.
        session: String,
        /// UTF-8 text to paste (use `--` before text starting with `-`; conflicts with `--stdin`).
        #[arg(required_unless_present = "stdin", conflicts_with = "stdin")]
        text: Option<String>,
        /// Read input through EOF from stdin instead of a positional argument.
        #[arg(long, conflicts_with = "text")]
        stdin: bool,
        /// Send exact bytes from stdin without UTF-8 validation or bracketed-paste framing (requires `--stdin`).
        #[arg(long, requires = "stdin", conflicts_with = "text")]
        raw: bool,
    },
    /// Send one mode-aware logical key press to a live local session.
    #[command(
        after_help = "Supported keys (case-insensitive): Enter, Escape, Tab, Backspace, Delete, Insert, Up, Down, Left, Right, Home, End, PageUp, PageDown, F1-F12, and modified ASCII letters (for example Ctrl+C, Alt+B, Shift+A, Ctrl+Shift+C).\nModifiers: Ctrl, Alt, Shift joined with `+` in any order with no duplicates.\n\nExamples:\n  runner session send-key <session> Shift+Enter\n  runner session send-key <session> Up\n  runner session send-key <session> Ctrl+C\n\nNotes: Inspect the screen before sending Enter or Ctrl+C. Inside a mission, writes are limited to your own mission's drawer shells; use `runner msg post` for another member."
    )]
    SendKey {
        /// Live session ID or unique ID prefix.
        session: String,
        /// Logical key chord (for example Enter, Shift+Enter, Up, Ctrl+C).
        key: String,
    },
    /// Stop a session (closes a terminal cleanly; leaves chats and mission members resumable).
    Stop { session: String },
    /// Resume a stopped or crashed chat or mission member.
    Resume { session: String },
    /// Restart a mission session with a fresh conversation.
    Restart { session: String },
    /// Stop and archive a direct chat.
    Archive {
        session: String,
        /// Stop and archive unarchived missions linked to this chat too.
        #[arg(long)]
        with_missions: bool,
    },
    /// Restore an archived local direct chat to active lists.
    Unarchive { session: String },
    /// Rename an unarchived direct chat.
    Rename { session: String, title: String },
    /// Pin an unarchived direct chat (and its saved tab) in the sidebar.
    Pin { session: String },
    /// Unpin an unarchived direct chat (and its saved tab) in the sidebar.
    Unpin { session: String },
    /// Fork an unarchived forkable direct chat into a new tab.
    Fork {
        session: String,
        /// Optional title for the forked chat.
        #[arg(long)]
        title: Option<String>,
    },
}

impl SessionCommand {
    pub(super) fn list_filter(&self) -> Option<runner_core::protocol::SessionListFilter> {
        let Self::List {
            live,
            kind,
            project,
            mission,
            tab,
            search,
            archived,
        } = self
        else {
            return None;
        };
        Some(runner_core::protocol::SessionListFilter {
            live: *live,
            kind: kind.map(Into::into),
            project: project.clone(),
            mission: mission.clone(),
            tab: tab.clone(),
            search: search.clone(),
            archived: *archived,
        })
    }
}

#[derive(Debug)]
pub(super) struct AttachmentArgs(pub Vec<runner_core::attachments::AttachmentSource>);

impl clap::Args for AttachmentArgs {
    fn augment_args(mut cmd: clap::Command) -> clap::Command {
        for (name, help) in [
            (
                "image",
                "Save a PNG, JPEG, GIF or WebP image with the mission. Repeat to add more.",
            ),
            (
                "file",
                "Link a local file or save a supported image. Repeat to add more.",
            ),
        ] {
            cmd = cmd.arg(
                clap::Arg::new(name)
                    .long(name)
                    .value_name("PATH")
                    .value_parser(clap::value_parser!(PathBuf))
                    .action(clap::ArgAction::Append)
                    .help(help),
            );
        }
        cmd
    }

    fn augment_args_for_update(cmd: clap::Command) -> clap::Command {
        Self::augment_args(cmd)
    }
}

impl clap::FromArgMatches for AttachmentArgs {
    fn from_arg_matches(matches: &clap::ArgMatches) -> Result<Self, clap::Error> {
        let mut items = Vec::new();
        for flag in ["image", "file"] {
            let indices = matches.indices_of(flag).into_iter().flatten();
            let paths = matches.get_many::<PathBuf>(flag).into_iter().flatten();
            for (index, path) in indices.zip(paths) {
                let path = super::shared::resolve_attachment_path(path).map_err(|error| {
                    let kind = if error.code == 2 {
                        clap::error::ErrorKind::InvalidValue
                    } else {
                        clap::error::ErrorKind::Io
                    };
                    clap::Error::raw(kind, error.message)
                })?;
                items.push((
                    index,
                    runner_core::attachments::AttachmentSource::new(path, flag == "image"),
                ));
            }
        }
        items.sort_by_key(|(index, _)| *index);
        Ok(Self(items.into_iter().map(|(_, source)| source).collect()))
    }

    fn update_from_arg_matches(&mut self, matches: &clap::ArgMatches) -> Result<(), clap::Error> {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
}

#[derive(Subcommand, Debug)]
pub(super) enum MsgCommand {
    /// Post a mission message.
    Post {
        #[arg(required_unless_present_any = ["file", "image"])]
        text: Option<String>,
        #[command(flatten)]
        attachments: AttachmentArgs,
        /// Address a roster handle; repeat for several recipients.
        #[arg(long)]
        to: Vec<String>,
        /// Mission ID or unique prefix; required outside a mission; inside one, only the caller's own mission.
        #[arg(long)]
        mission: Option<String>,
        /// Attribute the message to this roster handle.
        #[arg(long = "as")]
        from: Option<String>,
    },
    /// Read new inbox messages; --all shows crew history since joining.
    Read {
        /// Show all crew messages since joining.
        #[arg(long)]
        all: bool,
        /// Return messages after this event ID without marking them read.
        #[arg(long)]
        since: Option<String>,
        /// Filter by sender handle without marking messages read.
        #[arg(long)]
        from: Option<String>,
        /// Mission reference; only the caller's mission is supported.
        #[arg(long)]
        mission: Option<String>,
    },
}

#[derive(Args, Debug)]
pub(super) struct AskArgs {
    /// Ask the person at the app.
    pub(super) question: Option<String>,
    /// Ask the person at the app.
    #[arg(long, conflicts_with = "question")]
    pub(super) human: Option<String>,
    /// Comma-separated choices for the person.
    #[arg(long)]
    pub(super) choices: Option<String>,
    /// Mission ID or unique prefix; required outside a mission; inside one, only the caller's own mission.
    #[arg(long)]
    pub(super) mission: Option<String>,
    /// Withdraw your own pending question.
    #[arg(long, value_name="ID", requires="reason", conflicts_with_all=["question","human","choices","replaces"])]
    pub(super) withdraw: Option<String>,
    /// Replace your own pending question with this one.
    #[arg(long, value_name = "ID", requires = "reason")]
    pub(super) replaces: Option<String>,
    /// Why the earlier question no longer applies.
    #[arg(long)]
    pub(super) reason: Option<String>,
    /// Attribute the question to this roster handle.
    #[arg(long = "as")]
    pub(super) from: Option<String>,
}

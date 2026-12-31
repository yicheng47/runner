use super::terminal::*;
use super::*;
use super::{agent_skill::*, command::*, skills::*};
use crate::model::Recipients;
use serde::{de::DeserializeOwned, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

impl Sample for crate::companion::ClientMessage {
    fn sample() -> Self {
        Self::Overview(crate::companion::OverviewRequest { id: 7 })
    }
}
impl Sample for crate::remote::RemoteResult {
    fn sample() -> Self {
        Self {
            result: serde_json::json!({"session":"s"}),
            features: vec!["startChat".into()],
            supports_remote_session_launch: true,
            supports_remote_mission_extensions: true,
        }
    }
}
impl Sample for crate::remote::Computer {
    fn sample() -> Self {
        Self::default()
    }
}
impl Sample for crate::remote::RemoteOverview {
    fn sample() -> Self {
        Self(crate::companion::Overview {
            projects: Vec::new(),
            tabs: Vec::new(),
            missions: Vec::new(),
            sessions: BTreeMap::new(),
            sidebar: None,
            terminal_palette: None,
        })
    }
}
impl Sample for crate::remote::RemoteTrust {
    fn sample() -> Self {
        Self::default()
    }
}
impl Sample for crate::remote::Secret {
    fn sample() -> Self {
        Self("0123456789".into())
    }
}
impl Sample for crate::remote::RemoteStatus {
    fn sample() -> Self {
        Self::default()
    }
}
impl Sample for crate::remote::TailscaleAdmissionStatus {
    fn sample() -> Self {
        Self::default()
    }
}
impl Sample for crate::remote::TailscaleAdmissionProbe {
    fn sample() -> Self {
        Self {
            listener_enabled: true,
            direct_port: crate::remote::DEFAULT_DIRECT_PORT,
            first_use_suggestion: false,
            saved_allowed: false,
            effective: crate::remote::TailscaleAdmissionStatus::default(),
            verified_owner: None,
            unavailable_reason: None,
            unavailable_message: None,
        }
    }
}
impl Sample for crate::remote::TailscaleAdmissionSetResult {
    fn sample() -> Self {
        Self {
            status: crate::remote::RemoteStatus::default(),
            copyable_name: Some("mac-studio.tail1a2b.ts.net".into()),
            consent_error: None,
        }
    }
}
impl Sample for crate::remote::MagicDnsPreviewResult {
    fn sample() -> Self {
        Self::Review {
            review_handle: crate::remote::Secret("review-sample".into()),
            host_name: "Mac Studio".into(),
            destination_host: "mac-studio.tail1a2b.ts.net".into(),
            port: crate::remote::DEFAULT_DIRECT_PORT,
            fingerprint: "1111 2222 3333 4444 5555".into(),
            platform: "macos".into(),
            runner_version: "0.23.1".into(),
        }
    }
}
impl Sample for crate::remote::MagicDnsConfirmResult {
    fn sample() -> Self {
        Self::Paired {
            computer: Box::new(crate::remote::Computer::default()),
        }
    }
}
impl Sample for crate::remote::RouteKind {
    fn sample() -> Self {
        Self::Lan
    }
}
impl Sample for crate::remote::ComputerRoutePolicy {
    fn sample() -> Self {
        Self {
            use_default: false,
            order: vec![
                crate::remote::RouteKind::Lan,
                crate::remote::RouteKind::Relay,
            ],
            disabled: vec![crate::remote::RouteKind::Tailscale],
            turned_off: false,
        }
    }
}
impl Sample for crate::remote::RemoteLogout {
    fn sample() -> Self {
        Self::Removed
    }
}

trait Sample {
    fn sample() -> Self;
}
macro_rules! scalar { ($($ty:ty => $value:expr_2021),* $(,)?) => { $(impl Sample for $ty { fn sample() -> Self { $value } })* }; }
scalar!(() => (), bool => true, u8 => 7, u16 => 80, u32 => 3, u64 => 7, usize => 2, i32 => -2, i64 => -3, f64 => 42.5, String => "样例\nvalue".into(), PathBuf => PathBuf::from("sample/路径"), serde_json::Value => serde_json::json!({"nested": [null, true, 42, "样例"]}), chrono::DateTime<chrono::Utc> => "2026-10-05T00:00:00Z".parse().unwrap());
impl<T: Sample> Sample for Option<T> {
    fn sample() -> Self {
        Some(T::sample())
    }
}
impl<T: Sample> Sample for Vec<T> {
    fn sample() -> Self {
        vec![T::sample()]
    }
}
impl<K: Sample + Ord, V: Sample> Sample for BTreeMap<K, V> {
    fn sample() -> Self {
        [(K::sample(), V::sample())].into()
    }
}
impl<K: Sample + Eq + std::hash::Hash, V: Sample> Sample for HashMap<K, V> {
    fn sample() -> Self {
        [(K::sample(), V::sample())].into()
    }
}
impl<A: Sample, B: Sample> Sample for (A, B) {
    fn sample() -> Self {
        (A::sample(), B::sample())
    }
}
impl<A: Sample, B: Sample> Sample for Result<A, B> {
    fn sample() -> Self {
        Ok(A::sample())
    }
}
macro_rules! record { ($ty:ident { $($field:ident),* $(,)? }) => { impl Sample for $ty { fn sample() -> Self { Self { $($field: Sample::sample()),* } } } }; }
macro_rules! variant {
    ($ty:ident => $value:expr_2021) => {
        impl Sample for $ty {
            fn sample() -> Self {
                $value
            }
        }
    };
}
variant!(Activity => Self::Working);
record!(HookReport {
    bridge_unavailable,
    version,
    runtime,
    session_id,
    generation,
    event,
    payload,
    caller_thread_id
});
record!(AgentObservation {
    activity,
    source,
    outcome,
    interactions,
    detail,
    program_status,
    background
});
record!(ProgramStatusEvidence {
    message,
    background_tasks
});
record!(StartupError {
    runtime,
    message,
    output
});
record!(CodexWorkspaceError {
    started_at,
    diagnostic
});
record!(AgentStatus {
    startup_error,
    codex_workspace_error,
    lifecycle,
    observation,
    exit_code,
    error_since,
    failed_since,
    unread_since,
    interrupted_since
});
record!(UsageCredits {
    balance,
    has_credits,
    unlimited
});
record!(AgentUsage {
    windows,
    credits,
    updated_at
});
record!(AutoResumeReport { resumed, errors });
variant!(CodexSpeed => Self::Standard);
variant!(ProjectCwdUpdate => Self::Set(Sample::sample()));
variant!(CommandActionOutcome => Self::Installed(Sample::sample()));
record!(CommandInstallInputs {
    home,
    login_path,
    system_path,
    sidecar,
    local_bin,
    system_bin,
    system_bin_writable,
    debug,
    platform
});
variant!(CommandPlatform => Self::Unix);
record!(CreateCrewInput {
    name,
    system_prompt_addendum
});
record!(CreateRoleInput {
    handle,
    display_name,
    runtime,
    command,
    args,
    working_dir,
    system_prompt,
    env,
    model,
    effort,
    codex_speed,
    permission_mode
});
record!(CreateSlotInput {
    crew_id,
    role_id,
    slot_handle,
    runtime_override,
    model_override
});
record!(Crew {
    id,
    name,
    system_prompt_addendum,
    created_at,
    updated_at
});
record!(CrewListItem {
    crew,
    role_count,
    members
});
record!(CrewMemberPreview {
    slot_handle,
    role_handle,
    runtime,
    lead
});
record!(CrewMembership {
    crew_id,
    crew_name,
    slot_id,
    slot_handle,
    lead,
    position,
    added_at
});
variant!(ExecutionTarget => Self::Wsl2 {
    distro: "Ubuntu".into(),
    user: "alice".into(),
});
variant!(ExecutionPreference => Self::Wsl2);
variant!(TargetOverride => Self::Wsl2);
variant!(WslDistroState => Self::Running);
record!(WslRuntimeProbe {
    runtime,
    probed,
    detected_path,
    installed_version,
    min_version,
    below_minimum,
    default_model,
    default_effort,
    error
});
record!(WslDistroMetadata {
    distro,
    user,
    linux_home,
    automount_root,
    running
});
record!(WslStatusSnapshot {
    available,
    distro,
    user,
    linux_home,
    shell,
    automount_root,
    state,
    cached,
    captured_at,
    error,
    runtimes,
    known_distros
});
record!(DirectSessionEntry {
    claude_account,
    session_id,
    project_id,
    role_id,
    handle,
    agent_runtime,
    agent_command,
    agent_model,
    agent_effort,
    display_name,
    status,
    title,
    live_title,
    cwd,
    execution_target,
    started_at,
    stopped_at,
    resumable,
    native_fork,
    forkable,
    agent_session_key,
    pinned,
    archived_at
});
variant!(DiscoveryOutcome => Self::Ok);
record!(DiscoveryResult {
    shell,
    outcome,
    duration_ms,
    env
});
record!(DiscoverySnapshot {
    checking,
    result,
    shell_env
});
record!(Event {
    id,
    ts,
    crew_id,
    mission_id,
    kind,
    from,
    to,
    signal_type,
    payload
});
variant!(EventKind => Self::Signal);
variant!(GlobalState => Self::On);
record!(HumanInteraction {
    id,
    reason,
    owners,
    since
});
variant!(InstallOutcome => Self::Installed);
variant!(Lifecycle => Self::Starting);
impl<T: Sample> Sample for ListPage<T> {
    fn sample() -> Self {
        Self {
            items: Sample::sample(),
            total_count: 2,
            filtered_count: 1,
        }
    }
}
record!(LoginShellEnv { path, vars });
record!(McpCatalog {
    servers,
    client_paths
});
variant!(McpClientId => Self::ClaudeCode);
record!(McpClientStatus {
    registered,
    matches_current,
    command,
    args
});
record!(McpServerClientEntry {
    registered,
    disabled,
    native_text,
    definition,
    conflicting,
    error
});
variant!(McpServerDefinition => Self::Stdio { command: Sample::sample(), args: Sample::sample(), env: Sample::sample() });
record!(McpServerEntry { name, clients });
record!(Mission {
    id,
    crew_id,
    project_id,
    title,
    status,
    goal_override,
    cwd,
    started_at,
    stopped_at,
    pinned_at,
    archived_at,
    linked_chat
});
record!(LinkedChat {
    session_id,
    title,
    archived,
    reports
});
record!(MissionStarter { session_id, title });
record!(MissionLinkInput {
    mission_id,
    session_id,
    no_report,
    caller_session_id
});
variant!(MissionActivityState => Self::Busy);
variant!(MissionFeedOrder => Self::OldestFirst);
record!(MissionFeedArgs {
    mission_id,
    limit,
    order,
    since_offset
});
record!(MissionFeed {
    mission_id,
    events,
    next_offset,
    skipped
});
record!(MissionFeedEntry { next_offset, event });
record!(SkippedEventLine {
    offset,
    next_offset,
    error
});
record!(MissionReadCursor {
    start_offset,
    ack_id,
    ack_offset
});
record!(MissionStatusSnapshot {
    mission,
    phase,
    interrupted_at,
    started_by,
    crew,
    sessions,
    latest_session_status_by_handle,
    pending_asks,
    dismissed_asks,
    pending_ask_count,
    live_session_count,
    stopped_session_count,
    crashed_session_count,
    recent_warnings,
    last_event_id,
    last_event_offset,
    skipped_event_count,
    removed_handles
});
record!(SessionStatusSnapshot {
    state,
    event_id,
    ts,
    source
});
record!(PendingAskSnapshot {
    question_id,
    asker,
    prompt,
    choices,
    on_behalf_of,
    event_id,
    ts
});
record!(MissionWarningSnapshot {
    event_id,
    ts,
    from,
    message,
    payload
});
record!(MissionStart {
    crew_id,
    scope,
    title,
    goal_override,
    cwd,
    worktree,
    started_by_session_id,
    no_report
});
variant!(MissionStatus => Self::Running);
record!(MissionSummary {
    session_statuses,
    mission,
    crew_name,
    pending_ask_count,
    any_session_live,
    all_sessions_live,
    activity,
    phase
});
variant!(MissionPhase => Self::Interrupted);
record!(NodeRow {
    id,
    parent_id,
    position,
    node_type,
    name,
    ref_id,
    layout,
    pinned_position,
    last_completed_at,
    last_viewed_at,
    created_at
});
record!(NodeTabUpsertInput {
    id,
    parent_id,
    name,
    layout
});
variant!(NodeType => Self::Project);
variant!(ObservationSource => Self::Hook);
record!(CustomFlagsValidationError { code, message });
record!(OverrideValidationError { code, message });
variant!(PermissionMode => Self::Default);
variant!(Recipients => Self::new(vec!["coder".into(), "qa".into()]));
use crate::attachments::AttachmentSource;
record!(AttachmentSource {
    path,
    name,
    require_image
});
record!(PostMessageInput {
    attachments,
    mission_id,
    from,
    text,
    to
});
record!(PostSignalInput {
    mission_id,
    from,
    signal_type,
    payload
});
record!(ProjectDeleteOutcome {
    archived_mission_ids,
    archived_session_ids
});
record!(ProjectRow {
    id,
    name,
    cwd,
    position,
    created_at
});
variant!(ProjectScope => Self::Infer);
variant!(RefreshReason => Self::Launch);
record!(ResumeMissionOutput {
    mission_id,
    resumed_session_ids,
    sessions
});
record!(Role {
    id,
    handle,
    display_name,
    runtime,
    command,
    args,
    working_dir,
    system_prompt,
    env,
    model,
    effort,
    codex_speed,
    created_at,
    updated_at
});
record!(RoleActivity {
    role_id,
    active_sessions,
    active_missions,
    crew_count,
    last_started_at,
    direct_session_id
});
record!(RoleWithActivity { role, activity });
variant!(RunnerCommandState => Self::NotInstalled);
record!(RunnerCommandStatus {
    state,
    path,
    shadowed_by
});
variant!(Runtime => Self::Codex);
record!(RuntimeCapabilities {
    usage,
    global_skill_toggle,
    skill_toggle_requires_marker,
    codex_speed,
    effort_needs_launch_model,
    supports_resume,
    generic_baseline
});
variant!(RuntimeCatalogEntry => Self::for_runtime(Runtime::Codex).unwrap());
record!(RuntimeCatalogOption {
    value,
    label,
    description,
    supported_efforts
});
variant!(RuntimeCommandSource => Self::Override);
variant!(RuntimeSignInStatus => Self::SignedIn);
variant!(RuntimeTaskKind => Self::Install);
record!(RuntimeExecutableStatus {
    can_install,
    install_command,
    install_missing_tool,
    launch_options,
    name,
    display_name,
    command,
    default_model,
    default_effort,
    detected_path,
    override_path,
    effective_command,
    effective_source,
    state,
    invalid_reason,
    installed_version,
    available_version,
    min_version,
    below_minimum,
    sign_in,
    execution_preference,
    wsl_supported,
    wsl
});
variant!(RuntimeRowState => Self::Detected);
record!(RuntimeStatusResponse {
    shell,
    runtimes,
    npm_available,
    wsl
});
record!(RuntimeUsage { value, error });
record!(Session {
    id,
    mission_id,
    role_id,
    slot_id,
    cwd,
    status,
    pid,
    started_at,
    stopped_at
});
variant!(SessionActivityState => Self::Busy);
variant!(SessionCaller => Self::Mission {
    mission_id: Sample::sample(),
    handle: Sample::sample(),
    session_id: Sample::sample(),
});
variant!(SessionKind => Self::Member);
record!(SessionListFilter {
    live,
    kind,
    project,
    mission,
    tab,
    search,
    archived
});
record!(ScopedSessionEntry {
    session_id,
    status,
    activity,
    kind,
    title,
    runtime,
    role_handle,
    cwd,
    project_id,
    tab_id,
    pane_id,
    mission_id,
    handle,
    pinned
});
variant!(ScopedSessionStartTarget => Self::Role {
    role_id: Sample::sample(),
    model: Sample::sample(),
    effort: Sample::sample(),
    speed: Sample::sample(),
    initial_prompt: Sample::sample(),
    execution_target: Sample::sample(),
});
record!(ScopedSessionStartArgs {
    caller,
    target,
    project_id,
    cwd,
    worktree,
    scope,
    cols,
    rows
});
record!(ScopedSessionStartOutput {
    session_id,
    kind,
    tab_id,
    pane_id,
    runtime,
    role_id,
    handle,
    project_id,
    cwd,
    execution_target
});
record!(ScopedSessionShow {
    session_id,
    kind,
    title,
    live_title,
    runtime,
    command,
    role_handle,
    model,
    effort,
    speed,
    execution_target,
    project_id,
    project_name,
    mission_id,
    handle,
    tab_id,
    pane_id,
    pinned,
    archived_at,
    resumable,
    forkable,
    agent_session_key,
    cwd,
    status,
    lifecycle,
    activity,
    agent_status,
    live_cwd,
    has_foreground_process
});
record!(ScopedSessionIdOutput { session_id });
record!(ScopedSessionArchiveOutput {
    session_id,
    archived_mission_ids
});
record!(ScopedSessionRenameOutput { session_id, title });
record!(ScopedSessionPinOutput { session_id, pinned });
record!(ScopedSessionForkOutput {
    session_id,
    tab_id,
    pane_id
});
record!(SessionTarget {
    session_id,
    started_at
});
variant!(SessionCaptureFormat => Self::Plain);
variant!(SessionCaptureScreen => Self::Primary);
record!(SessionCaptureArgs {
    caller,
    session_id,
    started_at,
    history,
    lines,
    format,
    trim,
    unwrap
});
record!(SessionCaptureOutput {
    session_id,
    screen,
    cols,
    rows,
    history_rows,
    format,
    content
});
variant!(SessionOpError => Self::Usage(Sample::sample()));
record!(SessionRow {
    role_handle,
    session,
    live_title,
    handle,
    runtime,
    agent_model,
    agent_effort,
    lead,
    agent_session_key,
    execution_target,
    unsupported_launch_definition_version
});
variant!(SessionStatus => Self::Running);
record!(ShellDiscoveryStatus {
    shell,
    outcome,
    duration_ms,
    checking,
    using_last_known_good,
    last_known_good_captured_at
});
variant!(SignalType => Self(Sample::sample()));
record!(SkillCatalog {
    runtime,
    roots,
    root_exists,
    entries
});
record!(SkillEntry {
    name,
    description,
    path,
    marker,
    symlink,
    manual,
    hidden,
    problem,
    files,
    global
});
variant!(SkillRootState => Self::Missing);
record!(SkillRootStatus {
    root,
    folder,
    state
});
record!(Slot {
    id,
    crew_id,
    role_id,
    slot_handle,
    position,
    lead,
    runtime_override,
    model_override,
    effort_override,
    codex_speed_override,
    added_at
});
record!(SlotWithRole { slot, role });
record!(SpawnedSession {
    id,
    mission_id,
    role_id,
    handle,
    pid
});
record!(StartDirectSessionOutput {
    session,
    project_id,
    cwd
});
record!(StartDirectSessionArgs {
    role_id,
    runtime,
    model,
    effort,
    speed,
    project_id,
    cwd,
    worktree,
    scope,
    cols,
    rows,
    initial_prompt,
    execution_target
});
record!(OnboardingStatus {
    completed,
    completed_at,
    has_crews
});
record!(TelemetryStatus {
    enabled,
    stored_enabled,
    env_override,
    dev_build,
    install_id,
    payload_preview,
    endpoint,
    last_sent_at
});
record!(StarterCrewSlotProposal {
    handle,
    display_name,
    runtime
});
record!(StarterCrewProposal { name, slots });
record!(CreateStarterCrewArgs {
    default_runtime,
    enabled_runtimes
});
record!(StartMissionOutput { mission, goal });
variant!(Subject => Self::RemoteChat { computer: Sample::sample(), session: Sample::sample() });
variant!(TurnOutcome => Self::Completed);
variant!(UnavailableReason => Self::SignIn);
record!(UpdateCrewInput {
    name,
    system_prompt_addendum
});
record!(UpdateRoleInput {
    display_name,
    runtime,
    command,
    args,
    working_dir,
    system_prompt,
    env,
    model,
    effort,
    codex_speed,
    permission_mode
});
record!(UpdateSlotInput {
    slot_handle,
    runtime_override,
    model_override,
    effort_override,
    codex_speed_override
});
record!(ClaudeAccount {
    id,
    name,
    folder,
    native
});
record!(ClaudeAuthStatus {
    logged_in,
    email,
    organization,
    plan,
    signing_in,
    sign_in_url,
    error
});
record!(ClaudeAccounts {
    accounts,
    main_id,
    active_id,
    statuses,
    sharing,
    pending_main_id
});
record!(ClaudeSessionAccount {
    account_id,
    folder,
    native,
    pinned,
    origin_folder,
    permission_mode
});
record!(ClaudeAccountSharing {
    using_main,
    own_items,
    shared_skills,
    shared_plugins
});
variant!(ClaudeAccountAction => Self::AddAndLogin { name: Sample::sample(), folder: Sample::sample(), use_main_settings: Sample::sample() });
record!(UsageSnapshot {
    runtimes,
    last_fetch_at,
    refreshing
});
record!(UsageWindow {
    name,
    used_percent,
    resets_at
});
variant!(WaitReason => Self::Approval);
record!(WindowEntry {
    label,
    subjects,
    owned_subjects,
    viewed_session_id,
    focused_at,
    focused
});
variant!(WorkDetail => Self::UsingTools);
impl Sample for files::WorktreeKind {
    fn sample() -> Self {
        Self::Linked
    }
}
record!(WorktreeSpec { branch, base });
record!(WorktreeDefaultBase {
    branch,
    main_checkout
});
variant!(WorktreeNameCheck => Self::NewBranch { base: Sample::sample(), path: Sample::sample() });
record!(WorktreeItem {
    path,
    branch,
    commit,
    kind,
    locked,
    prunable,
    managed
});
record!(WorktreeList {
    main_checkout,
    worktrees
});
record!(WorktreeCreated {
    path,
    branch,
    main_checkout,
    created
});
record!(WorktreeRemoved { path, branch });
variant!(MissingWorktreeBranchState => Self::Surviving);
variant!(WorktreeCheckout => Self::Git {
    top: Sample::sample(),
    main_checkout: Sample::sample(),
    kind: files::WorktreeKind::sample(),
    managed: Sample::sample(),
    branch: Sample::sample(),
    commit: Sample::sample(),
    missing: Sample::sample(),
    missing_branch: Sample::sample(),
    candidate_branches: Sample::sample(),
});
#[test]
fn a_full_file_index_of_the_costliest_paths_fits_a_frame() {
    for piece in ["\u{1}", "\"", "\\", "a"] {
        let path = piece.repeat(4000);
        let mut budget = files::IndexBudget::default();
        let mut paths = Vec::new();
        while budget.take(path.as_bytes()) {
            paths.push(path.clone());
        }
        let encoded = serde_json::to_vec(&paths).unwrap().len();
        assert!(encoded <= files::MAX_INDEX_BYTES, "{piece:?}: {encoded}");
        let response = Response::files_index(Ok(files::FileIndex {
            paths,
            truncated: true,
        }));
        let frame = wire::Frame::json(wire::RESPONSE, &response).unwrap();
        assert!(frame.check_size().unwrap() <= wire::MAX_FRAME, "{piece:?}");
    }
}

#[test]
fn the_index_budget_stops_at_either_limit() {
    let mut files = files::IndexBudget::new(2, 100);
    assert!(files.take(b"a") && files.take(b"b") && !files.take(b"c"));
    let mut bytes = files::IndexBudget::new(100, 8);
    assert!(bytes.take(b"aaaaa"), "five bytes, two quotes and a comma");
    assert!(!bytes.take(b""), "nothing left for an empty string's three");
}

fn round_trip<T: Serialize + DeserializeOwned + std::fmt::Debug>(value: T) {
    let bytes = serde_json::to_vec(&value).unwrap();
    let decoded: T = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(format!("{value:?}"), format!("{decoded:?}"));
}

impl Sample for MissionAddRoleInput {
    fn sample() -> Self {
        Self {
            mission_id: "mission".into(),
            role_id: "role".into(),
            handle: Some("worker-2".into()),
            runtime: Some(Runtime::Codex),
            model: Some("model".into()),
            effort: Some("high".into()),
            speed: Some(CodexSpeed::Fast),
            task: Some("tiny task".into()),
            execution_target: Some(TargetOverride::Wsl2),
        }
    }
}
impl Sample for MissionRoleChange {
    fn sample() -> Self {
        Self {
            mission_id: "mission".into(),
            handle: "worker-2".into(),
            session_id: "session".into(),
        }
    }
}
impl Sample for ExportedTemplate {
    fn sample() -> Self {
        Self {
            filename: "codex-trio.crew.toml".into(),
            toml: "version = 1\nkind = \"crew\"\n".into(),
        }
    }
}
impl Sample for TemplatePreview {
    fn sample() -> Self {
        Self::Valid(Box::new(TemplatePreviewPlan {
            version: 1,
            template: Template::Role(crate::template::StandaloneRoleTemplate {
                meta: TemplateMeta::default(),
                role: crate::template::RoleTemplate {
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: Runtime::Codex,
                    model: Some("gpt-6.2-astra".into()),
                    effort: Some("high".into()),
                    codex_speed: Some(CodexSpeed::Fast),
                    system_prompt: Some("Write code.".into()),
                },
            }),
            suggested_crew_name: None,
            planned_roles: vec![PlannedRole {
                template_handle: "coder".into(),
                planned_handle: "coder-2".into(),
                auto_suffixed: true,
                display_name: "Coder".into(),
                runtime: Runtime::Codex,
                runtime_installed: true,
                model: Some("gpt-6.2-astra".into()),
                effort: Some("high".into()),
                codex_speed: Some(CodexSpeed::Fast),
                prompt_bytes: 11,
                prompt_lines: 1,
            }],
            planned_slots: Vec::new(),
            installed_runtimes: vec![Runtime::Codex, Runtime::ClaudeCode],
        }))
    }
}
impl Sample for TemplateImportInput {
    fn sample() -> Self {
        Self {
            toml: "version = 1\nkind = \"role\"\n".into(),
            crew_name: Some("My Crew".into()),
            role_display_name: Some("Coder".into()),
            role_handle: Some("coder-2".into()),
            runtime_overrides: BTreeMap::from([("coder".into(), Runtime::ClaudeCode)]),
        }
    }
}
impl Sample for TemplateImportResult {
    fn sample() -> Self {
        Self {
            kind: TemplateKind::Crew,
            crew: Some(Crew::sample()),
            roles: vec![Role::sample()],
            slots: vec![Slot::sample()],
            uninstalled_runtimes: vec![Runtime::Pi],
        }
    }
}

impl Sample for crate::remote::PairingWindowOpen {
    fn sample() -> Self {
        Self {
            link: crate::remote::Secret(
                "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=QkJCQkJCQkJCQkJCQkJCQg&r=42".into(),
            ),
            fingerprint: "300c 9c96 03b9 2a4b 39ed".into(),
            expires_at: chrono::DateTime::from_timestamp(1_800_000_300, 0).unwrap(),
            routes: vec![crate::remote::RouteKind::Relay],
        }
    }
}

impl Sample for crate::remote::DirectEndpoint {
    fn sample() -> Self {
        Self {
            address: "192.168.1.20".into(),
            port: 41920,
        }
    }
}

impl Sample for crate::remote::DirectEndpointTestResult {
    fn sample() -> Self {
        Self::Reachable { rtt_ms: 3 }
    }
}

impl Sample for crate::remote::DirectEndpointSaveResult {
    fn sample() -> Self {
        Self::Saved {
            rtt_ms: 3,
            computer: Box::new(crate::remote::Computer::sample()),
        }
    }
}

impl Sample for crate::remote::RemoteDeviceMatch {
    fn sample() -> Self {
        Self {
            computer_id: "300c 9c96 03b9 2a4b 39ed".into(),
            device_fingerprint: "9134 2aa5 19ea 589a 15fc".into(),
        }
    }
}

impl Sample for crate::remote::RemoteDeviceMatches {
    fn sample() -> Self {
        Self {
            revision: 7,
            matches: vec![crate::remote::RemoteDeviceMatch::sample()],
        }
    }
}

impl Sample for crate::remote::RemoteRevokeResult {
    fn sample() -> Self {
        Self {
            trust: crate::remote::RemoteTrust::sample(),
            installation_blocked: true,
            tailscale_node_blocked: false,
        }
    }
}

impl Sample for crate::remote::RemoteAttachmentVariant {
    fn sample() -> Self {
        Self::Thumbnail
    }
}

impl Sample for crate::remote::RemoteAttachmentFile {
    fn sample() -> Self {
        Self {
            path: std::path::PathBuf::from("/tmp/cache/0-thumbnail"),
            media_type: Some("image/jpeg".into()),
            bytes: 1024,
        }
    }
}

variant!(SessionSendPayload => Self::Raw(SessionRawBytes(vec![0, 27, 255])));
record!(SessionSendArgs {
    caller,
    session_id,
    started_at,
    payload
});
record!(SessionSendKeyArgs {
    caller,
    session_id,
    started_at,
    key
});
variant!(SessionWriteOutcome => Self::Written);
record!(SessionWriteOutput {
    session_id,
    outcome,
    bytes_written
});

macro_rules! round_trip_api {
    ($( $name:ident($( $arg:ident: $client_ty:ty => $wire_ty:ty = $convert:block ),*) -> $out:ty [$fast:literal] => $handler:expr_2021; )*) => {
        #[test]
        fn every_request_and_success_or_error_response_crosses_json() {
            $(round_trip(Request::$name { $($arg: <$wire_ty>::sample()),* });
            round_trip(Response::$name(Ok(<$out>::sample())));
            round_trip(Response::$name(Err(ClientError::msg("daemon error 样例"))));)*
        }
    };
}
crate::daemon_api!(round_trip_api);

#[test]
fn updates_preserve_omitted_clear_and_set_fields() {
    for value in [None, Some(None), Some(Some("new model".to_owned()))] {
        let mut role = UpdateRoleInput::sample();
        role.model = value.clone();
        let decoded: UpdateRoleInput =
            serde_json::from_slice(&serde_json::to_vec(&role).unwrap()).unwrap();
        assert_eq!(decoded.model, value);
        let mut slot = UpdateSlotInput::sample();
        slot.model_override = value.clone();
        let decoded: UpdateSlotInput =
            serde_json::from_slice(&serde_json::to_vec(&slot).unwrap()).unwrap();
        assert_eq!(decoded.model_override, value);
    }
    round_trip(ClientEvent::sample());
}

impl<A: Sample, B: Sample, C: Sample> Sample for (A, B, C) {
    fn sample() -> Self {
        (A::sample(), B::sample(), C::sample())
    }
}
record!(ClientEvent { name, payload });

record!(DeliveryHold { count, reason });
impl Sample for DeliveryReason {
    fn sample() -> Self {
        Self::InferredDraft {
            action: String::sample(),
        }
    }
}

record!(TerminalMetadata {
    delivery,
    title,
    live_cwd,
    link_cwd,
    cols,
    rows,
    controller
});

impl Sample for TerminalController {
    fn sample() -> Self {
        Self::Desktop
    }
}
impl Sample for InputEvent {
    fn sample() -> Self {
        Self::Paste {
            text: String::sample(),
        }
    }
}
impl Sample for TerminalPalette {
    fn sample() -> Self {
        Self {
            background: [1, 2, 3],
            foreground: [4, 5, 6],
            cursor: [7, 8, 9],
            cursor_accent: [10, 11, 12],
            selection: [13, 14, 15],
            ansi: [[16, 17, 18]; 16],
        }
    }
}

#[test]
fn remote_pairing_requests_redact_debug_and_status_contains_no_secret() {
    let secret = "QkJCQkJCQkJCQkJCQkJCQg";
    let uri = format!("runner://pair?v=1&fp=300c9c9603b92a4b39ed&k={secret}&r=42");
    let request = Request::remote_pair_link {
        link: crate::remote::Secret(uri.clone()),
    };
    assert!(!format!("{request:?}").contains(secret));
    assert!(format!("{request:?}").contains("[redacted]"));
    let opened = crate::remote::PairingWindowOpen {
        link: crate::remote::Secret(uri),
        fingerprint: "300c 9c96 03b9 2a4b 39ed".into(),
        expires_at: chrono::Utc::now() + chrono::Duration::seconds(300),
        routes: vec![crate::remote::RouteKind::Relay],
    };
    let open_response = Response::remote_pair_open(Ok(opened.clone()));
    assert!(!format!("{open_response:?}").contains(secret));
    assert!(format!("{open_response:?}").contains("[redacted]"));
    let status = crate::remote::RemoteStatus {
        pairing_window: crate::remote::PairingWindowStatus::Open {
            expires_at: opened.expires_at,
            routes: opened.routes,
        },
        ..Default::default()
    };
    assert!(!serde_json::to_string(&status).unwrap().contains(secret));
    assert!(Request::remote_trust {}.is_fast());
    assert!(!request.is_fast());
    assert!(!Request::remote_pair_open {}.is_fast());
    assert!(!Request::remote_pair_close {}.is_fast());

    let pin = "001234567890";
    let set_pin = Request::remote_set_pin {
        pin: crate::remote::Secret(pin.into()),
    };
    let pair_pin = Request::remote_pair {
        computer: "300c 9c96 03b9 2a4b 39ed".into(),
        pin: crate::remote::Secret(pin.into()),
    };
    for req in [&set_pin, &pair_pin] {
        assert!(!format!("{req:?}").contains(pin));
        assert!(format!("{req:?}").contains("[redacted]"));
        assert!(!req.is_fast());
    }
    let trust = crate::remote::RemoteTrust {
        pin_set: true,
        ..Default::default()
    };
    let response = Response::remote_set_pin(Ok(trust));
    assert!(!serde_json::to_string(&response).unwrap().contains(pin));
    assert!(!Request::remote_unlock_pin {}.is_fast());

    // MagicDNS pairing RPCs keep handles, hostnames, and owner details out of Debug output.
    let probe_secret = "probe-ref-canary";
    let review_secret = "review-handle-canary";
    let host_canary = "secret-box.tail9999.ts.net";
    let owner_canary = "alice@example.com";
    let set_admission = Request::remote_set_tailscale_admission {
        enable_listener: true,
        allow_my_devices: true,
        port: None,
        probe_ref: Some(crate::remote::Secret(probe_secret.into())),
    };
    let preview_req = Request::remote_tailscale_preview {
        input: crate::remote::Secret(host_canary.into()),
        attempt_id: 7,
    };
    let confirm_req = Request::remote_tailscale_confirm {
        review_handle: crate::remote::Secret(review_secret.into()),
        attempt_id: 7,
    };
    assert!(!format!("{set_admission:?}").contains(probe_secret));
    assert!(!format!("{preview_req:?}").contains(host_canary));
    assert!(!format!("{confirm_req:?}").contains(review_secret));
    assert!(!set_admission.is_fast());
    assert!(!preview_req.is_fast());
    assert!(!confirm_req.is_fast());
    assert!(!Request::remote_tailscale_probe {}.is_fast());
    assert!(!Request::remote_disable_tailscale_admission {}.is_fast());
    assert!(Request::remote_tailscale_cancel { attempt_id: 7 }.is_fast());
    let probe_resp = Response::remote_tailscale_probe(Ok(crate::remote::TailscaleAdmissionProbe {
        listener_enabled: false,
        direct_port: crate::remote::DEFAULT_DIRECT_PORT,
        first_use_suggestion: true,
        saved_allowed: false,
        effective: crate::remote::TailscaleAdmissionStatus::default(),
        verified_owner: Some(crate::remote::TailscaleVerifiedOwnerInfo {
            display_name: "Alice".into(),
            login_name: Some(owner_canary.into()),
            magic_dns_name: Some(host_canary.into()),
            probe_ref: crate::remote::Secret(probe_secret.into()),
        }),
        unavailable_reason: None,
        unavailable_message: None,
    }));
    let probe_dbg = format!("{probe_resp:?}");
    assert!(!probe_dbg.contains(probe_secret));
    assert!(!probe_dbg.contains(owner_canary));
    assert!(!probe_dbg.contains(host_canary));
    let preview_resp =
        Response::remote_tailscale_preview(Ok(crate::remote::MagicDnsPreviewResult::Review {
            review_handle: crate::remote::Secret(review_secret.into()),
            host_name: "Secret Mac".into(),
            destination_host: host_canary.into(),
            port: 41920,
            fingerprint: "1111 2222 3333 4444 5555".into(),
            platform: "macos".into(),
            runner_version: "0.23.1".into(),
        }));
    let preview_dbg = format!("{preview_resp:?}");
    assert!(!preview_dbg.contains(review_secret));
    assert!(!preview_dbg.contains(host_canary));
    assert!(!preview_dbg.contains("Secret Mac"));
}

#[test]
fn an_interrupted_summary_decodes_on_builds_that_predate_the_phase() {
    #[derive(serde::Deserialize, Debug, PartialEq)]
    #[serde(rename_all = "snake_case")]
    enum OldPhase {
        NeedsYou,
        Failed,
        Working,
        Settled,
        Ended,
    }
    #[derive(serde::Deserialize)]
    struct OldSummary {
        #[serde(default)]
        phase: Option<OldPhase>,
    }
    let mut summary = MissionSummary::sample();
    summary.phase = Some(MissionPhase::Interrupted);
    let wire = serde_json::to_value(&summary).unwrap();
    assert_eq!(wire["phase"], "working");
    assert_eq!(wire["interrupted"], true);
    let old: OldSummary = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(old.phase, Some(OldPhase::Working));
    let new: MissionSummary = serde_json::from_value(wire).unwrap();
    assert_eq!(new.phase, Some(MissionPhase::Interrupted));

    summary.phase = Some(MissionPhase::Settled);
    let wire = serde_json::to_value(&summary).unwrap();
    assert!(wire.get("interrupted").is_none());
    let new: MissionSummary = serde_json::from_value(wire).unwrap();
    assert_eq!(new.phase, Some(MissionPhase::Settled));

    let mut wire = serde_json::to_value(&summary).unwrap();
    wire.as_object_mut().unwrap().remove("phase");
    let older_daemon: MissionSummary = serde_json::from_value(wire).unwrap();
    assert_eq!(older_daemon.phase, None);

    let future: MissionPhase = serde_json::from_value(serde_json::json!("paused")).unwrap();
    assert_eq!(future, MissionPhase::Unknown);
    let mut status = AgentStatus::sample();
    status.interrupted_since = None;
    assert!(serde_json::to_value(&status)
        .unwrap()
        .get("interrupted_since")
        .is_none());
}
impl Sample for files::FilesSubject {
    fn sample() -> Self {
        Self::Mission("mission 样例".into())
    }
}
impl Sample for files::FilesRootOutcome {
    fn sample() -> Self {
        Self::Root(files::FilesRoot {
            path: PathBuf::sample(),
            name: String::sample(),
            git: Some(files::GitCheckout {
                top: PathBuf::sample(),
                worktree: files::WorktreeKind::Linked,
                branch: Some("feat/634".into()),
                commit: None,
                worktrees: Sample::sample(),
            }),
            cwd: Some("src/deep".into()),
            source: files::FilesRootSource::Saved,
            own_checkout_top: Some(PathBuf::sample()),
            removed_checkout: Some("feat/1345".into()),
        })
    }
}
impl Sample for files::DirEntry {
    fn sample() -> Self {
        Self {
            name: String::sample(),
            kind: files::EntryKind::Symlink,
            ignored: true,
            size: Some(7),
        }
    }
}
impl Sample for files::GitStatus {
    fn sample() -> Self {
        Self::new(
            vec![files::StatusEntry {
                path: "new 名.rs".into(),
                status: files::FileStatus::Renamed {
                    from: "old\nname.rs".into(),
                },
            }],
            vec!["target/".into()],
        )
    }
}
impl Sample for files::WorktreeEntry {
    fn sample() -> Self {
        Self {
            path: PathBuf::sample(),
            branch: None,
            commit: Some("0123456".into()),
            kind: files::WorktreeKind::Main,
            locked: true,
            prunable: true,
            uncommitted: Some(2),
        }
    }
}
impl Sample for files::FileIndex {
    fn sample() -> Self {
        Self {
            paths: vec!["src/样例.rs".into()],
            truncated: true,
        }
    }
}
impl Sample for files::FileStamp {
    fn sample() -> Self {
        Self {
            size: 3,
            modified: Some(Sample::sample()),
        }
    }
}
impl Sample for files::FileContent {
    fn sample() -> Self {
        Self::Text {
            bytes: crate::companion::TerminalBytes(vec![0, 255, 10]),
            size: 3,
            modified: Some(Sample::sample()),
        }
    }
}

impl Sample for changes::ChangesTarget {
    fn sample() -> Self {
        Self::Commit("abc1234".into())
    }
}
impl Sample for changes::CommitSummary {
    fn sample() -> Self {
        Self {
            id: Sample::sample(),
            short_id: Sample::sample(),
            subject: Sample::sample(),
            author: Sample::sample(),
            date: Sample::sample(),
            parent_count: Sample::sample(),
        }
    }
}
impl Sample for changes::ChangesCommits {
    fn sample() -> Self {
        Self {
            checkout_top: Sample::sample(),
            branch: Sample::sample(),
            head_commit: Sample::sample(),
            base: Sample::sample(),
            auto_base: Some("origin/main".into()),
            base_missing: true,
            commits: Sample::sample(),
            total: Sample::sample(),
            worktrees: Sample::sample(),
        }
    }
}
impl Sample for changes::RemoteBranches {
    fn sample() -> Self {
        Self {
            remote: "origin".into(),
            branches: vec!["origin/main".into(), "origin/feat/1345".into()],
        }
    }
}
impl Sample for changes::ChangesBranches {
    fn sample() -> Self {
        Self {
            local: vec!["main".into(), "feat/1345".into()],
            remotes: Sample::sample(),
            upstream: Some("refs/remotes/origin/feat/1345".into()),
        }
    }
}
impl Sample for changes::DiffCounts {
    fn sample() -> Self {
        Self::Lines {
            added: 3,
            removed: 1,
        }
    }
}
impl Sample for changes::ChangedFile {
    fn sample() -> Self {
        Self {
            path: "src/样例.rs".into(),
            status: files::FileStatus::Renamed {
                from: "src/旧.rs".into(),
            },
            counts: Sample::sample(),
            old_blob_id: Sample::sample(),
            new_blob_id: Sample::sample(),
            viewed: true,
            changed_since_viewed: false,
        }
    }
}
impl Sample for changes::ChangesTotals {
    fn sample() -> Self {
        Self {
            files: 1,
            viewed: 1,
            added: 3,
            removed: 1,
        }
    }
}
impl Sample for changes::ChangesFiles {
    fn sample() -> Self {
        Self {
            checkout_top: Sample::sample(),
            files: Sample::sample(),
            totals: Sample::sample(),
        }
    }
}
impl Sample for changes::ChangesSnapshot {
    fn sample() -> Self {
        Self {
            commits: Sample::sample(),
            uncommitted: Some(Sample::sample()),
            branch: Some(Sample::sample()),
            commit_files: vec![("deadbeef".into(), Sample::sample())],
        }
    }
}
impl Sample for changes::ModeChange {
    fn sample() -> Self {
        Self {
            old: "100644".into(),
            new: "100755".into(),
        }
    }
}
impl Sample for changes::DiffOp {
    fn sample() -> Self {
        Self::Added { count: 2 }
    }
}
impl Sample for changes::DiffHunk {
    fn sample() -> Self {
        Self {
            header: "@@ -1,2 +1,4 @@ fn demo()".into(),
            old_start: 1,
            old_lines: 2,
            new_start: 1,
            new_lines: 4,
            ops: vec![
                changes::DiffOp::Context { count: 1 },
                changes::DiffOp::Removed { count: 1 },
                changes::DiffOp::Added { count: 3 },
            ],
        }
    }
}
impl Sample for changes::DiffBody {
    fn sample() -> Self {
        Self::Text {
            old: crate::companion::TerminalBytes(b"old\n".to_vec()),
            new: crate::companion::TerminalBytes(b"new\n".to_vec()),
            hunks: Sample::sample(),
        }
    }
}
impl Sample for changes::ChangesDiff {
    fn sample() -> Self {
        Self {
            path: "src/样例.rs".into(),
            status: files::FileStatus::Renamed {
                from: "src/旧.rs".into(),
            },
            counts: Sample::sample(),
            old_blob_id: Sample::sample(),
            new_blob_id: Sample::sample(),
            mode_change: Sample::sample(),
            conflicted: false,
            viewed: true,
            changed_since_viewed: false,
            has_head: true,
            branch: Some("feat/x".into()),
            resolved_base: Some("origin/main".into()),
            body: Sample::sample(),
        }
    }
}
impl Sample for changes::ChangesViewed {
    fn sample() -> Self {
        Self {
            checkout_top: Sample::sample(),
            path: "src/样例.rs".into(),
            old_blob_id: Sample::sample(),
            new_blob_id: Sample::sample(),
            viewed: true,
        }
    }
}

#[test]
fn changes_variants_cross_json() {
    round_trip(changes::ChangesTarget::Uncommitted);
    round_trip(changes::ChangesTarget::Branch);
    round_trip(changes::ChangesTarget::Commit("deadbeef".into()));
    round_trip(changes::DiffCounts::Binary);
    round_trip(changes::DiffBody::Binary {
        old_size: Some(12),
        new_size: None,
        old: None,
        new: None,
    });
    round_trip(changes::DiffBody::Binary {
        old_size: Some(4),
        new_size: Some(5),
        old: Some(crate::companion::TerminalBytes(vec![1, 2, 3, 4])),
        new: Some(crate::companion::TerminalBytes(vec![5, 6, 7, 8, 9])),
    });
    let binary_without_bytes = serde_json::to_value(changes::DiffBody::Binary {
        old_size: Some(12),
        new_size: Some(24),
        old: None,
        new: None,
    })
    .unwrap();
    assert!(binary_without_bytes.get("old").is_none());
    assert!(binary_without_bytes.get("new").is_none());
    let legacy_binary: changes::DiffBody = serde_json::from_value(serde_json::json!({
        "kind": "binary",
        "old_size": 12,
        "new_size": 24
    }))
    .unwrap();
    assert_eq!(
        legacy_binary,
        changes::DiffBody::Binary {
            old_size: Some(12),
            new_size: Some(24),
            old: None,
            new: None,
        }
    );
    round_trip(changes::DiffBody::TooLarge {
        old_size: Some(11_000_000),
        new_size: Some(20),
    });
    round_trip(changes::DiffBody::ModeOnly {
        old_mode: "100644".into(),
        new_mode: "100755".into(),
    });
    round_trip(changes::DiffBody::Submodule {
        old_commit: Some("abc".into()),
        new_commit: Some("def".into()),
    });
    round_trip(changes::ChangesViewed::sample());
    round_trip(changes::ChangesBranches::sample());

    let legacy_commits_req: Request = serde_json::from_value(serde_json::json!({
        "changes_commits": { "root": "/repo" }
    }))
    .unwrap();
    assert!(matches!(
        legacy_commits_req,
        Request::changes_commits { base: None, .. }
    ));
    let legacy_files_req: Request = serde_json::from_value(serde_json::json!({
        "changes_files": { "root": "/repo", "target": { "kind": "branch" } }
    }))
    .unwrap();
    assert!(matches!(
        legacy_files_req,
        Request::changes_files { base: None, .. }
    ));
    let legacy_diff_req: Request = serde_json::from_value(serde_json::json!({
        "changes_diff": { "root": "/repo", "target": { "kind": "branch" }, "path": "a.rs" }
    }))
    .unwrap();
    assert!(matches!(
        legacy_diff_req,
        Request::changes_diff {
            base: None,
            want_bytes: None,
            ..
        }
    ));

    let legacy_commits: changes::ChangesCommits = serde_json::from_value(serde_json::json!({
        "checkout_top": "/repo",
        "branch": "main",
        "head_commit": "abc1234",
        "base": "origin/main",
        "commits": [],
        "total": 0
    }))
    .unwrap();
    assert_eq!(legacy_commits.auto_base, None);
    assert!(!legacy_commits.base_missing);
    assert!(legacy_commits.worktrees.is_empty());

    let legacy_worktree: files::WorktreeEntry = serde_json::from_value(serde_json::json!({
        "path": "/repo",
        "branch": "main",
        "commit": "abc1234",
        "kind": "main",
        "locked": false,
        "prunable": false
    }))
    .unwrap();
    assert_eq!(legacy_worktree.uncommitted, None);

    let legacy_root: files::FilesRoot = serde_json::from_value(serde_json::json!({
        "path": "/repo",
        "name": "repo",
        "git": {
            "top": "/repo",
            "worktree": "main",
            "branch": "main",
            "commit": "abc1234"
        },
        "cwd": null,
        "source": "own"
    }))
    .unwrap();
    assert_eq!(legacy_root.own_checkout_top, None);
    assert_eq!(legacy_root.removed_checkout, None);
    assert!(legacy_root.git.unwrap().worktrees.is_empty());
}

impl Sample for RuntimeLaunchOptions {
    fn sample() -> Self {
        Self {
            custom_flags: "--search".into(),
            ..Self::default()
        }
    }
}

variant!(RuntimeLaunchOption => Self::Bypass);
record!(RuntimeCustomFlagsResponse { status, warning });
record!(RuntimeCommandPreview {
    lines,
    custom_flags_warning
});
record!(RuntimeCommandLine {
    command,
    note,
    option
});

variant!(RuntimeCommandNote => Self::ActiveAccount { name: "Work".into() });

#[test]
fn optional_catalog_account_preserves_older_requests() {
    let request = Request::skill_catalogs {
        account_id: Some("work".into()),
    };
    round_trip(request);
    let legacy: Request = serde_json::from_value(serde_json::json!({"skill_catalogs":{}})).unwrap();
    assert!(matches!(
        legacy,
        Request::skill_catalogs { account_id: None }
    ));
    round_trip(Request::usage_set_interval { seconds: 1800 });
    round_trip(Request::usage_set_sidebar {
        runtimes: vec![Runtime::Codex],
    });
    let old_options: RuntimeLaunchOptions = serde_json::from_value(serde_json::json!({
        "bypass": true,
        "remote_plugin_catalog": false,
        "status_hooks": true
    }))
    .unwrap();
    assert_eq!(old_options.custom_flags, "");
    assert!(old_options.bypass);
    assert!(!old_options.remote_plugin_catalog);
    assert!(!old_options.tui_workspace);
    let mut options = RuntimeLaunchOptions::default();
    assert!(!options.tui_workspace);
    assert!(!options.get(RuntimeLaunchOption::TuiWorkspace));
    options.set(RuntimeLaunchOption::TuiWorkspace, true);
    assert!(options.tui_workspace);
    assert!(options.get(RuntimeLaunchOption::TuiWorkspace));
    round_trip(options);
    round_trip(RuntimeLaunchOption::TuiWorkspace);
    round_trip(RuntimeCommandNote::TuiWorkspaceOff);
    for runtime in Runtime::ALL {
        assert_eq!(
            RuntimeLaunchOption::TuiWorkspace.supported(runtime),
            runtime == Runtime::Codex,
            "{runtime:?}"
        );
    }
    let old_preview: RuntimeCommandPreview =
        serde_json::from_value(serde_json::json!({"lines": []})).unwrap();
    assert_eq!(old_preview.custom_flags_warning, None);
    let old_response: RuntimeCustomFlagsResponse = serde_json::from_value(serde_json::json!({
        "status": serde_json::to_value(RuntimeStatusResponse::sample()).unwrap()
    }))
    .unwrap();
    assert_eq!(old_response.warning, None);
}
variant!(RuntimeUpdateState => Self::Running);
record!(RuntimeUpdateTask {
    install_command,
    id,
    runtime,
    kind,
    from_version,
    to_version,
    state,
    step,
    message,
    exit_code,
    installed_version,
    running_sessions
});

#[test]
fn onboarding_and_install_protocol_fields_default_on_older_payloads() {
    let legacy_task: RuntimeUpdateTask = serde_json::from_value(serde_json::json!({
        "id": "task-1",
        "runtime": "codex",
        "from_version": "0.1.0",
        "to_version": "0.2.0",
        "state": "running",
        "step": "Updating",
        "message": null,
        "exit_code": null,
        "installed_version": null,
        "running_sessions": 0
    }))
    .unwrap();
    assert_eq!(legacy_task.kind, RuntimeTaskKind::Update);

    let legacy_status: RuntimeStatusResponse = serde_json::from_value(serde_json::json!({
        "shell": ShellDiscoveryStatus::sample(),
        "runtimes": [{
            "name": "claude-code",
            "display_name": "Claude Code",
            "command": "claude",
            "default_model": null,
            "default_effort": null,
            "detected_path": null,
            "override_path": null,
            "effective_command": null,
            "effective_source": null,
            "state": "not_found",
            "invalid_reason": null,
            "installed_version": null,
            "available_version": null
        }]
    }))
    .unwrap();
    assert!(!legacy_status.npm_available);
    assert!(!legacy_status.runtimes[0].can_install);
    assert!(legacy_status.runtimes[0].install_command.is_none());
    assert!(legacy_status.runtimes[0].install_missing_tool.is_none());
    assert!(legacy_task.install_command.is_none());
    assert_eq!(
        legacy_status.runtimes[0].sign_in,
        RuntimeSignInStatus::Unknown
    );

    let legacy_direct: StartDirectSessionArgs =
        serde_json::from_value(serde_json::json!({"runtime": "codex"})).unwrap();
    assert_eq!(legacy_direct.scope, None);
    assert_eq!(legacy_direct.worktree, None);
    assert_eq!(legacy_direct.cols, None);
    assert_eq!(legacy_direct.rows, None);
    assert_eq!(legacy_direct.initial_prompt, None);

    let legacy_mission_input: StartMissionInput = serde_json::from_value(serde_json::json!({
        "crew_id": "c1",
        "title": "legacy mission"
    }))
    .unwrap();
    assert_eq!(legacy_mission_input.worktree, None);
    assert_eq!(MissionStart::from(legacy_mission_input).worktree, None);

    let legacy_shell: Request = serde_json::from_value(serde_json::json!({
        "session_start_shell_in": {
            "scope": "Infer",
            "cwd": null,
            "cols": null,
            "rows": null
        }
    }))
    .unwrap();
    assert!(matches!(
        legacy_shell,
        Request::session_start_shell_in { worktree: None, .. }
    ));

    let legacy_session_unarchive: Request = serde_json::from_value(serde_json::json!({
        "session_unarchive": { "session_id": "s1" }
    }))
    .unwrap();
    assert!(matches!(
        legacy_session_unarchive,
        Request::session_unarchive {
            restore_in_main: None,
            ..
        }
    ));

    let legacy_mission_unarchive: Request = serde_json::from_value(serde_json::json!({
        "mission_unarchive": { "id": "m1" }
    }))
    .unwrap();
    assert!(matches!(
        legacy_mission_unarchive,
        Request::mission_unarchive {
            restore_in_main: None,
            ..
        }
    ));

    let legacy_mission_unarchive_impl: Request = serde_json::from_value(serde_json::json!({
        "mission_unarchive_impl": { "id": "m1" }
    }))
    .unwrap();
    assert!(matches!(
        legacy_mission_unarchive_impl,
        Request::mission_unarchive_impl {
            restore_in_main: None,
            ..
        }
    ));

    let legacy_session_resume: Request = serde_json::from_value(serde_json::json!({
        "session_resume": { "session_id": "s1", "cols": 80, "rows": 24 }
    }))
    .unwrap();
    assert!(matches!(
        legacy_session_resume,
        Request::session_resume {
            restore_in_main: None,
            ..
        }
    ));

    round_trip(Request::session_unarchive {
        session_id: "s1".into(),
        restore_in_main: Some(true),
    });
    round_trip(Request::mission_unarchive {
        id: "m1".into(),
        restore_in_main: Some(true),
    });
    round_trip(Request::mission_unarchive_impl {
        id: "m1".into(),
        restore_in_main: Some(true),
    });
    round_trip(Request::session_resume {
        session_id: "s1".into(),
        cols: Some(80),
        rows: Some(24),
        restore_in_main: Some(true),
    });
}

#[test]
fn window_subjects_preserve_adjacently_tagged_shapes_across_local_and_remote_variants() {
    for (subject, expected) in [
        (
            Subject::Mission("m1".into()),
            serde_json::json!({"type": "Mission", "value": "m1"}),
        ),
        (
            Subject::DirectChat("s1".into()),
            serde_json::json!({"type": "DirectChat", "value": "s1"}),
        ),
        (
            Subject::RemoteChat {
                computer: "host-a".into(),
                session: "s1".into(),
            },
            serde_json::json!({
                "type": "RemoteChat",
                "value": {"computer": "host-a", "session": "s1"}
            }),
        ),
        (
            Subject::RemoteMission {
                computer: "host-a".into(),
                mission: "m1".into(),
            },
            serde_json::json!({
                "type": "RemoteMission",
                "value": {"computer": "host-a", "mission": "m1"}
            }),
        ),
    ] {
        assert_eq!(serde_json::to_value(&subject).unwrap(), expected);
        round_trip(subject);
    }

    round_trip(TerminalController::HostDesktop);
    assert_eq!(
        serde_json::to_value(&TerminalController::HostDesktop).unwrap(),
        serde_json::json!({"kind": "hostDesktop"})
    );

    let legacy_remote: crate::remote::RemoteTerminal = serde_json::from_value(serde_json::json!({
        "computer": "host-a",
        "session": "s1",
        "cols": 80,
        "rows": 24,
        "take_control": false
    }))
    .unwrap();
    assert!(!legacy_remote.passive);

    let legacy_entry: WindowEntry = serde_json::from_value(serde_json::json!({
        "label": "main",
        "subjects": [{"type": "Mission", "value": "m1"}],
        "focused_at": "2026-12-23T00:00:00Z",
        "focused": true
    }))
    .unwrap();
    assert!(legacy_entry.owned_subjects.is_empty());
}

#[test]
fn session_row_round_trips_and_defaults_missing_model_and_effort() {
    let mut full = SessionRow::sample();
    full.agent_model = Some("gpt-6-astra".into());
    full.agent_effort = Some("xhigh".into());
    round_trip(full.clone());

    let mut value = serde_json::to_value(&full).unwrap();
    let object = value.as_object_mut().unwrap();
    assert_eq!(object["agent_model"], "gpt-6-astra");
    assert_eq!(object["agent_effort"], "xhigh");
    object.remove("agent_model");
    object.remove("agent_effort");
    let decoded: SessionRow = serde_json::from_value(value).unwrap();
    assert_eq!(decoded.agent_model, None);
    assert_eq!(decoded.agent_effort, None);
    assert_eq!(decoded.runtime, full.runtime);
    assert_eq!(decoded.handle, full.handle);

    let mut unset = full;
    unset.agent_model = None;
    unset.agent_effort = None;
    let unset_value = serde_json::to_value(&unset).unwrap();
    let unset_object = unset_value.as_object().unwrap();
    assert!(unset_object.get("agent_model").is_none());
    assert!(unset_object.get("agent_effort").is_none());
    let decoded_unset: SessionRow = serde_json::from_value(unset_value).unwrap();
    assert_eq!(decoded_unset.agent_model, None);
    assert_eq!(decoded_unset.agent_effort, None);
}

#[test]
fn project_row_cwd_is_optional_and_normalizes_blank_to_none() {
    for raw in [
        serde_json::json!({"id":"p1","name":"Research","cwd":null,"position":0,"created_at":"2026-12-04T00:00:00Z"}),
        serde_json::json!({"id":"p1","name":"Research","position":0,"created_at":"2026-12-04T00:00:00Z"}),
        serde_json::json!({"id":"p1","name":"Research","cwd":"","position":0,"created_at":"2026-12-04T00:00:00Z"}),
        serde_json::json!({"id":"p1","name":"Research","cwd":"   ","position":0,"created_at":"2026-12-04T00:00:00Z"}),
    ] {
        let row: ProjectRow = serde_json::from_value(raw).unwrap();
        assert_eq!(row.cwd, None);
    }
    let bound: ProjectRow = serde_json::from_value(serde_json::json!({
        "id": "p2",
        "name": "Runner",
        "cwd": "  /tmp/runner  ",
        "position": 1,
        "created_at": "2026-12-04T00:00:00Z"
    }))
    .unwrap();
    assert_eq!(bound.cwd.as_deref(), Some("/tmp/runner"));
    round_trip(bound);
    round_trip(Request::project_create {
        name: "Research".into(),
        cwd: None,
    });
    round_trip(Request::project_update_checked {
        id: "p1".into(),
        name: Some("Research".into()),
        cwd: ProjectCwdUpdate::Set("/tmp/research".into()),
    });
    round_trip(Request::project_update_checked {
        id: "p1".into(),
        name: Some("Renamed".into()),
        cwd: ProjectCwdUpdate::Keep,
    });
    round_trip(Request::project_update_checked {
        id: "p1".into(),
        name: None,
        cwd: ProjectCwdUpdate::Clear,
    });
    round_trip(Request::project_delete_checked {
        id: "p1".into(),
        force: false,
        keep_members: Some(true),
    });
    round_trip(Request::project_delete {
        id: "p1".into(),
        keep_members: Some(true),
    });
    round_trip(Request::project_delete_keep_members { id: "p1".into() });
}

#[test]
fn project_delete_keep_members_uses_a_distinct_wire_op_rejected_by_legacy_daemons() {
    // Mirrors the pre-#1590 daemon Request decoder, which only knew the archive
    // variants `project_delete` and `project_delete_checked` and ignored unknown fields.
    #[derive(Debug, serde::Deserialize)]
    #[allow(non_camel_case_types, dead_code)]
    enum LegacyProjectDeleteRequest {
        project_delete { id: String },
        project_delete_checked { id: String, force: bool },
    }

    let keep_wire =
        serde_json::to_string(&Request::project_delete_keep_members { id: "p1".into() }).unwrap();
    assert!(
        serde_json::from_str::<LegacyProjectDeleteRequest>(&keep_wire).is_err(),
        "an older runnerd must reject keep-members delete instead of running archive delete: {keep_wire}"
    );

    let archive_wire = serde_json::to_string(&Request::project_delete_checked {
        id: "p1".into(),
        force: false,
        keep_members: None,
    })
    .unwrap();
    assert!(serde_json::from_str::<LegacyProjectDeleteRequest>(&archive_wire).is_ok());

    // Incoming requests on the new daemon still decode the optional `keep_members` flag
    // on both `project_delete` and `project_delete_checked`, and default omitted to None.
    match serde_json::from_str::<Request>(
        r#"{"project_delete_checked":{"id":"p1","force":false,"keep_members":true}}"#,
    )
    .unwrap()
    {
        Request::project_delete_checked {
            id,
            force,
            keep_members,
        } => {
            assert_eq!(id, "p1");
            assert!(!force);
            assert_eq!(keep_members, Some(true));
        }
        other => panic!("unexpected variant: {other:?}"),
    }
    match serde_json::from_str::<Request>(r#"{"project_delete":{"id":"p1","keep_members":true}}"#)
        .unwrap()
    {
        Request::project_delete { id, keep_members } => {
            assert_eq!(id, "p1");
            assert_eq!(keep_members, Some(true));
        }
        other => panic!("unexpected variant: {other:?}"),
    }
    match serde_json::from_str::<Request>(r#"{"project_delete_checked":{"id":"p1","force":false}}"#)
        .unwrap()
    {
        Request::project_delete_checked {
            id,
            force,
            keep_members,
        } => {
            assert_eq!(id, "p1");
            assert!(!force);
            assert_eq!(keep_members, None);
        }
        other => panic!("unexpected variant: {other:?}"),
    }
}

#[test]
fn remote_import_computer_routes_serializes_only_fingerprint_and_endpoints_without_secret() {
    let request = Request::remote_import_computer_routes {
        computer: "300c 9c96 03b9 2a4b 39ed".into(),
        fingerprint: "300c 9c96 03b9 2a4b 39ed".into(),
        lan: Some(crate::remote::DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        }),
        tailscale: Some(crate::remote::DirectEndpoint {
            address: "mac-studio.tail1a2b.ts.net".into(),
            port: 41920,
        }),
    };
    let value = serde_json::to_value(&request).unwrap();
    let fields = value["remote_import_computer_routes"].as_object().unwrap();
    assert_eq!(fields.len(), 4);
    assert!(fields.contains_key("computer"));
    assert!(fields.contains_key("fingerprint"));
    assert!(fields.contains_key("lan"));
    assert!(fields.contains_key("tailscale"));
    let json = serde_json::to_string(&request).unwrap();
    assert!(!json.contains("link"));
    assert!(!json.contains("secret"));
    assert!(!json.contains("k="));
    assert!(!json.contains("runner://"));
}

#[test]
fn execution_target_override_uses_distinct_wire_ops_rejected_by_legacy_daemons() {
    // Mirrors the pre-#988 daemon Request decoder, which only knew the legacy
    // variants without `execution_target` and ignored unknown JSON fields.
    #[derive(Debug, serde::Deserialize)]
    #[allow(non_camel_case_types, dead_code)]
    enum LegacyLaunchRequest {
        session_start_chat { args: serde_json::Value },
        mission_add_role { input: serde_json::Value },
    }

    let chat_with_target = serde_json::to_string(&Request::session_start_chat_with_target {
        args: StartDirectSessionArgs {
            runtime: Some(Runtime::Codex),
            execution_target: Some(crate::wsl_paths::TargetOverride::Wsl2),
            ..Default::default()
        },
    })
    .unwrap();
    assert!(
        serde_json::from_str::<LegacyLaunchRequest>(&chat_with_target).is_err(),
        "an older runnerd must reject --target overrides instead of launching natively: {chat_with_target}"
    );

    let chat_legacy = serde_json::to_string(&Request::session_start_chat {
        args: StartDirectSessionArgs {
            runtime: Some(Runtime::Codex),
            ..Default::default()
        },
    })
    .unwrap();
    assert!(serde_json::from_str::<LegacyLaunchRequest>(&chat_legacy).is_ok());

    let add_role_with_target = serde_json::to_string(&Request::mission_add_role_with_target {
        input: MissionAddRoleInput {
            mission_id: "m1".into(),
            role_id: "r1".into(),
            handle: None,
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            task: None,
            execution_target: Some(crate::wsl_paths::TargetOverride::Wsl2),
        },
    })
    .unwrap();
    assert!(
        serde_json::from_str::<LegacyLaunchRequest>(&add_role_with_target).is_err(),
        "an older runnerd must reject mission add-role --target overrides instead of launching natively: {add_role_with_target}"
    );

    let add_role_legacy = serde_json::to_string(&Request::mission_add_role {
        input: MissionAddRoleInput {
            mission_id: "m1".into(),
            role_id: "r1".into(),
            handle: None,
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            task: None,
            execution_target: None,
        },
    })
    .unwrap();
    assert!(serde_json::from_str::<LegacyLaunchRequest>(&add_role_legacy).is_ok());

    // #1797: `session_start_scoped` is a distinct wire op so an older daemon rejects
    // it cleanly (including with explicit `--target`) instead of falling back.
    let scoped_start = serde_json::to_string(&Request::session_start_scoped {
        args: ScopedSessionStartArgs {
            caller: SessionCaller::Operator { session_id: None },
            target: ScopedSessionStartTarget::Runtime {
                runtime: Runtime::Codex,
                model: None,
                effort: None,
                speed: None,
                initial_prompt: None,
                execution_target: Some(crate::wsl_paths::TargetOverride::Wsl2),
            },
            project_id: None,
            cwd: Some("/tmp/repo".into()),
            worktree: None,
            scope: None,
            cols: None,
            rows: None,
        },
    })
    .unwrap();
    assert!(
        serde_json::from_str::<LegacyLaunchRequest>(&scoped_start).is_err(),
        "an older runnerd must reject session_start_scoped: {scoped_start}"
    );
}

#[test]
fn session_list_scoped_v2_and_legacy_skew_roundtrip_cleanly() {
    // Mirrors a pre-#1797 daemon decoder that only knows legacy `session_list_scoped`
    // and ignores unknown filter fields like `kind` and `archived`.
    #[derive(Debug, serde::Deserialize)]
    #[allow(non_camel_case_types, dead_code)]
    enum LegacyScopedListRequest {
        session_list_scoped {
            caller: serde_json::Value,
            filter: serde_json::Value,
        },
    }

    // Mirrors a pre-#1797 client decoding a reply from the new daemon.
    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct LegacyScopedSessionEntry {
        session_id: String,
        status: SessionStatus,
        kind: SessionKind,
        title: Option<String>,
        runtime: String,
        project_id: Option<String>,
        tab_id: Option<String>,
        pane_id: Option<String>,
        mission_id: Option<String>,
        handle: Option<String>,
    }

    // 1. New CLI uses `session_list_scoped_v2`: an older daemon rejects it cleanly
    //    even when the result would have been empty `[]`.
    let v2_wire = serde_json::to_string(&Request::session_list_scoped_v2 {
        caller: SessionCaller::Operator { session_id: None },
        filter: SessionListFilter {
            archived: true,
            kind: Some(SessionKind::Chat),
            ..Default::default()
        },
    })
    .unwrap();
    assert!(
        serde_json::from_str::<LegacyScopedListRequest>(&v2_wire).is_err(),
        "older runnerd must reject session_list_scoped_v2 instead of ignoring --kind/--archived: {v2_wire}"
    );

    // 2. Empty `[]` response round-trips on `session_list_scoped_v2`.
    let empty_v2 =
        serde_json::to_string(&Response::session_list_scoped_v2(Ok(Ok(vec![])))).unwrap();
    let decoded_empty: Response = serde_json::from_str(&empty_v2).unwrap();
    assert!(
        matches!(decoded_empty, Response::session_list_scoped_v2(Ok(Ok(ref v))) if v.is_empty())
    );

    // 3. Older clients calling legacy `session_list_scoped` without `kind`/`archived`
    //    decode cleanly on the new daemon with defaults (`kind: None`, `archived: false`).
    let legacy_req_json = r#"{"session_list_scoped":{"caller":{"kind":"operator"},"filter":{"live":true,"project":"Runner"}}}"#;
    match serde_json::from_str::<Request>(legacy_req_json).unwrap() {
        Request::session_list_scoped { filter, .. } => {
            assert!(filter.live);
            assert_eq!(filter.project.as_deref(), Some("Runner"));
            assert_eq!(filter.kind, None);
            assert!(!filter.archived);
        }
        other => panic!("unexpected variant: {other:?}"),
    }

    // 4. New `ScopedSessionEntry` (including `activity`, `role_handle`, `cwd`, `pinned`)
    //    remains readable by older clients that ignore unknown fields, AND always
    //    serializes `execution_target` on `ScopedSessionStartOutput` and `ScopedSessionShow`.
    let entry_json = serde_json::to_string(&ScopedSessionEntry::sample()).unwrap();
    let legacy_entry: LegacyScopedSessionEntry = serde_json::from_str(&entry_json).unwrap();
    assert_eq!(
        legacy_entry.session_id,
        ScopedSessionEntry::sample().session_id
    );

    let native_start = ScopedSessionStartOutput {
        execution_target: ExecutionTarget::Native,
        ..ScopedSessionStartOutput::sample()
    };
    let native_start_val = serde_json::to_value(&native_start).unwrap();
    assert_eq!(
        native_start_val["execution_target"],
        serde_json::json!({"type": "native"})
    );

    let native_show = ScopedSessionShow {
        execution_target: ExecutionTarget::Native,
        ..ScopedSessionShow::sample()
    };
    let native_show_val = serde_json::to_value(&native_show).unwrap();
    assert_eq!(
        native_show_val["execution_target"],
        serde_json::json!({"type": "native"})
    );
}

#[test]
fn side_panel_refresh_protocol_round_trip_and_backward_compat() {
    use super::changes::{ChangesCommits, ChangesDiff, ChangesSnapshot, DiffBody, DiffCounts};
    use super::files::{FileStatus, FilesChanged, FilesStatusChanged, GitStatus};

    // Full round-trip + default decoding of ChangesSnapshot (omitting optional fields).
    let snapshot = ChangesSnapshot::sample();
    let wire = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(
        serde_json::from_value::<ChangesSnapshot>(wire).unwrap(),
        snapshot
    );
    let minimal_snapshot: ChangesSnapshot = serde_json::from_value(serde_json::json!({
        "commits": serde_json::to_value(ChangesCommits::sample()).unwrap()
    }))
    .unwrap();
    assert_eq!(minimal_snapshot.commits, ChangesCommits::sample());
    assert_eq!(minimal_snapshot.uncommitted, None);
    assert_eq!(minimal_snapshot.branch, None);
    assert!(minimal_snapshot.commit_files.is_empty());

    // Full round-trip + legacy decoding of enriched ChangesDiff (omitting new optional fields).
    let diff = ChangesDiff::sample();
    let diff_wire = serde_json::to_value(&diff).unwrap();
    assert_eq!(
        serde_json::from_value::<ChangesDiff>(diff_wire).unwrap(),
        diff
    );
    let legacy_diff: ChangesDiff = serde_json::from_value(serde_json::json!({
        "path": "src/lib.rs",
        "status": { "kind": "modified" },
        "counts": { "kind": "lines", "added": 3, "removed": 1 },
        "old_blob_id": "abc",
        "new_blob_id": "def",
        "body": { "kind": "mode_only", "old_mode": "100644", "new_mode": "100755" }
    }))
    .unwrap();
    assert_eq!(legacy_diff.path, "src/lib.rs");
    assert_eq!(legacy_diff.status, FileStatus::Modified);
    assert_eq!(
        legacy_diff.counts,
        DiffCounts::Lines {
            added: 3,
            removed: 1
        }
    );
    assert!(!legacy_diff.conflicted);
    assert!(!legacy_diff.viewed);
    assert!(!legacy_diff.changed_since_viewed);
    assert!(!legacy_diff.has_head);
    assert_eq!(legacy_diff.branch, None);
    assert_eq!(legacy_diff.resolved_base, None);
    assert!(matches!(legacy_diff.body, DiffBody::ModeOnly { .. }));

    // Full round-trip + legacy decoding of FilesChanged (omitting watch_id and flush_seq).
    let changed = FilesChanged {
        root: PathBuf::from("/repo"),
        folders: vec!["".into()],
        paths: vec!["a.rs".into()],
        root_missing: false,
        watch_id: 7,
        flush_seq: Some(42),
    };
    let changed_wire = serde_json::to_value(&changed).unwrap();
    assert_eq!(
        serde_json::from_value::<FilesChanged>(changed_wire).unwrap(),
        changed
    );
    let legacy_changed: FilesChanged = serde_json::from_value(serde_json::json!({
        "root": "/repo",
        "folders": [""],
        "paths": ["a.rs"]
    }))
    .unwrap();
    assert_eq!(legacy_changed.watch_id, 0);
    assert_eq!(legacy_changed.flush_seq, None);
    assert!(!legacy_changed.root_missing);

    // Full round-trip + legacy decoding of FilesStatusChanged (omitting watch_id, flush_seq, initial).
    let status = FilesStatusChanged {
        root: PathBuf::from("/repo"),
        status: GitStatus::default(),
        watch_id: 9,
        flush_seq: Some(12),
        initial: true,
    };
    let status_wire = serde_json::to_value(&status).unwrap();
    assert_eq!(
        serde_json::from_value::<FilesStatusChanged>(status_wire).unwrap(),
        status
    );
    let legacy_status: FilesStatusChanged = serde_json::from_value(serde_json::json!({
        "root": "/repo",
        "status": {
            "entries": [],
            "changed": 0,
            "ignored": [],
            "root_ignored": false
        }
    }))
    .unwrap();
    assert_eq!(legacy_status.watch_id, 0);
    assert_eq!(legacy_status.flush_seq, None);
    assert!(!legacy_status.initial);
}

use super::launch::LaunchOrigin;
use super::launcher_model::{
    self as model, CrewEntry, EntryKey, KeyResult, RecentStore, SearchEntry, SlotLine,
};
use super::*;
use crate::surfaces::front_page::client::LocalPlacement;
use crate::surfaces::front_page::folder_picker::{FolderChosen, FolderPicker};
use crate::surfaces::front_page::{
    client::{ChatLaunch, ChatStart},
    FrontPageClient, FrontPageTarget,
};
use gpui::{
    canvas, linear_color_stop, linear_gradient, Bounds, Pixels, Render, ScrollHandle, SharedString,
    WeakEntity,
};
use runner_core::protocol::worktree::{WorktreeCheckout, WorktreeSpec};
use runner_core::protocol::Runtime;
use std::cell::Cell;
use std::rc::Rc;

mod host;
mod mission;
mod state;
mod worktree;
pub(crate) use mission::LauncherOrigin;
pub(crate) use state::LauncherState;
pub(super) use state::TerminalStart;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    Chat(EntryKey),
    Files,
    Changes,
    Terminal,
    Mission,
    Crew(String),
    EmptyMission,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RolePreselect {
    Id(String),
    Handle(String),
}

/// The launcher's page: agents and roles, saved roles, a mission's crews, or its
/// goal once a crew (or none, for an Empty mission) is picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Start,
    Roles(Option<RolePreselect>),
    Crews,
    Goal(Option<String>),
}

impl Step {
    fn role_key(&self) -> Option<&str> {
        match self {
            Self::Roles(Some(RolePreselect::Id(key) | RolePreselect::Handle(key))) => Some(key),
            _ => None,
        }
    }
}

struct Row {
    choice: Choice,
    name: String,
    detail: String,
    runtime: Option<String>,
    avatar: Option<String>,
    crew: Option<Vec<SharedString>>,
    pinned: bool,
    count_badge: Option<usize>,
    unavailable: bool,
    dimmed: bool,
    used_at: Option<i64>,
    previously_used: bool,
}

#[derive(Clone)]
pub(super) struct LaunchRequest {
    pub(super) key: Option<EntryKey>,
    pub(super) pane: Option<PaneKey>,
    pub(super) scope: ProjectScope,
    pub(super) cwd: Option<String>,
    pub(super) worktree: Option<WorktreeSpec>,
    pub(super) initial_prompt: Option<String>,
}

pub(crate) struct LauncherGuardSnapshot {
    pub(crate) entity_id: gpui::EntityId,
    pub(crate) blocked: bool,
    pub(crate) nav_gen: u64,
    pub(crate) project_id: Option<String>,
    pub(crate) cwd: Option<PathBuf>,
}

#[derive(Clone)]
enum UpdateAction {
    Chat(LaunchRequest),
    Mission(mission::MissionRequest),
    Fork(super::super::chat::ForkRequest),
}

#[derive(Clone)]
struct UpdateRetry {
    runtime: Runtime,
    gate: Option<runner_core::protocol::RuntimeVersionGate>,
    action: UpdateAction,
    requested: bool,
    ready: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LauncherStop {
    PrimaryField,
    Host,
    Project,
    Checkout,
    Change,
    Branch,
    Base,
    SamplePrompt,
}

impl LauncherStop {
    const ORDER: [Self; 8] = [
        Self::PrimaryField,
        Self::Host,
        Self::Project,
        Self::Checkout,
        Self::Change,
        Self::Branch,
        Self::Base,
        Self::SamplePrompt,
    ];

    fn rank(self) -> usize {
        Self::ORDER
            .iter()
            .position(|&stop| stop == self)
            .unwrap_or(0)
    }
}

pub(super) fn launcher_focus_wash() -> gpui::Hsla {
    let alpha = if theme::active_variant().is_light() {
        0.11
    } else {
        0.14
    };
    theme::with_alpha(theme::accent(), alpha)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StartedChatKey {
    entry: EntryKey,
    project_id: Option<String>,
    cwd: Option<String>,
    worktree: Option<WorktreeSpec>,
    use_role_directory: bool,
    placement_pane: Option<(String, String)>,
}

pub(crate) struct ChatLauncher {
    window_id: gpui::WindowId,
    entity_id: gpui::EntityId,
    update_retry: Option<UpdateRetry>,
    root: WeakEntity<NativeRoot>,
    client: FrontPageClient,
    pane: Option<PaneKey>,
    default_page: bool,
    project: ProjectField,
    initial_project: Option<String>,
    /// The project whose + opened this page: the row sits under it and the
    /// picker cannot leave it.
    page_project: Option<String>,
    cwd: Entity<TextField>,
    changed_directory: bool,
    /// A project pick or its + overrides the role folder. An inherited project does not.
    honors_displayed_cwd: bool,
    height: Option<f32>,
    query: Entity<TextField>,
    last_query_text: String,
    selected: usize,
    role_preselect_overridden: bool,
    role_preselect_missing: bool,
    list_scroll: ScrollHandle,
    column_scroll: ScrollHandle,
    reveal_selected_in_column: Rc<Cell<bool>>,
    scrollbar: Entity<Scrollbar>,
    runtimes: Vec<RuntimeChoice>,
    roles: Vec<RoleChoice>,
    default_runtime: String,
    keymap_overrides: keymap::KeymapOverrides,
    app_data_dir: PathBuf,
    recents: RecentStore,
    recent_revision: u64,
    catalog_revisions: (u64, u64, u64),
    host_account: Option<String>,
    loading: bool,
    catalog_requested: bool,
    catalog_loaded: bool,
    catalog_gen: u64,
    pending: Option<Choice>,
    launched_session: Option<String>,
    started: Option<(StartedChatKey, String)>,
    error: Option<String>,
    error_wsl_hint: bool,
    folder_picker: Option<Entity<FolderPicker>>,
    host_focus: FocusHandle,
    host_anchor: Rc<Cell<Bounds<Pixels>>>,
    host_picker: Option<host::LauncherHostPicker>,
    checkout_focus: FocusHandle,
    change_focus: FocusHandle,
    checkout: Option<WorktreeCheckout>,
    checkout_default_base: Option<String>,
    checkout_gen: u64,
    checkout_anchor: Rc<Cell<Bounds<Pixels>>>,
    checkout_picker: Option<worktree::LauncherCheckoutPicker>,
    checkout_picker_gen: u64,
    new_worktree: Option<worktree::NewWorktreeState>,
    new_worktree_gen: u64,
    new_worktree_check_gen: u64,
    base_picker_gen: u64,
    #[cfg(test)]
    worktree_test_gates: worktree::WorktreeTestGates,
    #[cfg(test)]
    catalog_test_gates: std::collections::VecDeque<crate::test_support::StagedReplyGate>,
    #[cfg(test)]
    launch_test_gates: std::collections::VecDeque<crate::test_support::StagedReplyGate>,
    step: Step,
    /// Monotonically incremented whenever the launcher leaves `Step::Start`,
    /// opens `New worktree…`, or starts a chat/shell/mission launch so delayed
    /// peer Files opens from an earlier state are cleanly superseded (#1817).
    nav_gen: u64,
    crews: Vec<CrewEntry>,
    goal: Entity<TextField>,
    slots: Option<Vec<SlotLine>>,
    origin: Option<LauncherOrigin>,
    sample_prompt: Option<Entity<TextField>>,
    sample_prompt_auto: Option<String>,
    store: Entity<AppStore>,
    subscriptions: Vec<Subscription>,
}

pub(super) fn launcher_input(
    key: &EntryKey,
    project: Option<String>,
    cwd: Option<String>,
    worktree: Option<WorktreeSpec>,
    size: (u16, u16),
    initial_prompt: Option<String>,
) -> ChatStart {
    let (role, runtime) = match key {
        EntryKey::Agent(key) => (None, Some(key.clone())),
        EntryKey::Role(key) => (Some(key.clone()), None),
    };
    ChatStart {
        role,
        runtime,
        model: None,
        effort: None,
        speed: None,
        project,
        cwd,
        worktree,
        size,
        initial_prompt,
    }
}

fn sample_prompt_for_folder(cwd: &str) -> String {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return crate::i18n::text("onboarding.sample_prompt_fallback").into();
    }
    let folder = Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed);
    crate::i18n::tf(
        "onboarding.sample_prompt_folder",
        &[("folder", folder.to_owned()), ("path", trimmed.to_owned())],
    )
}

fn launcher_directory(
    role: Option<&RoleChoice>,
    shown: Option<String>,
    changed: bool,
) -> Option<String> {
    if changed {
        shown
    } else {
        role.and_then(|role| normalized_value(role.working_dir.as_deref().unwrap_or_default()))
            .or(shown)
    }
}

pub(crate) type PendingLauncherTabs =
    std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Option<PaneLayout>>>>;

pub(crate) struct TabStart {
    pending: PendingLauncherTabs,
    key: String,
    retained: bool,
    before: Option<PaneLayout>,
}
impl TabStart {
    pub(crate) fn begin(
        pending: PendingLauncherTabs,
        key: String,
        before: PaneLayout,
    ) -> Option<Self> {
        let mut guard = Self::reserve(pending, key)?;
        guard.before = Some(before);
        Some(guard)
    }

    pub(crate) fn reserve(pending: PendingLauncherTabs, key: String) -> Option<Self> {
        let mut entries = pending.lock().unwrap();
        if entries.contains_key(&key) {
            return None;
        }
        entries.insert(key.clone(), None);
        drop(entries);
        Some(Self {
            pending,
            key,
            retained: false,
            before: None,
        })
    }

    fn await_host(&mut self) {
        self.pending
            .lock()
            .unwrap()
            .insert(self.key.clone(), self.before.take());
        self.retained = true;
    }
}
impl Drop for TabStart {
    fn drop(&mut self) {
        if !self.retained {
            self.pending.lock().unwrap().remove(&self.key);
        }
    }
}

fn computer_key(target: &FrontPageTarget) -> String {
    match target {
        FrontPageTarget::Local => "local".into(),
        FrontPageTarget::Remote { computer, .. } => format!("remote:{computer}"),
    }
}

static RECENT_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RECENT_WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn load_recents(directory: &Path) -> (u64, RecentStore) {
    // Loading legacy history can rewrite it alongside a background launch.
    let _writer = RECENT_WRITER.lock().unwrap();
    let revision = RECENT_REVISION.load(std::sync::atomic::Ordering::Acquire);
    (revision, RecentStore::load(directory))
}

pub(crate) fn record_launcher_use(directory: &Path, target: &FrontPageTarget, key: EntryKey) {
    let _writer = RECENT_WRITER.lock().unwrap();
    let mut store = RecentStore::load(directory);
    store.record(&computer_key(target), key, chrono::Utc::now().timestamp());
    match store.save(directory) {
        Ok(()) => {
            RECENT_REVISION.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        Err(error) => tracing::warn!(%error, "could not save launcher history"),
    }
}

impl ChatLauncher {
    pub(crate) fn has_update_retry(&self) -> bool {
        self.update_retry.is_some()
    }

    fn pending_wsl_distro(&self, cx: &App) -> Option<String> {
        let pending = self.pending.as_ref()?;
        match pending {
            Choice::Chat(key) => {
                let runtime_key = match key {
                    EntryKey::Agent(key) => key.as_str(),
                    EntryKey::Role(id) => self
                        .roles
                        .iter()
                        .find(|role| role.id == *id)?
                        .runtime
                        .as_str(),
                };
                self.runtimes
                    .iter()
                    .find(|runtime| runtime.name.key() == runtime_key)
                    .and_then(|runtime| runtime.wsl_distro.clone())
            }
            Choice::Mission => {
                let Step::Goal(Some(crew_id)) = &self.step else {
                    return None;
                };
                let crews = &self.store.read(cx).crews;
                let crew = crews.iter().find(|item| item.crew.id == *crew_id)?;
                crew.members.iter().find_map(|member| {
                    self.runtimes
                        .iter()
                        .find(|runtime| runtime.name.key() == member.runtime)
                        .and_then(|runtime| runtime.wsl_distro.clone())
                })
            }
            Choice::Files
            | Choice::Changes
            | Choice::Terminal
            | Choice::Crew(_)
            | Choice::EmptyMission => None,
        }
    }

    fn badge_key(&self, _cx: &App) -> crate::surfaces::files::badges::BadgeConsumerKey {
        crate::surfaces::files::badges::BadgeConsumerKey::Launcher {
            window_id: self.window_id,
            launcher_id: self.entity_id,
        }
    }

    /// True whenever the launcher cannot accept peer Files/Changes actions
    /// (remote host, drafting a worktree, non-Start step, active/completed
    /// launch, or waiting on a runtime update retry). Shared across shortcut/menu
    /// availability and the async open guard (#1817).
    pub(crate) fn files_actions_blocked(&self) -> bool {
        self.client.is_remote()
            || self.new_worktree.is_some()
            || self.step != Step::Start
            || self.pending.is_some()
            || self.started.is_some()
            || self.launched_session.is_some()
            || self.update_retry.is_some()
    }

    /// Returns `(files_shortcut_avail, changes_shortcut_avail)` matching the
    /// spec's availability matrix and launcher blocked states (#1817).
    /// Matches `footer_files_tile`: Changes requires a confirmed Git checkout
    /// (`known_is_git == Some(true)`), so keys, search promotion and tile never
    /// disagree on unknown or plain folders.
    pub(crate) fn files_shortcut_availability(&self, cx: &App) -> (bool, bool) {
        if self.files_actions_blocked() {
            return (false, false);
        }
        let settings = &self.store.read(cx).settings;
        let known_git = self.known_is_git(cx);
        let files = settings.files_view;
        let changes = settings.changes_view && known_git == Some(true);
        (files, changes)
    }

    fn known_is_git(&self, cx: &App) -> Option<bool> {
        if self.client.is_remote() {
            return Some(false);
        }
        if let Some(badges) = crate::surfaces::files::badges::try_checkout_badges(cx) {
            if let Some(is_git) = badges.read(cx).is_git(&self.badge_key(cx)) {
                return Some(is_git);
            }
        }
        match &self.checkout {
            Some(WorktreeCheckout::Git { .. }) => Some(true),
            Some(WorktreeCheckout::Plain { .. }) => Some(false),
            None => None,
        }
    }

    fn review_count(&self, cx: &App) -> Option<usize> {
        if self.client.is_remote() || !self.store.read(cx).settings.changes_view {
            return None;
        }
        let badges = crate::surfaces::files::badges::try_checkout_badges(cx)?;
        badges
            .read(cx)
            .review_count(&self.badge_key(cx))
            .filter(|&n| n > 0)
    }

    /// Which file tile (if any) appears in the B2 footer, along with whether
    /// it is disabled due to a pending **New worktree…** draft and its dirty count.
    fn footer_files_tile(&self, cx: &App) -> Option<(Choice, bool, Option<usize>)> {
        if self.client.is_remote() {
            return None;
        }
        let settings = &self.store.read(cx).settings;
        let pending_worktree = self.new_worktree.is_some();
        let count = (!pending_worktree).then(|| self.review_count(cx)).flatten();
        if settings.files_view {
            Some((
                Choice::Files,
                pending_worktree,
                settings.changes_view.then_some(count).flatten(),
            ))
        } else if settings.changes_view && self.known_is_git(cx) == Some(true) {
            Some((Choice::Changes, pending_worktree, count))
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_cwd(&mut self, value: String, cx: &mut Context<Self>) {
        self.cwd.update(cx, |f, cx| f.reset(value, cx));
    }

    #[cfg(test)]
    pub(crate) fn test_cwd(&self, cx: &App) -> String {
        self.cwd.read(cx).text().to_owned()
    }

    #[cfg(test)]
    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn test_has_update_retry(&self) -> bool {
        self.update_retry.is_some()
    }

    fn reload_recents(&mut self, cx: &mut Context<Self>) {
        (self.recent_revision, self.recents) = load_recents(&self.app_data_dir);
        self.apply_role_preselect(cx);
        cx.notify();
    }

    fn scope(&self) -> ProjectScope {
        if self.pane.is_some() && !self.default_page {
            ProjectScope::or_root(self.initial_project.clone())
        } else {
            self.project.scope()
        }
    }

    /// Only a project's + locks the picker. No project starts over from the
    /// default folder, as a new page does.
    fn retarget_page(&mut self, project: Option<&str>, locked: bool, cx: &mut Context<Self>) {
        self.initial_project = project.map(str::to_owned);
        self.page_project = project.filter(|_| locked).map(str::to_owned);
        self.project.set_locked(false, cx);
        if project.is_none() {
            let directory = self.default_directory(cx);
            self.cwd.update(cx, |input, cx| input.reset(directory, cx));
            self.sync_sample_prompt_to_cwd(cx);
        } else if let Some(project_id) = project {
            let is_unbound = self
                .project
                .choice(project_id)
                .is_some_and(|choice| choice.path.is_none());
            if is_unbound && !self.client.is_remote() {
                let directory = self.unbound_project_seed_directory(project_id, cx);
                self.cwd.update(cx, |input, cx| input.reset(directory, cx));
                self.sync_sample_prompt_to_cwd(cx);
            }
        }
        let project = project.unwrap_or_default();
        self.project
            .select()
            .update(cx, |select, cx| select.set_value(project, cx));
        self.choose_project(project, cx);
        self.changed_directory = false;
        self.honors_displayed_cwd = self.page_project.is_some()
            && (self.project.chosen().is_none() || !self.cwd.read(cx).text().trim().is_empty());
        self.project.set_locked(self.page_project.is_some(), cx);
        self.redraw_page_row(cx);
    }

    fn unbound_project_seed_directory(&self, project_id: &str, cx: &App) -> String {
        if self.client.is_remote() {
            return String::new();
        }
        latest_project_tab_cwd(self.store.read(cx), project_id)
            .unwrap_or_else(|| self.default_directory(cx))
    }

    /// Keep the displayed project and folder editable when leaving a project's +.
    fn release_page_lock(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_none() && self.page_project.take().is_some() {
            self.project.set_locked(false, cx);
            self.redraw_page_row(cx);
        }
    }

    fn default_directory(&self, cx: &App) -> String {
        if self.client.is_remote() {
            return String::new();
        }
        local_default_directory(&self.store.read(cx).settings).unwrap_or_default()
    }

    /// Deferred because `open_launcher_page` retargets a page with the root
    /// already borrowed.
    fn redraw_page_row(&self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        cx.defer(move |cx| {
            if let Some(root) = root.upgrade() {
                let sidebar = root.read(cx).front_page_sidebar();
                sidebar.update(cx, |_, cx| cx.notify());
            }
        });
    }

    /// The field that takes the launcher's keys: the goal on the goal step,
    /// else the search.
    fn field(&self) -> &Entity<TextField> {
        if matches!(self.step, Step::Goal(_)) {
            &self.goal
        } else {
            &self.query
        }
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.field().read(cx).focus_handle().focus(window, cx);
    }

    fn sync_pane_focus(&self, cx: &mut Context<Self>) {
        let Some(pane) = self.pane.clone() else {
            return;
        };
        let root = self.root.clone();
        cx.defer(move |cx| {
            let _ = root.update(cx, |root, cx| {
                if root.front_page_layout().is_some_and(|layout| {
                    layout.id == pane.tab_id && layout.focused_pane_id != pane.pane_id
                }) && !root.panes.is_pane_closing(&pane)
                    && !root.remote_client.pane_closing(&pane)
                {
                    root.focus_pane(&pane.pane_id, cx);
                }
            });
        });
    }

    fn has_checkout_stop(&self) -> bool {
        self.supports_checkout_picker()
            && matches!(self.checkout, Some(WorktreeCheckout::Git { .. }))
    }

    fn any_picker_open(&self, cx: &App) -> bool {
        (self.host_picker.is_some() && self.shows_host_picker(cx))
            || self.project.select().read(cx).is_open()
            || self.checkout_picker.is_some()
            || self
                .new_worktree
                .as_ref()
                .is_some_and(|wt| wt.base_picker.is_some())
            || self
                .folder_picker
                .as_ref()
                .is_some_and(|picker| picker.read(cx).open)
    }

    fn any_text_field_composing(&self, cx: &App) -> bool {
        self.query.read(cx).is_composing()
            || self.goal.read(cx).is_composing()
            || self
                .sample_prompt
                .as_ref()
                .is_some_and(|field| field.read(cx).is_composing())
            || self
                .host_picker
                .as_ref()
                .is_some_and(|picker| picker.is_search_composing(cx))
            || self.project.select().read(cx).is_search_composing(cx)
            || self
                .checkout_picker
                .as_ref()
                .is_some_and(|picker| picker.field.read(cx).is_composing())
            || self.new_worktree.as_ref().is_some_and(|wt| {
                wt.branch_field.read(cx).is_composing()
                    || wt
                        .base_picker
                        .as_ref()
                        .is_some_and(|picker| picker.field.read(cx).is_composing())
            })
    }

    fn focus_stops(&self, cx: &App) -> Vec<LauncherStop> {
        let mut stops = vec![LauncherStop::PrimaryField];
        if !self.default_page {
            return stops;
        }
        if self.shows_host_picker(cx) {
            stops.push(LauncherStop::Host);
        }
        if !self.project.select().read(cx).is_disabled() {
            stops.push(LauncherStop::Project);
        }
        if self.has_checkout_stop() {
            stops.push(LauncherStop::Checkout);
        }
        stops.push(LauncherStop::Change);
        if let Some(wt) = &self.new_worktree {
            stops.push(LauncherStop::Branch);
            if !wt.base_dimmed() {
                stops.push(LauncherStop::Base);
            }
        }
        if self.step == Step::Start && self.sample_prompt.is_some() {
            stops.push(LauncherStop::SamplePrompt);
        }
        stops
    }

    fn focus_handle_for_stop(&self, stop: LauncherStop, cx: &App) -> Option<FocusHandle> {
        match stop {
            LauncherStop::PrimaryField => Some(self.field().read(cx).focus_handle()),
            LauncherStop::Host => Some(self.host_focus.clone()),
            LauncherStop::Project => Some(self.project.select().read(cx).focus_handle()),
            LauncherStop::Checkout => Some(self.checkout_focus.clone()),
            LauncherStop::Change => Some(self.change_focus.clone()),
            LauncherStop::Branch => self
                .new_worktree
                .as_ref()
                .map(|wt| wt.branch_field.read(cx).focus_handle()),
            LauncherStop::Base => self.new_worktree.as_ref().map(|wt| wt.base_focus.clone()),
            LauncherStop::SamplePrompt => self
                .sample_prompt
                .as_ref()
                .map(|field| field.read(cx).focus_handle()),
        }
    }

    pub(super) fn current_focus_stop(&self, window: &Window, cx: &App) -> Option<LauncherStop> {
        if self.field().read(cx).focus_handle().is_focused(window) {
            Some(LauncherStop::PrimaryField)
        } else if self.host_focus.is_focused(window) {
            Some(LauncherStop::Host)
        } else if self
            .project
            .select()
            .read(cx)
            .focus_handle()
            .is_focused(window)
        {
            Some(LauncherStop::Project)
        } else if self.checkout_focus.is_focused(window) {
            Some(LauncherStop::Checkout)
        } else if self.change_focus.is_focused(window) {
            Some(LauncherStop::Change)
        } else if self
            .new_worktree
            .as_ref()
            .is_some_and(|wt| wt.branch_field.read(cx).focus_handle().is_focused(window))
        {
            Some(LauncherStop::Branch)
        } else if self
            .new_worktree
            .as_ref()
            .is_some_and(|wt| wt.base_focus.is_focused(window))
        {
            Some(LauncherStop::Base)
        } else if self
            .sample_prompt
            .as_ref()
            .is_some_and(|field| field.read(cx).focus_handle().is_focused(window))
        {
            Some(LauncherStop::SamplePrompt)
        } else {
            None
        }
    }

    fn is_closed_returnable_stop_focused(&self, window: &Window, cx: &App) -> bool {
        matches!(
            self.current_focus_stop(window, cx),
            Some(
                LauncherStop::Host
                    | LauncherStop::Project
                    | LauncherStop::Checkout
                    | LauncherStop::Change
                    | LauncherStop::Base
                    | LauncherStop::SamplePrompt
            )
        )
    }

    fn column_child_index(&self, stop: LauncherStop) -> Option<usize> {
        if !self.default_page {
            return matches!(stop, LauncherStop::PrimaryField).then_some(0);
        }
        let has_new_worktree = self.new_worktree.is_some();
        match stop {
            LauncherStop::PrimaryField | LauncherStop::Host => Some(1),
            LauncherStop::Project | LauncherStop::Checkout | LauncherStop::Change => Some(2),
            LauncherStop::Branch | LauncherStop::Base => has_new_worktree.then_some(3),
            LauncherStop::SamplePrompt => (self.step == Step::Start
                && self.sample_prompt.is_some())
            .then_some(if has_new_worktree { 4 } else { 3 }),
        }
    }

    pub(super) fn reveal_stop_in_column(&self, stop: LauncherStop) {
        self.reveal_selected_in_column.set(false);
        if let Some(index) = self.column_child_index(stop) {
            self.column_scroll.scroll_to_item(index);
        }
    }

    fn advance_focus_from(
        &mut self,
        from: LauncherStop,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stops = self.focus_stops(cx);
        let from_rank = from.rank();
        let target = if backwards {
            stops
                .iter()
                .rev()
                .find(|stop| stop.rank() < from_rank)
                .or_else(|| stops.last())
                .copied()
        } else {
            stops
                .iter()
                .find(|stop| stop.rank() > from_rank)
                .or_else(|| stops.first())
                .copied()
        }
        .unwrap_or(LauncherStop::PrimaryField);
        if let Some(handle) = self.focus_handle_for_stop(target, cx) {
            handle.focus(window, cx);
        }
        self.reveal_stop_in_column(target);
        self.project.select().update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn handle_tab_key(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.host_picker.take().is_some() {
            let from = if self.shows_host_picker(cx) {
                LauncherStop::Host
            } else {
                LauncherStop::PrimaryField
            };
            self.advance_focus_from(from, backwards, window, cx);
            return true;
        }
        if self.project.select().read(cx).is_open() {
            self.project
                .select()
                .update(cx, |select, cx| select.close(cx));
            self.advance_focus_from(LauncherStop::Project, backwards, window, cx);
            return true;
        }
        if self.checkout_picker.take().is_some() {
            self.advance_focus_from(LauncherStop::Checkout, backwards, window, cx);
            return true;
        }
        if let Some(wt) = &mut self.new_worktree
            && wt.base_picker.take().is_some()
        {
            self.advance_focus_from(LauncherStop::Base, backwards, window, cx);
            return true;
        }
        if let Some(picker) = self.folder_picker.clone()
            && picker.read(cx).open
        {
            picker.update(cx, |picker, cx| picker.close(cx));
            self.advance_focus_from(LauncherStop::Change, backwards, window, cx);
            return true;
        }
        if let Some(current) = self.current_focus_stop(window, cx) {
            self.advance_focus_from(current, backwards, window, cx);
        } else {
            self.focus(window, cx);
            self.reveal_stop_in_column(LauncherStop::PrimaryField);
            self.project.select().update(cx, |_, cx| cx.notify());
            cx.notify();
        }
        true
    }

    fn handle_capture_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.update_retry.is_some() {
            return false;
        }
        let modifiers = event.keystroke.modifiers;
        let plain_or_shift =
            !(modifiers.platform || modifiers.control || modifiers.alt || modifiers.function);
        let key = event.keystroke.key.as_str();

        if key == "tab" && plain_or_shift && !self.any_text_field_composing(cx) {
            return self.handle_tab_key(modifiers.shift, window, cx);
        }

        if key == "escape"
            && plain_or_shift
            && !modifiers.shift
            && !self.any_text_field_composing(cx)
            && !self.any_picker_open(cx)
            && self.is_closed_returnable_stop_focused(window, cx)
        {
            self.focus(window, cx);
            self.reveal_stop_in_column(LauncherStop::PrimaryField);
            self.project.select().update(cx, |_, cx| cx.notify());
            cx.notify();
            return true;
        }

        if self.field().read(cx).focus_handle().is_focused(window) {
            return self.on_key(event, window, cx);
        }

        false
    }
    fn new(
        root: &NativeRoot,
        pane: Option<PaneKey>,
        default_page: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        root_entity: WeakEntity<NativeRoot>,
    ) -> Self {
        let client = root.front_page_client(cx);
        let remote = client.is_remote();
        let layout = root.front_page_layout();
        let locked = pane.is_some() && !default_page;
        let scope = if pane.is_some() {
            root.active_tab_project_id(cx)
        } else if root.launcher_is_empty_state() {
            None
        } else {
            root.active_project_id(cx)
        };
        let sibling = locked
            .then(|| {
                layout.and_then(|layout| {
                    layout.focused_session_id().or_else(|| {
                        layout
                            .root
                            .leaves()
                            .into_iter()
                            .find_map(|leaf| leaf.session_id.as_deref())
                    })
                })
            })
            .flatten();
        let (runtimes, roles, crews, choices, default_runtime, cwd_value, error) = if remote {
            (
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                String::new(),
                sibling
                    .and_then(|id| root.front_page_session(id, cx))
                    .and_then(|session| session.cwd)
                    .unwrap_or_default(),
                None,
            )
        } else {
            let (runtimes, _, error) = load_selectable_runtimes(root.core(cx), root.settings(cx));
            let choices = ProjectChoice::local(&root.app_store.read(cx).projects);
            let cwd = if locked {
                pane.as_ref()
                    .and_then(|key| root.panes.split_source_cwd.get(key))
                    .map(|path| path.to_string_lossy().into_owned())
                    .or_else(|| root.terminal_start_location(cx).1)
            } else {
                scope
                    .as_deref()
                    .and_then(|project_id| {
                        choices
                            .iter()
                            .find(|project| project.id == project_id)
                            .and_then(|project| project.path.clone())
                            .or_else(|| latest_project_tab_cwd(root.app_store.read(cx), project_id))
                    })
                    .or_else(|| local_default_directory(root.settings(cx)))
            };
            (
                runtimes.into_iter().map(Into::into).collect(),
                root.app_store
                    .read(cx)
                    .roles
                    .clone()
                    .into_iter()
                    .map(Into::into)
                    .collect(),
                mission::local_crews(&root.app_store.read(cx).crews),
                choices,
                root.settings(cx).default_runtime.clone(),
                cwd.unwrap_or_default(),
                error,
            )
        };
        let entity = cx.entity();
        let query = cx.new(|input_cx| {
            let mut input = TextField::new(
                input_cx.focus_handle(),
                "",
                crate::i18n::message("launcher.search"),
                false,
            );
            input.set_bare(true, input_cx);
            input
        });
        let cwd = cx.new(|cx| TextField::new(cx.focus_handle(), cwd_value, "", true));
        let goal = cx.new(|input_cx| {
            let mut input = TextField::textarea(
                input_cx.focus_handle(),
                "",
                crate::i18n::message("ui.describe_what_to_do"),
                1,
                false,
            )
            .auto_grow(6)
            .text_size(theme::text_body());
            input.set_bare(true, input_cx);
            input.set_right_padding(0., input_cx);
            input
        });
        let project_owner = entity.downgrade();
        let project = ProjectField::new(
            "launcher-project",
            choices,
            !remote,
            scope.clone(),
            locked,
            Rc::new(move |id, _, cx| {
                let _ = project_owner.update(cx, |this, cx| this.choose_project(&id, cx));
            }),
            cx,
        );
        project.select().update(cx, |select, cx| {
            select.set_inline_trigger(true, cx);
            let owner = entity.downgrade();
            select.set_on_close(Rc::new(move |window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    this.focus(window, cx);
                    this.reveal_stop_in_column(LauncherStop::PrimaryField);
                    cx.notify();
                });
            }));
        });
        let list_scroll = ScrollHandle::new();
        let column_scroll = ScrollHandle::new();
        let reveal_selected_in_column = Rc::new(Cell::new(false));
        let owner = cx.entity_id();
        let scrollbar = cx.new(|_| Scrollbar::app(list_scroll.clone(), owner));
        let subscription = cx.observe(&query, |this, query, cx| {
            let text = query.read(cx).text().to_owned();
            if text != this.last_query_text {
                this.last_query_text = text;
                this.role_preselect_overridden = true;
                this.role_preselect_missing = false;
                this.reset_list_scroll();
            }
            cx.notify();
        });
        if claims_focus(root, pane.as_ref()) {
            query.read(cx).focus_handle().focus(window, cx);
        }
        let app_data_dir = root.app_store.read(cx).app_data_dir.clone();
        let (recent_revision, recents) = load_recents(&app_data_dir);
        let revisions = root.app_store.read(cx).revisions;
        let mut subscriptions = vec![subscription];
        if !remote {
            let root_for_cwd = root_entity.clone();
            subscriptions.push(cx.observe(&cwd, move |_, _, cx| {
                let _ = root_for_cwd.update(cx, |_, cx| cx.notify());
            }));
        }
        if remote || default_page {
            let remote_clients = root.app_store.read(cx).remote_clients.clone();
            subscriptions.push(cx.observe_in(
                &remote_clients,
                window,
                |this, clients, window, cx| {
                    if this.client.is_remote() {
                        this.sync_remote_launcher_readiness(&clients, window, cx);
                    }
                    this.sync_host_picker_visibility(window, cx);
                    if this
                        .root
                        .upgrade()
                        .is_some_and(|root| root.read(cx).is_all_hosts_sidebar_active(cx))
                    {
                        cx.notify();
                    }
                },
            ));
        }
        if default_page {
            let app_store = root.app_store.clone();
            subscriptions.push(cx.observe_in(&app_store, window, |this, _, window, cx| {
                this.sync_host_picker_visibility(window, cx);
                cx.notify();
            }));
        }
        let mut this = Self {
            window_id: window.window_handle().window_id(),
            entity_id: cx.entity_id(),
            update_retry: None,
            root: root_entity,
            client,
            pane,
            default_page,
            project,
            initial_project: scope,
            page_project: None,
            cwd,
            changed_directory: false,
            honors_displayed_cwd: false,
            height: None,
            query,
            last_query_text: String::new(),
            selected: 0,
            role_preselect_overridden: false,
            role_preselect_missing: false,
            list_scroll,
            column_scroll,
            reveal_selected_in_column,
            scrollbar,
            runtimes,
            roles,
            default_runtime,
            keymap_overrides: root.settings(cx).keymap_overrides.clone(),
            app_data_dir,
            recents,
            recent_revision,
            catalog_revisions: (revisions.roles, revisions.projects, revisions.crews),
            host_account: None,
            loading: remote,
            catalog_requested: false,
            catalog_loaded: false,
            catalog_gen: 0,
            pending: None,
            launched_session: None,
            started: None,
            error,
            error_wsl_hint: false,
            folder_picker: None,
            host_focus: cx.focus_handle().tab_stop(true),
            host_anchor: Rc::new(Cell::new(Bounds::default())),
            host_picker: None,
            checkout_focus: cx.focus_handle().tab_stop(true),
            change_focus: cx.focus_handle().tab_stop(true),
            checkout: None,
            checkout_default_base: None,
            checkout_gen: 0,
            checkout_anchor: Rc::new(Cell::new(Bounds::default())),
            checkout_picker: None,
            checkout_picker_gen: 0,
            new_worktree: None,
            new_worktree_gen: 0,
            new_worktree_check_gen: 0,
            base_picker_gen: 0,
            #[cfg(test)]
            worktree_test_gates: Default::default(),
            #[cfg(test)]
            catalog_test_gates: Default::default(),
            #[cfg(test)]
            launch_test_gates: Default::default(),
            step: Step::Start,
            nav_gen: 0,
            crews,
            goal,
            slots: None,
            origin: None,
            sample_prompt: None,
            sample_prompt_auto: None,
            store: root.app_store.clone(),
            subscriptions,
        };
        let pane_focus_handles = [
            this.query.read(cx).focus_handle(),
            this.goal.read(cx).focus_handle(),
            this.project.select().read(cx).focus_handle(),
            this.checkout_focus.clone(),
            this.change_focus.clone(),
            this.host_focus.clone(),
        ];
        for handle in pane_focus_handles {
            this.subscriptions
                .push(cx.on_focus_in(&handle, window, |this, _, cx| {
                    this.sync_pane_focus(cx);
                }));
        }
        if remote {
            this.load_host(root.remote_client.computer().cloned(), window, cx);
        } else if default_page {
            this.refresh_checkout_state(cx);
        }
        this
    }

    pub(super) fn reset_list_scroll(&mut self) {
        self.selected = 0;
        self.reveal_selected_in_column.set(false);
        self.list_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.list_scroll.scroll_to_top_of_item(0);
    }

    pub(crate) fn enable_sample_prompt(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let prompt = sample_prompt_for_folder(self.cwd.read(cx).text());
        let field = cx.new(|input_cx| {
            let mut input = TextField::textarea(
                input_cx.focus_handle(),
                prompt.clone(),
                crate::i18n::text("onboarding.sample_prompt_label"),
                2,
                false,
            )
            .auto_grow(5)
            .text_size(rems(12. / 16.));
            input.set_bare(true, input_cx);
            input.set_right_padding(0., input_cx);
            input
        });
        self.sample_prompt = Some(field);
        self.sample_prompt_auto = Some(prompt);
        self.step = Step::Start;
        self.role_preselect_overridden = false;
        self.role_preselect_missing = false;
        self.last_query_text.clear();
        self.reset_list_scroll();
        self.column_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.query.update(cx, |query, cx| query.reset("", cx));
        cx.notify();
    }

    fn sync_sample_prompt_to_cwd(&mut self, cx: &mut Context<Self>) {
        let Some(field) = self.sample_prompt.clone() else {
            return;
        };
        let next = sample_prompt_for_folder(self.cwd.read(cx).text());
        let previous = self.sample_prompt_auto.as_deref();
        if previous.is_some_and(|auto| field.read(cx).text() == auto) {
            field.update(cx, |input, cx| input.reset(next.clone(), cx));
            self.sample_prompt_auto = Some(next);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_cwd_for_test(&mut self, cwd: &str, cx: &mut Context<Self>) {
        self.new_worktree = None;
        self.checkout_picker = None;
        self.cwd.update(cx, |input, cx| input.reset(cwd, cx));
        self.sync_sample_prompt_to_cwd(cx);
        self.refresh_checkout_state(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_sample_prompt_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(field) = &self.sample_prompt {
            field.update(cx, |input, cx| input.reset(text, cx));
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn sample_prompt_text_for_test(&self, cx: &App) -> Option<String> {
        self.sample_prompt
            .as_ref()
            .map(|field| field.read(cx).text().to_owned())
    }

    #[cfg(test)]
    pub(crate) fn goal_text_for_test(&self, cx: &App) -> String {
        self.goal.read(cx).text().to_owned()
    }

    #[cfg(test)]
    pub(crate) fn crews_loaded_for_test(&self) -> bool {
        !self.loading && !self.crews.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn has_new_worktree_for_test(&self) -> bool {
        self.new_worktree.is_some()
    }

    #[cfg(test)]
    pub(crate) fn host_chip_focused_for_test(&self, window: &Window) -> bool {
        self.host_focus.is_focused(window)
    }

    #[cfg(test)]
    pub(crate) fn primary_field_focused_for_test(&self, window: &Window, cx: &App) -> bool {
        self.field().read(cx).focus_handle().is_focused(window)
    }

    #[cfg(test)]
    pub(crate) fn host_filter_focused_for_test(&self, window: &Window, cx: &App) -> bool {
        self.host_picker
            .as_ref()
            .and_then(|picker| picker.filter_field.as_ref())
            .is_some_and(|field| field.read(cx).focus_handle().is_focused(window))
    }

    #[cfg(test)]
    pub(crate) fn pending_start_for_test(&self) -> bool {
        self.pending.is_some()
    }

    #[cfg(test)]
    pub(crate) fn stage_catalog_gate_for_test(&mut self) -> crate::test_support::StagedReplyHandle {
        let (gate, handle) = crate::test_support::StagedReplyGate::pair();
        self.catalog_test_gates.push_back(gate);
        handle
    }

    #[cfg(test)]
    pub(crate) fn stage_launch_gate_for_test(&mut self) -> crate::test_support::StagedReplyHandle {
        let (gate, handle) = crate::test_support::StagedReplyGate::pair();
        self.launch_test_gates.push_back(gate);
        handle
    }

    #[cfg(test)]
    pub(crate) fn reload_host_catalog_for_test(
        &mut self,
        computer: Option<runner_core::remote::Computer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.catalog_loaded = false;
        self.catalog_requested = false;
        self.fetch_host_catalog(computer, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn set_update_retry_for_test(&mut self, runtime: Runtime, cx: &mut Context<Self>) {
        self.nav_gen = self.nav_gen.wrapping_add(1);
        self.update_retry = Some(UpdateRetry {
            runtime,
            gate: None,
            action: UpdateAction::Chat(LaunchRequest {
                key: None,
                pane: None,
                scope: ProjectScope::Root,
                cwd: None,
                worktree: None,
                initial_prompt: None,
            }),
            requested: false,
            ready: false,
        });
        cx.notify();
    }

    fn load_host(
        &mut self,
        computer: Option<runner_core::remote::Computer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fetch_host_catalog(computer, window, cx);
    }

    fn refresh_host_catalog(
        &mut self,
        computer: Option<runner_core::remote::Computer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.client.is_remote() {
            return;
        }
        self.fetch_host_catalog(computer, window, cx);
    }

    fn sync_remote_launcher_readiness(
        &mut self,
        clients: &Entity<crate::surfaces::remote_client::model::ClientState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.client.is_remote() {
            return;
        }
        let Some(computer_id) = self.client.target.computer_id().map(str::to_owned) else {
            return;
        };
        let state = clients.read(cx);
        let connection = state.connection(&computer_id);
        let computer = state
            .computers
            .iter()
            .find(|c| c.id == computer_id)
            .cloned();
        if connection != crate::surfaces::remote_client::Connection::Connected {
            self.loading = false;
            self.error = Some(
                crate::i18n::text(
                    if connection == crate::surfaces::remote_client::Connection::Reconnecting {
                        "client.reconnecting_banner"
                    } else {
                        "client.offline"
                    },
                )
                .to_owned(),
            );
            cx.notify();
            return;
        }
        if !self.client.valid() {
            // Do not mutate `self.client` in place across generations; let `NativeRoot`
            // re-render and replace this stale launcher via `take_replaced_page_project`.
            if let Some(root) = self.root.upgrade() {
                root.update(cx, |_, cx| cx.notify());
            }
            return;
        }
        if self.client.discovery_failed() {
            self.loading = false;
            self.error = Some(crate::i18n::text("launcher.unavailable").to_owned());
            cx.notify();
            return;
        }
        if !self.catalog_requested && self.client.features_discovered() {
            self.error = None;
            self.enforce_step_support(Some(window), cx);
            self.fetch_host_catalog(computer, window, cx);
        }
    }

    // The sidebar can learn about a new project before an open launcher does.
    fn awaiting_host_project(&self) -> bool {
        self.client.is_remote() && self.honors_displayed_cwd && self.project.chosen().is_none()
    }

    fn fetch_host_catalog(
        &mut self,
        computer: Option<runner_core::remote::Computer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        if let Some(computer_id) = client.target.computer_id() {
            let connection = self
                .store
                .read(cx)
                .remote_clients
                .read(cx)
                .connection(computer_id);
            if connection != crate::surfaces::remote_client::Connection::Connected {
                self.loading = false;
                self.error = Some(
                    crate::i18n::text(
                        if connection == crate::surfaces::remote_client::Connection::Reconnecting {
                            "client.reconnecting_banner"
                        } else {
                            "client.offline"
                        },
                    )
                    .to_owned(),
                );
                cx.notify();
                return;
            }
        }
        if !client.valid() {
            self.loading = false;
            self.error = Some(crate::i18n::text("client.reconnecting_banner").to_owned());
            cx.notify();
            return;
        }
        if client.discovery_failed() {
            self.loading = false;
            self.error = Some(crate::i18n::text("launcher.unavailable").to_owned());
            cx.notify();
            return;
        }
        if !client.features_discovered() {
            // Capability discovery is still in flight; keep loading until remote_clients notifies.
            self.loading = true;
            self.error = None;
            cx.notify();
            return;
        }
        if !client.supports(&["catalog", "startChat"]) {
            self.loading = false;
            self.error = Some(crate::i18n::text("launcher.unavailable").to_owned());
            cx.notify();
            return;
        }
        self.enforce_step_support(Some(window), cx);
        self.error = None;
        self.catalog_requested = true;
        self.catalog_gen = self.catalog_gen.wrapping_add(1);
        let generation = self.catalog_gen;
        if !self.catalog_loaded || self.awaiting_host_project() {
            self.loading = true;
        }
        let task = cx.background_spawn(async move { client.catalog() });
        #[cfg(test)]
        let test_gate = self.catalog_test_gates.pop_front();
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            #[cfg(test)]
            let _applied = match test_gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let _ = weak.update_in(cx, |this, _, cx| {
                if this.catalog_gen != generation {
                    return;
                }
                this.loading = false;
                if !this.client.valid() {
                    return;
                }
                match result {
                    Ok(catalog) => this.apply_host_catalog(catalog, computer, cx),
                    Err(error) => {
                        this.error = Some(error.to_string());
                        this.error_wsl_hint = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_host_catalog(
        &mut self,
        catalog: runner_core::companion::Catalog,
        computer: Option<runner_core::remote::Computer>,
        cx: &mut Context<Self>,
    ) {
        let initial = !self.catalog_loaded;
        self.catalog_loaded = true;
        self.error = None;
        self.error_wsl_hint = false;
        if initial {
            let owner = cx.weak_entity();
            self.project = ProjectField::new(
                "launcher-project",
                ProjectChoice::host(&catalog),
                false,
                self.initial_project.clone(),
                (self.pane.is_some() && !self.default_page) || self.page_project.is_some(),
                Rc::new(move |id, _, cx| {
                    let _ = owner.update(cx, |this, cx| this.choose_project(&id, cx));
                }),
                cx,
            );
            let owner = cx.weak_entity();
            self.project.select().update(cx, |select, cx| {
                select.set_inline_trigger(true, cx);
                select.set_on_close(Rc::new(move |window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.focus(window, cx);
                        this.reveal_stop_in_column(LauncherStop::PrimaryField);
                        cx.notify();
                    });
                }));
            });
        } else {
            self.project.set_choices(ProjectChoice::host(&catalog), cx);
        }
        let explicit_project = self.page_project.is_some() || self.honors_displayed_cwd;
        if explicit_project && self.project.chosen().is_none() {
            self.retarget_page(None, false, cx);
        } else if (explicit_project || (initial && self.cwd.read(cx).text().is_empty()))
            && !self.changed_directory
            && self.new_worktree.is_none()
            && let Some(path) = self
                .project
                .chosen()
                .and_then(|project| project.path.clone())
            && path != self.cwd.read(cx).text()
        {
            self.cwd.update(cx, |input, cx| input.reset(path, cx));
        }
        if explicit_project {
            self.honors_displayed_cwd =
                self.project.chosen().is_some() && !self.cwd.read(cx).text().trim().is_empty();
        }
        self.roles = catalog.roles.clone().into_iter().map(Into::into).collect();
        self.runtimes = catalog
            .runtimes
            .iter()
            .filter_map(RuntimeChoice::remote)
            .collect();
        let supported = catalog
            .runtimes
            .iter()
            .filter(|runtime| !runtime.below_minimum)
            .filter_map(|runtime| Runtime::parse(&runtime.name))
            .collect::<Vec<_>>();
        let target = self.client.target.clone();
        let _ = self.root.update(cx, |root, _| {
            root.clear_unblocked_gates(&target, &supported)
        });
        self.crews = mission::host_crews(&catalog);
        self.enforce_step_support(None, cx);
        self.settle_goal_crew(cx);
        self.apply_role_preselect(cx);
        self.host_account = catalog
            .accounts
            .iter()
            .find(|account| account.id == catalog.active_account)
            .map(|account| account.name.clone());
        if self.folder_picker.is_none() {
            if let Some(computer) = computer {
                let input = self.cwd.clone();
                let return_focus = self.field().read(cx).focus_handle();
                let client = self.client.clone();
                let popup_width = px(320. * self.store.read(cx).settings.app_zoom);
                let picker = cx.new(|cx| {
                    let mut picker = FolderPicker::new(
                        client,
                        computer.name,
                        computer.info.platform,
                        input,
                        crate::surfaces::front_page::folder_picker::choices(&catalog),
                        cx,
                    );
                    picker.return_focus(Some(return_focus));
                    picker.set_popup_width(popup_width);
                    picker.set_align_right(true);
                    picker
                });
                self.subscriptions
                    .push(cx.observe(&picker, |_, _, cx| cx.notify()));
                self.subscriptions
                    .push(cx.subscribe(&picker, |this, _, _: &FolderChosen, cx| {
                        this.new_worktree = None;
                        this.checkout_picker = None;
                        this.error = None;
                        this.changed_directory = true;
                        let path = this.cwd.read(cx).text().to_owned();
                        this.project.picked(&path, cx);
                        this.sync_sample_prompt_to_cwd(cx);
                        this.refresh_checkout_state(cx);
                        cx.notify();
                    }));
                self.folder_picker = Some(picker);
            }
        }
        if self.default_page && self.new_worktree.is_none() {
            if initial && self.initial_project.is_none() {
                self.refresh_checkout_state(cx);
            } else {
                self.refresh_checkout_details(cx);
            }
        }
    }

    fn build_chat_rows(&self, entries: &[SearchEntry], query: &str) -> Vec<Row> {
        let recent = self.recents.entries(&computer_key(&self.client.target));
        model::ranked(entries, recent, &self.default_runtime, query)
            .into_iter()
            .map(|entry| {
                let role = match &entry.key {
                    EntryKey::Role(id) => self.roles.iter().find(|role| &role.id == id),
                    _ => None,
                };
                let runtime = self
                    .runtimes
                    .iter()
                    .find(|runtime| runtime.name.key() == entry.runtime);
                let unavailable = runtime.is_none_or(|runtime| !runtime.available);
                let detail = if unavailable {
                    crate::i18n::text("launcher.unavailable").into()
                } else if let Some(role) = role {
                    let mut detail = format!(
                        "{} · {}",
                        crate::i18n::text("launcher.role"),
                        runtime.unwrap().display_name
                    );
                    for value in [&role.model, &role.effort].into_iter().flatten() {
                        detail.push_str(" · ");
                        detail.push_str(value);
                    }
                    detail
                } else {
                    crate::i18n::text("launcher.agent").into()
                };
                let detail = if entry.runtime == "claude-code" {
                    self.host_account
                        .as_ref()
                        .map(|account| format!("{detail} · {account}"))
                        .unwrap_or(detail)
                } else {
                    detail
                };
                Row {
                    choice: Choice::Chat(entry.key.clone()),
                    name: entry.name.clone(),
                    detail,
                    runtime: Some(entry.runtime.clone()),
                    avatar: role.map(|role| role.handle.clone()),
                    crew: None,
                    pinned: false,
                    count_badge: None,
                    unavailable,
                    dimmed: unavailable,
                    previously_used: recent.iter().any(|recent| recent.key == entry.key),
                    used_at: recent
                        .iter()
                        .find(|recent| recent.key == entry.key)
                        .and_then(|recent| recent.used_at),
                }
            })
            .collect()
    }

    pub(super) fn apply_role_preselect(&mut self, cx: &App) {
        if self.role_preselect_overridden {
            return;
        }
        let Step::Roles(Some(target)) = &self.step else {
            self.role_preselect_missing = false;
            return;
        };
        if self.loading || (self.client.is_remote() && !self.catalog_loaded) {
            return;
        }
        let (rows, _, visible_ranked) = self.rows_layout(cx);
        let index = rows.iter().position(|row| match (&row.choice, target) {
            (Choice::Chat(EntryKey::Role(id)), RolePreselect::Id(wanted)) => id == wanted,
            (Choice::Chat(EntryKey::Role(_)), RolePreselect::Handle(wanted)) => {
                row.avatar.as_deref() == Some(wanted.as_str())
            }
            _ => false,
        });
        if let Some(index) = index {
            self.selected = index;
            self.role_preselect_missing = false;
            self.reveal_selected_in_column.set(true);
            let ranked = rows.iter().filter(|row| !row.pinned).count();
            if index < ranked && ranked > visible_ranked {
                self.list_scroll.scroll_to_item(index);
            }
        } else {
            self.role_preselect_missing = true;
        }
    }

    fn rows(&self, cx: &App) -> (Vec<Row>, usize) {
        let (rows, total, _) = self.rows_layout(cx);
        (rows, total)
    }

    fn rows_layout(&self, cx: &App) -> (Vec<Row>, usize, usize) {
        if self.awaiting_host_project() {
            return (Vec::new(), 0, 0);
        }
        let (mut rows, total) = match self.step {
            Step::Goal(_) => return (Vec::new(), 0, 0),
            Step::Crews => (self.crew_rows(cx), self.crews.len()),
            Step::Roles(_) => {
                let mut entries = Vec::new();
                if self.client.supports(&["catalog", "startChat", "layout"]) {
                    entries.extend(self.roles.iter().map(|role| SearchEntry {
                        key: EntryKey::Role(role.id.clone()),
                        name: role.display_name.clone(),
                        runtime: role.runtime.clone(),
                        handle: role.handle.clone(),
                    }));
                }
                let total = entries.len();
                let query = self.query.read(cx).text();
                (self.build_chat_rows(&entries, query), total)
            }
            Step::Start => {
                let mut entries = Vec::new();
                let chat = self.client.supports(&["catalog", "startChat", "layout"]);
                if chat {
                    entries.extend(
                        self.runtimes
                            .iter()
                            .filter(|runtime| runtime.enabled && runtime.available)
                            .map(|runtime| SearchEntry {
                                key: EntryKey::Agent(runtime.name.to_string()),
                                name: runtime.display_name.clone(),
                                runtime: runtime.name.to_string(),
                                handle: String::new(),
                            }),
                    );
                    entries.extend(self.roles.iter().map(|role| SearchEntry {
                        key: EntryKey::Role(role.id.clone()),
                        name: role.display_name.clone(),
                        runtime: role.runtime.clone(),
                        handle: role.handle.clone(),
                    }));
                }
                let total = entries.len();
                let query = self.query.read(cx).text();
                let mut rows = self.build_chat_rows(&entries, query);
                if self.offers_missions() && !query.is_empty() {
                    rows.extend(self.typed_crew_rows(query, cx));
                }
                // Exact case-insensitive search promotion (#1817): promote the
                // matching available tool to row 1 for Return.
                if let Some(promoted) = model::exact_tool_promotion(query) {
                    let (files_avail, changes_avail) = self.files_shortcut_availability(cx);
                    let count = self.review_count(cx);
                    let settings = &self.store.read(cx).settings;
                    let promoted_row = match promoted {
                        model::PromotedTool::Files if files_avail => Some(Row {
                            choice: Choice::Files,
                            name: crate::i18n::text("ui.files").into(),
                            detail: crate::i18n::text("launcher.files_subtitle").into(),
                            runtime: None,
                            avatar: None,
                            crew: None,
                            pinned: false,
                            count_badge: settings.changes_view.then_some(count).flatten(),
                            unavailable: false,
                            dimmed: false,
                            used_at: None,
                            previously_used: false,
                        }),
                        model::PromotedTool::Changes if changes_avail => Some(Row {
                            choice: Choice::Changes,
                            name: crate::i18n::text("ui.changes").into(),
                            detail: crate::i18n::text("launcher.changes_subtitle").into(),
                            runtime: None,
                            avatar: None,
                            crew: None,
                            pinned: false,
                            count_badge: count,
                            unavailable: false,
                            dimmed: false,
                            used_at: None,
                            previously_used: false,
                        }),
                        model::PromotedTool::Terminal
                            if self.client.supports(&["startShell", "layout"]) =>
                        {
                            Some(Row {
                                choice: Choice::Terminal,
                                name: crate::i18n::text("launcher.terminal").into(),
                                detail: String::new(),
                                runtime: None,
                                avatar: None,
                                crew: None,
                                pinned: false,
                                count_badge: None,
                                unavailable: false,
                                dimmed: false,
                                used_at: None,
                                previously_used: false,
                            })
                        }
                        _ => None,
                    };
                    if let Some(row) = promoted_row {
                        rows.insert(0, row);
                    }
                }
                if self.client.supports(&["startShell", "layout"]) {
                    rows.push(Row::pinned(
                        Choice::Terminal,
                        crate::i18n::text("launcher.terminal"),
                        "",
                    ));
                }
                if let Some((choice, disabled_worktree, count)) = self.footer_files_tile(cx) {
                    let label = match choice {
                        Choice::Changes => crate::i18n::text("ui.changes"),
                        _ => crate::i18n::text("ui.files"),
                    };
                    let mut tile = Row::pinned(choice, label, "");
                    tile.count_badge = count;
                    tile.unavailable = disabled_worktree;
                    tile.dimmed = disabled_worktree;
                    rows.push(tile);
                }
                if self.offers_missions() {
                    rows.push(Row::pinned(
                        Choice::Mission,
                        crate::i18n::text("launcher.mission"),
                        if self.crews.is_empty() {
                            crate::i18n::text("launcher.no_crews_yet")
                        } else {
                            crate::i18n::text("ui.work_with_a_crew_of_agents")
                        },
                    ));
                }
                (rows, total)
            }
        };
        let ranked = rows.iter().filter(|row| !row.pinned).count();
        let pinned_count = rows.len() - ranked;
        let horizontal_footer = self.step == Step::Start;
        let fit_pinned_rows = if horizontal_footer {
            usize::from(pinned_count > 0)
        } else {
            pinned_count
        };
        let visible_ranked = if let (false, Some(height)) = (self.default_page, self.height) {
            let (fit_ranked, keep_pinned) = model::fit_rows(height, ranked, fit_pinned_rows);
            let pinned = rows.split_off(ranked);
            if fit_ranked == 0 {
                rows.clear();
            }
            if horizontal_footer {
                if keep_pinned > 0 {
                    rows.extend(pinned);
                }
            } else {
                rows.extend(pinned.into_iter().take(keep_pinned));
            }
            fit_ranked
        } else {
            ranked.min(model::MAX_VISIBLE_ROWS)
        };
        (rows, total, visible_ranked)
    }

    fn on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.field().read(cx).is_composing()
            || event.keystroke.modifiers.platform
            || event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
            || event.keystroke.modifiers.function
        {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let shift = event.keystroke.modifiers.shift;
        let empty = self.field().read(cx).text().is_empty();
        match (&self.step, key) {
            (Step::Start, "escape") if self.pane.is_none() => {
                self.leave_page(window, cx);
                return true;
            }
            (Step::Goal(_), "enter") if !shift && self.new_worktree_allows_start() => {
                self.start_mission(window, cx);
                return true;
            }
            (Step::Goal(_), "enter") if !shift => {
                return true;
            }
            (Step::Goal(_), "escape") => {
                self.open_step(Step::Crews, window, cx);
                return true;
            }
            (Step::Goal(_), "backspace") if empty => {
                self.open_step(Step::Crews, window, cx);
                return true;
            }
            (Step::Goal(_), _) => return false,
            (Step::Crews, "enter") if shift => {
                if self.offers_empty_missions() {
                    self.start(Choice::EmptyMission, false, window, cx);
                }
                return true;
            }
            (Step::Crews | Step::Roles(_), "escape" | "backspace") if key == "escape" || empty => {
                self.leave_crews(window, cx);
                return true;
            }
            _ => {}
        }
        let (rows, _, visible_ranked) = self.rows_layout(cx);
        let ranked = rows.iter().filter(|row| !row.pinned).count();
        let selected = self.selected.min(rows.len().saturating_sub(1));
        let horizontal_footer = self.step == Step::Start;
        match model::key_result_with_footer(
            key,
            empty,
            selected,
            ranked,
            rows.len() - ranked,
            horizontal_footer,
        ) {
            KeyResult::Select(index) => {
                let index = if self.role_preselect_missing && key == "down" {
                    0
                } else {
                    index
                };
                self.selected = index;
                self.role_preselect_overridden = true;
                self.role_preselect_missing = false;
                self.reveal_selected_in_column.set(true);
                if index < ranked && ranked > visible_ranked {
                    self.list_scroll.scroll_to_item(index);
                }
                cx.notify();
                true
            }
            KeyResult::Start(index) => {
                if key == "enter" && self.role_preselect_missing {
                    return true;
                }
                if let Some(row) = rows.get(index) {
                    self.start(row.choice.clone(), row.unavailable, window, cx);
                }
                true
            }
            KeyResult::Clear => {
                self.query.update(cx, |input, cx| input.reset("", cx));
                true
            }
            KeyResult::Text => false,
        }
    }

    fn start(
        &mut self,
        choice: Choice,
        unavailable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some()
            || unavailable
            || self.awaiting_host_project()
            || !self.client.valid()
            || !self.new_worktree_allows_start()
        {
            return;
        }
        match choice {
            Choice::Mission => return self.open_step(Step::Crews, window, cx),
            Choice::EmptyMission => {
                if self.offers_empty_missions() {
                    self.open_step(Step::Goal(None), window, cx);
                }
                return;
            }
            Choice::Crew(id) => return self.pick_crew(id, window, cx),
            Choice::Files | Choice::Changes => {
                if self.files_actions_blocked() {
                    return;
                }
                let Some(root) = self.root.upgrade() else {
                    return;
                };
                let cwd = normalized_value(self.cwd.read(cx).text()).map(PathBuf::from);
                let origin = if self.default_page {
                    crate::surfaces::panes::PeerFilesOrigin::NewTabLauncher {
                        empty_tab_id: self.pane.as_ref().map(|pane| pane.tab_id.clone()),
                        project_id: self.scope().project_id().map(str::to_owned),
                        cwd,
                    }
                } else if let Some(pane) = self.pane.as_ref() {
                    crate::surfaces::panes::PeerFilesOrigin::SplitLauncher {
                        tab_id: pane.tab_id.clone(),
                        pane_id: pane.pane_id.clone(),
                        cwd,
                    }
                } else {
                    crate::surfaces::panes::PeerFilesOrigin::NewTabLauncher {
                        empty_tab_id: None,
                        project_id: self.scope().project_id().map(str::to_owned),
                        cwd,
                    }
                };
                let intent = match choice {
                    Choice::Changes => crate::surfaces::panes::PeerFilesIntent::ShowChanges {
                        force_uncommitted: true,
                    },
                    _ => crate::surfaces::panes::PeerFilesIntent::ShowFiles,
                };
                window.defer(cx, move |window, cx| {
                    root.update(cx, |root, cx| {
                        root.open_peer_files(origin, intent, window, cx);
                    });
                });
                return;
            }
            Choice::Chat(_) | Choice::Terminal => {}
        }
        let Some(root) = self.root.upgrade() else {
            return;
        };
        self.error = None;
        self.error_wsl_hint = false;
        self.nav_gen = self.nav_gen.wrapping_add(1);
        self.pending = Some(choice.clone());
        let scope = self.scope();
        let path = normalized_value(self.cwd.read(cx).text());
        let worktree = self.worktree_spec();
        let worktree_cwd = self.worktree_repo_cwd();
        let pane = self.pane.clone();
        let launcher = cx.entity();
        match choice {
            Choice::Mission
            | Choice::EmptyMission
            | Choice::Crew(_)
            | Choice::Files
            | Choice::Changes => {}
            Choice::Terminal => {
                let cwd = if worktree.is_some() {
                    worktree_cwd.or(path)
                } else {
                    path
                };
                let request = LaunchRequest {
                    key: None,
                    pane,
                    scope,
                    cwd,
                    worktree,
                    initial_prompt: None,
                };
                window.defer(cx, move |window, cx| {
                    root.update(cx, |root, cx| {
                        root.launch_from_launcher(launcher, request, false, window, cx)
                    })
                });
            }
            Choice::Chat(key) => {
                let role = match &key {
                    EntryKey::Role(id) => self.roles.iter().find(|role| &role.id == id),
                    _ => None,
                };
                let cwd = if worktree.is_some() {
                    worktree_cwd.or(path)
                } else {
                    launcher_directory(
                        role,
                        path,
                        self.changed_directory || self.honors_displayed_cwd,
                    )
                };
                let request = LaunchRequest {
                    key: Some(key),
                    pane,
                    scope,
                    cwd,
                    worktree,
                    initial_prompt: None,
                };
                window.defer(cx, move |window, cx| {
                    root.update(cx, |root, cx| {
                        root.launch_from_launcher(launcher, request, false, window, cx)
                    })
                });
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn choose_project_for_test(&mut self, id: &str, cx: &mut Context<Self>) {
        self.choose_project(id, cx);
    }

    fn choose_project(&mut self, id: &str, cx: &mut Context<Self>) {
        let current = self.cwd.read(cx).text().to_owned();
        let default = self.default_directory(cx);
        let is_unbound_project = !id.is_empty()
            && self
                .project
                .choice(id)
                .is_some_and(|choice| choice.path.is_none());
        let start = if is_unbound_project || default.is_empty() {
            &current
        } else {
            &default
        };
        if let Some(path) = self.project.choose(id, start) {
            self.new_worktree = None;
            self.checkout_picker = None;
            self.error = None;
            self.error_wsl_hint = false;
            if path != current.trim() {
                self.cwd.update(cx, |input, cx| input.reset(path, cx));
                self.sync_sample_prompt_to_cwd(cx);
            }
            self.refresh_checkout_details(cx);
        }
        if !is_unbound_project {
            self.changed_directory = false;
            self.honors_displayed_cwd = self.project.chosen().is_some();
        }
        cx.notify();
    }

    fn change_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        self.host_picker = None;
        if let Some(picker) = self.folder_picker.clone() {
            let return_focus = self.field().read(cx).focus_handle();
            let popup_width = px(320. * self.store.read(cx).settings.app_zoom);
            picker.update(cx, |picker, cx| {
                picker.return_focus(Some(return_focus));
                picker.set_popup_width(popup_width);
                picker.toggle(window, cx);
            });
            return;
        }
        if self.client.is_remote() {
            return;
        }
        let task = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::text("ui.pick_a_working_directory").into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            let path = path.to_string_lossy().into_owned();
                            this.new_worktree = None;
                            this.checkout_picker = None;
                            this.error = None;
                            this.error_wsl_hint = false;
                            this.project.picked(&path, cx);
                            this.cwd.update(cx, |input, cx| input.reset(path, cx));
                            this.changed_directory = true;
                            this.sync_sample_prompt_to_cwd(cx);
                            this.refresh_checkout_state(cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    error => {
                        this.error = Some(format!("{error:?}"));
                        this.error_wsl_hint = false;
                    }
                }
                let should_focus = this.pending.is_none()
                    && this.update_retry.is_none()
                    && this
                        .root
                        .upgrade()
                        .is_some_and(|root| claims_focus(root.read(cx), this.pane.as_ref()));
                if should_focus {
                    this.focus(window, cx);
                    this.reveal_stop_in_column(LauncherStop::PrimaryField);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn local_default_directory(settings: &AppSettings) -> Option<String> {
    normalized_value(&settings.default_working_dir).or_else(|| {
        runner_core::app_paths::home_dir().map(|path| path.to_string_lossy().into_owned())
    })
}

fn latest_project_tab_cwd(store: &AppStore, project_id: &str) -> Option<String> {
    let project_node_id = store
        .nodes
        .iter()
        .find(|node| {
            node.node_type == runner_core::protocol::node::NodeType::Project
                && node.ref_id.as_deref() == Some(project_id)
        })?
        .id
        .as_str();
    let parse_ts = |value: &str| {
        chrono::DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|dt| (dt.timestamp(), dt.timestamp_subsec_nanos()))
    };
    store
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| {
            node.node_type == runner_core::protocol::node::NodeType::Tab
                && node.parent_id.as_deref() == Some(project_node_id)
        })
        .filter_map(|(index, node)| {
            let layout = PaneLayout::from_node_row(node).ok()?;
            let mut session_ids = Vec::new();
            if let Some(focused) = layout.focused_session_id() {
                session_ids.push(focused);
            }
            for leaf in layout.root.leaves() {
                if let Some(session_id) = leaf.session_id.as_deref() {
                    if !session_ids.contains(&session_id) {
                        session_ids.push(session_id);
                    }
                }
            }
            let (entry, cwd) = session_ids.into_iter().find_map(|session_id| {
                let live = store
                    .bridge
                    .session(session_id)
                    .and_then(|terminal| terminal.live_cwd());
                let entry = store.session_details.get(session_id).or_else(|| {
                    store
                        .sessions
                        .iter()
                        .find(|entry| entry.session_id == session_id)
                });
                let cwd =
                    super::shell_start_cwd(live, entry.and_then(|entry| entry.cwd.as_deref()))
                        .and_then(|cwd| normalized_value(&cwd))?;
                Some((entry, cwd))
            })?;
            let activity_ts = [
                node.last_viewed_at.as_deref().and_then(parse_ts),
                node.last_completed_at.as_deref().and_then(parse_ts),
                entry.and_then(|entry| {
                    entry
                        .started_at
                        .map(|dt| (dt.timestamp(), dt.timestamp_subsec_nanos()))
                }),
                entry.and_then(|entry| {
                    entry
                        .stopped_at
                        .map(|dt| (dt.timestamp(), dt.timestamp_subsec_nanos()))
                }),
                parse_ts(&node.created_at),
            ]
            .into_iter()
            .flatten()
            .max();
            Some(((activity_ts, node.position, index), cwd))
        })
        .max_by_key(|(key, _)| *key)
        .map(|(_, cwd)| cwd)
}

fn claims_focus(root: &NativeRoot, pane: Option<&PaneKey>) -> bool {
    root.front_page_is_chat()
        && !root.create_modal_open()
        && pane.is_none_or(|pane| {
            root.front_page_layout()
                .is_some_and(|layout| layout.focused_pane_id == pane.pane_id)
                && !root.panes.is_pane_closing(pane)
                && !root.remote_client.pane_closing(pane)
        })
}

fn highlighted(name: &str, query: &str) -> AnyElement {
    let query = query.to_lowercase();
    let mut text = div()
        .flex()
        .min_w(px(0.))
        .overflow_hidden()
        .text_size(rems(13. / 16.));
    if query.is_empty() {
        return text.child(name.to_owned()).into_any_element();
    }
    let lower = name.to_lowercase();
    let mut start = 0;
    for (offset, matched) in lower.match_indices(&query) {
        // Case folding can change UTF-8 lengths; keep all slices on original character boundaries.
        let original_start = lower[..offset].chars().count();
        let original_end = original_start + matched.chars().count();
        let boundaries = name
            .char_indices()
            .map(|(index, _)| index)
            .chain([name.len()])
            .collect::<Vec<_>>();
        if let (Some(&a), Some(&b)) = (boundaries.get(original_start), boundaries.get(original_end))
        {
            if a >= start {
                text = text.child(name[start..a].to_owned()).child(
                    div()
                        .text_color(theme::accent())
                        .child(name[a..b].to_owned()),
                );
                start = b;
            }
        }
    }
    text.child(name[start..].to_owned()).into_any_element()
}

fn last_use(timestamp: Option<i64>) -> String {
    let Some(time) = timestamp.and_then(|time| chrono::DateTime::from_timestamp(time, 0)) else {
        return crate::i18n::text("launcher.never_used").into();
    };
    let now = chrono::Local::now();
    let local = time.with_timezone(&chrono::Local);
    let hours = (now.timestamp() - time.timestamp()).max(0) / 3600;
    if hours == 0 {
        crate::i18n::text("launcher.just_now").into()
    } else if hours < 24 && local.date_naive() == now.date_naive() {
        crate::i18n::tf("launcher.hours_ago", &[("hours", hours.to_string())])
    } else if local.date_naive() == now.date_naive() - chrono::Duration::days(1) {
        crate::i18n::text("launcher.yesterday").into()
    } else {
        local.format("%Y-%m-%d").to_string()
    }
}

fn scroll_fades(scroll: &ScrollHandle) -> (bool, bool) {
    let max = scroll.max_offset().y;
    if max < px(1.) {
        return (false, false);
    }
    let scrolled = (-scroll.offset().y).clamp(px(0.), max);
    (scrolled > px(0.5), scrolled < max - px(0.5))
}

impl Render for ChatLauncher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.update_retry.is_some() {
            return self.render_update_wait(cx);
        }

        if let Some(wt) = &mut self.new_worktree
            && wt.base_dimmed()
        {
            if let Some(picker) = wt.base_picker.take() {
                picker.return_focus.focus(window, cx);
            } else if wt.base_focus.is_focused(window) {
                wt.branch_field.read(cx).focus_handle().focus(window, cx);
            }
        }
        if !self.any_picker_open(cx)
            && ((!self.has_checkout_stop() && self.checkout_focus.is_focused(window))
                || (self.project.select().read(cx).is_disabled()
                    && self
                        .project
                        .select()
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)))
        {
            self.focus(window, cx);
        }

        // Opening a tab or closing a dialog parks focus on the window or tab, where the
        // launcher's keys never arrive.
        let reclaim = self.pending.is_none()
            && !self.any_picker_open(cx)
            && self.root.upgrade().is_some_and(|root| {
                let root = root.read(cx);
                window
                    .focused(cx)
                    .is_none_or(|focus| focus == root.root_focus || focus == root.chat_focus)
                    && claims_focus(root, self.pane.as_ref())
            });
        if reclaim {
            self.focus(window, cx);
        }
        let (rows, total, visible_ranked) = self.rows_layout(cx);
        let query = self.query.read(cx).text().to_owned();
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        let ranked_count = rows.iter().filter(|row| !row.pinned).count();
        let overflows = ranked_count > visible_ranked && visible_ranked > 0;
        let overrides = self.keymap_overrides.clone();
        let split = !self.default_page;
        let goal_step = matches!(self.step, Step::Goal(_));
        let list_focused = !goal_step && self.query.read(cx).focus_handle().is_focused(window);
        let selected_row_bg = if list_focused {
            theme::surface_selected()
        } else {
            theme::with_alpha(
                theme::surface_selected(),
                if theme::active_variant().is_light() {
                    0.52
                } else {
                    0.4
                },
            )
        };
        let hide_card = goal_step || (split && rows.is_empty() && !self.loading && total > 0);
        let tight = split && self.height.is_some_and(model::search_is_tight);
        let mut card = div()
            .debug_selector(|| "LAUNCHER_CARD".into())
            .flex()
            .flex_col()
            .p(rems(4. / 16.))
            .rounded(rems(10. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel());
        if self.loading {
            card = card.child(div().p_3().child(crate::i18n::text("ui.loading")));
        }
        if self.step == Step::Start
            && total == 0
            && !self.loading
            && self.client.supports(&["catalog", "startChat"])
        {
            card = card.child(
                div()
                    .p_3()
                    .text_size(theme::text_ui())
                    .text_color(theme::muted())
                    .child(crate::i18n::text("ui.no_agents_available"))
                    .children((!self.client.is_remote()).then(|| {
                        div()
                            .id("launcher-agents-settings")
                            .cursor_pointer()
                            .text_color(theme::accent())
                            .child(crate::i18n::text("launcher.agents_settings"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(root) = this.root.upgrade() {
                                    root.update(cx, |root, cx| {
                                        root.enter_settings_route(Some("agents"), window, cx);
                                    });
                                }
                            }))
                    })),
            );
        }
        let zero_roles =
            matches!(self.step, Step::Roles(_)) && self.roles.is_empty() && !self.loading;
        if zero_roles {
            let root_create = self.root.clone();
            let remote = self.client.is_remote();
            card = card.child(
                div()
                    .debug_selector(|| "LAUNCHER_NO_ROLES".into())
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap(rems(8. / 16.))
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(crate::i18n::text("launcher.no_roles_yet")),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(if remote {
                                crate::i18n::text(
                                    "ui.no_roles_yet_on_this_computer_create_one_on_the_host_first",
                                )
                            } else {
                                crate::i18n::text("launcher.no_roles_hint")
                            }),
                    )
                    .when(!remote, |banner| {
                        banner.child(
                            div().flex().items_center().gap_2().child(
                                Button::new(
                                    "launcher-no-roles-create",
                                    crate::i18n::text("ui.new_role"),
                                )
                                .debug_selector("LAUNCHER_NO_ROLES_CREATE")
                                .size(runner_app::ui::ButtonSize::Sm)
                                .variant(ButtonVariant::Secondary)
                                .on_press(move |window, cx| {
                                    let _ = root_create.update(cx, |root, cx| {
                                        root.open_create_role(window, cx);
                                    });
                                }),
                            ),
                        )
                    }),
            );
        }
        let zero_crews = self.step == Step::Crews && self.crews.is_empty() && !self.loading;
        if zero_crews {
            let root_create = self.root.clone();
            let root_setup = self.root.clone();
            let remote = self.client.is_remote();
            card = card.child(
                div()
                    .debug_selector(|| "LAUNCHER_NO_CREWS".into())
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap(rems(8. / 16.))
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(crate::i18n::text("launcher.no_crews_yet")),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(crate::i18n::text("launcher.no_crews_hint")),
                    )
                    .when(!remote, |banner| {
                        banner.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new(
                                        "launcher-no-crews-create",
                                        crate::i18n::text("launcher.create_crew"),
                                    )
                                    .debug_selector("LAUNCHER_NO_CREWS_CREATE")
                                    .size(runner_app::ui::ButtonSize::Sm)
                                    .variant(ButtonVariant::Secondary)
                                    .on_press(
                                        move |window, cx| {
                                            let _ = root_create.update(cx, |root, cx| {
                                                root.open_create_crew(window, cx);
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(
                                        "launcher-no-crews-setup",
                                        crate::i18n::text("launcher.open_setup"),
                                    )
                                    .debug_selector("LAUNCHER_NO_CREWS_SETUP")
                                    .icon("list-checks.svg")
                                    .size(runner_app::ui::ButtonSize::Sm)
                                    .variant(ButtonVariant::Secondary)
                                    .on_press(
                                        move |window, cx| {
                                            let _ = root_setup.update(cx, |root, cx| {
                                                root.open_setup(window, cx);
                                            });
                                        },
                                    ),
                                ),
                        )
                    }),
            );
            if !rows.is_empty() {
                card = card.child(div().h(px(1.)).mx_2().my_1().bg(theme::border()));
            }
        }
        let horizontal_footer = self.step == Step::Start;
        let mut ranked_elements = Vec::with_capacity(ranked_count);
        let mut pinned_elements = Vec::with_capacity(rows.len().saturating_sub(ranked_count));
        let mut footer_tiles: Vec<(usize, Row)> = Vec::new();
        for (index, row) in rows.into_iter().enumerate() {
            let pinned = row.pinned;
            if pinned && horizontal_footer {
                footer_tiles.push((index, row));
                continue;
            }
            let selected = !self.role_preselect_missing && index == self.selected;
            let pending = self.pending.as_ref() == Some(&row.choice);
            let badge_width = if pinned { 40. } else { 18. };
            let badge = match &row.choice {
                Choice::Chat(_) => (query.is_empty() && index < 9).then(|| (index + 1).to_string()),
                Choice::Crew(_) => (self.step == Step::Crews && query.is_empty() && index < 9)
                    .then(|| (index + 1).to_string()),
                Choice::Terminal => pinned
                    .then(|| {
                        keymap::effective_binding("new-terminal", &overrides)
                            .map(|key| keymap::format_combo(&key))
                    })
                    .flatten(),
                Choice::Mission => keymap::effective_binding("new-mission", &overrides)
                    .map(|key| keymap::format_combo(&key)),
                Choice::EmptyMission => Some(mission::SHIFT_ENTER.into()),
                Choice::Files | Choice::Changes => None,
            };
            let badge_slot = if let Some(badge) = badge {
                Some(
                    div()
                        .debug_selector(move || format!("LAUNCHER_BADGE:{index}"))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_w(rems(badge_width / 16.))
                        .px(rems(4. / 16.))
                        .py(rems(2. / 16.))
                        .rounded(rems(4. / 16.))
                        .bg(theme::raised())
                        .text_size(rems(11. / 16.))
                        .text_color(theme::muted())
                        .child(badge),
                )
            } else if !pinned && query.is_empty() {
                Some(div().flex_none().w(rems(badge_width / 16.)))
            } else {
                None
            };
            let mark_size = 20.;
            let dirty_promoted = row.count_badge.is_some();
            let mark = if let Some(handles) = &row.crew {
                crate::surfaces::crews::crew_picture(handles, mark_size)
            } else if let Some(seed) = row.avatar {
                RoleAvatar::new(seed, mark_size).into_any_element()
            } else if let Some(runtime) = &row.runtime {
                runtime_mark(runtime, mark_size)
            } else {
                let icon_color = match row.choice {
                    Choice::Changes => theme::warning(),
                    Choice::Files if dirty_promoted => theme::warning(),
                    _ => theme::muted(),
                };
                div()
                    .size(rems(mark_size / 16.))
                    .rounded(rems(5. / 16.))
                    .bg(theme::raised())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(match row.choice {
                                Choice::Terminal => "terminal.svg",
                                Choice::Files => "files.svg",
                                Choice::Changes => "git-compare.svg",
                                Choice::EmptyMission => "plus.svg",
                                _ => "users.svg",
                            })
                            .size(rems((mark_size - 8.) / 16.))
                            .text_color(icon_color),
                    )
                    .into_any_element()
            };
            let choice = row.choice.clone();
            let unavailable = row.unavailable;
            let count_badge = row.count_badge;
            let start_allowed = self.new_worktree_allows_start();
            let row_element = div()
                .id(SharedString::from(format!("launcher-row-{index}")))
                .debug_selector(move || format!("LAUNCHER_ROW:{index}"))
                .relative()
                .min_h(rems(model::COMPACT_ROW / 16.))
                .px(rems(10. / 16.))
                .py(rems(4. / 16.))
                .flex()
                .items_center()
                .gap(rems(8. / 16.))
                .rounded(rems(6. / 16.))
                .when(selected, |row| row.bg(selected_row_bg))
                .when(row.dimmed || !start_allowed, |row| row.opacity(0.45))
                .when(start_allowed, |row| {
                    row.cursor_pointer()
                        .hover(|row| row.bg(theme::surface_selected()))
                })
                .children(badge_slot)
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(highlighted(&row.name, &query))
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(rems(12. / 16.))
                                .text_color(theme::muted())
                                .child(row.detail),
                        ),
                )
                .children(
                    row.runtime
                        .as_deref()
                        .and_then(|key| {
                            self.runtimes
                                .iter()
                                .find(|runtime| runtime.name.key() == key)
                        })
                        .and_then(|runtime| {
                            if !matches!(row.choice, Choice::Chat(EntryKey::Agent(_))) {
                                return None;
                            }
                            if !crate::surfaces::agent_recovery::runtime_updatable_for_version(
                                runtime.name,
                                runtime.installed_version.as_deref(),
                            ) {
                                return None;
                            }
                            if runtime.below_minimum {
                                return Some(
                                    div()
                                        .debug_selector(|| {
                                            format!("LAUNCHER_UPDATE_NEEDED:{}", row.name)
                                        })
                                        .text_size(theme::text_meta())
                                        .text_color(theme::warning())
                                        .child(crate::i18n::text("agent_updates.update_needed"))
                                        .into_any_element(),
                                );
                            }
                            let latest = runtime.available_version.as_ref()?;
                            let name = runtime.name;
                            let root = self.root.clone();
                            let client = self.client.clone();
                            let task = root
                                .upgrade()
                                .and_then(|root| {
                                    root.read(cx).target_task(&client.target, name).cloned()
                                })
                                .filter(|task| task.state.active());
                            let action_label =
                                task.as_ref()
                                    .map_or(crate::i18n::text("ui.update"), |task| {
                                        if task.state
                                        == runner_core::protocol::RuntimeUpdateState::MayNeedInput
                                    {
                                        crate::i18n::text("agent_updates.answer")
                                    } else {
                                        crate::i18n::text("agent_updates.show_output")
                                    }
                                    });
                            Some(
                                div()
                                    .id(SharedString::from(format!(
                                        "launcher-update-action-{name}"
                                    )))
                                    .debug_selector(move || {
                                        format!("LAUNCHER_OPTIONAL_UPDATE:{name}")
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .child(format!(
                                                "{} → {latest}",
                                                runtime.installed_version.as_deref().unwrap_or(
                                                    crate::i18n::text("agent_updates.unknown")
                                                )
                                            )),
                                    )
                                    .child(
                                        Button::new(
                                            SharedString::from(format!("launcher-update-{name}")),
                                            action_label,
                                        )
                                        .size(runner_app::ui::ButtonSize::Sm)
                                        .variant(ButtonVariant::Ghost)
                                        .on_press(
                                            move |window, cx| {
                                                let _ = root.update(cx, |root, cx| {
                                                    if let Some(task) = &task {
                                                        root.show_target_task(
                                                            task.clone(),
                                                            Some(client.clone()),
                                                            window,
                                                            cx,
                                                        );
                                                    } else {
                                                        root.start_target_update(
                                                            client.clone(),
                                                            name,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                });
                                            },
                                        ),
                                    )
                                    .into_any_element(),
                            )
                        }),
                )
                .when(
                    !query.is_empty()
                        && matches!(row.choice, Choice::Chat(_))
                        && (row.used_at.is_some() || !row.previously_used),
                    |row_div| {
                        row_div.child(
                            div()
                                .flex_none()
                                .text_size(rems(10. / 16.))
                                .text_color(theme::muted())
                                .child(last_use(row.used_at)),
                        )
                    },
                )
                .children(count_badge.map(|count| {
                    div()
                        .flex_none()
                        .h(rems(1.))
                        .px(rems(5. / 16.))
                        .flex()
                        .items_center()
                        .rounded(rems(4. / 16.))
                        .bg(theme::with_alpha(theme::warning(), 0.14))
                        .border_1()
                        .border_color(theme::with_alpha(theme::warning(), 0.35))
                        .text_size(rems(10. / 16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::warning())
                        .child(count.to_string())
                }))
                .when(pending, |row| {
                    row.child(runner_app::ui::button::spinner(
                        "launcher-starting",
                        14.,
                        theme::accent(),
                    ))
                })
                .when(selected && !pending && list_focused, |row| {
                    row.child(
                        div()
                            .debug_selector(|| "LAUNCHER_SELECTED_ENTER_CUE".into())
                            .text_color(theme::muted())
                            .child("↵"),
                    )
                })
                .when(selected && self.reveal_selected_in_column.get(), |row| {
                    let column_scroll = self.column_scroll.clone();
                    let reveal = self.reveal_selected_in_column.clone();
                    row.child(
                        canvas(
                            move |bounds, window, cx| {
                                let viewport = column_scroll.bounds();
                                let max_y = column_scroll.max_offset().y;
                                if max_y >= px(1.) && viewport.size.height > px(0.) {
                                    let offset = column_scroll.offset();
                                    let delta = if bounds.size.height > viewport.size.height
                                        || bounds.top() < viewport.top()
                                    {
                                        viewport.top() - bounds.top()
                                    } else if bounds.bottom() > viewport.bottom() {
                                        viewport.bottom() - bounds.bottom()
                                    } else {
                                        px(0.)
                                    };
                                    let next_y = (offset.y + delta).clamp(-max_y, px(0.));
                                    if (next_y - offset.y).abs() > px(0.5) {
                                        column_scroll.set_offset(gpui::point(offset.x, next_y));
                                        let view = window.current_view();
                                        cx.defer(move |cx| cx.notify(view));
                                    }
                                }
                                reveal.set(false);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start(choice.clone(), unavailable, window, cx)
                }))
                .into_any_element();
            if pinned {
                pinned_elements.push(row_element);
            } else {
                ranked_elements.push(row_element);
            }
        }
        if overflows {
            let scroll_height = rems(visible_ranked as f32 * model::COMPACT_ROW / 16.);
            let (fade_top, fade_bottom) = scroll_fades(&self.list_scroll);
            let panel = theme::panel();
            let fade = |top: bool| {
                div()
                    .debug_selector(move || {
                        if top {
                            "LAUNCHER_FADE_TOP".into()
                        } else {
                            "LAUNCHER_FADE_BOTTOM".into()
                        }
                    })
                    .absolute()
                    .left_0()
                    .right_0()
                    .when(top, |el| el.top_0())
                    .when(!top, |el| el.bottom_0())
                    .h(rems(24. / 16.))
                    .bg(if top {
                        linear_gradient(
                            180.,
                            linear_color_stop(panel, 0.),
                            linear_color_stop(theme::with_alpha(panel, 0.), 1.),
                        )
                    } else {
                        linear_gradient(
                            180.,
                            linear_color_stop(theme::with_alpha(panel, 0.), 0.),
                            linear_color_stop(panel, 1.),
                        )
                    })
            };
            let measured = self.list_scroll.clone();
            card = card.child(
                div()
                    .debug_selector(|| "LAUNCHER_RANKED_SCROLL_WRAPPER".into())
                    .relative()
                    .w_full()
                    .max_h(scroll_height)
                    .overflow_hidden()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id("launcher-ranked-scroll")
                            .debug_selector(|| "LAUNCHER_RANKED_SCROLL".into())
                            .w_full()
                            .max_h(scroll_height)
                            .overflow_y_scroll()
                            .scrollbar_width(px(0.))
                            .track_scroll(&self.list_scroll)
                            .flex()
                            .flex_col()
                            .pr(runner_app::ui::app_scrollbar_gutter())
                            .children(ranked_elements),
                    )
                    .when(fade_top, |el| el.child(fade(true)))
                    .when(fade_bottom, |el| el.child(fade(false)))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(
                                div()
                                    .debug_selector(|| "LAUNCHER_RANKED_SCROLLBAR".into())
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .w(runner_app::ui::app_scrollbar_gutter()),
                            )
                            .child(self.scrollbar.clone()),
                    )
                    .child(
                        canvas(
                            move |_, window, cx| {
                                if scroll_fades(&measured) != (fade_top, fade_bottom) {
                                    let view = window.current_view();
                                    cx.defer(move |cx| cx.notify(view));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_0(),
                    ),
            );
        } else {
            self.list_scroll.set_offset(gpui::point(px(0.), px(0.)));
            self.list_scroll.scroll_to_top_of_item(0);
            card = card.children(ranked_elements);
        }
        if !footer_tiles.is_empty() {
            if ranked_count > 0 {
                card = card.child(
                    div()
                        .w_full()
                        .px(rems(8. / 16.))
                        .py(rems(3. / 16.))
                        .child(div().h(px(1.)).w_full().bg(theme::border())),
                );
            }
            let tile_count = footer_tiles.len();
            let tile_gap = if tile_count >= 3 { 5. } else { 6. };
            let start_allowed = self.new_worktree_allows_start();
            let selected_idx = self.selected;
            let role_missing = self.role_preselect_missing;
            let pending_choice = self.pending.clone();
            let this_entity = cx.entity();
            let footer_has_selected =
                !role_missing && footer_tiles.iter().any(|(index, _)| *index == selected_idx);
            let tile_specs = footer_tiles
                .into_iter()
                .map(|(index, row)| {
                    let shortcut = match &row.choice {
                        Choice::Terminal => keymap::effective_binding("new-terminal", &overrides)
                            .map(|key| keymap::format_combo(&key)),
                        Choice::Files => keymap::effective_binding("show-files", &overrides)
                            .map(|key| keymap::format_combo(&key)),
                        Choice::Changes => keymap::effective_binding("show-changes", &overrides)
                            .map(|key| keymap::format_combo(&key)),
                        Choice::Mission => keymap::effective_binding("new-mission", &overrides)
                            .map(|key| keymap::format_combo(&key)),
                        _ => None,
                    };
                    let (icon, selector) = match &row.choice {
                        Choice::Terminal => ("square-terminal.svg", "LAUNCHER_TILE_TERMINAL"),
                        Choice::Files => ("files.svg", "LAUNCHER_TILE_FILES"),
                        Choice::Changes => ("git-compare.svg", "LAUNCHER_TILE_CHANGES"),
                        Choice::Mission => ("users.svg", "LAUNCHER_TILE_MISSION"),
                        _ => ("plus.svg", "LAUNCHER_TILE_OTHER"),
                    };
                    (index, row, shortcut, icon, selector)
                })
                .collect::<Vec<_>>();
            let footer = gpui::container_query(move |size, window, _| {
                let zoom = f32::from(window.rem_size()) / 16.;
                let tile_px = if tile_count >= 3 { 9. } else { 10. };
                let strip_overhead =
                    4. * zoom + (tile_count.saturating_sub(1) as f32) * (1. + 2. * tile_gap * zoom);
                let tile_width =
                    ((f32::from(size.width) - strip_overhead) / tile_count as f32).max(0.);
                let text_width = |text: &str, font_size: f32, weight| {
                    let mut style = window.text_style();
                    style.font_weight = weight;
                    f32::from(
                        window
                            .text_system()
                            .shape_line(
                                text.to_owned().into(),
                                px(font_size * zoom),
                                &[style.to_run(text.len())],
                                None,
                            )
                            .width
                            .ceil(),
                    )
                };
                // Drop shortcut hints across the footer before any tile's label truncates.
                let show_shortcuts = tile_specs.iter().all(|(_, row, shortcut, _, _)| {
                    if pending_choice.as_ref() == Some(&row.choice) {
                        return true;
                    }
                    let Some(hint) = shortcut.as_deref() else {
                        return true;
                    };
                    let label_w = text_width(&row.name, 12., FontWeight::MEDIUM);
                    let badge_w = row.count_badge.map_or(0., |n| {
                        let digits = n.to_string();
                        tile_gap * zoom
                            + 10. * zoom
                            + 2.
                            + text_width(&digits, 10., FontWeight::SEMIBOLD)
                    });
                    let hint_w = 6. * zoom + text_width(hint, 10.5, FontWeight::NORMAL);
                    let needed =
                        (2. * tile_px + 13. + tile_gap + 2.) * zoom + label_w + badge_w + hint_w;
                    tile_width >= needed
                });
                let mut strip = div()
                    .debug_selector(|| "LAUNCHER_FOOTER".into())
                    .w_full()
                    .p(rems(2. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(tile_gap / 16.));
                for (pos, (index, row, shortcut, icon, selector)) in tile_specs.iter().enumerate() {
                    if pos > 0 {
                        strip = strip.child(
                            div()
                                .flex_none()
                                .w(px(1.))
                                .h(rems(18. / 16.))
                                .bg(theme::border_strong()),
                        );
                    }
                    let index = *index;
                    let selected = !role_missing && index == selected_idx;
                    let pending = pending_choice.as_ref() == Some(&row.choice);
                    let disabled = row.unavailable || !start_allowed;
                    let worktree_disabled =
                        row.unavailable && matches!(row.choice, Choice::Files | Choice::Changes);
                    let count = row.count_badge;
                    let icon_color = match row.choice {
                        Choice::Files | Choice::Changes if count.is_some() => theme::warning(),
                        _ => theme::muted(),
                    };
                    let choice = row.choice.clone();
                    let unavailable = row.unavailable;
                    let entity = this_entity.clone();
                    let mut tile = div()
                        .id(SharedString::from(format!("launcher-tile-{index}")))
                        .debug_selector(move || format!("LAUNCHER_ROW:{index}"))
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .h(rems(32. / 16.))
                        .px(rems(if tile_count >= 3 { 9. } else { 10. } / 16.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(rems(6. / 16.))
                        .rounded(rems(6. / 16.))
                        .bg(if selected {
                            selected_row_bg
                        } else {
                            theme::raised()
                        })
                        .when(row.dimmed || disabled, |tile| tile.opacity(0.45))
                        .when(!disabled, |tile| {
                            tile.cursor_pointer()
                                .hover(|tile| tile.bg(theme::surface_selected()))
                                .on_click(move |_, window, cx| {
                                    let choice = choice.clone();
                                    entity.update(cx, |this, cx| {
                                        this.start(choice, unavailable, window, cx);
                                    });
                                })
                        })
                        .child(
                            div()
                                .debug_selector(move || (*selector).into())
                                .min_w(px(0.))
                                .flex()
                                .items_center()
                                .gap(rems(tile_gap / 16.))
                                .child(
                                    svg()
                                        .path(*icon)
                                        .size(rems(13. / 16.))
                                        .flex_none()
                                        .text_color(icon_color),
                                )
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_size(rems(12. / 16.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::text())
                                        .child(row.name.clone()),
                                )
                                .children(count.map(|n| {
                                    div()
                                        .flex_none()
                                        .h(rems(1.))
                                        .px(rems(5. / 16.))
                                        .flex()
                                        .items_center()
                                        .rounded(rems(4. / 16.))
                                        .bg(theme::with_alpha(theme::warning(), 0.14))
                                        .border_1()
                                        .border_color(theme::with_alpha(theme::warning(), 0.35))
                                        .text_size(rems(10. / 16.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::warning())
                                        .child(n.to_string())
                                })),
                        )
                        .children(pending.then(|| {
                            runner_app::ui::button::spinner(
                                "launcher-tile-starting",
                                12.,
                                theme::accent(),
                            )
                        }))
                        .children(
                            (show_shortcuts && !pending)
                                .then_some(shortcut.as_ref())
                                .flatten()
                                .map(|hint| {
                                    div()
                                        .debug_selector(move || format!("LAUNCHER_BADGE:{index}"))
                                        .flex_none()
                                        .text_size(rems(10.5 / 16.))
                                        .text_color(theme::faint())
                                        .child(hint.clone())
                                }),
                        );
                    if worktree_disabled {
                        tile = tile.tooltip(|_, cx| {
                            runner_app::ui::tooltip::tooltip_view(
                                crate::i18n::text("launcher.files_pending_worktree_tooltip"),
                                cx,
                            )
                        });
                    }
                    strip = strip.child(tile);
                }
                strip
            })
            .w_full()
            .h(rems(36. / 16.));
            card = card.child(div().relative().w_full().child(footer).when(
                footer_has_selected && self.reveal_selected_in_column.get(),
                |row| {
                    let column_scroll = self.column_scroll.clone();
                    let reveal = self.reveal_selected_in_column.clone();
                    row.child(
                        canvas(
                            move |bounds, window, cx| {
                                let viewport = column_scroll.bounds();
                                let max_y = column_scroll.max_offset().y;
                                if max_y >= px(1.) && viewport.size.height > px(0.) {
                                    let offset = column_scroll.offset();
                                    let delta = if bounds.size.height > viewport.size.height
                                        || bounds.top() < viewport.top()
                                    {
                                        viewport.top() - bounds.top()
                                    } else if bounds.bottom() > viewport.bottom() {
                                        viewport.bottom() - bounds.bottom()
                                    } else {
                                        px(0.)
                                    };
                                    let next_y = (offset.y + delta).clamp(-max_y, px(0.));
                                    if (next_y - offset.y).abs() > px(0.5) {
                                        column_scroll.set_offset(gpui::point(offset.x, next_y));
                                        let view = window.current_view();
                                        cx.defer(move |cx| cx.notify(view));
                                    }
                                }
                                reveal.set(false);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                },
            ));
        } else if !pinned_elements.is_empty() {
            if ranked_count > 0 {
                card = card.child(div().h(px(1.)).mx_2().my_1().bg(theme::border()));
            }
            card = card.children(pinned_elements);
        }
        // A split pane's chat files with its tab and starts in its neighbour's folder.
        let location = (!split).then(|| {
            let change_focused = self.change_focus.is_focused(window);
            let folder_picker_open = self
                .folder_picker
                .as_ref()
                .is_some_and(|picker| picker.read(cx).open);
            let change_active = change_focused || folder_picker_open;
            let change = div()
                .id("launcher-change")
                .debug_selector(|| "LAUNCHER_CHANGE".into())
                .track_focus(&self.change_focus)
                .tab_index(0)
                .tab_stop(true)
                .relative()
                .flex_none()
                .h(rems(22. / 16.))
                .px(rems(6. / 16.))
                .flex()
                .items_center()
                .rounded(rems(6. / 16.))
                .border_1()
                .border_color(if change_active {
                    theme::accent()
                } else {
                    gpui::transparent_black()
                })
                .when(change_active, |el| el.bg(launcher_focus_wash()))
                .cursor_pointer()
                .hover(move |el| {
                    if change_active {
                        el.bg(theme::with_alpha(theme::accent(), 0.2))
                    } else {
                        el
                    }
                })
                .text_size(rems(12. / 16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::accent())
                .child(crate::i18n::text("launcher.change"))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let modifiers = event.keystroke.modifiers;
                    if modifiers.platform
                        || modifiers.control
                        || modifiers.alt
                        || modifiers.function
                    {
                        return;
                    }
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.change_directory(window, cx);
                    }
                }))
                .on_click(cx.listener(|this, event, window, cx| {
                    if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                        return;
                    }
                    this.change_directory(window, cx);
                }));
            let change = div().relative().flex_none().child(change).children(
                self.folder_picker
                    .as_ref()
                    .map(|picker| FolderPicker::anchor(picker.clone())),
            );
            let checkout = self.render_checkout_control(window, cx);
            let (path_text, path_dimmed) = self.location_display_path(cx);
            div()
                .debug_selector(|| "LAUNCHER_LOCATION".into())
                .h(rems(22. / 16.))
                .flex_none()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .child(
                    svg()
                        .path("folder.svg")
                        .debug_selector(|| "LAUNCHER_LOCATION_FOLDER".into())
                        .size(rems(1.))
                        .text_color(theme::muted()),
                )
                .child(div().max_w(rems(140. / 16.)).child(self.project.select()))
                .children(checkout)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(rems(11. / 16.))
                        .text_color(theme::faint())
                        .when(path_dimmed, |el| el.opacity(0.65))
                        .child(path_text),
                )
                .child(change)
        });
        let new_worktree_form = (!split)
            .then(|| self.render_new_worktree_form(window, cx))
            .flatten();
        let field = if goal_step {
            self.render_goal_field(window, cx)
        } else {
            let search_focused = self.query.read(cx).focus_handle().is_focused(window);
            let host_chip = self.render_host_chip(window, cx);
            let has_host_chip = host_chip.is_some();
            div()
                .h(rems(model::COMPACT_SEARCH / 16.))
                .debug_selector(|| "LAUNCHER_SEARCH".into())
                .key_context("LauncherSearch")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.focus(window, cx);
                        this.project.select().update(cx, |_, cx| cx.notify());
                        cx.notify();
                        cx.stop_propagation();
                    }),
                )
                .pl(rems(if has_host_chip { 11. / 16. } else { 12. / 16. }))
                .pr(rems(if has_host_chip { 5. / 16. } else { 12. / 16. }))
                .flex()
                .items_center()
                .gap_2()
                .rounded(rems(8. / 16.))
                .border_1()
                .border_color(if search_focused {
                    theme::accent()
                } else {
                    theme::border()
                })
                .bg(theme::panel())
                .child(
                    svg()
                        .path("search.svg")
                        .size(rems(1.))
                        .text_color(if search_focused {
                            theme::text()
                        } else {
                            theme::muted()
                        }),
                )
                .children(match self.step {
                    Step::Crews => Some(self.render_mission_chip(cx)),
                    Step::Roles(_) => Some(self.render_roles_chip(cx)),
                    _ => None,
                })
                .child(div().flex_1().min_w(px(0.)).child(self.query.clone()))
                .children(host_chip)
                .into_any_element()
        };
        let sample_prompt = (self.step == Step::Start && !split)
            .then_some(self.sample_prompt.as_ref())
            .flatten()
            .map(|prompt_field| {
                let sample_focused = prompt_field.read(cx).focus_handle().is_focused(window);
                div()
                    .debug_selector(|| "LAUNCHER_SAMPLE_PROMPT".into())
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(rems(6. / 16.))
                    .px(rems(12. / 16.))
                    .py(rems(8. / 16.))
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(if sample_focused {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .bg(theme::panel())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(rems(6. / 16.))
                                    .child(
                                        svg()
                                            .path("message-square.svg")
                                            .size(rems(12. / 16.))
                                            .text_color(theme::muted()),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text(
                                                "onboarding.sample_prompt_label",
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "LAUNCHER_CLEAR_SAMPLE_PROMPT".into())
                                    .child(
                                        runner_app::ui::IconButton::new(
                                            "launcher-clear-sample-prompt",
                                            "close.svg",
                                        )
                                        .size(runner_app::ui::IconButtonSize::Sm)
                                        .tooltip(crate::i18n::text(
                                            "onboarding.clear_sample_prompt",
                                        ))
                                        .on_press({
                                            let this_entity = cx.weak_entity();
                                            move |_, cx| {
                                                let _ = this_entity.update(cx, |this, cx| {
                                                    this.sample_prompt = None;
                                                    this.sample_prompt_auto = None;
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                    ),
                            ),
                    )
                    .child(prompt_field.clone())
            });
        if (self.host_picker.is_some() || self.host_focus.is_focused(window))
            && !self.shows_host_picker(cx)
        {
            let entity = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.sync_host_picker_visibility(window, cx);
                });
            });
        }
        // The mark stays on every step, so a tab reads as the same tab throughout.
        let brand = self.default_page.then(|| {
            div()
                .debug_selector(|| "LAUNCHER_BRAND".into())
                .flex_none()
                .pb(rems(12. / 16.))
                .flex()
                .flex_col()
                .items_center()
                .gap(rems(12. / 16.))
                .child(
                    div()
                        .w(rems(52. / 16.))
                        .h(rems(40. / 16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .flex_none()
                                .path("brand-mark.svg")
                                .size(rems(70. / 16.))
                                .text_color(theme::accent()),
                        ),
                )
                .child(
                    div()
                        .text_size(theme::text_body())
                        .text_color(theme::muted())
                        .child(crate::i18n::text("ui.start_something_new")),
                )
        });
        let launcher = cx.entity().downgrade();
        div()
            .debug_selector({
                let default_page = self.default_page;
                move || {
                    if default_page {
                        "START_SURFACE".into()
                    } else {
                        "EMPTY_PANE_START".into()
                    }
                }
            })
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_capture_key(event, window, cx) {
                    cx.stop_propagation();
                    window.prevent_default();
                }
            }))
            .when_some(self.pane.clone(), |el, pane| {
                let root = self.root.clone();
                el.capture_any_mouse_down(move |event, _, cx| {
                    if !matches!(event.button, MouseButton::Left | MouseButton::Right) {
                        return;
                    }
                    let _ = root.update(cx, |root, cx| {
                        if root.front_page_layout().is_some_and(|layout| {
                            layout.id == pane.tab_id && layout.focused_pane_id != pane.pane_id
                        }) && !root.panes.is_pane_closing(&pane)
                            && !root.remote_client.pane_closing(&pane)
                        {
                            root.focus_pane(&pane.pane_id, cx);
                        }
                    });
                })
            })
            .relative()
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .flex()
            .items_center()
            .justify_center()
            .px(rems(20. / 16.))
            .py(rems(
                if tight {
                    0.
                } else if split {
                    model::COMPACT_PADDING
                } else {
                    20.
                } / 16.,
            ))
            .overflow_hidden()
            .child(
                div()
                    .id("launcher-column")
                    .max_h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.column_scroll)
                    .debug_selector(|| "START_SURFACE_COLUMN".into())
                    .w(rems(if self.default_page { 440. } else { 400. } / 16.))
                    .max_w_full()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(rems(if split { model::COMPACT_GAP } else { 12. } / 16.))
                    .children(brand)
                    .child(field)
                    .children(location)
                    .children(new_worktree_form)
                    .children(sample_prompt)
                    .children(self.pending_wsl_distro(cx).map(|distro| {
                        div()
                            .debug_selector(|| "LAUNCHER_WSL_BOOTING".into())
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .rounded(rems(8. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel())
                            .child(runner_app::ui::button::spinner(
                                "launcher-wsl-boot-spinner",
                                12.,
                                theme::accent(),
                            ))
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .text_color(theme::text())
                                    .child(crate::i18n::tf(
                                        "wsl.starting_distro",
                                        &[("distro", distro)],
                                    )),
                            )
                    }))
                    .children(self.error.as_ref().map(|error| {
                        let alert = runner_app::ui::InlineAlert::new(
                            runner_app::ui::Tone::Danger,
                            error.clone(),
                        );
                        let is_wsl_error = !self.client.is_remote() && self.error_wsl_hint;
                        if is_wsl_error {
                            let root = self.root.clone();
                            alert.action(
                                Button::new(
                                    "launcher-open-wsl-settings",
                                    crate::i18n::text("wsl.open_settings_agents"),
                                )
                                .debug_selector("LAUNCHER_OPEN_WSL_SETTINGS")
                                .size(runner_app::ui::ButtonSize::Sm)
                                .variant(ButtonVariant::Secondary)
                                .on_press(move |window, cx| {
                                    let _ = root.update(cx, |root, cx| {
                                        root.start_chat_modal = None;
                                        root.enter_settings_route(Some("agents"), window, cx);
                                    });
                                }),
                            )
                        } else {
                            alert
                        }
                    }))
                    .when(!hide_card, |column| column.child(card))
                    .children(
                        self.runtimes
                            .iter()
                            .find(|runtime| {
                                runtime.enabled
                                    && runtime.available
                                    && runtime.below_minimum
                                    && runtime.wsl_distro.is_none()
                                    && crate::surfaces::agent_recovery::runtime_updatable_for_version(
                                        runtime.name,
                                        runtime.installed_version.as_deref(),
                                    )
                            })
                            .map(|runtime| {
                                div()
                                    .debug_selector(|| "LAUNCHER_VERSION_NOTICE".into())
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(theme::text_ui())
                                            .text_color(theme::warning())
                                            .child(crate::i18n::tf(
                                                "agent_updates.minimum_title",
                                                &[
                                                    ("runtime", runtime.display_name.clone()),
                                                    (
                                                        "installed",
                                                        runtime
                                                            .installed_version
                                                            .clone()
                                                            .unwrap_or_default(),
                                                    ),
                                                ],
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .child(crate::i18n::tf(
                                                "agent_updates.minimum_notice",
                                                &[
                                                    (
                                                        "minimum",
                                                        runtime
                                                            .min_version
                                                            .clone()
                                                            .unwrap_or_default(),
                                                    ),
                                                    ("runtime", runtime.display_name.clone()),
                                                    (
                                                        "latest",
                                                        runtime
                                                            .available_version
                                                            .clone()
                                                            .unwrap_or_else(|| {
                                                                crate::i18n::text(
                                                                    "agent_updates.latest_version",
                                                                )
                                                                .into()
                                                            }),
                                                    ),
                                                ],
                                            )),
                                    )
                            }),
                    )
                    .when(goal_step, |column| {
                        column.children(self.render_goal_body(cx))
                    }),
            )
            .children(self.folder_picker.clone())
            .children(self.render_host_picker(window, cx))
            .children(self.render_checkout_picker(window, cx))
            .children(self.render_base_picker(window, cx))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let height =
                            f32::from(bounds.size.height) / f32::from(window.rem_size()) * 16.;
                        // A notify while the frame is painting would not schedule the next one.
                        cx.defer(move |cx| {
                            let _ = launcher.update(cx, |launcher, cx| {
                                if launcher.height != Some(height) {
                                    launcher.height = Some(height);
                                    if !launcher.default_page {
                                        let (rows, _, visible_ranked) = launcher.rows_layout(cx);
                                        let ranked = rows
                                            .iter()
                                            .filter(|row| !row.pinned)
                                            .count();
                                        if ranked > visible_ranked && launcher.selected < ranked {
                                            launcher.list_scroll.scroll_to_item(launcher.selected);
                                        }
                                    }
                                    cx.notify();
                                }
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

impl ChatLauncher {
    fn render_update_wait(&self, cx: &mut Context<Self>) -> gpui::Div {
        let retry = self.update_retry.as_ref().unwrap();
        let updatable = crate::surfaces::agent_recovery::runtime_updatable_for_version(
            retry.runtime,
            retry
                .gate
                .as_ref()
                .map(|gate| gate.installed_version.as_str()),
        );
        let remote = self.client.is_remote();
        let task = updatable
            .then(|| {
                self.root.upgrade().and_then(|root| {
                    root.read(cx)
                        .target_task(&self.client.target, retry.runtime)
                        .cloned()
                })
            })
            .flatten();
        let answer = task.as_ref().is_some_and(|task| {
            task.state == runner_core::protocol::RuntimeUpdateState::MayNeedInput
        });
        let waiting = retry.requested && task.as_ref().is_some_and(|task| task.state.active());
        let output_task = task.clone();
        let name = retry.runtime.display_name();
        let title = if !updatable {
            crate::i18n::tf("agent_updates.too_old", &[("runtime", name.into())])
        } else if waiting {
            crate::i18n::tf("agent_updates.waiting", &[("runtime", name.into())])
        } else {
            crate::i18n::tf("agent_updates.needs_update", &[("runtime", name.into())])
        };
        let reason = task
            .and_then(|task| task.message)
            .or_else(|| {
                retry.gate.as_ref().map(|gate| {
                    crate::i18n::tf(
                        "agent_updates.minimum_reason",
                        &[
                            (
                                "runtime",
                                crate::surfaces::agent_recovery::installed_runtime_name(
                                    gate.runtime,
                                )
                                .into(),
                            ),
                            ("installed", gate.installed_version.clone()),
                            ("minimum", gate.min_version.clone()),
                        ],
                    )
                })
            })
            .unwrap_or_else(|| {
                if updatable {
                    crate::i18n::tf("agent_updates.update_to_use", &[("runtime", name.into())])
                } else {
                    crate::i18n::tf(
                        "format.install_or_set_an_explicit_executable_path",
                        &[("runtime", name.into())],
                    )
                }
            });
        let root = self.root.clone();
        let owner = cx.weak_entity();
        let runtime = retry.runtime;
        let client = self.client.clone();
        div().size_full().relative().child(
            runner_app::ui::SessionOverlay::ended(
                "launcher-update-wait",
                reason,
                move |window, cx| {
                    if !updatable {
                        if remote {
                            return;
                        }
                        let _ = owner.update(cx, |view, cx| {
                            view.update_retry = None;
                            cx.notify();
                        });
                        let _ = root.update(cx, |root, cx| {
                            root.start_chat_modal = None;
                            root.enter_settings_route(Some("agents"), window, cx);
                        });
                        return;
                    }
                    let _ = owner.update(cx, |view, cx| {
                        if let Some(retry) = &mut view.update_retry {
                            retry.requested = true;
                        }
                        cx.notify();
                    });
                    let _ = root.update(cx, |root, cx| {
                        if answer {
                            if let Some(task) = &output_task {
                                root.show_target_task(
                                    task.clone(),
                                    Some(client.clone()),
                                    window,
                                    cx,
                                );
                            }
                        } else {
                            root.start_target_update(client.clone(), runtime, window, cx);
                        }
                    });
                },
                |_, _| {},
            )
            .title(title)
            .primary_debug_selector(if updatable {
                "LAUNCHER_UPDATE_ACTION"
            } else {
                "LAUNCHER_OPEN_SETTINGS"
            })
            .label(if !updatable {
                crate::i18n::text("ui.open_settings").into()
            } else if answer {
                crate::i18n::text("agent_updates.answer").into()
            } else {
                crate::i18n::tf("agent_updates.update_action", &[("runtime", name.into())])
            })
            .actions_visible(
                if updatable {
                    !waiting || answer
                } else {
                    !remote
                },
                false,
            ),
        )
    }
}

struct LocalCatalogSnapshot {
    roles: Vec<RoleChoice>,
    projects: Vec<ProjectChoice>,
    crews: Vec<CrewEntry>,
    revisions: (u64, u64, u64),
}

impl ChatLauncher {
    fn version_gate_for(
        &self,
        runtime: Runtime,
    ) -> Option<runner_core::protocol::RuntimeVersionGate> {
        self.runtimes
            .iter()
            .find(|entry| entry.name == runtime)
            .and_then(|entry| {
                Some(runner_core::protocol::RuntimeVersionGate {
                    runtime,
                    installed_version: entry.installed_version.clone()?,
                    min_version: entry.min_version.clone()?,
                })
            })
    }

    fn set_fork_update_retry(
        &mut self,
        gate: runner_core::protocol::RuntimeVersionGate,
        request: super::super::chat::ForkRequest,
        cx: &mut Context<Self>,
    ) {
        self.nav_gen = self.nav_gen.wrapping_add(1);
        self.update_retry = Some(UpdateRetry {
            runtime: gate.runtime,
            gate: Some(gate),
            action: UpdateAction::Fork(request),
            requested: false,
            ready: false,
        });
        self.pending = None;
        cx.notify();
    }

    fn set_chat_update_retry(
        &mut self,
        runtime: Runtime,
        gate: Option<runner_core::protocol::RuntimeVersionGate>,
        request: LaunchRequest,
        requested: bool,
        cx: &mut Context<Self>,
    ) {
        self.pending = None;
        self.nav_gen = self.nav_gen.wrapping_add(1);
        self.update_retry = Some(UpdateRetry {
            runtime,
            gate,
            action: UpdateAction::Chat(request),
            requested,
            ready: false,
        });
        cx.notify();
    }

    fn apply_remote_runtimes(
        &mut self,
        runtimes: &[runner_core::companion::CatalogRuntime],
        cx: &mut Context<Self>,
    ) {
        self.runtimes = runtimes.iter().filter_map(RuntimeChoice::remote).collect();
        cx.notify();
    }

    fn apply_local_refresh(
        &mut self,
        runtimes: &[RuntimeChoice],
        roles: &[RoleChoice],
        default_runtime: &str,
        keymap_overrides: &keymap::KeymapOverrides,
        error: Option<&String>,
        cx: &mut Context<Self>,
    ) {
        if !self.client.is_remote() {
            self.runtimes = runtimes.to_vec();
            self.roles = roles.to_vec();
            self.default_runtime = default_runtime.to_owned();
            self.keymap_overrides = keymap_overrides.clone();
            self.error = error.cloned();
            self.error_wsl_hint = false;
            self.apply_role_preselect(cx);
            cx.notify();
        }
    }

    fn mark_update_ready(&mut self, runtime: Runtime, target: &FrontPageTarget) {
        if &self.client.target == target {
            if let Some(retry) = &mut self.update_retry {
                if retry.runtime == runtime && retry.requested {
                    retry.ready = true;
                }
            }
        }
    }

    fn carry_over_draft(
        &mut self,
        query: String,
        directory: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.last_query_text = query.clone();
        self.query.update(cx, |field, cx| field.reset(query, cx));
        if let Some(directory) = directory {
            self.project.picked(&directory, cx);
            self.cwd.update(cx, |field, cx| field.reset(directory, cx));
            self.changed_directory = true;
            self.refresh_checkout_state(cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile(
        &mut self,
        recent_revision: u64,
        catalogs: Option<LocalCatalogSnapshot>,
        project_deleted: bool,
        overrides: keymap::KeymapOverrides,
        computer: Option<runner_core::remote::Computer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recent_revision != recent_revision {
            self.reload_recents(cx);
        }
        if let Some(catalogs) = catalogs {
            if self.roles != catalogs.roles {
                self.roles = catalogs.roles;
                self.reset_list_scroll();
                self.apply_role_preselect(cx);
                cx.notify();
            }
            if self.crews != catalogs.crews {
                self.crews = catalogs.crews;
                cx.notify();
            }
            self.project.set_choices(catalogs.projects, cx);
            self.catalog_revisions = catalogs.revisions;
        }
        if project_deleted {
            self.retarget_page(None, false, cx);
        }
        if self.keymap_overrides != overrides {
            self.keymap_overrides = overrides;
            cx.notify();
        }
        if self.client.is_remote() && !self.catalog_requested && self.client.supports(&["catalog"])
        {
            self.load_host(computer, window, cx);
        }
    }

    fn open_on_page(
        &mut self,
        origin: Option<LauncherOrigin>,
        project: Option<&str>,
        locked: bool,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(origin) = origin {
            self.origin = Some(origin);
        }
        self.retarget_page(project, locked, cx);
        self.open_step(step, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn test_begin_terminal_start(&mut self, cx: &mut Context<Self>) -> bool {
        self.begin_terminal_start(cx).is_some()
    }

    fn begin_terminal_start(&mut self, cx: &mut Context<Self>) -> Option<LaunchRequest> {
        if !self.client.supports(&["startShell", "layout"])
            || self.pending.is_some()
            || !self.new_worktree_allows_start()
        {
            return None;
        }
        self.nav_gen = self.nav_gen.wrapping_add(1);
        self.pending = Some(Choice::Terminal);
        cx.notify();
        let worktree = self.worktree_spec();
        let cwd = if worktree.is_some() {
            self.worktree_repo_cwd()
                .or_else(|| normalized_value(self.cwd.read(cx).text()))
        } else {
            normalized_value(self.cwd.read(cx).text())
        };
        Some(LaunchRequest {
            key: None,
            pane: self.pane.clone(),
            scope: self.scope(),
            cwd,
            worktree,
            initial_prompt: None,
        })
    }

    fn resolve_initial_prompt(&self, initial_prompt: Option<String>, cx: &App) -> Option<String> {
        initial_prompt.or_else(|| {
            self.sample_prompt
                .as_ref()
                .and_then(|field| normalized_value(field.read(cx).text()))
        })
    }

    fn gated_runtime(&self, key: &EntryKey) -> Option<(Runtime, Option<String>)> {
        let runtime_key = match key {
            EntryKey::Agent(runtime) => Some(runtime.as_str()),
            EntryKey::Role(id) => self
                .roles
                .iter()
                .find(|role| role.id == *id)
                .map(|role| role.runtime.as_str()),
        }?;
        self.runtimes
            .iter()
            .find(|runtime| runtime.name.key() == runtime_key && runtime.below_minimum)
            .map(|runtime| (runtime.name, runtime.installed_version.clone()))
    }

    fn clear_pending(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        cx.notify();
    }

    fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        self.error_wsl_hint = false;
        cx.notify();
    }

    fn fail_missing_target_tab(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        self.error = Some(crate::i18n::text("ui.the_target_tab_is_no_longer_active").into());
        self.error_wsl_hint = false;
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn build_chat_launch(
        &self,
        key: &EntryKey,
        scope: &ProjectScope,
        cwd: Option<String>,
        worktree: Option<WorktreeSpec>,
        use_role_directory: bool,
        placement: Option<(PaneLayout, String)>,
        size: (u16, u16),
        initial_prompt: Option<String>,
    ) -> (ChatLaunch, StartedChatKey) {
        let project_id = scope.project_id().map(str::to_owned);
        let placement_pane = placement
            .as_ref()
            .map(|(layout, pane)| (layout.id.clone(), pane.clone()));
        let started_key = StartedChatKey {
            entry: key.clone(),
            project_id: project_id.clone(),
            cwd: cwd.clone(),
            worktree: worktree.clone(),
            use_role_directory,
            placement_pane,
        };
        let remote = self.client.is_remote();
        let launch = ChatLaunch {
            input: launcher_input(key, project_id, cwd, worktree, size, initial_prompt),
            placement,
            started: self
                .started
                .as_ref()
                .filter(|(saved_key, _)| {
                    if remote {
                        saved_key == &started_key
                    } else {
                        saved_key.entry == started_key.entry
                    }
                })
                .map(|(_, session)| session.clone()),
        };
        (launch, started_key)
    }

    fn finish_shell_launch(
        &mut self,
        remote: bool,
        outcome: &Result<Option<String>, String>,
        suppress_inline_error: bool,
        cx: &mut Context<Self>,
    ) {
        if !remote || outcome.is_err() {
            self.pending = None;
        }
        self.error = if suppress_inline_error {
            None
        } else {
            outcome.as_ref().err().cloned()
        };
        self.error_wsl_hint = false;
        if let Ok(session) = outcome {
            self.launched_session = session.clone();
        }
        cx.notify();
    }

    fn finish_remote_chat_launch(
        &mut self,
        started_key: StartedChatKey,
        started: Option<String>,
        result: &runner_core::protocol::ClientResult<
            crate::surfaces::front_page::client::ChatLaunched,
        >,
        cx: &mut Context<Self>,
    ) {
        if result.is_ok() {
            self.sample_prompt = None;
            self.sample_prompt_auto = None;
        } else {
            self.pending = None;
        }
        self.launched_session = result.as_ref().ok().map(|output| output.session.clone());
        self.started = started.map(|session| (started_key, session));
        self.error = result
            .as_ref()
            .err()
            .map(crate::surfaces::worktree_restore::format_remote_worktree_error);
        self.error_wsl_hint = false;
        cx.notify();
    }

    fn finish_local_chat_launch(
        &mut self,
        started_key: StartedChatKey,
        started: Option<String>,
        result: &runner_core::protocol::ClientResult<
            crate::surfaces::front_page::client::ChatLaunched,
        >,
        cx: &mut Context<Self>,
    ) {
        if result.is_ok() {
            self.sample_prompt = None;
            self.sample_prompt_auto = None;
        }
        self.pending = None;
        self.started = started.map(|session| (started_key, session));
        self.error = result.as_ref().err().map(ToString::to_string);
        self.error_wsl_hint = result
            .as_ref()
            .err()
            .is_some_and(|error| error.wsl_settings_hint);
        cx.notify();
    }
}

fn resolve_pane_placement(
    pane: Option<PaneKey>,
    remote: bool,
    tabs: &TabSet,
    remote_client: &crate::surfaces::remote_client::RemoteClient,
) -> Option<(PaneLayout, String)> {
    pane.and_then(|pane| {
        let layout = if remote {
            remote_client.tab_layout(&pane.tab_id)
        } else {
            tabs.tabs().iter().find(|layout| layout.id == pane.tab_id)
        };
        layout
            .filter(|layout| {
                layout.id == pane.tab_id
                    && layout
                        .root
                        .leaves()
                        .iter()
                        .any(|leaf| leaf.id == pane.pane_id && leaf.is_empty())
            })
            .map(|layout| (layout.clone(), pane.pane_id))
    })
}

fn prepare_shell_start(
    placement: Option<(PaneLayout, String)>,
    scope: &ProjectScope,
    cwd: Option<String>,
    worktree: Option<WorktreeSpec>,
    size: (u16, u16),
) -> crate::surfaces::front_page::actions::ShellStart {
    let mut draft = placement
        .as_ref()
        .map(|(layout, _)| layout.clone())
        .unwrap_or_else(|| PaneLayout::single(None, &[]));
    if draft.id.is_empty() {
        draft.id = runner_core::event_log::UlidGen::new()
            .next()
            .expect("new tab ULID");
    }
    draft.parent_id = scope.project_id().map(str::to_owned);
    let pane = placement
        .map(|(_, pane)| pane)
        .unwrap_or_else(|| draft.focused_pane_id.clone());
    crate::surfaces::front_page::actions::ShellStart {
        draft,
        pane: Some(pane),
        project: scope.project_id().map(str::to_owned),
        cwd,
        worktree,
        size,
    }
}

fn spawn_chat_launch_task(
    client: FrontPageClient,
    mut launch: ChatLaunch,
    recent: (PathBuf, EntryKey),
    use_role_directory: bool,
    mut tab_guard: Option<TabStart>,
    expected: Option<LocalPlacement>,
    cx: &App,
) -> gpui::Task<(
    Option<TabStart>,
    ChatLaunch,
    runner_core::protocol::ClientResult<crate::surfaces::front_page::client::ChatLaunched>,
)> {
    let (directory, recent_key) = recent;
    let target = client.target.clone();
    let remote_target = client.is_remote();
    cx.background_spawn(async move {
        let result = (|| {
            if use_role_directory && launch.started.is_none() {
                if let Some(role) = &launch.input.role {
                    if let Some(directory) = client.role_working_dir(role.clone())? {
                        launch.input.cwd = Some(directory);
                    }
                }
            }
            client.launch_chat_checked(&mut launch, expected.as_ref())
        })();
        if launch.started.is_some() {
            record_launcher_use(&directory, &target, recent_key);
        }
        if remote_target {
            if let (Some(guard), Ok(_)) = (tab_guard.as_mut(), &result) {
                guard.await_host();
            }
        }
        (tab_guard, launch, result)
    })
}

impl NativeRoot {
    pub(crate) fn refresh_remote_agent_versions(
        &self,
        client: FrontPageClient,
        cx: &mut Context<Self>,
    ) {
        let target = client.target.clone();
        let work = cx.background_spawn(async move { client.catalog() });
        cx.spawn(async move |owner, cx| {
            let Ok(catalog) = work.await else { return };
            let _ = owner.update(cx, |root, cx| {
                let supported = catalog
                    .runtimes
                    .iter()
                    .filter(|runtime| !runtime.below_minimum)
                    .filter_map(|runtime| Runtime::parse(&runtime.name))
                    .collect::<Vec<_>>();
                root.clear_unblocked_gates(&target, &supported);
                root.launchers
                    .apply_remote_runtimes(&target, &catalog.runtimes, cx);
            });
        })
        .detach();
    }

    pub(crate) fn show_fork_update(
        &mut self,
        gate: runner_core::protocol::RuntimeVersionGate,
        request: super::super::chat::ForkRequest,
        launcher: Option<Entity<ChatLauncher>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let launcher = if let Some(launcher) = launcher {
            launcher
        } else {
            if request.client.target != self.front_page_client(cx).target {
                return;
            }
            self.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
            self.render_launcher(None, true, window, cx)
        };
        launcher.update(cx, |launcher, cx| {
            launcher.set_fork_update_retry(gate, request, cx);
        });
    }

    pub(crate) fn update_launcher_visible(
        &self,
        launcher: &Entity<ChatLauncher>,
        cx: &App,
    ) -> bool {
        let target = self.front_page_client(cx).target;
        self.launchers.is_visible(
            launcher,
            &target,
            self.front_page_is_chat(),
            self.launcher_page_visible(),
            self.front_page_layout(),
            cx,
        )
    }

    pub(crate) fn drain_ready_launches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.front_page_client(cx).target;
        for launcher in self.launchers.snapshot() {
            let Some(retry) = LauncherState::take_ready_launch(
                &launcher,
                &current,
                &self.app_store,
                &self.remote_client,
                cx,
            ) else {
                continue;
            };
            match retry.action {
                UpdateAction::Chat(request) => {
                    self.launch_from_launcher(launcher, request, true, window, cx)
                }
                UpdateAction::Mission(request) => {
                    self.launch_mission_from_launcher(launcher, request, true, window, cx)
                }
                UpdateAction::Fork(request) => self.retry_agent_fork(request, launcher, window, cx),
            }
        }
    }

    pub(crate) fn focus_visible_launcher(&self, window: &mut Window, cx: &mut App) -> bool {
        let target = self.front_page_client(cx).target;
        self.launchers.focus_visible(
            &target,
            self.front_page_is_chat(),
            self.create_modal_open(),
            self.launcher_page_visible(),
            self.front_page_layout(),
            &self.root_focus,
            window,
            cx,
        )
    }

    pub(crate) fn focus_visible_launcher_if_idle(&self, window: &mut Window, cx: &mut App) -> bool {
        let target = self.front_page_client(cx).target;
        let pane = self
            .front_page_layout()
            .map(|layout| PaneKey::new(&layout.id, &layout.focused_pane_id));
        if self
            .launchers
            .get(&target, pane.as_ref())
            .is_some_and(|launcher| {
                let view = launcher.read(cx);
                view.any_picker_open(cx) || view.new_worktree.is_some()
            })
        {
            return false;
        }
        self.focus_visible_launcher(window, cx)
    }

    pub(crate) fn launcher_session_pending(&self, session: &str, cx: &App) -> bool {
        let target = self.front_page_client(cx).target;
        LauncherState::session_pending(
            &target,
            session,
            &self.tabs,
            &self.app_store,
            &self.remote_client,
            cx,
        )
    }

    pub(crate) fn launcher_tab_pending(&self, tab: &str, cx: &App) -> bool {
        let target = self.front_page_client(cx).target;
        LauncherState::tab_pending(&target, tab, &self.app_store, &self.remote_client, cx)
    }

    pub(crate) fn launcher_remote_tab_pending_for(
        &self,
        computer_id: &str,
        tab_id: &str,
        cx: &App,
    ) -> bool {
        LauncherState::remote_tab_pending_for(
            computer_id,
            tab_id,
            &self.app_store,
            &self.remote_client,
            cx,
        )
    }

    pub(crate) fn launcher_remote_sessions_pending_for(
        &self,
        computer_id: &str,
        tab_id: Option<&str>,
        session_ids: &[String],
        cx: &App,
    ) -> bool {
        fn pane_contains_any(pane: &runner_core::companion::Pane, session_ids: &[String]) -> bool {
            match pane {
                runner_core::companion::Pane::Leaf { session } => session
                    .as_ref()
                    .is_some_and(|id| session_ids.iter().any(|target| target == id)),
                runner_core::companion::Pane::Split { a, b, .. } => {
                    pane_contains_any(a, session_ids) || pane_contains_any(b, session_ids)
                }
                runner_core::companion::Pane::Unknown(_) => false,
            }
        }
        if tab_id.is_some_and(|tab| self.launcher_remote_tab_pending_for(computer_id, tab, cx)) {
            return true;
        }
        if self.remote_client.computer_id() == Some(computer_id) {
            return session_ids
                .iter()
                .any(|id| self.launcher_session_pending(id, cx));
        }
        let Some(overview) = self.remote_overview_for(computer_id, cx) else {
            return false;
        };
        overview.tabs.iter().any(|tab| {
            (pane_contains_any(&tab.panes, session_ids)
                || tab
                    .shells
                    .iter()
                    .any(|id| session_ids.iter().any(|target| target == id)))
                && self.launcher_remote_tab_pending_for(computer_id, &tab.id, cx)
        })
    }

    pub(crate) fn launcher_files_cwd(&self, pane: Option<&PaneKey>, cx: &App) -> Option<PathBuf> {
        let launcher = self.launchers.get(&FrontPageTarget::Local, pane)?;
        normalized_value(launcher.read(cx).cwd.read(cx).text()).map(PathBuf::from)
    }

    pub(crate) fn launcher_files_availability(
        &self,
        pane: Option<&PaneKey>,
        cx: &App,
    ) -> (bool, bool) {
        if !self.remote_client.is_local() {
            return (false, false);
        }
        if let Some(launcher) = self.launchers.get(&FrontPageTarget::Local, pane) {
            return launcher.read(cx).files_shortcut_availability(cx);
        }
        let settings = self.settings(cx);
        (settings.files_view, settings.changes_view)
    }

    pub(crate) fn launcher_files_target(
        &self,
        pane: Option<&PaneKey>,
        cx: &App,
    ) -> (Option<String>, Option<PathBuf>) {
        if let Some(launcher) = self.launchers.get(&FrontPageTarget::Local, pane) {
            let view = launcher.read(cx);
            let project_id = view.scope().project_id().map(str::to_owned);
            let cwd = normalized_value(view.cwd.read(cx).text()).map(PathBuf::from);
            return (project_id, cwd);
        }
        let fallback_project = pane
            .and_then(|key| self.tabs.tabs().iter().find(|tab| tab.id == key.tab_id))
            .and_then(|layout| self.tab_project_id(layout, cx))
            .or_else(|| self.active_project_id(cx));
        (fallback_project, None)
    }

    pub(crate) fn launcher_split_menu_state(
        &self,
        pane: &PaneKey,
        cx: &App,
    ) -> Option<(bool, bool, Option<bool>, Option<usize>)> {
        let launcher = self.launchers.get(&FrontPageTarget::Local, Some(pane))?;
        let view = launcher.read(cx);
        let (files_enabled, changes_enabled) = view.files_shortcut_availability(cx);
        let blocked = view.files_actions_blocked();
        let known_is_git = (!blocked).then(|| view.known_is_git(cx)).flatten();
        let review_count = (!blocked).then(|| view.review_count(cx)).flatten();
        Some((files_enabled, changes_enabled, known_is_git, review_count))
    }

    /// Captures launcher identity, blocked state (remote, pending worktree,
    /// non-Start step, in-flight/completed launch, or runtime update wait),
    /// navigation generation, project scope and normalized cwd so async peer
    /// Files opens can verify the launcher did not move on before resolution
    /// finished.
    pub(crate) fn launcher_guard_snapshot(
        &self,
        pane: Option<&PaneKey>,
        cx: &App,
    ) -> Option<LauncherGuardSnapshot> {
        let launcher = self.launchers.get(&FrontPageTarget::Local, pane)?;
        let view = launcher.read(cx);
        let blocked = view.files_actions_blocked();
        let project_id = view.scope().project_id().map(str::to_owned);
        let cwd = normalized_value(view.cwd.read(cx).text()).map(PathBuf::from);
        Some(LauncherGuardSnapshot {
            entity_id: launcher.entity_id(),
            blocked,
            nav_gen: view.nav_gen,
            project_id,
            cwd,
        })
    }

    pub(crate) fn collect_visible_launcher_badge_consumers(
        &self,
        window_id: gpui::WindowId,
        _owner: gpui::EntityId,
        active: &mut Vec<(
            crate::surfaces::files::badges::BadgeConsumerKey,
            gpui::EntityId,
            PathBuf,
        )>,
        cx: &App,
    ) {
        if !self.remote_client.is_local() || self.route == AppRoute::Settings {
            return;
        }
        let page_visible = self.launcher_page_visible();
        let active_layout = (self.route == AppRoute::Chat)
            .then(|| self.tabs.active())
            .flatten();
        let maximized_pane_id = active_layout
            .and_then(|layout| self.panes.maximized_leaf(layout))
            .map(|leaf| leaf.id.as_str());
        for launcher in self.launchers.snapshot() {
            let view = launcher.read(cx);
            if view.client.target != FrontPageTarget::Local
                || view.step != Step::Start
                || view.new_worktree.is_some()
            {
                continue;
            }
            let visible = match &view.pane {
                None => {
                    page_visible && self.launchers.page(&FrontPageTarget::Local) == Some(&launcher)
                }
                Some(pane) => active_layout.is_some_and(|layout| {
                    layout.id == pane.tab_id
                        && maximized_pane_id.is_none_or(|max_id| max_id == pane.pane_id)
                        && layout.leaf(&pane.pane_id).is_some_and(PaneLeaf::is_empty)
                }),
            };
            if !visible {
                continue;
            }
            if let Some(cwd) = normalized_value(view.cwd.read(cx).text()).map(PathBuf::from) {
                active.push((
                    crate::surfaces::files::badges::BadgeConsumerKey::Launcher {
                        window_id,
                        launcher_id: launcher.entity_id(),
                    },
                    launcher.entity_id(),
                    cwd,
                ));
            }
        }
    }

    pub(crate) fn render_launcher(
        &mut self,
        pane: Option<PaneKey>,
        default_page: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ChatLauncher> {
        let default_page = LauncherState::effective_default_page(
            pane.as_ref(),
            default_page,
            self.front_page_layout(),
        );
        let target = self.front_page_client(cx).target;
        if let Some(launcher) = self.launchers.get(&target, pane.as_ref()).cloned() {
            if LauncherState::context_changed(
                &launcher,
                pane.as_ref(),
                default_page,
                || self.active_tab_project_id(cx),
                cx,
            ) {
                let root = cx.weak_entity();
                let next = cx.new(|cx| {
                    ChatLauncher::new(self, pane.clone(), default_page, window, cx, root)
                });
                return self.launchers.replace_with_carry_over(
                    &target,
                    pane.as_ref(),
                    &launcher,
                    next,
                    cx,
                );
            }
            let computer = self.remote_client.computer().cloned();
            let store = self.app_store.clone();
            LauncherState::reconcile_cached(&launcher, &target, &store, computer, window, cx);
            return launcher;
        }
        // A node event may render the reserved pane before the write reply rekeys its page.
        if let Some(key) = pane.as_ref().filter(|_| !self.remote_client.is_active()) {
            if let Some(waiting) = self.launchers.snapshot().into_iter().find(|candidate| {
                let view = candidate.read(cx);
                view.client.target == target
                    && view.pane.is_none()
                    && matches!(
                        view.update_retry.as_ref().map(|retry| &retry.action),
                        Some(UpdateAction::Chat(request)) if request.pane.as_ref() == Some(key)
                    )
            }) {
                return waiting;
            }
        }
        let replaced = pane
            .is_none()
            .then(|| self.launchers.take_replaced_page_state(&target, cx))
            .flatten();
        let root = cx.weak_entity();
        let launcher =
            cx.new(|cx| ChatLauncher::new(self, pane.clone(), default_page, window, cx, root));
        if let Some(state) = replaced {
            let computer = self.remote_client.computer().cloned();
            launcher.update(cx, |launcher, cx| {
                if let Some(origin) = state.origin {
                    launcher.origin = Some(origin);
                }
                if !state.goal_draft.is_empty() {
                    launcher
                        .goal
                        .update(cx, |field, cx| field.reset(state.goal_draft, cx));
                }
                if state.project.is_some() {
                    launcher.retarget_page(state.project.as_deref(), true, cx);
                }
                if state.step != Step::Start {
                    launcher.open_step(state.step, window, cx);
                }
                launcher.enforce_step_support(Some(window), cx);
                if launcher.client.is_remote() && !launcher.catalog_requested {
                    launcher.refresh_host_catalog(computer, window, cx);
                }
            });
        }
        self.launchers
            .insert(&target, pane.as_ref(), launcher.clone());
        launcher
    }

    pub(super) fn new_tab_project_id(&self, cx: &App) -> Option<String> {
        let visible = self.launcher_page_visible();
        if !visible && self.remote_client.is_local() {
            return self.active_tab_project_id(cx);
        }
        let target = self.front_page_client(cx).target;
        let origin = self.launchers.page_origin(&target, visible, cx);
        if self.remote_client.is_active() {
            let tab = match origin {
                Some(LauncherOrigin::Remote {
                    item: Some(crate::surfaces::remote_client::RemoteItem::Tab(id)),
                    ..
                }) => self.remote_client.tab_layout(&id),
                _ => self.remote_client.layout(),
            };
            return tab
                .or_else(|| self.remote_client.recently_viewed_tab_layout())
                .and_then(|layout| layout.parent_id.clone());
        }
        let tab = match origin {
            Some(LauncherOrigin::Local { tab, .. }) => tab,
            _ => None,
        };
        let tab = tab
            .filter(|id| self.tabs.tabs().iter().any(|tab| &tab.id == id))
            .or_else(|| self.recently_viewed_tab_id(cx))?;
        let nodes = &self.app_store.read(cx).nodes;
        let node = nodes.iter().find(|node| node.id == tab)?;
        crate::surfaces::sidebar::node_project_id(nodes, node)
    }

    /// A project's + locks the picker. A role's + anchors the row to that
    /// role while keeping the picker free.
    pub(crate) fn open_launcher_page(
        &mut self,
        scope: ProjectScope,
        step: Step,
        locked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.front_page_client(cx).target;
        if self.create_modal_open()
            || self
                .launchers
                .start_pending(&target, self.front_page_layout(), cx)
        {
            return;
        }
        let visible =
            self.launcher_page_visible() && !self.launchers.page_has_update_retry(&target, cx);
        let origin = if self.remote_client.is_active() {
            LauncherOrigin::Remote {
                computer_id: self.remote_client.computer_id().map(str::to_owned),
                item: self.remote_client.active_item().cloned(),
            }
        } else {
            LauncherOrigin::Local {
                route: self.route.clone(),
                tab: self.tabs.active_tab_id().map(str::to_owned),
            }
        };
        if self.remote_client.is_active() {
            self.select_remote_item(crate::surfaces::remote_client::RemoteItem::Launcher, cx);
        } else {
            self.setup.open = false;
            self.set_route(AppRoute::Launcher, cx);
        }
        if !visible {
            let target = self.front_page_client(cx).target;
            self.launchers.reset_page(&target, cx);
        }
        self.front_page_sidebar().update(cx, |sidebar, cx| {
            sidebar.set_active_project(scope.project_id().map(str::to_owned), cx)
        });
        let target = self.front_page_client(cx).target;
        let previous = visible
            .then(|| self.launchers.page(&target).cloned())
            .flatten();
        let was_requested = previous
            .as_ref()
            .is_some_and(|page| page.read(cx).catalog_requested);
        let launcher = self.render_launcher(None, true, window, cx);
        let refresh_cached = was_requested && previous.as_ref() == Some(&launcher);
        let computer = self.remote_client.computer().cloned();
        launcher.update(cx, |launcher, cx| {
            launcher.open_on_page(
                (!visible).then_some(origin),
                scope.project_id(),
                locked,
                step,
                window,
                cx,
            );
            if refresh_cached || (launcher.client.is_remote() && !launcher.catalog_requested) {
                launcher.refresh_host_catalog(computer, window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn launcher_page_closable(&self, cx: &App) -> bool {
        if !self.launcher_page_visible() {
            return false;
        }
        let target = self.front_page_client(cx).target;
        let has_local_tabs = !self.tabs.tabs().is_empty();
        let active_remote_id = self.remote_client.computer_id();
        let remote_has_fallback = self.remote_client.fallback_remote_item(cx).is_some();
        let Some(launcher) = self.launchers.page(&target) else {
            return false;
        };
        match &launcher.read(cx).origin {
            Some(mission::LauncherOrigin::Local {
                route: AppRoute::Chat,
                ..
            }) => {
                if self.remote_client.is_active() && !self.all_hosts_mode {
                    remote_has_fallback
                } else {
                    has_local_tabs
                }
            }
            Some(mission::LauncherOrigin::Local { .. }) => {
                if self.remote_client.is_active() && !self.all_hosts_mode {
                    remote_has_fallback
                } else {
                    true
                }
            }
            None => !self.remote_client.is_active() && has_local_tabs,
            Some(mission::LauncherOrigin::Remote {
                computer_id,
                item: Some(_),
            }) => {
                let matches_active = self.remote_client.is_active()
                    && computer_id
                        .as_deref()
                        .is_none_or(|id| active_remote_id == Some(id));
                if matches_active {
                    true
                } else if self.all_hosts_mode {
                    let has_origin_host = computer_id.as_deref().is_some_and(|id| {
                        self.app_store
                            .read(cx)
                            .remote_clients
                            .read(cx)
                            .computers
                            .iter()
                            .any(|c| c.id == id && c.paired && !c.is_turned_off())
                    });
                    has_origin_host
                        || if self.remote_client.is_active() {
                            remote_has_fallback || has_local_tabs
                        } else {
                            has_local_tabs
                        }
                } else if self.remote_client.is_active() {
                    remote_has_fallback
                } else {
                    has_local_tabs
                }
            }
            Some(mission::LauncherOrigin::Remote { item: None, .. }) => {
                if self.remote_client.is_local() {
                    has_local_tabs
                } else {
                    false
                }
            }
        }
    }

    pub(crate) fn close_launcher_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.launcher_page_closable(cx) {
            return;
        }
        let target = self.front_page_client(cx).target;
        if let Some(launcher) = self.launchers.page(&target).cloned() {
            launcher.update(cx, |launcher, cx| launcher.leave_page(window, cx));
        }
    }

    pub(crate) fn launcher_page_visible(&self) -> bool {
        if self.route == AppRoute::Settings {
            return false;
        }
        self.launcher_is_empty_state()
            || if self.remote_client.is_active() {
                matches!(
                    self.remote_client.active_item(),
                    Some(crate::surfaces::remote_client::RemoteItem::Launcher)
                )
            } else {
                self.route == AppRoute::Launcher
            }
    }

    /// The launcher as the window's empty state: nothing was opened, and there
    /// is no tab to show. It is always Recents with no project.
    pub(crate) fn launcher_is_empty_state(&self) -> bool {
        if self.remote_client.is_active() {
            self.remote_client.active_item().is_none() && self.front_page_layout().is_none()
        } else {
            self.route == AppRoute::Chat && self.tabs.active().is_none()
        }
    }

    fn reserve_update_pane(
        &mut self,
        launcher: &Entity<ChatLauncher>,
        pane: Option<PaneKey>,
        scope: &ProjectScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneKey> {
        if pane.is_some() || launcher.read(cx).client.is_remote() {
            return pane;
        }
        let mut layout = PaneLayout::single(None, &[]);
        layout.id = runner_core::event_log::UlidGen::new().next().unwrap();
        layout.parent_id = scope.project_id().map(str::to_owned);
        let pane = PaneKey::new(&layout.id, &layout.focused_pane_id);
        let store = self.app_store.clone();
        let reservation = TabStart::begin(
            store.read(cx).launcher_tabs_pending.clone(),
            format!("local:{}", layout.id),
            layout.clone(),
        )?;
        let origin = LaunchOrigin::capture(self, window, cx);
        let client = launcher.read(cx).client.clone();
        let scope = scope.clone();
        let reserved = pane.clone();
        let expected = LocalPlacement::capture(store.read(cx), None);
        let view = launcher.clone();
        let tab_id = layout.id.clone();
        let task = cx.background_spawn(async move {
            expected.check_connection()?;
            client.place_launch(&layout, layout.parent_id.clone(), Some(&expected))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let refreshed = AppStore::refresh_after_launch(&store, cx).await;
            AppStore::release_tab_start(&store, Some(reservation), cx);
            let _ = weak.update_in(cx, |root, window, cx| {
                let page = root.launchers.page(&view.read(cx).client.target) == Some(&view);
                let current =
                    page && origin.current(root, window, cx, |layout| layout.id == tab_id);
                if !origin.connected(root, cx) {
                    view.update(cx, |view, cx| {
                        view.update_retry = None;
                        view.clear_pending(cx);
                    });
                    if !page {
                        root.launchers.remove(&view);
                    }
                } else if result.is_ok() || root.tabs.tabs().iter().any(|tab| tab.id == tab_id) {
                    root.launchers
                        .bind_reserved_pane(&view, reserved, &scope, cx);
                    if current {
                        root.apply_tab_rows(cx);
                        if root.tabs.activate(&tab_id) {
                            root.set_route(AppRoute::Chat, cx);
                        }
                    }
                    if let Err(error) = result.and(refreshed) {
                        root.show_chat_error(error.to_string(), cx);
                    }
                } else if let Err(error) = result {
                    view.update(cx, |view, cx| {
                        view.update_retry = None;
                        view.set_error(error.to_string(), cx);
                    });
                    if !page {
                        root.launchers.remove(&view);
                        root.show_chat_error(error.to_string(), cx);
                    }
                }
                root.drain_ready_launches(window, cx);
                cx.notify();
            });
        })
        .detach();
        Some(pane)
    }

    pub(crate) fn launch_local_shell(
        &mut self,
        input: crate::surfaces::front_page::actions::ShellStart,
        launcher: Option<Entity<ChatLauncher>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.app_store.clone();
        let mut draft = input.draft;
        let existing = !draft.id.is_empty()
            && launcher
                .as_ref()
                .is_none_or(|view| view.read(cx).pane.is_some());
        let key = if existing {
            format!("local:{}", draft.id)
        } else {
            format!("new-shell:{}", self.window_label)
        };
        let Some(guard) = TabStart::begin(
            store.read(cx).launcher_tabs_pending.clone(),
            key,
            draft.clone(),
        ) else {
            if let Some(launcher) = launcher {
                launcher.update(cx, |view, cx| view.clear_pending(cx));
            }
            if store.read(cx).tab_writes.pending(&draft.id) {
                self.show_chat_error(crate::i18n::message("ui.tab_change_pending"), cx);
            }
            return;
        };
        let expected =
            LocalPlacement::capture(store.read(cx), existing.then_some(draft.id.as_str()));
        let direct = launcher.is_none();
        let target = PaneKey::new(&draft.id, input.pane.as_deref().expect("shell pane"));
        let origin = LaunchOrigin::capture(self, window, cx);
        let scope = ProjectScope::or_root(input.project.clone());
        let client = FrontPageClient::local(store.read(cx).client.clone());
        let place = !draft.id.is_empty();
        let destination = target.clone();
        let task = cx.background_spawn(async move {
            expected.check_connection()?;
            let session =
                client.start_shell(input.project.clone(), input.cwd, input.worktree, input.size)?;
            if place {
                draft
                    .assign_session(&destination.pane_id, &session)
                    .map_err(|error| runner_core::protocol::ClientError::msg(error.to_string()))?;
                if direct {
                    let rows = client.local_daemon().node_list()?;
                    expected.check(rows.iter().find(|row| row.id == draft.id))?;
                    client.layout(&draft, input.project)?;
                } else {
                    expected.check_connection()?;
                    client.place_launch(&draft, input.project, Some(&expected))?;
                }
            }
            Ok::<_, runner_core::protocol::ClientError>(session)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let refreshed = AppStore::refresh_after_launch(&store, cx).await;
            AppStore::release_tab_start(&store, Some(guard), cx);
            let _ = weak.update_in(cx, |root, window, cx| {
                cx.defer_in(window, |root, window, cx| {
                    root.drain_ready_launches(window, cx)
                });
                let current = origin.current(root, window, cx, |tab| {
                    result.as_ref().is_ok_and(|id| tab.contains_session(id))
                }) && launcher
                    .as_ref()
                    .is_none_or(|view| root.local_launcher_selected(view, cx));
                if direct && existing && (result.is_err() || refreshed.is_err()) {
                    root.panes.clear_transition_for_tab(&target.tab_id);
                }
                if !origin.connected(root, cx) {
                    if let Some(launcher) = launcher {
                        launcher.update(cx, |view, cx| view.clear_pending(cx));
                        if result.is_ok() || !root.launcher_target_available(&launcher, cx) {
                            root.launchers.remove(&launcher);
                        }
                    }
                    return;
                }
                if root.remote_client.is_local() {
                    root.apply_tab_rows(cx);
                }
                if let (Some(launcher), Ok(session), Err(error)) = (&launcher, &result, &refreshed)
                {
                    if root.await_placed_launcher(launcher, session, error, cx) {
                        return;
                    }
                }
                let result = result.map_err(|error| error.to_string());
                let mut inline_error = false;
                if let Some(launcher) = &launcher {
                    let placed = place
                        && root.tabs.tabs().iter().any(|tab| {
                            tab.id == target.tab_id
                                && tab
                                    .root
                                    .leaves()
                                    .iter()
                                    .any(|leaf| leaf.id == target.pane_id && leaf.is_occupied())
                        });
                    inline_error =
                        result.is_err() && !placed && root.launcher_target_available(launcher, cx);
                    launcher.update(cx, |view, cx| {
                        view.finish_shell_launch(
                            false,
                            &result.clone().map(Some),
                            !inline_error,
                            cx,
                        )
                    });
                    if !inline_error {
                        root.launchers.remove(launcher);
                    }
                }
                cx.notify();
                let result = result.map_err(anyhow::Error::msg).and_then(|session| {
                    refreshed?;
                    if !current {
                        return Ok(());
                    }
                    if place && !root.launch_pane_contains(&target, &session) {
                        return Ok(());
                    }
                    if !root.tabs.activate_session(&session) {
                        bail!("terminal tab was not created");
                    }
                    root.sync_active_project_from_active_tab(cx);
                    root.set_route(AppRoute::Chat, cx);
                    root.ensure_active_tab_attached(window, cx)?;
                    if launcher.is_some() {
                        root.reveal_started_scope(&scope, cx);
                    }
                    root.mark_active_tab_viewed(window, cx);
                    root.sync_cached_active_chat_detail(cx);
                    root.begin_chat_transition(
                        &session,
                        chat_lifecycle::TransitionKind::Starting,
                        Some(0),
                        window,
                        cx,
                    );
                    Ok(())
                });
                if let Err(error) = result {
                    if !inline_error {
                        root.show_chat_error(error.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn await_placed_launcher(
        &mut self,
        launcher: &Entity<ChatLauncher>,
        session: &str,
        error: &runner_core::protocol::ClientError,
        cx: &mut Context<Self>,
    ) -> bool {
        if launcher.read(cx).pane.is_none() || !self.launcher_target_available(launcher, cx) {
            return false;
        }
        // The write succeeded but the node read failed. Keep the existing launcher
        // non-submittable until the next node event replaces it with the terminal.
        launcher.update(cx, |view, cx| {
            view.launched_session = Some(session.to_owned());
            cx.notify();
        });
        self.show_chat_error(error.to_string(), cx);
        true
    }

    fn local_launcher_selected(&self, launcher: &Entity<ChatLauncher>, cx: &App) -> bool {
        let view = launcher.read(cx);
        if view.pane.is_none() {
            self.launchers.page(&view.client.target) == Some(launcher)
        } else {
            self.update_launcher_visible(launcher, cx)
        }
    }

    fn launcher_target_available(&self, launcher: &Entity<ChatLauncher>, cx: &App) -> bool {
        let view = launcher.read(cx);
        self.launchers.get(&view.client.target, view.pane.as_ref()) == Some(launcher)
            && view.pane.as_ref().is_none_or(|pane| {
                self.tabs.tabs().iter().any(|tab| {
                    tab.id == pane.tab_id
                        && tab
                            .root
                            .leaves()
                            .iter()
                            .any(|leaf| leaf.id == pane.pane_id && leaf.is_empty())
                })
            })
    }

    fn launch_pane_contains(&self, target: &PaneKey, session: &str) -> bool {
        self.tabs.tabs().iter().any(|layout| {
            layout.id == target.tab_id
                && layout.root.leaves().iter().any(|leaf| {
                    leaf.id == target.pane_id && leaf.session_id.as_deref() == Some(session)
                })
        })
    }

    pub(super) fn launch_from_launcher(
        &mut self,
        launcher: Entity<ChatLauncher>,
        request: LaunchRequest,
        background: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = launcher.read(cx).client.clone();
        if !client.valid()
            || (client.target != self.front_page_client(cx).target
                && (!background || client.is_remote()))
        {
            return;
        }
        if client.is_remote()
            && request
                .pane
                .as_ref()
                .is_some_and(|pane| self.remote_client.tab_has_local_files(&pane.tab_id, cx))
        {
            launcher.update(cx, |view, cx| {
                view.pending = None;
                view.error = Some(crate::i18n::text("ui.remote_mixed_tab_layout_locked").into());
                cx.notify();
            });
            return;
        }
        let initial_prompt = request.key.as_ref().and_then(|_| {
            launcher
                .read(cx)
                .resolve_initial_prompt(request.initial_prompt.clone(), cx)
        });
        let gated = request
            .key
            .as_ref()
            .and_then(|key| launcher.read(cx).gated_runtime(key));
        if let Some((runtime, installed)) = gated.filter(|(runtime, _)| {
            !self
                .target_task(&client.target, *runtime)
                .is_some_and(|task| {
                    task.state == runner_core::protocol::RuntimeUpdateState::Succeeded
                })
        }) {
            let updatable = crate::surfaces::agent_recovery::runtime_updatable_for_version(
                runtime,
                installed.as_deref(),
            );
            let pane =
                self.reserve_update_pane(&launcher, request.pane, &request.scope, window, cx);
            let retry_request = LaunchRequest {
                pane,
                initial_prompt,
                ..request
            };
            launcher.update(cx, |view, cx| {
                let gate = view.version_gate_for(runtime);
                view.set_chat_update_retry(runtime, gate, retry_request, updatable, cx);
            });
            if updatable {
                self.start_target_update(client, runtime, window, cx);
            }
            return;
        }
        let has_pane = request.pane.is_some();
        let mut placement = resolve_pane_placement(
            request.pane,
            client.is_remote(),
            &self.tabs,
            &self.remote_client,
        );
        if has_pane && placement.is_none() {
            launcher.update(cx, |launcher, cx| launcher.fail_missing_target_tab(cx));
            return;
        }
        if launcher.read(cx).default_page {
            if let Some((layout, _)) = placement.as_mut() {
                layout.parent_id = request.scope.project_id().map(str::to_owned);
            }
        }
        let size = placement
            .as_ref()
            .map(|(layout, pane)| self.estimated_terminal_size(layout, pane, window, cx))
            .unwrap_or((INITIAL_COLS, INITIAL_ROWS));
        if request.key.is_none() && !client.is_remote() {
            let input = prepare_shell_start(
                placement,
                &request.scope,
                request.cwd,
                request.worktree,
                size,
            );
            self.launch_local_shell(input, Some(launcher), window, cx);
            return;
        }
        let tab_guard = if let Some((layout, _)) = &placement {
            let displayed_target = self.front_page_client(cx).target;
            let Some(guard) = LauncherState::begin_tab_start(
                &displayed_target,
                &client.target,
                layout,
                &self.app_store,
                &self.remote_client,
                cx,
            ) else {
                launcher.update(cx, |launcher, cx| launcher.clear_pending(cx));
                if !client.is_remote() && self.app_store.read(cx).tab_writes.pending(&layout.id) {
                    self.show_chat_error(crate::i18n::message("ui.tab_change_pending"), cx);
                }
                return;
            };
            Some(guard)
        } else {
            None
        };
        let Some(key) = request.key else {
            let input = prepare_shell_start(
                placement,
                &request.scope,
                request.cwd,
                request.worktree,
                size,
            );
            use crate::surfaces::front_page::actions::WorkspaceAction;
            let Some((action, operation)) =
                WorkspaceAction::shell(self, input, (!background).then_some(window), cx)
            else {
                launcher.update(cx, |launcher, cx| launcher.clear_pending(cx));
                return;
            };
            let remote = action.client.is_remote();
            let scope = request.scope;
            let task = cx.background_spawn(async move {
                let mut tab_guard = tab_guard;
                let result = operation();
                if let (Some(guard), Ok(_)) = (tab_guard.as_mut(), &result) {
                    guard.await_host();
                }
                (tab_guard, result)
            });
            cx.spawn_in(window, async move |weak, cx| {
                let (tab_guard, result) = task.await;
                drop(tab_guard);
                let _ = weak.update_in(cx, |root, window, cx| {
                    cx.defer_in(window, |root, window, cx| {
                        root.drain_ready_launches(window, cx)
                    });
                    let launcher_visible = remote
                        && (root.update_launcher_visible(&launcher, cx)
                            || launcher.read(cx).pane.as_ref().is_some_and(|pane| {
                                root.front_page_is_chat()
                                    && root.front_page_layout().is_some_and(|layout| {
                                        layout.id == pane.tab_id
                                            && layout.root.leaves().iter().any(|leaf| {
                                                leaf.id == pane.pane_id && leaf.is_empty()
                                            })
                                            && root
                                                .panes
                                                .maximized_leaf(layout)
                                                .is_none_or(|leaf| leaf.id == pane.pane_id)
                                    })
                            }));
                    let mut action = action;
                    action.suppress_non_retry_error_toast = launcher_visible;
                    let launch_outcome: Result<Option<String>, String> = result
                        .as_ref()
                        .map(|done| done.session.clone())
                        .map_err(Clone::clone);
                    let reveal_remote = remote
                        && result.is_ok()
                        && action.client.valid()
                        && root.front_page_client(cx).target == action.client.target;
                    let (_, toast_took_error) =
                        WorkspaceAction::complete_shell(root, action, result, cx);
                    launcher.update(cx, |launcher, cx| {
                        launcher.finish_shell_launch(remote, &launch_outcome, toast_took_error, cx);
                    });
                    if reveal_remote {
                        root.reveal_started_scope(&scope, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        };
        let scope = request.scope;
        let worktree = request.worktree;
        let use_role_directory = client.is_remote()
            && matches!(key, EntryKey::Role(_))
            && !launcher.read(cx).changed_directory
            && !launcher.read(cx).honors_displayed_cwd
            && worktree.is_none()
            && client.supports(&["role"]);
        let (launch, started_key) = launcher.read(cx).build_chat_launch(
            &key,
            &scope,
            request.cwd,
            worktree.clone(),
            use_role_directory,
            placement,
            size,
            initial_prompt,
        );
        let remote = client
            .is_remote()
            .then(|| {
                self.remote_client
                    .prepare_chat_launch(client.clone(), launch.placement.as_ref())
            })
            .flatten();
        if client.is_remote() && remote.is_none() {
            launcher.update(cx, |launcher, cx| launcher.clear_pending(cx));
            return;
        }
        let directory = self.app_store.read(cx).app_data_dir.clone();
        let store = self.app_store.clone();
        let origin = LaunchOrigin::capture(self, window, cx);
        let expected = (!client.is_remote()).then(|| {
            LocalPlacement::capture(
                store.read(cx),
                launch
                    .placement
                    .as_ref()
                    .map(|(layout, _)| layout.id.as_str()),
            )
        });
        let task = spawn_chat_launch_task(
            client,
            launch,
            (directory, key.clone()),
            use_role_directory,
            tab_guard,
            expected,
            cx,
        );
        #[cfg(test)]
        let test_gate = launcher.update(cx, |view, _| view.launch_test_gates.pop_front());
        cx.spawn_in(window, async move |weak, cx| {
            let (tab_guard, launch, result) = task.await;
            #[cfg(test)]
            let _applied = match test_gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let refreshed = if remote.is_none() {
                AppStore::refresh_after_launch(&store, cx).await
            } else {
                Ok(())
            };
            AppStore::release_tab_start(&store, tab_guard, cx);
            let _ = weak.update_in(cx, |root, window, cx| {
                cx.defer_in(window, |root, window, cx| {
                    root.drain_ready_launches(window, cx)
                });
                if remote.is_none() && !origin.connected(root, cx) {
                    launcher.update(cx, |view, cx| view.clear_pending(cx));
                    if result.is_ok() || !root.launcher_target_available(&launcher, cx) {
                        root.launchers.remove(&launcher);
                    }
                    return;
                }
                if let Some(gate) = result
                    .as_ref()
                    .err()
                    .and_then(|error| error.version_gate.clone())
                {
                    let pane = root.reserve_update_pane(
                        &launcher,
                        launch
                            .placement
                            .as_ref()
                            .map(|(layout, pane)| PaneKey::new(&layout.id, pane)),
                        &scope,
                        window,
                        cx,
                    );
                    let retry_request = LaunchRequest {
                        key: Some(key.clone()),
                        pane,
                        scope: scope.clone(),
                        cwd: launch.input.cwd.clone(),
                        worktree: worktree.clone(),
                        initial_prompt: launch.input.initial_prompt.clone(),
                    };
                    launcher.update(cx, |view, cx| {
                        view.set_chat_update_retry(
                            gate.runtime,
                            Some(gate),
                            retry_request,
                            false,
                            cx,
                        );
                    });
                }
                if let Some(action) = remote {
                    if !root.remote_client.settle_chat_launch(&action) {
                        return;
                    }
                    launcher.update(cx, |launcher, cx| {
                        launcher.finish_remote_chat_launch(
                            started_key,
                            launch.started,
                            &result,
                            cx,
                        );
                    });
                    if let Ok(output) = result {
                        let launched_role = match &key {
                            EntryKey::Role(id) => launcher
                                .read(cx)
                                .roles
                                .iter()
                                .find(|role| &role.id == id)
                                .map(|role| role.handle.clone()),
                            EntryKey::Agent(_) => None,
                        };
                        let launched_session = output.session.clone();
                        let launched_layout = output.layout.clone();
                        root.remote_client.complete_chat_launch(
                            action,
                            output.session,
                            output.layout,
                            cx,
                        );
                        root.sync_remote_state(cx);
                        let started_role = {
                            let is_single_pane = launched_layout
                                .as_ref()
                                .is_none_or(|layout| layout.root.leaves().len() == 1);
                            let grouped_active = !root.all_hosts_mode
                                && root
                                    .front_page_sidebar()
                                    .read(cx)
                                    .active_session_view(cx)
                                    .shows_roles_section();
                            if is_single_pane || grouped_active {
                                root.active_host_sidebar().read(cx).remote_launch_role_key(
                                    launched_layout.as_ref(),
                                    &launched_session,
                                    launched_role.as_deref(),
                                )
                            } else {
                                None
                            }
                        };
                        root.reveal_started_chat(started_role, &scope, cx);
                    }
                } else {
                    if root.remote_client.is_local() {
                        root.apply_tab_rows(cx);
                    }
                    if let (Ok(output), Err(error)) = (&result, &refreshed) {
                        if root.await_placed_launcher(&launcher, &output.session, error, cx) {
                            return;
                        }
                    }
                    launcher.update(cx, |launcher, cx| {
                        launcher.finish_local_chat_launch(
                            started_key,
                            launch.started.clone(),
                            &result,
                            cx,
                        );
                    });
                    let current = origin.current(root, window, cx, |tab| {
                        launch
                            .started
                            .as_deref()
                            .is_some_and(|id| tab.contains_session(id))
                    }) && root.local_launcher_selected(&launcher, cx);
                    if result.is_ok() || !root.launcher_target_available(&launcher, cx) {
                        root.launchers.remove(&launcher);
                        match result {
                            Err(error) => root.show_chat_error(error.to_string(), cx),
                            Ok(output) => {
                                if let Err(error) = refreshed {
                                    root.show_chat_error(error.to_string(), cx);
                                } else if current
                                    && launch.placement.as_ref().is_none_or(|(layout, pane)| {
                                        root.launch_pane_contains(
                                            &PaneKey::new(&layout.id, pane),
                                            &output.session,
                                        )
                                    })
                                {
                                    root.finish_local_chat_launch(
                                        launch.started,
                                        Ok(output),
                                        window,
                                        cx,
                                    );
                                }
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
impl ChatLauncher {
    pub(crate) fn error_for_test(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn loading_for_test(&self) -> bool {
        self.loading
    }

    pub(crate) fn catalog_loaded_for_test(&self) -> bool {
        self.catalog_loaded
    }

    pub(crate) fn step_for_test(&self) -> &Step {
        &self.step
    }

    pub(crate) fn role_handles_for_test(&self) -> Vec<String> {
        self.roles.iter().map(|role| role.handle.clone()).collect()
    }

    pub(crate) fn selected_role_for_test(&self, cx: &App) -> Option<(String, String)> {
        if self.role_preselect_missing {
            return None;
        }
        let (rows, _) = self.rows(cx);
        let row = rows.get(self.selected)?;
        match &row.choice {
            Choice::Chat(EntryKey::Role(id)) => self
                .roles
                .iter()
                .find(|role| role.id == *id)
                .map(|role| (role.id.clone(), role.handle.clone())),
            _ => None,
        }
    }
}

#[cfg(test)]
impl NativeRoot {
    pub(crate) fn test_open_empty_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut layout = PaneLayout::single(None, &[]);
        layout.id = runner_core::event_log::UlidGen::new().next().unwrap();
        self.front_page_client(cx)
            .launcher_layout(&layout, None)
            .unwrap();
        self.reload_tabs(cx).unwrap();
        self.tabs.activate(&layout.id);
        self.set_route(AppRoute::Chat, cx);
        self.render_launcher(
            Some(PaneKey::new(&layout.id, &layout.focused_pane_id)),
            true,
            window,
            cx,
        );
    }

    pub(crate) fn open_pane_chat_modal(
        &mut self,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane(pane_id, cx);
        let layout = self.front_page_layout().unwrap();
        let pane = PaneKey::new(&layout.id, pane_id);
        self.render_launcher(Some(pane), false, window, cx);
    }

    pub(crate) fn test_start_gated_codex_in_pane(
        &mut self,
        pane: PaneKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ChatLauncher> {
        let launcher = self.render_launcher(Some(pane.clone()), false, window, cx);
        launcher.update(cx, |view, _| {
            let mut agent = RuntimeCatalogEntry::for_runtime(Runtime::Codex).unwrap();
            agent.available = true;
            let mut runtime: RuntimeChoice = agent.into();
            runtime.below_minimum = true;
            runtime.installed_version = Some("0.1.0".into());
            view.runtimes = vec![runtime];
        });
        self.launch_from_launcher(
            launcher.clone(),
            LaunchRequest {
                key: Some(EntryKey::Agent("codex".into())),
                pane: Some(pane),
                scope: ProjectScope::Root,
                cwd: None,
                worktree: None,
                initial_prompt: None,
            },
            false,
            window,
            cx,
        );
        launcher
    }

    pub(crate) fn test_start_local_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self
            .front_page_layout()
            .map(|layout| PaneKey::new(&layout.id, &layout.focused_pane_id));
        let launcher = self.render_launcher(pane.clone(), pane.is_none(), window, cx);
        launcher.update(cx, |launcher, _| {
            let mut agent = RuntimeCatalogEntry::for_runtime(Runtime::Codex).unwrap();
            agent.available = true;
            launcher.runtimes = vec![agent.into()];
        });
        self.test_start_launcher(window, cx);
    }

    pub(crate) fn test_reserve_local_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.render_launcher(None, true, window, cx);
        let pane = self.reserve_update_pane(&page, None, &ProjectScope::Root, window, cx);
        page.update(cx, |view, cx| {
            view.set_chat_update_retry(
                Runtime::Codex,
                None,
                LaunchRequest {
                    key: Some(EntryKey::Agent("codex".into())),
                    pane,
                    scope: ProjectScope::Root,
                    cwd: None,
                    worktree: None,
                    initial_prompt: None,
                },
                false,
                cx,
            );
        });
        assert!(self.update_launcher_visible(&page, cx));
    }

    pub(crate) fn test_start_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let launcher = if self.launcher_page_visible() {
            self.render_launcher(None, true, window, cx)
        } else {
            let layout = self.front_page_layout().unwrap();
            let pane = PaneKey::new(&layout.id, &layout.focused_pane_id);
            self.render_launcher(Some(pane), layout.root.leaves().len() == 1, window, cx)
        };
        let (key, scope, cwd) = launcher.update(cx, |launcher, cx| {
            let (rows, _) = launcher.rows(cx);
            let row = &rows[0];
            let Choice::Chat(key) = &row.choice else {
                panic!("expected a chat row");
            };
            launcher.pending = Some(row.choice.clone());
            (
                key.clone(),
                launcher.project.scope(),
                normalized_value(launcher.cwd.read(cx).text()),
            )
        });
        let pane = launcher.read(cx).pane.clone();
        self.launch_from_launcher(
            launcher,
            LaunchRequest {
                key: Some(key),
                pane,
                scope,
                cwd,
                worktree: None,
                initial_prompt: None,
            },
            false,
            window,
            cx,
        );
    }
    pub(crate) fn test_start_launcher_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let launcher = if self.launcher_page_visible() {
            self.render_launcher(None, true, window, cx)
        } else {
            let layout = self.front_page_layout().unwrap();
            let pane = PaneKey::new(&layout.id, &layout.focused_pane_id);
            self.render_launcher(Some(pane), layout.root.leaves().len() == 1, window, cx)
        };
        let (scope, cwd) = launcher.update(cx, |launcher, cx| {
            launcher.pending = Some(Choice::Terminal);
            (
                launcher.project.scope(),
                normalized_value(launcher.cwd.read(cx).text()),
            )
        });
        let pane = launcher.read(cx).pane.clone();
        self.launch_from_launcher(
            launcher,
            LaunchRequest {
                key: None,
                pane,
                scope,
                cwd,
                worktree: None,
                initial_prompt: None,
            },
            false,
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod remote_tests;

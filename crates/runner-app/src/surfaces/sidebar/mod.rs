//! Native sidebar: durable node tree, project containers, tab rows, and attention.

mod activation;
mod active;
pub(crate) mod all_hosts;
mod archive;
mod drag;
mod elements;
mod link;
mod link_picker;
#[cfg(test)]
mod link_tests;
mod location;
mod logic;
mod menus;
mod model;
mod project;
mod project_editor;
mod projection_index;
#[cfg(test)]
mod projection_index_tests;
mod roles;
#[cfg(test)]
mod roles_tests;
mod rows;
mod rows_render;
mod shortcuts;
mod state;
#[cfg(test)]
mod tests;
mod view;
mod worktree_archive;

pub(crate) use active::{
    SidebarPreviewData, SidebarPreviewHostSection, SidebarPreviewMission, SidebarPreviewRoleGroup,
    SidebarPreviewRow,
};
pub(crate) use all_hosts::{AllHostsKey, LOCAL_HOST_COLLAPSE_KEY};
pub(crate) use archive::{
    archive_all_confirmation_body, archive_confirmation_counts, archive_targets_for_chats,
    linked_missions_for_local_chats, LinkedMissionArchiveItem, LinkedMissionIdleState,
};
pub(crate) use elements::{
    default_session_label, direct_chat_display_status, project_children, session_label,
    session_label_live, sidebar_section_header, SidebarItemView,
};
#[cfg(test)]
pub(crate) use location::{
    resolve_row_location_with_resolver, LocationKind, LocationMode, PaneLocationInput,
};
pub(crate) use logic::{row_matches_status, AttentionState, SidebarActivationTarget};
#[cfg(test)]
pub(crate) use projection_index::metrics as projection_metrics;
pub(crate) use roles::{unique_local_tab_role_key, unique_remote_pane_role_key};
pub(crate) use worktree_archive::{
    checked_worktrees_to_remove, remote_archive_overview_fingerprint,
    render_worktree_remove_options, RemoteArchiveCleanup, WorktreeCleanScope, WorktreeRemoveOption,
    WorktreeToRemove,
};
#[cfg(test)]
pub(crate) use worktree_archive::{emptied_managed_worktrees_for_archive, WorktreeRemoveState};

use super::*;
use crate::surfaces::front_page::model::{
    MissionDisplay as MissionSummary, SessionDisplay, SidebarNodeDisplay as NodeRow,
};
use crate::surfaces::sidebar::logic::{DropTarget, NumberedSidebarRow, SidebarShortcutRow};
use crate::*;
use gpui::WeakEntity;
use projection_index::{SidebarNodeRef, SidebarProjectionIndex};
use runner_app::ui::TextField;
use runner_core::protocol::node::NodeType;
use runner_core::protocol::project::ProjectScope;

#[derive(Clone, Copy)]
enum ArchiveErrorTarget {
    App,
    Chat,
}

use super::front_page::client::ArchiveSessionOperation;

#[derive(Clone)]
enum SidebarRow {
    Tab {
        node: NodeRow,
        layout: PaneLayout,
        members: Vec<SessionDisplay>,
        attention: AttentionState,
        rollup: runner_app::ui::agent_status::StatusRollup,
    },
    Mission {
        node: NodeRow,
        summary: MissionSummary,
        attention: AttentionState,
    },
}

impl SidebarRow {
    fn node(&self) -> &NodeRow {
        match self {
            Self::Tab { node, .. } | Self::Mission { node, .. } => node,
        }
    }

    fn attention(&self) -> AttentionState {
        match self {
            Self::Tab { attention, .. } | Self::Mission { attention, .. } => *attention,
        }
    }

    fn is_live(&self) -> bool {
        match self {
            Self::Tab { members, .. } => members
                .iter()
                .any(|member| member.status == SessionStatus::Running),
            Self::Mission { summary, .. } => summary.any_session_live,
        }
    }

    fn shortcut_row_with_project(
        &self,
        resolve_project: impl FnOnce(&NodeRow) -> Option<String>,
    ) -> SidebarShortcutRow {
        let node = self.node();
        let target = match self {
            Self::Tab {
                layout, members, ..
            } => SidebarActivationTarget::Tab {
                tab_id: node.id.clone(),
                session_id: elements::resolve_tab_activation_session(layout, members, None),
            },
            Self::Mission { summary, .. } => SidebarActivationTarget::Mission {
                mission_id: summary.mission.id.clone(),
                project_id: resolve_project(node),
            },
        };
        SidebarShortcutRow {
            node_id: node.id.clone(),
            target,
        }
    }

    fn shortcut_row_with_index(&self, index: &SidebarProjectionIndex) -> SidebarShortcutRow {
        self.shortcut_row_with_project(|node| index.node_project_id(node).map(str::to_owned))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SidebarRenameTarget {
    Tab {
        node_id: String,
        original: String,
        // Single-pane tabs carry their name on the session, the way the pane
        // header renames them; grouped tabs name the tab node.
        session_id: Option<String>,
    },
    Mission {
        mission_id: String,
        original: String,
    },
}

impl SidebarRenameTarget {
    fn matches(&self, kind: NodeType, id: &str) -> bool {
        match (self, kind) {
            (Self::Tab { node_id, .. }, NodeType::Tab) => node_id == id,
            (Self::Mission { mission_id, .. }, NodeType::Mission) => mission_id == id,
            _ => false,
        }
    }
}

pub(crate) struct SidebarRename {
    pending: bool,
    target: SidebarRenameTarget,
    input: Entity<TextField>,
}

#[derive(Clone)]
struct SidebarNodeDrag {
    node_id: String,
    host: Option<String>,
    label: String,
    icon: Option<(ChatIcon, bool)>,
    width: std::rc::Rc<std::cell::Cell<Pixels>>,
}

impl SidebarNodeDrag {
    fn new(node_id: String, label: String, icon: Option<(ChatIcon, bool)>) -> Self {
        Self {
            node_id,
            host: None,
            label,
            icon,
            width: Default::default(),
        }
    }

    fn for_host(
        node_id: String,
        host: Option<String>,
        label: String,
        icon: Option<(ChatIcon, bool)>,
    ) -> Self {
        Self {
            node_id,
            host,
            label,
            icon,
            width: Default::default(),
        }
    }

    /// Records the source row's width so the ghost covers the row it lifts.
    fn measure(&self) -> impl IntoElement {
        let width = self.width.clone();
        gpui::canvas(
            move |bounds, _, _| width.set(bounds.size.width),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

impl Render for SidebarNodeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(self.width.get())
            .px(rems(10. / 16.))
            .py(rems(6. / 16.))
            .rounded_sm()
            .border_1()
            .border_color(theme::chrome_selected_border())
            .bg(theme::sidebar_selected())
            .shadow_lg()
            .text_size(theme::text_body())
            .text_color(theme::text())
            .when(self.icon.is_some(), |row| {
                row.flex().items_center().gap(rems(6. / 16.))
            })
            .children(
                self.icon
                    .as_ref()
                    .map(|(icon, live)| elements::sidebar_icon(icon, *live)),
            )
            .child(div().min_w(px(0.)).truncate().child(self.label.clone()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SidebarMenuAction {
    Header,
    NewChat(ProjectScope),
    TogglePin {
        node_id: String,
        pinned: bool,
    },
    Rename(SidebarRenameTarget),
    EditProject {
        project_id: String,
        name: String,
        cwd: Option<String>,
    },
    ForkChat(String),
    ArchiveTab {
        tab_id: String,
        session_ids: Vec<String>,
    },
    CloseTerminalTab {
        tab_id: String,
        session_id: String,
    },
    CloseFilesTab {
        tab_id: String,
    },
    ArchiveMission(String),
    /// Open the Link to chat picker for a mission (#748).
    LinkToChat(String),
    UnlinkMission(String),
    StopMission(String),
    ResumeMission(String),
    DeleteProject(String),
    AllHostsNewTab(all_hosts::AllHostsKey),
    AllHostsSwitchWindow(String),
    AllHostsOpenNewWindow(String),
    AllHostsRoutesSettings(String),
    AllHostsHideHost(String),
    AllHostsSwitchLocalView(crate::app_settings::PresetKind),
    AllHostsToggleRemotePin {
        computer_id: String,
        node: NodeRow,
        pinned: bool,
    },
    AllHostsOpenRemoteRow {
        computer_id: String,
        target: SidebarActivationTarget,
    },
    AllHostsArchiveRemoteTab {
        computer_id: String,
        tab_id: String,
        session_ids: Vec<String>,
    },
}

pub(crate) struct Sidebar {
    shell: WeakEntity<NativeRoot>,
    app_store: Entity<AppStore>,
    front_page: crate::surfaces::front_page::FrontPageClient,
    pub(crate) remote_settings: Option<AppSettings>,
    remote_sidebar_seed_pending: bool,
    remote_layouts: HashMap<String, PaneLayout>,
    remote_sessions: HashMap<String, SessionDisplay>,
    remote_project_paths: HashMap<String, Option<String>>,
    remote_role_names: HashMap<String, String>,
    remote_project_paths_refreshing: bool,
    remote_selection: Option<crate::surfaces::remote_client::RemoteItem>,
    store_revisions: StoreRevisions,
    scroll: ScrollHandle,
    scrollbar: Entity<Scrollbar>,
    context_menu: Option<Entity<ContextMenu>>,
    rename: Option<SidebarRename>,
    project_editor: Option<project_editor::SidebarProjectEditor>,
    live_titles: HashMap<String, String>,
    archiving_sessions: HashSet<String>,
    archiving_missions: HashSet<String>,
    active_project_id: Option<String>,
    project_anchor: Option<Bounds<Pixels>>,
    window_id: u64,
    dragged_id: Option<String>,
    drop_target: Option<DropTarget>,
    drop_marker: Option<String>,
    /// A dragged mission over the middle of a chat's row links to it (#748).
    link_drop: Option<link::LinkDrop>,
    /// An Active view section or empty-PINNED drop target (#1588).
    active_drop: Option<active::ActiveDrop>,
    /// A same-host remote drop target inside All Hosts (#1665).
    remote_all_hosts_drop: Option<all_hosts::RemoteAllHostsDrop>,
    /// True when the owning window displays All Hosts while this remote sidebar
    /// backs the active workspace host (disables Active Roles pin-blocking).
    all_hosts_override: bool,
    /// How the current reorder drop would change the dragged mission's link.
    drop_hint: Option<link::DropHint>,
    link_picker: Option<Entity<link_picker::LinkPicker>>,
    hovered_row: Option<String>,
    hovered_link_toggle: Option<String>,
    hovered_role: Option<String>,
    shortcut_pills: logic::ShortcutPillState,
    shortcut_pill_timer: Option<gpui::Task<()>>,
    shortcut_pills_just_suppressed: bool,
    consumed_link_toggle_mouse_down: Option<String>,
    numbered_shortcut_rows: Vec<NumberedSidebarRow>,
    tab_index_by_node: HashMap<String, u8>,
    /// `(header, disclosure_toggle, add_button)` focus handles per role group.
    role_action_focus: HashMap<String, (gpui::FocusHandle, gpui::FocusHandle, gpui::FocusHandle)>,
    /// One device pixel on this window, for selection rims and group outlines.
    hairline: Pixels,
    _rename_focus_subscription: Option<Subscription>,
    _store_subscription: Subscription,
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::render_counts::count_render("sidebar", cx);
        #[cfg(test)]
        if self.front_page.is_remote() {
            crate::render_counts::count_render("sidebar:remote", cx);
        }
        self.window_id = window.window_handle().window_id().as_u64();
        self.hairline = runner_app::ui::work_card::island_hairline(window);
        self.shortcut_pills_just_suppressed = false;
        self.render_sidebar_contents(window, cx)
    }
}

pub(crate) fn node_project_id<N: SidebarNodeRef, M: SidebarNodeRef>(
    nodes: &[N],
    node: &M,
) -> Option<String> {
    let parent_id = node.sidebar_parent_id()?;
    #[cfg(test)]
    projection_index::metrics::record_linear_helper_scan();
    let parent = nodes.iter().find(|candidate| {
        #[cfg(test)]
        projection_index::metrics::record_lookup_visit();
        candidate.sidebar_node_id() == parent_id
    })?;
    (parent.sidebar_node_type() == NodeType::Project)
        .then(|| parent.sidebar_ref_id().map(str::to_owned))
        .flatten()
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SidebarForkMenuTarget {
    session_id: String,
    disabled: bool,
    reason: Option<&'static str>,
}

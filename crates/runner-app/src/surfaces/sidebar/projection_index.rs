use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::App;
use runner_core::companion::{Overview, SidebarNode, SidebarNodeKind};
use runner_core::protocol::node::{NodeRow as ProtocolNodeRow, NodeType};
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::worktree::WorktreeCheckout;

use super::location::{location_mode_and_home, LocationMode};
use super::{NodeRow, Sidebar};
use crate::app_store::{AppStore, WorktreeQueryKey};
use crate::surfaces::front_page::model::ProjectDisplay;

/// Read-only view of a sidebar node so single-item helpers and tree builders can
/// inspect protocol, display, and companion nodes without cloning slices.
pub(crate) trait SidebarNodeRef {
    fn sidebar_node_id(&self) -> &str;
    fn sidebar_parent_id(&self) -> Option<&str>;
    fn sidebar_node_type(&self) -> NodeType;
    fn sidebar_ref_id(&self) -> Option<&str>;
    fn sidebar_position(&self) -> i64;
    fn sidebar_pinned_position(&self) -> Option<i64>;
}

impl SidebarNodeRef for ProtocolNodeRow {
    fn sidebar_node_id(&self) -> &str {
        &self.id
    }

    fn sidebar_parent_id(&self) -> Option<&str> {
        self.parent_id.as_deref()
    }

    fn sidebar_node_type(&self) -> NodeType {
        self.node_type
    }

    fn sidebar_ref_id(&self) -> Option<&str> {
        self.ref_id.as_deref()
    }

    fn sidebar_position(&self) -> i64 {
        self.position
    }

    fn sidebar_pinned_position(&self) -> Option<i64> {
        self.pinned_position
    }
}

impl SidebarNodeRef for NodeRow {
    fn sidebar_node_id(&self) -> &str {
        &self.id
    }

    fn sidebar_parent_id(&self) -> Option<&str> {
        self.parent_id.as_deref()
    }

    fn sidebar_node_type(&self) -> NodeType {
        self.node_type
    }

    fn sidebar_ref_id(&self) -> Option<&str> {
        self.ref_id.as_deref()
    }

    fn sidebar_position(&self) -> i64 {
        self.position
    }

    fn sidebar_pinned_position(&self) -> Option<i64> {
        self.pinned_position
    }
}

impl SidebarNodeRef for SidebarNode {
    fn sidebar_node_id(&self) -> &str {
        &self.id
    }

    fn sidebar_parent_id(&self) -> Option<&str> {
        self.parent.as_deref()
    }

    fn sidebar_node_type(&self) -> NodeType {
        match self.kind.effective() {
            SidebarNodeKind::Project => NodeType::Project,
            SidebarNodeKind::Mission => NodeType::Mission,
            _ => NodeType::Tab,
        }
    }

    fn sidebar_ref_id(&self) -> Option<&str> {
        (!matches!(self.kind.effective(), SidebarNodeKind::Tab)).then_some(self.id.as_str())
    }

    fn sidebar_position(&self) -> i64 {
        self.position
    }

    fn sidebar_pinned_position(&self) -> Option<i64> {
        self.pinned_position
    }
}

/// Per-host project lookup tables shared across `SidebarProjectionIndex`
/// (Projects/Active/local All Hosts) and remote All Hosts candidate building so
/// remote hosts resolve parent projects without cloning `overview.sidebar`.
pub(super) struct ProjectIndex {
    project_nodes_by_id: HashMap<String, NodeRow>,
    projects_by_id: HashMap<String, ProjectRow>,
}

impl ProjectIndex {
    pub(super) fn from_remote_overview(
        overview: &Overview,
        remote_project_paths: Option<&HashMap<String, Option<String>>>,
    ) -> Self {
        let mut project_nodes_by_id = HashMap::new();
        if let Some(nodes) = &overview.sidebar {
            #[cfg(test)]
            metrics::record_lookup_visits(nodes.len());
            for node in nodes {
                if node.kind.effective() == SidebarNodeKind::Project {
                    project_nodes_by_id
                        .entry(node.id.clone())
                        .or_insert_with(|| NodeRow::from(node.clone()));
                }
            }
        } else {
            #[cfg(test)]
            metrics::record_lookup_visits(overview.projects.len());
            for (position, project) in overview.projects.iter().enumerate() {
                project_nodes_by_id
                    .entry(project.id.clone())
                    .or_insert_with(|| {
                        NodeRow::from(SidebarNode {
                            kind: SidebarNodeKind::Project,
                            id: project.id.clone(),
                            parent: None,
                            position: position as i64,
                            pinned_position: None,
                        })
                    });
            }
        }
        let mut projects_by_id = HashMap::with_capacity(overview.projects.len());
        #[cfg(test)]
        metrics::record_lookup_visits(overview.projects.len());
        for project in &overview.projects {
            let cwd = remote_project_paths
                .and_then(|paths| paths.get(&project.id))
                .cloned()
                .flatten();
            projects_by_id
                .entry(project.id.clone())
                .or_insert_with(|| ProjectRow {
                    id: project.id.clone(),
                    name: project.name.clone(),
                    cwd,
                    position: 0,
                    created_at: String::new(),
                });
        }
        Self {
            project_nodes_by_id,
            projects_by_id,
        }
    }

    pub(super) fn from_local_store(store: &AppStore) -> Self {
        let mut project_nodes_by_id = HashMap::with_capacity(store.projects.len());
        #[cfg(test)]
        metrics::record_lookup_visits(store.nodes.len());
        for node in &store.nodes {
            if node.node_type == NodeType::Project {
                project_nodes_by_id
                    .entry(node.id.clone())
                    .or_insert_with(|| NodeRow::from(node.clone()));
            }
        }

        let mut projects_by_id = HashMap::with_capacity(store.projects.len());
        #[cfg(test)]
        metrics::record_lookup_visits(store.projects.len());
        for project in &store.projects {
            projects_by_id
                .entry(project.id.clone())
                .or_insert_with(|| project.clone());
        }

        Self {
            project_nodes_by_id,
            projects_by_id,
        }
    }

    pub(super) fn empty() -> Self {
        Self {
            project_nodes_by_id: HashMap::new(),
            projects_by_id: HashMap::new(),
        }
    }

    pub(super) fn parent_project_id(&self, parent_id: Option<&str>) -> Option<&str> {
        let parent_id = parent_id?;
        #[cfg(test)]
        metrics::record_lookup_visit();
        self.project_nodes_by_id
            .get(parent_id)
            .and_then(|parent| parent.ref_id.as_deref())
    }

    pub(super) fn project_node(&self, node_id: &str) -> Option<&NodeRow> {
        #[cfg(test)]
        metrics::record_lookup_visit();
        self.project_nodes_by_id.get(node_id)
    }

    pub(super) fn is_project_node(&self, node_id: &str) -> bool {
        #[cfg(test)]
        metrics::record_lookup_visit();
        self.project_nodes_by_id.contains_key(node_id)
    }

    pub(super) fn project_row(&self, project_id: &str) -> Option<&ProjectRow> {
        #[cfg(test)]
        metrics::record_lookup_visit();
        self.projects_by_id.get(project_id)
    }

    pub(super) fn project_display(&self, project_id: &str) -> Option<ProjectDisplay> {
        #[cfg(test)]
        metrics::record_lookup_visit();
        self.projects_by_id
            .get(project_id)
            .map(|row| ProjectDisplay {
                id: row.id.clone(),
                name: row.name.clone(),
                cwd: row.cwd.clone(),
            })
    }

    pub(super) fn has_project(&self, project_id: &str) -> bool {
        #[cfg(test)]
        metrics::record_lookup_visit();
        self.projects_by_id.contains_key(project_id)
    }

    pub(super) fn parent_project_name(&self, parent_id: Option<&str>) -> Option<&str> {
        let project_id = self.parent_project_id(parent_id)?;
        self.project_row(project_id)
            .map(|project| project.name.as_str())
    }
}

/// Visits every non-project leaf node in a remote host overview without cloning
/// `overview.sidebar`, preserving the synthesized older-peer order when
/// `overview.sidebar` is absent.
pub(super) fn for_each_remote_leaf_node(overview: &Overview, mut f: impl FnMut(NodeRow)) {
    if let Some(nodes) = &overview.sidebar {
        for node in nodes {
            if node.kind.effective() != SidebarNodeKind::Project {
                f(NodeRow::from(node.clone()));
            }
        }
    } else {
        for (position, tab) in overview.tabs.iter().enumerate() {
            f(NodeRow::from(SidebarNode {
                kind: SidebarNodeKind::Tab,
                id: tab.id.clone(),
                parent: tab.project.clone(),
                position: position as i64,
                pinned_position: tab.pinned.then_some(position as i64),
            }));
        }
        for (position, mission) in overview.missions.iter().enumerate() {
            let position = (overview.tabs.len() + position) as i64;
            f(NodeRow::from(SidebarNode {
                kind: SidebarNodeKind::Mission,
                id: mission.id.clone(),
                parent: mission.project.clone(),
                position,
                pinned_position: mission.pinned.then_some(position),
            }));
        }
    }
}

/// Projection-scoped lookup index built once per sidebar render, preview, or
/// shortcut refresh pass so per-row location, tooltip, shortcut, and workspace
/// project lookups stay average `O(1)` without repeating collection copies.
pub(super) struct SidebarProjectionIndex {
    projects: ProjectIndex,
    local_role_labels: HashMap<String, String>,
    location_mode: LocationMode,
    home_dir: Option<String>,
    is_remote: bool,
    local_checkout_fallback: OnceCell<HashMap<PathBuf, WorktreeQueryKey>>,
}

impl SidebarProjectionIndex {
    pub(super) fn build(sidebar: &Sidebar, cx: &App) -> Self {
        #[cfg(test)]
        metrics::record_index_build();

        let store = sidebar.app_store.read(cx);
        let remote = sidebar.remote_computer_id();
        let clients = remote.map(|_| store.remote_clients.read(cx));
        let (location_mode, home) = location_mode_and_home(remote, clients, store);
        let home_dir = home.map(str::to_owned);

        if let Some(computer) = remote {
            let projects = clients
                .and_then(|clients| clients.overviews.get(computer))
                .map(|overview| {
                    ProjectIndex::from_remote_overview(
                        overview,
                        Some(&sidebar.remote_project_paths),
                    )
                })
                .unwrap_or_else(ProjectIndex::empty);
            return Self {
                projects,
                local_role_labels: HashMap::new(),
                location_mode,
                home_dir: None,
                is_remote: true,
                local_checkout_fallback: OnceCell::new(),
            };
        }

        let projects = ProjectIndex::from_local_store(store);

        let mut local_role_labels = HashMap::with_capacity(store.roles.len());
        #[cfg(test)]
        metrics::record_lookup_visits(store.roles.len());
        for role in &store.roles {
            let trimmed = role.display_name.trim();
            if !trimmed.is_empty() {
                local_role_labels
                    .entry(role.id.clone())
                    .or_insert_with(|| trimmed.to_owned());
            }
        }

        Self {
            projects,
            local_role_labels,
            location_mode,
            home_dir,
            is_remote: false,
            local_checkout_fallback: OnceCell::new(),
        }
    }

    pub(super) fn node_project_id(&self, node: &NodeRow) -> Option<&str> {
        self.projects.parent_project_id(node.parent_id.as_deref())
    }

    pub(super) fn project_node(&self, node_id: &str) -> Option<&NodeRow> {
        self.projects.project_node(node_id)
    }

    pub(super) fn is_project_node(&self, node_id: &str) -> bool {
        self.projects.is_project_node(node_id)
    }

    pub(super) fn project_row(&self, project_id: &str) -> Option<&ProjectRow> {
        self.projects.project_row(project_id)
    }

    pub(super) fn project_display(&self, project_id: &str) -> Option<ProjectDisplay> {
        self.projects.project_display(project_id)
    }

    pub(super) fn has_project(&self, project_id: &str) -> bool {
        self.projects.has_project(project_id)
    }

    pub(super) fn parent_project_name(&self, parent_id: Option<&str>) -> Option<&str> {
        self.projects.parent_project_name(parent_id)
    }

    pub(super) fn local_role_label(&self, role_id: &str) -> Option<&str> {
        debug_assert!(!self.is_remote);
        #[cfg(test)]
        metrics::record_lookup_visit();
        self.local_role_labels.get(role_id).map(String::as_str)
    }

    pub(super) fn location_mode(&self) -> LocationMode {
        self.location_mode
    }

    pub(super) fn home_dir(&self) -> Option<&str> {
        self.home_dir.as_deref()
    }

    /// Resolves local cached worktree checkout state matching
    /// `AppStore::worktree_checkout_for` semantics, indexing fallback paths once
    /// per projection on the first exact-key miss so subsequent misses stay `O(1)`.
    pub(super) fn local_worktree_checkout_for<'a>(
        &self,
        store: &'a AppStore,
        cwd: &str,
        project_id: Option<&str>,
    ) -> Option<&'a WorktreeCheckout> {
        debug_assert!(!self.is_remote);
        let exact = WorktreeQueryKey {
            cwd: cwd.to_owned(),
            project_id: project_id.map(str::to_owned),
        };
        #[cfg(test)]
        metrics::record_lookup_visit();
        if let Some(found) = store.worktree_checkouts.get(&exact) {
            return Some(found);
        }
        if store.worktree_checkouts.is_empty() {
            return None;
        }
        let fallback = self.local_checkout_fallback.get_or_init(|| {
            let mut by_resolved = HashMap::with_capacity(store.worktree_checkouts.len());
            #[cfg(test)]
            metrics::record_lookup_visits(store.worktree_checkouts.len());
            for key in store.worktree_checkouts.keys() {
                let resolved = store.resolve_cached_checkout_path(Path::new(&key.cwd));
                by_resolved
                    .entry(resolved_checkout_lookup_key(&resolved))
                    .or_insert_with(|| key.clone());
            }
            by_resolved
        });
        let target = store.resolve_cached_checkout_path(Path::new(cwd));
        #[cfg(test)]
        metrics::record_lookup_visit();
        let matched_key = fallback.get(&resolved_checkout_lookup_key(&target))?;
        store.worktree_checkouts.get(matched_key)
    }
}

fn resolved_checkout_lookup_key(resolved: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        match resolved.to_str() {
            Some(raw) => PathBuf::from(raw.to_ascii_lowercase()),
            None => resolved.to_path_buf(),
        }
    }
    #[cfg(not(windows))]
    {
        resolved.to_path_buf()
    }
}

impl Sidebar {
    pub(super) fn projection_index(&self, cx: &App) -> SidebarProjectionIndex {
        SidebarProjectionIndex::build(self, cx)
    }
}

#[cfg(test)]
pub(crate) mod metrics {
    use std::cell::Cell;

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub(crate) struct ProjectionMetrics {
        pub(crate) rendered_rows: usize,
        pub(crate) shortcut_rows_walked: usize,
        pub(crate) all_hosts_projection_builds: usize,
        pub(crate) active_projection_builds: usize,
        pub(crate) workspace_projection_builds: usize,
        pub(crate) source_nodes_copies: usize,
        pub(crate) source_projects_copies: usize,
        pub(crate) remote_overview_clones: usize,
        pub(crate) remote_sidebar_nodes_copies: usize,
        pub(crate) linear_helper_scans: usize,
        pub(crate) tab_status_scans: usize,
        pub(crate) index_builds: usize,
        pub(crate) lookup_visits: usize,
    }

    impl ProjectionMetrics {
        /// Counts repeated source-collection copies (`source_nodes`, `source_projects`,
        /// and cloned remote `Overview` snapshots). The single per-pass `SidebarProjectionIndex`
        /// and `SidebarTree` builds are tracked separately via `index_builds` and `lookup_visits`.
        pub(crate) fn source_collection_copies(self) -> usize {
            self.source_nodes_copies + self.source_projects_copies + self.remote_overview_clones
        }
    }

    thread_local! {
        static ENABLED: Cell<bool> = const { Cell::new(false) };
        static CURRENT: Cell<ProjectionMetrics> = const { Cell::new(ProjectionMetrics {
            rendered_rows: 0,
            shortcut_rows_walked: 0,
            all_hosts_projection_builds: 0,
            active_projection_builds: 0,
            workspace_projection_builds: 0,
            source_nodes_copies: 0,
            source_projects_copies: 0,
            remote_overview_clones: 0,
            remote_sidebar_nodes_copies: 0,
            linear_helper_scans: 0,
            tab_status_scans: 0,
            index_builds: 0,
            lookup_visits: 0,
        }) };
    }

    struct ResetGuard {
        prev_enabled: bool,
        prev_metrics: ProjectionMetrics,
    }

    impl Drop for ResetGuard {
        fn drop(&mut self) {
            ENABLED.with(|flag| flag.set(self.prev_enabled));
            CURRENT.with(|cell| cell.set(self.prev_metrics));
        }
    }

    pub(crate) fn measure<R>(f: impl FnOnce() -> R) -> (R, ProjectionMetrics) {
        let prev_enabled = ENABLED.with(|flag| flag.replace(true));
        let prev_metrics = CURRENT.with(|cell| cell.replace(ProjectionMetrics::default()));
        let _guard = ResetGuard {
            prev_enabled,
            prev_metrics,
        };
        let result = f();
        let captured = CURRENT.with(Cell::get);
        (result, captured)
    }

    fn update(f: impl FnOnce(&mut ProjectionMetrics)) {
        ENABLED.with(|flag| {
            if flag.get() {
                CURRENT.with(|cell| {
                    let mut m = cell.get();
                    f(&mut m);
                    cell.set(m);
                });
            }
        });
    }

    pub(crate) fn record_rendered_row() {
        update(|m| m.rendered_rows += 1);
    }

    pub(crate) fn record_shortcut_row_walked() {
        update(|m| m.shortcut_rows_walked += 1);
    }

    pub(crate) fn record_all_hosts_projection_build() {
        update(|m| m.all_hosts_projection_builds += 1);
    }

    pub(crate) fn record_active_projection_build() {
        update(|m| m.active_projection_builds += 1);
    }

    pub(crate) fn record_workspace_projection_build() {
        update(|m| m.workspace_projection_builds += 1);
    }

    pub(crate) fn record_source_nodes_copy() {
        update(|m| m.source_nodes_copies += 1);
    }

    pub(crate) fn record_source_projects_copy() {
        update(|m| m.source_projects_copies += 1);
    }

    #[allow(dead_code)]
    pub(crate) fn record_remote_overview_clone() {
        update(|m| m.remote_overview_clones += 1);
    }

    pub(crate) fn record_remote_sidebar_nodes_copy() {
        update(|m| m.remote_sidebar_nodes_copies += 1);
    }

    pub(crate) fn record_linear_helper_scan() {
        update(|m| m.linear_helper_scans += 1);
    }

    pub(crate) fn record_tab_status_scan() {
        update(|m| m.tab_status_scans += 1);
    }

    pub(crate) fn record_index_build() {
        update(|m| m.index_builds += 1);
    }

    pub(crate) fn record_lookup_visit() {
        update(|m| m.lookup_visits += 1);
    }

    pub(crate) fn record_lookup_visits(count: usize) {
        update(|m| m.lookup_visits += count);
    }
}

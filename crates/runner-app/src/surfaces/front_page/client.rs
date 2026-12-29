use std::collections::HashSet;
use std::sync::{Arc, RwLock};

use runner_core::companion::{
    ActionKind, ActionRequest, ActionTarget, Catalog, ClientMessage, FolderPage, OverviewRequest,
};
use runner_core::protocol::{ClientError, ClientResult, DaemonClient};
use serde::de::DeserializeOwned;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FrontPageTarget {
    Local,
    Remote {
        computer: String,
        fingerprint: String,
        generation: u64,
    },
}

impl FrontPageTarget {
    pub(crate) fn computer_id(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Remote { computer, .. } => Some(computer.as_str()),
        }
    }
}

#[derive(Default)]
struct AccessState {
    valid: bool,
    features: Option<HashSet<String>>,
    discovery_failed: bool,
}

pub(crate) struct RemoteAccess {
    pub(crate) target: FrontPageTarget,
    state: RwLock<AccessState>,
}

impl RemoteAccess {
    pub(crate) fn new(target: FrontPageTarget) -> Arc<Self> {
        Arc::new(Self {
            target,
            state: RwLock::new(AccessState {
                valid: true,
                features: None,
                discovery_failed: false,
            }),
        })
    }

    pub(crate) fn invalidate(&self) {
        let mut state = self.state.write().unwrap();
        state.valid = false;
        state.features = None;
        state.discovery_failed = false;
    }

    pub(crate) fn set_features(&self, features: Vec<String>) {
        let mut state = self.state.write().unwrap();
        if state.valid {
            state.features = Some(features.into_iter().collect());
            state.discovery_failed = false;
        }
    }

    pub(crate) fn mark_discovery_failed(&self) {
        let mut state = self.state.write().unwrap();
        if state.valid && state.features.is_none() {
            state.discovery_failed = true;
        }
    }

    pub(crate) fn discovery_failed(&self) -> bool {
        let state = self.state.read().unwrap();
        state.valid && state.features.is_none() && state.discovery_failed
    }

    pub(crate) fn supports(&self, features: &[&str]) -> bool {
        let state = self.state.read().unwrap();
        state.valid
            && state
                .features
                .as_ref()
                .is_some_and(|known| features.iter().all(|feature| known.contains(*feature)))
    }

    /// Whether this host is known not to serve `feature`, unlike `supports`, which also says no
    /// before the features are discovered.
    pub(crate) fn lacks(&self, feature: &str) -> bool {
        let state = self.state.read().unwrap();
        state.valid
            && state
                .features
                .as_ref()
                .is_some_and(|known| !known.contains(feature))
    }

    pub(crate) fn valid(&self) -> bool {
        self.state.read().unwrap().valid
    }

    pub(crate) fn features_discovered(&self) -> bool {
        let state = self.state.read().unwrap();
        state.valid && state.features.is_some()
    }
}

#[derive(Clone)]
pub(crate) struct LocalPlacement {
    new_tab: bool,
    before: Option<runner_core::protocol::node::NodeRow>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    started: u64,
}

impl LocalPlacement {
    pub(crate) fn capture(store: &crate::app_store::AppStore, id: Option<&str>) -> Self {
        Self {
            new_tab: id.is_none(),
            before: id
                .and_then(|id| store.nodes.iter().find(|node| node.id == id))
                .cloned(),
            epoch: store.launch_epoch.clone(),
            started: store
                .launch_epoch
                .load(std::sync::atomic::Ordering::Acquire),
        }
    }

    pub(crate) fn check_connection(&self) -> ClientResult<()> {
        if self.epoch.load(std::sync::atomic::Ordering::Acquire) != self.started {
            return Err(ClientError::msg("Daemon connection changed"));
        }
        Ok(())
    }

    pub(crate) fn check(
        &self,
        current: Option<&runner_core::protocol::node::NodeRow>,
    ) -> ClientResult<()> {
        self.check_connection()?;
        if self.new_tab && current.is_none() {
            return Ok(());
        }
        if let (Some(before), Some(current)) = (&self.before, current) {
            if current.parent_id == before.parent_id
                && current.layout == before.layout
                && current.name == before.name
            {
                return Ok(());
            }
        }
        Err(ClientError::msg(crate::i18n::text(
            "ui.the_target_tab_is_no_longer_active",
        )))
    }
}

#[derive(Clone)]
pub(crate) struct FrontPageClient {
    pub(crate) target: FrontPageTarget,
    daemon: DaemonClient,
    access: Option<Arc<RemoteAccess>>,
}

impl FrontPageClient {
    pub(crate) fn local(daemon: DaemonClient) -> Self {
        Self {
            target: FrontPageTarget::Local,
            daemon,
            access: None,
        }
    }

    pub(crate) fn remote(daemon: DaemonClient, access: Arc<RemoteAccess>) -> Self {
        Self {
            target: access.target.clone(),
            daemon,
            access: Some(access),
        }
    }

    pub(crate) fn is_remote(&self) -> bool {
        self.access.is_some()
    }

    pub(crate) fn local_daemon(&self) -> &DaemonClient {
        &self.daemon
    }

    pub(crate) fn supports(&self, features: &[&str]) -> bool {
        self.access
            .as_ref()
            .is_none_or(|access| access.supports(features))
    }

    pub(crate) fn supports_worktree_picker(&self) -> bool {
        self.supports(&["worktreeCheckout", "worktreeList"])
    }

    pub(crate) fn supports_worktree_create(&self) -> bool {
        self.supports(&[
            "worktreeCheckout",
            "worktreeList",
            "worktreeBranches",
            "worktreeCheck",
            "worktreeStart",
        ])
    }

    pub(crate) fn supports_worktree_archive(&self) -> bool {
        self.supports(&["worktreeArchivePreview", "worktreeRemove"])
    }

    pub(crate) fn supports_worktree_restore(&self) -> bool {
        self.supports(&["worktreeRestore"])
    }

    pub(crate) fn valid(&self) -> bool {
        self.access.as_ref().is_none_or(|access| access.valid())
    }

    pub(crate) fn features_discovered(&self) -> bool {
        self.access
            .as_ref()
            .is_none_or(|access| access.features_discovered())
    }

    pub(crate) fn discovery_failed(&self) -> bool {
        self.access
            .as_ref()
            .is_some_and(|access| access.discovery_failed())
    }

    pub(crate) fn discover(&self) -> ClientResult<()> {
        let FrontPageTarget::Remote { computer, .. } = &self.target else {
            return Ok(());
        };
        if !self.valid() {
            return Err(ClientError::msg("The selected computer changed."));
        }
        let result = self.daemon.remote_request(
            computer.clone(),
            ClientMessage::Overview(OverviewRequest { id: 0 }),
        )?;
        // Only the followed overview owns state; this reply may predate a push.
        self.access.as_ref().unwrap().set_features(result.features);
        Ok(())
    }

    fn action<T: DeserializeOwned>(
        &self,
        feature: &str,
        request: ActionRequest,
    ) -> ClientResult<T> {
        let FrontPageTarget::Remote { computer, .. } = &self.target else {
            return Err(ClientError::msg("This operation requires a remote target."));
        };
        if !self.supports(&[feature]) {
            return Err(ClientError::msg(
                "This action is unavailable on the selected computer.",
            ));
        }
        let result = self
            .daemon
            .remote_request(computer.clone(), ClientMessage::Action(Box::new(request)))?;
        if !self.valid() {
            return Err(ClientError::msg("The selected computer changed."));
        }
        serde_json::from_value(result.result)
            .map_err(|_| ClientError::msg("The computer returned an invalid action result."))
    }

    pub(crate) fn usage(&self, popover: bool) -> ClientResult<runner_core::companion::Usage> {
        self.action("usage", ActionRequest::Usage { id: 0, popover })
    }

    pub(crate) fn start_runtime_task(
        &self,
        runtime: runner_core::protocol::Runtime,
    ) -> ClientResult<runner_core::protocol::RuntimeUpdateTask> {
        if !self.is_remote() {
            return self.daemon.runtime_task_start(runtime);
        }
        self.action(
            "runtimeTaskStart",
            ActionRequest::RuntimeTaskStart {
                id: 0,
                runtime: runtime.key().into(),
            },
        )
    }

    pub(crate) fn runtime_task(
        &self,
        runtime: runner_core::protocol::Runtime,
    ) -> ClientResult<Option<runner_core::protocol::RuntimeUpdateTask>> {
        if !self.is_remote() {
            return self
                .daemon
                .runtime_task_list()
                .map(|tasks| tasks.into_iter().find(|task| task.runtime == runtime));
        }
        self.action(
            "runtimeTask",
            ActionRequest::RuntimeTask {
                id: 0,
                runtime: runtime.key().into(),
            },
        )
    }

    pub(crate) fn task_terminal(
        &self,
        id: &str,
    ) -> Option<(
        String,
        DaemonClient,
        crate::surfaces::remote_client::transport::AttachmentLifetime,
    )> {
        let FrontPageTarget::Remote { computer, .. } = &self.target else {
            return None;
        };
        let config = runner_core::remote::RemoteTerminal {
            computer: computer.clone(),
            session: id.into(),
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        };
        let address = config.address();
        let (client, lifetime) = crate::surfaces::remote_client::transport::RemoteTransport::client(
            self.daemon.clone(),
            config,
            "Agent update".into(),
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        );
        Some((address, client, lifetime))
    }

    pub(crate) fn catalog(&self) -> ClientResult<Catalog> {
        self.action("catalog", ActionRequest::Catalog { id: 0 })
    }

    pub(crate) fn role_working_dir(&self, role: String) -> ClientResult<Option<String>> {
        let record: runner_core::companion::RoleRecord =
            self.action("role", ActionRequest::Role { id: 0, role })?;
        Ok(record.working_dir)
    }

    pub(crate) fn mark_viewed(&self, session: String) -> ClientResult<()> {
        if !self.is_remote() {
            return self.daemon.mark_direct_sessions_viewed(&[session]);
        }
        self.action("markViewed", ActionRequest::MarkViewed { id: 0, session })
    }

    pub(crate) fn folders(&self, path: Option<String>) -> ClientResult<FolderPage> {
        self.action("folders", ActionRequest::Folders { id: 0, path })
    }

    pub(crate) fn worktree_checkout(
        &self,
        cwd: String,
        project: Option<String>,
    ) -> ClientResult<runner_core::companion::WorktreeCheckoutResult> {
        self.action(
            "worktreeCheckout",
            ActionRequest::WorktreeCheckout {
                id: 0,
                cwd,
                project,
            },
        )
    }

    pub(crate) fn worktree_list(
        &self,
        cwd: String,
    ) -> ClientResult<runner_core::companion::WorktreeListResult> {
        self.action("worktreeList", ActionRequest::WorktreeList { id: 0, cwd })
    }

    pub(crate) fn worktree_branches(
        &self,
        cwd: String,
    ) -> ClientResult<runner_core::companion::WorktreeBranchesResult> {
        self.action(
            "worktreeBranches",
            ActionRequest::WorktreeBranches { id: 0, cwd },
        )
    }

    pub(crate) fn worktree_check(
        &self,
        cwd: String,
        branch: String,
        base: Option<String>,
    ) -> ClientResult<runner_core::companion::WorktreeCheckResult> {
        self.action(
            "worktreeCheck",
            ActionRequest::WorktreeCheck {
                id: 0,
                cwd,
                branch,
                base,
            },
        )
    }

    pub(crate) fn worktree_archive_preview(
        &self,
        sessions: Vec<runner_core::companion::WorktreeArchiveSessionTarget>,
        missions: Vec<String>,
    ) -> ClientResult<runner_core::companion::WorktreeArchivePreviewResult> {
        self.action(
            "worktreeArchivePreview",
            ActionRequest::WorktreeArchivePreview {
                id: 0,
                sessions,
                missions,
            },
        )
    }

    pub(crate) fn worktree_remove(
        &self,
        main_checkout: String,
        path: String,
        branch: Option<String>,
        commit: Option<String>,
    ) -> ClientResult<runner_core::companion::WorktreeRemoveResult> {
        if !self.supports_worktree_archive() {
            return Err(ClientError::msg(crate::i18n::text(
                "launcher.worktree_host_unsupported",
            )));
        }
        self.action(
            "worktreeRemove",
            ActionRequest::WorktreeRemove {
                id: 0,
                main_checkout,
                path,
                branch,
                commit,
            },
        )
    }

    pub(crate) fn start_chat(&self, input: ChatStart) -> ClientResult<String> {
        let ChatStart {
            role,
            runtime,
            model,
            effort,
            speed,
            project,
            cwd,
            worktree,
            size,
            initial_prompt,
        } = input;
        if !self.is_remote() {
            let scope = runner_core::protocol::project::ProjectScope::or_root(project.clone());
            let speed = speed.map(|s| {
                if s == "fast" {
                    runner_core::protocol::model::CodexSpeed::Fast
                } else {
                    runner_core::protocol::model::CodexSpeed::Standard
                }
            });
            if initial_prompt.is_some() || worktree.is_some() {
                let output = self.daemon.session_start_chat(
                    runner_core::protocol::StartDirectSessionArgs {
                        role_id: role,
                        runtime: runtime
                            .as_deref()
                            .and_then(runner_core::protocol::model::Runtime::parse),
                        model,
                        effort,
                        speed,
                        project_id: project,
                        cwd,
                        worktree,
                        scope: Some(scope),
                        cols: Some(size.0),
                        rows: Some(size.1),
                        initial_prompt,
                        execution_target: None,
                    },
                )?;
                return Ok(output.session.id);
            }
            return if let Some(role) = role {
                self.daemon
                    .session_start_direct_with_speed(
                        role,
                        runtime,
                        model,
                        effort,
                        speed,
                        scope,
                        cwd,
                        Some(size.0),
                        Some(size.1),
                    )
                    .map(|s| s.id)
            } else {
                self.daemon
                    .session_start_runtime_with_speed(
                        runtime.as_deref().unwrap_or_default(),
                        scope,
                        cwd,
                        Some(size.0),
                        Some(size.1),
                        model,
                        effort,
                        speed,
                    )
                    .map(|s| s.session.id)
            };
        }
        self.start_chat_remote(ChatStart {
            role,
            runtime,
            model,
            effort,
            speed,
            project,
            cwd,
            worktree,
            size,
            initial_prompt: None,
        })
    }

    fn start_chat_remote(&self, input: ChatStart) -> ClientResult<String> {
        let ChatStart {
            role,
            runtime,
            model,
            effort,
            speed,
            project,
            cwd,
            worktree,
            size,
            initial_prompt: _,
        } = input;
        if worktree.is_some() && !self.supports(&["startChat", "worktreeStart"]) {
            return Err(ClientError::msg(crate::i18n::text(
                "launcher.worktree_host_unsupported",
            )));
        }
        self.action::<SessionResult>(
            "startChat",
            ActionRequest::StartChat {
                id: 0,
                role,
                runtime,
                model,
                effort,
                speed,
                project,
                cwd,
                worktree,
                initial_prompt: None,
                create_tab: false,
                cols: size.0,
                rows: size.1,
            },
        )
        .map(|s| s.session)
    }

    pub(crate) fn launch_chat(&self, launch: &mut ChatLaunch) -> ClientResult<ChatLaunched> {
        self.launch_chat_checked(launch, None)
    }

    pub(crate) fn launch_chat_checked(
        &self,
        launch: &mut ChatLaunch,
        expected: Option<&LocalPlacement>,
    ) -> ClientResult<ChatLaunched> {
        if let Some(expected) = expected {
            expected.check_connection()?;
        }
        let session = if let Some(session) = &launch.started {
            session.clone()
        } else {
            let session = self.start_chat(launch.input.clone())?;
            launch.started = Some(session.clone());
            session
        };
        let layout = if let Some((layout, pane)) = &launch.placement {
            let mut layout = layout.clone();
            layout
                .assign_session(pane, &session)
                .map_err(|error| ClientError::msg(error.to_string()))?;
            if self.is_remote() {
                self.layout(&layout, layout.parent_id.clone())?;
            } else {
                self.place_launch(&layout, launch.input.project.clone(), expected)?;
            }
            Some(layout)
        } else {
            None
        };
        Ok(ChatLaunched { session, layout })
    }

    #[cfg(test)]
    pub(crate) fn launcher_layout(
        &self,
        layout: &runner_app::pane_layout::PaneLayout,
        project: Option<String>,
    ) -> ClientResult<()> {
        if self.is_remote() {
            return self.layout(layout, project);
        }
        self.place_launch(layout, project, None)
    }

    pub(crate) fn place_launch(
        &self,
        layout: &runner_app::pane_layout::PaneLayout,
        project: Option<String>,
        expected: Option<&LocalPlacement>,
    ) -> ClientResult<()> {
        let nodes = self.daemon.node_list()?;
        self.place_launch_in(layout, project, expected, &nodes)
            .map(drop)
    }

    pub(crate) fn place_launch_in(
        &self,
        layout: &runner_app::pane_layout::PaneLayout,
        project: Option<String>,
        expected: Option<&LocalPlacement>,
        nodes: &[runner_core::protocol::node::NodeRow],
    ) -> ClientResult<runner_core::protocol::node::NodeRow> {
        let existing = nodes.iter().find(|node| node.id == layout.id);
        if let Some(expected) = expected {
            expected.check(existing)?;
        }
        let existing_project =
            existing.and_then(|node| crate::surfaces::sidebar::node_project_id(nodes, node));
        let parent = if existing.is_some() && existing_project == project {
            existing.and_then(|node| node.parent_id.clone())
        } else {
            project
                .as_ref()
                .map(|project| {
                    nodes
                        .iter()
                        .find(|node| {
                            node.node_type == runner_core::protocol::node::NodeType::Project
                                && node.ref_id.as_ref() == Some(project)
                        })
                        .map(|node| node.id.clone())
                        .ok_or_else(|| {
                            ClientError::msg("The selected project is no longer available.")
                        })
                })
                .transpose()?
        };
        if let Some(existing) = existing.filter(|existing| existing.parent_id != parent) {
            let mut order = nodes
                .iter()
                .filter(|node| node.parent_id == parent && node.id != existing.id)
                .collect::<Vec<_>>();
            order.sort_by_key(|node| node.position);
            let mut order = order
                .into_iter()
                .map(|node| node.id.clone())
                .collect::<Vec<_>>();
            order.push(existing.id.clone());
            self.daemon
                .node_move(existing.id.clone(), parent.clone(), order)?;
        }
        if let Some(expected) = expected {
            expected.check_connection()?;
        }
        let mut draft = layout.clone();
        draft.parent_id = parent;
        self.save_local_layout(&draft)
    }

    pub(crate) fn save_local_layout(
        &self,
        layout: &runner_app::pane_layout::PaneLayout,
    ) -> ClientResult<runner_core::protocol::node::NodeRow> {
        let input = layout
            .upsert_input()
            .map_err(|e| ClientError::msg(e.to_string()))?;
        self.daemon.node_tab_upsert(input)
    }

    pub(crate) fn start_shell(
        &self,
        project: Option<String>,
        cwd: Option<String>,
        worktree: Option<runner_core::protocol::worktree::WorktreeSpec>,
        size: (u16, u16),
    ) -> ClientResult<String> {
        if !self.is_remote() {
            return self
                .daemon
                .session_start_shell_in(
                    runner_core::protocol::project::ProjectScope::or_root(project),
                    cwd,
                    Some(size.0),
                    Some(size.1),
                    worktree,
                )
                .map(|s| s.id);
        }
        if worktree.is_some() && !self.supports(&["startShell", "worktreeStart"]) {
            return Err(ClientError::msg(crate::i18n::text(
                "launcher.worktree_host_unsupported",
            )));
        }
        self.action::<SessionResult>(
            "startShell",
            ActionRequest::StartShell {
                id: 0,
                project,
                cwd,
                worktree,
                create_tab: false,
                cols: size.0,
                rows: size.1,
            },
        )
        .map(|s| s.session)
    }

    pub(crate) fn start_role_chat(
        &self,
        role: String,
        cwd: Option<String>,
        size: (u16, u16),
    ) -> ClientResult<String> {
        if !self.is_remote() {
            return self
                .daemon
                .session_start_direct(
                    role,
                    None,
                    None,
                    None,
                    runner_core::protocol::project::ProjectScope::Root,
                    cwd,
                    Some(size.0),
                    Some(size.1),
                )
                .map(|session| session.id);
        }
        self.start_chat(ChatStart {
            role: Some(role),
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            project: None,
            cwd,
            worktree: None,
            size,
            initial_prompt: None,
        })
    }

    pub(crate) fn layout(
        &self,
        layout: &runner_app::pane_layout::PaneLayout,
        project: Option<String>,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return self.save_local_layout(layout).map(drop);
        }
        self.action::<serde_json::Value>(
            "layout",
            ActionRequest::Layout {
                id: 0,
                target: ActionTarget {
                    kind: ActionKind::Tab,
                    id: layout.id.clone(),
                },
                project,
                name: layout.name.clone().unwrap_or_default(),
                panes: super::model::action_pane(&layout.root),
                shells: layout.drawer_shells().to_vec(),
            },
        )
        .map(drop)
    }

    pub(crate) fn stop(&self, session: &str) -> ClientResult<()> {
        if !self.is_remote() {
            return self.daemon.session_kill(session);
        }
        self.action(
            "stop",
            ActionRequest::Stop {
                id: 0,
                session: session.into(),
            },
        )
    }

    pub(crate) fn resume(&self, session: &str, size: (u16, u16)) -> ClientResult<String> {
        self.resume_session(session, size, false)
    }

    pub(crate) fn resume_session(
        &self,
        session: &str,
        size: (u16, u16),
        launch_claim: bool,
    ) -> ClientResult<String> {
        self.resume_session_with_options(session, size, launch_claim, false)
    }

    pub(crate) fn resume_session_with_options(
        &self,
        session: &str,
        size: (u16, u16),
        launch_claim: bool,
        restore_in_main: bool,
    ) -> ClientResult<String> {
        if !self.is_remote() {
            return if launch_claim {
                self.daemon
                    .session_resume_on_launch(session, Some(size.0), Some(size.1))
            } else {
                self.daemon
                    .session_resume(session, Some(size.0), Some(size.1), restore_in_main)
            }
            .map(|session| session.id);
        }
        if restore_in_main && !self.supports(&["resume", "worktreeRestore"]) {
            return Err(ClientError::msg(crate::i18n::text(
                "launcher.worktree_host_unsupported",
            )));
        }
        self.action::<SessionResult>(
            "resume",
            ActionRequest::Resume {
                id: 0,
                session: session.into(),
                cols: size.0,
                rows: size.1,
                restore_in_main,
            },
        )
        .map(|s| s.session)
    }

    pub(crate) fn restart(&self, session: &str, size: (u16, u16)) -> ClientResult<String> {
        if !self.is_remote() {
            return self
                .daemon
                .session_restart(session, Some(size.0), Some(size.1))
                .map(|s| s.id);
        }
        self.action::<SessionResult>(
            "restart",
            ActionRequest::Restart {
                id: 0,
                session: session.into(),
                cols: size.0,
                rows: size.1,
            },
        )
        .map(|s| s.session)
    }

    pub(crate) fn fork(
        &self,
        session: &str,
        title: Option<String>,
        size: (u16, u16),
    ) -> ClientResult<String> {
        if !self.is_remote() {
            return self
                .daemon
                .session_fork(session, title, Some(size.0), Some(size.1))
                .map(|s| s.id);
        }
        self.action::<SessionResult>(
            "fork",
            ActionRequest::Fork {
                id: 0,
                session: session.into(),
                title,
                create_tab: false,
                cols: size.0,
                rows: size.1,
            },
        )
        .map(|s| s.session)
    }

    pub(crate) fn close(&self, session: &str) -> ClientResult<()> {
        if !self.is_remote() {
            return self.daemon.session_close(session);
        }
        self.action(
            "close",
            ActionRequest::Close {
                id: 0,
                session: session.into(),
            },
        )
    }

    pub(crate) fn rename(&self, target: ActionTarget, name: String) -> ClientResult<()> {
        self.rename_title(target, Some(name))
    }

    pub(crate) fn rename_title(
        &self,
        target: ActionTarget,
        name: Option<String>,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return match target.kind {
                ActionKind::Session => self.daemon.session_rename(&target.id, name),
                ActionKind::Tab => self
                    .daemon
                    .node_rename(target.id, name.unwrap_or_default())
                    .map(drop),
                ActionKind::Mission => self
                    .daemon
                    .mission_rename_impl(target.id, name.unwrap_or_default())
                    .map(drop),
                ActionKind::Project => self
                    .daemon
                    .project_rename(target.id, name.unwrap_or_default())
                    .map(drop),
            };
        }
        self.action(
            "rename",
            ActionRequest::Rename {
                id: 0,
                target,
                name: name.unwrap_or_default(),
            },
        )
    }

    pub(crate) fn pin(
        &self,
        node: &super::model::SidebarNodeDisplay,
        pinned: bool,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return self
                .daemon
                .node_set_pinned(node.id.clone(), pinned)
                .map(drop);
        }
        self.action(
            "pin",
            ActionRequest::Pin {
                id: 0,
                target: node.target(),
                pinned,
            },
        )
    }

    pub(crate) fn move_item(
        &self,
        node: &super::model::SidebarNodeDisplay,
        project: Option<&super::model::SidebarNodeDisplay>,
        order: &[super::model::SidebarNodeDisplay],
    ) -> ClientResult<Option<Vec<runner_core::protocol::node::NodeRow>>> {
        if !self.is_remote() {
            return self
                .daemon
                .node_move(
                    node.id.clone(),
                    project.map(|project| project.id.clone()),
                    order.iter().map(|node| node.id.clone()).collect(),
                )
                .map(Some);
        }
        self.action::<()>(
            "move",
            ActionRequest::Move {
                id: 0,
                target: node.target(),
                project: project.map(|project| project.target().id),
                order: order.iter().map(|node| node.target()).collect(),
            },
        )
        .map(|()| None)
    }

    pub(crate) fn reorder_pinned(
        &self,
        order: &[super::model::SidebarNodeDisplay],
    ) -> ClientResult<Option<Vec<runner_core::protocol::node::NodeRow>>> {
        if !self.is_remote() {
            return self
                .daemon
                .node_reorder_pinned(order.iter().map(|node| node.id.clone()).collect())
                .map(Some);
        }
        self.action::<()>(
            "reorderPinned",
            ActionRequest::ReorderPinned {
                id: 0,
                order: order.iter().map(|node| node.target()).collect(),
            },
        )
        .map(|()| None)
    }

    pub(crate) fn create_project(
        &self,
        name: String,
        path: Option<String>,
    ) -> ClientResult<String> {
        if !self.is_remote() {
            return self
                .daemon
                .project_create(name, path)
                .map(|project| project.id);
        }
        #[derive(serde::Deserialize)]
        struct Created {
            project: String,
        }
        self.action::<Created>(
            "createProject",
            ActionRequest::CreateProject { id: 0, name, path },
        )
        .map(|result| result.project)
    }

    pub(crate) fn update_project(
        &self,
        project: String,
        name: Option<String>,
        cwd: runner_core::protocol::project::ProjectCwdUpdate,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return self
                .daemon
                .project_update_checked(project, name, cwd)
                .map(drop);
        }
        let path = match cwd.normalize() {
            runner_core::protocol::project::ProjectCwdUpdate::Keep => None,
            runner_core::protocol::project::ProjectCwdUpdate::Clear => Some(None),
            runner_core::protocol::project::ProjectCwdUpdate::Set(path) => Some(Some(path)),
        };
        self.action::<serde_json::Value>(
            "updateProject",
            ActionRequest::UpdateProject {
                id: 0,
                project,
                name,
                path,
            },
        )
        .map(drop)
    }

    pub(crate) fn delete_project(
        &self,
        project: String,
        force: bool,
        keep_members: bool,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return if keep_members {
                self.daemon.project_delete_keep_members(project).map(drop)
            } else if force {
                self.daemon.project_delete(project, None).map(drop)
            } else {
                self.daemon
                    .project_delete_checked(project, false, None)
                    .map(drop)
            };
        }
        self.action::<serde_json::Value>(
            "deleteProject",
            ActionRequest::DeleteProject {
                id: 0,
                project,
                force,
                keep_members,
            },
        )
        .map(drop)
    }

    pub(crate) fn stop_mission(&self, mission: String) -> ClientResult<()> {
        self.stop_mission_state(mission).map(drop)
    }

    pub(crate) fn stop_mission_state(&self, mission: String) -> ClientResult<MissionStop> {
        if !self.is_remote() {
            let state = self.daemon.mission_stop_impl(mission.clone())?;
            let sessions = self.daemon.session_list(&mission)?;
            return Ok(MissionStop {
                mission: Some(state),
                sessions,
            });
        }
        self.action::<()>("stopMission", ActionRequest::StopMission { id: 0, mission })
            .map(|()| MissionStop {
                mission: None,
                sessions: Vec::new(),
            })
    }

    pub(crate) fn rename_mission_state(
        &self,
        mission: String,
        title: String,
    ) -> ClientResult<Option<runner_core::protocol::model::Mission>> {
        if !self.is_remote() {
            return self.daemon.mission_rename_impl(mission, title).map(Some);
        }
        self.rename(
            ActionTarget {
                kind: ActionKind::Mission,
                id: mission,
            },
            title,
        )
        .map(|()| None)
    }

    /// Link a mission to a direct agent chat, or move its link (#748). The
    /// chat hears about it: the app is not the chat's own agent.
    pub(crate) fn link_mission(
        &self,
        mission: String,
        session: String,
    ) -> ClientResult<Option<runner_core::protocol::model::Mission>> {
        if !self.is_remote() {
            return self
                .daemon
                .mission_link(runner_core::protocol::MissionLinkInput {
                    mission_id: mission,
                    session_id: session,
                    no_report: false,
                    caller_session_id: None,
                })
                .map(Some);
        }
        self.action::<()>(
            "linkMission",
            ActionRequest::LinkMission {
                id: 0,
                mission,
                session,
            },
        )
        .map(|()| None)
    }

    pub(crate) fn unlink_mission(
        &self,
        mission: String,
    ) -> ClientResult<Option<runner_core::protocol::model::Mission>> {
        if !self.is_remote() {
            return self.daemon.mission_unlink(&mission).map(Some);
        }
        self.action::<()>(
            "unlinkMission",
            ActionRequest::UnlinkMission { id: 0, mission },
        )
        .map(|()| None)
    }

    pub(crate) fn mission_add_role(
        &self,
        input: runner_core::protocol::mission::MissionAddRoleInput,
        size: Option<(u16, u16)>,
    ) -> ClientResult<runner_core::protocol::mission::MissionRoleChange> {
        if !self.is_remote() {
            return self.daemon.mission_add_role(input);
        }
        if !self.supports(&["catalog", "addMissionRole"]) {
            return Err(ClientError::msg(
                "This action is unavailable on the selected computer.",
            ));
        }
        #[derive(serde::Deserialize)]
        struct RoleChangeResult {
            mission: String,
            handle: String,
            session: String,
        }
        let (cols, rows) = size.unwrap_or((80, 24));
        self.action::<RoleChangeResult>(
            "addMissionRole",
            ActionRequest::AddMissionRole {
                id: 0,
                mission: input.mission_id,
                role: input.role_id,
                handle: input.handle,
                runtime: input.runtime.map(|runtime| runtime.key().into()),
                model: input.model,
                effort: input.effort,
                speed: input.speed.map(|speed| {
                    match speed {
                        runner_core::protocol::model::CodexSpeed::Standard => "standard",
                        runner_core::protocol::model::CodexSpeed::Fast => "fast",
                    }
                    .into()
                }),
                task: input.task,
                cols,
                rows,
            },
        )
        .map(|result| runner_core::protocol::mission::MissionRoleChange {
            mission_id: result.mission,
            handle: result.handle,
            session_id: result.session,
        })
    }

    pub(crate) fn mission_remove_role(
        &self,
        mission_id: &str,
        handle: &str,
    ) -> ClientResult<runner_core::protocol::mission::MissionRoleChange> {
        if !self.is_remote() {
            return self.daemon.mission_remove_role(mission_id, handle);
        }
        #[derive(serde::Deserialize)]
        struct RoleChangeResult {
            mission: String,
            handle: String,
            session: String,
        }
        self.action::<RoleChangeResult>(
            "removeMissionRole",
            ActionRequest::RemoveMissionRole {
                id: 0,
                mission: mission_id.into(),
                handle: handle.into(),
            },
        )
        .map(|result| runner_core::protocol::mission::MissionRoleChange {
            mission_id: result.mission,
            handle: result.handle,
            session_id: result.session,
        })
    }

    pub(crate) fn archive_mission_state(
        &self,
        mission: String,
    ) -> ClientResult<Option<runner_core::protocol::model::Mission>> {
        if !self.is_remote() {
            return self.daemon.mission_archive_impl(mission).map(Some);
        }
        self.archive(ActionTarget {
            kind: ActionKind::Mission,
            id: mission,
        })
        .map(|()| None)
    }

    pub(crate) fn pin_mission_state(
        &self,
        mission: String,
        pinned: bool,
    ) -> ClientResult<Option<runner_core::protocol::model::Mission>> {
        if !self.is_remote() {
            return self.daemon.mission_pin_impl(mission, pinned).map(Some);
        }
        self.action::<()>(
            "pin",
            ActionRequest::Pin {
                id: 0,
                target: ActionTarget {
                    kind: ActionKind::Mission,
                    id: mission,
                },
                pinned,
            },
        )
        .map(|()| None)
    }

    #[cfg(test)]
    pub(crate) fn pin_chat(
        &self,
        session: &str,
        pinned: bool,
        tab: Option<&super::model::SidebarNodeDisplay>,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return self.daemon.session_pin(session, pinned);
        }
        let tab = tab.ok_or_else(|| ClientError::msg("The chat tab is no longer available."))?;
        self.pin(tab, pinned)
    }

    pub(crate) fn archive_chat(&self, session: &str, running: bool) -> ClientResult<()> {
        if !self.is_remote() {
            if running {
                let _ = self.daemon.session_kill(session);
            }
            return self.daemon.session_archive(session);
        }
        self.archive(ActionTarget {
            kind: ActionKind::Session,
            id: session.into(),
        })
    }

    pub(crate) fn archive_chat_with_missions(
        &self,
        session: &str,
        linked_missions: &[String],
    ) -> ClientResult<(Vec<String>, bool)> {
        if !self.is_remote() {
            return self
                .daemon
                .session_archive_direct_with_missions(session, true)
                .map(|archived| (archived, true));
        }
        let value: serde_json::Value = self.action(
            "archive",
            ActionRequest::Archive {
                id: 0,
                target: ActionTarget {
                    kind: ActionKind::Session,
                    id: session.into(),
                },
                with_missions: true,
            },
        )?;
        if let Some(archived) = value
            .get("archivedMissions")
            .and_then(|entry| entry.as_array())
        {
            let mut ids = Vec::with_capacity(archived.len());
            let mut valid = true;
            for entry in archived {
                if let Some(id) = entry.as_str().filter(|s| !s.trim().is_empty()) {
                    ids.push(id.to_owned());
                } else {
                    valid = false;
                }
            }
            return Ok((ids, valid));
        }
        if value.is_null() {
            // Older remote hosts ignore `withMissions` and return null; archive
            // each resolved linked mission explicitly so both peers end up matching,
            // while marking the result unverified so worktree cleanup stays suppressed.
            let mut archived = Vec::with_capacity(linked_missions.len());
            for mission_id in linked_missions {
                self.archive(ActionTarget {
                    kind: ActionKind::Mission,
                    id: mission_id.clone(),
                })?;
                archived.push(mission_id.clone());
            }
            return Ok((archived, false));
        }
        Ok((Vec::new(), false))
    }

    pub(crate) fn archive_sessions(
        &self,
        plan: Vec<(String, ArchiveSessionOperation)>,
    ) -> (Vec<String>, Vec<String>, bool, Option<String>) {
        let mut removed = Vec::new();
        let mut archived_missions = Vec::new();
        let mut verified_archived_missions = true;
        for (session, operation) in plan {
            let result = match operation {
                ArchiveSessionOperation::CloseTerminal => {
                    self.close(&session).map(|()| (Vec::new(), true))
                }
                ArchiveSessionOperation::ArchiveChat { running } => self
                    .archive_chat(&session, running)
                    .map(|()| (Vec::new(), true)),
                ArchiveSessionOperation::ArchiveChatWithMissions {
                    linked_missions, ..
                } => self.archive_chat_with_missions(&session, &linked_missions),
            };
            match result {
                Ok((missions, verified)) => {
                    removed.push(session);
                    verified_archived_missions &= verified;
                    for mission_id in missions {
                        if !archived_missions.contains(&mission_id) {
                            archived_missions.push(mission_id);
                        }
                    }
                }
                Err(error) => return (removed, archived_missions, false, Some(error.to_string())),
            }
        }
        (removed, archived_missions, verified_archived_missions, None)
    }

    #[cfg(test)]
    pub(crate) fn resume_mission(
        &self,
        mission: String,
        size: (u16, u16),
    ) -> ClientResult<Vec<String>> {
        let result = self.resume_mission_state(mission, size)?;
        if let Some(error) = result.error {
            return Err(ClientError::msg(error));
        }
        Ok(result.sessions)
    }

    #[cfg(test)]
    pub(crate) fn resume_mission_state(
        &self,
        mission: String,
        size: (u16, u16),
    ) -> ClientResult<MissionResume> {
        self.resume_mission_state_with_options(mission, size, false)
    }

    pub(crate) fn resume_mission_state_with_options(
        &self,
        mission: String,
        size: (u16, u16),
        restore_in_main: bool,
    ) -> ClientResult<MissionResume> {
        if !self.is_remote() {
            return super::local::resume_mission_with_options(
                &self.daemon,
                &mission,
                size,
                restore_in_main,
            );
        }
        if restore_in_main && !self.supports(&["resumeMission", "worktreeRestore"]) {
            return Err(ClientError::msg(crate::i18n::text(
                "launcher.worktree_host_unsupported",
            )));
        }
        #[derive(serde::Deserialize)]
        struct Resumed {
            sessions: Vec<String>,
        }
        self.action::<Resumed>(
            "resumeMission",
            ActionRequest::ResumeMission {
                id: 0,
                mission,
                cols: size.0,
                rows: size.1,
                restore_in_main,
            },
        )
        .map(|result| MissionResume {
            sessions: result.sessions,
            local_sessions: Vec::new(),
            error: None,
        })
    }

    pub(crate) fn archive(&self, target: ActionTarget) -> ClientResult<()> {
        if !self.is_remote() {
            return match target.kind {
                ActionKind::Session => self.daemon.session_archive_direct(&target.id),
                ActionKind::Tab => self.daemon.node_tab_delete(&target.id),
                ActionKind::Mission => self.daemon.mission_archive_impl(target.id).map(drop),
                ActionKind::Project => Err(ClientError::msg("Projects use deleteProject.")),
            };
        }
        self.action(
            "archive",
            ActionRequest::Archive {
                id: 0,
                target,
                with_missions: false,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_mission(
        &self,
        crew: String,
        title: String,
        goal: Option<String>,
        project: Option<String>,
        cwd: Option<String>,
        worktree: Option<runner_core::protocol::worktree::WorktreeSpec>,
        size: (u16, u16),
    ) -> ClientResult<String> {
        if !self.is_remote() {
            return self
                .daemon
                .mission_start_impl_with_size(
                    runner_core::protocol::mission::MissionStart {
                        crew_id: (!crew.is_empty()).then_some(crew),
                        scope: runner_core::protocol::project::ProjectScope::or_root(project),
                        title,
                        goal_override: goal,
                        cwd,
                        worktree,
                        started_by_session_id: None,
                        no_report: false,
                    },
                    Some(size),
                )
                .map(|output| output.mission.id);
        }
        if worktree.is_some() && !self.supports(&["startMission", "worktreeStart"]) {
            return Err(ClientError::msg(crate::i18n::text(
                "launcher.worktree_host_unsupported",
            )));
        }
        #[derive(serde::Deserialize)]
        struct Started {
            mission: String,
        }
        self.action::<Started>(
            "startMission",
            ActionRequest::StartMission {
                id: 0,
                crew: Some(crew),
                title,
                goal,
                project,
                cwd,
                worktree,
                cols: size.0,
                rows: size.1,
            },
        )
        .map(|result| result.mission)
    }

    pub(crate) fn mission_layout(&self, mission: String, shells: Vec<String>) -> ClientResult<()> {
        if !self.is_remote() {
            let row = self
                .daemon
                .node_list()?
                .into_iter()
                .find(|row| {
                    row.node_type == runner_core::protocol::node::NodeType::Mission
                        && row.ref_id.as_deref() == Some(&mission)
                })
                .ok_or_else(|| ClientError::msg("mission node is missing"))?;
            let mut layout = runner_app::pane_layout::MissionLayout::from_node_row(&row)
                .map_err(|error| ClientError::msg(error.to_string()))?;
            let open = layout.drawer.open();
            let active = layout.drawer.active_shell().map(str::to_owned);
            let height = layout.drawer.height();
            layout.drawer = Default::default();
            for shell in shells {
                layout.drawer.add(shell);
            }
            if let Some(active) = active {
                layout.drawer.activate(&active);
            }
            layout.drawer.set_height(height);
            layout
                .drawer
                .set_open(open && !layout.drawer.shells().is_empty());
            return self.save_mission_presentation(Some(&row.id), &layout);
        }
        self.action::<serde_json::Value>(
            "layout",
            ActionRequest::Layout {
                id: 0,
                target: ActionTarget {
                    kind: ActionKind::Mission,
                    id: mission,
                },
                project: None,
                name: String::new(),
                panes: runner_core::companion::ActionPane::Leaf {
                    id: "drawer".into(),
                    session: None,
                },
                shells,
            },
        )
        .map(drop)
    }

    fn message<T: DeserializeOwned>(
        &self,
        feature: &str,
        request: ClientMessage,
    ) -> ClientResult<T> {
        let FrontPageTarget::Remote { computer, .. } = &self.target else {
            return Err(ClientError::msg("This operation requires a remote target."));
        };
        if !self.supports(&[feature]) {
            return Err(ClientError::msg(
                "This action is unavailable on the selected computer.",
            ));
        }
        let result = self.daemon.remote_request(computer.clone(), request)?;
        if !self.valid() {
            return Err(ClientError::msg("The selected computer changed."));
        }
        serde_json::from_value(result.result)
            .map_err(|_| ClientError::msg("The computer returned an invalid result."))
    }

    pub(crate) fn feed(
        &self,
        mission: String,
        before: Option<String>,
    ) -> ClientResult<runner_core::companion::FeedPage> {
        self.message(
            "feed",
            ClientMessage::Feed(runner_core::companion::FeedRequest {
                id: 0,
                mission,
                before,
                limit: 100,
                include_all: false,
            }),
        )
    }

    pub(crate) fn follow_feed(&self, mission: String) -> ClientResult<()> {
        if !self.is_remote() {
            return Ok(());
        }
        self.message(
            "follow",
            ClientMessage::Follow(runner_core::companion::MissionRequest { id: 0, mission }),
        )
    }

    pub(crate) fn unfollow_feed(&self, mission: String) -> ClientResult<()> {
        if !self.is_remote() {
            return Ok(());
        }
        self.message(
            "unfollow",
            ClientMessage::Unfollow(runner_core::companion::MissionRequest { id: 0, mission }),
        )
    }

    pub(crate) fn set_question_dismissed(
        &self,
        mission: String,
        question: String,
        dismiss: bool,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            let kind = if dismiss {
                runner_core::SignalKind::DismissQuestion
            } else {
                runner_core::SignalKind::ReopenQuestion
            };
            return self
                .daemon
                .mission_signal_impl(runner_core::protocol::mission::PostSignalInput {
                    mission_id: mission,
                    from: None,
                    signal_type: kind.as_str().into(),
                    payload: serde_json::json!({"question_id":question}),
                })
                .map(drop);
        }
        if dismiss {
            self.action(
                "dismissQuestion",
                ActionRequest::DismissQuestion {
                    id: 0,
                    mission,
                    question,
                },
            )
        } else {
            self.action(
                "reopenQuestion",
                ActionRequest::ReopenQuestion {
                    id: 0,
                    mission,
                    question,
                },
            )
        }
    }

    pub(crate) fn answer(
        &self,
        mission: String,
        question: String,
        text: String,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return self
                .daemon
                .mission_signal_impl(runner_core::protocol::mission::PostSignalInput {
                    mission_id: mission,
                    from: None,
                    signal_type: runner_core::SignalKind::Respond.as_str().into(),
                    payload: serde_json::json!({"question_id": question, "choice": text}),
                })
                .map(drop);
        }
        self.message(
            "answer",
            ClientMessage::Answer(runner_core::companion::AnswerRequest {
                id: 0,
                mission,
                question,
                text,
                note: None,
            }),
        )
    }

    pub(crate) fn post(
        &self,
        mission: String,
        to: Vec<String>,
        text: String,
        attachments: Vec<runner_core::attachments::AttachmentSource>,
    ) -> ClientResult<()> {
        if !self.is_remote() {
            return self
                .daemon
                .post_message(runner_core::protocol::mission::PostMessageInput {
                    attachments,
                    mission_id: mission,
                    from: None,
                    to: runner_core::model::Recipients::new(to),
                    text,
                })
                .map(drop);
        }
        if !attachments.is_empty() {
            return Err(ClientError::msg(crate::i18n::text("mission.attach_local")));
        }
        self.message(
            "post",
            ClientMessage::Post(runner_core::companion::PostRequest {
                id: 0,
                mission,
                to,
                text,
                uploads: vec![],
            }),
        )
    }

    pub(crate) fn post_remote_attachments(
        &self,
        mission: String,
        to: Vec<String>,
        text: String,
        files: Vec<runner_core::attachments::AttachmentSource>,
        op_id: String,
    ) -> ClientResult<()> {
        let Some(computer) = self.target.computer_id().map(str::to_owned) else {
            return Err(ClientError::msg(crate::i18n::text("mission.attach_local")));
        };
        if !self.supports(&[
            runner_core::companion::UPLOAD_FEATURE,
            runner_core::companion::POST_ATTACHMENTS_FEATURE,
        ]) {
            return Err(ClientError::upload(
                runner_core::attachments::RemoteUploadError::HostUpdateRequired,
            ));
        }
        self.daemon
            .remote_mission_post_attachments(computer, mission, to, text, files, op_id)
    }

    pub(crate) fn cancel_remote_mission_post(&self, op_id: String) -> ClientResult<bool> {
        self.daemon.remote_mission_post_cancel(op_id)
    }

    pub(crate) fn fetch_remote_attachment(
        &self,
        mission: String,
        event_id: String,
        index: u32,
        variant: runner_core::remote::RemoteAttachmentVariant,
        op_id: String,
    ) -> ClientResult<runner_core::remote::RemoteAttachmentFile> {
        let Some(computer) = self.target.computer_id().map(str::to_owned) else {
            return Err(ClientError::msg(
                "Remote attachment fetch requires a remote host.",
            ));
        };
        self.daemon
            .remote_mission_attachment_fetch(computer, mission, event_id, index, variant, op_id)
    }

    pub(crate) fn save_remote_attachment(
        &self,
        mission: String,
        event_id: String,
        index: u32,
        dest_path: std::path::PathBuf,
        op_id: String,
    ) -> ClientResult<u64> {
        let Some(computer) = self.target.computer_id().map(str::to_owned) else {
            return Err(ClientError::msg(
                "Remote attachment save requires a remote host.",
            ));
        };
        self.daemon
            .remote_mission_attachment_save(computer, mission, event_id, index, dest_path, op_id)
    }

    pub(crate) fn cancel_remote_attachment(&self, op_id: String) -> ClientResult<bool> {
        self.daemon.remote_mission_attachment_cancel(op_id)
    }

    pub(crate) fn mission_presentation(
        &self,
        node: Option<&str>,
    ) -> ClientResult<runner_app::pane_layout::MissionLayout> {
        let rows = self.daemon.node_list()?;
        let row = rows
            .iter()
            .find(|row| {
                Some(row.id.as_str()) == node
                    && row.node_type == runner_core::protocol::node::NodeType::Mission
            })
            .ok_or_else(|| ClientError::msg("mission node is missing"))?;
        runner_app::pane_layout::MissionLayout::from_node_row(row)
            .map_err(|error| ClientError::msg(error.to_string()))
    }

    pub(crate) fn save_mission_presentation(
        &self,
        node: Option<&str>,
        layout: &runner_app::pane_layout::MissionLayout,
    ) -> ClientResult<()> {
        if self.is_remote() {
            return Ok(());
        }
        let node = node.ok_or_else(|| ClientError::msg("mission node is missing"))?;
        let layout = layout
            .serialize()
            .map_err(|error| ClientError::msg(error.to_string()))?;
        self.daemon.node_mission_layout_set(node, layout).map(drop)
    }
}

#[derive(serde::Deserialize)]
struct SessionResult {
    session: String,
}

#[derive(Clone)]
pub(crate) struct ChatStart {
    pub(crate) role: Option<String>,
    pub(crate) runtime: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) speed: Option<String>,
    pub(crate) project: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) worktree: Option<runner_core::protocol::worktree::WorktreeSpec>,
    pub(crate) size: (u16, u16),
    pub(crate) initial_prompt: Option<String>,
}

pub(crate) struct MissionResume {
    pub(crate) sessions: Vec<String>,
    pub(crate) local_sessions: Vec<runner_core::protocol::session::SessionRow>,
    pub(crate) error: Option<String>,
}

pub(crate) fn is_concurrent_resume_error(error: &str) -> bool {
    [
        "is already being resumed",
        "is already running — attach instead",
    ]
    .iter()
    .any(|fragment| error.contains(fragment))
}

pub(crate) struct MissionStop {
    pub(crate) mission: Option<runner_core::protocol::model::Mission>,
    pub(crate) sessions: Vec<runner_core::protocol::session::SessionRow>,
}

pub(crate) struct ChatLaunch {
    pub(crate) input: ChatStart,
    pub(crate) placement: Option<(runner_app::pane_layout::PaneLayout, String)>,
    pub(crate) started: Option<String>,
}

pub(crate) struct ChatLaunched {
    pub(crate) session: String,
    pub(crate) layout: Option<runner_app::pane_layout::PaneLayout>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ArchiveSessionOperation {
    ArchiveChat {
        running: bool,
    },
    ArchiveChatWithMissions {
        running: bool,
        linked_missions: Vec<String>,
    },
    CloseTerminal,
}

impl ArchiveSessionOperation {
    pub(crate) fn linked_missions(&self) -> &[String] {
        match self {
            Self::ArchiveChatWithMissions {
                linked_missions, ..
            } => linked_missions,
            Self::ArchiveChat { .. } | Self::CloseTerminal => &[],
        }
    }
}

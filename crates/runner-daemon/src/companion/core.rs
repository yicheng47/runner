use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use runner_core::{companion::*, protocol::terminal::TerminalAttachment};
use serde::Deserialize;
use tokio::sync::broadcast;

use crate::{events::AppEvent, repo, AppCore};

/// Bounded scan budget for gathering checkout metadata in a remote overview.
/// Fits well inside the 30 s `companion_request_timeout`, leaving 20 s of
/// margin for relay round-trip, status snapshots, serialization and queued
/// overview waiters.
pub(crate) const OVERVIEW_DEADLINE: Duration = Duration::from_secs(10);

pub type Result<T> = std::result::Result<T, Failure>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureDetail {
    VersionGate(runner_core::protocol::RuntimeVersionGate),
    Worktree(runner_core::protocol::WorktreeError),
}

#[derive(Debug, Clone)]
pub struct Failure(pub ErrorCode, pub &'static str, pub Option<FailureDetail>);

pub struct Attachment {
    pub terminal: TerminalAttachment,
    pub resync: Arc<dyn Fn(u64) -> Result<TerminalAttachment> + Send + Sync>,
}

pub trait Core: Send + Sync {
    fn action(&self, _: ActionRequest) -> Result<serde_json::Value> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn feed(&self, _: FeedRequest) -> Result<FeedPage> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn feed_cursor(&self, _: &str) -> Result<u64> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn feed_since(&self, _: &str, _: u64) -> Result<super::feed::Updates> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn answer(&self, _: AnswerRequest) -> Result<()> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn post(&self, _channel: u64, _: PostRequest) -> Result<()> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn attachment_fetch(&self, _: AttachmentFetchRequest) -> Result<AttachmentFetchResult> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn attachment_fetch_slots(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::new(tokio::sync::Semaphore::new(
            super::MAX_ATTACHMENT_FETCH_WORKERS,
        ))
    }
    fn overview(&self) -> Result<Overview>;
    fn statuses(&self) -> Result<BTreeMap<String, SessionStatus>>;
    fn subscribe(&self) -> Result<broadcast::Receiver<AppEvent>>;
    fn attach(self: Arc<Self>, session: &str, history: usize, channel: u64) -> Result<Attachment>;
    fn attach_with_graphics(
        self: Arc<Self>,
        session: &str,
        history: usize,
        channel: u64,
        graphics: bool,
    ) -> Result<Attachment> {
        let _ = graphics;
        self.attach(session, history, channel)
    }
    fn resize(
        &self,
        session: &str,
        channel: u64,
        name: &str,
        size: (u16, u16),
        cell_size: (u16, u16),
        control: Control,
    ) -> Result<()>;
    fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> Result<()>;
    fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool);
    fn reattach_channel(&self, _session: &str, _subscriber: u64, _channel: u64) -> Result<bool> {
        Ok(true)
    }
    fn controller_cutoff_seq(&self, _session: &str) -> Option<u64> {
        None
    }
    fn closed_reason(&self, session: &str) -> ClosedReason;
    fn release_channel(&self, channel: u64);
    fn upload_start(
        &self,
        _channel: u64,
        _request: UploadStartRequest,
    ) -> Result<UploadStartResult> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn upload_chunk(&self, _channel: u64, _request: UploadChunkRequest) -> Result<()> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn upload_cancel(&self, _channel: u64, _request: UploadCancelRequest) -> Result<()> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn terminal_paste_uploads(
        &self,
        _channel: u64,
        _request: TerminalPasteUploadsRequest,
        _received_at: Duration,
    ) -> Result<TerminalPasteUploadsResult> {
        Err(Failure(
            ErrorCode::UnknownRequest,
            "The host does not serve that request.",
            None,
        ))
    }
    fn upload_clock_mono(&self) -> Duration {
        Duration::ZERO
    }
    fn cancel_channel_uploads(&self, _channel: u64) {}
    fn cancel_all_uploads(&self) {}
    fn sync_overview_watches(
        &self,
        _channel: u64,
        _to_watch: Vec<std::path::PathBuf>,
        _to_unwatch: Vec<std::path::PathBuf>,
    ) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

const COMPANION_WATCH_CLIENT_BASE: u64 = 1u64 << 62;

fn companion_watch_client(channel: u64) -> u64 {
    COMPANION_WATCH_CLIENT_BASE ^ channel
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Take,
    IfFree,
    Observe,
    Viewport,
}

#[derive(Clone)]
pub struct DaemonCore {
    core: Weak<AppCore>,
    mission_logs: Arc<crate::ops::mission::feed::MissionLogCache>,
    thumbnails: Arc<super::attachments::ThumbnailCache>,
    attachment_fetch_slots: Arc<tokio::sync::Semaphore>,
}
impl DaemonCore {
    pub fn new(core: Weak<AppCore>) -> Self {
        Self {
            core,
            mission_logs: Arc::new(crate::ops::mission::feed::MissionLogCache::default()),
            thumbnails: Arc::new(super::attachments::ThumbnailCache::default()),
            attachment_fetch_slots: Arc::new(tokio::sync::Semaphore::new(
                super::MAX_ATTACHMENT_FETCH_WORKERS,
            )),
        }
    }
    #[cfg(test)]
    pub(crate) fn mission_logs(&self) -> &crate::ops::mission::feed::MissionLogCache {
        &self.mission_logs
    }
    #[cfg(test)]
    pub(crate) fn thumbnails(&self) -> &super::attachments::ThumbnailCache {
        &self.thumbnails
    }
    pub(super) fn core(&self) -> Result<std::sync::Arc<AppCore>> {
        self.core
            .upgrade()
            .ok_or(Failure(ErrorCode::Failed, "The host has stopped.", None))
    }
    fn terminal(&self, session: &str) -> Result<std::sync::Arc<AppCore>> {
        let core = self.core()?;
        let row_exists = {
            let conn = core.db.get().map_err(failed)?;
            repo::session::get_row(&conn, session)
                .map_err(failed)?
                .is_some()
        };
        let update_task = core
            .sessions
            .runtime_updates
            .lock()
            .unwrap()
            .tasks
            .iter()
            .any(|task| task.id == session);
        if !row_exists && !update_task {
            return Err(Failure(
                ErrorCode::NotFound,
                "No session has that id.",
                None,
            ));
        }
        if !core.sessions.session_live(session) && !update_task {
            return Err(Failure(
                ErrorCode::NotRunning,
                "The session has no live terminal.",
                None,
            ));
        }
        Ok(core)
    }
}
pub(super) fn failed(_: impl std::fmt::Display) -> Failure {
    Failure(
        ErrorCode::Failed,
        "The host could not complete the request.",
        None,
    )
}
impl Core for DaemonCore {
    fn statuses(&self) -> Result<BTreeMap<String, SessionStatus>> {
        crate::ops::session::session_status_snapshot(self.core()?.as_ref())
            .map(|statuses| {
                statuses
                    .into_iter()
                    .map(|(id, status)| (id, SessionStatus::from(&status)))
                    .collect()
            })
            .map_err(failed)
    }
    fn action(&self, request: ActionRequest) -> Result<serde_json::Value> {
        DaemonCore::action(self, request)
    }
    fn feed(&self, request: FeedRequest) -> Result<FeedPage> {
        self.feed_page(request)
    }
    fn feed_cursor(&self, mission: &str) -> Result<u64> {
        DaemonCore::feed_cursor(self, mission)
    }
    fn feed_since(&self, mission: &str, cursor: u64) -> Result<super::feed::Updates> {
        self.updates(mission, cursor)
    }
    fn answer(&self, request: AnswerRequest) -> Result<()> {
        self.answer_question(request)
    }
    fn post(&self, channel: u64, request: PostRequest) -> Result<()> {
        self.post_message(channel, request)
    }
    fn attachment_fetch(&self, request: AttachmentFetchRequest) -> Result<AttachmentFetchResult> {
        let core = self.core()?;
        super::attachments::fetch_attachment(&core, &self.thumbnails, request)
    }
    fn attachment_fetch_slots(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::clone(&self.attachment_fetch_slots)
    }
    fn overview(&self) -> Result<Overview> {
        overview_with_cache(self.core()?.as_ref(), Some(&self.mission_logs)).map_err(failed)
    }
    fn subscribe(&self) -> Result<broadcast::Receiver<AppEvent>> {
        Ok(self.core()?.events.subscribe())
    }
    fn attach(self: Arc<Self>, session: &str, history: usize, channel: u64) -> Result<Attachment> {
        self.attach_with_graphics(session, history, channel, false)
    }
    fn attach_with_graphics(
        self: Arc<Self>,
        session: &str,
        history: usize,
        channel: u64,
        graphics: bool,
    ) -> Result<Attachment> {
        let core = self.terminal(session)?;
        let (terminal, source) = core
            .sessions
            .attach_companion_terminal_with_graphics(session, history, graphics)
            .map_err(failed)?;
        core.sessions
            .browser_attached(session, terminal.subscriber_id, channel, &core.db)
            .map_err(failed)?;
        let session = session.to_owned();
        let core = Arc::downgrade(&core);
        Ok(Attachment {
            terminal,
            resync: Arc::new(move |channel| {
                let attachment = source.attach().map_err(failed)?;
                let core = core.upgrade().ok_or(Failure(
                    ErrorCode::Failed,
                    "The host has stopped.",
                    None,
                ))?;
                core.sessions
                    .browser_attached(&session, attachment.subscriber_id, channel, &core.db)
                    .map_err(failed)?;
                Ok(attachment)
            }),
        })
    }
    fn resize(
        &self,
        session: &str,
        channel: u64,
        name: &str,
        size: (u16, u16),
        cell_size: (u16, u16),
        control: Control,
    ) -> Result<()> {
        if matches!(control, Control::Observe) {
            return Ok(());
        }
        let core = self.terminal(session)?;
        core.sessions
            .browser_resize(
                session,
                channel,
                name,
                size.0,
                size.1,
                cell_size.0,
                cell_size.1,
                matches!(control, Control::Take),
                matches!(control, Control::Viewport),
                &core.db,
            )
            .map_err(failed)?;
        if matches!(control, Control::Take) {
            crate::ops::node::mark_direct_sessions_viewed(&core, &[session.to_owned()])
                .map_err(failed)?;
        }
        Ok(())
    }
    fn input(&self, session: &str, channel: u64, bytes: &[u8]) -> Result<()> {
        let core = self.terminal(session)?;
        core.sessions
            .browser_input(session, channel, bytes)
            .map_err(failed)?;
        if !bytes.is_empty() {
            let status = core.sessions.agent_status(session);
            let needs_viewed = status.unread_since.is_some()
                || status.error_since.is_some()
                || ((bytes.contains(&b'\r') || bytes.contains(&b'\n'))
                    && crate::repo::session_attention::any_unread(
                        &*core.db.get().map_err(failed)?,
                        std::slice::from_ref(&session.to_owned()),
                    )
                    .map_err(failed)?);
            if needs_viewed {
                crate::ops::node::mark_direct_sessions_viewed(&core, &[session.to_owned()])
                    .map_err(failed)?;
            }
        }
        Ok(())
    }
    fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
        if let Ok(core) = self.core() {
            core.sessions.detach_terminal(session, subscriber);
            if let Err(error) = core
                .sessions
                .browser_detached(session, subscriber, channel, release, &core.db)
            {
                log::warn!("release terminal control: {error}");
            }
        }
    }
    fn reattach_channel(&self, session: &str, subscriber: u64, channel: u64) -> Result<bool> {
        let core = self.terminal(session)?;
        core.sessions
            .browser_reattach_subscriber(session, subscriber, channel, &core.db)
            .map_err(failed)
    }
    fn controller_cutoff_seq(&self, session: &str) -> Option<u64> {
        let core = self.core().ok()?;
        core.sessions.browser_controller_cutoff_seq(session)
    }
    fn release_channel(&self, channel: u64) {
        if let Ok(core) = self.core() {
            core.uploads.cancel_channel(channel);
            core.sessions.release_browser_channel(channel);
            core.files.client_gone(companion_watch_client(channel));
        }
    }
    fn upload_clock_mono(&self) -> Duration {
        self.core()
            .map(|core| core.uploads.now().mono)
            .unwrap_or_default()
    }
    fn cancel_channel_uploads(&self, channel: u64) {
        if let Ok(core) = self.core() {
            let paths = core.uploads.cancel_channel_detach(channel);
            if !paths.is_empty() {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn_blocking(move || {
                        for path in paths {
                            let _ = std::fs::remove_file(path);
                        }
                    });
                } else {
                    for path in paths {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }
    fn cancel_all_uploads(&self) {
        if let Ok(core) = self.core() {
            core.uploads.cancel_all_staging();
        }
    }
    fn upload_start(&self, channel: u64, request: UploadStartRequest) -> Result<UploadStartResult> {
        let core = self.core()?;
        let binding = match request.terminal_session.as_deref() {
            Some(session) => {
                self.terminal(session)?;
                Some(
                    core.sessions
                        .capture_browser_terminal_binding(session, channel)?,
                )
            }
            None => None,
        };
        core.uploads.start(channel, request, binding)
    }
    fn upload_chunk(&self, channel: u64, request: UploadChunkRequest) -> Result<()> {
        self.core()?.uploads.chunk(channel, request)
    }
    fn upload_cancel(&self, channel: u64, request: UploadCancelRequest) -> Result<()> {
        self.core()?.uploads.cancel(channel, request)
    }
    fn terminal_paste_uploads(
        &self,
        channel: u64,
        request: TerminalPasteUploadsRequest,
        received_at: Duration,
    ) -> Result<TerminalPasteUploadsResult> {
        let core = self.core()?;
        let claimed =
            core.uploads
                .claim_paste_batch(channel, &request.session, &request.uploads)?;
        let count = claimed.items.len() as u32;
        let mut created_destinations = Vec::new();
        let mut admitted = false;
        let mut post_admit = None;

        let commit_result: Result<()> = (|| {
            core.sessions.verify_browser_terminal_binding(
                &request.session,
                channel,
                &claimed.binding,
            )?;
            core.uploads
                .is_batch_cancelled_or_expired(claimed.batch_id, received_at)?;

            let execution_target = {
                let conn = core.db.get().map_err(failed)?;
                repo::session::get_row(&conn, &request.session)
                    .map_err(failed)?
                    .map(|row| row.execution_target())
                    .unwrap_or(runner_core::wsl_paths::ExecutionTarget::Native)
            };
            let automount_root = match &execution_target {
                runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. } => {
                    core.wsl.cached_automount_root(distro)
                }
                runner_core::wsl_paths::ExecutionTarget::Native => {
                    runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT.to_owned()
                }
            };

            let prepared = core.uploads.prepare_paste_files(
                &claimed,
                received_at,
                &execution_target,
                &automount_root,
                &mut created_destinations,
            )?;
            let mut committed_records = Some(prepared.committed_records);
            let session_id = request.session.clone();
            let batch_id = claimed.batch_id;
            let uploads = Arc::clone(&core.uploads);
            core.sessions.admit_browser_terminal_paste(
                &request.session,
                channel,
                &claimed.binding,
                &prepared.formatted_paths,
                || uploads.begin_admit(batch_id, received_at),
                || {
                    admitted = true;
                    post_admit = Some(uploads.finish_admit(
                        batch_id,
                        &session_id,
                        committed_records.take().unwrap_or_default(),
                    ));
                },
                || uploads.abort_admit(batch_id),
            )
        })();

        if let Some(post) = post_admit {
            core.uploads.complete_admit_io(&request.session, post);
        }

        if let Err(error) = commit_result {
            if !admitted {
                core.uploads.rollback_paste_batch(
                    claimed.batch_id,
                    &request.session,
                    &created_destinations,
                );
            }
            return Err(error);
        }

        let status = core.sessions.agent_status(&request.session);
        if status.unread_since.is_some() || status.error_since.is_some() {
            if let Err(error) = crate::ops::node::mark_direct_sessions_viewed(
                &core,
                std::slice::from_ref(&request.session),
            ) {
                log::warn!(
                    "clear attention after remote paste for {}: {error}",
                    request.session
                );
            }
        }
        Ok(TerminalPasteUploadsResult { count })
    }
    fn sync_overview_watches(
        &self,
        channel: u64,
        to_watch: Vec<std::path::PathBuf>,
        to_unwatch: Vec<std::path::PathBuf>,
    ) -> Vec<std::path::PathBuf> {
        let Ok(core) = self.core() else {
            return to_watch;
        };
        let client_id = companion_watch_client(channel);
        for root in to_unwatch {
            core.files.unwatch(client_id, &root);
        }
        let mut failed = Vec::new();
        for root in to_watch {
            if core.files.watch(client_id, root.clone()).is_err() {
                failed.push(root);
            }
        }
        failed
    }
    fn closed_reason(&self, session: &str) -> ClosedReason {
        let Ok(core) = self.core() else {
            return ClosedReason::Unknown;
        };
        let row = {
            let Ok(conn) = core.db.get() else {
                return ClosedReason::Unknown;
            };
            let Ok(Some(row)) = repo::session::get_row(&conn, session) else {
                return ClosedReason::Unknown;
            };
            row
        };
        if row.archived_at.is_some() {
            return ClosedReason::Archived;
        }
        if core.sessions.terminal_was_stopped(session) {
            return ClosedReason::Stopped;
        }
        if matches!(
            row.status,
            crate::model::SessionStatus::Stopped | crate::model::SessionStatus::Crashed
        ) {
            ClosedReason::Exited
        } else {
            ClosedReason::Unknown
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Layout {
    tree: Option<Tree>,
    slots: Vec<Option<String>>,
    preset: String,
    sizes: BTreeMap<String, serde_json::Value>,
    drawer: Drawer,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Drawer {
    shells: Vec<String>,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Tree {
    Leaf {
        #[serde(default)]
        app: Option<serde_json::Value>,
    },
    Split {
        orientation: SplitDirection,
        sizes: [f64; 2],
        a: Box<Tree>,
        b: Box<Tree>,
    },
}
fn split(direction: SplitDirection, sizes: [f64; 2], a: Pane, b: Pane) -> Pane {
    let total = sizes[0] + sizes[1];
    let sizes = if total.is_finite() && sizes.iter().all(|size| *size > 0.) {
        [sizes[0] / total, sizes[1] / total]
    } else {
        [0.5, 0.5]
    };
    Pane::Split {
        split: direction,
        sizes,
        a: Box::new(a),
        b: Box::new(b),
    }
}
impl Tree {
    fn project(self, slots: &mut std::slice::Iter<'_, Option<String>>) -> (Option<Pane>, bool) {
        match self {
            Self::Leaf { app } => {
                let session = slots.next().cloned().flatten();
                if session.is_some() {
                    (Some(Pane::Leaf { session }), false)
                } else if app.is_some() {
                    (None, true)
                } else {
                    (Some(Pane::Leaf { session: None }), false)
                }
            }
            Self::Split {
                orientation,
                sizes,
                a,
                b,
            } => {
                let (pa, fa) = a.project(slots);
                let (pb, fb) = b.project(slots);
                let has_local_files = fa || fb;
                let pane = match (pa, pb) {
                    (Some(a), Some(b)) => Some(split(orientation, sizes, a, b)),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                };
                (pane, has_local_files)
            }
        }
    }
}
impl Layout {
    fn project_pane(&mut self) -> (Option<Pane>, bool) {
        if let Some(tree) = self.tree.take() {
            return tree.project(&mut self.slots.iter());
        }
        let leaf = |i| Pane::Leaf {
            session: self.slots.get(i).cloned().flatten(),
        };
        let direction = if self.preset.starts_with("rows") {
            SplitDirection::Column
        } else {
            SplitDirection::Row
        };
        let size = |id: &str, fallback| {
            self.sizes
                .get(id)
                .and_then(|value| serde_json::from_value::<[f64; 2]>(value.clone()).ok())
                .unwrap_or(fallback)
        };
        let pane = match self.preset.as_str() {
            "cols-2" | "cols2" => split(
                direction,
                size("cols-2:outer", [50., 50.]),
                leaf(0),
                leaf(1),
            ),
            "rows-2" | "rows2" => split(
                direction,
                size("rows-2:outer", [50., 50.]),
                leaf(0),
                leaf(1),
            ),
            "main-2" | "main2" => split(
                direction,
                size("main-2:outer", [60., 40.]),
                leaf(0),
                split(
                    SplitDirection::Column,
                    size("main-2:inner", [50., 50.]),
                    leaf(1),
                    leaf(2),
                ),
            ),
            "cols-3" | "cols3" | "rows-3" | "rows3" => {
                let prefix = if self.preset.starts_with("rows") {
                    "rows-3"
                } else {
                    "cols-3"
                };
                split(
                    direction.clone(),
                    size(&format!("{prefix}:outer"), [33.33, 66.67]),
                    leaf(0),
                    split(
                        direction,
                        size(&format!("{prefix}:inner"), [50., 50.]),
                        leaf(1),
                        leaf(2),
                    ),
                )
            }
            _ => leaf(0),
        };
        (Some(pane), false)
    }

    #[cfg(test)]
    fn pane(&mut self) -> Pane {
        self.project_pane()
            .0
            .unwrap_or(Pane::Leaf { session: None })
    }
}
fn sidebar_order(nodes: &[repo::node::NodeRow]) -> Vec<&repo::node::NodeRow> {
    fn children<'a>(
        nodes: &'a [repo::node::NodeRow],
        parent: Option<&str>,
        out: &mut Vec<&'a repo::node::NodeRow>,
    ) {
        for node in nodes
            .iter()
            .filter(|node| node.parent_id.as_deref() == parent && node.pinned_position.is_none())
        {
            out.push(node);
            if node.node_type == repo::node::NodeType::Project {
                children(nodes, Some(&node.id), out);
            }
        }
    }
    let mut out: Vec<_> = nodes
        .iter()
        .filter(|node| node.pinned_position.is_some())
        .collect();
    children(nodes, None, &mut out);
    out
}

fn derive_overview_checkout(
    core: &AppCore,
    cwd: Option<&str>,
    project_id: Option<&str>,
    scan_deadline: Instant,
    checkout_cache: &mut std::collections::HashMap<(String, Option<String>), Option<Checkout>>,
    auto_base_cache: &mut std::collections::HashMap<std::path::PathBuf, Option<Option<String>>>,
) -> Option<Checkout> {
    let cwd = cwd.map(str::trim).filter(|cwd| !cwd.is_empty())?;
    let key = (cwd.to_owned(), project_id.map(str::to_owned));
    if let Some(cached) = checkout_cache.get(&key) {
        return cached.clone();
    }
    let derived = if scan_deadline <= Instant::now() {
        None
    } else {
        crate::files::worktree::worktree_checkout_with_deadline(
            core,
            std::path::Path::new(cwd),
            project_id,
            Some(scan_deadline),
        )
        .ok()
        .and_then(|checkout| {
            let auto_base = match &checkout {
                runner_core::protocol::worktree::WorktreeCheckout::Git {
                    top,
                    kind: runner_core::protocol::files::WorktreeKind::Linked,
                    missing: false,
                    ..
                } => auto_base_cache
                    .entry(top.clone())
                    .or_insert_with(
                        || match crate::files::changes::worktree_auto_base_with_deadline(
                            &core.files,
                            top,
                            Some(scan_deadline),
                        ) {
                            Ok(base) => Some(base),
                            Err(err) if err.is_timeout() => None,
                            Err(_) => Some(None),
                        },
                    )
                    .clone()?,
                _ => None,
            };
            Some(Checkout::from_protocol(&checkout, auto_base))
        })
    };
    checkout_cache.insert(key, derived.clone());
    derived
}

#[cfg(test)]
fn overview(core: &AppCore) -> crate::error::Result<Overview> {
    overview_with_cache(core, None)
}

fn overview_with_cache(
    core: &AppCore,
    mission_logs: Option<&crate::ops::mission::feed::MissionLogCache>,
) -> crate::error::Result<Overview> {
    let scan_deadline = Instant::now() + core.files.overview_deadline();
    let build_generation = mission_logs.map(|cache| cache.begin_build());
    let nodes = crate::ops::node::node_list(core)?;
    let statuses = crate::ops::session::session_status_snapshot(core)?;
    let mut overview = Overview {
        projects: vec![],
        tabs: vec![],
        missions: vec![],
        sessions: BTreeMap::new(),
        sidebar: None,
        terminal_palette: Some(crate::session::manager::terminal::palette(core).into()),
    };
    let mut checkout_cache = std::collections::HashMap::new();
    let mut auto_base_cache = std::collections::HashMap::new();
    let mut active_missions = std::collections::HashSet::new();
    let mut ids = Vec::new();
    for node in sidebar_order(&nodes) {
        match node.node_type {
            repo::node::NodeType::Project => {
                let conn = core.db.get()?;
                if let Some(project) = node
                    .ref_id
                    .as_deref()
                    .map(|id| repo::project::get(&conn, id))
                    .transpose()?
                    .flatten()
                {
                    overview.projects.push(Project {
                        id: project.id,
                        name: project.name,
                    });
                }
            }
            repo::node::NodeType::Tab => {
                if repo::node::is_app_only_tab(node) {
                    continue;
                }
                let conn = core.db.get()?;
                let mut layout: Layout = node
                    .layout
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?
                    .unwrap_or_default();
                let (projected, has_local_files) = layout.project_pane();
                let Some(panes) = projected.or_else(|| {
                    (!layout.drawer.shells.is_empty()).then_some(Pane::Leaf { session: None })
                }) else {
                    continue;
                };
                ids.extend(repo::node::session_ids(node));
                overview.tabs.push(Tab {
                    id: node.id.clone(),
                    project: repo::node::effective_project(&conn, node.parent_id.as_deref())?,
                    name: node.name.clone().unwrap_or_default(),
                    pinned: node.pinned_position.is_some(),
                    panes,
                    shells: layout.drawer.shells,
                    has_local_files,
                });
            }
            repo::node::NodeType::Mission => {
                let Some(id) = node.ref_id.as_deref() else {
                    continue;
                };
                let snapshot = match (mission_logs, build_generation) {
                    (Some(cache), Some(generation)) => {
                        crate::ops::mission::feed::mission_status_cached_for_build(
                            core, id, cache, generation,
                        )?
                    }
                    _ => crate::ops::mission::feed::mission_status(core, id)?,
                };
                if snapshot.mission.archived_at.is_some() {
                    continue;
                }
                active_missions.insert(id.to_owned());
                let layout: Layout = node
                    .layout
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?
                    .unwrap_or_default();
                ids.extend(layout.drawer.shells.iter().cloned());
                let members = snapshot
                    .sessions
                    .iter()
                    .map(|row| {
                        ids.push(row.session.id.clone());
                        Member {
                            handle: row.handle.clone(),
                            session: row.session.id.clone(),
                            lead: false,
                        }
                    })
                    .collect();
                let mission_checkout = derive_overview_checkout(
                    core,
                    snapshot.mission.cwd.as_deref(),
                    snapshot.mission.project_id.as_deref(),
                    scan_deadline,
                    &mut checkout_cache,
                    &mut auto_base_cache,
                );
                overview.missions.push(Mission {
                    id: id.into(),
                    project: snapshot.mission.project_id,
                    title: snapshot.mission.title,
                    crew: snapshot.crew.map(|crew| crew.name).unwrap_or_default(),
                    state: if snapshot.mission.status == crate::model::MissionStatus::Running {
                        MissionState::Running
                    } else {
                        MissionState::Stopped
                    },
                    pinned: node.pinned_position.is_some(),
                    members,
                    asks: snapshot
                        .pending_asks
                        .into_iter()
                        .map(|ask| Ask {
                            question: ask.question_id,
                            from: ask.asker,
                            prompt: ask.prompt,
                            choices: ask
                                .choices
                                .and_then(|choices| serde_json::from_value(choices).ok()),
                        })
                        .collect(),
                    shells: layout.drawer.shells,
                    linked_chat: snapshot.mission.linked_chat.map(Into::into),
                    phase: snapshot.phase.map(Into::into),
                    cwd: snapshot.mission.cwd,
                    checkout: mission_checkout,
                    removed_handles: snapshot.removed_handles,
                });
            }
        }
    }
    let mut pending_sessions = Vec::new();
    {
        let conn = core.db.get()?;
        for id in ids {
            if overview.sessions.contains_key(&id)
                || pending_sessions.iter().any(|(seen, _, _)| seen == &id)
            {
                continue;
            }
            let Some(row) = repo::session::get_row_tolerant(&conn, &id)? else {
                continue;
            };
            if row.archived_at.is_some() {
                continue;
            }
            let runtime = repo::session::effective_runtime(&conn, &id)?;
            let shell = runtime
                .as_deref()
                .and_then(crate::model::Runtime::parse)
                .is_some_and(crate::model::Runtime::is_shell);
            let kind = if shell {
                SessionKind::Shell
            } else if row.mission_id.is_some() {
                SessionKind::Agent
            } else {
                SessionKind::Chat
            };
            let handle = if row.mission_id.is_some() {
                overview
                    .missions
                    .iter()
                    .flat_map(|mission| &mission.members)
                    .find(|member| member.session == id)
                    .map(|member| member.handle.clone())
            } else {
                repo::session::get_direct(&conn, &id)?.and_then(|entry| entry.role_handle)
            };
            let runtime_key = runtime.as_deref().unwrap_or_default();
            let display_name = crate::runtimes::for_key(runtime_key)
                .catalog()
                .map(|catalog| catalog.display_name)
                .unwrap_or(runtime_key);
            let command = row
                .launch_definition
                .as_ref()
                .map(|definition| definition.command.as_str())
                .or(row.agent_command.as_deref())
                .unwrap_or_default();
            let default_label = runner_core::protocol::session_title::default_label(
                runtime_key,
                command,
                handle.as_deref(),
                display_name,
            );
            let live_title = shell
                .then(|| {
                    core.sessions
                        .terminal_model(&id)
                        .ok()
                        .map(|model| model.title())
                })
                .flatten();
            let title_pinned = row
                .title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty())
                .then_some(true);
            let persisted_live = row
                .live_title
                .as_deref()
                .filter(|_| row.mission_id.is_none());
            let live = if shell {
                live_title.as_deref().or(persisted_live)
            } else {
                persisted_live
            };
            let title = runner_core::protocol::session_title::preferred_title(
                row.title.as_deref(),
                live,
                None,
                runtime_key,
                row.cwd.as_deref(),
            )
            .unwrap_or_else(|| default_label.clone());
            let default_title = shell.then_some(default_label);
            let mut status = statuses
                .get(&id)
                .map(SessionStatus::from)
                .unwrap_or(SessionStatus {
                    startup_error: None,
                    codex_workspace_error: None,
                    status: Status::Idle,
                    reason: None,
                    unread: false,
                    error_acknowledged: false,
                    interrupted_since: None,
                });
            if shell {
                if !matches!(status.status.effective(), Status::Stopped | Status::Error) {
                    status.status = Status::Idle;
                }
                status.reason = None;
                status.unread = false;
                status.interrupted_since = None;
            }
            let known_setting = |value: Option<&str>| {
                value
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("default"))
                    .map(str::to_owned)
            };
            let model = (!shell)
                .then(|| {
                    known_setting(
                        row.launch_definition
                            .as_ref()
                            .and_then(|definition| definition.model.as_deref()),
                    )
                })
                .flatten();
            let effort = (!shell)
                .then(|| {
                    known_setting(
                        row.launch_definition
                            .as_ref()
                            .and_then(|definition| definition.effort.as_deref()),
                    )
                })
                .flatten();
            let role_handle = if row.mission_id.is_none() {
                handle
                    .as_deref()
                    .map(str::trim)
                    .filter(|handle| !handle.is_empty())
                    .map(str::to_owned)
            } else {
                None
            };
            let resumable = (!shell).then(|| {
                row.unsupported_launch_definition_version.is_none()
                    && row.agent_session_key.is_some()
                    && runtime.as_deref().is_some_and(|key| {
                        crate::runtimes::for_key(key).capabilities().supports_resume
                    })
            });
            let execution_target = row.execution_target();
            pending_sessions.push((
                id,
                row.project_id,
                Session {
                    kind,
                    title,
                    runtime: runtime.filter(|_| !shell),
                    role_handle,
                    model,
                    effort,
                    cwd: row.cwd,
                    status,
                    checkout: None,
                    resumable,
                    title_pinned,
                    default_title,
                    execution_target,
                },
            ));
        }
    }
    for (id, project_id, mut session) in pending_sessions {
        session.checkout = derive_overview_checkout(
            core,
            session.cwd.as_deref(),
            project_id.as_deref(),
            scan_deadline,
            &mut checkout_cache,
            &mut auto_base_cache,
        );
        overview.sessions.insert(id, session);
    }
    overview.sidebar = Some(
        nodes
            .iter()
            .filter_map(|node| {
                let (kind, id, parent) = match node.node_type {
                    repo::node::NodeType::Project => {
                        let project = overview
                            .projects
                            .iter()
                            .find(|project| node.ref_id.as_deref() == Some(&project.id))?;
                        (SidebarNodeKind::Project, project.id.clone(), None)
                    }
                    repo::node::NodeType::Tab => {
                        let tab = overview.tabs.iter().find(|tab| tab.id == node.id)?;
                        (SidebarNodeKind::Tab, tab.id.clone(), tab.project.clone())
                    }
                    repo::node::NodeType::Mission => {
                        let mission = overview
                            .missions
                            .iter()
                            .find(|mission| node.ref_id.as_deref() == Some(&mission.id))?;
                        (
                            SidebarNodeKind::Mission,
                            mission.id.clone(),
                            mission.project.clone(),
                        )
                    }
                };
                Some(SidebarNode {
                    kind,
                    id,
                    parent,
                    position: node.position,
                    pinned_position: node.pinned_position,
                })
            })
            .collect(),
    );
    if let (Some(cache), Some(generation)) = (mission_logs, build_generation) {
        cache.finish_build(generation, &active_missions);
    }
    Ok(overview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn overview_keeps_future_launch_versions_read_only_alongside_wsl_sessions() {
        let core = crate::test_support::test_core();
        let conn = core.db.get().unwrap();
        let target = runner_core::wsl_paths::ExecutionTarget::Wsl2 {
            distro: "Ubuntu".into(),
            user: "alice".into(),
        };
        for (position, id) in ["future", "wsl"].into_iter().enumerate() {
            let mut row = repo::session::SessionRowDb::new_running(id.into());
            row.status = crate::model::SessionStatus::Stopped;
            row.agent_runtime = Some("codex".into());
            row.agent_session_key = Some("key".into());
            let mut definition = crate::test_support::session_definition("codex", "codex");
            definition.execution_target = target.clone();
            row.launch_definition = Some(definition);
            repo::session::insert(&conn, &row).unwrap();
            repo::node::create_tab(
                &conn,
                None,
                "",
                position as i64,
                &serde_json::json!({"slots":[id]}).to_string(),
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE sessions SET launch_definition_json = ?1 WHERE id = 'future'",
            [r#"{"version":99}"#],
        )
        .unwrap();
        drop(conn);
        let ov = overview(&core).unwrap();
        assert_eq!(ov.sessions["future"].resumable, Some(false));
        assert_eq!(ov.sessions["wsl"].resumable, Some(true));
        assert_eq!(ov.sessions["wsl"].execution_target, target);
    }

    #[test]
    fn overview_session_titles_follow_the_latest_name() {
        let core = crate::test_support::test_core();
        let conn = core.db.get().unwrap();
        for (id, handle) in [("role-one", "planner"), ("role-two", "coder")] {
            crate::test_support::insert_test_role(&conn, id, handle, "pi", "pi");
        }
        let project = repo::project::create(&conn, "Project", Some("/tmp/titles")).unwrap();
        let parent = repo::node::ensure_project_node(&conn, &project.id).unwrap();
        let mut tabs = Vec::new();
        for (position, (id, role, runtime, command, title, live, expected)) in [
            ("one", Some("role-one"), "pi", "pi", None, "pi", "@planner"),
            (
                "two",
                Some("role-two"),
                "pi",
                "pi",
                None,
                "π - runner-biz-plan - titles",
                "runner-biz-plan",
            ),
            (
                "named",
                Some("role-two"),
                "pi",
                "pi",
                Some("Release prep"),
                "π - Injected prompt - titles",
                "Release prep",
            ),
            (
                "topic",
                None,
                "pi",
                "pi",
                None,
                "π - Fix the parser - titles",
                "Fix the parser",
            ),
            ("plain", None, "pi", "pi", None, "π - titles", "pi"),
            ("shell", None, "shell", "/bin/zsh", None, "", "zsh"),
            (
                "shell-live",
                None,
                "shell",
                "/bin/zsh",
                None,
                "⠋ /tmp/titles",
                "⠋ /tmp/titles",
            ),
            (
                "shell-named",
                None,
                "shell",
                "/bin/zsh",
                Some("Build logs"),
                "/tmp/titles",
                "Build logs",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let mut row = repo::session::SessionRowDb::new_running(id.into());
            row.status = crate::model::SessionStatus::Stopped;
            row.role_id = role.map(str::to_owned);
            row.agent_runtime = Some(runtime.into());
            row.agent_command = Some(command.into());
            row.cwd = Some("/tmp/titles".into());
            row.title = title.map(str::to_owned);
            row.live_title = Some(live.into());
            repo::session::insert(&conn, &row).unwrap();
            let node = repo::node::create_tab(
                &conn,
                Some(&parent.id),
                "",
                position as i64,
                &serde_json::json!({"slots":[id]}).to_string(),
            )
            .unwrap();
            if role.is_some() {
                repo::node::set_pinned(&conn, &node.id, true).unwrap();
            }
            tabs.push((id, node.id, expected));
        }
        drop(conn);
        let before = overview(&core).unwrap();
        for (id, tab, expected) in &tabs {
            assert_eq!(before.sessions[*id].title, *expected, "{id}");
            let tab = before.tabs.iter().find(|item| item.id == *tab).unwrap();
            assert!(tab.name.is_empty());
            assert_eq!(tab.project.as_deref(), Some(project.id.as_str()));
        }
        assert_eq!(before.tabs.iter().filter(|tab| tab.pinned).count(), 3);
        assert_eq!(before.sessions["shell"].runtime, None);
        assert_eq!(before.sessions["one"].runtime.as_deref(), Some("pi"));
        let conn = core.db.get().unwrap();
        assert_eq!(
            repo::session::set_live_title(&conn, "one", Some("New provider topic"), None).unwrap(),
            1
        );
        assert_eq!(
            repo::session::set_live_title(&conn, "named", Some("Agent rename"), None).unwrap(),
            1
        );
        repo::session::set_title(&conn, "two", Some("User session name")).unwrap();
        repo::node::rename(&conn, &tabs[0].1, "User tab name").unwrap();
        drop(conn);
        let after = overview(&core).unwrap();
        assert_eq!(after.sessions["one"].title, "New provider topic");
        assert_eq!(after.sessions["two"].title, "User session name");
        assert_eq!(after.sessions["named"].title, "Agent rename");
        assert_eq!(
            after
                .tabs
                .iter()
                .find(|tab| tab.id == tabs[0].1)
                .unwrap()
                .name,
            "User tab name"
        );
    }

    #[test]
    fn overview_reads_nodes_layout_status_and_unread_without_retaining_the_core() {
        let core = Arc::new(crate::test_support::test_core());
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "role", "coder", "codex", "codex");
        let project = repo::project::create(&conn, "Project", Some("/tmp/m5")).unwrap();
        let parent = repo::node::ensure_project_node(&conn, &project.id).unwrap();
        for id in ["a", "b"] {
            let mut row = repo::session::SessionRowDb::new_running(id.into());
            row.role_id = Some("role".into());
            row.agent_runtime = Some("codex".into());
            row.project_id = Some(project.id.clone());
            row.cwd = Some("/tmp/m5".into());
            row.title = Some(format!("Chat {id}"));
            repo::session::insert(&conn, &row).unwrap();
        }
        repo::session_attention::record_completion(&conn, "a", false, 100).unwrap();
        let node = repo::node::NodeRow { id: "tab".into(), parent_id: Some(parent.id), position: 0, node_type: repo::node::NodeType::Tab, name: Some("Split".into()), ref_id: None, layout: Some(serde_json::json!({"slots":["a","b"],"tree":{"kind":"split","id":"s1","orientation":"column","sizes":[30,70],"a":{"kind":"leaf","id":"p1","session_id":"a"},"b":{"kind":"leaf","id":"p2","session_id":"b"}}}).to_string()), pinned_position: Some(0), last_completed_at: None, last_viewed_at: None, created_at: chrono::Utc::now().to_rfc3339() };
        repo::node::upsert(&conn, &node).unwrap();
        drop(conn);
        let backend = DaemonCore::new(Arc::downgrade(&core));
        let overview = backend.overview().unwrap();
        assert_eq!(
            overview.projects,
            vec![Project {
                id: project.id.clone(),
                name: "Project".into()
            }]
        );
        assert_eq!(overview.tabs.len(), 1);
        assert_eq!(
            overview.tabs[0].project.as_deref(),
            Some(project.id.as_str())
        );
        assert!(overview.tabs[0].pinned);
        assert!(
            matches!(&overview.tabs[0].panes, Pane::Split { split: SplitDirection::Column, sizes, .. } if *sizes == [0.3,0.7])
        );
        assert_eq!(overview.sessions["a"].title, "Chat a");
        assert!(overview.sessions["a"].status.unread);
        assert!(!overview.sessions["b"].status.unread);
        assert_eq!(overview.sessions["a"].runtime.as_deref(), Some("codex"));
        let sidebar = overview.sidebar.as_ref().unwrap();
        assert!(sidebar.contains(&SidebarNode {
            kind: SidebarNodeKind::Project,
            id: project.id.clone(),
            parent: None,
            position: parent.position,
            pinned_position: None,
        }));
        assert!(sidebar.contains(&SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: node.id.clone(),
            parent: Some(project.id.clone()),
            position: node.position,
            pinned_position: Some(0),
        }));
        assert_eq!(Arc::strong_count(&core), 1);
        assert!(matches!(
            Arc::new(backend.clone()).attach("missing", 0, 1),
            Err(Failure(ErrorCode::NotFound, _, _))
        ));
        assert!(matches!(
            Arc::new(backend.clone()).attach("a", 0, 1),
            Err(Failure(ErrorCode::NotRunning, _, _))
        ));
        crate::ops::node::mark_direct_sessions_viewed(&core, &["a".into()]).unwrap();
        assert!(!backend.overview().unwrap().sessions["a"].status.unread);
        let moved = crate::ops::node::node_tab_upsert(&core, runner_core::protocol::node::NodeTabUpsertInput {
            id: ulid::Ulid::new().to_string(), parent_id: node.parent_id.clone(), name: "Moved".into(),
            layout: serde_json::json!({"slots":["a"],"tree":{"kind":"leaf","id":"p1","session_id":"a"}}).to_string(),
        }).unwrap();
        let after_move = backend.overview().unwrap();
        let source = after_move
            .tabs
            .iter()
            .find(|tab| tab.id == node.id)
            .unwrap();
        assert!(
            matches!(&source.panes, Pane::Split { a, b, .. } if **a == Pane::Leaf { session: None } && **b == Pane::Leaf { session: Some("b".into()) })
        );
        assert_eq!(
            after_move
                .tabs
                .iter()
                .find(|tab| tab.id == moved.id)
                .unwrap()
                .panes,
            Pane::Leaf {
                session: Some("a".into())
            }
        );
        let stored: serde_json::Value = serde_json::from_str(
            repo::node::get(&core.db.get().unwrap(), &node.id)
                .unwrap()
                .unwrap()
                .layout
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stored["tree"]["a"]["session_id"], "a");
        assert_eq!(stored["slots"][0], serde_json::Value::Null);
        core.db
            .get()
            .unwrap()
            .execute("UPDATE sessions SET status = 'stopped' WHERE id = 'a'", [])
            .unwrap();
        crate::ops::session::session_archive(&core, "a").unwrap();
        let after_archive = backend.overview().unwrap();
        assert!(!after_archive.sessions.contains_key("a"));
        assert!(
            matches!(&after_archive.tabs.iter().find(|tab| tab.id == node.id).unwrap().panes, Pane::Split { a, .. } if **a == Pane::Leaf { session: None })
        );
        drop(core);
        assert!(backend.overview().is_err());
    }

    #[test]
    fn overview_carries_the_host_palette_and_announces_its_changes() {
        let core = crate::test_support::test_core();
        let wire = runner_terminal::terminal::palette_to_wire;
        assert_eq!(
            overview(&core).unwrap().terminal_palette,
            Some(wire(runner_terminal::palette::RUNNER).into())
        );
        let mut events = core.events.subscribe();
        let light = wire(runner_terminal::palette::ROSE_PINE_DAWN);
        for _ in 0..2 {
            crate::session::manager::terminal::set_palette(&core, light.clone()).unwrap();
        }
        assert_eq!(
            overview(&core).unwrap().terminal_palette,
            Some(light.into())
        );
        let announced = std::iter::from_fn(|| events.try_recv().ok())
            .filter(|event| event.name == "terminal/palette")
            .count();
        assert_eq!(announced, 1);
    }
    #[test]
    fn legacy_layouts_keep_their_directions_and_saved_fractions() {
        for (preset, direction, count) in [
            ("single", SplitDirection::Row, 1),
            ("cols-2", SplitDirection::Row, 2),
            ("rows-2", SplitDirection::Column, 2),
            ("cols-3", SplitDirection::Row, 3),
            ("rows-3", SplitDirection::Column, 3),
            ("main-2", SplitDirection::Row, 3),
        ] {
            let mut layout: Layout = serde_json::from_value(serde_json::json!({"preset":preset,"slots":["a","b","c"],"sizes":{"cols-2:outer":[40,60]}})).unwrap();
            let pane = layout.pane();
            if count > 1 {
                assert!(matches!(&pane, Pane::Split { split, .. } if *split == direction));
            }
            if preset == "cols-2" {
                assert!(matches!(
                    pane,
                    Pane::Split {
                        sizes: [0.4, 0.6],
                        ..
                    }
                ));
            }
        }
    }
    #[test]
    fn overview_includes_mission_members_asks_and_drawer_shells() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core_in(temp.path().into());
        let conn = core.db.get().unwrap();
        let project = repo::project::create(&conn, "Mission project", Some("/tmp/m5")).unwrap();
        let now = chrono::Utc::now();
        crate::test_support::insert_test_role(
            &conn,
            "agent-role",
            "coder-template",
            "codex",
            "codex",
        );
        crate::test_support::insert_test_role(&conn, "shell-role", "shell", "shell", "zsh");
        repo::crew::insert(
            &conn,
            &repo::crew::CrewRow {
                id: "crew".into(),
                name: "Test crew".into(),
                system_prompt_addendum: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            "slot",
            "crew",
            "agent-role",
            "coder",
            0,
            true,
        );
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: "mission".into(),
                crew_id: Some("crew".into()),
                project_id: Some(project.id.clone()),
                title: "Test mission".into(),
                status: crate::model::MissionStatus::Running,
                goal_override: None,
                cwd: Some("/tmp/m5".into()),
                started_at: now,
                stopped_at: None,
                pinned_at: None,
                archived_at: None,
                linked_session_id: None,
                report_to_chat: true,
            },
        )
        .unwrap();
        let mut agent = repo::session::SessionRowDb::new_running("agent".into());
        agent.mission_id = Some("mission".into());
        agent.slot_id = Some("slot".into());
        agent.role_id = Some("agent-role".into());
        agent.agent_runtime = Some("codex".into());
        agent.live_title = Some("Injected role prompt topic".into());
        repo::session::insert(&conn, &agent).unwrap();
        let mut shell = repo::session::SessionRowDb::new_running("shell".into());
        shell.role_id = Some("shell-role".into());
        shell.agent_runtime = Some("shell".into());
        shell.agent_command = Some("/bin/zsh".into());
        repo::session::insert(&conn, &shell).unwrap();
        let mut node =
            repo::node::ensure_mission_node(&conn, "mission", Some(&project.id)).unwrap();
        node.position = 4;
        repo::node::upsert(&conn, &node).unwrap();
        repo::node::set_pinned(&conn, &node.id, true).unwrap();
        repo::mission::set_pinned_at(&conn, "mission", Some(now)).unwrap();
        repo::node::set_layout(&conn, &node.id, r#"{"drawer":{"shells":["shell"]}}"#).unwrap();
        let mission_dir = runner_core::event_log::mission_dir(temp.path(), Some("crew"), "mission");
        let roster = crate::ops::mission::roster::snapshot(
            repo::crew::get(&conn, "crew").unwrap().as_ref(),
            &crate::ops::slot::list(&conn, "crew").unwrap(),
        );
        crate::ops::mission::roster::write(&mission_dir, &roster).unwrap();
        let log = runner_core::event_log::EventLog::open(&mission_dir).unwrap();
        let ask = log.append(runner_core::model::EventDraft::signal(Some("crew"), "mission", "coder", "ask", serde_json::json!({"prompt":"Proceed?","choices":["yes","no"],"on_behalf_of":"coder"}))).unwrap();
        drop(conn);
        let overview = overview(&core).unwrap();
        assert_eq!(overview.missions.len(), 1);
        let mission = &overview.missions[0];
        assert_eq!(mission.crew, "Test crew");
        assert_eq!(mission.state, MissionState::Running);
        assert_eq!(
            mission.members,
            vec![Member {
                handle: "coder".into(),
                session: "agent".into(),
                lead: false
            }]
        );
        assert_eq!(
            mission.asks,
            vec![Ask {
                question: ask.id,
                from: "coder".into(),
                prompt: "Proceed?".into(),
                choices: Some(vec!["yes".into(), "no".into()])
            }]
        );
        assert_eq!(mission.shells, ["shell"]);
        assert_eq!(overview.sessions["agent"].kind, SessionKind::Agent);
        assert_eq!(overview.sessions["agent"].title, "@coder");
        assert_eq!(overview.sessions["shell"].kind, SessionKind::Shell);
        assert_eq!(overview.sessions["shell"].title, "zsh");
        assert_eq!(overview.sessions["shell"].runtime, None);
        let stored_node = repo::node::get(&core.db.get().unwrap(), &node.id)
            .unwrap()
            .unwrap();
        assert!(overview.sidebar.as_ref().unwrap().contains(&SidebarNode {
            kind: SidebarNodeKind::Mission,
            id: "mission".into(),
            parent: Some(project.id.clone()),
            position: stored_node.position,
            pinned_position: stored_node.pinned_position,
        }));
        assert_eq!(stored_node.position, 4);
        assert_eq!(stored_node.pinned_position, Some(0));
        assert!(overview.tabs.is_empty());
    }

    #[test]
    fn input_and_mark_viewed_clear_running_codex_unread_and_subsequent_completion_sets_it_again() {
        use runner_core::companion::ActionRequest;
        use std::sync::Arc;
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let session_ids = ["s1".to_owned()];
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command) VALUES ('s1', 'running', 'codex', 'codex')",
                [],
            )
            .unwrap();
            let layout = serde_json::json!({"preset": "single", "slots": ["s1"], "sizes": {}});
            repo::node::create_tab(&conn, None, "chat", 0, &layout.to_string()).unwrap();
        }
        let events_iface: Arc<dyn crate::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("s1", (80, 24), &core.db, &events_iface)
            .unwrap();
        core.sessions
            .browser_resize("s1", 1, "Runner", 80, 24, 0, 0, true, false, &core.db)
            .unwrap();
        core.sessions.test_attach_live("s1", "");
        let input_rx = core.sessions.record_terminal_input("s1");

        let events = core.session_events();
        core.sessions.publish_direct_activity(
            "s1",
            crate::session::manager::SessionActivityState::Busy,
            crate::session::state::StatusSource::Test,
            &events,
        );
        core.sessions.arm_completion("s1");
        core.sessions.publish_direct_activity(
            "s1",
            crate::session::manager::SessionActivityState::Idle,
            crate::session::state::StatusSource::Test,
            &events,
        );
        assert!(core.sessions.agent_status("s1").unread_since.is_some());
        assert!(
            repo::session_attention::any_unread(&core.db.get().unwrap(), &session_ids).unwrap()
        );

        let backend = DaemonCore::new(Arc::downgrade(&core));
        assert!(backend.statuses().unwrap()["s1"].unread);
        assert!(overview(&core).unwrap().sessions["s1"].status.unread);

        backend.input("s1", 1, b"follow up prompt\r").unwrap();
        assert_eq!(
            input_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"follow up prompt\r"
        );
        assert!(core.sessions.agent_status("s1").unread_since.is_none());
        assert!(
            !repo::session_attention::any_unread(&core.db.get().unwrap(), &session_ids).unwrap()
        );
        assert!(!backend.statuses().unwrap()["s1"].unread);
        assert!(!overview(&core).unwrap().sessions["s1"].status.unread);

        core.sessions.publish_direct_activity(
            "s1",
            crate::session::manager::SessionActivityState::Busy,
            crate::session::state::StatusSource::Test,
            &events,
        );
        core.sessions.arm_completion("s1");
        core.sessions.publish_direct_activity(
            "s1",
            crate::session::manager::SessionActivityState::Idle,
            crate::session::state::StatusSource::Test,
            &events,
        );
        assert!(core.sessions.agent_status("s1").unread_since.is_some());
        assert!(
            repo::session_attention::any_unread(&core.db.get().unwrap(), &session_ids).unwrap()
        );
        assert!(backend.statuses().unwrap()["s1"].unread);

        backend
            .action(ActionRequest::MarkViewed {
                id: 1,
                session: "s1".into(),
            })
            .unwrap();
        assert!(core.sessions.agent_status("s1").unread_since.is_none());
        assert!(
            !repo::session_attention::any_unread(&core.db.get().unwrap(), &session_ids).unwrap()
        );
        assert!(!backend.statuses().unwrap()["s1"].unread);
        assert!(!overview(&core).unwrap().sessions["s1"].status.unread);

        core.sessions.drain_terminal_workers();
    }

    #[test]
    fn overview_includes_session_and_mission_checkouts_and_tracks_git_switch() {
        use std::process::Command;

        let git = |dir: &std::path::Path, args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };

        let temp = tempfile::Builder::new()
            .prefix("1213-m2-comp-core-")
            .tempdir()
            .unwrap();
        let origin = temp.path().join("origin.git");
        let main_repo = temp.path().join("repo");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "--bare", "-q"]);
        std::fs::create_dir_all(&main_repo).unwrap();
        git(&main_repo, &["init", "-q", "-b", "main"]);
        std::fs::write(main_repo.join("README.md"), "base\n").unwrap();
        git(&main_repo, &["add", "-A"]);
        git(&main_repo, &["commit", "-q", "-m", "init"]);
        git(
            &main_repo,
            &["remote", "add", "origin", &origin.to_string_lossy()],
        );
        git(&main_repo, &["push", "-q", "-u", "origin", "main"]);
        git(&main_repo, &["remote", "set-head", "origin", "main"]);

        let core = std::sync::Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let wt = main_repo.join(".worktrees/feat-alpha");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/alpha",
                &wt.to_string_lossy(),
            ],
        );
        git(&wt, &["branch", "feat/beta"]);

        let conn = core.db.get().unwrap();
        let now = chrono::Utc::now();
        let project =
            repo::project::create(&conn, "Repo", Some(&main_repo.to_string_lossy())).unwrap();
        crate::test_support::insert_test_role(&conn, "role", "coder", "codex", "codex");
        repo::crew::insert(
            &conn,
            &repo::crew::CrewRow {
                id: "crew".into(),
                name: "Duo".into(),
                system_prompt_addendum: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
        crate::test_support::insert_test_slot(&conn, "sl", "crew", "role", "coder", 0, true);
        let wt_str = runner_core::app_paths::normalize_checkout_path(&wt)
            .to_string_lossy()
            .into_owned();
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: "m-wt".into(),
                crew_id: Some("crew".into()),
                project_id: Some(project.id.clone()),
                title: "Worktree mission".into(),
                status: crate::model::MissionStatus::Completed,
                goal_override: None,
                cwd: Some(wt_str.clone()),
                started_at: now,
                stopped_at: Some(now),
                pinned_at: None,
                archived_at: None,
                linked_session_id: None,
                report_to_chat: true,
            },
        )
        .unwrap();
        let mut s = repo::session::SessionRowDb::new_running("s-wt".into());
        s.status = crate::model::SessionStatus::Stopped;
        s.role_id = Some("role".into());
        s.agent_runtime = Some("codex".into());
        s.project_id = Some(project.id.clone());
        s.cwd = Some(wt_str.clone());
        s.title = Some("Chat".into());
        repo::session::insert(&conn, &s).unwrap();
        let project_node = repo::node::ensure_project_node(&conn, &project.id).unwrap();
        let layout = serde_json::json!({"preset": "single", "slots": ["s-wt"], "sizes": {}});
        repo::node::create_tab(
            &conn,
            Some(&project_node.id),
            "chat",
            0,
            &layout.to_string(),
        )
        .unwrap();
        repo::node::ensure_mission_node(&conn, "m-wt", Some(&project.id)).unwrap();
        drop(conn);

        let ov = overview(&core).unwrap();
        let mission = ov.missions.iter().find(|m| m.id == "m-wt").unwrap();
        assert_eq!(mission.cwd.as_deref(), Some(wt_str.as_str()));
        match mission.checkout.as_ref().unwrap() {
            Checkout::Git {
                kind,
                managed,
                branch,
                missing,
                auto_base,
                ..
            } => {
                assert_eq!(*kind, CheckoutKind::Linked);
                assert!(*managed);
                assert_eq!(branch.as_deref(), Some("feat/alpha"));
                assert!(!*missing);
                assert_eq!(auto_base.as_deref(), Some("origin/main"));
            }
            other => panic!("expected git checkout, got {other:?}"),
        }
        assert_eq!(ov.sessions["s-wt"].checkout, mission.checkout);

        git(&wt, &["switch", "-q", "feat/beta"]);
        let ov2 = overview(&core).unwrap();
        let mission2 = ov2.missions.iter().find(|m| m.id == "m-wt").unwrap();
        assert!(matches!(
            mission2.checkout.as_ref(),
            Some(Checkout::Git { branch: Some(b), .. }) if b == "feat/beta"
        ));
    }

    #[test]
    fn overview_sessions_carry_launch_definition_model_and_effort() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core_in(temp.path().into());
        let conn = core.db.get().unwrap();
        let now = chrono::Utc::now();
        crate::test_support::insert_test_role(&conn, "r-codex", "reviewer", "codex", "codex");
        crate::test_support::insert_test_role(&conn, "r-pi", "qa", "pi", "pi");
        crate::test_support::insert_test_role(&conn, "r-shell", "shell", "shell", "/bin/sh");
        repo::crew::insert(
            &conn,
            &repo::crew::CrewRow {
                id: "crew-rt".into(),
                name: "Mixed".into(),
                system_prompt_addendum: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
        crate::test_support::insert_test_slot(
            &conn, "sl-rev", "crew-rt", "r-codex", "reviewer", 0, false,
        );
        crate::test_support::insert_test_slot(&conn, "sl-qa", "crew-rt", "r-pi", "qa", 1, false);
        crate::test_support::insert_test_slot(
            &conn,
            "sl-def-model",
            "crew-rt",
            "r-codex",
            "def-model",
            2,
            false,
        );
        crate::test_support::insert_test_slot(
            &conn,
            "sl-def-effort",
            "crew-rt",
            "r-codex",
            "def-effort",
            3,
            false,
        );
        crate::test_support::insert_test_slot(
            &conn, "sl-sh", "crew-rt", "r-shell", "shell", 4, false,
        );
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: "m-rt".into(),
                crew_id: Some("crew-rt".into()),
                project_id: None,
                title: "Mixed runtimes".into(),
                status: crate::model::MissionStatus::Running,
                goal_override: None,
                cwd: Some("/tmp".into()),
                started_at: now,
                stopped_at: None,
                pinned_at: None,
                archived_at: None,
                linked_session_id: None,
                report_to_chat: true,
            },
        )
        .unwrap();
        for (id, role_id, slot_id, runtime, model, effort) in [
            (
                "s-rev",
                "r-codex",
                "sl-rev",
                "codex",
                Some("gpt-6-astra"),
                Some("xhigh"),
            ),
            ("s-qa", "r-pi", "sl-qa", "pi", Some("deepseek-chat"), None),
            (
                "s-def-model",
                "r-codex",
                "sl-def-model",
                "codex",
                Some(" default "),
                Some("high"),
            ),
            (
                "s-def-effort",
                "r-codex",
                "sl-def-effort",
                "codex",
                Some("gpt-6-astra"),
                Some("DEFAULT"),
            ),
            (
                "s-sh",
                "r-shell",
                "sl-sh",
                "shell",
                Some("ignored"),
                Some("high"),
            ),
        ] {
            let mut s = repo::session::SessionRowDb::new_running(id.into());
            s.mission_id = Some("m-rt".into());
            s.role_id = Some(role_id.into());
            s.slot_id = Some(slot_id.into());
            s.agent_runtime = Some(runtime.into());
            let mut def = crate::test_support::session_definition(runtime, runtime);
            def.model = model.map(str::to_owned);
            def.effort = effort.map(str::to_owned);
            s.launch_definition = Some(def);
            repo::session::insert(&conn, &s).unwrap();
        }
        repo::node::ensure_mission_node(&conn, "m-rt", None).unwrap();
        drop(conn);

        let ov = overview(&core).unwrap();
        assert_eq!(ov.sessions["s-rev"].runtime.as_deref(), Some("codex"));
        assert_eq!(ov.sessions["s-rev"].model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(ov.sessions["s-rev"].effort.as_deref(), Some("xhigh"));
        assert_eq!(ov.sessions["s-qa"].runtime.as_deref(), Some("pi"));
        assert_eq!(ov.sessions["s-qa"].model.as_deref(), Some("deepseek-chat"));
        assert_eq!(ov.sessions["s-qa"].effort, None);
        assert_eq!(ov.sessions["s-def-model"].model, None);
        assert_eq!(ov.sessions["s-def-model"].effort.as_deref(), Some("high"));
        assert_eq!(
            ov.sessions["s-def-effort"].model.as_deref(),
            Some("gpt-6-astra")
        );
        assert_eq!(ov.sessions["s-def-effort"].effort, None);
        assert_eq!(ov.sessions["s-sh"].kind, SessionKind::Shell);
        assert_eq!(ov.sessions["s-sh"].runtime, None);
        assert_eq!(ov.sessions["s-sh"].model, None);
        assert_eq!(ov.sessions["s-sh"].effort, None);
        assert_eq!(ov.sessions["s-rev"].role_handle, None);
    }

    #[test]
    fn overview_carries_role_handle_for_direct_role_chats_even_after_rename() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core_in(dir.path().into());
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(
            &conn,
            "r-arch",
            "architect",
            "claude-code",
            "claude",
        );
        crate::test_support::insert_test_role(&conn, "r-shell", "shell-ops", "shell", "/bin/sh");

        let mut role_chat = repo::session::SessionRowDb::new_running("s-role".into());
        role_chat.role_id = Some("r-arch".into());
        role_chat.title = Some("Renamed design thread".into());
        role_chat.agent_runtime = Some("claude-code".into());
        role_chat.launch_definition = Some(crate::test_support::session_definition(
            "claude-code",
            "claude",
        ));
        repo::session::insert(&conn, &role_chat).unwrap();

        let mut plain_chat = repo::session::SessionRowDb::new_running("s-plain".into());
        plain_chat.title = Some("Plain chat".into());
        plain_chat.agent_runtime = Some("codex".into());
        plain_chat.launch_definition =
            Some(crate::test_support::session_definition("codex", "codex"));
        repo::session::insert(&conn, &plain_chat).unwrap();

        let mut role_shell = repo::session::SessionRowDb::new_running("s-role-shell".into());
        role_shell.role_id = Some("r-shell".into());
        role_shell.title = Some("Ops shell".into());
        role_shell.agent_runtime = Some("shell".into());
        role_shell.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/sh"));
        repo::session::insert(&conn, &role_shell).unwrap();

        let mut shell = repo::session::SessionRowDb::new_running("s-shell".into());
        shell.agent_runtime = Some("shell".into());
        shell.launch_definition = Some(crate::test_support::session_definition("shell", "/bin/sh"));
        repo::session::insert(&conn, &shell).unwrap();

        for (id, name, idx) in [
            ("s-role", "Renamed design thread", 0),
            ("s-plain", "Plain chat", 1),
            ("s-role-shell", "Ops shell", 2),
            ("s-shell", "Shell", 3),
        ] {
            let layout = serde_json::json!({
                "preset": "single",
                "slots": [id],
                "sizes": {},
            })
            .to_string();
            repo::node::create_tab(&conn, None, name, idx, &layout).unwrap();
        }
        drop(conn);

        let ov = overview(&core).unwrap();
        assert_eq!(ov.sessions["s-role"].title, "Renamed design thread");
        assert_eq!(
            ov.sessions["s-role"].role_handle.as_deref(),
            Some("architect")
        );
        assert_eq!(ov.sessions["s-plain"].role_handle, None);
        assert_eq!(ov.sessions["s-role-shell"].kind, SessionKind::Shell);
        assert_eq!(
            ov.sessions["s-role-shell"].role_handle.as_deref(),
            Some("shell-ops")
        );
        assert_eq!(ov.sessions["s-shell"].kind, SessionKind::Shell);
        assert_eq!(ov.sessions["s-shell"].role_handle, None);
    }

    #[test]
    fn overview_maps_running_shells_to_idle_and_reports_live_terminal_titles() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core_in(dir.path().into());
        let events: Arc<dyn crate::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        let conn = core.db.get().unwrap();

        let mut running = repo::session::SessionRowDb::new_running("s-live".into());
        running.agent_runtime = Some("shell".into());
        running.agent_command = Some("/bin/zsh".into());
        running.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/zsh"));
        repo::session::insert(&conn, &running).unwrap();
        crate::repo::session_attention::record_completion(&conn, "s-live", false, 42).unwrap();

        let mut pinned = repo::session::SessionRowDb::new_running("s-pinned".into());
        pinned.agent_runtime = Some("shell".into());
        pinned.agent_command = Some("/bin/zsh".into());
        pinned.title = Some("Logs".into());
        pinned.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/zsh"));
        repo::session::insert(&conn, &pinned).unwrap();

        let mut crashed = repo::session::SessionRowDb::new_running("s-crashed".into());
        crashed.status = crate::model::SessionStatus::Crashed;
        crashed.stopped_at = Some(chrono::Utc::now());
        crashed.agent_runtime = Some("shell".into());
        crashed.agent_command = Some("/bin/zsh".into());
        crashed.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/zsh"));
        repo::session::insert(&conn, &crashed).unwrap();

        for (id, idx) in [("s-live", 0), ("s-pinned", 1), ("s-crashed", 2)] {
            repo::node::create_tab(
                &conn,
                None,
                "",
                idx,
                &serde_json::json!({"preset": "single", "slots": [id], "sizes": {}}).to_string(),
            )
            .unwrap();
        }
        drop(conn);

        for id in ["s-live", "s-pinned"] {
            core.sessions
                .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                .unwrap();
        }
        // Inject raw animating OSC 2 title + OSC 7501 working/approval + Busy activity.
        let live_model = core.sessions.terminal_model("s-live").unwrap();
        live_model.feed_output(1, b"\x1b]2;\xe2\xa0\x8b Fix OSC 133 | runner\x1b\\");
        live_model.flush_events();
        let pinned_model = core.sessions.terminal_model("s-pinned").unwrap();
        pinned_model.feed_output(1, b"\x1b]2;newsboat\x1b\\");
        pinned_model.flush_events();
        core.sessions.note_forwarder_transition(
            "s-live",
            crate::session::runtime::SessionActivityState::Busy,
            crate::session::state::StatusSource::Forwarder,
        );

        let ov = overview(&core).unwrap();
        let live = &ov.sessions["s-live"];
        assert_eq!(live.kind, SessionKind::Shell);
        assert_eq!(live.title, "⠋ Fix OSC 133 | runner");
        assert_eq!(live.title_pinned, None);
        assert_eq!(live.default_title.as_deref(), Some("zsh"));
        assert_eq!(live.status.status, Status::Idle);
        assert_eq!(live.status.reason, None);
        assert!(!live.status.unread);

        let named = &ov.sessions["s-pinned"];
        assert_eq!(named.title, "Logs");
        assert_eq!(named.title_pinned, Some(true));
        assert_eq!(named.default_title.as_deref(), Some("zsh"));

        let crashed_entry = &ov.sessions["s-crashed"];
        assert_eq!(crashed_entry.status.status, Status::Error);

        // Empty OSC 2 clears back to the shell binary default.
        live_model.feed_output(2, b"\x1b]2;\x1b\\");
        live_model.flush_events();
        let ov_after = overview(&core).unwrap();
        assert_eq!(ov_after.sessions["s-live"].title, "zsh");
    }

    fn seed_cached_mission_fixture(
        core: &Arc<AppCore>,
        mission_id: &str,
        crew_id: &str,
        agent_session_id: &str,
    ) -> std::path::PathBuf {
        let conn = core.db.get().unwrap();
        let now = chrono::Utc::now();
        if repo::role::get(&conn, "r-coder").unwrap().is_none() {
            crate::test_support::insert_test_role(&conn, "r-coder", "coder", "codex", "codex");
        }
        if repo::crew::get(&conn, crew_id).unwrap().is_none() {
            repo::crew::insert(
                &conn,
                &repo::crew::CrewRow {
                    id: crew_id.into(),
                    name: "Crew".into(),
                    system_prompt_addendum: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
            crate::test_support::insert_test_slot(
                &conn,
                &format!("slot-{crew_id}"),
                crew_id,
                "r-coder",
                "coder",
                0,
                true,
            );
        }
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: mission_id.into(),
                crew_id: Some(crew_id.into()),
                project_id: None,
                title: format!("Mission {mission_id}"),
                status: crate::model::MissionStatus::Running,
                goal_override: None,
                cwd: None,
                started_at: now,
                stopped_at: None,
                pinned_at: None,
                archived_at: None,
                linked_session_id: None,
                report_to_chat: true,
            },
        )
        .unwrap();
        let mut agent = repo::session::SessionRowDb::new_running(agent_session_id.into());
        agent.mission_id = Some(mission_id.into());
        agent.slot_id = Some(format!("slot-{crew_id}"));
        agent.role_id = Some("r-coder".into());
        agent.agent_runtime = Some("codex".into());
        repo::session::insert(&conn, &agent).unwrap();
        repo::node::ensure_mission_node(&conn, mission_id, None).unwrap();
        runner_core::event_log::mission_dir(&core.app_data_dir, Some(crew_id), mission_id)
    }

    fn append_event_line(events_path: &std::path::Path, event: &runner_core::model::Event) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(events_path)
            .unwrap();
        let mut line = serde_json::to_vec(event).unwrap();
        line.push(b'\n');
        file.write_all(&line).unwrap();
        file.flush().unwrap();
    }

    fn assert_cached_matches_fresh_mission_status(
        core: &AppCore,
        mission_id: &str,
        cache: &crate::ops::mission::feed::MissionLogCache,
    ) -> runner_core::protocol::MissionStatusSnapshot {
        let cached =
            crate::ops::mission::feed::mission_status_cached(core, mission_id, cache).unwrap();
        let fresh = crate::ops::mission::feed::mission_status(core, mission_id).unwrap();
        assert_eq!(
            serde_json::to_value(&cached).unwrap(),
            serde_json::to_value(&fresh).unwrap(),
            "cached mission_status must equal fresh mission_status field by field"
        );
        cached
    }

    #[test]
    fn feed_and_status_validate_asks_against_full_history_and_recovered_roster() {
        use crate::ops::mission::{mission_signal_impl, roster};
        use runner_core::{EventDraft, EventLog};
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let dir = seed_cached_mission_fixture(&core, "m", "c", "agent");
        let log = EventLog::open(&dir).unwrap();
        let backend = DaemonCore::new(Arc::downgrade(&core));
        let status =
            || assert_cached_matches_fresh_mission_status(&core, "m", backend.mission_logs());
        let signal = |from: &str, kind: &str, payload| {
            log.append(EventDraft::signal(Some("c"), "m", from, kind, payload))
                .unwrap()
                .id
        };
        let ask = |from: &str| signal(from, "ask", json!({"prompt":"Go?","question_id":"spoof"}));
        let coder = ask("coder");
        assert_eq!(status().pending_ask_count, 1);
        let mission = status().mission;
        let mut file = roster::load(&core.db.get().unwrap(), &core.app_data_dir, &mission)
            .unwrap()
            .file;
        file.slots[0].handle = "router".into();
        roster::write(&dir, &file).unwrap();
        let router = ask("router");
        assert_eq!(status().pending_ask_count, 0);
        file.slots[0].handle = "coder".into();
        roster::write(&dir, &file).unwrap();
        assert_eq!(status().pending_ask_count, 1);
        std::fs::remove_file(dir.join("roster.json")).unwrap();
        assert_eq!(status().pending_ask_count, 1);
        assert!(dir.join("roster.json").exists());

        let removed = ask("removed");
        let early = ask("new");
        signal("human", "role_joined", json!({"handle":"new"}));
        let valid = ask("new");
        let unknown = ask("other");
        let forged = signal(
            "coder",
            "respond",
            json!({"question_id":valid,"choice":"no"}),
        );
        for _ in 8..500 {
            signal("coder", "inbox_read", json!({}));
        }
        signal("human", "role_removed", json!({"handle":"removed"}));
        signal("human", "role_removed", json!({"handle":"new"}));
        let late = ask("new");
        let first = backend.updates("m", 0).unwrap();
        assert!(first.more);
        let mut updates = first.entries;
        updates.extend(backend.updates("m", first.cursor).unwrap().entries);
        assert_eq!(status().pending_ask_count, 3);
        let respond = |id: &str| {
            crate::daemon::block_on(mission_signal_impl(
                &core,
                runner_core::protocol::PostSignalInput {
                    mission_id: "m".into(),
                    from: None,
                    signal_type: "respond".into(),
                    payload: json!({"question_id":id,"choice":"yes","note":" Friday "}),
                },
            ))
        };
        for id in [&early, &late, &unknown, &router] {
            assert!(respond(id).is_err());
        }
        let response = respond(&valid).unwrap();
        assert_eq!(status().pending_ask_count, 2);
        let mut copy = EventDraft::message(Some("c"), "m", "human", Some("new".into()), "answer");
        copy.payload["question_id"] = valid.clone().into();
        let copy = log.append(copy).unwrap().id;
        signal("coder", "session_status", json!({"state":"idle"}));
        let page = backend
            .feed_page(FeedRequest {
                id: 1,
                mission: "m".into(),
                limit: 500,
                before: None,
                include_all: false,
            })
            .unwrap();
        for entries in [&updates, &page.entries] {
            let row = |id: &str| entries.iter().find(|row| row.id == id).unwrap();
            for id in [&early, &late, &unknown, &router, &forged] {
                assert!(matches!(row(id).content, FeedContent::Signal { .. }));
            }
            for (id, from) in [(&coder, "coder"), (&removed, "removed"), (&valid, "new")] {
                assert_eq!(row(id).from, from);
                assert!(
                    matches!(&row(id).content, FeedContent::Ask { question, .. } if question == id)
                );
            }
            assert!(entries.iter().all(|entry| {
                entry.id != copy
                    && !matches!(&entry.content, FeedContent::Signal { signal, .. }
                    if signal == "session_status" || signal == "inbox_read")
            }));
        }
        assert!(
            matches!(&page.entries[0].content, FeedContent::Answer { note: Some(note), text, .. }
            if note == "Friday" && text == "yes")
        );
        assert_eq!(page.entries[0].id, response.id);
    }

    #[test]
    fn question_pages_and_live_updates_share_host_validation() {
        use runner_core::{EventDraft, EventLog};
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let dir = seed_cached_mission_fixture(&core, "m", "c", "agent");
        let log = EventLog::open(&dir).unwrap();
        let host = DaemonCore::new(Arc::downgrade(&core));
        let signal = |from: &str, kind: &str, payload| {
            log.append(EventDraft::signal(Some("c"), "m", from, kind, payload))
                .unwrap()
                .id
        };
        let page = |before| {
            host.feed_page(FeedRequest {
                id: 1,
                mission: "m".into(),
                limit: 1,
                before,
                include_all: false,
            })
            .unwrap()
        };
        let a = signal(
            "coder",
            "ask",
            json!({"prompt":"Go?", "reason":"unrelated"}),
        );
        let cursor = log.size().unwrap();
        let dismiss = || {
            host.action(ActionRequest::DismissQuestion {
                id: 2,
                mission: "m".into(),
                question: a.clone(),
            })
        };
        dismiss().unwrap();
        assert!(dismiss().is_err());
        assert!(host
            .answer_question(AnswerRequest {
                id: 3,
                mission: "m".into(),
                question: a.clone(),
                text: "yes".into(),
                note: None,
            })
            .is_err());
        let newest = page(None);
        assert!(
            matches!(&newest.entries[0].content, FeedContent::QuestionUpdate {
                question, status: QuestionUpdateStatus::Dismissed,
                asker: Some(asker), prompt: Some(prompt), ..
            } if question == &a && asker == "coder" && prompt == "Go?")
        );
        assert_eq!(host.updates("m", cursor).unwrap().entries, newest.entries);
        assert!(matches!(
            page(newest.before).entries[0].content,
            FeedContent::Ask {
                reason: None,
                outcome: Some(QuestionOutcome::Dismissed),
                ..
            }
        ));
        host.action(ActionRequest::ReopenQuestion {
            id: 4,
            mission: "m".into(),
            question: a.clone(),
        })
        .unwrap();
        let b = signal(
            "coder",
            "ask",
            json!({"prompt":"Other?","replaces":a,"reason":" new "}),
        );
        let offset = log.size().unwrap();
        for (from, kind) in [
            ("human", "respond"),
            ("human", "dismiss_question"),
            ("human", "reopen_question"),
            ("coder", "withdraw_question"),
            ("coder", "ask"),
        ] {
            signal(
                from,
                kind,
                json!({"question_id":a,"replaces":a,"reason":"late"}),
            );
        }
        let rejected = host.updates("m", offset).unwrap();
        assert_eq!(rejected.entries.len(), 5);
        assert!(rejected
            .entries
            .iter()
            .all(|entry| matches!(entry.content, FeedContent::Signal { .. })));
        signal(
            "coder",
            "withdraw_question",
            json!({"question_id":b,"reason":" done "}),
        );
        let all = host.updates("m", 0).unwrap().entries;
        assert!(
            matches!(&all.iter().find(|r| r.id == a).unwrap().content, FeedContent::Ask {
                outcome: Some(QuestionOutcome::Replaced { replacement, reason }), ..
            } if replacement == &b && reason == "new")
        );
        assert!(
            matches!(&all.iter().find(|r| r.id == b).unwrap().content, FeedContent::Ask {
                replaces: Some(old), reason: Some(reason),
                outcome: Some(QuestionOutcome::Withdrawn { reason: why }), ..
            } if old == &a && reason == "new" && why == "done")
        );
    }

    #[test]
    fn feed_goal_cost_includes_escaping_and_preserves_paging_progress() {
        use runner_core::{EventDraft, EventLog};
        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let dir = seed_cached_mission_fixture(&core, "m", "c", "agent");
        let log = EventLog::open(&dir).unwrap();
        let backend = DaemonCore::new(Arc::downgrade(&core));
        let page = |before| {
            backend
                .feed_page(FeedRequest {
                    id: 1,
                    mission: "m".into(),
                    limit: 500,
                    before,
                    include_all: false,
                })
                .unwrap()
        };
        let set = |text: &str| {
            core.db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET goal_override = ?1 WHERE id='m'",
                    [text],
                )
                .unwrap()
        };
        assert!(page(None).goal.is_none());
        set("  \n");
        assert!(page(None).goal.is_none());
        let goal = "\u{1}".repeat(8192);
        set(&goal);
        let ids = [10_000, 10_000, 10_000, 18_000].map(|size| {
            log.append(EventDraft::message(
                Some("c"),
                "m",
                "coder",
                None,
                "x".repeat(size),
            ))
            .unwrap()
            .id
        });
        let mut next = page(None);
        assert_eq!(next.goal.as_ref(), Some(&goal));
        assert_eq!(next.before.as_ref(), Some(&ids[2]));
        assert_eq!(next.entries.len(), 2);
        assert!(matches!(
            next.entries[1].content,
            FeedContent::Message { .. }
        ));
        assert!(
            matches!(&next.entries[0].content, FeedContent::Signal { signal, .. } if signal == "feedEntryTooLarge")
        );
        let mut seen = Vec::new();
        let mut pages = 0;
        loop {
            pages += 1;
            assert!(serde_json::to_vec(&next).unwrap().len() <= 64 * 1024);
            assert!(!next.entries.is_empty());
            seen.extend(next.entries.into_iter().map(|e| e.id));
            let Some(before) = next.before else {
                break;
            };
            next = page(Some(before));
            assert!(next.goal.is_none());
        }
        assert_eq!(pages, 2);
        seen.reverse();
        assert_eq!(seen, ids);

        set(&goal.repeat(2));
        let historical = page(None);
        assert!(historical.goal.is_none());
        assert_eq!(historical.entries.len(), ids.len());
        assert!(serde_json::to_vec(&historical).unwrap().len() <= 64 * 1024);
    }

    #[test]
    fn mission_log_cache_rebuilds_10002_events_with_zero_opens_and_field_parity() {
        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let mission_dir = seed_cached_mission_fixture(&core, "m-rich", "crew-rich", "agent-rich");
        let conn = core.db.get().unwrap();
        let mut chat = repo::session::SessionRowDb::new_running("chat-1".into());
        chat.agent_runtime = Some("codex".into());
        chat.agent_command = Some("codex".into());
        repo::session::insert(&conn, &chat).unwrap();
        let mut shell = repo::session::SessionRowDb::new_running("shell-1".into());
        shell.agent_runtime = Some("shell".into());
        shell.agent_command = Some("/bin/zsh".into());
        shell.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/zsh"));
        repo::session::insert(&conn, &shell).unwrap();
        let chat_tab = repo::node::create_tab(
            &conn,
            None,
            "",
            0,
            &serde_json::json!({"preset":"single","slots":["chat-1"],"sizes":{}}).to_string(),
        )
        .unwrap();
        repo::node::create_tab(
            &conn,
            None,
            "",
            1,
            &serde_json::json!({"preset":"single","slots":["shell-1"],"sizes":{}}).to_string(),
        )
        .unwrap();
        let mission_node = repo::node::find_by_ref(&conn, repo::node::NodeType::Mission, "m-rich")
            .unwrap()
            .unwrap();
        drop(conn);

        let events: Arc<dyn crate::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("shell-1", (80, 24), &core.db, &events)
            .unwrap();

        let log = runner_core::event_log::EventLog::open(&mission_dir).unwrap();
        let now = chrono::Utc::now();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "system",
            "mission_start",
            serde_json::json!({
                "title": "Mission m-rich",
                "started_by": { "session_id": "chat-1", "title": "Starter chat" }
            }),
        ))
        .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "human",
            "mission_goal",
            serde_json::json!({"text": "big mission"}),
        ))
        .unwrap();
        let answered_q = log
            .append(runner_core::model::EventDraft::signal(
                Some("crew-rich"),
                "m-rich",
                "coder",
                "ask",
                serde_json::json!({
                    "prompt": "answered?",
                    "choices": ["yes", "no"],
                    "on_behalf_of": "coder"
                }),
            ))
            .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "human",
            "respond",
            serde_json::json!({"question_id": answered_q.id, "choice": "yes"}),
        ))
        .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "coder",
            "ask",
            serde_json::json!({
                "prompt": "ship?",
                "choices": ["yes", "no"],
                "on_behalf_of": "coder"
            }),
        ))
        .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "coder",
            "session_status",
            serde_json::json!({"state": "idle", "source": "forwarder"}),
        ))
        .unwrap();
        for w in 0..7 {
            log.append(runner_core::model::EventDraft::signal(
                Some("crew-rich"),
                "m-rich",
                "router",
                "mission_warning",
                serde_json::json!({"message": format!("warn-{w}")}),
            ))
            .unwrap();
        }
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "human",
            "role_removed",
            serde_json::json!({"handle": "old-role"}),
        ))
        .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "coder",
            "role_removed",
            serde_json::json!({"handle": "spoofed"}),
        ))
        .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-rich"),
            "m-rich",
            "coder",
            runner_core::SignalKind::SessionInterrupted.as_str(),
            serde_json::json!({"at": now.to_rfc3339()}),
        ))
        .unwrap();
        // Seed remaining messages up to 10,002 valid events plus one malformed line.
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(log.path())
                .unwrap();
            file.write_all(b"{not valid json\n").unwrap();
            let mut buf = Vec::with_capacity(10_000 * 180);
            for i in 18..10_002 {
                let event = runner_core::model::Event {
                    id: ulid::Ulid::new().to_string(),
                    ts: now,
                    crew_id: Some("crew-rich".into()),
                    mission_id: "m-rich".into(),
                    kind: runner_core::model::EventKind::Message,
                    from: "coder".into(),
                    to: runner_core::model::Recipients::new(vec!["reviewer".into()]),
                    signal_type: None,
                    payload: serde_json::json!({"text": format!("message {i}")}),
                };
                serde_json::to_writer(&mut buf, &event).unwrap();
                buf.push(b'\n');
            }
            file.write_all(&buf).unwrap();
            file.flush().unwrap();
        }

        let backend = DaemonCore::new(Arc::downgrade(&core));
        let (_guard, mut opens) =
            crate::ops::mission::LogOpenStageProbeGuard::install(mission_dir.clone());
        let first = backend.overview().unwrap();
        assert_eq!(first.missions.len(), 1);
        assert_eq!(first.missions[0].asks.len(), 1);
        assert!(opens.try_recv().is_ok(), "first overview opens mission log");
        assert!(opens.try_recv().is_err());

        // 1. Live shell title change (OSC 2 -> terminal/metadata-changed path).
        let shell_model = core.sessions.terminal_model("shell-1").unwrap();
        shell_model.feed_output(1, b"\x1b]2;htop\x1b\\");
        shell_model.flush_events();
        let rebuilt = backend.overview().unwrap();
        assert_eq!(rebuilt.sessions["shell-1"].title, "htop");
        assert!(
            opens.try_recv().is_err(),
            "shell title change must not reopen unchanged mission log"
        );

        // 2. Agent live title change.
        repo::session::set_live_title(&core.db.get().unwrap(), "chat-1", Some("Agent topic"), None)
            .unwrap();
        let rebuilt = backend.overview().unwrap();
        assert_eq!(rebuilt.sessions["chat-1"].title, "Agent topic");
        assert!(
            opens.try_recv().is_err(),
            "agent title change must not reopen unchanged mission log"
        );

        // 3. Manual rename (session and tab).
        {
            let conn = core.db.get().unwrap();
            repo::session::set_title(&conn, "chat-1", Some("Manual chat")).unwrap();
            repo::node::rename(&conn, &chat_tab.id, "Manual tab").unwrap();
        }
        let rebuilt = backend.overview().unwrap();
        assert_eq!(rebuilt.sessions["chat-1"].title, "Manual chat");
        assert_eq!(
            rebuilt
                .tabs
                .iter()
                .find(|t| t.id == chat_tab.id)
                .unwrap()
                .name,
            "Manual tab"
        );
        assert!(
            opens.try_recv().is_err(),
            "manual rename must not reopen unchanged mission log"
        );

        // 4. Pin change on tab and mission.
        {
            let conn = core.db.get().unwrap();
            repo::node::set_pinned(&conn, &chat_tab.id, true).unwrap();
            repo::node::set_pinned(&conn, &mission_node.id, true).unwrap();
        }
        let rebuilt = backend.overview().unwrap();
        assert!(
            rebuilt
                .tabs
                .iter()
                .find(|t| t.id == chat_tab.id)
                .unwrap()
                .pinned
        );
        assert!(rebuilt.missions[0].pinned);
        assert!(
            opens.try_recv().is_err(),
            "pin change must not reopen unchanged mission log"
        );

        // Full field-by-field parity against fresh mission_status.
        let cached = crate::ops::mission::feed::mission_status_cached(
            &core,
            "m-rich",
            backend.mission_logs(),
        )
        .unwrap();
        assert!(
            opens.try_recv().is_err(),
            "cached mission_status must not open unchanged log"
        );
        let fresh = crate::ops::mission::feed::mission_status(&core, "m-rich").unwrap();
        assert!(
            opens.try_recv().is_ok(),
            "fresh mission_status opens the log once"
        );
        assert_eq!(
            serde_json::to_value(&cached).unwrap(),
            serde_json::to_value(&fresh).unwrap()
        );
        assert_eq!(
            cached.started_by.as_ref().map(|s| s.title.as_str()),
            Some("Starter chat")
        );
        assert_eq!(cached.pending_ask_count, 1);
        assert_eq!(cached.recent_warnings.len(), 5);
        assert_eq!(cached.removed_handles, vec!["old-role".to_string()]);
        assert_eq!(cached.skipped_event_count, 1);
        assert_eq!(
            cached.latest_session_status_by_handle["coder"].state,
            "interrupted"
        );
        assert!(cached.last_event_id.is_some());
        assert!(cached.last_event_offset.is_some());
    }

    #[test]
    fn mission_log_cache_detects_direct_appends_mid_read_race_truncate_replace_and_unreadable() {
        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let mission_dir = seed_cached_mission_fixture(&core, "m1", "crew1", "agent-1");
        let log = runner_core::event_log::EventLog::open(&mission_dir).unwrap();
        let events_path = log.path().to_path_buf();
        let now = chrono::Utc::now();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew1"),
            "m1",
            "system",
            "mission_start",
            serde_json::json!({"title": "Mission m1"}),
        ))
        .unwrap();

        let backend = DaemonCore::new(Arc::downgrade(&core));
        let (_guard, mut opens) =
            crate::ops::mission::LogOpenStageProbeGuard::install(mission_dir.clone());
        let _ = backend.overview().unwrap();
        assert!(opens.try_recv().is_ok());
        assert!(backend.mission_logs().contains("m1"));

        // 1. Direct file appends without emitting event/appended: post, ask, answer, interruption.
        let post_ev = runner_core::model::Event {
            id: ulid::Ulid::new().to_string(),
            ts: now,
            crew_id: Some("crew1".into()),
            mission_id: "m1".into(),
            kind: runner_core::model::EventKind::Message,
            from: "coder".into(),
            to: runner_core::model::Recipients::default(),
            signal_type: None,
            payload: serde_json::json!({"text": "external CLI post"}),
        };
        append_event_line(&events_path, &post_ev);
        let _ = backend.overview().unwrap();
        assert!(
            opens.try_recv().is_ok(),
            "direct post append must reread log"
        );
        let snap = assert_cached_matches_fresh_mission_status(&core, "m1", backend.mission_logs());
        assert_eq!(snap.last_event_id.as_deref(), Some(post_ev.id.as_str()));
        while opens.try_recv().is_ok() {}

        let q_id = ulid::Ulid::new().to_string();
        append_event_line(
            &events_path,
            &runner_core::model::Event {
                id: q_id.clone(),
                ts: now,
                crew_id: Some("crew1".into()),
                mission_id: "m1".into(),
                kind: runner_core::model::EventKind::Signal,
                from: "coder".into(),
                to: runner_core::model::Recipients::default(),
                signal_type: Some(runner_core::SignalKind::Ask.into()),
                payload: serde_json::json!({
                    "prompt": "continue?",
                    "on_behalf_of": "coder"
                }),
            },
        );
        let ov = backend.overview().unwrap();
        assert!(
            opens.try_recv().is_ok(),
            "direct ask append must reread log"
        );
        assert_eq!(ov.missions[0].asks.len(), 1);
        assert_cached_matches_fresh_mission_status(&core, "m1", backend.mission_logs());
        while opens.try_recv().is_ok() {}

        append_event_line(
            &events_path,
            &runner_core::model::Event {
                id: ulid::Ulid::new().to_string(),
                ts: now,
                crew_id: Some("crew1".into()),
                mission_id: "m1".into(),
                kind: runner_core::model::EventKind::Signal,
                from: "human".into(),
                to: runner_core::model::Recipients::default(),
                signal_type: Some(runner_core::model::SignalType::new("respond")),
                payload: serde_json::json!({"question_id": q_id, "answer": "yes"}),
            },
        );
        let ov = backend.overview().unwrap();
        assert!(
            opens.try_recv().is_ok(),
            "direct answer append must reread log"
        );
        assert!(ov.missions[0].asks.is_empty());
        assert_cached_matches_fresh_mission_status(&core, "m1", backend.mission_logs());
        while opens.try_recv().is_ok() {}

        append_event_line(
            &events_path,
            &runner_core::model::Event {
                id: ulid::Ulid::new().to_string(),
                ts: now,
                crew_id: Some("crew1".into()),
                mission_id: "m1".into(),
                kind: runner_core::model::EventKind::Signal,
                from: "coder".into(),
                to: runner_core::model::Recipients::default(),
                signal_type: Some(runner_core::model::SignalType::new(
                    runner_core::SignalKind::SessionInterrupted.as_str(),
                )),
                payload: serde_json::json!({"at": now.to_rfc3339()}),
            },
        );
        let _ = backend.overview().unwrap();
        assert!(
            opens.try_recv().is_ok(),
            "direct interruption append must reread log"
        );
        let snap = assert_cached_matches_fresh_mission_status(&core, "m1", backend.mission_logs());
        assert_eq!(
            snap.latest_session_status_by_handle["coder"].state,
            "interrupted"
        );
        while opens.try_recv().is_ok() {}

        // 2. Append between the before-stamp and the end of a read leaves the mission uncached.
        let trigger_ev = runner_core::model::Event {
            id: ulid::Ulid::new().to_string(),
            ts: now,
            crew_id: Some("crew1".into()),
            mission_id: "m1".into(),
            kind: runner_core::model::EventKind::Message,
            from: "coder".into(),
            to: runner_core::model::Recipients::default(),
            signal_type: None,
            payload: serde_json::json!({"text": "trigger miss"}),
        };
        append_event_line(&events_path, &trigger_ev);
        let raced_ev = runner_core::model::Event {
            id: ulid::Ulid::new().to_string(),
            ts: now,
            crew_id: Some("crew1".into()),
            mission_id: "m1".into(),
            kind: runner_core::model::EventKind::Message,
            from: "coder".into(),
            to: runner_core::model::Recipients::default(),
            signal_type: None,
            payload: serde_json::json!({"text": "raced during read"}),
        };
        let raced_clone = raced_ev.clone();
        backend
            .mission_logs()
            .set_after_read_hook(move |_mission_id, path| {
                append_event_line(path, &raced_clone);
            });
        let _ = backend.overview().unwrap();
        assert!(opens.try_recv().is_ok());
        assert!(
            !backend.mission_logs().contains("m1"),
            "an append during a read must leave the mission uncached"
        );
        let _ = backend.overview().unwrap();
        assert!(
            opens.try_recv().is_ok(),
            "next build after mid-read append must reread the log"
        );
        assert!(backend.mission_logs().contains("m1"));
        let snap = assert_cached_matches_fresh_mission_status(&core, "m1", backend.mission_logs());
        assert_eq!(snap.last_event_id.as_deref(), Some(raced_ev.id.as_str()));
        while opens.try_recv().is_ok() {}

        // 3. Truncate the log.
        let first_line = std::fs::read_to_string(&events_path)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_owned();
        std::fs::write(&events_path, format!("{first_line}\n")).unwrap();
        let _ = backend.overview().unwrap();
        assert!(opens.try_recv().is_ok(), "truncated log must reread");
        assert_cached_matches_fresh_mission_status(&core, "m1", backend.mission_logs());
        while opens.try_recv().is_ok() {}

        // 4. Replace the log via temp file + rename with identical byte length.
        let replaced_ev = runner_core::model::Event {
            id: ulid::Ulid::new().to_string(),
            ts: now,
            crew_id: Some("crew1".into()),
            mission_id: "m1".into(),
            kind: runner_core::model::EventKind::Message,
            from: "coder".into(),
            to: runner_core::model::Recipients::default(),
            signal_type: None,
            payload: serde_json::json!({"text": "aaaa"}),
        };
        let mut line_a = serde_json::to_vec(&replaced_ev).unwrap();
        line_a.push(b'\n');
        std::fs::write(&events_path, &line_a).unwrap();
        let _ = backend.overview().unwrap();
        while opens.try_recv().is_ok() {}

        let replaced_ev_b = runner_core::model::Event {
            id: ulid::Ulid::new().to_string(),
            payload: serde_json::json!({"text": "bbbb"}),
            ..replaced_ev
        };
        let mut line_b = serde_json::to_vec(&replaced_ev_b).unwrap();
        line_b.push(b'\n');
        assert_eq!(line_a.len(), line_b.len());
        let tmp_path = mission_dir.join("events.ndjson.tmp");
        std::fs::write(&tmp_path, &line_b).unwrap();
        std::fs::rename(&tmp_path, &events_path).unwrap();
        let _ = backend.overview().unwrap();
        assert!(
            opens.try_recv().is_ok(),
            "same-length replaced log must reread"
        );
        let snap = assert_cached_matches_fresh_mission_status(&core, "m1", backend.mission_logs());
        assert_eq!(
            snap.last_event_id.as_deref(),
            Some(replaced_ev_b.id.as_str())
        );
        while opens.try_recv().is_ok() {}

        // 5. Unreadable / invalid log path returns error and drops cache entry.
        std::fs::remove_file(&events_path).unwrap();
        std::fs::create_dir(&events_path).unwrap();
        assert!(crate::ops::mission::feed::mission_status_cached(
            &core,
            "m1",
            backend.mission_logs()
        )
        .is_err());
        assert!(crate::ops::mission::feed::mission_status(&core, "m1").is_err());
        assert!(
            !backend.mission_logs().contains("m1"),
            "failed read must evict cached mission entry"
        );
    }

    #[test]
    fn mission_log_cache_reflects_db_only_member_status_and_interrupted_overlay_without_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let mission_dir = seed_cached_mission_fixture(&core, "m-db", "crew-db", "agent-db");
        let log = runner_core::event_log::EventLog::open(&mission_dir).unwrap();
        let now = chrono::Utc::now();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-db"),
            "m-db",
            "system",
            "mission_start",
            serde_json::json!({"title": "Mission m-db"}),
        ))
        .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-db"),
            "m-db",
            "coder",
            "session_status",
            serde_json::json!({"state": "idle"}),
        ))
        .unwrap();
        log.append(runner_core::model::EventDraft::signal(
            Some("crew-db"),
            "m-db",
            "coder",
            runner_core::SignalKind::SessionInterrupted.as_str(),
            serde_json::json!({"at": now.to_rfc3339()}),
        ))
        .unwrap();

        let backend = DaemonCore::new(Arc::downgrade(&core));
        let (_guard, mut opens) = crate::ops::mission::LogOpenStageProbeGuard::install(mission_dir);
        let _ = backend.overview().unwrap();
        assert!(opens.try_recv().is_ok());

        // Initially Running: interrupted overlay is active.
        let running =
            crate::ops::mission::feed::mission_status_cached(&core, "m-db", backend.mission_logs())
                .unwrap();
        assert!(opens.try_recv().is_err());
        assert_eq!(
            running.latest_session_status_by_handle["coder"].state,
            "interrupted"
        );
        assert_eq!(running.live_session_count, 1);

        // Transition DB session Running -> Stopped -> Crashed -> Running + rename mission in DB,
        // with zero log appends.
        for (status, expected_state, expected_live, expected_stopped, expected_crashed, title) in [
            ("stopped", "idle", 0usize, 1usize, 0usize, "Mission stopped"),
            ("crashed", "idle", 0, 0, 1, "Mission crashed"),
            ("running", "interrupted", 1, 0, 0, "Mission running again"),
        ] {
            {
                let conn = core.db.get().unwrap();
                conn.execute(
                    "UPDATE sessions SET status = ?1 WHERE id = 'agent-db'",
                    rusqlite::params![status],
                )
                .unwrap();
                conn.execute(
                    "UPDATE missions SET title = ?1 WHERE id = 'm-db'",
                    rusqlite::params![title],
                )
                .unwrap();
            }
            let ov = backend.overview().unwrap();
            assert!(
                opens.try_recv().is_err(),
                "DB-only session/mission update must not reopen unchanged mission log"
            );
            assert_eq!(ov.missions[0].title, title);
            let cached = crate::ops::mission::feed::mission_status_cached(
                &core,
                "m-db",
                backend.mission_logs(),
            )
            .unwrap();
            assert!(opens.try_recv().is_err());
            assert_eq!(
                cached.latest_session_status_by_handle["coder"].state,
                expected_state
            );
            assert_eq!(cached.live_session_count, expected_live);
            assert_eq!(cached.stopped_session_count, expected_stopped);
            assert_eq!(cached.crashed_session_count, expected_crashed);
            let fresh = crate::ops::mission::feed::mission_status(&core, "m-db").unwrap();
            assert!(opens.try_recv().is_ok());
            assert_eq!(
                serde_json::to_value(&cached).unwrap(),
                serde_json::to_value(&fresh).unwrap()
            );
        }
    }

    #[test]
    fn mission_log_cache_overlapping_builds_keep_eviction_and_new_mission() {
        // Part A: Build A pauses in set_after_read_hook on a cache miss for stopped mission X ->
        // archive X without appending, add Y, and complete Build B -> Build A resumes with an
        // unchanged stamp for X. X must stay absent and Y must stay cached with zero opens on the
        // next rebuild.
        {
            let temp = tempfile::tempdir().unwrap();
            let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
            let x_dir = seed_cached_mission_fixture(&core, "m-x", "crew-x", "agent-x");
            {
                let conn = core.db.get().unwrap();
                let now = chrono::Utc::now().to_rfc3339();
                conn.execute(
                    "UPDATE missions SET status = 'completed', stopped_at = ?1 WHERE id = 'm-x'",
                    rusqlite::params![now],
                )
                .unwrap();
                conn.execute(
                    "UPDATE sessions SET status = 'stopped' WHERE id = 'agent-x'",
                    [],
                )
                .unwrap();
                let mut chat = repo::session::SessionRowDb::new_running("chat-1".into());
                chat.agent_runtime = Some("codex".into());
                chat.agent_command = Some("codex".into());
                repo::session::insert(&conn, &chat).unwrap();
                repo::node::create_tab(
                    &conn,
                    None,
                    "",
                    0,
                    &serde_json::json!({"preset": "single", "slots": ["chat-1"], "sizes": {}})
                        .to_string(),
                )
                .unwrap();
            }
            let x_log = runner_core::event_log::EventLog::open(&x_dir).unwrap();
            x_log
                .append(runner_core::model::EventDraft::signal(
                    Some("crew-x"),
                    "m-x",
                    "system",
                    "mission_start",
                    serde_json::json!({"title": "Mission m-x"}),
                ))
                .unwrap();
            let x_len_before = std::fs::metadata(x_log.path()).unwrap().len();

            let backend = Arc::new(DaemonCore::new(Arc::downgrade(&core)));
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            backend
                .mission_logs()
                .set_after_read_hook(move |mission_id, _path| {
                    assert_eq!(mission_id, "m-x");
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                });

            let backend_a = backend.clone();
            let build_a = std::thread::spawn(move || backend_a.overview().unwrap());
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("build A must pause after reading m-x log");

            // Archive stopped X without appending to its log, then create new mission Y.
            {
                let mut conn = core.db.get().unwrap();
                crate::ops::mission::stop(&mut conn, &core.app_data_dir, "m-x").unwrap();
            }
            assert_eq!(
                std::fs::metadata(x_log.path()).unwrap().len(),
                x_len_before,
                "archiving a stopped mission must not append to its log"
            );

            let y_dir = seed_cached_mission_fixture(&core, "m-y", "crew-y", "agent-y");
            let y_log = runner_core::event_log::EventLog::open(&y_dir).unwrap();
            y_log
                .append(runner_core::model::EventDraft::signal(
                    Some("crew-y"),
                    "m-y",
                    "system",
                    "mission_start",
                    serde_json::json!({"title": "Mission m-y"}),
                ))
                .unwrap();
            let (_guard_y, mut y_opens) =
                crate::ops::mission::LogOpenStageProbeGuard::install(y_dir);

            // Complete Build B while Build A is still paused.
            let ov_b = backend.overview().unwrap();
            assert_eq!(
                ov_b.missions
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["m-y"]
            );
            assert!(y_opens.try_recv().is_ok(), "build B opens m-y log once");
            assert!(y_opens.try_recv().is_err());
            assert!(!backend.mission_logs().contains("m-x"));
            assert!(backend.mission_logs().contains("m-y"));

            // Release Build A: it must not reinsert archived X or prune Y.
            release_tx.send(()).unwrap();
            let _ov_a = build_a.join().unwrap();
            assert!(
                !backend.mission_logs().contains("m-x"),
                "stale build A must not reinsert archived mission X"
            );
            assert!(
                backend.mission_logs().contains("m-y"),
                "stale build A must not prune newly cached mission Y"
            );

            // Next title-change rebuild must serve Y from cache with zero log opens.
            repo::session::set_live_title(
                &core.db.get().unwrap(),
                "chat-1",
                Some("Updated after overlap"),
                None,
            )
            .unwrap();
            let ov_next = backend.overview().unwrap();
            assert_eq!(ov_next.sessions["chat-1"].title, "Updated after overlap");
            assert_eq!(
                ov_next
                    .missions
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["m-y"]
            );
            assert!(
                y_opens.try_recv().is_err(),
                "next rebuild must reuse cached m-y with zero log opens"
            );
            assert!(!backend.mission_logs().contains("m-x"));
            assert!(backend.mission_logs().contains("m-y"));
        }

        // Part B: Reverse finish order — Build B caches Y before Build A finishes, then older
        // Build A calls finish_build first and newer Build B calls finish_build second.
        {
            let temp = tempfile::tempdir().unwrap();
            let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
            let x_dir = seed_cached_mission_fixture(&core, "m-x", "crew-x", "agent-x");
            let x_log = runner_core::event_log::EventLog::open(&x_dir).unwrap();
            x_log
                .append(runner_core::model::EventDraft::signal(
                    Some("crew-x"),
                    "m-x",
                    "system",
                    "mission_start",
                    serde_json::json!({"title": "Mission m-x"}),
                ))
                .unwrap();

            let backend = DaemonCore::new(Arc::downgrade(&core));
            let cache = backend.mission_logs();
            let gen_a = cache.begin_build();
            let _ = crate::ops::mission::feed::mission_status_cached_for_build(
                &core, "m-x", cache, gen_a,
            )
            .unwrap();
            assert!(cache.contains("m-x"));

            let y_dir = seed_cached_mission_fixture(&core, "m-y", "crew-y", "agent-y");
            let y_log = runner_core::event_log::EventLog::open(&y_dir).unwrap();
            y_log
                .append(runner_core::model::EventDraft::signal(
                    Some("crew-y"),
                    "m-y",
                    "system",
                    "mission_start",
                    serde_json::json!({"title": "Mission m-y"}),
                ))
                .unwrap();
            let (_guard_y, mut y_opens) =
                crate::ops::mission::LogOpenStageProbeGuard::install(y_dir);

            let gen_b = cache.begin_build();
            let _ = crate::ops::mission::feed::mission_status_cached_for_build(
                &core, "m-y", cache, gen_b,
            )
            .unwrap();
            assert!(y_opens.try_recv().is_ok());

            // Older Build A finishes pruning first: must NOT evict newer Build B's Y.
            cache.finish_build(gen_a, &std::collections::HashSet::from(["m-x".to_owned()]));
            assert!(
                cache.contains("m-y"),
                "older build finish_build must not evict mission cached by newer build"
            );

            // Newer Build B finishes pruning second: evicts X and keeps Y.
            cache.finish_build(gen_b, &std::collections::HashSet::from(["m-y".to_owned()]));
            assert!(!cache.contains("m-x"));
            assert!(cache.contains("m-y"));

            // Subsequent build hits Y with zero opens.
            let gen_c = cache.begin_build();
            let _ = crate::ops::mission::feed::mission_status_cached_for_build(
                &core, "m-y", cache, gen_c,
            )
            .unwrap();
            assert!(y_opens.try_recv().is_err());
        }
    }

    #[test]
    fn answer_question_with_note_records_condition_and_rejects_blank_or_stale() {
        use runner_core::{EventDraft, EventLog};
        use serde_json::json;

        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(crate::test_support::test_core_in(temp.path().into()));
        let dir = seed_cached_mission_fixture(&core, "m", "c", "agent");
        let log = EventLog::open(&dir).unwrap();
        let host = DaemonCore::new(Arc::downgrade(&core));

        let ask1 = log
            .append(EventDraft::signal(
                Some("c"),
                "m",
                "coder",
                "ask",
                json!({"prompt": "First?", "choices": ["Yes", "No"]}),
            ))
            .unwrap()
            .id;
        let ask2 = log
            .append(EventDraft::signal(
                Some("c"),
                "m",
                "coder",
                "ask",
                json!({"prompt": "Second?", "choices": ["A", "B"]}),
            ))
            .unwrap()
            .id;

        // Blank note is refused with BadRequest without resolving the question.
        let blank_err = host
            .answer_question(AnswerRequest {
                id: 1,
                mission: "m".into(),
                question: ask1.clone(),
                text: "Yes".into(),
                note: Some("   \n\t ".into()),
            })
            .unwrap_err();
        assert_eq!(blank_err.0, ErrorCode::BadRequest);
        assert_eq!(
            crate::ops::mission::feed::mission_status(&core, "m")
                .unwrap()
                .pending_ask_count,
            2
        );

        // Trimmed note is recorded alongside the choice in a single respond signal.
        host.answer_question(AnswerRequest {
            id: 2,
            mission: "m".into(),
            question: ask1.clone(),
            text: "Yes".into(),
            note: Some("  Use the development profile only. \n".into()),
        })
        .unwrap();

        // Answering the already-answered question again fails and NEVER redirects to ask2.
        assert!(host
            .answer_question(AnswerRequest {
                id: 3,
                mission: "m".into(),
                question: ask1.clone(),
                text: "No".into(),
                note: Some("Should not land".into()),
            })
            .is_err());

        let status = crate::ops::mission::feed::mission_status(&core, "m").unwrap();
        assert_eq!(status.pending_ask_count, 1);
        assert_eq!(status.pending_asks[0].question_id, ask2);

        // Append routine/failed status, inbox_read, and an answer copy message to test feed_page.
        let _ = log.append(EventDraft::signal(
            Some("c"),
            "m",
            "coder",
            "session_status",
            json!({"state": "busy"}),
        ));
        let _ = log.append(EventDraft::signal(
            Some("c"),
            "m",
            "coder",
            "session_status",
            json!({"state": "idle", "status": {"lifecycle": "error"}}),
        ));
        let _ = log.append(EventDraft::signal(
            Some("c"),
            "m",
            "coder",
            "inbox_read",
            json!({"through_id": ask1}),
        ));
        let mut copy = EventDraft::message(
            Some("c"),
            "m",
            "human",
            Some("coder".into()),
            "Answer to \"First?\": Yes — Use the development profile only.",
        );
        copy.payload["question_id"] = json!(ask1);
        let copy_id = log.append(copy).unwrap().id;

        // Default feed_page and live updates() preserve desktop/phone filtering.
        let default_page = host
            .feed_page(FeedRequest {
                id: 4,
                mission: "m".into(),
                before: None,
                limit: 50,
                include_all: false,
            })
            .unwrap();
        let updates = host.updates("m", 0).unwrap().entries;
        for entries in [&default_page.entries, &updates] {
            assert!(entries.iter().all(|e| e.id != copy_id));
            assert!(entries.iter().all(|e| !matches!(
                &e.content,
                FeedContent::Signal { signal, .. }
                    if signal == "session_status" || signal == "inbox_read"
            )));
            assert!(entries.iter().any(|e| matches!(
                &e.content,
                FeedContent::Answer {
                    question,
                    text,
                    note: Some(note),
                } if question == &ask1
                    && text == "Yes"
                    && note == "Use the development profile only."
            )));
        }

        // Opt-in include_all: true returns status, inbox_read, and answer copies with question id.
        let full_page = host
            .feed_page(FeedRequest {
                id: 5,
                mission: "m".into(),
                before: None,
                limit: 50,
                include_all: true,
            })
            .unwrap();
        assert!(full_page.entries.iter().any(|e| {
            e.id == copy_id
                && matches!(
                    &e.content,
                    FeedContent::Message {
                        question: Some(q),
                        ..
                    } if q == &ask1
                )
        }));
        assert_eq!(
            full_page
                .entries
                .iter()
                .filter(|e| matches!(
                    &e.content,
                    FeedContent::Signal { signal, .. } if signal == "session_status"
                ))
                .count(),
            2
        );
        assert_eq!(
            full_page
                .entries
                .iter()
                .filter(|e| matches!(
                    &e.content,
                    FeedContent::Signal { signal, .. } if signal == "inbox_read"
                ))
                .count(),
            1
        );
    }
}

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use gpui::{div, prelude::*, px, rems, svg, AnyElement, FontWeight, MouseButton, Window};
use runner_core::app_paths::{checkout_path_lookup_key, same_normalized_checkout_path};
use runner_core::companion::{Overview, WorktreeArchiveCandidate, WorktreeArchiveSessionTarget};
use runner_core::protocol::files::WorktreeKind;
use runner_core::protocol::worktree::WorktreeCheckout;

use super::archive::linked_missions_for_local_chats;
use crate::app_store::AppStore;
use crate::surfaces::front_page::FrontPageClient;
use crate::surfaces::panes::{
    RemoteArchivePreviewState, RemoteArchivePreviewStatus, TerminalCloseConfirm,
    TerminalCloseTarget,
};
use crate::{theme, App, Context, NativeRoot};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WorktreeRemoveState {
    Checking,
    Clean { checked: bool },
    Dirty { uncommitted: usize },
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorktreeRemoveOption {
    pub(crate) main_checkout: PathBuf,
    pub(crate) top: PathBuf,
    pub(crate) branch: String,
    pub(crate) expected_branch: Option<String>,
    pub(crate) expected_commit: Option<String>,
    pub(crate) display_path: String,
    pub(crate) state: WorktreeRemoveState,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorktreeToRemove {
    pub(crate) main_checkout: PathBuf,
    pub(crate) top: PathBuf,
    pub(crate) branch: String,
    pub(crate) expected_branch: Option<String>,
    pub(crate) expected_commit: Option<String>,
}

#[derive(Clone)]
pub(crate) struct RemoteArchiveCleanup {
    pub(crate) client: FrontPageClient,
    pub(crate) expected_sessions: Vec<String>,
    pub(crate) expected_linked_missions: Vec<String>,
    pub(crate) worktrees: Vec<WorktreeToRemove>,
}

type RemoteRowIdentity = (String, String, Option<String>, Option<String>);

fn remote_row_identity(opt: &WorktreeRemoveOption) -> RemoteRowIdentity {
    (
        opt.main_checkout.to_string_lossy().into_owned(),
        opt.top.to_string_lossy().into_owned(),
        opt.expected_branch.clone(),
        opt.expected_commit.clone(),
    )
}

fn remote_row_signature(opt: &WorktreeRemoveOption) -> (RemoteRowIdentity, u8, usize) {
    let (kind, count) = match opt.state {
        WorktreeRemoveState::Checking => (0, 0),
        WorktreeRemoveState::Clean { .. } => (1, 0),
        WorktreeRemoveState::Dirty { uncommitted } => (2, uncommitted),
        WorktreeRemoveState::Unavailable => (3, 0),
    };
    (remote_row_identity(opt), kind, count)
}

pub(crate) fn format_remote_worktree_display_path(main_checkout: &str, path: &str) -> String {
    let sep = if crate::surfaces::remote_client::model::looks_like_windows_path(main_checkout)
        || crate::surfaces::remote_client::model::looks_like_windows_path(path)
    {
        '\\'
    } else {
        '/'
    };
    fn last_segment(raw: &str) -> Option<&str> {
        raw.trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .find(|segment| !segment.is_empty())
    }
    let wt_folder = last_segment(path).unwrap_or("worktree");
    match last_segment(main_checkout) {
        Some(repo) => format!("{repo}{sep}.worktrees{sep}{wt_folder}"),
        None => format!(".worktrees{sep}{wt_folder}"),
    }
}

pub(crate) fn remote_worktree_options_from_preview(
    candidates: &[WorktreeArchiveCandidate],
    unchecked: &HashSet<RemoteRowIdentity>,
) -> Vec<WorktreeRemoveOption> {
    candidates
        .iter()
        .map(|candidate| {
            let label = match (&candidate.branch, &candidate.commit) {
                (Some(branch), _) if !branch.is_empty() => branch.clone(),
                (_, Some(commit)) if !commit.is_empty() => {
                    let short: String = commit.chars().take(7).collect();
                    crate::i18n::tf("changes.detached_at", &[("sha", short)])
                }
                _ => candidate
                    .path
                    .trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .find(|segment| !segment.is_empty())
                    .unwrap_or("worktree")
                    .to_owned(),
            };
            let identity: RemoteRowIdentity = (
                candidate.main_checkout.clone(),
                candidate.path.clone(),
                candidate.branch.clone(),
                candidate.commit.clone(),
            );
            let state = match candidate.uncommitted {
                Some(0) => WorktreeRemoveState::Clean {
                    checked: !unchecked.contains(&identity),
                },
                Some(uncommitted) => WorktreeRemoveState::Dirty { uncommitted },
                None => WorktreeRemoveState::Unavailable,
            };
            WorktreeRemoveOption {
                main_checkout: PathBuf::from(&candidate.main_checkout),
                top: PathBuf::from(&candidate.path),
                branch: label,
                expected_branch: candidate.branch.clone(),
                expected_commit: candidate.commit.clone(),
                display_path: format_remote_worktree_display_path(
                    &candidate.main_checkout,
                    &candidate.path,
                ),
                state,
            }
        })
        .collect()
}

fn hash_companion_pane(pane: &runner_core::companion::Pane, hasher: &mut impl Hasher) {
    match pane {
        runner_core::companion::Pane::Leaf { session } => {
            0u8.hash(hasher);
            session.hash(hasher);
        }
        runner_core::companion::Pane::Split { split, a, b, .. } => {
            1u8.hash(hasher);
            format!("{split:?}").hash(hasher);
            hash_companion_pane(a, hasher);
            hash_companion_pane(b, hasher);
        }
        runner_core::companion::Pane::Unknown(_) => {
            2u8.hash(hasher);
        }
    }
}

fn collect_companion_pane_sessions<'a>(
    pane: &'a runner_core::companion::Pane,
    out: &mut BTreeSet<&'a str>,
) {
    match pane {
        runner_core::companion::Pane::Leaf { session } => {
            if let Some(id) = session.as_deref() {
                out.insert(id);
            }
        }
        runner_core::companion::Pane::Split { a, b, .. } => {
            collect_companion_pane_sessions(a, out);
            collect_companion_pane_sessions(b, out);
        }
        runner_core::companion::Pane::Unknown(_) => {}
    }
}

pub(crate) fn remote_archive_overview_fingerprint(overview: Option<&Overview>) -> u64 {
    let Some(overview) = overview else {
        return 0;
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut sessions: Vec<_> = overview.sessions.iter().collect();
    sessions.sort_by_key(|(id, _)| id.as_str());
    for (id, session) in sessions {
        id.hash(&mut hasher);
        session.cwd.hash(&mut hasher);
        format!("{:?}", session.status.status).hash(&mut hasher);
    }
    let mut tabs: Vec<_> = overview.tabs.iter().collect();
    tabs.sort_by_key(|tab| tab.id.as_str());
    for tab in tabs {
        tab.id.hash(&mut hasher);
        hash_companion_pane(&tab.panes, &mut hasher);
        tab.shells.hash(&mut hasher);
    }
    let mut missions: Vec<_> = overview.missions.iter().collect();
    missions.sort_by_key(|mission| mission.id.as_str());
    for mission in missions {
        mission.id.hash(&mut hasher);
        format!("{:?}", mission.state).hash(&mut hasher);
        mission.cwd.hash(&mut hasher);
        mission
            .linked_chat
            .as_ref()
            .map(|c| c.session_id.as_str())
            .hash(&mut hasher);
        for member in &mission.members {
            member.session.hash(&mut hasher);
        }
    }
    hasher.finish()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WorktreeCleanScope {
    Chat,
    Tab,
    Mission,
}

fn format_worktree_display_path(main_checkout: &Path, top: &Path) -> String {
    let wt_folder = top
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("worktree");
    match main_checkout
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
    {
        Some(repo) => format!("{repo}/.worktrees/{wt_folder}"),
        None => format!(".worktrees/{wt_folder}"),
    }
}

fn extract_managed_candidate(
    store: &AppStore,
    checkout: &WorktreeCheckout,
) -> Option<(PathBuf, PathBuf, String, String)> {
    let WorktreeCheckout::Git {
        top,
        main_checkout,
        kind: WorktreeKind::Linked,
        managed: true,
        missing: false,
        branch,
        commit,
        ..
    } = checkout
    else {
        return None;
    };
    let norm_top = store.resolve_cached_checkout_path(top);
    let norm_main = store.resolve_cached_checkout_path(main_checkout);
    let label = branch
        .as_deref()
        .filter(|b| !b.is_empty())
        .or_else(|| commit.as_deref().filter(|c| !c.is_empty()))
        .or_else(|| norm_top.file_name().and_then(|name| name.to_str()))
        .unwrap_or("worktree")
        .to_owned();
    let display_path = format_worktree_display_path(&norm_main, &norm_top);
    Some((norm_main, norm_top, label, display_path))
}

/// Computes which Runner-managed `.worktrees/*` checkouts would become completely
/// unreferenced after archiving `session_ids` (plus linked missions) and `mission_ids`.
pub(crate) fn emptied_managed_worktrees_for_archive(
    store: &AppStore,
    session_ids: &[String],
    mission_ids: &[String],
) -> Vec<WorktreeRemoveOption> {
    let archiving_sessions = session_ids
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let linked_mission_items = linked_missions_for_local_chats(
        session_ids,
        &store.sessions,
        &store.missions,
        &store.nodes,
    );
    let mut archiving_mission_ids = mission_ids.to_vec();
    for item in &linked_mission_items {
        if !archiving_mission_ids.contains(&item.id) {
            archiving_mission_ids.push(item.id.clone());
        }
    }
    let archiving_mission_set = archiving_mission_ids
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();

    let mut archiving_mission_sessions = HashSet::new();
    for (mission_id, slots) in &store.mission_sessions {
        if archiving_mission_set.contains(mission_id.as_str()) {
            for slot in slots {
                archiving_mission_sessions.insert(slot.session.id.as_str());
            }
        }
    }

    let mut surviving_tops = BTreeSet::new();
    for session in &store.sessions {
        if session.archived_at.is_some()
            || archiving_sessions.contains(session.session_id.as_str())
            || archiving_mission_sessions.contains(session.session_id.as_str())
        {
            continue;
        }
        if let Some(cwd) = session.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
            let Some(checkout) = store.worktree_checkout_for(cwd, session.project_id.as_deref())
            else {
                // Suppress cleanup options while any surviving checkout is still pending,
                // because it may be a subdirectory or symlink alias of a candidate worktree.
                return Vec::new();
            };
            if let WorktreeCheckout::Git { top, .. } = checkout {
                surviving_tops.insert(checkout_path_lookup_key(
                    &store.resolve_cached_checkout_path(top),
                ));
            }
        }
    }
    for summary in &store.missions {
        if summary.mission.archived_at.is_some()
            || archiving_mission_set.contains(summary.mission.id.as_str())
        {
            continue;
        }
        if let Some(cwd) = summary
            .mission
            .cwd
            .as_deref()
            .filter(|c| !c.trim().is_empty())
        {
            let Some(checkout) =
                store.worktree_checkout_for(cwd, summary.mission.project_id.as_deref())
            else {
                return Vec::new();
            };
            if let WorktreeCheckout::Git { top, .. } = checkout {
                surviving_tops.insert(checkout_path_lookup_key(
                    &store.resolve_cached_checkout_path(top),
                ));
            }
        }
        if let Some(slots) = store.mission_sessions.get(&summary.mission.id) {
            for slot in slots {
                if let Some(cwd) = slot.session.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
                    let Some(checkout) =
                        store.worktree_checkout_for(cwd, summary.mission.project_id.as_deref())
                    else {
                        return Vec::new();
                    };
                    if let WorktreeCheckout::Git { top, .. } = checkout {
                        surviving_tops.insert(checkout_path_lookup_key(
                            &store.resolve_cached_checkout_path(top),
                        ));
                    }
                }
            }
        }
    }

    let mut seen_tops = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut push_checkout = |checkout: &WorktreeCheckout| {
        let Some((main_checkout, top, branch, display_path)) =
            extract_managed_candidate(store, checkout)
        else {
            return;
        };
        let top_key = checkout_path_lookup_key(&top);
        if surviving_tops.contains(&top_key) || !seen_tops.insert(top_key) {
            return;
        }
        candidates.push(WorktreeRemoveOption {
            main_checkout,
            top,
            branch,
            expected_branch: None,
            expected_commit: None,
            display_path,
            state: WorktreeRemoveState::Checking,
        });
    };

    for id in session_ids {
        if let Some(session) = store.sessions.iter().find(|s| s.session_id == *id)
            && let Some(cwd) = session.cwd.as_deref()
            && let Some(checkout) = store.worktree_checkout_for(cwd, session.project_id.as_deref())
        {
            push_checkout(checkout);
        }
    }
    for mission_id in &archiving_mission_ids {
        if let Some(summary) = store.missions.iter().find(|m| m.mission.id == *mission_id)
            && let Some(cwd) = summary.mission.cwd.as_deref()
            && let Some(checkout) =
                store.worktree_checkout_for(cwd, summary.mission.project_id.as_deref())
        {
            push_checkout(checkout);
        }
    }

    candidates
}

pub(crate) fn checked_worktrees_to_remove(confirm: &TerminalCloseConfirm) -> Vec<WorktreeToRemove> {
    confirm
        .worktree_options
        .iter()
        .filter(|option| matches!(option.state, WorktreeRemoveState::Clean { checked: true }))
        .map(|option| WorktreeToRemove {
            main_checkout: option.main_checkout.clone(),
            top: option.top.clone(),
            branch: option.branch.clone(),
            expected_branch: option.expected_branch.clone(),
            expected_commit: option.expected_commit.clone(),
        })
        .collect()
}

pub(crate) fn render_worktree_remove_options(
    options: &[WorktreeRemoveOption],
    scope: WorktreeCleanScope,
    disabled: bool,
    root: gpui::Entity<NativeRoot>,
) -> Option<AnyElement> {
    let visible = options
        .iter()
        .enumerate()
        .filter(|(_, opt)| opt.state != WorktreeRemoveState::Unavailable)
        .collect::<Vec<_>>();
    if visible.is_empty() {
        return None;
    }

    Some(
        div()
            .id("confirm-worktree-options")
            .w(rems((420. - 2. * 22.) / 16.))
            .flex()
            .flex_col()
            .gap(rems(6. / 16.))
            .debug_selector(|| "CONFIRM_WORKTREE_OPTIONS".into())
            .children(visible.into_iter().map(|(index, option)| {
                let root = root.clone();
                let title = crate::i18n::tf(
                    "archive.remove_worktree",
                    &[("branch", option.branch.clone())],
                );
                let branch_tag = option.branch.clone();
                let clean_key = match scope {
                    WorktreeCleanScope::Chat => "archive.remove_worktree_clean_chat",
                    WorktreeCleanScope::Tab => "archive.remove_worktree_clean_tab",
                    WorktreeCleanScope::Mission => "archive.remove_worktree_clean_mission",
                };
                match option.state {
                    WorktreeRemoveState::Clean { checked } => div()
                        .id(gpui::SharedString::from(format!(
                            "confirm-worktree-{index}"
                        )))
                        .debug_selector({
                            let tag = branch_tag.clone();
                            move || {
                                if disabled {
                                    format!("CONFIRM_WORKTREE_CLEAN {tag} {checked} disabled")
                                } else {
                                    format!("CONFIRM_WORKTREE_CLEAN {tag} {checked}")
                                }
                            }
                        })
                        .w_full()
                        .px(rems(10. / 16.))
                        .py(rems(8. / 16.))
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::raised())
                        .when(disabled, |el| el.opacity(0.6))
                        .when(!disabled, |el| {
                            el.cursor_pointer()
                                .hover(|el| el.bg(theme::surface_selected()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    root.update(cx, |this, cx| {
                                        this.toggle_confirm_worktree(index, cx);
                                    });
                                })
                        })
                        .flex()
                        .items_start()
                        .gap(rems(8. / 16.))
                        .child(
                            div()
                                .mt(rems(2. / 16.))
                                .size(rems(14. / 16.))
                                .flex_none()
                                .rounded(rems(4. / 16.))
                                .border_1()
                                .border_color(if checked {
                                    theme::accent()
                                } else {
                                    theme::faint()
                                })
                                .bg(if checked {
                                    theme::accent()
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(checked, |box_div| {
                                    box_div.child(
                                        svg()
                                            .path("check.svg")
                                            .size(rems(10. / 16.))
                                            .text_color(theme::accent_ink()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(rems(2. / 16.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(theme::text_ui())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::text())
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .whitespace_normal()
                                        .text_size(theme::text_meta())
                                        .line_height(rems(1.))
                                        .text_color(theme::faint())
                                        .child(crate::i18n::tf(
                                            clean_key,
                                            &[("path", option.display_path.clone())],
                                        )),
                                ),
                        )
                        .into_any_element(),
                    WorktreeRemoveState::Dirty { uncommitted } => div()
                        .debug_selector({
                            let tag = branch_tag.clone();
                            move || format!("CONFIRM_WORKTREE_DIRTY {tag}")
                        })
                        .w_full()
                        .px(rems(10. / 16.))
                        .py(rems(8. / 16.))
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::raised())
                        .flex()
                        .items_start()
                        .gap(rems(8. / 16.))
                        .child(
                            div()
                                .mt(rems(2. / 16.))
                                .size(rems(14. / 16.))
                                .flex_none()
                                .rounded(rems(4. / 16.))
                                .border_1()
                                .border_color(theme::border_strong())
                                .opacity(0.45),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(rems(3. / 16.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(theme::text_ui())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::muted())
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap(rems(5. / 16.))
                                        .text_size(theme::text_meta())
                                        .line_height(rems(1.))
                                        .text_color(theme::warning())
                                        .child(
                                            svg()
                                                .mt(rems(2. / 16.))
                                                .flex_none()
                                                .size(rems(12. / 16.))
                                                .path("circle-alert.svg")
                                                .text_color(theme::warning()),
                                        )
                                        .child(
                                            div().flex_1().min_w(px(0.)).whitespace_normal().child(
                                                crate::i18n::tn(
                                                    "archive.remove_worktree_dirty",
                                                    uncommitted,
                                                ),
                                            ),
                                        ),
                                ),
                        )
                        .into_any_element(),
                    WorktreeRemoveState::Checking => div()
                        .debug_selector({
                            let tag = branch_tag.clone();
                            move || format!("CONFIRM_WORKTREE_CHECKING {tag}")
                        })
                        .w_full()
                        .px(rems(10. / 16.))
                        .py(rems(8. / 16.))
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::raised())
                        .flex()
                        .items_start()
                        .gap(rems(8. / 16.))
                        .child(
                            div()
                                .mt(rems(2. / 16.))
                                .size(rems(14. / 16.))
                                .flex_none()
                                .rounded(rems(4. / 16.))
                                .border_1()
                                .border_color(theme::border_strong())
                                .opacity(0.45),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(rems(2. / 16.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(theme::text_ui())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::muted())
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child(option.display_path.clone()),
                                ),
                        )
                        .into_any_element(),
                    WorktreeRemoveState::Unavailable => unreachable!(),
                }
            }))
            .into_any_element(),
    )
}

impl NativeRoot {
    pub(crate) fn emptied_managed_worktrees(
        &self,
        session_ids: &[String],
        mission_ids: &[String],
        cx: &App,
    ) -> Vec<WorktreeRemoveOption> {
        if self.front_page_client(cx).is_remote() {
            return Vec::new();
        }
        let store = self.app_store.read(cx);
        emptied_managed_worktrees_for_archive(store, session_ids, mission_ids)
    }

    pub(crate) fn open_archive_confirm(
        &mut self,
        target: TerminalCloseTarget,
        worktree_options: Vec<WorktreeRemoveOption>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.has_close_confirm() {
            return;
        }
        TerminalCloseConfirm::open_with_owner(
            &mut self.panes.close_confirm,
            crate::surfaces::panes::ArchiveConfirmOwner::Local,
            target,
            window,
            cx,
        );
        let Some(confirm) = self.panes.close_confirm.as_mut() else {
            return;
        };
        if worktree_options.is_empty() {
            cx.notify();
            return;
        }
        confirm.worktree_options = worktree_options.clone();
        confirm.worktree_check_generation = confirm.worktree_check_generation.wrapping_add(1);
        let confirm_id = confirm.id;
        let generation = confirm.worktree_check_generation;
        let mut repos_by_key = BTreeMap::new();
        for opt in &worktree_options {
            repos_by_key
                .entry(checkout_path_lookup_key(&opt.main_checkout))
                .or_insert_with(|| opt.main_checkout.clone());
        }
        let repos = repos_by_key.into_values().collect::<Vec<_>>();
        let client = self.app_store.read(cx).client.clone();
        let task = cx.background_spawn(async move {
            repos
                .into_iter()
                .map(|repo| {
                    let entries = client.files_worktrees(&repo).ok();
                    (repo, entries)
                })
                .collect::<Vec<_>>()
        });
        #[cfg(test)]
        let test_gate = self.archive_check_gates.pop_front();
        cx.spawn(async move |weak, cx| {
            let results = task.await;
            #[cfg(test)]
            let applied = match test_gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let _ = weak.update(cx, |this, cx| {
                #[cfg(test)]
                let _applied = applied;
                let Some(confirm) = this.panes.close_confirm.as_mut() else {
                    return;
                };
                if confirm.id != confirm_id || confirm.worktree_check_generation != generation {
                    return;
                }
                for opt in &mut confirm.worktree_options {
                    let entries = results
                        .iter()
                        .find(|(repo, _)| same_normalized_checkout_path(repo, &opt.main_checkout))
                        .and_then(|(_, entries)| entries.as_ref());
                    let Some(entries) = entries else {
                        opt.state = WorktreeRemoveState::Unavailable;
                        continue;
                    };
                    let Some(entry) = entries.iter().find(|entry| {
                        entry.kind == WorktreeKind::Linked
                            && same_normalized_checkout_path(&entry.path, &opt.top)
                    }) else {
                        opt.state = WorktreeRemoveState::Unavailable;
                        continue;
                    };
                    opt.state = match entry.uncommitted {
                        Some(0) => WorktreeRemoveState::Clean { checked: true },
                        Some(n) => WorktreeRemoveState::Dirty { uncommitted: n },
                        None => WorktreeRemoveState::Unavailable,
                    };
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn toggle_confirm_worktree(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(confirm) = self.panes.close_confirm.as_mut() {
            if confirm
                .remote_preview
                .as_ref()
                .is_some_and(|rp| rp.refreshing)
            {
                return;
            }
            if let Some(option) = confirm.worktree_options.get_mut(index)
                && let WorktreeRemoveState::Clean { checked } = &mut option.state
            {
                *checked = !*checked;
                cx.notify();
            }
        }
    }

    pub(crate) fn downgrade_remote_archive_confirm_to_archive_only(
        &mut self,
        target: crate::surfaces::front_page::FrontPageTarget,
        cx: &mut Context<Self>,
    ) {
        if let Some(confirm) = self.panes.close_confirm.as_mut()
            && let Some(rp) = confirm.remote_preview.as_mut()
        {
            confirm.worktree_options.clear();
            confirm.worktree_check_generation = confirm.worktree_check_generation.wrapping_add(1);
            rp.target = target;
            rp.status = RemoteArchivePreviewStatus::ArchiveOnly;
            rp.stale = false;
            rp.refreshing = false;
            rp.refreshed_notice = true;
            cx.notify();
        }
    }

    pub(crate) fn remote_archive_target_matches(
        &self,
        target: &TerminalCloseTarget,
        overview: &Overview,
    ) -> bool {
        match target {
            TerminalCloseTarget::ArchiveChatPane { session_id, close } => {
                if !overview.sessions.contains_key(session_id) {
                    return false;
                }
                let in_overview_tab = overview
                    .tabs
                    .iter()
                    .find(|tab| tab.id == close.tab_id)
                    .is_some_and(|tab| {
                        let mut sessions = BTreeSet::new();
                        collect_companion_pane_sessions(&tab.panes, &mut sessions);
                        sessions.contains(session_id.as_str())
                    });
                let in_layout_pane =
                    self.remote_client
                        .tab_layout(&close.tab_id)
                        .is_some_and(|layout| {
                            layout.root.leaves().iter().any(|leaf| {
                                leaf.id == close.pane_id
                                    && leaf.session_id.as_deref() == Some(session_id.as_str())
                            })
                        });
                in_overview_tab && in_layout_pane
            }
            TerminalCloseTarget::ArchiveAll {
                tab_id,
                session_ids,
                ..
            } => {
                if session_ids.is_empty()
                    || !session_ids
                        .iter()
                        .all(|id| overview.sessions.contains_key(id))
                {
                    return false;
                }
                if let Some(origin_tab) = tab_id.as_deref() {
                    let Some(tab) = overview.tabs.iter().find(|tab| tab.id == origin_tab) else {
                        return false;
                    };
                    let mut tab_sessions = BTreeSet::new();
                    collect_companion_pane_sessions(&tab.panes, &mut tab_sessions);
                    for shell in &tab.shells {
                        tab_sessions.insert(shell.as_str());
                    }
                    let expected: BTreeSet<&str> = session_ids.iter().map(String::as_str).collect();
                    return expected == tab_sessions;
                }
                true
            }
            TerminalCloseTarget::ArchiveMission { mission_id } => {
                overview.missions.iter().any(|m| m.id == *mission_id)
            }
        }
    }

    pub(crate) fn remote_archive_preview_targets_for(
        &self,
        computer_id: &str,
        session_ids: &[String],
        mission_ids: &[String],
        cx: &App,
    ) -> (Vec<WorktreeArchiveSessionTarget>, Vec<String>) {
        let sessions = session_ids
            .iter()
            .map(|id| {
                let is_shell = self.remote_session_is_shell(computer_id, id, cx);
                WorktreeArchiveSessionTarget {
                    id: id.clone(),
                    with_missions: !is_shell,
                }
            })
            .collect();
        (sessions, mission_ids.to_vec())
    }

    /// Opens an existing remote archive confirmation dialog immediately and loads
    /// `worktreeArchivePreview` asynchronously, updating linked missions and removal rows
    /// once the host responds.
    pub(crate) fn open_remote_archive_confirm_async(
        &mut self,
        target: TerminalCloseTarget,
        session_ids: &[String],
        mission_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.front_page_client(cx);
        self.open_remote_archive_confirm_async_for(
            client,
            false,
            target,
            session_ids,
            mission_ids,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_remote_archive_confirm_async_for(
        &mut self,
        client: FrontPageClient,
        from_all_hosts: bool,
        target: TerminalCloseTarget,
        session_ids: &[String],
        mission_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.has_close_confirm() {
            return;
        }
        let Some(computer_id) = client.target.computer_id().map(str::to_owned) else {
            return;
        };
        let owner = crate::surfaces::panes::ArchiveConfirmOwner::Remote {
            computer_id: computer_id.clone(),
            from_all_hosts,
        };
        if !client.is_remote() || !client.supports_worktree_archive() {
            TerminalCloseConfirm::open_with_owner(
                &mut self.panes.close_confirm,
                owner,
                target,
                window,
                cx,
            );
            cx.notify();
            return;
        }
        let (preview_sessions, preview_missions) =
            self.remote_archive_preview_targets_for(&computer_id, session_ids, mission_ids, cx);
        let initial_linked = self
            .remote_linked_missions_for_chats(&computer_id, session_ids, cx)
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>();
        let start_fingerprint =
            remote_archive_overview_fingerprint(self.remote_overview_for(&computer_id, cx));
        TerminalCloseConfirm::open_with_owner(
            &mut self.panes.close_confirm,
            owner,
            target,
            window,
            cx,
        );
        let Some(confirm) = self.panes.close_confirm.as_mut() else {
            return;
        };
        confirm.worktree_check_generation = confirm.worktree_check_generation.wrapping_add(1);
        let confirm_id = confirm.id;
        let generation = confirm.worktree_check_generation;
        confirm.remote_preview = Some(RemoteArchivePreviewState {
            target: client.target.clone(),
            sessions: preview_sessions.clone(),
            missions: preview_missions.clone(),
            preview_linked_missions: initial_linked,
            status: RemoteArchivePreviewStatus::Pending,
            stale: false,
            refreshing: true,
            refreshed_notice: false,
            overview_fingerprint: start_fingerprint,
        });
        let req_client = client.clone();
        let task = cx.background_spawn(async move {
            req_client.worktree_archive_preview(preview_sessions, preview_missions)
        });
        #[cfg(test)]
        let test_gate = self.remote_archive_preview_gates.pop_front();
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            #[cfg(test)]
            let applied = match test_gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let _ = weak.update(cx, |this, cx| {
                #[cfg(test)]
                let _applied = applied;
                let current_client = this.remote_front_page_client_for(&computer_id, cx);
                let current_fingerprint =
                    remote_archive_overview_fingerprint(this.remote_overview_for(&computer_id, cx));
                let permanently_unavailable =
                    this.remote_host_permanently_unavailable(&computer_id, cx);
                let confirm_scope_valid =
                    this.panes.close_confirm.as_ref().is_some_and(|confirm| {
                        if confirm.is_from_all_hosts() {
                            this.all_hosts_mode
                                || this.remote_client.computer_id() == Some(computer_id.as_str())
                        } else {
                            this.remote_client.computer_id() == Some(computer_id.as_str())
                        }
                    });
                let Some(confirm) = this.panes.close_confirm.as_mut() else {
                    return;
                };
                if confirm.id != confirm_id || confirm.worktree_check_generation != generation {
                    return;
                }
                if !confirm_scope_valid || permanently_unavailable {
                    this.panes.take_close_confirm();
                    cx.notify();
                    return;
                }
                let Some(rp) = confirm.remote_preview.as_mut() else {
                    return;
                };
                rp.refreshing = false;
                let Some(current_client) = current_client.filter(|c| c.valid()) else {
                    rp.stale = true;
                    cx.notify();
                    return;
                };
                if current_client.features_discovered()
                    && !current_client.supports_worktree_archive()
                {
                    confirm.worktree_options.clear();
                    rp.target = current_client.target;
                    rp.status = RemoteArchivePreviewStatus::ArchiveOnly;
                    rp.stale = false;
                    rp.refreshed_notice = true;
                    cx.notify();
                    return;
                }
                match result {
                    Ok(preview) => {
                        rp.status = RemoteArchivePreviewStatus::Verified;
                        confirm.worktree_options = remote_worktree_options_from_preview(
                            &preview.candidates,
                            &HashSet::new(),
                        );
                        rp.preview_linked_missions = preview.linked_missions;
                        rp.overview_fingerprint = start_fingerprint;
                        if current_client.target != client.target
                            || !client.valid()
                            || !current_client.supports_worktree_archive()
                            || current_fingerprint != start_fingerprint
                        {
                            rp.stale = true;
                        }
                    }
                    Err(_) => {
                        // Preview failure still allows ordinary archive alone without worktree removal.
                        confirm.worktree_options.clear();
                        rp.status = RemoteArchivePreviewStatus::ArchiveOnly;
                        rp.stale = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Awaits one bounded host `worktreeArchivePreview` before deciding whether to open a
    /// confirmation dialog on archive paths that normally skip confirmation. Deduplicates
    /// repeated clicks via `dedup_key` and cancels cleanly on a host switch.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_remote_archive_with_preview(
        &mut self,
        dedup_key: String,
        target: TerminalCloseTarget,
        tab_id: Option<String>,
        session_ids: Vec<String>,
        mission_ids: Vec<String>,
        fallback_archive: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.front_page_client(cx);
        self.request_remote_archive_with_preview_for(
            client,
            false,
            dedup_key,
            target,
            tab_id,
            session_ids,
            mission_ids,
            fallback_archive,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_remote_archive_with_preview_for(
        &mut self,
        client: FrontPageClient,
        from_all_hosts: bool,
        dedup_key: String,
        target: TerminalCloseTarget,
        select_tab_id: Option<String>,
        session_ids: Vec<String>,
        mission_ids: Vec<String>,
        fallback_archive: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.has_close_confirm()
            || self
                .pending_remote_archive_previews
                .contains_key(&dedup_key)
        {
            return;
        }
        let Some(computer_id) = client.target.computer_id().map(str::to_owned) else {
            return;
        };
        if !client.is_remote() || !client.supports_worktree_archive() {
            fallback_archive(self, window, cx);
            return;
        }
        self.remote_archive_preview_seq = self.remote_archive_preview_seq.wrapping_add(1);
        let req_id = self.remote_archive_preview_seq;
        let origin_epoch = self.remote_client.ui.epoch;
        self.pending_remote_archive_previews
            .insert(dedup_key.clone(), req_id);
        let (preview_sessions, preview_missions) =
            self.remote_archive_preview_targets_for(&computer_id, &session_ids, &mission_ids, cx);
        let start_fingerprint =
            remote_archive_overview_fingerprint(self.remote_overview_for(&computer_id, cx));
        let req_client = client.clone();
        let req_sessions = preview_sessions.clone();
        let req_missions = preview_missions.clone();
        let task = cx.background_spawn(async move {
            req_client.worktree_archive_preview(req_sessions, req_missions)
        });
        #[cfg(test)]
        let test_gate = self.remote_archive_preview_gates.pop_front();
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            #[cfg(test)]
            let applied = match test_gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                #[cfg(test)]
                let _applied = applied;
                if this.pending_remote_archive_previews.get(&dedup_key) != Some(&req_id) {
                    return;
                }
                this.pending_remote_archive_previews.remove(&dedup_key);
                let context_valid = if from_all_hosts {
                    this.all_hosts_mode
                        || this.remote_client.computer_id() == Some(computer_id.as_str())
                } else {
                    this.remote_client.ui.epoch == origin_epoch
                        && this.remote_client.computer_id() == Some(computer_id.as_str())
                };
                let Some(current_client) = this.remote_front_page_client_for(&computer_id, cx)
                else {
                    return;
                };
                if !context_valid
                    || !client.valid()
                    || current_client.target != client.target
                    || !current_client.supports_worktree_archive()
                {
                    return;
                }
                let target_tab_id = match &target {
                    TerminalCloseTarget::ArchiveAll { tab_id, .. } => tab_id.as_deref(),
                    TerminalCloseTarget::ArchiveChatPane { close, .. } => {
                        Some(close.tab_id.as_str())
                    }
                    TerminalCloseTarget::ArchiveMission { .. } => None,
                };
                if this.panes.has_close_confirm()
                    || this.remote_client.has_pending_archive_for(
                        &computer_id,
                        &session_ids,
                        &mission_ids,
                        cx,
                    )
                    || this.launcher_remote_sessions_pending_for(
                        &computer_id,
                        target_tab_id,
                        &session_ids,
                        cx,
                    )
                {
                    return;
                }
                let Some(overview) = this.remote_overview_for(&computer_id, cx) else {
                    return;
                };
                if !this.remote_archive_target_matches(&target, overview) {
                    return;
                }
                let current_fingerprint = remote_archive_overview_fingerprint(Some(overview));
                let overview_changed = current_fingerprint != start_fingerprint;
                match result {
                    Ok(preview)
                        if !preview.candidates.is_empty()
                            || !preview.linked_missions.is_empty() =>
                    {
                        let options = remote_worktree_options_from_preview(
                            &preview.candidates,
                            &HashSet::new(),
                        );
                        let has_visible_options = options
                            .iter()
                            .any(|opt| opt.state != WorktreeRemoveState::Unavailable);
                        if !has_visible_options && preview.linked_missions.is_empty() {
                            if overview_changed {
                                let needs_confirm = !this
                                    .remote_linked_missions_for_chats(
                                        &computer_id,
                                        &session_ids,
                                        cx,
                                    )
                                    .is_empty()
                                    || session_ids.iter().any(|id| {
                                        this.remote_session_for(&computer_id, id, cx).is_some_and(
                                            |s| {
                                                s.identity.runtime != "shell"
                                                    && s.status == crate::SessionStatus::Running
                                            },
                                        )
                                    });
                                if needs_confirm {
                                    if let Some(tab) = select_tab_id {
                                        this.select_remote_item(
                                            crate::surfaces::remote_client::RemoteItem::Tab(tab),
                                            cx,
                                        );
                                    }
                                    this.open_remote_archive_confirm_async_for(
                                        current_client,
                                        from_all_hosts,
                                        target,
                                        &session_ids,
                                        &mission_ids,
                                        window,
                                        cx,
                                    );
                                }
                                return;
                            }
                            fallback_archive(this, window, cx);
                            return;
                        }
                        if let Some(tab) = select_tab_id {
                            this.select_remote_item(
                                crate::surfaces::remote_client::RemoteItem::Tab(tab),
                                cx,
                            );
                        }
                        TerminalCloseConfirm::open_with_owner(
                            &mut this.panes.close_confirm,
                            crate::surfaces::panes::ArchiveConfirmOwner::Remote {
                                computer_id: computer_id.clone(),
                                from_all_hosts,
                            },
                            target,
                            window,
                            cx,
                        );
                        if let Some(confirm) = this.panes.close_confirm.as_mut() {
                            confirm.worktree_options = options;
                            confirm.remote_preview = Some(RemoteArchivePreviewState {
                                target: client.target.clone(),
                                sessions: preview_sessions,
                                missions: preview_missions,
                                preview_linked_missions: preview.linked_missions,
                                status: RemoteArchivePreviewStatus::Verified,
                                stale: overview_changed,
                                refreshing: false,
                                refreshed_notice: false,
                                overview_fingerprint: start_fingerprint,
                            });
                        }
                        cx.notify();
                    }
                    Ok(_) | Err(_) => {
                        if overview_changed {
                            let needs_confirm = !this
                                .remote_linked_missions_for_chats(&computer_id, &session_ids, cx)
                                .is_empty()
                                || session_ids.iter().any(|id| {
                                    this.remote_session_for(&computer_id, id, cx)
                                        .is_some_and(|s| {
                                            s.identity.runtime != "shell"
                                                && s.status == crate::SessionStatus::Running
                                        })
                                });
                            if needs_confirm {
                                if let Some(tab) = select_tab_id {
                                    this.select_remote_item(
                                        crate::surfaces::remote_client::RemoteItem::Tab(tab),
                                        cx,
                                    );
                                }
                                this.open_remote_archive_confirm_async_for(
                                    current_client,
                                    from_all_hosts,
                                    target,
                                    &session_ids,
                                    &mission_ids,
                                    window,
                                    cx,
                                );
                            }
                            return;
                        }
                        fallback_archive(this, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn reconcile_remote_archive_confirm(&mut self, cx: &mut Context<Self>) {
        let Some((computer_id, from_all_hosts, has_remote_preview)) =
            self.panes.close_confirm.as_ref().and_then(|confirm| {
                self.confirm_remote_computer_id(confirm).map(|cid| {
                    (
                        cid,
                        confirm.is_from_all_hosts(),
                        confirm.remote_preview.is_some(),
                    )
                })
            })
        else {
            return;
        };
        let scope_valid = if from_all_hosts {
            self.all_hosts_mode || self.remote_client.computer_id() == Some(computer_id.as_str())
        } else {
            self.remote_client.computer_id() == Some(computer_id.as_str())
        };
        if !scope_valid || self.remote_host_permanently_unavailable(&computer_id, cx) {
            self.panes.take_close_confirm();
            cx.notify();
            return;
        }
        let connected = self
            .app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .connection(&computer_id)
            == crate::surfaces::remote_client::Connection::Connected;
        let current_client = if connected {
            self.ensure_remote_front_page_client_for(&computer_id, cx)
        } else {
            if !has_remote_preview {
                self.panes.take_close_confirm();
                cx.notify();
                return;
            }
            None
        };
        let current_overview = self.remote_overview_for(&computer_id, cx);
        let current_fingerprint = remote_archive_overview_fingerprint(current_overview);
        let target_still_valid =
            self.panes
                .close_confirm
                .as_ref()
                .zip(current_overview)
                .map(|(confirm, overview)| {
                    self.remote_archive_target_matches(&confirm.target, overview)
                });
        let mut cancel = false;
        let mut changed = false;
        if let Some(confirm) = self.panes.close_confirm.as_mut() {
            if let Some(rp) = confirm.remote_preview.as_mut() {
                if rp.target.computer_id() != Some(computer_id.as_str()) {
                    cancel = true;
                } else if !current_client.as_ref().is_some_and(|c| c.valid()) {
                    if !rp.stale {
                        rp.stale = true;
                        changed = true;
                    }
                    if rp.refreshing {
                        rp.refreshing = false;
                        confirm.worktree_check_generation =
                            confirm.worktree_check_generation.wrapping_add(1);
                        changed = true;
                    }
                } else if let Some(current_client) = current_client.as_ref() {
                    if let Some(valid) = target_still_valid {
                        let downgraded = current_client.features_discovered()
                            && !current_client.supports_worktree_archive()
                            && rp.status != RemoteArchivePreviewStatus::ArchiveOnly;
                        if !valid {
                            cancel = true;
                        } else if (downgraded
                            || current_client.target != rp.target
                            || current_fingerprint != rp.overview_fingerprint)
                            && !rp.stale
                        {
                            rp.stale = true;
                            changed = true;
                        }
                    } else if (current_client.target != rp.target
                        || (current_client.features_discovered()
                            && !current_client.supports_worktree_archive()
                            && rp.status != RemoteArchivePreviewStatus::ArchiveOnly))
                        && !rp.stale
                    {
                        rp.stale = true;
                        changed = true;
                    }
                }
            } else if current_client.as_ref().is_some_and(|c| c.valid())
                && target_still_valid == Some(false)
            {
                cancel = true;
            }
        }
        if cancel {
            self.panes.take_close_confirm();
            cx.notify();
        } else if changed {
            cx.notify();
        }
    }

    pub(crate) fn refresh_remote_archive_confirm_before_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((computer_id, from_all_hosts)) = self.panes.close_confirm.as_ref().and_then(|c| {
            self.confirm_remote_computer_id(c)
                .map(|cid| (cid, c.is_from_all_hosts()))
        }) else {
            return;
        };
        let Some(current_client) = self.remote_front_page_client_for(&computer_id, cx) else {
            return;
        };
        let start_fingerprint =
            remote_archive_overview_fingerprint(self.remote_overview_for(&computer_id, cx));
        let Some(confirm) = self.panes.close_confirm.as_mut() else {
            return;
        };
        let Some(rp) = confirm.remote_preview.as_mut() else {
            return;
        };
        if rp.refreshing || !current_client.valid() || !current_client.features_discovered() {
            return;
        }
        if !current_client.is_remote()
            || current_client.target.computer_id() != rp.target.computer_id()
        {
            self.panes.take_close_confirm();
            cx.notify();
            return;
        }
        if !current_client.supports_worktree_archive() {
            self.downgrade_remote_archive_confirm_to_archive_only(current_client.target, cx);
            return;
        }
        let prev_status = rp.status;
        let unchecked: HashSet<RemoteRowIdentity> = confirm
            .worktree_options
            .iter()
            .filter(|opt| matches!(opt.state, WorktreeRemoveState::Clean { checked: false }))
            .map(remote_row_identity)
            .collect();
        let prev_linked: BTreeSet<String> = rp.preview_linked_missions.iter().cloned().collect();
        let prev_rows: Vec<_> = confirm
            .worktree_options
            .iter()
            .map(remote_row_signature)
            .collect();
        confirm.worktree_check_generation = confirm.worktree_check_generation.wrapping_add(1);
        let confirm_id = confirm.id;
        let generation = confirm.worktree_check_generation;
        rp.refreshing = true;
        let req_sessions = rp.sessions.clone();
        let req_missions = rp.missions.clone();
        let req_client = current_client.clone();
        let task = cx.background_spawn(async move {
            req_client.worktree_archive_preview(req_sessions, req_missions)
        });
        #[cfg(test)]
        let test_gate = self.remote_archive_preview_gates.pop_front();
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            #[cfg(test)]
            let applied = match test_gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                #[cfg(test)]
                let _applied = applied;
                let now_client = this.remote_front_page_client_for(&computer_id, cx);
                let now_fingerprint =
                    remote_archive_overview_fingerprint(this.remote_overview_for(&computer_id, cx));
                let target_valid = this
                    .panes
                    .close_confirm
                    .as_ref()
                    .zip(this.remote_overview_for(&computer_id, cx))
                    .is_some_and(|(confirm, overview)| {
                        this.remote_archive_target_matches(&confirm.target, overview)
                    });
                let scope_valid = if from_all_hosts {
                    this.all_hosts_mode
                        || this.remote_client.computer_id() == Some(computer_id.as_str())
                } else {
                    this.remote_client.computer_id() == Some(computer_id.as_str())
                };
                let permanently_unavailable =
                    this.remote_host_permanently_unavailable(&computer_id, cx);
                let Some(confirm) = this.panes.close_confirm.as_mut() else {
                    return;
                };
                if confirm.id != confirm_id || confirm.worktree_check_generation != generation {
                    return;
                }
                if !scope_valid
                    || permanently_unavailable
                    || (now_client.as_ref().is_some_and(|c| c.valid()) && !target_valid)
                {
                    if let Some(confirm) = this.panes.take_close_confirm() {
                        confirm.restore_focus(window, cx);
                    }
                    cx.notify();
                    return;
                }
                let Some(rp) = confirm.remote_preview.as_mut() else {
                    return;
                };
                rp.refreshing = false;
                let Some(now_client) = now_client.filter(|c| c.valid()) else {
                    rp.stale = true;
                    cx.notify();
                    return;
                };
                if now_client.features_discovered() && !now_client.supports_worktree_archive() {
                    confirm.worktree_options.clear();
                    rp.target = now_client.target;
                    rp.status = RemoteArchivePreviewStatus::ArchiveOnly;
                    rp.stale = false;
                    rp.refreshed_notice = true;
                    cx.notify();
                    return;
                }
                let mut merged_unchecked = unchecked;
                merged_unchecked.extend(
                    confirm
                        .worktree_options
                        .iter()
                        .filter(|opt| {
                            matches!(opt.state, WorktreeRemoveState::Clean { checked: false })
                        })
                        .map(remote_row_identity),
                );
                match result {
                    Ok(preview) => {
                        rp.status = RemoteArchivePreviewStatus::Verified;
                        rp.target = current_client.target.clone();
                        rp.overview_fingerprint = start_fingerprint;
                        rp.stale = !current_client.valid()
                            || now_client.target != current_client.target
                            || !now_client.supports_worktree_archive()
                            || now_fingerprint != start_fingerprint;
                        let next_options = remote_worktree_options_from_preview(
                            &preview.candidates,
                            &merged_unchecked,
                        );
                        let next_linked: BTreeSet<String> =
                            preview.linked_missions.iter().cloned().collect();
                        let next_rows: Vec<_> =
                            next_options.iter().map(remote_row_signature).collect();
                        let unchanged = prev_status == RemoteArchivePreviewStatus::Verified
                            && !rp.stale
                            && next_linked == prev_linked
                            && next_rows == prev_rows;
                        confirm.worktree_options = next_options;
                        rp.preview_linked_missions = preview.linked_missions;
                        if unchanged {
                            rp.refreshed_notice = false;
                            if let Some(confirm) = this.panes.take_close_confirm() {
                                this.execute_confirmed_terminal_close(confirm, window, cx);
                            }
                        } else {
                            rp.refreshed_notice = true;
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        confirm.worktree_options.clear();
                        rp.target = now_client.target;
                        rp.status = RemoteArchivePreviewStatus::ArchiveOnly;
                        rp.stale = false;
                        rp.refreshed_notice = true;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn request_archive_mission(
        &mut self,
        mission_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.front_page_client(cx);
        if client.is_remote() {
            if !client.supports_worktree_archive() {
                self.execute_remote_archive_mission(&mission_id, None, cx);
                return;
            }
            let dedup_key = format!("mission:{mission_id}");
            let fallback_id = mission_id.clone();
            self.request_remote_archive_with_preview(
                dedup_key,
                TerminalCloseTarget::ArchiveMission {
                    mission_id: mission_id.clone(),
                },
                None,
                Vec::new(),
                vec![mission_id],
                move |this, _, cx| {
                    this.execute_remote_archive_mission(&fallback_id, None, cx);
                },
                window,
                cx,
            );
            return;
        }
        let worktree_options =
            self.emptied_managed_worktrees(&[], std::slice::from_ref(&mission_id), cx);
        if worktree_options.is_empty() {
            self.execute_archive_mission(&mission_id, Vec::new(), window, cx);
            return;
        }
        self.open_archive_confirm(
            TerminalCloseTarget::ArchiveMission { mission_id },
            worktree_options,
            window,
            cx,
        );
    }

    pub(crate) fn remove_checked_remote_worktrees(
        &mut self,
        client: FrontPageClient,
        worktrees: Vec<WorktreeToRemove>,
        cx: &mut Context<Self>,
    ) {
        let Some(computer_id) = client.target.computer_id().map(str::to_owned) else {
            return;
        };
        let target_current = self
            .remote_front_page_client_for(&computer_id, cx)
            .is_some_and(|current| current.target == client.target);
        if worktrees.is_empty()
            || !client.is_remote()
            || !client.valid()
            || !client.supports_worktree_archive()
            || !target_current
        {
            return;
        }
        enum RemoteRemoveOutcome {
            Removed,
            Refused(String),
            ReplyLost { refreshed: Option<Overview> },
        }
        let overview_gen = self.remote_client.begin_overview_refresh(&computer_id, cx);
        let bg_client = client.clone();
        let bg_computer = computer_id.clone();
        let task = cx.background_spawn(async move {
            let mut outcomes: Vec<(WorktreeToRemove, RemoteRemoveOutcome)> = Vec::new();
            let mut post_overview = None;
            for wt in worktrees {
                if !bg_client.valid() {
                    let refreshed = bg_client
                        .local_daemon()
                        .remote_overview(bg_computer.clone())
                        .ok()
                        .map(|r| r.0);
                    outcomes.push((wt, RemoteRemoveOutcome::ReplyLost { refreshed }));
                    break;
                }
                if !bg_client.supports_worktree_archive() {
                    outcomes.push((
                        wt,
                        RemoteRemoveOutcome::Refused(
                            crate::i18n::text("launcher.worktree_host_unsupported").to_owned(),
                        ),
                    ));
                    break;
                }
                let main_checkout = wt.main_checkout.to_string_lossy().into_owned();
                let path = wt.top.to_string_lossy().into_owned();
                match bg_client.worktree_remove(
                    main_checkout,
                    path,
                    wt.expected_branch.clone(),
                    wt.expected_commit.clone(),
                ) {
                    Ok(_) => outcomes.push((wt, RemoteRemoveOutcome::Removed)),
                    Err(error) => {
                        if let Some(wt_err) = error.worktree_error() {
                            let reason =
                                crate::surfaces::worktree_restore::format_remote_remove_worktree_error(
                                    wt_err,
                                    &error.message,
                                );
                            outcomes.push((wt, RemoteRemoveOutcome::Refused(reason)));
                        } else {
                            let refreshed = bg_client
                                .local_daemon()
                                .remote_overview(bg_computer.clone())
                                .ok()
                                .map(|r| r.0);
                            outcomes.push((wt, RemoteRemoveOutcome::ReplyLost { refreshed }));
                            break;
                        }
                    }
                }
            }
            let had_reply_lost = outcomes
                .iter()
                .any(|(_, outcome)| matches!(outcome, RemoteRemoveOutcome::ReplyLost { .. }));
            if !had_reply_lost
                && outcomes
                    .iter()
                    .any(|(_, outcome)| matches!(outcome, RemoteRemoveOutcome::Removed))
                && bg_client.valid()
            {
                post_overview = bg_client
                    .local_daemon()
                    .remote_overview(bg_computer)
                    .ok()
                    .map(|r| r.0);
            }
            (outcomes, post_overview)
        });
        cx.spawn(async move |weak, cx| {
            let (outcomes, post_overview) = task.await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(overview) = post_overview {
                    this.remote_client.apply_refreshed_overview(
                        &computer_id,
                        overview_gen,
                        overview,
                        cx,
                    );
                }
                let still_on_host = this.front_page_client(cx).target.computer_id()
                    == Some(computer_id.as_str())
                    || this.all_hosts_mode;
                for (wt, outcome) in outcomes {
                    match outcome {
                        RemoteRemoveOutcome::Removed => {}
                        RemoteRemoveOutcome::Refused(reason) => {
                            if still_on_host {
                                this.show_toast(
                                    crate::i18n::messagef(
                                        "archive.remove_worktree_failed",
                                        &[("name", wt.branch), ("reason", reason)],
                                    ),
                                    crate::toast::ToastTone::Error,
                                    cx,
                                );
                            }
                        }
                        RemoteRemoveOutcome::ReplyLost { refreshed } => {
                            let refresh_succeeded = refreshed.is_some();
                            // Refresh host state BEFORE reporting the lost-reply outcome.
                            if let Some(overview) = refreshed {
                                this.remote_client.apply_refreshed_overview(
                                    &computer_id,
                                    overview_gen,
                                    overview,
                                    cx,
                                );
                            }
                            if still_on_host {
                                let key = if refresh_succeeded {
                                    "archive.worktree_remove_reply_lost"
                                } else {
                                    "archive.worktree_remove_outcome_uncertain"
                                };
                                this.show_toast(
                                    crate::i18n::messagef(key, &[("name", wt.branch)]),
                                    crate::toast::ToastTone::Error,
                                    cx,
                                );
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn remove_checked_worktrees(
        &mut self,
        worktrees: Vec<WorktreeToRemove>,
        cx: &mut Context<Self>,
    ) {
        if worktrees.is_empty() {
            return;
        }
        let client = self.app_store.read(cx).client.clone();
        let task = cx.background_spawn(async move {
            worktrees
                .into_iter()
                .map(|wt| {
                    let target = wt.top.to_string_lossy().into_owned();
                    let result = client.worktree_remove(&wt.main_checkout, &target);
                    (wt, result.map_err(|err| err.to_string()))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |weak, cx| {
            let results = task.await;
            let _ = weak.update(cx, |this, cx| {
                this.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
                for (wt, result) in results {
                    if let Err(reason) = result {
                        this.show_toast(
                            crate::i18n::messagef(
                                "archive.remove_worktree_failed",
                                &[("name", wt.branch), ("reason", reason)],
                            ),
                            crate::toast::ToastTone::Error,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    use crate::surfaces::remote_client::tests::{
        action_trace, add_window, choose_host, enable_front_page, enable_worktrees, fixture,
    };
    use gpui::{TestAppContext, VisualTestContext};

    fn remote_archive_overview() -> Overview {
        serde_json::from_value(serde_json::json!({
            "projects": [],
            "tabs": [
                {
                    "id": "tab-chat",
                    "project": null,
                    "name": "Chat tab",
                    "pinned": false,
                    "panes": {"session": "s-stopped"},
                    "shells": []
                },
                {
                    "id": "tab-running",
                    "project": null,
                    "name": "Running tab",
                    "pinned": false,
                    "panes": {"session": "s-running"},
                    "shells": []
                },
                {
                    "id": "tab-shell",
                    "project": null,
                    "name": "Shell tab",
                    "pinned": false,
                    "panes": {"session": "s-shell"},
                    "shells": []
                }
            ],
            "missions": [
                {
                    "id": "m-linked",
                    "project": null,
                    "title": "Linked host mission",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "m-standalone",
                    "project": null,
                    "title": "Standalone host mission",
                    "crew": "Duo",
                    "state": "ended",
                    "pinned": false,
                    "members": [],
                    "asks": [],
                    "shells": []
                }
            ],
            "sessions": {
                "s-stopped": {
                    "kind": "chat",
                    "title": "Stopped chat",
                    "runtime": "codex",
                    "cwd": r"C:\Users\dev\repo\.worktrees\feat-clean",
                    "status": "stopped",
                    "unread": false
                },
                "s-running": {
                    "kind": "chat",
                    "title": "Running chat",
                    "runtime": "codex",
                    "cwd": r"C:\Users\dev\repo\.worktrees\feat-run",
                    "status": "working",
                    "unread": false
                },
                "s-shell": {
                    "kind": "shell",
                    "title": "PowerShell",
                    "runtime": "shell",
                    "cwd": r"C:\Users\dev\repo\.worktrees\feat-clean",
                    "status": "working",
                    "unread": false
                }
            }
        }))
        .unwrap()
    }

    #[test]
    fn remote_archive_preview_dedup_full_commit_async_confirm_and_ordinary_terminal_close() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            // 0. Host path display uses host separators with zero local FS syscalls.
            runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
                assert_eq!(
                    format_remote_worktree_display_path(
                        r"C:\Users\dev\repo",
                        r"C:\Users\dev\repo\.worktrees\feat-win"
                    ),
                    r"repo\.worktrees\feat-win"
                );
                assert_eq!(
                    format_remote_worktree_display_path(
                        "/home/dev/repo",
                        "/home/dev/repo/.worktrees/feat-posix"
                    ),
                    "repo/.worktrees/feat-posix"
                );
            });

            // 1. Legacy host (no worktreeArchivePreview / worktreeRemove): zero preview or remove calls.
            {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let (store, fake, _) = fixture(&mut cx, temp.path());
                enable_front_page(&fake);
                fake.set_overview(remote_archive_overview());
                let window = add_window(&mut cx, &store, temp.path(), "archive-wt-legacy");
                window.update(&mut cx, choose_host).unwrap();
                cx.run_until_parked();
                window
                    .update(&mut cx, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                assert_eq!(fake.request_count("worktreeArchivePreview"), 0);
                assert_eq!(fake.request_count("worktreeRemove"), 0);
                assert_eq!(fake.request_count("archive"), 1);
            }

            // 2. Capable host:
            //    - Ordinary terminal close sends ZERO preview/remove requests.
            //    - Ended chat awaits bounded preview, deduplicates repeated clicks, preserves full
            //      detached commit SHA, honors unchecked rows, archives first with `withMissions: true`,
            //      then removes ONLY the checked clean candidate.
            //    - Running chat opens confirmation IMMEDIATELY and loads preview asynchronously,
            //      while Cancel stays responsive even before preview completes.
            {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let (store, fake, _) = fixture(&mut cx, temp.path());
                enable_worktrees(&fake);
                fake.set_overview(remote_archive_overview());
                let window = add_window(&mut cx, &store, temp.path(), "archive-wt-capable");
                window.update(&mut cx, choose_host).unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                visual.run_until_parked();

                // Ordinary terminal close never invokes worktree preview/remove.
                window
                    .update(&mut visual, |root, window, cx| {
                        root.request_close_terminal_tab("tab-shell", "s-shell", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(fake.request_count("worktreeArchivePreview"), 0);
                assert_eq!(fake.request_count("worktreeRemove"), 0);
                assert_eq!(fake.request_count("close"), 1);

                // Ended single chat: click twice while preview is gated -> deduplicated to 1 request!
                let full_sha = "0123456789abcdef0123456789abcdef01234567";
                fake.queue_result(
                    "worktreeArchivePreview",
                    Ok(serde_json::json!({
                        "linkedMissions": ["m-linked"],
                        "candidates": [
                            {
                                "mainCheckout": r"C:\Users\dev\repo",
                                "path": r"C:\Users\dev\repo\.worktrees\feat-clean",
                                "branch": "feat/clean",
                                "commit": null,
                                "uncommitted": 0
                            },
                            {
                                "mainCheckout": r"C:\Users\dev\repo",
                                "path": r"C:\Users\dev\repo\.worktrees\feat-dirty",
                                "branch": "feat/dirty",
                                "commit": null,
                                "uncommitted": 2
                            },
                            {
                                "mainCheckout": r"C:\Users\dev\repo",
                                "path": r"C:\Users\dev\repo\.worktrees\feat-det",
                                "branch": null,
                                "commit": full_sha,
                                "uncommitted": 0
                            }
                        ]
                    })),
                );
                let (gate, handle) = crate::test_support::StagedReplyGate::pair();
                window
                    .update(&mut visual, |root, window, cx| {
                        root.remote_archive_preview_gates.push_back(gate);
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                        root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(
                    fake.request_count("worktreeArchivePreview"),
                    1,
                    "repeated archive clicks must deduplicate in-flight preview"
                );
                handle.release();
                visual.run_until_parked();

                // Dialog now open with host-resolved linked mission (read-only) + 3 worktree options.
                assert!(visual
                    .debug_bounds("CONFIRM_DIALOG_LINKED_MISSIONS")
                    .is_some());
                assert!(visual.debug_bounds("CONFIRM_WORKTREE_OPTIONS").is_some());
                window
                    .update(&mut visual, |root, _, cx| {
                        let confirm = root.panes.close_confirm.as_ref().unwrap();
                        assert_eq!(confirm.worktree_options.len(), 3);
                        assert_eq!(
                            confirm.worktree_options[0].state,
                            WorktreeRemoveState::Clean { checked: true }
                        );
                        assert_eq!(
                            confirm.worktree_options[1].state,
                            WorktreeRemoveState::Dirty { uncommitted: 2 }
                        );
                        assert_eq!(confirm.worktree_options[2].branch, "detached at 0123456");
                        assert_eq!(
                            confirm.worktree_options[2].expected_commit.as_deref(),
                            Some(full_sha)
                        );
                        // Uncheck `feat/clean` so ONLY detached worktree should be removed.
                        root.toggle_confirm_worktree(0, cx);
                    })
                    .unwrap();
                visual.run_until_parked();

                // Confirm: archive executes FIRST with `withMissions: true`, matching `linkedMissions`,
                // then sends ONE `worktreeRemove` for the detached checkout with FULL commit SHA!
                fake.queue_result(
                    "archive",
                    Ok(serde_json::json!({"archivedMissions": ["m-linked"]})),
                );
                fake.queue_result(
                    "worktreeRemove",
                    Ok(serde_json::json!({"path": r"C:\Users\dev\repo\.worktrees\feat-det"})),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        root.confirm_terminal_close(window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();

                let archives = action_trace(&fake, "archive");
                assert_eq!(archives.len(), 1);
                assert_eq!(archives[0]["withMissions"], true);
                let removals = action_trace(&fake, "worktreeRemove");
                assert_eq!(removals.len(), 1, "{removals:?}");
                assert_eq!(removals[0]["mainCheckout"], r"C:\Users\dev\repo");
                assert_eq!(
                    removals[0]["path"],
                    r"C:\Users\dev\repo\.worktrees\feat-det"
                );
                assert!(removals[0]["branch"].is_null());
                assert_eq!(removals[0]["commit"], full_sha);

                // Running chat opens confirmation IMMEDIATELY while preview is still gated;
                // Cancel closes it cleanly with zero archive or remove calls.
                let (run_gate, run_handle) = crate::test_support::StagedReplyGate::pair();
                fake.queue_result(
                    "worktreeArchivePreview",
                    Ok(serde_json::json!({
                        "linkedMissions": [],
                        "candidates": [{
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-run",
                            "branch": "feat/run",
                            "commit": null,
                            "uncommitted": 0
                        }]
                    })),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        root.select_remote_item(
                            crate::surfaces::remote_client::RemoteItem::Tab("tab-running".into()),
                            cx,
                        );
                        root.remote_archive_preview_gates.push_back(run_gate);
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.request_close_chat_pane(&pane_id, "s-running", window, cx);
                        assert!(
                            root.panes.has_close_confirm(),
                            "running chat confirmation must open immediately before preview replies"
                        );
                        root.cancel_terminal_close(window, cx);
                        assert!(!root.panes.has_close_confirm());
                    })
                    .unwrap();
                run_handle.release();
                visual.run_until_parked();
                assert_eq!(action_trace(&fake, "archive").len(), 1);
                assert_eq!(action_trace(&fake, "worktreeRemove").len(), 1);
            }
        });
    }

    #[test]
    fn remote_archive_invalidation_refresh_host_switch_link_mismatch_partial_refusal_and_lost_reply(
    ) {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_worktrees(&fake);
            fake.set_overview(remote_archive_overview());
            let window = add_window(&mut cx, &store, temp.path(), "archive-wt-guards");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();

            // 1. Same-host overview change invalidates preview -> Confirm refreshes first,
            //    preserves unchecked choice on unchanged row, and shows refreshed notice when dirty!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [
                        {
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-a",
                            "branch": "feat/a",
                            "commit": null,
                            "uncommitted": 0
                        },
                        {
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-b",
                            "branch": "feat/b",
                            "commit": null,
                            "uncommitted": 0
                        }
                    ]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, _, cx| {
                    // User unchecks `feat/a`.
                    root.toggle_confirm_worktree(0, cx);
                })
                .unwrap();
            // Simulate a relevant overview change on the same host (another session's status changes).
            let mut changed = remote_archive_overview();
            changed.sessions.get_mut("s-running").unwrap().cwd =
                Some(r"C:\Users\dev\repo\.worktrees\feat-b".into());
            fake.set_overview(changed);
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    let rp = root
                        .panes
                        .close_confirm
                        .as_ref()
                        .unwrap()
                        .remote_preview
                        .as_ref()
                        .unwrap();
                    assert!(rp.stale, "overview change must invalidate preview");
                })
                .unwrap();

            // Queue refreshed preview where `feat/b` turned dirty while `feat/a` stayed clean.
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [
                        {
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-a",
                            "branch": "feat/a",
                            "commit": null,
                            "uncommitted": 0
                        },
                        {
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-b",
                            "branch": "feat/b",
                            "commit": null,
                            "uncommitted": 1
                        }
                    ]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(
                fake.request_count("archive"),
                0,
                "stale preview must refresh and keep dialog open when options changed"
            );
            assert!(visual
                .debug_bounds("CONFIRM_WORKTREE_PREVIEW_REFRESHED")
                .is_some());
            window
                .read_with(&visual, |root, _| {
                    let confirm = root.panes.close_confirm.as_ref().unwrap();
                    assert_eq!(
                        confirm.worktree_options[0].state,
                        WorktreeRemoveState::Clean { checked: false },
                        "unchecked choice must be preserved across same-host refresh"
                    );
                    assert_eq!(
                        confirm.worktree_options[1].state,
                        WorktreeRemoveState::Dirty { uncommitted: 1 }
                    );
                })
                .unwrap();
            window
                .update(&mut visual, |root, window, cx| {
                    root.cancel_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();

            // 2. Link-set mismatch between preview (`[]`) and archive (`["m-linked"]`) skips cleanup!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-clean",
                        "branch": "feat/clean",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            fake.queue_result(
                "archive",
                Ok(serde_json::json!({"archivedMissions": ["m-linked"]})),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), 1);
            assert_eq!(
                fake.request_count("worktreeRemove"),
                0,
                "link-set mismatch must skip worktree cleanup"
            );

            // 3. Failed/partial archive skips worktree removal!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-m",
                        "branch": "feat/m",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_mission("m-standalone".into(), window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            fake.queue_result(
                "archive",
                Err(runner_core::protocol::ClientError::msg("archive failed")),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("worktreeRemove"), 0);

            // 4. Mission archive succeeds, then `worktreeRemove` refused with typed Dirty ->
            //    archive stays intact and error toast names the checkout & reason!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-m",
                        "branch": "feat/m",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_mission("m-standalone".into(), window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            fake.queue_result(
                "worktreeRemove",
                Err(runner_core::protocol::ClientError {
                    message: "raw dirty detail".into(),
                    version_gate: None,
                    worktree_error: Some(Box::new(runner_core::protocol::WorktreeError::dirty())),
                    upload_error: None,
                    remote_dispatch: None,
                    wsl_settings_hint: false,
                }),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("worktreeRemove"), 1);

            // 5. Lost reply on `worktreeRemove` refreshes host overview BEFORE reporting outcome!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-lost",
                        "branch": "feat/lost",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_mission("m-standalone".into(), window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            let overviews_before_lost = fake.overview_call_count();
            fake.queue_result(
                "worktreeRemove",
                Err(runner_core::protocol::ClientError::msg(
                    "Connection dropped while waiting for the host's reply.",
                )),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("worktreeRemove"), 2);
            assert!(
                fake.overview_call_count() > overviews_before_lost,
                "lost worktreeRemove reply must refresh host overview before reporting"
            );

            // 6. Host switch (return to this computer) cancels open remote archive confirmation!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-switch",
                        "branch": "feat/switch",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_mission("m-standalone".into(), window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    assert!(root.panes.has_close_confirm());
                })
                .unwrap();
            window
                .update(&mut visual, |root, window, cx| {
                    root.return_to_this_computer(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    assert!(
                        !root.panes.has_close_confirm(),
                        "host switch must cancel an open remote archive dialog"
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn remote_archive_refresh_disables_toggle_preserves_disconnect_and_gates_downgrade() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_worktrees(&fake);
            fake.set_overview(remote_archive_overview());
            let window = add_window(&mut cx, &store, temp.path(), "archive-wt-delta-1");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();

            // 1. Finding #1: gated refresh disables worktree toggling and preserves pre-confirm
            //    unchecked state when refresh completes unchanged.
            let two_clean = serde_json::json!({
                "linkedMissions": [],
                "candidates": [
                    {
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-a",
                        "branch": "feat/a",
                        "commit": null,
                        "uncommitted": 0
                    },
                    {
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-b",
                        "branch": "feat/b",
                        "commit": null,
                        "uncommitted": 0
                    }
                ]
            });
            fake.queue_result("worktreeArchivePreview", Ok(two_clean.clone()));
            window
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, _, cx| {
                    // Uncheck feat/a before stale refresh.
                    root.toggle_confirm_worktree(0, cx);
                })
                .unwrap();
            visual.run_until_parked();

            // Mark stale via overview change, then queue a gated unchanged refresh.
            let mut changed = remote_archive_overview();
            changed.sessions.get_mut("s-running").unwrap().cwd =
                Some(r"C:\Users\dev\repo\.worktrees\other".into());
            fake.set_overview(changed.clone());
            visual.run_until_parked();

            let (refresh_gate, refresh_handle) = crate::test_support::StagedReplyGate::pair();
            fake.queue_result("worktreeArchivePreview", Ok(two_clean));
            fake.queue_result("archive", Ok(serde_json::json!({"archivedMissions": []})));
            fake.queue_result(
                "worktreeRemove",
                Ok(serde_json::json!({"path": r"C:\Users\dev\repo\.worktrees\feat-b"})),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.remote_archive_preview_gates.push_back(refresh_gate);
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            // While refresh is in flight, clean checkboxes are visibly disabled and toggling is ignored.
            assert!(visual
                .debug_bounds("CONFIRM_WORKTREE_CLEAN feat/a false disabled")
                .is_some());
            assert!(visual
                .debug_bounds("CONFIRM_WORKTREE_CLEAN feat/b true disabled")
                .is_some());
            window
                .update(&mut visual, |root, _, cx| {
                    root.toggle_confirm_worktree(0, cx);
                    root.toggle_confirm_worktree(1, cx);
                    let confirm = root.panes.close_confirm.as_ref().unwrap();
                    assert_eq!(
                        confirm.worktree_options[0].state,
                        WorktreeRemoveState::Clean { checked: false }
                    );
                    assert_eq!(
                        confirm.worktree_options[1].state,
                        WorktreeRemoveState::Clean { checked: true }
                    );
                })
                .unwrap();
            refresh_handle.release();
            visual.run_until_parked();
            let removals = action_trace(&fake, "worktreeRemove");
            assert_eq!(removals.len(), 1);
            assert_eq!(removals[0]["branch"], "feat/b");

            // Clear optimistic `closing_layouts` from step 1 just like a host overview removal would.
            let mut without_chat = remote_archive_overview();
            without_chat.tabs.retain(|t| t.id != "tab-chat");
            fake.set_overview(without_chat);
            visual.run_until_parked();

            // 2. Finding #2a: delayed empty preview + linked mission added in overview before
            //    release must NOT silently archive without confirmation.
            fake.set_overview(remote_archive_overview());
            visual.run_until_parked();
            window
                .update(&mut visual, |root, _, cx| {
                    root.select_remote_item(
                        crate::surfaces::remote_client::RemoteItem::Tab("tab-chat".into()),
                        cx,
                    );
                })
                .unwrap();
            visual.run_until_parked();
            let archives_before_2a = fake.request_count("archive");
            let (empty_gate, empty_handle) = crate::test_support::StagedReplyGate::pair();
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({"linkedMissions": [], "candidates": []})),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.remote_archive_preview_gates.push_back(empty_gate);
                    root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            let mut with_link = remote_archive_overview();
            with_link.missions.push(
                serde_json::from_value(serde_json::json!({
                    "id": "m-late-link",
                    "project": null,
                    "title": "Late linked mission",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "linkedChat": {"sessionId": "s-stopped", "title": "Stopped chat", "archived": false, "reports": true},
                    "members": [],
                    "asks": [],
                    "shells": []
                }))
                .unwrap(),
            );
            fake.set_overview(with_link);
            visual.run_until_parked();
            // Queue the follow-up preview that open_remote_archive_confirm_async will trigger.
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({"linkedMissions": ["m-late-link"], "candidates": []})),
            );
            empty_handle.release();
            visual.run_until_parked();
            assert_eq!(
                fake.request_count("archive"),
                archives_before_2a,
                "stale empty preview must never silently archive after overview gained a linked mission"
            );
            window
                .update(&mut visual, |root, window, cx| {
                    assert!(root.panes.has_close_confirm());
                    root.cancel_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();

            // 3. Finding #2b: A -> Local -> A host switch isolates pending preview keys by request id/epoch.
            fake.set_overview(remote_archive_overview());
            visual.run_until_parked();
            let (a1_gate, a1_handle) = crate::test_support::StagedReplyGate::pair();
            let (a2_gate, a2_handle) = crate::test_support::StagedReplyGate::pair();
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({"linkedMissions": [], "candidates": []})),
            );
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-a2",
                        "branch": "feat/a2",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.remote_archive_preview_gates.push_back(a1_gate);
                    root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    root.return_to_this_computer(window, cx);
                    choose_host(root, window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.remote_archive_preview_gates.push_back(a2_gate);
                    root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            // Release stale A1 first: it must NOT remove A2's pending key or archive anything!
            a1_handle.release();
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    assert!(
                        root.pending_remote_archive_previews
                            .contains_key("session:s-stopped"),
                        "stale A1 reply must not remove A2's pending preview entry"
                    );
                })
                .unwrap();
            assert_eq!(fake.request_count("archive"), archives_before_2a);
            a2_handle.release();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    assert!(root.panes.has_close_confirm());
                    assert_eq!(
                        root.panes.close_confirm.as_ref().unwrap().worktree_options[0].branch,
                        "feat/a2"
                    );
                    root.cancel_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();

            // 4. Finding #2c: real same-host disconnect (reconnecting) preserves open dialog and
            //    unchecked choice, marks stale, disables confirm while disconnected, then recovers on reconnect.
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-keep",
                        "branch": "feat/keep",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_mission("m-standalone".into(), window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, _, cx| {
                    root.toggle_confirm_worktree(0, cx);
                })
                .unwrap();
            fake.emit(
                "remote/connection",
                serde_json::json!({"computer": "host", "state": "reconnecting"}),
            );
            visual.run_until_parked();
            let archives_before_disc = fake.request_count("archive");
            window
                .update(&mut visual, |root, window, cx| {
                    let confirm = root
                        .panes
                        .close_confirm
                        .as_ref()
                        .expect("same-host disconnect must preserve open archive confirmation");
                    assert_eq!(
                        confirm.worktree_options[0].state,
                        WorktreeRemoveState::Clean { checked: false },
                        "unchecked choice must survive disconnect"
                    );
                    assert!(confirm.remote_preview.as_ref().unwrap().stale);
                    // Confirm while disconnected is ignored.
                    root.confirm_terminal_close(window, cx);
                    assert!(root.panes.has_close_confirm());
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), archives_before_disc);

            // Reconnect same host -> Confirm refreshes and executes without removing unchecked row!
            fake.emit(
                "remote/connection",
                serde_json::json!({"computer": "host", "state": "connected"}),
            );
            visual.run_until_parked();
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-keep",
                        "branch": "feat/keep",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), archives_before_disc + 1);
            assert_eq!(fake.request_count("worktreeRemove"), 1);

            // 5. Finding #3a: Confirm while initial preview is Pending waits; failed preview
            //    downgrades to ArchiveOnly and archives WITHOUT forcing withMissions.
            let (pending_gate, pending_handle) = crate::test_support::StagedReplyGate::pair();
            fake.queue_result(
                "worktreeArchivePreview",
                Err(runner_core::protocol::ClientError::msg("preview timeout")),
            );
            let archives_before_3a = fake.request_count("archive");
            window
                .update(&mut visual, |root, window, cx| {
                    root.select_remote_item(
                        crate::surfaces::remote_client::RemoteItem::Tab("tab-running".into()),
                        cx,
                    );
                    root.remote_archive_preview_gates.push_back(pending_gate);
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.request_close_chat_pane(&pane_id, "s-running", window, cx);
                    // Confirm while Pending must NOT bypass the preview!
                    root.confirm_terminal_close(window, cx);
                    assert!(root.panes.has_close_confirm());
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), archives_before_3a);
            pending_handle.release();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    let rp = root
                        .panes
                        .close_confirm
                        .as_ref()
                        .unwrap()
                        .remote_preview
                        .as_ref()
                        .unwrap();
                    assert_eq!(rp.status, RemoteArchivePreviewStatus::ArchiveOnly);
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            let archives = action_trace(&fake, "archive");
            assert_eq!(archives.len(), archives_before_3a + 1);
            assert!(
                archives.last().unwrap().get("withMissions").is_none()
                    || archives.last().unwrap()["withMissions"] == false,
                "ArchiveOnly fallback must not force withMissions when no linked missions exist: {:?}",
                archives.last()
            );
            assert_eq!(fake.request_count("worktreeRemove"), 1);

            // 6. Finding #3b: Dropping ONLY `worktreeArchivePreview` (while `worktreeRemove` remains)
            //    refuses auto-execution and removal, shows refreshed notice for a fresh choice,
            //    and sends zero `worktreeRemove` on the subsequent confirmation!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-down",
                        "branch": "feat/down",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_mission("m-standalone".into(), window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            let archives_before_3b = fake.request_count("archive");
            fake.without_features(&["worktreeArchivePreview"]);
            window
                .update(&mut visual, |root, window, cx| {
                    root.front_page_client(cx).discover().unwrap();
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            // Must NOT auto-execute: stays open in ArchiveOnly with refreshed_notice and empty options!
            assert_eq!(fake.request_count("archive"), archives_before_3b);
            assert_eq!(fake.request_count("worktreeRemove"), 1);
            window
                .read_with(&visual, |root, _| {
                    let confirm = root.panes.close_confirm.as_ref().unwrap();
                    assert!(confirm.worktree_options.is_empty());
                    let rp = confirm.remote_preview.as_ref().unwrap();
                    assert_eq!(rp.status, RemoteArchivePreviewStatus::ArchiveOnly);
                    assert!(rp.refreshed_notice);
                })
                .unwrap();
            // Second explicit confirm executes ordinary archive alone with ZERO worktreeRemove.
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), archives_before_3b + 1);
            assert_eq!(fake.request_count("worktreeRemove"), 1);
        });
    }

    #[test]
    fn remote_archive_partial_tab_legacy_reply_and_uncertain_remove_stop_batch() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_worktrees(&fake);
            let mut overview = remote_archive_overview();
            overview.sessions.insert(
                "s-first".into(),
                serde_json::from_value(serde_json::json!({
                    "kind": "chat",
                    "title": "First tab chat",
                    "runtime": "codex",
                    "cwd": r"C:\Users\dev\repo\.worktrees\feat-tab",
                    "status": "stopped",
                    "unread": false
                }))
                .unwrap(),
            );
            overview.sessions.insert(
                "s-second".into(),
                serde_json::from_value(serde_json::json!({
                    "kind": "chat",
                    "title": "Second chat",
                    "runtime": "codex",
                    "cwd": r"C:\Users\dev\repo\.worktrees\feat-tab",
                    "status": "stopped",
                    "unread": false
                }))
                .unwrap(),
            );
            overview.tabs.push(runner_core::companion::Tab {
                id: "tab-two".into(),
                project: None,
                name: "Split tab".into(),
                pinned: false,
                panes: runner_core::companion::Pane::Split {
                    split: runner_core::companion::SplitDirection::Row,
                    sizes: [0.5, 0.5],
                    a: Box::new(runner_core::companion::Pane::Leaf {
                        session: Some("s-first".into()),
                    }),
                    b: Box::new(runner_core::companion::Pane::Leaf {
                        session: Some("s-second".into()),
                    }),
                },
                shells: Vec::new(),
                has_local_files: false,
            });
            fake.set_overview(overview.clone());
            let window = add_window(&mut cx, &store, temp.path(), "archive-wt-delta-2");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();

            // 1. Finding #4a: ArchiveAll with 2 sessions where 1 is missing from overview:
            //    (a) confirm_terminal_close cancels when target no longer matches overview (zero writes),
            //    (b) even if archive_workspace_sessions_with_cleanup runs directly with a partial plan
            //        (1 of 2 sessions removed), complete_archive skips worktreeRemove!
            let mut missing_one = overview.clone();
            missing_one.sessions.remove("s-second");
            fake.set_overview(missing_one);
            visual.run_until_parked();
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-tab",
                        "branch": "feat/tab",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.open_remote_archive_confirm_async(
                        TerminalCloseTarget::ArchiveAll {
                            tab_id: Some("tab-two".into()),
                            session_ids: vec!["s-first".into(), "s-second".into()],
                            source: crate::surfaces::panes::ArchiveAllSource::Sidebar,
                            confirmation_body: "".into(),
                        },
                        &["s-first".into(), "s-second".into()],
                        &[],
                        window,
                        cx,
                    );
                })
                .unwrap();
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                    assert!(
                        !root.panes.has_close_confirm(),
                        "confirming a mismatched ArchiveAll target must cancel the dialog"
                    );
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), 0);
            assert_eq!(fake.request_count("layout"), 0);
            assert_eq!(fake.request_count("worktreeRemove"), 0);

            // Also verify archive_workspace_sessions_with_cleanup defense-in-depth when a session
            // disappears after confirm and only 1 of 2 expected sessions is archived.
            fake.queue_result("archive", Ok(serde_json::json!({"archivedMissions": []})));
            window
                .update(&mut visual, |root, window, cx| {
                    let cleanup = RemoteArchiveCleanup {
                        client: root.front_page_client(cx),
                        expected_sessions: vec!["s-first".into(), "s-second".into()],
                        expected_linked_missions: Vec::new(),
                        worktrees: vec![WorktreeToRemove {
                            main_checkout: PathBuf::from(r"C:\Users\dev\repo"),
                            top: PathBuf::from(r"C:\Users\dev\repo\.worktrees\feat-tab"),
                            branch: "feat/tab".into(),
                            expected_branch: Some("feat/tab".into()),
                            expected_commit: None,
                        }],
                    };
                    root.archive_workspace_sessions_with_cleanup(
                        vec!["s-first".into(), "s-second".into()],
                        crate::surfaces::panes::ArchiveAllSource::Sidebar,
                        None,
                        Vec::new(),
                        Some(cleanup),
                        true,
                        window,
                        cx,
                    );
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), 1);
            assert_eq!(
                fake.request_count("worktreeRemove"),
                0,
                "partial ArchiveAll (1 of 2 sessions removed) must skip worktree cleanup"
            );

            // 2. Finding #4b: legacy null or malformed archivedMissions archive reply skips cleanup!
            for (idx, bad_reply) in [
                serde_json::Value::Null,
                serde_json::json!({"archivedMissions": [123]}),
                serde_json::json!({}),
            ]
            .into_iter()
            .enumerate()
            {
                let mut cleared = overview.clone();
                cleared.tabs.retain(|t| t.id != "tab-chat");
                fake.set_overview(cleared);
                visual.run_until_parked();
                fake.set_overview(overview.clone());
                visual.run_until_parked();
                fake.queue_result(
                    "worktreeArchivePreview",
                    Ok(serde_json::json!({
                        "linkedMissions": [],
                        "candidates": [{
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-clean",
                            "branch": "feat/clean",
                            "commit": null,
                            "uncommitted": 0
                        }]
                    })),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        root.select_remote_item(
                            crate::surfaces::remote_client::RemoteItem::Tab("tab-chat".into()),
                            cx,
                        );
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.archive_ended_chat_pane("tab-chat", &pane_id, "s-stopped", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                fake.queue_result("archive", Ok(bad_reply));
                window
                    .update(&mut visual, |root, window, cx| {
                        assert!(
                            root.panes.has_close_confirm(),
                            "bad_reply iteration {idx} must open archive confirmation"
                        );
                        root.confirm_terminal_close(window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(
                    fake.request_count("archive"),
                    2 + idx,
                    "bad_reply iteration {idx} must execute archive"
                );
                assert_eq!(
                    fake.request_count("worktreeRemove"),
                    0,
                    "unverified archive reply must never run worktree cleanup"
                );
            }

            // 3. Finding #5: two-row removal batch where row 1 fails with an unmatched untyped
            //    transport error AND overview refresh fails -> stops batch after row 1 and shows
            //    the honest uncertain-outcome toast (not claiming host state was refreshed)!
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [
                        {
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-first",
                            "branch": "feat/first",
                            "commit": null,
                            "uncommitted": 0
                        },
                        {
                            "mainCheckout": r"C:\Users\dev\repo",
                            "path": r"C:\Users\dev\repo\.worktrees\feat-second",
                            "branch": "feat/second",
                            "commit": null,
                            "uncommitted": 0
                        }
                    ]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_mission("m-standalone".into(), window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            fake.queue_result(
                "worktreeRemove",
                Err(runner_core::protocol::ClientError::msg(
                    "transport framing reset",
                )),
            );
            fake.set_fail_overview(Some("host unreachable"));
            window
                .update(&mut visual, |root, window, cx| {
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            fake.set_fail_overview(None);
            assert_eq!(
                fake.request_count("worktreeRemove"),
                1,
                "untyped/uncertain worktreeRemove error must stop the batch immediately"
            );
            window
                .read_with(&visual, |root, _| {
                    let msg = root
                        .toasts
                        .active()
                        .map(|t| t.message.as_str())
                        .unwrap_or_default();
                    assert!(
                        msg.contains("refreshing the host failed"),
                        "failed overview refresh must not claim host state was refreshed: {msg}"
                    );
                    assert!(msg.contains("feat/first"), "{msg}");
                })
                .unwrap();
        });
    }

    #[test]
    fn remote_archive_layout_move_cancels_delayed_preview_verified_and_archive_only_dialogs() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let base_overview = || -> Overview {
                serde_json::from_value(serde_json::json!({
                    "projects": [],
                    "tabs": [
                        {
                            "id": "tab-t",
                            "project": null,
                            "name": "Tab T",
                            "pinned": false,
                            "panes": {"session": "s-chat"},
                            "shells": []
                        },
                        {
                            "id": "tab-u",
                            "project": null,
                            "name": "Tab U",
                            "pinned": false,
                            "panes": {"session": "s-other"},
                            "shells": []
                        }
                    ],
                    "missions": [],
                    "sessions": {
                        "s-chat": {
                            "kind": "chat",
                            "title": "Chat A",
                            "runtime": "codex",
                            "cwd": r"C:\Users\dev\repo\.worktrees\feat-a",
                            "status": "stopped",
                            "unread": false
                        },
                        "s-other": {
                            "kind": "chat",
                            "title": "Chat B",
                            "runtime": "codex",
                            "cwd": r"C:\Users\dev\repo",
                            "status": "stopped",
                            "unread": false
                        }
                    }
                }))
                .unwrap()
            };
            let moved_overview = || -> Overview {
                let mut ov = base_overview();
                // Layout-only change: move s-chat from tab-t into tab-u while keeping sessions/statuses identical.
                ov.tabs[0].panes = runner_core::companion::Pane::Leaf { session: None };
                ov.tabs[1].panes = runner_core::companion::Pane::Split {
                    split: runner_core::companion::SplitDirection::Row,
                    sizes: [0.5, 0.5],
                    a: Box::new(runner_core::companion::Pane::Leaf {
                        session: Some("s-other".into()),
                    }),
                    b: Box::new(runner_core::companion::Pane::Leaf {
                        session: Some("s-chat".into()),
                    }),
                };
                ov
            };

            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_worktrees(&fake);
            fake.set_overview(base_overview());
            let window = add_window(&mut cx, &store, temp.path(), "archive-wt-layout-move");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();

            // 1. Gated empty Archive Tab preview for chat A on tab T -> move A to tab U ->
            //    release must NOT auto-archive A from tab U (zero archive/layout/remove writes).
            let (empty_gate, empty_handle) = crate::test_support::StagedReplyGate::pair();
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({"linkedMissions": [], "candidates": []})),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.remote_archive_preview_gates.push_back(empty_gate);
                    root.request_archive_all(
                        Some("tab-t"),
                        vec!["s-chat".into()],
                        crate::surfaces::panes::ArchiveAllSource::Sidebar,
                        window,
                        cx,
                    );
                })
                .unwrap();
            visual.run_until_parked();
            fake.set_overview(moved_overview());
            visual.run_until_parked();
            empty_handle.release();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), 0);
            assert_eq!(fake.request_count("layout"), 0);
            assert_eq!(fake.request_count("worktreeRemove"), 0);
            window
                .read_with(&visual, |root, _| {
                    assert!(!root.panes.has_close_confirm());
                })
                .unwrap();

            // 2. Open verified Archive Tab dialog for tab T -> move A to tab U ->
            //    reconciliation cancels the dialog immediately with zero writes!
            fake.set_overview(base_overview());
            visual.run_until_parked();
            fake.queue_result(
                "worktreeArchivePreview",
                Ok(serde_json::json!({
                    "linkedMissions": [],
                    "candidates": [{
                        "mainCheckout": r"C:\Users\dev\repo",
                        "path": r"C:\Users\dev\repo\.worktrees\feat-a",
                        "branch": "feat/a",
                        "commit": null,
                        "uncommitted": 0
                    }]
                })),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.request_archive_all(
                        Some("tab-t"),
                        vec!["s-chat".into()],
                        crate::surfaces::panes::ArchiveAllSource::Sidebar,
                        window,
                        cx,
                    );
                })
                .unwrap();
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    assert!(root.panes.has_close_confirm());
                })
                .unwrap();
            fake.set_overview(moved_overview());
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    assert!(
                        !root.panes.has_close_confirm(),
                        "layout-only move out of originating tab must cancel verified archive dialog"
                    );
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), 0);
            assert_eq!(fake.request_count("layout"), 0);
            assert_eq!(fake.request_count("worktreeRemove"), 0);

            // 3. ArchiveOnly dialog & ArchiveChatPane dialog also cancel on layout-only move!
            fake.set_overview(base_overview());
            visual.run_until_parked();
            fake.queue_result(
                "worktreeArchivePreview",
                Err(runner_core::protocol::ClientError::msg("preview failed")),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    root.select_remote_item(
                        crate::surfaces::remote_client::RemoteItem::Tab("tab-t".into()),
                        cx,
                    );
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.request_close_chat_pane(&pane_id, "s-chat", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            window
                .read_with(&visual, |root, _| {
                    let rp = root
                        .panes
                        .close_confirm
                        .as_ref()
                        .unwrap()
                        .remote_preview
                        .as_ref()
                        .unwrap();
                    assert_eq!(rp.status, RemoteArchivePreviewStatus::ArchiveOnly);
                })
                .unwrap();
            fake.set_overview(moved_overview());
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    assert!(
                        !root.panes.has_close_confirm(),
                        "layout-only pane move must cancel ArchiveOnly confirm dialog too"
                    );
                    root.confirm_terminal_close(window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("archive"), 0);
            assert_eq!(fake.request_count("layout"), 0);
            assert_eq!(fake.request_count("worktreeRemove"), 0);
        });
    }
}

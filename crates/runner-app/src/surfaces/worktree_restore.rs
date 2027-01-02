use std::path::Path;

use gpui::{AnyElement, IntoElement, SharedString, Window};
use runner_app::ui::{Button, ButtonSize, ButtonVariant, InlineAlert, Tone, WorkspaceBanner};
use runner_core::app_paths::is_existing_dir;
use runner_core::protocol::worktree::{
    MissingWorktreeBranchState, WorktreeCheckout, WorktreeError, WorktreeErrorKind,
};
use runner_core::protocol::{ClientError, DaemonClient};

pub(crate) fn format_remote_worktree_error(error: &ClientError) -> String {
    match error.worktree_error() {
        Some(wt_err) => format_typed_worktree_error(wt_err, &error.message),
        None => error.message.clone(),
    }
}

pub(crate) fn format_remote_remove_worktree_error(error: &WorktreeError, fallback: &str) -> String {
    match &error.kind {
        WorktreeErrorKind::StaleTarget => {
            crate::i18n::text("worktree.error.remove_stale_target").to_owned()
        }
        _ => format_typed_worktree_error(error, fallback),
    }
}

pub(crate) fn format_typed_worktree_error(error: &WorktreeError, fallback: &str) -> String {
    match &error.kind {
        WorktreeErrorKind::BranchGone => crate::i18n::text("worktree.error.branch_gone").to_owned(),
        WorktreeErrorKind::BranchAmbiguous if !error.candidate_branches.is_empty() => {
            crate::i18n::tf(
                "worktree.error.branch_ambiguous",
                &[("branches", error.candidate_branches.join(", "))],
            )
        }
        WorktreeErrorKind::BranchAmbiguous => {
            crate::i18n::text("worktree.error.recreate_failed").to_owned()
        }
        WorktreeErrorKind::RecreateFailed => {
            crate::i18n::text("worktree.error.recreate_failed").to_owned()
        }
        WorktreeErrorKind::CheckoutReappeared => {
            crate::i18n::text("worktree.error.checkout_reappeared").to_owned()
        }
        WorktreeErrorKind::SiblingBusy => {
            crate::i18n::text("worktree.error.sibling_busy").to_owned()
        }
        WorktreeErrorKind::InvalidInput => {
            crate::i18n::text("worktree.error.invalid_input").to_owned()
        }
        WorktreeErrorKind::Occupied => crate::i18n::text("worktree.error.occupied").to_owned(),
        WorktreeErrorKind::Dirty => crate::i18n::text("worktree.error.dirty").to_owned(),
        WorktreeErrorKind::StaleTarget => {
            crate::i18n::text("worktree.error.stale_target").to_owned()
        }
        WorktreeErrorKind::Unrecognized(_) => fallback.to_owned(),
    }
}

/// Classifies a remote resume failure solely from the host's typed `worktreeError`
/// payload (never by parsing translated text). Only `branchGone`, `branchAmbiguous`,
/// and `recreateFailed` offer **Restore in main checkout**, and only when the host
/// advertises `worktreeRestore`.
pub(crate) fn classify_remote_restore_failure(
    error: &ClientError,
    supports_restore: bool,
) -> Option<RestoreFallbackPrompt> {
    if !supports_restore {
        return None;
    }
    let wt_err = error.worktree_error()?;
    let message = match &wt_err.kind {
        WorktreeErrorKind::BranchGone => crate::i18n::message("restore.branch_gone"),
        WorktreeErrorKind::BranchAmbiguous if !wt_err.candidate_branches.is_empty() => {
            crate::i18n::messagef(
                "restore.branch_ambiguous",
                &[("branches", wt_err.candidate_branches.join(", "))],
            )
        }
        WorktreeErrorKind::RecreateFailed => {
            crate::i18n::message("restore.remote_recreate_failed_fallback")
        }
        WorktreeErrorKind::BranchAmbiguous
        | WorktreeErrorKind::CheckoutReappeared
        | WorktreeErrorKind::SiblingBusy
        | WorktreeErrorKind::InvalidInput
        | WorktreeErrorKind::Occupied
        | WorktreeErrorKind::Dirty
        | WorktreeErrorKind::StaleTarget
        | WorktreeErrorKind::Unrecognized(_) => return None,
    };
    Some(RestoreFallbackPrompt { message })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RestoreFallbackPrompt {
    pub(crate) message: crate::i18n::Text,
}

fn clean_restore_reason(error: &str) -> String {
    let stripped = error
        .split_once("cannot recreate missing worktree ")
        .and_then(|(_, rest)| rest.split_once(": "))
        .map(|(_, detail)| detail)
        .unwrap_or(error);
    stripped
        .split("; restore in main checkout ")
        .next()
        .unwrap_or(stripped)
        .trim()
        .to_owned()
}

fn classify_error_string(error: &str) -> Option<RestoreFallbackPrompt> {
    if !error.contains("cannot recreate missing worktree") {
        return None;
    }
    if error.contains("branch no longer exists") {
        return Some(RestoreFallbackPrompt {
            message: crate::i18n::message("restore.branch_gone"),
        });
    }
    Some(RestoreFallbackPrompt {
        message: crate::i18n::messagef(
            "restore.failed_fallback_hint",
            &[("reason", clean_restore_reason(error))],
        ),
    })
}

/// Classifies whether a failed restore or resume is caused by an unrecoverable or
/// missing linked worktree, returning copy that explains why and warns about
/// Claude history loss when falling back to the main checkout.
pub(crate) fn classify_restore_failure(
    daemon: &DaemonClient,
    cwd: Option<&str>,
    project_id: Option<&str>,
    error: &str,
) -> Option<RestoreFallbackPrompt> {
    if let Some(cwd) = cwd.map(str::trim).filter(|c| !c.is_empty())
        && (runner_core::wsl_paths::parse_wsl_unc(cwd).is_some()
            || !is_existing_dir(Path::new(cwd)))
        && let Ok(WorktreeCheckout::Git {
            missing: true,
            missing_branch,
            candidate_branches,
            ..
        }) = daemon.worktree_checkout(Path::new(cwd), project_id)
    {
        let message = match missing_branch {
            Some(MissingWorktreeBranchState::Gone) => crate::i18n::message("restore.branch_gone"),
            Some(MissingWorktreeBranchState::Ambiguous) => crate::i18n::messagef(
                "restore.branch_ambiguous",
                &[("branches", candidate_branches.join(", "))],
            ),
            Some(MissingWorktreeBranchState::Surviving) | None => crate::i18n::messagef(
                "restore.failed_fallback_hint",
                &[("reason", clean_restore_reason(error))],
            ),
        };
        return Some(RestoreFallbackPrompt { message });
    }
    classify_error_string(error)
}

pub(crate) fn render_restore_fallback_banner(
    id_prefix: &'static str,
    prompt: &RestoreFallbackPrompt,
    busy: bool,
    on_restore_in_main: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_dismiss: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    WorkspaceBanner::new(
        SharedString::from(format!("{id_prefix}-restore-fallback")),
        Tone::Danger,
        prompt.message.resolve(),
    )
    .icon("triangle-alert.svg")
    .debug_selector("RESTORE_FALLBACK_BANNER")
    .action(
        Button::new(
            SharedString::from(format!("{id_prefix}-restore-in-main")),
            crate::i18n::text("restore.in_main_checkout"),
        )
        .debug_selector("RESTORE_IN_MAIN_BUTTON")
        .size(ButtonSize::Sm)
        .radius(6.)
        .variant(ButtonVariant::Secondary)
        .disabled(busy)
        .on_press(on_restore_in_main),
    )
    .on_dismiss(
        SharedString::from(format!("{id_prefix}-dismiss-restore-fallback")),
        on_dismiss,
    )
    .dismiss_disabled(busy)
    .into_any_element()
}

pub(crate) fn render_restore_fallback_alert(
    id_prefix: &'static str,
    prompt: &RestoreFallbackPrompt,
    busy: bool,
    on_restore_in_main: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_dismiss: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    InlineAlert::new(Tone::Danger, prompt.message.resolve())
        .icon("triangle-alert.svg")
        .debug_selector("RESTORE_FALLBACK_BANNER")
        .action(
            Button::new(
                SharedString::from(format!("{id_prefix}-restore-in-main")),
                crate::i18n::text("restore.in_main_checkout"),
            )
            .debug_selector("RESTORE_IN_MAIN_BUTTON")
            .size(ButtonSize::Sm)
            .radius(6.)
            .variant(ButtonVariant::Secondary)
            .disabled(busy)
            .on_press(on_restore_in_main),
        )
        .on_dismiss(
            SharedString::from(format!("{id_prefix}-dismiss-restore-fallback")),
            on_dismiss,
        )
        .dismiss_disabled(busy)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::surfaces::start_chat::{tests::modal_harness, ChatMode};
    use crate::{AppRoute, PaneLayout};

    use super::*;

    fn git_cmd(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn wait_until(visual: &gpui::VisualTestContext, label: &str, mut pred: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            if pred() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {label}"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn non_worktree_failure_does_not_offer_restore_fallback() {
        let temp = tempfile::Builder::new()
            .prefix("1213-m2-nonwt-restore-")
            .tempdir()
            .unwrap();
        let db_pool =
            Arc::new(runner_daemon::db::open_fixture_pool(&temp.path().join("r.db")).unwrap());
        let env = Arc::new(std::sync::RwLock::new(
            runner_daemon::shell_path::LoginShellEnv::default(),
        ));
        let discovery = Arc::new(std::sync::RwLock::new(
            runner_daemon::shell_path::DiscoveryState::startup(None, None),
        ));
        let core = crate::test_support::core(
            db_pool,
            temp.path().to_owned(),
            runner_daemon::session::SessionManager::new(
                env.clone(),
                discovery.clone(),
                Arc::new(runner_daemon::session::pty_runtime::PtyRuntime::new()),
            ),
            env,
            discovery,
        );
        let client = DaemonClient::new(Arc::new(runner_daemon::daemon::InProcessTransport(core)));
        let dir = temp.path().join("existing");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(classify_restore_failure(
            &client,
            Some(dir.to_str().unwrap()),
            None,
            "binary codex not found"
        )
        .is_none());
    }

    #[test]
    fn chat_and_mission_resume_restore_fallback_offer_main_checkout() {
        let temp = tempfile::Builder::new()
            .prefix("1213-m2-resume-restore-")
            .tempdir()
            .unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("apps/web")).unwrap();
        git_cmd(&repo, &["init", "-b", "main"]);
        git_cmd(&repo, &["config", "user.name", "Runner Test"]);
        git_cmd(&repo, &["config", "user.email", "test@runner.local"]);
        std::fs::write(repo.join("apps/web/index.ts"), "export {};\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-m", "initial"]);

        let chat_wt = repo.join(".worktrees/chat-gone");
        let mission_wt = repo.join(".worktrees/mission-gone");
        let slot_wt = repo.join(".worktrees/slot-gone");
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/chat-gone",
                chat_wt.to_str().unwrap(),
            ],
        );
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/mission-gone",
                mission_wt.to_str().unwrap(),
            ],
        );
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/slot-gone",
                slot_wt.to_str().unwrap(),
            ],
        );
        std::fs::remove_dir_all(&chat_wt).unwrap();
        std::fs::remove_dir_all(&mission_wt).unwrap();
        std::fs::remove_dir_all(&slot_wt).unwrap();
        git_cmd(&repo, &["worktree", "prune"]);
        git_cmd(&repo, &["branch", "-D", "feat/chat-gone"]);
        git_cmd(&repo, &["branch", "-D", "feat/mission-gone"]);
        git_cmd(&repo, &["branch", "-D", "feat/slot-gone"]);

        let mut harness = modal_harness(1400., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        harness.act(|root, _, cx| {
            root.start_chat_modal = None;
            let core = root.app_store.read(cx).test_core.clone();
            let conn = core.db.get().unwrap();
            let project = runner_daemon::repo::project::create(
                &conn,
                "ResumeRepo",
                Some(&repo.to_string_lossy()),
            )
            .unwrap();
            conn.execute_batch(
                "INSERT INTO roles (id, handle, display_name, runtime, command, system_prompt, created_at, updated_at)
                 VALUES ('r-coder', 'coder', 'Coder', 'codex', '/bin/sh', 'Coder', '2026-11-17T00:00:00Z', '2026-11-17T00:00:00Z');
                 INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('crew', 'Crew', '2026-11-17T00:00:00Z', '2026-11-17T00:00:00Z');
                 INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at)
                 VALUES ('slot-1', 'crew', 'r-coder', 'coder', 0, 1, '2026-11-17T00:00:00Z');",
            )
            .unwrap();
            let chat_sub = chat_wt.join("apps/web");
            conn.execute(
                "INSERT INTO sessions(id,title,status,agent_runtime,agent_command,project_id,cwd)
                 VALUES ('stopped-chat','Stopped Chat','stopped','codex','/bin/sh',?1,?2)",
                [project.id.as_str(), chat_sub.to_string_lossy().as_ref()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at)
                 VALUES ('stopped-mission','crew',?1,'Gone mission','running',?2,'2026-11-17T00:00:00Z'),
                        ('slot-mission','crew',?1,'Slot gone mission','running',?3,'2026-11-17T00:00:00Z')",
                [
                    project.id.as_str(),
                    mission_wt.to_string_lossy().as_ref(),
                    slot_wt.to_string_lossy().as_ref(),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions(id,mission_id,slot_id,role_id,status,agent_runtime,agent_command,project_id,cwd)
                 VALUES ('m-slot-1','stopped-mission','slot-1','r-coder','stopped','codex','/bin/sh',?1,?2),
                        ('m-slot-2','slot-mission','slot-1','r-coder','stopped','codex','/bin/sh',?1,?3)",
                [
                    project.id.as_str(),
                    mission_wt.to_string_lossy().as_ref(),
                    slot_wt.to_string_lossy().as_ref(),
                ],
            )
            .unwrap();
            runner_daemon::repo::node::ensure_mission_node(
                &conn,
                "stopped-mission",
                Some(&project.id),
            )
            .unwrap();
            runner_daemon::repo::node::ensure_mission_node(
                &conn,
                "slot-mission",
                Some(&project.id),
            )
            .unwrap();
            drop(conn);
            let mut chat_tab = PaneLayout::single(Some("stopped-chat"), &[]);
            chat_tab.id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".into();
            root.core(cx)
                .node_tab_upsert(chat_tab.upsert_input().unwrap())
                .unwrap();
            root.refresh_sessions(cx);
            root.reload_tabs(cx).unwrap();
            root.app_store.update(cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            });
        });

        let mut visual = harness.visual.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            let (sessions, missions) = {
                let mut s = Vec::new();
                let mut m = Vec::new();
                harness.act(|root, _, cx| {
                    let store = root.app_store.read(cx);
                    s = store
                        .sessions
                        .iter()
                        .map(|r| r.session_id.clone())
                        .collect();
                    m = store
                        .missions
                        .iter()
                        .map(|r| r.mission.id.clone())
                        .collect();
                });
                (s, m)
            };
            if sessions.iter().any(|s| s == "stopped-chat")
                && missions.iter().any(|m| m == "stopped-mission")
                && missions.iter().any(|m| m == "slot-mission")
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for store loaded chat and mission: sessions={sessions:?}, missions={missions:?}"
            );
            std::thread::yield_now();
        }

        // 1. Chat resume on deleted worktree + deleted branch -> offers Restore in main checkout.
        harness.act(|root, window, cx| {
            root.tabs.activate("01ARZ3NDEKTSV4RRFFQ69G5FAV");
            root.route = AppRoute::Chat;
            root.resume_chat("p1", "stopped-chat", window, cx);
        });
        wait_until(&visual, "chat restore fallback offered", || {
            let mut offered = false;
            harness.act(|root, _, _| {
                offered = root.navigation.chat_restore_fallback.is_some();
            });
            offered
        });
        let chat_msg = {
            let mut msg = String::new();
            harness.act(|root, _, _| {
                msg = root
                    .navigation
                    .chat_restore_fallback
                    .as_ref()
                    .unwrap()
                    .prompt
                    .message
                    .resolve()
                    .to_string();
            });
            msg
        };
        assert!(chat_msg.contains("no longer exists"), "{chat_msg}");
        assert!(
            chat_msg.to_lowercase().contains("without its history"),
            "{chat_msg}"
        );
        visual.run_until_parked();
        assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some());
        assert!(visual.debug_bounds("RESTORE_IN_MAIN_BUTTON").is_some());

        harness.act(|root, window, cx| root.confirm_chat_restore_in_main(window, cx));
        wait_until(&visual, "stopped-chat cwd moved to main/apps/web", || {
            let mut moved = false;
            harness.act(|root, _, cx| {
                let core = root.app_store.read(cx).test_core.clone();
                let row =
                    runner_daemon::repo::session::get_row(&core.db.get().unwrap(), "stopped-chat")
                        .unwrap()
                        .unwrap();
                moved =
                    runner_core::app_paths::normalize_checkout_path(Path::new(
                        row.cwd.as_deref().unwrap(),
                    )) == runner_core::app_paths::normalize_checkout_path(&repo.join("apps/web"));
            });
            moved
        });

        // 2. Mission resume on deleted worktree + deleted branch -> offers Restore in main checkout.
        harness.act(|root, window, cx| {
            root.open_mission("stopped-mission".into(), window, cx);
        });
        wait_until(&visual, "mission opened", || {
            let mut ready = false;
            harness.act(|root, _, cx| {
                let ws = root.mission_workspace.read(cx);
                ready = ws.mission_id.as_deref() == Some("stopped-mission") && !ws.loading;
            });
            ready
        });
        harness.act(|root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.resume_open_mission(window, cx);
            });
        });
        wait_until(&visual, "mission restore fallback offered", || {
            let mut offered = false;
            harness.act(|root, _, cx| {
                offered = root.mission_workspace.read(cx).restore_fallback.is_some();
            });
            offered
        });
        let mission_msg = {
            let mut msg = String::new();
            harness.act(|root, _, cx| {
                msg = root
                    .mission_workspace
                    .read(cx)
                    .restore_fallback
                    .as_ref()
                    .unwrap()
                    .prompt
                    .message
                    .resolve()
                    .to_string();
            });
            msg
        };
        assert!(mission_msg.contains("no longer exists"), "{mission_msg}");
        assert!(
            mission_msg.to_lowercase().contains("without its history"),
            "{mission_msg}"
        );
        harness.act(|root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.confirm_mission_restore_in_main(None, window, cx);
            });
        });
        wait_until(&visual, "stopped-mission cwd moved to main root", || {
            let mut moved = false;
            harness.act(|root, _, cx| {
                let core = root.app_store.read(cx).test_core.clone();
                let m =
                    runner_daemon::repo::mission::get(&core.db.get().unwrap(), "stopped-mission")
                        .unwrap()
                        .unwrap();
                let s = runner_daemon::repo::session::get_row(&core.db.get().unwrap(), "m-slot-1")
                    .unwrap()
                    .unwrap();
                let norm_repo = runner_core::app_paths::normalize_checkout_path(&repo);
                moved = runner_core::app_paths::normalize_checkout_path(Path::new(
                    m.cwd.as_deref().unwrap(),
                )) == norm_repo
                    && runner_core::app_paths::normalize_checkout_path(Path::new(
                        s.cwd.as_deref().unwrap(),
                    )) == norm_repo;
            });
            moved
        });

        // 3. Single mission slot resume on deleted worktree + deleted branch -> offers Restore in main checkout.
        harness.act(|root, window, cx| {
            root.open_mission("slot-mission".into(), window, cx);
        });
        wait_until(&visual, "slot-mission opened", || {
            let mut ready = false;
            harness.act(|root, _, cx| {
                let ws = root.mission_workspace.read(cx);
                ready = ws.mission_id.as_deref() == Some("slot-mission") && !ws.loading;
            });
            ready
        });
        harness.act(|root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.act_on_slot(
                    "m-slot-2",
                    runner_app::ui::SessionControlKind::Resume,
                    window,
                    cx,
                );
            });
        });
        wait_until(&visual, "slot restore fallback offered", || {
            let mut offered = false;
            harness.act(|root, _, cx| {
                offered = root
                    .mission_workspace
                    .read(cx)
                    .restore_fallback
                    .as_ref()
                    .and_then(|fb| fb.slot_session_id.as_deref())
                    == Some("m-slot-2");
            });
            offered
        });
        harness.act(|root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.confirm_mission_restore_in_main(Some("m-slot-2".into()), window, cx);
            });
        });
        wait_until(&visual, "slot-mission cwd moved to main root", || {
            let mut moved = false;
            harness.act(|root, _, cx| {
                let core = root.app_store.read(cx).test_core.clone();
                let m = runner_daemon::repo::mission::get(&core.db.get().unwrap(), "slot-mission")
                    .unwrap()
                    .unwrap();
                let s = runner_daemon::repo::session::get_row(&core.db.get().unwrap(), "m-slot-2")
                    .unwrap()
                    .unwrap();
                let norm_repo = runner_core::app_paths::normalize_checkout_path(&repo);
                moved = runner_core::app_paths::normalize_checkout_path(Path::new(
                    m.cwd.as_deref().unwrap(),
                )) == norm_repo
                    && runner_core::app_paths::normalize_checkout_path(Path::new(
                        s.cwd.as_deref().unwrap(),
                    )) == norm_repo;
            });
            moved
        });
    }

    fn remote_worktree_error(kind: WorktreeError) -> ClientError {
        ClientError {
            message: "raw host message".into(),
            version_gate: None,
            worktree_error: Some(Box::new(kind)),
            upload_error: None,
            remote_dispatch: None,
            wsl_settings_hint: false,
        }
    }

    #[test]
    fn remote_chat_resume_recovery_covers_typed_errors_cancel_downgrade_and_legacy_host() {
        use crate::surfaces::remote_client::tests::{
            action_trace, add_window, choose_host, enable_front_page, enable_worktrees, fixture,
        };
        use gpui::{TestAppContext, VisualTestContext};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let chat_overview = || -> runner_core::companion::Overview {
                serde_json::from_value(serde_json::json!({
                    "projects": [],
                    "tabs": [{
                        "id": "tab-1",
                        "project": null,
                        "name": "Chat",
                        "pinned": false,
                        "panes": {"session": "s-chat"},
                        "shells": []
                    }],
                    "missions": [],
                    "sessions": {
                        "s-chat": {
                            "kind": "chat",
                            "title": "Remote chat",
                            "runtime": "codex",
                            "cwd": r"C:\Users\dev\repo\.worktrees\feat-gone",
                            "status": "stopped",
                            "unread": false
                        }
                    }
                }))
                .unwrap()
            };

            // 1. Legacy host (no `worktreeRestore`): BranchGone never offers Restore in main checkout.
            {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let (store, fake, _) = fixture(&mut cx, temp.path());
                enable_front_page(&fake);
                fake.set_overview(chat_overview());
                let window = add_window(&mut cx, &store, temp.path(), "remote-restore-legacy");
                window.update(&mut cx, choose_host).unwrap();
                cx.run_until_parked();

                fake.queue_result(
                    "resume",
                    Err(remote_worktree_error(WorktreeError::branch_gone())),
                );
                window
                    .update(&mut cx, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.resume_chat(&pane_id, "s-chat", window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                window
                    .read_with(&cx, |root, _| {
                        assert!(
                            root.navigation.chat_restore_fallback.is_none(),
                            "legacy host without worktreeRestore must never offer restore fallback"
                        );
                    })
                    .unwrap();
            }

            // 2. Capable host: text-only message without typed `worktreeError` never offers fallback;
            //    typed BranchGone / BranchAmbiguous / RecreateFailed offer banner; Cancel sends nothing;
            //    CheckoutReappeared & SiblingBusy never auto-retry and refresh on CheckoutReappeared;
            //    downgrade before click refuses locally; restoreInMain: true succeeds cleanly.
            {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let (store, fake, _) = fixture(&mut cx, temp.path());
                enable_worktrees(&fake);
                fake.set_overview(chat_overview());
                let window = add_window(&mut cx, &store, temp.path(), "remote-restore-chat");
                window.update(&mut cx, choose_host).unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                visual.run_until_parked();

                // Plain text matching local regex without typed `worktreeError`: NEVER parsed on remote!
                fake.queue_result(
                    "resume",
                    Err(ClientError::msg(
                        "cannot recreate missing worktree /x: branch no longer exists",
                    )),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.resume_chat(&pane_id, "s-chat", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                window
                    .read_with(&visual, |root, _| {
                        assert!(
                            root.navigation.chat_restore_fallback.is_none(),
                            "remote resume must never parse translated/text errors"
                        );
                    })
                    .unwrap();

                // Typed BranchGone -> offers banner with Claude history warning; Cancel leaves paths unchanged.
                fake.queue_result(
                    "resume",
                    Err(remote_worktree_error(WorktreeError::branch_gone())),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.resume_chat(&pane_id, "s-chat", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some());
                window
                    .read_with(&visual, |root, _| {
                        let fb = root.navigation.chat_restore_fallback.as_ref().unwrap();
                        assert!(fb.prompt.message.resolve().contains("Claude"));
                    })
                    .unwrap();
                let resumes_before_cancel = fake.request_count("resume");
                window
                    .update(&mut visual, |root, _, cx| {
                        root.dismiss_chat_restore_fallback(cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(fake.request_count("resume"), resumes_before_cancel);
                assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_none());

                // Typed BranchAmbiguous -> lists candidate branches; deliberate click sends restoreInMain: true;
                // host CheckoutReappeared dismisses banner, refreshes host overview, and never auto-retries.
                fake.queue_result(
                    "resume",
                    Err(remote_worktree_error(WorktreeError::branch_ambiguous(
                        vec!["feat/a-b".into(), "feat/a/b".into()],
                    ))),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.resume_chat(&pane_id, "s-chat", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                window
                    .read_with(&visual, |root, _| {
                        let text = root
                            .navigation
                            .chat_restore_fallback
                            .as_ref()
                            .unwrap()
                            .prompt
                            .message
                            .resolve();
                        assert!(
                            text.contains("feat/a-b") && text.contains("feat/a/b"),
                            "{text}"
                        );
                    })
                    .unwrap();
                let overviews_before = fake.overview_call_count();
                let resumes_before = fake.request_count("resume");
                fake.queue_result(
                    "resume",
                    Err(remote_worktree_error(WorktreeError::checkout_reappeared())),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        root.confirm_chat_restore_in_main(window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                let resumes = action_trace(&fake, "resume");
                assert_eq!(
                    resumes.len(),
                    resumes_before + 1,
                    "CheckoutReappeared must not auto-retry"
                );
                assert_eq!(resumes.last().unwrap()["restoreInMain"], true);
                assert!(
                    fake.overview_call_count() > overviews_before,
                    "CheckoutReappeared must refresh remote overview for normal resume"
                );
                window
                    .read_with(&visual, |root, _| {
                        assert!(root.navigation.chat_restore_fallback.is_none());
                    })
                    .unwrap();

                // Typed RecreateFailed -> offers banner; SiblingBusy on confirm shows error without auto-retry.
                fake.queue_result(
                    "resume",
                    Err(remote_worktree_error(WorktreeError::recreate_failed())),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.resume_chat(&pane_id, "s-chat", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some());
                let resumes_before_busy = fake.request_count("resume");
                fake.queue_result(
                    "resume",
                    Err(remote_worktree_error(WorktreeError::sibling_busy())),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        root.confirm_chat_restore_in_main(window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(fake.request_count("resume"), resumes_before_busy + 1);
                window
                    .read_with(&visual, |root, _| {
                        assert!(root.navigation.chat_restore_fallback.is_none());
                    })
                    .unwrap();

                // Downgrade before click: `worktreeRestore` disappears -> refuses locally, zero `resume` sent!
                fake.queue_result(
                    "resume",
                    Err(remote_worktree_error(WorktreeError::branch_gone())),
                );
                window
                    .update(&mut visual, |root, window, cx| {
                        let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                        root.resume_chat(&pane_id, "s-chat", window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some());
                let resumes_before_downgrade = fake.request_count("resume");
                fake.without_features(&["worktreeRestore"]);
                window
                    .update(&mut visual, |root, window, cx| {
                        root.front_page_client(cx).discover().unwrap();
                        root.confirm_chat_restore_in_main(window, cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                assert_eq!(
                    fake.request_count("resume"),
                    resumes_before_downgrade,
                    "downgraded host must never silently drop restoreInMain"
                );
            }
        });
    }

    #[test]
    fn remote_mission_and_slot_resume_recovery_covers_member_whole_and_zero_member_missions() {
        use crate::surfaces::remote_client::{
            tests::{action_trace, add_window, choose_host, enable_worktrees, fixture},
            RemoteItem,
        };
        use gpui::{TestAppContext, VisualTestContext};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            let overview: runner_core::companion::Overview =
                serde_json::from_value(serde_json::json!({
                    "projects": [],
                    "tabs": [{
                        "id": "tab-1",
                        "project": null,
                        "name": "Tab",
                        "pinned": false,
                        "panes": {"session": null},
                        "shells": []
                    }],
                    "missions": [
                        {
                            "id": "m-remote",
                            "project": null,
                            "title": "Remote mission",
                            "crew": "Duo",
                            "state": "running",
                            "pinned": false,
                            "members": [{"handle": "coder", "session": "m-slot", "lead": true}],
                            "asks": [],
                            "shells": []
                        },
                        {
                            "id": "m-zero",
                            "project": null,
                            "title": "Zero mission",
                            "crew": "Duo",
                            "state": "running",
                            "pinned": false,
                            "members": [],
                            "asks": [],
                            "shells": []
                        }
                    ],
                    "sessions": {
                        "m-slot": {
                            "kind": "missionSlot",
                            "title": "Coder",
                            "runtime": "codex",
                            "cwd": r"C:\Users\dev\repo\.worktrees\feat-m",
                            "status": "stopped",
                            "unread": false
                        }
                    }
                }))
                .unwrap();

            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_worktrees(&fake);
            fake.set_overview(overview.clone());
            let window = add_window(&mut cx, &store, temp.path(), "remote-restore-mission");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, _, cx| {
                    root.select_remote_item(RemoteItem::Mission("m-remote".into()), cx);
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();

            let ws = window
                .read_with(&visual, |root, _| {
                    root.remote_client.remote_mission_workspace().unwrap()
                })
                .unwrap();

            // 1. Individual member resume -> typed BranchGone -> banner with slot_session_id ->
            //    confirm sends `resume` (not `resumeMission`) with `restoreInMain: true`!
            fake.queue_result(
                "resume",
                Err(remote_worktree_error(WorktreeError::branch_gone())),
            );
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.act_on_slot(
                            "m-slot",
                            runner_app::ui::SessionControlKind::Resume,
                            window,
                            cx,
                        );
                    });
                })
                .unwrap();
            visual.run_until_parked();
            ws.read_with(&visual, |ws, _| {
                assert_eq!(
                    ws.restore_fallback
                        .as_ref()
                        .and_then(|fb| fb.slot_session_id.as_deref()),
                    Some("m-slot")
                );
            });
            let overviews_before_slot = fake.overview_call_count();
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.confirm_mission_restore_in_main(Some("m-slot".into()), window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            let resumes = action_trace(&fake, "resume");
            assert_eq!(resumes.len(), 2);
            assert!(
                resumes[0].get("restoreInMain").is_none(),
                "unused restoreInMain must be omitted on normal resume: {:?}",
                resumes[0]
            );
            assert_eq!(resumes[1]["restoreInMain"], true);
            assert!(fake.overview_call_count() > overviews_before_slot);

            // 2. Whole-mission resume -> typed BranchAmbiguous -> banner with slot_session_id: None ->
            //    confirm sends `resumeMission` with `restoreInMain: true`; CheckoutReappeared refreshes!
            fake.queue_result(
                "resumeMission",
                Err(remote_worktree_error(WorktreeError::branch_ambiguous(
                    vec!["feat/x-y".into(), "feat/x/y".into()],
                ))),
            );
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| ws.resume_open_mission(window, cx));
                })
                .unwrap();
            visual.run_until_parked();
            ws.read_with(&visual, |ws, _| {
                let fb = ws.restore_fallback.as_ref().unwrap();
                assert_eq!(fb.slot_session_id, None);
                assert!(fb.prompt.message.resolve().contains("feat/x-y"));
            });
            let overviews_before_m = fake.overview_call_count();
            fake.queue_result(
                "resumeMission",
                Err(remote_worktree_error(WorktreeError::checkout_reappeared())),
            );
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.confirm_mission_restore_in_main(None, window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            let m_resumes = action_trace(&fake, "resumeMission");
            assert_eq!(m_resumes.len(), 2);
            assert_eq!(m_resumes[1]["restoreInMain"], true);
            assert!(fake.overview_call_count() > overviews_before_m);
            ws.read_with(&visual, |ws, _| assert!(ws.restore_fallback.is_none()));

            // 3. Zero-member mission: resume_open_mission fails with BranchGone -> confirm sends
            //    `resumeMission` with `restoreInMain: true` and succeeds!
            window
                .update(&mut visual, |root, _, cx| {
                    root.select_remote_item(RemoteItem::Mission("m-zero".into()), cx);
                })
                .unwrap();
            visual.run_until_parked();
            fake.queue_result(
                "resumeMission",
                Err(remote_worktree_error(WorktreeError::branch_gone())),
            );
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| ws.resume_open_mission(window, cx));
                })
                .unwrap();
            visual.run_until_parked();
            ws.read_with(&visual, |ws, _| assert!(ws.restore_fallback.is_some()));
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.confirm_mission_restore_in_main(None, window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            let m_resumes = action_trace(&fake, "resumeMission");
            assert_eq!(m_resumes.last().unwrap()["mission"], "m-zero");
            assert_eq!(m_resumes.last().unwrap()["restoreInMain"], true);
            ws.read_with(&visual, |ws, _| assert!(ws.restore_fallback.is_none()));
        });
    }

    #[test]
    fn remote_sidebar_mission_resume_empty_ambiguous_stale_offers_and_unrelated_errors() {
        use crate::surfaces::remote_client::{
            tests::{action_trace, add_window, choose_host, enable_worktrees, fixture},
            RemoteItem,
        };
        use gpui::{TestAppContext, VisualTestContext};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            // Finding #7a: BranchAmbiguous with empty candidateBranches must not offer relocation.
            assert!(
                classify_remote_restore_failure(
                    &remote_worktree_error(WorktreeError::branch_ambiguous(Vec::new())),
                    true,
                )
                .is_none(),
                "BranchAmbiguous without candidate branch names must not offer Restore in main checkout"
            );

            let overview: runner_core::companion::Overview =
                serde_json::from_value(serde_json::json!({
                    "projects": [],
                    "tabs": [{
                        "id": "tab-1",
                        "project": null,
                        "name": "Chat tab",
                        "pinned": false,
                        "panes": {"session": "s-chat"},
                        "shells": []
                    }],
                    "missions": [
                        {
                            "id": "m-two",
                            "project": null,
                            "title": "Two-slot mission",
                            "crew": "Duo",
                            "state": "running",
                            "pinned": false,
                            "members": [
                                {"handle": "coder", "session": "slot-a", "lead": true},
                                {"handle": "reviewer", "session": "slot-b", "lead": false}
                            ],
                            "asks": [],
                            "shells": []
                        },
                        {
                            "id": "m-zero",
                            "project": null,
                            "title": "Zero-member stopped mission",
                            "crew": "Duo",
                            "state": "stopped",
                            "pinned": false,
                            "members": [],
                            "asks": [],
                            "shells": []
                        }
                    ],
                    "sessions": {
                        "s-chat": {
                            "kind": "chat",
                            "title": "Remote chat",
                            "runtime": "codex",
                            "cwd": r"C:\Users\dev\repo\.worktrees\feat-chat",
                            "status": "stopped",
                            "unread": false
                        },
                        "slot-a": {
                            "kind": "missionSlot",
                            "title": "Coder",
                            "runtime": "codex",
                            "cwd": r"C:\Users\dev\repo\.worktrees\feat-m",
                            "status": "stopped",
                            "unread": false
                        },
                        "slot-b": {
                            "kind": "missionSlot",
                            "title": "Reviewer",
                            "runtime": "codex",
                            "cwd": r"C:\Users\dev\repo\.worktrees\feat-m",
                            "status": "working",
                            "unread": false
                        }
                    }
                }))
                .unwrap();

            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_worktrees(&fake);
            fake.set_overview(overview.clone());
            let window = add_window(&mut cx, &store, temp.path(), "remote-restore-delta");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();

            // 1. Finding #7b (chat): stale chat restore callback after offer dismissed/replaced is ignored!
            fake.queue_result(
                "resume",
                Err(remote_worktree_error(WorktreeError::branch_gone())),
            );
            window
                .update(&mut visual, |root, window, cx| {
                    let pane_id = root.front_page_layout().unwrap().focused_pane_id.clone();
                    root.resume_chat(&pane_id, "s-chat", window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            let stale_chat_offer = window
                .read_with(&visual, |root, _| {
                    let fb = root.navigation.chat_restore_fallback.as_ref().unwrap();
                    (
                        fb.offer_id,
                        fb.target.clone(),
                        fb.pane_id.clone(),
                        fb.session_id.clone(),
                    )
                })
                .unwrap();
            let resumes_before_stale = fake.request_count("resume");
            window
                .update(&mut visual, |root, window, cx| {
                    root.dismiss_chat_restore_fallback_offer(stale_chat_offer.0, cx);
                    // Fire the stale callback after dismissal: must send zero resume requests!
                    root.confirm_chat_restore_in_main_offer(
                        stale_chat_offer.0,
                        stale_chat_offer.1,
                        stale_chat_offer.2,
                        stale_chat_offer.3,
                        window,
                        cx,
                    );
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("resume"), resumes_before_stale);

            // 2. Finding #6: SidebarMenuAction::ResumeMission on a stopped zero-member remote
            //    mission opens the mission, preserves typed BranchGone, shows the Restore in main
            //    checkout banner, supports Cancel, and sends restoreInMain: true on confirm!
            fake.queue_result(
                "resumeMission",
                Err(remote_worktree_error(WorktreeError::branch_gone())),
            );
            let sidebar = window
                .read_with(&visual, |root, _| {
                    root.remote_client.workspace().unwrap().sidebar.clone()
                })
                .unwrap();
            window
                .update(&mut visual, |_, window, cx| {
                    sidebar.update(cx, |sidebar, cx| {
                        sidebar.test_resume_mission("m-zero".into(), window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            let ws = window
                .read_with(&visual, |root, _| {
                    root.remote_client.remote_mission_workspace().unwrap()
                })
                .unwrap();
            assert!(
                visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some(),
                "sidebar mission Resume must show Restore in main checkout banner on BranchGone"
            );
            let stale_mission_offer = ws.read_with(&visual, |ws, _| {
                let fb = ws.restore_fallback.as_ref().unwrap();
                assert_eq!(fb.mission_id, "m-zero");
                assert_eq!(fb.slot_session_id, None);
                (
                    fb.offer_id,
                    fb.target.clone(),
                    fb.mission_id.clone(),
                    fb.slot_session_id.clone(),
                )
            });
            // Dismiss via offer id, then fire stale callback -> zero extra resumeMission!
            let m_resumes_before_cancel = fake.request_count("resumeMission");
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.dismiss_mission_restore_fallback_offer(stale_mission_offer.0, cx);
                        ws.confirm_mission_restore_in_main_offer(
                            stale_mission_offer.0,
                            stale_mission_offer.1,
                            stale_mission_offer.2,
                            stale_mission_offer.3,
                            window,
                            cx,
                        );
                    });
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("resumeMission"), m_resumes_before_cancel);

            // Trigger sidebar Resume again -> push an unrelated full overview sync BEFORE
            // confirming to prove a stopped whole-mission fallback survives ordinary syncs!
            fake.queue_result(
                "resumeMission",
                Err(remote_worktree_error(WorktreeError::branch_gone())),
            );
            window
                .update(&mut visual, |_, window, cx| {
                    sidebar.update(cx, |sidebar, cx| {
                        sidebar.test_resume_mission("m-zero".into(), window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            let resumes_before_sync = fake.request_count("resumeMission");
            let mut synced_overview = overview.clone();
            synced_overview.sessions.get_mut("s-chat").unwrap().title =
                "Updated unrelated chat".into();
            fake.set_overview(synced_overview);
            visual.run_until_parked();
            assert_eq!(
                fake.request_count("resumeMission"),
                resumes_before_sync,
                "ordinary overview sync must not auto-retry resumeMission"
            );
            assert!(
                visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some(),
                "stopped whole-mission Restore in main checkout banner must survive ordinary overview sync"
            );
            ws.read_with(&visual, |ws, _| {
                let fb = ws
                    .restore_fallback
                    .as_ref()
                    .expect("stopped whole-mission restore fallback must stay usable after sync");
                assert_eq!(fb.mission_id, "m-zero");
                assert_eq!(fb.slot_session_id, None);
            });
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.confirm_mission_restore_in_main(None, window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            let m_resumes = action_trace(&fake, "resumeMission");
            assert_eq!(m_resumes.len(), resumes_before_sync + 1);
            assert_eq!(m_resumes.last().unwrap()["mission"], "m-zero");
            assert_eq!(m_resumes.last().unwrap()["restoreInMain"], true);

            // 2b. Finding #1: stale sidebar Resume for an archived/missing mission A when no tabs
            //     exist and only stopped mission B remains must send ZERO resumeMission requests!
            let no_tabs_only_b: runner_core::companion::Overview =
                serde_json::from_value(serde_json::json!({
                    "projects": [],
                    "tabs": [],
                    "missions": [
                        {
                            "id": "m-other-b",
                            "project": null,
                            "title": "Other stopped mission B",
                            "crew": "Duo",
                            "state": "stopped",
                            "pinned": false,
                            "members": [],
                            "asks": [],
                            "shells": []
                        }
                    ],
                    "sessions": {}
                }))
                .unwrap();
            fake.set_overview(no_tabs_only_b);
            visual.run_until_parked();
            let resumes_before_stale_sidebar = fake.request_count("resumeMission");
            window
                .update(&mut visual, |_, window, cx| {
                    sidebar.update(cx, |sidebar, cx| {
                        sidebar.test_resume_mission("m-stale-a".into(), window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(
                fake.request_count("resumeMission"),
                resumes_before_stale_sidebar,
                "stale sidebar Resume for missing mission A must never resume fallback mission B"
            );

            // Restore original overview for slot-isolation checks below.
            fake.set_overview(overview);
            visual.run_until_parked();

            // 3. Findings #7c & #7d: while `slot-a` has a restore fallback banner open,
            //    stopping unrelated `slot-b` neither clears `slot-a`'s banner NOR suppresses
            //    `slot-b`'s unrelated failure error!
            window
                .update(&mut visual, |root, _, cx| {
                    root.select_remote_item(RemoteItem::Mission("m-two".into()), cx);
                })
                .unwrap();
            visual.run_until_parked();
            fake.queue_result(
                "resume",
                Err(remote_worktree_error(WorktreeError::branch_gone())),
            );
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.act_on_slot(
                            "slot-a",
                            runner_app::ui::SessionControlKind::Resume,
                            window,
                            cx,
                        );
                    });
                })
                .unwrap();
            visual.run_until_parked();
            ws.read_with(&visual, |ws, _| {
                assert_eq!(
                    ws.restore_fallback
                        .as_ref()
                        .and_then(|fb| fb.slot_session_id.as_deref()),
                    Some("slot-a")
                );
            });
            fake.queue_result("stop", Err(ClientError::msg("unrelated stop failure")));
            window
                .update(&mut visual, |_, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.act_on_slot(
                            "slot-b",
                            runner_app::ui::SessionControlKind::Stop,
                            window,
                            cx,
                        );
                    });
                })
                .unwrap();
            visual.run_until_parked();
            ws.read_with(&visual, |ws, _| {
                assert_eq!(
                    ws.restore_fallback
                        .as_ref()
                        .and_then(|fb| fb.slot_session_id.as_deref()),
                    Some("slot-a"),
                    "unrelated slot action must not clear another slot's restore fallback"
                );
            });
            window
                .read_with(&visual, |root, _| {
                    let msg = root
                        .toasts
                        .active()
                        .map(|t| t.message.as_str())
                        .unwrap_or_default();
                    assert!(
                        msg.contains("unrelated stop failure"),
                        "unrelated action error must NOT be suppressed while a restore fallback banner exists: {msg:?}"
                    );
                })
                .unwrap();
        });
    }
}

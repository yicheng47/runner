use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, size, Context, Entity, FocusHandle, Modifiers, TestAppContext,
    VisualTestContext, Window, WindowHandle,
};
use runner_core::protocol::changes::{
    ChangedFile, ChangesBranches, ChangesCommits, ChangesTarget, CommitSummary, DiffCounts,
    ModeChange, RemoteBranches, MAX_COMMITS,
};
use runner_core::protocol::files::{FileStatus, WorktreeEntry, WorktreeKind};

use super::diff::DiffPos;
use super::model::{
    abbreviate_folder, base_chip_label, branch_header_label, build_base_picker_items,
    build_commit_rows, build_flat_rows, build_tree_rows, choose_initial_target,
    default_base_highlight, filter_base_picker_items, is_crlf_only_change, older_commits_hidden,
    reconcile_file_selection, BasePickerSection, CommitRow, FocusPlace, ListRow, SelectedTarget,
};
use super::ChangesView;
use crate::i18n::{self, Locale};
use crate::surfaces::files::picker::{
    checkout_session_labels, CheckoutSessionCandidate, CheckoutSessionKind,
};
use crate::surfaces::files::FilesPanel;
use crate::surfaces::side_panel::{PanelContext, PanelSubject, PanelSurface, Widened};

struct Host {
    panel: FilesPanel,
    context: Option<PanelContext>,
    outside_focus: FocusHandle,
    closed_panes: usize,
    app_zooms: Vec<&'static str>,
    tree_fits: bool,
    maximized: bool,
    maximize_requests: usize,
    show_files: bool,
}

impl Render for Host {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.context {
            Some(context) => {
                let settings = &crate::app_store::global_app_store(cx).read(cx).settings;
                let widened = Some(Widened {
                    file: if self.maximized {
                        960.
                    } else {
                        settings.file_viewer_width.max(288.)
                    },
                    tree: self.tree_fits,
                    tree_width: settings.file_tree_width,
                    standard: 288.,
                });
                let owner = cx.entity_id();
                let weak = cx.weak_entity();
                let on_request_maximize: crate::surfaces::side_panel::PanelMaximizeCallback =
                    std::rc::Rc::new(move |maximize, _, cx| {
                        let _ = weak.update(cx, |host, cx| {
                            host.maximized = maximize;
                            if maximize {
                                host.maximize_requests += 1;
                            }
                            cx.notify();
                        });
                    });
                if self.show_files {
                    if !self.maximized {
                        let _ = self.panel.show_with(context, widened, Some(owner), cx);
                    }
                    Some(self.panel.show_with_maximize(
                        context,
                        widened,
                        Some(owner),
                        self.maximized,
                        Some(on_request_maximize),
                        cx,
                    ))
                } else {
                    if !self.maximized {
                        let _ = self
                            .panel
                            .show_changes_with(context, widened, Some(owner), cx);
                    }
                    Some(self.panel.show_changes_with_maximize(
                        context,
                        widened,
                        Some(owner),
                        self.maximized,
                        Some(on_request_maximize),
                        cx,
                    ))
                }
            }
            None => {
                self.panel.hide(cx);
                None
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|host, _: &crate::CloseTab, _, _| host.closed_panes += 1))
            .on_action(cx.listener(|host, _: &crate::ZoomIn, _, _| host.app_zooms.push("in")))
            .on_action(cx.listener(|host, _: &crate::ZoomOut, _, _| host.app_zooms.push("out")))
            .child(div().id("outside-focus").track_focus(&self.outside_focus))
            .children(body)
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn real(path: &Path) -> PathBuf {
    if cfg!(windows) {
        path.to_path_buf()
    } else {
        path.canonicalize().unwrap()
    }
}

fn sql(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

struct Harness {
    _temp: tempfile::TempDir,
    repo_path: PathBuf,
    worktree: PathBuf,
    plain: PathBuf,
    _cx: TestAppContext,
    store: Entity<crate::app_store::AppStore>,
    host: WindowHandle<Host>,
    visual: VisualTestContext,
}

fn setup_repo(dir: &Path) {
    std::fs::create_dir_all(dir.join("src/sub")).unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/config"), "[core]\n\tautocrlf = false\n").unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join(".gitignore"), ".worktrees/\n").unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "fn alpha() {\n    let a = 1;\n}\n\nfn beta() {\n    let b = 2;\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/sub/util.rs"), "pub fn util() -> i32 { 1 }\n").unwrap();
    std::fs::write(dir.join("README.md"), "# Runner\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "initial commit"]);
}

fn harness(context: Option<PanelContext>) -> Harness {
    let temp = tempfile::tempdir().unwrap();
    let repo_path = temp.path().join("runner");
    setup_repo(&repo_path);
    let worktree = repo_path.join(".worktrees/feat-x");
    git(
        &repo_path,
        &["worktree", "add", "-q", "-b", "feat/x", ".worktrees/feat-x"],
    );
    // Put two commits on feat/x ahead of local main.
    std::fs::write(
        worktree.join("src/lib.rs"),
        "/*\nfn alpha() {\n    let a = 1;\n}\n*/\nfn alpha_v2() {\n    let a = 10;\n}\n\nfn beta() {\n    let b = 2;\n}\n",
    )
    .unwrap();
    git(&worktree, &["commit", "-q", "-am", "feat: rewrite alpha"]);

    std::fs::write(
        worktree.join("src/sub/added.rs"),
        "pub fn added() -> bool {\n    true\n}\n",
    )
    .unwrap();
    git(&worktree, &["add", "-A"]);
    git(&worktree, &["commit", "-q", "-m", "feat: add helper"]);

    let plain = temp.path().join("plain-dir");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("notes.txt"), "hello\n").unwrap();

    let repo_path = real(&repo_path);
    let worktree = real(&worktree);
    let plain = real(&plain);
    let missing = repo_path.join(".worktrees/gone");

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO projects (id, name, cwd, position, created_at)
                 VALUES ('runner', 'runner', '{repo}', 0, '2026-11-15T00:00:00Z');
                 INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
                 VALUES ('main-chat', 'stopped', 'shell', 'shell', '{repo}', 'runner'),
                        ('plain-chat', 'stopped', 'shell', 'shell', '{plain}', NULL),
                        ('outside', 'stopped', 'shell', 'shell', '{home}', NULL);
                 INSERT INTO missions (id, title, status, started_at, cwd, project_id)
                 VALUES ('on-worktree', 'M', 'running', '2026-11-15T00:00:00Z', '{worktree}', 'runner'),
                        ('gone', 'G', 'running', '2026-11-15T00:00:00Z', '{gone}', 'runner');",
                repo = sql(&repo_path),
                plain = sql(&plain),
                home = sql(temp.path()),
                worktree = sql(&worktree),
                gone = sql(&missing),
            ))
            .unwrap();
        // Save `plain` explicitly for `plain-chat` so it opens directly on that non-git folder.
        let _ = store.client.files_set_root(
            &runner_core::protocol::files::FilesSubject::Session("plain-chat".into()),
            Some(&plain),
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });

    let host = cx.add_window(|_, cx| Host {
        panel: FilesPanel::default(),
        context,
        outside_focus: cx.focus_handle(),
        closed_panes: 0,
        app_zooms: Vec::new(),
        tree_fits: true,
        maximized: false,
        maximize_requests: 0,
        show_files: false,
    });
    let visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(760.), px(900.)));
    let mut h = Harness {
        _temp: temp,
        repo_path,
        worktree,
        plain,
        _cx: cx,
        store,
        host,
        visual,
    };
    h.settle();
    h
}

fn mission_ctx(id: &str) -> PanelContext {
    PanelContext {
        subject: PanelSubject::Mission(id.into()),
        surface: PanelSurface::Mission,
        cwd: None,
        project: Some("runner".into()),
        remote: false,
        following: None,
        peer_root: None,
    }
}

fn chat_ctx(id: &str, project: Option<&str>, remote: bool) -> PanelContext {
    PanelContext {
        subject: PanelSubject::Session(id.into()),
        surface: PanelSurface::Chat,
        cwd: None,
        project: project.map(str::to_owned),
        remote,
        following: None,
        peer_root: None,
    }
}

struct ReadChanges<'a> {
    view: &'a ChangesView,
    cx: &'a gpui::App,
}

impl std::ops::Deref for ReadChanges<'_> {
    type Target = ChangesView;

    fn deref(&self) -> &Self::Target {
        self.view
    }
}

impl ReadChanges<'_> {
    fn widening(&self) -> Option<bool> {
        self.view.widening(self.cx)
    }

    fn unified_diff_view(&self) -> Option<Entity<super::UnifiedDiffView>> {
        self.view.unified_diff_view(self.cx)
    }

    fn is_diff_loading(&self) -> bool {
        self.view.is_diff_loading(self.cx)
    }

    fn loaded_diff_new_blob(&self) -> Option<String> {
        self.view
            .viewer()
            .read(self.cx)
            .loaded_diff_meta()
            .and_then(|(_, _, _, _, new_blob)| new_blob.map(str::to_owned))
    }

    fn held_diffs_len(&self) -> usize {
        self.view.viewer().read(self.cx).held_diffs_len()
    }

    fn active_diff_viewed(&self) -> Option<(bool, bool)> {
        self.view.viewer().read(self.cx).active_diff_viewed()
    }
}

impl Harness {
    fn settle(&mut self) {
        self.visual.run_until_parked();
    }

    fn wait(&mut self, what: &str, mut ready: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            self.visual.run_until_parked();
            if ready(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn has(&mut self, selector: impl Into<String>) -> bool {
        let selector: String = selector.into();
        self.visual.debug_bounds(selector.leak()).is_some()
    }

    fn click(&mut self, selector: impl Into<String>) {
        let selector: String = selector.into();
        let bounds = self
            .visual
            .debug_bounds(selector.clone().leak())
            .unwrap_or_else(|| panic!("missing selector {selector}"));
        self.visual
            .simulate_click(bounds.center(), Modifiers::default());
        self.settle();
    }

    fn double_click(&mut self, selector: impl Into<String>) {
        let selector: String = selector.into();
        let bounds = self
            .visual
            .debug_bounds(selector.clone().leak())
            .unwrap_or_else(|| panic!("missing selector {selector}"));
        for click_count in [1, 2] {
            self.visual.simulate_event(gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: bounds.center(),
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            });
            self.visual.simulate_event(gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position: bounds.center(),
                modifiers: Modifiers::default(),
                click_count,
            });
            self.settle();
        }
    }

    fn press(&mut self, key: &str) {
        self.visual.simulate_keystrokes(key);
        self.settle();
    }

    fn view(&mut self) -> Entity<ChangesView> {
        self.host
            .read_with(&self.visual, |host, _| {
                let subject = &host.context.as_ref().unwrap().subject;
                host.panel.changes_view(subject)
            })
            .unwrap()
            .expect("a shown ChangesView")
    }

    fn read<T>(&mut self, f: impl FnOnce(ReadChanges<'_>) -> T) -> T {
        let view = self.view();
        view.read_with(&self.visual, |v, cx| f(ReadChanges { view: v, cx }))
    }

    fn focused(&mut self, f: impl FnOnce(&ChangesView) -> &FocusHandle) -> bool {
        let view = self.view();
        self.host
            .update(&mut self.visual, |_, window, cx| {
                f(view.read(cx)).is_focused(window)
            })
            .unwrap()
    }

    fn show(&mut self, context: Option<PanelContext>) {
        self.host
            .update(&mut self.visual, |host, _, cx| {
                host.context = context;
                cx.notify();
            })
            .unwrap();
        self.settle();
    }

    fn set_show_files(&mut self, show_files: bool) {
        self.host
            .update(&mut self.visual, |host, _, cx| {
                host.show_files = show_files;
                cx.notify();
            })
            .unwrap();
        self.settle();
    }
}

fn sample_file(path: &str) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        status: FileStatus::Modified,
        counts: DiffCounts::Lines {
            added: 3,
            removed: 1,
        },
        old_blob_id: Some("111".into()),
        new_blob_id: Some("222".into()),
        viewed: false,
        changed_since_viewed: false,
    }
}

#[test]
fn flat_and_tree_grouping_sorts_by_path_and_collapses_folders() {
    let files = vec![
        sample_file("Cargo.toml"),
        sample_file("crates/runner-app/src/a.rs"),
        sample_file("crates/runner-app/src/b.rs"),
        sample_file("docs/spec.md"),
    ];
    let flat = build_flat_rows(&files);
    assert_eq!(flat.len(), 4);
    assert_eq!(
        flat[1],
        ListRow::File {
            file_index: 1,
            path: "crates/runner-app/src/a.rs".into(),
            name: "a.rs".into(),
            folder_hint: Some("crates/…/src".into()),
            depth: 0,
        }
    );

    let mut collapsed = BTreeSet::new();
    let tree = build_tree_rows(&files, &collapsed);
    let paths: Vec<&str> = tree.iter().map(ListRow::path).collect();
    assert_eq!(
        paths,
        vec![
            "crates",
            "crates/runner-app",
            "crates/runner-app/src",
            "crates/runner-app/src/a.rs",
            "crates/runner-app/src/b.rs",
            "docs",
            "docs/spec.md",
            "Cargo.toml",
        ]
    );

    collapsed.insert("crates/runner-app".into());
    let collapsed_tree = build_tree_rows(&files, &collapsed);
    let collapsed_paths: Vec<&str> = collapsed_tree.iter().map(ListRow::path).collect();
    assert_eq!(
        collapsed_paths,
        vec![
            "crates",
            "crates/runner-app",
            "docs",
            "docs/spec.md",
            "Cargo.toml"
        ]
    );
}

#[test]
fn opening_selection_branch_labels_and_base_chip_labels_cover_every_state() {
    let now = chrono::Utc::now();
    let commits = ChangesCommits {
        checkout_top: PathBuf::from("/tmp/repo"),
        branch: Some("feat/1141".into()),
        head_commit: Some("a1f3c9e".into()),
        base: Some("origin/main".into()),
        auto_base: Some("origin/main".into()),
        base_missing: false,
        commits: vec![
            CommitSummary {
                id: "a1f3c9e000".into(),
                short_id: "a1f3c9e".into(),
                subject: "merge main".into(),
                author: "Jason".into(),
                date: now,
                parent_count: 2,
            },
            CommitSummary {
                id: "7be20d4000".into(),
                short_id: "7be20d4".into(),
                subject: "normal commit".into(),
                author: "Jason".into(),
                date: now,
                parent_count: 1,
            },
            CommitSummary {
                id: "0c2ad18000".into(),
                short_id: "0c2ad18".into(),
                subject: "root commit".into(),
                author: "Jason".into(),
                date: now,
                parent_count: 0,
            },
        ],
        total: MAX_COMMITS + 5,
        worktrees: Vec::new(),
    };

    let detached = i18n::testing::with_locale(Locale::English, || {
        assert_eq!(
            choose_initial_target(&commits, 2),
            SelectedTarget::Uncommitted
        );
        assert_eq!(choose_initial_target(&commits, 0), SelectedTarget::Branch);
        let mut capped = commits.clone();
        capped.commits = (0..MAX_COMMITS)
            .map(|i| CommitSummary {
                id: format!("sha-{i:04}"),
                short_id: format!("s{i:04}"),
                subject: format!("commit {i}"),
                author: "Jason".into(),
                date: now,
                parent_count: 1,
            })
            .collect();
        assert_eq!(older_commits_hidden(&capped), 5);
        assert_eq!(branch_header_label(&commits), "feat/1141");
        assert_eq!(
            base_chip_label(None, Some(&commits)),
            ("Auto · origin/main".into(), false)
        );
        assert_eq!(
            base_chip_label(Some("feat/645-runnerd"), Some(&commits)),
            ("feat/645-runnerd".into(), true)
        );

        let unborn = ChangesCommits {
            checkout_top: PathBuf::from("/tmp/repo"),
            branch: Some("main".into()),
            head_commit: None,
            base: None,
            auto_base: None,
            base_missing: false,
            commits: Vec::new(),
            total: 0,
            worktrees: Vec::new(),
        };
        assert_eq!(
            choose_initial_target(&unborn, 0),
            SelectedTarget::Uncommitted
        );
        assert_eq!(
            build_commit_rows(&unborn, 0, 1),
            vec![CommitRow::Uncommitted { count: 1 }]
        );
        assert_eq!(
            base_chip_label(None, Some(&unborn)),
            ("Auto · none".into(), false)
        );

        let detached = ChangesCommits {
            branch: None,
            head_commit: Some("deadbee".into()),
            ..commits
        };
        assert_eq!(branch_header_label(&detached), "detached at deadbee");
        detached
    });

    i18n::testing::with_locale(Locale::SimplifiedChinese, || {
        assert_eq!(branch_header_label(&detached), "游离于 deadbee");
        assert_eq!(
            base_chip_label(None, Some(&detached)),
            ("自动 · origin/main".into(), false)
        );
    });
}

#[test]
fn crlf_only_detection_and_selection_reconciliation() {
    assert!(is_crlf_only_change(
        b"one\ntwo\n",
        b"one\r\ntwo\r\n",
        None,
        false
    ));
    assert!(is_crlf_only_change(
        b"one\r\ntwo\r\n",
        b"one\ntwo\n",
        None,
        false
    ));
    assert!(!is_crlf_only_change(b"one\n", b"one\n", None, false));
    assert!(!is_crlf_only_change(b"one\n", b"two\r\n", None, false));
    assert!(!is_crlf_only_change(
        b"one\n",
        b"one\r\n",
        Some(&ModeChange {
            old: "100644".into(),
            new: "100755".into(),
        }),
        false
    ));
    assert!(!is_crlf_only_change(b"one\n", b"one\r\n", None, true));

    assert_eq!(abbreviate_folder("README.md"), None);
    assert_eq!(abbreviate_folder("src/lib.rs"), Some("src".into()));
    assert_eq!(
        abbreviate_folder("crates/runner-app/src/surfaces/mod.rs"),
        Some("crates/…/surfaces".into())
    );

    let files = vec![sample_file("a.rs"), sample_file("c.rs")];
    let flat_rows = build_flat_rows(&files);
    assert_eq!(
        reconcile_file_selection(Some("a.rs"), &files, &flat_rows, false),
        Some("a.rs".into())
    );
    assert_eq!(
        reconcile_file_selection(Some("b.rs"), &files, &flat_rows, false),
        Some("c.rs".into())
    );
    assert_eq!(
        reconcile_file_selection(Some("z.rs"), &files, &flat_rows, false),
        Some("c.rs".into())
    );

    // Removing both an earlier row (`binary.bin`) and the selected row (`long.txt`) in one refresh
    // must advance to `mode.sh`, NOT skip it to `rename-old.txt`.
    let surviving = vec![
        sample_file("conflict.txt"),
        sample_file("delete-me.txt"),
        sample_file("large.txt"),
        sample_file("line-endings.txt"),
        sample_file("mode.sh"),
        sample_file("rename-old.txt"),
    ];
    let surviving_flat = build_flat_rows(&surviving);
    assert_eq!(
        reconcile_file_selection(Some("long.txt"), &surviving, &surviving_flat, false),
        Some("mode.sh".into())
    );

    // Tree mode orders folders before root files (`crates/a.rs`, `docs/spec.md`, `Cargo.toml`, `README.md`),
    // so removing `docs/spec.md` advances to `Cargo.toml` even though `"Cargo.toml" < "docs/spec.md"` in ASCII.
    let tree_files = vec![
        sample_file("Cargo.toml"),
        sample_file("README.md"),
        sample_file("crates/a.rs"),
    ];
    let tree_rows = build_tree_rows(&tree_files, &BTreeSet::new());
    assert_eq!(
        reconcile_file_selection(Some("docs/spec.md"), &tree_files, &tree_rows, true),
        Some("Cargo.toml".into())
    );
}

#[test]
fn worktree_opens_on_all_changes_or_uncommitted_and_switches_commits() {
    let mut h = harness(Some(mission_ctx("on-worktree")));
    h.wait("All changes list", |h| h.has("CHANGES_ROW src/lib.rs"));
    // C1: Changes starts compact with no diff open until a file is clicked.
    assert!(!h.has("CHANGES_DIFF_CODE"));
    assert_eq!(h.read(|v| v.widening()), None);
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("All changes diff", |h| h.has("CHANGES_DIFF_CODE"));
    assert_eq!(h.read(|v| v.widening()), Some(true));
    assert_eq!(
        h.read(|v| v.selected_target().cloned()),
        Some(SelectedTarget::Branch)
    );
    assert!(h.has("CHANGES_COMMIT_ALL"));
    assert!(h.has("CHANGES_COMMIT_UNCOMMITTED"));
    assert!(h.has("CHANGES_ROW src/lib.rs"));
    assert!(h.has("CHANGES_ROW src/sub/added.rs"));
    // Clicking `×` closes the diff tab and shrinks back to compact list-only.
    h.click("FILE_TAB_CLOSE src/lib.rs");
    assert!(!h.has("CHANGES_DIFF_CODE"));
    assert_eq!(h.read(|v| v.widening()), None);

    // Add an uncommitted edit: live or freshly opened view excludes uncommitted from All changes.
    std::fs::write(h.worktree.join("dirty.txt"), "uncommitted\n").unwrap();
    h.show(None);
    // Reset to test opening selection on a dirty worktree via main-chat vs worktree:
    let mut h2 = harness(None);
    std::fs::write(h2.worktree.join("dirty.txt"), "uncommitted\n").unwrap();
    h2.show(Some(mission_ctx("on-worktree")));
    h2.wait("Uncommitted diff", |h| h.has("CHANGES_ROW dirty.txt"));
    assert_eq!(
        h2.read(|v| v.selected_target().cloned()),
        Some(SelectedTarget::Uncommitted)
    );

    // Clicking All changes excludes dirty.txt and shows only the committed branch files.
    h2.click("CHANGES_COMMIT_ALL");
    h2.wait("All changes files", |h| {
        h.has("CHANGES_ROW src/lib.rs") && !h.has("CHANGES_ROW dirty.txt")
    });
    assert!(h2.has("CHANGES_ROW src/sub/added.rs"));
}

#[test]
fn flat_and_tree_switch_persists_in_settings_and_toggles_folders() {
    let mut h = harness(Some(mission_ctx("on-worktree")));
    h.wait("All changes loaded", |h| {
        h.has("CHANGES_ROW src/sub/added.rs")
    });
    assert!(!h.has("CHANGES_FOLDER src"));

    h.click("CHANGES_MODE_TREE");
    h.wait("Tree folder rows", |h| h.has("CHANGES_FOLDER src"));
    assert!(h
        .store
        .read_with(&h.visual, |store, _| store.settings.changes_tree_view));
    assert!(h.has("CHANGES_FOLDER src/sub"));
    assert!(h.has("CHANGES_ROW src/sub/added.rs"));

    // Clicking a folder collapses its subtree.
    h.click("CHANGES_FOLDER src/sub");
    assert!(!h.has("CHANGES_ROW src/sub/added.rs"));
    h.click("CHANGES_FOLDER src/sub");
    assert!(h.has("CHANGES_ROW src/sub/added.rs"));

    h.click("CHANGES_MODE_FLAT");
    assert!(!h.has("CHANGES_FOLDER src"));
    assert!(!h
        .store
        .read_with(&h.visual, |store, _| store.settings.changes_tree_view));
}

#[test]
fn keyboard_moves_focus_between_commits_files_and_diff_and_jumps_hunks() {
    let mut h = harness(None);
    // Create a file with two separated hunks on feat/x so `]` and `[` jump between them.
    let mut lines: Vec<String> = (1..=30).map(|i| format!("let line_{i} = {i};")).collect();
    std::fs::write(h.worktree.join("two_hunks.rs"), lines.join("\n") + "\n").unwrap();
    git(&h.worktree, &["add", "two_hunks.rs"]);
    git(&h.worktree, &["commit", "-q", "-m", "add two_hunks"]);
    lines[1] = format!("let line_2 = {};", "x".repeat(200));
    lines[27] = "let line_28 = 2800;".into();
    std::fs::write(h.worktree.join("two_hunks.rs"), lines.join("\n") + "\n").unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("two_hunks row", |h| h.has("CHANGES_ROW two_hunks.rs"));
    h.click("CHANGES_ROW two_hunks.rs");
    h.wait("two_hunks diff", |h| h.has("CHANGES_DIFF_CODE"));
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("two_hunks.rs".into())
    );
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Files);

    h.press("space");
    assert!(h.read(|v| {
        match &v.body {
            super::Body::Root(s) => s.files[0].viewed,
            _ => false,
        }
    }));

    // Tab moves to Commits, where Space does NOT toggle viewed.
    h.press("tab");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Commits);
    h.press("space");
    assert!(h.read(|v| {
        match &v.body {
            super::Body::Root(s) => s.files[0].viewed,
            _ => false,
        }
    }));

    // Shift-Tab returns to Files.
    h.press("shift-tab");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Files);

    // Enter enters the diff; `j` moves cursor line, `]` jumps to hunk 2, `[` jumps back to hunk 1, Esc returns to list.
    h.press("enter");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Diff);
    let diff = h.read(|v| v.unified_diff_view()).unwrap();
    let initial_row = diff.read_with(&h.visual, |d, _| d.cursor_row());
    h.press("j");
    let stepped_row = diff.read_with(&h.visual, |d, _| d.cursor_row());
    assert_eq!(stepped_row, initial_row + 1);

    h.press("]");
    let second_hunk_row = diff.read_with(&h.visual, |d, _| d.cursor_row());
    assert!(
        second_hunk_row > stepped_row,
        "{second_hunk_row} vs {stepped_row}"
    );

    h.press("[");
    let back_row = diff.read_with(&h.visual, |d, _| d.cursor_row());
    assert!(back_row < second_hunk_row);

    h.press("right");
    let scrolled_x = diff.read_with(&h.visual, |d, _| d.scroll_offset().x);
    assert!(
        scrolled_x > px(0.),
        "right arrow scrolls sideways: {scrolled_x:?}"
    );
    h.press("left");
    let scrolled_back_x = diff.read_with(&h.visual, |d, _| d.scroll_offset().x);
    assert!(
        scrolled_back_x < scrolled_x,
        "{scrolled_back_x:?} vs {scrolled_x:?}"
    );

    h.press("escape");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Files);
}

#[test]
fn unified_diff_highlights_both_versions_and_copies_without_gutter() {
    let mut h = harness(Some(mission_ctx("on-worktree")));
    h.wait("src/lib.rs row", |h| h.has("CHANGES_ROW src/lib.rs"));
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff", |h| h.has("CHANGES_DIFF_CODE"));
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("src/lib.rs".into())
    );

    let diff = h.read(|v| v.unified_diff_view()).unwrap();
    h.wait("two-version syntax highlights", |h| {
        let (old_hl, new_hl) = diff.read_with(&h.visual, |d, _| d.has_highlights());
        old_hl && new_hl
    });

    // Select across row 0 (@@ hunk header) through row 4 and verify selected_text omits @@ and gutter.
    diff.update(&mut h.visual, |d, cx| {
        d.set_selection_for_test(
            DiffPos { row: 0, offset: 0 },
            DiffPos {
                row: 3,
                offset: 100,
            },
            cx,
        );
    });
    let copied = diff
        .read_with(&h.visual, |d, _| d.selected_text())
        .expect("selected text");
    assert!(
        !copied.contains("@@"),
        "copied text must exclude hunk header: {copied:?}"
    );
    assert!(
        copied.contains("fn alpha()"),
        "copied text has code: {copied:?}"
    );
}

#[test]
fn viewed_marks_toggle_at_end_of_diff_sync_across_clients_and_turn_amber_on_edit() {
    let mut h = harness(None);
    std::fs::write(h.worktree.join("tracked.rs"), "fn v1() {}\n").unwrap();
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("tracked.rs row", |h| h.has("CHANGES_ROW tracked.rs"));
    h.click("CHANGES_ROW tracked.rs");
    h.wait("tracked.rs diff", |h| h.has("CHANGES_DIFF_VIEWED"));

    // Click end-of-diff viewed checkbox.
    h.click("CHANGES_DIFF_VIEWED");
    h.wait("daemon recorded viewed mark", |h| {
        let files = h.store.read_with(&h.visual, |store, _| {
            store
                .client
                .changes_files(&h.worktree, &ChangesTarget::Uncommitted, None)
                .unwrap()
        });
        files.totals.viewed == 1
    });

    // Edit tracked.rs -> mark clears and turns changed_since_viewed!
    std::fs::write(h.worktree.join("tracked.rs"), "fn v2() {}\n").unwrap();
    let view = h.view();
    let root = h.worktree.clone();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            crate::surfaces::files::FilesEvent::Changed(
                runner_core::protocol::files::FilesChanged {
                    root,
                    paths: vec!["tracked.rs".into()],
                    folders: vec!["".into()],
                    root_missing: false,
                    watch_id: 0,
                    flush_seq: None,
                },
            ),
            cx,
        );
    });
    h.wait("changed_since_viewed after edit", |h| {
        h.read(|v| match &v.body {
            super::Body::Root(s) => s
                .files
                .iter()
                .find(|f| f.path == "tracked.rs")
                .is_some_and(|f| !f.viewed && f.changed_since_viewed),
            _ => false,
        })
    });
}

#[test]
fn edge_placeholders_and_root_states_render_expected_screens() {
    let mut h = harness(None);
    // CRLF-only modification on README.md, binary file, and mode-only file.
    std::fs::write(h.worktree.join("README.md"), b"# Runner\r\n").unwrap();
    std::fs::write(h.worktree.join("icon.bin"), b"\x00\x01\x02\x03").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            h.worktree.join("src/sub/util.rs"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("README.md row", |h| h.has("CHANGES_ROW README.md"));
    h.click("CHANGES_ROW README.md");
    h.wait("README.md CRLF placeholder", |h| {
        h.has("CHANGES_PLACEHOLDER_CRLF")
    });

    h.click("CHANGES_ROW icon.bin");
    h.wait("binary placeholder", |h| {
        h.has("CHANGES_PLACEHOLDER_BINARY")
    });
    assert!(h.has("CHANGES_OPEN_DEFAULT_APP"));

    #[cfg(unix)]
    {
        h.click("CHANGES_ROW src/sub/util.rs");
        h.wait("mode-only placeholder", |h| {
            h.has("CHANGES_PLACEHOLDER_MODE")
        });
    }

    // Remote, Choose, Missing, and NotInGit states.
    h.show(Some(chat_ctx("main-chat", Some("runner"), true)));
    h.wait("remote screen", |h| h.has("CHANGES_REMOTE"));

    h.show(Some(chat_ctx("outside", None, false)));
    h.wait("choose screen", |h| h.has("CHANGES_CHOOSE"));

    h.show(Some(mission_ctx("gone")));
    h.wait("missing screen", |h| h.has("CHANGES_MISSING"));

    let plain = h.plain.clone();
    let _ = plain;
    h.show(Some(chat_ctx("plain-chat", None, false)));
    h.wait("not-in-git screen", |h| h.has("CHANGES_NOT_GIT"));
}

#[test]
fn diff_footer_viewed_mark_binds_to_displayed_blob_version_across_races() {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };

    for control in ["CHANGES_DIFF_VIEWED", "CHANGES_HEADER_VIEWED"] {
        let mut h = harness(None);
        std::fs::write(h.worktree.join("tracked.rs"), "fn v1() {}\n").unwrap();
        let worktree_path = h.worktree.clone();
        let events = h
            .store
            .read_with(&h.visual, |store, _| store.test_core.events.clone());
        let mut sent = events.subscribe();

        h.show(Some(mission_ctx("on-worktree")));
        // Require observed startup FILES_STATUS_EVENT before probing live watcher delivery.
        let mut saw_startup = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !saw_startup {
            h.visual.run_until_parked();
            loop {
                match sent.try_recv() {
                    Ok(event) if event.name == FILES_STATUS_EVENT => {
                        if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                            |update| {
                                runner_core::app_paths::same_checkout_path(
                                    &update.root,
                                    &worktree_path,
                                )
                            },
                        ) {
                            saw_startup = true;
                            break;
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            if !saw_startup {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(
            saw_startup,
            "{control}: timed out waiting for startup FILES_STATUS_EVENT"
        );

        // Prove the OS watcher is delivering live edits via an independent sentinel before writing
        // the target file once.
        let sentinel = worktree_path.join(".watch-ready");
        std::fs::write(&sentinel, "ready\n").unwrap();
        let mut saw_changed = false;
        let mut saw_status = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !(saw_changed && saw_status) {
            h.visual.run_until_parked();
            loop {
                match sent.try_recv() {
                    Ok(event) if event.name == FILES_CHANGED_EVENT => {
                        if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(
                            |changed| {
                                runner_core::app_paths::same_checkout_path(
                                    &changed.root,
                                    &worktree_path,
                                ) && (changed.paths.iter().any(|p| p == ".watch-ready")
                                    || (changed.paths.is_empty() && changed.folders == [""]))
                            },
                        ) {
                            saw_changed = true;
                        }
                    }
                    Ok(event) if event.name == FILES_STATUS_EVENT => {
                        if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                            |update| {
                                runner_core::app_paths::same_checkout_path(
                                    &update.root,
                                    &worktree_path,
                                ) && update
                                    .status
                                    .entries
                                    .iter()
                                    .any(|e| e.path == ".watch-ready")
                            },
                        ) {
                            saw_status = true;
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            if !(saw_changed && saw_status) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(
            saw_changed && saw_status,
            "{control}: timed out waiting for sentinel readiness (saw_changed={saw_changed}, saw_status={saw_status})"
        );
        std::fs::remove_file(&sentinel).unwrap();
        h.wait("sentinel removed from Changes list", |h| {
            h.has("CHANGES_ROW tracked.rs") && !h.has("CHANGES_ROW .watch-ready")
        });

        h.click("CHANGES_ROW tracked.rs");
        h.wait("tracked.rs v1 diff", |h| h.has(control));

        let v1_blob = h
            .read(|v| v.loaded_diff_new_blob())
            .expect("v1 new_blob_id");

        // Hold incoming diff loads so `state.files` advances to v2 via the real watcher while
        // `LoadedDiff` still displays v1 (single write, no retries or synthetic event injection).
        let view = h.view();
        view.update(&mut h.visual, |v, cx| v.set_hold_diffs(true, cx));

        let tracked = h.worktree.join("tracked.rs");
        std::fs::write(&tracked, "fn v2() {}\n").unwrap();
        h.wait("list updated to v2 while diff still holds v1", |h| {
            h.read(|v| match &v.body {
                super::Body::Root(s) => s
                    .files
                    .iter()
                    .find(|f| f.path == "tracked.rs")
                    .and_then(|f| f.new_blob_id.as_ref())
                    .is_some_and(|blob| blob != &v1_blob),
                _ => false,
            })
        });
        assert_eq!(
            h.read(|v| v.loaded_diff_new_blob()),
            Some(v1_blob.clone()),
            "{control}: displayed diff must still be v1 while v2 load is in flight"
        );

        // Clicking the Viewed control now marks v1 (what the user actually saw), NOT unseen v2!
        h.click(control);
        h.wait("v2 list row shows unviewed + changed_since_viewed", |h| {
            h.read(|v| match &v.body {
                super::Body::Root(s) => s
                    .files
                    .iter()
                    .find(|f| f.path == "tracked.rs")
                    .is_some_and(|f| !f.viewed && f.changed_since_viewed),
                _ => false,
            })
        });

        // Wait for initial v1 highlights AND the held v2 diff reply before releasing.
        let diff = h.read(|v| v.unified_diff_view()).unwrap();
        h.wait("v1 highlights and held v2 diff ready", |h| {
            diff.read_with(&h.visual, |d, _| d.has_highlights().1)
                && h.read(|v| v.held_diffs_len() > 0)
        });
        view.update(&mut h.visual, |v, cx| {
            v.set_hold_diffs(false, cx);
            assert!(v.release_held_diffs(cx) >= 1);
        });
        h.wait("v2 diff applied", |h| {
            h.read(|v| v.loaded_diff_new_blob().is_some_and(|blob| blob != v1_blob))
        });
        assert_eq!(h.read(|v| v.active_diff_viewed()), Some((false, true)));

        // Reverse race: `changes_diff` returns v3 BEFORE `state.files` refreshes from v2.
        let v2_blob = h
            .read(|v| v.loaded_diff_new_blob())
            .expect("v2 new_blob_id");
        view.update(&mut h.visual, |v, _| v.set_hold_snapshots(true));
        std::fs::write(&tracked, "fn v3() {}\n").unwrap();
        view.update(&mut h.visual, |v, cx| {
            v.reload_diff_for_test("tracked.rs", cx)
        });

        h.wait("diff updated to v3 while list still holds v2", |h| {
            h.read(|v| v.loaded_diff_new_blob().is_some_and(|blob| blob != v2_blob))
        });
        assert_eq!(
            h.read(|v| match &v.body {
                super::Body::Root(s) => s
                    .files
                    .iter()
                    .find(|f| f.path == "tracked.rs")
                    .and_then(|f| f.new_blob_id.clone()),
                _ => None,
            }),
            Some(v2_blob),
            "{control}: list still holds v2 before snapshot release"
        );

        // Clicking the Viewed control now marks v3 (the displayed diff), NOT v2 in `state.files`.
        h.click(control);
        // Wait for the watcher-driven snapshot to be held before releasing it.
        h.wait("v3 snapshot held", |h| {
            h.read(|v| !v.held_snapshots.is_empty())
        });
        view.update(&mut h.visual, |v, _| {
            v.set_hold_snapshots(false);
            assert!(v.release_held_snapshots() >= 1);
        });
        h.wait("v3 marked viewed in daemon and list", |h| {
            h.read(|v| match &v.body {
                super::Body::Root(s) => s
                    .files
                    .iter()
                    .find(|f| f.path == "tracked.rs")
                    .is_some_and(|f| f.viewed && !f.changed_since_viewed),
                _ => false,
            })
        });
    }
}

#[test]
fn changes_narrow_sheet_hides_list_column_when_widened_tree_is_false_and_restores_on_close() {
    let mut h = harness(None);
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("src/lib.rs row", |h| h.has("CHANGES_ROW src/lib.rs"));
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff", |h| h.has("CHANGES_DIFF_CODE"));
    assert!(h.has("FILE_TREE_GUTTER"));

    // Simulate a 500 px narrow sheet where compute_panel_layout drops the list column (`tree: false`).
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.tree_fits = false;
            cx.notify();
        })
        .unwrap();
    h.visual.simulate_resize(size(px(420.), px(800.)));
    h.settle();
    assert!(h.has("CHANGES_DIFF_COLUMN"));
    assert!(
        !h.has("FILE_TREE_GUTTER"),
        "list column and resize gutter must hide when widened.tree is false"
    );
    assert!(
        !h.has("CHANGES_ROW src/lib.rs"),
        "list column must not shrink the narrow sheet diff"
    );

    // Clicking × closes the diff tab and restores the full-width Changes list rail.
    h.click("FILE_TAB_CLOSE src/lib.rs");
    h.wait("list restores on close", |h| {
        h.has("CHANGES_ROW src/lib.rs")
    });
    assert!(!h.has("CHANGES_DIFF_COLUMN"));
}

#[test]
fn enter_while_diff_is_loading_focuses_diff_on_arrival_without_stealing_if_focus_moved() {
    let mut h = harness(None);
    let mut lines: Vec<String> = (1..=30).map(|i| format!("let line_{i} = {i};")).collect();
    std::fs::write(h.worktree.join("two_hunks.rs"), lines.join("\n") + "\n").unwrap();
    std::fs::write(h.worktree.join("alpha.rs"), "pub fn alpha() {}\n").unwrap();
    git(&h.worktree, &["add", "two_hunks.rs", "alpha.rs"]);
    git(&h.worktree, &["commit", "-q", "-m", "add test files"]);
    std::fs::write(h.worktree.join("alpha.rs"), "pub fn alpha_next() {}\n").unwrap();
    lines[1] = "let line_2 = 200;".into();
    lines[27] = "let line_28 = 2800;".into();
    std::fs::write(h.worktree.join("two_hunks.rs"), lines.join("\n") + "\n").unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("alpha.rs row", |h| h.has("CHANGES_ROW alpha.rs"));
    h.click("CHANGES_ROW alpha.rs");
    h.wait("alpha.rs diff", |h| h.has("CHANGES_DIFF_CODE"));

    // A live watcher refresh can queue another reply while a diff is held.
    // 1. Hold diff loads, select `two_hunks.rs`, press Enter while Loading -> focus transfers on arrival.
    let view = h.view();
    view.update(&mut h.visual, |v, cx| v.set_hold_diffs(true, cx));
    h.press("down");
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("two_hunks.rs".into())
    );
    assert!(h.read(|v| v.is_diff_loading()));

    h.press("enter");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Diff);

    view.update(&mut h.visual, |v, cx| {
        v.set_hold_diffs(false, cx);
        assert!(v.release_held_diffs(cx) >= 1);
    });
    h.wait("two_hunks.rs diff arrived", |h| h.has("CHANGES_DIFF_CODE"));

    let diff = h.read(|v| v.unified_diff_view()).unwrap();
    let initial_row = diff.read_with(&h.visual, |d, _| d.cursor_row());
    h.press("j");
    let stepped_row = diff.read_with(&h.visual, |d, _| d.cursor_row());
    assert_eq!(stepped_row, initial_row + 1);
    h.press("]");
    assert!(diff.read_with(&h.visual, |d, _| d.cursor_row()) > stepped_row);
    h.press("escape");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Files);

    // 2. Press Enter while Loading, then press Escape BEFORE diff arrives -> keeps focus in list.
    view.update(&mut h.visual, |v, cx| v.set_hold_diffs(true, cx));
    h.press("up");
    assert!(h.read(|v| v.is_diff_loading()));
    h.press("enter");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Diff);
    h.press("escape");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Files);

    view.update(&mut h.visual, |v, cx| {
        v.set_hold_diffs(false, cx);
        assert!(v.release_held_diffs(cx) >= 1);
    });
    h.wait("alpha.rs diff arrived", |h| h.has("CHANGES_DIFF_CODE"));
    h.press("tab");
    assert_eq!(
        h.read(|v| v.focus_place()),
        FocusPlace::Commits,
        "list kept focus after Escape during loading"
    );
    h.press("shift-tab");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Files);

    // 3. Press Enter while Loading, then focus an outside view BEFORE diff arrives -> does not steal focus.
    view.update(&mut h.visual, |v, cx| v.set_hold_diffs(true, cx));
    h.press("down");
    assert!(h.read(|v| v.is_diff_loading()));
    h.press("enter");
    h.host
        .update(&mut h.visual, |host, window, cx| {
            host.outside_focus.focus(window, cx);
        })
        .unwrap();
    h.settle();

    view.update(&mut h.visual, |v, cx| {
        v.set_hold_diffs(false, cx);
        assert!(v.release_held_diffs(cx) >= 1);
    });
    h.wait("two_hunks.rs diff arrived without stealing focus", |h| {
        h.has("CHANGES_DIFF_CODE")
    });
    let outside_still_focused = h
        .host
        .update(&mut h.visual, |host, window, _| {
            host.outside_focus.is_focused(window)
        })
        .unwrap();
    assert!(
        outside_still_focused,
        "late diff completion must not steal focus from outside view"
    );
}

#[test]
fn tree_keyboard_expand_and_collapse_preserves_highlighted_folder_with_other_file_selected() {
    let mut h = harness(None);
    std::fs::create_dir_all(h.worktree.join("a_dir")).unwrap();
    std::fs::create_dir_all(h.worktree.join("b_dir")).unwrap();
    std::fs::write(h.worktree.join("a_dir/one.rs"), "pub fn one() {}\n").unwrap();
    std::fs::write(h.worktree.join("b_dir/two.rs"), "pub fn two() {}\n").unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("a_dir/one.rs diff", |h| h.has("CHANGES_ROW a_dir/one.rs"));
    h.click("CHANGES_MODE_TREE");
    h.wait("tree folders", |h| {
        h.has("CHANGES_FOLDER a_dir") && h.has("CHANGES_FOLDER b_dir")
    });

    // Select `a_dir/one.rs` (outside `b_dir`), then arrow down once onto folder `b_dir`.
    h.click("CHANGES_ROW a_dir/one.rs");
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("a_dir/one.rs".into())
    );
    h.press("down");
    assert_eq!(
        h.read(|v| v.highlighted_row().cloned()),
        Some(ListRow::Folder {
            path: "b_dir".into(),
            name: "b_dir".into(),
            depth: 0,
            expanded: true,
        })
    );
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("a_dir/one.rs".into())
    );

    // Left collapses `b_dir` and keeps highlight on `b_dir` (does NOT jump back to `a_dir/one.rs`).
    h.press("left");
    assert!(!h.has("CHANGES_ROW b_dir/two.rs"));
    assert_eq!(
        h.read(|v| v.highlighted_row().cloned()),
        Some(ListRow::Folder {
            path: "b_dir".into(),
            name: "b_dir".into(),
            depth: 0,
            expanded: false,
        })
    );
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("a_dir/one.rs".into())
    );

    // Right expands `b_dir` and still keeps highlight on `b_dir`, so Down steps into `b_dir/two.rs`.
    h.press("right");
    assert!(h.has("CHANGES_ROW b_dir/two.rs"));
    assert_eq!(
        h.read(|v| v.highlighted_row().cloned()),
        Some(ListRow::Folder {
            path: "b_dir".into(),
            name: "b_dir".into(),
            depth: 0,
            expanded: true,
        })
    );
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("a_dir/one.rs".into())
    );

    h.press("down");
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("b_dir/two.rs".into())
    );

    // Left on a child file highlights its parent folder `b_dir`, and Left again collapses `b_dir`
    // (hiding `selected_path`) while keeping highlight on `b_dir`.
    h.press("left");
    assert_eq!(
        h.read(|v| v.highlighted_row().map(|r| r.path().to_owned())),
        Some("b_dir".into())
    );
    h.press("left");
    assert!(!h.has("CHANGES_ROW b_dir/two.rs"));
    assert_eq!(
        h.read(|v| v.highlighted_row().cloned()),
        Some(ListRow::Folder {
            path: "b_dir".into(),
            name: "b_dir".into(),
            depth: 0,
            expanded: false,
        })
    );
}

#[test]
fn removing_root_after_load_transitions_to_missing_when_shown_or_reopened() {
    let mut h = harness(None);
    let wt_live = h.repo_path.join(".worktrees/wt-live");
    let wt_target = h.repo_path.join(".worktrees/wt-target");
    let wt_hidden = h.repo_path.join(".worktrees/wt-hidden");
    for (branch, rel, dir) in [
        ("feat/live", ".worktrees/wt-live", &wt_live),
        ("feat/target", ".worktrees/wt-target", &wt_target),
        ("feat/hidden", ".worktrees/wt-hidden", &wt_hidden),
    ] {
        git(&h.repo_path, &["worktree", "add", "-q", "-b", branch, rel]);
        std::fs::write(dir.join("src/lib.rs"), "fn changed() {}\n").unwrap();
    }
    let wt_live = real(&wt_live);
    let wt_target = real(&wt_target);
    let wt_hidden = real(&wt_hidden);

    h.store.update(&mut h._cx, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO missions (id, title, status, started_at, cwd, project_id)
                 VALUES ('m-live', 'L', 'running', '2026-11-15T00:00:00Z', '{live}', 'runner'),
                        ('m-target', 'T', 'running', '2026-11-15T00:00:00Z', '{target}', 'runner'),
                        ('m-hidden', 'H', 'running', '2026-11-15T00:00:00Z', '{hidden}', 'runner');",
                live = sql(&wt_live),
                target = sql(&wt_target),
                hidden = sql(&wt_hidden),
            ))
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });

    let events = h
        .store
        .read_with(&h.visual, |store, _| store.test_core.events.clone());
    let wait_for_event =
        |h: &mut Harness,
         sent: &mut tokio::sync::broadcast::Receiver<runner_daemon::events::AppEvent>,
         root: &Path,
         desc: &str,
         pred: &dyn Fn(&runner_daemon::events::AppEvent) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                h.visual.run_until_parked();
                loop {
                    match sent.try_recv() {
                        Ok(event) if pred(&event) => return,
                        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                        Err(_) => break,
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("timed out waiting for {desc} on {}", root.display());
        };
    let open_and_await_watcher = |h: &mut Harness, mission_id: &str, root: &Path, label: &str| {
        use runner_core::protocol::files::{
            FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
        };
        let mut sent = events.subscribe();
        h.show(Some(mission_ctx(mission_id)));
        wait_for_event(h, &mut sent, root, "initial FILES_STATUS_EVENT", &|event| {
            event.name == FILES_STATUS_EVENT
                && serde_json::from_value::<FilesStatusChanged>(event.payload.clone()).is_ok_and(
                    |update| runner_core::app_paths::same_checkout_path(&update.root, root),
                )
        });
        h.wait(label, |h| h.has("CHANGES_ROW src/lib.rs"));
        h.click("CHANGES_ROW src/lib.rs");
        h.wait(label, |h| h.has("CHANGES_DIFF_CODE"));

        // Write a sentinel file and wait for both the OS watcher change event and
        // a status snapshot listing `.watch-ready` (in either order, since polling
        // emits Status before Changed).
        std::fs::write(root.join(".watch-ready"), "ready\n").unwrap();
        let mut saw_changed = false;
        let mut saw_status = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !(saw_changed && saw_status) {
            h.visual.run_until_parked();
            loop {
                match sent.try_recv() {
                    Ok(event) if event.name == FILES_CHANGED_EVENT => {
                        if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(
                            |changed| {
                                runner_core::app_paths::same_checkout_path(&changed.root, root)
                                    && (changed.paths.iter().any(|path| path == ".watch-ready")
                                        || (changed.paths.is_empty() && changed.folders == [""]))
                            },
                        ) {
                            saw_changed = true;
                        }
                    }
                    Ok(event) if event.name == FILES_STATUS_EVENT => {
                        if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                            |update| {
                                runner_core::app_paths::same_checkout_path(&update.root, root)
                                    && update
                                        .status
                                        .entries
                                        .iter()
                                        .any(|entry| entry.path == ".watch-ready")
                            },
                        ) {
                            saw_status = true;
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            if !(saw_changed && saw_status) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(
            saw_changed && saw_status,
            "timed out waiting for sentinel readiness on {} (saw_changed={saw_changed}, saw_status={saw_status})",
            root.display()
        );
        h.settle();
        h.wait(label, |h| h.has("CHANGES_ROW src/lib.rs"));
        h.click("CHANGES_ROW src/lib.rs");
        h.wait(label, |h| h.has("CHANGES_DIFF_CODE"));
        assert!(
            h.store
                .read_with(&h.visual, |store, _| store.test_core.files.watched_roots())
                .iter()
                .any(|watched| runner_core::app_paths::same_checkout_path(watched, root)),
            "watcher must stay subscribed to {}",
            root.display()
        );
        while !matches!(
            sent.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty
                | tokio::sync::broadcast::error::TryRecvError::Closed)
        ) {}
        sent
    };
    let remove_checkout = |h: &mut Harness, root: &Path| {
        h.wait(
            &format!("removal of {}", root.display()),
            |_| match std::fs::remove_dir_all(root) {
                Ok(()) => true,
                Err(error) if cfg!(windows) && error.raw_os_error() == Some(32) => false,
                Err(error) => panic!("removing {}: {error}", root.display()),
            },
        );
    };

    // 1. Removed while shown -> production watcher detects removal, emits FILES_CHANGED_EVENT,
    // unwatches the gone root, and resolves Changes to Missing while clearing stale list/diff.
    let mut sent_live = open_and_await_watcher(&mut h, "m-live", &wt_live, "m-live diff");
    remove_checkout(&mut h, &wt_live);
    h.wait("m-live missing screen", |h| h.has("CHANGES_MISSING"));
    assert!(!h.has("CHANGES_DIFF_CODE"));
    assert!(!h.has("CHANGES_ROW src/lib.rs"));
    wait_for_event(
        &mut h,
        &mut sent_live,
        &wt_live,
        "removal FILES_CHANGED_EVENT",
        &|event| {
            event.name == runner_core::protocol::files::FILES_CHANGED_EVENT
                && serde_json::from_value::<runner_core::protocol::files::FilesChanged>(
                    event.payload.clone(),
                )
                .is_ok_and(|changed| {
                    runner_core::app_paths::same_checkout_path(&changed.root, &wt_live)
                        && changed.folders == [""]
                        && changed.paths.is_empty()
                })
        },
    );
    h.wait("m-live unwatches removed root", |h| {
        let watched = h
            .store
            .read_with(&h.visual, |store, _| store.test_core.files.watched_roots());
        !watched
            .iter()
            .any(|root| runner_core::app_paths::same_checkout_path(root, &wt_live))
    });

    // 2. Removed while shown -> target switch (`select_target`) resolves to Missing and clears stale UI.
    let _sent_target = open_and_await_watcher(&mut h, "m-target", &wt_target, "m-target diff");
    remove_checkout(&mut h, &wt_target);
    let target_view = h.view();
    target_view.update(&mut h.visual, |v, cx| {
        let head = match &v.body {
            super::Body::Root(s) => s.commits.as_ref().unwrap().head_commit.clone().unwrap(),
            _ => unreachable!(),
        };
        v.select_target(SelectedTarget::Commit(head), cx);
    });
    h.wait("m-target missing screen", |h| h.has("CHANGES_MISSING"));
    assert!(!h.has("CHANGES_DIFF_CODE"));
    assert!(!h.has("CHANGES_ROW src/lib.rs"));

    // 3. Removed while hidden -> reopening resolves to Missing instead of keeping stale RootChanges.
    let _sent_hidden = open_and_await_watcher(&mut h, "m-hidden", &wt_hidden, "m-hidden diff");
    h.show(None);
    remove_checkout(&mut h, &wt_hidden);
    h.show(Some(mission_ctx("m-hidden")));
    h.wait("m-hidden missing screen on reopen", |h| {
        h.has("CHANGES_MISSING")
    });
    assert!(!h.has("CHANGES_DIFF_CODE"));
    assert!(!h.has("CHANGES_ROW src/lib.rs"));
}

#[test]
fn removing_multiple_changed_files_advances_selection_to_surviving_neighbor() {
    let mut h = harness(None);
    let names = [
        "binary.bin",
        "conflict.txt",
        "delete-me.txt",
        "large.txt",
        "line-endings.txt",
        "long.txt",
        "mode.sh",
        "rename-old.txt",
    ];
    for name in names {
        std::fs::write(h.worktree.join(name), format!("base {name}\n")).unwrap();
    }
    git(&h.worktree, &["add", "-A"]);
    git(&h.worktree, &["commit", "-q", "-m", "seed tracked files"]);
    for name in names {
        std::fs::write(h.worktree.join(name), format!("dirty {name}\n")).unwrap();
    }

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("dirty rows loaded", |h| h.has("CHANGES_ROW long.txt"));
    h.click("CHANGES_ROW long.txt");
    h.wait("long.txt selected", |h| {
        h.read(|v| v.selected_path() == Some("long.txt"))
    });

    // Restore both an earlier row (`binary.bin`) and the selected row (`long.txt`) in one update.
    git(&h.worktree, &["checkout", "--", "binary.bin", "long.txt"]);
    let view = h.view();
    let root = h.worktree.clone();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            crate::surfaces::files::FilesEvent::Changed(
                runner_core::protocol::files::FilesChanged {
                    root,
                    paths: vec!["binary.bin".into(), "long.txt".into()],
                    folders: vec!["".into()],
                    root_missing: false,
                    watch_id: 0,
                    flush_seq: None,
                },
            ),
            cx,
        );
    });

    h.wait("selection advanced after multi-file removal", |h| {
        !h.has("CHANGES_ROW long.txt") && !h.has("CHANGES_ROW binary.bin")
    });
    assert_eq!(
        h.read(|v| v.selected_path().map(str::to_owned)),
        Some("mode.sh".into()),
        "selection must advance to immediate surviving neighbor mode.sh, not skip to rename-old.txt"
    );
    assert_eq!(
        h.read(|v| v.highlighted_row().map(|r| r.path().to_owned())),
        Some("mode.sh".into())
    );
}

#[test]
fn split_diff_pairs_changed_blocks_strips_crlf_and_copies_active_side_only() {
    use super::diff::{build_split_rows, DiffSide, SplitCell, SplitRow};
    use crate::app_settings::DiffViewMode;
    use crate::surfaces::files::document::Document;
    use runner_core::protocol::changes::{DiffHunk, DiffOp};

    let old_doc = Document::decode(b"ctx0\r\nrem1\r\nrem2\r\nrem3\r\nctx1\r\ndel_only\r\n");
    let new_doc = Document::decode(b"ctx0\nadd1\nctx1\nins1\nins2\n");
    let hunks = vec![DiffHunk {
        old_start: 1,
        old_lines: 6,
        new_start: 1,
        new_lines: 5,
        header: "@@ -1,6 +1,5 @@ fn demo()\r".into(),
        ops: vec![
            DiffOp::Context { count: 1 },
            DiffOp::Removed { count: 3 },
            DiffOp::Added { count: 1 },
            DiffOp::Context { count: 1 },
            DiffOp::Removed { count: 1 },
            DiffOp::Added { count: 2 },
        ],
    }];
    let (rows, hunk_rows) = build_split_rows(&old_doc, &new_doc, &hunks);
    assert_eq!(hunk_rows, vec![0]);
    assert_eq!(
        rows,
        vec![
            SplitRow::Hunk {
                header: "@@ -1,6 +1,5 @@ fn demo()".into(),
            },
            SplitRow::Pair {
                left: SplitCell::Context { line: 0 },
                right: SplitCell::Context { line: 0 },
            },
            SplitRow::Pair {
                left: SplitCell::Removed { line: 1 },
                right: SplitCell::Added { line: 1 },
            },
            SplitRow::Pair {
                left: SplitCell::Removed { line: 2 },
                right: SplitCell::Empty,
            },
            SplitRow::Pair {
                left: SplitCell::Removed { line: 3 },
                right: SplitCell::Empty,
            },
            SplitRow::Pair {
                left: SplitCell::Context { line: 4 },
                right: SplitCell::Context { line: 2 },
            },
            SplitRow::Pair {
                left: SplitCell::Removed { line: 5 },
                right: SplitCell::Added { line: 3 },
            },
            SplitRow::Pair {
                left: SplitCell::Empty,
                right: SplitCell::Added { line: 4 },
            },
        ]
    );

    let mut h = harness(None);
    let long_tail = " + 1".repeat(80);
    std::fs::write(
        h.worktree.join("pair.rs"),
        format!(
            "fn one() {{ let x = 1{long_tail}; }}\nfn two() {{\n    old_a();\n    old_b();\n}}\n{}\nfn tail() {{ old_tail(); }}\n",
            (1..=12)
                .map(|i| format!("let keep_{i} = {i};"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();
    git(&h.worktree, &["add", "pair.rs"]);
    git(&h.worktree, &["commit", "-q", "-m", "add pair.rs"]);
    std::fs::write(
        h.worktree.join("pair.rs"),
        format!(
            "fn one() {{ let x = 1{long_tail}; }}\nfn two() {{\n    new_only();\n}}\n{}\nfn tail() {{\n    new_tail_1();\n    new_tail_2();\n}}\n",
            (1..=12)
                .map(|i| format!("let keep_{i} = {i};"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();

    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_viewer_width = 800.;
                true
            },
            false,
            cx,
        );
    });
    h.visual.simulate_resize(size(px(1100.), px(900.)));
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("pair.rs row", |h| h.has("CHANGES_ROW pair.rs"));
    h.click("CHANGES_ROW pair.rs");
    h.wait("pair.rs diff", |h| h.has("CHANGES_DIFF_CODE"));

    h.click("CHANGES_DIFF_MODE_SPLIT");
    let diff = h.read(|v| v.unified_diff_view()).unwrap();
    assert_eq!(
        diff.read_with(&h.visual, |d, _| d.mode()),
        DiffViewMode::Split
    );
    let split_len = diff.read_with(&h.visual, |d, _| d.split_rows().len());
    assert!(split_len > 6, "split rows built: {split_len}");

    // Left-side selection copies only old/context lines without @@, gutter, or blank filler.
    diff.update(&mut h.visual, |d, cx| {
        d.set_split_selection_for_test(
            DiffSide::Left,
            DiffPos { row: 0, offset: 0 },
            DiffPos {
                row: 5,
                offset: 200,
            },
            cx,
        );
    });
    let left_copied = diff
        .read_with(&h.visual, |d, _| d.selected_text())
        .expect("left selected text");
    assert!(!left_copied.contains("@@"), "{left_copied:?}");
    assert!(left_copied.contains("old_a();"), "{left_copied:?}");
    assert!(left_copied.contains("old_b();"), "{left_copied:?}");
    assert!(!left_copied.contains("new_only();"), "{left_copied:?}");

    // Right-side selection copies only new/context lines without @@, gutter, or blank filler.
    diff.update(&mut h.visual, |d, cx| {
        d.set_split_selection_for_test(
            DiffSide::Right,
            DiffPos { row: 0, offset: 0 },
            DiffPos {
                row: 5,
                offset: 200,
            },
            cx,
        );
    });
    let right_copied = diff
        .read_with(&h.visual, |d, _| d.selected_text())
        .expect("right selected text");
    assert!(!right_copied.contains("@@"), "{right_copied:?}");
    assert!(right_copied.contains("new_only();"), "{right_copied:?}");
    assert!(!right_copied.contains("old_a();"), "{right_copied:?}");
    assert!(!right_copied.contains("old_b();"), "{right_copied:?}");

    // Keyboard navigation in Split: Enter focuses diff, j/k moves row, ]/[ jumps hunks,
    // right/left scrolls horizontally in sync, Escape returns to list.
    h.click("CHANGES_ROW pair.rs");
    h.press("enter");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Diff);
    let row0 = diff.read_with(&h.visual, |d, _| d.cursor_row());
    h.press("j");
    let row1 = diff.read_with(&h.visual, |d, _| d.cursor_row());
    assert_eq!(row1, row0 + 1);
    h.press("]");
    let hunk2 = diff.read_with(&h.visual, |d, _| d.cursor_row());
    assert!(hunk2 > row1, "{hunk2} vs {row1}");
    h.press("[");
    assert!(diff.read_with(&h.visual, |d, _| d.cursor_row()) < hunk2);
    h.press("right");
    let sx = diff.read_with(&h.visual, |d, _| d.scroll_offset().x);
    assert!(sx > px(0.), "split horizontal scroll: {sx:?}");
    h.press("escape");
    assert_eq!(h.read(|v| v.focus_place()), FocusPlace::Files);
}

#[test]
fn split_360px_rule_auto_maximizes_narrow_panel_and_falls_back_to_unified_on_restore() {
    use crate::app_settings::DiffViewMode;

    let mut h = harness(None);
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_viewer_width = 520.;
                settings.changes_diff_mode = DiffViewMode::Unified;
                true
            },
            false,
            cx,
        );
    });
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("src/lib.rs row", |h| h.has("CHANGES_ROW src/lib.rs"));
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff", |h| h.has("CHANGES_DIFF_CODE"));

    let diff = h.read(|v| v.unified_diff_view()).unwrap();
    assert_eq!(
        diff.read_with(&h.visual, |d, _| d.mode()),
        DiffViewMode::Unified
    );

    // At 520 px (< 720 px, so < 360 px per side), picking Split saves the preference
    // and requests side-panel maximize so Split can render.
    h.click("CHANGES_DIFF_MODE_SPLIT");
    assert_eq!(
        h.store
            .read_with(&h.visual, |store, _| store.settings.changes_diff_mode),
        DiffViewMode::Split
    );
    assert_eq!(
        h.host
            .read_with(&h.visual, |host, _| (
                host.maximized,
                host.maximize_requests
            ))
            .unwrap(),
        (true, 1)
    );
    assert_eq!(
        diff.read_with(&h.visual, |d, _| d.mode()),
        DiffViewMode::Split
    );

    // Restore chat while panel width is still 520 px: preference stays Split,
    // rendered mode falls back to Unified.
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.maximized = false;
            cx.notify();
        })
        .unwrap();
    h.settle();
    assert_eq!(
        h.store
            .read_with(&h.visual, |store, _| store.settings.changes_diff_mode),
        DiffViewMode::Split,
        "remembered preference stays Split"
    );
    assert_eq!(
        diff.read_with(&h.visual, |d, _| d.mode()),
        DiffViewMode::Unified,
        "narrow unmaximized panel falls back to Unified"
    );

    // Widening the diff past 720 px (360 px per side) renders Split without maximizing.
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_viewer_width = 760.;
                true
            },
            false,
            cx,
        );
    });
    h.settle();
    assert_eq!(
        diff.read_with(&h.visual, |d, _| d.mode()),
        DiffViewMode::Split
    );
    assert!(!h
        .host
        .read_with(&h.visual, |host, _| host.maximized)
        .unwrap());
}

#[test]
fn narrow_diff_header_keeps_unified_split_switch_in_bounds_and_clickable_for_long_paths() {
    use crate::app_settings::DiffViewMode;

    let mut h = harness(None);
    let rel = "src/deep/nested/very_long_component_filename_that_exceeds_narrow_panel_header.rs";
    let full = h.worktree.join(rel);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(&full, "fn before() {}\n").unwrap();
    git(&h.worktree, &["add", rel]);
    git(&h.worktree, &["commit", "-q", "-m", "add long path"]);
    std::fs::write(&full, "fn after() {\n    let x = 1;\n}\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&full, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_viewer_width = 288.;
                settings.changes_diff_mode = DiffViewMode::Unified;
                true
            },
            false,
            cx,
        );
    });
    h.show(Some(mission_ctx("on-worktree")));
    h.visual.simulate_resize(size(px(288. + 240.), px(900.)));
    h.settle();
    let selector = format!("CHANGES_ROW {rel}");
    h.wait("long-path row", |h| h.has(&selector));
    h.click(&selector);
    h.wait("long-path diff code", |h| h.has("CHANGES_DIFF_CODE"));

    let header = h.visual.debug_bounds("CHANGES_DIFF_HEADER").unwrap();
    let mode_box = h.visual.debug_bounds("CHANGES_DIFF_MODE").unwrap();
    let unified_btn = h
        .visual
        .debug_bounds("CHANGES_DIFF_MODE_UNIFIED")
        .or_else(|| h.visual.debug_bounds("CHANGES_DIFF_MODE_UNIFIED active"))
        .unwrap();
    let split_btn = h
        .visual
        .debug_bounds("CHANGES_DIFF_MODE_SPLIT")
        .or_else(|| h.visual.debug_bounds("CHANGES_DIFF_MODE_SPLIT active"))
        .unwrap();

    assert_eq!(header.size.width, px(288.));
    assert!(
        mode_box.left() >= header.left() && mode_box.right() <= header.right(),
        "mode switch {mode_box:?} must stay inside header {header:?}"
    );
    assert!(
        unified_btn.left() >= header.left() && split_btn.right() <= header.right(),
        "Unified {unified_btn:?} and Split {split_btn:?} must stay inside header {header:?}"
    );

    // Clicking Split inside the 288 px header hits the control and triggers auto-maximize.
    h.click("CHANGES_DIFF_MODE_SPLIT");
    assert_eq!(
        h.store
            .read_with(&h.visual, |store, _| store.settings.changes_diff_mode),
        DiffViewMode::Split
    );
    assert!(h
        .host
        .read_with(&h.visual, |host, _| host.maximized)
        .unwrap());
    let diff = h.read(|v| v.unified_diff_view()).unwrap();
    assert_eq!(
        diff.read_with(&h.visual, |d, _| d.mode()),
        DiffViewMode::Split
    );
    assert!(
        h.has("CHANGES_DIFF_COMPARE"),
        "Unified diff context subbar displays the comparison scope pill (#1421)"
    );
}

#[test]
fn base_picker_filtering_omits_own_branch_and_upstream_and_hides_auto_unless_matching() {
    let branches = ChangesBranches {
        local: vec![
            "feat/child".into(),
            "feat/umbrella".into(),
            "main".into(),
            "origin/main".into(),
        ],
        remotes: vec![
            RemoteBranches {
                remote: "origin".into(),
                branches: vec![
                    "origin/feat/child".into(),
                    "origin/feat/umbrella".into(),
                    "origin/main".into(),
                ],
            },
            RemoteBranches {
                remote: "upstream".into(),
                branches: vec!["upstream/main".into()],
            },
        ],
        upstream: Some("refs/remotes/origin/feat/child".into()),
    };
    let items = build_base_picker_items(
        Some("refs/heads/origin/main"),
        Some("origin/main"),
        Some("feat/child"),
        &branches,
        "Auto",
        "none",
    );
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(
        labels,
        vec![
            "Auto",
            "feat/umbrella",
            "main",
            "origin/main",
            "origin/feat/umbrella",
            "origin/main",
            "upstream/main",
        ],
        "own branch and its remote upstream are omitted while colliding short names remain in separate sections"
    );
    // Colliding short names keep distinct canonical refs and check only the selected LOCAL row.
    let checked: Vec<(&BasePickerSection, Option<&str>)> = items
        .iter()
        .filter(|i| i.current)
        .map(|i| (&i.section, i.base_ref.as_deref()))
        .collect();
    assert_eq!(
        checked,
        vec![(&BasePickerSection::Local, Some("refs/heads/origin/main"))]
    );
    assert_eq!(
        base_chip_label(Some("refs/heads/origin/main"), None),
        ("origin/main".into(), true)
    );

    // Selecting the remote `refs/remotes/origin/main` checks only the ORIGIN row.
    let remote_items = build_base_picker_items(
        Some("refs/remotes/origin/main"),
        Some("origin/main"),
        Some("feat/child"),
        &branches,
        "Auto",
        "none",
    );
    let remote_checked: Vec<(&BasePickerSection, Option<&str>)> = remote_items
        .iter()
        .filter(|i| i.current)
        .map(|i| (&i.section, i.base_ref.as_deref()))
        .collect();
    assert_eq!(
        remote_checked,
        vec![(
            &BasePickerSection::Remote("origin".into()),
            Some("refs/remotes/origin/main")
        )]
    );

    // Local upstream (`branch.<name>.remote = .`) omits the LOCAL upstream branch while keeping remote `origin/feat/umbrella`.
    let local_upstream_branches = ChangesBranches {
        upstream: Some("refs/heads/feat/umbrella".into()),
        ..branches.clone()
    };
    let local_up_items = build_base_picker_items(
        None,
        Some("origin/main"),
        Some("feat/child"),
        &local_upstream_branches,
        "Auto",
        "none",
    );
    assert!(
        !local_up_items
            .iter()
            .any(|i| i.base_ref.as_deref() == Some("refs/heads/feat/umbrella")),
        "local upstream must be omitted"
    );
    assert!(
        local_up_items
            .iter()
            .any(|i| i.base_ref.as_deref() == Some("refs/remotes/origin/feat/umbrella")),
        "remote branch sharing the short name stays available"
    );

    let visible_all = filter_base_picker_items(&items, "");
    assert_eq!(default_base_highlight(&items, &visible_all, ""), 3);

    let visible_umb = filter_base_picker_items(&items, "umbrella");
    let umb_labels: Vec<&str> = visible_umb
        .iter()
        .map(|&idx| items[idx].label.as_str())
        .collect();
    assert_eq!(
        umb_labels,
        vec!["feat/umbrella", "origin/feat/umbrella"],
        "Auto is hidden when query does not match it"
    );
    assert_eq!(default_base_highlight(&items, &visible_umb, "umbrella"), 0);

    let visible_auto = filter_base_picker_items(&items, "auto");
    assert_eq!(visible_auto, vec![0]);
}

#[test]
fn checkout_session_labels_cover_own_session_chat_terminal_mission_slot_and_several_sessions() {
    i18n::testing::with_locale(Locale::English, || {
        let wt = |path: &str, branch: &str, kind: WorktreeKind| WorktreeEntry {
            path: PathBuf::from(path),
            branch: Some(branch.into()),
            commit: Some("1234567".into()),
            kind,
            locked: false,
            prunable: false,
            uncommitted: Some(0),
        };
        let worktrees = vec![
            wt("/repo", "main", WorktreeKind::Main),
            wt(
                "/repo/.worktrees/wt-chat",
                "feat/chat",
                WorktreeKind::Linked,
            ),
            wt(
                "/repo/.worktrees/wt-term",
                "feat/term",
                WorktreeKind::Linked,
            ),
            wt(
                "/repo/.worktrees/wt-slot",
                "feat/slot",
                WorktreeKind::Linked,
            ),
            wt(
                "/repo/.worktrees/wt-many",
                "feat/many",
                WorktreeKind::Linked,
            ),
        ];
        let candidates = vec![
            CheckoutSessionCandidate {
                cwd: PathBuf::from("/repo/.worktrees/wt-chat/src"),
                kind: CheckoutSessionKind::Chat,
            },
            CheckoutSessionCandidate {
                cwd: PathBuf::from("/repo/.worktrees/wt-term"),
                kind: CheckoutSessionKind::Terminal,
            },
            CheckoutSessionCandidate {
                cwd: PathBuf::from("/repo/.worktrees/wt-slot"),
                kind: CheckoutSessionKind::MissionSlot("coder".into()),
            },
            CheckoutSessionCandidate {
                cwd: PathBuf::from("/repo/.worktrees/wt-many"),
                kind: CheckoutSessionKind::Chat,
            },
            CheckoutSessionCandidate {
                cwd: PathBuf::from("/repo/.worktrees/wt-many/sub"),
                kind: CheckoutSessionKind::MissionSlot("qa".into()),
            },
        ];

        let labels = checkout_session_labels(
            PanelSurface::Chat,
            Some(Path::new("/repo")),
            &worktrees,
            &candidates,
        );
        assert_eq!(labels[Path::new("/repo")].text, "this chat");
        assert!(labels[Path::new("/repo")].is_own);
        assert_eq!(labels[Path::new("/repo/.worktrees/wt-chat")].text, "chat");
        assert!(!labels[Path::new("/repo/.worktrees/wt-chat")].is_own);
        assert_eq!(
            labels[Path::new("/repo/.worktrees/wt-term")].text,
            "terminal"
        );
        assert_eq!(
            labels[Path::new("/repo/.worktrees/wt-slot")].text,
            "mission · coder"
        );
        assert_eq!(
            labels[Path::new("/repo/.worktrees/wt-many")].text,
            "2 sessions"
        );

        let mission_labels = checkout_session_labels(
            PanelSurface::Mission,
            Some(Path::new("/repo/.worktrees/wt-slot")),
            &worktrees,
            &candidates,
        );
        assert_eq!(
            mission_labels[Path::new("/repo/.worktrees/wt-slot")].text,
            "this mission"
        );
        assert!(
            !mission_labels.contains_key(Path::new("/repo")),
            "nested .worktrees sessions must not match the main checkout"
        );
    });
}

fn wait_watcher_ready(h: &mut Harness, root: &Path) {
    use runner_core::protocol::files::{FilesStatusChanged, FILES_STATUS_EVENT};
    let events = h
        .store
        .read_with(&h.visual, |store, _| store.test_core.events.clone());
    let mut sent = events.subscribe();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        h.visual.run_until_parked();
        if std::iter::from_fn(|| sent.try_recv().ok()).any(|event| {
            event.name == FILES_STATUS_EVENT
                && serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|update| {
                    runner_core::app_paths::same_checkout_path(&update.root, root)
                })
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(250));
    h.settle();
}

#[test]
fn base_row_picker_keyboard_persistence_and_missing_base_notice() {
    let mut h = harness(None);
    let first_feat_commit = {
        let out = Command::new("git")
            .current_dir(&h.worktree)
            .args(["rev-parse", "HEAD~1"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(
        &h.repo_path,
        &["branch", "feat/umbrella", &first_feat_commit],
    );
    git(
        &h.repo_path,
        &[
            "update-ref",
            "refs/remotes/upstream/umbrella",
            &first_feat_commit,
        ],
    );
    std::fs::write(h.worktree.join("src/extra.rs"), "pub fn extra() {}\n").unwrap();
    git(&h.worktree, &["add", "-A"]);
    git(&h.worktree, &["commit", "-q", "-m", "feat: extra commit"]);

    let worktree_path = h.worktree.clone();
    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree_path);
    h.wait("Auto · main base chip", |h| {
        h.has("CHANGES_BASE_CHIP Auto · main")
    });
    assert!(h.has("CHANGES_BRANCH_COUNT 3 commits"));

    // Focus Changes via `focus_default` (starts on `Files`) and traverse via real Tab keystrokes:
    // Files -> Commits -> Base chip -> Checkout button -> Files (and Shift-Tab backwards).
    let view = h.view();
    h.host
        .update(&mut h.visual, |_, window, cx| {
            view.update(cx, |v, cx| v.focus_default(window, cx));
        })
        .unwrap();
    h.settle();
    assert!(h.focused(|v| &v.list_focus) && h.read(|v| v.focus_place() == FocusPlace::Files));

    h.press("tab");
    assert!(h.focused(|v| &v.list_focus) && h.read(|v| v.focus_place() == FocusPlace::Commits));
    h.press("tab");
    assert!(
        h.focused(|v| &v.base_chip_focus),
        "second Tab reaches the Base chip trigger"
    );
    h.press("tab");
    assert!(
        h.focused(|v| &v.checkout_button_focus),
        "third Tab reaches the Checkout picker trigger"
    );
    h.press("shift-tab");
    assert!(
        h.focused(|v| &v.base_chip_focus),
        "Shift-Tab returns from Checkout button to Base chip"
    );

    // Open BasePicker with Enter, filter and pick `feat/umbrella` with Enter; verify focus returns to Base chip.
    h.press("enter");
    h.wait("base picker item for umbrella", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 1 feat/umbrella")
    });
    h.visual.simulate_input("feat/umbrella");
    h.settle();
    assert!(
        h.has("CHANGES_BASE_PICKER_ITEM 0 feat/umbrella"),
        "typing hides Auto and leaves feat/umbrella at index 0"
    );
    h.press("enter");

    h.wait("chosen base chip feat/umbrella", |h| {
        h.has("CHANGES_BASE_CHIP feat/umbrella") && h.has("CHANGES_BRANCH_COUNT 2 commits")
    });
    assert!(!h.has("CHANGES_BASE_PICKER"));
    assert!(
        h.focused(|v| &v.base_chip_focus),
        "picking a base returns focus to the Base chip"
    );
    assert_eq!(
        h.store.read_with(&h.visual, |store, _| {
            store
                .settings
                .changes_base(&h.worktree, Some("feat/x"))
                .map(str::to_owned)
        }),
        Some("refs/heads/feat/umbrella".to_owned()),
        "chosen base is saved as canonical full ref in settings keyed by checkout and branch"
    );

    // Picking Auto removes the saved entry.
    h.click("CHANGES_BASE_CHIP feat/umbrella");
    h.wait("base picker Auto row", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 0 Auto")
    });
    h.click("CHANGES_BASE_PICKER_ITEM 0 Auto");
    h.wait("Auto · main restored", |h| {
        h.has("CHANGES_BASE_CHIP Auto · main") && h.has("CHANGES_BRANCH_COUNT 3 commits")
    });
    assert_eq!(
        h.store.read_with(&h.visual, |store, _| {
            store
                .settings
                .changes_base(&h.worktree, Some("feat/x"))
                .map(str::to_owned)
        }),
        None,
        "picking Auto removes the entry"
    );

    // Pick local `feat/umbrella`, then delete the branch on disk -> real OS watcher event (no manual load_snapshot!)
    // refreshes Changes, falls back to Auto with amber notice, and removes saved entry.
    h.click("CHANGES_BASE_CHIP Auto · main");
    h.wait("umbrella row", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 1 feat/umbrella")
    });
    h.click("CHANGES_BASE_PICKER_ITEM 1 feat/umbrella");
    h.wait("chosen umbrella", |h| {
        h.has("CHANGES_BASE_CHIP feat/umbrella")
    });

    git(&h.repo_path, &["branch", "-D", "feat/umbrella"]);
    h.wait("watcher-driven missing local base notice", |h| {
        h.has("CHANGES_MISSING_BASE_NOTICE") && h.has("CHANGES_BASE_CHIP Auto · main")
    });
    assert_eq!(
        h.store.read_with(&h.visual, |store, _| {
            store
                .settings
                .changes_base(&h.worktree, Some("feat/x"))
                .map(str::to_owned)
        }),
        None,
        "deleted base removes saved entry"
    );

    // Opening the picker clears the missing-base notice; pick remote `upstream/umbrella`, then delete remote ref ->
    // real OS watcher event refreshes Changes for remote-tracking refs too.
    h.click("CHANGES_BASE_CHIP Auto · main");
    h.wait("base picker open", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 2 upstream/umbrella")
    });
    assert!(
        !h.has("CHANGES_MISSING_BASE_NOTICE"),
        "opening the picker clears the missing-base notice"
    );
    h.click("CHANGES_BASE_PICKER_ITEM 2 upstream/umbrella");
    h.wait("chosen remote base upstream/umbrella", |h| {
        h.has("CHANGES_BASE_CHIP upstream/umbrella") && h.has("CHANGES_BRANCH_COUNT 2 commits")
    });

    git(
        &h.repo_path,
        &["update-ref", "-d", "refs/remotes/upstream/umbrella"],
    );
    h.wait("watcher-driven missing remote base notice", |h| {
        h.has("CHANGES_MISSING_BASE_NOTICE") && h.has("CHANGES_BASE_CHIP Auto · main")
    });
}

#[test]
fn selecting_target_while_base_snapshot_is_pending_preserves_new_base_commits_and_target() {
    let mut h = harness(None);
    let first_feat_commit = {
        let out = Command::new("git")
            .current_dir(&h.worktree)
            .args(["rev-parse", "HEAD~1"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    let tip_short = {
        let out = Command::new("git")
            .current_dir(&h.worktree)
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(
        &h.repo_path,
        &["branch", "feat/umbrella", &first_feat_commit],
    );
    std::fs::write(h.worktree.join("dirty.txt"), "uncommitted\n").unwrap();

    let worktree_path = h.worktree.clone();
    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree_path);
    h.wait("initial 2 commits since main", |h| {
        h.has("CHANGES_BRANCH_COUNT 2 commits") && h.has("CHANGES_ROW dirty.txt")
    });

    let view = h.view();
    view.update(&mut h.visual, |v, _| {
        v.hold_snapshots = true;
    });

    // Pick `refs/heads/feat/umbrella` while snapshots are held.
    h.host
        .update(&mut h.visual, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.pick_base(Some("refs/heads/feat/umbrella".into()), window, cx);
            });
        })
        .unwrap();
    h.settle();
    h.wait("held snapshot queued", |h| {
        h.read(|v| !v.held_snapshots.is_empty())
    });

    // Before the snapshot releases, select the tip commit target (`src/sub/added.rs`).
    h.click(format!("CHANGES_COMMIT {tip_short}"));
    h.wait(
        "tip commit file loaded while base snapshot still held",
        |h| h.has("CHANGES_ROW src/sub/added.rs"),
    );
    assert!(
        h.has("CHANGES_BRANCH_COUNT 2 commits"),
        "snapshot metadata has not landed yet while held"
    );

    // Release the held base snapshot -> commit count & list update to 1 commit (ahead of feat/umbrella)
    // AND the selected tip commit's files (`src/sub/added.rs`) remain intact.
    view.update(&mut h.visual, |v, _| {
        v.hold_snapshots = false;
        for tx in v.held_snapshots.drain(..) {
            let _ = tx.send(());
        }
    });
    h.wait(
        "base metadata applied without losing target selection",
        |h| {
            h.has("CHANGES_BASE_CHIP feat/umbrella")
                && h.has("CHANGES_BRANCH_COUNT 1 commit")
                && h.has("CHANGES_ROW src/sub/added.rs")
        },
    );
}

#[test]
fn missing_base_notice_allows_shared_settings_sync_and_clears_on_branch_switch() {
    let mut h = harness(None);
    git(&h.repo_path, &["branch", "feat/gone-base"]);
    git(&h.repo_path, &["branch", "feat/shared-base"]);
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |s| {
                let a = s.set_changes_base(
                    &h.worktree,
                    Some("feat/x"),
                    Some("refs/heads/feat/gone-base"),
                );
                let b = s.set_changes_base(&h.worktree, Some("feat/y"), Some("refs/heads/main"));
                a || b
            },
            false,
            cx,
        );
    });

    let worktree_path = h.worktree.clone();
    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree_path);
    h.wait("chosen gone-base chip", |h| {
        h.has("CHANGES_BASE_CHIP feat/gone-base")
    });

    // 1. Delete `feat/gone-base` -> missing-base notice appears.
    git(&h.repo_path, &["branch", "-D", "feat/gone-base"]);
    h.wait("missing base notice for feat/gone-base", |h| {
        h.has("CHANGES_MISSING_BASE_NOTICE") && h.has("CHANGES_BASE_CHIP Auto · main")
    });

    // Another window/session saves `refs/heads/feat/shared-base` for `(worktree, feat/x)` ->
    // panel synchronizes to the new shared base and clears the missing-base notice.
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |s| {
                s.set_changes_base(
                    &h.worktree,
                    Some("feat/x"),
                    Some("refs/heads/feat/shared-base"),
                )
            },
            false,
            cx,
        );
    });
    h.wait("shared base applied and notice cleared", |h| {
        h.has("CHANGES_BASE_CHIP feat/shared-base") && !h.has("CHANGES_MISSING_BASE_NOTICE")
    });

    // 2. Delete `feat/shared-base` so notice appears again, then switch checkout to `feat/y` (which has valid saved base `main`) ->
    // notice clears and `main` becomes the active base.
    git(&h.repo_path, &["branch", "-D", "feat/shared-base"]);
    h.wait("missing base notice for feat/shared-base", |h| {
        h.has("CHANGES_MISSING_BASE_NOTICE")
    });

    git(&h.worktree, &["checkout", "-q", "-b", "feat/y"]);
    h.wait(
        "switched to feat/y with saved base main and notice cleared",
        |h| h.has("CHANGES_BASE_CHIP main") && !h.has("CHANGES_MISSING_BASE_NOTICE"),
    );
}

#[test]
fn single_checkout_is_plain_and_multiple_checkouts_share_files_root_and_handle_removal() {
    let mut h = harness(None);
    // Single-checkout standalone git repo -> plain branch row, which becomes a picker automatically
    // when a second worktree is created on disk (via watcher events, without manual load_snapshot).
    let single_dir = h._temp.path().join("single-repo");
    setup_repo(&single_dir);
    let single_dir = real(&single_dir);
    h.store.update(&mut h.visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO projects (id, name, cwd, position, created_at)
                 VALUES ('single', 'single', '{single}', 1, '2026-11-15T00:00:00Z');
                 INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
                 VALUES ('single-chat', 'running', 'codex', 'codex', '{single}', 'single');",
                single = sql(&single_dir),
            ))
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    h.show(Some(chat_ctx("single-chat", Some("single"), false)));
    wait_watcher_ready(&mut h, &single_dir);
    h.wait("single-repo base row", |h| h.has("CHANGES_BASE_ROW"));
    assert!(h.has("CHANGES_BRANCH_HEADER"));
    assert!(
        !h.has("CHANGES_CHECKOUT_BUTTON"),
        "one checkout keeps the plain branch row"
    );

    git(
        &single_dir,
        &["worktree", "add", "-q", "--detach", ".worktrees/second"],
    );
    h.wait("watcher turns plain branch row into checkout picker", |h| {
        h.has("CHANGES_CHECKOUT_BUTTON")
    });
    git(
        &single_dir,
        &["worktree", "remove", "--force", ".worktrees/second"],
    );
    h.wait(
        "watcher returns branch row to plain when second worktree is removed",
        |h| !h.has("CHANGES_CHECKOUT_BUTTON"),
    );

    // Multi-checkout repo (`main-chat` on `repo_path`, with linked worktree `feat/x`).
    std::fs::write(h.worktree.join("untracked_wt.txt"), "dirty\n").unwrap();
    let repo_path = h.repo_path.clone();
    let worktree_path = h.worktree.clone();
    h.show(Some(chat_ctx("main-chat", Some("runner"), false)));
    wait_watcher_ready(&mut h, &repo_path);
    h.wait("multi-checkout main button", |h| {
        h.has("CHANGES_CHECKOUT_KIND_MAIN") && h.has("CHANGES_CHECKOUT_BUTTON")
    });

    // Traverse via keyboard (`Shift-Tab` from default `Files` focus lands directly on `Checkout` trigger),
    // open CheckoutPicker with Enter, filter and pick `feat/x` with Enter, and verify focus returns to Checkout trigger.
    let view = h.view();
    h.host
        .update(&mut h.visual, |_, window, cx| {
            view.update(cx, |v, cx| v.focus_default(window, cx));
        })
        .unwrap();
    h.settle();
    h.press("shift-tab");
    assert!(
        h.focused(|v| &v.checkout_button_focus),
        "Shift-Tab from Files reaches Checkout button"
    );
    h.press("enter");
    h.wait("checkout picker rows", |h| {
        h.has("CHANGES_CHECKOUT_PICKER_ITEM 0 main")
            && h.has("CHANGES_CHECKOUT_PICKER_ITEM 1 feat/x")
    });
    h.visual.simulate_input("feat-x");
    h.settle();
    assert!(h.has("CHANGES_CHECKOUT_PICKER_ITEM 0 feat/x"));
    h.press("enter");

    h.wait(
        "viewing feat/x with tint, shortened count and return button",
        |h| {
            h.has("CHANGES_BRANCH_HEADER other")
                && h.has("CHANGES_CHECKOUT_KIND_LINKED")
                && h.has("CHANGES_CHECKOUT_RETURN")
                && h.has("CHANGES_BRANCH_COUNT 2")
                && h.has("CHANGES_ROW untracked_wt.txt")
        },
    );
    assert!(
        h.focused(|v| &v.checkout_button_focus),
        "picking a checkout preserves return focus on the Checkout trigger"
    );

    // Verify Files' root for `main-chat` was updated to `h.worktree` too (`files_set_root`).
    let resolved_for_files = h.store.read_with(&h.visual, |store, _| {
        store
            .client
            .files_root(&runner_core::protocol::files::FilesSubject::Session(
                "main-chat".into(),
            ))
            .unwrap()
    });
    match resolved_for_files {
        runner_core::protocol::files::FilesRootOutcome::Root(r) => {
            assert_eq!(
                runner_core::app_paths::normalize_checkout_path(&r.path),
                runner_core::app_paths::normalize_checkout_path(&h.worktree),
            );
        }
        other => panic!("expected saved worktree root, got {other:?}"),
    }

    // Tab from Checkout trigger reaches the Return button, and Enter switches back to own checkout (`None`).
    h.press("tab");
    assert!(h.focused(|v| &v.checkout_return_focus));
    h.press("enter");
    h.wait("returned to main checkout", |h| {
        h.has("CHANGES_CHECKOUT_KIND_MAIN") && !h.has("CHANGES_CHECKOUT_RETURN")
    });

    // Switch back to `feat/x`, wait for watcher on `h.worktree`, then remove `h.worktree` ->
    // real OS watcher event falls back to own checkout with amber notice (no manual load_snapshot!).
    h.click("CHANGES_CHECKOUT_BUTTON");
    h.wait("checkout picker", |h| {
        h.has("CHANGES_CHECKOUT_PICKER_ITEM 1 feat/x")
    });
    h.click("CHANGES_CHECKOUT_PICKER_ITEM 1 feat/x");
    h.wait("viewing feat/x again", |h| h.has("CHANGES_CHECKOUT_RETURN"));
    wait_watcher_ready(&mut h, &worktree_path);

    git(
        &h.repo_path,
        &["worktree", "remove", "--force", ".worktrees/feat-x"],
    );
    h.wait("removed worktree amber notice on own checkout", |h| {
        h.has("CHANGES_REMOVED_CHECKOUT_NOTICE") && !h.has("CHANGES_CHECKOUT_RETURN")
    });
    assert!(
        !h.has("CHANGES_CHECKOUT_BUTTON"),
        "with feat/x removed, only one checkout remains so branch row returns to plain"
    );
}

#[test]
fn changes_diff_survives_eviction_past_kept_views_without_active_watches() {
    let mut h = harness(Some(mission_ctx("on-worktree")));
    h.wait("worktree changes list loaded", |h| {
        h.has("CHANGES_ROW src/lib.rs")
    });
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff opened", |h| h.has("CHANGES_DIFF_CODE"));

    let origin = PanelSubject::Mission("on-worktree".into());
    for i in 0..14 {
        h.show(Some(chat_ctx(&format!("evict-other-{i}"), None, false)));
    }
    let evicted_and_widening = h
        .host
        .read_with(&h.visual, |host, cx| {
            (
                host.panel.changes_view(&origin).is_none(),
                host.panel.changes_widening(&origin, cx),
            )
        })
        .unwrap();
    assert_eq!(
        evicted_and_widening,
        (true, Some(true)),
        "evicted Changes subject must drop its live view while preserving open diff metadata"
    );
    h.wait("evicted Changes watches released", |h| {
        h.store.read_with(&h.visual, |store, _| {
            store.test_core.files.watched_roots().is_empty()
        })
    });

    // Re-evict before root resolution finishes: pending saved state must survive rather than drop.
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.context = Some(mission_ctx("on-worktree"));
            cx.notify();
        })
        .unwrap();
    h.visual.update(|window, _| window.refresh());
    assert!(
        h.host
            .read_with(&h.visual, |host, _| host
                .panel
                .changes_view(&origin)
                .is_some())
            .unwrap(),
        "revisiting evicted Changes subject must instantiate a fresh view before re-eviction"
    );
    for i in 14..28 {
        h.show(Some(chat_ctx(&format!("evict-other-{i}"), None, false)));
    }
    assert_eq!(
        h.host
            .read_with(&h.visual, |host, cx| (
                host.panel.changes_view(&origin).is_none(),
                host.panel.changes_widening(&origin, cx),
            ))
            .unwrap(),
        (true, Some(true)),
        "pending saved Changes state must survive re-eviction before root resolution completes"
    );
    h.wait("re-evicted Changes watches released", |h| {
        h.store.read_with(&h.visual, |store, _| {
            store.test_core.files.watched_roots().is_empty()
        })
    });

    // Revisit on the SAME checkout -> src/lib.rs diff restores automatically.
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("evicted open diff restores automatically on revisit", |h| {
        h.has("CHANGES_DIFF_CODE") && h.has("CHANGES_DIFF_HEADER")
    });

    // Evict again, modify the same relative path (`src/lib.rs`) in the main checkout, and switch
    // `on-worktree`'s root to the main checkout: revisiting must NOT silently open `main`'s diff.
    std::fs::write(h.repo_path.join("src/lib.rs"), "pub fn main_only() {}\n").unwrap();
    for i in 28..42 {
        h.show(Some(chat_ctx(&format!("evict-other-{i}"), None, false)));
    }
    h.wait("second eviction Changes watches released", |h| {
        h.store.read_with(&h.visual, |store, _| {
            store.test_core.files.watched_roots().is_empty()
        })
    });
    let main_repo = h.repo_path.clone();
    h.store.read_with(&h.visual, |store, _| {
        store
            .client
            .files_set_root(
                &runner_core::protocol::files::FilesSubject::Mission("on-worktree".into()),
                Some(&main_repo),
            )
            .unwrap();
    });
    h.show(Some(mission_ctx("on-worktree")));
    h.wait(
        "switched checkout loads Changes list without restoring old-root diff",
        |h| {
            h.has("CHANGES_ROW src/lib.rs")
                && h.read(|v| match &v.body {
                    super::Body::Root(s) => {
                        s.commits.is_some()
                            && runner_core::app_paths::same_checkout_path(&s.root.path, &main_repo)
                    }
                    _ => false,
                })
        },
    );
    assert!(
        !h.has("CHANGES_DIFF_CODE") && !h.has("CHANGES_DIFF_COLUMN"),
        "saved Changes diff must not reopen under a different checkout root"
    );
}

#[test]
fn unified_viewer_preview_tab_swaps_promotes_flips_code_diff_syncs_viewed_and_guards_deleted() {
    let mut h = harness(None);
    // Two uncommitted files + one deleted tracked file in the worktree.
    std::fs::write(h.worktree.join("uncomm_a.rs"), "pub fn a() -> i32 { 1 }\n").unwrap();
    std::fs::write(h.worktree.join("uncomm_b.rs"), "pub fn b() -> i32 { 2 }\n").unwrap();
    std::fs::remove_file(h.worktree.join("README.md")).unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("uncommitted files listed", |h| {
        h.has("CHANGES_ROW uncomm_a.rs")
            && h.has("CHANGES_ROW uncomm_b.rs")
            && h.has("CHANGES_ROW README.md")
    });

    let viewer = h.read(|v| v.viewer());

    // 1. Single-clicking files in Changes swaps ONE italic preview slot without tab spam.
    h.click("CHANGES_ROW uncomm_a.rs");
    h.wait("uncomm_a.rs preview diff loaded", |h| {
        h.has("CHANGES_DIFF_CODE")
            && h.has("FILE_TAB_PREVIEW uncomm_a.rs")
            && h.has("VIEWER_PIN_TAB")
            && h.has("VIEWER_MODE_DIFF active")
            && h.has("VIEWER_MODE_CODE")
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.open_tabs()),
        vec!["uncomm_a.rs".to_string()]
    );
    assert!(viewer.read_with(&h.visual, |v, _| v
        .active_tab_entry()
        .is_some_and(|t| t.preview)));

    h.click("CHANGES_ROW uncomm_b.rs");
    h.wait("uncomm_b.rs replaces preview slot", |h| {
        h.has("FILE_TAB_PREVIEW uncomm_b.rs") && !h.has("FILE_TAB_PREVIEW uncomm_a.rs")
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.open_tabs()),
        vec!["uncomm_b.rs".to_string()]
    );

    // 2. Pinning promotes the preview tab; next click opens a new preview tab beside it;
    // selecting an already-pinned file focuses it without duplicating.
    h.click("VIEWER_PIN_TAB");
    h.wait("uncomm_b.rs promoted to pinned", |h| {
        h.has("FILE_TAB_PINNED uncomm_b.rs") && !h.has("VIEWER_PIN_TAB")
    });
    assert!(viewer.read_with(&h.visual, |v, _| v
        .active_tab_entry()
        .is_some_and(|t| !t.preview)));

    h.click("CHANGES_ROW uncomm_a.rs");
    h.wait(
        "uncomm_a.rs opens as preview beside pinned uncomm_b.rs",
        |h| h.has("FILE_TAB_PREVIEW uncomm_a.rs") && h.has("FILE_TAB_PINNED uncomm_b.rs"),
    );
    assert_eq!(viewer.read_with(&h.visual, |v, _| v.open_tabs().len()), 2);

    h.click("CHANGES_ROW uncomm_b.rs");
    h.wait(
        "selecting pinned uncomm_b.rs focuses it without duplicating",
        |h| {
            viewer.read_with(&h.visual, |v, _| {
                v.active_tab().as_deref() == Some("uncomm_b.rs")
            })
        },
    );
    assert_eq!(viewer.read_with(&h.visual, |v, _| v.open_tabs().len()), 2);

    // 3. Double-clicking a Changes row promotes its preview tab to pinned.
    h.double_click("CHANGES_ROW uncomm_a.rs");
    h.wait("double-click pins uncomm_a.rs and diff is loaded", |h| {
        h.has("FILE_TAB_PINNED uncomm_a.rs")
            && !h.has("VIEWER_PIN_TAB")
            && h.has("CHANGES_DIFF_CODE")
            && h.read(|v| v.active_diff_viewed().is_some())
    });

    // 4. Live ✓ Viewed syncs bidirectionally between unified viewer header and Changes rail.
    h.click("CHANGES_HEADER_VIEWED");
    h.wait("Changes rail marks uncomm_a.rs viewed", |h| {
        h.read(|v| match &v.body {
            super::Body::Root(s) => s
                .files
                .iter()
                .find(|f| f.path == "uncomm_a.rs")
                .is_some_and(|f| f.viewed),
            _ => false,
        })
    });
    h.click("CHANGES_VIEWED_BOX uncomm_a.rs");
    h.wait("Viewer clears viewed state when rail toggles off", |h| {
        h.read(|v| v.active_diff_viewed() == Some((false, false)))
    });

    // 5. Switching commit targets keeps open pinned tabs intact; flipping Diff -> Code
    // promotes an italic preview tab to pinned and switches in place, and Code -> Diff returns.
    h.click("CHANGES_COMMIT_ALL");
    h.wait("All changes files loaded while pinned tabs remain", |h| {
        h.has("CHANGES_ROW src/lib.rs")
            && viewer.read_with(&h.visual, |v, _| v.open_tabs().len()) == 2
    });
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs opens as preview diff", |h| {
        h.has("FILE_TAB_PREVIEW src/lib.rs")
            && h.has("CHANGES_DIFF_CODE")
            && h.has("VIEWER_MODE_CODE")
    });
    h.click("VIEWER_MODE_CODE");
    h.wait(
        "Diff -> Code promotes preview to pinned and shows code",
        |h| {
            h.has("FILE_CODE")
                && h.has("FILE_TAB_PINNED src/lib.rs")
                && h.has("VIEWER_MODE_CODE active")
                && !h.has("VIEWER_PIN_TAB")
        },
    );
    h.click("VIEWER_MODE_DIFF");
    h.wait("Code -> Diff flips back in place", |h| {
        h.has("CHANGES_DIFF_CODE") && h.has("VIEWER_MODE_DIFF active")
    });

    // 6. Deleted file disables Code mode cleanly.
    h.click("CHANGES_COMMIT_UNCOMMITTED");
    h.wait("Uncommitted target restored", |h| {
        h.has("CHANGES_ROW README.md")
    });
    h.click("CHANGES_ROW README.md");
    h.wait(
        "deleted README.md diff loaded with disabled Code button",
        |h| h.has("CHANGES_DIFF_CODE") && h.has("VIEWER_MODE_CODE disabled"),
    );
    h.click("VIEWER_MODE_CODE disabled");
    assert!(
        h.has("CHANGES_DIFF_CODE") && !h.has("FILE_CODE"),
        "Code mode stays disabled on deleted files"
    );

    // 7. Inner divider drag trades file_tree_width vs unified file_viewer_width with constant total.
    let widths = |h: &mut Harness| {
        h.store.read_with(&h.visual, |store, _| {
            (
                store.settings.file_tree_width,
                store.settings.file_viewer_width,
            )
        })
    };
    assert_eq!(widths(&mut h), (240., 460.));
    let start = h.visual.debug_bounds("FILE_TREE_GUTTER").unwrap().center();
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    for _ in 0..3 {
        h.visual.simulate_mouse_move(
            start + gpui::point(px(-50.), px(0.)),
            Some(gpui::MouseButton::Left),
            Modifiers::default(),
        );
        h.settle();
    }
    h.visual.simulate_mouse_up(
        start + gpui::point(px(-50.), px(0.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    h.settle();
    assert_eq!(widths(&mut h), (290., 410.));
}

#[test]
fn code_mode_diff_reloads_fresh_hunks_after_base_change() {
    let mut h = harness(None);
    // Point `alt-base` at `feat/x`'s current HEAD (where `src/lib.rs` already differs from `main`),
    // then add two commits on `feat/x` so `All changes` stays available under both `main` and
    // `alt-base`, and `src/lib.rs` has distinct merge-base old blobs under each base.
    git(&h.worktree, &["branch", "alt-base", "HEAD"]);
    std::fs::write(
        h.worktree.join("src/lib.rs"),
        "fn alpha_v3() {\n    let a = 99;\n}\n\nfn beta() {\n    let b = 2;\n}\n",
    )
    .unwrap();
    git(
        &h.worktree,
        &["commit", "-q", "-m", "feat: alpha v3", "--", "src/lib.rs"],
    );
    std::fs::write(
        h.worktree.join("src/sub/extra.rs"),
        "pub fn extra() -> i32 { 3 }\n",
    )
    .unwrap();
    git(&h.worktree, &["add", "src/sub/extra.rs"]);
    git(&h.worktree, &["commit", "-q", "-m", "feat: extra helper"]);

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("All changes ready against main", |h| {
        h.has("CHANGES_BASE_CHIP Auto · main") && h.has("CHANGES_ROW src/lib.rs")
    });

    let viewer = h.read(|v| v.viewer());
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff loaded against Auto (main)", |h| {
        h.has("CHANGES_DIFF_CODE")
            && viewer.read_with(&h.visual, |v, _| {
                v.loaded_diff_meta().is_some_and(|(t, base, path, _, _)| {
                    *t == SelectedTarget::Branch && base.is_none() && path == "src/lib.rs"
                })
            })
    });
    let main_old_blob = viewer
        .read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .and_then(|(_, _, _, old_blob, _)| old_blob.map(str::to_owned))
        })
        .expect("main old blob");

    // Flip Diff -> Code (promotes to pinned), then change Base to `alt-base` while in Code mode.
    h.click("VIEWER_MODE_CODE");
    h.wait("src/lib.rs pinned in Code mode", |h| {
        h.has("FILE_CODE") && h.has("FILE_TAB_PINNED src/lib.rs")
    });

    h.click("CHANGES_BASE_CHIP Auto · main");
    h.wait("base picker lists alt-base", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 1 alt-base")
    });
    h.click("CHANGES_BASE_PICKER_ITEM 1 alt-base");
    h.wait("base switched to alt-base", |h| {
        h.has("CHANGES_BASE_CHIP alt-base") && h.has("CHANGES_ROW src/lib.rs")
    });

    // Flip Code -> Diff: must reload against `alt-base` with the new old blob, never stale `main`.
    h.click("VIEWER_MODE_DIFF");
    h.wait("src/lib.rs diff reloaded against alt-base", |h| {
        h.has("CHANGES_DIFF_CODE")
            && viewer.read_with(&h.visual, |v, _| {
                v.loaded_diff_meta().is_some_and(|(t, base, path, old, _)| {
                    *t == SelectedTarget::Branch
                        && base == Some("refs/heads/alt-base")
                        && path == "src/lib.rs"
                        && old.is_some()
                        && old != Some(main_old_blob.as_str())
                })
            })
    });

    // Switch back to Code, restore Auto (main), and re-select `src/lib.rs` from Changes rail:
    // `open_changes_file` must compare against the previous base and reload `main`'s diff.
    h.click("VIEWER_MODE_CODE");
    h.wait("returned to Code mode", |h| h.has("FILE_CODE"));
    h.click("CHANGES_BASE_CHIP alt-base");
    h.wait("base picker lists Auto", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 0 Auto")
    });
    h.click("CHANGES_BASE_PICKER_ITEM 0 Auto");
    h.wait("base restored to Auto · main", |h| {
        h.has("CHANGES_BASE_CHIP Auto · main") && h.has("CHANGES_ROW src/lib.rs")
    });
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("re-selecting from rail reloads Auto (main) diff", |h| {
        h.has("CHANGES_DIFF_CODE")
            && viewer.read_with(&h.visual, |v, _| {
                v.loaded_diff_meta().is_some_and(|(t, base, path, old, _)| {
                    *t == SelectedTarget::Branch
                        && base.is_none()
                        && path == "src/lib.rs"
                        && old == Some(main_old_blob.as_str())
                })
            })
    });
}

#[test]
fn held_diff_load_preserves_newer_viewed_event_and_reconciles_failed_write() {
    let mut h = harness(None);
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("All changes file listed", |h| {
        h.has("CHANGES_ROW src/lib.rs")
    });

    let (old_blob, new_blob) = h.read(|v| match &v.body {
        super::Body::Root(s) => {
            let f = s.files.iter().find(|f| f.path == "src/lib.rs").unwrap();
            (f.old_blob_id.clone(), f.new_blob_id.clone())
        }
        _ => panic!("expected root"),
    });
    assert!(old_blob.is_some() && new_blob.is_some());

    // 1. Hold diff completion so the in-flight load captures `viewed = false`.
    let view = h.view();
    let viewer = h.read(|v| v.viewer());
    view.update(&mut h.visual, |v, cx| v.set_hold_diffs(true, cx));
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("diff load held in flight", |h| {
        h.read(|v| v.held_diffs_len()) >= 1
    });

    // Mark the same blobs viewed via daemon while the diff load is still held.
    h.store.read_with(&h.visual, |store, _| {
        store
            .client
            .changes_set_viewed(
                &h.worktree,
                &ChangesTarget::Branch,
                "src/lib.rs",
                old_blob.as_deref(),
                new_blob.as_deref(),
                true,
            )
            .unwrap();
    });
    h.wait("rail reflects newer viewed event while diff is held", |h| {
        h.read(|v| match &v.body {
            super::Body::Root(s) => s
                .files
                .iter()
                .find(|f| f.path == "src/lib.rs")
                .is_some_and(|f| f.viewed),
            _ => false,
        })
    });

    // Release the held diff: stale `viewed = false` response must not clobber newer `viewed = true`.
    view.update(&mut h.visual, |v, cx| {
        v.set_hold_diffs(false, cx);
        assert!(v.release_held_diffs(cx) >= 1);
    });
    h.wait("held diff completes preserving viewed = true", |h| {
        h.has("CHANGES_DIFF_CODE")
            && !h.read(|v| v.is_diff_loading())
            && h.read(|v| v.active_diff_viewed()) == Some((true, false))
    });

    // 2. Inject a failed viewed write from the viewer header: optimistic toggle must revert both
    // viewer and Changes rail back to `viewed = true` and surface the error banner.
    viewer.update(&mut h.visual, |v, _| {
        v.set_fail_next_viewed_write(Some("viewed write failed".into()));
    });
    h.click("CHANGES_HEADER_VIEWED checked");
    h.wait(
        "failed viewed write reverts viewer and rail and surfaces error",
        |h| {
            h.has("CHANGES_ERROR")
                && h.read(|v| v.active_diff_viewed()) == Some((true, false))
                && h.read(|v| match &v.body {
                    super::Body::Root(s) => s
                        .files
                        .iter()
                        .find(|f| f.path == "src/lib.rs")
                        .is_some_and(|f| f.viewed),
                    _ => false,
                })
        },
    );
}

#[test]
fn keyboard_stepping_in_compact_changes_opens_and_swaps_preview_tab() {
    let mut h = harness(None);
    std::fs::write(h.worktree.join("uncomm_a.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(h.worktree.join("uncomm_b.rs"), "pub fn b() {}\n").unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("compact Changes rail lists uncommitted files", |h| {
        h.has("CHANGES_ROW uncomm_a.rs") && h.has("CHANGES_ROW uncomm_b.rs")
    });
    assert_eq!(h.read(|v| v.widening()), None);
    assert!(!h.has("CHANGES_DIFF_CODE"));

    let view = h.view();
    let viewer = h.read(|v| v.viewer());
    h.host
        .update(&mut h.visual, |_, window, cx| {
            view.update(cx, |v, cx| v.focus_list(window, cx));
        })
        .unwrap();
    h.settle();

    // Row 0 (`uncomm_a.rs`) is highlighted initially; stepping Down from compact Changes opens
    // row 1 (`uncomm_b.rs`) as an italic preview tab and widens the viewer.
    h.press("down");
    h.wait("Down from compact rail opens preview tab", |h| {
        h.has("CHANGES_DIFF_CODE")
            && h.has("FILE_TAB_PREVIEW uncomm_b.rs")
            && h.read(|v| v.widening()) == Some(true)
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.open_tabs()),
        vec!["uncomm_b.rs".to_string()]
    );

    h.press("k");
    h.wait("k swaps single preview slot to uncomm_a.rs", |h| {
        h.has("FILE_TAB_PREVIEW uncomm_a.rs") && !h.has("FILE_TAB_PREVIEW uncomm_b.rs")
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.open_tabs()),
        vec!["uncomm_a.rs".to_string()]
    );

    h.press("j");
    h.wait("j swaps single preview slot back to uncomm_b.rs", |h| {
        h.has("FILE_TAB_PREVIEW uncomm_b.rs") && !h.has("FILE_TAB_PREVIEW uncomm_a.rs")
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.open_tabs()),
        vec!["uncomm_b.rs".to_string()]
    );
}

#[test]
fn historical_commit_deletion_allows_code_and_open_in_when_file_was_recreated() {
    let mut h = harness(None);
    std::fs::remove_file(h.worktree.join("README.md")).unwrap();
    git(&h.worktree, &["commit", "-q", "-am", "delete readme"]);
    let del_short = String::from_utf8(
        Command::new("git")
            .current_dir(&h.worktree)
            .args(["rev-parse", "--short=7", "HEAD"])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();

    std::fs::write(h.worktree.join("README.md"), "# Recreated\n").unwrap();
    git(&h.worktree, &["add", "-A"]);
    git(&h.worktree, &["commit", "-q", "-m", "recreate readme"]);

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("delete commit listed", |h| {
        h.has(format!("CHANGES_COMMIT {del_short}"))
    });
    h.click(format!("CHANGES_COMMIT {del_short}"));
    h.wait("deleted README.md listed in historical commit", |h| {
        h.has("CHANGES_ROW README.md")
    });

    let viewer = h.read(|v| v.viewer());
    h.click("CHANGES_ROW README.md");
    h.wait(
        "historical deleted diff loaded with Code and Open in enabled",
        |h| {
            h.has("CHANGES_DIFF_CODE")
                && h.has("VIEWER_MODE_CODE")
                && !h.has("VIEWER_MODE_CODE disabled")
                && h.has("FILE_OPEN_IN")
        },
    );

    h.click("FILE_OPEN_IN");
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.launched().len()),
        1,
        "Open in must launch recreated file on disk"
    );

    h.click("VIEWER_MODE_CODE");
    h.wait("Code mode loads recreated working-tree README.md", |h| {
        (h.has("FILE_MARKDOWN") || h.has("FILE_CODE")) && h.has("VIEWER_MODE_CODE active")
    });
}

#[test]
fn background_refresh_removing_inactive_preview_preserves_active_pinned_tab_and_cleans_orphan() {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };

    let mut h = harness(None);
    std::fs::write(h.worktree.join("uncomm_a.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(h.worktree.join("uncomm_b.rs"), "pub fn b() {}\n").unwrap();
    std::fs::write(h.worktree.join("uncomm_c.rs"), "pub fn c() {}\n").unwrap();
    let worktree_path = h.worktree.clone();
    let events = h
        .store
        .read_with(&h.visual, |store, _| store.test_core.events.clone());
    let mut sent = events.subscribe();

    h.show(Some(mission_ctx("on-worktree")));
    // Wait for startup status event and prove real OS watcher delivery before unlinking files
    // (never inject synthetic events alongside an active watcher).
    let mut saw_startup = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !saw_startup {
        h.visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                        |update| {
                            runner_core::app_paths::same_checkout_path(&update.root, &worktree_path)
                        },
                    ) {
                        saw_startup = true;
                        break;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !saw_startup {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(
        saw_startup,
        "timed out waiting for startup FILES_STATUS_EVENT"
    );
    let sentinel = worktree_path.join(".watch-ready");
    std::fs::write(&sentinel, "ready\n").unwrap();
    let mut saw_changed = false;
    let mut saw_status = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !(saw_changed && saw_status) {
        h.visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|changed| {
                        runner_core::app_paths::same_checkout_path(&changed.root, &worktree_path)
                            && (changed.paths.iter().any(|p| p == ".watch-ready")
                                || (changed.paths.is_empty() && changed.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                        |update| {
                            runner_core::app_paths::same_checkout_path(&update.root, &worktree_path)
                                && update
                                    .status
                                    .entries
                                    .iter()
                                    .any(|e| e.path == ".watch-ready")
                        },
                    ) {
                        saw_status = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !(saw_changed && saw_status) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(
        saw_changed && saw_status,
        "timed out waiting for OS watcher sentinel readiness"
    );
    std::fs::remove_file(&sentinel).unwrap();

    h.wait(
        "all three uncommitted files listed and sentinel cleared",
        |h| {
            !h.has("CHANGES_ROW .watch-ready")
                && h.has("CHANGES_ROW uncomm_a.rs")
                && h.has("CHANGES_ROW uncomm_b.rs")
                && h.has("CHANGES_ROW uncomm_c.rs")
        },
    );

    let viewer = h.read(|v| v.viewer());

    // Open and pin `uncomm_a.rs`, open `uncomm_b.rs` as preview, then return focus to pinned `uncomm_a.rs`.
    h.click("CHANGES_ROW uncomm_a.rs");
    h.wait("uncomm_a.rs preview opened", |h| {
        h.has("FILE_TAB_PREVIEW uncomm_a.rs") && h.has("CHANGES_DIFF_CODE")
    });
    h.double_click("CHANGES_ROW uncomm_a.rs");
    h.wait("uncomm_a.rs pinned", |h| {
        h.has("FILE_TAB_PINNED uncomm_a.rs") && h.has("CHANGES_DIFF_CODE")
    });
    h.click("CHANGES_ROW uncomm_b.rs");
    h.wait("uncomm_b.rs preview opened", |h| {
        h.has("FILE_TAB_PREVIEW uncomm_b.rs")
    });
    h.click("FILE_TAB_PINNED uncomm_a.rs");
    h.wait("active tab returned to pinned uncomm_a.rs", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.active_tab().as_deref() == Some("uncomm_a.rs")
        })
    });

    // Remove the INACTIVE preview file: real watcher refresh removes `uncomm_b.rs` without
    // yanking focus away from pinned `uncomm_a.rs`.
    std::fs::remove_file(h.worktree.join("uncomm_b.rs")).unwrap();
    h.wait(
        "inactive preview removed while pinned tab stays active",
        |h| {
            !h.has("CHANGES_ROW uncomm_b.rs")
                && viewer.read_with(&h.visual, |v, _| {
                    v.open_tabs() == vec!["uncomm_a.rs".to_string()]
                        && v.active_tab().as_deref() == Some("uncomm_a.rs")
                })
        },
    );

    // Now open `uncomm_c.rs` as the ACTIVE preview beside pinned `uncomm_a.rs`, then remove
    // `uncomm_c.rs`: surviving neighbor is already-pinned `uncomm_a.rs`, so focus moves to it
    // with zero orphaned preview tab left behind.
    h.click("CHANGES_ROW uncomm_c.rs");
    h.wait("uncomm_c.rs opened as active preview", |h| {
        h.has("FILE_TAB_PREVIEW uncomm_c.rs")
            && viewer.read_with(&h.visual, |v, _| {
                v.active_tab().as_deref() == Some("uncomm_c.rs")
            })
    });
    std::fs::remove_file(h.worktree.join("uncomm_c.rs")).unwrap();
    h.wait(
        "active preview cleaned up when replacement is already pinned",
        |h| {
            !h.has("CHANGES_ROW uncomm_c.rs")
                && !h.has("FILE_TAB_PREVIEW uncomm_c.rs")
                && h.has("FILE_TAB_PINNED uncomm_a.rs")
                && viewer.read_with(&h.visual, |v, _| {
                    v.open_tabs() == vec!["uncomm_a.rs".to_string()]
                        && v.active_tab().as_deref() == Some("uncomm_a.rs")
                })
        },
    );
}

#[test]
fn pinned_all_changes_diff_settles_to_no_changes_when_base_matches_head() {
    let mut h = harness(None);
    // Create a local branch at the feature branch HEAD so choosing it as Base leaves 0 commits
    // ahead (`All changes` disappears and the rail reconciles to `Uncommitted`).
    git(&h.worktree, &["branch", "at-head", "HEAD"]);

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("All changes ready against main", |h| {
        h.has("CHANGES_BASE_CHIP Auto · main") && h.has("CHANGES_ROW src/lib.rs")
    });

    // Open and pin `src/lib.rs` on `All changes`.
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs preview diff loaded", |h| {
        h.has("CHANGES_DIFF_CODE") && h.has("FILE_TAB_PREVIEW src/lib.rs")
    });
    h.click("VIEWER_PIN_TAB");
    h.wait("src/lib.rs pinned", |h| {
        h.has("FILE_TAB_PINNED src/lib.rs") && !h.has("VIEWER_PIN_TAB")
    });

    // Pick `at-head` as Base: `All changes` disappears, rail falls back to `Uncommitted`, and
    // the pinned `All changes` diff must settle to `NoChanges` rather than staying on Loading.
    h.click("CHANGES_BASE_CHIP Auto · main");
    h.wait("base picker lists at-head", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 1 at-head")
    });
    h.click("CHANGES_BASE_PICKER_ITEM 1 at-head");
    h.wait(
        "pinned Branch diff settles to NoChanges when All changes disappears",
        |h| {
            h.has("CHANGES_BASE_CHIP at-head")
                && !h.has("CHANGES_COMMIT_ALL")
                && h.has("FILE_DIFF_NO_CHANGES")
                && !h.has("FILE_DIFF_LOADING")
                && !h.has("CHANGES_DIFF_CODE")
                && !h.read(|v| v.is_diff_loading())
        },
    );

    // The user can still flip the pinned tab to Code mode cleanly.
    h.click("VIEWER_MODE_CODE");
    h.wait("Code mode opens from settled NoChanges tab", |h| {
        h.has("FILE_CODE") && h.has("VIEWER_MODE_CODE active")
    });
}

#[test]
fn viewed_marks_refresh_for_unchanged_blobs_after_hidden_interval_and_resync() {
    let mut h = harness(None);
    std::fs::write(h.worktree.join("uncomm_a.rs"), "pub fn a() -> i32 { 1 }\n").unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("uncomm_a.rs listed", |h| h.has("CHANGES_ROW uncomm_a.rs"));

    let viewer = h.read(|v| v.viewer());

    // 1. Open and pin an Uncommitted diff (`uncomm_a.rs`) and mark it viewed.
    h.click("CHANGES_ROW uncomm_a.rs");
    h.wait("uncomm_a.rs preview diff loaded", |h| {
        h.has("CHANGES_DIFF_CODE") && h.has("CHANGES_HEADER_VIEWED")
    });
    h.click("VIEWER_PIN_TAB");
    h.click("CHANGES_HEADER_VIEWED");
    h.wait("uncomm_a.rs marked viewed", |h| {
        h.read(|v| v.active_diff_viewed()) == Some((true, false))
    });
    let (uncomm_old, uncomm_new) = viewer
        .read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .map(|(_, _, _, o, n)| (o.map(str::to_owned), n.map(str::to_owned)))
        })
        .unwrap();

    // 2. Open and pin an All changes diff (`src/lib.rs`) and mark it viewed.
    h.click("CHANGES_COMMIT_ALL");
    h.wait("All changes lists src/lib.rs", |h| {
        h.has("CHANGES_ROW src/lib.rs")
    });
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs preview diff loaded", |h| {
        h.has("CHANGES_DIFF_CODE") && h.has("CHANGES_HEADER_VIEWED")
    });
    h.click("VIEWER_PIN_TAB");
    h.click("CHANGES_HEADER_VIEWED");
    h.wait("src/lib.rs marked viewed", |h| {
        h.read(|v| v.active_diff_viewed()) == Some((true, false))
    });
    let (branch_old, branch_new) = viewer
        .read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .map(|(_, _, _, o, n)| (o.map(str::to_owned), n.map(str::to_owned)))
        })
        .unwrap();

    // 3. Hide the panel (unwatched interval), clear both marks in daemon with UNCHANGED blobs,
    // then re-show: both Branch and Uncommitted tabs must refresh to authoritative `viewed = false`.
    h.show(None);
    h.store.read_with(&h.visual, |store, _| {
        store
            .client
            .changes_set_viewed(
                &h.worktree,
                &ChangesTarget::Uncommitted,
                "uncomm_a.rs",
                uncomm_old.as_deref(),
                uncomm_new.as_deref(),
                false,
            )
            .unwrap();
        store
            .client
            .changes_set_viewed(
                &h.worktree,
                &ChangesTarget::Branch,
                "src/lib.rs",
                branch_old.as_deref(),
                branch_new.as_deref(),
                false,
            )
            .unwrap();
    });
    h.show(Some(mission_ctx("on-worktree")));
    h.wait(
        "src/lib.rs and Changes snapshot refresh to unviewed after hidden interval",
        |h| {
            h.read(|v| {
                v.active_diff_viewed() == Some((false, false))
                    && v.fresh_dirty_changes() == Some(true)
                    && !v.is_diff_loading()
            }) && !viewer.read_with(&h.visual, |v, _| v.status_stale())
        },
    );
    h.click("FILE_TAB_PINNED uncomm_a.rs");
    h.wait(
        "uncomm_a.rs refreshes to unviewed after hidden interval",
        |h| h.read(|v| v.active_diff_viewed() == Some((false, false)) && !v.is_diff_loading()),
    );

    // 4. Simulate daemon reconnect (`FilesEvent::Resync { rewatch: true }`) while viewer stays
    // shown with stale pre-reconnect local `viewed = true` marks on unchanged blobs (covering
    // both an active Diff tab and a Code-mode tab flipped back to Diff after resync).
    h.click("FILE_TAB_PINNED src/lib.rs");
    h.click("VIEWER_MODE_CODE");
    h.wait("src/lib.rs switched to Code mode", |h| h.has("FILE_CODE"));
    h.click("FILE_TAB_PINNED uncomm_a.rs");
    h.wait("uncomm_a.rs active in Diff mode", |h| {
        h.has("CHANGES_DIFF_CODE") && !h.read(|v| v.is_diff_loading())
    });

    let root = h.worktree.clone();
    viewer.update(&mut h.visual, |v, cx| {
        v.apply_changes_viewed_optimistic(
            &root,
            &SelectedTarget::Uncommitted,
            "uncomm_a.rs",
            uncomm_old.as_deref(),
            uncomm_new.as_deref(),
            true,
            false,
            cx,
        );
        v.apply_changes_viewed_optimistic(
            &root,
            &SelectedTarget::Branch,
            "src/lib.rs",
            branch_old.as_deref(),
            branch_new.as_deref(),
            true,
            false,
            cx,
        );
    });
    h.settle();
    assert_eq!(
        h.read(|v| v.active_diff_viewed()),
        Some((true, false)),
        "pre-reconnect stale viewed mark must be set before Resync"
    );

    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &crate::surfaces::files::FilesEvent::Resync { rewatch: true },
            cx,
        );
    });
    h.wait(
        "Resync refreshes active Uncommitted diff viewed mark to false on unchanged blobs",
        |h| h.read(|v| v.active_diff_viewed()) == Some((false, false)),
    );

    h.click("FILE_TAB_PINNED src/lib.rs");
    h.click("VIEWER_MODE_DIFF");
    h.wait(
        "Code -> Diff after Resync shows authoritative unviewed mark instead of stale hint",
        |h| {
            h.has("CHANGES_DIFF_CODE") && h.read(|v| v.active_diff_viewed()) == Some((false, false))
        },
    );
}

#[test]
fn diff_to_code_async_load_transfers_focus_to_code_view() {
    let mut h = harness(None);
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("src/lib.rs listed", |h| h.has("CHANGES_ROW src/lib.rs"));

    let viewer = h.read(|v| v.viewer());
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff loaded", |h| h.has("CHANGES_DIFF_CODE"));

    let diff = h.read(|v| v.unified_diff_view()).unwrap();
    h.host
        .update(&mut h.visual, |_, window, cx| {
            diff.read(cx).focus_handle().clone().focus(window, cx);
        })
        .unwrap();
    h.settle();

    // Flip Diff -> Code while Content is still Idle (async read); once CodeView mounts, focus must
    // promote from the viewer placeholder to CodeView without another click.
    h.click("VIEWER_MODE_CODE");
    h.wait(
        "CodeView mounted and focused after async Diff -> Code",
        |h| {
            h.has("FILE_CODE")
                && h.host
                    .update(&mut h.visual, |_, window, cx| {
                        viewer
                            .read(cx)
                            .code_view()
                            .is_some_and(|code| code.read(cx).focus_handle().is_focused(window))
                    })
                    .unwrap()
        },
    );
}

#[test]
fn stale_non_uncommitted_refresh_does_not_overwrite_newer_base_selection() {
    let mut h = harness(None);
    // Create `alt-base` with 2 commits ahead on `feat/x` so `src/lib.rs` has distinct old blobs
    // under `Auto · main` vs `alt-base`.
    git(&h.worktree, &["branch", "alt-base", "HEAD"]);
    std::fs::write(
        h.worktree.join("src/lib.rs"),
        "fn alpha_v3() {\n    let a = 99;\n}\n\nfn beta() {\n    let b = 2;\n}\n",
    )
    .unwrap();
    git(
        &h.worktree,
        &["commit", "-q", "-m", "feat: alpha v3", "--", "src/lib.rs"],
    );
    std::fs::write(
        h.worktree.join("src/sub/extra.rs"),
        "pub fn extra() -> i32 { 3 }\n",
    )
    .unwrap();
    git(&h.worktree, &["add", "src/sub/extra.rs"]);
    git(&h.worktree, &["commit", "-q", "-m", "feat: extra helper"]);

    h.show(Some(mission_ctx("on-worktree")));
    h.wait("All changes ready against main", |h| {
        h.has("CHANGES_BASE_CHIP Auto · main") && h.has("CHANGES_ROW src/lib.rs")
    });

    // Open and pin `src/lib.rs` on `All changes` (`Auto · main`).
    let viewer = h.read(|v| v.viewer());
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff loaded against main", |h| {
        h.has("CHANGES_DIFF_CODE") && h.has("VIEWER_PIN_TAB")
    });
    h.click("VIEWER_PIN_TAB");
    let main_old_blob = viewer
        .read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .and_then(|(_, _, _, old_blob, _)| old_blob.map(str::to_owned))
        })
        .expect("main old blob");

    // Hold a slow viewer branch refresh that captured `Auto · main` BEFORE the user selects
    // `alt-base` in the Base picker.
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_non_uncommitted_refreshes(true);
    });
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &crate::surfaces::files::FilesEvent::Resync { rewatch: false },
            cx,
        );
    });
    h.wait("slow refresh A held in flight with Auto · main", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.held_non_uncommitted_refreshes_len() >= 1
        })
    });

    // Now pick `alt-base` in the Base picker and wait for B's diff to load.
    h.click("CHANGES_BASE_CHIP Auto · main");
    h.wait("base picker lists alt-base", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 1 alt-base")
    });
    h.click("CHANGES_BASE_PICKER_ITEM 1 alt-base");
    h.wait("alt-base diff loaded", |h| {
        h.has("CHANGES_BASE_CHIP alt-base")
            && h.has("CHANGES_DIFF_CODE")
            && viewer.read_with(&h.visual, |v, _| {
                v.loaded_diff_meta().is_some_and(|(t, base, path, old, _)| {
                    *t == SelectedTarget::Branch
                        && base == Some("refs/heads/alt-base")
                        && path == "src/lib.rs"
                        && old.is_some()
                        && old != Some(main_old_blob.as_str())
                })
            })
    });
    let alt_old_blob = viewer
        .read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .and_then(|(_, _, _, old_blob, _)| old_blob.map(str::to_owned))
        })
        .expect("alt old blob");

    // Release slow refresh A: it MUST be discarded and must NEVER revert the pinned diff or
    // scope pill back to `Auto · main`.
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_non_uncommitted_refreshes(false);
        assert!(v.release_held_non_uncommitted_refreshes() >= 1);
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .map(|(_, base, _, old, _)| (base.map(str::to_owned), old.map(str::to_owned)))
        }),
        Some((Some("refs/heads/alt-base".to_owned()), Some(alt_old_blob))),
        "stale refresh A must not revert pinned diff from alt-base back to main"
    );
    assert!(
        viewer
            .read_with(&h.visual, |v, _| v.active_diff_scope_label())
            .is_some_and(|s| s.contains("alt-base")),
        "scope pill must remain on alt-base after discarding stale refresh A"
    );
}

fn encode_changes_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    use image::codecs::png::PngEncoder;
    use image::{ExtendedColorType, ImageEncoder};
    let mut buf = Vec::new();
    let pixels = vec![rgba[0], rgba[1], rgba[2], rgba[3]]
        .into_iter()
        .cycle()
        .take((w as usize) * (h as usize) * 4)
        .collect::<Vec<_>>();
    PngEncoder::new(&mut buf)
        .write_image(&pixels, w, h, ExtendedColorType::Rgba8)
        .unwrap();
    buf
}

#[test]
fn image_diff_supports_unified_split_one_sided_undecodable_svg_and_plain_binary() {
    use crate::app_settings::DiffViewMode;

    let mut h = harness(None);
    let root = h.repo_path.clone();

    let old_shot = encode_changes_png(200, 100, [255, 0, 0, 255]);
    let new_shot = encode_changes_png(300, 150, [0, 255, 0, 255]);
    let added_png = encode_changes_png(64, 64, [0, 0, 255, 255]);
    let untracked_png = encode_changes_png(48, 80, [255, 255, 0, 255]);
    let gone_png = encode_changes_png(96, 48, [180, 40, 220, 255]);
    let broken_old_png = encode_changes_png(72, 72, [20, 200, 200, 255]);
    let old_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#ef4444"/></svg>"##;
    let new_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#22c55e"/></svg>"##;

    std::fs::write(root.join("shot.png"), &old_shot).unwrap();
    std::fs::write(root.join("gone.png"), &gone_png).unwrap();
    std::fs::write(root.join("broken_after.png"), &broken_old_png).unwrap();
    std::fs::write(root.join("icon.svg"), old_svg).unwrap();
    std::fs::write(root.join("data.bin"), b"\x00old-binary").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "add image fixtures"]);

    // Prepare uncommitted edits covering every Diff case.
    std::fs::write(root.join("shot.png"), &new_shot).unwrap();
    std::fs::write(root.join("added.png"), &added_png).unwrap();
    git(&root, &["add", "added.png"]);
    std::fs::write(root.join("untracked.png"), &untracked_png).unwrap();
    std::fs::remove_file(root.join("gone.png")).unwrap();
    std::fs::write(
        root.join("broken_after.png"),
        b"\x89PNG\r\n\x1a\n\x00truncated",
    )
    .unwrap();
    std::fs::write(root.join("icon.svg"), new_svg).unwrap();
    std::fs::write(root.join("data.bin"), b"\x00new-binary-payload").unwrap();

    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |s| {
                s.changes_diff_mode = DiffViewMode::Unified;
                s.file_viewer_width = 460.;
                true
            },
            false,
            cx,
        );
    });
    h.show(Some(chat_ctx("main-chat", Some("runner"), false)));
    h.wait("image fixtures listed in Changes", |h| {
        h.has("CHANGES_ROW shot.png")
            && h.has("CHANGES_ROW added.png")
            && h.has("CHANGES_ROW untracked.png")
            && h.has("CHANGES_ROW gone.png")
            && h.has("CHANGES_ROW broken_after.png")
            && h.has("CHANGES_ROW icon.svg")
            && h.has("CHANGES_ROW data.bin")
    });
    let viewer = h.view().read_with(&h.visual, |v, _| v.viewer().clone());

    // 1. Modified image in Unified layout: Before above After at one shared scale.
    h.click("CHANGES_ROW shot.png");
    h.wait("shot.png image diff rendered in Unified", |h| {
        h.has("IMAGE_CANVAS")
            && h.has("IMAGE_DIFF_CAPTION_BEFORE")
            && h.has("IMAGE_DIFF_CAPTION_AFTER")
            && viewer.read_with(&h.visual, |v, _| {
                v.image_canvas().is_some_and(|c| {
                    c.read_with(&h.visual, |c, _| {
                        c.last_image_bounds().is_some() && c.last_after_image_bounds().is_some()
                    })
                })
            })
    });
    assert!(viewer.read_with(&h.visual, |v, _| v.active_is_image_tab()));
    assert!(h.has("CHANGES_DIFF_MODE"));
    assert!(!h.has("IMAGE_DIFF_SPLIT_DIVIDER"));

    let diff_canvas = viewer
        .read_with(&h.visual, |v, _| v.image_canvas())
        .unwrap();
    diff_canvas.read_with(&h.visual, |c, _| {
        assert_eq!(c.diff_layout(), Some(DiffViewMode::Unified));
        let b0 = c.last_image_bounds().unwrap();
        let b1 = c.last_after_image_bounds().unwrap();
        assert!(b0.bottom() < b1.top(), "Unified stacks Before above After");
        let scale0 = f32::from(b0.size.width) / 200.;
        let scale1 = f32::from(b1.size.width) / 300.;
        assert!(
            (scale0 - scale1).abs() < 0.02,
            "Unified must draw both images at the same scale ({scale0} vs {scale1})"
        );
    });

    // 2. Switching to Split in a narrow 460 px viewer auto-maximizes, draws side-by-side
    //    at one scale with a divider, and Restore chat falls back to Unified while keeping pref.
    h.click("CHANGES_DIFF_MODE_SPLIT");
    h.wait("Split auto-maximizes and draws side by side", |h| {
        h.host
            .read_with(&h.visual, |host, _| host.maximized)
            .unwrap()
            && h.has("IMAGE_DIFF_SPLIT_DIVIDER")
            && diff_canvas.read_with(&h.visual, |c, _| {
                c.diff_layout() == Some(DiffViewMode::Split)
                    && c.last_image_bounds().is_some()
                    && c.last_after_image_bounds().is_some()
            })
    });
    diff_canvas.read_with(&h.visual, |c, _| {
        let b0 = c.last_image_bounds().unwrap();
        let b1 = c.last_after_image_bounds().unwrap();
        assert!(b0.right() < b1.left(), "Split places Before left of After");
        let scale0 = f32::from(b0.size.width) / 200.;
        let scale1 = f32::from(b1.size.width) / 300.;
        assert!(
            (scale0 - scale1).abs() < 0.02,
            "Split must draw both images at the same scale ({scale0} vs {scale1})"
        );
    });

    // Zoom until both images overflow their Split panes, then verify lockstep pan via scroll wheel.
    diff_canvas.update(&mut h.visual, |c, cx| {
        for _ in 0..10 {
            c.step_zoom(true, cx);
        }
    });
    h.visual.update(|window, _| window.refresh());
    h.settle();
    let (before_pan_0, before_pan_1) = diff_canvas.read_with(&h.visual, |c, _| {
        (
            c.last_image_bounds().unwrap().origin,
            c.last_after_image_bounds().unwrap().origin,
        )
    });
    let canvas_bounds = h.visual.debug_bounds("IMAGE_CANVAS").unwrap();
    h.visual.simulate_event(gpui::ScrollEvent {
        position: canvas_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-30.), px(-20.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    h.visual.update(|window, _| window.refresh());
    h.settle();
    let (after_pan_0, after_pan_1) = diff_canvas.read_with(&h.visual, |c, _| {
        (
            c.last_image_bounds().unwrap().origin,
            c.last_after_image_bounds().unwrap().origin,
        )
    });
    assert!(
        after_pan_0.x < before_pan_0.x && after_pan_0.y < before_pan_0.y,
        "Before pane must pan with scroll ({before_pan_0:?} -> {after_pan_0:?})"
    );
    assert!(
        after_pan_1.x < before_pan_1.x && after_pan_1.y < before_pan_1.y,
        "After pane must pan in lockstep ({before_pan_1:?} -> {after_pan_1:?})"
    );

    // Viewed footer works on image diffs.
    h.click("CHANGES_DIFF_VIEWED");
    h.wait("image diff marked viewed", |h| {
        viewer.read_with(&h.visual, |v, _| v.active_diff_viewed()) == Some((true, false))
    });

    // Restore chat: falls back to Unified while remembering Split.
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.maximized = false;
            cx.notify();
        })
        .unwrap();
    h.wait("Restore chat falls back to Unified", |h| {
        diff_canvas.read_with(&h.visual, |c, _| {
            c.diff_layout() == Some(DiffViewMode::Unified)
        })
    });
    assert_eq!(
        h.store
            .read_with(&h.visual, |s, _| s.settings.changes_diff_mode),
        DiffViewMode::Split
    );

    // 3. One-sided Added, Untracked and Deleted images omit Unified | Split.
    h.click("CHANGES_ROW added.png");
    h.wait("added.png shows + Added without Unified|Split", |h| {
        h.has("IMAGE_DIFF_CAPTION_ADDED") && !h.has("CHANGES_DIFF_MODE")
    });
    h.click("CHANGES_ROW untracked.png");
    h.wait("untracked.png shows + Added without Unified|Split", |h| {
        h.has("IMAGE_DIFF_CAPTION_ADDED") && !h.has("CHANGES_DIFF_MODE")
    });
    h.click("CHANGES_ROW gone.png");
    h.wait("gone.png shows − Deleted without Unified|Split", |h| {
        h.has("IMAGE_DIFF_CAPTION_DELETED") && !h.has("CHANGES_DIFF_MODE")
    });

    // 4. One undecodable side: Before renders while After shows the decode error.
    h.click("CHANGES_ROW broken_after.png");
    h.wait("broken_after.png renders Before and errors on After", |h| {
        h.has("IMAGE_VIEW_IMG") && h.has("IMAGE_DIFF_SIDE_FAILED")
    });

    // 5. SVG Diff opens Rendered with Rendered | Source in header; Source is line diff.
    h.click("CHANGES_ROW icon.svg");
    h.wait("icon.svg diff opens Rendered with header toggle", |h| {
        h.has("IMAGE_CANVAS") && h.has("DIFF_SVG_SOURCE")
    });
    h.click("DIFF_SVG_SOURCE_BTN");
    h.wait("icon.svg diff switches to Source line diff", |h| {
        h.has("CHANGES_DIFF_CODE")
            && viewer
                .read_with(&h.visual, |v, _| v.tab_diff_view())
                .is_some()
    });
    h.click("DIFF_SVG_RENDERED");
    h.wait("icon.svg diff switches back to Rendered", |h| {
        h.has("IMAGE_CANVAS")
            && viewer
                .read_with(&h.visual, |v, _| v.image_canvas())
                .is_some()
    });

    // 6. Non-image binary keeps its binary placeholder.
    h.click("CHANGES_ROW data.bin");
    h.wait("data.bin keeps binary placeholder", |h| {
        h.has("CHANGES_PLACEHOLDER_BINARY")
    });
}

fn encode_changes_jpeg_with_long_ascii_comment(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    use image::codecs::jpeg::JpegEncoder;
    use image::{ExtendedColorType, ImageEncoder};
    let mut jpg = Vec::new();
    let pixels = vec![rgb[0], rgb[1], rgb[2]]
        .into_iter()
        .cycle()
        .take((w as usize) * (h as usize) * 3)
        .collect::<Vec<_>>();
    JpegEncoder::new(&mut jpg)
        .write_image(&pixels, w, h, ExtendedColorType::Rgb8)
        .unwrap();
    // Insert a >8 KB ASCII COM (0xFF 0xFE) segment right after SOI (0xFF 0xD8) so there is
    // no NUL byte in the first 8 KB, causing git's 8 KB sniff to classify it as Text.
    let comment = vec![b'A'; 9 * 1024];
    let seg_len = (comment.len() + 2) as u16;
    let mut out = Vec::with_capacity(jpg.len() + comment.len() + 4);
    out.extend_from_slice(&jpg[..2]);
    out.extend_from_slice(&[0xff, 0xfe]);
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.extend_from_slice(&comment);
    out.extend_from_slice(&jpg[2..]);
    assert!(
        !out[..runner_core::protocol::files::BINARY_SNIFF_BYTES].contains(&0),
        "first 8 KB must contain no NUL bytes"
    );
    out
}

#[test]
fn prepare_diff_body_detects_text_classified_raster_preserves_lfs_and_rejects_oversized_svg() {
    use runner_core::companion::TerminalBytes;
    use runner_core::protocol::changes::{ChangesDiff, DiffBody};

    let make_diff = |path: &str, old: Vec<u8>, new: Vec<u8>| ChangesDiff {
        path: path.into(),
        status: FileStatus::Modified,
        counts: DiffCounts::Lines {
            added: 1,
            removed: 1,
        },
        old_blob_id: Some("111".into()),
        new_blob_id: Some("222".into()),
        mode_change: None,
        conflicted: false,
        viewed: false,
        changed_since_viewed: false,
        has_head: true,
        branch: None,
        resolved_base: None,
        body: DiffBody::Text {
            old: TerminalBytes(old),
            new: TerminalBytes(new),
            hunks: Vec::new(),
        },
    };

    // 1. JPEG whose first 8 KB have no NUL bytes still opens as an image Diff.
    let old_jpg = encode_changes_jpeg_with_long_ascii_comment(32, 24, [255, 0, 0]);
    let new_jpg = encode_changes_jpeg_with_long_ascii_comment(48, 32, [0, 255, 0]);
    let jpg_body = super::prepare_diff_body(&make_diff("photo.jpg", old_jpg, new_jpg));
    match jpg_body {
        super::PreparedDiffBody::Image {
            sides: crate::surfaces::files::image::DiffSides::Two { before, after },
        } => {
            assert!(matches!(
                before.state,
                crate::surfaces::files::image::DiffSideState::Ready(ref img)
                    if img.width == 32 && img.height == 24
            ));
            assert!(matches!(
                after.state,
                crate::surfaces::files::image::DiffSideState::Ready(ref img)
                    if img.width == 48 && img.height == 32
            ));
        }
        _ => panic!("expected PreparedDiffBody::Image for JPEG classified as Text"),
    }

    // 2. Git LFS pointer edit on `.png` and plain UTF-8 text starting with "BM..." on `.bmp`
    //    both keep normal text line Diffs.
    let lfs_old =
        b"version https://git-lfs.github.com/spec/v1\noid sha256:aaa\nsize 100\n".to_vec();
    let lfs_new =
        b"version https://git-lfs.github.com/spec/v1\noid sha256:bbb\nsize 200\n".to_vec();
    let lfs_body = super::prepare_diff_body(&make_diff("asset.png", lfs_old, lfs_new));
    assert!(matches!(lfs_body, super::PreparedDiffBody::Unified { .. }));

    let bmp_text_old = b"BMP header specification v1\n".to_vec();
    let bmp_text_new = b"BMP header specification v2\n".to_vec();
    assert!(crate::surfaces::files::image::detect_raster_magic(&bmp_text_old).is_some());
    let bmp_text_body =
        super::prepare_diff_body(&make_diff("notes.bmp", bmp_text_old, bmp_text_new));
    assert!(matches!(
        bmp_text_body,
        super::PreparedDiffBody::Unified { .. }
    ));

    // When one side IS a real raster image and the other is plain text, keep the image Diff
    // so the valid image renders alongside the per-side placeholder.
    let mixed_jpg = encode_changes_jpeg_with_long_ascii_comment(32, 24, [10, 20, 30]);
    let mixed_body = super::prepare_diff_body(&make_diff(
        "photo.jpg",
        b"version https://git-lfs.github.com/spec/v1\noid sha256:aaa\n".to_vec(),
        mixed_jpg,
    ));
    assert!(matches!(
        mixed_body,
        super::PreparedDiffBody::Image {
            sides: crate::surfaces::files::image::DiffSides::Two {
                ref before,
                ref after
            }
        } if matches!(before.state, crate::surfaces::files::image::DiffSideState::Failed)
            && matches!(after.state, crate::surfaces::files::image::DiffSideState::Ready(_))
    ));

    // 3. Oversized SVG (> 16384 px) produces TooManyPixels in Diff without rasterizing.
    let ok_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><rect width="64" height="32" fill="#0f0"/></svg>"##.to_vec();
    let huge_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20000" height="100"><rect width="20000" height="100" fill="#f00"/></svg>"##.to_vec();
    let svg_body = super::prepare_diff_body(&make_diff("icon.svg", ok_svg, huge_svg));
    match svg_body {
        super::PreparedDiffBody::Svg {
            sides: crate::surfaces::files::image::DiffSides::Two { before, after },
            ..
        } => {
            assert!(matches!(
                before.state,
                crate::surfaces::files::image::DiffSideState::Ready(_)
            ));
            assert!(matches!(
                after.state,
                crate::surfaces::files::image::DiffSideState::TooManyPixels {
                    width: 20_000,
                    height: 100,
                    ..
                }
            ));
        }
        _ => panic!("expected PreparedDiffBody::Svg with TooManyPixels side"),
    }
}

#[test]
fn opening_changes_sequences_one_snapshot_across_held_watch_hide_show_resync_and_wsl_wake() {
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::files::FilesEvent;
    use runner_core::protocol::files::GitStatus;

    let mut h = harness(None);
    std::fs::write(h.worktree.join("dirty.txt"), "dirty\n").unwrap();
    let worktree = h.worktree.clone();

    // 1. Open Changes fresh: exactly one opening snapshot runs, and initial: true status
    //    from the watcher must NOT launch a second opening snapshot.
    let ctx = mission_ctx("on-worktree");
    h.show(Some(ctx.clone()));
    wait_watcher_ready(&mut h, &worktree);
    h.wait("opening snapshot loaded after watch ready", |h| {
        h.has("CHANGES_ROW dirty.txt") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    assert_eq!(
        h.read(|v| v.snapshot_launches()),
        1,
        "opening Changes must launch exactly one snapshot"
    );

    let view = h.view();
    let launches_counter = view.read_with(&h.visual, |v, _| v.snapshot_launches_counter());
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 1,
                flush_seq: None,
                initial: true,
            },
            cx,
        );
    });
    h.settle();
    assert_eq!(
        h.read(|v| v.snapshot_launches()),
        1,
        "initial: true files/status must be ignored once opening_snapshot_started is set"
    );

    // 2. Hide -> hold `prepare_watch` -> show: prove the re-shown opening snapshot waits until
    //    `files_watch` finishes (0 launches while `prepare_watch` is held, then +1 on release).
    h.show(None);
    assert!(
        !view.read_with(&h.visual, |v, _| v.opening_snapshot_started()),
        "unwatch on hide must clear opening_snapshot_started"
    );
    let (entered, release) = h.store.read_with(&h.visual, |store, _| {
        store.test_core.files.hold_next_watch()
    });
    let counter_on_gate = std::sync::Arc::clone(&launches_counter);
    let gate_thread = std::thread::spawn(move || {
        entered
            .recv_timeout(Duration::from_secs(10))
            .expect("prepare_watch entered");
        let during_watch = counter_on_gate.load(std::sync::atomic::Ordering::SeqCst);
        release.send(()).unwrap();
        during_watch
    });
    h.show(Some(ctx));
    let launches_while_held = gate_thread.join().unwrap();
    assert_eq!(
        launches_while_held, 1,
        "opening snapshot must not launch before files_watch completes"
    );
    h.wait("re-shown snapshot completes", |h| {
        h.read(|v| v.snapshot_launches() == 2 && v.in_flight_snapshot_seq().is_none())
    });

    // 3. `Resync { rewatch: true }` resets opening_snapshot_started and sequences exactly one snapshot.
    view.update(&mut h.visual, |v, cx| {
        v.receive(FilesEvent::Resync { rewatch: true }, cx);
    });
    h.wait("resync rewatch snapshot completes", |h| {
        h.read(|v| v.snapshot_launches() == 3 && v.in_flight_snapshot_seq().is_none())
    });

    // 4. `WslStopped -> Root` same-path wake: initial: true status still wakes Body::WslStopped
    //    and sequences exactly one opening snapshot when resolving back to Body::Root.
    view.update(&mut h.visual, |v, cx| {
        v.body = super::Body::WslStopped {
            path: worktree.clone(),
            distro: "Ubuntu".into(),
            waking: false,
            error: None,
        };
        v.watched = Some(worktree.clone());
        v.watched_wsl_stopped = true;
        v.on_files_event(
            &FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 2,
                flush_seq: None,
                initial: true,
            },
            cx,
        );
    });
    h.wait(
        "WslStopped -> Root same-path wake loads one snapshot",
        |h| {
            view.read_with(&h.visual, |v, _| matches!(v.body, super::Body::Root(_)))
                && h.read(|v| v.snapshot_launches() == 4 && v.in_flight_snapshot_seq().is_none())
        },
    );

    // 5. Fallback when `files_watch` setup fails: hiding and re-showing with an injected
    //    `prepare_watch` failure still runs the opening snapshot cleanly once watch_chain finishes.
    h.show(None);
    h.store.read_with(&h.visual, |store, _| {
        store.test_core.files.fail_next_watch()
    });
    h.show(Some(mission_ctx("on-worktree")));
    h.wait(
        "opening snapshot falls back cleanly when files_watch fails",
        |h| {
            h.has("CHANGES_ROW dirty.txt")
                && h.read(|v| v.snapshot_launches() == 5 && v.in_flight_snapshot_seq().is_none())
        },
    );
}

#[test]
fn single_flight_safety_and_burst_coalescing_cover_resolve_hide_base_switch_target_and_bursts() {
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::files::FilesEvent;
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    let mut h = harness(None);
    let worktree = h.worktree.clone();
    std::fs::write(worktree.join("tracked.txt"), "v1\n").unwrap();
    git(&worktree, &["branch", "feat/base-a"]);
    git(&worktree, &["branch", "feat/base-b", "HEAD~1"]);
    let tip_short = String::from_utf8(
        Command::new("git")
            .current_dir(&worktree)
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();

    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree);
    h.wait("initial snapshot ready", |h| {
        h.has("CHANGES_ROW tracked.txt") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    let view = h.view();

    // (a) Same-root `resolve()` while a snapshot is held clears `in_flight_snapshot_seq`
    //     so future snapshots never stick.
    view.update(&mut h.visual, |v, cx| {
        v.set_hold_snapshots(true);
        v.load_snapshot(cx);
    });
    h.wait("snapshot held for resolve test", |h| {
        h.read(|v| v.held_snapshots_len() == 1 && v.in_flight_snapshot_seq().is_some())
    });
    view.update(&mut h.visual, |v, cx| v.resolve(cx));
    h.wait("same-root resolve queues fresh snapshot", |h| {
        h.read(|v| v.held_snapshots_len() == 2)
    });
    view.update(&mut h.visual, |v, _| {
        v.set_hold_snapshots(false);
        v.release_held_snapshots();
    });
    h.wait("after resolve release in_flight clears", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none())
    });

    // (b) `hide -> show` while a snapshot is held with a queued pending preview replacement
    //     discards the pending refresh and leaves no stuck flight.
    h.click("CHANGES_ROW tracked.txt");
    h.wait("preview opened", |h| h.has("CHANGES_DIFF_COLUMN"));
    view.update(&mut h.visual, |v, cx| {
        v.set_hold_snapshots(true);
        v.load_snapshot(cx);
        // Queue a pending snapshot with allow_preview_replace = true.
        v.load_snapshot(cx);
    });
    h.wait("snapshot held before hide", |h| {
        h.read(|v| v.held_snapshots_len() == 1)
    });
    h.show(None);
    assert_eq!(
        view.read_with(&h.visual, |v, _| v.in_flight_snapshot_seq()),
        None,
        "hide must clear in_flight_snapshot_seq"
    );
    view.update(&mut h.visual, |v, _| {
        v.set_hold_snapshots(false);
        v.release_held_snapshots();
    });
    h.show(Some(mission_ctx("on-worktree")));
    h.wait("re-shown cleanly after discarded pending snapshot", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none()) && h.has("CHANGES_ROW tracked.txt")
    });

    // (c) Missing-base-A snapshot held while user selects valid base B via `pick_base`,
    //     then release A first: stale missing-base-A must NEVER clear B from settings or UI.
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |s| s.set_changes_base(&worktree, Some("feat/x"), Some("refs/heads/feat/base-a")),
            false,
            cx,
        );
    });
    git(&worktree, &["branch", "-D", "feat/base-a"]);
    view.update(&mut h.visual, |v, cx| {
        v.set_hold_snapshots(true);
        v.load_snapshot(cx);
    });
    h.wait("missing-base-A snapshot held", |h| {
        h.read(|v| v.held_snapshots_len() == 1)
    });
    h.host
        .update(&mut h.visual, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.pick_base(Some("refs/heads/feat/base-b".into()), window, cx);
            });
        })
        .unwrap();
    h.settle();
    // Release A first -> stale A is ignored and immediately launches queued B!
    view.update(&mut h.visual, |v, _| {
        assert!(v.release_one_held_snapshot());
    });
    h.wait("base B snapshot launched after stale A dropped", |h| {
        h.read(|v| v.held_snapshots_len() == 1)
    });
    assert_eq!(
        h.store.read_with(&h.visual, |store, _| {
            store
                .settings
                .changes_base(&worktree, Some("feat/x"))
                .map(str::to_owned)
        }),
        Some("refs/heads/feat/base-b".into()),
        "stale missing-base-A must not clear newly picked base B from settings"
    );
    view.update(&mut h.visual, |v, _| {
        v.set_hold_snapshots(false);
        v.release_held_snapshots();
    });
    h.wait("base B displayed with no missing-base notice", |h| {
        h.has("CHANGES_BASE_CHIP feat/base-b")
            && !h.has("CHANGES_MISSING_BASE_NOTICE")
            && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });

    // (d) `pick_base` + target switch (`files_seq < prev_files_seq`) preserves target
    //     selection AND reconciles inactive fetched lists in UnifiedViewer on early return.
    h.click("CHANGES_ROW tracked.txt");
    h.wait("tracked.txt diff opened", |h| h.has("CHANGES_DIFF_COLUMN"));
    let viewer = view.read_with(&h.visual, |v, _| v.viewer());
    // Pin tracked.txt so it stays open while switching to tip commit target.
    // Drop all real OS watches held by client 0 before Part (d)/(e) so synthetic bursts never race FSEvents.
    h.store
        .read_with(&h.visual, |store, _| store.test_core.files.client_gone(0));
    viewer.update(&mut h.visual, |v, cx| v.pin_tab(0, cx));
    std::fs::write(worktree.join("extra_uncommitted.txt"), "extra\n").unwrap();
    view.update(&mut h.visual, |v, _| v.set_hold_snapshots(true));
    h.host
        .update(&mut h.visual, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.pick_base(None, window, cx);
            });
        })
        .unwrap();
    h.wait("base Auto snapshot held", |h| {
        h.read(|v| v.held_snapshots_len() == 1)
    });
    h.click(format!("CHANGES_COMMIT {tip_short}"));
    h.wait("tip commit selected before snapshot release", |h| {
        h.has("CHANGES_ROW src/sub/added.rs")
    });
    view.update(&mut h.visual, |v, _| {
        v.set_hold_snapshots(false);
        v.release_held_snapshots();
    });
    h.wait(
        "early return preserves commit target and reconciles inactive uncommitted",
        |h| {
            h.has("CHANGES_ROW src/sub/added.rs")
                && viewer.read_with(&h.visual, |v, _| {
                    v.has_uncommitted_diff("extra_uncommitted.txt") == Some(true)
                })
                && h.read(|v| v.in_flight_snapshot_seq().is_none())
        },
    );

    // (e) Rapid burst of 5 distinct events coalesces into at most 1 active + 1 pending snapshot.
    let launches_before = h.read(|v| v.snapshot_launches());
    view.update(&mut h.visual, |v, cx| {
        v.set_hold_snapshots(true);
        for seq in 10..=14u64 {
            v.on_files_event(
                &FilesEvent::Changed(FilesChanged {
                    root: worktree.clone(),
                    folders: vec![String::new()],
                    paths: vec!["tracked.txt".into()],
                    root_missing: false,
                    watch_id: 55,
                    flush_seq: Some(seq),
                }),
                cx,
            );
            v.on_files_event(
                &FilesEvent::Status {
                    root: worktree.clone(),
                    status: PreparedStatus::new(GitStatus::default()),
                    watch_id: 55,
                    flush_seq: Some(seq),
                    initial: false,
                },
                cx,
            );
        }
    });
    h.wait("burst holds only 1 active snapshot", |h| {
        h.read(|v| v.held_snapshots_len() == 1)
    });
    assert_eq!(
        h.read(|v| v.snapshot_launches()),
        launches_before + 1,
        "burst must launch only 1 active snapshot while in flight"
    );
    view.update(&mut h.visual, |v, _| {
        assert!(v.release_one_held_snapshot());
    });
    h.wait("burst launches 1 coalesced follow-up snapshot", |h| {
        h.read(|v| v.held_snapshots_len() == 1)
    });
    assert_eq!(
        h.read(|v| v.snapshot_launches()),
        launches_before + 2,
        "5 rapid paired events must coalesce into 1 active + 1 pending (2 total)"
    );
    view.update(&mut h.visual, |v, _| {
        v.set_hold_snapshots(false);
        v.release_held_snapshots();
    });
    h.wait("coalesced follow-up completes", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
}

#[test]
fn correlated_changed_and_status_events_coalesce_in_both_orders_and_handle_metadata_resync_and_uncorrelated(
) {
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::files::FilesEvent;
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    let mut h = harness(None);
    let worktree = h.worktree.clone();
    std::fs::write(worktree.join("src/lib.rs"), "fn v1() {}\n").unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree);
    h.wait("src/lib.rs listed", |h| {
        h.has("CHANGES_ROW src/lib.rs") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("src/lib.rs diff loaded", |h| {
        h.has("CHANGES_DIFF_COLUMN") && !h.read(|v| v.is_diff_loading())
    });

    let view = h.view();
    let viewer = view.read_with(&h.visual, |v, _| v.viewer());

    // Stop all real OS watches held by client 0 before injecting synthetic correlated events.
    h.store
        .read_with(&h.visual, |store, _| store.test_core.files.client_gone(0));

    // 1. Order A: Changed(77, Some(1)) -> delayed Status(77, Some(1)): 1 snapshot + 1 diff read.
    let snap_before = h.read(|v| v.snapshot_launches());
    let diff_before = viewer.read_with(&h.visual, |v, _| v.diff_read_launches());
    let old_blob = h.read(|v| v.loaded_diff_new_blob());
    std::fs::write(worktree.join("src/lib.rs"), "fn v2_changed_first() {}\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec!["src".into()],
                paths: vec!["src/lib.rs".into()],
                root_missing: false,
                watch_id: 77,
                flush_seq: Some(1),
            }),
            cx,
        );
    });
    h.wait("Changed -> Status: first event settles", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none() && v.loaded_diff_new_blob() != old_blob)
            && !h.read(|v| v.is_diff_loading())
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 77,
                flush_seq: Some(1),
                initial: false,
            },
            cx,
        );
    });
    h.settle();
    assert_eq!(h.read(|v| v.snapshot_launches()), snap_before + 1);
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1
    );

    // 2. Order B: Status(77, Some(2)) -> delayed Changed(77, Some(2)): 1 snapshot + 1 diff read.
    let snap_before = h.read(|v| v.snapshot_launches());
    let diff_before = viewer.read_with(&h.visual, |v, _| v.diff_read_launches());
    let prev_blob = h.read(|v| v.loaded_diff_new_blob());
    std::fs::write(worktree.join("src/lib.rs"), "fn v3_status_first() {}\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 77,
                flush_seq: Some(2),
                initial: false,
            },
            cx,
        );
    });
    h.wait("Status -> Changed: status snapshot & diff settle", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none() && v.loaded_diff_new_blob() != prev_blob)
            && !h.read(|v| v.is_diff_loading())
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec!["src".into()],
                paths: vec!["src/lib.rs".into()],
                root_missing: false,
                watch_id: 77,
                flush_seq: Some(2),
            }),
            cx,
        );
    });
    h.settle();
    assert_eq!(h.read(|v| v.snapshot_launches()), snap_before + 1);
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1
    );

    // 3. Metadata-only Status (watch_id: 77, flush_seq: None) ALWAYS refreshes.
    let snap_before = h.read(|v| v.snapshot_launches());
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 77,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    h.wait("metadata-only status refreshes", |h| {
        h.read(|v| v.snapshot_launches() == snap_before + 1 && v.in_flight_snapshot_seq().is_none())
    });

    // 4. Uncorrelated synthetic events (watch_id: 0) never coalesce away.
    let snap_before = h.read(|v| v.snapshot_launches());
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec![String::new()],
                paths: vec!["src/lib.rs".into()],
                root_missing: false,
                watch_id: 0,
                flush_seq: Some(99),
            }),
            cx,
        );
    });
    h.wait("synthetic Changed refreshes", |h| {
        h.read(|v| v.snapshot_launches() == snap_before + 1 && v.in_flight_snapshot_seq().is_none())
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 0,
                flush_seq: Some(99),
                initial: false,
            },
            cx,
        );
    });
    h.wait("synthetic Status also refreshes", |h| {
        h.read(|v| v.snapshot_launches() == snap_before + 2 && v.in_flight_snapshot_seq().is_none())
    });

    // 5. `Resync { rewatch: true }` resets last_flush_token so reused (77, Some(2)) refreshes.
    view.update(&mut h.visual, |v, cx| {
        v.receive(FilesEvent::Resync { rewatch: true }, cx);
    });
    h.wait("resync completes", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    let snap_before = h.read(|v| v.snapshot_launches());
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 77,
                flush_seq: Some(2),
                initial: false,
            },
            cx,
        );
    });
    h.wait("reused flush token after Resync triggers refresh", |h| {
        h.read(|v| v.snapshot_launches() == snap_before + 1 && v.in_flight_snapshot_seq().is_none())
    });
}

#[test]
fn staging_open_untracked_preview_and_later_crlf_edit_supersede_in_flight_diff_reads() {
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::files::FilesEvent;
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    // Part A: Staging an open untracked file (`Untracked -> Added` with identical `(None, same SHA)`)
    // while an `Untracked` preview read is held in flight invalidates the stale `Untracked` read
    // so stale `U` can never overwrite `A`.
    let mut h = harness(None);
    let worktree = h.worktree.clone();
    std::fs::write(worktree.join("brand_new.rs"), "pub fn fresh() {}\n").unwrap();

    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree);
    h.wait("untracked file listed", |h| {
        h.has("CHANGES_ROW brand_new.rs") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    h.click("CHANGES_ROW brand_new.rs");
    let view = h.view();
    let viewer = view.read_with(&h.visual, |v, _| v.viewer());
    h.wait("untracked preview loaded", |h| {
        viewer.read_with(&h.visual, |v, _| v.loaded_diff_status()) == Some(FileStatus::Untracked)
    });

    // Hold diffs and launch a reload while still Untracked (read #1 holds Untracked).
    // Stop all real OS watches held by client 0 so synthetic test events have deterministic counts.
    h.store
        .read_with(&h.visual, |store, _| store.test_core.files.client_gone(0));
    viewer.update(&mut h.visual, |v, _| v.set_hold_diffs(true));
    view.update(&mut h.visual, |v, cx| {
        v.reload_diff_for_test("brand_new.rs", cx);
    });
    h.wait("Untracked diff read #1 held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_diffs_len() == 1)
    });

    // Stage the file -> authoritative list now reports FileStatus::Added with identical (None, SHA).
    git(&worktree, &["add", "brand_new.rs"]);
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 81,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    h.wait("Added list supersedes held Untracked diff read", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_diffs_len() == 2)
    });

    // Release read #2 (Added) FIRST, confirm Added applied, THEN release stale read #1
    // (Untracked): proves stale U cannot overwrite already-applied A.
    viewer.update(&mut h.visual, |v, _| {
        assert!(v.release_last_held_diff());
    });
    h.wait("newer Added diff applied first", |h| {
        viewer.read_with(&h.visual, |v, _| v.loaded_diff_status()) == Some(FileStatus::Added)
            && !h.read(|v| v.is_diff_loading())
    });
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_diffs(false);
        assert!(v.release_one_held_diff());
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.loaded_diff_status()),
        Some(FileStatus::Added),
        "stale Untracked read arriving after Added must not overwrite Added"
    );

    // Part B: Genuinely later CRLF-only edit on an open diff supersedes an older in-flight read
    // even when filtered blob IDs stay identical.
    git(&worktree, &["config", "core.autocrlf", "true"]);
    std::fs::write(worktree.join("crlf.txt"), b"one\ntwo\n").unwrap();
    git(&worktree, &["add", "crlf.txt"]);
    git(&worktree, &["commit", "-q", "-m", "add crlf fixture"]);
    std::fs::write(worktree.join("crlf.txt"), b"one\nchanged\n").unwrap();
    view.update(&mut h.visual, |v, cx| v.load_snapshot(cx));
    h.wait("crlf.txt listed", |h| {
        h.has("CHANGES_ROW crlf.txt") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    h.click("CHANGES_ROW crlf.txt");
    h.wait("crlf.txt initial diff loaded", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .is_some_and(|(_, _, path, _, _)| path == "crlf.txt")
        }) && !h.read(|v| v.is_diff_loading())
    });

    // Hold diffs, emit edit #1 (LF), then save CRLF-only edit #2 (identical filtered blob) with new flush token.
    viewer.update(&mut h.visual, |v, _| v.set_hold_diffs(true));
    std::fs::write(worktree.join("crlf.txt"), b"one\nchanged_v2\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec![String::new()],
                paths: vec!["crlf.txt".into()],
                root_missing: false,
                watch_id: 88,
                flush_seq: Some(1),
            }),
            cx,
        );
    });
    h.wait("LF edit #1 diff read held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_diffs_len() == 1)
    });

    std::fs::write(worktree.join("crlf.txt"), b"one\r\nchanged_v2\r\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec![String::new()],
                paths: vec!["crlf.txt".into()],
                root_missing: false,
                watch_id: 88,
                flush_seq: Some(2),
            }),
            cx,
        );
    });
    h.wait("later CRLF-only edit #2 supersedes held read #1", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_diffs_len() == 2)
    });

    // Release read #2 (newer CRLF) FIRST, confirm CRLF applied, THEN release stale read #1
    // (older LF): proves stale LF read cannot overwrite CRLF-only edit #2.
    viewer.update(&mut h.visual, |v, _| {
        assert!(v.release_last_held_diff());
    });
    h.wait("CRLF-only superseding diff applies first", |h| {
        !h.read(|v| v.is_diff_loading())
            && h.read(|v| v.unified_diff_view()).is_some_and(|u| {
                u.read_with(&h.visual, |u, _| {
                    u.new_document_text().contains("changed_v2\r\n")
                })
            })
    });
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_diffs(false);
        assert!(v.release_one_held_diff());
    });
    h.settle();
    assert!(
        h.read(|v| v.unified_diff_view()).is_some_and(|u| {
            u.read_with(&h.visual, |u, _| {
                u.new_document_text().contains("changed_v2\r\n")
            })
        }),
        "stale LF read arriving after CRLF-only edit must not overwrite CRLF text"
    );
}

#[test]
fn changes_to_files_handoff_catches_up_interrupted_snapshot_when_status_already_matches() {
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::files::FilesEvent;
    use runner_core::protocol::files::{GitStatus, StatusEntry};

    let mut h = harness(None);
    let worktree = h.worktree.clone();
    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree);
    h.wait("Changes opening snapshot ready", |h| {
        h.has("CHANGES_ROW src/lib.rs") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });

    let view = h.view();
    let viewer = view.read_with(&h.visual, |v, _| v.viewer());

    // Open clean src/sub/util.rs in Code mode while Changes is active.
    viewer.update(&mut h.visual, |v, cx| {
        v.open_pinned_file("src/sub/util.rs".into(), None, cx);
    });
    h.wait(
        "src/sub/util.rs open in Code mode without uncommitted diff",
        |h| {
            h.has("FILE_CODE")
                && viewer.read_with(&h.visual, |v, _| {
                    v.has_uncommitted_diff("src/sub/util.rs") == Some(false)
                })
        },
    );

    // Drop real watches so we can precisely stage an in-flight Changes snapshot alongside an
    // already-updated UnifiedViewer status.
    h.store
        .read_with(&h.visual, |store, _| store.test_core.files.client_gone(0));
    h.settle();

    std::fs::write(
        worktree.join("src/sub/util.rs"),
        "pub fn util() -> i32 { 2 }\n",
    )
    .unwrap();
    let mod_status = GitStatus::new(
        vec![StatusEntry {
            path: "src/sub/util.rs".into(),
            status: FileStatus::Modified,
        }],
        Vec::new(),
    );
    view.update(&mut h.visual, |v, cx| {
        v.set_hold_snapshots(true);
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(mod_status.clone()),
                watch_id: 90,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(mod_status),
                watch_id: 90,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    h.wait(
        "Changes snapshot held while viewer status already updated",
        |h| {
            h.read(|v| v.held_snapshots_len() == 1)
                && viewer.read_with(&h.visual, |v, _| {
                    v.has_uncommitted_diff("src/sub/util.rs") == Some(false)
                })
        },
    );

    // Switch Changes -> Files while Changes's snapshot is still held:
    // ChangesView cancels its snapshot and marks `changes_refresh_interrupted`; even though
    // FilesView's baseline status matches `viewer.status`, UnifiedViewer catches up
    // `uncommitted_files` so src/sub/util.rs gets its Diff toggle and Code hunks.
    h.set_show_files(true);
    h.wait(
        "Files handoff catches up interrupted Changes uncommitted refresh",
        |h| {
            viewer.read_with(&h.visual, |v, _| {
                v.has_uncommitted_diff("src/sub/util.rs") == Some(true)
                    && !v.active_hunk_lines().is_empty()
            }) && h.has("VIEWER_MODE_SWITCH")
        },
    );

    view.update(&mut h.visual, |v, _| {
        v.set_hold_snapshots(false);
        v.release_held_snapshots();
    });
}

#[test]
fn branch_diff_reverted_before_held_read_completes_keeps_loaded_version_and_changes_code_tab_dedups(
) {
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::files::FilesEvent;
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    let mut h = harness(None);
    let worktree = h.worktree.clone();
    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree);
    h.wait("Branch target ready", |h| {
        h.has("CHANGES_ROW src/lib.rs") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });

    let view = h.view();
    let viewer = view.read_with(&h.visual, |v, _| v.viewer());
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("Branch version A diff loaded", |h| {
        h.has("CHANGES_DIFF_COLUMN")
            && !h.read(|v| v.is_diff_loading())
            && h.read(|v| v.loaded_diff_new_blob().is_some())
    });
    let blob_a = h.read(|v| v.loaded_diff_new_blob()).expect("blob A");
    let head_a = String::from_utf8(
        Command::new("git")
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();

    h.store
        .read_with(&h.visual, |store, _| store.test_core.files.client_gone(0));
    h.settle();

    // Part A: Branch diff A -> B (held in flight while Loaded(A) stays displayed) -> A:
    // the second snapshot matches Loaded(A) and must invalidate the held B read so releasing B
    // cannot overwrite Loaded(A).
    viewer.update(&mut h.visual, |v, _| v.set_hold_diffs(true));
    std::fs::write(worktree.join("src/lib.rs"), "fn version_b() {}\n").unwrap();
    git(&worktree, &["commit", "-q", "-am", "version B"]);
    view.update(&mut h.visual, |v, cx| v.load_snapshot(cx));
    h.wait("version B Branch diff read held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_diffs_len() == 1)
            && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    // Reset HEAD back to version A and refresh snapshot.
    git(&worktree, &["reset", "--hard", "-q", &head_a]);
    view.update(&mut h.visual, |v, cx| v.load_snapshot(cx));
    h.wait("reverted version A snapshot settles", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    // Release held B diff: must be discarded by invalidated `diff_read` sequence.
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_diffs(false);
        assert_eq!(v.release_held_diffs(), 1);
    });
    h.settle();
    assert_eq!(
        h.read(|v| v.loaded_diff_new_blob()),
        Some(blob_a),
        "reverted Branch diff must keep Loaded(A) and drop superseded held B read"
    );
    assert!(!h.read(|v| v.is_diff_loading()));

    // Part B: Changes rail Code tab that previously visited Diff (`doc.mode == Code`,
    // `doc.diff == Loaded`) executes at most 1 total diff/hunk read in both paired orders.
    std::fs::write(worktree.join("src/lib.rs"), "fn v1_uncomm() {}\n").unwrap();
    view.update(&mut h.visual, |v, cx| v.load_snapshot(cx));
    h.wait("Uncommitted target available", |h| {
        h.has("CHANGES_COMMIT_UNCOMMITTED") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    h.click("CHANGES_COMMIT_UNCOMMITTED");
    h.wait("src/lib.rs listed under Uncommitted", |h| {
        h.has("CHANGES_ROW src/lib.rs")
    });
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("Uncommitted src/lib.rs diff loaded", |h| {
        h.has("CHANGES_DIFF_COLUMN")
            && !h.read(|v| v.is_diff_loading())
            && viewer.read_with(&h.visual, |v, _| {
                v.loaded_diff_meta().is_some_and(|(t, _, p, _, _)| {
                    *t == SelectedTarget::Uncommitted && p == "src/lib.rs"
                })
            })
    });
    h.click("VIEWER_MODE_CODE");
    h.wait("src/lib.rs in Code mode with cached Diff", |h| {
        h.has("FILE_CODE")
            && viewer.read_with(&h.visual, |v, _| {
                !v.showing_diff() && v.loaded_diff_meta().is_some()
            })
    });

    // Order 1: Changed(79, 21) -> Status(79, 21) = 1 total diff/hunk read.
    let reads_before = viewer.read_with(&h.visual, |v, _| {
        v.diff_read_launches() + v.hunk_read_launches()
    });
    let prev_blob = h.read(|v| v.loaded_diff_new_blob());
    std::fs::write(
        worktree.join("src/lib.rs"),
        "fn v2_changes_changed_first() {}\n",
    )
    .unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec!["src".into()],
                paths: vec!["src/lib.rs".into()],
                root_missing: false,
                watch_id: 79,
                flush_seq: Some(21),
            }),
            cx,
        );
    });
    h.wait("Changes Code tab Changed -> Status settles", |h| {
        h.read(|v| v.in_flight_snapshot_seq().is_none() && v.loaded_diff_new_blob() != prev_blob)
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 79,
                flush_seq: Some(21),
                initial: false,
            },
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()
            + v.hunk_read_launches()),
        reads_before + 1,
        "Changes Code tab with loaded Diff must execute only 1 read on Changed -> Status"
    );

    // Order 2: Status(79, 22) -> Changed(79, 22) = 1 total diff/hunk read, and flipping back to
    // Diff loads fresh v3 (never stale v2).
    let reads_before = viewer.read_with(&h.visual, |v, _| {
        v.diff_read_launches() + v.hunk_read_launches()
    });
    std::fs::write(
        worktree.join("src/lib.rs"),
        "fn v3_changes_status_first() {}\n",
    )
    .unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 79,
                flush_seq: Some(22),
                initial: false,
            },
            cx,
        );
    });
    h.wait(
        "Changes Status invalidates cached diff and fetches v3 hunks",
        |h| {
            h.read(|v| v.in_flight_snapshot_seq().is_none())
                && viewer.read_with(&h.visual, |v, _| {
                    v.loaded_diff_meta().is_none()
                        && v.diff_read_launches() + v.hunk_read_launches() == reads_before + 1
                        && !v.active_hunk_lines().is_empty()
                })
        },
    );
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec!["src".into()],
                paths: vec!["src/lib.rs".into()],
                root_missing: false,
                watch_id: 79,
                flush_seq: Some(22),
            }),
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()
            + v.hunk_read_launches()),
        reads_before + 1,
        "Changes Code tab with loaded Diff must execute only 1 read on Status -> Changed"
    );
    h.click("VIEWER_MODE_DIFF");
    h.wait("switching back to Diff loads fresh v3 content", |h| {
        !h.read(|v| v.is_diff_loading())
            && h.read(|v| v.unified_diff_view()).is_some_and(|u| {
                u.read_with(&h.visual, |u, _| {
                    u.new_document_text().contains("v3_changes_status_first")
                })
            })
    });
}

#[test]
fn files_rail_pinned_branch_diff_coalesces_paired_events_and_base_change_supersedes_held_code_hunks(
) {
    use crate::surfaces::files::tree::PreparedStatus;
    use crate::surfaces::files::FilesEvent;
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    let mut h = harness(None);
    let worktree = h.worktree.clone();
    // Create an explicit base `alt-base` pointing at the exact same commit as `main`,
    // plus two commits on separate refs (`other-b`, `other-c`) touching `src/lib.rs`
    // while keeping the same comparison base (`main`).
    git(&worktree, &["branch", "alt-base", "main"]);
    let orig_head = String::from_utf8(
        Command::new("git")
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    git(&worktree, &["checkout", "-q", "-b", "other-b"]);
    std::fs::write(worktree.join("src/lib.rs"), "fn branch_status_first() {}\n").unwrap();
    git(&worktree, &["commit", "-q", "-am", "other-b"]);
    git(&worktree, &["checkout", "-q", "-b", "other-c"]);
    std::fs::write(
        worktree.join("src/lib.rs"),
        "fn branch_changed_first() {}\n",
    )
    .unwrap();
    git(&worktree, &["commit", "-q", "-am", "other-c"]);
    git(&worktree, &["checkout", "-q", "feat/x"]);
    assert_eq!(
        String::from_utf8(
            Command::new("git")
                .current_dir(&worktree)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim(),
        orig_head
    );

    h.show(Some(mission_ctx("on-worktree")));
    wait_watcher_ready(&mut h, &worktree);
    h.wait("Changes Branch target ready", |h| {
        h.has("CHANGES_ROW src/lib.rs") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });

    let view = h.view();
    let viewer = view.read_with(&h.visual, |v, _| v.viewer());
    h.click("CHANGES_ROW src/lib.rs");
    h.wait("Branch src/lib.rs diff loaded", |h| {
        h.has("CHANGES_DIFF_COLUMN")
            && !h.read(|v| v.is_diff_loading())
            && h.read(|v| v.loaded_diff_new_blob().is_some())
    });
    viewer.update(&mut h.visual, |v, cx| v.pin_tab(0, cx));

    // Switch Changes -> Files while keeping the pinned Branch diff tab open.
    h.set_show_files(true);
    h.wait("Files rail active with pinned Branch diff", |h| {
        h.has("CHANGES_DIFF_COLUMN") && viewer.read_with(&h.visual, |v, _| !v.is_diff_loading())
    });
    h.store
        .read_with(&h.visual, |store, _| store.test_core.files.client_gone(0));
    h.settle();

    // Part A (Order 1): Status(82, Some(1)) -> Changed(82, Some(1)) on pinned Branch diff
    // in Files rail executes only 1 total diff read.
    let diff_before = viewer.read_with(&h.visual, |v, _| v.diff_read_launches());
    let prev_blob = viewer.read_with(&h.visual, |v, _| {
        v.loaded_diff_meta()
            .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
    });
    git(&worktree, &["checkout", "-q", "other-b"]);
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 82,
                flush_seq: Some(1),
                initial: false,
            },
            cx,
        );
    });
    h.wait("Status updates pinned Branch diff to other-b", |h| {
        viewer.read_with(&h.visual, |v, _| {
            !v.is_diff_loading()
                && v.loaded_diff_meta()
                    .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
                    != prev_blob
                && v.tab_diff_view().is_some_and(|u| {
                    u.read_with(&h.visual, |u, _| {
                        u.new_document_text().contains("branch_status_first")
                    })
                })
        })
    });
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec!["src".into()],
                paths: vec!["src/lib.rs".into()],
                root_missing: false,
                watch_id: 82,
                flush_seq: Some(1),
            }),
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1,
        "Files rail pinned Branch diff must dedup Status -> Changed to 1 read"
    );

    // Part B (Order 2): Changed(82, Some(2)) -> Status(82, Some(2)) while Changed's diff read
    // is still held in flight executes only 1 total diff read.
    let diff_before = viewer.read_with(&h.visual, |v, _| v.diff_read_launches());
    git(&worktree, &["checkout", "-q", "other-c"]);
    viewer.update(&mut h.visual, |v, _| v.set_hold_diffs(true));
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Changed(FilesChanged {
                root: worktree.clone(),
                folders: vec!["src".into()],
                paths: vec!["src/lib.rs".into()],
                root_missing: false,
                watch_id: 82,
                flush_seq: Some(2),
            }),
            cx,
        );
    });
    h.wait("Changed starts held Branch diff read", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_diffs_len() == 1)
    });
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 82,
                flush_seq: Some(2),
                initial: false,
            },
            cx,
        );
    });
    h.wait(
        "Status Branch snapshot applies other-c while Changed diff is still held",
        |h| {
            viewer.read_with(&h.visual, |v, _| {
                v.active_diff_scope_label()
                    .is_some_and(|label| label.contains("other-c"))
            })
        },
    );
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1,
        "paired Status arriving during held Changed Branch diff must not start a 2nd read"
    );
    assert_eq!(viewer.read_with(&h.visual, |v, _| v.held_diffs_len()), 1);
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_diffs(false);
        assert_eq!(v.release_held_diffs(), 1);
    });
    h.wait("held Changed Branch diff applies other-c", |h| {
        viewer.read_with(&h.visual, |v, _| {
            !v.is_diff_loading()
                && v.tab_diff_view().is_some_and(|u| {
                    u.read_with(&h.visual, |u, _| {
                        u.new_document_text().contains("branch_changed_first")
                    })
                })
        })
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1
    );

    // Part C: Branch Code hunk load held on explicit `alt-base` is superseded (not stuck)
    // when `alt-base` is deleted and Auto falls back to `main` with the exact same blob pair.
    git(&worktree, &["checkout", "-q", "feat/x"]);
    h.set_show_files(false);
    h.wait("Changes rail restored", |h| {
        h.has("CHANGES_BASE_CHIP Auto · main") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    h.click("CHANGES_BASE_CHIP Auto · main");
    h.wait("base picker lists alt-base", |h| {
        h.has("CHANGES_BASE_PICKER_ITEM 1 alt-base")
    });
    h.click("CHANGES_BASE_PICKER_ITEM 1 alt-base");
    h.wait("base switched to alt-base", |h| {
        h.has("CHANGES_BASE_CHIP alt-base") && h.read(|v| v.in_flight_snapshot_seq().is_none())
    });
    h.click("VIEWER_MODE_CODE");
    h.wait(
        "pinned Branch tab flipped to Code mode under alt-base",
        |h| h.has("FILE_CODE") && viewer.read_with(&h.visual, |v, _| !v.showing_diff()),
    );

    h.set_show_files(true);
    h.wait("Files rail active with Branch Code tab", |h| {
        h.has("FILE_CODE")
    });
    h.store
        .read_with(&h.visual, |store, _| store.test_core.files.client_gone(0));
    h.settle();

    // Commit a 2-hunk change to `src/lib.rs` while holding hunk loads so read #1 runs with
    // `requested_base = Some("refs/heads/alt-base")` and stays held in flight.
    let two_hunk_lib = "fn alpha_v3() {\n    let a = 100;\n}\n\n\n\n\n\n\n\n\n\nfn beta_v3() {\n    let b = 200;\n}\n";
    std::fs::write(worktree.join("src/lib.rs"), two_hunk_lib).unwrap();
    git(&worktree, &["commit", "-q", "-am", "two-hunk lib"]);
    let hunks_before = viewer.read_with(&h.visual, |v, _| v.hunk_read_launches());
    viewer.update(&mut h.visual, |v, _| v.set_hold_hunks(true));
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 82,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    h.wait("alt-base Branch Code hunk read #1 held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_hunks_len() == 1)
    });

    // Delete `alt-base`: Auto falls back to `main` (same commit SHA -> identical blob pair!)
    // while `expected_base` changes `Some("refs/heads/alt-base") -> None`.
    git(&worktree, &["branch", "-D", "alt-base"]);
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Status {
                root: worktree.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 82,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    h.wait(
        "base change to Auto (same blobs) supersedes held alt-base hunk read",
        |h| viewer.read_with(&h.visual, |v, _| v.held_hunks_len() == 2),
    );
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 2
    );

    // Release stale read #1 first (dropped by seq/base mismatch), then read #2 (applies cleanly).
    viewer.update(&mut h.visual, |v, _| {
        assert!(v.release_one_held_hunk());
    });
    h.settle();
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(false);
        assert!(v.release_one_held_hunk());
    });
    h.wait("replacement Auto-base hunk read populates hunks", |h| {
        viewer.read_with(&h.visual, |v, _| !v.active_hunk_lines().is_empty())
    });
}

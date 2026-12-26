use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, size, Context, Entity, Modifiers, TestAppContext, VisualTestContext,
    Window, WindowHandle,
};
use runner_core::protocol::files::{FilesRootSource, WorktreeKind};

use super::tree::PreparedStatus;
use super::{FilesEvent, FilesPanel, FilesView};
use crate::surfaces::side_panel::{PanelContext, PanelSubject, PanelSurface, Widened};
use crate::theme::{self, ThemeVariant};
use crate::theme_snapshot::{assert_border, assert_fill_color, assert_text, ThemeGuard};

struct Host {
    panel: FilesPanel,
    context: Option<PanelContext>,
    /// A view drawn without the panel, so never shown and never watching.
    unshown: Option<Entity<FilesView>>,
    /// Focus outside the Files view, and how often the pane's ⌘W reached it.
    elsewhere: Option<gpui::FocusHandle>,
    closed_panes: usize,
    /// The app zoom actions that reached the window, as the app's own do.
    app_zooms: Vec<&'static str>,
    /// Whether the owner's layout shows the tree beside an open file.
    tree_fits: bool,
    maximized: bool,
    maximize_requests: usize,
    /// Optional terminal paired with `panel` through `FileLinkRoute`, for
    /// end-to-end terminal file-link tests.
    terminal: Option<crate::AttachedChat>,
    link_panel_shown: usize,
}

impl Render for Host {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(view) = self.unshown.clone() {
            return div().size_full().flex().flex_col().child(view);
        }
        let body = match &self.context {
            Some(context) => {
                let settings = &crate::app_store::global_app_store(cx).read(cx).settings;
                let has_file = self
                    .panel
                    .view(&context.subject)
                    .is_some_and(|view| view.read(cx).has_tabs(cx));
                // As `FilesPanel::layout`: no room and no file, no widening.
                let widened = (self.tree_fits || has_file).then_some(Widened {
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
            .on_action(cx.listener(|host, _: &crate::ZoomReset, _, _| host.app_zooms.push("reset")))
            .children(
                self.elsewhere
                    .clone()
                    .map(|focus| div().h(px(4.)).key_context("Terminal").track_focus(&focus)),
            )
            .children(self.terminal.as_ref().map(|chat| {
                let style = crate::terminal::element::TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    icon_font: None,
                    copy_on_select: false,
                };
                let route = crate::file_links::FileLinkRoute::new(
                    cx.weak_entity(),
                    |host: &mut Self, cx| {
                        host.context
                            .as_ref()
                            .map(|context| host.panel.link_view(context, cx))
                    },
                    |host: &Self, _cx| {
                        host.context
                            .as_ref()
                            .and_then(|context| host.panel.view(&context.subject))
                    },
                    |host: &mut Self, cx| {
                        host.link_panel_shown += 1;
                        cx.notify();
                    },
                    |host: &Self, _cx| crate::file_links::FileLinkRouteState {
                        local: host.context.as_ref().is_none_or(|context| !context.remote),
                        panel_open: true,
                        wsl: None,
                    },
                );
                div()
                    .debug_selector(|| "FILES_LINK_TERMINAL".into())
                    .flex_none()
                    .w(px(340.))
                    .h(px(120.))
                    .child(
                        crate::terminal::element::TerminalElement::new(
                            chat.terminal.clone(),
                            chat.terminal_interaction.clone(),
                            chat.terminal_input.clone(),
                            chat.terminal_focus.clone(),
                            true,
                            true,
                            style,
                        )
                        .file_links(Some(route))
                        .cached(),
                    )
            }))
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
        ])
        .args(["-c", "commit.gpgsign=false"])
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

/// A committed repository with `src/deep/x.rs`, `a.txt`, `old.txt` and a
/// `.gitignore` of `target/`, `.worktrees/` and `*.log`.
fn repo(dir: &Path) {
    std::fs::create_dir_all(dir.join("src/deep")).unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/config"), "[core]\n\tautocrlf = false\n").unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join(".gitignore"), "target/\n.worktrees/\n*.log\n").unwrap();
    std::fs::write(dir.join("src/deep/x.rs"), "fn x() {}\n").unwrap();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(dir.join("old.txt"), "old\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

/// `path` as the tests write it to the database: the real folder on Unix,
/// where macOS's temporary folder is a symlink, and as is on Windows, where
/// a canonical path is a `\\?\` path git does not report.
fn real(path: &Path) -> PathBuf {
    if cfg!(windows) {
        path.to_path_buf()
    } else {
        path.canonicalize().unwrap()
    }
}

/// Paths from git and paths from the tests name the same folder.
#[track_caller]
fn assert_same(actual: Option<impl AsRef<Path>>, expected: &Path) {
    let actual = actual.expect("a path");
    assert_eq!(
        actual.as_ref().canonicalize().unwrap(),
        expected.canonicalize().unwrap(),
        "{:?}",
        actual.as_ref()
    );
}

struct Harness {
    temp: tempfile::TempDir,
    repo: PathBuf,
    _cx: TestAppContext,
    store: Entity<crate::app_store::AppStore>,
    host: WindowHandle<Host>,
    visual: VisualTestContext,
}

fn sql(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

fn harness(context: Option<PanelContext>) -> Harness {
    let linked = matches!(
        context.as_ref().map(|c| &c.subject),
        Some(PanelSubject::Mission(id)) if id == "on-worktree"
    );
    build_harness(context, linked)
}

/// The in-project chat starts in src. Only tests that visit feat/x need a second checkout.
fn build_harness(context: Option<PanelContext>, linked: bool) -> Harness {
    let temp = tempfile::tempdir().unwrap();
    let repo_path = temp.path().join("runner");
    repo(&repo_path);
    let repo_path = real(&repo_path);
    let worktree = repo_path.join(".worktrees/feat-x");
    if linked {
        git(
            &repo_path,
            &["worktree", "add", "-q", "-b", "feat/x", ".worktrees/feat-x"],
        );
    } else {
        std::fs::create_dir(repo_path.join(".worktrees")).unwrap();
    }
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
                 VALUES ('runner', 'runner', '{repo}', 0, '2026-11-04T00:00:00Z');
                 INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
                 VALUES ('in-project', 'stopped', 'shell', 'shell', '{src}', 'runner'),
                        ('outside', 'stopped', 'shell', 'shell', '{home}', NULL);
                 INSERT INTO missions (id, title, status, started_at, cwd, project_id)
                 VALUES ('on-worktree', 'M', 'running', '2026-11-04T00:00:00Z', '{worktree}', 'runner'),
                        ('gone', 'G', 'running', '2026-11-04T00:00:00Z', '{gone}', 'runner');",
                repo = sql(&repo_path),
                src = sql(&repo_path.join("src")),
                home = sql(temp.path()),
                worktree = sql(&worktree),
                gone = sql(&repo_path.join(".worktrees/merged")),
            ))
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let host = cx.add_window(|_, cx| Host {
        panel: FilesPanel::default(),
        context,
        unshown: None,
        elsewhere: Some(cx.focus_handle()),
        closed_panes: 0,
        app_zooms: Vec::new(),
        tree_fits: true,
        maximized: false,
        maximize_requests: 0,
        terminal: None,
        link_panel_shown: 0,
    });
    let visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(340.), px(900.)));
    let mut harness = Harness {
        temp,
        repo: repo_path,
        _cx: cx,
        store,
        host,
        visual,
    };
    harness.settle();
    harness
}

fn chat(id: &str) -> PanelContext {
    PanelContext {
        subject: PanelSubject::Session(id.into()),
        surface: PanelSurface::Chat,
        cwd: None,
        project: (id == "in-project").then(|| "runner".into()),
        remote: false,
        following: None,
        peer_root: None,
    }
}

fn mission(id: &str) -> PanelContext {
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

struct ReadView<'a> {
    view: &'a FilesView,
    cx: &'a gpui::App,
}

impl std::ops::Deref for ReadView<'_> {
    type Target = FilesView;

    fn deref(&self) -> &Self::Target {
        self.view
    }
}

impl ReadView<'_> {
    fn has_tabs(&self) -> bool {
        self.view.has_tabs(self.cx)
    }

    fn widening(&self) -> Option<bool> {
        self.view.widening(self.cx)
    }

    fn has_uncommitted_diff(&self, path: &str) -> Option<bool> {
        self.view.has_uncommitted_diff(path, self.cx)
    }

    fn open_tabs(&self) -> Vec<String> {
        self.view.open_tabs(self.cx)
    }

    fn active_tab(&self) -> Option<String> {
        self.view.active_tab(self.cx)
    }

    fn code_view(&self) -> Option<Entity<super::code::CodeView>> {
        self.view.code_view(self.cx)
    }

    fn image_canvas(&self) -> Option<Entity<super::image::ImageCanvas>> {
        self.view.image_canvas(self.cx)
    }

    fn active_is_image_tab(&self) -> bool {
        self.view.active_is_image_tab(self.cx)
    }

    fn showing_diff(&self) -> bool {
        self.view.showing_diff(self.cx)
    }

    fn tab_diff_view(&self) -> Option<Entity<crate::surfaces::changes::UnifiedDiffView>> {
        self.view.tab_diff_view(self.cx)
    }

    fn read_seq(&self, path: &str) -> Option<u64> {
        self.view.read_seq(path, self.cx)
    }

    fn reading(&self, path: &str) -> bool {
        self.view.reading(path, self.cx)
    }

    fn last_search(&self) -> Option<u64> {
        self.view.last_search(self.cx)
    }

    fn launched(
        &self,
    ) -> Vec<(
        Option<crate::app_settings::FileLinkEditor>,
        PathBuf,
        Option<u32>,
    )> {
        self.view.launched(self.cx)
    }

    fn rendered_view(&self) -> Option<Entity<crate::ui::markdown::MarkdownView>> {
        self.view.rendered_view(self.cx)
    }

    fn opened_urls(&self) -> Vec<String> {
        self.view.opened_urls(self.cx)
    }

    fn find_state(&self) -> Option<(Option<String>, Option<usize>)> {
        self.view.find_state(self.cx)
    }
}

impl Harness {
    fn settle(&mut self) {
        self.visual.run_until_parked();
    }

    fn stop_real_watches(&mut self) {
        self.wait("all watches settled before client_gone", |h| {
            h.host
                .read_with(&h.visual, |host, cx| host.panel.all_watches_settled(cx))
                .unwrap()
        });
        self.store.read_with(&self.visual, |store, _| {
            store.test_core.files.client_gone(0)
        });
        self.settle();
    }

    /// Runs the app until `ready`, for replies that come from git or the
    /// watcher's own threads.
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
            .unwrap_or_else(|| panic!("missing {selector}"));
        self.visual
            .simulate_click(bounds.center(), Modifiers::default());
        self.settle();
    }

    fn view(&mut self) -> Entity<FilesView> {
        self.host
            .read_with(&self.visual, |host, _| {
                let subject = &host.context.as_ref().unwrap().subject;
                host.panel.view(subject)
            })
            .unwrap()
            .expect("a shown view")
    }

    fn read<T>(&mut self, read: impl FnOnce(ReadView<'_>) -> T) -> T {
        let view = self.view();
        view.read_with(&self.visual, |view, cx| read(ReadView { view, cx }))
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

    fn redraw(&mut self) {
        self.visual.update(|window, _| window.refresh());
        self.settle();
    }

    /// The roots the daemon's file service is watching.
    fn daemon_watches(&mut self) -> Vec<PathBuf> {
        self.store.read_with(&self.visual, |store, _| {
            store.test_core.files.watched_roots()
        })
    }

    fn status_read(&mut self) -> bool {
        !self.has("FILES_STATUS_READING") && self.has("FILES_ROOT_HEADER")
    }
}

#[test]
fn a_chat_in_a_project_opens_its_checkout_with_git_status() {
    let mut h = harness(Some(chat("in-project")));
    std::fs::write(h.repo.join("a.txt"), "changed\n").unwrap();
    std::fs::write(h.repo.join("src/new.rs"), "new\n").unwrap();
    std::fs::create_dir_all(h.repo.join("target/debug")).unwrap();
    h.show(None);
    h.show(Some(chat("in-project")));
    // The watcher can report a status or listing taken between these writes.
    h.wait("the status", |h| {
        h.has("FILES_LETTER a.txt") && h.has("FILES_LETTER src/new.rs") && h.has("FILES_ROW target")
    });

    assert_eq!(h.read(|view| view.state()), "root");
    let root = h.read(|view| view.root().cloned()).unwrap();
    assert_eq!(root.name, "runner");
    assert_eq!(root.git.as_ref().unwrap().worktree, WorktreeKind::Main);
    assert_eq!(root.cwd.as_deref(), Some("src"));
    for row in [
        ".worktrees",
        "src",
        "src/deep",
        "src/new.rs",
        "target",
        "a.txt",
    ] {
        assert!(h.has(format!("FILES_ROW {row}")), "{row}");
    }
    assert!(!h.has("FILES_ROW .git"));
    assert!(h.has("FILES_CWD_TAG"), "the working directory is tagged");
    assert!(h.has("FILES_LETTER src/new.rs"));
    assert!(h.has("FILES_DOT src"));
    assert!(!h.has("FILES_DOT target"));
    assert!(h.has("FILES_CHANGED 2"));
}

#[test]
fn status_letters_selection_and_dimmed_entries_follow_both_themes() {
    let _theme = ThemeGuard::new();
    let mut h = harness(Some(chat("in-project")));
    std::fs::write(h.repo.join("a.txt"), "changed\n").unwrap();
    std::fs::write(h.repo.join("src/new.rs"), "new\n").unwrap();
    std::fs::create_dir_all(h.repo.join("target")).unwrap();
    h.show(None);
    h.show(Some(chat("in-project")));
    h.wait("the status", |h| {
        h.has("FILES_LETTER a.txt")
            && h.has("FILES_LETTER src/new.rs")
            && h.has("FILES_ROW_IGNORED")
    });
    h.click("FILES_ROW a.txt");
    // The click also opens the file, read in the background: let it land
    // before the tree is drawn for each theme.
    h.wait("the file", |h| h.has("FILE_CODE"));
    for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
        theme::set_active_variant(variant);
        h.redraw();
        assert_text(&mut h.visual, "FILES_LETTER M", theme::warning());
        assert_text(&mut h.visual, "FILES_LETTER U", theme::accent());
        assert_text(&mut h.visual, "FILES_ROW_IGNORED", theme::faint());
        assert_fill_color(
            &mut h.visual,
            "FILES_ROW_SELECTED",
            Some(theme::surface_selected()),
        );
        assert_border(&mut h.visual, "FILES_ROW_SELECTED", theme::faint());
    }
}

#[test]
fn tree_rows_span_the_column_with_a_guide_for_each_ancestor() {
    let mut h = harness(Some(chat("in-project")));
    h.wait("the folder", |h| h.has("FILES_ROW src/deep"));
    h.click("FILES_ROW src/deep");
    h.wait("the nested folder", |h| h.has("FILES_ROW src/deep/x.rs"));

    let tree = h.visual.debug_bounds("FILES_TREE").unwrap();
    for selector in ["FILES_ROW a.txt", "FILES_ROW src/deep/x.rs"] {
        let row = h.visual.debug_bounds(selector).unwrap();
        assert_eq!(row.left(), tree.left(), "{selector}");
        assert_eq!(row.right(), tree.right(), "{selector}");
    }

    assert!(!h.has("FILES_GUIDE a.txt 0"));
    assert!(h.has("FILES_GUIDE src/deep 0"));
    assert!(!h.has("FILES_GUIDE src/deep 1"));
    let deep = h.visual.debug_bounds("FILES_GUIDE src/deep 0").unwrap();
    let outer = h
        .visual
        .debug_bounds("FILES_GUIDE src/deep/x.rs 0")
        .unwrap();
    let inner = h
        .visual
        .debug_bounds("FILES_GUIDE src/deep/x.rs 1")
        .unwrap();
    assert_eq!(
        outer.left(),
        deep.left(),
        "an ancestor's guide stays straight"
    );
    assert_eq!(outer.top(), deep.bottom(), "the rows' guides join");
    assert!(inner.left() > outer.left());
}

#[test]
fn a_long_line_scrolls_by_an_always_visible_flush_horizontal_scrollbar() {
    let mut h = viewer(chat("in-project"));
    // Plain `.txt` has no background syntax-highlight notify, proving the
    // deferred post-paint invalidation paints the scrollbar on first load
    // without any pointer movement or extra redraw.
    std::fs::write(
        h.repo.join("tiny-wide.txt"),
        format!("{}\n", "x".repeat(300)).repeat(4),
    )
    .unwrap();
    h.open("tiny-wide.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let code = h.code();
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let bounds = h.visual.debug_bounds("FILE_CODE").unwrap();
    assert_eq!(
        bounds.bottom(),
        viewer_bounds.bottom(),
        "CodeView sits flush to the viewer bottom with zero dead band"
    );

    // Visible immediately on first load (unfocused, zero pointer movement) with 16 px track flush to bottom.
    let track = h.visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
    assert_eq!(track.bottom(), viewer_bounds.bottom());
    assert!((track.size.height - px(16.)).abs() < px(0.5));
    let thumb = h.visual.debug_bounds("SCROLLBAR_THUMB_X").unwrap();
    assert!(thumb.bottom() <= bounds.bottom());
    assert!(thumb.size.width < bounds.size.width / 2.);
    assert!((thumb.size.height - px(5.)).abs() < px(0.5));

    // Clicking and dragging right near the bottom rim works directly from unfocused state.
    let grab = gpui::point(thumb.center().x, track.bottom() - px(1.));
    let target = grab + gpui::point(px(80.), px(0.));
    h.visual
        .simulate_mouse_down(grab, gpui::MouseButton::Left, Modifiers::default());
    // The first move starts the drag; the next one moves it.
    for _ in 0..2 {
        h.visual
            .simulate_mouse_move(target, Some(gpui::MouseButton::Left), Modifiers::default());
    }
    h.visual
        .simulate_mouse_up(target, gpui::MouseButton::Left, Modifiers::default());
    h.settle();
    assert!(code.read_with(&h.visual, |code, _| code.scroll_offset().x) > px(0.));
    assert_eq!(
        code.read_with(&h.visual, |code, _| code.selected_text()),
        None,
        "dragging the thumb selects no text"
    );
}

#[test]
fn viewer_bottom_clearance_stays_flush_for_code_and_diff_and_padded_for_non_code_bodies() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("src/long.rs"),
        format!("{}\n", "x".repeat(600)).repeat(4),
    )
    .unwrap();
    std::fs::write(
        h.repo.join("docs.md"),
        (0..60)
            .map(|i| format!("Paragraph {i} with enough text to overflow vertically.\n\n"))
            .collect::<String>(),
    )
    .unwrap();
    std::fs::write(h.repo.join("blob.bin"), [0u8, 1, 2, 3, 255]).unwrap();
    // Modify a tracked plain-text file (no syntax-highlight notify) so Diff mode is available.
    std::fs::write(
        h.repo.join("a.txt"),
        format!("{}\n", "y".repeat(600)).repeat(240),
    )
    .unwrap();

    // 1. CodeView: flush to viewer bottom; font size change does not scale 16 px track.
    h.open("src/long.rs");
    h.wait("code file", |h| h.has("FILE_CODE"));
    h.redraw();
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let code_bounds = h.visual.debug_bounds("FILE_CODE").unwrap();
    assert_eq!(code_bounds.bottom(), viewer_bounds.bottom());
    let track_13 = h.visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
    assert!((track_13.size.height - px(16.)).abs() < px(0.5));

    h.set(|settings| settings.files_font_size = Some(24));
    h.redraw();
    let track_24 = h.visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
    assert!(
        (track_24.size.height - px(16.)).abs() < px(0.5),
        "viewer font size must not scale scrollbar track height"
    );

    h.visual.update(|window, _| {
        window.set_rem_size(px(24.));
        window.refresh();
    });
    h.redraw();
    let track_zoom = h.visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
    assert!(
        (track_zoom.size.height - px(24.)).abs() < px(0.5),
        "app zoom 150% scales scrollbar track height to 24 px"
    );
    h.visual.update(|window, _| {
        window.set_rem_size(px(16.));
        window.refresh();
    });
    h.set(|settings| settings.files_font_size = None);
    h.redraw();

    // 2. UnifiedDiffView: flush to viewer bottom with 16 px horizontal bar and both thumbs visible on first load.
    h.open("a.txt");
    h.wait("modified file", |h| {
        h.has("FILE_CODE") && h.has("VIEWER_MODE_DIFF")
    });
    h.click("VIEWER_MODE_DIFF");
    h.wait("diff view", |h| h.has("CHANGES_DIFF_CODE"));
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let diff_bounds = h.visual.debug_bounds("CHANGES_DIFF_CODE").unwrap();
    assert_eq!(diff_bounds.bottom(), viewer_bounds.bottom());
    let diff_track = h.visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
    assert_eq!(diff_track.bottom(), viewer_bounds.bottom());
    assert!((diff_track.size.height - px(16.)).abs() < px(0.5));
    assert!(h.has("SCROLLBAR_THUMB"));
    assert!(h.has("SCROLLBAR_THUMB_X"));

    // 3. Rendered Markdown: retains 8 px bottom padding (#1440) and hover-revealed App scrollbar.
    h.open("docs.md");
    h.wait("rendered markdown", |h| h.has("FILE_MARKDOWN"));
    h.redraw();
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let md_bounds = h.visual.debug_bounds("FILE_MARKDOWN").unwrap();
    assert!(
        (viewer_bounds.bottom() - md_bounds.bottom() - px(8.)).abs() < px(0.5),
        "rendered Markdown keeps 8 px bottom corner clearance: viewer={viewer_bounds:?} md={md_bounds:?}"
    );
    assert!(
        !h.has("SCROLLBAR_THUMB"),
        "rendered Markdown keeps hover-revealed App scrollbar"
    );

    // 4. Image tab: retains 8 px bottom padding (#1440).
    std::fs::write(
        h.repo.join("sample.png"),
        encode_test_png(32, 32, [40, 120, 220, 255]),
    )
    .unwrap();
    h.open("sample.png");
    h.wait("image canvas", |h| h.has("IMAGE_CANVAS"));
    h.redraw();
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let img_bounds = h.visual.debug_bounds("IMAGE_CANVAS").unwrap();
    assert!(
        (viewer_bounds.bottom() - img_bounds.bottom() - px(8.)).abs() < px(0.5),
        "image tab keeps 8 px bottom corner clearance: viewer={viewer_bounds:?} img={img_bounds:?}"
    );

    // 5. SVG rendered retains 8 px bottom padding; SVG Source becomes flush CodeView.
    std::fs::write(
        h.repo.join("mark.svg"),
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><rect width="64" height="32" fill="#39e5ff"/></svg>"##,
    )
    .unwrap();
    h.open("mark.svg");
    h.wait("svg rendered", |h| {
        h.has("IMAGE_CANVAS") && h.has("FILE_MD_SOURCE")
    });
    h.redraw();
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let svg_bounds = h.visual.debug_bounds("IMAGE_CANVAS").unwrap();
    assert!(
        (viewer_bounds.bottom() - svg_bounds.bottom() - px(8.)).abs() < px(0.5),
        "rendered SVG keeps 8 px bottom corner clearance: viewer={viewer_bounds:?} svg={svg_bounds:?}"
    );
    h.click("FILE_MD_SOURCE");
    h.wait("svg source", |h| h.has("FILE_CODE"));
    h.redraw();
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let svg_code_bounds = h.visual.debug_bounds("FILE_CODE").unwrap();
    assert_eq!(
        svg_code_bounds.bottom(),
        viewer_bounds.bottom(),
        "SVG Source CodeView sits flush to viewer bottom"
    );

    // 6. Placeholder body (Binary): retains 8 px bottom padding (#1440).
    h.open("blob.bin");
    h.wait("binary placeholder", |h| h.has("FILE_BINARY"));
    h.redraw();
    let viewer_bounds = h.visual.debug_bounds("FILE_VIEWER").unwrap();
    let bin_bounds = h.visual.debug_bounds("FILE_BINARY").unwrap();
    assert!(
        (viewer_bounds.bottom() - bin_bounds.bottom() - px(8.)).abs() < px(0.5),
        "binary placeholder keeps 8 px bottom corner clearance: viewer={viewer_bounds:?} bin={bin_bounds:?}"
    );
}

#[test]
fn a_file_that_fits_shows_no_horizontal_scrollbar() {
    let mut h = viewer(chat("in-project"));
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.redraw();
    let bounds = h.visual.debug_bounds("FILE_CODE").unwrap();
    h.visual
        .simulate_mouse_move(bounds.center(), None, Modifiers::default());
    h.settle();
    assert!(!h.has("SCROLLBAR_THUMB_X"));
}

#[test]
fn reading_status_shows_until_the_first_status_arrives() {
    let mut h = harness(None);
    // Status arrives with the watch, which only a shown view holds.
    h.host
        .update(&mut h.visual, |host, _, cx| {
            let viewer = cx.new(|cx| super::open_file::UnifiedViewer::new(chat("in-project"), cx));
            host.unshown = Some(cx.new(|cx| FilesView::new(chat("in-project"), viewer, cx)));
            cx.notify();
        })
        .unwrap();
    h.wait("the root", |h| h.has("FILES_ROW a.txt"));
    assert!(h.has("FILES_STATUS_READING"));
    let view = h
        .host
        .read_with(&h.visual, |host, _| host.unshown.clone())
        .unwrap()
        .unwrap();
    view.update(&mut h.visual, |view, cx| view.set_shown(true, cx));
    h.wait("the status", |h| !h.has("FILES_STATUS_READING"));
    assert!(!h.has("FILES_CHANGED 0"), "a clean checkout shows no count");
}

#[test]
fn a_chat_outside_a_project_chooses_a_folder_and_keeps_it_across_restarts() {
    let mut h = harness(Some(chat("outside")));
    assert_eq!(h.read(|view| view.state()), "choose");
    assert!(h.has("FILES_CHOOSE"));
    assert!(h.has("FILES_CHOOSE files-choose-project 0"));
    h.click("FILES_CHOOSE files-choose-project 0");
    h.wait("the chosen root", |h| h.has("FILES_ROW a.txt"));
    let root = h.read(|view| view.root().cloned()).unwrap();
    assert_same(Some(&root.path), &h.repo);
    assert_eq!(root.source, FilesRootSource::Saved);

    // Switching away and back, then a fresh view as after a restart.
    h.show(Some(chat("in-project")));
    h.show(Some(chat("outside")));
    assert_same(
        h.read(|view| view.root().map(|root| root.path.clone())),
        &h.repo,
    );
    h.host
        .update(&mut h.visual, |host, _, _| {
            host.panel = FilesPanel::default()
        })
        .unwrap();
    h.redraw();
    h.wait("the saved root", |h| h.has("FILES_ROW a.txt"));
    assert_same(
        h.read(|view| view.root().map(|root| root.path.clone())),
        &h.repo,
    );
}

#[test]
fn a_typed_path_roots_the_tree_and_a_bare_name_asks_for_a_full_path() {
    let mut h = harness(Some(chat("outside")));
    let field = h.read(|view| view.choose_field.clone());
    let focus = field.read_with(&h.visual, |field, _| field.focus_handle());
    h.visual.update(|window, cx| focus.focus(window, cx));
    h.visual.simulate_input("runner");
    h.visual.simulate_keystrokes("enter");
    h.settle();
    assert!(h.has("FILES_ERROR"));
    let path = h.repo.join("src").to_string_lossy().into_owned();
    field.update(&mut h.visual, |field, cx| field.reset(path, cx));
    h.visual.update(|window, cx| focus.focus(window, cx));
    h.visual.simulate_keystrokes("enter");
    h.wait("the typed root", |h| h.has("FILES_ROW deep"));
    assert_same(
        h.read(|view| view.root().map(|root| root.path.clone())),
        &h.repo.join("src"),
    );
    assert!(!h.has("FILES_ERROR"));
}

#[test]
fn a_mission_opens_its_worktree_and_the_picker_roots_it_at_the_main_checkout() {
    let mut h = harness(Some(mission("on-worktree")));
    h.wait("the worktree", |h| h.has("FILES_ROW a.txt"));
    let root = h.read(|view| view.root().cloned()).unwrap();
    assert_eq!(root.name, "feat-x");
    assert_eq!(root.git.as_ref().unwrap().worktree, WorktreeKind::Linked);
    assert!(!h.has("FILES_ROW .worktrees"));

    h.click("FILES_ROOT_BUTTON");
    assert!(h.has("FILES_PICKER"));
    h.wait("the worktrees", |h| h.has("FILES_PICKER_ITEM 2"));
    let items = h.read(|view| view.picker.as_ref().unwrap().items.clone());
    assert!(items[0].path.is_none(), "Choose folder… first");
    assert_eq!(items[1].title, "runner", "then the main checkout");
    assert!(items[1].subtitle.starts_with("main · "));
    assert_eq!(items[2].title, "feat-x");
    assert!(items[2].current);
    assert_eq!(
        h.read(|view| view.picker.as_ref().unwrap().highlighted),
        1,
        "Enter stays on the first folder as the worktrees arrive"
    );

    // Typing filters; the projects only list for a chat outside a project.
    h.visual.simulate_input("feat");
    h.settle();
    assert!(h.has("FILES_PICKER_ITEM 0"));
    assert!(h.has("FILES_PICKER_ITEM 1"), "feat-x and Choose folder…");
    assert!(!h.has("FILES_PICKER_ITEM 2"));
    h.visual.simulate_keystrokes("escape");
    h.settle();
    assert!(!h.has("FILES_PICKER"));

    h.click("FILES_ROOT_BUTTON");
    h.wait("the worktrees", |h| h.has("FILES_PICKER_ITEM 2"));
    h.click("FILES_PICKER_ITEM 1");
    h.wait("the main checkout", |h| h.has("FILES_ROW .worktrees"));
    assert_same(
        h.read(|view| view.root().map(|root| root.path.clone())),
        &h.repo,
    );
    h.wait("the status", |h| h.status_read());
    h.click("FILES_ROW .worktrees");
    let ignored = h.read(|view| {
        view.tree_ref()
            .unwrap()
            .rows()
            .iter()
            .filter(|row| row.path.starts_with(".worktrees"))
            .all(|row| row.ignored && row.letter.is_none())
    });
    assert!(ignored, ".worktrees is dimmed and carries no letters");
}

#[test]
fn enter_in_the_picker_applies_a_typed_path() {
    let mut h = harness(Some(mission("on-worktree")));
    h.wait("the worktree", |h| h.has("FILES_ROW a.txt"));
    h.click("FILES_ROOT_BUTTON");
    let path = h.repo.join("src").to_string_lossy().into_owned();
    h.visual.simulate_input(&path);
    h.visual.simulate_keystrokes("enter");
    h.wait("the typed root", |h| h.has("FILES_ROW deep"));
    assert!(!h.has("FILES_PICKER"));
}

#[test]
fn a_missing_checkout_offers_the_main_checkout() {
    let mut h = harness(Some(mission("gone")));
    assert_eq!(h.read(|view| view.state()), "missing");
    assert!(h.has("FILES_MISSING"));
    assert!(h.has("FILES_ROOT_BUTTON"), "the picker stays reachable");
    h.click("FILES_SHOW_MAIN");
    h.wait("the main checkout", |h| h.has("FILES_ROW a.txt"));
    assert_same(
        h.read(|view| view.root().map(|root| root.path.clone())),
        &h.repo,
    );
}

#[test]
fn a_remote_subject_never_asks_the_daemon() {
    let mut h = harness(Some(PanelContext {
        remote: true,
        ..chat("not-on-this-computer")
    }));
    assert!(h.has("FILES_REMOTE"));
    assert_eq!(h.read(|view| view.state()), "remote");
    assert_eq!(h.read(|view| view.watched()), None);
}

#[test]
fn a_plain_folder_has_no_status() {
    let mut h = harness(Some(chat("outside")));
    let plain = h.temp.path().join("notes");
    std::fs::create_dir_all(plain.join("drafts")).unwrap();
    std::fs::write(plain.join("todo.md"), "x").unwrap();
    let plain = real(&plain);
    let view = h.view();
    view.update(&mut h.visual, |view, cx| view.set_root(Some(plain), cx));
    h.wait("the plain root", |h| h.has("FILES_ROW todo.md"));
    assert!(h.read(|view| view.root().unwrap().git.is_none()));
    assert!(!h.has("FILES_STATUS_READING"));
    assert!(!h.has("FILES_CHANGED 0"));
}

#[test]
fn the_watch_follows_the_shown_view_and_its_root() {
    let mut h = build_harness(Some(chat("in-project")), true);
    h.wait("the root and confirmed watch", |h| {
        h.has("FILES_ROW a.txt") && h.read(|view| view.watched().is_some())
    });
    let repo = h.repo.clone();
    assert_same(h.read(|view| view.watched()), &repo);

    let view = h.view();
    h.show(None);
    assert_eq!(view.read_with(&h.visual, |view, _| view.watched()), None);

    h.show(Some(chat("in-project")));
    h.wait("the re-shown watch", |h| {
        h.read(|view| view.watched().is_some())
    });
    assert_same(h.read(|view| view.watched()), &repo);
    let src = repo.join("src");
    view.update(&mut h.visual, |view, cx| {
        view.set_root(Some(src.clone()), cx)
    });
    h.wait("the new root and watch", |h| {
        h.has("FILES_ROW deep")
            && h.read(|view| {
                view.watched().and_then(|p| p.canonicalize().ok()) == src.canonicalize().ok()
            })
    });
    assert_same(h.read(|view| view.watched()), &src);

    // Another subject's view takes the watch over.
    h.show(Some(mission("on-worktree")));
    assert_eq!(view.read_with(&h.visual, |view, _| view.watched()), None);
}

#[test]
fn an_edit_on_disk_updates_the_tree_in_place() {
    let mut h = harness(Some(chat("in-project")));
    h.wait("the status", |h| {
        h.status_read() && h.has("FILES_ROW src/deep")
    });
    h.click("FILES_ROW src/deep");
    assert!(h.has("FILES_ROW src/deep/x.rs"));
    h.click("FILES_ROW src/deep/x.rs");
    let fresh = h.repo.join("src/deep/fresh.rs");
    let mut touched = Instant::now() - Duration::from_secs(1);
    // FSEvents can miss a write in the instant its stream starts, so write
    // again until the watcher reports it.
    h.wait("the watcher", |h| {
        if touched.elapsed() >= Duration::from_secs(1) {
            std::fs::write(&fresh, format!("{:?}\n", Instant::now())).unwrap();
            touched = Instant::now();
        }
        h.has("FILES_LETTER src/deep/fresh.rs")
    });
    let rows = h.read(|view| {
        view.tree_ref()
            .unwrap()
            .rows()
            .iter()
            .map(|row| row.path.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        rows[..5],
        [
            ".worktrees",
            "src",
            "src/deep",
            "src/deep/fresh.rs",
            "src/deep/x.rs"
        ],
        "expansion kept"
    );
    assert_eq!(h.read(|view| view.selected()), Some("src/deep/x.rs".into()));
    assert!(h.has("FILES_ROW_SELECTED"));
    assert!(h.has("FILES_CHANGED 1"));
}

#[test]
fn a_large_folder_draws_only_the_visible_rows() {
    let mut h = harness(Some(chat("outside")));
    let big = h.temp.path().join("big");
    std::fs::create_dir_all(&big).unwrap();
    for index in 0..3000 {
        std::fs::write(big.join(format!("f{index:04}.txt")), "").unwrap();
    }
    let big = real(&big);
    let view = h.view();
    view.update(&mut h.visual, |view, cx| view.set_root(Some(big), cx));
    h.wait("the listing", |h| h.has("FILES_ROW f0000.txt"));
    assert_eq!(h.read(|view| view.tree_ref().unwrap().rows().len()), 3000);
    assert!(!h.has("FILES_ROW f2999.txt"));
    assert!(!h.has("FILES_ROW f0100.txt"));
}

#[test]
fn the_keyboard_moves_opens_and_types_ahead() {
    let mut h = harness(Some(chat("in-project")));
    h.wait("the root", |h| h.has("FILES_ROW a.txt"));
    h.click("FILES_ROW .gitignore");
    assert_eq!(h.read(|view| view.selected()), Some(".gitignore".into()));
    h.visual.simulate_keystrokes("down");
    h.settle();
    assert_eq!(h.read(|view| view.selected()), Some("a.txt".into()));
    h.visual.simulate_keystrokes("o");
    h.settle();
    assert_eq!(h.read(|view| view.selected()), Some("old.txt".into()));

    h.visual.simulate_keystrokes("space");
    h.visual.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(
        h.tabs(),
        [".gitignore", "old.txt"],
        "the click and Space or Enter each open a tab"
    );

    assert!(
        h.has("FILES_ROW src/deep"),
        "the working directory starts open"
    );
    h.click("FILES_ROW src");
    assert!(
        !h.has("FILES_ROW src/deep"),
        "a click closes an open folder"
    );
    h.visual.simulate_keystrokes("right");
    h.settle();
    assert!(h.has("FILES_ROW src/deep"), "→ opens it");
    h.visual.simulate_keystrokes("left");
    h.settle();
    assert!(!h.has("FILES_ROW src/deep"), "← closes it");
}

#[test]
fn each_root_state_draws_in_both_themes() {
    let _theme = ThemeGuard::new();
    for (context, selector) in [
        (chat("outside"), "FILES_CHOOSE"),
        (mission("gone"), "FILES_MISSING"),
        (
            PanelContext {
                remote: true,
                ..chat("elsewhere")
            },
            "FILES_REMOTE",
        ),
    ] {
        let mut h = harness(Some(context));
        for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
            theme::set_active_variant(variant);
            h.redraw();
            assert!(h.has(selector), "{selector}");
            assert_text(&mut h.visual, "FILES_TITLE", theme::text());
        }
    }
    let mut h = harness(Some(mission("gone")));
    for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
        theme::set_active_variant(variant);
        h.redraw();
        assert_text(&mut h.visual, "FILES_BODY", theme::muted());
    }
}

#[test]
fn right_clicking_a_folder_shows_files_from_there() {
    let mut h = harness(Some(chat("in-project")));
    h.wait("the root", |h| h.has("FILES_ROW a.txt"));
    let file = h.visual.debug_bounds("FILES_ROW a.txt").unwrap();
    h.visual.simulate_mouse_down(
        file.center(),
        gpui::MouseButton::Right,
        Modifiers::default(),
    );
    h.settle();
    assert!(h.has("CONTEXT_MENU_ITEM_1"), "Copy path and the reveal row");
    assert!(
        !h.has("CONTEXT_MENU_ITEM_2"),
        "no Show files from here on a file"
    );
    h.click("CONTEXT_MENU_ITEM_0");
    assert_same(
        h.visual.read_from_clipboard().and_then(|item| item.text()),
        &h.repo.join("a.txt"),
    );

    let folder = h.visual.debug_bounds("FILES_ROW src/deep").unwrap();
    h.visual.simulate_mouse_down(
        folder.center(),
        gpui::MouseButton::Right,
        Modifiers::default(),
    );
    h.settle();
    assert!(h.has("CONTEXT_MENU_ITEM_2"));
    h.click("CONTEXT_MENU_ITEM_0");
    h.wait("the new root", |h| h.has("FILES_ROW x.rs"));
    let root = h.read(|view| view.root().cloned()).unwrap();
    assert_same(Some(&root.path), &h.repo.join("src/deep"));
    assert_eq!(root.source, FilesRootSource::Saved);
}

#[test]
fn a_dropped_panel_releases_its_views_and_their_watch() {
    let mut h = harness(Some(chat("in-project")));
    h.wait("the root", |h| h.has("FILES_ROW a.txt"));
    let repo = h.repo.clone();
    h.wait("the daemon's watch", |h| h.daemon_watches().len() == 1);
    assert_same(h.daemon_watches().first(), &repo);

    // Open the picker and a context menu, whose callbacks hold the view.
    h.click("FILES_ROOT_BUTTON");
    h.visual.simulate_keystrokes("escape");
    h.settle();
    let row = h.visual.debug_bounds("FILES_ROW a.txt").unwrap();
    h.visual
        .simulate_mouse_down(row.center(), gpui::MouseButton::Right, Modifiers::default());
    h.settle();
    h.visual.simulate_keystrokes("escape");
    h.settle();

    let weak = h.view().downgrade();
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.panel.release(cx);
            host.context = None;
        })
        .unwrap();
    h.redraw();
    h.wait("the view's release", |h| {
        h.visual.update(|_, _| weak.upgrade().is_none())
    });
    h.wait("the daemon's unwatch", |h| h.daemon_watches().is_empty());
}

#[test]
fn an_evicted_view_is_released() {
    let mut h = harness(Some(chat("outside")));
    let first = h.view().downgrade();
    for index in 0..super::KEPT_VIEWS {
        h.show(Some(PanelContext {
            remote: true,
            ..chat(&format!("elsewhere-{index}"))
        }));
    }
    h.wait("the evicted view's release", |h| {
        h.visual.update(|_, _| first.upgrade().is_none())
    });
}

#[test]
fn a_root_that_fails_keeps_the_view_usable() {
    let mut h = harness(Some(chat("outside")));
    let missing = h.temp.path().join("nowhere").to_string_lossy().into_owned();
    let field = h.read(|view| view.choose_field.clone());
    let focus = field.read_with(&h.visual, |field, _| field.focus_handle());
    field.update(&mut h.visual, |field, cx| field.reset(missing.clone(), cx));
    h.visual.update(|window, cx| focus.focus(window, cx));
    h.visual.simulate_keystrokes("enter");
    h.wait("the error", |h| h.has("FILES_ERROR"));
    assert!(h.has("FILES_CHOOSE"), "Choose a folder stays");
    let path = h.repo.to_string_lossy().into_owned();
    field.update(&mut h.visual, |field, cx| field.reset(path, cx));
    h.visual.update(|window, cx| focus.focus(window, cx));
    h.visual.simulate_keystrokes("enter");
    h.wait("the corrected root", |h| h.has("FILES_ROW a.txt"));
    assert!(!h.has("FILES_ERROR"));

    // From the picker of a rooted tree, the tree stays.
    h.click("FILES_ROOT_BUTTON");
    h.visual.simulate_input(&missing);
    h.visual.simulate_keystrokes("enter");
    h.wait("the error", |h| h.has("FILES_ERROR"));
    assert!(h.has("FILES_ROW a.txt"), "the tree stays");
    assert_same(
        h.read(|view| view.root().map(|root| root.path.clone())),
        &h.repo,
    );
}

#[test]
fn the_picker_keeps_its_highlight_in_view() {
    let mut h = harness(Some(chat("outside")));
    h.store.update(&mut h.visual, |store, cx| {
        let mut sql_text = String::new();
        for index in 0..30 {
            let folder = h.temp.path().join(format!("project-{index:02}"));
            std::fs::create_dir_all(&folder).unwrap();
            sql_text.push_str(&format!(
                "INSERT INTO projects (id, name, cwd, position, created_at)
                 VALUES ('project-{index:02}', 'project-{index:02}', '{cwd}', {position}, '2026-11-04T00:00:00Z');",
                cwd = sql(&real(&folder)),
                position = index + 1,
            ));
        }
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute_batch(&sql_text)
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    h.settle();
    h.click("FILES_CHOOSE files-choose-project 0");
    h.wait("the root", |h| h.has("FILES_ROW a.txt"));
    h.click("FILES_ROOT_BUTTON");
    h.wait("the projects", |h| h.has("FILES_PICKER_ITEM 1"));
    let count = h.read(|view| view.picker.as_ref().unwrap().items.len());
    assert!(count > 25, "{count} items");
    let list = h.visual.debug_bounds("FILES_PICKER_LIST").unwrap();
    let visible = |h: &mut Harness, index: usize| {
        h.visual
            .debug_bounds(format!("FILES_PICKER_ITEM {index}").leak())
            .is_some_and(|item| item.top() >= list.top() && item.bottom() <= list.bottom())
    };
    for _ in 0..count - 1 {
        h.visual.simulate_keystrokes("down");
    }
    h.settle();
    let last = h.read(|view| view.picker.as_ref().unwrap().highlighted);
    assert_eq!(last, count - 1);
    assert!(visible(&mut h, last), "the highlight scrolls into view");
    assert!(!visible(&mut h, 0));

    h.visual.simulate_input("project-2");
    h.settle();
    assert_eq!(h.read(|view| view.picker.as_ref().unwrap().highlighted), 1);
    assert!(visible(&mut h, 0), "filtering starts at the top");
    assert!(visible(&mut h, 1));
}

#[test]
fn an_ignored_folder_is_read_again_when_reopened() {
    let mut h = harness(None);
    std::fs::create_dir_all(h.repo.join("target/debug")).unwrap();
    std::fs::write(h.repo.join("target/debug/old.o"), "").unwrap();
    h.show(Some(chat("in-project")));
    h.wait("the status", |h| {
        h.status_read() && h.has("FILES_ROW target")
    });
    h.click("FILES_ROW target");
    h.wait("target", |h| h.has("FILES_ROW target/debug"));
    h.click("FILES_ROW target/debug");
    h.wait("target/debug", |h| h.has("FILES_ROW target/debug/old.o"));

    h.click("FILES_ROW target");
    assert!(!h.has("FILES_ROW target/debug"));
    std::fs::remove_file(h.repo.join("target/debug/old.o")).unwrap();
    std::fs::write(h.repo.join("target/debug/new.o"), "").unwrap();
    std::fs::write(h.repo.join("target/fresh.log"), "").unwrap();
    // The selected row draws as FILES_ROW_SELECTED.
    h.click("FILES_ROW_SELECTED");
    h.wait("the new listings", |h| {
        h.has("FILES_ROW target/debug/new.o") && h.has("FILES_ROW target/fresh.log")
    });
    assert!(!h.has("FILES_ROW target/debug/old.o"));
}

#[test]
fn overlapping_root_choices_save_the_last_one() {
    use runner_core::protocol::files::{FilesRootOutcome, FilesSubject};

    let mut h = harness(Some(chat("outside")));
    let first = real(&h.repo.join("src"));
    let last = h.repo.clone();
    let view = h.view();
    let (release, gate) = futures::channel::oneshot::channel();
    view.update(&mut h.visual, |view, cx| {
        view.root_gate = Some(gate);
        view.set_root(Some(first), cx);
        view.set_root(Some(last.clone()), cx);
    });
    h.settle();
    assert_eq!(
        h.read(|view| view.state()),
        "choose",
        "the second choice waits for the first to be saved"
    );
    release.send(()).unwrap();
    h.wait("the last root", |h| h.has("FILES_ROW a.txt"));
    assert_same(
        h.read(|view| view.root().map(|root| root.path.clone())),
        &last,
    );
    let saved = h.store.read_with(&h.visual, |store, _| {
        runner_daemon::files::root(&store.test_core, &FilesSubject::Session("outside".into()))
            .unwrap()
    });
    let FilesRootOutcome::Root(saved) = saved else {
        panic!("{saved:?}")
    };
    assert_same(Some(&saved.path), &last);
}

// ── The file viewer (m4) ───────────────────────────────────────────────

impl Harness {
    fn double_click(&mut self, selector: impl Into<String>) {
        let selector: String = selector.into();
        let bounds = self
            .visual
            .debug_bounds(selector.clone().leak())
            .unwrap_or_else(|| panic!("missing {selector}"));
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
        }
        self.settle();
    }

    fn tabs(&mut self) -> Vec<String> {
        self.read(|view| view.open_tabs())
    }

    fn open(&mut self, path: &str) {
        let view = self.view();
        view.update(&mut self.visual, |view, cx| view.open_file(path.into(), cx));
        self.settle();
    }

    fn code(&mut self) -> Entity<super::code::CodeView> {
        self.read(|view| view.code_view())
            .expect("a file shown as code")
    }

    fn line(&mut self, line: usize) -> String {
        let code = self.code();
        code.read_with(&self.visual, |code, _| {
            code.document().line(line).to_owned()
        })
    }

    fn focus_code(&mut self) {
        let code = self.code();
        let focus = code.read_with(&self.visual, |code, _| code.focus_handle().clone());
        self.visual.update(|window, cx| focus.focus(window, cx));
        self.settle();
    }
}

fn configure_viewer(h: &mut Harness) {
    h.visual.simulate_resize(size(px(900.), px(700.)));
    h.visual.update(|_, cx| {
        cx.bind_keys([crate::keymap::load_binding(
            &crate::keymap::platform_default("cmd-w"),
            crate::CloseTab,
            None,
            cx,
        )]);
        crate::keymap::install_file_viewer_bindings(cx);
    });
}

fn viewer(context: PanelContext) -> Harness {
    let mut h = harness(Some(context));
    configure_viewer(&mut h);
    h.wait("the root", |h| h.has("FILES_ROW a.txt"));
    h
}

/// Shows `context` and waits until the background watcher's initial
/// `FILES_STATUS_EVENT` has been emitted and applied by the view, so later
/// `receive_status` calls cannot race with startup status delivery.
fn wait_for_startup_watcher(h: &mut Harness, context: PanelContext) {
    use runner_core::protocol::files::{FilesStatusChanged, GitStatus, FILES_STATUS_EVENT};
    let events = h
        .store
        .read_with(&h.visual, |store, _| store.test_core.events.clone());
    let mut sent = events.subscribe();
    h.show(Some(context));
    h.wait("the status", |h| h.status_read());
    let root = h.read(|view| view.root().unwrap().path.clone());

    h.wait("the watcher's first status", |_| {
        std::iter::from_fn(|| sent.try_recv().ok()).any(|event| {
            event.name == FILES_STATUS_EVENT
                && serde_json::from_value::<FilesStatusChanged>(event.payload)
                    .is_ok_and(|update| update.root == root)
        })
    });
    let marker = GitStatus::new(Vec::new(), vec!["marker".into()]);
    events.emit(
        FILES_STATUS_EVENT,
        &FilesStatusChanged {
            root,
            status: marker.clone(),
            watch_id: 0,
            flush_seq: None,
            initial: false,
        },
    );
    h.wait("the status sent after it", |h| {
        h.read(|view| view.git_status().as_ref() == Some(&marker))
    });
}

fn viewer_after_startup_watcher(context: PanelContext) -> Harness {
    let mut h = harness(None);
    configure_viewer(&mut h);
    wait_for_startup_watcher(&mut h, context);
    h.wait("the root", |h| h.has("FILES_ROW a.txt"));
    receive_status(&mut h, runner_core::protocol::files::GitStatus::default());
    h
}

fn primary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

#[test]
fn every_click_opens_a_tab_that_stays_and_an_open_file_switches_to_it() {
    let mut h = viewer(chat("in-project"));
    h.click("FILES_ROW a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert_eq!(h.tabs(), ["a.txt"]);
    assert_eq!(h.line(0), "a");

    h.click("FILES_ROW old.txt");
    h.wait("the next file", |h| h.has("FILE_TAB old.txt"));
    assert_eq!(h.tabs(), ["a.txt", "old.txt"], "each click keeps its tab");

    // A double-click is two clicks: nothing more.
    h.double_click("FILES_ROW .gitignore");
    h.wait("a third tab", |h| h.has("FILE_TAB .gitignore"));
    assert_eq!(h.tabs(), ["a.txt", "old.txt", ".gitignore"]);
    h.double_click("FILE_TAB old.txt");
    assert_eq!(h.read(|view| view.active_tab()), Some("old.txt".into()));
    assert_eq!(h.tabs().len(), 3);

    // Opening a file already open switches to its tab.
    h.click("FILES_ROW a.txt");
    assert_eq!(h.read(|view| view.active_tab()), Some("a.txt".into()));
    assert_eq!(h.tabs().len(), 3);

    for name in ["a.txt", "old.txt", ".gitignore"] {
        h.click(format!("FILE_TAB_CLOSE {name}"));
    }
    h.wait("compact project tree", |h| !h.has("FILE_VIEWER"));
    assert!(!h.has("FILE_CODE"));
    assert!(h.has("FILES_ROW a.txt"));
}

#[test]
fn switching_tabs_reveals_the_file_in_the_tree_and_marks_changed_files() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("a.txt"), "changed\n").unwrap();
    h.wait("the status", |h| h.has("FILES_LETTER a.txt"));
    h.click("FILES_ROW src");
    assert!(!h.has("FILES_ROW src/deep"));
    h.open("src/deep/x.rs");
    h.open("a.txt");
    h.wait("the letter", |h| h.has("FILE_TAB_LETTER a.txt M"));
    h.click("FILE_TAB src/deep/x.rs");
    h.wait("the revealed row", |h| {
        h.read(|view| view.selected()).as_deref() == Some("src/deep/x.rs")
    });
    assert!(h.has("FILES_ROW src/deep"), "its folders opened");
}

#[test]
fn the_tab_strip_overflows_into_a_list_of_every_open_file() {
    let mut h = viewer(chat("in-project"));
    for index in 0..9 {
        std::fs::write(h.repo.join(format!("src/file_{index}.rs")), "x\n").unwrap();
    }
    for index in 0..9 {
        h.open(&format!("src/file_{index}.rs"));
    }
    h.redraw();
    h.redraw();
    assert!(
        h.has("FILE_TAB_LIST"),
        "the list button shows while tabs are cut off"
    );
    // The edge fades cover only the tabs' band, clear of the card's rounded corners (#1440).
    let tab = h
        .visual
        .debug_bounds("FILE_TAB src/file_8.rs".to_string().leak())
        .unwrap();
    let fades = ["FILE_TAB_FADE_LEFT", "FILE_TAB_FADE_RIGHT"]
        .into_iter()
        .filter_map(|fade| h.visual.debug_bounds(fade).map(|bounds| (fade, bounds)))
        .collect::<Vec<_>>();
    assert!(!fades.is_empty(), "an overflowing strip shows an edge fade");
    for (fade, bounds) in fades {
        assert!(
            bounds.top() >= tab.top() - px(0.5) && bounds.bottom() <= tab.bottom() + px(0.5),
            "{fade} {bounds:?} spills past the tabs' band {tab:?}"
        );
    }
    h.click("FILE_TAB_LIST");
    assert!(h.has("FILE_TAB_LIST_POPUP"));
    for index in 0..9 {
        assert!(h.has(format!("FILE_LIST_ITEM src/file_{index}.rs")));
    }
    h.click("FILE_LIST_ITEM src/file_2.rs");
    assert!(!h.has("FILE_TAB_LIST_POPUP"));
    assert_eq!(
        h.read(|view| view.active_tab()),
        Some("src/file_2.rs".into())
    );
}

#[test]
fn cmd_w_closes_the_file_tab_only_while_the_files_view_has_focus() {
    let mut h = viewer(chat("in-project"));
    h.open("a.txt");
    h.open("old.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));

    h.focus_code();
    h.visual.simulate_keystrokes("ctrl-tab");
    h.settle();
    assert_eq!(h.read(|view| view.active_tab()), Some("a.txt".into()));
    h.visual.simulate_keystrokes("ctrl-shift-tab");
    h.settle();
    assert_eq!(h.read(|view| view.active_tab()), Some("old.txt".into()));

    let close = crate::keymap::platform_default("cmd-w");
    h.visual.simulate_keystrokes(&close);
    h.settle();
    assert_eq!(h.tabs(), ["a.txt"]);
    let closed = |h: &mut Harness| {
        h.host
            .read_with(&h.visual, |host, _| host.closed_panes)
            .unwrap()
    };
    assert_eq!(closed(&mut h), 0, "the pane stays");

    // With focus outside the panel ⌘W keeps closing the pane.
    let elsewhere = h
        .host
        .read_with(&h.visual, |host, _| host.elsewhere.clone())
        .unwrap()
        .unwrap();
    h.visual.update(|window, cx| elsewhere.focus(window, cx));
    h.visual.simulate_keystrokes(&close);
    h.settle();
    assert_eq!(closed(&mut h), 1);
    assert_eq!(h.tabs().len(), 1);

    // In find's field ⌘W still closes the file tab.
    h.open("old.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    h.visual.simulate_keystrokes(&close);
    h.settle();
    assert_eq!(h.tabs(), ["a.txt"]);
    assert_eq!(closed(&mut h), 1);

    // In the tree with the last tab closed, ⌘W falls through to the pane.
    h.click("FILES_ROW src");
    h.visual.simulate_keystrokes(&close);
    h.settle();
    assert!(h.tabs().is_empty());
    assert_eq!(closed(&mut h), 1);
    h.visual.simulate_keystrokes(&close);
    h.settle();
    assert_eq!(closed(&mut h), 2);
}

#[test]
fn find_over_a_file_counts_steps_and_closes_back_to_the_code() {
    let mut h = viewer(chat("in-project"));
    let mut text = String::new();
    for line in 0..300 {
        text.push_str(if line % 100 == 7 {
            "let needle = 1;\n"
        } else {
            "filler\n"
        });
    }
    std::fs::write(h.repo.join("src/find.rs"), text).unwrap();
    h.open("src/find.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    assert!(h.has("FILE_FIND_BAR"));
    h.visual.simulate_input("needle");
    h.wait("the matches", |h| {
        h.read(|view| view.find_state())
            .is_some_and(|(count, _)| count.as_deref() == Some("1 of 3"))
    });
    h.visual.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(
        h.read(|view| view.find_state()),
        Some((Some("2 of 3".into()), Some(1)))
    );
    h.visual.simulate_keystrokes("shift-enter shift-enter");
    h.settle();
    assert_eq!(
        h.read(|view| view.find_state()).unwrap().1,
        Some(2),
        "wraps back"
    );
    h.visual.simulate_keystrokes("escape");
    h.settle();
    assert!(!h.has("FILE_FIND_BAR"));
    let code = h.code();
    let focused = h
        .visual
        .update(|window, cx| code.read(cx).focus_handle().is_focused(window));
    assert!(focused, "Esc returns focus to the file");
}

#[test]
fn an_open_file_reloads_on_change_keeping_its_scroll_and_dims_when_deleted() {
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    let path = h.repo.join("src/live.rs");
    let body = (0..400)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    std::fs::write(&path, &body).unwrap();
    h.open("src/live.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let code = h.code();
    code.update(&mut h.visual, |code, cx| {
        code.scroll_to(gpui::point(px(0.), px(600.)), cx)
    });
    h.redraw();
    let scrolled = code.read_with(&h.visual, |code, _| code.scroll_offset());
    assert_eq!(scrolled.y, px(600.));

    // FSEvents can miss a write in the instant its stream starts, so write
    // again until the watcher reports it.
    let mut touched = Instant::now() - Duration::from_secs(1);
    h.wait("the reload", |h| {
        if touched.elapsed() >= Duration::from_secs(1) {
            std::fs::write(&path, format!("edited\n{body}")).unwrap();
            touched = Instant::now();
        }
        h.line(0) == "edited"
    });
    assert_eq!(
        code.read_with(&h.visual, |code, _| code.scroll_offset()),
        scrolled,
        "the reload keeps the scroll position"
    );

    // The Open in menu was open when the file went.
    h.click("FILE_OPEN_IN_MENU");
    assert!(h.has("FILE_OPEN_IN_POPUP"));
    std::fs::remove_file(&path).unwrap();
    h.wait("the deleted state", |h| h.has("FILE_DELETED"));
    assert!(h.has("FILE_TAB_LETTER src/live.rs D"));
    assert!(h.has("FILE_CODE"), "the last version read stays");
    assert_text(&mut h.visual, "FILE_DELETED_TEXT", theme::text());
    assert!(
        !h.has("FILE_OPEN_IN_POPUP"),
        "the menu closes with the file"
    );

    // Nothing opens the deleted path: not Open in, its menu, nor ⌘-click.
    h.click("FILE_OPEN_IN");
    h.click("FILE_OPEN_IN_MENU");
    assert!(!h.has("FILE_OPEN_IN_POPUP"));
    let bounds = h.visual.debug_bounds("FILE_CODE").unwrap();
    let open = if cfg!(target_os = "macos") {
        Modifiers::command()
    } else {
        Modifiers::control()
    };
    h.visual.simulate_click(bounds.center(), open);
    h.settle();
    assert!(h.read(|view| view.launched()).is_empty());

    // The retained version still reads and copies.
    h.focus_code();
    h.visual.dispatch_action(crate::SelectAll);
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h.visual.read_from_clipboard().and_then(|item| item.text());
    assert!(copied.is_some_and(|text| text.starts_with("edited\nline 0")));

    h.click("FILE_DELETED_CLOSE");
    assert!(h.tabs().is_empty());
}

#[test]
fn binary_and_large_files_show_their_placeholders() {
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("runnerd.sqlite"), b"SQLite\0\x01\x02").unwrap();
    let large = std::fs::File::create(h.repo.join("events.ndjson")).unwrap();
    large
        .set_len(runner_core::protocol::files::MAX_READ_BYTES + 1)
        .unwrap();
    h.open("runnerd.sqlite");
    h.wait("the binary placeholder", |h| h.has("FILE_BINARY"));
    assert!(h.has("FILE_OPEN_DEFAULT"));
    assert_text(&mut h.visual, "FILE_STATE_TITLE", theme::text());
    h.open("events.ndjson");
    h.wait("the large placeholder", |h| h.has("FILE_TOO_LARGE"));
    assert!(h.has("FILE_OPEN_LARGE"));
    assert_text(&mut h.visual, "FILE_STATE_TITLE", theme::text());
    assert!(!h.has("FILE_CODE"));
}

#[test]
fn a_large_file_draws_only_the_visible_lines() {
    let mut h = viewer(chat("in-project"));
    let body = (0..10_000)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    std::fs::write(h.repo.join("src/big.rs"), body).unwrap();
    let counts = crate::render_counts::RenderCounts::default();
    h.visual.update(|_, cx| cx.set_global(counts.clone()));
    h.open("src/big.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    counts.0.borrow_mut().clear();
    h.redraw();
    let shaped = counts
        .0
        .borrow()
        .get("file-code-lines")
        .copied()
        .unwrap_or(0);
    assert!(shaped > 0 && shaped < 100, "shaped {shaped} lines");
    assert_eq!(
        h.code()
            .read_with(&h.visual, |code, _| code.document().line_count()),
        10_000
    );
}

#[test]
fn a_drag_selects_across_lines_that_scroll_out_of_view_and_copies_them() {
    let mut h = viewer(chat("in-project"));
    let body = (0..300)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    std::fs::write(h.repo.join("src/select.rs"), body).unwrap();
    h.open("src/select.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let bounds = h.visual.debug_bounds("FILE_CODE").unwrap();
    let start = gpui::point(bounds.left() + px(60.), bounds.top() + px(12.));
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    let below = gpui::point(bounds.left() + px(200.), bounds.bottom() + px(400.));
    for _ in 0..6 {
        h.visual
            .simulate_mouse_move(below, Some(gpui::MouseButton::Left), Modifiers::default());
        h.settle();
    }
    h.visual
        .simulate_mouse_up(below, gpui::MouseButton::Left, Modifiers::default());
    h.settle();
    let code = h.code();
    assert!(code.read_with(&h.visual, |code, _| code.scroll_offset().y) > px(0.));
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h
        .visual
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("copied text");
    let first = copied.lines().next().unwrap();
    assert!(!first.is_empty() && "line 0".ends_with(first), "{copied:?}");
    let lines = copied.lines().count();
    assert!(
        lines > 60,
        "the selection reaches past the first screen: {lines}"
    );
}

#[test]
fn open_in_lists_the_default_app_and_the_reveal_row() {
    let mut h = viewer(chat("in-project"));
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert!(h.has("FILE_OPEN_IN"));
    h.click("FILE_OPEN_IN_MENU");
    assert!(h.has("FILE_OPEN_IN_POPUP"));
    assert!(h.has("FILE_OPEN_IN_ITEM file-open-in-default 0"));
    assert!(h.has("FILE_OPEN_IN_ITEM file-open-in-reveal 0"));
}

#[test]
fn the_tree_toggle_hides_the_tree_beside_an_open_file() {
    let mut h = viewer(chat("in-project"));
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert!(h.has("FILES_TREE_COLUMN"));
    assert_eq!(h.read(|view| view.widening()), Some(true));
    h.click("FILE_TREE_TOGGLE");
    assert!(!h.has("FILES_TREE_COLUMN"));
    assert_eq!(h.read(|view| view.widening()), Some(false));
    // Turned back on, the tree shows again.
    h.click("FILE_TREE_TOGGLE");
    assert!(h.has("FILES_TREE_COLUMN"));
    assert_eq!(h.read(|view| view.widening()), Some(true));
}

#[test]
fn an_open_file_widens_the_panel_into_the_room_the_mission_leaves() {
    use crate::surfaces::side_panel::{PanelPresentation, PanelSelection, PanelViewId};
    let mut h = viewer(mission("on-worktree"));
    let subject = PanelSubject::Mission("on-worktree".into());
    let mut selection = PanelSelection::default();
    let settings = crate::app_settings::AppSettings::default();
    let panel_at = |h: &mut Harness, selection: PanelSelection, surface: f32| {
        h.host
            .read_with(&h.visual, |host, cx| {
                host.panel.surface.set(surface);
                host.panel.panel_layout(
                    PanelSurface::Mission,
                    &settings,
                    &selection,
                    Some(&subject),
                    300.,
                    1,
                    false,
                    cx,
                )
            })
            .unwrap()
    };
    let initial = panel_at(&mut h, selection, 1200.);
    assert_eq!(initial.width, 300.);
    assert!(initial.widened.is_none());

    // Selecting Files without opening a file stays compact at 300 px.
    selection.select(PanelViewId::Files);
    let tree_only = panel_at(&mut h, selection, 1200.);
    assert_eq!(tree_only.width, 300.);
    assert!(tree_only.widened.is_none());

    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    // 5 + 420 + 460 + 240: the tree fits beside the file.
    let fit = panel_at(&mut h, selection, 1125.);
    assert_eq!(fit.width, 700.);
    assert_eq!(fit.presentation, PanelPresentation::Docked);
    assert!(fit.widened.unwrap().tree);
    // Narrower: the file gives way to the mission first, and the tree stays.
    let tighter = panel_at(&mut h, selection, 1124.);
    assert_eq!(tighter.width, 699.);
    assert_eq!(tighter.presentation, PanelPresentation::Docked);
    assert!(tighter.widened.unwrap().tree);
    assert_eq!(panel_at(&mut h, selection, 1000.).width, 575.);
    // Narrower than 420 px main room: promotes to overlay sheet instead of squeezing mission.
    let sheet = panel_at(&mut h, selection, 800.);
    assert_eq!(sheet.presentation, PanelPresentation::Sheet);
    assert!(sheet.widened.unwrap().tree);

    // Switching to Sessions keeps the unified widened layout (0 px jump) and open tabs (#1421).
    selection.select(PanelViewId::Sessions);
    let on_sessions = panel_at(&mut h, selection, 1200.);
    assert_eq!(on_sessions.width, 700.);
    assert!(on_sessions.widened.unwrap().tree);
    assert!(h.read(|view| view.has_tabs()));

    // Returning to Files keeps the exact same 700 px widened layout.
    selection.select(PanelViewId::Files);
    assert_eq!(panel_at(&mut h, selection, 1200.).width, 700.);

    // Hiding the tree while a file is open narrows to the unified viewer width (460 px).
    h.click("FILE_TREE_TOGGLE");
    let no_tree = panel_at(&mut h, selection, 1200.);
    assert_eq!(no_tree.width, 460.);
    assert!(!no_tree.widened.unwrap().tree);
}

#[test]
fn a_saved_tree_width_widens_the_panel_and_narrows_the_file_sooner() {
    use crate::surfaces::side_panel::{PanelPresentation, PanelSelection, PanelViewId};
    let mut h = viewer(mission("on-worktree"));
    let subject = PanelSubject::Mission("on-worktree".into());
    let settings = crate::app_settings::AppSettings {
        file_tree_width: 320.,
        ..Default::default()
    };
    let selection = PanelSelection::new(PanelViewId::Files);
    let layout = |h: &mut Harness, surface: f32| {
        h.host
            .read_with(&h.visual, |host, cx| {
                host.panel.surface.set(surface);
                host.panel.panel_layout(
                    PanelSurface::Mission,
                    &settings,
                    &selection,
                    Some(&subject),
                    300.,
                    1,
                    false,
                    cx,
                )
            })
            .unwrap()
    };
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    // 5 + 420 + 440 + 320: the wider tree fits beside the file.
    let fit = layout(&mut h, 1185.);
    assert_eq!(fit.width, 760.);
    assert_eq!(fit.presentation, PanelPresentation::Docked);
    assert!(fit.widened.unwrap().tree);
    // Narrower: the file gives way to the mission, and the tree stays.
    let tighter = layout(&mut h, 1184.);
    assert_eq!(tighter.width, 759.);
    assert_eq!(tighter.presentation, PanelPresentation::Docked);
    assert!(tighter.widened.unwrap().tree);
    assert_eq!(layout(&mut h, 1080.).width, 655.);
    assert_eq!(layout(&mut h, 900.).presentation, PanelPresentation::Sheet);
}

#[test]
fn dragging_the_tree_divider_sizes_the_tree_against_the_file_and_saves_both() {
    let mut h = viewer(chat("in-project"));
    h.visual.simulate_resize(size(px(800.), px(900.)));
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let settings = |h: &mut Harness| {
        h.store.read_with(&h.visual, |store, _| {
            (
                store.settings.file_tree_width,
                store.settings.file_viewer_width,
            )
        })
    };
    assert_eq!(settings(&mut h), (240., 460.));
    let gutter = h.visual.debug_bounds("FILE_TREE_GUTTER").unwrap();
    let column = h.visual.debug_bounds("FILES_TREE_COLUMN").unwrap();
    assert_eq!(gutter.center().x, column.left());
    let start = gutter.center();
    let to = |h: &mut Harness, dx: f32| {
        for _ in 0..3 {
            h.visual.simulate_mouse_move(
                start + gpui::point(px(dx), px(0.)),
                Some(gpui::MouseButton::Left),
                Modifiers::default(),
            );
            h.settle();
        }
    };
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    // Toward the file: the tree widens by what the file gives up.
    to(&mut h, -60.);
    assert_eq!(settings(&mut h), (300., 400.));
    let column = h.visual.debug_bounds("FILES_TREE_COLUMN").unwrap();
    assert_eq!(column.size.width, px(300.));
    // The file stops at the panel's standard width (total 700 - 288 = 412).
    to(&mut h, -400.);
    assert_eq!(settings(&mut h), (412., 288.));
    // Toward the edge: the tree stops at its minimum.
    to(&mut h, 200.);
    assert_eq!(settings(&mut h), (160., 540.));
    to(&mut h, -60.);
    h.visual.simulate_mouse_up(
        start + gpui::point(px(-60.), px(0.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    h.settle();
    let saved =
        crate::app_settings::AppSettings::load(&h.temp.path().join("settings.json")).unwrap();
    assert_eq!(
        (saved.file_tree_width, saved.file_viewer_width),
        (300., 400.)
    );
}

#[test]
fn dragging_the_tree_divider_beside_the_widest_file_keeps_the_panel_width() {
    let mut h = viewer(chat("in-project"));
    h.visual.simulate_resize(size(px(800.), px(900.)));
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_viewer_width = 1100.;
                settings.file_tree_width = 300.;
                true
            },
            false,
            cx,
        );
    });
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let start = h.visual.debug_bounds("FILE_TREE_GUTTER").unwrap().center();
    let end = start + gpui::point(px(250.), px(0.));
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    for _ in 0..3 {
        h.visual
            .simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::default());
        h.settle();
    }
    h.visual
        .simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::default());
    h.settle();
    // The file reaches its maximum, so the tree keeps what the panel holds.
    let saved =
        crate::app_settings::AppSettings::load(&h.temp.path().join("settings.json")).unwrap();
    assert_eq!(
        (saved.file_viewer_width, saved.file_tree_width),
        (1200., 200.)
    );
}

#[test]
fn a_reload_drops_find_results_for_the_old_text_before_they_draw_or_step() {
    let mut h = viewer(chat("in-project"));
    let ascii = format!("{}needle and more\n", "x".repeat(601));
    std::fs::write(h.repo.join("src/long.rs"), &ascii).unwrap();
    h.open("src/long.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("f"));
    h.visual.simulate_input("needle");
    h.wait("the match", |h| {
        h.read(|view| view.find_state())
            .is_some_and(|(count, _)| count.as_deref() == Some("1 of 1"))
    });
    let code = h.code();
    h.redraw();
    assert!(
        code.read_with(&h.visual, |code, _| code.scroll_offset().x) > px(0.),
        "scrolled to the match at byte 601"
    );
    // The file comes back as wide text whose byte 601 is inside a
    // character, and find steps before its new search answers.
    let view = h.view();
    let read = h.read(|view| view.read_seq("src/long.rs")).unwrap();
    view.update(&mut h.visual, |view, cx| {
        view.hold_search(true, cx);
        view.reply_text("src/long.rs", read, &format!("{}\n", "汉".repeat(700)), cx);
        view.step(true, cx);
    });
    h.redraw();
    assert_eq!(
        code.read_with(&h.visual, |code, _| code.find_highlights()),
        (0, None)
    );
    assert_eq!(h.read(|view| view.find_state()), Some((None, None)));
    view.update(&mut h.visual, |view, cx| view.hold_search(false, cx));
    h.settle();
    assert_eq!(
        h.read(|view| view.find_state()).unwrap().0.as_deref(),
        Some("No results")
    );
}

#[test]
fn opening_from_a_focused_tree_that_then_hides_keeps_the_viewer_keys() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("data.bin"), b"\0\x01").unwrap();
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.tree_fits = false;
            cx.notify();
        })
        .unwrap();
    h.settle();
    // The tree has focus, opens the file and leaves the panel.
    h.click("FILES_ROW a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert!(!h.has("FILES_TREE_COLUMN"));
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    assert!(h.has("FILE_FIND_BAR"), "find reaches the file");
    h.visual.simulate_keystrokes("escape");
    h.settle();
    // A placeholder, with nothing to focus inside it, keeps the keys too.
    h.double_click("FILE_TAB a.txt");
    h.open("data.bin");
    h.wait("the placeholder", |h| h.has("FILE_BINARY"));
    h.visual.simulate_keystrokes("ctrl-tab");
    h.settle();
    assert_eq!(h.read(|view| view.active_tab()), Some("a.txt".into()));
    h.visual.simulate_keystrokes("ctrl-tab");
    h.settle();
    assert_eq!(h.read(|view| view.active_tab()), Some("data.bin".into()));
    let close = crate::keymap::platform_default("cmd-w");
    h.visual.simulate_keystrokes(&close);
    h.settle();
    assert_eq!(h.tabs(), ["a.txt"]);
    h.visual.simulate_keystrokes(&close);
    h.settle();
    assert!(h.tabs().is_empty());
    let closed = h
        .host
        .read_with(&h.visual, |host, _| host.closed_panes)
        .unwrap();
    assert_eq!(closed, 0, "the pane stays");
}

#[test]
fn find_after_a_long_tab_prefix_scrolls_to_the_match() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("src/tabs.rs"),
        format!("{}needle\n", "\t".repeat(200)),
    )
    .unwrap();
    h.open("src/tabs.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("f"));
    h.visual.simulate_input("needle");
    h.wait("the match", |h| {
        h.read(|view| view.find_state())
            .is_some_and(|(count, _)| count.as_deref() == Some("1 of 1"))
    });
    h.redraw();
    let code = h.code();
    let (char_width, text_left, bounds) = code.read_with(&h.visual, |code, _| code.geometry());
    let scroll = code.read_with(&h.visual, |code, _| code.scroll_offset()).x;
    let at = char_width * 800.;
    assert!(
        at >= scroll && at + char_width * 6. <= scroll + bounds.size.width - text_left,
        "column 800 in view: scrolled {scroll:?}"
    );
}

#[test]
fn a_long_line_of_wide_and_combining_text_selects_what_is_drawn() {
    let mut h = viewer(chat("in-project"));
    let wide = "汉".repeat(2000);
    let combining = "e\u{301}".repeat(2000);
    std::fs::write(h.repo.join("src/wide.rs"), format!("{wide}\n{combining}\n")).unwrap();
    h.open("src/wide.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let code = h.code();
    code.update(&mut h.visual, |code, cx| {
        code.scroll_to(gpui::point(px(0.), px(0.)), cx)
    });
    h.redraw();
    let (char_width, text_left, bounds) = code.read_with(&h.visual, |code, _| code.geometry());
    // Scrolled to column 1000, character 500 of the wide line.
    code.update(&mut h.visual, |code, cx| {
        code.scroll_to(gpui::point(char_width * 1000., px(0.)), cx)
    });
    h.redraw();
    let x = |column: f32| bounds.left() + text_left + char_width * column;
    let first_row = code.read_with(&h.visual, |code, _| code.row_y(0));
    let second_row = code.read_with(&h.visual, |code, _| code.row_y(1));
    // Columns 10 to 30 in view: characters 505 to 515.
    h.visual.simulate_mouse_down(
        gpui::point(x(10.), first_row),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    h.visual.simulate_mouse_up(
        gpui::point(x(10.), first_row),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    h.visual
        .simulate_click(gpui::point(x(30.), first_row), Modifiers::shift());
    h.settle();
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h
        .visual
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap();
    assert_eq!(copied, "汉".repeat(10));
    // The combining line: one cell per letter, its accent never split off.
    h.visual.simulate_mouse_down(
        gpui::point(x(4.), second_row),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    h.visual.simulate_mouse_up(
        gpui::point(x(4.), second_row),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    h.visual
        .simulate_click(gpui::point(x(7.), second_row), Modifiers::shift());
    h.settle();
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h
        .visual
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap();
    assert_eq!(copied, "e\u{301}".repeat(3));
}

#[test]
fn a_very_long_single_line_shapes_only_what_is_in_view() {
    let mut h = viewer(chat("in-project"));
    let line = "\tlet x = 1;".repeat(400_000);
    std::fs::write(h.repo.join("src/minified.js"), format!("{line}\n")).unwrap();
    h.open("src/minified.js");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.redraw();
    let code = h.code();
    let shaped = code.read_with(&h.visual, |code, _| code.shaped_bytes.get());
    assert!(
        shaped > 0 && shaped < 2048,
        "shaped {shaped} bytes at the start"
    );
    let (char_width, _, _) = code.read_with(&h.visual, |code, _| code.geometry());
    code.update(&mut h.visual, |code, cx| {
        code.scroll_to(gpui::point(char_width * 3_000_000., px(0.)), cx)
    });
    h.redraw();
    let shaped = code.read_with(&h.visual, |code, _| code.shaped_bytes.get());
    assert!(
        shaped > 0 && shaped < 2048,
        "shaped {shaped} bytes far right"
    );
}

#[test]
fn a_reply_for_a_closed_tab_never_passes_for_the_file_reopened() {
    let mut h = viewer(chat("in-project"));
    let view = h.view();
    let first = view.update(&mut h.visual, |view, cx| {
        view.open_file("a.txt".into(), cx);
        view.read_seq("a.txt", cx).unwrap()
    });
    h.visual
        .update(|window, cx| view.update(cx, |view, cx| view.close_tab(0, window, cx)));
    let second = view.update(&mut h.visual, |view, cx| {
        view.open_file("a.txt".into(), cx);
        view.read_seq("a.txt", cx).unwrap()
    });
    assert_ne!(first, second);
    h.settle();
    assert_eq!(h.line(0), "a");
    // The first read's reply arrives late, with what the file held then.
    view.update(&mut h.visual, |view, cx| {
        view.reply_text("a.txt", first, "stale\n", cx)
    });
    h.settle();
    assert_eq!(h.line(0), "a");
}

#[test]
fn a_late_reply_from_a_closed_find_never_passes_for_the_reopened_one() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("src/many.rs"), "aaaa aaaa\n").unwrap();
    h.open("src/many.rs");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    let view = h.view();
    view.update(&mut h.visual, |view, cx| view.hold_search(true, cx));
    h.visual.simulate_keystrokes(&primary("f"));
    h.visual.simulate_input("aaaa");
    h.settle();
    let first = h.read(|view| view.last_search()).unwrap();
    // The bar closes and reopens on the same file with another query.
    h.visual.simulate_keystrokes("escape");
    h.settle();
    h.visual.simulate_keystrokes(&primary("f"));
    h.visual.simulate_input("a a");
    h.settle();
    let second = h.read(|view| view.last_search()).unwrap();
    assert_ne!(first, second);
    view.update(&mut h.visual, |view, cx| view.reply_search(second, 1, cx));
    // The first query's reply arrives after the second's.
    view.update(&mut h.visual, |view, cx| view.reply_search(first, 7, cx));
    h.settle();
    assert_eq!(
        h.read(|view| view.find_state()).unwrap().0.as_deref(),
        Some("1 of 1")
    );
}

#[test]
fn code_that_becomes_a_placeholder_hands_focus_back_to_the_viewer() {
    let mut h = viewer(chat("in-project"));
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.tree_fits = false;
            cx.notify();
        })
        .unwrap();
    h.settle();
    h.open("a.txt");
    h.open("old.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let close = crate::keymap::platform_default("cmd-w");
    let closed = |h: &mut Harness| {
        h.host
            .read_with(&h.visual, |host, _| host.closed_panes)
            .unwrap()
    };
    for with_find in [false, true] {
        h.focus_code();
        if with_find {
            h.visual.simulate_keystrokes(&primary("f"));
            h.settle();
            assert!(h.has("FILE_FIND_BAR"));
        }
        // The focused file is read again and is now binary.
        let active = h.read(|view| view.active_tab()).unwrap();
        let read = h.read(|view| view.read_seq(&active)).unwrap();
        let view = h.view();
        view.update(&mut h.visual, |view, cx| {
            view.reply_binary(&active, read, 9, cx)
        });
        h.settle();
        assert!(h.has("FILE_BINARY"));
        h.visual.simulate_keystrokes("ctrl-tab");
        h.settle();
        assert_ne!(
            h.read(|view| view.active_tab()),
            Some(active.clone()),
            "⌃Tab still acts"
        );
        h.visual.simulate_keystrokes("ctrl-tab");
        h.settle();
        h.visual.simulate_keystrokes(&close);
        h.settle();
        assert!(!h.tabs().contains(&active), "⌘W closed the tab");
        assert_eq!(closed(&mut h), 0, "the pane stays");
        if !with_find {
            h.open("old.txt");
            h.wait("the file", |h| h.has("FILE_CODE"));
        }
    }
}

// ── Highlighting and Markdown (m5) ─────────────────────────────────────

impl Harness {
    fn highlighted(&mut self) -> bool {
        let code = self.code();
        code.read_with(&self.visual, |code, _| code.highlights().is_some())
    }

    /// The runs drawn for `line` in the last frame: text and colour.
    fn painted(&mut self, line: usize) -> Vec<(String, gpui::Hsla)> {
        let code = self.code();
        code.read_with(&self.visual, |code, _| {
            code.painted
                .borrow()
                .get(&line)
                .cloned()
                .unwrap_or_default()
        })
    }

    fn set_themes(&mut self, dark: crate::theme::DarkTheme, light: crate::theme::LightTheme) {
        self.store.update(&mut self.visual, |store, cx| {
            store.update_settings(
                |settings| {
                    settings.dark_app_theme = dark;
                    settings.light_app_theme = light;
                    true
                },
                false,
                cx,
            );
        });
        self.redraw();
    }
}

fn color(hex: u32) -> gpui::Hsla {
    gpui::rgb(hex).into()
}

#[test]
fn code_is_highlighted_in_the_terminal_palette_of_each_theme() {
    use crate::theme::{DarkTheme, LightTheme};
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("src/client.rs"),
        "pub struct Client {\n    reader: u32,\n}\n",
    )
    .unwrap();
    h.open("src/client.rs");
    h.wait("the highlights", |h| h.has("FILE_CODE") && h.highlighted());
    for (variant, dark, light, keyword, ty) in [
        (
            ThemeVariant::Carbon,
            DarkTheme::Runner,
            LightTheme::RunnerLight,
            0xc792ea,
            0xffcb6b,
        ),
        (
            ThemeVariant::RunnerLight,
            DarkTheme::Runner,
            LightTheme::RunnerLight,
            0x286983,
            0x56949f,
        ),
        (
            ThemeVariant::CatppuccinMocha,
            DarkTheme::CatppuccinMocha,
            LightTheme::RunnerLight,
            0xcba6f7,
            0xf9e2af,
        ),
    ] {
        theme::set_active_variant(variant);
        h.set_themes(dark, light);
        let line = h.painted(0);
        assert!(
            line.contains(&("pub".into(), color(keyword))),
            "{variant:?} {line:?}"
        );
        assert!(
            line.contains(&("struct".into(), color(keyword))),
            "{line:?}"
        );
        assert!(line.contains(&("Client".into(), color(ty))), "{line:?}");
        assert!(
            line.contains(&(" ".into(), theme::text())),
            "plain text keeps the text colour: {line:?}"
        );
        let field = h.painted(1);
        assert!(
            field.contains(&("u32".into(), color(ty))),
            "type.builtin falls back to type: {field:?}"
        );
    }
}

#[test]
fn a_file_in_no_bundled_language_stays_plain() {
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("notes.txt"), "fn not code\n").unwrap();
    h.open("notes.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert!(!h.highlighted());
    assert_eq!(h.painted(0), [("fn not code".to_owned(), theme::text())]);
}

#[test]
fn a_ten_megabyte_file_is_highlighted_off_the_ui_thread_and_styles_only_visible_lines() {
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    let line = "let value: u32 = compute(1, \"text\"); // a note\n";
    let limit = runner_core::protocol::files::MAX_READ_BYTES as usize;
    let body = line.repeat(limit / line.len());
    assert!(body.len() > limit - line.len() && body.len() <= limit);
    std::fs::write(h.repo.join("src/big.rs"), &body).unwrap();
    h.open("src/big.rs");
    h.wait("the highlights", |h| h.has("FILE_CODE") && h.highlighted());
    let code = h.code();
    let spans =
        |h: &mut Harness| code.read_with(&h.visual, |code, _| code.highlights().cloned().unwrap());
    let first = spans(&mut h);
    let lines = code.read_with(&h.visual, |code, _| code.document().line_count());
    assert_eq!(first.line_count(), lines);

    // A reply lands and draws with no highlighting in its path: until the
    // background executor brings the new spans, the last ones stay.
    let read = h.read(|view| view.read_seq("src/big.rs")).unwrap();
    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.reply_text("src/big.rs", read, &body, cx)
    });
    assert!(
        Arc::ptr_eq(&spans(&mut h), &first),
        "a new text is never highlighted on the UI thread"
    );
    h.wait("the new highlights", |h| !Arc::ptr_eq(&spans(h), &first));

    let counts = crate::render_counts::RenderCounts::default();
    h.visual.update(|_, cx| cx.set_global(counts.clone()));
    counts.0.borrow_mut().clear();
    h.redraw();
    let styled = counts
        .0
        .borrow()
        .get("file-code-styled-lines")
        .copied()
        .unwrap_or(0);
    assert!(
        styled > 0 && styled < 100,
        "styled {styled} of {lines} lines"
    );
    assert!(h.painted(0).contains(&("let".into(), color(0xc792ea))));
}

#[test]
fn a_reload_highlights_the_new_text() {
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("src/edit.rs"), "fn one() {}\n").unwrap();
    h.open("src/edit.rs");
    h.wait("the highlights", |h| h.has("FILE_CODE") && h.highlighted());
    // FSEvents can miss a write in the instant its stream starts, so write
    // again until the watcher reports it.
    let path = h.repo.join("src/edit.rs");
    let mut touched = Instant::now() - Duration::from_secs(1);
    h.wait("the reload's highlights", |h| {
        if touched.elapsed() >= Duration::from_secs(1) {
            std::fs::write(&path, "// now a comment\nfn two() {}\n").unwrap();
            touched = Instant::now();
        }
        h.line(0) == "// now a comment"
            && h.painted(0) == [("// now a comment".to_owned(), color(0x6b6e7a))]
    });
    assert!(h.painted(1).contains(&("two".into(), color(0x82aaff))));
}

#[test]
fn find_matches_over_highlighted_code() {
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("src/find_hl.rs"),
        "struct Client;\nimpl Client {}\nfn make() -> Client { Client }\n",
    )
    .unwrap();
    h.open("src/find_hl.rs");
    h.wait("the highlights", |h| h.has("FILE_CODE") && h.highlighted());
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    h.visual.simulate_input("Client");
    h.wait("the matches", |h| {
        h.read(|view| view.find_state())
            .is_some_and(|(count, _)| count.as_deref() == Some("1 of 4"))
    });
    let code = h.code();
    assert_eq!(
        code.read_with(&h.visual, |code, _| code.find_highlights()),
        (4, Some(0))
    );
    assert!(
        h.painted(0).contains(&("Client".into(), color(0xffcb6b))),
        "still highlighted"
    );
}

const README: &str = "# Runner\n\
\n\
A local *cockpit* with `runner mission start` and [the guide](docs/guide.md).\n\
\n\
![Screenshot](assets/shot.png)\n\
\n\
| Role | Slots |\n\
| :--- | ---: |\n\
| coder | 1 |\n\
\n\
- [x] highlighting\n\
- [ ] settings\n\
\n\
```rust\n\
fn main() {}\n\
```\n\
\n\
<p align=\"center\">centred</p>\n\
\n\
See [Zed](https://zed.dev) and [outside](../../outside.md).\n";

/// A valid 1×1 RGBA PNG: it has NULs, so runnerd sees a binary file.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\rIDATx\x9cc\xf8\xcf\xc0\xf0\x1f\x00\x05\x00\x01\xff\x89\x99\x3d\x1d\x00\x00\x00\x00IEND\xaeB`\x82";

#[test]
fn markdown_opens_rendered_in_both_themes_with_its_blocks_and_local_images() {
    let _theme = ThemeGuard::new();
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("assets")).unwrap();
    std::fs::write(h.repo.join("assets/shot.png"), PNG).unwrap();
    std::fs::write(h.repo.join("README.md"), README).unwrap();
    h.open("README.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    assert!(!h.has("FILE_CODE"), "Markdown opens rendered");
    for selector in [
        "FILE_MD_HEADING",
        "FILE_MD_TABLE",
        "FILE_MD_TASK_DONE",
        "FILE_MD_TASK",
        "FILE_MD_CODE",
        "FILE_MD_HTML",
        "FILE_MD_IMAGE",
        "FILE_MARKDOWN_SOURCE",
    ] {
        assert!(h.has(selector), "{selector}");
    }
    assert!(
        !h.has("FILE_MD_IMAGE_ALT"),
        "the PNG came through files_read"
    );
    for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
        theme::set_active_variant(variant);
        h.redraw();
        assert_text(&mut h.visual, "FILE_MD_HEADING", theme::text());
        assert_text(&mut h.visual, "FILE_MD_PARAGRAPH", theme::muted());
    }
    let page = h.read(|view| view.rendered_view()).unwrap();
    let rows = page.read_with(&h.visual, |page, _| page.page().rows.len());
    assert_eq!(
        rows, 11,
        "heading, paragraph, image, 2 table rows, 2 items, code header, a code line, HTML, the links"
    );
}

#[test]
fn the_source_toggle_switches_both_ways_and_find_opens_the_source() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("README.md"), README).unwrap();
    h.open("README.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    h.click("FILE_MD_SOURCE");
    assert!(h.has("FILE_CODE") && !h.has("FILE_MARKDOWN"));
    assert_eq!(h.line(0), "# Runner");
    h.wait("the source's highlights", |h| h.highlighted());
    assert!(h.painted(0).iter().any(|(text, _)| text == "Runner"));
    h.click("FILE_MD_RENDERED");
    assert!(h.has("FILE_MARKDOWN") && !h.has("FILE_CODE"));

    // ⌘F over the page searches its source.
    let page = h.read(|view| view.rendered_view()).unwrap();
    let focus = page.read_with(&h.visual, |page, _| page.focus_handle().clone());
    h.visual.update(|window, cx| focus.focus(window, cx));
    h.settle();
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    assert!(h.has("FILE_FIND_BAR") && h.has("FILE_CODE"));
    h.visual.simulate_input("guide");
    h.wait("the matches", |h| {
        h.read(|view| view.find_state())
            .is_some_and(|(count, _)| count.as_deref() == Some("1 of 2"))
    });
    // Back to the page, find closes with the source.
    h.click("FILE_MD_RENDERED");
    assert!(!h.has("FILE_FIND_BAR"));
    assert_eq!(h.read(|view| view.find_state()), None);
}

#[test]
fn links_open_the_browser_or_a_project_file_in_a_new_tab_and_never_leave_the_root() {
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("docs")).unwrap();
    std::fs::write(h.repo.join("docs/guide.md"), "# Guide\n").unwrap();
    std::fs::write(h.repo.join("README.md"), README).unwrap();
    h.open("README.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.follow_link("https://zed.dev", cx)
    });
    assert_eq!(h.read(|view| view.opened_urls()), ["https://zed.dev"]);
    view.update(&mut h.visual, |view, cx| {
        view.follow_link("../../outside.md", cx)
    });
    view.update(&mut h.visual, |view, cx| view.follow_link("#install", cx));
    h.settle();
    assert_eq!(h.tabs(), ["README.md"], "nothing outside the root");
    view.update(&mut h.visual, |view, cx| {
        view.follow_link("docs/guide.md", cx)
    });
    h.wait("the linked file", |h| {
        h.has("FILE_MARKDOWN") && h.read(|view| view.active_tab()) == Some("docs/guide.md".into())
    });
    assert_eq!(
        h.tabs(),
        ["README.md", "docs/guide.md"],
        "a tab of its own beside the page"
    );
    let page = h.read(|view| view.rendered_view()).unwrap();
    assert_eq!(
        page.read_with(&h.visual, |page, _| page.path().to_owned()),
        "docs/guide.md"
    );
}

#[test]
fn a_rendered_page_reloads_on_change_keeping_its_place() {
    let mut h = viewer(chat("in-project"));
    let path = h.repo.join("NOTES.md");
    let body = (0..200)
        .map(|block| format!("Paragraph {block}.\n\n"))
        .collect::<String>();
    std::fs::write(&path, &body).unwrap();
    h.open("NOTES.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    let page = h.read(|view| view.rendered_view()).unwrap();
    page.update(&mut h.visual, |page, _| page.scroll_to_row(120));
    h.redraw();
    let mut touched = Instant::now() - Duration::from_secs(1);
    h.wait("the reload", |h| {
        if touched.elapsed() >= Duration::from_secs(1) {
            std::fs::write(&path, format!("# Edited\n\n{body}")).unwrap();
            touched = Instant::now();
        }
        page.read_with(&h.visual, |page, _| page.page().rows.len()) == 201
    });
    assert_eq!(
        page.read_with(&h.visual, |page, _| page.scroll_top().item_ix),
        120,
        "the reload keeps the block in view"
    );
}

#[test]
fn a_long_code_block_list_and_table_draw_only_their_rows_in_view() {
    let mut h = viewer(chat("in-project"));
    let mut text = String::from("```rust\n");
    for line in 0..20_000 {
        text.push_str(&format!("let v{line} = {line};\n"));
    }
    text.push_str("```\n\n");
    for item in 0..5_000 {
        text.push_str(&format!("- item {item}\n"));
    }
    text.push_str("\n| a | b |\n| - | - |\n");
    for row in 0..5_000 {
        text.push_str(&format!("| {row} | x |\n"));
    }
    std::fs::write(h.repo.join("BIG.md"), &text).unwrap();
    h.open("BIG.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    let page = h.read(|view| view.rendered_view()).unwrap();
    let rows = page.read_with(&h.visual, |page, _| page.page().rows.len());
    assert_eq!(rows, 20_001 + 5_000 + 5_001);
    let counts = crate::render_counts::RenderCounts::default();
    h.visual.update(|_, cx| cx.set_global(counts.clone()));
    for row in [0, 10_000, 22_000, 28_000] {
        page.update(&mut h.visual, |page, _| page.scroll_to_row(row));
        counts.0.borrow_mut().clear();
        h.redraw();
        let drawn = counts
            .0
            .borrow()
            .get("file-markdown-rows")
            .copied()
            .unwrap_or(0);
        assert!(drawn > 0 && drawn < 100, "drew {drawn} rows at {row}");
    }
}

#[test]
fn linked_and_table_images_load_and_a_linked_image_opens_its_link() {
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("assets")).unwrap();
    std::fs::create_dir_all(h.repo.join("docs")).unwrap();
    std::fs::write(h.repo.join("assets/shot.png"), PNG).unwrap();
    std::fs::write(h.repo.join("docs/guide.md"), "# Guide\n").unwrap();
    std::fs::write(
        h.repo.join("TABLE.md"),
        "| Logo |\n| --- |\n| ![Shot](assets/shot.png) |\n",
    )
    .unwrap();
    std::fs::write(
        h.repo.join("assets/logo.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40"/></svg>"#,
    )
    .unwrap();
    std::fs::write(
        h.repo.join("PICS.md"),
        "[![Logo](assets/logo.svg)](docs/guide.md)\n",
    )
    .unwrap();
    h.open("TABLE.md");
    h.wait("the table's image", |h| {
        h.has("FILE_MD_TABLE") && h.has("FILE_MD_IMAGE")
    });
    assert!(!h.has("FILE_MD_IMAGE_ALT"));
    h.open("PICS.md");
    h.wait("the linked image", |h| {
        h.read(|view| view.active_tab()) == Some("PICS.md".into()) && h.has("FILE_MD_IMAGE")
    });
    let page = h.read(|view| view.rendered_view()).unwrap();
    let images = page.read_with(&h.visual, |page, _| page.page().local_images());
    assert_eq!(images, ["assets/logo.svg"]);
    h.click("FILE_MD_IMAGE");
    h.wait("the linked file", |h| {
        h.read(|view| view.active_tab()) == Some("docs/guide.md".into())
    });
    assert_eq!(h.tabs().len(), 3);
}

#[test]
fn a_deleted_rendered_page_keeps_closing_as_its_only_action() {
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("assets")).unwrap();
    std::fs::create_dir_all(h.repo.join("docs")).unwrap();
    std::fs::write(
        h.repo.join("assets/logo.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40"/></svg>"#,
    )
    .unwrap();
    std::fs::write(h.repo.join("docs/guide.md"), "# Guide\n").unwrap();
    let path = h.repo.join("GONE.md");
    std::fs::write(
        &path,
        "[![Logo](assets/logo.svg)](docs/guide.md)\n\nSee [Zed](https://zed.dev).\n",
    )
    .unwrap();
    h.open("GONE.md");
    h.wait("the page", |h| h.has("FILE_MD_IMAGE"));
    // FSEvents can miss a change in the instant its stream starts: write
    // until the watcher reports one, then delete.
    let page = h.read(|view| view.rendered_view()).unwrap();
    let mut touched = Instant::now() - Duration::from_secs(1);
    h.wait("the watcher", |h| {
        if touched.elapsed() >= Duration::from_secs(1) {
            std::fs::write(
                &path,
                "[![Logo](assets/logo.svg)](docs/guide.md)\n\nSee [Zed](https://zed.dev).\n\nMore.\n",
            )
            .unwrap();
            touched = Instant::now();
        }
        page.read_with(&h.visual, |page, _| page.page().rows.len()) == 3
    });
    std::fs::remove_file(&path).unwrap();
    h.wait("the deleted state", |h| h.has("FILE_DELETED"));
    assert!(h.has("FILE_MARKDOWN"), "the page stays, dimmed");
    h.click("FILE_MD_IMAGE");
    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.follow_link("https://zed.dev", cx)
    });
    h.settle();
    assert_eq!(h.tabs(), ["GONE.md"], "no link opens");
    assert!(h.read(|view| view.opened_urls()).is_empty());
    h.click("FILE_MD_SOURCE");
    assert!(
        h.has("FILE_MARKDOWN") && !h.has("FILE_CODE"),
        "the toggle does nothing"
    );
    h.click("FILE_DELETED_CLOSE");
    assert!(h.tabs().is_empty() && !h.has("FILE_MARKDOWN"));
}

#[test]
fn a_drag_selects_rendered_text_across_rows_and_copies_it() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("SELECT.md"),
        "First paragraph here.\n\n```rust\nfn main() {}\nlet x = 1;\n```\n",
    )
    .unwrap();
    h.open("SELECT.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    let first = h.visual.debug_bounds("FILE_MD_TEXT 0").unwrap();
    let header = h.visual.debug_bounds("FILE_MD_CODE_HEADER 1").unwrap();
    let middle = h.visual.debug_bounds("FILE_MD_TEXT 2").unwrap();
    let last = h.visual.debug_bounds("FILE_MD_TEXT 3").unwrap();
    let start = gpui::point(first.left() + px(1.), first.center().y);
    let end = gpui::point(last.right() - px(2.), last.center().y);
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    for point in [
        first.center(),
        header.center(),
        middle.center(),
        last.center(),
        end,
    ] {
        h.visual
            .simulate_mouse_move(point, Some(gpui::MouseButton::Left), Modifiers::default());
        h.settle();
    }
    h.visual
        .simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::default());
    h.settle();
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h
        .visual
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("copied text");
    assert_eq!(copied, "First paragraph here.\nfn main() {}\nlet x = 1;");

    let page = h.read(|view| view.rendered_view()).unwrap();
    page.update(&mut h.visual, |page, cx| {
        use crate::ui::markdown::Position;
        page.select(
            Position { row: 2, offset: 3 },
            Position { row: 2, offset: 7 },
            cx,
        )
    });
    assert_eq!(
        page.read_with(&h.visual, |page, _| page.selected_text()),
        Some("main".into())
    );
}

#[test]
fn rendered_code_block_header_scales_with_viewer_font_size() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("SCALE.md"), "```rust\nfn main() {}\n```\n").unwrap();
    h.open("SCALE.md");
    h.wait("code header", |h| h.has("FILE_MD_CODE_HEADER 0"));
    let default_height = h
        .visual
        .debug_bounds("FILE_MD_CODE_HEADER 0")
        .unwrap()
        .size
        .height;
    assert_eq!(default_height, px(28.));

    h.set(|settings| settings.files_font_size = Some(20));
    h.redraw();
    let scaled_height = h
        .visual
        .debug_bounds("FILE_MD_CODE_HEADER 0")
        .unwrap()
        .size
        .height;
    assert!(
        scaled_height > default_height,
        "header bar should scale with viewer font size: {scaled_height:?} vs {default_height:?}"
    );
}

#[test]
fn a_single_long_code_line_shapes_only_the_rows_in_view() {
    let mut h = viewer(chat("in-project"));
    let line = "let x = 1; ".repeat(50_000);
    std::fs::write(h.repo.join("LINE.md"), format!("```\n{line}\n```\n")).unwrap();
    h.open("LINE.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    let page = h.read(|view| view.rendered_view()).unwrap();
    let rows = page.read_with(&h.visual, |page, _| page.page().rows.len());
    assert!(rows > 1_000, "{rows} rows");
    for row in [0, rows / 2, rows - 1] {
        page.update(&mut h.visual, |page, _| page.scroll_to_row(row));
        crate::ui::markdown::DRAWN_CODE_BYTES.set(0);
        h.redraw();
        let drawn = crate::ui::markdown::DRAWN_CODE_BYTES.get();
        assert!(
            drawn > 0 && drawn < 100 * 520,
            "shaped {drawn} bytes at {row}"
        );
    }
}

#[test]
fn list_markers_line_up_with_their_text_after_other_blocks() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("LIST.md"),
        "A paragraph first.\n\n- one\n- two\n\nAnother.\n\n- [x] done\n- [ ] todo\n\n1. first\n",
    )
    .unwrap();
    h.open("LIST.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    for row in [1, 2, 4, 5, 6] {
        let marker = h
            .visual
            .debug_bounds(format!("FILE_MD_MARKER {row}").leak())
            .unwrap_or_else(|| panic!("marker {row}"));
        let text = h
            .visual
            .debug_bounds(format!("FILE_MD_TEXT {row}").leak())
            .unwrap_or_else(|| panic!("text {row}"));
        assert_eq!(marker.top(), text.top(), "row {row}");
    }
}

#[test]
fn each_linked_image_in_a_table_row_opens_its_own_link() {
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("docs")).unwrap();
    for name in ["a", "b"] {
        std::fs::write(h.repo.join(format!("docs/{name}.md")), "# Doc\n").unwrap();
        std::fs::write(
            h.repo.join(format!("docs/{name}.svg")),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40"/></svg>"#,
        )
        .unwrap();
    }
    std::fs::write(
        h.repo.join("ROW.md"),
        "| Links |\n| --- |\n| [![A](docs/a.svg)](docs/a.md) [![B](docs/b.svg)](docs/b.md) |\n",
    )
    .unwrap();
    h.open("ROW.md");
    h.wait("the images", |h| h.has("FILE_MD_IMAGE_LINK docs/b.md"));
    h.click("FILE_MD_IMAGE_LINK docs/a.md");
    h.wait("the first link", |h| {
        h.read(|view| view.active_tab()) == Some("docs/a.md".into())
    });
    h.open("ROW.md");
    h.wait("the page again", |h| h.has("FILE_MD_IMAGE_LINK docs/b.md"));
    h.click("FILE_MD_IMAGE_LINK docs/b.md");
    h.wait("the second link", |h| {
        h.read(|view| view.active_tab()) == Some("docs/b.md".into())
    });
}

#[test]
fn a_drag_over_a_link_selects_it_and_a_click_opens_it() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("LINK.md"), "[the Zed site](https://zed.dev)\n").unwrap();
    h.open("LINK.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    let text = h.visual.debug_bounds("FILE_MD_TEXT 0").unwrap();
    let start = gpui::point(text.left() + px(1.), text.center().y);
    let end = gpui::point(text.left() + px(60.), text.center().y);
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    h.visual
        .simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::default());
    h.settle();
    h.visual
        .simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::default());
    h.settle();
    assert!(
        h.read(|view| view.opened_urls()).is_empty(),
        "a drag selects, it does not open"
    );
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h
        .visual
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        !copied.is_empty() && "the Zed site".starts_with(&copied),
        "{copied:?}"
    );

    h.visual.simulate_click(
        gpui::point(text.left() + px(20.), text.center().y),
        Modifiers::default(),
    );
    h.settle();
    assert_eq!(h.read(|view| view.opened_urls()), ["https://zed.dev"]);
}

#[test]
fn a_narrow_table_keeps_each_cell_inside_its_column() {
    let _theme = ThemeGuard::new();
    let mut h = viewer(chat("in-project"));
    h.visual.simulate_resize(size(px(420.), px(700.)));
    std::fs::write(
        h.repo.join("WIDE.md"),
        concat!(
            "| Name | Meaning |\n| --- | :---: |\n",
            "| a long description that cannot fit on one line of a narrow column | `an_unbroken_inline_code_value_far_longer_than_its_whole_column_is_wide` |\n",
            "| [a link whose label also runs far past the width of its column](https://zed.dev) | short |\n",
        ),
    )
    .unwrap();
    h.open("WIDE.md");
    h.wait("the table", |h| h.has("FILE_MD_CELL 2-1"));
    h.settle();

    for (cell, piece) in [
        ("FILE_MD_CELL 1-0", "FILE_MD_CELL_PIECE 1-0-0"),
        ("FILE_MD_CELL 1-1", "FILE_MD_CELL_PIECE 1-1-0"),
        ("FILE_MD_CELL 2-0", "FILE_MD_CELL_PIECE 2-0-0"),
        ("FILE_MD_CELL 2-1", "FILE_MD_CELL_PIECE 2-1-0"),
    ] {
        let cell_bounds = h.visual.debug_bounds(cell).unwrap();
        let piece_bounds = h.visual.debug_bounds(piece).unwrap();
        assert!(
            piece_bounds.left() >= cell_bounds.left()
                && piece_bounds.right() <= cell_bounds.right(),
            "{piece} is {piece_bounds:?}, outside {cell_bounds:?}"
        );
    }
    let header = h.visual.debug_bounds("FILE_MD_CELL 0-0").unwrap();
    let wrapped = h.visual.debug_bounds("FILE_MD_CELL 1-0").unwrap();
    assert!(
        wrapped.size.height > header.size.height,
        "the long row wraps onto more lines than the header: {wrapped:?} against {header:?}"
    );
}

#[test]
fn a_drag_over_a_table_link_or_linked_image_selects_and_a_click_opens() {
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("docs")).unwrap();
    std::fs::write(h.repo.join("docs/a.md"), "# A\n").unwrap();
    std::fs::write(
        h.repo.join("docs/a.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40"/></svg>"#,
    )
    .unwrap();
    std::fs::write(
        h.repo.join("TLINK.md"),
        "| Site | Logo |\n| --- | --- |\n| [the Zed site](https://zed.dev) | [![A](docs/a.svg)](docs/a.md) |\n",
    )
    .unwrap();
    h.open("TLINK.md");
    h.wait("the table", |h| h.has("FILE_MD_IMAGE_LINK docs/a.md"));
    let drag = |h: &mut Harness, from: gpui::Point<gpui::Pixels>, to: gpui::Point<gpui::Pixels>| {
        h.visual
            .simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::default());
        h.visual
            .simulate_mouse_move(to, Some(gpui::MouseButton::Left), Modifiers::default());
        h.settle();
        h.visual
            .simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::default());
        h.settle();
    };
    let copied = |h: &mut Harness| {
        h.visual.simulate_keystrokes(&primary("c"));
        h.settle();
        h.visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    };

    // The text link: a drag selects the row and opens nothing.
    let cell = h.visual.debug_bounds("FILE_MD_CELL 1-0").unwrap();
    let link = gpui::point(cell.left() + px(14.), cell.center().y);
    drag(&mut h, link, link + gpui::point(px(30.), px(0.)));
    assert!(h.read(|view| view.opened_urls()).is_empty());
    assert_eq!(copied(&mut h), "the Zed site\tA");

    // The linked image: the same.
    let image = h
        .visual
        .debug_bounds("FILE_MD_IMAGE_LINK docs/a.md")
        .unwrap();
    drag(
        &mut h,
        image.center(),
        image.center() + gpui::point(px(10.), px(0.)),
    );
    assert_eq!(h.tabs(), ["TLINK.md"], "no file opens");
    assert_eq!(copied(&mut h), "the Zed site\tA");

    // Plain clicks open both.
    h.visual.simulate_click(link, Modifiers::default());
    h.settle();
    assert_eq!(h.read(|view| view.opened_urls()), ["https://zed.dev"]);
    h.click("FILE_MD_IMAGE_LINK docs/a.md");
    h.wait("the linked file", |h| {
        h.read(|view| view.active_tab()) == Some("docs/a.md".into())
    });
}

#[test]
fn a_selection_left_elsewhere_does_not_block_clicking_a_linked_image() {
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("docs")).unwrap();
    std::fs::write(h.repo.join("docs/a.md"), "# A\n").unwrap();
    std::fs::write(
        h.repo.join("docs/a.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40"/></svg>"#,
    )
    .unwrap();
    std::fs::write(
        h.repo.join("SEL.md"),
        "Some text to select first.\n\n[![A](docs/a.svg)](docs/a.md)\n",
    )
    .unwrap();
    h.open("SEL.md");
    h.wait("the image", |h| h.has("FILE_MD_IMAGE_LINK docs/a.md"));
    let text = h.visual.debug_bounds("FILE_MD_TEXT 0").unwrap();
    let (from, to) = (
        gpui::point(text.left() + px(1.), text.center().y),
        gpui::point(text.left() + px(80.), text.center().y),
    );
    h.visual
        .simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::default());
    h.visual
        .simulate_mouse_move(to, Some(gpui::MouseButton::Left), Modifiers::default());
    h.settle();
    h.visual
        .simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::default());
    h.settle();
    let page = h.read(|view| view.rendered_view()).unwrap();
    assert!(page
        .read_with(&h.visual, |page, _| page.selected_text())
        .is_some_and(|text| !text.is_empty()));
    h.click("FILE_MD_IMAGE_LINK docs/a.md");
    h.wait("the linked file", |h| {
        h.read(|view| view.active_tab()) == Some("docs/a.md".into())
    });
}

#[test]
fn an_unchanged_change_event_during_markdown_drag_preserves_selection_and_copy() {
    let mut h = viewer(chat("in-project"));
    std::fs::create_dir_all(h.repo.join("docs")).unwrap();
    std::fs::write(
        h.repo.join("docs/a.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40"/></svg>"#,
    )
    .unwrap();
    std::fs::write(
        h.repo.join("DRAG.md"),
        "First paragraph here.\n\n![A](docs/a.svg)\n\nSecond paragraph here.\n",
    )
    .unwrap();
    h.open("DRAG.md");
    h.wait("the page", |h| h.has("FILE_MD_IMAGE"));
    let root = h.read(|view| view.root().unwrap().path.clone());
    let view = h.view();
    let emit_changed = |h: &mut Harness| {
        view.update(&mut h.visual, |view, cx| {
            view.receive(
                FilesEvent::Changed(runner_core::protocol::files::FilesChanged {
                    root: root.clone(),
                    folders: vec![String::new()],
                    paths: vec!["DRAG.md".into()],
                    root_missing: false,
                    watch_id: 0,
                    flush_seq: None,
                }),
                cx,
            );
        });
        h.settle();
    };

    let first = h.visual.debug_bounds("FILE_MD_TEXT 0").unwrap();
    let start = gpui::point(first.left() + px(1.), first.center().y);
    let end = gpui::point(first.left() + px(96.), first.center().y);
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    h.visual
        .simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::default());
    h.settle();

    // A watcher flush arriving mid-drag for the untouched file must not drop selection.
    emit_changed(&mut h);
    h.visual
        .simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::default());
    h.settle();

    let page = h.read(|view| view.rendered_view()).unwrap();
    let selected = page.read_with(&h.visual, |page, _| page.selected_text());
    let selected_text = selected.expect("selected text after mid-drag unchanged change event");
    assert!(!selected_text.is_empty());

    // A second unchanged reload after mouse-up must still preserve selection for copy.
    emit_changed(&mut h);
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    assert_eq!(
        h.visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(selected_text.as_str())
    );

    // Direct `set_page` keeps selection when page text matches and clears it when text changes.
    let (same_page, images) = page.read_with(&h.visual, |page, _| {
        (page.page().clone(), page.images().clone())
    });
    page.update(&mut h.visual, |page, cx| {
        page.set_page(same_page, images.clone(), cx)
    });
    assert_eq!(
        page.read_with(&h.visual, |page, _| page.selected_text()),
        Some(selected_text)
    );
    let edited = Arc::new(crate::ui::markdown::Page::parse(
        "Different content.\n",
        "DRAG.md",
    ));
    page.update(&mut h.visual, |page, cx| page.set_page(edited, images, cx));
    assert_eq!(
        page.read_with(&h.visual, |page, _| page.selected_text()),
        None
    );
}

#[test]
fn a_link_target_or_formatting_edit_updates_page_while_preserving_selection() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("EDIT.md"),
        "[site](https://old.example)\n\n- [ ] Plain task\n",
    )
    .unwrap();
    h.open("EDIT.md");
    h.wait("initial markdown", |h| {
        h.has("FILE_MD_TEXT 0") && h.has("FILE_MD_TASK")
    });
    let root = h.read(|view| view.root().unwrap().path.clone());
    let view = h.view();
    let emit_changed = |h: &mut Harness| {
        view.update(&mut h.visual, |view, cx| {
            view.receive(
                FilesEvent::Changed(runner_core::protocol::files::FilesChanged {
                    root: root.clone(),
                    folders: vec![String::new()],
                    paths: vec!["EDIT.md".into()],
                    root_missing: false,
                    watch_id: 0,
                    flush_seq: None,
                }),
                cx,
            );
        });
        h.settle();
    };

    let link_bounds = h.visual.debug_bounds("FILE_MD_TEXT 0").unwrap();
    let from = gpui::point(link_bounds.left() + px(1.), link_bounds.center().y);
    let to = gpui::point(link_bounds.left() + px(24.), link_bounds.center().y);
    h.visual
        .simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::default());
    h.visual
        .simulate_mouse_move(to, Some(gpui::MouseButton::Left), Modifiers::default());
    h.settle();
    h.visual
        .simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::default());
    h.settle();
    let page = h.read(|view| view.rendered_view()).unwrap();
    let selected = page
        .read_with(&h.visual, |page, _| page.selected_text())
        .expect("selected text before edits");

    // 1. Same-label link destination edit updates the link target while keeping selection.
    std::fs::write(
        h.repo.join("EDIT.md"),
        "[site](https://new.example)\n\n- [ ] Plain task\n",
    )
    .unwrap();
    emit_changed(&mut h);
    assert_eq!(
        page.read_with(&h.visual, |page, _| page.selected_text()),
        Some(selected.clone())
    );

    // 2. Formatting and task-checkbox edits with matching row text render while keeping selection.
    std::fs::write(
        h.repo.join("EDIT.md"),
        "[site](https://new.example)\n\n- [x] **Plain** task\n",
    )
    .unwrap();
    emit_changed(&mut h);
    h.wait("updated task checkbox", |h| h.has("FILE_MD_TASK_DONE"));
    assert_eq!(
        page.read_with(&h.visual, |page, _| page.selected_text()),
        Some(selected)
    );
    let has_strong = page.read_with(&h.visual, |page, _| {
        matches!(
            &page.page().rows[1].kind,
            crate::ui::markdown::RowKind::Paragraph(inline)
                if inline.styles.iter().any(|(_, style)| style.strong)
        )
    });
    assert!(has_strong, "bold formatting must render on updated row");

    let link_bounds = h.visual.debug_bounds("FILE_MD_TEXT 0").unwrap();
    h.visual.simulate_click(
        gpui::point(link_bounds.left() + px(12.), link_bounds.center().y),
        Modifiers::default(),
    );
    h.settle();
    assert_eq!(h.read(|view| view.opened_urls()), ["https://new.example"]);
}

// ── Settings → Side panel → Files ──────────────────────────────────────

impl Harness {
    fn set(&mut self, update: impl FnOnce(&mut crate::app_settings::AppSettings)) {
        self.store.update(&mut self.visual, |store, cx| {
            store.update_settings(
                |settings| {
                    update(settings);
                    true
                },
                false,
                cx,
            );
        });
        self.settle();
    }
}

#[test]
fn markdown_set_to_open_as_source_opens_the_highlighted_source() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("README.md"), README).unwrap();
    h.set(|settings| settings.markdown_open_as = crate::app_settings::MarkdownOpenAs::Source);
    h.open("README.md");
    h.wait("the source", |h| h.has("FILE_CODE"));
    assert!(!h.has("FILE_MARKDOWN"), "Markdown opens as its source");
    assert_eq!(h.line(0), "# Runner");
    // `Rendered` still switches the tab to the page.
    h.wait("the page beside it", |h| h.has("FILE_MD_RENDERED"));
    h.click("FILE_MD_RENDERED");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    assert!(!h.has("FILE_CODE"));
}

#[test]
fn code_is_highlighted_and_a_reload_highlights_the_new_text() {
    let _theme = ThemeGuard::new();
    theme::set_active_variant(ThemeVariant::Carbon);
    let mut h = viewer(chat("in-project"));
    std::fs::write(
        h.repo.join("src/client.rs"),
        "pub struct Client {\n    reader: u32,\n}\n",
    )
    .unwrap();
    h.open("src/client.rs");
    h.wait("the highlights", |h| h.highlighted());
    h.redraw();
    assert!(
        h.painted(0).contains(&("pub".into(), color(0xc792ea))),
        "{:?}",
        h.painted(0)
    );

    // FSEvents can miss a write in the instant its stream starts, so write
    // again until the watcher reports it.
    let path = h.repo.join("src/client.rs");
    let mut touched = Instant::now() - Duration::from_secs(1);
    h.wait("the reload", |h| {
        if touched.elapsed() >= Duration::from_secs(1) {
            std::fs::write(&path, "// note\nfn go() {}\n").unwrap();
            touched = Instant::now();
        }
        h.line(0) == "// note"
    });
    h.wait("the new highlights", |h| {
        h.redraw();
        h.painted(1).contains(&("fn".into(), color(0xc792ea)))
    });
}

#[test]
fn the_viewer_font_size_follows_the_terminal_until_set() {
    let mut h = viewer(chat("in-project"));
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let line_height = |h: &mut Harness| {
        h.redraw();
        let code = h.code();
        code.read_with(&h.visual, |code, _| code.line_height())
            .map(f32::from)
    };
    let expected = |size: f32| {
        crate::terminal::element::row_height(
            size,
            crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
        )
    };
    assert_eq!(line_height(&mut h), Some(expected(13.)));
    h.set(|settings| settings.terminal_font_size = 16);
    assert_eq!(
        line_height(&mut h),
        Some(expected(16.)),
        "follows the terminal"
    );
    h.set(|settings| settings.files_font_size = Some(19));
    assert_eq!(line_height(&mut h), Some(expected(19.)), "its own size");
    h.set(|settings| settings.terminal_font_size = 11);
    assert_eq!(
        line_height(&mut h),
        Some(expected(19.)),
        "no longer follows"
    );
    h.set(|settings| settings.files_font_size = None);
    assert_eq!(
        line_height(&mut h),
        Some(expected(11.)),
        "an unset size follows the terminal"
    );
}

#[test]
fn the_tree_draws_the_chosen_icon_set() {
    use crate::file_icons::IconSet;
    let mut h = viewer(chat("in-project"));
    assert_eq!(
        h.read(|view| view.look.as_ref().map(|look| look.icons)),
        Some(IconSet::Catppuccin)
    );
    for set in [IconSet::Material, IconSet::Minimal, IconSet::Catppuccin] {
        h.set(|settings| settings.file_icons = set);
        assert_eq!(
            h.read(|view| view.look.as_ref().map(|look| look.icons)),
            Some(set)
        );
        assert!(h.has("FILES_ROW a.txt"));
    }
}

#[test]
fn a_chat_widens_by_the_same_rule_as_a_mission() {
    use crate::surfaces::side_panel::{PanelPresentation, PanelSelection, PanelViewId};
    let mut h = viewer(chat("in-project"));
    let subject = PanelSubject::Session("in-project".into());
    let settings = crate::app_settings::AppSettings::default();
    let selection = PanelSelection::new(PanelViewId::Files);
    let layout = |h: &mut Harness, surface: f32| {
        h.host
            .read_with(&h.visual, |host, cx| {
                host.panel.surface.set(surface);
                host.panel.panel_layout(
                    PanelSurface::Chat,
                    &settings,
                    &selection,
                    Some(&subject),
                    300.,
                    1,
                    false,
                    cx,
                )
            })
            .unwrap()
    };
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert_eq!(layout(&mut h, 1125.).width, 700.);
    // 5 + 420 + 335 + 240: the file narrows, the tree stays.
    let tighter = layout(&mut h, 1000.);
    assert_eq!(tighter.width, 575.);
    assert_eq!(tighter.presentation, PanelPresentation::Docked);
    assert!(
        tighter.widened.unwrap().tree,
        "the tree stays while the file narrows"
    );
    assert_eq!(layout(&mut h, 800.).presentation, PanelPresentation::Sheet);
    h.click("FILE_TREE_TOGGLE");
    let no_tree = layout(&mut h, 1000.);
    assert_eq!(no_tree.width, 460., "the tree's room goes to the file");
    assert!(!no_tree.widened.unwrap().tree);
}

fn link(path: PathBuf, line: Option<u32>) -> crate::file_links::FileLinkTarget {
    crate::file_links::FileLinkTarget {
        path,
        line,
        column: None,
    }
}

fn launched() -> Vec<crate::file_links::FileLinkTarget> {
    crate::file_links::LAUNCHED.with(|launched| {
        launched
            .borrow()
            .iter()
            .map(|(_, target)| target.clone())
            .collect()
    })
}

impl Harness {
    /// ⌘-clicks `target` in a terminal beside `view`; the count rises each
    /// time the link asks the owner to show the panel.
    fn click_link(
        &mut self,
        view: &Entity<FilesView>,
        target: crate::file_links::FileLinkTarget,
    ) -> std::rc::Rc<std::cell::Cell<usize>> {
        let shown = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = shown.clone();
        view.update(&mut self.visual, |view, cx| {
            view.open_terminal_link(
                target,
                std::rc::Rc::new(move |_| count.set(count.get() + 1)),
                cx,
            )
        });
        shown
    }
}

#[test]
fn a_terminal_link_inside_the_root_opens_a_tab_at_its_line() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("lines.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());
    let view = h.view();
    // The temporary folder as the terminal names it: through macOS's
    // `/var` symlink, with a `..` on the way.
    let path = h.temp.path().join("runner/src/../lines.txt");
    let shown = h.click_link(&view, link(path, Some(3)));
    let selected = |h: &mut Harness, text: &str| {
        h.read(|view| view.code_view()).is_some_and(|code| {
            code.read_with(&h.visual, |code, _| code.selected_text()) == Some(text.into())
        })
    };
    h.wait("the cited line", |h| selected(h, "three"));
    assert_eq!(h.read(|view| view.open_tabs()), ["lines.txt"]);
    assert_eq!(shown.get(), 1, "the owner shows the panel");
    assert!(launched().is_empty());
    assert!(h.has("FILES_TREE_COLUMN"));

    // A second link opens a tab of its own, and the first one stays.
    let shown = h.click_link(&view, link(h.repo.join("a.txt"), None));
    h.wait("the next file", |h| {
        h.read(|view| view.active_tab()) == Some("a.txt".into())
    });
    assert_eq!(h.read(|view| view.open_tabs()), ["lines.txt", "a.txt"]);
    assert_eq!(shown.get(), 1);

    // A link to a file already open switches to its tab, at the new line.
    h.click_link(&view, link(h.repo.join("lines.txt"), Some(1)));
    h.wait("the open file at line 1", |h| {
        h.read(|view| view.active_tab()) == Some("lines.txt".into()) && selected(h, "one")
    });
    assert_eq!(h.read(|view| view.open_tabs()), ["lines.txt", "a.txt"]);
}

#[test]
fn a_terminal_link_cited_at_a_line_in_markdown_shows_the_source_there() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("notes.md"), "# Notes\n\nfirst\nsecond\n").unwrap();
    let view = h.view();
    h.click_link(&view, link(h.repo.join("notes.md"), Some(4)));
    h.wait("the source", |h| {
        h.read(|view| view.code_view()).is_some_and(|code| {
            code.read_with(&h.visual, |code, _| code.selected_text()) == Some("second".into())
        })
    });
    assert!(h.read(|view| view.rendered_view()).is_none());
    // Without a line, it opens as the Markdown setting says: rendered.
    std::fs::write(h.repo.join("plain.md"), "# Plain\n").unwrap();
    h.click_link(&view, link(h.repo.join("plain.md"), None));
    h.wait("the page", |h| {
        h.read(|view| view.rendered_view()).is_some()
    });
    assert_eq!(h.read(|view| view.active_tab()), Some("plain.md".into()));
}

#[test]
fn a_terminal_link_outside_the_root_opens_one_outside_tab_and_respects_editor_setting() {
    let mut h = viewer(chat("in-project"));
    let outside = h.temp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("note.txt"), "one\ntwo\nthree\n").unwrap();
    let canonical = runner_core::app_paths::normalize_checkout_path(
        &outside.join("note.txt").canonicalize().unwrap(),
    );
    let expected_tab = canonical.to_string_lossy().into_owned();
    let view = h.view();
    // A symlink inside the root that leads out of it.
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, h.repo.join("escape")).unwrap();
    let targets = [
        Some(link(outside.join("note.txt"), Some(1))),
        // `..` that leaves the root.
        Some(link(h.repo.join("src/../../outside/note.txt"), None)),
        cfg!(unix).then(|| link(h.repo.join("escape/note.txt"), Some(2))),
    ];
    for target in targets.into_iter().flatten() {
        crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());
        let shown = h.click_link(&view, target.clone());
        h.wait("the outside tab", |h| {
            h.read(|view| view.active_tab()) == Some(expected_tab.clone())
                && h.read(|view| view.code_view()).is_some()
        });
        assert!(launched().is_empty(), "{target:?}");
        assert_eq!(shown.get(), 1);
        assert_eq!(h.read(|view| view.open_tabs()), [expected_tab.as_str()]);
        assert!(
            !h.has("VIEWER_MODE_SWITCH"),
            "outside tabs never offer Code | Diff"
        );
    }
    #[cfg(unix)]
    h.wait("line 2 selected", |h| {
        h.read(|view| view.code_view()).is_some_and(|code| {
            code.read_with(&h.visual, |code, _| code.selected_text()) == Some("two".into())
        })
    });

    // With Editor chosen in Settings, the same outside link opens in the Editor.
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_link_open_in = crate::app_settings::FileLinkOpenIn::Editor;
                true
            },
            false,
            cx,
        );
    });
    let target = link(outside.join("note.txt"), Some(3));
    crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());
    let shown = h.click_link(&view, target.clone());
    h.wait("the editor", |_| !launched().is_empty());
    assert_eq!(launched(), [target]);
    assert_eq!(shown.get(), 0);
}

#[test]
fn a_terminal_link_waits_for_a_root_still_resolving() {
    let mut h = harness(None);
    std::fs::write(h.repo.join("lines.txt"), "one\ntwo\n").unwrap();
    let view = h
        .host
        .update(&mut h.visual, |host, _, cx| {
            host.panel.link_view(&chat("in-project"), cx)
        })
        .unwrap();
    assert_eq!(view.read_with(&h.visual, |view, _| view.state()), "loading");
    let shown = h.click_link(&view, link(h.repo.join("lines.txt"), Some(2)));
    h.wait("the preview", |h| {
        view.read_with(&h.visual, |view, cx| view.active_tab(cx)) == Some("lines.txt".into())
    });
    assert_eq!(shown.get(), 1);
    // Not shown, so not watching.
    assert_eq!(view.read_with(&h.visual, |view, _| view.watched()), None);
}

#[test]
fn a_remote_view_sends_links_to_the_editor_while_rootless_local_previews_outside() {
    let mut h = harness(None);
    std::fs::write(h.repo.join("lines.txt"), "one\n").unwrap();
    let canonical = runner_core::app_paths::normalize_checkout_path(
        &h.repo.join("lines.txt").canonicalize().unwrap(),
    );
    let expected_tab = canonical.to_string_lossy().into_owned();

    // Remote sessions keep today's behavior and send links straight to the editor.
    let remote = PanelContext {
        remote: true,
        ..chat("in-project")
    };
    crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());
    let view = h
        .host
        .update(&mut h.visual, |host, _, cx| {
            host.panel.link_view(&remote, cx)
        })
        .unwrap();
    let target = link(h.repo.join("lines.txt"), Some(1));
    let shown = h.click_link(&view, target.clone());
    h.wait("the editor", |_| !launched().is_empty());
    assert_eq!(launched(), [target]);
    assert_eq!(shown.get(), 0);

    // A local chat without a project opens the file as an outside tab beside ChooseFolder.
    crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());
    let view = h
        .host
        .update(&mut h.visual, |host, _, cx| {
            host.panel.link_view(&chat("outside"), cx)
        })
        .unwrap();
    let shown = h.click_link(&view, link(h.repo.join("lines.txt"), Some(1)));
    h.wait("the outside tab", |h| {
        view.read_with(&h.visual, |view, cx| view.active_tab(cx)) == Some(expected_tab.clone())
    });
    assert!(launched().is_empty());
    assert_eq!(shown.get(), 1);
    assert_eq!(view.read_with(&h.visual, |view, _| view.state()), "choose");
}

#[test]
fn whether_a_link_previews_is_worked_out_off_the_ui_thread() {
    let mut h = viewer(chat("in-project"));
    let outside = h.temp.path().join("outside.txt");
    std::fs::write(&outside, "x\n").unwrap();
    let huge = h.temp.path().join("huge.log");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(runner_core::protocol::files::MAX_READ_BYTES + 1)
        .unwrap();
    let view = h.view();
    for (path, expected) in [
        (
            h.repo.join("a.txt"),
            crate::file_links::FileLinkDecision::Preview,
        ),
        (outside, crate::file_links::FileLinkDecision::Preview),
        (huge, crate::file_links::FileLinkDecision::Editor),
    ] {
        let redraws = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = redraws.clone();
        let redraw: crate::surfaces::files::ShowPreview =
            std::rc::Rc::new(move |_| count.set(count.get() + 1));
        let since = std::time::Instant::now();
        let first = view.update(&mut h.visual, |view, cx| {
            view.link_decision(&path, since, redraw.clone(), cx)
        });
        assert_eq!(first, None, "unknown until checked");
        h.wait("the answer", |_| redraws.get() == 1);
        let known = view.update(&mut h.visual, |view, cx| {
            view.link_decision(&path, since, redraw.clone(), cx)
        });
        assert_eq!(known, Some(expected), "{path:?}");
    }
}

#[test]
fn picking_from_open_in_saves_the_editor_links_fall_back_to() {
    use crate::app_settings::FileLinkEditor;
    let mut h = viewer(chat("in-project"));
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_link_editor = FileLinkEditor::Zed;
                true
            },
            false,
            cx,
        )
    });
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.click("FILE_OPEN_IN_MENU");
    h.click("FILE_OPEN_IN_ITEM file-open-in-default 0");
    assert_eq!(
        h.store
            .read_with(&h.visual, |store, _| store.settings.file_link_editor),
        FileLinkEditor::DefaultApp
    );
    let launched = h.read(|view| view.launched());
    let [(editor, path, line)] = launched.as_slice() else {
        panic!("one launch: {launched:?}");
    };
    assert_eq!(
        (*editor, *line),
        (Some(FileLinkEditor::DefaultApp), Some(1))
    );
    // The root as git names it; on Windows another spelling of the folder.
    assert_same(Some(path), &h.repo.join("a.txt"));
    assert_eq!(
        *path,
        path.components().collect::<PathBuf>(),
        "a native path"
    );
}

#[test]
fn a_file_path_in_the_root_uses_this_computers_separators() {
    use super::panel_view::absolute;
    if cfg!(windows) {
        assert_eq!(
            absolute(Path::new("C:/Users/runneradmin/runner"), "src//lib.rs"),
            PathBuf::from(r"C:\Users\runneradmin\runner\src\lib.rs")
        );
    } else {
        assert_eq!(
            absolute(Path::new("/home/runner"), "src//lib.rs"),
            PathBuf::from("/home/runner/src/lib.rs")
        );
    }
}

#[cfg(unix)]
#[test]
fn a_retargeted_symlink_is_checked_again_on_the_next_click_and_hover() {
    let mut h = harness(None);
    let outside = h.temp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let far = outside.join("far.rs");
    std::fs::write(&far, "far\n").unwrap();
    let far_tab = runner_core::app_paths::normalize_checkout_path(&far.canonicalize().unwrap())
        .to_string_lossy()
        .into_owned();
    let huge = outside.join("huge.rs");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(runner_core::protocol::files::MAX_READ_BYTES + 1)
        .unwrap();
    std::fs::write(h.repo.join("b.txt"), "b\n").unwrap();
    let current = h.repo.join("current.rs");
    let point = |to: &Path| {
        let _ = std::fs::remove_file(&current);
        std::os::unix::fs::symlink(to, &current).unwrap();
    };
    // A hidden panel's view: not shown, so not watching.
    let view = h
        .host
        .update(&mut h.visual, |host, _, cx| {
            host.panel.link_view(&chat("in-project"), cx)
        })
        .unwrap();
    h.wait("the root", |h| {
        view.read_with(&h.visual, |view, _| view.state()) == "root"
    });
    let hover = |h: &mut Harness| {
        let since = std::time::Instant::now();
        loop {
            let answer = view.update(&mut h.visual, |view, cx| {
                view.link_decision(&current, since, std::rc::Rc::new(|_| {}), cx)
            });
            if let Some(answer) = answer {
                return answer == crate::file_links::FileLinkDecision::Preview;
            }
            h.settle();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let click = |h: &mut Harness| {
        crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());
        h.click_link(&view, link(current.clone(), None));
        h.wait("the click", |h| {
            !launched().is_empty()
                || view
                    .read_with(&h.visual, |view, cx| view.active_tab(cx))
                    .is_some()
        });
    };
    let active = |h: &mut Harness| view.read_with(&h.visual, |view, cx| view.active_tab(cx));

    point(&h.repo.join("a.txt"));
    assert!(hover(&mut h));
    click(&mut h);
    assert_eq!(active(&mut h), Some("a.txt".into()));

    // Inside to inside: the next click opens the new target.
    point(&h.repo.join("b.txt"));
    assert!(hover(&mut h));
    click(&mut h);
    h.wait("b.txt", |h| active(h) == Some("b.txt".into()));

    // Inside to outside: opens the outside tab in preview.
    point(&far);
    assert!(hover(&mut h));
    click(&mut h);
    h.wait("far.rs outside tab", |h| active(h) == Some(far_tab.clone()));
    assert!(launched().is_empty());

    // Outside to over-10 MB: opens the editor instead.
    point(&huge);
    assert!(!hover(&mut h));
    click(&mut h);
    h.wait("the editor", |_| !launched().is_empty());
    assert_eq!(launched(), [link(current.clone(), None)]);
    assert_eq!(active(&mut h), Some(far_tab));

    // Over-10 MB back to inside: the root tab again.
    point(&h.repo.join("a.txt"));
    assert!(hover(&mut h));
    click(&mut h);
    h.wait("a.txt", |h| active(h) == Some("a.txt".into()));
}

#[test]
fn a_cited_line_stays_in_view_with_find_open() {
    let mut h = viewer(chat("in-project"));
    h.visual.simulate_resize(size(px(900.), px(400.)));
    let lines = |marker: &str| {
        (1..=400)
            .map(|line| {
                if line == 2 {
                    "needle near the top".to_owned()
                } else if line == 380 {
                    marker.to_owned()
                } else {
                    format!("line {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    std::fs::write(h.repo.join("long.txt"), lines("cited one")).unwrap();
    std::fs::write(h.repo.join("other.txt"), lines("cited two")).unwrap();
    // Find open over an existing tab, with a match near the top.
    h.open("long.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    h.visual.simulate_input("needle");
    h.wait("the match", |h| {
        h.read(|view| view.find_state())
            .and_then(|(count, _)| count)
            .is_some()
    });
    let view = h.view();
    for (file, cited) in [("long.txt", "cited one"), ("other.txt", "cited two")] {
        h.click_link(&view, link(h.repo.join(file), Some(380)));
        h.wait("the cited line", |h| {
            h.read(|view| view.active_tab()) == Some(file.into())
                && h.read(|view| view.code_view()).is_some_and(|code| {
                    code.read_with(&h.visual, |code, _| code.selected_text()) == Some(cited.into())
                })
        });
        h.redraw();
        h.wait("the search", |h| {
            h.read(|view| view.find_state())
                .and_then(|(count, _)| count)
                .is_some()
        });
        h.redraw();
        let code = h.code();
        let (_, _, bounds) = code.read_with(&h.visual, |code, _| code.geometry());
        let y = code.read_with(&h.visual, |code, _| code.row_y(379));
        assert!(
            y > bounds.top() && y < bounds.bottom(),
            "{file}: line 380 in view, {y:?} in {bounds:?}"
        );
        assert_eq!(
            code.read_with(&h.visual, |code, _| code.selected_text()),
            Some(cited.into())
        );
    }
}

#[test]
fn zoom_with_focus_in_the_viewer_steps_only_the_files_font_size() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("README.md"), "# Notes\n\nText.\n").unwrap();
    h.visual.update(|_, cx| {
        let overrides = Default::default();
        for (id, binding) in [
            ("zoom-in", "in"),
            ("zoom-out", "out"),
            ("zoom-reset", "reset"),
        ] {
            let combo = crate::keymap::effective_binding(id, &overrides).unwrap();
            for keys in crate::keymap::binding_strings(&combo) {
                cx.bind_keys([match binding {
                    "in" => crate::keymap::load_binding(&keys, crate::ZoomIn, None, cx),
                    "out" => crate::keymap::load_binding(&keys, crate::ZoomOut, None, cx),
                    _ => crate::keymap::load_binding(&keys, crate::ZoomReset, None, cx),
                }]);
            }
        }
        // As the app installs them: after app zoom's.
        crate::keymap::install_file_zoom_bindings(cx, &overrides);
    });
    let terminal_size = h
        .store
        .read_with(&h.visual, |store, _| store.settings.terminal_font_size);
    let size = |h: &mut Harness| {
        h.store
            .read_with(&h.visual, |store, _| store.settings.files_font_size)
    };
    let app_zooms = |h: &mut Harness| {
        h.host
            .read_with(&h.visual, |host, _| host.app_zooms.clone())
            .unwrap()
    };
    let (zoom_in, zoom_out, reset) = (primary("="), primary("-"), primary("0"));

    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&zoom_in);
    h.settle();
    assert_eq!(
        size(&mut h),
        Some(terminal_size + 1),
        "from the terminal's size"
    );
    h.visual
        .simulate_keystrokes(&format!("{zoom_out} {zoom_out}"));
    h.settle();
    assert_eq!(size(&mut h), Some(terminal_size - 1));
    assert!(app_zooms(&mut h).is_empty(), "the app's zoom never moved");
    h.visual.simulate_keystrokes(&reset);
    h.settle();
    assert_eq!(
        size(&mut h),
        Some(terminal_size - 1),
        "reset leaves the viewer's text alone"
    );
    assert_eq!(app_zooms(&mut h), ["reset"], "and resets the app's zoom");

    // The range's ends hold.
    h.set(|settings| settings.files_font_size = Some(32));
    h.focus_code();
    h.visual.simulate_keystrokes(&zoom_in);
    h.settle();
    assert_eq!(size(&mut h), Some(32));
    h.set(|settings| settings.files_font_size = Some(8));
    h.focus_code();
    h.visual.simulate_keystrokes(&zoom_out);
    h.settle();
    assert_eq!(size(&mut h), Some(8));

    // The find field and a rendered page are the viewer too.
    h.set(|settings| settings.files_font_size = None);
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    assert!(h.has("FILE_FIND_BAR"));
    h.visual.simulate_keystrokes(&zoom_in);
    h.settle();
    assert_eq!(size(&mut h), Some(terminal_size + 1), "from the find field");
    h.visual.simulate_keystrokes(&reset);
    h.settle();
    assert_eq!(
        size(&mut h),
        Some(terminal_size + 1),
        "reset from the find field"
    );
    assert_eq!(app_zooms(&mut h), ["reset", "reset"]);
    h.visual.simulate_keystrokes("escape");
    h.open("README.md");
    h.wait("the page", |h| h.has("FILE_MARKDOWN"));
    let page = h.read(|view| view.rendered_view()).unwrap();
    let focus = page.read_with(&h.visual, |page, _| page.focus_handle().clone());
    h.visual.update(|window, cx| focus.focus(window, cx));
    h.visual.simulate_keystrokes(&zoom_in);
    h.settle();
    assert_eq!(
        size(&mut h),
        Some(terminal_size + 2),
        "from a rendered page"
    );
    h.visual.simulate_keystrokes(&reset);
    h.settle();
    assert_eq!(
        size(&mut h),
        Some(terminal_size + 2),
        "reset from a rendered page"
    );
    assert_eq!(
        app_zooms(&mut h),
        ["reset", "reset", "reset"],
        "the app's zoom moved only for its reset"
    );

    // The tree and a terminal zoom the app.
    h.click("FILES_ROW a.txt");
    h.visual.simulate_keystrokes(&zoom_in);
    h.settle();
    let elsewhere = h
        .host
        .read_with(&h.visual, |host, _| host.elsewhere.clone())
        .unwrap()
        .unwrap();
    h.visual.update(|window, cx| elsewhere.focus(window, cx));
    h.visual.simulate_keystrokes(&format!("{zoom_out} {reset}"));
    h.settle();
    assert_eq!(app_zooms(&mut h)[3..], ["in", "out", "reset"]);
    assert_eq!(size(&mut h), Some(terminal_size + 2));
}

#[test]
fn the_tree_beside_an_open_file_sits_on_the_panel_colour_in_both_themes() {
    let _theme = ThemeGuard::new();
    let mut h = viewer(chat("in-project"));
    h.click("FILES_ROW a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
        theme::set_active_variant(variant);
        h.redraw();
        assert_fill_color(&mut h.visual, "FILES_TREE_COLUMN", Some(theme::panel()));
        assert_ne!(
            theme::panel(),
            theme::bg(),
            "{variant:?}: lighter than the file"
        );
        // The selected row keeps its tint on the new surface.
        assert_fill_color(
            &mut h.visual,
            "FILES_ROW_SELECTED",
            Some(theme::surface_selected()),
        );
        // The hover tint, the selected one at 60%, still differs from it.
        assert_ne!(theme::surface_selected(), theme::panel());
        assert_ne!(
            theme::with_alpha(theme::surface_selected(), 0.6).to_rgb(),
            theme::panel().to_rgb()
        );
    }
    // Closing the last file tab returns to the compact 300 px tree, inheriting the panel background.
    h.click("FILE_TAB_CLOSE a.txt");
    for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
        theme::set_active_variant(variant);
        h.redraw();
        assert_fill_color(&mut h.visual, "FILES_TREE_COLUMN", None);
    }
}

#[test]
fn a_root_opens_compact_on_project_tree_and_filters_changed_files() {
    let mut h = viewer(chat("in-project"));
    assert!(h.has("FILES_TREE_COLUMN"));
    assert!(h.has("FILES_FILTER_TABS"));
    assert!(
        !h.has("FILE_VIEWER"),
        "no blank file viewer before opening a file"
    );

    std::fs::write(h.repo.join("a.txt"), "changed\n").unwrap();
    std::fs::write(h.repo.join("src/deep/x.rs"), "fn y() {}\n").unwrap();
    h.show(None);
    h.show(Some(chat("in-project")));
    h.wait("the status count", |h| h.has("FILES_CHANGED 2"));

    h.click("FILES_FILTER_CHANGED");
    h.wait("the changed list", |h| {
        h.has("FILES_CHANGED_LIST") && h.has("FILES_CHANGED_ROW src/deep/x.rs")
    });
    h.click("FILES_CHANGED_ROW a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert_eq!(h.tabs(), ["a.txt"]);

    h.click("FILE_TAB_CLOSE a.txt");
    assert!(
        h.has("FILES_CHANGED_LIST") && !h.has("FILE_VIEWER"),
        "closing the last tab returns to the compact changed list"
    );
}

#[test]
fn a_tree_that_does_not_fit_takes_the_panel_until_a_file_opens() {
    let mut h = viewer(chat("in-project"));
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.tree_fits = false;
            cx.notify();
        })
        .unwrap();
    h.settle();
    assert!(h.has("FILES_ROW a.txt") && !h.has("FILE_VIEWER"));
    h.click("FILES_ROW a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert!(!h.has("FILES_TREE_COLUMN"));
}

#[test]
fn the_layout_stays_compact_until_a_file_opens_and_shrinks_back_when_closed() {
    use crate::surfaces::side_panel::{PanelPresentation, PanelSelection, PanelViewId};
    let mut h = viewer(chat("in-project"));
    let subject = PanelSubject::Session("in-project".into());
    let settings = crate::app_settings::AppSettings::default();
    let selection = PanelSelection::new(PanelViewId::Files);
    let layout = |h: &mut Harness, surface: f32, split_columns: usize| {
        h.host
            .read_with(&h.visual, |host, cx| {
                host.panel.surface.set(surface);
                host.panel.panel_layout(
                    PanelSurface::Chat,
                    &settings,
                    &selection,
                    Some(&subject),
                    300.,
                    split_columns,
                    false,
                    cx,
                )
            })
            .unwrap()
    };

    // Without open file tabs, Files stays compact at 300 px (no blank file viewer).
    let compact = layout(&mut h, 1200., 1);
    assert_eq!(compact.width, 300.);
    assert!(compact.widened.is_none());
    assert_eq!(compact.presentation, PanelPresentation::Docked);

    // 5 + 420 + 300: the compact panel docks exactly at the boundary.
    let boundary = layout(&mut h, 725., 1);
    assert_eq!(boundary.width, 300.);
    assert_eq!(boundary.presentation, PanelPresentation::Docked);

    // Narrow window (< 420 px main left after 300 px panel) promotes to overlay sheet.
    let narrow = layout(&mut h, 724., 1);
    assert_eq!(narrow.width, 300.);
    assert_eq!(narrow.presentation, PanelPresentation::Sheet);

    // Opening a file widens the panel; closing the last file tab shrinks back to 300 px.
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let wide = layout(&mut h, 1200., 1);
    assert!(wide.width > 300.);
    assert_eq!(wide.presentation, PanelPresentation::Docked);
    assert!(wide.widened.unwrap().tree);

    // Widening in a 2-column split where docking would leave < 680 px promotes to a sheet
    // while reserving the 300 px docked width to avoid reflowing terminals.
    let split_sheet = layout(&mut h, 1100., 2);
    assert_eq!(split_sheet.presentation, PanelPresentation::Sheet);
    assert_eq!(split_sheet.reserved_docked_width, 300.);
    assert!(split_sheet.widened.is_some());

    h.click("FILE_TAB_CLOSE a.txt");
    let shrunk = layout(&mut h, 1200., 1);
    assert_eq!(
        shrunk.width, 300.,
        "closing the last file tab returns to the 300 px project tree"
    );
    assert!(shrunk.widened.is_none());
    assert_eq!(shrunk.presentation, PanelPresentation::Docked);

    // With the tree hidden while a file is open, widening reports Some(false) (tree hidden)
    // and the widened width is only the file viewer.
    h.open("a.txt");
    h.wait("the file again", |h| h.has("FILE_CODE"));
    h.click("FILE_TREE_TOGGLE");
    assert_eq!(h.read(|view| view.widening()), Some(false));
    let tree_hidden = layout(&mut h, 1200., 1);
    assert_eq!(tree_hidden.width, 460.);
    assert!(!tree_hidden.widened.unwrap().tree);
}

#[test]
fn the_finder_reads_the_new_root_when_the_root_changes() {
    let mut h = viewer(chat("in-project"));
    h.click("FILES_SEARCH");
    h.wait("the index", |h| h.has("FILES_FINDER_ITEM 0"));
    let other = h.temp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("only.txt"), "only\n").unwrap();
    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.set_root(Some(other.clone()), cx)
    });
    h.wait("the new root's files", |h| {
        h.read(|view| {
            view.finder
                .as_ref()
                .is_some_and(|finder| finder.path_at(0) == Some("only.txt"))
        })
    });
    assert_eq!(
        h.read(|view| view.finder.as_ref().unwrap().matches.len()),
        1
    );
    h.visual.simulate_keystrokes("enter");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert_eq!(h.tabs(), ["only.txt"]);
}

#[test]
fn the_finder_opens_centred_and_finds_a_file_by_name() {
    let mut h = viewer(chat("in-project"));
    h.visual.simulate_resize(size(px(900.), px(900.)));
    h.settle();
    h.click("FILES_SEARCH");
    h.wait("the index", |h| h.has("FILES_FINDER_ITEM 0"));
    let view = h.visual.debug_bounds("FILES_FINDER").unwrap();
    let tree = h.visual.debug_bounds("FILES_TREE_COLUMN").unwrap();
    assert!(
        view.left() >= tree.left() && view.right() <= tree.right(),
        "finder sits centered inside the compact view: {view:?} {tree:?}"
    );
    assert_eq!(view.size.width, px(520.));
    assert_eq!(
        view.center().x,
        h.read(|view| view.view_bounds.get().center().x)
    );

    h.visual.simulate_input("x.r");
    h.settle();
    assert_eq!(
        h.read(|view| view.finder.as_ref().unwrap().matches.len()),
        1
    );
    h.visual.simulate_keystrokes("enter");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert_eq!(h.tabs(), ["src/deep/x.rs"]);
    assert!(!h.has("FILES_FINDER"));
}

#[test]
fn the_finder_skips_ignored_files_says_when_nothing_matches_and_esc_restores_focus() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("debug.log"), "x").unwrap();
    h.click("FILES_ROW a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let before = h.visual.update(|window, cx| window.focused(cx));
    assert!(before.is_some());

    let view = h.view();
    h.visual
        .update(|window, cx| view.update(cx, |view, cx| view.toggle_finder(window, cx)));
    h.wait("the index", |h| h.has("FILES_FINDER_ITEM 0"));
    h.visual.simulate_input("debug.log");
    h.settle();
    assert!(h.has("FILES_FINDER_EMPTY"), "git ignores it");
    h.visual.simulate_keystrokes("enter");
    h.settle();
    assert!(h.has("FILES_FINDER"), "nothing to open");

    h.visual.simulate_keystrokes("escape");
    h.settle();
    assert!(!h.has("FILES_FINDER"));
    let after = h.visual.update(|window, cx| window.focused(cx));
    assert!(before == after, "focus returns to where it was");
}

#[test]
fn the_arrows_choose_the_match_enter_opens() {
    let mut h = viewer(chat("in-project"));
    h.click("FILES_SEARCH");
    h.wait("the index", |h| h.has("FILES_FINDER_ITEM 0"));
    h.visual.simulate_input(".txt");
    h.settle();
    h.visual.simulate_keystrokes("down");
    h.settle();
    h.visual.simulate_keystrokes("enter");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert_eq!(h.tabs(), ["old.txt"], "a.txt ranks first, being shorter");
}

#[test]
fn panel_selection_resolves_active_tool_across_surfaces_and_settings() {
    use crate::surfaces::side_panel::{PanelSelection, PanelViewId};
    let mut settings = crate::app_settings::AppSettings::default();
    let default = PanelSelection::default();
    assert_eq!(
        default.effective(PanelSurface::Chat, &settings),
        Some(PanelViewId::Files)
    );
    assert_eq!(
        default.effective(PanelSurface::Terminal, &settings),
        Some(PanelViewId::Files)
    );
    assert_eq!(
        default.effective(PanelSurface::Mission, &settings),
        Some(PanelViewId::Sessions),
        "a mission defaults to Sessions"
    );

    let changes = PanelSelection::new(PanelViewId::Changes);
    assert_eq!(
        changes.effective(PanelSurface::Chat, &settings),
        Some(PanelViewId::Changes)
    );
    assert_eq!(
        changes.effective(PanelSurface::Mission, &settings),
        Some(PanelViewId::Changes)
    );

    settings.files_view = false;
    assert_eq!(
        default.effective(PanelSurface::Chat, &settings),
        Some(PanelViewId::Changes)
    );
    assert_eq!(
        default.effective(PanelSurface::Mission, &settings),
        Some(PanelViewId::Sessions)
    );

    settings.changes_view = false;
    assert_eq!(default.effective(PanelSurface::Chat, &settings), None);
    assert_eq!(default.effective(PanelSurface::Terminal, &settings), None);
    assert_eq!(
        default.effective(PanelSurface::Mission, &settings),
        Some(PanelViewId::Sessions)
    );
}

fn tick(h: &mut Harness) {
    h.visual
        .executor()
        .advance_clock(super::open_file::IGNORED_REFRESH);
    h.settle();
}

#[test]
fn an_open_ignored_file_refreshes_and_shows_as_deleted() {
    let mut h = viewer(chat("in-project"));
    let path = h.repo.join("z.log");
    std::fs::write(&path, "first\n").unwrap();
    h.wait("the file to be ignored", |h| {
        h.read(|view| {
            view.git_status()
                .is_some_and(|status| status.is_ignored("z.log"))
        })
    });
    h.open("z.log");
    h.wait("the file", |h| h.has("FILE_CODE"));
    assert_eq!(h.line(0), "first");

    // The watcher stays quiet about it, so only a read notices.
    std::fs::write(&path, "second, longer\n").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    h.settle();
    assert_eq!(h.line(0), "first");
    h.wait("the refresh", |h| {
        tick(h);
        h.line(0) == "second, longer"
    });

    // A read that finds the file as it was leaves the tab alone.
    let code = h.code();
    let document = code.read_with(&h.visual, |code, _| code.document().clone());
    tick(&mut h);
    h.wait("the read", |h| h.read(|view| !view.reading("z.log")));
    let same = code.read_with(&h.visual, |code, _| Arc::ptr_eq(code.document(), &document));
    assert!(same, "nothing to redraw");

    // Behind another tab too, it goes on being read.
    h.open("a.txt");
    h.wait("the other tab", |h| h.line(0) == "a");
    std::fs::remove_file(&path).unwrap();
    h.wait("the deleted mark", |h| {
        tick(h);
        h.has("FILE_TAB_LETTER z.log D")
    });
    h.click("FILE_TAB z.log");
    assert!(h.has("FILE_DELETED"));
    assert_eq!(h.line(0), "second, longer", "the last version read stays");

    // And it comes back.
    std::fs::write(&path, "third\n").unwrap();
    h.wait("the file again", |h| {
        tick(h);
        !h.has("FILE_DELETED")
    });
    assert_eq!(h.line(0), "third");
}

#[test]
fn an_ignored_file_stays_refreshed_after_the_status_stops_listing_it() {
    let mut h = viewer(chat("in-project"));
    let path = h.repo.join("z.log");
    std::fs::write(&path, "first\n").unwrap();
    h.wait("the file to be ignored", |h| {
        h.read(|view| {
            view.git_status()
                .is_some_and(|status| status.is_ignored("z.log"))
        })
    });
    h.open("z.log");
    h.wait("the file", |h| h.has("FILE_CODE"));

    // Deleted, and a status for another change arrives before the next read.
    std::fs::remove_file(&path).unwrap();
    receive_status(&mut h, runner_core::protocol::files::GitStatus::default());
    h.wait("the deleted state", |h| {
        tick(h);
        h.has("FILE_DELETED")
    });
    assert!(h.has("FILE_TAB_LETTER z.log D"));

    // Still deleted through another status, and noticed when it returns.
    receive_status(&mut h, runner_core::protocol::files::GitStatus::default());
    std::fs::write(&path, "again\n").unwrap();
    h.wait("the file again", |h| {
        tick(h);
        !h.has("FILE_DELETED")
    });
    assert_eq!(h.line(0), "again");
}

#[test]
fn a_file_opened_before_the_status_arrives_is_noted_when_it_does() {
    use runner_core::protocol::files::GitStatus;
    let mut h = viewer_after_startup_watcher(chat("in-project"));
    h.open("old.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    let view = h.view();
    let reads = |h: &mut Harness, view: &Entity<FilesView>| {
        view.read_with(&h.visual, |view, cx| view.read_seq("old.txt", cx))
    };
    let before = reads(&mut h, &view);
    tick(&mut h);
    assert_eq!(reads(&mut h, &view), before, "a file git does not ignore");
    receive_status(&mut h, GitStatus::new(vec![], vec!["old.txt".into()]));
    tick(&mut h);
    assert!(reads(&mut h, &view) > before, "read once git ignores it");
}

#[test]
fn switching_to_an_ignored_file_s_tab_reads_it_again() {
    let mut h = viewer(chat("in-project"));
    let path = h.repo.join("z.log");
    std::fs::write(&path, "first\n").unwrap();
    h.wait("the file to be ignored", |h| {
        h.read(|view| {
            view.git_status()
                .is_some_and(|status| status.is_ignored("z.log"))
        })
    });
    h.open("z.log");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.open("a.txt");
    h.wait("the other tab", |h| h.line(0) == "a");
    std::fs::write(&path, "second, longer\n").unwrap();
    h.open("z.log");
    h.wait("the read", |h| h.line(0) == "second, longer");
}

#[test]
fn a_rescan_lists_every_loaded_folder_again() {
    // Marked shown without being watched: only the event below can refresh it.
    let mut h = harness(Some(chat("in-project")));
    h.show(None);
    h.host
        .update(&mut h.visual, |host, _, cx| {
            let viewer = cx.new(|cx| super::open_file::UnifiedViewer::new(chat("in-project"), cx));
            host.unshown = Some(cx.new(|cx| FilesView::new(chat("in-project"), viewer, cx)));
            cx.notify();
        })
        .unwrap();
    let view = h
        .host
        .read_with(&h.visual, |host, _| host.unshown.clone())
        .unwrap()
        .unwrap();
    view.update(&mut h.visual, |view, _| view.shown = true);
    h.wait("the working directory", |h| h.has("FILES_ROW src/deep"));
    h.click("FILES_ROW src/deep");
    h.wait("the nested folder", |h| h.has("FILES_ROW src/deep/x.rs"));
    let selected = view.read_with(&h.visual, |view, _| view.selected());
    let root = view.read_with(&h.visual, |view, _| view.root().unwrap().path.clone());
    std::fs::write(h.repo.join("src/deep/new.rs"), "new\n").unwrap();
    std::fs::remove_file(h.repo.join("src/deep/x.rs")).unwrap();

    // Naming only what changed lists only that.
    view.update(&mut h.visual, |view, cx| {
        view.receive(
            FilesEvent::Changed(runner_core::protocol::files::FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: false,
                watch_id: 0,
                flush_seq: None,
            }),
            cx,
        )
    });
    h.settle();
    assert!(h.has("FILES_ROW src/deep/x.rs"));

    view.update(&mut h.visual, |view, cx| {
        view.receive(
            FilesEvent::Changed(runner_core::protocol::files::FilesChanged {
                root,
                folders: vec![String::new()],
                paths: vec![],
                root_missing: false,
                watch_id: 0,
                flush_seq: None,
            }),
            cx,
        )
    });
    h.wait("the new file", |h| h.has("FILES_ROW src/deep/new.rs"));
    assert!(!h.has("FILES_ROW src/deep/x.rs"), "the deleted file went");
    assert_eq!(
        view.read_with(&h.visual, |view, _| view.selected()),
        selected,
        "the selection stays"
    );
}

/// Delivers `status` as the daemon would. The watcher's first real status can
/// arrive after it and replace it, so it is delivered again until it holds.
fn receive_status(h: &mut Harness, status: runner_core::protocol::files::GitStatus) {
    let view = h.view();
    let root = h.read(|view| view.root().unwrap().path.clone());
    h.wait("the status to hold", |h| {
        let update = FilesEvent::Status {
            root: root.clone(),
            status: PreparedStatus::new(status.clone()),
            watch_id: 0,
            flush_seq: None,
            initial: false,
        };
        view.update(&mut h.visual, |view, cx| view.receive(update, cx));
        h.settle();
        h.read(|view| view.git_status().as_ref() == Some(&status))
    });
}

#[test]
fn a_status_past_its_limits_says_so() {
    use runner_core::protocol::files::{FileStatus, GitStatus, StatusEntry};
    let mut h = viewer_after_startup_watcher(chat("in-project"));
    assert!(!h.has("FILES_STATUS_TRUNCATED"));
    receive_status(
        &mut h,
        GitStatus {
            changed: 300_000,
            truncated: true,
            ..GitStatus::new(
                vec![StatusEntry {
                    path: "a.txt".into(),
                    status: FileStatus::Modified,
                }],
                vec![],
            )
        },
    );
    assert!(h.has("FILES_STATUS_TRUNCATED"));
    h.click("FILES_FILTER_CHANGED");
    assert!(
        h.has("FILES_CHANGED_ROW a.txt"),
        "what it holds still lists"
    );
    receive_status(&mut h, GitStatus::default());
    assert!(!h.has("FILES_STATUS_TRUNCATED"));
}

#[test]
fn a_nested_repository_is_no_changed_file() {
    use runner_core::protocol::files::{FileStatus, GitStatus, StatusEntry};
    let mut h = viewer_after_startup_watcher(chat("in-project"));
    let entry = |path: &str, status| StatusEntry {
        path: path.into(),
        status,
    };
    receive_status(
        &mut h,
        GitStatus::new(
            vec![
                entry("nested/", FileStatus::Untracked),
                entry("vendor/sub/", FileStatus::Modified),
                entry("a.txt", FileStatus::Modified),
            ],
            vec![],
        ),
    );
    h.click("FILES_FILTER_CHANGED");
    assert!(h.has("FILES_CHANGED_ROW a.txt"));
    assert!(!h.has("FILES_CHANGED_ROW nested/"));
    assert!(!h.has("FILES_CHANGED_ROW vendor/sub/"));

    receive_status(
        &mut h,
        GitStatus::new(vec![entry("nested/", FileStatus::Untracked)], vec![]),
    );
    assert!(h.has("FILES_CHANGED_EMPTY"), "nothing to list");
}

#[test]
fn the_select_all_key_selects_the_file() {
    let mut h = viewer(chat("in-project"));
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("a"));
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h.visual.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("a\n"));
}

#[test]
fn select_all_copies_the_file_with_its_line_endings() {
    let mut h = viewer(chat("in-project"));
    for (index, text) in [
        "one\ntwo\n",
        "one\r\ntwo\r\n",
        "one\ntwo",
        "one\n\n",
        "\n\n",
        "\n",
    ]
    .into_iter()
    .enumerate()
    {
        let path = format!("whole-{index}.txt");
        std::fs::write(h.repo.join(&path), text).unwrap();
        h.open(&path);
        h.wait("the new file and its exact line endings", |h| {
            h.has("FILE_CODE")
                && h.read(|view| {
                    view.active_tab().as_deref() == Some(path.as_str())
                        && view
                            .code_view()
                            .is_some_and(|code| code.read(view.cx).document().text() == text)
                })
        });
        h.focus_code();
        h.visual.simulate_keystrokes(&primary("a"));
        h.visual.simulate_keystrokes(&primary("c"));
        h.settle();
        let copied = h.visual.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(text));
    }
}

#[test]
fn only_select_all_takes_the_final_line_ending() {
    let mut h = viewer(chat("in-project"));
    std::fs::write(h.repo.join("token.txt"), "token\n").unwrap();
    h.open("token.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.settle();
    let code = h.code();
    let selected = |h: &mut Harness| code.read_with(&h.visual, |code, _| code.selected_text());
    let (advance, left, bounds) = code.read_with(&h.visual, |code, _| code.geometry());
    let y = code.read_with(&h.visual, |code, _| code.row_y(0));
    let word = gpui::point(bounds.left() + left + advance * 2., y);
    let double_click = |h: &mut Harness| {
        for click_count in [1, 2] {
            h.visual.simulate_event(gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: word,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            });
            h.visual.simulate_event(gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position: word,
                modifiers: Modifiers::default(),
                click_count,
            });
        }
        h.settle();
    };

    double_click(&mut h);
    assert_eq!(selected(&mut h).as_deref(), Some("token"));

    h.visual.simulate_keystrokes(&primary("a"));
    assert_eq!(selected(&mut h).as_deref(), Some("token\n"));

    double_click(&mut h);
    assert_eq!(
        selected(&mut h).as_deref(),
        Some("token"),
        "a later selection is only what it covers"
    );
}

#[test]
fn select_all_ends_a_drag_in_progress() {
    let mut h = viewer(chat("in-project"));
    let text = "one\ntwo\nthree\n";
    std::fs::write(h.repo.join("drag.txt"), text).unwrap();
    h.open("drag.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.settle();
    let code = h.code();
    let (advance, left, bounds) = code.read_with(&h.visual, |code, _| code.geometry());
    let at = |h: &mut Harness, line| {
        let y = code.read_with(&h.visual, |code, _| code.row_y(line));
        gpui::point(bounds.left() + left + advance, y)
    };

    let start = at(&mut h, 0);
    h.visual
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
    h.visual.simulate_keystrokes(&primary("a"));
    let inside = at(&mut h, 1);
    h.visual
        .simulate_mouse_move(inside, Some(gpui::MouseButton::Left), Modifiers::default());
    h.visual
        .simulate_mouse_up(inside, gpui::MouseButton::Left, Modifiers::default());
    h.settle();

    let (selection, end) = code.read_with(&h.visual, |code, _| {
        (code.selection(), code.document().end())
    });
    assert_eq!(
        selection,
        Some((super::document::Position::default(), end)),
        "what shows selected is the file"
    );
    h.visual.simulate_keystrokes(&primary("c"));
    h.settle();
    let copied = h.visual.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(text));
}

#[test]
fn select_all_follows_the_file_when_it_is_read_again() {
    let mut h = viewer(chat("in-project"));
    h.open("a.txt");
    h.wait("the file", |h| h.has("FILE_CODE"));
    h.focus_code();
    h.visual.simulate_keystrokes(&primary("a"));
    let code = h.code();
    let reread = |h: &mut Harness, text: &str| {
        let document = Arc::new(super::document::Document::decode(text.as_bytes()));
        code.update(&mut h.visual, |code, cx| code.set_document(document, cx));
        code.read_with(&h.visual, |code, _| code.selected_text())
    };
    assert_eq!(
        reread(&mut h, "longer\nnow\n").as_deref(),
        Some("longer\nnow\n")
    );
    assert_eq!(reread(&mut h, ""), None, "an empty file copies nothing");
}

#[test]
fn moving_a_chat_into_a_project_finds_its_root() {
    let mut h = harness(Some(chat("outside")));
    h.wait("the choice", |h| h.read(|view| view.state() == "choose"));
    let src = h.repo.join("src");
    h.store.update(&mut h.visual, |store, _| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute_batch(&format!(
                "UPDATE sessions SET project_id = 'runner', cwd = '{}' WHERE id = 'outside'",
                sql(&src)
            ))
            .unwrap();
    });
    let mut moved = chat("outside");
    moved.project = Some("runner".into());
    h.show(Some(moved));
    h.wait("the root", |h| h.read(|view| view.state() == "root"));
}

#[test]
fn resolving_the_same_root_leaves_no_tab_loading() {
    let mut h = viewer(chat("in-project"));
    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.open_file("a.txt".into(), cx);
        // A change of project resolves the root again before the read's reply
        // arrives, and the reply is dropped.
        let mut moved = chat("in-project");
        moved.project = Some("other".into());
        view.set_context(moved, cx);
    });
    h.wait("the file", |h| h.has("FILE_CODE"));
}

/// A second chat on the same root as `in-project`.
fn same_root_chat(h: &mut Harness) -> PanelContext {
    h.store.update(&mut h.visual, |store, _| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO sessions (id, status, agent_runtime, agent_command, cwd, project_id)
                 VALUES ('same-root', 'stopped', 'shell', 'shell', '{}', 'runner');",
                sql(&h.repo),
            ))
            .unwrap();
    });
    PanelContext {
        project: Some("runner".into()),
        ..chat("same-root")
    }
}

#[test]
fn a_hidden_view_does_no_work_for_its_root_and_catches_up_when_shown() {
    use runner_core::protocol::files::{FilesChanged, GitStatus};
    let mut h = harness(Some(chat("in-project")));
    let other = same_root_chat(&mut h);
    h.wait("the first status", |h| {
        h.status_read() && h.has("FILES_ROW a.txt")
    });
    let hidden = h.view();
    let root = h.read(|view| view.root().unwrap().path.clone());

    h.show(Some(other.clone()));
    h.wait("the second status", |h| {
        h.status_read() && h.has("FILES_ROW a.txt") && h.read(|view| view.watched().is_some())
    });
    assert_same(h.read(|view| view.watched()), &root);
    let snapshot = |h: &mut Harness| {
        hidden.read_with(&h.visual, |view, _| {
            let tree = view.tree_ref().unwrap();
            (tree.rebuilds(), tree.status().cloned())
        })
    };
    let before = snapshot(&mut h);

    // The shown view's watcher reports a real edit; only the shown view reacts.
    let fresh = h.repo.join("fresh.txt");
    let mut touched = Instant::now() - Duration::from_secs(1);
    h.wait("the watcher", |h| {
        if touched.elapsed() >= Duration::from_secs(1) {
            std::fs::write(&fresh, format!("{:?}\n", Instant::now())).unwrap();
            touched = Instant::now();
        }
        h.has("FILES_LETTER fresh.txt")
    });
    assert_eq!(snapshot(&mut h), before, "the hidden view did nothing");

    // Delivered to it directly, too, with no timing to depend on.
    hidden.update(&mut h.visual, |view, cx| {
        view.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: Vec::new(),
                root_missing: false,
                watch_id: 0,
                flush_seq: None,
            }),
            cx,
        );
        view.receive(
            FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(GitStatus::new(Vec::new(), vec!["a.txt".into()])),
                watch_id: 0,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    h.settle();
    assert_eq!(
        snapshot(&mut h),
        before,
        "events to a hidden view are dropped"
    );

    h.show(Some(chat("in-project")));
    h.wait("the view to catch up", |h| h.has("FILES_LETTER fresh.txt"));
}

#[test]
fn a_status_that_arrives_clears_the_error_of_one_that_failed() {
    use runner_core::protocol::files::GitStatus;
    let mut h = harness(None);
    wait_for_startup_watcher(&mut h, chat("in-project"));
    let view = h.view();
    let root = h.read(|view| view.root().unwrap().path.clone());

    let deadline = |view: &mut FilesView, cx: &mut Context<FilesView>| {
        view.status_error = Some("runnerd request deadline exceeded".into());
        cx.notify();
    };
    view.update(&mut h.visual, deadline);
    h.settle();
    assert!(h.has("FILES_ERROR"));

    // Another root's status says nothing about this one.
    view.update(&mut h.visual, |view, cx| {
        view.receive(
            FilesEvent::Status {
                root: root.join("src"),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 0,
                flush_seq: None,
                initial: false,
            },
            cx,
        )
    });
    h.settle();
    assert!(h.has("FILES_ERROR"));

    receive_status(&mut h, GitStatus::default());
    assert!(!h.has("FILES_ERROR"), "the status arrived after all");

    // An error about something else stays through a status.
    let picker_error = h.temp.path().join("nowhere").to_string_lossy().into_owned();
    h.click("FILES_ROOT_BUTTON");
    h.visual.simulate_input(&picker_error);
    h.visual.simulate_keystrokes("enter");
    h.wait("the error", |h| h.has("FILES_ERROR"));
    receive_status(&mut h, GitStatus::new(Vec::new(), vec!["other.log".into()]));
    assert!(h.has("FILES_ERROR"));
}

#[test]
fn files_diff_toggle_swaps_changed_tab_in_place_shares_split_mode_and_resets_when_clean() {
    use crate::app_settings::DiffViewMode;
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };

    let mut h = viewer(chat("in-project"));
    h.wait("initial status loaded", |h| h.status_read());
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

    // Prove real OS watcher readiness before modifying/reverting files (no synthetic status injection).
    let events = h
        .store
        .read_with(&h.visual, |store, _| store.test_core.events.clone());
    let mut sent = events.subscribe();
    let root = h.read(|view| view.root().unwrap().path.clone());
    let sentinel = h.repo.join(".watch-ready");
    let mut probe = 0u32;
    let mut last_probe = Instant::now() - Duration::from_secs(2);
    let mut saw_changed = false;
    let mut saw_status = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !(saw_changed && saw_status) {
        if last_probe.elapsed() >= Duration::from_secs(1) {
            probe += 1;
            std::fs::write(&sentinel, format!("ready-{probe}\n")).unwrap();
            last_probe = Instant::now();
        }
        h.visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|c| {
                        runner_core::app_paths::same_checkout_path(&c.root, &root)
                            && (c.paths.iter().any(|p| p == ".watch-ready")
                                || (c.paths.is_empty() && c.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|u| {
                        runner_core::app_paths::same_checkout_path(&u.root, &root)
                            && u.status.entries.iter().any(|e| e.path == ".watch-ready")
                    }) {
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
    assert!(saw_changed && saw_status, "sentinel watch readiness");
    std::fs::remove_file(&sentinel).unwrap();

    // Clean file tab has no Code|Diff switch.
    h.open("a.txt");
    h.wait("clean file code and uncommitted paths settled", |h| {
        h.has("FILE_CODE")
            && h.read(|v| v.has_uncommitted_diff("a.txt") == Some(false))
            && !h.has("VIEWER_MODE_DIFF")
            && !h.read(|v| v.showing_diff())
    });

    // Edit `src/deep/x.rs` on disk and wait for real watch status + Diff toggle.
    std::fs::write(
        h.repo.join("src/deep/x.rs"),
        "fn x() {\n    let edited = 1;\n}\n",
    )
    .unwrap();
    h.open("src/deep/x.rs");
    h.wait("dirty file code, M badge, and diff toggle", |h| {
        h.has("FILE_CODE") && h.has("FILE_TAB_LETTER src/deep/x.rs M") && h.has("VIEWER_MODE_DIFF")
    });

    // Switching back to clean `a.txt` hides the Diff button; switching back shows it again.
    h.click("FILE_TAB a.txt");
    h.wait("Diff button hidden on clean a.txt", |h| {
        !h.has("VIEWER_MODE_DIFF")
    });
    h.click("FILE_TAB src/deep/x.rs");
    h.wait("Diff button shown on dirty src/deep/x.rs", |h| {
        h.has("VIEWER_MODE_DIFF")
    });

    // Toggle Diff in place: shows unified diff header + code + live Viewed checkbox, disables Find bar.
    h.click("VIEWER_MODE_DIFF");
    h.wait("in-place file diff loaded", |h| {
        h.has("CHANGES_DIFF_COLUMN")
            && h.has("CHANGES_DIFF_HEADER")
            && h.has("CHANGES_DIFF_CODE")
            && h.read(|v| v.showing_diff())
    });
    assert!(
        h.has("CHANGES_HEADER_VIEWED"),
        "unified viewer Diff mode includes live Viewed checkbox (#1421)"
    );
    h.visual.simulate_keystrokes(&primary("f"));
    h.settle();
    assert!(
        !h.has("FILE_FIND_BAR"),
        "⌘F does not open Find while showing diff"
    );

    // Picking Split in a 520 px viewer auto-maximizes and persists `changes_diff_mode = Split`.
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
    let diff = h.read(|v| v.tab_diff_view()).unwrap();
    assert_eq!(
        diff.read_with(&h.visual, |d, _| d.mode()),
        DiffViewMode::Split
    );

    // Per-tab state: switching to `a.txt` shows the file, switching back restores the diff.
    h.click("FILE_TAB a.txt");
    h.wait("clean a.txt shows file code", |h| {
        !h.read(|v| v.showing_diff()) && h.has("FILE_CODE")
    });
    h.click("FILE_TAB src/deep/x.rs");
    h.wait("dirty src/deep/x.rs restores diff", |h| {
        h.read(|v| v.showing_diff()) && h.has("CHANGES_DIFF_COLUMN")
    });

    // When uncommitted changes clear via real git checkout, the live watch hides the Diff
    // button, drops the stale M badge, and returns the tab to the file viewer.
    git(&h.repo, &["checkout", "--", "src/deep/x.rs"]);
    h.wait("tab returned to file after changes cleared", |h| {
        h.has("FILE_CODE")
            && h.read(|v| v.has_uncommitted_diff("src/deep/x.rs") == Some(false))
            && !h.has("FILE_TAB_LETTER src/deep/x.rs M")
            && !h.has("VIEWER_MODE_DIFF")
            && !h.has("CHANGES_DIFF_COLUMN")
            && !h.read(|v| v.showing_diff())
            && h.read(|v| v.tab_diff_view().is_none())
    });
}

#[test]
fn files_diff_toggle_reflects_working_tree_vs_head_when_staged_edit_is_reverted_on_disk() {
    use runner_core::protocol::files::{FileStatus, GitStatus, StatusEntry};

    let mut h = viewer_after_startup_watcher(chat("in-project"));

    let path = h.repo.join("src/deep/x.rs");
    let head_content = std::fs::read_to_string(&path).unwrap();

    // Stage an edit in the index, then write the original HEAD content back on disk without
    // unstaging: `git status --porcelain` reports `MM` (Modified), yet `Working tree vs HEAD`
    // has zero net changes.
    std::fs::write(&path, "fn x() {\n    staged_only();\n}\n").unwrap();
    git(&h.repo, &["add", "src/deep/x.rs"]);
    std::fs::write(&path, &head_content).unwrap();
    receive_status(
        &mut h,
        GitStatus::new(
            vec![StatusEntry {
                path: "src/deep/x.rs".into(),
                status: FileStatus::Modified,
            }],
            Vec::new(),
        ),
    );

    h.open("src/deep/x.rs");
    h.wait(
        "reverted MM file code loaded, tab keeps M badge, and Diff button stays hidden",
        |h| {
            h.has("FILE_CODE")
                && h.read(|v| v.has_uncommitted_diff("src/deep/x.rs") == Some(false))
                && h.has("FILE_TAB_LETTER src/deep/x.rs M")
                && !h.has("VIEWER_MODE_DIFF")
        },
    );

    // Edit the working tree so it now differs from HEAD: Diff button appears and opens cleanly.
    std::fs::write(&path, "fn x() {\n    working_tree_changed();\n}\n").unwrap();
    receive_status(
        &mut h,
        GitStatus::new(
            vec![StatusEntry {
                path: "src/deep/x.rs".into(),
                status: FileStatus::Modified,
            }],
            Vec::new(),
        ),
    );
    h.wait(
        "Diff button appears with M badge once working tree differs from HEAD",
        |h| h.has("FILE_TAB_LETTER src/deep/x.rs M") && h.has("VIEWER_MODE_DIFF"),
    );
    h.click("VIEWER_MODE_DIFF");
    h.wait("in-place file diff loaded", |h| {
        h.has("CHANGES_DIFF_COLUMN") && h.has("CHANGES_DIFF_CODE")
    });

    // Revert the working tree back to HEAD again while leaving the staged edit in the index
    // (`git status` still reports Modified `MM`): Diff button hides and tab returns to file.
    std::fs::write(&path, &head_content).unwrap();
    receive_status(
        &mut h,
        GitStatus::new(
            vec![StatusEntry {
                path: "src/deep/x.rs".into(),
                status: FileStatus::Modified,
            }],
            Vec::new(),
        ),
    );
    h.wait(
        "tab returned to file, keeps M badge, and Diff button hidden once working tree matches HEAD",
        |h| {
            h.has("FILE_CODE")
                && h.read(|v| v.has_uncommitted_diff("src/deep/x.rs") == Some(false))
                && h.has("FILE_TAB_LETTER src/deep/x.rs M")
                && !h.has("VIEWER_MODE_DIFF")
                && !h.has("CHANGES_DIFF_COLUMN")
                && !h.read(|v| v.showing_diff())
        },
    );
}

#[test]
fn changed_filter_virtualizes_large_lists_and_preserves_truncated_notice() {
    use runner_core::protocol::files::{FileStatus, GitStatus, StatusEntry};

    let mut h = viewer_after_startup_watcher(chat("in-project"));
    let entries = (0..5_000)
        .map(|i| StatusEntry {
            path: format!("src/gen/file-{i:04}.rs"),
            status: FileStatus::Modified,
        })
        .collect();
    let mut status = GitStatus::new(entries, Vec::new());
    status.truncated = true;
    receive_status(&mut h, status);
    h.wait("truncated status received", |h| {
        h.has("FILES_STATUS_TRUNCATED") && h.has("FILES_CHANGED 5000")
    });

    h.click("FILES_FILTER_CHANGED");
    h.wait(
        "changed uniform list renders top slice and truncated notice",
        |h| {
            h.has("FILES_CHANGED_LIST")
                && h.has("FILES_STATUS_TRUNCATED")
                && h.has("FILES_CHANGED_ROW src/gen/file-0000.rs")
        },
    );
    assert!(
        !h.has("FILES_CHANGED_ROW src/gen/file-4999.rs"),
        "changed filter must virtualize via uniform_list rather than building 5,000 rows eagerly"
    );
}

#[test]
fn open_file_survives_eviction_past_kept_views_without_active_watches() {
    let mut h = build_harness(Some(chat("in-project")), true);
    h.wait("initial project tree loaded", |h| h.has("FILES_ROW a.txt"));
    h.click("FILES_ROW a.txt");
    h.wait("a.txt opened", |h| {
        h.has("FILE_CODE") && h.has("FILE_TAB a.txt")
    });

    let origin = PanelSubject::Session("in-project".into());
    for i in 0..14 {
        h.show(Some(chat(&format!("evict-other-{i}"))));
    }
    let evicted_and_widening = h
        .host
        .read_with(&h.visual, |host, cx| {
            (
                host.panel.view(&origin).is_none(),
                host.panel.files_widening(&origin, cx),
            )
        })
        .unwrap();
    assert_eq!(
        evicted_and_widening,
        (true, Some(true)),
        "evicted subject must drop its live view while preserving widened tab metadata"
    );
    h.wait("evicted session watches released", |h| {
        h.daemon_watches().is_empty()
    });

    // Re-evict before root resolution finishes: pending saved state must survive rather than drop.
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.context = Some(chat("in-project"));
            cx.notify();
        })
        .unwrap();
    h.visual.update(|window, _| window.refresh());
    assert!(
        h.host
            .read_with(&h.visual, |host, _| host.panel.view(&origin).is_some())
            .unwrap(),
        "revisiting evicted subject must instantiate a fresh view before re-eviction"
    );
    for i in 14..28 {
        h.show(Some(chat(&format!("evict-other-{i}"))));
    }
    assert_eq!(
        h.host
            .read_with(&h.visual, |host, cx| (
                host.panel.view(&origin).is_none(),
                host.panel.files_widening(&origin, cx),
            ))
            .unwrap(),
        (true, Some(true)),
        "pending saved state must survive re-eviction before root resolution completes"
    );
    h.wait("re-evicted watches released", |h| {
        h.daemon_watches().is_empty()
    });

    // Revisit on the SAME checkout -> a.txt restores automatically.
    h.show(Some(chat("in-project")));
    h.wait("evicted open file restores automatically on revisit", |h| {
        h.has("FILE_CODE") && h.has("FILE_TAB a.txt")
    });

    // Evict again, then switch `in-project` to the linked worktree (which also has `a.txt`!):
    // revisiting must NOT silently open the other checkout's `a.txt`.
    for i in 28..42 {
        h.show(Some(chat(&format!("evict-other-{i}"))));
    }
    h.wait("second eviction watches released", |h| {
        h.daemon_watches().is_empty()
    });
    let worktree = real(&h.repo.join(".worktrees/feat-x"));
    assert!(worktree.join("a.txt").exists());
    h.store.read_with(&h.visual, |store, _| {
        store
            .client
            .files_set_root(
                &runner_core::protocol::files::FilesSubject::Session("in-project".into()),
                Some(&worktree),
            )
            .unwrap();
    });
    h.show(Some(chat("in-project")));
    h.wait(
        "switched checkout loads tree without restoring old-root tab",
        |h| {
            h.has("FILES_ROW a.txt")
                && h.read(|v| {
                    v.root().is_some_and(|r| {
                        runner_core::app_paths::same_checkout_path(&r.path, &worktree)
                    })
                })
        },
    );
    assert!(
        !h.has("FILE_CODE") && !h.has("FILE_TAB a.txt"),
        "saved open files must not reopen under a different checkout root"
    );
}

#[test]
fn code_mode_hunk_navigation_works_from_files_and_steps_successively_across_visible_hunks() {
    // Prepare the committed + modified fixture BEFORE mounting FilesView/watch so no
    // synthetic status event is injected alongside a live watcher.
    let mut h = harness(None);
    let base: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    std::fs::write(h.repo.join("hunks.rs"), &base).unwrap();
    git(&h.repo, &["add", "hunks.rs"]);
    git(&h.repo, &["commit", "-q", "-m", "add hunks fixture"]);

    // Modify two separated lines that both fit inside one viewport (lines 2 and 28).
    let edited: String = (1..=30)
        .map(|i| match i {
            2 => "line 2 edited\n".to_owned(),
            28 => "line 28 edited\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(h.repo.join("hunks.rs"), &edited).unwrap();

    h.visual.simulate_resize(size(px(1000.), px(900.)));
    h.show(Some(chat("in-project")));
    h.wait("hunks.rs visible in tree with live git status", |h| {
        h.has("FILES_ROW hunks.rs") && h.has("FILES_LETTER hunks.rs")
    });

    // Open directly from Files without ever switching to Diff mode.
    h.open("hunks.rs");
    h.wait("hunks.rs code and hunk badge loaded from Files", |h| {
        h.has("FILE_CODE") && h.has("FILE_HUNKS_BADGE")
    });

    h.focus_code();
    let code = h.code();
    h.visual.simulate_keystrokes("]");
    h.settle();
    assert_eq!(
        code.read_with(&h.visual, |c, _| c.hunk_cursor()),
        Some(1),
        "first ] must land on hunk 1 (@@ -1,5 +1,5 @@ around line 2)"
    );

    h.visual.simulate_keystrokes("]");
    h.settle();
    assert_eq!(
        code.read_with(&h.visual, |c, _| c.hunk_cursor()),
        Some(25),
        "second ] must advance to hunk 2 (@@ -25,6 +25,6 @@ around line 28) even when both hunks fit in view"
    );

    h.visual.simulate_keystrokes("[");
    h.settle();
    assert_eq!(
        code.read_with(&h.visual, |c, _| c.hunk_cursor()),
        Some(1),
        "[ must step back to hunk 1"
    );
}

#[test]
fn held_uncommitted_list_for_v2_while_marking_v1_keeps_v2_unviewed() {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };

    // Prepare tracked.rs at v1 BEFORE mounting FilesView/watch.
    let mut h = harness(None);
    std::fs::write(h.repo.join("tracked.rs"), "fn base() {}\n").unwrap();
    git(&h.repo, &["add", "tracked.rs"]);
    git(&h.repo, &["commit", "-q", "-m", "add tracked.rs"]);
    std::fs::write(h.repo.join("tracked.rs"), "fn v1() {}\n").unwrap();

    let repo_path = h.repo.clone();
    let events = h
        .store
        .read_with(&h.visual, |store, _| store.test_core.events.clone());
    let mut sent = events.subscribe();

    h.visual.simulate_resize(size(px(1000.), px(900.)));
    h.show(Some(chat("in-project")));

    // Wait for startup status event and prove real OS watcher readiness via sentinel.
    let mut saw_startup = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !saw_startup {
        h.visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                        |update| {
                            runner_core::app_paths::same_checkout_path(&update.root, &repo_path)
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

    let sentinel = repo_path.join(".watch-ready");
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
                        runner_core::app_paths::same_checkout_path(&changed.root, &repo_path)
                            && (changed.paths.iter().any(|p| p == ".watch-ready")
                                || (changed.paths.is_empty() && changed.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                        |update| {
                            runner_core::app_paths::same_checkout_path(&update.root, &repo_path)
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
    h.wait("tracked.rs listed and sentinel removed", |h| {
        h.has("FILES_ROW tracked.rs") && !h.has("FILES_ROW .watch-ready")
    });

    // Open tracked.rs (v1) in Diff mode from Files.
    h.open("tracked.rs");
    h.wait("tracked.rs code and Diff toggle ready", |h| {
        h.has("FILE_CODE") && h.has("VIEWER_MODE_DIFF")
    });
    h.click("VIEWER_MODE_DIFF");
    h.wait("tracked.rs v1 diff loaded", |h| {
        h.has("CHANGES_DIFF_CODE") && h.has("CHANGES_HEADER_VIEWED")
    });

    let subject = PanelSubject::Session("in-project".into());
    let viewer = h
        .host
        .read_with(&h.visual, |host, _| host.panel.viewer(&subject))
        .unwrap()
        .unwrap();
    let v1_blob = viewer
        .read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .and_then(|(_, _, _, _, new_blob)| new_blob.map(str::to_owned))
        })
        .expect("v1 new blob");

    // Hold both incoming uncommitted list refreshes and diff reloads, then write v2 on disk
    // so v2's `changes_files` response is paused in flight while the viewer still displays v1.
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_uncommitted_lists(true);
        v.set_hold_diffs(true);
    });
    std::fs::write(h.repo.join("tracked.rs"), "fn v2() {}\n").unwrap();
    h.wait("v2 uncommitted list held in flight", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_uncommitted_lists_len() >= 1)
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .and_then(|(_, _, _, _, new_blob)| new_blob.map(str::to_owned))
        }),
        Some(v1_blob.clone()),
        "displayed diff must still be v1 while v2 list is held"
    );

    // Mark still-displayed v1 viewed while v2's list is in flight, and wait for the daemon
    // write (`CHANGES_VIEWED_EVENT`) to settle before releasing v2's list.
    while matches!(
        sent.try_recv(),
        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ) {}
    h.click("CHANGES_HEADER_VIEWED");
    h.wait("v1 marked viewed in viewer and daemon", |h| {
        let mut saw_viewed = false;
        while let Ok(ev) = sent.try_recv() {
            if ev.name == runner_core::protocol::changes::CHANGES_VIEWED_EVENT {
                saw_viewed = true;
            }
        }
        saw_viewed
            && viewer.read_with(&h.visual, |v, _| v.active_diff_viewed()) == Some((true, false))
    });

    // Release v2's list refresh FIRST so B's list completes after A was marked viewed, then
    // release held diff loads: v2's blob IDs must NEVER inherit v1's viewed=true mark.
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_uncommitted_lists(false);
        assert!(v.release_held_uncommitted_lists() >= 1);
    });
    h.settle();
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_diffs(false);
        v.release_held_diffs();
    });
    h.wait(
        "v2 diff loaded and refreshed to unviewed + changed_since_viewed",
        |h| {
            viewer.read_with(&h.visual, |v, _| {
                v.loaded_diff_meta()
                    .and_then(|(_, _, _, _, new_blob)| new_blob)
                    .is_some_and(|blob| blob != v1_blob.as_str())
                    && !v.is_diff_loading()
                    && v.active_diff_viewed() == Some((false, true))
            })
        },
    );
}

#[test]
fn a_relative_path_under_a_different_files_root_links_and_opens_in_the_preview() {
    use crate::terminal::control::tests::{attached, mirror_named};
    use gpui::MouseButton;
    use runner_core::protocol::terminal::TerminalController;

    let mut h = viewer(chat("in-project"));
    let chosen_root = h.repo.join("crates/demo");
    let unique = chosen_root.join("src/deep_module/unique_file.rs");
    std::fs::create_dir_all(unique.parent().unwrap()).unwrap();
    std::fs::write(&unique, "one\ntwo\nthree\nfour\n").unwrap();
    crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());

    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.set_root(Some(chosen_root.clone()), cx);
    });
    h.wait("chosen Files root resolved", |h| {
        view.read_with(&h.visual, |view, _| {
            view.root_path().and_then(|p| p.canonicalize().ok()) == chosen_root.canonicalize().ok()
        })
    });

    let (_host, terminal, _tx, _ack) =
        mirror_named("files-extra-root", TerminalController::Desktop);
    terminal.test_feed(1, b"src/deep_module/unique_file.rs:3");
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.terminal = Some(attached(terminal, cx, 100, 10));
            cx.notify();
        })
        .unwrap();
    h.settle();

    let bounds = h.visual.debug_bounds("FILES_LINK_TERMINAL").unwrap();
    let on_path = bounds.origin + gpui::point(px(30.), px(8.));
    let control = Modifiers {
        control: true,
        ..Default::default()
    };
    h.visual.simulate_mouse_move(on_path, None, control);
    h.visual
        .simulate_mouse_down(on_path, MouseButton::Left, control);
    h.visual
        .simulate_mouse_up(on_path, MouseButton::Left, control);

    h.wait("unique_file.rs opens in preview at line 3", |h| {
        h.read(|view| view.active_tab()) == Some("src/deep_module/unique_file.rs".into())
            && h.read(|view| view.code_view()).is_some_and(|code| {
                code.read_with(&h.visual, |code, _| code.selected_text()) == Some("three".into())
            })
    });
    assert!(launched().is_empty());
    assert_eq!(
        h.host
            .read_with(&h.visual, |host, _| host.link_panel_shown)
            .unwrap(),
        1
    );
}

#[test]
fn an_editor_scheme_osc8_link_opens_in_the_preview() {
    use crate::terminal::control::tests::{attached, mirror_named};
    use gpui::MouseButton;
    use runner_core::protocol::terminal::TerminalController;

    let mut h = viewer(chat("in-project"));
    let target = h.repo.join("lines.txt");
    std::fs::write(&target, "alpha\nbeta\ngamma\ndelta\n").unwrap();
    crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());

    let (_host, terminal, _tx, _ack) =
        mirror_named("files-editor-osc8", TerminalController::Desktop);
    let uri_path = target.to_string_lossy().replace('\\', "/");
    let osc8 = format!(
        "\x1b]8;;vscode://file/{}:3\x1b\\lines.txt:3\x1b]8;;\x1b\\",
        uri_path.trim_start_matches('/')
    );
    terminal.test_feed(1, osc8.as_bytes());
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.terminal = Some(attached(terminal, cx, 100, 10));
            cx.notify();
        })
        .unwrap();
    h.settle();

    let bounds = h.visual.debug_bounds("FILES_LINK_TERMINAL").unwrap();
    let on_path = bounds.origin + gpui::point(px(20.), px(8.));
    let control = Modifiers {
        control: true,
        ..Default::default()
    };
    h.visual.simulate_mouse_move(on_path, None, control);
    h.visual
        .simulate_mouse_down(on_path, MouseButton::Left, control);
    h.visual
        .simulate_mouse_up(on_path, MouseButton::Left, control);

    h.wait("lines.txt opens in preview at line 3", |h| {
        h.read(|view| view.active_tab()) == Some("lines.txt".into())
            && h.read(|view| view.code_view()).is_some_and(|code| {
                code.read_with(&h.visual, |code, _| code.selected_text()) == Some("gamma".into())
            })
    });
    assert!(launched().is_empty());
    assert_eq!(
        h.host
            .read_with(&h.visual, |host, _| host.link_panel_shown)
            .unwrap(),
        1
    );
}

#[test]
fn a_resting_hover_re_resolves_through_cached_viewport_when_files_root_resolves_or_changes() {
    use crate::terminal::control::tests::{attached, mirror_named};
    use gpui::MouseButton;
    use runner_core::protocol::terminal::TerminalController;
    use runner_terminal::terminal::LinkTarget;

    let mut h = harness(None);
    let repo_file = h.repo.join("src").join("deep").join("x.rs");
    let chosen_root = h.repo.join("crates").join("demo");
    let chosen_file = chosen_root.join("src").join("deep").join("x.rs");
    std::fs::create_dir_all(chosen_file.parent().unwrap()).unwrap();
    std::fs::write(&chosen_file, "from chosen\nsecond\n").unwrap();
    let other_root = h.repo.join("crates").join("other");
    std::fs::create_dir_all(&other_root).unwrap();
    crate::file_links::LAUNCHED.with(|launched| launched.borrow_mut().clear());

    let (_host, terminal, _tx, _ack) =
        mirror_named("files-cached-hover", TerminalController::Desktop);
    terminal.test_feed(1, b"src/deep/x.rs:1");
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.terminal = Some(attached(terminal, cx, 100, 10));
            cx.notify();
        })
        .unwrap();
    h.settle();

    let hovered_target = |h: &mut Harness| {
        h.host
            .read_with(&h.visual, |host, cx| {
                host.terminal
                    .as_ref()
                    .and_then(|chat| chat.terminal_interaction.read(cx).hovered_link())
                    .map(|link| link.target.clone())
            })
            .unwrap()
    };

    let bounds = h.visual.debug_bounds("FILES_LINK_TERMINAL").unwrap();
    let on_path = bounds.origin + gpui::point(px(30.), px(8.));
    let control = Modifiers {
        control: true,
        ..Default::default()
    };

    // Resting hover before any Files view exists: relative path does not link.
    h.visual.simulate_mouse_move(on_path, None, control);
    h.settle();
    assert!(hovered_target(&mut h).is_none());

    // Show the Files panel with NO mouse move: once its async root resolves to `h.repo`,
    // `TerminalViewportElement`'s `.cached()` wrapper invalidates and the resting hover resolves.
    h.show(Some(chat("in-project")));
    h.wait(
        "resting hover resolves once initial Files root resolves",
        |h| {
            matches!(
                hovered_target(h),
                Some(LinkTarget::File {
                    path,
                    line: Some(1),
                    column: None,
                }) if runner_core::app_paths::same_checkout_path(&path, &repo_file)
            )
        },
    );

    // Switching the Files root to a folder without `src/deep/x.rs` clears the resting hover
    // through the cached viewport without a mouse move.
    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.set_root(Some(other_root.clone()), cx);
    });
    h.wait("resting hover clears once Files root changes away", |h| {
        hovered_target(h).is_none()
    });

    // Switching the Files root to `chosen_root` re-resolves the resting hover to `chosen_file`,
    // and clicking opens it in the preview at line 1.
    view.update(&mut h.visual, |view, cx| {
        view.set_root(Some(chosen_root.clone()), cx);
    });
    h.wait("resting hover switches to new Files root target", |h| {
        matches!(
            hovered_target(h),
            Some(LinkTarget::File {
                path,
                line: Some(1),
                column: None,
            }) if runner_core::app_paths::same_checkout_path(&path, &chosen_file)
        )
    });

    h.visual
        .simulate_mouse_down(on_path, MouseButton::Left, control);
    h.visual
        .simulate_mouse_up(on_path, MouseButton::Left, control);
    h.wait("chosen root file opens in preview at line 1", |h| {
        h.read(|view| view.active_tab()) == Some("src/deep/x.rs".into())
            && h.read(|view| view.code_view()).is_some_and(|code| {
                code.read_with(&h.visual, |code, _| code.selected_text())
                    == Some("from chosen".into())
            })
    });
    assert!(launched().is_empty());
    assert_eq!(
        h.host
            .read_with(&h.visual, |host, _| host.link_panel_shown)
            .unwrap(),
        1
    );
}

fn encode_test_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    use ::image::codecs::png::PngEncoder;
    use ::image::{ExtendedColorType, ImageEncoder};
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

fn encode_test_png_pair_same_size(w: u32, h: u32, a: [u8; 4], b: [u8; 4]) -> (Vec<u8>, Vec<u8>) {
    let mut pa = encode_test_png(w, h, a);
    let mut pb = encode_test_png(w, h, b);
    let pad = |png: &mut Vec<u8>, extra: usize| {
        if extra == 0 {
            return;
        }
        // Insert an ancillary `tEXt` chunk right before the 12-byte IEND chunk.
        let iend = png.split_off(png.len() - 12);
        let data = vec![b'x'; extra];
        let mut crc_in = Vec::with_capacity(4 + data.len());
        crc_in.extend_from_slice(b"tEXt");
        crc_in.extend_from_slice(&data);
        let mut crc = 0xffff_ffffu32;
        for &byte in &crc_in {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        png.extend_from_slice(b"tEXt");
        png.extend_from_slice(&data);
        png.extend_from_slice(&(!crc).to_be_bytes());
        png.extend_from_slice(&iend);
    };
    if pa.len() < pb.len() {
        let diff = pb.len() - pa.len();
        if diff >= 12 {
            pad(&mut pa, diff - 12);
        } else {
            pad(&mut pa, 20 + diff);
            pad(&mut pb, 20);
        }
    } else if pb.len() < pa.len() {
        let diff = pa.len() - pb.len();
        if diff >= 12 {
            pad(&mut pb, diff - 12);
        } else {
            pad(&mut pb, 20 + diff);
            pad(&mut pa, 20);
        }
    }
    assert_eq!(pa.len(), pb.len());
    assert_ne!(pa, pb);
    (pa, pb)
}

fn encode_test_gif(w: u32, h: u32, frames: usize) -> Vec<u8> {
    use ::image::codecs::gif::{GifEncoder, Repeat};
    use ::image::{Delay, Frame, Rgba, RgbaImage};
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        enc.set_repeat(Repeat::Infinite).unwrap();
        let list = (0..frames).map(|i| {
            let color = if i % 2 == 0 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 255, 255])
            };
            Frame::from_parts(
                RgbaImage::from_pixel(w, h, color),
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            )
        });
        enc.encode_frames(list).unwrap();
    }
    out
}

fn encode_oversized_png_header(w: u32, h: u32) -> Vec<u8> {
    let crc = |kind: &[u8; 4], data: &[u8]| -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in kind.iter().chain(data.iter()) {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    for (kind, data) in [(b"IHDR", ihdr.as_slice()), (b"IDAT", &[0u8][..])] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc(kind, data).to_be_bytes());
    }
    out
}

#[test]
fn image_tab_fit_zoom_pan_pinch_keys_gif_and_per_tab_state() {
    let mut h = viewer(chat("in-project"));
    let large_png = encode_test_png(1200, 800, [40, 120, 220, 255]);
    let expected_large_meta =
        super::image::format_dimensions_and_size(1200, 800, large_png.len() as u64);
    std::fs::write(h.repo.join("large.png"), &large_png).unwrap();
    std::fs::write(
        h.repo.join("icon.png"),
        encode_test_png(48, 48, [220, 80, 40, 180]),
    )
    .unwrap();
    std::fs::write(h.repo.join("anim.gif"), encode_test_gif(32, 32, 3)).unwrap();

    // Large image: fits < 100%, clears stepper, shows dimensions and size in subbar.
    h.open("large.png");
    h.wait("large.png canvas rendered with measured viewport", |h| {
        h.has("IMAGE_CANVAS")
            && h.read(|v| v.image_canvas()).is_some_and(|c| {
                c.read_with(&h.visual, |c, _| {
                    c.last_image_bounds().is_some() && c.last_stepper_bounds().is_some()
                })
            })
    });
    assert!(h.read(|v| v.active_is_image_tab()));
    assert!(h.has(format!("FILE_IMAGE_META {expected_large_meta}")));

    let large_canvas = h.read(|v| v.image_canvas()).unwrap();
    let (fit_scale, img_bounds, stepper_bounds) = large_canvas.read_with(&h.visual, |c, _| {
        assert_eq!(c.image_dimensions(), (1200, 800));
        assert!(c.is_fit());
        let scale = c.effective_scale().unwrap();
        assert!(scale < 1.0 && scale > 0.0);
        (
            scale,
            c.last_image_bounds().unwrap(),
            c.last_stepper_bounds().unwrap(),
        )
    });
    assert!(
        img_bounds.bottom() <= stepper_bounds.top() + px(1.),
        "fitted image ({:?}) must stay clear of stepper ({:?})",
        img_bounds,
        stepper_bounds
    );

    // Stepper + increases zoom; percentage button resets to fit.
    h.click("IMAGE_ZOOM_IN");
    let stepped = large_canvas.read_with(&h.visual, |c, _| {
        assert!(!c.is_fit());
        c.effective_scale().unwrap()
    });
    assert!(stepped > fit_scale);
    h.click("IMAGE_ZOOM_OUT");
    large_canvas.read_with(&h.visual, |c, _| assert!(c.is_fit()));

    // Double-click toggles fit -> 100% -> fit.
    let canvas_bounds = h.visual.debug_bounds("IMAGE_CANVAS").unwrap();
    let click_pt = canvas_bounds.center();
    for click_count in [1, 2] {
        h.visual.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: click_pt,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        h.visual.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: click_pt,
            modifiers: Modifiers::default(),
            click_count,
        });
    }
    h.settle();
    large_canvas.read_with(&h.visual, |c, _| {
        assert!((c.effective_scale().unwrap() - 1.0).abs() < 0.001);
    });

    // Scrolling pans when zoomed in and clamps at the edges.
    let (max_pan_x, max_pan_y) = large_canvas.read_with(&h.visual, |c, _| c.max_pan().unwrap());
    assert!(max_pan_x > 0. || max_pan_y > 0.);
    h.visual.simulate_event(gpui::ScrollEvent {
        position: click_pt,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-50_000.), px(-50_000.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    h.settle();
    large_canvas.read_with(&h.visual, |c, _| {
        assert!((c.pan().x + max_pan_x).abs() < 0.5);
        assert!((c.pan().y + max_pan_y).abs() < 0.5);
    });

    // Clicking the percentage button returns to fit and resets pan.
    let fit_pct = format!("{}%", (1.0f32 * 100.).round() as u32);
    h.click(format!("IMAGE_ZOOM_FIT {fit_pct}"));
    large_canvas.read_with(&h.visual, |c, _| {
        assert!(c.is_fit());
        assert_eq!(c.pan(), gpui::point(0., 0.));
    });

    // ⌘+ / ⌘− zoom the image tab without changing text font size.
    let initial_font_size = h
        .store
        .read_with(&h.visual, |s, _| s.settings.files_font_size());
    h.visual.dispatch_action(crate::ZoomFileIn);
    h.settle();
    let zoomed_by_key = large_canvas.read_with(&h.visual, |c, _| c.effective_scale().unwrap());
    assert!(zoomed_by_key > fit_scale);
    assert_eq!(
        h.store
            .read_with(&h.visual, |s, _| s.settings.files_font_size()),
        initial_font_size
    );

    // Pinch zooms continuously and anchors the image pixel under the pointer.
    let anchor = gpui::point(
        canvas_bounds.origin.x + canvas_bounds.size.width * 0.25,
        canvas_bounds.origin.y + canvas_bounds.size.height * 0.25,
    );
    let before_bounds = large_canvas.read_with(&h.visual, |c, _| c.last_image_bounds().unwrap());
    let before_scale = large_canvas.read_with(&h.visual, |c, _| c.effective_scale().unwrap());
    let rel_x_before = f32::from(anchor.x - before_bounds.origin.x) / before_scale;
    let rel_y_before = f32::from(anchor.y - before_bounds.origin.y) / before_scale;
    h.visual.simulate_event(gpui::PinchEvent {
        position: anchor,
        delta: 0.5,
        modifiers: Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    h.settle();
    let after_bounds = large_canvas.read_with(&h.visual, |c, _| c.last_image_bounds().unwrap());
    let after_scale = large_canvas.read_with(&h.visual, |c, _| c.effective_scale().unwrap());
    assert!(after_scale > before_scale);
    let rel_x_after = f32::from(anchor.x - after_bounds.origin.x) / after_scale;
    let rel_y_after = f32::from(anchor.y - after_bounds.origin.y) / after_scale;
    assert!((rel_x_after - rel_x_before).abs() < 3.0);
    assert!((rel_y_after - rel_y_before).abs() < 3.0);

    // Small icon never scales above 100%; per-tab zoom stays independent across tabs.
    h.open("icon.png");
    h.wait("icon.png canvas ready", |h| {
        h.read(|v| v.active_tab()) == Some("icon.png".into())
            && h.read(|v| v.image_canvas())
                .is_some_and(|c| c.read_with(&h.visual, |c, _| c.effective_scale().is_some()))
    });
    let icon_canvas = h.read(|v| v.image_canvas()).unwrap();
    icon_canvas.read_with(&h.visual, |c, _| {
        assert_eq!(c.effective_scale(), Some(1.0));
        assert_eq!(c.fit_scale(), Some(1.0));
    });
    h.click("FILE_TAB large.png");
    large_canvas.read_with(&h.visual, |c, _| {
        assert!((c.effective_scale().unwrap() - after_scale).abs() < 0.001);
    });

    // Animated GIF decodes with multiple frames.
    h.open("anim.gif");
    h.wait("anim.gif ready", |h| {
        h.read(|v| v.active_tab()) == Some("anim.gif".into())
            && h.read(|v| v.image_canvas()).is_some()
    });
    let gif_canvas = h.read(|v| v.image_canvas()).unwrap();
    assert_eq!(gif_canvas.read_with(&h.visual, |c, _| c.frame_count()), 3);

    // Text tab keeps ⌘+ / ⌘− stepping text size.
    h.open("a.txt");
    h.wait("a.txt code view focused", |h| {
        h.read(|v| v.code_view()).is_some()
    });
    h.visual.dispatch_action(crate::ZoomFileIn);
    h.settle();
    assert_eq!(
        h.store
            .read_with(&h.visual, |s, _| s.settings.files_font_size()),
        initial_font_size + 1
    );
}

fn wait_for_os_watcher_ready(h: &mut Harness) {
    use runner_core::protocol::files::{FilesChanged, FILES_CHANGED_EVENT};
    let events = h
        .store
        .read_with(&h.visual, |store, _| store.test_core.events.clone());
    let mut sent = events.subscribe();
    let root = h.read(|view| view.root().unwrap().path.clone());
    let sentinel = h.repo.join(".watch-ready-img");
    let mut probe = 0u32;
    let mut last_probe = Instant::now() - Duration::from_secs(2);
    let mut saw_changed = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !saw_changed {
        if last_probe.elapsed() >= Duration::from_secs(1) {
            probe += 1;
            std::fs::write(&sentinel, format!("ready-{probe}\n")).unwrap();
            last_probe = Instant::now();
        }
        h.visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|c| {
                        runner_core::app_paths::same_checkout_path(&c.root, &root)
                            && (c.paths.iter().any(|p| p == ".watch-ready-img")
                                || (c.paths.is_empty() && c.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !saw_changed {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(saw_changed, "OS watcher sentinel readiness");
    let _ = std::fs::remove_file(&sentinel);
    h.settle();
}

#[test]
fn image_tab_reloads_on_same_size_handles_states_and_releases_atlas_textures() {
    let mut h = viewer(chat("in-project"));
    wait_for_os_watcher_ready(&mut h);
    let (png_v1, png_v2) =
        encode_test_png_pair_same_size(200, 100, [255, 0, 0, 255], [0, 255, 0, 255]);
    let png_resized = encode_test_png(100, 200, [0, 0, 255, 255]);
    std::fs::write(h.repo.join("shot.png"), &png_v1).unwrap();
    std::fs::write(
        h.repo.join("giant_dims.png"),
        encode_oversized_png_header(16_385, 100),
    )
    .unwrap();
    std::fs::write(
        h.repo.join("pointer.png"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:abcdef\nsize 12345\n",
    )
    .unwrap();
    let mut over_10mb = b"\x89PNG\r\n\x1a\n\x00".to_vec();
    over_10mb.resize(
        (runner_core::protocol::files::MAX_READ_BYTES as usize) + 64,
        0x42,
    );
    std::fs::write(h.repo.join("huge.png"), &over_10mb).unwrap();

    h.open("shot.png");
    h.wait("shot.png rendered and uploaded to atlas", |h| {
        h.read(|v| v.image_canvas()).is_some_and(|c| {
            let imgs = c.read_with(&h.visual, |c, _| c.render_images());
            c.read_with(&h.visual, |c, _| c.last_image_bounds().is_some())
                && h.visual
                    .update(|window, _| imgs.iter().any(|img| window.has_image_atlas_entry(img)))
        })
    });

    let canvas = h.read(|v| v.image_canvas()).unwrap();
    let v1_images = canvas.read_with(&h.visual, |c, _| c.render_images());
    let v1_id = v1_images[0].id;

    // Zoom in and pan before overwriting with same-size, same-dimension pixels.
    canvas.update(&mut h.visual, |c, cx| {
        c.step_zoom(true, cx);
        c.step_zoom(true, cx);
        c.step_zoom(true, cx);
        c.step_zoom(true, cx);
        c.pan_by(-20., -10., cx);
    });
    h.settle();
    let saved_scale = canvas.read_with(&h.visual, |c, _| c.effective_scale().unwrap());
    let saved_pan = canvas.read_with(&h.visual, |c, _| c.pan());
    assert!(saved_scale > 1.0);

    // Overwrite with DIFFERENT pixels at the EXACT same byte length and dimensions.
    std::fs::write(h.repo.join("shot.png"), &png_v2).unwrap();
    h.wait(
        "same-size regeneration reloads and releases old atlas textures",
        |h| {
            let new_id = canvas.read_with(&h.visual, |c, _| c.render_images()[0].id);
            let old_dropped = h.visual.update(|window, _| {
                v1_images
                    .iter()
                    .all(|img| !window.has_image_atlas_entry(img))
            });
            new_id != v1_id && old_dropped
        },
    );
    // Zoom and pan survived same-dimension reload.
    canvas.read_with(&h.visual, |c, _| {
        assert!((c.effective_scale().unwrap() - saved_scale).abs() < 0.001);
        assert_eq!(c.pan(), saved_pan);
    });

    // Overwrite with different dimensions: zoom resets to fit.
    std::fs::write(h.repo.join("shot.png"), &png_resized).unwrap();
    h.wait("dimension change resets to fit", |h| {
        canvas.read_with(&h.visual, |c, _| {
            c.image_dimensions() == (100, 200) && c.is_fit()
        })
    });

    // Truncate -> damaged placeholder; repair -> recovers back to canvas.
    std::fs::write(h.repo.join("shot.png"), b"\x89PNG\r\n\x1a\n\x00broken").unwrap();
    h.wait("damaged image shows decode error placeholder", |h| {
        h.has("FILE_IMAGE_FAILED")
    });
    std::fs::write(h.repo.join("shot.png"), &png_v1).unwrap();
    h.wait("repaired image recovers to canvas", |h| {
        h.read(|v| v.image_canvas()).is_some()
    });

    // Delete while open -> dimmed last image under FILE_DELETED banner.
    let before_close_images = h
        .read(|v| v.image_canvas())
        .unwrap()
        .read_with(&h.visual, |c, _| c.render_images());
    std::fs::remove_file(h.repo.join("shot.png")).unwrap();
    h.wait("deleted image stays dimmed under banner", |h| {
        h.has("FILE_DELETED")
            && h.read(|v| v.image_canvas())
                .is_some_and(|c| c.read_with(&h.visual, |c, _| c.is_deleted()))
    });

    // Closing the tab releases its textures from GPUI's sprite atlas.
    h.click("FILE_TAB_CLOSE shot.png");
    h.wait("closing image tab drops atlas textures", |h| {
        h.visual.update(|window, _| {
            before_close_images
                .iter()
                .all(|img| !window.has_image_atlas_entry(img))
        })
    });

    // Over 10 MB -> FILE_TOO_LARGE placeholder.
    h.open("huge.png");
    h.wait("over-10-MB image shows FILE_TOO_LARGE", |h| {
        h.has("FILE_TOO_LARGE")
    });

    // Too many pixels -> FILE_IMAGE_TOO_LARGE header-only rejection with dimensions.
    h.open("giant_dims.png");
    h.wait("oversized header shows FILE_IMAGE_TOO_LARGE", |h| {
        h.has("FILE_IMAGE_TOO_LARGE")
    });

    // Text file named `.png` (e.g. Git LFS pointer) keeps CodeView and Code | Diff.
    h.open("pointer.png");
    h.wait("text file named .png opens as CodeView", |h| {
        h.read(|v| v.code_view()).is_some()
    });
    assert!(!h.read(|v| v.active_is_image_tab()));
}

#[test]
fn svg_tab_renders_zooms_sharply_switches_on_find_and_handles_broken_svg() {
    let mut h = viewer(chat("in-project"));
    wait_for_os_watcher_ready(&mut h);
    // Even if Markdown is configured to open as Source, SVG always opens Rendered.
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |s| {
                s.markdown_open_as = crate::app_settings::MarkdownOpenAs::Source;
                true
            },
            false,
            cx,
        );
    });
    let valid_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60" fill="#38bdf8"/></svg>"##;
    std::fs::write(h.repo.join("mark.svg"), valid_svg).unwrap();
    std::fs::write(h.repo.join("broken.svg"), b"<svg><unclosed").unwrap();

    h.open("mark.svg");
    h.wait("mark.svg opens Rendered with dimensions", |h| {
        h.has("IMAGE_CANVAS")
            && h.has("FILE_MARKDOWN_SOURCE")
            && h.read(|v| v.image_canvas())
                .is_some_and(|c| c.read_with(&h.visual, |c, _| c.last_image_bounds().is_some()))
    });
    assert!(h.read(|v| v.active_is_image_tab()));
    let expected_svg_meta =
        super::image::format_dimensions_and_size(120, 60, valid_svg.len() as u64);
    assert!(h.has(format!("FILE_IMAGE_META {expected_svg_meta}")));

    // Focus the canvas so viewer shortcuts (`⌘+`, `⌘F`) target the active tab.
    h.click("IMAGE_CANVAS");

    // Zooming an SVG re-rasterizes sharply in the background to match drawn device pixels.
    let svg_canvas = h.read(|v| v.image_canvas()).unwrap();
    for _ in 0..5 {
        h.visual.dispatch_action(crate::ZoomFileIn);
    }
    h.wait("SVG re-rasterizes sharply at zoomed size", |h| {
        svg_canvas.read_with(&h.visual, |c, _| {
            c.last_level_size().is_some_and(|(w, _)| w > 240)
        })
    });

    // ⌘F switches SVG from Rendered to Source and opens the find bar.
    h.visual.dispatch_action(crate::FindInFile);
    h.wait("FindInFile switches SVG to Source with find bar", |h| {
        h.read(|v| v.code_view()).is_some() && h.has("FILE_FIND_BAR")
    });

    // In SVG Source, ⌘+ steps text font size rather than image zoom.
    let font_before = h
        .store
        .read_with(&h.visual, |s, _| s.settings.files_font_size());
    h.visual.dispatch_action(crate::ZoomFileIn);
    h.settle();
    assert_eq!(
        h.store
            .read_with(&h.visual, |s, _| s.settings.files_font_size()),
        font_before + 1
    );

    // Broken SVG opens on Source with no Rendered toggle, then flips to Rendered when repaired.
    h.open("broken.svg");
    h.wait("broken.svg opens directly on Source", |h| {
        h.read(|v| v.active_tab()) == Some("broken.svg".into())
            && h.read(|v| v.code_view()).is_some()
    });
    assert!(!h.has("FILE_MARKDOWN_SOURCE"));

    std::fs::write(h.repo.join("broken.svg"), valid_svg).unwrap();
    h.wait("repaired broken.svg switches to Rendered", |h| {
        h.read(|v| v.image_canvas()).is_some() && h.has("FILE_MARKDOWN_SOURCE")
    });

    // Oversized SVG (> 16384 px) shows TooManyPixels placeholder while keeping Source toggle;
    // deleting it omits the no-op Open in button under the deletion banner.
    let huge_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20000" height="100"><rect width="20000" height="100" fill="#f00"/></svg>"##;
    std::fs::write(h.repo.join("huge_dims.svg"), huge_svg).unwrap();
    h.open("huge_dims.svg");
    h.wait(
        "oversized SVG shows FILE_IMAGE_TOO_LARGE with Source toggle",
        |h| {
            h.has("FILE_IMAGE_TOO_LARGE")
                && h.has("FILE_MARKDOWN_SOURCE")
                && h.has("FILE_OPEN_LARGE")
        },
    );
    h.click("FILE_MD_SOURCE");
    h.wait("oversized SVG toggles cleanly to Source code view", |h| {
        h.read(|v| v.code_view()).is_some()
    });
    h.click("FILE_MD_RENDERED");
    h.wait("oversized SVG returns to Rendered placeholder", |h| {
        h.has("FILE_IMAGE_TOO_LARGE")
    });
    std::fs::remove_file(h.repo.join("huge_dims.svg")).unwrap();
    h.wait(
        "deleted oversized SVG hides Open in button under banner",
        |h| h.has("FILE_DELETED") && h.has("FILE_IMAGE_TOO_LARGE") && !h.has("FILE_OPEN_LARGE"),
    );
}

#[test]
fn outside_tab_reads_reloads_shows_full_folder_has_no_diff_even_in_git_and_clears_tree_selection() {
    let mut h = viewer(chat("in-project"));
    // Create a second dirty git repo outside the Files root.
    let other_repo = h.temp.path().join("other-repo");
    std::fs::create_dir_all(&other_repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&other_repo)
            .status()
            .unwrap()
            .success());
    }
    let outside_file = other_repo.join("report.txt");
    std::fs::write(&outside_file, "initial line\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "report.txt"])
        .current_dir(&other_repo)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&other_repo)
        .status()
        .unwrap()
        .success());
    // Modify the committed file so the second repo has an uncommitted git diff.
    std::fs::write(&outside_file, "v1 outside\n").unwrap();

    let canonical =
        runner_core::app_paths::normalize_checkout_path(&outside_file.canonicalize().unwrap());
    let expected_tab = canonical.to_string_lossy().into_owned();
    let expected_folder = crate::text_util::abbreviate_home(crate::text_util::HomePath::Native(
        canonical.parent().unwrap(),
        h.store
            .read_with(&h.visual, |store, _| store.home_dir.clone())
            .as_deref(),
    ));

    // Open an in-root file first so the Files tree has an active selection.
    std::fs::write(h.repo.join("a.txt"), "first\nsecond\n").unwrap();
    h.open("a.txt");
    h.wait("in-root a.txt", |h| {
        h.read(|v| v.active_tab()) == Some("a.txt".into()) && h.has("FILE_CODE")
    });
    // Clicking the in-root file by absolute path focuses its root tab at the
    // cited line and never adds an outside tab.
    let view = h.view();
    h.click_link(&view, link(h.repo.join("a.txt"), Some(2)));
    h.wait("in-root click scrolled to line 2", |h| {
        h.read(|v| v.code_view()).is_some_and(|code| {
            code.read_with(&h.visual, |code, _| code.selected_text()) == Some("second".into())
        })
    });
    assert_eq!(h.read(|v| v.open_tabs()), ["a.txt"]);

    // Clicking the file in the second git repo opens an outside tab beside the project tree.
    h.click_link(&view, link(outside_file.clone(), None));
    h.wait("outside tab loaded", |h| {
        h.read(|v| v.active_tab()) == Some(expected_tab.clone())
            && h.has("FILE_CODE")
            && h.line(0) == "v1 outside"
    });
    assert_eq!(h.read(|v| v.open_tabs()), ["a.txt", expected_tab.as_str()]);
    assert!(
        h.has(format!("FILE_SUBBAR_FOLDER {expected_folder}")),
        "subbar should display the full ~-shortened folder: {expected_folder}"
    );
    assert!(
        !h.has("VIEWER_MODE_SWITCH"),
        "outside tab must not offer Code | Diff even when its own folder is a dirty git repo"
    );
    assert!(
        h.read(|v| v.selected()).is_none(),
        "Files tree selection is cleared while an outside tab is active"
    );

    // Editing the outside file on disk reloads via IGNORED_REFRESH without a watcher.
    std::fs::write(&outside_file, "v2 reloaded\n").unwrap();
    h.wait("outside tab reloads on tick", |h| {
        tick(h);
        h.line(0) == "v2 reloaded"
    });

    // Deleting the outside file marks it deleted; recreating restores it.
    std::fs::remove_file(&outside_file).unwrap();
    h.wait("outside tab marked deleted", |h| {
        tick(h);
        h.has("FILE_DELETED")
    });
    std::fs::write(&outside_file, "v3 restored\n").unwrap();
    h.wait("outside tab restored", |h| {
        tick(h);
        !h.has("FILE_DELETED") && h.line(0) == "v3 restored"
    });
}

#[test]
fn outside_tab_promotes_to_root_tab_when_files_root_moves_to_its_repo() {
    let mut h = viewer(chat("in-project"));
    let other_repo = h.temp.path().join("other-repo");
    std::fs::create_dir_all(&other_repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&other_repo)
            .status()
            .unwrap()
            .success());
    }
    let outside_file = other_repo.join("report.txt");
    std::fs::write(&outside_file, "initial\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "report.txt"])
        .current_dir(&other_repo)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&other_repo)
        .status()
        .unwrap()
        .success());
    std::fs::write(&outside_file, "line1\nline2\n").unwrap();

    let canonical =
        runner_core::app_paths::normalize_checkout_path(&outside_file.canonicalize().unwrap());
    let expected_outside = canonical.to_string_lossy().into_owned();

    let view = h.view();
    h.click_link(&view, link(outside_file.clone(), None));
    h.wait("outside tab opened before root switch", |h| {
        h.read(|v| v.active_tab()) == Some(expected_outside.clone())
            && h.has("FILE_CODE")
            && h.line(0) == "line1"
    });
    assert!(!h.has("VIEWER_MODE_SWITCH"));
    assert!(h.read(|v| v.selected()).is_none());

    // Choose the sibling repo as the Files root: the outside tab promotes in
    // place to the root-relative tab, tree selection follows, and Diff enables.
    view.update(&mut h.visual, |v, cx| {
        v.set_root(Some(other_repo.clone()), cx);
    });
    h.wait(
        "outside tab promoted to root tab with Diff and tree selection",
        |h| {
            h.read(|v| v.open_tabs()) == ["report.txt"]
                && h.read(|v| v.active_tab()) == Some("report.txt".into())
                && h.read(|v| v.selected()) == Some("report.txt".into())
                && h.has("VIEWER_MODE_SWITCH")
        },
    );

    // Clicking the same file again focuses the promoted root tab at line 2 with no duplicate.
    h.click_link(&view, link(outside_file, Some(2)));
    h.wait("promoted root tab scrolled to line 2", |h| {
        h.read(|v| v.code_view()).is_some_and(|code| {
            code.read_with(&h.visual, |code, _| code.selected_text()) == Some("line2".into())
        })
    });
    assert_eq!(h.read(|v| v.open_tabs()), ["report.txt"]);

    // Deleted outside leaf still promotes when its folder becomes the Files root,
    // so recreating and opening it from the tree reuses the single root tab.
    let third_dir = h.temp.path().join("third-folder");
    std::fs::create_dir_all(&third_dir).unwrap();
    let fleeting = third_dir.join("notes.txt");
    std::fs::write(&fleeting, "before delete\n").unwrap();
    let canonical_fleeting =
        runner_core::app_paths::normalize_checkout_path(&fleeting.canonicalize().unwrap());
    let expected_fleeting_outside = canonical_fleeting.to_string_lossy().into_owned();

    h.click_link(&view, link(fleeting.clone(), None));
    h.wait("fleeting outside tab loaded", |h| {
        h.read(|v| v.active_tab()) == Some(expected_fleeting_outside.clone())
            && h.has("FILE_CODE")
            && h.line(0) == "before delete"
    });
    std::fs::remove_file(&fleeting).unwrap();
    h.wait("fleeting outside tab marked deleted", |h| {
        tick(h);
        h.has("FILE_DELETED")
    });

    // Switch Files root while the leaf is still missing on disk: the outside tab
    // promotes to "notes.txt" using its canonical key.
    view.update(&mut h.visual, |v, cx| {
        v.set_root(Some(third_dir.clone()), cx);
    });
    h.wait("deleted outside tab promoted to root tab", |h| {
        h.read(|v| v.open_tabs()) == ["notes.txt"]
            && h.read(|v| v.active_tab()) == Some("notes.txt".into())
            && h.has("FILE_DELETED")
    });

    // Recreate the file and open it from the tree: restores the single root tab
    // without creating a duplicate tab.
    std::fs::write(&fleeting, "recreated content\n").unwrap();
    h.open("notes.txt");
    h.wait("recreated file restored in promoted root tab", |h| {
        h.read(|v| v.open_tabs()) == ["notes.txt"]
            && h.read(|v| v.active_tab()) == Some("notes.txt".into())
            && !h.has("FILE_DELETED")
            && h.line(0) == "recreated content"
    });
    assert_eq!(h.read(|v| v.open_tabs()), ["notes.txt"]);
}

#[test]
fn terminal_link_handles_executables_safely_and_sniffs_unknown_binary_with_editor() {
    use crate::app_settings::{FileLinkEditor, FileLinkOpenIn};
    use crate::file_links::{FileLinkDecision, FileLinkLaunch, LAUNCHED};

    let mut h = viewer(chat("in-project"));
    let scratch = h.temp.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let exe = scratch.join("setup.exe");
    let msi = scratch.join("installer.msi");
    let bin_unknown = scratch.join("dump.dat");
    let text_unknown = scratch.join("notes.dat");
    std::fs::write(&exe, b"MZ\0\0inert").unwrap();
    std::fs::write(&msi, b"\xD0\xCF\x11\xE0\0inert").unwrap();
    std::fs::write(&bin_unknown, b"\x89BIN\0\x01\x02").unwrap();
    std::fs::write(&text_unknown, "plain text unknown ext\n").unwrap();

    let view = h.view();
    let launches = || LAUNCHED.with(|l| l.borrow().clone());

    // Under Runner preview, inert .exe and .msi open the safe cannot-preview
    // placeholder tab without launching an OS association.
    LAUNCHED.with(|l| l.borrow_mut().clear());
    let shown = h.click_link(&view, link(exe.clone(), None));
    h.wait("exe opens safe binary placeholder", |h| {
        h.has("FILE_BINARY") && h.has("FILE_STATE_BODY_TEXT setup.exe is an executable, 9 B.")
    });
    assert_eq!(shown.get(), 1);
    assert!(launches().is_empty());

    let shown = h.click_link(&view, link(msi.clone(), None));
    h.wait("msi opens safe binary placeholder", |h| {
        h.has("FILE_BINARY") && h.has("FILE_STATE_BODY_TEXT installer.msi is an installer, 10 B.")
    });
    assert_eq!(shown.get(), 1);
    assert!(launches().is_empty());

    // With Open file links in = Editor and Editor = Zed:
    // - hover on unknown-extension dump.dat keeps the extension-based Editor hint;
    // - clicking binary dump.dat sniffs off-thread and routes to DefaultApp (not Zed);
    // - clicking text notes.dat and inert setup.exe route to Zed.
    h.store.update(&mut h.visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_link_open_in = FileLinkOpenIn::Editor;
                settings.file_link_editor = FileLinkEditor::Zed;
                true
            },
            false,
            cx,
        );
    });
    let hover = view.update(&mut h.visual, |v, cx| {
        v.link_decision(
            &bin_unknown,
            std::time::Instant::now(),
            std::rc::Rc::new(|_| {}),
            cx,
        )
    });
    assert_eq!(hover, Some(FileLinkDecision::Editor));

    LAUNCHED.with(|l| l.borrow_mut().clear());
    h.click_link(&view, link(bin_unknown.clone(), None));
    h.wait("unknown binary under Editor launches DefaultApp", |_| {
        !launches().is_empty()
    });
    assert_eq!(
        launches(),
        [(FileLinkLaunch::DefaultApp, link(bin_unknown, None))]
    );

    LAUNCHED.with(|l| l.borrow_mut().clear());
    h.click_link(&view, link(text_unknown.clone(), None));
    h.wait("unknown text under Editor launches Zed", |_| {
        !launches().is_empty()
    });
    assert_eq!(
        launches(),
        [(
            FileLinkLaunch::Editor(FileLinkEditor::Zed),
            link(text_unknown, None)
        )]
    );

    LAUNCHED.with(|l| l.borrow_mut().clear());
    h.click_link(&view, link(exe.clone(), None));
    h.wait("exe under Editor=Zed launches Zed", |_| {
        !launches().is_empty()
    });
    assert_eq!(
        launches(),
        [(FileLinkLaunch::Editor(FileLinkEditor::Zed), link(exe, None))]
    );
}

#[test]
fn terminal_link_routes_by_file_type_including_html_binary_unknown_sniff_and_over_10_mb() {
    use crate::file_links::{FileLinkLaunch, LAUNCHED};

    let mut h = viewer(chat("in-project"));
    let scratch = h.temp.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let html = scratch.join("index.html");
    let pdf = scratch.join("spec.pdf");
    let bin_unknown = scratch.join("dump.dat");
    let text_unknown = scratch.join("notes.dat");
    let huge = scratch.join("huge.log");
    std::fs::write(&html, "<h1>hi</h1>\n").unwrap();
    std::fs::write(&pdf, b"%PDF-1.4\n\0\x01").unwrap();
    std::fs::write(&bin_unknown, b"\x89BIN\0\x01\x02").unwrap();
    std::fs::write(&text_unknown, "plain text unknown ext\n").unwrap();
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(runner_core::protocol::files::MAX_READ_BYTES + 1)
        .unwrap();

    let view = h.view();
    let launches = || LAUNCHED.with(|l| l.borrow().clone());

    // HTML -> default browser, no tab.
    LAUNCHED.with(|l| l.borrow_mut().clear());
    let shown = h.click_link(&view, link(html.clone(), None));
    h.wait("html browser launch", |_| !launches().is_empty());
    assert_eq!(launches(), [(FileLinkLaunch::Browser, link(html, None))]);
    assert_eq!(shown.get(), 0);
    assert!(h.read(|v| v.open_tabs()).is_empty());

    // PDF -> default app, no tab.
    LAUNCHED.with(|l| l.borrow_mut().clear());
    let shown = h.click_link(&view, link(pdf.clone(), None));
    h.wait("pdf default-app launch", |_| !launches().is_empty());
    assert_eq!(launches(), [(FileLinkLaunch::DefaultApp, link(pdf, None))]);
    assert_eq!(shown.get(), 0);
    assert!(h.read(|v| v.open_tabs()).is_empty());

    // Unknown extension with binary content -> sniffed off UI thread -> default app, no tab.
    LAUNCHED.with(|l| l.borrow_mut().clear());
    let shown = h.click_link(&view, link(bin_unknown.clone(), None));
    h.wait("unknown binary default-app launch", |_| {
        !launches().is_empty()
    });
    assert_eq!(
        launches(),
        [(FileLinkLaunch::DefaultApp, link(bin_unknown, None))]
    );
    assert_eq!(shown.get(), 0);
    assert!(h.read(|v| v.open_tabs()).is_empty());

    // Text over 10 MB -> Editor, no tab.
    LAUNCHED.with(|l| l.borrow_mut().clear());
    let shown = h.click_link(&view, link(huge.clone(), None));
    h.wait("over-10MB editor launch", |_| !launches().is_empty());
    assert!(
        matches!(launches().as_slice(), [(FileLinkLaunch::Editor(_), target)] if target == &link(huge, None))
    );
    assert_eq!(shown.get(), 0);
    assert!(h.read(|v| v.open_tabs()).is_empty());

    // Unknown extension with UTF-8 text -> opens preview tab.
    let expected_tab =
        runner_core::app_paths::normalize_checkout_path(&text_unknown.canonicalize().unwrap())
            .to_string_lossy()
            .into_owned();
    LAUNCHED.with(|l| l.borrow_mut().clear());
    let shown = h.click_link(&view, link(text_unknown, None));
    h.wait("unknown text opens preview", |h| {
        h.read(|v| v.active_tab()) == Some(expected_tab.clone())
            && h.has("FILE_CODE")
            && h.line(0) == "plain text unknown ext"
    });
    assert!(launches().is_empty());
    assert_eq!(shown.get(), 1);
}

#[test]
fn binary_and_large_placeholders_show_kind_and_reason_in_both_locales() {
    use crate::i18n::{testing::with_locale, Locale};
    use gpui::AssetSource as _;

    assert!(
        crate::assets::Assets.load("eye-off.svg").unwrap().is_some(),
        "eye-off.svg asset must be registered"
    );

    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let mut h = viewer(chat("in-project"));
            std::fs::write(h.repo.join("spec.pdf"), b"%PDF-1.4\0\x01").unwrap();
            std::fs::write(h.repo.join("bundle.zip"), b"PK\x03\x04\0\x01").unwrap();
            std::fs::write(h.repo.join("dump.dat"), b"RAW\0\x01\x02").unwrap();
            std::fs::File::create(h.repo.join("events.ndjson"))
                .unwrap()
                .set_len(runner_core::protocol::files::MAX_READ_BYTES + 1)
                .unwrap();

            let (
                bin_title,
                bin_hint,
                pdf_body,
                zip_body,
                dat_body,
                large_title,
                large_body,
                large_hint,
            ) = match locale {
                Locale::English => (
                    "No preview for this file",
                    "Runner previews text, code, Markdown and images.",
                    "spec.pdf is a PDF document, 10 B.",
                    "bundle.zip is a ZIP archive, 6 B.",
                    "dump.dat is a binary file, 6 B.",
                    "Too large to preview",
                    "events.ndjson is 10 MB.",
                    "Runner previews files up to 10 MB.",
                ),
                Locale::SimplifiedChinese => (
                    "无法预览此文件",
                    "Runner 支持预览文本、代码、Markdown 和图片。",
                    "spec.pdf 是PDF 文档，10 B。",
                    "bundle.zip 是ZIP 压缩包，6 B。",
                    "dump.dat 是二进制文件，6 B。",
                    "文件过大，无法预览",
                    "events.ndjson 大小为 10 MB。",
                    "Runner 支持预览不超过 10 MB 的文件。",
                ),
            };

            for (file, body) in [
                ("spec.pdf", pdf_body),
                ("bundle.zip", zip_body),
                ("dump.dat", dat_body),
            ] {
                h.open(file);
                h.wait("binary placeholder", |h| {
                    h.has("FILE_BINARY")
                        && h.has(format!("FILE_STATE_TITLE_TEXT {bin_title}"))
                        && h.has(format!("FILE_STATE_BODY_TEXT {body}"))
                        && h.has(format!("FILE_STATE_HINT_TEXT {bin_hint}"))
                        && h.has("FILE_OPEN_DEFAULT")
                });
            }

            h.open("events.ndjson");
            h.wait("large placeholder", |h| {
                h.has("FILE_TOO_LARGE")
                    && h.has(format!("FILE_STATE_TITLE_TEXT {large_title}"))
                    && h.has(format!("FILE_STATE_BODY_TEXT {large_body}"))
                    && h.has(format!("FILE_STATE_HINT_TEXT {large_hint}"))
                    && h.has("FILE_OPEN_LARGE")
            });
        });
    }
}

#[test]
fn nul_free_and_large_known_binary_files_show_binary_placeholder_from_tree_and_finder() {
    let mut h = viewer(chat("in-project"));
    let ascii_pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
    let comment_pdf = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
    std::fs::write(h.repo.join("ascii.pdf"), ascii_pdf).unwrap();
    std::fs::write(h.repo.join("comment.pdf"), comment_pdf).unwrap();
    std::fs::File::create(h.repo.join("huge.pdf"))
        .unwrap()
        .set_len(runner_core::protocol::files::MAX_READ_BYTES + 1)
        .unwrap();
    std::fs::write(h.repo.join("build.command"), "#!/bin/sh\necho ok\n").unwrap();

    // 1. ASCII-only NUL-free PDF opened from the tree shows the binary placeholder.
    let ascii_body = format!(
        "FILE_STATE_BODY_TEXT ascii.pdf is a PDF document, {} B.",
        ascii_pdf.len()
    );
    h.open("ascii.pdf");
    h.wait("ASCII-only PDF shows binary placeholder", |h| {
        h.has("FILE_BINARY")
            && !h.has("FILE_CODE")
            && h.has("FILE_STATE_TITLE_TEXT No preview for this file")
            && h.has(ascii_body.as_str())
            && h.has("FILE_OPEN_DEFAULT")
    });

    // 2. Non-ASCII-header NUL-free PDF opened from the finder shows the binary placeholder.
    let comment_body = format!(
        "FILE_STATE_BODY_TEXT comment.pdf is a PDF document, {} B.",
        comment_pdf.len()
    );
    h.click("FILES_SEARCH");
    h.wait("finder index loaded", |h| h.has("FILES_FINDER_ITEM 0"));
    h.visual.simulate_keystrokes("comment.pdf");
    h.wait("finder matches comment.pdf", |h| {
        h.read(|view| {
            view.finder
                .as_ref()
                .is_some_and(|finder| finder.path_at(0) == Some("comment.pdf"))
        })
    });
    h.visual.simulate_keystrokes("enter");
    h.wait("finder PDF shows binary placeholder", |h| {
        h.has("FILE_BINARY")
            && !h.has("FILE_CODE")
            && h.has("FILE_STATE_TITLE_TEXT No preview for this file")
            && h.has(comment_body.as_str())
            && h.has("FILE_OPEN_DEFAULT")
    });

    // 3. Over-10 MB known binary file shows the binary placeholder (not TooLarge).
    h.open("huge.pdf");
    h.wait("large PDF shows binary placeholder", |h| {
        h.has("FILE_BINARY")
            && !h.has("FILE_TOO_LARGE")
            && !h.has("FILE_CODE")
            && h.has("FILE_STATE_TITLE_TEXT No preview for this file")
            && h.has("FILE_STATE_BODY_TEXT huge.pdf is a PDF document, 10 MB.")
            && h.has("FILE_OPEN_DEFAULT")
    });

    // 4. Text script under Executable kind remains inspectable as code.
    h.open("build.command");
    h.wait("text .command script opens as code", |h| {
        h.has("FILE_CODE") && !h.has("FILE_BINARY")
    });

    // 5. Gitignored NUL-free PDF captures a usable stamp on initial read, keeps it on an
    //    unchanged refresh, and updates the cached stamp on a same-size rewrite.
    std::fs::create_dir_all(h.repo.join("target")).unwrap();
    let pdf_v1 = b"%PDF-1.4\n1 0 obj\n(v1)\nendobj\n%%EOF\n";
    let pdf_v2 = b"%PDF-1.4\n1 0 obj\n(v2)\nendobj\n%%EOF\n";
    assert_eq!(pdf_v1.len(), pdf_v2.len());
    let ignored_path = h.repo.join("target/ignored.pdf");
    std::fs::write(&ignored_path, pdf_v1).unwrap();
    let t1 = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&ignored_path)
        .unwrap()
        .set_modified(t1)
        .unwrap();
    h.wait("ignored.pdf is marked ignored in git status", |h| {
        h.read(|view| {
            view.git_status()
                .is_some_and(|status| status.is_ignored("target/ignored.pdf"))
        })
    });

    h.open("target/ignored.pdf");
    let ignored_body = format!(
        "FILE_STATE_BODY_TEXT ignored.pdf is a PDF document, {} B.",
        pdf_v1.len()
    );
    let viewer_entity = h.read(|view| view.viewer.clone());
    h.wait("ignored NUL-free PDF opens with usable stamp", |h| {
        h.has("FILE_BINARY")
            && h.has(ignored_body.as_str())
            && viewer_entity
                .read_with(&h.visual, |viewer, _| {
                    viewer.doc_stamp("target/ignored.pdf")
                })
                .is_some_and(|(size, modified)| size == pdf_v1.len() as u64 && modified.is_some())
    });
    let initial_stamp = viewer_entity
        .read_with(&h.visual, |viewer, _| {
            viewer.doc_stamp("target/ignored.pdf")
        })
        .unwrap();

    // Unchanged refresh completes cleanly and keeps the same stamp.
    tick(&mut h);
    h.wait("unchanged ignored PDF refresh finishes", |h| {
        !viewer_entity.read_with(&h.visual, |viewer, _| viewer.reading("target/ignored.pdf"))
    });
    assert_eq!(
        viewer_entity.read_with(&h.visual, |viewer, _| {
            viewer.doc_stamp("target/ignored.pdf")
        }),
        Some(initial_stamp),
    );

    // Same-size rewrite with a newer mtime updates the cached stamp even though size is unchanged.
    std::fs::write(&ignored_path, pdf_v2).unwrap();
    let t2 = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&ignored_path)
        .unwrap()
        .set_modified(t2)
        .unwrap();
    h.wait("same-size rewrite updates ignored PDF cached stamp", |h| {
        tick(h);
        !viewer_entity.read_with(&h.visual, |viewer, _| viewer.reading("target/ignored.pdf"))
            && viewer_entity
                .read_with(&h.visual, |viewer, _| {
                    viewer.doc_stamp("target/ignored.pdf")
                })
                .is_some_and(|stamp| stamp.0 == pdf_v2.len() as u64 && stamp.1 != initial_stamp.1)
    });
    assert!(h.has("FILE_BINARY"));
}

#[test]
fn closing_last_tab_editing_on_disk_and_reopening_from_files_sees_fresh_uncommitted_diff_and_hunks()
{
    let mut h = viewer_after_startup_watcher(chat("in-project"));
    h.visual.simulate_resize(size(px(1000.), px(900.)));

    // 1. Open clean a.txt -> no uncommitted diff.
    h.open("a.txt");
    h.wait("clean a.txt opened", |h| {
        h.has("FILE_CODE") && h.read(|v| v.has_uncommitted_diff("a.txt") == Some(false))
    });

    // 2. Close the last tab.
    h.click("FILE_TAB_CLOSE a.txt");
    h.wait("last tab closed", |h| !h.read(|v| v.has_tabs()));

    // 3. Edit a.txt on disk while no tabs are open, wait for Files status to reflect it.
    std::fs::write(h.repo.join("a.txt"), "a\nedited while closed\n").unwrap();
    h.wait("a.txt modified in Files rail", |h| {
        h.has("FILES_LETTER a.txt")
    });

    // 4. Reopen a.txt from Files -> fresh uncommitted list, Code | Diff toggle, and hunk badge.
    h.open("a.txt");
    let viewer = h.read(|v| v.viewer.clone());
    h.wait("reopened a.txt has fresh uncommitted diff and hunks", |h| {
        h.has("FILE_CODE")
            && h.has("VIEWER_MODE_SWITCH")
            && h.has("FILE_HUNKS_BADGE")
            && viewer.read_with(&h.visual, |v, _| {
                v.has_uncommitted_diff("a.txt") == Some(true) && !v.active_hunk_lines().is_empty()
            })
    });
}

#[test]
fn opening_modified_file_from_files_runs_one_hunk_load_and_reconciles_intervening_save() {
    let mut h = harness(None);
    configure_viewer(&mut h);
    let base: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    std::fs::write(h.repo.join("one.rs"), &base).unwrap();
    std::fs::write(h.repo.join("two.rs"), &base).unwrap();
    std::fs::write(h.repo.join("three.rs"), &base).unwrap();
    git(&h.repo, &["add", "one.rs", "two.rs", "three.rs"]);
    git(&h.repo, &["commit", "-q", "-m", "hunk dedup fixtures"]);

    let edit_line_2 = |text: &str| text.replacen("line 2\n", "line 2 edited\n", 1);
    let edit_lines_2_and_28 = |text: &str| {
        text.replacen("line 2\n", "line 2 edited\n", 1)
            .replacen("line 28\n", "line 28 edited\n", 1)
    };
    std::fs::write(h.repo.join("one.rs"), edit_line_2(&base)).unwrap();
    std::fs::write(h.repo.join("two.rs"), edit_line_2(&base)).unwrap();
    std::fs::write(h.repo.join("three.rs"), edit_line_2(&base)).unwrap();

    h.visual.simulate_resize(size(px(1000.), px(900.)));
    h.show(Some(chat("in-project")));
    h.wait("modified files shown in Files", |h| {
        h.has("FILES_LETTER one.rs")
            && h.has("FILES_LETTER two.rs")
            && h.has("FILES_LETTER three.rs")
    });
    let viewer = h.read(|v| v.viewer.clone());
    // Stop real OS watches once startup settled so later writes don't race exact counts.
    h.stop_real_watches();

    // 1. Opening the very first modified file (`uncommitted_files == None`):
    //    `open_pinned_file` fetches `uncommitted_files` once, then `reconcile_diff_tabs`
    //    launches exactly 1 `load_code_hunks`.
    let hunks_before = viewer.read_with(&h.visual, |v, _| v.hunk_read_launches());
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(true);
        v.set_hold_uncommitted_lists(true);
    });
    h.open("one.rs");
    h.wait("one.rs holds uncommitted list before hunk load", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_uncommitted_lists_len() == 1)
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_uncommitted_lists(false);
        v.release_held_uncommitted_lists();
    });
    h.wait("reconcile_diff_tabs launches 1 hunk load for one.rs", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_hunks_len() == 1)
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 1
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(false);
        v.release_held_hunks();
    });
    h.wait("one.rs hunk loaded", |h| {
        viewer.read_with(&h.visual, |v, _| v.active_hunk_lines().len() == 1)
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 1
    );

    // 2. Order 1 (`uncommitted_files` already known, so `open_pinned_file` + `tab_shown` both
    //    see `has_uncommitted_diff == Some(true)`): uncommitted list finishes FIRST while hunk #1
    //    is held -> still 1 hunk load (deduped at entry of `load_code_hunks` and `reconcile_diff_tabs`).
    let hunks_before = viewer.read_with(&h.visual, |v, _| v.hunk_read_launches());
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(true);
        v.set_hold_uncommitted_lists(true);
    });
    h.open("two.rs");
    viewer.update(&mut h.visual, |v, cx| {
        v.refresh_uncommitted_paths(false, cx);
    });
    h.wait("two.rs holds 1 hunk + 1 uncommitted list", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.held_hunks_len() == 1 && v.held_uncommitted_lists_len() == 1
        })
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 1,
        "open_pinned_file -> tab_shown must not double load_code_hunks"
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_uncommitted_lists(false);
        v.release_held_uncommitted_lists();
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 1,
        "reconcile_diff_tabs must not double in-flight hunk load"
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(false);
        v.release_held_hunks();
    });
    h.wait("two.rs hunk loaded", |h| {
        viewer.read_with(&h.visual, |v, _| v.active_hunk_lines().len() == 1)
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 1
    );

    // 3. Order 2: hunk load finishes FIRST, then uncommitted list finishes -> still 1 hunk load.
    let hunks_before = viewer.read_with(&h.visual, |v, _| v.hunk_read_launches());
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(true);
        v.set_hold_uncommitted_lists(true);
    });
    h.open("three.rs");
    viewer.update(&mut h.visual, |v, cx| {
        v.refresh_uncommitted_paths(false, cx);
    });
    h.wait("three.rs holds 1 hunk + 1 list", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.held_hunks_len() == 1 && v.held_uncommitted_lists_len() == 1
        })
    });
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(false);
        v.release_held_hunks();
    });
    h.wait("three.rs hunk completes first", |h| {
        viewer.read_with(&h.visual, |v, _| v.active_hunk_lines().len() == 1)
    });
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_uncommitted_lists(false);
        v.release_held_uncommitted_lists();
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 1,
        "uncommitted list arriving after matching hunk load must not start a 2nd hunk load"
    );

    // 4. Intervening save: close one.rs (keeping two.rs open so uncommitted_files stays populated),
    //    hold hunk load while opening one.rs (reading v1: 1 hunk), then save v2 (2 hunks) and
    //    refresh uncommitted_files BEFORE releasing v1 hunk -> completion reconciles to 2 hunks!
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| v.close_tab(0, window, cx));
        })
        .unwrap();
    h.settle();
    assert!(
        !h.read(|v| v.open_tabs().contains(&"one.rs".to_owned())),
        "one.rs must be closed before reopening for intervening save test"
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(true);
    });
    h.open("one.rs");
    h.wait("v1 hunk load held for one.rs", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_hunks_len() == 1)
    });
    std::fs::write(h.repo.join("one.rs"), edit_lines_2_and_28(&base)).unwrap();
    viewer.update(&mut h.visual, |v, cx| {
        v.refresh_uncommitted_paths(false, cx);
    });
    // Wait until uncommitted_files has updated with v2's blob, then release held v1 hunk.
    let v1_blob = String::from_utf8(
        Command::new("git")
            .current_dir(&h.repo)
            .args(["hash-object", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(edit_line_2(&base).as_bytes())?;
                child.wait_with_output()
            })
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    h.wait(
        "uncommitted list applied v2 while v1 hunk still held",
        |h| {
            viewer.read_with(&h.visual, |v, _| {
                v.uncommitted_files_blob("one.rs").as_deref() != Some(v1_blob.as_str())
                    && v.uncommitted_files_blob("one.rs").is_some()
            })
        },
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(false);
        v.release_held_hunks();
    });
    h.wait("reconciled hunk load catches up to 2 hunks for v2", |h| {
        viewer.read_with(&h.visual, |v, _| v.active_hunk_lines().len() == 2)
    });
}

#[test]
fn delayed_watched_status_baseline_never_overwrites_newer_status_in_files_view_and_viewer() {
    use runner_core::protocol::files::{FileStatus, GitStatus, StatusEntry};

    // Keep the drained watcher alive across the rail's unwatch. A fresh watcher would
    // also send an initial Status through FilesHub, independently of the held reply.
    fn show_with_shared_watch(h: &mut Harness) {
        wait_for_startup_watcher(h, chat("in-project"));
        let root = h.read(|v| v.root().unwrap().path.clone());
        h.store.read_with(&h.visual, |store, _| {
            store.test_core.files.watch(0, root).unwrap()
        });
    }

    // Part A: FilesView holds baseline `files_watched_status`; manual `refresh_tree` delivers
    // newer modified status; releasing the delayed baseline must not overwrite it.
    let mut h = harness(None);
    show_with_shared_watch(&mut h);
    let view = h.view();
    let root = h.read(|v| v.root().unwrap().path.clone());

    // Hide, enable hold_watched_status, re-show so sync_watch holds the baseline reply.
    h.show(None);
    view.update(&mut h.visual, |v, _| v.set_hold_watched_status(true));
    h.show(Some(chat("in-project")));
    h.wait("FilesView baseline watched_status ready and held", |h| {
        h.read(|v| v.watched().as_ref() == Some(&root) && v.held_watched_status_ready_len() == 1)
    });

    // Only the manual refresh should report this edit.
    h.stop_real_watches();
    std::fs::write(h.repo.join("a.txt"), "a\nnewer manual status\n").unwrap();
    view.update(&mut h.visual, |v, cx| v.refresh_tree(cx));
    h.wait("manual refresh_tree applied newer status", |h| {
        h.read(|v| {
            v.git_status().is_some_and(|s| {
                s.entries
                    .iter()
                    .any(|e| e.path == "a.txt" && e.status == FileStatus::Modified)
            })
        })
    });
    let manual = h.read(|v| v.git_status().unwrap());
    view.update(&mut h.visual, |v, _| {
        v.set_hold_watched_status(false);
        assert_eq!(v.release_held_watched_status(), 1);
    });
    h.wait("FilesView baseline callback ran", |h| {
        h.read(|v| v.delivered_watched_status.is_some())
    });
    let baseline = h.read(|v| v.delivered_watched_status.clone().unwrap());
    assert!(baseline.status.entries.is_empty());
    assert_eq!(
        h.read(|v| v.git_status()),
        Some(manual.clone()),
        "delayed files_watched_status baseline must not overwrite newer manual files_status"
    );

    // Part B: UnifiedViewer owning its own watch (`rail_watches = false`) holds baseline
    // `files_watched_status`; a newer FilesEvent::Status arrives; releasing baseline keeps newer.
    // Retire the rail's Part A registration before watching the modified checkout.
    h.show(None);
    h.wait("Part A rail unwatch finished", |h| {
        view.read_with(&h.visual, |v, _| v.is_watch_settled())
    });
    show_with_shared_watch(&mut h);
    let viewer = h.read(|v| v.viewer.clone());
    h.open("a.txt");
    h.wait("tab open in viewer", |h| h.has("FILE_CODE"));
    // Collapse the Files tree rail (`tree_fits = false`) so UnifiedViewer genuinely owns its
    // own watch (`rail_watches = false`) through FilesPanel without fighting Host::render.
    viewer.update(&mut h.visual, |v, _| v.set_hold_watched_status(true));
    h.host
        .update(&mut h.visual, |host, _, cx| {
            host.tree_fits = false;
            cx.notify();
        })
        .unwrap();
    h.wait(
        "UnifiedViewer baseline watched_status ready and held",
        |h| {
            h.read(|v| v.watched().is_none())
                && viewer.read_with(&h.visual, |v, _| {
                    v.watched().as_ref() == Some(&root) && v.held_watched_status_ready_len() == 1
                })
        },
    );
    // Stop the live watch UnifiedViewer just installed before injecting synthetic marker.
    h.stop_real_watches();
    let marker = GitStatus::new(
        vec![StatusEntry {
            path: "marker_newer.txt".into(),
            status: FileStatus::Untracked,
        }],
        Vec::new(),
    );
    viewer.update(&mut h.visual, |v, cx| {
        v.on_files_event(
            &FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(marker.clone()),
                watch_id: 44,
                flush_seq: None,
                initial: false,
            },
            cx,
        );
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.git_status()),
        Some(marker.clone())
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_watched_status(false);
        assert_eq!(v.release_held_watched_status(), 1);
    });
    h.wait("UnifiedViewer baseline callback ran", |h| {
        viewer.read_with(&h.visual, |v, _| v.delivered_watched_status.is_some())
    });
    let baseline = viewer.read_with(&h.visual, |v, _| {
        v.delivered_watched_status.clone().unwrap()
    });
    assert_eq!(baseline.status, manual);
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.git_status()),
        Some(marker),
        "delayed UnifiedViewer files_watched_status baseline must not overwrite newer Status event"
    );
}

#[test]
fn files_rail_changed_and_status_coalesce_uncommitted_list_and_diff_in_both_orders() {
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    let mut h = viewer_after_startup_watcher(chat("in-project"));
    h.visual.simulate_resize(size(px(1000.), px(900.)));
    std::fs::write(h.repo.join("a.txt"), "a\nv1\n").unwrap();
    h.wait("a.txt modified", |h| h.has("FILES_LETTER a.txt"));
    h.open("a.txt");
    h.wait("a.txt open with Diff toggle", |h| {
        h.has("FILE_CODE") && h.has("VIEWER_MODE_SWITCH")
    });
    let viewer = h.read(|v| v.viewer.clone());
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| {
                v.set_active_mode(super::open_file::DocMode::Diff, window, cx);
            });
        })
        .unwrap();
    h.wait("a.txt diff loaded", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.showing_diff() && !v.is_diff_loading() && v.loaded_diff_meta().is_some()
        })
    });
    let view = h.view();
    let root = h.read(|v| v.root().unwrap().path.clone());
    // Drop all real watches held by the in-process client so FSEvents cannot interleave
    // with our synthetic paired Changed <-> Status assertions.
    h.stop_real_watches();

    // Order 1: Changed(91, Some(1)) -> delayed Status(91, Some(1)): 1 uncommitted list + 1 diff read.
    let list_before = viewer.read_with(&h.visual, |v, _| v.uncommitted_list_launches());
    let diff_before = viewer.read_with(&h.visual, |v, _| v.diff_read_launches());
    let prev_blob = viewer.read_with(&h.visual, |v, _| {
        v.loaded_diff_meta()
            .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
    });
    std::fs::write(h.repo.join("a.txt"), "a\nv2_changed_first\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: false,
                watch_id: 91,
                flush_seq: Some(1),
            }),
            cx,
        );
    });
    h.wait("Changed -> Status settles", |h| {
        viewer.read_with(&h.visual, |v, _| {
            !v.is_diff_loading()
                && v.loaded_diff_meta()
                    .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
                    != prev_blob
        })
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 91,
                flush_seq: Some(1),
                initial: false,
            },
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.uncommitted_list_launches()),
        list_before + 1
    );
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1
    );

    // Order 2: Status(91, Some(2)) -> delayed Changed(91, Some(2)): 1 uncommitted list + 1 diff read.
    let list_before = viewer.read_with(&h.visual, |v, _| v.uncommitted_list_launches());
    let diff_before = viewer.read_with(&h.visual, |v, _| v.diff_read_launches());
    let prev_blob = viewer.read_with(&h.visual, |v, _| {
        v.loaded_diff_meta()
            .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
    });
    std::fs::write(h.repo.join("a.txt"), "a\nv3_status_first\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 91,
                flush_seq: Some(2),
                initial: false,
            },
            cx,
        );
    });
    h.wait("Status -> Changed settles", |h| {
        viewer.read_with(&h.visual, |v, _| {
            !v.is_diff_loading()
                && v.loaded_diff_meta()
                    .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
                    != prev_blob
        })
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: false,
                watch_id: 91,
                flush_seq: Some(2),
            }),
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.uncommitted_list_launches()),
        list_before + 1
    );
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1
    );

    // 3. In Code mode (never visited Diff, so `doc.diff == Idle` and `load_code_hunks` runs)
    //    with an older hunk load held in flight, a genuinely later CRLF-only edit (new flush
    //    token, unchanged filtered blob) supersedes the older hunk read.
    git(&h.repo, &["config", "core.autocrlf", "true"]);
    std::fs::write(h.repo.join("crlf_code.txt"), b"one\ntwo\n").unwrap();
    git(&h.repo, &["add", "crlf_code.txt"]);
    git(&h.repo, &["commit", "-q", "-m", "add crlf_code fixture"]);
    std::fs::write(h.repo.join("crlf_code.txt"), b"one\nchanged\n").unwrap();
    h.open("crlf_code.txt");
    viewer.update(&mut h.visual, |v, cx| {
        v.refresh_uncommitted_paths(false, cx)
    });
    h.wait(
        "crlf_code.txt opened in Code mode with initial hunk loaded",
        |h| {
            viewer.read_with(&h.visual, |v, _| {
                v.active_tab().as_deref() == Some("crlf_code.txt")
                    && !v.showing_diff()
                    && v.has_uncommitted_diff("crlf_code.txt") == Some(true)
                    && !v.active_hunk_lines().is_empty()
            })
        },
    );
    let hunks_before = viewer.read_with(&h.visual, |v, _| v.hunk_read_launches());
    viewer.update(&mut h.visual, |v, _| v.set_hold_hunks(true));
    std::fs::write(h.repo.join("crlf_code.txt"), b"one\nv4_lf\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["crlf_code.txt".into()],
                root_missing: false,
                watch_id: 91,
                flush_seq: Some(3),
            }),
            cx,
        );
    });
    h.wait("LF hunk read #1 held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_hunks_len() == 1)
    });
    std::fs::write(h.repo.join("crlf_code.txt"), b"one\r\nv4_lf\r\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["crlf_code.txt".into()],
                root_missing: false,
                watch_id: 91,
                flush_seq: Some(4),
            }),
            cx,
        );
    });
    h.wait("later CRLF-only edit supersedes held hunk read #1", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_hunks_len() == 2)
    });
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()),
        hunks_before + 2
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_hunks(false);
        assert_eq!(v.release_held_hunks(), 2);
    });
    h.settle();
}

#[test]
fn files_rail_paired_changed_and_status_reloads_staged_open_untracked_diff() {
    use runner_core::protocol::files::{FileStatus, FilesChanged, GitStatus};

    let mut h = viewer_after_startup_watcher(chat("in-project"));
    h.visual.simulate_resize(size(px(1000.), px(900.)));
    std::fs::write(h.repo.join("u.rs"), "pub fn untracked() {}\n").unwrap();
    h.wait("u.rs listed as untracked", |h| h.has("FILES_LETTER u.rs"));
    h.open("u.rs");
    h.wait("u.rs open with Diff toggle", |h| {
        h.has("FILE_CODE") && h.has("VIEWER_MODE_SWITCH")
    });
    let viewer = h.read(|v| v.viewer.clone());
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| {
                v.set_active_mode(super::open_file::DocMode::Diff, window, cx);
            });
        })
        .unwrap();
    h.wait("u.rs open in Diff mode as Untracked", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.showing_diff()
                && !v.is_diff_loading()
                && v.loaded_diff_status() == Some(FileStatus::Untracked)
        })
    });
    let view = h.view();
    let root = h.read(|v| v.root().unwrap().path.clone());
    h.stop_real_watches();

    // Stage u.rs (keeps (None, same SHA) while status changes Untracked -> Added) AND edit
    // unrelated a.txt in the same paired flush (Changed lists only a.txt).
    git(&h.repo, &["add", "u.rs"]);
    std::fs::write(h.repo.join("a.txt"), "a\npaired_with_stage\n").unwrap();
    let list_before = viewer.read_with(&h.visual, |v, _| v.uncommitted_list_launches());
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: false,
                watch_id: 95,
                flush_seq: Some(1),
            }),
            cx,
        );
    });
    h.wait("u.rs diff reloads from Untracked to Added", |h| {
        viewer.read_with(&h.visual, |v, _| {
            !v.is_diff_loading() && v.loaded_diff_status() == Some(FileStatus::Added)
        })
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 95,
                flush_seq: Some(1),
                initial: false,
            },
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.uncommitted_list_launches()),
        list_before + 1,
        "paired Status must not launch a duplicate uncommitted list"
    );
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.loaded_diff_status()),
        Some(FileStatus::Added)
    );
}

#[test]
fn hidden_changes_owned_viewer_invalidates_in_flight_watched_status_baseline() {
    use runner_core::protocol::files::GitStatus;

    let mut h = harness(None);
    h.show(Some(chat("in-project")));
    h.wait("FilesView root resolved", |h| {
        h.read(|v| v.root().is_some())
    });
    let root = h.read(|v| v.root().unwrap().path.clone());
    let viewer = h.read(|v| v.viewer.clone());
    h.open("a.txt");
    h.wait("a.txt opened", |h| h.has("FILE_CODE"));
    h.stop_real_watches();

    // Put viewer in Changes-owned mode (`watched == None`, `changes_rail_shown == true`),
    // reserve a baseline seq, then hide the viewer (`watched` and `wanted` both `None`).
    let seq = viewer.update(&mut h.visual, |v, cx| {
        v.set_shown(false, false, false, cx);
        v.set_shown(true, true, true, cx);
        let seq = v
            .begin_watch_status_if_needed(&root)
            .expect("shown Changes-owned viewer must reserve baseline seq");
        v.set_shown(false, false, false, cx);
        seq
    });
    // Late baseline reply arrives while hidden -> must be ignored and keep `status_stale = true`.
    viewer.update(&mut h.visual, |v, cx| {
        v.apply_watched_status_reply(&root, seq, PreparedStatus::new(GitStatus::default()), cx);
    });
    assert!(
        viewer.read_with(&h.visual, |v, _| v.status_stale()),
        "hidden viewer must stay status_stale after delayed Changes-owned baseline reply"
    );
    // Re-showing must reserve a fresh baseline seq > old seq.
    let next_seq = viewer.update(&mut h.visual, |v, cx| {
        v.set_shown(true, true, true, cx);
        v.begin_watch_status_if_needed(&root)
    });
    assert!(
        next_seq.is_some_and(|n| n > seq),
        "re-shown viewer must request a fresh baseline after hidden invalidation"
    );
}

#[test]
fn files_rail_dedups_rapid_mode_toggles_and_code_tab_with_loaded_diff_in_both_orders() {
    use runner_core::protocol::files::{FilesChanged, GitStatus};

    let mut h = viewer_after_startup_watcher(chat("in-project"));
    h.visual.simulate_resize(size(px(1000.), px(900.)));
    std::fs::write(h.repo.join("a.txt"), "a\nv1\n").unwrap();
    h.wait("a.txt modified", |h| h.has("FILES_LETTER a.txt"));
    h.open("a.txt");
    h.wait("a.txt open in Code mode with Diff toggle", |h| {
        h.has("FILE_CODE") && h.has("VIEWER_MODE_SWITCH")
    });
    let view = h.view();
    let viewer = h.read(|v| v.viewer.clone());
    let root = h.read(|v| v.root().unwrap().path.clone());
    h.stop_real_watches();

    // 1. Rapid Diff -> Code -> Diff while diff load is still in flight launches only 1 diff read.
    let diff_before = viewer.read_with(&h.visual, |v, _| v.diff_read_launches());
    viewer.update(&mut h.visual, |v, _| v.set_hold_diffs(true));
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| {
                v.set_active_mode(super::open_file::DocMode::Diff, window, cx);
            });
        })
        .unwrap();
    h.wait("initial Diff load held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_diffs_len() == 1)
    });
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| {
                v.set_active_mode(super::open_file::DocMode::Code, window, cx);
                v.set_active_mode(super::open_file::DocMode::Diff, window, cx);
            });
        })
        .unwrap();
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()),
        diff_before + 1,
        "rapid Diff -> Code -> Diff while loading must reuse the in-flight diff read"
    );
    assert_eq!(viewer.read_with(&h.visual, |v, _| v.held_diffs_len()), 1);
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_diffs(false);
        assert_eq!(v.release_held_diffs(), 1);
    });
    h.wait("a.txt v1 diff loaded", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.showing_diff() && !v.is_diff_loading() && v.loaded_diff_meta().is_some()
        })
    });

    // Switch back to Code mode leaving `doc.diff == Loaded(v1)`.
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| {
                v.set_active_mode(super::open_file::DocMode::Code, window, cx);
            });
        })
        .unwrap();
    h.settle();
    assert!(viewer.read_with(&h.visual, |v, _| !v.showing_diff()
        && v.loaded_diff_meta().is_some()));

    // 2. Code tab with loaded Diff — Order 1: Changed(96, 10) -> Status(96, 10) while the
    //    authoritative uncommitted list is still held: delayed paired Status must NOT discard
    //    cached Diff B against stale uncommitted_files A or start a duplicate hunk read.
    let reads_before = viewer.read_with(&h.visual, |v, _| {
        v.diff_read_launches() + v.hunk_read_launches()
    });
    let v2_content = "a\nv2_code_loaded\n";
    std::fs::write(h.repo.join("a.txt"), v2_content).unwrap();
    let v2_blob = String::from_utf8(
        Command::new("git")
            .current_dir(&h.repo)
            .args(["hash-object", "a.txt"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    viewer.update(&mut h.visual, |v, _| v.set_hold_uncommitted_lists(true));
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: false,
                watch_id: 96,
                flush_seq: Some(10),
            }),
            cx,
        );
    });
    h.wait("Code tab Changed finishes diff B while list is held", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.held_uncommitted_lists_len() == 1
                && v.loaded_diff_meta()
                    .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
                    .as_deref()
                    == Some(v2_blob.as_str())
        })
    });
    // Deliver paired Status BEFORE releasing the held uncommitted list.
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 96,
                flush_seq: Some(10),
                initial: false,
            },
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v
            .loaded_diff_meta()
            .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))),
        Some(v2_blob.clone()),
        "delayed paired Status must not discard cached Diff B before the held list arrives"
    );
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()
            + v.hunk_read_launches()),
        reads_before + 1,
        "delayed paired Status must not start a duplicate read before the held list arrives"
    );
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_uncommitted_lists(false);
        assert_eq!(v.release_held_uncommitted_lists(), 1);
    });
    h.wait("authoritative uncommitted list applies v2_blob", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.uncommitted_files_blob("a.txt").as_deref() == Some(v2_blob.as_str())
        })
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v
            .loaded_diff_meta()
            .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))),
        Some(v2_blob),
        "authoritative list matching B must keep Diff B cached"
    );
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()
            + v.hunk_read_launches()),
        reads_before + 1,
        "Code tab with loaded Diff must execute only 1 read on Changed -> Status"
    );

    // 3. Code tab with loaded Diff — Order 2: Status(96, 11) -> Changed(96, 11) = 1 total read,
    //    and flipping back to Diff loads fresh v3 (not stale v2).
    let reads_before = viewer.read_with(&h.visual, |v, _| {
        v.diff_read_launches() + v.hunk_read_launches()
    });
    std::fs::write(h.repo.join("a.txt"), "a\nv3_code_status_first\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 96,
                flush_seq: Some(11),
                initial: false,
            },
            cx,
        );
    });
    h.wait("Status invalidates cached diff and fetches v3 hunks", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.loaded_diff_meta().is_none()
                && v.diff_read_launches() + v.hunk_read_launches() == reads_before + 1
                && !v.active_hunk_lines().is_empty()
        })
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: false,
                watch_id: 96,
                flush_seq: Some(11),
            }),
            cx,
        );
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()
            + v.hunk_read_launches()),
        reads_before + 1,
        "Code tab with loaded Diff must execute only 1 read on Status -> Changed"
    );
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| {
                v.set_active_mode(super::open_file::DocMode::Diff, window, cx);
            });
        })
        .unwrap();
    h.wait("switching back to Diff loads fresh v3 content", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.showing_diff()
                && !v.is_diff_loading()
                && v.tab_diff_view().is_some_and(|u| {
                    u.read_with(&h.visual, |u, _| {
                        u.new_document_text().contains("v3_code_status_first")
                    })
                })
        })
    });

    // 4. Interleaved Order 2: Status(96, 12) uncommitted list is STILL in flight when
    //    Changed(96, 12) arrives on Code tab with loaded Diff -> still only 1 total read.
    h.host
        .update(&mut h.visual, |_, window, cx| {
            viewer.update(cx, |v, cx| {
                v.set_active_mode(super::open_file::DocMode::Code, window, cx);
            });
        })
        .unwrap();
    h.settle();
    let reads_before = viewer.read_with(&h.visual, |v, _| {
        v.diff_read_launches() + v.hunk_read_launches()
    });
    let prev_blob = viewer.read_with(&h.visual, |v, _| {
        v.loaded_diff_meta()
            .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
    });
    viewer.update(&mut h.visual, |v, _| v.set_hold_uncommitted_lists(true));
    std::fs::write(h.repo.join("a.txt"), "a\nv4_interleaved\n").unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Status {
                root: root.clone(),
                status: PreparedStatus::new(GitStatus::default()),
                watch_id: 96,
                flush_seq: Some(12),
                initial: false,
            },
            cx,
        );
    });
    h.wait("Status uncommitted list held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_uncommitted_lists_len() == 1)
    });
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["a.txt".into()],
                root_missing: false,
                watch_id: 96,
                flush_seq: Some(12),
            }),
            cx,
        );
    });
    viewer.update(&mut h.visual, |v, _| {
        v.set_hold_uncommitted_lists(false);
        assert_eq!(v.release_held_uncommitted_lists(), 1);
    });
    h.wait("interleaved Status + Changed settles with fresh v4", |h| {
        viewer.read_with(&h.visual, |v, _| {
            v.loaded_diff_meta()
                .and_then(|(_, _, _, _, nb)| nb.map(str::to_owned))
                != prev_blob
        })
    });
    h.settle();
    assert_eq!(
        viewer.read_with(&h.visual, |v, _| v.diff_read_launches()
            + v.hunk_read_launches()),
        reads_before + 1,
        "interleaved Status (in-flight list) + Changed must execute only 1 diff/hunk read"
    );
}

#[test]
fn same_root_resolve_restarts_orphaned_in_flight_code_hunk_load() {
    use runner_core::protocol::files::FilesChanged;

    let mut h = viewer_after_startup_watcher(chat("in-project"));
    let base: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    std::fs::write(h.repo.join("multi.rs"), &base).unwrap();
    git(&h.repo, &["add", "multi.rs"]);
    git(&h.repo, &["commit", "-q", "-m", "add multi.rs"]);
    let one_hunk = base.replacen("line 2\n", "line 2 edited\n", 1);
    let two_hunks = one_hunk.replacen("line 28\n", "line 28 edited\n", 1);
    std::fs::write(h.repo.join("multi.rs"), &one_hunk).unwrap();
    h.wait("multi.rs modified", |h| h.has("FILES_LETTER multi.rs"));
    h.open("multi.rs");
    let view = h.view();
    let viewer = h.read(|v| v.viewer.clone());
    let root = h.read(|v| v.root().unwrap().path.clone());
    h.wait("initial 1 hunk loaded for multi.rs", |h| {
        viewer.read_with(&h.visual, |v, _| v.active_hunk_lines().len() == 1)
    });
    h.stop_real_watches();

    // Hold hunk read for 2-hunk edit, then call `viewer.resolve(cx)` which bumps `generation`
    // and drops the held hunk completion. `read_again_after_resolve` must clear `hunk_reading`
    // and restart the Code hunk load instead of leaving it permanently stuck.
    let hunks_before = viewer.read_with(&h.visual, |v, _| v.hunk_read_launches());
    viewer.update(&mut h.visual, |v, _| v.set_hold_hunks(true));
    std::fs::write(h.repo.join("multi.rs"), &two_hunks).unwrap();
    view.update(&mut h.visual, |v, cx| {
        v.receive(
            FilesEvent::Changed(FilesChanged {
                root: root.clone(),
                folders: vec![String::new()],
                paths: vec!["multi.rs".into()],
                root_missing: false,
                watch_id: 97,
                flush_seq: Some(1),
            }),
            cx,
        );
    });
    h.wait("2-hunk read #1 held", |h| {
        viewer.read_with(&h.visual, |v, _| v.held_hunks_len() == 1)
    });
    viewer.update(&mut h.visual, |v, cx| {
        v.set_hold_hunks(false);
        v.resolve(cx);
    });
    // Release the orphaned read #1 as well so no dangling task sits around.
    viewer.update(&mut h.visual, |v, _| {
        assert_eq!(v.release_held_hunks(), 1);
    });
    h.wait(
        "same-root resolve restarts orphaned hunk load to 2 hunks",
        |h| viewer.read_with(&h.visual, |v, _| v.active_hunk_lines().len() == 2),
    );
    assert!(
        viewer.read_with(&h.visual, |v, _| v.hunk_read_launches()) >= hunks_before + 2,
        "resolve() must restart the orphaned hunk load cleanly"
    );
}

#[test]
fn rendered_markdown_loads_remote_https_badges_reuses_cache_and_falls_back_on_http_and_errors() {
    use crate::ui::markdown::{
        FetchRequest, RemoteImageCache, RemoteImageTransport, TransportStep,
    };

    struct BadgeTransport {
        svg: Vec<u8>,
    }

    impl RemoteImageTransport for BadgeTransport {
        fn get(&self, req: &FetchRequest) -> TransportStep {
            if req.url.path().contains("broken") {
                return TransportStep::HttpError;
            }
            TransportStep::Ok {
                content_type: Some("image/svg+xml;charset=utf-8".into()),
                content_length: Some(self.svg.len() as u64),
                body: Box::new(std::io::Cursor::new(self.svg.clone())),
            }
        }
    }

    let mut h = viewer(chat("in-project"));
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="84" height="20"><rect width="84" height="20" fill="#2ea44f"/><text x="6" y="14" font-size="11" fill="#fff">passing</text></svg>"##
        .to_vec();
    h.visual.update(|_, cx| {
        cx.set_global(RemoteImageCache::with_transport(Arc::new(BadgeTransport {
            svg,
        })));
    });

    std::fs::create_dir_all(h.repo.join("assets")).unwrap();
    std::fs::write(h.repo.join("assets/local.png"), PNG).unwrap();
    let md_path = h.repo.join("BADGES.md");
    let source = concat!(
        "# Project\n\n",
        "[![Build](https://img.shields.io/github/actions/workflow/status/a/b)](https://example.com/build) ",
        "[![Stars](https://img.shields.io/github/stars/a/b?style=flat)](https://example.com/stars)\n\n",
        "![Local](assets/local.png)\n\n",
        "![Broken](https://cdn.example/broken)\n\n",
        "![Insecure](http://insecure.example/a.png)\n",
    );
    std::fs::write(&md_path, source).unwrap();

    h.open("BADGES.md");
    h.wait("remote badges resolve in Files", |h| {
        h.has("FILE_MARKDOWN")
            && h.visual.read(|cx| {
                cx.global::<RemoteImageCache>().in_flight_count() == 0
                    && cx.global::<RemoteImageCache>().fetch_attempts() == 3
            })
    });
    h.redraw();

    // Local PNG and remote HTTPS badges render; broken HTTPS and plain http:// render fallback chips.
    assert!(h.has("FILE_MD_IMAGE"));
    assert!(h.has("FILE_MD_IMAGE_ALT"));

    let b1 = h
        .visual
        .debug_bounds("FILE_MD_IMAGE_LINK https://example.com/build")
        .expect("first badge");
    let b2 = h
        .visual
        .debug_bounds("FILE_MD_IMAGE_LINK https://example.com/stars")
        .expect("second badge");
    assert!(
        (f32::from(b1.top()) - f32::from(b2.top())).abs() < 1.0 && b2.left() > b1.right(),
        "linked HTTPS badges flow horizontally on one line: {b1:?} vs {b2:?}"
    );

    // Drag across a linked HTTPS badge does not open it; plain click opens it.
    h.visual
        .simulate_mouse_down(b1.center(), gpui::MouseButton::Left, Modifiers::default());
    h.visual.simulate_mouse_move(
        b1.center() + gpui::point(px(14.), px(0.)),
        Some(gpui::MouseButton::Left),
        Modifiers::default(),
    );
    h.settle();
    h.visual.simulate_mouse_up(
        b1.center() + gpui::point(px(14.), px(0.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    h.settle();
    assert!(h.read(|view| view.opened_urls()).is_empty());

    h.click("FILE_MD_IMAGE_LINK https://example.com/build");
    assert_eq!(
        h.read(|view| view.opened_urls()),
        ["https://example.com/build"]
    );

    // Live-reloading the Markdown file reuses the session cache with zero extra fetches.
    let page = h.read(|view| view.rendered_view()).unwrap();
    let edited = Arc::new(crate::ui::markdown::Page::parse(
        &format!("{source}\nExtra line.\n"),
        "BADGES.md",
    ));
    let local_imgs = page.read_with(&h.visual, |p, _| p.images().clone());
    page.update(&mut h.visual, |p, cx| p.set_page(edited, local_imgs, cx));
    h.settle();
    assert_eq!(
        h.visual
            .read(|cx| cx.global::<RemoteImageCache>().fetch_attempts()),
        3,
        "unchanged remote URLs must come from the in-memory session cache"
    );
}

#[test]
fn source_mode_markdown_never_fetches_remote_images_until_rendered() {
    use crate::ui::markdown::{
        FetchRequest, RemoteImageCache, RemoteImageTransport, TransportStep,
    };

    struct BadgeTransport {
        svg: Vec<u8>,
    }

    impl RemoteImageTransport for BadgeTransport {
        fn get(&self, _req: &FetchRequest) -> TransportStep {
            TransportStep::Ok {
                content_type: Some("image/svg+xml".into()),
                content_length: Some(self.svg.len() as u64),
                body: Box::new(std::io::Cursor::new(self.svg.clone())),
            }
        }
    }

    let mut h = viewer(chat("in-project"));
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="84" height="20"><rect width="84" height="20" fill="#2ea44f"/></svg>"##
        .to_vec();
    h.visual.update(|_, cx| {
        cx.set_global(RemoteImageCache::with_transport(Arc::new(BadgeTransport {
            svg,
        })));
    });
    h.set(|settings| settings.markdown_open_as = crate::app_settings::MarkdownOpenAs::Source);

    let md_path = h.repo.join("SOURCE_ONLY.md");
    std::fs::write(
        &md_path,
        "![Badge](https://img.shields.io/badge/a-b-green)\n",
    )
    .unwrap();

    h.open("SOURCE_ONLY.md");
    h.wait("Markdown opens in Source", |h| h.has("FILE_CODE"));
    assert!(!h.has("FILE_MARKDOWN"));
    assert_eq!(
        h.visual
            .read(|cx| cx.global::<RemoteImageCache>().fetch_attempts()),
        0,
        "opening Markdown in Source mode must perform zero HTTPS image fetches"
    );

    // Stop the real in-process watcher before modifying disk and injecting a synthetic
    // Changed event so FSEvents cannot interleave a duplicate delivery (AGENTS.md).
    h.stop_real_watches();

    // Live-reloading while still in Source mode must also trigger zero fetches.
    std::fs::write(
        &md_path,
        "Updated line.\n\n![Badge](https://img.shields.io/badge/a-b-green)\n",
    )
    .unwrap();
    let root = h.read(|view| view.root().unwrap().path.clone());
    let view = h.view();
    view.update(&mut h.visual, |view, cx| {
        view.receive(
            FilesEvent::Changed(runner_core::protocol::files::FilesChanged {
                root,
                folders: vec![String::new()],
                paths: vec!["SOURCE_ONLY.md".into()],
                root_missing: false,
                watch_id: 0,
                flush_seq: None,
            }),
            cx,
        );
    });
    h.wait("reloaded source text", |h| h.line(0) == "Updated line.");
    assert_eq!(
        h.visual
            .read(|cx| cx.global::<RemoteImageCache>().fetch_attempts()),
        0,
        "live-reloading Markdown in Source mode must perform zero HTTPS image fetches"
    );

    // Switching Source -> Rendered triggers the fetch once and renders the badge.
    h.wait("Rendered toggle", |h| h.has("FILE_MD_RENDERED"));
    h.click("FILE_MD_RENDERED");
    h.wait("remote badge renders after switching to Rendered", |h| {
        h.has("FILE_MARKDOWN")
            && h.has("FILE_MD_IMAGE")
            && h.visual.read(|cx| {
                cx.global::<RemoteImageCache>().in_flight_count() == 0
                    && cx.global::<RemoteImageCache>().fetch_attempts() == 1
            })
    });
}

#[test]
fn tab_reactivation_reloads_evicted_remote_image_without_idle_loop() {
    use crate::ui::markdown::{
        FetchRequest, RemoteImageCache, RemoteImageTransport, TransportStep,
    };

    struct PngTransport {
        png: Vec<u8>,
    }

    impl RemoteImageTransport for PngTransport {
        fn get(&self, _req: &FetchRequest) -> TransportStep {
            TransportStep::Ok {
                content_type: Some("image/png".into()),
                content_length: Some(self.png.len() as u64),
                body: Box::new(std::io::Cursor::new(self.png.clone())),
            }
        }
    }

    let mut h = viewer(chat("in-project"));
    // 1-entry cache so opening tab B evicts tab A's remote image.
    h.visual.update(|_, cx| {
        cx.set_global(RemoteImageCache::with_transport_and_budget(
            Arc::new(PngTransport { png: PNG.to_vec() }),
            1,
            64 * 1024,
            4,
        ));
    });

    std::fs::write(h.repo.join("A.md"), "![A](https://cdn.example/tab-a)\n").unwrap();
    std::fs::write(h.repo.join("B.md"), "![B](https://cdn.example/tab-b)\n").unwrap();

    // 1. Open tab A -> loads tab-a.
    h.open("A.md");
    h.wait("tab A remote image loads", |h| {
        h.has("FILE_TAB A.md")
            && h.has("FILE_MD_IMAGE")
            && h.visual.read(|cx| {
                cx.global::<RemoteImageCache>().in_flight_count() == 0
                    && cx.global::<RemoteImageCache>().fetch_attempts() == 1
            })
    });

    // 2. Open tab B -> loads tab-b and evicts tab-a from the 1-entry cache.
    h.open("B.md");
    h.wait("tab B remote image loads and evicts tab A", |h| {
        h.read(|view| view.active_tab()) == Some("B.md".into())
            && h.has("FILE_TAB B.md")
            && h.has("FILE_MD_IMAGE")
            && h.visual.read(|cx| {
                cx.global::<RemoteImageCache>().in_flight_count() == 0
                    && cx.global::<RemoteImageCache>().fetch_attempts() == 2
            })
    });

    // 3. Reactivate tab A -> reloads evicted tab-a cleanly (never stuck unavailable) with zero idle loop.
    h.click("FILE_TAB A.md");
    h.wait("reactivated tab A reloads evicted remote image", |h| {
        h.read(|view| view.active_tab()) == Some("A.md".into())
            && h.has("FILE_MD_IMAGE")
            && !h.has("FILE_MD_IMAGE_UNAVAILABLE")
            && !h.has("FILE_MD_IMAGE_LOADING")
            && h.visual.read(|cx| {
                cx.global::<RemoteImageCache>().in_flight_count() == 0
                    && cx.global::<RemoteImageCache>().fetch_attempts() == 3
            })
    });

    for _ in 0..5 {
        h.redraw();
    }
    assert_eq!(
        h.visual
            .read(|cx| cx.global::<RemoteImageCache>().fetch_attempts()),
        3,
        "idle redraws on reactivated tab must not loop"
    );
}

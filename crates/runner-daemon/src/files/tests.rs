use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use runner_core::protocol::files::{
    EntryKind, FileContent, FileStatus, FilesRootOutcome, FilesRootSource, FilesSubject, GitStatus,
    IndexBudget, StatusEntry, WorktreeKind, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
};
use runner_core::protocol::DaemonClient;
use tokio::sync::broadcast;

use super::fixture::{git, repo};
use super::FilesService;
use crate::events::{AppEvent, EventChannel};
use crate::shell_path::LoginShellEnv;

fn service() -> (FilesService, broadcast::Receiver<AppEvent>) {
    let events = EventChannel::new();
    let rx = events.subscribe();
    (
        FilesService::new(Arc::new(RwLock::new(LoginShellEnv::default())), events),
        rx,
    )
}

fn entry(path: &str, status: FileStatus) -> StatusEntry {
    StatusEntry {
        path: path.into(),
        status,
    }
}

fn sorted(status: &GitStatus) -> Vec<StatusEntry> {
    let mut entries = status.entries.clone();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries
}

/// Paths from `git status --porcelain=v1 -z`, an independent format.
fn porcelain_v1_paths(dir: &Path) -> BTreeSet<String> {
    let output = git(
        dir,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    );
    let mut paths = BTreeSet::new();
    let mut fields = output.split('\0');
    while let Some(field) = fields.next() {
        if field.len() < 4 {
            continue;
        }
        paths.insert(field[3..].to_owned());
        if field.starts_with('R') || field.starts_with('C') {
            fields.next();
        }
    }
    paths
}

#[test]
fn a_fixture_repository_reports_what_git_status_reports() {
    let fixture = repo();
    let path = fixture.path();
    std::fs::write(path.join("a.txt"), "a\nchanged\n").unwrap();
    git(path, &["mv", "old.txt", "new.txt"]);
    std::fs::write(path.join("added.txt"), "new\n").unwrap();
    git(path, &["add", "added.txt"]);
    std::fs::write(path.join("src/untracked file.rs"), "u\n").unwrap();
    std::fs::write(path.join("bin.dat"), [0u8, 9, 9]).unwrap();
    std::fs::create_dir_all(path.join("target/debug")).unwrap();
    std::fs::write(path.join("target/debug/out"), "o").unwrap();
    std::fs::write(path.join("z.log"), "l").unwrap();

    let (files, _rx) = service();
    let status = files.status(path).unwrap();
    assert_eq!(
        sorted(&status),
        vec![
            entry("a.txt", FileStatus::Modified),
            entry("added.txt", FileStatus::Added),
            entry("bin.dat", FileStatus::Modified),
            entry(
                "new.txt",
                FileStatus::Renamed {
                    from: "old.txt".into()
                }
            ),
            entry("src/untracked file.rs", FileStatus::Untracked),
        ]
    );
    assert_eq!(
        status
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<BTreeSet<_>>(),
        porcelain_v1_paths(path)
    );
    assert_eq!(status.ignored, ["target/", "z.log"]);
    assert_eq!(status.changed, 5);
    assert_eq!(status.rollup().into_iter().collect::<Vec<_>>(), ["src"]);

    let entries = files.list(path, "").unwrap();
    let ignored = |name: &str| {
        entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("{name} not listed"))
            .ignored
    };
    assert!(ignored("target"));
    assert!(ignored("z.log"));
    assert!(!ignored("src"));
    assert!(!entries.iter().any(|entry| entry.name == ".git"));
    assert!(matches!(
        super::read(path, "bin.dat", false).unwrap(),
        FileContent::Binary {
            size: 3,
            bytes: None,
            modified: Some(_),
        }
    ));
    assert!(files.list(path, "../").is_err());
}

#[test]
fn a_worktree_under_dot_worktrees_keeps_its_own_status() {
    let fixture = repo();
    let main = fixture.path();
    git(
        main,
        &["worktree", "add", "-q", ".worktrees/feat-x", "-b", "feat/x"],
    );
    let worktree = main.join(".worktrees/feat-x");
    std::fs::write(worktree.join("a.txt"), "a\nin the worktree\n").unwrap();
    std::fs::write(worktree.join("wt-only.txt"), "w\n").unwrap();
    std::fs::write(main.join("src/main-only.rs"), "m\n").unwrap();

    let (files, _rx) = service();
    let resolved = super::root::resolve(files.git().as_ref(), None, Some(&worktree)).unwrap();
    let FilesRootOutcome::Root(root) = resolved.outcome else {
        panic!("expected a root");
    };
    assert_eq!(root.git.unwrap().worktree, WorktreeKind::Linked);
    let worktree_status = files.status(&root.path).unwrap();
    assert_eq!(
        sorted(&worktree_status),
        vec![
            entry("a.txt", FileStatus::Modified),
            entry("wt-only.txt", FileStatus::Untracked),
        ]
    );
    assert_eq!(
        worktree_status
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<BTreeSet<_>>(),
        porcelain_v1_paths(&worktree)
    );

    let worktrees = files.worktrees(main).unwrap();
    let summary = worktrees
        .iter()
        .map(|worktree| (worktree.kind, worktree.branch.as_deref()))
        .collect::<Vec<_>>();
    assert_eq!(
        summary,
        [
            (WorktreeKind::Main, Some("main")),
            (WorktreeKind::Linked, Some("feat/x"))
        ]
    );
    assert_eq!(
        worktrees[1].path.canonicalize().unwrap(),
        worktree.canonicalize().unwrap()
    );

    let main_status = files.status(main).unwrap();
    assert_eq!(
        sorted(&main_status),
        vec![entry("src/main-only.rs", FileStatus::Untracked)]
    );
    assert!(main_status.ignored.contains(&".worktrees/".to_owned()));
    let listing = files.list(main, "").unwrap();
    let dot_worktrees = listing
        .iter()
        .find(|entry| entry.name == ".worktrees")
        .unwrap();
    assert_eq!(dot_worktrees.kind, EntryKind::Folder);
    assert!(dot_worktrees.ignored);
    assert!(files.list(main, ".worktrees/feat-x").unwrap()[0].ignored);
}

#[test]
fn a_plain_folder_has_an_empty_status_and_no_worktrees() {
    let plain = tempfile::tempdir().unwrap();
    std::fs::write(plain.path().join("notes.txt"), "n").unwrap();
    let (files, _rx) = service();
    assert_eq!(files.status(plain.path()).unwrap(), GitStatus::default());
    assert!(files.worktrees(plain.path()).unwrap().is_empty());
    assert!(!files.list(plain.path(), "").unwrap()[0].ignored);
}

fn insert_project(conn: &rusqlite::Connection, id: &str, cwd: &Path) {
    conn.execute(
        "INSERT INTO projects (id, name, cwd, position, created_at)
         VALUES (?1, 'Project', ?2, 0, '2026-11-04T00:00:00Z')",
        rusqlite::params![id, cwd.to_str().unwrap()],
    )
    .unwrap();
}

fn insert_session(conn: &rusqlite::Connection, id: &str, project: Option<&str>, cwd: &Path) {
    conn.execute(
        "INSERT INTO sessions (id, status, project_id, cwd) VALUES (?1, 'stopped', ?2, ?3)",
        rusqlite::params![id, project, cwd.to_str().unwrap()],
    )
    .unwrap();
}

fn insert_mission(conn: &rusqlite::Connection, id: &str, cwd: &Path) {
    conn.execute(
        "INSERT INTO missions (id, title, status, started_at, cwd)
         VALUES (?1, 'M', 'running', '2026-11-04T00:00:00Z', ?2)",
        rusqlite::params![id, cwd.to_str().unwrap()],
    )
    .unwrap();
}

fn own_or_saved(outcome: FilesRootOutcome) -> (FilesRootSource, std::path::PathBuf) {
    match outcome {
        FilesRootOutcome::Root(root) => (root.source, root.path),
        other => panic!("expected a root, got {other:?}"),
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a.canonicalize().unwrap() == b.canonicalize().unwrap()
}

#[test]
fn a_saved_root_round_trips_per_session_and_mission() {
    let fixture = repo();
    let core = crate::test_support::test_core();
    {
        let conn = core.db.get().unwrap();
        insert_project(&conn, "p", fixture.path());
        insert_session(&conn, "chat", Some("p"), &fixture.path().join("src"));
        insert_session(&conn, "loose", None, fixture.path());
        insert_mission(&conn, "m", fixture.path());
    }
    let client: DaemonClient = crate::daemon::InProcessTransport::client(core.clone());
    let chat = FilesSubject::Session("chat".into());
    let mission = FilesSubject::Mission("m".into());

    let (source, path) = own_or_saved(client.files_root(&chat).unwrap());
    assert_eq!(source, FilesRootSource::Own);
    assert!(same(&path, fixture.path()));
    assert_eq!(
        client
            .files_root(&FilesSubject::Session("loose".into()))
            .unwrap(),
        FilesRootOutcome::ChooseFolder
    );
    assert!(client
        .files_root(&FilesSubject::Session("nope".into()))
        .is_err());

    let chosen = fixture.path().join("src").join("deep");
    let (source, path) = own_or_saved(client.files_set_root(&chat, Some(&chosen)).unwrap());
    assert_eq!(
        (source, path.as_path()),
        (FilesRootSource::Saved, chosen.as_path())
    );
    assert_eq!(
        own_or_saved(client.files_root(&chat).unwrap()),
        (FilesRootSource::Saved, chosen.clone())
    );
    assert_eq!(
        own_or_saved(client.files_root(&mission).unwrap()).0,
        FilesRootSource::Own,
        "the chat's root is its own"
    );

    let other = tempfile::tempdir().unwrap();
    client.files_set_root(&mission, Some(other.path())).unwrap();
    assert_eq!(
        client.files_recent_folders().unwrap(),
        [other.path().to_path_buf(), chosen.clone()]
    );
    assert!(client
        .files_set_root(&mission, Some(&fixture.path().join("missing")))
        .is_err());
    assert!(client
        .files_set_root(&mission, Some(Path::new("relative")))
        .is_err());

    let (source, _) = own_or_saved(client.files_set_root(&chat, None).unwrap());
    assert_eq!(source, FilesRootSource::Own);

    drop(other);
    let (source, path) = own_or_saved(client.files_root(&mission).unwrap());
    assert_eq!(source, FilesRootSource::Own);
    assert!(same(&path, fixture.path()));
    assert_eq!(
        crate::repo::mission::files_root(&core.db.get().unwrap(), "m").unwrap(),
        None,
        "a saved root that is gone is forgotten"
    );
    assert_eq!(client.files_recent_folders().unwrap(), [chosen]);
}

#[test]
fn recent_folders_keep_the_last_ten_newest_first() {
    let core = crate::test_support::test_core();
    let dirs = (0..12)
        .map(|_| tempfile::tempdir().unwrap())
        .collect::<Vec<_>>();
    for dir in &dirs {
        crate::db::push_files_recent_folder(&core.db, dir.path()).unwrap();
    }
    crate::db::push_files_recent_folder(&core.db, dirs[5].path()).unwrap();
    let recent = super::recent_folders(&core).unwrap();
    let expected = [5, 11, 10, 9, 8, 7, 6, 4, 3, 2]
        .iter()
        .map(|index| dirs[*index].path().to_path_buf())
        .collect::<Vec<_>>();
    assert_eq!(recent, expected);
}

#[test]
fn watches_are_shared_and_released_with_their_last_subscriber() {
    let plain = tempfile::tempdir().unwrap();
    let root = plain.path().to_path_buf();
    let (files, _rx) = service();
    files.watch(1, root.clone()).unwrap();
    files.watch(1, root.clone()).unwrap();
    files.watch(2, root.clone()).unwrap();
    assert_eq!(files.watched_roots(), std::slice::from_ref(&root));
    files.unwatch(1, &root);
    files.client_gone(1);
    assert_eq!(files.watched_roots(), std::slice::from_ref(&root));
    files.unwatch(2, &root);
    assert!(files.watched_roots().is_empty());

    files.watch(3, root.clone()).unwrap();
    files.client_gone(3);
    assert!(files.watched_roots().is_empty());
    assert!(files.watch(3, root.join("missing")).is_err());
}

fn is_for(event: &AppEvent, root: &Path) -> bool {
    event.payload["root"] == serde_json::json!(root)
}

fn next_event(rx: &mut broadcast::Receiver<AppEvent>, root: &Path, name: &str) -> AppEvent {
    next_event_matching(rx, root, name, |_| true)
}

fn next_event_matching(
    rx: &mut broadcast::Receiver<AppEvent>,
    root: &Path,
    name: &str,
    matches: impl Fn(&AppEvent) -> bool,
) -> AppEvent {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(event) if event.name == name && is_for(&event, root) && matches(&event) => {
                return event;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    panic!("no {name} for {}", root.display());
}

fn events_during(
    rx: &mut broadcast::Receiver<AppEvent>,
    root: &Path,
    window: Duration,
) -> Vec<AppEvent> {
    let deadline = Instant::now() + window;
    let mut events = Vec::new();
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(event) if is_for(&event, root) => events.push(event),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    events
}

fn status_of(event: &AppEvent) -> GitStatus {
    serde_json::from_value(event.payload["status"].clone()).unwrap()
}

/// The watcher's first status, then a pause for the platform's watch to
/// settle and anything it reports from before it started.
fn watch_ready(
    files: &FilesService,
    rx: &mut broadcast::Receiver<AppEvent>,
    root: &Path,
) -> GitStatus {
    files.watch(1, root.to_path_buf()).unwrap();
    let status = status_of(&next_event(rx, root, FILES_STATUS_EVENT));
    events_during(rx, root, Duration::from_millis(700));
    status
}

fn clean_git_status() -> GitStatus {
    GitStatus {
        review_count: Some(0),
        ..GitStatus::default()
    }
}

#[test]
fn an_edit_gives_one_change_and_one_status() {
    let fixture = repo();
    let root = fixture.path();
    let (files, mut rx) = service();
    assert_eq!(watch_ready(&files, &mut rx, root), clean_git_status());

    std::fs::write(root.join("a.txt"), "a\nedited\n").unwrap();
    let events = events_during(
        &mut rx,
        root,
        super::watch::MAX_WAIT + Duration::from_secs(1),
    );
    let names = events.iter().map(|event| event.name).collect::<Vec<_>>();
    assert_eq!(
        names,
        [FILES_CHANGED_EVENT, FILES_STATUS_EVENT],
        "{events:?}"
    );
    assert_eq!(events[0].payload["paths"], serde_json::json!(["a.txt"]));
    assert_eq!(events[0].payload["folders"], serde_json::json!([""]));
    assert_eq!(events[0].payload["root_missing"], serde_json::json!(false));
    assert_eq!(
        status_of(&events[1]).entries,
        [entry("a.txt", FileStatus::Modified)]
    );
}

#[test]
fn a_build_into_an_ignored_folder_runs_no_status() {
    let fixture = repo();
    let root = fixture.path();
    std::fs::create_dir_all(root.join("target/debug")).unwrap();
    std::fs::write(root.join("target/debug/keep"), "k").unwrap();
    let (files, mut rx) = service();
    let status = watch_ready(&files, &mut rx, root);
    assert_eq!(status.ignored, ["target/"]);
    let runs = files.status_runs(root);

    for index in 0..10_000 {
        let folder = root.join(format!("target/debug/deps/{}", index % 100));
        if index < 100 {
            std::fs::create_dir_all(&folder).unwrap();
        }
        std::fs::write(folder.join(format!("{index}.o")), "object").unwrap();
    }
    let events = events_during(
        &mut rx,
        root,
        super::watch::MAX_WAIT + Duration::from_secs(1),
    );
    assert!(events.is_empty(), "{events:?}");
    // Windows also runs its unchanging safety-net status on a timer.
    #[cfg(not(windows))]
    assert_eq!(files.status_runs(root), runs);
    #[cfg(windows)]
    let _ = runs;
}

#[test]
fn a_commit_in_a_linked_worktree_refreshes_its_status() {
    let fixture = repo();
    git(
        fixture.path(),
        &["worktree", "add", "-q", ".worktrees/feat-x", "-b", "feat/x"],
    );
    let worktree = fixture.path().join(".worktrees/feat-x");
    std::fs::write(worktree.join("a.txt"), "a\nstaged\n").unwrap();
    git(&worktree, &["add", "a.txt"]);
    let (files, mut rx) = service();
    assert_eq!(
        watch_ready(&files, &mut rx, &worktree).entries,
        [entry("a.txt", FileStatus::Modified)]
    );

    git(&worktree, &["commit", "-q", "-m", "commit in the worktree"]);
    assert_eq!(
        status_of(&next_event(&mut rx, &worktree, FILES_STATUS_EVENT)),
        clean_git_status()
    );
}

/// A `git` that logs each run to `runs`; while `delay` exists, holds the
/// first `status` output for two seconds after git has read the tree,
/// marking that moment with `inspected`; and while `old` exists, refuses
/// `worktree list -z` as a git before 2.36 does.
#[cfg(unix)]
fn wrapped_git() -> (
    tempfile::TempDir,
    FilesService,
    broadcast::Receiver<AppEvent>,
) {
    use std::os::unix::fs::PermissionsExt;
    let real = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real = String::from_utf8(real.stdout).unwrap().trim().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display();
    let script = format!(
        "#!/bin/sh\n\
         echo \"$*\" >> \"{d}/runs\"\n\
         if [ \"$3\" = worktree ] && [ \"$6\" = -z ] && [ -e \"{d}/old\" ]; then\n\
         echo \"error: unknown switch z\" >&2; exit 129\n\
         fi\n\
         if [ \"$4\" = status ] && [ -e \"{d}/delay\" ] && mkdir \"{d}/delayed\" 2>/dev/null; then\n\
         \"{real}\" \"$@\" > \"{d}/out\"; code=$?\n\
         touch \"{d}/inspected\"; sleep 2; cat \"{d}/out\"; exit $code\n\
         fi\n\
         exec \"{real}\" \"$@\"\n"
    );
    let git = dir.path().join("git");
    std::fs::write(&git, script).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let events = EventChannel::new();
    let rx = events.subscribe();
    let env = LoginShellEnv {
        path: Some(dir.path().display().to_string()),
        ..Default::default()
    };
    let files = FilesService::new(Arc::new(RwLock::new(env)), events);
    (dir, files, rx)
}

#[cfg(unix)]
fn runs(wrapper: &Path) -> usize {
    std::fs::read_to_string(wrapper.join("runs"))
        .map(|runs| runs.lines().count())
        .unwrap_or(0)
}

/// Makes `change` while the watcher's first status is held after git has
/// read the tree, and waits for a status showing `expected`.
#[cfg(unix)]
fn change_during_first_status(
    prepare: impl Fn(&Path),
    change: impl Fn(&Path),
    expected: Vec<StatusEntry>,
) {
    let fixture = repo();
    let root = fixture.path();
    prepare(root);
    let (wrapper, files, mut rx) = wrapped_git();
    std::fs::write(wrapper.path().join("delay"), "").unwrap();
    files.watch(1, root.to_path_buf()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !wrapper.path().join("inspected").exists() {
        assert!(Instant::now() < deadline, "the first status never ran");
        std::thread::sleep(Duration::from_millis(10));
    }
    change(root);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(Instant::now() < deadline, "the change was never reported");
        let status = status_of(&next_event(&mut rx, root, FILES_STATUS_EVENT));
        if sorted(&status) == expected {
            break;
        }
    }
}

#[cfg(unix)]
#[test]
fn an_edit_while_the_first_status_runs_is_not_missed() {
    change_during_first_status(
        |_| {},
        |root| std::fs::write(root.join("a.txt"), "a\nedited while git ran\n").unwrap(),
        vec![entry("a.txt", FileStatus::Modified)],
    );
}

#[cfg(unix)]
#[test]
fn an_index_change_while_the_first_status_runs_is_not_missed() {
    change_during_first_status(
        |root| std::fs::write(root.join("new.txt"), "n\n").unwrap(),
        |root| drop(git(root, &["add", "new.txt"])),
        vec![entry("new.txt", FileStatus::Added)],
    );
}

#[cfg(unix)]
#[test]
fn each_request_runs_git_at_most_once() {
    let fixture = repo();
    let root = fixture.path();
    git(
        root,
        &["worktree", "add", "-q", ".worktrees/feat-x", "-b", "feat/x"],
    );
    let worktree = root.join(".worktrees/feat-x");
    let plain = tempfile::tempdir().unwrap();
    let (wrapper, files, _rx) = wrapped_git();
    // On a git before 2.36 the service's first worktree list costs one
    // approved retry, which an_old_git_lists_worktrees_with_one_retry_then_one_run
    // asserts; warm it so every count below holds on any git.
    files.worktrees(root).unwrap();
    let git = files.git();
    let counted = |request: &dyn Fn()| {
        let before = runs(wrapper.path());
        request();
        runs(wrapper.path()) - before
    };

    let resolve = |dir: &Path| {
        let FilesRootOutcome::Root(root) = super::root::resolve(git.as_ref(), None, Some(dir))
            .unwrap()
            .outcome
        else {
            panic!("expected a root");
        };
        root
    };
    assert_eq!(counted(&|| assert!(resolve(&worktree).git.is_some())), 1);
    assert_eq!(
        counted(&|| assert!(resolve(&root.join("src")).git.is_some())),
        1
    );
    assert_eq!(counted(&|| assert!(resolve(plain.path()).git.is_none())), 0);
    assert_eq!(counted(&|| drop(files.status(&worktree).unwrap())), 1);
    assert_eq!(
        counted(&|| drop(files.status(&root.join("src")).unwrap())),
        1
    );
    assert_eq!(counted(&|| drop(files.status(plain.path()).unwrap())), 0);
    // `files.worktrees` lists the repository's worktrees once and reads
    // uncommitted counts for each live worktree (here 2).
    assert_eq!(
        counted(&|| assert_eq!(files.worktrees(root).unwrap().len(), 2)),
        3
    );
    assert_eq!(
        counted(&|| assert!(files.worktrees(plain.path()).unwrap().is_empty())),
        0
    );
    assert_eq!(counted(&|| drop(files.list(&worktree, "").unwrap())), 0);
    assert_eq!(
        counted(&|| drop(super::read(root, "a.txt", false).unwrap())),
        0
    );
}

#[test]
fn listing_runs_no_status_and_survives_a_broken_index() {
    let fixture = repo();
    let root = fixture.path();
    std::fs::write(root.join(".git/index"), "not an index").unwrap();
    std::fs::create_dir_all(root.join("target")).unwrap();
    let (files, _rx) = service();
    let entries = files.list(root, "").unwrap();
    let names = entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.ignored))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            ("src", false),
            ("target", false),
            (".gitignore", false),
            ("a.txt", false),
            ("bin.dat", false),
            ("old.txt", false),
        ]
    );
    assert!(files.status(root).is_err());
    assert!(files.list(root, "src").is_ok());
}

#[test]
fn an_ignored_root_marks_everything_beneath_it() {
    let fixture = repo();
    let path = fixture.path();
    std::fs::create_dir_all(path.join("target/debug/deps")).unwrap();
    std::fs::write(path.join("target/a.txt"), "a").unwrap();
    std::fs::write(path.join("target/debug/b"), "b").unwrap();
    let (files, _rx) = service();
    for root in [path.join("target"), path.join("target/debug")] {
        let status = files.status(&root).unwrap();
        assert!(status.root_ignored, "{}", root.display());
        assert!(status.ignored.is_empty());
        let entries = files.list(&root, "").unwrap();
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|entry| entry.ignored), "{entries:?}");
    }
    assert!(!files.status(path).unwrap().root_ignored);
}

/// `git reset --soft` moves the branch and leaves `HEAD` and the index alone.
fn a_soft_reset_reports_its_status(checkout: &Path) {
    std::fs::write(checkout.join("a.txt"), "a\nsecond\n").unwrap();
    git(checkout, &["commit", "-q", "-am", "second"]);
    let (files, mut rx) = service();
    assert_eq!(watch_ready(&files, &mut rx, checkout).changed, 0);

    git(checkout, &["reset", "-q", "--soft", "HEAD~1"]);
    let status = status_of(&next_event(&mut rx, checkout, FILES_STATUS_EVENT));
    assert_eq!(status.entries, [entry("a.txt", FileStatus::Modified)]);
}

#[test]
fn moving_the_branch_of_a_main_checkout_refreshes_the_status() {
    let fixture = repo();
    a_soft_reset_reports_its_status(fixture.path());
}

#[test]
fn moving_the_branch_of_a_linked_worktree_refreshes_the_status() {
    let fixture = repo();
    let outside = tempfile::tempdir().unwrap();
    let linked = outside.path().join("linked");
    git(
        fixture.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/x",
            linked.to_str().unwrap(),
        ],
    );
    // The branch's folder goes away when its refs are packed, and comes back
    // with the next commit.
    git(fixture.path(), &["pack-refs", "--all", "--prune"]);
    a_soft_reset_reports_its_status(&linked);
}

#[test]
fn another_worktree_s_index_refreshes_no_status() {
    let fixture = repo();
    let outside = tempfile::tempdir().unwrap();
    let linked = outside.path().join("linked");
    git(
        fixture.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            linked.to_str().unwrap(),
        ],
    );
    let (files, mut rx) = service();
    watch_ready(&files, &mut rx, &linked);
    let runs = files.status_runs(&linked);
    std::fs::write(fixture.path().join("a.txt"), "main's edit\n").unwrap();
    git(fixture.path(), &["add", "a.txt"]);
    let events = events_during(
        &mut rx,
        &linked,
        super::watch::MAX_WAIT + Duration::from_secs(1),
    );
    #[cfg(not(windows))]
    {
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(files.status_runs(&linked), runs);
    }
    #[cfg(windows)]
    {
        let _ = runs;
        assert!(
            events.iter().all(|event| event.name != FILES_STATUS_EVENT),
            "{events:?}"
        );
    }
}

#[test]
fn a_reftable_branch_refreshes_the_status() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let init = std::process::Command::new("git")
        .current_dir(path)
        .args(["init", "-q", "-b", "main", "--ref-format=reftable"])
        .output()
        .unwrap();
    if !init.status.success() {
        return; // A git before 2.45.
    }
    std::fs::write(path.join("a.txt"), "a\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-q", "-m", "init"]);
    a_soft_reset_reports_its_status(path);
}

#[cfg(unix)]
#[test]
fn a_repository_s_fsmonitor_setting_runs_nothing() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = repo();
    let path = fixture.path();
    let ran = path.join(".git/fsmonitor-ran");
    let hook = path.join(".git/fsmonitor-hook");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(path, &["config", "core.fsmonitor", hook.to_str().unwrap()]);
    git(path, &["status", "--porcelain"]);
    assert!(ran.exists(), "git alone runs it");
    std::fs::remove_file(&ran).unwrap();

    let (files, _rx) = service();
    files.status(path).unwrap();
    files.index(path).unwrap();
    files.worktrees(path).unwrap();
    assert!(!ran.exists());
}

#[test]
fn a_failed_status_says_why() {
    let fixture = repo();
    let path = fixture.path();
    std::fs::write(path.join(".git/HEAD"), "garbage\n").unwrap();
    let error = fixture.git.status(path, "").unwrap_err().to_string();
    assert!(error.starts_with("git status: "), "{error}");
    assert!(error.len() > "git status: ".len(), "{error}");
}

#[test]
fn rev_parse_finds_the_common_directory_from_a_subfolder() {
    let fixture = repo();
    let path = fixture.path();
    let same = |a: &Path, b: &Path| a.canonicalize().unwrap() == b.canonicalize().unwrap();
    let repo_paths = fixture.git.rev_parse(&path.join("src/deep")).unwrap();
    assert!(same(&repo_paths.common_dir, &path.join(".git")));
    assert_eq!(repo_paths.prefix, "src/deep/");
    assert!(same(&repo_paths.git_dir, &repo_paths.common_dir));

    let outside = tempfile::tempdir().unwrap();
    let linked = outside.path().join("linked");
    git(
        path,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            linked.to_str().unwrap(),
        ],
    );
    let repo_paths = fixture.git.rev_parse(&linked).unwrap();
    assert!(same(&repo_paths.common_dir, &path.join(".git")));
    assert!(same(
        &repo_paths.git_dir,
        &path.join(".git/worktrees/linked")
    ));
}

#[test]
fn an_ignored_root_s_churn_is_dropped() {
    let fixture = repo();
    let root = fixture.path().join("target");
    std::fs::create_dir_all(root.join("debug")).unwrap();
    std::fs::write(root.join("debug/keep"), "k").unwrap();
    let (files, mut rx) = service();
    assert!(watch_ready(&files, &mut rx, &root).root_ignored);
    let runs = files.status_runs(&root);
    for index in 0..500 {
        std::fs::write(root.join(format!("debug/{index}.o")), "object").unwrap();
    }
    let events = events_during(
        &mut rx,
        &root,
        super::watch::MAX_WAIT + Duration::from_secs(1),
    );
    assert!(events.is_empty(), "{events:?}");
    #[cfg(not(windows))]
    assert_eq!(files.status_runs(&root), runs);
    #[cfg(windows)]
    let _ = runs;
}

#[cfg(unix)]
#[test]
fn symlinked_roots_see_the_status_git_reports_through_them() {
    let fixture = repo();
    let path = fixture.path();
    std::fs::write(path.join("src/deep/x.rs"), "fn x() { changed }\n").unwrap();
    std::fs::write(path.join("src/new.rs"), "n\n").unwrap();
    std::os::unix::fs::symlink("src", path.join("internal-link")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let external = outside.path().join("external-link");
    std::os::unix::fs::symlink(path.join("src"), &external).unwrap();
    let expected = vec![
        entry("deep/x.rs", FileStatus::Modified),
        entry("new.rs", FileStatus::Untracked),
    ];
    let (files, mut rx) = service();
    let git = files.git();
    for root in [path.join("internal-link"), external.clone()] {
        assert_eq!(
            sorted(&files.status(&root).unwrap()),
            expected,
            "{}",
            root.display()
        );
        assert_eq!(files.worktrees(&root).unwrap().len(), 1);

        let saved = super::root::resolve(git.as_ref(), Some(&root), None)
            .unwrap()
            .outcome;
        let FilesRootOutcome::Root(saved) = saved else {
            panic!("expected a root for {}", root.display());
        };
        assert_eq!(saved.path, root);
        assert!(same(&saved.git.unwrap().top, path));

        let own = super::root::resolve(git.as_ref(), None, Some(&root))
            .unwrap()
            .outcome;
        let FilesRootOutcome::Root(own) = own else {
            panic!("expected a root for {}", root.display());
        };
        assert!(same(&own.path, path));
        assert_eq!(own.cwd.as_deref(), Some("src"));
    }
    let watched = path.join("internal-link");
    assert_eq!(sorted(&watch_ready(&files, &mut rx, &watched)), expected);
}

#[cfg(unix)]
#[test]
fn an_old_git_lists_worktrees_with_one_retry_then_one_run() {
    let fixture = repo();
    let root = fixture.path();
    git(
        root,
        &["worktree", "add", "-q", ".worktrees/feat x", "-b", "feat/x"],
    );
    let (wrapper, files, _rx) = wrapped_git();
    std::fs::write(wrapper.path().join("old"), "").unwrap();
    let counted = |expected_runs: usize| {
        let before = runs(wrapper.path());
        let worktrees = files.worktrees(root).unwrap();
        assert_eq!(runs(wrapper.path()) - before, expected_runs);
        worktrees
            .into_iter()
            .map(|worktree| (worktree.kind, worktree.branch))
            .collect::<Vec<_>>()
    };
    let expected = vec![
        (WorktreeKind::Main, Some("main".to_owned())),
        (WorktreeKind::Linked, Some("feat/x".to_owned())),
    ];
    assert_eq!(
        counted(4),
        expected,
        "the first list is refused and retried, plus one status per worktree"
    );
    assert_eq!(counted(3), expected);
    let FilesRootOutcome::Root(root) = super::root::resolve(
        files.git().as_ref(),
        None,
        Some(&root.join(".worktrees/feat x")),
    )
    .unwrap()
    .outcome
    else {
        panic!("expected a root");
    };
    assert_eq!(root.git.unwrap().branch.as_deref(), Some("feat/x"));
}

#[test]
fn the_index_lists_what_git_does_not_ignore_relative_to_the_root() {
    let fixture = repo();
    let path = fixture.path();
    std::fs::write(path.join("new.txt"), "n").unwrap();
    std::fs::write(path.join("debug.log"), "x").unwrap();
    std::fs::create_dir_all(path.join("target")).unwrap();
    std::fs::write(path.join("target/out"), "x").unwrap();
    std::fs::remove_file(path.join("old.txt")).unwrap();
    let (files, _rx) = service();

    let index = files.index(path).unwrap();
    assert!(!index.truncated);
    assert_eq!(
        index.paths,
        [".gitignore", "a.txt", "bin.dat", "new.txt", "src/deep/x.rs"]
    );
    assert_eq!(files.index(&path.join("src")).unwrap().paths, ["deep/x.rs"]);
}

#[test]
fn nested_repositories_and_submodules_are_not_listed_as_files() {
    let fixture = repo();
    let nested = fixture.path().join("vendor");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(fixture.path().join("module")).unwrap();
    let gitlink = format!("160000,{},module", "a".repeat(40));
    git(
        fixture.path(),
        &["update-index", "--add", "--cacheinfo", &gitlink],
    );
    let (files, _rx) = service();
    assert_eq!(
        files.index(fixture.path()).unwrap().paths,
        [".gitignore", "a.txt", "bin.dat", "old.txt", "src/deep/x.rs"]
    );
}

#[test]
fn an_ignored_root_is_walked_before_any_status_has_run() {
    let fixture = repo();
    let path = fixture.path();
    std::fs::create_dir_all(path.join("target/debug")).unwrap();
    std::fs::write(path.join("target/a.txt"), "a").unwrap();
    std::fs::write(path.join("target/debug/b"), "b").unwrap();
    let (files, _rx) = service();
    assert_eq!(
        files.index(&path.join("target")).unwrap().paths,
        ["a.txt", "debug/b"]
    );
    assert_eq!(
        files.index(&path.join("target/debug")).unwrap().paths,
        ["b"]
    );
}

#[test]
fn the_budget_stops_the_listing_and_says_so() {
    let fixture = repo();
    let git = super::Git::find(std::env::var("PATH").unwrap_or_default()).unwrap();
    let (files, truncated) = git
        .files(fixture.path(), &mut IndexBudget::new(2, 1024))
        .unwrap();
    assert!(truncated);
    assert_eq!(files.len(), 2);
    let (files, truncated) = git
        .files(fixture.path(), &mut IndexBudget::new(100, 1024))
        .unwrap();
    assert!(!truncated);
    assert_eq!(files.len(), 5);
}

#[cfg(unix)]
#[test]
fn a_git_that_never_stops_writing_is_stopped_at_the_budget() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("git");
    let run = |body: &str| {
        std::fs::write(&script, format!("#!/bin/sh\nwhile :; do {body}; done\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let git = super::Git::find(dir.path().display().to_string()).unwrap();
        git.files(dir.path(), &mut IndexBudget::new(50, 1024))
            .unwrap()
    };
    assert_eq!(run(r"printf 'missing\0'"), (Vec::new(), true), "records");
    assert_eq!(run("printf aaaaaaaa"), (Vec::new(), true), "no record ends");
}

#[test]
fn a_plain_folder_is_walked_without_dot_git_or_links_and_the_walk_is_bounded() {
    let plain = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(plain.path().join("sub/deep")).unwrap();
    std::fs::create_dir_all(plain.path().join(".git")).unwrap();
    std::fs::write(plain.path().join(".git/config"), "x").unwrap();
    std::fs::write(plain.path().join("sub/deep/n.txt"), "n").unwrap();
    std::fs::write(plain.path().join("b.txt"), "b").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(plain.path(), plain.path().join("sub/loop")).unwrap();
    let (files, _rx) = service();
    let index = files.index(plain.path()).unwrap();
    assert!(!index.truncated);
    #[cfg(unix)]
    assert_eq!(index.paths, ["b.txt", "sub/deep/n.txt", "sub/loop"]);
    #[cfg(not(unix))]
    assert_eq!(index.paths, ["b.txt", "sub/deep/n.txt"]);

    let (_, truncated) = super::fs::walk(plain.path(), &mut IndexBudget::new(1, 1024));
    assert!(truncated);
}

/// A status run held open until `release`, reporting that it began.
fn held_run(
    runs: &Arc<super::StatusRuns>,
    root: &Path,
    since: super::StatusSince,
    answer: crate::error::Result<GitStatus>,
) -> (
    std::thread::JoinHandle<crate::error::Result<GitStatus>>,
    std::sync::mpsc::Sender<()>,
) {
    let (began_tx, began_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (runs, root) = (runs.clone(), root.to_path_buf());
    let worker = std::thread::spawn(move || {
        runs.run(&root, since, || {
            began_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            answer
        })
    });
    began_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    (worker, release_tx)
}

fn marked(path: &str) -> GitStatus {
    GitStatus::new(vec![entry(path, FileStatus::Modified)], vec![])
}

/// Waits until `waiting` callers are parked on `root`'s runs.
fn wait_for_waiters(runs: &super::StatusRuns, root: &Path, waiting: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while runs
        .roots
        .lock()
        .unwrap()
        .get(root)
        .map(|state| state.waiting)
        != Some(waiting)
    {
        assert!(
            Instant::now() < deadline,
            "no {waiting} waiting on {root:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn callers_share_the_status_that_is_running() {
    let runs = Arc::new(super::StatusRuns::default());
    let root = Path::new("/shared");
    let (first, release) = held_run(&runs, root, super::StatusSince::Now, Ok(marked("first")));
    let sharers = (0..3)
        .map(|_| {
            let runs = runs.clone();
            std::thread::spawn(move || {
                runs.run(root, super::StatusSince::Running, || {
                    panic!("a second git status while one runs")
                })
            })
        })
        .collect::<Vec<_>>();
    wait_for_waiters(&runs, root, 3);
    release.send(()).unwrap();
    assert_eq!(first.join().unwrap().unwrap(), marked("first"));
    for sharer in sharers {
        assert_eq!(sharer.join().unwrap().unwrap(), marked("first"));
    }
    assert_eq!(*runs.cached(root).unwrap(), marked("first"));
    assert!(runs.roots.lock().unwrap().is_empty(), "nothing kept after");
}

#[test]
fn a_caller_that_needs_the_disk_as_of_now_waits_for_one_more_run_they_all_share() {
    let runs = Arc::new(super::StatusRuns::default());
    let root = Path::new("/fresh");
    let (first, release) = held_run(&runs, root, super::StatusSince::Now, Ok(marked("first")));
    let ran = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fresh = (0..3)
        .map(|_| {
            let (runs, ran) = (runs.clone(), ran.clone());
            std::thread::spawn(move || {
                runs.run(root, super::StatusSince::Now, || {
                    ran.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(marked("after"))
                })
            })
        })
        .collect::<Vec<_>>();
    wait_for_waiters(&runs, root, 3);
    assert_eq!(ran.load(std::sync::atomic::Ordering::SeqCst), 0, "none yet");
    release.send(()).unwrap();
    assert_eq!(first.join().unwrap().unwrap(), marked("first"));
    for caller in fresh {
        assert_eq!(caller.join().unwrap().unwrap(), marked("after"));
    }
    assert_eq!(ran.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(runs.roots.lock().unwrap().is_empty());
}

#[test]
fn a_failed_status_fails_those_sharing_it_and_the_next_runs_again() {
    let runs = Arc::new(super::StatusRuns::default());
    let root = Path::new("/failing");
    let (first, release) = held_run(
        &runs,
        root,
        super::StatusSince::Now,
        Err(crate::error::Error::msg("git broke")),
    );
    let sharer = {
        let runs = runs.clone();
        std::thread::spawn(move || runs.run(root, super::StatusSince::Running, || unreachable!()))
    };
    wait_for_waiters(&runs, root, 1);
    release.send(()).unwrap();
    assert!(first.join().unwrap().is_err());
    let shared = sharer.join().unwrap().unwrap_err();
    assert!(shared.to_string().contains("git broke"), "{shared}");
    assert!(runs.cached(root).is_none(), "a failure is not remembered");
    assert_eq!(
        runs.run(root, super::StatusSince::Running, || Ok(marked("next")))
            .unwrap(),
        marked("next")
    );
}

#[test]
fn a_status_that_panics_does_not_strand_those_waiting() {
    let runs = Arc::new(super::StatusRuns::default());
    let root = Path::new("/panicking");
    let (began_tx, began_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let panicking = {
        let runs = runs.clone();
        std::thread::spawn(move || {
            runs.run(root, super::StatusSince::Now, || {
                began_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                panic!("the parser broke")
            })
        })
    };
    began_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let sharer = {
        let runs = runs.clone();
        std::thread::spawn(move || runs.run(root, super::StatusSince::Running, || unreachable!()))
    };
    wait_for_waiters(&runs, root, 1);
    release_tx.send(()).unwrap();
    assert!(panicking.join().is_err());
    assert!(sharer.join().unwrap().is_err());
    assert!(runs.roots.lock().unwrap().is_empty());
}

#[test]
fn a_repeated_status_shares_the_slow_one_and_a_new_watcher_runs_after_it() {
    let fixture = repo();
    let root = fixture.path().to_path_buf();
    let (files, mut rx) = service();
    let (slow, release) = held_run(
        &files.status_runs,
        &root,
        super::StatusSince::Now,
        Ok(marked("slow")),
    );

    // Each re-show asks again, and shares the run instead of starting git.
    let files = Arc::new(files);
    let repeat = {
        let (files, root) = (files.clone(), root.clone());
        std::thread::spawn(move || files.status(&root))
    };
    wait_for_waiters(&files.status_runs, &root, 1);

    // A new watcher's first status must see the disk after its watches went
    // in, so it waits rather than running alongside.
    files.watch(1, root.clone()).unwrap();
    wait_for_waiters(&files.status_runs, &root, 2);
    assert!(
        rx.try_recv().is_err(),
        "the watcher reports nothing while the slow status runs"
    );

    release.send(()).unwrap();
    assert_eq!(slow.join().unwrap().unwrap(), marked("slow"));
    assert_eq!(repeat.join().unwrap().unwrap(), marked("slow"));
    let first = status_of(&next_event(&mut rx, &root, FILES_STATUS_EVENT));
    assert_ne!(first, marked("slow"), "from a run of its own");
}

#[test]
fn files_worktrees_counts_clean_modified_untracked_and_prunable_checkouts() {
    let fixture = repo();
    let root = fixture.path();
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            ".worktrees/dirty-wt",
            "-b",
            "feat/dirty",
        ],
    );
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            ".worktrees/gone-wt",
            "-b",
            "feat/gone",
        ],
    );
    let dirty = root.join(".worktrees/dirty-wt");
    std::fs::write(dirty.join("a.txt"), "modified\n").unwrap();
    std::fs::write(dirty.join("brand_new.txt"), "untracked\n").unwrap();
    let gone = root.join(".worktrees/gone-wt");
    std::fs::remove_dir_all(&gone).unwrap();

    let (files, _rx) = service();
    let worktrees = files.worktrees(root).unwrap();
    let by_branch = |branch: &str| {
        worktrees
            .iter()
            .find(|w| w.branch.as_deref() == Some(branch))
            .unwrap_or_else(|| panic!("missing worktree {branch}"))
    };
    let main = by_branch("main");
    assert_eq!(main.uncommitted, Some(0));
    assert!(!main.prunable);
    assert_eq!(
        main.path,
        runner_core::app_paths::normalize_checkout_path(root)
    );

    let dirty_entry = by_branch("feat/dirty");
    assert_eq!(dirty_entry.uncommitted, Some(2));
    assert!(!dirty_entry.prunable);
    assert_eq!(
        dirty_entry.path,
        runner_core::app_paths::normalize_checkout_path(&dirty)
    );

    let gone_entry = by_branch("feat/gone");
    assert!(gone_entry.prunable);
    assert_eq!(gone_entry.uncommitted, None);
    assert_eq!(
        gone_entry.path,
        runner_core::app_paths::normalize_checkout_path(&gone)
    );

    // Resolving a removed saved worktree falls back to own checkout and names the removed branch.
    let resolved = super::root::resolve(files.git().as_ref(), Some(&gone), Some(root)).unwrap();
    assert!(resolved.forget_saved);
    let FilesRootOutcome::Root(resolved_root) = resolved.outcome else {
        panic!("expected own root");
    };
    assert_eq!(resolved_root.removed_checkout.as_deref(), Some("feat/gone"));
    assert_eq!(
        resolved_root.own_checkout_top.as_deref(),
        Some(runner_core::app_paths::normalize_checkout_path(root).as_path())
    );
}

#[test]
fn git_metadata_events_refresh_status_for_local_base_remote_refs_and_worktrees() {
    let fixture = repo();
    let root = fixture.path();
    git(root, &["branch", "feat/umbrella"]);
    let head_sha = String::from_utf8(
        std::process::Command::new("git")
            .current_dir(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();

    let (files, mut rx) = service();
    assert_eq!(watch_ready(&files, &mut rx, root).changed, 0);

    // 1. Deleting a local branch emits FILES_STATUS_EVENT even though working-tree status stays clean.
    git(root, &["branch", "-D", "feat/umbrella"]);
    assert_eq!(
        status_of(&next_event(&mut rx, root, FILES_STATUS_EVENT)),
        clean_git_status()
    );
    events_during(&mut rx, root, Duration::from_millis(300));

    // 2. Creating and deleting a remote-tracking ref emits FILES_STATUS_EVENT when working-tree status stays clean.
    git(root, &["update-ref", "refs/remotes/origin/main", &head_sha]);
    assert_eq!(
        status_of(&next_event(&mut rx, root, FILES_STATUS_EVENT)),
        clean_git_status()
    );
    events_during(&mut rx, root, Duration::from_millis(300));

    git(root, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert_eq!(
        status_of(&next_event(&mut rx, root, FILES_STATUS_EVENT)),
        clean_git_status()
    );
    events_during(&mut rx, root, Duration::from_millis(300));

    // 3. Adding and removing a detached linked worktree emits FILES_STATUS_EVENT without touching refs/heads,
    // while index churn inside that linked worktree emits nothing for `root`.
    let outside = tempfile::tempdir().unwrap();
    let linked = outside.path().join("linked-wt");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    assert_eq!(
        status_of(&next_event(&mut rx, root, FILES_STATUS_EVENT)),
        clean_git_status()
    );
    events_during(&mut rx, root, Duration::from_millis(400));

    let runs_before = files.status_runs(root);
    std::fs::write(linked.join("a.txt"), "linked edit\n").unwrap();
    git(&linked, &["add", "a.txt"]);
    let quiet = events_during(
        &mut rx,
        root,
        super::watch::MAX_WAIT + Duration::from_millis(500),
    );
    assert!(quiet.is_empty(), "{quiet:?}");
    #[cfg(not(windows))]
    assert_eq!(files.status_runs(root), runs_before);
    #[cfg(windows)]
    let _ = runs_before;

    git(
        root,
        &["worktree", "remove", "--force", linked.to_str().unwrap()],
    );
    assert_eq!(
        status_of(&next_event(&mut rx, root, FILES_STATUS_EVENT)),
        clean_git_status()
    );
}

#[test]
fn removing_watched_root_emits_changed_and_marks_root_missing() {
    let fixture = repo();
    let root = fixture.path();
    let wt = root.join(".worktrees/wt-watched");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            ".worktrees/wt-watched",
            "-b",
            "feat/watched",
        ],
    );

    let (files, mut rx) = service();
    let _ = watch_ready(&files, &mut rx, &wt);
    std::fs::remove_dir_all(&wt).unwrap();

    // Even while `wt` is still subscribed, missing/delete-pending checks treat it as gone.
    assert!(super::fs::check_root(&wt).is_err());
    let own_missing = super::root::resolve(files.git().as_ref(), None, Some(&wt)).unwrap();
    assert_eq!(
        own_missing.outcome,
        FilesRootOutcome::Missing { path: wt.clone() }
    );
    let saved_missing = super::root::resolve(files.git().as_ref(), Some(&wt), Some(root)).unwrap();
    assert!(saved_missing.forget_saved);

    let root_folder = serde_json::json!([""]);
    let no_paths = serde_json::json!([]);
    next_event_matching(&mut rx, &wt, FILES_CHANGED_EVENT, |event| {
        event.payload["folders"] == root_folder
            && event.payload["paths"] == no_paths
            && event.payload["root_missing"] == serde_json::json!(true)
    });
    files.unwatch(1, &wt);
}

#[test]
fn wsl_rev_parse_translates_leading_slash_common_dir_before_join() {
    use std::path::PathBuf;
    let worktree_dir = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\feat");
    let stdout = "/home/alice/repo/.worktrees/feat\n/home/alice/repo/.git/worktrees/feat\n\n/home/alice/repo/.git\n";
    let parsed = super::git::parse_rev_parse_output(worktree_dir, stdout, Some("Ubuntu"))
        .expect("parsed WSL rev-parse");
    assert_eq!(
        parsed.top,
        PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\feat")
    );
    assert_eq!(
        parsed.git_dir,
        PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.git\worktrees\feat")
    );
    assert_eq!(
        parsed.common_dir,
        PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.git")
    );

    let main_dir = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo");
    let main_stdout = "/home/alice/repo\n/home/alice/repo/.git\n\n.git\n";
    let parsed_main = super::git::parse_rev_parse_output(main_dir, main_stdout, Some("Ubuntu"))
        .expect("parsed main WSL rev-parse");
    assert_eq!(
        parsed_main.common_dir,
        PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.git")
    );
    assert_eq!(parsed_main.prefix, "");

    let sub_dir = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\src");
    let sub_stdout = "/home/alice/repo\n/home/alice/repo/.git\nsrc/\n../.git\n";
    let parsed_sub = super::git::parse_rev_parse_output(sub_dir, sub_stdout, Some("Ubuntu"))
        .expect("parsed subdir WSL rev-parse");
    assert_eq!(
        parsed_sub.common_dir,
        PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.git")
    );
    assert_eq!(parsed_sub.prefix, "src/");

    let symlink_sub = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\link-to-deep");
    let symlink_stdout = "/home/alice/repo\n/home/alice/repo/.git\na/b/\n../../.git\n";
    let parsed_symlink =
        super::git::parse_rev_parse_output(symlink_sub, symlink_stdout, Some("Ubuntu"))
            .expect("parsed symlinked subdir WSL rev-parse");
    assert_eq!(
        parsed_symlink.common_dir,
        PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.git")
    );
    assert_eq!(parsed_symlink.prefix, "a/b/");

    let legacy_sub = Path::new(r"\\wsl$\Ubuntu\home\alice\repo\sub");
    let legacy_stdout = "/home/alice/repo\n/home/alice/repo/.git\nsub/\n../.git\n";
    let parsed_legacy =
        super::git::parse_rev_parse_output(legacy_sub, legacy_stdout, Some("Ubuntu"))
            .expect("parsed legacy wsl$ rev-parse");
    assert_eq!(
        parsed_legacy.common_dir,
        PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.git")
    );
}

#[test]
fn wsl_stopped_root_returns_wsl_stopped_and_preserves_recent_folders() {
    use std::path::PathBuf;
    let core = crate::test_support::test_core();
    // Explicitly mark no distros running so \\wsl.localhost\Ubuntu\… is Stopped.
    core.wsl.set_test_running_distros(Some(&[]));
    let stopped_path = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo");

    let resolved = super::resolve_root_bounded(&core, None, Some(stopped_path.clone()), false)
        .expect("non-waking resolve");
    assert_eq!(
        resolved.outcome,
        FilesRootOutcome::WslStopped {
            path: stopped_path.clone(),
            distro: "Ubuntu".into(),
        }
    );
    assert!(!resolved.forget_saved);

    // prepare_watch must return a dormant handle without touching \\wsl.localhost.
    let prepared = core
        .files
        .prepare_watch(&stopped_path)
        .expect("dormant prepare_watch");
    assert!(prepared.wsl_dormant);
    assert_eq!(prepared.wsl_distro.as_deref(), Some("Ubuntu"));
    assert!(prepared.git.is_some());

    // recent_folders must retain stopped WSL2 paths without pruning or waking them.
    crate::db::push_files_recent_folder(&core.db, &stopped_path).unwrap();
    let recents = super::recent_folders(&core).unwrap();
    assert!(recents.contains(&stopped_path), "recents={recents:?}");

    // Passive worktree_checkout_state must return Plain without waking the distro.
    let checkout = core
        .files
        .worktree_checkout_state(&stopped_path, None)
        .expect("non-waking checkout state");
    assert_eq!(
        checkout,
        runner_core::protocol::worktree::WorktreeCheckout::Plain { missing: false }
    );
}

#[test]
fn wsl_watched_lru_caps_at_128_and_evicts_least_recently_accessed() {
    use std::path::PathBuf;
    let lru: super::WslWatchedLru = Default::default();
    let root = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo");
    let alias = PathBuf::from(r"\\wsl$\UBUNTU\home\alice\repo\");
    let native = PathBuf::from("/tmp/native-repo");
    assert_eq!(super::wsl_lru_key(&native), None);
    let key = super::wsl_lru_key(&root).expect("WSL UNC root produces lexical key");
    assert_eq!(Some(key.clone()), super::wsl_lru_key(&alias));
    for i in 0..140 {
        super::record_wsl_lru_entry(&lru, &root, &format!("src/file_{i}.rs"), None);
    }
    // Re-touch the current oldest surviving entry (`file_12`) via alias so `file_13` becomes oldest.
    super::record_wsl_lru_entry(&lru, &alias, "src/file_12.rs", None);
    super::record_wsl_lru_entry(&lru, &root, "src/new_file.rs", None);

    let guard = lru.lock().unwrap();
    let entries = guard.get(&key).unwrap();
    assert_eq!(entries.len(), super::WSL_WATCH_LRU_LIMIT);
    assert!(entries.iter().any(|(p, _)| p == "src/file_12.rs"));
    assert!(entries.iter().any(|(p, _)| p == "src/new_file.rs"));
    assert!(!entries.iter().any(|(p, _)| p == "src/file_0.rs"));
    assert!(!entries.iter().any(|(p, _)| p == "src/file_13.rs"));
}

#[test]
fn unwatch_and_client_gone_on_native_roots_perform_zero_fs_syscalls() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core();

    core.files.watch(1, dir_a.path().to_path_buf()).unwrap();
    core.files.watch(2, dir_b.path().to_path_buf()).unwrap();
    let watched_a = core
        .files
        .watched_roots()
        .into_iter()
        .find(|p| p.ends_with(dir_a.path().file_name().unwrap()))
        .unwrap();

    runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
        core.files.unwatch(1, &watched_a);
        core.files.client_gone(2);
    });
    assert!(core.files.watched_roots().is_empty());
}

fn recorded_subcommand(cmd: &super::git::RecordedGitCommand) -> Option<&str> {
    let mut i = 0;
    while i < cmd.args.len() {
        let arg = cmd.args[i].as_str();
        if arg == "-c" || arg == "-C" {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(arg);
    }
    None
}

#[test]
fn files_watch_and_watched_status_dedup_rev_parse_and_initial_status() {
    let fixture = repo();
    let root = fixture.path();
    std::fs::write(root.join("a.txt"), "a\nedited\n").unwrap();
    let (files, mut rx) = service();

    // First subscriber: prepare_watch + subscribe + wait_watches_installed + watched_status.
    let (first_status, first_cmds) = super::git::record_git_commands(|| {
        let prepared = files.prepare_watch(root).unwrap();
        let readiness = files.subscribe(1, root.to_path_buf(), prepared).unwrap();
        readiness.wait_watches_installed();
        let status = files.watched_status(root).unwrap();
        // Also verify initial FILES_STATUS_EVENT carries initial = true.
        let initial_ev = next_event(&mut rx, root, FILES_STATUS_EVENT);
        let parsed: runner_core::protocol::files::FilesStatusChanged =
            serde_json::from_value(initial_ev.payload).unwrap();
        assert!(parsed.initial, "initial watch status must set initial=true");
        assert_ne!(parsed.watch_id, 0);
        assert_eq!(parsed.flush_seq, None);
        status
    });
    assert_eq!(
        sorted(&first_status),
        vec![entry("a.txt", FileStatus::Modified)]
    );

    let rev_parse_count = first_cmds
        .iter()
        .filter(|c| recorded_subcommand(c) == Some("rev-parse"))
        .count();
    let status_count = first_cmds
        .iter()
        .filter(|c| recorded_subcommand(c) == Some("status"))
        .count();
    assert_eq!(
        rev_parse_count, 1,
        "prepare_watch RepoPaths must be reused by RootWatch: {first_cmds:#?}"
    );
    let expected_initial_status_runs = if cfg!(target_os = "linux") { 2 } else { 1 };
    assert_eq!(
        status_count, expected_initial_status_runs,
        "expected {expected_initial_status_runs} git status runs on initial watch+watched_status: {first_cmds:#?}"
    );

    // Second subscriber on the already-watched checkout: 0 additional git status calls.
    let (second_status, second_cmds) = super::git::record_git_commands(|| {
        let prepared = files.prepare_watch(root).unwrap();
        let readiness = files.subscribe(2, root.to_path_buf(), prepared).unwrap();
        readiness.wait_watches_installed();
        files.watched_status(root).unwrap()
    });
    assert_eq!(sorted(&second_status), sorted(&first_status));
    let second_status_count = second_cmds
        .iter()
        .filter(|c| recorded_subcommand(c) == Some("status"))
        .count();
    assert_eq!(
        second_status_count, 0,
        "second subscriber watched_status must reuse cached watcher status: {second_cmds:#?}"
    );

    // Explicit `files.status` still executes a fresh `git status`.
    let (explicit_status, explicit_cmds) =
        super::git::record_git_commands(|| files.status(root).unwrap());
    assert_eq!(sorted(&explicit_status), sorted(&first_status));
    let explicit_status_count = explicit_cmds
        .iter()
        .filter(|c| recorded_subcommand(c) == Some("status"))
        .count();
    assert_eq!(explicit_status_count, 1, "{explicit_cmds:#?}");

    files.unwatch(1, root);
    files.unwatch(2, root);
}

#[test]
fn broken_git_index_propagates_error_invalidates_cache_and_recovers_cleanly() {
    // Part A: broken `.git/index` at initial startup propagates Err without emitting
    // a default success status, then emits an observable recovery event when repaired.
    {
        let fixture = repo();
        let root = fixture.path();
        let index_path = root.join(".git/index");
        let saved_index = std::fs::read(&index_path).unwrap();
        std::fs::write(&index_path, b"CORRUPT_GIT_INDEX").unwrap();

        let (files, mut rx) = service();
        let prepared = files.prepare_watch(root).unwrap();
        let readiness = files.subscribe(1, root.to_path_buf(), prepared).unwrap();
        readiness.wait_watches_installed();

        let err = files
            .watched_status(root)
            .expect_err("broken .git/index must fail initial watched_status");
        assert!(!err.to_string().is_empty());

        // Must NOT emit a default FILES_STATUS_EVENT masking the failure.
        let spurious = events_during(&mut rx, root, Duration::from_millis(300));
        assert!(
            !spurious.iter().any(|ev| ev.name == FILES_STATUS_EVENT),
            "broken initial status must not emit FILES_STATUS_EVENT: {spurious:?}"
        );

        // Repair `.git/index`: watcher must recover and emit FILES_STATUS_EVENT even
        // though the recovered status equals clean_git_status().
        std::fs::write(&index_path, &saved_index).unwrap();
        let recovered_ev = next_event(&mut rx, root, FILES_STATUS_EVENT);
        let parsed: runner_core::protocol::files::FilesStatusChanged =
            serde_json::from_value(recovered_ev.payload).unwrap();
        assert_eq!(parsed.status, clean_git_status());
        assert!(!parsed.initial);
        assert_eq!(files.watched_status(root).unwrap(), clean_git_status());
        files.unwatch(1, root);
    }

    // Part B: healthy watch -> `.git/index` breaks later -> invalidates prior cached Ok
    // (no default event emitted) -> repairing `.git/index` emits recovery event.
    {
        let fixture = repo();
        let root = fixture.path();
        let index_path = root.join(".git/index");
        let saved_index = std::fs::read(&index_path).unwrap();

        let (files, mut rx) = service();
        assert_eq!(watch_ready(&files, &mut rx, root), clean_git_status());
        assert_eq!(files.watched_status(root).unwrap(), clean_git_status());

        let runs_before = files.status_runs(root);
        std::fs::write(&index_path, b"CORRUPT_GIT_INDEX_LATER").unwrap();

        // Wait until the watcher actually ran git status and saw the failure.
        let deadline = Instant::now() + Duration::from_secs(15);
        while files.status_runs(root) <= runs_before {
            assert!(
                Instant::now() < deadline,
                "watcher never ran git status after corrupting .git/index"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        // Wait until latest_status is updated to Err so watched_status fails instead
        // of returning the stale pre-failure Ok(clean_git_status()).
        let deadline = Instant::now() + Duration::from_secs(5);
        while files.watched_status(root).is_ok() {
            assert!(
                Instant::now() < deadline,
                "later git status failure never invalidated cached Ok in WatchReadiness"
            );
            std::thread::sleep(Duration::from_millis(15));
        }

        let spurious = events_during(&mut rx, root, Duration::from_millis(300));
        assert!(
            !spurious.iter().any(|ev| ev.name == FILES_STATUS_EVENT),
            "failed refresh must not emit FILES_STATUS_EVENT: {spurious:?}"
        );

        // Repair `.git/index`: watcher must emit FILES_STATUS_EVENT even though
        // status matches the earlier clean clean_git_status().
        std::fs::write(&index_path, &saved_index).unwrap();
        let recovered_ev = next_event(&mut rx, root, FILES_STATUS_EVENT);
        let parsed: runner_core::protocol::files::FilesStatusChanged =
            serde_json::from_value(recovered_ev.payload).unwrap();
        assert_eq!(parsed.status, clean_git_status());
        assert_eq!(parsed.flush_seq, None);
        assert!(!parsed.initial);
        assert_eq!(files.watched_status(root).unwrap(), clean_git_status());
        files.unwatch(1, root);
    }
}

#[test]
fn missing_or_stopped_wsl_root_settles_readiness_without_stranding_or_waking() {
    use std::path::PathBuf;

    // 1. Stopped WSL distro settles dormant readiness immediately without waking.
    let core = crate::test_support::test_core();
    core.wsl.set_test_running_distros(Some(&[]));
    let stopped_path = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo");
    let prepared = core.files.prepare_watch(&stopped_path).unwrap();
    assert!(prepared.wsl_dormant);
    let readiness = core
        .files
        .subscribe(1, stopped_path.clone(), prepared)
        .unwrap();
    readiness.wait_watches_installed();
    assert_eq!(
        core.files.watched_status(&stopped_path).unwrap(),
        GitStatus::default()
    );
    core.files.unwatch(1, &stopped_path);

    // 2. Running WSL distro whose watched path is missing settles readiness with
    //    `latest_status = None` so `watched_status` does not strand and reports the error.
    let core_missing = crate::test_support::test_core();
    core_missing.wsl.set_test_running_distros(Some(&["Ubuntu"]));
    let missing_wsl = tempfile::tempdir().unwrap().path().join("gone-wsl-root");
    let prepared_missing = super::PreparedWatch {
        git: None,
        root_canonical: missing_wsl.clone(),
        repo: None,
        checkout_top: None,
        wsl_distro: Some("Ubuntu".into()),
        wsl_dormant: false,
    };
    let readiness = core_missing
        .files
        .subscribe(1, missing_wsl.clone(), prepared_missing)
        .unwrap();
    readiness.wait_watches_installed();
    assert!(
        core_missing.files.watched_status(&missing_wsl).is_err(),
        "missing WSL root must settle readiness and report missing-folder error"
    );
    core_missing.files.unwatch(1, &missing_wsl);
}

#[test]
fn watch_events_carry_matching_correlation_tokens_and_initial_flag() {
    use runner_core::protocol::files::{FilesChanged, FilesStatusChanged};

    let fixture = repo();
    let root = fixture.path();
    std::fs::write(root.join("second.txt"), "second\n").unwrap();
    git(root, &["add", "second.txt"]);
    git(root, &["commit", "-q", "-m", "second"]);
    git(root, &["branch", "temp-meta-branch"]);
    let (files, mut rx) = service();

    // 1. Initial watch status carries non-zero watch_id, flush_seq: None, initial: true.
    let prepared = files.prepare_watch(root).unwrap();
    let readiness = files.subscribe(1, root.to_path_buf(), prepared).unwrap();
    readiness.wait_watches_installed();
    let initial_ev = next_event(&mut rx, root, FILES_STATUS_EVENT);
    let initial_status: FilesStatusChanged = serde_json::from_value(initial_ev.payload).unwrap();
    assert_ne!(initial_status.watch_id, 0);
    assert_eq!(initial_status.flush_seq, None);
    assert!(initial_status.initial);
    let watch_id = initial_status.watch_id;
    events_during(&mut rx, root, Duration::from_millis(700));

    // 2. Disk edit flush emits matching (watch_id, Some(flush_seq)) on files/changed and files/status.
    std::fs::write(root.join("a.txt"), "a\ncorrelated edit\n").unwrap();
    let events = events_during(
        &mut rx,
        root,
        super::watch::MAX_WAIT + Duration::from_secs(1),
    );
    let changed_ev = events
        .iter()
        .find(|ev| ev.name == FILES_CHANGED_EVENT)
        .expect("disk edit must emit files/changed");
    let status_ev = events
        .iter()
        .find(|ev| ev.name == FILES_STATUS_EVENT)
        .expect("disk edit must emit files/status");
    let changed: FilesChanged = serde_json::from_value(changed_ev.payload.clone()).unwrap();
    let status: FilesStatusChanged = serde_json::from_value(status_ev.payload.clone()).unwrap();
    assert_eq!(changed.watch_id, watch_id);
    assert_eq!(status.watch_id, watch_id);
    assert!(changed.flush_seq.is_some(), "changed={changed:?}");
    assert_eq!(status.flush_seq, changed.flush_seq);
    assert!(!status.initial);

    // 3. Pure git-metadata flush (branch deletion + soft reset) emits flush_seq: None.
    git(root, &["branch", "-D", "temp-meta-branch"]);
    let meta_ev = next_event(&mut rx, root, FILES_STATUS_EVENT);
    let meta_status: FilesStatusChanged = serde_json::from_value(meta_ev.payload).unwrap();
    assert_eq!(meta_status.watch_id, watch_id);
    assert_eq!(meta_status.flush_seq, None);
    assert!(!meta_status.initial);
    events_during(&mut rx, root, Duration::from_millis(300));

    git(root, &["reset", "--soft", "HEAD~1"]);
    let ref_ev = next_event(&mut rx, root, FILES_STATUS_EVENT);
    let ref_status: FilesStatusChanged = serde_json::from_value(ref_ev.payload).unwrap();
    assert_eq!(ref_status.watch_id, watch_id);
    assert_eq!(ref_status.flush_seq, None);
    assert!(!ref_status.initial);

    files.unwatch(1, root);
}

#[test]
fn deleting_a_local_branch_emits_one_metadata_status_without_duplicate_refresh() {
    use runner_core::protocol::files::FilesStatusChanged;

    let fixture = repo();
    let root = fixture.path();
    git(root, &["switch", "-c", "qa-feature"]);
    std::fs::write(root.join("commit-one.txt"), "one\n").unwrap();
    git(root, &["add", "commit-one.txt"]);
    git(root, &["commit", "-q", "-m", "first branch commit"]);
    git(root, &["branch", "qa-base"]);
    git(root, &["branch", "qa-base-retry"]);
    git(root, &["branch", "solo/drop"]);
    git(root, &["branch", "feat/keep"]);
    git(root, &["branch", "feat/drop"]);
    let head_sha = git(root, &["rev-parse", "HEAD"]).trim().to_owned();
    git(root, &["update-ref", "refs/remotes/origin/main", &head_sha]);
    std::fs::write(root.join("commit-two.txt"), "two\n").unwrap();
    git(root, &["add", "commit-two.txt"]);
    git(root, &["commit", "-q", "-m", "second branch commit"]);
    // Keep dirty working-tree entries matching C3 so metadata-only events carry non-empty status.
    std::fs::write(root.join("a.txt"), "a\nmodified\n").unwrap();
    std::fs::write(root.join("untracked.txt"), "untracked\n").unwrap();

    let (files, mut rx) = service();
    let baseline = watch_ready(&files, &mut rx, root);
    assert_eq!(baseline.changed, 2);

    for (label, args) in [
        ("branch -d qa-base", &["branch", "-d", "qa-base"][..]),
        (
            "branch -d qa-base-retry",
            &["branch", "-d", "qa-base-retry"][..],
        ),
        ("branch -d solo/drop", &["branch", "-d", "solo/drop"][..]),
        ("branch -d feat/drop", &["branch", "-d", "feat/drop"][..]),
        (
            "pack-refs --all --prune",
            &["pack-refs", "--all", "--prune"][..],
        ),
        (
            "switch -c qa-same-head",
            &["switch", "-c", "qa-same-head"][..],
        ),
    ] {
        let runs_before = files.status_runs(root);
        git(root, args);
        let ev = next_event(&mut rx, root, FILES_STATUS_EVENT);
        let parsed: FilesStatusChanged = serde_json::from_value(ev.payload).unwrap();
        assert_eq!(parsed.flush_seq, None, "{label}");
        assert!(!parsed.initial, "{label}");
        assert_eq!(sorted(&parsed.status), sorted(&baseline), "{label}");

        // Observe well past DEBOUNCE + git status (the ~306 ms NTFS deferred dir-modify window),
        // well below the 10 s Windows safety-net poll.
        let trailing = events_during(&mut rx, root, Duration::from_millis(1200));
        assert!(
            trailing.is_empty(),
            "`{label}` must emit exactly one metadata status, got trailing: {trailing:?}"
        );
        assert_eq!(
            files.status_runs(root),
            runs_before + 1,
            "`{label}` must run watcher git status exactly once"
        );
    }

    files.unwatch(1, root);
}

fn create_fake_git_exe(dir: &Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    {
        std::fs::write(&path, "@echo off\r\nexit /b 0\r\n").unwrap();
    }
    path
}

#[test]
fn files_service_git_caches_lookup_and_invalidates_on_env_and_binary_changes() {
    let dir1 = tempfile::tempdir().unwrap();
    let dir2 = tempfile::tempdir().unwrap();
    let isolated_env = |path: &Path| LoginShellEnv {
        path: Some(path.display().to_string()),
        vars: [(
            crate::runtime_status::TEST_ISOLATE_PATH_ENV.into(),
            "1".into(),
        )]
        .into(),
    };
    let shell_env = Arc::new(RwLock::new(isolated_env(dir1.path())));
    let files = FilesService::new(Arc::clone(&shell_env), EventChannel::new());
    // Pin PATHEXT deterministically across platforms so Windows tests match exact
    // PATHEXT spelling (`.CMD;.BAT`) without depending on ambient PATHEXT order.
    files.set_test_pathext(Some(Some(".CMD;.BAT".into())));

    // 1. Missing git is not permanently cached; late installation is picked up immediately.
    assert!(!files
        .git_missing_logged
        .load(std::sync::atomic::Ordering::Relaxed));
    assert!(files.git().is_none());
    assert!(files
        .git_missing_logged
        .load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(files.git_probe_count(), 1);
    assert!(files.git().is_none());
    assert_eq!(files.git_probe_count(), 2);

    // 2. WSL2 lookup returns in-distro git without probing host PATH.
    let wsl_root = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo");
    let wsl_git = files.git_for(wsl_root).expect("WSL git handle");
    assert_eq!(wsl_git.wsl_distro(), Some("Ubuntu"));
    assert_eq!(files.git_probe_count(), 2);

    // 3. Once git appears on PATH, FilesService::git() and GitLookup clones share the cache.
    #[cfg(windows)]
    let exe1 = create_fake_git_exe(dir1.path(), "git.CMD");
    #[cfg(not(windows))]
    let exe1 = create_fake_git_exe(dir1.path(), "git");

    let git1 = files.git().expect("git discovered after late install");
    assert_eq!(git1.exe(), Some(exe1.as_path()));
    assert_eq!(files.git_probe_count(), 3);

    let cloned_lookup = files.git_lookup();
    assert_eq!(files.git().unwrap().exe(), Some(exe1.as_path()));
    assert_eq!(cloned_lookup.find().unwrap().exe(), Some(exe1.as_path()));
    assert_eq!(files.git_probe_count(), 3);

    // 4. Changing PATHEXT invalidates the cache (and changes resolution order on Windows).
    #[cfg(windows)]
    let exe1_alt = create_fake_git_exe(dir1.path(), "git.BAT");
    files.set_test_pathext(Some(Some(".BAT;.CMD".into())));
    let after_pathext = files.git().expect("git after PATHEXT change");
    assert_eq!(files.git_probe_count(), 4);
    #[cfg(windows)]
    assert_eq!(after_pathext.exe(), Some(exe1_alt.as_path()));
    #[cfg(not(windows))]
    assert_eq!(after_pathext.exe(), Some(exe1.as_path()));
    assert!(files.git().is_some());
    assert_eq!(files.git_probe_count(), 4);

    // Restore `.CMD;.BAT` and keep it deterministic through the fallback checks below.
    files.set_test_pathext(Some(Some(".CMD;.BAT".into())));
    let after_pathext_2 = files.git().expect("git after second PATHEXT change");
    assert_eq!(files.git_probe_count(), 5);
    assert_eq!(after_pathext_2.exe(), Some(exe1.as_path()));

    // 5. Changing PATH invalidates the cache and picks the new executable.
    #[cfg(windows)]
    let exe2 = create_fake_git_exe(dir2.path(), "git.CMD");
    #[cfg(not(windows))]
    let exe2 = create_fake_git_exe(dir2.path(), "git");
    let joined = std::env::join_paths([dir2.path(), dir1.path()])
        .unwrap()
        .to_string_lossy()
        .into_owned();
    shell_env.write().unwrap().path = Some(joined);

    let git2 = files.git().expect("git after PATH change");
    assert_eq!(git2.exe(), Some(exe2.as_path()));
    let probes_after_path = files.git_probe_count();
    assert_eq!(files.git().unwrap().exe(), Some(exe2.as_path()));
    assert_eq!(files.git_probe_count(), probes_after_path);

    // 6. Removing the cached executable invalidates the stale entry and falls back to dir1.
    std::fs::remove_file(&exe2).unwrap();
    let fallback = files.git().expect("fallback git after exe2 removal");
    assert_eq!(fallback.exe(), Some(exe1.as_path()));
    assert_eq!(files.git_probe_count(), probes_after_path + 1);
    assert_eq!(files.git().unwrap().exe(), Some(exe1.as_path()));
    assert_eq!(files.git_probe_count(), probes_after_path + 1);

    // 7. Removing the remaining executable returns None, and re-creating it recovers.
    std::fs::remove_file(&exe1).unwrap();
    #[cfg(windows)]
    std::fs::remove_file(&exe1_alt).unwrap();
    assert!(files.git().is_none());
    assert_eq!(files.git_probe_count(), probes_after_path + 2);

    #[cfg(windows)]
    let exe1_recreated = create_fake_git_exe(dir1.path(), "git.CMD");
    #[cfg(not(windows))]
    let exe1_recreated = create_fake_git_exe(dir1.path(), "git");
    let recovered = files.git().expect("git recovered after reinstall");
    assert_eq!(recovered.exe(), Some(exe1_recreated.as_path()));
    assert_eq!(files.git_probe_count(), probes_after_path + 3);

    // 8. `hold_next_git_find` still gates calls even when the cache is warm.
    let (entered, release) = files.hold_next_git_find();
    let lookup = files.git_lookup();
    let handle = std::thread::spawn(move || lookup.find());
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("git_find_gate entered on warm cache");
    release.send(()).unwrap();
    assert_eq!(
        handle.join().unwrap().unwrap().exe(),
        Some(exe1_recreated.as_path())
    );
    assert_eq!(files.git_probe_count(), probes_after_path + 3);
}

#[test]
fn git_files_filters_via_git_without_stating_clean_tracked_files() {
    let fixture = repo();
    let path = fixture.path();

    // Add 30 clean tracked files plus symlinks (including broken and dir symlinks).
    std::fs::create_dir_all(path.join("tracked")).unwrap();
    for i in 0..30 {
        std::fs::write(path.join(format!("tracked/f{i:02}.txt")), format!("v{i}\n")).unwrap();
    }
    std::fs::write(path.join("rep_empty_dir"), "was file\n").unwrap();
    std::fs::write(path.join("rep_nonempty_dir"), "was file\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("a.txt", path.join("link_file")).unwrap();
        std::os::unix::fs::symlink("src", path.join("link_dir")).unwrap();
        std::os::unix::fs::symlink("does_not_exist", path.join("broken_link")).unwrap();
        std::fs::write(path.join("file_to_broken_link"), "was file\n").unwrap();
    }
    git(path, &["add", "-A"]);
    git(path, &["commit", "-q", "-m", "add tracked corpus"]);

    // Deleted tracked file, submodule (`160000`), nested git repo, ignored & untracked files.
    std::fs::remove_file(path.join("old.txt")).unwrap();
    std::fs::create_dir_all(path.join("submod")).unwrap();
    let gitlink = format!("160000,{},submod", "b".repeat(40));
    git(path, &["update-index", "--add", "--cacheinfo", &gitlink]);
    let nested = path.join("nested_repo");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "main"]);
    std::fs::write(nested.join("inner.txt"), "inner\n").unwrap();
    std::fs::write(path.join("untracked.txt"), "u\n").unwrap();
    std::fs::write(path.join("ignored.log"), "ignored\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("missing_u", path.join("u_broken_link")).unwrap();
        std::os::unix::fs::symlink("src", path.join("u_dir_link")).unwrap();
    }

    // With no dirty modified entries, `Git::files` performs ZERO `symlink_metadata` stats.
    let ((files, truncated), stats) = super::git::count_file_on_disk_stats(|| {
        fixture
            .git
            .files(path, &mut IndexBudget::default())
            .unwrap()
    });
    assert!(!truncated);
    assert_eq!(
        stats, 0,
        "clean tracked files, untracked files, deleted files, submodules, and nested repos should require zero file_on_disk stats"
    );
    assert!(files.contains(&"tracked/f00.txt".to_owned()));
    assert!(files.contains(&"tracked/f29.txt".to_owned()));
    assert!(files.contains(&"untracked.txt".to_owned()));
    assert!(!files.contains(&"old.txt".to_owned()));
    assert!(!files.contains(&"submod".to_owned()));
    assert!(!files.iter().any(|p| p.starts_with("nested_repo")));
    assert!(!files.contains(&"ignored.log".to_owned()));
    #[cfg(unix)]
    {
        assert!(files.contains(&"link_file".to_owned()));
        assert!(files.contains(&"link_dir".to_owned()));
        assert!(files.contains(&"broken_link".to_owned()));
        assert!(files.contains(&"u_broken_link".to_owned()));
        assert!(files.contains(&"u_dir_link".to_owned()));
    }

    // Dirty typechanges: tracked files replaced by empty/non-empty dirs are omitted,
    // modified tracked files and tracked-file-replaced-by-broken-symlink are kept,
    // and only those dirty entries are stat'd (not the 30+ clean tracked files).
    std::fs::remove_file(path.join("rep_empty_dir")).unwrap();
    std::fs::create_dir(path.join("rep_empty_dir")).unwrap();
    std::fs::remove_file(path.join("rep_nonempty_dir")).unwrap();
    std::fs::create_dir(path.join("rep_nonempty_dir")).unwrap();
    std::fs::write(path.join("rep_nonempty_dir/child.txt"), "child\n").unwrap();
    std::fs::write(path.join("a.txt"), "modified\n").unwrap();
    #[cfg(unix)]
    {
        std::fs::remove_file(path.join("file_to_broken_link")).unwrap();
        std::os::unix::fs::symlink("nowhere", path.join("file_to_broken_link")).unwrap();
    }

    let ((files, truncated), stats) = super::git::count_file_on_disk_stats(|| {
        fixture
            .git
            .files(path, &mut IndexBudget::default())
            .unwrap()
    });
    assert!(!truncated);
    assert!(!files.contains(&"rep_empty_dir".to_owned()));
    assert!(!files.contains(&"rep_nonempty_dir".to_owned()));
    assert!(files.contains(&"rep_nonempty_dir/child.txt".to_owned()));
    assert!(files.contains(&"a.txt".to_owned()));
    #[cfg(unix)]
    assert!(files.contains(&"file_to_broken_link".to_owned()));
    let expected_dirty = if cfg!(unix) { 4 } else { 3 };
    assert_eq!(
        stats, expected_dirty,
        "only dirty modified/typechanged entries should be stat'd, not clean tracked files"
    );
}

#[test]
fn git_files_deduplicates_unmerged_stages_and_enforces_exact_index_budget() {
    let fixture = repo();
    let path = fixture.path();

    // Create a 3-way merge conflict producing stages 1, 2, and 3 on multiple files.
    git(path, &["checkout", "-q", "-b", "other"]);
    std::fs::write(path.join("a.txt"), "other a\n").unwrap();
    std::fs::write(path.join("old.txt"), "other old\n").unwrap();
    git(path, &["commit", "-q", "-am", "other changes"]);

    git(path, &["checkout", "-q", "main"]);
    std::fs::write(path.join("a.txt"), "main a\n").unwrap();
    std::fs::write(path.join("old.txt"), "main old\n").unwrap();
    git(path, &["commit", "-q", "-am", "main changes"]);

    let merge = std::process::Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
            "merge",
            "other",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(!merge.status.success(), "expected merge conflict");

    // Prove the merge actually left multi-stage unmerged entries (stages 1, 2, 3)
    // in the index for both `a.txt` and `old.txt` before deleting `old.txt`.
    let unmerged = git(path, &["ls-files", "-u"]);
    for target in ["a.txt", "old.txt"] {
        for stage in ["1", "2", "3"] {
            assert!(
                unmerged
                    .lines()
                    .any(|line| line.ends_with(&format!(" {stage}\t{target}"))),
                "expected stage {stage} unmerged entry for {target} in:\n{unmerged}"
            );
        }
    }

    // Delete one conflicted file on disk; keep the other conflicted file present.
    std::fs::remove_file(path.join("old.txt")).unwrap();

    let (all_files, truncated) = fixture
        .git
        .files(path, &mut IndexBudget::default())
        .unwrap();
    assert!(!truncated);
    assert_eq!(
        all_files,
        [".gitignore", "a.txt", "bin.dat", "src/deep/x.rs"]
    );

    // Budget entry count includes deleted `old.txt` (5 distinct index paths total),
    // and multi-stage `a.txt` + `old.txt` each consume only ONE budget slot.
    let (exact_count, truncated) = fixture
        .git
        .files(path, &mut IndexBudget::new(5, 64 * 1024))
        .unwrap();
    assert!(!truncated);
    assert_eq!(exact_count, all_files);

    let (one_short, truncated) = fixture
        .git
        .files(path, &mut IndexBudget::new(4, 64 * 1024))
        .unwrap();
    assert!(truncated);
    assert!(one_short.len() < all_files.len());

    // Exact byte budget matches the JSON-encoded bytes of the 5 distinct paths,
    // without `--stage` OID metadata reducing the budget.
    let exact_bytes: usize = [".gitignore", "a.txt", "bin.dat", "old.txt", "src/deep/x.rs"]
        .iter()
        .map(|p| p.len() + 3)
        .sum();
    let (exact_by_bytes, truncated) = fixture
        .git
        .files(path, &mut IndexBudget::new(100, exact_bytes))
        .unwrap();
    assert!(!truncated);
    assert_eq!(exact_by_bytes, all_files);

    let (_, truncated) = fixture
        .git
        .files(path, &mut IndexBudget::new(100, exact_bytes - 1))
        .unwrap();
    assert!(truncated);
}

#[cfg(unix)]
#[test]
fn git_files_falls_back_on_legacy_git_without_no_deduplicate_and_caches_fallback() {
    use std::os::unix::fs::PermissionsExt;

    let real = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real = String::from_utf8(real.stdout).unwrap().trim().to_owned();

    let wrapper_dir = tempfile::tempdir().unwrap();
    let d = wrapper_dir.path().display();
    let script = format!(
        "#!/bin/sh\n\
         echo \"$*\" >> \"{d}/runs\"\n\
         for arg in \"$@\"; do\n\
           if [ \"$arg\" = \"--no-deduplicate\" ]; then\n\
             echo 'error: unknown option --no-deduplicate' >&2\n\
             exit 129\n\
           fi\n\
         done\n\
         exec \"{real}\" \"$@\"\n"
    );
    let wrapper_git = wrapper_dir.path().join("git");
    std::fs::write(&wrapper_git, script).unwrap();
    std::fs::set_permissions(&wrapper_git, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fixture = repo();
    let path = fixture.path();
    // Name deleted and replaced-by-dir entries so they sort BEFORE clean files,
    // proving a truncated budget cannot miss them even on legacy Git < 2.31.
    std::fs::write(path.join("00_del.txt"), "del\n").unwrap();
    std::fs::write(path.join("01_rep_dir"), "dir\n").unwrap();
    for i in 0..20 {
        std::fs::write(path.join(format!("tracked_{i:02}.txt")), format!("{i}\n")).unwrap();
    }
    git(path, &["add", "-A"]);
    git(path, &["commit", "-q", "-m", "legacy corpus"]);

    std::fs::remove_file(path.join("00_del.txt")).unwrap();
    std::fs::remove_file(path.join("01_rep_dir")).unwrap();
    std::fs::create_dir(path.join("01_rep_dir")).unwrap();
    std::fs::create_dir_all(path.join("submod")).unwrap();
    let gitlink = format!("160000,{},submod", "c".repeat(40));
    git(path, &["update-index", "--add", "--cacheinfo", &gitlink]);
    std::fs::write(path.join("untracked.txt"), "u\n").unwrap();

    let env = LoginShellEnv {
        path: Some(wrapper_dir.path().display().to_string()),
        vars: [(
            crate::runtime_status::TEST_ISOLATE_PATH_ENV.into(),
            "1".into(),
        )]
        .into(),
    };
    let files = FilesService::new(Arc::new(RwLock::new(env)), EventChannel::new());

    // First call probes `--no-deduplicate` (exit 129), falls back to the 2-step legacy
    // path (3 invocations total), and remembers the fallback on `FilesService`.
    let ((listed, truncated), stats) = super::git::count_file_on_disk_stats(|| {
        files
            .git()
            .unwrap()
            .files(path, &mut IndexBudget::default())
            .unwrap()
    });
    assert!(!truncated);
    assert!(!listed.contains(&"00_del.txt".to_owned()));
    assert!(!listed.contains(&"01_rep_dir".to_owned()));
    assert!(!listed.contains(&"submod".to_owned()));
    assert!(listed.contains(&"untracked.txt".to_owned()));
    assert!(listed.contains(&"tracked_00.txt".to_owned()));
    assert!(listed.contains(&"tracked_19.txt".to_owned()));
    assert_eq!(
        stats, 1,
        "legacy path should stat only dirty non-deleted `01_rep_dir`, not 20+ clean tracked files"
    );
    assert_eq!(
        runs(wrapper_dir.path()),
        3,
        "first call: 1 refused --no-deduplicate probe + 2 legacy steps"
    );

    // Second call skips the 129 probe and runs only the 2 legacy steps, and a truncated
    // budget covering `.gitignore`, `00_del.txt`, `01_rep_dir`, `untracked.txt` still
    // omits the deleted and directory-replaced entries cleanly.
    let before = runs(wrapper_dir.path());
    let (prefix_files, truncated) = files
        .git()
        .unwrap()
        .files(path, &mut IndexBudget::new(4, 1024))
        .unwrap();
    assert!(truncated);
    assert!(!prefix_files.contains(&"00_del.txt".to_owned()));
    assert!(!prefix_files.contains(&"01_rep_dir".to_owned()));
    assert_eq!(
        runs(wrapper_dir.path()) - before,
        2,
        "subsequent calls remember the legacy fallback and skip the 129 probe"
    );
}

#[test]
fn explicit_path_resolution_dormant_wsl_wake_and_shared_checkout_watch() {
    let fixture = repo();
    let sub = fixture.path().join("src/nested");
    std::fs::create_dir_all(&sub).unwrap();
    let core = crate::test_support::test_core();

    // 1. Explicit-path resolution without session resolves checkout top and respects `record_recent`.
    let resolved = super::root_path(&core, &sub, false).unwrap();
    let FilesRootOutcome::Root(root) = resolved else {
        panic!("expected git root, got {resolved:?}");
    };
    let canonical_repo = runner_core::app_paths::normalize_checkout_path(fixture.path());
    assert_eq!(root.path, canonical_repo);
    assert_eq!(root.cwd.as_deref(), Some("src/nested"));
    assert!(super::recent_folders(&core).unwrap().is_empty());

    let recorded = super::root_path(&core, &sub, true).unwrap();
    assert!(matches!(recorded, FilesRootOutcome::Root(_)));
    assert_eq!(super::recent_folders(&core).unwrap(), vec![sub]);

    // 2. test_core disables distro discovery, so even on Windows readiness fails before boot.
    core.wsl.set_test_running_distros(Some(&[]));
    let share = Path::new(r"\\wsl.localhost\Ubuntu");
    let wsl_path = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo");
    let gate = core.files.path_lookup();
    let before = gate.spawn_count();
    runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(share, || {
        let err = super::root_wake_path(&core, wsl_path).unwrap_err();
        assert!(matches!(err, crate::error::Error::Wsl(_)), "{err:?}");

        // Only an explicit readiness call can consume the simulated boot and mark Ubuntu running.
        core.wsl.set_test_wake_env(crate::wsl::WslSessionEnv {
            distro: "Ubuntu".into(),
            user: "alice".into(),
            linux_home: "/home/alice".into(),
            shell: "/bin/sh".into(),
            automount_root: "/mnt".into(),
            env: Default::default(),
        });
        let dormant = runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
            super::root_path(&core, wsl_path, false).unwrap()
        });
        assert_eq!(
            dormant,
            FilesRootOutcome::WslStopped {
                path: wsl_path.to_owned(),
                distro: "Ubuntu".into(),
            }
        );
        assert!(!core.wsl.is_distro_running("Ubuntu"));
        assert_eq!(gate.spawn_count(), before);

        // Fake only the directory probe on this lookup worker. Opening a real UNC can wake WSL.
        let (probe, probed) = std::sync::mpsc::channel();
        gate.add_hook(wsl_path, move || {
            super::root::MISSING_DIR_PROBE.set(Some(probe))
        });
        let awake = super::root_wake_path(&core, wsl_path).unwrap();
        assert!(core.wsl.is_distro_running("Ubuntu"));
        let selected = probed
            .try_recv()
            .expect("wake must reach the directory probe");
        assert_eq!(selected, wsl_path);
        assert_eq!(
            awake,
            FilesRootOutcome::Missing {
                path: wsl_path.to_owned()
            }
        );
    });

    // 3. The second subscriber reuses the same checkout watch and its initial status.
    let (files, _rx) = service();
    let prep1 = files.prepare_watch(fixture.path()).unwrap();
    let r1 = files
        .subscribe(101, fixture.path().to_path_buf(), prep1)
        .unwrap();
    r1.wait_watches_installed();
    let _ = files.watched_status(fixture.path()).unwrap();
    let runs_after_first = files.status_runs(fixture.path());
    let expected_initial_status_runs = if cfg!(target_os = "linux") { 2 } else { 1 };
    assert_eq!(runs_after_first, expected_initial_status_runs);

    let prep2 = files.prepare_watch(fixture.path()).unwrap();
    let r2 = files
        .subscribe(102, fixture.path().to_path_buf(), prep2)
        .unwrap();
    r2.wait_watches_installed();
    assert!(Arc::ptr_eq(&r1, &r2));
    let _ = files.watched_status(fixture.path()).unwrap();
    assert_eq!(
        files.status_runs(fixture.path()),
        runs_after_first,
        "second subscriber to same checkout must share existing watch without rerunning status"
    );
    files.unwatch(101, fixture.path());
    assert_eq!(files.watch_subscriber_count(101, fixture.path()), 0);
    assert_eq!(files.watch_subscriber_count(102, fixture.path()), 1);
    assert!(
        files.watched_status(fixture.path()).is_ok(),
        "watch stays alive while second subscriber remains"
    );
    files.unwatch(102, fixture.path());
    assert!(files.watched_roots().is_empty());
}

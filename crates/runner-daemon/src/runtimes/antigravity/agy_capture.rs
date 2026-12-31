// Antigravity CLI conversation-key capture (spec 644 decision 1).
//
// agy assigns the conversation id itself, and only when the first message is
// sent, so Runner cannot pre-assign it the way it does for Claude Code. Every
// spawn passes `--log-file <app data>/antigravity/logs/<runner session id>.log`,
// a channel that belongs to one session, and a thread tails it for agy's
// `Streaming conversation <uuid>` line, then writes the active id into
// `agent_session_key`. agy emits this line after initial creation, /new,
// /fork and /resume. A blank chat keeps tailing until its first message or
// the end of the session.
//
// The line is agy's internal log, not a contract: the fixture test pins its
// shape, and a miss fails soft (no key, no resume), as Codex capture does.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::db::DbPool;
use crate::session::manager::{SessionEvents, SessionUpdatedEvent};

const LOG_DIR: &str = "antigravity/logs";
const ACTIVE_CONVERSATION: &str = "] Streaming conversation ";
const POLL_INTERVAL: Duration = Duration::from_millis(400);

pub(crate) fn log_path(app_data_dir: &Path, session_id: &str) -> PathBuf {
    app_data_dir.join(LOG_DIR).join(format!("{session_id}.log"))
}

pub(crate) fn previous_log_path(app_data_dir: &Path, session_id: &str) -> PathBuf {
    app_data_dir
        .join(LOG_DIR)
        .join(format!("{session_id}.prev.log"))
}

/// Makes the log directory and rotates a non-empty previous incarnation's log
/// to `<session_id>.prev.log` so a manual retry preserves the failed launch's
/// diagnostics while capture only ever reads lines this spawn writes.
///
/// Returns `true` when `<session_id>.log` is isolated for this launch; returns
/// `false` if rotation or inspection fails, preserving the existing file intact
/// so callers skip attaching `--log-file` and key-capture tailing.
pub(crate) fn prepare_log(app_data_dir: &Path, session_id: &str) -> bool {
    let path = log_path(app_data_dir, session_id);
    let prev = previous_log_path(app_data_dir, session_id);
    if let Err(error) = std::fs::create_dir_all(app_data_dir.join(LOG_DIR)) {
        log::warn!("create Antigravity log directory: {error}");
    }
    match std::fs::metadata(&path) {
        Ok(meta) => {
            if meta.len() == 0 {
                return match std::fs::remove_file(&path) {
                    Ok(()) => true,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                    Err(error) => {
                        log::warn!(
                            "remove empty Antigravity log {}: {error}; skipping key capture for this launch",
                            path.display()
                        );
                        false
                    }
                };
            }
            match std::fs::rename(&path, &prev) {
                Ok(()) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(error) => {
                    log::warn!(
                        "rotate Antigravity log {} -> {}: {error}; preserving existing log and skipping key capture for this launch",
                        path.display(),
                        prev.display()
                    );
                    false
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            log::warn!(
                "inspect Antigravity log {}: {error}; preserving existing log and skipping key capture for this launch",
                path.display()
            );
            false
        }
    }
}

pub(crate) fn remove_log(app_data_dir: &Path, session_id: &str) {
    remove_file(&log_path(app_data_dir, session_id));
    remove_file(&previous_log_path(app_data_dir, session_id));
}

fn remove_file(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            log::warn!("remove Antigravity log {}: {error}", path.display());
        }
    }
}

fn log_file_session_id(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    name.strip_suffix(".prev.log")
        .or_else(|| name.strip_suffix(".log"))
        .filter(|stem| !stem.is_empty())
}

/// Removes the logs of session rows that no longer exist, which a mission,
/// role or crew delete leaves behind through the database cascade.
pub(crate) fn clear_orphans(app_data_dir: &Path, pool: &DbPool) {
    let Ok(entries) = std::fs::read_dir(app_data_dir.join(LOG_DIR)) else {
        return;
    };
    let Ok(conn) = pool.get() else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(session_id) = log_file_session_id(&path) else {
            continue;
        };
        if matches!(crate::repo::session::get_row(&conn, session_id), Ok(None)) {
            remove_file(&path);
        }
    }
}

/// The active conversation id in one of agy's manager log lines.
pub(crate) fn active_conversation(line: &str) -> Option<&str> {
    let (source, rest) = line.split_once(ACTIVE_CONVERSATION)?;
    if !source
        .split_whitespace()
        .last()
        .and_then(|token| token.strip_prefix("conversation_manager.go:"))
        .is_some_and(|line| !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let id = rest.split_whitespace().next()?;
    uuid::Uuid::parse_str(id).is_ok().then_some(id)
}

pub(crate) struct CaptureRequest {
    pub(crate) manager: std::sync::Weak<crate::session::manager::SessionManager>,
    pub(crate) session_id: String,
    pub(crate) mission_id: Option<String>,
    pub(crate) log_path: PathBuf,
    pub(crate) expected_row_started_at: String,
    /// The session's output stop flag: set when the PTY exits or is killed.
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) pool: Arc<DbPool>,
    pub(crate) events: Arc<dyn SessionEvents>,
}

pub(crate) fn spawn_capture(request: CaptureRequest) {
    let name = format!("agy-capture-{}", request.session_id);
    if let Err(error) = std::thread::Builder::new().name(name).spawn(move || {
        #[cfg(test)]
        if let Some(manager) = request.manager.upgrade() {
            manager.run_agy_capture_start_hook(&request.session_id);
        }
        run(request);
    }) {
        log::warn!("spawn Antigravity key capture: {error}");
    }
}

fn run(request: CaptureRequest) {
    let mut tail = LogTail::default();
    loop {
        // Read once more after the stop flag so a line written just before
        // exit still lands.
        let stopped = request.stop.load(Ordering::Acquire);
        for key in tail.next_conversations(&request.log_path) {
            persist(&request, &key);
        }
        if stopped {
            #[cfg(test)]
            if let Some(manager) = request.manager.upgrade() {
                manager.record_agy_capture_exit();
            }
            return;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn persist(request: &CaptureRequest, key: &str) {
    let Some(manager) = request.manager.upgrade() else {
        return;
    };
    let updated = manager
        .persist_reported_key(
            &request.session_id,
            crate::session::state::PersistKey {
                key: Some(key.into()),
                generation: request.expected_row_started_at.clone(),
                origin: crate::session::state::KeyOrigin::Rekeyed,
            },
            &request.pool,
        )
        .unwrap_or(false);
    if updated {
        log::info!(
            "Antigravity conversation captured: session={} key={key}",
            request.session_id
        );
        request.events.updated(&SessionUpdatedEvent {
            session_id: request.session_id.clone(),
            mission_id: request.mission_id.clone(),
        });
    }
}

#[derive(Default)]
struct LogTail {
    offset: u64,
    pending: Vec<u8>,
}

impl LogTail {
    fn next_conversations(&mut self, path: &Path) -> Vec<String> {
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        let Ok(length) = file.metadata().map(|metadata| metadata.len()) else {
            return Vec::new();
        };
        if length < self.offset {
            self.offset = 0;
            self.pending.clear();
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        let Ok(read) = file.read_to_end(&mut bytes) else {
            return Vec::new();
        };
        self.offset += read as u64;
        self.pending.extend_from_slice(&bytes);
        let mut found = Vec::new();
        let mut consumed = 0;
        while let Some(end) = self.pending[consumed..]
            .iter()
            .position(|byte| *byte == b'\n')
        {
            let line = String::from_utf8_lossy(&self.pending[consumed..consumed + end]);
            consumed += end + 1;
            if let Some(id) = active_conversation(&line) {
                found.push(id.to_owned());
            }
        }
        self.pending.drain(..consumed);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // Shapes copied from agy 1.2.8 logs on macOS (glog format), ids replaced.
    const FIXTURE: &str = "\
I0922 16:29:49.923655     231 server.go:3056] Failed to read conversations directory /Users/me/.gemini/antigravity/conversations: open /Users/me/.gemini/antigravity/conversations: no such file or directory
I0922 16:29:49.928144       1 hooks_manager.go:53] loaded 1 named hooks from 1 hooks.json file(s)
I0922 16:29:57.810387     580 conversation_manager.go:512] Starting new conversation (agent=false)
I0922 16:29:57.817770     580 server.go:1224] Created conversation 1b82ea2b-dba2-41e7-8318-7e3fe3680ebf
I0922 16:29:57.817817     580 server.go:3192] GetConversationDetail: found conversation 1b82ea2b-dba2-41e7-8318-7e3fe3680ebf (active=true)
I0922 16:29:57.818131     580 conversation_manager.go:887] Streaming conversation 1b82ea2b-dba2-41e7-8318-7e3fe3680ebf
";

    #[test]
    fn active_conversation_reads_agys_log_line_and_nothing_else() {
        let ids: Vec<_> = FIXTURE.lines().filter_map(active_conversation).collect();
        assert_eq!(ids, ["1b82ea2b-dba2-41e7-8318-7e3fe3680ebf"]);
        for line in [
            "I0922 16:29:57.8 1 server.go:1] Resuming conversation 1b82ea2b-dba2-41e7-8318-7e3fe3680ebf",
            "I0922 16:29:57.8 1 server.go:1] Created conversation not-a-uuid",
            "I0922 16:29:57.8 1 server.go:1] Created conversation ",
            "Created conversation 1b82ea2b-dba2-41e7-8318-7e3fe3680ebf",
            "I0922 16:29:57.8 1 subagent_manager.go:1] Streaming conversation 1b82ea2b-dba2-41e7-8318-7e3fe3680ebf",
            "I0922 16:29:57.8 1 server.go:1] Streaming conversation 1b82ea2b-dba2-41e7-8318-7e3fe3680ebf",
        ] {
            assert_eq!(active_conversation(line), None, "{line}");
        }
    }

    #[test]
    fn tail_keeps_every_switch_in_one_poll() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("session.log");
        let ids = [
            "1b82ea2b-dba2-41e7-8318-7e3fe3680ebf",
            "2b82ea2b-dba2-41e7-8318-7e3fe3680ebf",
            "3b82ea2b-dba2-41e7-8318-7e3fe3680ebf",
        ];
        let lines = ids
            .iter()
            .map(|id| {
                format!("I0928 22:00:00.000000 1 conversation_manager.go:887] Streaming conversation {id}\n")
            })
            .collect::<String>();
        std::fs::write(&path, lines).unwrap();
        let mut tail = LogTail::default();
        assert_eq!(tail.next_conversations(&path), ids);
        assert!(tail.next_conversations(&path).is_empty());
    }

    #[test]
    fn tail_waits_for_complete_lines_and_restarts_after_truncation() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("session.log");
        let mut tail = LogTail::default();
        assert!(tail.next_conversations(&path).is_empty());

        let (head, created) = FIXTURE.split_at(FIXTURE.find("I0922 16:29:57.817770").unwrap());
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(head.as_bytes()).unwrap();
        file.write_all(&created.as_bytes()[..40]).unwrap();
        assert!(tail.next_conversations(&path).is_empty());
        file.write_all(&created.as_bytes()[40..]).unwrap();
        assert_eq!(
            tail.next_conversations(&path),
            ["1b82ea2b-dba2-41e7-8318-7e3fe3680ebf"]
        );

        std::fs::write(
            &path,
            "I0 1 conversation_manager.go:887] Streaming conversation 2c82ea2b-dba2-41e7-8318-7e3fe3680ebf\n",
        )
        .unwrap();
        assert_eq!(
            tail.next_conversations(&path),
            ["2c82ea2b-dba2-41e7-8318-7e3fe3680ebf"]
        );
    }

    #[test]
    fn orphan_sweep_keeps_logs_whose_row_still_exists() {
        let temp = tempfile::tempdir().unwrap();
        let pool = crate::db::open_in_memory().unwrap();
        let kept = "kept-session";
        crate::repo::session::insert(
            &pool.get().unwrap(),
            &crate::test_support::test_session_row(kept, crate::model::SessionStatus::Stopped),
        )
        .unwrap();
        prepare_log(temp.path(), kept);
        for id in [kept, "deleted-session"] {
            std::fs::write(log_path(temp.path(), id), FIXTURE).unwrap();
            std::fs::write(previous_log_path(temp.path(), id), FIXTURE).unwrap();
        }
        std::fs::write(previous_log_path(temp.path(), "deleted-only-prev"), FIXTURE).unwrap();
        let other = temp.path().join(LOG_DIR).join("notes.txt");
        std::fs::write(&other, "not a log").unwrap();

        clear_orphans(temp.path(), &pool);
        assert!(log_path(temp.path(), kept).exists());
        assert!(previous_log_path(temp.path(), kept).exists());
        assert!(!log_path(temp.path(), "deleted-session").exists());
        assert!(!previous_log_path(temp.path(), "deleted-session").exists());
        assert!(!previous_log_path(temp.path(), "deleted-only-prev").exists());
        assert!(other.exists());
    }

    #[test]
    fn prepare_rotates_prior_log_keeps_one_previous_generation_and_cleans_both_on_remove() {
        let temp = tempfile::tempdir().unwrap();
        let path = log_path(temp.path(), "s1");
        let prev = previous_log_path(temp.path(), "s1");

        assert!(prepare_log(temp.path(), "s1"));
        assert!(path.parent().unwrap().is_dir());
        assert!(!path.exists());
        assert!(!prev.exists());

        // First launch writes diagnostics; next launch rotates them to `.prev.log`.
        std::fs::write(&path, "launch-1\n").unwrap();
        assert!(prepare_log(temp.path(), "s1"));
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), "launch-1\n");

        // Preparing again while current log is missing or empty keeps `.prev.log` intact.
        assert!(prepare_log(temp.path(), "s1"));
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), "launch-1\n");

        std::fs::write(&path, "").unwrap();
        assert!(prepare_log(temp.path(), "s1"));
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), "launch-1\n");

        // A later non-empty launch replaces `.prev.log` so only one previous generation is kept.
        std::fs::write(&path, "launch-2\n").unwrap();
        assert!(prepare_log(temp.path(), "s1"));
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), "launch-2\n");

        std::fs::write(&path, "launch-3\n").unwrap();
        remove_log(temp.path(), "s1");
        assert!(!path.exists());
        assert!(!prev.exists());

        // Rotation failure (e.g. a directory blocking `.prev.log`) preserves the source
        // diagnostics intact and reports `false` so callers never tail the unisolated file.
        std::fs::write(&path, "launch-4 diagnostics\n").unwrap();
        std::fs::create_dir(&prev).unwrap();
        assert!(!prepare_log(temp.path(), "s1"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "launch-4 diagnostics\n"
        );
        assert!(prev.is_dir());
    }
}

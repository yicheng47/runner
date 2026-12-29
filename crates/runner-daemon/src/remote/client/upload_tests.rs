use super::*;
use crate::companion::core::DaemonCore;
use crate::companion::uploads::{ClockNow, UploadClock, UploadStore};
use crate::session::runtime::*;
use crate::{repo, AppCore};
use runner_core::attachments::{
    AttachmentSource, RemoteUploadError, MAX_UPLOAD_BATCH_BYTES, MAX_UPLOAD_FILE_BYTES,
};
use runner_core::wsl_paths::ExecutionTarget;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;

#[derive(Default)]
struct UploadRuntime {
    spawned: tokio::sync::Notify,
    spawns: StdMutex<Vec<(SpawnSpec, Option<std::sync::mpsc::Sender<RuntimeOutput>>)>>,
    inputs: StdMutex<Vec<(String, Vec<u8>)>>,
    input_ready: tokio::sync::Notify,
    stop_hooks: StdMutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
}

impl UploadRuntime {
    fn emit_output(&self, session_id: &str, bytes: &[u8]) {
        if let Some((_, Some(tx))) = self
            .spawns
            .lock()
            .unwrap()
            .iter()
            .find(|(spec, _)| spec.session_id == session_id)
        {
            let _ = tx.send(RuntimeOutput::Stream(bytes.to_vec()));
        }
    }

    fn exit_session(&self, session_id: &str) {
        for (spec, tx) in self.spawns.lock().unwrap().iter_mut() {
            if spec.session_id == session_id {
                tx.take();
            }
        }
    }

    fn all_input_for(&self, session_id: &str) -> Vec<Vec<u8>> {
        self.inputs
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| id == session_id)
            .map(|(_, bytes)| bytes.clone())
            .collect()
    }

    fn clear_inputs(&self) {
        self.inputs.lock().unwrap().clear();
    }

    fn set_stop_hook(&self, session_id: &str, hook: impl FnOnce() + Send + 'static) {
        self.stop_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }
}

impl SessionRuntime for UploadRuntime {
    fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
        let (tx, rx) = std::sync::mpsc::channel();
        let session = RuntimeSession {
            runtime: "fake".into(),
            session_id: spec.session_id.clone(),
        };
        self.spawns.lock().unwrap().push((spec, Some(tx)));
        self.spawned.notify_one();
        Ok((session, OutputStream::new(rx, Default::default())))
    }
    fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
        let hook = self.stop_hooks.lock().unwrap().remove(&session.session_id);
        if let Some(hook) = hook {
            hook();
        }
        for (spec, tx) in self.spawns.lock().unwrap().iter_mut() {
            if spec.session_id == session.session_id {
                tx.take();
            }
        }
        Ok(())
    }
    fn send_bytes(&self, session: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
        self.inputs
            .lock()
            .unwrap()
            .push((session.session_id.clone(), bytes.to_vec()));
        self.input_ready.notify_waiters();
        Ok(())
    }
    fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
        Ok(())
    }
    fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
        Ok(())
    }
    fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
        Ok(Some(SessionStatus {
            alive: false,
            exit_code: Some(0),
            ..Default::default()
        }))
    }
}

struct ControlledClock {
    base_wall: std::time::SystemTime,
    offset_secs: AtomicU64,
}

impl ControlledClock {
    fn new() -> (Arc<Self>, UploadClock) {
        let state = Arc::new(Self {
            base_wall: std::time::SystemTime::now(),
            offset_secs: AtomicU64::new(0),
        });
        let cloned = Arc::clone(&state);
        let clock = UploadClock::custom(move || {
            let delta = Duration::from_secs(cloned.offset_secs.load(Ordering::Acquire));
            ClockNow {
                mono: delta,
                wall: cloned.base_wall + delta,
            }
        });
        (state, clock)
    }

    fn advance_secs(&self, secs: u64) {
        self.offset_secs.fetch_add(secs, Ordering::AcqRel);
    }
}

struct UploadHost {
    fixture: Fixture,
    core: Arc<AppCore>,
    runtime: Arc<UploadRuntime>,
    clock: Arc<ControlledClock>,
    _root: tempfile::TempDir,
}

impl UploadHost {
    async fn new() -> Self {
        Self::with_features(crate::companion::FEATURES).await
    }

    async fn with_features(features: &[&'static str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let (clock, upload_clock) = ControlledClock::new();
        let mut core = crate::test_support::test_core_in(root.path().into());
        core.uploads = Arc::new(UploadStore::with_clock(root.path(), upload_clock));
        core.usage = Arc::new(crate::usage::UsageService::without_fetch());
        let runtime = Arc::new(UploadRuntime::default());
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            runtime.clone(),
        );
        core.sessions.set_uploads(Arc::clone(&core.uploads));
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "role", "coder", "codex", "codex");
        let now = chrono::Utc::now();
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
        crate::test_support::insert_test_slot(&conn, "slot", "crew", "role", "coder", 0, true);
        drop(conn);
        let core = Arc::new(core);
        let fixture = Fixture::with_host(Arc::new(MemoryStore::default()), features).await;
        assert!(fixture
            .core
            .backend
            .set(Arc::new(DaemonCore::new(Arc::downgrade(&core))))
            .is_ok());
        fixture.pair().await;
        Self {
            fixture,
            core,
            runtime,
            clock,
            _root: root,
        }
    }

    async fn start_chat(&self) -> String {
        let msg = c::ClientMessage::decode(
            &serde_json::to_vec(&json!({
                "type": "startChat",
                "id": 999,
                "runtime": "codex",
                "cwd": self._root.path().to_str().unwrap(),
                "cols": 80,
                "rows": 24,
            }))
            .unwrap(),
        )
        .unwrap();
        let reply = self
            .fixture
            .client
            .request("2".into(), msg)
            .await
            .unwrap()
            .result;
        let session = reply["session"].as_str().unwrap().to_owned();
        self.wait_live(&session).await;
        session
    }

    async fn start_shell(&self) -> String {
        let msg = c::ClientMessage::decode(
            &serde_json::to_vec(&json!({
                "type": "startShell",
                "id": 998,
                "project": null,
                "cwd": self._root.path().to_str().unwrap(),
                "cols": 80,
                "rows": 24,
            }))
            .unwrap(),
        )
        .unwrap();
        let reply = self
            .fixture
            .client
            .request("2".into(), msg)
            .await
            .unwrap()
            .result;
        let session = reply["session"].as_str().unwrap().to_owned();
        self.wait_live(&session).await;
        session
    }

    async fn wait_live(&self, session: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.runtime.spawned.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.core.sessions.terminal_model(session).is_ok() {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("session must become live");
    }

    async fn attach_controlled(&self, session: &str) -> TerminalAttachment {
        let attachment = self
            .fixture
            .client
            .attach(RemoteTerminal {
                computer: "2".into(),
                session: session.into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let channel = self.fixture.core.last_attach_channel.load(Ordering::SeqCst);
                if channel != 0
                    && self
                        .core
                        .sessions
                        .capture_browser_terminal_binding(session, channel)
                        .is_ok()
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("host must grant browser terminal control to the active attach channel");
        attachment
    }

    async fn wait_for_input_count(&self, session: &str, count: usize) -> Vec<Vec<u8>> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.runtime.input_ready.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let current = self.runtime.all_input_for(session);
                if current.len() >= count {
                    return current;
                }
                notified.await;
            }
        })
        .await
        .expect("timed out waiting for PTY input")
    }

    async fn wait_staging_empty(&self, label: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.fixture.core.upload_cancel_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.core.uploads.staging_usage() == (0, 0) {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect(label);
    }

    fn session_upload_files(&self, session: &str) -> Vec<PathBuf> {
        let dir = self.core.uploads.terminal_dir().join(session);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut files = Vec::new();
        for ulid in entries.flatten() {
            if let Ok(inner) = std::fs::read_dir(ulid.path()) {
                for f in inner.flatten() {
                    if f.path().is_file() {
                        files.push(f.path());
                    }
                }
            }
        }
        files.sort();
        files
    }
}

fn write_temp_file(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> AttachmentSource {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    AttachmentSource::new(path, false)
}

#[tokio::test]
async fn protocol_rejects_upload_messages_on_generic_remote_request_and_older_host_stays_usable() {
    let host = UploadHost::new().await;
    let rejected = [
        c::ClientMessage::UploadStart(c::UploadStartRequest {
            id: 1,
            name: "a.png".into(),
            size: 10,
            media_type: Some("image/png".into()),
            terminal_session: Some("s1".into()),
        }),
        c::ClientMessage::UploadChunk(c::UploadChunkRequest {
            id: 2,
            upload_id: "u1".into(),
            offset: 0,
            data: c::TerminalBytes(vec![1, 2, 3]),
        }),
        c::ClientMessage::UploadCancel(c::UploadCancelRequest {
            id: 3,
            upload_id: "u1".into(),
        }),
        c::ClientMessage::TerminalPasteUploads(c::TerminalPasteUploadsRequest {
            id: 4,
            session: "s1".into(),
            uploads: vec!["u1".into()],
        }),
    ];
    for message in rejected {
        let err = host
            .fixture
            .client
            .request("2".into(), message)
            .await
            .unwrap_err();
        assert!(
            err.message.contains("dedicated remote upload path"),
            "unexpected error: {}",
            err.message
        );
    }

    // Older host without `upload` / `terminalPasteUploads`: plain overview, attach & input keep
    // working while upload paste fails cleanly with HostUpdateRequired and zero uploadStart calls.
    let older_features: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != c::UPLOAD_FEATURE && *f != c::TERMINAL_PASTE_UPLOADS_FEATURE)
        .collect();
    let older = UploadHost::with_features(&older_features).await;
    let session = older.start_chat().await;
    let _term = older.attach_controlled(&session).await;
    older
        .fixture
        .client
        .input("2".into(), session.clone(), b"plain text".to_vec())
        .await
        .unwrap();
    let received = older.wait_for_input_count(&session, 1).await;
    assert_eq!(received[0], b"plain text");

    let dir = tempfile::tempdir().unwrap();
    let src = write_temp_file(&dir, "note.txt", b"hello");
    let err = older
        .fixture
        .client
        .remote_terminal_paste_files(
            "2".into(),
            session.clone(),
            vec![src],
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::HostUpdateRequired);
    assert_eq!(
        older.fixture.core.upload_start_count.load(Ordering::SeqCst),
        0
    );

    // Capability recheck at enqueue in route.rs: if cached route features are mutated or missing
    // `terminalPasteUploads`, the live route rejects upload without reaching the host.
    let partial_features: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != c::TERMINAL_PASTE_UPLOADS_FEATURE)
        .collect();
    let partial = UploadHost::with_features(&partial_features).await;
    let partial_session = partial.start_chat().await;
    let _partial_term = partial.attach_controlled(&partial_session).await;
    let err = partial
        .fixture
        .client
        .remote_terminal_paste_files(
            "2".into(),
            partial_session,
            vec![write_temp_file(&dir, "note2.txt", b"hi")],
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::HostUpdateRequired);
    assert_eq!(
        partial
            .fixture
            .core
            .upload_start_count
            .load(Ordering::SeqCst),
        0
    );
}

#[tokio::test]
async fn daemon_preflight_rejects_invalid_and_over_limit_batches_with_zero_starts_and_accepts_boundaries(
) {
    let host = UploadHost::new().await;
    let session = host.start_chat().await;
    let _term = host.attach_controlled(&session).await;
    let dir = tempfile::tempdir().unwrap();

    // 9 items rejected.
    let nine: Vec<_> = (0..9)
        .map(|i| write_temp_file(&dir, &format!("f{i}.txt"), b"x"))
        .collect();
    assert!(matches!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                nine,
                CancellationToken::new(),
                None
            )
            .await,
        Err(RemoteUploadError::TooManyFiles { max: 8 })
    ));

    // 10 MiB + 1 B rejected.
    let over_file = dir.path().join("over.bin");
    std::fs::File::create(&over_file)
        .unwrap()
        .set_len(MAX_UPLOAD_FILE_BYTES + 1)
        .unwrap();
    assert!(matches!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![AttachmentSource::new(over_file, false)],
                CancellationToken::new(),
                None
            )
            .await,
        Err(RemoteUploadError::FileTooLarge { .. })
    ));

    // 4 x 10 MiB (40 MiB > 32 MiB) rejected.
    let ten_mib = dir.path().join("ten.bin");
    std::fs::File::create(&ten_mib)
        .unwrap()
        .set_len(MAX_UPLOAD_FILE_BYTES)
        .unwrap();
    assert!(matches!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![AttachmentSource::new(ten_mib.clone(), false); 4],
                CancellationToken::new(),
                None
            )
            .await,
        Err(RemoteUploadError::BatchTooLarge {
            max_bytes: MAX_UPLOAD_BATCH_BYTES
        })
    ));

    // 32 MiB + 1 B across valid files rejected.
    let two_plus_one = dir.path().join("two_plus_one.bin");
    std::fs::File::create(&two_plus_one)
        .unwrap()
        .set_len(2 * 1024 * 1024 + 1)
        .unwrap();
    assert!(matches!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![
                    AttachmentSource::new(ten_mib.clone(), false),
                    AttachmentSource::new(ten_mib.clone(), false),
                    AttachmentSource::new(ten_mib.clone(), false),
                    AttachmentSource::new(two_plus_one, false),
                ],
                CancellationToken::new(),
                None
            )
            .await,
        Err(RemoteUploadError::BatchTooLarge {
            max_bytes: MAX_UPLOAD_BATCH_BYTES
        })
    ));

    // Directory rejected.
    let subdir = dir.path().join("folder");
    std::fs::create_dir(&subdir).unwrap();
    assert!(matches!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![AttachmentSource::new(subdir, false)],
                CancellationToken::new(),
                None
            )
            .await,
        Err(RemoteUploadError::NotRegularFile { .. })
    ));

    // Unreadable / missing path rejected.
    assert!(matches!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![AttachmentSource::new(dir.path().join("missing.txt"), false)],
                CancellationToken::new(),
                None
            )
            .await,
        Err(RemoteUploadError::UnreadableFile { .. })
    ));

    // Corrupt PNG rejected.
    let corrupt_png = write_temp_file(&dir, "broken.png", b"\x89PNG\r\n\x1a\ncorrupt");
    assert!(matches!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![corrupt_png],
                CancellationToken::new(),
                None
            )
            .await,
        Err(RemoteUploadError::InvalidImage { .. })
    ));

    // ZERO uploadStart messages must have reached the host across every rejection above!
    assert_eq!(
        host.fixture.core.upload_start_count.load(Ordering::SeqCst),
        0
    );

    // Boundary acceptance: exact 8 items including valid PNG + regular files succeed in order!
    let mut eight_sources = Vec::with_capacity(8);
    eight_sources.push(write_temp_file(
        &dir,
        "shot.png",
        &runner_core::attachments::test_png(),
    ));
    for i in 1..8 {
        eight_sources.push(write_temp_file(
            &dir,
            &format!("doc-{i}.txt"),
            format!("body-{i}").as_bytes(),
        ));
    }
    let pasted = host
        .fixture
        .client
        .remote_terminal_paste_files(
            "2".into(),
            session.clone(),
            eight_sources,
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(pasted, 8);
    let inputs = host.wait_for_input_count(&session, 1).await;
    let pasted_text = String::from_utf8(inputs[0].clone()).unwrap();
    let idx_png = pasted_text.find("shot.png").unwrap();
    let idx_7 = pasted_text.find("doc-7.txt").unwrap();
    assert!(
        idx_png < idx_7,
        "paths must keep gesture order: {pasted_text}"
    );
    assert!(!pasted_text.ends_with('\r') && !pasted_text.ends_with('\n'));
}

#[tokio::test]
async fn staging_rejects_incomplete_duplicate_wrong_session_unbound_and_races_caps() {
    let dir = tempfile::tempdir().unwrap();
    let (_clock_ctl, clock) = ControlledClock::new();
    let store = Arc::new(UploadStore::with_clock(dir.path(), clock));
    let binding_a = crate::companion::uploads::TerminalBinding {
        session_id: "sess-a".into(),
        terminal_instance_id: 10,
        controller_revision: 1,
    };
    let binding_b = crate::companion::uploads::TerminalBinding {
        session_id: "sess-b".into(),
        terminal_instance_id: 20,
        controller_revision: 1,
    };

    // Valid complete entry on sess-a.
    let valid = store
        .start(
            1,
            c::UploadStartRequest {
                id: 1,
                name: "ok.txt".into(),
                size: 4,
                media_type: None,
                terminal_session: Some("sess-a".into()),
            },
            Some(binding_a.clone()),
        )
        .unwrap();
    store
        .chunk(
            1,
            c::UploadChunkRequest {
                id: 2,
                upload_id: valid.upload_id.clone(),
                offset: 0,
                data: c::TerminalBytes(b"good".to_vec()),
            },
        )
        .unwrap();

    // Incomplete entry on sess-a.
    let incomplete = store
        .start(
            1,
            c::UploadStartRequest {
                id: 3,
                name: "part.txt".into(),
                size: 10,
                media_type: None,
                terminal_session: Some("sess-a".into()),
            },
            Some(binding_a.clone()),
        )
        .unwrap();
    store
        .chunk(
            1,
            c::UploadChunkRequest {
                id: 4,
                upload_id: incomplete.upload_id.clone(),
                offset: 0,
                data: c::TerminalBytes(b"1234".to_vec()),
            },
        )
        .unwrap();

    // Unbound entry (no terminalSession).
    let unbound = store
        .start(
            1,
            c::UploadStartRequest {
                id: 5,
                name: "feed.png".into(),
                size: 4,
                media_type: None,
                terminal_session: None,
            },
            None,
        )
        .unwrap();
    store
        .chunk(
            1,
            c::UploadChunkRequest {
                id: 6,
                upload_id: unbound.upload_id.clone(),
                offset: 0,
                data: c::TerminalBytes(b"feed".to_vec()),
            },
        )
        .unwrap();

    // Wrong session entry.
    let other_sess = store
        .start(
            1,
            c::UploadStartRequest {
                id: 7,
                name: "other.txt".into(),
                size: 4,
                media_type: None,
                terminal_session: Some("sess-b".into()),
            },
            Some(binding_b),
        )
        .unwrap();
    store
        .chunk(
            1,
            c::UploadChunkRequest {
                id: 8,
                upload_id: other_sess.upload_id.clone(),
                offset: 0,
                data: c::TerminalBytes(b"sess".to_vec()),
            },
        )
        .unwrap();

    // All malformed claims must fail WITHOUT mutating `valid`!
    assert!(store
        .claim_paste_batch(
            1,
            "sess-a",
            &[valid.upload_id.clone(), incomplete.upload_id.clone()]
        )
        .is_err());
    assert!(store
        .claim_paste_batch(
            1,
            "sess-a",
            &[valid.upload_id.clone(), valid.upload_id.clone()]
        )
        .is_err());
    assert!(store
        .claim_paste_batch(
            1,
            "sess-a",
            &[valid.upload_id.clone(), unbound.upload_id.clone()]
        )
        .is_err());
    assert!(store
        .claim_paste_batch(
            1,
            "sess-a",
            &[valid.upload_id.clone(), other_sess.upload_id.clone()]
        )
        .is_err());
    assert!(store
        .claim_paste_batch(2, "sess-a", std::slice::from_ref(&valid.upload_id))
        .is_err());

    // Valid entry is still completely intact and claimable!
    let claimed = store
        .claim_paste_batch(1, "sess-a", std::slice::from_ref(&valid.upload_id))
        .unwrap();
    assert_eq!(claimed.items.len(), 1);
    store.rollback_paste_batch(claimed.batch_id, "sess-a", &[]);
    store.cancel_channel(1);
    assert_eq!(store.staging_usage(), (0, 0));

    // Concurrent reservation race against 8-slot, 32 MiB channel, and 128 MiB host caps:
    // spawn 16 concurrent threads each trying to reserve 10 MiB on distinct channels;
    // at most 12 (120 MiB <= 128 MiB) succeed and total reserved NEVER exceeds 128 MiB!
    let barrier = Arc::new(std::sync::Barrier::new(16));
    let mut handles = Vec::new();
    for ch in 10..26u64 {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            store.start(
                ch,
                c::UploadStartRequest {
                    id: 1,
                    name: format!("r{ch}.bin"),
                    size: MAX_UPLOAD_FILE_BYTES,
                    media_type: None,
                    terminal_session: None,
                },
                None,
            )
        }));
    }
    let mut succeeded = 0usize;
    for handle in handles {
        if handle.join().unwrap().is_ok() {
            succeeded += 1;
        }
    }
    assert_eq!(succeeded, 12, "12 x 10 MiB fits under 128 MiB host cap");
    assert_eq!(store.staging_usage(), (12, 12 * MAX_UPLOAD_FILE_BYTES));

    // Partial batch failure releases ONLY its own reservations: start a 3-file batch on channel 99
    // when only 8 MiB remain -> file 1 (6 MiB) reserves, file 2 (6 MiB) fails -> cancelling file 1
    // leaves the 120 MiB from channels 10..26 intact!
    let attempt_one = store
        .start(
            99,
            c::UploadStartRequest {
                id: 1,
                name: "a.bin".into(),
                size: 6 * 1024 * 1024,
                media_type: None,
                terminal_session: None,
            },
            None,
        )
        .unwrap();
    assert_eq!(
        store
            .start(
                99,
                c::UploadStartRequest {
                    id: 2,
                    name: "b.bin".into(),
                    size: 6 * 1024 * 1024,
                    media_type: None,
                    terminal_session: None,
                },
                None,
            )
            .unwrap_err()
            .1,
        crate::companion::uploads::ERR_HOST_BUSY
    );
    store
        .cancel(
            99,
            c::UploadCancelRequest {
                id: 3,
                upload_id: attempt_one.upload_id,
            },
        )
        .unwrap();
    assert_eq!(store.channel_staging_usage(99), (0, 0));
    assert_eq!(store.staging_usage(), (12, 12 * MAX_UPLOAD_FILE_BYTES));
}

#[tokio::test]
async fn input_order_ipc_barrier_bracketed_paste_and_normal_input_recovery() {
    let host = UploadHost::new().await;
    let session = host.start_chat().await;
    let _term = host.attach_controlled(&session).await;

    // Spin up a real local IPC server with a dispatch observer talking to our remote client!
    #[cfg(unix)]
    let sock_root = super::super::super::tests::socket_root();
    let mut ipc_core = host.core.as_ref().clone();
    ipc_core.remote = super::super::super::RemoteHandle {
        client: Some(host.fixture.client.clone()),
        ..Default::default()
    };
    #[cfg(unix)]
    let endpoint = runner_core::app_paths::IpcEndpoint(sock_root.path().join("ipc-barrier.sock"));
    #[cfg(windows)]
    let endpoint = runner_core::app_paths::IpcEndpoint(
        format!(r"\\.\pipe\runner-ipc-barrier-{}", uuid::Uuid::new_v4()).into(),
    );
    let mut listener = crate::ipc::IpcListener::bind(&endpoint).unwrap();
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel();
    let server_cancel = CancellationToken::new();
    let conn_cancel = server_cancel.clone();
    let server_task = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let _ = crate::daemon::server::remote_test_connection_with_observer(
            stream,
            ipc_core,
            1,
            Arc::new(move |_, stage| {
                let _ = stage_tx.send(stage);
            }),
            conn_cancel,
        )
        .await;
    });
    let ep = endpoint.clone();
    let ipc = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect_with_timeout(
            &ep,
            runner_core::protocol::wire::Hello {
                exe_sha256: "remote-test".into(),
                client: "remote-test".into(),
            },
            Duration::from_secs(5),
        )
        .unwrap()
        .client()
    })
    .await
    .unwrap();
    let remote_addr = runner_core::remote::terminal_address("2", &session);

    let dir = tempfile::tempdir().unwrap();
    let src = write_temp_file(&dir, "hello world.txt", b"payload");

    // 1. Explicit IPC input-barrier gate: hold earlier IPC `input("prefix-ipc ")` inside
    //    `Client::input` while submitting `remote_terminal_paste_files` on the SAME IPC
    //    connection -> server must park the paste at `DispatchStage::WaitingForInput` and keep
    //    `upload_start_count == 0` until earlier input finishes!
    let ipc_input_gate = TestGate::new();
    *host
        .fixture
        .client
        .0
        .hooks
        .remote_input_gate
        .lock()
        .unwrap() = Some(ipc_input_gate.clone());
    host.fixture
        .core
        .upload_start_count
        .store(0, Ordering::SeqCst);

    let ipc_for_input = ipc.clone();
    let addr_for_input = remote_addr.clone();
    let session_for_paste = session.clone();
    let paste_task = tokio::task::spawn_blocking(move || {
        ipc_for_input
            .input(&addr_for_input, b"prefix-ipc ")
            .unwrap();
        ipc_for_input
            .remote_terminal_paste_files("2".into(), session_for_paste, vec![src])
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), ipc_input_gate.entered())
        .await
        .expect("earlier IPC input must hit remote_input_gate");
    let first_stage = tokio::time::timeout(Duration::from_secs(5), stage_rx.recv())
        .await
        .expect("IPC server must observe remote_terminal_paste_files waiting on InputWork::Barrier")
        .expect("dispatch observer channel must remain open");
    assert_eq!(
        first_stage,
        crate::daemon::server::DispatchStage::WaitingForInput,
        "remote_terminal_paste_files must wait on IPC InputWork::Barrier before dispatch"
    );
    assert_eq!(
        host.fixture.core.upload_start_count.load(Ordering::SeqCst),
        0,
        "IPC InputWork::Barrier must hold remote_terminal_paste_files until earlier input completes"
    );
    ipc_input_gate.release();
    let paste_count = tokio::time::timeout(Duration::from_secs(5), paste_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(paste_count, 1);
    drop(ipc);
    server_cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;

    let inputs = host.wait_for_input_count(&session, 2).await;
    assert_eq!(
        inputs[0], b"prefix-ipc ",
        "earlier IPC input must arrive before paste"
    );
    let first_paste = String::from_utf8(inputs[1].clone()).unwrap();
    assert!(
        first_paste.contains("hello_world.txt"),
        "expected sanitized filename in {first_paste}"
    );
    assert!(
        !first_paste.starts_with("\x1b[200~"),
        "bracketed paste off must emit raw quoted path"
    );
    assert!(!first_paste.ends_with('\r') && !first_paste.ends_with('\n'));
    // Verify file exists and is non-executable 0600 on Unix.
    let files = host.session_upload_files(&session);
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::read(&files[0]).unwrap(), b"payload");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // 2. Explicit route FIFO drain gate: hold `CommitTerminalPaste` right before `inputs.try_recv()`
    //    in the route loop, queue `prefix-route ` into `route.inputs`, then release -> `prefix-route `
    //    must be drained into the outgoing FIFO BEFORE `terminalPasteUploads`!
    host.runtime.clear_inputs();
    let route_drain_gate = TestGate::new();
    *host
        .fixture
        .client
        .0
        .hooks
        .route_before_commit_drain_gate
        .lock()
        .unwrap() = Some(route_drain_gate.clone());
    let src_route = write_temp_file(&dir, "after-route-input.txt", b"route-order");
    let client_route = host.fixture.client.clone();
    let s_route = session.clone();
    let route_paste = tokio::spawn(async move {
        client_route
            .remote_terminal_paste_files(
                "2".into(),
                s_route,
                vec![src_route],
                CancellationToken::new(),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), route_drain_gate.entered())
        .await
        .expect("CommitTerminalPaste must reach route_before_commit_drain_gate");
    host.fixture
        .client
        .input("2".into(), session.clone(), b"prefix-route ".to_vec())
        .await
        .unwrap();
    route_drain_gate.release();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), route_paste)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        1
    );
    let route_inputs = host.wait_for_input_count(&session, 2).await;
    assert_eq!(
        route_inputs[0], b"prefix-route ",
        "route inputs.try_recv() must drain earlier input ahead of terminalPasteUploads"
    );
    assert!(String::from_utf8(route_inputs[1].clone())
        .unwrap()
        .contains("after-route-input.txt"));

    // Enable bracketed paste mode on the host terminal and paste again!
    host.runtime.clear_inputs();
    host.runtime.emit_output(&session, b"\x1b[?2004h");
    tokio::time::timeout(Duration::from_secs(5), async {
        let model = host.core.sessions.terminal_model(&session).unwrap();
        loop {
            if model
                .mode()
                .contains(runner_terminal::TerminalModeFlags::BRACKETED_PASTE)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("bracketed paste mode must become active");

    let model = host.core.sessions.terminal_model(&session).unwrap();
    let rev_before = model.input_reset_guard();
    let src2 = write_temp_file(&dir, "second.png", &runner_core::attachments::test_png());
    let src3 = write_temp_file(&dir, "third.log", b"log-line");
    let pasted2 = host
        .fixture
        .client
        .remote_terminal_paste_files(
            "2".into(),
            session.clone(),
            vec![src2, src3],
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(pasted2, 2);
    let bracketed = host.wait_for_input_count(&session, 1).await;
    assert_eq!(
        model.input_reset_guard(),
        rev_before + 1,
        "multi-file paste must produce exactly one InputEvent::Paste observation"
    );
    let text = String::from_utf8(bracketed[0].clone()).unwrap();
    assert!(
        text.starts_with("\x1b[200~") && text.ends_with("\x1b[201~"),
        "bracketed paste on must wrap paste: {text:?}"
    );
    let pos_second = text.find("second.png").expect("second.png in paste");
    let pos_third = text.find("third.log").expect("third.log in paste");
    assert!(
        pos_second < pos_third,
        "multi-file paste must preserve gesture order: {text:?}"
    );

    // Normal input keeps working after both upload success and upload failure!
    let bad = write_temp_file(&dir, "bad.png", b"not-a-png");
    assert!(host
        .fixture
        .client
        .remote_terminal_paste_files(
            "2".into(),
            session.clone(),
            vec![bad],
            CancellationToken::new(),
            None,
        )
        .await
        .is_err());
    host.runtime.clear_inputs();
    host.fixture
        .client
        .input("2".into(), session.clone(), b"after".to_vec())
        .await
        .unwrap();
    let after = host.wait_for_input_count(&session, 1).await;
    assert_eq!(after[0], b"after");
}

fn watch_terminal_controller(
    attachment: &mut TerminalAttachment,
) -> watch::Receiver<runner_core::protocol::terminal::TerminalController> {
    let (tx, rx) = watch::channel(attachment.snapshot.controller.clone());
    attachment.frames.install_sink(Box::new(move |frame| {
        if let Some(runner_core::protocol::terminal::TerminalFrame::Resized {
            controller, ..
        }) = frame
        {
            tx.send_replace(controller);
        }
        true
    }));
    rx
}

async fn wait_terminal_controller(
    rx: &mut watch::Receiver<runner_core::protocol::terminal::TerminalController>,
    expected: runner_core::protocol::terminal::TerminalController,
    label: &str,
) {
    tokio::time::timeout(Duration::from_secs(5), async {
        rx.wait_for(|controller| *controller == expected)
            .await
            .expect("terminal frame watch must stay open");
    })
    .await
    .expect(label);
}

#[tokio::test]
async fn control_takeback_recovery_replacement_rename_wsl_full_queue_cancel_and_resize_resync() {
    use runner_core::protocol::terminal::TerminalController;

    let host = UploadHost::new().await;
    let session = host.start_chat().await;
    let mut term = host.attach_controlled(&session).await;
    let mut controller_rx = watch_terminal_controller(&mut term);
    let dir = tempfile::tempdir().unwrap();

    // 1. Pause after reservation -> host takes back AND returns control to same channel ->
    // controller_revision changed -> MUST fail with zero input and zero leftover files!
    let after_start = TestGate::new();
    *host
        .fixture
        .client
        .0
        .hooks
        .upload_after_start_gate
        .lock()
        .unwrap() = Some(after_start.clone());
    let f1 = write_temp_file(&dir, "rev-check.txt", b"hello");
    let client = host.fixture.client.clone();
    let s1 = session.clone();
    let upload = tokio::spawn(async move {
        client
            .remote_terminal_paste_files("2".into(), s1, vec![f1], CancellationToken::new(), None)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), after_start.entered())
        .await
        .unwrap();

    // Take back on host desktop, then return control to the same remote client (like auto recovery).
    host.core
        .sessions
        .take_back_terminal(&session, 80, 24, 0, 0, &host.core.db)
        .unwrap();
    wait_terminal_controller(
        &mut controller_rx,
        TerminalController::HostDesktop,
        "client must observe host takeback before reclaiming control",
    )
    .await;
    host.fixture
        .client
        .viewport("2".into(), session.clone(), 80, 24, 0, 0, true)
        .await
        .unwrap();
    wait_terminal_controller(
        &mut controller_rx,
        TerminalController::Desktop,
        "client must observe restored Desktop control before step 2",
    )
    .await;
    after_start.release();

    let err = tokio::time::timeout(Duration::from_secs(5), upload)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::ControlLost);
    host.wait_staging_empty("staging quota must return to 0 after control loss")
        .await;
    assert!(host.runtime.all_input_for(&session).is_empty());
    assert!(host.session_upload_files(&session).is_empty());

    // 2. Pause after FIRST rename (2-file batch) -> take back & return control ->
    // MUST roll back first renamed file, send zero input, and leave zero files!
    let (rename_entered_tx, rename_entered_rx) = std::sync::mpsc::channel();
    let (rename_rel_tx, rename_rel_rx) = std::sync::mpsc::channel();
    let rename_entered_tx = StdMutex::new(Some(rename_entered_tx));
    let rename_rel_rx = StdMutex::new(Some(rename_rel_rx));
    host.core.uploads.with_hooks(|h| {
        h.after_rename = Some(Arc::new(move |idx, _| {
            if idx == 0 {
                if let Some(tx) = rename_entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = rename_rel_rx.lock().unwrap().take() {
                    let _ = rx.recv();
                }
            }
            Ok(())
        }));
    });
    let client = host.fixture.client.clone();
    let s2 = session.clone();
    let fa = write_temp_file(&dir, "first.txt", b"111");
    let fb = write_temp_file(&dir, "second.txt", b"222");
    let upload2 = tokio::spawn(async move {
        client
            .remote_terminal_paste_files(
                "2".into(),
                s2,
                vec![fa, fb],
                CancellationToken::new(),
                None,
            )
            .await
    });
    tokio::task::spawn_blocking(move || {
        rename_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("must hit after_rename hook");
    })
    .await
    .unwrap();
    host.core
        .sessions
        .take_back_terminal(&session, 80, 24, 0, 0, &host.core.db)
        .unwrap();
    wait_terminal_controller(
        &mut controller_rx,
        TerminalController::HostDesktop,
        "client must observe host takeback during rename before reclaiming control",
    )
    .await;
    host.core
        .sessions
        .browser_resize(
            &session,
            1,
            "client",
            80,
            24,
            0,
            0,
            true,
            false,
            &host.core.db,
        )
        .unwrap();
    wait_terminal_controller(
        &mut controller_rx,
        TerminalController::Desktop,
        "client must observe restored Desktop control before step 3",
    )
    .await;
    rename_rel_tx.send(()).unwrap();

    let err = tokio::time::timeout(Duration::from_secs(5), upload2)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::ControlLost);
    host.core.uploads.with_hooks(|h| {
        h.after_rename = None;
    });
    assert!(host.runtime.all_input_for(&session).is_empty());
    assert!(host.session_upload_files(&session).is_empty());
    assert_eq!(host.core.uploads.staging_usage(), (0, 0));

    // 3. Failed second rename -> rolls back first renamed file with zero input!
    host.core.uploads.with_hooks(|h| {
        h.after_rename = Some(Arc::new(|idx, _| {
            if idx == 1 {
                Err(std::io::Error::other("injected second rename failure"))
            } else {
                Ok(())
            }
        }));
    });
    let err = host
        .fixture
        .client
        .remote_terminal_paste_files(
            "2".into(),
            session.clone(),
            vec![
                write_temp_file(&dir, "r1.txt", b"a"),
                write_temp_file(&dir, "r2.txt", b"b"),
            ],
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, RemoteUploadError::Failed { .. }));
    host.core.uploads.with_hooks(|h| {
        h.after_rename = None;
    });
    assert!(host.runtime.all_input_for(&session).is_empty());
    assert!(host.session_upload_files(&session).is_empty());
    assert_eq!(host.core.uploads.staging_usage(), (0, 0));

    // 4. WSL2 path translation (valid Windows path + custom automount root AND failure rollback)!
    {
        assert_eq!(
            runner_core::wsl_paths::host_to_linux_path(
                "Ubuntu",
                r"C:\Users\alice\AppData\Roaming\Runner\remote-uploads\terminal\s1\u1\shot.png",
                "/mnt",
            )
            .unwrap(),
            "/mnt/c/Users/alice/AppData/Roaming/Runner/remote-uploads/terminal/s1/u1/shot.png"
        );
        assert_eq!(
            runner_core::wsl_paths::host_to_linux_path(
                "Ubuntu",
                r"D:\Runner Data\remote-uploads\terminal\s1\u1\a b.png",
                "/custom-mnt",
            )
            .unwrap(),
            "/custom-mnt/d/Runner Data/remote-uploads/terminal/s1/u1/a b.png"
        );
        assert!(runner_core::wsl_paths::host_to_linux_path(
            "Ubuntu",
            r"\\wsl.localhost\Debian\tmp\shot.png",
            "/mnt",
        )
        .is_err());

        let binding = host
            .core
            .sessions
            .capture_browser_terminal_binding(&session, 1)
            .unwrap();
        let started = host
            .core
            .uploads
            .start(
                1,
                c::UploadStartRequest {
                    id: 1,
                    name: "wsl.txt".into(),
                    size: 3,
                    media_type: None,
                    terminal_session: Some(session.clone()),
                },
                Some(binding),
            )
            .unwrap();
        host.core
            .uploads
            .chunk(
                1,
                c::UploadChunkRequest {
                    id: 2,
                    upload_id: started.upload_id.clone(),
                    offset: 0,
                    data: c::TerminalBytes(b"wsl".to_vec()),
                },
            )
            .unwrap();
        let claimed = host
            .core
            .uploads
            .claim_paste_batch(1, &session, std::slice::from_ref(&started.upload_id))
            .unwrap();
        let mut created = Vec::new();
        host.core.uploads.with_hooks(|h| {
            h.force_wsl_translation_error = true;
        });
        let prep = host.core.uploads.prepare_paste_files(
            &claimed,
            host.core.uploads.now().mono,
            &ExecutionTarget::Wsl2 {
                distro: "Ubuntu".into(),
                user: "root".into(),
            },
            "/mnt",
            &mut created,
        );
        host.core.uploads.with_hooks(|h| {
            h.force_wsl_translation_error = false;
        });
        assert!(prep.is_err(), "WSL2 translation failure must be reported");
        assert!(
            !created.is_empty(),
            "file was renamed before translation failed"
        );
        host.core
            .uploads
            .rollback_paste_batch(claimed.batch_id, &session, &created);
        assert!(host.session_upload_files(&session).is_empty());
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));
    }

    // 5. Replaced terminal (`terminal_instance_id` changed) & `uploadCancel` after claim before
    // admission both roll back with zero input and zero leftover files!
    {
        let binding = host
            .core
            .sessions
            .capture_browser_terminal_binding(&session, 1)
            .unwrap();
        let started = host
            .core
            .uploads
            .start(
                1,
                c::UploadStartRequest {
                    id: 1,
                    name: "cancel-me.txt".into(),
                    size: 3,
                    media_type: None,
                    terminal_session: Some(session.clone()),
                },
                Some(binding.clone()),
            )
            .unwrap();
        host.core
            .uploads
            .chunk(
                1,
                c::UploadChunkRequest {
                    id: 2,
                    upload_id: started.upload_id.clone(),
                    offset: 0,
                    data: c::TerminalBytes(b"abc".to_vec()),
                },
            )
            .unwrap();
        let claimed = host
            .core
            .uploads
            .claim_paste_batch(1, &session, std::slice::from_ref(&started.upload_id))
            .unwrap();
        let mut created = Vec::new();
        let _prepared = host
            .core
            .uploads
            .prepare_paste_files(
                &claimed,
                host.core.uploads.now().mono,
                &ExecutionTarget::Native,
                "/mnt",
                &mut created,
            )
            .unwrap();
        // Cancel arrives while claimed before admission!
        host.core
            .uploads
            .cancel(
                1,
                c::UploadCancelRequest {
                    id: 3,
                    upload_id: started.upload_id,
                },
            )
            .unwrap();
        assert_eq!(
            host.core
                .uploads
                .begin_admit(claimed.batch_id, host.core.uploads.now().mono)
                .unwrap_err()
                .1,
            crate::companion::uploads::ERR_UPLOAD_CANCELLED
        );
        host.core
            .uploads
            .rollback_paste_batch(claimed.batch_id, &session, &created);
        assert!(host.session_upload_files(&session).is_empty());
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));

        // Replaced terminal (mismatched terminal_instance_id) fails verification cleanly.
        let mut stale_binding = binding;
        stale_binding.terminal_instance_id += 99;
        assert!(host
            .core
            .sessions
            .verify_browser_terminal_binding(&session, 1, &stale_binding)
            .is_err());
    }

    // 6. Full terminal input queue rolls back with zero extra input and zero leftover files!
    {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        host.core.sessions.before_input_write(&session, move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        host.core
            .sessions
            .browser_input(&session, 1, b"hold")
            .unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("input worker must enter before_input_write hook");
        // Fill the remaining capacity up to INPUT_QUEUE_LIMIT (1 MiB) so any paste overflows.
        let fill = vec![b'x'; 1024 * 1024 - 4];
        host.core
            .sessions
            .browser_input(&session, 1, &fill)
            .unwrap();

        let f_full = write_temp_file(&dir, "full-q.txt", b"full");
        let err = host
            .fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![f_full],
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, RemoteUploadError::Failed { .. }),
            "full input queue must reject admission: {err:?}"
        );
        assert!(host.session_upload_files(&session).is_empty());
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));

        // Release the blocked input worker and confirm only `hold` + `fill` were written (no paste).
        let _ = release_tx.send(());
        let written = host.wait_for_input_count(&session, 2).await;
        assert_eq!(written[0], b"hold");
        assert_eq!(written[1].len(), 1024 * 1024 - 4);
        host.runtime.clear_inputs();
    }

    // 7. Unchanged control across resize AND mirror resync still succeeds!
    let after_start_ok = TestGate::new();
    *host
        .fixture
        .client
        .0
        .hooks
        .upload_after_start_gate
        .lock()
        .unwrap() = Some(after_start_ok.clone());
    let f_ok = write_temp_file(&dir, "resize-ok.txt", b"still-ours");
    let client = host.fixture.client.clone();
    let s_ok = session.clone();
    let upload_ok = tokio::spawn(async move {
        client
            .remote_terminal_paste_files(
                "2".into(),
                s_ok,
                vec![f_ok],
                CancellationToken::new(),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), after_start_ok.entered())
        .await
        .unwrap();
    // Resize AND mirror resync (fresh snapshot on the same channel preserving control) ->
    // controller_revision and terminal_instance_id stay unchanged!
    host.fixture
        .client
        .queue_viewport("2".into(), session.clone(), 100, 30, 0, 0)
        .await
        .unwrap();
    let _resync_sub = host
        .fixture
        .client
        .attach(runner_core::remote::RemoteTerminal {
            computer: "2".into(),
            session: session.clone(),
            cols: 100,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
            take_control: false,
            passive: false,
        })
        .await
        .unwrap();
    after_start_ok.release();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), upload_ok)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        1
    );
    let inputs = host.wait_for_input_count(&session, 1).await;
    assert!(String::from_utf8(inputs[0].clone())
        .unwrap()
        .contains("resize-ok.txt"));
}

async fn advance_with_pings(secs: u64) {
    for _ in 0..secs {
        tokio::time::advance(Duration::from_secs(1)).await;
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
    }
}

#[tokio::test]
async fn deadlines_30s_request_150s_batch_pre_dispatch_expiry_host_queue_expiry_and_post_dispatch_unconfirmed(
) {
    let host = UploadHost::new().await;
    let session = host.start_chat().await;
    let _term = host.attach_controlled(&session).await;
    let dir = tempfile::tempdir().unwrap();

    // 1. Stall one chunk request for 30 s -> TimedOut, sends uploadCancel, sends NO commit!
    {
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
        let (rel_tx, rel_rx) = std::sync::mpsc::channel();
        *host.fixture.core.upload_chunk_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: entered_tx,
            release: rel_rx,
        });
        let f = write_temp_file(&dir, "stall30.bin", &[b'a'; 1024]);
        let client = host.fixture.client.clone();
        let s = session.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("chunk must reach host")
            .unwrap();
        tokio::time::pause();
        advance_with_pings(31).await;
        tokio::time::resume();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::TimedOut);
        let _ = rel_tx.send(());
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = host.fixture.core.upload_cancel_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !host
                    .fixture
                    .core
                    .upload_cancel_ids
                    .lock()
                    .unwrap()
                    .is_empty()
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("uploadCancel must be sent after 30s chunk timeout");
        assert!(host.runtime.all_input_for(&session).is_empty());
    }

    // 2. Keep chunks progressing past 150 s absolute batch deadline -> TimedOut, no commit!
    {
        let between_gate = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_between_chunks_gate
            .lock()
            .unwrap() = Some(between_gate.clone());
        let f = write_temp_file(&dir, "slow150.bin", &[b'b'; 96 * 1024]);
        let client = host.fixture.client.clone();
        let s = session.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), between_gate.entered())
            .await
            .unwrap();
        tokio::time::pause();
        advance_with_pings(151).await;
        tokio::time::resume();
        between_gate.release();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::TimedOut);
        assert!(host.runtime.all_input_for(&session).is_empty());
        // Best-effort non-blocking uploadCancel recovers known IDs promptly on the original
        // healthy route without extending the 150 s batch deadline.
        host.wait_staging_empty(
            "known IDs must recover promptly via uploadCancel after 150s deadline",
        )
        .await;
    }

    // 2b. Definitive pre-claim host refusal on terminalPasteUploads promptly cancels known IDs!
    {
        *host
            .fixture
            .core
            .upload_paste_error_override
            .lock()
            .unwrap() = Some((
            c::ErrorCode::Failed,
            "Too many terminal requests are pending.",
        ));
        let f_refused = write_temp_file(&dir, "preclaim-refused.txt", b"preclaim");
        let err = host
            .fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![f_refused],
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RemoteUploadError::Failed { .. }));
        host.wait_staging_empty(
            "pre-claim host refusal must promptly cancel known reservations via uploadCancel",
        )
        .await;
        assert!(host.runtime.all_input_for(&session).is_empty());
    }

    // 3. Expire a queued commit BEFORE dispatch (`hold_commit_dispatch = true`) ->
    // client drops commit before `records.queue`, sends NO commit to host, returns TimedOut!
    {
        host.fixture
            .client
            .0
            .hooks
            .hold_commit_dispatch
            .store(true, Ordering::Release);
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_request_timeout_override
            .lock()
            .unwrap() = Some(Duration::from_secs(5));
        let before_commit = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_before_commit_gate
            .lock()
            .unwrap() = Some(before_commit.clone());
        let f = write_temp_file(&dir, "predispatch.txt", b"hello");
        let client = host.fixture.client.clone();
        let s = session.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), before_commit.entered())
            .await
            .unwrap();
        tokio::time::pause();
        before_commit.release();
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        advance_with_pings(6).await;
        tokio::time::resume();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(
            err,
            RemoteUploadError::TimedOut,
            "pre-dispatch commit expiry must report TimedOut, NOT PasteUnconfirmed"
        );
        host.fixture
            .client
            .0
            .hooks
            .hold_commit_dispatch
            .store(false, Ordering::Release);
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_request_timeout_override
            .lock()
            .unwrap() = None;
        let _ = host.fixture.client.overview("2".into()).await.unwrap();
        assert!(host.runtime.all_input_for(&session).is_empty());
    }

    // 4. Hold commit in host queue for 30 s (via ControlledClock) -> host expires & rolls back!
    {
        let (paste_in, mut paste_entered) = mpsc::unbounded_channel();
        let (paste_rel_tx, paste_rel_rx) = std::sync::mpsc::channel();
        *host.fixture.core.upload_paste_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: paste_in,
            release: paste_rel_rx,
        });
        let f = write_temp_file(&dir, "host-expire.txt", b"late");
        let client = host.fixture.client.clone();
        let s = session.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), paste_entered.recv())
            .await
            .unwrap()
            .unwrap();
        // Advance host's UploadClock by 31 s while commit is waiting in host queue!
        host.clock.advance_secs(31);
        paste_rel_tx.send(()).unwrap();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::TimedOut);
        assert!(host.runtime.all_input_for(&session).is_empty());
        assert!(host.session_upload_files(&session).is_empty());
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));
    }

    // 5. Lose reply AFTER host admission + send late uploadCancel ->
    // EXACTLY 1 paste reached terminal, files RETAINED, client returns PasteUnconfirmed, no retry!
    {
        // Block client reads right after commit is admitted on host so the result frame cannot
        // reach the client, then drop the route!
        let f = write_temp_file(&dir, "unconfirmed.txt", b"precious");
        let before_commit = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_before_commit_gate
            .lock()
            .unwrap() = Some(before_commit.clone());
        let client = host.fixture.client.clone();
        let s = session.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), before_commit.entered())
            .await
            .unwrap();
        // Block client inbound reads BEFORE releasing commit so client sends commit, host admits
        // it, and client never receives the reply before route drop!
        host.fixture
            .relay
            .writer
            .block_reads
            .store(true, Ordering::Release);
        let admitted = host.fixture.core.upload_paste_admitted.notified();
        tokio::pin!(admitted);
        admitted.as_mut().enable();
        before_commit.release();
        tokio::time::timeout(Duration::from_secs(5), admitted)
            .await
            .expect("host must admit paste");
        // Verify late uploadCancel on host after admission is a no-op and files remain!
        let files_after_admit = host.session_upload_files(&session);
        assert_eq!(files_after_admit.len(), 1);
        let ulid_dir_name = files_after_admit[0]
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        host.core
            .uploads
            .cancel(
                1,
                c::UploadCancelRequest {
                    id: 777,
                    upload_id: ulid_dir_name,
                },
            )
            .unwrap();
        assert!(
            files_after_admit[0].exists(),
            "late uploadCancel after admission must retain committed files"
        );

        // Drop route -> client sees post-dispatch disconnect -> PasteUnconfirmed!
        host.fixture.drop_route().await;
        host.fixture
            .relay
            .writer
            .block_reads
            .store(false, Ordering::Release);
        host.fixture.relay.writer.reader.wake();

        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::PasteUnconfirmed);
        // Exactly 1 paste reached the terminal (zero retry).
        let inputs = host.wait_for_input_count(&session, 1).await;
        assert_eq!(inputs.len(), 1);
        assert!(String::from_utf8(inputs[0].clone())
            .unwrap()
            .contains("unconfirmed.txt"));
        assert!(files_after_admit[0].exists());
    }
}

#[tokio::test]
async fn host_teardown_with_linger_and_session_kill_during_after_rename_block_admission_and_roll_back(
) {
    let host = UploadHost::new().await;
    let session = host.start_chat().await;
    let dir = tempfile::tempdir().unwrap();

    // 1. Real companion::Adapter with linger dropped during `after_rename` gate:
    //    the blocking paste worker holds `Arc<Lease>`, so `Lease::drop` has NOT fired yet,
    //    but `Adapter::drop` invalidates channel uploads independently and blocks admission!
    {
        let linger = crate::companion::LingerStore::new();
        let backend: Arc<dyn crate::companion::core::Core> =
            Arc::new(DaemonCore::new(Arc::downgrade(&host.core)));
        let token = linger.token("peer-fp");
        let mut adapter = crate::companion::Adapter::with_linger(
            Arc::clone(&backend),
            77,
            "LingerPeer".into(),
            Arc::clone(&linger),
            "peer-fp".into(),
            token,
        )
        .unwrap();

        // Attach & take control on channel 77.
        adapter
            .request(c::ClientMessage::Attach(c::AttachRequest {
                id: 1,
                session: session.clone(),
                cols: 80,
                rows: 24,
                cell_width: None,
                cell_height: None,
                control: c::ControlMode::Take,
                history: Some(2),
                resume: None,
                graphics: None,
            }))
            .await
            .unwrap();
        // Drain Adapter output until Resized confirms Attach finished and installed the stream.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(bytes) = adapter.next(true).await.unwrap() {
                    let msg: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    if msg["type"] == "resized" {
                        break;
                    }
                } else {
                    adapter.changed().await.unwrap();
                }
            }
        })
        .await
        .expect("linger adapter must finish attach and own terminal control on channel 77");

        // Reserve & upload a file on channel 77 through UploadStore directly (same channel).
        let binding = host
            .core
            .sessions
            .capture_browser_terminal_binding(&session, 77)
            .unwrap();
        let started = host
            .core
            .uploads
            .start(
                77,
                c::UploadStartRequest {
                    id: 2,
                    name: "linger-drop.txt".into(),
                    size: 6,
                    media_type: None,
                    terminal_session: Some(session.clone()),
                },
                Some(binding),
            )
            .unwrap();
        host.core
            .uploads
            .chunk(
                77,
                c::UploadChunkRequest {
                    id: 3,
                    upload_id: started.upload_id.clone(),
                    offset: 0,
                    data: c::TerminalBytes(b"linger".to_vec()),
                },
            )
            .unwrap();

        // Gate `after_rename` inside the real Adapter's `TerminalJob::PasteUploads` worker!
        let (rename_tx, rename_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let rename_tx = StdMutex::new(Some(rename_tx));
        let release_rx = StdMutex::new(Some(release_rx));
        host.core.uploads.with_hooks(|h| {
            h.after_rename = Some(Arc::new(move |idx, _| {
                if idx == 0 {
                    if let Some(tx) = rename_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = release_rx.lock().unwrap().take() {
                        let _ = rx.recv();
                    }
                }
                Ok(())
            }));
        });

        let model = host.core.sessions.terminal_model(&session).unwrap();
        let rev_before = model.input_reset_guard();

        adapter
            .request(c::ClientMessage::TerminalPasteUploads(
                c::TerminalPasteUploadsRequest {
                    id: 4,
                    session: session.clone(),
                    uploads: vec![started.upload_id],
                },
            ))
            .await
            .unwrap();
        tokio::task::spawn_blocking(move || {
            rename_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("real Adapter paste worker must hit after_rename")
        })
        .await
        .unwrap();

        // Drop the real Adapter with linger active while worker is paused holding `Arc<Lease>`!
        drop(adapter);
        let _ = release_tx.send(());

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if host.core.uploads.staging_usage() == (0, 0)
                    && host.session_upload_files(&session).is_empty()
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropped Adapter's paste worker must roll back files and staging");
        host.core.uploads.with_hooks(|h| h.after_rename = None);
        assert_eq!(
            model.input_reset_guard(),
            rev_before,
            "Adapter teardown during after_rename must produce zero InputEvent::Paste observations"
        );
        assert!(host.runtime.all_input_for(&session).is_empty());
        assert!(host.session_upload_files(&session).is_empty());
        drop(linger);
    }

    // 2. Kill the session during `after_rename` (leaving retained model/terminal while taking
    //    `handle` and setting `killed = true`) -> returns TerminalNotRunning, zero observation,
    //    zero PTY input, zero leftover files!
    {
        let _term = tokio::time::timeout(Duration::from_secs(5), host.attach_controlled(&session))
            .await
            .expect("part 2 attach_controlled must not hang");
        let model = host.core.sessions.terminal_model(&session).unwrap();
        let rev_before = model.input_reset_guard();

        let (rename_tx, rename_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let rename_tx = StdMutex::new(Some(rename_tx));
        let release_rx = StdMutex::new(Some(release_rx));
        host.core.uploads.with_hooks(|h| {
            h.after_rename = Some(Arc::new(move |idx, _| {
                if idx == 0 {
                    if let Some(tx) = rename_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = release_rx.lock().unwrap().take() {
                        let _ = rx.recv();
                    }
                }
                Ok(())
            }));
        });

        let f = write_temp_file(&dir, "killed-mid-rename.txt", b"killme");
        let client = host.fixture.client.clone();
        let s = session.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::task::spawn_blocking(move || {
            rename_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("paste must reach after_rename before kill")
        })
        .await
        .unwrap();

        let kill_sessions = Arc::clone(&host.core.sessions);
        let kill_id = session.clone();
        tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || kill_sessions.kill(&kill_id)),
        )
        .await
        .expect("kill must not block while after_rename is held")
        .unwrap()
        .unwrap();
        let _ = release_tx.send(());

        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        host.core.uploads.with_hooks(|h| h.after_rename = None);
        assert_eq!(err, RemoteUploadError::TerminalNotRunning);
        assert_eq!(
            model.input_reset_guard(),
            rev_before,
            "killed session must produce zero InputEvent::Paste observations"
        );
        assert!(host.runtime.all_input_for(&session).is_empty());
        assert!(host.session_upload_files(&session).is_empty());
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));
    }

    // 3. Admission-vs-kill serialization boundary at `terminal_control`:
    //    (a) When admission already holds `terminal_control` and pauses after releasing the state
    //        lock (right before `model.observe_input`), a concurrent `kill` must wait on
    //        `terminal_control` and cannot mark `killed` or call `runtime.stop` until admission
    //        finishes observing and queueing the paste.
    //    (b) When `kill` acquires `terminal_control` first, sets `killed = true`, drops the guard,
    //        and pauses inside `runtime.stop` (before `handle.take()`), admission must not block
    //        on `runtime.stop` and must reject with `TerminalNotRunning` and roll back files.
    {
        // (a) Admission enters before `kill`.
        let session_a = host.start_chat().await;
        let _term_a = host.attach_controlled(&session_a).await;
        let model_a = host.core.sessions.terminal_model(&session_a).unwrap();
        let rev_a_before = model_a.input_reset_guard();

        let (obs_in_tx, obs_in_rx) = std::sync::mpsc::channel();
        let (obs_rel_tx, obs_rel_rx) = std::sync::mpsc::channel();
        let (kill_in_tx, kill_in_rx) = std::sync::mpsc::channel();
        let stop_called = Arc::new(AtomicBool::new(false));
        let stop_saw_paste_observed = Arc::new(AtomicBool::new(false));

        host.core
            .sessions
            .set_before_paste_observe_hook(&session_a, move || {
                let _ = obs_in_tx.send(());
                let _ = obs_rel_rx.recv();
            });
        host.core
            .sessions
            .set_before_kill_control_lock_hook(&session_a, move || {
                let _ = kill_in_tx.send(());
            });
        {
            let stop_called = Arc::clone(&stop_called);
            let stop_saw_paste_observed = Arc::clone(&stop_saw_paste_observed);
            let model_a = Arc::clone(&model_a);
            host.runtime.set_stop_hook(&session_a, move || {
                stop_called.store(true, Ordering::SeqCst);
                if model_a.input_reset_guard() > rev_a_before {
                    stop_saw_paste_observed.store(true, Ordering::SeqCst);
                }
            });
        }

        let fa = write_temp_file(&dir, "admit-first.txt", b"admit-wins");
        let client_a = host.fixture.client.clone();
        let sa = session_a.clone();
        let paste_a = tokio::spawn(async move {
            client_a
                .remote_terminal_paste_files(
                    "2".into(),
                    sa,
                    vec![fa],
                    CancellationToken::new(),
                    None,
                )
                .await
        });
        tokio::task::spawn_blocking(move || {
            obs_in_rx.recv_timeout(Duration::from_secs(5)).expect(
                "admission must pause at before_paste_observe while holding terminal_control",
            )
        })
        .await
        .unwrap();

        let kill_sessions = Arc::clone(&host.core.sessions);
        let kill_sa = session_a.clone();
        let kill_a = tokio::task::spawn_blocking(move || kill_sessions.kill(&kill_sa));
        tokio::task::spawn_blocking(move || {
            kill_in_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("kill must reach terminal_control lock attempt")
        })
        .await
        .unwrap();
        assert!(
            !stop_called.load(Ordering::SeqCst),
            "kill must not reach runtime.stop while paste admission holds terminal_control"
        );

        let _ = obs_rel_tx.send(());
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), paste_a)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            1
        );
        tokio::time::timeout(Duration::from_secs(5), kill_a)
            .await
            .expect("kill must finish once paste admission releases terminal_control")
            .unwrap()
            .unwrap();
        assert!(stop_called.load(Ordering::SeqCst));
        assert!(
            stop_saw_paste_observed.load(Ordering::SeqCst),
            "paste admission must observe and queue input before kill can call runtime.stop"
        );

        // (b) `kill` wins `terminal_control`, marks `killed = true`, drops the guard, and pauses
        //     inside `runtime.stop` before `handle.take()`.
        let session_b = host.start_chat().await;
        let _term_b = host.attach_controlled(&session_b).await;
        let model_b = host.core.sessions.terminal_model(&session_b).unwrap();
        let rev_b_before = model_b.input_reset_guard();

        let (rename_tx, rename_rx) = std::sync::mpsc::channel();
        let (rename_rel_tx, rename_rel_rx) = std::sync::mpsc::channel();
        let rename_tx = StdMutex::new(Some(rename_tx));
        let rename_rel_rx = StdMutex::new(Some(rename_rel_rx));
        host.core.uploads.with_hooks(|h| {
            h.after_rename = Some(Arc::new(move |idx, _| {
                if idx == 0 {
                    if let Some(tx) = rename_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = rename_rel_rx.lock().unwrap().take() {
                        let _ = rx.recv();
                    }
                }
                Ok(())
            }));
        });

        let (stop_in_tx, stop_in_rx) = std::sync::mpsc::channel();
        let (stop_rel_tx, stop_rel_rx) = std::sync::mpsc::channel();
        host.runtime.set_stop_hook(&session_b, move || {
            let _ = stop_in_tx.send(());
            let _ = stop_rel_rx.recv();
        });

        let fb = write_temp_file(&dir, "kill-first.txt", b"kill-wins");
        let client_b = host.fixture.client.clone();
        let sb = session_b.clone();
        let paste_b = tokio::spawn(async move {
            client_b
                .remote_terminal_paste_files(
                    "2".into(),
                    sb,
                    vec![fb],
                    CancellationToken::new(),
                    None,
                )
                .await
        });
        tokio::task::spawn_blocking(move || {
            rename_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("paste must reach after_rename before kill starts")
        })
        .await
        .unwrap();

        let kill_sessions = Arc::clone(&host.core.sessions);
        let kill_sb = session_b.clone();
        let kill_b = tokio::task::spawn_blocking(move || kill_sessions.kill(&kill_sb));
        tokio::task::spawn_blocking(move || {
            stop_in_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("kill must mark killed, release terminal_control, and enter runtime.stop")
        })
        .await
        .unwrap();

        // Release `after_rename` while `runtime.stop` is still blocked; admission must acquire
        // `terminal_control` immediately, see `killed = true`, reject, and roll back files.
        let _ = rename_rel_tx.send(());
        let err_b = tokio::time::timeout(Duration::from_secs(5), paste_b)
            .await
            .expect("admission must not block waiting on runtime.stop")
            .unwrap()
            .unwrap_err();
        host.core.uploads.with_hooks(|h| h.after_rename = None);
        assert_eq!(err_b, RemoteUploadError::TerminalNotRunning);
        assert_eq!(
            model_b.input_reset_guard(),
            rev_b_before,
            "kill-before-admit must produce zero InputEvent::Paste observations"
        );
        assert!(host.runtime.all_input_for(&session_b).is_empty());
        assert!(host.session_upload_files(&session_b).is_empty());
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));

        let _ = stop_rel_tx.send(());
        tokio::time::timeout(Duration::from_secs(5), kill_b)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn ipc_reply_loss_after_admission_and_wrong_count_commit_reply_report_unconfirmed() {
    let host = UploadHost::new().await;
    let session = host.start_chat().await;
    let _term = host.attach_controlled(&session).await;
    let dir = tempfile::tempdir().unwrap();

    // 1. Local IPC reply lost AFTER host admission -> SocketTransport reports PasteUnconfirmed
    //    with exactly one paste admitted and zero retry!
    {
        #[cfg(unix)]
        let sock_root = super::super::super::tests::socket_root();
        let mut ipc_core = host.core.as_ref().clone();
        ipc_core.remote = super::super::super::RemoteHandle {
            client: Some(host.fixture.client.clone()),
            ..Default::default()
        };
        #[cfg(unix)]
        let endpoint =
            runner_core::app_paths::IpcEndpoint(sock_root.path().join("reply-loss.sock"));
        #[cfg(windows)]
        let endpoint = runner_core::app_paths::IpcEndpoint(
            format!(r"\\.\pipe\runner-reply-loss-{}", uuid::Uuid::new_v4()).into(),
        );
        let mut listener = crate::ipc::IpcListener::bind(&endpoint).unwrap();
        let server_cancel = CancellationToken::new();
        let conn_cancel = server_cancel.clone();
        let server_task = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let _ = crate::daemon::server::remote_test_connection(stream, ipc_core, 1, conn_cancel)
                .await;
        });

        let ep = endpoint.clone();
        let ipc = tokio::task::spawn_blocking(move || {
            runner_core::protocol::socket::SocketTransport::connect_with_timeout(
                &ep,
                runner_core::protocol::wire::Hello {
                    exe_sha256: "remote-test".into(),
                    client: "remote-test".into(),
                },
                Duration::from_secs(5),
            )
            .unwrap()
            .client()
        })
        .await
        .unwrap();

        let before_commit = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_before_commit_gate
            .lock()
            .unwrap() = Some(before_commit.clone());

        let f = write_temp_file(&dir, "ipc-lost-reply.txt", b"ipc-admitted");
        let s = session.clone();
        let ipc_call = tokio::task::spawn_blocking(move || {
            ipc.remote_terminal_paste_files("2".into(), s, vec![f])
        });

        tokio::time::timeout(Duration::from_secs(5), before_commit.entered())
            .await
            .unwrap();
        // Hold host reply from reaching client daemon so the local IPC reply cannot be written yet.
        host.fixture
            .relay
            .writer
            .block_reads
            .store(true, Ordering::Release);
        let admitted = host.fixture.core.upload_paste_admitted.notified();
        tokio::pin!(admitted);
        admitted.as_mut().enable();
        before_commit.release();
        tokio::time::timeout(Duration::from_secs(5), admitted)
            .await
            .expect("host must admit paste");
        let inputs = host.wait_for_input_count(&session, 1).await;
        assert_eq!(inputs.len(), 1);
        assert!(String::from_utf8(inputs[0].clone())
            .unwrap()
            .contains("ipc-lost-reply.txt"));

        // Now sever the local IPC connection after admission, before any IPC response is written!
        server_cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;

        let err = tokio::time::timeout(Duration::from_secs(5), ipc_call)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(
            err.upload_error(),
            Some(&RemoteUploadError::PasteUnconfirmed),
            "post-dispatch local IPC reply loss must surface PasteUnconfirmed: {err:?}"
        );

        // Unblock relay reads and finish a same-route round-trip so the unblocked reply is fully
        // processed before confirming still exactly 1 paste (zero retry).
        host.fixture
            .relay
            .writer
            .block_reads
            .store(false, Ordering::Release);
        host.fixture.relay.writer.reader.wake();
        let _ = host.fixture.client.overview("2".into()).await.unwrap();
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));
        assert_eq!(host.runtime.all_input_for(&session).len(), 1);
    }

    // 2. Wrong-count commit success from host reports PasteUnconfirmed rather than Ok!
    {
        host.runtime.clear_inputs();
        *host
            .fixture
            .core
            .upload_paste_count_override
            .lock()
            .unwrap() = Some(99);
        let f = write_temp_file(&dir, "wrong-count.txt", b"mismatch");
        let err = host
            .fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![f],
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::PasteUnconfirmed);
        let inputs = host.wait_for_input_count(&session, 1).await;
        assert_eq!(inputs.len(), 1);
    }
}

#[tokio::test]
async fn caller_disconnect_cancels_upload_and_archive_delete_pause_clean_up() {
    let host = UploadHost::new().await;
    let session_a = host.start_chat().await;
    let session_b = host.start_chat().await;
    let _term_a = host.attach_controlled(&session_a).await;
    let _term_b = host.attach_controlled(&session_b).await;
    let dir = tempfile::tempdir().unwrap();

    // 1. Caller cancellation (as when local IPC disconnects) stops before commit & cleans staging!
    {
        let after_start = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_after_start_gate
            .lock()
            .unwrap() = Some(after_start.clone());
        let cancel = CancellationToken::new();
        let client = host.fixture.client.clone();
        let s = session_a.clone();
        let f = write_temp_file(&dir, "abort.txt", b"cancel-me");
        let cancel_clone = cancel.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], cancel_clone, None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), after_start.entered())
            .await
            .unwrap();
        cancel.cancel();
        after_start.release();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::Cancelled);
        host.wait_staging_empty("staging quota must return to 0 after cancel")
            .await;
        assert!(host.runtime.all_input_for(&session_a).is_empty());
    }

    // 1b. Real local IPC socket disconnect cancels the in-flight upload in `daemon/server.rs`
    // and cleans up host staging with zero commit!
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let after_start = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_after_start_gate
            .lock()
            .unwrap() = Some(after_start.clone());
        #[cfg(unix)]
        let sock_root = super::super::super::tests::socket_root();
        let mut ipc_core = host.core.as_ref().clone();
        ipc_core.remote = super::super::super::RemoteHandle {
            client: Some(host.fixture.client.clone()),
            ..Default::default()
        };
        #[cfg(unix)]
        let endpoint = runner_core::app_paths::IpcEndpoint(sock_root.path().join("ipc-drop.sock"));
        #[cfg(windows)]
        let endpoint = runner_core::app_paths::IpcEndpoint(
            format!(r"\\.\pipe\runner-upload-drop-{}", uuid::Uuid::new_v4()).into(),
        );
        let mut listener = crate::ipc::IpcListener::bind(&endpoint).unwrap();
        let server_cancel = CancellationToken::new();
        let conn_cancel = server_cancel.clone();
        let conn_task = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let _ = crate::daemon::server::remote_test_connection(stream, ipc_core, 1, conn_cancel)
                .await;
        });
        #[cfg(unix)]
        let mut client_stream = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
        #[cfg(windows)]
        let mut client_stream = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&endpoint.0)
            .unwrap();

        let hello = runner_core::protocol::wire::Frame::json(
            runner_core::protocol::wire::HELLO,
            &runner_core::protocol::wire::Hello {
                exe_sha256: "remote-test".into(),
                client: "remote-test".into(),
            },
        )
        .unwrap();
        client_stream
            .write_all(&hello.encode().unwrap())
            .await
            .unwrap();
        let mut hdr = [0u8; 4];
        client_stream.read_exact(&mut hdr).await.unwrap();
        let welcome_len = u32::from_le_bytes(hdr) as usize;
        let mut welcome_body = vec![0u8; welcome_len];
        client_stream.read_exact(&mut welcome_body).await.unwrap();

        let f = write_temp_file(&dir, "ipc-drop.txt", b"drop-ipc");
        let call = runner_core::protocol::wire::Frame::json(
            runner_core::protocol::wire::REQUEST,
            &runner_core::protocol::wire::Call {
                id: 1,
                request: runner_core::protocol::Request::remote_terminal_paste_files {
                    computer: "2".into(),
                    session: session_a.clone(),
                    files: vec![f],
                },
            },
        )
        .unwrap();
        client_stream
            .write_all(&call.encode().unwrap())
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), after_start.entered())
            .await
            .unwrap();
        // Disconnect the local IPC caller while upload is in progress and wait until the server
        // connection actually observes EOF and cancels `request_cancel` before releasing the gate!
        drop(client_stream);
        tokio::time::timeout(Duration::from_secs(5), conn_task)
            .await
            .expect("server connection must close and cancel request on IPC disconnect")
            .unwrap();
        after_start.release();
        host.wait_staging_empty("staging quota must return to 0 after IPC disconnect")
            .await;
        assert!(host.runtime.all_input_for(&session_a).is_empty());
        server_cancel.cancel();
    }

    // 2. Two simultaneous multi-chunk uploads across sibling sessions + concurrent sibling typing,
    //    viewport resize, overview, and route ping/pong under outgoing queue pressure!
    {
        let session_c = host.start_chat().await;
        let _term_c = host.attach_controlled(&session_c).await;
        host.runtime.clear_inputs();

        // Pause chunk 1 of upload A so we can prove sibling input, resize, overview, and ping
        // complete smoothly while BOTH multi-chunk uploads are actively streaming!
        let chunk_gate = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_between_chunks_gate
            .lock()
            .unwrap() = Some(chunk_gate.clone());
        let fa = write_temp_file(&dir, "sib-a.bin", &[b'a'; 512 * 1024]);
        let fb = write_temp_file(&dir, "sib-b.bin", &[b'b'; 512 * 1024]);
        let c1 = host.fixture.client.clone();
        let c2 = host.fixture.client.clone();
        let sa = session_a.clone();
        let sb = session_b.clone();
        let t1 = tokio::spawn(async move {
            c1.remote_terminal_paste_files("2".into(), sa, vec![fa], CancellationToken::new(), None)
                .await
        });
        let t2 = tokio::spawn(async move {
            c2.remote_terminal_paste_files("2".into(), sb, vec![fb], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), chunk_gate.entered())
            .await
            .expect("simultaneous multi-chunk uploads must enter chunk streaming");

        // While uploads are actively streaming, sibling typing, resize, overview, and route
        // keepalive pings all proceed without starvation!
        host.fixture
            .client
            .input("2".into(), session_c.clone(), b"sibling-live".to_vec())
            .await
            .unwrap();
        let sib_inputs = host.wait_for_input_count(&session_c, 1).await;
        assert_eq!(
            sib_inputs[0], b"sibling-live",
            "sibling terminal typing must arrive during simultaneous multi-chunk uploads"
        );
        host.fixture
            .client
            .queue_viewport("2".into(), session_a.clone(), 90, 28, 0, 0)
            .await
            .unwrap();
        let _ = host.fixture.client.overview("2".into()).await.unwrap();

        // Verify a live Companion ping/pong round-trips while both multi-chunk uploads are active!
        let active_route = host.fixture.client.active_route("2").unwrap();
        let mut pongs_rx = active_route.companion_pongs_tx.subscribe();
        let pongs_before = *pongs_rx.borrow();
        active_route.trigger_ping_notify.notify_one();
        tokio::time::timeout(
            Duration::from_secs(5),
            pongs_rx.wait_for(|&n| n > pongs_before),
        )
        .await
        .expect("companion ping/pong must not stall during active multi-chunk uploads")
        .unwrap();

        chunk_gate.release();
        assert_eq!(t1.await.unwrap().unwrap(), 1);
        assert_eq!(t2.await.unwrap().unwrap(), 1);
        assert_eq!(host.session_upload_files(&session_a).len(), 1);
        assert_eq!(host.session_upload_files(&session_b).len(), 1);
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));
    }

    // 2b. Natural drawer-shell exit (`output.rs` -> `close_shell_row`) cleans up uploads immediately!
    {
        let shell_session = host.start_shell().await;
        let _shell_term = host.attach_controlled(&shell_session).await;
        let f_shell = write_temp_file(&dir, "drawer.txt", b"drawer");
        assert_eq!(
            host.fixture
                .client
                .remote_terminal_paste_files(
                    "2".into(),
                    shell_session.clone(),
                    vec![f_shell],
                    CancellationToken::new(),
                    None,
                )
                .await
                .unwrap(),
            1
        );
        assert_eq!(host.session_upload_files(&shell_session).len(), 1);

        // Trigger natural shell process exit (not explicit `session_close`).
        host.runtime.exit_session(&shell_session);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let row = {
                    let conn = host.core.db.get().unwrap();
                    repo::session::get_row(&conn, &shell_session).unwrap()
                };
                if row.is_none() && host.session_upload_files(&shell_session).is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("natural drawer-shell exit must remove the shell row and its upload directory");
    }

    // 3. Abort without replay on host Pause (`ClosingReason::Paused`) -> staging cleaned!
    {
        let after_start = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_after_start_gate
            .lock()
            .unwrap() = Some(after_start.clone());
        let f = write_temp_file(&dir, "pause.txt", b"paused");
        let client = host.fixture.client.clone();
        let s = session_a.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), after_start.entered())
            .await
            .unwrap();
        host.fixture.host(HostCommand::Pause(true)).await;
        after_start.release();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::Disconnected);
        host.wait_staging_empty("staging quota must return to 0 after teardown")
            .await;
    }

    // 3b. Abort without replay on system sleep -> Disconnected, staging cleaned!
    {
        // Unpause host so a fresh route opens, then trigger client system sleep mid-upload.
        host.fixture.host(HostCommand::Pause(false)).await;
        let _term_sleep = host.attach_controlled(&session_a).await;
        let after_start = TestGate::new();
        *host
            .fixture
            .client
            .0
            .hooks
            .upload_after_start_gate
            .lock()
            .unwrap() = Some(after_start.clone());
        let f = write_temp_file(&dir, "sleep.txt", b"sleeping");
        let client = host.fixture.client.clone();
        let s = session_a.clone();
        let task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files("2".into(), s, vec![f], CancellationToken::new(), None)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), after_start.entered())
            .await
            .unwrap();
        let sleep_snap =
            host.fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, None);
        let client_sleep = host
            .fixture
            .client
            .begin_sleep(sleep_snap.generation, sleep_snap.close_deadline());
        let _ = host
            .fixture
            .client
            .wait_parked(
                client_sleep,
                sleep_snap.generation,
                sleep_snap.close_deadline(),
            )
            .await;
        after_start.release();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, RemoteUploadError::Disconnected);
        host.wait_staging_empty("staging quota must return to 0 after teardown")
            .await;
    }

    // 4. Session archive removes session_a uploads immediately; permanent delete removes session_b!
    assert!(!host.session_upload_files(&session_a).is_empty());
    crate::ops::session::session_archive_direct(&host.core, &session_a).unwrap();
    assert!(
        host.session_upload_files(&session_a).is_empty(),
        "archiving a session must remove its upload directory immediately"
    );
    assert!(
        !host.session_upload_files(&session_b).is_empty(),
        "archiving session_a must not disturb session_b uploads"
    );
    crate::ops::session::session_archive_direct(&host.core, &session_b).unwrap();
    // Place a committed upload directory under archived session_b and verify session_delete removes it too!
    let leftover_dir = host
        .core
        .uploads
        .terminal_dir()
        .join(&session_b)
        .join("01TESTDELETE");
    std::fs::create_dir_all(&leftover_dir).unwrap();
    std::fs::write(leftover_dir.join("file.txt"), b"bye").unwrap();
    assert!(!host.session_upload_files(&session_b).is_empty());
    crate::ops::session::session_delete(&host.core, &session_b).unwrap();
    assert!(
        host.session_upload_files(&session_b).is_empty(),
        "deleting a session must remove its upload directory immediately"
    );
}

#[tokio::test]
async fn client_shutdown_closes_active_route_cleanly_and_cleans_host_staging_immediately() {
    let host = UploadHost::new().await;
    let session = host.start_chat().await;
    let _term = host.attach_controlled(&session).await;
    let dir = tempfile::tempdir().unwrap();

    // Commit one earlier file first so we prove graceful client shutdown preserves prior
    // committed files while immediately discarding the interrupted pending `.part` file.
    let prior = write_temp_file(&dir, "prior.txt", b"keep-me");
    assert_eq!(
        host.fixture
            .client
            .remote_terminal_paste_files(
                "2".into(),
                session.clone(),
                vec![prior],
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap(),
        1
    );
    let prior_files = host.session_upload_files(&session);
    assert_eq!(prior_files.len(), 1);
    assert_eq!(host.wait_for_input_count(&session, 1).await.len(), 1);

    // Start a multi-chunk upload and hold after chunk 1 so a non-empty `.part` file sits in
    // host staging before `daemon stop` runs `RemoteHandle::shutdown()` -> `Client::shutdown()`.
    let chunk_gate = TestGate::new();
    *host
        .fixture
        .client
        .0
        .hooks
        .upload_between_chunks_gate
        .lock()
        .unwrap() = Some(chunk_gate.clone());
    let pending = write_temp_file(&dir, "interrupted.bin", &vec![0x5au8; 512 * 1024]);
    let client = host.fixture.client.clone();
    let s = session.clone();
    let upload_task = tokio::spawn(async move {
        client
            .remote_terminal_paste_files(
                "2".into(),
                s,
                vec![pending],
                CancellationToken::new(),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), chunk_gate.entered())
        .await
        .expect("multi-chunk upload must hit upload_between_chunks_gate");
    // Wait until the host has actually written non-empty bytes to the staging `.part` file on disk.
    let staging_dir = host.core.uploads.staging_dir();
    let staged_part_path = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(entries) = std::fs::read_dir(&staging_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("part")
                        && std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 0)
                    {
                        return path;
                    }
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("host staging must contain a non-empty .part file before client shutdown");
    assert_eq!(
        host.core.uploads.staging_usage().0,
        1,
        "host staging must hold the pending upload before client shutdown"
    );

    let active_route = host.fixture.client.active_route("2").unwrap();
    let exited_rx = active_route.subscribe_exited();
    assert!(!*exited_rx.borrow());
    let closes_before = host.fixture.relay.closes.lock().unwrap().len();

    // Exercise production `RemoteHandle::shutdown()` with the relay kept live (`client.0.cancel`
    // is a child token of `fixture.cancel`), so only a real `Close(Normal)` frame closes host ch1.
    super::super::super::RemoteHandle {
        client: Some(host.fixture.client.clone()),
        cancel: host.fixture.client.0.cancel.clone(),
        ..Default::default()
    }
    .shutdown()
    .await;
    assert!(
        *exited_rx.borrow(),
        "RemoteHandle::shutdown() must wait for the healthy client route task to finish closing"
    );
    assert!(
        !host.fixture.cancel.is_cancelled(),
        "test relay must remain live across client-only shutdown"
    );
    chunk_gate.release();

    let err = tokio::time::timeout(Duration::from_secs(5), upload_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::Disconnected);
    wait_for_close_count(&host.fixture.relay, closes_before + 1).await;
    assert_eq!(
        *host.fixture.relay.closes.lock().unwrap().last().unwrap(),
        u16::from(CloseCode::Normal),
        "client shutdown must send CloseCode::Normal so the relay closes the host channel immediately"
    );
    host.wait_staging_empty(
        "host staging quota must clear immediately when client shutdown closes the channel cleanly",
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while staged_part_path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("offloaded host cleanup must unlink the staged .part file on disk");
    assert_eq!(
        host.session_upload_files(&session),
        prior_files,
        "prior committed files must remain intact after interrupted upload teardown"
    );
    assert_eq!(
        host.runtime.all_input_for(&session).len(),
        1,
        "interrupted upload must not inject a second paste"
    );
}

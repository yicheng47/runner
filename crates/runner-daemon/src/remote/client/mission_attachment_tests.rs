use super::*;
use crate::companion::attachments::{
    ERR_ATTACHMENT_MISSING, ERR_ATTACHMENT_NOT_FOUND, ERR_ATTACHMENT_TOO_LARGE,
    ERR_THUMBNAIL_IMAGE_ONLY,
};
use crate::companion::core::{Core as CompanionCore, DaemonCore};
use crate::companion::uploads::{ClockNow, UploadClock, UploadStore};
use crate::session::runtime::*;
use crate::{repo, AppCore};
use runner_core::attachments::{
    self, Attachment, AttachmentSource, RemoteUploadError, MAX_UPLOAD_FILE_BYTES,
};
use runner_core::companion::{
    AttachmentFetchRequest, AttachmentFetchVariant, ErrorCode, FeedAttachmentKind, FeedContent,
    FeedPage, PostRequest, UploadChunkRequest, UploadStartRequest,
};
use runner_core::event_log::{mission_dir, EventLog};
use runner_core::model::EventDraft;
use runner_core::remote::{
    RemoteAttachmentDownloadProgress, RemoteAttachmentVariant, RemoteMissionUploadProgress,
    POST_ATTACHMENTS_UNSUPPORTED_ERROR,
};
use serde_json::json;
use std::path::PathBuf;

#[derive(Default)]
struct QuietRuntime;

impl SessionRuntime for QuietRuntime {
    fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
        let (_tx, rx) = std::sync::mpsc::channel();
        Ok((
            RuntimeSession {
                runtime: "fake".into(),
                session_id: spec.session_id,
            },
            OutputStream::new(rx, Default::default()),
        ))
    }
    fn stop(&self, _: &RuntimeSession) -> RuntimeResult<()> {
        Ok(())
    }
    fn send_bytes(&self, _: &RuntimeSession, _: &[u8]) -> RuntimeResult<()> {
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

struct MissionHost {
    fixture: Fixture,
    core: Arc<AppCore>,
    daemon_core: Arc<DaemonCore>,
    _root: tempfile::TempDir,
}

impl MissionHost {
    async fn new() -> Self {
        Self::with_features(crate::companion::FEATURES).await
    }

    async fn with_features(features: &[&'static str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let clock = UploadClock::custom(|| ClockNow {
            mono: Duration::from_secs(0),
            wall: std::time::SystemTime::now(),
        });
        let mut core = crate::test_support::test_core_in(root.path().into());
        core.uploads = Arc::new(UploadStore::with_clock(root.path(), clock));
        core.usage = Arc::new(crate::usage::UsageService::without_fetch());
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            Arc::new(QuietRuntime),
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
        let daemon_core = Arc::new(DaemonCore::new(Arc::downgrade(&core)));
        let fixture = Fixture::with_host(Arc::new(MemoryStore::default()), features).await;
        assert!(fixture.core.backend.set(daemon_core.clone()).is_ok());
        fixture.pair().await;
        // Establish route eagerly so `active_route("2")` is ready before attachment operations.
        fixture.client.overview("2".into()).await.unwrap();
        Self {
            fixture,
            core,
            daemon_core,
            _root: root,
        }
    }

    async fn start_mission(&self) -> (String, PathBuf) {
        let out = crate::ops::mission::mission_start_impl(
            &self.core,
            runner_core::protocol::mission::StartMissionInput {
                crew_id: Some("crew".into()),
                project_id: None,
                title: "Remote feed attachments".into(),
                goal_override: Some("Test remote attachments".into()),
                cwd: Some(self._root.path().to_string_lossy().into_owned()),
                worktree: None,
                started_by_session_id: None,
                no_report: false,
            },
        )
        .await
        .unwrap();
        let dir = mission_dir(
            &self.core.app_data_dir,
            out.mission.crew_id.as_deref(),
            &out.mission.id,
        );
        (out.mission.id, dir)
    }

    async fn feed_page(&self, mission: &str) -> FeedPage {
        let msg = c::ClientMessage::Feed(c::FeedRequest {
            id: 500,
            mission: mission.into(),
            before: None,
            limit: 50,
            include_all: false,
        });
        let value = self
            .fixture
            .client
            .request("2".into(), msg)
            .await
            .unwrap()
            .result;
        serde_json::from_value(value).unwrap()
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
}

fn write_temp_file(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> AttachmentSource {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    AttachmentSource::new(path, false)
}

fn stage_unbound_upload(
    host: &MissionHost,
    channel: u64,
    name: &str,
    media_type: Option<&str>,
    bytes: &[u8],
) -> String {
    let start = host
        .daemon_core
        .upload_start(
            channel,
            UploadStartRequest {
                id: 1,
                name: name.into(),
                size: bytes.len() as u64,
                media_type: media_type.map(str::to_owned),
                terminal_session: None,
            },
        )
        .unwrap();
    for (chunk_idx, chunk) in bytes
        .chunks(runner_core::attachments::UPLOAD_CHUNK_SIZE)
        .enumerate()
    {
        host.daemon_core
            .upload_chunk(
                channel,
                UploadChunkRequest {
                    id: 2 + chunk_idx as u64,
                    upload_id: start.upload_id.clone(),
                    offset: (chunk_idx * runner_core::attachments::UPLOAD_CHUNK_SIZE) as u64,
                    data: c::TerminalBytes(chunk.to_vec()),
                },
            )
            .unwrap();
    }
    start.upload_id
}

#[tokio::test]
async fn host_storage_post_commit_projection_archive_and_delete() {
    let host = MissionHost::new().await;
    let (mission_id, mission_path) = host.start_mission().await;
    let client_dir = tempfile::tempdir().unwrap();

    let png_bytes = attachments::test_png_rgba(800, 400, [30, 140, 210, 255]);
    let log_bytes = b"remote trace line 1\nremote trace line 2\n".to_vec();
    let img_src = write_temp_file(&client_dir, "capture.png", &png_bytes);
    let log_src = write_temp_file(&client_dir, "trace.log", &log_bytes);

    // 1. Attachment-only post (empty text allowed when uploads non-empty).
    host.fixture
        .client
        .remote_mission_post_attachments(
            "2".into(),
            mission_id.clone(),
            vec!["coder".into()],
            String::new(),
            vec![img_src, log_src],
            "op-commit-1".into(),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(host.core.uploads.staging_usage(), (0, 0));

    // Verify stored files under <mission_dir>/attachments/ with 0600 perms and valid Attachment::path resolution.
    let log = EventLog::open(&mission_path).unwrap();
    let (rows, _) = log.read_from_lossy(0).unwrap();
    let msg_event = rows
        .iter()
        .map(|r| &r.event)
        .find(|e| e.kind == runner_core::model::EventKind::Message)
        .expect("committed message event must exist");
    assert_eq!(msg_event.to.as_slice(), ["coder"]);
    let stored: Vec<Attachment> = attachments::items(&msg_event.payload).collect();
    assert_eq!(stored.len(), 2);

    let img_host_path = stored[0]
        .path(&mission_path)
        .expect("image path must resolve");
    let file_host_path = stored[1]
        .path(&mission_path)
        .expect("managed file path must resolve");
    assert_eq!(
        img_host_path.parent().unwrap(),
        mission_path.join("attachments")
    );
    assert_eq!(
        file_host_path.parent().unwrap(),
        mission_path.join("attachments")
    );
    assert_eq!(std::fs::read(&img_host_path).unwrap(), png_bytes);
    assert_eq!(std::fs::read(&file_host_path).unwrap(), log_bytes);
    assert!(matches!(
        &stored[1],
        Attachment::File { bytes: Some(n), .. } if *n == log_bytes.len() as u64
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [&img_host_path, &file_host_path] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0600 for {}", path.display());
        }
    }

    // 2. Verify FeedAttachment projection: structured metadata + legacy attachmentCount + zero host paths.
    let page = host.feed_page(&mission_id).await;
    let projected = page
        .entries
        .iter()
        .find(|entry| entry.id == msg_event.id)
        .expect("feed page must include committed message");
    let projected_json = serde_json::to_string(projected).unwrap();
    let host_root_str = host._root.path().to_string_lossy();
    assert!(
        !projected_json.contains(host_root_str.as_ref()),
        "message feed projection must never leak host filesystem paths: {projected_json}"
    );
    let FeedContent::Message {
        attachment_count,
        attachments: projected_items,
        ..
    } = &projected.content
    else {
        panic!("expected FeedContent::Message");
    };
    assert_eq!(*attachment_count, 2);
    assert_eq!(projected_items.len(), 2);
    assert_eq!(projected_items[0].index, 0);
    assert_eq!(projected_items[0].kind, FeedAttachmentKind::Image);
    assert_eq!(projected_items[0].name, "capture.png");
    assert_eq!(projected_items[0].width, Some(800));
    assert_eq!(projected_items[0].height, Some(400));
    assert_eq!(projected_items[0].media_type.as_deref(), Some("image/png"));
    assert!(!projected_items[0].missing);

    assert_eq!(projected_items[1].index, 1);
    assert_eq!(projected_items[1].kind, FeedAttachmentKind::File);
    assert_eq!(projected_items[1].name, "trace.log");
    assert_eq!(projected_items[1].bytes, Some(log_bytes.len() as u64));
    assert!(!projected_items[1].missing);

    // 3. Archive + restore retains attachments; permanent deletion removes them with mission dir.
    crate::ops::mission::mission_archive_impl(&host.core, mission_id.clone())
        .await
        .unwrap();
    assert!(img_host_path.is_file());
    assert!(file_host_path.is_file());

    crate::ops::mission::mission_unarchive_impl(&host.core, mission_id.clone(), false)
        .await
        .unwrap();
    assert!(img_host_path.is_file());
    assert!(file_host_path.is_file());

    crate::ops::mission::mission_archive_impl(&host.core, mission_id.clone())
        .await
        .unwrap();
    crate::ops::mission::mission_delete(&host.core, &mission_id).unwrap();
    assert!(!img_host_path.exists());
    assert!(!file_host_path.exists());
}

#[tokio::test]
async fn host_post_commit_rejections_and_rollback() {
    let host = MissionHost::new().await;
    let (mission_id, mission_path) = host.start_mission().await;

    // 1. Terminal-bound upload cannot be committed via mission Post.
    let bound = host
        .core
        .uploads
        .start(
            7,
            UploadStartRequest {
                id: 1,
                name: "bound.txt".into(),
                size: 4,
                media_type: None,
                terminal_session: Some("sess-1".into()),
            },
            Some(crate::companion::uploads::TerminalBinding {
                session_id: "sess-1".into(),
                terminal_instance_id: 1,
                controller_revision: 1,
            }),
        )
        .unwrap();
    host.daemon_core
        .upload_chunk(
            7,
            UploadChunkRequest {
                id: 2,
                upload_id: bound.upload_id.clone(),
                offset: 0,
                data: c::TerminalBytes(b"abcd".to_vec()),
            },
        )
        .unwrap();
    let err = host
        .daemon_core
        .post(
            7,
            PostRequest {
                id: 3,
                mission: mission_id.clone(),
                to: vec![],
                text: String::new(),
                uploads: vec![bound.upload_id.clone()],
            },
        )
        .unwrap_err();
    assert_eq!(err.0, ErrorCode::BadRequest);
    assert_eq!(err.1, "Upload is bound to a terminal session.");
    host.daemon_core
        .upload_cancel(
            7,
            c::UploadCancelRequest {
                id: 4,
                upload_id: bound.upload_id,
            },
        )
        .unwrap();

    // 2. Wrong channel ownership rejected.
    let ch7_id = stage_unbound_upload(&host, 7, "a.log", None, b"abc");
    let err = host
        .daemon_core
        .post(
            8,
            PostRequest {
                id: 5,
                mission: mission_id.clone(),
                to: vec![],
                text: String::new(),
                uploads: vec![ch7_id.clone()],
            },
        )
        .unwrap_err();
    assert_eq!(err.1, crate::companion::uploads::ERR_WRONG_CHANNEL);

    // 3. Duplicate IDs rejected.
    let err = host
        .daemon_core
        .post(
            7,
            PostRequest {
                id: 6,
                mission: mission_id.clone(),
                to: vec![],
                text: String::new(),
                uploads: vec![ch7_id.clone(), ch7_id.clone()],
            },
        )
        .unwrap_err();
    assert_eq!(err.0, ErrorCode::BadRequest);
    assert_eq!(err.1, "Upload list contains duplicate ids.");

    // 4. 9 upload IDs rejected.
    let nine = vec![ch7_id.clone(); 9];
    let err = host
        .daemon_core
        .post(
            7,
            PostRequest {
                id: 7,
                mission: mission_id.clone(),
                to: vec![],
                text: String::new(),
                uploads: nine,
            },
        )
        .unwrap_err();
    assert_eq!(err.0, ErrorCode::BadRequest);
    host.daemon_core
        .upload_cancel(
            7,
            c::UploadCancelRequest {
                id: 8,
                upload_id: ch7_id,
            },
        )
        .unwrap();

    // 5. Incomplete upload rejected.
    let incomplete = host
        .daemon_core
        .upload_start(
            7,
            UploadStartRequest {
                id: 9,
                name: "partial.bin".into(),
                size: 100,
                media_type: None,
                terminal_session: None,
            },
        )
        .unwrap();
    let err = host
        .daemon_core
        .post(
            7,
            PostRequest {
                id: 10,
                mission: mission_id.clone(),
                to: vec![],
                text: String::new(),
                uploads: vec![incomplete.upload_id.clone()],
            },
        )
        .unwrap_err();
    assert_eq!(err.1, "Upload is incomplete.");
    host.daemon_core
        .upload_cancel(
            7,
            c::UploadCancelRequest {
                id: 11,
                upload_id: incomplete.upload_id,
            },
        )
        .unwrap();

    // 6. Corrupt PNG claiming .png or image/png is rejected without downgrading to Attachment::File
    //    and without appending a feed event or leaving files behind.
    for (name, mime) in [("broken.png", None), ("blob.bin", Some("image/png"))] {
        let bad_id = stage_unbound_upload(&host, 7, name, mime, b"not-a-png-at-all");
        let err = host
            .daemon_core
            .post(
                7,
                PostRequest {
                    id: 12,
                    mission: mission_id.clone(),
                    to: vec![],
                    text: String::new(),
                    uploads: vec![bad_id],
                },
            )
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::BadRequest);
        assert_eq!(err.1, "Corrupt or unsupported image.");
        assert_eq!(host.core.uploads.staging_usage(), (0, 0));
    }

    // 7. Injected failure after preparing file 0 rolls back created destination files and releases quota.
    let ok_id_1 = stage_unbound_upload(&host, 7, "one.log", None, b"first");
    let ok_id_2 = stage_unbound_upload(&host, 7, "two.log", None, b"second");
    host.core.uploads.with_hooks(|hooks| {
        hooks.mission_after_prepare = Some(Arc::new(|idx, path| {
            assert!(
                path.is_file(),
                "destination file must exist before rollback"
            );
            if idx == 0 {
                return Err(std::io::Error::other("injected prepare failure"));
            }
            Ok(())
        }));
    });
    let err = host
        .daemon_core
        .post(
            7,
            PostRequest {
                id: 13,
                mission: mission_id.clone(),
                to: vec![],
                text: String::new(),
                uploads: vec![ok_id_1, ok_id_2],
            },
        )
        .unwrap_err();
    host.core.uploads.with_hooks(|hooks| {
        hooks.mission_after_prepare = None;
    });
    assert_eq!(err.0, ErrorCode::Failed);
    assert_eq!(host.core.uploads.staging_usage(), (0, 0));

    let attach_dir = mission_path.join("attachments");
    let remaining = std::fs::read_dir(&attach_dir)
        .map(|rd| rd.count())
        .unwrap_or(0);
    assert_eq!(remaining, 0, "rollback must delete every prepared file");

    // 8. Fallback copy failure deletes the partially written destination file, rolls back quota, and appends no event.
    let copy_id = stage_unbound_upload(&host, 7, "fallback.log", None, b"fallback-payload");
    host.core.uploads.with_hooks(|hooks| {
        hooks.force_copy_error = true;
    });
    let copy_err = host
        .daemon_core
        .post(
            7,
            PostRequest {
                id: 14,
                mission: mission_id.clone(),
                to: vec![],
                text: String::new(),
                uploads: vec![copy_id],
            },
        )
        .unwrap_err();
    host.core.uploads.with_hooks(|hooks| {
        hooks.force_copy_error = false;
    });
    assert_eq!(copy_err.0, ErrorCode::Failed);
    assert_eq!(host.core.uploads.staging_usage(), (0, 0));
    let remaining_after_copy = std::fs::read_dir(&attach_dir)
        .map(|rd| rd.count())
        .unwrap_or(0);
    assert_eq!(
        remaining_after_copy, 0,
        "failed fallback copy must delete partial destination file"
    );

    let log = EventLog::open(&mission_path).unwrap();
    let (rows, _) = log.read_from_lossy(0).unwrap();
    assert!(
        rows.iter()
            .all(|r| r.event.kind != runner_core::model::EventKind::Message),
        "rejected and rolled-back posts must never append a message event"
    );
}

#[tokio::test]
async fn host_attachment_fetch_thumbnails_originals_lru_limits_and_no_path_leaks() {
    let host = MissionHost::new().await;
    let (mission_id, mission_path) = host.start_mission().await;
    let host_files = tempfile::tempdir().unwrap();

    // Prepare opaque PNG, transparent PNG, 150 KiB multi-chunk log, local linked file, and >10 MiB local linked file.
    let opaque_png = attachments::test_png_rgba(800, 400, [10, 90, 200, 255]);
    let alpha_png = attachments::test_png_rgba(400, 400, [10, 200, 30, 128]);
    let big_log: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 251) as u8).collect();
    let linked_bytes = b"host-linked-file-content".to_vec();
    let linked_path = host_files.path().join("linked-secret-dir-file.txt");
    std::fs::write(&linked_path, &linked_bytes).unwrap();
    let oversized_path = host_files.path().join("huge-linked.bin");
    std::fs::File::create(&oversized_path)
        .unwrap()
        .set_len(MAX_UPLOAD_FILE_BYTES + 1)
        .unwrap();

    // Post remote-uploaded opaque PNG, alpha PNG, and 150 KiB log via Companion.
    let u1 = stage_unbound_upload(&host, 1, "opaque.png", Some("image/png"), &opaque_png);
    let u2 = stage_unbound_upload(&host, 1, "alpha.png", Some("image/png"), &alpha_png);
    let u3 = stage_unbound_upload(&host, 1, "multi.log", Some("text/plain"), &big_log);
    host.daemon_core
        .post(
            1,
            PostRequest {
                id: 1,
                mission: mission_id.clone(),
                to: vec![],
                text: "uploaded".into(),
                uploads: vec![u1, u2, u3],
            },
        )
        .unwrap();

    // Also append a local host message with linked regular file + oversized linked file.
    let log = EventLog::open(&mission_path).unwrap();
    let mut linked_draft = EventDraft::message(Some("crew"), &mission_id, "coder", None, "linked");
    linked_draft.payload["attachments"] = json!([
        {"kind": "file", "name": "linked.txt", "path": linked_path},
        {"kind": "file", "name": "huge.bin", "path": oversized_path},
    ]);
    let linked_event = log.append(linked_draft).unwrap();

    let (rows, _) = log.read_from_lossy(0).unwrap();
    let uploaded_event_id = rows
        .iter()
        .find(|r| r.event.payload["text"] == "uploaded")
        .unwrap()
        .event
        .id
        .clone();

    // 1. Opaque PNG thumbnail -> JPEG, cached on second fetch; tight LRU evicts when alpha PNG thumbnail loads.
    host.daemon_core
        .thumbnails()
        .set_limits(1, 32 * 1024 * 1024);
    let opaque_t1 = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 10,
            mission: mission_id.clone(),
            event_id: uploaded_event_id.clone(),
            index: 0,
            variant: AttachmentFetchVariant::Thumbnail,
            offset: 0,
            max_bytes: None,
        })
        .unwrap();
    assert_eq!(opaque_t1.media_type.as_deref(), Some("image/jpeg"));
    assert!(opaque_t1.eof);
    assert_eq!(host.daemon_core.thumbnails().stats().0, 1);
    assert_eq!(host.daemon_core.thumbnails().stats().3, 1); // 1 miss

    let opaque_t2 = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 11,
            mission: mission_id.clone(),
            event_id: uploaded_event_id.clone(),
            index: 0,
            variant: AttachmentFetchVariant::Thumbnail,
            offset: 0,
            max_bytes: None,
        })
        .unwrap();
    assert_eq!(opaque_t2.data.0, opaque_t1.data.0);
    assert_eq!(host.daemon_core.thumbnails().stats().2, 1); // 1 hit

    let alpha_t = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 12,
            mission: mission_id.clone(),
            event_id: uploaded_event_id.clone(),
            index: 1,
            variant: AttachmentFetchVariant::Thumbnail,
            offset: 0,
            max_bytes: None,
        })
        .unwrap();
    assert_eq!(alpha_t.media_type.as_deref(), Some("image/png"));
    assert_eq!(
        host.daemon_core.thumbnails().stats().0,
        1,
        "max_entries=1 must evict previous thumbnail"
    );

    // 2. Non-image thumbnail rejected (populates event lookup cache for index 2).
    let scans_before = host.daemon_core.thumbnails().lookup_scans();
    let err = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 13,
            mission: mission_id.clone(),
            event_id: uploaded_event_id.clone(),
            index: 2,
            variant: AttachmentFetchVariant::Thumbnail,
            offset: 0,
            max_bytes: None,
        })
        .unwrap_err();
    assert_eq!(err.0, ErrorCode::BadRequest);
    assert_eq!(err.1, ERR_THUMBNAIL_IMAGE_ONLY);

    // 3. Multi-chunk original for managed 150 KiB file reassembles byte-for-byte with 1 event-log lookup scan.
    assert!(
        Arc::ptr_eq(
            &host.daemon_core.attachment_fetch_slots(),
            &host.daemon_core.attachment_fetch_slots(),
        ),
        "DaemonCore must share a single host-wide attachmentFetch semaphore across channels"
    );
    let scans_after_thumb_reject = host.daemon_core.thumbnails().lookup_scans();
    assert_eq!(
        scans_after_thumb_reject,
        scans_before + 1,
        "first lookup of (mission, event_id, 2) must scan events.ndjson once"
    );
    let mut assembled = Vec::new();
    let mut offset = 0u64;
    let mut chunks = 0usize;
    loop {
        let part = host
            .daemon_core
            .attachment_fetch(AttachmentFetchRequest {
                id: 20 + chunks as u64,
                mission: mission_id.clone(),
                event_id: uploaded_event_id.clone(),
                index: 2,
                variant: AttachmentFetchVariant::Original,
                offset,
                max_bytes: None,
            })
            .unwrap();
        assert_eq!(part.total_bytes, big_log.len() as u64);
        assert_eq!(part.offset, offset);
        assembled.extend_from_slice(&part.data.0);
        offset += part.data.0.len() as u64;
        chunks += 1;
        if part.eof {
            break;
        }
    }
    assert_eq!(chunks, 3);
    assert_eq!(assembled, big_log);
    assert_eq!(
        host.daemon_core.thumbnails().lookup_scans(),
        scans_after_thumb_reject,
        "multi-chunk attachment fetch must reuse the cached event lookup instead of rescanning events.ndjson per chunk"
    );

    // 4. Host-linked local file original works; > 10 MiB host-linked file rejected without leaking path.
    let linked_res = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 30,
            mission: mission_id.clone(),
            event_id: linked_event.id.clone(),
            index: 0,
            variant: AttachmentFetchVariant::Original,
            offset: 0,
            max_bytes: None,
        })
        .unwrap();
    assert_eq!(linked_res.data.0, linked_bytes);
    assert!(linked_res.eof);

    let oversize_err = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 31,
            mission: mission_id.clone(),
            event_id: linked_event.id.clone(),
            index: 1,
            variant: AttachmentFetchVariant::Original,
            offset: 0,
            max_bytes: None,
        })
        .unwrap_err();
    assert_eq!(oversize_err.1, ERR_ATTACHMENT_TOO_LARGE);
    assert!(!oversize_err
        .1
        .contains(&oversized_path.to_string_lossy().into_owned()));

    // 5. Missing host file, bad index, bad event, bad mission, and maxBytes=0 all fail safely with zero host path leaks.
    std::fs::remove_file(&linked_path).unwrap();
    let missing_err = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 32,
            mission: mission_id.clone(),
            event_id: linked_event.id.clone(),
            index: 0,
            variant: AttachmentFetchVariant::Original,
            offset: 0,
            max_bytes: None,
        })
        .unwrap_err();
    assert_eq!(missing_err.0, ErrorCode::NotFound);
    assert_eq!(missing_err.1, ERR_ATTACHMENT_MISSING);
    assert!(!missing_err.1.contains("linked-secret-dir-file"));

    let bad_index = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 33,
            mission: mission_id.clone(),
            event_id: linked_event.id.clone(),
            index: 99,
            variant: AttachmentFetchVariant::Original,
            offset: 0,
            max_bytes: None,
        })
        .unwrap_err();
    assert_eq!(bad_index.1, ERR_ATTACHMENT_NOT_FOUND);

    let zero_max = host
        .daemon_core
        .attachment_fetch(AttachmentFetchRequest {
            id: 34,
            mission: mission_id.clone(),
            event_id: uploaded_event_id,
            index: 0,
            variant: AttachmentFetchVariant::Original,
            offset: 0,
            max_bytes: Some(0),
        })
        .unwrap_err();
    assert_eq!(zero_max.0, ErrorCode::BadRequest);
}

#[tokio::test]
async fn client_generic_remote_request_guards_and_older_host_compatibility() {
    let host = MissionHost::new().await;
    let (mission_id, _) = host.start_mission().await;

    // Generic remote_request rejects AttachmentFetch and upload-bearing Post, while allowing plain-text Post.
    let err_fetch = host
        .fixture
        .client
        .request(
            "2".into(),
            c::ClientMessage::AttachmentFetch(AttachmentFetchRequest {
                id: 1,
                mission: mission_id.clone(),
                event_id: "e1".into(),
                index: 0,
                variant: AttachmentFetchVariant::Thumbnail,
                offset: 0,
                max_bytes: None,
            }),
        )
        .await
        .unwrap_err();
    assert!(err_fetch
        .message
        .contains("dedicated remote attachment path"));

    let err_post = host
        .fixture
        .client
        .request(
            "2".into(),
            c::ClientMessage::Post(PostRequest {
                id: 2,
                mission: mission_id.clone(),
                to: vec![],
                text: "hi".into(),
                uploads: vec!["u1".into()],
            }),
        )
        .await
        .unwrap_err();
    assert!(err_post.message.contains("dedicated remote upload path"));

    host.fixture
        .client
        .request(
            "2".into(),
            c::ClientMessage::Post(PostRequest {
                id: 3,
                mission: mission_id.clone(),
                to: vec![],
                text: "plain text ok".into(),
                uploads: vec![],
            }),
        )
        .await
        .unwrap();

    // Older host without postAttachments: plain-text Post works; upload Post -> HostUpdateRequired; fetch -> unsupported.
    let older_features: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != c::POST_ATTACHMENTS_FEATURE)
        .collect();
    let older = MissionHost::with_features(&older_features).await;
    let (older_mission, _) = older.start_mission().await;
    let dir = tempfile::tempdir().unwrap();
    let src = write_temp_file(&dir, "note.txt", b"hello");

    older
        .fixture
        .client
        .request(
            "2".into(),
            c::ClientMessage::Post(PostRequest {
                id: 4,
                mission: older_mission.clone(),
                to: vec![],
                text: "still works on older host".into(),
                uploads: vec![],
            }),
        )
        .await
        .unwrap();

    let upload_err = older
        .fixture
        .client
        .remote_mission_post_attachments(
            "2".into(),
            older_mission.clone(),
            vec![],
            String::new(),
            vec![src],
            "op-old".into(),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(upload_err, RemoteUploadError::HostUpdateRequired);
    assert_eq!(
        older.fixture.core.upload_start_count.load(Ordering::SeqCst),
        0
    );

    let fetch_err = older
        .fixture
        .client
        .remote_mission_attachment_fetch(
            "2".into(),
            older_mission,
            "e1".into(),
            0,
            RemoteAttachmentVariant::Thumbnail,
            "op-old-fetch".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(fetch_err, POST_ATTACHMENTS_UNSUPPORTED_ERROR);
}

#[tokio::test]
async fn client_upload_progress_cancel_unconfirmed_and_route_upgrade_deferral() {
    let host = MissionHost::new().await;
    let (mission_id, _) = host.start_mission().await;
    let dir = tempfile::tempdir().unwrap();

    // 1. Multi-chunk upload emits progress events (including committing: true) and succeeds.
    let mut events_rx = host.fixture.client.0.events.subscribe();
    let f1 = write_temp_file(&dir, "chunked.bin", &vec![0x42u8; 150 * 1024]);
    let f2 = write_temp_file(&dir, "small.log", b"small-tail");
    host.fixture
        .client
        .remote_mission_post_attachments(
            "2".into(),
            mission_id.clone(),
            vec![],
            "progress test".into(),
            vec![f1.clone(), f2.clone()],
            "op-progress".into(),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let mut progress_events = Vec::new();
    while let Ok(ev) = events_rx.try_recv() {
        if ev.name == "remote/mission-upload-progress" {
            let p: RemoteMissionUploadProgress = serde_json::from_value(ev.payload).unwrap();
            if p.op_id == "op-progress" {
                progress_events.push(p);
            }
        }
    }
    assert!(
        progress_events
            .iter()
            .any(|p| !p.committing && p.sent_bytes > 0),
        "must emit non-committing upload progress events: {progress_events:?}"
    );
    let last = progress_events
        .last()
        .expect("must emit committing progress event");
    assert!(last.committing);
    assert_eq!(last.completed_items, 2);
    assert_eq!(last.total_items, 2);
    assert_eq!(last.sent_bytes, last.total_bytes);

    // 2. Cancel BEFORE Post commit dispatch via remote_mission_post_cancel(op_id):
    //    aborts upload, sends uploadCancel, releases active_uploads, returns Cancelled.
    let chunk_gate = TestGate::new();
    *host
        .fixture
        .client
        .0
        .hooks
        .upload_between_chunks_gate
        .lock()
        .unwrap() = Some(chunk_gate.clone());
    let client = host.fixture.client.clone();
    let mid = mission_id.clone();
    let f_cancel = f1.clone();
    let upload_task = tokio::spawn(async move {
        client
            .remote_mission_post_attachments(
                "2".into(),
                mid,
                vec![],
                "cancel me".into(),
                vec![f_cancel],
                "op-cancel-before".into(),
                CancellationToken::new(),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), chunk_gate.entered())
        .await
        .expect("multi-chunk upload must hit upload_between_chunks_gate");
    assert!(host
        .fixture
        .client
        .remote_mission_post_cancel("op-cancel-before"));
    chunk_gate.release();

    let err = tokio::time::timeout(Duration::from_secs(5), upload_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::Cancelled);
    host.wait_staging_empty("cancelled mission upload must clean host staging via uploadCancel")
        .await;

    // 3. Cancel AFTER Post dispatch -> PostUnconfirmed without retry.
    let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *host.fixture.core.post_gate.lock().unwrap() = Some(ActionGate {
        fork_only: false,
        entered: entered_tx,
        release: release_rx,
    });
    let client = host.fixture.client.clone();
    let mid = mission_id.clone();
    let f_unconf = f2.clone();
    let post_task = tokio::spawn(async move {
        client
            .remote_mission_post_attachments(
                "2".into(),
                mid,
                vec![],
                "post dispatched".into(),
                vec![f_unconf],
                "op-cancel-after".into(),
                CancellationToken::new(),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
        .await
        .expect("Post must reach host before post-dispatch cancel")
        .unwrap();
    assert!(host
        .fixture
        .client
        .remote_mission_post_cancel("op-cancel-after"));
    let err = tokio::time::timeout(Duration::from_secs(5), post_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::PostUnconfirmed);
    let _ = release_tx.send(());

    // 4. Route drop AFTER Post dispatch -> PostUnconfirmed without retry.
    let (entered_tx2, mut entered_rx2) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx2, release_rx2) = std::sync::mpsc::channel();
    *host.fixture.core.post_gate.lock().unwrap() = Some(ActionGate {
        fork_only: false,
        entered: entered_tx2,
        release: release_rx2,
    });
    let client = host.fixture.client.clone();
    let mid = mission_id.clone();
    let f_drop = f2.clone();
    let drop_task = tokio::spawn(async move {
        client
            .remote_mission_post_attachments(
                "2".into(),
                mid,
                vec![],
                "post drop".into(),
                vec![f_drop],
                "op-drop-after".into(),
                CancellationToken::new(),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered_rx2.recv())
        .await
        .expect("Post must reach host before route drop")
        .unwrap();
    host.fixture.drop_route().await;
    let err = tokio::time::timeout(Duration::from_secs(5), drop_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err, RemoteUploadError::PostUnconfirmed);
    let _ = release_tx2.send(());

    // 5. Verify delays_route_upgrade classification: upload-bearing Post delays upgrades, AttachmentFetch does not.
    assert!(route::delays_route_upgrade(&c::ClientMessage::Post(
        PostRequest {
            id: 1,
            mission: "m".into(),
            to: vec![],
            text: String::new(),
            uploads: vec!["u1".into()],
        }
    )));
    assert!(!route::delays_route_upgrade(
        &c::ClientMessage::AttachmentFetch(AttachmentFetchRequest {
            id: 2,
            mission: "m".into(),
            event_id: "e".into(),
            index: 0,
            variant: AttachmentFetchVariant::Thumbnail,
            offset: 0,
            max_bytes: None,
        })
    ));
}

#[tokio::test]
async fn client_fetch_dedup_disk_lru_permissions_part_sweep_unpair_wipe_and_atomic_save() {
    let host = MissionHost::new().await;
    let (mission_id, _) = host.start_mission().await;
    let dir = tempfile::tempdir().unwrap();

    // Post 2 distinct PNGs + 1 multi-chunk 150 KiB binary file to the mission.
    let png_a = attachments::test_png_rgba(640, 320, [200, 40, 40, 255]);
    let png_b = attachments::test_png_rgba(640, 320, [40, 200, 80, 255]);
    let file_bytes: Vec<u8> = (0..(150 * 1024)).map(|i| ((i * 7) % 253) as u8).collect();
    let src_a = write_temp_file(&dir, "a.png", &png_a);
    let src_b = write_temp_file(&dir, "b.png", &png_b);
    let src_file = write_temp_file(&dir, "bundle.bin", &file_bytes);

    host.fixture
        .client
        .remote_mission_post_attachments(
            "2".into(),
            mission_id.clone(),
            vec![],
            "assets".into(),
            vec![src_a, src_b, src_file],
            "op-seed".into(),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let page = host.feed_page(&mission_id).await;
    let event_id = page
        .entries
        .iter()
        .find(|e| matches!(&e.content, FeedContent::Message { text, .. } if text == "assets"))
        .unwrap()
        .id
        .clone();

    // 1. Concurrent thumbnail fetches deduplicate into 1 host attachmentFetch call and return identical 0600 cache file.
    host.fixture
        .core
        .attachment_fetch_calls
        .store(0, Ordering::SeqCst);
    let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *host.fixture.core.attachment_fetch_gate.lock().unwrap() = Some(ActionGate {
        fork_only: false,
        entered: entered_tx,
        release: release_rx,
    });

    let c1 = host.fixture.client.clone();
    let c2 = host.fixture.client.clone();
    let m1 = mission_id.clone();
    let m2 = mission_id.clone();
    let e1 = event_id.clone();
    let e2 = event_id.clone();
    let f1 = tokio::spawn(async move {
        c1.remote_mission_attachment_fetch(
            "2".into(),
            m1,
            e1,
            0,
            RemoteAttachmentVariant::Thumbnail,
            "dedup-1".into(),
            CancellationToken::new(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
        .await
        .expect("first thumbnail fetch must reach host")
        .unwrap();
    let f2 = tokio::spawn(async move {
        c2.remote_mission_attachment_fetch(
            "2".into(),
            m2,
            e2,
            0,
            RemoteAttachmentVariant::Thumbnail,
            "dedup-2".into(),
            CancellationToken::new(),
        )
        .await
    });
    // Wait until second caller attaches to the in-flight entry before releasing the host gate.
    tokio::time::timeout(Duration::from_secs(5), async {
        while !host
            .fixture
            .client
            .0
            .active_attachment_ops
            .lock()
            .unwrap()
            .contains_key("dedup-2")
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    release_tx.send(()).unwrap();

    let (res1, res2) = tokio::join!(f1, f2);
    let file1 = res1.unwrap().unwrap();
    let file2 = res2.unwrap().unwrap();
    assert_eq!(file1.path, file2.path);
    assert_eq!(
        host.fixture
            .core
            .attachment_fetch_calls
            .load(Ordering::SeqCst),
        1,
        "concurrent identical thumbnail fetches must coalesce into one host fetch"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file1.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "cached thumbnail file must have 0600 permissions"
        );
    }

    // 2. Bounded disk LRU eviction: set max_bytes to fit only one thumbnail, fetch index 1, verify index 0 evicted.
    let single_size = file1.bytes;
    host.fixture
        .client
        .attachment_cache()
        .set_max_bytes(single_size + 512);
    let thumb_b = host
        .fixture
        .client
        .remote_mission_attachment_fetch(
            "2".into(),
            mission_id.clone(),
            event_id.clone(),
            1,
            RemoteAttachmentVariant::Thumbnail,
            "lru-b".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(thumb_b.path.is_file());
    assert!(
        host.fixture.client.attachment_cache().total_bytes() <= single_size + 512,
        "disk cache must evict oldest entry to stay within max_bytes"
    );
    assert!(!file1.path.exists(), "oldest thumbnail must be evicted");

    // 3. Startup sweep cleans stale *.part files in remote-attachment-cache while keeping valid entries.
    let stale_part = host
        .fixture
        .client
        .attachment_cache()
        .root()
        .join("stale-leftover.part");
    std::fs::write(&stale_part, b"partial").unwrap();
    let _reopened = super::super::attachments::AttachmentCache::new(&host.fixture.client.0.root);
    assert!(
        !stale_part.exists(),
        "AttachmentCache::new must sweep stale .part files on startup"
    );
    assert!(
        thumb_b.path.is_file(),
        "valid cached files must survive startup sweep"
    );

    // 4. Atomic save of multi-chunk 150 KiB file emits download progress events, writes exact bytes, no .part left.
    let mut events_rx = host.fixture.client.0.events.subscribe();
    let save_dir = tempfile::tempdir().unwrap();
    let dest = save_dir.path().join("saved-bundle.bin");
    let saved_len = host
        .fixture
        .client
        .remote_mission_attachment_save(
            "2".into(),
            mission_id.clone(),
            event_id.clone(),
            2,
            dest.clone(),
            "save-ok".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(saved_len, file_bytes.len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), file_bytes);
    let part_files: Vec<_> = std::fs::read_dir(save_dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(
        part_files.is_empty(),
        "no .part files may remain after atomic save"
    );

    let mut dl_progress = Vec::new();
    while let Ok(ev) = events_rx.try_recv() {
        if ev.name == "remote/attachment-download-progress" {
            let p: RemoteAttachmentDownloadProgress = serde_json::from_value(ev.payload).unwrap();
            if p.op_id == "save-ok" {
                dl_progress.push(p);
            }
        }
    }
    assert!(
        dl_progress.last().is_some_and(
            |p| p.received_bytes == p.total_bytes && p.total_bytes == file_bytes.len() as u64
        ),
        "must emit download progress up to total_bytes: {dl_progress:?}"
    );

    // 5. Mid-download cancel via remote_mission_attachment_cancel removes .part and leaves no dest file.
    let (cancel_in_tx, mut cancel_in_rx) = tokio::sync::mpsc::unbounded_channel();
    let (cancel_rel_tx, cancel_rel_rx) = std::sync::mpsc::channel();
    *host.fixture.core.attachment_fetch_gate.lock().unwrap() = Some(ActionGate {
        fork_only: false,
        entered: cancel_in_tx,
        release: cancel_rel_rx,
    });
    let cancel_dest = save_dir.path().join("cancelled.bin");
    let c_save = host.fixture.client.clone();
    let m_save = mission_id.clone();
    let e_save = event_id.clone();
    let d_save = cancel_dest.clone();
    let cancel_task = tokio::spawn(async move {
        c_save
            .remote_mission_attachment_save(
                "2".into(),
                m_save,
                e_save,
                2,
                d_save,
                "save-cancel".into(),
                CancellationToken::new(),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), cancel_in_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(host
        .fixture
        .client
        .remote_mission_attachment_cancel("save-cancel"));
    let _ = cancel_rel_tx.send(());
    let cancel_err = tokio::time::timeout(Duration::from_secs(5), cancel_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        cancel_err.to_ascii_lowercase().contains("cancelled"),
        "got: {cancel_err}"
    );
    assert!(!cancel_dest.exists());
    assert!(std::fs::read_dir(save_dir.path())
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().ends_with(".part")));

    // 6. Mid-download host error on chunk 2 cleans up .part and leaves no partial dest file.
    *host
        .fixture
        .core
        .attachment_fetch_fail_offset
        .lock()
        .unwrap() = Some(65536);
    let err_dest = save_dir.path().join("failed.bin");
    let save_err = host
        .fixture
        .client
        .remote_mission_attachment_save(
            "2".into(),
            mission_id.clone(),
            event_id.clone(),
            2,
            err_dest.clone(),
            "save-err".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    *host
        .fixture
        .core
        .attachment_fetch_fail_offset
        .lock()
        .unwrap() = None;
    assert!(
        save_err.contains("could not read the attachment"),
        "got: {save_err}"
    );
    assert!(!err_dest.exists());
    assert!(std::fs::read_dir(save_dir.path())
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().ends_with(".part")));

    // 7. Forget wipes the paired computer's attachment cache directory.
    assert!(thumb_b.path.is_file());
    host.fixture.client.forget("2".into()).await.unwrap();
    assert!(
        !thumb_b.path.exists(),
        "forgetting a paired computer must wipe its remote-attachment-cache directory"
    );
}

#[tokio::test]
async fn client_save_cancel_before_commit_never_overwrites_existing_dest_and_keeps_private_perms() {
    let host = MissionHost::new().await;
    let (mission_id, _) = host.start_mission().await;
    let dir = tempfile::tempdir().unwrap();
    let payload = b"new-remote-payload-bytes".to_vec();
    let src = write_temp_file(&dir, "secret.log", &payload);

    host.fixture
        .client
        .remote_mission_post_attachments(
            "2".into(),
            mission_id.clone(),
            vec![],
            "save-perms".into(),
            vec![src],
            "op-save-seed".into(),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let page = host.feed_page(&mission_id).await;
    let event_id = page
        .entries
        .iter()
        .find(|e| matches!(&e.content, FeedContent::Message { text, .. } if text == "save-perms"))
        .unwrap()
        .id
        .clone();

    // 1. Normal save keeps private permissions (no forced world-readable 0o644).
    let save_dir = tempfile::tempdir().unwrap();
    let private_dest = save_dir.path().join("private.log");
    host.fixture
        .client
        .remote_mission_attachment_save(
            "2".into(),
            mission_id.clone(),
            event_id.clone(),
            0,
            private_dest.clone(),
            "save-private".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read(&private_dest).unwrap(), payload);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&private_dest)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode & 0o077,
            0,
            "saved file must not be forcibly widened to group/world readable: {mode:#o}"
        );
    }

    // 2. Cancel after final chunk EOF (before persist commit gate) never overwrites existing destination.
    let existing_dest = save_dir.path().join("existing.log");
    std::fs::write(&existing_dest, b"keep-existing-data").unwrap();
    let commit_gate = TestGate::new();
    *host
        .fixture
        .client
        .0
        .hooks
        .save_before_commit_gate
        .lock()
        .unwrap() = Some(commit_gate.clone());

    let client = host.fixture.client.clone();
    let mid = mission_id.clone();
    let eid = event_id.clone();
    let dest_for_task = existing_dest.clone();
    let save_task = tokio::spawn(async move {
        client
            .remote_mission_attachment_save(
                "2".into(),
                mid,
                eid,
                0,
                dest_for_task,
                "save-race-cancel".into(),
                CancellationToken::new(),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), commit_gate.entered())
        .await
        .expect("save must reach commit gate after final EOF chunk");
    assert!(
        host.fixture
            .client
            .remote_mission_attachment_cancel("save-race-cancel"),
        "cancel before persist commit gate must succeed"
    );
    commit_gate.release();

    let err = tokio::time::timeout(Duration::from_secs(5), save_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        err.to_ascii_lowercase().contains("cancelled"),
        "expected cancelled error, got: {err}"
    );
    assert_eq!(
        std::fs::read(&existing_dest).unwrap(),
        b"keep-existing-data",
        "accepted cancel must never overwrite an existing destination file"
    );
    assert!(std::fs::read_dir(save_dir.path())
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().ends_with(".part")));
}

#[tokio::test]
async fn client_cancelled_in_flight_fetch_is_not_reused_by_next_caller() {
    let host = MissionHost::new().await;
    let (mission_id, _) = host.start_mission().await;
    let dir = tempfile::tempdir().unwrap();
    let png = attachments::test_png_rgba(320, 160, [50, 110, 210, 255]);
    let src = write_temp_file(&dir, "dedup.png", &png);

    host.fixture
        .client
        .remote_mission_post_attachments(
            "2".into(),
            mission_id.clone(),
            vec![],
            "dedup-cancel".into(),
            vec![src],
            "op-dedup-seed".into(),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let page = host.feed_page(&mission_id).await;
    let event_id = page
        .entries
        .iter()
        .find(|e| matches!(&e.content, FeedContent::Message { text, .. } if text == "dedup-cancel"))
        .unwrap()
        .id
        .clone();

    let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *host.fixture.core.attachment_fetch_gate.lock().unwrap() = Some(ActionGate {
        fork_only: false,
        entered: entered_tx,
        release: release_rx,
    });

    let c1 = host.fixture.client.clone();
    let m1 = mission_id.clone();
    let e1 = event_id.clone();
    let f1 = tokio::spawn(async move {
        c1.remote_mission_attachment_fetch(
            "2".into(),
            m1,
            e1,
            0,
            RemoteAttachmentVariant::Thumbnail,
            "cancel-first".into(),
            CancellationToken::new(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
        .await
        .expect("first fetch must reach host gate")
        .unwrap();

    assert!(host
        .fixture
        .client
        .remote_mission_attachment_cancel("cancel-first"));
    let err1 = tokio::time::timeout(Duration::from_secs(5), f1)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        err1.to_ascii_lowercase().contains("cancelled"),
        "got: {err1}"
    );

    // While the cancelled host call is still parked on release_rx, a fresh caller must start
    // a brand-new fetch instead of joining the cancelled entry and must succeed cleanly.
    let f2 = tokio::time::timeout(
        Duration::from_secs(5),
        host.fixture.client.remote_mission_attachment_fetch(
            "2".into(),
            mission_id,
            event_id,
            0,
            RemoteAttachmentVariant::Thumbnail,
            "fresh-second".into(),
            CancellationToken::new(),
        ),
    )
    .await
    .expect("fresh caller must not block on or join cancelled entry")
    .unwrap();
    assert!(f2.path.is_file());
    let _ = release_tx.send(());
}

#[tokio::test]
async fn client_cache_wiped_on_relay_unknown_device_not_transient_drop() {
    let host = MissionHost::new().await;
    let (mission_id, _) = host.start_mission().await;
    let dir = tempfile::tempdir().unwrap();
    let png = attachments::test_png_rgba(320, 160, [90, 180, 70, 255]);
    let src = write_temp_file(&dir, "revoke.png", &png);

    host.fixture
        .client
        .remote_mission_post_attachments(
            "2".into(),
            mission_id.clone(),
            vec![],
            "revoke-cache".into(),
            vec![src],
            "op-revoke-seed".into(),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let page = host.feed_page(&mission_id).await;
    let event_id = page
        .entries
        .iter()
        .find(|e| matches!(&e.content, FeedContent::Message { text, .. } if text == "revoke-cache"))
        .unwrap()
        .id
        .clone();

    let thumb = host
        .fixture
        .client
        .remote_mission_attachment_fetch(
            "2".into(),
            mission_id.clone(),
            event_id.clone(),
            0,
            RemoteAttachmentVariant::Thumbnail,
            "pre-revoke-thumb".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(thumb.path.is_file());

    // 1. Transient route drop + reconnect keeps cached attachment intact.
    host.fixture.drop_route().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !host
            .fixture
            .client
            .0
            .routes
            .lock()
            .unwrap()
            .values()
            .all(|r| r.cancel.is_cancelled())
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    host.fixture.client.overview("2".into()).await.unwrap();
    assert!(
        thumb.path.is_file(),
        "transient disconnect must not wipe remote attachment cache"
    );

    // 2. Host revokes this device -> Relay reconnect returns fatal unknownDevice -> cache is wiped.
    let key = host
        .fixture
        .client
        .keys()
        .await
        .unwrap()
        .0
        .values()
        .next()
        .unwrap()
        .clone();
    let public = remote::HostKey::from_private(&key.private.0)
        .unwrap()
        .public;
    let host_fp = host
        .fixture
        .client
        .keys()
        .await
        .unwrap()
        .0
        .keys()
        .next()
        .unwrap()
        .clone();
    let pre_wipe_epoch = host.fixture.client.attachment_cache().wipe_epoch(&host_fp);

    host.fixture
        .host(HostCommand::RevokeDevice(remote::fingerprint(&public)))
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !host
            .fixture
            .client
            .0
            .routes
            .lock()
            .unwrap()
            .values()
            .all(|r| r.cancel.is_cancelled())
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let err = host.fixture.client.overview("2".into()).await.unwrap_err();
    assert!(
        err.contains("unknownDevice"),
        "expected fatal unknownDevice rejection, got: {err}"
    );
    assert!(
        !thumb.path.exists(),
        "fatal Relay unknownDevice must wipe the computer's attachment cache"
    );

    // 3. Stale-epoch commit (late in-flight fetch finishing after wipe) is rejected without repopulating disk.
    let stale_key = super::super::attachments::CacheKey {
        fingerprint: host_fp.clone(),
        mission: mission_id,
        event_id,
        index: 0,
        variant: RemoteAttachmentVariant::Thumbnail,
    };
    let dest = host
        .fixture
        .client
        .attachment_cache()
        .entry_path(&stale_key);
    let tmp_dir = tempfile::tempdir().unwrap();
    let mut part = tempfile::NamedTempFile::new_in(tmp_dir.path()).unwrap();
    std::io::Write::write_all(&mut part, b"stale-late-fetch").unwrap();
    let commit_err = host
        .fixture
        .client
        .attachment_cache()
        .commit(
            part,
            &dest,
            16,
            Some("image/png".into()),
            &host_fp,
            pre_wipe_epoch,
        )
        .unwrap_err();
    assert!(commit_err.contains("cleared"), "got: {commit_err}");
    assert!(
        !dest.exists(),
        "stale-epoch commit must never repopulate the wiped cache"
    );
}

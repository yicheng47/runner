use super::*;
use crate::types::{CellFlags, Column, GridPoint as Point, Line};

fn link_term(columns: usize, bytes: &[u8]) -> crate::replay::Terminal {
    link_term_sized(columns, 8, bytes)
}

fn terminal_link_at(
    term: &crate::replay::Terminal,
    point: Point,
    cwds: &[&Path],
) -> Option<TerminalLink> {
    super::terminal_link_at(&term.screen(), point, cwds)
}

fn terminal_link_at_with_prober(
    term: &crate::replay::Terminal,
    point: Point,
    cwds: &[&Path],
    is_file: &mut dyn FnMut(&Path) -> bool,
) -> Option<TerminalLink> {
    super::terminal_link_at_with_prober(&term.screen(), point, cwds, is_file)
}

#[test]
fn terminal_links_follow_fragmented_osc_8_in_table_cells() {
    let uri = "https://www.shopneighbour.com/en-us/collections/all-exclusions-cant-discount/products/our-legacy-mens-third-cut-blue-selvage";
    let rows = [
        vec!["Blue Selvedge at Neighbour", " (", "https://"],
        vec!["www.shopneighbour.com/en", "-us/"],
        vec!["collections/all-exclusions-cant-"],
        vec!["discount/products/our-legacy-mens-"],
        vec!["third-cut-blue-selvage", ")"],
    ];
    let mut bytes = String::new();
    let mut linked_points = Vec::new();
    let mut unlinked_points = Vec::new();
    for (line, fragments) in rows.iter().enumerate() {
        if line > 0 {
            bytes.push_str("\r\n");
        }
        bytes.push_str("  ");
        let mut column = 2;
        for fragment in fragments {
            let linked = !matches!(*fragment, " (" | ")");
            if linked {
                bytes.push_str(&format!("\x1b]8;;{uri}\x1b\\\x1b[4;34m"));
            }
            bytes.push_str(fragment);
            for offset in 0..fragment.len() {
                let point = Point::new(Line(line as i32), Column(column + offset));
                if linked {
                    linked_points.push(point);
                } else {
                    unlinked_points.push(point);
                }
            }
            if linked {
                bytes.push_str("\x1b[0m\x1b]8;;\x1b\\");
            }
            column += fragment.len();
        }
        bytes.push_str(&" ".repeat(38 - column));
        bytes.push_str("│ ");
        bytes.push_str(&format!("\x1b]8;;{uri}\x1b\\other cell\x1b]8;;\x1b\\"));
        unlinked_points.push(Point::new(Line(line as i32), Column(38)));
        unlinked_points.push(Point::new(Line(line as i32), Column(40)));
        unlinked_points.push(Point::new(Line(line as i32), Column(0)));
    }
    let term = link_term(72, bytes.as_bytes());
    let expected = terminal_link_at(&term, linked_points[0], &[]).unwrap();
    assert_eq!(expected.target, LinkTarget::Url(uri.into()));
    assert_eq!(expected.start, linked_points[0]);
    assert_eq!(expected.end, *linked_points.last().unwrap());
    for point in linked_points {
        assert!(expected.contains(point), "missing linked cell {point:?}");
        assert_eq!(terminal_link_at(&term, point, &[]), Some(expected.clone()));
    }
    for point in unlinked_points {
        assert!(
            !expected.contains(point),
            "included unlinked cell {point:?}"
        );
    }
    let restored = link_term(72, &crate::snapshot::serialize(&term, &[]));
    assert_eq!(
        terminal_link_at(&restored, Point::new(Line(1), Column(4)), &[]),
        Some(expected)
    );
}

#[test]
fn terminal_links_keep_unrelated_osc_8_rows_separate() {
    for separator in [
        "",
        "────────────────────",
        "\x1b]8;;https://other.example\x1b\\other\x1b]8;;\x1b\\",
    ] {
        let bytes = format!(
                "\x1b]8;;https://example.com\x1b\\first\x1b]8;;\x1b\\\r\n  \x1b]8;;https://example.com\x1b\\continued\x1b]8;;\x1b\\\r\n{separator}\r\n\x1b]8;;https://example.com\x1b\\separate\x1b]8;;\x1b\\"
            );
        let term = link_term(40, bytes.as_bytes());
        let first = terminal_link_at(&term, Point::new(Line(0), Column(1)), &[]).unwrap();
        let separate = terminal_link_at(&term, Point::new(Line(3), Column(1)), &[]).unwrap();
        assert_eq!(first.end, Point::new(Line(1), Column(10)));
        assert_eq!(separate.start, Point::new(Line(3), Column(0)));
        assert!(!first.contains(separate.start));
        assert!(!separate.contains(first.start));
    }
}

#[test]
fn terminal_links_follow_indented_underlined_url_rows() {
    let term = link_term(
        30,
        b"  (\x1b[4;34mhttps://example.com/repo/\x1b[0m\r\n  \x1b[4;34mcommit/abc123\x1b[0m).",
    );
    let first = terminal_link_at(&term, Point::new(Line(0), Column(5)), &[]).unwrap();
    let continuation =
        terminal_link_at(&term, Point::new(Line(1), Column(3)), &[]).expect("URL continuation");
    assert_eq!(first, continuation);
    assert_eq!(
        first.target,
        LinkTarget::Url("https://example.com/repo/commit/abc123".into())
    );
    assert_eq!(first.start, Point::new(Line(0), Column(3)));
    assert_eq!(first.end, Point::new(Line(1), Column(14)));
    assert!(first.contains(Point::new(Line(0), Column(27))));
    assert!(first.contains(Point::new(Line(1), Column(2))));
    assert!(!first.contains(Point::new(Line(0), Column(28))));
    assert!(!first.contains(Point::new(Line(1), Column(1))));
    assert!(!first.contains(Point::new(Line(1), Column(15))));

    let restored = link_term(30, &crate::snapshot::serialize(&term, &[]));
    assert_eq!(
        terminal_link_at(&restored, Point::new(Line(1), Column(3)), &[]),
        Some(first)
    );
}

#[test]
fn terminal_links_follow_osc_8_across_indented_rows() {
    let term = link_term(
            40,
            b"\x1b]8;;https://example.com/target\x1b\\first row\x1b]8;;\x1b\\\r\n  \x1b]8;;https://example.com/target\x1b\\second row\x1b]8;;\x1b\\",
        );
    let first = terminal_link_at(&term, Point::new(Line(0), Column(1)), &[]).unwrap();
    let second = terminal_link_at(&term, Point::new(Line(1), Column(3)), &[]).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.end, Point::new(Line(1), Column(11)));
    assert!(!first.contains(Point::new(Line(1), Column(0))));
    assert!(!first.contains(Point::new(Line(0), Column(9))));
}

#[test]
fn terminal_links_keep_unrelated_hard_lines_separate() {
    for bytes in [
        b"https://example.com/path\r\n  continuation".as_slice(),
        b"\x1b[4;34mhttps://example.com/path\x1b[0m\r\n  continuation",
        b"\x1b[4;34mhttps://example.com/path\r\n  https://other.example/path",
        b"\x1b[4;34mhttps://example.com/path\r\n  \x1b[31mcontinuation",
        b"\x1b[4;34mhttps://example.com/path\r\n\r\n  continuation",
        b"\x1b[4;34mhttps://example.com/path\r\n  www.b.example/two",
        b"\x1b[4;34mhttps://example.com/path\r\n  docs/guide.md",
        b"\x1b[4;34mSee https://example.com/path\r\n  and more text",
    ] {
        let term = link_term(40, bytes);
        let first = terminal_link_at(&term, Point::new(Line(0), Column(4)), &[]).unwrap();
        assert_eq!(
            first.target,
            LinkTarget::Url("https://example.com/path".into())
        );
        assert_eq!(first.end.line, Line(0));
    }
}

#[test]
fn terminal_links_follow_three_rows_and_preserve_soft_wraps() {
    let term = link_term(
            30,
            b"  (\x1b[4;34mhttps://example.com/repo/\x1b[0m\r\n  \x1b[4;34mcommit/abcdef0123456789/\x1b[0m\r\n  \x1b[4;34mabc123\x1b[0m.",
        );
    let first = terminal_link_at(&term, Point::new(Line(0), Column(4)), &[]).unwrap();
    for line in 1..=2 {
        assert_eq!(
            terminal_link_at(&term, Point::new(Line(line), Column(3)), &[]),
            Some(first.clone())
        );
        assert!(!first.contains(Point::new(Line(line), Column(0))));
    }
    assert_eq!(
        first.target,
        LinkTarget::Url("https://example.com/repo/commit/abcdef0123456789/abc123".into())
    );

    let term = link_term(14, b"xxhttps://example.com/path");
    let first = terminal_link_at(&term, Point::new(Line(0), Column(3)), &[]).unwrap();
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(1), Column(3)), &[]),
        Some(first.clone())
    );
    assert_eq!(
        first.target,
        LinkTarget::Url("https://example.com/path".into())
    );
    assert_eq!(first.start, Point::new(Line(0), Column(2)));
    assert_eq!(first.end, Point::new(Line(1), Column(11)));
}

#[test]
fn terminal_links_keep_underlined_file_rows_separate() {
    let cwd = tempfile::tempdir().unwrap();
    std::fs::create_dir(cwd.path().join("src")).unwrap();
    for names in [
        ["a", "b", "c"],
        [
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "ccccccccccccccccccccccccccccc",
        ],
    ] {
        let mut bytes = String::from("\x1b[4;34m");
        for (line, name) in names.iter().enumerate() {
            std::fs::write(cwd.path().join(format!("src/{name}.rs")), "").unwrap();
            if line > 0 {
                bytes.push_str("\r\n");
            }
            bytes.push_str(&format!("src/{name}.rs"));
        }
        let term = link_term(40, bytes.as_bytes());
        for (line, name) in names.into_iter().enumerate() {
            let link = terminal_link_at(
                &term,
                Point::new(Line(line as i32), Column(2)),
                &[cwd.path()],
            )
            .expect("independent file link");
            assert_eq!(
                link.target,
                LinkTarget::File {
                    path: cwd.path().join(format!("src/{name}.rs")),
                    line: None,
                    column: None,
                }
            );
            assert_eq!(link.start.line, link.end.line);
        }
    }
}

#[test]
fn terminal_links_do_not_join_an_underlined_scrollback_block() {
    let mut bytes = String::from("\x1b[4;34m");
    for line in 0..3000 {
        if line > 0 {
            bytes.push_str("\r\n");
        }
        bytes.push_str(&format!("row https://example.com/{line}"));
    }
    let term = link_term(40, bytes.as_bytes());
    let point = Point::new(term.screen().topmost_line(), Column(5));
    let link = terminal_link_at(&term, point, &[]).unwrap();
    assert_eq!(link.target, LinkTarget::Url("https://example.com/0".into()));
    assert_eq!(link.start.line, point.line);
    assert_eq!(link.end.line, point.line);
}

#[test]
fn terminal_links_keep_distinct_explicit_hyperlink_ids_separate() {
    let term = link_term(
            40,
            b"\x1b]8;id=A;https://example.com\x1b\\first\x1b]8;id=B;https://example.com\x1b\\second\x1b]8;;\x1b\\\r\n\x1b]8;id=C;https://example.com\x1b\\third\x1b]8;;\x1b\\",
        );
    for (point, start, end) in [
        (Point::new(Line(0), Column(1)), 0, 4),
        (Point::new(Line(0), Column(6)), 5, 10),
        (Point::new(Line(1), Column(1)), 0, 4),
    ] {
        let link = terminal_link_at(&term, point, &[]).unwrap();
        assert_eq!(link.start, Point::new(point.line, Column(start)));
        assert_eq!(link.end, Point::new(point.line, Column(end)));
    }
}

#[test]
fn reconnect_cancels_an_idle_subscription_replaced_by_resync() {
    use runner_core::protocol::terminal::{TerminalAttachment, TerminalSubscription};
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};
    use std::time::Duration;
    type FrameResult = std::result::Result<TerminalFrame, ClientError>;
    struct Frames {
        rx: mpsc::Receiver<FrameResult>,
        tx: mpsc::Sender<FrameResult>,
        id: u64,
        ready: mpsc::Sender<u64>,
    }
    impl TerminalSubscription for Frames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            self.rx.recv().unwrap()
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            self.ready.send(self.id).unwrap();
            let tx = self.tx.clone();
            Arc::new(move || {
                let _ = tx.send(Err(ClientError::msg("cancelled")));
            })
        }
    }
    struct Mock {
        senders: Mutex<Vec<mpsc::Sender<FrameResult>>>,
        ready: mpsc::Sender<u64>,
    }
    impl Transport for Mock {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let (tx, rx) = mpsc::channel();
            let mut senders = self.senders.lock().unwrap();
            let id = senders.len() as u64;
            senders.push(tx.clone());
            Ok(TerminalAttachment {
                subscriber_id: id,
                snapshot: runner_core::protocol::terminal::TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 0,
                    format: Default::default(),
                    unavailable: false,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(Frames {
                    rx,
                    tx,
                    id,
                    ready: self.ready.clone(),
                }),
            })
        }
    }
    let (ready, installed) = mpsc::channel();
    let host = Arc::new(Mock {
        senders: Mutex::default(),
        ready,
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(host.clone()),
        "idle".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    assert_eq!(installed.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
    host.senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resync))
        .unwrap();
    assert_eq!(installed.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    let next = mirror.clone();
    let (done, result) = mpsc::channel();
    let worker = thread::spawn(move || {
        done.send(next.reattach()).unwrap();
    });
    result
        .recv_timeout(Duration::from_secs(2))
        .expect("reattach must wake an idle Resync subscription")
        .unwrap();
    worker.join().unwrap();
    let frames = mirror.frame_worker.lock().unwrap().take().unwrap();
    {
        let state = frames.state.lock().unwrap();
        state.stopped.store(true, Ordering::Release);
        (state.cancel)();
    }
    frames.thread.join().unwrap();
}

#[test]
fn burst_hold_passes_echo_and_holds_clears_and_volume_until_quiet_or_cap() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut hold = BurstHold::default();
    assert_eq!(hold.feed(b"a", at(0), false), Burst::Pass);
    assert_eq!(hold.deadline(), None);

    assert_eq!(hold.feed(b"\x1b[2J\x1b[3J", at(10), false), Burst::Held);
    assert_eq!(hold.feed(b"history", at(50), false), Burst::Held);
    assert_eq!(hold.deadline(), Some(at(130)));
    assert_eq!(hold.take(), b"\x1b[2J\x1b[3Jhistory");
    assert_eq!(hold.deadline(), None);

    let streaming = vec![b'x'; 16 * 1024];
    assert_eq!(hold.feed(&streaming, at(200), false), Burst::Pass);
    assert_eq!(
        hold.feed(&streaming[..15 * 1024], at(250), false),
        Burst::Pass
    );
    assert_eq!(
        hold.feed(&streaming[..2 * 1024], at(280), false),
        Burst::Held
    );
    assert_eq!(hold.deadline(), Some(at(360)));
    assert_eq!(hold.take().len(), 2 * 1024);
    assert_eq!(hold.feed(&streaming, at(1000), false), Burst::Pass);
    assert_eq!(
        hold.feed(&streaming, at(1150), false),
        Burst::Pass,
        "a new window starts after a quiet gap"
    );

    assert_eq!(hold.feed(b"\x1b[3J", at(2000), false), Burst::Held);
    for ms in (2060..2500).step_by(60) {
        assert_eq!(hold.feed(b"more", at(ms), false), Burst::Held);
    }
    assert_eq!(hold.deadline(), Some(at(2500)));
    let Burst::Release(released) = hold.feed(b"last", at(2500), false) else {
        panic!("a continuous burst is released at the cap");
    };
    assert!(released.starts_with(b"\x1b[3J") && released.ends_with(b"last"));
    assert_eq!(hold.deadline(), None);

    assert!(matches!(
        hold.feed(&vec![b'x'; BURST_MAX_HELD], at(3000), false),
        Burst::Release(bytes) if bytes.len() == BURST_MAX_HELD
    ));
}

fn compositions(marker: &[u8]) -> Vec<Vec<&[u8]>> {
    (0..1u32 << (marker.len() - 1))
        .map(|cuts| {
            let mut parts = Vec::new();
            let mut start = 0;
            for end in 1..=marker.len() {
                if end == marker.len() || cuts & (1 << (end - 1)) != 0 {
                    parts.push(&marker[start..end]);
                    start = end;
                }
            }
            parts
        })
        .collect()
}

#[test]
fn burst_hold_finds_a_clear_split_anywhere_across_chunks() {
    let now = Instant::now();
    for parts in compositions(CLEAR_SCROLLBACK) {
        let mut hold = BurstHold::default();
        assert_eq!(hold.feed(b"before\x1b[H", now, false), Burst::Pass);
        let (last, leading) = parts.split_last().unwrap();
        for part in leading {
            assert_eq!(hold.feed(part, now, false), Burst::Pass, "{parts:?}");
        }
        let mut completing = last.to_vec();
        completing.extend_from_slice(b"short repaint");
        assert_eq!(hold.feed(&completing, now, false), Burst::Held, "{parts:?}");
        assert_eq!(hold.feed(b"more repaint", now, false), Burst::Held);
        hold.take();
        assert_eq!(
            hold.feed(b"echo", now, false),
            Burst::Pass,
            "a marker already seen is not found again"
        );
    }
}

#[test]
fn burst_hold_yields_to_an_explicit_synchronized_update() {
    let now = Instant::now();
    let volume = vec![b'x'; 2 * BURST_BYTES];
    let mut hold = BurstHold::default();
    assert_eq!(hold.feed(&volume, now, true), Burst::Pass);
    assert_eq!(hold.feed(CLEAR_SCROLLBACK, now, true), Burst::Pass);
    assert_eq!(hold.feed(b"echo", now, false), Burst::Pass);

    for parts in compositions(BEGIN_SYNC) {
        let mut hold = BurstHold::default();
        assert_eq!(hold.feed(CLEAR_SCROLLBACK, now, false), Burst::Held);
        let (last, leading) = parts.split_last().unwrap();
        for part in leading {
            assert_eq!(hold.feed(part, now, false), Burst::Held, "{parts:?}");
        }
        let mut expected = CLEAR_SCROLLBACK.to_vec();
        expected.extend_from_slice(BEGIN_SYNC);
        assert_eq!(
            hold.feed(last, now, false),
            Burst::Release(expected),
            "{parts:?}"
        );
        assert_eq!(hold.deadline(), None);
    }

    let mut hold = BurstHold::default();
    let mut opening = BEGIN_SYNC.to_vec();
    opening.extend_from_slice(CLEAR_SCROLLBACK);
    opening.extend_from_slice(&volume);
    assert_eq!(hold.feed(&opening, now, false), Burst::Pass);
}

type ScriptedFrame = std::result::Result<TerminalFrame, ClientError>;

struct ScriptedFrames(mpsc::Receiver<ScriptedFrame>, mpsc::Sender<ScriptedFrame>);

impl runner_core::protocol::terminal::TerminalSubscription for ScriptedFrames {
    fn recv(&mut self) -> ScriptedFrame {
        self.0
            .recv()
            .unwrap_or_else(|_| Err(ClientError::msg("closed")))
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let tx = self.1.clone();
        Arc::new(move || {
            let _ = tx.send(Err(ClientError::msg("cancelled")));
        })
    }
}

struct ScriptedHost(Mutex<Option<ScriptedFrames>>);

impl runner_core::protocol::Transport for ScriptedHost {
    fn call(
        &self,
        _: runner_core::protocol::Request,
    ) -> std::result::Result<runner_core::protocol::Response, ClientError> {
        Ok(runner_core::protocol::Response::terminal_metadata(Ok(
            TerminalMetadata::default(),
        )))
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        unreachable!()
    }
    fn attach_with_graphics(
        &self,
        id: &str,
        claim_graphics: bool,
        _: u64,
    ) -> std::result::Result<TerminalAttachment, ClientError> {
        let mut attachment = self.attach(id)?;
        attachment.snapshot.graphics_owner = claim_graphics;
        Ok(attachment)
    }
    fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
        Ok(TerminalAttachment {
            subscriber_id: 1,
            snapshot: TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: 0,
                format: Default::default(),
                unavailable: false,
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                bytes: Vec::new(),
                title_stack: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
                activity: None,
                controller: Default::default(),
            },
            frames: Box::new(self.0.lock().unwrap().take().expect("one attachment")),
        })
    }
}

fn scripted_mirror(
    remote: bool,
) -> (
    Arc<TerminalMirror>,
    mpsc::Sender<ScriptedFrame>,
    Arc<AtomicUsize>,
) {
    let (tx, rx) = mpsc::channel();
    let host = Arc::new(ScriptedHost(Mutex::new(Some(ScriptedFrames(
        rx,
        tx.clone(),
    )))));
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let client = DaemonClient::new(host);
    let mirror = if remote {
        TerminalMirror::attach_remote(client, "burst".into(), waker)
    } else {
        TerminalMirror::attach(client, "burst".into(), waker)
    }
    .unwrap();
    (mirror, tx, wakes)
}

fn screen_text(mirror: &TerminalMirror) -> String {
    mirror
        .viewport_snapshot()
        .view()
        .visible_cells()
        .map(|cell| cell.c())
        .collect()
}

fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    done()
}

fn send_output(frames: &mpsc::Sender<ScriptedFrame>, seq: u64, bytes: &[u8]) {
    frames
        .send(Ok(TerminalFrame::Output {
            seq,
            bytes: bytes.to_vec().into(),
        }))
        .unwrap();
}

#[test]
fn remote_mirror_paints_echo_at_once_and_a_full_repaint_in_one_wake() {
    let (mirror, frames, wakes) = scripted_mirror(true);
    let _view = mirror.view();
    send_output(&frames, 1, b"typed");
    assert!(wait_for(Duration::from_secs(2), || mirror
        .output_activity()
        .last_seq
        == 1));
    assert!(screen_text(&mirror).contains("typed"));
    assert!(wait_for(Duration::from_secs(2), || wakes
        .load(Ordering::SeqCst)
        == 1));

    let mut repaint = b"\x1b[H\x1b[2J\x1b[3J".to_vec();
    for line in 0..3000 {
        repaint.extend_from_slice(format!("history line {line}\r\n").as_bytes());
    }
    repaint.extend_from_slice(b"repaint done");
    let chunks = repaint.chunks(8 * 1024).collect::<Vec<_>>();
    assert!(chunks.len() > 4);
    for (index, chunk) in chunks.iter().enumerate() {
        send_output(&frames, index as u64 + 2, chunk);
    }
    assert!(wait_for(Duration::from_secs(2), || screen_text(&mirror)
        .contains("repaint done")));
    assert!(!screen_text(&mirror).contains("typed"));
    thread::sleep(BURST_QUIET * 2);
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        2,
        "every held chunk is painted by a single release"
    );
    assert_eq!(mirror.sync_state(), (None, 0, false));
}

fn filler(bytes: usize) -> Vec<u8> {
    let mut filler = Vec::new();
    while filler.len() < bytes {
        filler.extend_from_slice(b"\x1b[1;1H");
        filler.extend_from_slice(&[b'f'; 60]);
    }
    filler
}

#[test]
fn remote_mirror_keeps_explicit_synchronized_updates_with_vte() {
    let (mirror, frames, _) = scripted_mirror(true);
    let parsed = |seq: u64| {
        assert!(wait_for(Duration::from_secs(2), || mirror
            .output_activity()
            .last_seq
            == seq));
        screen_text(&mirror)
    };

    send_output(&frames, 1, b"\x1b[?2026h\x1b[3;1Hprefix-a");
    send_output(&frames, 2, &filler(2 * BURST_BYTES));
    send_output(&frames, 3, b"\x1b[4;1Hafter-a\x1b[?2026l");
    let screen = parsed(3);
    assert!(
        screen.contains("prefix-a") && screen.contains("after-a"),
        "an update that ends after the volume threshold paints at its end marker"
    );

    let mut whole = b"\x1b[?2026h\x1b[3J".to_vec();
    whole.extend_from_slice(&filler(2 * BURST_BYTES));
    whole.extend_from_slice(b"\x1b[5;1Hwhole-b\x1b[?2026l");
    send_output(&frames, 4, &whole);
    assert!(parsed(4).contains("whole-b"));
    assert_eq!(mirror.sync_state().0, None);

    send_output(&frames, 5, b"\x1b[?2026h\x1b[6;1Hpartial-c");
    let mut unfinished = filler(2 * BURST_BYTES);
    unfinished.extend_from_slice(b"\x1b[7;1Htail-c");
    send_output(&frames, 6, &unfinished);
    assert!(wait_for(Duration::from_secs(2), || screen_text(&mirror)
        .contains("partial-c")));
    assert!(
        screen_text(&mirror).contains("tail-c"),
        "vte's own timeout flushes everything that arrived inside the update"
    );
    assert!(wait_for(Duration::from_secs(2), || mirror.sync_state()
        == (None, 0, false)));
}

#[test]
fn remote_mirror_releases_a_continuous_burst_at_the_cap() {
    let (mirror, frames, _) = scripted_mirror(true);
    send_output(&frames, 1, b"\x1b[3Jtick 1");
    let started = Instant::now();
    let mut seq = 1;
    while !screen_text(&mirror).contains("tick") {
        assert!(
            started.elapsed() < BURST_CAP * 3,
            "a burst that never goes quiet is still painted"
        );
        thread::sleep(BURST_QUIET / 2);
        seq += 1;
        send_output(&frames, seq, format!("\r\ntick {seq}").as_bytes());
    }
}

#[test]
fn a_released_burst_advances_the_scroll_mark_and_a_hold_keeps_the_viewport_still() {
    let (mirror, frames, _) = scripted_mirror(true);
    let _view = mirror.view();
    let lines = |range: std::ops::Range<usize>| {
        range
            .map(|line| format!("line {line:05} of the output\r\n"))
            .collect::<String>()
            .into_bytes()
    };
    send_output(&frames, 1, &lines(0..30));
    assert!(wait_for(Duration::from_secs(2), || mirror
        .output_activity()
        .last_seq
        == 1));
    let mark = mirror.scroll_mark();
    let hold = mirror.hold_viewport();
    let burst = lines(30..6030);
    let chunks = burst.chunks(8 * 1024).collect::<Vec<_>>();
    assert!(burst.len() > 2 * BURST_BYTES);
    for (index, chunk) in chunks.iter().enumerate() {
        send_output(&frames, index as u64 + 2, chunk);
    }
    assert!(wait_for(Duration::from_secs(2), || mark
        .moved_since(mirror.scroll_mark())
        == Some(6000)));
    assert_eq!(mirror.scroll_state().display_offset, 6000);
    drop(hold);
}

#[test]
fn local_mirror_parses_a_clear_scrollback_at_once() {
    let (mirror, frames, _) = scripted_mirror(false);
    send_output(&frames, 1, b"\x1b[3Jlocal output");
    assert!(wait_for(Duration::from_secs(2), || mirror
        .output_activity()
        .last_seq
        == 1));
    assert!(screen_text(&mirror).contains("local output"));
    let (mirror, frames, _) = scripted_mirror(false);
    let volume = vec![b'x'; 4 * BURST_BYTES];
    send_output(&frames, 1, &volume);
    assert!(wait_for(Duration::from_secs(2), || mirror
        .output_activity()
        .last_seq
        == 1));
    assert!(screen_text(&mirror).contains('x'));
}

#[test]
fn output_advances_the_scroll_mark_and_a_hold_keeps_the_viewport_still() {
    use runner_core::protocol::terminal::{TerminalAttachment, TerminalSubscription};
    use runner_core::protocol::{EventSubscription, Request, Response, Transport};
    struct Frames {
        tx: mpsc::Sender<TerminalFrame>,
        rx: mpsc::Receiver<TerminalFrame>,
        cancelled: Arc<AtomicBool>,
    }
    impl TerminalSubscription for Frames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            let frame = self.rx.recv().map_err(|_| ClientError::msg("closed"))?;
            if self.cancelled.load(Ordering::Acquire) {
                return Err(ClientError::msg("cancelled"));
            }
            Ok(frame)
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            let tx = self.tx.clone();
            let cancelled = Arc::clone(&self.cancelled);
            Arc::new(move || {
                cancelled.store(true, Ordering::Release);
                let _ = tx.send(TerminalFrame::Resync);
            })
        }
    }
    struct Host(Mutex<Option<Frames>>);
    impl Transport for Host {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let frames = self.0.lock().unwrap().take().unwrap();
            Ok(TerminalAttachment {
                subscriber_id: 0,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 0,
                    format: Default::default(),
                    unavailable: false,
                    cols: 20,
                    rows: 5,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(frames),
            })
        }
    }
    let (frames, rx) = mpsc::channel();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes);
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(Host(Mutex::new(Some(Frames {
            tx: frames.clone(),
            rx,
            cancelled: Arc::new(AtomicBool::new(false)),
        }))))),
        "find".into(),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .unwrap();
    let _view = mirror.view();
    let lines = |count: usize| "\r\nline".repeat(count).into_bytes();
    mirror.test_feed(1, &lines(4));
    let start = mirror.scroll_mark();
    mirror.test_feed(2, &lines(6));
    assert_eq!(start.moved_since(mirror.scroll_mark()), Some(6));
    assert_eq!(mirror.scroll_state().display_offset, 0);

    let hold = mirror.hold_viewport();
    mirror.test_feed(3, &lines(3));
    assert_eq!(mirror.scroll_state().display_offset, 3);
    drop(hold);
    mirror.test_feed(4, &lines(2));
    assert_eq!(mirror.scroll_state().display_offset, 5);
    mirror.scroll_to_bottom();
    mirror.test_feed(5, &lines(2));
    assert_eq!(mirror.scroll_state().display_offset, 0);
    assert_eq!(start.moved_since(mirror.scroll_mark()), Some(13));

    mirror.resize_local(20, 5);
    assert_eq!(start.moved_since(mirror.scroll_mark()), Some(13));

    // Right-margin HT with wrap pending stays on the full bottom row; the next
    // printable character wraps and scrolls a held viewport once.
    let hold = mirror.hold_viewport();
    let mark = mirror.scroll_mark();
    mirror.test_feed(6, b"\x1b[5;1Habcdefghijklmnopqrst");
    assert_eq!(mark.moved_since(mirror.scroll_mark()), Some(0));
    mirror.test_feed(7, b"\t");
    assert_eq!(mark.moved_since(mirror.scroll_mark()), Some(0));
    assert_eq!(mirror.scroll_state().display_offset, 0);
    mirror.test_feed(8, b"z");
    assert_eq!(mark.moved_since(mirror.scroll_mark()), Some(1));
    assert_eq!(mirror.scroll_state().display_offset, 1);
    drop(hold);
    mirror.scroll_to_bottom();

    // Bursts past the whole-page scrollback evict older pages and leave a held
    // viewport clamped at the top of actual retained history. Chunked overflow
    // tracks exact scrolled rows across page recycling; a single write larger
    // than the whole retained grid advances the scroll mark by at least the
    // full grid height so prior matches leave scrollback and held views clamp.
    mirror.configure(20, CursorShape::Block, false);
    let mut seq = 9u64;
    let mut line_num = 0usize;
    {
        let mark = mirror.scroll_mark();
        let hold = mirror.hold_viewport();
        let total_rows = 2_500usize;
        for _ in 0..250 {
            let payload: Vec<u8> = (line_num..line_num + 10)
                .map(|n| format!("\r\nrow-{n:05}"))
                .collect::<String>()
                .into_bytes();
            line_num += 10;
            mirror.test_feed(seq, &payload);
            seq += 1;
        }
        let state = mirror.scroll_state();
        assert!(
            state.history_lines > 0 && state.history_lines < total_rows,
            "expected whole-page eviction for chunked overflow, got history={}",
            state.history_lines
        );
        assert_eq!(state.display_offset, state.history_lines);
        assert_eq!(
            mark.moved_since(mirror.scroll_mark()),
            Some(total_rows as i32)
        );
        drop(hold);
        mirror.scroll_to_bottom();
    }
    for burst in [2_500usize, 3_500] {
        let mark = mirror.scroll_mark();
        let hold = mirror.hold_viewport();
        let payload: Vec<u8> = (line_num..line_num + burst)
            .map(|n| format!("\r\nrow-{n:05}"))
            .collect::<String>()
            .into_bytes();
        line_num += burst;
        mirror.test_feed(seq, &payload);
        seq += 1;
        let state = mirror.scroll_state();
        assert!(
            state.history_lines > 0 && state.history_lines < burst,
            "expected whole-page eviction for burst={burst}, got history={}",
            state.history_lines
        );
        assert_eq!(state.display_offset, state.history_lines, "{burst}");
        assert_eq!(
            mark.moved_since(mirror.scroll_mark()),
            Some(burst as i32),
            "single-write overflow should track exact scrolled rows: burst={burst} state={state:?}"
        );
        drop(hold);
        mirror.scroll_to_bottom();
    }

    // Scrollback 0 retains zero rows and keeps a held viewport at offset 0.
    mirror.configure(0, CursorShape::Block, false);
    mirror.flush();
    assert_eq!(mirror.scroll_state().history_lines, 0);
    let hold = mirror.hold_viewport();
    mirror.test_feed(seq, &lines(10));
    seq += 1;
    assert_eq!(mirror.scroll_state().history_lines, 0);
    assert_eq!(mirror.scroll_state().display_offset, 0);
    drop(hold);

    // A resize from the daemon, with the controller unchanged, still
    // wakes the views so an open find bar recomputes.
    let before = wakes.load(Ordering::SeqCst);
    let before_activity = mirror.output_activity();
    let mark = mirror.scroll_mark();
    frames
        .send(TerminalFrame::Resized {
            seq,
            cols: 24,
            rows: 5,
            cell_width: 0,
            cell_height: 0,
            controller: Default::default(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while wakes.load(Ordering::SeqCst) == before {
        assert!(
            Instant::now() < deadline,
            "a resize frame did not wake the views"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(mirror.size(), (24, 5));
    let after_resize = mirror.output_activity();
    assert_eq!(after_resize.last_seq, seq);
    assert_eq!(
        after_resize.last_output_seq,
        before_activity.last_output_seq
    );
    assert_eq!(after_resize.last_paint_seq, before_activity.last_paint_seq);
    assert_eq!(mark.moved_since(mirror.scroll_mark()), None);
    let resized = mirror.scroll_mark();
    mirror.test_feed(seq + 1, b"\x1b[?1049h");
    assert_eq!(resized.moved_since(mirror.scroll_mark()), None);
    drop(frames);
    mirror.test_stop_frames();
}

#[test]
fn large_synchronized_updates_stay_held_until_end_marker() {
    let mut term = crate::replay::Terminal::new(20, 5);
    let mut first = b"\x1b[?2026h".to_vec();
    first.resize(1024 * 1024, b'x');
    let mut second = vec![b'y'; 1024 * 1024 - 12];
    second.extend_from_slice(b"\x1b[?2026hheld");
    for chunk in [first.as_slice(), second.as_slice(), b"z\x1b[?2026hnew"] {
        term.advance(chunk);
    }
    assert!(term.is_sync_held());
    term.advance(b"\x1b[?2026l");
    assert!(!term.is_sync_held());
    assert!(term.screen().visible_lines().join("").contains("new"));
}

#[test]
fn shell_title_sanitization_preserves_content_and_bounds_the_label() {
    assert_eq!(sanitize_title("  ⠋ shell ⠹  "), "  ⠋ shell ⠹  ");
    assert_eq!(sanitize_title("A\nB\tC\u{2028}D"), "A B C D");
    assert_eq!(sanitize_title(&"界".repeat(600)).chars().count(), 512);
}

fn osc7_payloads(chunks: &[&[u8]]) -> Vec<String> {
    let mut term = crate::vt::Terminal::new(&crate::vt::TerminalConfig::default()).unwrap();
    let mut out = Vec::new();
    for chunk in chunks {
        term.vt_write(chunk);
        for effect in term.take_effects() {
            if let crate::vt::TerminalEffect::PwdChanged(pwd) = effect {
                out.push(String::from_utf8(pwd).unwrap());
            }
        }
    }
    out
}

#[test]
fn osc7_reports_end_at_bel_or_st_across_any_chunk_split() {
    let stream: &[u8] = "\x1b[31mls\x1b[0m\r\n\x1b]7;file://h/a\x07\x1b]0;title\x07\x1b]7;file://h/b%20c\x1b\\\x1b]8;;x\x1b\\$ "
            .as_bytes();
    let expected = vec!["file://h/a".to_string(), "file://h/b%20c".to_string()];
    assert_eq!(osc7_payloads(&[stream]), expected);
    for first in 0..=stream.len() {
        for second in first..=stream.len() {
            assert_eq!(
                osc7_payloads(&[&stream[..first], &stream[first..second], &stream[second..]]),
                expected,
                "split at {first} and {second}"
            );
        }
    }
}

#[test]
fn osc7_reports_abort_on_can_and_sub_and_skip_overlong_payloads() {
    // Under Ghostty's VT500 parser, ESC ends an OSC string (`osc_end`), while
    // CAN (0x18) and SUB (0x1a) abort it without dispatching.
    assert_eq!(
        osc7_payloads(&[b"\x1b]7;file:///a\x18 \x1b]7;file:///b\x1a \x1b]7;file:///c\x07"]),
        vec!["file:///c"]
    );
    let overlong = format!("\x1b]7;file:///{}", "a".repeat(16 * 1024));
    assert!(osc7_payloads(&[format!("{overlong}\x07").as_bytes()]).is_empty());
    assert_eq!(
        osc7_payloads(&[
            overlong.as_bytes(),
            b"aaaa\x07 \x1b]7;file:///ok\x1b",
            b"\\"
        ]),
        vec!["file:///ok"]
    );
    // 0x9C ends a report only as C1 ST, never inside UTF-8 text: 朝 is E6 9C 9D.
    assert_eq!(
        osc7_payloads(&["\x1b]7;file:///tmp/朝\x07".as_bytes()]),
        vec!["file:///tmp/朝"]
    );
}

#[cfg(unix)]
#[test]
fn osc7_reports_name_an_absolute_directory_on_this_machine() {
    let parse = |uri: &str| {
        super::parse_cwd_report(uri.as_bytes(), &|host| {
            matches!(host, "" | "localhost" | "test-host")
        })
    };
    let host = "test-host";
    let label = host.split('.').next().unwrap().to_owned();
    let tmp = Some(std::path::PathBuf::from("/tmp/a b/中文"));
    assert_eq!(parse("file:///tmp/a%20b/%E4%B8%AD%E6%96%87"), tmp);
    assert_eq!(parse("file://localhost/tmp/a b/中文"), tmp);
    assert_eq!(parse("FILE://local%68ost/tmp/a%20b/中文"), tmp);
    assert_eq!(parse(&format!("file://{host}/tmp/a%20b/中文")), tmp);
    assert_eq!(parse(&format!("file://{label}/tmp/a%20b/中文")), tmp);
    assert_eq!(parse("file:///tmp/x?query#fragment"), Some("/tmp/x".into()));
    for ignored in [
        "file://runner-575-elsewhere.invalid/tmp",
        "kitty-shell-cwd://localhost/tmp",
        "http://localhost/tmp",
        "file://localhost",
        "file:",
        "file:///tmp/%FF",
        "",
        "garbage",
    ] {
        assert_eq!(parse(ignored), None, "{ignored:?}");
    }
    assert_eq!(
        super::parse_cwd_report(b"file:///tmp/\xff", &|_| true),
        None
    );
}

#[test]
fn osc7_file_uri_paths_drop_the_slash_before_a_windows_drive() {
    assert_eq!(super::strip_drive_slash("/C:/Users/me"), "C:/Users/me");
    assert_eq!(super::strip_drive_slash("/d:"), "d:");
    assert_eq!(super::strip_drive_slash("/Users/me"), "/Users/me");
    assert_eq!(super::strip_drive_slash("/1:/x"), "/1:/x");
}

#[test]
fn only_kitty_flag_queries_are_masked() {
    let masked = |text: &str| {
        String::from_utf8(super::model::mask_kitty_keyboard_query_reply(
            text.as_bytes().to_vec(),
        ))
        .unwrap()
    };
    assert_eq!(masked("\x1b[?0u"), "\x1b[?0u");
    assert_eq!(masked("\x1b[?1u"), "\x1b[?1u");
    assert_eq!(masked("\x1b[?31u"), "\x1b[?1u");
    assert_eq!(masked("\x1b[?6u"), "\x1b[?0u");
    for other in [
        "\x1b[?u",
        "\x1b[?6c",
        "\x1b[?2031;0$y",
        "\x1b[0n",
        "\x1b[?1;2u",
        "\x1b[?999u",
    ] {
        assert_eq!(masked(other), other, "{other:?}");
    }
}

#[test]
fn scheme_sequences_are_seen_once_across_chunk_splits() {
    let mut term = crate::vt::Terminal::new(&crate::vt::TerminalConfig::default()).unwrap();
    term.set_color_scheme(crate::vt::ColorScheme::Dark);
    term.vt_write(b"\x1b[?2031h\x1b[?996n");
    assert!(term.mode(crate::vt::dec_mode(2031)));
    let replies: Vec<Vec<u8>> = term
        .take_effects()
        .into_iter()
        .filter_map(|e| match e {
            crate::vt::TerminalEffect::WritePty(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(replies, vec![b"\x1b[?997;1n".to_vec()]);
    term.vt_write(b"plain");
    assert!(term.take_effects().is_empty());
    term.vt_write(b"\x1b[?20");
    assert!(term.mode(crate::vt::dec_mode(2031)));
    term.vt_write(b"31l");
    assert!(!term.mode(crate::vt::dec_mode(2031)));
    term.vt_write(b"");
    term.vt_write(b"\x1b[?25h");
    assert!(!term.mode(crate::vt::dec_mode(2031)));
}

#[test]
fn file_uri_targets_resolve_cross_platform_and_windows_paths() {
    let file_target = |path: &str, line: Option<u32>, column: Option<u32>| LinkTarget::File {
        path: PathBuf::from(path),
        line,
        column,
    };
    let local_name = Some("Jasons-Mac-Studio.local");

    assert_eq!(
        super::file_target_from_uri_with_platform("file:///tmp/report.html", false, local_name),
        Some(file_target("/tmp/report.html", None, None))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "FILE:///tmp/report.html:12:5",
            false,
            local_name
        ),
        Some(file_target("/tmp/report.html", Some(12), Some(5)))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "file://localhost/tmp/my%20report.html?view=1#L42",
            false,
            local_name
        ),
        Some(file_target("/tmp/my report.html", Some(42), None))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "file://Jasons-Mac-Studio.local/tmp/report.html",
            false,
            local_name
        ),
        Some(file_target("/tmp/report.html", None, None))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "file://jasons-mac-studio/tmp/report.html#L8",
            false,
            local_name
        ),
        Some(file_target("/tmp/report.html", Some(8), None))
    );

    assert_eq!(
        super::file_target_from_uri_with_platform(
            "file:///C:/Users/Jason/report.html",
            true,
            local_name
        ),
        Some(file_target(r"C:\Users\Jason\report.html", None, None))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "file:///C:/Users/Jason/report.html",
            false,
            local_name
        ),
        Some(file_target("/C:/Users/Jason/report.html", None, None))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "file://LocalHost/C:/Users/Jason%20Wang/report.html:12:5",
            true,
            local_name
        ),
        Some(file_target(
            r"C:\Users\Jason Wang\report.html",
            Some(12),
            Some(5)
        ))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "file://JASONS-MAC-STUDIO/C:/Users/Jason/report.html",
            true,
            local_name
        ),
        Some(file_target(r"C:\Users\Jason\report.html", None, None))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform(
            "FILE:///c%3A/Users/me/../you/report.html?foo=bar:1#L9",
            true,
            local_name
        ),
        Some(file_target(r"c:\Users\you\report.html", Some(9), None))
    );
    assert_eq!(
        super::file_target_from_uri_with_platform("file:///tmp/x.rs:7", true, local_name),
        Some(file_target("/tmp/x.rs", Some(7), None))
    );

    for invalid in [
        "file://other-host.invalid/tmp/report.html",
        "file://other-host.invalid/C:/report.html",
        "file:////other-host.invalid/share/report.html",
        r"file:///\\other-host.invalid\share\report.html",
        "file:///",
        "file://localhost",
        "file:///tmp/%FF",
        "file:///tmp/bad%00path",
        "https://example.com/report.html",
    ] {
        assert_eq!(
            super::file_target_from_uri_with_platform(invalid, false, local_name),
            None,
            "unix {invalid:?}"
        );
        assert_eq!(
            super::file_target_from_uri_with_platform(invalid, true, local_name),
            None,
            "windows {invalid:?}"
        );
    }
    for windows_invalid in ["file:///C:/", "file:///C:", "file:///C:relative.html"] {
        assert_eq!(
            super::file_target_from_uri_with_platform(windows_invalid, true, local_name),
            None,
            "{windows_invalid:?}"
        );
    }
}

#[test]
fn plain_text_and_osc8_file_uris_resolve_to_file_links() {
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(cwd.path().join("report.html"), "").unwrap();
    let host = runner_core::local_host::local_hostname().expect("local hostname");
    let short_host = host.split('.').next().unwrap_or(&host).to_ascii_lowercase();

    let output = format!(
        "see file:///tmp/report.html:12:5 and FILE://localhost/tmp/my%20file.html#L7.\r\n\
         remote file://other-host.invalid/tmp/secret.txt https://example.com/ok\r\n\
         \x1b]8;;file:///tmp/osc.html?v=1#L9\x1b\\open\x1b]8;;\x1b\\ \
         \x1b]8;;file://other-host.invalid/report.html\x1b\\report.html\x1b]8;;\x1b\\ \
         \x1b]8;;file://other-host.invalid/report.html\x1b\\https://example.com/label\x1b]8;;\x1b\\\r\n\
         \x1b]8;;file://{host}/tmp/local-full.html\x1b\\full\x1b]8;;\x1b\\ \
         \x1b]8;;file://{short_host}/tmp/local-short.html\x1b\\short\x1b]8;;\x1b\\"
    );
    let term = link_term(120, output.as_bytes());
    let cwds = [cwd.path()];

    let first = terminal_link_at(&term, Point::new(Line(0), Column(10)), &cwds).unwrap();
    assert_eq!(
        first.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/report.html"),
            line: Some(12),
            column: Some(5),
        }
    );
    assert_eq!(first.start, Point::new(Line(0), Column(4)));
    assert_eq!(first.end, Point::new(Line(0), Column(31)));

    let second = terminal_link_at(&term, Point::new(Line(0), Column(45)), &cwds).unwrap();
    assert_eq!(
        second.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/my file.html"),
            line: Some(7),
            column: None,
        }
    );
    assert_eq!(second.end, Point::new(Line(0), Column(74)));
    assert!(
        terminal_link_at(&term, Point::new(Line(0), Column(75)), &cwds).is_none(),
        "trailing period is excluded"
    );

    assert!(
        terminal_link_at(&term, Point::new(Line(1), Column(12)), &cwds).is_none(),
        "remote file:// URI in plain text must not link or fall back to Url"
    );
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(1), Column(52)), &cwds)
            .unwrap()
            .target,
        LinkTarget::Url("https://example.com/ok".into())
    );

    let osc = terminal_link_at(&term, Point::new(Line(2), Column(1)), &cwds).unwrap();
    assert_eq!(
        osc.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/osc.html"),
            line: Some(9),
            column: None,
        }
    );
    assert!(
        terminal_link_at(&term, Point::new(Line(2), Column(8)), &cwds).is_none(),
        "rejected OSC 8 file:// URI must not fall back to file_link_regex on label"
    );
    assert!(
        terminal_link_at(&term, Point::new(Line(2), Column(25)), &cwds).is_none(),
        "rejected OSC 8 file:// URI must not fall back to url_regex on label"
    );

    let local_full = terminal_link_at(&term, Point::new(Line(3), Column(1)), &cwds).unwrap();
    assert_eq!(
        local_full.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/local-full.html"),
            line: None,
            column: None,
        }
    );
    let local_short = terminal_link_at(&term, Point::new(Line(3), Column(6)), &cwds).unwrap();
    assert_eq!(
        local_short.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/local-short.html"),
            line: None,
            column: None,
        }
    );

    let underlined = link_term(
        40,
        b"\x1b[4;34mhttps://example.com/path\x1b[0m\r\n  file:///tmp/next.html",
    );
    let top = terminal_link_at(&underlined, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        top.target,
        LinkTarget::Url("https://example.com/path".into())
    );
    assert_eq!(top.end.line, Line(0));
}

#[test]
fn file_link_regex_matches_windows_drive_and_unc_paths_with_suffixes() {
    let parse_match = |text: &str, needle: &str| {
        let offset = text.find(needle)?;
        let candidate = super::scan_plain_file_candidates(text)
            .into_iter()
            .find(|c| c.full_range.start <= offset && c.full_range.end > offset)?;
        Some((candidate.path, candidate.line, candidate.column))
    };

    for (input, needle, expected) in [
        (
            r"C:\Users\me\report.html",
            "report.html",
            (r"C:\Users\me\report.html", None, None),
        ),
        (
            "C:/Users/me/report.html",
            "report.html",
            ("C:/Users/me/report.html", None, None),
        ),
        (
            r"C:\Users\me\report.html:12",
            "report.html",
            (r"C:\Users\me\report.html", Some(12), None),
        ),
        (
            r"C:\Users\me\report.html:12:5",
            "report.html",
            (r"C:\Users\me\report.html", Some(12), Some(5)),
        ),
        (
            "C:/Users/me/report.html(3, 4)",
            "report.html",
            ("C:/Users/me/report.html", Some(3), Some(4)),
        ),
        (
            r"C:\Users\me\report.html#L9",
            "report.html",
            (r"C:\Users\me\report.html", Some(9), None),
        ),
        (
            r"See (C:\Users\me\report.html:2).",
            "C:",
            (r"C:\Users\me\report.html", Some(2), None),
        ),
        (
            r"Error in C:\Users\me\report.html: error",
            "C:",
            (r"C:\Users\me\report.html", None, None),
        ),
        (
            r"\\server\shared\report.html:7",
            "report.html",
            (r"\\server\shared\report.html", Some(7), None),
        ),
        (
            r"src\lib.rs:12:5",
            "lib.rs",
            (r"src\lib.rs", Some(12), Some(5)),
        ),
        (r".\README.md", "README", (r".\README.md", None, None)),
        (
            r"..\..\docs\guide.md",
            "guide.md",
            (r"..\..\docs\guide.md", None, None),
        ),
        (r"~\notes.txt", "notes.txt", (r"~\notes.txt", None, None)),
    ] {
        assert_eq!(
            parse_match(input, needle),
            Some((expected.0.to_owned(), expected.1, expected.2)),
            "{input:?}"
        );
    }
    assert!(parse_match(r"C:\", r"\").is_none());
}

#[test]
fn windows_candidate_paths_and_normalization_handle_drives_unc_and_relative_cwds() {
    let win_cwd = Path::new(r"C:\repo\sub");
    assert_eq!(
        super::candidate_paths(r"C:\Users\me\..\you\report.html", &[], None, true),
        vec![PathBuf::from(r"C:\Users\you\report.html")]
    );
    assert_eq!(
        super::candidate_paths("C:/Users/me/./report.html", &[win_cwd], None, true),
        vec![PathBuf::from(r"C:\Users\me\report.html")]
    );
    assert_eq!(
        super::candidate_paths(r"\\server\share\dir\..\report.html", &[], None, true),
        vec![PathBuf::from(r"\\server\share\report.html")]
    );
    assert_eq!(
        super::candidate_paths(r"\\server\share\..\..\report.html", &[], None, true),
        vec![PathBuf::from(r"\\server\share\report.html")]
    );
    assert_eq!(
        super::candidate_paths(r"..\other\lib.rs", &[win_cwd], None, true),
        vec![PathBuf::from(r"C:\repo\other\lib.rs")]
    );
    assert_eq!(
        super::candidate_paths(
            r"~\notes.txt",
            &[],
            Some(Path::new(r"C:\Users\jason")),
            true
        ),
        vec![PathBuf::from(r"C:\Users\jason\notes.txt")]
    );

    assert_eq!(
        super::candidate_paths("src/lib.rs", &[Path::new("/repo")], None, false),
        vec![PathBuf::from("/repo/src/lib.rs")]
    );
    assert_eq!(
        super::candidate_paths("/C:/Users/me/report.html", &[], None, false),
        vec![PathBuf::from("/C:/Users/me/report.html")]
    );
    assert_eq!(
        super::candidate_paths("/C:/Users/me/../you/./report.html", &[], None, false),
        vec![PathBuf::from("/C:/Users/you/report.html")]
    );
}

#[cfg(unix)]
#[test]
fn posix_candidate_paths_preserve_non_utf8_bytes() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let home = PathBuf::from(OsString::from_vec(b"/tmp/home-\xFF".to_vec()));
    let expected = PathBuf::from(OsString::from_vec(b"/tmp/home-\xFF/report.html".to_vec()));
    assert_eq!(
        super::candidate_paths("~/sub/../report.html", &[], Some(&home), false),
        vec![expected]
    );
}

#[cfg(windows)]
#[test]
fn windows_drive_paths_and_file_uris_resolve_in_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    let report = cwd.join("report.html");
    let lib = cwd.join("src").join("lib.rs");
    std::fs::write(&report, "<html></html>").unwrap();
    std::fs::write(&lib, "fn main() {}\n").unwrap();

    let backslash_path = report.to_string_lossy().into_owned();
    let slash_path = backslash_path.replace('\\', "/");
    let uri_path = format!("file:///{slash_path}");
    let localhost_uri = format!("file://localhost/{slash_path}");

    let output = format!(
        "{backslash_path}:12:5 {slash_path}(3,4)\r\n\
         {uri_path}:7 {localhost_uri}#L9\r\n\
         src\\lib.rs:4:2\r\n\
         \x1b]8;;{uri_path}#L15\x1b\\open\x1b]8;;\x1b\\"
    );
    let term = link_term(240, output.as_bytes());

    let line0_bs = terminal_link_at(&term, Point::new(Line(0), Column(3)), &[]).unwrap();
    assert_eq!(
        line0_bs.target,
        LinkTarget::File {
            path: report.clone(),
            line: Some(12),
            column: Some(5),
        }
    );

    let line0_sl = terminal_link_at(
        &term,
        Point::new(Line(0), Column(backslash_path.len() + 8)),
        &[],
    )
    .unwrap();
    assert_eq!(
        line0_sl.target,
        LinkTarget::File {
            path: report.clone(),
            line: Some(3),
            column: Some(4),
        }
    );

    let line1_uri = terminal_link_at(&term, Point::new(Line(1), Column(2)), &[]).unwrap();
    assert_eq!(
        line1_uri.target,
        LinkTarget::File {
            path: report.clone(),
            line: Some(7),
            column: None,
        }
    );

    let line1_local =
        terminal_link_at(&term, Point::new(Line(1), Column(uri_path.len() + 6)), &[]).unwrap();
    assert_eq!(
        line1_local.target,
        LinkTarget::File {
            path: report.clone(),
            line: Some(9),
            column: None,
        }
    );

    let line2_rel =
        terminal_link_at(&term, Point::new(Line(2), Column(2)), &[cwd.as_path()]).unwrap();
    assert_eq!(
        line2_rel.target,
        LinkTarget::File {
            path: lib,
            line: Some(4),
            column: Some(2),
        }
    );

    let line3_osc = terminal_link_at(&term, Point::new(Line(3), Column(1)), &[]).unwrap();
    assert_eq!(
        line3_osc.target,
        LinkTarget::File {
            path: report,
            line: Some(15),
            column: None,
        }
    );
}

fn snapshot_mirror(seq: u64, chunks: &[&[u8]]) -> Arc<TerminalMirror> {
    snapshot_mirror_with_waker(seq, chunks, Arc::new(|| {}))
}

fn snapshot_mirror_with_waker(
    seq: u64,
    chunks: &[&[u8]],
    waker: Arc<dyn Fn() + Send + Sync>,
) -> Arc<TerminalMirror> {
    use runner_core::protocol::terminal::{
        TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct ClosedFrames;
    impl TerminalSubscription for ClosedFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
    }

    struct SnapshotHost {
        snapshot: Mutex<Option<TerminalSnapshot>>,
    }
    impl Transport for SnapshotHost {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.snapshot.lock().unwrap().take().unwrap(),
                frames: Box::new(ClosedFrames),
            })
        }
    }

    let mut term = crate::replay::Terminal::with_kitty_keyboard(80, 24);
    for chunk in chunks {
        term.advance(chunk);
    }
    let unfinished = term.unfinished().to_vec();
    let snapshot = TerminalSnapshot {
        graphics_owner: false,
        remote_graphics: false,
        seq,
        format: SnapshotFormat::Vt,
        unavailable: false,
        cols: 80,
        rows: 24,
        cell_width: 0,
        cell_height: 0,
        bytes: crate::snapshot::serialize(&term, &unfinished),
        title_stack: Vec::new(),
        stream: None,
        unfinished_len: unfinished.len(),
        preceding_char: term.preceding_char(),
        activity: None,
        controller: Default::default(),
    };
    let host = Arc::new(SnapshotHost {
        snapshot: Mutex::new(Some(snapshot)),
    });
    TerminalMirror::attach(DaemonClient::new(host), "snapshot".into(), waker).unwrap()
}

#[test]
fn restore_ignores_serializer_alt_screen_scaffolding_on_empty_and_plain_snapshots() {
    let empty = snapshot_mirror(0, &[]);
    let activity = empty.output_activity();
    assert_eq!(activity.last_seq, 0);
    assert_eq!(activity.tui_ready_seq, 0);
    assert_eq!(activity.first_paint_seq, 0);
    assert!(activity.last_output_at.is_none());

    let plain_blank = snapshot_mirror(1, &[b"\r\n\x1b]7;file://localhost/tmp\x1b\\   "]);
    let activity = plain_blank.output_activity();
    assert_eq!(activity.last_seq, 1);
    assert_eq!(activity.tui_ready_seq, 0);
    assert_eq!(activity.first_paint_seq, 0);
    assert!(activity.last_output_at.is_some());

    let plain_prompt = snapshot_mirror(2, &[b"host% "]);
    let activity = plain_prompt.output_activity();
    assert_eq!(activity.last_seq, 2);
    assert_eq!(activity.tui_ready_seq, 0);
    assert_eq!(activity.first_paint_seq, 2);
    assert!(activity.last_output_at.is_some());
}

#[test]
fn restore_preserves_tui_ready_modes_and_open_sync_updates_from_snapshot() {
    for chunks in [
        &[b"\x1b[?1049h\x1b[2J\x1b[H".as_slice()][..],
        &[b"\x1b[?2004h\x1b[?1004h".as_slice()][..],
        &[b"\x1b[?25l".as_slice()][..],
        &[b"\x1b[>5u".as_slice()][..],
        &[b"\x1b[?2026h\x1b[2J\x1b[H".as_slice()][..],
    ] {
        let mirror = snapshot_mirror(3, chunks);
        let activity = mirror.output_activity();
        assert_eq!(activity.last_seq, 3);
        assert_eq!(activity.tui_ready_seq, 3);
        assert_eq!(activity.first_paint_seq, 0);
        assert!(activity.last_output_at.is_some());
    }
}

#[test]
fn claude_code_startup_marks_tui_ready_before_first_paint_across_snapshot_splits() {
    let pre_paint: &[&[u8]] = &[
        b"\x1b7\x1b[r\x1b8\x1b[?25h",
        b"\x1b[?25l",
        b"\x1b[?2004h\x1b[?2031h\x1b[?1004h",
        b"\x1b]11;?\x07\x1b[c",
        b"\x1b[>0q",
        b"\x1b[?u\x1b[c",
        b"\x1b[<u\x1b[>5u\x1b[>4;2m",
        b"\x1b[>4m\x1b[<u\x1b[?1004l\x1b[?2031l\x1b[?2004l",
        b"\x1b]0;\xe2\x9c\xb3 Claude Code\x07\x1b[?2004h\x1b[?1049h\x1b[2J\x1b[H",
    ];
    let first_frame = b"\x1b[1;1HClaude Code v2.1";

    for split in 0..=pre_paint.len() {
        let mirror = snapshot_mirror(split as u64, &pre_paint[..split]);
        if split >= 2 {
            let restored = mirror.output_activity();
            assert!(
                restored.tui_ready_seq > 0,
                "expected snapshot split {split} to restore tui_ready_seq"
            );
            assert_eq!(restored.first_paint_seq, 0, "split {split}");
            assert!(restored.last_output_at.is_some(), "split {split}");
        }
        for (index, chunk) in pre_paint[split..].iter().enumerate() {
            let seq = (split + index + 1) as u64;
            mirror.test_feed(seq, chunk);
            let activity = mirror.output_activity();
            if seq >= 2 {
                assert!(
                    activity.tui_ready_seq > 0,
                    "expected live seq {seq} after split {split} to have tui_ready_seq"
                );
            }
            assert_eq!(activity.first_paint_seq, 0, "split {split} seq {seq}");
        }
        let paint_seq = (pre_paint.len() + 1) as u64;
        mirror.test_feed(paint_seq, first_frame);
        let painted = mirror.output_activity();
        assert_eq!(painted.first_paint_seq, paint_seq, "split {split}");
        assert!(painted.tui_ready_seq > 0, "split {split}");
    }
}

#[test]
fn split_mode_sequence_across_live_chunks_marks_tui_ready() {
    let mirror = snapshot_mirror(0, &[]);
    mirror.test_feed(1, b"\x1b[?10");
    assert_eq!(mirror.output_activity().tui_ready_seq, 0);
    assert_eq!(mirror.output_activity().first_paint_seq, 0);

    mirror.test_feed(2, b"49h");
    assert_eq!(mirror.output_activity().tui_ready_seq, 2);
    assert_eq!(mirror.output_activity().first_paint_seq, 0);
}

#[test]
fn restore_empty_nonzero_snapshot_and_resume_repaint_track_output_and_last_paint_seq() {
    // Resize-only pre-resume snapshot (non-zero seq, serializer scaffold only).
    let resized_empty = snapshot_mirror(2, &[]);
    let empty_activity = resized_empty.output_activity();
    assert_eq!(empty_activity.last_seq, 2);
    assert_eq!(empty_activity.last_output_seq, 0);
    assert_eq!(empty_activity.tui_ready_seq, 0);
    assert_eq!(empty_activity.first_paint_seq, 0);
    assert_eq!(empty_activity.last_paint_seq, 0);
    assert!(empty_activity.last_output_at.is_none());

    // Resumed mirror inheriting pre-stop painted content at baseline seq 50.
    let mirror = snapshot_mirror(50, &[b"\x1b[?2004hClaude Code v2.0"]);
    let initial = mirror.output_activity();
    assert_eq!(initial.last_seq, 50);
    assert_eq!(initial.last_output_seq, 50);
    assert_eq!(initial.tui_ready_seq, 50);
    assert_eq!(initial.first_paint_seq, 50);
    assert_eq!(initial.last_paint_seq, 50);

    // Cursor hide / alt-screen clear after resume must not advance last_paint_seq onto old text.
    mirror.test_feed(51, b"\x1b[?25l");
    let hid_cursor = mirror.output_activity();
    assert_eq!(hid_cursor.last_output_seq, 51);
    assert_eq!(hid_cursor.last_paint_seq, 50);

    mirror.test_feed(52, b"\x1b[?1049h\x1b[2J\x1b[H");
    let cleared = mirror.output_activity();
    assert_eq!(cleared.last_output_seq, 52);
    assert_eq!(cleared.tui_ready_seq, 52);
    assert_eq!(cleared.last_paint_seq, 50);

    // Draw + clear in the same chunk leaves the screen blank and must not report painted.
    mirror.test_feed(53, b"flash\x1b[2J\x1b[H");
    assert_eq!(mirror.output_activity().last_paint_seq, 50);

    // First post-resume visible frame advances last_paint_seq past baseline.
    mirror.test_feed(54, b"\x1b[1;1HWelcome back");
    let repainted = mirror.output_activity();
    assert_eq!(repainted.last_output_seq, 54);
    assert_eq!(repainted.first_paint_seq, 50);
    assert_eq!(repainted.last_paint_seq, 54);
}

#[test]
fn sync_timeout_flush_updates_last_paint_seq_without_trailing_chunk() {
    let (mirror, frames, _) = scripted_mirror(false);
    send_output(&frames, 1, b"\x1b[?2026h\x1b[1;1HWelcome back");
    assert!(wait_for(Duration::from_secs(2), || {
        mirror.output_activity().last_output_seq == 1
    }));
    let before_timeout = mirror.output_activity();
    assert!(before_timeout.tui_ready_seq == 1);
    assert_eq!(before_timeout.first_paint_seq, 0);
    assert_eq!(before_timeout.last_paint_seq, 0);
    assert!(mirror.sync_state().0.is_some());

    assert!(wait_for(Duration::from_secs(2), || {
        mirror.sync_state().0.is_none() && mirror.output_activity().last_paint_seq == 1
    }));
    let after_timeout = mirror.output_activity();
    assert_eq!(after_timeout.first_paint_seq, 1);
    assert_eq!(after_timeout.last_paint_seq, 1);
    assert!(screen_text(&mirror).contains("Welcome back"));

    // Simulate an already-painted resumed baseline, then a sync-wrapped mode-only chunk
    // that times out without painting anything new.
    send_output(&frames, 50, b"\x1b[?2004hClaude Code v2.0");
    assert!(wait_for(Duration::from_secs(2), || {
        mirror.output_activity().last_paint_seq == 50
    }));
    send_output(&frames, 51, b"\x1b[?2026h\x1b[?25l");
    assert!(wait_for(Duration::from_secs(2), || {
        mirror.output_activity().last_output_seq == 51 && mirror.sync_state().0.is_none()
    }));
    let mode_only = mirror.output_activity();
    assert_eq!(mode_only.tui_ready_seq, 51);
    assert_eq!(mode_only.last_paint_seq, 50);

    // Sync-wrapped visible paint without an end marker advances last_paint_seq on timeout
    // even when no later chunk arrives.
    send_output(&frames, 52, b"\x1b[?2026h\x1b[2;1HUpdated frame");
    assert!(wait_for(Duration::from_secs(2), || {
        mirror.sync_state().0.is_none() && mirror.output_activity().last_paint_seq == 52
    }));
    assert_eq!(mirror.output_activity().first_paint_seq, 1);
    assert_eq!(mirror.output_activity().last_paint_seq, 52);
    assert!(screen_text(&mirror).contains("Updated frame"));
}

#[test]
fn snapshot_provenance_preserves_paint_and_output_seq_across_attach_and_resync_races() {
    use runner_core::protocol::terminal::{
        TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct ModelHost;
    impl TerminalHost for ModelHost {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    struct DynamicFrames {
        rx: mpsc::Receiver<std::result::Result<TerminalFrame, ClientError>>,
        tx: mpsc::Sender<std::result::Result<TerminalFrame, ClientError>>,
    }
    impl TerminalSubscription for DynamicFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            self.rx.recv().map_err(|_| ClientError::msg("closed"))?
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            let tx = self.tx.clone();
            Arc::new(move || {
                let _ = tx.send(Err(ClientError::msg("cancelled")));
            })
        }
    }

    struct ProvenanceHost {
        snapshots: Mutex<std::collections::VecDeque<TerminalSnapshot>>,
        senders: Mutex<Vec<mpsc::Sender<std::result::Result<TerminalFrame, ClientError>>>>,
    }
    impl Transport for ProvenanceHost {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let (tx, rx) = mpsc::channel();
            let mut senders = self.senders.lock().unwrap();
            let subscriber_id = senders.len() as u64 + 1;
            senders.push(tx.clone());
            Ok(TerminalAttachment {
                subscriber_id,
                snapshot: self.snapshots.lock().unwrap().pop_front().unwrap(),
                frames: Box::new(DynamicFrames { rx, tx }),
            })
        }
    }

    let model = TerminalModel::new(
        Arc::new(ModelHost),
        "resume-provenance".into(),
        80,
        24,
        ModelOptions::default(),
    )
    .unwrap();
    model.feed_output(1, b"\x1b[?2004hClaude Code v2.0");
    let baseline = model.snapshot_with_history(1, usize::MAX);
    assert_eq!(
        baseline.activity,
        Some(TerminalSnapshotActivity {
            output_seq: 1,
            tui_ready_seq: 1,
            first_paint_seq: 1,
            paint_seq: 1,
        })
    );

    // Resize after resume before attach must not bump last_output_seq or last_paint_seq.
    model.resize(100, 30);
    let resized_snapshot = model.snapshot_with_history(2, usize::MAX);
    assert_eq!(resized_snapshot.seq, 2);
    assert_eq!(
        resized_snapshot.activity,
        Some(TerminalSnapshotActivity {
            output_seq: 1,
            tui_ready_seq: 1,
            first_paint_seq: 1,
            paint_seq: 1,
        })
    );

    // Mode-only output after resume before attach / Resync must bump tui_ready_seq and
    // output_seq while leaving paint_seq at pre-stop baseline 1.
    model.feed_output(3, b"\x1b[?25l");
    let mode_snapshot = model.snapshot_with_history(3, usize::MAX);
    assert_eq!(
        mode_snapshot.activity,
        Some(TerminalSnapshotActivity {
            output_seq: 3,
            tui_ready_seq: 3,
            first_paint_seq: 1,
            paint_seq: 1,
        })
    );

    let attach_host = Arc::new(ProvenanceHost {
        snapshots: Mutex::new([resized_snapshot, mode_snapshot.clone()].into()),
        senders: Mutex::default(),
    });
    let attached_after_resize = TerminalMirror::attach(
        DaemonClient::new(attach_host.clone()),
        "resume-provenance".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let resize_activity = attached_after_resize.output_activity();
    assert_eq!(resize_activity.last_seq, 2);
    assert_eq!(resize_activity.last_output_seq, 1);
    assert_eq!(resize_activity.last_paint_seq, 1);

    let attached_after_mode = TerminalMirror::attach(
        DaemonClient::new(attach_host),
        "resume-provenance".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let mode_activity = attached_after_mode.output_activity();
    assert_eq!(mode_activity.last_seq, 3);
    assert_eq!(mode_activity.last_output_seq, 3);
    assert_eq!(mode_activity.tui_ready_seq, 3);
    assert_eq!(mode_activity.first_paint_seq, 1);
    assert_eq!(mode_activity.last_paint_seq, 1);

    // Resync onto a reused TerminalMirror at baseline=1 must likewise keep last_paint_seq at 1
    // until real visible output paints (even across sync-timeout flush on the model).
    let resync_host = Arc::new(ProvenanceHost {
        snapshots: Mutex::new([baseline, mode_snapshot].into()),
        senders: Mutex::default(),
    });
    let resync_mirror = TerminalMirror::attach(
        DaemonClient::new(resync_host.clone()),
        "resume-provenance".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    resync_host.senders.lock().unwrap()[0]
        .send(Ok(TerminalFrame::Resync))
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || {
        resync_mirror.output_activity().last_seq == 3
    }));
    let after_resync = resync_mirror.output_activity();
    assert_eq!(after_resync.last_output_seq, 3);
    assert_eq!(after_resync.tui_ready_seq, 3);
    assert_eq!(after_resync.first_paint_seq, 1);
    assert_eq!(after_resync.last_paint_seq, 1);

    // Sync timeout on TerminalModel with real visible output advances snapshot.activity.paint_seq.
    model.feed_output(4, b"\x1b[?2026h\x1b[2;1HWelcome back");
    assert!(wait_for(Duration::from_secs(2), || {
        model
            .snapshot_with_history(4, usize::MAX)
            .activity
            .is_some_and(|activity| activity.paint_seq == 4)
    }));
    resync_host
        .snapshots
        .lock()
        .unwrap()
        .push_back(model.snapshot_with_history(4, usize::MAX));
    resync_host.senders.lock().unwrap()[1]
        .send(Ok(TerminalFrame::Resync))
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || {
        resync_mirror.output_activity().last_paint_seq == 4
    }));

    for worker in model.stop_workers() {
        worker.join().unwrap();
    }
}

fn link_term_sized(columns: usize, rows: usize, bytes: &[u8]) -> crate::replay::Terminal {
    let mut term = crate::replay::Terminal::new(columns as u16, rows as u16);
    term.advance(bytes);
    term
}

fn test_root(temp: &tempfile::TempDir) -> PathBuf {
    if cfg!(windows) {
        temp.path().to_path_buf()
    } else {
        temp.path().canonicalize().unwrap()
    }
}

fn native_path(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

#[test]
fn hard_wrapped_paths_join_across_rows_including_1451_shape_suffixes_and_cjk() {
    let temp = tempfile::tempdir().unwrap();
    let root = test_root(&temp);

    // 1. The #1451 Codex wrapped shape: `(<path-part-1>` + `<path-part-2>)` with indentation.
    let nested = native_path(&root, "runner-1451-qa.UAUZ0TI8/codex-chat/qa-link-1451.md");
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    std::fs::write(&nested, "# qa\n").unwrap();
    let full = nested.to_string_lossy().into_owned();
    let split_at = full.find("1451-qa").unwrap();
    let (part1, part2) = full.split_at(split_at);
    let bytes = format!("  ({part1}\r\n  {part2})");
    let term = link_term_sized(80, 12, bytes.as_bytes());
    // Ensure WRAPLINE is unset, matching agent TUI hard-wrapping.
    assert!(!term
        .screen()
        .cell(Point::new(Line(0), Column(79)))
        .unwrap()
        .flags()
        .contains(CellFlags::WRAPLINE));
    let on_row0 = terminal_link_at(&term, Point::new(Line(0), Column(5)), &[]).unwrap();
    let on_row1 = terminal_link_at(&term, Point::new(Line(1), Column(6)), &[]).unwrap();
    assert_eq!(on_row0, on_row1);
    assert_eq!(
        on_row0.target,
        LinkTarget::File {
            path: nested.clone(),
            line: None,
            column: None,
        }
    );
    assert_eq!(on_row0.start, Point::new(Line(0), Column(3)));
    assert_eq!(
        on_row0.end,
        Point::new(Line(1), Column(2 + part2.len() - 1))
    );
    // Indentation, `(` and `)` are never highlighted.
    assert!(!on_row0.contains(Point::new(Line(0), Column(0))));
    assert!(!on_row0.contains(Point::new(Line(0), Column(2))));
    assert!(!on_row0.contains(Point::new(Line(1), Column(1))));
    assert!(!on_row0.contains(Point::new(Line(1), Column(2 + part2.len()))));

    // 2. Path spanning 8 rows (MAX_WRAP_JOIN_ROWS) via cursor positioning, plus 9-row cap check.
    let deep_dir = native_path(&root, "aa/bb/cc/dd/ee/ff/gg");
    std::fs::create_dir_all(&deep_dir).unwrap();
    let deep_file = deep_dir.join("target.rs");
    std::fs::write(&deep_file, "fn main() {}\n").unwrap();
    let rel_parts = ["aa/", "bb/", "cc/", "dd/", "ee/", "ff/", "gg/", "target.rs"];
    assert_eq!(rel_parts.len(), MAX_WRAP_JOIN_ROWS);
    let mut positioned = String::new();
    for (idx, chunk) in rel_parts.iter().enumerate() {
        positioned.push_str(&format!("\x1b[{};3H{chunk}", idx + 1));
    }
    let term8 = link_term_sized(40, 12, positioned.as_bytes());
    let first_row = terminal_link_at(&term8, Point::new(Line(0), Column(2)), &[&root]).unwrap();
    let last_row = terminal_link_at(
        &term8,
        Point::new(Line((MAX_WRAP_JOIN_ROWS - 1) as i32), Column(4)),
        &[&root],
    )
    .unwrap();
    assert_eq!(first_row, last_row);
    assert_eq!(
        first_row.target,
        LinkTarget::File {
            path: deep_file.clone(),
            line: None,
            column: None,
        }
    );
    assert!(!first_row.contains(Point::new(Line(0), Column(1))));
    assert!(!first_row.contains(Point::new(Line(7), Column(1))));

    // 9 rows exceeds MAX_WRAP_JOIN_ROWS = 8 so it must not join across all 9.
    let nine_parts = [
        "aa/", "bb/", "cc/", "dd/", "ee/", "ff/", "gg/", "tar", "get.rs",
    ];
    let term9 = link_term_sized(40, 12, nine_parts.join("\r\n").as_bytes());
    assert!(terminal_link_at(&term9, Point::new(Line(0), Column(0)), &[&root]).is_none());

    // 3. `:42` suffix wrapped onto the next row after an existing file path.
    std::fs::create_dir_all(root.join("src")).unwrap();
    let lib = native_path(&root, "src/lib.rs");
    std::fs::write(&lib, "pub fn hi() {}\n").unwrap();
    let suffix_term = link_term_sized(40, 8, b"  src/lib.rs\r\n  :42");
    let top = terminal_link_at(&suffix_term, Point::new(Line(0), Column(4)), &[&root]).unwrap();
    let bottom = terminal_link_at(&suffix_term, Point::new(Line(1), Column(3)), &[&root]).unwrap();
    assert_eq!(top, bottom);
    assert_eq!(
        top.target,
        LinkTarget::File {
            path: lib.clone(),
            line: Some(42),
            column: None,
        }
    );
    assert_eq!(top.start, Point::new(Line(0), Column(2)));
    assert_eq!(top.end, Point::new(Line(1), Column(4)));

    // 4. Wrapped CJK path.
    let cjk_dir = native_path(&root, "docs/我的项目");
    std::fs::create_dir_all(&cjk_dir).unwrap();
    let cjk_file = cjk_dir.join("计划.md");
    std::fs::write(&cjk_file, "# 计划\n").unwrap();
    let cjk_term = link_term_sized(40, 8, "  docs/我的项目/\r\n  计划.md:5".as_bytes());
    let cjk_top = terminal_link_at(&cjk_term, Point::new(Line(0), Column(3)), &[&root]).unwrap();
    let cjk_bot = terminal_link_at(&cjk_term, Point::new(Line(1), Column(2)), &[&root]).unwrap();
    assert_eq!(cjk_top, cjk_bot);
    assert_eq!(
        cjk_top.target,
        LinkTarget::File {
            path: cjk_file,
            line: Some(5),
            column: None,
        }
    );
    assert!(!cjk_top.contains(Point::new(Line(0), Column(1))));
    assert!(!cjk_top.contains(Point::new(Line(1), Column(1))));

    // 5. Path starting with a bare `/` root prefix on the row above the pointer.
    let full_no_slash = lib.to_string_lossy();
    if let Some(after_slash) = full_no_slash.strip_prefix('/') {
        let root_wrap = format!("see /\r\n{after_slash}");
        let term = link_term_sized(120, 8, root_wrap.as_bytes());
        let link = terminal_link_at(&term, Point::new(Line(1), Column(2)), &[]).unwrap();
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: lib.clone(),
                line: None,
                column: None,
            }
        );
        assert_eq!(link.start, Point::new(Line(0), Column(4)));
    }

    // 6. Soft-wrapped spaced path preserves the boundary space rather than joining into a
    // non-spaced sibling file.
    let spaced = native_path(&root, "src/dir file.rs");
    let unspaced = native_path(&root, "src/dirfile.rs");
    std::fs::write(&spaced, "spaced\n").unwrap();
    std::fs::write(&unspaced, "unspaced\n").unwrap();
    let soft_term = link_term_sized(8, 4, b"src/dir file.rs");
    assert!(soft_term
        .screen()
        .cell(Point::new(Line(0), Column(7)))
        .unwrap()
        .flags()
        .contains(CellFlags::WRAPLINE));
    let soft_top = terminal_link_at(&soft_term, Point::new(Line(0), Column(2)), &[&root]).unwrap();
    let soft_bot = terminal_link_at(&soft_term, Point::new(Line(1), Column(2)), &[&root]).unwrap();
    assert_eq!(soft_top, soft_bot);
    assert_eq!(
        soft_top.target,
        LinkTarget::File {
            path: spaced,
            line: None,
            column: None,
        }
    );
    assert_eq!(soft_top.start, Point::new(Line(0), Column(0)));
    assert_eq!(soft_top.end, Point::new(Line(1), Column(6)));

    // 7. Hard-wrapped mixed final row containing a trailing URL still joins its leading fragment.
    let dir_file = native_path(&root, "src/dir/file.rs");
    std::fs::create_dir_all(dir_file.parent().unwrap()).unwrap();
    std::fs::write(&dir_file, "ok\n").unwrap();
    let mixed_term = link_term_sized(60, 4, b"src/dir/\r\nfile.rs see https://example.com");
    let mixed_top =
        terminal_link_at(&mixed_term, Point::new(Line(0), Column(2)), &[&root]).unwrap();
    let mixed_bot =
        terminal_link_at(&mixed_term, Point::new(Line(1), Column(2)), &[&root]).unwrap();
    assert_eq!(mixed_top, mixed_bot);
    assert_eq!(
        mixed_top.target,
        LinkTarget::File {
            path: dir_file,
            line: None,
            column: None,
        }
    );
    assert_eq!(mixed_top.start, Point::new(Line(0), Column(0)));
    assert_eq!(mixed_top.end, Point::new(Line(1), Column(6)));
    let trailing_url =
        terminal_link_at(&mixed_term, Point::new(Line(1), Column(15)), &[&root]).unwrap();
    assert_eq!(
        trailing_url.target,
        LinkTarget::Url("https://example.com".into())
    );

    // 8. A mixed final logical line with many soft-wrapped prose rows still joins when the
    // included file fragment stays within MAX_WRAP_JOIN_ROWS, hovering either row.
    let long_prose = format!("src/dir/\r\nfile.rs see {}", "word ".repeat(80));
    let long_term = link_term_sized(32, 20, long_prose.as_bytes());
    let long_top = terminal_link_at(&long_term, Point::new(Line(0), Column(2)), &[&root]).unwrap();
    let long_bot = terminal_link_at(&long_term, Point::new(Line(1), Column(2)), &[&root]).unwrap();
    assert_eq!(long_top, long_bot);
    assert_eq!(
        long_top.target,
        LinkTarget::File {
            path: native_path(&root, "src/dir/file.rs"),
            line: None,
            column: None,
        }
    );
    assert_eq!(long_top.start, Point::new(Line(0), Column(0)));
    assert_eq!(long_top.end, Point::new(Line(1), Column(6)));

    // 9. Unicode boundary safety: CJK punctuation before a custom scheme and a combining mark
    // attached to a punctuation cell before a wrapped path never panic.
    let cjk_scheme = link_term(80, "查看，custom://src/lib.rs".as_bytes());
    let custom_col = unicode_width::UnicodeWidthStr::width("查看，custom://");
    assert!(terminal_link_at(
        &cjk_scheme,
        Point::new(Line(0), Column(custom_col)),
        &[&root]
    )
    .is_none());
    let combining_wrap = link_term_sized(40, 6, "  (\u{0301}src/\r\n  lib.rs".as_bytes());
    let _ = terminal_link_at(&combining_wrap, Point::new(Line(0), Column(4)), &[&root]);
    let _ = terminal_link_at(&combining_wrap, Point::new(Line(1), Column(3)), &[&root]);
}

#[test]
fn hard_wrapped_rows_that_must_not_join_stay_separate_and_bounded() {
    let temp = tempfile::tempdir().unwrap();
    let root = test_root(&temp);
    std::fs::create_dir_all(root.join("src")).unwrap();
    let a = native_path(&root, "src/a.rs");
    let b = native_path(&root, "src/b.rs");
    std::fs::write(&a, "a\n").unwrap();
    std::fs::write(&b, "b\n").unwrap();

    // 1. Consecutive file paths stay separate.
    let term = link_term(40, b"src/a.rs\r\nsrc/b.rs");
    let first = terminal_link_at(&term, Point::new(Line(0), Column(2)), &[&root]).unwrap();
    let second = terminal_link_at(&term, Point::new(Line(1), Column(2)), &[&root]).unwrap();
    assert_eq!(
        first.target,
        LinkTarget::File {
            path: a.clone(),
            line: None,
            column: None,
        }
    );
    assert_eq!(first.start.line, Line(0));
    assert_eq!(first.end.line, Line(0));
    assert_eq!(
        second.target,
        LinkTarget::File {
            path: b,
            line: None,
            column: None,
        }
    );
    assert_eq!(second.start.line, Line(1));
    assert_eq!(second.end.line, Line(1));

    // 2. A path row followed by a URL or editor-scheme row does not join.
    for next_url in [
        "https://example.com/foo",
        "file:///tmp/other.rs",
        "vscode://file/tmp/other.rs",
        "vscode-insiders://file/tmp/other.rs",
    ] {
        let bytes = format!("src/a.rs\r\n{next_url}");
        let term = link_term(60, bytes.as_bytes());
        let top = terminal_link_at(&term, Point::new(Line(0), Column(2)), &[&root]).unwrap();
        assert_eq!(top.start.line, Line(0), "{next_url}");
        assert_eq!(top.end.line, Line(0), "{next_url}");
        assert_eq!(
            top.target,
            LinkTarget::File {
                path: a.clone(),
                line: None,
                column: None,
            }
        );
    }

    // Also verify underlined URL hard-wrap join (`link_rows_joined`) stops at editor schemes.
    let underlined_editor = link_term(
        60,
        b"\x1b[4;34mhttps://example.com/path\x1b[0m\r\n  \x1b[4;34mvscode-insiders://file/tmp/x.rs\x1b[0m",
    );
    let top_url =
        terminal_link_at(&underlined_editor, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        top_url.target,
        LinkTarget::Url("https://example.com/path".into())
    );
    assert_eq!(top_url.end.line, Line(0));

    // 3. A 3,000-row scrollback block of path-like rows stays bounded by MAX_LINK_PATH_PROBES.
    let mut scrollback = String::new();
    for row in 0..3000 {
        if row > 0 {
            scrollback.push_str("\r\n");
        }
        scrollback.push_str(&format!("dir/sub/row_{row}"));
    }
    let big_term = link_term(40, scrollback.as_bytes());
    let mut probes = 0usize;
    let found = terminal_link_at_with_prober(
        &big_term,
        Point::new(Line(0), Column(4)),
        &[&root],
        &mut |_| {
            probes += 1;
            false
        },
    );
    assert!(found.is_none());
    assert!(
        probes > 0 && probes <= MAX_LINK_PATH_PROBES,
        "probes={probes}"
    );
}

#[test]
fn hard_wrapped_location_suffixes_stay_separate_from_numeric_rows() {
    let temp = tempfile::tempdir().unwrap();
    let root = test_root(&temp);
    let twenty_four_lines: String = (1..=24).map(|n| format!("line {n}\n")).collect();
    let alpha = native_path(&root, "alpha.txt");
    let src_alpha = native_path(&root, "src/alpha.txt");
    let dir_beta = native_path(&root, "src/dir/beta.txt");
    let lib = native_path(&root, "src/lib.rs");
    let numeric_dir_file = native_path(&root, "34/other.rs");
    let numeric_path_file = native_path(&root, "src/build-20261227/report.md");
    for path in [
        &alpha,
        &src_alpha,
        &dir_beta,
        &lib,
        &numeric_dir_file,
        &numeric_path_file,
    ] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &twenty_four_lines).unwrap();
    }
    let cwds = [root.as_path()];

    let assert_hard_break = |term: &crate::replay::Terminal, row: i32, cols: usize| {
        assert!(
            !term
                .screen()
                .cell(Point::new(Line(row), Column(cols - 1)))
                .unwrap()
                .flags()
                .contains(CellFlags::WRAPLINE),
            "expected explicit hard break on row {row}"
        );
    };

    // 1. Whole numeric row after a completed line suffix (`./alpha.txt:12` + `34`):
    //    must parse line 12 directly rather than joining into 1234 (which a 24-line viewer clamps to 24).
    let whole_num = link_term_sized(40, 8, b"./alpha.txt:12\r\n34");
    assert_hard_break(&whole_num, 0, 40);
    for col in [2, 13] {
        let link = terminal_link_at(&whole_num, Point::new(Line(0), Column(col)), &cwds).unwrap();
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: alpha.clone(),
                line: Some(12),
                column: None,
            }
        );
        assert_eq!(link.start, Point::new(Line(0), Column(0)));
        assert_eq!(link.end, Point::new(Line(0), Column(13)));
        assert!(!link.contains(Point::new(Line(1), Column(0))));
        assert!(!link.contains(Point::new(Line(1), Column(1))));
    }
    for col in [0, 1] {
        assert!(
            terminal_link_at(&whole_num, Point::new(Line(1), Column(col)), &cwds).is_none(),
            "independent numeric row col {col} must not select preceding link"
        );
    }

    // 2. Mixed row with leading digits (`src/alpha.txt:12` + `46 145` from `stty size`).
    let mixed_num = link_term_sized(40, 8, b"src/alpha.txt:12\r\n46 145");
    assert_hard_break(&mixed_num, 0, 40);
    for col in [4, 15] {
        let link = terminal_link_at(&mixed_num, Point::new(Line(0), Column(col)), &cwds).unwrap();
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: src_alpha.clone(),
                line: Some(12),
                column: None,
            }
        );
        assert_eq!(link.start, Point::new(Line(0), Column(0)));
        assert_eq!(link.end, Point::new(Line(0), Column(15)));
        assert!(!link.contains(Point::new(Line(1), Column(0))));
    }
    for col in [0, 1, 2, 3] {
        assert!(
            terminal_link_at(&mixed_num, Point::new(Line(1), Column(col)), &cwds).is_none(),
            "mixed numeric row col {col} must not select preceding link"
        );
    }

    // 3. Completed line and column suffixes followed by whole or leading-fragment digits.
    for (label, bytes, expected_path, end_col) in [
        (
            "whole row",
            b"./alpha.txt:12:5\r\n67".as_slice(),
            &alpha,
            15,
        ),
        (
            "mixed row",
            b"src/alpha.txt:12:5\r\n67 89".as_slice(),
            &src_alpha,
            17,
        ),
    ] {
        let term = link_term_sized(40, 8, bytes);
        assert_hard_break(&term, 0, 40);
        for col in [4, end_col] {
            let link = terminal_link_at(&term, Point::new(Line(0), Column(col)), &cwds).unwrap();
            assert_eq!(
                link.target,
                LinkTarget::File {
                    path: expected_path.clone(),
                    line: Some(12),
                    column: Some(5),
                },
                "{label}"
            );
            assert_eq!(link.start, Point::new(Line(0), Column(0)), "{label}");
            assert_eq!(link.end, Point::new(Line(0), Column(end_col)), "{label}");
            assert!(!link.contains(Point::new(Line(1), Column(0))), "{label}");
        }
        for col in [0, 1] {
            assert!(
                terminal_link_at(&term, Point::new(Line(1), Column(col)), &cwds).is_none(),
                "{label} col {col}"
            );
        }
    }

    // 4. Completed range suffixes also stay separate from following digits.
    for (bytes, exp_col, end_col) in [
        (b"./alpha.txt:12-20\r\n34".as_slice(), None, 16),
        (b"./alpha.txt:12:5-20\r\n34".as_slice(), Some(5), 18),
        (b"./alpha.txt:12:5-14:8\r\n34".as_slice(), Some(5), 20),
    ] {
        let term = link_term_sized(40, 8, bytes);
        assert_hard_break(&term, 0, 40);
        let link = terminal_link_at(&term, Point::new(Line(0), Column(4)), &cwds).unwrap();
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: alpha.clone(),
                line: Some(12),
                column: exp_col,
            }
        );
        assert_eq!(link.start, Point::new(Line(0), Column(0)));
        assert_eq!(link.end, Point::new(Line(0), Column(end_col)));
        assert!(terminal_link_at(&term, Point::new(Line(1), Column(0)), &cwds).is_none());
    }

    // 5. Multi-row hard-wrapped paths and explicit suffixes keep their line when row 2 has digits.
    for (bytes, expected_path, row1_end) in [
        (
            b"src/dir/\r\nbeta.txt:12\r\n34".as_slice(),
            &dir_beta,
            10usize,
        ),
        (
            b"src/dir/\r\nbeta.txt:12\r\n46 145".as_slice(),
            &dir_beta,
            10usize,
        ),
        (b"src/lib.rs\r\n:12\r\n34".as_slice(), &lib, 2usize),
    ] {
        let term = link_term_sized(40, 8, bytes);
        assert_hard_break(&term, 0, 40);
        assert_hard_break(&term, 1, 40);
        let row0 = terminal_link_at(&term, Point::new(Line(0), Column(3)), &cwds).unwrap();
        let row1 = terminal_link_at(&term, Point::new(Line(1), Column(1)), &cwds).unwrap();
        assert_eq!(row0, row1);
        assert_eq!(
            row0.target,
            LinkTarget::File {
                path: expected_path.clone(),
                line: Some(12),
                column: None,
            }
        );
        assert_eq!(row0.start, Point::new(Line(0), Column(0)));
        assert_eq!(row0.end, Point::new(Line(1), Column(row1_end)));
        assert!(!row0.contains(Point::new(Line(2), Column(0))));
        assert!(terminal_link_at(&term, Point::new(Line(2), Column(0)), &cwds).is_none());
    }

    // 6. Prefixed paths (`@` and `b/`) followed by independent digits keep their suffix on row 0.
    for (bytes, expected_path, start_col, end_col) in [
        (b"@./alpha.txt:12\r\n34".as_slice(), &alpha, 1usize, 14usize),
        (
            b"b/src/alpha.txt:12\r\n46 145".as_slice(),
            &src_alpha,
            2usize,
            17usize,
        ),
    ] {
        let term = link_term_sized(40, 8, bytes);
        assert_hard_break(&term, 0, 40);
        let link =
            terminal_link_at(&term, Point::new(Line(0), Column(start_col + 2)), &cwds).unwrap();
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: expected_path.clone(),
                line: Some(12),
                column: None,
            }
        );
        assert_eq!(link.start, Point::new(Line(0), Column(start_col)));
        assert_eq!(link.end, Point::new(Line(0), Column(end_col)));
        assert!(terminal_link_at(&term, Point::new(Line(1), Column(0)), &cwds).is_none());
    }

    // 7. Adjacent path starting with digits stays independent from the preceding link.
    let adj_numeric = link_term_sized(40, 8, b"./alpha.txt:12\r\n34/other.rs");
    assert_hard_break(&adj_numeric, 0, 40);
    let top = terminal_link_at(&adj_numeric, Point::new(Line(0), Column(4)), &cwds).unwrap();
    assert_eq!(
        top.target,
        LinkTarget::File {
            path: alpha.clone(),
            line: Some(12),
            column: None,
        }
    );
    assert_eq!(top.start, Point::new(Line(0), Column(0)));
    assert_eq!(top.end, Point::new(Line(0), Column(13)));
    for col in [0, 5] {
        let bottom =
            terminal_link_at(&adj_numeric, Point::new(Line(1), Column(col)), &cwds).unwrap();
        assert_eq!(
            bottom.target,
            LinkTarget::File {
                path: numeric_dir_file.clone(),
                line: None,
                column: None,
            }
        );
        assert_eq!(bottom.start, Point::new(Line(1), Column(0)));
        assert_eq!(bottom.end, Point::new(Line(1), Column(10)));
    }

    // 8. Nonnumeric control keeps line 12 on row 0 and leaves row 1 unlinked.
    let control = link_term_sized(40, 8, b"./alpha.txt:12\r\nEND");
    assert_hard_break(&control, 0, 40);
    let link = terminal_link_at(&control, Point::new(Line(0), Column(4)), &cwds).unwrap();
    assert_eq!(
        link.target,
        LinkTarget::File {
            path: alpha.clone(),
            line: Some(12),
            column: None,
        }
    );
    assert_eq!(link.start, Point::new(Line(0), Column(0)));
    assert_eq!(link.end, Point::new(Line(0), Column(13)));
    assert!(terminal_link_at(&control, Point::new(Line(1), Column(0)), &cwds).is_none());

    // 9. Positive soft-wrap control: a genuine terminal soft wrap inside `:12` stays line 12
    //    while a following hard-broken `34` remains separate.
    let soft_wrapped = link_term_sized(13, 8, b"./alpha.txt:12\r\n34");
    assert!(soft_wrapped
        .screen()
        .cell(Point::new(Line(0), Column(12)))
        .unwrap()
        .flags()
        .contains(CellFlags::WRAPLINE));
    assert_hard_break(&soft_wrapped, 1, 13);
    let soft_row0 = terminal_link_at(&soft_wrapped, Point::new(Line(0), Column(4)), &cwds).unwrap();
    let soft_row1 = terminal_link_at(&soft_wrapped, Point::new(Line(1), Column(0)), &cwds).unwrap();
    assert_eq!(soft_row0, soft_row1);
    assert_eq!(
        soft_row0.target,
        LinkTarget::File {
            path: alpha.clone(),
            line: Some(12),
            column: None,
        }
    );
    assert_eq!(soft_row0.start, Point::new(Line(0), Column(0)));
    assert_eq!(soft_row0.end, Point::new(Line(1), Column(0)));
    assert!(!soft_row0.contains(Point::new(Line(2), Column(0))));
    assert!(terminal_link_at(&soft_wrapped, Point::new(Line(2), Column(0)), &cwds).is_none());

    // 10. Positive hard-wrap controls:
    //     - explicitly introduced `:5` column suffix after `:12` still joins, while row 2 `67` stays separate;
    //     - explicitly delimited split ranges (`-25`, `-14:9`, `-14:9 details`) still join across rows while keeping a following numeric row separate;
    //     - completed line+column rejects an extra `:8` on the next row;
    //     - numeric path fragments without a location suffix still join across hard breaks.
    let explicit_col = link_term_sized(40, 8, b"./alpha.txt:12\r\n:5\r\n67");
    assert_hard_break(&explicit_col, 0, 40);
    assert_hard_break(&explicit_col, 1, 40);
    let col_row0 = terminal_link_at(&explicit_col, Point::new(Line(0), Column(4)), &cwds).unwrap();
    let col_row1 = terminal_link_at(&explicit_col, Point::new(Line(1), Column(1)), &cwds).unwrap();
    assert_eq!(col_row0, col_row1);
    assert_eq!(
        col_row0.target,
        LinkTarget::File {
            path: alpha.clone(),
            line: Some(12),
            column: Some(5),
        }
    );
    assert_eq!(col_row0.start, Point::new(Line(0), Column(0)));
    assert_eq!(col_row0.end, Point::new(Line(1), Column(1)));
    assert!(terminal_link_at(&explicit_col, Point::new(Line(2), Column(0)), &cwds).is_none());

    let split_line_range = link_term_sized(40, 8, b"src/lib.rs:10\r\n-25\r\n34");
    assert_hard_break(&split_line_range, 0, 40);
    assert_hard_break(&split_line_range, 1, 40);
    let range_row0 =
        terminal_link_at(&split_line_range, Point::new(Line(0), Column(4)), &cwds).unwrap();
    let range_row1 =
        terminal_link_at(&split_line_range, Point::new(Line(1), Column(1)), &cwds).unwrap();
    assert_eq!(range_row0, range_row1);
    assert_eq!(
        range_row0.target,
        LinkTarget::File {
            path: lib.clone(),
            line: Some(10),
            column: None,
        }
    );
    assert_eq!(range_row0.start, Point::new(Line(0), Column(0)));
    assert_eq!(range_row0.end, Point::new(Line(1), Column(2)));
    assert!(!range_row0.contains(Point::new(Line(2), Column(0))));
    assert!(terminal_link_at(&split_line_range, Point::new(Line(2), Column(0)), &cwds).is_none());

    let split_col_range_mixed = link_term_sized(40, 8, b"src/lib.rs:10:5\r\n-14:9 details");
    assert_hard_break(&split_col_range_mixed, 0, 40);
    let col_range_row0 = terminal_link_at(
        &split_col_range_mixed,
        Point::new(Line(0), Column(4)),
        &cwds,
    )
    .unwrap();
    let col_range_row1 = terminal_link_at(
        &split_col_range_mixed,
        Point::new(Line(1), Column(2)),
        &cwds,
    )
    .unwrap();
    assert_eq!(col_range_row0, col_range_row1);
    assert_eq!(
        col_range_row0.target,
        LinkTarget::File {
            path: lib.clone(),
            line: Some(10),
            column: Some(5),
        }
    );
    assert_eq!(col_range_row0.start, Point::new(Line(0), Column(0)));
    assert_eq!(col_range_row0.end, Point::new(Line(1), Column(4)));
    assert!(terminal_link_at(
        &split_col_range_mixed,
        Point::new(Line(1), Column(6)),
        &cwds
    )
    .is_none());

    let split_col_range_num = link_term_sized(40, 8, b"src/lib.rs:10:5\r\n-14:9\r\n34");
    assert_hard_break(&split_col_range_num, 0, 40);
    assert_hard_break(&split_col_range_num, 1, 40);
    let col_range_num_row0 =
        terminal_link_at(&split_col_range_num, Point::new(Line(0), Column(4)), &cwds).unwrap();
    let col_range_num_row1 =
        terminal_link_at(&split_col_range_num, Point::new(Line(1), Column(2)), &cwds).unwrap();
    assert_eq!(col_range_num_row0, col_range_num_row1);
    assert_eq!(
        col_range_num_row0.target,
        LinkTarget::File {
            path: lib,
            line: Some(10),
            column: Some(5),
        }
    );
    assert_eq!(col_range_num_row0.start, Point::new(Line(0), Column(0)));
    assert_eq!(col_range_num_row0.end, Point::new(Line(1), Column(4)));
    assert!(!col_range_num_row0.contains(Point::new(Line(2), Column(0))));
    assert!(
        terminal_link_at(&split_col_range_num, Point::new(Line(2), Column(0)), &cwds).is_none()
    );

    let extra_colon = link_term_sized(40, 8, b"./alpha.txt:12:5\r\n:8");
    assert_hard_break(&extra_colon, 0, 40);
    let extra_row0 = terminal_link_at(&extra_colon, Point::new(Line(0), Column(4)), &cwds).unwrap();
    assert_eq!(
        extra_row0.target,
        LinkTarget::File {
            path: alpha,
            line: Some(12),
            column: Some(5),
        }
    );
    assert_eq!(extra_row0.start, Point::new(Line(0), Column(0)));
    assert_eq!(extra_row0.end, Point::new(Line(0), Column(15)));
    assert!(terminal_link_at(&extra_colon, Point::new(Line(1), Column(1)), &cwds).is_none());

    let numeric_path = link_term_sized(40, 8, b"src/build-2026\r\n1227/report.md:12");
    assert_hard_break(&numeric_path, 0, 40);
    let np_row0 = terminal_link_at(&numeric_path, Point::new(Line(0), Column(4)), &cwds).unwrap();
    let np_row1 = terminal_link_at(&numeric_path, Point::new(Line(1), Column(2)), &cwds).unwrap();
    assert_eq!(np_row0, np_row1);
    assert_eq!(
        np_row0.target,
        LinkTarget::File {
            path: numeric_path_file,
            line: Some(12),
            column: None,
        }
    );
    assert_eq!(np_row0.start, Point::new(Line(0), Column(0)));
    assert_eq!(np_row0.end, Point::new(Line(1), Column(16)));

    // 11. Windows drive-path and bare-drive boundary checks on the join predicate.
    assert!(!links::can_join_hard_wrapped_fragment(
        r"C:\dir\alpha.txt:12",
        "34",
        true,
    ));
    assert!(!links::can_join_hard_wrapped_fragment(
        r"C:\dir\alpha.txt:12",
        "46",
        true,
    ));
    assert!(links::can_join_hard_wrapped_fragment(
        r"C:\dir\alpha.txt:12",
        ":5",
        true,
    ));
    assert!(links::can_join_hard_wrapped_fragment(
        r"C:\dir\alpha.txt:12",
        "-25",
        true,
    ));
    assert!(!links::can_join_hard_wrapped_fragment(
        r"C:\dir\alpha.txt:12:5",
        "67",
        true,
    ));
    assert!(links::can_join_hard_wrapped_fragment(
        r"C:\dir\alpha.txt:12:5",
        "-14:9",
        true,
    ));
    assert!(links::can_join_hard_wrapped_fragment(
        "src/my-file.rs:12",
        ":5",
        false,
    ));
    assert!(links::can_join_hard_wrapped_fragment(
        "C:",
        r"\dir\alpha.txt",
        true,
    ));
    assert!(links::can_join_hard_wrapped_fragment("C:12", "34", true));
}

#[test]
fn path_allow_list_brackets_closers_prefixes_and_location_suffixes() {
    let temp = tempfile::tempdir().unwrap();
    let root = test_root(&temp);
    for rel in [
        "src/lib.rs",
        "src/call().rs",
        "src/[[[name]]]/page.tsx",
        "docs/计划.md",
        "docs/guide.md",
        "docs/cafe\u{0301}.md",
        "docs/report(1).pdf",
        "qa-link-1451.md",
        "app/users/[id]/page.tsx",
        "app/(marketing)/layout.tsx",
        "src/routes/[...slug]/+page.svelte",
        "app/[[optional]]/page.tsx",
        "a/foo.rs",
        "@types/foo/index.d.ts",
    ] {
        let full = native_path(&root, rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, "ok\n").unwrap();
    }
    let cwds = [root.as_path()];

    // CJK punctuation, em dash, CJK filename, decomposed accent, box border.
    let check_single =
        |line: &str, needle: &str, expected_rel: &str, exp_line, exp_col, exp_text: &str| {
            let term = link_term(120, line.as_bytes());
            let byte_col = line.find(needle).unwrap();
            let cell_col = unicode_width::UnicodeWidthStr::width(&line[..byte_col]);
            let link = terminal_link_at(&term, Point::new(Line(0), Column(cell_col)), &cwds)
                .unwrap_or_else(|| panic!("expected link in {line:?} at {needle:?}"));
            assert_eq!(
                link.target,
                LinkTarget::File {
                    path: native_path(&root, expected_rel),
                    line: exp_line,
                    column: exp_col,
                },
                "{line:?}"
            );
            let exp_start =
                unicode_width::UnicodeWidthStr::width(&line[..line.find(exp_text).unwrap()]);
            let exp_width = unicode_width::UnicodeWidthStr::width(exp_text);
            assert_eq!(
                link.start,
                Point::new(Line(0), Column(exp_start)),
                "{line:?}"
            );
            // Wide last char occupies two cells; its anchor cell is the leading cell.
            let last_char_width = exp_text
                .chars()
                .rev()
                .find(|c| unicode_width::UnicodeWidthChar::width(*c).unwrap_or(0) > 0)
                .and_then(unicode_width::UnicodeWidthChar::width)
                .unwrap_or(1);
            assert_eq!(
                link.end,
                Point::new(Line(0), Column(exp_start + exp_width - last_char_width)),
                "{line:?}"
            );
        };

    check_single(
        "查看 src/lib.rs，测试",
        "src/lib.rs",
        "src/lib.rs",
        None,
        None,
        "src/lib.rs",
    );
    check_single(
        "src/lib.rs—see",
        "src/lib.rs",
        "src/lib.rs",
        None,
        None,
        "src/lib.rs",
    );
    check_single(
        "查看 docs/计划.md。",
        "docs/",
        "docs/计划.md",
        None,
        None,
        "docs/计划.md",
    );
    check_single(
        "│ src/lib.rs │",
        "src/lib.rs",
        "src/lib.rs",
        None,
        None,
        "src/lib.rs",
    );
    check_single(
        "docs/cafe\u{0301}.md",
        "docs/",
        "docs/cafe\u{0301}.md",
        None,
        None,
        "docs/cafe\u{0301}.md",
    );

    // Parentheses, brackets, wrappers, and `(LINE)` / `(LINE, COL)` suffixes.
    check_single(
        "app/users/[id]/page.tsx",
        "users",
        "app/users/[id]/page.tsx",
        None,
        None,
        "app/users/[id]/page.tsx",
    );
    check_single(
        "app/(marketing)/layout.tsx",
        "marketing",
        "app/(marketing)/layout.tsx",
        None,
        None,
        "app/(marketing)/layout.tsx",
    );
    check_single(
        "src/routes/[...slug]/+page.svelte",
        "slug",
        "src/routes/[...slug]/+page.svelte",
        None,
        None,
        "src/routes/[...slug]/+page.svelte",
    );
    check_single(
        "app/[[optional]]/page.tsx",
        "optional",
        "app/[[optional]]/page.tsx",
        None,
        None,
        "app/[[optional]]/page.tsx",
    );
    check_single(
        "src/call().rs",
        "call",
        "src/call().rs",
        None,
        None,
        "src/call().rs",
    );
    check_single(
        "src/[[[name]]]/page.tsx",
        "name",
        "src/[[[name]]]/page.tsx",
        None,
        None,
        "src/[[[name]]]/page.tsx",
    );
    check_single(
        "Read(src/call().rs:5)",
        "call",
        "src/call().rs",
        Some(5),
        None,
        "src/call().rs:5",
    );
    check_single(
        "foo/(src/lib.rs",
        "lib.rs",
        "src/lib.rs",
        None,
        None,
        "src/lib.rs",
    );
    // Repeated unclosed openers stay linear and still recover the inner path.
    let repeated_unclosed = format!("{}src/lib.rs", "a/(".repeat(4000));
    let scanned = super::scan_plain_file_candidates(&repeated_unclosed);
    assert_eq!(scanned.last().map(|c| c.path.as_str()), Some("src/lib.rs"));
    check_single(
        "docs/report(1).pdf(42)",
        "report",
        "docs/report(1).pdf",
        Some(42),
        None,
        "docs/report(1).pdf(42)",
    );
    check_single(
        "docs/report(1).pdf.",
        "report",
        "docs/report(1).pdf",
        None,
        None,
        "docs/report(1).pdf",
    );
    check_single(
        "(qa-link-1451.md)",
        "qa-link",
        "qa-link-1451.md",
        None,
        None,
        "qa-link-1451.md",
    );
    check_single(
        "Read(src/lib.rs)",
        "src/lib.rs",
        "src/lib.rs",
        None,
        None,
        "src/lib.rs",
    );
    check_single(
        "Read(app/(marketing)/layout.tsx)",
        "marketing",
        "app/(marketing)/layout.tsx",
        None,
        None,
        "app/(marketing)/layout.tsx",
    );
    check_single(
        "[label](docs/guide.md)",
        "docs/guide.md",
        "docs/guide.md",
        None,
        None,
        "docs/guide.md",
    );
    check_single(
        "src/lib.rs(12, 4)",
        "src/lib.rs",
        "src/lib.rs",
        Some(12),
        Some(4),
        "src/lib.rs(12, 4)",
    );
    check_single(
        "src/lib.rs(42)",
        "src/lib.rs",
        "src/lib.rs",
        Some(42),
        None,
        "src/lib.rs(42)",
    );

    // Location ranges and `#L` anchors: open at start line/col, highlight whole suffix.
    check_single(
        "src/lib.rs:10-25",
        "src/lib.rs",
        "src/lib.rs",
        Some(10),
        None,
        "src/lib.rs:10-25",
    );
    check_single(
        "src/lib.rs:10–25",
        "src/lib.rs",
        "src/lib.rs",
        Some(10),
        None,
        "src/lib.rs:10–25",
    );
    check_single(
        "src/lib.rs:10:5-20",
        "src/lib.rs",
        "src/lib.rs",
        Some(10),
        Some(5),
        "src/lib.rs:10:5-20",
    );
    check_single(
        "src/lib.rs:10:5-14:9",
        "src/lib.rs",
        "src/lib.rs",
        Some(10),
        Some(5),
        "src/lib.rs:10:5-14:9",
    );
    check_single(
        "src/lib.rs#L10C3",
        "src/lib.rs",
        "src/lib.rs",
        Some(10),
        Some(3),
        "src/lib.rs#L10C3",
    );
    check_single(
        "src/lib.rs#L10-L20",
        "src/lib.rs",
        "src/lib.rs",
        Some(10),
        None,
        "src/lib.rs#L10-L20",
    );
    check_single(
        "src/lib.rs#L10C3-L14C9",
        "src/lib.rs",
        "src/lib.rs",
        Some(10),
        Some(3),
        "src/lib.rs#L10C3-L14C9",
    );

    // Prefix fallbacks (`@`, `a/`, `b/`): highlight leaves out stripped prefix; real paths resolve verbatim.
    check_single(
        "@src/lib.rs:3-5",
        "src/lib.rs",
        "src/lib.rs",
        Some(3),
        None,
        "src/lib.rs:3-5",
    );
    check_single(
        "a/src/lib.rs",
        "src/lib.rs",
        "src/lib.rs",
        None,
        None,
        "src/lib.rs",
    );
    check_single(
        "b/src/lib.rs",
        "src/lib.rs",
        "src/lib.rs",
        None,
        None,
        "src/lib.rs",
    );
    // Hovering directly on the stripped prefix does not link.
    let at_term = link_term(40, b"@src/lib.rs");
    assert!(terminal_link_at(&at_term, Point::new(Line(0), Column(0)), &cwds).is_none());
    let diff_term = link_term(40, b"b/src/lib.rs");
    assert!(terminal_link_at(&diff_term, Point::new(Line(0), Column(0)), &cwds).is_none());
    // Real paths starting with `a/` or `@` resolve verbatim (including prefix in highlight).
    check_single("a/foo.rs", "a/foo.rs", "a/foo.rs", None, None, "a/foo.rs");
    check_single(
        "@types/foo/index.d.ts",
        "@types",
        "@types/foo/index.d.ts",
        None,
        None,
        "@types/foo/index.d.ts",
    );

    // Cross-platform Windows git-diff prefix stripping helper.
    assert_eq!(
        stripped_prefix_candidates(r"a\src\lib.rs", true),
        vec![(2, r"src\lib.rs")]
    );
    assert_eq!(
        stripped_prefix_candidates(r"b\src\lib.rs", true),
        vec![(2, r"src\lib.rs")]
    );
    assert_eq!(stripped_prefix_candidates(r"a\src\lib.rs", false), vec![]);
}

#[test]
fn spaced_paths_grow_rooted_and_relative_without_joining_adjacent_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = test_root(&temp);
    let project_file = native_path(&root, "My Project/readme.md");
    std::fs::create_dir_all(project_file.parent().unwrap()).unwrap();
    std::fs::write(&project_file, "# readme\n").unwrap();
    let plan_file = native_path(&root, "docs/my plan.md");
    std::fs::create_dir_all(plan_file.parent().unwrap()).unwrap();
    std::fs::write(&plan_file, "# plan\n").unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let a = native_path(&root, "src/a.rs");
    let b = native_path(&root, "src/b.rs");
    std::fs::write(&a, "a\n").unwrap();
    std::fs::write(&b, "b\n").unwrap();
    let cwds = [root.as_path()];

    // Rooted spaced path with suffix, hovered on start, middle word, and filename.
    let abs_text = format!("open {}:2 now", project_file.display());
    let abs_term = link_term(200, abs_text.as_bytes());
    let start_col = "open ".len();
    let mid_col = abs_text.find("Project").unwrap();
    let end_col = abs_text.find("readme.md").unwrap();
    let expected_end = abs_text.rfind(":2").unwrap() + 1;
    for col in [start_col, mid_col, end_col] {
        let link = terminal_link_at(&abs_term, Point::new(Line(0), Column(col)), &cwds).unwrap();
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: project_file.clone(),
                line: Some(2),
                column: None,
            }
        );
        assert_eq!(link.start, Point::new(Line(0), Column(start_col)));
        assert_eq!(link.end, Point::new(Line(0), Column(expected_end)));
    }

    // Quoted relative spaced path excludes quotes from highlight.
    let rel_term = link_term(80, b"read \"docs/my plan.md\" here");
    for col in [6, 15] {
        let link = terminal_link_at(&rel_term, Point::new(Line(0), Column(col)), &cwds).unwrap();
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: plan_file.clone(),
                line: None,
                column: None,
            }
        );
        assert_eq!(link.start, Point::new(Line(0), Column(6)));
        assert_eq!(link.end, Point::new(Line(0), Column(20)));
    }

    // Adjacent relative paths stay separate links.
    let pair_term = link_term(80, b"src/a.rs src/b.rs");
    let first = terminal_link_at(&pair_term, Point::new(Line(0), Column(2)), &cwds).unwrap();
    let second = terminal_link_at(&pair_term, Point::new(Line(0), Column(12)), &cwds).unwrap();
    assert_eq!(
        first.target,
        LinkTarget::File {
            path: a,
            line: None,
            column: None,
        }
    );
    assert_eq!(first.end, Point::new(Line(0), Column(7)));
    assert_eq!(
        second.target,
        LinkTarget::File {
            path: b,
            line: None,
            column: None,
        }
    );
    assert_eq!(second.start, Point::new(Line(0), Column(9)));
}

#[test]
fn editor_scheme_links_and_osc8_bare_paths_resolve_and_reject_malformed_uris() {
    let file_target = |path: &str, line: Option<u32>, column: Option<u32>| LinkTarget::File {
        path: PathBuf::from(path),
        line,
        column,
    };

    // All five editor schemes, case-insensitively, on POSIX and Windows helpers.
    for scheme in ["vscode", "VSCODE-INSIDERS", "Cursor", "windsurf", "ZED"] {
        assert_eq!(
            file_target_from_editor_uri_with_platform(
                &format!("{scheme}://file/tmp/my%20file.rs:10:5-14:9"),
                false,
            ),
            Some(file_target("/tmp/my file.rs", Some(10), Some(5))),
            "posix {scheme}"
        );
        assert_eq!(
            file_target_from_editor_uri_with_platform(
                &format!("{scheme}://FILE/C:/Users/me/app.rs#L10C3-L14C9"),
                true,
            ),
            Some(file_target(r"C:\Users\me\app.rs", Some(10), Some(3))),
            "windows {scheme}"
        );
    }
    // New location suffixes in `file://` URIs too.
    assert_eq!(
        file_target_from_uri_with_platform("file:///tmp/a.rs:10-25", false, None),
        Some(file_target("/tmp/a.rs", Some(10), None))
    );
    assert_eq!(
        file_target_from_uri_with_platform("file:///tmp/a.rs#L10C3-L14C9", false, None),
        Some(file_target("/tmp/a.rs", Some(10), Some(3)))
    );

    // Malformed editor file URIs are rejected on both POSIX and Windows.
    for malformed in [
        "vscode://file/",
        "vscode://file",
        "vscode://file//host/share/a.rs",
        r"vscode://file/\\host\share\a.rs",
        "cursor://file/tmp/bad%00path",
        "zed://file/tmp/%FF",
    ] {
        assert_eq!(
            file_target_from_editor_uri_with_platform(malformed, false),
            None,
            "posix {malformed}"
        );
        assert_eq!(
            file_target_from_editor_uri_with_platform(malformed, true),
            None,
            "windows {malformed}"
        );
    }
    // POSIX single-letter filenames with line suffixes keep working; Windows bare-drive forms stay rejected.
    assert_eq!(
        file_target_from_uri_with_platform("file:///a:42", false, None),
        Some(file_target("/a", Some(42), None))
    );
    assert_eq!(
        file_target_from_editor_uri_with_platform("vscode://file/a:42", false),
        Some(file_target("/a", Some(42), None))
    );
    for win_malformed in [
        "vscode://file/C:/",
        "vscode://file/C:",
        "vscode://file/C:relative.rs",
        "vscode://file/C:12",
    ] {
        assert_eq!(
            file_target_from_editor_uri_with_platform(win_malformed, true),
            None,
            "windows {win_malformed}"
        );
    }
    assert_eq!(
        file_target_from_uri_with_platform("file:///C:12", true, None),
        None
    );

    // Table-driven end-to-end transport checks across all five editor schemes in both OSC 8 and
    // plain text.
    for scheme in ["vscode", "VSCODE-INSIDERS", "Cursor", "windsurf", "ZED"] {
        let plain = format!("{scheme}://file/tmp/b.rs:7:2");
        let output = format!("\x1b]8;;{scheme}://file/tmp/a.rs:3\x1b\\open\x1b]8;;\x1b\\ {plain}");
        let term = link_term(120, output.as_bytes());
        let osc = terminal_link_at(&term, Point::new(Line(0), Column(1)), &[]).unwrap();
        assert_eq!(
            osc.target,
            file_target("/tmp/a.rs", Some(3), None),
            "osc8 {scheme}"
        );
        assert_eq!(osc.start, Point::new(Line(0), Column(0)));
        assert_eq!(osc.end, Point::new(Line(0), Column(3)));

        let plain_start = "open ".len();
        let plain_end = plain_start + plain.len() - 1;
        for col in [plain_start + 2, plain_end] {
            let link = terminal_link_at(&term, Point::new(Line(0), Column(col)), &[]).unwrap();
            assert_eq!(
                link.target,
                file_target("/tmp/b.rs", Some(7), Some(2)),
                "plain {scheme} col {col}"
            );
            assert_eq!(link.start, Point::new(Line(0), Column(plain_start)));
            assert_eq!(link.end, Point::new(Line(0), Column(plain_end)));
        }
    }

    // Plain-text `file://` and editor URIs preserve `(LINE)` / `(LINE, COL)` suffixes and
    // balanced `(...)` / `[...]` route segments, while HTTP(S) keeps stopping before `(`.
    let uri_line = "see file:///tmp/x.rs(42) and cursor://file/tmp/x.rs(12, 4)\r\n\
         (vscode://file/tmp/app/(marketing)/layout.tsx:3). (file:///tmp/app/[id]/page.tsx(7)).\r\n\
         https://example.com/path(42)";
    let uri_term = link_term(120, uri_line.as_bytes());
    let first_start = "see ".len();
    let first_end = first_start + "file:///tmp/x.rs(42)".len() - 1;
    for col in [first_start + 4, first_end - 1] {
        let link = terminal_link_at(&uri_term, Point::new(Line(0), Column(col)), &[]).unwrap();
        assert_eq!(link.target, file_target("/tmp/x.rs", Some(42), None));
        assert_eq!(link.start, Point::new(Line(0), Column(first_start)));
        assert_eq!(link.end, Point::new(Line(0), Column(first_end)));
    }
    let second_start = "see file:///tmp/x.rs(42) and ".len();
    let second_end = second_start + "cursor://file/tmp/x.rs(12, 4)".len() - 1;
    for col in [second_start + 8, second_end - 1] {
        let link = terminal_link_at(&uri_term, Point::new(Line(0), Column(col)), &[]).unwrap();
        assert_eq!(link.target, file_target("/tmp/x.rs", Some(12), Some(4)));
        assert_eq!(link.start, Point::new(Line(0), Column(second_start)));
        assert_eq!(link.end, Point::new(Line(0), Column(second_end)));
    }
    let route_start = 1;
    let route_end = route_start + "vscode://file/tmp/app/(marketing)/layout.tsx:3".len() - 1;
    for col in [route_start + 15, route_start + 26, route_end] {
        let link = terminal_link_at(&uri_term, Point::new(Line(1), Column(col)), &[]).unwrap();
        assert_eq!(
            link.target,
            file_target("/tmp/app/(marketing)/layout.tsx", Some(3), None)
        );
        assert_eq!(link.start, Point::new(Line(1), Column(route_start)));
        assert_eq!(link.end, Point::new(Line(1), Column(route_end)));
    }
    let bracket_start = "(vscode://file/tmp/app/(marketing)/layout.tsx:3). (".len();
    let bracket_end = bracket_start + "file:///tmp/app/[id]/page.tsx(7)".len() - 1;
    for col in [bracket_start + 18, bracket_end - 1] {
        let link = terminal_link_at(&uri_term, Point::new(Line(1), Column(col)), &[]).unwrap();
        assert_eq!(
            link.target,
            file_target("/tmp/app/[id]/page.tsx", Some(7), None)
        );
        assert_eq!(link.start, Point::new(Line(1), Column(bracket_start)));
        assert_eq!(link.end, Point::new(Line(1), Column(bracket_end)));
    }
    let http_link = terminal_link_at(&uri_term, Point::new(Line(2), Column(10)), &[]).unwrap();
    assert_eq!(
        http_link.target,
        LinkTarget::Url("https://example.com/path".into())
    );

    // An outer HTTP(S) or non-file editor URL owns its entire range even when it carries a nested
    // local `file://` or `<editor>://file/` URI in its query string.
    for outer_url in [
        "https://example.org/open?target=file:///tmp/report.md",
        "cursor://settings/open?target=vscode://file/tmp/report.md",
    ] {
        let nested_term = link_term(120, outer_url.as_bytes());
        let first_half =
            terminal_link_at(&nested_term, Point::new(Line(0), Column(8)), &[]).unwrap();
        let inner_col = outer_url.rfind("://").unwrap() + 4;
        let second_half =
            terminal_link_at(&nested_term, Point::new(Line(0), Column(inner_col)), &[]).unwrap();
        assert_eq!(first_half, second_half, "{outer_url}");
        assert_eq!(
            first_half.target,
            LinkTarget::Url(outer_url.to_owned()),
            "{outer_url}"
        );
        assert_eq!(first_half.start, Point::new(Line(0), Column(0)));
        assert_eq!(
            first_half.end,
            Point::new(Line(0), Column(outer_url.len() - 1))
        );
    }

    // End-to-end in terminal: non-file editor URLs, malformed OSC 8 rejection without label
    // fallback, opaque external OSC 8 schemes, ambiguous `Makefile:12`, and OSC 8 bare paths.
    let temp = tempfile::tempdir().unwrap();
    let root = test_root(&temp);
    std::fs::create_dir_all(root.join("docs")).unwrap();
    let guide = native_path(&root, "docs/guide.md");
    let makefile = root.join("Makefile");
    let report = root.join("report.html");
    std::fs::write(&guide, "# guide\n").unwrap();
    std::fs::write(&makefile, "all:\n").unwrap();
    std::fs::write(&report, "<html/>\n").unwrap();
    #[cfg(not(windows))]
    let single_a = {
        let path = root.join("a");
        std::fs::write(&path, "a\n").unwrap();
        path
    };
    let cwds = [root.as_path()];

    let output = "\
        vscode://vscode-remote/ssh-remote+box/tmp/c.rs \
        \x1b]8;;cursor://settings/editor\x1b\\prefs\x1b]8;;\x1b\\\r\n\
        \x1b]8;;vscode://file/\x1b\\docs/guide.md\x1b]8;;\x1b\\ \
        \x1b]8;;docs/guide.md:4\x1b\\guide\x1b]8;;\x1b\\ \
        \x1b]8;;docs/missing.md\x1b\\docs/guide.md\x1b]8;;\x1b\\\r\n\
        \x1b]8;;urn:123\x1b\\urn\x1b]8;;\x1b\\ \
        \x1b]8;;tel:12345\x1b\\tel\x1b]8;;\x1b\\ \
        \x1b]8;;mailto:user@example.com\x1b\\mail\x1b]8;;\x1b\\ \
        \x1b]8;;scheme:/path\x1b\\opaque\x1b]8;;\x1b\\ \
        \x1b]8;;Makefile:12\x1b\\make\x1b]8;;\x1b\\ \
        \x1b]8;;report.html:12\x1b\\rep\x1b]8;;\x1b\\ \
        \x1b]8;;a:42\x1b\\short\x1b]8;;\x1b\\";
    let term = link_term(120, output.as_bytes());

    let remote_url = terminal_link_at(&term, Point::new(Line(0), Column(5)), &cwds).unwrap();
    assert_eq!(
        remote_url.target,
        LinkTarget::Url("vscode://vscode-remote/ssh-remote+box/tmp/c.rs".into())
    );
    let prefs = terminal_link_at(&term, Point::new(Line(0), Column(48)), &cwds).unwrap();
    assert_eq!(
        prefs.target,
        LinkTarget::Url("cursor://settings/editor".into())
    );

    assert!(
        terminal_link_at(&term, Point::new(Line(1), Column(2)), &cwds).is_none(),
        "malformed OSC 8 vscode://file/ must reject without falling back to label"
    );

    let bare_osc = terminal_link_at(&term, Point::new(Line(1), Column(15)), &cwds).unwrap();
    assert_eq!(
        bare_osc.target,
        LinkTarget::File {
            path: guide,
            line: Some(4),
            column: None,
        }
    );

    assert!(
        terminal_link_at(&term, Point::new(Line(1), Column(22)), &cwds).is_none(),
        "missing OSC 8 bare path must not link or fall back to label"
    );

    // Opaque external schemes stay LinkTarget::Url.
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(1)), &cwds)
            .unwrap()
            .target,
        LinkTarget::Url("urn:123".into())
    );
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(5)), &cwds)
            .unwrap()
            .target,
        LinkTarget::Url("tel:12345".into())
    );
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(9)), &cwds)
            .unwrap()
            .target,
        LinkTarget::Url("mailto:user@example.com".into())
    );
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(15)), &cwds)
            .unwrap()
            .target,
        LinkTarget::Url("scheme:/path".into())
    );
    // Ambiguous `Makefile:12` resolves to a file when present, and falls back to Url when absent.
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(22)), &cwds)
            .unwrap()
            .target,
        LinkTarget::File {
            path: makefile,
            line: Some(12),
            column: None,
        }
    );
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(22)), &[])
            .unwrap()
            .target,
        LinkTarget::Url("Makefile:12".into())
    );
    // Dotted `report.html:12` is a bare path: resolves when present, rejects when missing.
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(27)), &cwds)
            .unwrap()
            .target,
        LinkTarget::File {
            path: report,
            line: Some(12),
            column: None,
        }
    );
    assert!(terminal_link_at(&term, Point::new(Line(2), Column(27)), &[]).is_none());
    #[cfg(not(windows))]
    assert_eq!(
        terminal_link_at(&term, Point::new(Line(2), Column(31)), &cwds)
            .unwrap()
            .target,
        LinkTarget::File {
            path: single_a,
            line: Some(42),
            column: None,
        }
    );
    #[cfg(windows)]
    assert!(terminal_link_at(&term, Point::new(Line(2), Column(31)), &cwds).is_none());
}

#[test]
fn terminal_url_stops_at_cjk_fullwidth_typographic_and_box_punctuation() {
    // Exact #1544 repro: Chinese prose and fullwidth punctuation before and after a URL.
    let repro = "需要你手动贴：https://github.com/o3ku/SongBird/issues/new，标题建议：";
    let repro_url = "https://github.com/o3ku/SongBird/issues/new";
    let repro_term = link_term(120, repro.as_bytes());
    let repro_start = 14; // 7 wide chars before the URL
    let repro_end = repro_start + repro_url.len() - 1; // 56
    let expected = terminal_link_at(&repro_term, Point::new(Line(0), Column(repro_start)), &[])
        .expect("repro URL should match");
    assert_eq!(expected.target, LinkTarget::Url(repro_url.into()));
    assert_eq!(expected.start, Point::new(Line(0), Column(repro_start)));
    assert_eq!(expected.end, Point::new(Line(0), Column(repro_end)));
    for col in [repro_start, repro_start + 20, repro_end] {
        assert_eq!(
            terminal_link_at(&repro_term, Point::new(Line(0), Column(col)), &[]),
            Some(expected.clone()),
            "repro col {col}"
        );
    }
    assert!(!expected.contains(Point::new(Line(0), Column(12))));
    assert!(!expected.contains(Point::new(Line(0), Column(repro_end + 1))));
    for col in [12, 13, 57, 58, 59, 60, 65, 67, 68] {
        assert!(
            terminal_link_at(&repro_term, Point::new(Line(0), Column(col)), &[]).is_none(),
            "repro non-link col {col}"
        );
    }

    // Trailing CJK, fullwidth, halfwidth, and typographic delimiters stop both body and final
    // regex classes whether followed by prose or at end of line.
    let base_url = "https://example.com/a";
    for delim in [
        "，", "。", "、", "：", "；", "！", "？", "—", "…", "～", "｡", "､", "･",
    ] {
        for suffix in ["说明", ""] {
            let line = format!("{base_url}{delim}{suffix}");
            let term = link_term(80, line.as_bytes());
            let link = terminal_link_at(&term, Point::new(Line(0), Column(5)), &[])
                .unwrap_or_else(|| panic!("expected URL in {line:?}"));
            assert_eq!(link.target, LinkTarget::Url(base_url.into()), "{line:?}");
            assert_eq!(link.start, Point::new(Line(0), Column(0)), "{line:?}");
            assert_eq!(
                link.end,
                Point::new(Line(0), Column(base_url.len() - 1)),
                "{line:?}"
            );
            let total_cols = unicode_width::UnicodeWidthStr::width(line.as_str());
            for col in base_url.len()..total_cols {
                assert!(
                    terminal_link_at(&term, Point::new(Line(0), Column(col)), &[]).is_none(),
                    "delimiter/prose col {col} in {line:?}"
                );
            }
        }
    }

    // Paired CJK, fullwidth, halfwidth, typographic, and box-drawing wrappers.
    for (open, close) in [
        ("（", "）"),
        ("【", "】"),
        ("「", "」"),
        ("『", "』"),
        ("《", "》"),
        ("〈", "〉"),
        ("〔", "〕"),
        ("“", "”"),
        ("‘", "’"),
        ("｢", "｣"),
        ("│", "│"),
    ] {
        let line = format!("{open}{base_url}{close}说明");
        let term = link_term(80, line.as_bytes());
        let open_cols = unicode_width::UnicodeWidthStr::width(open);
        let url_end_col = open_cols + base_url.len() - 1;
        let link = terminal_link_at(&term, Point::new(Line(0), Column(open_cols)), &[])
            .unwrap_or_else(|| panic!("expected wrapped URL in {line:?}"));
        assert_eq!(link.target, LinkTarget::Url(base_url.into()), "{line:?}");
        assert_eq!(
            link.start,
            Point::new(Line(0), Column(open_cols)),
            "{line:?}"
        );
        assert_eq!(
            link.end,
            Point::new(Line(0), Column(url_end_col)),
            "{line:?}"
        );
        for col in 0..open_cols {
            assert!(
                terminal_link_at(&term, Point::new(Line(0), Column(col)), &[]).is_none(),
                "opening wrapper col {col} in {line:?}"
            );
        }
        let total_cols = unicode_width::UnicodeWidthStr::width(line.as_str());
        for col in (url_end_col + 1)..total_cols {
            assert!(
                terminal_link_at(&term, Point::new(Line(0), Column(col)), &[]).is_none(),
                "closing wrapper/prose col {col} in {line:?}"
            );
        }
    }

    // Trailing ASCII punctuation before CJK punctuation still backtracks cleanly.
    for (line, ascii_tail_len) in [
        ("https://example.com/a.，说明", 1usize),
        ("https://example.com/a:,?~，说明", 4usize),
        ("https://example.com/a!，说明", 1usize),
    ] {
        let term = link_term(80, line.as_bytes());
        let link = terminal_link_at(&term, Point::new(Line(0), Column(5)), &[]).unwrap();
        assert_eq!(link.target, LinkTarget::Url(base_url.into()), "{line:?}");
        assert_eq!(link.start, Point::new(Line(0), Column(0)), "{line:?}");
        assert_eq!(
            link.end,
            Point::new(Line(0), Column(base_url.len() - 1)),
            "{line:?}"
        );
        let total_cols = unicode_width::UnicodeWidthStr::width(line);
        for col in base_url.len()..(base_url.len() + ascii_tail_len + 2).min(total_cols) {
            assert!(
                terminal_link_at(&term, Point::new(Line(0), Column(col)), &[]).is_none(),
                "trailing punctuation col {col} in {line:?}"
            );
        }
    }

    // Adjacent URLs separated only by CJK punctuation stay distinct.
    let pair = "https://example.com/a，https://example.com/b";
    let pair_term = link_term(80, pair.as_bytes());
    let first = terminal_link_at(&pair_term, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        first.target,
        LinkTarget::Url("https://example.com/a".into())
    );
    assert_eq!(first.start, Point::new(Line(0), Column(0)));
    assert_eq!(first.end, Point::new(Line(0), Column(20)));
    assert!(terminal_link_at(&pair_term, Point::new(Line(0), Column(21)), &[]).is_none());
    assert!(terminal_link_at(&pair_term, Point::new(Line(0), Column(22)), &[]).is_none());
    let second = terminal_link_at(&pair_term, Point::new(Line(0), Column(25)), &[]).unwrap();
    assert_eq!(
        second.target,
        LinkTarget::Url("https://example.com/b".into())
    );
    assert_eq!(second.start, Point::new(Line(0), Column(23)));
    assert_eq!(second.end, Point::new(Line(0), Column(43)));

    // Bare scheme immediately before CJK punctuation produces no link.
    let bare_scheme = link_term(40, "https://，说明".as_bytes());
    for col in 0..14 {
        assert!(terminal_link_at(&bare_scheme, Point::new(Line(0), Column(col)), &[]).is_none());
    }

    // Wrapped underlined URL followed by CJK punctuation stops before the punctuation.
    let wrapped = link_term(
        31,
        "  （\x1b[4;34mhttps://example.com/repo/\x1b[0m\r\n  \x1b[4;34mcommit/abc123\x1b[0m），说明"
            .as_bytes(),
    );
    let top = terminal_link_at(&wrapped, Point::new(Line(0), Column(6)), &[]).unwrap();
    let bottom = terminal_link_at(&wrapped, Point::new(Line(1), Column(4)), &[]).unwrap();
    assert_eq!(top, bottom);
    assert_eq!(
        top.target,
        LinkTarget::Url("https://example.com/repo/commit/abc123".into())
    );
    assert_eq!(top.start, Point::new(Line(0), Column(4)));
    assert_eq!(top.end, Point::new(Line(1), Column(14)));
    assert!(terminal_link_at(&wrapped, Point::new(Line(0), Column(2)), &[]).is_none());
    assert!(terminal_link_at(&wrapped, Point::new(Line(0), Column(3)), &[]).is_none());
    for col in 15..=22 {
        assert!(
            terminal_link_at(&wrapped, Point::new(Line(1), Column(col)), &[]).is_none(),
            "wrapped trailing col {col}"
        );
    }

    // Soft-wrapped URL followed by CJK punctuation stops before the punctuation.
    let soft = link_term(20, "https://example.com/repo/path，说明".as_bytes());
    let soft_top = terminal_link_at(&soft, Point::new(Line(0), Column(5)), &[]).unwrap();
    let soft_bottom = terminal_link_at(&soft, Point::new(Line(1), Column(3)), &[]).unwrap();
    assert_eq!(soft_top, soft_bottom);
    assert_eq!(
        soft_top.target,
        LinkTarget::Url("https://example.com/repo/path".into())
    );
    assert_eq!(soft_top.start, Point::new(Line(0), Column(0)));
    assert_eq!(soft_top.end, Point::new(Line(1), Column(8)));
    for col in 9..=14 {
        assert!(
            terminal_link_at(&soft, Point::new(Line(1), Column(col)), &[]).is_none(),
            "soft-wrapped trailing col {col}"
        );
    }

    // Unchanged ASCII URL cases (mid-URL comma, parens, nested file:// query param).
    let comma = link_term(
        80,
        "https://example.com/a,b https://example.com/a,b，说明".as_bytes(),
    );
    let comma_ascii = terminal_link_at(&comma, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        comma_ascii.target,
        LinkTarget::Url("https://example.com/a,b".into())
    );
    assert_eq!(comma_ascii.end, Point::new(Line(0), Column(22)));
    let comma_cjk = terminal_link_at(&comma, Point::new(Line(0), Column(30)), &[]).unwrap();
    assert_eq!(
        comma_cjk.target,
        LinkTarget::Url("https://example.com/a,b".into())
    );
    assert_eq!(comma_cjk.start, Point::new(Line(0), Column(24)));
    assert_eq!(comma_cjk.end, Point::new(Line(0), Column(46)));
    assert!(terminal_link_at(&comma, Point::new(Line(0), Column(47)), &[]).is_none());

    let paren = link_term(80, b"https://example.com/path(42)");
    let paren_link = terminal_link_at(&paren, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        paren_link.target,
        LinkTarget::Url("https://example.com/path".into())
    );
    assert_eq!(paren_link.end, Point::new(Line(0), Column(23)));

    let nested_url = "https://example.org/open?target=file:///tmp/report.md";
    let nested_line = format!("{nested_url}，说明");
    let nested = link_term(120, nested_line.as_bytes());
    let nested_outer = terminal_link_at(&nested, Point::new(Line(0), Column(8)), &[]).unwrap();
    let nested_inner = terminal_link_at(
        &nested,
        Point::new(Line(0), Column(nested_url.len() - 4)),
        &[],
    )
    .unwrap();
    assert_eq!(nested_outer, nested_inner);
    assert_eq!(nested_outer.target, LinkTarget::Url(nested_url.into()));
    assert_eq!(nested_outer.start, Point::new(Line(0), Column(0)));
    assert_eq!(
        nested_outer.end,
        Point::new(Line(0), Column(nested_url.len() - 1))
    );
    assert!(
        terminal_link_at(&nested, Point::new(Line(0), Column(nested_url.len())), &[]).is_none()
    );
}

#[test]
fn terminal_cjk_iri_and_local_uri_punctuation_boundaries() {
    // CJK-path IRI preserves wide Unicode letters and stops at CJK punctuation, with wide-char
    // hover working on both leading and spacer cells.
    let iri = "https://zh.wikipedia.org/wiki/中文";
    let iri_line = format!("{iri}，详见这里");
    let iri_term = link_term(80, iri_line.as_bytes());
    let expected = terminal_link_at(&iri_term, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(expected.target, LinkTarget::Url(iri.into()));
    assert_eq!(expected.start, Point::new(Line(0), Column(0)));
    // `https://zh.wikipedia.org/wiki/` occupies cols 0..=29; `中` is 30..=31; `文` is 32..=33.
    assert_eq!(expected.end, Point::new(Line(0), Column(32)));
    assert!(expected.contains(Point::new(Line(0), Column(30))));
    assert!(expected.contains(Point::new(Line(0), Column(32))));
    assert!(!expected.contains(Point::new(Line(0), Column(34))));
    for col in [0, 29, 30, 31, 32, 33] {
        assert_eq!(
            terminal_link_at(&iri_term, Point::new(Line(0), Column(col)), &[]),
            Some(expected.clone()),
            "IRI wide-char hover col {col}"
        );
    }
    for col in [34, 35, 36, 37, 40] {
        assert!(
            terminal_link_at(&iri_term, Point::new(Line(0), Column(col)), &[]).is_none(),
            "IRI trailing col {col}"
        );
    }

    // Unicode scripts (Hiragana, Katakana, Hangul, Latin-accented) and fullwidth digits/letters
    // outside the punctuation sub-ranges remain part of the IRI.
    let scripts_iri = "https://example.com/日本語/ひらがな/カタカナ/한글/café/１２３ＡＢＣ";
    let scripts_line = format!("{scripts_iri}，说明");
    let scripts_term = link_term(120, scripts_line.as_bytes());
    let scripts_link =
        terminal_link_at(&scripts_term, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(scripts_link.target, LinkTarget::Url(scripts_iri.into()));
    let comma_col = unicode_width::UnicodeWidthStr::width(scripts_iri);
    assert!(terminal_link_at(&scripts_term, Point::new(Line(0), Column(comma_col)), &[]).is_none());

    // Non-file editor URI and local file/editor URIs with CJK/fullwidth delimiters.
    let editor_non_file = link_term(80, "cursor://settings/editor，说明".as_bytes());
    let editor_link =
        terminal_link_at(&editor_non_file, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        editor_link.target,
        LinkTarget::Url("cursor://settings/editor".into())
    );
    assert_eq!(editor_link.start, Point::new(Line(0), Column(0)));
    assert_eq!(editor_link.end, Point::new(Line(0), Column(23)));
    assert!(terminal_link_at(&editor_non_file, Point::new(Line(0), Column(24)), &[]).is_none());
    assert!(terminal_link_at(&editor_non_file, Point::new(Line(0), Column(26)), &[]).is_none());

    let file_bang = link_term(80, "file:///tmp/a.rs！".as_bytes());
    let file_bang_link = terminal_link_at(&file_bang, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        file_bang_link.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/a.rs"),
            line: None,
            column: None,
        }
    );
    assert_eq!(file_bang_link.start, Point::new(Line(0), Column(0)));
    assert_eq!(file_bang_link.end, Point::new(Line(0), Column(15)));
    assert!(terminal_link_at(&file_bang, Point::new(Line(0), Column(16)), &[]).is_none());
    assert!(terminal_link_at(&file_bang, Point::new(Line(0), Column(17)), &[]).is_none());

    let vscode_q = link_term(80, "vscode://file/tmp/a.rs？".as_bytes());
    let vscode_q_link = terminal_link_at(&vscode_q, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        vscode_q_link.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/a.rs"),
            line: None,
            column: None,
        }
    );
    assert_eq!(vscode_q_link.start, Point::new(Line(0), Column(0)));
    assert_eq!(vscode_q_link.end, Point::new(Line(0), Column(21)));
    assert!(terminal_link_at(&vscode_q, Point::new(Line(0), Column(22)), &[]).is_none());
    assert!(terminal_link_at(&vscode_q, Point::new(Line(0), Column(23)), &[]).is_none());

    let file_cjk = link_term(80, "file:///tmp/计划.md。".as_bytes());
    let file_cjk_link = terminal_link_at(&file_cjk, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        file_cjk_link.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/计划.md"),
            line: None,
            column: None,
        }
    );
    assert_eq!(file_cjk_link.start, Point::new(Line(0), Column(0)));
    // `file:///tmp/` is cols 0..=11; `计` 12..=13; `划` 14..=15; `.md` 16..=18; `。` 19..=20.
    assert_eq!(file_cjk_link.end, Point::new(Line(0), Column(18)));
    for col in [12, 13, 14, 15, 18] {
        assert_eq!(
            terminal_link_at(&file_cjk, Point::new(Line(0), Column(col)), &[]),
            Some(file_cjk_link.clone()),
            "file CJK col {col}"
        );
    }
    assert!(terminal_link_at(&file_cjk, Point::new(Line(0), Column(19)), &[]).is_none());
    assert!(terminal_link_at(&file_cjk, Point::new(Line(0), Column(20)), &[]).is_none());

    let file_book = link_term(80, "《file:///tmp/a.rs.》".as_bytes());
    let file_book_link = terminal_link_at(&file_book, Point::new(Line(0), Column(5)), &[]).unwrap();
    assert_eq!(
        file_book_link.target,
        LinkTarget::File {
            path: PathBuf::from("/tmp/a.rs"),
            line: None,
            column: None,
        }
    );
    assert_eq!(file_book_link.start, Point::new(Line(0), Column(2)));
    assert_eq!(file_book_link.end, Point::new(Line(0), Column(17)));
    for col in [0, 1, 18, 19, 20] {
        assert!(terminal_link_at(&file_book, Point::new(Line(0), Column(col)), &[]).is_none());
    }

    // Spaced plain paths share the same expanded CJK/fullwidth boundary set.
    let temp = tempfile::tempdir().unwrap();
    let root = test_root(&temp);
    let plan_file = native_path(&root, "docs/my plan.md");
    std::fs::create_dir_all(plan_file.parent().unwrap()).unwrap();
    std::fs::write(&plan_file, "# plan\n").unwrap();
    let cwds = [root.as_path()];

    for (line, start_col, excl_cols) in [
        ("查看 docs/my plan.md！", 5usize, vec![20usize, 21]),
        ("《docs/my plan.md》", 2usize, vec![0usize, 1, 17, 18]),
    ] {
        let term = link_term(80, line.as_bytes());
        let link = terminal_link_at(&term, Point::new(Line(0), Column(start_col + 8)), &cwds)
            .unwrap_or_else(|| panic!("expected spaced path in {line:?}"));
        assert_eq!(
            link.target,
            LinkTarget::File {
                path: plan_file.clone(),
                line: None,
                column: None,
            },
            "{line:?}"
        );
        assert_eq!(link.start, Point::new(Line(0), Column(start_col)));
        assert_eq!(
            link.end,
            Point::new(Line(0), Column(start_col + "docs/my plan.md".len() - 1))
        );
        for col in excl_cols {
            assert!(
                terminal_link_at(&term, Point::new(Line(0), Column(col)), &cwds).is_none(),
                "spaced path excluded col {col} in {line:?}"
            );
        }
    }
}

#[test]
fn non_ascii_link_boundary_set_stays_aligned_across_regex_and_predicates() {
    let boundary_re =
        regex::Regex::new(&format!("[{}]", links::NON_ASCII_LINK_BOUNDARY_REGEX_CLASS))
            .expect("valid non-ASCII link boundary regex");
    let mut buf = [0u8; 4];
    for c in ('\u{0000}'..='\u{FFFF}').chain(['😀', '𠀀']) {
        let expected = links::is_non_ascii_link_boundary(c);
        if c.is_ascii() {
            assert!(!expected, "ASCII {c:?} must not be a non-ASCII boundary");
        }
        assert_eq!(
            boundary_re.is_match(c.encode_utf8(&mut buf)),
            expected,
            "regex/predicate mismatch for U+{:04X} ({c:?})",
            c as u32
        );
        if !c.is_ascii() && !c.is_whitespace() {
            assert_eq!(
                links::is_local_uri_terminator(c),
                expected,
                "local URI terminator mismatch for U+{:04X} ({c:?})",
                c as u32
            );
            assert_eq!(
                links::is_spaced_word_delimiter(c),
                expected,
                "spaced word delimiter mismatch for U+{:04X} ({c:?})",
                c as u32
            );
        }
    }
}

#[test]
fn link_probe_budget_caps_lookups_and_extra_root_resolves_via_link_at_with() {
    let temp = tempfile::tempdir().unwrap();
    let spawn_dir = temp.path().join("spawn");
    let extra_dir = temp.path().join("extra");
    std::fs::create_dir_all(&spawn_dir).unwrap();
    std::fs::create_dir_all(extra_dir.join("src")).unwrap();
    let only_in_extra = native_path(&extra_dir, "src/only_extra.rs");
    std::fs::write(&only_in_extra, "fn extra() {}\n").unwrap();

    // 1. Lookup stops at MAX_LINK_PATH_PROBES even when many hard-wrap & spaced candidates fail
    // across 3 distinct roots, and probes in order: single-line, hard-wrap (longest first),
    // spaced readings, then prefix-stripped forms.
    let many_words = format!(
        "{}\r\n{}\r\n{}\r\n{}\r\n{}\r\n{}\r\n{}\r\n{}",
        "@miss/a",
        "miss/b",
        "miss/c",
        "miss/d",
        "miss/e",
        "miss/f",
        "miss/g",
        "./miss/h w1 w2 w3 w4 w5 w6 w7 w8 w9 w10"
    );
    let term = link_term_sized(80, 12, many_words.as_bytes());
    let third_dir = temp.path().join("third");
    let cwds = [
        spawn_dir.as_path(),
        extra_dir.as_path(),
        third_dir.as_path(),
    ];
    let mut probed = Vec::new();
    let res =
        terminal_link_at_with_prober(&term, Point::new(Line(7), Column(2)), &cwds, &mut |path| {
            probed.push(path.to_path_buf());
            false
        });
    assert!(res.is_none());
    assert_eq!(probed.len(), MAX_LINK_PATH_PROBES);
    // Single-line match is probed first (across all 3 roots), followed by longest hard-wrap join,
    // followed by spaced readings before hitting the cap.
    assert_eq!(probed[0], native_path(&spawn_dir, "miss/h"));
    assert_eq!(probed[1], native_path(&extra_dir, "miss/h"));
    assert_eq!(probed[2], native_path(&third_dir, "miss/h"));
    assert_eq!(
        probed[3],
        candidate_paths(
            "@miss/amiss/bmiss/cmiss/dmiss/emiss/fmiss/g./miss/h",
            &[spawn_dir.as_path()],
            None,
            cfg!(windows),
        )[0],
        "expected longest hard-wrap join next"
    );

    // Also verify all 4 stages in order (1: single-line, 2: hard-wrap, 3: spaced, 4: prefix-stripped)
    // within one lookup on a single root.
    let order_term = link_term_sized(80, 8, b"@dir/part1\r\n@dir/part2 word.md");
    let mut order = Vec::new();
    let _ = terminal_link_at_with_prober(
        &order_term,
        Point::new(Line(1), Column(3)),
        &[spawn_dir.as_path()],
        &mut |path| {
            order.push(path.to_path_buf());
            false
        },
    );
    assert_eq!(
        order,
        [
            "@dir/part2",
            "@dir/part1@dir/part2",
            "@dir/part2 word.md",
            "dir/part2",
            "dir/part1@dir/part2",
            "dir/part2 word.md",
        ]
        .map(|rel| native_path(&spawn_dir, rel))
        .to_vec()
    );

    // 2. `TerminalMirror::link_at_with` resolves a path that exists only under `extra_root`.
    let mirror = snapshot_mirror(1, &[b"src/only_extra.rs:3"]);
    assert!(
        mirror.link_at(Point::new(Line(0), Column(4))).is_none(),
        "default link_at has no extra_root"
    );
    let linked = mirror
        .link_at_with(
            Point::new(Line(0), Column(4)),
            &FileLinkContext {
                extra_root: Some(extra_dir),
                wsl: None,
            },
        )
        .expect("resolved under extra_root");
    assert_eq!(
        linked.target,
        LinkTarget::File {
            path: only_in_extra,
            line: Some(3),
            column: None,
        }
    );
}

#[test]
fn selection_copies_tabs_as_spaces_including_across_soft_wraps() {
    use runner_core::protocol::terminal::{TerminalAttachment, TerminalSubscription};
    use runner_core::protocol::{EventSubscription, Request, Response, Transport};
    struct Frames {
        tx: mpsc::Sender<TerminalFrame>,
        rx: mpsc::Receiver<TerminalFrame>,
        cancelled: Arc<AtomicBool>,
    }
    impl TerminalSubscription for Frames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            let frame = self.rx.recv().map_err(|_| ClientError::msg("closed"))?;
            if self.cancelled.load(Ordering::Acquire) {
                return Err(ClientError::msg("cancelled"));
            }
            Ok(frame)
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            let tx = self.tx.clone();
            let cancelled = Arc::clone(&self.cancelled);
            Arc::new(move || {
                cancelled.store(true, Ordering::Release);
                let _ = tx.send(TerminalFrame::Resync);
            })
        }
    }
    struct StaticHost {
        cols: u16,
        rows: u16,
        frames: Mutex<Option<Frames>>,
    }
    impl Transport for StaticHost {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let frames = self.frames.lock().unwrap().take().unwrap();
            Ok(TerminalAttachment {
                subscriber_id: 0,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 0,
                    format: Default::default(),
                    unavailable: false,
                    cols: self.cols,
                    rows: self.rows,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(frames),
            })
        }
    }

    // 1. Plain row with HT copies spaces up to the 8-column tab stop.
    let (tx1, rx1) = mpsc::channel();
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(StaticHost {
            cols: 20,
            rows: 4,
            frames: Mutex::new(Some(Frames {
                tx: tx1.clone(),
                rx: rx1,
                cancelled: Arc::new(AtomicBool::new(false)),
            })),
        })),
        "tab-plain".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    mirror.test_feed(1, b"A\tB");
    mirror.start_selection(
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection(GridPoint::new(Line(0), Column(8)), Side::Right);
    assert_eq!(mirror.selection_text().as_deref(), Some("A       B"));
    drop(tx1);
    mirror.test_stop_frames();

    // 2. Selection spanning a soft wrap after HT preserves spaces to the tab
    //    stop and emits no spurious newline across the wrap boundary.
    let (tx2, rx2) = mpsc::channel();
    let wrapped = TerminalMirror::attach(
        DaemonClient::new(Arc::new(StaticHost {
            cols: 10,
            rows: 4,
            frames: Mutex::new(Some(Frames {
                tx: tx2.clone(),
                rx: rx2,
                cancelled: Arc::new(AtomicBool::new(false)),
            })),
        })),
        "tab-wrap".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    wrapped.test_feed(1, b"A\tBCDE");
    wrapped.start_selection(
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    wrapped.update_selection(GridPoint::new(Line(1), Column(1)), Side::Right);
    assert_eq!(wrapped.selection_text().as_deref(), Some("A       BCDE"));
    drop(tx2);
    wrapped.test_stop_frames();
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    pred()
}

#[test]
fn unavailable_and_corrupt_snapshots_never_blank_a_synced_mirror() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;

    struct PushQueue {
        state: Mutex<(
            Option<SharedFrameSink>,
            std::collections::VecDeque<TerminalFrame>,
        )>,
    }
    impl PushQueue {
        fn new() -> Self {
            Self {
                state: Mutex::new((None, std::collections::VecDeque::new())),
            }
        }
        fn push(&self, frame: TerminalFrame) {
            let ready = {
                let mut guard = self.state.lock().unwrap();
                if let Some(sink) = guard.0.as_ref() {
                    Some((Arc::clone(sink), frame))
                } else {
                    guard.1.push_back(frame);
                    None
                }
            };
            if let Some((sink, frame)) = ready {
                let _ = sink(Some(frame));
            }
        }
        fn has_sink(&self) -> bool {
            self.state.lock().unwrap().0.is_some()
        }
    }
    struct PushFrames(Arc<PushQueue>);
    impl TerminalSubscription for PushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push-only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            let q = Arc::clone(&self.0);
            Arc::new(move || {
                let sink = q.state.lock().unwrap().0.take();
                if let Some(sink) = sink {
                    let _ = sink(None);
                }
            })
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            let sink: SharedFrameSink = Arc::from(sink);
            let pending: Vec<TerminalFrame> = {
                let mut guard = self.0.state.lock().unwrap();
                guard.0 = Some(Arc::clone(&sink));
                guard.1.drain(..).collect()
            };
            for frame in pending {
                if !sink(Some(frame)) {
                    break;
                }
            }
            true
        }
    }

    struct Host;
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    let model = TerminalModel::new(
        Arc::new(Host),
        "unavail".into(),
        20,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    model.feed_output(1, b"KEEPME");
    let good_snap = model.snapshot(1);
    assert!(!good_snap.unavailable);
    assert_eq!(good_snap.format, SnapshotFormat::GhosttyBinary);
    assert_eq!(good_snap.preceding_char, None);

    // Unfinished sequence past the 64 KiB continuation cap marks both snapshot
    // formats unavailable while keeping the model's screen intact.
    model.feed_output(2, b"\x1b]2;");
    model.feed_output(3, &vec![b'x'; 65_537]);
    assert_eq!(model.visible_lines()[0], "KEEPME");
    let unavail_bin = model.snapshot(3);
    assert!(unavail_bin.unavailable);
    assert!(unavail_bin.bytes.is_empty());
    assert!(crate::replay::Terminal::from_snapshot(&unavail_bin).is_err());
    let unavail_vt = model.snapshot_with_history(3, 0);
    assert!(unavail_vt.unavailable);
    assert!(unavail_vt.bytes.is_empty());
    assert!(crate::replay::Terminal::from_snapshot(&unavail_vt).is_err());
    assert!(!model.take_resync_needed());

    // Aborting the oversize OSC with CAN and immediately opening a short
    // partial CSI makes snapshots representable again even though the parser is
    // not at ground at the end of the write.
    model.feed_output(4, b"\x18MORE\x1b[");
    assert!(model.take_resync_needed());
    assert!(!model.take_resync_needed());
    let recovered_snap = model.snapshot(4);
    assert!(!recovered_snap.unavailable);

    // Corrupt binary snapshot on initial attach fails loudly.
    struct SingleSnapTransport(Mutex<Option<TerminalSnapshot>>);
    impl Transport for SingleSnapTransport {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.0.lock().unwrap().take().unwrap(),
                frames: Box::new(PushFrames(Arc::new(PushQueue::new()))),
            })
        }
    }
    let mut corrupt = good_snap.clone();
    corrupt.bytes = b"not-a-valid-snapshot".to_vec();
    assert!(TerminalMirror::attach(
        DaemonClient::new(Arc::new(SingleSnapTransport(Mutex::new(Some(
            corrupt.clone()
        ))))),
        "corrupt-init".into(),
        Arc::new(|| {}),
    )
    .is_err());

    // On resync, an unavailable or corrupt snapshot retains the prior good view
    // and does not advance `last_seq`, then recovers once a valid snapshot arrives.
    struct SequenceTransport {
        snaps: Mutex<std::collections::VecDeque<TerminalSnapshot>>,
        queues: Mutex<Vec<Arc<PushQueue>>>,
    }
    impl Transport for SequenceTransport {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let snap = self.snaps.lock().unwrap().pop_front().unwrap();
            let q = Arc::new(PushQueue::new());
            self.queues.lock().unwrap().push(Arc::clone(&q));
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: snap,
                frames: Box::new(PushFrames(q)),
            })
        }
    }

    let transport = Arc::new(SequenceTransport {
        snaps: Mutex::new(
            vec![good_snap, unavail_bin, corrupt, recovered_snap]
                .into_iter()
                .collect(),
        ),
        queues: Mutex::new(Vec::new()),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(transport.clone()),
        "resync-keep".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _view = mirror.view();
    assert_eq!(mirror.visible_lines()[0], "KEEPME");
    assert_eq!(mirror.output_activity().last_seq, 1);

    // 1. Resync receives unavailable snapshot -> keeps KEEPME and seq=1,
    // and ignores a Resized frame's sequence/dimensions while still applying its
    // controller update.
    assert!(wait_until(Duration::from_secs(2), || {
        transport
            .queues
            .lock()
            .unwrap()
            .first()
            .is_some_and(|q| q.has_sink())
    }));
    transport.queues.lock().unwrap()[0].push(TerminalFrame::Resync);
    assert!(wait_until(Duration::from_secs(2), || {
        transport
            .queues
            .lock()
            .unwrap()
            .get(1)
            .is_some_and(|q| q.has_sink())
    }));
    let browser_controller = TerminalController::Browser {
        channel: 1,
        name: "Phone".into(),
    };
    transport.queues.lock().unwrap()[1].push(TerminalFrame::Resized {
        seq: 5,
        cols: 42,
        rows: 11,
        cell_width: 0,
        cell_height: 0,
        controller: browser_controller.clone(),
    });
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.control().controller == browser_controller
    }));
    assert_eq!(mirror.size(), (20, 4));
    assert_eq!(mirror.visible_lines()[0], "KEEPME");
    assert_eq!(mirror.output_activity().last_seq, 1);

    // 2. Resync receives corrupt binary snapshot -> retains KEEPME at seq=1,
    // ignores normal output and resize frames while awaiting recovery, and
    // automatically recovers via bounded decode retry without an external Resync.
    transport.queues.lock().unwrap()[1].push(TerminalFrame::Resync);
    assert!(wait_until(Duration::from_secs(2), || {
        transport
            .queues
            .lock()
            .unwrap()
            .get(2)
            .is_some_and(|q| q.has_sink())
    }));
    // Send normal output and a resize on the corrupt-step subscription (no manual Resync).
    transport.queues.lock().unwrap()[2].push(TerminalFrame::Resized {
        seq: 6,
        cols: 50,
        rows: 12,
        cell_width: 0,
        cell_height: 0,
        controller: TerminalController::Desktop,
    });
    transport.queues.lock().unwrap()[2].push(TerminalFrame::Output {
        seq: 7,
        bytes: b"IGNORED".to_vec().into(),
    });
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.output_activity().last_seq == 4 && mirror.visible_lines()[0] == "KEEPMEMORE"
    }));
    assert_eq!(mirror.size(), (20, 4));
    // Normal output on the automatically recovered subscription applies cleanly.
    assert!(wait_until(Duration::from_secs(2), || {
        transport
            .queues
            .lock()
            .unwrap()
            .get(3)
            .is_some_and(|q| q.has_sink())
    }));
    transport.queues.lock().unwrap()[3].push(TerminalFrame::Output {
        seq: 5,
        bytes: b"m!".to_vec().into(),
    });
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.output_activity().last_seq == 5 && mirror.visible_lines()[0] == "KEEPMEMORE!"
    }));

    drop(mirror);

    // 3. Fallback recv-based ResizedFrame while awaiting resync likewise keeps
    // last_seq and dimensions intact while applying controller updates.
    {
        struct RecvQueue {
            tx: mpsc::Sender<TerminalFrame>,
            rx: mpsc::Receiver<TerminalFrame>,
            cancelled: Arc<AtomicBool>,
        }
        impl TerminalSubscription for RecvQueue {
            fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
                let frame = self.rx.recv().map_err(|_| ClientError::msg("closed"))?;
                if self.cancelled.load(Ordering::Acquire) {
                    return Err(ClientError::msg("cancelled"));
                }
                Ok(frame)
            }
            fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
                let tx = self.tx.clone();
                let cancelled = Arc::clone(&self.cancelled);
                Arc::new(move || {
                    cancelled.store(true, Ordering::Release);
                    let _ = tx.send(TerminalFrame::Resync);
                })
            }
        }
        struct RecvSeqTransport {
            snaps: Mutex<std::collections::VecDeque<TerminalSnapshot>>,
            senders: Mutex<Vec<mpsc::Sender<TerminalFrame>>>,
        }
        impl Transport for RecvSeqTransport {
            fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
                Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                unreachable!()
            }
            fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
                let snap = self.snaps.lock().unwrap().pop_front().unwrap();
                let (tx, rx) = mpsc::channel();
                self.senders.lock().unwrap().push(tx.clone());
                Ok(TerminalAttachment {
                    subscriber_id: 1,
                    snapshot: snap,
                    frames: Box::new(RecvQueue {
                        tx,
                        rx,
                        cancelled: Arc::new(AtomicBool::new(false)),
                    }),
                })
            }
        }
        let good2 = model.snapshot(1);
        let mut unavail2 = good2.clone();
        unavail2.unavailable = true;
        unavail2.bytes.clear();
        let recv_transport = Arc::new(RecvSeqTransport {
            snaps: Mutex::new(vec![good2, unavail2].into_iter().collect()),
            senders: Mutex::new(Vec::new()),
        });
        let recv_mirror = TerminalMirror::attach(
            DaemonClient::new(recv_transport.clone()),
            "resync-recv-resize".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let _recv_view = recv_mirror.view();
        recv_transport.senders.lock().unwrap()[0]
            .send(TerminalFrame::Resync)
            .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            recv_transport.senders.lock().unwrap().len() >= 2
        }));
        let remote = TerminalController::Browser {
            channel: 2,
            name: "iPad".into(),
        };
        recv_transport.senders.lock().unwrap()[1]
            .send(TerminalFrame::Resized {
                seq: 9,
                cols: 55,
                rows: 15,
                cell_width: 0,
                cell_height: 0,
                controller: remote.clone(),
            })
            .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            recv_mirror.control().controller == remote
        }));
        assert_eq!(recv_mirror.size(), (20, 4));
        assert_eq!(recv_mirror.output_activity().last_seq, 1);
        drop(recv_mirror);
    }

    for worker in model.stop_workers() {
        worker.join().unwrap();
    }
}

#[test]
fn companion_vt_snapshot_preserves_primary_screen_soft_wraps_and_rep_through_mirror() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct NoopFrames;
    impl TerminalSubscription for NoopFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }
    struct SnapTransport(Mutex<Option<TerminalSnapshot>>);
    impl Transport for SnapTransport {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.0.lock().unwrap().take().unwrap(),
                frames: Box::new(NoopFrames),
            })
        }
    }
    struct Host;
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    // 1. Alternate screen active: companion VT snapshot restores BOTH alt screen
    //    and primary screen (including scrollback history) on `TerminalMirror`.
    let model = TerminalModel::new(
        Arc::new(Host),
        "alt-v1".into(),
        20,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    model.feed_output(
        1,
        b"hist0\r\nhist1\r\nhist2\r\nhist3\r\nhist4\r\nKEEPME\x1b[?1049hALT",
    );
    let snap = model.snapshot_with_history(1, 10);
    assert_eq!(snap.format, SnapshotFormat::Vt);
    assert!(!snap.unavailable);
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(SnapTransport(Mutex::new(Some(snap))))),
        "alt-v1-mirror".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    assert_eq!(mirror.visible_lines(), model.visible_lines());
    mirror.test_feed(2, b"\x1b[?1049l");
    model.feed_output(2, b"\x1b[?1049l");
    assert_eq!(mirror.visible_lines(), model.visible_lines());
    assert!(mirror.visible_lines().iter().any(|l| l == "KEEPME"));
    assert_eq!(mirror.scroll_state().history_lines, 2);
    mirror.with_screen(|screen| {
        assert_eq!(screen.view().row_to_string(Line(-2)), "hist0");
        assert_eq!(screen.view().row_to_string(Line(-1)), "hist1");
    });
    drop(mirror);
    for worker in model.stop_workers() {
        worker.join().unwrap();
    }

    // 2. Soft-wrapped primary line reflows identically to host when widened on `TerminalMirror`.
    let model = TerminalModel::new(
        Arc::new(Host),
        "wrap-v1".into(),
        8,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    model.feed_output(1, b"abcdefghijklmnopq");
    let snap = model.snapshot_with_history(1, 0);
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(SnapTransport(Mutex::new(Some(snap))))),
        "wrap-v1-mirror".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    model.resize(20, 4);
    mirror.resize_local(20, 4);
    assert_eq!(mirror.visible_lines(), model.visible_lines());
    assert_eq!(mirror.visible_lines()[0], "abcdefghijklmnopq");
    drop(mirror);
    for worker in model.stop_workers() {
        worker.join().unwrap();
    }

    // 3. Split CSI + REP (`abcccc`) still works through real `TerminalMirror` restore.
    let model = TerminalModel::new(
        Arc::new(Host),
        "rep-v1".into(),
        20,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    model.feed_output(1, b"abc\x1b[3");
    let snap = model.snapshot_with_history(1, 0);
    assert_eq!(snap.preceding_char, Some('c'));
    assert_eq!(snap.unfinished_len, 3);
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(SnapTransport(Mutex::new(Some(snap))))),
        "rep-v1-mirror".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    mirror.test_feed(2, b"b");
    assert_eq!(mirror.visible_lines()[0], "abcccc");
    drop(mirror);
    for worker in model.stop_workers() {
        worker.join().unwrap();
    }
}

#[test]
fn dec_2026_preserves_pre_hold_output_in_same_chunk_and_freezes_resync_while_held() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;

    struct PushQueue {
        state: Mutex<(
            Option<SharedFrameSink>,
            std::collections::VecDeque<TerminalFrame>,
        )>,
    }
    impl PushQueue {
        fn new() -> Self {
            Self {
                state: Mutex::new((None, std::collections::VecDeque::new())),
            }
        }
        fn push(&self, frame: TerminalFrame) {
            let ready = {
                let mut guard = self.state.lock().unwrap();
                if let Some(sink) = guard.0.as_ref() {
                    Some((Arc::clone(sink), frame))
                } else {
                    guard.1.push_back(frame);
                    None
                }
            };
            if let Some((sink, frame)) = ready {
                let _ = sink(Some(frame));
            }
        }
    }
    struct PushFrames(Arc<PushQueue>);
    impl TerminalSubscription for PushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push-only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            let sink: SharedFrameSink = Arc::from(sink);
            let pending: Vec<TerminalFrame> = {
                let mut guard = self.0.state.lock().unwrap();
                guard.0 = Some(Arc::clone(&sink));
                guard.1.drain(..).collect()
            };
            for frame in pending {
                if !sink(Some(frame)) {
                    break;
                }
            }
            true
        }
    }
    struct SequenceTransport {
        snaps: Mutex<std::collections::VecDeque<TerminalSnapshot>>,
        queues: Mutex<Vec<Arc<PushQueue>>>,
    }
    impl Transport for SequenceTransport {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let snap = self.snaps.lock().unwrap().pop_front().unwrap();
            let q = Arc::new(PushQueue::new());
            self.queues.lock().unwrap().push(Arc::clone(&q));
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: snap,
                frames: Box::new(PushFrames(q)),
            })
        }
    }
    struct Host;
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    let model = TerminalModel::new(
        Arc::new(Host),
        "sync-m".into(),
        20,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    let init_snap = model.snapshot(0);
    model.feed_output(1, b"BASE");
    model.feed_output(2, b"VISIBLE\x1b[?2026hHELD");
    let mid_hold_snap = model.snapshot(2);

    let transport = Arc::new(SequenceTransport {
        snaps: Mutex::new(vec![init_snap, mid_hold_snap].into_iter().collect()),
        queues: Mutex::new(Vec::new()),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(transport.clone()),
        "sync-mirror".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _view = mirror.view();

    // 1. Under Decision 18, an unsplit chunk containing a prefix and an open
    //    `CSI ? 2026 h` keeps the pre-chunk published frame ("BASE") frozen
    //    while held (never leaking `HELD`) and publishes the complete frame
    //    ("BASEVISIBLEHELD") once `CSI ? 2026 l` arrives.
    mirror.test_feed(1, b"BASE");
    mirror.test_feed(2, b"VISIBLE\x1b[?2026hHELD");
    assert_eq!(mirror.viewport_snapshot().view().visible_lines()[0], "BASE");
    mirror.test_feed(3, b"\x1b[?2026l");
    assert_eq!(
        mirror.viewport_snapshot().view().visible_lines()[0],
        "BASEVISIBLEHELD"
    );

    // 2. Large (>64 KiB) synchronized update stays frozen on the pre-hold frame
    //    until its end marker arrives.
    let mut big = b"\x1b[?2026h\x1b[2J\x1b[H".to_vec();
    big.extend(std::iter::repeat_n(b'X', 70_000));
    mirror.test_feed(4, &big);
    assert_eq!(
        mirror.viewport_snapshot().view().visible_lines()[0],
        "BASEVISIBLEHELD"
    );
    mirror.test_feed(5, b"\x1b[HAFTERBIG\x1b[?2026l");
    assert!(mirror.viewport_snapshot().view().visible_lines()[0].starts_with("AFTERBIG"));

    // 3. Resync to a snapshot taken mid-DEC-2026 keeps the prior committed
    //    frame frozen instead of exposing `HELD`, then flushes at the deadline.
    transport.queues.lock().unwrap()[0].push(TerminalFrame::Resync);
    assert!(wait_until(Duration::from_secs(2), || {
        transport.queues.lock().unwrap().len() >= 2
    }));
    let before_flush = mirror.viewport_snapshot().view().visible_lines()[0].clone();
    assert!(
        before_flush.starts_with("AFTERBIG"),
        "resync mid-hold exposed torn frame: {before_flush:?}"
    );
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.viewport_snapshot().view().visible_lines()[0] == "BASEVISIBLEHELD"
    }));

    drop(mirror);
    for worker in model.stop_workers() {
        worker.join().unwrap();
    }
}

#[test]
fn post_invalidation_osc_7501_accepts_subsequent_report_in_same_or_split_chunk() {
    struct Host;
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    let cases: &[(&str, &[u8], &[u8])] = &[
        (
            "can-abort",
            b"\x1b]7501;state=working:id=old",
            b"\x18\x1b]7501;state=blocked:id=new\x07",
        ),
        (
            "sub-abort",
            b"\x1b]7501;state=working:id=old",
            b"\x1a\x1b]7501;state=blocked:id=new\x07",
        ),
        (
            "bel-valid-old",
            b"\x1b]7501;state=working:id=old",
            b"\x07\x1b]7501;state=blocked:id=new\x07",
        ),
        (
            "bel-invalid-old",
            b"\x1b]7501;state=bogus:id=old",
            b"\x07\x1b]7501;state=blocked:id=new\x07",
        ),
        (
            "st-valid-old",
            b"\x1b]7501;state=working:id=old",
            b"\x1b\\\x1b]7501;state=blocked:id=new\x07",
        ),
        (
            "esc-starts-next-osc",
            b"\x1b]7501;state=working:id=old",
            b"\x1b]7501;state=blocked:id=new\x07",
        ),
    ];

    for (name, prefix, suffix) in cases {
        // Single-chunk post-invalidation delivery.
        let model = TerminalModel::new(
            Arc::new(Host),
            format!("7501-{name}"),
            40,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        model.feed_output(1, prefix);
        model.invalidate_program_status();
        model.feed_output(2, suffix);
        let statuses = model.take_program_statuses();
        assert_eq!(statuses.len(), 1, "{name} single-chunk");
        assert_eq!(
            statuses[0].1.current.as_ref().map(|r| r.id.as_str()),
            Some("new"),
            "{name} single-chunk"
        );
        for w in model.stop_workers() {
            w.join().unwrap();
        }

        // Every 1-byte split of the post-invalidation suffix yields the exact same result.
        for split in 1..suffix.len() {
            let model = TerminalModel::new(
                Arc::new(Host),
                format!("7501-{name}-{split}"),
                40,
                4,
                ModelOptions::default(),
            )
            .unwrap();
            model.feed_output(1, prefix);
            model.invalidate_program_status();
            model.feed_output(2, &suffix[..split]);
            model.feed_output(3, &suffix[split..]);
            let statuses = model.take_program_statuses();
            assert_eq!(statuses.len(), 1, "{name} split={split}");
            assert_eq!(
                statuses[0].1.current.as_ref().map(|r| r.id.as_str()),
                Some("new"),
                "{name} split={split}"
            );
            for w in model.stop_workers() {
                w.join().unwrap();
            }
        }
    }
}

#[derive(Default)]
struct RecordingHost {
    replies: Mutex<Vec<Vec<u8>>>,
    titles: Mutex<Vec<String>>,
}
impl TerminalHost for RecordingHost {
    fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn write_reply(&self, _: &str, bytes: &[u8]) -> Result<()> {
        self.replies.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn report_input_state(&self, _: &str, _: InputObservation) {}
    fn set_live_title(&self, _: &str, title: &str) -> Result<()> {
        self.titles.lock().unwrap().push(title.to_owned());
        Ok(())
    }
    fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
        Ok(())
    }
    fn is_local_host(&self, _: &str) -> bool {
        true
    }
    fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
}

#[test]
fn palette_reports_track_changes_while_subscribed_and_refresh_default_colors() {
    let host = Arc::new(RecordingHost::default());
    let model = TerminalModel::new(
        host.clone(),
        "palette".into(),
        40,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    let replies = || {
        model.flush_events();
        std::mem::take(&mut *host.replies.lock().unwrap()).concat()
    };

    model.set_palette(palette::CATPPUCCIN_MOCHA);
    assert!(replies().is_empty());
    model.feed_output(1, b"\x1b[?2031h");
    model.set_palette(palette::RUNNER);
    assert_eq!(replies(), b"\x1b[?997;1n");
    model.feed_output(2, b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[?2031$p");
    assert_eq!(
        replies(),
        b"\x1b]10;rgb:dcdc/dcdc/e0e0\x1b\\\x1b]11;rgb:1c1c/1d1d/2323\x1b\\\x1b[?2031;1$y"
    );

    model.set_palette(palette::ROSE_PINE_DAWN);
    assert_eq!(replies(), b"\x1b[?997;2n");
    model.set_palette(palette::CATPPUCCIN_LATTE);
    assert_eq!(replies(), b"\x1b[?997;2n");
    model.set_palette(palette::CATPPUCCIN_LATTE);
    assert!(replies().is_empty());
    model.set_palette(palette::RUNNER);
    assert_eq!(replies(), b"\x1b[?997;1n");
    model.feed_output(3, b"\x1b[?2031l");
    model.set_palette(palette::ROSE_PINE_DAWN);
    assert!(replies().is_empty());
    for worker in model.stop_workers() {
        worker.join().unwrap();
    }
}

#[test]
fn codex_kitty_keyboard_flags_report_disambiguation_only() {
    let host = Arc::new(RecordingHost::default());
    let model =
        TerminalModel::new(host.clone(), "kitty".into(), 40, 4, ModelOptions::default()).unwrap();
    model.feed_output(1, b"\x1b[>7u\x1b[?u\x1b[<u\x1b[>5u\x1b[?u\x1b[<u\x1b[?u");
    model.flush_events();
    assert_eq!(
        host.replies.lock().unwrap().concat(),
        b"\x1b[?1u\x1b[?1u\x1b[?0u"
    );
    for worker in model.stop_workers() {
        worker.join().unwrap();
    }
}

#[test]
fn title_stack_da1_da2_da3_and_kitty_keyboard_bit0_cap_match_contract() {
    let host = Arc::new(RecordingHost::default());
    let model = TerminalModel::new(
        host.clone(),
        "da-title-kitty".into(),
        40,
        4,
        ModelOptions::default(),
    )
    .unwrap();

    // Title push/pop honors xterm 0/2 params and ignores 1 (icon-only).
    model.feed_output(
        1,
        b"\x1b]2;oldtitle\x07\x1b[22;0t\x1b]2;newtitle\x07\x1b[22;1t\x1b[23;1t\x1b[23;0t",
    );
    model.flush_events();
    assert_eq!(model.title(), "oldtitle");
    assert_eq!(
        *host.titles.lock().unwrap(),
        vec![
            "oldtitle".to_owned(),
            "newtitle".to_owned(),
            "oldtitle".to_owned()
        ]
    );

    // DA1, DA2, DA3 each produce exactly one reply from the model.
    model.feed_output(2, b"\x1b[c\x1b[>c\x1b[=c");
    model.flush_events();
    assert_eq!(
        *host.replies.lock().unwrap(),
        vec![
            b"\x1b[?6;22c".to_vec(),
            b"\x1b[>0;2600;1c".to_vec(),
            b"\x1bP!|00000000\x1b\\".to_vec(),
        ]
    );

    // Kitty keyboard bit-0 cap across queries, exported VT snapshots, and stack inspection.
    host.replies.lock().unwrap().clear();
    model.feed_output(3, b"\x1b[>31u\x1b[?u\x1b[>30u\x1b[?u\x1b[<u\x1b[?u");
    model.flush_events();
    assert_eq!(
        *host.replies.lock().unwrap(),
        vec![
            b"\x1b[?1u".to_vec(),
            b"\x1b[?0u".to_vec(),
            b"\x1b[?1u".to_vec()
        ]
    );
    let vt_snap = model.snapshot_with_history(3, 0);
    let vt_text = String::from_utf8_lossy(&vt_snap.bytes);
    assert!(
        !vt_text.contains("\x1b[=31;1u") && !vt_text.contains("\x1b[=30;1u"),
        "companion VT snapshot leaked uncapped Kitty flags: {vt_text:?}"
    );
    assert!(vt_text.contains("\x1b[>1u"));
    model.with_screen(|screen| {
        let state = screen.snapshot_state();
        assert!(
            state.keyboard_mode_stack.iter().all(|&f| f <= 1),
            "uncapped stack: {:?}",
            state.keyboard_mode_stack
        );
    });

    // Mirror emits zero replies for DA1/DA2/DA3.
    let mut replay = crate::replay::Terminal::new(40, 4);
    replay.advance(b"\x1b]2;A\x07\x1b[22;2t\x1b]2;B\x07");
    assert_eq!(replay.snapshot_state().title.as_deref(), Some("B"));
    assert_eq!(replay.snapshot_state().title_stack, vec![Some("A".into())]);
    replay.advance(b"\x1b[23;2t");
    assert_eq!(replay.snapshot_state().title.as_deref(), Some("A"));
    assert!(replay.snapshot_state().title_stack.is_empty());

    for worker in model.stop_workers() {
        worker.join().unwrap();
    }
}

#[test]
fn mirror_push_sink_uses_one_thread_publishes_lazily_and_exits_cleanly_on_drop() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;

    struct PushQueue {
        sink: Mutex<Option<SharedFrameSink>>,
        dropped: Arc<AtomicBool>,
    }
    struct PushFrames(Arc<PushQueue>);
    impl Drop for PushFrames {
        fn drop(&mut self) {
            self.0.dropped.store(true, Ordering::SeqCst);
        }
    }
    impl TerminalSubscription for PushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push-only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            *self.0.sink.lock().unwrap() = Some(Arc::from(sink));
            true
        }
    }
    struct PushTransport {
        queue: Arc<PushQueue>,
    }
    impl Transport for PushTransport {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 0,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 20,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(PushFrames(Arc::clone(&self.queue))),
            })
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let queue = Arc::new(PushQueue {
        sink: Mutex::new(None),
        dropped: Arc::clone(&dropped),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(PushTransport {
            queue: Arc::clone(&queue),
        })),
        "push-one-thread".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    // Push subscription runs on MirrorActor with no fallback FrameWorker thread.
    assert!(mirror.frame_worker.lock().unwrap().is_none());

    // Hidden mirror (`viewers == 0`) marks viewport dirty without calling
    // `RenderState::update` on printable OR cursor/SGR/erase control chunks.
    let updates_after_attach = mirror.test_render_state_updates();
    queue.sink.lock().unwrap().as_ref().unwrap()(Some(TerminalFrame::Output {
        seq: 1,
        bytes: b"HIDDEN_LINE".to_vec().into(),
    }));
    queue.sink.lock().unwrap().as_ref().unwrap()(Some(TerminalFrame::Output {
        seq: 2,
        bytes: b"\x1b[2;5H\x1b[31;1m".to_vec().into(),
    }));
    queue.sink.lock().unwrap().as_ref().unwrap()(Some(TerminalFrame::Output {
        seq: 3,
        bytes: b"\x1b[2J\x1b[1;1H".to_vec().into(),
    }));
    queue.sink.lock().unwrap().as_ref().unwrap()(Some(TerminalFrame::Output {
        seq: 4,
        bytes: b"HIDDEN_AFTER".to_vec().into(),
    }));
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.output_activity().last_seq == 4
    }));
    assert_eq!(
        mirror.test_render_state_updates(),
        updates_after_attach,
        "hidden mirror must not call RenderState::update on printable or control traffic"
    );
    assert_eq!(mirror.output_activity().first_paint_seq, 1);
    assert_eq!(mirror.output_activity().last_paint_seq, 4);
    assert!(mirror.shared.viewport_dirty.load(Ordering::Acquire));

    // Becoming visible (`0 -> 1`) immediately syncs and clears `viewport_dirty`.
    let view = mirror.view();
    assert!(!mirror.shared.viewport_dirty.load(Ordering::Acquire));
    assert_eq!(mirror.test_render_state_updates(), updates_after_attach + 1);
    assert_eq!(
        mirror.viewport_snapshot().view().visible_lines()[0],
        "HIDDEN_AFTER"
    );
    drop(view);

    // Dropping the mirror shuts down the actor thread and drops the subscription cleanly.
    drop(mirror);
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn companion_vt_preserves_saved_cursors_and_kitty_stack_depth_on_both_screens() {
    struct Host;
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    let cases: &[(&str, &[u8], &[u8])] = &[
        (
            "alt-cursor",
            b"PRIMARY\x1b[2;4H\x1b[?1049hALT",
            b"\x1b[?1049lZ",
        ),
        (
            "saved-primary-cursor",
            b"A\x1b[2;4H\x1b7\x1b[4;7HX",
            b"\x1b8Z",
        ),
        (
            "saved-alt-cursor",
            b"PRIMARY\x1b[2;4H\x1b[?1049h\x1b[2;3H\x1b7\x1b[3;4HX",
            b"\x1b8Z",
        ),
        (
            "alt-csi",
            b"PRIMARY\x1b[2;4H\x1b[?1049hALT\x1b[3",
            b"b\x1b[?1049lZ",
        ),
        (
            "alt-osc",
            b"PRIMARY\x1b[2;4H\x1b[?1049hALT\x1b]2;partial",
            b"title\x07\x1b[?1049lZ",
        ),
        (
            "alt-dcs",
            b"PRIMARY\x1b[2;4H\x1b[?1049hALT\x1bPqpartial",
            b"rest\x1b\\\x1b[?1049lZ",
        ),
    ];
    for (name, init, follow) in cases {
        let model = TerminalModel::new(
            Arc::new(Host),
            format!("companion-{name}"),
            8,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        model.feed_output(1, init);
        let vt_snap = model.snapshot_with_history(1, 0);
        assert!(!vt_snap.unavailable, "{name} snapshot unavailable");
        let mut remote = crate::replay::Terminal::from_snapshot(&vt_snap).unwrap();
        assert_eq!(
            remote.screen().visible_lines(),
            model.visible_lines(),
            "{name} pre"
        );
        model.feed_output(2, follow);
        remote.advance(follow);
        assert_eq!(
            remote.screen().visible_lines(),
            model.visible_lines(),
            "{name} post"
        );
        for w in model.stop_workers() {
            w.join().unwrap();
        }
    }

    // Two Kitty bit-0 pushes survive companion attach on both screens: one pop
    // keeps DISAMBIGUATE_ESC_CODES on both host and remote; second pop returns legacy.
    let model = TerminalModel::new(
        Arc::new(Host),
        "companion-kitty-steps".into(),
        20,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    model.feed_output(1, b"\x1b[>31u\x1b[>1u\x1b[?1049h\x1b[>1u\x1b[>1u");
    let vt_snap = model.snapshot_with_history(1, 0);
    let mut remote = crate::replay::Terminal::from_snapshot(&vt_snap).unwrap();
    let expected = [
        (2u64, b"\x1b[<u".as_slice(), true),
        (3, b"\x1b[<u", false),
        (4, b"\x1b[?1049l\x1b[<u", true),
        (5, b"\x1b[<u", false),
    ];
    for (seq, bytes, expect_kitty) in expected {
        model.feed_output(seq, bytes);
        remote.advance(bytes);
        assert_eq!(
            model
                .mode()
                .contains(TerminalModeFlags::DISAMBIGUATE_ESC_CODES),
            expect_kitty,
            "host mode at seq {seq}"
        );
        assert_eq!(
            remote
                .mode()
                .contains(TerminalModeFlags::DISAMBIGUATE_ESC_CODES),
            expect_kitty,
            "remote mode at seq {seq}"
        );
        assert_eq!(
            crate::mappings::encode_key("a", true, false, true, Some("a"), remote.mode()),
            crate::mappings::encode_key("a", true, false, true, Some("a"), model.mode()),
            "key encoding parity at seq {seq}"
        );
    }
    for w in model.stop_workers() {
        w.join().unwrap();
    }
}

#[test]
fn scroll_mark_counts_non_lf_alt_screen_indices_identically_in_one_or_many_writes() {
    let (mirror, _tx, _) = scripted_mirror(false);
    mirror.resize_local(20, 4);
    mirror.test_feed(1, b"\x1b[?1049h\x1b[4;1H");
    let mark = mirror.scroll_mark();
    mirror.test_feed(2, &b"\x1bD".repeat(12));
    assert_eq!(mark.moved_since(mirror.scroll_mark()), Some(12));

    let mark = mirror.scroll_mark();
    for seq in 3..15 {
        mirror.test_feed(seq, b"\x1bD");
    }
    assert_eq!(mark.moved_since(mirror.scroll_mark()), Some(12));

    let mark = mirror.scroll_mark();
    mirror.test_feed(15, &b"\x1bE".repeat(10));
    assert_eq!(mark.moved_since(mirror.scroll_mark()), Some(10));
}

#[test]
fn push_mailbox_bounds_backlog_to_single_resync_and_services_deadlines_under_traffic() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;

    struct PushQueue {
        sink: Mutex<Option<SharedFrameSink>>,
    }
    impl PushQueue {
        fn new() -> Self {
            Self {
                sink: Mutex::new(None),
            }
        }
    }
    struct PushFrames(Arc<PushQueue>);
    impl TerminalSubscription for PushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push-only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            *self.0.sink.lock().unwrap() = Some(Arc::from(sink));
            true
        }
    }
    struct ResyncTransport {
        attaches: AtomicUsize,
        queues: Mutex<Vec<Arc<PushQueue>>>,
    }
    impl Transport for ResyncTransport {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let n = self.attaches.fetch_add(1, Ordering::SeqCst);
            let q = Arc::new(PushQueue::new());
            self.queues.lock().unwrap().push(Arc::clone(&q));
            let (seq, bytes) = if n == 0 {
                (0, Vec::new())
            } else {
                (200, b"RECOVERED_AFTER_FLOOD".to_vec())
            };
            Ok(TerminalAttachment {
                subscriber_id: (n + 1) as u64,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 30,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes,
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(PushFrames(q)),
            })
        }
    }

    let arm_slice_gate = |mirror: &TerminalMirror| -> (mpsc::Receiver<()>, Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gate = Arc::new(Mutex::new(Some((entered_tx, release_rx))));
        mirror.test_set_after_drain_slice(Some(Arc::new(move || {
            if let Some((entered, release)) = gate.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(5));
            }
        })));
        (entered_rx, release_tx)
    };

    let transport = Arc::new(ResyncTransport {
        attaches: AtomicUsize::new(0),
        queues: Mutex::new(Vec::new()),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(transport.clone()),
        "push-bounded".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _view = mirror.view();

    // Freeze `MirrorActor` right after the first slice so > TERMINAL_QUEUE_CAPACITY
    // frames deterministically overflow the bounded push mailbox into a single resync.
    let (entered_rx, release_tx) = arm_slice_gate(&mirror);
    let sink = transport.queues.lock().unwrap()[0]
        .sink
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    assert!(sink(Some(TerminalFrame::Output {
        seq: 1,
        bytes: b"FIRST".to_vec().into(),
    })));
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    let mut overflowed_at = None;
    for seq in 2..=(TERMINAL_QUEUE_CAPACITY as u64 + 16) {
        if !sink(Some(TerminalFrame::Output {
            seq,
            bytes: b"flood".to_vec().into(),
        })) {
            overflowed_at = Some(seq);
            break;
        }
    }
    assert!(
        overflowed_at.is_some(),
        "bounded push mailbox must refuse frames past TERMINAL_QUEUE_CAPACITY"
    );
    mirror.test_set_after_drain_slice(None);
    release_tx.send(()).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.output_activity().last_seq == 200
            && mirror.visible_lines()[0] == "RECOVERED_AFTER_FLOOD"
    }));
    assert_eq!(transport.attaches.load(Ordering::SeqCst), 2);

    // Under sustained output traffic on a held DEC 2026 frame, the hold deadline
    // must flush before draining the remaining queued backlog. Arm Gate 1 BEFORE
    // sending the frame that starts the hold so the actor freezes right after the
    // seq 201 slice and the hold cannot expire before we read its deadline or
    // enqueue the backlog.
    assert!(wait_until(Duration::from_secs(2), || {
        transport
            .queues
            .lock()
            .unwrap()
            .get(1)
            .is_some_and(|q| q.sink.lock().unwrap().is_some())
    }));
    let sink2 = transport.queues.lock().unwrap()[1]
        .sink
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    let (gate1_entered_rx, gate1_release_tx) = arm_slice_gate(&mirror);
    assert!(sink2(Some(TerminalFrame::Output {
        seq: 201,
        bytes: b"\r\n\x1b[?2026hHELD".to_vec().into(),
    })));
    gate1_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert_eq!(mirror.output_activity().last_seq, 201);
    let deadline = mirror
        .sync_state()
        .0
        .expect("hold deadline must be live while actor is frozen at Gate 1");

    const BACKLOG_END: u64 = 240;
    for seq in 202..=BACKLOG_END {
        assert!(sink2(Some(TerminalFrame::Output {
            seq,
            bytes: b".".to_vec().into(),
        })));
    }

    // Wait for the real hold deadline to become overdue while the actor is held
    // at Gate 1 with `seq 202..=240` queued ahead of it.
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        let (_never_tx, wait_rx) = mpsc::channel::<()>();
        let _ = wait_rx.recv_timeout(remaining + Duration::from_millis(5));
    }

    // Arm Gate 2 on the next `drain_mailbox_slice` (after at most one
    // PUSH_DRAIN_SLICE of backlog) and release Gate 1. The actor must flush the
    // expired hold BEFORE draining the backlog, so when Gate 2 catches it
    // mid-backlog, `HELD` is already published and `last_seq < BACKLOG_END`.
    let (gate2_entered_rx, gate2_release_tx) = arm_slice_gate(&mirror);
    gate1_release_tx.send(()).unwrap();
    gate2_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();

    assert!(
        mirror.sync_state().0.is_none(),
        "hold deadline must flush while backlog is still queued"
    );
    assert!(mirror.visible_lines().iter().any(|l| l.contains("HELD")));
    let mid_seq = mirror.output_activity().last_seq;
    assert!(
        mid_seq < BACKLOG_END,
        "expected hold release before backlog drained (last_seq={mid_seq}, end={BACKLOG_END})"
    );

    mirror.test_set_after_drain_slice(None);
    gate2_release_tx.send(()).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.output_activity().last_seq == BACKLOG_END
    }));
    drop(mirror);
}

#[test]
fn scroll_mark_is_split_invariant_across_su_rep_dl_alt_and_zero_scrollback() {
    fn run_split(
        setup: &[u8],
        payload: &[u8],
        split: usize,
        cols: u16,
        rows: u16,
        scrollback: usize,
    ) -> (Option<i32>, Option<i32>) {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.configure(scrollback, CursorShape::Block, false);
        mirror.resize_local(cols, rows);
        if !setup.is_empty() {
            mirror.test_feed(1, setup);
        }
        let start = mirror.scroll_mark();
        mirror.test_feed(2, &payload[..split]);
        let after_first = start.moved_since(mirror.scroll_mark());
        mirror.test_feed(3, &payload[split..]);
        let total = start.moved_since(mirror.scroll_mark());
        (after_first, total)
    }

    // 1. Six `CSI 2 S` on 20×4 alternate screen AND on primary with scrollback=0:
    //    always exactly 12 rows at every byte split offset.
    let six_su2 = b"\x1b[2S".repeat(6);
    for (setup, sb) in [
        (b"\x1b[?1049h\x1b[4;1H".as_slice(), 100usize),
        (b"\x1b[4;1H".as_slice(), 0usize),
    ] {
        for split in 0..=six_su2.len() {
            let (_, total) = run_split(setup, &six_su2, split, 20, 4, sb);
            assert_eq!(total, Some(12), "SU 2 x6 split={split} sb={sb}");
        }
    }

    // 2. `CSI 100 b` (REP) past a 4-row screen (1x = 5 rows, 6x = 30 rows) on
    //    alternate screen and zero-scrollback primary at every byte split offset.
    for (count, expected) in [(1usize, 5i32), (6usize, 30i32)] {
        let rep = b"\x1b[100b".repeat(count);
        for (setup, sb) in [
            (b"\x1b[?1049h\x1b[4;1Hx".as_slice(), 100usize),
            (b"\x1b[4;1Hx".as_slice(), 0usize),
        ] {
            for split in 0..=rep.len() {
                let (_, total) = run_split(setup, &rep, split, 20, 4, sb);
                assert_eq!(
                    total,
                    Some(expected),
                    "REP 100 x{count} split={split} sb={sb}"
                );
            }
        }
    }

    // 3. `DL` (`CSI n M`) at row 0 (top of region) counts exact deleted rows,
    //    while `DL` below row 0 does not move row 0 off the top.
    let dl_mix = b"\x1b[1;1H\x1b[2M\x1b[2;1H\x1b[2M\x1b[1;1H\x1b[1M";
    for (setup, sb) in [
        (b"".as_slice(), 0usize),
        (b"\x1b[?1049h".as_slice(), 100usize),
    ] {
        for split in 0..=dl_mix.len() {
            let (_, total) = run_split(setup, dl_mix, split, 20, 4, sb);
            assert_eq!(total, Some(3), "DL mix split={split} sb={sb}");
        }
    }

    // 4. Temporary alternate-screen excursion is split-invariant at every byte
    //    offset: primary marks are incomparable (`None`) while alternate is
    //    active, and report the exact same surviving primary mark and 5 rows
    //    once the same primary screen returns.
    let prefix = b"\x1b[4;1H\n\n";
    let alt_enter = b"\x1b[?1049h";
    let alt_body = b"\x1b[4;1H\x1b[2S\x1b[2S\x1b[2S";
    let alt_exit = b"\x1b[?1049l";
    let suffix = b"\x1b[4;1H\n\n\n";
    let mut excursion_stream = Vec::new();
    excursion_stream.extend_from_slice(prefix);
    excursion_stream.extend_from_slice(alt_enter);
    excursion_stream.extend_from_slice(alt_body);
    excursion_stream.extend_from_slice(alt_exit);
    excursion_stream.extend_from_slice(suffix);
    let alt_active_start = prefix.len() + alt_enter.len();
    let alt_active_end = alt_active_start + alt_body.len() + alt_exit.len();
    for sb in [0usize, 100] {
        // Whole stream in one write: 2 + 3 = 5 primary rows; 6 alt rows excluded.
        let (_, total) = run_split(b"", &excursion_stream, 0, 20, 4, sb);
        assert_eq!(total, Some(5), "alt excursion whole sb={sb}");
        for split in 0..=excursion_stream.len() {
            let (after_first, total) = run_split(b"", &excursion_stream, split, 20, 4, sb);
            if split >= alt_active_start && split < alt_active_end {
                assert_eq!(
                    after_first, None,
                    "primary mark must be incomparable while alternate is active (split={split}, sb={sb})"
                );
            }
            assert_eq!(
                total,
                Some(5),
                "surviving primary mark must be split-invariant at split={split} sb={sb}"
            );
        }
        // Ending on alternate screen keeps primary marks incomparable.
        let (_, end_alt) = run_split(b"", b"\x1b[4;1H\n\x1b[?1049h\x1b[2S", 0, 20, 4, sb);
        assert_eq!(end_alt, None, "end on alt sb={sb}");
    }

    // 4b. A held primary viewport stays pinned by the exact same 5 rows across
    //     a temporary alternate-screen excursion at every byte split offset.
    for split in 0..=excursion_stream.len() {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.configure(100, CursorShape::Block, false);
        mirror.resize_local(20, 4);
        let _hold = mirror.hold_viewport();
        let origin = mirror.scroll_mark();
        mirror.test_feed(1, &excursion_stream[..split]);
        mirror.test_feed(2, &excursion_stream[split..]);
        assert_eq!(
            origin.moved_since(mirror.scroll_mark()),
            Some(5),
            "held excursion scroll mark mismatch at split={split}"
        );
        assert_eq!(
            mirror.display_offset(),
            5,
            "held primary viewport offset mismatch at split={split}"
        );
    }

    // 5. Physical screen reset / replacement (`RIS`, ESC c) starts a fresh
    //    generation for both primary and a freshly reallocated alternate screen
    //    rather than subtracting unrelated counters.
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(20, 4);
        mirror.test_feed(1, b"\x1b[4;1H\n\n");
        let pri_before_ris = mirror.scroll_mark();
        mirror.test_feed(2, b"\x1b[?1049h\x1b[2S");
        let alt_before_ris = mirror.scroll_mark();
        assert_eq!(pri_before_ris.moved_since(alt_before_ris), None);

        // Single write: RIS destroys alternate and resets primary, then enters a
        // brand-new alternate screen whose native counter starts at 0.
        mirror.test_feed(3, b"\x1bc\x1b[?1049h");
        let alt_after_ris = mirror.scroll_mark();
        assert_eq!(
            alt_before_ris.moved_since(alt_after_ris),
            None,
            "replaced alternate screen must get a new epoch instead of subtracting 0 - 2"
        );
        assert_eq!(alt_after_ris.lines, 0);
        mirror.test_feed(4, b"\x1b[2S");
        assert_eq!(alt_after_ris.moved_since(mirror.scroll_mark()), Some(2));

        // Returning to the reset primary screen also has a new epoch relative
        // to the pre-RIS primary mark.
        mirror.test_feed(5, b"\x1b[?1049l");
        let pri_after_ris = mirror.scroll_mark();
        assert_eq!(pri_before_ris.moved_since(pri_after_ris), None);
        mirror.test_feed(6, b"\x1b[4;1H\n\n\n");
        assert_eq!(pri_after_ris.moved_since(mirror.scroll_mark()), Some(3));
    }
}

#[test]
fn companion_vt_preserves_saved_pending_wrap_charsets_overline_and_primary_origin() {
    struct Host;
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    let cases: &[(&str, &[u8], &[u8])] = &[
        ("saved-wrap", b"12345678\x1b7\x1b[3;2H", b"\x1b8Z"),
        (
            "saved-wide-wrap",
            b"123456\xe7\x95\x8c\x1b7\x1b[3;2H",
            b"\x1b8Z",
        ),
        (
            "saved-wrap-alt",
            b"\x1b[?1049h12345678\x1b7\x1b[3;2H",
            b"\x1b8Z",
        ),
        (
            "cursor-wrap-park",
            b"12345678\x1b[?1049hALT",
            b"\x1b[?1049lZ",
        ),
        (
            "cursor-wrap-park-irm",
            b"12345678\x1b[?1049hALT\x1b[4h",
            b"\x1b[2;2HX",
        ),
        (
            "primary-origin-after-alt",
            b"1234\x1b[2;3r\x1b[?6h\x1b[2;3H\x1b[?1049hALT",
            b"\x1b[?1049lZ",
        ),
        (
            "primary-origin-changed-while-alt",
            b"AB\x1b[1;2r\x1b[?6h\x1b[1;1H\x1b[?1049hALT\x1b[3;4r",
            b"\x1b[?1049lZ",
        ),
        (
            "saved-origin-margins-changed-primary",
            b"AB\x1b[1;2r\x1b[?6h\x1b[1;1H\x1b7\x1b[3;4r",
            b"\x1b8Z",
        ),
        (
            "saved-link",
            b"12345678\x1b7\x1b[2;1H\x1b]8;id=after;https://example.org/a\x1b\\",
            b"L\x1b8Z",
        ),
        (
            "saved-bg",
            b"\x1b[42m12345678\x1b7\x1b[2;1H\x1b[0m",
            b"\x1b8Z",
        ),
        (
            "saved-empty-bg",
            b"\x1b[42m12345678\x1b7\x1b[1;8H\x1b[X\x1b[2;1H",
            b"\x1b8Z",
        ),
        (
            "saved-protected",
            b"\x1b[1\"q12345678\x1b7\x1b[2;1H\x1b[0\"q",
            b"\x1b8Z",
        ),
        ("saved-DEC-line", b"\x1b(0\x1b7\x1b(B", b"\x1b8qx"),
        ("saved-ascii", b"\x1b(B\x1b7\x1b(0", b"\x1b8qx"),
        ("active-DEC", b"\x1b7\x1b(0", b"qx"),
        ("saved-british", b"\x1b(A\x1b7\x1b(B", b"\x1b8#"),
    ];

    for &(name, init, follow) in cases {
        let model =
            TerminalModel::new(Arc::new(Host), name.into(), 8, 4, ModelOptions::default()).unwrap();
        model.feed_output(1, init);
        let bin_snap = model.snapshot(1);
        let vt_snap = model.snapshot_with_history(1, 0);
        let mut reference = crate::replay::Terminal::from_snapshot(&bin_snap).unwrap();
        let mut remote = crate::replay::Terminal::from_snapshot(&vt_snap).unwrap();
        assert_eq!(
            remote.snapshot_state().active_grid.rows,
            reference.snapshot_state().active_grid.rows,
            "{name}: pre-follow cell attributes mismatch"
        );
        if name == "cursor-wrap-park" || name == "cursor-wrap-park-irm" {
            let first = GridPoint::new(Line(0), Column(0));
            let last = GridPoint::new(Line(1), Column(2));
            assert_eq!(
                remote.bounds_to_string(first, last),
                reference.bounds_to_string(first, last),
                "{name}: pre-follow copy parity across blank soft wrap"
            );
            assert_eq!(remote.bounds_to_string(first, last), "        ALT");
        }
        assert_eq!(
            remote.screen().visible_lines(),
            model.visible_lines(),
            "{name}: pre-follow lines mismatch"
        );
        model.feed_output(2, follow);
        reference.advance(follow);
        remote.advance(follow);
        assert_eq!(
            remote.screen().visible_lines(),
            model.visible_lines(),
            "{name}: post-follow lines mismatch"
        );
        if name == "cursor-wrap-park-irm" {
            assert_eq!(
                remote.screen().visible_lines(),
                vec!["", "AXLT", "", ""],
                "IRM must remain active so mid-row insertion shifts existing cells"
            );
        }
        assert_eq!(
            remote.snapshot_state().active_grid.rows,
            reference.snapshot_state().active_grid.rows,
            "{name}: post-follow cell attributes mismatch"
        );
        for w in model.stop_workers() {
            w.join().unwrap();
        }
    }

    // Verify protected cell bit survives pending-wrap replay independently of active DECSCA.
    {
        let model = TerminalModel::new(
            Arc::new(Host),
            "saved-protected-bit".into(),
            8,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        model.feed_output(1, b"\x1b[1\"q12345678\x1b7\x1b[2;1H\x1b[0\"q");
        let vt_snap = model.snapshot_with_history(1, 0);
        let mut remote_vt = crate::vt::Terminal::new(&crate::vt::TerminalConfig {
            cols: 8,
            rows: 4,
            ..crate::vt::TerminalConfig::default()
        })
        .unwrap();
        remote_vt.vt_write(&vt_snap.bytes);
        let cell = remote_vt
            .grid_ref(crate::vt::GridPointTag::Active, 7, 0)
            .unwrap()
            .cell()
            .unwrap();
        assert!(
            cell.protected,
            "margin cell must retain its DECSCA protected bit after pending-wrap replay"
        );
        // Active DECSCA remains unprotected (`0"q`) for subsequent writes before DECRC.
        remote_vt.vt_write(b"U");
        let active_cell = remote_vt
            .grid_ref(crate::vt::GridPointTag::Active, 0, 1)
            .unwrap()
            .cell()
            .unwrap();
        assert!(!active_cell.protected);
        for w in model.stop_workers() {
            w.join().unwrap();
        }
    }

    // Verify SGR 53 (OVERLINE) round-trips on both saved and active pens.
    let model = TerminalModel::new(
        Arc::new(Host),
        "overline-pen".into(),
        8,
        4,
        ModelOptions::default(),
    )
    .unwrap();
    model.feed_output(1, b"\x1b[53m\x1b7\x1b[0m\x1b[53mA");
    let vt_snap = model.snapshot_with_history(1, 0);
    let mut remote_vt = crate::vt::Terminal::new(&crate::vt::TerminalConfig {
        cols: 8,
        rows: 4,
        ..crate::vt::TerminalConfig::default()
    })
    .unwrap();
    remote_vt.vt_write(&vt_snap.bytes);
    assert_ne!(
        remote_vt.cursor_sgr_style().flags & crate::vt::STYLE_FLAG_OVERLINE,
        0,
        "active overline pen should round-trip through companion VT snapshot"
    );
    remote_vt.vt_write(b"\x1b[0m\x1b8");
    assert_ne!(
        remote_vt.cursor_sgr_style().flags & crate::vt::STYLE_FLAG_OVERLINE,
        0,
        "saved overline pen should round-trip through companion VT snapshot"
    );
    for w in model.stop_workers() {
        w.join().unwrap();
    }
}

#[test]
fn recv_based_mirror_drop_cancels_idle_reader_and_avoids_self_join_deadlock() {
    use runner_core::protocol::terminal::{
        TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct BlockingRecvFrames {
        rx: mpsc::Receiver<std::result::Result<TerminalFrame, ClientError>>,
        tx: mpsc::Sender<std::result::Result<TerminalFrame, ClientError>>,
        cancels: Arc<AtomicUsize>,
        entered: mpsc::Sender<()>,
        exited: Arc<AtomicBool>,
    }
    impl Drop for BlockingRecvFrames {
        fn drop(&mut self) {
            self.exited.store(true, Ordering::SeqCst);
        }
    }
    impl TerminalSubscription for BlockingRecvFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            let _ = self.entered.send(());
            self.rx
                .recv()
                .unwrap_or_else(|_| Err(ClientError::msg("closed")))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            let tx = self.tx.clone();
            let cancels = Arc::clone(&self.cancels);
            Arc::new(move || {
                cancels.fetch_add(1, Ordering::SeqCst);
                let _ = tx.send(Err(ClientError::msg("cancelled")));
            })
        }
    }
    struct RecvTransport {
        frames: Mutex<Option<BlockingRecvFrames>>,
        on_metadata: Mutex<Option<Box<dyn FnMut() + Send>>>,
    }
    impl Transport for RecvTransport {
        fn call(&self, _: Request) -> std::result::Result<Response, ClientError> {
            if let Some(cb) = self.on_metadata.lock().unwrap().as_mut() {
                cb();
            }
            Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 0,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 20,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(self.frames.lock().unwrap().take().unwrap()),
            })
        }
    }

    // 1. Idle drop cancels a blocked recv-based reader and joins it cleanly.
    let (tx, rx) = mpsc::channel();
    let (entered_tx, entered_rx) = mpsc::channel();
    let cancels = Arc::new(AtomicUsize::new(0));
    let exited = Arc::new(AtomicBool::new(false));
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(RecvTransport {
            frames: Mutex::new(Some(BlockingRecvFrames {
                rx,
                tx,
                cancels: Arc::clone(&cancels),
                entered: entered_tx,
                exited: Arc::clone(&exited),
            })),
            on_metadata: Mutex::new(None),
        })),
        "recv-idle-drop".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(mirror);
    assert_eq!(cancels.load(Ordering::SeqCst), 1);
    assert!(exited.load(Ordering::SeqCst));

    // 2. Dropping the final Arc on the reader thread itself does not self-join deadlock.
    let (tx, rx) = mpsc::channel();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (meta_entered_tx, meta_entered_rx) = mpsc::channel();
    let (meta_release_tx, meta_release_rx) = mpsc::channel();
    let transport = Arc::new(RecvTransport {
        frames: Mutex::new(Some(BlockingRecvFrames {
            rx,
            tx: tx.clone(),
            cancels: Arc::default(),
            entered: entered_tx,
            exited: Arc::default(),
        })),
        on_metadata: Mutex::new(None),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(transport.clone()),
        "recv-self-drop".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    *transport.on_metadata.lock().unwrap() = Some(Box::new(move || {
        let _ = meta_entered_tx.send(());
        let _ = meta_release_rx.recv_timeout(Duration::from_secs(5));
    }));
    let (next_tx, next_rx) = mpsc::channel();
    let cancels = Arc::new(AtomicUsize::new(0));
    let exited = Arc::new(AtomicBool::new(false));
    *transport.frames.lock().unwrap() = Some(BlockingRecvFrames {
        rx: next_rx,
        tx: next_tx,
        cancels: cancels.clone(),
        entered: mpsc::channel().0,
        exited: exited.clone(),
    });
    tx.send(Ok(TerminalFrame::Resync)).unwrap();
    meta_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    // Release external Arc while reader thread holds the only remaining Arc.
    drop(mirror);
    meta_release_tx.send(()).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        exited.load(Ordering::SeqCst)
    }));
    assert_eq!(cancels.load(Ordering::SeqCst), 1);
}

#[test]
fn tracked_grid_ref_anchors_drag_selection_viewport_and_native_find_across_scroll_reflow_and_ris() {
    use crate::terminal::find::{FindAction, FindQuery};
    use crate::types::SelectionKind;

    let (mirror, _tx, _) = scripted_mirror(false);
    mirror.configure(500, CursorShape::Block, false);
    mirror.resize_local(20, 6);
    let _view = mirror.view();

    // 1. Selection drag anchor tracks scrollback via `TrackedGridRef` while output streams.
    let initial: String = (0..12).map(|i| format!("line-{i:02} alpha\r\n")).collect();
    mirror.test_feed(1, initial.as_bytes());
    let before_lines = mirror.visible_lines();
    assert!(before_lines[0].starts_with("line-07"), "{before_lines:?}");
    mirror.start_selection(
        SelectionKind::Simple,
        Point::new(Line(0), Column(0)),
        Side::Left,
    );
    // Scroll 4 more lines during an active drag; `anchor_ref` moves to Line(-4).
    mirror.test_feed(
        2,
        b"line-12 beta\r\nline-13 beta\r\nline-14 beta\r\nline-15 beta\r\n",
    );
    assert!(mirror.update_selection(Point::new(Line(0), Column(6)), Side::Right));
    let dragged = mirror.selection_text().expect("dragged selection text");
    assert!(
        dragged.starts_with("line-07"),
        "TrackedGridRef drag anchor should keep original start cell across scrollback: {dragged:?}"
    );
    assert!(dragged.contains("line-11"), "{dragged:?}");
    assert!(mirror.clear_selection());

    // 2. Viewport `GridAnchor` restores the exact scrolled line across output, reflow, and eviction.
    mirror.scroll_to_display_offset(6);
    let pinned_top_before = mirror.viewport_snapshot().view().row_to_string(Line(-6));
    let viewport_anchor = mirror.track_viewport_top().expect("viewport anchor");
    mirror.scroll_to_bottom();
    mirror.test_feed(3, b"extra-1\r\nextra-2\r\nextra-3\r\nextra-4\r\n");
    mirror.restore_viewport_anchor(&viewport_anchor);
    let offset_after_output = mirror.scroll_state().display_offset;
    assert_eq!(offset_after_output, 10);
    assert_eq!(
        mirror
            .viewport_snapshot()
            .view()
            .row_to_string(Line(-(offset_after_output as i32))),
        pinned_top_before
    );

    // 3. Native `GhosttySearch` + `MatchAnchor` track a wrapped match across scrollback and reflow.
    mirror.scroll_to_bottom();
    mirror.test_feed(
        4,
        b"first-target-hit\r\n0123456789abcdef target-wrap-end\r\nplain-row\r\nsecond-target-hit\r\n",
    );
    let query = FindQuery {
        text: "target".into(),
        match_case: false,
        regex: false,
    };
    let found = mirror.find_matches(&query, FindAction::NewQuery);
    assert_eq!(found.count.total, 3);
    assert_eq!(found.count.index, Some(0));
    let first_anchor = found.anchor.expect("match anchor");

    // Step older to the wrapped middle match (`target-wrap-end`).
    let stepped = mirror.find_matches(
        &query,
        FindAction::Step {
            anchor: Some(first_anchor.id()),
            carried: found.current,
            older: true,
        },
    );
    assert_eq!(stepped.count.index, Some(1));
    let middle_anchor = stepped.anchor.expect("middle match anchor");
    let middle_before = stepped.current.expect("middle match");

    // Narrow columns so the wrapped line reflows to a new line/column; `MatchAnchor`
    // follows the reflowed cells directly without `carried`.
    mirror.resize_local(12, 6);
    let reflowed = mirror.find_matches(
        &query,
        FindAction::Refresh {
            anchor: Some(middle_anchor.id()),
            carried: None,
        },
    );
    assert_eq!(reflowed.count.total, 3);
    assert_eq!(reflowed.count.index, Some(1));
    let middle_after = reflowed.current.expect("reflowed middle match");
    let text_after =
        mirror.with_screen(|s| s.bounds_to_string(*middle_after.start(), *middle_after.end()));
    assert_eq!(text_after, "target");
    assert_ne!(
        middle_after.start().column,
        middle_before.start().column,
        "narrowing should have reflowed the wrapped target column"
    );

    // 4. RIS invalidates tracked anchors cleanly without leaking or crashing on restore/drop.
    mirror.test_feed(5, b"\x1bcFresh after RIS\r\n");
    mirror.restore_viewport_anchor(&viewport_anchor);
    assert_eq!(mirror.scroll_state().display_offset, 0);
    drop(viewport_anchor);
    drop(first_anchor);
    drop(middle_anchor);
    mirror.clear_find();

    // 5. `link_at_with` resolves links in the viewport interior (zero-copy `viewport_snapshot`)
    //    and soft-wrapped links crossing the viewport's top edge (bounded `LinkWindow`).
    mirror.resize_local(40, 20);
    let mut url_stream = (0..25)
        .map(|i| format!("pad-{i:02}\r\n"))
        .collect::<String>();
    url_stream.push_str("open https://example.com/wrapped-across-viewport-boundary/path\r\n");
    for i in 0..12 {
        url_stream.push_str(&format!("mid-{i:02}\r\n"));
    }
    url_stream.push_str("visit https://example.com/in-view\r\n");
    for i in 0..8 {
        url_stream.push_str(&format!("tail-{i:02}\r\n"));
    }
    mirror.test_feed(6, url_stream.as_bytes());
    let snap = mirror.viewport_snapshot();
    let in_view_line = (0..snap.view().rows() as i32)
        .map(Line)
        .find(|&line| {
            snap.view()
                .row_to_string(line)
                .contains("https://example.com/in-view")
        })
        .expect("in-view url row");
    assert!(
        in_view_line.0 >= 8,
        "expected in-view URL in viewport interior (line={in_view_line:?})"
    );
    let in_view = mirror
        .link_at(Point::new(in_view_line, Column(10)))
        .expect("interior link via viewport_snapshot");
    assert_eq!(
        in_view.target,
        LinkTarget::Url("https://example.com/in-view".into())
    );
    // Scroll so the second half of the wrapped URL sits on the top visible row while
    // its `https://` prefix sits above the viewport boundary.
    let wrapped_tail_line = mirror.with_screen(|screen| {
        let view = screen.view();
        (view.topmost_line().0..=view.bottommost_line().0)
            .map(Line)
            .find(|&line| view.row_to_string(line).contains("viewport-boundary/path"))
            .expect("wrapped URL continuation row")
    });
    assert!(
        wrapped_tail_line.0 < 0,
        "expected wrapped URL continuation in scrollback (line={wrapped_tail_line:?})"
    );
    mirror.scroll_to_display_offset((-wrapped_tail_line.0) as usize);
    let wrapped = mirror
        .link_at(Point::new(wrapped_tail_line, Column(5)))
        .expect("wrapped link crossing viewport top edge");
    assert_eq!(
        wrapped.target,
        LinkTarget::Url("https://example.com/wrapped-across-viewport-boundary/path".into())
    );
}

#[test]
fn find_parity_overlaps_unicode_deep_navigation_and_unclipped_long_wrapped_links() {
    use crate::terminal::find::{FindAction, FindQuery, MATCH_LIMIT};
    use crate::terminal::LinkLookup;

    let (mirror, _tx, _) = scripted_mirror(false);
    mirror.configure(5_000, CursorShape::Block, false);
    mirror.resize_local(40, 4);
    let _view = mirror.view();

    // 1. Overlaps, Unicode case folding (K, ſ), and combining marks (é) preserve baseline
    //    counts, exact rightmost non-overlapping spans, and newest-first navigation.
    mirror.test_feed(1, "key Key ſk sk e\u{301}x ex\r\naaaaa\r\n".as_bytes());
    for (needle, expected_newest, expected_older) in [
        (
            "key",
            FindMatch::new(
                Point::new(Line(0), Column(4)),
                Point::new(Line(0), Column(6)),
            ),
            FindMatch::new(
                Point::new(Line(0), Column(0)),
                Point::new(Line(0), Column(2)),
            ),
        ),
        (
            "sk",
            FindMatch::new(
                Point::new(Line(0), Column(11)),
                Point::new(Line(0), Column(12)),
            ),
            FindMatch::new(
                Point::new(Line(0), Column(8)),
                Point::new(Line(0), Column(9)),
            ),
        ),
        (
            "ex",
            FindMatch::new(
                Point::new(Line(0), Column(17)),
                Point::new(Line(0), Column(18)),
            ),
            FindMatch::new(
                Point::new(Line(0), Column(14)),
                Point::new(Line(0), Column(15)),
            ),
        ),
        (
            "aa",
            FindMatch::new(
                Point::new(Line(1), Column(3)),
                Point::new(Line(1), Column(4)),
            ),
            FindMatch::new(
                Point::new(Line(1), Column(1)),
                Point::new(Line(1), Column(2)),
            ),
        ),
    ] {
        let query = FindQuery {
            text: needle.into(),
            match_case: false,
            regex: false,
        };
        let first = mirror.find_matches_in_session(1, &query, FindAction::NewQuery);
        assert_eq!(first.count.total, 2, "query={needle}");
        assert!(!first.count.more, "query={needle}");
        assert_eq!(first.count.index, Some(0), "query={needle}");
        assert_eq!(first.current, Some(expected_newest), "query={needle}");
        let snap = mirror.viewport_snapshot();
        assert_eq!(
            snap.find_highlights(1),
            Some([expected_older, expected_newest].as_slice()),
            "published highlights for query={needle}"
        );
        let older = mirror.find_matches_in_session(
            1,
            &query,
            FindAction::Step {
                anchor: first.anchor.as_ref().map(|a| a.id()),
                carried: Some(expected_newest),
                older: true,
            },
        );
        assert_eq!(older.count.index, Some(1), "query={needle}");
        assert_eq!(older.current, Some(expected_older), "query={needle}");
        // Stepping older again wraps back to newest.
        let wrapped = mirror.find_matches_in_session(
            1,
            &query,
            FindAction::Step {
                anchor: older.anchor.as_ref().map(|a| a.id()),
                carried: Some(expected_older),
                older: true,
            },
        );
        assert_eq!(wrapped.current, Some(expected_newest), "query={needle}");
    }
    mirror.clear_find_session(1);

    // 2. Long soft-wrapped URL (> 8 rows) resolves its full unclipped extent, while
    //    blank cells in the top rows with history resolve synchronously without offscreen lookup.
    mirror.test_feed(2, b"\x1bc");
    mirror.resize_local(20, 5);
    let long_url = format!("https://example.org/{}", "a".repeat(210));
    mirror.test_feed(3, long_url.as_bytes());
    let snap = mirror.viewport_snapshot();
    assert_eq!(
        mirror.try_link_at_published(
            &snap,
            Point::new(Line(2), Column(3)),
            &FileLinkContext::default()
        ),
        LinkLookup::NeedsOffscreen
    );
    let resolved = mirror
        .link_at(Point::new(Line(2), Column(3)))
        .expect("full 230-byte wrapped URL");
    assert_eq!(resolved.target, LinkTarget::Url(long_url));
    // Blank row in top visible rows with scrollback resolves synchronously as Ready(None).
    mirror.test_feed(4, b"\r\n\r\n\r\n\r\n\r\n");
    let blank_snap = mirror.viewport_snapshot();
    assert_eq!(
        mirror.try_link_at_published(
            &blank_snap,
            Point::new(Line(0), Column(0)),
            &FileLinkContext::default()
        ),
        LinkLookup::Ready(None)
    );

    // 3. Long soft-wrapped line publishes ONLY viewport-intersecting highlights (100 cells
    //    on 20×5, not all 2,000 offscreen hits), while count still caps at 1,000+.
    mirror.test_feed(5, b"\x1bc");
    mirror.resize_local(20, 5);
    mirror.test_feed(6, "a".repeat(2_000).as_bytes());
    let a_query = FindQuery {
        text: "a".into(),
        match_case: false,
        regex: false,
    };
    let wrapped_a = mirror.find_matches_in_session(2, &a_query, FindAction::NewQuery);
    assert_eq!(wrapped_a.count.total, MATCH_LIMIT);
    assert!(wrapped_a.count.more);
    let wrapped_snap = mirror.viewport_snapshot();
    let published_a = wrapped_snap.find_highlights(2).unwrap_or(&[]);
    assert_eq!(
        published_a.len(),
        100,
        "expected only 100 visible viewport hits, got {}",
        published_a.len()
    );
    assert!(published_a
        .iter()
        .all(|m| m.end.line >= Line(0) && m.start.line <= Line(4)));
    mirror.clear_find_session(2);

    // 4. Deep history (> MATCH_LIMIT matches) caps count at 1,000+ while still stepping
    //    beyond the 1,000th match into older scrollback.
    mirror.test_feed(7, b"\x1bc");
    mirror.resize_local(80, 24);
    let deep = ("a".repeat(60) + "\r\n").repeat(200);
    mirror.test_feed(8, deep.as_bytes());
    let head = mirror.find_matches(&a_query, FindAction::NewQuery);
    assert_eq!(head.count.total, MATCH_LIMIT);
    assert!(head.count.more);
    assert_eq!(head.count.index, Some(0));
    // Jump directly to a match deeper than 1,000 hits and verify stepping older still works.
    let deep_match = FindMatch::new(
        Point::new(Line(-100), Column(10)),
        Point::new(Line(-100), Column(10)),
    );
    let stepped = mirror.find_matches(
        &a_query,
        FindAction::Step {
            anchor: None,
            carried: Some(deep_match),
            older: true,
        },
    );
    assert_eq!(stepped.count.total, MATCH_LIMIT);
    assert!(stepped.count.more);
    assert_eq!(stepped.count.index, None);
    assert_eq!(
        stepped.current,
        Some(FindMatch::new(
            Point::new(Line(-100), Column(9)),
            Point::new(Line(-100), Column(9)),
        ))
    );
    // 5. Regex validity preserves baseline acceptance rules (e.g. Unicode word boundaries
    //    reject as Invalid just like main's hybrid DFA search).
    for invalid in [r"\btest\b", r"\b\w+\b", r"\bÉrr\b", r"t\b"] {
        let query = FindQuery {
            text: invalid.into(),
            match_case: false,
            regex: true,
        };
        assert!(
            matches!(query.pattern(), crate::terminal::find::FindPattern::Invalid),
            "expected Invalid for baseline-unsupported regex {invalid:?}"
        );
    }
}

#[test]
fn held_frame_find_highlights_keep_pre_hold_wrap_context_and_ignore_hidden_post_hold_text() {
    use crate::terminal::find::{FindAction, FindQuery};

    let (mirror, _tx, _) = scripted_mirror(false);
    mirror.configure(500, CursorShape::Block, false);
    mirror.resize_local(8, 3);
    let _view = mirror.view();

    let xxyy = FindQuery {
        text: "XXYY".into(),
        match_case: false,
        regex: false,
    };
    let hidden = FindQuery {
        text: "hidden".into(),
        match_case: false,
        regex: false,
    };

    // Publish pre-hold scrollback + wrapped XXYY + visible XXYY before the hold opens.
    mirror.test_feed(1, b"XXYY\r\naaaaaaXXYYbbbbbb\r\nmid\r\nXXYY");
    let pre_hold = mirror.find_matches_in_session(1, &xxyy, FindAction::NewQuery);
    let expected_visible = [
        FindMatch::new(
            Point::new(Line(-1), Column(6)),
            Point::new(Line(0), Column(1)),
        ),
        FindMatch::new(
            Point::new(Line(2), Column(0)),
            Point::new(Line(2), Column(3)),
        ),
    ];
    assert_eq!(pre_hold.count.total, 3);
    assert_eq!(pre_hold.count.index, Some(0));
    assert_eq!(pre_hold.current, Some(expected_visible[1]));

    // Opening a DEC 2026 hold that clears the screen and writes hidden text
    // keeps the published pre-hold frame and highlights immutable until release.
    mirror.test_feed(2, b"\x1b[?2026h\x1b[2J\x1b[Hhidden");
    assert!(mirror.is_render_held());
    let held_snap = mirror.viewport_snapshot();
    assert_eq!(held_snap.view().row_to_string(Line(0)), "YYbbbbbb");
    assert_eq!(held_snap.view().row_to_string(Line(1)), "mid");
    assert_eq!(held_snap.view().row_to_string(Line(2)), "XXYY");
    assert_eq!(
        held_snap.find_highlights(1),
        Some(expected_visible.as_slice()),
        "held frame must keep pre-hold published highlights with wrap context"
    );

    // Querying or stepping during the hold returns the last published state
    // promptly without touching the live grid and queues the interaction for release.
    let during_hold = mirror.find_matches_in_session(1, &xxyy, FindAction::NewQuery);
    assert_eq!(during_hold.count.total, 3);
    assert_eq!(during_hold.count.index, Some(0));
    assert_eq!(during_hold.current, Some(expected_visible[1]));
    assert_eq!(during_hold.mark, mirror.scroll_mark());
    assert_eq!(
        mirror.viewport_snapshot().find_highlights(1),
        Some(expected_visible.as_slice()),
        "find during hold must keep published pre-hold highlights unchanged"
    );

    // Searching post-hold text in a new session during the hold returns promptly
    // with zero hits and never leaks hidden post-hold text before release.
    let hidden_during_hold = mirror.find_matches_in_session(2, &hidden, FindAction::NewQuery);
    assert_eq!(hidden_during_hold.count.total, 0);
    assert_eq!(hidden_during_hold.current, None);
    assert_eq!(
        mirror.viewport_snapshot().find_highlights(2),
        None,
        "held frame highlights must never leak hidden post-hold text"
    );

    // Releasing the hold publishes the live post-hold frame and executes queued
    // find queries once on the live grid.
    mirror.test_feed(3, b"\x1b[?2026l");
    assert!(!mirror.is_render_held());
    let expected_hidden = FindMatch::new(
        Point::new(Line(0), Column(0)),
        Point::new(Line(0), Column(5)),
    );
    let released = mirror.viewport_snapshot();
    assert_eq!(released.view().row_to_string(Line(0)), "hidden");
    assert_eq!(
        released.find_highlights(2),
        Some([expected_hidden].as_slice())
    );
    let released_find = mirror.find_matches_in_session(
        2,
        &hidden,
        FindAction::Refresh {
            anchor: None,
            carried: None,
        },
    );
    assert_eq!(released_find.count.total, 1);
    assert_eq!(released_find.current, Some(expected_hidden));

    // Local scrolling during a hold stays on the published snapshot while held
    // and applies cleanly upon hold release (Decision 18).
    let (scroll_mirror, _stx, _) = scripted_mirror(false);
    scroll_mirror.configure(500, CursorShape::Block, false);
    scroll_mirror.resize_local(12, 3);
    let _scroll_view = scroll_mirror.view();
    let lines = (0..20)
        .map(|i| format!("row{i:02} needle\r\n"))
        .collect::<String>();
    scroll_mirror.test_feed(1, lines.as_bytes());
    scroll_mirror.test_feed(2, b"\x1b[?2026h\rhidden");
    scroll_mirror.scroll_to_display_offset(8);
    assert_eq!(
        scroll_mirror.scroll_state().display_offset,
        0,
        "published viewport stays frozen while held"
    );
    scroll_mirror.test_feed(3, b"\x1b[?2026l");
    assert_eq!(scroll_mirror.scroll_state().display_offset, 8);
    assert_eq!(
        scroll_mirror
            .viewport_snapshot()
            .view()
            .row_to_string(Line(-8)),
        "row10 needle"
    );

    // A query + step queued during a hold executes once on release, creates a
    // live TrackedGridRef anchor, and survives resize reflow (26 -> 24 columns)
    // retaining the exact same occurrence (index 1).
    let (anchor_mirror, _atx, _) = scripted_mirror(false);
    anchor_mirror.configure(500, CursorShape::Block, false);
    anchor_mirror.resize_local(26, 6);
    let _anchor_view = anchor_mirror.view();
    anchor_mirror.test_feed(1, b"older needle\r\nmiddle needle\r\nlatest needle");
    anchor_mirror.test_feed(2, b"\x1b[?2026h");
    let needle_q = FindQuery {
        text: "needle".into(),
        match_case: false,
        regex: false,
    };
    let queued_first = anchor_mirror.find_matches_in_session(2, &needle_q, FindAction::NewQuery);
    assert_eq!(queued_first.count.total, 0);
    let queued_second = anchor_mirror.find_matches_in_session(
        2,
        &needle_q,
        FindAction::Step {
            anchor: None,
            carried: None,
            older: true,
        },
    );
    assert_eq!(queued_second.count.total, 0);
    assert!(anchor_mirror.is_render_held());

    anchor_mirror.test_feed(3, b"\x1b[?2026l");
    let released_step = anchor_mirror.find_matches_in_session(
        2,
        &needle_q,
        FindAction::Refresh {
            anchor: None,
            carried: None,
        },
    );
    assert_eq!(released_step.count.index, Some(1));
    assert!(
        released_step.anchor.is_some(),
        "released queued step must produce a live tracked anchor"
    );
    anchor_mirror.resize_local(24, 6);
    let carried = released_step
        .mark
        .moved_since(anchor_mirror.scroll_mark())
        .and_then(|moved| {
            released_step
                .current
                .map(|m| crate::terminal::find::shift_match(&m, moved))
        });
    let after = anchor_mirror.find_matches_in_session(
        2,
        &needle_q,
        FindAction::Refresh {
            anchor: released_step.anchor.as_ref().map(|a| a.id()),
            carried,
        },
    );
    assert_eq!(after.count.index, Some(1));
    assert_eq!(after.current, released_step.current);

    // Split `CSI ? 2026 h` and split `CSI ? 2026 l` across chunk boundaries stay
    // held without leaking post-hold bytes and release cleanly on the closing byte.
    let (edge_mirror, _etx, _) = scripted_mirror(false);
    edge_mirror.resize_local(20, 3);
    let _edge_view = edge_mirror.view();
    edge_mirror.test_feed(1, b"PRE\x1b[?202");
    assert_eq!(edge_mirror.sync_state().0, None);
    edge_mirror.test_feed(2, b"6hSPLIT_HELD\x1b[?202");
    assert!(edge_mirror.sync_state().0.is_some());
    assert_eq!(
        edge_mirror
            .viewport_snapshot()
            .view()
            .row_to_string(Line(0)),
        "PRE"
    );
    edge_mirror.test_feed(3, b"6l");
    assert_eq!(edge_mirror.sync_state().0, None);
    assert_eq!(
        edge_mirror
            .viewport_snapshot()
            .view()
            .row_to_string(Line(0)),
        "PRESPLIT_HELD"
    );
}

#[test]
fn dec_2026_grouped_decset_every_split_resize_parity_and_release_query_resolution() {
    use crate::terminal::find::{FindAction, FindQuery};

    struct Host;
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    let secret_q = FindQuery {
        text: "SECRET".into(),
        match_case: false,
        regex: false,
    };

    // 1. Grouped DECSET (`?2026h`, `?25;2026h`, `?02026h`, `?2026;1049h`,
    //    `?1049;2026h`) under Decision 18:
    //    - Split before DECSET publishes "pre" first and freezes "pre" while held.
    //    - Unsplit `pre + begin + SECRET` in one chunk stays on the pre-chunk
    //      published frame ("") while held (never leaking "SECRET").
    //    - After release (`?2026l`), split and unsplit converge to the exact
    //      same final screen and resolve queries queued during the hold.
    for (begin, expected_released) in [
        (b"\x1b[?2026h".as_slice(), "preSECRET"),
        (b"\x1b[?25;2026h", "preSECRET"),
        (b"\x1b[?02026h", "preSECRET"),
        (b"\x1b[?2026;1049h", "   SECRET"),
        (b"\x1b[?1049;2026h", "   SECRET"),
    ] {
        for split in [false, true] {
            let (mirror, _tx, _) = scripted_mirror(false);
            mirror.resize_local(40, 3);
            let _view = mirror.view();
            if split {
                let first = [b"pre".as_slice(), &begin[..begin.len() - 1]].concat();
                let second = [&begin[begin.len() - 1..], b"SECRET"].concat();
                mirror.test_feed(1, &first);
                mirror.test_feed(2, &second);
            } else {
                let chunk = [b"pre".as_slice(), begin, b"SECRET"].concat();
                mirror.test_feed(1, &chunk);
            }
            let expected_held = if split { "pre" } else { "" };
            assert!(
                mirror.sync_state().0.is_some(),
                "expected active render hold for begin={:?} split={split}",
                String::from_utf8_lossy(begin)
            );
            assert_eq!(
                mirror.with_screen(|s| s.view().visible_lines())[0],
                expected_held,
                "held with_screen mismatch for begin={:?} split={split}",
                String::from_utf8_lossy(begin)
            );
            assert_eq!(
                mirror.viewport_snapshot().view().visible_lines()[0],
                expected_held,
                "held viewport mismatch for begin={:?} split={split}",
                String::from_utf8_lossy(begin)
            );
            let secret_held = mirror.find_matches_in_session(2, &secret_q, FindAction::NewQuery);
            assert_eq!(
                secret_held.count.total,
                0,
                "SECRET searchable while held for begin={:?} split={split}",
                String::from_utf8_lossy(begin)
            );
            assert_eq!(mirror.viewport_snapshot().find_highlights(2), None);

            // Releasing the hold publishes the identical final screen for both
            // split and unsplit and resolves the queued SECRET query immediately.
            mirror.test_feed(3, b"\x1b[?2026l");
            assert_eq!(mirror.sync_state().0, None);
            assert_eq!(
                mirror.viewport_snapshot().view().visible_lines()[0],
                expected_released,
                "released viewport mismatch for begin={:?} split={split}",
                String::from_utf8_lossy(begin)
            );
            assert_eq!(
                mirror
                    .viewport_snapshot()
                    .find_highlights(2)
                    .map(|h| h.len()),
                Some(1),
                "query queued during hold must highlight immediately on release"
            );
            let secret_after = mirror.find_matches_in_session(
                2,
                &secret_q,
                FindAction::Refresh {
                    anchor: None,
                    carried: None,
                },
            );
            assert_eq!(secret_after.count.total, 1);
        }
    }

    // 2. Same-cursor overwrite prefix (`abc` + `X\x08` + `?25;2026h` + `SECRET`):
    //    split shows `"abcX"` while held, unsplit shows pre-chunk `"abc"` while
    //    held (Decision 18), and both converge to `"abcSECRET"` on release.
    for split in [false, true] {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"abc");
        if split {
            mirror.test_feed(2, b"X\x08");
            mirror.test_feed(3, b"\x1b[?25;2026hSECRET");
        } else {
            mirror.test_feed(2, b"X\x08\x1b[?25;2026hSECRET");
        }
        assert!(mirror.is_render_held());
        let expected_held = if split { "abcX" } else { "abc" };
        assert_eq!(
            mirror.with_screen(|s| s.view().row_to_string(Line(0))),
            expected_held
        );
        assert_eq!(
            mirror.viewport_snapshot().view().row_to_string(Line(0)),
            expected_held
        );
        mirror.test_feed(4, b"\x1b[?2026l");
        assert!(!mirror.is_render_held());
        assert_eq!(
            mirror.viewport_snapshot().view().row_to_string(Line(0)),
            "abcSECRET"
        );
    }

    // 3. Every byte split of `CSI ? 2026 h` and `CSI ? 2026 l` produces the exact
    //    same frozen pre-hold view and released post-hold view.
    let begin_seq = b"\x1b[?2026h";
    let end_seq = b"\x1b[?2026l";
    for b_split in 1..begin_seq.len() {
        for e_split in 1..end_seq.len() {
            let (mirror, _tx, _) = scripted_mirror(false);
            mirror.resize_local(30, 3);
            let _view = mirror.view();
            let c1 = [b"pre".as_slice(), &begin_seq[..b_split]].concat();
            let c2 = [&begin_seq[b_split..], b"BODY", &end_seq[..e_split]].concat();
            let c3 = &end_seq[e_split..];
            mirror.test_feed(1, &c1);
            assert_eq!(mirror.sync_state().0, None);
            mirror.test_feed(2, &c2);
            assert!(
                mirror.sync_state().0.is_some(),
                "hold missing for b_split={b_split} e_split={e_split}"
            );
            assert_eq!(
                mirror.viewport_snapshot().view().visible_lines()[0],
                "pre",
                "BODY leaked for b_split={b_split} e_split={e_split}"
            );
            mirror.test_feed(3, c3);
            assert_eq!(mirror.sync_state().0, None);
            assert_eq!(
                mirror.viewport_snapshot().view().visible_lines()[0],
                "preBODY",
                "release mismatch for b_split={b_split} e_split={e_split}"
            );
        }
    }

    // 4. Daemon (`TerminalModel`) and mirror (`TerminalMirror`) converge to the
    //    exact same grid when a resize arrives during a DEC 2026 hold.
    let host = TerminalModel::new(
        Arc::new(Host),
        "sync-resize-host".into(),
        12,
        3,
        ModelOptions::default(),
    )
    .unwrap();
    let (mirror, frames, _) = scripted_mirror(false);
    mirror.resize_local(12, 3);
    let _view = mirror.view();
    let bytes = b"S\x1b[?2026h\x1b[1;25HX";
    mirror.test_feed(1, bytes);
    host.feed_output(1, bytes);
    assert!(mirror.is_render_held());
    host.resize(26, 3);
    frames
        .send(Ok(TerminalFrame::Resized {
            seq: 2,
            cols: 26,
            rows: 3,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        }))
        .unwrap();
    assert!(wait_until(Duration::from_secs(2), || mirror.size() == (26, 3)));
    let end = b"\x1b[?2026l";
    mirror.test_feed(3, end);
    host.feed_output(3, end);
    assert_eq!(host.visible_lines()[0].find('X'), Some(11));
    assert_eq!(mirror.visible_lines()[0].find('X'), Some(11));
    assert_eq!(mirror.visible_lines(), host.visible_lines());
    drop(frames);
    mirror.test_stop_frames();
    for worker in host.stop_workers() {
        worker.join().unwrap();
    }
}

#[test]
fn dec_2026_held_column_resize_preserves_frozen_viewport_and_invalidates_stale_queued_selection() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    let (mirror, frames, _) = scripted_mirror(false);
    let _view = mirror.view();
    frames
        .send(Ok(TerminalFrame::Resized {
            seq: 1,
            cols: 16,
            rows: 3,
            cell_width: 10,
            cell_height: 20,
            controller: TerminalController::Desktop,
        }))
        .unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.size() == (16, 3) && mirror.cell_size().is_known()
    }));

    let red = STANDARD.encode([255u8, 0, 0, 255]);
    let blue = STANDARD.encode([0u8, 0, 255, 255]);
    let pre_hold =
        format!("\x1b_Ga=T,f=32,s=1,v=1,i=41,c=1,r=1,C=1,q=2;{red}\x1b\\alpha\r\nbravo\r\ncello");
    mirror.test_feed(2, pre_hold.as_bytes());
    let before = mirror.viewport_snapshot();
    assert_eq!(before.view().visible_lines(), ["alpha", "bravo", "cello"]);
    assert_eq!(
        before
            .image_placements()
            .iter()
            .map(|p| p.image_id)
            .collect::<Vec<_>>(),
        vec![41]
    );

    // Open DEC 2026 hold on a deterministic future clock, scroll live rows up
    // (`alpha` leaves the 3-row viewport so live row 1 is now `cello`), and add
    // an intermediate held Kitty image (`i=42`).
    let t0 = Instant::now() + Duration::from_secs(30);
    let held_chunk =
        format!("\x1b[?2026h\r\ndelta\x1b_Ga=T,f=32,s=1,v=1,i=42,c=1,r=1,C=1,q=2;{blue}\x1b\\");
    mirror.test_feed_at(3, held_chunk.as_bytes(), t0);
    assert!(mirror.is_render_held());

    // Queue a selection targeting the frozen middle row (`bravo`) before the
    // column-only resize widens the grid (`rows_changed == false`).
    mirror.start_selection(
        SelectionKind::Simple,
        Point::new(Line(1), Column(0)),
        Side::Left,
    );
    mirror.update_selection(Point::new(Line(1), Column(4)), Side::Right);

    frames
        .send(Ok(TerminalFrame::Resized {
            seq: 4,
            cols: 17,
            rows: 3,
            cell_width: 10,
            cell_height: 20,
            controller: TerminalController::Desktop,
        }))
        .unwrap();
    assert!(wait_until(Duration::from_secs(2), || mirror.size() == (17, 3)));

    // During the hold after the column resize: hold remains active, frozen text
    // and pre-hold image stay visible with no intermediate held content, and
    // Copy must not resolve the stale pre-resize coordinates onto `cello`.
    assert!(mirror.is_render_held());
    assert!(mirror.sync_state().1 > 0);
    let during = mirror.viewport_snapshot();
    assert_eq!(during.view().visible_lines(), ["alpha", "bravo", "cello"]);
    assert_eq!(
        during
            .image_placements()
            .iter()
            .map(|p| p.image_id)
            .collect::<Vec<_>>(),
        vec![41],
        "frozen viewport must keep only pre-hold image placements until release"
    );
    assert_eq!(
        mirror.selection_text(),
        None,
        "column resize during hold must invalidate unmappable pre-resize queued selection instead of copying `cello`"
    );

    // Releasing the hold publishes the final redraw and held image at 17×3.
    mirror.test_feed_at(5, b"\x1b[?2026l", t0 + Duration::from_millis(10));
    assert!(!mirror.is_render_held());
    let after = mirror.viewport_snapshot();
    assert_eq!(after.view().visible_lines(), ["bravo", "cello", "delta"]);
    assert!(
        after.image_placements().iter().any(|p| p.image_id == 42),
        "held Kitty image must appear once DEC 2026 releases"
    );
    assert_eq!(mirror.selection_text(), None);

    drop(frames);
    mirror.test_stop_frames();
}

#[test]
fn dec_2026_preserves_scrolled_viewport_cached_find_and_anchors_across_ed3_alt_scroll_and_counts_native_updates(
) {
    use crate::terminal::find::{FindAction, FindQuery};

    let q = FindQuery {
        text: "needle".into(),
        match_case: false,
        regex: false,
    };

    // 1. Scrolled back 3 rows into history, then opening a DEC 2026 hold that
    //    clears scrollback (CSI 3 J), enters alt screen (CSI ? 1049 h), or
    //    scrolls active output must keep both the published/inspected scrolled
    //    viewport ("first needle") and last published find count (3 -> 3)
    //    intact until release.
    for (name, post) in [
        ("ED3", b"\x1b[3J".as_slice()),
        ("ALT", b"\x1b[?1049h"),
        ("scroll", b"\r\npost"),
    ] {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(20, 3);
        let _view = mirror.view();
        mirror.test_feed(
            1,
            b"first needle\r\nsecond needle\r\nthird needle\r\nactive A\r\nactive B\r\nactive C",
        );
        mirror.scroll_to_display_offset(3);
        let before_top = mirror.with_screen(|s| {
            let v = s.view();
            v.row_to_string(Line(-(v.display_offset() as i32)))
        });
        assert_eq!(before_top, "first needle");
        let before = mirror.find_matches_in_session(17, &q, FindAction::NewQuery);
        assert_eq!(before.count.total, 3);

        let held_chunk = [b"\x1b[?2026h".as_slice(), post].concat();
        mirror.test_feed(2, &held_chunk);
        assert!(mirror.sync_state().0.is_some(), "{name} should stay held");
        let during = mirror.find_matches_in_session(17, &q, FindAction::NewQuery);
        assert_eq!(
            during.count.total, 3,
            "{name} dropped find count during hold"
        );
        let during_top = mirror.with_screen(|s| {
            let v = s.view();
            v.row_to_string(Line(-(v.display_offset() as i32)))
        });
        assert_eq!(
            during_top, "first needle",
            "{name} moved with_screen top row during hold"
        );
        let painted_top = {
            let snap = mirror.viewport_snapshot();
            let v = snap.view();
            v.row_to_string(Line(-(v.display_offset() as i32)))
        };
        assert_eq!(
            painted_top, "first needle",
            "{name} moved published top row during hold"
        );
        mirror.test_feed(3, b"\x1b[?2026l");
    }

    // 2. Deterministic queued find during hold (Blocker #3):
    //    (a) Uncached NewQuery on a scrolled viewport under ED3 returns promptly
    //        while the hold is still active (never blocking on release), keeps
    //        the pre-release state unchanged, and resolves once on release.
    {
        let (mirror, _frames, _) = scripted_mirror(false);
        mirror.resize_local(20, 3);
        let _view = mirror.view();
        mirror.test_feed(
            1,
            b"hist alpha\r\nhist beta\r\nhist gamma\r\nactive A\r\nactive B\r\nactive C",
        );
        mirror.scroll_to_display_offset(3);
        mirror.test_feed(2, b"\x1b[?2026h\x1b[3J\x1b[Hreleased_token");
        assert!(mirror.is_render_held());

        let q_new = FindQuery {
            text: "released_token".into(),
            match_case: false,
            regex: false,
        };
        let pre_release = mirror.find_matches_in_session(29, &q_new, FindAction::NewQuery);
        // The synchronous round-trip confirmed the actor queued the request
        // while the hold was still open, returning the last published state
        // promptly instead of blocking until release or timeout.
        assert!(
            mirror.is_render_held(),
            "find_matches_in_session must return promptly while hold is still active"
        );
        assert_eq!(pre_release.count.total, 0);
        assert_eq!(pre_release.current, None);
        assert_eq!(mirror.viewport_snapshot().find_highlights(29), None);

        mirror.test_feed(3, b"\x1b[?2026l");
        assert!(!mirror.is_render_held());
        let expected = FindMatch::new(
            Point::new(Line(0), Column(0)),
            Point::new(Line(0), Column(13)),
        );
        assert_eq!(
            mirror.viewport_snapshot().find_highlights(29),
            Some([expected].as_slice()),
            "queued query must publish highlights once at release"
        );
        let released = mirror.find_matches_in_session(
            29,
            &q_new,
            FindAction::Refresh {
                anchor: None,
                carried: None,
            },
        );
        assert_eq!(released.count.total, 1);
        assert_eq!(released.current, Some(expected));
    }

    //    (b) Step during a hold with intact history returns the last published
    //        index (0 -> 0) promptly without recomputing before release, then
    //        advances once on release (0 -> 1).
    {
        let (mirror, _frames, _) = scripted_mirror(false);
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        let key_q = FindQuery {
            text: "key".into(),
            match_case: false,
            regex: false,
        };
        mirror.test_feed(1, b"key1\r\nkey2\r\nkey3");
        let pre = mirror.find_matches_in_session(31, &key_q, FindAction::NewQuery);
        assert_eq!(pre.count.total, 3);
        assert_eq!(pre.count.index, Some(0));

        mirror.test_feed(2, b"\x1b[?2026h");
        assert!(mirror.is_render_held());
        let during_step = mirror.find_matches_in_session(
            31,
            &key_q,
            FindAction::Step {
                older: true,
                carried: pre.current,
                anchor: pre.anchor.as_ref().map(|a| a.id()),
            },
        );
        assert!(mirror.is_render_held());
        assert_eq!(
            during_step.count.index,
            Some(0),
            "Step during hold must return last published index before release"
        );
        assert_eq!(during_step.current, pre.current);

        mirror.test_feed(3, b"\x1b[?2026l");
        let after_release = mirror.find_matches_in_session(
            31,
            &key_q,
            FindAction::Refresh {
                anchor: during_step.anchor.as_ref().map(|a| a.id()),
                carried: during_step.current,
            },
        );
        assert_eq!(after_release.count.total, 3);
        assert_eq!(after_release.count.index, Some(1));
        assert_eq!(
            after_release.current,
            Some(FindMatch::new(
                Point::new(Line(1), Column(0)),
                Point::new(Line(1), Column(2)),
            ))
        );
    }

    // 3. Refreshing an existing selected match during a hold that scrolls live
    //    output must stay in published pre-hold coordinates (row 2, index 1),
    //    never resolving the live shifted TrackedGridRef while held, then follow
    //    "two  needle" to live row 1 after release.
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(28, 4);
        let _view = mirror.view();
        mirror.test_feed(
            1,
            b"zero needle\r\none  needle\r\ntwo  needle\r\nlast needle",
        );
        let newest = mirror.find_matches_in_session(33, &q, FindAction::NewQuery);
        let selected = mirror.find_matches_in_session(
            33,
            &q,
            FindAction::Step {
                older: true,
                anchor: newest.anchor.as_ref().map(|a| a.id()),
                carried: newest.current,
            },
        );
        assert_eq!(selected.count.index, Some(1));
        assert_eq!(
            selected.current,
            Some(FindMatch::new(
                Point::new(Line(2), Column(5)),
                Point::new(Line(2), Column(10)),
            ))
        );

        mirror.test_feed(2, b"\x1b[?2026h\r\nafter");
        for carried in [selected.current, None] {
            let during = mirror.find_matches_in_session(
                33,
                &q,
                FindAction::Refresh {
                    anchor: selected.anchor.as_ref().map(|a| a.id()),
                    carried,
                },
            );
            assert_eq!(during.count.index, Some(1));
            assert_eq!(during.current, selected.current);
        }

        mirror.test_feed(3, b"\x1b[?2026l");
        let after = mirror.find_matches_in_session(
            33,
            &q,
            FindAction::Refresh {
                anchor: selected.anchor.as_ref().map(|a| a.id()),
                carried: None,
            },
        );
        assert_eq!(after.count.index, Some(1));
        assert_eq!(
            after.current,
            Some(FindMatch::new(
                Point::new(Line(1), Column(5)),
                Point::new(Line(1), Column(10)),
            ))
        );
    }

    // 4. Rectangular selection copy outside a hold and synchronous live-grid
    //    Copy during a hold (both pre-hold selections and selections dragged
    //    inside the hold): formats once on demand with Ghostty's native
    //    formatter without releasing the hold or calling `RenderState::update`.
    for held in [false, true] {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"01234567\r\nabcdefgh\r\nABCDEFGH");
        mirror.start_selection(
            SelectionKind::Block,
            Point::new(Line(0), Column(2)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(2), Column(4)), Side::Right);
        if held {
            mirror.test_feed(2, b"\x1b[?2026h");
            assert!(mirror.is_render_held());
            let before_formats = mirror.test_selection_formats();
            let before_updates = mirror.test_render_state_updates();
            assert_eq!(mirror.selection_text().as_deref(), Some("234\ncde\nCDE"));
            assert!(
                mirror.is_render_held(),
                "synchronous Copy must not release the active DEC 2026 hold"
            );
            assert_eq!(mirror.test_selection_formats(), before_formats + 1);
            assert_eq!(mirror.test_render_state_updates(), before_updates);
            mirror.test_feed(3, b"\x1b[?2026l");
        } else {
            assert_eq!(mirror.selection_text().as_deref(), Some("234\ncde\nCDE"));
        }
    }
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"01234567\r\nabcdefgh\r\nABCDEFGH");
        mirror.test_feed(2, b"\x1b[?2026h");
        mirror.start_selection(
            SelectionKind::Block,
            Point::new(Line(0), Column(2)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(2), Column(4)), Side::Right);
        let before_formats = mirror.test_selection_formats();
        let before_updates = mirror.test_render_state_updates();
        assert_eq!(mirror.selection_text().as_deref(), Some("234\ncde\nCDE"));
        assert!(mirror.is_render_held());
        assert_eq!(mirror.test_selection_formats(), before_formats + 1);
        assert_eq!(mirror.test_render_state_updates(), before_updates);
        mirror.test_feed(3, b"\x1b[?2026l");
        assert_eq!(mirror.test_render_state_updates(), before_updates + 1);
    }

    // 5. Native RenderState::update count and zero unrequested selection
    //    formatting across plain, unprefixed sync, prefixed sync, open hold
    //    interactions, and hidden mirrors:
    //    - visible mirror (including with an active multi-row selection):
    //      exactly 1 native update and 0 selection formats per complete frame
    //      (plain, unprefixed sync, cursor-moving prefixed sync, and
    //      same-cursor overwrite prefixed sync), 0 updates / 0 formats during
    //      an open hold, and 1 update / 0 formats on release.
    //    - hidden mirror (`viewers == 0`): 0 native updates on all frames.
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(40, 4);
        let _view = mirror.view();
        mirror.test_feed(1, b"row0\r\nrow1\r\nrow2\r\nrow3\r\nrow4\r\nrow5");
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(-2), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(-1), Column(3)), Side::Right);

        for (seq, label, chunk) in [
            (2u64, "plain", b"\rplain".as_slice()),
            (3, "unprefixed sync", b"\x1b[?2026h\rsynced\x1b[?2026l"),
            (
                4,
                "cursor-moving prefixed sync",
                b"pre\x1b[?25;2026hSECRET\x1b[?2026l",
            ),
            (
                5,
                "same-cursor overwrite prefixed sync",
                b"X\x08\x1b[?25;2026hSECRET2\x1b[?2026l",
            ),
        ] {
            let before = mirror.test_render_state_updates();
            let before_formats = mirror.test_selection_formats();
            mirror.test_feed(seq, chunk);
            let delta = mirror.test_render_state_updates() - before;
            assert_eq!(
                delta, 1,
                "{label} complete frame must invoke native RenderState::update exactly once"
            );
            assert_eq!(
                mirror.test_selection_formats(),
                before_formats,
                "{label} complete frame must do zero selection formatting"
            );
        }

        // Open hold + held writes + scroll + find + selection hit-testing
        // perform 0 native updates and 0 selection formats while held, then
        // exactly 1 native update and 0 selection formats on release.
        let before_hold = mirror.test_render_state_updates();
        let before_formats = mirror.test_selection_formats();
        mirror.test_feed(6, b"pre\x1b[?25;2026hHELD_BODY");
        mirror.scroll_local(1);
        let _ = mirror.find_matches_in_session(41, &q, FindAction::NewQuery);
        let _ = mirror.selection_contains(Point::new(Line(0), Column(0)));
        assert_eq!(
            mirror.test_render_state_updates() - before_hold,
            0,
            "open hold and held reads/queued interactions must do 0 native RenderState::update calls"
        );
        assert_eq!(mirror.test_selection_formats(), before_formats);
        mirror.test_feed(7, b"\x1b[?2026l");
        assert_eq!(
            mirror.test_render_state_updates() - before_hold,
            1,
            "hold release must perform exactly 1 native RenderState::update"
        );
        assert_eq!(
            mirror.test_selection_formats(),
            before_formats,
            "hold release without requested Copy must do 0 selection formatting"
        );
    }
    {
        let (hidden, _tx, _) = scripted_mirror(false);
        hidden.resize_local(40, 4);
        let before = hidden.test_render_state_updates();
        hidden.test_feed(1, b"\x1b[?2026h\rhidden_sync\x1b[?2026l");
        hidden.test_feed(2, b"pre\x1b[?25;2026h\rhidden_prefixed\x1b[?2026l");
        hidden.test_feed(3, b"X\x08\x1b[?25;2026h\rhidden_open");
        hidden.test_feed(4, b"\x1b[?2026l");
        assert_eq!(
            hidden.test_render_state_updates(),
            before,
            "hidden mirror must perform zero native RenderState::update calls on synchronized frames"
        );
    }
}

#[test]
fn dec_2026_offscreen_copy_scrolled_queued_selection_dropped_viewport_anchor_and_deadline_bound() {
    // 1. Copy formats synchronously on demand from the live grid with Ghostty's
    //    native formatter for both Block and Simple selections extending into
    //    scrollback, without releasing an open DEC 2026 hold.
    for (kind, expected) in [
        (SelectionKind::Block, "al\nbr\nch\nde"),
        (SelectionKind::Simple, "alpha\n11bravo\n22charlie\n33de"),
    ] {
        for held in [false, true] {
            let (mirror, _tx, _) = scripted_mirror(false);
            mirror.resize_local(12, 3);
            let _view = mirror.view();
            mirror.test_feed(1, b"00alpha\r\n11bravo\r\n22charlie\r\n33delta\r\n44echo");
            mirror.start_selection(kind, Point::new(Line(-2), Column(2)), Side::Left);
            mirror.update_selection(Point::new(Line(1), Column(3)), Side::Right);
            if held {
                mirror.test_feed(2, b"\x1b[?2026h");
                assert!(mirror.is_render_held());
            }
            assert_eq!(
                mirror.selection_text().as_deref(),
                Some(expected),
                "offscreen {kind:?} copy mismatch for held={held}"
            );
            if held {
                assert!(
                    mirror.is_render_held(),
                    "synchronous Copy must not end the open DEC 2026 hold"
                );
                mirror.test_feed(3, b"\x1b[?2026l");
            }
        }
    }

    // 2. Queued selection endpoints translate from published pre-hold
    //    coordinates onto the surviving live content when whole-screen output
    //    scrolled during the hold (both Simple drag and Semantic double-click),
    //    and an evicted selection on a zero-scrollback screen clears cleanly.
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"alpha\r\nbravo\r\ncello");
        mirror.test_feed(2, b"\x1b[?2026h\r\ndelta");
        assert_eq!(
            mirror.with_screen(|s| s.view().row_to_string(Line(1))),
            "bravo"
        );
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(1), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(1), Column(4)), Side::Right);
        mirror.test_feed(3, b"\x1b[?2026l");
        assert_eq!(mirror.selection_text().as_deref(), Some("bravo"));
    }
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"alpha\r\nbravo\r\ncello");
        mirror.test_feed(2, b"\x1b[?2026h\r\ndelta");
        mirror.start_selection(
            SelectionKind::Semantic,
            Point::new(Line(1), Column(2)),
            Side::Left,
        );
        mirror.test_feed(3, b"\x1b[?2026l");
        assert_eq!(mirror.selection_text().as_deref(), Some("bravo"));
    }
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.configure(0, CursorShape::Block, false);
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"alpha\r\nbravo\r\ncello");
        mirror.test_feed(2, b"\x1b[?2026h\r\ndelta");
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(0), Column(4)), Side::Right);
        mirror.test_feed(3, b"\x1b[?2026l");
        assert_eq!(mirror.selection_text(), None);
    }

    // 3. Closing Find during a hold queues `RestoreViewportAnchor(id)` and
    //    immediately drops its `GridAnchor`; the actor keeps the native pin
    //    alive until release consumes the restore, matching unheld behavior.
    for held in [false, true] {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(12, 3);
        let _view = mirror.view();
        let text = (0..20)
            .map(|i| format!("row{i:02}\r\n"))
            .collect::<String>();
        mirror.test_feed(1, text.as_bytes());
        mirror.scroll_to_display_offset(5);
        let anchor = mirror.track_viewport_top().unwrap();
        let top_row = |m: &TerminalMirror| {
            let snap = m.viewport_snapshot();
            let v = snap.view();
            v.row_to_string(Line(-(v.display_offset() as i32)))
        };
        let expected = top_row(&mirror);
        mirror.scroll_to_display_offset(0);
        if held {
            mirror.test_feed(2, b"\x1b[?2026h");
        }
        mirror.restore_viewport_anchor(&anchor);
        drop(anchor);
        if held {
            mirror.test_feed(3, b"\x1b[?2026l");
        }
        assert_eq!(
            top_row(&mirror),
            expected,
            "viewport anchor restore mismatch for held={held}"
        );
        assert_eq!(
            mirror.scroll_state().display_offset,
            5,
            "display offset mismatch for held={held}"
        );
    }

    // 4. Continuous paired `CSI ? 2026 l` + `CSI ? 2026 h` reopenings retain
    //    the exact original hold deadline Instant (no sliding extension) and
    //    publish deterministically at expiry — verified both with a controlled
    //    clock (`test_feed_at`) and through the real actor publication event.
    {
        let (tx, rx) = mpsc::channel();
        let host = Arc::new(ScriptedHost(Mutex::new(Some(ScriptedFrames(
            rx,
            tx.clone(),
        )))));
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = wake_tx.send(());
        });
        let mirror =
            TerminalMirror::attach(DaemonClient::new(host), "deadline".into(), waker).unwrap();
        mirror.resize_local(16, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"BASE");

        // Controlled clock (future epoch so OS wall-clock cannot preempt):
        // paired close/open writes keep the exact original deadline until
        // `t0 + MIRROR_SYNC_HOLD_TIMEOUT`, where expiry publishes `frame7`.
        let t0 = Instant::now() + Duration::from_secs(10);
        mirror.test_feed_at(2, b"\x1b[?2026h", t0);
        let original_deadline = mirror.sync_state().0.expect("hold deadline armed");
        assert_eq!(original_deadline, t0 + MIRROR_SYNC_HOLD_TIMEOUT);
        for (seq, elapsed_ms) in [(3u64, 40u64), (4, 80), (5, 120), (6, 149)] {
            let chunk = format!("\rframe{seq}\x1b[?2026l\x1b[?2026h");
            mirror.test_feed_at(
                seq,
                chunk.as_bytes(),
                t0 + Duration::from_millis(elapsed_ms),
            );
            assert_eq!(
                mirror.sync_state().0,
                Some(original_deadline),
                "paired DEC 2026 close/open must retain the original hold deadline (seq={seq})"
            );
            assert_eq!(
                mirror.viewport_snapshot().view().row_to_string(Line(0)),
                "BASE"
            );
        }
        mirror.test_feed_at(
            7,
            b"\rframe7\x1b[?2026l\x1b[?2026h\x1b[?2026h",
            t0 + MIRROR_SYNC_HOLD_TIMEOUT,
        );
        assert_eq!(mirror.sync_state().0, None);
        assert_eq!(
            mirror.viewport_snapshot().view().row_to_string(Line(0)),
            "frame7"
        );

        // Repeated begin inside an active hold (plain, split across writes,
        // grouped DECSET `?25;2026h`, leading zero `?02026h`) extends the
        // deadline, while literal `CSI ? 2026 h` bytes inside an OSC string
        // do not extend it and paired close+open within one write still keeps
        // the prior bound.
        let t1 = Instant::now() + Duration::from_secs(20);
        mirror.test_feed_at(8, b"\x1b[?2026h\rhold1", t1);
        let d1 = mirror.sync_state().0.expect("hold1 armed");
        assert_eq!(d1, t1 + MIRROR_SYNC_HOLD_TIMEOUT);

        // Unrelated DECSET, ANSI mode 2026 (without `?`), DECRQM `?2026$p`
        // queries, and saved-mode restore (`?2026s` followed by `?2026r` of
        // already-active mode 2026) must not extend the hold deadline.
        mirror.test_feed_at(
            9,
            b"\x1b[2026h\x1b[?2026$p\x1b[?25h\x1b]2;[?2026h\x07\x1b[?2026s",
            t1 + Duration::from_millis(20),
        );
        assert_eq!(mirror.sync_state().0, Some(d1));
        mirror.test_feed_at(10, b"\x1b[?2026r", t1 + Duration::from_millis(30));
        assert_eq!(
            mirror.sync_state().0,
            Some(d1),
            "saved-mode restore (?2026r) of already-active mode 2026 must not extend hold deadline"
        );

        // Plain repeated begin extends.
        let t2 = t1 + Duration::from_millis(40);
        mirror.test_feed_at(11, b"\x1b[?2026h", t2);
        let d2 = mirror.sync_state().0.expect("plain reopen extended");
        assert_eq!(d2, t2 + MIRROR_SYNC_HOLD_TIMEOUT);
        assert!(d2 > d1);

        // Split repeated begin across two writes extends on completion.
        let t3 = t2 + Duration::from_millis(30);
        mirror.test_feed_at(12, b"\x1b[?20", t3);
        assert_eq!(mirror.sync_state().0, Some(d2));
        let t4 = t3 + Duration::from_millis(20);
        mirror.test_feed_at(13, b"26h", t4);
        let d4 = mirror.sync_state().0.expect("split reopen extended");
        assert_eq!(d4, t4 + MIRROR_SYNC_HOLD_TIMEOUT);
        assert!(d4 > d2);

        // Grouped and zero-padded DECSET forms extend.
        let t5 = t4 + Duration::from_millis(25);
        mirror.test_feed_at(14, b"\x1b[?25;2026h", t5);
        let d5 = mirror.sync_state().0.expect("grouped reopen extended");
        assert_eq!(d5, t5 + MIRROR_SYNC_HOLD_TIMEOUT);
        assert!(d5 > d4);

        let t6 = t5 + Duration::from_millis(25);
        mirror.test_feed_at(15, b"\x1b[?02026h", t6);
        let d6 = mirror.sync_state().0.expect("zero-padded reopen extended");
        assert_eq!(d6, t6 + MIRROR_SYNC_HOLD_TIMEOUT);
        assert!(d6 > d5);

        // Paired close+open (even followed by a redundant begin in the same
        // write) keeps the prior bound `d6` rather than sliding further.
        let t7 = t6 + Duration::from_millis(50);
        mirror.test_feed_at(16, b"\rpaired\x1b[?2026l\x1b[?2026h\x1b[?2026h", t7);
        assert_eq!(mirror.sync_state().0, Some(d6));
        mirror.test_feed_at(17, b"\x1b[?2026l", t7 + Duration::from_millis(5));
        assert_eq!(mirror.sync_state().0, None);
        assert_eq!(
            mirror.viewport_snapshot().view().row_to_string(Line(0)),
            "paired"
        );

        // Real actor timer expiry driven by the real publication wake event
        // (no fixed sleep and no polling loop).
        let before_open = Instant::now();
        mirror.test_feed(18, b"\x1b[?2026h");
        let after_open = Instant::now();
        let real_deadline = mirror.sync_state().0.expect("real hold deadline armed");
        assert!(
            real_deadline >= before_open + MIRROR_SYNC_HOLD_TIMEOUT
                && real_deadline <= after_open + MIRROR_SYNC_HOLD_TIMEOUT
        );
        mirror.test_feed(19, b"\rframe9\x1b[?2026l\x1b[?2026h");
        assert_eq!(mirror.sync_state().0, Some(real_deadline));
        let guard = Instant::now() + Duration::from_secs(1);
        while mirror.sync_state().0.is_some() {
            let remaining = guard.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "hold deadline expiry must emit a publication wake and clear hold"
            );
            let _ = wake_rx.recv_timeout(remaining);
        }
        assert!(Instant::now() >= real_deadline);
        assert_eq!(
            mirror.viewport_snapshot().view().row_to_string(Line(0)),
            "frame9"
        );

        // Synchronous Copy during four repeated DECSET ?2026 reopens 65 ms
        // apart returns live grid text immediately without releasing the hold
        // or updating the frozen published snapshot (driven on a deterministic
        // future clock so loaded CI runners cannot overshoot the 150 ms bound).
        mirror.test_feed(20, b"\x1b[2J\x1b[Hhello world");
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(0), Column(4)), Side::Right);
        assert_eq!(mirror.selection_text().as_deref(), Some("hello"));
        let t_copy = Instant::now() + Duration::from_secs(30);
        mirror.test_feed_at(
            21,
            b"\x1b[?2026h\x1b[1;1HLIVE!\x1b[2;1Hlive-mid-hold",
            t_copy,
        );
        assert!(mirror.is_render_held());
        let before_updates = mirror.test_render_state_updates();

        for (step, seq) in (22u64..=25).enumerate() {
            mirror.test_feed_at(
                seq,
                b"\x1b[?2026h",
                t_copy + Duration::from_millis(65 * (step as u64 + 1)),
            );
        }
        assert!(
            mirror.is_render_held(),
            "hold must remain active after four 65 ms reopens"
        );
        assert_eq!(
            mirror.sync_state().0,
            Some(t_copy + Duration::from_millis(260) + MIRROR_SYNC_HOLD_TIMEOUT),
            "four 65 ms reopens must extend the hold deadline by 260 ms"
        );
        let live = mirror.selection_text();
        assert_eq!(live.as_deref(), Some("LIVE!"));
        assert!(mirror.is_render_held());
        assert_eq!(mirror.test_render_state_updates(), before_updates);
        assert_eq!(
            mirror.viewport_snapshot().view().row_to_string(Line(0)),
            "hello world",
            "published display must remain frozen on pre-hold frame"
        );
        mirror.test_feed_at(26, b"\x1b[?2026l", t_copy + Duration::from_millis(265));
        assert!(!mirror.is_render_held());
        assert_eq!(mirror.test_render_state_updates(), before_updates + 1);
        assert_eq!(
            mirror.viewport_snapshot().view().row_to_string(Line(1)),
            "live-mid-hold"
        );

        // Explicit written spaces vs unwritten empty cells vs block per-row
        // trailing-whitespace trim vs same-side zero-width drag during hold,
        // plus single RenderState::update per held frame release (both explicit
        // `?2026l` close and 150 ms deadline expiry).
        mirror.test_feed(27, b"\x1b[2J\x1b[Habc   D\r\nxyz  Q");
        mirror.start_selection(
            SelectionKind::Block,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(1), Column(5)), Side::Right);
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("abc\nxyz  Q"),
            "block selection must preserve per-row trailing-whitespace trimming"
        );
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(1), Column(5)), Side::Right);
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("abc   D\nxyz  Q"),
            "simple selection across rows must preserve interior text and spaces"
        );
        mirror.start_selection(
            SelectionKind::Lines,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(1), Column(5)), Side::Right);
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("abc   D\nxyz  Q\n"),
            "line selection must keep full lines with trailing newline"
        );
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(3)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(0), Column(5)), Side::Right);
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("   "),
            "explicitly written interior spaces must be preserved"
        );
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(8)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(0), Column(12)), Side::Right);
        assert_eq!(
            mirror.selection_text(),
            None,
            "unwritten cells past end of line must resolve to None"
        );
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(1)),
            Side::Left,
        );
        mirror.test_feed(28, b"\x1b[?2026h");
        mirror.update_selection(Point::new(Line(0), Column(1)), Side::Left);
        assert_eq!(
            mirror.selection_text(),
            None,
            "same-side zero-width drag during hold must resolve to None"
        );
        assert!(mirror.is_render_held());
        mirror.test_feed(29, b"\x1b[?2026l");

        let mut seq = 30u64;
        for clear in [false, true] {
            for via_deadline in [false, true] {
                mirror.test_feed(seq, b"\x1b[2J\x1b[Hhello");
                seq += 1;
                mirror.start_selection(
                    SelectionKind::Simple,
                    Point::new(Line(0), Column(0)),
                    Side::Left,
                );
                mirror.update_selection(Point::new(Line(0), Column(4)), Side::Right);
                let before_updates = mirror.test_render_state_updates();
                let t_pub = Instant::now() + Duration::from_secs(60);
                mirror.test_feed_at(seq, b"\x1b[?2026h", t_pub);
                seq += 1;
                assert_eq!(mirror.selection_text().as_deref(), Some("hello"));
                if clear {
                    mirror.clear_selection();
                    assert_eq!(
                        mirror.selection_text(),
                        None,
                        "second read after clear_selection during hold must see None immediately"
                    );
                }
                assert!(mirror.is_render_held());
                assert_eq!(
                    mirror.test_render_state_updates(),
                    before_updates,
                    "Copy and clear_selection during hold must perform 0 RenderState::update calls"
                );
                if via_deadline {
                    mirror.test_feed_at(
                        seq,
                        b"\x1b[2;1Hdeadline-frame",
                        t_pub + MIRROR_SYNC_HOLD_TIMEOUT,
                    );
                } else {
                    mirror.test_feed_at(
                        seq,
                        b"\x1b[2;1Hclose-frame\x1b[?2026l",
                        t_pub + Duration::from_millis(10),
                    );
                }
                seq += 1;
                if clear {
                    assert_eq!(mirror.selection_text(), None);
                }
                assert_eq!(
                    mirror.test_render_state_updates() - before_updates,
                    1,
                    "held frame release must perform exactly 1 RenderState::update (clear={clear}, via_deadline={via_deadline})"
                );
            }
        }
        drop(tx);
    }

    // 5. On-demand native formatting always reflects current text (hidden
    //    viewer mutation and active edit + scroll into history both return ZE)
    //    and split synchronized frames over an untouched offscreen selection do
    //    zero selection formatting work.
    for hidden in [false, true] {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(12, 3);
        let mut view = Some(mirror.view());
        mirror.test_feed(1, b"00alpha\r\n11bravo\r\n22charlie\r\n33delta\r\n44echo");
        mirror.start_selection(
            SelectionKind::Block,
            Point::new(Line(-2), Column(2)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(1), Column(3)), Side::Right);
        if hidden {
            drop(view.take());
        }
        mirror.test_feed(2, b"\x1b[2;3HZEBRA");
        if hidden {
            view = Some(mirror.view());
        }
        assert_eq!(
            mirror.with_screen(|s| s.view().row_to_string(Line(1))),
            "33ZEBRA"
        );
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("al\nbr\nch\nZE"),
            "plain copy stale after hidden={hidden} mutation"
        );
        mirror.test_feed(3, b"\x1b[?2026h");
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("al\nbr\nch\nZE"),
            "open-hold deferred copy stale after hidden={hidden} mutation"
        );
        mirror.test_feed(4, b"\x1b[?2026l");
        drop(view);
    }
    for scroll in [false, true] {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(12, 3);
        let _view = mirror.view();
        mirror.test_feed(
            1,
            b"prefix\r\n00alpha\r\n11bravo\r\n22charlie\r\n33delta\r\n44echo",
        );
        mirror.start_selection(
            SelectionKind::Block,
            Point::new(Line(-2), Column(2)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(0), Column(3)), Side::Right);
        let edit = if scroll {
            b"\x1b[1;3HZEBRA\x1b[3;1H\n".as_slice()
        } else {
            b"\x1b[1;3HZEBRA"
        };
        mirror.test_feed(2, edit);
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("al\nbr\nZE"),
            "plain copy stale after active edit + scroll={scroll}"
        );
        mirror.test_feed(3, b"\x1b[?2026h");
        assert_eq!(
            mirror.selection_text().as_deref(),
            Some("al\nbr\nZE"),
            "held deferred copy stale after active edit + scroll={scroll}"
        );
        mirror.test_feed(4, b"\x1b[?2026l");
    }
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(40, 4);
        let _view = mirror.view();
        mirror.test_feed(1, b"h0\r\nh1\r\nh2\r\nh3\r\nh4\r\nh5");
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(-2), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(-1), Column(1)), Side::Right);
        let before_formats = mirror.test_selection_formats();
        for seq in 2..=10u64 {
            mirror.test_feed(2 * seq, b"\x1b[?2026h");
            let end = format!("\rframe {seq:02}\x1b[?2026l");
            mirror.test_feed(2 * seq + 1, end.as_bytes());
        }
        assert_eq!(
            mirror.test_selection_formats(),
            before_formats,
            "split synchronized frames over untouched offscreen selection must not format selection"
        );
    }

    // 6. No-selection, single-click, and active-selection `selection_text()`
    //    reads all return synchronously during an open DEC 2026 hold without
    //    releasing the hold or calling `RenderState::update`.
    {
        let (mirror, _tx, _) = scripted_mirror(false);
        mirror.resize_local(20, 3);
        let _view = mirror.view();
        mirror.test_feed(1, b"hello world");
        mirror.test_feed(2, b"\x1b[?2026h");
        assert!(mirror.is_render_held());

        assert_eq!(mirror.selection_text(), None);
        assert!(mirror.is_render_held());

        mirror.start_selection(
            SelectionKind::Block,
            Point::new(Line(0), Column(2)),
            Side::Left,
        );
        assert_eq!(mirror.selection_text(), None);
        assert!(mirror.is_render_held());
        mirror.test_feed(3, b"\x1b[?2026l");

        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(0), Column(4)), Side::Right);
        mirror.test_feed(4, b"\x1b[?2026h");
        assert!(mirror.is_render_held());
        assert_eq!(mirror.selection_text().as_deref(), Some("hello"));
        assert!(mirror.is_render_held());
        mirror.test_feed(5, b"\x1b[?2026l");
        assert!(!mirror.is_render_held());
    }
}

#[test]
fn sync_copy_and_input_ordering_during_dec_2026_hold_preserve_later_selections() {
    struct InputRecordingHost {
        frames: Mutex<Option<ScriptedFrames>>,
        inputs: Mutex<Vec<Vec<u8>>>,
    }

    impl runner_core::protocol::Transport for InputRecordingHost {
        fn call(
            &self,
            request: runner_core::protocol::Request,
        ) -> std::result::Result<runner_core::protocol::Response, ClientError> {
            match request {
                runner_core::protocol::Request::terminal_metadata { .. } => {
                    Ok(runner_core::protocol::Response::terminal_metadata(Ok(
                        TerminalMetadata::default(),
                    )))
                }
                runner_core::protocol::Request::terminal_observe_input { .. } => Ok(
                    runner_core::protocol::Response::terminal_observe_input(Ok(())),
                ),
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 0,
                    format: Default::default(),
                    unavailable: false,
                    cols: 40,
                    rows: 3,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(self.frames.lock().unwrap().take().expect("one attachment")),
            })
        }
        fn input(&self, _: &str, bytes: &[u8]) -> std::result::Result<(), ClientError> {
            self.inputs.lock().unwrap().push(bytes.to_vec());
            Ok(())
        }
    }

    let (tx, rx) = mpsc::channel();
    let host = Arc::new(InputRecordingHost {
        frames: Mutex::new(Some(ScriptedFrames(rx, tx.clone()))),
        inputs: Mutex::new(Vec::new()),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(host.clone()),
        "sync-copy-later-selection".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let inputs = &host.inputs;
    let _view = mirror.view();

    // 1. Empty Ctrl+C during a hold sends `\x03` immediately; selecting `"world"`
    //    afterward keeps `"world"` selected across hold release.
    mirror.test_feed(1, b"\x1b[2J\x1b[Hhello world\x1b[?2004h");
    mirror.test_feed(2, b"\x1b[?2026h");
    assert_eq!(mirror.selection_text(), None);
    assert!(mirror.send_key("c", true, false, false, None).unwrap());
    mirror.start_selection(
        SelectionKind::Simple,
        Point::new(Line(0), Column(6)),
        Side::Left,
    );
    mirror.update_selection(Point::new(Line(0), Column(10)), Side::Right);
    mirror.test_feed(3, b"\x1b[?2026l");
    assert_eq!(*inputs.lock().unwrap(), vec![b"\x03".to_vec()]);
    assert_eq!(mirror.selection_text().as_deref(), Some("world"));

    // 2. Non-empty Ctrl+C (`"hello"`) + `Enter` during a hold copies `"hello"`,
    //    clears it, sends `\r` immediately, and keeps a newer `"world"` selection.
    inputs.lock().unwrap().clear();
    mirror.start_selection(
        SelectionKind::Simple,
        Point::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection(Point::new(Line(0), Column(4)), Side::Right);
    mirror.test_feed(4, b"\x1b[?2026h");
    assert_eq!(mirror.selection_text().as_deref(), Some("hello"));
    mirror.clear_selection();
    assert!(mirror.send_key("enter", false, false, false, None).unwrap());
    mirror.start_selection(
        SelectionKind::Simple,
        Point::new(Line(0), Column(6)),
        Side::Left,
    );
    mirror.update_selection(Point::new(Line(0), Column(10)), Side::Right);
    mirror.test_feed(5, b"\x1b[?2026l");
    assert_eq!(*inputs.lock().unwrap(), vec![b"\r".to_vec()]);
    assert_eq!(mirror.selection_text().as_deref(), Some("world"));

    // 3. Copy during a hold -> Paste -> Enter immediately writes `[Paste, \r]`
    //    in natural order while keeping any selection made afterward.
    inputs.lock().unwrap().clear();
    mirror.test_feed(6, b"\x1b[?2026h");
    let copied = mirror.selection_text().unwrap();
    assert_eq!(copied, "world");
    mirror.paste(&copied).unwrap();
    assert!(mirror.send_key("enter", false, false, false, None).unwrap());
    mirror.start_selection(
        SelectionKind::Simple,
        Point::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection(Point::new(Line(0), Column(4)), Side::Right);
    mirror.test_feed(7, b"\x1b[?2026l");
    assert_eq!(
        *inputs.lock().unwrap(),
        vec![b"\x1b[200~world\x1b[201~".to_vec(), b"\r".to_vec()]
    );
    assert_eq!(mirror.selection_text().as_deref(), Some("hello"));

    // 4. `selection_text_if_published` decides hold state atomically on the
    //    actor thread, so racing it against a large opening-hold overwrite
    //    (`"FAIL"` -> `"PASS"`) can only observe `Ready(Some("FAIL"))` before
    //    the hold or `Held` once the hold is open — never unpublished `"PASS"`.
    use crate::terminal::SelectionSeed;
    let mut seq = 8u64;
    for pad_len in [64_000usize, 128_000] {
        mirror.test_feed(seq, b"\x1b[2J\x1b[HFAIL");
        seq += 1;
        mirror.start_selection(
            SelectionKind::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(Line(0), Column(3)), Side::Right);
        assert_eq!(
            mirror.selection_text_if_published(),
            SelectionSeed::Ready(Some("FAIL".into()))
        );
        let mut chunk = Vec::with_capacity(pad_len + 32);
        chunk.extend_from_slice(b"\x1b[?2026h");
        while chunk.len() < pad_len {
            chunk.extend_from_slice(b"\x1b[2;1Hx");
        }
        chunk.extend_from_slice(b"\x1b[1;1HPASS");
        let future_t = Instant::now() + Duration::from_secs(60);
        let writer_mirror = Arc::clone(&mirror);
        let write_seq = seq;
        seq += 1;
        let writer = thread::spawn(move || {
            writer_mirror.test_feed_at(write_seq, &chunk, future_t);
        });
        let observed = mirror.selection_text_if_published();
        assert!(
            matches!(
                observed,
                SelectionSeed::Ready(Some(ref text)) if text == "FAIL"
            ) || observed == SelectionSeed::Held,
            "selection_text_if_published observed unexpected state during concurrent opening-hold write (pad_len={pad_len}): {observed:?}"
        );
        writer.join().unwrap();
        assert_eq!(mirror.selection_text_if_published(), SelectionSeed::Held);
        assert_eq!(mirror.selection_text().as_deref(), Some("PASS"));
        mirror.test_feed_at(seq, b"\x1b[?2026l", future_t + Duration::from_millis(10));
        seq += 1;
        assert_eq!(
            mirror.selection_text_if_published(),
            SelectionSeed::Ready(Some("PASS".into()))
        );
    }
}

#[test]
fn kitty_mirror_ownership_media_policy_animation_pause_and_unified_placements() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use std::collections::VecDeque;

    struct OwnershipTrackingTransport {
        attaches: Mutex<Vec<(bool, u64)>>,
        snapshots: Mutex<VecDeque<TerminalSnapshot>>,
        frames_tx: Mutex<Vec<mpsc::Sender<std::result::Result<TerminalFrame, ClientError>>>>,
    }

    struct ChannelSub {
        rx: mpsc::Receiver<std::result::Result<TerminalFrame, ClientError>>,
        cancel_tx: mpsc::Sender<std::result::Result<TerminalFrame, ClientError>>,
    }

    impl TerminalSubscription for ChannelSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            self.rx.recv().map_err(|_| ClientError::msg("closed"))?
        }

        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            let tx = self.cancel_tx.clone();
            Arc::new(move || {
                let _ = tx.send(Err(ClientError::msg("cancelled")));
            })
        }
    }

    impl runner_core::protocol::Transport for OwnershipTrackingTransport {
        fn attach_with_graphics(
            &self,
            _: &str,
            claim: bool,
            replaces: u64,
        ) -> std::result::Result<TerminalAttachment, ClientError> {
            let mut attaches = self.attaches.lock().unwrap();
            attaches.push((claim, replaces));
            let subscriber_id = attaches.len() as u64;
            drop(attaches);
            let snapshot = self
                .snapshots
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| TerminalSnapshot {
                    graphics_owner: subscriber_id == 1 || replaces != 0,
                    remote_graphics: false,
                    seq: 0,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 12,
                    cell_width: 10,
                    cell_height: 20,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                });
            let (tx, rx) = mpsc::channel();
            self.frames_tx.lock().unwrap().push(tx.clone());
            Ok(TerminalAttachment {
                subscriber_id,
                snapshot,
                frames: Box::new(ChannelSub { rx, cancel_tx: tx }),
            })
        }

        fn call(
            &self,
            _: runner_core::protocol::Request,
        ) -> std::result::Result<runner_core::protocol::Response, ClientError> {
            Ok(runner_core::protocol::Response::terminal_metadata(Ok(
                TerminalMetadata::default(),
            )))
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            unreachable!()
        }
        fn attach(&self, id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            self.attach_with_graphics(id, true, 0)
        }
        fn input(&self, _: &str, _: &[u8]) -> std::result::Result<(), ClientError> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u64, _: u16, _: u16, _: u16, _: u16) {}
    }

    let transport = Arc::new(OwnershipTrackingTransport {
        attaches: Mutex::new(Vec::new()),
        snapshots: Mutex::new(VecDeque::new()),
        frames_tx: Mutex::new(Vec::new()),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::clone(&transport) as Arc<dyn runner_core::protocol::Transport>),
        "vis-test".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _v = mirror.view();
    drop(mirror.view());
    assert_eq!(*transport.attaches.lock().unwrap(), vec![(true, 0)]);
    let temp_dir = tempfile::tempdir().unwrap();
    let temp_file = temp_dir.path().join("tty-graphics-protocol-owner.rgba");
    std::fs::write(&temp_file, [255u8, 0, 0, 255]).unwrap();
    let temp_b64 = STANDARD.encode(temp_file.to_string_lossy().as_bytes());
    let tt_cmd = format!("\x1b_Ga=t,t=t,f=32,s=1,v=1,i=10,q=2;{temp_b64}\x1b\\");
    mirror.test_feed(1, tt_cmd.as_bytes());
    assert!(!temp_file.exists());
    assert_eq!(
        mirror.kitty_image_pixels(10).unwrap().data,
        [255, 0, 0, 255]
    );
    std::fs::write(&temp_file, [255u8, 0, 0, 255]).unwrap();
    let path_b64 = &temp_b64;
    let tf_cmd = format!("\x1b_Ga=T,t=f,f=32,s=1,v=1,i=11,c=2,r=2,q=2;{path_b64}\x1b\\");
    mirror.test_feed(2, tf_cmd.as_bytes());
    assert_eq!(
        mirror.kitty_image_pixels(11).map(|p| p.data),
        Some(vec![255, 0, 0, 255])
    );

    let mirror2 = TerminalMirror::attach(
        DaemonClient::new(Arc::clone(&transport) as Arc<dyn runner_core::protocol::Transport>),
        "vis-test-2".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _v2 = mirror2.view();
    mirror2.test_feed(1, tf_cmd.as_bytes());
    mirror2.test_feed(2, tt_cmd.as_bytes());
    assert!(temp_file.exists());
    assert_eq!(mirror2.test_kitty_image_count(), 0);
    drop(mirror2);

    // 4. Unified GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR delivers fixed + relative + virtual
    //    placements with zero duplicates, gated by image_placements_generation.
    // Image 11 already has 1 fixed placement (p=0). Add a second placement (p=2) + relative child
    // (i=12 anchored to i=11,p=2) + virtual placement (i=13, U=1) with placeholder cells.
    let green_b64 = STANDARD.encode([0u8, 255, 0, 255]);
    let blue_b64 = STANDARD.encode([0u8, 0, 255, 255]);
    let placements_cmd = format!(
        "\x1b_Ga=p,i=11,p=2,c=1,r=1,q=2\x1b\\\
         \x1b_Ga=T,f=32,s=1,v=1,i=12,P=11,Q=2,H=1,V=0,c=1,r=1,q=2;{green_b64}\x1b\\\
         \x1b_Ga=T,f=32,s=1,v=1,i=13,U=1,c=1,r=1,q=2;{blue_b64}\x1b\\\
         \x1b[38;5;13m\u{10EEEE}\u{0305}\u{0305}\x1b[0m"
    );
    mirror.test_feed(3, placements_cmd.as_bytes());
    let snap = mirror.viewport_snapshot();
    let ids: Vec<u32> = snap.image_placements().iter().map(|p| p.image_id).collect();
    assert_eq!(
        ids.iter().filter(|&&id| id == 11).count(),
        2,
        "fixed parent placements: {ids:?}"
    );
    assert_eq!(
        ids.iter().filter(|&&id| id == 12).count(),
        1,
        "relative child placement: {ids:?}"
    );
    assert_eq!(
        ids.iter().filter(|&&id| id == 13).count(),
        1,
        "virtual placeholder placement: {ids:?}"
    );
    // Move cursor off the placeholder row, then write unrelated plain text on another row:
    // image_placements_generation must stay unchanged so the mirror skips re-reading placements.
    mirror.test_feed(4, b"\x1b[10;1Hplain1");
    let gen_after_move = mirror.viewport_snapshot().image_placements_generation();
    mirror.test_feed(5, b"\x1b[10;1Hplain2");
    let snap2 = mirror.viewport_snapshot();
    assert_eq!(snap2.image_placements_generation(), gen_after_move);

    let missing_b64 = STANDARD.encode(b"/nonexistent/kitty.rgba");
    let missing_cmd = format!("\x1b_Ga=T,t=f,f=32,s=1,v=1,i=99,q=2;{missing_b64}\x1b\\");
    mirror.test_feed(6, missing_cmd.as_bytes());
    assert!(mirror.kitty_image_pixels(99).is_none());
    assert!(mirror.kitty_image_pixels(11).is_some());
    mirror.reattach().unwrap();
    assert_eq!(mirror.test_kitty_image_count(), 0);
    assert_eq!(transport.attaches.lock().unwrap().last(), Some(&(true, 1)));
    transport.frames_tx.lock().unwrap()[2]
        .send(Ok(TerminalFrame::Resync))
        .unwrap();
    assert!(wait_until(Duration::from_secs(2), || mirror
        .shared
        .subscriber_id
        .load(Ordering::Acquire)
        == 4));
    assert_eq!(transport.attaches.lock().unwrap().last(), Some(&(true, 3)));

    // 6. Animations tick ONLY while viewers > 0 (pause while hidden, advance when visible).
    drop(_v);
    let anim_cmd = format!(
        "\x1b_Ga=T,f=32,s=1,v=1,i=20,c=1,r=1,q=2;{green_b64}\x1b\\\
         \x1b_Ga=f,f=32,s=1,v=1,i=20,z=20,q=2;{blue_b64}\x1b\\\
         \x1b_Ga=a,i=20,r=1,z=20,q=2\x1b\\\
         \x1b_Ga=a,i=20,s=3,q=2\x1b\\"
    );
    mirror.test_feed(7, anim_cmd.as_bytes());
    assert_eq!(mirror.test_kitty_image_current_frame(20), Some(1));
    assert!(
        !mirror.test_kitty_has_anim_deadline(),
        "animation timer must not be scheduled while viewers == 0"
    );
    // Acquiring a view starts ticking and advances to frame 2.
    let visible_now = mirror.view();
    assert!(
        wait_until(Duration::from_secs(2), || {
            mirror.test_kitty_image_current_frame(20) == Some(2)
        }),
        "animation must advance frames once mirror is visible"
    );
    drop(visible_now);
    assert!(
        wait_until(Duration::from_secs(2), || {
            !mirror.test_kitty_has_anim_deadline()
        }),
        "dropping last view must disarm animation ticking"
    );
    drop(mirror);
}

#[test]
fn mirror_animation_deadline_suppressed_during_render_hold_and_rearmed_on_release() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    struct HoldAnimTransport {
        frames_tx: Mutex<Option<mpsc::Sender<std::result::Result<TerminalFrame, ClientError>>>>,
    }

    struct ChanSub {
        rx: mpsc::Receiver<std::result::Result<TerminalFrame, ClientError>>,
        cancel_tx: mpsc::Sender<std::result::Result<TerminalFrame, ClientError>>,
    }

    impl runner_core::protocol::terminal::TerminalSubscription for ChanSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            self.rx.recv().map_err(|_| ClientError::msg("closed"))?
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            let tx = self.cancel_tx.clone();
            Arc::new(move || {
                let _ = tx.send(Err(ClientError::msg("cancelled")));
            })
        }
    }

    impl runner_core::protocol::Transport for HoldAnimTransport {
        fn attach_with_graphics(
            &self,
            _: &str,
            _: bool,
            _: u64,
        ) -> std::result::Result<TerminalAttachment, ClientError> {
            let (tx, rx) = mpsc::channel();
            *self.frames_tx.lock().unwrap() = Some(tx.clone());
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: TerminalSnapshot {
                    graphics_owner: true,
                    seq: 0,
                    format: SnapshotFormat::Vt,
                    cols: 40,
                    rows: 12,
                    cell_width: 10,
                    cell_height: 20,
                    ..Default::default()
                },
                frames: Box::new(ChanSub { rx, cancel_tx: tx }),
            })
        }
        fn attach(&self, id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            self.attach_with_graphics(id, true, 0)
        }
        fn call(
            &self,
            _: runner_core::protocol::Request,
        ) -> std::result::Result<runner_core::protocol::Response, ClientError> {
            Ok(runner_core::protocol::Response::terminal_metadata(Ok(
                TerminalMetadata::default(),
            )))
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            unreachable!()
        }
        fn input(&self, _: &str, _: &[u8]) -> std::result::Result<(), ClientError> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u64, _: u16, _: u16, _: u16, _: u16) {}
    }

    let transport = Arc::new(HoldAnimTransport {
        frames_tx: Mutex::new(None),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::clone(&transport) as Arc<dyn runner_core::protocol::Transport>),
        "hold-anim".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _view = mirror.view();
    let tx = transport.frames_tx.lock().unwrap().clone().unwrap();

    // Start a fast looping animation (15 ms frame gap).
    let red = STANDARD.encode([255u8, 0, 0, 255]);
    let blue = STANDARD.encode([0u8, 0, 255, 255]);
    let anim = format!(
        "\x1b_Ga=T,f=32,s=1,v=1,i=1,c=1,r=1,q=2;{red}\x1b\\\
         \x1b_Ga=f,f=32,s=1,v=1,i=1,z=15,q=2;{blue}\x1b\\\
         \x1b_Ga=a,i=1,r=1,z=15,v=1,s=3,q=2\x1b\\"
    );
    tx.send(Ok(TerminalFrame::Output {
        seq: 1,
        bytes: anim.into_bytes().into(),
    }))
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(2), || {
            mirror.test_kitty_image_current_frame(1) == Some(2)
        }),
        "animation must tick while visible before hold"
    );
    assert!(mirror.test_kitty_has_anim_deadline());

    // 1. Deterministic clock check (no wall-clock race against MIRROR_SYNC_HOLD_TIMEOUT = 150ms):
    //    entering DEC 2026 hold clears next_anim_deadline and pins next_deadline() to the exact
    //    hold deadline (never an earlier expired animation deadline).
    let t0 = Instant::now() + Duration::from_secs(10);
    mirror.test_feed_at(2, b"\x1b[?2026hDET-HELD", t0);
    assert!(
        !mirror.test_kitty_has_anim_deadline(),
        "render hold must clear animation deadline immediately"
    );
    assert_eq!(
        mirror.sync_state().0,
        Some(t0 + MIRROR_SYNC_HOLD_TIMEOUT),
        "hold deadline must be t0 + 150ms"
    );
    assert_eq!(
        mirror.test_next_deadline(),
        Some(t0 + MIRROR_SYNC_HOLD_TIMEOUT),
        "actor next_deadline() must be the hold deadline, not an animation deadline"
    );
    assert!(
        !mirror
            .visible_lines()
            .iter()
            .any(|line| line.contains("DET-HELD")),
        "held output must stay hidden while DEC 2026 hold is open"
    );
    mirror.test_feed_at(3, b" DET-DONE\x1b[?2026l", t0 + Duration::from_millis(40));
    assert_eq!(
        mirror.sync_state().0,
        None,
        "explicit release must clear hold before timeout"
    );
    assert!(mirror
        .visible_lines()
        .iter()
        .any(|line| line.contains("DET-HELD DET-DONE")));
    assert!(
        wait_until(Duration::from_secs(2), || {
            mirror.test_kitty_has_anim_deadline()
        }),
        "animation deadline must rearm after deterministic hold release"
    );

    // 2. Live async stream check without fixed sleeps: verify hold is active (has not timed out)
    //    when release is sent, then verify release publishes and animation keeps advancing.
    tx.send(Ok(TerminalFrame::Output {
        seq: 4,
        bytes: b"\r\n\x1b[?2026hLIVE-HELD".to_vec().into(),
    }))
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(2), || {
            !mirror.test_kitty_has_anim_deadline() && mirror.sync_state().0.is_some()
        }),
        "live DEC 2026 hold must suppress animation deadline while active"
    );
    assert!(
        !mirror
            .visible_lines()
            .iter()
            .any(|line| line.contains("LIVE-HELD")),
        "held live text must not have timed out before release is sent"
    );
    tx.send(Ok(TerminalFrame::Output {
        seq: 5,
        bytes: b" LIVE-DONE\x1b[?2026l".to_vec().into(),
    }))
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(2), || {
            mirror
                .visible_lines()
                .iter()
                .any(|line| line.contains("LIVE-HELD LIVE-DONE"))
        }),
        "live hold release must publish combined text"
    );
    assert_eq!(mirror.sync_state().0, None);
    assert!(
        wait_until(Duration::from_secs(2), || {
            mirror.test_kitty_has_anim_deadline()
        }),
        "animation deadline must rearm after live render hold release"
    );
    let frame_after_release = mirror.test_kitty_image_current_frame(1).unwrap();
    assert!(
        wait_until(Duration::from_secs(2), || {
            mirror.test_kitty_image_current_frame(1) != Some(frame_after_release)
        }),
        "animation must continue advancing frames after render hold release"
    );
    drop((_view, mirror));
}

#[test]
fn kitty_original_stream_matches_single_vt_through_animation_edits_and_eviction() {
    let host = Arc::new(RecordingHost::default());
    let model = TerminalModel::new(
        host.clone(),
        "parity".into(),
        40,
        12,
        ModelOptions::default(),
    )
    .unwrap();
    let mut config = mirror_vt_config(
        40,
        12,
        CellSize::normalized(10, 20),
        100,
        true,
        false,
        false,
    );
    config.kitty_image_storage_limit = 32;
    let mut owner = vt::Terminal::new(&config).unwrap();
    config.enable_host_callbacks = true;
    let mut reference = vt::Terminal::new(&config).unwrap();
    let mut seq = 0;
    let mut frames_checked = 0;
    let mut saw_clipped_placement = false;
    let streams = [
        "\x1b_Ga=q,i=99,s=1,v=1,f=24;AQID\x1b\\",
        "\x1b_Ga=t,I=42,f=32,s=2,v=1;ChQe/ygyPIA=\x1b\\",
        "\x1b_Ga=p,I=42,p=3,x=1,w=1,h=1,z=-1_0,c=2,r=1\x1b\\",
        "\x1b_Ga=f,I=42,f=32,s=2,v=1,z=120;AP8A/wAA//8=\x1b\\",
        "\x1b_Ga=f,I=42,f=32,s=2,v=1,z=-1,m=1;CAkK/w==\x1b\\",
        "\x1b_Ga=p,I=42,p=9,C=1\x1b\\\x1b_Ga=a,I=42,c=2\x1b\\",
        "\x1b_Gm=0;CwwN/w==\x1b\\",
        "\x1b_Ga=c,I=42,r=2,c=3,w=1,h=1,C=1\x1b\\",
        "\x1b_Ga=f,I=42,r=3,f=32,s=1,v=1,X=1;AAAAfw==\x1b\\",
        "\x1b_Ga=a,I=42,c=1,s=3,r=1,z=80\x1b\\",
        "\x1b_Ga=a,I=42,c=2;!!!\x1b\\",
        "\x1b[?1049h\x1b_Ga=T,i=1,U=1,c=1,r=1,f=32,s=1,v=1;/wAA/w==\x1b\\\x1b[38;2;0;0;1m\u{10eeee}\u{305}\u{305}",
        "\x1b_Ga=d,d=I,i=1\x1b\\\x1b[?1049l",
        "\x1b_Ga=T,i=7,f=32,s=2,v=2;AAAAAAAAAAAAAAAAAAAAAA==\x1b\\",
        "\x1b_Ga=d,d=I,i=7\x1b\\",
        "\x1b_Ga=p,i=999\x1b\\",
    ];
    for stream in streams {
        reference.vt_write(stream.as_bytes());
        let mut items = model
            .scan_output_for_graphics(stream.as_bytes())
            .unwrap()
            .into_iter();
        let mut forwarded = Vec::new();
        while items.len() > 0 {
            seq += 1;
            let (_, batch) = model.feed_graphics_items(seq, items, Some(1));
            assert!(!batch.text.windows(3).any(|w| w == b"\x1b_G"));
            for frame in batch.owner {
                owner.vt_write(&frame);
                forwarded.extend(frame);
            }
            items = batch.remaining;
        }
        assert_eq!(forwarded, stream.as_bytes());
        assert_eq!(reference.take_effects(), owner.take_effects());
        assert_eq!(reference.cursor_pos(), owner.cursor_pos());
        let inventory = |term: &vt::Terminal| {
            let mut images = term.kitty_graphics_images();
            images.sort_by_key(|i| i.id);
            // Ghostty allocates generation and transmission IDs globally across VTs.
            for image in &mut images {
                image.generation = 0;
                image.transmission = 0;
            }
            images
        };
        let images = inventory(&reference);
        assert_eq!(images, inventory(&owner));
        for image in images {
            frames_checked = frames_checked.max(image.frame_count);
            for frame in 1..=image.frame_count {
                assert_eq!(
                    reference.kitty_image_frame_pixels(image.id, frame),
                    owner.kitty_image_frame_pixels(image.id, frame)
                );
                assert_eq!(
                    reference.kitty_image_frame_gap_ms(image.id, frame),
                    owner.kitty_image_frame_gap_ms(image.id, frame)
                );
            }
        }
        let placements = |term: &vt::Terminal| {
            let mut state = RenderState::new().unwrap();
            state.update(term).unwrap();
            let mut placements = state.collect_image_placements().unwrap();
            for placement in &mut placements {
                placement.image_generation = 0;
            }
            placements.sort_by_key(|p| (p.image_id, p.placement_id));
            placements
        };
        let expected = placements(&reference);
        saw_clipped_placement |= expected
            .iter()
            .any(|p| p.source_x == 1 && p.source_width == 1);
        assert_eq!(expected, placements(&owner));
    }
    assert!(saw_clipped_placement);
    assert_eq!(frames_checked, 3);
    assert!(owner.kitty_graphics_images().is_empty());
    model.flush_events();
    assert!(host.replies.lock().unwrap().is_empty());
}

#[test]
fn sync_session_title_abandons_pending_kitty_upload_on_both_screens() {
    let model = TerminalModel::new(
        Arc::new(RecordingHost::default()),
        "rebind-kitty".into(),
        40,
        12,
        ModelOptions::default(),
    )
    .unwrap();

    let mut seq = 0;
    let mut feed = |bytes: &[u8]| {
        seq += 1;
        let items = model.scan_output_for_graphics(bytes).unwrap();
        model.feed_graphics_items(seq, items.into_iter(), Some(1)).1
    };
    for enter in [b"\x1b[?1049h".as_slice(), b"\x1b[?1049l"] {
        let data = [enter, b"\x1b_Ga=T,i=1,s=1,v=2,m=1,q=2;AAAA\x1b\\"].concat();
        assert_eq!(feed(&data).owner.concat(), data);
    }
    model.sync_session_title("gen2".into(), || {});
    for enter in [b"\x1b[?1049h".as_slice(), b"\x1b[?1049l"] {
        let data = [enter, b"\x1b_Ga=t,i=2,s=1,v=1,q=2;AAAA\x1b\\"].concat();
        assert_eq!(feed(&data).fence, None);
    }
}

#[test]
fn vt_rep_reload_preserves_title_stack_and_replay_accepts_streamed_binary_snapshot() {
    struct NoopHost;
    impl TerminalHost for NoopHost {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    let model = TerminalModel::new(
        Arc::new(NoopHost),
        "title-rep-stream".into(),
        40,
        12,
        ModelOptions {
            cell_size: crate::kitty::CellSize::new(10, 20),
            ..Default::default()
        },
    )
    .unwrap();

    // Push title "outer", set title "inner", and write 'A' then overwrite with 'B' on row 1
    // after printing 'Z' on row 2 so VT replay's last printed char differs from host's previous_char ('Z').
    model.feed_output(
        1,
        b"\x1b]2;outer\x1b\\\x1b[22;2t\x1b]2;inner\x1b\\AB\x1b[2;1HZ\x1b[1;3H",
    );
    let vt_snap = model.snapshot_with_history(1, 100);
    assert_eq!(vt_snap.format, SnapshotFormat::Vt);
    assert_eq!(vt_snap.preceding_char, Some('Z'));

    // 1. Headless `replay::Terminal::from_snapshot` preserves title stack across REP reload.
    let mut replayed = crate::replay::Terminal::from_snapshot(&vt_snap).unwrap();
    assert_eq!(replayed.title_stack(), vec![Some("outer".to_owned())]);
    replayed.advance(b"\x1b[2b\x1b[23;2t");
    assert!(
        replayed.visible_lines()[0].starts_with("ABZZ"),
        "REP must repeat 'Z': {:?}",
        replayed.visible_lines()[0]
    );
    assert_eq!(
        replayed.vt().title(),
        "outer",
        "CSI 23;2 t must pop preserved title stack after REP reload"
    );

    // 2. `TerminalMirror` VT snapshot restore also preserves title stack across REP reload.
    struct SingleSnapTransport {
        snap: Mutex<Option<TerminalSnapshot>>,
    }
    struct IdleSub(Mutex<Option<mpsc::Receiver<()>>>);
    impl runner_core::protocol::terminal::TerminalSubscription for IdleSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            let rx = self.0.lock().unwrap().take();
            if let Some(rx) = rx {
                let _ = rx.recv();
            }
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
    }
    impl runner_core::protocol::Transport for SingleSnapTransport {
        fn attach_with_graphics(
            &self,
            _: &str,
            _: bool,
            _: u64,
        ) -> std::result::Result<TerminalAttachment, ClientError> {
            let (_tx, rx) = mpsc::channel();
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.snap.lock().unwrap().take().unwrap(),
                frames: Box::new(IdleSub(Mutex::new(Some(rx)))),
            })
        }
        fn attach(&self, id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            self.attach_with_graphics(id, true, 0)
        }
        fn call(
            &self,
            _: runner_core::protocol::Request,
        ) -> std::result::Result<runner_core::protocol::Response, ClientError> {
            Ok(runner_core::protocol::Response::terminal_metadata(Ok(
                TerminalMetadata::default(),
            )))
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            unreachable!()
        }
        fn input(&self, _: &str, _: &[u8]) -> std::result::Result<(), ClientError> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u64, _: u16, _: u16, _: u16, _: u16) {}
    }
    let mirror = TerminalMirror::attach(
        DaemonClient::new(Arc::new(SingleSnapTransport {
            snap: Mutex::new(Some(vt_snap)),
        }) as Arc<dyn runner_core::protocol::Transport>),
        "mirror-rep-title".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _v = mirror.view();
    assert_eq!(
        mirror.test_vt_title_and_stack(),
        ("inner".to_owned(), vec![Some("outer".to_owned())]),
        "mirror must preserve title stack across VT REP reload before pop"
    );
    mirror.test_feed(2, b"\x1b[2b\x1b[23;2t");
    assert!(
        mirror.visible_lines()[0].starts_with("ABZZ"),
        "mirror REP must repeat 'Z': {:?}",
        mirror.visible_lines()[0]
    );
    assert_eq!(
        mirror.test_vt_title_and_stack(),
        ("outer".to_owned(), Vec::new()),
        "mirror CSI 23;2 t must pop preserved title stack after VT REP reload"
    );
    drop((_v, mirror));

    // 3. `replay::Terminal::from_snapshot` accepts streamed local GhosttyBinary snapshots
    //    (both explicit SnapshotStream and a >4 MiB spilled snapshot with graphics).
    let raw_bin = model.snapshot(1);
    assert_eq!(raw_bin.format, SnapshotFormat::GhosttyBinary);
    let streamed_small = TerminalSnapshot {
        stream: Some(
            runner_core::protocol::terminal::SnapshotStream::from_reader(std::io::Cursor::new(
                raw_bin.bytes.clone(),
            )),
        ),
        bytes: Vec::new(),
        ..raw_bin
    };
    let from_small_stream = crate::replay::Terminal::from_snapshot(&streamed_small).unwrap();
    assert_eq!(
        from_small_stream.title_stack(),
        vec![Some("outer".to_owned())]
    );
    assert!(from_small_stream.visible_lines()[0].starts_with("AB"));

    let data = b"\x1b_Ga=T,i=99,f=32,s=1,v=1,C=1,q=2;AQIDBA==\x1b\\";
    let items = model.scan_output_for_graphics(data).unwrap();
    assert_eq!(
        model
            .feed_graphics_items(2, items.into_iter(), Some(1))
            .1
            .owner
            .concat(),
        data
    );
    let text_only = model.snapshot(2);
    assert_eq!(text_only.bytes.len(), raw_bin.bytes.len());
    assert_eq!(
        crate::replay::Terminal::from_snapshot(&text_only)
            .unwrap()
            .title_stack(),
        vec![Some("outer".to_owned())]
    );
}

#[test]
fn bridge_attach_does_not_block_palette_session_or_titles_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct NoopPushFrames;
    impl TerminalSubscription for NoopPushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }

    struct GatedAttachTransport {
        slow_gate: Mutex<Option<(Sender<()>, mpsc::Receiver<()>)>>,
        palette_calls: AtomicUsize,
        next_sub: AtomicU64,
    }
    impl Transport for GatedAttachTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { session_id } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata {
                        title: format!("title-{session_id}"),
                        ..Default::default()
                    })))
                }
                Request::terminal_palette { .. } => {
                    self.palette_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Response::terminal_palette(Ok(())))
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            if id == "slow" {
                let gate = self.slow_gate.lock().unwrap().take();
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv_timeout(Duration::from_secs(10));
                }
            }
            Ok(TerminalAttachment {
                subscriber_id: self.next_sub.fetch_add(1, Ordering::SeqCst),
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 1,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(NoopPushFrames),
            })
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let transport = Arc::new(GatedAttachTransport {
        slow_gate: Mutex::new(Some((entered_tx, release_rx))),
        palette_calls: AtomicUsize::new(0),
        next_sub: AtomicU64::new(1),
    });
    let bridge =
        TerminalBridge::new(DaemonClient::new(transport.clone()), Arc::new(|| {})).unwrap();
    let other = bridge.attach("other").unwrap();
    bridge.set_palette(palette::RUNNER);

    let slow_bridge = Arc::clone(&bridge);
    let slow_thread = thread::spawn(move || slow_bridge.attach("slow"));
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("slow attach must enter gated transport");

    // While `attach("slow")` is blocked on the transport, `set_palette` (both
    // unchanged and changed), `session("other")`, and `titles()` must return
    // immediately without waiting on `"slow"`.
    let started = Instant::now();
    bridge.set_palette(palette::RUNNER);
    let found = bridge
        .session("other")
        .expect("other mirror must be readable");
    assert_eq!(found.mirror_id(), other.mirror_id());
    let titles = bridge.titles();
    assert_eq!(titles.get("other").map(String::as_str), Some("title-other"));

    let mut updated_palette = palette::RUNNER;
    updated_palette.background = palette::Rgb {
        r: 12,
        g: 34,
        b: 56,
    };
    bridge.set_palette(updated_palette);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "bridge calls blocked while slow attach was in flight: {:?}",
        started.elapsed()
    );

    release_tx.send(()).unwrap();
    let slow = slow_thread
        .join()
        .unwrap()
        .expect("slow attach must succeed after gate opens");
    assert_eq!(
        slow.palette(),
        updated_palette,
        "in-flight attach must reconcile concurrent palette update"
    );
    assert_eq!(other.palette(), updated_palette);
}

#[test]
fn bridge_attach_single_flight_and_epoch_races_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{
        ClientError, ClientEvent, EventSubscription, Request, Response, Transport,
    };

    struct NoopPushFrames;
    impl TerminalSubscription for NoopPushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }

    type AttachGate = (Sender<()>, mpsc::Receiver<()>);
    struct SingleFlightTransport {
        gates: Mutex<HashMap<String, VecDeque<AttachGate>>>,
        attaches: Mutex<HashMap<String, usize>>,
        live_ids: Mutex<Vec<String>>,
        next_sub: AtomicU64,
    }
    impl SingleFlightTransport {
        fn push_gate(&self, id: &str) -> (mpsc::Receiver<()>, Sender<()>) {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            self.gates
                .lock()
                .unwrap()
                .entry(id.to_owned())
                .or_default()
                .push_back((entered_tx, release_rx));
            (entered_rx, release_tx)
        }
        fn attach_count(&self, id: &str) -> usize {
            self.attaches.lock().unwrap().get(id).copied().unwrap_or(0)
        }
    }
    impl Transport for SingleFlightTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                Request::session_live_ids {} => Ok(Response::session_live_ids(Ok(self
                    .live_ids
                    .lock()
                    .unwrap()
                    .clone()))),
                Request::terminal_palette { .. } => Ok(Response::terminal_palette(Ok(()))),
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let attempt = {
                let mut counts = self.attaches.lock().unwrap();
                let count = counts.entry(id.to_owned()).or_insert(0);
                *count += 1;
                *count
            };
            let gate = self
                .gates
                .lock()
                .unwrap()
                .get_mut(id)
                .and_then(VecDeque::pop_front);
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(10));
            }
            Ok(TerminalAttachment {
                subscriber_id: self.next_sub.fetch_add(1, Ordering::SeqCst),
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: attempt as u64,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: format!("ATTEMPT_{attempt}").into_bytes(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(NoopPushFrames),
            })
        }
    }

    let transport = Arc::new(SingleFlightTransport {
        gates: Mutex::default(),
        attaches: Mutex::default(),
        live_ids: Mutex::default(),
        next_sub: AtomicU64::new(1),
    });
    let (wake_tx, wake_rx) = mpsc::channel::<String>();
    let bridge = TerminalBridge::with_session_waker(
        DaemonClient::new(transport.clone()),
        Arc::new(move |id| {
            let _ = wake_tx.send(id.to_owned());
        }),
    )
    .unwrap();

    // Case 1: two concurrent `attach("same")` calls coalesce into one RPC and share the mirror.
    let (same_entered, same_release) = transport.push_gate("same");
    let b1 = Arc::clone(&bridge);
    let t1 = thread::spawn(move || b1.attach("same"));
    same_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("first caller must enter attach");
    let b2 = Arc::clone(&bridge);
    let t2 = thread::spawn(move || b2.attach("same"));
    // Wait until the second caller is queued as waiter (4 strong refs:
    // `sessions.attaching` map + leader `entry` + `AttachGuard` + waiter `entry`).
    let started = Instant::now();
    while Arc::strong_count(
        bridge
            .sessions
            .lock()
            .unwrap()
            .attaching
            .get("same")
            .unwrap(),
    ) < 4
    {
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::yield_now();
    }
    assert_eq!(transport.attach_count("same"), 1);
    same_release.send(()).unwrap();
    let m1 = t1.join().unwrap().unwrap();
    let m2 = t2.join().unwrap().unwrap();
    assert_eq!(m1.mirror_id(), m2.mirror_id());
    assert_eq!(transport.attach_count("same"), 1);

    // Case 2: `session/exit` arriving while `attach("exiting")` is in flight rejects the
    // stale attach and leaves `bridge.session("exiting") == None`.
    let (exit_entered, exit_release) = transport.push_gate("exiting");
    let b_exit = Arc::clone(&bridge);
    let t_exit = thread::spawn(move || b_exit.attach("exiting"));
    exit_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("exiting attach must enter transport");
    bridge.handle_event(&ClientEvent {
        name: "session/exit".into(),
        payload: serde_json::json!({"session_id": "exiting"}),
    });
    exit_release.send(()).unwrap();
    assert!(
        t_exit.join().unwrap().is_err(),
        "stale attach across session/exit must return Err"
    );
    assert!(
        bridge.session("exiting").is_none(),
        "stale mirror must never leak into bridge.sessions after session/exit"
    );

    // Case 3: `session/spawned` (respawn) arriving while epoch-0 attach is blocked must
    // attach epoch-1 immediately without waiting on the stale RPC, and the later epoch-0
    // completion must not clobber the epoch-1 mirror.
    let (respawn0_entered, respawn0_release) = transport.push_gate("respawn");
    let b_respawn = Arc::clone(&bridge);
    let t_respawn0 = thread::spawn(move || b_respawn.attach("respawn"));
    respawn0_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("epoch-0 attach must enter transport");
    bridge.handle_event(&ClientEvent {
        name: "session/spawned".into(),
        payload: serde_json::json!({"session_id": "respawn"}),
    });
    // Wait for epoch-1 background attach to wake and publish while epoch-0 is STILL blocked.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "epoch-1 respawn attach timed out");
        if wake_rx.recv_timeout(remaining).ok().as_deref() == Some("respawn")
            && bridge.session("respawn").is_some()
        {
            break;
        }
    }
    let epoch1 = bridge
        .session("respawn")
        .expect("epoch-1 mirror must be installed before epoch-0 finishes");
    assert_eq!(epoch1.visible_lines()[0], "ATTEMPT_2");

    respawn0_release.send(()).unwrap();
    assert!(
        t_respawn0.join().unwrap().is_err(),
        "superseded epoch-0 attach must return Err"
    );
    let after = bridge
        .session("respawn")
        .expect("epoch-1 mirror must remain installed");
    assert_eq!(after.mirror_id(), epoch1.mirror_id());
    assert_eq!(after.visible_lines()[0], "ATTEMPT_2");

    // Case 4: an old-socket attach completing after `daemon/reconnected` must NOT be
    // joined by the reconnect wave and must NOT overwrite or publish its stale mirror.
    let (old_sock_entered, old_sock_release) = transport.push_gate("reconn-race");
    let b_old = Arc::clone(&bridge);
    let t_old = thread::spawn(move || b_old.attach("reconn-race"));
    old_sock_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("old-socket attach must enter transport");
    *transport.live_ids.lock().unwrap() = vec!["reconn-race".into()];
    bridge.handle_event(&ClientEvent {
        name: "daemon/reconnected".into(),
        payload: serde_json::json!({"same_daemon": true}),
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(m) = bridge.session("reconn-race") {
            assert_eq!(m.visible_lines()[0], "ATTEMPT_2");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "reconnect wave must attach reconn-race on the new socket without joining old attach"
        );
        thread::yield_now();
    }
    let fresh_after_reconnect = bridge.session("reconn-race").unwrap();
    old_sock_release.send(()).unwrap();
    let old_caller_result = t_old.join().unwrap().unwrap();
    assert_eq!(
        old_caller_result.mirror_id(),
        fresh_after_reconnect.mirror_id(),
        "old-socket attach must observe the fresh post-reconnect mirror, never its stale one"
    );
    assert_eq!(
        bridge.session("reconn-race").unwrap().mirror_id(),
        fresh_after_reconnect.mirror_id()
    );
    assert_eq!(
        bridge.session("reconn-race").unwrap().visible_lines()[0],
        "ATTEMPT_2"
    );

    // Case 5: a late stale claim (`expected_epoch = Some(0)`) racing a fresh epoch-1 claim
    // must fail atomically without displacing the epoch-1 in-flight entry, so a second
    // epoch-1 caller still joins the single epoch-1 attach.
    let (fresh_entered, fresh_release) = transport.push_gate("late-claim");
    bridge.handle_event(&ClientEvent {
        name: "session/spawned".into(),
        payload: serde_json::json!({"session_id": "late-claim"}),
    });
    fresh_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("epoch-1 spawned attach must enter transport");
    let current_conn_gen = bridge.sessions.lock().unwrap().conn_generation;
    assert!(
        bridge
            .attach_inner("late-claim", Some(0), Some(current_conn_gen))
            .is_err(),
        "stale epoch-0 claim must be rejected atomically"
    );
    let b_join = Arc::clone(&bridge);
    let t_join = thread::spawn(move || b_join.attach("late-claim"));
    let started = Instant::now();
    while Arc::strong_count(
        bridge
            .sessions
            .lock()
            .unwrap()
            .attaching
            .get("late-claim")
            .unwrap(),
    ) < 4
    {
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::yield_now();
    }
    assert_eq!(
        transport.attach_count("late-claim"),
        1,
        "stale claim must not have evicted the epoch-1 in-flight entry"
    );
    fresh_release.send(()).unwrap();
    let joined = t_join.join().unwrap().unwrap();
    assert_eq!(joined.visible_lines()[0], "ATTEMPT_1");
    assert_eq!(transport.attach_count("late-claim"), 1);

    // Also verify a pinned `session/spawned` claim whose session already exited never attaches.
    bridge.handle_event(&ClientEvent {
        name: "session/exit".into(),
        payload: serde_json::json!({"session_id": "exited-before-claim"}),
    });
    let exited_epoch = bridge
        .sessions
        .lock()
        .unwrap()
        .epochs
        .get("exited-before-claim")
        .copied()
        .unwrap();
    assert!(bridge
        .attach_inner(
            "exited-before-claim",
            Some(exited_epoch - 1),
            Some(current_conn_gen)
        )
        .is_err());
    assert_eq!(transport.attach_count("exited-before-claim"), 0);
}

#[test]
fn mirror_async_resync_and_metadata_do_not_block_ui_or_shutdown_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;
    struct PushQueue {
        sink: Mutex<Option<SharedFrameSink>>,
    }
    struct PushFrames {
        queue: Arc<PushQueue>,
        on_drop: Option<Sender<()>>,
    }
    impl Drop for PushFrames {
        fn drop(&mut self) {
            if let Some(tx) = self.on_drop.take() {
                let _ = tx.send(());
            }
        }
    }
    impl TerminalSubscription for PushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push-only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            *self.queue.sink.lock().unwrap() = Some(Arc::from(sink));
            true
        }
    }

    type RpcGate = (Sender<()>, mpsc::Receiver<()>);
    type AttachSpec = (Option<RpcGate>, String, Option<Sender<()>>);
    struct GatedMirrorTransport {
        attach_gates: Mutex<VecDeque<AttachSpec>>,
        metadata_gate: Mutex<Option<RpcGate>>,
        queues: Mutex<Vec<Arc<PushQueue>>>,
        next_sub: AtomicU64,
    }
    impl Transport for GatedMirrorTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    let gate = self.metadata_gate.lock().unwrap().take();
                    if let Some((entered, release)) = gate {
                        let _ = entered.send(());
                        let _ = release.recv_timeout(Duration::from_secs(10));
                    }
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                Request::terminal_configure { .. } => Ok(Response::terminal_configure(Ok(()))),
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let (gate, text, on_drop) = self.attach_gates.lock().unwrap().pop_front().unwrap_or((
                None,
                "DEFAULT".into(),
                None,
            ));
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(10));
            }
            let q = Arc::new(PushQueue {
                sink: Mutex::new(None),
            });
            self.queues.lock().unwrap().push(Arc::clone(&q));
            let sub = self.next_sub.fetch_add(1, Ordering::SeqCst);
            Ok(TerminalAttachment {
                subscriber_id: sub,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: sub * 10,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: text.into_bytes(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(PushFrames { queue: q, on_drop }),
            })
        }
    }

    // Subcase A + C: blocked resync RPC does not block UI operations, stale generation is
    // discarded after `reattach()`, and `drop(mirror)` returns immediately even while a
    // second resync RPC is still blocked.
    {
        let (resync1_entered_tx, resync1_entered_rx) = mpsc::channel();
        let (resync1_release_tx, resync1_release_rx) = mpsc::channel();
        let (stale_dropped_tx, stale_dropped_rx) = mpsc::channel();
        let (resync2_entered_tx, resync2_entered_rx) = mpsc::channel();
        let (resync2_release_tx, resync2_release_rx) = mpsc::channel();
        let mut attach_gates = VecDeque::new();
        attach_gates.push_back((None, "INITIAL".into(), None));
        attach_gates.push_back((
            Some((resync1_entered_tx, resync1_release_rx)),
            "STALE_RESYNC".into(),
            Some(stale_dropped_tx),
        ));
        attach_gates.push_back((None, "FRESH_REATTACH".into(), None));
        attach_gates.push_back((
            Some((resync2_entered_tx, resync2_release_rx)),
            "RESYNC_DURING_DROP".into(),
            None,
        ));
        let transport = Arc::new(GatedMirrorTransport {
            attach_gates: Mutex::new(attach_gates),
            metadata_gate: Mutex::new(None),
            queues: Mutex::new(Vec::new()),
            next_sub: AtomicU64::new(1),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "resync-nonblocking".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let _view = mirror.view();

        let sink1 = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(!sink1(Some(TerminalFrame::Resync)));
        resync1_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("async resync #1 must enter attach_for_sync off-actor");

        // All UI reads/config writes must complete immediately while resync #1 is blocked.
        let started = Instant::now();
        let snap = mirror.viewport_snapshot();
        assert_eq!(snap.view().visible_lines()[0], "INITIAL");
        let _ = mirror.mode();
        let mut alt_palette = palette::RUNNER;
        alt_palette.foreground = palette::Rgb { r: 1, g: 2, b: 3 };
        mirror.set_palette(alt_palette);
        mirror.configure(500, CursorShape::Beam, false);
        mirror.flush();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "mirror UI operations blocked during in-flight resync: {:?}",
            started.elapsed()
        );

        // `reattach()` advances `resync_generation`; releasing stale resync #1 afterwards
        // must NOT overwrite `"FRESH_REATTACH"` or install its subscription.
        mirror.reattach().unwrap();
        assert_eq!(mirror.visible_lines()[0], "FRESH_REATTACH");
        let sink_reattach = transport.queues.lock().unwrap()[1]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();

        resync1_release_tx.send(()).unwrap();
        // Wait for the stale attachment's frames handle to be dropped by `complete_resync`
        // (proving `CompleteResync` was actually delivered and discarded by the actor).
        stale_dropped_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stale CompleteResync attachment must be delivered and discarded");
        mirror.flush();
        assert_eq!(
            mirror.visible_lines()[0],
            "FRESH_REATTACH",
            "stale CompleteResync must be ignored after reattach"
        );
        assert!(
            transport.queues.lock().unwrap()[2]
                .sink
                .lock()
                .unwrap()
                .is_none(),
            "stale CompleteResync must not install its subscription"
        );

        // Trigger resync #2 on the active `reattach` subscription, then drop `mirror` while
        // resync #2 is still blocked on the transport: `drop(mirror)` must return immediately.
        assert!(!sink_reattach(Some(TerminalFrame::Resync)));
        resync2_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("async resync #2 must enter attach_for_sync off-actor");
        drop(_view);
        let drop_started = Instant::now();
        drop(mirror);
        assert!(
            drop_started.elapsed() < Duration::from_secs(2),
            "mirror Drop blocked on in-flight resync RPC: {:?}",
            drop_started.elapsed()
        );
        resync2_release_tx.send(()).unwrap();
    }

    // Subcase B: blocked `terminal_metadata` RPC does not block UI operations, output,
    // or `drop(mirror)` shutdown.
    {
        let transport = Arc::new(GatedMirrorTransport {
            attach_gates: Mutex::new(VecDeque::from([(None, "META_INIT".into(), None)])),
            metadata_gate: Mutex::new(None),
            queues: Mutex::new(Vec::new()),
            next_sub: AtomicU64::new(1),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "metadata-nonblocking".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let _view = mirror.view();

        let (meta_entered_tx, meta_entered_rx) = mpsc::channel();
        let (meta_release_tx, meta_release_rx) = mpsc::channel();
        *transport.metadata_gate.lock().unwrap() = Some((meta_entered_tx, meta_release_rx));

        let sink = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        let (drained, drained_rx) = mpsc::channel();
        mirror.test_set_after_drain_slice(Some(Arc::new(move || {
            let _ = drained.send(());
        })));
        let before = mirror.shared.metadata_state.lock().unwrap().requested_seq;
        assert!(sink(Some(TerminalFrame::Output {
            seq: 11,
            bytes: b"\r\nLIVE_OUTPUT".to_vec().into(),
        })));
        drained_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            mirror.shared.metadata_state.lock().unwrap().requested_seq,
            before
        );
        assert!(mirror
            .visible_lines()
            .iter()
            .any(|line| line.contains("LIVE_OUTPUT")));
        mirror.shared.request_metadata_refresh(true);
        meta_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("off-actor metadata refresh must enter transport");

        let started = Instant::now();
        let snap = mirror.viewport_snapshot();
        assert!(snap
            .view()
            .visible_lines()
            .iter()
            .any(|l| l.contains("LIVE_OUTPUT")));
        let _ = mirror.mode();
        mirror.set_palette(palette::RUNNER);
        mirror.configure(1000, CursorShape::Underline, true);
        mirror.flush();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "mirror UI operations blocked during in-flight metadata RPC: {:?}",
            started.elapsed()
        );

        drop(_view);
        let drop_started = Instant::now();
        drop(mirror);
        assert!(
            drop_started.elapsed() < Duration::from_secs(2),
            "mirror Drop blocked on in-flight metadata RPC: {:?}",
            drop_started.elapsed()
        );
        meta_release_tx.send(()).unwrap();
    }
}

#[test]
fn mirror_configure_and_palette_dedup_issue_zero_commands_and_rpcs_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct NoopPushFrames;
    impl TerminalSubscription for NoopPushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }

    struct CountingTransport {
        configure_calls: AtomicUsize,
        configure_tx: Mutex<Option<Sender<()>>>,
    }
    impl Transport for CountingTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                Request::terminal_configure { .. } => {
                    self.configure_calls.fetch_add(1, Ordering::SeqCst);
                    if let Some(tx) = self.configure_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    Ok(Response::terminal_configure(Ok(())))
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 1,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(NoopPushFrames),
            })
        }
    }

    let (cfg_tx, cfg_rx) = mpsc::channel();
    let transport = Arc::new(CountingTransport {
        configure_calls: AtomicUsize::new(0),
        configure_tx: Mutex::new(Some(cfg_tx)),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(transport.clone()),
        "dedup".into(),
        Arc::new(|| {}),
    )
    .unwrap();

    let mut custom_palette = palette::RUNNER;
    custom_palette.cursor = palette::Rgb {
        r: 200,
        g: 100,
        b: 50,
    };
    mirror.configure(5000, CursorShape::Beam, true);
    mirror.set_palette(custom_palette);
    cfg_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("initial configure must issue one daemon RPC");
    mirror.flush();

    let cmds_before = mirror.test_actor_commands_handled();
    let rpcs_before = transport.configure_calls.load(Ordering::SeqCst);
    assert_eq!(rpcs_before, 1);

    for _ in 0..10 {
        mirror.configure(5000, CursorShape::Beam, true);
        mirror.set_palette(custom_palette);
    }
    mirror.flush();

    assert_eq!(
        mirror.test_actor_commands_handled(),
        cmds_before,
        "unchanged configure/set_palette must issue 0 actor commands"
    );
    assert_eq!(
        transport.configure_calls.load(Ordering::SeqCst),
        rpcs_before,
        "unchanged configure must issue 0 daemon RPCs"
    );
}

#[test]
fn reconnect_palette_and_configure_rpcs_do_not_block_ui_and_preserve_order_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalPalette, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct NoopPushFrames;
    impl TerminalSubscription for NoopPushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }

    type RpcGate = (Sender<()>, mpsc::Receiver<()>);
    struct GatedConfigTransport {
        palette_gate: Mutex<Option<RpcGate>>,
        configure_gate: Mutex<Option<RpcGate>>,
        fail_next_configure: AtomicBool,
        palettes_sent: Mutex<Vec<TerminalPalette>>,
        configures_sent: Mutex<Vec<(usize, String)>>,
        configure_done: Mutex<VecDeque<Sender<()>>>,
        next_sub: AtomicU64,
    }
    impl Transport for GatedConfigTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                Request::session_live_ids {} => {
                    Ok(Response::session_live_ids(Ok(vec!["p1".into()])))
                }
                Request::terminal_palette { palette } => {
                    if let Some((entered, release)) = self.palette_gate.lock().unwrap().take() {
                        let _ = entered.send(());
                        let _ = release.recv_timeout(Duration::from_secs(10));
                    }
                    self.palettes_sent.lock().unwrap().push(palette);
                    Ok(Response::terminal_palette(Ok(())))
                }
                Request::terminal_configure {
                    scrollback, shape, ..
                } => {
                    if let Some((entered, release)) = self.configure_gate.lock().unwrap().take() {
                        let _ = entered.send(());
                        let _ = release.recv_timeout(Duration::from_secs(10));
                    }
                    self.configures_sent
                        .lock()
                        .unwrap()
                        .push((scrollback, shape));
                    let failed = self.fail_next_configure.swap(false, Ordering::SeqCst);
                    if let Some(done) = self.configure_done.lock().unwrap().pop_front() {
                        let _ = done.send(());
                    }
                    if failed {
                        Err(ClientError::msg("transient configure failure"))
                    } else {
                        Ok(Response::terminal_configure(Ok(())))
                    }
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let sub = self.next_sub.fetch_add(1, Ordering::SeqCst);
            Ok(TerminalAttachment {
                subscriber_id: sub,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: sub,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: b"OK".to_vec(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(NoopPushFrames),
            })
        }
    }

    let transport = Arc::new(GatedConfigTransport {
        palette_gate: Mutex::new(None),
        configure_gate: Mutex::new(None),
        fail_next_configure: AtomicBool::new(false),
        palettes_sent: Mutex::default(),
        configures_sent: Mutex::default(),
        configure_done: Mutex::default(),
        next_sub: AtomicU64::new(1),
    });
    let bridge =
        TerminalBridge::with_session_waker(DaemonClient::new(transport.clone()), Arc::new(|_| {}))
            .unwrap();
    let mirror = bridge.attach("p1").unwrap();

    let mut pal_a = palette::RUNNER;
    pal_a.foreground = palette::Rgb {
        r: 10,
        g: 20,
        b: 30,
    };
    let mut pal_b = palette::RUNNER;
    pal_b.foreground = palette::Rgb {
        r: 40,
        g: 50,
        b: 60,
    };
    let mut pal_c = palette::RUNNER;
    pal_c.foreground = palette::Rgb {
        r: 70,
        g: 80,
        b: 90,
    };

    // Subcase A: reconnect `terminal_palette` gated must not block UI unchanged OR changed
    // `set_palette` fast paths, and daemon + mirror must converge to the newest palette.
    bridge.set_palette(pal_a);
    bridge.flush_worker();

    let (pal_entered_tx, pal_entered_rx) = mpsc::channel();
    let (pal_release_tx, pal_release_rx) = mpsc::channel();
    *transport.palette_gate.lock().unwrap() = Some((pal_entered_tx, pal_release_rx));
    bridge.handle_event(&ClientEvent {
        name: "daemon/reconnected".into(),
        payload: serde_json::json!({"same_daemon": true}),
    });
    pal_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reconnect wave must enter terminal_palette");

    let started = Instant::now();
    bridge.set_palette(pal_a); // unchanged fast path
    bridge.set_palette(pal_b); // changed path
    bridge.set_palette(pal_c); // newer changed path
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "bridge.set_palette blocked while reconnect terminal_palette RPC was outstanding: {:?}",
        started.elapsed()
    );
    assert_eq!(mirror.palette().foreground, pal_c.foreground);

    // Out-of-order versioned mirror fanout must never overwrite a newer version with an older one,
    // and the actor's applied palette must match the mirror cache after a barrier.
    let current_ver = bridge.palette.lock().unwrap().version;
    mirror.set_bridge_palette(pal_a, current_ver.saturating_sub(1));
    assert_eq!(mirror.palette().foreground, pal_c.foreground);
    let (actor_pal, _, _, _) = mirror.test_actor_applied_state();
    assert_eq!(
        actor_pal.foreground, pal_c.foreground,
        "MirrorActor must have applied pal_c, not older pal_a"
    );

    // Concurrent palette & configure updates across threads must never leave the actor
    // diverged from the mirror cache.
    {
        let m1 = Arc::clone(&mirror);
        let m2 = Arc::clone(&mirror);
        let t1 = thread::spawn(move || {
            for i in 0..32u8 {
                let mut p = palette::RUNNER;
                p.foreground = palette::Rgb { r: i, g: 1, b: 2 };
                m1.set_palette(p);
                m1.configure(600 + usize::from(i), CursorShape::Block, i % 2 == 0);
            }
        });
        let t2 = thread::spawn(move || {
            for i in 0..32u8 {
                let mut p = palette::RUNNER;
                p.foreground = palette::Rgb { r: 200, g: i, b: 3 };
                m2.set_palette(p);
                m2.configure(800 + usize::from(i), CursorShape::Beam, i % 2 == 1);
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();
        let (actor_pal, actor_scrollback, actor_shape, actor_blinking) =
            mirror.test_actor_applied_state();
        assert_eq!(
            actor_pal,
            mirror.palette(),
            "actor applied palette must match cache after concurrent set_palette"
        );
        assert_eq!(
            Some((actor_scrollback, actor_shape, actor_blinking)),
            mirror.shared.configure.lock().unwrap().local,
            "actor applied configure must match cache after concurrent configure"
        );
        let cursor = mirror.cursor_style();
        assert_eq!(cursor.shape, actor_shape);
        assert_eq!(cursor.blinking, actor_blinking);
        // Restore pal_c for the reconnect daemon assertion below.
        bridge.set_palette(pal_c);
    }

    pal_release_tx.send(()).unwrap();
    bridge.flush_worker();
    // Wait until any configure worker spawned by the concurrency sweep goes idle.
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror.shared.configure.lock().unwrap().in_flight {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let last_sent = transport
        .palettes_sent
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap();
    assert_eq!(
        last_sent.foreground,
        [pal_c.foreground.r, pal_c.foreground.g, pal_c.foreground.b],
        "daemon must receive the newest palette last"
    );

    // Subcase B: reattach `terminal_configure` gated must not block foreground `configure`
    // (unchanged or changed), and daemon + actor must converge to the newer foreground config.
    let (cfg1_tx, cfg1_rx) = mpsc::channel();
    transport.configure_done.lock().unwrap().push_back(cfg1_tx);
    mirror.configure(500, CursorShape::Block, true);
    cfg1_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("initial configure RPC must complete");

    let (cfg_entered_tx, cfg_entered_rx) = mpsc::channel();
    let (cfg_release_tx, cfg_release_rx) = mpsc::channel();
    let (cfg_reattach_done_tx, cfg_reattach_done_rx) = mpsc::channel();
    let (cfg_new_done_tx, cfg_new_done_rx) = mpsc::channel();
    *transport.configure_gate.lock().unwrap() = Some((cfg_entered_tx, cfg_release_rx));
    {
        let mut done = transport.configure_done.lock().unwrap();
        done.push_back(cfg_reattach_done_tx);
        done.push_back(cfg_new_done_tx);
    }

    mirror.reattach().unwrap();
    cfg_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reattach must replay terminal_configure via async publisher");

    let started = Instant::now();
    mirror.configure(500, CursorShape::Block, true); // unchanged fast path
    mirror.configure(900, CursorShape::Beam, false); // newer foreground change
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "mirror.configure blocked while reattach terminal_configure was outstanding: {:?}",
        started.elapsed()
    );

    cfg_release_tx.send(()).unwrap();
    cfg_reattach_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reattach configure RPC must finish");
    cfg_new_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("newer foreground configure RPC must follow reattach replay");
    assert_eq!(
        transport.configures_sent.lock().unwrap().last().cloned(),
        Some((900, "beam".into()))
    );
    let (_, actor_scrollback, actor_shape, actor_blinking) = mirror.test_actor_applied_state();
    assert_eq!(
        (actor_scrollback, actor_shape, actor_blinking),
        (900, CursorShape::Beam, false)
    );
    assert_eq!(mirror.cursor_style().shape, CursorShape::Beam);
    assert!(!mirror.cursor_style().blinking);

    // Subcase C: a failed `terminal_configure` RPC must NOT mark settings applied (so a later
    // identical `configure` retries the daemon RPC with 0 extra actor commands), and must NOT
    // tight-loop on failure.
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror.shared.configure.lock().unwrap().in_flight {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let (fail_done_tx, fail_done_rx) = mpsc::channel();
    transport.fail_next_configure.store(true, Ordering::SeqCst);
    transport
        .configure_done
        .lock()
        .unwrap()
        .push_back(fail_done_tx);
    mirror.configure(777, CursorShape::Underline, false);
    fail_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("failing configure RPC must run once");
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror.shared.configure.lock().unwrap().in_flight {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(
        mirror.shared.configure.lock().unwrap().daemon_applied,
        None,
        "failed RPC must mark daemon_applied unknown"
    );
    // Flush the actor before sampling the baseline so the first Configure command
    // has already been counted on the actor thread.
    mirror.flush();
    let cmds_after_fail = mirror.test_actor_commands_handled();
    let sends_after_fail = transport.configures_sent.lock().unwrap().len();

    // Same-value configure retries the daemon RPC without resending actor work.
    let (retry_done_tx, retry_done_rx) = mpsc::channel();
    transport
        .configure_done
        .lock()
        .unwrap()
        .push_back(retry_done_tx);
    mirror.configure(777, CursorShape::Underline, false);
    retry_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("same-value configure must retry after prior RPC failure");
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror.shared.configure.lock().unwrap().in_flight {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    mirror.flush();
    assert_eq!(
        mirror.test_actor_commands_handled(),
        cmds_after_fail,
        "retrying failed daemon configure with identical values must issue 0 actor commands"
    );
    assert_eq!(
        transport.configures_sent.lock().unwrap().len(),
        sends_after_fail + 1
    );
    assert_eq!(
        mirror.shared.configure.lock().unwrap().daemon_applied,
        Some((777, "underline"))
    );

    // Once applied, a further identical configure issues 0 actor commands and 0 RPCs.
    mirror.configure(777, CursorShape::Underline, false);
    mirror.flush();
    assert_eq!(mirror.test_actor_commands_handled(), cmds_after_fail);
    assert_eq!(
        transport.configures_sent.lock().unwrap().len(),
        sends_after_fail + 1
    );

    // Subcase D: A (777/underline) acknowledged, B (888/beam) recorded by mock daemon but
    // reply fails (simulating reply timeout after server applied B), then A requested again
    // must send A to the daemon because B's error cleared `daemon_applied` to unknown.
    let (b_done_tx, b_done_rx) = mpsc::channel();
    transport.fail_next_configure.store(true, Ordering::SeqCst);
    transport
        .configure_done
        .lock()
        .unwrap()
        .push_back(b_done_tx);
    mirror.configure(888, CursorShape::Beam, true);
    b_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("B configure RPC must be sent to mock daemon");
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror.shared.configure.lock().unwrap().in_flight {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(
        transport.configures_sent.lock().unwrap().last().cloned(),
        Some((888, "beam".into()))
    );
    assert_eq!(
        mirror.shared.configure.lock().unwrap().daemon_applied,
        None,
        "failed B reply must clear prior A daemon_applied"
    );

    let (restore_a_tx, restore_a_rx) = mpsc::channel();
    transport
        .configure_done
        .lock()
        .unwrap()
        .push_back(restore_a_tx);
    mirror.configure(777, CursorShape::Underline, false);
    restore_a_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("restoring A after failed B must still send A to daemon");
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror.shared.configure.lock().unwrap().in_flight {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(
        transport.configures_sent.lock().unwrap().last().cloned(),
        Some((777, "underline".into())),
        "final daemon configure call must be A"
    );
    assert_eq!(
        mirror.shared.configure.lock().unwrap().daemon_applied,
        Some((777, "underline"))
    );
    let (_, actor_scrollback, actor_shape, actor_blinking) = mirror.test_actor_applied_state();
    assert_eq!(
        (actor_scrollback, actor_shape, actor_blinking),
        (777, CursorShape::Underline, false)
    );
}

#[test]
fn streamed_snapshot_stages_off_actor_including_stale_and_reattach_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, SnapshotStream, SnapshotStreamSink, TerminalAttachment, TerminalSnapshot,
        TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    fn encode_binary_text(text: &str) -> Vec<u8> {
        let mut term = new_mirror_terminal(
            40,
            4,
            CellSize::default(),
            100,
            false,
            false,
            false,
            palette::RUNNER,
            CursorShape::Block,
            true,
        )
        .unwrap();
        term.vt_write(text.as_bytes());
        let _ = term.take_effects();
        term.encode_snapshot().unwrap()
    }

    type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;
    struct PushQueue {
        sink: Mutex<Option<SharedFrameSink>>,
    }
    struct PushFrames {
        queue: Arc<PushQueue>,
        on_drop: Option<Sender<()>>,
    }
    impl Drop for PushFrames {
        fn drop(&mut self) {
            if let Some(tx) = self.on_drop.take() {
                let _ = tx.send(());
            }
        }
    }
    impl TerminalSubscription for PushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push-only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            *self.queue.sink.lock().unwrap() = Some(Arc::from(sink));
            true
        }
    }

    enum AttachPayload {
        Vt(String),
        StagedStream {
            stream: SnapshotStream,
            header_sent: Sender<()>,
            on_drop: Option<Sender<()>>,
        },
    }

    struct StreamSnapshotTransport {
        attaches: Mutex<VecDeque<AttachPayload>>,
        queues: Mutex<Vec<Arc<PushQueue>>>,
        next_sub: AtomicU64,
    }
    impl Transport for StreamSnapshotTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                Request::terminal_configure { .. } => Ok(Response::terminal_configure(Ok(()))),
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let payload = self
                .attaches
                .lock()
                .unwrap()
                .pop_front()
                .expect("test attach payload");
            let q = Arc::new(PushQueue {
                sink: Mutex::new(None),
            });
            self.queues.lock().unwrap().push(Arc::clone(&q));
            let sub = self.next_sub.fetch_add(1, Ordering::SeqCst);
            match payload {
                AttachPayload::Vt(text) => Ok(TerminalAttachment {
                    subscriber_id: sub,
                    snapshot: TerminalSnapshot {
                        graphics_owner: false,
                        remote_graphics: false,
                        seq: sub * 10,
                        format: SnapshotFormat::Vt,
                        unavailable: false,
                        cols: 40,
                        rows: 4,
                        cell_width: 0,
                        cell_height: 0,
                        bytes: text.into_bytes(),
                        title_stack: Vec::new(),
                        stream: None,
                        unfinished_len: 0,
                        preceding_char: None,
                        activity: None,
                        controller: Default::default(),
                    },
                    frames: Box::new(PushFrames {
                        queue: q,
                        on_drop: None,
                    }),
                }),
                AttachPayload::StagedStream {
                    stream,
                    header_sent,
                    on_drop,
                } => {
                    let _ = header_sent.send(());
                    Ok(TerminalAttachment {
                        subscriber_id: sub,
                        snapshot: TerminalSnapshot {
                            graphics_owner: false,
                            remote_graphics: false,
                            seq: sub * 10,
                            format: SnapshotFormat::GhosttyBinary,
                            unavailable: false,
                            cols: 40,
                            rows: 4,
                            cell_width: 0,
                            cell_height: 0,
                            bytes: Vec::new(),
                            title_stack: Vec::new(),
                            stream: Some(stream),
                            unfinished_len: 0,
                            preceding_char: None,
                            activity: None,
                            controller: Default::default(),
                        },
                        frames: Box::new(PushFrames { queue: q, on_drop }),
                    })
                }
            }
        }
    }

    fn feed_chunked(sink: &SnapshotStreamSink, blob: &[u8]) {
        for chunk in blob.chunks(32) {
            assert!(sink.push(chunk.to_vec()));
        }
        sink.finish();
    }

    fn feed_paced(sink: &SnapshotStreamSink, blob: &[u8], window: usize) {
        for chunk in blob.chunks(32) {
            let max_before = window.saturating_sub(chunk.len());
            assert!(
                sink.wait_until_staged_at_most(max_before, Duration::from_secs(5)),
                "background drain must consume staged bytes so delivery stays under window ({} staged)",
                sink.staged_bytes()
            );
            assert!(sink.push(chunk.to_vec()));
        }
        sink.finish();
    }

    // Small `ram_limit = 64` forces spill-file staging even on a small binary snapshot.
    let stale_blob = encode_binary_text("STALE_STREAM");
    let reattach_blob = encode_binary_text("REATTACH_STREAM");
    // Larger valid binary snapshot exceeding a tiny 128 B unread-backlog window.
    let large_text: String = (0..30)
        .map(|i| format!("LINE_{i:02}_PACED_STREAM_1626\r\n"))
        .collect::<String>()
        + "LARGE_STREAM_TAIL";
    let large_blob = encode_binary_text(&large_text);
    assert!(stale_blob.len() > 64);
    assert!(reattach_blob.len() > 64);
    assert!(
        large_blob.len() > 256,
        "large snapshot ({} B) must exceed 2x the 128 B staging window",
        large_blob.len()
    );

    let (stale_sink, stale_stream) = SnapshotStream::staged(64, 1024 * 1024);
    let (stale_hdr_tx, stale_hdr_rx) = mpsc::channel();
    let (stale_drop_tx, stale_drop_rx) = mpsc::channel();

    let (reattach_sink, reattach_stream) = SnapshotStream::staged(64, 1024 * 1024);
    let (reattach_hdr_tx, reattach_hdr_rx) = mpsc::channel();

    // Window = 128 B (`ram_limit = 64`, `max_staged_bytes = 128`), strictly smaller than `large_blob`.
    let (paced_sink, paced_stream) = SnapshotStream::staged(64, 128);
    let (paced_hdr_tx, paced_hdr_rx) = mpsc::channel();

    let transport = Arc::new(StreamSnapshotTransport {
        attaches: Mutex::new(VecDeque::from([
            AttachPayload::Vt("INITIAL".into()),
            AttachPayload::StagedStream {
                stream: stale_stream,
                header_sent: stale_hdr_tx,
                on_drop: Some(stale_drop_tx),
            },
            AttachPayload::Vt("FRESH_REATTACH".into()),
            AttachPayload::StagedStream {
                stream: reattach_stream,
                header_sent: reattach_hdr_tx,
                on_drop: None,
            },
            AttachPayload::StagedStream {
                stream: paced_stream,
                header_sent: paced_hdr_tx,
                on_drop: None,
            },
        ])),
        queues: Mutex::default(),
        next_sub: AtomicU64::new(1),
    });

    let mirror = TerminalMirror::attach(
        DaemonClient::new(transport.clone()),
        "streamed-1626".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _view = mirror.view();

    // Subcase A: async resync returns header with body withheld; MirrorActor must stay
    // responsive, allow `reattach()` to install FRESH_REATTACH, and discard stale completion.
    let sink0 = transport.queues.lock().unwrap()[0]
        .sink
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    assert!(!sink0(Some(TerminalFrame::Resync)));
    stale_hdr_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("resync must receive streamed header");

    let started = Instant::now();
    assert_eq!(
        mirror.viewport_snapshot().view().visible_lines()[0],
        "INITIAL"
    );
    let _ = mirror.mode();
    mirror.flush();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "MirrorActor parked while streamed resync body was withheld: {:?}",
        started.elapsed()
    );

    mirror.reattach().unwrap();
    assert_eq!(mirror.visible_lines()[0], "FRESH_REATTACH");

    // Now finish delivering the withheld stale body (spilling past 64 B RAM limit).
    feed_chunked(&stale_sink, &stale_blob);
    stale_drop_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("stale streamed resync attachment must be discarded and dropped");
    mirror.flush();
    assert_eq!(mirror.visible_lines()[0], "FRESH_REATTACH");
    assert!(
        transport.queues.lock().unwrap()[1]
            .sink
            .lock()
            .unwrap()
            .is_none(),
        "stale streamed resync must not install its subscription"
    );

    // Subcase B: explicit `reattach()` with header and withheld body stages off-actor,
    // keeps MirrorActor responsive while body is withheld, spills > 64 B, and installs cleanly.
    let mirror_reattach = Arc::clone(&mirror);
    let t_reattach = thread::spawn(move || mirror_reattach.reattach());
    reattach_hdr_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reattach must receive streamed header");

    let started = Instant::now();
    assert_eq!(
        mirror.viewport_snapshot().view().visible_lines()[0],
        "FRESH_REATTACH"
    );
    let _ = mirror.mode();
    mirror.flush();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "MirrorActor parked while reattach streamed body was withheld: {:?}",
        started.elapsed()
    );

    feed_chunked(&reattach_sink, &reattach_blob);
    t_reattach.join().unwrap().unwrap();
    assert_eq!(mirror.visible_lines()[0], "REATTACH_STREAM");

    // Subcase C: a valid streamed snapshot LARGER than `max_staged_bytes` (128 B window)
    // must succeed when delivery is paced on background consumer progress, while keeping
    // MirrorActor unblocked until EOF.
    let mirror_paced = Arc::clone(&mirror);
    let t_paced = thread::spawn(move || mirror_paced.reattach());
    paced_hdr_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("paced reattach must receive streamed header");

    let split = large_blob.len() / 2;
    for chunk in large_blob[..split].chunks(32) {
        let max_before = 128usize.saturating_sub(chunk.len());
        assert!(
            paced_sink.wait_until_staged_at_most(max_before, Duration::from_secs(5)),
            "background drain must free unread window mid-stream"
        );
        assert!(paced_sink.push(chunk.to_vec()));
    }
    // Wait until the background drain has consumed the first half while EOF is still withheld;
    // MirrorActor must remain responsive.
    assert!(paced_sink.wait_until_staged_at_most(0, Duration::from_secs(5)));
    let started = Instant::now();
    assert_eq!(
        mirror.viewport_snapshot().view().visible_lines()[0],
        "REATTACH_STREAM"
    );
    let _ = mirror.mode();
    mirror.flush();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "MirrorActor parked mid-way through paced stream: {:?}",
        started.elapsed()
    );

    feed_paced(&paced_sink, &large_blob[split..], 128);
    t_paced.join().unwrap().unwrap();
    assert!(
        mirror
            .visible_lines()
            .iter()
            .any(|line| line.contains("LARGE_STREAM_TAIL")),
        "stream larger than staging window must restore completely: {:?}",
        mirror.visible_lines()
    );
}

#[test]
fn bridge_lifecycle_drop_runs_off_sessions_lock_and_event_thread_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct NoopPushFrames;
    impl TerminalSubscription for NoopPushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }

    struct SimpleTransport {
        next_sub: AtomicU64,
    }
    impl Transport for SimpleTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata {
                        title: "alive".into(),
                        ..Default::default()
                    })))
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let sub = self.next_sub.fetch_add(1, Ordering::SeqCst);
            Ok(TerminalAttachment {
                subscriber_id: sub,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: sub,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: b"OK".to_vec(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(NoopPushFrames),
            })
        }
    }

    struct GatedDropObserver {
        target_mirror_id: Mutex<Option<u64>>,
        gate: Mutex<Option<(Sender<()>, mpsc::Receiver<()>)>>,
        completed: Mutex<Option<Sender<u64>>>,
    }
    impl MirrorGraphicsObserver for GatedDropObserver {
        fn on_graphics_prepare(
            &self,
            _: u64,
            _: &[LiveImageKey],
            _: &Arc<AtomicUsize>,
            _: &Arc<AtomicBool>,
            _: &mut dyn FnMut(u32) -> Option<KittyImagePixels>,
        ) {
        }
        fn on_graphics_commit(
            &self,
            _: u64,
            _: u64,
            _: Vec<LiveImageKey>,
            _: Vec<LiveImageKey>,
            _: bool,
            _: &Arc<AtomicUsize>,
            _: &Arc<AtomicBool>,
        ) {
        }
        fn on_sync_ended(&self, _: u64) {}
        fn on_last_viewer_dropped(&self, _: u64, _: &Arc<AtomicUsize>) {}
        fn on_mirror_dropped(&self, mirror_id: u64) {
            let is_target = *self.target_mirror_id.lock().unwrap() == Some(mirror_id);
            if is_target {
                let gate = self.gate.lock().unwrap().take();
                if let Some((entered, release)) = gate {
                    let _ = entered.send(());
                    let _ = release.recv_timeout(Duration::from_secs(10));
                }
                if let Some(done) = self.completed.lock().unwrap().take() {
                    let _ = done.send(mirror_id);
                }
            }
        }
    }

    let transport = Arc::new(SimpleTransport {
        next_sub: AtomicU64::new(1),
    });
    let bridge =
        TerminalBridge::with_session_waker(DaemonClient::new(transport), Arc::new(|_| {})).unwrap();
    let observer = Arc::new(GatedDropObserver {
        target_mirror_id: Mutex::new(None),
        gate: Mutex::new(None),
        completed: Mutex::new(None),
    });
    bridge.set_graphics_observer(observer.clone());

    let _other = bridge.attach("other").unwrap();
    let hidden_id = {
        let hidden = bridge.attach("hidden").unwrap();
        hidden.mirror_id()
    }; // Drop caller Arc so `bridge.sessions` owns the LAST Arc<TerminalMirror>.

    // Case 1: `session/exit` removes and retires the last Arc off-lock and off-event-thread.
    let (drop_entered_tx, drop_entered_rx) = mpsc::channel();
    let (drop_release_tx, drop_release_rx) = mpsc::channel();
    let (drop_done_tx, drop_done_rx) = mpsc::channel();
    *observer.target_mirror_id.lock().unwrap() = Some(hidden_id);
    *observer.gate.lock().unwrap() = Some((drop_entered_tx, drop_release_rx));
    *observer.completed.lock().unwrap() = Some(drop_done_tx);

    let started = Instant::now();
    bridge.handle_event(&ClientEvent {
        name: "session/exit".into(),
        payload: serde_json::json!({"session_id": "hidden"}),
    });
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "handle_event(session/exit) blocked on TerminalMirror::drop: {:?}",
        started.elapsed()
    );

    drop_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("last mirror drop must run on background drop pool");

    let lookup_started = Instant::now();
    assert!(bridge.session("hidden").is_none());
    assert!(bridge.session("other").is_some());
    assert_eq!(
        bridge.titles().get("other").map(String::as_str),
        Some("alive")
    );
    assert!(
        lookup_started.elapsed() < Duration::from_secs(2),
        "bridge lookups blocked while retired mirror drop was gated: {:?}",
        lookup_started.elapsed()
    );

    drop_release_tx.send(()).unwrap();
    assert_eq!(
        drop_done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        hidden_id
    );

    // Case 2: `session/spawned` replacing a hidden mirror's last Arc also drops off-event-thread.
    let respawn_old_id = {
        let m = bridge.attach("respawn-drop").unwrap();
        m.mirror_id()
    };
    let (drop2_entered_tx, drop2_entered_rx) = mpsc::channel();
    let (drop2_release_tx, drop2_release_rx) = mpsc::channel();
    let (drop2_done_tx, drop2_done_rx) = mpsc::channel();
    *observer.target_mirror_id.lock().unwrap() = Some(respawn_old_id);
    *observer.gate.lock().unwrap() = Some((drop2_entered_tx, drop2_release_rx));
    *observer.completed.lock().unwrap() = Some(drop2_done_tx);

    let started = Instant::now();
    bridge.handle_event(&ClientEvent {
        name: "session/spawned".into(),
        payload: serde_json::json!({"session_id": "respawn-drop"}),
    });
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "handle_event(session/spawned) blocked on prior mirror drop: {:?}",
        started.elapsed()
    );
    drop2_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("replaced mirror drop must run on background drop pool");
    assert!(bridge.session("other").is_some());
    drop2_release_tx.send(()).unwrap();
    assert_eq!(
        drop2_done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        respawn_old_id
    );
}

#[test]
fn metadata_refresh_rejects_stale_yields_pool_and_preserves_hidden_wake_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct NoopPushFrames;
    impl TerminalSubscription for NoopPushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }

    type MetaReply = (
        Option<(Sender<()>, mpsc::Receiver<()>)>,
        String,
        Option<Sender<()>>,
    );
    struct MetaTransport {
        replies: Mutex<HashMap<String, VecDeque<MetaReply>>>,
        next_sub: AtomicU64,
    }
    impl MetaTransport {
        fn push_reply(
            &self,
            id: &str,
            gate: Option<(Sender<()>, mpsc::Receiver<()>)>,
            title: &str,
            done: Option<Sender<()>>,
        ) {
            self.replies
                .lock()
                .unwrap()
                .entry(id.to_owned())
                .or_default()
                .push_back((gate, title.to_owned(), done));
        }
    }
    impl Transport for MetaTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { session_id } => {
                    let reply = self
                        .replies
                        .lock()
                        .unwrap()
                        .get_mut(&session_id)
                        .and_then(VecDeque::pop_front);
                    if let Some((gate, title, done)) = reply {
                        if let Some((entered, release)) = gate {
                            let _ = entered.send(());
                            let _ = release.recv_timeout(Duration::from_secs(10));
                        }
                        if let Some(done) = done {
                            let _ = done.send(());
                        }
                        Ok(Response::terminal_metadata(Ok(TerminalMetadata {
                            delivery: matches!(title.as_str(), "HELD" | "STALE_OLD").then_some(DeliveryHold {
                                count: 2,
                                reason: runner_core::protocol::terminal::DeliveryReason::NativeDraft,
                            }),
                            title,
                            ..Default::default()
                        })))
                    } else {
                        Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                    }
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let sub = self.next_sub.fetch_add(1, Ordering::SeqCst);
            Ok(TerminalAttachment {
                subscriber_id: sub,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: sub,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: b"OK".to_vec(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                frames: Box::new(NoopPushFrames),
            })
        }
    }

    {
        let transport = Arc::new(MetaTransport {
            replies: Mutex::default(),
            next_sub: AtomicU64::new(1),
        });
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        transport.push_reply("chat", Some((entered_tx, release_rx)), "OLD", None);
        transport.push_reply("chat", None, "HELD", None);
        let bridge =
            TerminalBridge::new(DaemonClient::new(transport.clone()), Arc::new(|| {})).unwrap();
        let attaching = bridge.clone();
        let thread = thread::spawn(move || attaching.attach("chat").unwrap());
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let changed = ClientEvent {
            name: "router/delivery-blocked".into(),
            payload: serde_json::json!({"session_id": "chat"}),
        };
        bridge.handle_event(&changed);
        release_tx.send(()).unwrap();
        let mirror = thread.join().unwrap();
        assert!(wait_for(Duration::from_secs(5), || mirror
            .delivery_hold()
            .is_some_and(|hold| hold.count == 2)));
        assert!(bridge.attach("neighbor").unwrap().delivery_hold().is_none());
        transport.push_reply("chat", None, "HELD", None);
        mirror.reattach().unwrap();
        assert!(mirror.delivery_hold().is_some());
        bridge.handle_event(&changed);
        assert!(wait_for(Duration::from_secs(5), || mirror
            .delivery_hold()
            .is_none()));
    }

    // Subcase A: an older in-flight async metadata refresh cannot regress title installed by
    // `reattach()`.
    {
        let transport = Arc::new(MetaTransport {
            replies: Mutex::default(),
            next_sub: AtomicU64::new(1),
        });
        transport.push_reply("meta-stale", None, "INIT", None);
        let (stale_entered_tx, stale_entered_rx) = mpsc::channel();
        let (stale_release_tx, stale_release_rx) = mpsc::channel();
        let (stale_done_tx, stale_done_rx) = mpsc::channel();
        transport.push_reply(
            "meta-stale",
            Some((stale_entered_tx, stale_release_rx)),
            "STALE_OLD",
            Some(stale_done_tx),
        );
        transport.push_reply("meta-stale", None, "FRESH_REATTACH", None);

        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "meta-stale".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        assert_eq!(mirror.title(), "INIT");

        mirror.shared.request_metadata_refresh(false);
        stale_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stale async metadata refresh must enter transport");

        mirror.reattach().unwrap();
        assert_eq!(mirror.title(), "FRESH_REATTACH");

        stale_release_tx.send(()).unwrap();
        stale_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stale metadata RPC must finish");
        // Wait until the worker clears `in_flight` (so apply check has run).
        let deadline = Instant::now() + Duration::from_secs(5);
        while mirror.shared.metadata_state.lock().unwrap().in_flight {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(
            mirror.delivery_hold().is_none(),
            "stale hold after reconnect"
        );
        assert_eq!(
            mirror.title(),
            "FRESH_REATTACH",
            "older metadata reply must never regress fresher title installed by reattach"
        );
    }

    // Subcase B: a lifecycle wake (`session/updated`, `wake_always = true`) requested during
    // an in-flight viewer-only refresh for a hidden session (`viewers == 0`) must NOT be lost
    // even when the first RPC applies the new title and the second RPC sees no change.
    {
        let transport = Arc::new(MetaTransport {
            replies: Mutex::default(),
            next_sub: AtomicU64::new(1),
        });
        transport.push_reply("hidden-wake", None, "OLD", None);
        let (first_entered_tx, first_entered_rx) = mpsc::channel();
        let (first_release_tx, first_release_rx) = mpsc::channel();
        let (second_done_tx, second_done_rx) = mpsc::channel();
        transport.push_reply(
            "hidden-wake",
            Some((first_entered_tx, first_release_rx)),
            "NEW_TITLE",
            None,
        );
        transport.push_reply("hidden-wake", None, "NEW_TITLE", Some(second_done_tx));

        let (wake_tx, wake_rx) = mpsc::channel();
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "hidden-wake".into(),
            Arc::new(move || {
                let _ = wake_tx.send(());
            }),
        )
        .unwrap();
        assert_eq!(mirror.viewer_count(), 0);
        assert_eq!(mirror.title(), "OLD");

        mirror.shared.request_metadata_refresh(false);
        first_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("viewer-only refresh must enter transport");

        // While viewer-only refresh is in flight, `session/updated` requests unconditional wake.
        mirror.shared.request_metadata_refresh(true);
        first_release_tx.send(()).unwrap();
        second_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("coalesced follow-up refresh must run");

        wake_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("hidden-session lifecycle wake must not be lost");
        assert_eq!(mirror.title(), "NEW_TITLE");
    }

    // Subcase C: 4 busy mirrors with pending metadata refreshes must yield back to the pool
    // queue after one RPC so a queued `session/spawned` attach is never starved.
    {
        let transport = Arc::new(MetaTransport {
            replies: Mutex::default(),
            next_sub: AtomicU64::new(1),
        });
        let (wake_tx, wake_rx) = mpsc::channel::<String>();
        let bridge = TerminalBridge::with_session_waker(
            DaemonClient::new(transport.clone()),
            Arc::new(move |id| {
                let _ = wake_tx.send(id.to_owned());
            }),
        )
        .unwrap();

        let busy_ids = ["busy-1", "busy-2", "busy-3", "busy-4"];
        let mut wave1_entered = Vec::new();
        let mut wave1_releases = Vec::new();
        let mut wave2_releases = Vec::new();
        for id in busy_ids {
            bridge.attach(id).unwrap();
            let (e1_tx, e1_rx) = mpsc::channel();
            let (r1_tx, r1_rx) = mpsc::channel();
            let (e2_tx, _e2_rx) = mpsc::channel();
            let (r2_tx, r2_rx) = mpsc::channel();
            transport.push_reply(id, Some((e1_tx, r1_rx)), "W1", None);
            transport.push_reply(id, Some((e2_tx, r2_rx)), "W2", None);
            wave1_entered.push(e1_rx);
            wave1_releases.push(r1_tx);
            wave2_releases.push(r2_tx);
        }

        // Saturate all 4 `rpc_pool` workers with wave-1 metadata refreshes.
        for id in busy_ids {
            bridge.handle_event(&ClientEvent {
                name: "session/updated".into(),
                payload: serde_json::json!({"session_id": id}),
            });
        }
        for rx in wave1_entered {
            rx.recv_timeout(Duration::from_secs(5))
                .expect("all 4 workers must enter wave-1 metadata RPCs");
        }

        // Queue a second metadata refresh on every busy mirror, then queue `session/spawned`
        // for a 5th session.
        for id in busy_ids {
            bridge.handle_event(&ClientEvent {
                name: "session/updated".into(),
                payload: serde_json::json!({"session_id": id}),
            });
        }
        bridge.handle_event(&ClientEvent {
            name: "session/spawned".into(),
            payload: serde_json::json!({"session_id": "new-5"}),
        });

        // Release ONLY wave 1 (wave 2 stays gated!). Workers must yield back to the FIFO queue
        // so `new-5` attaches before wave 2 completes.
        for tx in wave1_releases {
            tx.send(()).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if bridge.session("new-5").is_some() {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "session/spawned for new-5 was starved by busy mirrors' metadata refreshes"
            );
            let _ = wake_rx.recv_timeout(remaining.min(Duration::from_millis(50)));
        }

        for tx in wave2_releases {
            tx.send(()).unwrap();
        }
    }
}

#[test]
fn composition_clear_retry_serializes_with_set_composing_without_blocking_actor_1626() {
    use runner_core::protocol::terminal::{
        FrameSink, InputEvent, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    struct NoopPushFrames;
    impl TerminalSubscription for NoopPushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: FrameSink) -> bool {
            true
        }
    }

    struct ComposingTransport {
        fail_first_clear: AtomicBool,
        retry_gate: Mutex<Option<(Sender<()>, mpsc::Receiver<()>)>>,
        observed: Mutex<Vec<bool>>,
    }
    impl Transport for ComposingTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                Request::terminal_observe_input { input, .. } => {
                    if let InputEvent::Composing { composing } = input {
                        if !composing && self.fail_first_clear.swap(false, Ordering::SeqCst) {
                            return Err(ClientError::msg("transient clear failure"));
                        }
                        if !composing {
                            if let Some((entered, release)) = self.retry_gate.lock().unwrap().take()
                            {
                                let _ = entered.send(());
                                let _ = release.recv_timeout(Duration::from_secs(10));
                            }
                        }
                        self.observed.lock().unwrap().push(composing);
                    }
                    Ok(Response::terminal_observe_input(Ok(())))
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: 1,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 4,
                    cell_width: 0,
                    cell_height: 0,
                    bytes: b"IME".to_vec(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: TerminalController::Desktop,
                },
                frames: Box::new(NoopPushFrames),
            })
        }
    }

    let (retry_entered_tx, retry_entered_rx) = mpsc::channel();
    let (retry_release_tx, retry_release_rx) = mpsc::channel();
    let transport = Arc::new(ComposingTransport {
        fail_first_clear: AtomicBool::new(true),
        retry_gate: Mutex::new(Some((retry_entered_tx, retry_release_rx))),
        observed: Mutex::default(),
    });
    let mirror = TerminalMirror::attach(
        DaemonClient::new(transport.clone()),
        "ime-serialize-1626".into(),
        Arc::new(|| {}),
    )
    .unwrap();

    // First clear fails -> arms background retry.
    mirror.set_composing(false);
    // Wake retry immediately via `apply_controller(Desktop)` (no 100 ms sleep needed).
    mirror.shared.apply_controller(TerminalController::Desktop);
    retry_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("composition clear retry must enter transport");

    // Start a concurrent `set_composing(true)` while the retry clear RPC is in flight.
    let (comp_started_tx, comp_started_rx) = mpsc::channel();
    let (comp_done_tx, comp_done_rx) = mpsc::channel();
    let mirror_comp = Arc::clone(&mirror);
    let t_comp = thread::spawn(move || {
        let _ = comp_started_tx.send(());
        mirror_comp.set_composing(true);
        let _ = comp_done_tx.send(());
    });
    comp_started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("set_composing(true) thread must start");

    // Actor-side `apply_controller` and UI mirror queries must NOT block behind `composition_rpc`.
    let started = Instant::now();
    mirror.shared.apply_controller(TerminalController::Desktop);
    let _ = mirror.mode();
    mirror.flush();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "apply_controller / MirrorActor blocked behind composition_rpc: {:?}",
        started.elapsed()
    );
    assert!(
        comp_done_rx.try_recv().is_err(),
        "set_composing(true) must stay serialized behind the in-flight retry clear"
    );

    retry_release_tx.send(()).unwrap();
    t_comp.join().unwrap();
    comp_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("set_composing(true) must complete once retry finishes");

    // Wait for retry worker to exit cleanly.
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror
        .shared
        .composition_clear
        .0
        .lock()
        .unwrap()
        .retry_running
    {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }

    let observed = transport.observed.lock().unwrap().clone();
    assert_eq!(
        observed,
        vec![false, true],
        "retried clear must complete before set_composing(true) so Composing(true) arrives last"
    );
    assert!(
        !mirror.shared.composition_clear.0.lock().unwrap().pending,
        "set_composing(true) must leave composition clear non-pending"
    );
}

#[test]
fn wsl_file_link_context_maps_linux_paths_and_mounts_to_host_paths() {
    let wsl = WslLinkContext {
        distro: "Ubuntu".into(),
        automount_root: "/mnt".into(),
        linux_home: Some("/home/alice".into()),
        running: true,
    };
    assert_eq!(
        candidate_paths_with_wsl("/home/alice/repo/src/main.rs", &[], None, true, Some(&wsl)),
        vec![PathBuf::from(
            r"\\wsl.localhost\Ubuntu\home\alice\repo\src\main.rs"
        )]
    );
    assert_eq!(
        candidate_paths_with_wsl("/mnt/d/work/README.md", &[], None, true, Some(&wsl)),
        vec![PathBuf::from(r"D:\work\README.md")]
    );
    assert_eq!(
        candidate_paths_with_wsl("~/.codex/config.toml", &[], None, true, Some(&wsl)),
        vec![PathBuf::from(
            r"\\wsl.localhost\Ubuntu\home\alice\.codex\config.toml"
        )]
    );
    assert_eq!(
        candidate_paths_with_wsl(
            r"\\wsl$\Ubuntu\home\alice\repo\lib.rs",
            &[],
            None,
            true,
            Some(&wsl),
        ),
        vec![PathBuf::from(
            r"\\wsl.localhost\Ubuntu\home\alice\repo\lib.rs"
        )]
    );
    assert_eq!(
        candidate_paths_with_wsl(
            r"\\wsl$\Debian\home\alice\repo\lib.rs",
            &[],
            None,
            true,
            Some(&wsl),
        ),
        Vec::<PathBuf>::new()
    );
    let custom_wsl = WslLinkContext {
        distro: "Ubuntu".into(),
        automount_root: "/".into(),
        linux_home: Some("/home/alice".into()),
        running: true,
    };
    assert_eq!(
        candidate_paths_with_wsl("/c/work/main.rs", &[], None, true, Some(&custom_wsl)),
        vec![PathBuf::from(r"C:\work\main.rs")]
    );
    assert_eq!(
        parse_cwd_report(b"file://localhost/home/alice/sub", &|h| h == "localhost"),
        Some(PathBuf::from("/home/alice/sub"))
    );
    let term = link_term(80, b"open /home/alice/repo/src/main.rs:42:7 now");
    let mut probed = Vec::new();
    let link = terminal_link_at_with_prober_and_wsl(
        &term.screen(),
        Point::new(Line(0), Column(10)),
        &[],
        Some(&wsl),
        &mut |path| {
            probed.push(path.to_path_buf());
            path == Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\src\main.rs")
        },
    )
    .expect("WSL Linux file path resolves to UNC target");
    assert_eq!(
        link.target,
        LinkTarget::File {
            path: PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\src\main.rs"),
            line: Some(42),
            column: Some(7),
        }
    );
    assert!(!probed.is_empty());

    // Stopped WSL distro must never probe `\\wsl.localhost\…` via `std::fs::metadata` (MF-3).
    let stopped_wsl = WslLinkContext {
        running: false,
        ..wsl.clone()
    };
    let stopped_link = runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(
        Path::new(r"\\wsl.localhost\Ubuntu"),
        || {
            super::links::terminal_link_at_with_wsl(
                &term.screen(),
                Point::new(Line(0), Column(10)),
                &[],
                Some(&stopped_wsl),
            )
        },
    );
    assert!(stopped_link.is_none());

    // Published foreground hover lookup defers all WSL link probing off the GPUI thread (MF-3).
    let (mirror, _tx, _) = scripted_mirror(false);
    mirror.resize_local(80, 24);
    mirror.test_feed(1, b"open /home/alice/repo/src/main.rs:42:7 now");
    let snap = mirror.viewport_snapshot();
    let lookup = runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(
        Path::new(r"\\wsl.localhost\Ubuntu"),
        || {
            mirror.try_link_at_published(
                &snap,
                Point::new(Line(0), Column(10)),
                &FileLinkContext {
                    extra_root: None,
                    wsl: Some(wsl),
                },
            )
        },
    );
    assert!(matches!(
        lookup,
        crate::terminal::LinkLookup::NeedsOffscreen
    ));
}

#[test]
fn push_sink_resync_retains_subscription_until_replacement_and_clears_on_failures_1679() {
    use runner_core::protocol::terminal::{
        FrameSink, SnapshotStream, TerminalAttachment, TerminalSnapshot, TerminalSubscription,
    };
    use runner_core::protocol::{ClientError, EventSubscription, Request, Response, Transport};

    type SharedFrameSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;
    struct PushQueue {
        sink: Mutex<Option<SharedFrameSink>>,
    }
    struct PushFrames {
        queue: Arc<PushQueue>,
        on_drop: Option<Sender<()>>,
    }
    impl Drop for PushFrames {
        fn drop(&mut self) {
            if let Some(tx) = self.on_drop.take() {
                let _ = tx.send(());
            }
        }
    }
    impl TerminalSubscription for PushFrames {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push-only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            *self.queue.sink.lock().unwrap() = Some(Arc::from(sink));
            true
        }
    }

    type RpcGate = (Sender<()>, mpsc::Receiver<()>);
    enum AttachBehavior {
        Ready {
            gate: Option<RpcGate>,
            text: String,
            on_drop: Option<Sender<()>>,
        },
        StageFail,
        AttachFail,
    }
    struct ScriptedTransport {
        behaviors: Mutex<VecDeque<AttachBehavior>>,
        queues: Mutex<Vec<Arc<PushQueue>>>,
        attaches: AtomicUsize,
        next_sub: AtomicU64,
    }
    impl Transport for ScriptedTransport {
        fn call(&self, request: Request) -> std::result::Result<Response, ClientError> {
            match request {
                Request::terminal_metadata { .. } => {
                    Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                }
                _ => Err(ClientError::msg("unexpected request")),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            unreachable!()
        }
        fn attach(&self, _: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            self.attaches.fetch_add(1, Ordering::AcqRel);
            let behavior = self
                .behaviors
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected extra attach");
            let sub = self.next_sub.fetch_add(1, Ordering::SeqCst);
            match behavior {
                AttachBehavior::Ready {
                    gate,
                    text,
                    on_drop,
                } => {
                    if let Some((entered, release)) = gate {
                        let _ = entered.send(());
                        let _ = release.recv_timeout(Duration::from_secs(10));
                    }
                    let q = Arc::new(PushQueue {
                        sink: Mutex::new(None),
                    });
                    self.queues.lock().unwrap().push(Arc::clone(&q));
                    Ok(TerminalAttachment {
                        subscriber_id: sub,
                        snapshot: TerminalSnapshot {
                            graphics_owner: false,
                            remote_graphics: false,
                            seq: sub * 10,
                            format: SnapshotFormat::Vt,
                            unavailable: false,
                            cols: 40,
                            rows: 4,
                            cell_width: 0,
                            cell_height: 0,
                            bytes: text.into_bytes(),
                            title_stack: Vec::new(),
                            stream: None,
                            unfinished_len: 0,
                            preceding_char: None,
                            activity: None,
                            controller: Default::default(),
                        },
                        frames: Box::new(PushFrames { queue: q, on_drop }),
                    })
                }
                AttachBehavior::StageFail => {
                    let (sink, stream) = SnapshotStream::staged(64, 64);
                    drop(sink);
                    let q = Arc::new(PushQueue {
                        sink: Mutex::new(None),
                    });
                    self.queues.lock().unwrap().push(Arc::clone(&q));
                    Ok(TerminalAttachment {
                        subscriber_id: sub,
                        snapshot: TerminalSnapshot {
                            graphics_owner: false,
                            remote_graphics: false,
                            seq: sub * 10,
                            format: SnapshotFormat::GhosttyBinary,
                            unavailable: false,
                            cols: 40,
                            rows: 4,
                            cell_width: 0,
                            cell_height: 0,
                            bytes: Vec::new(),
                            title_stack: Vec::new(),
                            stream: Some(stream),
                            unfinished_len: 0,
                            preceding_char: None,
                            activity: None,
                            controller: Default::default(),
                        },
                        frames: Box::new(PushFrames {
                            queue: q,
                            on_drop: None,
                        }),
                    })
                }
                AttachBehavior::AttachFail => Err(ClientError::msg("attach failed")),
            }
        }
    }

    // Subcase A: Happy path retains old subscription until complete_resync installs replacement,
    // and stray frames from the retained subscription during resync are ignored by generation.
    {
        let (sub1_drop_tx, sub1_drop_rx) = mpsc::channel();
        let (sub2_drop_tx, sub2_drop_rx) = mpsc::channel();
        let (resync_entered_tx, resync_entered_rx) = mpsc::channel();
        let (resync_release_tx, resync_release_rx) = mpsc::channel();
        let transport = Arc::new(ScriptedTransport {
            behaviors: Mutex::new(VecDeque::from([
                AttachBehavior::Ready {
                    gate: None,
                    text: "SUB1".into(),
                    on_drop: Some(sub1_drop_tx),
                },
                AttachBehavior::Ready {
                    gate: Some((resync_entered_tx, resync_release_rx)),
                    text: "SUB2".into(),
                    on_drop: Some(sub2_drop_tx),
                },
            ])),
            queues: Mutex::default(),
            attaches: AtomicUsize::new(0),
            next_sub: AtomicU64::new(1),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "resync-retain-a".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let sink1 = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(!sink1(Some(TerminalFrame::Resync)));
        resync_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("attach_for_sync must enter while old subscription is retained");
        mirror.flush();
        assert!(
            sub1_drop_rx.try_recv().is_err(),
            "old subscription must stay alive while attach_for_sync is running"
        );
        // Stray frames on the retained old subscription must be rejected by generation gating.
        assert!(!sink1(Some(TerminalFrame::Output {
            seq: 11,
            bytes: b"STRAY".to_vec().into(),
        })));
        assert!(!sink1(Some(TerminalFrame::Resync)));
        mirror.flush();
        assert_eq!(mirror.visible_lines()[0], "SUB1");
        assert_eq!(transport.attaches.load(Ordering::Acquire), 2);
        assert!(
            sub1_drop_rx.try_recv().is_err(),
            "stray frames during resync must not drop old subscription prematurely"
        );

        resync_release_tx.send(()).unwrap();
        sub1_drop_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("old subscription must drop once complete_resync installs replacement");
        mirror.flush();
        assert_eq!(mirror.visible_lines()[0], "SUB2");
        assert!(sub2_drop_rx.try_recv().is_err());
        drop(mirror);
        sub2_drop_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("replacement subscription must drop on mirror shutdown");
    }

    // Subcase B: StageFailed drops old subscription and retains prior view.
    {
        let (sub1_drop_tx, sub1_drop_rx) = mpsc::channel();
        let transport = Arc::new(ScriptedTransport {
            behaviors: Mutex::new(VecDeque::from([
                AttachBehavior::Ready {
                    gate: None,
                    text: "BEFORE_STAGE_FAIL".into(),
                    on_drop: Some(sub1_drop_tx),
                },
                AttachBehavior::StageFail,
                // Trailing AttachFail absorbs the automatic 20ms decode_retry if the test thread
                // is delayed before drop(mirror).
                AttachBehavior::AttachFail,
            ])),
            queues: Mutex::default(),
            attaches: AtomicUsize::new(0),
            next_sub: AtomicU64::new(1),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "resync-retain-b".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let sink1 = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(!sink1(Some(TerminalFrame::Resync)));
        sub1_drop_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("old subscription must drop on StageFailed");
        mirror.flush();
        assert_eq!(mirror.visible_lines()[0], "BEFORE_STAGE_FAIL");
    }

    // Subcase C: AttachFailed drops old subscription.
    {
        let (sub1_drop_tx, sub1_drop_rx) = mpsc::channel();
        let transport = Arc::new(ScriptedTransport {
            behaviors: Mutex::new(VecDeque::from([
                AttachBehavior::Ready {
                    gate: None,
                    text: "BEFORE_ATTACH_FAIL".into(),
                    on_drop: Some(sub1_drop_tx),
                },
                AttachBehavior::AttachFail,
            ])),
            queues: Mutex::default(),
            attaches: AtomicUsize::new(0),
            next_sub: AtomicU64::new(1),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "resync-retain-c".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let sink1 = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(!sink1(Some(TerminalFrame::Resync)));
        sub1_drop_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("old subscription must drop on AttachFailed");
        mirror.flush();
        assert_eq!(mirror.visible_lines()[0], "BEFORE_ATTACH_FAIL");
    }

    // Subcase D: StopFrames (reattach) drops retained subscription immediately during resync.
    {
        let (sub1_drop_tx, sub1_drop_rx) = mpsc::channel();
        let (resync_entered_tx, resync_entered_rx) = mpsc::channel();
        let (resync_release_tx, resync_release_rx) = mpsc::channel();
        let transport = Arc::new(ScriptedTransport {
            behaviors: Mutex::new(VecDeque::from([
                AttachBehavior::Ready {
                    gate: None,
                    text: "BEFORE_STOP".into(),
                    on_drop: Some(sub1_drop_tx),
                },
                AttachBehavior::Ready {
                    gate: Some((resync_entered_tx, resync_release_rx)),
                    text: "STALE".into(),
                    on_drop: None,
                },
                AttachBehavior::Ready {
                    gate: None,
                    text: "AFTER_REATTACH".into(),
                    on_drop: None,
                },
            ])),
            queues: Mutex::default(),
            attaches: AtomicUsize::new(0),
            next_sub: AtomicU64::new(1),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "resync-retain-d".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let sink1 = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(!sink1(Some(TerminalFrame::Resync)));
        resync_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("resync must enter attach_for_sync");
        assert!(sub1_drop_rx.try_recv().is_err());

        mirror.reattach().unwrap();
        sub1_drop_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("StopFrames via reattach must drop retained old subscription");
        assert_eq!(mirror.visible_lines()[0], "AFTER_REATTACH");
        resync_release_tx.send(()).unwrap();
    }

    // Subcase E: Shutdown (drop(mirror)) drops retained subscription immediately during resync.
    {
        let (sub1_drop_tx, sub1_drop_rx) = mpsc::channel();
        let (resync_entered_tx, resync_entered_rx) = mpsc::channel();
        let (resync_release_tx, resync_release_rx) = mpsc::channel();
        let transport = Arc::new(ScriptedTransport {
            behaviors: Mutex::new(VecDeque::from([
                AttachBehavior::Ready {
                    gate: None,
                    text: "BEFORE_SHUTDOWN".into(),
                    on_drop: Some(sub1_drop_tx),
                },
                AttachBehavior::Ready {
                    gate: Some((resync_entered_tx, resync_release_rx)),
                    text: "STALE".into(),
                    on_drop: None,
                },
            ])),
            queues: Mutex::default(),
            attaches: AtomicUsize::new(0),
            next_sub: AtomicU64::new(1),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "resync-retain-e".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let sink1 = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(!sink1(Some(TerminalFrame::Resync)));
        resync_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("resync must enter attach_for_sync");
        assert!(sub1_drop_rx.try_recv().is_err());

        drop(mirror);
        sub1_drop_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("Shutdown must drop retained old subscription");
        resync_release_tx.send(()).unwrap();
    }
}

mod metadata;

#[test]
fn per_pane_selections_stay_isolated_from_primary_typing_and_preserve_across_handoff() {
    let mirror = snapshot_mirror(1, &[b"hello world\r\nsecond line"]);
    let _view = mirror.view();

    let pane_a = 11;
    let pane_b = 42;
    mirror.sync_pane_selection_owner(pane_a, true);
    mirror.sync_pane_selection_owner(pane_b, false);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_a));

    // Primary pane A selects "hello".
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    assert!(mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(4)), Side::Right));
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("hello"));

    // Passive sibling pane B selects "world".
    mirror.start_selection_for(
        pane_b,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(6)),
        Side::Left,
    );
    assert!(mirror.update_selection_for(pane_b, GridPoint::new(Line(0), Column(10)), Side::Right));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some("world"));
    assert_eq!(
        mirror.selection_text_for(pane_a).as_deref(),
        Some("hello"),
        "passive selection must not overwrite primary selection"
    );

    let snap = mirror.viewport_snapshot();
    assert_eq!(snap.primary_selection_owner(), Some(pane_a));
    assert!(snap
        .pane_selection(pane_a)
        .is_some_and(|r| r.contains(GridPoint::new(Line(0), Column(0)))
            && !r.contains(GridPoint::new(Line(0), Column(6)))));
    assert!(snap
        .pane_selection(pane_b)
        .is_some_and(|r| r.contains(GridPoint::new(Line(0), Column(6)))
            && !r.contains(GridPoint::new(Line(0), Column(0)))));

    // Primary typing clears only primary pane A; passive pane B retains its selection intact.
    let _ = mirror.write_user_bytes(b"x");
    assert_eq!(mirror.selection_text_for(pane_a), None);
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some("world"));
    assert!(mirror.selection_contains_for(pane_b, GridPoint::new(Line(0), Column(8))));

    // Re-select "second" in primary pane A.
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(0)),
        Side::Left,
    );
    assert!(mirror.update_selection_for(pane_a, GridPoint::new(Line(1), Column(5)), Side::Right));
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("second"));

    // Paint order 1: A demotes first, then B promotes. Both selections survive intact.
    mirror.sync_pane_selection_owner(pane_a, false);
    mirror.sync_pane_selection_owner(pane_b, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_b));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some("world"));
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("second"));

    // Paint order 2 (reversed / delayed hidden pane): A promotes FIRST while B is still
    // hidden and has NOT repainted yet; B's selection is saved atomically before slot 0 is
    // replaced, and B's delayed passive repaint later is a no-op that never clobbers A!
    mirror.sync_pane_selection_owner(pane_a, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_a));
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("second"));
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("world"),
        "demoted owner B must retain its selection immediately even before B repaints"
    );
    // Delayed hidden B finally repaints as passive: must NOT demote A's selection into B!
    mirror.sync_pane_selection_owner(pane_b, false);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_a));
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("second"));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some("world"));

    // Clearing passive pane B leaves primary pane A intact.
    assert!(mirror.clear_selection_for(pane_b));
    assert_eq!(mirror.selection_text_for(pane_b), None);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("second"));
}

#[test]
fn sync_pane_selection_owner_suppresses_noop_wakes_and_wakes_on_selection_handoff() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let waker_count = Arc::clone(&wakes);
    let mirror = snapshot_mirror_with_waker(
        1,
        &[b"hello world\r\nsecond line"],
        Arc::new(move || {
            waker_count.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let _view = mirror.view();
    wakes.store(0, Ordering::SeqCst);

    let pane_a = 101;
    let pane_b = 202;
    let pane_c = 303;

    // Negative 1: Initial selection-free registration updates owner & published
    // snapshot synchronously without waking viewers.
    mirror.sync_pane_selection_owner(pane_a, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_a));
    assert_eq!(
        mirror.viewport_snapshot().primary_selection_owner(),
        Some(pane_a)
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // Negative 2: Selection-free passive sync and idempotent primary sync are no-ops.
    mirror.sync_pane_selection_owner(pane_b, false);
    mirror.sync_pane_selection_owner(pane_a, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_a));
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // Negative 3: Selection-free handoff A -> B (even while unrelated passive C
    // holds a selection) updates owner & published snapshot with zero wakes and
    // leaves C's selection intact.
    mirror.start_selection_for(
        pane_c,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(0)),
        Side::Left,
    );
    assert!(mirror.update_selection_for(pane_c, GridPoint::new(Line(1), Column(5)), Side::Right));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some("second"));
    wakes.store(0, Ordering::SeqCst);

    mirror.sync_pane_selection_owner(pane_b, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_b));
    assert_eq!(
        mirror.viewport_snapshot().primary_selection_owner(),
        Some(pane_b)
    );
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some("second"));
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // Negative 4: Selection-free demotion clears owner synchronously with zero wakes.
    mirror.sync_pane_selection_owner(pane_b, false);
    assert_eq!(mirror.primary_selection_owner(), None);
    assert_eq!(mirror.viewport_snapshot().primary_selection_owner(), None);
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some("second"));
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // Positive 1: Promoting pane A with no selection, selecting "hello", then
    // handing off to pane B saves A's selection and wakes viewers.
    mirror.sync_pane_selection_owner(pane_a, true);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    assert!(mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(4)), Side::Right));
    wakes.store(0, Ordering::SeqCst);

    // Negative 5: Idempotent syncs while A has an active selection still emit zero wakes.
    mirror.sync_pane_selection_owner(pane_a, true);
    mirror.sync_pane_selection_owner(pane_b, false);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // Promoting B while A has an active primary selection must wake viewers.
    mirror.sync_pane_selection_owner(pane_b, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_b));
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("hello"));
    assert_eq!(mirror.selection_text_for(pane_b), None);
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Positive 2: Promoting A back when A has a saved passive selection (and B has
    // none) restores A's selection to primary and wakes viewers.
    wakes.store(0, Ordering::SeqCst);
    mirror.sync_pane_selection_owner(pane_a, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_a));
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("hello"));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Positive 3: Demoting A while A holds an active primary selection saves it
    // to passive storage and wakes viewers.
    wakes.store(0, Ordering::SeqCst);
    mirror.sync_pane_selection_owner(pane_a, false);
    assert_eq!(mirror.primary_selection_owner(), None);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("hello"));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Positive 4: Under a DEC 2026 synchronized-update hold with deferred
    // primary selection ops, handoff still preserves held-state clearing and wakes.
    assert!(mirror.clear_selection_for(pane_a));
    mirror.sync_pane_selection_owner(pane_a, true);
    let t0 = Instant::now() + Duration::from_secs(10);
    mirror.test_feed_at(2, b"\x1b[?2026hheld update", t0);
    assert!(mirror.is_sync_open());
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    assert!(!mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(4)), Side::Right,));
    wakes.store(0, Ordering::SeqCst);

    mirror.sync_pane_selection_owner(pane_b, true);
    assert_eq!(mirror.primary_selection_owner(), Some(pane_b));
    assert!(mirror.is_sync_open());
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // Release hold: deferred drag ops cleared during handoff must not materialize on B.
    mirror.test_feed_at(3, b"\x1b[?2026l", t0 + Duration::from_millis(40));
    assert!(!mirror.is_sync_open());
    assert_eq!(mirror.selection_type_for(pane_b), None);
    assert_eq!(mirror.selection_text_for(pane_b), None);
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some("second"));
}

#[test]
fn independent_owner_and_passive_selections_preserve_exact_bytes_across_row_change_and_reflow_and_clear_unmappable_boundaries(
) {
    let (mirror, frames, _) = scripted_mirror(false);
    let _view = mirror.view();
    let resize_to = |seq: u64, cols: u16, rows: u16| {
        frames
            .send(Ok(TerminalFrame::Resized {
                seq,
                cols,
                rows,
                cell_width: 10,
                cell_height: 20,
                controller: TerminalController::Desktop,
            }))
            .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            mirror.size() == (cols, rows)
        }));
    };

    resize_to(1, 40, 10);
    // Emit distinct ASCII + multibyte UTF-8 lines plus a long line that wraps at 20 cols.
    let body = concat!(
        "ROW0_OWNER_caf\u{00e9}_中文\r\n",
        "ROW1_PASSIVE_emoji_😀_line\r\n",
        "ROW2_LONG_WRAP_0123456789_ABCDEFGHIJKLMN\r\n",
        "ROW3_BLOCK_1111_2222\r\n",
        "ROW4_BLOCK_3333_4444\r\n",
        "ROW5_TAIL_PROMPT"
    );
    mirror.test_feed(2, body.as_bytes());

    let pane_a: u64 = 101;
    let pane_b: u64 = 202;
    let pane_c: u64 = 303;
    mirror.sync_pane_selection_owner(pane_a, true);

    // Owner (pane_a) selects ROW0 (with multibyte UTF-8); passive (pane_b) selects ROW1;
    // passive (pane_c) triple-clicks ROW2 (a 40-char line that will wrap onto 2 rows at 20 cols).
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(20)), Side::Right);
    mirror.start_selection_for(
        pane_b,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_b, GridPoint::new(Line(1), Column(26)), Side::Right);
    mirror.start_selection_for(
        pane_c,
        SelectionKind::Lines,
        GridPoint::new(Line(2), Column(3)),
        Side::Left,
    );

    let expect_a = "ROW0_OWNER_caf\u{00e9}_中文";
    let expect_b = "ROW1_PASSIVE_emoji_😀_line";
    let expect_c = "ROW2_LONG_WRAP_0123456789_ABCDEFGHIJKLMN\n";
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some(expect_a));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some(expect_b));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some(expect_c));

    // 1. Fixed-grid takeover: transfer primary ownership A -> B -> A.
    mirror.sync_pane_selection_owner(pane_b, true);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some(expect_a));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some(expect_b));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some(expect_c));
    mirror.sync_pane_selection_owner(pane_a, true);

    // 2. Measured row-only change (shrink 40x10 -> 40x4 pushing top rows into scrollback, then grow 40x12).
    resize_to(3, 40, 4);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some(expect_a));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some(expect_b));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some(expect_c));
    resize_to(4, 40, 12);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some(expect_a));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some(expect_b));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some(expect_c));

    // 3. Column reflow (40x12 -> 20x12 -> 12x12 -> 40x12):
    //    - Linear and triple-click wrapped selections preserve exact unwrapped UTF-8 bytes.
    //    - A rectangular block whose selected rows fit inside 20 cols preserves exact bytes
    //      and geometry at 20 cols, then clears cleanly at 12 cols when its rows wrap/split.
    let pane_block: u64 = 404;
    mirror.start_selection_for(
        pane_block,
        SelectionKind::Block,
        GridPoint::new(Line(3), Column(5)),
        Side::Left,
    );
    mirror.update_selection_for(pane_block, GridPoint::new(Line(4), Column(14)), Side::Right);
    assert_eq!(
        mirror.selection_text_for(pane_block).as_deref(),
        Some("BLOCK_1111\nBLOCK_3333")
    );

    resize_to(5, 20, 12);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some(expect_a));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some(expect_b));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some(expect_c));
    assert_eq!(
        mirror.selection_text_for(pane_block).as_deref(),
        Some("BLOCK_1111\nBLOCK_3333"),
        "rectangular block whose selected rows remain unreflowed at 20 cols must be preserved"
    );

    // Narrow further to 12 cols: ROW3/ROW4 wrap across columns, breaking block geometry.
    resize_to(6, 12, 12);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some(expect_a));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some(expect_b));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some(expect_c));
    assert_eq!(
        mirror.selection_text_for(pane_block),
        None,
        "rectangular block whose rows wrap on column shrink is unmappable and must clear"
    );

    resize_to(7, 40, 12);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some(expect_a));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some(expect_b));
    assert_eq!(mirror.selection_text_for(pane_c).as_deref(), Some(expect_c));

    // 4. Backward drag anchor started in trailing unwritten blank space stays anchored on the
    //    row's final written cell across column reflow so extending the drag in BOTH owner and
    //    passive panes never truncates at `new_cols - 1`.
    mirror.test_feed(8, b"\x1b[2J\x1b[Habcdefghijklmnopqrstuvwxyz\r\n");
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(30)),
        Side::Right,
    );
    mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(0)), Side::Left);
    mirror.start_selection_for(
        pane_b,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(30)),
        Side::Right,
    );
    mirror.update_selection_for(pane_b, GridPoint::new(Line(0), Column(0)), Side::Left);
    assert_eq!(
        mirror.selection_text_for(pane_a).as_deref(),
        Some("abcdefghijklmnopqrstuvwxyz")
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("abcdefghijklmnopqrstuvwxyz")
    );
    resize_to(9, 20, 12);
    assert_eq!(
        mirror.selection_text_for(pane_a).as_deref(),
        Some("abcdefghijklmnopqrstuvwxyz")
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("abcdefghijklmnopqrstuvwxyz")
    );
    assert!(mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(1)), Side::Left));
    assert!(mirror.update_selection_for(pane_b, GridPoint::new(Line(0), Column(1)), Side::Left));
    assert_eq!(
        mirror.selection_text_for(pane_a).as_deref(),
        Some("bcdefghijklmnopqrstuvwxyz"),
        "owner drag extension after reflow must keep trailing anchor on 'z', not clamped 't'"
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("bcdefghijklmnopqrstuvwxyz"),
        "passive drag extension after reflow must keep trailing anchor on 'z', not clamped 't'"
    );

    // 5. Alternate screen: preserve selections whose rows/cols stay intact, and prove the
    //    concrete unsafe boundaries (column clipping + row eviction into erased history).
    resize_to(10, 40, 12);
    mirror.test_feed(11, b"\x1b[?1049h\x1b[HALT_LINE_ONE\r\nALT_LINE_TWO");
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(11)), Side::Right);
    mirror.start_selection_for(
        pane_b,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_b, GridPoint::new(Line(1), Column(11)), Side::Right);
    assert_eq!(
        mirror.selection_text_for(pane_a).as_deref(),
        Some("ALT_LINE_ONE")
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("ALT_LINE_TWO")
    );

    // Stable alternate-screen row shrink (40x12 -> 40x8): both lines remain inside the grid.
    resize_to(12, 40, 8);
    assert_eq!(
        mirror.selection_text_for(pane_a).as_deref(),
        Some("ALT_LINE_ONE"),
        "intact alternate-screen owner selection must survive non-evicting resize"
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("ALT_LINE_TWO"),
        "intact alternate-screen passive selection must survive non-evicting resize"
    );

    // Column-clipping boundary on alternate screen (40x8 -> 6x8): truncation breaks byte identity.
    resize_to(13, 6, 8);
    assert_eq!(
        mirror.selection_text_for(pane_a),
        None,
        "column-clipped alternate-screen owner selection must clear rather than copy truncated text"
    );
    assert_eq!(
        mirror.selection_text_for(pane_b),
        None,
        "column-clipped alternate-screen passive selection must clear rather than copy truncated text"
    );

    // Row-eviction boundary on alternate screen: cursor on row 5, shrink 40x8 -> 40x2 erases
    // top rows (no scrollback), marking their tracked pins garbage while keeping bottom rows.
    resize_to(14, 40, 8);
    mirror.test_feed(
        15,
        b"\x1b[2J\x1b[HALT_R0\r\nALT_R1\r\nALT_R2\r\nALT_R3\r\nALT_R4\r\nALT_R5",
    );
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(5)), Side::Right);
    mirror.start_selection_for(
        pane_b,
        SelectionKind::Simple,
        GridPoint::new(Line(5), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_b, GridPoint::new(Line(5), Column(5)), Side::Right);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("ALT_R0"));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some("ALT_R5"));
    resize_to(16, 40, 2);
    assert_eq!(
        mirror.selection_text_for(pane_a),
        None,
        "evicted alternate-screen row must clear cleanly"
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("ALT_R5"),
        "surviving alternate-screen row must preserve exact bytes"
    );

    // 6. Synchronized-output (DEC 2026) replacement drag boundary: with "alpha" selected on
    //    owner pane_a and "cello" on passive pane_b before hold, queuing a replacement drag
    //    over "bravo" on pane_a during hold and resizing must invalidate pane_a (no stale
    //    "alpha" copy during hold OR after release) while keeping independent pane_b intact.
    resize_to(17, 40, 10);
    mirror.test_feed(18, b"\x1b[?1049l\x1b[2J\x1b[Halpha\r\nbravo\r\ncello");
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(4)), Side::Right);
    mirror.start_selection_for(
        pane_b,
        SelectionKind::Simple,
        GridPoint::new(Line(2), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_b, GridPoint::new(Line(2), Column(4)), Side::Right);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("alpha"));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some("cello"));

    let t0 = Instant::now() + Duration::from_secs(30);
    mirror.test_feed_at(19, b"\x1b[?2026h\r\ndelta", t0);
    assert!(mirror.is_render_held());
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(0)),
        Side::Left,
    );
    assert!(!mirror.update_selection_for(pane_a, GridPoint::new(Line(1), Column(4)), Side::Right));
    resize_to(20, 40, 6);
    assert_eq!(
        mirror.selection_text_for(pane_a),
        None,
        "discarding a queued replacement drag on resize must invalidate the superseded selection during hold"
    );
    assert_eq!(
        mirror.selection_type_for(pane_a),
        None,
        "superseded primary selection kind must clear during hold"
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("cello"),
        "independent passive pane selection must survive primary hold-drag invalidation"
    );
    mirror.test_feed_at(21, b"\x1b[?2026l", t0 + Duration::from_millis(10));
    assert_eq!(
        mirror.selection_text_for(pane_a),
        None,
        "invalidated primary selection must stay cleared after DEC 2026 release"
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("cello"),
        "independent passive pane selection must stay intact after DEC 2026 release"
    );

    // 7. Takeover during DEC 2026 hold after a queued replacement drag and BEFORE resize:
    //    demoting pane_a with pending deferred ops must discard superseded "alpha" (not save
    //    it to pane_selections), keep frozen snapshot data/owner/ranges consistent during hold
    //    (never pairing pane_b with pane_a's frozen "alpha" range), and publish pane_b's
    //    surviving "cello" cleanly on release.
    resize_to(22, 40, 10);
    mirror.test_feed(23, b"\x1b[2J\x1b[Halpha\r\nbravo\r\ncello");
    mirror.sync_pane_selection_owner(pane_a, true);
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(0), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_a, GridPoint::new(Line(0), Column(4)), Side::Right);
    mirror.start_selection_for(
        pane_b,
        SelectionKind::Simple,
        GridPoint::new(Line(2), Column(0)),
        Side::Left,
    );
    mirror.update_selection_for(pane_b, GridPoint::new(Line(2), Column(4)), Side::Right);
    assert_eq!(mirror.selection_text_for(pane_a).as_deref(), Some("alpha"));
    assert_eq!(mirror.selection_text_for(pane_b).as_deref(), Some("cello"));
    let pre_hold_snap = mirror.viewport_snapshot();
    let alpha_range = pre_hold_snap.pane_selection(pane_a).unwrap();
    let cello_range = pre_hold_snap.pane_selection(pane_b).unwrap();
    assert_ne!(alpha_range, cello_range);

    let t1 = Instant::now() + Duration::from_secs(40);
    mirror.test_feed_at(24, b"\x1b[?2026h\r\ndelta", t1);
    assert!(mirror.is_render_held());
    mirror.start_selection_for(
        pane_a,
        SelectionKind::Simple,
        GridPoint::new(Line(1), Column(0)),
        Side::Left,
    );
    assert!(!mirror.update_selection_for(pane_a, GridPoint::new(Line(1), Column(4)), Side::Right));
    mirror.sync_pane_selection_owner(pane_b, true);
    resize_to(25, 40, 6);

    assert_eq!(
        mirror.selection_text_for(pane_a),
        None,
        "demoting pane_a with queued hold drag must discard superseded alpha during hold"
    );
    assert_eq!(mirror.selection_type_for(pane_a), None);
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("cello"),
        "promoted pane_b must keep cello during hold"
    );
    let held_snap = mirror.viewport_snapshot();
    assert_eq!(
        held_snap.primary_selection_owner(),
        Some(pane_a),
        "frozen viewport snapshot must stay consistent with pre-hold owner until release"
    );
    assert_eq!(
        held_snap.pane_selection(pane_b),
        Some(cello_range),
        "held snapshot must never pair pane_b with pane_a's frozen alpha range"
    );
    assert_ne!(held_snap.pane_selection(pane_b), Some(alpha_range));

    mirror.test_feed_at(26, b"\x1b[?2026l", t1 + Duration::from_millis(10));
    assert_eq!(
        mirror.selection_text_for(pane_a),
        None,
        "discarded superseded alpha must stay cleared after DEC 2026 release"
    );
    assert_eq!(
        mirror.selection_text_for(pane_b).as_deref(),
        Some("cello"),
        "promoted pane_b must copy exact cello after DEC 2026 release"
    );
    let released_snap = mirror.viewport_snapshot();
    assert_eq!(released_snap.primary_selection_owner(), Some(pane_b));
    assert_eq!(released_snap.pane_selection(pane_a), None);
    assert!(released_snap.pane_selection(pane_b).is_some());

    drop(frames);
}

#[test]
fn remote_mirror_applies_validated_codex_static_graphics_strips_raw_kitty_and_isolates_screens() {
    use base64::Engine as _;
    use runner_core::companion::{TerminalGraphicsDelete, TerminalImagePlacement, TerminalScreen};
    use runner_core::protocol::{
        terminal::{
            FrameSink, GraphicsAck, SnapshotFormat, StaticGraphicsFrame, StaticGraphicsOp,
            TerminalAttachment, TerminalFrame, TerminalSnapshot, TerminalSubscription,
        },
        ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
    };
    use std::sync::atomic::AtomicUsize;

    fn sample_png_2x2() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer
            .write_image_data(&[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
            ])
            .unwrap();
        drop(writer);
        out
    }

    struct ClosedEvents;
    impl EventSubscription for ClosedEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            runner_core::protocol::ClientEvent,
                            EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(EventError::Closed) })
        }
    }

    type SharedSink = Arc<Mutex<Option<FrameSink>>>;
    struct PushSub(SharedSink);
    impl TerminalSubscription for PushSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("push only"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, sink: FrameSink) -> bool {
            *self.0.lock().unwrap() = Some(sink);
            true
        }
    }

    struct RemoteGfxTransport {
        snapshots: Mutex<VecDeque<TerminalSnapshot>>,
        sinks: Mutex<Vec<SharedSink>>,
        graphics_acks: AtomicUsize,
        pty_inputs: AtomicUsize,
    }
    impl Transport for RemoteGfxTransport {
        fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }
        fn input(&self, _session_id: &str, _bytes: &[u8]) -> std::result::Result<(), ClientError> {
            self.pty_inputs.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn graphics_ack(&self, _session_id: &str, _ack: GraphicsAck) {
            self.graphics_acks.fetch_add(1, Ordering::AcqRel);
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(ClosedEvents)
        }
        fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            let snapshot = self
                .snapshots
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| ClientError::msg("no snapshot"))?;
            let slot: SharedSink = Arc::default();
            self.sinks.lock().unwrap().push(Arc::clone(&slot));
            let sub_id = self.sinks.lock().unwrap().len() as u64;
            Ok(TerminalAttachment {
                subscriber_id: sub_id,
                snapshot,
                frames: Box::new(PushSub(slot)),
            })
        }
    }

    let png = sample_png_2x2();
    let temp = tempfile::tempdir().unwrap();
    let secret_file = temp.path().join("host-only.rgb");
    std::fs::write(&secret_file, [255u8; 16]).unwrap();
    let secret_b64 =
        base64::engine::general_purpose::STANDARD.encode(secret_file.to_string_lossy().as_bytes());
    let raw_file_apc = format!("\x1b_Ga=T,t=f,f=32,s=2,v=2,i=99;{secret_b64}\x1b\\");
    let raw_direct_apc = "\x1b_Ga=T,t=d,f=24,s=1,v=1,i=88;AAAA\x1b\\";

    let transport = Arc::new(RemoteGfxTransport {
        snapshots: Mutex::new(VecDeque::from([
            TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: true,
                seq: 1,
                format: SnapshotFormat::Vt,
                unavailable: false,
                cols: 40,
                rows: 12,
                cell_width: 10,
                cell_height: 20,
                bytes: format!("SNAP{raw_direct_apc}{raw_file_apc}OK").into_bytes(),
                title_stack: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
                activity: None,
                controller: Default::default(),
            },
            TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: true,
                seq: 20,
                format: SnapshotFormat::Vt,
                unavailable: false,
                cols: 40,
                rows: 12,
                cell_width: 10,
                cell_height: 20,
                bytes: b"FRESH".to_vec(),
                title_stack: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
                activity: None,
                controller: Default::default(),
            },
        ])),
        sinks: Mutex::default(),
        graphics_acks: AtomicUsize::new(0),
        pty_inputs: AtomicUsize::new(0),
    });

    let mirror = TerminalMirror::attach_remote(
        DaemonClient::new(transport.clone()),
        "remote-gfx".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _viewer = mirror.view();
    mirror.flush();

    // Raw Kitty APC in initial snapshot must be stripped even with remote_graphics enabled.
    assert_eq!(mirror.visible_lines()[0], "SNAPOK");
    assert!(mirror.viewport_snapshot().image_placements().is_empty());
    assert!(mirror.live_image_keys().is_empty());

    let sink = |frame: TerminalFrame| {
        let guard = transport.sinks.lock().unwrap();
        let slot = guard.last().unwrap().lock().unwrap();
        slot.as_ref().unwrap()(Some(frame))
    };
    let wait_seq = |expected: u64| {
        assert!(
            wait_for(Duration::from_secs(2), || {
                mirror.output_activity().last_seq >= expected
            }),
            "timed out waiting for seq {expected}, got {:?}",
            mirror.output_activity()
        );
    };

    // Raw Kitty APC (including split direct + t=f file + a=q query) in live Output must be stripped.
    assert!(sink(TerminalFrame::Output {
        seq: 2,
        bytes: format!(
            "\r\nA\x1b_Ga=q,i=1,s=1,v=1,f=24;AAAA\x1b\\{raw_file_apc}\x1b_Ga=T,i=77,f=24,s=1,v=1;"
        )
        .into_bytes()
        .into(),
    }));
    assert!(sink(TerminalFrame::Output {
        seq: 3,
        bytes: b"AAAA\x1b\\B".to_vec().into(),
    }));
    assert!(wait_for(Duration::from_secs(2), || {
        mirror.visible_lines()[1] == "AB"
    }));
    assert!(mirror.live_image_keys().is_empty());
    assert_eq!(transport.graphics_acks.load(Ordering::Acquire), 0);
    assert_eq!(transport.pty_inputs.load(Ordering::Acquire), 0);

    // Real Codex DEC 2026 + save/move cursor + PutImage + restore cursor + [Image #1] + end sync.
    assert!(sink(TerminalFrame::Output {
        seq: 4,
        bytes: b"\x1b[?2026h\x1b7\x1b[4;3H".to_vec().into(),
    }));
    assert!(sink(TerminalFrame::Graphics {
        seq: 5,
        graphics: StaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: StaticGraphicsOp::PutImage {
                image_id: 49408,
                image_number: 0,
                width: 2,
                height: 2,
                png: png.clone().into(),
                placement: Some(TerminalImagePlacement {
                    columns: 6,
                    rows: 3,
                    ..Default::default()
                }),
            },
        },
    }));
    wait_seq(5);
    // Held inside DEC 2026 until ESC[?2026l closes.
    assert!(mirror.is_render_held());
    assert!(mirror.viewport_snapshot().image_placements().is_empty());

    assert!(sink(TerminalFrame::Output {
        seq: 6,
        bytes: b"\x1b8\x1b[8;1H[Image #1]\x1b[?2026l".to_vec().into(),
    }));
    wait_seq(6);
    assert!(!mirror.is_render_held());
    let snap = mirror.viewport_snapshot();
    assert_eq!(mirror.visible_lines()[7], "[Image #1]");
    let placements = snap.image_placements();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].image_id, 49408);
    assert_eq!(
        (placements[0].viewport_row, placements[0].viewport_col),
        (3, 2)
    );
    assert_eq!((placements[0].grid_cols, placements[0].grid_rows), (6, 3));
    let pixels = mirror.kitty_image_pixels(49408).expect("remote pixels");
    assert_eq!((pixels.width, pixels.height), (2, 2));

    // Codex resize/wrap re-placement: d=i (keep data), move cursor, a=p.
    assert!(sink(TerminalFrame::Graphics {
        seq: 7,
        graphics: StaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: StaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 49408,
                    placement_id: 0,
                },
                free_data: false,
            },
        },
    }));
    assert!(sink(TerminalFrame::Output {
        seq: 8,
        bytes: b"\x1b[5;4H".to_vec().into(),
    }));
    assert!(sink(TerminalFrame::Graphics {
        seq: 9,
        graphics: StaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: StaticGraphicsOp::Place {
                image_id: 49408,
                image_number: 0,
                placement: TerminalImagePlacement {
                    columns: 6,
                    rows: 3,
                    ..Default::default()
                },
            },
        },
    }));
    wait_seq(9);
    let moved = mirror.viewport_snapshot();
    assert_eq!(moved.image_placements().len(), 1);
    assert_eq!(
        (
            moved.image_placements()[0].viewport_row,
            moved.image_placements()[0].viewport_col,
        ),
        (4, 3)
    );

    // Wrong screen is ignored: Alternate op while on Primary has no effect.
    assert!(sink(TerminalFrame::Graphics {
        seq: 10,
        graphics: StaticGraphicsFrame {
            screen: TerminalScreen::Alternate,
            op: StaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::All,
                free_data: true,
            },
        },
    }));
    wait_seq(10);
    assert_eq!(mirror.viewport_snapshot().image_placements().len(), 1);

    // Delete attachment (d=I) removes both placement and image data.
    assert!(sink(TerminalFrame::Graphics {
        seq: 11,
        graphics: StaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: StaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 49408,
                    placement_id: 0,
                },
                free_data: true,
            },
        },
    }));
    wait_seq(11);
    assert!(mirror.viewport_snapshot().image_placements().is_empty());
    assert!(mirror.live_image_keys().is_empty());

    // Place again on Alternate screen and verify RIS (`ESC c`) and fresh snapshot resync clear all.
    assert!(sink(TerminalFrame::Output {
        seq: 12,
        bytes: b"\x1b[?1049h\x1b[2;2H".to_vec().into(),
    }));
    assert!(sink(TerminalFrame::Graphics {
        seq: 13,
        graphics: StaticGraphicsFrame {
            screen: TerminalScreen::Alternate,
            op: StaticGraphicsOp::PutImage {
                image_id: 500,
                image_number: 0,
                width: 2,
                height: 2,
                png: png.clone().into(),
                placement: Some(TerminalImagePlacement {
                    columns: 2,
                    rows: 1,
                    ..Default::default()
                }),
            },
        },
    }));
    wait_seq(13);
    assert_eq!(mirror.viewport_snapshot().image_placements().len(), 1);
    assert!(sink(TerminalFrame::Output {
        seq: 14,
        bytes: b"\x1bc".to_vec().into(),
    }));
    wait_seq(14);
    assert!(mirror.viewport_snapshot().image_placements().is_empty());
    assert!(mirror.live_image_keys().is_empty());

    // Add a new primary image, then resync with fresh snapshot -> must clear prior image.
    assert!(sink(TerminalFrame::Graphics {
        seq: 15,
        graphics: StaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: StaticGraphicsOp::PutImage {
                image_id: 501,
                image_number: 0,
                width: 2,
                height: 2,
                png: png.into(),
                placement: Some(TerminalImagePlacement {
                    columns: 2,
                    rows: 1,
                    ..Default::default()
                }),
            },
        },
    }));
    wait_seq(15);
    assert_eq!(mirror.viewport_snapshot().image_placements().len(), 1);

    let _ = sink(TerminalFrame::Resync);
    let deadline = Instant::now() + Duration::from_secs(5);
    while mirror.visible_lines()[0] != "FRESH" {
        assert!(Instant::now() < deadline, "timed out waiting for resync");
        thread::sleep(Duration::from_millis(5));
    }
    mirror.flush();
    assert!(mirror.viewport_snapshot().image_placements().is_empty());
    assert!(mirror.live_image_keys().is_empty());
    assert_eq!(transport.graphics_acks.load(Ordering::Acquire), 0);
    assert_eq!(transport.pty_inputs.load(Ordering::Acquire), 0);
}

#[test]
fn remote_mirror_enforces_image_and_placement_caps_and_flushes_burst_before_graphics() {
    use runner_core::companion::{
        TerminalImagePlacement, TerminalScreen, REMOTE_GRAPHICS_MAX_IMAGES,
        REMOTE_GRAPHICS_MAX_PLACEMENTS,
    };
    use runner_core::protocol::{
        terminal::{
            SnapshotFormat, StaticGraphicsFrame, StaticGraphicsOp, TerminalAttachment,
            TerminalFrame, TerminalSnapshot, TerminalSubscription,
        },
        ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
    };

    struct ClosedEvents;
    impl EventSubscription for ClosedEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            runner_core::protocol::ClientEvent,
                            EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(EventError::Closed) })
        }
    }
    struct IdleSub;
    impl TerminalSubscription for IdleSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: runner_core::protocol::terminal::FrameSink) -> bool {
            true
        }
    }
    struct SingleRemoteTransport(Mutex<Option<TerminalSnapshot>>);
    impl Transport for SingleRemoteTransport {
        fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(ClosedEvents)
        }
        fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.0.lock().unwrap().take().unwrap(),
                frames: Box::new(IdleSub),
            })
        }
    }

    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&[10, 20, 30, 255]).unwrap();
    }
    let png: runner_core::protocol::terminal::SharedBytes = png.into();

    let mirror = TerminalMirror::attach_remote(
        DaemonClient::new(Arc::new(SingleRemoteTransport(Mutex::new(Some(
            TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: true,
                seq: 1,
                format: SnapshotFormat::Vt,
                unavailable: false,
                cols: 40,
                rows: 12,
                cell_width: 10,
                cell_height: 20,
                bytes: Vec::new(),
                title_stack: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
                activity: None,
                controller: Default::default(),
            },
        ))))),
        "remote-caps".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _viewer = mirror.view();

    // Feed two quick Output chunks so BurstHold holds the second cursor move, then immediately
    // feed a Graphics frame: apply_graphics_frame must flush BurstHold first so the image lands
    // at row 4, col 6 (1-indexed ESC[5;7H).
    let t0 = Instant::now();
    mirror.test_feed_at(2, b"line0\r\n", t0);
    mirror.test_feed_at(3, b"\x1b[5;7H", t0 + Duration::from_millis(1));
    assert!(mirror.feed_graphics(
        4,
        StaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: StaticGraphicsOp::PutImage {
                image_id: 1,
                image_number: 0,
                width: 1,
                height: 1,
                png: png.clone(),
                placement: Some(TerminalImagePlacement {
                    columns: 2,
                    rows: 1,
                    ..Default::default()
                }),
            },
        },
    ));
    mirror.flush();
    let snap = mirror.viewport_snapshot();
    let placements = snap.image_placements();
    assert_eq!(placements.len(), 1);
    assert_eq!(
        (placements[0].viewport_row, placements[0].viewport_col),
        (4, 6)
    );

    // Upload 70 distinct images (> REMOTE_GRAPHICS_MAX_IMAGES = 64) and verify cap holds.
    let mut seq = 5u64;
    for id in 2..=70u32 {
        assert!(mirror.feed_graphics(
            seq,
            StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: id,
                    image_number: 0,
                    width: 1,
                    height: 1,
                    png: png.clone(),
                    placement: Some(TerminalImagePlacement {
                        columns: 1,
                        rows: 1,
                        ..Default::default()
                    }),
                },
            },
        ));
        seq += 1;
    }
    mirror.flush();
    assert!(mirror.live_image_keys().len() <= REMOTE_GRAPHICS_MAX_IMAGES);
    assert!(mirror.kitty_image_pixels(70).is_some());

    // Push 270 placements (> REMOTE_GRAPHICS_MAX_PLACEMENTS = 256) on one image and verify cap.
    for pid in 1..=270u32 {
        assert!(mirror.feed_graphics(
            seq,
            StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Place {
                    image_id: 70,
                    image_number: 0,
                    placement: TerminalImagePlacement {
                        placement_id: pid,
                        columns: 1,
                        rows: 1,
                        ..Default::default()
                    },
                },
            },
        ));
        seq += 1;
    }
    mirror.flush();
    assert!(mirror.viewport_snapshot().image_placements().len() <= REMOTE_GRAPHICS_MAX_PLACEMENTS);
}

#[test]
fn remote_mirror_gates_all_vt_apc_sos_pm_forms_and_splits_at_parser_boundary() {
    use runner_core::companion::{TerminalImagePlacement, TerminalScreen};
    use runner_core::protocol::{
        terminal::{
            SnapshotFormat, StaticGraphicsFrame, StaticGraphicsOp, TerminalAttachment,
            TerminalFrame, TerminalSnapshot, TerminalSubscription,
        },
        ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
    };

    struct ClosedEvents;
    impl EventSubscription for ClosedEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            runner_core::protocol::ClientEvent,
                            EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(EventError::Closed) })
        }
    }
    struct IdleSub;
    impl TerminalSubscription for IdleSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: runner_core::protocol::terminal::FrameSink) -> bool {
            true
        }
    }
    struct SingleRemoteTransport(Mutex<Option<TerminalSnapshot>>);
    impl Transport for SingleRemoteTransport {
        fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(ClosedEvents)
        }
        fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.0.lock().unwrap().take().unwrap(),
                frames: Box::new(IdleSub),
            })
        }
    }

    // Positive control: without `vt_write_ignoring_apc`, Ghostty routes `ESC X G ...`
    // through its APC handler and creates an image + advances the cursor.
    {
        let mut raw_term = vt::Terminal::new(&vt::TerminalConfig {
            cols: 40,
            rows: 10,
            kitty_image_storage_limit: 32 * 1024 * 1024,
            cell_size_px: (10, 20),
            enable_host_callbacks: false,
            enable_graphics_replies: false,
            ..Default::default()
        })
        .unwrap();
        raw_term.vt_write(b"A\x1bXGa=T,t=d,f=32,s=1,v=1,i=12,c=4,r=3;/wAA/w==\x1b\\B");
        assert_eq!(
            raw_term.kitty_graphics_images().len(),
            1,
            "positive control: raw Ghostty must execute SOS-prefixed Kitty APC"
        );
        assert_ne!(
            raw_term.cursor_pos(),
            (2, 0),
            "positive control: raw Ghostty Kitty placement must move the cursor"
        );
    }

    // 1. Direct parser-boundary check on `vt::Terminal::vt_write_ignoring_apc`:
    //    every 7-bit (`ESC _`, `ESC X`, `ESC ^`) and 8-bit (`0x9F`, `0x98`, `0x9E`)
    //    form that Ghostty routes to its APC/Kitty handler must be neutralized across
    //    whole-slice and 1-byte-at-a-time splits without creating images or moving the cursor.
    let forms: &[(&str, &[u8])] = &[
        (
            "7-bit APC",
            b"A\x1b_Ga=T,t=d,f=32,s=1,v=1,i=11,c=4,r=3;/wAA/w==\x1b\\B",
        ),
        (
            "7-bit SOS",
            b"A\x1bXGa=T,t=d,f=32,s=1,v=1,i=12,c=4,r=3;/wAA/w==\x1b\\B",
        ),
        (
            "7-bit PM",
            b"A\x1b^Ga=T,t=d,f=32,s=1,v=1,i=13,c=4,r=3;/wAA/w==\x1b\\B",
        ),
        (
            "8-bit C1 APC inside CSI",
            b"A\x1b[1\x9fGa=T,t=d,f=32,s=1,v=1,i=14,c=4,r=3;/wAA/w==\x9cB",
        ),
        (
            "8-bit C1 SOS inside CSI",
            b"A\x1b[1\x98Ga=T,t=d,f=32,s=1,v=1,i=15,c=4,r=3;/wAA/w==\x1b\\B",
        ),
        (
            "8-bit C1 PM inside CSI",
            b"A\x1b[1\x9eGa=T,t=d,f=32,s=1,v=1,i=16,c=4,r=3;/wAA/w==\x1b\\B",
        ),
    ];

    for (label, payload) in forms {
        for split_by_byte in [false, true] {
            let mut term = vt::Terminal::new(&vt::TerminalConfig {
                cols: 40,
                rows: 10,
                kitty_image_storage_limit: 32 * 1024 * 1024,
                cell_size_px: (10, 20),
                enable_host_callbacks: false,
                enable_graphics_replies: false,
                ..Default::default()
            })
            .unwrap();
            if split_by_byte {
                for b in *payload {
                    term.vt_write_ignoring_apc(&[*b]);
                }
            } else {
                term.vt_write_ignoring_apc(payload);
            }
            assert!(
                term.kitty_graphics_images().is_empty(),
                "{label} (split={split_by_byte}) must not create Kitty images"
            );
            assert_eq!(
                term.cursor_pos(),
                (2, 0),
                "{label} (split={split_by_byte}) must not shift cursor via Kitty placement"
            );
            let c0 = term
                .grid_ref(vt::GridPointTag::Active, 0, 0)
                .unwrap()
                .cell()
                .unwrap()
                .codepoint;
            let c1 = term
                .grid_ref(vt::GridPointTag::Active, 1, 0)
                .unwrap()
                .cell()
                .unwrap()
                .codepoint;
            assert_eq!(
                (c0, c1),
                (u32::from(b'A'), u32::from(b'B')),
                "{label} text must remain AB"
            );
        }
    }

    // 2. End-to-end on remote `TerminalMirror`: snapshot prefix, snapshot `unfinished`
    //    split across into live Output, and live alternate VT forms cannot add or delete
    //    images or shift the cursor, while typed `TerminalFrame::Graphics` still renders.
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&[255, 0, 0, 255]).unwrap();
    }
    // Snapshot prefix carries SOS + PM Kitty attempts; snapshot `unfinished` ends right
    // after `ESC X` so the first live Output chunk starts with `Ga=T...`.
    let mut snap_bytes = Vec::new();
    snap_bytes.extend_from_slice(b"SNAP");
    snap_bytes.extend_from_slice(b"\x1bXGa=T,t=d,f=32,s=1,v=1,i=20,c=4,r=3;/wAA/w==\x1b\\");
    snap_bytes.extend_from_slice(b"\x1b^Ga=T,t=d,f=32,s=1,v=1,i=21,c=4,r=3;/wAA/w==\x1b\\");
    snap_bytes.extend_from_slice(b"\x1bX");

    let mirror = TerminalMirror::attach_remote(
        DaemonClient::new(Arc::new(SingleRemoteTransport(Mutex::new(Some(
            TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: true,
                seq: 1,
                format: SnapshotFormat::Vt,
                unavailable: false,
                cols: 40,
                rows: 10,
                cell_width: 10,
                cell_height: 20,
                bytes: snap_bytes,
                title_stack: Vec::new(),
                stream: None,
                unfinished_len: 2,
                preceding_char: None,
                activity: None,
                controller: Default::default(),
            },
        ))))),
        "remote-vt-gate".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _viewer = mirror.view();
    mirror.flush();
    assert!(mirror.live_image_keys().is_empty());
    assert_eq!(mirror.visible_lines()[0], "SNAP");

    // Finish the split SOS Kitty attempt from the snapshot across live Output chunks.
    let t0 = Instant::now();
    mirror.test_feed_at(
        2,
        b"Ga=T,t=d,f=32,s=1,v=1,i=22,c=4,r=3;/wAA/w==\x1b\\OK",
        t0,
    );
    mirror.flush();
    assert!(
        mirror.live_image_keys().is_empty(),
        "split snapshot->live SOS Kitty attempt must be ignored"
    );
    assert_eq!(mirror.visible_lines()[0], "SNAPOK");

    // Typed `TerminalFrame::Graphics` still places an image cleanly.
    assert!(mirror.feed_graphics(
        3,
        StaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: StaticGraphicsOp::PutImage {
                image_id: 49408,
                image_number: 0,
                width: 1,
                height: 1,
                png: png.into(),
                placement: Some(TerminalImagePlacement {
                    columns: 2,
                    rows: 1,
                    ..Default::default()
                }),
            },
        },
    ));
    mirror.flush();
    assert_eq!(mirror.viewport_snapshot().image_placements().len(), 1);
    assert_eq!(
        mirror.viewport_snapshot().image_placements()[0].image_id,
        49408
    );

    // Peer raw VT using APC, SOS, PM, and 8-bit C1 forms (split byte-by-byte) must NOT
    // delete image 49408, add images, or move cursor via Kitty commands.
    let attack = b"\x1bXGa=d,d=A\x1b\\\x1b^Ga=d,d=I,i=49408\x1b\\\x1b_Ga=T,t=d,f=32,s=1,v=1,i=99,c=4,r=3;/wAA/w==\x1b\\\x1b[1\x9fGa=d,d=A\x9c!";
    for (seq, byte) in (4u64..).zip(attack.iter()) {
        mirror.test_feed_at(seq, &[*byte], t0 + Duration::from_millis(seq));
    }
    mirror.flush();
    assert_eq!(
        mirror.viewport_snapshot().image_placements().len(),
        1,
        "peer raw VT forms must not mutate or delete typed remote graphics"
    );
    assert_eq!(
        mirror.viewport_snapshot().image_placements()[0].image_id,
        49408
    );
    assert_eq!(mirror.live_image_keys().len(), 1);
    assert_eq!(mirror.visible_lines()[0], "SNAPOK!");
}

#[test]
fn remote_rejected_replacement_invalidates_prior_explicit_id_until_fresh_upload() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use runner_core::companion::{TerminalGraphicsDelete, REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES};
    use runner_core::protocol::{
        terminal::{
            RawStaticGraphicsOp, SnapshotFormat, StaticGraphicsFrame, StaticGraphicsOp,
            TerminalAttachment, TerminalFrame, TerminalSnapshot, TerminalSubscription,
        },
        ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
    };

    struct ClosedEvents;
    impl EventSubscription for ClosedEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            runner_core::protocol::ClientEvent,
                            EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(EventError::Closed) })
        }
    }
    struct IdleSub;
    impl TerminalSubscription for IdleSub {
        fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
            Err(ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
        fn install_sink(&mut self, _sink: runner_core::protocol::terminal::FrameSink) -> bool {
            true
        }
    }
    struct SingleRemoteTransport(Mutex<Option<TerminalSnapshot>>);
    impl Transport for SingleRemoteTransport {
        fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(ClosedEvents)
        }
        fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            Ok(TerminalAttachment {
                subscriber_id: 1,
                snapshot: self.0.lock().unwrap().take().unwrap(),
                frames: Box::new(IdleSub),
            })
        }
    }

    let make_png = |rgba: [u8; 4]| -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
        drop(writer);
        out
    };

    let mirror = TerminalMirror::attach_remote(
        DaemonClient::new(Arc::new(SingleRemoteTransport(Mutex::new(Some(
            TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: true,
                seq: 1,
                format: SnapshotFormat::Vt,
                unavailable: false,
                cols: 40,
                rows: 10,
                cell_width: 10,
                cell_height: 20,
                bytes: Vec::new(),
                title_stack: Vec::new(),
                stream: None,
                unfinished_len: 0,
                preceding_char: None,
                activity: None,
                controller: Default::default(),
            },
        ))))),
        "remote-invalidated-replace".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _viewer = mirror.view();

    let mut extractor = crate::kitty::RemoteGraphicsExtractor::default();
    let mut seq = 2u64;
    let mut apply_cmd = |cmd: &[u8]| {
        if let Some(raw) = extractor.command(0, cmd) {
            let fallback_id = match &raw.op {
                RawStaticGraphicsOp::Image { image_id, .. } if *image_id > 0 => Some(*image_id),
                _ => None,
            };
            let screen = raw.screen;
            let validated = crate::kitty::validate_and_encode_static_graphics(raw).or_else(|| {
                fallback_id.map(|image_id| StaticGraphicsFrame {
                    screen,
                    op: StaticGraphicsOp::Delete {
                        selector: TerminalGraphicsDelete::ById {
                            image_id,
                            placement_id: 0,
                        },
                        free_data: true,
                    },
                })
            });
            if let Some(frame) = validated {
                assert!(mirror.feed_graphics(seq, frame));
                seq += 1;
            }
        }
    };

    // 1. Display valid image i=7 (red).
    let red_b64 = STANDARD.encode(make_png([255, 0, 0, 255]));
    apply_cmd(format!("a=T,t=d,f=100,i=7,c=2,r=1,C=1,q=2;{red_b64}").as_bytes());
    mirror.flush();
    assert_eq!(mirror.viewport_snapshot().image_placements().len(), 1);
    assert_eq!(
        mirror.kitty_image_pixels(7).unwrap().data,
        vec![255, 0, 0, 255]
    );

    // 2. Replace i=7 with an over-2 MiB multi-chunk PNG -> must invalidate old i=7,
    //    and a follow-up `a=p,i=7` must NOT revive the old red pixels.
    let half = STANDARD.encode(vec![
        0x5Au8;
        (REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES / 2) + 32
    ]);
    apply_cmd(format!("a=t,t=d,f=100,i=7,m=1,q=2;{half}").as_bytes());
    apply_cmd(format!("m=1,q=2;{half}").as_bytes());
    apply_cmd(b"m=0,q=2;AAAA");
    apply_cmd(b"a=p,i=7,c=2,r=1,C=1,q=2");
    mirror.flush();
    assert!(
        mirror.viewport_snapshot().image_placements().is_empty(),
        "over-limit chunked replacement must clear old i=7 and keep a=p empty"
    );
    assert!(mirror.kitty_image_pixels(7).is_none());

    // 3. Re-upload valid green i=7, then replace with corrupt PNG (off-PTY validation failure)
    //    -> must also invalidate old green i=7 and keep a=p empty.
    let green_b64 = STANDARD.encode(make_png([0, 255, 0, 255]));
    apply_cmd(format!("a=T,t=d,f=100,i=7,c=2,r=1,C=1,q=2;{green_b64}").as_bytes());
    mirror.flush();
    assert_eq!(
        mirror.kitty_image_pixels(7).unwrap().data,
        vec![0, 255, 0, 255]
    );

    apply_cmd(b"a=T,t=d,f=100,i=7,c=2,r=1,C=1,q=2;bm90LWEtcG5n");
    apply_cmd(b"a=p,i=7,c=2,r=1,C=1,q=2");
    mirror.flush();
    assert!(
        mirror.viewport_snapshot().image_placements().is_empty(),
        "validation-rejected replacement must clear old i=7 and keep a=p empty"
    );
    assert!(mirror.kitty_image_pixels(7).is_none());

    // 4. Fresh valid blue i=7 renders cleanly.
    let blue_b64 = STANDARD.encode(make_png([0, 0, 255, 255]));
    apply_cmd(format!("a=T,t=d,f=100,i=7,c=2,r=1,C=1,q=2;{blue_b64}").as_bytes());
    mirror.flush();
    assert_eq!(mirror.viewport_snapshot().image_placements().len(), 1);
    assert_eq!(
        mirror.kitty_image_pixels(7).unwrap().data,
        vec![0, 0, 255, 255]
    );
}

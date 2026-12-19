#!/usr/bin/env python3
"""Unit tests for script/perf-mac.py helpers (no GUI app launched)."""

from __future__ import annotations

import importlib.util
import json
import pathlib
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest

SCRIPT_PATH = pathlib.Path(__file__).resolve().parent / "perf-mac.py"
SPEC = importlib.util.spec_from_file_location("perf_mac", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
perf_mac = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(perf_mac)


def _recv_frame_from_conn(conn: socket.socket) -> tuple[int, bytes]:
    hdr = bytearray()
    while len(hdr) < 5:
        part = conn.recv(5 - len(hdr))
        if not part:
            raise EOFError("closed")
        hdr.extend(part)
    plen, kind = perf_mac.decode_frame_header(bytes(hdr))
    buf = bytearray()
    while len(buf) < plen:
        part = conn.recv(plen - len(buf))
        if not part:
            raise EOFError("closed")
        buf.extend(part)
    return kind, bytes(buf)


class TestUlidWireAndPaths(unittest.TestCase):
    def test_make_ulid_format_and_monotonic(self) -> None:
        a = perf_mac.make_ulid()
        b = perf_mac.make_ulid()
        self.assertEqual(len(a), 26)
        self.assertEqual(len(b), 26)
        self.assertNotEqual(a, b)
        for ch in a + b:
            self.assertIn(ch, perf_mac.CROCKFORD_BASE32)

    def test_private_tmp_root_socket_paths_under_104_bytes_and_bindable(self) -> None:
        tmp_root = perf_mac.make_private_tmp_root()
        try:
            data_dirs = perf_mac.preseed_isolated_home(tmp_root / "h", 1440, 900)
            self.assertEqual(len(data_dirs), 2)
            for data_dir in data_dirs:
                sock_path = data_dir / "runnerd.sock"
                raw_len = len(str(sock_path).encode("utf-8"))
                self.assertLessEqual(raw_len, perf_mac.MAX_UNIX_SOCKET_PATH_BYTES)
            # Probe real AF_UNIX bind on the longest path (com.wycstudios.runner-dev).
            longest_sock = max(data_dirs, key=lambda p: len(str(p))) / "runnerd.sock"
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                s.bind(str(longest_sock))
            finally:
                s.close()
        finally:
            shutil.rmtree(tmp_root, ignore_errors=True)

    def test_frame_roundtrip_and_invalid_length(self) -> None:
        encoded = perf_mac.encode_frame(perf_mac.KIND_REQUEST, b'{"id":1}')
        payload_len, kind = perf_mac.decode_frame_header(encoded[:5])
        self.assertEqual(kind, perf_mac.KIND_REQUEST)
        self.assertEqual(payload_len, len(b'{"id":1}'))
        self.assertEqual(encoded[5:], b'{"id":1}')
        with self.assertRaises(ValueError):
            perf_mac.decode_frame_header(struct.pack("<IB", 0, 1))

    def test_input_and_attach_payloads(self) -> None:
        inp = perf_mac.encode_input_payload("sess-1", b"echo hi\n")
        self.assertEqual(struct.unpack_from("<H", inp, 0)[0], 6)
        self.assertEqual(inp[2:8], b"sess-1")
        self.assertEqual(inp[8:], b"echo hi\n")

        att = perf_mac.encode_attach_payload(42, "sess-1")
        aid, slen = struct.unpack_from("<QH", att, 0)
        self.assertEqual((aid, slen), (42, 6))
        self.assertEqual(att[10:], b"sess-1")

    def test_snapshot_header_vt_vs_ghostty_binary(self) -> None:
        # 40-byte v0.13.3 legacy VT header -> accepted.
        legacy_hdr = struct.pack("<QQQHHQI", 1, 2, 3, 120, 36, 0, 0xFFFFFFFF)
        self.assertEqual(len(legacy_hdr), 40)
        self.assertTrue(perf_mac.is_legacy_vt_snapshot_header(legacy_hdr))

        # HEAD Vt header (has_activity=0, format_tag=0) -> accepted.
        head_vt = struct.pack("<QQQBB", 1, 2, 3, 0, 0) + b"\x00" * 20
        self.assertTrue(perf_mac.is_legacy_vt_snapshot_header(head_vt))

        # HEAD GhosttyBinary header (has_activity=0, format_tag=1) -> rejected.
        head_bin = struct.pack("<QQQBB", 1, 2, 3, 0, 1) + b"\x00" * 20
        self.assertFalse(perf_mac.is_legacy_vt_snapshot_header(head_bin))

        # HEAD unavailable Vt header (has_activity=0, format_tag=0x80) -> rejected.
        head_unavail = struct.pack("<QQQBB", 1, 2, 3, 0, 0x80) + b"\x00" * 20
        self.assertFalse(perf_mac.is_legacy_vt_snapshot_header(head_unavail))

    def test_echoed_command_does_not_match_marker_line_while_real_output_does(self) -> None:
        marker = "PERF_BURST_DONE_abcdef123456"
        echoed = f"$ cat file && printf '{marker}\\n'\r\n"
        self.assertFalse(perf_mac.contains_exact_line(echoed, marker))
        actual = f"$ python3 burst.py\r\nline1\r\n\x1b[0m{marker}\r\n$ "
        self.assertTrue(perf_mac.contains_exact_line(actual, marker))

    def test_layouts_and_isolated_env(self) -> None:
        single = json.loads(perf_mac.single_pane_layout_json("s1"))
        self.assertEqual(single["tree"]["kind"], "leaf")
        self.assertEqual(single["tree"]["session_id"], "s1")
        self.assertEqual(single["slots"], ["s1"])

        split = json.loads(perf_mac.split_pane_layout_json("s1", "s2"))
        self.assertEqual(split["tree"]["kind"], "split")
        self.assertEqual(split["tree"]["orientation"], "row")
        self.assertEqual(split["tree"]["sizes"], [50.0, 50.0])
        self.assertEqual(split["slots"], ["s1", "s2"])

        with tempfile.TemporaryDirectory() as td:
            home = pathlib.Path(td) / "h"
            env = perf_mac.build_isolated_env(
                {
                    "PATH": "/usr/bin",
                    "CLAUDE_CONFIG_DIR": "/secret",
                    "CODEX_HOME": "/secret",
                    "RUNNER_SESSION_ID": "leak",
                    "ANTHROPIC_API_KEY": "secret",
                    "NO_COLOR": "1",
                    "HOME": "/Users/real",
                },
                home,
            )
            self.assertEqual(env["HOME"], str(home))
            self.assertEqual(env["PATH"], "/usr/bin")
            for forbidden in (
                "CLAUDE_CONFIG_DIR",
                "CODEX_HOME",
                "RUNNER_SESSION_ID",
                "ANTHROPIC_API_KEY",
                "NO_COLOR",
            ):
                self.assertNotIn(forbidden, env)


class TestOwnershipAndCleanupSafety(unittest.TestCase):
    def test_verify_owned_path_and_exact_daemon(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            inside = root / "a" / "Runner.app" / "Contents" / "MacOS" / "Runner"
            self.assertTrue(perf_mac.verify_owned_path(str(inside), root))
            self.assertFalse(
                perf_mac.verify_owned_path("/Applications/Runner.app/Contents/MacOS/Runner", root)
            )

            data_dir = root / "h" / "Library" / "Application Support" / "com.wycstudios.runner"
            good_exe = str(data_dir / "bin" / "runnerd")
            good_cmd = (
                f"{good_exe} --app-data-dir {data_dir} "
                f"--log-dir {data_dir / 'logs'} "
                f"--endpoint {data_dir / 'runnerd.sock'} "
                f"--mcp-endpoint {data_dir / 'mcp.sock'} --isolated"
            )
            self.assertTrue(perf_mac.verify_owned_daemon(good_exe, good_cmd, data_dir, root))
            # Wrong executable (installed runnerd even with matching arg string) -> rejected!
            self.assertFalse(
                perf_mac.verify_owned_daemon(
                    "/Users/me/Library/Application Support/com.wycstudios.runner/bin/runnerd",
                    good_cmd,
                    data_dir,
                    root,
                )
            )
            # Private executable pointing --app-data-dir at /other -> rejected!
            self.assertFalse(
                perf_mac.verify_owned_daemon(
                    good_exe,
                    f"{good_exe} --app-data-dir /other --endpoint {data_dir / 'runnerd.sock'}",
                    data_dir,
                    root,
                )
            )
            # Private executable pointing --endpoint elsewhere -> rejected!
            self.assertFalse(
                perf_mac.verify_owned_daemon(
                    good_exe,
                    f"{good_exe} --app-data-dir {data_dir} --endpoint /tmp/other/runnerd.sock",
                    data_dir,
                    root,
                )
            )
            # Missing --endpoint -> rejected!
            self.assertFalse(
                perf_mac.verify_owned_daemon(
                    good_exe, f"{good_exe} --app-data-dir {data_dir}", data_dir, root
                )
            )

    def test_cleanup_never_shuts_down_unverified_daemon(self) -> None:
        events: list[str] = []

        class MockClient:
            def request(self, name: str, params: dict | None = None) -> None:
                events.append(f"request:{name}")

            def shutdown(self, stop_sessions: bool = True) -> None:
                events.append(f"shutdown:{stop_sessions}")

            def close(self) -> None:
                events.append("close")

        kills: list[tuple[int, int]] = []
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            data_dir = root / "h" / "Library" / "Application Support" / "com.wycstudios.runner"
            perf_mac.cleanup_owned_run(
                tmp_root=root,
                data_dirs=[data_dir],
                owned_helpers=set(),
                client=MockClient(),
                owned_sessions=["s1"],
                daemon_verified=False,
                runner_pid=None,
                runner_proc=None,
                expected_runner_exe=None,
                runnerd_pid=9999,
                app_data_dir=data_dir,
                pidpath_fn=lambda pid: "/Applications/Runner.app/Contents/MacOS/runnerd",
                ps_cmd_fn=lambda pid: "/Applications/Runner.app/Contents/MacOS/runnerd",
                ps_rows_fn=lambda: [(9999, "/Applications/Runner.app/Contents/MacOS/runnerd")],
                kill_fn=lambda pid, sig: kills.append((pid, sig)),
                sleep_fn=lambda _: None,
            )
        self.assertEqual(events, ["close"])
        self.assertEqual(kills, [])

    def test_early_interrupt_after_popen_stops_staged_runner_before_daemon_rediscovery(
        self,
    ) -> None:
        trace: list[str] = []
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            staged_runner = root / "a" / "Runner.app" / "Contents" / "MacOS" / "Runner"
            data_dir = root / "h" / "Library" / "Application Support" / "com.wycstudios.runner"
            priv_exe = str(data_dir / "bin" / "runnerd")
            priv_cmd = (
                f"{priv_exe} --app-data-dir {data_dir} "
                f"--endpoint {data_dir / 'runnerd.sock'}"
            )
            alive = {4444: True, 7777: True}

            class MockRunnerProc:
                pid = 4444

                def poll(self) -> int | None:
                    trace.append("runner.poll")
                    return None if alive[4444] else 0

                def wait(self, timeout: float | None = None) -> int:
                    trace.append("runner.wait")
                    return 0

            def fake_pidpath(pid: int) -> str | None:
                if not alive.get(pid):
                    return None
                if pid == 4444:
                    return str(staged_runner)
                if pid == 7777:
                    return priv_exe
                return None

            def fake_ps_rows() -> list[tuple[int, str]]:
                trace.append("ps_rows")
                return [(7777, priv_cmd)]

            def fake_kill(pid: int, sig: int) -> None:
                trace.append(f"kill:{pid}:{sig.name}")
                alive[pid] = False

            perf_mac.cleanup_owned_run(
                tmp_root=root,
                data_dirs=[data_dir],
                owned_helpers=set(),
                client=None,
                owned_sessions=[],
                daemon_verified=False,
                runner_pid=4444,
                runner_proc=MockRunnerProc(),
                expected_runner_exe=staged_runner,
                runnerd_pid=None,
                app_data_dir=None,
                pidpath_fn=fake_pidpath,
                ps_cmd_fn=lambda pid: priv_cmd if pid == 7777 and alive[7777] else None,
                ps_rows_fn=fake_ps_rows,
                kill_fn=fake_kill,
                sleep_fn=lambda _: None,
            )

            self.assertIn("runner.poll", trace)
            self.assertIn("kill:4444:SIGTERM", trace)
            self.assertIn("ps_rows", trace)
            self.assertIn("kill:7777:SIGTERM", trace)
            # Runner must be stopped BEFORE daemon rediscovery runs.
            self.assertLess(trace.index("kill:4444:SIGTERM"), trace.index("ps_rows"))
            self.assertLess(trace.index("kill:4444:SIGTERM"), trace.index("kill:7777:SIGTERM"))

            # If pid 4444 resolves to an unowned installed Runner binary, never signal it.
            wrong_kills: list[tuple[int, int]] = []
            alive[4444] = True
            perf_mac.cleanup_owned_run(
                tmp_root=root,
                data_dirs=[],
                owned_helpers=set(),
                client=None,
                owned_sessions=[],
                daemon_verified=False,
                runner_pid=4444,
                runner_proc=MockRunnerProc(),
                expected_runner_exe=staged_runner,
                pidpath_fn=lambda pid: "/Applications/Runner.app/Contents/MacOS/Runner",
                ps_rows_fn=lambda: [],
                kill_fn=lambda pid, sig: wrong_kills.append((pid, sig)),
                sleep_fn=lambda _: None,
            )
            self.assertEqual(wrong_kills, [])

    def test_dmg_mount_cleaned_up_on_failed_or_interrupted_copy(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            fake_dmg = root / "Runner-0.13.3-arm64.dmg"
            fake_dmg.write_bytes(b"dmg")

            for exc_to_raise in (
                subprocess.CalledProcessError(1, ["ditto"]),
                KeyboardInterrupt("sigint"),
            ):
                calls: list[tuple[list[str], float | None]] = []
                detached: list[pathlib.Path] = []

                def fake_run(cmd: list[str], **kwargs: object) -> None:
                    calls.append((cmd, kwargs.get("timeout")))  # type: ignore[arg-type]
                    if cmd[0] == "hdiutil" and cmd[1] == "attach":
                        mnt = pathlib.Path(cmd[cmd.index("-mountpoint") + 1])
                        (mnt / "Runner.app").mkdir(parents=True, exist_ok=True)
                    elif cmd[0] == "ditto":
                        raise exc_to_raise

                with self.assertRaises(type(exc_to_raise)):
                    perf_mac.prepare_app_bundle(
                        root,
                        profile="release",
                        skip_build=True,
                        app_arg=None,
                        dmg_arg=str(fake_dmg),
                        run_fn=fake_run,
                        detach_fn=lambda mnt: detached.append(mnt),
                    )
                self.assertEqual(detached, [root / "mnt"])
                self.assertEqual(calls[0][0][0], "hdiutil")
                self.assertIsNotNone(calls[0][1])
                self.assertEqual(calls[1][0][0], "ditto")
                self.assertIsNotNone(calls[1][1])

            # _detach_dmg_mount returns False on nonzero exit or timeout while still mounted.
            self.assertFalse(
                perf_mac._detach_dmg_mount(
                    root / "mnt",
                    run_fn=lambda *a, **kw: subprocess.CompletedProcess(a[0], 1),
                    ismount_fn=lambda _: True,
                )
            )
            self.assertFalse(
                perf_mac._detach_dmg_mount(
                    root / "mnt",
                    run_fn=lambda *a, **kw: (_ for _ in ()).throw(
                        subprocess.TimeoutExpired("hdiutil", 30)
                    ),
                    ismount_fn=lambda _: True,
                )
            )

            # Cleanup fallback retries detach when still mounted: returns None if retry succeeds.
            still_mounted = {"v": True}
            fallback_detached: list[pathlib.Path] = []

            def retry_detach_ok(mnt: pathlib.Path) -> None:
                fallback_detached.append(mnt)
                still_mounted["v"] = False

            rem = perf_mac.cleanup_owned_run(
                tmp_root=root,
                data_dirs=[],
                owned_helpers=set(),
                client=None,
                owned_sessions=[],
                daemon_verified=False,
                runner_pid=None,
                runner_proc=None,
                dmg_mount_point=root / "mnt",
                ps_rows_fn=lambda: [],
                detach_fn=retry_detach_ok,
                ismount_fn=lambda _: still_mounted["v"],
            )
            self.assertEqual(fallback_detached, [root / "mnt"])
            self.assertIsNone(rem)

            # If still mounted even after retry, cleanup surfaces the remaining mount path!
            rem_stuck = perf_mac.cleanup_owned_run(
                tmp_root=root,
                data_dirs=[],
                owned_helpers=set(),
                client=None,
                owned_sessions=[],
                daemon_verified=False,
                runner_pid=None,
                runner_proc=None,
                dmg_mount_point=root / "mnt",
                ps_rows_fn=lambda: [],
                detach_fn=lambda _: None,
                ismount_fn=lambda _: True,
            )
            self.assertEqual(rem_stuck, root / "mnt")

    def test_cleanup_rediscovers_private_setsid_daemon_only(self) -> None:
        kills: list[tuple[int, int]] = []
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            data_dir = root / "h" / "Library" / "Application Support" / "com.wycstudios.runner"
            priv_exe = str(data_dir / "bin" / "runnerd")
            priv_cmd = (
                f"{priv_exe} --app-data-dir {data_dir} "
                f"--endpoint {data_dir / 'runnerd.sock'}"
            )
            alive = {7777: True, 8888: True}

            def fake_pidpath(pid: int) -> str | None:
                if not alive.get(pid):
                    return None
                return priv_exe if pid == 7777 else "/Users/me/Library/Application Support/com.wycstudios.runner/bin/runnerd"

            def fake_cmd(pid: int) -> str | None:
                if not alive.get(pid):
                    return None
                return priv_cmd if pid == 7777 else "/Users/me/Library/Application Support/com.wycstudios.runner/bin/runnerd"

            def fake_kill(pid: int, sig: int) -> None:
                kills.append((pid, sig))
                alive[pid] = False

            perf_mac.cleanup_owned_run(
                tmp_root=root,
                data_dirs=[data_dir],
                owned_helpers=set(),
                client=None,
                owned_sessions=[],
                daemon_verified=False,
                runner_pid=None,
                runner_proc=None,
                expected_runner_exe=None,
                runnerd_pid=None,
                app_data_dir=None,
                pidpath_fn=fake_pidpath,
                ps_cmd_fn=fake_cmd,
                ps_rows_fn=lambda: [(7777, priv_cmd), (8888, "/Users/me/.../runnerd")],
                kill_fn=fake_kill,
                sleep_fn=lambda _: None,
            )
        self.assertEqual(kills, [(7777, signal.SIGTERM)])

    def test_terminate_revalidates_before_sigkill_against_pid_reuse(self) -> None:
        kills: list[tuple[int, int]] = []
        checks = {"n": 0}

        def verify(pid: int) -> bool:
            checks["n"] += 1
            # Owned for SIGTERM, then PID reused by unrelated process before SIGKILL!
            return checks["n"] == 1

        perf_mac.terminate_verified_process(
            5555,
            verify,
            kill_fn=lambda pid, sig: kills.append((pid, sig)),
            sleep_fn=lambda _: None,
            grace_secs=0.0,
        )
        self.assertEqual(kills, [(5555, signal.SIGTERM)])


class TestXctraceParsingAndBurstVisibility(unittest.TestCase):
    def test_toc_validation_checks_pid_schema_and_near_full_coverage(self) -> None:
        toc_xml = """<?xml version="1.0"?>
        <trace-toc><run number="1">
          <info>
            <target><process pid="1234" name="Runner"/></target>
            <summary>
                <start-date>2026-12-19T20:41:34.103+08:00</start-date>
                <end-date>2026-12-19T20:41:49.103+08:00</end-date>
                <duration>15.0</duration>
            </summary>
          </info>
          <data>
            <table schema="ca-client-presented-handler"/>
            <table schema="os-signpost"/>
          </data>
        </run></trace-toc>"""
        toc = perf_mac.parse_xctrace_toc(toc_xml)
        min_cov_15s = max(15.0 - 1.5, 0.85 * 15.0)
        self.assertIsNone(perf_mac.validate_xctrace_toc_for_pid(toc, 1234, min_duration_s=min_cov_15s))
        self.assertIsNotNone(perf_mac.validate_xctrace_toc_for_pid(toc, 9999, min_duration_s=min_cov_15s))

        # 8 s trace for a 15 s steady run MUST fail near-full coverage check.
        short_toc = perf_mac.parse_xctrace_toc(toc_xml.replace("<duration>15.0</duration>", "<duration>8.0</duration>"))
        self.assertIsNotNone(
            perf_mac.validate_xctrace_toc_for_pid(short_toc, 1234, min_duration_s=min_cov_15s)
        )

        # Missing ca-client-presented-handler table MUST fail even when PID and duration match.
        no_table_xml = toc_xml.replace('<table schema="ca-client-presented-handler"/>', "")
        no_table_toc = perf_mac.parse_xctrace_toc(no_table_xml)
        err = perf_mac.validate_xctrace_toc_for_pid(no_table_toc, 1234, min_duration_s=min_cov_15s)
        self.assertIsNotNone(err)
        self.assertIn("ca-client-presented-handler", err)

    def test_presented_frames_distinguishes_valid_empty_from_missing_or_malformed_xml(
        self,
    ) -> None:
        # Legitimate verified zero-frame idle export: schema node present, 0 rows.
        valid_empty = (
            '<?xml version="1.0"?><trace-query-result>'
            '<node><schema name="ca-client-presented-handler"/></node>'
            "</trace-query-result>"
        )
        self.assertEqual(perf_mac.parse_xctrace_presented_frames(valid_empty, 1234), [])
        idle = perf_mac.summarize_frame_metrics([], [], None, require_frames=False)
        self.assertEqual(idle["status"], "ok")
        self.assertEqual(idle["visible_frame_count"], 0)
        self.assertIsNone(idle["present_to_present_ms"])

        # Bare <trace-query-result/> without the schema node MUST raise (blocked!).
        with self.assertRaises(ValueError):
            perf_mac.parse_xctrace_presented_frames("<trace-query-result/>", 1234)

        # Wrong schema MUST raise.
        with self.assertRaises(ValueError):
            perf_mac.parse_xctrace_presented_frames(
                '<trace-query-result><node><schema name="other"/></node></trace-query-result>',
                1234,
            )

        # Malformed row missing valid start-time or process MUST raise.
        with self.assertRaises(ValueError):
            perf_mac.parse_xctrace_presented_frames(
                '<trace-query-result><node><schema name="ca-client-presented-handler"/>'
                "<row><start-time>not-an-int</start-time><process><pid>1234</pid></process></row>"
                "</node></trace-query-result>",
                1234,
            )
        with self.assertRaises(ValueError):
            perf_mac.parse_xctrace_presented_frames(
                '<trace-query-result><node><schema name="ca-client-presented-handler"/>'
                "<row><start-time>1000</start-time></row>"
                "</node></trace-query-result>",
                1234,
            )

    def test_presented_frames_uses_timestamp_column_not_at_time_column(self) -> None:
        # Exact real macOS xctrace 7-column ca-client-presented-handler row shape:
        # column 0 is trace-relative `timestamp`, column 3 is mach/uptime `at-time`!
        real_shape_xml = """<?xml version="1.0"?>
        <trace-query-result>
        <node xpath='//trace-toc[1]/run[1]/data[1]/table[1]'>
          <schema name="ca-client-presented-handler">
            <col><mnemonic>timestamp</mnemonic><name>Timestamp</name><engineering-type>start-time</engineering-type></col>
            <col><mnemonic>drawable-id</mnemonic><name>Drawable Id</name><engineering-type>displayed-surface-swap</engineering-type></col>
            <col><mnemonic>status</mnemonic><name>Status</name><engineering-type>uint64</engineering-type></col>
            <col><mnemonic>at-time</mnemonic><name>Requested Time</name><engineering-type>start-time</engineering-type></col>
            <col><mnemonic>delta</mnemonic><name>Delta</name><engineering-type>duration</engineering-type></col>
            <col><mnemonic>thread</mnemonic><name>Thread</name><engineering-type>thread</engineering-type></col>
            <col><mnemonic>process</mnemonic><name>Process</name><engineering-type>process</engineering-type></col>
          </schema>
          <row>
            <start-time id="1" fmt="00:00.374.100">374100625</start-time>
            <displayed-surface-swap id="2">215233</displayed-surface-swap>
            <uint64 id="3">2</uint64>
            <start-time id="4" fmt="21846:39:06.623.523">78647946623523408</start-time>
            <duration id="5">83</duration>
            <thread id="6"><tid id="7">133937946</tid><process id="8" fmt="Runner (60616)"><pid id="9">60616</pid></process></thread>
            <process ref="8"/>
          </row>
          <row>
            <start-time id="11">407433041</start-time>
            <displayed-surface-swap id="12">215234</displayed-surface-swap>
            <uint64 ref="3"/>
            <start-time id="13">78647948012417552</start-time>
            <sentinel/>
            <thread ref="6"/>
            <process ref="8"/>
          </row>
          <row>
            <start-time id="14">440732750</start-time>
            <displayed-surface-swap id="15">215235</displayed-surface-swap>
            <uint64 ref="3"/>
            <start-time id="16">78647949401308176</start-time>
            <sentinel/>
            <sentinel/>
            <sentinel/>
          </row>
        </node>
        </trace-query-result>"""
        self.assertEqual(
            perf_mac.parse_xctrace_presented_frames(real_shape_xml, 60616),
            [374_100_625, 407_433_041],
        )

    def test_presented_frames_and_render_intervals_resolve_refs(self) -> None:
        xml = """<?xml version="1.0"?>
        <trace-query-result><node><schema name="ca-client-presented-handler"/>
        <row>
            <start-time id="1">100000000</start-time>
            <process id="2" fmt="Runner (1234)"><pid id="3">1234</pid></process>
        </row>
        <row>
            <start-time id="4">116666667</start-time>
            <process ref="2"/>
        </row>
        <row>
            <start-time id="5">120000000</start-time>
            <process id="6" fmt="Other (9999)"><pid id="7">9999</pid></process>
        </row>
        </node></trace-query-result>"""
        self.assertEqual(
            perf_mac.parse_xctrace_presented_frames(xml, 1234),
            [100_000_000, 116_666_667],
        )

        signpost_xml = """<?xml version="1.0"?>
        <trace-query-result><node><schema name="os-signpost"/>
        <row>
            <event-time id="1">10000000</event-time>
            <event-type id="2">Begin</event-type>
            <subsystem id="3">com.apple.coreanimation</subsystem>
            <category id="4">CAMetalLayer</category>
            <signpost-name id="5">ClientDrawable</signpost-name>
            <os-signpost-identifier id="6">0x10</os-signpost-identifier>
            <process id="7" fmt="Runner (1234)"><pid id="8">1234</pid></process>
        </row>
        <row>
            <event-time id="9">12500000</event-time>
            <event-type id="10">End</event-type>
            <subsystem ref="3"/><category ref="4"/><signpost-name ref="5"/>
            <os-signpost-identifier ref="6"/><process ref="7"/>
        </row>
        </node></trace-query-result>"""
        self.assertEqual(
            perf_mac.parse_xctrace_render_intervals(signpost_xml, 1234),
            [(10_000_000, 2.5)],
        )

    def test_active_case_zero_frames_is_blocked_while_idle_zero_is_ok(self) -> None:
        idle = perf_mac.summarize_frame_metrics([], [], None, require_frames=False)
        self.assertEqual(idle["status"], "ok")
        self.assertEqual(idle["visible_frame_count"], 0)
        self.assertIsNone(idle["present_to_present_ms"])

        spinner_zero = perf_mac.summarize_frame_metrics([], [], None, require_frames=True)
        self.assertEqual(spinner_zero["status"], "blocked")
        self.assertIsNone(spinner_zero["visible_frame_count"])

    def test_recorder_startup_error_preserved_and_helper_kept_on_interrupt(self) -> None:
        helpers: set = set()
        with tempfile.TemporaryDirectory() as td:
            rec = perf_mac.XctraceRecorder(1234, pathlib.Path(td) / "t.trace", 5, helpers)
            rec.error = "startup failed"
            _, _, _, err = rec.wait_and_parse()
            self.assertEqual(err, "startup failed")

            # Simulate an active helper interrupted during wait_and_parse, then verify cleanup reaps it.
            proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(10)"])
            helpers.add(proc)
            rec2 = perf_mac.XctraceRecorder(1234, pathlib.Path(td) / "t2.trace", 5, helpers)
            rec2._proc = proc
            orig_wait = proc.wait

            def boom(timeout: float | None = None) -> int:
                raise KeyboardInterrupt("sigint")

            proc.wait = boom  # type: ignore[method-assign]
            try:
                with self.assertRaises(KeyboardInterrupt):
                    rec2.wait_and_parse()
                self.assertIn(proc, helpers)
            finally:
                proc.wait = orig_wait  # type: ignore[method-assign]
                perf_mac.cleanup_owned_run(
                    tmp_root=pathlib.Path(td),
                    data_dirs=[],
                    owned_helpers=helpers,
                    client=None,
                    owned_sessions=[],
                    daemon_verified=False,
                    runner_pid=None,
                    runner_proc=None,
                    expected_runner_exe=None,
                    runnerd_pid=None,
                    app_data_dir=None,
                )
                self.assertNotIn(proc, helpers)
                self.assertIsNotNone(proc.poll())

            # Startup timeout error must terminate and reap a stalled helper immediately
            # instead of leaving it attached during subsequent cases.
            stalled = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(10)"])
            helpers.add(stalled)
            rec3 = perf_mac.XctraceRecorder(1234, pathlib.Path(td) / "t3.trace", 5, helpers)
            rec3._proc = stalled
            rec3.error = "xctrace did not signal recording start within 30s"
            try:
                _, _, _, err3 = rec3.wait_and_parse()
                self.assertIn("did not signal", err3)
                self.assertNotIn(stalled, helpers)
                self.assertIsNotNone(stalled.poll())
            finally:
                if stalled.poll() is None:
                    stalled.kill()
                    stalled.wait(timeout=3)

    def test_setup_many_terminals_locks_first_tab_before_creating_background_tabs(
        self,
    ) -> None:
        # Faithfully model Runner's TabSet::from_rows / replace_rows:
        # new tabs prepend to the front (smallest position), so if active_tab_id is
        # not yet locked when multiple tabs arrive together, the newest tab wins;
        # once window_snapshot confirms an active tab, replace_rows preserves it.
        class MockTabClient:
            def __init__(self) -> None:
                self.seq = 0
                self.tabs: list[tuple[str, str]] = []
                self.active_tab_id: str | None = None
                self.events: list[str] = []

            def request(self, name: str, params: dict | None = None) -> object:
                if name == "session_start_shell_in":
                    self.seq += 1
                    sid = f"sess-{self.seq:02d}"
                    self.events.append(f"start:{sid}")
                    return {"id": sid}
                if name == "node_tab_upsert":
                    inp = (params or {})["input"]
                    tid = inp["id"]
                    layout = json.loads(inp["layout"])
                    sid = layout["slots"][0]
                    self.tabs = [(t, s) for t, s in self.tabs if t != tid]
                    # New tabs open at position 0 (front of list).
                    self.tabs.insert(0, (tid, sid))
                    self.events.append(f"upsert:{tid}:{sid}")
                    return {"id": tid}
                if name == "window_snapshot":
                    if self.active_tab_id is None and self.tabs:
                        self.active_tab_id = self.tabs[0][0]
                    visible = [
                        {"type": "DirectChat", "value": sid}
                        for tid, sid in self.tabs
                        if tid == self.active_tab_id
                    ]
                    self.events.append(f"snapshot:{self.active_tab_id}")
                    return [{"label": "main", "subjects": visible}]
                raise AssertionError(f"unexpected request {name}")

        client = MockTabClient()
        owned_sessions: list[str] = []
        owned_tabs: list[str] = []
        sids: list[str] = []
        extra_tabs: list[str] = []
        perf_mac.setup_many_terminals(
            client,
            pathlib.Path("/tmp"),
            "tab-active-01",
            owned_sessions,
            owned_tabs,
            sids=sids,
            extra_tabs=extra_tabs,
            count=25,
            settle_secs=0.0,
        )
        self.assertEqual(len(sids), 25)
        self.assertEqual(len(extra_tabs), 24)
        self.assertEqual(client.active_tab_id, "tab-active-01")
        # First snapshot lock MUST occur before the 2nd shell starts.
        self.assertLess(
            client.events.index("snapshot:tab-active-01"),
            client.events.index("start:sess-02"),
        )
        snap = client.request("window_snapshot")
        self.assertEqual(snap[0]["subjects"], [{"type": "DirectChat", "value": "sess-01"}])

    def test_burst_visibility_requires_post_marker_frame_and_trims_cpu_rss_interval(
        self,
    ) -> None:
        # 1) Trace ending 10 s BEFORE pty_done -> MUST be blocked (never 1000 ms!).
        incomplete = perf_mac.evaluate_burst_visibility(
            presented_ns=[2_000_000_000],
            render_intervals=[(2_000_000_000, 1.5)],
            trace_start_epoch=1000.0,
            trace_end_epoch=1005.0,
            release_epoch=1001.0,
            pty_done_epoch=1015.0,
            capture_error=None,
        )
        self.assertIsNone(incomplete["visible_ms"])
        self.assertIsNone(incomplete["final_epoch"])
        self.assertIn("ended before", incomplete["blocked_reason"])

        # 2) Full trace [1000, 1020], release=1001, ONLY pre-marker frame at 1002,
        #    PTY marker at 1015 -> MUST be blocked (never credits pre-marker frame 1002!).
        pre_marker_only = perf_mac.evaluate_burst_visibility(
            presented_ns=[2_000_000_000],
            render_intervals=[(2_000_000_000, 1.5)],
            trace_start_epoch=1000.0,
            trace_end_epoch=1020.0,
            release_epoch=1001.0,
            pty_done_epoch=1015.0,
            capture_error=None,
        )
        self.assertIsNone(pre_marker_only["visible_ms"])
        self.assertIsNone(pre_marker_only["final_epoch"])
        self.assertIn("after PTY completion marker", pre_marker_only["blocked_reason"])

        # 3) Conservative first presented frame strictly at or after pty_done (1001.25):
        #    picks 1001.28 (NOT pre-marker 1001.10 and NOT later unrelated 1001.95 or 1005.0).
        complete = perf_mac.evaluate_burst_visibility(
            presented_ns=[
                500_000_000,    # 1000.50 (pre-release, excluded)
                1_100_000_000,  # 1001.10 (in burst, before pty_done)
                1_280_000_000,  # 1001.28 (first frame >= pty_done 1001.25 -> selected!)
                1_950_000_000,  # 1001.95 (later post-marker frame, excluded!)
                5_000_000_000,  # 1005.00 (post-burst unrelated frame, excluded)
            ],
            render_intervals=[
                (500_000_000, 9.9),
                (1_100_000_000, 1.2),
                (1_280_000_000, 1.6),
                (1_950_000_000, 4.4),
                (5_000_000_000, 8.8),
            ],
            trace_start_epoch=1000.0,
            trace_end_epoch=1010.0,
            release_epoch=1001.0,
            pty_done_epoch=1001.25,
        )
        self.assertEqual(complete["visible_ms"], 280.0)
        self.assertAlmostEqual(complete["final_epoch"], 1001.28, places=6)
        self.assertEqual(complete["window_presented_ns"], [1_100_000_000, 1_280_000_000])
        self.assertEqual(complete["window_render_ms"], [1.2, 1.6])

        # 4) Timestamped CPU/RSS trimming uses ONLY in-window samples even when
        #    [start_epoch, end_epoch] falls between 50 ms sampler ticks (never pulling
        #    outside-window spikes at 0.000 or 0.300).
        ticks = [
            (1000.000, 0.00, 999.0),  # before release (0.001) -> excluded
            (1000.050, 1.00, 110.0),  # in window
            (1000.100, 1.02, 115.0),  # in window
            (1000.150, 1.05, 120.0),  # in window (peak RSS)
            (1000.200, 1.08, 118.0),  # in window
            (1000.250, 1.10, 116.0),  # in window (delta cpu=0.10s over 0.20s = 50.0%)
            (1000.300, 2.50, 888.0),  # after final (0.280) -> excluded!
        ]
        trimmed = perf_mac.summarize_timestamped_samples(
            ticks, pid=42, start_epoch=1000.001, end_epoch=1000.280
        )
        self.assertEqual(trimmed["status"], "ok")
        self.assertEqual(trimmed["mean_cpu_pct"], 50.0)
        self.assertEqual(trimmed["peak_rss_mib"], 120.0)
        self.assertEqual(trimmed["samples"], 5)

        # Fewer than 2 in-window samples -> CPU/status unavailable (never extrapolated outside window).
        sparse = perf_mac.summarize_timestamped_samples(
            ticks, pid=42, start_epoch=1000.001, end_epoch=1000.060
        )
        self.assertEqual(sparse["samples"], 1)
        self.assertIsNone(sparse["mean_cpu_pct"])
        self.assertEqual(sparse["status"], "unavailable")

    def test_burst_script_bounded_file_gate_timeout_and_completion(self) -> None:
        # Producer bounds must exceed xctrace startup wait + max 6s termination reap.
        self.assertGreater(
            perf_mac.BURST_GATE_TIMEOUT_SECS, perf_mac.XCTRACE_READY_TIMEOUT_SECS + 6.0
        )
        self.assertGreater(
            perf_mac.SPINNER_EXTRA_SECS, perf_mac.XCTRACE_READY_TIMEOUT_SECS + 6.0
        )
        with tempfile.TemporaryDirectory() as td:
            d = pathlib.Path(td)
            burst_py = d / "burst.py"
            burst_py.write_text(perf_mac.BURST_SCRIPT_SOURCE, encoding="utf-8")
            payload = d / "payload.txt"
            payload.write_bytes(b"hello-burst\n")
            marker_file = d / "marker.txt"
            marker_file.write_text("PERF_BURST_DONE_xyz\n", encoding="utf-8")

            # 1) Missing go_file exits with code 2 after bounded wait (never hangs!).
            r_timeout = subprocess.run(
                [
                    sys.executable,
                    str(burst_py),
                    str(d / "r1"),
                    str(d / "never"),
                    str(payload),
                    str(marker_file),
                    "0.1",
                ],
                capture_output=True,
                timeout=5,
            )
            self.assertEqual(r_timeout.returncode, 2)

            # 2) Creating go_file completes cleanly and streams payload + marker.
            go_file = d / "go"
            ready_file = d / "r2"
            proc = subprocess.Popen(
                [
                    sys.executable,
                    str(burst_py),
                    str(ready_file),
                    str(go_file),
                    str(payload),
                    str(marker_file),
                    "5.0",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            perf_mac._wait_for_file(ready_file, timeout_s=5.0)
            go_file.write_text("go\n", encoding="utf-8")
            out, _ = proc.communicate(timeout=5)
            self.assertEqual(proc.returncode, 0)
            self.assertTrue(perf_mac.contains_exact_line(out.decode(), "PERF_BURST_DONE_xyz"))


class TestComparisonsAndArtifactIdentity(unittest.TestCase):
    def test_repeatability_floors_relative_missing_exclusion_and_cli_exit_codes(
        self,
    ) -> None:
        # CPU floor = 2.0 pp: diff 1.9 <= 2.0 passes; diff 2.2 > 2.0 fails.
        self.assertEqual(
            perf_mac.check_repeatability_metric("runner_cpu_pct", 1.0, 2.9, 2.0)["status"],
            "pass",
        )
        self.assertEqual(
            perf_mac.check_repeatability_metric("runner_cpu_pct", 1.0, 3.2, 2.0)["status"],
            "fail",
        )
        # RSS floor = 10.0 MiB: diff 9.5 <= 10.0 passes; 15% relative rule on larger values.
        self.assertEqual(
            perf_mac.check_repeatability_metric("runner_peak_rss_mib", 50.0, 59.5, 10.0)["status"],
            "pass",
        )
        self.assertEqual(
            perf_mac.check_repeatability_metric("runner_peak_rss_mib", 100.0, 114.0, 10.0)["status"],
            "pass",
        )
        self.assertEqual(
            perf_mac.check_repeatability_metric("runner_peak_rss_mib", 100.0, 120.0, 10.0)["status"],
            "fail",
        )
        # Frame-time floor = 1.0 ms and missing values excluded (never zero-substituted).
        self.assertEqual(
            perf_mac.check_repeatability_metric("render_p95_ms", 0.4, 1.3, 1.0)["status"],
            "pass",
        )
        self.assertEqual(
            perf_mac.check_repeatability_metric("present_p50_ms", None, 16.6, 1.0)["status"],
            "excluded",
        )

        # CLI --compare returns 0 on passing pair and 1 on failing pair.
        with tempfile.TemporaryDirectory() as td:
            d = pathlib.Path(td)
            run_a = {
                "metadata": {},
                "cases": {
                    "spinner": {
                        "status": "ok",
                        "runner": {"mean_cpu_pct": 10.0, "peak_rss_mib": 150.0},
                        "runnerd": {"mean_cpu_pct": 2.0, "peak_rss_mib": 40.0},
                        "frames": {
                            "status": "ok",
                            "visible_frame_count": 150,
                            "present_to_present_ms": {"count": 149, "p50": 100.0, "p95": 105.0},
                            "render_duration_ms": {"count": 150, "p50": 1.2, "p95": 2.0},
                        },
                    }
                },
            }
            run_b_pass = {
                "metadata": {},
                "cases": {
                    "spinner": {
                        "status": "ok",
                        "runner": {"mean_cpu_pct": 11.0, "peak_rss_mib": 158.0},
                        "runnerd": {"mean_cpu_pct": 3.5, "peak_rss_mib": 45.0},
                        "frames": {
                            "status": "ok",
                            "visible_frame_count": 150,
                            "present_to_present_ms": {"count": 149, "p50": 102.0, "p95": 108.0},
                            "render_duration_ms": {"count": 150, "p50": 1.5, "p95": 2.4},
                        },
                    }
                },
            }
            run_b_fail = {
                "metadata": {},
                "cases": {
                    "spinner": {
                        "status": "ok",
                        "runner": {"mean_cpu_pct": 30.0, "peak_rss_mib": 150.0},
                        "runnerd": {"mean_cpu_pct": 2.0, "peak_rss_mib": 40.0},
                        "frames": {"status": "blocked", "reason": "test"},
                    }
                },
            }
            p_a = d / "a.json"
            p_pass = d / "b_pass.json"
            p_fail = d / "b_fail.json"
            p_a.write_text(json.dumps(run_a), encoding="utf-8")
            p_pass.write_text(json.dumps(run_b_pass), encoding="utf-8")
            p_fail.write_text(json.dumps(run_b_fail), encoding="utf-8")

            self.assertEqual(perf_mac.main(["--compare", str(p_a), str(p_pass)]), 0)
            self.assertEqual(perf_mac.main(["--compare", str(p_a), str(p_fail)]), 1)

    def test_failed_case_excluded_and_disjoint_comparisons_fail(self) -> None:
        failed_run = {
            "metadata": {},
            "cases": {
                "split": {
                    "status": "failed",
                    "runner": {"mean_cpu_pct": 5.0, "peak_rss_mib": 120.0},
                    "runnerd": {"mean_cpu_pct": 1.0, "peak_rss_mib": 30.0},
                    "frames": {"status": "ok", "visible_frame_count": 100},
                }
            },
        }
        rep = perf_mac.compare_repeatability(failed_run, failed_run)
        self.assertEqual(rep["status"], "fail")
        self.assertEqual(rep["counts"]["passed"], 0)

        # Blocked PTY-only burst vs visible burst MUST NOT compare across mismatched intervals.
        visible_burst = {
            "metadata": {},
            "cases": {
                "burst": {
                    "status": "ok",
                    "runner": {"mean_cpu_pct": 80.0, "peak_rss_mib": 200.0},
                    "runnerd": {"mean_cpu_pct": 25.0, "peak_rss_mib": 50.0},
                    "frames": {"status": "ok", "visible_frame_count": 20},
                }
            },
        }
        blocked_burst = {
            "metadata": {},
            "cases": {
                "burst": {
                    "status": "blocked",
                    "visibility_status": "blocked",
                    "runner": {"mean_cpu_pct": 80.0, "peak_rss_mib": 200.0},
                    "runnerd": {"mean_cpu_pct": 25.0, "peak_rss_mib": 50.0},
                    "frames": {"status": "blocked", "reason": "no post-marker frame"},
                }
            },
        }
        self.assertEqual(perf_mac.compare_repeatability(visible_burst, blocked_burst)["status"], "fail")
        self.assertEqual(perf_mac.compare_baseline(visible_burst, blocked_burst)["status"], "fail")

        # Disjoint cases MUST fail (never PASS with 0 checks!).
        run_a = {"metadata": {}, "cases": {"idle": {"runner": {"mean_cpu_pct": 1.0}}}}
        run_b = {"metadata": {}, "cases": {"many": {"runner": {"mean_cpu_pct": 2.0}}}}
        rep_disjoint = perf_mac.compare_repeatability(run_a, run_b)
        self.assertEqual(rep_disjoint["status"], "fail")
        base_disjoint = perf_mac.compare_baseline(run_a, run_b)
        self.assertEqual(base_disjoint["status"], "fail")

    def test_external_artifact_identity_does_not_attribute_harness_head(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bundle = pathlib.Path(td) / "Runner.app"
            macos = bundle / "Contents" / "MacOS"
            macos.mkdir(parents=True)
            (macos / "Runner").write_bytes(b"runner-bin")
            (macos / "runner-agent-cli").write_bytes(b"cli-bin")
            (bundle / "Contents" / "Info.plist").write_text(
                '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>'
                "<key>CFBundleShortVersionString</key><string>0.13.3</string>"
                "</dict></plist>",
                encoding="utf-8",
            )
            ext = perf_mac.build_artifact_identity(
                "dmg:Runner-0.13.3-arm64.dmg", "release", bundle, "deadbeef1234"
            )
            self.assertEqual(ext["commit"], "external/unknown")
            self.assertNotEqual(ext["commit"], "deadbeef1234")
            self.assertIsNotNone(ext["runner_sha256"])
            self.assertIsNotNone(ext["cli_sha256"])

            ext_explicit = perf_mac.build_artifact_identity(
                "dmg:Runner-0.13.3-arm64.dmg",
                "release",
                bundle,
                "deadbeef1234",
                explicit_artifact_commit="14e96704",
            )
            self.assertEqual(ext_explicit["commit"], "14e96704")


class TestMockDaemonSocket(unittest.TestCase):
    def test_head_resolve_live_capture_and_nested_err_propagation(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            sock_path = pathlib.Path(td) / "head.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)

            def serve() -> None:
                conn, _ = srv.accept()
                try:
                    kind, _ = _recv_frame_from_conn(conn)
                    assert kind == perf_mac.KIND_HELLO
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_WELCOME,
                            json.dumps({"exe_sha256": "h", "pid": 111, "started_at": "now"}).encode(),
                        )
                    )
                    # 1) session_resolve_live returns real started_at.
                    kind, payload = _recv_frame_from_conn(conn)
                    req = json.loads(payload)
                    assert "session_resolve_live" in req["request"]
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_RESPONSE,
                            json.dumps(
                                {
                                    "id": req["id"],
                                    "response": {
                                        "session_resolve_live": {
                                            "Ok": {
                                                "Ok": {
                                                    "session_id": "s1",
                                                    "started_at": "2026-12-19T12:00:00Z",
                                                }
                                            }
                                        }
                                    },
                                }
                            ).encode(),
                        )
                    )
                    # 2) First session_capture succeeds with exact started_at.
                    kind, payload = _recv_frame_from_conn(conn)
                    req = json.loads(payload)
                    args = req["request"]["session_capture"]["args"]
                    assert args["started_at"] == "2026-12-19T12:00:00Z"
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_RESPONSE,
                            json.dumps(
                                {
                                    "id": req["id"],
                                    "response": {
                                        "session_capture": {
                                            "Ok": {"Ok": {"session_id": "s1", "content": "REAL_TEXT"}}
                                        }
                                    },
                                }
                            ).encode(),
                        )
                    )
                    # 3) Second session_capture returns nested SessionOpError -> must propagate!
                    kind, payload = _recv_frame_from_conn(conn)
                    req = json.loads(payload)
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_RESPONSE,
                            json.dumps(
                                {
                                    "id": req["id"],
                                    "response": {
                                        "session_capture": {
                                            "Ok": {"Err": {"kind": "refused", "message": "stale"}}
                                        }
                                    },
                                }
                            ).encode(),
                        )
                    )
                finally:
                    conn.close()
                    srv.close()

            t = threading.Thread(target=serve, daemon=True)
            t.start()
            client = perf_mac.RunnerSocket(sock_path, exe_sha256="h")
            try:
                self.assertEqual(client.capture_text("s1"), "REAL_TEXT")
                with self.assertRaises(perf_mac.DaemonRequestError):
                    client.capture_text("s1")
            finally:
                client.close()
                t.join(timeout=3.0)

    def test_legacy_v0133_vt_fallback_accepts_vt_and_rejects_ghostty_binary(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            sock_path = pathlib.Path(td) / "v0133.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)

            def serve() -> None:
                conn, _ = srv.accept()
                try:
                    _recv_frame_from_conn(conn)
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_WELCOME,
                            json.dumps({"exe_sha256": "v", "pid": 222, "started_at": "now"}).encode(),
                        )
                    )
                    # session_resolve_live -> unknown variant (v0.13.3).
                    _, payload = _recv_frame_from_conn(conn)
                    req = json.loads(payload)
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_REQUEST_ERROR,
                            json.dumps({"id": req["id"], "message": "unknown variant `session_resolve_live`"}).encode(),
                        )
                    )
                    # Attach 1: valid 40-byte v0.13.3 VT header + SNAPSHOT_DATA.
                    kind, payload = _recv_frame_from_conn(conn)
                    assert kind == perf_mac.KIND_ATTACH
                    aid = struct.unpack_from("<Q", payload, 0)[0]
                    hdr = struct.pack("<QQQHHQI", aid, 1, 1, 120, 36, 0, 0xFFFFFFFF)
                    conn.sendall(perf_mac.encode_frame(perf_mac.KIND_SNAPSHOT, hdr))
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_SNAPSHOT_DATA,
                            struct.pack("<QB", aid, 1) + b"LEGACY_OK\n",
                        )
                    )
                    kind, _ = _recv_frame_from_conn(conn)
                    assert kind == perf_mac.KIND_DETACH

                    # Attach 2: GhosttyBinary snapshot header -> client must reject!
                    kind, payload = _recv_frame_from_conn(conn)
                    assert kind == perf_mac.KIND_ATTACH
                    aid2 = struct.unpack_from("<Q", payload, 0)[0]
                    bin_hdr = struct.pack("<QQQBB", aid2, 2, 1, 0, 1) + b"\x00" * 20
                    conn.sendall(perf_mac.encode_frame(perf_mac.KIND_SNAPSHOT, bin_hdr))
                    kind, _ = _recv_frame_from_conn(conn)
                    assert kind == perf_mac.KIND_DETACH
                finally:
                    conn.close()
                    srv.close()

            t = threading.Thread(target=serve, daemon=True)
            t.start()
            client = perf_mac.RunnerSocket(sock_path, exe_sha256="v")
            try:
                self.assertEqual(client.capture_text("s1"), "LEGACY_OK\n")
                with self.assertRaises(perf_mac.DaemonRequestError):
                    client.capture_text("s1")
            finally:
                client.close()
                t.join(timeout=3.0)

    def test_rpc_request_times_out_despite_unrelated_event_flood(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            sock_path = pathlib.Path(td) / "flood.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)
            stop = threading.Event()

            def serve() -> None:
                conn, _ = srv.accept()
                try:
                    _recv_frame_from_conn(conn)
                    conn.sendall(
                        perf_mac.encode_frame(
                            perf_mac.KIND_WELCOME,
                            json.dumps({"exe_sha256": "f", "pid": 333, "started_at": "now"}).encode(),
                        )
                    )
                    _recv_frame_from_conn(conn)
                    # Flood unrelated EVENT frames without ever replying.
                    while not stop.is_set():
                        try:
                            conn.sendall(perf_mac.encode_frame(perf_mac.KIND_EVENT, b"{}"))
                        except OSError:
                            break
                        time.sleep(0.02)
                finally:
                    conn.close()
                    srv.close()

            t = threading.Thread(target=serve, daemon=True)
            t.start()
            client = perf_mac.RunnerSocket(sock_path, exe_sha256="f", timeout_s=0.25)
            try:
                t0 = time.monotonic()
                with self.assertRaises(TimeoutError):
                    client.request("window_snapshot", timeout_s=0.25)
                self.assertLess(time.monotonic() - t0, 1.5)
            finally:
                stop.set()
                client.close()
                t.join(timeout=3.0)


if __name__ == "__main__":
    unittest.main()

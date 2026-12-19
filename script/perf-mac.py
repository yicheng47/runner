#!/usr/bin/env python3
"""Isolated macOS live performance baseline harness (`make perf`).

Launches an isolated Runner build (current checkout in release/debug profile,
an existing `.app` bundle, or a release `.dmg` such as v0.13.3) with a short
private temporary HOME and data directory (< 104-byte Unix socket path),
verifies positive process ownership before driving, sampling, or signaling
anything, runs five local-shell workloads in one fixed foreground window, and
reports Runner and `runnerd` CPU, peak RSS, visible frame counts, and
frame-time percentiles.
"""

from __future__ import annotations

import argparse
import ctypes
import datetime as dt
import hashlib
import json
import math
import os
import pathlib
import platform
import re
import secrets
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import xml.etree.ElementTree as ET
from typing import Any, Callable

ROOT_DIR = pathlib.Path(__file__).resolve().parent.parent

# Daemon Unix socket wire frame kinds (shared by v0.13.3 and HEAD).
KIND_HELLO = 1
KIND_WELCOME = 2
KIND_MISMATCH = 3
KIND_SHUTDOWN = 4
KIND_REQUEST = 5
KIND_RESPONSE = 6
KIND_EVENT = 7
KIND_ATTACH = 8
KIND_SNAPSHOT = 9
KIND_INPUT = 13
KIND_ATTACH_ERROR = 16
KIND_DETACH = 17
KIND_SNAPSHOT_DATA = 18
KIND_REQUEST_ERROR = 19
KIND_SNAPSHOT_ERROR = 21

ALL_CASES = ("idle", "spinner", "split", "burst", "many")
ACTIVE_FRAME_CASES = frozenset({"spinner", "split", "burst"})
BURST_PAYLOAD_BYTES = 50 * 1024 * 1024
DEFAULT_WINDOW_WIDTH = 1440
DEFAULT_WINDOW_HEIGHT = 900
DEFAULT_WARMUP_SECS = 5.0
DEFAULT_SAMPLE_SECS = 15.0
DEFAULT_SAMPLE_INTERVAL_SECS = 0.25
BURST_SAMPLE_INTERVAL_SECS = 0.05
XCTRACE_READY_TIMEOUT_SECS = 30.0
BURST_GATE_TIMEOUT_SECS = 45
SPINNER_EXTRA_SECS = 45

# macOS sockaddr_un.sun_path is 104 bytes including the trailing NUL terminator.
MAX_UNIX_SOCKET_PATH_BYTES = 103
LEGACY_V0133_SNAPSHOT_HEADER_BYTES = 40

# Repeatability tolerances from docs/features/831-performance-benchmarks.md.
REPEATABILITY_REL_TOL = 0.15
REPEATABILITY_FLOOR_CPU_PP = 2.0
REPEATABILITY_FLOOR_RSS_MIB = 10.0
REPEATABILITY_FLOOR_FRAME_MS = 1.0

XCTRACE_SOURCE = "xcrun xctrace (Metal Application)"
XCTRACE_PRESENT_EVENT = "ca-client-presented-handler (CAMetalDrawable presented)"
XCTRACE_RENDER_EVENT = (
    "os-signpost com.apple.coreanimation/CAMetalLayer ClientDrawable Begin->End"
)

CROCKFORD_BASE32 = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
_LAST_ULID_MS = 0
_LAST_ULID_RAND = 0

STRIP_ENV_PREFIXES = ("CLAUDE", "CODEX", "RUNNER_", "ANTHROPIC_")
STRIP_ENV_EXACT = frozenset({"NO_COLOR"})

ANSI_ESCAPE_RE = re.compile(
    r"\x1b(?:\][^\x07\x1b]*(?:\x07|\x1b\\)|\[[0-?]*[ -/]*[@-~]|[@-Z\\-_])"
)

# Standalone scripts written into the private temp work dir so literal markers
# never appear in echoed shell input and no blocking FIFO is required.
SPINNER_SCRIPT_SOURCE = """\
import os
import sys
import time

stop_file = sys.argv[1]
max_secs = float(sys.argv[2])
ready_file = sys.argv[3]
frames = "|/-\\\\"

with open(ready_file, "w", encoding="utf-8") as fh:
    fh.write("ready\\n")

start = time.monotonic()
i = 0
while time.monotonic() - start < max_secs and not os.path.exists(stop_file):
    sys.stdout.write(f"\\rPERF_SPINNER {frames[i & 3]} {i:06d}")
    sys.stdout.flush()
    i += 1
    rem = (start + i * 0.1) - time.monotonic()
    if rem > 0:
        time.sleep(rem)

sys.stdout.write("\\nPERF_SPINNER_DONE\\n")
sys.stdout.flush()
"""

EMIT_MARKER_SCRIPT_SOURCE = """\
import sys

clear_screen = sys.argv[1] == "1"
marker_path = sys.argv[2]
with open(marker_path, "r", encoding="utf-8") as fh:
    marker = fh.read().strip()
if clear_screen:
    sys.stdout.write("\\033[2J\\033[H")
sys.stdout.write(marker + "\\n")
sys.stdout.flush()
"""

BURST_SCRIPT_SOURCE = """\
import os
import sys
import time

ready_file = sys.argv[1]
go_file = sys.argv[2]
payload_file = sys.argv[3]
marker_file = sys.argv[4]
max_wait_secs = float(sys.argv[5])

with open(ready_file, "w", encoding="utf-8") as fh:
    fh.write("ready\\n")

deadline = time.monotonic() + max_wait_secs
while not os.path.exists(go_file):
    if time.monotonic() >= deadline:
        sys.exit(2)
    time.sleep(0.005)

out = sys.stdout.buffer
with open(payload_file, "rb") as fh:
    while True:
        chunk = fh.read(65536)
        if not chunk:
            break
        out.write(chunk)
with open(marker_file, "rb") as mf:
    marker = mf.read().strip()
out.write(marker + b"\\n")
out.flush()
"""


def make_ulid(now_ms: int | None = None) -> str:
    """Return a valid 26-character Crockford Base32 ULID."""
    global _LAST_ULID_MS, _LAST_ULID_RAND
    ts = int(time.time() * 1000) if now_ms is None else int(now_ms)
    if ts < 0 or ts >= (1 << 48):
        raise ValueError(f"ULID timestamp out of 48-bit range: {ts}")
    if now_ms is None and ts == _LAST_ULID_MS:
        rand_bits = (_LAST_ULID_RAND + 1) & ((1 << 80) - 1)
    else:
        rand_bits = secrets.randbits(80)
    if now_ms is None:
        _LAST_ULID_MS = ts
        _LAST_ULID_RAND = rand_bits
    value = (ts << 80) | rand_bits
    chars = []
    for _ in range(26):
        chars.append(CROCKFORD_BASE32[value & 0x1F])
        value >>= 5
    return "".join(reversed(chars))


def make_private_tmp_root(base_dir: str | None = None) -> pathlib.Path:
    """Create a short private temp root so macOS Unix socket paths stay < 104 bytes."""
    if base_dir is not None:
        chosen = base_dir
    elif pathlib.Path("/private/tmp").is_dir():
        chosen = "/private/tmp"
    else:
        chosen = tempfile.gettempdir()
    return pathlib.Path(tempfile.mkdtemp(dir=chosen, prefix="rp"))


def validate_unix_socket_paths(data_dirs: list[pathlib.Path]) -> None:
    """Ensure every isolated runnerd.sock path fits within macOS sun_path limits."""
    for data_dir in data_dirs:
        sock_path = data_dir / "runnerd.sock"
        raw_len = len(str(sock_path).encode("utf-8"))
        if raw_len > MAX_UNIX_SOCKET_PATH_BYTES:
            raise ValueError(
                f"isolated runnerd.sock path too long ({raw_len} > {MAX_UNIX_SOCKET_PATH_BYTES} bytes): {sock_path}"
            )


def encode_frame(kind: int, payload: bytes) -> bytes:
    """Encode a Runner daemon Unix-socket wire frame."""
    return struct.pack("<IB", len(payload) + 1, kind) + payload


def decode_frame_header(header: bytes) -> tuple[int, int]:
    """Decode a 5-byte frame header into (payload_len, kind)."""
    if len(header) != 5:
        raise ValueError(f"expected 5 header bytes, got {len(header)}")
    total_len, kind = struct.unpack("<IB", header)
    if total_len < 1:
        raise ValueError(f"invalid wire frame length {total_len}")
    return total_len - 1, kind


def encode_input_payload(session_id: str, data: bytes) -> bytes:
    sid = session_id.encode("utf-8")
    return struct.pack("<H", len(sid)) + sid + data


def encode_attach_payload(attach_id: int, session_id: str) -> bytes:
    sid = session_id.encode("utf-8")
    return struct.pack("<QH", attach_id, len(sid)) + sid


def is_legacy_vt_snapshot_header(payload: bytes) -> bool:
    """Return True only when a SNAPSHOT header describes UTF-8 VT bytes, never GhosttyBinary."""
    # v0.13.3 legacy header: u64(id)+u64(sub)+u64(seq)+u16(cols)+u16(rows)+u64(unfinished)+u32(char) = 40 B.
    if len(payload) == LEGACY_V0133_SNAPSHOT_HEADER_BYTES:
        return True
    # HEAD header: u64(id)+u64(sub)+u64(seq)+u8(has_activity)[+4*u64]+u8(format_tag)...
    if len(payload) < 26:
        return False
    has_activity = payload[24]
    if has_activity == 0:
        tag_offset = 25
    elif has_activity == 1:
        tag_offset = 25 + 32
    else:
        return False
    if len(payload) <= tag_offset:
        return False
    format_tag = payload[tag_offset]
    # Bit 7 marks unavailable; low 7 bits: 0 = Vt, 1 = GhosttyBinary.
    unavailable = (format_tag & 0x80) != 0
    fmt = format_tag & 0x7F
    return (not unavailable) and fmt == 0


def strip_ansi(text: str) -> str:
    return ANSI_ESCAPE_RE.sub("", text)


def contains_exact_line(text: str, marker: str) -> bool:
    """Match marker strictly as a standalone output line (never inside an echoed command)."""
    cleaned = strip_ansi(text).replace("\r\n", "\n").replace("\r", "\n")
    return any(line.strip() == marker for line in cleaned.splitlines())


def single_pane_layout_json(session_id: str) -> str:
    """PersistedLayout JSON for a single visible pane (compatible with v0.13.3 and HEAD)."""
    return json.dumps(
        {
            "tree": {"kind": "leaf", "id": "p1", "session_id": session_id},
            "slots": [session_id],
        },
        separators=(",", ":"),
    )


def split_pane_layout_json(left_session_id: str, right_session_id: str) -> str:
    """PersistedLayout JSON for a 50/50 row split (compatible with v0.13.3 and HEAD)."""
    return json.dumps(
        {
            "tree": {
                "kind": "split",
                "id": "s1",
                "orientation": "row",
                "sizes": [50.0, 50.0],
                "a": {"kind": "leaf", "id": "p1", "session_id": left_session_id},
                "b": {"kind": "leaf", "id": "p2", "session_id": right_session_id},
            },
            "slots": [left_session_id, right_session_id],
        },
        separators=(",", ":"),
    )


def build_ui_settings() -> dict[str, Any]:
    """Fixed Runner settings shared cleanly across v0.13.3 and HEAD."""
    return {
        "appTheme": "dark",
        "darkAppTheme": "carbon",
        "darkTerminalTheme": "runner",
        "appZoom": 1.0,
        "terminalFontFamily": "JetBrains Mono",
        "terminalFontSize": 13,
        "terminalCursorStyle": "block",
        "terminalCursorBlink": False,
        "sidebarCollapsed": False,
        "sidebarWidth": 240.0,
        "chatPanelOpen": False,
        "showSidePanel": False,
        "resumeOnLaunch": False,
        "automaticallyCheckForUpdates": False,
        "usage": {
            "sidebar": False,
            "codex": False,
            "claudeCode": False,
            "antigravity": False,
            "fiveHour": False,
        },
    }


def build_window_state(
    width: int = DEFAULT_WINDOW_WIDTH, height: int = DEFAULT_WINDOW_HEIGHT
) -> dict[str, Any]:
    return {
        "x": 80.0,
        "y": 80.0,
        "width": float(width),
        "height": float(height),
        "maximized": False,
    }


def build_window_layout() -> dict[str, Any]:
    return {
        "main_open": True,
        "main_window": {"route": "chats", "focused_at": 1},
        "secondary_windows": [],
    }


def build_isolated_env(
    base_env: dict[str, str], private_home: pathlib.Path
) -> dict[str, str]:
    """Return a clean environment pointing HOME to the private temp directory."""
    env: dict[str, str] = {}
    for key, value in base_env.items():
        if key in STRIP_ENV_EXACT or key.startswith(STRIP_ENV_PREFIXES):
            continue
        env[key] = value
    env["HOME"] = str(private_home)
    env["USERPROFILE"] = str(private_home)
    env["XDG_CONFIG_HOME"] = str(private_home / ".config")
    env["XDG_DATA_HOME"] = str(private_home / ".local" / "share")
    env["XDG_CACHE_HOME"] = str(private_home / ".cache")
    env["ZDOTDIR"] = str(private_home)
    env["LC_CTYPE"] = "UTF-8"
    return env


def verify_owned_path(exe_path: str | None, tmp_root: pathlib.Path) -> bool:
    """Confirm a process executable path lives strictly under tmp_root."""
    if not exe_path:
        return False
    try:
        resolved_exe = pathlib.Path(exe_path).resolve(strict=False)
        resolved_root = tmp_root.resolve(strict=False)
        resolved_exe.relative_to(resolved_root)
        return True
    except ValueError:
        return False


DAEMON_KNOWN_FLAGS = (
    "--app-data-dir",
    "--log-dir",
    "--endpoint",
    "--mcp-endpoint",
    "--home-dir",
    "--isolated",
)


def extract_daemon_flag_value(cmdline: str, flag: str) -> str | None:
    """Extract the exact argument value following `flag` in a `ps` command line (preserving spaces in paths)."""
    alt_flags = "|".join(re.escape(f) for f in DAEMON_KNOWN_FLAGS)
    pattern = re.compile(
        rf"(?:^|\s){re.escape(flag)}\s+(.+?)(?=\s+(?:{alt_flags})(?:\s|$)|$)"
    )
    match = pattern.search(cmdline)
    if not match:
        return None
    val = match.group(1).strip()
    if len(val) >= 2 and val[0] == val[-1] and val[0] in ("'", '"'):
        val = val[1:-1]
    return val or None


def verify_owned_daemon(
    exe_path: str | None,
    cmdline: str | None,
    app_data_dir: pathlib.Path,
    tmp_root: pathlib.Path,
) -> bool:
    """Confirm runnerd is our exact private bin/runnerd with exact private --app-data-dir and --endpoint."""
    if not exe_path or not cmdline:
        return False
    expected_exe = (app_data_dir / "bin" / "runnerd").resolve(strict=False)
    actual_exe = pathlib.Path(exe_path).resolve(strict=False)
    if actual_exe != expected_exe or not verify_owned_path(str(actual_exe), tmp_root):
        return False
    arg_data_dir = extract_daemon_flag_value(cmdline, "--app-data-dir")
    arg_endpoint = extract_daemon_flag_value(cmdline, "--endpoint")
    if not arg_data_dir or not arg_endpoint:
        return False
    expected_data = app_data_dir.resolve(strict=False)
    expected_sock = (app_data_dir / "runnerd.sock").resolve(strict=False)
    actual_data = pathlib.Path(arg_data_dir).resolve(strict=False)
    actual_sock = pathlib.Path(arg_endpoint).resolve(strict=False)
    return (
        actual_data == expected_data
        and actual_sock == expected_sock
        and verify_owned_path(str(actual_data), tmp_root)
        and verify_owned_path(str(actual_sock), tmp_root)
    )


def find_owned_private_daemons(
    data_dirs: list[pathlib.Path],
    tmp_root: pathlib.Path,
    ps_rows: list[tuple[int, str]] | None = None,
    pidpath_fn: Callable[[int], str | None] | None = None,
) -> list[tuple[int, pathlib.Path]]:
    """Rediscover any setsid-detached private runnerd strictly owned by tmp_root."""
    if ps_rows is None:
        raw = _run_text(["ps", "-eo", "pid=,command="], timeout=5.0) or ""
        ps_rows = []
        for line in raw.splitlines():
            stripped = line.strip()
            if not stripped:
                continue
            parts = stripped.split(None, 1)
            if len(parts) == 2 and parts[0].isdigit():
                ps_rows.append((int(parts[0]), parts[1]))
    if pidpath_fn is None:
        pidpath_fn = darwin_proc_lib().pidpath

    found: list[tuple[int, pathlib.Path]] = []
    for pid, cmd in ps_rows:
        for data_dir in data_dirs:
            if str(data_dir) not in cmd and str(data_dir.resolve(strict=False)) not in cmd:
                continue
            if verify_owned_daemon(pidpath_fn(pid), cmd, data_dir, tmp_root):
                found.append((pid, data_dir))
                break
    return found


def terminate_verified_process(
    pid: int,
    verify_fn: Callable[[int], bool],
    kill_fn: Callable[[int, int], None] = os.kill,
    sleep_fn: Callable[[float], None] = time.sleep,
    grace_secs: float = 3.0,
) -> bool:
    """Send SIGTERM/SIGKILL only after revalidating ownership right before each signal."""
    if not verify_fn(pid):
        return False
    try:
        kill_fn(pid, signal.SIGTERM)
    except OSError:
        return True
    deadline = time.monotonic() + grace_secs
    while time.monotonic() < deadline:
        if not verify_fn(pid):
            return True
        sleep_fn(0.1)
    if not verify_fn(pid):
        return True
    try:
        kill_fn(pid, signal.SIGKILL)
    except OSError:
        pass
    return True


def verify_exact_staged_executable(
    exe_path: str | None, expected_exe: pathlib.Path | None, tmp_root: pathlib.Path
) -> bool:
    """Confirm a process executable resolves strictly equal to expected_exe inside tmp_root."""
    if not exe_path or expected_exe is None:
        return False
    actual = pathlib.Path(exe_path).resolve(strict=False)
    expected = expected_exe.resolve(strict=False)
    return actual == expected and verify_owned_path(str(actual), tmp_root)


def cleanup_owned_run(
    *,
    tmp_root: pathlib.Path,
    data_dirs: list[pathlib.Path],
    owned_helpers: set[subprocess.Popen[Any]],
    client: Any | None,
    owned_sessions: list[str],
    daemon_verified: bool,
    runner_pid: int | None,
    runner_proc: Any | None,
    expected_runner_exe: pathlib.Path | None = None,
    runnerd_pid: int | None = None,
    app_data_dir: pathlib.Path | None = None,
    dmg_mount_point: pathlib.Path | None = None,
    pidpath_fn: Callable[[int], str | None] | None = None,
    ps_cmd_fn: Callable[[int], str | None] | None = None,
    ps_rows_fn: Callable[[], list[tuple[int, str]]] | None = None,
    kill_fn: Callable[[int, int], None] = os.kill,
    sleep_fn: Callable[[float], None] = time.sleep,
    detach_fn: Callable[[pathlib.Path], Any] | None = None,
    ismount_fn: Callable[[pathlib.Path], bool] = os.path.ismount,
) -> pathlib.Path | None:
    """Stop ONLY positively verified owned helpers, sessions, Runner app, daemon, and DMG mount.

    Returns the DMG mount path if it remains mounted after a bounded detach retry, else None.
    """
    if pidpath_fn is None:
        pidpath_fn = darwin_proc_lib().pidpath
    if ps_cmd_fn is None:
        ps_cmd_fn = _ps_command

    for helper in list(owned_helpers):
        try:
            if helper.poll() is None:
                helper.terminate()
                try:
                    helper.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    helper.kill()
                    helper.wait(timeout=3)
        except Exception:
            try:
                helper.kill()
            except Exception:
                pass
        if helper.poll() is not None:
            owned_helpers.discard(helper)

    if client is not None:
        if daemon_verified:
            for sid in list(owned_sessions):
                try:
                    client.request("session_close", {"session_id": sid})
                except Exception:
                    pass
            try:
                client.shutdown(stop_sessions=True)
            except Exception:
                pass
        client.close()

    # Stop Runner BEFORE daemon rediscovery, even if interrupted right after Popen
    # before startup verification finished, by positively checking its exact staged executable.
    effective_runner_pid = runner_pid if runner_pid is not None else (
        getattr(runner_proc, "pid", None) if runner_proc is not None else None
    )
    if effective_runner_pid is not None and expected_runner_exe is not None:
        def _verify_runner(pid: int) -> bool:
            if runner_proc is not None and runner_proc.poll() is not None:
                return False
            return verify_exact_staged_executable(
                pidpath_fn(pid), expected_runner_exe, tmp_root
            )

        terminate_verified_process(
            effective_runner_pid,
            _verify_runner,
            kill_fn=kill_fn,
            sleep_fn=sleep_fn,
            grace_secs=3.0,
        )
        if runner_proc is not None and runner_proc.poll() is None:
            try:
                runner_proc.wait(timeout=2)
            except Exception:
                pass

    daemon_targets: list[tuple[int, pathlib.Path]] = []
    if daemon_verified and runnerd_pid is not None and app_data_dir is not None:
        daemon_targets.append((runnerd_pid, app_data_dir))
    elif not daemon_verified:
        rows = ps_rows_fn() if ps_rows_fn is not None else None
        daemon_targets.extend(
            find_owned_private_daemons(
                data_dirs, tmp_root, ps_rows=rows, pidpath_fn=pidpath_fn
            )
        )

    for dpid, ddir in daemon_targets:
        def _verify_daemon(pid: int, target_dir: pathlib.Path = ddir) -> bool:
            return verify_owned_daemon(
                pidpath_fn(pid), ps_cmd_fn(pid), target_dir, tmp_root
            )

        if daemon_verified:
            deadline = time.monotonic() + 3.0
            while time.monotonic() < deadline and _verify_daemon(dpid):
                sleep_fn(0.1)
        if _verify_daemon(dpid):
            terminate_verified_process(
                dpid,
                _verify_daemon,
                kill_fn=kill_fn,
                sleep_fn=sleep_fn,
                grace_secs=2.0,
            )

    remaining_mount: pathlib.Path | None = None
    if dmg_mount_point is not None and ismount_fn(dmg_mount_point):
        if detach_fn is not None:
            detach_fn(dmg_mount_point)
        else:
            _detach_dmg_mount(dmg_mount_point, ismount_fn=ismount_fn)
        if ismount_fn(dmg_mount_point):
            remaining_mount = dmg_mount_point
    return remaining_mount


def percentile(values: list[float], pct: float) -> float | None:
    """Nearest-rank linear-interpolated percentile; returns None when empty."""
    if not values:
        return None
    ordered = sorted(values)
    if len(ordered) == 1:
        return float(ordered[0])
    rank = (pct / 100.0) * (len(ordered) - 1)
    lo = int(math.floor(rank))
    hi = int(math.ceil(rank))
    if lo == hi:
        return float(ordered[lo])
    frac = rank - lo
    return float(ordered[lo] + (ordered[hi] - ordered[lo]) * frac)


def _resolve_xml_elem(
    elem: ET.Element, by_id: dict[str, ET.Element]
) -> ET.Element:
    ref = elem.attrib.get("ref")
    if ref is not None and ref in by_id:
        return by_id[ref]
    elem_id = elem.attrib.get("id")
    if elem_id is not None:
        by_id[elem_id] = elem
    return elem


def _index_xml_ids(root: ET.Element) -> dict[str, ET.Element]:
    by_id: dict[str, ET.Element] = {}
    for elem in root.iter():
        elem_id = elem.attrib.get("id")
        if elem_id is not None:
            by_id[elem_id] = elem
    return by_id


def _extract_pid(proc_elem: ET.Element, by_id: dict[str, ET.Element]) -> int | None:
    resolved = _resolve_xml_elem(proc_elem, by_id)
    for child in resolved:
        c = _resolve_xml_elem(child, by_id)
        if c.tag == "pid" and c.text:
            try:
                return int(c.text.strip())
            except ValueError:
                return None
    fmt = resolved.attrib.get("fmt", "")
    if "(" in fmt and fmt.endswith(")"):
        inside = fmt.rsplit("(", 1)[-1][:-1].strip()
        if inside.isdigit():
            return int(inside)
    return None


def _parse_iso_epoch(raw: str | None) -> float | None:
    if not raw or not raw.strip():
        return None
    try:
        parsed = dt.datetime.fromisoformat(raw.strip().replace("Z", "+00:00"))
        if parsed.tzinfo is None:
            parsed = parsed.replace(tzinfo=dt.timezone.utc)
        return parsed.timestamp()
    except ValueError:
        return None


def parse_xctrace_toc(toc_xml: str) -> dict[str, Any]:
    """Parse start/end epoch, duration, target PID, and table schemas from xctrace --toc."""
    info: dict[str, Any] = {
        "valid": False,
        "start_epoch": None,
        "end_epoch": None,
        "duration_s": None,
        "target_pid": None,
        "schemas": set(),
    }
    if not toc_xml.strip():
        return info
    try:
        root = ET.fromstring(toc_xml)
    except ET.ParseError:
        return info
    run = root.find(".//run[@number='1']")
    if run is None:
        run = root.find(".//run")
    if run is None:
        return info
    proc = run.find(".//info/target/process")
    if proc is not None:
        pid_attr = proc.attrib.get("pid", "").strip()
        if pid_attr.isdigit():
            info["target_pid"] = int(pid_attr)
    summary = run.find(".//info/summary")
    if summary is not None:
        info["start_epoch"] = _parse_iso_epoch(summary.findtext("start-date"))
        info["end_epoch"] = _parse_iso_epoch(summary.findtext("end-date"))
        dur_text = (summary.findtext("duration") or "").strip()
        try:
            info["duration_s"] = float(dur_text)
        except ValueError:
            pass
    schemas = set()
    for table in run.findall(".//data/table"):
        schema = table.attrib.get("schema")
        if schema:
            schemas.add(schema)
    info["schemas"] = schemas
    info["valid"] = info["start_epoch"] is not None
    return info


def parse_xctrace_toc_start_epoch(toc_xml: str) -> float | None:
    return parse_xctrace_toc(toc_xml)["start_epoch"]


def parse_xctrace_presented_frames(xml_text: str, target_pid: int) -> list[int]:
    """Parse nanosecond presented timestamps for target_pid from ca-client-presented-handler XML.

    Uses the schema's `timestamp` and `process` column positions when `<col>` definitions
    are present (avoiding confusion with the `at-time` Requested Time `<start-time>` column),
    falling back to the first `<start-time>` and `<process>` child for compact fixtures.
    Raises ValueError if the XML lacks a valid ca-client-presented-handler query node
    or contains malformed rows, distinguishing legitimate zero-frame captures from
    missing/corrupt exports.
    """
    if not xml_text.strip():
        raise ValueError("empty xctrace ca-client-presented-handler XML export")
    root = ET.fromstring(xml_text)
    schema_nodes = [
        node
        for node in root.findall(".//node")
        if node.find("./schema[@name='ca-client-presented-handler']") is not None
    ]
    if not schema_nodes:
        raise ValueError(
            "xctrace export missing <node><schema name=\"ca-client-presented-handler\">"
        )
    by_id = _index_xml_ids(root)
    timestamps: list[int] = []
    for node in schema_nodes:
        schema = node.find("./schema[@name='ca-client-presented-handler']")
        cols = schema.findall("./col") if schema is not None else []
        ts_idx: int | None = None
        proc_idx: int | None = None
        if cols:
            mnemonics = [(c.findtext("mnemonic") or "").strip() for c in cols]
            if "timestamp" not in mnemonics or "process" not in mnemonics:
                raise ValueError(
                    f"ca-client-presented-handler schema missing timestamp/process columns: {mnemonics}"
                )
            ts_idx = mnemonics.index("timestamp")
            proc_idx = mnemonics.index("process")

        for row in node.findall("./row"):
            row_pid: int | None = None
            start_ns: int | None = None
            if ts_idx is not None and proc_idx is not None:
                children = list(row)
                if len(children) <= max(ts_idx, proc_idx):
                    raise ValueError(
                        f"truncated ca-client-presented-handler row: {len(children)} columns"
                    )
                ts_elem = _resolve_xml_elem(children[ts_idx], by_id)
                proc_elem = _resolve_xml_elem(children[proc_idx], by_id)
                if ts_elem.tag != "start-time" or not (ts_elem.text and ts_elem.text.strip()):
                    raise ValueError(
                        f"malformed timestamp cell in ca-client-presented-handler row: {ts_elem.tag!r}"
                    )
                try:
                    start_ns = int(ts_elem.text.strip())
                except ValueError as exc:
                    raise ValueError(
                        f"malformed start-time in ca-client-presented-handler row: {ts_elem.text!r}"
                    ) from exc
                if proc_elem.tag == "sentinel":
                    continue
                if proc_elem.tag != "process":
                    raise ValueError(
                        f"malformed process cell in ca-client-presented-handler row: {proc_elem.tag!r}"
                    )
                row_pid = _extract_pid(proc_elem, by_id)
                if row_pid is None:
                    raise ValueError(
                        "malformed process cell in ca-client-presented-handler row (missing pid)"
                    )
            else:
                has_process = False
                has_start = False
                for child in row:
                    elem = _resolve_xml_elem(child, by_id)
                    if elem.tag == "process" and not has_process:
                        has_process = True
                        row_pid = _extract_pid(elem, by_id)
                    elif elem.tag == "start-time" and not has_start and elem.text:
                        has_start = True
                        try:
                            start_ns = int(elem.text.strip())
                        except ValueError as exc:
                            raise ValueError(
                                f"malformed start-time in ca-client-presented-handler row: {elem.text!r}"
                            ) from exc
                if not has_process or not has_start or row_pid is None or start_ns is None:
                    raise ValueError(
                        "malformed row in ca-client-presented-handler export (missing valid process/start-time)"
                    )
            if row_pid == target_pid:
                timestamps.append(start_ns)
    timestamps.sort()
    return timestamps


def parse_xctrace_render_intervals(
    xml_text: str, target_pid: int
) -> list[tuple[int, float]]:
    """Parse (start_ns, duration_ms) for CAMetalLayer ClientDrawable Begin->End pairs."""
    if not xml_text.strip():
        return []
    root = ET.fromstring(xml_text)
    by_id = _index_xml_ids(root)
    events: list[tuple[int, str, str]] = []
    for row in root.findall(".//row"):
        row_pid: int | None = None
        event_time_ns: int | None = None
        event_type = ""
        subsystem = ""
        category = ""
        name = ""
        signpost_id = ""
        for child in row:
            elem = _resolve_xml_elem(child, by_id)
            tag = elem.tag
            text = (elem.text or "").strip()
            fmt = elem.attrib.get("fmt", "").strip()
            if tag == "process":
                row_pid = _extract_pid(elem, by_id)
            elif tag == "event-time" and text:
                try:
                    event_time_ns = int(text)
                except ValueError:
                    event_time_ns = None
            elif tag == "event-type":
                event_type = text or fmt
            elif tag == "subsystem":
                subsystem = text or fmt
            elif tag == "category":
                category = text or fmt
            elif tag == "signpost-name":
                name = text or fmt
            elif tag == "os-signpost-identifier":
                signpost_id = text or fmt
        if (
            row_pid == target_pid
            and event_time_ns is not None
            and subsystem == "com.apple.coreanimation"
            and category == "CAMetalLayer"
            and name == "ClientDrawable"
            and event_type in ("Begin", "End")
        ):
            events.append((event_time_ns, event_type, signpost_id))

    events.sort(key=lambda item: item[0])
    pending: dict[str, list[int]] = {}
    intervals: list[tuple[int, float]] = []
    for ts_ns, ev_type, sp_id in events:
        if ev_type == "Begin":
            pending.setdefault(sp_id, []).append(ts_ns)
        elif ev_type == "End":
            starts = pending.get(sp_id)
            if starts:
                start_ns = starts.pop(0)
                if ts_ns >= start_ns:
                    intervals.append((start_ns, (ts_ns - start_ns) / 1_000_000.0))
    return intervals


def parse_xctrace_render_durations_ms(xml_text: str, target_pid: int) -> list[float]:
    return [dur for _, dur in parse_xctrace_render_intervals(xml_text, target_pid)]


def validate_xctrace_toc_for_pid(
    toc: dict[str, Any],
    target_pid: int,
    min_duration_s: float = 0.0,
    *,
    require_presented_schema: bool = True,
) -> str | None:
    """Return an error string if the xctrace TOC does not validly cover target_pid."""
    if not toc.get("valid"):
        return "xctrace TOC missing valid run summary/start-date"
    if toc.get("target_pid") != target_pid:
        return (
            f"xctrace TOC target PID mismatch: expected {target_pid}, "
            f"got {toc.get('target_pid')}"
        )
    schemas = toc.get("schemas") or set()
    if require_presented_schema and "ca-client-presented-handler" not in schemas:
        return "xctrace TOC missing required ca-client-presented-handler table"
    dur = toc.get("duration_s")
    if min_duration_s > 0.0 and (dur is None or dur < min_duration_s):
        return f"xctrace trace duration too short ({dur}s < {min_duration_s:.2f}s)"
    return None


def summarize_frame_metrics(
    presented_ns: list[int],
    render_durations_ms: list[float],
    capture_error: str | None = None,
    *,
    require_frames: bool = False,
) -> dict[str, Any]:
    """Build the spec-compliant frame metrics dictionary for one case."""
    base = {
        "source": XCTRACE_SOURCE,
        "present_event": XCTRACE_PRESENT_EVENT,
        "render_event": XCTRACE_RENDER_EVENT,
    }
    if capture_error is not None:
        return {
            **base,
            "status": "blocked",
            "reason": capture_error,
            "visible_frame_count": None,
            "present_to_present_ms": None,
            "render_duration_ms": None,
        }
    ordered = sorted(presented_ns)
    count = len(ordered)
    if count == 0:
        if require_frames:
            return {
                **base,
                "status": "blocked",
                "reason": "0 presented frames captured for active workload; capture/visibility unverified",
                "visible_frame_count": None,
                "present_to_present_ms": None,
                "render_duration_ms": None,
            }
        # Verified idle window: zero visible frames and explicitly no percentiles.
        return {
            **base,
            "status": "ok",
            "reason": None,
            "visible_frame_count": 0,
            "present_to_present_ms": None,
            "render_duration_ms": None,
        }
    intervals_ms = [
        (ordered[i] - ordered[i - 1]) / 1_000_000.0 for i in range(1, count)
    ]
    present_summary = (
        {
            "count": len(intervals_ms),
            "p50": round(percentile(intervals_ms, 50.0) or 0.0, 3),
            "p95": round(percentile(intervals_ms, 95.0) or 0.0, 3),
        }
        if intervals_ms
        else None
    )
    render_summary = (
        {
            "count": len(render_durations_ms),
            "p50": round(percentile(render_durations_ms, 50.0) or 0.0, 3),
            "p95": round(percentile(render_durations_ms, 95.0) or 0.0, 3),
        }
        if render_durations_ms
        else None
    )
    return {
        **base,
        "status": "ok",
        "reason": None,
        "visible_frame_count": count,
        "present_to_present_ms": present_summary,
        "render_duration_ms": render_summary,
    }


def evaluate_burst_visibility(
    presented_ns: list[int],
    render_intervals: list[tuple[int, float]],
    trace_start_epoch: float | None,
    trace_end_epoch: float | None,
    release_epoch: float,
    pty_done_epoch: float,
    capture_error: str | None = None,
    post_marker_window_secs: float = 2.0,
) -> dict[str, Any]:
    """Filter burst frames strictly to [release_epoch, final_visible_epoch] conservatively.

    Requires trace coverage over [release_epoch, pty_done_epoch] and selects strictly
    the first presented frame at or after `pty_done_epoch` (bounded by
    `post_marker_window_secs`). Never credits pre-marker frames; marks unverified
    visibility as blocked while preserving PTY-only evidence separately.
    """
    if capture_error is not None:
        return {
            "visible_ms": None,
            "final_epoch": None,
            "blocked_reason": capture_error,
            "window_presented_ns": [],
            "window_render_ms": [],
        }
    if trace_start_epoch is None or trace_end_epoch is None:
        return {
            "visible_ms": None,
            "final_epoch": None,
            "blocked_reason": "xctrace trace start/end timestamps unavailable",
            "window_presented_ns": [],
            "window_render_ms": [],
        }
    if trace_start_epoch > release_epoch + 0.05:
        return {
            "visible_ms": None,
            "final_epoch": None,
            "blocked_reason": "xctrace trace started after burst release",
            "window_presented_ns": [],
            "window_render_ms": [],
        }
    if trace_end_epoch < pty_done_epoch:
        return {
            "visible_ms": None,
            "final_epoch": None,
            "blocked_reason": "xctrace trace ended before burst PTY completion marker arrived",
            "window_presented_ns": [],
            "window_render_ms": [],
        }
    if not presented_ns:
        return {
            "visible_ms": None,
            "final_epoch": None,
            "blocked_reason": "0 presented frames captured during burst trace",
            "window_presented_ns": [],
            "window_render_ms": [],
        }

    ordered = sorted(presented_ns)
    upper_bound = pty_done_epoch + post_marker_window_secs
    final_epoch: float | None = None
    for ns in ordered:
        frame_epoch = trace_start_epoch + (ns / 1_000_000_000.0)
        if pty_done_epoch <= frame_epoch <= upper_bound:
            final_epoch = frame_epoch
            break

    if final_epoch is None:
        return {
            "visible_ms": None,
            "final_epoch": None,
            "blocked_reason": "no presented frame observed after PTY completion marker confirmation",
            "window_presented_ns": [],
            "window_render_ms": [],
        }

    window_presented = [
        ns
        for ns in ordered
        if release_epoch <= (trace_start_epoch + ns / 1_000_000_000.0) <= final_epoch
    ]
    window_render = [
        dur_ms
        for start_ns, dur_ms in render_intervals
        if release_epoch <= (trace_start_epoch + start_ns / 1_000_000_000.0) <= final_epoch
    ]
    return {
        "visible_ms": round((final_epoch - release_epoch) * 1000.0, 3),
        "final_epoch": final_epoch,
        "blocked_reason": None,
        "window_presented_ns": window_presented,
        "window_render_ms": window_render,
    }


def check_repeatability_metric(
    name: str,
    a: float | None,
    b: float | None,
    floor: float,
    rel_tol: float = REPEATABILITY_REL_TOL,
) -> dict[str, Any]:
    """Evaluate abs(a - b) <= max(rel_tol * mean(a, b), floor), excluding missing values."""
    if a is None or b is None:
        return {
            "metric": name,
            "a": a,
            "b": b,
            "diff": None,
            "limit": None,
            "floor": floor,
            "status": "excluded",
        }
    diff = abs(a - b)
    mean = (a + b) / 2.0
    limit = max(rel_tol * mean, floor)
    return {
        "metric": name,
        "a": round(a, 3),
        "b": round(b, 3),
        "diff": round(diff, 3),
        "limit": round(limit, 3),
        "floor": floor,
        "status": "pass" if diff <= limit else "fail",
    }


METRIC_FLOORS: dict[str, float] = {
    "runner_cpu_pct": REPEATABILITY_FLOOR_CPU_PP,
    "runner_peak_rss_mib": REPEATABILITY_FLOOR_RSS_MIB,
    "runnerd_cpu_pct": REPEATABILITY_FLOOR_CPU_PP,
    "runnerd_peak_rss_mib": REPEATABILITY_FLOOR_RSS_MIB,
    "present_p50_ms": REPEATABILITY_FLOOR_FRAME_MS,
    "present_p95_ms": REPEATABILITY_FLOOR_FRAME_MS,
    "render_p50_ms": REPEATABILITY_FLOOR_FRAME_MS,
    "render_p95_ms": REPEATABILITY_FLOOR_FRAME_MS,
}


def _extract_case_metrics(case_data: dict[str, Any]) -> dict[str, float | None]:
    # Failed or blocked cases (e.g. PTY-only burst when visibility is blocked)
    # must be excluded from comparisons while remaining in raw output.
    if case_data.get("status") in ("failed", "blocked"):
        return {k: None for k in METRIC_FLOORS}
    runner = case_data.get("runner") or {}
    daemon = case_data.get("runnerd") or {}
    frames = case_data.get("frames") or {}
    frames_ok = frames.get("status") == "ok"
    p2p = frames.get("present_to_present_ms") if frames_ok else None
    ren = frames.get("render_duration_ms") if frames_ok else None
    return {
        "runner_cpu_pct": runner.get("mean_cpu_pct"),
        "runner_peak_rss_mib": runner.get("peak_rss_mib"),
        "runnerd_cpu_pct": daemon.get("mean_cpu_pct"),
        "runnerd_peak_rss_mib": daemon.get("peak_rss_mib"),
        "present_p50_ms": p2p.get("p50") if isinstance(p2p, dict) else None,
        "present_p95_ms": p2p.get("p95") if isinstance(p2p, dict) else None,
        "render_p50_ms": ren.get("p50") if isinstance(ren, dict) else None,
        "render_p95_ms": ren.get("p95") if isinstance(ren, dict) else None,
    }


def compare_repeatability(
    run_a: dict[str, Any], run_b: dict[str, Any]
) -> dict[str, Any]:
    """Compare two runs of the same build against the spec repeatability rule."""
    cases_a = run_a.get("cases") or {}
    cases_b = run_b.get("cases") or {}
    shared = [c for c in ALL_CASES if c in cases_a and c in cases_b]
    for extra in sorted(set(cases_a) & set(cases_b)):
        if extra not in shared:
            shared.append(extra)
    results: dict[str, list[dict[str, Any]]] = {}
    passed = 0
    failed = 0
    excluded = 0
    for case_name in shared:
        ma = _extract_case_metrics(cases_a[case_name])
        mb = _extract_case_metrics(cases_b[case_name])
        rows = []
        for metric_name, floor in METRIC_FLOORS.items():
            row = check_repeatability_metric(
                metric_name, ma[metric_name], mb[metric_name], floor
            )
            rows.append(row)
            if row["status"] == "pass":
                passed += 1
            elif row["status"] == "fail":
                failed += 1
            else:
                excluded += 1
        results[case_name] = rows

    no_comparable = (passed + failed) == 0
    status = "fail" if (failed > 0 or no_comparable) else "pass"
    return {
        "kind": "repeatability",
        "rule": "abs(a - b) <= max(0.15 * mean(a, b), floor)",
        "floors": {
            "cpu_pp": REPEATABILITY_FLOOR_CPU_PP,
            "rss_mib": REPEATABILITY_FLOOR_RSS_MIB,
            "frame_ms": REPEATABILITY_FLOOR_FRAME_MS,
        },
        "run_a": run_a.get("metadata", {}),
        "run_b": run_b.get("metadata", {}),
        "status": status,
        "reason": "no comparable metrics between runs" if no_comparable else None,
        "counts": {"passed": passed, "failed": failed, "excluded": excluded},
        "cases": results,
    }


def compare_baseline(
    baseline: dict[str, Any], candidate: dict[str, Any]
) -> dict[str, Any]:
    """Compare a baseline run (e.g. v0.13.3) against a candidate run."""
    cases_base = baseline.get("cases") or {}
    cases_cand = candidate.get("cases") or {}
    shared = [c for c in ALL_CASES if c in cases_base and c in cases_cand]
    for extra in sorted(set(cases_base) & set(cases_cand)):
        if extra not in shared:
            shared.append(extra)
    results: dict[str, list[dict[str, Any]]] = {}
    compared = 0
    excluded = 0
    for case_name in shared:
        mb = _extract_case_metrics(cases_base[case_name])
        mc = _extract_case_metrics(cases_cand[case_name])
        rows = []
        for metric_name in METRIC_FLOORS:
            vb = mb[metric_name]
            vc = mc[metric_name]
            if vb is None or vc is None:
                excluded += 1
                rows.append(
                    {
                        "metric": metric_name,
                        "baseline": vb,
                        "candidate": vc,
                        "delta": None,
                        "pct_change": None,
                        "status": "excluded",
                    }
                )
            else:
                compared += 1
                delta = vc - vb
                pct = ((delta / vb) * 100.0) if vb != 0 else None
                rows.append(
                    {
                        "metric": metric_name,
                        "baseline": round(vb, 3),
                        "candidate": round(vc, 3),
                        "delta": round(delta, 3),
                        "pct_change": round(pct, 2) if pct is not None else None,
                        "status": "compared",
                    }
                )
        results[case_name] = rows
    return {
        "kind": "baseline_comparison",
        "status": "pass" if compared > 0 else "fail",
        "reason": "no comparable metrics between baseline and candidate" if compared == 0 else None,
        "counts": {"compared": compared, "excluded": excluded},
        "baseline": baseline.get("metadata", {}),
        "candidate": candidate.get("metadata", {}),
        "cases": results,
    }


# ---------------------------------------------------------------------------
# macOS native process sampling via libSystem proc_pidinfo (PROC_PIDTASKINFO)
# ---------------------------------------------------------------------------

PROC_PIDTASKINFO = 4
PROC_PIDPATHINFO_MAXSIZE = 4096


class _MachTimebaseInfo(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


class _ProcTaskInfo(ctypes.Structure):
    _fields_ = [
        ("pti_virtual_size", ctypes.c_uint64),
        ("pti_resident_size", ctypes.c_uint64),
        ("pti_total_user", ctypes.c_uint64),
        ("pti_total_system", ctypes.c_uint64),
        ("pti_threads_user", ctypes.c_uint64),
        ("pti_threads_system", ctypes.c_uint64),
        ("pti_policy", ctypes.c_int32),
        ("pti_faults", ctypes.c_int32),
        ("pti_pageins", ctypes.c_int32),
        ("pti_cow_faults", ctypes.c_int32),
        ("pti_messages_sent", ctypes.c_int32),
        ("pti_messages_received", ctypes.c_int32),
        ("pti_syscalls_mach", ctypes.c_int32),
        ("pti_syscalls_unix", ctypes.c_int32),
        ("pti_csw", ctypes.c_int32),
        ("pti_threadnum", ctypes.c_int32),
        ("pti_numrunning", ctypes.c_int32),
        ("pti_priority", ctypes.c_int32),
    ]


class _DarwinProcLib:
    def __init__(self) -> None:
        self._lib = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
        self._lib.mach_timebase_info.argtypes = [ctypes.POINTER(_MachTimebaseInfo)]
        self._lib.mach_timebase_info.restype = ctypes.c_int
        self._lib.proc_pidinfo.argtypes = [
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_uint64,
            ctypes.c_void_p,
            ctypes.c_int,
        ]
        self._lib.proc_pidinfo.restype = ctypes.c_int
        self._lib.proc_pidpath.argtypes = [
            ctypes.c_int,
            ctypes.c_void_p,
            ctypes.c_uint32,
        ]
        self._lib.proc_pidpath.restype = ctypes.c_int
        tb = _MachTimebaseInfo()
        if self._lib.mach_timebase_info(ctypes.byref(tb)) != 0 or tb.denom == 0:
            raise RuntimeError("mach_timebase_info failed")
        self._tick_to_sec = (tb.numer / tb.denom) / 1_000_000_000.0

    def pidpath(self, pid: int) -> str | None:
        buf = ctypes.create_string_buffer(PROC_PIDPATHINFO_MAXSIZE)
        n = self._lib.proc_pidpath(pid, buf, PROC_PIDPATHINFO_MAXSIZE)
        if n <= 0:
            return None
        return buf.value.decode("utf-8", errors="replace")

    def sample(self, pid: int) -> tuple[float, float] | None:
        """Return (total_cpu_seconds, rss_mib) or None if unavailable."""
        info = _ProcTaskInfo()
        size = ctypes.sizeof(info)
        res = self._lib.proc_pidinfo(
            pid, PROC_PIDTASKINFO, 0, ctypes.byref(info), size
        )
        if res != size:
            return None
        cpu_s = (info.pti_total_user + info.pti_total_system) * self._tick_to_sec
        rss_mib = info.pti_resident_size / (1024.0 * 1024.0)
        return cpu_s, rss_mib


_DARWIN_LIB: _DarwinProcLib | None = None


def darwin_proc_lib() -> _DarwinProcLib:
    global _DARWIN_LIB
    if _DARWIN_LIB is None:
        _DARWIN_LIB = _DarwinProcLib()
    return _DARWIN_LIB


def _query_main_display_mode() -> dict[str, Any] | None:
    """Query CoreGraphics main display logical/pixel size and refresh rate."""
    try:
        cg = ctypes.CDLL(
            "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics"
        )
        cg.CGMainDisplayID.restype = ctypes.c_uint32
        cg.CGDisplayCopyDisplayMode.argtypes = [ctypes.c_uint32]
        cg.CGDisplayCopyDisplayMode.restype = ctypes.c_void_p
        cg.CGDisplayModeGetRefreshRate.argtypes = [ctypes.c_void_p]
        cg.CGDisplayModeGetRefreshRate.restype = ctypes.c_double
        cg.CGDisplayModeGetWidth.argtypes = [ctypes.c_void_p]
        cg.CGDisplayModeGetWidth.restype = ctypes.c_size_t
        cg.CGDisplayModeGetHeight.argtypes = [ctypes.c_void_p]
        cg.CGDisplayModeGetHeight.restype = ctypes.c_size_t
        cg.CGDisplayModeGetPixelWidth.argtypes = [ctypes.c_void_p]
        cg.CGDisplayModeGetPixelWidth.restype = ctypes.c_size_t
        cg.CGDisplayModeGetPixelHeight.argtypes = [ctypes.c_void_p]
        cg.CGDisplayModeGetPixelHeight.restype = ctypes.c_size_t
        cg.CGDisplayModeRelease.argtypes = [ctypes.c_void_p]

        did = cg.CGMainDisplayID()
        mode = cg.CGDisplayCopyDisplayMode(did)
        if not mode:
            return None
        try:
            hz = float(cg.CGDisplayModeGetRefreshRate(mode))
            lw = int(cg.CGDisplayModeGetWidth(mode))
            lh = int(cg.CGDisplayModeGetHeight(mode))
            pw = int(cg.CGDisplayModeGetPixelWidth(mode))
            ph = int(cg.CGDisplayModeGetPixelHeight(mode))
            return {
                "display_id": int(did),
                "logical_width": lw,
                "logical_height": lh,
                "pixel_width": pw,
                "pixel_height": ph,
                "scale": round(pw / lw, 2) if lw > 0 else None,
                "refresh_hz": round(hz, 2) if hz > 0 else None,
            }
        finally:
            cg.CGDisplayModeRelease(mode)
    except Exception:
        return None


def summarize_timestamped_samples(
    samples: list[tuple[float, float, float]],
    pid: int,
    start_epoch: float,
    end_epoch: float,
) -> dict[str, Any]:
    """Summarize (epoch_s, cpu_s, rss_mib) samples strictly within [start_epoch, end_epoch]."""
    if not samples or end_epoch <= start_epoch:
        return {
            "pid": pid,
            "mean_cpu_pct": None,
            "peak_rss_mib": None,
            "samples": 0,
            "status": "unavailable",
        }
    in_window = sorted(
        (s for s in samples if start_epoch <= s[0] <= end_epoch),
        key=lambda s: s[0],
    )
    if len(in_window) >= 2 and in_window[-1][0] > in_window[0][0]:
        wall_s = in_window[-1][0] - in_window[0][0]
        cpu_pct: float | None = round(
            100.0 * max(in_window[-1][1] - in_window[0][1], 0.0) / wall_s, 2
        )
    else:
        cpu_pct = None
    peak_rss: float | None = (
        round(max(s[2] for s in in_window), 2) if in_window else None
    )
    return {
        "pid": pid,
        "mean_cpu_pct": cpu_pct,
        "peak_rss_mib": peak_rss,
        "samples": len(in_window),
        "status": "ok" if cpu_pct is not None and peak_rss is not None else "unavailable",
    }


class ProcessWindowSampler:
    """Sample Runner and runnerd CPU (% of 1 core) and peak RSS (MiB) over a window."""

    def __init__(
        self,
        runner_pid: int,
        runnerd_pid: int,
        interval_s: float = DEFAULT_SAMPLE_INTERVAL_SECS,
    ) -> None:
        self._runner_pid = runner_pid
        self._runnerd_pid = runnerd_pid
        self._interval_s = interval_s
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._start_wall = 0.0
        self._end_wall = 0.0
        self._start_samples: dict[str, tuple[float, float] | None] = {}
        self._end_samples: dict[str, tuple[float, float] | None] = {}
        self._rss_samples: dict[str, list[float]] = {"runner": [], "runnerd": []}
        self._timeline: dict[str, list[tuple[float, float, float]]] = {
            "runner": [],
            "runnerd": [],
        }

    def _record_now(self, lib: _DarwinProcLib) -> tuple[tuple[float, float] | None, tuple[float, float] | None]:
        now = time.time()
        r = lib.sample(self._runner_pid)
        d = lib.sample(self._runnerd_pid)
        if r is not None:
            self._rss_samples["runner"].append(r[1])
            self._timeline["runner"].append((now, r[0], r[1]))
        if d is not None:
            self._rss_samples["runnerd"].append(d[1])
            self._timeline["runnerd"].append((now, d[0], d[1]))
        return r, d

    def start(self) -> None:
        lib = darwin_proc_lib()
        self._start_wall = time.monotonic()
        r0, d0 = self._record_now(lib)
        self._start_samples = {"runner": r0, "runnerd": d0}
        self._thread = threading.Thread(target=self._loop, daemon=True)
        self._thread.start()

    def _loop(self) -> None:
        lib = darwin_proc_lib()
        while not self._stop.wait(self._interval_s):
            self._record_now(lib)

    def stop(self) -> dict[str, Any]:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=5.0)
        lib = darwin_proc_lib()
        self._end_wall = time.monotonic()
        r1, d1 = self._record_now(lib)
        self._end_samples = {"runner": r1, "runnerd": d1}
        wall_s = max(self._end_wall - self._start_wall, 0.0)
        return {
            "wall_secs": round(wall_s, 3),
            "runner": self._summarize("runner", self._runner_pid, wall_s),
            "runnerd": self._summarize("runnerd", self._runnerd_pid, wall_s),
        }

    def summarize_interval(self, start_epoch: float, end_epoch: float) -> dict[str, Any]:
        return {
            "wall_secs": round(max(end_epoch - start_epoch, 0.0), 3),
            "runner": summarize_timestamped_samples(
                self._timeline["runner"], self._runner_pid, start_epoch, end_epoch
            ),
            "runnerd": summarize_timestamped_samples(
                self._timeline["runnerd"], self._runnerd_pid, start_epoch, end_epoch
            ),
        }

    def _summarize(self, key: str, pid: int, wall_s: float) -> dict[str, Any]:
        s0 = self._start_samples.get(key)
        s1 = self._end_samples.get(key)
        rss_vals = self._rss_samples[key]
        if s0 is not None and s1 is not None and wall_s > 0.0:
            cpu_pct: float | None = round(100.0 * max(s1[0] - s0[0], 0.0) / wall_s, 2)
        else:
            cpu_pct = None
        peak_rss: float | None = round(max(rss_vals), 2) if rss_vals else None
        return {
            "pid": pid,
            "mean_cpu_pct": cpu_pct,
            "peak_rss_mib": peak_rss,
            "samples": len(rss_vals),
            "status": "ok" if cpu_pct is not None and peak_rss is not None else "unavailable",
        }


# ---------------------------------------------------------------------------
# Runner daemon Unix-socket client (shared wire framing across v0.13.3 & HEAD)
# ---------------------------------------------------------------------------


class DaemonRequestError(RuntimeError):
    pass


class UnsupportedRpcError(DaemonRequestError):
    """Raised when an older daemon (e.g. v0.13.3) does not implement a newer RPC variant."""


def decode_rpc_reply(msg: dict[str, Any], method_name: str) -> Any:
    """Unwrap a Runner wire::Reply JSON object (`{id, response: {method: {Ok|Err}}}`)."""
    response = msg.get("response")
    if not isinstance(response, dict):
        raise DaemonRequestError(
            f"malformed reply for {method_name}: missing response object in {msg}"
        )
    if method_name not in response:
        raise DaemonRequestError(
            f"unexpected response variant for {method_name}: got keys {sorted(response)}"
        )
    outcome = response[method_name]
    if isinstance(outcome, dict):
        if "Ok" in outcome:
            return outcome["Ok"]
        if "Err" in outcome:
            raise DaemonRequestError(
                f"daemon request {method_name} returned error: {outcome['Err']}"
            )
    return outcome


def unwrap_nested_session_op(value: Any, method_name: str) -> Any:
    """Unwrap inner Result<T, SessionOpError> returned by session_resolve_live/session_capture."""
    if isinstance(value, dict):
        if "Ok" in value:
            return value["Ok"]
        if "Err" in value:
            raise DaemonRequestError(
                f"{method_name} returned SessionOpError: {value['Err']}"
            )
    return value


def decode_snapshot_data_chunk(payload: bytes) -> tuple[int, bool, bytes]:
    """Decode SNAPSHOT_DATA payload: u64_le(attach_id) + u8(done) + chunk bytes."""
    if len(payload) < 9:
        raise ValueError(f"short SNAPSHOT_DATA payload: {len(payload)} bytes")
    attach_id, done_byte = struct.unpack_from("<QB", payload, 0)
    return attach_id, done_byte != 0, payload[9:]


class RunnerSocket:
    def __init__(
        self,
        sock_path: pathlib.Path,
        exe_sha256: str,
        timeout_s: float = 15.0,
    ) -> None:
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._timeout_s = timeout_s
        self._sock.settimeout(timeout_s)
        self._sock.connect(str(sock_path))
        self._next_id = 1
        self._resolved_started_at: dict[str, str] = {}
        self._legacy_capture_only = False
        self.welcome: dict[str, Any] = self._handshake(exe_sha256)

    def close(self) -> None:
        try:
            self._sock.close()
        except OSError:
            pass

    def _recv_exact(self, n: int, deadline: float) -> bytes:
        chunks = bytearray()
        while len(chunks) < n:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError("timed out waiting for daemon wire frame")
            self._sock.settimeout(rem)
            try:
                part = self._sock.recv(n - len(chunks))
            except socket.timeout as exc:
                raise TimeoutError("timed out waiting for daemon wire frame") from exc
            if not part:
                raise EOFError("daemon socket closed unexpectedly")
            chunks.extend(part)
        return bytes(chunks)

    def _recv_frame(self, deadline: float) -> tuple[int, bytes]:
        payload_len, kind = decode_frame_header(self._recv_exact(5, deadline))
        payload = self._recv_exact(payload_len, deadline) if payload_len else b""
        return kind, payload

    def _send_frame(self, kind: int, payload: bytes) -> None:
        self._sock.settimeout(self._timeout_s)
        self._sock.sendall(encode_frame(kind, payload))

    def _handshake(self, exe_sha256: str) -> dict[str, Any]:
        hello = json.dumps({"exe_sha256": exe_sha256, "client": "perf"}).encode("utf-8")
        self._send_frame(KIND_HELLO, hello)
        deadline = time.monotonic() + self._timeout_s
        while True:
            kind, payload = self._recv_frame(deadline)
            if kind == KIND_WELCOME:
                return json.loads(payload.decode("utf-8"))
            if kind == KIND_MISMATCH:
                info = json.loads(payload.decode("utf-8"))
                raise DaemonRequestError(
                    f"runnerd handshake MISMATCH (sent exe_sha256={exe_sha256}, daemon={info})"
                )

    def request(
        self,
        name: str,
        params: dict[str, Any] | None = None,
        timeout_s: float | None = None,
    ) -> Any:
        req_id = self._next_id
        self._next_id += 1
        body: dict[str, Any] = {"id": req_id, "request": {name: params or {}}}
        self._send_frame(KIND_REQUEST, json.dumps(body).encode("utf-8"))
        deadline = time.monotonic() + (timeout_s if timeout_s is not None else self._timeout_s)
        while True:
            kind, payload = self._recv_frame(deadline)
            if kind == KIND_RESPONSE:
                msg = json.loads(payload.decode("utf-8"))
                if msg.get("id") == req_id:
                    return decode_rpc_reply(msg, name)
            elif kind == KIND_REQUEST_ERROR:
                msg = json.loads(payload.decode("utf-8"))
                if msg.get("id") == req_id:
                    err_text = str(msg.get("message") or msg)
                    if "unknown variant" in err_text or "protocol" in err_text.lower():
                        raise UnsupportedRpcError(
                            f"daemon does not support request {name}: {err_text}"
                        )
                    raise DaemonRequestError(
                        f"daemon request {name} failed: {err_text}"
                    )

    def send_input(self, session_id: str, data: bytes) -> None:
        self._send_frame(KIND_INPUT, encode_input_payload(session_id, data))

    def shutdown(self, stop_sessions: bool = True) -> None:
        self._send_frame(
            KIND_SHUTDOWN,
            json.dumps({"stop_sessions": stop_sessions}).encode("utf-8"),
        )

    def forget_session(self, session_id: str) -> None:
        self._resolved_started_at.pop(session_id, None)

    def _resolve_live_started_at(self, session_id: str) -> str:
        cached = self._resolved_started_at.get(session_id)
        if cached is not None:
            return cached
        raw = self.request(
            "session_resolve_live",
            {"caller": {"kind": "operator"}, "reference": session_id},
        )
        target = unwrap_nested_session_op(raw, "session_resolve_live")
        if not isinstance(target, dict) or not isinstance(target.get("started_at"), str):
            raise DaemonRequestError(
                f"session_resolve_live returned unexpected target: {target}"
            )
        started_at = target["started_at"]
        self._resolved_started_at[session_id] = started_at
        return started_at

    def capture_text(self, session_id: str) -> str:
        """Read terminal text via session_resolve_live + session_capture, falling back ONLY for legacy VT daemons."""
        if not self._legacy_capture_only:
            try:
                started_at = self._resolve_live_started_at(session_id)
                raw = self.request(
                    "session_capture",
                    {
                        "args": {
                            "caller": {"kind": "operator"},
                            "session_id": session_id,
                            "started_at": started_at,
                            "lines": 200,
                        }
                    },
                )
                out = unwrap_nested_session_op(raw, "session_capture")
                if not isinstance(out, dict) or not isinstance(out.get("content"), str):
                    raise DaemonRequestError(
                        f"session_capture returned unexpected payload: {out}"
                    )
                return out["content"]
            except UnsupportedRpcError:
                self._legacy_capture_only = True

        # Legacy v0.13.3 fallback: ATTACH -> verify VT SNAPSHOT header -> SNAPSHOT_DATA -> DETACH.
        attach_id = self._next_id
        self._next_id += 1
        self._send_frame(KIND_ATTACH, encode_attach_payload(attach_id, session_id))
        chunks = bytearray()
        got_vt_header = False
        try:
            deadline = time.monotonic() + 5.0
            while True:
                kind, payload = self._recv_frame(deadline)
                if kind == KIND_SNAPSHOT:
                    if len(payload) >= 8 and struct.unpack_from("<Q", payload, 0)[0] == attach_id:
                        if not is_legacy_vt_snapshot_header(payload):
                            raise DaemonRequestError(
                                "refusing to decode non-VT (GhosttyBinary/unavailable) snapshot as UTF-8"
                            )
                        got_vt_header = True
                elif kind == KIND_SNAPSHOT_DATA:
                    chunk_id, done, data = decode_snapshot_data_chunk(payload)
                    if chunk_id == attach_id:
                        if not got_vt_header:
                            raise DaemonRequestError(
                                "received SNAPSHOT_DATA before verified VT SNAPSHOT header"
                            )
                        chunks.extend(data)
                        if done:
                            break
                elif kind in (KIND_ATTACH_ERROR, KIND_SNAPSHOT_ERROR):
                    if len(payload) >= 8 and struct.unpack_from("<Q", payload, 0)[0] == attach_id:
                        err_msg = payload[8:].decode("utf-8", errors="replace")
                        raise DaemonRequestError(f"attach/snapshot failed: {err_msg}")
        finally:
            try:
                self._send_frame(KIND_DETACH, struct.pack("<Q", attach_id))
            except OSError:
                pass
        return chunks.decode("utf-8", errors="replace")


# ---------------------------------------------------------------------------
# xcrun xctrace wrapper (Metal Application, zero GPU shader capture)
# ---------------------------------------------------------------------------


class XctraceRecorder:
    def __init__(
        self,
        target_pid: int,
        trace_path: pathlib.Path,
        time_limit_secs: int,
        owned_helpers: set[subprocess.Popen[Any]],
        min_expected_duration_s: float = 0.0,
    ) -> None:
        self._target_pid = target_pid
        self._trace_path = trace_path
        self._time_limit_secs = max(1, int(time_limit_secs))
        self._owned_helpers = owned_helpers
        self._min_expected_duration_s = min_expected_duration_s
        self._proc: subprocess.Popen[str] | None = None
        self._ready = threading.Event()
        self._output_lines: list[str] = []
        self._reader: threading.Thread | None = None
        self.error: str | None = None

    def _read_output(self, stream: Any) -> None:
        try:
            for line in stream:
                stripped = line.strip()
                if stripped:
                    self._output_lines.append(stripped)
                if "Ctrl-C" in line:
                    self._ready.set()
        except Exception:
            pass
        finally:
            self._ready.set()

    def start(self) -> None:
        if self._trace_path.exists():
            shutil.rmtree(self._trace_path, ignore_errors=True)
        cmd = [
            "xcrun",
            "xctrace",
            "record",
            "--instrument",
            "Metal Application",
            "--attach",
            str(self._target_pid),
            "--time-limit",
            f"{self._time_limit_secs}s",
            "--no-prompt",
            "--output",
            str(self._trace_path),
        ]
        try:
            self._proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                bufsize=1,
            )
            self._owned_helpers.add(self._proc)
            assert self._proc.stdout is not None
            self._reader = threading.Thread(
                target=self._read_output, args=(self._proc.stdout,), daemon=True
            )
            self._reader.start()
            if not self._ready.wait(timeout=XCTRACE_READY_TIMEOUT_SECS):
                self.error = (
                    f"xctrace did not signal recording start within "
                    f"{int(XCTRACE_READY_TIMEOUT_SECS)}s"
                )
                self._stop_proc()
                return
            if self._proc.poll() is not None:
                self._reader.join(timeout=2.0)
                self._owned_helpers.discard(self._proc)
                self.error = (
                    f"xctrace exited early ({self._proc.returncode}): "
                    f"{' | '.join(self._output_lines[-4:])}"
                )
        except Exception as exc:
            self.error = f"failed to launch xctrace: {exc}"
            self._stop_proc()

    def _stop_proc(self) -> None:
        if self._proc is None:
            return
        try:
            if self._proc.poll() is None:
                self._proc.terminate()
                try:
                    self._proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    self._proc.kill()
                    self._proc.wait(timeout=3)
        except Exception:
            try:
                self._proc.kill()
            except Exception:
                pass
        if self._proc.poll() is not None:
            self._owned_helpers.discard(self._proc)

    def wait_and_parse(
        self,
    ) -> tuple[list[int], list[tuple[int, float]], dict[str, Any], str | None]:
        empty_toc: dict[str, Any] = {"valid": False}
        if self.error is not None:
            self._stop_proc()
            return [], [], empty_toc, self.error
        if self._proc is None:
            return [], [], empty_toc, "xctrace was not started"

        try:
            self._proc.wait(timeout=self._time_limit_secs + 30)
            if self._reader is not None:
                self._reader.join(timeout=5.0)
            if self._proc.returncode != 0 or not self._trace_path.exists():
                msg = " | ".join(self._output_lines[-6:])
                return [], [], empty_toc, f"xctrace failed ({self._proc.returncode}): {msg}"
        except subprocess.TimeoutExpired:
            self._proc.kill()
            self._proc.wait(timeout=5)
            return [], [], empty_toc, "xctrace timed out waiting to finish recording"
        finally:
            # Keep helper registered if still alive (e.g., interrupted by KeyboardInterrupt).
            if self._proc.poll() is not None:
                self._owned_helpers.discard(self._proc)

        if not self._trace_path.exists():
            return [], [], empty_toc, "xctrace produced no .trace output"

        try:
            toc_xml = subprocess.check_output(
                ["xcrun", "xctrace", "export", "--input", str(self._trace_path), "--toc"],
                stderr=subprocess.PIPE,
                text=True,
                timeout=30,
            )
            toc = parse_xctrace_toc(toc_xml)
            toc_err = validate_xctrace_toc_for_pid(
                toc, self._target_pid, min_duration_s=self._min_expected_duration_s
            )
            if toc_err is not None:
                return [], [], toc, toc_err

            presented_xml = subprocess.check_output(
                [
                    "xcrun",
                    "xctrace",
                    "export",
                    "--input",
                    str(self._trace_path),
                    "--xpath",
                    '/trace-toc/run[@number="1"]/data/table[@schema="ca-client-presented-handler"]',
                ],
                stderr=subprocess.PIPE,
                text=True,
                timeout=30,
            )
            signpost_xml = subprocess.check_output(
                [
                    "xcrun",
                    "xctrace",
                    "export",
                    "--input",
                    str(self._trace_path),
                    "--xpath",
                    '/trace-toc/run[@number="1"]/data/table[@schema="os-signpost"]',
                ],
                stderr=subprocess.PIPE,
                text=True,
                timeout=30,
            )
            presented_ns = parse_xctrace_presented_frames(
                presented_xml, self._target_pid
            )
            render_intervals = parse_xctrace_render_intervals(
                signpost_xml, self._target_pid
            )
            return presented_ns, render_intervals, toc, None
        except Exception as exc:
            return [], [], empty_toc, f"xctrace export/parse failed: {exc}"


# ---------------------------------------------------------------------------
# Metadata & host environment helpers
# ---------------------------------------------------------------------------


def _run_text(cmd: list[str], timeout: float = 10.0) -> str | None:
    try:
        return subprocess.check_output(
            cmd, stderr=subprocess.DEVNULL, text=True, timeout=timeout
        ).strip()
    except Exception:
        return None


def _file_sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def build_artifact_identity(
    source_artifact: str,
    profile: str,
    app_bundle: pathlib.Path,
    harness_commit: str | None,
    explicit_artifact_commit: str | None = None,
) -> dict[str, Any]:
    """Identify the measured artifact independently of the harness checkout commit."""
    plist = app_bundle / "Contents" / "Info.plist"
    version = _run_text(["defaults", "read", str(plist), "CFBundleShortVersionString"])
    bundle_ver = _run_text(["defaults", "read", str(plist), "CFBundleVersion"])
    runner_exe = app_bundle / "Contents" / "MacOS" / "Runner"
    cli_exe = app_bundle / "Contents" / "MacOS" / "runner-agent-cli"
    is_local = source_artifact.startswith("local:")
    if explicit_artifact_commit:
        artifact_commit = explicit_artifact_commit
    elif is_local:
        artifact_commit = harness_commit or "unknown"
    else:
        artifact_commit = "external/unknown"
    return {
        "source": source_artifact,
        "build_profile": profile if is_local else "external-bundle",
        "version": version or "unknown",
        "bundle_version": bundle_ver,
        "commit": artifact_commit,
        "runner_sha256": _file_sha256(runner_exe) if runner_exe.is_file() else None,
        "cli_sha256": _file_sha256(cli_exe) if cli_exe.is_file() else None,
    }


def collect_host_metadata(
    profile: str,
    source_artifact: str,
    app_bundle: pathlib.Path,
    window_width: int,
    window_height: int,
    warmup_secs: float,
    sample_secs: float,
    explicit_artifact_commit: str | None = None,
) -> dict[str, Any]:
    harness_commit = _run_text(["git", "-C", str(ROOT_DIR), "rev-parse", "HEAD"])
    artifact = build_artifact_identity(
        source_artifact,
        profile,
        app_bundle,
        harness_commit,
        explicit_artifact_commit=explicit_artifact_commit,
    )
    mem_bytes = _run_text(["sysctl", "-n", "hw.memsize"])
    mem_gib = (
        round(int(mem_bytes) / (1024**3), 1)
        if mem_bytes and mem_bytes.isdigit()
        else None
    )
    displays_raw = _run_text(
        ["system_profiler", "SPDisplaysDataType", "-json"], timeout=15.0
    )
    displays: list[dict[str, Any]] = []
    if displays_raw:
        try:
            parsed = json.loads(displays_raw)
            for gpu in parsed.get("SPDisplaysDataType", []):
                for disp in gpu.get("spdisplays_ndrvs", []):
                    displays.append(
                        {
                            "name": disp.get("_name"),
                            "resolution": disp.get("_spdisplays_resolution"),
                            "pixels": disp.get("_spdisplays_pixels"),
                            "retina": disp.get("spdisplays_retina"),
                            "main": disp.get("spdisplays_main"),
                        }
                    )
        except Exception:
            pass
    main_mode = _query_main_display_mode()
    power_raw = _run_text(["pmset", "-g"])
    low_power = None
    if power_raw:
        for line in power_raw.splitlines():
            if "lowpowermode" in line:
                low_power = line.strip()
                break
    return {
        "timestamp_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
        "artifact": artifact,
        "version": artifact["version"],
        "harness_git_commit": harness_commit,
        "build_profile": artifact["build_profile"],
        "source_artifact": source_artifact,
        "rustc_version": _run_text(["rustc", "--version"]),
        "cargo_version": _run_text(["cargo", "--version"]),
        "hardware_model": _run_text(["sysctl", "-n", "hw.model"]),
        "cpu_brand": _run_text(["sysctl", "-n", "machdep.cpu.brand_string"]),
        "cpu_cores": os.cpu_count(),
        "memory_gib": mem_gib,
        "os_version": f"{_run_text(['sw_vers', '-productVersion'])} ({_run_text(['sw_vers', '-buildVersion'])})",
        "arch": platform.machine(),
        "power_mode": low_power or "ac/default",
        "uptime_before": _run_text(["uptime"]),
        "loadavg_before": list(os.getloadavg()),
        "main_display_mode": main_mode,
        "displays": displays,
        "window_geometry": {
            "target_width": window_width,
            "target_height": window_height,
            "observed_size": None,
            "foreground_verified": False,
            "geometry_verified": False,
            "verification_error": None,
        },
        "settings": build_ui_settings(),
        "workload_params": {
            "warmup_secs": warmup_secs,
            "sample_secs": sample_secs,
            "sample_interval_secs": DEFAULT_SAMPLE_INTERVAL_SECS,
            "burst_sample_interval_secs": BURST_SAMPLE_INTERVAL_SECS,
            "spinner_hz": 10,
            "burst_bytes": BURST_PAYLOAD_BYTES,
            "many_terminal_count": 25,
            "pty_cols": 120,
            "pty_rows": 36,
        },
        "producer_commands": {
            "spinner": "python3 <work>/spinner.py <stop_file> <max_secs> <ready_file> (10 Hz CR rewrite)",
            "split_idle_pane": "python3 <work>/emit_marker.py 1 <sentinel_file>",
            "burst": f"python3 <work>/burst.py <ready_file> <go_file> <50_MiB_file> <marker_file> {BURST_GATE_TIMEOUT_SECS}",
            "many": "25 local shells (1 active visible tab + 24 background tabs)",
        },
    }


def _ps_command(pid: int) -> str | None:
    return _run_text(["ps", "-o", "command=", "-p", str(pid)])


def _focus_and_verify_window(
    runner_pid: int, target_w: int, target_h: int
) -> dict[str, Any]:
    """Bring ONLY runner_pid to front and verify frontmost state and window size."""
    # Request direct AppKit activation strictly by PID (never by bundle ID or app name)
    # so isolated signed copies (e.g. v0.13.3) activate reliably alongside installed Runner.
    jxa = (
        'ObjC.import("AppKit");\n'
        f"const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier({runner_pid});\n"
        "if (app && !app.isNil()) { app.activateWithOptions(3); }\n"
    )
    try:
        subprocess.run(
            ["osascript", "-l", "JavaScript", "-e", jxa],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=5.0,
        )
    except Exception:
        pass

    script = (
        'tell application "System Events"\n'
        f"  set targetProcs to (every process whose unix id is {runner_pid})\n"
        '  if (count of targetProcs) is 0 then error "owned process not found"\n'
        "  set p to item 1 of targetProcs\n"
        "  repeat with attempt from 1 to 5\n"
        "    set frontmost of p to true\n"
        "    try\n"
        '      if (count of windows of p) > 0 then perform action "AXRaise" of window 1 of p\n'
        "    end try\n"
        "    delay 0.3\n"
        "    if frontmost of p is true then exit repeat\n"
        "  end repeat\n"
        "  set isFront to frontmost of p\n"
        "  set winCount to count of windows of p\n"
        "  if winCount is 0 then\n"
        '    return (isFront as text) & ",0,0,0"\n'
        "  end if\n"
        "  try\n"
        f"    set size of window 1 of p to {{{target_w}, {target_h}}}\n"
        "    delay 0.1\n"
        "  end try\n"
        "  set s to size of window 1 of p\n"
        '  return (isFront as text) & "," & (winCount as text) & "," & (item 1 of s as text) & "," & (item 2 of s as text)\n'
        "end tell\n"
    )
    try:
        proc = subprocess.run(
            ["osascript", "-e", script],
            capture_output=True,
            text=True,
            timeout=15.0,
        )
    except Exception as exc:
        return {
            "foreground_verified": False,
            "geometry_verified": False,
            "observed_size": None,
            "error": f"osascript failed: {exc}",
        }
    if proc.returncode != 0:
        return {
            "foreground_verified": False,
            "geometry_verified": False,
            "observed_size": None,
            "error": proc.stderr.strip() or f"osascript exited {proc.returncode}",
        }
    parts = [p.strip() for p in proc.stdout.strip().split(",")]
    if len(parts) != 4:
        return {
            "foreground_verified": False,
            "geometry_verified": False,
            "observed_size": None,
            "error": f"unexpected osascript output: {proc.stdout!r}",
        }
    is_front = parts[0].lower() == "true"
    win_count = int(parts[1]) if parts[1].isdigit() else 0
    w = int(parts[2]) if parts[2].isdigit() else 0
    h = int(parts[3]) if parts[3].isdigit() else 0
    observed = [w, h] if win_count > 0 else None
    geom_ok = (
        observed is not None
        and abs(w - target_w) <= 4
        and abs(h - target_h) <= 4
    )
    err = None
    if not is_front:
        err = "owned Runner window is not frontmost"
    elif win_count == 0:
        err = "owned Runner has 0 visible windows"
    elif not geom_ok:
        err = f"window size mismatch: expected {target_w}x{target_h}, got {w}x{h}"
    return {
        "foreground_verified": is_front and win_count > 0,
        "geometry_verified": geom_ok,
        "observed_size": observed,
        "error": err,
    }


# ---------------------------------------------------------------------------
# App preparation & isolated execution lifecycle
# ---------------------------------------------------------------------------


def _detach_dmg_mount(
    mnt: pathlib.Path,
    *,
    run_fn: Callable[..., Any] = subprocess.run,
    ismount_fn: Callable[[pathlib.Path], bool] = os.path.ismount,
) -> bool:
    """Attempt a bounded hdiutil detach and return True only if mnt is no longer mounted."""
    if not ismount_fn(mnt):
        return True
    try:
        res = run_fn(
            ["hdiutil", "detach", str(mnt), "-force"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=30,
        )
        return getattr(res, "returncode", 0) == 0 and not ismount_fn(mnt)
    except Exception:
        return False


def prepare_app_bundle(
    tmp_root: pathlib.Path,
    profile: str,
    skip_build: bool,
    app_arg: str | None,
    dmg_arg: str | None,
    *,
    run_fn: Callable[..., Any] = subprocess.run,
    detach_fn: Callable[[pathlib.Path], Any] | None = None,
) -> tuple[pathlib.Path, str]:
    """Build or stage an isolated `.app` bundle strictly under tmp_root."""
    staged_app = tmp_root / "a" / "Runner.app"
    staged_app.parent.mkdir(parents=True, exist_ok=True)

    if dmg_arg:
        dmg_path = pathlib.Path(dmg_arg).resolve()
        if not dmg_path.is_file():
            raise FileNotFoundError(f"DMG not found: {dmg_path}")
        mnt = tmp_root / "mnt"
        mnt.mkdir(parents=True, exist_ok=True)
        detach = detach_fn if detach_fn is not None else _detach_dmg_mount
        try:
            run_fn(
                [
                    "hdiutil",
                    "attach",
                    "-nobrowse",
                    "-readonly",
                    "-mountpoint",
                    str(mnt),
                    str(dmg_path),
                ],
                check=True,
                stdout=subprocess.DEVNULL,
                timeout=60,
            )
            src_app = mnt / "Runner.app"
            if not src_app.is_dir():
                apps = list(mnt.glob("*.app"))
                if not apps:
                    raise FileNotFoundError(f"no .app bundle inside {dmg_path}")
                src_app = apps[0]
            run_fn(["ditto", str(src_app), str(staged_app)], check=True, timeout=120)
        finally:
            detach(mnt)
        return staged_app, f"dmg:{dmg_path.name}"

    if app_arg:
        src_app = pathlib.Path(app_arg).resolve()
        if not src_app.is_dir():
            raise FileNotFoundError(f"app bundle not found: {src_app}")
        run_fn(["ditto", str(src_app), str(staged_app)], check=True, timeout=120)
        return staged_app, f"app:{src_app}"

    if not skip_build:
        cmd = ["cargo", "build", "--locked", "-p", "runner-cli", "-p", "runner-app"]
        if profile == "release":
            cmd.append("--release")
        subprocess.run(cmd, cwd=str(ROOT_DIR), check=True)

    target_dir = pathlib.Path(
        os.environ.get("CARGO_TARGET_DIR", str(ROOT_DIR / "target"))
    )
    bin_dir = target_dir / ("release" if profile == "release" else "debug")
    app_bin = bin_dir / "Runner"
    cli_bin = bin_dir / "runner-agent-cli"
    if not app_bin.is_file() or not cli_bin.is_file():
        raise FileNotFoundError(
            f"missing built binaries under {bin_dir}; build first or omit --skip-build"
        )
    macos_dir = staged_app / "Contents" / "MacOS"
    macos_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(app_bin, macos_dir / "Runner")
    shutil.copy2(cli_bin, macos_dir / "runner-agent-cli")
    version = _workspace_version()
    plist = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
        '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
        '<plist version="1.0"><dict>\n'
        "<key>CFBundleExecutable</key><string>Runner</string>\n"
        "<key>CFBundleIdentifier</key><string>com.wycstudios.runner.perf</string>\n"
        "<key>CFBundleName</key><string>Runner Perf</string>\n"
        f"<key>CFBundleShortVersionString</key><string>{version}</string>\n"
        "<key>CFBundlePackageType</key><string>APPL</string>\n"
        "<key>NSHighResolutionCapable</key><true/>\n"
        "</dict></plist>\n"
    )
    (staged_app / "Contents" / "Info.plist").write_text(plist, encoding="utf-8")
    return staged_app, f"local:{profile}"


def _workspace_version() -> str:
    cargo_toml = (ROOT_DIR / "Cargo.toml").read_text(encoding="utf-8")
    in_pkg = False
    for line in cargo_toml.splitlines():
        s = line.strip()
        if s == "[workspace.package]":
            in_pkg = True
            continue
        if s.startswith("["):
            in_pkg = False
        if in_pkg and s.startswith("version"):
            parts = s.split("=", 1)
            if len(parts) == 2:
                return parts[1].strip().strip('"')
    return "0.0.0"


def preseed_isolated_home(
    private_home: pathlib.Path, window_width: int, window_height: int
) -> list[pathlib.Path]:
    """Pre-seed fixed settings and minimal shell startup files inside private_home."""
    private_home.mkdir(parents=True, exist_ok=True)
    (private_home / ".zshrc").write_text(
        "PROMPT='$ '\nunsetopt BEEP\nsetopt NO_PROMPT_SP\n", encoding="utf-8"
    )
    (private_home / ".zprofile").write_text("", encoding="utf-8")
    (private_home / ".profile").write_text("PS1='$ '\n", encoding="utf-8")

    data_dirs = [
        private_home / "Library" / "Application Support" / "com.wycstudios.runner",
        private_home / "Library" / "Application Support" / "com.wycstudios.runner-dev",
    ]
    validate_unix_socket_paths(data_dirs)
    for data_dir in data_dirs:
        data_dir.mkdir(parents=True, exist_ok=True)
        (data_dir / "ui-settings.json").write_text(
            json.dumps(build_ui_settings(), indent=2), encoding="utf-8"
        )
        (data_dir / "window-state.json").write_text(
            json.dumps(build_window_state(window_width, window_height), indent=2),
            encoding="utf-8",
        )
        (data_dir / "window-layout.json").write_text(
            json.dumps(build_window_layout(), indent=2), encoding="utf-8"
        )
    return data_dirs


def _wait_for_socket(
    data_dirs: list[pathlib.Path],
    runner_proc: subprocess.Popen[Any],
    timeout_s: float = 30.0,
) -> tuple[pathlib.Path, pathlib.Path]:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if runner_proc.poll() is not None:
            raise RuntimeError(
                f"isolated Runner exited before daemon socket appeared (code {runner_proc.returncode})"
            )
        for data_dir in data_dirs:
            sock = data_dir / "runnerd.sock"
            if sock.exists():
                return data_dir, sock
        time.sleep(0.1)
    raise TimeoutError("timed out waiting for isolated runnerd.sock")


def _wait_for_window_subjects(
    client: RunnerSocket,
    expected_sessions: set[str],
    timeout_s: float = 15.0,
) -> list[dict[str, Any]]:
    deadline = time.monotonic() + timeout_s
    last: list[dict[str, Any]] = []
    while time.monotonic() < deadline:
        snap = client.request("window_snapshot")
        if isinstance(snap, list):
            last = snap
            if not expected_sessions and snap:
                return snap
            for win in snap:
                subjects = win.get("subjects") or []
                visible = {
                    s.get("value")
                    for s in subjects
                    if isinstance(s, dict) and s.get("type") == "DirectChat"
                }
                if expected_sessions.issubset(visible):
                    return snap
        time.sleep(0.15)
    raise TimeoutError(
        f"window_snapshot did not report expected sessions {sorted(expected_sessions)}; last={last}"
    )


def _start_shell(client: RunnerSocket, work_dir: pathlib.Path) -> str:
    res = client.request(
        "session_start_shell_in",
        {
            "scope": "Root",
            "cwd": str(work_dir),
            "cols": 120,
            "rows": 36,
            "worktree": None,
        },
    )
    sid = res.get("id") if isinstance(res, dict) else None
    if not sid:
        raise RuntimeError(f"session_start_shell_in returned no id: {res}")
    return str(sid)


def _upsert_tab(
    client: RunnerSocket, tab_id: str, name: str, layout_json: str
) -> None:
    client.request(
        "node_tab_upsert",
        {
            "input": {
                "id": tab_id,
                "parent_id": None,
                "name": name,
                "layout": layout_json,
            }
        },
    )


def setup_many_terminals(
    client: Any,
    work_dir: pathlib.Path,
    active_tab_id: str,
    owned_sessions: list[str],
    owned_tabs: list[str],
    *,
    sids: list[str] | None = None,
    extra_tabs: list[str] | None = None,
    count: int = 25,
    settle_secs: float = 0.3,
    sleep_fn: Callable[[float], None] = time.sleep,
) -> tuple[list[str], list[str]]:
    """Open `count` shells with the first locked as the active visible tab and the rest in background tabs.

    Locks `active_tab_id` onto `sids[0]` before creating background tabs because
    `TabSet::from_rows` activates the newest (first-ordered) tab when no tab is
    active, whereas `TabSet::replace_rows` preserves an already-active tab.
    """
    if sids is None:
        sids = []
    if extra_tabs is None:
        extra_tabs = []
    if count < 1:
        return sids, extra_tabs

    first_sid = _start_shell(client, work_dir)
    sids.append(first_sid)
    owned_sessions.append(first_sid)
    _upsert_tab(
        client,
        active_tab_id,
        "Perf Many 01",
        single_pane_layout_json(first_sid),
    )
    _wait_for_window_subjects(client, {first_sid})
    if settle_secs > 0:
        sleep_fn(settle_secs)

    for idx in range(2, count + 1):
        sid = _start_shell(client, work_dir)
        sids.append(sid)
        owned_sessions.append(sid)
        tid = make_ulid()
        extra_tabs.append(tid)
        owned_tabs.append(tid)
        _upsert_tab(
            client,
            tid,
            f"Perf Many {idx:02d}",
            single_pane_layout_json(sid),
        )

    _wait_for_window_subjects(client, {first_sid})
    return sids, extra_tabs


def _wait_for_marker_line(
    client: RunnerSocket,
    session_id: str,
    marker: str,
    timeout_s: float = 15.0,
    poll_interval_s: float = 0.05,
) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        text = client.capture_text(session_id)
        if contains_exact_line(text, marker):
            return
        time.sleep(poll_interval_s)
    raise TimeoutError(f"timed out waiting for marker line {marker!r} in session {session_id}")


def _wait_for_file(path: pathlib.Path, timeout_s: float = 15.0) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if path.exists():
            return
        time.sleep(0.05)
    raise TimeoutError(f"timed out waiting for file {path}")


def _build_burst_payload(path: pathlib.Path) -> None:
    line = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdef!\n"
    assert len(line) == 80
    chunk = line * 1024
    remaining = BURST_PAYLOAD_BYTES
    with path.open("wb") as fh:
        while remaining > 0:
            n = min(remaining, len(chunk))
            fh.write(chunk[:n])
            remaining -= n


def run_steady_case(
    case_name: str,
    runner_pid: int,
    runnerd_pid: int,
    warmup_secs: float,
    sample_secs: float,
    trace_dir: pathlib.Path,
    owned_helpers: set[subprocess.Popen[Any]],
) -> dict[str, Any]:
    if warmup_secs > 0:
        time.sleep(warmup_secs)
    trace_path = trace_dir / f"{case_name}.trace"
    min_cov = max(sample_secs - 1.5, 0.85 * sample_secs) if sample_secs > 0 else 0.0
    recorder = XctraceRecorder(
        runner_pid,
        trace_path,
        int(math.ceil(sample_secs)),
        owned_helpers,
        min_expected_duration_s=min_cov,
    )
    sampler = ProcessWindowSampler(runner_pid, runnerd_pid)
    recorder.start()
    sampler.start()
    time.sleep(sample_secs)
    proc_stats = sampler.stop()
    presented_ns, render_intervals, _, capture_err = recorder.wait_and_parse()
    render_ms = [dur for _, dur in render_intervals]
    frame_stats = summarize_frame_metrics(
        presented_ns,
        render_ms,
        capture_err,
        require_frames=(case_name in ACTIVE_FRAME_CASES),
    )
    return {
        "case": case_name,
        "status": "ok",
        "warmup_secs": warmup_secs,
        "sample_secs": proc_stats["wall_secs"],
        "runner": proc_stats["runner"],
        "runnerd": proc_stats["runnerd"],
        "frames": frame_stats,
    }


def run_perf(args: argparse.Namespace) -> int:
    if sys.platform != "darwin":
        print("error: script/perf-mac.py runs on macOS only", file=sys.stderr)
        return 2

    selected_cases = [c.strip() for c in args.cases.split(",") if c.strip()]
    if not selected_cases:
        print("error: --cases must name at least one case", file=sys.stderr)
        return 2
    for c in selected_cases:
        if c not in ALL_CASES:
            print(
                f"error: unknown case {c!r}; choose from {', '.join(ALL_CASES)}",
                file=sys.stderr,
            )
            return 2

    tmp_root = make_private_tmp_root()
    private_home = tmp_root / "h"
    work_dir = tmp_root / "w"
    trace_dir = tmp_root / "t"
    work_dir.mkdir(parents=True, exist_ok=True)
    trace_dir.mkdir(parents=True, exist_ok=True)

    data_dirs: list[pathlib.Path] = []
    owned_sessions: list[str] = []
    owned_tabs: list[str] = []
    owned_helpers: set[subprocess.Popen[Any]] = set()
    runner_proc: subprocess.Popen[Any] | None = None
    runner_pid: int | None = None
    expected_runner_exe: pathlib.Path | None = None
    runnerd_pid: int | None = None
    app_data_dir: pathlib.Path | None = None
    daemon_verified = False
    client: RunnerSocket | None = None
    interrupted = False
    dmg_mount_point: pathlib.Path | None = (tmp_root / "mnt") if args.dmg else None
    rc = 1

    def _handle_signal(signum: int, _frame: Any) -> None:
        nonlocal interrupted
        interrupted = True
        raise KeyboardInterrupt(f"received signal {signum}")

    prev_sigint = signal.signal(signal.SIGINT, _handle_signal)
    prev_sigterm = signal.signal(signal.SIGTERM, _handle_signal)

    try:
        staged_app, source_artifact = prepare_app_bundle(
            tmp_root,
            profile=args.profile,
            skip_build=args.skip_build,
            app_arg=args.app,
            dmg_arg=args.dmg,
        )
        # Keep fallback mount path active if hdiutil detach failed/timed out after copy.
        if dmg_mount_point is not None and not os.path.ismount(dmg_mount_point):
            dmg_mount_point = None
        data_dirs = preseed_isolated_home(private_home, args.width, args.height)
        metadata = collect_host_metadata(
            profile=args.profile,
            source_artifact=source_artifact,
            app_bundle=staged_app,
            window_width=args.width,
            window_height=args.height,
            warmup_secs=args.warmup_secs,
            sample_secs=args.sample_secs,
            explicit_artifact_commit=args.artifact_commit,
        )

        runner_exe = staged_app / "Contents" / "MacOS" / "Runner"
        cli_exe = staged_app / "Contents" / "MacOS" / "runner-agent-cli"
        if not runner_exe.is_file():
            raise FileNotFoundError(f"missing executable in staged bundle: {runner_exe}")
        if not cli_exe.is_file():
            raise FileNotFoundError(f"missing CLI sidecar in staged bundle: {cli_exe}")
        exe_sha256 = _file_sha256(cli_exe)

        spinner_py = work_dir / "spinner.py"
        spinner_py.write_text(SPINNER_SCRIPT_SOURCE, encoding="utf-8")
        emit_marker_py = work_dir / "emit_marker.py"
        emit_marker_py.write_text(EMIT_MARKER_SCRIPT_SOURCE, encoding="utf-8")
        burst_py = work_dir / "burst.py"
        burst_py.write_text(BURST_SCRIPT_SOURCE, encoding="utf-8")

        expected_runner_exe = runner_exe
        env = build_isolated_env(dict(os.environ), private_home)
        app_log = (tmp_root / "runner.log").open("wb")
        try:
            runner_proc = subprocess.Popen(
                [str(runner_exe)],
                env=env,
                stdout=app_log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            runner_pid = runner_proc.pid
        finally:
            app_log.close()

        # Verify positive ownership of Runner before driving or sampling.
        time.sleep(0.5)
        actual_exe = darwin_proc_lib().pidpath(runner_pid)
        if not verify_exact_staged_executable(actual_exe, expected_runner_exe, tmp_root):
            raise RuntimeError(
                f"refusing to drive unowned Runner pid={runner_pid} path={actual_exe!r} "
                f"expected={expected_runner_exe}"
            )

        app_data_dir, sock_path = _wait_for_socket(data_dirs, runner_proc, timeout_s=30.0)
        client = RunnerSocket(sock_path, exe_sha256=exe_sha256)
        welcome_pid = client.welcome.get("pid")
        if not isinstance(welcome_pid, int):
            raise RuntimeError(
                f"WELCOME did not include numeric runnerd pid: {client.welcome}"
            )
        daemon_exe = darwin_proc_lib().pidpath(welcome_pid)
        daemon_cmd = _ps_command(welcome_pid)
        if not verify_owned_daemon(daemon_exe, daemon_cmd, app_data_dir, tmp_root):
            raise RuntimeError(
                f"refusing to drive unowned runnerd pid={welcome_pid} exe={daemon_exe!r} "
                f"cmd={daemon_cmd!r} expected_dir={app_data_dir}"
            )
        runnerd_pid = welcome_pid
        daemon_verified = True

        _wait_for_window_subjects(client, set(), timeout_s=20.0)
        def require_window_ready(context: str) -> None:
            check = _focus_and_verify_window(runner_pid, args.width, args.height)
            metadata["window_geometry"].update(
                {
                    "observed_size": check["observed_size"],
                    "foreground_verified": check["foreground_verified"],
                    "geometry_verified": check["geometry_verified"],
                    "verification_error": check["error"],
                }
            )
            if not (check["foreground_verified"] and check["geometry_verified"]):
                if not args.allow_unverified_window:
                    raise RuntimeError(
                        f"window foreground/geometry verification failed during {context} "
                        f"({check['error']}); pass --allow-unverified-window only if verified externally by operator"
                    )
                print(
                    f"[perf] warning: unverified window state during {context} ({check['error']})",
                    file=sys.stderr,
                    flush=True,
                )

        require_window_ready("startup")

        active_tab_id = make_ulid()
        owned_tabs.append(active_tab_id)

        def close_sessions(sids: list[str]) -> None:
            for sid in list(sids):
                try:
                    if client is not None and daemon_verified:
                        client.request("session_close", {"session_id": sid})
                        client.forget_session(sid)
                except Exception:
                    pass
                if sid in owned_sessions:
                    owned_sessions.remove(sid)

        def emit_marker(sid: str, marker: str, clear_screen: bool = True) -> None:
            mfile = work_dir / f"m-{secrets.token_hex(4)}.txt"
            mfile.write_text(marker + "\n", encoding="utf-8")
            flag = "1" if clear_screen else "0"
            cmd = f"python3 {json.dumps(str(emit_marker_py))} {flag} {json.dumps(str(mfile))}\n"
            client.send_input(sid, cmd.encode("utf-8"))
            _wait_for_marker_line(client, sid, marker)

        case_results: dict[str, Any] = {}

        for case_name in selected_cases:
            print(f"[perf] running case: {case_name}", file=sys.stderr, flush=True)
            if case_name == "idle":
                sid = _start_shell(client, work_dir)
                owned_sessions.append(sid)
                _upsert_tab(client, active_tab_id, "Perf Idle", single_pane_layout_json(sid))
                _wait_for_window_subjects(client, {sid})
                require_window_ready("idle")
                emit_marker(sid, f"PERF_IDLE_READY_{secrets.token_hex(4)}", clear_screen=True)
                case_results[case_name] = run_steady_case(
                    case_name,
                    runner_pid,
                    runnerd_pid,
                    args.warmup_secs,
                    args.sample_secs,
                    trace_dir,
                    owned_helpers,
                )
                close_sessions([sid])

            elif case_name == "spinner":
                sid = _start_shell(client, work_dir)
                owned_sessions.append(sid)
                _upsert_tab(client, active_tab_id, "Perf Spinner", single_pane_layout_json(sid))
                _wait_for_window_subjects(client, {sid})
                require_window_ready("spinner")
                stop_file = work_dir / f"spinner-stop-{secrets.token_hex(4)}"
                ready_file = work_dir / f"spinner-ready-{secrets.token_hex(4)}"
                max_s = int(args.warmup_secs + args.sample_secs + SPINNER_EXTRA_SECS)
                cmd = (
                    f"python3 {json.dumps(str(spinner_py))} "
                    f"{json.dumps(str(stop_file))} {max_s} {json.dumps(str(ready_file))}\n"
                )
                client.send_input(sid, cmd.encode("utf-8"))
                _wait_for_file(ready_file)
                try:
                    case_results[case_name] = run_steady_case(
                        case_name,
                        runner_pid,
                        runnerd_pid,
                        args.warmup_secs,
                        args.sample_secs,
                        trace_dir,
                        owned_helpers,
                    )
                finally:
                    stop_file.write_text("stop\n", encoding="utf-8")
                    close_sessions([sid])

            elif case_name == "split":
                sid_spin = _start_shell(client, work_dir)
                sid_idle = _start_shell(client, work_dir)
                owned_sessions.extend([sid_spin, sid_idle])
                _upsert_tab(
                    client,
                    active_tab_id,
                    "Perf Split",
                    split_pane_layout_json(sid_spin, sid_idle),
                )
                _wait_for_window_subjects(client, {sid_spin, sid_idle})
                require_window_ready("split")
                sentinel = f"PERF_IDLE_SENTINEL={secrets.token_hex(6)}"
                emit_marker(sid_idle, sentinel, clear_screen=True)
                stop_file = work_dir / f"split-stop-{secrets.token_hex(4)}"
                ready_file = work_dir / f"split-ready-{secrets.token_hex(4)}"
                max_s = int(args.warmup_secs + args.sample_secs + SPINNER_EXTRA_SECS)
                cmd = (
                    f"python3 {json.dumps(str(spinner_py))} "
                    f"{json.dumps(str(stop_file))} {max_s} {json.dumps(str(ready_file))}\n"
                )
                client.send_input(sid_spin, cmd.encode("utf-8"))
                _wait_for_file(ready_file)
                try:
                    res = run_steady_case(
                        case_name,
                        runner_pid,
                        runnerd_pid,
                        args.warmup_secs,
                        args.sample_secs,
                        trace_dir,
                        owned_helpers,
                    )
                    idle_text = client.capture_text(sid_idle)
                    res["idle_pane_sentinel"] = sentinel
                    res["idle_pane_verified"] = contains_exact_line(idle_text, sentinel)
                    if not res["idle_pane_verified"]:
                        res["status"] = "failed"
                        res["failure_reason"] = (
                            "idle pane sentinel line missing after split spinner"
                        )
                    case_results[case_name] = res
                finally:
                    stop_file.write_text("stop\n", encoding="utf-8")
                    close_sessions([sid_spin, sid_idle])

            elif case_name == "burst":
                payload_file = work_dir / "burst-50mib.txt"
                if not payload_file.exists():
                    _build_burst_payload(payload_file)
                sid = _start_shell(client, work_dir)
                owned_sessions.append(sid)
                _upsert_tab(client, active_tab_id, "Perf Burst", single_pane_layout_json(sid))
                _wait_for_window_subjects(client, {sid})
                require_window_ready("burst")

                ready_file = work_dir / f"burst-ready-{secrets.token_hex(4)}"
                go_file = work_dir / f"burst-go-{secrets.token_hex(4)}"
                marker_file = work_dir / f"burst-marker-{secrets.token_hex(4)}.txt"
                marker = f"PERF_BURST_DONE_{secrets.token_hex(6)}"
                marker_file.write_text(marker + "\n", encoding="utf-8")

                # Shell command never contains the completion marker string.
                burst_cmd = (
                    f"python3 {json.dumps(str(burst_py))} "
                    f"{json.dumps(str(ready_file))} {json.dumps(str(go_file))} "
                    f"{json.dumps(str(payload_file))} {json.dumps(str(marker_file))} "
                    f"{BURST_GATE_TIMEOUT_SECS}\n"
                )
                client.send_input(sid, burst_cmd.encode("utf-8"))
                _wait_for_file(ready_file)
                time.sleep(0.3)

                trace_path = trace_dir / "burst.trace"
                burst_trace_secs = max(15, int(math.ceil(args.sample_secs)) + 5)
                recorder = XctraceRecorder(
                    runner_pid, trace_path, burst_trace_secs, owned_helpers
                )
                # Fine-grained 50 ms timestamped sampling so CPU/RSS can be trimmed
                # strictly to in-window samples within [release_epoch, final_visible_epoch].
                sampler = ProcessWindowSampler(
                    runner_pid, runnerd_pid, interval_s=BURST_SAMPLE_INTERVAL_SECS
                )
                recorder.start()
                sampler.start()
                release_epoch = time.time()
                release_mono = time.monotonic()
                go_file.write_text("go\n", encoding="utf-8")
                _wait_for_marker_line(
                    client, sid, marker, timeout_s=30.0, poll_interval_s=0.02
                )
                pty_done_epoch = time.time()
                pty_done_ms = round((time.monotonic() - release_mono) * 1000.0, 3)
                # Keep sampling briefly past the conservative post-marker presentation
                # window (2.0 s), then trim strictly to the exact burst interval.
                time.sleep(2.1)
                sampler.stop()
                presented_ns, render_intervals, toc, capture_err = (
                    recorder.wait_and_parse()
                )
                vis = evaluate_burst_visibility(
                    presented_ns,
                    render_intervals,
                    toc.get("start_epoch"),
                    toc.get("end_epoch"),
                    release_epoch,
                    pty_done_epoch,
                    capture_err,
                )
                frame_stats = summarize_frame_metrics(
                    vis["window_presented_ns"],
                    vis["window_render_ms"],
                    vis["blocked_reason"],
                    require_frames=True,
                )
                visible_ms = vis["visible_ms"]
                final_epoch = vis["final_epoch"]
                if visible_ms is not None and final_epoch is not None:
                    proc_stats = sampler.summarize_interval(release_epoch, final_epoch)
                    metrics_interval = "release_to_visible_frame"
                else:
                    proc_stats = sampler.summarize_interval(release_epoch, pty_done_epoch)
                    metrics_interval = "release_to_pty_marker (visibility blocked)"
                burst_mib = BURST_PAYLOAD_BYTES / (1024.0 * 1024.0)
                case_results[case_name] = {
                    "case": case_name,
                    "status": "ok" if visible_ms is not None else "blocked",
                    "visibility_status": "ok" if visible_ms is not None else "blocked",
                    "visibility_blocked_reason": vis["blocked_reason"],
                    "metrics_interval": metrics_interval,
                    "payload_bytes": BURST_PAYLOAD_BYTES,
                    "completion_marker": marker,
                    "release_to_pty_marker_ms": pty_done_ms,
                    "release_to_visible_frame_ms": visible_ms,
                    "visible_mib_per_second": (
                        round(burst_mib / (visible_ms / 1000.0), 2)
                        if visible_ms and visible_ms > 0
                        else None
                    ),
                    "pty_mib_per_second": (
                        round(burst_mib / (pty_done_ms / 1000.0), 2)
                        if pty_done_ms > 0
                        else None
                    ),
                    "runner": proc_stats["runner"],
                    "runnerd": proc_stats["runnerd"],
                    "frames": frame_stats,
                }
                close_sessions([sid])

            elif case_name == "many":
                sids: list[str] = []
                extra_tabs: list[str] = []
                try:
                    setup_many_terminals(
                        client,
                        work_dir,
                        active_tab_id,
                        owned_sessions,
                        owned_tabs,
                        sids=sids,
                        extra_tabs=extra_tabs,
                        count=25,
                    )
                    require_window_ready("many")
                    emit_marker(
                        sids[0], f"PERF_MANY_READY_{secrets.token_hex(4)}", clear_screen=True
                    )
                    res = run_steady_case(
                        case_name,
                        runner_pid,
                        runnerd_pid,
                        args.warmup_secs,
                        args.sample_secs,
                        trace_dir,
                        owned_helpers,
                    )
                    res["open_terminals"] = len(sids)
                    case_results[case_name] = res
                finally:
                    for tid in extra_tabs:
                        try:
                            client.request("node_tab_delete", {"node_id": tid})
                        except Exception:
                            pass
                        if tid in owned_tabs:
                            owned_tabs.remove(tid)
                    close_sessions(sids)

            if case_name in case_results:
                res_done = case_results[case_name]
                f_info = res_done.get("frames") or {}
                f_reason = f" ({f_info.get('reason')})" if f_info.get("reason") else ""
                print(
                    f"[perf] finished case: {case_name} status={res_done.get('status')} "
                    f"frames={f_info.get('status')}:{f_info.get('visible_frame_count')}{f_reason}",
                    file=sys.stderr,
                    flush=True,
                )

        metadata["uptime_after"] = _run_text(["uptime"])
        metadata["loadavg_after"] = list(os.getloadavg())

        any_failed = any(
            data.get("status") == "failed" for data in case_results.values()
        )
        report = {
            "schema_version": 2,
            "status": "failed" if any_failed else "ok",
            "metadata": metadata,
            "cases": case_results,
        }
        if args.output:
            out_path = pathlib.Path(args.output)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(format_markdown_summary(report))
        if args.json:
            print(json.dumps(report, indent=2))
        rc = 1 if any_failed else 0

    except KeyboardInterrupt as exc:
        print(f"[perf] interrupted ({exc}); cleaning up owned processes", file=sys.stderr)
        rc = 130
    finally:
        signal.signal(signal.SIGINT, prev_sigint)
        signal.signal(signal.SIGTERM, prev_sigterm)

        remaining_mount = cleanup_owned_run(
            tmp_root=tmp_root,
            data_dirs=data_dirs,
            owned_helpers=owned_helpers,
            client=client,
            owned_sessions=owned_sessions,
            daemon_verified=daemon_verified,
            runner_pid=runner_pid,
            runner_proc=runner_proc,
            expected_runner_exe=expected_runner_exe,
            runnerd_pid=runnerd_pid,
            app_data_dir=app_data_dir,
            dmg_mount_point=dmg_mount_point,
        )

        if remaining_mount is not None:
            print(
                f"[perf] error: owned DMG mount remained attached after detach retry: "
                f"{remaining_mount}; preserving {tmp_root} (skipping rmtree)",
                file=sys.stderr,
            )
            if rc == 0:
                rc = 1
        elif not args.keep_temp:
            shutil.rmtree(tmp_root, ignore_errors=True)
        elif interrupted:
            print(f"[perf] temp preserved at {tmp_root}", file=sys.stderr)

    return rc


# ---------------------------------------------------------------------------
# Markdown formatting
# ---------------------------------------------------------------------------


def _fmt_num(val: float | int | None, suffix: str = "") -> str:
    if val is None:
        return "n/a"
    return f"{val}{suffix}"


def format_markdown_summary(report: dict[str, Any]) -> str:
    meta = report.get("metadata") or {}
    art = meta.get("artifact") or {}
    lines = [
        f"### Perf run ({meta.get('source_artifact', 'unknown')} / v{meta.get('version', 'unknown')} / commit {art.get('commit', 'unknown')})",
        "",
        "| Case | Status | Runner CPU % | Runner RSS (MiB) | runnerd CPU % | runnerd RSS (MiB) | Frames | Present p50/p95 (ms) | Render p50/p95 (ms) | Extra |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | --- | --- | --- |",
    ]
    for case_name, data in (report.get("cases") or {}).items():
        r = data.get("runner") or {}
        d = data.get("runnerd") or {}
        f = data.get("frames") or {}
        if f.get("status") != "ok":
            frames_s = f"blocked ({f.get('reason') or 'capture failed'})"
            p2p_s = "blocked"
            ren_s = "blocked"
        else:
            frames_s = _fmt_num(f.get("visible_frame_count"))
            p2p = f.get("present_to_present_ms")
            ren = f.get("render_duration_ms")
            p2p_s = f"{p2p['p50']} / {p2p['p95']}" if isinstance(p2p, dict) else "none (0 frames)"
            ren_s = f"{ren['p50']} / {ren['p95']}" if isinstance(ren, dict) else "none"
        extra_parts = []
        if "idle_pane_verified" in data:
            extra_parts.append(f"idle_pane={data['idle_pane_verified']}")
        if "release_to_pty_marker_ms" in data:
            vis_s = (
                f"{data['release_to_visible_frame_ms']} ms"
                if data.get("release_to_visible_frame_ms") is not None
                else f"blocked ({data.get('visibility_blocked_reason')})"
            )
            extra_parts.append(
                f"visible={vis_s}, pty={_fmt_num(data.get('release_to_pty_marker_ms'), ' ms')}"
            )
        if "open_terminals" in data:
            extra_parts.append(f"terms={data['open_terminals']}")
        lines.append(
            f"| {case_name} | {data.get('status', 'ok')} | {_fmt_num(r.get('mean_cpu_pct'))} | {_fmt_num(r.get('peak_rss_mib'))} | "
            f"{_fmt_num(d.get('mean_cpu_pct'))} | {_fmt_num(d.get('peak_rss_mib'))} | "
            f"{frames_s} | {p2p_s} | {ren_s} | {'; '.join(extra_parts) or '-'} |"
        )
    return "\n".join(lines)


def format_comparison_markdown(comp: dict[str, Any]) -> str:
    kind = comp.get("kind")
    if kind == "repeatability":
        reason = f" ({comp['reason']})" if comp.get("reason") else ""
        lines = [
            f"### Repeatability check ({comp['status'].upper()}: {comp['counts']}{reason})",
            "",
            "| Case | Metric | Run A | Run B | Diff | Limit | Status |",
            "| --- | --- | ---: | ---: | ---: | ---: | --- |",
        ]
        for case_name, rows in (comp.get("cases") or {}).items():
            for row in rows:
                lines.append(
                    f"| {case_name} | {row['metric']} | {_fmt_num(row['a'])} | {_fmt_num(row['b'])} | "
                    f"{_fmt_num(row['diff'])} | {_fmt_num(row['limit'])} | {row['status']} |"
                )
        return "\n".join(lines)

    reason = f" ({comp['reason']})" if comp.get("reason") else ""
    lines = [
        f"### Baseline comparison ({comp.get('status', 'pass').upper()}{reason})",
        "",
        "| Case | Metric | Baseline | Candidate | Delta | % Change | Status |",
        "| --- | --- | ---: | ---: | ---: | ---: | --- |",
    ]
    for case_name, rows in (comp.get("cases") or {}).items():
        for row in rows:
            pct = f"{row['pct_change']:+.2f}%" if row["pct_change"] is not None else "n/a"
            lines.append(
                f"| {case_name} | {row['metric']} | {_fmt_num(row['baseline'])} | {_fmt_num(row['candidate'])} | "
                f"{_fmt_num(row['delta'])} | {pct} | {row['status']} |"
            )
    return "\n".join(lines)


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Isolated macOS Runner performance harness (make perf)."
    )
    parser.add_argument(
        "--profile",
        choices=("release", "debug"),
        default="release",
        help="Cargo build profile when building from the current checkout (default: release).",
    )
    parser.add_argument(
        "--skip-build",
        action="store_true",
        help="Reuse already-built binaries in target/<profile>/ instead of invoking cargo build.",
    )
    parser.add_argument(
        "--app",
        help="Path to an existing Runner.app bundle to copy into an isolated temp dir.",
    )
    parser.add_argument(
        "--dmg",
        help="Path to a Runner macOS .dmg release image (e.g. Runner-0.13.3-arm64.dmg).",
    )
    parser.add_argument(
        "--artifact-commit",
        help="Optional explicit git commit SHA for an external --app or --dmg artifact.",
    )
    parser.add_argument(
        "--cases",
        default=",".join(ALL_CASES),
        help=f"Comma-separated cases to run (default: {','.join(ALL_CASES)}).",
    )
    parser.add_argument(
        "--warmup-secs",
        type=float,
        default=DEFAULT_WARMUP_SECS,
        help=f"Warm-up duration for steady cases in seconds (default: {DEFAULT_WARMUP_SECS}).",
    )
    parser.add_argument(
        "--sample-secs",
        type=float,
        default=DEFAULT_SAMPLE_SECS,
        help=f"Sampling duration for steady cases in seconds (default: {DEFAULT_SAMPLE_SECS}).",
    )
    parser.add_argument("--width", type=int, default=DEFAULT_WINDOW_WIDTH)
    parser.add_argument("--height", type=int, default=DEFAULT_WINDOW_HEIGHT)
    parser.add_argument(
        "--allow-unverified-window",
        action="store_true",
        help="Proceed if System Events cannot verify foreground/geometry (operator must verify).",
    )
    parser.add_argument("--output", help="Write full JSON report to this path.")
    parser.add_argument("--json", action="store_true", help="Also print JSON report to stdout.")
    parser.add_argument(
        "--keep-temp",
        action="store_true",
        help="Preserve the private temporary directory after exit for inspection.",
    )
    parser.add_argument(
        "--compare",
        nargs=2,
        metavar=("RUN_A_JSON", "RUN_B_JSON"),
        help="Compare two JSON runs against the spec repeatability rule without launching the app.",
    )
    parser.add_argument(
        "--compare-baseline",
        nargs=2,
        metavar=("BASELINE_JSON", "CANDIDATE_JSON"),
        help="Compare a baseline JSON run (e.g. v0.13.3) against a candidate JSON run.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if args.compare:
        run_a = json.loads(pathlib.Path(args.compare[0]).read_text(encoding="utf-8"))
        run_b = json.loads(pathlib.Path(args.compare[1]).read_text(encoding="utf-8"))
        comp = compare_repeatability(run_a, run_b)
        print(format_comparison_markdown(comp))
        if args.output:
            pathlib.Path(args.output).write_text(
                json.dumps(comp, indent=2) + "\n", encoding="utf-8"
            )
        return 0 if comp["status"] == "pass" else 1

    if args.compare_baseline:
        base = json.loads(
            pathlib.Path(args.compare_baseline[0]).read_text(encoding="utf-8")
        )
        cand = json.loads(
            pathlib.Path(args.compare_baseline[1]).read_text(encoding="utf-8")
        )
        comp = compare_baseline(base, cand)
        print(format_comparison_markdown(comp))
        if args.output:
            pathlib.Path(args.output).write_text(
                json.dumps(comp, indent=2) + "\n", encoding="utf-8"
            )
        return 0 if comp["status"] == "pass" else 1

    return run_perf(args)


if __name__ == "__main__":
    raise SystemExit(main())

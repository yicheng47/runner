#!/usr/bin/env python3
"""Compute and verify the exact cache key for the compiled libghostty-vt static archive."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys

SCHEMA_VERSION = "v1"
PREBUILT_METADATA_SCHEMA = "1"
SKIP_VENDOR_DIRS = frozenset({".git", ".zig-cache", "zig-cache", "zig-out"})


def repo_root() -> Path:
    return Path(__file__).resolve().parents[1]


def normalize_macos_deployment_target(raw: str | None, default: str) -> str:
    value = (raw or "").strip()
    if not value:
        value = default
    return value if "." in value else f"{value}.0"


def read_build_rs_deployment_target(root: Path) -> str:
    build_rs = (root / "crates/ghostty-vt-sys/build.rs").read_text(encoding="utf-8")
    match = re.search(r'const DEFAULT_MACOS_DEPLOYMENT_TARGET:\s*&str\s*=\s*"([^"]+)"', build_rs)
    if not match:
        raise ValueError("Could not locate DEFAULT_MACOS_DEPLOYMENT_TARGET in crates/ghostty-vt-sys/build.rs")
    return normalize_macos_deployment_target(match.group(1), match.group(1))


def read_bundle_mac_deployment_target(root: Path) -> str:
    bundle_mac = (root / "script/bundle-mac").read_text(encoding="utf-8")
    match = re.search(r'^MINIMUM_SYSTEM_VERSION="([^"]+)"', bundle_mac, re.MULTILINE)
    if not match:
        raise ValueError("Could not locate MINIMUM_SYSTEM_VERSION in script/bundle-mac")
    return normalize_macos_deployment_target(match.group(1), match.group(1))


def resolve_macos_deployment_target(
    root: Path,
    *,
    deployment_target: str | None = None,
    from_bundle_mac: bool = False,
    env: dict[str, str] | None = None,
) -> str:
    if from_bundle_mac:
        return read_bundle_mac_deployment_target(root)
    default = read_build_rs_deployment_target(root)
    env_map = os.environ if env is None else env
    raw = deployment_target if deployment_target is not None else env_map.get("MACOSX_DEPLOYMENT_TARGET")
    return normalize_macos_deployment_target(raw, default)


def zig_target_for(rust_target: str, deployment_target: str | None = None) -> str:
    if rust_target == "aarch64-apple-darwin":
        if not deployment_target:
            raise ValueError("macOS deployment target is required for aarch64-apple-darwin")
        return f"aarch64-macos.{deployment_target}"
    if rust_target == "x86_64-apple-darwin":
        if not deployment_target:
            raise ValueError("macOS deployment target is required for x86_64-apple-darwin")
        return f"x86_64-macos.{deployment_target}"
    mapping = {
        "x86_64-pc-windows-msvc": "x86_64-windows-msvc",
        "aarch64-pc-windows-msvc": "aarch64-windows-msvc",
        "x86_64-unknown-linux-gnu": "x86_64-linux-gnu",
        "aarch64-unknown-linux-gnu": "aarch64-linux-gnu",
    }
    if rust_target in mapping:
        return mapping[rust_target]
    raise ValueError(f"Unsupported Rust target for libghostty-vt: {rust_target}")


def archive_name_for(rust_target: str) -> str:
    return "ghostty-vt.lib" if rust_target.endswith("-msvc") else "libghostty-vt.a"


def _run_stdout(args: list[str], env: dict[str, str] | None = None) -> str:
    try:
        res = subprocess.run(args, capture_output=True, text=True, check=False, env=env)
    except OSError:
        return ""
    if res.returncode != 0:
        return ""
    return res.stdout.strip()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def probe_toolchain_metadata(
    rust_target: str,
    *,
    zig_version: str,
    deployment_target: str | None = None,
    env: dict[str, str] | None = None,
) -> dict[str, str]:
    """Collect deterministic toolchain and host SDK inputs affecting the static archive."""
    env_map = os.environ if env is None else env
    meta: dict[str, str] = {
        "schema": SCHEMA_VERSION,
        "rust_target": rust_target,
        "zig_target": zig_target_for(rust_target, deployment_target),
        "zig_version": zig_version,
        "host_os": platform.system(),
        "host_arch": platform.machine(),
    }

    if rust_target.endswith("-apple-darwin"):
        assert deployment_target is not None
        meta["macos_deployment_target"] = deployment_target
        meta["developer_dir"] = env_map.get("DEVELOPER_DIR", "").strip()
        meta["macos_sdk_version"] = (
            _run_stdout(["xcrun", "--show-sdk-version"], env=dict(env_map)) or "unknown"
        )
        meta["macos_sdk_build"] = (
            _run_stdout(["xcrun", "--show-sdk-build-version"], env=dict(env_map))
            or "unknown"
        )
    elif rust_target.endswith("-windows-msvc"):
        libc_env = env_map.get("LIBGHOSTTY_VT_WINDOWS_LIBC", "").strip()
        if libc_env:
            libc_path = Path(libc_env)
            if not libc_path.is_file():
                raise FileNotFoundError(
                    f"LIBGHOSTTY_VT_WINDOWS_LIBC does not point to a file: {libc_path}"
                )
            meta["windows_libc_sha256"] = sha256_file(libc_path)
        else:
            meta["windows_libc_sha256"] = "default"

        meta["image_os"] = (
            env_map.get("ImageOS") or env_map.get("IMAGEOS") or ""
        ).strip()
        pf86 = (
            env_map.get("ProgramFiles(x86)")
            or env_map.get("PROGRAMFILES(X86)")
            or r"C:\Program Files (x86)"
        )
        vswhere = Path(pf86) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
        if vswhere.is_file():
            install_path = _run_stdout(
                [
                    str(vswhere),
                    "-latest",
                    "-products",
                    "*",
                    "-requires",
                    "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                    "-property",
                    "installationPath",
                ]
            )
            msvc_dir = Path(install_path) / "VC" / "Tools" / "MSVC" if install_path else None
            if msvc_dir and msvc_dir.is_dir():
                versions = sorted(p.name for p in msvc_dir.iterdir() if p.is_dir())
                meta["msvc_versions"] = ",".join(versions) or "unknown"
            else:
                meta["msvc_versions"] = "unknown"
        else:
            meta["msvc_versions"] = "unknown"

        kits_lib = Path(pf86) / "Windows Kits" / "10" / "Lib"
        if kits_lib.is_dir():
            sdks = sorted(p.name for p in kits_lib.iterdir() if p.is_dir())
            meta["windows_sdks"] = ",".join(sdks) or "unknown"
        else:
            meta["windows_sdks"] = "unknown"
    elif rust_target.endswith("-linux-gnu"):
        os_release = Path("/etc/os-release")
        distro_id = "unknown"
        distro_version = "unknown"
        if os_release.is_file():
            for line in os_release.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.startswith("ID="):
                    distro_id = line.split("=", 1)[1].strip().strip('"')
                elif line.startswith("VERSION_ID="):
                    distro_version = line.split("=", 1)[1].strip().strip('"')
        meta["linux_distro"] = f"{distro_id}-{distro_version}"
        ldd_out = _run_stdout(["ldd", "--version"])
        meta["glibc_banner"] = ldd_out.splitlines()[0].strip() if ldd_out else "unknown"

    return meta


def hash_sources(root: Path) -> str:
    """Hash all vendored Ghostty sources, vendor metadata, and ghostty-vt-sys build inputs."""
    digest = hashlib.sha256()

    single_files = [
        "vendor/libghostty-vt.vendor.json",
        "crates/ghostty-vt-sys/build.rs",
        "crates/ghostty-vt-sys/Cargo.toml",
    ]
    for rel in single_files:
        path = root / rel
        if not path.is_file():
            raise FileNotFoundError(f"Required libghostty-vt build input missing: {path}")
        digest.update(rel.encode("utf-8"))
        digest.update(b"\0")
        digest.update(path.read_bytes())
        digest.update(b"\0")

    vendor_src = root / "vendor" / "libghostty-vt"
    if not vendor_src.is_dir():
        raise FileNotFoundError(f"Vendored source directory missing: {vendor_src}")

    vendor_files: list[tuple[str, Path]] = []
    for dirpath, dirnames, filenames in os.walk(vendor_src):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_VENDOR_DIRS)
        base = Path(dirpath)
        for filename in sorted(filenames):
            full = base / filename
            if full.is_symlink() or not full.is_file():
                continue
            rel = full.relative_to(root).as_posix()
            vendor_files.append((rel, full))

    vendor_files.sort(key=lambda item: item[0])
    for rel, full in vendor_files:
        digest.update(rel.encode("utf-8"))
        digest.update(b"\0")
        with full.open("rb") as fh:
            for chunk in iter(lambda: fh.read(1 << 20), b""):
                digest.update(chunk)
        digest.update(b"\0")

    return digest.hexdigest()


def compute_cache_identity(
    root: Path,
    *,
    rust_target: str,
    zig_version: str | None = None,
    deployment_target: str | None = None,
    from_bundle_mac: bool = False,
    toolchain_metadata: dict[str, str] | None = None,
) -> dict[str, object]:
    vendor_meta_path = root / "vendor" / "libghostty-vt.vendor.json"
    vendor_meta = json.loads(vendor_meta_path.read_text(encoding="utf-8"))
    pinned_zig = str(vendor_meta["zig_version"]).strip()
    effective_zig = (zig_version or pinned_zig).strip()
    if effective_zig != pinned_zig:
        raise ValueError(
            f"Requested Zig version {effective_zig!r} does not match vendor/libghostty-vt.vendor.json ({pinned_zig!r})"
        )

    effective_deployment = (
        resolve_macos_deployment_target(
            root,
            deployment_target=deployment_target,
            from_bundle_mac=from_bundle_mac,
        )
        if rust_target.endswith("-apple-darwin")
        else None
    )

    tc_meta = (
        dict(toolchain_metadata)
        if toolchain_metadata is not None
        else probe_toolchain_metadata(
            rust_target,
            zig_version=effective_zig,
            deployment_target=effective_deployment,
        )
    )

    tc_digest = hashlib.sha256()
    for k in sorted(tc_meta):
        tc_digest.update(f"{k}={tc_meta[k]}\n".encode("utf-8"))
    toolchain_hash = tc_digest.hexdigest()

    sources_hash = hash_sources(root)

    full_digest = hashlib.sha256()
    full_digest.update(f"schema={SCHEMA_VERSION}\n".encode("utf-8"))
    full_digest.update(f"sources={sources_hash}\n".encode("utf-8"))
    full_digest.update(f"toolchain={toolchain_hash}\n".encode("utf-8"))
    combined_hash = full_digest.hexdigest()

    key = f"libghostty-vt-static-{SCHEMA_VERSION}-{rust_target}-{combined_hash[:32]}"
    return {
        "key": key,
        "sources_hash": sources_hash,
        "toolchain_hash": toolchain_hash,
        "zig_target": zig_target_for(rust_target, effective_deployment),
        "toolchain": tc_meta,
    }


def format_prebuilt_metadata(
    *,
    key: str,
    rust_target: str,
    zig_target: str,
    archive_name: str,
    archive_sha256: str,
) -> str:
    return (
        f"schema={PREBUILT_METADATA_SCHEMA}\n"
        f"key={key}\n"
        f"target={rust_target}\n"
        f"zig_target={zig_target}\n"
        f"archive={archive_name}\n"
        f"archive_sha256={archive_sha256}\n"
    )


def verify_prebuilt_dir(
    prebuilt_dir: Path,
    *,
    rust_target: str,
    zig_target: str,
    expected_key: str,
) -> tuple[bool, str]:
    """Verify a restored prebuilt directory matches the exact metadata and archive SHA-256 contract."""
    archive_name = archive_name_for(rust_target)
    slot_dir = prebuilt_dir / zig_target
    archive_path = slot_dir / archive_name
    meta_path = slot_dir / "metadata.txt"

    if not meta_path.is_file():
        return False, f"missing-metadata:{meta_path}"
    if not archive_path.is_file():
        return False, f"missing-archive:{archive_path}"
    if archive_path.stat().st_size == 0:
        return False, f"empty-archive:{archive_path}"

    actual_meta = meta_path.read_bytes()
    actual_sha = sha256_file(archive_path)
    expected_meta = format_prebuilt_metadata(
        key=expected_key,
        rust_target=rust_target,
        zig_target=zig_target,
        archive_name=archive_name,
        archive_sha256=actual_sha,
    ).encode("utf-8")
    if actual_meta != expected_meta:
        return False, "metadata-or-digest-mismatch"
    return True, "ok"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=repo_root())
    parser.add_argument("--target", required=True, help="Effective Rust target triple.")
    parser.add_argument(
        "--zig-version",
        default=None,
        help="Expected Zig version (verified against vendor/libghostty-vt.vendor.json).",
    )
    parser.add_argument(
        "--deployment-target",
        default=None,
        help="Explicit macOS deployment target override.",
    )
    parser.add_argument(
        "--from-bundle-mac",
        action="store_true",
        help="Read the macOS deployment target directly from script/bundle-mac.",
    )
    parser.add_argument(
        "--prebuilt-dir",
        default=None,
        help="Directory path to expose as LIBGHOSTTY_VT_PREBUILT_DIR and prebuilt_dir output.",
    )
    parser.add_argument(
        "--verify-prebuilt",
        type=Path,
        default=None,
        help="Verify a restored prebuilt directory instead of computing a new key.",
    )
    parser.add_argument(
        "--expected-key",
        default=None,
        help="Expected cache key for --verify-prebuilt.",
    )
    parser.add_argument(
        "--github-output",
        action="store_true",
        help="Write outputs to $GITHUB_OUTPUT when set.",
    )
    parser.add_argument(
        "--github-env",
        action="store_true",
        help="Write LIBGHOSTTY_VT_PREBUILT_DIR and LIBGHOSTTY_VT_PREBUILT_KEY to $GITHUB_ENV.",
    )
    args = parser.parse_args(argv)

    if args.verify_prebuilt is not None:
        if not args.expected_key:
            parser.error("--expected-key is required with --verify-prebuilt")
        effective_deployment = (
            resolve_macos_deployment_target(
                args.repo,
                deployment_target=args.deployment_target,
                from_bundle_mac=args.from_bundle_mac,
            )
            if args.target.endswith("-apple-darwin")
            else None
        )
        zig_target = zig_target_for(args.target, effective_deployment)
        usable, reason = verify_prebuilt_dir(
            args.verify_prebuilt,
            rust_target=args.target,
            zig_target=zig_target,
            expected_key=args.expected_key,
        )
        usable_str = "true" if usable else "false"
        print(f"usable={usable_str} reason={reason} zig_target={zig_target}")
        if args.github_output:
            output_path = os.environ.get("GITHUB_OUTPUT")
            if output_path:
                with Path(output_path).open("a", encoding="utf-8", newline="\n") as fh:
                    fh.write(f"usable={usable_str}\n")
                    fh.write(f"reason={reason}\n")
        return 0

    identity = compute_cache_identity(
        args.repo,
        rust_target=args.target,
        zig_version=args.zig_version,
        deployment_target=args.deployment_target,
        from_bundle_mac=args.from_bundle_mac,
    )

    key = str(identity["key"])
    zig_target = str(identity["zig_target"])

    print(f"key={key}")
    print(f"zig_target={zig_target}")
    print(f"sources_hash={identity['sources_hash']}")
    print(f"toolchain_hash={identity['toolchain_hash']}")
    for k, v in sorted(identity["toolchain"].items()):  # type: ignore[union-attr]
        print(f"  toolchain.{k}={v}")

    if args.github_output:
        output_path = os.environ.get("GITHUB_OUTPUT")
        if output_path:
            with Path(output_path).open("a", encoding="utf-8", newline="\n") as fh:
                fh.write(f"key={key}\n")
                fh.write(f"zig_target={zig_target}\n")
                if args.prebuilt_dir:
                    fh.write(f"prebuilt_dir={args.prebuilt_dir}\n")

    if args.github_env:
        env_path = os.environ.get("GITHUB_ENV")
        if env_path:
            with Path(env_path).open("a", encoding="utf-8", newline="\n") as fh:
                if args.prebuilt_dir:
                    fh.write(f"LIBGHOSTTY_VT_PREBUILT_DIR={args.prebuilt_dir}\n")
                fh.write(f"LIBGHOSTTY_VT_PREBUILT_KEY={key}\n")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())

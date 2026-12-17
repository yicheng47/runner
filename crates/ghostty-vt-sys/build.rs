//! Build `vendor/libghostty-vt` statically with Zig 0.17.0 and generate C ABI bindings.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

const DEFAULT_MACOS_DEPLOYMENT_TARGET: &str = "12.0";
const PREBUILT_SCHEMA_VERSION: &str = "1";

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn macos_deployment_target() -> String {
    let raw = non_empty_env("MACOSX_DEPLOYMENT_TARGET")
        .unwrap_or_else(|| DEFAULT_MACOS_DEPLOYMENT_TARGET.to_owned());
    if raw.contains('.') {
        raw
    } else {
        format!("{raw}.0")
    }
}

fn zig_target(target: &str) -> String {
    match target {
        "aarch64-apple-darwin" => format!("aarch64-macos.{}", macos_deployment_target()),
        "x86_64-apple-darwin" => format!("x86_64-macos.{}", macos_deployment_target()),
        "x86_64-pc-windows-msvc" => "x86_64-windows-msvc".to_owned(),
        "aarch64-pc-windows-msvc" => "aarch64-windows-msvc".to_owned(),
        "x86_64-unknown-linux-gnu" => "x86_64-linux-gnu".to_owned(),
        "aarch64-unknown-linux-gnu" => "aarch64-linux-gnu".to_owned(),
        other => panic!("ghostty-vt-sys: unsupported Rust target for libghostty-vt: {other}"),
    }
}

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    match raw.strip_prefix(r"\\?\") {
        Some(stripped) => PathBuf::from(stripped),
        None => path,
    }
}

fn parse_json_string_field(content: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let (_, after_key) = content.split_once(&needle)?;
    let (_, after_colon) = after_key.split_once(':')?;
    let trimmed = after_colon.trim_start();
    let rest = trimmed.strip_prefix('"')?;
    let (value, _) = rest.split_once('"')?;
    Some(value.to_owned())
}

fn parse_zon_version(content: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(".version") {
            let (_, after_eq) = rest.split_once('=')?;
            let after_quote = after_eq.trim_start().strip_prefix('"')?;
            let (value, _) = after_quote.split_once('"')?;
            return Some(value.to_owned());
        }
    }
    None
}

fn default_system_deps_dir(version: &str, deps_sha256: &str) -> Option<PathBuf> {
    let sha_prefix = deps_sha256.get(..8)?;
    let slug = format!("{version}-{sha_prefix}");
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(|| {
            env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("AppData/Local"))
        })?
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?
    };
    Some(base.join("runner").join("libghostty-vt-deps").join(slug))
}

fn resolve_system_deps_dir(vendor_meta_path: &Path) -> Option<PathBuf> {
    if let Some(explicit) = non_empty_env("LIBGHOSTTY_VT_ZIG_SYSTEM_DIR") {
        let path = PathBuf::from(explicit);
        assert!(
            path.is_dir(),
            "LIBGHOSTTY_VT_ZIG_SYSTEM_DIR does not point to an existing directory: {}",
            path.display()
        );
        return Some(path);
    }

    let meta = fs::read_to_string(vendor_meta_path).unwrap_or_else(|e| {
        panic!("failed to read {}: {e}", vendor_meta_path.display());
    });
    let version =
        parse_json_string_field(&meta, "version").expect("vendor metadata missing version");
    let deps_sha256 =
        parse_json_string_field(&meta, "deps_sha256").expect("vendor metadata missing deps_sha256");

    let candidate = default_system_deps_dir(&version, &deps_sha256)?;
    if candidate.join(".complete").is_file() {
        return Some(candidate);
    }

    println!(
        "cargo:warning=libghostty-vt offline Zig deps cache missing at {}; run `python3 script/fetch-libghostty-vt-deps.py` (or `make ghostty-deps`) for offline builds",
        candidate.display()
    );
    None
}

fn has_system_clang() -> bool {
    if Command::new("clang")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return true;
    }
    if let Some(dir) = non_empty_env("LIBCLANG_PATH") {
        let exe = if cfg!(windows) { "clang.exe" } else { "clang" };
        let candidate = Path::new(&dir).join(exe);
        if Command::new(candidate)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return true;
        }
    }
    false
}

fn zig_lib_dir(zig: &str) -> String {
    let output = Command::new(zig)
        .arg("env")
        .output()
        .unwrap_or_else(|e| panic!("failed to run `{zig} env`: {e}"));
    assert!(
        output.status.success(),
        "`{zig} env` failed with status {}",
        output.status
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix(".lib_dir = \"")
                .and_then(|rest| rest.strip_suffix("\","))
        })
        .expect("`zig env` output did not contain `.lib_dir`")
        .to_owned()
}

fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn format_prebuilt_metadata(
    key: &str,
    target: &str,
    zig_target_str: &str,
    archive_name: &str,
    archive_sha256: &str,
) -> String {
    format!(
        "schema={PREBUILT_SCHEMA_VERSION}\nkey={key}\ntarget={target}\nzig_target={zig_target_str}\narchive={archive_name}\narchive_sha256={archive_sha256}\n"
    )
}

fn prebuilt_entry_valid(
    meta_path: &Path,
    archive_path: &Path,
    key: &str,
    target: &str,
    zig_target_str: &str,
    archive_name: &str,
) -> bool {
    let Ok(meta) = fs::metadata(archive_path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    let Ok(actual_meta) = fs::read_to_string(meta_path) else {
        return false;
    };
    let Ok(actual_sha) = sha256_file_hex(archive_path) else {
        return false;
    };
    actual_meta == format_prebuilt_metadata(key, target, zig_target_str, archive_name, &actual_sha)
}

fn unique_tmp_path(dir: &Path, label: &str) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(".{label}.{pid}.{nanos}.tmp"))
}

fn replace_file_atomically(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::rename(tmp, dest) {
        Ok(()) => Ok(()),
        Err(err) if cfg!(windows) => {
            let _ = fs::remove_file(dest);
            fs::rename(tmp, dest).or(Err(err))
        }
        Err(err) => Err(err),
    }
}

fn store_prebuilt_archive(
    slot_dir: &Path,
    archive_name: &str,
    built_archive: &Path,
    key: &str,
    target: &str,
    zig_target_str: &str,
) {
    let cached_archive = slot_dir.join(archive_name);
    let cached_meta = slot_dir.join("metadata.txt");
    if prebuilt_entry_valid(
        &cached_meta,
        &cached_archive,
        key,
        target,
        zig_target_str,
        archive_name,
    ) {
        return;
    }

    let archive_sha = sha256_file_hex(built_archive).unwrap_or_else(|e| {
        panic!(
            "failed to hash built archive {}: {e}",
            built_archive.display()
        )
    });
    let expected_meta =
        format_prebuilt_metadata(key, target, zig_target_str, archive_name, &archive_sha);

    fs::create_dir_all(slot_dir).unwrap_or_else(|e| {
        panic!(
            "failed to create prebuilt libghostty-vt cache dir {}: {e}",
            slot_dir.display()
        )
    });

    // Clear stale metadata first so an interrupted refresh cannot pair old metadata with new bytes.
    let _ = fs::remove_file(&cached_meta);

    let tmp_archive = unique_tmp_path(slot_dir, archive_name);
    fs::copy(built_archive, &tmp_archive).unwrap_or_else(|e| {
        panic!(
            "failed to stage prebuilt archive {}: {e}",
            tmp_archive.display()
        )
    });
    if let Err(err) = replace_file_atomically(&tmp_archive, &cached_archive) {
        let _ = fs::remove_file(&tmp_archive);
        if prebuilt_entry_valid(
            &cached_meta,
            &cached_archive,
            key,
            target,
            zig_target_str,
            archive_name,
        ) {
            return;
        }
        panic!(
            "failed to store prebuilt archive {}: {err}",
            cached_archive.display()
        );
    }

    let tmp_meta = unique_tmp_path(slot_dir, "metadata.txt");
    fs::write(&tmp_meta, expected_meta).unwrap_or_else(|e| {
        panic!(
            "failed to stage prebuilt metadata {}: {e}",
            tmp_meta.display()
        )
    });
    if let Err(err) = replace_file_atomically(&tmp_meta, &cached_meta) {
        let _ = fs::remove_file(&tmp_meta);
        if prebuilt_entry_valid(
            &cached_meta,
            &cached_archive,
            key,
            target,
            zig_target_str,
            archive_name,
        ) {
            return;
        }
        panic!(
            "failed to store prebuilt metadata {}: {err}",
            cached_meta.display()
        );
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let vendor_dir = manifest_dir.join("../../vendor");
    let vendor_meta = vendor_dir.join("libghostty-vt.vendor.json");
    let src_dir = vendor_dir
        .join("libghostty-vt")
        .canonicalize()
        .expect("vendor/libghostty-vt missing");
    let src_dir = strip_windows_verbatim_prefix(src_dir);
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed={}", vendor_meta.display());
    for rel in [
        "build.zig",
        "build.zig.zon",
        "LIB_VERSION",
        "deps",
        "dist",
        "include",
        "pkg",
        "src",
    ] {
        println!("cargo:rerun-if-changed={}", src_dir.join(rel).display());
    }
    for var in [
        "ZIG",
        "DEVELOPER_DIR",
        "MACOSX_DEPLOYMENT_TARGET",
        "LIBGHOSTTY_VT_PREBUILT_DIR",
        "LIBGHOSTTY_VT_PREBUILT_KEY",
        "LIBGHOSTTY_VT_ZIG_SYSTEM_DIR",
        "LIBGHOSTTY_VT_ZIG_GLOBAL_CACHE_DIR",
        "LIBGHOSTTY_VT_WINDOWS_LIBC",
        "LIBCLANG_PATH",
        "XDG_CACHE_HOME",
        "HOME",
        "LOCALAPPDATA",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let target = env::var("TARGET").expect("TARGET");
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("CARGO_CFG_TARGET_OS");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let zig = non_empty_env("ZIG").unwrap_or_else(|| "zig".to_owned());
    let zig_target_str = zig_target(&target);

    let windows_libc = if target.ends_with("windows-msvc") {
        non_empty_env("LIBGHOSTTY_VT_WINDOWS_LIBC").map(|raw| {
            let path = PathBuf::from(raw);
            println!("cargo:rerun-if-changed={}", path.display());
            path
        })
    } else {
        None
    };

    let app_zon = fs::read_to_string(src_dir.join("build.zig.zon"))
        .expect("failed to read vendor/libghostty-vt/build.zig.zon");
    let app_version =
        parse_zon_version(&app_zon).expect("vendor/libghostty-vt/build.zig.zon missing .version");

    // Expose only the static archive in the search directory so linkers never pick a sibling shared library.
    let static_dir = out_dir.join("lib");
    fs::create_dir_all(&static_dir).expect("failed to create static library link dir");
    let archive_name = if target_env == "msvc" {
        "ghostty-vt.lib"
    } else {
        "libghostty-vt.a"
    };
    let out_archive = static_dir.join(archive_name);

    let prebuilt_slot = match (
        non_empty_env("LIBGHOSTTY_VT_PREBUILT_DIR"),
        non_empty_env("LIBGHOSTTY_VT_PREBUILT_KEY"),
    ) {
        (Some(root), Some(key)) => Some((PathBuf::from(root).join(&zig_target_str), key)),
        (Some(_), None) => {
            println!(
                "cargo:warning=LIBGHOSTTY_VT_PREBUILT_DIR ignored because LIBGHOSTTY_VT_PREBUILT_KEY is unset"
            );
            None
        }
        (None, _) => None,
    };

    let mut used_prebuilt = false;
    if let Some((slot_dir, key)) = &prebuilt_slot {
        let cached_archive = slot_dir.join(archive_name);
        let cached_meta = slot_dir.join("metadata.txt");
        if prebuilt_entry_valid(
            &cached_meta,
            &cached_archive,
            key,
            &target,
            &zig_target_str,
            archive_name,
        ) {
            fs::copy(&cached_archive, &out_archive).unwrap_or_else(|e| {
                panic!(
                    "failed to copy prebuilt static archive {}: {e}",
                    cached_archive.display()
                )
            });
            used_prebuilt = true;
        }
    }

    if !used_prebuilt {
        let zig_prefix = out_dir.join("zig-out");
        let shared_profile_cache = out_dir
            .ancestors()
            .nth(3)
            .filter(|dir| dir.file_name().and_then(|n| n.to_str()) == Some("build"))
            .and_then(Path::parent)
            .map(|profile_dir| profile_dir.join("ghostty-vt-zig-cache"));
        let zig_cache = shared_profile_cache
            .as_ref()
            .map(|base| base.join("local"))
            .unwrap_or_else(|| out_dir.join("zig-cache"));
        let zig_global_cache = match non_empty_env("LIBGHOSTTY_VT_ZIG_GLOBAL_CACHE_DIR") {
            Some(dir) => PathBuf::from(dir),
            // Zig 0.17 crashes if `--system` shares a global cache holding `.tar.gz` archives.
            // Keeping the cache under this worktree's target/<profile> stays archive-free,
            // avoids cross-worktree races, and is reused across build/clippy/test units.
            None => shared_profile_cache
                .as_ref()
                .map(|base| base.join("global"))
                .unwrap_or_else(|| out_dir.join("zig-global-cache")),
        };
        fs::create_dir_all(&zig_cache).expect("failed to create Zig local cache dir");
        fs::create_dir_all(&zig_global_cache).expect("failed to create Zig global cache dir");

        let mut cmd = Command::new(&zig);
        cmd.current_dir(&src_dir)
            .env("ZIG_GLOBAL_CACHE_DIR", &zig_global_cache)
            .args([
                "build",
                "-Demit-lib-vt",
                "-Demit-xcframework=false",
                "-Doptimize=ReleaseFast",
            ])
            .arg(format!("-Dtarget={zig_target_str}"))
            // Skip Ghostty's `git describe` probe, which would otherwise inspect Runner's own git repo.
            .arg(format!("-Dversion-string={app_version}"))
            .arg("--prefix")
            .arg(&zig_prefix)
            .arg("--cache-dir")
            .arg(&zig_cache);

        if let Some(system_dir) = resolve_system_deps_dir(&vendor_meta) {
            cmd.arg("--system").arg(system_dir);
        }
        if let Some(libc_path) = &windows_libc {
            cmd.arg("--libc").arg(libc_path);
        }

        let status = cmd.status().unwrap_or_else(|err| {
            panic!(
                "failed to run Zig ({zig:?}) to build libghostty-vt (Zig 0.17.0 required; set ZIG to override): {err}"
            );
        });
        assert!(
            status.success(),
            "zig build of libghostty-vt failed with status {status} (Zig 0.17.0 required)"
        );

        let zig_archive = if target_env == "msvc" {
            zig_prefix.join("lib/ghostty-vt-static.lib")
        } else {
            zig_prefix.join("lib/libghostty-vt.a")
        };
        fs::copy(&zig_archive, &out_archive).unwrap_or_else(|e| {
            panic!(
                "failed to copy built static archive {}: {e}",
                zig_archive.display()
            )
        });

        if let Some((slot_dir, key)) = &prebuilt_slot {
            store_prebuilt_archive(
                slot_dir,
                archive_name,
                &out_archive,
                key,
                &target,
                &zig_target_str,
            );
        }
    }

    let status_label = match (&prebuilt_slot, used_prebuilt) {
        (Some(_), true) => "hit\n",
        (Some(_), false) => "miss\n",
        (None, _) => "disabled\n",
    };
    fs::write(out_dir.join("libghostty-vt-cache-status.txt"), status_label)
        .expect("failed to write libghostty-vt-cache-status.txt");

    println!("cargo:rustc-link-search=native={}", static_dir.display());
    println!("cargo:rustc-link-lib=static=ghostty-vt");
    if target_os == "windows" {
        println!("cargo:rustc-link-lib=ntdll");
        println!("cargo:rustc-link-lib=kernel32");
    }

    let include_dir = src_dir.join("include");
    let mut builder = bindgen::Builder::default()
        .header(include_dir.join("ghostty/vt.h").to_string_lossy())
        .clang_arg(format!("-I{}", include_dir.display()))
        // Match static linking so Windows headers do not mark functions `__declspec(dllimport)`.
        .clang_arg("-DGHOSTTY_STATIC");

    if target_os == "macos" {
        if let Ok(sdk) = Command::new("xcrun").args(["--show-sdk-path"]).output() {
            if sdk.status.success() {
                let sdk_path = String::from_utf8_lossy(&sdk.stdout).trim().to_owned();
                if !sdk_path.is_empty() {
                    builder = builder.clang_arg(format!("-isysroot{sdk_path}"));
                }
            }
        }
    } else if !has_system_clang() {
        let zig_lib = zig_lib_dir(&zig);
        builder = builder.clang_arg(format!("-isystem{zig_lib}/include"));
    }

    builder
        .allowlist_function("ghostty_.*")
        .allowlist_type("Ghostty.*")
        .allowlist_var("GHOSTTY_.*")
        .prepend_enum_name(false)
        .derive_default(true)
        .layout_tests(false)
        .generate()
        .expect("bindgen failed on ghostty/vt.h")
        .write_to_file(out_dir.join("bindings.rs"))
        .expect("failed to write generated bindings.rs");
}

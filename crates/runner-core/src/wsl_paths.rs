//! Shared Windows ↔ WSL2 execution target types, path translators, and `WSLENV`
//! forwarding helpers (#988).
//!
//! Pure, cross-platform logic lives here so `runner-daemon`, `runner-cli`, and
//! `runner-app` share one source of truth and test it on macOS, Linux, and Windows.

use serde::{Deserialize, Serialize};

use crate::protocol::{hook, mission};
use crate::Runtime;

pub const DEFAULT_AUTOMOUNT_ROOT: &str = "/mnt";

/// Session-scoped WSL2 distribution name forwarded from the Linux `bin/runner`
/// wrapper to Windows `runner.exe` via `WSLENV`.
pub const RUNNER_WSL_DISTRO_ENV: &str = "RUNNER_WSL_DISTRO";
/// Linux `$PWD` inside WSL2 forwarded from `bin/runner` so Windows `runner.exe`
/// resolves relative CLI paths (`--cwd .`, `--task-file ./brief.md`) and omitted
/// `--cwd` defaults against the Linux working directory.
pub const RUNNER_WSL_PWD_ENV: &str = "RUNNER_WSL_PWD";
/// Active WSL2 `[automount] root` (e.g. `/mnt` or `/`) forwarded from `bin/runner`
/// so Windows `runner.exe` maps Linux automount paths accurately (#988).
pub const RUNNER_WSL_AUTOMOUNT_ROOT_ENV: &str = "RUNNER_WSL_AUTOMOUNT_ROOT";
/// Linux `$HOME` inside WSL2 forwarded from `bin/runner` so Windows `runner.exe`
/// expands `~` / `~/` arguments against the distro's Linux home (#988).
pub const RUNNER_WSL_HOME_ENV: &str = "RUNNER_WSL_HOME";

/// Shared mission bus environment variable names (promoted from `runner-cli/src/env.rs`
/// so `WSLENV` forwarding stays programmatically synchronized).
pub const CREW_ID_ENV: &str = "RUNNER_CREW_ID";
pub const MISSION_ID_ENV: &str = "RUNNER_MISSION_ID";
pub const HANDLE_ENV: &str = "RUNNER_HANDLE";
pub const EVENT_LOG_ENV: &str = "RUNNER_EVENT_LOG";
pub const MISSION_CWD_ENV: &str = "MISSION_CWD";

/// Every Runner environment variable forwarded from a WSL2 Linux session to the
/// Windows `runner.exe` sidecar through `WSLENV` (plain strings, no `/p`).
/// Explicitly excludes [`mission::SESSION_CLI_ENV`] (`#1149`), which the Linux
/// wrapper clears before `exec`ing `runner.exe`.
pub const WSL_FORWARDED_ENV_KEYS: &[&str] = &[
    mission::SESSION_ID_ENV,
    hook::ENDPOINT_ENV,
    hook::SESSION_ENV,
    hook::GENERATION_ENV,
    hook::EXECUTABLE_ENV,
    CREW_ID_ENV,
    MISSION_ID_ENV,
    HANDLE_ENV,
    EVENT_LOG_ENV,
    MISSION_CWD_ENV,
    RUNNER_WSL_DISTRO_ENV,
    RUNNER_WSL_PWD_ENV,
    RUNNER_WSL_AUTOMOUNT_ROOT_ENV,
    RUNNER_WSL_HOME_ENV,
    #[cfg(all(windows, debug_assertions))]
    crate::app_paths::DEV_DATA_DIR_ENV,
];

pub fn wsl_forwarded_env_keys() -> &'static [&'static str] {
    WSL_FORWARDED_ENV_KEYS
}

/// Appends `keys` to an existing `WSLENV` string without duplicating entries
/// and without adding `/p` path-mangling flags (named pipes like
/// `\\.\pipe\…` must be forwarded verbatim). Any pre-existing entry for a
/// requested key (for example a Win32-only `KEY/u` flag) is upgraded to plain
/// bidirectional forwarding so WSL → Win32 propagation is never blocked.
pub fn build_wslenv(existing: Option<&str>, keys: &[&str]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut seen_names: Vec<String> = Vec::new();

    if let Some(existing) = existing {
        for entry in existing.split(':').map(str::trim).filter(|s| !s.is_empty()) {
            let var_name = entry.split('/').next().unwrap_or(entry);
            if keys.iter().any(|key| key.eq_ignore_ascii_case(var_name)) {
                // Requested keys are added below as plain bidirectional entries.
                continue;
            }
            if !seen_names
                .iter()
                .any(|existing_name| existing_name.eq_ignore_ascii_case(var_name))
            {
                seen_names.push(var_name.to_owned());
                parts.push(entry.to_owned());
            }
        }
    }

    for &key in keys {
        if !seen_names
            .iter()
            .any(|existing_name| existing_name.eq_ignore_ascii_case(key))
        {
            seen_names.push(key.to_owned());
            parts.push(key.to_owned());
        }
    }

    parts.join(":")
}

/// First-class `v1` runtimes supported for WSL2 execution on Windows (#988).
pub const fn wsl_v1_supported(runtime: Runtime) -> bool {
    matches!(
        runtime,
        Runtime::Codex | Runtime::ClaudeCode | Runtime::Antigravity | Runtime::Pi
    )
}

/// Concrete execution target pinned on a session's `LaunchDefinitionRow` v2
/// and `RosterSlot` at creation time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecutionTarget {
    #[default]
    Native,
    Wsl2 {
        distro: String,
        user: String,
    },
}

impl ExecutionTarget {
    pub fn is_native(&self) -> bool {
        matches!(self, Self::Native)
    }

    pub fn is_wsl(&self) -> bool {
        matches!(self, Self::Wsl2 { .. })
    }

    pub fn wsl_distro(&self) -> Option<&str> {
        match self {
            Self::Native => None,
            Self::Wsl2 { distro, .. } => Some(distro.as_str()),
        }
    }

    pub fn wsl_user(&self) -> Option<&str> {
        match self {
            Self::Native => None,
            Self::Wsl2 { user, .. } => Some(user.as_str()),
        }
    }
}

/// Per-runtime host-local preference configured in **Settings → Agents** on
/// Windows (`v2` design).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionPreference {
    #[default]
    Native,
    Wsl2,
}

impl ExecutionPreference {
    pub fn is_native(&self) -> bool {
        matches!(self, Self::Native)
    }

    pub fn is_wsl(&self) -> bool {
        matches!(self, Self::Wsl2)
    }
}

/// Explicit per-launch CLI override (`--target native|wsl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOverride {
    Native,
    Wsl2,
}

impl TargetOverride {
    pub fn parse_cli(raw: &str) -> std::result::Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "native" | "windows" => Ok(Self::Native),
            "wsl" | "wsl2" => Ok(Self::Wsl2),
            other => Err(format!(
                "invalid --target `{other}`: expected `native` or `wsl`"
            )),
        }
    }
}

/// Parsed `\\wsl.localhost\<distro>\<linux_path>` (or legacy `\\wsl$\…`) path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslUncPath {
    pub distro: String,
    pub linux_path: String,
}

/// Parses Windows WSL UNC paths in any of the forms:
/// - `\\wsl.localhost\<distro>\home\alice\repo`
/// - `\\wsl$\<distro>\home\alice\repo`
/// - `\\?\UNC\wsl.localhost\<distro>\home\alice\repo`
/// - `\\?\UNC\wsl$\<distro>\home\alice\repo`
pub fn parse_wsl_unc(raw: &str) -> Option<WslUncPath> {
    let normalized = raw.replace('/', "\\");
    let rest = strip_prefix_ascii_case(&normalized, r"\\?\UNC\")
        .or_else(|| normalized.strip_prefix(r"\\"))?;

    let after_host = strip_prefix_ascii_case(rest, r"wsl.localhost\")
        .or_else(|| strip_prefix_ascii_case(rest, r"wsl$\"))?;

    let mut parts = after_host.splitn(2, '\\');
    let distro = parts.next()?.trim();
    if distro.is_empty() {
        return None;
    }
    let tail = parts.next().unwrap_or("");
    let linux_path = normalize_linux_path(&format!("/{}", tail.replace('\\', "/")));
    Some(WslUncPath {
        distro: distro.to_owned(),
        linux_path,
    })
}

/// Normalizes any WSL UNC input (including legacy `\\wsl$\…` and `\\?\UNC\…`)
/// into canonical `\\wsl.localhost\<distro>\…`.
pub fn canonicalize_wsl_unc(raw: &str) -> Option<String> {
    let parsed = parse_wsl_unc(raw)?;
    Some(linux_to_wsl_unc(&parsed.distro, &parsed.linux_path))
}

/// Converts a Linux absolute path inside `distro` to canonical Windows UNC
/// (`\\wsl.localhost\<distro>\…`).
pub fn linux_to_wsl_unc(distro: &str, linux_path: &str) -> String {
    let normalized = normalize_linux_path(linux_path);
    let trimmed = normalized.trim_start_matches('/');
    if trimmed.is_empty() {
        format!(r"\\wsl.localhost\{distro}\")
    } else {
        format!(r"\\wsl.localhost\{distro}\{}", trimmed.replace('/', "\\"))
    }
}

/// Normalizes a distro's `[automount] root` prefix (`"/mnt/"` → `"/mnt"`, `"/"` → `"/"`).
pub fn normalize_automount_root(root: &str) -> String {
    let trimmed = root.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_owned();
    }
    let stripped = trimmed.trim_end_matches('/');
    if stripped.starts_with('/') {
        stripped.to_owned()
    } else {
        format!("/{stripped}")
    }
}

/// Derives the distro's automount root from `wslpath -u 'C:\'` output
/// (e.g. `"/mnt/c"` → `"/mnt"`, `"/c"` → `"/"`).
pub fn parse_wslpath_automount_root(wslpath_c_output: &str) -> String {
    let cleaned = wslpath_c_output.trim().trim_end_matches('/');
    if let Some(prefix) = cleaned
        .strip_suffix("/c")
        .or_else(|| cleaned.strip_suffix("/C"))
    {
        if prefix.is_empty() {
            return "/".to_owned();
        }
        return normalize_automount_root(prefix);
    }
    DEFAULT_AUTOMOUNT_ROOT.to_owned()
}

/// Converts a Windows drive path (`D:\work\my repo\中文` or `\\?\D:\…`) into
/// its WSL2 mount path under `automount_root` (`/mnt/d/work/my repo/中文` or
/// `/d/work/my repo/中文`).
pub fn windows_drive_to_linux(raw: &str, automount_root: &str) -> Option<String> {
    let s = strip_prefix_ascii_case(raw, r"\\?\").unwrap_or(raw);
    let bytes = s.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    if bytes.len() > 2 && bytes[2] != b'\\' && bytes[2] != b'/' {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_lowercase();
    let rest = if bytes.len() > 2 {
        s[2..].replace('\\', "/")
    } else {
        String::new()
    };
    // Windows clamps parent traversal at the drive root, before mount translation.
    let tail = normalize_linux_path(&rest);
    let root = normalize_automount_root(automount_root);
    Some(format!(
        "{}/{drive}{}",
        root.trim_end_matches('/'),
        tail.trim_end_matches('/')
    ))
}

/// Normalize drive paths for `wslpath -u`. Use `wsl.exe --exec` to pass this
/// argument literally, including spaces and shell metacharacters.
pub fn windows_path_for_wslpath(raw: &str) -> String {
    let normalized = if let Some(after) = strip_prefix_ascii_case(raw, r"\\?\UNC\") {
        format!(r"\\{after}")
    } else if let Some(after) = strip_prefix_ascii_case(raw, r"\\?\") {
        after.to_owned()
    } else {
        raw.to_owned()
    };
    normalized.replace('\\', "/")
}

/// Converts a Linux automount path (`/mnt/d/work/my repo` or `/d/work` when
/// `automount_root == "/"`) back into a Windows drive path (`D:\work\my repo`).
/// Returns `None` for non-automount Linux paths (`/home/alice`, `/mnt/data`, `/dev`).
pub fn linux_automount_to_windows(linux_path: &str, automount_root: &str) -> Option<String> {
    let normalized = normalize_linux_path(linux_path);
    let root = normalize_automount_root(automount_root);
    let after_root = if root == "/" {
        normalized.strip_prefix('/')?
    } else {
        let prefix = format!("{root}/");
        normalized.strip_prefix(&prefix)?
    };
    let mut chars = after_root.chars();
    let drive = chars.next()?;
    // WSL always mounts Windows drives under lowercase `a`..=`z`. On
    // case-sensitive Linux ext4, `/mnt/C/foo` or `/A/bar` is an ordinary Linux
    // directory rather than a DrvFS mount.
    if !drive.is_ascii_lowercase() {
        return None;
    }
    let rest = chars.as_str();
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    let upper = drive.to_ascii_uppercase();
    let tail = rest.trim_start_matches('/').replace('/', "\\");
    if tail.is_empty() {
        Some(format!(r"{upper}:\"))
    } else {
        Some(format!(r"{upper}:\{tail}"))
    }
}

/// Maps any Linux path inside `distro` to its host Windows representation:
/// automounted drive paths map to `D:\…`, while Linux-ext4 paths map to
/// `\\wsl.localhost\<distro>\…`.
pub fn linux_to_host_path(distro: &str, linux_path: &str, automount_root: &str) -> String {
    if let Some(drive_path) = linux_automount_to_windows(linux_path, automount_root) {
        drive_path
    } else {
        linux_to_wsl_unc(distro, linux_path)
    }
}

/// Maps a Windows host path (drive path or `\\wsl.localhost\<distro>\…`) into
/// the corresponding Linux path inside `distro`. Refuses paths belonging to a
/// different WSL distribution.
pub fn host_to_linux_path(
    distro: &str,
    host_path: &str,
    automount_root: &str,
) -> std::result::Result<String, String> {
    if let Some(unc) = parse_wsl_unc(host_path) {
        if !unc.distro.eq_ignore_ascii_case(distro) {
            return Err(format!(
                "path `{host_path}` belongs to WSL distribution `{}`, not `{distro}`",
                unc.distro
            ));
        }
        return Ok(unc.linux_path);
    }
    if let Some(linux) = windows_drive_to_linux(host_path, automount_root) {
        return Ok(linux);
    }
    if host_path.starts_with('/') {
        return Ok(normalize_linux_path(host_path));
    }
    Err(format!(
        "path `{host_path}` cannot be mapped into WSL distribution `{distro}`"
    ))
}

/// Translates a CLI path argument supplied inside a WSL2 session
/// (`RUNNER_WSL_DISTRO` + `RUNNER_WSL_PWD`) into a Windows path usable by
/// `runner.exe` and `runnerd`.
///
/// - Relative paths (`"."`, `"./brief.md"`, `"../foo"`) resolve against `wsl_pwd`.
/// - Linux absolute paths (`/home/…`, `/mnt/c/…`) map via `linux_to_host_path`.
/// - Legacy `\\wsl$\<distro>\…` canonicalizes to `\\wsl.localhost\<distro>\…`.
/// - Cross-distro UNC paths fail closed.
/// - Windows drive paths pass through unchanged.
pub fn resolve_wsl_cli_path(
    distro: &str,
    wsl_pwd: &str,
    raw: &str,
    automount_root: &str,
) -> std::result::Result<String, String> {
    resolve_wsl_cli_path_with_home(distro, wsl_pwd, None, raw, automount_root)
}

/// Like [`resolve_wsl_cli_path`], also expanding leading `~` / `~/` against
/// `wsl_home` when provided (and failing closed instead of joining `~` as a
/// relative segment if `wsl_home` is unavailable).
pub fn resolve_wsl_cli_path_with_home(
    distro: &str,
    wsl_pwd: &str,
    wsl_home: Option<&str>,
    raw: &str,
    automount_root: &str,
) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("path is empty".to_owned());
    }
    if let Some(unc) = parse_wsl_unc(trimmed) {
        if !unc.distro.eq_ignore_ascii_case(distro) {
            return Err(format!(
                "path `{trimmed}` belongs to WSL distribution `{}`, not `{distro}`",
                unc.distro
            ));
        }
        return Ok(linux_to_wsl_unc(distro, &unc.linux_path));
    }
    if is_windows_drive_path(trimmed) {
        return Ok(trimmed.to_owned());
    }
    let linux = if trimmed == "~" || trimmed.starts_with("~/") {
        let home = wsl_home
            .map(str::trim)
            .filter(|h| h.starts_with('/'))
            .ok_or_else(|| {
                format!(
                    "cannot expand `{trimmed}` in WSL distribution `{distro}` without a known Linux home directory"
                )
            })?;
        if trimmed == "~" {
            normalize_linux_path(home)
        } else {
            normalize_linux_path(&format!("{home}/{}", &trimmed[2..]))
        }
    } else if trimmed.starts_with('/') {
        normalize_linux_path(trimmed)
    } else {
        let base = if wsl_pwd.starts_with('/') {
            wsl_pwd
        } else {
            "/"
        };
        normalize_linux_path(&format!("{base}/{trimmed}"))
    };
    Ok(linux_to_host_path(distro, &linux, automount_root))
}

/// Lexical POSIX path normalization: collapses `.`, `..`, and duplicate `/`.
pub fn normalize_linux_path(raw: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            part => stack.push(part),
        }
    }
    if stack.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", stack.join("/"))
    }
}

/// Single-quotes an argument safely for POSIX `/bin/sh` (`'` → `'\''`).
pub fn posix_shell_quote(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub fn is_windows_drive_path(raw: &str) -> bool {
    let s = strip_prefix_ascii_case(raw, r"\\?\").unwrap_or(raw);
    let b = s.as_bytes();
    b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || b[2] == b'\\' || b[2] == b'/')
}

fn strip_prefix_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_canonicalizes_wsl_unc_variants_with_spaces_and_cjk() {
        let p = parse_wsl_unc(r"\\wsl.localhost\Ubuntu\home\alice\my repo\中文").unwrap();
        assert_eq!(p.distro, "Ubuntu");
        assert_eq!(p.linux_path, "/home/alice/my repo/中文");

        assert_eq!(
            canonicalize_wsl_unc(r"\\wsl$\Ubuntu\home\alice\my repo\中文").as_deref(),
            Some(r"\\wsl.localhost\Ubuntu\home\alice\my repo\中文")
        );
        assert_eq!(
            canonicalize_wsl_unc(r"\\?\UNC\WSL.LOCALHOST\Ubuntu\home\alice").as_deref(),
            Some(r"\\wsl.localhost\Ubuntu\home\alice")
        );
        assert_eq!(
            parse_wsl_unc(r"\\wsl.localhost\Ubuntu").unwrap().linux_path,
            "/"
        );
        assert!(parse_wsl_unc(r"C:\Users\alice").is_none());
    }

    #[test]
    fn maps_windows_drives_and_custom_automount_roots_bidirectionally() {
        assert_eq!(
            windows_drive_to_linux(r"D:\work\my repo\中文", "/mnt").as_deref(),
            Some("/mnt/d/work/my repo/中文")
        );
        assert_eq!(
            windows_drive_to_linux(r"C:\Users\孙继瑞\My Repo", "/").as_deref(),
            Some("/c/Users/孙继瑞/My Repo")
        );
        assert_eq!(
            linux_automount_to_windows("/mnt/d/work/my repo/中文", "/mnt").as_deref(),
            Some(r"D:\work\my repo\中文")
        );
        assert_eq!(
            linux_automount_to_windows("/c/Users/孙继瑞/My Repo", "/").as_deref(),
            Some(r"C:\Users\孙继瑞\My Repo")
        );
        // Must not treat /dev, /mnt/data, or uppercase Linux dirs like /mnt/C as Windows drives.
        assert_eq!(linux_automount_to_windows("/dev/null", "/"), None);
        assert_eq!(linux_automount_to_windows("/mnt/data/foo", "/mnt"), None);
        assert_eq!(linux_automount_to_windows("/mnt/C/foo", "/mnt"), None);
        assert_eq!(linux_automount_to_windows("/A/bar", "/"), None);
        assert_eq!(parse_wslpath_automount_root("/mnt/c\n"), "/mnt".to_owned());
        assert_eq!(parse_wslpath_automount_root("/c\n"), "/".to_owned());
    }

    #[test]
    fn wsl_parent_segments_cannot_escape_the_windows_drive() {
        for (path, root, expected) in [
            (r"C:\..\work", "/mnt", "/mnt/c/work"),
            ("D:/one/../../two", "/", "/d/two"),
            (r"\\?\E:\..\..", "/volumes/", "/volumes/e"),
        ] {
            assert_eq!(host_to_linux_path("Ubuntu", path, root).unwrap(), expected);
        }
    }

    #[test]
    fn windows_path_for_wslpath_keeps_backslashes_from_being_eaten() {
        assert_eq!(
            windows_path_for_wslpath(
                r"C:\Users\sunjirui\AppData\Roaming\com.wycstudios.runner\bin\runner.exe"
            ),
            "C:/Users/sunjirui/AppData/Roaming/com.wycstudios.runner/bin/runner.exe"
        );
        assert_eq!(
            windows_path_for_wslpath(r"D:\work\my repo\中文"),
            "D:/work/my repo/中文"
        );
        assert_eq!(windows_path_for_wslpath(r"C:\"), "C:/");
        assert_eq!(
            windows_path_for_wslpath(r"\\?\C:\Users\alice"),
            "C:/Users/alice"
        );
        assert_eq!(
            windows_path_for_wslpath(r"\\?\UNC\server\share\dir"),
            "//server/share/dir"
        );
        assert_eq!(
            windows_path_for_wslpath(r"\\?\unc\wsl.localhost\Ubuntu\home\alice"),
            "//wsl.localhost/Ubuntu/home/alice"
        );
    }

    #[test]
    fn host_to_linux_rejects_cross_distro_unc() {
        assert_eq!(
            host_to_linux_path("Ubuntu", r"\\wsl.localhost\Ubuntu\home\alice\repo", "/mnt")
                .unwrap(),
            "/home/alice/repo"
        );
        let err = host_to_linux_path("Ubuntu", r"\\wsl.localhost\Debian\home\alice\repo", "/mnt")
            .unwrap_err();
        assert!(err.contains("Debian") && err.contains("Ubuntu"), "{err}");
    }

    #[test]
    fn resolve_wsl_cli_path_handles_relative_automount_unc_and_cross_distro() {
        assert_eq!(
            resolve_wsl_cli_path("Ubuntu", "/home/alice/repo", ".", "/mnt").unwrap(),
            r"\\wsl.localhost\Ubuntu\home\alice\repo"
        );
        assert_eq!(
            resolve_wsl_cli_path("Ubuntu", "/home/alice/repo", "./docs/../brief.md", "/mnt")
                .unwrap(),
            r"\\wsl.localhost\Ubuntu\home\alice\repo\brief.md"
        );
        assert_eq!(
            resolve_wsl_cli_path("Ubuntu", "/home/alice/repo", "/c/Users/孙继瑞/My Repo", "/")
                .unwrap(),
            r"C:\Users\孙继瑞\My Repo"
        );
        assert_eq!(
            resolve_wsl_cli_path(
                "Ubuntu",
                "/home/alice/repo",
                r"\\wsl$\Ubuntu\home\alice\x",
                "/mnt"
            )
            .unwrap(),
            r"\\wsl.localhost\Ubuntu\home\alice\x"
        );
        assert_eq!(
            resolve_wsl_cli_path_with_home(
                "Ubuntu",
                "/home/alice/repo",
                Some("/home/alice"),
                "~/docs/plan.md",
                "/mnt"
            )
            .unwrap(),
            r"\\wsl.localhost\Ubuntu\home\alice\docs\plan.md"
        );
        assert!(
            resolve_wsl_cli_path("Ubuntu", "/home/alice/repo", "~/docs/plan.md", "/mnt").is_err()
        );
        assert!(resolve_wsl_cli_path(
            "Ubuntu",
            "/home/alice/repo",
            r"\\wsl.localhost\Fedora\home\alice",
            "/mnt"
        )
        .is_err());
    }

    #[test]
    fn wslenv_forwards_all_required_keys_without_session_cli_or_path_flags() {
        let keys = wsl_forwarded_env_keys();
        assert!(keys.contains(&mission::SESSION_ID_ENV));
        assert!(keys.contains(&hook::ENDPOINT_ENV));
        assert!(keys.contains(&hook::SESSION_ENV));
        assert!(keys.contains(&hook::GENERATION_ENV));
        assert!(keys.contains(&hook::EXECUTABLE_ENV));
        assert!(keys.contains(&CREW_ID_ENV));
        assert!(keys.contains(&MISSION_ID_ENV));
        assert!(keys.contains(&HANDLE_ENV));
        assert!(keys.contains(&EVENT_LOG_ENV));
        assert!(keys.contains(&MISSION_CWD_ENV));
        assert!(keys.contains(&RUNNER_WSL_DISTRO_ENV));
        assert!(keys.contains(&RUNNER_WSL_PWD_ENV));
        assert!(keys.contains(&RUNNER_WSL_AUTOMOUNT_ROOT_ENV));
        assert!(keys.contains(&RUNNER_WSL_HOME_ENV));
        assert!(!keys.contains(&mission::SESSION_CLI_ENV));
        #[cfg(all(windows, debug_assertions))]
        assert!(keys.contains(&crate::app_paths::DEV_DATA_DIR_ENV));
        #[cfg(not(all(windows, debug_assertions)))]
        assert!(!keys.contains(&crate::app_paths::DEV_DATA_DIR_ENV));

        let merged = build_wslenv(
            Some("FOO/u:RUNNER_HANDLE/u:RUNNER_DEV_DATA_DIR/p:RUNNER_DEV_DATA_DIR/u"),
            keys,
        );
        assert!(merged.starts_with("FOO/u:"));
        // Upgrades /u-only Runner entries to bidirectional string forwarding, no duplicates, no /p.
        assert_eq!(
            merged
                .split(':')
                .filter(|part| part.split('/').next() == Some("RUNNER_HANDLE"))
                .collect::<Vec<_>>(),
            vec!["RUNNER_HANDLE"]
        );
        assert!(!merged.contains("RUNNER_HOOK_ENDPOINT/p"));
        #[cfg(all(windows, debug_assertions))]
        assert_eq!(
            merged
                .split(':')
                .filter(|part| part.split('/').next() == Some(crate::app_paths::DEV_DATA_DIR_ENV))
                .collect::<Vec<_>>(),
            vec![crate::app_paths::DEV_DATA_DIR_ENV]
        );
    }

    #[test]
    fn posix_shell_quote_handles_newlines_quotes_and_json() {
        assert_eq!(posix_shell_quote(""), "''");
        assert_eq!(
            posix_shell_quote("it's\na \"test\""),
            "'it'\\''s\na \"test\"'"
        );
        let json = r#"{"hooks":{"SessionStart":[{"command":"/home/a b/bin/runner"}]}}"#;
        let quoted = posix_shell_quote(json);
        assert!(quoted.starts_with('\'') && quoted.ends_with('\''));
    }

    #[test]
    fn execution_target_serde_round_trips() {
        assert_eq!(
            serde_json::to_string(&ExecutionTarget::Native).unwrap(),
            r#"{"type":"native"}"#
        );
        let wsl = ExecutionTarget::Wsl2 {
            distro: "Ubuntu".into(),
            user: "alice".into(),
        };
        let raw = serde_json::to_string(&wsl).unwrap();
        assert_eq!(serde_json::from_str::<ExecutionTarget>(&raw).unwrap(), wsl);
    }
}

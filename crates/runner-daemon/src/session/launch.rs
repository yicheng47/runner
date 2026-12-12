//! Per-session launch/path helpers.
//!
//! The current PTY runtime uses the PATH/env composition helpers
//! directly before spawning the agent with `portable-pty`.

#[cfg(any(windows, test))]
use std::collections::BTreeMap;
use std::path::Path;

/// Leave >2,700 UTF-16 code units below `CreateProcessW`'s 32,767-unit limit so wrappers
/// like `bin/codex.js` can re-spawn their native binary with the same argv.
#[cfg(any(windows, test))]
pub(crate) const WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT: usize = 30_000;

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsCmdShim {
    pub(crate) program: String,
    pub(crate) prefix_args: Vec<String>,
    pub(crate) node_path_prefix: Option<String>,
}

/// Exact `CreateProcessW` UTF-16 command-line length (with NUL), matching `portable-pty` `ArgvQuote`.
#[cfg(any(windows, test))]
pub(crate) fn windows_command_line_utf16_len<'a>(
    program: &'a str,
    args: impl IntoIterator<Item = &'a str>,
) -> usize {
    let mut total = 1usize; // trailing NUL
    for (i, arg) in std::iter::once(program).chain(args).enumerate() {
        total += usize::from(i > 0);
        if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
            total += arg.encode_utf16().count();
            continue;
        }
        let (mut len, mut bs) = (2usize, 0usize);
        for u in arg.encode_utf16() {
            if u == b'\\' as u16 {
                bs += 1;
            } else {
                len += if u == b'"' as u16 { bs * 2 + 2 } else { bs + 1 };
                bs = 0;
            }
        }
        total += len + bs * 2;
    }
    total
}

/// Prepend `prefix` ahead of any existing `NODE_PATH` in `env` (case-insensitive) or inherited env.
#[cfg(any(windows, test))]
pub(crate) fn merge_windows_node_path(
    env: &mut BTreeMap<String, String>,
    prefix: &str,
    inherited: Option<&str>,
) {
    if prefix.is_empty() {
        return;
    }
    let prev = env
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case("NODE_PATH"))
        .map_or(inherited, |(_, v)| Some(v.as_str()))
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    env.retain(|k, _| !k.eq_ignore_ascii_case("NODE_PATH"));
    let val = prev.map_or_else(|| prefix.into(), |v| format!("{prefix};{v}"));
    env.insert("NODE_PATH".into(), val);
}

/// Strictly parse npm, pnpm, and Yarn Classic Windows Node and native executable shims;
/// fails closed (`None`) on unrecognized or reordered control flow.
#[cfg(any(windows, test))]
fn parse_windows_cmd_shim(contents: &str, shim_dir: &Path) -> Option<WindowsCmdShim> {
    const ENDLOCAL: &str = "endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & ";
    const NPM_HDR: [&str; 7] = [
        "GOTO start",
        ":find_dp0",
        "SET dp0=%~dp0",
        "EXIT /b",
        ":start",
        "SETLOCAL",
        "CALL :find_dp0",
    ];
    let ci = str::eq_ignore_ascii_case;
    fn strip_np(v: &str) -> Option<&str> {
        v.rsplit_once(';')
            .filter(|x| x.1.eq_ignore_ascii_case("%NODE_PATH%"))
            .map(|x| x.0)
    }
    fn set_np(l: &str) -> Option<&str> {
        let (k, r) = l.split_once(' ')?;
        let b = k
            .eq_ignore_ascii_case("SET")
            .then(|| r.trim_start().strip_prefix('"')?.strip_suffix('"'))??;
        let (k, v) = (!b.contains('"')).then(|| b.split_once('='))??;
        k.eq_ignore_ascii_case("NODE_PATH").then_some(v)
    }
    fn if_exist<'a>(s: &'a [&'a str], hdr: &str) -> Option<(&'a str, &'a str, &'a [&'a str])> {
        let [h, a, mid, rest @ ..] = s else {
            return None;
        };
        let end = (h.eq_ignore_ascii_case(hdr) && mid.eq_ignore_ascii_case(") ELSE ("))
            .then(|| rest.iter().position(|&l| l == ")"))??;
        let mut b = rest[..end].iter().copied().filter(|&l| {
            !l.eq_ignore_ascii_case("SETLOCAL")
                && !l.eq_ignore_ascii_case("SET PATHEXT=%PATHEXT:;.JS;=;%")
                && !l.eq_ignore_ascii_case(r#"SET "PATHEXT=%PATHEXT:;.JS;=;%""#)
        });
        let rhs = b.next()?;
        b.next().is_none().then_some((a, rhs, &rest[end + 1..]))
    }
    let mut stmts = Vec::new();
    for raw in contents.trim_start_matches('\u{feff}').lines() {
        if raw.chars().any(|c| c.is_control() && c != '\t') {
            return None;
        }
        let t = raw.trim_matches([' ', '\t']);
        let s = t
            .strip_prefix('@')
            .unwrap_or(t)
            .trim_start_matches([' ', '\t']);
        let rem = s.get(..3).is_some_and(|h| ci(h, "REM"))
            && s.as_bytes().get(3).is_none_or(u8::is_ascii_whitespace);
        if t.starts_with("::") || rem {
            if s.contains(['%', '!', '&', '|', '<', '>', '^', '(', ')']) {
                return None;
            }
        } else if !s.is_empty() {
            stmts.push(s);
        }
    }
    let preamble = stmts
        .iter()
        .take_while(|&&s| ci(s, "ECHO off") || ci(s, "SETLOCAL"))
        .count();
    let s = &stmts[preamble..];
    fn strip_endlocal(line: &str) -> &str {
        line.get(..ENDLOCAL.len())
            .filter(|h| h.eq_ignore_ascii_case(ENDLOCAL))
            .map_or(line, |_| &line[ENDLOCAL.len()..])
    }
    let (program, prefix_args, node_path_prefix) = if s
        .get(..NPM_HDR.len())
        .is_some_and(|head| head.iter().zip(NPM_HDR).all(|(a, b)| ci(a, b)))
    {
        let rest = &s[NPM_HDR.len()..];
        if let [last] = rest {
            let (program, prefix_args) =
                parse_native_shim_invocation(strip_endlocal(last), shim_dir, true)?;
            return Some(WindowsCmdShim {
                program,
                prefix_args,
                node_path_prefix: None,
            });
        }
        let (a, b, [last]) = if_exist(rest, r#"IF EXIST "%dp0%\node.exe" ("#)? else {
            return None;
        };
        let ok = ci(a, r#"SET "_prog=%dp0%\node.exe""#) && ci(b, r#"SET "_prog=node""#);
        let (_, args) = ok
            .then(|| parse_shim_invocation(strip_endlocal(last), shim_dir, true))
            .flatten()
            .filter(|(p, _)| *p == 0)?;
        ("node", args, None)
    } else {
        // 2. Canonical pnpm / yarn / direct Node shim (no GOTO/EXIT/labels allowed).
        let (np_raw, s) = match s {
            [h, a, mid, b, ")", rest @ ..]
                if ci(h, "IF NOT DEFINED NODE_PATH (") && ci(mid, ") ELSE (") =>
            {
                let v = set_np(a)?;
                (Some(v) == set_np(b).and_then(strip_np)).then_some((Some(v), rest))?
            }
            [first, rest @ ..] if set_np(first).is_some() => {
                (Some(strip_np(set_np(first)?)?), rest)
            }
            _ => (None, s),
        };
        let np = match np_raw {
            Some(r) => Some(expand_shim_vars(r, shim_dir, false).filter(|v| !v.is_empty())?),
            None => None,
        };
        if let Some((a, b, [])) = if_exist(s, r#"IF EXIST "%~dp0\node.exe" ("#) {
            let (p1, a1) = parse_shim_invocation(a, shim_dir, false)?;
            let (p2, a2) = parse_shim_invocation(b, shim_dir, false)?;
            (p1 == 1 && p2 == 2 && a1 == a2).then_some(("node", a1, np))?
        } else {
            let [last] = s else { return None };
            if let Some((program, prefix_args)) =
                parse_native_shim_invocation(last, shim_dir, false)
            {
                return Some(WindowsCmdShim {
                    program,
                    prefix_args,
                    node_path_prefix: np,
                });
            }
            let (p, args) = parse_shim_invocation(last, shim_dir, false)?;
            (p == 1 || p == 2).then_some((if p == 1 { "node.exe" } else { "node" }, args, np))?
        }
    };
    Some(WindowsCmdShim {
        program: program.into(),
        prefix_args,
        node_path_prefix,
    })
}

#[cfg(any(windows, test))]
fn parse_native_shim_invocation(
    line: &str,
    dir: &Path,
    allow_dp0: bool,
) -> Option<(String, Vec<String>)> {
    let (target, flags) = shim_invocation_prefix(line)?
        .strip_prefix('"')?
        .split_once('"')?;
    if !flags.is_empty() && !flags.starts_with([' ', '\t']) {
        return None;
    }
    let (base, relative) = target.split_at_checked(5)?;
    if !(base.eq_ignore_ascii_case("%~dp0") || (allow_dp0 && base.eq_ignore_ascii_case("%dp0%"))) {
        return None;
    }
    let filename = relative.rsplit(['\\', '/']).next()?;
    if relative.contains(['%', '!', '&', '|', '<', '>', '^', '(', ')', ':', '\t'])
        || !is_exe(Path::new(filename))
    {
        return None;
    }
    let prefix_args: Vec<String> = flags.split_ascii_whitespace().map(str::to_owned).collect();
    if !prefix_args.iter().all(|flag| safe_shim_flag(flag)) {
        return None;
    }
    let dir = dir.to_string_lossy();
    let base = dir.trim_end_matches(['\\', '/']);
    let relative = relative.trim_start_matches(['\\', '/']);
    Some((format!(r"{base}\{relative}"), prefix_args))
}

#[cfg(any(windows, test))]
fn shim_invocation_prefix(line: &str) -> Option<&str> {
    let prefix = line.strip_suffix("%*")?.strip_suffix([' ', '\t'])?;
    Some(prefix.trim_end_matches([' ', '\t']))
}

#[cfg(any(windows, test))]
fn safe_shim_flag(flag: &str) -> bool {
    flag.starts_with('-')
        && flag.len() > 1
        && !flag.contains(['"', '%', '!', '&', '|', '<', '>', '^', '(', ')'])
}

#[cfg(any(windows, test))]
fn is_exe(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

// Parse `<prog> [safe -flags...] "<script>" %*`: prog 0=`%_prog%`, 1=sibling, 2=PATH node.
#[cfg(any(windows, test))]
fn parse_shim_invocation(line: &str, dir: &Path, allow_dp0: bool) -> Option<(u8, Vec<String>)> {
    let (head, script) = shim_invocation_prefix(line)?
        .strip_suffix('"')?
        .rsplit_once('"')?;
    let ok = head.ends_with(|c: char| c.is_ascii_whitespace())
        && !script.is_empty()
        && !script.contains(['\0', '\r', '\n', '"']);
    let mut words = ok.then(|| head.split_ascii_whitespace())?;
    let prog = match words.next()?.to_ascii_lowercase().as_str() {
        "\"%_prog%\"" => 0,
        r#""%~dp0\node.exe""# | r#""%~dp0node.exe""# => 1,
        "node" | "node.exe" => 2,
        _ => return None,
    };
    let mut args: Vec<String> = words.map(str::to_owned).collect();
    let flags_ok = args.iter().all(|f| f != "--" && safe_shim_flag(f));
    let expanded =
        flags_ok.then(|| expand_shim_vars(script, dir, allow_dp0).filter(|s| !s.is_empty()))??;
    args.push(expanded);
    Some((prog, args))
}

#[cfg(any(windows, test))]
fn expand_shim_vars(raw: &str, shim_dir: &Path, allow_dp0: bool) -> Option<String> {
    let dir = shim_dir.to_string_lossy();
    let base = dir.trim_end_matches(['\\', '/']);
    let (mut out, mut rest) = (String::with_capacity(raw.len() + dir.len()), raw);
    while let Some((head, tail)) = rest.split_once('%') {
        out.push_str(head);
        if let Some(after) = tail.strip_prefix('%') {
            out.push('%');
            rest = after;
        } else if tail.get(..4).is_some_and(|h| {
            h.eq_ignore_ascii_case("~dp0") || (allow_dp0 && h.eq_ignore_ascii_case("dp0%"))
        }) {
            out.push_str(base);
            rest = tail[4..].strip_prefix(['\\', '/']).unwrap_or(&tail[4..]);
            if (!rest.is_empty() && !rest.starts_with(';'))
                || base.is_empty()
                || base.ends_with(':')
            {
                out.push('\\');
            }
        } else {
            return None;
        }
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(windows)]
fn resolve_windows_cmd_shim(
    command: &str,
    cwd: Option<&Path>,
    path_env: &str,
) -> Option<WindowsCmdShim> {
    let p = Path::new(command);
    // Match cmd.exe lookup precedence: a bare batch name resolves in cwd before PATH.
    let shim_path = if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(hit) = cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .map(|d| d.join(p))
        .filter(|j| j.is_file() && j.is_absolute())
    {
        hit
    } else if p.components().count() == 1 {
        crate::runtime_status::find_executable(command, path_env)?
    } else {
        return None;
    };
    let meta = std::fs::metadata(&shim_path).ok()?;
    let dir = (meta.is_file() && meta.len() <= 64 * 1024).then(|| shim_path.parent())??;
    let mut shim = parse_windows_cmd_shim(&std::fs::read_to_string(&shim_path).ok()?, dir)?;
    if !matches!(shim.program.as_str(), "node" | "node.exe") {
        let target = Path::new(&shim.program);
        return (target.is_absolute() && is_exe(target) && target.is_file()).then_some(shim);
    }
    let script = Path::new(shim.prefix_args.last()?);
    if !script.is_file() || !script.is_absolute() {
        return None;
    }
    let node = Some(dir.join("node.exe"))
        .filter(|p| p.is_file())
        .or_else(|| {
            (shim.program == "node")
                .then(|| crate::runtime_status::find_executable("node", path_env))
                .flatten()
                .filter(|p| is_exe(p))
        })?;
    shim.program = node.to_string_lossy().into_owned();
    Some(shim)
}

#[cfg(windows)]
pub(crate) fn unwrap_windows_cmd_shim(
    spec: &crate::session::runtime::SpawnSpec,
) -> Option<WindowsCmdShim> {
    let path_env = is_windows_batch(&spec.command).then(|| {
        compose_path(
            spec.shim_dir.as_deref(),
            spec.bundled_bin_dir.as_deref(),
            spec.shell_path.as_deref(),
            runner_core::app_paths::home_dir().as_deref(),
            std::env::var("PATH").ok().as_deref(),
        )
    })?;
    resolve_windows_cmd_shim(&spec.command, spec.cwd.as_deref(), &path_env)
}

pub(super) fn is_windows_batch(command: &str) -> bool {
    Path::new(command)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        })
}

#[cfg(windows)]
pub(super) fn adapt_windows_batch_command(
    command: &mut portable_pty::CommandBuilder,
) -> crate::error::Result<()> {
    let argv = command.get_argv();
    let program = argv[0].to_string_lossy();
    if !is_windows_batch(&program) {
        return Ok(());
    }
    let args = argv[1..]
        .iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>();
    let line = windows_batch_command_line(&program, args.iter().map(|arg| arg.as_ref()))?;
    let interpreter = command
        .get_env("ComSpec")
        .unwrap_or(std::ffi::OsStr::new("cmd.exe"))
        .to_owned();
    // The space/quote-free variable reference bypasses portable-pty's C argv quoting. The Windows
    // probe proved substitution preserves literal % and needs no outer quote pair; argument quotes
    // and backslashes follow Rust 1.97.1 append_bat_arg. Multiline first turns wait for TUI readiness before post-spawn paste.
    command.env(
        "RUNNER_BATCH_COMMAND_LINE",
        format!("set \"RUNNER_BATCH_COMMAND_LINE=\" & {line}"),
    );
    *command.get_argv_mut() = vec![
        interpreter,
        "/e:ON".into(),
        "/v:OFF".into(),
        "/d".into(),
        "/c".into(),
        "%RUNNER_BATCH_COMMAND_LINE%".into(),
    ];
    Ok(())
}

#[cfg(windows)]
fn windows_batch_command_line<'a>(
    program: &str,
    args: impl IntoIterator<Item = &'a str>,
) -> crate::error::Result<String> {
    use crate::error::Error;
    if program.contains(['"', '\0', '\r', '\n']) || program.ends_with('\\') {
        return Err(Error::msg("invalid Windows batch script path"));
    }
    let mut line = format!("\"{program}\"");
    for arg in args {
        if arg.contains(['\0', '\r', '\n']) {
            return Err(Error::msg(
                "Windows batch arguments cannot contain NUL, CR or LF",
            ));
        }
        line.push(' ');
        // Keep std's allowlist: without an outer quote pair, bare cmd metacharacters execute.
        let quote = arg.is_empty()
            || arg.ends_with('\\')
            || arg.chars().any(|ch| {
                (ch.is_ascii() && !(ch.is_ascii_alphanumeric() || r"#$*+-./:?@\_".contains(ch)))
                    || ch.is_control()
            });
        if quote {
            line.push('"');
        }
        let mut backslashes = 0;
        for ch in arg.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else {
                if ch == '"' {
                    line.extend(std::iter::repeat_n('\\', backslashes));
                    line.push('"');
                }
                backslashes = 0;
            }
            line.push(ch);
        }
        if quote {
            line.extend(std::iter::repeat_n('\\', backslashes));
            line.push('"');
        }
    }
    Ok(line)
}

/// Tool dirs we always include on the spawned process's PATH, even
/// when the shell-PATH resolver failed/timed out. Covers the most
/// common locations users install agent CLIs into. `~/`-prefixed
/// entries are expanded against the caller-provided HOME at compose
/// time.
#[cfg(unix)]
const FALLBACK_CLI_DIRS: &[&str] = &[
    "~/.local/bin",
    "~/.opencode/bin",
    "~/.pi/agent/bin",
    "~/.grok/bin",
    "~/.cargo/bin",
    "~/.npm-global/bin",
    "~/.local/share/mise/shims",
    "~/.asdf/shims",
    "~/.volta/bin",
    "~/.bun/bin",
    "~/.deno/bin",
    "~/Library/pnpm",
    "~/.local/share/fnm/aliases/default/bin",
];

#[cfg(unix)]
const FALLBACK_SYSTEM_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];

/// Compose the launched agent's PATH. Order:
///
/// 1. `shim_dir` (mission only — per-(mission, slot) `runner`
///    shim that injects mission-bus env vars).
/// 2. `bundled_bin_dir` (every Runner-spawned session — the bundled
///    `runner` CLI from the app that launched it).
/// 3. `shell_path` (best-effort login-shell PATH from
///    `shell_path::resolve_login_shell_env`, possibly None).
/// 4. Fallback CLI dirs (`~/.local/bin` etc.). Always included so
///    spawn correctness doesn't depend on the shell resolver
///    succeeding before a fixed timer.
/// 5. Process PATH (the launchd-stripped default on a Finder
///    launch; contains `/usr/bin`, `/bin` etc.).
///
/// Duplicate entries (e.g. shell PATH already includes
/// `/opt/homebrew/bin`) are collapsed to first-occurrence so the
/// resulting PATH stays compact.
pub fn compose_path(
    shim_dir: Option<&Path>,
    bundled_bin_dir: Option<&Path>,
    shell_path: Option<&str>,
    home: Option<&Path>,
    process_path: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push = |part: String| {
        if !part.is_empty() && !parts.iter().any(|p| p == &part) {
            parts.push(part);
        }
    };

    if let Some(shim) = shim_dir {
        push(shim.display().to_string());
    }
    if let Some(bin) = bundled_bin_dir {
        push(bin.display().to_string());
    }
    if let Some(sp) = shell_path {
        for entry in std::env::split_paths(sp) {
            push(entry.to_string_lossy().into_owned());
        }
    }
    for fallback in fallback_cli_dirs(home) {
        push(fallback);
    }
    if let Some(pp) = process_path {
        for entry in std::env::split_paths(pp) {
            push(entry.to_string_lossy().into_owned());
        }
    }

    // The old Unix join treated literal colons in supplied directories as PATH separators.
    #[cfg(unix)]
    let parts = parts.iter().flat_map(std::env::split_paths);
    std::env::join_paths(parts)
        .expect("PATH entries must not contain the platform separator")
        .to_string_lossy()
        .into_owned()
}

#[cfg(windows)]
fn fallback_cli_dirs(home: Option<&Path>) -> Vec<String> {
    windows_cli_dirs(
        home,
        std::env::var_os("LOCALAPPDATA").as_deref().map(Path::new),
        std::env::var_os("APPDATA").as_deref().map(Path::new),
    )
}

#[cfg(any(windows, test))]
fn windows_cli_dirs(
    home: Option<&Path>,
    local: Option<&Path>,
    roaming: Option<&Path>,
) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut add = |base: Option<&Path>, paths: &[&str]| {
        if let Some(base) = base.filter(|base| base.is_absolute()) {
            dirs.extend(paths.iter().map(|dir| base.join(dir).display().to_string()));
        }
    };
    add(
        home,
        &[r".local\bin", r".pi\agent\bin", r".grok\bin", r".cargo\bin"],
    );
    add(
        local,
        &[
            r"Programs\OpenAI\Codex\bin",
            r"agy\bin",
            r"Microsoft\WinGet\Links",
            "cursor-agent",
        ],
    );
    add(roaming, &["npm"]);
    dirs
}

#[cfg(unix)]
fn fallback_cli_dirs(home: Option<&Path>) -> Vec<String> {
    let mut dirs = FALLBACK_CLI_DIRS
        .iter()
        .map(|p| expand_home(p, home))
        .collect::<Vec<_>>();
    dirs.extend(nvm_node_bin_dirs(home));
    dirs.extend(FALLBACK_SYSTEM_DIRS.iter().map(|p| expand_home(p, home)));
    dirs
}

#[cfg(unix)]
fn nvm_node_bin_dirs(home: Option<&Path>) -> Vec<String> {
    let Some(versions_dir) = home.map(|home| home.join(".nvm/versions/node")) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(versions_dir) else {
        return Vec::new();
    };
    let mut versions = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let bin = entry.path().join("bin");
            bin.is_dir().then(|| {
                (
                    node_version_key(&entry.file_name().to_string_lossy()),
                    bin.display().to_string(),
                )
            })
        })
        .collect::<Vec<_>>();
    versions.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    versions.into_iter().map(|(_, path)| path).collect()
}

#[cfg(unix)]
fn node_version_key(version: &str) -> Vec<u64> {
    version
        .trim_start_matches('v')
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// Expand a leading `~/` against the caller's HOME. Non-tilde paths
/// pass through unchanged. We intentionally don't shell out for
/// expansion — keeping it pure makes the function trivially
/// testable.
#[cfg(unix)]
fn expand_home(path: &str, home: Option<&Path>) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(h) = home {
            return h.join(rest).display().to_string();
        }
    }
    if path == "~" {
        if let Some(h) = home {
            return h.display().to_string();
        }
    }
    path.to_string()
}

/// Env var names users must not set on a role row. These are
/// owned by the launcher itself; letting a role env entry shadow
/// them defeats the deterministic-spawn guarantees the launcher is
/// designed to provide. Currently a one-element list — `PATH` —
/// because that's the only one wiring the GUI-launch fix from
/// issue #65 hangs off; widen the list (e.g. `LD_LIBRARY_PATH`,
/// `DYLD_*`) only when a concrete need arises.
pub const RESERVED_ENV_NAMES: &[&str] = &["PATH"];

/// True if `s` is a name we ban roles from setting via their
/// env map. See `RESERVED_ENV_NAMES`.
pub fn is_reserved_env_name(s: &str) -> bool {
    RESERVED_ENV_NAMES.contains(&s)
}

/// True if `s` is a POSIX shell identifier suitable for `export
/// <name>=…`. Rules: first char is `[A-Za-z_]`, every subsequent
/// char is `[A-Za-z0-9_]`, length ≥ 1. Bash and zsh agree on this
/// shape. Platform process APIs can reject malformed names, while
/// names outside this shape cannot be referenced as ordinary variables
/// by shells the agent launches. Validate at every layer that touches
/// user-supplied env: the role-edit form on persist and the runtime
/// spawn path both reject a bad name, so legacy or directly constructed
/// rows fail clearly before the child process is spawned.
pub fn is_valid_env_name(s: &str) -> bool {
    let mut chars = s.chars();
    let first = match chars.next() {
        Some(c) => c,
        None => return false,
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Single-quote a string for safe inclusion in a bash command. Uses
/// the standard `'…'` form with internal `'` rendered as `'\''`
/// (close-quote, escaped quote, re-open). Works for any Unix shell
/// the launcher might run under.
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_batch_builder_matches_proven_cmd_expansion() {
        assert_eq!(
            windows_batch_command_line(r"C:\tools\agent.cmd", ["word", "two words", "80%", "say \"hi\"", "", "tail\\"]).unwrap(),
            "\"C:\\tools\\agent.cmd\" word \"two words\" \"80%\" \"say \"\"hi\"\"\" \"\" \"tail\\\\\""
        );
        assert_eq!(
            windows_batch_command_line("agent.bat", ["x\\\"y"]).unwrap(),
            "\"agent.bat\" \"x\\\\\"\"y\""
        );
        for arg in ["a\rb", "a\nb", "a\0b"] {
            assert!(windows_batch_command_line("agent.cmd", [arg]).is_err());
        }
        for program in ["bad\".cmd", "bad\\", "bad\0.cmd"] {
            assert!(windows_batch_command_line(program, []).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_batch_adapter_preserves_non_batch_commands() {
        let mut command = portable_pty::CommandBuilder::new("agent.exe");
        command.args(["two words", "80%", "a\nb"]);
        let original = command.clone();
        adapt_windows_batch_command(&mut command).unwrap();
        assert_eq!(command, original);
        assert!(is_windows_batch("agent.CmD"));
        assert!(is_windows_batch("agent.BAT"));
        let mut command = portable_pty::CommandBuilder::new("agent.CmD");
        command.env("ComSpec", r"C:\Windows\System32\cmd.exe");
        adapt_windows_batch_command(&mut command).unwrap();
        assert_eq!(
            command.get_argv(),
            &vec![
                std::ffi::OsString::from(r"C:\Windows\System32\cmd.exe"),
                "/e:ON".into(),
                "/v:OFF".into(),
                "/d".into(),
                "/c".into(),
                "%RUNNER_BATCH_COMMAND_LINE%".into()
            ]
        );
        assert_eq!(
            command.get_env("RUNNER_BATCH_COMMAND_LINE").unwrap(),
            "set \"RUNNER_BATCH_COMMAND_LINE=\" & \"agent.CmD\""
        );
    }
    use std::path::PathBuf;

    #[test]
    fn shell_quote_round_trips_through_bash() {
        for input in [
            "simple",
            "with spaces",
            "with 'single' quotes",
            "double \"quotes\" too",
            "$ENV_LIKE",
            "; rm -rf /",
            "tab\there",
            "newline\nhere",
            "",
        ] {
            // We can't actually exec bash in the unit test, but we
            // can sanity-check the quote shape: starts with `'`,
            // ends with `'`, internal `'` becomes `'\''`.
            let q = shell_quote(input);
            assert!(q.starts_with('\''), "quote = {q}");
            assert!(q.ends_with('\''), "quote = {q}");
            // Round-trip the escape: replace the `'\''` re-open
            // sequence back to a literal quote and strip the
            // outer quotes.
            let inner = &q[1..q.len() - 1];
            let unescaped = inner.replace("'\\''", "'");
            assert_eq!(unescaped, input, "quote = {q}");
        }
    }

    #[test]
    fn compose_path_direct_chat_puts_the_spawning_apps_cli_first() {
        let bundled = PathBuf::from("/data/runner/bin");
        let path = compose_path(
            None,
            Some(&bundled),
            Some(
                &std::env::join_paths(["/opt/homebrew/bin", "/usr/local/bin"])
                    .unwrap()
                    .to_string_lossy(),
            ),
            Some(Path::new("/Users/test")),
            Some(
                &std::env::join_paths(["/usr/bin", "/bin"])
                    .unwrap()
                    .to_string_lossy(),
            ),
        );
        assert!(!path.contains("/data/shims/build/bin"), "path = {path}");
        let parts: Vec<_> = std::env::split_paths(&path).collect();
        assert_eq!(parts[0], bundled);
        assert!(parts.contains(&PathBuf::from("/opt/homebrew/bin")));
    }

    #[test]
    fn compose_path_mission_includes_shim_and_bundled_first() {
        let shim = PathBuf::from("/data/shims/build/bin");
        let bundled = PathBuf::from("/data/runner/bin");
        let path = compose_path(
            Some(&shim),
            Some(&bundled),
            Some("/opt/homebrew/bin"),
            Some(Path::new("/Users/test")),
            Some(
                &std::env::join_paths(["/usr/bin", "/bin"])
                    .unwrap()
                    .to_string_lossy(),
            ),
        );
        let parts: Vec<_> = std::env::split_paths(&path).collect();
        let shim_idx = parts
            .iter()
            .position(|p| p == Path::new("/data/shims/build/bin"))
            .unwrap();
        let bundled_idx = parts
            .iter()
            .position(|p| p == Path::new("/data/runner/bin"))
            .unwrap();
        let homebrew_idx = parts
            .iter()
            .position(|p| p == Path::new("/opt/homebrew/bin"))
            .unwrap();
        assert!(
            shim_idx < bundled_idx,
            "shim must precede bundled bin: {path}"
        );
        assert!(
            bundled_idx < homebrew_idx,
            "bundled bin must precede shell PATH: {path}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn compose_path_includes_fallback_cli_dirs() {
        // Even with shell_path = None (resolver failed), the
        // fallback dirs are present.
        let path = compose_path(None, None, None, Some(Path::new("/h")), Some("/usr/bin"));
        for d in [
            "/h/.local/bin",
            "/h/.pi/agent/bin",
            "/h/.grok/bin",
            "/h/.cargo/bin",
            "/h/.npm-global/bin",
            "/h/.local/share/mise/shims",
            "/h/.asdf/shims",
            "/h/.volta/bin",
            "/h/.bun/bin",
            "/h/.deno/bin",
            "/h/Library/pnpm",
            "/h/.local/share/fnm/aliases/default/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
        ] {
            assert!(path.contains(d), "fallback {d} missing from {path}");
        }
    }

    #[test]
    fn windows_fallbacks_use_native_installer_locations() {
        let home = std::env::temp_dir();
        let local = home.join("Local");
        let roaming = home.join("Roaming");
        let dirs = windows_cli_dirs(Some(&home), Some(&local), Some(&roaming));
        for path in [
            home.join(r".local\bin"),
            home.join(r".pi\agent\bin"),
            home.join(r".grok\bin"),
            local.join(r"Programs\OpenAI\Codex\bin"),
            local.join(r"agy\bin"),
            local.join(r"Microsoft\WinGet\Links"),
            local.join("cursor-agent"),
            roaming.join("npm"),
        ] {
            assert!(dirs.contains(&path.display().to_string()), "{path:?}");
        }
        assert!(dirs.iter().all(|dir| !dir.contains("Library")
            && !dir.contains("homebrew")
            && !dir.contains("/usr/local")));
    }

    #[cfg(unix)]
    #[test]
    fn expand_home_handles_tilde_and_passthrough() {
        let h = Path::new("/Users/jason");
        assert_eq!(
            expand_home("~/.cargo/bin", Some(h)),
            "/Users/jason/.cargo/bin"
        );
        assert_eq!(expand_home("~", Some(h)), "/Users/jason");
        assert_eq!(expand_home("/abs/path", Some(h)), "/abs/path");
        // No HOME → tilde stays literal (compose_path will treat
        // it as just another absolute-ish entry; harmless).
        assert_eq!(expand_home("~/.cargo/bin", None), "~/.cargo/bin");
    }

    #[cfg(unix)]
    #[test]
    fn compose_path_keeps_shell_entries_before_seed_and_orders_nvm_newest_first() {
        let home = tempfile::tempdir().unwrap();
        for version in ["v9.9.9", "v20.12.1", "v18.20.0"] {
            std::fs::create_dir_all(
                home.path()
                    .join(".nvm/versions/node")
                    .join(version)
                    .join("bin"),
            )
            .unwrap();
        }
        let path = compose_path(
            None,
            None,
            Some(
                &std::env::join_paths(["/shell/bin", "/opt/homebrew/bin"])
                    .unwrap()
                    .to_string_lossy(),
            ),
            Some(home.path()),
            Some("/usr/bin"),
        );
        let parts = std::env::split_paths(&path).collect::<Vec<_>>();
        assert_eq!(parts[0], Path::new("/shell/bin"));
        assert_eq!(
            parts
                .iter()
                .filter(|entry| entry.as_path() == Path::new("/opt/homebrew/bin"))
                .count(),
            1
        );
        let nvm = parts
            .iter()
            .filter(|entry| {
                entry
                    .to_string_lossy()
                    .replace('\\', "/")
                    .contains(".nvm/versions/node")
            })
            .map(|entry| entry.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(nvm[0].contains("v20.12.1"), "{nvm:?}");
        assert!(nvm[1].contains("v18.20.0"), "{nvm:?}");
        assert!(nvm[2].contains("v9.9.9"), "{nvm:?}");
    }

    #[test]
    fn compose_path_dedupes_repeats() {
        // shell_path already includes /opt/homebrew/bin; fallbacks
        // include it again. Compose should keep first occurrence
        // only.
        let path = compose_path(
            None,
            None,
            Some(
                &std::env::join_paths(["/opt/homebrew/bin", "/usr/local/bin"])
                    .unwrap()
                    .to_string_lossy(),
            ),
            Some(Path::new("/h")),
            Some("/usr/bin"),
        );
        let parts: Vec<_> = std::env::split_paths(&path).collect();
        let homebrew_count = parts
            .iter()
            .filter(|p| p.as_path() == Path::new("/opt/homebrew/bin"))
            .count();
        let local_count = parts
            .iter()
            .filter(|p| p.as_path() == Path::new("/usr/local/bin"))
            .count();
        assert_eq!(homebrew_count, 1, "homebrew bin should appear once: {path}");
        assert_eq!(local_count, 1, "local bin should appear once: {path}");
    }

    #[test]
    fn compose_path_keeps_refreshed_entries_before_deduped_process_path() {
        let refreshed = std::env::join_paths(["/machine", "/shared", "/user"]).unwrap();
        let process = std::env::join_paths(["/machine", "/shared", "/launch"]).unwrap();
        let path = compose_path(None, None, refreshed.to_str(), None, process.to_str());
        let parts = std::env::split_paths(&path).collect::<Vec<_>>();
        for entry in ["/machine", "/shared"] {
            assert_eq!(
                parts
                    .iter()
                    .filter(|part| part.as_path() == Path::new(entry))
                    .count(),
                1,
                "{entry} should appear once: {path}"
            );
        }
        let machine = parts
            .iter()
            .position(|part| part.as_path() == Path::new("/machine"))
            .unwrap();
        let user = parts
            .iter()
            .position(|part| part.as_path() == Path::new("/user"))
            .unwrap();
        let launch = parts
            .iter()
            .position(|part| part.as_path() == Path::new("/launch"))
            .unwrap();
        assert!(machine < user && user < launch, "path = {path}");
    }

    #[cfg(unix)]
    #[test]
    fn compose_path_keeps_literal_colons_as_unix_path_separators() {
        let path = compose_path(Some(Path::new("/shim:directory")), None, None, None, None);
        assert!(path.starts_with("/shim:directory:"));
    }

    #[cfg(windows)]
    #[test]
    fn compose_path_keeps_drive_letters_and_quoted_directories() {
        let shell_path = std::env::join_paths([r"C:\Tools", r"D:\Tools;extra"]).unwrap();
        let path = compose_path(
            Some(Path::new(r"C:\Runner\shim")),
            None,
            Some(shell_path.to_str().unwrap()),
            None,
            None,
        );
        let parts = std::env::split_paths(&path).take(3).collect::<Vec<_>>();
        assert_eq!(
            parts,
            [
                Path::new(r"C:\Runner\shim"),
                Path::new(r"C:\Tools"),
                Path::new(r"D:\Tools;extra")
            ]
        );
    }

    #[test]
    fn compose_path_omits_empty_segments() {
        // Empty shell_path / process_path values shouldn't produce
        // a `::` segment.
        let path = compose_path(None, None, Some(""), Some(Path::new("/h")), Some(""));
        assert!(
            std::env::split_paths(&path).all(|part| !part.as_os_str().is_empty()),
            "path = {path}"
        );
    }

    #[test]
    fn is_valid_env_name_accepts_posix_identifiers() {
        for ok in ["FOO", "foo", "_under", "FOO_BAR", "X1", "_1", "F00"] {
            assert!(is_valid_env_name(ok), "{ok:?} should be valid");
        }
    }

    #[test]
    fn is_valid_env_name_rejects_bad_shapes() {
        for bad in [
            "",         // empty
            "1FOO",     // starts with digit
            "FOO-BAR",  // hyphen — bash export error
            "FOO BAR",  // space
            "FOO=x",    // assignment-shape
            "FOO;rm",   // shell metachar — script-injection vector
            "FOO\nBAR", // newline
            "FOO.BAR",  // period
            "FOO/BAR",  // slash
            "ünicode",  // non-ASCII
        ] {
            assert!(!is_valid_env_name(bad), "{bad:?} should be invalid");
        }
    }

    #[test]
    fn is_reserved_env_name_covers_path() {
        assert!(is_reserved_env_name("PATH"));
        // Case-sensitive: a lowercase `path` would just be a
        // weird user var, not the launcher's PATH.
        assert!(!is_reserved_env_name("path"));
        assert!(!is_reserved_env_name("FOO"));
        assert!(!is_reserved_env_name(""));
    }

    #[test]
    fn parse_windows_node_shim_accepts_npm_pnpm_and_yarn_templates() {
        let dir = Path::new(r"C:\Users\Alice 测试\AppData\Roaming\npm");

        // Real npm cmd-shim template (matches host pi.cmd) with safe Node flags and spaces/non-ASCII.
        let npm = "\u{feff}@ECHO off\r\n\
            GOTO start\r\n\
            :find_dp0\r\n\
            SET dp0=%~dp0\r\n\
            EXIT /b\r\n\
            :start\r\n\
            SETLOCAL\r\n\
            CALL :find_dp0\r\n\
            \r\n\
            IF EXIST \"%dp0%\\node.exe\" (\r\n\
              SET \"_prog=%dp0%\\node.exe\"\r\n\
            ) ELSE (\r\n\
              SET \"_prog=node\"\r\n\
              SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
            )\r\n\
            \r\n\
            endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\" --no-warnings --max-old-space-size=4096 \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        let parsed = parse_windows_cmd_shim(npm, dir).expect("npm cmd-shim");
        assert_eq!(
            parsed,
            WindowsCmdShim {
                program: "node".into(),
                prefix_args: vec![
                    "--no-warnings".into(),
                    "--max-old-space-size=4096".into(),
                    r"C:\Users\Alice 测试\AppData\Roaming\npm\node_modules\@openai\codex\bin\codex.js".into(),
                ],
                node_path_prefix: None,
            }
        );

        // Real @pnpm/cmd-shim template with NODE_PATH, %~dp0, and %% escape.
        let pnpm = "@SETLOCAL\r\n\
            @IF NOT DEFINED NODE_PATH (\r\n\
              @SET \"NODE_PATH=%~dp0\\50%% off\\.pnpm\\node_modules\"\r\n\
            ) ELSE (\r\n\
              @SET \"NODE_PATH=%~dp0\\50%% off\\.pnpm\\node_modules;%NODE_PATH%\"\r\n\
            )\r\n\
            @IF EXIST \"%~dp0\\node.exe\" (\r\n\
              \"%~dp0\\node.exe\" --no-warnings \"%~dp0\\..\\@openai\\codex\\bin\\codex.js\" %*\r\n\
            ) ELSE (\r\n\
              @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
              node --no-warnings \"%~dp0\\..\\@openai\\codex\\bin\\codex.js\" %*\r\n\
            )\r\n";
        let parsed = parse_windows_cmd_shim(pnpm, dir).expect("pnpm cmd-shim with NODE_PATH");
        assert_eq!(
            parsed,
            WindowsCmdShim {
                program: "node".into(),
                prefix_args: vec![
                    "--no-warnings".into(),
                    r"C:\Users\Alice 测试\AppData\Roaming\npm\..\@openai\codex\bin\codex.js".into(),
                ],
                node_path_prefix: Some(
                    r"C:\Users\Alice 测试\AppData\Roaming\npm\50% off\.pnpm\node_modules".into()
                ),
            }
        );

        // Verbatim pnpm v12.25.1 global shim (absolute semicolon-separated NODE_PATH + %~dp0).
        let pnpm_v12 = "@SETLOCAL\r\n\
            @IF NOT DEFINED NODE_PATH (\r\n\
              @SET \"NODE_PATH=C:\\pnpm\\v11\\pkg\\node_modules;C:\\pnpm\\v11\\.pnpm\\node_modules\"\r\n\
            ) ELSE (\r\n\
              @SET \"NODE_PATH=C:\\pnpm\\v11\\pkg\\node_modules;C:\\pnpm\\v11\\.pnpm\\node_modules;%NODE_PATH%\"\r\n\
            )\r\n\
            @IF EXIST \"%~dp0\\node.exe\" (\r\n\
              \"%~dp0\\node.exe\"  \"%~dp0\\..\\global\\v11\\node_modules\\sample-cli\\cli.js\" %*\r\n\
            ) ELSE (\r\n\
              @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
              node  \"%~dp0\\..\\global\\v11\\node_modules\\sample-cli\\cli.js\" %*\r\n\
            )\r\n";
        let parsed = parse_windows_cmd_shim(pnpm_v12, dir).expect("real pnpm v12.25.1 shim");
        assert_eq!(
            parsed,
            WindowsCmdShim {
                program: "node".into(),
                prefix_args: vec![
                    r"C:\Users\Alice 测试\AppData\Roaming\npm\..\global\v11\node_modules\sample-cli\cli.js".into(),
                ],
                node_path_prefix: Some(
                    r"C:\pnpm\v11\pkg\node_modules;C:\pnpm\v11\.pnpm\node_modules".into()
                ),
            }
        );

        // Classic yarn / corepack / pnpm without NODE_PATH (SETLOCAL inside ELSE).
        let yarn = ":: generated by yarn\r\n\
            REM comment line\r\n\
            @IF EXIST \"%~dp0\\node.exe\" (\r\n\
              \"%~dp0\\node.exe\"  \"%~dp0node_modules\\pkg\\cli.js\" %*\r\n\
            ) ELSE (\r\n\
              @SETLOCAL\r\n\
              @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
              node  \"%~dp0node_modules\\pkg\\cli.js\" %*\r\n\
            )\r\n";
        let parsed = parse_windows_cmd_shim(yarn, dir).expect("yarn cmd-shim");
        assert_eq!(
            parsed.prefix_args,
            vec![r"C:\Users\Alice 测试\AppData\Roaming\npm\node_modules\pkg\cli.js".to_owned()]
        );
        assert_eq!(parsed.node_path_prefix, None);
        assert_eq!(parsed.program, "node");

        // Standalone SET "NODE_PATH=..." + direct sibling node.exe launch.
        let direct = "@ECHO off\r\n\
            SET \"NODE_PATH=%~dp0\\vendor;%NODE_PATH%\"\r\n\
            \"%~dp0\\node.exe\" \"%~dp0\\cli.js\" %*\r\n";
        let parsed = parse_windows_cmd_shim(direct, dir).expect("direct sibling node shim");
        assert_eq!(
            parsed.node_path_prefix.as_deref(),
            Some(r"C:\Users\Alice 测试\AppData\Roaming\npm\vendor")
        );
        assert_eq!(parsed.program, "node.exe");
    }

    #[test]
    fn parse_windows_cmd_shim_accepts_native_exe_templates() {
        let dir = Path::new(r"C:\tools\bin");
        let npm = "@ECHO off\r\n\
            GOTO start\r\n\
            :find_dp0\r\n\
            SET dp0=%~dp0\r\n\
            EXIT /b\r\n\
            :start\r\n\
            SETLOCAL\r\n\
            CALL :find_dp0\r\n";
        let opencode =
            format!("{npm}\"%dp0%\\node_modules\\@opencode\\cli\\bin\\opencode.exe\"   %*\r\n");
        let parsed = parse_windows_cmd_shim(&opencode, dir).expect("npm native cmd-shim");
        assert_eq!(
            parsed,
            WindowsCmdShim {
                program: r"C:\tools\bin\node_modules\@opencode\cli\bin\opencode.exe".into(),
                prefix_args: vec![],
                node_path_prefix: None,
            }
        );

        let npm_endlocal = format!(
            "{npm}endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \
             \"%~dp0\\Program Files\\agent.EXE\"  --quiet --mode=cli\t%*\r\n"
        );
        let parsed = parse_windows_cmd_shim(&npm_endlocal, dir).expect("npm ENDLOCAL");
        assert_eq!(parsed.program, r"C:\tools\bin\Program Files\agent.EXE");
        assert_eq!(parsed.prefix_args, ["--quiet", "--mode=cli"]);

        let pnpm = "@SETLOCAL\r\n\
            @IF NOT DEFINED NODE_PATH (\r\n\
            @SET \"NODE_PATH=%~dp0\\pkg\\node_modules\"\r\n\
            ) ELSE (\r\n\
            @SET \"NODE_PATH=%~dp0\\pkg\\node_modules;%NODE_PATH%\"\r\n\
            )\r\n\
            @\"%~dp0\\..\\pkg\\bin\\agent.exe\"   %*\r\n";
        let parsed = parse_windows_cmd_shim(pnpm, dir).expect("pnpm native cmd-shim");
        assert_eq!(parsed.program, r"C:\tools\bin\..\pkg\bin\agent.exe");
        assert!(parsed.prefix_args.is_empty());
        assert_eq!(
            parsed.node_path_prefix.as_deref(),
            Some(r"C:\tools\bin\pkg\node_modules")
        );

        for contents in [
            r#"@"%~dp0\vendor\agent.exe"   %*"#,
            r#""%~dp0vendor\agent.exe" %*"#,
        ] {
            let parsed = parse_windows_cmd_shim(contents, dir).expect("Yarn or direct native shim");
            assert_eq!(parsed.program, r"C:\tools\bin\vendor\agent.exe");
            assert!(parsed.prefix_args.is_empty());
            assert!(parsed.node_path_prefix.is_none());
        }
    }

    #[test]
    fn parse_windows_cmd_shim_rejects_unrecognized_and_unsafe_native_shims() {
        let dir = Path::new(r"C:\tools\bin");
        for case in [
            r#""%~dp0\agent.bat" %*"#,
            r#""%~dp0\agent.cmd" %*"#,
            r#""%~dp0\agent.js" %*"#,
            r#""%~dp0\agent.ps1" %*"#,
            r#""%~dp0\agent" %*"#,
            r#""agent.exe" %*"#,
            r#""%dp0%\agent.exe" %*"#,
            r#"%~dp0\agent.exe %*"#,
            r#""%~dp0\agent.exe"%*"#,
            r#""%~dp0\agent.exe"--quiet %*"#,
            r#""%~dp0\agent.exe" %* & echo done"#,
            r#""%~dp0\agent.exe" | exit %*"#,
            r#""%~dp0\agent.exe" >file %*"#,
            r#""%~dp0\agent.exe" --quiet^ %*"#,
            r#""%~dp0\agent.exe" --quiet=%ENV% %*"#,
            r#""%~dp0\%ENV%\agent.exe" %*"#,
            r#""%ENV%\agent.exe" %*"#,
            r#""%~dp0\agent.exe:stream.exe" %*"#,
            "REM comment & echo extra\r\n\"%~dp0\\agent.exe\" %*",
            "REM continuation^\r\n\"%~dp0\\agent.exe\" %*",
            "SET FOO=bar\r\n\"%~dp0\\agent.exe\" %*",
            "\"%~dp0\\agent.exe\" %*\r\necho extra",
            "GOTO start\r\n:find_dp0\r\nEXIT /b\r\nSET dp0=%~dp0\r\n\
                :start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\agent.exe\" %*",
        ] {
            assert!(parse_windows_cmd_shim(case, dir).is_none(), "{case}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn resolve_windows_cmd_shim_requires_an_existing_native_exe_file() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("agent.cmd");
        let target = dir.path().join(";Agent.EXE");
        std::fs::write(&shim, r#""%~dp0\;Agent.EXE" %*"#).unwrap();
        let command = shim.to_str().unwrap();

        assert!(resolve_windows_cmd_shim(command, None, "").is_none());
        std::fs::create_dir(&target).unwrap();
        assert!(resolve_windows_cmd_shim(command, None, "").is_none());
        std::fs::remove_dir(&target).unwrap();
        std::fs::write(&target, "").unwrap();
        let parsed = resolve_windows_cmd_shim(command, None, "").expect("native .exe target");
        assert_eq!(Path::new(&parsed.program), target);
    }

    #[test]
    fn parse_windows_node_shim_rejects_unrecognized_and_unsafe_shims() {
        let dir = Path::new(r"C:\tools\bin");
        let cases = [
            // Early exit / reordered control flow that never reaches launch
            "@ECHO OFF\r\nEXIT /B\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            "@ECHO OFF\r\n:start\r\nGOTO start\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            // Unquoted script or unquoted sibling node.exe (splits in paths with spaces)
            "@ECHO off\r\nnode %~dp0cli.js %*\r\n",
            "@ECHO off\r\n\"%~dp0\\node.exe\" %~dp0\\cli.js %*\r\n",
            "@ECHO off\r\n%~dp0\\node.exe \"%~dp0\\cli.js\" %*\r\n",
            // %dp0% without the ordered npm SET dp0=%~dp0 header
            "@ECHO off\r\nnode \"%dp0%\\cli.js\" %*\r\n",
            "@IF EXIST \"%dp0%\\node.exe\" (\r\n  \"%~dp0\\node.exe\" \"%~dp0\\cli.js\" %*\r\n) ELSE (\r\n  node \"%~dp0\\cli.js\" %*\r\n)\r\n",
            // Custom batch command
            "@ECHO off\r\necho hello\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            // Extra unrelated env var
            "@SETLOCAL\r\n@SET \"FOO=bar\"\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            // pnpm prependToPath mutating PATH
            "@SETLOCAL\r\n@SET \"PATH=C:\\extra;%PATH%\"\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            // Dynamic npm.cmd with FOR /F
            "@ECHO OFF\r\nSETLOCAL\r\nFOR /F \"delims=\" %%F IN ('node x.js') DO SET X=%%F\r\nnode \"%X%\" %*\r\n",
            // Missing %*
            "@ECHO off\r\nnode \"%~dp0\\cli.js\"\r\n",
            // Extra args after script before %*
            "@ECHO off\r\nnode \"%~dp0\\cli.js\" --extra %*\r\n",
            // Command chained after %*
            "@ECHO off\r\nnode \"%~dp0\\cli.js\" %* & echo done\r\n",
            // Trailing line after launch
            "@ECHO off\r\nnode \"%~dp0\\cli.js\" %*\r\necho after\r\n",
            // Unknown %VAR% expansion in script
            "@ECHO off\r\nnode \"%APPDATA%\\cli.js\" %*\r\n",
            // Unknown %VAR% expansion in NODE_PATH
            "@SETLOCAL\r\n@SET \"NODE_PATH=%CUSTOM%\\nm\"\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            // Non-Node cmd-shim (python)
            "@ECHO off\r\nIF EXIST \"%dp0%\\python.exe\" (\r\n  SET \"_prog=%dp0%\\python.exe\"\r\n) ELSE (\r\n  SET \"_prog=python\"\r\n)\r\n\"%_prog%\" \"%dp0%\\cli.py\" %*\r\n",
            // Non-Node direct binary
            "@ECHO off\r\npython \"%~dp0\\cli.py\" %*\r\n",
            // Unsafe Node flags
            "@ECHO off\r\nnode --flag=%ENV% \"%~dp0\\cli.js\" %*\r\n",
            "@ECHO off\r\nnode -- \"%~dp0\\cli.js\" %*\r\n",
            "@ECHO off\r\nnode -r preload.js \"%~dp0\\cli.js\" %*\r\n",
            // Mismatched IF/ELSE branches
            "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\" \"%~dp0\\a.js\" %*\r\n) ELSE (\r\n  node \"%~dp0\\b.js\" %*\r\n)\r\n",
            // Mismatched NODE_PATH IF/ELSE branches
            "@IF NOT DEFINED NODE_PATH (\r\n  @SET \"NODE_PATH=C:\\a\"\r\n) ELSE (\r\n  @SET \"NODE_PATH=C:\\b;%NODE_PATH%\"\r\n)\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            // Appending to or overwriting NODE_PATH instead of prepending fails closed
            "@SETLOCAL\r\n@SET \"NODE_PATH=%NODE_PATH%;C:\\tail\"\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            "@SETLOCAL\r\n@SET \"NODE_PATH=C:\\override\"\r\nnode \"%~dp0\\cli.js\" %*\r\n",
            // Uninitialized %_prog%
            "@ECHO off\r\n\"%_prog%\" \"%dp0%\\cli.js\" %*\r\n",
            // Unclosed IF block
            "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\" \"%~dp0\\cli.js\" %*\r\n",
        ];
        for (idx, shim) in cases.iter().enumerate() {
            assert!(
                parse_windows_cmd_shim(shim, dir).is_none(),
                "case {idx} should fail closed:\n{shim}"
            );
        }

        // Removing only the quotes around %_prog% in a canonical npm cmd-shim must fail closed
        // because an unquoted %_prog% splits at spaces in shim_dir (e.g. C:\Program Files\Node).
        let npm_unquoted_prog = "@ECHO off\r\n\
            GOTO start\r\n\
            :find_dp0\r\n\
            SET dp0=%~dp0\r\n\
            EXIT /b\r\n\
            :start\r\n\
            SETLOCAL\r\n\
            CALL :find_dp0\r\n\
            \r\n\
            IF EXIST \"%dp0%\\node.exe\" (\r\n\
              SET \"_prog=%dp0%\\node.exe\"\r\n\
            ) ELSE (\r\n\
              SET \"_prog=node\"\r\n\
              SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
            )\r\n\
            \r\n\
            endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & %_prog% \"%dp0%\\node_modules\\pkg\\cli.js\" %*\r\n";
        assert!(
            parse_windows_cmd_shim(npm_unquoted_prog, Path::new(r"C:\Program Files\Node"))
                .is_none(),
            "unquoted %_prog% in npm cmd-shim must fail closed"
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolve_windows_node_shim_verifies_script_and_node_existence() {
        let dir = tempfile::tempdir().unwrap();
        let shim_path = dir.path().join("codex.cmd");
        let script_dir = dir.path().join("node_modules").join("codex");
        std::fs::create_dir_all(&script_dir).unwrap();
        let script = script_dir.join("cli.js");
        let content = "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\" --no-warnings \"%~dp0\\node_modules\\codex\\cli.js\" %*\r\n) ELSE (\r\n  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n  node --no-warnings \"%~dp0\\node_modules\\codex\\cli.js\" %*\r\n)\r\n";
        std::fs::write(&shim_path, content).unwrap();

        let path_dir = tempfile::tempdir().unwrap();
        let path_node = path_dir.path().join("node.exe");
        std::fs::write(&path_node, b"").unwrap();
        let composed_path = path_dir.path().to_string_lossy().into_owned();

        // Nonexistent target script fails closed even when node.exe exists.
        let shim_str = shim_path.to_str().unwrap();
        assert!(resolve_windows_cmd_shim(shim_str, None, &composed_path).is_none());

        // Creating the target script resolves via PATH node.exe.
        std::fs::write(&script, "console.log('ok');\n").unwrap();
        let resolved = resolve_windows_cmd_shim(shim_str, None, &composed_path).expect("PATH node");
        assert!(
            resolved
                .program
                .eq_ignore_ascii_case(&path_node.to_string_lossy()),
            "got {}, expected {}",
            resolved.program,
            path_node.display()
        );
        assert_eq!(
            resolved.prefix_args,
            vec![
                "--no-warnings".to_owned(),
                script.to_string_lossy().into_owned()
            ]
        );

        // Missing node.exe everywhere fails closed.
        assert!(resolve_windows_cmd_shim(shim_str, None, "").is_none());

        // Sibling node.exe wins over PATH node.exe.
        let sibling_node = dir.path().join("node.exe");
        std::fs::write(&sibling_node, b"").unwrap();
        let resolved =
            resolve_windows_cmd_shim(shim_str, None, &composed_path).expect("sibling node");
        assert_eq!(Path::new(&resolved.program), sibling_node);

        // Windows: PATH directory with only node.cmd (no node.exe) fails closed.
        #[cfg(windows)]
        {
            std::fs::remove_file(&sibling_node).unwrap();
            let cmd_only = tempfile::tempdir().unwrap();
            std::fs::write(cmd_only.path().join("node.cmd"), "@echo off\r\n").unwrap();
            assert!(
                resolve_windows_cmd_shim(shim_str, None, &cmd_only.path().to_string_lossy())
                    .is_none()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn resolve_windows_node_shim_respects_cwd_over_path_collision() {
        let cwd_dir = tempfile::tempdir().unwrap();
        let path_dir = tempfile::tempdir().unwrap();
        std::fs::write(path_dir.path().join("node.exe"), b"").unwrap();
        let path_script = path_dir.path().join("path-cli.js");
        std::fs::write(&path_script, "console.log('path');\n").unwrap();
        let path_shim = "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\" \"%~dp0\\path-cli.js\" %*\r\n) ELSE (\r\n  node \"%~dp0\\path-cli.js\" %*\r\n)\r\n";
        std::fs::write(path_dir.path().join("agent.cmd"), path_shim).unwrap();
        let path_env = path_dir.path().to_string_lossy().into_owned();

        // Custom wrapper in cwd shadows recognized shim on PATH: must fail closed (None).
        let cwd_shim = cwd_dir.path().join("agent.cmd");
        std::fs::write(&cwd_shim, "@echo off\r\necho custom\r\n").unwrap();
        assert!(resolve_windows_cmd_shim("agent.cmd", Some(cwd_dir.path()), &path_env).is_none());

        // Recognized shim in cwd unwraps to cwd's script rather than PATH's script.
        let local_script = cwd_dir.path().join("local-cli.js");
        std::fs::write(&local_script, "console.log('local');\n").unwrap();
        let local_shim = "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\" \"%~dp0\\local-cli.js\" %*\r\n) ELSE (\r\n  node \"%~dp0\\local-cli.js\" %*\r\n)\r\n";
        std::fs::write(&cwd_shim, local_shim).unwrap();
        let unwrapped = resolve_windows_cmd_shim("agent.cmd", Some(cwd_dir.path()), &path_env)
            .expect("cwd shim unwraps");
        assert_eq!(
            unwrapped.prefix_args,
            vec![local_script.to_string_lossy().into_owned()]
        );

        // Removing cwd shim falls back to PATH shim.
        std::fs::remove_file(&cwd_shim).unwrap();
        let unwrapped = resolve_windows_cmd_shim("agent.cmd", Some(cwd_dir.path()), &path_env)
            .expect("PATH shim unwraps");
        assert_eq!(
            unwrapped.prefix_args,
            vec![path_script.to_string_lossy().into_owned()]
        );
    }

    #[test]
    fn merge_windows_node_path_prepends_and_folds_case() {
        let mut env = BTreeMap::new();
        merge_windows_node_path(&mut env, r"C:\pnpm\nm", None);
        assert_eq!(
            env.get("NODE_PATH").map(String::as_str),
            Some(r"C:\pnpm\nm")
        );

        let mut env = BTreeMap::new();
        merge_windows_node_path(&mut env, r"C:\pnpm\nm", Some(r"C:\inherited"));
        assert_eq!(
            env.get("NODE_PATH").map(String::as_str),
            Some(r"C:\pnpm\nm;C:\inherited")
        );

        let mut env = BTreeMap::from([
            ("NODE_PATH".into(), r"C:\upper".into()),
            ("node_path".into(), r"C:\lower".into()),
        ]);
        merge_windows_node_path(&mut env, r"C:\pnpm\nm", Some(r"C:\inherited"));
        assert!(!env.contains_key("node_path"));
        assert_eq!(
            env.get("NODE_PATH").map(String::as_str),
            Some(r"C:\pnpm\nm;C:\lower")
        );

        // Explicit empty NODE_PATH in env does not inherit process NODE_PATH.
        let mut env = BTreeMap::from([("NODE_PATH".into(), String::new())]);
        merge_windows_node_path(&mut env, r"C:\pnpm\nm", Some(r"C:\inherited"));
        assert_eq!(
            env.get("NODE_PATH").map(String::as_str),
            Some(r"C:\pnpm\nm")
        );
    }

    #[test]
    fn windows_argv_quote_utf16_len_matches_portable_pty_rules() {
        let quoted_len = |arg: &str| windows_command_line_utf16_len(arg, []) - 1;
        assert_eq!(quoted_len(""), 2); // ""
        assert_eq!(quoted_len("codex"), 5); // codex
        assert_eq!(quoted_len(r"C:\a\b"), 6); // unquoted backslashes
        assert_eq!(quoted_len("hello world"), 13); // "hello world"
        assert_eq!(quoted_len("line1\nline2"), 13); // "line1\nline2"
        assert_eq!(quoted_len(r"a b\"), 7); // "a b\\"
        assert_eq!(quoted_len("a\"b"), 6); // "a\"b"
        assert_eq!(quoted_len("a\\\"b"), 8); // "a\\\"b"
        assert_eq!(quoted_len("😀"), 2); // surrogate pair = 2 UTF-16 units
        assert_eq!(quoted_len("a 😀"), 6); // "a 😀" = 2 + 1 + 1 + 2

        let cmd_len = windows_command_line_utf16_len(
            r"C:\Program Files\nodejs\node.exe",
            [r"C:\tools\codex.js", "hello\nworld"],
        );
        // `"C:\Program Files\nodejs\node.exe"` (34) + ` ` (1) + `C:\tools\codex.js` (17)
        // + ` ` (1) + `"hello\nworld"` (13) + NUL (1) = 67
        assert_eq!(cmd_len, 67);

        let exact = "x".repeat(WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT - 6);
        assert_eq!(
            windows_command_line_utf16_len("node", [exact.as_str()]),
            WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT
        );
        let over = "x".repeat(WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT - 5);
        assert!(
            windows_command_line_utf16_len("node", [over.as_str()])
                > WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT
        );
    }
}

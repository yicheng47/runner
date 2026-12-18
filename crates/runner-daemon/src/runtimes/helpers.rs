use super::*;
use std::io::Write;
use std::path::{Path, PathBuf};

pub use runner_core::protocol::runtime_metadata::Permissions;

pub(super) fn is_uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok()
}
pub use runner_core::protocol::runtime_metadata::strings;
pub(super) fn trim_some(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}
pub(super) fn first_turn_body(body: Option<&str>) -> Option<&str> {
    let body = body.filter(|s| !s.trim().is_empty())?;
    debug_assert!(body.len() <= FIRST_TURN_ARGV_MAX_BYTES,
        "first-turn argv body exceeds {FIRST_TURN_ARGV_MAX_BYTES} bytes (got {}) — persistence-layer validation should have caught this", body.len());
    (body.len() <= FIRST_TURN_ARGV_MAX_BYTES).then_some(body)
}
pub(super) fn positional_first_turn(body: Option<&str>) -> Vec<String> {
    first_turn_body(body)
        .map(|body| vec![body.into()])
        .unwrap_or_default()
}
pub(super) fn prefixed_first_turn(prefix: &str, body: Option<&str>) -> Vec<String> {
    first_turn_body(body)
        .map(|body| strings(&[prefix, body]))
        .unwrap_or_default()
}
pub(super) fn add_dir(dir: Option<&Path>) -> Vec<String> {
    dir.map(|dir| vec!["--add-dir".into(), dir.to_string_lossy().into_owned()])
        .unwrap_or_default()
}
pub(super) fn model_reasoning_args(model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    let model = trim_some(model);
    let effort = trim_some(effort);
    let mut out = Vec::new();
    if let Some(m) = model {
        out.push("--model".into());
        out.push(m.to_string());
    }
    if let Some(e) = effort {
        // No dedicated flag; reuse the config-override path.
        // Lowercase: codex's TOML enum is case-sensitive
        // (rejects "High" with "unknown variant").
        out.push("-c".into());
        out.push(format!("model_reasoning_effort={}", e.to_ascii_lowercase()));
    }
    out
}
pub(super) fn subcommand_resume(prior_key: Option<&str>) -> ResumePlan {
    match prior_key {
        Some(k) if is_uuid(k) => ResumePlan {
            // `codex resume <uuid>` is a subcommand prefix. The caller
            // places these args ahead of any user-supplied args.
            args: vec!["resume".into(), k.to_string()],
            prepend: true,
            assigned_key: Some(k.to_string()),
            resuming: true,
        },
        _ => ResumePlan::fresh(),
    }
}
pub(super) fn assigned_resume(prior_key: Option<&str>, prepend: bool) -> ResumePlan {
    let prior_key = prior_key.filter(|key| is_uuid(key));
    let id = prior_key
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    ResumePlan {
        args: vec!["--session-id".into(), id.clone()],
        prepend,
        assigned_key: Some(id),
        resuming: prior_key.is_some(),
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static CONVERSATION_HOME: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_conversation_home<T>(home: &Path, run: impl FnOnce() -> T) -> T {
    let prior = CONVERSATION_HOME.with_borrow_mut(|value| value.replace(home.to_owned()));
    let result = run();
    CONVERSATION_HOME.with_borrow_mut(|value| *value = prior);
    result
}

/// The fake home `with_conversation_home` installed, for adapters that edit
/// an agent's own config at spawn and must stay out of the real one in tests.
#[cfg(test)]
pub(crate) fn test_home() -> Option<PathBuf> {
    CONVERSATION_HOME.with_borrow(|home| home.clone())
}

/// `~/<agent_dir>`, under the fake home in tests.
pub(super) fn agent_home(agent_dir: &str) -> Option<PathBuf> {
    #[cfg(test)]
    let home = test_home();
    #[cfg(not(test))]
    let home = runner_core::app_paths::home_dir();
    home.map(|home| home.join(agent_dir))
}

/// Check for a conversation under an agent's config `folder`, using that CLI's
/// project-directory encoder.
pub(super) fn conversation_file_exists(
    folder: Option<&Path>,
    cwd: Option<&str>,
    uuid: &str,
    encode_project_dir: fn(&str) -> String,
) -> bool {
    // `cfg(test)` short-circuits the filesystem check so unit tests
    // for the resume flow don't have to fake out the agent project
    // directory. The encoders are exercised directly below.
    #[cfg(test)]
    if test_home().is_none() {
        return true;
    }
    // No cwd → claude-code falls back to the parent's, which we can't
    // reproduce here. Be permissive: let `--resume` try and surface its
    // own error rather than masking it.
    let (Some(folder), Some(cwd)) = (folder, cwd) else {
        return true;
    };
    conversation_file_exists_at(folder, cwd, uuid, encode_project_dir)
}

pub(super) fn conversation_file_exists_at(
    folder: &Path,
    cwd: &str,
    uuid: &str,
    encode_project_dir: fn(&str) -> String,
) -> bool {
    let projects = folder.join("projects");
    let exists = |cwd: &str| {
        projects
            .join(encode_project_dir(cwd))
            .join(format!("{uuid}.jsonl"))
            .exists()
    };
    exists(cwd)
        || std::fs::canonicalize(cwd).ok().is_some_and(|canonical| {
            #[cfg(windows)]
            let canonical = ordinary_windows_path(&canonical);
            exists(&canonical.to_string_lossy())
        })
}

#[cfg(windows)]
pub(crate) fn ordinary_windows_path(path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path.to_path_buf();
    };
    let root = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:", char::from(drive))),
        Prefix::VerbatimUNC(server, share) => PathBuf::from(r"\\").join(server).join(share),
        _ => return path.to_path_buf(),
    };
    root.join(components.as_path())
}

pub(crate) fn is_broad_trust_root(cwd: &Path, home: Option<&Path>) -> bool {
    if cwd.parent().is_none() {
        return true;
    }
    home.is_some_and(|home| cwd == home || std::fs::canonicalize(home).ok().as_deref() == Some(cwd))
}

pub(crate) fn resolve_project_trust_root(cwd: &Path) -> crate::error::Result<PathBuf> {
    resolve_project_trust_root_with_wsl(cwd, None)
}

/// Resolves the host-accessible repository / linked-worktree main root for
/// folder-trust seeding. When `wsl` is `Some((distro, automount_root))`,
/// leading-`/` Linux `gitdir:` and backlink paths inside `.git` files are
/// mapped through `linux_to_host_path` rather than treated as relative Windows
/// paths (#988).
pub(crate) fn resolve_project_trust_root_with_wsl(
    cwd: &Path,
    wsl: Option<(&str, &str)>,
) -> crate::error::Result<PathBuf> {
    let cwd = std::fs::canonicalize(cwd)
        .map_err(|e| crate::error::Error::msg(format!("realpath {}: {e}", cwd.display())))?;
    for ancestor in cwd.ancestors() {
        let git_marker = ancestor.join(".git");
        if git_marker.is_dir() {
            return Ok(ancestor.to_path_buf());
        }
        if git_marker.is_file() {
            return Ok(resolve_worktree_main_root_with_wsl(ancestor, wsl)
                .unwrap_or_else(|| ancestor.to_path_buf()));
        }
    }
    Ok(cwd)
}

/// Resolves a `gitdir:` or backlink entry against `base_dir`, translating
/// leading-`/` Linux absolute paths when inspecting a WSL2 checkout from Windows.
pub(crate) fn resolve_gitdir_entry(
    base_dir: &Path,
    raw_entry: &str,
    wsl: Option<(&str, &str)>,
) -> PathBuf {
    if let Some((distro, automount_root)) = wsl {
        if raw_entry.starts_with('/') {
            return PathBuf::from(runner_core::wsl_paths::linux_to_host_path(
                distro,
                raw_entry,
                automount_root,
            ));
        }
    }
    let entry = Path::new(raw_entry);
    if entry.is_absolute() {
        entry.to_path_buf()
    } else {
        base_dir.join(entry)
    }
}

fn resolve_worktree_main_root_with_wsl(cwd: &Path, wsl: Option<(&str, &str)>) -> Option<PathBuf> {
    let git_file = cwd.join(".git");
    let git_dir_reference = std::fs::read_to_string(&git_file).ok()?;
    let git_dir_path = git_dir_reference.trim().strip_prefix("gitdir:")?.trim();
    if git_dir_path.is_empty() {
        return None;
    }
    let git_dir = resolve_gitdir_entry(cwd, git_dir_path, wsl);
    let worktrees_dir = git_dir.parent()?;
    if worktrees_dir.file_name()? != "worktrees" {
        return None;
    }

    let backlink_reference = std::fs::read_to_string(git_dir.join("gitdir")).ok()?;
    let backlink_path = backlink_reference.trim();
    if backlink_path.is_empty() {
        return None;
    }
    let backlink = resolve_gitdir_entry(&git_dir, backlink_path, wsl);
    let canonical_backlink = std::fs::canonicalize(backlink).ok()?;
    let canonical_git_file = std::fs::canonicalize(&git_file).ok()?;
    if canonical_backlink != canonical_git_file {
        return None;
    }

    let main_root = worktrees_dir.parent()?.parent()?;
    std::fs::canonicalize(main_root).ok()
}

pub(crate) fn is_broad_wsl_trust_root(
    linux_root: &str,
    linux_home: Option<&str>,
    automount_root: &str,
) -> bool {
    let trimmed = linux_root.trim_end_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    if linux_home.is_some_and(|home| trimmed == home.trim_end_matches('/')) {
        return true;
    }
    let normalized_mount = runner_core::wsl_paths::normalize_automount_root(automount_root);
    if normalized_mount != "/" && trimmed == normalized_mount {
        return true;
    }
    // Reject mounted Windows drive roots (e.g. `/mnt/c` or `/c` -> `C:\`),
    // matching native Windows `is_broad_trust_root`.
    if let Some(win) = runner_core::wsl_paths::linux_automount_to_windows(trimmed, automount_root) {
        let bytes = win.as_bytes();
        if bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return true;
        }
    }
    false
}

pub(crate) fn resolve_config_write_path(config_path: &Path) -> crate::error::Result<PathBuf> {
    match std::fs::symlink_metadata(config_path) {
        Ok(metadata) if metadata.file_type().is_symlink() => std::fs::canonicalize(config_path)
            .map_err(|e| {
                crate::error::Error::msg(format!("realpath {}: {e}", config_path.display()))
            }),
        Ok(_) => Ok(config_path.to_path_buf()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(config_path.to_path_buf()),
        Err(e) => Err(crate::error::Error::msg(format!(
            "metadata {}: {e}",
            config_path.display()
        ))),
    }
}

pub(crate) fn write_config_atomically(path: &Path, contents: &[u8]) -> crate::error::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        crate::error::Error::msg(format!("config path has no parent: {}", path.display()))
    })?;
    std::fs::create_dir_all(parent)
        .map_err(|e| crate::error::Error::msg(format!("mkdir {}: {e}", parent.display())))?;
    let permissions = std::fs::metadata(path)
        .ok()
        .map(|metadata| metadata.permissions());
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| {
        crate::error::Error::msg(format!("create temp file in {}: {e}", parent.display()))
    })?;
    if let Some(permissions) = permissions {
        temp.as_file().set_permissions(permissions).map_err(|e| {
            crate::error::Error::msg(format!("set temp permissions for {}: {e}", path.display()))
        })?;
    }
    temp.write_all(contents).map_err(|e| {
        crate::error::Error::msg(format!("write temp config for {}: {e}", path.display()))
    })?;
    temp.as_file().sync_all().map_err(|e| {
        crate::error::Error::msg(format!("sync temp config for {}: {e}", path.display()))
    })?;
    temp.persist(path).map_err(|e| {
        crate::error::Error::msg(format!("persist {}: {}", path.display(), e.error))
    })?;
    Ok(())
}

pub(super) fn trust_cwd<'a>(
    session_id: &str,
    runtime: Runtime,
    cwd: Option<&'a Path>,
) -> Option<&'a Path> {
    if cwd.is_none() {
        log::debug!(
            "skipping {:?} project trust seed without cwd: session={session_id}",
            Some(runtime)
        );
    }
    cwd
}

pub(super) fn hook_executable(app_data_dir: &Path) -> PathBuf {
    app_data_dir
        .join("bin")
        .join(runner_core::cli_install::AGENT_DEST_BIN_NAME)
}

pub(super) fn hook_env(
    app_data_dir: &Path,
    session_id: &str,
) -> std::collections::BTreeMap<String, String> {
    use runner_core::protocol::hook;
    std::collections::BTreeMap::from([
        (hook::SESSION_ENV.into(), session_id.into()),
        (
            hook::GENERATION_ENV.into(),
            uuid::Uuid::new_v4().to_string(),
        ),
        (
            hook::EXECUTABLE_ENV.into(),
            hook_executable(app_data_dir).to_string_lossy().into_owned(),
        ),
    ])
}

/// The reporter bounds its own delivery to `hook::DEADLINE`, so this only
/// covers starting it: on Windows a shell plus `runner.exe` can pass 2 s.
pub(super) const HOOK_TIMEOUT_SECS: u64 = 10;

pub(super) fn hook_report_command_for_target(
    app_data_dir: &Path,
    runtime: Runtime,
    event: &str,
    target: Option<&RuntimeTargetContext>,
) -> String {
    if let Some(exe) = target
        .filter(|t| t.is_wsl())
        .and_then(|t| t.target_runner_exe.as_deref())
    {
        return format!(
            "{} hook report --runtime {} --event {event} 2>/dev/null || :",
            crate::session::launch::shell_quote(exe),
            runtime.key()
        );
    }
    hook_report_command(app_data_dir, runtime, event, false)
}

pub(super) fn hook_report_command(
    app_data_dir: &Path,
    runtime: Runtime,
    event: &str,
    powershell: bool,
) -> String {
    let executable = hook_executable(app_data_dir)
        .to_string_lossy()
        .replace('\\', "/");
    if powershell {
        format!(
            "try{{& '{}' hook report --runtime {} --event '{event}'}}catch{{}};exit 0",
            executable.replace('\'', "''"),
            runtime.key()
        )
    } else {
        format!(
            "{} hook report --runtime {} --event {event} 2>/dev/null || :",
            crate::session::launch::shell_quote(&executable),
            runtime.key()
        )
    }
}

pub(super) fn config_home(env_name: Option<&str>, relative: &str) -> Option<PathBuf> {
    #[cfg(test)]
    use crate::golden::{config_home as home_dir, config_var_os as var_os};
    #[cfg(not(test))]
    use {runner_core::app_paths::home_dir, std::env::var_os};
    env_name
        .and_then(var_os)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(relative)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_root_rejects_home_and_filesystem_root() {
        let temp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(temp.path()).unwrap();
        let root = home.ancestors().last().unwrap();
        assert!(is_broad_trust_root(root, None));
        assert!(is_broad_trust_root(&home, Some(temp.path())));
        assert!(!is_broad_trust_root(&home.join("project"), Some(&home)));
        assert!(!is_broad_trust_root(&home, None));
    }
}

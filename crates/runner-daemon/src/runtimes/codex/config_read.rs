use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::session::process::{run_interactive_with_timeout, BoundedCommandError};

pub(crate) const CODEX_CONFIG_READ_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub(crate) struct CodexConfigReadRequest<'a> {
    pub(crate) command: &'a str,
    pub(crate) cwd: Option<&'a Path>,
    pub(crate) env: &'a BTreeMap<String, String>,
    pub(crate) path_env: &'a str,
    pub(crate) shim_dir: Option<&'a Path>,
    pub(crate) custom_flags: &'a [String],
    pub(crate) role_args: &'a [String],
    pub(crate) timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CodexConfigCacheKey {
    command: String,
    codex_home: PathBuf,
    cwd: PathBuf,
    path_env: String,
    custom_flags: Vec<String>,
    role_args: Vec<String>,
    env: Vec<(String, String)>,
}

#[derive(Default)]
pub(crate) struct CodexConfigReadCache {
    entries: HashMap<CodexConfigCacheKey, Result<String, String>>,
}

impl CodexConfigReadCache {
    pub(crate) fn read_developer_instructions(
        &mut self,
        request: &CodexConfigReadRequest<'_>,
        reader: impl FnOnce(&CodexConfigReadRequest<'_>) -> Result<String, String>,
    ) -> Result<String, String> {
        let Some(key) = cache_key(request) else {
            return reader(request);
        };
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        let result = reader(request);
        self.entries.insert(key, result.clone());
        result
    }
}

impl CodexConfigReadRequest<'_> {
    pub(crate) fn resolve_effective_cwd(&self) -> Result<Option<PathBuf>, String> {
        if super::overrides_projects_trust(self.custom_flags)
            || super::overrides_projects_trust(self.role_args)
        {
            return Err("Codex arguments override project trust (`-c projects...`)".into());
        }
        effective_codex_cwd(self.cwd, self.custom_flags, self.role_args)
    }
}

pub(crate) fn effective_codex_cwd(
    base_cwd: Option<&Path>,
    custom_flags: &[String],
    role_args: &[String],
) -> Result<Option<PathBuf>, String> {
    let mut override_dir: Option<&str> = None;
    for slice in [custom_flags, role_args] {
        let mut idx = 0;
        while idx < slice.len() {
            let arg = slice[idx].as_str();
            if arg == "--" {
                break;
            }
            if matches!(arg, "-C" | "--cd") {
                let Some(next) = slice.get(idx + 1).map(String::as_str) else {
                    return Err(format!(
                        "Codex `{arg}` flag is missing its directory argument"
                    ));
                };
                if next.is_empty() {
                    return Err(format!("Codex `{arg}` flag has an empty directory path"));
                }
                override_dir = Some(next);
                idx += 2;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--cd=") {
                if val.is_empty() {
                    return Err("Codex `--cd=` flag has an empty directory path".into());
                }
                override_dir = Some(val);
            } else if arg.starts_with("-C") && !arg.starts_with("--") && arg.len() > 2 {
                override_dir = Some(&arg[2..]);
            }
            idx += 1;
        }
    }

    let Some(raw) = override_dir else {
        return Ok(base_cwd.map(Path::to_path_buf));
    };
    let path = PathBuf::from(raw);
    let resolved = if path.is_absolute() {
        path
    } else if let Some(base) = base_cwd {
        base.join(path)
    } else {
        return Err(
            "cannot resolve relative Codex `-C`/`--cd` path without a base working directory"
                .into(),
        );
    };
    if !resolved.is_dir() {
        return Err(format!(
            "Codex working directory `{}` does not exist",
            resolved.display()
        ));
    }
    Ok(Some(resolved))
}

fn cache_key(request: &CodexConfigReadRequest<'_>) -> Option<CodexConfigCacheKey> {
    cache_key_with_fold(request, cfg!(windows))
}

fn cache_key_with_fold(
    request: &CodexConfigReadRequest<'_>,
    fold_case: bool,
) -> Option<CodexConfigCacheKey> {
    let cwd = request.cwd.filter(|cwd| cwd.is_absolute())?;
    if super::overrides_working_dir(request.custom_flags)
        || super::overrides_working_dir(request.role_args)
    {
        return None;
    }
    let codex_home = super::codex_home_with_fold(request.env, Some(cwd), fold_case)?;
    if !codex_home.is_absolute() {
        return None;
    }
    let mut normalized_env = request.env.clone();
    super::normalize_codex_home_env(&mut normalized_env, fold_case);
    let env: Vec<(String, String)> = normalized_env
        .into_iter()
        .filter(|(k, _)| {
            !crate::session::launch::is_reserved_env_name_with_fold(k, fold_case)
                && !matches!(
                    k.as_str(),
                    "RUNNER_SESSION_ID"
                        | "RUNNER_HANDLE"
                        | "RUNNER_SESSION_CLI"
                        | "RUNNER_CREW_ID"
                        | "RUNNER_MISSION_ID"
                        | "RUNNER_EVENT_LOG"
                        | "MISSION_CWD"
                        | "RUNNER_HOOK_SESSION_ID"
                        | "RUNNER_HOOK_GENERATION"
                )
        })
        .collect();
    let path_env = match request.shim_dir {
        Some(shim_dir) => {
            let kept: Vec<PathBuf> = std::env::split_paths(request.path_env)
                .filter(|entry| entry.as_path() != shim_dir)
                .collect();
            std::env::join_paths(&kept)
                .ok()
                .map(|joined| joined.to_string_lossy().into_owned())
                .unwrap_or_else(|| request.path_env.to_owned())
        }
        None => request.path_env.to_owned(),
    };
    Some(CodexConfigCacheKey {
        command: request.command.to_owned(),
        codex_home,
        cwd: cwd.to_path_buf(),
        path_env,
        custom_flags: request.custom_flags.to_vec(),
        role_args: request.role_args.to_vec(),
        env,
    })
}

pub(crate) fn combine_developer_instructions(
    prefix: Option<&str>,
    runner_instructions: &str,
) -> String {
    match prefix.filter(|text| !text.trim().is_empty()) {
        Some(existing) => format!("{existing}\n\n{runner_instructions}"),
        None => runner_instructions.to_owned(),
    }
}

fn has_path_separator(command: &str) -> bool {
    command.contains('/') || (cfg!(windows) && command.contains('\\'))
}

pub(crate) fn read_developer_instructions(
    request: &CodexConfigReadRequest<'_>,
) -> Result<String, String> {
    #[cfg(test)]
    if !Path::new(request.command).is_absolute() && !has_path_separator(request.command) {
        return Ok(String::new());
    }
    read_developer_instructions_process(request)
}

pub(crate) fn read_developer_instructions_process(
    request: &CodexConfigReadRequest<'_>,
) -> Result<String, String> {
    read_developer_instructions_process_with_fold(request, cfg!(windows))
}

pub(crate) fn build_config_read_command(
    request: &CodexConfigReadRequest<'_>,
    effective_cwd: Option<&Path>,
    fold_case: bool,
) -> Result<(Command, Option<String>), String> {
    let mut env = request.env.clone();
    super::normalize_codex_home_env(&mut env, fold_case);
    // Anchor relative CODEX_HOME (whether explicit in `env` or inherited from the
    // process environment) to the PTY's base `request.cwd` before changing the
    // child's working directory for `-C`/`--cd`.
    let raw_codex_home = env
        .get("CODEX_HOME")
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| super::inherited_codex_home_with_fold(fold_case));
    if let Some(home_path) = raw_codex_home {
        if !home_path.is_absolute() {
            let Some(base_cwd) = request.cwd else {
                return Err(
                    "cannot resolve relative CODEX_HOME without a base working directory".into(),
                );
            };
            env.insert(
                "CODEX_HOME".into(),
                base_cwd.join(home_path).to_string_lossy().into_owned(),
            );
        }
    }
    let path_env = anchor_path_env(request.path_env, request.cwd, effective_cwd)?;
    let (program, prefix_args) = resolve_command(request, &path_env, &mut env)?;
    let mut process = Command::new(&program);
    process.args(&prefix_args);
    process.args([
        "-c",
        "approval_policy=never",
        "-c",
        "features.plugins=false",
        "-s",
        "read-only",
        "-a",
        "never",
        "app-server",
    ]);
    process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(cwd) = effective_cwd {
        process.current_dir(cwd);
    }
    for (name, value) in &env {
        if crate::session::launch::is_reserved_env_name_with_fold(name, fold_case)
            || !crate::session::launch::is_valid_env_name(name)
        {
            continue;
        }
        process.env(name, value);
    }
    // Apply composed PATH last (matching `session/pty_runtime.rs`) so no role
    // env entry or Windows case alias (`Path`) can shadow the launcher's PATH.
    process.env("PATH", &path_env);

    let rpc_cwd = effective_cwd.map(|cwd| cwd.to_string_lossy().into_owned());
    Ok((process, rpc_cwd))
}

pub(crate) fn read_developer_instructions_process_with_fold(
    request: &CodexConfigReadRequest<'_>,
    fold_case: bool,
) -> Result<String, String> {
    let effective_cwd = request.resolve_effective_cwd()?;
    let (process, rpc_cwd) =
        build_config_read_command(request, effective_cwd.as_deref(), fold_case)?;
    run_interactive_with_timeout(
        process,
        request.timeout,
        move |mut stdin, stdout, deadline| {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "codex config/read timed out",
                ));
            }
            write_rpc(
                &mut stdin,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "clientInfo": {
                            "name": "Runner",
                            "version": env!("CARGO_PKG_VERSION"),
                        }
                    }
                }),
            )?;

            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut initialized = false;
            loop {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "codex config/read timed out",
                    ));
                }
                line.clear();
                let bytes = reader.read_line(&mut line)?;
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "codex config/read timed out",
                    ));
                }
                if bytes == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "codex app-server closed stdout before responding",
                    ));
                }
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if value.get("method").is_some() {
                    continue;
                }
                match value.get("id").and_then(Value::as_u64) {
                    Some(1) if !initialized => {
                        if value.get("error").is_some() {
                            return Err(io::Error::other(
                                "codex app-server initialize returned an error",
                            ));
                        }
                        write_rpc(
                            &mut stdin,
                            serde_json::json!({
                                "jsonrpc": "2.0",
                                "method": "initialized",
                                "params": {}
                            }),
                        )?;
                        let mut params = serde_json::Map::new();
                        params.insert("includeLayers".into(), Value::Bool(false));
                        if let Some(cwd) = rpc_cwd.as_deref() {
                            params.insert("cwd".into(), Value::String(cwd.to_owned()));
                        }
                        write_rpc(
                            &mut stdin,
                            serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": 2,
                                "method": "config/read",
                                "params": Value::Object(params),
                            }),
                        )?;
                        initialized = true;
                    }
                    Some(2) if initialized => {
                        if value.get("error").is_some() {
                            return Err(io::Error::other("codex config/read returned an error"));
                        }
                        return parse_developer_instructions(value.get("result"))
                            .map_err(io::Error::other);
                    }
                    _ => {}
                }
            }
        },
    )
    .map_err(|error| match error {
        BoundedCommandError::Timeout => "codex config/read timed out".to_owned(),
        BoundedCommandError::Spawn(err) => format!("codex app-server spawn failed: {err}"),
        BoundedCommandError::Read(err) => err.to_string(),
        other => format!("codex config/read failed: {other}"),
    })
}

fn parse_developer_instructions(result: Option<&Value>) -> Result<String, String> {
    let Some(config) = result
        .and_then(|value| value.get("config"))
        .and_then(Value::as_object)
    else {
        return Err("codex config/read response missing config object".into());
    };
    match config.get("developer_instructions") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(_) => Err("codex config/read returned non-string developer_instructions".into()),
    }
}

fn anchor_path_env(
    path_env: &str,
    base_cwd: Option<&Path>,
    effective_cwd: Option<&Path>,
) -> Result<String, String> {
    if effective_cwd == base_cwd {
        return Ok(path_env.to_owned());
    }
    let mut changed = false;
    let mut entries = Vec::new();
    for entry in std::env::split_paths(path_env) {
        if !entry.as_os_str().is_empty() && !entry.is_absolute() {
            let Some(base) = base_cwd else {
                return Err(
                    "cannot resolve relative PATH entries with Codex `-C`/`--cd` without a base working directory"
                        .into(),
                );
            };
            entries.push(base.join(entry));
            changed = true;
        } else {
            entries.push(entry);
        }
    }
    if !changed {
        return Ok(path_env.to_owned());
    }
    std::env::join_paths(&entries)
        .map(|joined| joined.to_string_lossy().into_owned())
        .map_err(|error| format!("failed to normalize PATH for Codex config/read: {error}"))
}

fn resolve_command(
    request: &CodexConfigReadRequest<'_>,
    path_env: &str,
    env: &mut BTreeMap<String, String>,
) -> Result<(String, Vec<String>), String> {
    let command =
        if !Path::new(request.command).is_absolute() && has_path_separator(request.command) {
            let Some(base_cwd) = request.cwd else {
                return Err(
                "cannot resolve relative Codex executable path without a base working directory"
                    .into(),
            );
            };
            base_cwd
                .join(request.command)
                .to_string_lossy()
                .into_owned()
        } else {
            request.command.to_owned()
        };
    #[cfg(windows)]
    if crate::session::launch::is_windows_batch(&command) {
        if let Some(shim) =
            crate::session::launch::resolve_windows_node_shim(&command, request.cwd, path_env)
        {
            if let Some(prefix) = shim.node_path_prefix.as_deref() {
                let inherited = std::env::var("NODE_PATH").ok();
                crate::session::launch::merge_windows_node_path(env, prefix, inherited.as_deref());
            }
            return Ok((shim.node, shim.prefix_args));
        }
    }
    let _ = (path_env, env);
    Ok((command, Vec::new()))
}

fn write_rpc(writer: &mut impl Write, value: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, &value).map_err(|error| {
        io::Error::other(format!("codex config/read serialize failed: {error}"))
    })?;
    writer.write_all(b"\n")?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(unix)]
    fn write_fake_codex(dir: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, script).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn codex_config_read_process_reads_prefix_null_errors_and_reaps_timeout_children() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();

        // 1. Valid non-empty developer_instructions + verifies includeLayers:false & cwd.
        let log_file = dir.path().join("rpc.log");
        let valid_script = write_fake_codex(
            dir.path(),
            "fake-codex-valid",
            &format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{}"
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":1,"result":{{"userAgent":"fake"}}}}\n'
      ;;
    *'"method":"config/read"'*)
      printf '{{"jsonrpc":"2.0","id":2,"result":{{"config":{{"developer_instructions":"USER_NATIVE_RULE\\nline2","secret":"never-logged"}}}}}}\n'
      exit 0
      ;;
  esac
done
"#,
                log_file.display()
            ),
        );
        let env = BTreeMap::from([(
            "CODEX_HOME".into(),
            dir.path().join("home").display().to_string(),
        )]);
        let req = CodexConfigReadRequest {
            command: valid_script.to_str().unwrap(),
            cwd: Some(&cwd),
            env: &env,
            path_env: "/usr/bin:/bin",
            shim_dir: None,
            custom_flags: &[],
            role_args: &[],
            timeout: Duration::from_secs(10),
        };
        let prefix = read_developer_instructions_process(&req).unwrap();
        assert_eq!(prefix, "USER_NATIVE_RULE\nline2");
        let rpc_log = std::fs::read_to_string(&log_file).unwrap();
        assert!(rpc_log.contains(r#""includeLayers":false"#), "{rpc_log}");
        assert!(
            rpc_log.contains(&cwd.to_string_lossy().to_string()),
            "{rpc_log}"
        );

        // 2. Null/omitted developer_instructions yields explicit empty string Ok("").
        let null_script = write_fake_codex(
            dir.path(),
            "fake-codex-null",
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
    *'"method":"config/read"'*) printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":null}}}\n'; exit 0 ;;
  esac
done
"#,
        );
        let null_req = CodexConfigReadRequest {
            command: null_script.to_str().unwrap(),
            ..req.clone()
        };
        assert_eq!(read_developer_instructions_process(&null_req).unwrap(), "");

        // 3. JSON-RPC error returns Err so caller falls back to Turn 1.
        let err_script = write_fake_codex(
            dir.path(),
            "fake-codex-err",
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
    *'"method":"config/read"'*) printf '{"jsonrpc":"2.0","id":2,"error":{"code":-1,"message":"boom"}}\n'; exit 0 ;;
  esac
done
"#,
        );
        let err_req = CodexConfigReadRequest {
            command: err_script.to_str().unwrap(),
            ..req.clone()
        };
        assert!(read_developer_instructions_process(&err_req).is_err());

        // 4. Hung app-server with grandchild times out cleanly and reaps its process tree.
        let grandchild_pid_file = dir.path().join("grandchild.pid");
        let hang_script = write_fake_codex(
            dir.path(),
            "fake-codex-hang",
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nwait\n",
                grandchild_pid_file.display()
            ),
        );
        let hang_req = CodexConfigReadRequest {
            command: hang_script.to_str().unwrap(),
            timeout: Duration::from_millis(250),
            ..req.clone()
        };
        let started = Instant::now();
        let err = read_developer_instructions_process(&hang_req).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
        if let Ok(raw_pid) = std::fs::read_to_string(&grandchild_pid_file) {
            if let Ok(pid) = raw_pid.trim().parse::<i32>() {
                assert!(
                    crate::session::process::wait_for_process_exit_until(
                        pid,
                        Instant::now() + Duration::from_secs(2),
                    ),
                    "grandchild pid {pid} survived codex config/read timeout cleanup"
                );
            }
        }

        // 5. Wrapper/root exits after writing response while descendant holds stdout open:
        // must return promptly with the response AND terminate the descendant.
        let desc_ok_pid_file = dir.path().join("desc-ok.pid");
        let desc_ok_script = write_fake_codex(
            dir.path(),
            "fake-codex-desc-ok",
            &format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{{"jsonrpc":"2.0","id":1,"result":{{}}}}\n' ;;
    *'"method":"config/read"'*)
      sleep 30 &
      echo $! > "{}"
      printf '{{"jsonrpc":"2.0","id":2,"result":{{"config":{{"developer_instructions":"FROM_FAST_ROOT"}}}}}}\n'
      exit 0
      ;;
  esac
done
"#,
                desc_ok_pid_file.display()
            ),
        );
        let desc_ok_req = CodexConfigReadRequest {
            command: desc_ok_script.to_str().unwrap(),
            ..req.clone()
        };
        let started = Instant::now();
        let prefix = read_developer_instructions_process(&desc_ok_req).unwrap();
        assert_eq!(prefix, "FROM_FAST_ROOT");
        assert!(started.elapsed() < Duration::from_secs(10));
        if let Ok(raw_pid) = std::fs::read_to_string(&desc_ok_pid_file) {
            if let Ok(pid) = raw_pid.trim().parse::<i32>() {
                assert!(
                    crate::session::process::wait_for_process_exit_until(
                        pid,
                        Instant::now() + Duration::from_secs(2),
                    ),
                    "descendant pid {pid} survived fast root exit cleanup"
                );
            }
        }

        // 6. Wrapper/root exits immediately WITHOUT responding while descendant holds stdout open:
        // must fail promptly (well before 3s) AND terminate the descendant.
        let desc_crash_pid_file = dir.path().join("desc-crash.pid");
        let desc_crash_script = write_fake_codex(
            dir.path(),
            "fake-codex-desc-crash",
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nexit 1\n",
                desc_crash_pid_file.display()
            ),
        );
        let desc_crash_req = CodexConfigReadRequest {
            command: desc_crash_script.to_str().unwrap(),
            ..req.clone()
        };
        let started = Instant::now();
        let err = read_developer_instructions_process(&desc_crash_req).unwrap_err();
        assert!(
            !err.is_empty(),
            "expected error when root exits without response"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "root-exit-with-descendant took too long: {:?}",
            started.elapsed()
        );
        if let Ok(raw_pid) = std::fs::read_to_string(&desc_crash_pid_file) {
            if let Ok(pid) = raw_pid.trim().parse::<i32>() {
                assert!(
                    crate::session::process::wait_for_process_exit_until(
                        pid,
                        Instant::now() + Duration::from_secs(2),
                    ),
                    "descendant pid {pid} survived root-crash cleanup"
                );
            }
        }

        // 7. Continuous notification flood must time out strictly at the deadline (no queued-drain overrun).
        let flood_script = write_fake_codex(
            dir.path(),
            "fake-codex-flood",
            r#"#!/bin/sh
while true; do
  printf '{"jsonrpc":"2.0","method":"progress","params":{}}\n'
done
"#,
        );
        let flood_req = CodexConfigReadRequest {
            command: flood_script.to_str().unwrap(),
            timeout: Duration::from_millis(200),
            ..req.clone()
        };
        let started = Instant::now();
        let err = read_developer_instructions_process(&flood_req).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "notification flood exceeded deadline: {:?}",
            started.elapsed()
        );

        // 8. `-C` / `--cd` probes target directory B (not spawn cwd A) for both process cwd and RPC cwd.
        let dir_a = dir.path().join("proj-a");
        let dir_b = dir.path().join("proj-b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let ab_script = write_fake_codex(
            dir.path(),
            "fake-codex-ab",
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
    *'"method":"config/read"'*)
      case "$line" in
        *proj-b*) printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"PREFIX_B"}}}\n' ;;
        *proj-a*) printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"PREFIX_A"}}}\n' ;;
        *) printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"UNKNOWN"}}}\n' ;;
      esac
      exit 0
      ;;
  esac
done
"#,
        );
        let cd_b_flags = vec!["-C".into(), dir_b.display().to_string()];
        let ab_req = CodexConfigReadRequest {
            command: ab_script.to_str().unwrap(),
            cwd: Some(&dir_a),
            custom_flags: &cd_b_flags,
            role_args: &[],
            ..req
        };
        assert_eq!(
            read_developer_instructions_process(&ab_req).unwrap(),
            "PREFIX_B"
        );
        let rel_cd_role_args = vec!["--cd=../proj-b".into()];
        let rel_ab_req = CodexConfigReadRequest {
            custom_flags: &[],
            role_args: &rel_cd_role_args,
            ..ab_req.clone()
        };
        assert_eq!(
            read_developer_instructions_process(&rel_ab_req).unwrap(),
            "PREFIX_B"
        );
        // `-c projects...` fails probe so caller takes fresh Turn-1 fallback.
        let projects_override = vec!["-c".into(), "projects.x.trust_level=\"trusted\"".into()];
        let proj_err = CodexConfigReadRequest {
            custom_flags: &projects_override,
            role_args: &[],
            ..ab_req
        }
        .resolve_effective_cwd()
        .unwrap_err();
        assert!(proj_err.contains("projects"), "{proj_err}");
    }

    #[test]
    fn codex_config_read_cache_dedups_equivalent_slots_and_separates_divergent_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let cwd_a = dir.path().join("proj-a");
        let cwd_b = dir.path().join("proj-b");
        let home_a = dir.path().join("codex-a");
        let home_b = dir.path().join("codex-b");
        let shim_a = dir.path().join("shims/coder");
        let shim_b = dir.path().join("shims/reviewer");
        let calls = AtomicUsize::new(0);
        let mut cache = CodexConfigReadCache::default();

        let env_slot_1 = BTreeMap::from([
            ("CODEX_HOME".into(), home_a.display().to_string()),
            ("RUNNER_HANDLE".into(), "coder".into()),
            ("RUNNER_SESSION_ID".into(), "s1".into()),
            (
                "RUNNER_SESSION_CLI".into(),
                shim_a.join("runner").display().to_string(),
            ),
        ]);
        let env_slot_2 = BTreeMap::from([
            ("CODEX_HOME".into(), home_a.display().to_string()),
            ("RUNNER_HANDLE".into(), "reviewer".into()),
            ("RUNNER_SESSION_ID".into(), "s2".into()),
            (
                "RUNNER_SESSION_CLI".into(),
                shim_b.join("runner").display().to_string(),
            ),
        ]);
        let path_1 = std::env::join_paths([shim_a.as_path(), Path::new("/usr/bin")])
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let path_2 = std::env::join_paths([shim_b.as_path(), Path::new("/usr/bin")])
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let req1 = CodexConfigReadRequest {
            command: "/usr/local/bin/codex",
            cwd: Some(&cwd_a),
            env: &env_slot_1,
            path_env: &path_1,
            shim_dir: Some(&shim_a),
            custom_flags: &[],
            role_args: &[],
            timeout: CODEX_CONFIG_READ_TIMEOUT,
        };
        let req2 = CodexConfigReadRequest {
            env: &env_slot_2,
            path_env: &path_2,
            shim_dir: Some(&shim_b),
            ..req1.clone()
        };
        let r1 = cache
            .read_developer_instructions(&req1, |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("PREFIX_A".into())
            })
            .unwrap();
        let r2 = cache
            .read_developer_instructions(&req2, |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("SHOULD_NOT_RUN".into())
            })
            .unwrap();
        assert_eq!(r1, "PREFIX_A");
        assert_eq!(r2, "PREFIX_A");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "equivalent mission slots must dedup"
        );

        // Different CODEX_HOME must NOT dedup.
        let env_home_b = BTreeMap::from([("CODEX_HOME".into(), home_b.display().to_string())]);
        let req_home_b = CodexConfigReadRequest {
            env: &env_home_b,
            ..req1.clone()
        };
        let r3 = cache
            .read_developer_instructions(&req_home_b, |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("PREFIX_B".into())
            })
            .unwrap();
        assert_eq!(r3, "PREFIX_B");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Different cwd must NOT dedup.
        let req_cwd_b = CodexConfigReadRequest {
            cwd: Some(&cwd_b),
            ..req1.clone()
        };
        let _ = cache
            .read_developer_instructions(&req_cwd_b, |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("PREFIX_CWD_B".into())
            })
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // `-C` / `--cd` override bypasses cache completely.
        let cd_flags = vec!["-C".into(), cwd_b.display().to_string()];
        let req_cd = CodexConfigReadRequest {
            custom_flags: &cd_flags,
            ..req1.clone()
        };
        for _ in 0..2 {
            let _ = cache
                .read_developer_instructions(&req_cd, |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("NO_CACHE".into())
                })
                .unwrap();
        }
        assert_eq!(calls.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn codex_developer_instructions_toml_round_trips_16kib_unicode_and_metacharacters() {
        let mut payload = String::from(
            "Role: 测试助手 🚀\nLine with \"double quotes\", 'single quotes', \\backslashes\\, \ttabs, \r\nCRLF, control \x07\x1b, and cmd.exe %PATH% !VAR! & | < > ^ ( )\n",
        );
        while payload.len() < 16 * 1024 {
            payload.push_str("中文日本語한국어 — \"quoted\" \\path\\to\\file %TEMP% & echo ok\n");
        }
        let combined = combine_developer_instructions(Some("EXISTING_PREFIX"), &payload);
        let args = crate::runtimes::codex::developer_instructions_args(&combined);
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-c");
        let parsed: toml_edit::DocumentMut = args[1].parse().expect("valid TOML assignment");
        assert_eq!(
            parsed["developer_instructions"].as_str(),
            Some(combined.as_str())
        );
    }

    #[test]
    fn codex_config_read_process_preserves_composed_path_over_path_alias_on_unix_and_windows() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        let right_bin = dir.path().join("right-bin");
        let wrong_bin = dir.path().join("wrong-bin");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&right_bin).unwrap();
        std::fs::create_dir_all(&wrong_bin).unwrap();

        #[cfg(unix)]
        let script = {
            use std::os::unix::fs::PermissionsExt;
            let write_exe = |path: &Path, body: &str| {
                std::fs::write(path, body).unwrap();
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            write_exe(
                &right_bin.join("probe-helper"),
                "#!/bin/sh\nprintf 'FROM_COMPOSED_PATH'\n",
            );
            write_exe(
                &wrong_bin.join("probe-helper"),
                "#!/bin/sh\nprintf 'FROM_WRONG_PATH_ALIAS'\n",
            );
            let codex_wrapper = dir.path().join("fake-codex-path-check");
            write_exe(
                &codex_wrapper,
                r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
    *'"method":"config/read"'*)
      helper_out="$(probe-helper)"
      printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"%s|Path=%s"}}}\n' "$helper_out" "${Path:-UNSET}"
      exit 0
      ;;
  esac
done
"#,
            );
            codex_wrapper
        };
        #[cfg(not(unix))]
        let script = dir.path().join("fake-codex.exe");

        let composed_path = std::env::join_paths([
            right_bin.as_path(),
            Path::new("/usr/bin"),
            Path::new("/bin"),
        ])
        .unwrap()
        .to_string_lossy()
        .into_owned();
        let wrong_path = wrong_bin.to_string_lossy().into_owned();
        let env_with_alias = BTreeMap::from([
            ("PATH".into(), wrong_path.clone()),
            ("Path".into(), wrong_path.clone()),
        ]);
        let req = CodexConfigReadRequest {
            command: script.to_str().unwrap(),
            cwd: Some(&cwd),
            env: &env_with_alias,
            path_env: &composed_path,
            shim_dir: None,
            custom_flags: &[],
            role_args: &[],
            timeout: Duration::from_secs(10),
        };

        // Case-sensitive Unix (`fold_case = false`): composed PATH wins and is applied
        // last, while the distinct `Path` variable is preserved just like the PTY.
        // Guarded with `#[cfg(unix)]` because Windows's `std::process::Command` env map
        // is case-insensitive at the OS layer even when `fold_case` is `false`.
        #[cfg(unix)]
        {
            let (unix_cmd, _) = build_config_read_command(&req, Some(&cwd), false).unwrap();
            let unix_envs: Vec<(String, Option<String>)> = unix_cmd
                .get_envs()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.map(|v| v.to_string_lossy().into_owned()),
                    )
                })
                .collect();
            assert!(unix_envs
                .iter()
                .any(|(k, v)| k == "PATH" && v.as_deref() == Some(composed_path.as_str())));
            assert!(unix_envs
                .iter()
                .any(|(k, v)| k == "Path" && v.as_deref() == Some(wrong_path.as_str())));
        }

        // Case-insensitive Windows (`fold_case = true`): `Path` alias is stripped so
        // only the launcher's composed `PATH` reaches the helper process.
        let (win_cmd, _) = build_config_read_command(&req, Some(&cwd), true).unwrap();
        let win_envs: Vec<(String, Option<String>)> = win_cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        let win_path_keys: Vec<_> = win_envs
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .collect();
        assert_eq!(
            win_path_keys,
            vec![&("PATH".to_owned(), Some(composed_path.clone()))],
            "Windows config/read must strip case aliases of PATH and pass only composed PATH"
        );

        // Cache key parity: ignored `Path` alias is equivalent on Windows, distinct on Unix.
        let env_clean = BTreeMap::new();
        let req_clean = CodexConfigReadRequest {
            env: &env_clean,
            ..req.clone()
        };
        assert_eq!(
            cache_key_with_fold(&req, true),
            cache_key_with_fold(&req_clean, true),
            "Windows cache key must ignore reserved PATH/Path aliases"
        );
        assert_ne!(
            cache_key_with_fold(&req, false),
            cache_key_with_fold(&req_clean, false),
            "Unix cache key must treat distinct `Path` env var as non-equivalent"
        );

        #[cfg(unix)]
        {
            let unix_out = read_developer_instructions_process_with_fold(&req, false).unwrap();
            assert_eq!(
                unix_out,
                format!("FROM_COMPOSED_PATH|Path={wrong_path}"),
                "Unix config/read must resolve helpers from composed PATH while keeping distinct Path"
            );
            let win_out = read_developer_instructions_process_with_fold(&req, true).unwrap();
            assert_eq!(
                win_out, "FROM_COMPOSED_PATH|Path=UNSET",
                "Windows config/read must resolve helpers from composed PATH and omit Path alias"
            );
        }
    }
}

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fs2::FileExt;
use runner_core::protocol::hook::EXECUTABLE_ENV;
use serde_json::{json, Map, Value};

use crate::error::{Error, Result};
use crate::runtimes::helpers::{write_config_atomically, HOOK_TIMEOUT_SECS};

pub(crate) const EVENTS: &[&str] = &["SessionStart", "UserPromptSubmit", "SessionEnd"];
const LOCK_FILE: &str = ".runner-hooks.lock";
const HOOKS_FILE: &str = "hooks.v1.json";
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);
const MARKER_KEY: &str = "runner";

pub(crate) fn project_root(cwd: &Path) -> PathBuf {
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    for ancestor in cwd.ancestors() {
        let repository = [".git", ".jj"].iter().any(|marker| {
            let marker = ancestor.join(marker);
            marker.is_dir() || marker.is_file()
        });
        if repository {
            return ancestor.to_path_buf();
        }
    }
    cwd
}

fn shell_command(event: &str) -> String {
    format!(
        "if [ -n \"${EXECUTABLE_ENV}\" ] && [ -f \"${EXECUTABLE_ENV}\" ] && [ -x \"${EXECUTABLE_ENV}\" ]; then \"${EXECUTABLE_ENV}\" hook report --runtime devin --event {event}; fi; exit 0"
    )
}

fn runner_marker() -> Value {
    json!({"managed": true, "schema": 1})
}

fn runner_owned(hook: &Value) -> bool {
    hook.get(MARKER_KEY)
        .and_then(|marker| marker.get("managed"))
        .and_then(Value::as_bool)
        == Some(true)
}

fn runner_hook(event: &str) -> Value {
    json!({
        "type": "command",
        "command": shell_command(event),
        "timeout": HOOK_TIMEOUT_SECS,
        MARKER_KEY: runner_marker(),
    })
}

fn update_runner_hook(hook: &mut Value, event: &str) {
    hook["type"] = Value::String("command".into());
    hook["command"] = Value::String(shell_command(event));
    if hook.get("timeout").is_none() {
        hook["timeout"] = json!(HOOK_TIMEOUT_SECS);
    }
    if let Some(marker) = hook.get_mut(MARKER_KEY).and_then(Value::as_object_mut) {
        marker.insert("managed".into(), Value::Bool(true));
        marker.insert("schema".into(), json!(1));
    } else {
        hook[MARKER_KEY] = runner_marker();
    }
}

fn update_runner_in_entry(entry: &mut Value, event: &str, found: &mut bool) {
    let Some(hooks) = entry
        .as_object_mut()
        .and_then(|entry| entry.get_mut("hooks"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    let mut remove = Vec::new();
    for (index, hook) in hooks.iter_mut().enumerate() {
        if !runner_owned(hook) {
            continue;
        }
        if *found {
            remove.push(index);
            continue;
        }
        update_runner_hook(hook, event);
        *found = true;
    }
    for index in remove.into_iter().rev() {
        hooks.remove(index);
    }
}

fn runner_entry(event: &str) -> Value {
    json!({
        "matcher": "",
        "hooks": [runner_hook(event)],
    })
}

fn merge_hooks(value: &mut Value) -> Result<()> {
    let root = value
        .as_object_mut()
        .ok_or_else(|| Error::msg("Devin hooks root is not a JSON object"))?;
    for event in EVENTS {
        match root.get_mut(*event) {
            None => {
                root.insert((*event).into(), json!([runner_entry(event)]));
            }
            Some(entries) => {
                if !entries.is_array() {
                    return Err(Error::msg(format!(
                        "Devin hooks event {event} is not an array"
                    )));
                }
                let entries = entries.as_array_mut().expect("checked above");
                let mut found = false;
                for entry in entries.iter_mut() {
                    update_runner_in_entry(entry, event, &mut found);
                }
                if !found {
                    entries.push(runner_entry(event));
                }
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_type().is_symlink()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn reparse_point(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn ensure_real_directory(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if reparse_point(&metadata) {
                return Err(Error::msg(format!(
                    "Devin hook directory {} is a symlink or reparse point",
                    path.display()
                )));
            }
            if !metadata.is_dir() {
                return Err(Error::msg(format!(
                    "Devin hook directory {} is not a directory",
                    path.display()
                )));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir_all(path)
                .map_err(|error| Error::msg(format!("mkdir {}: {error}", path.display())))?;
            let metadata = std::fs::symlink_metadata(path)
                .map_err(|error| Error::msg(format!("stat {}: {error}", path.display())))?;
            if reparse_point(&metadata) || !metadata.is_dir() {
                return Err(Error::msg(format!(
                    "Devin hook directory {} is not a real directory",
                    path.display()
                )));
            }
        }
        Err(error) => {
            return Err(Error::msg(format!("stat {}: {error}", path.display())));
        }
    }
    Ok(())
}

fn ensure_real_file_if_present(path: &Path, description: &str) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if reparse_point(&metadata) {
                return Err(Error::msg(format!(
                    "Devin {description} {} is a symlink or reparse point",
                    path.display()
                )));
            }
            if !metadata.is_file() {
                return Err(Error::msg(format!(
                    "Devin {description} {} is not a regular file",
                    path.display()
                )));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(Error::msg(format!("stat {}: {error}", path.display())));
        }
    }
    Ok(())
}

fn parse_hooks_file(path: &Path, raw: &str) -> Result<Value> {
    match serde_json::from_str(raw) {
        Ok(value) => Ok(value),
        Err(_error) if crate::runtime_defaults::jsonc_document(raw).is_ok() => Err(Error::msg(
            format!(
                "parse {}: hooks file uses JSONC comments or trailing commas; automatic merge would not preserve them",
                path.display()
            ),
        )),
        Err(error) => Err(Error::msg(format!("parse {}: {error}", path.display()))),
    }
}

pub(crate) fn ensure_runner_hooks(cwd: Option<&Path>) -> Result<PathBuf> {
    let cwd = cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| Error::msg("Devin hook project directory is unavailable"))?;
    if !cwd.is_dir() {
        return Err(Error::msg(format!(
            "Devin hook working directory {} is not a directory",
            cwd.display()
        )));
    }
    let root = project_root(&cwd);
    let dir = root.join(".devin");
    ensure_real_directory(&dir)?;
    let lock_path = dir.join(LOCK_FILE);
    ensure_real_file_if_present(&lock_path, "hook lock")?;
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| Error::msg(format!("open {}: {error}", lock_path.display())))?;
    let deadline = Instant::now() + LOCK_TIMEOUT;
    loop {
        match lock.try_lock_exclusive() {
            Ok(()) => break,
            Err(error)
                if error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(Error::msg(format!("lock {}: {error}", lock_path.display()))),
        }
    }
    let result = ensure_runner_hooks_locked(&dir.join(HOOKS_FILE));
    let unlock = lock.unlock();
    result.and(
        unlock.map_err(|error| Error::msg(format!("unlock {}: {error}", lock_path.display()))),
    )?;
    Ok(dir.join(HOOKS_FILE))
}

fn ensure_runner_hooks_locked(path: &Path) -> Result<()> {
    ensure_real_file_if_present(path, "hooks file")?;
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(Error::msg(format!("read {}: {error}", path.display())));
        }
    };
    let mut value = if raw.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        parse_hooks_file(path, &raw)?
    };
    let before = value.clone();
    merge_hooks(&mut value)?;
    if value != before {
        let mut output = serde_json::to_string_pretty(&value)?;
        output.push('\n');
        if output != raw {
            write_config_atomically(path, output.as_bytes())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge_raw(raw: &str) -> String {
        let mut value: Value = serde_json::from_str(raw).unwrap();
        merge_hooks(&mut value).unwrap();
        serde_json::to_string_pretty(&value).unwrap()
    }

    fn runner_hooks<'a>(value: &'a Value, event: &str) -> Vec<&'a Value> {
        value[event]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().unwrap().iter())
            .filter(|hook| runner_owned(hook))
            .collect()
    }

    #[test]
    fn guarded_bridge_uses_only_the_launch_environment() {
        let command = shell_command("SessionStart");
        assert!(command.contains("$RUNNER_HOOK_EXECUTABLE"));
        assert!(command.contains("[ -f \"$RUNNER_HOOK_EXECUTABLE\" ]"));
        assert!(command.contains("[ -x \"$RUNNER_HOOK_EXECUTABLE\" ]"));
        assert!(!command.contains("/tmp"));
        assert!(runner_hook("SessionStart").get("powershell").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn shell_guard_neutrally_handles_missing_env_missing_binary_and_offline_binary() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("ran");
        let command = shell_command("SessionStart");
        let run = |executable: Option<&Path>| {
            let mut process = std::process::Command::new("/bin/sh");
            process
                .arg("-c")
                .arg(&command)
                .env_clear()
                .env("PROBE_OUT", &output);
            if let Some(executable) = executable {
                process.env(EXECUTABLE_ENV, executable);
            }
            process.status().unwrap()
        };
        assert!(run(None).success());
        assert!(!output.exists());
        assert!(run(Some(&root.path().join("missing-runner"))).success());
        assert!(!output.exists());
        let directory = root.path().join("runner-directory");
        std::fs::create_dir(&directory).unwrap();
        assert!(run(Some(&directory)).success());
        assert!(!output.exists());

        let fake = root.path().join("fake-runner");
        std::fs::write(&fake, "#!/bin/sh\nprintf ran > \"$PROBE_OUT\"\nexit 1\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(run(Some(&fake)).success());
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "ran");
    }

    #[test]
    fn merge_preserves_user_hooks_unknown_events_fields_and_unmarked_runner_like_commands() {
        let raw = r#"{
          "PreToolUse": [{"matcher":"exec","hooks":[{"type":"command","command":"./mine.sh","custom":1}]}],
          "SessionStart": [{"matcher":"","hooks":[
            {"type":"command","command":"./user-start.sh"},
            {"type":"command","command":"runner hook report --runtime devin --event SessionStart","custom":"user-owned"}
          ],"owner":"user"}],
          "unknown": {"keep": true}
        }"#;
        let merged = merge_raw(raw);
        let value: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(value["unknown"]["keep"], true);
        assert_eq!(value["PreToolUse"][0]["hooks"][0]["command"], "./mine.sh");
        assert_eq!(value["SessionStart"][0]["owner"], "user");
        assert_eq!(
            value["SessionStart"][0]["hooks"][0]["command"],
            "./user-start.sh"
        );
        assert_eq!(value["SessionStart"][0]["hooks"][1]["custom"], "user-owned");
        assert_eq!(runner_hooks(&value, "SessionStart").len(), 1);
        let runner = runner_hooks(&value, "SessionStart")[0];
        assert!(runner["command"]
            .as_str()
            .unwrap()
            .contains("RUNNER_HOOK_EXECUTABLE"));
        assert_eq!(runner["runner"]["managed"], true);
    }

    #[test]
    fn merge_is_idempotent_replaces_owned_commands_and_deduplicates_across_entries() {
        let mut value = Value::Object(Map::new());
        merge_hooks(&mut value).unwrap();
        let first = serde_json::to_string_pretty(&value).unwrap();
        merge_hooks(&mut value).unwrap();
        assert_eq!(serde_json::to_string_pretty(&value).unwrap(), first);

        let session_end = runner_hooks(&value, "SessionEnd")[0].clone();
        value["SessionEnd"][0]["hooks"]
            .as_array_mut()
            .unwrap()
            .push(session_end.clone());
        value["SessionEnd"]
            .as_array_mut()
            .unwrap()
            .push(json!({"matcher":"","hooks":[session_end]}));
        value["SessionEnd"][0]["hooks"][0]["custom"] = json!("keep");
        merge_hooks(&mut value).unwrap();
        assert_eq!(runner_hooks(&value, "SessionEnd").len(), 1);
        assert_eq!(value["SessionEnd"][0]["hooks"][0]["custom"], "keep");
    }

    #[test]
    fn malformed_event_shape_is_rejected_without_replacing_user_config() {
        let mut value: Value = serde_json::json!({"SessionStart":{"user":"owned"}});
        assert!(merge_hooks(&mut value).is_err());
        assert_eq!(value["SessionStart"]["user"], "owned");
        let mut value: Value = serde_json::json!({"SessionStart":null});
        assert!(merge_hooks(&mut value).is_err());
        assert!(value["SessionStart"].is_null());
    }

    #[test]
    fn project_root_stops_at_git_or_jj_worktree_marker() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join("nested/deeper")).unwrap();
        std::fs::write(repo.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(project_root(&repo.join("nested/deeper")), repo);
        let jj = root.path().join("jj-repo");
        std::fs::create_dir_all(jj.join(".jj")).unwrap();
        std::fs::create_dir_all(jj.join("nested")).unwrap();
        assert_eq!(project_root(&jj.join("nested")), jj);
        let plain = root.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(project_root(&plain), plain);
    }

    #[test]
    fn malformed_json_is_a_soft_error_for_caller_and_file_is_untouched() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("repo");
        let devin = cwd.join(".devin");
        std::fs::create_dir_all(&devin).unwrap();
        let file = devin.join(HOOKS_FILE);
        std::fs::write(&file, "not json").unwrap();
        assert!(ensure_runner_hooks(Some(&cwd)).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json");
    }

    #[test]
    fn valid_jsonc_is_refused_explicitly_without_rewriting_or_claiming_merge() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("repo");
        let devin = cwd.join(".devin");
        std::fs::create_dir_all(&devin).unwrap();
        let file = devin.join(HOOKS_FILE);
        let jsonc = "/* user comment */\n{\"SessionStart\": [], // trailing comment\n}\n";
        std::fs::write(&file, jsonc).unwrap();
        let error = ensure_runner_hooks(Some(&cwd)).unwrap_err().to_string();
        assert!(error.contains("JSONC"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), jsonc);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_hook_paths_are_refused_before_writing() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();

        let linked_dir = root.path().join("linked-dir");
        std::fs::create_dir_all(&linked_dir).unwrap();
        symlink(&outside, linked_dir.join(".devin")).unwrap();
        assert!(ensure_runner_hooks(Some(&linked_dir)).is_err());
        assert!(!outside.join(HOOKS_FILE).exists());

        let linked_file = root.path().join("linked-file");
        std::fs::create_dir_all(linked_file.join(".devin")).unwrap();
        let target = outside.join("target-hooks.json");
        std::fs::write(&target, "{}").unwrap();
        symlink(&target, linked_file.join(".devin").join(HOOKS_FILE)).unwrap();
        assert!(ensure_runner_hooks(Some(&linked_file)).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{}");

        let linked_lock = root.path().join("linked-lock");
        std::fs::create_dir_all(linked_lock.join(".devin")).unwrap();
        let target = outside.join("target-lock");
        std::fs::write(&target, "").unwrap();
        symlink(&target, linked_lock.join(".devin").join(LOCK_FILE)).unwrap();
        assert!(ensure_runner_hooks(Some(&linked_lock)).is_err());
    }

    #[test]
    fn semantically_current_strict_json_is_not_rewritten_for_formatting() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        ensure_runner_hooks(Some(&cwd)).unwrap();
        let file = cwd.join(".devin").join(HOOKS_FILE);
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let compact = serde_json::to_string(&value).unwrap();
        std::fs::write(&file, &compact).unwrap();
        ensure_runner_hooks(Some(&cwd)).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), compact);
    }

    #[test]
    fn concurrent_installs_leave_one_runner_hook_per_event() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("repo");
        std::fs::create_dir_all(cwd.join(".devin")).unwrap();
        let mut threads = Vec::new();
        for _ in 0..6 {
            let cwd = cwd.clone();
            threads.push(std::thread::spawn(move || {
                ensure_runner_hooks(Some(&cwd)).unwrap();
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let value: Value = serde_json::from_str(
            &std::fs::read_to_string(cwd.join(".devin").join(HOOKS_FILE)).unwrap(),
        )
        .unwrap();
        for event in EVENTS {
            assert_eq!(runner_hooks(&value, event).len(), 1, "{event} duplicated");
        }
    }
}

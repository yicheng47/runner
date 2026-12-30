//! Login-shell environment discovery for GUI-launched child PTYs.
//!
//! Finder/launchd starts Runner with a stripped environment. Discovery
//! captures the small set of shell-owned values that agent CLIs need,
//! while callers retain the last successful snapshot when a later probe
//! fails or times out.

#[cfg(any(windows, test))]
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fmt;
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::sync::mpsc;
use std::sync::Arc;
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::Duration;
use std::time::Instant;

#[cfg(any(windows, test))]
use crate::cli_install::{RegistryPathValue, RegistryValueKind};

#[cfg(unix)]
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(unix)]
const POLL_INTERVAL: Duration = Duration::from_millis(50);
#[cfg(unix)]
const STDOUT_DRAIN_GRACE: Duration = Duration::from_millis(500);

pub(crate) const CAPTURED_VARS: &[&str] = &[
    "PATH",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "GROK_HOME",
    "GROK_DEFAULT_MODEL",
    "CURSOR_CONFIG_DIR",
    "TRAE_HOME",
    "TRAECLI_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_CLI_CONFIG_CONTENT",
];

pub use runner_core::protocol::discovery::LoginShellEnv;

pub use runner_core::protocol::discovery::DiscoveryOutcome;

pub use runner_core::protocol::discovery::DiscoveryResult;

#[derive(Debug, Clone)]
pub(crate) struct PendingInstallRecovery {
    pub(crate) task_id: String,
    pub(crate) min_probe_generation: Option<u64>,
}

type InstallRecoveryFn = dyn Fn(crate::model::Runtime, &crate::runtime_status::SharedDiscoveryState, bool) -> bool
    + Send
    + Sync;

#[derive(Clone)]
pub(crate) struct InstallRecoverySink(Arc<InstallRecoveryFn>);

impl InstallRecoverySink {
    pub(crate) fn new(
        reconcile: impl Fn(crate::model::Runtime, &crate::runtime_status::SharedDiscoveryState, bool) -> bool
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self(Arc::new(reconcile))
    }

    pub(crate) fn reconcile(
        &self,
        runtime: crate::model::Runtime,
        discovery: &crate::runtime_status::SharedDiscoveryState,
        emit_runtime_changed_on_retire: bool,
    ) -> bool {
        (self.0)(runtime, discovery, emit_runtime_changed_on_retire)
    }
}

impl fmt::Debug for InstallRecoverySink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InstallRecoverySink(..)")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct QueuedRefresh {
    pub(crate) model_runtimes: Vec<crate::model::Runtime>,
    pub(crate) recoverable: Vec<(crate::model::Runtime, String)>,
    pub(crate) sink: Option<InstallRecoverySink>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub(crate) struct TestEnvResolver(Arc<dyn Fn() -> DiscoveryResult + Send + Sync>);

#[cfg(any(test, feature = "test-support"))]
impl TestEnvResolver {
    pub(crate) fn resolve(&self) -> DiscoveryResult {
        (self.0)()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl fmt::Debug for TestEnvResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TestEnvResolver(..)")
    }
}

#[cfg(test)]
type TestProbeHookFn = dyn Fn(crate::model::Runtime, &str) + Send + Sync;

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestProbeHook(Arc<TestProbeHookFn>);

#[cfg(test)]
impl TestProbeHook {
    pub(crate) fn call(&self, runtime: crate::model::Runtime, command: &str) {
        (self.0)(runtime, command);
    }
}

#[cfg(test)]
impl fmt::Debug for TestProbeHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TestProbeHook(..)")
    }
}

#[derive(Debug, Clone)]
pub struct DiscoveryState {
    pub checking: bool,
    pub result: Option<DiscoveryResult>,
    pub seeded_shell: Option<String>,
    pub last_known_good_captured_at: Option<String>,
    pub(crate) models: crate::runtime_status::models::ModelDiscovery,
    pub(crate) versions: crate::runtime_status::versions::VersionDiscovery,
    pub(crate) pending_install_recovery: HashMap<crate::model::Runtime, PendingInstallRecovery>,
    pub(crate) install_recovery_sink: Option<InstallRecoverySink>,
    pub(crate) queued_refresh: Option<QueuedRefresh>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) test_env_resolver: Option<TestEnvResolver>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) probe_settled_seq: HashMap<crate::model::Runtime, u64>,
    #[cfg(test)]
    pub(crate) test_after_async_probe_command: Option<TestProbeHook>,
    #[cfg(test)]
    pub(crate) test_after_sync_probe_command: Option<TestProbeHook>,
}

impl DiscoveryState {
    pub fn startup(
        seeded_shell: Option<String>,
        last_known_good_captured_at: Option<String>,
    ) -> Self {
        Self {
            checking: true,
            result: None,
            seeded_shell,
            last_known_good_captured_at,
            models: Default::default(),
            versions: Default::default(),
            pending_install_recovery: HashMap::new(),
            install_recovery_sink: None,
            queued_refresh: None,
            #[cfg(any(test, feature = "test-support"))]
            test_env_resolver: None,
            #[cfg(any(test, feature = "test-support"))]
            probe_settled_seq: HashMap::new(),
            #[cfg(test)]
            test_after_async_probe_command: None,
            #[cfg(test)]
            test_after_sync_probe_command: None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_env_resolver(
        &mut self,
        resolver: impl Fn() -> DiscoveryResult + Send + Sync + 'static,
    ) {
        self.test_env_resolver = Some(TestEnvResolver(Arc::new(resolver)));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn has_in_flight_version_probe(&self, runtime: crate::model::Runtime) -> bool {
        self.versions.has_in_flight_async(runtime)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn probe_settled_seq(&self, runtime: crate::model::Runtime) -> u64 {
        self.probe_settled_seq.get(&runtime).copied().unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn set_test_after_async_probe_command(
        &mut self,
        hook: Option<impl Fn(crate::model::Runtime, &str) + Send + Sync + 'static>,
    ) {
        self.test_after_async_probe_command = hook.map(|f| TestProbeHook(Arc::new(f)));
    }

    #[cfg(test)]
    pub(crate) fn set_test_after_sync_probe_command(
        &mut self,
        hook: Option<impl Fn(crate::model::Runtime, &str) + Send + Sync + 'static>,
    ) {
        self.test_after_sync_probe_command = hook.map(|f| TestProbeHook(Arc::new(f)));
    }

    #[cfg(test)]
    pub fn pending() -> Self {
        Self::startup(None, None)
    }
}

#[cfg(unix)]
pub fn resolve_login_shell_env() -> DiscoveryResult {
    let started = Instant::now();
    let shell = configured_shell(std::env::var("SHELL").ok());
    #[cfg(target_os = "linux")]
    let shell = shell.or_else(account_login_shell);
    let Some(shell) = shell else {
        return finish_discovery(
            None,
            DiscoveryOutcome::NoShell,
            started,
            LoginShellEnv::default(),
        );
    };
    resolve_shell_env(&shell, RESOLVE_TIMEOUT, started)
}

#[cfg(target_os = "linux")]
pub(crate) fn account_login_shell() -> Option<String> {
    let mut size = 1024;
    while size <= 1024 * 1024 {
        let mut buffer = vec![0u8; size];
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result = std::ptr::null_mut();
        let status = unsafe {
            libc::getpwuid_r(
                libc::geteuid(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            )
        };
        if status == libc::ERANGE {
            size *= 2;
            continue;
        }
        if status != 0 || result.is_null() {
            return None;
        }
        let entry = unsafe { entry.assume_init() };
        if entry.pw_shell.is_null() {
            return None;
        }
        return configured_shell(Some(
            unsafe { std::ffi::CStr::from_ptr(entry.pw_shell) }
                .to_string_lossy()
                .into_owned(),
        ));
    }
    None
}

pub(crate) fn configured_shell(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(crate) fn shell_login_args(shell: &str) -> Vec<String> {
    #[cfg(not(unix))]
    let _ = shell;
    #[cfg(unix)]
    if shell_probe_args(shell).is_some() {
        return vec!["-l".to_string()];
    }
    Vec::new()
}

#[cfg(unix)]
fn resolve_shell_env(shell: &str, timeout: Duration, started: Instant) -> DiscoveryResult {
    let Some(probe_args) = shell_probe_args(shell) else {
        return finish_discovery(
            Some(shell.to_string()),
            DiscoveryOutcome::SpawnError,
            started,
            LoginShellEnv::default(),
        );
    };

    let mut inner = String::new();
    for var in CAPTURED_VARS {
        inner.push_str(&format!(
            "printf '%s' '__RUNNER_KV_{var}_BEGIN__'; printenv {var} 2>/dev/null; printf '%s\\n' '__RUNNER_KV_{var}_END__'; "
        ));
    }

    let mut child = match Command::new(shell)
        .args(probe_args)
        .arg(&inner)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            return finish_discovery(
                Some(shell.to_string()),
                DiscoveryOutcome::SpawnError,
                started,
                LoginShellEnv::default(),
            );
        }
    };

    let mut stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return finish_discovery(
                Some(shell.to_string()),
                DiscoveryOutcome::SpawnError,
                started,
                LoginShellEnv::default(),
            );
        }
    };
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return finish_discovery(
                    Some(shell.to_string()),
                    DiscoveryOutcome::Timeout,
                    started,
                    LoginShellEnv::default(),
                );
            }
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return finish_discovery(
                    Some(shell.to_string()),
                    DiscoveryOutcome::SpawnError,
                    started,
                    LoginShellEnv::default(),
                );
            }
        }
    };

    if !status.success() {
        return finish_discovery(
            Some(shell.to_string()),
            DiscoveryOutcome::SpawnError,
            started,
            LoginShellEnv::default(),
        );
    }

    let stdout_bytes = match rx.recv_timeout(STDOUT_DRAIN_GRACE) {
        Ok(bytes) => bytes,
        Err(_) => {
            return finish_discovery(
                Some(shell.to_string()),
                DiscoveryOutcome::EmptyCapture,
                started,
                LoginShellEnv::default(),
            );
        }
    };
    let env = parse_login_shell_env(&String::from_utf8_lossy(&stdout_bytes));
    let outcome = capture_outcome(&env);
    finish_discovery(Some(shell.to_string()), outcome, started, env)
}

#[cfg(unix)]
fn capture_outcome(env: &LoginShellEnv) -> DiscoveryOutcome {
    if env.path.is_none() && env.vars.is_empty() {
        DiscoveryOutcome::EmptyCapture
    } else {
        DiscoveryOutcome::Ok
    }
}

#[cfg(unix)]
fn shell_probe_args(shell: &str) -> Option<&'static [&'static str]> {
    match std::path::Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
    {
        Some("bash" | "zsh" | "sh" | "dash" | "ksh") => Some(&["-ilc"]),
        Some("fish") => Some(&["-i", "-l", "-c"]),
        _ => None,
    }
}

#[cfg(windows)]
pub fn resolve_login_shell_env() -> DiscoveryResult {
    use crate::cli_install::{SystemUserPathRegistry, UserPathRegistry as _};

    let started = Instant::now();
    let registry = SystemUserPathRegistry;
    let (outcome, env) =
        registry_discovery(registry.read_machine_path(), registry.read_path(), |name| {
            std::env::var(name).ok()
        });
    finish_discovery(None, outcome, started, env)
}

#[cfg(all(not(unix), not(windows)))]
pub fn resolve_login_shell_env() -> DiscoveryResult {
    finish_discovery(
        None,
        DiscoveryOutcome::NoShell,
        Instant::now(),
        LoginShellEnv::default(),
    )
}

#[cfg(any(windows, test))]
fn registry_discovery(
    machine: crate::error::Result<Option<RegistryPathValue>>,
    user: crate::error::Result<Option<RegistryPathValue>>,
    environment: impl FnMut(&str) -> Option<String>,
) -> (DiscoveryOutcome, LoginShellEnv) {
    let machine = match machine {
        Ok(value) => {
            if value.is_none() {
                log::warn!("runtime discovery: Windows machine PATH is missing from the registry");
            }
            Some(value)
        }
        Err(error) => {
            log::warn!("runtime discovery: Windows machine PATH read failed: {error}");
            None
        }
    };
    let user = match user {
        Ok(value) => {
            if value.is_none() {
                log::warn!("runtime discovery: Windows user PATH is missing from the registry");
            }
            Some(value)
        }
        Err(error) => {
            log::warn!("runtime discovery: Windows user PATH read failed: {error}");
            None
        }
    };
    if machine.is_none() && user.is_none() {
        return (
            DiscoveryOutcome::WindowsRegistryError,
            LoginShellEnv::default(),
        );
    }
    (
        DiscoveryOutcome::WindowsRegistry,
        registry_login_shell_env(machine.flatten(), user.flatten(), environment),
    )
}

#[cfg(any(windows, test))]
fn registry_login_shell_env(
    machine: Option<RegistryPathValue>,
    user: Option<RegistryPathValue>,
    mut environment: impl FnMut(&str) -> Option<String>,
) -> LoginShellEnv {
    let mut entries = Vec::<String>::new();
    for value in [machine, user].into_iter().flatten() {
        let value = match value.kind {
            RegistryValueKind::String => value.value,
            RegistryValueKind::ExpandString => {
                expand_windows_environment(&value.value, &mut environment)
            }
        };
        for entry in value.split(';').filter(|entry| !entry.is_empty()) {
            if !entries
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(entry))
            {
                entries.push(entry.to_string());
            }
        }
    }
    LoginShellEnv {
        path: (!entries.is_empty()).then(|| entries.join(";")),
        vars: BTreeMap::new(),
    }
}

#[cfg(any(windows, test))]
fn expand_windows_environment(
    value: &str,
    environment: &mut impl FnMut(&str) -> Option<String>,
) -> String {
    let mut expanded = String::new();
    let mut remaining = value;
    while let Some(start) = remaining.find('%') {
        expanded.push_str(&remaining[..start]);
        let after_start = &remaining[start + 1..];
        let Some(end) = after_start.find('%') else {
            expanded.push_str(&remaining[start..]);
            return expanded;
        };
        let name = &after_start[..end];
        if let Some(replacement) = environment(name) {
            expanded.push_str(&replacement);
        } else {
            expanded.push('%');
            expanded.push_str(name);
            expanded.push('%');
        }
        remaining = &after_start[end + 1..];
    }
    expanded.push_str(remaining);
    expanded
}

fn finish_discovery(
    shell: Option<String>,
    outcome: DiscoveryOutcome,
    started: Instant,
    env: LoginShellEnv,
) -> DiscoveryResult {
    let duration_ms = started.elapsed().as_millis() as u64;
    log::info!(
        "runtime discovery: shell={} duration_ms={} outcome={:?}",
        shell.as_deref().unwrap_or("<none>"),
        duration_ms,
        outcome,
    );
    DiscoveryResult {
        shell,
        outcome,
        duration_ms,
        env,
    }
}

#[cfg(any(unix, test))]
fn parse_login_shell_env(stdout: &str) -> LoginShellEnv {
    let mut env = LoginShellEnv::default();
    for var in CAPTURED_VARS {
        let begin = format!("__RUNNER_KV_{var}_BEGIN__");
        let end = format!("__RUNNER_KV_{var}_END__");
        let Some(begin_idx) = stdout.rfind(&begin) else {
            continue;
        };
        let after_begin = &stdout[begin_idx + begin.len()..];
        let Some(end_idx) = after_begin.find(&end) else {
            continue;
        };
        let value = after_begin[..end_idx].trim();
        if value.is_empty() {
            continue;
        }
        if *var == "PATH" {
            env.path = Some(value.to_string());
        } else {
            env.vars.insert(var.to_string(), value.to_string());
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(name: &str, value: &str) -> String {
        format!("__RUNNER_KV_{name}_BEGIN__{value}__RUNNER_KV_{name}_END__\n")
    }

    #[test]
    fn parses_path_and_proxy_values_ignoring_rc_banner() {
        let mut stdout = String::from("Welcome to zsh!\nnvm: using node v20\n");
        stdout.push_str(&block("PATH", "/opt/homebrew/bin:/usr/bin:/bin"));
        stdout.push_str(&block("HTTPS_PROXY", "http://127.0.0.1:7890"));
        stdout.push_str(&block("https_proxy", "http://127.0.0.1:7890"));
        stdout.push_str(&block("NO_PROXY", "localhost,127.0.0.1,*.byted.org"));
        stdout.push_str(&block("HTTP_PROXY", ""));
        let parsed = parse_login_shell_env(&stdout);
        assert_eq!(
            parsed.path.as_deref(),
            Some("/opt/homebrew/bin:/usr/bin:/bin")
        );
        assert_eq!(
            parsed.vars.get("HTTPS_PROXY").map(String::as_str),
            Some("http://127.0.0.1:7890"),
        );
        assert_eq!(
            parsed.vars.get("https_proxy").map(String::as_str),
            Some("http://127.0.0.1:7890"),
        );
        assert_eq!(
            parsed.vars.get("NO_PROXY").map(String::as_str),
            Some("localhost,127.0.0.1,*.byted.org"),
        );
        assert!(!parsed.vars.contains_key("HTTP_PROXY"));
    }

    #[test]
    fn captures_agent_config_roots_from_login_shell() {
        let stdout = block("GROK_HOME", "/profile/grok")
            + &block("GROK_DEFAULT_MODEL", "shell-model")
            + &block("CURSOR_CONFIG_DIR", "/profile/cursor")
            + &block("TRAE_HOME", "/profile/trae")
            + &block("TRAECLI_HOME", "/profile/traecli")
            + &block("XDG_CONFIG_HOME", "/profile/xdg")
            + &block("XDG_DATA_HOME", "/profile/data")
            + &block("OPENCODE_CONFIG_CONTENT", "{\"permissions\":[]}")
            + &block("OPENCODE_CLI_CONFIG_CONTENT", "{\"plugins\":[\"foreign\"]}");
        let parsed = parse_login_shell_env(&stdout);
        assert_eq!(
            parsed.vars.get("CURSOR_CONFIG_DIR").unwrap(),
            "/profile/cursor"
        );
        assert_eq!(parsed.vars.get("TRAE_HOME").unwrap(), "/profile/trae");
        assert_eq!(parsed.vars.get("TRAECLI_HOME").unwrap(), "/profile/traecli");
        assert_eq!(parsed.vars.get("XDG_CONFIG_HOME").unwrap(), "/profile/xdg");
        assert_eq!(parsed.vars.get("XDG_DATA_HOME").unwrap(), "/profile/data");
        assert_eq!(
            parsed.vars.get("OPENCODE_CONFIG_CONTENT").unwrap(),
            "{\"permissions\":[]}"
        );
        assert_eq!(
            parsed.vars.get("OPENCODE_CLI_CONFIG_CONTENT").unwrap(),
            "{\"plugins\":[\"foreign\"]}"
        );
        assert_eq!(parsed.vars.get("GROK_HOME").unwrap(), "/profile/grok");
        assert_eq!(
            parsed.vars.get("GROK_DEFAULT_MODEL").unwrap(),
            "shell-model"
        );
    }

    #[test]
    fn banner_marker_does_not_shadow_real_block() {
        let mut stdout = String::from("echo: __RUNNER_KV_PATH_BEGIN__ (banner)\n");
        stdout.push_str(&block("PATH", "/usr/bin:/bin"));
        assert_eq!(
            parse_login_shell_env(&stdout).path.as_deref(),
            Some("/usr/bin:/bin")
        );
    }

    #[test]
    fn missing_or_empty_blocks_return_default() {
        for stdout in [
            "just a banner",
            "__RUNNER_KV_PATH_BEGIN__only",
            "",
            &block("PATH", ""),
        ] {
            assert_eq!(parse_login_shell_env(stdout), LoginShellEnv::default());
        }
    }

    #[test]
    fn registry_discovery_expands_values_orders_machine_first_and_dedupes() {
        let machine = RegistryPathValue {
            value: r"%SystemRoot%\System32;C:\Tools".into(),
            kind: RegistryValueKind::ExpandString,
        };
        let user = RegistryPathValue {
            value: r"c:\tools;%Unexpanded%\bin;C:\Users\Jason\bin".into(),
            kind: RegistryValueKind::String,
        };
        let (outcome, env) = registry_discovery(Ok(Some(machine)), Ok(Some(user)), |name| {
            name.eq_ignore_ascii_case("SystemRoot")
                .then(|| r"C:\Windows".to_string())
        });
        assert_eq!(outcome, DiscoveryOutcome::WindowsRegistry);
        assert_eq!(
            env.path.as_deref(),
            Some(r"C:\Windows\System32;C:\Tools;%Unexpanded%\bin;C:\Users\Jason\bin")
        );
        assert!(env.vars.is_empty());
    }

    #[test]
    fn absent_registry_paths_are_a_successful_empty_refresh() {
        let (outcome, env) = registry_discovery(Ok(None), Ok(None), |_| None);
        assert_eq!(outcome, DiscoveryOutcome::WindowsRegistry);
        assert_eq!(env, LoginShellEnv::default());
    }

    #[test]
    fn registry_discovery_keeps_user_path_when_machine_read_fails() {
        let user = RegistryPathValue {
            value: r"C:\Users\Jason\bin".into(),
            kind: RegistryValueKind::String,
        };
        let (outcome, env) = registry_discovery(
            Err(crate::error::Error::msg("machine denied")),
            Ok(Some(user)),
            |_| None,
        );
        assert_eq!(outcome, DiscoveryOutcome::WindowsRegistry);
        assert_eq!(env.path.as_deref(), Some(r"C:\Users\Jason\bin"));
    }

    #[test]
    fn registry_discovery_keeps_machine_path_when_user_read_fails() {
        let machine = RegistryPathValue {
            value: r"C:\Windows\System32".into(),
            kind: RegistryValueKind::String,
        };
        let (outcome, env) = registry_discovery(
            Ok(Some(machine)),
            Err(crate::error::Error::msg("user denied")),
            |_| None,
        );
        assert_eq!(outcome, DiscoveryOutcome::WindowsRegistry);
        assert_eq!(env.path.as_deref(), Some(r"C:\Windows\System32"));
    }

    #[test]
    fn registry_discovery_fails_only_when_both_reads_fail() {
        let (outcome, env) = registry_discovery(
            Err(crate::error::Error::msg("machine denied")),
            Err(crate::error::Error::msg("user denied")),
            |_| None,
        );
        assert_eq!(outcome, DiscoveryOutcome::WindowsRegistryError);
        assert_eq!(env, LoginShellEnv::default());
    }

    #[test]
    fn empty_registry_values_produce_no_path() {
        assert_eq!(
            registry_discovery(
                Ok(Some(RegistryPathValue {
                    value: ";;".into(),
                    kind: RegistryValueKind::String,
                })),
                Ok(None),
                |_| None,
            ),
            (DiscoveryOutcome::WindowsRegistry, LoginShellEnv::default())
        );
    }

    #[cfg(unix)]
    #[test]
    fn supported_shells_use_their_startup_semantics() {
        assert_eq!(shell_probe_args("/bin/zsh"), Some(&["-ilc"][..]));
        assert_eq!(shell_probe_args("/bin/bash"), Some(&["-ilc"][..]));
        assert_eq!(
            shell_probe_args("/opt/homebrew/bin/fish"),
            Some(&["-i", "-l", "-c"][..])
        );
        assert_eq!(shell_probe_args("/bin/tcsh"), None);
        assert_eq!(shell_login_args("/bin/zsh"), ["-l"]);
        assert_eq!(shell_login_args("/opt/homebrew/bin/fish"), ["-l"]);
        assert!(shell_login_args("/usr/local/bin/elvish").is_empty());
        assert_eq!(configured_shell(None), None);
        assert_eq!(configured_shell(Some("  ".into())), None);
        assert_eq!(
            configured_shell(Some(" /bin/zsh ".into())).as_deref(),
            Some("/bin/zsh")
        );
    }

    #[cfg(unix)]
    #[test]
    fn invalid_shell_maps_to_spawn_error() {
        let result = resolve_shell_env(
            "/definitely/missing/runner-shell",
            Duration::from_millis(20),
            Instant::now(),
        );
        assert_eq!(result.outcome, DiscoveryOutcome::SpawnError);
    }

    #[cfg(unix)]
    #[test]
    fn slow_shell_maps_to_timeout_and_empty_capture_is_typed() {
        use std::os::unix::fs::PermissionsExt;

        let slow_dir = tempfile::tempdir().unwrap();
        let slow_shell = slow_dir.path().join("zsh");
        std::fs::write(&slow_shell, "#!/bin/sh\nwhile :; do :; done\n").unwrap();
        let mut permissions = std::fs::metadata(&slow_shell).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&slow_shell, permissions).unwrap();
        let result = resolve_shell_env(
            slow_shell.to_str().unwrap(),
            Duration::from_millis(20),
            Instant::now(),
        );
        assert_eq!(result.outcome, DiscoveryOutcome::Timeout);
        assert_eq!(
            capture_outcome(&LoginShellEnv::default()),
            DiscoveryOutcome::EmptyCapture
        );
    }
}

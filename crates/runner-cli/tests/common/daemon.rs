#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use runner_core::app_paths::IpcEndpoint;
use runner_core::daemon_process::{self, Launch, NativePaths};
use runner_core::protocol::socket::{ConnectError, SocketTransport};
use runner_core::protocol::wire::Hello;
use runner_core::protocol::{DaemonClient, ProjectScope};

pub struct Daemon {
    pub root: tempfile::TempDir,
    pub launch: Launch,
    pub child: Option<Child>,
    pub hash: String,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Daemon {
    pub fn new() -> Self {
        // Plain cargo test shares a process; nextest limits these fixtures across processes.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let source = PathBuf::from(env!("CARGO_BIN_EXE_runner-agent-cli"));
        let daemon = bin.join(runner_core::cli_install::DAEMON_DEST_BIN_NAME);
        std::fs::copy(&source, &daemon).unwrap();
        let cli = bin.join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
        std::fs::copy(&source, &cli).unwrap();
        #[cfg(windows)]
        for name in ["conpty.dll", "OpenConsole.exe"] {
            let companion = source.parent().unwrap().join(name);
            if companion.exists() {
                std::fs::copy(companion, bin.join(name)).unwrap();
            }
        }
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let paths = NativePaths {
            home_dir: Some(home),
            app_data_dir: root.path().join("data"),
            log_dir: root.path().join("logs"),
        };
        std::fs::create_dir_all(&paths.app_data_dir).unwrap();
        let mut launch = Launch::new(paths, cli, false);
        launch.isolated = true;
        #[cfg(windows)]
        {
            let key = root.path().file_name().unwrap().to_string_lossy();
            launch.daemon_endpoint =
                IpcEndpoint(PathBuf::from(format!(r"\\.\pipe\runnerd-test-{key}")));
            launch.mcp_endpoint =
                IpcEndpoint(PathBuf::from(format!(r"\\.\pipe\runner-mcp-test-{key}")));
        }
        let hash = daemon_process::executable_hash(&daemon).unwrap();
        Self {
            root,
            launch,
            child: None,
            hash,
            _guard: guard,
        }
    }

    pub fn command(&self) -> Command {
        self.command_at(
            &self
                .launch
                .source
                .parent()
                .unwrap()
                .join(runner_core::cli_install::DAEMON_DEST_BIN_NAME),
        )
    }

    pub fn command_at(&self, exe: &Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.arg("--app-data-dir")
            .arg(&self.launch.paths.app_data_dir)
            .arg("--log-dir")
            .arg(&self.launch.paths.log_dir)
            .arg("--home-dir")
            .arg(self.launch.paths.home_dir.as_ref().unwrap())
            .arg("--endpoint")
            .arg(&self.launch.daemon_endpoint.0)
            .arg("--mcp-endpoint")
            .arg(&self.launch.mcp_endpoint.0)
            .arg("--isolated")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(self.root.path().join("stderr.log")).unwrap());
        #[cfg(unix)]
        cmd.env("SHELL", "/bin/sh");
        #[cfg(windows)]
        cmd.env(
            "SHELL",
            std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()),
        );
        cmd
    }

    pub fn start(&mut self) -> Arc<SocketTransport> {
        self.child = Some(self.command().spawn().unwrap());
        self.connect()
    }

    pub fn connect(&self) -> Arc<SocketTransport> {
        let deadline = Instant::now() + daemon_process::DAEMON_START_TIMEOUT;
        loop {
            match SocketTransport::connect(&self.launch.daemon_endpoint, self.hello(&self.hash)) {
                Ok(client) => return client,
                Err(ConnectError::NotRunning) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!(
                    "daemon connect: {error}; {}",
                    std::fs::read_to_string(self.root.path().join("stderr.log"))
                        .unwrap_or_default()
                ),
            }
        }
    }

    pub fn hello(&self, hash: &str) -> Hello {
        Hello {
            exe_sha256: hash.into(),
            client: "test".into(),
        }
    }

    pub fn stopped(&mut self) {
        let deadline = Instant::now() + daemon_process::DAEMON_STOP_TIMEOUT;
        while self
            .child
            .as_mut()
            .is_some_and(|child| child.try_wait().unwrap().is_none())
        {
            assert!(Instant::now() < deadline, "runnerd failed to exit");
            std::thread::sleep(Duration::from_millis(20));
        }
        daemon_process::wait_unlocked(&self.launch.paths.app_data_dir, Duration::from_secs(1))
            .unwrap();
        #[cfg(unix)]
        {
            assert!(!self.launch.daemon_endpoint.0.exists());
            assert!(!self.launch.mcp_endpoint.0.exists());
        }
    }

    pub fn shell(&self, client: &DaemonClient) -> runner_core::protocol::SpawnedSession {
        let mut spawned = client
            .session_start_shell_in(
                ProjectScope::Root,
                Some(self.root.path().to_string_lossy().into()),
                Some(80),
                Some(24),
                None,
            )
            .unwrap();
        let pool = runner_daemon::db::open_pool(&self.launch.paths.app_data_dir.join("runner.db"))
            .unwrap();
        spawned.pid = runner_daemon::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
            .unwrap()
            .unwrap()
            .pid
            .map(|pid| pid as u32);
        spawned
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(client) = SocketTransport::connect(&self.launch.daemon_endpoint, self.hello("")) {
            let _ = client.shutdown(true);
            let _ = daemon_process::wait_unlocked(
                &self.launch.paths.app_data_dir,
                daemon_process::DAEMON_STOP_TIMEOUT,
            );
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

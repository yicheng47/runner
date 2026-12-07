//! Cross-platform subprocess execution with a hard deadline, process-tree
//! termination, and background reaping so a child stuck in uninterruptible I/O
//! cannot wedge its caller.

use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::BoundedProcessTree;
use crate::files::path_lookup::{detach_active_hold, PathHold};

const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug)]
pub(crate) struct BoundedOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct StreamedOutput<T> {
    pub(crate) status: ExitStatus,
    pub(crate) value: T,
    pub(crate) stopped_early: bool,
    pub(crate) stderr: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum BoundedCommandError {
    Spawn(io::Error),
    Wait(io::Error),
    Read(io::Error),
    Write(io::Error),
    Timeout,
}

impl std::fmt::Display for BoundedCommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "spawn: {err}"),
            Self::Wait(err) => write!(f, "wait: {err}"),
            Self::Read(err) => write!(f, "read output: {err}"),
            Self::Write(err) => write!(f, "write input: {err}"),
            Self::Timeout => f.write_str("timed out"),
        }
    }
}

enum PipeEvent<T> {
    Stdout(io::Result<(T, bool)>),
    Stderr(Vec<u8>),
    Stdin(io::Result<()>),
}

pub(crate) fn run_command_with_timeout(
    command: Command,
    timeout: Duration,
) -> Result<BoundedOutput, BoundedCommandError> {
    run_command_inner(command, None, timeout, false)
}

#[cfg(any(not(windows), test))]
pub(crate) fn run_command_with_timeout_cleanup(
    command: Command,
    timeout: Duration,
) -> Result<BoundedOutput, BoundedCommandError> {
    run_command_inner(command, None, timeout, true)
}

pub(crate) fn run_command_with_stdin_timeout(
    command: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<BoundedOutput, BoundedCommandError> {
    run_command_inner(command, stdin_bytes, timeout, false)
}

fn run_command_inner(
    command: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
    kill_tree_on_exit: bool,
) -> Result<BoundedOutput, BoundedCommandError> {
    let out = run_inner(
        command,
        stdin_bytes,
        timeout,
        None,
        kill_tree_on_exit,
        |stdout| {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout {
                pipe.read_to_end(&mut buf)?;
            }
            Ok((buf, false))
        },
    )?;
    Ok(BoundedOutput {
        status: out.status,
        stdout: out.value,
        stderr: out.stderr,
    })
}

pub(crate) fn run_streaming_with_timeout<T: Send + 'static>(
    command: Command,
    timeout: Duration,
    stderr_limit: Option<usize>,
    read_stdout: impl FnOnce(ChildStdout) -> io::Result<(T, bool)> + Send + 'static,
) -> Result<StreamedOutput<T>, BoundedCommandError> {
    run_inner(command, None, timeout, stderr_limit, false, move |stdout| {
        read_stdout(stdout.expect("piped stdout"))
    })
}

pub(crate) fn run_interactive_with_timeout<T: Send + 'static>(
    #[cfg_attr(windows, allow(unused_mut))] mut command: Command,
    timeout: Duration,
    interact: impl FnOnce(ChildStdin, ChildStdout, Instant) -> io::Result<T> + Send + 'static,
) -> Result<T, BoundedCommandError> {
    let deadline = Instant::now() + timeout;
    #[cfg(unix)]
    super::prepare_headless_fork(&mut command);
    #[cfg(all(test, unix))]
    let test_key = command
        .get_current_dir()
        .map(runner_core::app_paths::checkout_alias_lookup_key);
    let (mut child, tree) = spawn_with_deadline(
        command,
        true,
        deadline,
        #[cfg(all(test, unix))]
        test_key.as_deref(),
    )?;

    let cleanup = |mut child: Child, tree: BoundedProcessTree| {
        let _ = tree.terminate();
        let _ = child.kill();
        reap_in_background(
            ReapJob {
                child,
                tree,
                hold: detach_active_hold(),
                #[cfg(all(test, unix))]
                reap_gate: test_key.as_deref().and_then(test_hooks::take_reap_gate),
            },
            #[cfg(all(test, unix))]
            test_key.as_deref(),
        );
    };

    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        cleanup(child, tree);
        return Err(BoundedCommandError::Spawn(io::Error::other(
            "interactive subprocess pipes unavailable",
        )));
    };

    let (tx, rx) = mpsc::channel();
    if let Err(err) = thread::Builder::new()
        .name("runner-proc-interact".into())
        .spawn(move || {
            let _ = tx.send(interact(stdin, stdout, deadline));
        })
    {
        cleanup(child, tree);
        return Err(BoundedCommandError::Spawn(err));
    }

    let mut group_cleaned = false;
    let outcome = loop {
        if let Ok(result) = rx.try_recv() {
            break match result {
                Ok(value) => Ok(value),
                Err(err) if err.kind() == io::ErrorKind::TimedOut => {
                    Err(BoundedCommandError::Timeout)
                }
                Err(err) => Err(BoundedCommandError::Read(err)),
            };
        }
        if !group_cleaned && matches!(root_exited_without_reap(&child, &tree), Ok(true)) {
            kill_pinned_group(&child, &tree);
            group_cleaned = true;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break Err(BoundedCommandError::Timeout);
        }
        let wait = if group_cleaned {
            rem
        } else {
            rem.min(POLL_INTERVAL)
        };
        match rx.recv_timeout(wait) {
            Ok(Ok(value)) => break Ok(value),
            Ok(Err(err)) if err.kind() == io::ErrorKind::TimedOut => {
                break Err(BoundedCommandError::Timeout);
            }
            Ok(Err(err)) => break Err(BoundedCommandError::Read(err)),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(BoundedCommandError::Read(io::Error::other(
                    "interactive subprocess worker exited",
                )));
            }
        }
    };

    cleanup(child, tree);
    outcome
}

fn spawn_pipe(
    handles: &mut Vec<JoinHandle<()>>,
    name: &str,
    f: impl FnOnce() + Send + 'static,
) -> Result<(), BoundedCommandError> {
    handles.push(
        thread::Builder::new()
            .name(name.into())
            .spawn(f)
            .map_err(BoundedCommandError::Spawn)?,
    );
    Ok(())
}

struct SpawnCleanupSlot {
    cancelled: bool,
    hold: Option<PathHold>,
}

enum SpawnReply {
    Result(io::Result<(Child, BoundedProcessTree)>),
    Expired,
}

fn spawn_with_deadline(
    mut command: Command,
    kill_tree_on_exit: bool,
    deadline: Instant,
    #[cfg(all(test, unix))] test_key: Option<&std::path::Path>,
) -> Result<(Child, BoundedProcessTree), BoundedCommandError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(BoundedCommandError::Timeout);
    }

    #[cfg(all(test, unix))]
    let pre_spawn_gate = test_key.and_then(test_hooks::take_spawn_hold);
    #[cfg(all(test, unix))]
    let post_spawn_gate = test_key.and_then(test_hooks::take_in_progress_spawn_hold);
    #[cfg(all(test, unix))]
    let key_owned = test_key.map(std::path::Path::to_path_buf);

    let (spawn_tx, spawn_rx) = mpsc::channel();
    let slot = Arc::new(Mutex::new(SpawnCleanupSlot {
        cancelled: false,
        hold: None,
    }));
    let worker_slot = Arc::clone(&slot);

    thread::Builder::new()
        .name("runner-proc-spawn".into())
        .spawn(move || {
            #[cfg(all(test, unix))]
            if let Some((entered, release)) = pre_spawn_gate {
                let _ = entered.send(());
                let _ = release.recv();
            }
            {
                let mut guard = worker_slot.lock().unwrap();
                if guard.cancelled {
                    let _hold = guard.hold.take();
                    return;
                }
                if Instant::now() >= deadline {
                    let _ = spawn_tx.send(SpawnReply::Expired);
                    return;
                }
            }
            let result = super::spawn_in_process_tree(&mut command, kill_tree_on_exit);
            #[cfg(all(test, unix))]
            if let Some((entered, release)) = post_spawn_gate {
                let _ = entered.send(());
                let _ = release.recv();
            }
            let mut guard = worker_slot.lock().unwrap();
            if !guard.cancelled {
                let _ = spawn_tx.send(SpawnReply::Result(result));
                return;
            }
            let hold = guard.hold.take();
            drop(guard);
            if let Ok((mut child, tree)) = result {
                let _ = tree.terminate();
                let _ = child.kill();
                ReapJob {
                    child,
                    tree,
                    hold,
                    #[cfg(all(test, unix))]
                    reap_gate: key_owned.as_deref().and_then(test_hooks::take_reap_gate),
                }
                .run();
            }
        })
        .map_err(BoundedCommandError::Spawn)?;

    let rem = deadline.saturating_duration_since(Instant::now());
    match spawn_rx.recv_timeout(rem) {
        Ok(SpawnReply::Result(Ok(pair))) => Ok(pair),
        Ok(SpawnReply::Result(Err(err))) => Err(BoundedCommandError::Spawn(err)),
        Ok(SpawnReply::Expired) => Err(BoundedCommandError::Timeout),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(BoundedCommandError::Spawn(
            io::Error::other("process spawn worker exited"),
        )),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let late_result = {
                let mut guard = slot.lock().unwrap();
                match spawn_rx.try_recv() {
                    Ok(reply) => Some(reply),
                    Err(_) => {
                        guard.cancelled = true;
                        guard.hold = detach_active_hold();
                        None
                    }
                }
            };
            if let Some(SpawnReply::Result(Ok((mut child, tree)))) = late_result {
                let _ = tree.terminate();
                let _ = child.kill();
                reap_in_background(
                    ReapJob {
                        child,
                        tree,
                        hold: detach_active_hold(),
                        #[cfg(all(test, unix))]
                        reap_gate: test_key.and_then(test_hooks::take_reap_gate),
                    },
                    #[cfg(all(test, unix))]
                    test_key,
                );
            }
            Err(BoundedCommandError::Timeout)
        }
    }
}

fn run_inner<T: Send + 'static>(
    command: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
    stderr_limit: Option<usize>,
    kill_tree_on_exit: bool,
    read_stdout: impl FnOnce(Option<ChildStdout>) -> io::Result<(T, bool)> + Send + 'static,
) -> Result<StreamedOutput<T>, BoundedCommandError> {
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut deadline = Instant::now() + timeout;
    #[cfg(test)]
    let test_key = command
        .get_current_dir()
        .map(runner_core::app_paths::checkout_alias_lookup_key);
    let (mut child, tree) = spawn_with_deadline(
        command,
        kill_tree_on_exit,
        deadline,
        #[cfg(all(test, unix))]
        test_key.as_deref(),
    )?;
    let (tx, rx) = mpsc::channel::<PipeEvent<T>>();
    let mut handles = Vec::with_capacity(3);

    let setup = (|| -> Result<_, BoundedCommandError> {
        let stdin_done = match (stdin_bytes, child.stdin.take()) {
            (Some(bytes), Some(mut pipe)) => {
                let tx = tx.clone();
                spawn_pipe(&mut handles, "runner-proc-stdin", move || {
                    let res = pipe.write_all(&bytes);
                    drop(pipe);
                    let _ = tx.send(PipeEvent::Stdin(res));
                })?;
                None
            }
            (_, stdin) => {
                drop(stdin);
                Some(Ok(()))
            }
        };
        let stdout_done = match child.stdout.take() {
            Some(pipe) => {
                let tx = tx.clone();
                spawn_pipe(&mut handles, "runner-proc-stdout", move || {
                    let _ = tx.send(PipeEvent::Stdout(read_stdout(Some(pipe))));
                })?;
                None
            }
            None => Some(read_stdout(None)),
        };
        let stderr_done = match child.stderr.take() {
            Some(mut pipe) => {
                let tx = tx.clone();
                spawn_pipe(&mut handles, "runner-proc-stderr", move || {
                    let mut buf = Vec::new();
                    let _ = match stderr_limit {
                        Some(limit) => (&mut pipe).take(limit as u64).read_to_end(&mut buf),
                        None => pipe.read_to_end(&mut buf),
                    };
                    let _ = tx.send(PipeEvent::Stderr(buf));
                })?;
                None
            }
            None => Some(Vec::new()),
        };
        Ok((stdin_done, stdout_done, stderr_done))
    })();
    drop(tx);
    let (mut stdin_done, mut stdout_done, mut stderr_done) = match setup {
        Ok(pipes) => pipes,
        Err(err) => {
            drop(handles);
            let _ = tree.terminate();
            let _ = child.kill();
            reap_in_background(
                ReapJob {
                    child,
                    tree,
                    hold: detach_active_hold(),
                    #[cfg(all(test, unix))]
                    reap_gate: None,
                },
                #[cfg(all(test, unix))]
                test_key.as_deref(),
            );
            return Err(err);
        }
    };

    #[cfg(test)]
    if let Some(key) = test_key.as_deref() {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            test_hooks::run_before_deadline(key, child.id())
        })) {
            Ok(true) => deadline = Instant::now() + timeout,
            Ok(false) => {}
            Err(payload) => {
                drop(handles);
                let _ = tree.terminate();
                let _ = child.kill();
                ReapJob {
                    child,
                    tree,
                    hold: detach_active_hold(),
                    #[cfg(all(test, unix))]
                    reap_gate: None,
                }
                .run();
                std::panic::resume_unwind(payload);
            }
        }
    }

    // Wait for pipes before reaping `child` so its PID/PGID stays pinned through
    // any timeout or early-stop signal (no Unix PID reuse) and normal exits leave
    // unrelated background helpers untouched.
    let mut killed_early = false;
    let mut maybe_kill_early = |child: &mut Child, stdout: &Option<io::Result<(T, bool)>>| {
        if !killed_early && matches!(stdout.as_ref(), Some(Ok((_, true))) | Some(Err(_))) {
            killed_early = true;
            let _ = tree.terminate();
            let _ = child.kill();
        }
    };
    while stdout_done.is_none() || stderr_done.is_none() || stdin_done.is_none() {
        maybe_kill_early(&mut child, &stdout_done);
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match rx.recv_timeout(rem) {
            Ok(first) => {
                for ev in std::iter::once(first).chain(rx.try_iter()) {
                    match ev {
                        PipeEvent::Stdout(res) => stdout_done = Some(res),
                        PipeEvent::Stderr(bytes) => stderr_done = Some(bytes),
                        PipeEvent::Stdin(res) => stdin_done = Some(res),
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                stderr_done.get_or_insert_with(Vec::new);
                stdin_done.get_or_insert(Ok(()));
                stdout_done.get_or_insert_with(|| Err(io::Error::other("stdout reader exited")));
            }
        }
    }

    let (mut exit_status, mut wait_error) = (None, None);
    if stdout_done.is_some() && stderr_done.is_some() && stdin_done.is_some() {
        maybe_kill_early(&mut child, &stdout_done);
        let mut group_cleaned = false;
        loop {
            if kill_tree_on_exit && !killed_early && !group_cleaned {
                match root_exited_without_reap(&child, &tree) {
                    Ok(true) => {
                        kill_pinned_group(&child, &tree);
                        group_cleaned = true;
                    }
                    Ok(false) => {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        thread::sleep(rem.min(POLL_INTERVAL));
                        continue;
                    }
                    Err(err) => {
                        wait_error = Some(err);
                        break;
                    }
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_status = Some(status);
                    break;
                }
                Ok(None) => {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    thread::sleep(rem.min(POLL_INTERVAL));
                }
                Err(err) => {
                    wait_error = Some(err);
                    break;
                }
            }
        }
    }

    if let (None, Some(status), Some(stdout), Some(stderr), Some(stdin)) = (
        wait_error.as_ref(),
        exit_status,
        stdout_done,
        stderr_done,
        stdin_done,
    ) {
        for handle in handles {
            let _ = handle.join();
        }
        stdin.map_err(BoundedCommandError::Write)?;
        let (value, stopped_early) = stdout.map_err(BoundedCommandError::Read)?;
        return Ok(StreamedOutput {
            status,
            value,
            stopped_early,
            stderr,
        });
    }

    drop(handles);
    if !killed_early {
        let _ = tree.terminate();
        let _ = child.kill();
    }
    reap_in_background(
        ReapJob {
            child,
            tree,
            hold: detach_active_hold(),
            #[cfg(all(test, unix))]
            reap_gate: test_key.as_deref().and_then(test_hooks::take_reap_gate),
        },
        #[cfg(all(test, unix))]
        test_key.as_deref(),
    );
    Err(wait_error.map_or(BoundedCommandError::Timeout, BoundedCommandError::Wait))
}

#[cfg(unix)]
fn root_exited_without_reap(child: &Child, _tree: &BoundedProcessTree) -> io::Result<bool> {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let res = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
        )
    };
    if res == 0 {
        Ok(unsafe { info.si_pid() } != 0)
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn root_exited_without_reap(_child: &Child, tree: &BoundedProcessTree) -> io::Result<bool> {
    tree.root_has_exited()
}

fn kill_pinned_group(child: &Child, tree: &BoundedProcessTree) {
    #[cfg(unix)]
    {
        let _ = tree;
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = child;
        let _ = tree.terminate();
    }
}

struct ReapJob {
    child: Child,
    tree: BoundedProcessTree,
    hold: Option<PathHold>,
    #[cfg(all(test, unix))]
    reap_gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
}

impl ReapJob {
    fn run(mut self) {
        let hold = self.hold;
        let _tree = self.tree;
        #[cfg(all(test, unix))]
        if let Some((entered, release)) = self.reap_gate {
            let _ = entered.send(());
            let _ = release.recv();
        }
        let _ = self.child.wait();
        // Release the path hold once the root child is reaped; never wait on
        // pipe readers past this point so a detached helper holding stdout/stderr
        // cannot keep the path wedged.
        drop(hold);
    }
}

fn reap_in_background(job: ReapJob, #[cfg(all(test, unix))] test_key: Option<&std::path::Path>) {
    let shared = Arc::new(Mutex::new(Some(job)));
    let worker_job = Arc::clone(&shared);
    #[cfg(all(test, unix))]
    let force_fail = test_key.is_some_and(test_hooks::take_fail_next_reaper_spawn);
    #[cfg(not(all(test, unix)))]
    let force_fail = false;

    let spawn_result = if force_fail {
        Err(io::Error::other("injected reaper spawn failure"))
    } else {
        thread::Builder::new()
            .name("runner-proc-reap".into())
            .spawn(move || {
                if let Some(job) = worker_job.lock().unwrap().take() {
                    job.run();
                }
            })
    };
    if let Err(error) = spawn_result {
        log::warn!("failed to spawn background process reaper: {error}; reaping inline");
        if let Some(job) = shared.lock().unwrap().take() {
            job.run();
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::collections::{HashMap, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    type SpawnHook = Box<dyn FnOnce(u32) + Send + 'static>;
    #[cfg(unix)]
    type Gate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

    fn spawn_hooks() -> &'static Mutex<HashMap<PathBuf, VecDeque<SpawnHook>>> {
        static HOOKS: OnceLock<Mutex<HashMap<PathBuf, VecDeque<SpawnHook>>>> = OnceLock::new();
        HOOKS.get_or_init(Mutex::default)
    }

    #[cfg(unix)]
    fn spawn_holds() -> &'static Mutex<HashMap<PathBuf, VecDeque<Gate>>> {
        static HOLDS: OnceLock<Mutex<HashMap<PathBuf, VecDeque<Gate>>>> = OnceLock::new();
        HOLDS.get_or_init(Mutex::default)
    }

    #[cfg(unix)]
    fn in_progress_spawn_holds() -> &'static Mutex<HashMap<PathBuf, VecDeque<Gate>>> {
        static HOLDS: OnceLock<Mutex<HashMap<PathBuf, VecDeque<Gate>>>> = OnceLock::new();
        HOLDS.get_or_init(Mutex::default)
    }

    #[cfg(unix)]
    fn reap_gates() -> &'static Mutex<HashMap<PathBuf, VecDeque<Gate>>> {
        static GATES: OnceLock<Mutex<HashMap<PathBuf, VecDeque<Gate>>>> = OnceLock::new();
        GATES.get_or_init(Mutex::default)
    }

    #[cfg(unix)]
    fn fail_reaper_keys() -> &'static Mutex<HashMap<PathBuf, usize>> {
        static KEYS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
        KEYS.get_or_init(Mutex::default)
    }

    pub(crate) fn on_next_before_deadline(dir: &Path, hook: impl FnOnce(u32) + Send + 'static) {
        let key = runner_core::app_paths::checkout_alias_lookup_key(dir);
        spawn_hooks()
            .lock()
            .unwrap()
            .entry(key)
            .or_default()
            .push_back(Box::new(hook));
    }

    pub(crate) fn run_before_deadline(key: &Path, pid: u32) -> bool {
        let hook = {
            let mut map = spawn_hooks().lock().unwrap();
            let h = map.get_mut(key).and_then(VecDeque::pop_front);
            if map.get(key).is_some_and(VecDeque::is_empty) {
                map.remove(key);
            }
            h
        };
        if let Some(hook) = hook {
            hook(pid);
            true
        } else {
            false
        }
    }

    #[cfg(unix)]
    pub(crate) fn hold_next_spawn(
        dir: &Path,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let key = runner_core::app_paths::checkout_alias_lookup_key(dir);
        spawn_holds()
            .lock()
            .unwrap()
            .entry(key)
            .or_default()
            .push_back((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(unix)]
    pub(crate) fn take_spawn_hold(key: &Path) -> Option<Gate> {
        let mut map = spawn_holds().lock().unwrap();
        let gate = map.get_mut(key).and_then(VecDeque::pop_front);
        if map.get(key).is_some_and(VecDeque::is_empty) {
            map.remove(key);
        }
        gate
    }

    #[cfg(unix)]
    pub(crate) fn hold_next_in_progress_spawn(
        dir: &Path,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let key = runner_core::app_paths::checkout_alias_lookup_key(dir);
        in_progress_spawn_holds()
            .lock()
            .unwrap()
            .entry(key)
            .or_default()
            .push_back((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(unix)]
    pub(crate) fn take_in_progress_spawn_hold(key: &Path) -> Option<Gate> {
        let mut map = in_progress_spawn_holds().lock().unwrap();
        let gate = map.get_mut(key).and_then(VecDeque::pop_front);
        if map.get(key).is_some_and(VecDeque::is_empty) {
            map.remove(key);
        }
        gate
    }

    #[cfg(unix)]
    pub(crate) fn hold_next_reap(
        dir: &Path,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let key = runner_core::app_paths::checkout_alias_lookup_key(dir);
        reap_gates()
            .lock()
            .unwrap()
            .entry(key)
            .or_default()
            .push_back((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(unix)]
    pub(crate) fn take_reap_gate(key: &Path) -> Option<Gate> {
        let mut map = reap_gates().lock().unwrap();
        let gate = map.get_mut(key).and_then(VecDeque::pop_front);
        if map.get(key).is_some_and(VecDeque::is_empty) {
            map.remove(key);
        }
        gate
    }

    #[cfg(unix)]
    pub(crate) fn fail_next_reaper_spawn(dir: &Path) {
        let key = runner_core::app_paths::checkout_alias_lookup_key(dir);
        *fail_reaper_keys().lock().unwrap().entry(key).or_default() += 1;
    }

    #[cfg(unix)]
    pub(crate) fn take_fail_next_reaper_spawn(key: &Path) -> bool {
        let mut map = fail_reaper_keys().lock().unwrap();
        let Some(count) = map.get_mut(key) else {
            return false;
        };
        *count -= 1;
        if *count == 0 {
            map.remove(key);
        }
        true
    }
}

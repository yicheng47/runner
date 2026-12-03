use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::time::Instant;

use portable_pty::MasterPty;
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenThread, QueryFullProcessImageNameW, ResumeThread, TerminateProcess,
    WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_ACCESS_RIGHTS,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    THREAD_SUSPEND_RESUME,
};

pub(crate) struct ProcessTree {
    job: OwnedHandle,
    process: OwnedHandle,
}

impl ProcessTree {
    pub(crate) fn adopt(pid: u32) -> io::Result<Self> {
        Self::adopt_with_options(pid, true)
    }

    pub(crate) fn adopt_with_options(pid: u32, kill_on_close: bool) -> io::Result<Self> {
        let job = create_job()?;
        if kill_on_close {
            set_job_limits(&job)?;
        }
        let process = open_process(
            pid,
            PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
        )?;
        assign_process(&job, &process)?;
        Ok(Self { job, process })
    }

    pub(crate) fn attach_pty(&mut self, _master: &dyn MasterPty) {}

    #[allow(dead_code)]
    pub(crate) fn snapshot_descendants(&self) -> Vec<u32> {
        Vec::new()
    }

    pub(crate) fn terminate(&self) -> io::Result<()> {
        check_bool(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
    }

    pub(crate) fn root_has_exited(&self) -> io::Result<bool> {
        process_has_exited(&self.process)
    }

    // Job membership includes background helpers, unlike a Unix foreground process group.
    pub(crate) fn has_other_processes(&self) -> io::Result<bool> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        check_bool(unsafe {
            QueryInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        })?;
        Ok(info.ActiveProcesses > 1)
    }
}

fn check_bool(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn create_job() -> io::Result<OwnedHandle> {
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn set_job_limits(job: &OwnedHandle) -> io::Result<()> {
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check_bool(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    })
}

fn open_process(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn assign_process(job: &OwnedHandle, process: &OwnedHandle) -> io::Result<()> {
    check_bool(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) })
}

pub(crate) fn kill_process(pid: i32) -> io::Result<()> {
    let process = open_process(pid as u32, PROCESS_TERMINATE)?;
    check_bool(unsafe { TerminateProcess(process.as_raw_handle(), 1) })
}

#[allow(dead_code)]
fn process_is_active(pid: i32) -> io::Result<bool> {
    let process = open_process(pid as u32, PROCESS_SYNCHRONIZE)?;
    Ok(!process_has_exited(&process)?)
}

fn process_has_exited(process: &OwnedHandle) -> io::Result<bool> {
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
        WAIT_TIMEOUT => Ok(false),
        WAIT_OBJECT_0 => Ok(true),
        _ => Err(io::Error::last_os_error()),
    }
}

#[allow(dead_code)]
pub(crate) fn process_exists(pid: i32) -> bool {
    process_is_active(pid).unwrap_or(false)
}

#[allow(dead_code)]
pub(crate) fn reap_descendants(_session_id: &str, _descendants: &[i32]) {}

// Windows exposes only the image path here; startup cleanup never uses it for identity.
#[allow(dead_code)]
pub(crate) fn process_command_line(pid: i32) -> io::Result<Option<String>> {
    let process = match open_process(pid as u32, PROCESS_QUERY_LIMITED_INFORMATION) {
        Ok(process) => process,
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    check_bool(unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut len)
    })?;
    Ok(Some(String::from_utf16_lossy(&buffer[..len as usize])))
}

#[allow(dead_code)]
fn wait_for_exit(pid: i32, deadline: Instant) -> io::Result<bool> {
    let process = match open_process(pid as u32, PROCESS_SYNCHRONIZE) {
        Ok(process) => process,
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            return Ok(true);
        }
        Err(error) => return Err(error),
    };
    let millis = deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min((u32::MAX - 1) as u128) as u32;
    match unsafe { WaitForSingleObject(process.as_raw_handle(), millis) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

#[allow(dead_code)]
pub(crate) fn wait_for_process_exit_until(pid: i32, deadline: Instant) -> bool {
    wait_for_exit(pid, deadline).unwrap_or(false)
}

pub(crate) fn prepare_headless_fork(command: &mut std::process::Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

pub(crate) struct BoundedProcessTree(ProcessTree);

impl BoundedProcessTree {
    pub(crate) fn terminate(&self) -> io::Result<()> {
        self.0.terminate()
    }

    pub(crate) fn root_has_exited(&self) -> io::Result<bool> {
        self.0.root_has_exited()
    }
}

pub(crate) fn spawn_in_process_tree(
    command: &mut std::process::Command,
    kill_on_close: bool,
) -> io::Result<(std::process::Child, BoundedProcessTree)> {
    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let mut child = command.spawn()?;
    let tree = match ProcessTree::adopt_with_options(child.id(), kill_on_close) {
        Ok(tree) => tree,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if let Err(error) = resume_process_threads(child.id()) {
        let _ = tree.terminate();
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, BoundedProcessTree(tree)))
}

fn resume_process_threads(pid: u32) -> io::Result<()> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut resumed = 0usize;
    let mut ok = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while ok != 0 {
        if entry.th32OwnerProcessID == pid {
            let raw_thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if raw_thread.is_null() {
                return Err(io::Error::last_os_error());
            }
            let thread = unsafe { OwnedHandle::from_raw_handle(raw_thread) };
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            resumed += 1;
        }
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        ok = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    if resumed == 0 {
        return Err(io::Error::other(format!(
            "no threads found for suspended pid {pid}"
        )));
    }
    Ok(())
}

pub(crate) fn kill_headless_fork(child: &mut std::process::Child, process_tree: &ProcessTree) {
    let _ = process_tree.terminate();
    let _ = child.wait();
}

#[cfg(test)]
pub(crate) struct RetainedProcessHandle(OwnedHandle);

#[cfg(test)]
impl RetainedProcessHandle {
    pub(crate) fn open(pid: u32) -> io::Result<Self> {
        open_process(pid, PROCESS_SYNCHRONIZE | PROCESS_TERMINATE).map(Self)
    }

    pub(crate) fn wait_exit(&self, timeout: std::time::Duration) -> io::Result<bool> {
        let millis = timeout.as_millis().min((u32::MAX - 1) as u128) as u32;
        match unsafe { WaitForSingleObject(self.0.as_raw_handle(), millis) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(crate) fn terminate(&self) -> io::Result<()> {
        check_bool(unsafe { TerminateProcess(self.0.as_raw_handle(), 1) })
    }
}

#[cfg(test)]
pub(crate) struct RawConsoleInput {
    received: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    mode: u32,
    output_mode: u32,
}

#[cfg(test)]
impl RawConsoleInput {
    pub(crate) fn open() -> io::Result<Self> {
        use std::io::Read;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
            ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        };
        let mut input = std::io::stdin();
        let mode = console_mode(&input)?;
        let output = std::io::stdout();
        let output_mode = console_mode(&output)?;
        set_console_mode(&output, output_mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING)?;
        set_console_mode(
            &input,
            (mode & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT))
                | ENABLE_VIRTUAL_TERMINAL_INPUT,
        )?;
        let (sent, received) = std::sync::mpsc::channel();
        // Only isolated probe children use this reader; process exit ends a pending console read.
        std::thread::spawn(move || {
            let mut buffer = [0; 64];
            loop {
                match input.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(len) => {
                        if sent.send(Ok(buffer[..len].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sent.send(Err(error));
                        break;
                    }
                }
            }
        });
        Ok(Self {
            received,
            mode,
            output_mode,
        })
    }

    pub(crate) fn read_for(&self, timeout: std::time::Duration) -> io::Result<Vec<u8>> {
        self.read_until(timeout, |_| false)
    }

    pub(crate) fn read_until(
        &self,
        timeout: std::time::Duration,
        mut done: impl FnMut(&[u8]) -> bool,
    ) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut bytes = Vec::new();
        while !done(&bytes) && Instant::now() < deadline {
            match self
                .received
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(chunk) => bytes.extend(chunk?),
                Err(_) => break,
            }
        }
        Ok(bytes)
    }

    pub(crate) fn wait_until_closed(&self) {
        while matches!(self.received.recv(), Ok(Ok(_))) {}
    }
}

#[cfg(test)]
impl Drop for RawConsoleInput {
    fn drop(&mut self) {
        let _ = set_console_mode(&std::io::stdin(), self.mode);
        let _ = set_console_mode(&std::io::stdout(), self.output_mode);
    }
}

#[cfg(test)]
fn console_mode(handle: &impl AsRawHandle) -> io::Result<u32> {
    let mut mode = 0;
    check_bool(unsafe {
        windows_sys::Win32::System::Console::GetConsoleMode(handle.as_raw_handle(), &mut mode)
    })?;
    Ok(mode)
}

#[cfg(test)]
fn set_console_mode(handle: &impl AsRawHandle, mode: u32) -> io::Result<()> {
    check_bool(unsafe {
        windows_sys::Win32::System::Console::SetConsoleMode(handle.as_raw_handle(), mode)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn terminate_and_drop_kill_the_job_tree() {
        for terminate in [true, false] {
            let mut command = Command::new("powershell.exe");
            command.args([
                "-NoProfile", "-NonInteractive", "-Command",
                "$null=[Console]::ReadLine(); $child=Start-Process -FilePath $env:ComSpec -ArgumentList '/d /c ping -n 30 127.0.0.1 >nul' -NoNewWindow -PassThru -ErrorAction Stop; [Console]::WriteLine($child.Id); $child.WaitForExit()",
            ]).stdin(Stdio::piped()).stdout(Stdio::piped());
            prepare_headless_fork(&mut command);
            let mut child = command.spawn().unwrap();
            let tree = ProcessTree::adopt(child.id()).unwrap();
            let pid = child.id() as i32;
            assert!(process_exists(pid));
            assert!(!tree.has_other_processes().unwrap());
            assert!(!wait_for_process_exit_until(pid, Instant::now()));
            assert!(process_command_line(pid)
                .unwrap()
                .unwrap()
                .to_ascii_lowercase()
                .ends_with("powershell.exe"));
            assert!(tree.snapshot_descendants().is_empty());
            child.stdin.as_mut().unwrap().write_all(b"\r\n").unwrap();
            let mut line = String::new();
            std::io::BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            let descendant = line.trim().parse::<i32>().unwrap();
            assert!(tree.has_other_processes().unwrap());
            assert!(process_exists(descendant));
            let tree = if terminate {
                tree.terminate().unwrap();
                Some(tree)
            } else {
                drop(tree);
                None
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            assert!(wait_for_process_exit_until(pid, deadline));
            assert!(wait_for_process_exit_until(descendant, deadline));
            assert!(!process_exists(pid));
            assert!(!process_exists(descendant));
            child.wait().unwrap();
            drop(tree);
        }
    }

    #[test]
    fn kill_process_and_headless_fork_stop_children() {
        for headless in [true, false] {
            let mut command = Command::new("cmd");
            command
                .args(["/d", "/q"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null());
            prepare_headless_fork(&mut command);
            let mut child = command.spawn().unwrap();
            let pid = child.id() as i32;
            assert!(process_exists(pid));
            if headless {
                let tree = ProcessTree::adopt(child.id()).unwrap();
                kill_headless_fork(&mut child, &tree);
            } else {
                kill_process(pid).unwrap();
            }
            assert!(wait_for_process_exit_until(
                pid,
                Instant::now() + Duration::from_secs(5)
            ));
            child.wait().unwrap();
            assert!(!process_exists(pid));
        }
    }

    #[test]
    fn exit_code_259_is_not_an_active_process() {
        let mut child = Command::new("cmd")
            .args(["/c", "exit 259"])
            .spawn()
            .unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(259));
        assert!(!process_exists(child.id() as i32));
    }

    #[test]
    fn job_rejects_breakaway_children() {
        if std::env::var_os("RUNNER_TEST_BREAKAWAY_PROBE").is_some() {
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "session::process::windows::tests::breakaway_probe",
                "--nocapture",
            ])
            .env("RUNNER_TEST_BREAKAWAY_PROBE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let tree = ProcessTree::adopt(child.id()).unwrap();
        child.stdin.take().unwrap().write_all(b"x").unwrap();
        let exited = wait_for_process_exit_until(
            child.id() as i32,
            Instant::now() + Duration::from_secs(10),
        );
        drop(tree);
        let output = child.wait_with_output().unwrap();
        assert!(exited, "breakaway probe did not finish");
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("runner-breakaway-denied"));
    }

    #[test]
    fn breakaway_probe() {
        if std::env::var_os("RUNNER_TEST_BREAKAWAY_PROBE").is_none() {
            return;
        }
        use std::io::Read;
        use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
        use windows_sys::Win32::System::Threading::CREATE_BREAKAWAY_FROM_JOB;
        std::io::stdin().read_exact(&mut [0]).unwrap();
        let error = Command::new("cmd")
            .args(["/c", "exit 0"])
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
        println!("runner-breakaway-denied");
    }
}

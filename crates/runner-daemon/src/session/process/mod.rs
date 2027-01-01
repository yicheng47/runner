pub(crate) mod bounded;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) use bounded::run_streaming_with_timeout_cleanup;
pub(crate) use bounded::{
    run_command_with_stdin_timeout, run_command_with_timeout, run_command_with_timeout_cleanup,
    run_streaming_with_timeout, BoundedCommandError, BoundedOutput,
};
#[cfg(unix)]
pub(crate) use unix::*;
#[cfg(windows)]
pub(crate) use windows::*;

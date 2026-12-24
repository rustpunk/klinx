//! Private local Git commands use a process group and bounded binary output.
//! Network transports have their own longer deadline and discard stdout.
use super::GitError;
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid},
};
use std::{
    io::{ErrorKind, Read},
    os::unix::process::CommandExt,
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);
// Time for Git to remove its lock files after a deadline before the hard kill.
const GRACE: Duration = Duration::from_millis(500);
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

fn failed() -> GitError {
    GitError::Operation("private Git operation failed or exceeded its limit".into())
}

pub(super) fn output(command: &mut Command) -> Result<Vec<u8>, GitError> {
    let (status, bytes) = capture(command, TIMEOUT, MAX_OUTPUT)?;
    status.success().then_some(bytes).ok_or_else(failed)
}

pub(super) fn quiet(command: &mut Command) -> Result<ExitStatus, GitError> {
    capture(command, TIMEOUT, 0).map(|(status, _)| status)
}

fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
) -> Result<(ExitStatus, Vec<u8>), GitError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| failed())?;
    let result = collect(&mut child, Instant::now() + timeout, limit);
    if result.is_err() {
        stop(&mut child);
    }
    result
}

/// Stop a command that leads its own process group. Git removes `index.lock`
/// and ref locks on SIGTERM but not on SIGKILL, and a stale lock would block
/// every later operation on the checkout.
pub(super) fn stop(child: &mut Child) {
    let leader = Pid::from_child(child);
    let _ = kill_process_group(leader, Signal::TERM);
    let deadline = Instant::now() + GRACE;
    // Leave the exited leader unreaped so its group ID cannot be reused
    // before the final signal reaches any remaining descendants.
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    while matches!(waitid(WaitId::Pid(leader), options), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = kill_process_group(leader, Signal::KILL);
    let _ = child.kill();
    let _ = child.wait();
}

fn collect(
    child: &mut Child,
    deadline: Instant,
    limit: usize,
) -> Result<(ExitStatus, Vec<u8>), GitError> {
    let mut pipe = child.stdout.take().ok_or_else(failed)?;
    let flags = fcntl_getfl(&pipe).map_err(|_| failed())?;
    fcntl_setfl(&pipe, flags | OFlags::NONBLOCK).map_err(|_| failed())?;
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    let mut eof = false;
    while Instant::now() < deadline {
        // Reap only after EOF. If a descendant inherited stdout, keep the
        // leader's PID reserved so the group can still be killed on timeout.
        if eof {
            if let Some(status) = child.try_wait().map_err(|_| failed())? {
                return Ok((status, bytes));
            }
        } else {
            let len = buffer.len().min((limit - bytes.len()).saturating_add(1));
            match pipe.read(&mut buffer[..len]) {
                Ok(0) => {
                    eof = true;
                    continue;
                }
                Ok(n) if n <= limit - bytes.len() => {
                    bytes.extend_from_slice(&buffer[..n]);
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                _ => return Err(failed()),
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Err(failed())
}

#[cfg(test)]
mod tests;

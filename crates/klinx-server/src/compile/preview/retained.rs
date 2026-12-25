//! One compiled baseline per paused lease. Only edits and display evidence
//! cross this socket. Capsules and borrowed plans stay in the compiler.
use super::*;
use crate::compile::{Job, MAX_OUTPUT, MIB, Scratch};
use klinx_api::WorkspaceError;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::DirBuilderExt, net::UnixStream},
    },
    process::{Command, Stdio},
    sync::{Weak, mpsc},
};

fn send(socket: &mut UnixStream, bytes: &[u8]) -> io::Result<()> {
    socket.write_all(&(bytes.len() as u64).to_be_bytes())?;
    socket.write_all(bytes)
}

fn receive(socket: &mut UnixStream, limit: u64) -> io::Result<Vec<u8>> {
    let mut size = [0; 8];
    socket.read_exact(&mut size)?;
    let len = u64::from_be_bytes(size);
    if len > limit {
        return Err(io::Error::other("oversize preview"));
    }
    let mut bytes = vec![0; len as usize];
    socket.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    pub stage: String,
    pub output: Option<String>,
}

pub(crate) struct Retained {
    socket: UnixStream,
    // Dropping the last owner wakes the supervisor even on logout.
    _stop: mpsc::Sender<()>,
}

pub(crate) enum Pause {
    Ready(Retained),
    Refused(Problem),
}

impl Retained {
    pub(crate) fn start(
        request: Request,
        csv: Fixture,
        deadline: Instant,
        owner: Weak<()>,
    ) -> Result<Pause, WorkspaceError> {
        super::super::validate(&request.draft, None)?;
        if request.mode != Mode::Output
            || request.input.is_some()
            || request.input_source.is_some()
            || (request.contracts.is_empty() && !request.calls.is_empty())
            || request.calls.len() > 8
            || request.calls.iter().any(|s| s.is_empty() || s.len() > 256)
            || request.draft.identity.target != "$document"
            || request.draft.identity.draft_revision.len() > 128
            || request.stage.is_empty()
            || request.stage.len() > 256
            || request
                .output
                .as_ref()
                .is_some_and(|s| s.is_empty() || s.len() > 256)
        {
            return Err(WorkspaceError::InvalidRequest);
        }
        if owner.strong_count() == 0 || Instant::now() >= deadline {
            return Err(WorkspaceError::StaleInputs);
        }
        let worker = Self::launch(
            Job::Retain(Box::new(request), Box::new(csv)),
            deadline,
            owner,
        )
        .map_err(|_| WorkspaceError::Unavailable)?;
        worker.await_pause()
    }

    fn await_pause(mut self) -> Result<Pause, WorkspaceError> {
        let reply = receive(&mut self.socket, 64).map_err(|_| WorkspaceError::Unavailable)?;
        if reply == b"ready" {
            return Ok(Pause::Ready(self));
        }
        // Reconstruct an approved value locally. Never forward arbitrary
        // worker bytes or attach the worker to a refused lease.
        refusals()
            .find(|problem| refusal_frame(problem) == reply)
            .map(Pause::Refused)
            .ok_or(WorkspaceError::InvalidRequest)
    }

    fn launch(job: Job, deadline: Instant, owner: Weak<()>) -> io::Result<Self> {
        use rustix::fs::{MemfdFlags, memfd_create};
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let slot = SLOTS.try_acquire().map_err(io::Error::other)?;
        let path = std::env::temp_dir().join(format!("klinx-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let scratch = Scratch(path);
        let mut input = File::from(memfd_create("baseline", MemfdFlags::CLOEXEC)?);
        serde_json::to_writer(&mut input, &job)?;
        input.rewind()?;
        let (socket, peer) = UnixStream::pair()?;
        socket.set_write_timeout(Some(Duration::from_secs(8)))?;
        socket.set_read_timeout(Some(Duration::from_secs(8)))?;
        let mut child = Command::new("/proc/self/exe")
            .arg("--klinx-compile-stdin")
            .env_clear()
            .current_dir(&scratch.0)
            .stdin(input)
            .stdout(Stdio::from(OwnedFd::from(peer)))
            .stderr(Stdio::null())
            .spawn()?;
        let (stop, rx) = mpsc::channel();
        tokio::task::spawn_blocking(move || {
            let _resources = (scratch, slot);
            // Release, replacement and logout must interrupt a blocked read
            // even when its request still holds the lease and its mutex.
            while owner.strong_count() != 0
                && let Ok(None) = child.try_wait()
            {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero()
                    || !matches!(
                        rx.recv_timeout(left.min(Duration::from_millis(100))),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    )
                {
                    break;
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
        Ok(Self {
            socket,
            _stop: stop,
        })
    }

    pub(crate) fn compare(
        &mut self,
        draft: &klinx_api::CompileRequest,
        advance: Option<Step>,
        contracts: Vec<String>,
    ) -> Result<serde_json::Value, WorkspaceError> {
        super::super::validate(draft, None)?;
        if draft.identity.target != "$document" || draft.identity.draft_revision.len() > 128 {
            return Err(WorkspaceError::InvalidRequest);
        }
        if advance.as_ref().is_some_and(|s| {
            s.stage.is_empty()
                || s.stage.len() > 256
                || s.output
                    .as_ref()
                    .is_some_and(|p| p.is_empty() || p.len() > 256)
        }) {
            return Err(WorkspaceError::InvalidRequest);
        }
        let packet = serde_json::to_vec(&(&draft.text, advance, contracts))
            .map_err(|_| WorkspaceError::InvalidRequest)?;
        if packet.len() > 2 * MIB as usize {
            return Err(WorkspaceError::InvalidRequest);
        }
        let result = send(&mut self.socket, &packet)
            .and_then(|()| receive(&mut self.socket, MAX_OUTPUT))
            .map_err(|_| WorkspaceError::StaleInputs)?;
        let result: serde_json::Value =
            serde_json::from_slice(&result).map_err(|_| WorkspaceError::StaleInputs)?;
        Ok(json!({"identity":draft.identity,"result":result}))
    }
}

pub(crate) fn serve(request: Request, csv: Fixture) -> io::Result<()> {
    let mut socket = UnixStream::from(io::stdout().as_fd().try_clone_to_owned()?);
    if let Err(problem) = run(&request, Some(&csv), Some(&mut socket)) {
        refuse(&mut socket, problem)?;
    }
    Ok(())
}

// Keep authorization, compilation and unexpected worker failures opaque.
// The public requirement vocabulary is independent of private diagnostics.
fn refusals() -> impl Iterator<Item = Problem> {
    use ReplayRequirement::*;
    [
        Problem::Incomplete,
        Problem::Budget,
        Problem::Recapture,
        Problem::Unsupported,
        Problem::Cancelled,
        Problem::Diverged,
    ]
    .into_iter()
    .chain(
        [
            VirtualInput,
            ExternalRead,
            IsolatedOutput,
            CompleteGroup,
            CompletePartition,
            FullInput,
            AllArms,
            NestedScope,
            Document,
            RunContext,
            Effect,
            UnverifiedFunction,
            Internal,
            IncompletePlan,
        ]
        .into_iter()
        .map(Problem::Requires),
    )
}

fn refusal_frame(problem: &Problem) -> Vec<u8> {
    if *problem == Problem::Incomplete {
        return b"incomplete".to_vec();
    }
    serde_json::to_vec(problem).expect("fixed refusal code")
}

fn refuse(socket: &mut UnixStream, problem: Problem) -> io::Result<()> {
    if refusals().any(|allowed| allowed == problem) {
        send(socket, &refusal_frame(&problem))
    } else {
        send(socket, b"unavailable")
    }
}

#[test]
fn refused_pause_releases_worker_and_never_admits_a_comparison() {
    for reason in refusals().chain([
        Problem::Denied,
        Problem::Compile,
        Problem::Failed,
        Problem::InvalidYaml,
    ]) {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        let (stop, rx) = mpsc::channel();
        let worker = Retained {
            socket,
            _stop: stop,
        };
        let private = matches!(
            reason,
            Problem::Denied | Problem::Compile | Problem::Failed | Problem::InvalidYaml
        );
        let expected = json!(reason);
        refuse(&mut peer, reason).unwrap();
        match worker.await_pause() {
            Ok(Pause::Refused(problem)) if !private => assert_eq!(json!(problem), expected),
            Err(WorkspaceError::InvalidRequest) if private => {}
            _ => panic!("unexpected pause status"),
        }
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}

#[test]
fn unknown_pause_frames_are_never_forwarded() {
    for frame in [
        br#"{"requires":"effect","detail":"private"}"#.as_slice(),
        br#""denied""#,
        b"ready ",
        &[0; 65],
    ] {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        let (stop, rx) = mpsc::channel();
        send(&mut peer, frame).unwrap();
        assert!(
            Retained {
                socket,
                _stop: stop
            }
            .await_pause()
            .is_err()
        );
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}

pub(super) fn edits(
    socket: &mut UnixStream,
    compare: impl FnMut(&str, Option<Step>, Vec<String>) -> Result<serde_json::Value, Problem>,
) {
    let mut compare = compare;
    if send(socket, b"ready").is_err() {
        return;
    }
    while let Ok(bytes) = receive(socket, 2 * MIB) {
        let Ok((text, advance, contracts)) =
            serde_json::from_slice::<(String, Option<Step>, Vec<String>)>(&bytes)
        else {
            return;
        };
        let result = match compare(&text, advance, contracts) {
            Ok(value) => value,
            Err(problem) => json!({"problem":problem}),
        };
        let Ok(bytes) = serde_json::to_vec(&result) else {
            return;
        };
        if send(socket, &bytes).is_err() {
            return;
        }
    }
}

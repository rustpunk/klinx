//! A single owner retains the reply channel for the current request only.
//! Never enqueue YAML or returned pages in an unbounded event stream.
use clinker_exec::preview::Cancel;
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use tokio::{sync::oneshot, task::JoinHandle};

struct Job<Q, R> {
    request: Q,
    interrupt: Cancel,
    reply: oneshot::Sender<R>,
}

pub struct Inbox<Q, R> {
    latest: Arc<Mutex<Option<Job<Q, R>>>>,
    wake: Option<mpsc::Receiver<()>>,
}

impl<Q, R> Inbox<Q, R> {
    // Only the blocking thread owns the borrowed selections and private rows.
    pub fn run(self, deadline: Instant, mut execute: impl FnMut(Q, &Cancel) -> R) {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.wake.as_ref().unwrap().recv_timeout(left).is_err() {
                return;
            }
            let job = self.latest.lock().unwrap().take();
            if let Some(job) = job
                && !job.reply.is_closed()
                && Instant::now() < deadline
            {
                let result = execute(job.request, &job.interrupt);
                let _ = job.reply.send(result);
            }
        }
    }
}

// Disconnect before clearing the slot so even a racing submission cannot
// leave an unanswered request behind if setup fails or the worker panics.
impl<Q, R> Drop for Inbox<Q, R> {
    fn drop(&mut self) {
        self.wake.take();
        self.latest.lock().unwrap().take();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Cancelled,
    Expired,
    Stopped,
}

pub struct Worker<Q, R> {
    inbox: Arc<Mutex<Option<Job<Q, R>>>>,
    wake: Option<mpsc::SyncSender<()>>,
    current: Option<(Cancel, oneshot::Receiver<R>)>,
    revoked: Cancel,
    deadline: Instant,
    task: Option<JoinHandle<()>>,
}

impl<Q: Send + 'static, R: Send + 'static> Worker<Q, R> {
    pub fn start(
        lifetime: Duration,
        run: impl FnOnce(Inbox<Q, R>, Instant, Cancel) + Send + 'static,
    ) -> Self {
        let deadline = Instant::now() + lifetime;
        let revoked = Cancel::default();
        let stop = revoked.clone();
        let (wake, receiver) = mpsc::sync_channel(1);
        let inbox = Arc::new(Mutex::new(None));
        let input = Inbox {
            latest: inbox.clone(),
            wake: Some(receiver),
        };
        let task = tokio::task::spawn_blocking(move || run(input, deadline, stop));
        Self {
            inbox,
            wake: Some(wake),
            current: None,
            revoked,
            deadline,
            task: Some(task),
        }
    }

    // The unique receiver is the generation token. Dropping it also discards
    // a completed reply waiting for delivery. Never interrupt an active
    // baseline check for ordinary typing, which could release its capsule.
    pub fn submit(&mut self, request: Q) -> Result<(), Failure> {
        self.current = None;
        self.check()?;
        let (reply, rx) = oneshot::channel();
        let interrupt = Cancel::default();
        *self.inbox.lock().unwrap() = Some(Job {
            request,
            interrupt: interrupt.clone(),
            reply,
        });
        if let Err(mpsc::TrySendError::Disconnected(_)) = self.wake.as_ref().unwrap().try_send(()) {
            self.inbox.lock().unwrap().take();
            return Err(Failure::Stopped);
        }
        self.current = Some((interrupt, rx));
        Ok(())
    }

    fn check(&self) -> Result<(), Failure> {
        if Instant::now() >= self.deadline {
            Err(Failure::Expired)
        } else if self.wake.is_none() || self.task.as_ref().is_none_or(JoinHandle::is_finished) {
            Err(Failure::Stopped)
        } else {
            Ok(())
        }
    }

    // Cancellation safe for use in a select loop alongside editor events.
    pub async fn receive(&mut self) -> Result<R, Failure> {
        self.check()?;
        let (_, rx) = self.current.as_mut().ok_or(Failure::Cancelled)?;
        let result = tokio::time::timeout_at(self.deadline.into(), rx).await;
        self.current = None;
        self.check()?;
        result
            .map_err(|_| Failure::Expired)?
            .map_err(|_| Failure::Stopped)
    }

    pub fn cancel(&mut self) {
        if let Some((interrupt, _)) = self.current.take() {
            interrupt.request();
        }
        self.inbox.lock().unwrap().take();
    }

    pub async fn shutdown(mut self) -> Result<(), Failure> {
        self.cancel();
        self.revoked.request();
        self.wake.take();
        self.task
            .take()
            .unwrap()
            .await
            .map_err(|_| Failure::Stopped)
    }
}

impl<Q, R> Drop for Worker<Q, R> {
    fn drop(&mut self) {
        self.revoked.request();
        if let Some((interrupt, _)) = self.current.take() {
            interrupt.request();
        }
        self.inbox.lock().unwrap().take();
        self.wake.take();
    }
}

//! Per-document event streams and long polling. A content cursor describes the latest disk
//! state, so a slow tab cannot consume notifications intended for another.
use super::*;
use axum::response::sse::{Event, Sse};
use futures_core::{Stream, future::BoxFuture};
use klinx_api::{EventBatch, FileChange, v1::Subscription};
use std::{
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::sync::OwnedSemaphorePermit;

const REMOVED: &str = "removed";
const INTERVAL: Duration = Duration::from_secs(1);
const MAX_BATCHES: u8 = 6;
const WAIT: Duration = Duration::from_secs(20);

pub(super) async fn poll(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Subscription>,
) -> Result<Response> {
    let checkout = host.checkout(&headers)?;
    if request.workspace != checkout.document.workspace {
        return Err(Error::Forbidden.into());
    }
    if let Some(after) = &request.after
        && after != REMOVED
        && (after.len() != 64
            || !after
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    {
        return Err(Error::InvalidRequest.into());
    }
    if request.git_ref.is_some() && (checkout.remote.is_none() || request.after.is_none()) {
        return Err(Error::InvalidRequest.into());
    }
    let permits = Arc::new(reserve(&host, &headers)?);
    let active = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&checkout, &active) {
        return Err(Error::StaleInputs.into());
    }

    let stream = headers
        .get(header::ACCEPT)
        .is_some_and(|v| v == "text/event-stream");
    let watch = Arc::new(Watch {
        host,
        headers,
        request,
        checkout,
        permits,
    });
    if stream {
        Ok(Sse::new(Updates {
            watch,
            pending: None,
            remaining: MAX_BATCHES,
        })
        .into_response())
    } else {
        Ok(Json(watch.sample(Sample::Poll).await?).into_response())
    }
}

struct Watch {
    host: App,
    headers: HeaderMap,
    request: Subscription,
    checkout: Arc<Checkout>,
    permits: Arc<(OwnedSemaphorePermit, OwnedSemaphorePermit)>,
}

// Keep the read future inside the response so dropping the body cancels
// the subscription without a detached producer or an unbounded queue.
struct Updates {
    watch: Arc<Watch>,
    pending: Option<BoxFuture<'static, Result<EventBatch>>>,
    remaining: u8,
}

impl Stream for Updates {
    type Item = std::result::Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let mode = if self.remaining == MAX_BATCHES {
            Sample::Initial
        } else {
            Sample::Renew
        };
        let watch = self.watch.clone();
        let pending = self
            .pending
            .get_or_insert_with(|| Box::pin(watch.sample(mode)));
        let result = ready!(pending.as_mut().poll(cx));
        self.pending = None;
        self.remaining -= 1;
        let data = match result {
            Ok(batch) => {
                if !batch.changes.is_empty() || self.watch.request.after.is_none() {
                    self.remaining = 0;
                }
                json!(batch)
            }
            Err(error) => {
                self.remaining = 0;
                json!({"status":error.into_response().status().as_u16()})
            }
        };
        Poll::Ready(Some(Ok(Event::default().data(data.to_string()))))
    }
}

enum Sample {
    Poll,
    Initial,
    Renew,
}

impl Watch {
    async fn sample(self: Arc<Self>, mode: Sample) -> Result<EventBatch> {
        let Self {
            host,
            headers,
            checkout,
            request,
            permits,
        } = self.as_ref();
        if matches!(mode, Sample::Renew) {
            let active = github::checkout::accessible(host, headers).await?;
            if !Arc::ptr_eq(checkout, &active) {
                return Err(Error::StaleInputs.into());
            }
        }
        let mut checked_generation = None;
        // An initial stream snapshot returns after one successful read.
        // It still needs the same contention budget as subsequent reads.
        let deadline = Instant::now() + WAIT;
        loop {
            if host.polls.is_closed() {
                return Err(Error::Unavailable.into());
            }
            if !Arc::ptr_eq(checkout, &host.checkout(headers)?) {
                return Err(Error::StaleInputs.into());
            }
            let current = checkout.clone();
            // A cancelled request must not free its slot while work is still
            // queued in the blocking pool. No file or Git lock spans a sleep.
            let reading = permits.clone();
            // Check on subscription and after local mutations. Capture the hint
            // before reading so a concurrent change cannot be acknowledged early.
            let generation = checkout.remote.as_ref().map(|remote| remote.generation());
            let expected = if generation != checked_generation {
                request.git_ref.clone()
            } else {
                None
            };
            let sample = tokio::task::spawn_blocking(move || {
                let _reading = reading;
                let _guard = if expected.is_some() {
                    match github::actions::lock(&current) {
                        Err(Error::Unavailable) if Instant::now() < deadline => return Ok(None),
                        result => result?,
                    }
                } else {
                    None
                };
                let moved = expected.is_some() && github::actions::reference(&current)? != expected;
                let cursor = match current.store.read(&current.document) {
                    Ok(doc) => doc.hash.0,
                    Err(Error::NotFound) => REMOVED.to_owned(),
                    Err(error) => return Err(error),
                };
                Ok(Some((cursor, moved)))
            })
            .await
            .map_err(|_| Error::Unavailable)??;
            let Some((cursor, moved)) = sample else {
                // A busy checkout does not consume the hint or end the subscription.
                tokio::time::sleep(
                    INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
                )
                .await;
                continue;
            };
            checked_generation = generation;
            let changed = request
                .after
                .as_ref()
                .is_some_and(|after| *after != cursor || (moved && cursor != REMOVED));
            if matches!(mode, Sample::Initial)
                || changed
                || request.after.is_none()
                || Instant::now() >= deadline
            {
                // Recheck repository authorization before revealing any new
                // version. An unchanged timeout only echoes the caller's cursor.
                let active = if changed || request.after.is_none() {
                    github::checkout::accessible(host, headers).await?
                } else {
                    host.checkout(headers)?
                };
                if !Arc::ptr_eq(checkout, &active) {
                    return Err(Error::StaleInputs.into());
                }
                let path = checkout.document.path.clone();
                let changes = if !changed {
                    Vec::new()
                } else if cursor == REMOVED {
                    vec![FileChange::Removed { path }]
                } else if moved && request.after.as_ref() == Some(&cursor) {
                    vec![FileChange::Rescan]
                } else {
                    vec![FileChange::Changed { path }]
                };
                return Ok(EventBatch {
                    workspace: request.workspace.clone(),
                    cursor,
                    changes,
                });
            }
            tokio::time::sleep(INTERVAL.min(deadline.saturating_duration_since(Instant::now())))
                .await;
        }
    }
}

// Active-file and composition checks share both limits. A cancelled request
// must retain its permits until any outstanding blocking read finishes.
pub(super) fn reserve(
    host: &Host,
    headers: &HeaderMap,
) -> Result<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
    let key = host.key(headers).ok_or(Error::Unauthenticated)?;
    let session = {
        let sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
        sessions
            .get(&key)
            .ok_or(Error::Unauthenticated)?
            .polls
            .clone()
    };
    Ok((
        session
            .try_acquire_owned()
            .map_err(|_| Error::Unavailable)?,
        host.polls
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Unavailable)?,
    ))
}

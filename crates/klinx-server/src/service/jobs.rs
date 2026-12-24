//! Progress for a single authenticated POST. Only the terminal event can
//! contain results. A disconnected client cannot keep a checkout lock alive.
use super::*;
use axum::response::sse::{Event, Sse};
use futures_core::Stream;
use serde::Serialize;
use std::{
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{task::JoinHandle, time::Interval};

pub(super) async fn respond<T: Serialize + Send + 'static>(
    host: App,
    headers: HeaderMap,
    checkout: Arc<Checkout>,
    operation: &'static str,
    work: impl Future<Output = Result<Json<T>>> + Send + 'static,
) -> Result<Response> {
    if headers
        .get(header::ACCEPT)
        .is_none_or(|v| v != "text/event-stream")
    {
        return Ok(work.await?.into_response());
    }
    // Drive the operation independently of network backpressure. The
    // existing blocking workers own their permits until they actually exit.
    let task = tokio::spawn(async move {
        let Json(result) = work.await?;
        #[derive(Serialize)]
        struct Completed<T> {
            result: T,
        }
        serde_json::to_string(&Completed { result }).map_err(|_| Error::Unavailable.into())
    });
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    Ok(Sse::new(Job {
        host,
        headers,
        checkout,
        operation,
        task,
        ticks,
        started: Instant::now(),
        initial: true,
        done: false,
    })
    .into_response())
}

struct Job {
    host: App,
    headers: HeaderMap,
    checkout: Arc<Checkout>,
    operation: &'static str,
    task: JoinHandle<Result<String>>,
    ticks: Interval,
    started: Instant,
    initial: bool,
    done: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Job {
    fn next_frame(&mut self, cx: &mut Context<'_>) -> Result<Poll<String>> {
        if !Arc::ptr_eq(&self.checkout, &self.host.checkout(&self.headers)?) {
            return Err(Error::StaleInputs.into());
        }
        if !self.initial
            && let Poll::Ready(result) = Pin::new(&mut self.task).poll(cx)
        {
            self.done = true;
            return Ok(Poll::Ready(result.map_err(|_| Error::Unavailable)??));
        }
        if self.ticks.poll_tick(cx).is_pending() {
            return Ok(Poll::Pending);
        }
        let elapsed = if self.initial {
            0
        } else {
            self.started.elapsed().as_secs()
        };
        self.initial = false;
        Ok(Poll::Ready(
            json!({"operation":self.operation,"elapsed":elapsed}).to_string(),
        ))
    }
}

impl Stream for Job {
    type Item = std::result::Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        let data = match self.next_frame(cx) {
            Ok(Poll::Ready(data)) => data,
            Ok(Poll::Pending) => return Poll::Pending,
            Err(error) => {
                self.done = true;
                self.task.abort();
                json!({"status":error.into_response().status().as_u16()}).to_string()
            }
        };
        Poll::Ready(Some(Ok(Event::default().data(data))))
    }
}

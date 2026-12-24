//! Keeps a connection task on its worker when it wakes itself.
//!
//! A request with a body makes the HTTP/1 state machine wake its own task:
//! the body reader signals the body sender, and both belong to one task. The
//! runtime cannot tell such a wake from real work. It queues the running task
//! again as a yield and unparks another worker, which may steal the
//! connection from the worker that drives its socket. That costs system calls
//! on every request and moves the connection between CPUs.
//!
//! [`absorb_self_wakes`] records a wake that arrives while the inner future is
//! being polled and polls it again in place. A wake at any other time reaches
//! the runtime unchanged.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::task::{Poll, Wake, Waker};

use futures_util::task::AtomicWaker;

/// A future that keeps waking itself (a drained cooperative budget, or a
/// busy pipelined connection) must still yield to the other tasks.
const MAX_REPOLLS: usize = 4;

const POLLING: u8 = 1;
const WOKEN: u8 = 2;

#[derive(Default)]
struct SelfWake {
    state: AtomicU8,
    task: AtomicWaker,
}

impl Wake for SelfWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        // Always a read-modify-write, so the next poll observes everything
        // written before every wake, including the ones that return here.
        // The bit stays set until then, so later wakes are already covered.
        if self.state.fetch_or(WOKEN, Ordering::AcqRel) == 0 {
            self.task.wake();
        }
    }
}

/// Runs `future`, polling it again in place when it wakes itself.
pub(crate) async fn absorb_self_wakes<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let shared = Arc::new(SelfWake::default());
    let waker = Waker::from(Arc::clone(&shared));
    poll_fn(move |cx| {
        // Registered before the state can return to idle, so a wake that
        // finds it idle always has a task to notify.
        shared.task.register(cx.waker());
        let mut inner = std::task::Context::from_waker(&waker);
        for _ in 0..=MAX_REPOLLS {
            shared.state.swap(POLLING, Ordering::AcqRel);
            if let Poll::Ready(output) = future.as_mut().poll(&mut inner) {
                return Poll::Ready(output);
            }
            if shared
                .state
                .compare_exchange(POLLING, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Poll::Pending;
            }
        }
        shared.state.swap(0, Ordering::AcqRel);
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::task::Context;

    #[derive(Default)]
    struct Counter(AtomicUsize);

    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Counter {
        fn count(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn a_self_wake_is_polled_in_place() {
        let counter = Arc::new(Counter::default());
        let waker = Waker::from(Arc::clone(&counter));
        let mut polls = 0;
        let mut task = pin!(absorb_self_wakes(poll_fn(|cx| {
            polls += 1;
            if polls <= 2 {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(polls)
            }
        })));
        assert_eq!(
            task.as_mut().poll(&mut Context::from_waker(&waker)),
            Poll::Ready(3)
        );
        assert_eq!(counter.count(), 0);
    }

    #[test]
    fn a_future_that_never_settles_yields_to_the_runtime() {
        let counter = Arc::new(Counter::default());
        let waker = Waker::from(Arc::clone(&counter));
        let polls = AtomicUsize::new(0);
        let mut task = pin!(absorb_self_wakes(poll_fn(|cx| {
            polls.fetch_add(1, Ordering::SeqCst);
            cx.waker().wake_by_ref();
            Poll::<()>::Pending
        })));
        for turn in 1..=3 {
            assert!(task.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
            assert_eq!(counter.count(), turn);
            assert_eq!(polls.load(Ordering::SeqCst), turn * (MAX_REPOLLS + 1));
        }
    }

    #[test]
    fn a_wake_between_polls_reaches_the_latest_task() {
        let inner = Arc::new(AtomicWaker::new());
        let shared = Arc::clone(&inner);
        let mut task = pin!(absorb_self_wakes(poll_fn(move |cx| {
            shared.register(cx.waker());
            Poll::<()>::Pending
        })));
        let first = Arc::new(Counter::default());
        let second = Arc::new(Counter::default());
        for counter in [&first, &second] {
            let waker = Waker::from(Arc::clone(counter));
            assert!(task.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
            assert_eq!(counter.count(), 0);
            inner.wake();
            inner.wake();
            assert_eq!(counter.count(), 1);
        }
        assert_eq!(first.count(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wakes_from_other_tasks_are_never_lost() {
        let (request, mut requests) = tokio::sync::mpsc::channel::<u32>(1);
        let (reply, mut replies) = tokio::sync::mpsc::channel::<u32>(1);
        let echo = tokio::spawn(absorb_self_wakes(async move {
            while let Some(n) = requests.recv().await {
                if n % 3 == 0 {
                    tokio::task::yield_now().await;
                }
                reply.send(n).await.unwrap();
            }
        }));
        let exchange = async {
            for n in 0..20_000 {
                request.send(n).await.unwrap();
                assert_eq!(replies.recv().await, Some(n));
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), exchange)
            .await
            .expect("a wake was lost");
        drop(request);
        echo.await.unwrap();
    }

    /// The HTTP/1 connection wakes itself for a request with a body. Pin that
    /// the wrapped connection answers such a request without rescheduling.
    #[tokio::test]
    async fn a_request_with_a_body_is_answered_without_rescheduling() {
        use hyper_util::rt::TokioIo;
        use hyper_util::service::TowerToHyperService;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn wakes(wrap: bool) -> usize {
            let app = axum::Router::new()
                .route("/", axum::routing::post(|body: String| async move { body }));
            let (mut client, server) = tokio::io::duplex(4096);
            let connection = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(server), TowerToHyperService::new(app));
            let mut task: std::pin::Pin<Box<dyn Future<Output = _>>> = if wrap {
                Box::pin(absorb_self_wakes(connection))
            } else {
                Box::pin(connection)
            };
            let counter = Arc::new(Counter::default());
            let waker = Waker::from(Arc::clone(&counter));
            client
                .write_all(b"POST / HTTP/1.1\r\nhost: x\r\ncontent-length: 5\r\n\r\nhello")
                .await
                .unwrap();
            let mut turns = 0;
            loop {
                let before = counter.count();
                assert!(task.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
                if counter.count() == before {
                    break;
                }
                turns += 1;
            }
            let mut answer = vec![0; 4096];
            let read = client.read(&mut answer).await.unwrap();
            assert!(answer[..read].ends_with(b"\r\n\r\nhello"));
            turns
        }
        assert_eq!(wakes(true).await, 0);
        assert!(wakes(false).await > 0, "the wrapper is no longer needed");
    }
}

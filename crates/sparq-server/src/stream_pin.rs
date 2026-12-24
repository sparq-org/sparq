//! Bounds how many superseded store generations slow readers of a streamed SELECT can keep
//! in memory (#3119).
//!
//! The engine serialises a JSON SELECT while it reads the pinned generation, and a slow client
//! makes the worker wait. If the store is written meanwhile, that wait is the only thing
//! keeping the old generation alive. So when the client does not take a chunk within one poll
//! interval, the worker asks whether the [`GenerationRing`](sparq_serve::GenerationRing) still
//! retains the generation. If it does, the pin costs nothing and the worker simply waits. If
//! it does not:
//!
//! 1. The worker buffers the rest of the result, up to [`BUFFER_BYTES`], instead of waiting.
//!    Most results then finish evaluating and the generation is released; the buffered bytes
//!    are sent at the client's pace.
//! 2. A result that does not fit needs one of the
//!    [`max_stale_streams`](crate::ServerConfig::max_stale_streams) permits to keep waiting.
//! 3. Without a permit the client has to keep reading: it is cut off (a reported truncation,
//!    never a short result that looks complete) when it does not take the next piece, at
//!    most 2 MiB, within [`STALL`].
//!
//! Nothing here blocks: permits are only ever tried, the ring lock is held for one lookup, and
//! the writer never waits for a reader. A client that keeps up never reaches any of it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use tokio::sync::{mpsc, Semaphore, SemaphorePermit};

use crate::http::{
    PinnedGen, SendLimits, SendStop, ServerConfig, ServingRing, StreamItem, STREAM_SEND_POLL,
};

/// How much of a result one stream may buffer to release its generation. A smaller
/// `max_query_bytes` lowers it.
const BUFFER_BYTES: usize = 8 * 1024 * 1024;

/// How long a client may take over the next piece of its result while its stream holds a
/// superseded generation without a permit.
const STALL: Duration = Duration::from_secs(10);

/// The server-wide limits on streams that hold a superseded generation.
pub(crate) struct StalePins {
    ring: ServingRing,
    permits: Semaphore,
    buffer_bytes: usize,
    stall: Duration,
    /// How often a waiting stream found no permit.
    #[cfg(test)]
    refused: AtomicUsize,
}

impl StalePins {
    pub(crate) fn new(ring: ServingRing, config: &ServerConfig) -> Self {
        Self {
            ring,
            permits: Semaphore::new(config.max_stale_streams.min(Semaphore::MAX_PERMITS)),
            buffer_bytes: config
                .max_query_bytes
                .map_or(BUFFER_BYTES, |max| max.min(BUFFER_BYTES)),
            stall: STALL,
            #[cfg(test)]
            refused: Default::default(),
        }
    }

    /// Whether the serving ring itself still holds `gen`. Compared by identity: an online
    /// restore starts a new ring whose numbers can repeat.
    fn retains(&self, gen: &PinnedGen) -> bool {
        #[cfg(feature = "backup")]
        let ring = &self.ring.load().ring;
        #[cfg(not(feature = "backup"))]
        let ring = &self.ring;
        ring.at(gen.number())
            .is_some_and(|kept| Arc::ptr_eq(&kept, gen))
    }
}

/// The generation a streamed SELECT reads, with the limits its worker obeys while holding it.
pub(crate) struct StreamPin {
    pub(crate) gen: PinnedGen,
    pub(crate) stale: Arc<StalePins>,
}

/// Hands the engine's chunks to the response body without letting a slow client hold a
/// superseded generation (module docs).
pub(crate) struct PinnedSender<'g, 'a> {
    gen: &'g PinnedGen,
    stale: &'a StalePins,
    limits: &'a SendLimits,
    tx: &'a mpsc::Sender<StreamItem>,
    /// How many pieces of the body the connection has taken so far.
    taken: &'a AtomicUsize,
    /// Set once the ring has dropped `gen`; it never takes a generation back.
    superseded: bool,
    permit: Option<SemaphorePermit<'a>>,
    backlog: VecDeque<Bytes>,
    backlog_bytes: usize,
}

impl<'g, 'a> PinnedSender<'g, 'a> {
    pub(crate) fn new(
        gen: &'g PinnedGen,
        stale: &'a StalePins,
        limits: &'a SendLimits,
        tx: &'a mpsc::Sender<StreamItem>,
        taken: &'a AtomicUsize,
    ) -> Self {
        Self {
            gen,
            stale,
            limits,
            tx,
            taken,
            superseded: false,
            permit: None,
            backlog: VecDeque::new(),
            backlog_bytes: 0,
        }
    }

    pub(crate) fn push(&mut self, chunk: String) -> Result<(), SendStop> {
        let chunk = Bytes::from(chunk.into_bytes());
        if self.backlog.is_empty() {
            if let Some(slot) = self.limits.reserve(self.tx, STREAM_SEND_POLL)? {
                slot.send(StreamItem::Chunk(chunk));
                return Ok(());
            }
        }
        self.backlog_bytes += chunk.len();
        self.backlog.push_back(chunk);
        let mut taken = self.taken.load(Ordering::Relaxed);
        let mut idle_since = Instant::now();
        while !self.backlog.is_empty() {
            let buffer = self.backlog_bytes <= self.stale.buffer_bytes && self.is_superseded();
            let wait = if buffer {
                Duration::ZERO
            } else {
                STREAM_SEND_POLL
            };
            match self.limits.reserve(self.tx, wait)? {
                Some(slot) => {
                    let Some(chunk) = self.backlog.pop_front() else {
                        break;
                    };
                    self.backlog_bytes -= chunk.len();
                    slot.send(StreamItem::Chunk(chunk));
                }
                None if buffer => return Ok(()),
                None if self.may_wait() => {}
                None => {
                    let now_taken = self.taken.load(Ordering::Relaxed);
                    if now_taken != taken {
                        taken = now_taken;
                        idle_since = Instant::now();
                    } else if idle_since.elapsed() >= self.stale.stall {
                        return Err(SendStop::Stalled);
                    }
                }
            }
        }
        Ok(())
    }

    fn is_superseded(&mut self) -> bool {
        self.superseded = self.superseded || !self.stale.retains(self.gen);
        self.superseded
    }

    /// Whether this stream may keep its generation however long the client takes.
    fn may_wait(&mut self) -> bool {
        if self.permit.is_none() && self.is_superseded() {
            self.permit = self.stale.permits.try_acquire().ok();
            #[cfg(test)]
            if self.permit.is_none() {
                self.stale.refused.fetch_add(1, Ordering::Relaxed);
            }
            return self.permit.is_some();
        }
        true
    }

    /// The bytes still to be sent, and the permit to drop once the generation is released.
    pub(crate) fn finish(self) -> (VecDeque<Bytes>, Option<SemaphorePermit<'a>>) {
        (self.backlog, self.permit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{router, serve, AppState};
    use sparq_core::Graph;

    /// About 6 MiB of results: far more than the socket buffers of a client that does not
    /// read, and less than `BUFFER_BYTES`.
    const ROWS: usize = 6_000;
    /// A guard against hanging. No test waits for time to pass.
    const GUARD: Duration = Duration::from_secs(120);
    const SELECT: &str = "SELECT * WHERE { ?s ?p ?o }";

    /// No query timeout: only the limits under test can release a generation.
    fn state(max_stale_streams: usize) -> AppState {
        let fill = "x".repeat(900);
        let nt: String = (0..ROWS)
            .map(|i| format!("<http://ex/s{i}> <http://ex/p> \"{fill}\" .\n"))
            .collect();
        let config = ServerConfig {
            query_timeout: None,
            max_stale_streams,
            ..ServerConfig::default()
        };
        AppState::with_config(Graph::load_str(&nt, "ntriples").unwrap(), config)
    }

    fn limit(state: &mut AppState, buffer_bytes: usize, stall: Duration) {
        let stale = Arc::get_mut(&mut state.stale_pins).expect("not serving yet");
        stale.buffer_bytes = buffer_bytes;
        stale.stall = stall;
    }

    async fn listen(state: &AppState) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(
            listener,
            router(state.clone()),
            None,
            None,
            std::future::pending(),
        ));
        format!("http://{addr}/sparql")
    }

    /// Sends a query over its own socket and returns once the response headers are in. The
    /// body stays unread, so the server's worker is left waiting on the socket.
    async fn open(url: &str, query: &str, accept: &str) -> reqwest::Response {
        let request = reqwest::Client::new()
            .post(url)
            .header("content-type", "application/sparql-query")
            .header("accept", accept)
            .body(query.to_owned());
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert!(
            response.content_length().is_none(),
            "the result must be streamed"
        );
        response
    }

    async fn commit(state: &AppState, update: String) {
        let state = state.clone();
        tokio::task::spawn_blocking(move || state.apply_update(&update))
            .await
            .unwrap()
            .unwrap();
    }

    /// Writes until the ring has dropped every generation read so far, then on until `done` holds.
    async fn write_until(state: &AppState, what: &str, done: impl Fn(&AppState) -> bool) {
        let end = Instant::now() + GUARD;
        let newest_read = state.current().number();
        while state.ring().oldest_retained() <= newest_read || !done(state) {
            assert!(
                Instant::now() < end,
                "{what}: {} generations are alive",
                live(state)
            );
            commit(
                state,
                "INSERT DATA { <http://ex/w> <http://ex/q> 1 }".into(),
            )
            .await;
            commit(
                state,
                "DELETE DATA { <http://ex/w> <http://ex/q> 1 }".into(),
            )
            .await;
        }
    }

    fn live(state: &AppState) -> usize {
        state.ring().live_generations()
    }

    /// How many generations the ring holds for itself (more with `time-travel`).
    fn retained(state: &AppState) -> usize {
        (state.current().number() - state.ring().oldest_retained() + 1) as usize
    }

    fn rows(body: &[u8]) -> usize {
        let doc: serde_json::Value = serde_json::from_slice(body).expect("a complete document");
        doc["results"]["bindings"].as_array().unwrap().len()
    }

    /// Opens `n` idle readers, each on a generation of its own with one more row than the last.
    async fn idle_readers(state: &AppState, url: &str, n: usize) -> Vec<reqwest::Response> {
        let mut readers = Vec::new();
        for i in 0..n {
            readers.push(open(url, SELECT, "application/sparql-results+json").await);
            commit(
                state,
                format!("INSERT DATA {{ <http://ex/extra{i}> <http://ex/p> 1 }}"),
            )
            .await;
        }
        readers
    }

    /// The headline case: idle readers during writes release their generations while they are
    /// still connected, and each still gets every row of the snapshot it started on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idle_readers_release_superseded_generations_and_lose_nothing() {
        let state = state(0);
        let url = listen(&state).await;
        let readers = idle_readers(&state, &url, 3).await;
        write_until(&state, "idle readers hold superseded generations", |s| {
            live(s) == retained(s)
        })
        .await;
        assert_eq!(
            state.stream_workers_in_flight(),
            3,
            "all three results are still being sent"
        );
        for (i, reader) in readers.into_iter().enumerate() {
            assert_eq!(rows(&reader.bytes().await.unwrap()), ROWS + i);
        }
    }

    /// Results too large to buffer: one permit keeps one idle reader, the others are cut off
    /// without anything that parses as a complete result.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_permitted_idle_readers_keep_a_result_that_does_not_fit() {
        let mut state = state(1);
        limit(&mut state, 0, Duration::from_millis(100));
        let url = listen(&state).await;
        let readers = idle_readers(&state, &url, 3).await;
        write_until(&state, "readers without a permit hold generations", |s| {
            live(s) == retained(s) + 1 && s.stream_workers_in_flight() == 1
        })
        .await;
        assert_eq!(
            state.stale_pins.permits.available_permits(),
            0,
            "the remaining reader has the permit"
        );
        let mut complete = 0;
        for reader in readers {
            if let Ok(body) = reader.bytes().await {
                assert!(rows(&body) >= ROWS);
                complete += 1;
            }
        }
        assert_eq!(complete, 1);
    }

    /// A client that reads is never cut off, however little may be buffered.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reading_client_gets_the_whole_result_without_a_permit() {
        let mut state = state(0);
        limit(&mut state, 0, GUARD);
        let url = listen(&state).await;
        let reader = idle_readers(&state, &url, 1).await.remove(0);
        write_until(&state, "the reader was never without a permit", |s| {
            s.stale_pins.refused.load(Ordering::Relaxed) > 0
        })
        .await;
        assert!(
            live(&state) > retained(&state),
            "the result is still being read from its snapshot"
        );
        assert_eq!(rows(&reader.bytes().await.unwrap()), ROWS);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_client_that_disconnects_releases_its_permit_and_generation() {
        let mut state = state(1);
        limit(&mut state, 0, GUARD);
        let url = listen(&state).await;
        let reader = idle_readers(&state, &url, 1).await;
        write_until(&state, "no permit taken", |s| {
            s.stale_pins.permits.available_permits() == 0
        })
        .await;
        drop(reader);
        write_until(&state, "the disconnected reader holds on", |s| {
            s.stale_pins.permits.available_permits() == 1 && live(s) == retained(s)
        })
        .await;
    }

    /// The other formats evaluate to owned terms first, so no slow reader holds a generation.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn materialised_formats_release_the_generation_before_sending() {
        let state = state(0);
        let url = listen(&state).await;
        let csv = open(&url, SELECT, "text/csv").await;
        commit(
            &state,
            "INSERT DATA { <http://ex/extra> <http://ex/p> 1 }".into(),
        )
        .await;
        let construct = open(
            &url,
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            "application/n-triples",
        )
        .await;
        write_until(&state, "a materialised result holds a generation", |s| {
            live(s) == retained(s)
        })
        .await;
        assert_eq!(
            state.stream_workers_in_flight(),
            2,
            "both results are still being sent"
        );
        assert_eq!(csv.text().await.unwrap().lines().count(), 1 + ROWS);
        assert_eq!(construct.text().await.unwrap().lines().count(), ROWS + 1);
    }
}

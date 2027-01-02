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
//! 2. A result that does not fit is sent while it is evaluated, for as long as the client keeps
//!    accepting bytes, however slowly ([`ClientProgress`]).
//! 3. A client that accepts nothing for
//!    [`stale_stream_timeout`](crate::ServerConfig::stale_stream_timeout) needs one of the
//!    [`max_stale_streams`](crate::ServerConfig::max_stale_streams) permits to stay paused, and
//!    returns it when it reads again. Without one it is cut off: a reported truncation, never a
//!    short result that looks complete.
//!
//! Nothing here blocks: permits are only ever tried, the ring lock is held for one lookup, and
//! the writer never waits for a reader. A client that keeps up never reaches any of it.

use std::collections::VecDeque;
#[cfg(test)]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use tokio::sync::{mpsc, Semaphore};

use crate::client_progress::ClientProgress;
use crate::http::{
    PinnedGen, SendLimits, SendStop, ServerConfig, ServingRing, StreamItem, STREAM_SEND_POLL,
};

/// How much of a result one stream may buffer to release its generation. A smaller
/// `max_query_bytes` lowers it.
const BUFFER_BYTES: usize = 8 * 1024 * 1024;

/// The server-wide limits on streams that hold a superseded generation.
pub(crate) struct StalePins {
    ring: ServingRing,
    permits: Semaphore,
    buffer_bytes: usize,
    idle_limit: Option<Duration>,
    /// How often a waiting stream saw its client accept more.
    #[cfg(test)]
    progressed: AtomicUsize,
    /// How many seconds the tests have moved the clock forward.
    #[cfg(test)]
    skipped: AtomicU64,
}

impl StalePins {
    pub(crate) fn new(ring: ServingRing, config: &ServerConfig) -> Self {
        Self {
            ring,
            permits: Semaphore::new(config.max_stale_streams.min(Semaphore::MAX_PERMITS)),
            buffer_bytes: config
                .max_query_bytes
                .map_or(BUFFER_BYTES, |max| max.min(BUFFER_BYTES)),
            idle_limit: config.stale_stream_timeout,
            #[cfg(test)]
            progressed: Default::default(),
            #[cfg(test)]
            skipped: Default::default(),
        }
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        return Instant::now() + Duration::from_secs(self.skipped.load(Ordering::SeqCst));
        #[cfg(not(test))]
        Instant::now()
    }

    /// Whether the serving ring itself still holds `gen`. Compared by identity: an online
    /// restore starts a new ring whose numbers can repeat.
    fn retains(&self, gen: &PinnedGen) -> bool {
        #[cfg(feature = "backup")]
        let Some(ring) = self.ring.upgrade().map(|core| core.load().ring.clone()) else {
            return false;
        };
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
    client: &'a ClientProgress,
    /// Set once the ring has dropped `gen`; it never takes a generation back.
    superseded: bool,
    backlog: VecDeque<Bytes>,
    backlog_bytes: usize,
}

impl<'g, 'a> PinnedSender<'g, 'a> {
    pub(crate) fn new(
        gen: &'g PinnedGen,
        stale: &'a StalePins,
        limits: &'a SendLimits,
        tx: &'a mpsc::Sender<StreamItem>,
        client: &'a ClientProgress,
    ) -> Self {
        Self {
            gen,
            stale,
            limits,
            tx,
            client,
            superseded: false,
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
        let mut seen = None;
        let mut idle_since = self.stale.now();
        // Held only while the client is paused beyond the limit.
        let mut permit = None;
        while !self.backlog.is_empty() {
            let superseded = self.is_superseded();
            let buffer = superseded && self.backlog_bytes <= self.stale.buffer_bytes;
            let wait = if buffer {
                Duration::ZERO
            } else {
                STREAM_SEND_POLL
            };
            if let Some(slot) = self.limits.reserve(self.tx, wait)? {
                if let Some(chunk) = self.backlog.pop_front() {
                    self.backlog_bytes -= chunk.len();
                    slot.send(StreamItem::Chunk(chunk));
                }
                continue;
            }
            if buffer {
                return Ok(());
            }
            let Some(idle_limit) = self.stale.idle_limit else {
                continue;
            };
            let now = self.stale.now();
            if !superseded {
                idle_since = now; // The pin costs nothing yet.
                continue;
            }
            let progress = Some(self.client.observe());
            if progress != seen {
                seen = progress;
                idle_since = now;
                permit = None;
                #[cfg(test)]
                self.stale.progressed.fetch_add(1, Ordering::SeqCst);
            } else if permit.is_none() && now.duration_since(idle_since) >= idle_limit {
                let granted = self.stale.permits.try_acquire();
                permit = Some(granted.map_err(|_| SendStop::Stalled)?);
            }
        }
        Ok(())
    }

    fn is_superseded(&mut self) -> bool {
        self.superseded = self.superseded || !self.stale.retains(self.gen);
        self.superseded
    }

    /// The bytes still to be sent once the generation is released.
    pub(crate) fn finish(self) -> VecDeque<Bytes> {
        self.backlog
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
    /// More than the sockets and a slowly reading client take in while a test runs.
    const MANY_ROWS: usize = 5 * ROWS;
    /// A guard against hanging. No test waits for time to pass.
    const GUARD: Duration = Duration::from_secs(120);
    const SELECT: &str = "SELECT * WHERE { ?s ?p ?o }";

    /// No query timeout: only the limits under test can release a generation.
    fn state(max_stale_streams: usize, rows: usize) -> AppState {
        let fill = "x".repeat(900);
        let nt: String = (0..rows)
            .map(|i| format!("<http://ex/s{i}> <http://ex/p> \"{fill}\" .\n"))
            .collect();
        let config = ServerConfig {
            query_timeout: None,
            max_stale_streams,
            ..ServerConfig::default()
        };
        let state = AppState::with_config(Graph::load_str(&nt, "ntriples").unwrap(), config);
        // The slow-query log also remembers the generation a query read; it must not keep it.
        #[cfg(feature = "explain-json")]
        let state = state.with_slow_query_log(Duration::from_nanos(1), 8);
        state
    }

    /// The time a client may pause. Far longer than a test takes, so that it passes only when a
    /// test moves the clock with [`skip`].
    const LIMIT: Duration = Duration::from_secs(10_000);

    /// A result that is not buffered at all.
    fn unbuffered(max_stale_streams: usize, idle_limit: Option<Duration>) -> AppState {
        let mut state = state(max_stale_streams, MANY_ROWS);
        let stale = Arc::get_mut(&mut state.stale_pins).expect("not serving yet");
        stale.buffer_bytes = 0;
        stale.idle_limit = idle_limit;
        state
    }

    fn skip(state: &AppState, time: Duration) {
        state
            .stale_pins
            .skipped
            .fetch_add(time.as_secs(), Ordering::SeqCst);
    }

    fn progressed(state: &AppState) -> usize {
        state.stale_pins.progressed.load(Ordering::SeqCst)
    }

    fn free_permits(state: &AppState) -> usize {
        state.stale_pins.permits.available_permits()
    }

    /// Lets the limit pass several times while the client reads nothing: its kernel may accept
    /// more bytes for a while.
    async fn pause(state: &AppState) {
        for _ in 0..12 {
            tokio::time::sleep(2 * STREAM_SEND_POLL).await;
            skip(state, LIMIT);
        }
    }

    /// Reads a little at a time until the server has seen that the client is not paused.
    async fn read_until_seen(state: &AppState, reader: &mut reqwest::Response) -> Vec<u8> {
        let (mut body, before) = (Vec::new(), progressed(state));
        while progressed(state) == before {
            body.extend(reader.chunk().await.unwrap().expect("more to read"));
            tokio::time::sleep(2 * STREAM_SEND_POLL).await;
        }
        body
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
        let state = state(0, ROWS);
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

    /// Results too large to buffer: one permit keeps one paused reader, the others are cut off
    /// without anything that parses as a complete result.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_permitted_readers_may_pause_for_longer_than_the_limit() {
        let state = unbuffered(1, Some(LIMIT));
        let url = listen(&state).await;
        let readers = idle_readers(&state, &url, 3).await;
        write_until(&state, "readers without a permit hold generations", |s| {
            skip(s, LIMIT);
            live(s) == retained(s) + 1 && s.stream_workers_in_flight() == 1 && free_permits(s) == 0
        })
        .await;
        let mut complete = 0;
        for reader in readers {
            if let Ok(body) = reader.bytes().await {
                assert!(rows(&body) >= MANY_ROWS);
                complete += 1;
            }
        }
        assert_eq!(complete, 1);
    }

    /// However slowly a client reads, and with no permit and nothing buffered, it gets the
    /// whole result: every bit of progress restarts the limit.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slow_client_that_keeps_reading_is_never_cut_off() {
        let state = unbuffered(0, Some(LIMIT));
        let url = listen(&state).await;
        let mut reader = idle_readers(&state, &url, 1).await.remove(0);
        write_until(&state, "the generation is not superseded", |s| {
            progressed(s) > 0
        })
        .await;
        let mut body = Vec::new();
        for _ in 0..5 {
            body.extend(read_until_seen(&state, &mut reader).await);
            skip(&state, LIMIT * 3 / 4);
        }
        #[cfg(unix)]
        assert!(
            body.len() < 3 << 20,
            "progress showed only after {} bytes: the socket is not observed",
            body.len()
        );
        assert_eq!(state.stream_workers_in_flight(), 1, "still evaluating");
        assert!(live(&state) > retained(&state), "from its own snapshot");
        body.extend(reader.bytes().await.unwrap());
        assert_eq!(rows(&body), MANY_ROWS);
    }

    /// The same rule while one chunk waits all the time, as a large one does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn progress_restarts_the_limit_while_a_chunk_waits() {
        let state = unbuffered(0, Some(LIMIT));
        let gen = state.current();
        write_until(&state, "the generation is not superseded", |_| true).await;
        let client = Arc::new(ClientProgress::default());
        let (tx, mut rx) = mpsc::channel(1);
        assert!(tx.try_send(StreamItem::Done).is_ok(), "fills the channel");
        let (stale, reading) = (Arc::clone(&state.stale_pins), Arc::clone(&client));
        let worker = tokio::task::spawn_blocking(move || {
            let limits = SendLimits::default();
            PinnedSender::new(&gen, &stale, &limits, &tx, &reading).push("chunk".into())
        });
        for _ in 0..5 {
            let (before, end) = (progressed(&state), Instant::now() + GUARD / 4);
            client.piece_taken();
            while progressed(&state) == before {
                assert!(!worker.is_finished(), "cut off while reading");
                assert!(Instant::now() < end, "reading does not count as progress");
                tokio::time::sleep(STREAM_SEND_POLL).await;
            }
            skip(&state, LIMIT * 3 / 4);
        }
        rx.recv().await;
        assert_eq!(worker.await.unwrap(), Ok(()));
    }

    /// The buffer counts what waits now: a chunk that was sent makes room for another.
    #[test]
    fn a_sent_chunk_makes_room_in_the_buffer() {
        let mut state = unbuffered(0, Some(Duration::ZERO));
        Arc::get_mut(&mut state.stale_pins)
            .expect("not serving yet")
            .buffer_bytes = 10;
        let gen = state.current();
        for i in 0.. {
            if state.ring().oldest_retained() > gen.number() {
                break;
            }
            let update = format!("INSERT DATA {{ <http://ex/w> <http://ex/q> {i} }}");
            state.apply_update(&update).unwrap();
        }
        let (tx, mut rx) = mpsc::channel(1);
        assert!(tx.try_send(StreamItem::Done).is_ok(), "fills the channel");
        let (limits, client) = (SendLimits::default(), ClientProgress::default());
        let mut sender = PinnedSender::new(&gen, &state.stale_pins, &limits, &tx, &client);
        let mut push = |bytes: usize| sender.push("x".repeat(bytes));
        assert_eq!(push(4), Ok(()));
        assert_eq!(push(6), Ok(()), "exactly full");
        rx.try_recv().unwrap();
        assert_eq!(push(4), Ok(()), "4 bytes were sent");
        // One byte too many, and a client that takes nothing is cut off at once here.
        assert_eq!(push(1), Err(SendStop::Stalled));
        let left: Vec<usize> = sender.finish().iter().map(Bytes::len).collect();
        assert_eq!(left, [6, 4, 1]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn without_a_limit_a_paused_client_is_never_cut_off() {
        let state = unbuffered(0, None);
        let url = listen(&state).await;
        let reader = idle_readers(&state, &url, 1).await.remove(0);
        write_until(&state, "the generation is not superseded", |_| true).await;
        pause(&state).await;
        assert_eq!(rows(&reader.bytes().await.unwrap()), MANY_ROWS);
    }

    /// The limit starts only when writes have superseded the generation: until then a pause
    /// costs nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pausing_on_a_retained_generation_is_free() {
        let state = unbuffered(0, Some(LIMIT));
        let url = listen(&state).await;
        let reader = open(&url, SELECT, "application/sparql-results+json").await;
        pause(&state).await;
        assert_eq!(rows(&reader.bytes().await.unwrap()), MANY_ROWS);
    }

    /// A permit is held only during a long pause: reading again returns it, and so does a
    /// disconnect, which also releases the generation.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_client_returns_its_permit_when_it_reads_again_or_disconnects() {
        let state = unbuffered(1, Some(LIMIT));
        let url = listen(&state).await;
        let mut reader = idle_readers(&state, &url, 1).await.remove(0);
        let paused = |s: &AppState| {
            skip(s, LIMIT);
            free_permits(s) == 0
        };
        write_until(&state, "no permit taken", paused).await;
        read_until_seen(&state, &mut reader).await;
        assert_eq!(free_permits(&state), 1, "the client reads again");
        assert_eq!(state.stream_workers_in_flight(), 1, "still evaluating");
        write_until(&state, "no permit taken again", paused).await;
        drop(reader);
        write_until(&state, "the disconnected reader holds on", |s| {
            free_permits(s) == 1 && live(s) == retained(s)
        })
        .await;
    }

    /// The other formats evaluate to owned terms first, so no slow reader holds a generation.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn materialised_formats_release_the_generation_before_sending() {
        let state = state(0, ROWS);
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

    /// A worker can outlive the server for a moment. A restart in the same process must still
    /// be able to open the durable store.
    #[cfg(feature = "backup")]
    #[test]
    fn a_streaming_worker_does_not_keep_the_durable_store_open() {
        let dir = std::env::temp_dir().join(format!("sparq-stream-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let start = || {
            let config = ServerConfig {
                persist_dir: Some(dir.clone()),
                ..ServerConfig::default()
            };
            AppState::try_with_config(Graph::load_str("", "ntriples").unwrap(), config)
        };
        let state = start().unwrap();
        let held_by_worker = Arc::clone(&state.stale_pins);
        drop(state);
        let reopened = start().map(drop);
        drop(held_by_worker);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(dir.with_extension("lock"));
        reopened.expect("the store is still locked");
    }
}

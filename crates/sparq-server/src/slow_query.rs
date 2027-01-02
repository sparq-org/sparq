//! Opt-in slow-query log ([`AppState::with_slow_query_log`](crate::AppState), `--slow-query-ms`):
//! the slowest queries and updates this server ran, with the plan of each, at the write-gated
//! `GET /admin/slow-queries`.
//!
//! A [`Timer`] starts in `run_query_pinned` and records when it is dropped. An answer produced
//! on the request thread therefore needs no hook of its own. A query that goes to a worker
//! hands the timer over ([`Timer::hand_off`]) and the clock restarts there, so the wait for a
//! blocking-pool thread does not count. Neither does the time a streaming worker is blocked on
//! a client that reads slowly ([`Timer::stall_counter`]). An update is timed on the writer
//! thread, without the wait in the write queue, and recorded once its batch is sealed
//! ([`Timer::hold`]): the writer may have to replay it.
//!
//! A query past the threshold is planned again (never executed again) on the blocking pool,
//! off the response path. Planning has no deadline or admission slot of its own, so there is
//! at most one plan in the making, and none for a query with a dataset clause: that would
//! merge the dataset a second time. The query text and the plan labels follow
//! `ServerConfig::redact_logs`, applied when the entry is made: with redaction on, the
//! text is never retained.
//!
//! Built on the `explain-json` feature (the ring and the plan tree live there). Without it the
//! same names exist, but no log can be created.

#[cfg(feature = "explain-json")]
mod log {
    use std::borrow::Cow;
    use std::fmt::Write as _;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, Weak};
    use std::time::{Duration, Instant};

    use axum::extract::State;
    use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
    use axum::response::{IntoResponse, Response};
    use sparq_core::json::push_string;
    use sparq_core::Graph;
    use sparq_engine::{PlanNode, SlowQuery, SlowQueryRing};
    use sparq_serve::Generation;

    use crate::http::{auth_gate, json_error, text_response, with_extensions, Operation};
    use crate::{AppState, PinnedGen};

    /// Upper bound on the configured ring size.
    pub(crate) const MAX_RING: usize = 1024;
    /// Longest query text kept, in bytes.
    const MAX_TEXT: usize = 4096;
    /// Longest operator label kept, in bytes.
    const MAX_LABEL: usize = 256;
    /// Most operators kept of one plan.
    const MAX_NODES: usize = 128;
    /// Deepest plan kept. A level takes two of JSON nesting, and common parsers refuse 128.
    const MAX_DEPTH: usize = 48;
    /// Operators standing in for the plan of an entry that has none.
    const UPDATE: &str = "Update";
    const DATASET_CLAUSE: &str = "Unplanned (dataset clause)";
    const RELEASED: &str = "Unplanned (store changed since)";
    const PLANNER_BUSY: &str = "Unplanned (planner busy)";
    const PLANNER_ERROR: &str = "Unplanned (planner error)";

    pub(crate) struct SlowQueryLog {
        /// Stamps an entry when it is pushed, once its plan is made.
        ring: Mutex<SlowQueryRing>,
        capacity: usize,
        threshold: Duration,
        redact: bool,
        /// Every operation over the threshold, retained in the ring or not.
        total: AtomicU64,
        /// Held by the one plan in the making.
        planning: AtomicBool,
    }

    impl SlowQueryLog {
        pub(crate) fn new(threshold: Duration, capacity: usize, redact: bool) -> Arc<Self> {
            let capacity = capacity.clamp(1, MAX_RING);
            Arc::new(Self {
                ring: Mutex::new(SlowQueryRing::new(capacity)),
                capacity,
                threshold,
                redact,
                total: AtomicU64::new(0),
                planning: AtomicBool::new(false),
            })
        }

        /// Times a read. `dataset`: the query has a dataset clause, its own or the protocol's.
        pub(crate) fn time_query<'a>(
            self: &Arc<Self>,
            sparql: &'a str,
            dataset: bool,
            gen: &PinnedGen,
        ) -> Timer<'a> {
            Job {
                log: Arc::clone(self),
                sparql: Cow::Borrowed(sparql),
                snapshot: if dataset {
                    Err(DATASET_CLAUSE)
                } else {
                    Ok(PinnedGen::clone(gen))
                },
                released: None,
            }
            .start()
        }

        /// Times an update on the writer thread.
        pub(crate) fn time_update<'a>(self: &Arc<Self>, sparql: &'a str) -> Timer<'a> {
            Job {
                log: Arc::clone(self),
                sparql: Cow::Borrowed(sparql),
                snapshot: Err(UPDATE),
                released: None,
            }
            .start()
        }

        fn ring(&self) -> MutexGuard<'_, SlowQueryRing> {
            self.ring.lock().unwrap_or_else(|p| p.into_inner())
        }

        /// Whether the ring would keep an entry this slow (so a plan is worth building).
        fn admits(&self, nanos: u64) -> bool {
            let ring = self.ring();
            ring.len() < self.capacity
                || ring.slowest().last().is_some_and(|q| nanos > q.total_nanos)
        }

        fn to_json(&self) -> String {
            // Render with the lock released: every operation over the threshold takes it.
            let entries = self.ring().slowest_with_time();
            let mut out = format!(
                "{{\"thresholdMs\":{},\"capacity\":{},\"queries\":[",
                self.threshold.as_millis(),
                self.capacity
            );
            for (i, (q, at)) in entries.iter().enumerate() {
                out.push_str(if i > 0 { ",{\"query\":" } else { "{\"query\":" });
                push_string(&mut out, &q.sparql);
                let _ = write!(
                    out,
                    ",\"durationMs\":{:.3},\"recordedUnixMs\":{at},\"plan\":{}}}",
                    q.total_nanos as f64 / 1e6,
                    q.plan.to_json()
                );
            }
            out.push_str("]}");
            out
        }

        /// The `/metrics` lines, present only while the log is on.
        pub(crate) fn render_metrics(&self, out: &mut String) {
            let _ = write!(
                out,
                "# HELP sparq_slow_queries_total Queries and updates slower than --slow-query-ms.\n\
                 # TYPE sparq_slow_queries_total counter\n\
                 sparq_slow_queries_total {}\n",
                self.total.load(Ordering::Relaxed)
            );
        }
    }

    /// One operation to time: what [`Timer`] needs to record it.
    pub(crate) struct Job<'a> {
        log: Arc<SlowQueryLog>,
        sparql: Cow<'a, str>,
        /// What to plan against, or the operator to record instead of a plan.
        snapshot: Result<PinnedGen, &'static str>,
        /// Set by [`Timer::release_snapshot`]: the snapshot, if something else still keeps it.
        released: Option<Weak<Generation<Graph>>>,
    }

    /// A job handed to a worker.
    pub(crate) type Queued = Job<'static>;

    impl<'a> Job<'a> {
        pub(crate) fn start(self) -> Timer<'a> {
            Timer {
                job: Some(self),
                stalled: None,
                started: Instant::now(),
            }
        }

        fn into_owned(self) -> Queued {
            Job {
                log: self.log,
                sparql: Cow::Owned(self.sparql.into_owned()),
                snapshot: self.snapshot,
                released: self.released,
            }
        }

        /// Counts an operation over the threshold, and records it if the ring would keep it.
        fn over(mut self, nanos: u64) {
            self.log.total.fetch_add(1, Ordering::Relaxed);
            if !self.log.admits(nanos) {
                return;
            }
            if let Some(gen) = self.released.take().and_then(|gen| gen.upgrade()) {
                self.snapshot = Ok(gen);
            }
            if self.snapshot.is_ok() {
                if let Some(slot) = PlanSlot::take(&self.log) {
                    // The caller may still have to return the response, so plan elsewhere.
                    let job = self.into_owned();
                    let record = move || job.record(nanos, Some(slot));
                    return match tokio::runtime::Handle::try_current() {
                        Ok(rt) => drop(rt.spawn_blocking(record)),
                        Err(_) => record(),
                    };
                }
                self.snapshot = Err(PLANNER_BUSY);
            }
            self.record(nanos, None);
        }

        /// Builds the entry and offers it to the ring. `slot` is held while it plans.
        fn record(self, total_nanos: u64, slot: Option<PlanSlot>) {
            let plan = match &self.snapshot {
                Err(why) => leaf(*why),
                Ok(gen) => {
                    let planned = with_extensions(|| {
                        sparq_engine::explain_plan(gen.snapshot(), &self.sparql)
                    });
                    match planned {
                        Ok(plan) => bounded(plan, self.log.redact, MAX_DEPTH, &mut { MAX_NODES }),
                        // The planner's message can quote the query.
                        Err(_) => leaf(PLANNER_ERROR),
                    }
                }
            };
            drop(slot);
            // Trimmed, as in the running-query registry and the audit log: one query has the
            // same fingerprint everywhere.
            let text = self.sparql.trim();
            let sparql = if self.log.redact {
                crate::redact::placeholder(text)
            } else {
                truncated(text, MAX_TEXT)
            };
            // The row count is not known here (a streamed result is not counted) or reported.
            self.log.ring().push(SlowQuery {
                sparql,
                plan,
                total_nanos,
                total_rows: 0,
            });
        }
    }

    /// The right to build a plan, until dropped.
    struct PlanSlot(Arc<SlowQueryLog>);

    impl PlanSlot {
        fn take(log: &Arc<SlowQueryLog>) -> Option<Self> {
            let taken = log.planning.swap(true, Ordering::Acquire);
            (!taken).then(|| Self(Arc::clone(log)))
        }
    }

    impl Drop for PlanSlot {
        fn drop(&mut self) {
            self.0.planning.store(false, Ordering::Release);
        }
    }

    /// An operation over the threshold that is not recorded yet.
    pub(crate) struct Held(Queued, u64);

    impl Held {
        pub(crate) fn record(self) {
            self.0.over(self.1);
        }
    }

    /// Records its operation when dropped, if that took longer than the threshold.
    pub(crate) struct Timer<'a> {
        /// `None` once handed off.
        job: Option<Job<'a>>,
        /// Nanoseconds spent blocked on the client.
        stalled: Option<Arc<AtomicU64>>,
        started: Instant,
    }

    impl Timer<'_> {
        /// Gives the operation to a worker, which restarts the clock with [`Job::start`].
        pub(crate) fn hand_off(mut self) -> Queued {
            let job = self.job.take().expect("a timer is handed off once");
            job.into_owned()
        }

        /// Stops the clock but leaves it to the caller to record the operation.
        pub(crate) fn hold(mut self) -> Option<Held> {
            let (job, nanos) = self.stop()?;
            Some(Held(job.into_owned(), nanos))
        }

        /// Stops keeping the snapshot in memory. A worker calls this when it releases its own
        /// pin, so that a slow client cannot hold a superseded generation through the timer.
        pub(crate) fn release_snapshot(&mut self) {
            let Some(job) = &mut self.job else { return };
            if let Ok(gen) = &job.snapshot {
                job.released = Some(Arc::downgrade(gen));
                job.snapshot = Err(RELEASED);
            }
        }

        /// Where the worker adds the time it waits for the client.
        pub(crate) fn stall_counter(&mut self) -> Arc<AtomicU64> {
            Arc::clone(self.stalled.get_or_insert_default())
        }
    }

    impl<'a> Timer<'a> {
        /// The job and its time in nanoseconds, if that is over the threshold.
        fn stop(&mut self) -> Option<(Job<'a>, u64)> {
            let job = self.job.take()?;
            let stalled = self
                .stalled
                .as_ref()
                .map_or(0, |s| s.load(Ordering::Relaxed));
            let took = self
                .started
                .elapsed()
                .saturating_sub(Duration::from_nanos(stalled));
            (took >= job.log.threshold && !std::thread::panicking())
                .then(|| (job, u64::try_from(took.as_nanos()).unwrap_or(u64::MAX)))
        }
    }

    impl Drop for Timer<'_> {
        fn drop(&mut self) {
            if let Some((job, nanos)) = self.stop() {
                job.over(nanos);
            }
        }
    }

    fn leaf(operator: impl Into<String>) -> PlanNode {
        PlanNode {
            operator: operator.into(),
            estimated: None,
            actual: None,
            nanos: None,
            q_error: None,
            children: Vec::new(),
        }
    }

    /// `plan` cut to `depth` levels and `left` operators in total. With `redact`, a label keeps
    /// only its leading word (`BGP`, `Extend`): what follows can name variables and constants of
    /// the query.
    fn bounded(plan: PlanNode, redact: bool, depth: usize, left: &mut usize) -> PlanNode {
        *left = left.saturating_sub(1);
        let operator = if redact {
            plan.operator
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .collect()
        } else {
            truncated(&plan.operator, MAX_LABEL)
        };
        let mut children = Vec::new();
        for child in plan.children {
            if *left == 0 || depth <= 1 {
                children.push(leaf("(more operators not kept)"));
                break;
            }
            children.push(bounded(child, redact, depth - 1, left));
        }
        PlanNode {
            operator,
            children,
            ..plan
        }
    }

    /// At most `max` bytes of `text`, marked if cut.
    fn truncated(text: &str, max: usize) -> String {
        if text.len() <= max {
            return text.to_owned();
        }
        let end = (0..=max)
            .rev()
            .find(|&i| text.is_char_boundary(i))
            .unwrap_or(0);
        format!("{}… (cut from {} bytes)", &text[..end], text.len())
    }

    /// The log if it is on and the caller passes the admin gate of `POST /admin/compact`.
    fn admit<'a>(
        state: &'a AppState,
        headers: &HeaderMap,
    ) -> Result<&'a Arc<SlowQueryLog>, Response> {
        let Some(log) = state.slow_queries() else {
            return Err(json_error(StatusCode::NOT_FOUND, "not found"));
        };
        match auth_gate(state.config(), headers, Operation::Write) {
            Some(refused) => Err(refused),
            None => Ok(log),
        }
    }

    /// `GET /admin/slow-queries`: the retained operations, slowest first.
    pub(crate) async fn list(State(state): State<AppState>, headers: HeaderMap) -> Response {
        let log = match admit(&state, &headers) {
            Ok(log) => Arc::clone(log),
            Err(refused) => return refused,
        };
        let Ok(body) = tokio::task::spawn_blocking(move || log.to_json()).await else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "listing failed");
        };
        let mut resp = text_response(StatusCode::OK, "application/json", body, false);
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        resp
    }

    /// `DELETE /admin/slow-queries`: empties the log. The metrics counter keeps its value.
    pub(crate) async fn clear(State(state): State<AppState>, headers: HeaderMap) -> Response {
        match admit(&state, &headers) {
            Ok(log) => {
                *log.ring() = SlowQueryRing::new(log.capacity);
                StatusCode::NO_CONTENT.into_response()
            }
            Err(refused) => refused,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_plan_is_cut_to_the_operator_cap() {
            let mut plan = leaf("Union");
            plan.children = (0..500).map(|_| leaf("BGP (1 patterns)")).collect();
            let kept = bounded(plan, false, MAX_DEPTH, &mut { MAX_NODES });
            // The root, MAX_NODES - 1 inputs and the marker.
            assert_eq!(kept.children.len(), MAX_NODES);
            assert_eq!(
                kept.children[MAX_NODES - 1].operator,
                "(more operators not kept)"
            );
        }

        #[test]
        fn a_deep_plan_is_cut_too() {
            let mut plan = leaf("BGP");
            for _ in 0..500 {
                plan = PlanNode {
                    children: vec![plan],
                    ..leaf("Filter")
                };
            }
            let kept = bounded(plan, false, MAX_DEPTH, &mut { MAX_NODES });
            let mut depth = 1;
            let mut node = &kept;
            while let Some(child) = node.children.first() {
                depth += 1;
                node = child;
            }
            // The levels kept and the marker.
            assert_eq!(depth, MAX_DEPTH + 1);
            assert_eq!(node.operator, "(more operators not kept)");
        }

        /// A plan as deep as allowed is whole, and what is cut is cut in the branch it is in.
        #[test]
        fn a_plan_within_its_limits_is_whole() {
            let node = |operator: &str, children| PlanNode {
                children,
                ..leaf(operator)
            };
            let plan = || {
                let left = node("Filter", vec![node("BGP", vec![leaf("Scan")])]);
                node("Join", vec![left, leaf("Values")])
            };
            let labels = |depth, mut left| {
                fn write(plan: &PlanNode, out: &mut String) {
                    out.push_str(&plan.operator);
                    for child in &plan.children {
                        out.push('(');
                        write(child, out);
                        out.push(')');
                    }
                }
                let mut out = String::new();
                write(&bounded(plan(), false, depth, &mut left), &mut out);
                out.replace("(more operators not kept)", "…")
            };
            assert_eq!(labels(4, 5), "Join(Filter(BGP(Scan)))(Values)");
            assert_eq!(labels(3, 5), "Join(Filter(BGP(…)))(Values)");
            assert_eq!(labels(2, 5), "Join(Filter(…))(Values)");
            assert_eq!(labels(1, 5), "Join(…)");
            assert_eq!(labels(4, 4), "Join(Filter(BGP(Scan)))(…)");
            assert_eq!(labels(4, 2), "Join(Filter(…))(…)");
        }

        fn entry(sparql: &str, total_nanos: u64) -> SlowQuery {
            SlowQuery {
                sparql: sparql.into(),
                plan: leaf("BGP"),
                total_nanos,
                total_rows: 0,
            }
        }

        #[test]
        fn a_full_ring_admits_only_what_is_slower_than_its_last() {
            let log = SlowQueryLog::new(Duration::ZERO, 2, false);
            assert!(log.admits(0));
            log.ring().push(entry("a", 7));
            assert!(log.admits(0), "there is room");
            log.ring().push(entry("b", 5));
            assert_eq!([4, 5, 6, 8].map(|n| log.admits(n)), [false, false, true, true]);
        }

        #[test]
        fn the_ring_size_is_kept_in_bounds() {
            for (asked, kept) in [(0, 1), (1, 1), (MAX_RING, MAX_RING), (MAX_RING + 1, MAX_RING)] {
                assert_eq!(SlowQueryLog::new(Duration::ZERO, asked, false).capacity, kept);
            }
        }

        #[test]
        fn the_list_and_the_counter_are_written_out() {
            let log = SlowQueryLog::new(Duration::from_millis(250), 3, false);
            let empty = r#"{"thresholdMs":250,"capacity":3,"queries":[]}"#;
            assert_eq!(log.to_json(), empty);
            log.ring().push(entry("ASK { \"x\" }", 1_234_567));
            log.ring().push(entry("SELECT", 2_000_000_000));
            let mut json: serde_json::Value = serde_json::from_str(&log.to_json()).unwrap();
            for query in json["queries"].as_array_mut().unwrap() {
                let at = query.as_object_mut().unwrap().remove("recordedUnixMs");
                assert!(at.unwrap().as_u64().unwrap() > 1_600_000_000_000);
                assert_eq!(query["plan"]["operator"], "BGP");
                query.as_object_mut().unwrap().remove("plan");
            }
            assert_eq!(
                json["queries"],
                serde_json::json!([
                    { "query": "SELECT", "durationMs": 2000.0 },
                    { "query": "ASK { \"x\" }", "durationMs": 1.235 }
                ])
            );
            log.total.store(4, Ordering::Relaxed);
            let mut metrics = String::new();
            log.render_metrics(&mut metrics);
            assert_eq!(
                metrics,
                "# HELP sparq_slow_queries_total Queries and updates slower than --slow-query-ms.\n\
                 # TYPE sparq_slow_queries_total counter\n\
                 sparq_slow_queries_total 4\n"
            );
        }

        fn state() -> AppState {
            let graph = sparq_core::Graph::load_str("", "turtle").unwrap();
            AppState::new(graph).with_slow_query_log(Duration::from_nanos(1), 8)
        }

        /// The time a worker waited for the client is not the query's.
        #[test]
        fn waiting_for_the_client_is_taken_off() {
            let log = SlowQueryLog::new(Duration::from_secs(60), 2, false);
            let started = Instant::now() - Duration::from_secs(100);
            let took = |waited: u64| {
                let mut timer = log.time_update("");
                timer.started = started;
                timer.stall_counter().store(waited * 1_000_000_000, Ordering::Relaxed);
                // The same counter again, not a new one.
                timer.stall_counter().fetch_add(1_000_000_000, Ordering::Relaxed);
                timer.hold().map(|Held(_, nanos)| nanos / 1_000_000_000)
            };
            assert!(took(9).is_some_and(|seconds| (90..100).contains(&seconds)));
            assert_eq!(took(99), None);
        }

        #[test]
        fn one_plan_at_a_time() {
            let state = state();
            let log = state.slow_queries().unwrap();
            // Outside a runtime the entry is made before the timer is gone.
            let run = || {
                drop(log.time_query("ASK {}", false, &state.current()));
                let last = log.ring().slowest_with_time();
                *log.ring() = SlowQueryRing::new(8);
                assert_eq!(last.len(), 1);
                last[0].0.plan.operator.clone()
            };
            let slot = PlanSlot::take(log).unwrap();
            assert_eq!(run(), PLANNER_BUSY);
            drop(slot);
            for _ in 0..2 {
                assert!(!run().starts_with("Unplanned"));
            }
        }

        #[test]
        fn a_released_snapshot_is_planned_only_while_the_store_keeps_it() {
            let state = state();
            let log = state.slow_queries().unwrap();
            let run = |supersede: bool| {
                let gen = state.current();
                let holders = Arc::strong_count(&gen);
                let mut timer = log.time_query("ASK {}", false, &gen);
                assert_eq!(Arc::strong_count(&gen), holders + 1);
                timer.release_snapshot();
                assert_eq!(Arc::strong_count(&gen), holders);
                let kept = Arc::downgrade(&gen);
                drop(gen);
                for i in 0..100 {
                    if !supersede || kept.strong_count() == 0 {
                        break;
                    }
                    let update = format!("INSERT DATA {{ <http://ex/s> <http://ex/p> {i} }}");
                    state.apply_update(&update).unwrap();
                }
                *log.ring() = SlowQueryRing::new(8);
                drop(timer);
                // The writer thread may still be recording the updates.
                let entries = log.ring().slowest_with_time();
                let mut operators = entries.iter().map(|(q, _)| q.plan.operator.clone());
                operators.find(|o| o != UPDATE).expect("the query is recorded")
            };
            assert!(!run(false).starts_with("Unplanned"));
            assert_eq!(run(true), RELEASED);
        }

        /// The ring is locked for as long as this runs: a list made on the runtime's only
        /// thread would block it until the lock's holder gives up.
        #[tokio::test]
        async fn the_list_is_made_off_the_async_thread() {
            let state = state();
            let log = Arc::clone(state.slow_queries().unwrap());
            let (locked, is_locked) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel::<()>();
            let holder = std::thread::spawn(move || {
                let _ring = log.ring();
                locked.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(5)).is_ok()
            });
            is_locked.recv().unwrap();
            let list = tokio::spawn(list(State(state), HeaderMap::new()));
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = release.send(());
            assert!(holder.join().unwrap(), "the runtime was blocked");
            assert_eq!(list.await.unwrap().status(), StatusCode::OK);
        }

        #[test]
        fn labels_keep_only_the_operator_name_when_redacted() {
            let label = "Extend (BIND ?alice)";
            assert_eq!(bounded(leaf(label), true, 9, &mut 9).operator, "Extend");
            assert_eq!(bounded(leaf(label), false, 9, &mut 9).operator, label);
        }

        #[test]
        fn text_is_cut_on_a_character_boundary() {
            assert_eq!(truncated("abc", 3), "abc");
            assert_eq!(truncated("aéb", 2), "a… (cut from 4 bytes)");
        }
    }
}

#[cfg(not(feature = "explain-json"))]
mod log {
    use std::sync::{atomic::AtomicU64, Arc};

    /// Never created, so an `Option` of it is always `None`.
    pub(crate) enum SlowQueryLog {}
    pub(crate) enum Queued {}
    pub(crate) enum Timer {}
    pub(crate) enum Held {}

    impl SlowQueryLog {
        pub(crate) fn time_query(&self, _: &str, _: bool, _: &crate::PinnedGen) -> Timer {
            match *self {}
        }
        pub(crate) fn time_update(&self, _: &str) -> Timer {
            match *self {}
        }
        pub(crate) fn render_metrics(&self, _: &mut String) {
            match *self {}
        }
    }
    impl Queued {
        pub(crate) fn start(self) -> Timer {
            match self {}
        }
    }
    impl Timer {
        pub(crate) fn hand_off(self) -> Queued {
            match self {}
        }
        pub(crate) fn hold(self) -> Option<Held> {
            match self {}
        }
        pub(crate) fn release_snapshot(&mut self) {
            match *self {}
        }
        pub(crate) fn stall_counter(&mut self) -> Arc<AtomicU64> {
            match *self {}
        }
    }
    impl Held {
        pub(crate) fn record(self) {
            match self {}
        }
    }
}

pub(crate) use log::*;

/// Shared by the handlers and the writer thread. Empty while the log is off.
pub(crate) type SlowQueries = std::sync::Arc<std::sync::OnceLock<std::sync::Arc<SlowQueryLog>>>;

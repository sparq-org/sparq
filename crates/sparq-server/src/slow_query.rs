//! Opt-in slow-query log (`--slow-query-ms` / `SPARQ_SLOW_QUERY_MS`): the slowest queries and
//! updates this server ran, with the plan of each, at the write-gated `GET /admin/slow-queries`.
//!
//! A [`Timer`] starts in `run_query_pinned` and records when it is dropped. An answer produced
//! on the request thread therefore needs no hook of its own. A query that goes to a worker
//! hands the timer over ([`Timer::hand_off`]) and the clock restarts there, so the wait for a
//! blocking-pool thread does not count. Neither does the time a streaming worker is blocked on
//! a client that reads slowly ([`Timer::stall_counter`]). An update is timed on the writer
//! thread, without the wait in the write queue.
//!
//! A query past the threshold is planned again (never executed again) on the blocking pool,
//! off the response path. The query text and the plan labels follow
//! `ServerConfig::redact_logs`, applied when the entry is made: with redaction on, the
//! text is never retained.
//!
//! Built on the `explain-json` feature (the ring and the plan tree live there). Without it the
//! same names exist, but no log can be created.

#[cfg(feature = "explain-json")]
mod log {
    use std::borrow::Cow;
    use std::fmt::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use axum::extract::State;
    use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
    use axum::response::{IntoResponse, Response};
    use sparq_core::json::push_string;
    use sparq_engine::{PlanNode, SlowQuery, SlowQueryRing};

    use crate::http::{auth_gate, json_error, text_response, with_extensions, Operation};
    use crate::{AppState, PinnedGen, ServerConfig};

    /// Upper bound on the configured ring size.
    pub(crate) const MAX_RING: usize = 1024;
    /// Longest query text kept, in bytes.
    const MAX_TEXT: usize = 4096;
    /// Longest operator label kept, in bytes.
    const MAX_LABEL: usize = 256;
    /// Most operators kept of one plan.
    const MAX_NODES: usize = 128;

    pub(crate) struct SlowQueryLog {
        ring: Mutex<SlowQueryRing>,
        capacity: usize,
        threshold: Duration,
        redact: bool,
        /// Every operation over the threshold, retained in the ring or not.
        total: AtomicU64,
    }

    impl SlowQueryLog {
        /// `None` unless a threshold is configured.
        pub(crate) fn from_config(config: &ServerConfig) -> Option<Arc<Self>> {
            let capacity = config.slow_query_ring.clamp(1, MAX_RING);
            config.slow_query_threshold.map(|threshold| {
                Arc::new(Self {
                    ring: Mutex::new(SlowQueryRing::new(capacity)),
                    capacity,
                    threshold,
                    redact: config.redact_logs,
                    total: AtomicU64::new(0),
                })
            })
        }

        /// Times a read. `rewritten` is the query with a protocol dataset override applied, if
        /// there is one: the plan must see the dataset that ran.
        pub(crate) fn time_query<'a>(
            self: &Arc<Self>,
            sparql: &'a str,
            rewritten: Option<String>,
            gen: &PinnedGen,
        ) -> Timer<'a> {
            Job {
                log: Arc::clone(self),
                sparql: Cow::Borrowed(sparql),
                planned: Some((rewritten, PinnedGen::clone(gen))),
            }
            .start()
        }

        /// Times an update on the writer thread. Its entry has no plan.
        pub(crate) fn time_update<'a>(self: &Arc<Self>, sparql: &'a str) -> Timer<'a> {
            Job {
                log: Arc::clone(self),
                sparql: Cow::Borrowed(sparql),
                planned: None,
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
            let mut out = format!(
                "{{\"thresholdMs\":{},\"capacity\":{},\"queries\":[",
                self.threshold.as_millis(),
                self.capacity
            );
            for (i, q) in self.ring().slowest().into_iter().enumerate() {
                out.push_str(if i > 0 { ",{\"query\":" } else { "{\"query\":" });
                push_string(&mut out, &q.sparql);
                let _ = write!(
                    out,
                    ",\"durationMs\":{:.3},\"finishedUnixMs\":{},\"plan\":{}}}",
                    q.total_nanos as f64 / 1e6,
                    q.finished_unix_ms,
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
        /// The dataset-rewritten text (if any) and the snapshot to plan against. `None`: an update.
        planned: Option<(Option<String>, PinnedGen)>,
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

        /// Builds the entry and offers it to the ring.
        fn record(self, total_nanos: u64, finished_unix_ms: u64) {
            let plan = match &self.planned {
                None => leaf("Update"),
                Some((rewritten, gen)) => {
                    let text = rewritten.as_deref().unwrap_or(&self.sparql);
                    match with_extensions(|| sparq_engine::explain_plan(gen.snapshot(), text)) {
                        Ok(plan) => bounded(plan, self.log.redact, &mut { MAX_NODES }),
                        // The planner's message can quote the query.
                        Err(_) => leaf("Unplanned"),
                    }
                }
            };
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
                finished_unix_ms,
            });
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
            Job {
                log: job.log,
                sparql: Cow::Owned(job.sparql.into_owned()),
                planned: job.planned,
            }
        }

        /// Where the worker adds the time it waits for the client.
        pub(crate) fn stall_counter(&mut self) -> Arc<AtomicU64> {
            Arc::clone(self.stalled.get_or_insert_default())
        }
    }

    impl Drop for Timer<'_> {
        fn drop(&mut self) {
            let Some(job) = self.job.take() else { return };
            let stalled = self
                .stalled
                .as_ref()
                .map_or(0, |s| s.load(Ordering::Relaxed));
            let took = self
                .started
                .elapsed()
                .saturating_sub(Duration::from_nanos(stalled));
            if took < job.log.threshold || std::thread::panicking() {
                return;
            }
            job.log.total.fetch_add(1, Ordering::Relaxed);
            let nanos = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
            if !job.log.admits(nanos) {
                return;
            }
            let finished = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |t| t.as_millis() as u64);
            if job.planned.is_none() {
                return job.record(nanos, finished);
            }
            // The caller may still have to return the response, so plan elsewhere.
            let job = Job {
                log: job.log,
                sparql: Cow::Owned(job.sparql.into_owned()),
                planned: job.planned,
            };
            match tokio::runtime::Handle::try_current() {
                Ok(rt) => drop(rt.spawn_blocking(move || job.record(nanos, finished))),
                Err(_) => job.record(nanos, finished),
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

    /// `plan` cut to `left` operators in total. With `redact`, a label keeps only its leading
    /// word (`BGP`, `Extend`): what follows can name variables and constants of the query.
    fn bounded(plan: PlanNode, redact: bool, left: &mut usize) -> PlanNode {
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
            if *left == 0 {
                children.push(leaf("(more operators not kept)"));
                break;
            }
            children.push(bounded(child, redact, left));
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
    fn admit<'a>(state: &'a AppState, headers: &HeaderMap) -> Result<&'a SlowQueryLog, Response> {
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
        let body = match admit(&state, &headers) {
            Ok(log) => log.to_json(),
            Err(refused) => return refused,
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
            let kept = bounded(plan, false, &mut { MAX_NODES });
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
            let kept = bounded(plan, false, &mut { MAX_NODES });
            let mut depth = 1;
            let mut node = &kept;
            while let Some(child) = node.children.first() {
                depth += 1;
                node = child;
            }
            assert_eq!(depth, MAX_NODES + 1);
        }

        #[test]
        fn labels_keep_only_the_operator_name_when_redacted() {
            let label = "Extend (BIND ?alice)";
            assert_eq!(bounded(leaf(label), true, &mut 9).operator, "Extend");
            assert_eq!(bounded(leaf(label), false, &mut 9).operator, label);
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

    impl SlowQueryLog {
        pub(crate) fn from_config(_: &crate::ServerConfig) -> Option<Arc<Self>> {
            None
        }
        pub(crate) fn time_query(&self, _: &str, _: Option<String>, _: &crate::PinnedGen) -> Timer {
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
        pub(crate) fn stall_counter(&mut self) -> Arc<AtomicU64> {
            match *self {}
        }
    }
}

pub(crate) use log::*;

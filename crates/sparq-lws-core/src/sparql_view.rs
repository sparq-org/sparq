//! One query over an authorized view of the storage: its bounds, how the view is collected and
//! answered, and the refusals. Shared by both protocol modes; each supplies its own
//! [`ViewSource`], which decides what the caller may read.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use oxrdf::NamedNode;

use crate::error::{ServerError, ServerResult};
use crate::ldp::content::{parse_to_triples, RdfFormat};
use crate::sparql_protocol::{self as protocol, AuthorizedDataset, ParsedQuery, ProtocolError};
use crate::store::READ_RACE_RETRIES;

/// How often a query collects its view beside concurrent changes before it makes them wait.
const OPTIMISTIC_ATTEMPTS: usize = 2;

/// The least a materialized row occupies in the engine, whatever its width: a row of more than four
/// ids takes a heap block as well. The engine's own byte estimate prices the ids alone, which are a
/// fraction of a narrow row.
const ROW_BYTES: usize = if usize::BITS == 64 { 32 } else { 24 };

/// What collecting a view may hold unless the operator sets the limit: 16 GiB, or the largest
/// allocation where addresses are 32 bits wide (2 GiB).
const DEFAULT_VIEW_BYTES: usize = if usize::BITS == 64 {
    16 << 30
} else {
    isize::MAX as usize
};

/// What one query may use. `Default` holds the defaults of the Solid mode, [`lws`](Self::lws)
/// those of the LWS mode.
#[derive(Debug, Clone)]
#[cfg_attr(target_arch = "wasm32", derive(Default))]
pub struct SparqlLimits {
    /// Maximum readable resources assembled by one query (507 past it). `None`, the Solid default,
    /// does not count them; the LWS default is 10000.
    pub max_resources: Option<usize>,
    /// Maximum authorized RDF bytes parsed by one query (413 past it). `None`, the Solid default,
    /// leaves them to `max_working_bytes`; the LWS default is 64 MiB.
    pub max_bytes: Option<usize>,
    /// Maximum bytes each stage of a query may hold (413 past it): the names and RDF documents
    /// collected, the N-Quads made of them, the rows and computed terms of one step of the
    /// evaluation, and a SELECT response. Rows count at 32 bytes or at the size of their ids, and
    /// a row of more than four columns takes more than either. Allocator overhead and the indexed
    /// dataset come on top, so set it well below what the host can spare.
    ///
    /// `None`, the default, bounds collecting the view alone: its names and documents, and the
    /// N-Quads, at 16 GiB each (2 GiB where addresses are 32 bits wide). The memory of evaluation is
    /// then not bounded; it stops at its next check after `timeout`. Any value set here, however
    /// high, disables the engine's plans that cannot count what they hold, so some queries run
    /// much slower.
    pub max_working_bytes: Option<usize>,
    /// Query assembly and evaluation deadline (default: server request timeout).
    /// `None` disables it; embedders may supply a shorter duration.
    #[cfg(not(target_arch = "wasm32"))]
    pub timeout: Option<std::time::Duration>,
    /// Maximum time a query may keep changes waiting while it assembles its view (503 past it),
    /// its own wait for the change in progress included. Must be positive and shorter than the
    /// two-second mutation admission wait of the LWS mode. The default is 500 ms in every mode.
    /// `None` leaves it to `timeout`, so one query can hold every change until its deadline; the
    /// LWS mode and read replicas refuse it.
    #[cfg(not(target_arch = "wasm32"))]
    pub barrier_budget: Option<std::time::Duration>,
}

/// The default of [`SparqlLimits::barrier_budget`].
#[cfg(not(target_arch = "wasm32"))]
const BARRIER_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(not(target_arch = "wasm32"))]
impl Default for SparqlLimits {
    fn default() -> Self {
        Self {
            max_resources: None,
            max_bytes: None,
            max_working_bytes: None,
            timeout: Some(std::time::Duration::from_secs(
                crate::overload::DEFAULT_REQUEST_TIMEOUT_SECS,
            )),
            barrier_budget: Some(BARRIER_BUDGET),
        }
    }
}

impl SparqlLimits {
    /// The defaults of a read replica in Solid mode. A query that keeps changes waiting there
    /// also keeps every read waiting for the writer's newest commit.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn replica() -> Self {
        Self {
            barrier_budget: Some(BARRIER_BUDGET),
            ..Self::default()
        }
    }

    /// The defaults of the LWS mode.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn lws() -> Self {
        Self {
            max_resources: Some(10_000),
            max_bytes: Some(64 << 20),
            ..Self::default()
        }
    }

    /// These limits, with each one that the environment sets replaced:
    /// - `SOLID_SERVER_LWS_SPARQL_MAX_RESOURCES`, `SOLID_SERVER_LWS_SPARQL_MAX_BYTES` and
    ///   `SOLID_SERVER_LWS_SPARQL_MAX_WORKING_BYTES`: positive integers;
    /// - `SOLID_SERVER_LWS_SPARQL_BARRIER_MS`: positive and less than 2000;
    /// - `SOLID_SERVER_REQUEST_TIMEOUT_SECS`: the deadline (`0` disables it).
    ///
    /// Both protocol modes read the same variables. An empty value means unset.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_env(self) -> Result<Self, String> {
        self.with_vars(&|key| std::env::var(key).ok())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn with_vars(self, var: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let positive = |key: &str| match var(key).as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(value) => value
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .map(Some)
                .ok_or(format!("{key} must be a positive integer")),
        };
        let limits = Self {
            max_resources: positive("SOLID_SERVER_LWS_SPARQL_MAX_RESOURCES")?
                .or(self.max_resources),
            max_bytes: positive("SOLID_SERVER_LWS_SPARQL_MAX_BYTES")?.or(self.max_bytes),
            max_working_bytes: positive("SOLID_SERVER_LWS_SPARQL_MAX_WORKING_BYTES")?
                .or(self.max_working_bytes),
            timeout: crate::overload::parse_request_timeout(var(
                crate::overload::ENV_REQUEST_TIMEOUT_SECS,
            )),
            barrier_budget: positive("SOLID_SERVER_LWS_SPARQL_BARRIER_MS")?
                .map(|ms| std::time::Duration::from_millis(ms as u64))
                .or(self.barrier_budget),
        };
        limits.validate()?;
        Ok(limits)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .barrier_budget
            .is_some_and(|budget| budget.is_zero() || budget >= crate::lws::LOCK_WAIT)
        {
            return Err(
                "SOLID_SERVER_LWS_SPARQL_BARRIER_MS must be positive and less than 2000 ms"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// What the engine may use. Any row or byte cap makes it decline plans, so there is none
    /// unless the operator set the working limit. The cancellation flag alone keeps it from
    /// allocating the whole output of a cross product up front.
    fn budget(&self, deadline: Deadline, cancelled: &Arc<AtomicBool>) -> sparq_engine::QueryBudget {
        let mut budget = deadline.budget().with_cancel(Arc::clone(cancelled));
        budget.max_bytes = self.max_working_bytes;
        budget.max_rows = self.max_working_bytes.map(|bytes| bytes / ROW_BYTES);
        budget
    }
}

/// Why a query was not answered. The one mapping from a query's failure to its response.
#[derive(Debug)]
pub(crate) enum QueryRefusal {
    /// The request, its negotiation or the storage.
    Server(ServerError),
    Timeout,
    Busy,
    TooManyResources,
    TooManyBytes,
    TooMuchWork,
    /// The evaluation task did not finish.
    Failed,
}

impl From<ServerError> for QueryRefusal {
    fn from(error: ServerError) -> Self {
        Self::Server(error)
    }
}

impl From<ProtocolError> for QueryRefusal {
    fn from(error: ProtocolError) -> Self {
        Self::Server(error.into())
    }
}

impl QueryRefusal {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::Server(error) => error.status(),
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Busy => StatusCode::SERVICE_UNAVAILABLE,
            Self::TooManyResources => StatusCode::INSUFFICIENT_STORAGE,
            Self::TooManyBytes | Self::TooMuchWork => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Failed => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// What the client is told. Storage diagnostics never become a query response; query syntax
    /// and negotiation errors concern only the supplied query and the caller's own view.
    pub(crate) fn detail(&self) -> Option<&str> {
        match self {
            Self::Server(
                ServerError::BadRequest(message) | ServerError::UnsupportedMediaType(message),
            ) => Some(message),
            Self::Busy => Some("the storage is too busy to assemble a consistent view now"),
            Self::TooManyResources => Some("query resource limit exceeded"),
            Self::TooManyBytes => Some("query RDF byte limit exceeded"),
            Self::TooMuchWork => Some("query working set limit exceeded"),
            Self::Server(_) | Self::Timeout | Self::Failed => None,
        }
    }

    /// Mark `response`, which carries this refusal, as worth retrying when it is.
    pub(crate) fn mark(&self, mut response: Response) -> Response {
        if matches!(
            self,
            Self::Busy | Self::Server(ServerError::ResourceChanged)
        ) {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
        }
        response
    }
}

impl IntoResponse for QueryRefusal {
    fn into_response(self) -> Response {
        if let Self::Server(error) = self {
            return error.into_response();
        }
        let status = self.status();
        let text = self
            .detail()
            .or(status.canonical_reason())
            .unwrap_or_default()
            .to_owned();
        self.mark((status, text).into_response())
    }
}

/// The resources one caller may read, collected from one storage generation. It owns everything
/// parsing and evaluation need, so changes proceed while they run.
pub(crate) struct View {
    max_resources: usize,
    max_bytes: usize,
    max_working_bytes: usize,
    rdf_bytes: usize,
    held_bytes: usize,
    graph_names: Vec<String>,
    documents: Vec<Document>,
}

struct Document {
    scope: usize,
    name: NamedNode,
    format: RdfFormat,
    body: Bytes,
}

impl View {
    pub(crate) fn new(limits: &SparqlLimits) -> Self {
        Self {
            max_resources: limits.max_resources.unwrap_or(usize::MAX),
            max_bytes: limits.max_bytes.unwrap_or(usize::MAX),
            max_working_bytes: limits.max_working_bytes.unwrap_or(DEFAULT_VIEW_BYTES),
            rdf_bytes: 0,
            held_bytes: 0,
            graph_names: Vec::new(),
            documents: Vec::new(),
        }
    }

    /// Count `bytes` that collecting the view keeps in memory.
    pub(crate) fn hold(&mut self, bytes: usize) -> Result<(), QueryRefusal> {
        self.held_bytes = self.held_bytes.saturating_add(bytes);
        if self.held_bytes > self.max_working_bytes {
            return Err(QueryRefusal::TooMuchWork);
        }
        Ok(())
    }

    /// Count `copies` of `name` that collecting the view keeps in memory.
    pub(crate) fn hold_name(&mut self, name: &str, copies: usize) -> Result<(), QueryRefusal> {
        self.hold((name.len() + std::mem::size_of::<String>()) * copies)
    }

    /// Admit a resource the caller may read as the named graph `name`, with its RDF document when
    /// it has one. Every admitted byte counts, those of a malformed document included.
    pub(crate) fn admit(
        &mut self,
        name: NamedNode,
        document: Option<(RdfFormat, Bytes)>,
    ) -> Result<(), QueryRefusal> {
        let bytes = document.as_ref().map_or(0, |(_, body)| body.len());
        if bytes > self.max_bytes - self.rdf_bytes {
            return Err(QueryRefusal::TooManyBytes);
        }
        if self.graph_names.len() >= self.max_resources {
            return Err(QueryRefusal::TooManyResources);
        }
        self.hold(bytes)?;
        self.hold_name(name.as_str(), 1 + usize::from(document.is_some()))?;
        self.rdf_bytes += bytes;
        let scope = self.graph_names.len();
        self.graph_names.push(name.as_str().to_owned());
        if let Some((format, body)) = document {
            self.documents.push(Document {
                scope,
                name,
                format,
                body,
            });
        }
        Ok(())
    }

    /// Parse the admitted documents, until `stopped`.
    fn parse(
        mut self,
        surface: Surface,
        stopped: impl Fn() -> bool,
    ) -> Result<AuthorizedDataset, QueryRefusal> {
        let mut nquads = String::new();
        let mut malformed = BTreeSet::new();
        for Document {
            scope,
            name,
            format,
            body,
        } in self.documents
        {
            if stopped() {
                return Err(QueryRefusal::Timeout);
            }
            let Ok(triples) = parse_to_triples(format, &body, name.as_str()) else {
                malformed.insert(name.into_string());
                continue;
            };
            for triple in protocol::scope_blank_nodes(triples, scope) {
                protocol::write_quad(&mut nquads, &triple, &name);
                if nquads.len() > self.max_working_bytes {
                    return Err(QueryRefusal::TooMuchWork);
                }
            }
        }
        // Building the dataset takes most of the time of a simple query, and cannot be stopped.
        if stopped() {
            return Err(QueryRefusal::Timeout);
        }
        if surface == Surface::Solid {
            self.graph_names.retain(|name| !malformed.contains(name));
        }
        Ok(protocol::dataset(&nquads, self.graph_names)?)
    }
}

/// Where the two modes' documented query behaviour differs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Surface {
    /// A malformed document is no graph, and `DESCRIBE` is refused.
    Solid,
    /// A malformed document is an empty graph, and only admitted graphs can be named.
    #[cfg(not(target_arch = "wasm32"))]
    Lws,
}

/// What a mode lets the caller read.
#[async_trait::async_trait]
pub(crate) trait ViewSource: Sync {
    const SURFACE: Surface;

    /// Collect the caller's view; `None` when a change overlapped, which discards the attempt,
    /// its error included, as soon as it is noticed. With `barrier`, further changes wait until
    /// this returns.
    async fn collect(
        &self,
        barrier: bool,
        deadline: Deadline,
    ) -> Option<Result<View, QueryRefusal>>;
}

/// One read of `resource` for a view: `None` when nothing is there. A version replaced while it
/// was read is read again, a bounded number of times. Any other failure refuses the query, which
/// would otherwise be answered without what could not be read. The refusal does not name the
/// resource; the server's log does, as the failure may last until an operator repairs it.
pub(crate) async fn read<T, F: Future<Output = ServerResult<T>>>(
    resource: &str,
    mut attempt: impl FnMut() -> F,
) -> Result<Option<T>, QueryRefusal> {
    let mut restarts = 0;
    loop {
        match attempt().await {
            Err(ServerError::ResourceChanged) if restarts < READ_RACE_RETRIES => restarts += 1,
            Err(ServerError::NotFound) => return Ok(None),
            Err(error) => {
                if !matches!(error, ServerError::ResourceChanged) {
                    eprintln!("  WARN: a query could not read {resource}: {error}");
                }
                return Err(error.into());
            }
            Ok(read) => return Ok(Some(read)),
        }
    }
}

/// What the CPU work of one query runs on.
pub(crate) struct CpuStage<'a> {
    pub(crate) slots: &'a CpuSlots,
    /// The request's share of its admission permit, when the server runs admission control.
    pub(crate) admission: Option<Admission>,
    #[cfg(test)]
    pub(crate) gates: CpuGates,
}

/// Answer `query` over the view `source` collects.
pub(crate) async fn answer<V: ViewSource>(
    source: &V,
    mut query: ParsedQuery,
    headers: &HeaderMap,
    limits: &SparqlLimits,
    deadline: Deadline,
    cpu: CpuStage<'_>,
) -> Result<Response, QueryRefusal> {
    let answered = deadline.bound(async {
        let view = collect(source, limits, deadline).await?;
        let headers = headers.clone();
        // The CPU work of an abandoned request ends at its next check.
        let abandoned = CancelOnDrop::default();
        let cancelled = Arc::clone(&abandoned.0);
        let budget = limits.budget(deadline, &cancelled);
        #[cfg(test)]
        let gates = cpu.gates;
        let work = move || {
            #[cfg(test)]
            CpuGate::wait(gates.parsing);
            let dataset = view.parse(V::SURFACE, || cancelled.load(Ordering::Relaxed))?;
            #[cfg(test)]
            CpuGate::wait(gates.evaluation);
            let lws = V::SURFACE != Surface::Solid;
            if lws {
                query.restrict_named(&dataset.graph_names);
            }
            protocol::evaluate(query, &dataset, &headers, &budget, lws)
        };
        let answer = cpu.slots.run(cpu.admission, work).await;
        if deadline.passed() {
            return Err(QueryRefusal::Timeout);
        }
        answer.ok_or(QueryRefusal::Failed)?
    });
    answered.await.unwrap_or(Err(QueryRefusal::Timeout))
}

/// The caller's view of one storage generation. Changes proceed beside the first attempts; when
/// they keep overlapping, a barrier holds them for at most the barrier budget, if there is one.
async fn collect(
    source: &impl ViewSource,
    limits: &SparqlLimits,
    deadline: Deadline,
) -> Result<View, QueryRefusal> {
    for attempt in 0.. {
        let collected = if attempt < OPTIMISTIC_ATTEMPTS {
            source.collect(false, deadline).await
        } else {
            platform::within_barrier_budget(limits, source.collect(true, deadline))
                .await
                .ok_or(QueryRefusal::Busy)?
        };
        if deadline.passed() {
            break;
        }
        if let Some(view) = collected {
            return view;
        }
        platform::yield_now().await;
    }
    Err(QueryRefusal::Timeout)
}

/// Raises the evaluation's cancellation flag when the request ends, answered or dropped.
#[derive(Default)]
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) use platform::{Admission, CpuSlots, Deadline};

#[cfg(not(target_arch = "wasm32"))]
mod platform {
    use super::SparqlLimits;
    use std::future::Future;
    use std::sync::Arc;
    use std::time::Instant;
    use tokio::sync::Semaphore;

    pub(crate) use crate::overload::AdmissionSlot as Admission;

    /// When a query must have been answered.
    #[derive(Clone, Copy)]
    pub(crate) struct Deadline(Option<Instant>);

    impl Deadline {
        pub(crate) fn new(limits: &SparqlLimits) -> Self {
            Self(
                limits
                    .timeout
                    .and_then(|within| Instant::now().checked_add(within)),
            )
        }

        pub(crate) fn passed(self) -> bool {
            self.0.is_some_and(|deadline| Instant::now() >= deadline)
        }

        pub(super) fn budget(self) -> sparq_engine::QueryBudget {
            let mut budget = sparq_engine::QueryBudget::unlimited();
            budget.deadline = self.0;
            budget
        }

        /// Run `work`, or `None` once the deadline has passed.
        pub(super) async fn bound<T>(self, work: impl Future<Output = T>) -> Option<T> {
            match self.0 {
                Some(deadline) => tokio::time::timeout_at(deadline.into(), work).await.ok(),
                None => Some(work.await),
            }
        }
    }

    pub(super) async fn within_barrier_budget<T>(
        limits: &SparqlLimits,
        work: impl Future<Output = T>,
    ) -> Option<T> {
        match limits.barrier_budget {
            Some(budget) => tokio::time::timeout(budget, work).await.ok(),
            None => Some(work.await),
        }
    }

    /// How many queries of one server may parse and evaluate at a time: one per processor.
    pub(crate) struct CpuSlots(pub(crate) Arc<Semaphore>);

    impl Default for CpuSlots {
        fn default() -> Self {
            let processors = std::thread::available_parallelism().map_or(1, usize::from);
            Self(Arc::new(Semaphore::new(processors)))
        }
    }

    impl CpuSlots {
        /// Run `work` off the request's worker thread once a slot is free; `None` when it
        /// panicked. It keeps the slot and `admission` until it ends, also after the request has.
        pub(super) async fn run<T: Send + 'static>(
            &self,
            admission: Option<Admission>,
            work: impl FnOnce() -> T + Send + 'static,
        ) -> Option<T> {
            let slot = Arc::clone(&self.0).acquire_owned().await.ok()?;
            let held = (slot, admission);
            tokio::task::spawn_blocking(move || {
                let _held = held;
                work()
            })
            .await
            .ok()
        }
    }

    pub(super) use tokio::task::yield_now;
}

/// The portable profile has no clock to wait on and one thread: only a working limit that was set
/// bounds an evaluation, and its CPU work runs in place, one query at a time.
#[cfg(target_arch = "wasm32")]
mod platform {
    use super::SparqlLimits;
    use std::future::Future;

    /// Never made: this profile has no admission control.
    #[derive(Clone)]
    pub(crate) enum Admission {}

    #[derive(Clone, Copy)]
    pub(crate) struct Deadline;

    impl Deadline {
        pub(crate) fn new(_: &SparqlLimits) -> Self {
            Self
        }

        pub(crate) fn passed(self) -> bool {
            false
        }

        pub(super) fn budget(self) -> sparq_engine::QueryBudget {
            sparq_engine::QueryBudget::unlimited()
        }

        pub(super) async fn bound<T>(self, work: impl Future<Output = T>) -> Option<T> {
            Some(work.await)
        }
    }

    pub(super) async fn within_barrier_budget<T>(
        _: &SparqlLimits,
        work: impl Future<Output = T>,
    ) -> Option<T> {
        Some(work.await)
    }

    #[derive(Default)]
    pub(crate) struct CpuSlots;

    impl CpuSlots {
        pub(super) async fn run<T>(
            &self,
            _: Option<Admission>,
            work: impl FnOnce() -> T,
        ) -> Option<T> {
            Some(work())
        }
    }

    pub(super) async fn yield_now() {}
}

/// Stops a query's CPU work where a test needs it.
#[cfg(test)]
pub(crate) struct CpuGate {
    pub(crate) entered: Arc<tokio::sync::Semaphore>,
    pub(crate) release: std::sync::mpsc::Receiver<()>,
}

#[cfg(test)]
impl CpuGate {
    fn wait(gate: Option<Self>) {
        if let Some(gate) = gate {
            gate.entered.add_permits(1);
            let _ = gate.release.recv_timeout(std::time::Duration::from_secs(5));
        }
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct CpuGates {
    pub(crate) parsing: Option<CpuGate>,
    pub(crate) evaluation: Option<CpuGate>,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::time::Duration;

    fn read(key: &str, value: &str) -> Result<SparqlLimits, String> {
        SparqlLimits::default().with_vars(&|name| (name == key).then(|| value.to_owned()))
    }

    #[test]
    fn the_environment_sets_each_limit() {
        const RESOURCES: &str = "SOLID_SERVER_LWS_SPARQL_MAX_RESOURCES";
        const BYTES: &str = "SOLID_SERVER_LWS_SPARQL_MAX_BYTES";
        const WORKING: &str = "SOLID_SERVER_LWS_SPARQL_MAX_WORKING_BYTES";
        const BARRIER: &str = "SOLID_SERVER_LWS_SPARQL_BARRIER_MS";
        const TIMEOUT: &str = "SOLID_SERVER_REQUEST_TIMEOUT_SECS";
        assert_eq!(read(RESOURCES, " 7 ").unwrap().max_resources, Some(7));
        assert_eq!(read(BYTES, "8").unwrap().max_bytes, Some(8));
        assert_eq!(read(WORKING, "9").unwrap().max_working_bytes, Some(9));
        assert_eq!(
            read(TIMEOUT, "9").unwrap().timeout,
            Some(Duration::from_secs(9))
        );
        assert_eq!(read(TIMEOUT, "0").unwrap().timeout, None);
        for ms in [1, 150, 500, 1999] {
            let limits = read(BARRIER, &ms.to_string()).unwrap();
            assert_eq!(limits.barrier_budget, Some(Duration::from_millis(ms)));
        }
        for key in [RESOURCES, BYTES, WORKING, BARRIER] {
            assert_defaults(read(key, " ").unwrap());
            for invalid in ["0", "-1", "1.5", "x"] {
                assert!(read(key, invalid).unwrap_err().contains(key));
            }
        }
        for invalid in ["2000", "2500"] {
            assert!(read(BARRIER, invalid).unwrap_err().contains(BARRIER));
        }
    }

    /// The Solid defaults: the deadline alone bounds an evaluation, the barrier budget how long
    /// a query holds changes.
    fn assert_defaults(limits: SparqlLimits) {
        assert_eq!(limits.max_resources, None);
        assert_eq!(limits.max_bytes, None);
        assert_eq!(limits.max_working_bytes, None);
        assert_eq!(limits.timeout, Some(Duration::from_secs(30)));
        assert_eq!(limits.barrier_budget, Some(Duration::from_millis(500)));
    }

    #[test]
    fn an_unset_variable_keeps_the_default_of_the_mode() {
        assert_defaults(SparqlLimits::default());
        let lws = SparqlLimits::lws().with_vars(&|_| None).unwrap();
        assert_eq!(lws.max_resources, Some(10_000));
        assert_eq!(lws.max_bytes, Some(64 << 20));
        assert_eq!(lws.max_working_bytes, None);
        assert_eq!(lws.barrier_budget, Some(Duration::from_millis(500)));
    }

    /// The engine declines plans under any row or byte cap, however high.
    #[test]
    fn only_a_working_limit_that_was_set_caps_the_evaluation() {
        let cancelled = Arc::default();
        for mut limits in [SparqlLimits::default(), SparqlLimits::lws()] {
            assert_eq!(View::new(&limits).max_working_bytes, 16 << 30);
            let budget = limits.budget(Deadline::new(&limits), &cancelled);
            assert_eq!((budget.max_rows, budget.max_bytes), (None, None));
            assert!(budget.deadline.is_some() && budget.cancel.is_some());
            limits.max_working_bytes = Some(16 << 30);
            let budget = limits.budget(Deadline::new(&limits), &cancelled);
            assert_eq!(budget.max_bytes, Some(16 << 30));
            assert_eq!(budget.max_rows, Some(1 << 29));
        }
    }

    #[test]
    fn what_a_view_holds_counts_against_the_working_limit() {
        let limits = SparqlLimits {
            max_working_bytes: Some(200),
            ..Default::default()
        };
        let name = || NamedNode::new_unchecked("urn:g");
        let document = |body: String| Some((RdfFormat::Turtle, Bytes::from(body)));
        let mut view = View::new(&limits);
        // The name is kept as the graph's and as the base of its document.
        let names = 2 * ("urn:g".len() + std::mem::size_of::<String>());
        view.hold(200 - names - 40).unwrap();
        view.admit(name(), document(" ".repeat(40))).unwrap();
        assert!(matches!(view.hold(1), Err(QueryRefusal::TooMuchWork)));

        // Few bytes to read, many once each abbreviated IRI is written out.
        let mut view = View::new(&limits);
        let expanding = format!("@prefix p: <urn:{}> . p:s p:p p:o .", "x".repeat(70));
        view.admit(name(), document(expanding)).unwrap();
        assert!(matches!(
            view.parse(Surface::Solid, || false),
            Err(QueryRefusal::TooMuchWork)
        ));
    }

    #[test]
    fn an_abandoned_query_builds_no_dataset() {
        let view = View::new(&SparqlLimits::default());
        let parsed = view.parse(Surface::Solid, || true);
        assert!(matches!(parsed, Err(QueryRefusal::Timeout)));
    }
}

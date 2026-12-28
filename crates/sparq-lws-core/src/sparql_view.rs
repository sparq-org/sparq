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

/// The least a materialized row occupies in the engine, whatever its width. The engine's own byte
/// estimate prices the ids alone, which are a fraction of a narrow row.
const ROW_BYTES: usize = if usize::BITS == 64 { 32 } else { 24 };

/// What one query may use. `Default` holds the defaults of the Solid mode, [`lws`](Self::lws)
/// those of the LWS mode.
#[derive(Debug, Clone)]
pub struct SparqlLimits {
    /// Maximum readable resources assembled by one query (507 past it). `None`, the Solid default,
    /// does not count them; the LWS default is 10000.
    pub max_resources: Option<usize>,
    /// Maximum authorized RDF bytes parsed by one query (413 past it). `None`, the Solid default,
    /// leaves them to `max_working_bytes`; the LWS default is 64 MiB.
    pub max_bytes: Option<usize>,
    /// Maximum bytes each stage of a query may hold (413 past it): the names and RDF documents
    /// collected, the N-Quads made of them, the rows and computed terms of one step of the
    /// evaluation, and a SELECT response. The default is 16 GiB, or the largest allocation where
    /// addresses are 32 bits wide (2 GiB). Allocator overhead and the indexed dataset come on top,
    /// so set it well below what the host can spare.
    pub max_working_bytes: usize,
    /// Query assembly and evaluation deadline (default: server request timeout).
    /// `None` disables it; embedders may supply a shorter duration.
    #[cfg(not(target_arch = "wasm32"))]
    pub timeout: Option<std::time::Duration>,
    /// Maximum time a query may keep changes waiting while it assembles its view (503 past it),
    /// its own wait for the change in progress included. Must be positive and shorter than the
    /// two-second mutation admission wait of the LWS mode, whose default is 500 ms. `None`, the
    /// Solid default, leaves it to `timeout`; the LWS mode refuses it.
    #[cfg(not(target_arch = "wasm32"))]
    pub barrier_budget: Option<std::time::Duration>,
}

impl Default for SparqlLimits {
    fn default() -> Self {
        Self {
            max_resources: None,
            max_bytes: None,
            max_working_bytes: (16_u64 << 30).min(isize::MAX as u64) as usize,
            #[cfg(not(target_arch = "wasm32"))]
            timeout: Some(std::time::Duration::from_secs(
                crate::overload::DEFAULT_REQUEST_TIMEOUT_SECS,
            )),
            #[cfg(not(target_arch = "wasm32"))]
            barrier_budget: None,
        }
    }
}

impl SparqlLimits {
    /// The defaults of the LWS mode.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn lws() -> Self {
        Self {
            max_resources: Some(10_000),
            max_bytes: Some(64 << 20),
            barrier_budget: Some(std::time::Duration::from_millis(500)),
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
                .unwrap_or(self.max_working_bytes),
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
            max_working_bytes: limits.max_working_bytes,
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

/// One read of the storage for a view: `None` when nothing is there. A version replaced while it
/// was read is read again, a bounded number of times. Any other failure refuses the query, which
/// would otherwise be answered without what could not be read.
pub(crate) async fn read<T, F: Future<Output = ServerResult<T>>>(
    mut attempt: impl FnMut() -> F,
) -> Result<Option<T>, QueryRefusal> {
    let mut restarts = 0;
    loop {
        match attempt().await {
            Err(ServerError::ResourceChanged) if restarts < READ_RACE_RETRIES => restarts += 1,
            Err(ServerError::NotFound) => return Ok(None),
            read => return Ok(Some(read?)),
        }
    }
}

/// Answer `query` over the view `source` collects.
pub(crate) async fn answer<V: ViewSource>(
    source: &V,
    mut query: ParsedQuery,
    headers: &HeaderMap,
    limits: &SparqlLimits,
    deadline: Deadline,
    #[cfg(test)] gates: CpuGates,
) -> Result<Response, QueryRefusal> {
    let answered = deadline.bound(async {
        let view = collect(source, limits, deadline).await?;
        let headers = headers.clone();
        // The CPU work of an abandoned request ends at its next check.
        let abandoned = CancelOnDrop::default();
        let cancelled = Arc::clone(&abandoned.0);
        let mut budget = deadline.budget();
        budget.cancel = Some(Arc::clone(&cancelled));
        budget.max_bytes = Some(limits.max_working_bytes);
        budget.max_rows = Some(limits.max_working_bytes / ROW_BYTES);
        let answer = platform::blocking(move || {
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
        })
        .await;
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

pub(crate) use platform::Deadline;

#[cfg(not(target_arch = "wasm32"))]
mod platform {
    use super::SparqlLimits;
    use std::future::Future;
    use std::time::Instant;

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

    /// Run CPU work off the request's worker thread; `None` when it panicked.
    pub(super) async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        tokio::task::spawn_blocking(work).await.ok()
    }

    pub(super) use tokio::task::yield_now;
}

/// The portable profile has no clock to wait on and one thread: a query is bounded by its working
/// limit only, and its CPU work runs in place.
#[cfg(target_arch = "wasm32")]
mod platform {
    use super::SparqlLimits;
    use std::future::Future;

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

    pub(super) async fn blocking<T>(work: impl FnOnce() -> T) -> Option<T> {
        Some(work())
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
        assert_eq!(read(WORKING, "9").unwrap().max_working_bytes, 9);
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

    /// The Solid defaults: the deadline and the working limit alone bound a query.
    fn assert_defaults(limits: SparqlLimits) {
        assert_eq!(limits.max_resources, None);
        assert_eq!(limits.max_bytes, None);
        assert_eq!(limits.max_working_bytes, 16 << 30);
        assert_eq!(limits.timeout, Some(Duration::from_secs(30)));
        assert_eq!(limits.barrier_budget, None);
    }

    #[test]
    fn an_unset_variable_keeps_the_default_of_the_mode() {
        assert_defaults(SparqlLimits::default());
        let lws = SparqlLimits::lws().with_vars(&|_| None).unwrap();
        assert_eq!(lws.max_resources, Some(10_000));
        assert_eq!(lws.max_bytes, Some(64 << 20));
        assert_eq!(lws.max_working_bytes, 16 << 30);
        assert_eq!(lws.barrier_budget, Some(Duration::from_millis(500)));
    }

    #[test]
    fn what_a_view_holds_counts_against_the_working_limit() {
        let limits = SparqlLimits {
            max_working_bytes: 100,
            ..Default::default()
        };
        let name = || NamedNode::new_unchecked("urn:g");
        let document = |body: String| Some((RdfFormat::Turtle, Bytes::from(body)));
        let mut view = View::new(&limits);
        view.hold(60).unwrap();
        view.admit(name(), document(" ".repeat(40))).unwrap();
        assert!(matches!(view.hold(1), Err(QueryRefusal::TooMuchWork)));

        // Few bytes to read, many once each abbreviated IRI is written out.
        let mut view = View::new(&limits);
        let expanding = format!("@prefix p: <urn:{}> . p:s p:p p:o .", "x".repeat(40));
        view.admit(name(), document(expanding)).unwrap();
        assert!(matches!(
            view.parse(Surface::Solid, || false),
            Err(QueryRefusal::TooMuchWork)
        ));
    }

    #[test]
    fn an_abandoned_query_cancels_its_evaluation() {
        let request = CancelOnDrop::default();
        let evaluation = Arc::clone(&request.0);
        assert!(!evaluation.load(Ordering::Relaxed));
        drop(request);
        assert!(evaluation.load(Ordering::Relaxed));
    }
}

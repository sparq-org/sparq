//! Full-text search in queries: the `text:` predicates of `sparq-text`, on `/sparql`, in
//! subscriptions and in templates.
//!
//! Compiled only with the `text` feature and on only when
//! [`ServerConfig::text_search`](crate::http::ServerConfig::text_search) is set. A query without
//! such a predicate runs as before. In any other the patterns are replaced by what they find in
//! the pinned generation, and then it takes the ordinary way.
//!
//! The search reads the literals of every graph that the query names, before the engine sees the
//! query. So it knows neither a user's permissions (`--solid-authz`) nor the record of what a
//! query reads (`--access-audit-graphs`), and on a server with either of them it is refused.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use axum::http::StatusCode;
use axum::response::Response;
use spargebra::{GraphUpdateOperation, Query, SparqlParser};
use sparq_core::Graph;
use sparq_serve::Generation;
use sparq_text::{rewrite_query_with_budget, uses_text, vocab, DatasetIndex};
use tokio::sync::Semaphore;

use crate::exec::{prepare_parsed, DatasetOverride, ParsedQuery, PreparedRequest};
use crate::http::{
    content_error, engine_error_response, make_budget, AppState, PinnedGen, ServerConfig,
    TIMEOUT_GRACE,
};

/// How many searches run at once. One takes milliseconds, so this is about the slow ones: those
/// that wait for the index, and those that a client no longer waits for.
const MAX_WORKERS: usize = 8;

/// For how many generations an index is kept: that of the newest one, and of one before it, for
/// queries that were pinned earlier or ask for an older generation. Graphs with the same texts
/// share theirs.
const KEPT: usize = 2;

pub(crate) struct TextIndexes {
    /// The one used last comes first.
    kept: Mutex<Vec<Kept>>,
    /// Held while an index is made, so that the next one can start from it.
    making: Mutex<()>,
    /// A worker holds its permit until it ends, also after its client got a timeout.
    workers: Arc<Semaphore>,
}

struct Kept {
    // A restore can reuse a generation number. Identify the allocation without keeping it alive.
    generation: Weak<Generation<Graph>>,
    index: Arc<DatasetIndex>,
}

impl Default for TextIndexes {
    fn default() -> Self {
        Self {
            kept: Mutex::default(),
            making: Mutex::default(),
            workers: Arc::new(Semaphore::new(MAX_WORKERS)),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TextIndexes {
    /// The index of a generation, or `None` if it would have to be made after the deadline.
    fn get(
        &self,
        pin: &PinnedGen,
        deadline: Option<Instant>,
    ) -> io::Result<Option<Arc<DatasetIndex>>> {
        if let Some(index) = self.find(pin) {
            return Ok(Some(index));
        }
        let _making = lock(&self.making);
        // Another request may have made it since.
        if let Some(index) = self.find(pin) {
            return Ok(Some(index));
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Ok(None);
        }
        let graph = pin.snapshot();
        graph.open_all_named()?;
        // The one that has to go is brought up to date in place.
        let older = {
            let mut kept = lock(&self.kept);
            if kept.len() < KEPT {
                kept.first().map(|kept| Arc::clone(&kept.index))
            } else {
                kept.pop().map(|kept| kept.index)
            }
        };
        let index = match older {
            Some(mut index) => {
                Arc::make_mut(&mut index).update(graph);
                index
            }
            None => Arc::new(DatasetIndex::build(graph)),
        };
        let kept = Kept {
            generation: Arc::downgrade(pin),
            index: Arc::clone(&index),
        };
        lock(&self.kept).insert(0, kept);
        Ok(Some(index))
    }

    fn find(&self, pin: &PinnedGen) -> Option<Arc<DatasetIndex>> {
        let mut kept = lock(&self.kept);
        let at = (kept.iter()).position(|kept| kept.generation.as_ptr() == Arc::as_ptr(pin))?;
        kept[..=at].rotate_right(1);
        Some(Arc::clone(&kept[0].index))
    }

    #[cfg(feature = "backup")]
    pub(crate) fn clear(&self) {
        lock(&self.kept).clear();
    }
}

/// Why there is no query to evaluate after a search.
pub(crate) enum SearchError {
    /// What the client is told, and the `detail` for the log.
    Refused {
        status: StatusCode,
        message: &'static str,
        detail: String,
    },
    /// In the words of the engine: a limit of the budget, or a store that can't be read.
    Engine(String),
}

impl SearchError {
    fn malformed(detail: String) -> Self {
        Self::Refused {
            status: StatusCode::BAD_REQUEST,
            message: "malformed full-text search: the subject of a text: predicate is a \
                      variable, and what it searches for a constant string",
            detail,
        }
    }

    pub(crate) fn response(&self, config: &ServerConfig) -> Response {
        match self {
            Self::Refused {
                status,
                message,
                detail,
            } => content_error(*status, "text-search", message, detail, config.redact_logs),
            // `--max-results` is not part of the budget of a search.
            Self::Engine(error) => engine_error_response(error, config, false),
        }
    }
}

const TIMEOUT: &str = "query budget exceeded (timeout)";

/// The request with its `text:` patterns replaced by their matches in the pinned generation.
/// `audited`: the graphs that this query reads are to be recorded.
pub(crate) async fn search<'a>(
    state: &AppState,
    request: PreparedRequest<'a>,
    pin: &PinnedGen,
    audited: bool,
) -> Result<PreparedRequest<'a>, SearchError> {
    let config = state.config();
    if !config.text_search || !uses_text(request.query.query()) {
        return Ok(request);
    }
    #[cfg(feature = "solid-authz")]
    let audited = audited || config.solid_authz;
    if audited {
        return Err(SearchError::Refused {
            status: StatusCode::FORBIDDEN,
            message: "full-text search can neither apply per-user graph permissions nor record \
                      which graphs it reads, and is off on this server",
            detail: String::new(),
        });
    }
    let late = |_| SearchError::Engine(TIMEOUT.to_owned());
    let budget = make_budget(config, false);
    let turn = Arc::clone(&state.text_indexes().workers).acquire_owned();
    let permit = match budget.deadline {
        Some(deadline) => (tokio::time::timeout_at(deadline.into(), turn).await).map_err(late)?,
        None => turn.await,
    };
    // A search is listed, and can be stopped, like the evaluation after it.
    #[cfg(feature = "query-registry")]
    let (budget, registered) = {
        let (cancel, guard) = state.running_queries().register(&request.runnable());
        (budget.with_cancel(cancel), guard)
    };
    let query = request.query.query().clone();
    let (worker, pin) = (state.clone(), PinnedGen::clone(pin));
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        #[cfg(feature = "query-registry")]
        let _registered = registered;
        let index = (worker.text_indexes().get(&pin, budget.deadline))
            .map_err(|error| SearchError::Engine(error.to_string()))?
            .ok_or_else(|| SearchError::Engine(TIMEOUT.to_owned()))?;
        rewrite_query_with_budget(query, pin.snapshot(), &*index, &budget).map_err(|error| {
            if error.starts_with("query budget exceeded") {
                SearchError::Engine(error)
            } else {
                SearchError::malformed(error)
            }
        })
    });
    let ended = match config.query_timeout {
        Some(limit) => (tokio::time::timeout(limit + TIMEOUT_GRACE, task).await).map_err(late)?,
        None => task.await,
    };
    let query = ended.map_err(|_| SearchError::Engine("search worker panicked".to_owned()))??;
    Ok(request.with_query(query))
}

/// [`search`] for a query that is passed on as text.
pub(crate) async fn search_text(
    state: &AppState,
    query: String,
    pin: &PinnedGen,
) -> Result<String, SearchError> {
    if !state.config().text_search || !query.contains(vocab::TEXT_NS) {
        return Ok(query);
    }
    // What does not parse is for the engine to refuse.
    let Ok(request) = prepare_parsed(ParsedQuery::parse(&query), &DatasetOverride::default())
    else {
        return Ok(query);
    };
    Ok(search(state, request, pin, false).await?.runnable())
}

/// Whether an update searches in its `WHERE`. The writer has no index, so there the patterns
/// would match nothing.
pub(crate) fn in_update(state: &AppState, update: &str) -> bool {
    if !state.config().text_search || !update.contains(vocab::TEXT_NS) {
        return false;
    }
    let Ok(update) = SparqlParser::new().parse_update(update) else {
        return false;
    };
    (update.operations.into_iter()).any(|operation| match operation {
        GraphUpdateOperation::DeleteInsert { pattern, .. } => uses_text(&Query::Ask {
            dataset: None,
            pattern: *pattern,
            base_iri: None,
        }),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router;
    use axum::body::Body;
    use tower::ServiceExt;

    fn state(data: &str) -> AppState {
        let config = ServerConfig {
            text_search: true,
            query_timeout: Some(std::time::Duration::from_millis(50)),
            ..ServerConfig::default()
        };
        AppState::with_config(Graph::load_dataset(data, "nquads").unwrap(), config)
    }

    fn matches(index: &DatasetIndex, word: &str) -> usize {
        index.default_graph().search(word).len()
    }

    #[test]
    fn an_index_is_made_once_for_a_generation_and_from_the_one_before() {
        let state = state("<urn:a> <urn:p> \"fox\" .\n<urn:a> <urn:p> \"fox\" <urn:g> .");
        let indexes = state.text_indexes();
        let get = |pin: &PinnedGen| indexes.get(pin, None).unwrap().unwrap();
        let first = state.current();
        let all: Vec<_> = std::thread::scope(|scope| {
            let requests: Vec<_> = (0..4).map(|_| scope.spawn(|| get(&first))).collect();
            requests.into_iter().map(|r| r.join().unwrap()).collect()
        });
        assert!(all.iter().all(|index| Arc::ptr_eq(index, &all[0])));
        assert_eq!(matches(&all[0], "fox"), 1);

        let mut pins = vec![first];
        for word in ["red", "blue"] {
            let insert = format!("INSERT DATA {{ <urn:a> <urn:p> \"{word} fox\" }}");
            state.apply_update(&insert).unwrap();
            pins.push(state.current());
        }
        let second = get(&pins[1]);
        assert_eq!(matches(&second, "fox"), 2);
        assert!(Arc::ptr_eq(&get(&pins[0]), &all[0]), "both are kept");
        let name = oxrdf::NamedNode::new("urn:g").unwrap().into();
        let named = |index: &DatasetIndex| std::ptr::from_ref(index.named_graph(&name).unwrap());
        assert_eq!(named(&second), named(&all[0]), "that graph is the same");

        // The third takes the place of the one that was used longer ago.
        assert_eq!(matches(&get(&pins[2]), "fox"), 3);
        assert_eq!(indexes.kept.lock().unwrap().len(), KEPT);
        assert!(Arc::ptr_eq(&get(&pins[0]), &all[0]));
        let again = get(&pins[1]);
        assert!(!Arc::ptr_eq(&again, &second));
        assert_eq!((matches(&again, "fox"), matches(&again, "blue")), (2, 0));
    }

    #[test]
    fn no_index_is_made_after_the_deadline() {
        let state = state("<urn:a> <urn:p> \"fox\" .");
        let (pin, past) = (state.current(), Some(Instant::now()));
        let indexes = state.text_indexes();
        assert!(indexes.get(&pin, past).unwrap().is_none());
        assert!(indexes.get(&pin, None).unwrap().is_some());
        assert!(indexes.get(&pin, past).unwrap().is_some(), "it is there");
    }

    /// Searches that outlive their requests do not add up: the next one waits, and times out.
    #[tokio::test]
    async fn a_search_without_a_free_worker_times_out() {
        let state = state("<urn:a> <urn:p> \"fox\" .");
        let query = "ASK%20%7B%3Ft%20%3Chttp://sparq.dev/text%23matches%3E%20%22fox%22%7D";
        let ask = || async {
            let request = axum::http::Request::get(format!("/sparql?query={query}"))
                .body(Body::empty())
                .unwrap();
            router(state.clone())
                .oneshot(request)
                .await
                .unwrap()
                .status()
        };
        let workers = Arc::clone(&state.text_indexes().workers);
        let busy = workers
            .acquire_many_owned(MAX_WORKERS as u32)
            .await
            .unwrap();
        assert_eq!(ask().await, StatusCode::SERVICE_UNAVAILABLE);
        assert!(state.text_indexes().kept.lock().unwrap().is_empty());
        drop(busy);
        assert_eq!(ask().await, StatusCode::OK);
        assert_eq!(
            state.text_indexes().workers.available_permits(),
            MAX_WORKERS
        );
    }

    /// A search that takes long is in the list of running queries and can be stopped.
    #[cfg(feature = "query-registry")]
    #[tokio::test]
    async fn a_running_search_is_listed_and_can_be_stopped() {
        let state = AppState::with_config(
            Graph::load_str("<urn:a> <urn:p> \"fox\" .", "turtle").unwrap(),
            ServerConfig {
                text_search: true,
                ..ServerConfig::default()
            },
        );
        let query = "SELECT * { ?t <http://sparq.dev/text#matches> \"fox\" }";
        let pin = state.current();
        let run = || async {
            let request = prepare_parsed(ParsedQuery::parse(query), &DatasetOverride::default());
            search(&state, request.unwrap(), &pin, false).await
        };
        assert!(run().await.is_ok());
        assert_eq!(state.running_query_count(), 0);

        // As if another request were making the index.
        lock(&state.text_indexes().kept).clear();
        let (held, wait) = tokio::sync::oneshot::channel();
        let other = state.clone();
        let stop = std::thread::spawn(move || {
            let _making = other.text_indexes().making.lock().unwrap();
            held.send(()).unwrap();
            while other.running_query_count() == 0 {
                std::thread::yield_now();
            }
            let running = other.running_queries().list();
            assert!(other
                .running_queries()
                .cancel_query(running[0]["id"].as_str().unwrap()));
        });
        wait.await.unwrap();
        let Err(SearchError::Engine(error)) = run().await else {
            panic!("the search was stopped");
        };
        assert_eq!(error, "query budget exceeded (cancelled)");
        stop.join().unwrap();
    }

    /// A restored store starts again at generation 0.
    #[cfg(feature = "backup")]
    #[test]
    fn a_restore_drops_the_indexes() {
        let state = state("<urn:a> <urn:p> \"fox\" .");
        let get = |state: &AppState| state.text_indexes().get(&state.current(), None);
        assert_eq!(matches(&get(&state).unwrap().unwrap(), "fox"), 1);
        let mut backup = Vec::new();
        self::state("<urn:a> <urn:p> \"whale\" .")
            .export_backup(&mut backup)
            .unwrap();
        state.restore_from(&backup[..], false).unwrap();
        assert!(state.text_indexes().kept.lock().unwrap().is_empty());
        assert_eq!(matches(&get(&state).unwrap().unwrap(), "fox"), 0);
    }
}

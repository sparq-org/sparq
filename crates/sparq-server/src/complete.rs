//! `GET /complete`: IRI and label completion over the default graph or one named graph, for editors
//! and pickers.
//!
//! Compiled only with the `complete` feature and served only when
//! [`ServerConfig::complete`](crate::http::ServerConfig::complete) is set. It is a read, so it
//! takes the same token as a query, and it sees what a query over that graph sees: the terms of
//! the pinned generation's triples, never a term whose last triple was deleted.
//!
//! It has no notion of a user. On a server with per-user graph permissions (`--solid-authz`) it
//! therefore refuses every request instead of guessing whose terms may be shown.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Instant;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use oxrdf::{NamedNode, Term};
use sparq_core::dict::{split_lang_dir, TermParts};
use sparq_core::Graph;
use sparq_serve::Generation;
use sparq_text::{CompletionIndex, CompletionQuery, MAX_COMPLETION_EDITS};
use tokio::sync::Semaphore;

use crate::http::{
    auth_gate, await_worker, json_error, sanitized_error, text_response, timeout_response,
    AppState, Operation, PinnedGen,
};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
/// Longer than any prefix a person types, and short enough to keep a typo search cheap.
const MAX_PREFIX_BYTES: usize = 1024;
/// Every matching label is compared with every range.
const MAX_LANGUAGE_RANGES: usize = 16;

/// How many completions run at once. A search takes milliseconds, so this is about the slow ones: a
/// client stops waiting at the query timeout, but its search or index build cannot stop.
const MAX_WORKERS: usize = 8;

/// How many graphs keep their index. A client works in few graphs at a time, and an index can be
/// as large as its graph.
const MAX_CACHED_GRAPHS: usize = 8;

pub(crate) struct CompletionCache {
    /// All of one generation, the one asked for last at the end. Only entry selection takes the
    /// lock. Each build runs on the blocking pool.
    current: Mutex<Vec<Arc<Completions>>>,
    /// A worker holds its permit until it ends, also after its client got a timeout.
    workers: Arc<Semaphore>,
}

impl Default for CompletionCache {
    fn default() -> Self {
        Self {
            current: Mutex::default(),
            workers: Arc::new(Semaphore::new(MAX_WORKERS)),
        }
    }
}

#[derive(Default)]
struct Completions {
    // A restore can reuse a generation number. Identify the allocation without keeping it alive.
    generation: Weak<Generation<Graph>>,
    /// `None` is the default graph.
    graph: Option<Term>,
    index: OnceLock<CompletionIndex>,
    #[cfg(feature = "complete-rank")]
    importance: OnceLock<sparq_text::Scores>,
}

impl CompletionCache {
    fn get(
        &self,
        pin: &PinnedGen,
        graph: Option<&Term>,
        deadline: Option<Instant>,
    ) -> Option<Arc<Completions>> {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        let is_current = |entry: &Arc<Completions>| entry.generation.as_ptr() == Arc::as_ptr(pin);
        let cached = (current.iter())
            .position(|entry| is_current(entry) && entry.graph.as_ref() == graph)
            .map(|at| current.remove(at));
        let entry = match cached {
            Some(entry) => entry,
            // A worker may have waited in the queue past its client's timeout.
            None if deadline.is_some_and(|deadline| Instant::now() >= deadline) => return None,
            None => {
                current.retain(is_current);
                if current.len() == MAX_CACHED_GRAPHS {
                    current.remove(0);
                }
                Arc::new(Completions {
                    generation: Arc::downgrade(pin),
                    graph: graph.cloned(),
                    ..Completions::default()
                })
            }
        };
        current.push(entry.clone());
        Some(entry)
    }

    #[cfg(feature = "backup")]
    pub(crate) fn clear(&self) {
        (self.current.lock().unwrap_or_else(PoisonError::into_inner)).clear();
    }
}

/// The request's parameters, or the message of its `400`.
struct Request {
    /// `None` is the default graph.
    graph: Option<Term>,
    prefix: String,
    limit: usize,
    languages: Vec<String>,
    max_edits: u8,
    distinct: bool,
    #[cfg(feature = "complete-rank")]
    ranked: bool,
}

impl Request {
    fn parse(params: &HashMap<String, String>) -> Result<Self, &'static str> {
        let prefix = params.get("q").cloned().ok_or("missing 'q' parameter")?;
        if prefix.len() > MAX_PREFIX_BYTES {
            return Err("completion text too long");
        }
        let graph = match params.get("graph") {
            Some(iri) => {
                Some(Term::from(NamedNode::new(iri).map_err(|_| {
                    "malformed 'graph' parameter: expected an IRI"
                })?))
            }
            None => None,
        };
        let limit = match params.get("limit") {
            Some(raw) => raw.parse().map_err(|_| "malformed completion limit")?,
            None => DEFAULT_LIMIT,
        };
        let max_edits = match params.get("fuzzy") {
            Some(raw) => raw
                .parse()
                .ok()
                .filter(|edits| *edits <= MAX_COMPLETION_EDITS)
                .ok_or("malformed 'fuzzy' parameter: expected 0, 1 or 2")?,
            None => 0,
        };
        let distinct = match params.get("distinct").map(String::as_str) {
            Some("true" | "1") => true,
            Some("false" | "0") | None => false,
            Some(_) => return Err("malformed 'distinct' parameter: expected true or false"),
        };
        let rank = params.get("rank");
        if rank.is_some_and(|r| r != "importance" || !cfg!(feature = "complete-rank")) {
            return Err("unsupported completion rank");
        }
        let languages: Vec<String> = (params.get("lang").map(String::as_str).unwrap_or_default())
            .split(',')
            .map(|range| range.trim().to_owned())
            .filter(|range| !range.is_empty())
            .take(MAX_LANGUAGE_RANGES + 1)
            .collect();
        if languages.len() > MAX_LANGUAGE_RANGES {
            return Err("too many language ranges");
        }
        Ok(Self {
            graph,
            prefix,
            limit: limit.min(MAX_LIMIT),
            languages,
            max_edits,
            distinct,
            #[cfg(feature = "complete-rank")]
            ranked: rank.is_some(),
        })
    }
}

fn answer(graph: &Graph, completions: &Completions, request: &Request) -> String {
    let index = completions
        .index
        .get_or_init(|| CompletionIndex::build(graph));
    let languages: Vec<&str> = request.languages.iter().map(String::as_str).collect();
    let query = CompletionQuery {
        #[cfg(feature = "complete-rank")]
        scores: request.ranked.then(|| {
            completions
                .importance
                .get_or_init(|| sparq_text::importance(graph))
        }),
        languages: &languages,
        max_edits: request.max_edits,
        distinct_entities: request.distinct,
        ..CompletionQuery::new(&request.prefix, request.limit)
    };
    let rows: Vec<serde_json::Value> = index
        .complete(graph, &query)
        .into_iter()
        .map(|candidate| {
            let TermParts::Iri { prefix, suffix } = graph.dict().term_parts(candidate.id) else {
                unreachable!("completion candidates are IRIs")
            };
            let mut row = serde_json::json!({
                "iri": format!("{prefix}{suffix}"),
                "key": candidate.key,
                "kind": candidate.kind.name(),
                "score": candidate.score,
                "edits": candidate.edits,
            });
            let label = index.label(graph, &candidate, &languages);
            if let Some(TermParts::Lit { value, lang, .. }) =
                label.map(|literal| graph.dict().term_parts(literal))
            {
                row["label"] = value.into();
                if let Some(slot) = lang {
                    row["lang"] = split_lang_dir(slot).0.into();
                }
            }
            row
        })
        .collect();
    serde_json::Value::from(rows).to_string()
}

/// `GET /complete?q=<text>&graph=<iri>&limit=<k>&lang=<ranges>&fuzzy=<0..2>&distinct=<bool>
/// &rank=importance`. A graph that does not exist is empty, as in a query.
///
/// `404` unless enabled, `401` without the read token, `403` where per-user graph permissions
/// are on, `400` for a missing or malformed parameter. Building and searching run on the
/// blocking pool under the query timeout, [`MAX_WORKERS`] at a time; a request that gets no turn
/// before the timeout is a `503`.
pub(crate) async fn complete_endpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if !state.config().complete {
        return json_error(StatusCode::NOT_FOUND, "not found");
    }
    if let Some(response) = auth_gate(state.config(), &headers, Operation::Read) {
        return response;
    }
    #[cfg(feature = "solid-authz")]
    if state.config().solid_authz {
        return json_error(
            StatusCode::FORBIDDEN,
            "completion cannot apply per-user graph permissions and is off on this server",
        );
    }
    let request = match Request::parse(&params) {
        Ok(request) => request,
        Err(message) => return json_error(StatusCode::BAD_REQUEST, message),
    };
    let deadline = (state.config().query_timeout).and_then(|t| Instant::now().checked_add(t));
    let turn = Arc::clone(&state.completions().workers).acquire_owned();
    let permit = match deadline {
        Some(deadline) => match tokio::time::timeout_at(deadline.into(), turn).await {
            Ok(permit) => permit,
            Err(_elapsed) => return timeout_response(state.config()),
        },
        None => turn.await,
    };
    let pin = state.current();
    let worker = state.clone();
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let config = worker.config();
        let name = request.graph.as_ref();
        let graph = match name {
            Some(name) => pin.snapshot().try_named_graph(name),
            None => Ok(Some(pin.snapshot())),
        };
        let rows = match graph {
            Ok(Some(graph)) => match worker.completions().get(&pin, name, deadline) {
                Some(completions) => answer(graph, &completions, &request),
                None => return timeout_response(config),
            },
            Ok(None) => "[]".to_owned(),
            Err(error) => {
                return sanitized_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "completion",
                    "the graph cannot be read",
                    &error.to_string(),
                )
            }
        };
        text_response(
            StatusCode::OK,
            "application/json; charset=utf-8",
            rows,
            false,
        )
    });
    await_worker(task, state.config()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{router, ServerConfig};
    use axum::body::{to_bytes, Body};
    use serde_json::{json, Value};
    use tower::ServiceExt;

    async fn lookup(state: &AppState, params: &str) -> (StatusCode, Value) {
        let request = axum::http::Request::get(format!("/complete?q=ali&distinct=true{params}"))
            .body(Body::empty())
            .unwrap();
        let response = router(state.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn ranking_is_per_request_and_shares_the_index() {
        let graph = Graph::load_str(
            r#"<http://ex/alice> <http://www.w3.org/2000/01/rdf-schema#label> "Alice"@en ."#,
            "nt",
        )
        .unwrap();
        let config = ServerConfig {
            complete: true,
            ..ServerConfig::default()
        };
        let state = AppState::with_config(graph, config);
        let (status, plain) = lookup(&state, "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            plain,
            json!([{
                "iri": "http://ex/alice", "key": "alice", "kind": "localName",
                "score": 0.0, "edits": 0, "label": "Alice", "lang": "en"
            }])
        );
        for invalid in ["&rank=", "&rank=other"] {
            assert_eq!(lookup(&state, invalid).await.0, StatusCode::BAD_REQUEST);
        }
        #[cfg(feature = "complete-rank")]
        {
            let entry = state
                .completions()
                .get(&state.current(), None, None)
                .unwrap();
            assert!(entry.importance.get().is_none());
            let (status, ranked) = lookup(&state, "&rank=importance").await;
            assert_eq!(status, StatusCode::OK);
            assert!(ranked[0]["score"].as_f64().unwrap() > 0.0);
            assert!(entry.importance.get().is_some());
            assert_eq!(lookup(&state, "").await.1, plain);
        }
        #[cfg(not(feature = "complete-rank"))]
        assert_eq!(
            lookup(&state, "&rank=importance").await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[cfg(feature = "solid-authz")]
    #[tokio::test]
    async fn per_user_permissions_refuse_completion_before_building() {
        let config = ServerConfig {
            complete: true,
            solid_authz: true,
            ..ServerConfig::default()
        };
        let state = AppState::with_config(Graph::load_str("", "nt").unwrap(), config);
        assert_eq!(lookup(&state, "").await.0, StatusCode::FORBIDDEN);
        assert!(state.completions().current.lock().unwrap().is_empty());
    }

    /// Workers that outlive their requests do not add up: the next request waits, and times out.
    #[tokio::test]
    async fn a_request_without_a_free_worker_times_out() {
        let config = ServerConfig {
            complete: true,
            query_timeout: Some(std::time::Duration::from_millis(50)),
            ..ServerConfig::default()
        };
        let state = AppState::with_config(Graph::load_str("", "nt").unwrap(), config);
        let workers = Arc::clone(&state.completions().workers);
        let busy = workers
            .acquire_many_owned(MAX_WORKERS as u32)
            .await
            .unwrap();
        assert_eq!(lookup(&state, "").await.0, StatusCode::SERVICE_UNAVAILABLE);
        assert!(state.completions().current.lock().unwrap().is_empty());
        drop(busy);
        assert_eq!(lookup(&state, "").await.0, StatusCode::OK);
        assert_eq!(state.completions().workers.available_permits(), MAX_WORKERS);
    }

    #[test]
    fn parameters_are_accepted_up_to_their_limits() {
        let parse = |name: &str, value: String| {
            let mut params = HashMap::from([("q".to_owned(), "a".to_owned())]);
            params.insert(name.to_owned(), value);
            Request::parse(&params)
        };
        let prefix = |bytes| parse("q", "a".repeat(bytes));
        assert_eq!(prefix(MAX_PREFIX_BYTES).ok().unwrap().prefix.len(), MAX_PREFIX_BYTES);
        assert_eq!(prefix(MAX_PREFIX_BYTES + 1).err(), Some("completion text too long"));
        let ranges = |n| parse("lang", " en, ".repeat(n));
        let accepted = ranges(MAX_LANGUAGE_RANGES).ok().unwrap();
        assert_eq!(accepted.languages, ["en"; MAX_LANGUAGE_RANGES]);
        assert_eq!(ranges(MAX_LANGUAGE_RANGES + 1).err(), Some("too many language ranges"));
        assert_eq!(parse("limit", "1000".into()).ok().unwrap().limit, MAX_LIMIT);
        let ranked = |value: &str| parse("rank", value.into()).is_ok();
        assert_eq!(ranked("importance"), cfg!(feature = "complete-rank"));
        assert!(!ranked("other"));
    }

    #[test]
    fn requests_for_one_generation_share_a_completion_entry() {
        let ring = || sparq_serve::GenerationRing::new(Graph::load_str("", "turtle").unwrap());
        let (before, restored) = (ring(), ring());
        let cache = CompletionCache::default();
        let first = cache.get(&before.current(), None, None).unwrap();
        assert!(first.index.get().is_none());
        assert!(Arc::ptr_eq(
            &first,
            &cache.get(&before.current(), None, None).unwrap()
        ));

        // A restore can reuse a generation number, even with identical data.
        assert_eq!(before.current().number(), restored.current().number());
        assert!(!Arc::ptr_eq(
            &first,
            &cache.get(&restored.current(), None, None).unwrap()
        ));
        #[cfg(feature = "backup")]
        {
            cache.clear();
            assert!(cache.current.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn graphs_of_one_generation_have_their_own_entries_and_the_oldest_leave() {
        let pin = AppState::new(Graph::load_str("", "nt").unwrap()).current();
        let cache = CompletionCache::default();
        let entry = |graph: Option<&Term>| cache.get(&pin, graph, None).unwrap();
        let name = |n: usize| Term::from(NamedNode::new(format!("http://e/g{n}")).unwrap());
        let default = entry(None);
        let first = entry(Some(&name(1)));
        assert!(!Arc::ptr_eq(&default, &first));
        for n in 2..MAX_CACHED_GRAPHS {
            entry(Some(&name(n)));
        }
        // The cache is full. Asking for the default graph again makes graph 1 the oldest.
        assert!(Arc::ptr_eq(&default, &entry(None)));
        entry(Some(&name(MAX_CACHED_GRAPHS)));
        assert_eq!(cache.current.lock().unwrap().len(), MAX_CACHED_GRAPHS);
        assert!(Arc::ptr_eq(&default, &entry(None)));
        assert!(!Arc::ptr_eq(&first, &entry(Some(&name(1)))));

        let next = AppState::new(Graph::load_str("", "nt").unwrap()).current();
        cache.get(&next, None, None).unwrap();
        assert_eq!(cache.current.lock().unwrap().len(), 1);
    }

    #[test]
    fn requests_arriving_together_build_once_and_a_new_generation_rebuilds() {
        let state =
            AppState::new(Graph::load_str("<http://e/a> <http://e/p> \"1\" .", "nt").unwrap());
        let pin = state.current();
        let request = Request::parse(&HashMap::from([("q".into(), "a".into())])).unwrap();
        let results: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        let entry = state.completions().get(&pin, None, None).unwrap();
                        assert!(answer(pin.snapshot(), &entry, &request).contains("http://e/a"));
                        entry
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        let first = &results[0];
        assert!(results.iter().all(|r| Arc::ptr_eq(r, first)));
        assert!(first.index.get().is_some());

        // Same number, another graph: what a restore leaves behind.
        let other =
            AppState::new(Graph::load_str("<http://e/b> <http://e/p> \"1\" .", "nt").unwrap());
        assert_eq!(other.current().number(), pin.number());
        // A build that would start after its deadline does not start.
        let past = Some(Instant::now());
        assert!(state
            .completions()
            .get(&other.current(), None, past)
            .is_none());
        assert!(state.completions().get(&pin, None, past).is_some());
        let rebuilt = state
            .completions()
            .get(&other.current(), None, None)
            .unwrap();
        assert!(!Arc::ptr_eq(&rebuilt, &results[0]));
        assert!(rebuilt.index.get().is_none());
        assert_eq!(answer(other.current().snapshot(), &rebuilt, &request), "[]");
        assert_ne!(rebuilt.index.get(), first.index.get());
    }
}

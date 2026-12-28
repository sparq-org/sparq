//! `GET /complete`: IRI and label completion over the default graph, for editors and pickers.
//!
//! Compiled only with the `complete` feature and served only when
//! [`ServerConfig::complete`](crate::http::ServerConfig::complete) is set. It is a read, so it
//! takes the same token as a query, and it sees what a query over the default graph sees: the
//! terms of the pinned generation's triples, never a term whose last triple was deleted.
//!
//! It has no notion of a user. On a server with per-user graph permissions (`--solid-authz`) it
//! therefore refuses every request instead of guessing whose terms may be shown.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::time::Instant;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use sparq_core::dict::{split_lang_dir, TermParts};
use sparq_core::Graph;
use sparq_serve::Generation;
use sparq_text::{
    CandidateKind, CompletionIndex, CompletionQuery, CompletionScores, MAX_COMPLETION_EDITS,
};

use crate::http::{
    auth_gate, await_worker, json_error, text_response, timeout_response, AppState, Operation,
    PinnedGen, ServerConfig,
};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
/// Longer than any prefix a person types, and short enough to keep a typo search cheap.
const MAX_PREFIX_BYTES: usize = 1024;

/// The index of one graph generation, built by the first request that needs it.
#[derive(Default)]
pub(crate) struct CompletionCache {
    current: RwLock<Option<Arc<Completions>>>,
    /// Held while building, so that requests arriving together build once.
    building: Mutex<()>,
}

struct Completions {
    /// Identifies the generation by its allocation. Its number is not enough: a restore starts
    /// again from zero.
    generation: Weak<Generation<Graph>>,
    index: CompletionIndex,
    scores: Option<CompletionScores>,
}

impl CompletionCache {
    /// The completions of `pin`, or `None` when it has waited for other builds until `deadline`:
    /// its client has its timeout by then, so building would serve nobody.
    fn get(
        &self,
        pin: &PinnedGen,
        config: &ServerConfig,
        deadline: Option<Instant>,
    ) -> Option<Arc<Completions>> {
        if let Some(hit) = self.cached(pin) {
            return Some(hit);
        }
        let _building = self.building.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = self.cached(pin) {
            return Some(hit);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return None;
        }
        let built = Arc::new(Completions {
            generation: Arc::downgrade(pin),
            index: CompletionIndex::build(pin.snapshot()),
            scores: scores(pin.snapshot(), config),
        });
        // A slower request pinned to an older generation may replace a newer entry. That costs
        // another build and never a wrong answer, because every answer comes from its own pin.
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(built.clone());
        Some(built)
    }

    fn cached(&self, pin: &PinnedGen) -> Option<Arc<Completions>> {
        let current = self.current.read().unwrap_or_else(PoisonError::into_inner);
        current
            .as_ref()
            .filter(|c| std::ptr::eq(c.generation.as_ptr(), Arc::as_ptr(pin)))
            .cloned()
    }
}

#[cfg(feature = "complete-rank")]
fn scores(graph: &Graph, config: &ServerConfig) -> Option<CompletionScores> {
    use sparq_algos::{pagerank, NodeGraph, PageRankConfig};
    config.complete_rank.then(|| {
        let nodes = NodeGraph::build(graph);
        let ranks = pagerank(&nodes, PageRankConfig::default());
        (ranks.into_iter().enumerate())
            .map(|(node, rank)| (nodes.dict_id(node), rank))
            .collect()
    })
}

#[cfg(not(feature = "complete-rank"))]
fn scores(_: &Graph, _: &ServerConfig) -> Option<CompletionScores> {
    None
}

/// The request's parameters, or the message of its `400`.
struct Request {
    prefix: String,
    limit: usize,
    languages: Vec<String>,
    max_edits: u8,
    distinct: bool,
}

impl Request {
    fn parse(params: &HashMap<String, String>) -> Result<Self, &'static str> {
        let prefix = params.get("q").cloned().ok_or("missing 'q' parameter")?;
        if prefix.len() > MAX_PREFIX_BYTES {
            return Err("completion text too long");
        }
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
        Ok(Self {
            prefix,
            limit: limit.min(MAX_LIMIT),
            languages: (params.get("lang").map(String::as_str).unwrap_or_default())
                .split(',')
                .map(|range| range.trim().to_owned())
                .filter(|range| !range.is_empty())
                .collect(),
            max_edits,
            distinct,
        })
    }
}

fn answer(graph: &Graph, completions: &Completions, request: &Request) -> String {
    let languages: Vec<&str> = request.languages.iter().map(String::as_str).collect();
    let query = CompletionQuery {
        scores: completions.scores.as_ref(),
        languages: &languages,
        max_edits: request.max_edits,
        distinct_entities: request.distinct,
        ..CompletionQuery::new(&request.prefix, request.limit)
    };
    let rows: Vec<serde_json::Value> = completions
        .index
        .complete(graph, &query)
        .into_iter()
        .filter_map(|candidate| {
            let TermParts::Iri { prefix, suffix } = graph.dict().term_parts(candidate.id) else {
                return None;
            };
            let mut row = serde_json::json!({
                "iri": format!("{prefix}{suffix}"),
                "key": candidate.key,
                "kind": kind_name(candidate.kind),
                "score": candidate.score,
                "edits": candidate.edits,
            });
            let label = (completions.index).label(graph, &candidate, &languages);
            if let Some(TermParts::Lit { value, lang, .. }) =
                label.map(|literal| graph.dict().term_parts(literal))
            {
                row["label"] = value.into();
                if let Some(slot) = lang {
                    row["lang"] = split_lang_dir(slot).0.into();
                }
            }
            Some(row)
        })
        .collect();
    serde_json::Value::from(rows).to_string()
}

fn kind_name(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Iri => "iri",
        CandidateKind::LocalName => "localName",
        CandidateKind::Label { .. } => "label",
    }
}

/// `GET /complete?q=<text>&limit=<k>&lang=<ranges>&fuzzy=<0..2>&distinct=<bool>`.
///
/// `404` unless enabled, `401` without the read token, `403` where per-user graph permissions
/// are on, `400` for a missing or malformed parameter. Building and searching run on the
/// blocking pool under the query timeout.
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
    let pin = state.current();
    let worker = state.clone();
    let deadline = (state.config().query_timeout).and_then(|t| Instant::now().checked_add(t));
    let task = tokio::task::spawn_blocking(move || {
        let config = worker.config();
        let Some(completions) = worker.completions().get(&pin, config, deadline) else {
            return timeout_response(config);
        };
        text_response(
            StatusCode::OK,
            "application/json; charset=utf-8",
            answer(pin.snapshot(), &completions, &request),
            false,
        )
    });
    await_worker(task, state.config()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_arriving_together_build_once_and_a_new_generation_rebuilds() {
        let state =
            AppState::new(Graph::load_str("<http://e/a> <http://e/p> \"1\" .", "nt").unwrap());
        let pin = state.current();
        let config = ServerConfig::default();
        let results: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| state.completions().get(&pin, &config, None)))
                .collect();
            (workers.into_iter())
                .map(|w| w.join().unwrap().unwrap())
                .collect()
        });
        assert!(results.iter().all(|r| Arc::ptr_eq(r, &results[0])));

        // Same number, another graph: what a restore leaves behind.
        let other =
            AppState::new(Graph::load_str("<http://e/b> <http://e/p> \"1\" .", "nt").unwrap());
        assert_eq!(other.current().number(), pin.number());
        // A build that would start after its deadline does not start.
        let past = Some(Instant::now());
        assert!(state
            .completions()
            .get(&other.current(), &config, past)
            .is_none());
        assert!(state.completions().get(&pin, &config, past).is_some());
        let rebuilt = (state.completions())
            .get(&other.current(), &config, None)
            .unwrap();
        assert!(!Arc::ptr_eq(&rebuilt, &results[0]));
        assert_ne!(rebuilt.index, results[0].index);
    }
}

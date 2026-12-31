//! `POST /terse/transpile`: expands a terse query into canonical SPARQL and shows what it did.
//!
//! Compiled only with the `terse` feature and served only when
//! [`ServerConfig::terse`](crate::http::ServerConfig::terse) is set. The answer is
//! `{canonical_sparql, keywords, resolutions, warnings, legendVersion}`: the client reads the
//! expansion and sends `canonical_sparql` to `/sparql` itself. This endpoint never runs a query.
//!
//! `K:<name>` keywords need no data. A `V("phrase")` needs the `terse-vectors` feature and is a
//! `400` without it (see [`phrases`]).

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::json;
use sparq_terse::{Expansion, TerseError};

use crate::http::{
    auth_gate, bad_request, decode_request_body, json_error, text_response, AppState, Operation,
};

const NOT_UTF8: &str = "terse query body must be valid UTF-8";

/// The body is the query text, exactly as written. `404` unless enabled, `401` without the read
/// token, `400` with the transpiler's own message for a query it refuses.
pub(crate) async fn transpile_endpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.config().terse {
        return json_error(StatusCode::NOT_FOUND, "not found");
    }
    if let Some(response) = auth_gate(state.config(), &headers, Operation::Read) {
        return response;
    }
    let body = match decode_request_body(&body, &headers, state.config()) {
        Ok(body) => body,
        Err(e) => return e.into_response(),
    };
    #[cfg(feature = "terse-vectors")]
    return phrases::answer(state, &headers, &body).await;
    #[cfg(not(feature = "terse-vectors"))]
    match std::str::from_utf8(&body) {
        Ok(query) => expansion_response(sparq_terse::terse_to_sparql(query)),
        Err(_) => bad_request(NOT_UTF8),
    }
}

fn expansion_response(expansion: Result<Expansion, TerseError>) -> Response {
    let (status, body) = match expansion {
        Ok(expansion) => (StatusCode::OK, expansion_json(&expansion)),
        Err(TerseError::StaleStore { detail, .. }) => {
            tracing::warn!(target: "sparq_server", %detail, "the terse vector store is stale");
            return json_error(
                StatusCode::CONFLICT,
                "the vector store was built from other data than the server has now",
            );
        }
        Err(
            ref e @ TerseError::Unresolved {
                ref phrase,
                ref candidates,
                ..
            },
        ) => {
            let candidates = candidates.iter();
            let candidates = candidates.map(|(iri, score)| json!({ "iri": iri, "score": score }));
            let body = json!({
                "error": e.to_string(),
                "phrase": phrase,
                "candidates": candidates.collect::<Vec<_>>(),
            });
            (StatusCode::BAD_REQUEST, body)
        }
        Err(e) => return bad_request(&e.to_string()),
    };
    let json = "application/json; charset=utf-8";
    text_response(status, json, body.to_string(), false)
}

fn expansion_json(expansion: &Expansion) -> serde_json::Value {
    let keywords = expansion.keywords.iter().map(|k| {
        json!({
            "keyword": k.keyword,
            "iri": k.iri,
            "legendVersion": k.legend_version,
        })
    });
    let resolutions = expansion.resolutions.iter().map(|r| {
        json!({
            "phrase": r.phrase,
            "iri": r.iri,
            "score": r.score,
            "runnerUp": r.runner_up,
            "runnerUpScore": r.runner_up_score,
            "confidence": r.confidence,
            "method": r.method.as_str(),
        })
    });
    json!({
        "canonical_sparql": expansion.canonical_sparql,
        "keywords": keywords.collect::<Vec<_>>(),
        "resolutions": resolutions.collect::<Vec<_>>(),
        "warnings": expansion.warnings,
        "legendVersion": sparq_terse::LEGEND_VERSION,
    })
}

/// `V("phrase")`: the entity with this label in the default graph, or, where the server has a
/// vector store and no label matches, the nearest one to the vector that the client sends:
///
/// ```json
/// {"query": "SELECT ?s WHERE { ?s ?p V(\"phrase\") }", "vectors": {"phrase": [0.1, 0.9]}}
/// ```
///
/// The server has no model, so it can't make that vector. Two entities that fit equally well are
/// a `400` that names both.
#[cfg(feature = "terse-vectors")]
pub(crate) mod phrases {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
    use std::time::Instant;

    use axum::http::header::CONTENT_TYPE;
    use serde_json::Value;
    use sparq_core::Graph;
    use sparq_serve::Generation;
    use sparq_terse::{terse_to_sparql, terse_to_sparql_with, ResolveCtx, ResolveIndex};
    use sparq_vectors::store::VectorStore;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::http::{await_worker, timeout_response, PinnedGen, ServerConfig};

    /// Each phrase takes a pass over the labels, and one over the vectors if none matches.
    const MAX_PHRASES: usize = 8;
    const MAX_PHRASE_BYTES: usize = 256;
    /// Room for [`MAX_PHRASES`] vectors of some thousand numbers.
    const MAX_JSON_BYTES: usize = 1 << 20;
    /// A worker cannot stop at the query timeout, so this bounds the ones left behind.
    const MAX_WORKERS: usize = 8;

    pub(crate) struct PhraseCache {
        /// Taken only to select an entry. Each build runs on the blocking pool.
        current: Mutex<Current>,
        /// A worker holds its permit until it ends, also after its client got a timeout.
        workers: Arc<Semaphore>,
    }

    #[derive(Default)]
    struct Current {
        store: Option<Arc<VectorStore>>,
        entry: Option<Arc<Entry>>,
    }

    struct Entry {
        // A restore can reuse a generation number. Identify the allocation without keeping it.
        generation: Weak<Generation<Graph>>,
        store: Option<Arc<VectorStore>>,
        index: OnceLock<ResolveIndex>,
    }

    impl PhraseCache {
        /// Opens the configured vector store. Its keys are the ids of a stored database, and the
        /// check against the graph can't tell when a new import gave the same terms other ids. So
        /// the database has to be there before the server starts.
        pub(crate) fn open(config: &ServerConfig) -> Result<Self, String> {
            let store = match &config.terse_vectors {
                None => None,
                Some(path) => {
                    let stored = (config.persist_dir.iter())
                        .flat_map(|dir| [dir.join("dict-meta.bin"), dir.join("dict.bin")])
                        .any(|file| file.exists());
                    #[cfg(feature = "backup")]
                    let stored = stored && config.restore.is_none();
                    if !config.terse || !stored {
                        return Err(
                            "--terse-vectors needs --terse and the --persist directory of \
                             the database that the vectors were built from, without --restore"
                                .into(),
                        );
                    }
                    let store = VectorStore::open(path)
                        .map_err(|e| format!("--terse-vectors: cannot open the store: {e}"))?;
                    Some(Arc::new(store))
                }
            };
            Ok(PhraseCache {
                current: Mutex::new(Current { store, entry: None }),
                workers: Arc::new(Semaphore::new(MAX_WORKERS)),
            })
        }

        /// Drops the vector store and the index, for a restore: the restored graph has other ids.
        #[cfg(feature = "backup")]
        pub(crate) fn forget(&self) {
            let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
            if current.store.is_some() {
                tracing::warn!(target: "sparq_server", "the restore retired the terse vector store: build it again before the next start");
            }
            *current = Current::default();
        }

        fn get(&self, pin: &PinnedGen, deadline: Option<Instant>) -> Option<Arc<Entry>> {
            let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = &current.entry {
                if entry.generation.as_ptr() == Arc::as_ptr(pin) {
                    return Some(entry.clone());
                }
            }
            // A worker may have waited in the queue past its client's timeout.
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return None;
            }
            let entry = Arc::new(Entry {
                generation: Arc::downgrade(pin),
                store: current.store.clone(),
                index: OnceLock::new(),
            });
            current.entry = Some(entry.clone());
            Some(entry)
        }
    }

    struct Request {
        query: String,
        vectors: HashMap<String, Vec<f32>>,
    }

    impl Request {
        fn parse(headers: &HeaderMap, body: &[u8]) -> Result<Self, String> {
            let content_type = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
            let media_type = content_type
                .and_then(|v| v.split(';').next())
                .unwrap_or_default();
            if !media_type.trim().eq_ignore_ascii_case("application/json") {
                let query = std::str::from_utf8(body).map_err(|_| NOT_UTF8)?.to_owned();
                let vectors = HashMap::new();
                return Ok(Request { query, vectors });
            }
            if body.len() > MAX_JSON_BYTES {
                return Err("terse JSON body too long".into());
            }
            let malformed = |e: serde_json::Error| format!("malformed terse JSON body: {e}");
            let mut fields: HashMap<String, Value> =
                serde_json::from_slice(body).map_err(malformed)?;
            let query = fields.remove("query").unwrap_or_default();
            let vectors = fields.remove("vectors").unwrap_or_else(|| json!({}));
            if !fields.is_empty() {
                return Err("terse JSON body: only 'query' and 'vectors' are known".into());
            }
            Ok(Request {
                query: serde_json::from_value(query).map_err(malformed)?,
                vectors: serde_json::from_value(vectors).map_err(malformed)?,
            })
        }

        fn check(&self, phrases: &[String]) -> Result<(), String> {
            if phrases.len() > MAX_PHRASES {
                return Err(format!(
                    "a terse query can have {MAX_PHRASES} phrases at most"
                ));
            }
            if phrases.iter().any(|phrase| phrase.len() > MAX_PHRASE_BYTES) {
                return Err(format!(
                    "a phrase can have {MAX_PHRASE_BYTES} bytes at most"
                ));
            }
            if self.vectors.keys().any(|phrase| !phrases.contains(phrase)) {
                return Err("there is a vector for a phrase that is not in the query".into());
            }
            Ok(())
        }
    }

    /// `403` where per-user graph permissions are on, `409` when the vector store no longer fits
    /// the data, `503` for a request that gets no turn before the query timeout.
    pub(super) async fn answer(state: AppState, headers: &HeaderMap, body: &[u8]) -> Response {
        let request = match Request::parse(headers, body) {
            Ok(request) => request,
            Err(message) => return bad_request(&message),
        };
        let phrases = sparq_terse::phrases(&request.query);
        if let Err(message) = request.check(&phrases) {
            return bad_request(&message);
        }
        if phrases.is_empty() {
            return expansion_response(terse_to_sparql(&request.query));
        }
        #[cfg(feature = "solid-authz")]
        if state.config().solid_authz {
            return json_error(
                StatusCode::FORBIDDEN,
                "a phrase cannot apply per-user graph permissions and is off on this server",
            );
        }
        let deadline = (state.config().query_timeout).and_then(|t| Instant::now().checked_add(t));
        let turn = Arc::clone(&state.terse_phrases().workers).acquire_owned();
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
            let Some(entry) = worker.terse_phrases().get(&pin, deadline) else {
                return timeout_response(worker.config());
            };
            let graph = pin.snapshot();
            let index =
                (entry.index).get_or_init(|| ResolveIndex::build(graph, entry.store.clone()));
            let ctx = ResolveCtx::with_index(graph, index);
            let vector = |phrase: &str| request.vectors.get(phrase).cloned();
            expansion_response(terse_to_sparql_with(&request.query, &ctx, vector))
        });
        await_worker(task, state.config()).await
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use axum::body::Body;
        use tower::ServiceExt;

        async fn status(state: &AppState) -> StatusCode {
            let request = axum::http::Request::post("/terse/transpile")
                .body(Body::from("ASK { ?s ?p V(\"alice\") }"))
                .unwrap();
            let app = crate::router(state.clone());
            app.oneshot(request).await.unwrap().status()
        }

        #[tokio::test]
        async fn requests_share_an_index_and_wait_for_a_worker() {
            let graph = |iri: &str| {
                let label = "<http://www.w3.org/2000/01/rdf-schema#label>";
                Graph::load_str(&format!("<{iri}> {label} \"Alice\" ."), "nt").unwrap()
            };
            let config = ServerConfig {
                terse: true,
                query_timeout: Some(std::time::Duration::from_millis(50)),
                ..ServerConfig::default()
            };
            let state = AppState::with_config(graph("http://e/a"), config);
            let cache = state.terse_phrases();
            let all = cache.workers.clone().acquire_many_owned(MAX_WORKERS as u32);
            let busy = all.await.unwrap();
            assert_eq!(status(&state).await, StatusCode::SERVICE_UNAVAILABLE);
            assert!(cache.current.lock().unwrap().entry.is_none());
            drop(busy);
            assert_eq!(status(&state).await, StatusCode::OK);
            assert_eq!(cache.workers.available_permits(), MAX_WORKERS);

            let entry = cache.get(&state.current(), None).unwrap();
            assert!(entry.index.get().is_some());
            // A restore can reuse a generation number. No build starts after its deadline.
            let other = AppState::new(graph("http://e/b")).current();
            assert_eq!(other.number(), state.current().number());
            assert!(cache.get(&other, Some(Instant::now())).is_none());
            assert!(Arc::ptr_eq(
                &entry,
                &cache.get(&state.current(), None).unwrap()
            ));
            assert!(cache.get(&other, None).unwrap().index.get().is_none());
        }
    }
}

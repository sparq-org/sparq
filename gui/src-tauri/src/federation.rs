// [FABLE-5] sq-ixc3.14 — native federated SERVICE query execution for the Query tool.
//
// The GUI's query path runs in the in-tab WASM engine, which fundamentally cannot evaluate a
// SPARQL 1.1 `SERVICE` clause: the browser has no blocking cross-origin HTTP (CORS), so the
// engine's federation client (`sparq-engine-service`, the `service` feature) is native-only by
// design. This module is the DELIBERATE, reviewed native query surface (see the lib.rs note on
// the removed pre-wired commands): exactly ONE query command, `query_service`, scoped to the one
// job the webview cannot do itself — evaluate a SERVICE-bearing query over a snapshot of the
// live workspace store, joining local rows with rows fetched from remote SPARQL endpoints —
// plus `cancel_service_query`, which asks one such run to stop.
//
// OPT-IN: the whole capability sits behind this crate's non-default `federation` cargo feature
// (which forwards to `sparq-engine/service`). A lean build compiles a stub that fails LOUDLY
// with a rebuild hint — never a silent no-op — so the default build's dependency graph gains no
// HTTP/TLS stack (the same discipline as the `hdt` feature).
//
// SECURITY — FAIL-CLOSED EGRESS (threat-model B4, the SERVICE SSRF primitive): every call
// installs the engine's STRICT allowlist-only egress policy (`with_service_egress_policy(true,
// …)` — the SAME policy the network-exposed sparq-server wires to `--service-allow`). Only the
// endpoints on the per-workspace allowlist the user explicitly configured in the GUI are
// reachable; EVERYTHING else — including public hosts — is refused PRE-HTTP with a typed error
// carrying `SERVICE_EGRESS_REFUSED_MARKER` (a clean refusal, never a hang, no socket is ever
// dialed). An empty allowlist therefore refuses every SERVICE endpoint: the default is closed.
// The allowlist is the user's explicit per-workspace configuration (the GUI equivalent of the
// server operator's `--service-allow`); the webview passes it per-call because the setting
// lives with the workspace record the frontend owns. A script could pass another list, so the
// user agrees to each entry once in a dialog of the operating system (network.rs).
//
// HONESTY: no performance number is asserted. Remote round-trips are bounded by the transport's
// own finite default timeout (sparq-engine-service `HttpTransport`), so a slow endpoint errors
// rather than hanging the command indefinitely.
//
// SCHEDULING AND CANCELLATION: a synchronous Tauri command blocks the main thread, so the run
// goes to a blocking worker thread. Cancellation is cooperative: the engine sees the flag at its
// next budget poll. The blocking HTTP round-trip itself cannot be interrupted; it ends when the
// endpoint answers or at the transport's own finite timeout (sparq-engine-service
// `HttpTransport`). The frontend therefore stops waiting at once and discards the late answer.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::network::{system_dialog, Consent};

/// The answer to a native SERVICE run, tagged with the form of the query the ENGINE parsed, so
/// the webview never has to guess it from the text. Serialises as `{ kind, body }`.
#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(tag = "kind", content = "body", rename_all = "lowercase")]
#[cfg_attr(not(feature = "federation"), allow(dead_code))]
pub enum ServiceAnswer {
    /// SELECT / ASK: the SPARQL 1.1 JSON results document the in-tab engine's `query` returns.
    Solutions(String),
    /// CONSTRUCT / DESCRIBE: the N-Triples document the in-tab engine's `queryQuads` returns.
    Graph(String),
}

/// How many cancellations of not-yet-known runs are remembered (see [`RunTable::early`]).
const MAX_EARLY_CANCELS: usize = 32;

const CANCELLED: &str = "The SERVICE run was cancelled.";

#[derive(Default)]
struct RunTable {
    /// One cancellation flag per run in flight, by the id the webview chose.
    live: HashMap<String, Arc<AtomicBool>>,
    /// Cancelled ids with no live run. A cancel is a tiny message and the run carries the whole
    /// dataset, so the cancel can arrive first; the run then has to find it here. A cancel that
    /// arrives after its run ended also lands here, so the list is bounded.
    early: VecDeque<String>,
}

/// The native SERVICE runs in flight (Tauri managed state).
#[derive(Clone, Default)]
pub struct ServiceRuns(Arc<Mutex<RunTable>>);

impl ServiceRuns {
    fn table(&self) -> MutexGuard<'_, RunTable> {
        // Every critical section leaves the table consistent, so poisoning carries no meaning.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin(&self, id: String) -> Result<LiveRun, String> {
        let mut table = self.table();
        if table.live.contains_key(&id) {
            return Err("A SERVICE run with this id is already in flight.".to_string());
        }
        let cancelled_early = table.early.iter().position(|e| *e == id);
        if let Some(at) = cancelled_early {
            table.early.remove(at);
        }
        let cancel = Arc::new(AtomicBool::new(cancelled_early.is_some()));
        table.live.insert(id.clone(), Arc::clone(&cancel));
        drop(table);
        Ok(LiveRun {
            runs: self.clone(),
            id,
            cancel,
        })
    }

    /// Ask run `id` to stop. Returns whether it was in flight.
    fn cancel(&self, id: String) -> bool {
        let mut table = self.table();
        if let Some(flag) = table.live.get(&id) {
            flag.store(true, Ordering::Relaxed);
            return true;
        }
        if table.early.len() == MAX_EARLY_CANCELS {
            table.early.pop_front();
        }
        table.early.push_back(id);
        false
    }
}

/// One registered run. Dropping it removes the registry entry, so every exit path (answer,
/// error, cancellation, panic) cleans up.
struct LiveRun {
    runs: ServiceRuns,
    id: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for LiveRun {
    fn drop(&mut self) {
        self.runs.table().live.remove(&self.id);
    }
}

/// Evaluate a (typically SERVICE-bearing) query over a snapshot of the live
/// workspace store, under the STRICT fail-closed egress allowlist. `dataset` is the whole
/// workspace dataset as N-Quads (the same wire format the native loader returns); `allow` is
/// the per-workspace egress allowlist (`host` / `host:port` / `*.suffix` entries — the same
/// grammar as sparq-server's `--service-allow`). `run_id` is the caller's fresh id for
/// [`cancel_service_query`]. The answer has the same shape the in-tab WASM engine produces, so
/// the existing multi-view result panel renders it unchanged.
#[tauri::command]
pub async fn query_service<R: tauri::Runtime>(
    window: tauri::WebviewWindow<R>,
    consent: tauri::State<'_, Consent>,
    runs: tauri::State<'_, ServiceRuns>,
    run_id: String,
    dataset: String,
    query: String,
    allow: Vec<String>,
) -> Result<ServiceAnswer, String> {
    if cfg!(feature = "federation") {
        let (consent, entries) = (consent.inner().clone(), allow.clone());
        let ask = system_dialog(window);
        tauri::async_runtime::spawn_blocking(move || consent.permit_service(&entries, &*ask))
            .await
            .map_err(|e| format!("The question to the user failed: {e}"))??;
    }
    run_off_thread(&runs, run_id, dataset, query, allow).await
}

/// Ask an in-flight [`query_service`] run to stop at its next engine check. Returns whether the
/// run was in flight; an unknown or finished id is harmless.
#[tauri::command]
pub fn cancel_service_query(runs: tauri::State<'_, ServiceRuns>, run_id: String) -> bool {
    runs.cancel(run_id)
}

/// The command body, factored out so it can be tested without a Tauri runtime.
async fn run_off_thread(
    runs: &ServiceRuns,
    run_id: String,
    dataset: String,
    query: String,
    allow: Vec<String>,
) -> Result<ServiceAnswer, String> {
    let run = runs.begin(run_id)?;
    tauri::async_runtime::spawn_blocking(move || run.evaluate(&dataset, &query, allow))
        .await
        .map_err(|e| format!("The native SERVICE run ended unexpectedly: {e}"))?
}

impl LiveRun {
    #[cfg(feature = "federation")]
    fn evaluate(
        &self,
        dataset: &str,
        query: &str,
        allow: Vec<String>,
    ) -> Result<ServiceAnswer, String> {
        let graph_form = sparq_engine::PreparedQuery::parse(query)?.is_graph_form();
        self.check()?;
        // An empty snapshot is a legal store (a fresh workspace); parse otherwise. N-Quads is the
        // GUI's whole-dataset wire format, so named graphs survive into the native evaluation.
        let graph = if dataset.trim().is_empty() {
            sparq_core::Graph::new()
        } else {
            sparq_core::Graph::load_dataset(dataset, "nquads")?
        };
        self.check()?;
        let budget = sparq_engine::QueryBudget::cancelled_by(Arc::clone(&self.cancel));
        // STRICT allowlist-only egress for the whole evaluation: any SERVICE endpoint not on the
        // user's per-workspace allowlist is refused pre-HTTP (fail-closed; empty list = refuse
        // all). Each branch is the entry point the matching wasm binding calls.
        let answer = sparq_engine::with_service_egress_policy(true, allow, || {
            if graph_form {
                sparq_engine::construct_ntriples_with_budget(&graph, query, &budget)
                    .map(ServiceAnswer::Graph)
            } else {
                sparq_engine::query_json_with_budget(&graph, query, &budget)
                    .map(ServiceAnswer::Solutions)
            }
        });
        // Checked before the answer is looked at: a stopped run reports the stop, whether the
        // engine noticed the flag, failed for another reason, or had already finished.
        self.check()?;
        answer
    }

    /// Lean-build stub: federation is compiled out, so a SERVICE run fails LOUDLY with an
    /// actionable rebuild hint instead of silently mis-reporting (the `hdt` feature's discipline).
    #[cfg(not(feature = "federation"))]
    fn evaluate(
        &self,
        _dataset: &str,
        _query: &str,
        _allow: Vec<String>,
    ) -> Result<ServiceAnswer, String> {
        self.check()?;
        Err(
            "Federated SERVICE queries are not compiled into this build — rebuild the desktop app \
             with `cargo build --features federation` to run SERVICE queries."
                .to_string(),
        )
    }

    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run the whole command body, minus Tauri's argument plumbing.
    fn answer(dataset: &str, query: &str, allow: Vec<String>) -> Result<ServiceAnswer, String> {
        let runs = ServiceRuns::default();
        let out = tauri::async_runtime::block_on(run_off_thread(
            &runs,
            "run".into(),
            dataset.into(),
            query.into(),
            allow,
        ));
        assert!(
            runs.table().live.is_empty(),
            "every exit path must unregister the run"
        );
        out
    }

    #[cfg(feature = "federation")]
    fn solutions(out: ServiceAnswer) -> String {
        match out {
            ServiceAnswer::Solutions(body) => body,
            other => panic!("expected a solutions answer, got {other:?}"),
        }
    }

    /// The live workspace store's snapshot: one local triple binding `?s` → `?name`.
    const LOCAL_NQUADS: &str = "<http://example.org/alice> <http://example.org/name> \"Alice\" .";

    /// A SELECT that JOINS the local store with a remote SERVICE endpoint on `?s`.
    #[cfg(feature = "federation")]
    fn service_query(endpoint: &str) -> String {
        format!(
            "SELECT ?name ?age WHERE {{ ?s <http://example.org/name> ?name . \
             SERVICE <{endpoint}> {{ ?s <http://example.org/age> ?age }} }}"
        )
    }

    // ── the native-lane acceptance e2e (feature ON): a LIVE loopback SPARQL endpoint ──

    /// Bind a loopback server that accepts one HTTP request (draining headers + body) and
    /// answers with `body` as a SPARQL-Results-JSON 200. Returns the ephemeral port. The same
    /// single-shot pattern as sparq-engine-service's `http_transport_tests::serve_once`.
    #[cfg(feature = "federation")]
    fn serve_srj_once(body: String) -> u16 {
        serve_srj_once_after(body, || {})
    }

    /// [`serve_srj_once`], but call `hold` between reading the request and answering it.
    #[cfg(feature = "federation")]
    fn serve_srj_once_after(body: String, hold: impl FnOnce() + Send + 'static) -> u16 {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            // Drain the request headers, remembering Content-Length so the (POSTed) SPARQL
            // request body can be drained too before we respond.
            let mut content_length = 0usize;
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line
                    .to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(str::trim)
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    content_length = v;
                }
            }
            if content_length > 0 {
                let mut body_buf = vec![0u8; content_length];
                let _ = reader.read_exact(&mut body_buf);
            }
            hold();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/sparql-results+json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = reader.get_mut().write_all(response.as_bytes());
        });
        port
    }

    /// The remote half of every join here: `?s` → `?age` for the subject the local store binds.
    #[cfg(feature = "federation")]
    const REMOTE_AGE_SRJ: &str = r#"{"head":{"vars":["s","age"]},"results":{"bindings":[
        {"s":{"type":"uri","value":"http://example.org/alice"},
         "age":{"type":"literal","value":"30",
                "datatype":"http://www.w3.org/2001/XMLSchema#integer"}}
    ]}}"#;

    /// ACCEPTANCE (sq-ixc3.14): a query with `SERVICE <local-test-sparq-endpoint>` returns rows
    /// JOINED across the live workspace snapshot and the remote endpoint — through the REAL
    /// engine federation client (HTTP transport + SRJ parse + join), with the endpoint
    /// explicitly allowlisted.
    #[test]
    #[cfg(feature = "federation")]
    fn service_query_joins_local_store_with_a_live_loopback_endpoint() {
        let port = serve_srj_once(REMOTE_AGE_SRJ.into());
        let endpoint = format!("http://127.0.0.1:{port}/sparql");

        let json = solutions(
            answer(
                LOCAL_NQUADS,
                &service_query(&endpoint),
                vec![format!("127.0.0.1:{port}")],
            )
            .expect("the allowlisted SERVICE join must succeed"),
        );

        // The JOINED row carries the LOCAL binding ("Alice") AND the REMOTE binding ("30") —
        // a mutation dropping either side of the join flips this red.
        assert!(
            json.contains("Alice"),
            "local binding must survive the join: {json}"
        );
        assert!(
            json.contains("\"30\""),
            "remote binding must be joined in: {json}"
        );
    }

    /// ACCEPTANCE (sq-ixc3.14): an endpoint NOT on the allowlist is refused CLEANLY — a typed
    /// pre-HTTP refusal carrying the stable marker, not a hang (no socket is ever dialed: the
    /// port below has no listener, so anything but a pre-HTTP refusal would surface as a
    /// connect error or a timeout instead of the marker).
    #[test]
    #[cfg(feature = "federation")]
    fn service_endpoint_off_the_allowlist_is_refused_fail_closed() {
        let query = service_query("http://127.0.0.1:9/sparql");

        // Empty allowlist (the fresh-workspace default): EVERY endpoint refused.
        let err = answer(LOCAL_NQUADS, &query, Vec::new())
            .expect_err("an empty allowlist must refuse every SERVICE endpoint");
        assert!(
            err.contains(sparq_engine::SERVICE_EGRESS_REFUSED_MARKER),
            "refusal must carry the stable egress marker, got: {err}"
        );

        // A non-empty allowlist that does NOT cover the endpoint refuses it too (strict
        // allowlist-only, not deny-private): being on the list is the ONLY way through.
        let err = answer(LOCAL_NQUADS, &query, vec!["query.example.org".to_string()])
            .expect_err("a non-matching allowlist must refuse the endpoint");
        assert!(
            err.contains(sparq_engine::SERVICE_EGRESS_REFUSED_MARKER),
            "refusal must carry the stable egress marker, got: {err}"
        );
    }

    /// A refused SERVICE evaluation must not leak partial results: the refusal is an `Err`,
    /// never an empty-but-`Ok` result set (the frontend distinguishes "no rows" from "refused").
    #[test]
    #[cfg(feature = "federation")]
    fn refusal_is_an_error_not_an_empty_result() {
        let out = answer(LOCAL_NQUADS, &service_query("http://127.0.0.1:9/x"), vec![]);
        assert!(out.is_err(), "refusal must be Err, got: {out:?}");
    }

    /// A plain (non-SERVICE) query still runs natively under the strict policy — the policy
    /// gates egress, not local evaluation.
    #[test]
    #[cfg(feature = "federation")]
    fn non_service_query_runs_under_the_strict_policy() {
        let json = solutions(
            answer(
                LOCAL_NQUADS,
                "SELECT ?name WHERE { ?s <http://example.org/name> ?name }",
                Vec::new(),
            )
            .expect("a local-only query needs no egress"),
        );
        assert!(json.contains("Alice"), "local rows must come back: {json}");
    }

    // ── graph forms ──

    /// CONSTRUCT and DESCRIBE run natively too, and answer in the N-Triples the in-tab engine's
    /// `queryQuads` binding produces. The form comes from the parser: both queries carry the
    /// other form's keyword where a text scan would find it first.
    #[test]
    #[cfg(feature = "federation")]
    fn graph_forms_join_a_live_loopback_endpoint_and_return_ntriples() {
        let construct = |endpoint: &str| {
            format!(
                "PREFIX select: <http://example.org/> \
                 CONSTRUCT {{ ?s select:profile ?name , ?age }} WHERE {{ ?s select:name ?name . \
                 SERVICE <{endpoint}> {{ ?s select:age ?age }} }}"
            )
        };
        let port = serve_srj_once(REMOTE_AGE_SRJ.into());
        let out = answer(
            LOCAL_NQUADS,
            &construct(&format!("http://127.0.0.1:{port}/sparql")),
            vec![format!("127.0.0.1:{port}")],
        );
        let Ok(ServiceAnswer::Graph(nt)) = out else {
            panic!("expected a graph answer, got {out:?}");
        };
        let mut lines: Vec<&str> = nt.lines().collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            [
                "<http://example.org/alice> <http://example.org/profile> \"30\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
                "<http://example.org/alice> <http://example.org/profile> \"Alice\" .",
            ]
        );

        let port = serve_srj_once(REMOTE_AGE_SRJ.into());
        let out = answer(
            LOCAL_NQUADS,
            &format!(
                "# not a SELECT\nDESCRIBE ?s WHERE {{ \
                 SERVICE <http://127.0.0.1:{port}/sparql> {{ ?s <http://example.org/age> ?age }} }}"
            ),
            vec![format!("127.0.0.1:{port}")],
        );
        assert_eq!(out, Ok(ServiceAnswer::Graph(format!("{LOCAL_NQUADS}\n"))));
    }

    /// These graph queries are refused with the same error as the SELECT form, not answered
    /// with an empty graph.
    #[test]
    #[cfg(feature = "federation")]
    fn graph_forms_are_refused_off_the_allowlist() {
        for query in [
            "CONSTRUCT { ?s ?p ?o } WHERE { SERVICE <http://127.0.0.1:9/x> { ?s ?p ?o } }",
            "DESCRIBE ?s WHERE { SERVICE <http://127.0.0.1:9/x> { ?s ?p ?o } }",
        ] {
            for allow in [vec![], vec!["query.example.org".to_string()]] {
                let err = answer(LOCAL_NQUADS, query, allow).expect_err("must be refused");
                assert!(
                    err.contains(sparq_engine::SERVICE_EGRESS_REFUSED_MARKER),
                    "{query}: {err}"
                );
            }
        }
    }

    /// The wire shape the webview reads (lib/federation.ts `ServiceAnswer`).
    #[test]
    fn answers_serialise_as_kind_and_body() {
        for (answer, kind) in [
            (ServiceAnswer::Solutions("x".into()), "solutions"),
            (ServiceAnswer::Graph("x".into()), "graph"),
        ] {
            assert_eq!(
                serde_json::to_value(&answer).unwrap(),
                serde_json::json!({ "kind": kind, "body": "x" })
            );
        }
    }

    // ── cancellation ──

    /// Stop while the first of two endpoints holds its response: the run ends as cancelled when
    /// that response arrives, and the engine never dials the second endpoint. Meanwhile a second
    /// run is not affected.
    #[test]
    #[cfg(feature = "federation")]
    fn cancelling_a_run_stops_it_at_the_next_engine_check() {
        use std::sync::mpsc::channel;
        let (asked_tx, asked_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let first = serve_srj_once_after(REMOTE_AGE_SRJ.into(), move || {
            asked_tx.send(()).expect("test alive");
            release_rx.recv().expect("test alive");
        });
        let second = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        second.set_nonblocking(true).expect("nonblocking");
        let second_port = second.local_addr().expect("local addr").port();

        let runs = ServiceRuns::default();
        let query = format!(
            "CONSTRUCT {{ ?s ?p ?age }} WHERE {{ \
             SERVICE <http://127.0.0.1:{first}/x> {{ ?s <http://example.org/age> ?age }} \
             SERVICE <http://127.0.0.1:{second_port}/x> {{ ?s ?p ?age }} }}"
        );
        let allow = vec![
            format!("127.0.0.1:{first}"),
            format!("127.0.0.1:{second_port}"),
        ];
        let slow = tauri::async_runtime::spawn({
            let runs = runs.clone();
            async move { run_off_thread(&runs, "slow".into(), String::new(), query, allow).await }
        });
        asked_rx.recv().expect("the first endpoint is asked");
        assert!(runs.cancel("slow".into()), "the run is in flight");

        let other = tauri::async_runtime::block_on(run_off_thread(
            &runs,
            "other".into(),
            LOCAL_NQUADS.into(),
            "ASK { ?s ?p ?o }".into(),
            Vec::new(),
        ));
        assert!(solutions(other.expect("a concurrent run is independent")).contains("true"));

        release_tx.send(()).expect("endpoint alive");
        let out = tauri::async_runtime::block_on(slow).expect("no panic");
        assert_eq!(out, Err(CANCELLED.to_string()));
        assert_eq!(
            second
                .accept()
                .expect_err("the second endpoint must not be dialed")
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(runs.table().live.is_empty());
    }

    /// A cancel can overtake the (much larger) run message: the run must still see it.
    #[test]
    fn a_cancel_that_arrives_before_its_run_still_stops_it() {
        let runs = ServiceRuns::default();
        assert!(!runs.cancel("late".into()), "nothing is in flight yet");
        let start = |id: &str| {
            tauri::async_runtime::block_on(run_off_thread(
                &runs,
                id.into(),
                LOCAL_NQUADS.into(),
                "ASK { ?s ?p ?o }".into(),
                Vec::new(),
            ))
        };
        assert_eq!(start("late"), Err(CANCELLED.to_string()));
        assert_ne!(
            start("next"),
            Err(CANCELLED.to_string()),
            "only the named run is stopped"
        );
        assert!(
            runs.table().early.is_empty(),
            "the early cancel is consumed"
        );
    }

    #[test]
    fn unknown_cancels_are_bounded_and_ids_are_exclusive() {
        let runs = ServiceRuns::default();
        for i in 0..MAX_EARLY_CANCELS + 5 {
            assert!(!runs.cancel(format!("unknown-{i}")));
        }
        assert_eq!(runs.table().early.len(), MAX_EARLY_CANCELS);

        let held = runs.begin("a".into()).expect("fresh id");
        assert!(
            runs.begin("a".into()).is_err(),
            "a live id cannot be taken over"
        );
        assert!(
            runs.table().live.contains_key("a"),
            "the refusal leaves the live run alone"
        );
        drop(held);
        assert!(runs.begin("a".into()).is_ok());
    }

    #[test]
    fn a_panicking_run_is_unregistered() {
        let runs = ServiceRuns::default();
        let run = runs.begin("a".into()).expect("fresh id");
        let panicked = std::thread::spawn(move || {
            let _run = run;
            panic!("engine bug");
        });
        assert!(panicked.join().is_err());
        assert!(runs.table().live.is_empty());
    }

    /// Lean build (feature OFF): the stub fails LOUDLY with the actionable rebuild hint —
    /// never a silent no-op or a mis-parse.
    #[test]
    #[cfg(not(feature = "federation"))]
    fn lean_build_fails_loudly_with_a_rebuild_hint() {
        let err = answer(LOCAL_NQUADS, "SELECT * WHERE { ?s ?p ?o }", Vec::new())
            .expect_err("the lean-build stub must be an Err");
        assert!(err.contains("--features federation"), "got: {err}");
    }
}

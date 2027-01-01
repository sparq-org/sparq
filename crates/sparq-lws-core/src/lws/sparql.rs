//! Access-controlled LWS query view; the protocol implementation is shared with Solid.

use super::{access::Action, method_not_allowed, problem, Agent, LwsRequest, LwsState};
use crate::error::{ServerError, ServerResult};
use crate::ldp::content::{classify, RdfFormat};
use crate::sparql_protocol as protocol;
use crate::sparql_view::{self, CpuStage, Deadline, QueryRefusal, Surface, View, ViewSource};
use crate::store::Store;
use axum::http::{header, Method};
use axum::response::Response;
use bytes::Bytes;
use oxrdf::NamedNode;
use std::collections::BTreeSet;

pub(super) const PATH: &str = "/.lws/sparql";

pub(super) async fn handle<S: Store + 'static>(
    state: &LwsState<S>,
    req: &LwsRequest,
    agent: &Agent,
) -> Response {
    let mut response = respond(state, req, agent)
        .await
        .unwrap_or_else(|refusal| refusal.mark(problem(refusal.status(), refusal.detail())));
    super::add_link(
        response.headers_mut(),
        &state.cfg.storage(),
        &format!("{}storage", super::LWS_NS),
        None,
    );
    response
}

async fn respond<S: Store + 'static>(
    state: &LwsState<S>,
    req: &LwsRequest,
    agent: &Agent,
) -> Result<Response, QueryRefusal> {
    let deadline = Deadline::new(&state.cfg.sparql);
    let request = match req.method {
        Method::GET => {
            protocol::parse_parameters(req.query.as_deref().unwrap_or_default().as_bytes())
        }
        Method::POST
            if !req.header(header::CONTENT_TYPE).is_some_and(|ct| {
                ct.split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("application/sparql-update")
            }) =>
        {
            protocol::parse_post(req.query.as_deref(), &req.headers, &req.body)
        }
        _ => return Ok(method_not_allowed("GET, POST")),
    };
    let request = match request {
        Err(protocol::ProtocolError::Update) => return Ok(method_not_allowed("GET, POST")),
        request => request?,
    };
    if request.is_update() {
        return Ok(method_not_allowed("GET, POST"));
    }
    let query = protocol::prepare(request)?;
    let cpu = CpuStage {
        slots: &state.sparql_slots,
        admission: req.admission.clone(),
        #[cfg(test)]
        gates: std::mem::take(&mut *state.sparql_gates.lock().unwrap()),
    };
    sparql_view::answer(
        &AgentView { state, agent },
        query,
        &req.headers,
        &state.cfg.sparql,
        deadline,
        cpu,
    )
    .await
}

struct AgentView<'a, S: Store> {
    state: &'a LwsState<S>,
    agent: &'a Agent,
}

#[async_trait::async_trait]
impl<S: Store + 'static> ViewSource for AgentView<'_, S> {
    const SURFACE: Surface = Surface::Lws;

    async fn collect(
        &self,
        barrier: bool,
        deadline: Deadline,
    ) -> Option<Result<View, QueryRefusal>> {
        let snapshot = self.state.store.snapshot(barrier).await?;
        let stopped = || deadline.passed() || !snapshot.unchanged();
        let view = assemble(self.state, self.agent, stopped).await;
        snapshot.unchanged().then_some(view)
    }
}

async fn assemble<S: Store + 'static>(
    state: &LwsState<S>,
    agent: &Agent,
    stopped: impl Fn() -> bool,
) -> Result<View, QueryRefusal> {
    let root = state.cfg.storage();
    let mut queue = vec![root.clone()];
    let mut seen = BTreeSet::new();
    let mut view = View::new(&state.cfg.sparql);
    while let Some(uri) = queue.pop() {
        if stopped() {
            return Err(QueryRefusal::Timeout);
        }
        if !uri.starts_with(&root)
            || super::names_record(&uri)
            || crate::ldp::target::names_lws_service_record(&uri, &root)
            || uri
                .strip_prefix(&root)
                .is_some_and(|p| p.starts_with(".well-known/"))
            || !seen.insert(uri.clone())
        {
            continue;
        }
        // Set aside until a stuck change is put back: what it holds cannot be told now.
        if !state.visible(&uri) {
            return Err(QueryRefusal::Busy);
        }
        // Traverse containment regardless of permission on the container; membership itself
        // is never emitted, and a child may have its own independent grant.
        if uri.ends_with('/') {
            let children = sparql_view::read(&uri, || state.store.list_children(&uri)).await?;
            for child in children.into_iter().flatten() {
                // Kept in `queue`, then in `seen`.
                view.hold_name(child.as_str(), 1)?;
                queue.push(child.as_str().to_string());
            }
        }
        let resource = sparql_view::read(&uri, || authorized_resource(state, agent, &uri)).await?;
        let Some(document) = resource.flatten() else {
            continue;
        };
        let Ok(name) = NamedNode::new(uri) else {
            continue;
        };
        view.admit(name, document)?;
    }
    Ok(view)
}

/// The resource at `uri` with its RDF document if it has one, or `None` when `agent` may not
/// read it or nothing is there. A failed read or decision is an error, never `None`. Metadata that
/// was read but does not parse denies, as in every access check.
async fn authorized_resource<S: Store + 'static>(
    state: &LwsState<S>,
    agent: &Agent,
    uri: &str,
) -> ServerResult<Option<Option<(RdfFormat, Bytes)>>> {
    match state.check(Action::Read, uri, agent).await {
        Ok(true) => {}
        Ok(false) | Err(ServerError::InvalidMetadata(_)) => return Ok(None),
        Err(error) => return Err(error),
    }
    let Some(meta) = state.store.meta(uri).await? else {
        return Ok(None);
    };
    let format = classify(Some(&meta.content_type)).ok();
    let Some(format) = format.filter(|_| !uri.ends_with('/')) else {
        return Ok(Some(None));
    };
    let body = state.store.read_at(uri, &meta).await?;
    Ok(Some(Some((format, body))))
}

#[cfg(test)]
mod tests {
    use super::super::{
        access, records, test_store::FlakyStore, tokens, LwsConfig, ResourceMeta, LWS_JSON,
    };
    use super::*;
    use crate::app::{with_overload_layers, OverloadConfig};
    use crate::sparql_view::{CpuGate, CpuGates};
    use crate::SparqlLimits;
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        Router,
    };
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::Duration;
    use tokio::sync::Semaphore;
    use tower::ServiceExt;

    const BASE: &str = "https://progress.example";
    const WRITER: &str = "https://id.example/writer";
    const READER: &str = "https://id.example/reader";

    async fn fixture(timeout: Duration) -> (LwsState<FlakyStore>, Router) {
        fixture_with(timeout, |_| {}).await
    }

    async fn fixture_with(
        timeout: Duration,
        configure: impl FnOnce(&mut LwsConfig),
    ) -> (LwsState<FlakyStore>, Router) {
        let mut cfg = LwsConfig::new(BASE);
        cfg.owner = Some(WRITER.into());
        cfg.sparql.timeout = Some(timeout);
        configure(&mut cfg);
        let state = LwsState::new(FlakyStore::new(), cfg).await.unwrap();
        for name in ["a", "b"] {
            let uri = format!("{BASE}/{name}");
            state
                .store
                .create_in_container(
                    &state.cfg.storage(),
                    &uri,
                    Bytes::from_static(b"<urn:s> <urn:x> 0; <urn:y> 0 ."),
                    "text/turtle",
                )
                .await
                .unwrap();
            state
                .put_resource_meta(
                    &uri,
                    &ResourceMeta {
                        creator: Some(WRITER.into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
        state.access.put_grant_for_test(
            "read",
            access::policies(
                &json!([
                    {"type":"AccessPolicy","action":["read"],"assignee":READER}
                ]),
                &state.cfg.storage(),
            )
            .unwrap(),
        );
        let app = Router::new()
            .fallback(super::super::dispatch::<FlakyStore>)
            .with_state(state.clone());
        (state, app)
    }

    async fn call(
        state: &LwsState<FlakyStore>,
        app: Router,
        who: &str,
        method: &str,
        path: &str,
        body: &str,
    ) -> Response {
        let token = tokens::mint(&state.cfg, who, "https://app.example/", &state.cfg.realm());
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .header(
                    "content-type",
                    if method == "POST" {
                        "application/sparql-query"
                    } else {
                        "text/turtle"
                    },
                )
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
    }

    async fn query(state: &LwsState<FlakyStore>, app: Router) -> Response {
        call(
            state,
            app,
            READER,
            "POST",
            PATH,
            "SELECT ?g ?x ?y { GRAPH ?g { ?s <urn:x> ?x; <urn:y> ?y } }",
        )
        .await
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    async fn assert_generation(response: Response) {
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap())
                .unwrap();
        let rows = data["results"]["bindings"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let names: std::collections::BTreeSet<_> = rows
            .iter()
            .map(|row| row["g"]["value"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            std::collections::BTreeSet::from([
                "https://progress.example/a",
                "https://progress.example/b"
            ])
        );
        for row in rows {
            assert_eq!(row["x"]["value"], row["y"]["value"]);
        }
    }

    async fn query_under_barrier(
        state: &LwsState<FlakyStore>,
        app: Router,
    ) -> tokio::task::JoinHandle<Response> {
        let entered = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let changing = {
            let (state, entered, release) = (state.clone(), entered.clone(), release.clone());
            tokio::spawn(async move {
                state
                    .store
                    .change(async {
                        entered.add_permits(1);
                        release.acquire().await.unwrap().forget();
                    })
                    .await
                    .unwrap()
            })
        };
        entered.acquire().await.unwrap().forget();
        let reading = {
            let state = state.clone();
            tokio::spawn(async move { query(&state, app).await })
        };
        wait_until(|| state.store.barrier_pending()).await;
        release.add_permits(1);
        changing.await.unwrap();
        reading
    }

    async fn assert_assembly_busy(response: Response) {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "5");
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data["status"], 503);
        assert_eq!(
            data["detail"],
            "the storage is too busy to assemble a consistent view now"
        );
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!body.contains(BASE));
        assert!(!body.contains("urn:"));
    }

    #[tokio::test]
    async fn an_unreadable_decision_or_listing_fails_the_query_instead_of_dropping_a_graph() {
        let (state, app) = fixture(Duration::from_secs(4)).await;
        for (fault, of) in [
            (
                &state.store.fail_read_of,
                super::super::meta_key(&format!("{BASE}/b")),
            ),
            (&state.store.fail_list_of, state.cfg.storage()),
        ] {
            *fault.lock().unwrap() = Some(of);
            let response = query(&state, app.clone()).await;
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            *fault.lock().unwrap() = None;
        }
        assert_generation(query(&state, app).await).await;
    }

    /// Not a document of the storage's own, even if the index lists it as a member.
    #[tokio::test]
    async fn records_and_service_documents_are_no_graphs() {
        let (state, app) = fixture(Duration::from_secs(4)).await;
        for name in ["c.meta", ".lws/d", ".well-known/e"] {
            let uri = format!("{BASE}/{name}");
            state
                .store
                .create_in_container(
                    &state.cfg.storage(),
                    &uri,
                    Bytes::from_static(b"<urn:s> <urn:x> 0; <urn:y> 0 ."),
                    "text/turtle",
                )
                .await
                .unwrap();
        }
        assert_generation(query(&state, app).await).await;
    }

    /// Access checks deny on metadata that does not parse; a retry would never help.
    #[tokio::test]
    async fn malformed_metadata_denies_its_resource_and_fails_no_query() {
        const STRANGER: &str = "https://id.example/stranger";
        const GRAPHS: &str = "SELECT ?g { GRAPH ?g { ?s ?p ?o } }";
        let (state, app) = fixture(Duration::from_secs(4)).await;
        let record = super::super::meta_key(&format!("{BASE}/b"));
        let malformed = Bytes::from_static(b"{not json");
        state
            .store
            .write(&record, malformed, LWS_JSON)
            .await
            .unwrap();
        for (who, graphs) in [
            (READER, BTreeSet::from([format!("{BASE}/a")])),
            (STRANGER, BTreeSet::new()),
        ] {
            let response = call(&state, app.clone(), who, "POST", PATH, GRAPHS).await;
            assert_eq!(response.status(), StatusCode::OK, "{who}");
            let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            let data: Value = serde_json::from_slice(&bytes).unwrap();
            let rows = data["results"]["bindings"].as_array().unwrap();
            let seen = rows
                .iter()
                .map(|r| r["g"]["value"].as_str().unwrap().to_owned());
            assert_eq!(seen.collect::<BTreeSet<_>>(), graphs, "{who}");
        }
    }

    #[tokio::test]
    async fn writes_complete_when_barrier_assembly_spends_its_budget() {
        let budget = Duration::from_millis(100);
        let (state, app) = fixture_with(Duration::from_secs(4), |cfg| {
            cfg.sparql.barrier_budget = Some(budget);
        })
        .await;
        let body = Arc::new(Semaphore::new(0));
        *state.store.hold_next_read_reply_of.lock().unwrap() = Some((format!("{BASE}/b"), body));
        let reading = query_under_barrier(&state, app.clone()).await;
        wait_until(|| {
            state
                .store
                .hold_next_read_reply_of
                .lock()
                .unwrap()
                .is_none()
        })
        .await;
        assert!(state.store.barrier_pending());
        let written = tokio::time::timeout(
            budget + Duration::from_millis(400),
            call(
                &state,
                app.clone(),
                WRITER,
                "PUT",
                "/a",
                "<urn:s> <urn:x> 1; <urn:y> 1 .",
            ),
        )
        .await
        .expect("a write must be admitted when the query assembly budget ends");
        assert!(written.status().is_success());
        assert_assembly_busy(reading.await.unwrap()).await;
        assert!(!state.store.barrier_pending());
        assert_generation(query(&state, app).await).await;
    }

    #[tokio::test]
    async fn evaluation_releases_admission_and_keeps_its_assembled_view() {
        assert_write_during_cpu_work(false).await;
    }

    #[tokio::test]
    async fn parsing_releases_admission_and_keeps_its_assembled_view() {
        assert_write_during_cpu_work(true).await;
    }

    async fn assert_write_during_cpu_work(parsing: bool) {
        let (state, app) = fixture(Duration::from_secs(4)).await;
        let entered = Arc::new(Semaphore::new(0));
        let (release, receiver) = std::sync::mpsc::channel();
        let gate = Some(CpuGate {
            entered: entered.clone(),
            release: receiver,
        });
        *state.sparql_gates.lock().unwrap() = if parsing {
            CpuGates {
                parsing: gate,
                evaluation: None,
            }
        } else {
            CpuGates {
                parsing: None,
                evaluation: gate,
            }
        };
        let reading = query_under_barrier(&state, app.clone()).await;
        tokio::time::timeout(Duration::from_secs(1), entered.acquire())
            .await
            .expect("CPU work must reach the blocking pool")
            .unwrap()
            .forget();
        let written = tokio::time::timeout(
            Duration::from_millis(300),
            call(
                &state,
                app.clone(),
                WRITER,
                "PUT",
                "/a",
                "<urn:s> <urn:x> 1; <urn:y> 1 .",
            ),
        )
        .await
        .expect("CPU work must not hold writer admission");
        assert!(written.status().is_success());
        assert!(!reading.is_finished());
        release.send(()).unwrap();
        let response = reading.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        let rows = data["results"]["bindings"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["x"]["value"], "0");
            assert_eq!(row["y"]["value"], "0");
        }
        assert_generation(query(&state, app).await).await;
    }

    #[tokio::test]
    async fn barrier_budget_includes_waiting_for_changes_to_drain() {
        let (state, app) = fixture_with(Duration::from_secs(3), |cfg| {
            cfg.sparql.barrier_budget = Some(Duration::from_millis(100));
        })
        .await;
        let gate = Arc::new(Semaphore::new(0));
        *state.store.hold_next_write_of.lock().unwrap() = Some((format!("{BASE}/a"), gate.clone()));
        let writing = {
            let (state, app) = (state.clone(), app.clone());
            tokio::spawn(async move {
                call(
                    &state,
                    app,
                    WRITER,
                    "PUT",
                    "/a",
                    "<urn:s> <urn:x> 1; <urn:y> 1 .",
                )
                .await
            })
        };
        wait_until(|| state.store.hold_next_write_of.lock().unwrap().is_none()).await;
        let response = tokio::time::timeout(Duration::from_millis(500), query(&state, app.clone()))
            .await
            .expect("waiting for a change uses the assembly barrier budget");
        assert_assembly_busy(response).await;
        assert!(!state.store.barrier_pending());
        gate.add_permits(1);
        assert!(writing.await.unwrap().status().is_success());
        assert_generation(query(&state, app).await).await;
    }

    #[tokio::test]
    async fn evaluation_remains_bounded_by_the_request_deadline() {
        let (state, app) = fixture(Duration::from_millis(100)).await;
        let entered = Arc::new(Semaphore::new(0));
        let (release, receiver) = std::sync::mpsc::channel();
        state.sparql_gates.lock().unwrap().evaluation = Some(CpuGate {
            entered: entered.clone(),
            release: receiver,
        });
        let reading = query_under_barrier(&state, app.clone()).await;
        entered.acquire().await.unwrap().forget();
        let response = tokio::time::timeout(Duration::from_millis(500), reading)
            .await
            .expect("the HTTP response must respect the evaluation deadline")
            .unwrap();
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(!state.store.barrier_pending());
        release.send(()).unwrap();
        assert_generation(query(&state, app).await).await;
    }

    #[tokio::test]
    async fn a_query_waits_for_a_processor_within_its_deadline() {
        let (state, app) = fixture(Duration::from_millis(500)).await;
        let slots = state.sparql_slots.0.clone();
        let all = u32::try_from(slots.available_permits()).unwrap();
        let busy = slots.acquire_many(all).await.unwrap();
        let response = query(&state, app.clone()).await;
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        drop(busy);
        assert_generation(query(&state, app).await).await;
    }

    /// Work left behind by its request counts against both limits until it ends, and ends at the
    /// engine's next check.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn abandoned_work_keeps_its_permits_and_stops() {
        let (state, app) = fixture(Duration::from_secs(20)).await;
        let many: String = (0..1000)
            .map(|n| format!("<urn:s{n}> <urn:p> <urn:o{n}> .\n"))
            .collect();
        let written = call(&state, app.clone(), WRITER, "PUT", "/a", &many).await;
        assert!(written.status().is_success());
        let slots = state.sparql_slots.0.clone();
        let processors = slots.available_permits();
        let app = with_overload_layers(app, OverloadConfig::new(1, None));
        let entered = Arc::new(Semaphore::new(0));
        let (release, receiver) = std::sync::mpsc::channel();
        state.sparql_gates.lock().unwrap().evaluation = Some(CpuGate {
            entered: entered.clone(),
            release: receiver,
        });
        let request = {
            let (state, app) = (state.clone(), app.clone());
            // Left alone, it runs into the deadline.
            let long = "SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?a <urn:p> ?b . ?c <urn:p> ?d \
                 FILTER(SHA512(SHA512(SHA512(SHA512(CONCAT(STR(?a), STR(?d)))))) = STR(?b)) } }";
            tokio::spawn(async move { call(&state, app, READER, "POST", PATH, long).await })
        };
        entered.acquire().await.unwrap().forget();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert_eq!(slots.available_permits(), processors - 1);
        let shed = query(&state, app.clone()).await;
        assert_eq!(shed.status(), StatusCode::SERVICE_UNAVAILABLE);

        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while slots.available_permits() < processors {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the engine must stop when the request has gone");
        assert_eq!(query(&state, app).await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn invalid_barrier_budgets_are_refused_before_storage_startup() {
        for (budget, refusal) in [
            (Some(Duration::ZERO), "SOLID_SERVER_LWS_SPARQL_BARRIER_MS"),
            (
                Some(records::LOCK_WAIT),
                "SOLID_SERVER_LWS_SPARQL_BARRIER_MS",
            ),
            (None, "an LWS query needs a barrier budget"),
        ] {
            let mut cfg = LwsConfig::new(BASE);
            cfg.sparql.barrier_budget = budget;
            let store = FlakyStore::new();
            let result = super::super::router(store.clone(), cfg).await;
            let error = result.expect_err("invalid barrier budget must prevent startup");
            assert!(error.contains(refusal), "{error}");
            assert!(!store.exists(&format!("{BASE}/")).await.unwrap());
        }
        let defaults = LwsConfig::new(BASE).sparql;
        assert_eq!(defaults.barrier_budget, Some(Duration::from_millis(500)));
        assert_eq!(defaults.max_resources, Some(10_000));
        assert_eq!(defaults.max_bytes, Some(64 << 20));
        let shortest = SparqlLimits {
            barrier_budget: Some(Duration::from_nanos(1)),
            ..Default::default()
        };
        assert!(shortest.validate().is_ok());
    }

    #[test]
    fn empty_barrier_environment_uses_the_default() {
        const KEY: &str = "SOLID_SERVER_LWS_SPARQL_BARRIER_MS";
        const CASE: &str = "SPARQ_TEST_BARRIER_ENV_CASE";
        if let Ok(case) = std::env::var(CASE) {
            let cfg = LwsConfig::from_env(BASE);
            match case.as_str() {
                "unset" | "empty" | "whitespace" => {
                    assert_eq!(
                        cfg.unwrap().sparql.barrier_budget,
                        Some(Duration::from_millis(500))
                    );
                }
                "custom" => {
                    assert_eq!(
                        cfg.unwrap().sparql.barrier_budget,
                        Some(Duration::from_millis(125))
                    );
                }
                "zero" => assert!(cfg.expect_err("zero must still be refused").contains(KEY)),
                _ => panic!("unknown environment case"),
            }
            return;
        }
        // Each configuration is read in a separate process, leaving concurrent tests alone.
        for (case, value) in [
            ("unset", None),
            ("empty", Some("")),
            ("whitespace", Some(" \t ")),
            ("custom", Some(" 125 ")),
            ("zero", Some("0")),
        ] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            for (key, _) in std::env::vars_os() {
                if key.to_string_lossy().starts_with("SOLID_SERVER_") {
                    child.env_remove(key);
                }
            }
            child
                .args([
                    "--exact",
                    "lws::sparql::tests::empty_barrier_environment_uses_the_default",
                ])
                .env(CASE, case);
            if let Some(value) = value {
                child.env(KEY, value);
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{case}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn queries_make_progress_under_sustained_writes() {
        let (state, app) = fixture(Duration::from_secs(2)).await;
        let ready = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        *state.store.write_cycles.lock().unwrap() = Some(super::super::test_store::WriteCycles {
            uris: vec![format!("{BASE}/a"), format!("{BASE}/b")],
            entered: ready.clone(),
            release: release.clone(),
        });
        let mut writers = Vec::new();
        for name in ["a", "b"] {
            let (state, app, stop) = (state.clone(), app.clone(), stop.clone());
            writers.push(tokio::spawn(async move {
                let mut n = 0;
                while !stop.load(Ordering::SeqCst) {
                    n += 1;
                    let response = call(
                        &state,
                        app.clone(),
                        WRITER,
                        "PUT",
                        &format!("/{name}"),
                        &format!("<urn:s> <urn:x> {n}; <urn:y> {n} ."),
                    )
                    .await;
                    assert!(response.status().is_success());
                }
            }));
        }
        ready.acquire_many(2).await.unwrap().forget();
        let reading = {
            let state = state.clone();
            tokio::spawn(async move { query(&state, app).await })
        };
        // One change stays held until the replacement of the other has entered.
        loop {
            release.add_permits(1);
            tokio::select! {
                _ = wait_until(|| state.store.barrier_pending()) => break,
                next = ready.acquire() => next.unwrap().forget(),
                _ = wait_until(|| reading.is_finished()) => break,
            }
        }
        stop.store(true, Ordering::SeqCst);
        release.add_permits(8);
        let response = reading.await.unwrap();
        for writer in writers {
            writer.await.unwrap();
        }
        assert_generation(response).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queries_complete_while_record_settlement_waits() {
        let (state, app) = fixture(Duration::from_millis(200)).await;
        let container = state.cfg.absolute(super::super::REQUESTS_PATH);
        let record = format!("{container}settling");
        state
            .store
            .create_in_container(&container, &record, Bytes::from_static(b"{}"), LWS_JSON)
            .await
            .unwrap();
        let gate = Arc::new(Semaphore::new(0));
        *state.store.unsettle_next_delete_of.lock().unwrap() = Some((record.clone(), gate));
        state.store.hang_fence.store(true, Ordering::SeqCst);
        let removal = {
            let (state, container, record) = (state.clone(), container.clone(), record.clone());
            tokio::spawn(async move {
                records::remove_record(
                    &state,
                    &container,
                    &record,
                    "record",
                    records::Listed::InContainer,
                    records::Remover::Sweeper,
                    None,
                    records::at_once(|| Some(())),
                    |_, _, ()| None,
                )
                .await
            })
        };
        wait_until(|| state.store.fences_tried.load(Ordering::SeqCst) >= 1).await;
        assert!(!removal.is_finished());
        assert_generation(query(&state, app.clone()).await).await;
        wait_until(|| state.store.fences_tried.load(Ordering::SeqCst) >= 2).await;
        assert_generation(query(&state, app).await).await;
        removal.abort();
        let _ = removal.await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn top_level_changes_have_a_bounded_barrier_wait() {
        let (state, app) = fixture(Duration::from_secs(5)).await;
        let held = state.store.snapshot(true).await.unwrap();
        let response = tokio::time::timeout(
            records::LOCK_WAIT + Duration::from_secs(1),
            call(
                &state,
                app.clone(),
                WRITER,
                "PUT",
                "/a",
                "<urn:s> <urn:x> 1; <urn:y> 1 .",
            ),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        drop(held);
        assert_generation(query(&state, app).await).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn detached_changes_finish_after_the_request_is_cancelled() {
        let (state, app) = fixture(Duration::from_millis(100)).await;
        let gate = Arc::new(Semaphore::new(0));
        *state.store.hold_next_write_of.lock().unwrap() = Some((format!("{BASE}/a"), gate.clone()));
        let writing = {
            let (state, app) = (state.clone(), app.clone());
            tokio::spawn(async move {
                call(
                    &state,
                    app,
                    WRITER,
                    "PUT",
                    "/a",
                    "<urn:s> <urn:x> 1; <urn:y> 1 .",
                )
                .await
            })
        };
        wait_until(|| state.store.hold_next_write_of.lock().unwrap().is_none()).await;
        writing.abort();
        assert_eq!(
            query(&state, app.clone()).await.status(),
            StatusCode::GATEWAY_TIMEOUT
        );
        gate.add_permits(1);
        wait_until(|| state.locks.try_lock(&format!("{BASE}/a")).is_some()).await;
        assert_generation(query(&state, app).await).await;
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn query_timeout_releases_the_assembly_barrier() {
        let (state, app) = fixture(Duration::from_millis(250)).await;
        let entered = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let change = {
            let (state, entered, release) = (state.clone(), entered.clone(), release.clone());
            tokio::spawn(async move {
                state
                    .store
                    .change(async {
                        entered.add_permits(1);
                        release.acquire().await.unwrap().forget();
                    })
                    .await
                    .unwrap()
            })
        };
        entered.acquire().await.unwrap().forget();
        let body = Arc::new(Semaphore::new(0));
        *state.store.hold_next_read_reply_of.lock().unwrap() = Some((format!("{BASE}/b"), body));
        let reading = {
            let (state, app) = (state.clone(), app.clone());
            tokio::spawn(async move { query(&state, app).await })
        };
        wait_until(|| state.store.barrier_pending()).await;
        release.add_permits(1);
        change.await.unwrap();
        wait_until(|| {
            state
                .store
                .hold_next_read_reply_of
                .lock()
                .unwrap()
                .is_none()
        })
        .await;
        assert_eq!(reading.await.unwrap().status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(!state.store.barrier_pending());
        let written = call(
            &state,
            app.clone(),
            WRITER,
            "PUT",
            "/a",
            "<urn:s> <urn:x> 1; <urn:y> 1 .",
        )
        .await;
        assert!(written.status().is_success());
        assert_generation(query(&state, app).await).await;
    }
}

//! Public discovery over the real routers, without a remote JSON-LD loader.
#![cfg(not(target_arch = "wasm32"))]

use crate::common;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{Request, StatusCode};
use axum::Router;
use oxrdf::graph::CanonicalizationAlgorithm;
use oxrdf::{Graph, NamedNode, Triple};
use serde_json::{json, Value};
use solid_oidc_verifier::config::VerifierConfig;
use solid_oidc_verifier::replay::InMemoryReplayStore;
use solid_oidc_verifier::verifier::Verifier;
use sparq_lws_core::app::{build_router_with_catalog, AppState};
use sparq_lws_core::auth::AuthContext;
use sparq_lws_core::describe::{Capability, ServiceCatalog, ServiceEntry};
use sparq_lws_core::ldp::content::{parse_to_triples, serialize_triples, RdfFormat};
use sparq_lws_core::ldp::handler::LdpState;
use sparq_lws_core::lws::{self, LwsConfig};
use sparq_lws_core::store::{
    history::HistoryConfig, CompositeStore, InMemoryBlobStore, InMemorySparqClient, Store,
};
use tower::ServiceExt;

const ROOT: &str = "https://pod.example/";
const SSD: &str = "https://jeswr.org/ns/solid-sd#";
const LWS: &str = "https://www.w3.org/ns/lws#";
const DID: &str = "https://www.w3.org/ns/did#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const ACQ: &str = "http://www.w3.org/ns/solid/sparql#endpoint";
const NOTIFY: &str = "http://www.w3.org/ns/solid/notifications#";
const SUBSCRIPTION: &str = "https://pod.example/.notifications/WebSocketChannel2023/";
const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/storage-description/"
);
type Memory = CompositeStore<InMemorySparqClient, InMemoryBlobStore>;

fn store() -> Memory {
    Memory::new(InMemorySparqClient::new(), InMemoryBlobStore::new())
}

async fn solid(catalog: ServiceCatalog, public: bool) -> Router {
    solid_history(catalog, public, HistoryConfig::default()).await
}

async fn solid_history(catalog: ServiceCatalog, public: bool, history: HistoryConfig) -> Router {
    solid_store(store().with_history(history).unwrap(), catalog, public).await
}

async fn solid_store(store: Memory, catalog: ServiceCatalog, public: bool) -> Router {
    store
        .write(ROOT, Bytes::new(), "text/turtle")
        .await
        .unwrap();
    if public {
        store.write(&format!("{ROOT}.acl"), Bytes::from(format!(
            "@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#public> a acl:Authorization; acl:agentClass <http://xmlns.com/foaf/0.1/Agent>; acl:accessTo <{ROOT}>; acl:default <{ROOT}>; acl:mode acl:Read."
        )), "text/turtle").await.unwrap();
    }
    let issuer = common::KeyKit::generate();
    let cfg = VerifierConfig::new(vec![common::ISSUER.into()], common::BASE_URL);
    let replay = InMemoryReplayStore::with_window(cfg.replay_ttl());
    let verifier = Verifier::new(cfg, common::jwks_provider(&issuer), replay).unwrap();
    build_router_with_catalog(
        AppState::new(
            AuthContext::new(verifier, common::BASE_URL),
            LdpState::new(store, common::BASE_URL),
        ),
        catalog,
    )
}

async fn lws(catalog: ServiceCatalog, open: bool) -> Router {
    lws_history(catalog, open, HistoryConfig::default()).await
}

async fn lws_history(catalog: ServiceCatalog, open: bool, history: HistoryConfig) -> Router {
    let mut cfg = LwsConfig::new(common::BASE_URL);
    cfg.open = open;
    cfg.notify_key = lws::jose::EcKey::from_jwk(include_str!(
        "../fixtures/storage-description/test-key.json"
    ))
    .unwrap();
    lws::router_with_catalog(store().with_history(history).unwrap(), cfg, catalog)
        .await
        .unwrap()
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    (
        parts.status,
        parts.headers,
        to_bytes(body, 1024 * 1024).await.unwrap().to_vec(),
    )
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{FIXTURES}{name}")).unwrap()
}

// Explicit substitution rather than a network-capable context loader. An unknown URL fails.
fn offline(mut value: Value) -> Value {
    let contexts = value
        .get_mut("@context")
        .expect("context on compact fixture");
    let list = match contexts.take() {
        Value::Array(a) => a,
        other => vec![other],
    };
    *contexts = list
        .into_iter()
        .map(|c| {
            let Some(url) = c.as_str() else {
                return c;
            };
            let name = match url {
                "https://www.w3.org/ns/cid/v1" => "cid-context.jsonld",
                "https://www.w3.org/ns/lws/v1" => "lws-context.jsonld",
                "https://jeswr.org/ns/solid-sd/context/v1" => "solid-sd-context.jsonld",
                "https://www.w3.org/ns/solid/notifications-context/v1" => {
                    return json!({
                        "id": "@id", "type": "@type",
                        "channelType": {
                            "@id": "http://www.w3.org/ns/solid/notifications#channelType",
                            "@type": "@vocab"
                        },
                        "feature": {
                            "@id": "http://www.w3.org/ns/solid/notifications#feature",
                            "@type": "@vocab"
                        }
                    });
                }
                other => panic!("unvendored context: {other}"),
            };
            serde_json::from_slice::<Value>(&fixture(name)).unwrap()["@context"].clone()
        })
        .collect();
    value
}

fn expected_description(name: &str, solid: bool) -> Value {
    #[allow(unused_mut)]
    let mut doc: Value = serde_json::from_slice(&fixture(name)).unwrap();
    #[cfg(feature = "crdt-sync")]
    {
        let namespace = if solid { ".crdt" } else { ".lws/crdt" };
        doc["service"].as_array_mut().unwrap().push(json!({
            "id": format!("{ROOT}#crdt-sync"),
            "type": format!("{SSD}CrdtSyncService"),
            "serviceEndpoint": format!("{ROOT}{namespace}/tickets"),
            "conformsTo": [format!("{SSD}y-protocol-v1")],
            "roomTemplate": format!("wss://pod.example/{namespace}/socket?room={{room}}")
        }));
    }
    let _ = solid;
    doc
}

fn expected_solid_turtle(name: &str) -> Vec<Triple> {
    #[allow(unused_mut)]
    let mut graph = triples(RdfFormat::Turtle, &fixture(name));
    #[cfg(feature = "crdt-sync")]
    graph.extend(triples(
        RdfFormat::Turtle,
        format!(
            r#"
<{ROOT}> <{DID}service> <{ROOT}#crdt-sync>.
<{ROOT}#crdt-sync> a <{SSD}CrdtSyncService>;
 <{DID}serviceEndpoint> <https://pod.example/.crdt/tickets>;
 <http://purl.org/dc/terms/conformsTo> <{SSD}y-protocol-v1>;
 <{SSD}roomTemplate> "wss://pod.example/.crdt/socket?room={{room}}".
"#
        )
        .as_bytes(),
    ));
    graph
}

fn triples(format: RdfFormat, body: &[u8]) -> Vec<Triple> {
    parse_to_triples(format, body, ROOT).unwrap()
}

fn canonical(triples: &[Triple]) -> Graph {
    let mut graph = Graph::new();
    for triple in triples {
        graph.insert(triple);
    }
    graph.canonicalize(CanonicalizationAlgorithm::Unstable);
    graph
}

fn has(graph: &[Triple], subject: &str, predicate: &str, object: &str) -> bool {
    graph.contains(&Triple::new(
        NamedNode::new(subject).unwrap(),
        NamedNode::new(predicate).unwrap(),
        NamedNode::new(object).unwrap(),
    ))
}

fn assert_service(graph: &[Triple], fragment: &str, ty: &str, endpoint: &str) {
    let id = format!("{ROOT}#{fragment}");
    assert!(
        has(graph, ROOT, &format!("{DID}service"), &id),
        "unlinked {fragment}"
    );
    assert!(has(graph, &id, RDF_TYPE, ty), "missing type {ty}");
    assert!(
        has(graph, &id, &format!("{DID}serviceEndpoint"), endpoint),
        "wrong endpoint {fragment}"
    );
}

fn shacl(graph: &[Triple], shapes: &str) -> Result<(), String> {
    let shapes = sparq_core::Graph::load_str(shapes, "turtle").unwrap();
    let data = serialize_triples(RdfFormat::Turtle, graph).unwrap();
    let data = sparq_core::Graph::load_str(std::str::from_utf8(&data).unwrap(), "turtle").unwrap();
    let report = sparq_shacl::validate(&data, &shapes);
    if report.conforms {
        Ok(())
    } else {
        Err(report.to_text())
    }
}

// The draft service-description shapes, applied to every rendering in both modes.
fn solid_sd_shapes(graph: &[Triple]) -> Result<(), String> {
    shacl(
        graph,
        include_str!("../fixtures/storage-description/solid-sd-shapes.ttl"),
    )
}

// The upstream JLWS shape's identifiers differ from the pinned W3C profile. Retain every
// constraint except JLWS's StorageDescription entry, which W3C LWS does not define.
fn jlws_shape() -> String {
    let required = r#"    sh:property [
        sh:path did:service ;
        sh:qualifiedValueShape [
            sh:class jlws:StorageDescription ;"#;
    let shape = include_str!("../fixtures/jlws-storage-description.ttl");
    let start = shape
        .find(required)
        .expect("JLWS StorageDescription constraint");
    let close = "\n    ] ;\n";
    let end = start + shape[start..].find(close).expect("end of the constraint") + close.len();
    format!("{}{}", &shape[..start], &shape[end..])
        .replace("https://w3id.org/jeswr/lws#", LWS)
        .replace(
            "https://w3id.org/jeswr/lws/access-profile/odrl-1",
            &format!("{LWS}AccessProfile"),
        )
}

fn patch_supports(graph: &[Triple]) -> Vec<(String, Vec<String>)> {
    let literals = |subject: &oxrdf::NamedOrBlankNode, property: &str| {
        let mut values = graph
            .iter()
            .filter(|t| &t.subject == subject && t.predicate.as_str() == property)
            .map(|t| match &t.object {
                oxrdf::Term::Literal(l) => l.value().to_owned(),
                other => panic!("non-literal {property}: {other}"),
            })
            .collect::<Vec<_>>();
        values.sort();
        values
    };
    let mut supports = graph
        .iter()
        .filter(|t| {
            t.predicate.as_str() == RDF_TYPE
                && t.object == NamedNode::new(format!("{SSD}PatchSupport")).unwrap().into()
        })
        .map(|t| {
            let source = literals(&t.subject, &format!("{SSD}source"));
            assert_eq!(source.len(), 1, "one source per PatchSupport");
            (
                source[0].clone(),
                literals(&t.subject, &format!("{SSD}patchType")),
            )
        })
        .collect::<Vec<_>>();
    supports.sort();
    supports
}

#[test]
fn a_catalog_returns_what_was_registered() {
    let entry = |fragment: &str| ServiceEntry {
        fragment: fragment.into(),
        type_term: "https://example.org/Service".into(),
        endpoint: "https://pod.example/x".into(),
        extras: Default::default(),
    };
    let ability = |term: &str| Capability {
        type_term: term.into(),
        extras: Default::default(),
    };
    let mut more = ServiceCatalog::default();
    more.service(entry("b"))
        .capability(ability("https://example.org/B"));
    let mut catalog = ServiceCatalog::default();
    catalog
        .service(entry("a"))
        .capability(ability("https://example.org/A"))
        .extend(more);
    let fragments: Vec<_> = catalog.services().iter().map(|s| &*s.fragment).collect();
    assert_eq!(fragments, ["a", "b"]);
    let terms: Vec<_> = catalog
        .capabilities()
        .iter()
        .map(|c| &*c.type_term)
        .collect();
    assert_eq!(terms, ["https://example.org/A", "https://example.org/B"]);
}

#[tokio::test]
async fn lws_public_catalog_and_shape() {
    let app = lws(ServiceCatalog::default(), false).await;
    let (status, headers, body) =
        call(&app, "GET", "/", &[("accept", "application/lws+cid")], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/lws+cid");
    let doc: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(doc["@context"][0], "https://www.w3.org/ns/cid/v1");
    assert_eq!(doc["@context"][1], "https://www.w3.org/ns/lws/v1");
    assert_eq!(
        doc["conformsTo"],
        json!(["https://www.w3.org/TR/lws10-core/"])
    );
    for (ty, endpoint) in [
        ("StorageRoot", ROOT),
        ("AuthorizationServer", "https://pod.example"),
        ("AccessGrantService", "https://pod.example/.lws/grants/"),
        ("AccessRequestService", "https://pod.example/.lws/requests/"),
        (
            "NotificationService",
            "https://pod.example/.lws/subscriptions/",
        ),
        ("TypeIndexService", "https://pod.example/.lws/types/index"),
        ("TypeSearchService", "https://pod.example/.lws/types/search"),
    ] {
        let service = doc["service"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["type"] == ty)
            .unwrap_or_else(|| panic!("missing {ty}"));
        assert_eq!(service["serviceEndpoint"], endpoint, "{ty}");
    }
    assert_eq!(
        doc["@context"][2],
        "https://jeswr.org/ns/solid-sd/context/v1"
    );
    assert!(!String::from_utf8_lossy(&body).contains("StorageDescription"));
    let caps = doc["capability"].as_array().unwrap();
    assert!(caps
        .iter()
        .any(|c| c["type"] == format!("{SSD}RecursiveDelete")));
    assert!(!String::from_utf8_lossy(&body).contains("MoveResource"));
    assert_eq!(
        doc,
        expected_description(
            if cfg!(feature = "sparql-endpoint") {
                "lws.jsonld"
            } else {
                "lws-no-sparql.jsonld"
            },
            false,
        )
    );
    let open = lws(ServiceCatalog::default(), true).await;
    assert_eq!(
        call(&open, "GET", "/", &[("accept", "application/lws+cid")], "")
            .await
            .2,
        body
    );
    let notification = doc["service"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["type"] == "NotificationService")
        .unwrap();
    assert_eq!(
        notification["subscriptionType"],
        json!([
            "WebhookSubscription",
            "SseSubscription",
            "WebSocketSubscription"
        ])
    );
    assert_eq!(
        doc["service"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["type"] == format!("{SSD}CrdtSyncService")),
        cfg!(feature = "crdt-sync")
    );
    assert_eq!(
        doc["service"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["type"] == format!("{SSD}SparqlQueryService")
                && s["serviceEndpoint"] == "https://pod.example/.lws/sparql"),
        cfg!(feature = "sparql-endpoint")
    );
    let expanded = triples(
        RdfFormat::JsonLd,
        &serde_json::to_vec(&offline(doc)).unwrap(),
    );
    // Each source media type keeps its patch types once read as RDF.
    let json_patch = vec!["application/json-patch+json".to_owned()];
    assert_eq!(
        patch_supports(&expanded),
        [
            "application/json",
            "application/ld+json",
            "application/linkset+json"
        ]
        .map(|source| (source.to_owned(), json_patch.clone()))
    );
    shacl(&expanded, &jlws_shape()).unwrap();
    solid_sd_shapes(&expanded).unwrap();
    // Negative controls prove these are targeted validations, rather than empty reports.
    // Each relies on entries present in every feature build.
    let invalid = expanded
        .iter()
        .filter(|t| t.predicate.as_str() != "http://purl.org/dc/terms/conformsTo")
        .cloned()
        .collect::<Vec<_>>();
    assert!(shacl(&invalid, &jlws_shape()).is_err());
    let without_source = expanded
        .iter()
        .filter(|t| t.predicate.as_str() != format!("{SSD}source"))
        .cloned()
        .collect::<Vec<_>>();
    assert!(solid_sd_shapes(&without_source).is_err());
    let (status, _, body) = call(
        &app,
        "GET",
        "/",
        &[
            ("accept", "application/lws+cid"),
            ("if-none-match", headers["etag"].to_str().unwrap()),
        ],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
}

#[tokio::test]
async fn solid_cached_descriptions_are_stable_per_format() {
    let app = solid(ServiceCatalog::default(), false).await;
    let mut previous: Option<String> = None;
    for media in ["application/ld+json", "text/turtle", "application/ld+json"] {
        let (status, headers, body) =
            call(&app, "GET", "/.well-known/solid", &[("accept", media)], "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], media);
        assert!(!body.is_empty());
        // A cache entry must contain the bytes of its negotiated format.
        if media == "application/ld+json" {
            serde_json::from_slice::<Value>(&body).unwrap();
        } else {
            assert!(!triples(RdfFormat::Turtle, &body).is_empty());
        }
        let (status, again_headers, again_body) =
            call(&app, "GET", "/.well-known/solid", &[("accept", media)], "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again_body, body);
        assert_eq!(again_headers["etag"], headers["etag"]);
        let tag = headers["etag"].to_str().unwrap();
        let (status, cached_headers, cached_body) = call(
            &app,
            "GET",
            "/.well-known/solid",
            &[("accept", media), ("if-none-match", tag)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert_eq!(cached_headers["etag"], headers["etag"]);
        assert!(cached_body.is_empty());
        if let Some(other_tag) = previous {
            assert_ne!(tag, other_tag);
            let (status, _, other_body) = call(
                &app,
                "GET",
                "/.well-known/solid",
                &[("accept", media), ("if-none-match", &other_tag)],
                "",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(other_body, body);
        }
        previous = Some(tag.to_owned());
    }
}

#[tokio::test]
#[should_panic(expected = "render static JSON-LD storage description before boot")]
async fn solid_rejects_an_unrenderable_catalog_at_boot() {
    let mut catalog = extra();
    catalog.service(ServiceEntry {
        fragment: "invalid-service".into(),
        type_term: "urn:test:Service".into(),
        endpoint: "https://pod.example/invalid".into(),
        extras: serde_json::from_value(json!({"@value": "invalid node object"})).unwrap(),
    });
    let _ = solid(catalog, false).await;
}

#[tokio::test]
async fn solid_negotiation_graph_and_goldens() {
    let app = solid(ServiceCatalog::default(), false).await;
    let (status, json_headers, json_body) = call(&app, "GET", "/.well-known/solid", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_headers["content-type"], "application/ld+json");
    assert_eq!(json_headers["vary"], "Accept");
    let (status, ttl_headers, ttl_body) = call(
        &app,
        "GET",
        "/.well-known/solid",
        &[("accept", "text/turtle")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ttl_headers["content-type"], "text/turtle");
    assert_eq!(ttl_headers["vary"], "Accept");
    let document: Value = serde_json::from_slice(&json_body).unwrap();
    assert_eq!(
        document["@context"][0],
        "https://www.w3.org/ns/solid/notifications-context/v1"
    );
    // The legacy compact keys remain on the node that is also the notification service entry.
    let channels = document["notificationChannel"].as_array().unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0]["id"], SUBSCRIPTION);
    assert_eq!(
        channels[0]["channelType"],
        "http://www.w3.org/ns/solid/notifications#WebSocketChannel2023"
    );
    assert_eq!(channels[0]["subscriptionService"], SUBSCRIPTION);
    let graph = triples(
        RdfFormat::JsonLd,
        &serde_json::to_vec(&offline(document)).unwrap(),
    );
    assert_eq!(
        canonical(&graph),
        canonical(&triples(RdfFormat::Turtle, &ttl_body))
    );
    let suffix = if cfg!(feature = "sparql-endpoint") {
        ""
    } else {
        "-no-sparql"
    };
    assert_eq!(
        canonical(&graph),
        canonical(&triples(
            RdfFormat::JsonLd,
            &serde_json::to_vec(&offline(expected_description(
                &format!("solid{suffix}.jsonld"),
                true
            )))
            .unwrap()
        ))
    );
    assert_eq!(
        canonical(&graph),
        canonical(&expected_solid_turtle(&format!("solid{suffix}.ttl")))
    );
    assert_service(&graph, "storage-root", &format!("{LWS}StorageRoot"), ROOT);
    assert!(!graph.iter().any(|t| t.object
        == NamedNode::new(format!("{LWS}StorageDescription"))
            .unwrap()
            .into()));
    // Patch types are a subset of what Accept-Patch announces for a Turtle resource.
    let turtle = store();
    turtle
        .write(&format!("{ROOT}doc.ttl"), Bytes::new(), "text/turtle")
        .await
        .unwrap();
    let (status, headers, _) = call(
        &solid_store(turtle, ServiceCatalog::default(), true).await,
        "HEAD",
        "/doc.ttl",
        &[],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/turtle");
    let accepted = headers["accept-patch"]
        .to_str()
        .unwrap()
        .split(',')
        .map(|t| t.trim().to_owned())
        .collect::<Vec<_>>();
    let supports = patch_supports(&graph);
    assert_eq!(supports.len(), 1);
    assert_eq!(supports[0].0, "text/turtle");
    assert!(!supports[0].1.is_empty());
    assert!(supports[0].1.iter().all(|t| accepted.contains(t)));
    assert!(!graph
        .iter()
        .any(|t| t.predicate.as_str() == format!("{SSD}format")));
    solid_sd_shapes(&graph).unwrap();
    // Negative controls: the shapes reject the retired channel type and nested patch formats.
    let retired = graph
        .iter()
        .map(|t| {
            let mut t = t.clone();
            if t.predicate.as_str() == format!("{NOTIFY}channelType") {
                t.predicate = NamedNode::new(format!("{SSD}channelType")).unwrap();
            }
            t
        })
        .collect::<Vec<_>>();
    assert!(solid_sd_shapes(&retired).is_err());
    let nested = graph
        .iter()
        .map(|t| {
            let mut t = t.clone();
            if t.predicate.as_str() == format!("{SSD}source") {
                t.predicate = NamedNode::new(format!("{SSD}format")).unwrap();
            }
            t
        })
        .collect::<Vec<_>>();
    assert!(solid_sd_shapes(&nested).is_err());
    for capability in ["PatchSupport", "AccessControl"] {
        assert!(graph.iter().any(|t| t.predicate.as_str() == RDF_TYPE
            && t.object
                == oxrdf::Term::NamedNode(NamedNode::new(format!("{SSD}{capability}")).unwrap())));
    }
    for absent in [
        format!("{LWS}MoveResource"),
        format!("{SSD}RecursiveDelete"),
    ] {
        assert!(!graph.iter().any(|t| t.predicate.as_str() == RDF_TYPE
            && t.object == oxrdf::Term::NamedNode(NamedNode::new(&absent).unwrap())));
    }
    assert_eq!(
        has(&graph, ROOT, ACQ, "https://pod.example/sparql"),
        cfg!(feature = "sparql-endpoint")
    );
    if cfg!(feature = "sparql-endpoint") {
        assert_service(
            &graph,
            "sparql",
            &format!("{SSD}SparqlQueryService"),
            "https://pod.example/sparql",
        );
    } else {
        assert!(!graph.iter().any(|t| t.predicate.as_str() == RDF_TYPE
            && t.object
                == oxrdf::Term::NamedNode(
                    NamedNode::new(format!("{SSD}SparqlQueryService")).unwrap()
                )));
    }
    for accept in ["*/*", "text/turtle;q=0.3, application/ld+json;q=0.8"] {
        assert_eq!(
            call(&app, "GET", "/.well-known/solid", &[("accept", accept)], "")
                .await
                .2,
            json_body
        );
    }
    for accept in [
        "image/png",
        "application/lws+cid",
        "application/ld+json;q=0, text/turtle;q=0",
    ] {
        let (status, headers, _) =
            call(&app, "GET", "/.well-known/solid", &[("accept", accept)], "").await;
        assert_eq!(status, StatusCode::NOT_ACCEPTABLE, "{accept}");
        assert_eq!(headers["vary"], "Accept");
    }
    let (status, headers, body) = call(&app, "HEAD", "/.well-known/solid", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["etag"], json_headers["etag"]);
    assert!(body.is_empty());
    let (status, _, body) = call(
        &app,
        "GET",
        "/.well-known/solid",
        &[("if-none-match", json_headers["etag"].to_str().unwrap())],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    let (status, _, body) = call(
        &app,
        "GET",
        "/.well-known/solid",
        &[
            ("if-match", "\"different-catalog\""),
            ("if-none-match", json_headers["etag"].to_str().unwrap()),
        ],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert!(body.is_empty());
    assert_ne!(ttl_headers["etag"], json_headers["etag"]);
    // Public discovery ignores credentials and resource visibility.
    assert_eq!(
        call(
            &app,
            "GET",
            "/.well-known/solid",
            &[("authorization", "DPoP invalid")],
            ""
        )
        .await
        .2,
        json_body
    );
    let public = solid(ServiceCatalog::default(), true).await;
    let (query_status, _, _) = call(
        &public,
        "GET",
        "/sparql?query=ASK%7B%7D",
        &[("accept", "application/sparql-results+json")],
        "",
    )
    .await;
    assert_eq!(
        query_status,
        if cfg!(feature = "sparql-endpoint") {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        }
    );
    assert_eq!(
        call(&public, "GET", "/.well-known/solid", &[], "").await.2,
        json_body
    );
}

#[tokio::test]
async fn root_query_link_tracks_mounted_feature_for_get_and_head() {
    for public in [false, true] {
        let app = solid(ServiceCatalog::default(), public).await;
        for method in ["GET", "HEAD"] {
            let (status, headers, _) = call(&app, method, "/", &[], "").await;
            assert_eq!(
                status,
                if public {
                    StatusCode::OK
                } else {
                    StatusCode::UNAUTHORIZED
                }
            );
            let links = headers
                .get_all("link")
                .iter()
                .map(|h| h.to_str().unwrap())
                .collect::<Vec<_>>()
                .join(",");
            assert_eq!(links.contains("<https://pod.example/sparql>; rel=\"http://www.w3.org/ns/solid/sparql#endpoint\""), cfg!(feature = "sparql-endpoint"));
        }
        for (method, path) in [("GET", "/other"), ("HEAD", "/other/"), ("POST", "/")] {
            let (_, headers, _) = call(&app, method, path, &[], "").await;
            for link in headers.get_all("link") {
                let link = link.to_str().unwrap();
                assert!(!link.contains("sparql#endpoint"), "{method} {path}: {link}");
            }
        }
    }
}

#[tokio::test]
async fn notification_discovery_triples_are_preserved() {
    let app = solid(ServiceCatalog::default(), false).await;
    for (accept, format) in [
        ("text/turtle", RdfFormat::Turtle),
        ("application/ld+json", RdfFormat::JsonLd),
    ] {
        let (_, _, body) = call(&app, "GET", "/.well-known/solid", &[("accept", accept)], "").await;
        let body = if format == RdfFormat::JsonLd {
            serde_json::to_vec(&offline(serde_json::from_slice(&body).unwrap())).unwrap()
        } else {
            body
        };
        let graph = triples(format, &body);
        assert!(!graph.is_empty(), "discovery graph must not be empty");
        let notify = NOTIFY;
        let endpoint = SUBSCRIPTION;
        assert!(has(
            &graph,
            ROOT,
            &format!("{notify}subscription"),
            endpoint
        ));
        assert!(has(
            &graph,
            endpoint,
            &format!("{notify}channelType"),
            &format!("{notify}WebSocketChannel2023")
        ));
        assert!(has(
            &graph,
            endpoint,
            &format!("{notify}subscriptionService"),
            endpoint
        ));
        // One node is both the subscription object and the service entry.
        assert!(has(&graph, ROOT, &format!("{DID}service"), endpoint));
        assert!(has(
            &graph,
            endpoint,
            RDF_TYPE,
            &format!("{SSD}SolidNotificationService")
        ));
        assert!(has(
            &graph,
            endpoint,
            &format!("{DID}serviceEndpoint"),
            endpoint
        ));
        assert!(!graph
            .iter()
            .any(|t| t.predicate.as_str() == format!("{SSD}channelType")));
    }
}

fn extra() -> ServiceCatalog {
    let mut catalog = ServiceCatalog::default();
    catalog.service(ServiceEntry {
        fragment: "test-service".into(),
        type_term: "urn:test:Service".into(),
        endpoint: "https://pod.example/test-service".into(),
        extras: serde_json::from_value(json!({"urn:test:property": "custom"})).unwrap(),
    });
    catalog
}

#[tokio::test]
async fn extra_registration_reaches_both_descriptions_and_changes_etags() {
    for is_lws in [false, true] {
        let original = if is_lws {
            lws(ServiceCatalog::default(), false).await
        } else {
            solid(ServiceCatalog::default(), false).await
        };
        let app = if is_lws {
            lws(extra(), false).await
        } else {
            solid(extra(), false).await
        };
        // Match registration with an actual mounted test endpoint.
        let app = app.route("/test-service", axum::routing::get(|| async { "test" }));
        assert_eq!(
            call(&app, "GET", "/test-service", &[], "").await.0,
            StatusCode::OK
        );
        let (path, accept) = if is_lws {
            ("/", "application/lws+cid")
        } else {
            ("/.well-known/solid", "application/ld+json")
        };
        let (_, old_headers, _) = call(&original, "GET", path, &[("accept", accept)], "").await;
        let (status, headers, body) = call(&app, "GET", path, &[("accept", accept)], "").await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(old_headers["etag"], headers["etag"]);
        let mut doc: Value = serde_json::from_slice(&body).unwrap();
        doc = offline(doc);
        let graph = triples(RdfFormat::JsonLd, &serde_json::to_vec(&doc).unwrap());
        assert_service(
            &graph,
            "test-service",
            "urn:test:Service",
            "https://pod.example/test-service",
        );
        assert!(graph
            .iter()
            .any(|t| t.predicate.as_str() == "urn:test:property"
                && t.object == oxrdf::Term::Literal(oxrdf::Literal::new_simple_literal("custom"))));
    }
}

#[tokio::test]
async fn advertised_patch_and_recursive_delete_operations_are_served() {
    let app = lws(ServiceCatalog::default(), true).await;
    // Accept-Patch announced per source media type, checked against the advertised capabilities.
    let mut announced = std::collections::BTreeMap::<String, String>::new();
    for media in [
        "application/json",
        "application/ld+json",
        "application/vnd.test+json",
        "text/vnd.test+json",
    ] {
        let (status, headers, _) = call(
            &app,
            "POST",
            "/",
            &[("content-type", media)],
            "{\"value\":1}",
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{media}");
        let path = headers["location"]
            .to_str()
            .unwrap()
            .strip_prefix(common::BASE_URL)
            .unwrap();
        let (status, _, _) = call(
            &app,
            "PATCH",
            path,
            &[("content-type", "application/json-patch+json")],
            "[{\"op\":\"replace\",\"path\":\"/value\",\"value\":2}]",
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{media}");
        let (status, headers, _) = call(&app, "OPTIONS", path, &[], "").await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(headers["accept-patch"], "application/json-patch+json");
        announced.insert(
            media.into(),
            headers["accept-patch"].to_str().unwrap().into(),
        );
        let (_, _, body) = call(&app, "GET", path, &[], "").await;
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["value"], 2);
        let (status, _, _) = call(
            &app,
            "PATCH",
            &format!("{path}.meta"),
            &[("content-type", "application/json-patch+json")],
            "[]",
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, headers, _) = call(&app, "OPTIONS", &format!("{path}.meta"), &[], "").await;
        announced.insert(
            "application/linkset+json".into(),
            headers["accept-patch"].to_str().unwrap().into(),
        );
    }
    let (_, _, body) = call(&app, "GET", "/", &[("accept", "application/lws+cid")], "").await;
    let description = triples(
        RdfFormat::JsonLd,
        &serde_json::to_vec(&offline(serde_json::from_slice(&body).unwrap())).unwrap(),
    );
    let supports = patch_supports(&description);
    assert_eq!(supports.len(), 3);
    for (source, patch_types) in supports {
        let header = &announced[&source];
        assert!(
            patch_types
                .iter()
                .all(|t| header.split(',').any(|a| a.trim() == t)),
            "{source}: {patch_types:?} not within {header}"
        );
    }
    let (status, headers, _) = call(
        &app,
        "POST",
        "/",
        &[(
            "link",
            "<https://www.w3.org/ns/lws#Container>; rel=\"type\"",
        )],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let container = headers["location"]
        .to_str()
        .unwrap()
        .strip_prefix(common::BASE_URL)
        .unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            container,
            &[("content-type", "text/plain")],
            "child"
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        call(&app, "DELETE", container, &[("depth", "infinity")], "")
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&app, "GET", container, &[], "").await.0,
        StatusCode::NOT_FOUND
    );

    let app = solid(ServiceCatalog::default(), true).await;
    let (status, headers, _) = call(&app, "HEAD", "/", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers["accept-patch"],
        "text/n3, application/sparql-update"
    );
}

fn history_shapes(graph: &[Triple], lws_mode: bool) -> Result<(), String> {
    let shape = format!(
        "{}\n{}",
        if lws_mode {
            jlws_shape()
        } else {
            String::new()
        },
        include_str!("../fixtures/history-shapes.ttl")
    );
    shacl(graph, &shape)
}

#[tokio::test]
async fn history_catalog_endpoints_templates_capabilities_and_shapes() {
    for lws_mode in [false, true] {
        for (versions, trash) in [(false, false), (true, false), (false, true), (true, true)] {
            let history = HistoryConfig {
                versions,
                trash,
                ..Default::default()
            };
            let app = if lws_mode {
                lws_history(ServiceCatalog::default(), false, history).await
            } else {
                solid_history(ServiceCatalog::default(), false, history).await
            };
            let path = if lws_mode { "/" } else { "/.well-known/solid" };
            let accept = if lws_mode {
                "application/lws+cid"
            } else {
                "application/ld+json"
            };
            let (status, _, body) = call(&app, "GET", path, &[("accept", accept)], "").await;
            assert_eq!(status, StatusCode::OK);
            let doc: Value = serde_json::from_slice(&body).unwrap();
            let graph = triples(
                RdfFormat::JsonLd,
                &serde_json::to_vec(&offline(doc)).unwrap(),
            );
            history_shapes(&graph, lws_mode).unwrap();
            solid_sd_shapes(&graph).unwrap();
            let prefix = if lws_mode { ".lws/" } else { "." };
            for (enabled, fragment, service_type, capability) in [
                (versions, "versions", "VersioningService", "Versioning"),
                (trash, "trash", "TrashService", "Trash"),
            ] {
                let id = format!("{ROOT}#{fragment}");
                let endpoint = format!("{ROOT}{prefix}{fragment}/");
                assert_eq!(
                    has(&graph, &id, RDF_TYPE, &format!("{SSD}{service_type}")),
                    enabled
                );
                let caps = graph
                    .iter()
                    .filter(|t| {
                        t.predicate.as_str() == RDF_TYPE
                            && t.object
                                == oxrdf::Term::NamedNode(
                                    NamedNode::new(format!("{SSD}{capability}")).unwrap(),
                                )
                    })
                    .map(|t| t.subject.clone())
                    .collect::<Vec<_>>();
                assert_eq!(caps.len(), usize::from(enabled));
                for cap in caps {
                    assert!(graph.iter().any(|t| t.subject
                        == oxrdf::NamedOrBlankNode::NamedNode(NamedNode::new(ROOT).unwrap())
                        && t.predicate.as_str() == format!("{LWS}capability")
                        && t.object == cap.clone().into()));
                }
                if enabled {
                    assert_service(&graph, fragment, &format!("{SSD}{service_type}"), &endpoint);
                    if fragment == "versions" {
                        assert!(graph.iter().any(|t| t.subject
                            == NamedNode::new(&id).unwrap().into()
                            && t.predicate.as_str() == format!("{SSD}listingTemplate")
                            && t.object
                                == oxrdf::Literal::new_simple_literal(format!(
                                    "{endpoint}?resource={{resource}}"
                                ))
                                .into()));
                    }
                }
            }
            assert!(!graph
                .iter()
                .any(|t| t.predicate.as_str() == format!("{SSD}recursiveDelete")));
            if lws_mode {
                assert!(graph.iter().any(|t| t.predicate.as_str() == RDF_TYPE
                    && t.object
                        == NamedNode::new(format!("{SSD}RecursiveDelete"))
                            .unwrap()
                            .into()));
            } else {
                let (_, _, turtle) =
                    call(&app, "GET", path, &[("accept", "text/turtle")], "").await;
                assert_eq!(
                    canonical(&graph),
                    canonical(&triples(RdfFormat::Turtle, &turtle))
                );
            }
            if versions && trash {
                let cap_subjects = graph
                    .iter()
                    .filter(|t| {
                        t.predicate.as_str() == RDF_TYPE
                            && ["Versioning", "Trash"].iter().any(|ty| {
                                t.object == NamedNode::new(format!("{SSD}{ty}")).unwrap().into()
                            })
                    })
                    .map(|t| t.subject.clone())
                    .collect::<Vec<_>>();
                let services = [format!("{ROOT}#versions"), format!("{ROOT}#trash")];
                let projected = graph
                    .iter()
                    .filter(|t| {
                        services.iter().any(|id| {
                            t.subject == NamedNode::new(id).unwrap().into()
                                || t.object == NamedNode::new(id).unwrap().into()
                        }) || cap_subjects
                            .iter()
                            .any(|id| &t.subject == id || t.object == id.clone().into())
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                assert_eq!(
                    canonical(&projected),
                    canonical(&triples(
                        RdfFormat::Turtle,
                        &fixture(if lws_mode {
                            "lws-history.ttl"
                        } else {
                            "solid-history.ttl"
                        })
                    ))
                );
                // Each negative control changes a wire shape, leaving service targeting intact.
                let mut invalid = graph.clone();
                let endpoint = invalid
                    .iter_mut()
                    .find(|t| {
                        t.subject == NamedNode::new(format!("{ROOT}#versions")).unwrap().into()
                            && t.predicate.as_str() == format!("{DID}serviceEndpoint")
                    })
                    .unwrap();
                endpoint.object = oxrdf::Literal::new_simple_literal(
                    "https://pod.example/.versions/?resource={resource}",
                )
                .into();
                assert!(history_shapes(&invalid, lws_mode).is_err());
                let invalid = graph
                    .iter()
                    .filter(|t| t.predicate.as_str() != format!("{SSD}listingTemplate"))
                    .cloned()
                    .collect::<Vec<_>>();
                assert!(history_shapes(&invalid, lws_mode).is_err());
            }
        }
    }
}

#[tokio::test]
async fn lws_query_route_is_mounted_with_its_catalog_entry() {
    let app = lws(ServiceCatalog::default(), true).await;
    let (status, _, _) = call(&app, "GET", "/.lws/sparql?query=ASK%7B%7D", &[], "").await;
    assert_eq!(
        status,
        if cfg!(feature = "sparql-endpoint") {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        }
    );
}

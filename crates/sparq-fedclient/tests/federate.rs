//! `Select::stream` and the `federate` example against the merged data: whatever way the
//! triples are divided over the endpoints, the answer must be the one that `sparq-engine`
//! gives over all of them.
#![cfg(feature = "pattern_probe")]

#[path = "../examples/federate/answer.rs"]
mod answer;

use answer::{answer, Member};
use sparq_core::Graph;
use sparq_fedclient::discovery::{Fetcher, HttpFetcher};
use sparq_fedclient::{
    parse_srj, solutions_equal, Capability, EgressGuard, Endpoint, Transport, DEFAULT_BIND_BLOCK,
};
use sparq_fedplan::{PredPartition, SourceDescriptor, SourceId};
use sparq_server::{router, serve, AppState, ServerConfig};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// Endpoints in this process, by host name. Each answers from its own graph.
#[derive(Clone)]
struct Endpoints {
    graphs: Arc<BTreeMap<String, Graph>>,
    sent: Arc<Mutex<Vec<String>>>,
}

impl Endpoints {
    fn ask(&self, url: &str, query: &str) -> Result<String, String> {
        let graph = self.graphs.get(url).ok_or("no such endpoint")?;
        sparq_engine::query_json(graph, query)
    }
}

impl Transport for Endpoints {
    fn fetch(&self, endpoint: &str, query: &str) -> Result<String, String> {
        self.sent.lock().unwrap().push(query.to_owned());
        self.ask(endpoint, query)
    }
}

impl Fetcher for Endpoints {
    fn get(&self, url: &str, _accept: &str) -> Result<String, String> {
        let (endpoint, query) = url.split_once("?query=").ok_or("404")?;
        self.ask(endpoint, &sparq_core::percent::decode(query, false))
    }
}

/// One endpoint for each part of the data, with or without statistics.
fn federation(parts: &[BTreeSet<String>], described: bool) -> (Endpoints, Vec<Member>) {
    let url = |i: usize| format!("http://m{i}.example/sparql");
    let graphs = parts
        .iter()
        .enumerate()
        .map(|(i, triples)| (url(i), graph(triples)))
        .collect();
    let endpoints = Endpoints {
        graphs: Arc::new(graphs),
        sent: Arc::default(),
    };
    let guard = (0..parts.len()).fold(EgressGuard::deny_private(), |guard, i| {
        guard.allow_host(format!("m{i}.example"))
    });
    let members = parts
        .iter()
        .enumerate()
        .map(|(i, triples)| Member {
            url: url(i),
            source: Arc::new(Endpoint::with_guard(
                url(i),
                Box::new(endpoints.clone()),
                guard.clone(),
            )),
            capability: Capability::endpoint(),
            descriptor: described.then(|| describe(&url(i), triples)),
        })
        .collect();
    (endpoints, members)
}

fn graph(triples: &BTreeSet<String>) -> Graph {
    let text: String = triples.iter().map(|t| format!("{t} .\n")).collect();
    Graph::load_str(&text, "ntriples").unwrap()
}

fn describe(url: &str, triples: &BTreeSet<String>) -> SourceDescriptor {
    let mut predicates: BTreeMap<&str, [BTreeSet<&str>; 2]> = BTreeMap::new();
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    for t in triples {
        let mut parts = t.splitn(3, ' ');
        let (s, p, o) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let distinct = predicates.entry(p).or_default();
        distinct[0].insert(s);
        distinct[1].insert(o);
        *counts.entry(p).or_default() += 1;
    }
    predicates
        .iter()
        .fold(
            SourceDescriptor::builder(SourceId::new(url)).total_triples(triples.len() as u64),
            |builder, (p, [subjects, objects])| {
                builder.predicate(PredPartition {
                    predicate: p.trim_matches(['<', '>']).to_owned(),
                    triples: counts[p],
                    distinct_subjects: subjects.len() as u64,
                    distinct_objects: objects.len() as u64,
                })
            },
        )
        .build()
}

fn assert_same(query: &str, merged: &Graph, got: &str) {
    let got = parse_srj(got).unwrap();
    let want = parse_srj(&sparq_engine::query_json(merged, query).unwrap()).unwrap();
    assert!(
        solutions_equal(&got.vars, &got.rows, &want.vars, &want.rows),
        "{query}\n{} solutions instead of {}",
        got.rows.len(),
        want.rows.len()
    );
}

/// xorshift64*
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const VARS: [&str; 4] = ["?a", "?b", "?c", "?d"];

fn subject(rng: &mut Rng) -> String {
    format!("<urn:s{}>", rng.below(8))
}

fn object(rng: &mut Rng) -> String {
    if rng.below(2) == 0 {
        subject(rng)
    } else {
        let n = rng.below(5);
        format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>")
    }
}

fn group(rng: &mut Rng) -> String {
    let mut out = String::new();
    for _ in 0..1 + rng.below(3) {
        let s = match rng.below(8) {
            0 => subject(rng),
            1 => "_:x".to_owned(),
            _ => rng.pick(&VARS).to_owned(),
        };
        let p = match rng.below(12) {
            0 => rng.pick(&VARS).to_owned(),
            _ => format!("<urn:p{}>", rng.below(4)),
        };
        let o = match rng.below(5) {
            0 => object(rng),
            _ => rng.pick(&VARS).to_owned(),
        };
        out += &format!("{s} {p} {o} . ");
    }
    if rng.below(2) == 0 {
        let v = rng.pick(&VARS);
        let n = rng.below(5);
        out += &match rng.below(5) {
            0 => format!("FILTER({v} != {}) ", rng.pick(&VARS)),
            1 => format!("FILTER({v} = {}) ", subject(rng)),
            2 => format!("FILTER(BOUND({v}) || {} > {n}) ", rng.pick(&VARS)),
            // RAND never leaves the client, so this filter is applied there.
            3 => format!("FILTER(RAND() < 2 && {v} < {n}) "),
            _ => format!("FILTER({v} <= {n}) "),
        };
    }
    out
}

fn query(rng: &mut Rng) -> String {
    let (a, b) = (group(rng), group(rng));
    let b = b.replace("_:x", "_:y");
    let body = match rng.below(7) {
        0 | 1 => a,
        2 => format!("{{ {a} }} {{ {b} }}"),
        3 => format!("{a} OPTIONAL {{ {b} }}"),
        4 => format!("{{ {a} }} UNION {{ {b} }}"),
        5 => format!("{a} MINUS {{ {b} }}"),
        _ => format!("{a} VALUES ?b {{ <urn:s1> <urn:s2> 1 }}"),
    };
    match rng.below(5) {
        // All variables are sort keys, so the kept solutions don't depend on their order.
        0 => format!(
            "SELECT * {{ {body} }} ORDER BY ?a DESC(?b) ?c ?d LIMIT {}",
            rng.below(9)
        ),
        1 => format!("SELECT DISTINCT ?a ?c {{ {body} }}"),
        2 => format!("SELECT ?b (COUNT(*) AS ?n) {{ {body} }} GROUP BY ?b"),
        3 => format!("SELECT ?a ?d {{ {body} }}"),
        _ => format!("SELECT * {{ {body} }}"),
    }
}

#[test]
fn random_queries_equal_the_merged_data() {
    let (mut bound, mut groups, mut answered, mut single) = (0, 0, 0, 0);
    for seed in 1..=400 {
        let mut rng = Rng(seed);
        let mut merged = BTreeSet::new();
        let mut parts = vec![BTreeSet::new(); 1 + rng.below(3)];
        for _ in 0..rng.below(90) {
            let triple = format!(
                "{} <urn:p{}> {}",
                subject(&mut rng),
                rng.below(4),
                object(&mut rng)
            );
            if merged.insert(triple.clone()) {
                // Two predicates live at one endpoint each, the other two anywhere.
                let n = parts.len();
                let part = match triple.contains("urn:p0") || triple.contains("urn:p1") {
                    true => usize::from(triple.contains("urn:p1")) % n,
                    false => rng.below(n),
                };
                parts[part].insert(triple);
            }
        }
        let merged = graph(&merged);
        for described in [false, true] {
            let query = query(&mut rng);
            let (endpoints, members) = federation(&parts, described);
            let got =
                answer(&query, &members, &endpoints).unwrap_or_else(|e| panic!("{query}: {e}"));
            assert_same(&query, &merged, &got);
            let sent = endpoints.sent.lock().unwrap();
            bound += sent.iter().filter(|q| q.contains("VALUES")).count();
            groups += sent.iter().filter(|q| q.contains(" . ")).count();
            single += usize::from(sent.len() == 1);
            answered += usize::from(got.contains("\"value\""));
        }
    }
    eprintln!("bind blocks {bound}, multi-pattern requests {groups}, single requests {single}, non-empty answers {answered}");
    // Keep the generator honest: each way of running a query must occur often.
    assert!(bound > 100 && groups > 100 && single > 100 && answered > 200);
}

fn parts<const N: usize>(parts: [&[&str]; N]) -> Vec<BTreeSet<String>> {
    let owned = |part: &&[&str]| part.iter().map(|t| t.to_string()).collect();
    parts.iter().map(owned).collect()
}

/// Blank node names are only valid inside one answer: the same name at two endpoints is not
/// the same node, and there is no way to ask one endpoint for a blank node of another.
#[test]
fn blank_nodes_stay_in_their_own_answer() {
    let data = parts([
        &["_:b <urn:p> <urn:x>", "_:b <urn:only> <urn:x>"],
        &["_:b <urn:p> <urn:y>", "_:b <urn:q> <urn:x>"],
    ]);
    for described in [false, true] {
        let (endpoints, members) = federation(&data, described);
        let ask = |query: &str| answer(query, &members, &endpoints);
        let got = parse_srj(&ask("SELECT DISTINCT ?s { ?s <urn:p> ?o }").unwrap()).unwrap();
        assert_eq!(got.rows.len(), 2);
        // One endpoint has both patterns, so it can join them itself.
        let got = ask("SELECT ?s { ?s <urn:only> ?o . ?s <urn:only> ?x }").unwrap();
        assert_eq!(parse_srj(&got).unwrap().rows.len(), 1);
        let error = ask("SELECT ?s { ?s <urn:only> ?o . ?s <urn:q> ?x }").unwrap_err();
        assert!(error.contains("blank node"), "{error}");
    }
}

#[test]
fn bind_joins_send_full_blocks() {
    let n = 2 * DEFAULT_BIND_BLOCK + 1;
    let data = [
        (0..n)
            .map(|i| format!("<urn:s{i}> <urn:p> <urn:o{}>", i / 2))
            .collect(),
        (0..20 * n)
            .map(|i| format!("<urn:o{i}> <urn:q> \"{i}\""))
            .collect(),
    ];
    let merged = graph(&data.iter().flatten().cloned().collect());
    let (endpoints, members) = federation(&data, true);
    let query = "SELECT * { ?s <urn:p> ?o . ?o <urn:q> ?x }";
    assert_same(
        query,
        &merged,
        &answer(query, &members, &endpoints).unwrap(),
    );
    // 101 solutions with 51 keys make two blocks, because a block has each key once.
    let sent = endpoints.sent.lock().unwrap();
    let blocks: Vec<usize> = sent
        .iter()
        .filter(|q| q.contains("VALUES"))
        .map(|q| q.matches("<urn:o").count())
        .collect();
    assert_eq!(blocks.len(), 2, "{sent:?}");
    assert_eq!(blocks.iter().max(), Some(&DEFAULT_BIND_BLOCK), "{sent:?}");
}

#[test]
fn unsupported_parts_are_errors() {
    let (endpoints, members) = federation(&parts([&["<urn:s> <urn:p> <urn:o>"]]), true);
    for (query, reason) in [
        (
            "SELECT * { ?s <urn:p> ?o FILTER EXISTS { ?s <urn:q> ?x } }",
            "EXISTS",
        ),
        (
            "SELECT * { ?s <urn:p> ?o OPTIONAL { ?o <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?x } } }",
            "EXISTS",
        ),
        (
            "SELECT (COUNT(*) AS ?n) { ?s <urn:p>+ ?o }",
            "not supported",
        ),
        (
            "SELECT * { SERVICE <http://m0.example/sparql> { ?s <urn:p> ?o } }",
            "not supported",
        ),
        ("SELECT * { GRAPH ?g { ?s <urn:p> ?o } }", "not supported"),
        ("SELECT * FROM <urn:g> { ?s <urn:p> ?o }", "FROM"),
        ("ASK { ?s <urn:p> ?o }", "SELECT"),
    ] {
        let error = answer(query, &members, &endpoints).unwrap_err();
        assert!(error.contains(reason), "{query}: {error}");
    }
}

/// An endpoint that fails must not look like an endpoint without data.
#[test]
fn a_failing_endpoint_fails_the_query() {
    let data = parts([&["<urn:s> <urn:p> <urn:o>"], &["<urn:s> <urn:q> <urn:x>"]]);
    let (mut endpoints, _) = federation(&data, true);
    let (_, mut members) = federation(&data, true);
    // The second member's address leads to a federation that doesn't know it.
    Arc::get_mut(&mut endpoints.graphs)
        .unwrap()
        .remove("http://m1.example/sparql");
    members[1].source = Arc::new(Endpoint::with_guard(
        "http://m1.example/sparql",
        Box::new(endpoints.clone()),
        EgressGuard::deny_private().allow_host("m1.example"),
    ));
    for query in [
        "SELECT * { ?s <urn:q> ?x }",
        "SELECT * { ?s <urn:p> ?o . ?s <urn:q> ?x }",
        "SELECT * { ?s <urn:p> ?o OPTIONAL { ?s <urn:q> ?x } }",
    ] {
        let error = answer(query, &members, &endpoints).unwrap_err();
        assert!(error.contains("no such endpoint"), "{query}: {error}");
    }
}

/// The whole way over HTTP: discovery, statistics or probes, and the queries.
#[test]
fn servers_equal_the_merged_data() {
    let offers: Vec<String> = (0..60)
        .flat_map(|i| {
            let offer = format!("<urn:offer{i}>");
            [
                format!("{offer} <urn:product> <urn:product{}>", i % 40),
                format!("{offer} <urn:vendor> <urn:vendor{}>", i % 2),
            ]
        })
        .collect();
    let reviews = (0..90).map(|i| format!("<urn:review{i}> <urn:for> <urn:product{}>", i / 3 + 20));
    let data = [
        offers.into_iter().collect(),
        reviews.collect::<BTreeSet<_>>(),
    ];
    let merged = graph(&data.iter().flatten().cloned().collect());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    for described in [true, false] {
        let urls = data.each_ref().map(|part| {
            let config = ServerConfig {
                federation_descriptors: described,
                ..ServerConfig::default()
            };
            let app = router(AppState::with_config(graph(part), config));
            let listener = runtime
                .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
                .unwrap();
            let url = format!("http://{}/sparql", listener.local_addr().unwrap());
            runtime.spawn(serve(listener, app, None, None, std::future::pending()));
            url
        });
        let http = HttpFetcher::new().allow_private_host("127.0.0.1");
        let guard = EgressGuard::deny_private().allow_host("127.0.0.1");
        let members: Vec<Member> = urls
            .iter()
            .map(|url| {
                let source = Endpoint::with_guard_native(url, guard.clone());
                Member::discover(url, Arc::new(source), &http).unwrap()
            })
            .collect();
        assert!(members.iter().all(|m| m.descriptor.is_some() == described));
        for query in [
            "SELECT ?product ?review { ?offer <urn:product> ?product ; <urn:vendor> <urn:vendor0> . \
             ?review <urn:for> ?product }",
            "SELECT ?product { ?offer <urn:product> ?product OPTIONAL { ?review <urn:for> ?product } \
             FILTER(!BOUND(?review)) }",
            "SELECT ?product (COUNT(?review) AS ?n) { { ?offer <urn:product> ?product } \
             { ?review <urn:for> ?product } } GROUP BY ?product",
        ] {
            assert_same(query, &merged, &answer(query, &members, &http).unwrap());
        }
    }
}

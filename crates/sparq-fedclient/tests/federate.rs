//! `Federation` against the merged data: whatever way the triples are divided over the
//! endpoints, the answer must be the one that `sparq-engine` gives over all of them.
#![cfg(feature = "federate")]

use sparq_core::Graph;
use sparq_fedclient::discovery::{Fetcher, HttpFetcher};
use sparq_fedclient::{
    parse_srj, solutions_equal, Action, Answer, BindJoin, Capability, EgressGuard, Endpoint, FedError,
    Explanation, FederatedSource, Federation, FilterClass, FragBinding, FragPattern, FragTerm, FragTriple,
    FragmentPage, FragmentTransport, Member, Operation, Outcome, PartialAnswer, PatternProbeConfig,
    PatternTerm, QueryError, QuerySize, Relation, SourceType, Step, SubQuery, TpfSource, Transport,
    DEFAULT_BIND_BLOCK,
};
use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows};
use sparq_fedplan::{PredPartition, SourceDescriptor, SourceId};
use sparq_server::{router, serve, AppState, ServerConfig};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Endpoints in this process, by host name. Each answers from its own graph.
#[derive(Clone)]
struct Endpoints {
    graphs: Arc<BTreeMap<String, Graph>>,
    sent: Arc<Mutex<Vec<String>>>,
    rows: Arc<AtomicUsize>,
    /// How many solutions each returns at most.
    limit: usize,
}

impl Endpoints {
    fn ask(&self, url: &str, query: &str) -> Result<String, String> {
        let graph = self.graphs.get(url).ok_or("no such endpoint")?;
        sparq_engine::query_json(graph, query)
    }
}

impl Transport for Endpoints {
    fn fetch(&self, endpoint: &str, query: &str) -> Result<String, String> {
        self.sent.lock().unwrap().push(format!("# {endpoint}\n{query}"));
        let body = self.ask(endpoint, query)?;
        // The answer to an ASK has no rows.
        let rows = parse_srj(&body).map_or(0, |answer| answer.rows.len());
        self.rows.fetch_add(rows, Ordering::Relaxed);
        Ok(body)
    }

    fn try_fetch(&self, endpoint: &str, query: &str) -> Result<String, FedError> {
        let body = self.fetch(endpoint, query).map_err(FedError::Transport)?;
        let limit = query.rsplit_once("LIMIT ").and_then(|(_, n)| n.trim().parse().ok());
        let all = parse_srj(&body).map_or(0, |answer| answer.rows.len()) < self.limit;
        if all || limit.is_some_and(|n: usize| n <= self.limit) {
            return Ok(body);
        }
        Err(FedError::Cut(format!("{endpoint} returns {} solutions", self.limit)))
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
    limited(parts, described, usize::MAX)
}

/// The same, but each returns only so many solutions, and says so.
fn limited(
    parts: &[BTreeSet<String>],
    described: bool,
    limit: usize,
) -> (Endpoints, Vec<Member>) {
    let url = |i: usize| format!("http://m{i}.example/sparql");
    let graphs = parts
        .iter()
        .enumerate()
        .map(|(i, triples)| (url(i), graph(triples)))
        .collect();
    let endpoints = Endpoints {
        graphs: Arc::new(graphs),
        sent: Arc::default(),
        rows: Arc::default(),
        limit,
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

/// A fragment server: it answers one triple pattern, and knows nothing about named graphs.
struct Fragments(Graph);

impl FragmentTransport for Fragments {
    fn fetch_fragment(
        &self,
        _url: &str,
        pattern: &FragPattern,
        _bindings: &[FragBinding],
        _page: Option<&str>,
    ) -> Result<FragmentPage, String> {
        let ends = [&pattern.subject, &pattern.predicate, &pattern.object];
        let text = |t: &PatternTerm| match t {
            PatternTerm::Var(v) => format!("?{v}"),
            PatternTerm::Bound(FragTerm::Iri(iri)) => format!("<{iri}>"),
            PatternTerm::Bound(FragTerm::Blank(_)) => panic!("a name from another answer"),
            PatternTerm::Bound(FragTerm::Literal(text)) => text.clone(),
        };
        let found = local(&self.0, &format!("SELECT * {{ {} }}", ends.map(text).join(" ")));
        let term = |row: &[Option<oxrdf::Term>], t: &PatternTerm| match t {
            PatternTerm::Bound(term) => term.clone(),
            PatternTerm::Var(v) => {
                let at = found.vars.iter().position(|w| w == v).unwrap();
                match row[at].clone().unwrap() {
                    oxrdf::Term::NamedNode(n) => FragTerm::Iri(n.into_string()),
                    oxrdf::Term::BlankNode(b) => FragTerm::Blank(b.into_string()),
                    other => FragTerm::Literal(other.to_string()),
                }
            }
        };
        let triple = |row: &Vec<_>| {
            let [s, p, o] = ends.map(|t| term(row, t));
            FragTriple::new(s, p, o)
        };
        Ok(FragmentPage {
            total_items: found.rows.len() as u64,
            triples: found.rows.iter().map(triple).collect(),
            next: None,
        })
    }
}

/// Put a fragment server in the place of this member. Its triples in named graphs are gone.
fn serve_fragments(member: &mut Member, part: &mut BTreeSet<String>) {
    part.retain(|t| t.split(' ').count() == 3);
    let server = Box::new(Fragments(graph(part)));
    member.source = Arc::new(TpfSource::new(member.url.clone(), server));
    member.capability = Capability::tpf();
}

/// The dataset with these triples and quads.
fn graph(triples: &BTreeSet<String>) -> Graph {
    let text: String = triples.iter().map(|t| format!("{t} .\n")).collect();
    Graph::load_dataset(&text, "nquads").unwrap()
}

fn describe(url: &str, triples: &BTreeSet<String>) -> SourceDescriptor {
    let mut predicates: BTreeMap<&str, [BTreeSet<&str>; 2]> = BTreeMap::new();
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    // The statistics say nothing about the named graphs.
    for t in triples.iter().filter(|t| !t.contains(" <urn:g")) {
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

fn answer(query: &str, members: &[Member], fetcher: &dyn Fetcher) -> Result<Answer, QueryError> {
    Federation::new(members)
        .probing(fetcher, PatternProbeConfig::default())
        .query(query)
}

fn solutions(answer: Result<Answer, QueryError>) -> Relation {
    match answer.unwrap() {
        Answer::Solutions(solutions) => solutions,
        other => panic!("{other:?}"),
    }
}

/// The solutions over the merged data.
fn local(merged: &Graph, query: &str) -> Relation {
    let answer = sparq_engine::query(merged, query).unwrap_or_else(|e| panic!("{query}: {e}"));
    Relation {
        vars: answer.vars.iter().map(|v| v.as_str().to_owned()).collect(),
        rows: answer.rows,
    }
}

fn assert_same(query: &str, merged: &Graph, got: &Relation) {
    let want = local(merged, query);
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

/// Writes random queries.
struct Queries {
    rng: Rng,
    /// Numbers the names that must not repeat.
    fresh: usize,
    /// Whether a subquery can have a LIMIT, after an ORDER BY that leaves no choice.
    limits: bool,
    /// Whether the query has GRAPH and FROM.
    graphs: bool,
    /// Whether the query has triple terms.
    terms: bool,
}

impl Queries {
    fn fresh(&mut self, prefix: &str) -> String {
        self.fresh += 1;
        format!("{prefix}{}", self.fresh)
    }

    fn end(&mut self, constant: usize, blank: &str) -> String {
        match self.rng.below(10) {
            n if n < constant => subject(&mut self.rng),
            9 => blank.to_owned(),
            _ => self.rng.pick(&VARS).to_owned(),
        }
    }

    fn triples(&mut self, most: usize) -> String {
        let blank = self.fresh("_:x");
        let mut out = String::new();
        for _ in 0..1 + self.rng.below(most) {
            let s = self.end(1, &blank);
            let p = match self.rng.below(12) {
                0 => self.rng.pick(&VARS).to_owned(),
                _ => format!("<urn:p{}>", self.rng.below(4)),
            };
            let o = match self.rng.below(5) {
                0 => object(&mut self.rng),
                1 | 2 if self.terms => {
                    let (s, o) = (self.end(1, &blank), self.end(1, &blank));
                    let p = self.rng.pick(&["<urn:p0>", "<urn:p1>", "?c", "?d"]);
                    match self.rng.below(6) {
                        // This stands for a node with `rdf:reifies`.
                        0 => format!("<< {s} {p} {o} >>"),
                        1 => format!("<<( {s} {p} <<( {o} {p} ?d )>> )>>"),
                        _ => format!("<<( {s} {p} {o} )>>"),
                    }
                }
                _ => self.end(0, &blank),
            };
            let note = if self.terms && self.rng.below(12) == 0 {
                format!("{{| <urn:p1> {} |}} ", self.end(1, &blank))
            } else {
                String::new()
            };
            out += &format!("{s} {p} {o} {note}. ");
        }
        out
    }

    fn path(&mut self) -> String {
        let blank = self.fresh("_:x");
        let (s, o) = (self.end(2, &blank), self.end(1, &blank));
        let (n, m) = (self.rng.below(4), self.rng.below(4));
        let path = self.rng.pick(&[
            "P+", "P*", "P?", "(P|Q)", "(P|Q)+", "(P/Q)*", "^P/Q+", "!P", "!(P|^Q)", "(^P|Q*)",
            "(P/Q?)+", "(!P)+", "(P|P)",
        ]);
        let path = path.replace('P', &format!("<urn:p{n}>")).replace('Q', &format!("<urn:p{m}>"));
        format!("{s} {path} {o} . ")
    }

    fn filter(&mut self) -> String {
        let (v, w) = (self.rng.pick(&VARS), self.rng.pick(&VARS));
        let n = self.rng.below(5);
        match self.rng.below(6) {
            0 => format!("FILTER({v} != {w}) "),
            1 => format!("FILTER({v} = {}) ", subject(&mut self.rng)),
            2 => format!("FILTER(BOUND({v}) || {w} > {n}) "),
            // RAND never leaves the client, so this filter is applied there.
            3 => format!("FILTER(RAND() < 2 && {v} < {n}) "),
            4 => format!("FILTER(STR({v}) > STR({w})) "),
            _ => format!("FILTER({v} <= {n}) "),
        }
    }

    /// The group, or its solutions in a named graph.
    fn place(&mut self, inner: String) -> String {
        if !self.graphs || self.rng.below(3) == 0 {
            return inner;
        }
        // The endpoints of the tests don't ask each other.
        if self.rng.below(12) == 0 && !inner.contains("SERVICE") {
            let silent = self.rng.pick(&["", "SILENT "]);
            return format!("SERVICE {silent}<http://m0.example/sparql> {{ {inner} }} ");
        }
        let constant = format!("<urn:g{}>", self.rng.below(4));
        let name = self.rng.pick(&["?g", "?g", "?g", "?h", "?a", &constant, &constant, &constant]);
        format!("GRAPH {name} {{ {inner} }} ")
    }

    fn from(&mut self) -> &'static str {
        if !self.graphs || self.rng.below(3) > 0 {
            return "";
        }
        self.rng.pick(&[
            "FROM <urn:g0> ",
            "FROM <urn:g0> FROM <urn:g1> ",
            "FROM NAMED <urn:g1> FROM NAMED <urn:g2> ",
            "FROM <urn:g2> FROM NAMED <urn:g0> FROM NAMED <urn:g2> ",
        ])
    }

    fn group(&mut self, depth: usize) -> String {
        let out = match self.rng.below(8) {
            0 => String::new(),
            1 => self.path(),
            _ => self.triples(3),
        };
        let mut out = self.place(out);
        for _ in 0..self.rng.below(3) {
            let inner = match depth {
                0 => self.triples(2),
                _ => self.group(depth - 1),
            };
            let inner = self.place(inner);
            let kind = match self.rng.below(12) {
                // A SERVICE in an EXISTS is not supported.
                4 | 5 if inner.contains("SERVICE") => 9,
                kind => kind,
            };
            out += &match kind {
                0 | 1 => format!("OPTIONAL {{ {inner} }} "),
                2 => format!("{{ {inner} }} UNION {{ {} }} ", self.triples(2)),
                3 => format!("MINUS {{ {inner} }} "),
                4 => format!("FILTER EXISTS {{ {inner} }} "),
                5 => format!("FILTER(NOT EXISTS {{ {inner} }} || ?a > 2) "),
                6 => "VALUES (?b ?c) { (<urn:s1> UNDEF) (<urn:s2> 1) (1 <urn:s1>) } ".into(),
                7 => {
                    let v = self.fresh("?e");
                    let test = self.rng.pick(&["", "FILTER(V > \"1\") ", "FILTER(?b != V) "]);
                    format!("BIND(STR(?a) AS {v}) {}", test.replace('V', &v))
                }
                8 => {
                    let select = match self.rng.below(5) {
                        0 => "?a ?b { X }",
                        1 => "?a (COUNT(*) AS ?d) { X } GROUP BY ?a",
                        2 => "?b { X } GROUP BY ?b",
                        3 if self.limits => "?a ?c { X } ORDER BY ?a ?c LIMIT 4",
                        _ => "DISTINCT ?a ?b { X }",
                    };
                    format!("{{ SELECT {} }} ", select.replace('X', &inner))
                }
                9 => format!("{{ {inner} }} "),
                10 => self.path(),
                _ => self.filter(),
            };
        }
        out
    }

    fn query(&mut self) -> String {
        let query = self.any_dataset();
        // The first brace starts the pattern, except in a CONSTRUCT.
        let start = query.find("} {").filter(|_| query.starts_with("CONSTRUCT"));
        let start = start.map_or_else(|| query.find('{').unwrap(), |i| i + 2);
        let (form, body) = query.split_at(start);
        format!("{form}{}{body}", self.from())
    }

    fn any_dataset(&mut self) -> String {
        let body = self.group(1);
        let (limit, offset) = (self.rng.below(9), self.rng.below(3));
        match self.rng.below(18) {
            // All variables are sort keys, so the kept solutions don't depend on their order.
            0 => format!(
                "SELECT ?a ?b ?c ?d {{ {body} }} ORDER BY ?a DESC(?b) ?c ?d LIMIT {limit} \
                 OFFSET {offset}"
            ),
            1 => format!("SELECT DISTINCT ?a ?c {{ {body} }}"),
            2 => format!("SELECT ?b (COUNT(*) AS ?n) (SUM(?a) AS ?m) {{ {body} }} GROUP BY ?b"),
            3 => format!(
                "SELECT (COUNT(DISTINCT *) AS ?n) (COUNT(DISTINCT ?a) AS ?m) {{ {body} }}"
            ),
            4 => format!("SELECT ?a ?d {{ {body} }}"),
            5 => format!("ASK {{ {body} }}"),
            6 => format!("CONSTRUCT {{ ?a <urn:new> ?b . _:n <urn:of> ?c }} {{ {body} }}"),
            7 => format!("SELECT * {{ {body} }} LIMIT {limit} OFFSET {offset}"),
            8 => format!("SELECT DISTINCT ?a {{ {body} }} LIMIT {limit}"),
            9 => format!("SELECT ?a {{ {body} }} ORDER BY DESC(?a) LIMIT {limit}"),
            10 => format!("SELECT DISTINCT ?b {{ {body} }} ORDER BY ?b LIMIT {limit}"),
            11 => format!("SELECT (STR(?a) AS ?k) {{ {body} }} ORDER BY ?k LIMIT {limit}"),
            // Which of two triple terms with blank nodes comes first is up to the engine.
            12 if self.terms && !self.limits => {
                format!("SELECT ?b (MIN(STR(?a)) AS ?n) {{ {body} }} GROUP BY ?b")
            }
            12 => format!("SELECT ?b (MIN(?a) AS ?n) (MAX(?c) AS ?m) {{ {body} }} GROUP BY ?b"),
            13 => format!("SELECT ?c {{ {body} }} GROUP BY ?c"),
            14 => format!("SELECT ?a ?d {{ {body} }} LIMIT {limit}"),
            15 => format!("DESCRIBE ?a {} {{ {body} }}", subject(&mut self.rng)),
            _ => format!("SELECT * {{ {body} }}"),
        }
    }
}

/// Random triples at one endpoint or more, some in named graphs, and the merged data.
fn data(rng: &mut Rng, graphs: bool, terms: bool) -> (Vec<BTreeSet<String>>, Graph) {
    let mut merged = BTreeSet::new();
    let mut parts = vec![BTreeSet::new(); 1 + rng.below(3)];
    for _ in 0..rng.below(50) {
        let (mut s, p, mut o) = (subject(rng), rng.below(4), object(rng));
        let mut p_name = format!("<urn:p{p}>");
        if terms && rng.below(2) == 0 {
            let inner = format!("<<( {} <urn:p{}> {o} )>>", subject(rng), rng.below(2));
            o = match rng.below(6) {
                0 => format!("<<( {} <urn:p{}> {inner} )>>", subject(rng), rng.below(2)),
                _ => inner,
            };
            if rng.below(3) == 0 {
                p_name = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>".into();
            }
        }
        let mut place = String::new();
        if graphs {
            if rng.below(6) == 0 {
                s = format!("<urn:g{}>", rng.below(3));
            }
            if rng.below(3) > 0 {
                place = format!(" <urn:g{}>", rng.below(3));
            }
        }
        let triple = format!("{s} {p_name} {o}{place}");
        // Two predicates live at one endpoint each, the other two anywhere.
        let n = parts.len();
        let homes = match p {
            0 | 1 => vec![p % n],
            _ => vec![rng.below(n), rng.below(n)],
        };
        for home in homes {
            parts[home].insert(triple.clone());
        }
        merged.insert(triple);
    }
    (parts, graph(&merged))
}

/// The endpoints as handlers for a SERVICE in the engine.
fn services(parts: &[BTreeSet<String>]) -> LocalServiceRegistry {
    let mut services = LocalServiceRegistry::new();
    for (i, part) in parts.iter().enumerate() {
        let graph = graph(part);
        services.register(format!("http://m{i}.example/sparql"), move |request| {
            let answer = sparq_engine::query(&graph, request.query())?;
            Ok(LocalServiceRows::new(answer.vars, answer.rows))
        });
    }
    services
}

/// Whether the answer says more than that there is nothing.
fn not_empty(answer: &Answer) -> bool {
    match answer {
        Answer::Solutions(solutions) => !solutions.rows.is_empty(),
        Answer::Boolean(yes) => *yes,
        Answer::Graph(triples) => !triples.is_empty(),
    }
}

/// The answer over the merged data.
fn expected(merged: &Graph, query: &str) -> Answer {
    let form = query.rsplit_once("PREFIX").and_then(|(_, rest)| rest.split_once("> "));
    let form = form.map_or(query, |(_, form)| form);
    if form.starts_with("ASK") {
        Answer::Boolean(sparq_engine::ask(merged, query).unwrap())
    } else if form.starts_with("CONSTRUCT") {
        Answer::Graph(sparq_engine::construct(merged, query).unwrap())
    } else if form.starts_with("DESCRIBE") {
        Answer::Graph(sparq_engine::describe(merged, query).unwrap())
    } else {
        Answer::Solutions(local(merged, query))
    }
}

/// Check the answer against the merged data. A LIMIT leaves a choice, unless all that the query
/// shows is a sort key and is no blank node.
fn check(got: &Answer, merged: &Graph, query: &str, blanks: bool, context: &str) {
    let end = query.rfind('}').map_or(0, |i| i + 1);
    let (group, modifiers) = query.split_at(end);
    let Some((order, _)) = modifiers.split_once("LIMIT").filter(|(o, _)| blanks || o.len() < 2)
    else {
        assert_eq!(lines(got), lines(&expected(merged, query)), "{context} {query}");
        return;
    };
    let mut all = lines(&expected(merged, &format!("{group}{order}")));
    let got = lines(got);
    assert_eq!(got.len(), lines(&expected(merged, query)).len(), "{context} {query}");
    for line in got {
        let at = all.iter().position(|l| *l == line);
        let at = at.unwrap_or_else(|| panic!("{context} {query}: {line} is wrong"));
        all.swap_remove(at);
    }
}

/// An endpoint that evaluates only a part of SPARQL.
fn less(rng: &mut Rng) -> Capability {
    let filters = [FilterClass::None, FilterClass::Equality, FilterClass::Full];
    let joins = [BindJoin::None, BindJoin::Values];
    Capability {
        pushable_filters: filters[rng.below(3)],
        bind_join: joins[rng.below(2)],
        aggregates: rng.below(2) == 0,
        property_paths: rng.below(2) == 0,
        order_limit: rng.below(2) == 0,
        ..Capability::endpoint()
    }
}

/// Check that the endpoint can evaluate the request.
fn understood(can: &Capability, request: &str) {
    let none = |words: &[&str]| assert!(!words.iter().any(|w| request.contains(w)), "{request}");
    // Such a filter does nothing.
    none(&["!((?p IN ()))"]);
    if can.pushable_filters == FilterClass::None {
        none(&["FILTER"]);
    }
    if can.bind_join == BindJoin::None {
        none(&["VALUES"]);
    }
    if !can.aggregates {
        none(&["COUNT", "GROUP BY"]);
    }
    if !can.property_paths {
        none(&[")+", ")*", ")?", "^(", "!(<", "!(^"]);
    }
    // The request whether one triple exists has a LIMIT without need.
    if !can.order_limit && request.contains('?') {
        none(&["LIMIT", "ORDER BY"]);
    }
}

/// The parts of the answer without their order. All blank nodes look the same.
fn lines(answer: &Answer) -> Vec<String> {
    let anonymous = |text: String| {
        let words = text.split(' ');
        let words = words.map(|w| if w.starts_with("_:") { "_:x" } else { w });
        words.collect::<Vec<_>>().join(" ")
    };
    let mut lines: Vec<String> = match answer {
        Answer::Boolean(yes) => vec![yes.to_string()],
        Answer::Graph(triples) => triples.iter().map(|t| anonymous(t.to_string())).collect(),
        Answer::Solutions(solutions) => {
            let line = |row: &Vec<Option<oxrdf::Term>>| {
                let cells = solutions.vars.iter().zip(row);
                let mut cells: Vec<String> = cells
                    .filter_map(|(v, t)| Some(format!("{v} {}", t.as_ref()?)))
                    .collect();
                cells.sort();
                anonymous(cells.join(" "))
            };
            solutions.rows.iter().map(line).collect()
        }
    };
    lines.sort();
    lines
}

#[test]
fn random_queries_equal_the_merged_data() {
    compare_random_queries(false, false);
}

#[test]
fn random_queries_over_named_graphs() {
    compare_random_queries(true, false);
}

#[test]
fn random_queries_with_triple_terms() {
    compare_random_queries(false, true);
}

fn compare_random_queries(graphs: bool, terms: bool) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut count = |what, n: usize| *counts.entry(what).or_default() += n;
    let (mut unexplained, mut all, mut too_many) = (0, 0, 0);
    for seed in 1..=500 {
        let mut rng = Rng(seed);
        let (mut parts, mut merged) = data(&mut rng, graphs, terms);
        let mut queries = Queries {
            rng,
            fresh: 0,
            limits: true,
            graphs,
            terms,
        };
        for kind in ["plain", "described", "limited", "simple", "fragments"] {
            let query = queries.query();
            let limit = if kind == "limited" { 4 + queries.rng.below(8) } else { usize::MAX };
            let described = ["described", "simple"].contains(&kind);
            let (endpoints, mut members) = limited(&parts, described, limit);
            if kind == "simple" {
                members.iter_mut().for_each(|m| m.capability = less(&mut queries.rng));
            }
            if kind == "fragments" {
                if terms || query.contains("SERVICE") {
                    continue;
                }
                serve_fragments(&mut members[0], &mut parts[0]);
                merged = graph(&parts.iter().flatten().cloned().collect());
            }
            let got = answer(&query, &members, &endpoints);
            if let (Err(QueryError::Unsupported(what)), "fragments") = (&got, kind) {
                assert!(what.contains("fragment server"), "{seed} {query}: {what}");
                continue;
            }
            if let (Err(QueryError::Source(FedError::Cut(_))), "limited") = (&got, kind) {
                too_many += 1;
                continue;
            }
            let got = got.unwrap_or_else(|e| panic!("{seed} {query}: {e}"));
            let context = format!("{seed} {kind}");
            with_local_services(&services(&parts), || {
                check(&got, &merged, &query, false, &context);
            });
            let sent = endpoints.sent.lock().unwrap();
            for q in sent.iter() {
                let member = members.iter().find(|m| q.starts_with(&format!("# {}\n", m.url)));
                // What is in a SERVICE goes there as it is.
                if !query.contains("SERVICE") {
                    understood(&member.unwrap().capability, q);
                }
            }
            let with = |text: &str| sent.iter().filter(|q| q.contains(text)).count();
            if kind == "limited" {
                if !graphs {
                    count("answers in parts", usize::from(with("MD5(") > 0));
                }
                // Nobody knows before which answers have parts.
                continue;
            }
            let requests = explained(&query, &members, &endpoints, &context);
            unexplained += sent.iter().filter(|q| !requests.contains(&shape(q))).count();
            all += sent.len();
            count("bind blocks", with("{ VALUES"));
            count("several patterns", with(" . "));
            count("whole query", usize::from(sent.len() == 1));
            count("no request", usize::from(sent.is_empty()));
            count("optional at the source", with("OPTIONAL"));
            count("exists at the source", with("EXISTS"));
            count("groups at the source", with("COUNT"));
            if graphs {
                count("graphs", with("GRAPH ?"));
                count("one graph", with("GRAPH <"));
                count("datasets", with("FROM "));
            }
            if !terms {
                count("fragment servers", usize::from(kind == "fragments" && not_empty(&got)));
            }
            count("not empty", usize::from(not_empty(&got)));
        }
    }
    // Each way to evaluate a query is tested often.
    assert!(counts.values().all(|n| *n > 15), "{counts:?}");
    assert!(too_many < 50, "{too_many} answers can't be divided");
    // Where a path starts can depend on the data.
    assert!(unexplained * 200 < all, "{unexplained} of {all} requests are not explained");
}

fn parts<const N: usize>(parts: [&[&str]; N]) -> Vec<BTreeSet<String>> {
    let owned = |part: &&[&str]| part.iter().map(|t| t.to_string()).collect();
    parts.iter().map(owned).collect()
}

/// An endpoint that returns only its first solutions is asked for the others in parts.
#[test]
fn answers_come_in_parts() {
    let integer = "http://www.w3.org/2001/XMLSchema#integer";
    let age = |i: usize| format!("<urn:s{i}> <urn:age> \"{}\"^^<{integer}>", i % 90);
    let likes = |i: usize| format!("<urn:s{}> <urn:likes> <urn:s{i}>", i / 2);
    let data = [
        (0..300).map(age).chain((0..600).map(likes)).collect(),
        (0..300).step_by(10).map(|i| format!("<urn:s{i}> <urn:name> \"{i}\"")).collect(),
    ];
    let merged = graph(&data.iter().flatten().cloned().collect());
    let ask = |query: &str, limit: usize| {
        let (endpoints, members) = limited(&data, true, limit);
        let got = Federation::new(&members).query(query);
        let sent = endpoints.sent.lock().unwrap().clone();
        (got, sent)
    };
    for (query, limit, requests, parts) in [
        ("SELECT * { ?s <urn:age> ?o }", 301, 1, 0),
        // The answer could have more than this.
        ("SELECT * { ?s <urn:age> ?o }", 300, 17, 16),
        // Each of the 16 parts is divided again.
        ("SELECT * { ?s <urn:age> ?o }", 8, 17 + 256, 16 + 256),
        ("SELECT (COUNT(*) AS ?n) (SUM(?o) AS ?sum) { ?s <urn:age> ?o }", 50, 1, 0),
        ("SELECT * { ?s <urn:age> ?o } ORDER BY ?o ?s LIMIT 50", 50, 1, 0),
        ("SELECT * { ?s <urn:name> ?n ; <urn:age> ?o }", 31, 2, 0),
        // The 30 people with a name like 60. Then the request is for 15 of them, twice.
        ("SELECT * { ?s <urn:name> ?n ; <urn:likes> ?o }", 31, 4, 0),
    ] {
        let (got, sent) = ask(query, limit);
        let hashed = sent.iter().filter(|q| q.contains("MD5(")).count();
        assert_same(query, &merged, &solutions(got));
        assert_eq!((sent.len(), hashed), (requests, parts), "{query}: {sent:#?}");
    }
    for (query, limit) in [
        // More than 256 parts would be needed.
        ("SELECT * { ?s <urn:age> ?o }", 1),
        // A part of the first 50 is not a part of all.
        ("SELECT * { ?s <urn:age> ?o } ORDER BY ?o ?s LIMIT 50", 49),
    ] {
        let (got, _) = ask(query, limit);
        let Err(QueryError::Source(FedError::Cut(why))) = got else {
            panic!("{query}: {got:?}");
        };
        assert_eq!(why, format!("http://m0.example/sparql returns {limit} solutions"));
    }
    // A request for a smaller part is no failure of the source. One that can't be answered is.
    let query = "SELECT * { ?s <urn:age> ?o }";
    let (_, members) = limited(&data, true, 300);
    let found = partial(query, &members, None);
    assert_eq!(found.outcomes, [Outcome::Answered, Outcome::NotNeeded]);
    let Some(Answer::Solutions(all)) = found.answer else { panic!("no answer") };
    assert_same(query, &merged, &all);
    let (_, members) = limited(&data, true, 1);
    let found = partial(query, &members, None);
    assert!(matches!(found.outcomes[0], Outcome::Failed(FedError::Cut(_))), "{:?}", found.outcomes);
}

/// One query of each kind. Two people are at one endpoint each and one at both.
#[test]
fn each_kind_of_query() {
    let data = parts([
        &[
            "<urn:ann> <urn:knows> <urn:bob>",
            "<urn:ann> <urn:age> 30",
            "<urn:ann> <urn:mail> \"a\"",
            "<urn:bob> <urn:knows> <urn:cat>",
        ],
        &[
            "<urn:bob> <urn:knows> <urn:cat>",
            "<urn:bob> <urn:age> 40",
            "<urn:cat> <urn:age> 50",
            "<urn:cat> <urn:likes> <urn:ann>",
        ],
    ]);
    let number = "^^<http://www.w3.org/2001/XMLSchema#integer>";
    let data: Vec<BTreeSet<String>> = data
        .iter()
        .map(|part| {
            let quote = |t: &String| match t.split_once("age> ") {
                Some((s, n)) => format!("{s}age> \"{n}\"{number}"),
                None => t.clone(),
            };
            part.iter().map(quote).collect()
        })
        .collect();
    let merged = graph(&data.iter().flatten().cloned().collect());
    for query in [
        "SELECT * { ?s :knows ?o . ?o :age ?a FILTER(?a > 35) } ORDER BY DESC(?a) LIMIT 1",
        "SELECT * { ?s :knows ?o }",
        "SELECT * { ?s :knows ?o OPTIONAL { ?s :mail ?m } }",
        "SELECT * { { ?s :mail ?x } UNION { ?s :likes ?x } }",
        "SELECT * { ?s :knows ?o MINUS { ?s :mail ?m } }",
        "SELECT * { { SELECT ?s { ?s :knows ?o } } MINUS { ?s :mail \"a\" } }",
        "SELECT * { ?s :knows ?o VALUES ?o { :cat } }",
        "SELECT * { VALUES (?s ?a) { (:ann UNDEF) (UNDEF 50) } ?s :age ?a }",
        "SELECT * { ?s :age ?a BIND(?a + 1 AS ?b) }",
        "SELECT DISTINCT ?p { ?s ?p ?o }",
        "SELECT (COUNT(*) AS ?n) { ?s ?p ?o }",
        "SELECT ?p (AVG(?a) AS ?m) { ?s :age ?a ; ?p ?o } GROUP BY ?p HAVING(COUNT(*) > 1)",
        "SELECT * { ?s :age ?a } ORDER BY ?a OFFSET 1",
        "SELECT (COUNT(DISTINCT ?r) AS ?n) { ?s :knows ?o BIND(RAND() AS ?r) }",
        "SELECT * { ?s :knows ?o { SELECT ?o { ?o :age ?a } ORDER BY DESC(?a) LIMIT 1 } }",
        "SELECT DISTINCT ?s { { SELECT ?s { ?s ?p ?o MINUS { ?s :likes ?x } } \
         ORDER BY ?s LIMIT 2 } }",
        "SELECT * { ?s :knows ?o FILTER EXISTS { ?s :mail ?m } }",
        "SELECT * { ?s :age ?a FILTER NOT EXISTS { ?s :knows ?o . ?o :likes ?x } }",
        "SELECT * { ?s :knows+ ?o }",
        "SELECT * { :ann (:knows|:likes)* ?o }",
        // The first step of zero length needs the ages of the start itself.
        "SELECT * { :ann ((:knows*/:age)|:mail) ?o }",
        "SELECT * { ?s ^:knows/:mail ?o }",
        "SELECT * { ?s !(:age|:mail) ?o }",
        "SELECT * { ?s :knows/(:likes?) ?o }",
        "SELECT * { VALUES ?s { :ann :none } ?s :knows* ?o }",
        "SELECT * { ?s :mail ?m FILTER EXISTS { ?s :knows+/:likes ?s } }",
        "ASK { ?s :knows/:likes ?o }",
        "ASK { ?s :likes/:likes ?o }",
        "CONSTRUCT { ?o :knownBy ?s } { ?s :knows ?o }",
        "CONSTRUCT WHERE { ?s :likes ?o }",
        "BASE <urn:x:> SELECT * { ?s :mail ?m BIND(IRI(CONCAT(\"urn:\", ?m)) AS ?i) }",
        "BASE <http://b.example/> SELECT * { ?s ?p ?m FILTER(IRI(\"x\") != ?m) }",
        "BASE <http://b.example/> SELECT * { ?s :mail ?m BIND(IRI(?m) AS ?i) }",
        "SELECT (COUNT(DISTINCT ?t) AS ?n) { { ?s :mail ?m BIND(NOW() AS ?t) } UNION \
         { ?s :likes ?m BIND(NOW() AS ?t) } UNION { ?s :knows ?m FILTER(NOW() > ?s) } }",
        "SELECT * { ?s :knows ?o OPTIONAL { ?s :mail ?m FILTER(?m != \"\\\\u0041\") } }",
    ] {
        let query = format!("PREFIX : <urn:> {query}");
        for described in [false, true] {
            let (endpoints, members) = federation(&data, described);
            let got = answer(&query, &members, &endpoints);
            let got = got.unwrap_or_else(|e| panic!("{query}: {e}"));
            let want = match () {
                () if query.contains("ASK") => {
                    Answer::Boolean(sparq_engine::ask(&merged, &query).unwrap())
                }
                () if query.contains("CONSTRUCT") => {
                    Answer::Graph(sparq_engine::construct(&merged, &query).unwrap())
                }
                () => Answer::Solutions(local(&merged, &query)),
            };
            assert_eq!(lines(&got), lines(&want), "{query}");
            let some = !lines(&got).is_empty();
            assert!(some, "{query}");
        }
    }
}

/// Two endpoints have triples in the same named graph, and one has a graph for itself.
#[test]
fn named_graphs() {
    let data = parts([
        &[
            "<urn:ann> <urn:name> \"Ann\"",
            "<urn:ann> <urn:knows> <urn:bob> <urn:g1>",
            "<urn:bob> <urn:knows> <urn:cat> <urn:g1>",
            "<urn:ann> <urn:likes> <urn:bob> <urn:g2>",
            "<urn:zoe> <urn:made> <urn:g2> <urn:g2>",
        ],
        &[
            "<urn:g1> <urn:date> \"2026\"",
            "<urn:bob> <urn:knows> <urn:cat> <urn:g1>",
            "<urn:cat> <urn:knows> <urn:ann> <urn:g1>",
            "<urn:ann> <urn:name> \"Anna\" <urn:g1>",
        ],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    for query in [
        "SELECT * { GRAPH :g1 { ?s :knows ?o } }",
        "SELECT * { GRAPH ?g { ?s ?p ?o } }",
        "SELECT ?g (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o } } GROUP BY ?g",
        "SELECT DISTINCT ?g { GRAPH ?g { ?s ?p ?o } }",
        "SELECT * { ?s :name ?n GRAPH ?g { ?s :knows ?o } }",
        "SELECT * { ?g :date ?d GRAPH ?g { ?s :knows ?o OPTIONAL { ?s :name ?n } } }",
        "SELECT * { GRAPH :g1 { :ann :knows+ ?o } }",
        "SELECT * { GRAPH ?g { ?s :knows+ :cat } }",
        "SELECT * { GRAPH ?g { ?s :knows ?o } FILTER(?g = :g1 && ?s = :bob) }",
        "SELECT * { GRAPH ?g { ?s ?p ?o MINUS { ?s :likes ?o } } }",
        "SELECT * { GRAPH ?g { SELECT (COUNT(*) AS ?n) { ?s :knows ?o } } }",
        "SELECT * { GRAPH ?g { } }",
        "SELECT * { ?s :name ?n FILTER EXISTS { GRAPH ?g { ?s :likes ?o } } }",
        "SELECT * { GRAPH ?g { ?s :knows ?o FILTER NOT EXISTS { ?o :name ?n } } }",
        // A graph that only the query mentions doesn't exist.
        "ASK { ?s :name ?n FILTER NOT EXISTS { \
         GRAPH :g3 {} FILTER NOT EXISTS { GRAPH :g3 { ?s ?p ?o } } } }",
        "SELECT * { GRAPH :g1 { ?s :knows ?o } } ORDER BY DESC(?o) LIMIT 1",
        "SELECT * { VALUES ?g { :g2 :g3 } GRAPH ?g { ?s ?p ?o } }",
        "SELECT * FROM :g1 { ?s :knows ?o }",
        // Nothing is open in the first pattern.
        "SELECT * FROM :g1 { :bob :knows :cat . ?s :name ?n }",
        "SELECT * { GRAPH :g1 { :bob :knows :cat . ?s :name ?n } }",
        "SELECT * FROM :g1 FROM :g2 { ?s :knows ?o . ?s :likes ?x }",
        "SELECT * FROM :g2 FROM NAMED :g1 { ?s :likes ?o GRAPH ?g { ?o :knows ?x } }",
        "SELECT (COUNT(*) AS ?n) FROM NAMED :g1 { ?s ?p ?o }",
        "ASK { GRAPH ?g { ?s :likes ?o } }",
        // The first nodes of this graph are not its name.
        "ASK { GRAPH ?g { ?g :likes* ?o } }",
        "ASK FROM :g1 { :cat :knows+ :cat }",
        "CONSTRUCT { ?s :in ?g } { GRAPH ?g { ?s ?p ?o } }",
        "CONSTRUCT { ?s ?p ?o } FROM :g1 { ?s ?p ?o }",
        "DESCRIBE ?s { ?s :name ?n }",
        "DESCRIBE :ann :bob FROM :g1 {}",
        "SELECT * { SERVICE <http://m1.example/sparql> { ?g :date ?d } GRAPH ?g { ?s ?p ?o } }",
        "SELECT * { ?s :name ?n SERVICE <http://m1.example/sparql> { GRAPH ?g { ?s ?p ?o } } }",
        "SELECT * { SERVICE SILENT <http://m0.example/sparql> { ?s :name ?n } }",
    ] {
        let query = format!("PREFIX : <urn:> {query}");
        for described in [false, true] {
            let (endpoints, members) = federation(&data, described);
            let got = answer(&query, &members, &endpoints);
            let got = got.unwrap_or_else(|e| panic!("{query}: {e}"));
            let want = with_local_services(&services(&data), || expected(&merged, &query));
            assert!(!lines(&got).is_empty(), "{query}");
            assert_eq!(lines(&got), lines(&want), "{query}");
        }
    }
}

/// Two endpoints have statements about triples.
#[test]
fn triple_terms() {
    let reifies = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>";
    let data = parts([
        &[
            "<urn:ann> <urn:age> \"30\"",
            "<urn:r1> REIFIES <<( <urn:ann> <urn:age> \"30\" )>>",
            "<urn:r1> <urn:source> <urn:x>",
            "_:r REIFIES <<( <urn:bob> <urn:age> \"40\" )>>",
            "_:r <urn:source> <urn:y>",
        ],
        &[
            "<urn:bob> <urn:age> \"40\"",
            "<urn:r1> REIFIES <<( <urn:ann> <urn:age> \"30\" )>>",
            "<urn:r2> REIFIES <<( <urn:bob> <urn:age> \"40\" )>> <urn:g>",
            "<urn:r2> <urn:source> <urn:x> <urn:g>",
            "<urn:bob> <urn:says> <<( _:b <urn:likes> <urn:ann> )>>",
            "<urn:bob> <urn:source> <<( <urn:ann> <urn:says> <<( _:b <urn:likes> _:b )>> )>>",
            "_:b <urn:name> \"B\"",
        ],
    ]);
    let full = |part: &BTreeSet<String>| part.iter().map(|t| t.replace("REIFIES", reifies)).collect();
    let data: Vec<BTreeSet<String>> = data.iter().map(full).collect();
    let merged = graph(&data.iter().flatten().cloned().collect());
    for (query, requests) in [
        ("SELECT * { ?s :age ?a {| :source ?from |} }", 12),
        ("SELECT * { << ?s :age ?a >> :source ?from }", 8),
        ("SELECT * { ?r rdf:reifies <<( :ann :age ?a )>> }", 2),
        ("SELECT ?p { ?r rdf:reifies <<( ?s ?p ?a )>> FILTER(?a = \"30\") }", 2),
        ("SELECT DISTINCT ?p { ?r rdf:reifies <<( ?s ?p ?a )>> }", 2),
        ("SELECT * { ?r rdf:reifies ?t FILTER(SUBJECT(?t) = :ann) }", 2),
        ("SELECT * { GRAPH ?g { ?r rdf:reifies <<( ?s ?p ?a )>> . ?r :source ?from } }", 4),
        ("SELECT * { ?s :age ?a FILTER NOT EXISTS { << ?s :age ?a >> :source :y } }", 12),
        ("SELECT (COUNT(*) AS ?n) { _:r rdf:reifies <<( ?s ?p _:a )>> }", 2),
        // The name of a blank node in a triple term is compared with one outside.
        ("SELECT * { ?s :says <<( ?b ?p ?o )>> . ?b :name ?n }", 1),
        ("SELECT * { ?s :source <<( ?x :says <<( ?b ?p ?b )>> )>> . ?s :says <<( ?b ?q ?y )>> }", 5),
        ("SELECT * { ?s :says|:source ?t . ?b :name ?n FILTER(SUBJECT(?t) = ?b) }", 8),
        ("CONSTRUCT { ?s :said ?t } { ?s :says|:source ?t }", 2),
        ("DESCRIBE ?s { ?s :age ?a }", 4),
    ] {
        let query = format!(
            "PREFIX : <urn:> PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> {query}"
        );
        for described in [false, true] {
            let (endpoints, members) = federation(&data, described);
            let got = answer(&query, &members, &endpoints);
            let got = got.unwrap_or_else(|e| panic!("{query}: {e}"));
            let want = expected(&merged, &query);
            assert!(!lines(&got).is_empty(), "{query}");
            assert_eq!(lines(&got), lines(&want), "{query}");
            let sent = endpoints.sent.lock().unwrap();
            assert!(sent.len() <= requests, "{query}: {sent:#?}");
        }
    }
}

/// The source in this process gets all triple terms of the first endpoint, because one has a
/// blank node, but not those of the second. A triple that both have still counts once.
#[test]
fn triple_terms_beside_blank_nodes() {
    let both = ["<urn:s> <urn:p> <<( <urn:a> <urn:p> <urn:b> )>>", "<urn:s> <urn:q> \"1\""];
    let data = parts([
        &[both[0], both[1], "<urn:t> <urn:p> <<( _:b <urn:p> <urn:b> )>>", "_:b <urn:q> \"1\""],
        &[both[0], both[1], "_:c <urn:p> \"1\"", "_:c <urn:q> \"1\"", "<urn:t> <urn:q> \"1\""],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    // The last pattern has no blank node of the others, so no endpoint can join them all.
    let query = "SELECT ?s ?t { ?s <urn:q> ?x OPTIONAL { ?s <urn:p> ?t OPTIONAL { ?t <urn:p> ?y } } }";
    let (endpoints, members) = federation(&data, true);
    let got = answer(query, &members, &endpoints).unwrap();
    assert_eq!(lines(&got), lines(&expected(&merged, query)));
    let sent = endpoints.sent.lock().unwrap();
    let asked = |name: &str| sent.iter().any(|r| r.contains(name) && r.contains("isTRIPLE(?o)"));
    assert!(asked("m0.") && !asked("m1."), "{sent:#?}");
}

/// An endpoint without SPARQL 1.2 would refuse a query with a triple term.
#[test]
fn triple_terms_beside_sparql_11() {
    let says = "<urn:r> <urn:says> <<( <urn:s> <urn:p> _:b )>>";
    let data = parts([
        &["<urn:s> <urn:p> <urn:o>", "_:c <urn:q> \"1\"", "<urn:r> <urn:says> \"1\""],
        &[says, "_:b <urn:q> \"1\""],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    for query in [
        "SELECT ?r ?p { ?r <urn:says> <<( ?s ?p ?o )>> . ?s ?p ?x }",
        "SELECT ?r ?q { ?r <urn:says> <<( ?s ?p ?o )>> . ?o ?q '1' }",
    ] {
        for asked in [false, true] {
            let (endpoints, mut members) = federation(&data, false);
            members[0].capability.triple_terms = asked;
            let got = answer(query, &members, &endpoints).unwrap();
            assert_eq!(lines(&got), lines(&expected(&merged, query)), "{query}");
            let sent = endpoints.sent.lock().unwrap();
            let new = |r: &&String| r.contains("m0.") && (r.contains("<<(") || r.contains("isTRIPLE"));
            assert_eq!(sent.iter().any(|r| new(&r)), asked, "{query}: {sent:#?}");
        }
    }
}

/// GRAPH goes to the endpoints with the patterns, not as one request for each graph.
#[test]
fn graph_patterns_need_few_requests() {
    // Three endpoints with seven graphs in all, some of them at several endpoints.
    let data = [0, 1, 2].map(|i| {
        let triples = (0..40).flat_map(|n| {
            let graph = format!("<urn:g{}>", n % 5 + i);
            let next = format!("<urn:n{n}> <urn:next> <urn:n{}> {graph}", n + 1);
            [next, format!("<urn:n{n}> <urn:label> \"{n}\" {graph}")]
        });
        let date = (i == 0).then(|| "<urn:g1> <urn:date> \"2026\"".to_owned());
        triples.chain(date).collect::<BTreeSet<_>>()
    });
    let merged = graph(&data.iter().flatten().cloned().collect());
    for (query, requests, rows) in [
        ("SELECT * { GRAPH ?g { ?s ?p ?o } } LIMIT 5", 3, 15),
        ("SELECT DISTINCT ?g { GRAPH ?g { ?s ?p ?o } }", 3, 15),
        ("SELECT * { GRAPH ?g { } }", 3, 15),
        ("SELECT * { GRAPH <urn:g1> { ?s <urn:next> ?o } FILTER(?o = <urn:n2>) }", 3, 1),
        ("SELECT * { GRAPH ?g { ?s <urn:next> ?o } FILTER(?o = <urn:n2>) } LIMIT 1", 3, 3),
        ("SELECT * { GRAPH ?g { ?s <urn:next> ?o . ?s <urn:label> \"3\" } }", 6, 6),
        ("SELECT * { ?g <urn:date> ?d GRAPH ?g { ?s <urn:next> ?o } }", 4, 17),
        (
            "SELECT * { GRAPH ?g { ?s <urn:next> ?o OPTIONAL { ?s <urn:label> ?l } } \
             FILTER(?o = <urn:n2>) }",
            6,
            6,
        ),
        ("SELECT * FROM <urn:g1> { ?s <urn:next> ?o } LIMIT 3", 3, 9),
        ("SELECT * { SERVICE <http://m1.example/sparql> { GRAPH ?g { ?s ?p \"3\" } } }", 1, 1),
        ("DESCRIBE <urn:g1>", 3, 1),
    ] {
        let (endpoints, members) = federation(&data, true);
        let got = answer(query, &members, &endpoints);
        let got = got.unwrap_or_else(|e| panic!("{query}: {e}"));
        let want = with_local_services(&services(&data), || expected(&merged, query));
        assert_eq!(lines(&got).len(), lines(&want).len(), "{query}");
        let sent = endpoints.sent.lock().unwrap();
        assert!(sent.len() <= requests, "{query}: {sent:#?}");
        let got = endpoints.rows.load(Ordering::Relaxed);
        assert!(got <= rows, "{query}: {got} rows\n{sent:#?}");
    }
}

/// What the endpoints get for a query over 1,000 labels, all but one at the second endpoint, and
/// the number of rows that they return.
fn traffic(query: &str) -> (Vec<String>, usize) {
    let data = [
        BTreeSet::from([
            "<urn:s> <urn:start> <urn:n1>".to_owned(),
            "<urn:n1> <urn:label> \"0\"".to_owned(),
        ]),
        (0..1000)
            .flat_map(|i| {
                let next = format!("<urn:n{i}> <urn:next> <urn:n{}>", i + 1);
                [format!("<urn:n{i}> <urn:label> \"{i}\""), next]
            })
            .collect(),
    ];
    let merged = graph(&data.iter().flatten().cloned().collect());
    let (endpoints, members) = federation(&data, true);
    let got = answer(query, &members, &endpoints);
    let got = got.unwrap_or_else(|e| panic!("{query}: {e}"));
    let (found, want) = (lines(&got), lines(&expected(&merged, query)));
    if query.contains("LIMIT") && !query.contains("ORDER BY") {
        assert_eq!(found.len(), want.len(), "{query}");
    } else {
        assert_eq!(found, want, "{query}");
    }
    let sent = endpoints.sent.lock().unwrap().clone();
    (sent, endpoints.rows.load(Ordering::Relaxed))
}

#[test]
fn known_values_are_sent_along() {
    for (query, most) in [
        ("SELECT * { ?s <urn:start> ?o OPTIONAL { ?o <urn:label> ?l } }", 3),
        ("SELECT * { ?s <urn:start> ?o MINUS { ?o <urn:label> ?l } }", 3),
        ("SELECT * { ?s <urn:start> ?o { SELECT DISTINCT ?o { ?o <urn:label> ?l } } }", 3),
        ("SELECT * { ?s <urn:start> ?o FILTER NOT EXISTS { ?o <urn:label> \"7\" } }", 1),
        ("SELECT * { ?s <urn:start> ?o FILTER EXISTS { ?o <urn:label> ?l } }", 3),
        ("SELECT * { VALUES ?o { <urn:n1> <urn:n2> } ?o <urn:label> ?l }", 3),
        ("SELECT * { ?s <urn:start> ?o { ?o <urn:label> ?l } UNION { ?o <urn:next> ?l } }", 4),
        ("SELECT * { ?s <urn:start> ?o . ?o <urn:next>? ?n }", 2),
        // There are fewer triples of `next`, but the labels are known.
        ("SELECT * { VALUES ?l { \"7\" } ?n <urn:label> ?l . ?o <urn:next> ?n }", 2),
        ("SELECT * { ?s (<urn:start>|<urn:next>)+ <urn:n4> }", 6),
        (
            "SELECT ?o (COUNT(*) AS ?n) { ?s <urn:start> ?o { ?o <urn:label> ?l } UNION {} } \
             GROUP BY ?o",
            3,
        ),
    ] {
        let (sent, rows) = traffic(query);
        assert!(rows <= most, "{query}: {rows} rows\n{sent:#?}");
    }
}

/// Both endpoints have labels, so neither can answer a query for them alone.
#[test]
fn sources_with_the_same_pattern_send_only_what_is_needed() {
    for (query, most) in [
        ("SELECT * { ?s <urn:label> ?l FILTER(?l = \"7\") }", 1),
        ("SELECT * { ?s <urn:label> ?l } LIMIT 5", 6),
        ("SELECT * { ?s <urn:label> ?l } LIMIT 5 OFFSET 10", 16),
        ("SELECT * { ?s <urn:label> ?l } ORDER BY DESC(?l) LIMIT 5", 6),
        ("SELECT * { ?s <urn:label> ?l FILTER(?l > \"5\") } ORDER BY ?l LIMIT 5", 5),
        ("ASK { ?s <urn:label> ?l }", 2),
        ("SELECT DISTINCT ?p { ?s ?p ?o }", 4),
        ("SELECT DISTINCT ?p { ?s ?p ?o } LIMIT 1", 2),
        ("SELECT ?p { ?s ?p ?o } GROUP BY ?p", 4),
        ("SELECT (COUNT(DISTINCT ?p) AS ?n) { ?s ?p ?o }", 4),
        ("SELECT (MAX(?p) AS ?last) (MIN(?p) AS ?first) { ?s ?p ?o }", 4),
        ("SELECT DISTINCT ?q { ?s <urn:start> ?o . ?o ?p ?x . ?x ?q ?y }", 9),
        // The filter is around other parts than the labels.
        ("SELECT * { ?s <urn:label> ?l OPTIONAL { ?s <urn:next> ?o } FILTER(?l = \"7\") }", 2),
        ("SELECT * { ?s <urn:label> ?l MINUS { ?x <urn:start> ?s } FILTER(?l = \"7\") }", 2),
        ("SELECT * { ?s <urn:label> ?l BIND(STR(?s) AS ?i) FILTER(?l = \"7\") }", 1),
        ("SELECT * { ?s <urn:next>? ?o . ?s <urn:label> ?l FILTER(?l = \"7\") }", 2),
        (
            "SELECT * { { ?s <urn:label> ?l } UNION { ?s <urn:next> ?l } FILTER(?s = <urn:n7>) }",
            2,
        ),
        (
            "SELECT * { { SELECT ?s (COUNT(*) AS ?n) { ?s <urn:label> ?l } GROUP BY ?s } \
             FILTER(?s = <urn:n7>) }",
            1,
        ),
        ("SELECT * { ?s <urn:start> ?x OPTIONAL { ?o <urn:label> ?l FILTER(?l = \"7\") } }", 2),
        // Each label gives one solution or more.
        ("SELECT * { ?s <urn:label> ?l OPTIONAL { ?s <urn:next> ?o } } LIMIT 5", 11),
        ("SELECT * { ?s <urn:label> ?l OPTIONAL { ?s <urn:next> ?o } } ORDER BY ?l LIMIT 5", 11),
        ("SELECT * { { ?s <urn:label> ?l } UNION { ?s <urn:next> ?l } } LIMIT 5", 11),
        ("SELECT * { ?s <urn:label> ?l BIND(STR(?s) AS ?i) } LIMIT 5", 6),
    ] {
        let (sent, rows) = traffic(query);
        assert!(rows <= most, "{query}: {rows} rows\n{sent:#?}");
    }
    // Nothing more is asked for once there are enough solutions.
    let (sent, _) = traffic("SELECT * { ?s <urn:next> ?o . ?o <urn:label> ?l } LIMIT 5");
    assert!(sent.len() < 20, "{sent:#?}");
}

/// Answers from the endpoints after a while.
struct Slow(Endpoints);

impl Transport for Slow {
    fn fetch(&self, endpoint: &str, query: &str) -> Result<String, String> {
        std::thread::sleep(Duration::from_millis(20));
        self.0.fetch(endpoint, query)
    }
}

#[test]
fn enough_solutions_end_the_requests_to_other_sources() {
    let data: Vec<BTreeSet<String>> = (0..80)
        .map(|i| BTreeSet::from([format!("<urn:n{i}> <urn:label> \"{i}\"")]))
        .collect();
    let (endpoints, mut members) = federation(&data, true);
    through(&mut members, || Box::new(Slow(endpoints.clone())));
    for query in [
        "ASK { ?s <urn:label> ?l }",
        "SELECT * { ?s <urn:label> ?l } LIMIT 3",
        "SELECT DISTINCT ?l { ?s <urn:label> ?l } LIMIT 3",
    ] {
        endpoints.sent.lock().unwrap().clear();
        answer(query, &members, &endpoints).unwrap();
        // The requests that are on their way when the answer is there still end.
        std::thread::sleep(Duration::from_millis(200));
        let sent = endpoints.sent.lock().unwrap().len();
        assert!(sent < 30, "{query}: {sent}");
    }
}

/// Send the requests to the members through this transport.
fn through(members: &mut [Member], transport: impl Fn() -> Box<dyn Transport + Send + Sync>) {
    for member in members {
        let host = member.url.trim_start_matches("http://").trim_end_matches("/sparql");
        let guard = EgressGuard::deny_private().allow_host(host);
        member.source = Arc::new(Endpoint::with_guard(&member.url, transport(), guard));
    }
}

/// Answers a request for known nodes only when one for every member is on its way.
#[derive(Clone)]
struct Together {
    endpoints: Endpoints,
    members: usize,
    waiting: Arc<(Mutex<usize>, Condvar)>,
}

impl Transport for Together {
    fn fetch(&self, endpoint: &str, query: &str) -> Result<String, String> {
        if query.contains("VALUES") {
            let (waiting, changed) = &*self.waiting;
            let mut waiting = waiting.lock().unwrap();
            *waiting += 1;
            changed.notify_all();
            let too_few = |n: &mut usize| *n < self.members;
            let long = Duration::from_secs(10);
            let (_waiting, end) = changed.wait_timeout_while(waiting, long, too_few).unwrap();
            if end.timed_out() {
                return Err("the requests come one after the other".into());
            }
        }
        self.endpoints.fetch(endpoint, query)
    }
}

#[test]
fn all_sources_are_asked_for_known_values_at_the_same_time() {
    let data: Vec<BTreeSet<String>> = (0..4)
        .map(|i| {
            let labels = (0..50).map(|n| format!("<urn:n{i}-{n}> <urn:label> \"{n}\""));
            labels.chain([format!("<urn:n{i}-0> <urn:next> <urn:n0-1>")]).collect()
        })
        .collect();
    for (query, rows) in [
        ("SELECT * { ?s <urn:next> ?o . ?o <urn:label> ?l }", 4),
        ("SELECT * { VALUES ?s { <urn:n2-3> <urn:none> } ?s <urn:next>? ?o }", 1),
    ] {
        let (endpoints, mut members) = federation(&data, true);
        let together = Together {
            endpoints: endpoints.clone(),
            members: data.len(),
            waiting: Arc::default(),
        };
        through(&mut members, || Box::new(together.clone()));
        let got = solutions(answer(query, &members, &endpoints));
        assert_eq!(got.rows.len(), rows, "{query}");
    }
}

/// A part whose triples all lie at one endpoint goes there as it is.
#[test]
fn one_source_answers_whole_parts() {
    for (query, rows) in [
        ("SELECT (COUNT(*) AS ?n) { ?s <urn:next> ?o }", 1),
        ("SELECT DISTINCT ?s { ?s <urn:next> ?o . ?o <urn:next> ?x } LIMIT 3", 3),
        ("SELECT * { ?s <urn:next> ?o OPTIONAL { ?o <urn:next> ?x } } ORDER BY ?x LIMIT 4", 4),
        ("SELECT * { <urn:n5> <urn:next>* ?o } LIMIT 2 OFFSET 3", 2),
        ("ASK { ?s <urn:next> ?o FILTER NOT EXISTS { ?o <urn:next> ?x } }", 1),
        (
            "SELECT * { ?s <urn:next> ?o { SELECT ?o { ?x <urn:next> ?o } ORDER BY ?o LIMIT 1 } }",
            1,
        ),
    ] {
        let (sent, got) = traffic(query);
        assert_eq!((sent.len(), got), (1, rows), "{query}: {sent:#?}");
    }
}

/// The same with blank nodes in the data. Each endpoint names them anew in each answer. An answer
/// must be right up to these names, or the query must say that it compares blank nodes.
#[test]
fn random_queries_with_blank_nodes() {
    compare_blank_nodes(false, false);
}

#[test]
fn random_queries_with_blank_nodes_in_named_graphs() {
    compare_blank_nodes(true, false);
}

#[test]
fn random_queries_with_blank_nodes_in_triple_terms() {
    compare_blank_nodes(true, true);
}

fn compare_blank_nodes(graphs: bool, terms: bool) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut count = |what, n: usize| *counts.entry(what).or_default() += n;
    for seed in 1..=500 {
        let mut rng = Rng(seed);
        let (mut parts, _) = data(&mut rng, graphs, terms);
        // Some names become blank nodes, which each endpoint has for itself.
        let blank = 1 + rng.below(7);
        for (i, part) in parts.iter_mut().enumerate() {
            let rename = |t: &String| {
                (0..blank).fold(t.clone(), |t, b| {
                    t.replace(&format!("<urn:s{b}>"), &format!("_:m{i}s{b}"))
                })
            };
            *part = part.iter().map(rename).collect();
        }
        let mut merged = graph(&parts.iter().flatten().cloned().collect());
        // Which blank nodes come first is up to the engine.
        let mut queries = Queries {
            rng,
            fresh: 0,
            limits: false,
            graphs,
            terms,
        };
        for kind in ["plain", "described", "limited", "simple", "fragments"] {
            let query = queries.query();
            let limit = if kind == "limited" { 4 + queries.rng.below(8) } else { usize::MAX };
            let (endpoints, mut members) = limited(&parts, kind != "plain", limit);
            if kind == "simple" {
                members.iter_mut().for_each(|m| m.capability = less(&mut queries.rng));
            }
            if kind == "fragments" {
                if terms || query.contains("SERVICE") {
                    continue;
                }
                serve_fragments(&mut members[0], &mut parts[0]);
                merged = graph(&parts.iter().flatten().cloned().collect());
            }
            let got = answer(&query, &members, &endpoints);
            let less = ["simple", "fragments"].contains(&kind);
            count("other endpoints", usize::from(less && got.is_ok()));
            // What comes from a SERVICE can't be compared with other answers. And not every
            // endpoint can pick out the triples with blank nodes.
            if (query.contains("SERVICE") || less) && matches!(got, Err(QueryError::BlankNode)) {
                continue;
            }
            let got = match got {
                // All triples with blank nodes must come in one answer.
                Err(QueryError::Source(FedError::Cut(_))) if kind == "limited" => continue,
                Err(QueryError::Unsupported(what)) if kind == "fragments" => {
                    assert!(what.contains("fragment server"), "{seed} {query}: {what}");
                    continue;
                }
                got => got.unwrap_or_else(|e| panic!("{seed} {query}: {e}")),
            };
            let context = format!("{seed} {kind}");
            with_local_services(&services(&parts), || {
                check(&got, &merged, &query, true, &context);
            });
            let some = lines(&got).iter().any(|l| l.contains("_:x"));
            count("answers with blank nodes", usize::from(some));
            let sent = endpoints.sent.lock().unwrap();
            assert!(!sent.iter().any(|q| q.contains("RAND")), "{seed} {query}: {sent:#?}");
            let parts = kind == "limited" && sent.iter().any(|q| q.contains("MD5("));
            if !terms {
                count("answers in parts", usize::from(parts));
            }
            let compared = sent.iter().any(|q| q.contains("isBLANK("));
            count("blank nodes of two answers", usize::from(compared));
            let all = sent.iter().any(|q| q.contains("(isBLANK(?s) || isBLANK(?o))"));
            count("all blank nodes", usize::from(all));
        }
    }
    assert!(counts.values().all(|n| *n > 5), "{counts:?}");
}

/// Several endpoints have both patterns, so a join on a blank node needs two answers.
#[test]
fn blank_nodes_of_two_answers_are_compared() {
    let data = parts([
        &["_:a <urn:p> <urn:x>", "_:a <urn:q> <urn:x>", "<urn:s> <urn:p> _:a"],
        &["_:b <urn:p> <urn:y>", "_:b <urn:q> <urn:x>", "_:c <urn:p> _:b", "_:d <urn:q> \"d\"", "<urn:l> <urn:r> _:e"],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    for (query, all, joins) in [
        ("SELECT * { ?s <urn:p> ?o . ?o <urn:q> ?x }", false, true),
        ("SELECT * { ?s <urn:p> ?o OPTIONAL { ?s <urn:q> ?x } }", false, true),
        ("SELECT * { ?s <urn:p> ?o MINUS { ?s <urn:q> ?x } }", false, true),
        ("SELECT * { ?s <urn:p> ?o FILTER EXISTS { ?s <urn:q> ?x } }", false, false),
        ("SELECT DISTINCT ?s { { ?s <urn:p> ?o } UNION { ?s <urn:q> ?o } }", false, false),
        ("SELECT * { ?s <urn:p>+ ?o . ?o <urn:q> ?x }", false, false),
        ("SELECT * { <urn:s> <urn:p>/<urn:q>? ?o . ?o <urn:p> <urn:x> }", false, false),
        (
            "SELECT * { { SELECT (?x AS ?o) { ?s <urn:p>+ ?x . ?x <urn:q> ?z } } ?o <urn:none>* ?y }",
            false,
            false,
        ),
        // The only triple of :l has a blank node, and matches no other pattern.
        (
            "SELECT * { ?s <urn:p>+ ?o . ?o <urn:q> ?x VALUES ?l { <urn:l> } \
             FILTER EXISTS { ?l <urn:none>* ?y } }",
            true,
            false,
        ),
        ("SELECT * { ?s (<urn:p>/<urn:q>)? ?o OPTIONAL { ?o <urn:q> ?x } }", true, false),
    ] {
        let (endpoints, members) = federation(&data, true);
        let got = answer(query, &members, &endpoints);
        let got = got.unwrap_or_else(|e| panic!("{query}: {e}"));
        let want = expected(&merged, query);
        assert_eq!(lines(&got), lines(&want), "{query}");
        assert!(!lines(&got).is_empty(), "{query}");
        let sent = endpoints.sent.lock().unwrap();
        let whole = "?s ?p ?o . FILTER((isBLANK(?s) || isBLANK(?o)))";
        assert_eq!(sent.iter().any(|q| q.contains(whole)), all, "{query}: {sent:#?}");

        // An endpoint that evaluates no FILTER can't pick out these triples, but it can join.
        let (endpoints, mut members) = federation(&data, true);
        members[1].capability.pushable_filters = FilterClass::None;
        let got = answer(query, &members, &endpoints);
        if joins {
            assert_eq!(lines(&got.unwrap()), lines(&want), "{query}");
        } else {
            assert_eq!(got.unwrap_err(), QueryError::BlankNode, "{query}");
        }
    }
}

/// Each endpoint has some addresses as blank nodes. It joins them itself, so nothing else that
/// has a blank node is sent.
#[test]
fn blank_nodes_are_joined_where_they_are() {
    let people = |home: usize| {
        let person = move |i: usize| {
            let (p, a) = (format!("<urn:s{home}_{i}>"), format!("_:a{home}_{i}"));
            [
                format!("{p} <urn:address> {a}"),
                format!("{a} <urn:city> <urn:c{}>", i % 4),
                format!("{a} <urn:point> _:g{home}_{i}"),
                format!("_:g{home}_{i} <urn:lat> \"{i}\""),
                format!("_:o{home}_{i} <urn:other> _:p{home}_{i}"),
                format!("_:q{home}_{i} <urn:city> _:p{home}_{i}"),
            ]
        };
        (0..20).flat_map(person).collect::<BTreeSet<String>>()
    };
    let mut data = vec![people(0), people(1)];
    for (home, triple) in [
        // One address has a name, and its city is at the other endpoint.
        (0, "<urn:s0> <urn:address> <urn:a0>"),
        (1, "<urn:a0> <urn:city> <urn:c0>"),
        (0, "<urn:c0> <urn:name> \"Oxford\""),
        (1, "<urn:c0> <urn:name> \"Oxford\""),
        (1, "<urn:c1> <urn:name> \"London\""),
    ] {
        data[home].insert(triple.to_owned());
    }
    let merged = graph(&data.iter().flatten().cloned().collect());
    for (query, requests, rows) in [
        ("SELECT * { ?p :address ?a . ?a :city ?c }", 6, 82),
        ("SELECT ?p ?n { ?p :address ?a . ?a :city ?c . ?c :name ?n }", 10, 46),
        ("SELECT * { ?p :address ?a OPTIONAL { ?a :city ?c } }", 6, 82),
        ("SELECT * { ?p :address ?a OPTIONAL { ?a :city ?c . ?a :point ?g } }", 6, 81),
        ("SELECT * { ?p :address ?a MINUS { ?a :city :c1 } }", 6, 71),
        ("SELECT * { ?p :address ?a FILTER EXISTS { ?a :city :c1 } }", 6, 51),
        ("SELECT * { ?p :address ?a . ?a :point ?g . ?g :lat ?l }", 6, 120),
        ("SELECT * { ?p :address/:point/:lat ?l }", 6, 120),
        ("SELECT ?c (COUNT(*) AS ?n) { ?p :address ?a . ?a :city ?c } GROUP BY ?c", 6, 82),
        ("SELECT * { ?p :address ?a . ?a :city ?c } LIMIT 5", 4, 51),
        ("SELECT * { ?p :address ?a . ?a :city ?c } ORDER BY ?p LIMIT 5", 6, 82),
        ("SELECT * { :s0_7 :address ?a . ?a :city ?c }", 4, 2),
    ] {
        let query = format!("PREFIX : <urn:> {query}");
        for described in [false, true] {
            let (endpoints, members) = federation(&data, described);
            let got = answer(&query, &members, &endpoints).unwrap();
            check(&got, &merged, &query, true, "");
            assert!(not_empty(&got), "{query}");
            let sent = endpoints.sent.lock().unwrap();
            let received = endpoints.rows.load(Ordering::Relaxed);
            assert!(sent.len() <= requests, "{query}: {sent:#?}");
            assert!(received <= rows, "{query}: {received} rows\n{sent:#?}");
        }
    }
}

/// An endpoint gets no function that gives another value each time, and no unknown one.
#[test]
fn joins_on_blank_nodes_are_portable() {
    let data = parts([
        &["<urn:p1> <urn:address> _:a", "_:a <urn:city> <urn:c1>"],
        &["<urn:p2> <urn:address> _:b", "_:b <urn:city> <urn:c2>"],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    for query in [
        "SELECT * { ?p <urn:address> ?a . ?a <urn:city> ?c FILTER(RAND() < 2) }",
        "SELECT * { ?p <urn:address> ?a OPTIONAL { ?a <urn:city> ?c FILTER(RAND() < 2) } }",
        "SELECT * { ?p <urn:address> ?a MINUS { ?a <urn:city> <urn:c1> FILTER(RAND() < 2) } }",
        "SELECT * { ?p <urn:address> ?a FILTER EXISTS { ?a <urn:city> ?c FILTER(RAND() < 2) } }",
        "SELECT * { ?p <urn:address> ?a FILTER EXISTS { ?a <urn:city> <urn:c2> } FILTER(RAND() < 2) }",
    ] {
        for described in [false, true] {
            let (endpoints, members) = federation(&data, described);
            let got = answer(query, &members, &endpoints).unwrap();
            assert_eq!(lines(&got), lines(&expected(&merged, query)), "{query}");
            let sent = endpoints.sent.lock().unwrap();
            assert!(!sent.iter().any(|q| q.contains("RAND")), "{query}: {sent:#?}");
        }
    }
}

/// The first solutions of each endpoint can be the same after a DISTINCT.
#[test]
fn enough_solutions_with_blank_nodes() {
    let part = |i: usize| {
        let address = |c: usize| {
            [format!("<urn:p{c}> <urn:address> _:b{c}"), format!("_:b{c} <urn:city> <urn:c{c}>")]
        };
        let mut part: BTreeSet<String> = (0..3).flat_map(address).collect();
        let named: &[&str] = match i {
            0 => &["<urn:p> <urn:address> <urn:a>"],
            _ => &["<urn:a> <urn:city> <urn:c4>", "<urn:a> <urn:city> <urn:c5>"],
        };
        part.extend(named.iter().map(|t| t.to_string()));
        part
    };
    let data = [part(0), part(1)];
    let merged = graph(&data.iter().flatten().cloned().collect());
    for limit in 0..=6 {
        let group = "{ ?p <urn:address> ?a . ?a <urn:city> ?c }";
        for query in [
            format!("SELECT DISTINCT ?c {group} LIMIT {limit}"),
            format!("SELECT DISTINCT ?c {group} LIMIT 2 OFFSET {limit}"),
            format!("SELECT DISTINCT ?c {group} ORDER BY DESC(?c) LIMIT {limit}"),
        ] {
            let (endpoints, members) = federation(&data, true);
            check(&answer(&query, &members, &endpoints).unwrap(), &merged, &query, true, "");
        }
    }
}

/// An answer is used again for a request with one more filter only if it has what this one tests.
#[test]
fn answers_at_hand_have_no_other_solutions() {
    let data = parts([
        &["<urn:p1> <urn:address> _:a", "<urn:p2> <urn:address> <urn:a>"],
        &["<urn:p3> <urn:address> _:b", "<urn:p2> <urn:address> <urn:b>"],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    let all = "?p <urn:address> ?a";
    let named = "?p <urn:address> ?a FILTER(!isBLANK(?a))";
    for form in ["DISTINCT ?p", "?p", "*"] {
        for query in [
            format!("SELECT * {{ {{ SELECT {form} {{ {all} }} }} UNION {{ SELECT {form} {{ {named} }} }} }}"),
            format!("SELECT {form} {{ {all} }}"),
            format!("SELECT {form} {{ {named} }}"),
        ] {
            let (endpoints, members) = federation(&data, true);
            let got = answer(&query, &members, &endpoints).unwrap();
            assert_eq!(lines(&got), lines(&expected(&merged, &query)), "{query}");
            let sent = endpoints.sent.lock().unwrap().len();
            // The answer for all addresses also says which ones have a name.
            assert!(sent == 2 || form.contains("DISTINCT") && sent == 4, "{query}: {sent}");
        }
    }
}

/// The first solution of all addresses says nothing about the first one with a name.
#[test]
fn an_answer_with_a_limit_is_no_answer_at_hand() {
    let blank = |i: usize| (0..9).map(move |n| format!("<urn:p{n}> <urn:address> _:a{i}_{n}"));
    let data = [0, 1].map(|i| {
        let named = format!("<urn:p9> <urn:address> <urn:a{i}>");
        blank(i).chain([named]).collect::<BTreeSet<_>>()
    });
    let (endpoints, members) = federation(&data, true);
    let all = "?p <urn:address> ?a";
    let query = format!(
        "SELECT * {{ {{ SELECT ?a {{ {all} }} LIMIT 1 }} UNION \
         {{ SELECT ?a {{ {all} FILTER(!isBLANK(?a)) }} LIMIT 1 }} }}"
    );
    let got = solutions(answer(&query, &members, &endpoints));
    assert_eq!(got.rows.len(), 2, "{:?}", got.rows);
}

/// `isBLANK` is false for a triple term, also if it has a blank node.
#[test]
fn blank_nodes_beside_shared_triple_terms() {
    let data = parts([
        &[
            "_:s <urn:says> <<( _:b <urn:p> <urn:o> )>>",
            "_:s <urn:name> \"s\"",
            "<urn:x> <urn:heard> <<( _:b <urn:p> <urn:o> )>>",
            "<urn:y> <urn:heard> <<( <urn:b> <urn:p> <urn:o> )>>",
        ],
        &[
            "_:t <urn:says> <<( <urn:b> <urn:p> <urn:o> )>>",
            "_:t <urn:name> \"t\"",
            "<urn:z> <urn:heard> <<( _:c <urn:p> <urn:o> )>>",
        ],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    for query in [
        "SELECT * { ?s <urn:says> ?t . ?s <urn:name> ?n . ?x <urn:heard> ?t }",
        "SELECT * { ?s <urn:says> ?t . ?s <urn:name> ?n OPTIONAL { ?x <urn:heard> ?t } }",
    ] {
        for described in [false, true] {
            let (endpoints, members) = federation(&data, described);
            let got = answer(query, &members, &endpoints).unwrap();
            assert_eq!(lines(&got), lines(&expected(&merged, query)), "{query}");
        }
    }
}

/// Two endpoints never share a blank node, also if they use the same name.
#[test]
fn blank_nodes_of_one_answer_need_nothing() {
    let data = parts([
        &["_:b <urn:p> <urn:x>", "_:b <urn:only> <urn:x>"],
        &["_:b <urn:p> <urn:y>", "_:b <urn:q> <urn:x>"],
    ]);
    for (query, rows) in [
        ("SELECT DISTINCT ?s { ?s <urn:p> ?o }", 2),
        // One endpoint has both patterns, so it can join them itself.
        ("SELECT ?s { ?s <urn:only> ?o . ?s <urn:only> ?x }", 1),
        ("SELECT ?s { ?s <urn:only> ?o . ?s <urn:q> ?x }", 0),
    ] {
        let (endpoints, members) = federation(&data, true);
        let got = solutions(answer(query, &members, &endpoints));
        assert_eq!(got.rows.len(), rows, "{query}");
        let sent = endpoints.sent.lock().unwrap();
        assert!(!sent.iter().any(|q| q.contains("isBLANK(")), "{query}: {sent:#?}");
    }
}

#[test]
fn bind_joins_send_full_blocks() {
    let n = 2 * DEFAULT_BIND_BLOCK + 1;
    // 101 solutions with 51 keys make two blocks, because a block has each key once.
    for (same, count) in [(2, 2), (1, 3)] {
        let data = [
            (0..n).map(|i| format!("<urn:s{i}> <urn:p> <urn:o{}>", i / same)).collect(),
            (0..20 * n).map(|i| format!("<urn:o{i}> <urn:q> \"{i}\"")).collect(),
        ];
        let merged = graph(&data.iter().flatten().cloned().collect());
        let (endpoints, members) = federation(&data, true);
        let query = "SELECT * { ?s <urn:p> ?o . ?o <urn:q> ?x }";
        assert_same(query, &merged, &solutions(answer(query, &members, &endpoints)));
        let sent = endpoints.sent.lock().unwrap();
        let blocks = sent.iter().filter(|q| q.contains("VALUES"));
        let blocks: Vec<usize> = blocks.map(|q| q.matches("<urn:o").count()).collect();
        assert_eq!(blocks.len(), count, "{sent:?}");
        assert_eq!(blocks.iter().max(), Some(&DEFAULT_BIND_BLOCK), "{sent:?}");
    }
}

#[test]
fn unsupported_parts_are_checked_before_shortcuts() {
    let data = parts([&["<urn:s> <urn:p> <urn:o>"], &["<urn:s> <urn:p> <urn:x>"]]);
    let (endpoints, members) = federation(&data, true);
    let fed = Federation::new(&members).probing(&endpoints, PatternProbeConfig::default());
    for (right, reason) in [
        ("SERVICE SILENT <urn:other> { ?s ?p ?o }", "no member"),
        ("VALUES ?s { <urn:a> } LATERAL { ?s ?p ?o }", "LATERAL"),
        ("FILTER EXISTS { SERVICE <http://m0.example/sparql> { ?s ?p ?o } }", "SERVICE"),
        ("?s <urn:p>+ <<( ?a ?b ?c )>>", "a triple term in a path"),
    ] {
        for query in [
            format!("SELECT ?x {{ VALUES ?x {{ <urn:x> }} MINUS {{ {right} }} }}"),
            format!("SELECT ?x {{ VALUES ?x {{ }} OPTIONAL {{ {right} }} }}"),
        ] {
            for result in [
                fed.query(&query).map(|_| ()),
                fed.query_partial(&query, None).map(|_| ()),
                fed.explain(&query).map(|_| ()),
            ] {
                assert!(
                    matches!(&result, Err(QueryError::Unsupported(what)) if what.contains(reason)),
                    "{query}: {result:?}"
                );
            }
        }
    }
    assert!(endpoints.sent.lock().unwrap().is_empty());
    // GRAPH is supported. A disjoint MINUS keeps the row and an empty left join stays empty.
    let minus = "SELECT ?x { VALUES ?x { <urn:x> } MINUS { GRAPH <urn:g> { ?s ?p ?o } } }";
    let optional = "SELECT ?x { VALUES ?x { } OPTIONAL { GRAPH <urn:g> { ?s ?p ?o } } }";
    assert_eq!(solutions(fed.query(minus)).rows.len(), 1);
    assert!(solutions(fed.query(optional)).rows.is_empty());
}

#[test]
fn unsupported_parts_are_errors() {
    let data = parts([&["<urn:s> <urn:p> <urn:o>"], &["<urn:s> <urn:p> <urn:x>"]]);
    let (endpoints, members) = federation(&data, true);
    for (query, reason) in [
        ("SELECT * { SERVICE <http://m2.example/sparql> { ?s <urn:p> ?o } }", "no member"),
        ("SELECT * { SERVICE SILENT <http://m2.example/sparql> { ?s <urn:p> ?o } }", "no member"),
        ("SELECT * { ?s <urn:p> ?o SERVICE ?o { ?s <urn:p> ?x } }", "no member"),
        (
            "ASK { ?s <urn:p> ?o FILTER EXISTS { \
             SERVICE <http://m0.example/sparql> { ?s ?p ?o } } }",
            "SERVICE",
        ),
        ("SELECT * { ?s <urn:p>+ <<( ?a ?b ?c )>> }", "a triple term in a path"),
        ("SELECT * { ?s ?p ?o LATERAL { ?s ?p ?x } }", "LATERAL"),
    ] {
        match answer(query, &members, &endpoints).unwrap_err() {
            QueryError::Unsupported(what) => assert!(what.contains(reason), "{query}: {what}"),
            other => panic!("{query}: {other}"),
        }
    }
    let error = answer("SELECT", &members, &endpoints).unwrap_err();
    assert!(matches!(error, QueryError::Syntax(_)), "{error}");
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
        let error = answer(query, &members, &endpoints).unwrap_err().to_string();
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
            assert_same(query, &merged, &solutions(answer(query, &members, &http)));
        }
    }
}

/// A source that does `fault` with every request after the first `good` ones.
struct Faulty {
    source: Arc<dyn FederatedSource + Send + Sync>,
    good: usize,
    fault: fn(String) -> Result<String, FedError>,
    asked: AtomicUsize,
}

impl FederatedSource for Faulty {
    fn source_type(&self) -> SourceType<'_> {
        self.source.source_type()
    }

    fn discover(&self) -> Result<(Capability, Option<SourceDescriptor>), FedError> {
        self.source.discover()
    }

    fn execute(&self, sub: &SubQuery) -> Result<String, FedError> {
        let good = self.asked.fetch_add(1, Ordering::Relaxed) < self.good;
        let body = self.source.execute(sub)?;
        if good {
            Ok(body)
        } else {
            (self.fault)(body)
        }
    }
}

/// Lets `member` fail after `good` requests.
fn break_after(
    member: &mut Member,
    good: usize,
    fault: fn(String) -> Result<String, FedError>,
) -> Arc<Faulty> {
    let faulty = Arc::new(Faulty {
        source: Arc::clone(&member.source),
        good,
        fault,
        asked: AtomicUsize::new(0),
    });
    member.source = Arc::clone(&faulty) as _;
    faulty
}

fn down(_: String) -> Result<String, FedError> {
    Err(FedError::Transport("down".into()))
}

fn partial(query: &str, members: &[Member], deadline: Option<Duration>) -> PartialAnswer {
    let unused = Endpoints {
        graphs: Arc::default(),
        sent: Arc::default(),
        rows: Arc::default(),
        limit: usize::MAX,
    };
    Federation::new(members)
        .probing(&unused, PatternProbeConfig::default())
        .query_partial(query, deadline)
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// Whether `right` has each part of `answer`, perhaps with more values in a solution.
fn covers(right: &Answer, answer: &Answer) -> bool {
    if let (Answer::Solutions(right), Answer::Solutions(answer)) = (right, answer) {
        let known: BTreeSet<String> = right.rows.iter().map(|row| format!("{row:?}")).collect();
        return right.vars == answer.vars
            && answer.rows.iter().all(|row| {
                let extends = |more: &Vec<Option<oxrdf::Term>>| {
                    row.iter().zip(more).all(|(cell, more)| cell.is_none() || cell == more)
                };
                known.contains(&format!("{row:?}")) || right.rows.iter().any(extends)
            });
    }
    let right = lines(right);
    lines(answer).iter().all(|line| right.contains(line))
}

#[test]
fn random_queries_without_all_sources_give_nothing_wrong() {
    queries_without_all_sources(false);
}

#[test]
fn random_queries_over_named_graphs_without_all_sources() {
    queries_without_all_sources(true);
}

fn queries_without_all_sources(graphs: bool) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut count = |what, yes: bool| *counts.entry(what).or_default() += usize::from(yes);
    for seed in 1..=1000 {
        let mut rng = Rng(seed);
        let (parts, merged) = data(&mut rng, graphs, false);
        let mut queries = Queries {
            rng,
            fresh: 0,
            limits: true,
            graphs,
            terms: false,
        };
        for described in [false, true] {
            let query = queries.query();
            let (_, mut members) = federation(&parts, described);
            let sources: Vec<Arc<Faulty>> = members
                .iter_mut()
                .map(|member| {
                    let good = [0, 4, 8, usize::MAX, usize::MAX][queries.rng.below(5)];
                    break_after(member, good, down)
                })
                .collect();
            let context = format!("{seed} {described} {query}");
            let got = partial(&query, &members, None);
            // With enough solutions, or when a graph is found, nothing waits for the last
            // requests.
            let early = graphs || query.contains("LIMIT") || query.starts_with("ASK");
            for (source, outcome) in sources.iter().zip(&got.outcomes) {
                let after = |asked| match asked {
                    0 => Outcome::NotNeeded,
                    n if n <= source.good => Outcome::Answered,
                    _ => Outcome::Failed(FedError::Transport("down".into())),
                };
                let asked = source.asked.load(Ordering::Relaxed);
                let mut known = if early { 0 } else { asked }..=asked;
                assert!(known.any(|n| after(n) == *outcome), "{context}: {asked}, {outcome:?}");
            }
            let complete = got.is_complete();
            count("complete", complete);
            count("no answer", got.answer.is_none());
            count("a SERVICE", !graphs || !complete && query.contains("SERVICE"));
            if let Some(got) = got.answer {
                let services = services(&parts);
                if complete {
                    with_local_services(&services, || check(&got, &merged, &query, false, &context));
                    continue;
                }
                // Any solutions can be those within the LIMIT.
                let (group, modifiers) = query.split_at(query.rfind('}').unwrap() + 1);
                let modifiers = modifiers.split("LIMIT").next().unwrap();
                let all = format!("{group}{modifiers}");
                let want = with_local_services(&services, || expected(&merged, &all));
                assert!(covers(&want, &got), "{context}: {got:?}");
                let (got, want) = (lines(&got), lines(&want));
                count("shorter answer", !got.is_empty() && got.len() < want.len());
                count("same answer", !got.is_empty() && got == want);
            } else {
                assert!(!complete, "{context}");
            }
        }
    }
    assert!(counts.values().all(|n| *n > 10), "{counts:?}");
}

#[test]
fn a_report_names_each_missing_source() {
    let data = parts([
        &["<urn:s> <urn:p> <urn:o>"],
        &["<urn:t> <urn:p> <urn:o>", "<urn:s> <urn:q> <urn:x>"],
        &["<urn:s> <urn:r> <urn:x>"],
    ]);
    let cut = |mut body: String| {
        body.truncate(body.len() / 2);
        Ok(body)
    };
    for (fault, reason) in [(down as fn(_) -> _, "down"), (cut, "JSON")] {
        for (query, want) in [
            ("SELECT ?s { ?s <urn:p> ?o }", Some("s <urn:s>")),
            ("SELECT ?s ?x { ?s <urn:p> ?o OPTIONAL { ?s <urn:q> ?x } }", Some("s <urn:s>")),
            ("ASK { ?s <urn:q> ?o }", None),
            ("SELECT (COUNT(*) AS ?n) { ?s <urn:p> ?o }", None),
            ("SELECT * { ?s <urn:p> ?o FILTER NOT EXISTS { ?s <urn:q> ?x } }", None),
        ] {
            let (_, mut members) = federation(&data, true);
            let source = break_after(&mut members[1], 0, fault);
            let got = partial(query, &members, None);
            assert!(!got.is_complete(), "{query}");
            let answer = got.answer.map(|answer| lines(&answer).join(" "));
            assert_eq!(answer.as_deref(), want, "{query}");
            let [first, Outcome::Failed(error), Outcome::NotNeeded] = &got.outcomes[..] else {
                panic!("{query}: {:?}", got.outcomes);
            };
            assert_eq!(*first == Outcome::Answered, query.contains("<urn:p>"), "{query}");
            assert!(error.to_string().contains(reason), "{query}: {error}");
            assert_eq!(source.asked.load(Ordering::Relaxed), 1, "{query}: asked again");

            // One solution is enough. Maybe it comes before the other source fails.
            let got = partial("ASK { ?s <urn:p> ?o }", &members, None);
            assert!(matches!(got.answer, Some(Answer::Boolean(true))), "{got:?}");
        }
    }
    // Without a fault it is the answer of `query`.
    let (endpoints, members) = federation(&data, true);
    let query = "SELECT (COUNT(*) AS ?n) { ?s <urn:p> ?o }";
    let got = partial(query, &members, Some(Duration::MAX));
    assert!(got.is_complete());
    let want = answer(query, &members, &endpoints).unwrap();
    assert_eq!(lines(&got.answer.unwrap()), lines(&want));
}

#[test]
fn a_probe_rules_out_a_source() {
    let data = parts([
        &["<urn:s> <urn:p> <urn:o>", "<urn:s> <urn:p> <urn:o> <urn:g>"],
        &["<urn:s> <urn:q> <urn:o>", "<urn:s> <urn:q> <urn:o> <urn:g>"],
    ]);
    for (from, pattern) in [
        ("", "?s <urn:p> ?o"),
        ("", "GRAPH <urn:g> { ?s <urn:p> ?o }"),
        ("", "GRAPH ?g { ?s <urn:p> ?o }"),
        ("FROM <urn:g> ", "?s <urn:p> ?o"),
        ("FROM NAMED <urn:g> ", "GRAPH ?g { ?s <urn:p> ?o }"),
    ] {
        let (endpoints, members) = federation(&data, false);
        let got = partial(&format!("SELECT ?s {from}{{ {pattern} }}"), &members, None);
        assert_eq!(got.outcomes, [Outcome::Answered, Outcome::Answered]);
        assert_eq!(lines(&got.answer.unwrap()), ["s <urn:s>"]);
        let sent = endpoints.sent.lock().unwrap();
        let probes = sent.iter().filter(|q| q.contains(&format!("\nASK {from}{{"))).count();
        // Only the first source is asked for its number of solutions and for the solutions.
        assert_eq!((probes, sent.len()), (2, 4), "{sent:#?}");
        drop(sent);
        // The number is the estimate.
        let federation = Federation::new(&members).probing(&endpoints, PatternProbeConfig::default());
        let explanation = federation.explain(&format!("SELECT ?s {from}{{ {pattern} }}")).unwrap();
        assert_eq!(explanation.steps[0].patterns[0].members, [(0, Some(1.0))]);
    }
}

#[test]
fn no_source_can_exceed_the_deadline() {
    let data = parts([&["<urn:s> <urn:p> <urn:o>"], &["<urn:t> <urn:p> <urn:o>"]]);
    let query = "SELECT ?s { ?s <urn:p> ?o }";
    for described in [false, true] {
        let (_, mut members) = federation(&data, described);
        break_after(&mut members[1], 0, |_| {
            std::thread::sleep(Duration::from_secs(60));
            down(String::new())
        });
        let (start, deadline) = (Instant::now(), Duration::from_secs(4));
        let got = partial(query, &members, Some(deadline));
        assert!(start.elapsed() < deadline);
        assert_eq!(got.outcomes[1], Outcome::Late);
        assert_eq!(got.outcomes[0], Outcome::Answered);
        assert_eq!(lines(&got.answer.unwrap()), ["s <urn:s>"]);

        let (endpoints, members) = federation(&data, described);
        let got = partial(query, &members, Some(Duration::ZERO));
        assert_eq!(got.outcomes, [Outcome::Late, Outcome::Late]);
        assert!(lines(&got.answer.unwrap()).is_empty());
        assert!(endpoints.sent.lock().unwrap().is_empty());
    }
}

struct NoFragments;

impl FragmentTransport for NoFragments {
    fn fetch_fragment(
        &self,
        _url: &str,
        _pattern: &FragPattern,
        _bindings: &[FragBinding],
        _page: Option<&str>,
    ) -> Result<FragmentPage, String> {
        Err("down".into())
    }
}

#[test]
fn a_missing_fragment_server_is_in_the_report() {
    let data = parts([&["<urn:s> <urn:p> <urn:o>"], &[]]);
    let (_, mut members) = federation(&data, false);
    members[1].source = Arc::new(TpfSource::new("http://m1.example/", Box::new(NoFragments)));
    members[1].capability = Capability::tpf();
    let got = partial("SELECT ?s { ?s <urn:p> ?o }", &members, None);
    assert_eq!(lines(&got.answer.unwrap()), ["s <urn:s>"]);
    assert_eq!(got.outcomes[0], Outcome::Answered);
    assert!(matches!(&got.outcomes[1], Outcome::Failed(e) if e.to_string().contains("down")));
}

/// The steps as text, with their requests.
fn story(explanation: &Explanation, members: &[Member]) -> String {
    fn here(operation: &Operation) -> String {
        match operation {
            Operation::Step(i) => (i + 1).to_string(),
            Operation::Operator(name, parts) => {
                let parts: Vec<String> = parts.iter().map(here).collect();
                format!("{name} [{}]", parts.join(", "))
            }
        }
    }
    let mut text = String::new();
    for (i, step) in explanation.steps.iter().enumerate() {
        text += &format!("{}.", i + 1);
        text += if step.repeated { " again and again" } else { "" };
        for v in &step.values {
            text += &format!(" ?{v}");
        }
        if let Action::Here(operation) = &step.action {
            text += &format!(" {}", here(operation));
        }
        text += "\n";
        for (member, request) in requests(step, members) {
            text += &format!("   m{member} {request}\n");
        }
    }
    text
}

fn requests(step: &Step, members: &[Member]) -> Vec<(usize, String)> {
    let caps: Vec<Capability> = members.iter().map(|m| m.capability.clone()).collect();
    match &step.action {
        // Without triples for one of the patterns, there is no solution.
        Action::Join { .. } if step.patterns.iter().any(|p| p.members.is_empty()) => vec![],
        Action::Join { select, selection } => {
            let requests = select.requests(selection, &caps).unwrap().into_iter();
            requests.map(|r| (r.group.source, r.pushed.sub.sparql)).collect()
        }
        Action::Ask { members, query } => members.iter().map(|m| (*m, query.clone())).collect(),
        _ => vec![],
    }
}

/// The shapes of all requests in the explanation of the query.
fn explained(
    query: &str,
    members: &[Member],
    fetcher: &dyn Fetcher,
    context: &str,
) -> BTreeSet<String> {
    let federation = Federation::new(members).probing(fetcher, PatternProbeConfig::default());
    let explanation = federation.explain(query);
    let explanation = explanation.unwrap_or_else(|e| panic!("{context} {query}: {e}"));
    // A step reads the solutions of steps before it, and each is read once.
    fn read(operation: &Operation, into: &mut Vec<usize>) {
        match operation {
            Operation::Step(i) => into.push(*i),
            Operation::Operator(_, parts) => parts.iter().for_each(|part| read(part, into)),
        }
    }
    let mut seen = BTreeSet::new();
    for (i, step) in explanation.steps.iter().enumerate() {
        let mut used = Vec::new();
        if let Action::Here(operation) = &step.action {
            read(operation, &mut used);
        }
        for p in &step.patterns {
            let pattern = p.pattern.replace("<?", "<urn:");
            let size = QuerySize::of(&format!("ASK {{ {pattern} }}"));
            assert_eq!(size.map(|s| s.patterns), Ok(1), "{context} {}", p.pattern);
        }
        let story = || story(&explanation, members);
        assert!(used.iter().all(|u| *u < i && seen.insert(*u)), "{context} {query}\n{}", story());
    }
    let requests = explanation.steps.iter().flat_map(|step| requests(step, members));
    requests.map(|(i, q)| shape(&format!("# {}\n{q}", members[i].url))).collect()
}

/// A request without what depends on the data or on chance: the values that it is for, names of
/// graphs, and names of variables that are not in the query.
fn shape(request: &str) -> String {
    let mut text = request.to_owned();
    for (from, to) in [("VALUES", "}"), ("GRAPH <", ">")] {
        let mut parts = text.split(from);
        let mut rest = parts.next().unwrap().to_owned();
        for part in parts {
            rest += part.split_once(to).unwrap().1;
        }
        text = rest;
    }
    let made_up = |word: &&str| {
        let hex = word.len() > 20 && word.chars().all(|c| c.is_ascii_hexdigit());
        hex || ["value", "middle"].iter().any(|start| word.starts_with(start))
    };
    let words = text.split(|c: char| !c.is_alphanumeric());
    let names: BTreeSet<String> = words.filter(made_up).map(str::to_owned).collect();
    for name in names {
        text = text.replace(&name, "made-up");
    }
    text.replace([' ', '.'], "")
}

/// The explanation of queries over three endpoints, without a request.
#[test]
fn an_explanation_has_the_steps_and_requests() {
    let data = parts([
        &[
            "<urn:ann> <urn:knows> <urn:bob>",
            "<urn:ann> <urn:age> \"30\"",
            "<urn:ann> <urn:mail> \"a\"",
        ],
        &[
            "<urn:bob> <urn:knows> <urn:cat>",
            "<urn:bob> <urn:age> \"40\"",
            "<urn:cat> <urn:likes> <urn:ann>",
        ],
    ]);
    let (endpoints, members) = federation(&data, true);
    for (query, steps) in [
        (
            "SELECT ?o ?m { ?s :knows ?o . ?o :age ?a FILTER(?a > \"35\") OPTIONAL \
             { ?s :mail ?m } } ORDER BY ?a LIMIT 2",
            r#"
1.
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m0 SELECT ?o ?a WHERE { ?o <urn:age> ?a FILTER((?a > "35")) }
   m1 SELECT ?o ?a WHERE { ?o <urn:age> ?a FILTER((?a > "35")) }
2. ?s
   m0 SELECT ?s ?m WHERE { VALUES ?s { … } ?s <urn:mail> ?m . }
3. LIMIT 2 [SELECT ?o ?m [ORDER BY ASC(?a) [OPTIONAL [1, 2]]]]
"#,
        ),
        (
            "SELECT ?s (COUNT(?o) AS ?n) { ?s :knows ?o MINUS { ?o :likes ?s } } \
             GROUP BY ?s",
            r#"
1.
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
2. ?s ?o
   m1 SELECT ?o ?s WHERE { VALUES (?s ?o) { … } ?o <urn:likes> ?s . }
3. SELECT ?s ?n [BIND (?value1 AS ?n) [GROUP BY ?s: (COUNT(?o) AS ?value1) [MINUS [1, 2]]]]
"#,
        ),
        (
            "SELECT * { :ann (:knows/:likes?)+ ?o }",
            r#"
1. again and again ?s
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
2. ?s
   m1 SELECT ?s ?o WHERE { VALUES ?s { … } ?s <urn:likes> ?o . }
3. Follow the path <urn:ann> ((<urn:knows> / (<urn:likes>)?))+ ?o . [1, 2]
"#,
        ),
        (
            "SELECT * { GRAPH ?g { ?s :knows ?o { SELECT (COUNT(*) AS ?n) { ?x \
             :age ?y } } } }",
            r#"
1.
   m0 SELECT DISTINCT ?graph WHERE { GRAPH ?graph { ?s <urn:knows> ?o } }
   m1 SELECT DISTINCT ?graph WHERE { GRAPH ?graph { ?s <urn:knows> ?o } }
2. DISTINCT [SELECT ?graph [1]]
3.
   m0 SELECT ?x ?y WHERE { GRAPH <?graph> { ?x <urn:age> ?y } }
   m1 SELECT ?x ?y WHERE { GRAPH <?graph> { ?x <urn:age> ?y } }
4. SELECT ?n [BIND (?value1 AS ?n) [All in one group: (COUNT(*) AS ?value1) [3]]]
5.
   m0 SELECT ?s ?o WHERE { GRAPH <?graph> { ?s <urn:knows> ?o } }
   m1 SELECT ?s ?o WHERE { GRAPH <?graph> { ?s <urn:knows> ?o } }
6. Join [4, 5]
7. The solutions of each graph ?g [2, 6]
"#,
        ),
        (
            "SELECT * { ?s :age ?a FILTER NOT EXISTS { ?s :knows/:likes ?o } }",
            r#"
1.
   m0 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
   m1 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
2. ?s
   m1 SELECT ?__middle0 ?o WHERE { ?__middle0 <urn:likes> ?o }
   m0 SELECT ?s ?__middle0 WHERE { ?s <urn:knows> ?__middle0 }
   m1 SELECT ?s ?__middle0 WHERE { ?s <urn:knows> ?__middle0 }
3. SELECT ?a ?s [FILTER (NOT EXISTS { ?s <urn:knows> ?__middle0 .?__middle0 <urn:likes> ?o . }) [1, 2]]
"#,
        ),
        (
            "SELECT * { ?s :knows ?o . ?o :nothing ?x OPTIONAL { ?s :mail ?m } }",
            r#"
1.
"#,
        ),
        (
            "DESCRIBE :ann ?s { ?s :mail ?m }",
            r#"
1.
   m0 SELECT DISTINCT (<urn:ann> AS ?value1) ?s WHERE { ?s <urn:mail> ?m . }
2. ?s
   m0 SELECT ?s ?p ?o WHERE { ?s ?p ?o }
   m1 SELECT ?s ?p ?o WHERE { ?s ?p ?o }
3. DESCRIBE: the triples about these nodes [1, 2]
"#,
        ),
    ] {
        let query = format!("PREFIX : <urn:> {query}");
        let explanation = Federation::new(&members).explain(&query).unwrap();
        assert_eq!(story(&explanation, &members).trim(), steps.trim(), "{query}");
    }
    let query = "SELECT * { { ?s <urn:mail> ?m } UNION { ?s <urn:no> ?m, \"a\"@en } }";
    let explanation = Federation::new(&members).explain(query).unwrap();
    let patterns = explanation.steps[0].patterns.iter();
    let patterns: Vec<_> = patterns.map(|p| (p.pattern.as_str(), p.members.len())).collect();
    let expected = [("?s <urn:mail> ?m", 1), ("?s <urn:no> ?m", 0), ("?s <urn:no> \"a\"@en", 0)];
    assert_eq!(patterns, expected);
    assert!(endpoints.sent.lock().unwrap().is_empty());
}

/// What each step of a query needs of the steps before it. The query sends just these requests.
#[test]
fn an_explanation_has_what_is_sent() {
    let data = parts([
        &[
            "<urn:ann> <urn:knows> <urn:bob>",
            "<urn:ann> <urn:age> \"30\"",
            "<urn:ann> <urn:mail> \"a\"",
        ],
        &[
            "<urn:bob> <urn:knows> <urn:cat>",
            "<urn:bob> <urn:age> \"40\"",
            "<urn:cat> <urn:likes> <urn:ann>",
        ],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    for (query, requests, steps) in [
        (
            "SELECT * { ?s :knows ?o OPTIONAL { ?s :mail ?m } } ORDER BY ?m ?s LIMIT 2 OFFSET 1",
            3,
            r#"
1.
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
2. ?s
   m0 SELECT ?s ?m WHERE { VALUES ?s { … } ?s <urn:mail> ?m . }
3. LIMIT 2 OFFSET 1 [SELECT ?m ?o ?s [ORDER BY ASC(?m) ASC(?s) [OPTIONAL [1, 2]]]]
"#,
        ),
        (
            "SELECT * { ?s :none+ ?o OPTIONAL { ?s :age ?a } }",
            0,
            r#"
1.
2. Follow the path ?s (<urn:none>)+ ?o . [1]
"#,
        ),
        (
            "SELECT * { { ?s :mail ?o } UNION { :ann (:knows/:likes?)+ ?o } }",
            9,
            r#"
1.
   m0 SELECT ?s ?o WHERE { ?s <urn:mail> ?o . }
2. again and again ?s
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
3. ?s
   m1 SELECT ?s ?o WHERE { VALUES ?s { … } ?s <urn:likes> ?o . }
4. Follow the path <urn:ann> ((<urn:knows> / (<urn:likes>)?))+ ?o . [2, 3]
5. SELECT ?o ?s [UNION [1, 4]]
"#,
        ),
        (
            "SELECT * { ?s :knows ?o OPTIONAL { ?s :mail ?m } MINUS { ?s :age ?a OPTIONAL { ?s \
             :likes ?x } } }",
            6,
            r#"
1.
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
2. ?s
   m0 SELECT ?s ?m WHERE { VALUES ?s { … } ?s <urn:mail> ?m . }
3. OPTIONAL [1, 2]
4. ?s
   m0 SELECT DISTINCT ?s WHERE { ?s <urn:age> ?a }
   m1 SELECT DISTINCT ?s WHERE { ?s <urn:age> ?a }
5. DISTINCT [SELECT ?s [4]]
6. ?s
   m1 SELECT DISTINCT ?s WHERE { VALUES ?s { … } ?s <urn:likes> ?x . }
7. SELECT ?m ?o ?s [MINUS [3, OPTIONAL [5, 6]]]
"#,
        ),
        (
            "SELECT * { VALUES ?s {} ?s :age ?a }",
            0,
            r#"
1. VALUES ( ?s ) {  } []
"#,
        ),
        (
            "SELECT * { { SELECT ?s (COUNT(*) AS ?n) { ?s :none ?o } GROUP BY ?s } ?s :age ?a }",
            0,
            r#"
1.
2. SELECT ?s ?n [BIND (?value1 AS ?n) [GROUP BY ?s: (COUNT(*) AS ?value1) [1]]]
"#,
        ),
        (
            "SELECT * { { SELECT (COUNT(*) AS ?n) { ?s :none ?o } } ?s :age ?a }",
            2,
            r#"
1.
2. SELECT ?n [BIND (?value1 AS ?n) [All in one group: (COUNT(*) AS ?value1) [1]]]
3.
   m0 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
   m1 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
4. Join [2, 3]
"#,
        ),
        (
            "SELECT * { ?s :mail ?m { ?s :likes ?x } UNION { ?y :likes ?x } }",
            3,
            r#"
1.
   m0 SELECT ?s ?m WHERE { ?s <urn:mail> ?m . }
2. ?s
   m1 SELECT ?s ?x WHERE { VALUES ?s { … } ?s <urn:likes> ?x . }
3.
   m1 SELECT ?y ?x WHERE { ?y <urn:likes> ?x . }
4. UNION [2, 3]
5. Join [1, 4]
"#,
        ),
        (
            "SELECT * { ?s :mail ?m { ?s :likes ?x } UNION { ?x :likes ?s } }",
            2,
            r#"
1.
   m0 SELECT ?s ?m WHERE { ?s <urn:mail> ?m . }
2. ?s
   m1 SELECT ?s ?x WHERE { { VALUES ?s { … } ?s <urn:likes> ?x . } UNION { VALUES ?s { … } ?x <urn:likes> ?s . } }
3. Join [1, 2]
"#,
        ),
        (
            "SELECT * { ?s :mail ?m VALUES ?m { \"a\" } }",
            1,
            r#"
1.
   m0 SELECT ?m ?s WHERE { ?s <urn:mail> ?m . VALUES ( ?m ) { ( "a" )  } }
"#,
        ),
        (
            "SELECT * { ?s :knows ?o MINUS { ?x :likes ?y } }",
            2,
            r#"
1.
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
"#,
        ),
        (
            "SELECT * { ?s :mail+ ?m . ?s (:knows|:age)+ ?o . ?x :likes+ ?y }",
            14,
            r#"
1.
   m0 SELECT ?s ?m WHERE { ?s (<urn:mail>)+ ?m . }
2. again and again ?s
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
3. again and again ?s
   m0 SELECT ?s ?o WHERE { ?s <urn:age> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:age> ?o }
4. Follow the path ?s ((<urn:knows> | <urn:age>))+ ?o . [2, 3]
5. Join [1, 4]
6.
   m1 SELECT ?x ?y WHERE { ?x (<urn:likes>)+ ?y . }
7. Join [5, 6]
"#,
        ),
        (
            "SELECT * { { ?s :knows ?o FILTER(?o != :x) } { ?o :age ?a } ?s :mail+ ?m }",
            5,
            r#"
1.
   m0 SELECT ?s ?m WHERE { ?s (<urn:mail>)+ ?m . }
2. ?s
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o FILTER(!((?o = <urn:x>))) }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o FILTER(!((?o = <urn:x>))) }
   m0 SELECT ?o ?a WHERE { ?o <urn:age> ?a FILTER(!((?o = <urn:x>))) }
   m1 SELECT ?o ?a WHERE { ?o <urn:age> ?a FILTER(!((?o = <urn:x>))) }
3. Join [1, 2]
"#,
        ),
        (
            "SELECT * { ?s :mail+ ?m . ?s :mail/:mail? ?x . ?s :knows+ ?o }",
            7,
            r#"
1.
   m0 SELECT ?s ?m ?__middle0 WHERE { ?s (<urn:mail>)+ ?m . ?s <urn:mail> ?__middle0 . }
2. ?s
   m0 SELECT ?s ?o WHERE { VALUES ?s { … } ?s <urn:mail> ?o . }
3. Follow the path ?__middle0 (<urn:mail>)? ?x . [2]
4. SELECT ?s ?m ?x [Join [1, 3]]
5. again and again ?s
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
6. Follow the path ?s (<urn:knows>)+ ?o . [5]
7. Join [4, 6]
"#,
        ),
        (
            "SELECT * { ?s (:knows|:likes)+ ?o }",
            2,
            r#"
1. ?p
   m0 SELECT ?s ?p ?o WHERE { ?s ?p ?o }
   m1 SELECT ?s ?p ?o WHERE { ?s ?p ?o }
2. Follow the path ?s ((<urn:knows> | <urn:likes>))+ ?o . [1]
"#,
        ),
        (
            "SELECT * { ?s (:knows|!:age)+ ?o }",
            2,
            r#"
1.
   m0 SELECT ?s ?p ?o WHERE { ?s ?p ?o FILTER(((?p IN (<urn:knows>)) || !((?p IN (<urn:age>))))) }
   m1 SELECT ?s ?p ?o WHERE { ?s ?p ?o FILTER(((?p IN (<urn:knows>)) || !((?p IN (<urn:age>))))) }
2. Follow the path ?s ((<urn:knows> | !(<urn:age>)))+ ?o . [1]
"#,
        ),
        (
            "SELECT * { :ann !:age ?o }",
            2,
            r#"
1. ?s
   m0 SELECT ?s ?p ?o WHERE { ?s ?p ?o FILTER(!((?p IN (<urn:age>)))) }
   m1 SELECT ?s ?p ?o WHERE { ?s ?p ?o FILTER(!((?p IN (<urn:age>)))) }
2. Follow the path <urn:ann> !(<urn:age>) ?o . [1]
"#,
        ),
        (
            "SELECT * { ?s :age ?a FILTER EXISTS { ?s :knows* ?o } }",
            6,
            r#"
1.
   m0 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
   m1 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
2. again and again ?s
   m0 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
   m1 SELECT ?s ?o WHERE { ?s <urn:knows> ?o }
3. SELECT ?a ?s [FILTER (EXISTS { ?s (<urn:knows>)* ?o . }) [1, 2]]
"#,
        ),
        (
            "SELECT * { ?x :likes ?s SERVICE <http://m0.example/sparql> { ?s :mail ?m } }",
            2,
            r#"
1.
   m1 SELECT ?x ?s WHERE { ?x <urn:likes> ?s . }
2. ?s
   m0 SELECT ?s ?m WHERE { VALUES ?s { … } ?s <urn:mail> ?m . }
3. Join [1, 2]
"#,
        ),
        (
            "SELECT * { ?s :age ?a OPTIONAL { ?s :mail ?m } FILTER(?m = \"a\" || EXISTS { ?s \
             :likes ?x }) }",
            4,
            r#"
1.
   m0 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
   m1 SELECT ?s ?a WHERE { ?s <urn:age> ?a }
2. ?s
   m0 SELECT ?s ?m WHERE { VALUES ?s { … } ?s <urn:mail> ?m . }
3. OPTIONAL [1, 2]
4. ?s
   m1 SELECT ?s ?x WHERE { VALUES ?s { … } ?s <urn:likes> ?x . }
5. SELECT ?a ?m ?s [FILTER (((?m = "a") || EXISTS { ?s <urn:likes> ?x . })) [3, 4]]
"#,
        ),
    ] {
        let query = format!("PREFIX : <urn:> {query}");
        let (endpoints, members) = federation(&data, true);
        let explanation = Federation::new(&members).explain(&query).unwrap();
        assert_eq!(story(&explanation, &members).trim(), steps.trim(), "{query}");
        let got = Federation::new(&members).query(&query).unwrap();
        let want = with_local_services(&services(&data), || expected(&merged, &query));
        assert_eq!(lines(&got), lines(&want), "{query}");
        let known = explained(&query, &members, &endpoints, "");
        let sent = endpoints.sent.lock().unwrap();
        assert_eq!(sent.len(), requests, "{query}: {sent:#?}");
        assert!(sent.iter().all(|request| known.contains(&shape(request))), "{query}: {sent:#?}");
    }
}

/// Each step says which variables it has values for, and how much data the statistics promise.
#[test]
fn an_explanation_has_variables_and_estimates() {
    let data = parts([&["<urn:a> <urn:p> <urn:b>", "<urn:b> <urn:p> <urn:c>", "<urn:a> <urn:q> <urn:b>"]]);
    let (_, mut members) = federation(&data, true);
    let explain = |members: &[Member], query: &str| Federation::new(members).explain(query).unwrap();
    let vars = |query: &str| -> Vec<Vec<String>> {
        explain(&members, query).steps.into_iter().map(|step| step.vars).collect()
    };
    // The blank node has no name in the query. A SELECT is no step of its own.
    let query = "SELECT * { ?s <urn:p> [] ; <urn:q> ?o . ?o <urn:p> ?x FILTER(?x > ?s) }";
    assert_eq!(vars(query), [["o", "s", "x"]]);
    assert_eq!(vars("SELECT ?x { ?s <urn:p> ?o BIND(?o AS ?x) }"), [["x"]]);
    // Two members have a part each. The variable that joins them is not in the solutions.
    let two = parts([&["<urn:a> <urn:p> <urn:b>"], &["<urn:b> <urn:q> <urn:c>"]]);
    let (_, two) = federation(&two, true);
    let query = "SELECT ?x ?s { ?s <urn:p> ?o . ?o <urn:q> ?x }";
    assert_eq!(explain(&two, query).steps[0].vars, ["x", "s"]);
    let query = "SELECT * { ?s <urn:p> [ <urn:q> ?x ] }";
    assert_eq!(explain(&two, query).steps[0].vars, ["s", "x"]);
    // A part without solutions has variables too.
    let query = "SELECT * { { ?s <urn:none> ?n } UNION { ?s <urn:p> ?o . ?o <urn:q> ?x } }";
    let last = explain(&two, query).steps.pop().unwrap().vars;
    assert_eq!(last.into_iter().collect::<BTreeSet<_>>().len(), 4);
    let estimate = |members: &[Member], query: &str| -> Vec<Option<f64>> {
        let steps = explain(members, query).steps;
        steps[0].patterns.iter().map(|p| p.members[0].1).collect()
    };
    let query = "SELECT * { ?s ?p ?o . ?s <urn:p> ?x . ?s <urn:q> <urn:b> }";
    assert_eq!(estimate(&members, query), [Some(3.0), Some(2.0), Some(1.0)]);
    // Without the number of all triples, only a part of these is known.
    let predicate = PredPartition {
        predicate: "urn:p".into(),
        triples: 2,
        distinct_subjects: 2,
        distinct_objects: 2,
    };
    let id = SourceId::new(&members[0].url);
    members[0].descriptor = Some(SourceDescriptor::builder(id).predicate(predicate).build());
    let query = "SELECT * { ?s ?p ?o . ?s <urn:p> ?x }";
    assert_eq!(estimate(&members, query), [None, Some(2.0)]);
    members[0].descriptor = None;
    assert_eq!(estimate(&members, query), [None, None]);
}

/// A SERVICE that fails, one that can't be sent, and one with known values.
#[test]
fn services_of_members() {
    let mut data = parts([
        &["<urn:a> <urn:p> <urn:b>", "<urn:c> <urn:p> <urn:d>"],
        &["<urn:b> <urn:q> <urn:x>", "<urn:d> <urn:q> <urn:y>"],
    ]);
    let query = "SELECT * { ?s <urn:p> ?o SERVICE <http://m1.example/sparql> { ?o ?q ?x } }";
    let silent = query.replace("SERVICE", "SERVICE SILENT");
    let (endpoints, mut members) = federation(&data, true);
    let got = solutions(Federation::new(&members).query(&silent));
    assert_eq!(got.rows.len(), 2);
    let sent = endpoints.sent.lock().unwrap().clone();
    assert!(sent.iter().any(|r| r.contains("m1.") && r.contains("VALUES ?o")), "{sent:#?}");
    break_after(&mut members[1], 0, down);
    let error = Federation::new(&members).query(query).unwrap_err();
    assert_eq!(error, QueryError::Source(FedError::Transport("down".into())));
    // Then the SERVICE has one solution without values.
    let got = solutions(Federation::new(&members).query(&silent));
    let names = |row: &Vec<Option<oxrdf::Term>>| row.iter().flatten().count();
    assert_eq!(got.rows.iter().map(names).collect::<Vec<_>>(), [2, 2]);

    let unsupported = |members: &[Member], query: &str| match Federation::new(members).query(query) {
        Err(QueryError::Unsupported(what)) => what,
        other => panic!("{query}: {other:?}"),
    };
    let (_, mut members) = federation(&data, true);
    let escape = query.replace("?q ?x", "?q '\\\\u0041'");
    assert!(unsupported(&members, &escape).contains("this SERVICE"));
    serve_fragments(&mut members[1], &mut data[1]);
    assert!(unsupported(&members, query).contains("this SERVICE"));
    // Such a server can't be asked whether something is in its data.
    let query = "SELECT * { VALUES ?s { <urn:a> <urn:none> } ?s <urn:p>* ?o }";
    assert!(unsupported(&members, query).contains("a path of length zero"));
}

/// Two endpoints say something about the same resource, and one statement is at both.
#[test]
fn statements_count_once() {
    let data = parts([
        &["<urn:r> <urn:says> <<( <urn:a> <urn:b> 1 )>>", "<urn:r> <urn:says> <<( <urn:a> <urn:b> 2 )>>"],
        &["<urn:r> <urn:says> <<( <urn:a> <urn:b> 1 )>>", "<urn:r> <urn:says> <<( <urn:a> <urn:b> 3 )>>"],
    ]);
    let number = "\"^^<http://www.w3.org/2001/XMLSchema#integer> )>>";
    let quote = |t: &String| t.replace("<urn:b> ", "<urn:b> \"").replace(" )>>", number);
    let data: Vec<BTreeSet<String>> =
        data.iter().map(|part| part.iter().map(quote).collect()).collect();
    for (query, solutions_, rows) in [
        ("SELECT ?r { ?r <urn:says> <<( ?a ?b ?c )>> }", 3, 4),
        ("SELECT DISTINCT ?r { ?r <urn:says> <<( ?a ?b ?c )>> }", 1, 2),
        ("SELECT (SUM(?c) AS ?n) { ?r <urn:says> <<( ?a ?b ?c )>> }", 1, 4),
    ] {
        let (endpoints, members) = federation(&data, true);
        let got = solutions(Federation::new(&members).query(query));
        assert_eq!(got.rows.len(), solutions_, "{query}");
        assert_eq!(endpoints.rows.load(Ordering::Relaxed), rows, "{query}");
        let merged = graph(&data.iter().flatten().cloned().collect());
        assert_same(query, &merged, &got);
    }
}

/// These joins need no triples but those that the query mentions.
#[test]
fn blank_nodes_need_few_requests() {
    let chain = |home: usize| -> BTreeSet<String> {
        let next = (0..7).map(|i| format!("_:n{home}_{i} <urn:p> _:n{home}_{}", i + 1));
        let label = |i| format!("_:n{home}_{i} <urn:q> \"{i}\"");
        next.chain((0..8).map(label)).collect()
    };
    let chains = [chain(0), chain(1)];
    let only = parts([
        &["<urn:s> <urn:p> _:a", "_:a <urn:q> <urn:x>", "<urn:t> <urn:p> <urn:a>"],
        &["<urn:t> <urn:p> <urn:b>", "<urn:u> <urn:r> <urn:a>"],
    ]);
    let path = |n: usize| {
        let steps: Vec<String> = (0..n).map(|i| format!("?n{i} <urn:p> ?n{}", i + 1)).collect();
        format!("SELECT * {{ {} }}", steps.join(" . "))
    };
    let branches: Vec<String> = (0..8)
        .map(|i| format!("{{ ?s <urn:p> ?o OPTIONAL {{ ?s <urn:q> ?x{i} }} }}"))
        .collect();
    let union = format!("SELECT * {{ {} }}", branches.join(" UNION "));
    for (query, data, requests, fetched) in [
        // Six nodes are joined.
        (path(7), &chains[..], 200, false),
        (path(8), &chains[..], 200, true),
        // Each branch is divided on its own.
        (union, &chains[..], 40, false),
        // The first endpoint has the triples of its own node, and the second has none.
        ("SELECT * { ?s <urn:p> ?o OPTIONAL { ?o <urn:q> ?x } }".into(), &only[..], 9, false),
        ("SELECT * { ?s <urn:p> ?o OPTIONAL { ?x <urn:r> ?o } }".into(), &only[..], 3, false),
        // No predicate is a blank node.
        ("SELECT * { ?s ?p ?o . ?p <urn:q> ?x . ?o <urn:q> ?y }".into(), &only[..], 9, false),
    ] {
        let merged = graph(&data.iter().flatten().cloned().collect());
        let (endpoints, members) = federation(data, true);
        let got = Federation::new(&members).query(&query).unwrap_or_else(|e| panic!("{query}: {e}"));
        check(&got, &merged, &query, true, "");
        let sent = endpoints.sent.lock().unwrap();
        let all = |request: &String| request.contains("(isBLANK(?s) || isBLANK(?o))");
        assert_eq!(sent.iter().any(all), fetched, "{query}: {sent:#?}");
        assert!(sent.len() <= requests, "{query}: {} requests", sent.len());
    }
}

/// A path of length zero starts at a node of the graph. These values come from another one.
#[test]
fn paths_from_nodes_of_another_graph() {
    let data = parts([
        &[
            "<urn:s> <urn:p> _:b", "_:b <urn:q> <urn:x> <urn:g>",
            "<urn:t> <urn:p> _:c", "_:c <urn:q> <urn:x> <urn:h>",
            "<urn:t> <urn:p> <urn:y>", "<urn:x> <urn:p> <urn:x>",
        ],
        &["<urn:u> <urn:p> _:d", "<urn:u> <urn:p> <urn:x>", "<urn:y> <urn:q> <urn:z> <urn:h>"],
    ]);
    let merged = graph(&data.iter().flatten().cloned().collect());
    for query in [
        "SELECT * { ?s <urn:p> ?b GRAPH <urn:g> { ?b <urn:none>* ?y } }",
        "SELECT * { ?s <urn:p> ?b GRAPH ?g { ?b <urn:none>* ?y } }",
        "SELECT * { ?s <urn:p> ?b FILTER EXISTS { GRAPH <urn:g> { ?b <urn:none>* ?y } } }",
        "SELECT * { ?s <urn:p> ?b FILTER EXISTS { GRAPH <urn:h> { ?b <urn:q>* ?y } } }",
        "SELECT * { ?s <urn:p> ?b FILTER NOT EXISTS { GRAPH <urn:h> { ?b <urn:q>* ?y } } }",
        "SELECT * { ?s <urn:p> ?b FILTER EXISTS { ?b <urn:none>* ?y } }",
        "SELECT * { ?s <urn:p> ?b FILTER EXISTS { ?b <urn:p>* ?y } }",
        "SELECT * { VALUES ?b { <urn:x> <urn:z> } FILTER EXISTS { ?b <urn:p>* ?y } }",
        "SELECT * { VALUES ?b { <urn:x> <urn:z> } FILTER EXISTS { ?y <urn:p>* ?b } }",
    ] {
        for described in [false, true] {
            let (_, members) = federation(&data, described);
            let got = Federation::new(&members).query(query);
            let got = got.unwrap_or_else(|e| panic!("{query}: {e}"));
            assert!(!lines(&got).is_empty(), "{query}");
            assert_eq!(lines(&got), lines(&expected(&merged, query)), "{query}");
        }
    }
}

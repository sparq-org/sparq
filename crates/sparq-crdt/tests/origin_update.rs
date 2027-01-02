//! `OriginEvaluator` against the engine it is built on, against itself after a
//! rebuild, and against its peers.

use oxrdf::dataset::CanonicalizationAlgorithm;
use oxrdf::{BlankNode, Dataset, GraphName, NamedOrBlankNode, Quad, Term};
use sparq_core::Graph;
use sparq_crdt::{
    Admission, AppendOutcome, CausalSummary, CrdtError, DatasetId, DatasetState, DeltaEnvelope,
    EnvelopeId, EvaluationContext, Limits, LocalDelta, OriginEvaluator, QueryView, ReplicaId,
    SkolemBase, UpdateError,
};
use sparq_engine::{query, update_in_place, QueryBudget};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use tempfile::TempDir;

const BASE: &str = "https://ex.test/genid/";
const PREFIX: &str = "PREFIX : <http://e/> ";

fn open(dir: &TempDir, id: u8) -> OriginEvaluator {
    OriginEvaluator::open(
        dir.path(),
        ReplicaId::new([id]).unwrap(),
        Admission::new(DatasetId::new("https://ex.test/d").unwrap(), 0),
        Limits::default(),
        SkolemBase::new(BASE).unwrap(),
    )
    .unwrap()
}

fn try_update(
    origin: &mut OriginEvaluator,
    request: &str,
    key: Option<&str>,
) -> Result<Option<DeltaEnvelope>, UpdateError> {
    origin.update(
        &format!("{PREFIX}{request}"),
        key,
        &QueryBudget::unlimited(),
    )
}

fn update(origin: &mut OriginEvaluator, request: &str) -> DeltaEnvelope {
    try_update(origin, request, None)
        .unwrap_or_else(|e| panic!("{request}: {e}"))
        .unwrap_or_else(|| panic!("{request}: no effect"))
}

/// Every quad of `graph`, read through the query engine.
fn quads(graph: &Graph) -> BTreeSet<String> {
    let all = "SELECT ?s ?p ?o ?g { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }";
    let result = query(graph, all).unwrap();
    let line = |row: &[Option<Term>]| {
        let terms: Vec<String> = row.iter().flatten().map(Term::to_string).collect();
        format!("{} .", terms.join(" "))
    };
    result.rows.iter().map(|row| line(row)).collect()
}

/// The dataset up to the choice of blank nodes, counting skolem IRIs as such.
fn canonical(graph: &Graph) -> Dataset {
    let unskolem = |term: Term| match term {
        Term::NamedNode(iri) if iri.as_str().starts_with(BASE) => {
            let label: String = iri.as_str()[BASE.len()..]
                .bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            Term::from(BlankNode::new(format!("sk{label}")).unwrap())
        }
        other => other,
    };
    let node = |term| match unskolem(term) {
        Term::NamedNode(iri) => NamedOrBlankNode::from(iri),
        Term::BlankNode(node) => node.into(),
        other => panic!("{other} is not a node"),
    };
    let text: String = quads(graph).into_iter().map(|line| line + "\n").collect();
    let mut dataset = Dataset::new();
    for quad in oxttl::NQuadsParser::new().for_slice(text.as_bytes()) {
        let quad = quad.unwrap();
        let graph_name = match quad.graph_name {
            GraphName::NamedNode(name) => node(name.into()).into(),
            other => other,
        };
        dataset.insert(&Quad::new(
            node(quad.subject.into()),
            quad.predicate,
            unskolem(quad.object),
            graph_name,
        ));
    }
    dataset.canonicalize(CanonicalizationAlgorithm::Unstable);
    dataset
}

/// The query view shows exactly the visible quads and no empty graph.
fn assert_view_matches_state(origin: &OriginEvaluator) {
    let visible: BTreeSet<String> = origin
        .replica()
        .state()
        .quads()
        .map(|quad| quad.as_str().to_owned())
        .collect();
    assert_eq!(quads(origin.graph()), visible);
    let empty = origin
        .graph()
        .named()
        .iter()
        .filter(|(_, graph)| graph.is_empty());
    assert_eq!(empty.count(), 0);
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len() as u64) as usize]
    }

    fn data(&mut self, blank: bool) -> String {
        let (nodes, objects): (&[&str], &[&str]) = if blank {
            (
                &[":a", ":b", "_:x", "_:y"],
                &[
                    ":a",
                    "_:x",
                    "_:y",
                    "1",
                    "01",
                    "'t'@en-GB",
                    "\"q\\\"\\n\"",
                    "1.0",
                ],
            )
        } else {
            (&[":a", ":b", ":c"], &[":a", ":b", "1", "01", "'t'@en-gb"])
        };
        let mut out = String::new();
        for _ in 0..=self.below(3) {
            let predicate = self.pick(&[":p", ":q"]);
            let triple = format!("{} {predicate} {}", self.pick(nodes), self.pick(objects));
            out += &match self.pick(&["", ":g", ":h", ":a"]) {
                "" => format!("{triple} . "),
                graph => format!("GRAPH {graph} {{ {triple} }} "),
            };
        }
        out
    }

    fn operation(&mut self) -> String {
        match self.below(4) {
            0 => return format!("INSERT DATA {{ {} }}", self.data(true)),
            1 => return format!("DELETE DATA {{ {} }}", self.data(false)),
            _ => {}
        }
        let templates = [
            "?s ?p ?o",
            "?s :q _:n . _:n :p ?o",
            "GRAPH :g { ?s ?p ?o }",
            "GRAPH ?g { ?s ?p ?o }",
            "GRAPH ?s { ?s :p ?missing . ?s :q _:n }",
            ":c :q ?n",
        ];
        let mut deletes = vec!["?o :p ?s", "?s ?o ?o"];
        deletes.extend(templates.into_iter().filter(|t| !t.contains("_:")));
        let patterns = [
            "?s ?p ?o",
            "?s :p ?o OPTIONAL { ?s :q ?missing }",
            "GRAPH ?g { ?s ?p ?o }",
            "GRAPH :g { ?s ?p ?o } FILTER NOT EXISTS { ?s :q ?o }",
            "{ ?s ?p ?o } UNION { GRAPH :h { ?s ?p ?o } }",
            "?s :p/:q? ?o",
            "?s ?p ?o MINUS { :a ?p ?o }",
            "{ SELECT ?s (COUNT(*) AS ?n) { ?s ?p ?o } GROUP BY ?s } ?s ?p ?o",
            "?s ?p 1 BIND(BNODE() AS ?o)",
            "",
        ];
        let mut out = self.pick(&["", "", "", "WITH :g ", "WITH :h "]).to_owned();
        let kind = self.below(4);
        if kind != 0 {
            out += &format!("DELETE {{ {} }} ", self.pick(&deletes));
        }
        if kind != 1 {
            out += &format!("INSERT {{ {} }} ", self.pick(&templates));
        }
        out += self.pick(&[
            "",
            "",
            "USING :g ",
            "USING :g USING :h ",
            "USING NAMED :h ",
            "USING :a USING NAMED :g ",
        ]);
        out + &format!("WHERE {{ {} }}", self.pick(&patterns))
    }
}

#[test]
fn random_requests_match_the_engine_and_a_rebuild_and_converge() {
    for seed in 1..60u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let mut origins = [open(&dirs[0], 1), open(&dirs[1], 2)];
        // While they do not talk, each origin is an ordinary store.
        let mut stores = [Graph::new(), Graph::new()];
        let mut log: [Vec<DeltaEnvelope>; 2] = Default::default();
        for step in 0..12 {
            // SPARQL does not let two operations share a blank node label.
            let request: Vec<String> = (0..=rng.below(3))
                .map(|n| rng.operation().replace("_:", &format!("_:o{n}")))
                .collect();
            let request = request.join(" ; ");
            let which = step % 2;
            update_in_place(&mut stores[which], &format!("{PREFIX}{request}")).unwrap();
            let origin = &mut origins[which];
            let before = origin.replica().next_sequence().unwrap();
            let envelope = try_update(origin, &request, None).unwrap();
            let committed = origin.replica().next_sequence().unwrap() - before;
            assert_eq!(
                committed,
                u64::from(envelope.is_some()),
                "one envelope per request"
            );
            log[which].extend(envelope);
            assert_eq!(
                canonical(origin.graph()),
                canonical(&stores[which]),
                "seed {seed}: {request}"
            );
            assert_view_matches_state(origin);
        }
        // Now each gets what the other did, newest first.
        for (which, envelopes) in log.iter().enumerate() {
            let peer = &mut origins[1 - which];
            for envelope in envelopes.iter().rev() {
                peer.receive(&envelope.encode()).unwrap();
                assert_view_matches_state(peer);
            }
        }
        assert_eq!(
            origins[0].replica().state(),
            origins[1].replica().state(),
            "seed {seed}"
        );
        let state = origins[0].replica().state().clone();
        drop(origins);
        let reopened = open(&dirs[0], 1);
        assert_eq!(reopened.replica().state(), &state);
        assert_view_matches_state(&reopened);
    }
}

#[test]
fn ill_formed_instantiations_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, 1);
    update(&mut a, "INSERT DATA { :a :p 1 , :b }");
    let swapped = "INSERT { ?o :q ?s . :c ?o ?s . :e ?blank ?s . :f :q ?l , ?m . \
                   GRAPH ?o { :d :q ?s } } WHERE { ?s :p ?o BIND(BNODE() AS ?blank) \
                   BIND(STRDT('x', <http://www.w3.org/1999/02/22-rdf-syntax-ns#langString>) AS ?l) \
                   BIND(STRDT('x', <http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString>) AS ?m) }";
    let envelope = update(&mut a, swapped);
    let added: Vec<&str> = envelope
        .adds()
        .iter()
        .map(|add| add.quad.as_str())
        .collect();
    assert_eq!(
        added,
        [
            "<http://e/b> <http://e/q> <http://e/a> .",
            "<http://e/c> <http://e/b> <http://e/a> .",
            "<http://e/d> <http://e/q> <http://e/a> <http://e/b> .",
        ]
    );
}

#[test]
fn a_retry_returns_the_committed_envelope_also_after_restart_pruning_and_epochs() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, 1);
    let request = "INSERT { _:n :p ?o } WHERE { ?s :q ?o } ; INSERT DATA { :s :q 1 }";
    let first = try_update(&mut a, request, Some("k")).unwrap().unwrap();
    let state = a.replica().state().clone();
    let retry = |a: &mut OriginEvaluator| {
        assert_eq!(try_update(a, request, Some("k")).unwrap().unwrap(), first);
        assert_eq!(a.replica().state(), &state);
        assert!(matches!(
            try_update(a, "INSERT DATA { :s :q 2 }", Some("k")),
            Err(UpdateError::KeyReused)
        ));
    };
    retry(&mut a);
    let frontier = a.replica().frontier().clone();
    assert_eq!(a.checkpoint(&frontier).unwrap(), 1);
    retry(&mut a);
    drop(a);
    let mut a = open(&dir, 1);
    retry(&mut a);
    a.advance_epoch(4).unwrap();
    retry(&mut a);
    // Under another key it is another request, which now has a solution.
    let second = try_update(&mut a, request, Some("k2")).unwrap().unwrap();
    assert_eq!((first.adds().len(), second.adds().len()), (1, 2));
}

#[test]
fn a_request_without_effect_is_recorded_only_for_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, 1);
    for request in [
        "",
        "DELETE DATA { :a :b :c }",
        "INSERT { ?s ?p 1 } WHERE { ?s ?p ?o }",
    ] {
        assert_eq!(try_update(&mut a, request, None).unwrap(), None);
        assert!(a.replica().frontier().is_empty());
    }
    let envelope = try_update(&mut a, "DELETE DATA { :a :b :c }", Some("k"))
        .unwrap()
        .unwrap();
    assert!(envelope.adds().is_empty() && envelope.removes().is_empty());
    assert_eq!(envelope.sequence(), 1);
    // Inserting what is there already is not a no-op: it asserts it again.
    update(&mut a, "INSERT DATA { :a :b :c }");
    let again = update(&mut a, "INSERT DATA { :a :b :c }");
    assert_eq!((again.adds().len(), again.removes().len()), (1, 1));
}

#[test]
fn forgotten_keys_run_again_and_the_others_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, 1);
    let request = "INSERT DATA { [] :p 1 }";
    let envelopes =
        ["k3", "k1", "k2"].map(|key| try_update(&mut a, request, Some(key)).unwrap().unwrap());
    assert_eq!(a.retain_keys(|_, _| true).unwrap(), 0);
    assert_eq!(
        a.retain_keys(|key, sequence| key == "k3" || sequence == 3)
            .unwrap(),
        1
    );
    for reopened in [false, true] {
        if reopened {
            drop(a);
            a = open(&dir, 1);
        }
        for (key, committed) in [("k3", &envelopes[0]), ("k2", &envelopes[2])] {
            assert_eq!(
                &try_update(&mut a, request, Some(key)).unwrap().unwrap(),
                committed
            );
        }
    }
    let rerun = try_update(&mut a, request, Some("k1")).unwrap().unwrap();
    assert_eq!(rerun.sequence(), 4);
}

#[test]
fn iris_under_the_skolem_base_are_accepted_only_once_minted() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, 1);
    let minted = update(
        &mut a,
        "INSERT DATA { _:x :p _:x . GRAPH :g { :s :p _:y } }",
    );
    let sk: BTreeSet<&str> = minted
        .adds()
        .iter()
        .flat_map(|add| add.quad.as_str().split(' '))
        .filter(|term| term.contains(BASE))
        .collect();
    let sk: Vec<&str> = sk.into_iter().collect();
    let [x, y] = sk[..] else { panic!("{sk:?}") };
    let next = x.replace("/1/", "/2/");
    let unused = format!("{}/9>", x.rsplit_once('/').unwrap().0);
    let local = x
        .trim_start_matches(&format!("<{BASE}"))
        .trim_end_matches('>');
    let mine = format!("BIND(IRI(CONCAT('{BASE}', 'mine')) AS ?s)");
    let before = a.replica().state().clone();
    for request in [
        format!("INSERT DATA {{ <{BASE}mine> :p 1 }}"),
        format!("INSERT DATA {{ GRAPH {next} {{ :s :p 1 }} }}"),
        format!("INSERT DATA {{ :s {next} 1 }}"),
        format!("INSERT DATA {{ :s :p '1'^^{next} }}"),
        format!("DELETE DATA {{ {next} :p 1 }}"),
        format!("DELETE WHERE {{ ?s ?p {next} }}"),
        format!("INSERT {{ ?s :p 1 }} WHERE {{ VALUES ?s {{ {next} }} }}"),
        format!("INSERT {{ ?s :p 1 }} WHERE {{ {mine} }}"),
        format!("INSERT {{ :s ?s 1 }} WHERE {{ {mine} }}"),
        format!("INSERT {{ :s :p ?s }} WHERE {{ {mine} }}"),
        format!("INSERT {{ :s :p ?d }} WHERE {{ {mine} BIND(STRDT('1', ?s) AS ?d) }}"),
        format!("INSERT {{ GRAPH ?s {{ :s :p 1 }} }} WHERE {{ {mine} }}"),
        // An index that envelope never reached.
        format!("INSERT DATA {{ {unused} :p 1 }}"),
        // A request cannot foretell what it will mint.
        format!("INSERT DATA {{ :s :p 1 }} ; INSERT DATA {{ {next} :p 1 }}"),
    ] {
        let refused = try_update(&mut a, &request, None);
        assert!(
            matches!(refused, Err(UpdateError::Refused(_))),
            "{request}: {refused:?}"
        );
        assert_eq!(a.replica().state(), &before, "{request}");
        assert_view_matches_state(&a);
    }
    update(&mut a, &format!("INSERT DATA {{ {x} :q {y} }}"));
    update(
        &mut a,
        &format!("BASE <{BASE}> INSERT DATA {{ <{local}> :q 2 }}"),
    );
    let computed = format!("BIND(IRI(CONCAT('{BASE}', '{local}')) AS ?s)");
    update(
        &mut a,
        &format!("INSERT {{ ?s :r 3 }} WHERE {{ {computed} }}"),
    );
    // Replacing all of a node's quads, in one request and in two.
    update(
        &mut a,
        &format!("DELETE WHERE {{ {x} ?p ?o }} ; INSERT DATA {{ {x} :p 4 }}"),
    );
    update(&mut a, &format!("DELETE WHERE {{ {x} ?p ?o }}"));
    drop(a);
    let mut a = open(&dir, 1);
    update(&mut a, &format!("INSERT DATA {{ {x} :p 5 }}"));
    // Within one request, a variable passes a minted node on.
    update(
        &mut a,
        "INSERT DATA { _:z :fresh 6 } ; INSERT { ?z :p 7 } WHERE { ?z :fresh 6 }",
    );
}

#[test]
fn a_request_fails_as_a_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, 1);
    update(&mut a, "INSERT DATA { :a :p 1 , 2 , 3 , 4 }");
    let before = (a.replica().state().clone(), a.replica().frontier().clone());
    let long = "x".repeat(Limits::default().max_quad_bytes);
    let too_long = format!("DELETE WHERE {{ ?s ?p ?o }} ; INSERT DATA {{ :a :p '{long}' }}");
    let budget = QueryBudget {
        max_rows: Some(8),
        ..QueryBudget::unlimited()
    };
    for request in [
        "DELETE WHERE { ?s ?p ?o } ; CLEAR ALL",
        "DELETE WHERE { ?s ?p ?o } ; INSERT DATA {",
        &too_long,
        "INSERT { ?s :p <<( ?s ?p ?o )>> } WHERE { ?s ?p ?o }",
        "INSERT { ?s :p ?t } WHERE { ?s ?p ?o BIND(TRIPLE(?s, ?p, ?o) AS ?t) }",
        "DELETE DATA { :a :p 1 } ; INSERT { ?s ?p ?x } WHERE { ?s ?p ?o , ?x , ?y , ?z }",
    ] {
        for key in [None, Some("k")] {
            let result = a.update(&format!("{PREFIX}{request}"), key, &budget);
            assert!(result.is_err(), "{request}: {result:?}");
            assert_eq!(a.replica().state(), &before.0);
            assert_eq!(a.replica().frontier(), &before.1);
            assert_view_matches_state(&a);
        }
    }
    // The key of a failed request is still free.
    try_update(&mut a, "DELETE DATA { :a :p 1 }", Some("k"))
        .unwrap()
        .unwrap();
    let key = "k".repeat(1025);
    assert!(matches!(
        try_update(&mut a, "DELETE DATA { :a :p 2 }", Some(&key)),
        Err(UpdateError::Crdt(CrdtError::Oversized { .. }))
    ));
    let done = try_update(&mut a, "DELETE DATA { :a :p 2 }", Some(&key[1..])).unwrap();
    drop(a);
    let mut a = open(&dir, 1);
    let again = try_update(&mut a, "DELETE DATA { :a :p 2 }", Some(&key[1..])).unwrap();
    assert_eq!(again, done);
}

#[test]
fn snapshots_served_envelopes_and_epochs_reach_the_query_view() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let (mut a, mut b, mut c) = (open(&dirs[0], 1), open(&dirs[1], 2), open(&dirs[2], 3));
    update(&mut a, "INSERT DATA { :a :p 1 . GRAPH :g { :a :p 1 } }");
    update(&mut b, "INSERT DATA { GRAPH :h { :b :p 1 } }");
    for bytes in a.serve_missing(b.replica().frontier(), usize::MAX).unwrap() {
        assert_eq!(b.receive(&bytes).unwrap(), AppendOutcome::Appended);
        assert_eq!(b.receive(&bytes).unwrap(), AppendOutcome::Duplicate);
    }
    update(&mut b, "WITH :g DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }");
    b.checkpoint(&CausalSummary::new()).unwrap();
    c.join_snapshot(&b.replica().snapshot().unwrap()).unwrap();
    for origin in [&a, &b, &c] {
        assert_view_matches_state(origin);
    }
    assert_eq!(c.replica().state(), b.replica().state());
    let named = "SELECT * { GRAPH ?g { ?s ?p ?o } }";
    assert_eq!(query(c.graph(), named).unwrap().rows.len(), 1);
    // A peer that missed the delete when the epoch moved on gets a copy of it.
    let own = update(&mut c, "DELETE WHERE { ?s ?p ?o }");
    a.advance_epoch(1).unwrap();
    c.advance_epoch(1).unwrap();
    assert!(a.receive(&own.encode()).is_err());
    a.receive(&c.reissue(&own.id()).unwrap().encode()).unwrap();
    assert_view_matches_state(&a);
    assert_view_matches_state(&c);
    assert_eq!(quads(a.graph()).len(), 1);
}

/// One origin without a `Replica`: the caller keeps the state and the envelopes.
struct Bare {
    id: ReplicaId,
    admission: Admission,
    state: DatasetState,
    view: QueryView,
    envelopes: BTreeMap<EnvelopeId, Vec<u8>>,
    lookups: Cell<usize>,
    budget: QueryBudget,
}

impl Bare {
    fn new(id: u8) -> Self {
        let state = DatasetState::new();
        Bare {
            id: ReplicaId::new([id]).unwrap(),
            admission: Admission::new(DatasetId::new("https://ex.test/d").unwrap(), 0),
            view: QueryView::new(&state),
            state,
            envelopes: BTreeMap::new(),
            lookups: Cell::new(0),
            budget: QueryBudget::unlimited(),
        }
    }

    fn evaluate(&self, sequence: u64, request: &str) -> Result<LocalDelta, UpdateError> {
        self.view.evaluate(
            &self.state,
            &format!("{PREFIX}{request}"),
            EvaluationContext {
                envelope: &EnvelopeId::new(self.id.clone(), sequence).unwrap(),
                admission: &self.admission,
                skolem: &SkolemBase::new(BASE).unwrap(),
                limits: &Limits::default(),
            },
            &self.budget,
            |id| {
                self.lookups.set(self.lookups.get() + 1);
                Ok(self.envelopes.get(id).cloned())
            },
        )
    }

    fn update(&mut self, sequence: u64, last_counter: u64, request: &str) -> DeltaEnvelope {
        let delta = self.evaluate(sequence, request).unwrap();
        let id = EnvelopeId::new(self.id.clone(), sequence).unwrap();
        let limits = Limits::default();
        let envelope = delta
            .seal(&self.state, &self.admission, &id, last_counter, &limits)
            .unwrap();
        self.state.apply(&envelope).unwrap();
        self.view.follow(&self.state, &envelope);
        self.envelopes.insert(id, envelope.encode());
        envelope
    }
}

#[test]
fn the_parts_do_the_same_as_the_evaluator() {
    for seed in 1..20u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let dir = tempfile::tempdir().unwrap();
        let (mut whole, mut bare) = (open(&dir, 1), Bare::new(1));
        let mut sequence = 1;
        for _ in 0..15 {
            let request = rng.operation();
            let expected = try_update(&mut whole, &request, None).unwrap();
            let Some(expected) = expected else {
                assert!(bare.evaluate(sequence, &request).unwrap().is_empty());
                continue;
            };
            assert_eq!(bare.update(sequence, 0, &request), expected, "{request}");
            sequence += 1;
            assert_eq!(quads(bare.view.graph()), quads(whole.graph()));
        }
    }
}

#[test]
fn an_origin_whose_state_lost_an_envelope_mints_no_dot_twice() {
    let mut a = Bare::new(1);
    let kept = a.update(1, 0, "INSERT DATA { :s :p 1 }");
    let lost = a.update(2, 0, "INSERT DATA { :s :p 2 , 3 }");
    // Rebuilt without the second envelope.
    a.state = DatasetState::new();
    a.state.apply(&kept).unwrap();
    a.view = QueryView::new(&a.state);
    let last = lost.adds().iter().map(|add| add.dot.counter()).max();
    let next = a.update(3, last.unwrap(), "INSERT DATA { :s :p 4 }");
    assert_eq!(next.adds()[0].dot.counter(), 4);
    // A peer that did get the lost one takes both.
    let mut peer = DatasetState::new();
    for envelope in [&kept, &lost, &next] {
        peer.apply(envelope).unwrap();
    }
    assert_eq!(peer.len(), 4);
}

#[test]
fn a_skolem_iri_out_of_view_is_known_from_its_envelope() {
    let mut a = Bare::new(1);
    let minted = a.update(1, 0, "INSERT DATA { _:x :p 1 }");
    let line = minted.adds()[0].quad.as_str();
    let iri = line.split(' ').next().unwrap().to_owned();
    a.update(2, 0, "DELETE WHERE { ?s ?p ?o }");
    let again = format!("INSERT DATA {{ {iri} :p 2 }}");
    assert!(a.evaluate(3, &again).is_ok());
    // Without the envelope it is unknown, also while the view's dictionary
    // still holds the term.
    a.envelopes.clear();
    for _ in 0..2 {
        assert!(matches!(
            a.evaluate(3, &again),
            Err(UpdateError::Refused(_))
        ));
        a.view = QueryView::new(&a.state);
    }
}

#[test]
fn a_skolem_iri_is_known_in_every_position_of_a_visible_quad() {
    let mut a = Bare::new(1);
    let minted = a.update(1, 0, "INSERT DATA { _:x :p 1 }");
    let iri = minted.adds()[0].quad.as_str().split(' ').next().unwrap();
    a.envelopes.clear();
    let again = format!("INSERT DATA {{ :s :p {iri} }}");
    let places = [
        format!("{iri} :p 2"),
        format!(":s {iri} 2"),
        format!(":s :p {iri}"),
        format!("GRAPH {iri} {{ :s :p 2 }}"),
        format!("GRAPH :g {{ :s {iri} 2 }}"),
    ];
    let mut last = format!("{iri} :p 1");
    for (place, sequence) in places.into_iter().zip(2..) {
        // Now the only quad with the IRI.
        let request = format!("INSERT DATA {{ {place} }} ; DELETE DATA {{ {last} }}");
        a.update(sequence, 0, &request);
        assert!(a.evaluate(99, &again).is_ok(), "{place}");
        last = place;
    }
}

#[test]
fn many_skolem_iris_of_one_envelope_cost_one_lookup() {
    let mut a = Bare::new(1);
    let blanks: String = (0..50).map(|n| format!("_:b{n} :p {n} . ")).collect();
    let minted = a.update(1, 0, &format!("INSERT DATA {{ {blanks} }}"));
    a.update(2, 0, "DELETE WHERE { ?s ?p ?o }");
    let restore: String = minted
        .adds()
        .iter()
        .map(|add| format!("{} ", add.quad.as_str()))
        .collect();
    let restore = format!("INSERT DATA {{ {restore} }}");
    a.lookups.set(0);
    assert!(a.evaluate(3, &restore).is_ok());
    assert_eq!(a.lookups.get(), 1);

    // The time limit covers this work too.
    let expired = QueryBudget {
        deadline: Some(Instant::now()),
        ..QueryBudget::unlimited()
    };
    let cancelled = QueryBudget {
        cancel: Some(Arc::new(AtomicBool::new(true))),
        ..QueryBudget::unlimited()
    };
    for budget in [expired, cancelled] {
        a.budget = budget;
        let result = a.evaluate(3, &restore);
        assert!(
            matches!(result, Err(UpdateError::Evaluation(_))),
            "{result:?}"
        );
    }
    assert_eq!(a.lookups.get(), 1);
}

#[test]
fn a_delta_is_sealed_only_on_a_state_that_includes_its_basis() {
    let mut a = Bare::new(1);
    let empty = DatasetState::new();
    a.update(1, 0, "INSERT DATA { :s :p 1 }");
    let id = EnvelopeId::new(a.id.clone(), 2).unwrap();
    let seal = |state: &DatasetState, limits: &Limits| {
        let delta = a.evaluate(2, "DELETE DATA { :s :p 1 }").unwrap();
        delta.seal(state, &a.admission, &id, 0, limits)
    };
    assert!(seal(&a.state, &Limits::default()).is_ok());
    assert!(matches!(
        seal(&empty, &Limits::default()),
        Err(CrdtError::Invalid { .. })
    ));
    let small = Limits {
        max_envelope_bytes: 100,
        ..Limits::default()
    };
    assert!(matches!(
        seal(&a.state, &small),
        Err(CrdtError::Oversized { .. })
    ));
}

#[test]
fn origin_keeps_each_operation_base() {
    let dir = tempfile::tempdir().unwrap();
    let mut origin = open(&dir, 1);
    update(
        &mut origin,
        r#"BASE <http://a/> INSERT { :s :p ?i } WHERE { BIND(IRI("x") AS ?i) };
           BASE <http://b/> INSERT { :s :p ?i } WHERE { BIND(URI("y") AS ?i) }"#,
    );
    assert!(sparq_engine::ask(
        origin.graph(),
        "ASK { <http://e/s> <http://e/p> <http://a/x>, <http://b/y> }"
    )
    .unwrap());
}

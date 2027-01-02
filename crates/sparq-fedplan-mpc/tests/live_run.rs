//! The holders that `route_live_combinations` leaves out for a pattern are not needed for the
//! answer: the pipeline gives the same result without them (#4257).
#![cfg(feature = "fedplan-mpc")]

use std::collections::{BTreeMap, BTreeSet};

use sparq_fedplan::{
    Bgp, CharSet, PredPartition, SourceDescriptor, SourceId, Term, TriplePattern, Var,
};
use sparq_fedplan_mpc::{
    route_live_combinations, select_private_sources, LiveRouting, Operand, QueryOperator,
    RoutingPolicy, SeamError, SourcePrivacyDescriptor,
};
use sparq_mpc::{
    run_federated_by_pattern, FederatedQuery, FederatedResponse, Flatmate, Holder, HolderId,
    OperatorClass, ShamirBackend, FEDERATED_PRIVATE_INPUT,
};

const NAMES: [&str; 3] = ["alice", "bob", "carol"];

/// The patterns that a query is made of, as Turtle terms and as the planner sees them.
const PATTERNS: [&str; 4] = [
    "?flat <http://ex/p0> ?a",
    "?flat <http://ex/p1> ?b",
    "?flat <http://ex/p2> ?c",
    "?d <http://ex/p3> ?flat",
];

/// Subject, predicate and object, as Turtle terms.
type Triples = BTreeSet<(String, String, String)>;

/// Small numbers from a fixed seed (SplitMix64).
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

/// Up to six triples. Node 3 is a blank node, with a label that every holder uses.
fn random_triples(numbers: &mut Numbers) -> Triples {
    let node = |i: usize| match i {
        3 => "_:b".to_string(),
        _ => format!("<http://ex/f{i}>"),
    };
    (0..numbers.below(7))
        .map(|_| {
            (
                node(numbers.below(4)),
                format!("<http://ex/p{}>", numbers.below(4)),
                node(numbers.below(4)),
            )
        })
        .collect()
}

fn turtle(triples: &Triples) -> String {
    triples
        .iter()
        .map(|(s, p, o)| format!("{s} {p} {o} .\n"))
        .collect()
}

fn iri(term: &str) -> String {
    term.trim_matches(['<', '>']).to_string()
}

/// The exact summary of a graph.
fn describe(name: &str, triples: &Triples) -> SourceDescriptor {
    let mut subjects: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut partitions: BTreeMap<&str, [BTreeSet<&str>; 2]> = BTreeMap::new();
    for (s, p, o) in triples {
        subjects.entry(s).or_default().insert(p);
        let [of, to] = partitions.entry(p).or_default();
        of.insert(s);
        to.insert(o);
    }
    let mut builder =
        SourceDescriptor::builder(SourceId::new(name)).total_triples(triples.len() as u64);
    for (predicate, [of, to]) in &partitions {
        builder = builder.predicate(PredPartition {
            predicate: iri(predicate),
            triples: triples.iter().filter(|t| t.1 == *predicate).count() as u64,
            distinct_subjects: of.len() as u64,
            distinct_objects: to.len() as u64,
        });
    }
    let sets: BTreeSet<_> = subjects.values().cloned().collect();
    for set in sets {
        builder = builder.char_set(CharSet {
            predicates: set.iter().map(|p| iri(p)).collect(),
            subjects: subjects.values().filter(|s| **s == set).count() as u64,
            avg_multiplicity: vec![1.0; set.len()],
        });
    }
    builder.build()
}

fn bgp(patterns: &[&str]) -> Bgp {
    let term = |text: &str| match text.strip_prefix('?') {
        Some(name) => Term::Var(Var::new(name)),
        None => Term::Iri(iri(text)),
    };
    Bgp::new(
        patterns
            .iter()
            .map(|pattern| {
                let terms: Vec<&str> = pattern.split(' ').collect();
                TriplePattern::new(term(terms[0]), term(terms[1]), term(terms[2]))
            })
            .collect(),
    )
}

/// One join that reads every predicate of the query.
fn the_join(bgp: &Bgp) -> [QueryOperator; 1] {
    let operands = bgp.patterns.iter().map(|p| Operand::GlobalIri {
        predicate: p.predicate_iri().unwrap().into(),
    });
    [QueryOperator::new(
        "join",
        OperatorClass::EqualityJoin,
        operands.collect(),
    )]
}

fn run(graphs: &[Triples], patterns: &[&str], asked: &[Vec<HolderId>]) -> FederatedResponse {
    let flatmates: Vec<Flatmate<'_>> = NAMES
        .iter()
        .zip(graphs)
        .map(|(name, graph)| {
            let data = turtle(graph) + &format!("_:me <{FEDERATED_PRIVATE_INPUT}> 7 .");
            Flatmate {
                holder: Holder::from_rdf(*name, &data, "turtle").unwrap(),
                disclosed_fragment: "",
                issuer_key: "did:example:hr#1".into(),
            }
        })
        .collect();
    let query = FederatedQuery {
        join_var: oxrdf::Variable::new_unchecked("flat"),
        federated_query: &format!("SELECT * WHERE {{ {} }}", patterns.join(" . ")),
        threshold: 20,
        public_parameters: &[],
    };
    let backend = ShamirBackend::new(3).unwrap();
    let response = run_federated_by_pattern(&backend, &flatmates, &query, asked).unwrap();
    assert!(response.over_threshold);
    response
}

fn plan(bgp: &Bgp, sources: &[SourceDescriptor]) -> (Vec<Vec<HolderId>>, LiveRouting) {
    let privacy = NAMES.map(|name| SourcePrivacyDescriptor::builder(SourceId::new(name)).build());
    let selected = select_private_sources(bgp, sources, &privacy).unwrap();
    let live = route_live_combinations(
        bgp,
        sources,
        &selected,
        &privacy,
        &the_join(bgp),
        RoutingPolicy::Default,
        81,
    )
    .unwrap();
    let candidates = selected
        .per_pattern
        .iter()
        .map(|p| p.candidates.iter())
        .map(|c| c.map(|c| HolderId::new(c.source_id.0.as_str())).collect())
        .collect();
    (candidates, live)
}

/// Three holders with random triples and queries of two to four patterns. The live combinations,
/// all candidates and all holders give one answer, the one over the merged graphs.
#[test]
fn the_live_combinations_give_the_answers_of_the_full_plan() {
    let mut numbers = Numbers(4257);
    let (mut answers, mut rows_kept_back, mut nothing_live) = (0, 0, 0);
    for case in 0..120 {
        let graphs: Vec<Triples> = NAMES.map(|_| random_triples(&mut numbers)).into();
        let sources: Vec<_> = NAMES
            .iter()
            .zip(&graphs)
            .map(|(name, graph)| describe(name, graph))
            .collect();
        let first = numbers.below(3);
        let patterns = &PATTERNS[first..first + 2 + numbers.below(3 - first)];
        let bgp = bgp(patterns);
        let (candidates, live) = plan(&bgp, &sources);
        let asked = live.holders_to_ask(&bgp, &the_join(&bgp)).unwrap();
        nothing_live += usize::from(live.live.is_empty());

        // The labels of blank nodes that the pipeline gives.
        let merged: Triples = graphs
            .iter()
            .enumerate()
            .flat_map(|(i, graph)| {
                let own = move |term: &String| term.replace("_:", &format!("_:h{i}_"));
                graph
                    .iter()
                    .map(move |(s, p, o)| (own(s), p.clone(), own(o)))
            })
            .collect();
        let all = Holder::from_rdf("all", &turtle(&merged), "turtle").unwrap();
        let mut expected = all
            .evaluate_local(&format!("SELECT * WHERE {{ {} }}", patterns.join(" . ")))
            .unwrap();
        expected.rows.sort_by_key(|row| format!("{row:?}"));
        answers += expected.rows.len();

        let everyone = vec![NAMES.map(HolderId::new).to_vec(); patterns.len()];
        for asked in [&asked, &candidates, &everyone] {
            let result = run(&graphs, patterns, asked).disclosed_result;
            assert_eq!(result.vars, expected.vars);
            assert_eq!(result.rows, expected.rows, "case {case}, {asked:?}");
        }

        for (pattern, (candidates, asked)) in bgp.patterns.iter().zip(candidates.iter().zip(&asked))
        {
            let predicate = format!("<{}>", pattern.predicate_iri().unwrap());
            rows_kept_back += candidates
                .iter()
                .filter(|holder| !asked.contains(holder))
                .map(|holder| NAMES.iter().position(|n| *n == holder.as_str()).unwrap())
                .map(|i| graphs[i].iter().filter(|t| t.1 == predicate).count())
                .sum::<usize>();
        }
    }
    // The test compares something, and the plan leaves something out.
    assert!(answers > 50, "{answers}");
    assert!(rows_kept_back > 50, "{rows_kept_back}");
    assert!((1..120).contains(&nothing_live), "{nothing_live}");
}

/// Alice has both predicates, but on two flats, and nobody else has a city. So an answer needs a
/// rent from bob, and alice keeps hers.
#[test]
fn a_holder_is_not_asked_for_rows_that_no_combination_needs() {
    let triple = |s: &str, p: &str, o: &str| (s.to_string(), p.to_string(), o.to_string());
    let [f0, f1] = ["<http://ex/f0>", "<http://ex/f1>"];
    let [p0, p1] = ["<http://ex/p0>", "<http://ex/p1>"];
    let graphs = [
        Triples::from([triple(f0, p0, "700"), triple(f1, p1, "\"Leeds\"")]),
        Triples::from([triple(f1, p0, "800")]),
        Triples::new(),
    ];
    let sources: Vec<_> = (0..3).map(|i| describe(NAMES[i], &graphs[i])).collect();
    let bgp = bgp(&PATTERNS[..2]);
    let (candidates, live) = plan(&bgp, &sources);
    let asked = live.holders_to_ask(&bgp, &the_join(&bgp)).unwrap();
    let ids = |names: &[&str]| names.iter().map(|n| HolderId::new(*n)).collect::<Vec<_>>();
    assert_eq!(candidates, [ids(&["alice", "bob"]), ids(&["alice"])]);
    assert_eq!(asked, [ids(&["bob"]), ids(&["alice"])]);
    let result = run(&graphs, &PATTERNS[..2], &asked).disclosed_result;
    assert_eq!(result.rows.len(), 1);
}

/// The pipeline joins in the clear, so a predicate that the plan hides, or says nothing about,
/// gives no list of holders.
#[test]
fn a_pattern_that_the_plan_does_not_disclose_is_refused() {
    let graph: Triples = ["p0", "p1"]
        .map(|p| {
            (
                "<http://ex/f0>".into(),
                format!("<http://ex/{p}>"),
                "1".into(),
            )
        })
        .into();
    let sources = [describe("alice", &graph)];
    let bgp = bgp(&PATTERNS[..2]);
    // Alice marks only p0.
    let privacy = [SourcePrivacyDescriptor::builder(SourceId::new("alice"))
        .public_predicate("http://ex/p0")
        .build()];
    let reads = |predicates: &[&str]| {
        let operands = predicates
            .iter()
            .map(|p| Operand::Predicate(format!("http://ex/{p}")));
        QueryOperator::new("reads", OperatorClass::EqualityJoin, operands.collect())
    };
    let ask = |operators: &[QueryOperator]| {
        let selected = select_private_sources(&bgp, &sources, &privacy).unwrap();
        route_live_combinations(
            &bgp,
            &sources,
            &selected,
            &privacy,
            operators,
            RoutingPolicy::Default,
            9,
        )
        .unwrap()
        .holders_to_ask(&bgp, operators)
    };
    let refused = |pattern| Err(SeamError::PatternNotDisclosed { pattern });
    assert_eq!(ask(&[reads(&["p0", "p1"])]), refused(0));
    assert_eq!(ask(&[reads(&["p0"]), reads(&["p1"])]), refused(1));
    assert_eq!(ask(&[reads(&["p0"])]), refused(1));
    assert_eq!(ask(&[]), refused(0));
    // p1 as a global IRI is disclosed by the default policy, but not if another operator hides it.
    let global = QueryOperator::new(
        "global",
        OperatorClass::EqualityJoin,
        vec![Operand::GlobalIri {
            predicate: "http://ex/p1".into(),
        }],
    );
    let asked = ask(&[reads(&["p0"]), global.clone()]).unwrap();
    assert_eq!(asked, vec![vec![HolderId::new("alice")]; 2]);
    assert_eq!(ask(&[reads(&["p0"]), global, reads(&["p1"])]), refused(1));
    let message = SeamError::PatternNotDisclosed { pattern: 1 }.to_string();
    assert!(message.contains("pattern 1"));
}

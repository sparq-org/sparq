//! The shared parts of the pattern-scope leakage tests: a deterministic generator, a small
//! vocabulary its random patterns and data collide in, and the query battery that probes
//! every channel a masked triple could be observed through.

use oxrdf::{Literal, NamedNode, Term};

pub const NS: &str = "https://ex.dev/ns#";
/// The predicate reserved for IRI→IRI edges (the property-path channel).
pub const PATH_PRED: usize = 2;
pub const N_SUBJECTS: u64 = 6;
pub const N_PREDS: u64 = 4;
pub const N_LITS: u64 = 6;

// ---------------------------------------------------------------------------
// Self-contained deterministic PRNG (SplitMix64 — public-domain algorithm).
// ---------------------------------------------------------------------------

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (tiny `n`, modulo bias irrelevant for test-case shaping).
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    /// `true` with probability `num/den`.
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}

// ---------------------------------------------------------------------------
// Vocabulary — small on purpose so random patterns collide with random data.
// ---------------------------------------------------------------------------

pub fn subject(i: u64) -> Term {
    Term::NamedNode(NamedNode::new(format!("https://pod.ex/id#s{i}")).unwrap())
}

pub fn pred(i: u64) -> Term {
    Term::NamedNode(NamedNode::new(format!("{NS}p{i}")).unwrap())
}

pub fn lit(i: u64) -> Term {
    Term::Literal(Literal::new_simple_literal(format!("v{i}")))
}

pub fn iri(s: &str) -> Term {
    Term::NamedNode(NamedNode::new(s).unwrap())
}

/// A random object: IRI (from the subject vocab) or simple literal. The path
/// predicate always gets an IRI object so `<pN>+` chains stay well-formed.
pub fn object(rng: &mut Rng, p_idx: u64) -> Term {
    if p_idx == PATH_PRED as u64 || rng.chance(1, 3) {
        subject(rng.below(N_SUBJECTS))
    } else {
        lit(rng.below(N_LITS))
    }
}

/// One random triple pattern: each component wildcard or a concrete vocab term.
/// Wildcard probabilities are tuned so patterns frequently hit generated data.
pub fn random_pattern(rng: &mut Rng) -> [Option<Term>; 3] {
    let s = if rng.chance(1, 2) {
        None
    } else {
        Some(subject(rng.below(N_SUBJECTS)))
    };
    let p = if rng.chance(2, 5) {
        None
    } else {
        Some(pred(rng.below(N_PREDS)))
    };
    let o = if rng.chance(3, 5) {
        None
    } else if rng.chance(1, 2) {
        Some(subject(rng.below(N_SUBJECTS)))
    } else {
        Some(lit(rng.below(N_LITS)))
    };
    [s, p, o]
}

/// The per-case leakage-channel battery. Channel predicates are drawn per case
/// (randomized queries), the path channel always probes the IRI-edge predicate.
/// Every SELECT carries a total ORDER BY so JSON comparison is deterministic.
pub fn battery(rng: &mut Rng) -> Vec<(&'static str, String)> {
    let a = format!("{NS}p{}", rng.below(N_PREDS));
    let b = format!("{NS}p{}", rng.below(N_PREDS));
    let path = format!("{NS}p{PATH_PRED}");
    vec![
        ("select-all", "SELECT ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } } ORDER BY ?s ?p ?o".to_owned()),
        (
            "optional",
            format!(
                "SELECT ?s ?x ?y WHERE {{ GRAPH ?g {{ ?s <{a}> ?x OPTIONAL {{ ?s <{b}> ?y }} }} }} \
                 ORDER BY ?s ?x ?y"
            ),
        ),
        (
            "exists",
            format!(
                "SELECT ?s ?x WHERE {{ GRAPH ?g {{ ?s <{a}> ?x \
                 FILTER EXISTS {{ ?s <{b}> ?z }} }} }} ORDER BY ?s ?x"
            ),
        ),
        (
            "not-exists",
            format!(
                "SELECT ?s ?x WHERE {{ GRAPH ?g {{ ?s <{a}> ?x \
                 FILTER NOT EXISTS {{ ?s <{b}> ?z }} }} }} ORDER BY ?s ?x"
            ),
        ),
        (
            "minus",
            format!(
                "SELECT ?s WHERE {{ GRAPH ?g {{ {{ ?s <{a}> ?x }} MINUS {{ ?s <{b}> ?y }} }} }} \
                 ORDER BY ?s"
            ),
        ),
        ("count", "SELECT (COUNT(*) AS ?c) WHERE { GRAPH ?g { ?s ?p ?o } }".to_owned()),
        (
            "group-count",
            "SELECT ?s (COUNT(?p) AS ?c) WHERE { GRAPH ?g { ?s ?p ?o } } GROUP BY ?s ORDER BY ?s ?c"
                .to_owned(),
        ),
        ("graphs", "SELECT DISTINCT ?g WHERE { GRAPH ?g { ?s ?p ?o } } ORDER BY ?g".to_owned()),
        (
            "subquery",
            format!(
                "SELECT ?s ?n WHERE {{ GRAPH ?g {{ ?s <{a}> ?x {{ SELECT ?s (COUNT(*) AS ?n) \
                 WHERE {{ ?s ?p ?o }} GROUP BY ?s }} }} }} ORDER BY ?s ?n"
            ),
        ),
        (
            "min-max",
            format!(
                "SELECT ?g (MIN(STR(?o)) AS ?lo) (MAX(STR(?o)) AS ?hi) \
                 WHERE {{ GRAPH ?g {{ ?s <{a}>|<{b}> ?o }} }} GROUP BY ?g ORDER BY ?g"
            ),
        ),
        (
            "outer-exists",
            format!(
                "SELECT ?g ?s WHERE {{ GRAPH ?g {{ ?s <{a}> ?x }} \
                 BIND(EXISTS {{ GRAPH ?h {{ ?s <{b}> ?y }} }} AS ?e) FILTER(?e) }} ORDER BY ?g ?s"
            ),
        ),
        (
            "union-default",
            "SELECT ?s ?p ?o FROM <http://www.w3.org/ns/solid/sparql#union-default-graph> \
             WHERE { ?s ?p ?o } ORDER BY ?s ?p ?o"
                .to_owned(),
        ),
        (
            "other-paths",
            format!(
                "SELECT ?x ?y WHERE {{ GRAPH ?g {{ ?x (<{path}>|^<{a}>)* ?y . ?x !<{b}> ?z }} }} \
                 ORDER BY ?x ?y ?z"
            ),
        ),
        ("path", format!("SELECT ?x ?y WHERE {{ GRAPH ?g {{ ?x <{path}>+ ?y }} }} ORDER BY ?x ?y")),
    ]
}

/// Two per-case ASK probes: satisfiability of a random predicate and a random
/// transitive path between concrete endpoints.
pub fn asks(rng: &mut Rng) -> Vec<(&'static str, String)> {
    let p = format!("{NS}p{}", rng.below(N_PREDS));
    let from = subject(rng.below(N_SUBJECTS));
    let to = subject(rng.below(N_SUBJECTS));
    vec![
        ("ask-pred", format!("ASK {{ GRAPH ?g {{ ?s <{p}> ?o }} }}")),
        (
            "ask-path",
            format!("ASK {{ GRAPH ?g {{ {from} <{NS}p{PATH_PRED}>+ {to} }} }}"),
        ),
    ]
}

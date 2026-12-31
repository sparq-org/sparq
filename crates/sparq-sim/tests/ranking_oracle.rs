//! `most_similar` against an oracle that scores every entity of a small random graph with
//! `similarity`, in every combination of the features that change signatures.

use std::collections::BTreeSet;

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_sim::{SignatureMode, Sim, SimConfig};

const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

fn node(iri: String) -> NamedNode {
    NamedNode::new(iri).unwrap()
}

fn entity(i: usize) -> Term {
    node(format!("http://e/n{i}")).into()
}

fn predicate(i: usize) -> NamedNode {
    match i {
        0 => node(TYPE.into()),
        _ => node(format!("http://e/p{i}")),
    }
}

type Triple = [Term; 3];

/// A few entities, literals and predicates, with class and property hierarchies among them.
fn triples(random: &mut Random) -> Vec<Triple> {
    let (entities, count) = (4 + random.below(8), 1 + random.below(30));
    triples_among(random, entities, count)
}

fn triples_among(random: &mut Random, entities: usize, count: usize) -> Vec<Triple> {
    let mut triples = BTreeSet::new();
    for _ in 0..count {
        let object = match random.below(5) {
            0 => Term::Literal((random.below(3) as i64).into()),
            // The first entities are hubs.
            _ => entity(random.below(entities) * random.below(entities) / entities),
        };
        triples.insert((random.below(entities), random.below(5), object.to_string()));
    }
    let mut result: Vec<Triple> = triples
        .into_iter()
        .map(|(s, p, o)| [entity(s), predicate(p).into(), o.parse().unwrap()])
        .collect();
    let schema =
        |name: &str| Term::from(node(format!("http://www.w3.org/2000/01/rdf-schema#{name}")));
    for _ in 0..random.below(4) {
        result.push([
            predicate(random.below(5)).into(),
            schema("subPropertyOf"),
            predicate(random.below(5)).into(),
        ]);
        result.push([
            entity(random.below(entities)),
            schema("subClassOf"),
            entity(random.below(entities)),
        ]);
    }
    result
}

fn load(triples: &[Triple]) -> Graph {
    let text: String = triples
        .iter()
        .map(|[s, p, o]| format!("{s} {p} {o} .\n"))
        .collect();
    Graph::load_str(&text, "nt").unwrap()
}

/// Every configuration that changes a signature.
fn configurations(random: &mut Random) -> Vec<SimConfig> {
    let exclude_predicates = match random.below(3) {
        0 => vec![predicate(random.below(5))],
        _ => Vec::new(),
    };
    #[allow(unused_mut, clippy::needless_update)] // both depend on the features
    let mut configs: Vec<SimConfig> = [SignatureMode::PredicateNeighbor, SignatureMode::Predicates]
        .into_iter()
        .map(|mode| SimConfig {
            mode,
            idf: random.below(2) == 0,
            exclude_predicates: exclude_predicates.clone(),
            max_pair_frequency: usize::MAX,
            profile_fallback: false,
            #[cfg(feature = "lexical")]
            lexical_fallback: false,
            ..SimConfig::default()
        })
        .collect();
    #[cfg(feature = "tbox")]
    {
        let unaware = configs.iter().cloned();
        let unaware = unaware.map(|config| SimConfig {
            tbox_aware: false,
            ..config
        });
        configs = unaware.chain(configs.iter().cloned()).collect();
    }
    #[cfg(feature = "multi-hop")]
    {
        let deeper = |depth| {
            configs
                .iter()
                .cloned()
                .map(move |config| SimConfig { depth, ..config })
        };
        configs = deeper(1).chain(deeper(2)).chain(deeper(3)).collect();
    }
    configs
}

/// Every other IRI of the graph, with its score where that is above zero, best first.
fn oracle(sim: &Sim, graph: &Graph, query: &Term) -> Vec<(Term, f64)> {
    let mut nodes = BTreeSet::new();
    for [s, _, o] in graph.iter_ids() {
        nodes.extend([s, o]);
    }
    let mut ranked: Vec<(Term, f64)> = nodes
        .into_iter()
        .map(|id| graph.dict().term(id))
        .filter(|term| matches!(term, Term::NamedNode(_)) && term != query)
        .map(|term| {
            let score = sim.similarity(query, &term);
            (term, score)
        })
        .filter(|&(_, score)| score > 0.0)
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    ranked
}

fn scores(ranked: &[(Term, f64)]) -> Vec<f64> {
    ranked.iter().map(|&(_, score)| score).collect()
}

fn names(ranked: &[(Term, f64)]) -> BTreeSet<String> {
    ranked.iter().map(|(term, _)| term.to_string()).collect()
}

#[test]
fn most_similar_returns_the_best_entities_of_the_whole_graph() {
    let mut random = Random(0x5EED);
    let mut ranked_entities = 0;
    for round in 0..40 {
        let graph = load(&triples(&mut random));
        for config in configurations(&mut random) {
            let sim = Sim::with_config(&graph, config.clone());
            for query in (0..4).map(entity) {
                let expected = oracle(&sim, &graph, &query);
                ranked_entities += expected.len();
                let all = sim.most_similar(&query, usize::MAX);
                assert_eq!(
                    names(&all),
                    names(&expected),
                    "round {round}, {query}, {config:?}"
                );
                for k in [1, 3] {
                    let best = sim.most_similar(&query, k);
                    assert_eq!(
                        scores(&best),
                        scores(&expected[..k.min(expected.len())]),
                        "round {round}, best {k} for {query}, {config:?}"
                    );
                    for (term, score) in &best {
                        assert_eq!(*score, sim.similarity(&query, term));
                    }
                }
            }
        }
    }
    assert!(
        ranked_entities > 500,
        "only {ranked_entities}: the graphs are too sparse"
    );
}

/// With more than 64 candidates most are ruled out by a bound on their score. The bounds must
/// not rule out one of the best, also where the cap hides some of the shared elements.
#[test]
fn bounds_never_rule_out_one_of_the_best() {
    let mut random = Random(0xB0B);
    for (entities, count, cap) in [
        (300, 900, 8),
        (300, 900, usize::MAX),
        (100, 900, 30),
        (100, 900, usize::MAX),
    ] {
        let graph = load(&triples_among(&mut random, entities, count));
        for mut config in configurations(&mut random) {
            config.max_pair_frequency = cap;
            #[cfg(feature = "multi-hop")]
            if config.depth > 2 || (config.depth == 2 && cap < usize::MAX) {
                continue; // too slow, or the cap also limits how many candidates are scored
            }
            let sim = Sim::with_config(&graph, config.clone());
            for query in [0, 1, 10, 20, 90].map(entity) {
                // Every candidate is scored when all of them are asked for.
                let all = sim.most_similar(&query, usize::MAX);
                for k in [1, 5, 70] {
                    assert_eq!(
                        scores(&sim.most_similar(&query, k)),
                        scores(&all[..k.min(all.len())]),
                        "{entities} entities, best {k} for {query}, {config:?}"
                    );
                }
            }
        }
    }
}

/// The cap leaves out the entities that share only hub elements with the query, and nothing
/// else: the others keep their exact order and scores.
#[test]
fn the_cap_only_hides_entities_behind_hub_elements() {
    let mut random = Random(0xCA9);
    let (mut hidden, mut kept) = (0, 0);
    for round in 0..400 {
        let triples = triples(&mut random);
        let graph = load(&triples);
        let cap = 1 + random.below(3);
        let config = SimConfig {
            max_pair_frequency: usize::MAX,
            profile_fallback: false,
            #[cfg(feature = "tbox")]
            tbox_aware: false,
            #[cfg(feature = "lexical")]
            lexical_fallback: false,
            ..SimConfig::default()
        };
        let exact = Sim::with_config(&graph, config.clone());
        let capped = Sim::with_config(
            &graph,
            SimConfig {
                max_pair_frequency: cap,
                ..config
            },
        );
        for query in (0..4).map(entity) {
            // The other subjects of (?, p, o) for each (query, p, o), and the other objects of
            // (s, p, ?) for each (s, p, query), where there are at most `cap`.
            let mut reachable = BTreeSet::new();
            for (this, other) in [(0, 2), (2, 0)] {
                for element in triples.iter().filter(|triple| triple[this] == query) {
                    let holders: BTreeSet<String> = triples
                        .iter()
                        .filter(|t| t[1] == element[1] && t[other] == element[other])
                        .map(|t| t[this].to_string())
                        .collect();
                    if holders.len() <= cap {
                        reachable.extend(holders);
                    }
                }
            }
            let mut expected = oracle(&exact, &graph, &query);
            let all = expected.len();
            expected.retain(|(term, _)| reachable.contains(&term.to_string()));
            hidden += all - expected.len();
            kept += expected.len();
            for k in [1, 3, 50] {
                assert_eq!(
                    scores(&capped.most_similar(&query, k)),
                    scores(&expected[..k.min(expected.len())]),
                    "round {round}, best {k} for {query} with cap {cap}"
                );
            }
        }
    }
    assert!(hidden > 50 && kept > 50, "{hidden} hidden, {kept} kept");
}

/// The fallback offers every entity with a similar predicate profile, with the score that
/// `similarity` gives in `Predicates` mode.
#[test]
fn profile_fallback_agrees_with_the_predicates_mode() {
    let mut random = Random(0xFA11);
    let mut filled = 0;
    for round in 0..40 {
        let graph = load(&triples(&mut random));
        for config in configurations(&mut random) {
            if config.mode == SignatureMode::Predicates {
                continue;
            }
            let strict = Sim::with_config(&graph, config.clone());
            let with_fallback = Sim::with_config(
                &graph,
                SimConfig {
                    profile_fallback: true,
                    ..config.clone()
                },
            );
            let profiles = Sim::with_config(
                &graph,
                SimConfig {
                    mode: SignatureMode::Predicates,
                    ..config.clone()
                },
            );
            for query in (0..4).map(entity) {
                let exact = strict.most_similar(&query, 50);
                let all = with_fallback.most_similar(&query, 50);
                let (first, rest) = all.split_at(exact.len());
                assert_eq!(first, exact);
                let mut expected = oracle(&profiles, &graph, &query);
                let found = names(&exact);
                expected.retain(|(term, _)| !found.contains(&term.to_string()));
                let context = format!("round {round}, {query}, {config:?}");
                assert_eq!(names(rest), names(&expected), "{context}");
                assert_eq!(scores(rest), scores(&expected), "{context}");
                filled += rest.len();
            }
        }
    }
    assert!(
        filled > 50,
        "only {filled}: the graphs leave no slots to fill"
    );
}

/// Pending updates count: the scores are those of the same triples loaded at once.
#[test]
fn scores_after_an_update_are_those_of_a_new_load() {
    let mut random = Random(0xDE17A);
    for round in 0..40 {
        let all = triples(&mut random);
        let (before, inserted) = all.split_at(random.below(all.len()));
        let removed: Vec<Triple> = triples(&mut random);
        let mut base = before.to_vec();
        base.extend(
            removed
                .iter()
                .filter(|triple| !all.contains(triple))
                .cloned(),
        );
        let mut updated = load(&base);
        updated.apply_delta(inserted, &[]).unwrap();
        let deletes: Vec<Triple> = removed
            .iter()
            .filter(|triple| !all.contains(triple))
            .cloned()
            .collect();
        updated.apply_delta(&[], &deletes).unwrap();
        let fresh = load(&all);
        for config in configurations(&mut random) {
            let (a, b) = (
                Sim::with_config(&updated, config.clone()),
                Sim::with_config(&fresh, config.clone()),
            );
            for (x, y) in [(0, 1), (0, 2), (1, 3), (2, 3)] {
                let (x, y) = (entity(x), entity(y));
                let (updated, fresh) = (a.similarity(&x, &y), b.similarity(&x, &y));
                assert!(
                    (updated - fresh).abs() < 1e-12,
                    "round {round}, {x} and {y}: {updated} and {fresh}, {config:?}"
                );
            }
        }
    }
}

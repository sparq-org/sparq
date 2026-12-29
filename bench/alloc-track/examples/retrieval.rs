//! Fixed, offline workloads for the retrieval crates. Emit one allocation count per operation.
use alloc_track_bench::{counters_reset, counters_snap};
use oxrdf::{NamedNode, Term, Variable};
use sparq_core::Graph;
use sparq_introspect::Introspection;
use sparq_nlq::{Llm, Nlq, TurnOutcome};
use sparq_sim::{Sim, SimConfig};
use sparq_vectors::{nearest_exact, DiskAnnIndex, VamanaConfig, VectorStore};
use std::fmt::Write;
use std::path::Path;

fn measure<T>(name: &str, mut run: impl FnMut() -> T, check: impl Fn(&T)) -> T {
    check(&run()); // Warm caches before counting.
    let mut measured = || {
        counters_reset();
        let result = run();
        let count = counters_snap().0;
        check(&result);
        (count, result)
    };
    // Drop the first result before rebuilding a memory-mapped index at the same path.
    let first = measured().0;
    let (second, result) = measured();
    assert_eq!(first, second, "{name} allocations varied");
    assert!(first > 0, "{name} measured no work");
    println!("{name}\tcount\t{first}");
    result
}

const QUESTION: &str = "Which people belong to team t0?";
const ANSWER: &str =
    "SELECT ?person WHERE { ?person <http://ex/team> <http://ex/t0> } ORDER BY ?person";

struct Offline;

impl Llm for Offline {
    fn complete(&self, prompt: &str) -> Result<String, String> {
        // Force one parser repair. Both turns run the normal engine-side loop.
        let query = if prompt.ends_with(QUESTION) {
            "SELECT ?person WHERE {"
        } else {
            ANSWER
        };
        Ok(format!("```sparql\n{query}\n```"))
    }
}

fn person(id: u32) -> Term {
    NamedNode::new(format!("http://ex/p{id}")).unwrap().into()
}

fn graph_work() {
    let mut data = String::from("@prefix : <http://ex/> .\n");
    for i in 0..600 {
        writeln!(
            data,
            ":p{i} a :Person; :team :t{}; :city :c{}; :region :r{} .",
            i / 2,
            i / 3,
            i / 4
        )
        .unwrap();
    }
    let graph = Graph::load_str(&data, "turtle").unwrap();
    measure(
        "introspect_build_allocs",
        || Introspection::build(&graph),
        |summary| {
            assert_eq!(
                (summary.triples, summary.subjects, summary.entities),
                (2400, 600, 600)
            );
            assert_eq!(summary.classes.len(), 1);
            assert_eq!(summary.classes[0].class, "http://ex/Person");
            assert_eq!(summary.classes[0].instances, 600);
            assert_eq!(summary.predicates.len(), 4);
            for (name, objects) in [
                ("http://www.w3.org/1999/02/22-rdf-syntax-ns#type", 1),
                ("http://ex/team", 300),
                ("http://ex/city", 200),
                ("http://ex/region", 150),
            ] {
                let p = summary
                    .predicates
                    .iter()
                    .find(|p| p.predicate == name)
                    .unwrap();
                assert_eq!(
                    (p.triples, p.distinct_subjects, p.distinct_objects),
                    (600, 600, objects)
                );
            }
        },
    );

    // Neighbours share four, three and two of the four outgoing edges with p0.
    let sim = Sim::with_config(
        &graph,
        SimConfig {
            idf: false,
            ..SimConfig::default()
        },
    );
    let origin = person(0);
    measure(
        "sim_most_similar_allocs",
        || sim.most_similar(&origin, 3),
        |hits| {
            assert_eq!(
                hits,
                &[
                    (person(1), 1.0),
                    (person(2), 3.0 / 5.0),
                    (person(3), 2.0 / 6.0)
                ]
            );
        },
    );

    let nlq = Nlq::new(&graph, Box::new(Offline));
    measure(
        "nlq_ask_allocs",
        || nlq.ask(QUESTION).unwrap(),
        |answer| {
            assert_eq!(answer.repairs, 1);
            assert_eq!(answer.transcript.len(), 2);
            assert!(answer.transcript[0].prompt.contains("Person"));
            assert!(matches!(
                answer.transcript[0].outcome,
                TurnOutcome::ParseError(_)
            ));
            assert_eq!(answer.transcript[1].outcome, TurnOutcome::Ok { rows: 2 });
            assert_eq!(answer.sparql, ANSWER);
            assert_eq!(answer.result.vars, [Variable::new("person").unwrap()]);
            assert_eq!(
                answer.result.rows,
                [vec![Some(person(0))], vec![Some(person(1))]]
            );
        },
    );
}

fn vector_work(dir: &Path) {
    let mut store = VectorStore::create(dir.join("data.spqv"), 4).unwrap();
    let mut seed = 0x5350_4152_u32;
    for id in 1..=512 {
        let vector: [f32; 4] = std::array::from_fn(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 16) as f32 - 32768.0
        });
        store.put(id, &vector).unwrap();
    }
    store.finalize().unwrap();
    let path = dir.join("index.spqg");
    let config = VamanaConfig {
        degree: 12,
        build_beam: 32,
        search_beam: 32,
        alpha: 1.2,
        seed: 42,
    };
    let index = measure(
        "vectors_diskann_build_allocs",
        || DiskAnnIndex::build_with(&store, &path, config).unwrap(),
        |idx| assert_eq!((idx.len(), idx.dim()), (512, 4)),
    );
    let queries = [[1., 2., -3., 4.], [-5., 6., 7., -8.], [9., -1., 2., 3.]];
    let expected = queries.map(|q| nearest_exact(&store, &q, 8));
    measure(
        "vectors_diskann_query_allocs",
        || queries.map(|q| index.nearest(&q, 8)),
        |results| {
            for (hits, exact) in results.iter().zip(&expected) {
                assert_eq!(hits.len(), 8);
                assert_eq!(exact.len(), 8);
                for ((id, score), (want, cosine)) in hits.iter().zip(exact) {
                    assert_eq!(id, want);
                    assert!((score - cosine).abs() < 1e-5);
                }
            }
        },
    );
}

fn main() {
    rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build_global()
        .unwrap();
    graph_work();
    let dir = std::env::temp_dir().join(format!("sparq-retrieval-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    vector_work(&dir);
    std::fs::remove_dir_all(dir).unwrap();
}

// The V5 journal is a function of the witness alone.
//
// Std seeds `HashMap` and `HashSet` afresh in every thread. The guest would draw
// those seeds from the host, so no journal byte may depend on them. The guest
// also replaces several of these collections with ordered ones, and
// scripts/guest_determinism.py runs the compiled image under varied entropy.
#![cfg(feature = "authenticated-rdf")]
#[path = "support/issuance.rs"]
mod issuance;

use sparq_proved_evaluator_model::authenticated_rdf::{
    self as auth, Cryptosuite, Journal, Witness,
};
use std::hash::BuildHasher;

const SEEDS: usize = 12;

fn journals(witness: &Witness) -> Vec<(u64, Journal)> {
    (0..SEEDS)
        .map(|_| {
            let witness = witness.clone();
            std::thread::spawn(move || {
                let seed = std::hash::RandomState::new().hash_one(0_u8);
                (seed, auth::evaluate(&witness).unwrap())
            })
            .join()
            .unwrap()
        })
        .collect()
}

// No ORDER BY: each query leaves the row order, the kept rows or the blank-node
// labels to the evaluator.
const QUERIES: [&str; 8] = [
    "SELECT * WHERE { ?s ?p ?o }",
    "SELECT * WHERE { ?s ?p ?o } LIMIT 3",
    "SELECT * WHERE { GRAPH ?g { ?s ?p ?o } } LIMIT 5",
    "SELECT ?g ?i WHERE { GRAPH ?g { ?c <https://www.w3.org/2018/credentials#issuer> ?i } \
     GRAPH <https://w3id.org/sparq/vcq#verifiedIssuers> { ?g ?v ?i } }",
    "SELECT ?p (COUNT(*) AS ?n) (SAMPLE(?o) AS ?any) (GROUP_CONCAT(?p) AS ?all) \
     WHERE { ?s ?p ?o } GROUP BY ?p",
    "SELECT DISTINCT ?p WHERE { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } } LIMIT 4",
    "SELECT * WHERE { ?a ?p ?b . ?b ?q ?c OPTIONAL { ?c ?r ?d } }",
    "CONSTRUCT { ?s ?p _:row . _:row <urn:value> ?o } WHERE { ?s ?p ?o }",
];

#[test]
fn journals_do_not_depend_on_hash_seeds() {
    let mut suites = Vec::new();
    for mut witness in issuance::cases() {
        let suite = witness.request.policy.cryptosuite;
        suites.push(suite.name());
        // This suite admits only a positive ASK, which `cases` supplies.
        let own = witness.request.query.clone();
        let queries: Vec<&str> = if suite == Cryptosuite::EcdsaSd2023 {
            vec![&own]
        } else {
            QUERIES.to_vec()
        };
        for query in queries {
            witness.request.query = query.into();
            let runs = journals(&witness);
            assert!(
                runs.windows(2).any(|pair| pair[0].0 != pair[1].0),
                "seeds vary"
            );
            assert!(
                runs.iter().all(|run| run.1 == runs[0].1),
                "{} {query}",
                suite.name()
            );
        }
    }
    for suite in [
        Cryptosuite::VcJwtEs256,
        Cryptosuite::EcdsaSd2023,
        Cryptosuite::Bbs2023,
    ] {
        assert!(suites.contains(&suite.name()));
    }
}

#[test]
fn volatile_functions_are_refused() {
    let mut witness = issuance::cases().remove(0);
    for call in [
        "RAND()",
        "NOW()",
        "UUID()",
        "STRUUID()",
        "BNODE()",
        "BNODE(\"a\")",
    ] {
        witness.request.query = format!("SELECT ?x WHERE {{ BIND({call} AS ?x) }}");
        assert!(auth::evaluate(&witness).is_err(), "{call}");
    }
}

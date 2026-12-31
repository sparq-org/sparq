//! Signing and verifying one graph, by suite and by size. Prints `metric_us` lines,
//! the least of five runs each. The time is the canonicalization (RDFC-1.0) of the
//! graph plus one signature operation.
//!
//! Run: `cargo run -p sparq-vc --release --example bench_vc -- [triples ...]`

use oxrdf::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_vc::did::DidKeyResolver;
use sparq_vc::{
    sign, sign_mldsa44, verify, verify_mldsa44, MlDsa44SigningKey, ProofConfig, SigningKey,
};
use std::time::Instant;

/// People with a name and a friend, so a third of the subjects and objects are blank nodes.
fn graph(triples: usize) -> Vec<Triple> {
    let iri = |n: String| NamedNode::new(format!("http://example.org/{n}")).unwrap();
    let person = |i: usize| -> NamedOrBlankNode {
        match i % 3 {
            0 => BlankNode::new(format!("p{i}")).unwrap().into(),
            _ => iri(format!("person/{i}")).into(),
        }
    };
    (0..triples)
        .map(|i| match i % 2 {
            0 => {
                let name = Literal::new_simple_literal(format!("Person {i}"));
                Triple::new(person(i / 2), iri("name".into()), name)
            }
            _ => {
                let friend = Term::from(person((i / 2 + 1) % triples.div_ceil(2)));
                Triple::new(person(i / 2), iri("knows".into()), friend)
            }
        })
        .collect()
}

fn time<T>(name: &str, triples: usize, run: impl Fn() -> T) -> T {
    let mut best = u128::MAX;
    let mut result = run();
    for _ in 0..5 {
        let start = Instant::now();
        let output = run();
        best = best.min(start.elapsed().as_micros());
        result = output; // drops the one before, outside the timed part
    }
    println!("{name}_{triples}_us {best}");
    result
}

/// The configuration for a `did:key` whose fragment repeats its identifier.
fn config(did: &str) -> ProofConfig {
    ProofConfig::new(format!("{did}#{}", &did["did:key:".len()..]))
        .with_created("2026-01-01T00:00:00Z")
}

fn main() {
    let sizes: Vec<usize> = std::env::args()
        .skip(1)
        .map(|n| n.parse().expect("a number of triples"))
        .collect();
    let (ed, pq) = (SigningKey::from_seed(&[7; 32]), MlDsa44SigningKey::from_seed(&[7; 32]));
    let (ed_config, pq_config) = (config(&ed.did_key()), config(&pq.did_key()));
    for size in if sizes.is_empty() { vec![10, 1_000, 10_000] } else { sizes } {
        let data = graph(size);
        let mut changed = data.clone();
        changed.pop();

        let proof = time("ed25519_sign", size, || sign(&data, &ed, &ed_config).unwrap());
        time("ed25519_verify", size, || verify(&data, &proof, &DidKeyResolver).unwrap());
        assert!(verify(&changed, &proof, &DidKeyResolver).is_err());

        let proof = time("mldsa44_sign", size, || sign_mldsa44(&data, &pq, &pq_config).unwrap());
        time("mldsa44_verify", size, || verify_mldsa44(&data, &proof, &DidKeyResolver).unwrap());
        assert!(verify_mldsa44(&changed, &proof, &DidKeyResolver).is_err());
    }
}

//! No runner of the link-prediction harness may learn from the triples that it is tested on.
#![cfg(feature = "kge")]

use sparq_reason::Profile;
use sparq_vectors::eval::{
    run_ablation, run_pooling_ablation, run_quoted_ablation, run_weight_ablation, EvalConfig,
};
use std::fmt::Write;

/// Random edges between random things: nothing to learn. Every edge has an inverse, which the
/// OWL 2 RL closure adds.
fn random_edges(nodes: u64, edges: u64) -> String {
    let mut out = String::from(
        "@prefix ex: <http://ex/> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
         ex:waitsFor owl:inverseOf ex:blocks .\n",
    );
    let mut state = 7u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) % nodes
    };
    for _ in 0..edges {
        writeln!(out, "ex:n{} ex:waitsFor ex:n{} .", next(), next()).unwrap();
    }
    out
}

#[test]
fn random_edges_stay_unpredictable_with_a_closure() {
    let ttl = random_edges(100, 500);
    let mut cfg = EvalConfig::small(1);
    cfg.profile = Profile::OwlRl;
    cfg.train.epochs = 80;

    let cells = run_ablation(&ttl, "turtle", cfg).unwrap();
    for cell in &cells {
        // All cells answer the same questions.
        assert_eq!(cell.metrics.queries, cells[0].metrics.queries);
        // Guessing gives about 0.05 here. With the inverses of the tested edges in the training
        // data, the closed cells reached six times as much.
        assert!(
            cell.metrics.mrr < 0.12,
            "closure {}: MRR {}",
            cell.closure,
            cell.metrics.mrr
        );
    }

    let weights = run_weight_ablation(&ttl, "turtle", cfg, &[1]).unwrap();
    let pooling = run_pooling_ablation(&ttl, "turtle", cfg, &[1], 0.5).unwrap();
    let quoted = run_quoted_ablation(&ttl, "turtle", cfg, &[1]).unwrap();
    for (name, mrr) in [
        ("weights", weights.off.mrr.mean),
        ("pooling", pooling.off.mrr.mean),
        ("quoted", quoted.off.mrr.mean),
    ] {
        assert!(mrr < 0.12, "{name}: MRR {mrr}");
    }
}

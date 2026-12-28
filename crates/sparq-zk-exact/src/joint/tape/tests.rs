use super::*;
use crate::{artifacts, relation::Relation, tests::bags::req};
use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem, SynthesisMode};
use std::collections::BTreeMap;

#[test]
#[ignore]
fn survey() {
    for q in [
        "ASK { ?s :account ?a . ?t :account ?a . ?t :amount ?v FILTER(?v > 1300) }",
        "ASK { { SELECT (SUM(?v) AS ?t) { ?s :amount ?v } } FILTER(?t > 3000) }",
        "ASK { { SELECT (SUM(?v) AS ?t) { GRAPH ?g { ?s :amount ?v } } } FILTER(?t > 3000) }",
        "SELECT (SUM(?v) AS ?t) { GRAPH ?g { ?s :amount ?v } }",
        "SELECT (COUNT(*) AS ?t) { ?s :amount ?v }",
        "SELECT (COUNT(DISTINCT ?s) AS ?t) { GRAPH ?g { ?s :amount ?v } }",
    ] {
        for slots in [1, 3] {
            let r = req(q, slots);
            let shape = match r.shape() {
                Ok(s) => s,
                Err(e) => {
                    println!("{slots} {e:?} {q}");
                    continue;
                }
            };
            let cs = ConstraintSystem::new_ref();
            cs.set_mode(SynthesisMode::Setup);
            watch(&cs);
            Relation::template(shape.clone())
                .generate_constraints(cs.clone())
                .unwrap();
            let marks = marks(&cs);
            let t = artifacts::local(shape);
            let tape = Tape::new(&t, &marks).unwrap();
            let mut n: BTreeMap<String, usize> = BTreeMap::new();
            for c in &tape.classes {
                *n.entry(format!("{c:?}")).or_default() += 1;
            }
            let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
            let mut depth = vec![0usize; t.variables];
            let mut deepest = 0;
            for (rule, class) in &tape.rules {
                if *class != Class::Shared {
                    continue;
                }
                let d = rule.reads().map(|j| depth[j]).max().unwrap_or(0);
                let (name, first, width, cost) = match rule {
                    Rule::Product { out, .. } => ("product".to_string(), *out, 1, 1),
                    Rule::Bits { first, bits, .. } => (format!("bits{bits}"), *first, *bits, 1),
                    Rule::Nonzero { out, .. } => ("nonzero".into(), *out, 2, 1),
                    Rule::Linear { out, .. } => ("linear".into(), *out, 1, 0),
                    Rule::Hint { out } => ("HINT".into(), *out, 1, 0),
                };
                for j in first..first + width {
                    depth[j] = d + cost;
                }
                deepest = deepest.max(d + cost);
                *kinds.entry(name).or_default() += 1;
            }
            println!(
                "{slots} slots, {} rows, domain {}\n  {q}\n  {n:?}\n  {kinds:?} depth {deepest}",
                t.matrices[0].len(),
                ark_poly::EvaluationDomain::size(&t.domain)
            );
        }
    }
}

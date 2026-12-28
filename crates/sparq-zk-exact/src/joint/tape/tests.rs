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
        "SELECT (AVG(?v) AS ?t) { GRAPH ?g { ?s :amount ?v } }",
        "SELECT ?s ?v { ?s :amount ?v }",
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
            let relation = Relation::template(shape.clone());
            let program = shape.program.as_ref().unwrap();
            let result = relation
                .statement
                .result_columns(program.fixed_words())
                .unwrap();
            let cs = ConstraintSystem::new_ref();
            cs.set_mode(SynthesisMode::Setup);
            watch(&cs);
            relation.generate_constraints(cs.clone()).unwrap();
            let marks = marks(&cs);
            let t = artifacts::local(shape);
            let Some(tape) = Tape::new(&t, &marks.parts, &result) else {
                println!("{slots} slots refused {q}");
                continue;
            };
            let mut n: BTreeMap<String, usize> = BTreeMap::new();
            let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
            for e in &tape.entries {
                let (_, width) = e.rule.span();
                *n.entry(format!("{:?} late={}", e.class, e.late))
                    .or_default() += width;
                if e.class == Class::Shared {
                    let name = match &e.rule {
                        Rule::Product { .. } => "product".to_string(),
                        Rule::Bits { bits, .. } => format!("bits{bits}"),
                        Rule::Nonzero { .. } => "nonzero".into(),
                        Rule::Linear { .. } => "linear".into(),
                        Rule::Hint { .. } => "HINT".into(),
                    };
                    *kinds.entry(name).or_default() += 1;
                }
            }
            println!(
                "  rows {} answer {}",
                marks.outcome.rows,
                marks.outcome.answer.len()
            );
            println!(
                "{slots} slots, {} rows, domain {}\n  {q}\n  {n:?}\n  {kinds:?}",
                t.matrices[0].len(),
                ark_poly::EvaluationDomain::size(&t.domain)
            );
        }
    }
}

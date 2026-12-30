//! Fixed inputs and seeds recorded before adding the absent and distinct steps
//! (74dd9142ea8a8f020fa710477cf903c25a0964ad). Only test threads use these seeds.

use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Mutex;

#[test]
fn original_plans_match_every_message() {
    let mut record = String::new();
    let mut rng = Stream::for_test(97);
    // Two column paths and both numbers of tables in the row layout.
    for (i, (holders, weights, layout, groups, limit, output)) in [
        (3, vec![Weight::Once], Layout::Cheapest, 1, 9, Output::Total),
        (2, vec![PAIRS], Layout::Columns, 32, 400, Output::Total),
        (
            3,
            vec![PAIRS, Weight::Once],
            Layout::Rows,
            2,
            9,
            Output::Above(7),
        ),
        (
            2,
            vec![Weight::Once, PAIRS],
            Layout::Cheapest,
            3,
            600,
            Output::Total,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let sizes = vec![5; holders];
        let registers = vec![sizes.as_slice(); weights.len()];
        let tables = random_tables(&mut rng, &sizes, &registers, 4, groups);
        let mut query = tables.query(&weights, groups, output);
        query.fact_rows.fill(limit);
        query.layout = layout;
        let mut plan = Plan::new(query, [71 + i as u8; 32]).unwrap();
        if i == 1 {
            plan = plan.with_source([47; 32]);
        }
        assert_eq!(
            (plan.needs_rows(), plan.parts),
            (i >= 2, if i == 3 { 3 } else { 1 })
        );
        assert_eq!(plan.sums_with_tests(), i == 0);
        let mut rows = tables.rows();
        for holder in &mut rows {
            holder.source = plan.source().copied();
        }
        let messages = Mutex::new(BTreeMap::new());
        let outcomes = intercept(&plan, &rows, true, &|(from, to), id, words| {
            let mut links = messages.lock().unwrap();
            let hash = links.entry((from, to)).or_insert_with(Sha256::new);
            for word in [id as u64, words.len() as u64].iter().chain(words.iter()) {
                hash.update(word.to_le_bytes());
            }
        });
        let outcomes: Vec<_> = outcomes.into_iter().map(Result::unwrap).collect();
        writeln!(record, "plan {i} {}", digest_hex(&plan.digest())).unwrap();
        for (id, outcome) in outcomes.iter().enumerate() {
            assert_eq!(outcome.commitments, outcomes[0].commitments);
            write!(record, "party {id}").unwrap();
            for phase in &outcome.phases {
                let t = phase.traffic;
                write!(
                    record,
                    " {}={}/{}/{}",
                    phase.name, t.rounds, t.input_bytes, t.sent_bytes
                )
                .unwrap();
            }
            writeln!(record).unwrap();
        }
        for (holder, tables) in outcomes[0].commitments.iter().enumerate() {
            for table in tables {
                let [a, b, c] = table.each_ref().map(digest_hex);
                writeln!(record, "holder {holder} {a} {b} {c}").unwrap();
            }
        }
        let mut transcript = Sha256::new();
        for ((from, to), hash) in messages.into_inner().unwrap() {
            transcript.update([from as u8, to as u8]);
            transcript.update(hash.finalize());
        }
        writeln!(
            record,
            "messages {}",
            digest_hex(&plan::words(&transcript.finalize()))
        )
        .unwrap();
    }
    assert_eq!(record, include_str!("compatibility.txt"));
}

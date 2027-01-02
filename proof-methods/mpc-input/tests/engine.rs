//! The relation against what the MPC engine really sends, and one change for each way to cheat.

mod support;

use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};
use sparq_core::Graph;
use sparq_mpc::three_party::sparql::{Limits, SumQuery};
use sparq_mpc::three_party::{
    FactRow, HolderRows, JoinKey, Layout, Link, Plan, RegisterRow, share_rows_with_openings,
};
use sparq_mpc_input::{Opening, Own, Shape, Witness, check_journal, check_openings, evaluate};
use sparq_mpc_proved_input::{opening, statement};
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use support::{INTEGER, issue, nquads, request};

const APPLIES: &str = "GRAPH ?m { ?p <urn:applies> <urn:flat> }";
const PAY: &str = "GRAPH ?w { ?p <urn:pay> ?v }";

fn applies(p: &str) -> String {
    format!("<urn:{p}> <urn:applies> <urn:flat> .\n")
}

fn pay(p: &str, amount: &str) -> String {
    format!("<urn:{p}> <urn:pay> \"{amount}\"^^<{INTEGER}> .\n")
}

fn in_group(p: &str, group: &str) -> String {
    format!("<urn:{p}> <urn:group> <urn:{group}> .\n")
}

struct Case {
    query: String,
    limits: Limits,
    /// The claims of each credential of holder 1.
    claims: Vec<String>,
}

fn limits(rows: usize, groups: &[&str]) -> Limits {
    Limits {
        fact_rows: vec![rows; 4],
        register_rows: vec![vec![rows; 4]],
        max_value: 1_000_000,
        layout: if groups.is_empty() {
            Layout::Cheapest
        } else {
            Layout::Columns
        },
        groups: groups
            .iter()
            .map(|g| format!("<urn:{g}>").parse().unwrap())
            .collect(),
    }
}

/// The witness of holder 1, with the commitments the engine sends to the parties.
fn witness(case: &Case) -> (Witness, Vec<[[u64; 4]; 3]>) {
    witness_with(case, opening)
}

type Converter = fn(sparq_mpc::three_party::Opening) -> Result<Opening, sparq_mpc_input::Rejected>;

fn witness_with(case: &Case, convert: Converter) -> (Witness, Vec<[[u64; 4]; 3]>) {
    let query = SumQuery::parse(&case.query).unwrap();
    let plan = query.plan(&case.limits, [42; 32]).unwrap();
    let credentials: Vec<_> = case
        .claims
        .iter()
        .enumerate()
        .map(|(i, c)| issue(i, c))
        .collect();
    let data = Graph::load_dataset(&nquads(&credentials), "nquads").unwrap();
    let mut rows = query.rows(&data, &case.limits).unwrap();
    // SumQuery evaluates both tables, even when this holder has no part of one.
    if case.limits.fact_rows[1] == 0 {
        rows.fact.clear();
    }
    if case.limits.register_rows[0][1] == 0 {
        rows.registers[0].clear();
    }
    let (commitments, openings) = share_with(&plan, 1, &rows, convert);
    // The verifier has read the query by itself.
    let read_again = SumQuery::parse(&case.query).unwrap();
    let statement = statement(&read_again, &case.limits, &plan, 1).unwrap();
    let request = request(statement.query.clone(), [42; 32]);
    let dataset = auth::PrivateCredentials {
        credentials,
        salt: [9; 32],
    };
    let witness = Witness {
        credentials: auth::Witness { request, dataset },
        statement,
        openings,
    };
    (witness, commitments)
}

type Shared = (Vec<[[u64; 4]; 3]>, Vec<Opening>);

/// Keep the three receivers alive while the engine shares the holder's rows.
fn share(plan: &Plan, holder: usize, rows: &HolderRows) -> Shared {
    share_with(plan, holder, rows, opening)
}

fn share_with(plan: &Plan, holder: usize, rows: &HolderRows, convert: Converter) -> Shared {
    let [(a, _ra), (b, _rb), (c, _rc)] = std::array::from_fn(|_| Link::pair());
    let mut links = [a, b, c];
    let (commitments, openings) = share_rows_with_openings(plan, holder, rows, &mut links).unwrap();
    for link in links {
        assert!(link.sent_bytes() > 0);
        link.finish().unwrap();
    }
    let openings = openings
        .into_iter()
        .map(convert)
        .collect::<Result<_, _>>()
        .unwrap();
    (commitments, openings)
}

fn cases() -> Vec<Case> {
    let once = format!("{{ SELECT DISTINCT ?p WHERE {{ {APPLIES} }} }}");
    let above = "SELECT (SUM(?v) > 100000 AS ?ok)";
    let flat = vec![applies("ann"), pay("ann", "28000") + &pay("ann", "1500")];
    let many = vec![
        applies("ann") + &applies("bob"),
        applies("ann") + &applies("cat") + &applies("dan"),
        pay("ann", "28000") + &pay("ann", "28001") + &pay("eve", "0"),
        pay("ann", "28000") + &pay("bob", "1000000"),
    ];
    let grouped = "GRAPH ?w { ?p <urn:pay> ?v ; <urn:group> ?g }";
    let mut out = vec![];
    for (rows, claims) in [(2, &flat), (8, &many), (100, &many)] {
        for register in [&once, APPLIES] {
            out.push(Case {
                query: format!("{above} WHERE {{ {register} {PAY} }}"),
                limits: limits(rows, &[]),
                claims: claims.clone(),
            });
        }
    }
    let with_groups = vec![
        applies("ann"),
        pay("ann", "10") + &in_group("ann", "x"),
        pay("ann", "11") + &in_group("ann", "x"),
        pay("bob", "12") + &in_group("bob", "y"),
    ];
    for query in [
        format!("SELECT ?g (SUM(?v) AS ?t) WHERE {{ {once} {grouped} }} GROUP BY ?g"),
        format!("SELECT ?g (COUNT(*) AS ?t) WHERE {{ {APPLIES} {grouped} }} GROUP BY ?g"),
        format!("SELECT ?g WHERE {{ {once} {grouped} }} GROUP BY ?g HAVING (SUM(?v) > 20)"),
    ] {
        out.push(Case {
            query,
            limits: limits(9, &["x", "y", "z"]),
            claims: with_groups.clone(),
        });
    }
    // Exercise a high group index, including presence and local sums.
    let mut many_groups = limits(9, &["x"]);
    many_groups
        .groups
        .extend((1..40).map(|g| format!("<urn:g{g}>").parse::<oxrdf::Term>().unwrap()));
    many_groups.groups.push("<urn:y>".parse().unwrap());
    out.push(Case {
        query: format!("SELECT ?g (SUM(?v) AS ?t) WHERE {{ {APPLIES} {grouped} }} GROUP BY ?g"),
        limits: many_groups,
        claims: with_groups.clone(),
    });
    // Only the plain string has the boolean value true in SPARQL 1.2.
    let notes = "<urn:ann> <urn:note> \"ok\" .\n<urn:bob> <urn:note> \"ok\"@en .\n";
    let blank = "<urn:ann> <urn:seen> _:b .\n_:b <urn:pay> _:c .\n";
    let paid = pay("ann", "10") + &pay("bob", "12") + notes + blank;
    out.push(Case {
        query: format!(
            "{above} WHERE {{ {once} GRAPH ?w {{ ?p <urn:pay> ?v ; <urn:note> ?n FILTER(?n) }} }}"
        ),
        limits: limits(4, &[]),
        claims: vec![applies("ann") + &applies("bob"), paid],
    });
    // A dateTime without a time zone is in UTC, so the first one is not after the bound.
    let when = |who: &str, time: &str| {
        format!(
            "<urn:{who}> <urn:when> \"{time}\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n"
        )
    };
    let paid = pay("ann", "10")
        + &when("ann", "2025-01-01T00:00:00")
        + &pay("bob", "12")
        + &when("bob", "2025-01-01T06:00:00");
    out.push(Case {
        query: format!(
            "{above} WHERE {{ {once} GRAPH ?w {{ ?p <urn:pay> ?v ; <urn:when> ?n FILTER(?n >
             \"2024-12-31T20:00:00-05:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime>) }} }}"
        ),
        limits: limits(4, &[]),
        claims: vec![applies("ann") + &applies("bob"), paid],
    });
    // The plan of a list with one group has two.
    out.push(Case {
        query: format!("SELECT ?g (SUM(?v) AS ?t) WHERE {{ {once} {grouped} }} GROUP BY ?g"),
        limits: limits(9, &["x"]),
        claims: with_groups[..3].to_vec(),
    });
    // Blank nodes in the query, a variable with the name that the statement prefers for its own, and
    // patterns that would match the graph of issuers.
    let paid = pay("j1", "300") + "<urn:ann> <urn:job> <urn:j1> .\n";
    for query in [
        format!("{above} WHERE {{ {once} GRAPH ?w {{ ?p <urn:job>/<urn:pay> ?v }} }}"),
        format!("{above} WHERE {{ {once} GRAPH ?w {{ ?p <urn:job> [ <urn:pay> ?v ] }} }}"),
        format!("{above} WHERE {{ {once} GRAPH ?w {{ ?p <urn:job> _:x . _:x <urn:pay> ?v }} }}"),
        "SELECT (SUM(?sparqTable0) AS ?t) WHERE { GRAPH ?m { ?p <urn:job> ?j }
         GRAPH ?w { ?j <urn:pay> ?sparqTable0 } }"
            .into(),
        format!("SELECT (COUNT(*) AS ?t) WHERE {{ {once} GRAPH ?w {{ ?p ?x ?y }} }}"),
        format!("{above} WHERE {{ {{ SELECT DISTINCT ?p WHERE {{ ?p ?x ?y }} }} {PAY} }}"),
        "SELECT (SUM(?v) AS ?t) WHERE { GRAPH ?w { ?p <urn:pay> ?v }
         GRAPH ?m { VALUES ?p { <urn:j1> } MINUS { ?p <urn:pay> ?x } } }"
            .into(),
    ] {
        let claims = vec![applies("ann") + &paid];
        out.push(Case {
            query,
            limits: limits(20, &[]),
            claims,
        });
    }
    // A relative IRI in a table's query needs the base of the whole query.
    out.push(Case {
        query: format!(
            "BASE <http://a.example/> SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES}
             GRAPH ?w {{ ?p <urn:pay> ?v FILTER(?p = IRI(\"ann\")) }} }}"
        ),
        limits: limits(3, &[]),
        claims: vec![format!(
            "<http://a.example/ann> <urn:applies> <urn:flat> .
<http://a.example/ann> <urn:pay> \"7\"^^<{INTEGER}> .
"
        )],
    });
    // A holder without a row still has to show that it has none.
    out.push(Case {
        query: format!("{above} WHERE {{ {once} {PAY} }}"),
        limits: limits(3, &[]),
        claims: vec![String::new()],
    });
    out
}

#[test]
fn presized_openings_match_the_engine_and_native_journal() {
    for case in cases() {
        let (witness, commitments) = witness_with(&case, |engine| {
            // Convert the very same shares, including the engine's random salts.
            let reference = opening(sparq_mpc::three_party::Opening {
                table: engine.table,
                salts: engine.salts,
                parts: engine.parts.clone(),
                placement: engine.placement.clone(),
            })?;
            let actual = sparq_mpc_proved_input::opening_presized(engine)?;
            assert_eq!(
                serde_json::to_vec(&actual).unwrap(),
                serde_json::to_vec(&reference).unwrap()
            );
            Ok(actual)
        });
        let journal = evaluate(&witness).unwrap();
        assert_eq!(journal.commitments, commitments);
        check_journal(
            &journal,
            &witness.credentials.request,
            &witness.statement,
            &commitments,
        )
        .unwrap();
    }
}

#[test]
fn what_the_engine_sends_is_accepted() {
    for (n, mut case) in cases().into_iter().enumerate() {
        let rows = case.limits.fact_rows[1];
        let all = [rows; 4];
        let only = [0, rows, 0, 0];
        let others = [rows, 0, rows, rows];
        for (facts, registers, tables, shared) in [
            (all, all, 2, 2),
            (only, all, 2, 1),
            (all, only, 2, 2),
            (all, others, 1, 1),
            (others, all, 1, 1),
        ] {
            case.limits.fact_rows = facts.to_vec();
            case.limits.register_rows[0] = registers.to_vec();
            let (witness, commitments) = witness(&case);
            assert_eq!(witness.statement.tables.len(), tables);
            assert_eq!(commitments.len(), shared);
            let journal = evaluate(&witness)
                .unwrap_or_else(|e| panic!("case {n}, {facts:?}, {registers:?}: {e}"));
            assert_eq!(journal.commitments, commitments);
            let request = &witness.credentials.request;
            let check = |statement, commitments: &[_]| {
                check_journal(&journal, request, statement, commitments).is_ok()
            };
            assert!(check(&witness.statement, &commitments));
            let mut other = witness.statement.clone();
            other.holder = 2;
            assert!(!check(&other, &commitments));
            assert!(!check(&witness.statement, &commitments[..shared - 1]));
            let mut other = commitments.clone();
            other[shared - 1][2][3] ^= 1;
            assert!(!check(&witness.statement, &other));
        }
    }
}

/// Include the packed amounts, their padding and the last word of each part.
#[test]
fn a_changed_word_is_refused() {
    for case in cases() {
        let (witness, _) = witness(&case);
        for (number, table) in witness.statement.tables.iter().enumerate() {
            let len = witness.openings[number].parts[0].len();
            assert_eq!(table.shape.words().unwrap(), len);
            for at in (0..len).step_by(1 + len / 40).chain([len - 1]) {
                let mut changed = witness.clone();
                changed.openings[number].parts[at % 3][at] ^= 1;
                assert!(evaluate(&changed).is_err(), "table {number}, word {at}");
            }
        }
    }
}

fn pairs() -> Case {
    Case {
        query: format!("SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} {PAY} }}"),
        limits: limits(4, &[]),
        claims: vec![applies("ann"), pay("ann", "10")],
    }
}

/// Choose limits that give both bucket sizes and leave a third bucket for negative cases.
fn placement_limits(bucket: u32) -> Limits {
    let mut limits = limits(if bucket == 4 { 4 } else { 20 }, &[]);
    if bucket == 4 {
        limits.register_rows[0].fill(64);
    }
    limits
}

#[test]
fn placement_is_checked_even_for_zero_rows() {
    for width in [4, 8] {
        // Both keys match locally and contribute zero. The words alone cannot
        // distinguish a collision, a missing key or a change of bucket.
        let case = Case {
            query: format!(
                "SELECT (SUM(?v) AS ?t) WHERE {{ {{ SELECT DISTINCT ?p WHERE {{ {APPLIES} }} }} {PAY} }}"
            ),
            limits: placement_limits(width),
            claims: vec![
                applies("ann") + &applies("cat"),
                pay("ann", "0") + &pay("cat", "0"),
            ],
        };
        let (mut w, commitments) = witness(&case);
        let journal = evaluate(&w).unwrap();
        assert_eq!(journal.commitments, commitments);
        assert_eq!(journal.version, 1);
        let Shape::Fact {
            bins,
            bucket,
            own: Some(Own::ZeroRows),
            ..
        } = w.statement.tables[1].shape
        else {
            unreachable!()
        };
        assert_eq!(bucket, width);
        let m = (bins / bucket) as usize;
        let mut keys = ["<urn:ann>", "<urn:cat>"].map(JoinKey::of_term);
        keys.sort();
        let candidates = keys.map(|k| k.store_rows(&w.statement.run, 0, m).buckets);
        let common = candidates[0]
            .into_iter()
            .find(|u| candidates[1].contains(u))
            .unwrap();
        let outside = (0..m).find(|u| !candidates[0].contains(u)).unwrap();
        let b = common as u32 * bucket;
        // Moving both keys to distinct bins in their common bucket changes
        // neither the opened words nor anything in the journal.
        w.openings[1].placement = vec![b + 1, b + 2];
        assert_eq!(evaluate(&w).unwrap(), journal);
        for invalid in [
            vec![b, b],
            vec![outside as u32 * bucket, b],
            vec![bins, b + 1],
            vec![bins + b + 1, b],
            vec![u32::MAX, b],
            vec![b],
            vec![b, b + 1, b + 2],
        ] {
            w.openings[1].placement = invalid;
            assert_eq!(evaluate(&w).unwrap_err().0, "invalid table opening");
        }
        w.openings[1].placement = vec![b, b + 1];
        evaluate(&w).unwrap();
        w.openings[0].placement.push(0);
        assert_eq!(evaluate(&w).unwrap_err().0, "invalid table opening");
    }
}

#[test]
fn placement_selects_both_the_row_and_the_values() {
    for width in [4, 8] {
        let case = Case {
            limits: placement_limits(width),
            ..pairs()
        };
        let (mut w, commitments) = witness(&case);
        assert_eq!(evaluate(&w).unwrap().commitments, commitments);
        let Shape::Fact {
            bins,
            bucket,
            own: Some(Own::Sums),
            ..
        } = w.statement.tables[1].shape
        else {
            unreachable!()
        };
        assert_eq!(bucket, width);
        let (bins, bucket) = (bins as usize, bucket as usize);
        let key = JoinKey::of_term("<urn:ann>").store_rows(&w.statement.run, 0, bins / bucket);
        let from = w.openings[1].placement[0] as usize;
        let i = key
            .buckets
            .iter()
            .position(|&u| u == from / bucket)
            .unwrap();
        let to = key.buckets[1 - i] * bucket + bucket - 1;
        let wrong_row = "the bins do not encode the fact keys";
        // Moving just the private entry disagrees with the committed words.
        w.openings[1].placement[0] = to as u32;
        assert_eq!(evaluate(&w).unwrap_err().0, wrong_row);

        // Move the words and value together, but keep the other bucket's row.
        for part in &mut w.openings[1].parts {
            part.swap(2 * from, 2 * to);
            part.swap(2 * from + 1, 2 * to + 1);
            part.swap(2 * bins + from, 2 * bins + to);
        }
        assert_eq!(evaluate(&w).unwrap_err().0, wrong_row);

        // Replace the XOR row with the one for the destination bucket.
        let delta = key.rows[0] ^ key.rows[1];
        w.openings[1].parts[0][2 * to] ^= delta as u64;
        w.openings[1].parts[0][2 * to + 1] ^= (delta >> 64) as u64;
        let journal = evaluate(&w).unwrap();
        assert_eq!(journal.commitments[0], commitments[0]);
        assert_ne!(journal.commitments[1], commitments[1]);
        assert!(
            check_journal(&journal, &w.credentials.request, &w.statement, &commitments).is_err()
        );

        // The row is correct, but the value is back in the original bin.
        for part in &mut w.openings[1].parts {
            part.swap(2 * bins + from, 2 * bins + to);
        }
        assert_eq!(
            evaluate(&w).unwrap_err().0,
            "the values are not the sums of the rows"
        );
    }
}

#[test]
fn a_zero_row_is_required_exactly_for_a_local_match() {
    let mut case = cases().remove(0);
    let (mut matched, _) = witness(&case);
    case.claims[0].clear();
    let (mut unmatched, _) = witness(&case);
    assert_eq!(matched.statement, unmatched.statement);
    evaluate(&matched).unwrap();
    evaluate(&unmatched).unwrap();
    // Keep the shared stores and exchange only the facts, which differ by Ann's row.
    std::mem::swap(&mut matched.openings[1], &mut unmatched.openings[1]);
    for changed in [matched, unmatched] {
        assert_eq!(
            evaluate(&changed).unwrap_err().0,
            "the bins do not encode the fact keys"
        );
    }
}

#[test]
fn local_sums_include_the_presence_columns() {
    let case = cases()
        .into_iter()
        .find(|c| !c.limits.groups.is_empty() && c.query.contains("COUNT(*)"))
        .unwrap();
    let (witness, _) = witness(&case);
    evaluate(&witness).unwrap();
    let Shape::Fact {
        plan_groups,
        shows_groups: true,
        own: Some(Own::Sums),
        ..
    } = witness.statement.tables[1].shape
    else {
        unreachable!()
    };
    let groups = plan_groups as usize;
    let end = witness.openings[1].parts[0].len();
    for at in [end - 2 * groups, end - groups] {
        let mut changed = witness.clone();
        let word = &mut changed.openings[1].parts[0][at];
        *word = (*word + 1) % ((1 << 61) - 1);
        assert_eq!(
            evaluate(&changed).unwrap_err().0,
            "the values are not the sums of the rows"
        );
    }
}

#[test]
fn an_unshared_register_cannot_be_left_out() {
    let mut case = pairs();
    case.limits.fact_rows = vec![0, 4, 0, 0];
    let (mut holder, _) = witness(&case);
    assert!(matches!(
        holder.statement.tables[0].shape,
        Shape::OwnRegister { .. }
    ));
    assert_eq!(holder.openings.len(), 1);
    evaluate(&holder).unwrap();
    case.claims[0].clear();
    let (empty, _) = witness(&case);
    assert_eq!(holder.statement, empty.statement);
    evaluate(&empty).unwrap();
    holder.openings = empty.openings;
    assert_eq!(
        evaluate(&holder).unwrap_err().0,
        "the values are not the sums of the rows"
    );
}

#[test]
fn a_store_for_a_subset_or_superset_is_refused() {
    let mut case = pairs();
    let (mut one, _) = witness(&case);
    case.claims[0] += &applies("bob");
    let (mut two, _) = witness(&case);
    assert_eq!(one.statement, two.statement);
    evaluate(&one).unwrap();
    evaluate(&two).unwrap();
    // Both openings came from the engine. The superset still satisfies
    // both equations for Ann, the only key in the first credential.
    std::mem::swap(&mut one.openings[0], &mut two.openings[0]);
    for changed in [one, two] {
        assert_eq!(
            evaluate(&changed).unwrap_err().0,
            "the register store does not encode the keys"
        );
    }
}

#[test]
fn the_same_key_with_one_extra_row_has_the_wrong_amount_store() {
    let mut case = pairs();
    let (mut once, _) = witness(&case);
    case.claims.push(applies("ann"));
    let (twice, _) = witness(&case);
    assert_eq!(once.statement, twice.statement);
    evaluate(&once).unwrap();
    evaluate(&twice).unwrap();
    once.openings[0] = twice.openings[0].clone();
    assert_eq!(
        evaluate(&once).unwrap_err().0,
        "the amount store does not encode the counts"
    );
}

#[test]
fn free_columns_and_the_public_stream_are_fixed_even_without_keys() {
    let mut case = pairs();
    case.claims.remove(0);
    case.limits.register_rows[0][1] = 4096;
    let (original, _) = witness(&case);
    evaluate(&original).unwrap();
    // With no keys every column is free. Check the start of draw zero's second chunk.
    let mut flipped = original.clone();
    flipped.openings[0].parts[2][4096] ^= 1;
    let mut wrong_key = original;
    wrong_key.statement.plan[0] ^= 1;
    for changed in [flipped, wrong_key] {
        assert_eq!(
            evaluate(&changed).unwrap_err().0,
            "the register store does not encode the keys"
        );
    }
}

#[test]
fn amounts_are_checked_before_and_after_packing() {
    let (original, _) = witness(&pairs());
    evaluate(&original).unwrap();
    let Shape::Register { buckets, step, .. } = original.statement.tables[0].shape else {
        unreachable!()
    };
    let start = (4 * ((buckets - 1) * step / 64) + 128) as usize;
    // Each packed entry is 3 bits for a limit of 4. The first entry
    // here is zero or one, so toggling its low bit changes it by one.
    for (at, bit) in [(start, 1), (start, 1 << 63)] {
        let mut changed = original.clone();
        changed.openings[0].parts[1][at] ^= bit;
        assert_eq!(
            evaluate(&changed).unwrap_err().0,
            "the amount store does not encode the counts"
        );
    }
    // At a row limit of one, max_amount 0 and 1 both use a single bit.
    // The only failing check should be the unit amount on Ann's row.
    let mut case = pairs();
    case.limits.register_rows[0][1] = 1;
    let (mut over_limit, _) = witness(&case);
    evaluate(&over_limit).unwrap();
    let Shape::Register { max_amount, .. } = &mut over_limit.statement.tables[0].shape else {
        unreachable!()
    };
    *max_amount = Some(0);
    assert_eq!(
        evaluate(&over_limit).unwrap_err().0,
        "a register row has an amount above the limit"
    );
}

#[test]
fn cancelling_changes_still_change_the_commitments() {
    let (mut w, commitments) = witness(&pairs());
    for opening in &mut w.openings {
        for part in &mut opening.parts[..2] {
            part[0] ^= u64::MAX;
        }
    }
    let journal = evaluate(&w).unwrap();
    assert!(check_journal(&journal, &w.credentials.request, &w.statement, &commitments).is_err());
}

#[test]
fn the_word_limit_applies_to_both_tables_together() {
    let names: Vec<String> = (0..38).map(|i| format!("g{i}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let query = SumQuery::parse(
        "SELECT ?g (COUNT(*) AS ?t) WHERE {
        GRAPH ?m { ?p <urn:a> <urn:b> } GRAPH ?w { ?p <urn:group> ?g }
    } GROUP BY ?g",
    )
    .unwrap();
    let limits = limits(4096, &names);
    let plan = query.plan(&limits, [42; 32]).unwrap();
    let s = statement(&query, &limits, &plan, 1).unwrap();
    assert_eq!(
        s.tables[1].shape.words().unwrap(),
        (2 + 2 * names.len()) * plan.sizes()[0].bins + 2 * names.len()
    );

    // Both tables fit separately, but exceed the combined word limit.
    let mut large = limits.clone();
    large.register_rows[0] = vec![20_000; 4];
    let sum = SumQuery::parse(&format!(
        "SELECT ?g (SUM(?v) AS ?t) WHERE {{ {{ SELECT DISTINCT ?p WHERE {{ {APPLIES} }} }}
            GRAPH ?w {{ ?p <urn:pay> ?v ; <urn:group> ?g }} }} GROUP BY ?g"
    ))
    .unwrap();
    let plan = sum.plan(&large, [42; 32]).unwrap();
    assert_eq!(
        statement(&sum, &large, &plan, 1).unwrap_err().0,
        "the tables are too large for this proof"
    );
}

#[test]
fn grouped_queries_require_explicit_columns_even_for_a_register_holder() {
    let query = SumQuery::parse(
        "SELECT ?g (COUNT(*) AS ?t) WHERE { GRAPH ?m { ?p <urn:a> <urn:b> }
        GRAPH ?w { ?p <urn:group> ?g } } GROUP BY ?g",
    )
    .unwrap();
    // A single supplied group also has a padding group in the plan.
    for groups in [&["x"][..], &["x", "y"]] {
        let mut limits = limits(4, groups);
        limits.fact_rows[1] = 0;
        for layout in [Layout::Cheapest, Layout::Rows, Layout::Columns] {
            limits.layout = layout;
            let plan = query.plan(&limits, [42; 32]).unwrap();
            for holder in [0, 1] {
                let result = statement(&query, &limits, &plan, holder);
                if layout == Layout::Columns {
                    result.unwrap();
                } else {
                    assert_eq!(
                        result.unwrap_err().0,
                        "set Limits::layout to Layout::Columns for grouped queries"
                    );
                }
            }
        }
    }
}

#[test]
fn placement_round_trips_in_the_witness_and_stays_out_of_the_journal() {
    let (witness, commitments) = witness(&pairs());
    let private = serde_json::to_vec(&witness).unwrap();
    let decoded: Witness = serde_json::from_slice(&private).unwrap();
    assert!(decoded.openings[0].placement.is_empty());
    assert_eq!(decoded.openings[1].placement.len(), 1);
    let journal = evaluate(&decoded).unwrap();
    assert_eq!(journal.commitments, commitments);
    let public = serde_json::to_string(&journal).unwrap();
    assert!(!public.contains("\"placement\""));
}

#[test]
fn the_host_fixture_is_current_without_building_the_guest() {
    let (commitments, mut witness): (Vec<[[u64; 4]; 3]>, Witness) = serde_json::from_str(
        include_str!("../../../zk/sparql-evaluator/host/tests/fixtures/mpc_input_holder.json"),
    )
    .unwrap();
    let journal = evaluate(&witness).unwrap();
    check_journal(
        &journal,
        &witness.credentials.request,
        &witness.statement,
        &commitments,
    )
    .unwrap();
    // The engine ignores bit 63 during lookup, but commits to the full word.
    witness.openings[0].parts[0][0] ^= 1 << 63;
    assert_eq!(
        evaluate(&witness).unwrap_err().0,
        "the register store does not encode the keys"
    );
}

fn why(change: impl FnOnce(&mut Witness)) -> &'static str {
    let (mut witness, _) = witness(&cases()[0]);
    change(&mut witness);
    evaluate(&witness).unwrap_err().0
}

#[test]
fn each_way_to_cheat_is_refused() {
    let credentials = "the credentials or the query are not accepted";
    // A claim that the issuer did not sign.
    let forged = why(|w| {
        let document = &mut w.credentials.dataset.credentials[1].document;
        *document = document.replace("28000", "98000");
    });
    assert_eq!(forged, credentials);
    // An issuer that the verifier did not list.
    let stranger = why(|w| {
        w.credentials.request.policy.authorization[0].public_key = SigningKey::from_bytes(&[8; 32])
            .verifying_key()
            .to_bytes()
            .to_vec();
    });
    assert_eq!(stranger, credentials);
    // The same credential twice.
    let twice = why(|w| {
        let again = w.credentials.dataset.credentials[1].clone();
        w.credentials.dataset.credentials.push(again);
    });
    assert_eq!(twice, credentials);
    // An encoding of other rows: the application is left out, or the pay credential.
    let without = |n: usize| why(|w| drop(w.credentials.dataset.credentials.remove(n)));
    assert_eq!(without(0), "the register store does not encode the keys");
    // The fact opening still has a bin for Ann even though her local match has a zero row.
    assert_eq!(without(1), "invalid table opening");
    // Another run puts keys elsewhere.
    let other_query = why(|w| w.credentials.request.query += " ");
    assert_eq!(
        other_query,
        "the request has another query than the statement"
    );
    let other_run = why(|w| w.statement.run = [43; 32]);
    assert_eq!(other_run, "the register store does not encode the keys");
    // The limits of the plan.
    let low_value = why(|w| match &mut w.statement.tables[1].shape {
        Shape::Fact { max_value, .. } => *max_value = 27_999,
        _ => unreachable!(),
    });
    assert_eq!(low_value, "a value is above the limit");
    for table in 0..2 {
        let few_rows = why(|w| match &mut w.statement.tables[table].shape {
            Shape::Fact { max_rows, .. }
            | Shape::Register { max_rows, .. }
            | Shape::OwnRegister { max_rows, .. } => *max_rows = 0,
        });
        assert_eq!(few_rows, "the holder has more rows than the plan allows");
    }
    // A table that is not mentioned, is there twice, or has the opening of another.
    let hidden = why(|w| {
        w.statement.tables.pop();
        w.openings.pop();
    });
    assert_eq!(hidden, "a row is for a table that is not in the statement");
    let repeated = why(|w| {
        w.statement.tables[0] = w.statement.tables[1].clone();
        w.openings[0] = w.openings[1].clone();
    });
    assert_eq!(repeated, "a table is in the statement twice");
    let missing = why(|w| drop(w.openings.pop()));
    assert_eq!(missing, "each shared table needs one opening");
    let swapped = why(|w| w.openings.swap(0, 1));
    assert_eq!(swapped, "a part has another length than the plan says");
    // Only the suffix of the fact table is shared over the prime field.
    let large = why(|w| {
        let Shape::Fact { bins, .. } = w.statement.tables[1].shape else {
            unreachable!()
        };
        w.openings[1].parts[0][2 * bins as usize] += (1 << 61) - 1;
    });
    assert_eq!(large, "a word is not a field element");
    let long = why(|w| w.openings[1].parts[1].push(0));
    assert_eq!(long, "a part has another length than the plan says");
    // An option that would publish credentials.
    let revealed =
        why(|w| w.credentials.request.policy.signature_mode = auth::SignatureMode::Revealed);
    assert_eq!(revealed, "signatures have to stay hidden");
}

/// The verifier compares every public part with its own.
#[test]
fn a_journal_about_something_else_is_refused() {
    let (witness, commitments) = witness(&cases()[0]);
    let journal = evaluate(&witness).unwrap();
    let request = &witness.credentials.request;
    let statement = &witness.statement;
    check_journal(&journal, request, statement, &commitments).unwrap();
    let other = "the proof is about something else";

    // The request ties the proof to the keys of the issuers.
    let mut own_key = request.clone();
    own_key.policy.authorization[0].public_key = SigningKey::from_bytes(&[8; 32])
        .verifying_key()
        .to_bytes()
        .to_vec();
    let mut nonce = request.clone();
    nonce.nonce[0] ^= 1;
    for (what, request) in [("key", &own_key), ("nonce", &nonce)] {
        let why = check_journal(&journal, request, statement, &commitments).unwrap_err();
        assert_eq!(why.0, other, "{what}");
    }

    let mut version = journal.clone();
    version.version += 1;
    let why = check_journal(&version, request, statement, &commitments).unwrap_err();
    assert_eq!(why.0, other);

    let mut holder = statement.clone();
    holder.holder += 1;
    let why = check_journal(&journal, request, &holder, &commitments).unwrap_err();
    assert_eq!(why.0, other);

    let mut changed = commitments.clone();
    changed[0][2][3] ^= 1;
    for commitments in [&changed[..], &commitments[..1], &[]] {
        let why = check_journal(&journal, request, statement, commitments).unwrap_err();
        assert_eq!(why.0, other);
    }
}

/// A holder lowers the total with a value that acts as a negative number.
#[test]
fn a_negative_value_is_refused() {
    const P: u64 = (1 << 61) - 1;
    let refused = why(|w| {
        let Shape::Fact { bins, .. } = w.statement.tables[1].shape else {
            unreachable!()
        };
        let parts = &mut w.openings[1].parts;
        let sum = |parts: &[Vec<u64>; 3], at: usize| parts.iter().fold(0, |s, p| (s + p[at]) % P);
        let at = (2 * bins as usize..parts[0].len())
            .find(|&at| sum(parts, at) == 29_500)
            .unwrap();
        parts[0][at] = (parts[0][at] + P - 79_500) % P;
        assert_eq!(sum(parts, at), P - 50_000);
    });
    assert_eq!(refused, "the values are not the sums of the rows");
}

/// Two queries with equal tables and sizes still have different plans.
#[test]
fn a_plan_without_the_source_of_the_query_is_refused() {
    let limits = limits(4, &[]);
    let text = format!("SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} {PAY} }}");
    let query = SumQuery::parse(&text).unwrap();
    let plan = query.plan(&limits, [42; 32]).unwrap();
    statement(&query, &limits, &plan, 1).unwrap();
    let bare = Plan::new(plan.query().clone(), *plan.run()).unwrap();
    let spaced = SumQuery::parse(&format!("{text} ")).unwrap();
    for (query, plan) in [(&query, &bare), (&spaced, &plan)] {
        let refused = statement(query, &limits, plan, 1).unwrap_err();
        assert_eq!(refused.0, "the plan is not the plan of this query");
    }
}

#[test]
fn new_plans_cannot_become_input_statements() {
    for (pattern, reason) in [
        (
            format!("{{ SELECT DISTINCT ?p ?v WHERE {{ {PAY} }} }} {APPLIES}"),
            "distinct facts",
        ),
        (format!("{PAY} MINUS {{ {APPLIES} }}"), "absent weights"),
        (
            format!("{PAY} FILTER NOT EXISTS {{ {APPLIES} }}"),
            "absent weights",
        ),
        (
            format!("{PAY} FILTER EXISTS {{ {APPLIES} }}"),
            "top-level FILTER",
        ),
        (
            format!("{PAY} {APPLIES} FILTER(?v > 1)"),
            "top-level FILTER",
        ),
    ] {
        let text = format!("SELECT (SUM(?v) AS ?t) WHERE {{ {pattern} }}");
        let query = SumQuery::parse(&text).unwrap();
        for facts in [vec![4, 0, 0, 0], vec![4; 4]] {
            let mut limits = limits(4, &[]);
            limits.fact_rows = facts;
            let plan = query.plan(&limits, [9; 32]).unwrap();
            for holder in [0, 1] {
                let err = statement(&query, &limits, &plan, holder).unwrap_err();
                assert_eq!(err.0, format!("the input proof does not cover {reason}"));
            }
        }
    }
}

/// What cannot be proved is refused before a run.
#[test]
fn statements_say_what_is_not_covered() {
    let refused = |query: &str, limits: Limits| {
        let query = SumQuery::parse(query).unwrap();
        let plan = query.plan(&limits, [42; 32]).unwrap();
        statement(&query, &limits, &plan, 1).unwrap_err().0
    };
    let pairs = format!("SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} {PAY} }}");
    assert_eq!(
        refused(&pairs, limits(20_000, &[])),
        "the table is too large for this proof"
    );
    // The words fit, but not together with the terms of the groups.
    let grouped = "SELECT ?g (SUM(?v) AS ?t) WHERE { GRAPH ?m { ?p <urn:applies> <urn:flat> }
        GRAPH ?w { ?p <urn:pay> ?v ; <urn:group> ?g } } GROUP BY ?g";
    let many_groups = |length: usize| {
        let terms: Vec<_> = (0..24_000).map(|n| format!("{n:0length$}")).collect();
        let terms: Vec<_> = terms.iter().map(String::as_str).collect();
        let mut limits = limits(4, &terms);
        limits.fact_rows = vec![4, 4];
        limits.register_rows = vec![vec![4, 0]];
        limits
    };
    let query = SumQuery::parse(grouped).unwrap();
    let short = many_groups(5);
    let plan = query.plan(&short, [42; 32]).unwrap();
    statement(&query, &short, &plan, 1).unwrap();
    assert_eq!(
        refused(grouped, many_groups(94)),
        "the tables are too large for this proof"
    );
    // The model's own admission does not cover these, and the printed text would hide it.
    for (path, covered) in [
        ("<urn:job>/<urn:next>", true),
        ("<urn:job>/<urn:next>+", true),
        ("<urn:next>*", true),
        ("<urn:job>/<urn:next>*", false),
        ("<urn:next>?/<urn:job>", false),
        ("^(<urn:job>/(<urn:next>|<urn:next>*))", false),
    ] {
        for body in [
            format!("?p {path} ?j . ?j <urn:pay> ?v"),
            format!("?p <urn:pay> ?v OPTIONAL {{ ?p {path} ?j }}"),
        ] {
            let text =
                format!("SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} GRAPH ?w {{ {body} }} }}");
            let query = SumQuery::parse(&text).unwrap();
            let limits = limits(4, &[]);
            let plan = query.plan(&limits, [42; 32]).unwrap();
            let why = statement(&query, &limits, &plan, 1).err().map(|e| e.0);
            let refused = "a path with an optional step in a sequence is not covered";
            assert_eq!(why, (!covered).then_some(refused), "{body}");
        }
    }
    // Every table reads a GRAPH block, and the credential relation refuses EXISTS beside GRAPH.
    for filter in [
        "EXISTS { ?p <urn:x> ?x }",
        "NOT EXISTS { ?p <urn:x> ?x }",
        "EXISTS { ?p <urn:x> ?x OPTIONAL { ?x <urn:y> ?y } }",
    ] {
        let query = format!(
            "SELECT (SUM(?v) AS ?t) WHERE {{ GRAPH ?m {{ ?p <urn:a> <urn:b> }}
             GRAPH ?w {{ ?p <urn:pay> ?v FILTER {filter} }} }}"
        );
        assert_eq!(
            refused(&query, limits(4, &[])),
            "the evaluator in the proof does not cover the query",
            "{filter}"
        );
    }
    // Brackets and the place of a filter survive in the text that the proof reads.
    for (body, printed) in [
        (
            "?p <urn:a> ?a ; <urn:b> ?b ; <urn:c> ?c BIND((?a + ?b) * ?c AS ?v)",
            "BIND((?a + ?b) * ?c AS ?v)",
        ),
        (
            "?p <urn:pay> ?v ; <urn:b> ?b ; <urn:c> ?c FILTER((?b - ?c) * 2 = 4)",
            "FILTER(((?b - ?c) * \"2\"",
        ),
        (
            "{ ?p <urn:pay> ?v OPTIONAL { ?p <urn:x> ?z } FILTER(!BOUND(?z)) } ?p <urn:y> ?z",
            "FILTER(!BOUND(?z)) } ?p <urn:y> ?z",
        ),
        (
            "{ ?p <urn:pay> ?v FILTER(!BOUND(?z)) } OPTIONAL { ?p <urn:x> ?z }",
            "FILTER(!BOUND(?z)) } OPTIONAL { ?p <urn:x> ?z",
        ),
    ] {
        let text = format!("SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} GRAPH ?w {{ {body} }} }}");
        let query = SumQuery::parse(&text).unwrap();
        let limits = limits(4, &[]);
        let plan = query.plan(&limits, [42; 32]).unwrap();
        let text = statement(&query, &limits, &plan, 1).unwrap().query;
        assert!(text.contains(printed), "{text}");
    }
    let two = format!(
        "SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} GRAPH ?n {{ ?p <urn:c> <urn:d> }} {PAY} }}"
    );
    let mut both = limits(4, &[]);
    both.register_rows.push(vec![4; 4]);
    assert_eq!(refused(&two, both), "only a query with one join is covered");
}

/// The dataset of the credential relation has a graph that names the issuers. Without the filter in
/// the query of the statement it gives a register row to a holder who has none.
#[test]
fn the_graph_of_issuers_gives_no_rows() {
    let query = "SELECT (SUM(?v) AS ?t) WHERE { GRAPH ?w { ?p <urn:pay> ?v }
        GRAPH ?m { VALUES ?p { <urn:ann> } MINUS { ?p <urn:banned> <urn:yes> } } }";
    let banned = "<urn:ann> <urn:banned> <urn:yes> .\n";
    let case = |claims: Vec<String>| Case {
        query: query.into(),
        limits: limits(4, &[]),
        claims,
    };
    let (mut forged, _) = witness(&case(vec![pay("ann", "5")]));
    let (honest, _) = witness(&case(vec![pay("ann", "5") + banned]));
    evaluate(&honest).unwrap();
    forged.credentials.dataset = honest.credentials.dataset;
    let why = evaluate(&forged).unwrap_err().0;
    assert_eq!(why, "the register store does not encode the keys");
}

/// A small generator, so that a failure can be repeated from the number of its case.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % bound as u64) as usize
    }
}

/// The rows skip the credentials here, so that tables can be full and many keys compete for the bins.
#[test]
fn random_tables_are_encoded_as_the_engine_does_it() {
    let int = |n: usize| format!("\"{n}\"^^<{INTEGER}>");
    let once = format!("{{ SELECT DISTINCT ?p WHERE {{ {APPLIES} }} }}");
    let grouped = "GRAPH ?w { ?p <urn:pay> ?v ; <urn:group> ?g }";
    let mut full_registers = 0;
    for case in 0..72 {
        let random = &mut Random(case);
        let distinct = case % 2 == 0;
        let register = if distinct { &once } else { APPLIES };
        let (counts, grouped, text) = match case % 3 {
            0 => (
                false,
                false,
                format!("SELECT (SUM(?v) AS ?t) WHERE {{ {register} {PAY} }}"),
            ),
            1 => (
                false,
                true,
                format!("SELECT ?g (SUM(?v) AS ?t) WHERE {{ {register} {grouped} }} GROUP BY ?g"),
            ),
            _ => (
                true,
                true,
                format!("SELECT ?g (COUNT(?v) AS ?t) WHERE {{ {register} {grouped} }} GROUP BY ?g"),
            ),
        };
        let query = SumQuery::parse(&text).unwrap();
        let holders = 1 + random.below(3);
        let holder = random.below(holders);
        let mut size = |sizes: &[usize]| -> Vec<usize> {
            (0..holders)
                .map(|_| sizes[random.below(sizes.len())])
                .collect()
        };
        let mut limits = Limits {
            fact_rows: size(if grouped {
                &[0, 1, 7, 200]
            } else {
                &[0, 1, 30, 4096]
            }),
            register_rows: vec![size(&[0, 1, 2, 30, 1000, 4096])],
            max_value: 1_000_000,
            groups: vec![],
            layout: if grouped {
                Layout::Columns
            } else {
                Layout::Cheapest
            },
        };
        // Every table needs a holder, and this one needs a part of some table.
        limits.fact_rows[holder] = limits.fact_rows[holder].max(1);
        let other = random.below(holders);
        limits.register_rows[0][other] = limits.register_rows[0][other].max(1);
        for g in 0..if grouped { 1 + random.below(32) } else { 0 } {
            limits.groups.push(format!("<urn:g{g}>").parse().unwrap());
        }
        let run = std::array::from_fn(|_| random.below(256) as u8);
        let plan = query.plan(&limits, run).unwrap();
        let statement = statement(&query, &limits, &plan, holder).unwrap();

        // Few names give many duplicates, and many names fill the tables with distinct keys.
        let names = [3, 300, 1 << 30][random.below(3)];
        let mut rows = vec![];
        let mut expected = HolderRows {
            source: plan.source().copied(),
            fact: vec![],
            registers: vec![vec![]],
        };
        for table in &statement.tables {
            let mut seen = std::collections::BTreeSet::new();
            let limit = match table.number {
                0 => limits.register_rows[0][holder],
                _ => limits.fact_rows[holder],
            };
            let count = if random.below(2) == 0 {
                limit
            } else {
                random.below(limit + 1)
            };
            for _ in 0..count {
                let name = random.below(names);
                let term = format!("<urn:k{name}>");
                let keys = JoinKey::of_term(&term);
                let mut row = vec![None; 4];
                row[0] = Some(int(table.number as usize));
                match &table.shape {
                    Shape::Register { key, .. } | Shape::OwnRegister { key, .. } => {
                        if distinct && !seen.insert(name) {
                            continue;
                        }
                        row[key[0] as usize] = Some(term);
                        expected.registers[0].push(RegisterRow {
                            key: keys,
                            amount: 1,
                        });
                    }
                    Shape::Fact {
                        key, group, value, ..
                    } => {
                        let number = random.below(1_000_001);
                        let in_group = random.below(limits.groups.len().max(1));
                        row[key[0] as usize] = Some(term);
                        row[value.unwrap() as usize] = Some(int(number));
                        if let Some(at) = group {
                            row[*at as usize] = Some(format!("<urn:g{in_group}>"));
                        }
                        expected.fact.push(FactRow {
                            keys: vec![keys],
                            group: in_group,
                            value: if counts { 1 } else { number as u64 },
                        });
                    }
                }
                rows.push(row);
            }
        }
        full_registers += usize::from(expected.registers[0].len() == 4096);
        // SPARQL results come in another order than the holder's rows.
        for i in (1..rows.len()).rev() {
            rows.swap(i, random.below(i + 1));
        }
        let (commitments, mut openings) = share(&plan, holder, &expected);
        let sha256 = |bytes: &[u8]| Sha256::digest(bytes).into();
        let opened = check_openings(&statement, &rows, &openings, sha256)
            .unwrap_or_else(|e| panic!("case {case}: {}", e.0));
        assert_eq!(opened, commitments, "case {case}");

        let table = random.below(openings.len());
        let part = &mut openings[table].parts[random.below(3)];
        let at = random.below(part.len());
        part[at] ^= 1 << random.below(64);
        assert!(
            check_openings(&statement, &rows, &openings, sha256).is_err(),
            "case {case}: a changed bit in table {table} at {at}"
        );
    }
    assert!(full_registers > 0);
}

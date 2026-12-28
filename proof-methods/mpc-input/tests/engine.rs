//! The relation against what the MPC engine really sends, and one change for each way to cheat.

mod support;

use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};
use sparq_core::Graph;
use sparq_mpc::three_party::sparql::{Limits, SumQuery};
use sparq_mpc::three_party::{
    FactRow, HolderRows, JoinKey, Plan, RegisterRow, connect_holder, share_rows_with_openings,
};
use sparq_mpc_input::{Opening, Own, Shape, Witness, check_journal, check_openings, evaluate};
use sparq_mpc_proved_input::statement;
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
        groups: groups
            .iter()
            .map(|g| format!("<urn:{g}>").parse().unwrap())
            .collect(),
    }
}

/// The witness of holder 1, with the commitments that the parties agreed on.
fn witness(case: &Case) -> (Witness, Vec<[[u64; 4]; 3]>) {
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
    let (commitments, openings) = share(&plan, 1, &rows);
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

/// Runs the holder against three sinks that read and forget.
fn share(plan: &Plan, holder: usize, rows: &HolderRows) -> Shared {
    let sinks: Vec<_> = (0..3)
        .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let at: Vec<String> = sinks
        .iter()
        .map(|s| s.local_addr().unwrap().to_string())
        .collect();
    let readers: Vec<_> = sinks
        .into_iter()
        .map(|sink| {
            std::thread::spawn(move || {
                let (mut stream, _) = sink.accept().unwrap();
                std::io::copy(&mut stream, &mut std::io::sink()).unwrap()
            })
        })
        .collect();
    let mut links = connect_holder(
        holder,
        [&at[0], &at[1], &at[2]],
        std::time::Duration::from_secs(60),
    )
    .unwrap();
    let (commitments, openings) = share_rows_with_openings(plan, holder, rows, &mut links).unwrap();
    for link in links {
        link.finish().unwrap();
    }
    for reader in readers {
        assert!(reader.join().unwrap() > 0);
    }
    let openings = openings.into_iter().map(|o| Opening {
        salts: o.salts,
        parts: o.parts,
    });
    (commitments, openings.collect())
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
         GRAPH ?m { VALUES ?p { <urn:j1> } FILTER NOT EXISTS { ?p <urn:pay> ?x } } }"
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
    // all four equations for Ann, the only key in the first credential.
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
    let Shape::Register { bins, step, .. } = original.statement.tables[0].shape else {
        unreachable!()
    };
    let start = (4 * ((bins - 1) * step / 64) + 128) as usize;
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
fn the_largest_documented_row_and_group_limits_fit() {
    let names: Vec<String> = (0..32).map(|i| format!("g{i}")).collect();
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
        66 * plan.sizes()[0].bins + 64
    );

    // Pairs with that many values and the largest register are too much for one proof.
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

    // Even a register-only holder needs a statement for a supported query.
    let mut over = limits;
    over.fact_rows[1] = 0;
    over.groups.push("<urn:extra>".parse().unwrap());
    let plan = query.plan(&over, [42; 32]).unwrap();
    assert_eq!(
        statement(&query, &over, &plan, 1).unwrap_err().0,
        "the query has more groups than this proof covers"
    );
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
    // Ann matches locally, so the row is already zero even with her pay.
    assert_eq!(without(1), "the values are not the sums of the rows");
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
    // Options that would publish or mix credentials.
    let revealed =
        why(|w| w.credentials.request.policy.signature_mode = auth::SignatureMode::Revealed);
    assert_eq!(revealed, "signatures have to stay hidden");
    let merged =
        why(|w| w.credentials.request.policy.mapping = auth::Mapping::ScopedCanonicalUnion);
    assert_eq!(merged, "each credential needs its own graph");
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

/// What cannot be proved is refused before a run.
#[test]
fn statements_say_what_is_not_covered() {
    let refused = |query: &str, limits: Limits| {
        let query = SumQuery::parse(query).unwrap();
        let plan = query.plan(&limits, [42; 32]).unwrap();
        statement(&query, &limits, &plan, 1).unwrap_err().0
    };
    let names: Vec<String> = (0..33).map(|i| format!("g{i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let grouped = "SELECT ?g (COUNT(*) AS ?t) WHERE { GRAPH ?m { ?p <urn:a> <urn:b> }
        GRAPH ?w { ?p <urn:group> ?g } } GROUP BY ?g";
    assert_eq!(
        refused(grouped, limits(4, &names)),
        "the query has more groups than this proof covers"
    );
    let pairs = format!("SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} {PAY} }}");
    assert_eq!(
        refused(&pairs, limits(20_000, &[])),
        "the table is too large for this proof"
    );
    let nested = "SELECT (SUM(?v) AS ?t) WHERE { GRAPH ?m { ?p <urn:a> <urn:b> }
        GRAPH ?w { ?p <urn:pay> ?v
            FILTER EXISTS { ?p <urn:x> ?x OPTIONAL { ?x <urn:y> ?y } } } }";
    assert_eq!(
        refused(nested, limits(4, &[])),
        "the evaluator in the proof does not cover the query"
    );
    // The printer loses the brackets of the first two, and moves the filters of the others outwards.
    for body in [
        "?p <urn:a> ?a ; <urn:b> ?b ; <urn:c> ?c BIND((?a + ?b) * ?c AS ?v)",
        "?p <urn:pay> ?v ; <urn:b> ?b ; <urn:c> ?c FILTER((?b - ?c) * 2 = 4)",
        "{ ?p <urn:pay> ?v OPTIONAL { ?p <urn:x> ?z } FILTER(!BOUND(?z)) } ?p <urn:y> ?z",
        "{ ?p <urn:pay> ?v FILTER(!BOUND(?z)) } OPTIONAL { ?p <urn:x> ?z }",
    ] {
        let query = format!("SELECT (SUM(?v) AS ?t) WHERE {{ {APPLIES} GRAPH ?w {{ {body} }} }}");
        assert_eq!(
            refused(&query, limits(4, &[])),
            "the text of the query has another meaning than the query"
        );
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
        GRAPH ?m { VALUES ?p { <urn:ann> } FILTER NOT EXISTS { ?p <urn:banned> <urn:yes> } } }";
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

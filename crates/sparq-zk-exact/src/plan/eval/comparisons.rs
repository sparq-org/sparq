//! Expression comparisons on allocated cells, independently of query folding,
//! public suffixes and the order in which the rows are released.
use super::*;
use crate::plan::Expr;
use ark_relations::gr1cs::ConstraintSystem;
use oxrdf::{Literal, Term};
use sparq_engine::{query_with_budget, QueryBudget};

fn cell(cs: &Cs, term: &Term) -> Cell {
    let [id, kind, value] = promotion::encode(term)
        .unwrap()
        .map(|w| alloc(cs, w).unwrap());
    if let Term::Literal(l) = term {
        if l.datatype() == oxrdf::vocab::xsd::DATE_TIME {
            let zoned = l.value().ends_with('Z') || l.value()[19..].contains(['+', '-']);
            assert_eq!(
                kind.value().unwrap(),
                Fr::from(if zoned { DATETIME } else { LOCAL_TIME }),
                "{l}"
            );
        }
    }
    Cell {
        id,
        kind,
        value,
        sure: false,
    }
}

#[test]
fn all_pairs_match_canonical_expressions() {
    let terms = [
        "<urn:resource>",
        "0",
        "1.0",
        "'01'^^xsd:integer",
        "'1'^^xsd:double",
        "'a'",
        "'a'@en",
        "'b'@en",
        "'a'@fr",
        "true",
        "'1'^^xsd:boolean",
        "'1970-01-01'^^xsd:date",
        "'0001-01-01T00:00:00+14:00'^^xsd:dateTime",
        "'0001-01-01T00:00:00'^^xsd:dateTime",
        "'1969-12-31T18:30:00-05:30'^^xsd:dateTime",
        "'1970-01-01T00:00:00'^^xsd:dateTime",
        "'1970-01-01T00:00:00.001Z'^^xsd:dateTime",
        "'1970-01-01T14:00:00+14:00'^^xsd:dateTime",
        "'9999-12-31T23:59:59.999'^^xsd:dateTime",
        "'9999-12-31T23:59:59.999-14:00'^^xsd:dateTime",
        "'1970-01-01T00:00:00Z'^^xsd:dateTimeStamp",
        "'PT0S'^^xsd:dayTimeDuration",
        "'PT1H'^^xsd:dayTimeDuration",
        "'a'^^<urn:unknown>",
        "'b'^^<urn:unknown>",
    ];
    let query = format!(
        "VERSION '1.2' PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
         SELECT ?a ?b (?a = ?b AS ?eq) (?a != ?b AS ?ne)
            (?a < ?b AS ?lt) (?a <= ?b AS ?le) (?a > ?b AS ?gt) (?a >= ?b AS ?ge)
            (?a IN (?b) AS ?hit) (sameTerm(?a, ?b) AS ?same)
         {{ VALUES ?a {{ {values} }} VALUES ?b {{ {values} }} }}",
        values = terms.join(" ")
    );
    let native = query_with_budget(
        &sparq_core::Graph::new(),
        &query,
        &QueryBudget {
            canonical_answers: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(native.rows.len(), terms.len() * terms.len());
    let var = |v| Expr::Term(Atom::Var(v));
    let cmp = |op| Test::Compare(op, var(0), var(1), Default::default());
    let tests = [
        cmp(Comparison::Eq),
        Test::Not(Box::new(cmp(Comparison::Eq))),
        cmp(Comparison::Lt),
        cmp(Comparison::Le),
        cmp(Comparison::Gt),
        cmp(Comparison::Ge),
        Test::In(var(0), vec![var(1)]),
        cmp(Comparison::Same),
    ];
    let db = Database::default();
    for pair in native.rows {
        let [Some(a), Some(b), expected @ ..] = pair.as_slice() else {
            panic!("missing operand")
        };
        let cs = ConstraintSystem::new_ref();
        let mut row = Row::unit();
        row.cells.insert(0, cell(&cs, a));
        row.cells.insert(1, cell(&cs, b));
        assert_eq!(tests.len(), expected.len());
        for (test, result) in tests.iter().zip(expected) {
            let Truth(defined, truth) = db.test(test, &row, None).unwrap();
            let actual = defined
                .value()
                .unwrap()
                .then(|| Term::from(Literal::from(truth.value().unwrap())));
            assert_eq!(&actual, result, "{a} {test:?} {b}");
        }
        assert!(cs.is_satisfied().unwrap(), "{a} and {b}");
    }
}

#[test]
fn a_shared_instant_does_not_merge_filter_identities() {
    let cs = ConstraintSystem::new_ref();
    let [local, mut zoned, mut offset] = [
        "2024-01-01T00:00:00",
        "2024-01-01T00:00:00Z",
        "2024-01-01T03:00:00+03:00",
    ]
    .map(|s| {
        cell(
            &cs,
            &Literal::new_typed_literal(s, oxrdf::vocab::xsd::DATE_TIME).into(),
        )
    });
    // Share the actual value wire. Two rows also share their kind wire.
    assert_eq!(local.value.value(), zoned.value.value());
    assert_eq!(local.value.value(), offset.value.value());
    zoned.value = local.value.clone();
    offset.value = local.value.clone();
    offset.kind = zoned.kind.clone();
    let db = Database {
        registry: true,
        ..Default::default()
    };
    let rows = [local, zoned.clone(), offset, zoned.clone()].map(|x| {
        let mut row = Row::unit();
        row.cells.insert(0, x);
        row.cells.insert(1, zoned.clone());
        row
    });
    for (cmp, expected) in [
        (Comparison::Eq, [true; 4]),
        (Comparison::Same, [false, true, false, true]),
    ] {
        let t = Test::Compare(
            cmp,
            Expr::Term(Atom::Var(0)),
            Expr::Term(Atom::Var(1)),
            Default::default(),
        );
        let mut found = rows.clone();
        db.filter(&mut found, &t, &Row::unit(), None).unwrap();
        assert_eq!(found.map(|r| r.live.value().unwrap()), expected);
    }
    assert!(cs.is_satisfied().unwrap());
}

#[test]
fn opaque_and_duration_cells_only_match_by_identity() {
    use oxrdf::vocab::xsd;
    let cs = ConstraintSystem::new_ref();
    let typed = |s, dt| cell(&cs, &Literal::new_typed_literal(s, dt).into());
    // This decimal is valid, but finer than the signed table can encode.
    let opaque = typed("0.0000000000000000001", xsd::DECIMAL);
    let offset = typed("PT1H", xsd::DAY_TIME_DURATION);
    assert_eq!(opaque.kind.value().unwrap(), Fr::from(OTHER));
    assert_eq!(offset.kind.value().unwrap(), Fr::from(DURATION));
    let tagged = cell(
        &cs,
        &Literal::new_language_tagged_literal("a", "en")
            .unwrap()
            .into(),
    );
    let eq = |a: &Cell, b: &Cell| {
        let Truth(ok, yes) = a.compare(&Comparison::Eq, b, &Bit::TRUE).unwrap();
        ok.value().unwrap().then(|| yes.value().unwrap())
    };
    for x in [&opaque, &offset] {
        assert_eq!(eq(x, x), Some(true));
        for resource in [Cell::graph(0), Cell::iri(constant(2))] {
            assert_eq!(eq(x, &resource), Some(false));
            assert_eq!(eq(&resource, x), Some(false));
        }
        for other in [&Cell::empty(), &tagged, &typed("0", xsd::INTEGER)] {
            assert_eq!(eq(x, other), None);
            assert_eq!(eq(other, x), None);
        }
    }
    assert_eq!(eq(&opaque, &offset), None);
    assert_eq!(eq(&offset, &opaque), None);
    assert!(cs.is_satisfied().unwrap());
}

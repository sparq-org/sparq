//! The ORDER BY comparator is a total preorder over every kind of term, checked over all
//! ordered triples of a pool. A pair the comparator places by value next to a pair of the
//! same kind that it places by lexical form gives a cycle, and `slice::sort_by` may panic
//! on a comparator with a cycle, so this is a crash guard and not only a sort-order check.
use super::*;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn typed(lexical: &str, datatype: &str) -> Term {
    let iri = if datatype.contains(':') {
        datatype.to_owned()
    } else {
        format!("{XSD}{datatype}")
    };
    Term::Literal(Literal::new_typed_literal(
        lexical,
        oxrdf::NamedNode::new(iri).unwrap(),
    ))
}

/// Valid and ill-typed `xsd:boolean` literals, with lexicals on both sides of the valid ones.
fn booleans() -> Vec<Term> {
    [
        "0", "1", "false", "true", "", " true", "2", "TRUE", "maybe", "yes",
    ]
    .iter()
    .map(|lexical| typed(lexical, "boolean"))
    .collect()
}

/// Every term class and literal kind, each datatype with both valid and ill-typed lexicals.
fn pool() -> Vec<Term> {
    let mut out = booleans();
    for (datatype, lexicals) in [
        ("integer", "0 -0 +1 1 2 10 -3 9007199254740992 9007199254740993 170141183460469231731687303715884105728 abc 1.5 11x"),
        ("byte", "1 127 128 1000"),
        ("nonNegativeInteger", "-1 0 99999999999999999999999999999999999999999"),
        ("decimal", "1.0 1.5 0.1 0.1000000000000000055511151231257827 1.7014118346046923173168730371588410573 1.70141183460469231731687303715884105727 1.70141183460469231731687303715884105728 1701411834604692317316873037158841057.27 1701411834604692352734621658681180161 1e0 1.2.3 ."),
        ("double", "NaN INF -INF -0.0 0 1 0.1 1.5E0 9007199254740992 1.7014118346046923 1.7014118346046924E36 inf 1,5"),
        ("float", "NaN INF -INF -0.0 0.1 16777217 1E39 nan"),
        // One instant in three spellings, a floating time lexically between two of them,
        // the +-14h window edges, 24:00, sub-second digits, and ill-typed lexicals.
        ("dateTime", "2024-03-15T12:00:00-01:00 2024-03-15T14:00:00+01:00 2024-03-15T13:00:00Z 2024-03-15T13:00:00 2024-03-15T13:00:00.5 2024-03-16T03:00:00 2024-03-16T03:00:01 2024-03-14T23:00:00Z 2024-03-15T24:00:00 -0044-03-15T00:00:00Z 2024-02-30T00:00:00Z 2024-03-15 garbage"),
        ("dateTimeStamp", "2024-03-15T13:00:00Z 2024-03-15T13:00:00"),
        ("date", "2024-03-15 2024-03-15Z 2024-03-15+14:00 2024-03-15-14:00 2024-03-16 2024-13-01 x"),
        ("time", "13:00:00 13:00:00Z 14:00:00+01:00 12:30:00 24:00:00 25:00:00 noon"),
        ("duration", "P1Y P12M P1M P30D PT1H PT60M P1 x"),
        ("dayTimeDuration", "PT1H PT60M P1D PT24H P1Y"),
        ("yearMonthDuration", "P1Y P12M P1D"),
        ("gYear", "2024 -0001 24"),
        ("string", "1 2 10 true maybe a A"),
        ("http://ex/unknown", "1 10 2 true x"),
        ("http://www.w3.org/2001/XMLSchema#notAType", "1 x"),
    ] {
        out.extend(lexicals.split(' ').map(|lexical| typed(lexical, datatype)));
    }
    out.push(typed(" 7", "integer"));
    out.push(typed("", "string"));
    out.push(typed("", "dateTime"));
    for (value, tag) in [
        ("a", "en"),
        ("a", "EN"),
        ("a", "fr"),
        ("1", "en"),
        ("b", "en-GB"),
    ] {
        out.push(Term::Literal(
            Literal::new_language_tagged_literal(value, tag).unwrap(),
        ));
    }
    for direction in [oxrdf::BaseDirection::Ltr, oxrdf::BaseDirection::Rtl] {
        for value in ["a", "b"] {
            out.push(Term::Literal(
                Literal::new_directional_language_tagged_literal(value, "en", direction).unwrap(),
            ));
        }
    }
    let iri = |s: &str| oxrdf::NamedNode::new(s).unwrap();
    out.push(iri("http://ex/a").into());
    out.push(iri("http://ex/b").into());
    // A triple term is ordered by its components, so it inherits any object-order defect.
    let mut objects = booleans();
    objects.push(typed("10", "integer"));
    objects.push(typed("2", "integer"));
    objects.push(typed("2024-03-15T13:00:00", "dateTime"));
    objects.push(typed("2024-03-15T12:00:00-01:00", "dateTime"));
    objects.push(typed("2024-03-15T14:00:00+01:00", "dateTime"));
    for object in objects {
        out.push(Term::Triple(Box::new(oxrdf::Triple::new(
            iri("http://ex/s"),
            iri("http://ex/p"),
            object,
        ))));
    }
    out
}

/// Every violation of reflexivity, antisymmetry and transitivity of `cmp` over `0..n`.
/// Transitivity is checked on `<=`, which also requires `Equal` to be an equivalence.
fn violations(
    n: usize,
    cmp: impl Fn(usize, usize) -> Ordering,
    show: impl Fn(usize) -> String,
) -> Vec<String> {
    let order: Vec<Vec<Ordering>> = (0..n)
        .map(|i| (0..n).map(|j| cmp(i, j)).collect())
        .collect();
    let mut out = Vec::new();
    for i in 0..n {
        if order[i][i] != Ordering::Equal {
            out.push(format!("reflexivity: {}", show(i)));
        }
        for j in 0..n {
            if order[i][j] != order[j][i].reverse() {
                out.push(format!("antisymmetry: {} / {}", show(i), show(j)));
            }
            for k in 0..n {
                if order[i][j] != Ordering::Greater
                    && order[j][k] != Ordering::Greater
                    && order[i][k] == Ordering::Greater
                {
                    out.push(format!("cycle: {} <= {} <= {}", show(i), show(j), show(k)));
                }
            }
        }
    }
    out
}

fn assert_lawful(values: &[Value]) {
    let bad = violations(
        values.len(),
        |i, j| compare_values(&values[i], &values[j]).unwrap_or(Ordering::Equal),
        |i| value_key(&values[i]),
    );
    assert!(
        bad.is_empty(),
        "{} violations, first: {:#?}",
        bad.len(),
        &bad[..bad.len().min(12)]
    );
}

#[test]
fn booleans_are_totally_ordered() {
    let mut values: Vec<Value> = booleans().into_iter().map(Value::Term).collect();
    values.extend([Value::Bool(false), Value::Bool(true)]);
    assert_lawful(&values);
}

/// Valid booleans keep `false < true` and stay between numerics and dateTimes. Ill-typed
/// ones sort with the other ill-typed literals, after every valid boolean.
#[test]
fn ill_typed_booleans_sort_with_other_ill_typed_literals() {
    let v = |lexical, datatype| Value::Term(typed(lexical, datatype));
    let sorted = [
        v("2", "integer"),
        v("0", "boolean"),
        v("1", "boolean"),
        v("2024-03-15T13:00:00Z", "dateTime"),
        v("a", "string"),
        v("abc", "integer"),
        v("garbage", "dateTime"),
        v("maybe", "boolean"),
    ];
    for pair in sorted.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        assert_eq!(
            compare_values(a, b),
            Some(Ordering::Less),
            "{} {}",
            value_key(a),
            value_key(b)
        );
    }
    for (a, b) in [("0", "false"), ("1", "true")] {
        assert_eq!(
            compare_values(&v(a, "boolean"), &v(b, "boolean")),
            Some(Ordering::Equal)
        );
    }
}

#[test]
fn every_term_kind_is_totally_ordered() {
    let mut values: Vec<Value> = pool().into_iter().map(Value::Term).collect();
    values.push(Value::Term(oxrdf::BlankNode::new("b0").unwrap().into()));
    values.push(Value::Term(oxrdf::BlankNode::new("b1").unwrap().into()));
    // Computed values, which carry no RDF literal.
    values.extend([
        Value::Unbound,
        Value::Error,
        Value::Bool(false),
        Value::Bool(true),
        Value::Num(Num::Int(1)),
        Value::Num(Num::Dec(Dec { mant: 15, scale: 1 })),
        Value::Num(Num::Float(0.1)),
        Value::Num(Num::Double(f64::NAN)),
        Value::Num(Num::Double(-0.0)),
    ]);
    assert_lawful(&values);
    let strict = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..crate::QueryBudget::unlimited()
    };
    budget::with_budget(&strict, || assert_lawful(&values));
}

/// Window functions sort with their own comparator over result terms.
#[cfg(feature = "window-functions")]
#[test]
fn window_order_is_total() {
    let mut terms: Vec<Option<Term>> = pool().into_iter().map(Some).collect();
    terms.push(None);
    terms.push(Some(oxrdf::BlankNode::new("b0").unwrap().into()));
    let bad = violations(
        terms.len(),
        |i, j| crate::window::cmp_terms(terms[i].as_ref(), terms[j].as_ref()),
        |i| format!("{:?}", terms[i]),
    );
    assert!(bad.is_empty(), "{:#?}", &bad[..bad.len().min(12)]);
}

/// Stored terms sort through precomputed key cells (numeric, temporal, IRI and string
/// fast paths). Every pair must sort as the comparator says, in the full sort and in the
/// bounded top-k selection, so the laws checked above hold for those paths too.
#[test]
fn sort_paths_agree_with_the_comparator_on_every_stored_pair() {
    let terms = pool();
    let mut text = String::new();
    for (i, term) in terms.iter().enumerate() {
        text.push_str(&format!("<http://ex/s{i}> <http://ex/v> {term} .\n"));
    }
    let graph = Graph::load_str(&text, "n-triples").unwrap();
    let local = LocalVocab::default();
    let x = Variable::new("x").unwrap();
    let ids: Vec<Id> = terms
        .iter()
        .map(|t| graph.id_of(t).unwrap_or_else(|| panic!("{t} is stored")))
        .collect();
    for (i, a) in terms.iter().enumerate() {
        for (j, b) in terms.iter().enumerate() {
            let want =
                match compare_values(&Value::Term(a.clone()), &Value::Term(b.clone())).unwrap() {
                    // A stable sort keeps the input order of a tie.
                    Ordering::Less | Ordering::Equal => [ids[i], ids[j]],
                    Ordering::Greater => [ids[j], ids[i]],
                };
            for limit in [None, Some(1)] {
                let rows = [ids[i], ids[j]].map(|id| Row::from_slice(&[id])).to_vec();
                let mut bindings = Bindings::unsorted(vec![x.clone()], rows);
                let order = [OrderExpression::Asc(Expression::Variable(x.clone()))];
                order_bindings(&graph, &local, &mut bindings, &order, limit).unwrap();
                let got: Vec<Id> = bindings.rows.iter().map(|r| r[0]).collect();
                assert_eq!(
                    got,
                    want[..limit.unwrap_or(2)],
                    "{a} / {b}, limit {limit:?}"
                );
            }
        }
    }
}

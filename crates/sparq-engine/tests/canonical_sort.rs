#![cfg(feature = "canonical-answers")]

use oxrdf::{Literal, Term};
use sparq_core::Graph;
use sparq_engine::canonical::row_order;
use sparq_engine::{query, query_with_budget, QueryBudget};
use std::collections::HashSet;
use std::fmt::Write;
use std::ops::ControlFlow;

type Row = Vec<Option<Term>>;

fn canonical() -> QueryBudget {
    QueryBudget {
        canonical_answers: true,
        ..Default::default()
    }
}

/// `SPARQ_FULL_DIFFERENTIALS` runs every combination of the large data. The suites after a merge
/// set it. Without it the combinations take turns there; the small data always runs all of them.
fn full_differentials() -> bool {
    std::env::var_os("SPARQ_FULL_DIFFERENTIALS").is_some_and(|v| !v.is_empty())
}

// Shuffle complete copies of the domain, so even the small cases cover every group.
fn data(n: usize, domain: &[&str]) -> Graph {
    let mut state = n as u64 + 29;
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    let mut objects = domain.to_vec();
    let mut ttl = String::from("@prefix xsd:<http://www.w3.org/2001/XMLSchema#> .\n");
    for i in 0..n {
        if i % domain.len() == 0 {
            for j in (1..objects.len()).rev() {
                objects.swap(random() % (j + 1), j);
            }
        }
        let key = objects[i % objects.len()];
        let id = random() % 37;
        writeln!(ttl, "<urn:{id:02}:{i}> <urn:p> {key} .").unwrap();
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

fn check_rows(query: &str, actual: &[Row], expected: &[Row]) {
    assert_eq!(actual.len(), expected.len(), "{query}");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(a, e, "{query} at row {i}");
    }
}

const DOMAIN: &[&str] = &[
    "<urn:null>",
    "_:x",
    "_:y",
    "<urn:i>",
    "<urn:i!>",
    r#""-INF"^^xsd:float"#,
    "-7",
    "1",
    r#""01"^^xsd:int"#,
    "1.0",
    "0.1",
    "1e-1",
    "9007199254740993",
    "9007199254740992e0",
    r#""a""#,
    r#""\n""#,
    "true",
    r#""1"^^xsd:boolean"#,
    r#""2021-05-01T00:00:00.1"^^xsd:dateTime"#,
    r#""2021-05-01T01:00:00.10+01:00"^^xsd:dateTime"#,
    r#""2021-05-01T00:00:00.10000001Z"^^xsd:dateTime"#,
    r#""2019-01-01"^^xsd:date"#,
    r#""2019-01-01Z"^^xsd:date"#,
    r#""2019-01-01+01:00"^^xsd:date"#,
    r#""a"@FR"#,
    r#""a"@en"#,
    r#""b"@de"#,
    r#""2022-01-01T00:00:00Z"^^xsd:dateTimeStamp"#,
    r#""NaN"^^xsd:double"#,
    r#""bad"^^xsd:date"#,
    r#""-4"^^xsd:unsignedInt"#,
    r#""z"^^<urn:other>"#,
    "<<( _:y <urn:q> 1 )>>",
    "<<( _:x <urn:q> 1 )>>",
    "<<( <urn:t> <urn:q> 10 )>>",
    "<<( <urn:t> <urn:q> 2 )>>",
    "<<( <urn:t> <urn:q> <<( _:x <urn:q> 2 )>> )>>",
];

#[test]
fn randomized_order_matches_reference_across_sort_and_slice_thresholds() {
    let body = r#" ?tie ?v WHERE {
        ?s <urn:p> ?raw
        BIND(IF(sameTerm(?raw, <urn:null>), 1/0, ?raw) AS ?v)
        BIND(SUBSTR(STR(?s), 5, 2) AS ?tie)
    }"#;
    // Integer key construction starts at 256 rows, parallel work at 50,000.
    for n in [127, 257, 1_031, 50_003] {
        let graph = data(n, DOMAIN);
        let input = query(&graph, &format!("SELECT{body}")).unwrap().rows;
        assert_eq!(input.len(), n);
        assert!(input.iter().any(|r| r[1].is_none()));
        assert!(input.iter().any(|r| matches!(r[1], Some(Term::Triple(_)))));
        for desc in [false, true] {
            let mut reference = input.clone();
            reference.sort_by(|a, b| row_order(a, b, Some(&[(1, desc)])));
            let key = if desc { "DESC(?v)" } else { "ASC(?v)" };
            for distinct in [false, true] {
                if distinct {
                    let mut seen = HashSet::new();
                    reference.retain(|row| seen.insert(row.clone()));
                    if n > 2_000 {
                        assert!(reference.len() < n);
                    }
                }
                let modifier = if distinct { " DISTINCT" } else { "" };
                let ordered = format!("SELECT{modifier}{body} ORDER BY {key}");
                for (offset, limit) in
                    [(0, None), (3, Some(13)), (5, Some(1_019)), (5, Some(1_020))]
                {
                    // Cross both sides of the top-k cap even with OFFSET.
                    if offset == 5 && !(1_024..2_000).contains(&n) {
                        continue;
                    }
                    let turn = (desc != distinct) == limit.is_some();
                    if n > 2_000 && !turn && !full_differentials() {
                        continue;
                    }
                    let q = match limit {
                        Some(k) => format!("{ordered} OFFSET {offset} LIMIT {k}"),
                        None => ordered.clone(),
                    };
                    let actual = query_with_budget(&graph, &q, &canonical()).unwrap().rows;
                    let end = limit.map_or(reference.len(), |k| (offset + k).min(reference.len()));
                    check_rows(&q, &actual, &reference[offset..end]);
                }
            }
        }
    }
}

#[test]
fn indexed_numeric_and_string_scans_use_projected_ties() {
    for domain in [&["2", "10", "1"][..], &[r#""a""#, r#""b""#, r#""c""#]] {
        for n in [127, 1_031, 50_003] {
            let graph = data(n, domain);
            let body = "?s ?v WHERE { ?s <urn:p> ?v }";
            let mut rows = query(&graph, &format!("SELECT {body}")).unwrap().rows;
            assert_eq!(rows.len(), n);
            for desc in [false, true] {
                rows.sort_by(|a, b| row_order(a, b, Some(&[(1, desc)])));
                let key = if desc { "DESC(?v)" } else { "?v" };
                for modifier in ["", "REDUCED "] {
                    if n > 2_000 && desc == modifier.is_empty() && !full_differentials() {
                        continue;
                    }
                    let q = format!("SELECT {modifier}{body} ORDER BY {key} LIMIT 23 OFFSET 8");
                    let actual = query_with_budget(&graph, &q, &canonical()).unwrap().rows;
                    check_rows(&q, &actual, &rows[8..31]);
                }
            }
        }
    }
}

fn int(i: i64) -> Option<Term> {
    Some(Literal::from(i).into())
}

#[test]
fn hidden_keys_aliases_projection_and_streamed_json() {
    let graph = Graph::load_str("", "nt").unwrap();
    let body = "{ VALUES (?z ?a ?k ?h) { (3 1 5 1) (2 3 5 1) (1 5 5 2) (2 3 5 1) (2 2 5 1) (UNDEF 8 5 1) } }";
    for (modifier, ids) in [
        ("", vec![(1, 5), (0, 8), (2, 2), (2, 3), (2, 3), (3, 1)]),
        ("DISTINCT", vec![(1, 5), (0, 8), (2, 2), (2, 3), (3, 1)]),
    ] {
        let q = format!("SELECT {modifier} (?z AS ?alias) ?a {body} ORDER BY ?k DESC(?h)");
        let expected: Vec<_> = ids
            .iter()
            .map(|&(z, a)| vec![if z == 0 { None } else { int(z) }, int(a)])
            .collect();
        let result = query_with_budget(&graph, &q, &canonical()).unwrap();
        check_rows(&q, &result.rows, &expected);
        let json = sparq_engine::query_json_with_budget(&graph, &q, &canonical()).unwrap();
        let mut stream = String::new();
        sparq_engine::query_json_stream_with_budget(&graph, &q, &canonical(), |s| {
            stream.push_str(&s);
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(stream, json);
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["head"]["vars"], serde_json::json!(["alias", "a"]));
        let bindings = parsed["results"]["bindings"].as_array().unwrap();
        assert_eq!(bindings.len(), ids.len());
        for (row, (z, a)) in bindings.iter().zip(ids) {
            assert_eq!(row["a"]["value"], a.to_string());
            if z == 0 {
                assert!(row.get("alias").is_none());
            } else {
                assert_eq!(row["alias"]["value"], z.to_string());
            }
        }
    }

    let q = format!("SELECT * {body} ORDER BY DESC(?k) LIMIT 3 OFFSET 1");
    let result = query_with_budget(&graph, &q, &canonical()).unwrap();
    assert_eq!(
        result.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>(),
        ["a", "h", "k", "z"]
    );
    check_rows(
        &q,
        &result.rows,
        &[
            vec![int(2), int(1), int(5), int(2)],
            vec![int(3), int(1), int(5), int(2)],
            vec![int(3), int(1), int(5), int(2)],
        ],
    );
}

#[test]
fn inner_order_uses_value_groups_and_leaves_equal_keys_stable() {
    let graph = Graph::load_str("", "nt").unwrap();
    let q = r#"SELECT ?id WHERE { {
        SELECT ?id { VALUES (?id ?k) { (1 true) (9 "z") (3 "z") } } ORDER BY ?k LIMIT 1
    } }"#;
    assert_eq!(
        query_with_budget(&graph, q, &canonical()).unwrap().rows,
        [vec![int(9)]]
    );
}

#[test]
fn worker_evaluation_and_computed_order_expressions_use_utc() {
    let n = 50_003;
    let graph = data(
        n,
        &[r#""2020-01-01"^^xsd:date"#, r#""2020-01-02"^^xsd:date"#],
    );
    let q = r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?s ?v WHERE {
            ?s <urn:p> ?v
            FILTER(?v >= "2020-01-01Z"^^xsd:date)
        } ORDER BY DESC(?v = "2020-01-02Z"^^xsd:date) ?s"#;
    let rows = query_with_budget(&graph, q, &canonical()).unwrap().rows;
    let mut expected = query(&graph, "SELECT ?s ?v WHERE { ?s <urn:p> ?v }")
        .unwrap()
        .rows;
    assert_eq!(expected.len(), n);
    expected.sort_by(|a, b| row_order(a, b, Some(&[(1, true), (0, false)])));
    check_rows(q, &rows, &expected);
    let ordinary = query(&graph, q).unwrap().rows;
    expected.retain(|r| matches!(&r[1], Some(Term::Literal(l)) if l.value() == "2020-01-02"));
    check_rows(q, &ordinary, &expected);
}

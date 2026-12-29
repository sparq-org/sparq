use super::*;

fn request(query: &str) -> Request {
    wide(query, columns::WIDE_SCHEMA)
}

#[test]
fn closed_lowering_preserves_templates_and_original_selection_rules() {
    for needle in [" ", "-", "_", "a"] {
        let q = format!("SELECT (REPLACE('a{needle}b','{needle}','_') AS ?v) {{}}");
        let mut r = request(&q);
        for minimum in [0, 1] {
            r.min_credentials = minimum;
            let report = r.explain();
            assert_eq!(report.first_failure, None, "{needle} {minimum}");
            let ops = report.steps.iter().map(|s| s.operator).collect::<Vec<_>>();
            if needle == "a" {
                assert_eq!(ops, ["values"]);
                assert!(report.public_projection);
            } else {
                assert_eq!(ops, ["values", "extend", "project"]);
                assert!(!report.public_projection);
            }
        }
        r.min_credentials = 0;
        let p = evaluate(&r, &[]);
        compare(&r, &sparq_core::Graph::new(), &p);
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    let mut ordered = request("SELECT ?x { VALUES ?x { 'a' 'b' } } ORDER BY ?x");
    ordered.min_credentials = 0;
    let report = ordered.explain();
    assert_eq!(report.first_failure, None);
    assert!(!report.public_projection);
    for q in [
        "SELECT (IF(true, 'a', 'b') AS ?v) {}",
        "SELECT (!false AS ?v) {}",
        "SELECT (true && true AS ?v) {}",
        "SELECT (false || true AS ?v) {}",
        "SELECT (COUNT(*) AS ?v) {}",
        "SELECT ?x { VALUES ?x { 1 2 } FILTER (!BOUND(?y)) }",
    ] {
        let mut r = request(q);
        let report = r.explain();
        assert!(
            report.public_projection && report.first_failure.is_none(),
            "{q}"
        );
        r.min_credentials = 0;
        assert_eq!(
            r.explain().first_failure.as_deref(),
            Some("InvalidRequest"),
            "{q}"
        );
    }
}

#[test]
fn closed_parameters_preserve_each_occurrence_and_rdf_identity() {
    let doc = issue("unrelated", "", columns::WIDE_SCHEMA);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let wallet = Imported::import(&doc).unwrap();
    for n in [51, 52, 64] {
        for needle in ["-", "[0-9]"] {
            let q = format!(
                "SELECT ?i (?i AS ?a) (?i AS ?b) (?i AS ?c)
                (REPLACE('a-b','{needle}','_') AS ?v) {{ VALUES ?i {{ {} }} }}",
                "1 ".repeat(n)
            );
            let r = request(&q);
            let report = r.explain();
            assert_eq!(report.first_failure, None, "{needle} {n}");
            assert_eq!(report.public_projection, needle == "[0-9]");
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            let mut row = vec![Some(Term::Literal(Literal::from(1))); 4];
            row.push(literal(if needle == "-" { "a_b" } else { "a-b" }));
            let release = &p.statement.release;
            assert_eq!(release.select.as_ref().unwrap().rows, vec![row; n]);
            if report.public_projection {
                let params = if n == 51 { 5 * n } else { 2 };
                assert_eq!(release.words.len(), 3 * params + 1 + 6 * n);
            }
        }
    }
    let q = format!(
        "SELECT ?a ?b ?c ?d ?e ?f {{ VALUES (?a ?b ?c ?d ?e ?f) {{ {} }} }}",
        "(1 '01'^^<http://www.w3.org/2001/XMLSchema#integer> '1' '1'@fr '1'@en UNDEF) ".repeat(52)
    );
    let r = request(&q);
    let p = evaluate(&r, &[&wallet]);
    compare(&r, &graph, &p);
    assert_eq!(p.statement.release.words.len(), 3 * 5 + 1 + 7 * 52);
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let mut changed = p.statement.release.select.clone().unwrap();
    for row in &mut changed.rows {
        row.swap(0, 1);
    }
    assert!(!valid(&t, repack(&p, changed)));
    let distinct = (0..260)
        .step_by(5)
        .map(|i| format!("({i} {} {} {} {})", i + 1, i + 2, i + 3, i + 4))
        .collect::<String>();
    let q = format!("SELECT * {{ VALUES (?a ?b ?c ?d ?e) {{ {distinct} }} }}");
    let report = request(&q).explain();
    assert_eq!(
        report.first_failure.as_deref(),
        Some("parameters 260 > 256")
    );
    assert_eq!(report.setup_bytes, 0);
}

#[test]
fn closed_order_keeps_unbound_and_duplicate_rows_in_both_directions() {
    let doc = issue("unrelated", "", columns::WIDE_SCHEMA);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let wallet = Imported::import(&doc).unwrap();
    let q = "SELECT (REPLACE(?s,'[0-9]','x') AS ?v) { VALUES ?s { 'A1' 'B2' 'A2' 'B1' UNDEF } }";
    for key in ["?v", "ASC(?v)", "DESC(?v)"] {
        let r = request(&format!("{q} ORDER BY {key}"));
        assert!(r.explain().public_projection);
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &graph, &p);
        let mut rows = vec![
            vec![None],
            vec![literal("Ax")],
            vec![literal("Ax")],
            vec![literal("Bx")],
            vec![literal("Bx")],
        ];
        if key == "DESC(?v)" {
            rows.reverse();
        }
        let mut changed = p.statement.release.select.clone().unwrap();
        assert_eq!(changed.rows, rows);
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()));
        changed.rows.swap(0, 4);
        let program = p.statement.shape.program.as_ref().unwrap();
        assert!(matches!(
            program.release(Some(changed)),
            Err(Error::Encoding)
        ));
    }
    for suffix in ["ORDER BY ?s", "ORDER BY ?v LIMIT 2", "ORDER BY ?v OFFSET 1"] {
        let report = request(&format!("{q} {suffix}")).explain();
        assert!(!report.public_projection && report.first_failure.is_some());
    }
}

#[test]
fn closed_intermediate_limits_apply_before_producing_small_answers() {
    let source = "1".repeat(128);
    for (pattern, substitution) in [("[0-9]", "12345678"), ("1", "11111111"), (".", "11111111")] {
        let replace = |s: &str| format!("REPLACE({s},'{pattern}','{substitution}')");
        let first = replace(&format!("'{source}'"));
        let second = replace(&first);
        let query = |s: &str| format!("SELECT (STRLEN({s}) AS ?n) {{}}");
        let mut small = request(&query(&second));
        let report = small.explain();
        assert_eq!(report.first_failure, None);
        assert!(report.public_projection && report.work >= 8192);
        small.min_credentials = 0;
        let p = evaluate(&small, &[]);
        compare(&small, &sparq_core::Graph::new(), &p);
        assert_eq!(
            p.statement.release.select.unwrap().rows,
            vec![vec![Some(Term::Literal(Literal::from(8192)))]]
        );
        let final_expr = replace(&second);
        for q in [
            query(&final_expr),
            query(&format!("IF(false, {final_expr}, 'a')")),
            format!(
                "SELECT (STRLEN({}) AS ?n) {{ BIND({first} AS ?x) BIND({} AS ?y) }}",
                replace("?y"),
                replace("?x")
            ),
            format!(
                "SELECT (STRLEN(CONCAT(?y,?y,?y,?y,?y,?y,?y,?y)) AS ?n) {{ BIND({second} AS ?y) }}"
            ),
            format!("SELECT (COUNT(*) AS ?n) {{ FILTER (STRLEN({final_expr}) > 0) }}"),
        ] {
            let report = request(&q).explain();
            assert_eq!(
                report.first_failure.as_deref(),
                Some("public intermediate bytes 65536 > 16384"),
                "{q}"
            );
            assert_eq!(report.setup_bytes, 0);
        }
        let repeated = format!(
            "SELECT (STRLEN({}) AS ?n) {{ VALUES ?x {{ {} }} }}",
            replace(&replace("?x")),
            format!("'{source}' ").repeat(16)
        );
        let report = request(&repeated).explain();
        assert!(report.work > 100_000);
        assert_eq!(
            report.first_failure,
            Some(format!("work {} > 100000", report.work))
        );
        assert_eq!(report.setup_bytes, 0);
    }
    // Sizing must saturate instead of wrapping below either cap.
    let mut e = "'1'".to_owned();
    for _ in 0..10 {
        e = format!("REPLACE({e},'.','{source}')");
    }
    let report = request(&format!("SELECT (STRLEN({e}) AS ?n) {{}}")).explain();
    assert_eq!(
        report.first_failure,
        Some(format!("public intermediate bytes {} > 16384", usize::MAX))
    );
    assert_eq!(report.setup_bytes, 0);
}

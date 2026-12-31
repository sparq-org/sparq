use super::*;
use oxrdf::{vocab::xsd, Literal};

fn request_for(projection: &str) -> Request {
    let mut r = window("", 1);
    r.query = format!(
        "{PREFIX} PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT {projection} {{ ?s :p ?v }}"
    );
    r
}

#[test]
fn integer_tiers_on_private_rows() {
    let r = request_for(
        "(?v + 2 AS ?a) (?v - 2 - 1 AS ?b) (?v * 2 AS ?c) (-?v AS ?d)
         (ABS(?v) AS ?e) (ROUND(?v) AS ?f) (CEIL(?v) AS ?g) (FLOOR(?v) AS ?h)
         (xsd:integer(?v) AS ?i) (COALESCE(xsd:integer(?v), 42) AS ?j)
         (DATATYPE(?v+2) AS ?k) (xsd:boolean(?v + 2) AS ?l)",
    );
    let t = local(r.shape().unwrap());
    for (first, second, ty) in [
        ("9223372036854775807", "-9223372036854775808", "integer"),
        ("9223372036854775808", "-9223372036854775809", "integer"),
        ("9223372036854775808.1", "-9223372036854775808.9", "decimal"),
        ("9223372036854775807.9", "-9223372036854775809.0", "decimal"),
        ("-1.5", "-2.500000000000000001", "decimal"),
        ("0", "+00001", "integer"),
        ("10633823966279326983", "-10633823966279326983", "integer"),
    ] {
        let doc = issue(1, &[("a", first, ty), ("b", second, ty)]);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare_expressions(&r, &reference(&[&doc]), &p);
        assert!(valid(&t, p.clone()));
        let s = p.statement.release.select.clone().unwrap();
        assert!(valid(&t, repack(&p, s.clone())));
        for i in [0, 1, 2, 4, 8, 9, 10] {
            let mut changed = s.clone();
            let cell = &mut changed.rows[0][i];
            *cell = cell.is_none().then(|| Literal::from(0).into());
            assert!(!valid(&t, repack(&p, changed)));
        }
    }
}

#[test]
fn double_conversion_precedes_the_operation() {
    // The sum of the exact operands rounds differently from the sum of
    // the rounded operands. The latter is the overflow result of canonical answers.
    let r = request_for("(?v + 1025 AS ?n) (?v - 1025 AS ?m)");
    let doc = issue(
        1,
        &[
            ("a", "9223372036854775807", "integer"),
            ("b", "-9223372036854775807", "integer"),
        ],
    );
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare_expressions(&r, &reference(&[&doc]), &p);
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let s = p.statement.release.select.clone().unwrap();
    let col = s
        .rows
        .iter()
        .position(|row| matches!(&row[0], Some(Term::Literal(l)) if l.datatype()==xsd::DOUBLE))
        .unwrap();
    for (v, dt) in [
        ("9.223372036854776E18", xsd::DOUBLE),
        ("9223372036854777856", xsd::DOUBLE),
        ("9223372036854777856", xsd::INTEGER),
        ("9223372036854777856.0", xsd::DECIMAL),
    ] {
        let mut changed = s.clone();
        changed.rows[col][0] = Some(Literal::new_typed_literal(v, dt).into());
        assert_ne!(changed, s);
        assert!(!valid(&t, repack(&p, changed)));
    }
}

#[test]
fn promotion_has_public_composition_limits() {
    for expr in [
        "(?v + 1) / 2",
        "(?v + 1) * 0",
        "(?v + 1) + 0.5",
        "(?v + 1) IN (0.5)",
        "(?v + 1) = 9223372036854775807",
        "SUM(?v + 1)",
        "AVG(?v + 1)",
        "(?v * ?v) + 1",
    ] {
        let r = request_for(&format!("({expr} AS ?out)"));
        let report = r.explain();
        let error = report.first_failure.unwrap();
        assert!(
            error.contains("binary64") || error.contains("scaled magnitude"),
            "{expr} {error}"
        );
        assert_eq!(report.setup_bytes, 0);
        assert!(r.admit(r.verification_key).is_err());
    }
}

#[test]
fn integer_cast_width_includes_private_decimal_division_and_boolean_values() {
    let unit = 10u128.pow(18);
    let preview = |expr: &str| {
        let r = request_for(&format!("(xsd:integer({expr}) AS ?v1)"));
        Plan::explain(&r.query, 1, 64, columns::NUMERIC_SCHEMA)
    };
    for (expr, bound) in [
        ("?v", 1u128 << 63),
        ("?v / 2", 1u128 << 63),
        ("xsd:boolean(?v)", 1),
    ] {
        let report = preview(expr);
        assert_eq!(report.first_failure, None, "{expr}");
        let output = report.expressions.last().unwrap();
        assert_eq!(output.fractional_digits, 0);
        assert_eq!(output.magnitude_scaled, bound * unit, "{expr}");
    }
    let r = request_for("(xsd:integer(?v / ?b) AS ?out)");
    let q = r.query.replace("?s :p ?v", "?s :p ?v . ?s :q ?b");
    let refusal = Plan::explain(&q, 1, 64, columns::NUMERIC_SCHEMA);
    assert!(refusal.first_failure.unwrap().contains("scaled magnitude"));
    assert_eq!(refusal.setup_bytes, 0);
}

#[test]
fn private_numeric_proof_binds_truncation_error_and_promoted_result() {
    let mut r = request_for("(xsd:integer(?v) AS ?n) (xsd:integer(?v / 2) AS ?m) (xsd:integer(xsd:boolean(?v)) AS ?b) (?v + 2 AS ?x)");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let mut proof_size = None;
    for (a, b, ty) in [
        ("-9223372036854775808.9", "9223372036854775808.1", "decimal"),
        ("9223372036854775807", "0", "integer"),
    ] {
        let doc = issue(1, &[("a", a, ty), ("b", b, ty)]);
        let wallet = [Imported::import(&doc).unwrap()];
        let ev = approved
            .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &ev).unwrap();
        assert_eq!(*proof_size.get_or_insert(ev.proof.len()), ev.proof.len());
        let rows = &ev.select.as_ref().unwrap().rows;
        assert_eq!(
            bag(rows),
            bag(&sparq_engine::query_with_budget(&reference(&[&doc]), &r.query, &canonical())
                .unwrap()
                .rows)
        );
        for i in 0..4 {
            let mut altered = ev.clone();
            let cell = &mut altered.select.as_mut().unwrap().rows[0][i];
            *cell = cell.is_none().then(|| Literal::from(0).into());
            assert!(owner.verify(&r, &altered).is_err());
        }
        let mut altered = ev;
        altered.proof[0] ^= 1;
        assert!(owner.verify(&r, &altered).is_err());
    }
}

#[test]
fn promoted_peers_retain_whole_decimals_in_both_orders() {
    let mut r = request_for(
        r#"
        ((?v + 1) + "4096"^^xsd:decimal AS ?right)
        ("4096"^^xsd:decimal + (?v + 1) AS ?left)
        ((?v + 1) - FLOOR(2048.5) AS ?below)
        ("4096"^^xsd:decimal - (?v + 1) AS ?negative)
        (xsd:integer((?v + 1) - FLOOR(2048.5)) AS ?n)
        (BOUND(?n) AS ?ok)"#,
    );
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let t = local(r.shape().unwrap());
    let double = |s| Some(Literal::new_typed_literal(s, xsd::DOUBLE).into());
    let decimal = |s| Some(Literal::new_typed_literal(s, xsd::DECIMAL).into());
    for (value, expected) in [
        (
            "9223372036854775807",
            vec![
                double("9.22337203685478E18"),
                double("9.22337203685478E18"),
                double("9.223372036854774E18"),
                double("-9.223372036854772E18"),
                Some(Literal::from(9223372036854773760i64).into()),
                Some(Literal::from(true).into()),
            ],
        ),
        (
            "0",
            vec![
                decimal("4097"),
                decimal("4097"),
                decimal("-2047"),
                decimal("4095"),
                Some(Literal::from(-2047).into()),
                Some(Literal::from(true).into()),
            ],
        ),
    ] {
        let doc = issue(1, &[("a", value, "integer")]);
        let imported = Imported::import(&doc).unwrap();
        let p = evaluate(&r, &[&imported]);
        compare_expressions(&r, &reference(&[&doc]), &p);
        let s = p.statement.release.select.as_ref().unwrap();
        assert_eq!(s.rows, [expected]);
        assert!(valid(&t, p.clone()));
        let ev = approved
            .prove(&r, &r.domain, &[imported], |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &ev).unwrap();
        assert_eq!(ev.select.as_ref(), Some(s));
        let program = p.statement.shape.program.as_ref().unwrap();
        for i in 0..6 {
            let mut altered = ev.clone();
            let select = altered.select.as_mut().unwrap();
            select.rows[0][i] = match i {
                0..=2 => double("9.223372036854776E18"),
                3 => double("-9.223372036854776E18"),
                4 => None,
                _ => Some(Literal::from(false).into()),
            };
            if i >= 4 {
                // Changing just one of ?n and BOUND(?n) fails native replay.
                assert!(matches!(
                    program.release(Some(select.clone())),
                    Err(Error::Encoding)
                ));
            } else {
                assert!(!valid(&t, repack(&p, select.clone())));
            }
            assert!(owner.verify(&r, &altered).is_err());
        }
        // A consistent suffix must still leave the core integer bound
        // to its private arithmetic, including the promoted case.
        let mut altered = ev.clone();
        let select = altered.select.as_mut().unwrap();
        select.rows[0][4] = None;
        select.rows[0][5] = Some(Literal::from(false).into());
        assert!(!valid(&t, repack(&p, select.clone())));
        assert!(owner.verify(&r, &altered).is_err());
    }
}

#[test]
fn arithmetic_cost_includes_negation_and_repetition() {
    let preview = |q: &str| Plan::explain(&format!("{PREFIX}{q}"), 1, 64, columns::SCHEMA);
    for q in [
        "SELECT (COUNT(-?v) AS ?n) WHERE { ?a :category ?v . ?b :category ?w . ?c :category ?z }",
        "SELECT (COUNT(0 - ?v) AS ?n) WHERE { ?a :category ?v . ?b :category ?w . ?c :category ?z }",
        "ASK { ?a :category ?v FILTER EXISTS { ?b :category ?w . ?c :category ?z FILTER(-?w) } }",
    ] {
        let r=preview(q);
        assert!(r.comparison_bits >= 4096 * 4 * 67,"{q} {r:?}");
        assert_eq!(r.setup_bytes,0);
        assert!(r.first_failure.unwrap().starts_with("comparison key bytes"));
    }
    let r = preview("SELECT (COUNT(-?v) AS ?n) WHERE { ?a :category ?v }");
    assert_eq!(r.first_failure, None);
    assert_eq!(r.comparison_bits, 16 * (4 * 67 + 126));
    for expression in [
        "FLOOR(?v)",
        "CEIL(?v)",
        "ROUND(?v)",
        "?v * 1",
        "?v / 2",
        "ABS(ROUND(?v))",
    ] {
        let large = preview(&format!(
            "SELECT (COUNT({expression}) AS ?n) {{ ?a :category ?v . ?b :category ?w . ?c :p ?z }}"
        ));
        assert!(
            large.comparison_bits >= 2048 * 501,
            "{expression} {large:?}"
        );
        assert!(large
            .first_failure
            .unwrap()
            .starts_with("comparison key bytes"));
        assert_eq!(large.setup_bytes, 0);
        let small = preview(&format!(
            "SELECT (COUNT({expression}) AS ?n) {{ ?a :category ?v }}"
        ));
        assert_eq!(small.first_failure, None, "{expression}");
        assert!(small.comparison_bits >= 16 * 501);
    }
    // Source parameters alone may turn promotion on. Their templates
    // must differ even if the syntax has the same operators.
    let a = req("SELECT (?v + 1 AS ?n) { ?a :category ?v }", 1);
    let b = req(
        "SELECT (?v + 9223372036854775807 AS ?n) { ?a :category ?v }",
        1,
    );
    assert_ne!(a.shape().unwrap(), b.shape().unwrap());
    let doc = payments(1, 1);
    let p = evaluate(&a, &[&Imported::import(&doc).unwrap()]);
    compare_expressions(
        &a,
        &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
        &p,
    );
    assert!(valid(&local(a.shape().unwrap()), p));
}

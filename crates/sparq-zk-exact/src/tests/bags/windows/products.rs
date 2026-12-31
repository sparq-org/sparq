use super::*;
use oxrdf::{vocab::xsd, Literal};

fn product(expr: &str) -> Request {
    let mut r = window("", 1);
    r.query = format!("{PREFIX} SELECT ({expr} AS ?v) {{ ?s :p ?x }}");
    r
}

#[test]
fn product_rounding_and_written_scale_match_plain_rows() {
    let long = format!("{}13.043817825332782213", "0".repeat(107));
    let cases = [
        ("0", "-0", "integer"),
        ("3037000499", "-3037000500", "integer"),
        ("9223372036854775807", "-9223372036854775808", "integer"),
        ("9223372036854775808", "-9223372036854775809", "integer"),
        ("9007199254740993", "9007199254740994", "integer"),
        ("+1", "1.", "decimal"),
        ("-0.000000000000000001", "999999999999999999", "decimal"),
        ("13.043817825332782212", &long, "decimal"),
        ("100.0", "100.000000000000000000", "decimal"),
        (
            "-10633823966279326983.2",
            "10633823966279326983.2",
            "decimal",
        ),
        ("-.0", "-1.00000000000000001", "decimal"),
    ];
    for expr in [
        "?x * ?x",
        "?x * 1.5e1",
        "1.5e1 * ?x",
        r#"?x * "-1.5"^^<http://www.w3.org/2001/XMLSchema#double>"#,
        "?x * 1e-320",
        "?x * 0e0",
        "?x * 1e308",
    ] {
        let mut r = product(expr);
        let report = r.explain();
        assert_eq!(report.first_failure, None, "{expr}");
        assert!(!report.public_projection);
        r.max_bytes = report.encoded_bytes as u32;
        let template = local(r.shape().unwrap());
        for (a, b, ty) in cases {
            let doc = issue(1, &[("a", a, ty), ("b", b, ty)]);
            let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
            compare_expressions(&r, &reference(&[&doc]), &p);
            assert!(valid(&template, p), "{expr} {a} {b}");
        }
        r.max_bytes -= 1;
        assert!(matches!(r.admit(r.verification_key), Err(Error::Capacity)));
    }
}

#[test]
fn product_preimages_bind_tier_interval_and_multiplicity() {
    for expr in ["?x * ?x", "?x * 1.5e1"] {
        let r = product(expr);
        let t = local(r.shape().unwrap());
        let doc = issue(1, &[("a", "1.000", "decimal"), ("b", "2", "integer")]);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        assert!(valid(&t, p.clone()));
        let s = p.statement.release.select.clone().unwrap();
        let mut forged = s.clone();
        forged.rows[0] = forged.rows[1].clone();
        assert!(!valid(&t, repack(&p, forged)));
        let mut forged = s.clone();
        forged.rows.pop();
        assert!(!valid(&t, repack(&p, forged)));
        let pr = p.statement.shape.program.as_ref().unwrap();
        for bad in [
            Literal::new_typed_literal("01", xsd::INTEGER),
            Literal::new_typed_literal("1.00", xsd::DECIMAL),
            Literal::new_typed_literal("1.5E1", xsd::DOUBLE),
            Literal::new_typed_literal("NaN", xsd::DOUBLE),
        ] {
            let mut forged = s.clone();
            forged.rows = vec![vec![Some(bad.into())]];
            assert!(pr.release(Some(forged)).is_err());
        }
        let end = p.statement.release.words.len() - 4;
        for (field, wrong) in [(0, 0), (1, 0), (2, 9), (3, -9)] {
            let mut altered = p.clone();
            altered.statement.release.words[end + field] =
                Fr::from(i128::from(wrong) * columns::table::SCALE);
            assert!(!valid(&t, altered), "{expr} {field}");
        }
        for i in 0..columns::table::QUANTITY_WORDS {
            let mut altered = p.clone();
            altered.slots[0].table.quantity_keys[6][0][i] += Fr::from(1);
            assert!(!valid(&t, altered));
        }
    }
}

#[test]
fn product_proofs_hide_the_choice_of_preimage() {
    for (op, x, y) in [
        ("?x * ?x", "-7", "7"),
        ("?x * 1.5e1", "9007199254740992", "9007199254740993"),
    ] {
        let mut r = product(op);
        let setup = Setup::generate_for(&r).unwrap();
        let owner = setup.verifier().unwrap();
        r.verification_key = owner.digest();
        let approved = HolderCache::default()
            .prefetch(owner.digest(), &setup.encode())
            .unwrap();
        let mut layout = None;
        for v in [x, y] {
            let doc = issue(1, &[("a", v, "integer")]);
            let wallet = [Imported::import(&doc).unwrap()];
            let evidence = approved
                .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
                .unwrap();
            owner.verify(&r, &evidence).unwrap();
            let answer = evidence.select.as_ref().unwrap();
            assert_eq!(
                answer.rows,
                sparq_engine::query_with_budget(&reference(&[&doc]), &r.query, &canonical())
                    .unwrap()
                    .rows
            );
            let observed = (
                answer.json(),
                evidence.proof.len(),
                evaluate(&r, &[&wallet[0]]).statement.release.words,
            );
            assert_eq!(*layout.get_or_insert(observed.clone()), observed);
            let mut wrong = r.clone();
            wrong.query = r.query.replace(op, "?x * 2.0e1");
            assert!(owner.verify(&wrong, &evidence).is_err());
            let mut changed = evidence.clone();
            changed.select.as_mut().unwrap().rows[0][0] = Some(Literal::from(4).into());
            assert!(owner.verify(&r, &changed).is_err());
            let mut changed = evidence;
            changed.proof[0] ^= 1;
            assert!(owner.verify(&r, &changed).is_err());
        }
    }
}

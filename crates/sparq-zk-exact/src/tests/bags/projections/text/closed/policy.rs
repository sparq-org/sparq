use super::*;
use sparq_engine::zk::take_preparation_count;

fn request(q: &str) -> Request {
    wide(q, columns::WIDE_SCHEMA)
}

fn before_preparation(r: &Request, reason: &str) {
    take_preparation_count();
    let report = r.explain();
    assert_eq!(report.first_failure.as_deref(), Some(reason), "{}", r.query);
    assert_eq!(report.setup_bytes, 0);
    assert!(r.shape_for_generation().is_err());
    assert_eq!(take_preparation_count(), 0);
}

#[test]
fn escaped_ask_binds_the_original_source_and_matches_the_wallet() {
    let mut r = request(r#"ASK { ?x :p "A\u0041"@en }"#);
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let holder = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let mut layout = None;
    for (name, extra, answer) in [
        ("one", "", false),
        ("two", "<urn:x> <urn:payments:p> \"AA\"@fr .\n", false),
        ("three", "<urn:x> <urn:payments:p> \"AA\"@en .\n", true),
    ] {
        let doc = issue(name, extra, columns::WIDE_SCHEMA);
        let wallet = [Imported::import(&doc).unwrap()];
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        let relation = evaluate(&r, &[&wallet[0]]);
        compare(&r, &graph, &relation);
        assert_eq!(relation.statement.answer, answer);
        let mut evidence = holder
            .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &evidence).unwrap();
        for replacement in ["AA", r"A\U00000041", r"A\u0042"] {
            let mut changed = r.clone();
            changed.query = r.query.replace(r"A\u0041", replacement);
            changed.admit(changed.verification_key).unwrap();
            assert!(owner.verify(&changed, &evidence).is_err());
        }
        evidence.answer = !answer;
        assert!(owner.verify(&r, &evidence).is_err());
        if !answer {
            evidence.answer = answer;
            evidence.proof.fill(0);
            evidence.commitment.fill(0);
            let view = crate::service::presentation(&r, &evidence);
            assert_eq!(layout.get_or_insert_with(|| view.clone()), &view);
        }
    }
}

#[test]
fn extrema_cannot_change_having_by_switching_layout() {
    let prefix = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    let mut accepted = request("VERSION '1.1' SELECT ('a_b' AS ?y) {}");
    let setup = Setup::generate_for(&accepted).unwrap();
    let owner = setup.verifier().unwrap();
    accepted.verification_key = owner.digest();
    let holder = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let doc = issue("unrelated", "", columns::WIDE_SCHEMA);
    let wallet = [Imported::import(&doc).unwrap()];
    let evidence = holder
        .prove(
            &accepted,
            &accepted.domain,
            &wallet,
            |_| Some(0),
            |_, _| true,
        )
        .unwrap();
    owner.verify(&accepted, &evidence).unwrap();
    let mut other = accepted.clone();
    other.query = other.query.replace("VERSION '1.1'", "VERSION '1.2'");
    before_preparation(&other, "UnsupportedQuery");
    assert_eq!(
        owner.verify(&other, &evidence),
        Err(Error::UnsupportedQuery)
    );
    let mut encoded = setup.encode();
    let original = accepted.query.as_bytes();
    let offset = encoded
        .windows(original.len())
        .position(|w| w == original)
        .unwrap();
    encoded[offset..offset + original.len()].copy_from_slice(other.query.as_bytes());
    take_preparation_count();
    assert!(matches!(
        HolderCache::default().prefetch(owner.digest(), &encoded),
        Err(Error::UnsupportedQuery)
    ));
    assert_eq!(take_preparation_count(), 0);
    for name in ["MIN", "MAX"] {
        for values in ["false '0'^^xsd:boolean", "'0'^^xsd:boolean false"] {
            for filter in [
                "",
                "FILTER EXISTS {}",
                "FILTER(true || EXISTS { ?a <urn:p> ?s })",
            ] {
                let select = format!(
                    "SELECT (1 AS ?x) {{ VALUES ?raw {{ {values} }} BIND(?raw AS ?s) {filter} }} HAVING (sameTerm({name}(?s), false))"
                );
                for q in [
                    format!("{prefix} {select}"),
                    format!("{prefix} ASK {{ {{ {select} }} }}"),
                    format!(
                        "{prefix} CONSTRUCT {{ <urn:s> <urn:p> ?x }} WHERE {{ {{ {select} }} }}"
                    ),
                ] {
                    let mut r = request(&q);
                    r.verification_key = owner.digest();
                    assert_eq!(
                        r.admit(owner.digest()).unwrap_err(),
                        Error::UnsupportedQuery
                    );
                    before_preparation(&r, "UnsupportedQuery");
                    assert_eq!(owner.verify(&r, &evidence), Err(Error::UnsupportedQuery));
                    // The holder collapses admission errors before selection.
                    assert!(matches!(
                        holder.prove(
                            &r,
                            &r.domain,
                            &wallet,
                            |_| panic!("selection"),
                            |_, _| panic!("consent")
                        ),
                        Err(Error::Refused)
                    ));
                }
            }
            for flags in ["", ",''"] {
                for (modifier, tail) in [
                    ("", ""),
                    ("", "LIMIT 1"),
                    ("REDUCED", ""),
                    ("", "ORDER BY STR(?y)"),
                ] {
                    let q = format!(
                    "{prefix} SELECT {modifier} (REPLACE('a-b','-','_'{flags}) AS ?y)
                    WHERE {{ VALUES ?s {{ {values} }} }} HAVING (sameTerm({name}(?s), false)) {tail}"
                );
                    let mut r = request(&q);
                    r.verification_key = owner.digest();
                    assert!(sparq_engine::query(&sparq_core::Graph::new(), &r.query).is_ok());
                    before_preparation(&r, "UnsupportedQuery");
                    assert_eq!(owner.verify(&r, &evidence), Err(Error::UnsupportedQuery));
                    assert!(holder
                        .prove(
                            &r,
                            &r.domain,
                            &wallet,
                            |_| panic!("wallet selection"),
                            |_, _| panic!("consent")
                        )
                        .is_err());
                }
            }
        }
        for terms in ["1 1.0", "1 '01'^^xsd:integer"] {
            let q = format!("{prefix} SELECT ({name}(?x) AS ?v) {{ VALUES ?x {{ {terms} }} }}");
            before_preparation(&request(&q), "UnsupportedQuery");
        }
        let mut r = request(&format!(
            "SELECT ({name}(?x) AS ?v) {{ VALUES ?x {{ 2 1 1 }} }}"
        ));
        let relation = evaluate(&r, &[&wallet[0]]);
        compare(
            &r,
            &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
            &relation,
        );
        assert!(valid(&local(r.shape().unwrap()), relation));
        r.min_credentials = 0;
        assert_eq!(
            r.admit(r.verification_key).unwrap_err(),
            Error::InvalidRequest
        );
    }
}

fn square(n: usize, start: &str, factor: usize) -> String {
    let mut body = format!("BIND({start} AS ?x0)");
    for i in 0..n {
        body.push_str(&format!(" BIND(?x{i} * ?x{i} AS ?x{})", i + 1));
    }
    let mut expr = format!("STR(?x{n})");
    if factor > 1 {
        expr = format!("REPLACE({expr},'.','{}')", "a".repeat(factor));
    }
    format!("SELECT (STRLEN({expr}) AS ?n) {{ {body} }}")
}

#[test]
fn decimal_scale_limits_precede_native_execution() {
    for (n, factor, length) in [(13, 1, 8194), (8, 32, 8256)] {
        let mut r = request(&square(n, "0.1", factor));
        r.min_credentials = 0;
        take_preparation_count();
        let p = evaluate(&r, &[]);
        assert_eq!(take_preparation_count(), 1);
        compare(&r, &sparq_core::Graph::new(), &p);
        assert_eq!(
            p.statement.release.select.unwrap().rows,
            vec![vec![Some(Literal::from(length).into())]]
        );
    }
    for (n, factor, peak) in [(14, 1, 16387), (10, 32, 32864), (9, 32, 16480)] {
        let r = request(&square(n, "0.1", factor));
        before_preparation(&r, &format!("public intermediate bytes {peak} > 16384"));
    }
    for expr in [
        "(0.1+0.2)",
        "ABS(-0.1)",
        "COALESCE(0.1,0)",
        "IF(true,0.1,0)",
    ] {
        before_preparation(
            &request(&square(14, expr, 1)),
            "public intermediate bytes 16387 > 16384",
        );
    }
    let prefix = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    let r = request(&format!("{prefix} {}", square(14, "xsd:decimal('0.1')", 1)));
    assert!(r
        .explain()
        .first_failure
        .unwrap()
        .starts_with("public intermediate bytes"));
    let mut large = square(13, "0.1", 1);
    large = large.replace("STR(?x13)", "STR(SUM(?x13) * SUM(?x13))");
    before_preparation(&request(&large), "UnsupportedQuery");
    before_preparation(
        &request(&square(70, "0.1", 1)),
        &format!("public intermediate bytes {} > 16384", usize::MAX),
    );
}

#[test]
fn case_mapping_at_joint_capacity() {
    let doc = issue("unrelated", "", columns::WIDE_SCHEMA);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let wallet = Imported::import(&doc).unwrap();
    for (op, input, output) in [
        ("UCASE", "a", "A"),
        ("LCASE", "A", "a"),
        ("UCASE", "é", "É"),
        ("LCASE", "É", "é"),
    ] {
        let repetitions = 128 / input.len();
        let values = format!("'{}' ", input.repeat(repetitions)).repeat(64);
        let mut r = request(&format!(
            "SELECT ({op}(?x) AS ?v) {{ VALUES ?x {{ {values} }} }}"
        ));
        r.max_credentials = 4;
        let report = r.explain();
        assert_eq!(report.first_failure, None);
        assert!(report.public_projection && report.work <= 100_000);
        if input.is_ascii() {
            assert!(report.work < 32_768);
        }
        assert_eq!(report.result_rows, 64);
        r.max_bytes = report.encoded_bytes as u32;
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &graph, &p);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            vec![vec![literal(&output.repeat(repetitions))]; 64]
        );
        r.max_bytes -= 1;
        assert_eq!(r.admit(r.verification_key).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn selection_and_layout_are_independent() {
    for (filter, needed) in [
        ("?x=1 || ?x=2", false),
        ("?x>0 && ?x<3", false),
        ("true || !BOUND(?x)", false),
        ("false && !BOUND(?x)", false),
        ("!BOUND(?x) || true", true),
        ("BOUND(?x) && !BOUND(?x)", true),
        ("true || REGEX('123','[0-9]')", false),
        ("false && REGEX('123','[0-9]')", false),
        ("IF(true,true,false)", true),
    ] {
        for order in ["", " ORDER BY ?x"] {
            let mut r = request(&format!(
                "SELECT ?x {{ VALUES ?x {{1 2}} FILTER({filter}) }}{order}"
            ));
            for min in [0, 1] {
                r.min_credentials = min;
                let expected = if order.is_empty() && filter.contains("REGEX") {
                    Some("UnsupportedQuery")
                } else {
                    (needed && min == 0).then_some("InvalidRequest")
                };
                assert_eq!(
                    r.explain().first_failure.as_deref(),
                    expected,
                    "{} minimum {min}",
                    r.query
                );
            }
        }
    }
    for value in [
        "?x=1 || ?x=2",
        "?x>0 && ?x<3",
        "IF(true,1,REGEX('123','[0-9]'))",
    ] {
        for order in ["", " ORDER BY ?v"] {
            let mut r = request(&format!(
                "SELECT ({value} AS ?v) {{ VALUES ?x {{1 2}} }}{order}"
            ));
            if !order.is_empty() && !value.starts_with("IF") {
                assert_eq!(
                    r.explain().first_failure.as_deref(),
                    Some("UnsupportedQuery")
                );
                continue;
            }
            assert_eq!(r.explain().first_failure, None, "{}", r.query);
            r.min_credentials = 0;
            assert_eq!(
                r.admit(r.verification_key).unwrap_err(),
                Error::InvalidRequest
            );
        }
    }
}

#[test]
fn distinct_and_order_keep_the_engine_sequence() {
    let q="SELECT DISTINCT (REPLACE(?s,'[0-9]','x') AS ?v) { VALUES ?s { 'A1' 'B2' 'A2' 'B1' UNDEF } }";
    for direction in ["ASC", "DESC"] {
        let mut r = request(&format!("{q} ORDER BY {direction}(?v)"));
        r.min_credentials = 0;
        let report = r.explain();
        assert_eq!(report.first_failure, None);
        assert!(report.public_projection && report.ordinary_failure.is_some());
        let p = evaluate(&r, &[]);
        let mut rows = vec![vec![None], vec![literal("Ax")], vec![literal("Bx")]];
        if direction == "DESC" {
            rows.reverse();
        }
        assert_eq!(
            sparq_engine::query(&sparq_core::Graph::new(), &r.query)
                .unwrap()
                .rows,
            rows
        );
        assert_eq!(p.statement.release.select.as_ref().unwrap().rows, rows);
        rows.reverse();
        let program = p.statement.shape.program.as_ref().unwrap();
        assert!(program
            .release(Some(Select {
                variables: vec!["v".into()],
                rows
            }))
            .is_err());
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    for suffix in ["ORDER BY ?s", "ORDER BY ?v LIMIT 2", "ORDER BY ?v OFFSET 1"] {
        assert!(request(&format!("{q} {suffix}"))
            .explain()
            .first_failure
            .is_some());
    }
}

#[test]
fn registered_matrix_pins_survive_closed_folding() {
    // Two historical layouts disagree on both the shape and the minimum.
    let mut conflicting =
        request(r#"SELECT ?x { VALUES ?x { 1 2 } FILTER(true || REGEX("123","[0-9]")) }"#);
    for minimum in [0, 1] {
        conflicting.min_credentials = minimum;
        before_preparation(&conflicting, "UnsupportedQuery");
    }
    // Pin the v13 rows before factor ordering, then the local templates
    // separately against ordered, arkworks-finalized rows.
    // The artifact source is the original unprefixed query in each case.
    let (mut got, mut want) = (vec![], vec![]);
    for (query, raw, ordered) in [
        (
            r#"SELECT (REPLACE('a b',' ','_') AS ?v) {}"#,
            "ded58be815fe7b37bc391fffaf2d9c04417804a40de50c20d70b89c3bba2bb70",
            "886d04ce1b4e979552381a97f92fe1da1422992d44bb1e5dbf8e4b8e17ac9d6e",
        ),
        (
            r#"SELECT (REPLACE('a-b','-','_') AS ?v) {}"#,
            "ded58be815fe7b37bc391fffaf2d9c04417804a40de50c20d70b89c3bba2bb70",
            "886d04ce1b4e979552381a97f92fe1da1422992d44bb1e5dbf8e4b8e17ac9d6e",
        ),
        (
            r#"SELECT (REPLACE('a_b','_','_') AS ?v) {}"#,
            "ded58be815fe7b37bc391fffaf2d9c04417804a40de50c20d70b89c3bba2bb70",
            "886d04ce1b4e979552381a97f92fe1da1422992d44bb1e5dbf8e4b8e17ac9d6e",
        ),
        (
            r#"SELECT ?x { VALUES ?x { 'a' 'b' } } ORDER BY ?x"#,
            "bfd66d24d637e296b0228174ac822bca59f84dc1052f94d733e8185f1166a2a9",
            "045bba3f3db94c970515f0ee5569abef5fd0027ab086846202b468f475efd7c5",
        ),
        (
            "SELECT (REPLACE(?s,'[0-9]','x') AS ?v) { VALUES ?s { 'A1' 'B2' 'A2' 'B1' UNDEF } } ORDER BY ASC(?v)",
            "7ecc39d16e2c49c5df0a1353c5ca145adbe959470ca4a36b0741685c7d409d82",
            "ff64a8e7c2598c494ef5a5b05b0ecd52e69a548ded698e1c633fc46b1b136e11",
        ),
        (
            r#"SELECT (IF(true,1,REGEX("123","[0-9]")) AS ?v) {}"#,
            "dd72415c4b76fbc063e776ceea79378827e94ef866c56476f659f07253984342",
            "91d36ed36cee10298ee8bff6fc81f64a4667c92ee1cbe4f83bd45f0aa5833ecd",
        ),
    ] {
        let mut r = request(query);
        r.query = query.into();
        let report = r.explain();
        let folded = query.contains("UNDEF");
        assert_eq!(report.public_projection, folded);
        assert_eq!(report.ordinary_failure.is_some(), folded);
        let shape = r.shape().unwrap();
        let hex = |digest: Digest| digest.map(|b| format!("{b:02x}")).concat();
        // Compare every pin at once so one run reports all of them.
        got.push([
            hex(crate::artifacts::raw_matrix_digest(shape.clone())),
            hex(local(shape).digest()),
        ]);
        want.push([raw.to_owned(), ordered.to_owned()]);
    }
    assert_eq!(got, want);
}

#[test]
fn cuts_keep_positive_minimum_for_every_schema() {
    for schema in [
        columns::SCHEMA,
        columns::WIDE_SCHEMA,
        columns::INDEXED_SCHEMA,
        columns::NUMERIC_SCHEMA,
        columns::REFERENCE_SCHEMA,
        columns::TEXT_SCHEMA,
    ] {
        for distinct in ["", "DISTINCT"] {
            for tail in ["", "LIMIT 1", "OFFSET 1", "LIMIT 1 OFFSET 1"] {
                let q = format!("SELECT {distinct} ?x {{ VALUES ?x {{2 1}} }} ORDER BY ?x {tail}");
                let mut r = wide(&q, schema);
                r.max_credentials = 1;
                r.max_results = if tail.is_empty() { 2 } else { 1 };
                r.min_credentials = 1;
                let plan = r
                    .admit(r.verification_key)
                    .unwrap_or_else(|e| panic!("{q} {schema} {e:?}"));
                assert_eq!(plan.program.unwrap().requires_selection, !tail.is_empty());
                r.min_credentials = 0;
                take_preparation_count();
                if tail.is_empty() {
                    r.admit(r.verification_key).unwrap();
                } else {
                    assert_eq!(
                        r.admit(r.verification_key).unwrap_err(),
                        Error::InvalidRequest,
                        "{q} {schema}"
                    );
                    assert_eq!(r.explain().setup_bytes, 0);
                    assert_eq!(take_preparation_count(), 0, "{q} {schema}");
                }
            }
        }
    }
}

#[test]
fn backslash_data_and_comment_boundaries_match_the_engine() {
    let q = r#"ASK { FILTER("\\u005c" = "\\") }"#;
    let graph = sparq_core::Graph::new();
    assert!(!sparq_engine::ask(&graph, q).unwrap());
    let mut r = request(q);
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let doc = issue("unrelated", "", columns::WIDE_SCHEMA);
    let wallet = [Imported::import(&doc).unwrap()];
    let p = evaluate(&r, &[&wallet[0]]);
    compare(&r, &graph, &p);
    assert!(!p.statement.answer);
    let mut evidence = key
        .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
        .unwrap();
    owner.verify(&r, &evidence).unwrap();
    assert!(!evidence.answer);
    evidence.answer = true;
    assert!(owner.verify(&r, &evidence).is_err());
    let comment = "ASK { VALUES ?x {1} # \\u000A FILTER(false)\n}";
    assert!(sparq_engine::ask(&graph, comment).unwrap());
    let mut other = r.clone();
    other.query = comment.into();
    before_preparation(&other, "UnsupportedQuery");
    assert_eq!(
        owner.verify(&other, &evidence),
        Err(Error::UnsupportedQuery)
    );
}

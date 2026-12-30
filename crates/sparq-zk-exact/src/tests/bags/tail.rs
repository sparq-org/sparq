use super::*;

const SCHEMA: &str = "PREFIX schema: <https://schema.org/> ";
const UPPER: &str = "SELECT ?v (UCASE(?v) AS ?out) { ?s schema:name ?v }";
const LENGTH: &str = "SELECT ?v (STRLEN(?v) AS ?out) { ?s schema:name ?v }";
const ACCOUNTS: &str = "SELECT ?s ?a { ?s :account ?a } ORDER BY ?s ?a";

fn request_for(query: &str, slots: u8, schema: u64) -> Request {
    let mut r = req(&format!("{SCHEMA}{query}"), slots);
    r.max_results = 8;
    for issuer in &mut r.issuers {
        issuer.schema = schema;
    }
    r
}

fn issue(schema: u64, i: u8) -> Credential {
    let name = if schema == columns::SCHEMA {
        format!("Straße {i}")
    } else {
        format!("{} Straße {i}", "é".repeat(58))
    };
    let date = if i == 1 {
        "2009-05-23".to_owned()
    } else {
        format!("200{i}-01-02")
    };
    let mut doc = licence(1, &[&date], false)
        .document
        .replace("Alex Example", &name);
    if schema == columns::NUMERIC_SCHEMA {
        let subject = format!("urn:subject:{i}");
        let account = format!("https://example.org/long/account/{}", 9 - i);
        doc += &format!(
            r#"<https://example.org/long/subject/{i}> <urn:payments:account> <https://example.org/long/account/shared> .
<{subject}> <urn:payments:account> <{account}> .
<{subject}> <urn:payments:p> "{i}"^^<http://www.w3.org/2001/XMLSchema#integer> .
<{subject}> <urn:payments:q> "9"^^<http://www.w3.org/2001/XMLSchema#integer> .
<{subject}> <urn:payments:next> <urn:next{i}> .
"#
        );
    } else {
        // Shared triples occur in every credential and merge into one
        // solution. The possible blank columns still bound the release.
        doc += r#"<urn:s> <urn:payments:p> "2"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:s> <urn:payments:q> "3"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:s> <urn:payments:next> <urn:t> .
<urn:s> <urn:payments:account> <urn:a> .
"#;
    }
    columns::issue_for(
        schema,
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [i; 32],
        Default::default(),
    )
    .unwrap()
}

#[test]
fn the_verifier_rebuilds_the_tail_before_accepting_the_presentation() {
    let mut r = request_for(&format!("{UPPER} ORDER BY DESC(?v)"), 1, columns::SCHEMA);
    r.max_results = 2;
    let doc = licence(1, &[], false)
        .document
        .replace("Alex Example", "Straße")
        + "<urn:other> <https://schema.org/name> \"André\" .\n";
    let credential = columns::issue(
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [1; 32],
    )
    .unwrap();
    let wallet = [Imported::import(&credential).unwrap()];
    let preview = r.explain();
    assert!(preview.public_tail, "{preview:?}");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    let stored = service::StoredRequest::create(r, &owner, [9; 32]).unwrap();
    let r = stored.request();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let proof = key
        .prove(r, &r.domain, &wallet, |_| Some(0), |_, _| true)
        .unwrap();
    let once = Once(Default::default());
    let verify = |e| stored.verify(&owner, &service::presentation(r, e), &r.domain, &once);

    let mut edited = proof.clone();
    edited.select.as_mut().unwrap().rows[0][1] =
        Some(oxrdf::Literal::new_simple_literal("strasse").into());
    assert_eq!(verify(&edited), Err(Error::Encoding));
    let mut reversed = proof.clone();
    reversed.select.as_mut().unwrap().rows.swap(0, 1);
    assert_eq!(verify(&reversed), Err(Error::Encoding));

    // Same core and matrix, different query. Even its correct native
    // output must not verify against a proof made for the first request.
    let mut other = r.clone();
    other.query = other.query.replace("UCASE", "LCASE");
    let result = evaluate(&other, &[&wallet[0]]);
    assert_eq!(other.shape().unwrap(), r.shape().unwrap());
    let mut substituted = proof.clone();
    substituted.select = result.statement.release.select;
    assert_ne!(substituted.select, proof.select);
    assert_eq!(owner.verify(&other, &substituted), Err(Error::Proof));

    let accepted = verify(&proof).unwrap();
    assert_eq!(accepted.select, proof.select);
}

#[test]
fn the_tail_reads_only_released_nonblank_inputs_and_orders_whole_rows() {
    let schema = columns::NUMERIC_SCHEMA;
    for q in [
        "SELECT (UCASE(?v) AS ?out) { ?s schema:name ?v }",
        "SELECT ?v (BOUND(?s) AS ?out) { ?s schema:name ?v }",
        "SELECT ?v (IF(true, ?v, STR(?s)) AS ?out) { ?s schema:name ?v }",
        "SELECT ?v (STR(?s) AS ?out) { ?s schema:name ?v }",
        "SELECT ?s ?v (STR(?s) AS ?out) { ?s schema:name ?v }",
        "SELECT ?v (EXISTS { ?s :p ?x } AS ?out) { ?s schema:name ?v }",
        "SELECT ?a { ?s :account ?a } ORDER BY ?s ?a",
        "SELECT ?s ?a { ?s :account ?a } ORDER BY ?a",
        "SELECT ?s ?a { ?s :account ?a } ORDER BY STR(?s) ?a",
        "SELECT ?s ?a { ?s :account ?a } ORDER BY ?s ?a LIMIT 2",
        "SELECT ?s ?a { ?s :account ?a } ORDER BY ?s ?a OFFSET 1",
        "SELECT DISTINCT ?v (UCASE(?v) AS ?out) { ?s schema:name ?v }",
    ] {
        let r = request_for(q, 1, schema);
        let report = Plan::explain(&r.query, 1, r.max_results, schema);
        assert!(!report.public_tail, "{q}");
    }
    for expr in [
        "RAND()",
        "UUID()",
        "STRUUID()",
        "NOW()",
        "BNODE()",
        "BNODE(?v)",
    ] {
        let q = format!("SELECT ?v (IF(true, ?v, {expr}) AS ?out) {{ ?s schema:name ?v }}");
        let r = request_for(&q, 1, schema);
        assert!(!Plan::explain(&r.query, 1, 8, schema).public_tail, "{q}");
    }
}

#[test]
fn native_tail_shares_the_work_and_intermediate_limits() {
    let schema = columns::NUMERIC_SCHEMA;
    let concat = std::iter::repeat_n("?v", 16).collect::<Vec<_>>().join(",");
    for (expr, reason) in [
        (
            "UCASE(UCASE(UCASE(?v)))".to_owned(),
            "public intermediate bytes",
        ),
        (format!("UCASE(CONCAT({concat}))"), "work"),
    ] {
        let q = format!("SELECT ?v ({expr} AS ?out) {{ ?s schema:name ?v }}");
        let r = request_for(&q, 1, schema);
        let preview = r.explain();
        assert!(
            preview
                .first_failure
                .as_deref()
                .is_some_and(|s| s.starts_with(reason)),
            "{preview:?}"
        );
        assert_eq!(preview.setup_bytes, 0);
        assert_eq!(r.admit(r.verification_key).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn public_extensions_keep_errors_duplicates_and_dependencies() {
    let schema = columns::NUMERIC_SCHEMA;
    let doc = issue(schema, 1);
    let graph = windows::reference(&[&doc]);
    let imported = Imported::import(&doc).unwrap();
    for q in [
        "SELECT ?n ?v ?size { ?s schema:name ?v BIND(UCASE(?v) AS ?n) BIND(STRLEN(?n) AS ?size) } ORDER BY ?v",
        "SELECT ?v ?unknown (COALESCE(?unknown, ?v) AS ?out) { ?s schema:name ?v } ORDER BY ?v",
        "SELECT ?v (1 / 0 AS ?out) { ?s schema:name ?v }",
        "SELECT ?v (UCASE(?v) AS ?out) { ?s schema:name ?v VALUES ?copy { 1 2 } } ORDER BY STRLEN(?v) ?v",
        "SELECT (2 AS ?out) { ?s schema:name ?v }",
        "SELECT ?v (UCASE(?v) AS ?out) { ?s schema:name ?v FILTER(false) }",
        "SELECT ?v (STRLEN(?v) AS ?__row0) { ?s schema:name ?v }",
    ] {
        let r = request_for(q, 1, schema);
        let preview = r.explain();
        assert!(preview.public_tail, "{q} {preview:?}");
        let p = evaluate(&r, &[&imported]);
        compare(&r, &graph, &p);
        let program = p.statement.shape.program.as_ref().unwrap();
        let release = &p.statement.release;
        assert_eq!(program.release(release.select.clone()).unwrap().words, release.words);
        assert!(valid(&local(r.shape().unwrap()), p));
    }
}

#[test]
fn released_columns_and_bounded_joins_match_the_engine_at_every_slot_count() {
    for schema in [
        columns::SCHEMA,
        columns::NUMERIC_SCHEMA,
        columns::TEXT_SCHEMA,
    ] {
        let docs = (1..=4).map(|i| issue(schema, i)).collect::<Vec<_>>();
        let wallet = docs
            .iter()
            .map(|c| Imported::import(c).unwrap())
            .collect::<Vec<_>>();
        for n in 1..=4 {
            let graph = windows::reference(&docs[..n].iter().collect::<Vec<_>>());
            let mut selected = wallet[..n].iter().collect::<Vec<_>>();
            selected.reverse();
            let mut cases = vec![(UPPER, true), (LENGTH, true)];
            if schema == columns::NUMERIC_SCHEMA {
                cases.extend([
                    (ACCOUNTS, true),
                    ("SELECT ?a (COUNT(*) AS ?n) { ?s :account ?a } GROUP BY ?a ORDER BY DESC(?n) ?a", true),
                    ("SELECT ?x ?t { ?s :next ?t . ?s :p ?x }", false),
                    (
                        "SELECT ?x ?y ?z { ?s :p ?x . ?s :q ?y . ?s :account ?z }",
                        false,
                    ),
                ]);
            }
            if schema == columns::SCHEMA {
                cases.push(("SELECT ?s ?d { ?s schema:birthDate ?d }", false));
            }
            if schema != columns::NUMERIC_SCHEMA {
                for q in [
                    "SELECT ?x ?y { ?s :p ?x . ?t :q ?y }",
                    "SELECT ?x ?t { ?s :next ?t . ?s :p ?x }",
                ] {
                    let mut r = request_for(q, n as u8, schema);
                    r.max_results = 1;
                    let report = Plan::explain(&r.query, n as u8, 1, schema);
                    assert_eq!(report.first_failure, None, "{schema} {n} {q}");
                    assert_eq!(report.result_rows, 1);
                    let p = evaluate(&r, &selected);
                    compare(&r, &graph, &p);
                }
            }
            for (q, split) in cases {
                let r = request_for(q, n as u8, schema);
                let report = Plan::explain(&r.query, n as u8, 256, schema);
                assert_eq!(report.first_failure, None, "{schema} {n} {q}");
                assert_eq!(report.public_tail, split, "{schema} {n} {q}");
                let p = evaluate(&r, &selected);
                compare(&r, &graph, &p);
                if n == 4 && split {
                    assert!(valid(&local(r.shape().unwrap()), p));
                }
            }
        }
    }
}

#[test]
fn an_unread_blank_column_survives_a_public_projection() {
    let source = licence(1, &[], false).document + "_:local <https://schema.org/name> \"Zoë\" .\n";
    let doc = columns::issue(
        &source,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [3; 32],
    )
    .unwrap();
    let r = request_for(
        "SELECT ?s ?v (UCASE(?v) AS ?out) { ?s schema:name ?v }",
        1,
        columns::SCHEMA,
    );
    assert!(r.explain().public_tail);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    let select = p.statement.release.select.clone().unwrap();
    let row = select
        .rows
        .iter()
        .find(|r| matches!(r[0], Some(Term::BlankNode(_))))
        .unwrap();
    assert_eq!(
        row[2],
        Some(oxrdf::Literal::new_simple_literal("ZOË").into())
    );
    assert!(valid(&local(r.shape().unwrap()), repack(&p, select)));
}

#[test]
fn computed_columns_take_part_in_the_canonical_row_order() {
    let source = licence(1, &[], false)
        .document
        .replace("Alex Example", "aaa")
        + "_:x <https://schema.org/name> \"bb\" .\n_:y <https://schema.org/name> \"c\" .\n";
    let key = keypair_from_seed(&[1; 32]);
    let doc = columns::issue(&source, &issuer(1).method, &key, [3; 32]).unwrap();
    let wallet = Imported::import(&doc).unwrap();
    for (columns, first) in [
        ("(STRLEN(?v) AS ?n) ?v ?s", ["1", "2", "3"]),
        ("?v (STRLEN(?v) AS ?n) ?s", ["aaa", "bb", "c"]),
    ] {
        let q = format!("SELECT {columns} {{ ?s schema:name ?v }}");
        let r = request_for(&q, 1, columns::SCHEMA);
        assert!(r.explain().public_tail);
        let p = evaluate(&r, &[&wallet]);
        let release = &p.statement.release;
        let answer = release.select.clone().unwrap();
        let cell = |t: &Option<Term>| match t {
            Some(Term::Literal(l)) => l.value().to_owned(),
            t => panic!("{t:?}"),
        };
        let order: Vec<_> = answer.rows.iter().map(|row| cell(&row[0])).collect();
        assert_eq!(order, first, "{q}");
        // Blank labels number the rows of the answer, not those of the core.
        let labels: Vec<_> = answer
            .rows
            .iter()
            .filter_map(|row| match &row[2] {
                Some(Term::BlankNode(b)) => Some(b.as_str().to_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["b0", "b1"], "{q}");
        // The verifier reaches the same core, and takes no other row order.
        let program = p.statement.shape.program.as_ref().unwrap();
        let words = program.release(Some(answer.clone())).unwrap().words;
        assert_eq!(words, release.words);
        let mut other = answer;
        other.rows.reverse();
        assert_eq!(program.release(Some(other)).err(), Some(Error::Encoding));
        assert!(valid(&local(r.shape().unwrap()), p));
    }
}

#[test]
fn the_tail_charges_the_length_of_a_typed_constant() {
    let work = |len: usize| {
        let constant = "x".repeat(len);
        let q = format!(
            "SELECT ?v ?c (BOUND(?c) AS ?out) {{ \
             VALUES ?c {{ \"{constant}\"^^<urn:t> }} ?s schema:name ?v }}"
        );
        let report = request_for(&q, 1, columns::SCHEMA).explain();
        assert!(report.public_tail, "{report:?}");
        report.work
    };
    // Every literal column pays for the longest signed one, 128 bytes.
    assert_eq!(work(1), work(100));
    assert!(work(400) > work(200) && work(200) > work(100));
}

#[test]
fn numeric_spelling_ties_keep_the_proven_order() {
    let doc = windows::issue(1, &[("s", "1", "integer"), ("s", "01", "integer")]);
    let r = request_for(
        "SELECT ?s ?x { ?s :p ?x } ORDER BY ?s ?x",
        1,
        columns::NUMERIC_SCHEMA,
    );
    assert!(!r.explain().public_tail);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare(&r, &windows::reference(&[&doc]), &p);
    reject_reversed_pair(&r, &p);
}

#[test]
fn smaller_releases_keep_independent_limits() {
    let merge = |report: ResourceReport| {
        let failure = report.first_failure.unwrap();
        assert!(failure.starts_with("merge comparisons"), "{failure}");
    };
    for schema in [columns::NUMERIC_SCHEMA, columns::TEXT_SCHEMA] {
        // No page and no condition covers a variable predicate.
        let mut r = request_for("SELECT ?s { ?s ?p ?d }", 2, schema);
        r.max_results = 1;
        assert!(Plan::explain(&r.query, 2, 1, schema)
            .first_failure
            .is_none());
        let preview = r.explain();
        assert_eq!(preview.result_rows, 1);
        assert!(preview.setup_bytes > crate::artifacts::MAX_ARTIFACT);
        assert!(preview.first_failure.unwrap().starts_with("setup bytes"));
        for n in [3, 4] {
            merge(Plan::explain(&r.query, n, 1, schema));
        }
        let report = Plan::explain(&r.query, 2, 257, schema);
        assert_eq!(
            report.first_failure.as_deref(),
            Some("result rows 257 > 256")
        );

        let q = "SELECT ?s ?d { ?s schema:birthDate ?d }";
        let r = request_for(q, 2, schema);
        // Few rows also bound the answer, here to eight per credential.
        for (n, max, rows) in [(2, 1, 1), (3, 1, 1), (2, 257, 16), (3, 257, 24)] {
            let report = Plan::explain(&r.query, n, max, schema);
            assert_eq!(report.conditions, [Condition::FewRows]);
            assert_eq!(report.result_rows, rows);
            assert!(report.first_failure.is_none());
        }
        merge(Plan::explain(&r.query, 4, 1, schema));
    }
}

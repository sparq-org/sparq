use super::*;
use columns::{text::View, TEXT_SCHEMA};

mod closed;

fn request_for(expression: &str) -> Request {
    wide(&format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ({expression} AS ?v) {{ ?owner <https://schema.org/name> ?name }}"),TEXT_SCHEMA)
}

fn names(values: &[&str]) -> Credential {
    let mut doc = licence(1, &[], false)
        .document
        .lines()
        .filter(|s| !s.contains(columns::table::NAME))
        .map(|s| format!("{s}\n"))
        .collect::<String>();
    for (i, value) in values.iter().enumerate() {
        doc.push_str(&format!(
            "<urn:s{i}> <{}> {} .\n",
            columns::table::NAME,
            Literal::new_simple_literal(*value)
        ));
    }
    columns::issue_for(
        TEXT_SCHEMA,
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [2; 32],
        Default::default(),
    )
    .unwrap()
}

fn differentials(doc: &Credential, exprs: &[&str]) {
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let imported = Imported::import(doc).unwrap();
    for expression in exprs {
        let r = request_for(expression);
        let p = evaluate(&r, &[&imported]);
        compare_expressions(&r, &graph, &p);
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()), "{expression}");
        let mut changed = p.statement.release.select.clone().unwrap();
        if let Some(next) = changed.rows.iter().position(|row| *row != changed.rows[0]) {
            changed.rows[next - 1] = changed.rows[next].clone();
        } else if changed.rows.pop().is_none() {
            let mut altered = p.clone();
            altered.statement.answer = !altered.statement.answer;
            assert!(!valid(&t, altered), "{expression}");
            continue;
        }
        assert!(!valid(&t, repack(&p, changed)), "{expression}");
    }
}

#[test]
fn signed_unary_maps_and_utf8_scans_bind_every_result_and_view() {
    let long = "é".repeat(62) + "ßΣ";
    let doc = names(&[
        &long,
        "123",
        "En-UK",
        "abc",
        "abcabc",
        "alpha",
        "A",
        "a",
        "λa",
        "",
        "true",
        "urn:abc",
        "2024-02-29T12:34:56.789+14:00",
    ]);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let imported = Imported::import(&doc).unwrap();
    for (expression, view) in [
        ("UCASE(?name)", View::Upper),
        ("LCASE(?name)", View::Lower),
        ("STRLEN(?name)", View::Length),
        ("xsd:integer(?name)", View::Integer),
        ("xsd:decimal(?name)", View::Decimal),
        ("xsd:float(?name)", View::Float),
        ("xsd:double(?name)", View::Double),
        ("xsd:boolean(?name)", View::Boolean),
        ("xsd:dateTime(?name)", View::DateTime),
        ("IRI(?name)", View::Iri),
        ("STRSTARTS(?name,'a')", View::Bytes),
        ("STRENDS(?name,'c')", View::Tail),
        ("STRBEFORE(?name,'a')", View::Bytes),
        ("STRAFTER(?name,'a')", View::Tail),
        ("CONTAINS(?name,'a')", View::Bytes),
        ("LANGMATCHES(?name,'en')", View::Bytes),
        ("SUBSTR(?name,1,1)", View::Bytes),
        ("REGEX(?name,'a+','i')", View::Bytes),
        ("REPLACE(?name,'a','b')", View::Bytes),
    ] {
        let mut r = request_for(expression);
        let report = r.explain();
        assert_eq!(report.first_failure, None, "{expression}");
        assert!(!report.public_projection);
        assert_eq!(report.result_rows, 16);
        r.max_bytes = report.encoded_bytes as u32;
        let p = evaluate(&r, &[&imported]);
        compare(&r, &graph, &p);
        let template = local(r.shape().unwrap());
        assert!(valid(&template, p.clone()), "{expression}");
        let s = p.statement.release.select.as_ref().unwrap();
        assert_eq!(s.rows.len(), 13);
        // Exchange one entire run for another type-correct result. The
        // public answer stays canonical and has unchanged cardinality.
        let mut changed = s.clone();
        assert_ne!(s.rows.first(), s.rows.last(), "{expression}");
        let next = s.rows.iter().position(|v| *v != s.rows[0]).unwrap();
        changed.rows[next - 1] = s.rows[next].clone();
        assert!(!valid(&template, repack(&p, changed)), "{expression}");
        let i = view as usize;
        for at in [0, 13 * view.width()] {
            let mut altered = p.clone();
            altered.slots[0].table.text.data[i][at] += Fr::from(1);
            assert!(!valid(&template, altered), "{expression}");
        }
        let mut changed = p.clone();
        changed.slots[0].table.text.roots[i] += Fr::from(1);
        assert!(!valid(&template, changed));
        let mut changed = p.clone();
        changed.slots[0].table.pages[columns::text::PAGE][0][3] += Fr::from(1);
        assert!(!valid(&template, changed));
        r.max_bytes -= 1;
        assert!(matches!(r.admit(r.verification_key), Err(Error::Capacity)));
    }
}

#[test]
fn text_edges_cover_padding_expansion_xml_whitespace_and_cast_errors() {
    let casts = [
        "xsd:integer(?name)",
        "xsd:decimal(?name)",
        "xsd:boolean(?name)",
        "xsd:float(?name)",
        "xsd:double(?name)",
        "xsd:dateTime(?name)",
        "URI(?name)",
    ];
    for inputs in [
        vec![
            "\t-002.3000\r\n",
            "-0.00",
            ".123",
            "1.",
            " +003 ",
            "\u{a0}1",
            "1",
            "0",
            "false",
            "INF",
            "+INF",
            "-INF",
            "NaN",
            "NaN!",
            "1e9999",
            "4611686293305294849.0",
        ],
        vec![
            "-9223372036854775808",
            "9223372036854775807",
            "9223372036854775808",
            "-170141183460469231731687303715884105728",
            "170141183460469231731687303715884105728",
            "2020-02-29T23:59:59.123-14:00",
            "2019-02-29T20:00:00",
            "2024-01-01T24:00:00",
            "2024-01-01T00:00:00",
            "2024-01-01T10:00:00+14:01",
            "urn:é",
            "relative",
            "urn:bad iri",
            "urn:bad%xx",
            "1.23456E-9",
            "1.0e-99",
        ],
    ] {
        differentials(&names(&inputs), &casts);
    }
    let maximal = "ΐ".repeat(64);
    let needle = "λ".repeat(33);
    let source = "a".repeat(31) + &needle + &"b".repeat(31);
    assert_eq!(source.len(), 128);
    let doc = names(&[
        &source,
        &maximal,
        &needle,
        "",
        "a\0",
        "\0a",
        "\0",
        "\0c\0",
        "𝄞ab",
        "𝄞aa𝄞",
        "ABC",
        "en",
        "EN-GB",
        "ene",
        "a\n",
        "a+b",
    ]);
    differentials(
        &doc,
        &[
            "UCASE(?name)",
            "LCASE(?name)",
            "STRLEN(?name)",
            "SUBSTR(?name,1,0)",
            "SUBSTR(?name,1,2)",
            "SUBSTR(?name,1,129)",
            "LANGMATCHES(?name,'*')",
            "LANGMATCHES(?name,'EN')",
            "STRBEFORE(?name,'')",
            "STRAFTER(?name,'')",
            "STRBEFORE(?name,'𝄞')",
            "STRAFTER(?name,'𝄞')",
            "REGEX(?name,'^a')",
            "REGEX(?name,'a$')",
            "REGEX(?name,'a+','i')",
            "REPLACE(?name,'a','b')",
            &format!("CONTAINS(?name,'{needle}')"),
            &format!("STRBEFORE(?name,'{needle}')"),
            &format!("STRAFTER(?name,'{needle}')"),
            &format!("STRSTARTS(?name,'{source}')"),
            &format!("STRENDS(?name,'{source}')"),
        ],
    );
    differentials(
        &names(&[]),
        &[
            "STRLEN(?name)",
            "UCASE(?name)",
            "xsd:decimal(?name)",
            "STRAFTER(?name,'b')",
        ],
    );
}

#[test]
fn text_scope_and_layout_are_public() {
    let request = request_for("UCASE(?name)");
    let mut other = request.clone();
    other
        .issuers
        .iter_mut()
        .for_each(|k| k.schema = columns::WIDE_SCHEMA);
    assert!(other.explain().first_failure.is_some());
    assert_ne!(
        request.shape().unwrap(),
        request_for("LCASE(?name)").shape().unwrap()
    );
    assert_eq!(
        request_for("STRSTARTS(?name,'a')").shape().unwrap(),
        request_for("STRSTARTS(?name,'b')").shape().unwrap()
    );
    for expr in [
        "REGEX(?name,'i','i')",
        "REGEX(?name,'I','i')",
        "REGEX(?name,'i+','i')",
        "REGEX(?name,'a+','q')",
        "REGEX(?name,'[','')",
        r#"REPLACE(?name,'a','\\')"#,
        "REGEX(?name,'k','i')",
        "REGEX(?name,'s+','i')",
        "REGEX(?name,'a.*b')",
        "REPLACE(?name,'a','$')",
        "REPLACE(?name,'a','λ')",
        "SUBSTR(?name,2,3)",
        "UCASE(CONCAT(?name,'!'))",
    ] {
        let report = request_for(expr).explain();
        assert!(report.first_failure.is_some(), "{expr}");
        assert_eq!(report.setup_bytes, 0);
    }
    for expr in [
        "REGEX('ı','i','i')",
        "REGEX('a','[','')",
        "REGEX('a','a+','q')",
        "REPLACE('aa','','b')",
        "REPLACE('aa','a','b','q')",
        r#"REPLACE('aa','a','\\')"#,
    ] {
        let r = wide(&format!("SELECT ({expr} AS ?v) {{}}"), TEXT_SCHEMA);
        assert!(r.explain().first_failure.is_some(), "{expr}");
    }
    for q in [
        "BASE <urn:base:> SELECT (IRI(?x) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT DISTINCT (UCASE(?x) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (UCASE(?x) AS ?v) {?s <urn:other> ?x}",
        "SELECT (UCASE(?x) AS ?v) {?s <https://schema.org/name> ?x . ?s :p ?y}",
        "SELECT (UCASE(?x) AS ?v) {?s <https://schema.org/name> ?x} LIMIT 1",
    ] {
        assert!(
            wide(q, TEXT_SCHEMA).explain().first_failure.is_some(),
            "{q}"
        );
    }
}

#[test]
fn text_proofs_hide_case_preimages_and_bind_the_schema() {
    let mut r = request_for("UCASE(?name)");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let bytes = setup.encode();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &bytes)
        .unwrap();
    let mut wrong = bytes;
    wrong[2] ^= 64;
    assert!(HolderCache::default()
        .prefetch(owner.digest(), &wrong)
        .is_err());
    let mut layout = None;
    for input in ["ß", "ss", "SS"] {
        let doc = names(&[input]);
        let wallet = [Imported::import(&doc).unwrap()];
        if input == "ß" {
            crate::prover::cross_verify(&approved, &r, &[&wallet[0]], &Inputs::default());
        }
        let ev = approved
            .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &ev).unwrap();
        let sel = ev.select.as_ref().unwrap();
        assert_eq!(sel.rows, [vec![literal("SS")]]);
        assert_eq!(
            sel.rows,
            sparq_engine::query(
                &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
                &r.query
            )
            .unwrap()
            .rows
        );
        let current = (
            ev.proof.len(),
            crate::service::presentation(&r, &ev).len(),
            sel.json(),
        );
        assert_eq!(layout.get_or_insert(current.clone()), &current);
        let mut forged = ev.clone();
        forged.select.as_mut().unwrap().rows[0][0] = literal("ss");
        assert!(owner.verify(&r, &forged).is_err());
        let mut forged = ev.clone();
        forged.proof[0] ^= 1;
        assert!(owner.verify(&r, &forged).is_err());
        let mut other = r.clone();
        other.query = other.query.replace("UCASE", "LCASE");
        assert!(owner.verify(&other, &ev).is_err());
    }
}

#[test]
fn name_scans_merge_triples_before_mapping_values() {
    let a = names(&["a", "A"]);
    let b = names(&["a", "A", "a"]);
    let mut r = request_for("UCASE(?name)");
    r.max_credentials = 2;
    let p = evaluate(
        &r,
        &[
            &Imported::import(&a).unwrap(),
            &Imported::import(&b).unwrap(),
        ],
    );
    let graph =
        sparq_core::Graph::load_str(&(a.document.clone() + &b.document), "ntriples").unwrap();
    compare(&r, &graph, &p);
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let mut s = p.statement.release.select.clone().unwrap();
    assert_eq!(s.rows, vec![vec![literal("A")]; 3]);
    s.rows.pop();
    assert!(!valid(&t, repack(&p, s.clone())));
    s.rows.resize(5, vec![literal("A")]);
    assert!(!valid(&t, repack(&p, s)));
}

#[test]
fn literal_languages_have_independent_expected_cells() {
    let boolean = |b| Some(Term::from(Literal::from(b)));
    for (name, expr, value) in [
        ("ı", "REGEX(?name,'a+','i')", boolean(false)),
        ("λAA", "REGEX(?name,'a+','i')", boolean(true)),
        ("abc", "REGEX(?name,'^a')", boolean(true)),
        ("ba", "REGEX(?name,'^a')", boolean(false)),
        ("ıaa", "REPLACE(?name,'a','b')", literal("ıbb")),
    ] {
        let doc = names(&[name]);
        let r = request_for(expr);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            [vec![value]]
        );
        compare(
            &r,
            &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
            &p,
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
}

#[test]
fn pattern_words_are_reusable_and_request_bound() {
    for (a, b) in [
        ("STRENDS(?name,'a')", "STRENDS(?name,'b')"),
        ("STRBEFORE(?name,'a')", "STRBEFORE(?name,'b')"),
        ("STRAFTER(?name,'a')", "STRAFTER(?name,'b')"),
        ("CONTAINS(?name,'a')", "CONTAINS(?name,'b')"),
        ("SUBSTR(?name,1,1)", "SUBSTR(?name,1,2)"),
        ("LANGMATCHES(?name,'en')", "LANGMATCHES(?name,'de')"),
        ("REGEX(?name,'a+','i')", "REGEX(?name,'b+','i')"),
        ("REPLACE(?name,'a','b')", "REPLACE(?name,'b','c')"),
    ] {
        assert_eq!(
            request_for(a).shape().unwrap(),
            request_for(b).shape().unwrap()
        );
    }
    let mut first = request_for("STRSTARTS(?name,'a')");
    for expr in ["STRSTARTS(?name,'ab')", "STRENDS(?name,'a')"] {
        assert_ne!(first.shape().unwrap(), request_for(expr).shape().unwrap());
    }
    let mut second = request_for("STRSTARTS(?name,'b')");
    let setup = Setup::generate_for(&first).unwrap();
    let owner = setup.verifier().unwrap();
    first.verification_key = owner.digest();
    second.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let wallet = [Imported::import(&names(&["abc"])).unwrap()];
    let t = local(first.shape().unwrap());
    for (r, other, value) in [(&first, &second, true), (&second, &first, false)] {
        let mut p = evaluate(r, &[&wallet[0]]);
        assert!(valid(&t, p.clone()));
        let changed = evaluate(other, &[&wallet[0]]);
        let index = p
            .statement
            .release
            .words
            .iter()
            .zip(&changed.statement.release.words)
            .position(|(a, b)| a != b)
            .unwrap();
        p.statement.release.words[index] = changed.statement.release.words[index];
        assert!(!valid(&t, p));
        let ev = approved
            .prove(r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(r, &ev).unwrap();
        assert_eq!(
            ev.select.as_ref().unwrap().rows,
            [vec![Some(Literal::from(value).into())]]
        );
        assert!(owner.verify(other, &ev).is_err());
    }
}

#[test]
fn ordered_cast_reports_identity_and_proves_duplicates_and_errors() {
    for expr in [
        "xsd:integer(?name)",
        "xsd:double(?name)",
        "xsd:decimal(?name)",
    ] {
        let report = request_for(expr).explain();
        let width = report.expressions.last().unwrap();
        assert_eq!(width.encoding, crate::WidthEncoding::SignedIdentity);
        assert!(width.lexical_bytes >= 128);
    }
    let doc = names(&["1.25", "1.250", "bad", "999999999999999999999999"]);
    let mut r = request_for("xsd:decimal(?name)");
    r.query.push_str(" ORDER BY ?v");
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let rows = sparq_engine::query(&graph, &r.query).unwrap().rows;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0], [None]);
    assert_eq!(rows[1], rows[2]);
    assert!(rows[3][0].is_some());
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let wallet = [Imported::import(&doc).unwrap()];
    let mut ev = approved
        .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
        .unwrap();
    owner.verify(&r, &ev).unwrap();
    assert_eq!(ev.select.as_ref().unwrap().rows, rows);
    ev.select.as_mut().unwrap().rows.swap(0, 1);
    assert!(owner.verify(&r, &ev).is_err());
}

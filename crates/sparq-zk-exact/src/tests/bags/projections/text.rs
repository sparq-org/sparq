use super::*;
use columns::{text::View, TEXT_SCHEMA};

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
        compare(&r, &graph, &p);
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
            "REGEX(?name,'a+','q')",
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
    assert_ne!(
        request_for("STRSTARTS(?name,'a')").shape().unwrap(),
        request_for("STRSTARTS(?name,'b')").shape().unwrap()
    );
    for expr in [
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
        let current = (ev.proof.len(), sel.json());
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

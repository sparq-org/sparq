use super::*;
use oxrdf::{vocab::xsd, Literal};

fn wide(q: &str, schema: u64) -> Request {
    let mut r = req(q, 1);
    r.max_results = 64;
    for issuer in &mut r.issuers {
        issuer.schema = schema;
    }
    r
}

fn issue(name: &str, extra: &str, schema: u64) -> Credential {
    let doc = licence(1, &[], false)
        .document
        .replace("Alex Example", name)
        + extra;
    columns::issue_for(
        schema,
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [5; 32],
        Default::default(),
    )
    .unwrap()
}

fn projected(expr: &str) -> Request {
    wide(
        &format!("SELECT ({expr} AS ?out) {{ ?s <https://schema.org/name> ?x }}"),
        columns::WIDE_SCHEMA,
    )
}

fn literal(s: &str) -> Option<Term> {
    Some(Literal::new_simple_literal(s).into())
}

fn changed(p: &Relation, term: Option<Term>) -> Select {
    let mut select = p.statement.release.select.clone().unwrap();
    select.rows[0][0] = term;
    select
}

#[test]
fn wide_projections_bind_the_source_and_the_complete_image() {
    let name = "é".repeat(62) + "ßΣ";
    assert_eq!(name.len(), 128);
    let doc = issue(&name, "", columns::WIDE_SCHEMA);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let imported = Imported::import(&doc).unwrap();
    let tag = |s: &str| {
        Some(
            Literal::new_language_tagged_literal(s, "fr-ca")
                .unwrap()
                .into(),
        )
    };
    for (expr, expected, other, outside) in [
        ("STR(?x)", literal(&name), literal("z"), tag(&name)),
        ("LANG(?x)", literal(""), literal("en"), tag("")),
        (
            "STRDT(?x,<http://www.w3.org/2001/XMLSchema#string>)",
            literal(&name),
            literal("z"),
            tag(&name),
        ),
        (
            "<http://www.w3.org/2001/XMLSchema#string>(?x)",
            literal(&name),
            literal("z"),
            tag(&name),
        ),
        ("STRLANG(?x,'fr-CA')", tag(&name), tag("z"), literal(&name)),
        (
            "CONCAT('λ',?x,'!')",
            literal(&format!("λ{name}!")),
            literal("λz!"),
            literal("λz?"),
        ),
        (
            "ENCODE_FOR_URI(?x)",
            literal(&("%C3%A9".repeat(62) + "%C3%9F%CE%A3")),
            literal("z"),
            literal("%7A"),
        ),
    ] {
        let mut r = projected(expr);
        let report = r.explain();
        assert!(
            report.first_failure.is_none(),
            "{expr} {:?}",
            report.first_failure
        );
        assert!(!report.public_projection);
        assert_eq!(report.result_rows, 16);
        r.max_bytes = report.encoded_bytes as u32;
        let p = evaluate(&r, &[&imported]);
        compare(&r, &graph, &p);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            [vec![expected]]
        );
        let template = local(r.shape().unwrap());
        assert!(valid(&template, p.clone()));
        assert!(!valid(&template, repack(&p, changed(&p, other))));
        for bad in [
            outside,
            None,
            Some(oxrdf::BlankNode::new_unchecked("b0").into()),
        ] {
            if let Ok(release) = p
                .statement
                .shape
                .program
                .as_ref()
                .unwrap()
                .release(Some(changed(&p, bad)))
            {
                let mut altered = p.clone();
                altered.statement.release = release;
                assert!(!valid(&template, altered), "{expr}");
            }
        }
        let mut altered = p.clone();
        altered.slots[0].table.pages[5][0][3] += Fr::from(1);
        assert!(!valid(&template, altered));
        r.max_bytes -= 1;
        assert!(matches!(r.admit(r.verification_key), Err(Error::Capacity)));
    }
}

#[test]
fn encoded_images_are_canonical_and_only_apply_at_release() {
    let r = projected("ENCODE_FOR_URI(?x)");
    let doc = issue("a + %/", "", columns::WIDE_SCHEMA);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    let program = p.statement.shape.program.as_ref().unwrap();
    assert_eq!(
        p.statement.release.select.as_ref().unwrap().rows,
        [vec![literal("a%20%2B%20%25%2F")]]
    );
    for s in [
        "%",
        "%G0",
        "%FF",
        "%2f",
        "%61",
        "a+b",
        "a b",
        "é",
        &"a".repeat(129),
    ] {
        assert!(
            program.release(Some(changed(&p, literal(s)))).is_err(),
            "{s}"
        );
    }
    for q in [
        "SELECT (ENCODE_FOR_URI(?x) AS ?v) {?s :category ?x}",
        "SELECT (STR(?s) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (CONCAT(?x,?x) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (STRLANG(?x,'?') AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (STRDT(?x,<urn:custom>) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (STRLEN(ENCODE_FOR_URI(?x)) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (ENCODE_FOR_URI(?x) AS ?v) {OPTIONAL {?s <https://schema.org/name> ?x}}",
        "SELECT ?v {?s <https://schema.org/name> ?x BIND(ENCODE_FOR_URI(?x) AS ?v) FILTER(BOUND(?v))}",
        "SELECT ?v {{ SELECT (ENCODE_FOR_URI(?x) AS ?v) {?s <https://schema.org/name> ?x} } FILTER(BOUND(?v))}",
    ] {
        assert!(Plan::with_schema(q,1,64,columns::WIDE_SCHEMA).is_err(),"{q}");
    }
    let bound = projected("ENCODE_FOR_URI(?x)").explain();
    assert_eq!(bound.expressions.last().unwrap().lexical_bytes, 384);
}

#[test]
fn full_iris_and_fixed_affixes_round_trip() {
    let iri = format!("urn:{}", "x".repeat(252));
    let extra = format!(
        "<{iri}> <urn:payments:p> \"1\"^^<{}> .\n",
        xsd::INTEGER.as_str()
    );
    let doc = issue("a", &extra, columns::NUMERIC_SCHEMA);
    let r = wide("SELECT (STR(?s) AS ?v) {?s :p ?x}", columns::NUMERIC_SCHEMA);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare(
        &r,
        &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
        &p,
    );
    assert_eq!(
        p.statement.release.select.as_ref().unwrap().rows,
        [vec![literal(&iri)]]
    );
    let program = p.statement.shape.program.as_ref().unwrap();
    for bad in [
        literal("bad IRI"),
        literal(&(iri.clone() + "x")),
        Some(oxrdf::NamedNode::new(&*iri).unwrap().into()),
    ] {
        assert!(program.release(Some(changed(&p, bad))).is_err());
    }
    let template = local(r.shape().unwrap());
    assert!(valid(&template, p.clone()));
    assert!(!valid(&template, repack(&p, changed(&p, literal("urn:y")))));
    let prefix = "a".repeat(128);
    let r = projected(&format!("CONCAT('{prefix}',?x)"));
    let report = r.explain();
    assert_eq!(report.expressions.last().unwrap().lexical_bytes, 256);
    let doc = issue(&"b".repeat(128), "", columns::WIDE_SCHEMA);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    let program = p.statement.shape.program.as_ref().unwrap();
    assert!(program
        .release(Some(changed(&p, literal("missing"))))
        .is_err());
    assert!(program
        .release(Some(changed(
            &p,
            literal(&(prefix.clone() + &"b".repeat(129)))
        )))
        .is_err());
    assert!(projected(&format!("CONCAT('{prefix}a',?x)"))
        .explain()
        .first_failure
        .is_some());
}

#[test]
fn endpoint_proof_binds_projected_answer_and_query() {
    let mut r = projected("ENCODE_FOR_URI(?x)");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let mut length = None;
    for extra in ["", "<urn:other> <urn:private> \"fact\" .\n"] {
        let doc = issue("a + %/", extra, columns::WIDE_SCHEMA);
        let wallet = [Imported::import(&doc).unwrap()];
        let ev = approved
            .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &ev).unwrap();
        let actual = ev.select.as_ref().unwrap();
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        assert_eq!(
            actual.rows,
            sparq_engine::query(&graph, &r.query).unwrap().rows
        );
        let sizes = (ev.proof.len(), actual.json().to_string().len());
        assert_eq!(*length.get_or_insert(sizes), sizes);
        for value in ["a%20%2b%20%25%2F", "different"] {
            let mut wrong = ev.clone();
            wrong.select.as_mut().unwrap().rows[0][0] = literal(value);
            assert!(owner.verify(&r, &wrong).is_err());
        }
        let mut changed = r.clone();
        changed.query = changed.query.replace("ENCODE_FOR_URI", "STR");
        assert!(owner.verify(&changed, &ev).is_err());
        let mut broken = ev.clone();
        broken.proof[0] ^= 1;
        assert!(owner.verify(&r, &broken).is_err());
    }
}

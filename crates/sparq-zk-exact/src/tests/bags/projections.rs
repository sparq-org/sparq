mod reference;
mod text;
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
        "SELECT (STRLANG(?x,'?') AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (STRDT(?x,<urn:custom>) AS ?v) {?s <https://schema.org/name> ?x}",
    ] {
        assert!(
            Plan::with_schema(q, 1, 64, columns::WIDE_SCHEMA).is_err(),
            "{q}"
        );
    }
    for q in [
        "SELECT (STR(?s) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (CONCAT(?x,?x) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (STRLEN(ENCODE_FOR_URI(?x)) AS ?v) {?s <https://schema.org/name> ?x}",
        "SELECT (ENCODE_FOR_URI(?x) AS ?v) {OPTIONAL {?s <https://schema.org/name> ?x}}",
        "SELECT ?v {?s <https://schema.org/name> ?x BIND(ENCODE_FOR_URI(?x) AS ?v) FILTER(BOUND(?v))}",
        "SELECT ?v {{ SELECT (ENCODE_FOR_URI(?x) AS ?v) {?s <https://schema.org/name> ?x} } FILTER(BOUND(?v))}",
    ] {
        let plan = Plan::with_schema(q,1,64,columns::WIDE_SCHEMA).unwrap_or_else(|e| panic!("{q} {e:?}"));
        assert_eq!(plan.conditions(), [Condition::ShortText], "{q}");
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
    // Over several credentials the words of a cell name its kind instead.
    let mut two = r.clone();
    two.max_credentials = 2;
    let other = issue(
        "b",
        "<urn:other> <urn:payments:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        columns::NUMERIC_SCHEMA,
    );
    let wallet = [&doc, &other].map(|d| Imported::import(d).unwrap());
    let p = evaluate(&two, &wallet.each_ref());
    let both = format!("{}{}", doc.document, other.document);
    compare(
        &two,
        &sparq_core::Graph::load_str(&both, "ntriples").unwrap(),
        &p,
    );
    assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 2);
    let template = local(two.shape().unwrap());
    assert!(valid(&template, p.clone()));
    assert!(!valid(&template, repack(&p, changed(&p, literal("urn:a")))));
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
        changed.query.push_str(" # same layout");
        assert_eq!(changed.shape().unwrap(), r.shape().unwrap());
        assert!(owner.verify(&changed, &ev).is_err());
        changed.query = changed.query.replace("ENCODE_FOR_URI", "STR");
        assert!(owner.verify(&changed, &ev).is_err());
        let mut broken = ev.clone();
        broken.proof[0] ^= 1;
        assert!(owner.verify(&r, &broken).is_err());
    }
}

#[test]
fn computed_text_budget_and_order_use_the_escaped_image() {
    let mut r = projected("ENCODE_FOR_URI(?x)");
    r.max_credentials = 4;
    r.max_bytes = 32 * 1024;
    let report = r.explain();
    assert_eq!(report.first_failure, None);
    assert_eq!(report.result_rows, 64);
    let full = Select {
        variables: vec!["out".into()],
        rows: vec![vec![literal(&"%00".repeat(128))]; 64],
    };
    assert_eq!(
        report.encoded_bytes,
        full.json().to_string().len() + crate::service::envelope_bytes(&r) - 27
    );
    r.max_bytes = report.encoded_bytes as u32;
    assert_eq!(r.explain().first_failure, None);
    r.max_bytes -= 1;
    let under = r.explain();
    assert!(under
        .first_failure
        .unwrap()
        .starts_with("presentation bytes"));
    assert_eq!(under.setup_bytes, 0);
    let doc = issue("A", "<urn:a> <https://schema.org/name> \"é\" .\n<urn:b> <https://schema.org/name> \"A\" .\n<urn:c> <https://schema.org/name> \"é\" .\n", columns::WIDE_SCHEMA);
    let mut r = projected("ENCODE_FOR_URI(?x)");
    r.query.push_str(" ORDER BY ?out");
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare(
        &r,
        &sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap(),
        &p,
    );
    let mut result = p.statement.release.select.clone().unwrap();
    assert_eq!(
        result.rows,
        ["%C3%A9", "%C3%A9", "A", "A"].map(|s| vec![literal(s)])
    );
    assert!(valid(&local(r.shape().unwrap()), p.clone()));
    result.rows.swap(0, 2);
    assert!(p
        .statement
        .shape
        .program
        .as_ref()
        .unwrap()
        .release(Some(result))
        .is_err());
}

#[test]
fn fixed_text_is_bound_per_request_while_reusing_setup() {
    let a = projected("STRLANG(?x,'fr')");
    let b = projected("STRLANG(?x,'en-us')");
    assert_eq!(a.shape().unwrap(), b.shape().unwrap());
    let mut r = projected("CONCAT('x',?x)");
    assert_ne!(a.shape().unwrap(), r.shape().unwrap());
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let doc = issue("a", "", columns::WIDE_SCHEMA);
    let wallet = [Imported::import(&doc).unwrap()];
    let first = approved
        .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
        .unwrap();
    owner.verify(&r, &first).unwrap();
    assert_eq!(first.select.as_ref().unwrap().rows, [vec![literal("xa")]]);
    r.query = r.query.replace("'x'", "'y'");
    assert!(owner.verify(&r, &first).is_err());
    let second = approved
        .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
        .unwrap();
    owner.verify(&r, &second).unwrap();
    assert_eq!(second.select.as_ref().unwrap().rows, [vec![literal("ya")]]);
    let mut forged = first;
    forged.select = second.select;
    assert!(owner.verify(&r, &forged).is_err());
}

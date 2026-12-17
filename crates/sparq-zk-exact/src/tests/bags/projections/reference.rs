use super::*;
use columns::REFERENCE_SCHEMA;

fn resolve(base: &str, call: &str) -> Request {
    wide(
        &format!("BASE <{base}> SELECT ({call}(?x) AS ?v) {{?s <https://schema.org/name> ?x}}"),
        REFERENCE_SCHEMA,
    )
}

#[test]
fn reference_views_bind_context_suffix_errors_and_padding() {
    let full = "é".repeat(64);
    let long = "https://h/".to_owned() + &"a".repeat(245) + "/";
    assert_eq!(long.len(), 256);
    let mut extra = String::new();
    for (i, name) in [
        "", "?", "#a", "../x", "./x", "//else/a", "/x/../y", "urn:x", "bad iri", "x%zz", "a:b",
        "é", &full,
    ]
    .iter()
    .enumerate()
    {
        extra += &format!(
            "<urn:s{i}> <{}> {} .\n",
            columns::table::NAME,
            Literal::new_simple_literal(*name)
        );
    }
    let doc = issue("x", &extra, REFERENCE_SCHEMA);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let imported = Imported::import(&doc).unwrap();
    for (base, call, view) in [
        ("urn:base:", "IRI", 0),
        ("x:/a?q#f", "URI", 1),
        ("https://h/a/b?q#frag", "IRI", 2),
        (&long, "IRI", 2),
    ] {
        let mut r = resolve(base, call);
        let report = r.explain();
        assert_eq!(report.first_failure, None, "{base}");
        assert!(!report.public_projection);
        assert_eq!(
            report.expressions.last().unwrap().encoding,
            WidthEncoding::SignedIdentity
        );
        r.max_bytes = report.encoded_bytes as u32;
        let p = evaluate(&r, &[&imported]);
        compare(&r, &graph, &p);
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()), "{base}");
        let mut changed = p.statement.release.select.clone().unwrap();
        assert_eq!(changed.rows.len(), 14);
        let next = changed
            .rows
            .iter()
            .position(|row| *row != changed.rows[0])
            .unwrap();
        changed.rows[next - 1] = changed.rows[next].clone();
        assert!(!valid(&t, repack(&p, changed)));
        for i in [0, 14] {
            for j in 0..2 {
                let mut changed = p.clone();
                changed.slots[0].table.references.data[view][i][j] += Fr::from(1);
                assert!(!valid(&t, changed));
            }
        }
        let mut changed = p.clone();
        changed.slots[0].table.references.roots[view] += Fr::from(1);
        assert!(!valid(&t, changed));
        r.max_bytes -= 1;
        assert!(matches!(r.admit(r.verification_key), Err(Error::Capacity)));
    }
    for base in ["x:/a/b", &format!("{long}x")] {
        assert!(resolve(base, "IRI").explain().first_failure.is_some());
    }
}

#[test]
fn proof_hides_relative_or_absolute_spelling() {
    let mut r = resolve("https://h/a/b?q#f", "IRI");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let bytes = setup.encode();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &bytes)
        .unwrap();
    assert_eq!(bytes[2] & 116, 80);
    let mut obsolete = bytes.clone();
    obsolete[2] = 68;
    let old_pin: Digest = <sha2::Sha256 as sha2::Digest>::digest(&obsolete).into();
    assert!(VerifierKey::register_own(&obsolete, old_pin).is_err());
    let mut damaged = bytes;
    damaged[2] ^= 64;
    assert!(HolderCache::default()
        .prefetch(owner.digest(), &damaged)
        .is_err());
    let mut layout = None;
    for raw in ["./x", "x", "https://h/a/x", "//h/other/../a/x"] {
        let doc = issue(raw, "", REFERENCE_SCHEMA);
        let wallet = [Imported::import(&doc).unwrap()];
        let ev = approved
            .prove(&r, &r.domain, &wallet, |_| Some(0), |_, _| true)
            .unwrap();
        owner.verify(&r, &ev).unwrap();
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        let select = ev.select.as_ref().unwrap();
        assert_eq!(
            select.rows,
            sparq_engine::query(&graph, &r.query).unwrap().rows
        );
        assert_eq!(
            select.rows[0][0].as_ref().unwrap().to_string(),
            "<https://h/a/x>"
        );
        let current = (
            ev.proof.len(),
            crate::service::presentation(&r, &ev).len(),
            select.json(),
        );
        assert_eq!(layout.get_or_insert(current.clone()), &current);
        let mut other = r.clone();
        other.query = other.query.replace("h/a/", "h/b/");
        assert!(owner.verify(&other, &ev).is_err());
        other = r.clone();
        for issuer in &mut other.issuers {
            issuer.schema = columns::TEXT_SCHEMA;
        }
        assert!(owner.verify(&other, &ev).is_err());
        let mut changed = ev.clone();
        changed.select.as_mut().unwrap().rows[0][0] = None;
        assert!(owner.verify(&r, &changed).is_err());
        let mut changed = ev;
        changed.proof[0] ^= 1;
        assert!(owner.verify(&r, &changed).is_err());
    }
}

#[test]
fn authority_references_preserve_duplicate_results() {
    let r = resolve("https://h/a/b", "IRI");
    let extra = "<urn:other> <https://schema.org/name> \"//other/b\" .\n";
    let doc = issue("//other/a/../b", extra, REFERENCE_SCHEMA);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare(&r, &graph, &p);
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let mut answer = p.statement.release.select.clone().unwrap();
    let term = |iri| Some(Term::NamedNode(oxrdf::NamedNode::new(iri).unwrap()));
    assert_eq!(answer.rows, vec![vec![term("https://other/b")]; 2]);
    answer.rows[0][0] = term("https://other/a/../b");
    assert!(!valid(&t, repack(&p, answer)));
}

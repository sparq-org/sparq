use super::*;
use bbs::SecretKey;
use oxrdf::NamedNode;
use range::{Bounds, Kind};

fn iri_term(iri: &str) -> Term {
    NamedNode::new(iri).unwrap().into()
}

// Assemble from actual issuer signatures, independently of the holder's
// solution tracing. Each component is finalized against the stated view
// and answer, including in cases the honest holder would never produce.
fn present(person: &str, score: i64, result: Answer) -> (QueryRequest, Presentation) {
    let registry = SecretKey::generate();
    let employer = SecretKey::generate();
    let req = QueryRequest {
        query: "SELECT ?org WHERE { ?s <urn:score> ?n . ?s <urn:works> ?org FILTER (?n >= 18 && ?n <= 31) }".into(),
        domain: "urn:verifier".into(),
        challenge: [4;32],
        trusted_issuers:vec![registry.public_key(),employer.public_key()],
        max_result_size: 2,
        max_presentation_bytes: 100_000,
    };
    let credentials = [
        issue(
            &registry,
            &format!(
                r#"<urn:alice> <urn:score> "{score}"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
            ),
        )
        .unwrap(),
        issue(&employer, &format!("<{person}> <urn:works> <urn:org> .")).unwrap(),
    ];
    let subject = Term::BlankNode(BlankNode::default());
    let node = BlankNode::default();
    let view = vec![
        View {
            issuer: 0,
            statements: vec![Some([
                subject.clone(),
                iri_term("urn:score"),
                Term::BlankNode(node.clone()),
            ])],
        },
        View {
            issuer: 1,
            statements: vec![Some([subject, iri_term("urn:works"), iri_term("urn:org")])],
        },
    ];
    let mut masks = HashMap::new();
    let mut commitments = vec![];
    let mut pending = vec![];
    for (credential, graph) in credentials.iter().zip(&view) {
        let (init, input) = credential.init(graph, &mut masks).unwrap();
        pending.push(init);
        frame(&mut commitments, &input);
    }
    let mut input = vec![];
    let range = range::init(
        Bounds {
            kind: Kind::Integer,
            lo: 18,
            hi: 31,
        },
        21,
        masks[&node],
        &mut input,
    )
    .unwrap();
    frame(&mut commitments, &input);
    let ranges = vec![(
        RangeKey {
            node,
            variable: "n".into(),
        },
        range,
    )];
    let p = assemble(&req, view, result, pending, ranges, commitments).unwrap();
    (req, p)
}

fn expected() -> Answer {
    Answer::Select {
        variables: vec!["org".into()],
        rows: vec![vec![iri_term("urn:org")]],
    }
}

#[test]
fn reject_distinct_signed_subjects_under_one_placeholder() {
    let (req, p) = present("urn:bob", 21, expected());
    assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
}

#[test]
fn reject_in_range_opening_for_an_out_of_range_signed_message() {
    for score in [17, 32] {
        let (req, p) = present("urn:alice", score, expected());
        assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
    }
}

#[test]
fn recompute_answer_even_when_proof_binds_a_different_answer() {
    let (req, p) = present(
        "urn:alice",
        21,
        Answer::Select {
            variables: vec!["org".into()],
            rows: vec![vec![iri_term("urn:other")]],
        },
    );
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
}

#[test]
fn verify_signature_and_range_after_outer_digest_checks() {
    let (req, p) = present("urn:alice", 21, expected());
    verify(&req, &p).unwrap();
    let mut fake = p.clone();
    fake.view[1].statements[0].as_mut().unwrap()[2] = iri_term("urn:other");
    fake.input_commitment = digest(&fake.view).unwrap();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut wrong = req.clone();
    wrong.trusted_issuers.swap(0, 1);
    let mut fake = p.clone();
    fake.request_digest = digest((declaration(), &wrong)).unwrap();
    assert_eq!(verify(&wrong, &fake), Err(Error::InvalidProof));
    let mut fake = p.clone();
    fake.ranges.clear();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut fake = p.clone();
    fake.signatures.pop();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut fake = p.clone();
    fake.signatures[0].hidden.pop();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut wire = serde_json::to_value(&p).unwrap();
    wire["ranges"][0][1][1]["bits"][0]["c0"] = serde_json::json!("00".repeat(32));
    let fake: Presentation = serde_json::from_value(wire).unwrap();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
}

#[test]
fn proof_initializations_require_exact_response_and_bit_counts() {
    let (req, p) = present("urn:alice", 21, expected());
    let layout = p.view[0].layout(req.trusted_issuers[0]).unwrap();
    let mut proof = p.signatures[0].clone();
    let check = |proof: &Proof| {
        layout
            .params
            .verify_init(proof, &layout.disclosed, p.challenge)
    };
    assert!(check(&proof).is_ok());
    proof.hidden.push(bbs::random());
    assert_eq!(check(&proof), Err(Error::InvalidProof));
    let bounds = Bounds {
        kind: Kind::Integer,
        lo: 18,
        hi: 31,
    };
    let response = *p.signatures[0].hidden.last().unwrap();
    let reconstruct =
        |bounds| range::verify_init(bounds, &p.ranges[0].1, response, p.challenge, &mut vec![]);
    assert!(reconstruct(bounds).is_ok());
    assert_eq!(
        reconstruct(Bounds { hi: 63, ..bounds }),
        Err(Error::InvalidProof)
    );
}

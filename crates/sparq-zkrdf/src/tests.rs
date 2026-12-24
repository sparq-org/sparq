use super::*;
use bbs::SecretKey;
use oxrdf::NamedNode;
use range::{Bounds, Kind};

thread_local! {
    pub(super) static INPUT_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SIGNED_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static PAIR_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INDICES: std::cell::Cell<Option<&'static [usize]>> = const { std::cell::Cell::new(None) };
}

// Script only witness indices on this test thread. Signature randomness,
// placeholders and the choice among verified ties still use the OS.
pub(super) fn scripted_index(len: usize) -> Option<usize> {
    let (&i, rest) = INDICES
        .get()?
        .split_first()
        .expect("unexpected witness draw");
    assert!(i < len);
    INDICES.set(Some(rest));
    Some(i)
}

pub(super) fn with_indices<T>(indices: &'static [usize], run: impl FnOnce() -> T) -> T {
    assert!(INDICES.replace(Some(indices)).is_none());
    let result = run();
    assert_eq!(INDICES.take(), Some(&[][..]));
    result
}

fn iri_term(iri: &str) -> Term {
    NamedNode::new(iri).unwrap().into()
}

// Assemble from actual issuer signatures, independently of the holder's
// solution tracing. Each component is finalized against the stated view
// and answer, including in cases the honest holder would never produce.
fn present(person: &str, score: i64, result: Answer) -> (QueryRequest, Presentation) {
    present_with_issuer(person, score, result, "urn:registry")
}

fn present_with_issuer(
    person: &str,
    score: i64,
    result: Answer,
    stated: &str,
) -> (QueryRequest, Presentation) {
    present_range(
        Profile::Ask,
        person,
        &format!(r#""{score}"^^<http://www.w3.org/2001/XMLSchema#integer>"#),
        result,
        stated,
        "?n >= 18 && ?n <= 31",
        21,
    )
}

fn present_range(
    profile: Profile,
    person: &str,
    value: &str,
    result: Answer,
    stated: &str,
    condition: &str,
    witness: i64,
) -> (QueryRequest, Presentation) {
    let query = if profile == Profile::Matches {
        "SELECT ?org"
    } else {
        "ASK"
    };
    let registry = SecretKey::generate();
    let employer = SecretKey::generate();
    let req = QueryRequest {
        profile,
        query: format!(
            "{query} WHERE {{ ?s <urn:score> ?n . ?s <urn:works> ?org FILTER ({condition}) }}"
        ),
        domain: "urn:verifier".into(),
        challenge: [4; 32],
        trusted_issuers: vec![
            IssuerKey {
                issuer: "urn:registry".into(),
                verification_method: "urn:key:a".into(),
                key: registry.public_key(),
            },
            IssuerKey {
                issuer: "urn:employer".into(),
                verification_method: "urn:key:b".into(),
                key: employer.public_key(),
            },
        ],
        max_result_size: 2,
        max_presentation_bytes: 100_000,
    };
    let metadata = |issuer: &str| {
        format!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:vc> <https://www.w3.org/2018/credentials#issuer> <{issuer}> ."
    )
    };
    let credentials = [
        profile
            .issue(
                &registry,
                &format!(
                    r#"<urn:alice> <urn:score> {value} .
{}"#,
                    metadata(stated)
                ),
            )
            .unwrap(),
        profile
            .issue(
                &employer,
                &format!(
                    "<{person}> <urn:works> <urn:org> .\n{}",
                    metadata("urn:employer")
                ),
            )
            .unwrap(),
    ];
    let subject = Term::BlankNode(BlankNode::default());
    let node = BlankNode::default();
    let mut view = vec![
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
    for (graph, credential) in view.iter_mut().zip(&credentials) {
        let masked = graph.statements.pop().unwrap();
        graph.statements = credential
            .facts
            .iter()
            .map(|fact| {
                if rdf::required(fact) {
                    Some(fact.clone())
                } else {
                    masked.clone()
                }
            })
            .collect();
    }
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
        req.plan()
            .unwrap()
            .bounds(0, &oxrdf::Variable::new("n").unwrap())
            .unwrap(),
        witness,
        masks[&node],
        &mut input,
    )
    .unwrap();
    frame(&mut commitments, &input);
    let ranges = vec![(
        RangeKey {
            scope: 0,
            node,
            variable: "n".into(),
        },
        range,
    )];
    let p = assemble(&req, view, result, pending, ranges, commitments).unwrap();
    (req, p)
}

#[test]
fn each_signed_root_must_name_the_issuer_of_its_own_key() {
    let (req, p) = present_with_issuer("urn:alice", 21, Answer::Ask(true), "urn:employer");
    assert_eq!(verify(&req, &p), Err(Error::UntrustedIssuer));
    for issuer in ["urn:registry", "urn:employer"] {
        let (req, p) = present_range(
            Profile::Matches,
            "urn:alice",
            r#""21"^^<http://www.w3.org/2001/XMLSchema#integer>"#,
            Answer::Select {
                variables: vec!["org".into()],
                rows: vec![vec![iri_term("urn:org")]],
            },
            issuer,
            "?n = 21",
            21,
        );
        let expected = if issuer == "urn:registry" {
            Ok(ResultKind::AuthenticatedMatches)
        } else {
            Err(Error::UntrustedIssuer)
        };
        assert_eq!(verify(&req, &p), expected);
    }
}

#[test]
fn each_issuer_can_contribute_only_one_signed_view() {
    let key = SecretKey::generate();
    let other = SecretKey::generate();
    let mut req = QueryRequest {
        profile: Profile::Ask,
        query: "ASK { ?s <urn:role> <urn:editor> }".into(),
        domain: "urn:verifier".into(),
        challenge: [4; 32],
        trusted_issuers: [&key, &other]
            .into_iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: "urn:registry".into(),
                verification_method: format!("urn:key:{i}"),
                key: key.public_key(),
            })
            .collect(),
        max_result_size: 1,
        max_presentation_bytes: 100_000,
    };
    let doc = "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
               <urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:registry> .
               <urn:a> <urn:role> <urn:editor> .
               <urn:a> <urn:team> <urn:blue> .";
    let first = issue(&key, doc).unwrap();
    for (index, issuer) in [(0, "urn:registry"), (1, "urn:registry"), (1, "urn:other")] {
        req.trusted_issuers[index].issuer = issuer.into();
        let second = if index == 0 {
            first.clone()
        } else {
            issue(&other, &doc.replace("urn:registry", issuer)).unwrap()
        };
        let mut view = vec![];
        let mut proofs = vec![];
        let mut commitments = vec![];
        for (credential, issuer, show_team) in [(&first, 0, false), (&second, index, true)] {
            let graph = View {
                issuer,
                statements: credential
                    .facts
                    .iter()
                    .map(|fact| {
                        (show_team || fact[1] != iri_term("urn:team")).then(|| fact.clone())
                    })
                    .collect(),
            };
            let (init, input) = credential.init(&graph, &mut HashMap::new()).unwrap();
            frame(&mut commitments, &input);
            proofs.push(init);
            view.push(graph);
        }
        let p = assemble(&req, view, Answer::Ask(true), proofs, vec![], commitments).unwrap();
        let expected = if issuer == "urn:registry" {
            Err(Error::UntrustedIssuer)
        } else {
            Ok(ResultKind::Contained)
        };
        assert_eq!(verify(&req, &p), expected);
    }
}

#[test]
fn every_filled_entry_obeys_the_root_rules() {
    let root = Term::BlankNode(BlankNode::default());
    let ty = iri_term("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let vc = iri_term("https://www.w3.org/2018/credentials#VerifiableCredential");
    let issuer = iri_term("https://www.w3.org/2018/credentials#issuer");
    let name = iri_term("urn:issuer");
    let other = Term::BlankNode(BlankNode::default());
    let type_entry = [root.clone(), ty.clone(), vc.clone()];
    let issuer_entry = [root.clone(), issuer.clone(), name.clone()];
    let valid = View {
        issuer: 0,
        statements: vec![Some(type_entry.clone()), Some(issuer_entry.clone())],
    };
    valid.check_issuer("urn:issuer").unwrap();
    for index in 0..2 {
        let mut missing = valid.clone();
        missing.statements[index] = None;
        assert!(missing.check_issuer("urn:issuer").is_err());
    }
    for extra in [
        [other.clone(), ty.clone(), vc],
        [other.clone(), ty, root.clone()],
        [other.clone(), issuer.clone(), name.clone()],
        [
            root.clone(),
            iri_term("https://w3id.org/sparq/vcq#verifiedIssuer"),
            name.clone(),
        ],
    ] {
        let mut invalid = valid.clone();
        invalid.statements.push(Some(extra));
        assert!(invalid.check_issuer("urn:issuer").is_err());
    }
    for entry in [[other.clone(), issuer.clone(), name], [root, issuer, other]] {
        let mut invalid = valid.clone();
        invalid.statements[1] = Some(entry);
        assert!(invalid.check_issuer("urn:issuer").is_err());
    }
}

#[test]
fn reject_distinct_signed_subjects_under_one_placeholder() {
    let (req, p) = present("urn:bob", 21, Answer::Ask(true));
    assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
}

#[test]
fn reject_in_range_opening_for_an_out_of_range_signed_message() {
    for score in [17, 32] {
        let (req, p) = present("urn:alice", score, Answer::Ask(true));
        assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
    }
}

#[test]
fn refuse_projected_answers_even_when_the_proof_binds_them() {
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
    let (req, p) = present("urn:alice", 21, Answer::Ask(true));
    verify(&req, &p).unwrap();
    let mut fake = p.clone();
    fake.view[1].statements[0].as_mut().unwrap()[2] = iri_term("urn:other");
    fake.input_commitment = digest(&fake.view).unwrap();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut wrong = req.clone();
    wrong.trusted_issuers.swap(0, 1);
    assert_eq!(verify(&wrong, &p), Err(Error::InvalidRequest));
    let mut wrong = req.clone();
    wrong.trusted_issuers[0].verification_method = "urn:key:0".into();
    let mut fake = p.clone();
    fake.request_digest = digest((declaration(), &wrong)).unwrap();
    assert_eq!(verify(&wrong, &fake), Err(Error::InvalidProof));
    let mut fake = p.clone();
    fake.ranges.clear();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut fake = p.clone();
    fake.ranges.push(p.ranges[0].clone());
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut fake = p.clone();
    fake.signatures.pop();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut fake = p.clone();
    fake.signatures[0].hidden.pop();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
    let mut wire = serde_json::to_value(&p).unwrap();
    wire["ranges"][0][1][1]["bits"][0]["c0"] = serde_json::json!("00".repeat(32));
    let fake: Presentation =
        Presentation::decode(&req, &serde_json::to_vec(&wire).unwrap()).unwrap();
    assert_eq!(verify(&req, &fake), Err(Error::InvalidProof));
}

#[test]
fn proof_initializations_require_exact_response_and_bit_counts() {
    let (req, p) = present("urn:alice", 21, Answer::Ask(true));
    let layout = p.view[0]
        .layout(req.profile, req.trusted_issuers[0].key)
        .unwrap();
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
        kind: Kind::LegacyInteger,
        lo: 18,
        hi: 31,
    };
    let response = *p.signatures[0].hidden.last().unwrap();
    for outside in [17, 32] {
        assert!(matches!(
            range::init(bounds, outside, Scalar::ONE, &mut vec![]),
            Err(Error::InvalidProof)
        ));
    }
    let reconstruct =
        |bounds| range::verify_init(bounds, &p.ranges[0].1, response, p.challenge, &mut vec![]);
    assert!(reconstruct(bounds).is_ok());
    assert_eq!(
        reconstruct(Bounds { hi: 63, ..bounds }),
        Err(Error::InvalidProof)
    );
}

#[test]
fn holder_skips_a_choice_that_exceeds_the_view_limit() {
    let keys: Vec<_> = (0..5).map(|_| SecretKey::generate()).collect();
    let req = QueryRequest {
        profile: Profile::Ask,
        query: "ASK { ?a <urn:in> <urn:A> ; <urn:k1> ?v1 ; <urn:k2> ?v2 ; <urn:k3> ?v3 ; <urn:k4> ?v4 }".into(),
        domain: "urn:verifier".into(),
        challenge: [5; 32],
        trusted_issuers: keys
            .iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: format!("urn:issuer:{i}"),
                verification_method: format!("urn:issuer:{i}#key"),
                key: key.public_key(),
            })
            .collect(),
        max_result_size: 2,
        max_presentation_bytes: 1_000_000,
    };
    let credential = |i: usize, claims: &str| {
        issue(
            &keys[i],
            &format!(
                "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
                 <urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:{i}> .\n{claims}"
            ),
        )
        .unwrap()
    };
    let first = credential(0, "<urn:a0> <urn:in> <urn:A> .");
    // Order the issuer's two credentials so that the first choice keeps `first`.
    let second = (0..)
        .map(|k| {
            credential(
                0,
                &format!(
                    "<urn:a1> <urn:in> <urn:A> .\n{}",
                    (1..5)
                        .map(|i| format!("<urn:a1> <urn:k{i}> <urn:z{k}> ."))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            )
        })
        .find(|c| c.document_hash() > first.document_hash())
        .unwrap();
    let others: Vec<_> = (1..5)
        .map(|i| credential(i, &format!("<urn:a0> <urn:k{i}> <urn:b{i}> .")))
        .collect();
    // With `first`, the solutions need five views.
    let mut over = vec![first.clone()];
    over.extend(others.iter().cloned());
    assert_eq!(prove(&req, &over).unwrap_err(), Error::Capacity);
    // The holder skips that choice and presents `second` alone.
    let mut wallet = over;
    wallet.push(second);
    let p = prove(&req, &wallet).unwrap();
    assert_eq!(p.view.len(), 1);
    assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
}

#[test]
fn selection_count_is_bounded_by_the_product() {
    assert_eq!(selection_count([]), Ok(1));
    assert_eq!(selection_count([8, 8]), Ok(MAX_SELECTIONS));
    let over = Err(Error::SelectionLimit {
        limit: MAX_SELECTIONS,
    });
    assert_eq!(selection_count([8, 9]), over);
    assert_eq!(selection_count([MAX_SELECTIONS + 1]), over);
    assert_eq!(selection_count([usize::MAX, 2]), over);
}

// An independent holder can choose the public labels and answer before
// finalizing the joint challenge. Exercise verification with valid signatures.
fn signed_views(
    query: &str,
    docs: &[&str],
    result: Answer,
    hide: bool,
) -> (QueryRequest, Presentation) {
    let mut req = QueryRequest {
        profile: Profile::Matches,
        query: query.into(),
        domain: "urn:verifier".into(),
        challenge: [91; 32],
        trusted_issuers: vec![],
        max_result_size: 12,
        max_presentation_bytes: 100_000,
    };
    let mut commitments = Vec::new();
    let mut proofs = Vec::new();
    let mut view = Vec::new();
    for (issuer, doc) in docs.iter().enumerate() {
        let key = SecretKey::generate();
        req.trusted_issuers.push(IssuerKey {
            issuer: format!("urn:i{issuer}"),
            verification_method: format!("urn:k{issuer}"),
            key: key.public_key(),
        });
        let text = format!("<urn:root> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
             <urn:root> <https://www.w3.org/2018/credentials#issuer> <urn:i{issuer}> .\n{doc}");
        let signed = Profile::Matches.issue(&key, &text).unwrap();
        let graph = View {
            issuer,
            statements: signed
                .facts
                .iter()
                .cloned()
                .map(|mut fact| {
                    if hide && !rdf::required(&fact) {
                        fact[0] = Term::BlankNode(BlankNode::default());
                    }
                    Some(fact)
                })
                .collect(),
        };
        let (init, input) = signed.init(&graph, &mut HashMap::new()).unwrap();
        frame(&mut commitments, &input);
        proofs.push(init);
        view.push(graph);
    }
    let p = assemble(&req, view, result, proofs, vec![], commitments).unwrap();
    (req, p)
}

#[test]
fn verifier_recomputes_bags_even_if_the_holder_binds_a_different_answer() {
    let query = "SELECT ?o { ?s <urn:p> ?o }";
    let doc = "<urn:s> <urn:p> <urn:o> .";
    let select = |value: &str, n| Answer::Select {
        variables: vec!["o".into()],
        rows: vec![vec![iri_term(value)]; n],
    };
    for answer in [select("urn:other", 1), select("urn:o", 2)] {
        let (req, p) = signed_views(query, &[doc], answer, true);
        assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
    }
    // A shared ground triple is one fact in the union, even if the
    // presentations use different placeholders for the subject.
    let (req, p) = signed_views(query, &[doc, doc], select("urn:o", 2), true);
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
    let (req, p) = signed_views(
        "SELECT DISTINCT ?o { ?s <urn:p> ?o }",
        &[doc, doc],
        select("urn:o", 1),
        true,
    );
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    let (req, p) = signed_views(
        "SELECT ?s { ?s <urn:p> ?o }",
        &[doc],
        Answer::Select {
            variables: vec!["s".into()],
            rows: vec![vec![iri_term("urn:s")]],
        },
        true,
    );
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
}

#[test]
fn check_result_requires_the_requested_columns_form_and_row_budget() {
    let plan = Plan::parse("SELECT ?o { ?s <urn:p> ?o }", Profile::Matches).unwrap();
    let select = |name: &str, rows| Answer::Select {
        variables: vec![name.into()],
        rows,
    };
    let row = vec![iri_term("urn:o")];
    let answer = select("o", vec![row.clone()]);
    assert_eq!(plan.check_result(&answer, 1), Ok(()));
    assert_eq!(plan.check_result(&answer, 0), Err(Error::Capacity));
    let graph = Answer::Construct {
        nquads: "<urn:x> <urn:p> <urn:o> .\n<urn:y> <urn:p> <urn:o> .\n".into(),
    };
    let construct = Plan::parse("CONSTRUCT WHERE { ?s <urn:p> ?o }", Profile::Matches).unwrap();
    assert_eq!(construct.check_result(&graph, 2), Ok(()));
    assert_eq!(construct.check_result(&graph, 1), Err(Error::Capacity));
    assert_eq!(
        Profile::Matches
            .declaration()
            .admit_answer(&Answer::Construct {
                nquads: String::new(),
            }),
        Err(Error::NoSolutions)
    );
    for bad in [select("s", vec![row]), Answer::Ask(true)] {
        assert_eq!(plan.check_result(&bad, 1), Err(Error::WrongAnswer));
    }
    assert_eq!(
        Profile::Matches
            .declaration()
            .admit_answer(&select("o", vec![])),
        Err(Error::NoSolutions)
    );
    for bad in [
        select("o", vec![vec![]]),
        select("o", vec![vec![BlankNode::default().into()]]),
        select("?", vec![vec![iri_term("urn:value")]]),
    ] {
        assert_eq!(
            Profile::Matches.declaration().admit_answer(&bad),
            Err(Error::WrongAnswer)
        );
    }
}

#[test]
fn signed_answers_still_need_a_full_construct_projection_and_distinct_groups() {
    let doc = "<urn:s> <urn:p> <urn:o> .";
    let q = "CONSTRUCT { <urn:x> <urn:q> ?o } WHERE { ?s <urn:p> ?o }";
    for (line, hidden) in [
        ("<urn:x> <urn:q> <urn:wrong> .\n", false),
        ("<urn:x> <urn:q> <urn:o> .\n", true),
    ] {
        let (req, p) = signed_views(
            q,
            &[doc],
            Answer::Construct {
                nquads: line.into(),
            },
            hidden,
        );
        assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
    }
    let select = Answer::Select {
        variables: vec!["o".into()],
        rows: vec![vec![iri_term("urn:o")]; 2],
    };
    let q = "SELECT ?o { ?s <urn:p> ?o } GROUP BY ?o";
    let (req, p) = signed_views(q, &[doc, doc], select.clone(), true);
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
    let q = "SELECT ?o { ?s <urn:p> ?o } GROUP BY ?s ?o";
    let (req, p) = signed_views(q, &[doc, doc], select, true);
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
    let (req, p) = signed_views(
        "SELECT ?o { ?s <urn:p> ?o } LIMIT 2",
        &[doc],
        Answer::Select {
            variables: vec!["o".into()],
            rows: vec![vec![iri_term("urn:o")]],
        },
        false,
    );
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
}

#[test]
fn signed_message_distinguishes_equal_numeric_and_temporal_values() {
    use oxrdf::vocab::xsd;
    let encode = |text: &str, datatype| {
        let (kind, x) =
            filters::number(&oxrdf::Literal::new_typed_literal(text, datatype)).unwrap();
        kind.encode(x)
    };
    let mut seen = vec![];
    for dt in [xsd::DATE_TIME, xsd::DATE_TIME_STAMP] {
        for text in [
            "1970-01-01T00:00:00Z",
            "1970-01-01T00:00:00+00:00",
            "1970-01-01T00:00:00-00:00",
            "1970-01-01T01:00:00+01:00",
        ] {
            let slot = encode(text, dt);
            assert!(!seen.contains(&slot));
            seen.push(slot);
        }
    }
    for dt in [xsd::INTEGER, xsd::UNSIGNED_INT] {
        let slot = encode("0", dt);
        assert!(!seen.contains(&slot));
        seen.push(slot);
    }
    assert_eq!(Kind::Integer.encode(i64::MIN), Scalar::ONE);
    assert_eq!(
        Kind::Date.encode(i64::MIN),
        Kind::Integer.encode(i64::MAX) + Scalar::ONE
    );
}

#[test]
fn holder_retries_when_the_masked_bag_cannot_distinguish_witnesses() {
    let keys = [SecretKey::generate(), SecretKey::generate()];
    let req = QueryRequest {
        profile: Profile::Matches,
        query: "SELECT ?o { ?s <urn:p> ?o }".into(),
        domain: "urn:verifier".into(),
        challenge: [7; 32],
        trusted_issuers: keys
            .iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: format!("urn:i{i}"),
                verification_method: format!("urn:k{i}"),
                key: key.public_key(),
            })
            .collect(),
        max_result_size: 2,
        max_presentation_bytes: 100_000,
    };
    let credential = |i: usize, obj: &str| {
        Profile::Matches.issue(&keys[i], &format!(
        "<urn:vc{i}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
        <urn:vc{i}> <https://www.w3.org/2018/credentials#issuer> <urn:i{i}> .\n\
        <urn:s{i}> <urn:p> <urn:{obj}> .")).unwrap()
    };
    let mut choices = [(credential(0, "a"), "a"), (credential(0, "b"), "b")];
    choices.sort_by_key(|(c, _)| c.document_hash());
    let [(first, obj), (next, _)] = choices;
    let other = credential(1, obj);
    for wallet in [
        [first.clone(), other.clone()],
        [other.clone(), first.clone()],
    ] {
        let mut p = prove(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(p.view.len(), 1);
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["o".into()],
                rows: vec![vec![iri_term(&format!("urn:{obj}"))]],
            }
        );
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        rows.push(rows[0].clone());
        assert!(verify(&req, &p).is_err());
        let mut sliced = req.clone();
        sliced.query.push_str(" LIMIT 2");
        assert_eq!(
            prove(&sliced, &wallet).unwrap_err(),
            Error::ResultNotProvable
        );
    }
    let p = prove(&req, &[first, next, other]).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["o".into()],
            rows: vec![vec![iri_term("urn:a")], vec![iri_term("urn:b")]],
        }
    );
}

#[test]
fn signed_placeholders_never_satisfy_a_comparison_without_a_claim() {
    let doc = "<urn:x> <urn:p> <urn:o> .";
    for (body, valid) in [
        ("?n <urn:p> ?o", true),
        ("?n <urn:p> ?o FILTER(?n = 7)", false),
        (
            "?n <urn:p> ?o OPTIONAL { ?n <urn:p> ?o FILTER(7 = ?n) }",
            false,
        ),
        (
            "{ ?n <urn:p> ?o FILTER(?n >= 7) } UNION { ?n <urn:absent> ?o }",
            false,
        ),
    ] {
        let query = format!("SELECT ?o {{ {body} }}");
        let answer = Answer::Select {
            variables: vec!["o".into()],
            rows: vec![vec![iri_term("urn:o")]],
        };
        // Each proof really binds its request and claimed row. The signed
        // subject hidden behind ?n is an IRI, with no numeric opening.
        let (req, p) = signed_views(&query, &[doc], answer, true);
        assert!(p.ranges.is_empty());
        let expected = if valid {
            Ok(ResultKind::AuthenticatedMatches)
        } else {
            Err(Error::WrongAnswer)
        };
        assert_eq!(verify(&req, &p), expected, "{body}");
    }
}

#[test]
fn signed_witnesses_must_match_the_chosen_pattern_and_inline_data() {
    let doc = "<urn:x> <urn:p> <urn:o> .";
    for (body, n) in [
        ("{ ?s <urn:p> ?o } UNION { ?s <urn:missing> ?o }", 2),
        ("?s <urn:p> ?o OPTIONAL { ?s <urn:missing> ?v }", 1),
        ("?s <urn:p> ?o VALUES ?o { <urn:missing> }", 1),
        ("?s <urn:p> ?v BIND(<urn:missing> AS ?o)", 1),
    ] {
        let q = format!("SELECT ?o {{ {body} }}");
        let result = Answer::Select {
            variables: vec!["o".into()],
            rows: vec![vec![iri_term("urn:o")]; n],
        };
        let (req, p) = signed_views(&q, &[doc], result, false);
        assert!(verify(&req, &p).is_err(), "{q}");
    }
}

#[test]
fn range_openings_cannot_substitute_a_different_signed_type_or_instant() {
    let xsd = "http://www.w3.org/2001/XMLSchema#";
    let instant = format!(r#""1970-01-01T00:00:00Z"^^<{xsd}dateTime>"#);
    for (value, filter, witness) in [
        (
            format!(r#""1970-01-01T00:00:01Z"^^<{xsd}dateTime>"#),
            format!("?n = {instant}"),
            840,
        ),
        (
            format!(r#""0"^^<{xsd}integer>"#),
            format!("?n = {instant}"),
            840,
        ),
        (instant, "?n = 0".into(), 0),
        (format!(r#""7"^^<{xsd}unsignedInt>"#), "?n = 8".into(), 8),
    ] {
        let (req, p) = present_range(
            Profile::Matches,
            "urn:alice",
            &value,
            Answer::Select {
                variables: vec!["org".into()],
                rows: vec![vec![iri_term("urn:org")]],
            },
            "urn:registry",
            &filter,
            witness,
        );
        assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
    }
}

#[test]
fn declarations_reject_cross_profile_queries_and_mixed_result_kinds() {
    let ask = "ASK { ?s <urn:p> ?o }";
    let select = "SELECT ?s { ?s <urn:p> ?o }";
    let mut matches = Profile::Matches.declaration();
    assert_eq!(matches.admit(ask), Err(Error::UnsupportedQuery));
    assert_eq!(declaration().admit(select), Err(Error::UnsupportedQuery));
    assert_eq!(matches.admit(select), Ok(()));
    matches.result_kind = ResultKind::Contained;
    assert_eq!(matches.admit(select), Err(Error::UnsupportedQuery));
    assert_eq!(matches.admit(ask), Err(Error::UnsupportedQuery));
}

#[test]
fn signing_domains_are_checked_even_if_a_credential_is_relabelled() {
    let sk = SecretKey::generate();
    let doc = "<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
        <urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n\
        <urn:a> <urn:p> <urn:b> .";
    for (profile, other, form) in [
        (Profile::Ask, Profile::Matches, "ASK"),
        (Profile::AskV3, Profile::Matches, "ASK"),
        (Profile::AskV3, Profile::Ask, "ASK"),
        (Profile::Ask, Profile::AskV3, "ASK"),
        (Profile::Matches, Profile::AskV3, "SELECT ?s"),
        (Profile::Matches, Profile::Ask, "SELECT ?s"),
        (Profile::Matches, Profile::TypedMatches, "SELECT ?s"),
        (Profile::TypedMatches, Profile::Matches, "SELECT ?s"),
    ] {
        let req = QueryRequest {
            profile,
            query: format!("{form} {{ ?s <urn:p> ?o }}"),
            domain: "urn:domain".into(),
            challenge: [7; 32],
            trusted_issuers: vec![IssuerKey {
                issuer: "urn:issuer".into(),
                verification_method: "urn:issuer#key".into(),
                key: sk.public_key(),
            }],
            max_result_size: 1,
            max_presentation_bytes: 100_000,
        };
        let mut declared = profile.declaration();
        declared.cryptosuite = other.declaration().cryptosuite;
        let admission = if profile == Profile::Ask {
            Ok(())
        } else {
            Err(Error::UnsupportedQuery)
        };
        assert_eq!(declared.admit(&req.query), admission);
        // Exercise the signature check independently of the wallet's filter.
        let mut misplaced = other.issue(&sk, doc).unwrap();
        misplaced.profile = profile;
        assert!(matches!(
            prove(&req, &[misplaced]),
            Err(Error::InvalidProof | Error::InvalidSignature)
        ));
    }
}

#[test]
fn signed_group_multiplicities_require_separate_public_keys() {
    let answer = Answer::Select {
        variables: vec!["s".into()],
        rows: vec![vec![iri_term("urn:x")]; 2],
    };
    for (values, expected) in [
        ("1 1", Err(Error::WrongAnswer)),
        ("1 2", Ok(ResultKind::AuthenticatedMatches)),
    ] {
        let q = format!("SELECT ?s {{ ?s <urn:p> ?z VALUES ?k {{ {values} }} }} GROUP BY ?s ?k");
        let (req, p) = signed_views(&q, &["<urn:x> <urn:p> <urn:a> ."], answer.clone(), false);
        assert_eq!(verify(&req, &p), expected);
    }
}

#[test]
fn assignment_budget_counts_each_independent_choice() {
    let mut remaining = 2;
    let mut indices = [0; 2];
    assert!(advance(&mut indices, &[2, 2], &mut remaining));
    assert_eq!(indices, [0, 1]);
    assert!(advance(&mut indices, &[2, 2], &mut remaining));
    assert_eq!(indices, [1, 0]);
    assert!(!advance(&mut indices, &[2, 2], &mut remaining));
    assert_eq!(remaining, 0);
}

#[test]
fn ask_admission_precedes_lowering_and_selects_only_one_witness() {
    for q in [
        "ASK { ?s <urn:p> ?n } LIMIT 10",
        "ASK { ?s <urn:p> ?n } VALUES ?n { 1 }",
        "ASK { ?s <urn:p> ?n OPTIONAL { ?s <urn:q> ?z } }",
    ] {
        assert_eq!(declaration().admit(q), Err(Error::UnsupportedQuery));
    }
    let q = "ASK { ?s <urn:p> ?n FILTER(?n >= 1 && ?n <= 4) }";
    let plan = declaration().plan(q).unwrap();
    let v = Variable::new("n").unwrap();
    assert_eq!(plan.bounds(0, &v).unwrap().kind, Kind::LegacyInteger);
    let facts = ["urn:x", "urn:y"].map(|s| {
        [
            iri_term(s),
            iri_term("urn:p"),
            Term::Literal(oxrdf::Literal::from(2i64)),
        ]
    });
    let rows = plan.wallet_rows(facts.into(), Selection::Strict).unwrap();
    assert_eq!(rows.len(), 2);
    let options = plan.witnesses(rows);
    assert_eq!(options.groups.len(), 1);
    assert_eq!(options.groups[0].len(), 2);
    assert_eq!(plan.origins(&options.first()).len(), 1);
}

#[test]
fn construct_cannot_mint_extra_nodes_or_fill_a_limit_by_relabelling_one_fact() {
    let doc = "<urn:x> <urn:p> <urn:y> .";
    let graph = "<urn:s> <urn:q> <urn:y> .\n";
    let blank = "_:c0t0 <urn:q> <urn:y> .\n_:c1t0 <urn:q> <urn:y> .\n";
    // The same signed triple occurs in two views under independent labels.
    // Its single distinct binding suffices only for the plain graph.
    for (subject, limit, answer, valid) in [
        ("<urn:s>", "", graph, true),
        ("<urn:s>", " LIMIT 2", graph, false),
        ("_:b", "", blank, false),
    ] {
        let q = format!("CONSTRUCT {{ {subject} <urn:q> ?o }} WHERE {{ [] <urn:p> ?o }}{limit}");
        let (req, p) = signed_views(
            &q,
            &[doc, doc],
            Answer::Construct {
                nquads: answer.into(),
            },
            true,
        );
        if valid {
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        } else {
            assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
        }
    }
    // Two distinct signed positions in one credential can establish both
    // a filled slice and two fresh nodes despite equal named bindings.
    for (subject, limit, answer) in [("<urn:s>", " LIMIT 2", graph), ("_:b", "", blank)] {
        let q = format!("CONSTRUCT {{ {subject} <urn:q> ?o }} WHERE {{ [] <urn:p> ?o }}{limit}");
        let (req, p) = signed_views(
            &q,
            &["<urn:x> <urn:p> <urn:y> .\n<urn:z> <urn:p> <urn:y> ."],
            Answer::Construct {
                nquads: answer.into(),
            },
            true,
        );
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    }
}

#[test]
fn construct_checks_the_signed_join_before_comparing_pairs() {
    // The named projection includes x and y. Anonymous objects instead
    // produce one duplicate group for the same two-view join.
    let docs = [0, 1].map(|issuer| {
        (0..127)
            .map(|i| format!("<urn:s> <urn:p> <urn:x{issuer}-{i}> .\n<urn:s> <urn:q> <urn:y{issuer}-{i}> .\n"))
            .collect::<String>()
    });
    for (x, y) in [("?x", "?y"), ("[]", "[]")] {
        let q = format!(
            "CONSTRUCT {{ _:b <urn:seen> ?s }} WHERE {{ ?s <urn:p> {x} . ?s <urn:q> {y} }}"
        );
        let claim = Answer::Construct {
            nquads: "_:c0t0 <urn:seen> <urn:s> .\n".into(),
        };
        let (req, p) = signed_views(&q, &[&docs[0], &docs[1]], claim, false);
        assert_eq!(p.view.len(), 2);
        assert!(p
            .view
            .iter()
            .all(|v| v.statements.len() == rdf::MAX_STATEMENTS));
        assert!(p.encode().unwrap().len() < req.max_presentation_bytes);
        req.plan()
            .unwrap()
            .check_result(&p.result, req.max_result_size)
            .unwrap();
        PAIR_COMPARISONS.set(0);
        assert_eq!(verify(&req, &p), Err(Error::Capacity));
        assert_eq!(PAIR_COMPARISONS.get(), 0);
    }
}

#[test]
fn construct_pair_budget_counts_the_whole_view_and_keeps_filled_slices() {
    let graph = |lines: &str| Answer::Construct {
        nquads: lines.into(),
    };
    let plain = "<urn:r> <urn:seen> <urn:s> .\n";
    let facts = |start, end, value| {
        (start..end)
            .map(|i| format!("<urn:x{i}> <urn:{value}> <urn:v{i}> .\n"))
            .collect::<String>()
    };
    let left = facts(0, 6, "s");
    let right = facts(6, 12, "s");
    let check = |template: &str, slice: &str, a: &str, b: &str, answer, expected| {
        let query = format!("CONSTRUCT {{ {template} }} WHERE {{ VALUES ?s {{ <urn:s> <urn:t> }} [] ?s [] }}{slice}");
        let (req, p) = signed_views(&query, &[a, b], answer, true);
        assert_eq!(req.max_result_size, 12);
        PAIR_COMPARISONS.set(0);
        assert_eq!(verify(&req, &p), expected);
        PAIR_COMPARISONS.get()
    };
    // Subjects are masked. Only the visible objects distinguish facts across issuers.
    let ok = Ok(ResultKind::AuthenticatedMatches);
    let template = "<urn:r> <urn:seen> ?s";
    assert_eq!(
        check(template, " LIMIT 12", &left, &right, graph(plain), ok),
        66
    );
    // The graph itself overflows before even an affordable pair check.
    assert_eq!(
        check(
            "_:b <urn:seen> ?s ; <urn:also> ?s",
            "",
            &left,
            &right,
            graph(plain),
            Err(Error::Capacity)
        ),
        0
    );
    // A filled slice can emit a single triple. Enforce the same comparison
    // budget even if a template node occurs only in an omitted triple.
    let extra = facts(6, 13, "s");
    for (template, limit) in [
        (template, " LIMIT 13"),
        ("<urn:r> <urn:seen> ?s . _:b <urn:p> ?missing", ""),
    ] {
        assert_eq!(
            check(
                template,
                limit,
                &left,
                &extra,
                graph(plain),
                Err(Error::Capacity)
            ),
            0
        );
    }
    // Seven and ten rows cost exactly the same as one twelve-row group.
    // Eight and ten exceed it, in either iteration order.
    let a = facts(0, 3, "s") + &facts(0, 5, "t");
    let b = facts(3, 7, "s") + &facts(5, 10, "t");
    let both = format!("{plain}<urn:r> <urn:seen> <urn:t> .\n");
    assert_eq!(check(template, " LIMIT 17", &a, &b, graph(&both), ok), 66);
    let b = b + &facts(7, 8, "s");
    let pairs = check(
        template,
        " LIMIT 18",
        &a,
        &b,
        graph(&both),
        Err(Error::Capacity),
    );
    assert_eq!(pairs, 0);
}

#[test]
fn construct_reserves_all_pairs_before_comparing_masked_groups() {
    // The two-row group alone has no visible distinction across issuers.
    // In either order, the other group already exceeds the entire budget.
    for (large, small) in [("s", "t"), ("t", "s")] {
        let docs = [0, 1].map(|issuer| {
            let mut body = format!("<urn:y{issuer}> <urn:p> <urn:{small}> .\n");
            for i in (issuer..13).step_by(2) {
                body.push_str(&format!("<urn:x{i}> <urn:p> <urn:{large}> .\n"));
            }
            body
        });
        let (req, p) = signed_views(
            "CONSTRUCT { <urn:r> <urn:seen> ?s } WHERE { [] <urn:p> ?s } LIMIT 15",
            &[&docs[0], &docs[1]],
            Answer::Construct {
                nquads: "<urn:r> <urn:seen> <urn:s> .\n<urn:r> <urn:seen> <urn:t> .\n".into(),
            },
            true,
        );
        PAIR_COMPARISONS.set(0);
        assert_eq!(verify(&req, &p), Err(Error::Capacity));
        assert_eq!(PAIR_COMPARISONS.get(), 0);
    }
}

#[test]
fn only_positive_optional_rows_can_back_the_signed_answer() {
    let q = "SELECT ?s { ?s <urn:p> ?n OPTIONAL { ?s <urn:q> ?v } FILTER(?n = 7) }";
    let doc = r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:q> <urn:x> .
<urn:b> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
    let answer = |names: &[&str]| Answer::Select {
        variables: vec!["s".into()],
        rows: names.iter().map(|name| vec![iri_term(name)]).collect(),
    };
    for (names, expected) in [
        (vec!["urn:a"], Ok(ResultKind::AuthenticatedMatches)),
        (vec!["urn:b"], Err(Error::WrongAnswer)),
        (vec!["urn:a", "urn:b"], Err(Error::WrongAnswer)),
    ] {
        let (req, p) = signed_views(q, &[doc], answer(&names), false);
        assert_eq!(verify(&req, &p), expected);
    }
    let both = format!("{doc}\n<urn:b> <urn:q> <urn:y> .");
    let (req, p) = signed_views(q, &[&both], answer(&["urn:a"]), false);
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
    let mixed = both.replace(
        "\"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n<urn:b>",
        "\"7.0\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n<urn:b>",
    );
    let (req, p) = signed_views(q, &[&mixed], answer(&["urn:a"]), false);
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    let (req, p) = signed_views(q, &[&mixed], answer(&["urn:b"]), false);
    assert_eq!(verify(&req, &p), Err(Error::WrongAnswer));
}

#[test]
fn separate_masks_never_change_verifier_evaluation() {
    let query = "SELECT ?x { ?x <urn:p> ?y . ?y <urn:p> ?z }";
    let path = "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:c> .\n<urn:c> <urn:p> <urn:d> .";
    // Both matches are visible in this fully signed view. The holder
    // must actually omit the last edge to return only the first match.
    for (subjects, expected) in [
        (vec!["urn:a"], Err(Error::WrongAnswer)),
        (vec!["urn:a", "urn:b"], Ok(ResultKind::AuthenticatedMatches)),
    ] {
        let answer = Answer::Select {
            variables: vec!["x".into()],
            rows: subjects.into_iter().map(|x| vec![iri_term(x)]).collect(),
        };
        let (req, p) = signed_views(query, &[path], answer, false);
        assert_eq!(verify(&req, &p), expected);
    }
}

#[test]
fn separate_masks_respect_the_link_between_mandatory_subjects() {
    let key = SecretKey::generate();
    let doc = "<urn:root> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
        <urn:root> <https://www.w3.org/2018/credentials#issuer> <urn:i> .\n\
        <urn:root> <urn:tag> <urn:a> .\n<urn:root> <urn:other> <urn:b> .";
    let root = "?r a <https://www.w3.org/2018/credentials#VerifiableCredential> .";
    let issuer = "<https://www.w3.org/2018/credentials#issuer>";
    let mut req = QueryRequest {
        profile: Profile::Matches,
        query: format!("SELECT ?x {{ {{ {root} ?r <urn:tag> ?x }} UNION {{ ?x {issuer} ?i . ?x <urn:other> ?v }} }}"),
        domain:"urn:v".into(), challenge:[18;32],
        trusted_issuers:vec![IssuerKey{issuer:"urn:i".into(),verification_method:"urn:k".into(),key:key.public_key()}],
        max_result_size:2, max_presentation_bytes:100_000,
    };
    let data = [Profile::Matches.issue(&key, doc).unwrap()];
    let p = prove_with_separate_masks(&req, &data).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["x".into()],
            rows: vec![vec![iri_term("urn:a")]]
        }
    );
    let filled: Vec<_> = p.view[0].statements.iter().flatten().collect();
    assert_eq!(filled.len(), 3);
    assert!(filled[0][0].is_blank_node());
    assert!(filled.iter().all(|fact| fact[0] == filled[0][0]));
    // The same projection within a single match needs the subject in both
    // root statements. It must remain usable under either masking policy.
    req.query = format!("SELECT ?x {{ {root} ?x {issuer} ?i }}");
    let p = prove_with_separate_masks(&req, &data).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    assert!(p.view[0]
        .statements
        .iter()
        .flatten()
        .all(|fact| fact[0] == iri_term("urn:root")));
}

#[test]
fn witness_ties_only_choose_between_alternatives_for_one_key() {
    let facts = ["urn:x", "urn:y"].map(|s| [iri_term(s), iri_term("urn:p"), iri_term("urn:o")]);
    let s = Variable::new("s").unwrap();
    for q in [
        "ASK { ?s <urn:p> ?o }",
        "SELECT DISTINCT ?o { ?s <urn:p> ?o }",
        "SELECT ?o { ?s <urn:p> ?o } GROUP BY ?o",
    ] {
        let plan = Plan::parse(q, Profile::Matches).unwrap();
        let rows = plan
            .wallet_rows(facts.clone().into(), Selection::Strict)
            .unwrap();
        let choose = |ranks: [u64; 2]| {
            let mut ranks = ranks.into_iter();
            let choices = plan.ranked_witnesses(rows.clone(), || ranks.next().unwrap());
            assert_eq!(choices.groups.len(), 1);
            assert_eq!(choices.groups[0].len(), 2);
            choices.groups[0][0][&s].clone()
        };
        assert_eq!(choose([0, 0]), rows[0][&s]);
        assert_eq!(choose([1, 0]), rows[1][&s]);
        assert_eq!(choose([0, 1]), rows[0][&s]);
    }

    let plan = Plan::parse(
        "SELECT DISTINCT ?s { ?s <urn:p> ?o } LIMIT 1",
        Profile::Matches,
    )
    .unwrap();
    let rows = plan.wallet_rows(facts.into(), Selection::Strict).unwrap();
    let choices = plan.ranked_witnesses(rows, || panic!("no interchangeable witnesses"));
    assert_eq!(choices.groups.len(), 1);
    assert_eq!(choices.groups[0][0][&s], iri_term("urn:x"));
}

#[test]
fn tied_projected_groups_keep_their_local_order_under_limit() {
    let facts = ["urn:x", "urn:y"].map(|s| [iri_term(s), iri_term("urn:p"), iri_term("urn:o")]);
    let plan = Plan::parse(
        "SELECT ?o { ?s <urn:p> ?o } GROUP BY ?s ?o LIMIT 1",
        Profile::Matches,
    )
    .unwrap();
    let mut rows = plan.wallet_rows(facts.into(), Selection::Strict).unwrap();
    assert_eq!(rows.len(), 2);
    for _ in 0..2 {
        let choices = plan.ranked_witnesses(rows.clone(), || panic!("distinct keys"));
        assert_eq!(choices.first(), vec![rows[0].clone()]);
        assert_eq!(
            choices.selections().collect::<Vec<_>>(),
            vec![vec![rows[0].clone()], vec![rows[1].clone()]]
        );
        rows.reverse();
    }
}

#[test]
fn exact_candidate_size_precedes_initialization_for_every_range_witness() {
    let key = SecretKey::generate();
    let mut req = QueryRequest {
        profile: Profile::AskV3,
        query: "ASK { ?s <urn:p> ?n FILTER(?n > 0) }".into(),
        domain: "urn:v".into(),
        challenge: [20; 32],
        trusted_issuers: vec![IssuerKey {
            issuer: "urn:issuer:0".into(),
            verification_method: "urn:issuer:0#key".into(),
            key: key.public_key(),
        }],
        max_result_size: 1,
        max_presentation_bytes: 100_000,
    };
    let mut size = None;
    for numbers in [[7, 0, 0, 0], [7, 7, 7, 7]] {
        let mut doc = String::from("<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:0> .\n");
        for (i, n) in numbers.into_iter().enumerate() {
            doc.push_str(&format!(
                "<urn:s{i}> <urn:p> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
            ));
        }
        let wallet = [Profile::AskV3.issue(&key, &doc).unwrap()];
        req.max_presentation_bytes = size.unwrap_or(100_000);
        PROOF_STARTS.with(|count| count.set(0));
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(PROOF_STARTS.with(|count| count.get()), 2);
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        let len = p.encode().unwrap().len();
        assert_eq!(*size.get_or_insert(len), len);
        for cap in [43_000, len - 1] {
            PROOF_STARTS.with(|count| count.set(0));
            req.max_presentation_bytes = cap;
            assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
            assert_eq!(PROOF_STARTS.with(|count| count.get()), 0);
        }
        req.max_presentation_bytes = len;
        let local = Selection::Strict.prove_with_budget(&req, &wallet, |candidate| {
            assert_eq!(candidate, &Answer::Ask(true));
            len - 1
        });
        assert_eq!(local.unwrap_err(), Error::Capacity);
        assert_eq!(PROOF_STARTS.with(|count| count.get()), 0);
    }
}

#[test]
fn limited_selection_enumerates_only_distinct_occurrences_at_the_boundary() {
    let plan = Plan::parse("SELECT ?o { ?s <urn:p> ?o } LIMIT 3", Profile::Matches).unwrap();
    let facts = ["urn:a", "urn:b", "urn:c", "urn:d", "urn:e"].map(|s| {
        [
            iri_term(s),
            iri_term("urn:p"),
            iri_term(match s {
                "urn:a" => "urn:first",
                "urn:e" => "urn:tail",
                _ => "urn:middle",
            }),
        ]
    });
    let rows = plan.wallet_rows(facts.into(), Selection::Strict).unwrap();
    let choices = plan.witnesses(rows);
    let var = Variable::new("s").unwrap();
    let mut seen = HashSet::new();
    for selected in choices.selections() {
        assert_eq!(selected.len(), 3);
        assert_eq!(selected[0][&var], iri_term("urn:a"));
        let mut pair = [selected[1][&var].to_string(), selected[2][&var].to_string()];
        pair.sort();
        assert_ne!(pair[0], pair[1]);
        assert!(!pair.contains(&"<urn:e>".to_owned()));
        assert!(seen.insert(pair));
    }
    assert_eq!(seen.len(), 3);
}

#[test]
fn signed_order_is_keyed_by_profile_and_independent_of_input_order() {
    let mut scalar = [0u8; 32];
    scalar[31] = 1;
    let first = SecretKey::from_bytes(&scalar).unwrap();
    scalar[31] = 2;
    let second = SecretKey::from_bytes(&scalar).unwrap();
    let triples = (0..8)
        .map(|i| format!("<urn:s{i}> <urn:p> <urn:o> .\n"))
        .collect::<Vec<_>>();
    let text = triples.concat();
    let reversed = format!(
        "{}{}",
        triples[4],
        triples.iter().rev().cloned().collect::<String>()
    );
    for (profile, one, two) in [
        (Profile::Ask, "01234567", "01234567"),
        (Profile::AskV3, "20547631", "14357602"),
        (Profile::Matches, "04351726", "46527310"),
    ] {
        for (key, expected) in [(&first, one), (&second, two)] {
            let credential = profile.issue(key, &text).unwrap();
            assert_eq!(
                credential.facts,
                profile.issue(key, &reversed).unwrap().facts
            );
            let subjects: Vec<_> = expected
                .chars()
                .map(|n| iri_term(&format!("urn:s{n}")))
                .collect();
            assert_eq!(
                credential
                    .facts
                    .iter()
                    .map(|f| f[0].clone())
                    .collect::<Vec<_>>(),
                subjects
            );
        }
    }
}

#[test]
fn only_feasible_witnesses_and_covers_enter_the_random_draw() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let mut req = QueryRequest {
        profile: Profile::Matches,
        query: String::new(),
        domain: "urn:domain".into(),
        challenge: [7; 32],
        trusted_issuers: [&a, &b]
            .into_iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: format!("urn:i{i}"),
                verification_method: format!("urn:k{i}"),
                key: key.public_key(),
            })
            .collect(),
        max_result_size: 1,
        max_presentation_bytes: 100_000,
    };
    let doc = |i| {
        format!(
            r#"<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:i{i}> .
<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:p> "9"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
        )
    };
    let first = Profile::Matches.issue(&a, &doc(0)).unwrap();
    let second = Profile::Matches.issue(&b, &doc(1)).unwrap();
    for (profile, query, policy) in [
        (
            Profile::AskV3,
            "ASK { ?s <urn:p> ?n FILTER(?n>5) }",
            Selection::Strict,
        ),
        (
            Profile::Matches,
            "SELECT DISTINCT ?s { ?s <urn:p> ?n }",
            Selection::Strict,
        ),
        (
            Profile::Matches,
            "SELECT ?s { ?s <urn:p> ?n FILTER(?n>5) } LIMIT 1",
            Selection::Strict,
        ),
        (
            Profile::Matches,
            "SELECT ?s { ?s <urn:p> ?n } GROUP BY ?s ?n LIMIT 1",
            Selection::Strict,
        ),
        (
            Profile::Matches,
            "SELECT ?s { ?s <urn:p> ?n } LIMIT 1",
            Selection::SeparateMasks,
        ),
        (
            Profile::Matches,
            "CONSTRUCT { ?s <urn:q> <urn:b> } WHERE { ?s <urn:p> [] } LIMIT 1",
            Selection::Strict,
        ),
    ] {
        req.query = query.into();
        req.profile = profile;
        let plan = req.plan().unwrap();
        let credential = profile.issue(&a, &doc(0)).unwrap();
        let cover = [&credential];
        let rows = plan.wallet_rows(facts(&cover), policy).unwrap();
        let choices = plan.witnesses(rows);
        let expected = plan.answer(&choices.first(), None, 1).unwrap();
        let holder = Holder {
            choice: 0,
            pricing: crate::Pricing::Search(None),
            orders: &query::MaskBudget::default(),
            policy,
            budget: &|_| usize::MAX,
        };
        let mut positions = HashSet::new();
        for _ in 0..80 {
            let mut remaining = MAX_SELECTIONS;
            let sample = try_cover(
                &req,
                &plan,
                &cover,
                &choices,
                &expected,
                holder,
                &mut remaining,
            )
            .unwrap();
            assert_eq!(sample.ties, 2);
            assert_eq!(sample.result, expected);
            positions.insert(
                sample.view[0]
                    .statements
                    .iter()
                    .position(Option::is_none)
                    .unwrap(),
            );
        }
        assert_eq!(positions.len(), 2, "{query}");
    }
    req.query = "SELECT DISTINCT ?s { ?s <urn:p> ?n }".into();
    let plan = req.plan().unwrap();
    let cover = [&first, &second];
    let rows = plan.wallet_rows(facts(&cover), Selection::Strict).unwrap();
    let expected = plan.answer(&plan.witnesses(rows).first(), None, 1).unwrap();
    let holder = Holder {
        choice: 0,
        pricing: crate::Pricing::Search(None),
        orders: &query::MaskBudget::default(),
        policy: Selection::Strict,
        budget: &|_| usize::MAX,
    };
    let mut issuers = HashSet::new();
    for _ in 0..80 {
        let mut remaining = MAX_SELECTIONS;
        let mut search = Search::default();
        assert!(search.smaller_cover(
            &req,
            &plan,
            &cover,
            (&expected, &query::Preferred::default()),
            holder,
            &mut remaining,
        ));
        let sample = search.best.unwrap();
        assert_eq!(sample.ties, 4);
        assert_eq!(sample.view.len(), 1);
        issuers.insert(sample.view[0].issuer);
    }
    assert_eq!(issuers.len(), 2);
}

#[test]
fn large_witness_sets_share_the_cover_budget() {
    let keys = [SecretKey::generate(), SecretKey::generate()];
    let mut req = QueryRequest {
        profile: Profile::Matches,
        query: "SELECT DISTINCT ?s { ?s ?p <urn:v> }".into(),
        domain: "urn:domain".into(),
        challenge: [27; 32],
        trusted_issuers: keys
            .iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: format!("urn:i{i}"),
                verification_method: format!("urn:k{i}"),
                key: key.public_key(),
            })
            .collect(),
        max_result_size: 7,
        max_presentation_bytes: 100_000,
    };
    let issue = |i: usize, prefix: &str, extra: &str| {
        let mut text = format!(
            "<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
             <urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:i{i}> .\n{extra}"
        );
        for j in 0..7 {
            for end in ["p", "q"] {
                text.push_str(&format!("<urn:s{j}> <urn:{prefix}{end}> <urn:v> .\n"));
            }
        }
        Profile::Matches.issue(&keys[i], &text).unwrap()
    };
    let a = issue(0, "", "");
    let b = issue(1, "", "");
    let plan = req.plan().unwrap();
    let cover = [&a, &b];
    let rows = plan.wallet_rows(facts(&cover), Selection::Strict).unwrap();
    let choices = plan.witnesses(rows);
    assert_eq!(choices.selections().count(), 128);
    let expected = plan.answer(&choices.first(), None, 7).unwrap();
    let holder = Holder {
        choice: 0,
        pricing: crate::Pricing::Search(None),
        orders: &query::MaskBudget::default(),
        policy: Selection::Strict,
        budget: &|_| usize::MAX,
    };
    let mut issuers = HashSet::new();
    for _ in 0..40 {
        let mut remaining = MAX_SELECTIONS;
        let mut search = Search::default();
        assert!(search.smaller_cover(
            &req,
            &plan,
            &cover,
            (&expected, &query::Preferred::default()),
            holder,
            &mut remaining,
        ));
        let sample = search.best.unwrap();
        assert_eq!(remaining, 0);
        // Both covers represent every combination, independent of quota.
        assert_eq!(sample.ties, 2 * 128);
        assert_eq!(sample.view.len(), 1);
        issuers.insert(sample.view[0].issuer);
        if issuers.len() == 2 {
            break;
        }
    }
    assert_eq!(issuers.len(), 2);

    // The longer predicates are in the document with fewer statements.
    // Even when it fits, the second cover supplies a smaller proof.
    let mut wallet = [
        issue(0, &"long".repeat(32), ""),
        issue(1, "", "<urn:r> <urn:other> <urn:ignored> .\n"),
    ];
    let short = prove(&req, &wallet[1..]).unwrap();
    let size = short.encode().unwrap().len();
    for cap in [100_000, size] {
        req.max_presentation_bytes = cap;
        for _ in 0..2 {
            let p = prove(&req, &wallet).unwrap();
            assert_eq!(p.result, expected);
            assert_eq!(p.view[0].issuer, 1);
            assert_eq!(p.encode().unwrap().len(), size);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            wallet.reverse();
        }
    }
}

#[test]
fn tied_witnesses_can_vary_every_key_after_the_budget_is_spent() {
    let key = SecretKey::from_bytes(&[2; 32]).unwrap();
    let req = QueryRequest {
        profile: Profile::Matches,
        query: "SELECT DISTINCT ?s { ?s ?p <urn:v> }".into(),
        domain: "urn:v".into(),
        challenge: [1; 32],
        trusted_issuers: vec![IssuerKey {
            issuer: "urn:i".into(),
            verification_method: "urn:k".into(),
            key: key.public_key(),
        }],
        max_result_size: 9,
        max_presentation_bytes: 100_000,
    };
    let mut text = String::from("<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:i> .\n");
    for i in 0..9 {
        for pred in ["a", "z"] {
            text.push_str(&format!("<urn:s{i}> <urn:{pred}> <urn:v> .\n"));
        }
    }
    let wallet = [req.profile.issue(&key, &text).unwrap()];
    let plan = req.plan().unwrap();
    let rows = plan
        .wallet_rows(facts(&[&wallet[0]]), Selection::Strict)
        .unwrap();
    let choices = plan.witnesses(rows);
    let expected = plan.answer(&choices.first(), None, 9).unwrap();
    let mut selections = HashSet::new();
    let pred = Variable::new("p").unwrap();
    for mask in 0..512usize {
        let mut bits = mask;
        let (rows, all) = choices
            .draw(&plan, 0, &[], |n| {
                assert_eq!(n, 2);
                let next = bits & 1;
                bits >>= 1;
                next
            })
            .unwrap();
        assert_eq!(all, 512);
        assert_eq!(plan.answer(&rows, None, 9).unwrap(), expected);
        assert!(selections.insert(rows.iter().map(|r| r[&pred].clone()).collect::<Vec<_>>()));
    }
    assert_eq!(selections.len(), 512);
    let mut shown = HashSet::new();
    let mut size = None;
    for _ in 0..48 {
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(p.result, expected);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let len = p.encode().unwrap().len();
        assert_eq!(*size.get_or_insert(len), len);
        for f in p.view[0].statements.iter().flatten() {
            if f[2] == iri_term("urn:v") {
                shown.insert((f[0].clone(), f[1].clone()));
            }
        }
        if shown.len() == 18 {
            break;
        }
    }
    assert_eq!(shown.len(), 18);
}

#[test]
fn equal_framing_prefers_fewer_disclosed_statements_before_sampling() {
    let candidate = |count: usize| Feasible {
        view: vec![View {
            issuer: 0,
            statements: (0..4)
                .map(|i| {
                    (i < count).then(|| {
                        [
                            iri_term(&format!("urn:{i}")),
                            iri_term("urn:p"),
                            iri_term("urn:v"),
                        ]
                    })
                })
                .collect(),
        }],
        contributors: vec![],
        seed: Vec::new(),
        result: Answer::Ask(true),
        openings: vec![],
        predicted: 100,
        ties: 1,
    };
    for counts in [[4, 3], [3, 4]] {
        let mut best = None;
        for n in counts {
            Feasible::consider(&mut best, candidate(n));
        }
        let best = best.unwrap();
        assert_eq!(best.ties, 1);
        assert_eq!(best.view[0].statements.iter().flatten().count(), 3);
    }
}

#[test]
fn cost_precedes_an_adverse_order_for_every_distinct_key() {
    let plan = Plan::parse("SELECT DISTINCT ?s { ?s ?p <urn:v> }", Profile::Matches).unwrap();
    let long = iri_term(&format!("urn:z{}", "x".repeat(190)));
    let mut facts = Vec::new();
    for i in 0..7 {
        for p in [long.clone(), iri_term("urn:a")] {
            facts.push([iri_term(&format!("urn:s{i}")), p, iri_term("urn:v")]);
        }
    }
    let mut rows = plan.wallet_rows(facts, Selection::Strict).unwrap();
    let p = Variable::new("p").unwrap();
    rows.sort_by_key(|row| row[&p] != long);
    let mut ranks = [0, 1].into_iter().cycle();
    let choices = plan.ranked_witnesses(rows, || ranks.next().unwrap());
    assert_eq!(choices.count, 7);
    assert!(choices
        .first()
        .iter()
        .all(|row| row[&p] == iri_term("urn:a")));
}

#[test]
fn mask_draw_reaches_the_middle_of_three_conflicting_rows() {
    let q =
        "SELECT DISTINCT ?x { { ?x <urn:p> ?y } UNION { ?x <urn:p> ?x } UNION { ?z <urn:p> ?x } }";
    let plan = Plan::parse(q, Profile::Matches).unwrap();
    let facts = vec![[iri_term("urn:a"), iri_term("urn:p"), iri_term("urn:a")]];
    let rows = plan
        .wallet_rows(facts.clone(), Selection::Available)
        .unwrap();
    assert_eq!(rows.len(), 3);
    let mut seen = HashSet::new();
    // Fisher-Yates draws that put each of the three arms first.
    for indices in [&[2, 1], &[2, 0], &[0, 1]] {
        let chosen = with_indices(indices, || {
            plan.alternate_masks(facts.clone(), true, &query::MaskBudget::default())
                .pop()
        })
        .unwrap()
        .first();
        assert_eq!(chosen.len(), 1);
        seen.insert(rows.iter().position(|r| r == &chosen[0]).unwrap());
    }
    assert_eq!(seen.len(), 3);
}

#[test]
fn alternative_masks_compete_only_when_their_answer_and_size_fit() {
    let key = SecretKey::generate();
    let req = QueryRequest {
        profile: Profile::Matches,
        query: "SELECT DISTINCT ?x { { ?x <urn:p> ?y . ?y <urn:q> ?a } UNION { ?z <urn:p> ?x . ?z <urn:r> ?b } }".into(),
        domain:"urn:v".into(),
        challenge:[2;32],
        trusted_issuers:vec![IssuerKey{issuer:"urn:i".into(),verification_method:"urn:k".into(),key:key.public_key()}],
        max_result_size:1,
        max_presentation_bytes:100_000,
    };
    let doc = r#"<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:i> .
<urn:a> <urn:p> <urn:a> .
<urn:a> <urn:q> <urn:y> .
<urn:a> <urn:r> <urn:z> ."#;
    let cred = req.profile.issue(&key, doc).unwrap();
    let cover = [&cred];
    let plan = req.plan().unwrap();
    let choices = plan.witnesses(
        plan.wallet_rows(facts(&cover), Selection::SeparateMasks)
            .unwrap(),
    );
    let answer = plan.answer(&choices.first(), None, 1).unwrap();
    let mut positions = HashSet::new();
    for _ in 0..80 {
        let mut remaining = MAX_SELECTIONS;
        let holder = Holder {
            choice: 0,
            pricing: crate::Pricing::Search(None),
            orders: &query::MaskBudget::default(),
            policy: Selection::SeparateMasks,
            budget: &|_| usize::MAX,
        };
        let sample = try_cover(
            &req,
            &plan,
            &cover,
            &choices,
            &answer,
            holder,
            &mut remaining,
        )
        .unwrap();
        assert_eq!(sample.ties, 2);
        let edge = sample.view[0]
            .statements
            .iter()
            .flatten()
            .find(|f| f[1] == iri_term("urn:p"))
            .unwrap();
        assert_ne!(edge[0].is_blank_node(), edge[2].is_blank_node());
        let slot = edge[0].is_blank_node();
        if positions.insert(slot) {
            let p = sample.finish(&req).unwrap();
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        }
    }
    assert_eq!(positions.len(), 2);
}

#[test]
fn competing_documents_prefer_the_wallet_answer_then_the_shortest_frame() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    for profile in [Profile::Matches, Profile::AskV3] {
        let mut req = QueryRequest {
            profile,
            query: if profile == Profile::Matches {
                "SELECT DISTINCT ?s { ?s ?predicate <urn:v> }"
            } else {
                "ASK { ?s ?predicate <urn:v> }"
            }
            .into(),
            domain: "urn:verifier".into(),
            challenge: [57; 32],
            trusted_issuers: vec![IssuerKey {
                issuer: "urn:i:0".into(),
                verification_method: "urn:k:0".into(),
                key: key.public_key(),
            }],
            max_result_size: 2,
            max_presentation_bytes: 100_000,
        };
        let text = |body: &str| {
            format!("<urn:vc:0> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:vc:0> <https://www.w3.org/2018/credentials#issuer> <urn:i:0> .\n{body}")
        };
        let issue = |body: &str| profile.issue(&key, &text(body)).unwrap();
        let short = issue("<urn:a> <urn:p> <urn:v> .");
        let complete = issue("<urn:a> <urn:p> <urn:v> .\n<urn:b> <urn:p> <urn:v> .");
        // Force the expensive alternative to precede both others.
        let long = (0..256)
            .map(|i| issue(&format!("<urn:a> <urn:{i}{}> <urn:v> .", "x".repeat(1400))))
            .find(|c| c.document_hash() < short.document_hash().min(complete.document_hash()))
            .unwrap();
        let baseline = prove(&req, std::slice::from_ref(&short)).unwrap();
        let size = baseline.encode().unwrap().len();
        let mut wallet = vec![long, short];
        for cap in [size, 100_000] {
            req.max_presentation_bytes = cap;
            for _ in 0..2 {
                PROOF_STARTS.with(|n| n.set(0));
                let p = prove(&req, &wallet).unwrap();
                PROOF_STARTS.with(|n| assert_eq!(n.get(), 1));
                assert_eq!(verify(&req, &p), Ok(profile.declaration().result_kind));
                assert_eq!(p.result, baseline.result);
                assert_eq!(p.encode().unwrap().len(), size);
                assert_eq!(
                    p.view[0]
                        .statements
                        .iter()
                        .flatten()
                        .filter(|f| f[1] == iri_term("urn:p"))
                        .count(),
                    1
                );
                wallet.reverse();
            }
        }
        if profile == Profile::Matches {
            wallet.push(complete);
            let mut graph = sparq_core::Graph::new();
            for c in &wallet {
                graph.apply_delta(&c.facts, &[]).unwrap();
            }
            assert_eq!(
                sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
                2
            );
            for _ in 0..2 {
                let mut p = prove(&req, &wallet).unwrap();
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                let Answer::Select { rows, .. } = &mut p.result else {
                    unreachable!()
                };
                assert_eq!(
                    *rows,
                    vec![vec![iri_term("urn:a")], vec![iri_term("urn:b")]]
                );
                rows.pop();
                assert!(verify(&req, &p).is_err());
                wallet.reverse();
            }
        }
    }
}

#[test]
fn statement_delta_matches_the_fixed_width_frame() {
    let size = |entry| {
        // A second, omitted statement keeps the response list nonempty.
        let view = View {
            issuer: 0,
            statements: vec![None, entry],
        };
        let proof = Proof::size_sample(view.hidden_responses());
        encode_presentation(&(view, proof)).unwrap().len() as i128
    };
    let omitted = size(None);
    let long = Term::Literal(oxrdf::Literal::new_simple_literal("abc\n\"\\λ".repeat(100)));
    let hidden = Term::BlankNode(placeholder(u128::MAX));
    let public = iri_term("urn:s");
    for subject in [public, hidden.clone()] {
        for object in [iri_term("urn:o"), hidden.clone(), long.clone()] {
            let fact = [subject.clone(), iri_term("urn:p"), object];
            assert_eq!(rdf::statement_delta(&fact), size(Some(fact)) - omitted);
        }
    }
}

#[test]
fn hidden_term_width_and_repeated_patterns_do_not_break_ties() {
    let plan = Plan::parse(
        "SELECT DISTINCT ?s { { ?s <urn:p> ?a . ?s <urn:p> ?a } UNION { ?s <urn:q> ?b } }",
        Profile::Matches,
    )
    .unwrap();
    for len in [1, 1024] {
        let facts = vec![
            [
                iri_term("urn:s"),
                iri_term("urn:p"),
                iri_term(&format!("urn:{}", "x".repeat(len))),
            ],
            [iri_term("urn:s"), iri_term("urn:q"), iri_term("urn:b")],
        ];
        let choices = plan.witnesses(plan.wallet_rows(facts, Selection::Strict).unwrap());
        assert_eq!(choices.count, 1);
        for i in [0, 1] {
            let (selected, all) = choices
                .draw(&plan, 0, &[], |n| {
                    assert_eq!(n, 2);
                    i
                })
                .unwrap();
            assert_eq!(all, 2);
            assert_eq!(selected, [choices.groups[0][i].clone()]);
        }
    }
}

#[test]
fn repeated_union_positions_stay_reachable_across_the_retry_boundary() {
    let q =
        "SELECT DISTINCT ?s { { ?s <urn:a> <urn:v> } UNION { ?s <urn:z> <urn:v> ; <urn:z> ?x } }";
    let plan = Plan::parse(q, Profile::Matches).unwrap();
    let x = Variable::new("x").unwrap();
    let mut facts = Vec::new();
    for i in 0..7 {
        for p in ["urn:a", "urn:z"] {
            facts.push([
                iri_term(&format!("urn:s{i}")),
                iri_term(p),
                iri_term("urn:v"),
            ]);
        }
    }
    for n in [6, 7] {
        let choices = plan.witnesses(
            plan.wallet_rows(facts[..2 * n].to_vec(), Selection::Strict)
                .unwrap(),
        );
        let expected = plan.answer(&choices.first(), None, n).unwrap();
        let mut seen = HashSet::new();
        assert_eq!(choices.selections().count(), 1 << n);
        for mut bits in 0..(1 << n) {
            let (rows, all) = choices
                .draw(&plan, 0, &[], |k| {
                    assert_eq!(k, 2);
                    let next = bits & 1;
                    bits >>= 1;
                    next
                })
                .unwrap();
            assert_eq!(all, 1 << n);
            assert_eq!(plan.answer(&rows, None, n).unwrap(), expected);
            assert!(seen.insert(rows.iter().map(|r| r.contains_key(&x)).collect::<Vec<_>>()));
        }
        assert_eq!(seen.len(), 1 << n);
    }
}

#[test]
fn repeated_single_covers_are_checked_once_and_signed_once() {
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let req = QueryRequest {
        profile: Profile::Matches,
        query: "SELECT DISTINCT ?s { ?s ?p <urn:v> }".into(),
        domain: "urn:v".into(),
        challenge: [7; 32],
        trusted_issuers: keys
            .iter()
            .enumerate()
            .map(|(i, k)| IssuerKey {
                issuer: format!("urn:i{i}"),
                verification_method: format!("urn:k{i}"),
                key: k.public_key(),
            })
            .collect(),
        max_result_size: 7,
        max_presentation_bytes: 100_000,
    };
    let mut wallet = vec![];
    let mut source = String::new();
    for (i, k) in keys.iter().enumerate() {
        for j in 0..8 {
            let mut text=format!("<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:i{i}> .\n");
            for s in 0..7 {
                for p in ["a", "z"] {
                    text.push_str(&format!("<urn:s{s}> <urn:{i}{j}{p}> <urn:v> .\n"));
                }
            }
            source.push_str(&text);
            wallet.push(req.profile.issue(k, &text).unwrap());
        }
    }
    let graph = sparq_core::Graph::load_str(&source, "nt").unwrap();
    let result = sparq_engine::query(&graph, &req.query).unwrap();
    let mut rows: Vec<_> = result
        .rows
        .into_iter()
        .map(|r| vec![r[0].clone().unwrap()])
        .collect();
    rows.sort_by_key(|r| r[0].to_string());
    assert_eq!(rows.len(), 7);
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows,
    };
    let checks = std::cell::Cell::new(0);
    PROOF_STARTS.with(|n| n.set(0));
    let mut p = Selection::Strict
        .prove_with_budget(&req, &wallet, |a| {
            assert_eq!(a, &expected);
            checks.set(checks.get() + 1);
            usize::MAX
        })
        .unwrap();
    // Each distinct document gets half the cover budget and one
    // independent draw, regardless of the other issuer's choice.
    assert_eq!(checks.get(), wallet.len() * (MAX_SELECTIONS / 2 + 1));
    PROOF_STARTS.with(|n| assert_eq!(n.get(), 1));
    assert_eq!(p.result, expected);
    assert_eq!(p.view.len(), 1);
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    p.view[0].issuer ^= 1;
    assert!(verify(&req, &p).is_err());
}

#[test]
fn strict_retry_matches_repeated_terms_in_each_triple_position() {
    for (pattern, left, right) in [("?x ?x ?o", 0, 1), ("?x ?p ?x", 0, 2), ("?s ?x ?x", 1, 2)] {
        let plan = Plan::parse(
            &format!("SELECT DISTINCT ?x {{ {pattern} }}"),
            Profile::Matches,
        )
        .unwrap();
        let mut fact = [iri_term("urn:a"), iri_term("urn:b"), iri_term("urn:c")];
        assert!(!plan.may_use(&fact));
        fact[right] = fact[left].clone();
        assert!(plan.may_use(&fact));
    }
    let plan = Plan::parse("SELECT DISTINCT ?x { ?x ?x ?x }", Profile::Matches).unwrap();
    let mut fact = [iri_term("urn:a"), iri_term("urn:a"), iri_term("urn:c")];
    assert!(!plan.may_use(&fact));
    fact[2] = fact[1].clone();
    assert!(plan.may_use(&fact));
}

#[test]
fn shared_range_prices_require_the_same_term_variable_scope_and_distinct_keys() {
    let fact = |s: &str, p: &str, n: i64| {
        [
            iri_term(s),
            iri_term(p),
            Term::Literal(oxrdf::Literal::from(n)),
        ]
    };
    let first = "urn:a";
    let second = "urn:b";
    let other = "urn:longer";
    let prefix = "urn:prefix";
    let plan = Plan::parse(
        "SELECT DISTINCT ?s {
        { ?s <urn:a> ?n FILTER (?n >= 1 && ?n <= 7) }
        UNION { ?s <urn:longer> ?n FILTER (?n >= 1 && ?n <= 7) }
    }",
        Profile::Matches,
    )
    .unwrap();
    let choices = |n, repeated_last| {
        let mut rows = plan
            .wallet_rows(
                vec![
                    fact(prefix, first, 4),
                    fact(first, first, 1),
                    fact(first, other, 2),
                    fact(second, first, 2),
                    fact(second, other, n),
                ],
                Selection::Strict,
            )
            .unwrap();
        // Within one DISTINCT key a repeated alternative cannot save bytes.
        rows.extend(
            rows.iter()
                .filter(|r| r[&Variable::new("s").unwrap()] == iri_term(first))
                .cloned()
                .collect::<Vec<_>>(),
        );
        let subject = Variable::new("s").unwrap();
        // Start with an unrelated key so the alternatives also exercise
        // reuse counting after an earlier range has already been priced.
        rows.sort_by_key(|r| {
            (
                r[&subject] != iri_term(prefix),
                (r[&subject] == iri_term(first)) == repeated_last,
            )
        });
        plan.witnesses(rows)
    };
    for repeated_last in [false, true] {
        assert!(choices(3, repeated_last)
            .marginal(&plan, Selection::Strict)
            .is_none());
        let candidates = choices(2, repeated_last);
        let mut proposals = candidates.marginal(&plan, Selection::Strict).unwrap();
        assert_eq!(proposals.len(), 1);
        let shared = candidates.rows(proposals.pop().unwrap());
        // The short arm also contains 2, but uses a different FILTER.
        assert_eq!(
            plan.origins(&shared),
            [
                fact(prefix, first, 4),
                fact(first, other, 2),
                fact(second, other, 2)
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(
            plan.answer(&shared, None, 3).unwrap(),
            plan.answer(&candidates.first(), None, 3).unwrap()
        );
    }

    let plan = Plan::parse(
        "SELECT DISTINCT ?s {
        ?s <urn:a> ?x ; <urn:b> ?y FILTER (?x >= 1 && ?x <= 7 && ?y >= 1 && ?y <= 7)
    }",
        Profile::Matches,
    )
    .unwrap();
    let rows = plan
        .wallet_rows(
            vec![
                fact(first, first, 1),
                fact(first, first, 2),
                fact(first, second, 3),
                fact(second, first, 4),
                fact(second, second, 2),
            ],
            Selection::Strict,
        )
        .unwrap();
    assert!(plan
        .witnesses(rows)
        .marginal(&plan, Selection::Strict)
        .is_none());
}

pub(crate) fn cover_request(query: &str, keys: &[SecretKey]) -> QueryRequest {
    QueryRequest {
        profile: Profile::Matches,
        query: query.into(),
        domain: "urn:v".into(),
        challenge: [42; 32],
        trusted_issuers: keys
            .iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: format!("urn:issuer:{i}"),
                verification_method: format!("urn:issuer:{i}#key"),
                key: key.public_key(),
            })
            .collect(),
        max_result_size: 10,
        max_presentation_bytes: 100_000,
    }
}

pub(crate) fn cover_document(keys: &[SecretKey], i: usize, body: &str) -> Credential {
    cover_document_for(Profile::Matches, keys, i, body)
}

fn cover_document_for(profile: Profile, keys: &[SecretKey], i: usize, body: &str) -> Credential {
    profile.issue(&keys[i], &format!(
        "<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:{i}> .\n{body}"
    )).unwrap()
}

#[test]
fn repeated_pairs_enter_the_draw_once_even_with_a_different_quota() {
    let keys = [1, 2, 3].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let req = cover_request(
        "SELECT DISTINCT ?s { ?s <urn:p> ?x . ?x <urn:q> ?y }",
        &keys,
    );
    let plan = req.plan().unwrap();
    let a = cover_document(&keys, 0, "<urn:s> <urn:p> <urn:x> .");
    let b = cover_document(&keys, 1, "<urn:x> <urn:q> <urn:b> .");
    let c = ["c1", "c2"].map(|s| cover_document(&keys, 2, &format!("<urn:x> <urn:q> <urn:{s}> .")));
    let result = Answer::Select {
        variables: vec!["s".into()],
        rows: vec![vec![iri_term("urn:s")]],
    };
    let checks = std::cell::Cell::new(0);
    let holder = Holder {
        choice: 0,
        pricing: crate::Pricing::Search(None),
        orders: &query::MaskBudget::default(),
        policy: Selection::Strict,
        budget: &|answer| {
            assert_eq!(answer, &result);
            checks.set(checks.get() + 1);
            usize::MAX
        },
    };
    let mut seen = HashSet::new();
    for _ in 0..48 {
        let mut search = Search::default();
        checks.set(0);
        for (i, tail) in c.iter().enumerate() {
            let mut budget = MAX_SELECTIONS - i * 16;
            assert!(search.smaller_cover(
                &req,
                &plan,
                &[&a, &b, tail],
                (&result, &query::Preferred::default()),
                holder,
                &mut budget
            ));
        }
        let candidate = search.best.unwrap();
        // AB, AC1 and AC2 each have one witness. AB occurs in both
        // choices, but has only one of the three tickets.
        assert_eq!(checks.get(), 3);
        assert_eq!(candidate.ties, 3);
        assert_eq!(candidate.contributors.len(), 2);
        let other = candidate
            .contributors
            .iter()
            .find(|&&doc| !std::ptr::eq(doc, &a))
            .unwrap();
        if seen.insert(other.document_hash()) {
            let p = candidate.finish(&req).unwrap();
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        }
    }
    assert_eq!(seen.len(), 3);
    let wallet = [a, b, c[0].clone(), c[1].clone()];
    checks.set(0);
    let p = prove_with(&req, &wallet, holder).unwrap();
    assert_eq!(checks.get(), 3);
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    assert_eq!(p.result, result);
}

#[test]
fn cover_cache_retries_a_failed_prefix_only_with_more_room() {
    let keys = [SecretKey::generate()];
    let c = cover_document(&keys, 0, "<urn:s> <urn:p> <urn:v> .");
    let mut search = Search::default();
    let mut calls = 0;
    for (answer, quota, expected) in [(1, 2, 1), (1, 1, 1), (1, 4, 2), (2, 1, 3)] {
        let mut remaining = quota;
        let outcome = search.check_cover(&[&c], [answer; 32], &mut remaining, |r| {
            calls += 1;
            *r = 0;
            Err(Error::Capacity)
        });
        assert_eq!(outcome, Err(Error::Capacity));
        assert_eq!(calls, expected);
        assert_eq!(remaining, 0);
    }
}

#[test]
fn reduction_charges_one_retry_and_only_the_winning_view_starts_a_proof() {
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut req = cover_request("SELECT ?o { ?s <urn:p> ?o }", &keys);
    let wallet = [
        cover_document(
            &keys,
            0,
            "<urn:a> <urn:p> <urn:m> .\n<urn:a> <urn:p> <urn:z> .",
        ),
        cover_document(&keys, 0, "<urn:b> <urn:p> <urn:z> ."),
        cover_document(&keys, 1, "<urn:c> <urn:p> <urn:m> ."),
    ];
    let expected = prove(&req, &wallet[..1]).unwrap();
    for cap in [expected.encode().unwrap().len(), 100_000] {
        req.max_presentation_bytes = cap;
        PROOF_STARTS.with(|n| n.set(0));
        let p = prove(&req, &wallet).unwrap();
        PROOF_STARTS.with(|n| assert_eq!(n.get(), 1));
        assert_eq!(p.result, expected.result);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    }
    let plan = req.plan().unwrap();
    let cover = [&wallet[0], &wallet[2]];
    let rows = plan.wallet_rows(facts(&cover), Selection::Strict).unwrap();
    let holder = Holder {
        choice: 0,
        pricing: crate::Pricing::Search(None),
        orders: &query::MaskBudget::default(),
        policy: Selection::Strict,
        budget: &|_| usize::MAX,
    };
    for quota in [0, 1, 2, MAX_SELECTIONS] {
        let retry = Search::default().build(&req, &plan, &cover, rows.clone(), holder, quota);
        assert_eq!(retry, Ok(Some(if quota <= 2 { 1 } else { quota - 1 })));
    }
}

#[test]
fn unvisited_tie_weights_exclude_the_prefix_exactly() {
    let plan = Plan::parse("SELECT DISTINCT ?s { ?s ?p <urn:v> }", Profile::Matches).unwrap();
    let mut data = Vec::new();
    for i in 0..7 {
        for p in ["urn:a", "urn:b"] {
            data.push([
                iri_term(&format!("urn:s{i}")),
                iri_term(p),
                iri_term("urn:v"),
            ]);
        }
    }
    let choices = plan.witnesses(plan.wallet_rows(data, Selection::Strict).unwrap());
    let all: Vec<_> = choices.selections().collect();
    for (index, expected) in all.iter().skip(65).enumerate() {
        let (picked, weight) = choices
            .draw(&plan, 65, &[], |n| {
                assert_eq!(n, 63);
                index
            })
            .unwrap();
        assert_eq!(weight, 63);
        assert_eq!(picked, *expected);
    }
    assert!(choices
        .draw(&plan, 128, &[], |_| panic!("exhausted"))
        .is_none());
    let (last, weight) = choices.draw(&plan, 32, &[], |n| n - 1).unwrap();
    assert_eq!(last, all[127]);
    assert_eq!(weight, 96);

    // One price overlaps the prefix. The other removes the last
    // choice in both the indexed and rejection-sampling branches.
    let priced = [
        ((0..7).collect(), vec![0; 7]),
        ((0..7).collect(), vec![1; 7]),
    ];
    let (pick, weight) = choices.draw(&plan, 65, &priced, |n| n - 1).unwrap();
    assert_eq!((pick, weight), (all[126].clone(), 62));
    let mut draws = [1; 14];
    draws[13] = 0;
    let mut draws = draws.into_iter();
    let (pick, weight) = choices
        .draw(&plan, 32, &priced, |_| draws.next().unwrap())
        .unwrap();
    assert_eq!((pick, weight), (all[126].clone(), 95));
    assert!(draws.next().is_none());
    assert!(choices
        .draw(&plan, 127, &priced, |_| panic!("exhausted"))
        .is_none());
}

#[test]
fn overlapping_mask_orders_credit_only_the_new_sample() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let req = cover_request(
        "SELECT DISTINCT ?x { { ?x <urn:p> ?y . ?y <urn:q> ?a } UNION { ?z <urn:p> ?x . ?z <urn:r> ?b } }", &keys,
    );
    let plan = req.plan().unwrap();
    let mut body = String::new();
    for x in ["<urn:a>", "<urn:b>"] {
        body.push_str(&format!("{x} <urn:p> {x} .\n"));
        for p in ["<urn:q>", "<urn:r>"] {
            body.push_str(&format!("{x} {p} <urn:y> .\n{x} {p} <urn:z> .\n"));
        }
    }
    let doc = cover_document(&keys, 0, &body);
    let cover = [&doc];
    let holder = Holder {
        choice: 0,
        pricing: crate::Pricing::Search(None),
        orders: &query::MaskBudget::default(),
        policy: Selection::SeparateMasks,
        budget: &|_| usize::MAX,
    };
    let choices = plan.witnesses(plan.wallet_rows(facts(&cover), holder.policy).unwrap());
    let result = plan.answer(&choices.first(), None, 2).unwrap();
    assert_eq!(choices.selections().count(), 4);
    let reverse = plan
        .alternate_masks(facts(&cover), false, holder.orders)
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(reverse.selections().count(), 4);
    // Four combinations for each of the four distinct mask pairs.
    // After five visits, keep the input order and draw the first
    // pair (visited), then reverse it and draw the last pair (new).
    for (quota, visited, indices, votes) in [
        (MAX_SELECTIONS, 16, &[][..], 16),
        (4, 5, &[7, 6, 5, 4, 3, 2, 1, 0, 0], 5),
        (4, 5, &[0, 1, 2, 3, 3, 2, 1, 1, 1], 6),
    ] {
        let mut remaining = quota;
        let best = with_indices(indices, || {
            try_cover(
                &req,
                &plan,
                &cover,
                &choices,
                &result,
                holder,
                &mut remaining,
            )
        })
        .unwrap();
        assert_eq!(quota - remaining, visited - 1);
        assert_eq!(best.ties, votes);
        let proof = best.finish(&req).unwrap();
        assert_eq!(verify(&req, &proof), Ok(ResultKind::AuthenticatedMatches));
    }
}

#[test]
fn shuffled_limit_pairs_count_each_witness_bag_once() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let req = cover_request(
        "SELECT ?x { { ?x <urn:p> ?y . ?y <urn:q> ?a } UNION { ?z <urn:p> ?x . ?z <urn:r> ?b } } LIMIT 2", &keys,
    );
    let plan = req.plan().unwrap();
    let mut body = String::from("<urn:a> <urn:p> <urn:a> .\n");
    for p in ["q", "r"] {
        for i in 0..12 {
            body.push_str(&format!("<urn:a> <urn:{p}> <urn:y{i}> .\n"));
        }
    }
    let doc = cover_document(&keys, 0, &body);
    let cover = [&doc];
    let holder = Holder {
        choice: 0,
        pricing: crate::Pricing::Search(None),
        orders: &query::MaskBudget::default(),
        policy: Selection::SeparateMasks,
        budget: &|_| usize::MAX,
    };
    let choices = plan.witnesses(plan.wallet_rows(facts(&cover), holder.policy).unwrap());
    let result = plan.answer(&choices.first(), None, 2).unwrap();
    assert_eq!(choices.selections().count(), 66);
    let reverse = plan
        .alternate_masks(facts(&cover), false, holder.orders)
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(reverse.selections().count(), 66);
    // Swap only the first two elements. Sample those in reverse order,
    // then the last (unvisited) pair from the same arm.
    for (indices, votes) in [
        (
            &[
                23, 22, 21, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 0,
                0, 0,
            ],
            65,
        ),
        (
            &[
                23, 22, 21, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 0,
                10, 10,
            ],
            66,
        ),
    ] {
        let mut remaining = MAX_SELECTIONS;
        let best = with_indices(indices, || {
            try_cover(
                &req,
                &plan,
                &cover,
                &choices,
                &result,
                holder,
                &mut remaining,
            )
        })
        .unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(best.ties, votes);
        let proof = best.finish(&req).unwrap();
        assert_eq!(verify(&req, &proof), Ok(ResultKind::AuthenticatedMatches));
    }
}

#[test]
fn witness_bags_preserve_union_choices_and_duplicate_counts() {
    let plan = Plan::parse(
        "SELECT ?s { { ?s <urn:p> ?x } UNION { ?s <urn:p> ?x } }",
        Profile::Matches,
    )
    .unwrap();
    let rows = plan
        .wallet_rows(
            vec![[iri_term("urn:s"), iri_term("urn:p"), iri_term("urn:x")]],
            Selection::Strict,
        )
        .unwrap();
    let [a, b] = &rows[..] else {
        panic!("one row per arm")
    };
    let pair = |first: &Row, second: &Row| [first.clone(), second.clone(), first.clone()];
    let mut ids = HashMap::new();
    let key = witness_bag(&pair(a, b), &mut ids);
    assert_ne!(key, witness_bag(&pair(b, a), &mut ids));
    assert_eq!(
        key,
        witness_bag(&[b.clone(), a.clone(), a.clone()], &mut ids)
    );
}
#[test]
fn reverse_mask_search_keeps_later_choices_after_the_same_first_pair() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let data = "<urn:a> <urn:related> <urn:b> .
        <urn:a> <urn:related> <urn:c> .
        <urn:j> <urn:k> <urn:l> .
        <urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:o> .";
    let graph = sparq_core::Graph::load_str(data, "nt").unwrap();
    let wallet = [cover_document(&keys, 0, data)];
    let cover = [&wallet[0]];
    let arms = ["{ ?x :p ?y . ?y :q ?a }", "{ ?z :p ?x }"];
    for (a, b) in [(arms[0], arms[1]), (arms[1], arms[0])] {
        let mut req=cover_request(&format!("PREFIX : <urn:> SELECT ?x {{ {{ ?x :related ?w . :j :k :l }} UNION {a} UNION {b} }} LIMIT 2"),&keys);
        req.max_presentation_bytes = 2945;
        let expected = Answer::Select {
            variables: vec!["x".into()],
            rows: vec![vec![iri_term("urn:a")]; 2],
        };
        let result = sparq_engine::query(&graph, &req.query).unwrap();
        assert_eq!(result.rows, vec![vec![Some(iri_term("urn:a"))]; 2]);
        let plan = req.plan().unwrap();
        let holder = Holder {
            choice: 0,
            pricing: crate::Pricing::Search(None),
            orders: &query::MaskBudget::default(),
            policy: Selection::SeparateMasks,
            budget: &|_| usize::MAX,
        };
        let choices = plan.witnesses(plan.wallet_rows(facts(&cover), holder.policy).unwrap());
        let mut remaining = MAX_SELECTIONS;
        let best = try_cover(
            &req,
            &plan,
            &cover,
            &choices,
            &expected,
            holder,
            &mut remaining,
        )
        .unwrap();
        assert_eq!(1 + MAX_SELECTIONS - remaining, 5);
        let p = best.finish(&req).unwrap();
        assert_eq!(p.result, expected);
        let proof = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(proof.encode().unwrap().len(), req.max_presentation_bytes);
        assert_eq!(verify(&req, &proof), Ok(ResultKind::AuthenticatedMatches));
        req.max_presentation_bytes -= 1;
        assert_eq!(
            prove_with_separate_masks(&req, &wallet).unwrap_err(),
            Error::Capacity
        );
    }
}

#[test]
fn visible_key_column_exempts_a_join_with_a_masked_object() {
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut docs = [String::new(), String::new()];
    for i in 0..65 {
        docs[i%2].push_str(&format!("<urn:s> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <urn:T{i}> .\n<urn:T{i}> <urn:p> <urn:o> .\n"));
    }
    let graph = sparq_core::Graph::load_str(&docs.concat(), "nt").unwrap();
    let wallet = [0, 1].map(|i| cover_document(&keys, i, &docs[i]));
    for object in ["[]", ":o"] {
        let mut req=cover_request(&format!("PREFIX : <urn:> CONSTRUCT {{ :r :seen ?s }} WHERE {{ VALUES ?s {{ :s }} ?s a _:k . _:k :p {object} }} LIMIT 65"),&keys);
        req.max_result_size = 64;
        let expected = sparq_engine::construct_ntriples(&graph, &req.query).unwrap();
        assert_eq!(expected.trim(), "<urn:r> <urn:seen> <urn:s> .");
        PAIR_COMPARISONS.set(0);
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(p.result, Answer::Construct { nquads: expected });
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(PAIR_COMPARISONS.get(), 0);
        assert_eq!(p.view.len(), 2);
        if object == "[]" {
            assert!(p
                .view
                .iter()
                .flat_map(|v| v.statements.iter().flatten())
                .filter(|f| f[1] == iri_term("urn:p"))
                .all(|f| f[2].is_blank_node()));
        }
        assert!(prove(&req, &wallet[..1]).is_err());
    }
}

#[test]
fn priced_witnesses_leave_only_unvisited_ties_in_the_draw() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let doc = cover_document(
        &keys,
        0,
        "<urn:a> <urn:p> <urn:o> .
        <urn:b> <urn:p> <urn:o> .
        <urn:c> <urn:p> <urn:o> .",
    );
    let cover = [&doc];
    let holder = Holder {
        choice: 0,
        pricing: crate::Pricing::Search(None),
        orders: &query::MaskBudget::default(),
        policy: Selection::Strict,
        budget: &|_| usize::MAX,
    };
    for (first, second) in [(":b", ":c"), (":c", ":b")] {
        let req = cover_request(
            &format!(
                "PREFIX : <urn:> SELECT DISTINCT ?s {{
              {{ VALUES ?s {{ :x }} :a :p :o }}
              UNION {{ VALUES ?s {{ {} }} :a :p :o }}
              UNION {{ VALUES ?s {{ :y }} {first} :p :o }}
              UNION {{ VALUES ?s {{ :y }} {second} :p :o }} }}",
                ":y ".repeat(65)
            ),
            &keys,
        );
        let plan = req.plan().unwrap();
        let choices = plan.witnesses(plan.wallet_rows(facts(&cover), holder.policy).unwrap());
        let result = plan.answer(&choices.first(), None, 2).unwrap();
        assert_eq!(choices.selections().count(), 67);
        let mut remaining = 64;
        let best = with_indices(&[0], || {
            try_cover(
                &req,
                &plan,
                &cover,
                &choices,
                &result,
                holder,
                &mut remaining,
            )
        })
        .unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(best.ties, 2);
        let p = best.finish(&req).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    }
}

#[test]
fn single_issuer_ask_prioritizes_a_complete_join_before_truncation() {
    let mut scalar = [0; 32];
    scalar[31] = 1;
    let key = SecretKey::from_bytes(&scalar).unwrap();
    let keys = [key];
    let mut req = cover_request("ASK { <urn:s> <urn:p> ?x . <urn:s> <urn:q> ?y }", &keys);
    req.profile = Profile::AskV3;
    let document = |body: &str| {
        format!(
        "<urn:vc:0> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:vc:0> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:0> .\n{body}"
    )
    };
    let mut text = String::new();
    let mut docs = Vec::new();
    for i in 0..=MAX_SELECTIONS {
        let mut body = format!("<urn:s> <urn:p> <urn:v{i}> .\n");
        if i == 1 {
            body.push_str("<urn:s> <urn:q> <urn:w> .\n");
        }
        text.push_str(&body);
        docs.push(req.profile.issue(&keys[0], &document(&body)).unwrap());
    }
    let complete = docs[1].document_hash();
    assert_eq!(
        docs.iter().filter(|d| d.document_hash() < complete).count(),
        MAX_SELECTIONS
    );
    let graph = sparq_core::Graph::load_str(&document(&text), "nt").unwrap();
    assert!(sparq_engine::ask(&graph, &req.query).unwrap());
    for _ in 0..2 {
        let p = prove(&req, &docs).unwrap();
        assert_eq!(p.result, Answer::Ask(true));
        assert_eq!(p.view.len(), 1);
        assert_eq!(p.view[0].statements.iter().flatten().count(), 4);
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        docs.reverse();
    }
    docs.remove(1);
    assert!(prove(&req, &docs).is_err());
}

#[test]
fn a_late_issuer_choice_uses_its_own_cover_allowance() {
    for n in [8, 12] {
        let keys: Vec<_> = (1..=n)
            .map(|i| SecretKey::from_bytes(&[i as u8; 32]).unwrap())
            .collect();
        let mut req = cover_request("SELECT DISTINCT ?s { ?s <urn:r> <urn:o> }", &keys);
        req.max_result_size = n;
        for (i, key) in req.trusted_issuers.iter_mut().enumerate() {
            key.verification_method = format!("urn:key:{i:02}");
        }
        let issuer = n.min(10) - 1;
        let fact = |i| format!("<urn:c{i}> <urn:r> <urn:o> .\n");
        let body: String = (0..n).map(fact).collect();
        let mut wallet: Vec<_> = (0..n)
            .filter(|&i| i != issuer)
            .map(|i| cover_document(&keys, i, &fact(i)))
            .collect();
        let full = cover_document(&keys, issuer, &body);
        // Force the incomplete document to be considered first.
        let other = (0..256)
            .map(|i| {
                cover_document(
                    &keys,
                    issuer,
                    &format!("{}<urn:k> <urn:irrelevant> <urn:v{i}> .", fact(issuer)),
                )
            })
            .find(|c| c.document_hash() < full.document_hash())
            .unwrap();
        let control = prove_with_separate_masks(&req, std::slice::from_ref(&full)).unwrap();
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        wallet.extend([other, full]);
        for _ in 0..2 {
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].issuer, issuer);
            assert_eq!(p.result, control.result);
            assert_eq!(p.encode().unwrap().len(), control.encode().unwrap().len());
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            p.view[0].issuer = 0;
            assert!(verify(&req, &p).is_err());
            wallet.reverse();
        }
    }
}

#[test]
fn a_late_issuer_choice_can_still_supply_a_pair() {
    let keys: Vec<_> = (1..=10)
        .map(|i| SecretKey::from_bytes(&[i; 32]).unwrap())
        .collect();
    let req = cover_request("SELECT DISTINCT ?s { ?s <urn:r> <urn:o> }", &keys);
    let fact = |i| format!("<urn:c{i}> <urn:r> <urn:o> .\n");
    let mut wallet: Vec<_> = (0..9).map(|i| cover_document(&keys, i, &fact(i))).collect();
    // Place the only sufficient pair at the end of the pair traversal.
    let missing = (0..9).max_by_key(|&i| wallet[i].document_hash()).unwrap();
    let body: String = (0..10).filter(|&i| i != missing).map(fact).collect();
    let full = cover_document(&keys, 9, &body);
    let partial = (0..256)
        .map(|i| {
            cover_document(
                &keys,
                9,
                &format!("{}<urn:k> <urn:irrelevant> <urn:v{i}> .", fact(9)),
            )
        })
        .find(|c| c.document_hash() < full.document_hash())
        .unwrap();
    // A second incomplete choice adds fresh pairs. Pairs comprising
    // only the unchanged documents can still reuse the cache.
    let intermediate = (0..256)
        .map(|i| {
            cover_document(
                &keys,
                9,
                &format!(
                    "{}{}<urn:k> <urn:irrelevant> <urn:v{i}> .",
                    fact(9),
                    fact(0)
                ),
            )
        })
        .find(|c| c.document_hash() < full.document_hash())
        .unwrap();
    let pair = [wallet[missing].clone(), full.clone()];
    let control = prove_with_separate_masks(&req, &pair).unwrap();
    assert_eq!(control.view.len(), 2);
    assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
    wallet.extend([partial, intermediate, full]);
    let mut bounded = req.clone();
    bounded.max_presentation_bytes = control.encode().unwrap().len();
    for request in [&req, &bounded] {
        for _ in 0..2 {
            let mut p = prove_with_separate_masks(request, &wallet).unwrap();
            assert_eq!(p.view.len(), 2);
            assert_eq!(p.result, control.result);
            assert_eq!(p.encode().unwrap().len(), bounded.max_presentation_bytes);
            assert_eq!(verify(request, &p), Ok(ResultKind::AuthenticatedMatches));
            p.view.pop();
            assert!(verify(request, &p).is_err());
            wallet.reverse();
        }
    }
    bounded.max_presentation_bytes -= 1;
    for _ in 0..2 {
        assert!(prove_with_separate_masks(&bounded, &wallet).is_err());
        wallet.reverse();
    }
}

struct MaskCost {
    mask: usize,
    suppliers: Vec<usize>,
    bytes: usize,
}

impl MaskCost {
    fn cost(&self) -> (usize, usize) {
        (self.suppliers.len(), self.bytes)
    }
}

// Each projection is a self-loop with two conflicting witnesses.
// Enumerate suppliers independently of the holder's choice traversal.
fn exhaustive_mask_cost(
    case: &str,
    req: &QueryRequest,
    wallet: &[Credential],
) -> (Answer, Vec<MaskCost>) {
    let plan = req.plan().unwrap();
    let docs: Vec<_> = wallet.iter().collect();
    let (unsliced, limit) = req.query.rsplit_once(" LIMIT ").unwrap();
    assert_eq!(limit, req.max_result_size.to_string());
    let expected: Vec<_> = (0..req.max_result_size)
        .map(|i| vec![iri_term(&format!("urn:c{i}"))])
        .collect();
    // An unordered engine LIMIT need not pick the holder's lexical
    // slice. Sort the unsliced DISTINCT terms before taking the prefix.
    let data: String = facts(&docs)
        .into_iter()
        .map(|[s, p, o]| format!("{s} {p} {o} .\n"))
        .collect();
    let graph = sparq_core::Graph::load_str(&data, "nt").unwrap();
    let mut plain: Vec<_> = sparq_engine::query(&graph, unsliced)
        .unwrap()
        .rows
        .into_iter()
        .map(|row| vec![row[0].clone().unwrap()])
        .collect();
    plain.sort_by_cached_key(|row| row[0].to_string());
    plain.truncate(req.max_result_size);
    assert_eq!(plain, expected, "{case}");
    let answer = Answer::Select {
        variables: vec!["s".into()],
        rows: expected,
    };
    let bindings = plan
        .wallet_rows(facts(&docs), Selection::Available)
        .unwrap();
    let s = oxrdf::Variable::new("s").unwrap();
    let mut groups = BTreeMap::<String, Vec<Row>>::new();
    for row in bindings {
        groups.entry(row[&s].to_string()).or_default().push(row);
    }
    let mut groups: Vec<_> = groups.into_values().take(req.max_result_size).collect();
    assert_eq!(groups.len(), req.max_result_size);
    let y = oxrdf::Variable::new("y").unwrap();
    for group in &mut groups {
        assert_eq!(group.len(), 2);
        // A clear bit selects the arm with the visible subject.
        group.sort_by_key(|row| !row.contains_key(&y));
        assert!(group[0].contains_key(&y) && !group[1].contains_key(&y));
    }
    let mut costs = Vec::new();
    for order in 0..(1 << groups.len()) {
        let rows: Vec<_> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| g[(order >> i) & 1usize].clone())
            .collect();
        let result = plan.answer(&rows, None, req.max_result_size).unwrap();
        assert_eq!(result, answer, "{case}, mask {order:b}");
        let origins = plan.origins(&rows);
        let mut assignments = vec![HashMap::new()];
        for fact in &origins {
            let mut next = Vec::new();
            for (id, doc) in docs.iter().enumerate() {
                if doc.facts.contains(fact) {
                    for assignment in &assignments {
                        let mut candidate = assignment.clone();
                        candidate.insert(fact, id);
                        next.push(candidate);
                    }
                }
            }
            assignments = next;
        }
        assert!(!assignments.is_empty(), "{case}, mask {order:b}");
        for assignment in assignments {
            let mut suppliers: Vec<_> = assignment.values().copied().collect();
            suppliers.sort_unstable();
            suppliers.dedup();
            // Each fixture uses one signing key per issuer. Distinct
            // documents from the same issuer cannot form a cover.
            let mut issuers = HashSet::new();
            if !suppliers
                .iter()
                .all(|&i| issuers.insert(docs[i].issuer.to_bytes()))
            {
                continue;
            }
            let holder = Holder {
                choice: 0,
                pricing: crate::Pricing::Search(None),
                policy: Selection::SeparateMasks,
                budget: &|_| usize::MAX,
                orders: &query::MaskBudget::default(),
            };
            let candidate =
                prepare_candidate(req, &plan, &docs, &rows, result.clone(), assignment, holder)
                    .unwrap_or_else(|error| {
                        panic!("{case}, mask {order:b}, suppliers {suppliers:?}: {error:?}")
                    });
            let (views, bytes, _) = candidate.cost();
            assert_eq!(views, suppliers.len());
            costs.push(MaskCost {
                mask: order,
                suppliers,
                bytes,
            });
        }
    }
    (answer, costs)
}

fn check_mask_optimum(
    case: &str,
    mut req: QueryRequest,
    mut wallet: Vec<Credential>,
    slack: usize,
) -> Vec<MaskCost> {
    let (answer, costs) = exhaustive_mask_cost(case, &req, &wallet);
    let (views, bytes) = costs.iter().map(MaskCost::cost).min().unwrap();
    for cap in [req.max_presentation_bytes, bytes + slack, bytes] {
        req.max_presentation_bytes = cap;
        for _ in 0..2 {
            let p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(p.result, answer, "{case}");
            assert_eq!(p.view.len(), views, "{case}");
            assert_eq!(p.encode().unwrap().len(), bytes, "{case}");
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            wallet.reverse();
        }
    }
    costs
}

#[test]
fn seeded_small_wallets_match_exhaustive_mask_and_provider_choices() {
    let keys = [1, 2, 3].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut state = 0x57e3_21f0_u32;
    let mut draw = |n: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % n
    };
    for case in 0..8 {
        let ties = 1 + case % 4;
        let limit = 1 + draw(ties);
        let mut body = vec![String::new(); 3 + draw(2)];
        for i in 0..ties {
            let fact = format!("<urn:c{i}> <urn:p> <urn:c{i}> .\n");
            let joined = format!("<urn:c{i}> <urn:q> <urn:v{i}> .\n");
            body[draw(3)].push_str(&fact);
            body[draw(3)].push_str(&joined);
            let duplicate = draw(body.len());
            body[duplicate].push_str(&fact);
        }
        let wallet: Vec<_> = body
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.is_empty())
            .map(|(i, b)| cover_document(&keys, i % 3, b))
            .collect();
        let mut arms = ["{ ?s :p ?y }", "{ ?z :p ?s . ?z :q ?w }"];
        if draw(2) != 0 {
            arms.reverse();
        }
        let mut req = cover_request(
            &format!(
                "PREFIX : <urn:> SELECT DISTINCT ?s {{ {} UNION {} }} LIMIT {limit}",
                arms[0], arms[1]
            ),
            &keys,
        );
        req.max_result_size = limit;
        check_mask_optimum(&format!("seed {case}"), req, wallet, draw(128));
    }
}

#[test]
fn exhaustive_masks_compare_a_cheaper_second_document_at_both_caps() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let p = "<urn:c0> <urn:p> <urn:c0> .\n";
    let cheap = cover_document(&keys, 0, p);
    let first = (0..64)
        .map(|i| {
            cover_document(
                &keys,
                0,
                &format!("{p}<urn:c0> <urn:q> <urn:v> .\n<urn:x> <urn:unused> <urn:f{i}> ."),
            )
        })
        .find(|doc| doc.document_hash() < cheap.document_hash())
        .unwrap();
    let mut req = cover_request(
        "PREFIX : <urn:> SELECT DISTINCT ?s { { ?z :p ?s . ?z :q ?w } UNION { ?s :p ?y } } LIMIT 1",
        &keys,
    );
    req.max_result_size = 1;
    let loose = req.max_presentation_bytes;
    let docs = [&first, &cheap];
    let plan = req.plan().unwrap();
    let rows = plan
        .wallet_rows(facts(&docs), Selection::SeparateMasks)
        .unwrap();
    let choices = provider_choices(&req, &docs, &plan.origins(&rows), None);
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].len(), 2);
    assert!(std::ptr::eq(choices[0][0][0], &first));
    let observed = docs.map(|doc| {
        let proof = prove_with_separate_masks(&req, std::slice::from_ref(doc)).unwrap();
        assert_eq!(verify(&req, &proof), Ok(ResultKind::AuthenticatedMatches));
        proof.encode().unwrap().len()
    });
    let costs = check_mask_optimum("contested", req, vec![first, cheap], 32);
    let minimum = |id| {
        costs
            .iter()
            .filter(|c| c.suppliers == [id])
            .map(|c| c.bytes)
            .min()
            .unwrap()
    };
    assert_eq!(observed, [minimum(0), minimum(1)]);
    assert!(observed[1] < observed[0] && observed[0] <= loose);
}

#[test]
fn exhaustive_masks_need_alternating_arms_for_one_view() {
    let keys = [1, 2, 3].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut body = [const { String::new() }; 4];
    for i in 0..4 {
        let (chosen, other) = if i % 2 == 0 {
            ("left", "right")
        } else {
            ("right", "left")
        };
        let pair = |pred| {
            format!("<urn:c{i}> <urn:p> <urn:c{i}> .\n<urn:c{i}> <urn:{pred}> <urn:v{i}> .\n")
        };
        body[0].push_str(&pair(chosen));
        body[1 + i % 2].push_str(&pair(other));
        if i == 1 {
            body[3].push_str(&pair(other));
        }
    }
    let wallet = body
        .iter()
        .enumerate()
        .map(|(i, b)| cover_document(&keys, i % 3, b))
        .collect();
    let mut req = cover_request(
        "PREFIX : <urn:> SELECT DISTINCT ?s {
            { ?s :p ?y . ?s :left ?m } UNION { ?z :p ?s . ?z :right ?w }
        } LIMIT 4",
        &keys,
    );
    req.max_result_size = 4;
    let costs = check_mask_optimum("alternating", req, wallet, 32);
    assert_eq!(
        costs.iter().map(|c| c.mask).collect::<HashSet<_>>().len(),
        16
    );
    assert!(costs.iter().any(|c| c.suppliers == [0]));
    assert!(costs.iter().any(|c| c.suppliers.contains(&3)));
    for c in costs {
        if c.suppliers.len() == 1 {
            assert_eq!(c.suppliers, [0]);
            assert_eq!(c.mask, 0b1010);
        }
    }
}

#[test]
fn exhaustive_masks_keep_a_supplier_unique_to_a_competing_arm() {
    let keys = [1, 2, 3, 4].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut req = cover_request(
        "PREFIX : <urn:> SELECT DISTINCT ?s {
            { ?s :p ?y . ?s :left ?m . ?s :extra ?n } UNION { ?z :p ?s . ?z :right ?w }
        } LIMIT 1",
        &keys,
    );
    req.max_result_size = 1;
    for profile in [Profile::Matches, Profile::TypedMatches] {
        req.profile = profile;
        let issue = |i, body| cover_document_for(profile, &keys, i, body);
        let first = [
            issue(0, "<urn:c0> <urn:p> <urn:c0> ."),
            issue(1, "<urn:c0> <urn:left> <urn:m> ."),
            issue(2, "<urn:c0> <urn:extra> <urn:n> ."),
        ];
        // The right-hand document has no fact used by the natural pass.
        // Try it as a new issuer and as another document of the left issuer.
        for supplier in [3, 1] {
            let mut wallet = first.to_vec();
            wallet.push(issue(supplier, "<urn:c0> <urn:right> <urn:w> ."));
            let (answer, costs) = exhaustive_mask_cost("split", &req, &wallet);
            assert_eq!(costs.len(), 2);
            assert_eq!(costs[0].suppliers, [0, 1, 2]);
            assert_eq!(costs[1].suppliers, [0, 3]);
            let cap = costs[1].bytes;
            assert!(cap < costs[0].bytes && costs[0].bytes <= req.max_presentation_bytes);
            let pair = [wallet[0].clone(), wallet[3].clone()];
            let mut bounded = req.clone();
            bounded.max_presentation_bytes = cap;
            let control = prove_with_separate_masks(&bounded, &pair).unwrap();
            assert_eq!(control.result, answer);
            assert_eq!(
                verify(&bounded, &control),
                Ok(ResultKind::AuthenticatedMatches)
            );
            assert!(prove_with_separate_masks(&bounded, &first).is_err());
            for allowance in [req.max_presentation_bytes, cap, cap - 1] {
                bounded.max_presentation_bytes = allowance;
                for _ in 0..2 {
                    let result = prove_with_separate_masks(&bounded, &wallet);
                    wallet.reverse();
                    if allowance < cap {
                        assert!(matches!(result, Err(Error::Capacity)), "{result:?}");
                        continue;
                    }
                    let mut p = result.unwrap();
                    assert_eq!(p.result, answer);
                    assert_eq!(p.view.len(), 2);
                    assert_eq!(p.encode().unwrap().len(), cap);
                    assert_eq!(verify(&bounded, &p), Ok(ResultKind::AuthenticatedMatches));
                    let statement = |issuer, predicate| {
                        p.view
                            .iter()
                            .find(|v| v.issuer == issuer)
                            .unwrap()
                            .statements
                            .iter()
                            .flatten()
                            .find(|f| f[1] == iri_term(predicate))
                            .unwrap()
                    };
                    let shared = statement(0, "urn:p");
                    let right = statement(supplier, "urn:right");
                    assert_eq!(shared[2], iri_term("urn:c0"));
                    assert!(shared[0].is_blank_node() && right[2].is_blank_node());
                    assert_eq!(shared[0], right[0]);
                    assert_ne!(shared[0], right[2]);
                    p.view.pop();
                    assert!(verify(&bounded, &p).is_err());
                }
            }
        }
    }
}

// The cheapest way to prove one answer from any issuer choice. Take one
// witness per tuple, one credential per issuer and every supplier.
fn cheapest(req: &QueryRequest, wallet: &[Credential], answer: &Answer) -> Option<(usize, usize)> {
    let plan = req.plan().unwrap();
    let mut best = None;
    for set in 1..(1usize << wallet.len()) {
        let docs: Vec<_> = wallet
            .iter()
            .enumerate()
            .filter_map(|(i, d)| (set >> i & 1 != 0).then_some(d))
            .collect();
        let mut issuers = HashSet::new();
        if !docs.iter().all(|d| issuers.insert(d.issuer.to_bytes())) {
            continue;
        }
        let rows = plan
            .wallet_rows(facts(&docs), Selection::Available)
            .unwrap();
        let mut tuples = BTreeMap::<Vec<String>, Vec<Row>>::new();
        for row in rows {
            let key = plan.columns(&row).iter().map(ToString::to_string).collect();
            tuples.entry(key).or_default().push(row);
        }
        // Skip any tuple outside the answer. Omission is permitted.
        let mut bags = vec![Vec::new()];
        for group in tuples.into_values() {
            let keep = |row: &Row| match answer {
                Answer::Select { rows, .. } => rows.contains(&plan.columns(row)),
                _ => true,
            };
            if !keep(&group[0]) {
                continue;
            }
            bags = bags
                .iter()
                .flat_map(|bag: &Vec<Row>| {
                    group.iter().map(|row| {
                        let mut next = bag.clone();
                        next.push(row.clone());
                        next
                    })
                })
                .filter(|bag| plan.mutually_compatible(bag))
                .collect();
        }
        for bag in bags {
            if bag.is_empty()
                || plan.answer(&bag, None, req.max_result_size).as_ref() != Ok(answer)
            {
                continue;
            }
            let mut suppliers = vec![HashMap::new()];
            let origins = plan.origins(&bag);
            for fact in &origins {
                suppliers = suppliers
                    .iter()
                    .flat_map(|chosen: &HashMap<_, _>| {
                        (0..docs.len())
                            .filter(|&i| docs[i].facts.contains(fact))
                            .map(|i| {
                                let mut next = chosen.clone();
                                next.insert(fact, i);
                                next
                            })
                    })
                    .collect();
            }
            for assignment in suppliers {
                let holder = Holder {
                    choice: 0,
                    pricing: crate::Pricing::Search(None),
                    policy: Selection::SeparateMasks,
                    budget: &|_| usize::MAX,
                    orders: &query::MaskBudget::default(),
                };
                if let Ok(candidate) = prepare_candidate(
                    req,
                    &plan,
                    &docs,
                    &bag,
                    answer.clone(),
                    assignment,
                    holder,
                ) {
                    let (views, bytes, _) = candidate.cost();
                    best = best.into_iter().chain([(views, bytes)]).min();
                }
            }
        }
    }
    best
}

#[test]
fn explore() {
    let keys = [1, 2, 3].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let n: u32 = std::env::var("N").map_or(100, |n| n.parse().unwrap());
    let from: u32 = std::env::var("FROM").map_or(0, |n| n.parse().unwrap());
    let (mut infeasible, mut missed, mut costly, mut total) = (0, 0, 0, 0);
    let (mut nolimit, mut shared) = (0, 0);
    for case in from..from + n {
        let mut state = 0x9e37_79b9_u32.wrapping_mul(case + 1) | 1;
        let mut draw = |n: usize| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 7) as usize % n
        };
        let mut body = vec![String::new(); 2 + draw(3)];
        let len = body.len();
        for i in 0..3 {
            let mut put = |fact: String, draw: &mut dyn FnMut(usize) -> usize| {
                for _ in 0..1 + draw(2) {
                    let to = draw(len);
                    if !body[to].contains(&fact) {
                        body[to].push_str(&fact);
                    }
                }
            };
            put(format!("<urn:g{i}> <urn:p> <urn:g{i}> .\n"), &mut draw);
            put(format!("<urn:f{i}> <urn:p> <urn:o{}> .\n", draw(2)), &mut draw);
            put(format!("<urn:g{i}> <urn:q> <urn:v{i}> .\n"), &mut draw);
        }
        let wallet: Vec<_> = body
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.is_empty())
            .map(|(i, b)| cover_document(&keys, i % 3, b))
            .collect();
        let mut arms = Vec::new();
        for _ in 0..3 + draw(3) {
            let g = draw(3);
            let join = ["", " . ?b :q ?c", " . ?b :q :v0"][draw(3)];
            arms.push(match draw(6) {
                0 => "{ ?s :p ?y }".to_owned(),
                1 => "{ ?z :p ?s . ?z :q ?w }".to_owned(),
                2 | 3 => format!("{{ VALUES ?s {{ :g{g} }} ?x :p :o{}{join} }}", draw(2)),
                4 => format!("{{ VALUES ?s {{ :g{g} }} :f{} :p ?y{join} }}", draw(3)),
                _ => format!("{{ VALUES ?s {{ :g{g} }} :g{} :p ?y{join} }}", draw(3)),
            });
        }
        let arms = arms.join(" UNION ");
        let query = match draw(4) {
            0 => format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} }}"),
            1 => format!("PREFIX : <urn:> SELECT ?s {{ {arms} }} GROUP BY ?s"),
            _ => format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} }} LIMIT {}", 1 + draw(3)),
        };
        let mut req = cover_request(&query, &keys);
        req.max_result_size = 10;
        let plan = req.plan().unwrap();
        let docs: Vec<_> = wallet.iter().collect();
        let budget = query::MaskBudget::default();
        let Ok(target) = plan
            .wallet_selection(facts(&docs), Selection::SeparateMasks, &budget, query::MaskStage::Selection, &query::Preferred::default())
            .and_then(|w| plan.answer(&plan.witnesses(w.first).first(), None, 10))
        else { continue };
        let best = cheapest(&req, &wallet, &target);
        let proof = prove_with_separate_masks(&req, &wallet);
        total += 1;
        let Some((views, bytes)) = best else { infeasible += 1; continue };
        let mut bad = "";
        match &proof {
            Ok(p) if p.result == target => {
                let got = (p.view.len(), p.encode().unwrap().len());
                assert!(got >= (views, bytes));
                if got != (views, bytes) { costly += 1; bad = "costly"; println!("{case} {got:?} vs {:?}", (views, bytes)); }
            }
            _ => { missed += 1; bad = "missed"; }
        }
        if !bad.is_empty() {
            if query.contains("LIMIT") { shared += 1 } else { nolimit += 1 }
            println!("case {case} {bad}\n{query}\n{body:#?}\ntarget {target:?}\n");
        }
    }
    println!("total {total} infeasible {infeasible} missed {missed} costly {costly}; limit {shared} nolimit {nolimit}");
}

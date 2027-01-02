#[path = "../examples/answers/scenario.rs"]
mod scenario;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::elliptic_curve::Generate;
use scenario::*;
use sparq_zk_answers::*;
use sparq_zk_query::request::SignatureMode;
use std::cell::Cell;

fn compare(query: &str, wallet: &Wallet, keys: &[IssuerKey], circuit: Option<&Circuit<'_>>) {
    let dev = VM_SUITES.map(|suite| ZkVm::development().with_suite(suite));
    let vm = VM_SUITES
        .map(|suite| ZkVm::new(example_image(), "/no-such-answers-helper").with_suite(suite));
    let mut methods = DISCLOSURE_METHODS.to_vec();
    for method in dev.iter().chain(&vm) {
        methods.push(method);
    }
    if let Some(c) = circuit {
        methods.push(c);
    }
    let expected = Answer::Ask(query == POSITIVE);
    for &method in &methods {
        let req = request(
            query,
            keys,
            &for_suite(&methods, method.declaration().suite),
        );
        let res = prove(method, &req, wallet, &options());
        match method.declaration().profile {
            QueryProfile::PositiveDisclosed if query == Q1 => {
                let reason = if method.declaration().iri == sparq_zkrdf::iri() {
                    Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable)
                } else {
                    Rejection::RequiresCompleteDataset
                };
                assert_eq!(res, Err(reason));
                continue;
            }
            _ if method.declaration().iri == "urn:sparq:vcq:method:risc0-authenticated-rdf:v6" => {
                assert_eq!(res, Err(Rejection::BackendUnavailable));
                continue;
            }
            _ => {}
        }
        let p = res.unwrap();
        assert_eq!(p.request_digest, req.digest().unwrap());
        let store = Store::default();
        let verifier = verifier(&store);
        // Exercise the same carrier boundary for disclosure, VM and the
        // native circuit before the clock or challenge store is touched.
        for stale in [false, true] {
            let mut graph = p.clone();
            if stale {
                graph.request_digest[0] ^= 1;
            }
            let mut kind = graph.clone();
            kind.result_kind = ResultKind::AuthenticatedMatches;
            graph.result = Answer::Construct {
                nquads: String::new(),
            };
            for bad in [kind, graph] {
                assert_eq!(
                    verify(method, &req, &bad.encode(), &verifier),
                    Err(Rejection::Malformed)
                );
            }
        }
        let mut tampered = p.clone();
        tampered.result = Answer::Ask(query != POSITIVE);
        assert!(verify(method, &req, &tampered.encode(), &verifier).is_err());
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier).unwrap().result,
            expected
        );
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier),
            Err(Rejection::Replay)
        );
    }
}

#[test]
fn lender_and_positive_query() {
    let (wallet, keys) = bank();
    assert!(
        DISCLOSURE_METHODS
            .iter()
            .any(|m| m.declaration().iri == sparq_zkrdf::iri())
    );
    for q in [Q1, POSITIVE] {
        compare(q, &wallet, &keys, None);
    }
}

#[test]
fn circuit_refuses_graph_answers_before_compilation() {
    let dir = tempfile::tempdir().unwrap();
    let compiler = sparq_zk_query::method::Compiler::new(dir.path(), dir.path()).unwrap();
    let query = "CONSTRUCT { ?s <urn:p> ?o } WHERE { ?s <urn:p> ?o }";
    for mode in [SignatureMode::Hidden, SignatureMode::Revealed] {
        assert!(matches!(
            Circuit::prepare(&compiler, query, BOUNDS, mode),
            Err(Rejection::UnsupportedQuery)
        ));
        assert!(matches!(
            Circuit::prepare_ecdsa(&compiler, query, BOUNDS, mode, BYTES),
            Err(Rejection::UnsupportedQuery)
        ));
    }
}

/// Sorted ranges over predicates alone: one match, and an absence that a join of
/// two scans proves. Each honest proof verifies once, and a changed answer or
/// proof does not.
fn native_sorted_ranges(
    compiler: &sparq_zk_query::method::Compiler,
    wallet: &Wallet,
    keys: &[IssuerKey],
) {
    for query in [AMOUNTS, REFUND] {
        let range = Circuit::prepare_with_profile(
            compiler,
            query,
            BOUNDS,
            SignatureMode::Hidden,
            indexed_profile(query),
        )
        .unwrap();
        assert_eq!(range.declaration().disclosure, Disclosure::OpenedScans);
        let req = request(query, keys, &[&range]);
        let p = prove(&range, &req, wallet, &options()).unwrap();
        let full = request(query, keys, &[&FullDisclosure]);
        let full = prove(&FullDisclosure, &full, wallet, &options()).unwrap();
        assert_eq!(p.result, full.result);
        let store = Store::default();
        let check = |p: &AnswerPresentation| verify(&range, &req, &p.encode(), &verifier(&store));
        let mut other = p.clone();
        match &mut other.result {
            Answer::Select { rows, .. } => {
                assert_eq!(rows.len(), 1);
                rows.clear();
            }
            Answer::Ask(found) => {
                assert!(!*found);
                *found = true;
            }
            Answer::Construct { .. } => unreachable!(),
        }
        assert_eq!(check(&other), Err(Rejection::InvalidProof));
        let mut changed = p.clone();
        edit_proof(&mut changed, |frame| {
            let text = frame["proof"].as_str().unwrap();
            let mut proof = URL_SAFE_NO_PAD.decode(&text[1..]).unwrap();
            let middle = proof.len() / 2;
            proof[middle] ^= 1;
            frame["proof"] = format!("u{}", URL_SAFE_NO_PAD.encode(proof)).into();
        });
        assert_eq!(check(&changed), Err(Rejection::InvalidProof));
        assert_eq!(check(&p).unwrap().result, p.result);
        assert_eq!(check(&p), Err(Rejection::Replay));
    }
}

#[test]
fn circuit_refuses_ranges_over_object_keys_before_compilation() {
    let dir = tempfile::tempdir().unwrap();
    let compiler = sparq_zk_query::method::Compiler::new(dir.path(), dir.path()).unwrap();
    let range = |query, run| {
        Circuit::prepare_with_profile(
            &compiler,
            query,
            BOUNDS,
            SignatureMode::Hidden,
            sparq_zk_query::capacity::OpeningProfile::Indexed {
                run,
                presence: false,
            },
        )
        .err()
    };
    // Q1 fixes its objects and the filter bounds one. Neither reaches the compiler.
    for query in [Q1, POSITIVE] {
        for run in [1, 2] {
            assert_eq!(range(query, run), Some(Rejection::IndexedRangeObjectKeys));
        }
    }
    // Ranges over a predicate alone go on to the absent compiler library.
    for query in [AMOUNTS, REFUND] {
        assert_eq!(range(query, 1), Some(Rejection::BackendUnavailable));
    }
}

/// A circuit lists rows by its own numbers of the terms. The answer has the
/// canonical row order and blank node labels even if the two orders differ.
fn native_blank_node_rows(compiler: &sparq_zk_query::method::Compiler) {
    use sparq_merkle_suite::{configuration, indexed, poseidon};
    use sparq_zk_query::credential::{Credential, SuiteEncoder};
    use sparq_zk_query::interp::EncodeTerm;
    let signer = sparq_zk::sig::SecretKey::generate().unwrap();
    let credential = |document: &str, by_index: bool| {
        let (suite, method) = if by_index {
            (indexed::NAME, "urn:bank:pos")
        } else {
            (poseidon::SCHNORR_POSEIDON2_MERKLE_2026, "urn:bank:sn")
        };
        let config = configuration(suite, &oxrdf::NamedNode::new_unchecked(method), None);
        let issue = if by_index {
            indexed::issue_deterministic
        } else {
            poseidon::issue_deterministic
        };
        Credential {
            credential: issue(document, &config, &signer, &[7; 32]).unwrap(),
            issuer: signer.public_key(),
            issuer_index: 0,
            issuer_siblings: vec![],
        }
    };
    let document = |last: u32| {
        let text = format!(
            "{}_:x <urn:name> \"a\" .\n_:y <urn:name> \"b{last}\" .\n",
            DOCUMENT.split_inclusive('\n').take(3).collect::<String>()
        );
        let graph = oxttl::NTriplesParser::new().for_slice(text.as_bytes());
        let graph = graph.collect::<Result<Vec<_>, _>>().unwrap();
        sparq_canon::canonicalize_triples(&graph)
            .unwrap()
            .to_nquads()
    };
    // The node with the first name has the larger number.
    let swapped = |credential: &Credential, last: u32| {
        let quads = credential.cells(0).unwrap().quads;
        let subject = |name: String| {
            let name = oxrdf::Literal::new_simple_literal(name).into();
            let name = SuiteEncoder.encode(&name).unwrap().enc;
            quads.iter().find(|quad| quad[2].enc == name).unwrap()[0].enc
        };
        subject("a".into()) > subject(format!("b{last}"))
    };
    for by_index in [false, true] {
        let (last, held) = (0..64)
            .map(|last| (last, credential(&document(last), by_index)))
            .find(|(last, credential)| swapped(credential, *last))
            .unwrap();
        let (mut wallet, mut keys) = bank();
        let profile = if by_index {
            wallet.indexed = vec![held];
            indexed_profile(NAMES)
        } else {
            wallet.circuit = vec![held];
            sparq_zk_query::capacity::OpeningProfile::Solid
        };
        for key in &mut keys {
            match &mut key.key {
                Key::Schnorr(key) | Key::IndexedSchnorr(key) => *key = signer.public_key(),
                _ => {}
            }
        }
        let circuit =
            Circuit::prepare_with_profile(compiler, NAMES, BOUNDS, SignatureMode::Hidden, profile)
                .unwrap();
        let req = request(NAMES, &keys, &[&circuit]);
        let p = prove(&circuit, &req, &wallet, &options()).unwrap();
        let names = ["\"a\"".to_owned(), format!("\"b{last}\"")];
        let rows = |labels: [&str; 2]| {
            let rows = labels.iter().zip(&names);
            rows.map(|(label, name)| vec![Some((*label).into()), Some(name.clone())])
                .collect::<Vec<_>>()
        };
        let select = |rows| Answer::Select {
            variables: vec!["s".into(), "name".into()],
            rows,
        };
        assert_eq!(p.result, select(rows(["_:b0", "_:b1"])));
        let store = Store::default();
        let check = |p: &AnswerPresentation| verify(&circuit, &req, &p.encode(), &verifier(&store));
        let reversed = rows(["_:b0", "_:b1"]).into_iter().rev().collect();
        for other in [rows(["_:b1", "_:b0"]), reversed] {
            let mut changed = p.clone();
            changed.result = select(other);
            assert_eq!(check(&changed), Err(Rejection::ResultForm));
        }
        assert_eq!(check(&p).unwrap().result, p.result);
    }
}

#[test]
#[ignore = "requires the pinned native Noir compiler, backend and CRS"]
fn native_circuit_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let crs = std::env::temp_dir().join("sparq_noir_query_crs");
    let compiler = compiler(dir.path(), &crs);
    let (wallet, keys) = bank();
    for q in [Q1, POSITIVE] {
        let circuit = Circuit::prepare(&compiler, q, BOUNDS, SignatureMode::Hidden).unwrap();
        compare(q, &wallet, &keys, Some(&circuit));
        let indexed = Circuit::prepare_with_profile(
            &compiler,
            q,
            BOUNDS,
            SignatureMode::Hidden,
            indexed_profile(q),
        );
        if q == Q1 {
            assert_eq!(indexed.err(), Some(Rejection::IndexedRangeObjectKeys));
            continue;
        }
        let indexed = indexed.unwrap();
        // The offer declares the method identifier of its opening profile, the
        // same one the inner request descriptor and canonical RDF carry.
        assert_eq!(circuit.declaration().iri, sparq_zk_query::request::METHOD);
        assert_eq!(
            indexed.declaration().iri,
            sparq_zk_query::request::INDEXED_METHOD
        );
        compare(q, &wallet, &keys, Some(&indexed));
    }
    native_sorted_ranges(&compiler, &wallet, &keys);
    native_blank_node_rows(&compiler);
    let revealed = Circuit::prepare(&compiler, POSITIVE, BOUNDS, SignatureMode::Revealed).unwrap();
    let mut req = request(POSITIVE, &keys, &[&revealed]);
    req.modes = vec![Mode::Revealed];
    let p = prove(&revealed, &req, &wallet, &options()).unwrap();
    // Even a new, internally consistent envelope cannot move the proof
    // to a request with a different set of accepted methods.
    let mut other = req.clone();
    other.methods.push(FullDisclosure.declaration());
    let mut rebound = p.clone();
    rebound.request_digest = other.digest().unwrap();
    assert!(
        verify(
            &revealed,
            &other,
            &rebound.encode(),
            &verifier(&Store::default())
        )
        .is_err()
    );
    let mut bad = p.clone();
    edit_proof(&mut bad, |proof| {
        change_message(&mut proof["signatures"][0]);
    });
    // The circuit's own request window includes the last second too.
    let last = || req.valid_until;
    let at_end = Store::default();
    let at_end = Verifier {
        now: &last,
        ..verifier(&at_end)
    };
    assert_eq!(
        verify(&revealed, &req, &p.encode(), &at_end).as_ref(),
        Ok(&p)
    );
    let store = Store::default();
    assert!(verify(&revealed, &req, &bad.encode(), &verifier(&store)).is_err());
    assert_eq!(
        verify(&revealed, &req, &p.encode(), &verifier(&store))
            .unwrap()
            .result,
        Answer::Ask(true)
    );
}

fn proof_bytes(p: &AnswerPresentation) -> Vec<u8> {
    URL_SAFE_NO_PAD
        .decode(p.proof.strip_prefix('u').unwrap())
        .unwrap()
}

/// Change one byte of the message in a revealed signature record.
fn change_message(record: &mut serde_json::Value) {
    let byte = &mut record["message"][0];
    *byte = serde_json::json!(byte.as_u64().unwrap() ^ 1);
}

fn edit_proof(p: &mut AnswerPresentation, edit: impl FnOnce(&mut serde_json::Value)) {
    let mut proof = serde_json::from_slice(&proof_bytes(p)).unwrap();
    edit(&mut proof);
    p.proof = format!(
        "u{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&proof).unwrap())
    );
}

#[test]
fn every_envelope_guard_rejects_before_consumption() {
    let (wallet, keys) = bank();
    let m = &FullDisclosure;
    let replay = ZkVm::development();
    let mut req = request(POSITIVE, &keys, &[m, &replay]);
    let mut opts = options();
    opts.salt = Some([9; 32]);
    req.commitment = Some(prove(m, &req, &wallet, &opts).unwrap().commitment);
    let p = prove(m, &req, &wallet, &opts).unwrap();
    let store = Store::default();
    let v = verifier(&store);
    let check = |edit: fn(&mut AnswerPresentation), expected| {
        let mut bad = p.clone();
        edit(&mut bad);
        assert_eq!(verify(m, &req, &bad.encode(), &v), Err(expected));
    };
    check(|p| p.request_digest[0] ^= 1, Rejection::RequestDigest);
    check(|p| p.challenge[0] ^= 1, Rejection::Challenge);
    check(|p| p.audience.push('!'), Rejection::Audience);
    check(|p| p.method = "urn:unknown".into(), Rejection::Method);
    check(|p| p.commitment[0] ^= 1, Rejection::Commitment);
    check(|p| p.mode = Mode::Hidden, Rejection::Mode);
    check(
        |p| {
            p.result = Answer::Select {
                variables: vec![],
                rows: vec![],
            }
        },
        Rejection::ResultForm,
    );
    check(|p| p.proof = "!".into(), Rejection::Malformed);
    assert_eq!(
        verify(
            m,
            &req,
            &p.encode(),
            &Verifier {
                audience: "urn:other",
                ..v
            }
        ),
        Err(Rejection::Audience)
    );
    let mut bad = req.clone();
    bad.max_presentation_bytes = 1;
    assert_eq!(
        verify(m, &bad, b"xxx", &v),
        Err(Rejection::PresentationSize)
    );
    assert_eq!(verify(m, &bad, b"x", &v), Err(Rejection::Malformed));
    for t in [req.valid_from - 1, req.valid_until + 1] {
        assert_eq!(
            verify(m, &req, &p.encode(), &Verifier { now: &|| t, ..v }),
            Err(Rejection::Window)
        );
    }
    let time = Cell::new(req.valid_from);
    let advance = || time.replace(req.valid_until + 1);
    assert_eq!(
        verify(m, &req, &p.encode(), &Verifier { now: &advance, ..v }),
        Err(Rejection::Window)
    );
    let ticks = Cell::new(0);
    let during_store = || {
        ticks.set(ticks.get() + 1);
        if ticks.get() < 3 {
            req.valid_from
        } else {
            req.valid_until + 1
        }
    };
    let slow = Store::default();
    assert_eq!(
        verify(
            m,
            &req,
            &p.encode(),
            &Verifier {
                now: &during_store,
                ..verifier(&slow)
            }
        ),
        Err(Rejection::Window)
    );
    let mut bad = req.clone();
    bad.methods[0].verification_key.push(9);
    let mut updated = p.clone();
    updated.request_digest = bad.digest().unwrap();
    assert_eq!(verify(m, &bad, &updated.encode(), &v), Err(Rejection::Pin));
    bad.methods[0] = req.methods[0].clone();
    bad.methods[0].parameters.insert("extra", "x".into());
    updated.request_digest = bad.digest().unwrap();
    assert_eq!(verify(m, &bad, &updated.encode(), &v), Err(Rejection::Pin));
    let mut bad = req.clone();
    bad.modes = vec![Mode::Hidden];
    updated.request_digest = bad.digest().unwrap();
    assert_eq!(verify(m, &bad, &updated.encode(), &v), Err(Rejection::Mode));
    let mut bad = req.clone();
    bad.required_checks.push("holderBinding".into());
    assert_eq!(
        verify(m, &bad, &p.encode(), &v),
        Err(Rejection::UnsupportedChecks)
    );
    struct Unavailable;
    impl ChallengeStore for Unavailable {
        fn consume(&self, _: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
            Err(ChallengeStoreError::new("store unavailable"))
        }
    }
    assert_eq!(
        verify(
            m,
            &req,
            &p.encode(),
            &Verifier {
                challenges: &Unavailable,
                ..v
            }
        ),
        Err(Rejection::Store)
    );
    assert_eq!(verify(m, &req, &p.encode(), &v), Ok(p));
}

#[test]
fn the_validity_window_includes_both_ends() {
    let (wallet, keys) = bank();
    let req = request(POSITIVE, &keys, &[&FullDisclosure]);
    for (at, inside) in [
        (req.valid_from - 1, false),
        (req.valid_from, true),
        (req.valid_until, true),
        (req.valid_until + 1, false),
    ] {
        let clock = || at;
        let options = Options {
            now: &clock,
            salt: None,
        };
        let p = prove(&FullDisclosure, &req, &wallet, &options);
        assert_eq!(p.is_ok(), inside);
        let p = p.or_else(|refused| {
            assert_eq!(refused, Rejection::Window);
            prove(&FullDisclosure, &req, &wallet, &scenario::options())
        });
        let checked = verify(
            &FullDisclosure,
            &req,
            &p.unwrap().encode(),
            &Verifier {
                now: &clock,
                ..verifier(&Store::default())
            },
        );
        assert_eq!(checked.is_ok(), inside);
        if !inside {
            assert_eq!(checked, Err(Rejection::Window));
        }
    }
    let mut instant = req.clone();
    instant.valid_until = instant.valid_from;
    assert_eq!(instant.digest(), Err(Rejection::InvalidRequest));
}

#[test]
fn an_agreed_commitment_takes_only_exact_offers() {
    let (wallet, keys) = bank();
    let agreed = Options {
        salt: Some([5; 32]),
        ..options()
    };
    let mut exact = request(POSITIVE, &keys, &[&FullDisclosureBbs]);
    exact.commitment = Some(
        prove(&FullDisclosureBbs, &exact, &wallet, &agreed)
            .unwrap()
            .commitment,
    );
    // The BBS presentation header binds the request, so prove it again.
    let p = prove(&FullDisclosureBbs, &exact, &wallet, &agreed).unwrap();
    let store = Store::default();
    assert_eq!(
        verify(&FullDisclosureBbs, &exact, &p.encode(), &verifier(&store)),
        Ok(p)
    );
    let replay = ZkVm::development().with_suite(VmSuite::EcdsaSd2023);
    for method in [
        &SelectiveDisclosure as &dyn ProofMethod,
        &SelectiveDisclosureBbs,
        &FullDisclosureEcdsaSd,
        &replay,
        &ZkRdf,
        &ZkRdfAskV3,
        &ZkRdfMatches,
    ] {
        let mut req = request(POSITIVE, &keys, &[method]);
        req.digest().unwrap();
        req.commitment = exact.commitment;
        assert_eq!(
            prove(method, &req, &wallet, &agreed),
            Err(Rejection::InvalidRequest)
        );
        // An exact offer beside it does not admit the request.
        req.methods.push(FullDisclosureEcdsa.declaration());
        assert_eq!(
            prove(method, &req, &wallet, &agreed).unwrap_err(),
            Rejection::InvalidRequest
        );
    }
}

const SELECT: &str =
    "SELECT ?s WHERE { ?s <https://bank.example/vocab#amount> ?amount FILTER(?amount > 1300) }";

#[test]
fn zkrdf_hidden_date_join_binds_the_view_and_contained_ask() {
    let (mut wallet, mut keys) = bank();
    let calendar = sparq_zkrdf::bbs::SecretKey::generate();
    keys.push(IssuerKey {
        issuer: "urn:calendar".into(),
        verification_method: "urn:calendar:key".into(),
        key: Key::Bbs(calendar.public_key()),
    });
    let dates = r#"
        <urn:event> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
        <urn:event> <https://www.w3.org/2018/credentials#issuer> <urn:calendar> .
        <urn:payment:2026-07> <urn:on> "2026-07-05"^^<http://www.w3.org/2001/XMLSchema#date> .
        <urn:payment:2026-07> <urn:on> "2026-07-06"^^<http://www.w3.org/2001/XMLSchema#date> .
    "#;
    wallet
        .zkrdf
        .push(sparq_zkrdf::issue(&calendar, dates).unwrap());
    let query = r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        ASK WHERE {
            ?p <https://bank.example/vocab#amount> ?amount ; <urn:on> ?day .
            FILTER (?day >= "2026-07-05"^^xsd:date && ?day < "2026-07-07"^^xsd:date)
        }"#;
    let mut req = request(query, &keys, &[&ZkRdf]);
    let p = prove(&ZkRdf, &req, &wallet, &options()).unwrap();
    assert_eq!(p.result, Answer::Ask(true));
    assert_eq!(p.result_kind, ResultKind::Contained);
    let proof = String::from_utf8(proof_bytes(&p)).unwrap();
    assert!(!proof.contains("urn:payment:2026-07"));
    assert!(!proof.contains("2026-07-05"));
    req.keys.reverse();
    let store = Store::default();
    let v = verifier(&store);
    let check = |bad: &AnswerPresentation, expected| {
        assert_eq!(verify(&ZkRdf, &req, &bad.encode(), &v), Err(expected));
    };
    let mut bad = p.clone();
    bad.commitment[0] ^= 1;
    check(&bad, Rejection::Commitment);
    let mut bad = p.clone();
    bad.audience.push('!');
    check(&bad, Rejection::Audience);
    let mut bad = p.clone();
    bad.result = Answer::Ask(false);
    check(&bad, Rejection::RequiresCompleteDataset);
    let mut bad = p.clone();
    edit_proof(&mut bad, |proof| {
        let sig = &mut proof["signatures"][0];
        sig["e"] = sig["r1"].clone();
    });
    check(&bad, Rejection::InvalidProof);
    let mut bad = p.clone();
    edit_proof(&mut bad, |proof| {
        proof["ranges"][0][1].as_array_mut().unwrap().swap(0, 1);
    });
    check(&bad, Rejection::InvalidProof);
    assert_eq!(verify(&ZkRdf, &req, &p.encode(), &v), Ok(p));
}

#[test]
fn zkrdf_refuses_empty_results_absence_and_unsupported_patterns() {
    use sparq_zkrdf::Error;
    let (wallet, keys) = bank();
    for (query, reason) in [
        (
            "SELECT ?x { ?x <urn:missing> ?y }",
            Rejection::RequiresCompleteDataset,
        ),
        (
            "ASK { ?s ?p ?o MINUS { ?s <urn:p> ?x } }",
            Rejection::RequiresCompleteDataset,
        ),
        (
            "ASK { ?s ?p ?o FILTER NOT EXISTS { ?s <urn:p> ?x } }",
            Rejection::RequiresCompleteDataset,
        ),
        ("ASK { GRAPH ?g { ?s ?p ?o } }", Rejection::UnsupportedQuery),
        (
            "ASK { ?s ?p ?o FILTER (?o > 1.5) }",
            Rejection::ZkRdf(Error::UnsupportedComparison),
        ),
    ] {
        let req = request(query, &keys, &[&ZkRdf]);
        assert_eq!(
            prove(&ZkRdf, &req, &wallet, &options()),
            Err(reason),
            "{query}"
        );
    }
}

#[test]
fn the_mode_says_who_checks_the_issuer_signatures() {
    let development = ZkVm::development();
    let replay_bbs = ZkVm::development().with_suite(VmSuite::Bbs2023);
    let public_bbs = DisclosedReevaluation.with_suite(VmSuite::Bbs2023);
    let revealed: [&dyn ProofMethod; 9] = [
        &FullDisclosure,
        &FullDisclosureMlDsa44,
        &FullDisclosureEcdsa,
        &FullDisclosureVcJwt,
        &FullDisclosureEcdsaSd,
        &FullDisclosureMerkle,
        &SelectiveDisclosure,
        &DisclosedReevaluation,
        &development,
    ];
    let hidden: [&dyn ProofMethod; 8] = [
        &FullDisclosureBbs,
        &SelectiveDisclosureBbs,
        &replay_bbs,
        &public_bbs,
        &ZkRdf,
        &ZkRdfAskV3,
        &ZkRdfMatches,
        &ZkRdfTypedMatches,
    ];
    for (methods, mode) in [(&revealed[..], Mode::Revealed), (&hidden, Mode::Hidden)] {
        for method in methods {
            let declaration = method.declaration();
            assert_eq!(declaration.mode, mode, "{}", declaration.iri);
        }
    }
    assert!(serde_json::from_str::<Mode>(r#""disclosed""#).is_err());
}

#[test]
fn zkrdf_checks_issuer_method_and_entire_offer_before_consumption() {
    let (wallet, keys) = bank();
    let query = "ASK { ?payment <https://bank.example/vocab#amount> ?n }";
    let req = request(
        query,
        &keys,
        &[&FullDisclosure, &SelectiveDisclosure, &ZkRdf],
    );
    let p = prove(&ZkRdf, &req, &wallet, &options()).unwrap();
    assert_eq!(p.method, "urn:sparq:vcq:method:zkrdf:v1");
    assert_eq!(p.mode, Mode::Hidden);
    assert_eq!(ZkRdf.declaration().suite, "zkrdf-bbs-sha256-v1");
    let store = Store::default();
    let v = verifier(&store);
    let mut other = req.clone();
    other.keys.retain(|k| !matches!(k.key, Key::Bbs(_)));
    assert_eq!(
        prove(&ZkRdf, &other, &wallet, &options()),
        Err(Rejection::Issuer)
    );
    let mut other = req.clone();
    let pk = other
        .keys
        .iter_mut()
        .find_map(|k| match &mut k.key {
            Key::Bbs(pk) => Some(pk),
            _ => None,
        })
        .unwrap();
    // Check interoperability independently of the adapter's request conversion.
    let native = sparq_zkrdf::QueryRequest {
        profile: sparq_zkrdf::Profile::Ask,
        query: query.into(),
        trusted_issuers: vec![sparq_zkrdf::IssuerKey {
            issuer: ISSUER.into(),
            verification_method: "urn:bank:bbs".into(),
            key: *pk,
        }],
        domain: AUDIENCE.into(),
        challenge: req.digest().unwrap(),
        max_result_size: req.max_result_size as usize,
        max_presentation_bytes: req.max_presentation_bytes as usize,
    };
    let evidence = sparq_zkrdf::Presentation::decode(&native, &proof_bytes(&p)).unwrap();
    sparq_zkrdf::verify(&native, &evidence).unwrap();
    assert_eq!(p.commitment, evidence.input_commitment);

    *pk = sparq_zkrdf::bbs::SecretKey::generate().public_key();
    assert_eq!(
        verify(&ZkRdf, &other, &p.encode(), &v),
        Err(Rejection::RequestDigest)
    );
    assert_eq!(
        prove(&ZkRdf, &other, &wallet, &options()),
        Err(Rejection::Issuer)
    );

    let mut other = req.clone();
    other.methods.retain(|m| m.iri == p.method);
    let mut rebound = p.clone();
    rebound.request_digest = other.digest().unwrap();
    assert_eq!(
        verify(&ZkRdf, &other, &rebound.encode(), &v),
        Err(Rejection::InvalidProof)
    );
    other.methods[0].verification_key.push(1);
    rebound.request_digest = other.digest().unwrap();
    assert_eq!(
        verify(&ZkRdf, &other, &rebound.encode(), &v),
        Err(Rejection::Pin)
    );

    assert_eq!(
        verify(&FullDisclosure, &req, &p.encode(), &v),
        Err(Rejection::Method)
    );
    let full = prove(&FullDisclosure, &req, &wallet, &options()).unwrap();
    let mut swapped = p.clone();
    swapped.proof.clone_from(&full.proof);
    assert_eq!(
        verify(&ZkRdf, &req, &swapped.encode(), &v),
        Err(Rejection::InvalidProof)
    );
    assert_eq!(verify(&ZkRdf, &req, &p.encode(), &v), Ok(p));
    assert_eq!(
        verify(&FullDisclosure, &req, &full.encode(), &v),
        Err(Rejection::Replay)
    );
}

#[test]
fn disclosed_credentials_require_issuer_signature_and_matching_result() {
    let (wallet, keys) = bank();
    let (_, other) = bank();
    for method in [
        FullDisclosure,
        FullDisclosureEcdsa,
        FullDisclosureMlDsa44,
        SelectiveDisclosure,
        SelectiveDisclosureBbs,
    ] {
        let query = if method.declaration().result_kind == ResultKind::Exact {
            SELECT
        } else {
            POSITIVE
        };
        let req = request(query, &keys, &[&method]);
        let p = prove(&method, &req, &wallet, &options()).unwrap();
        let store = Store::default();
        let v = verifier(&store);
        let check = |bad: &AnswerPresentation, expected| {
            assert_eq!(verify(&method, &req, &bad.encode(), &v), Err(expected));
        };
        let mut bad = p.clone();
        edit_proof(&mut bad, |proof| {
            let doc = &mut proof["dataset"]["credentials"][0]["document"];
            let text = doc.as_str().unwrap();
            assert!(text.contains("1310"));
            assert_eq!(
                text.contains("completeFor"),
                method.declaration().disclosure == Disclosure::Credentials
            );
            *doc = serde_json::json!(text.replace("1310", "1311"));
        });
        check(&bad, Rejection::Credential);
        let mut bad = p.clone();
        edit_proof(&mut bad, |proof| {
            let sig = &mut proof["dataset"]["credentials"][0]["signature"];
            let i = sig.as_array().unwrap().len() - 1;
            sig[i] = serde_json::json!(sig[i].as_u64().unwrap() ^ 1);
        });
        check(&bad, Rejection::Credential);
        let mut bad = p.clone();
        bad.commitment[0] ^= 1;
        check(&bad, Rejection::Commitment);
        if let Answer::Select { .. } = &p.result {
            let mut bad = p.clone();
            let Answer::Select { rows, .. } = &mut bad.result else {
                panic!()
            };
            rows[0][0] = Some("not a term".into());
            check(&bad, Rejection::ResultForm);
            let mut bad = p.clone();
            let Answer::Select { rows, .. } = &mut bad.result else {
                panic!()
            };
            rows[0][0] = Some("<urn:other>".into());
            check(&bad, Rejection::ResultMismatch);
            let mut bad = p.clone();
            let Answer::Select { rows, .. } = &mut bad.result else {
                panic!()
            };
            rows.push(rows[0].clone());
            rows.push(rows[0].clone());
            check(&bad, Rejection::ResultSize);
        } else {
            let mut bad = p.clone();
            bad.result = Answer::Ask(false);
            check(&bad, Rejection::RequiresCompleteDataset);
        }
        let mut wrong = req.clone();
        wrong.keys = other.clone();
        let mut bad = p.clone();
        bad.request_digest = wrong.digest().unwrap();
        let digest = bad.request_digest;
        edit_proof(&mut bad, |proof| {
            proof["request_digest"] = serde_json::json!(digest)
        });
        assert_eq!(
            verify(&method, &wrong, &bad.encode(), &v),
            Err(Rejection::Credential)
        );
        assert_eq!(verify(&method, &req, &p.encode(), &v), Ok(p.clone()));
        check(&p, Rejection::Replay);
    }
}

#[test]
fn cross_method_replay_and_request_binding() {
    let (wallet, keys) = bank();
    let vm = ZkVm::development();
    let req = request(
        POSITIVE,
        &keys,
        &[&FullDisclosure, &SelectiveDisclosure, &vm],
    );
    let a = prove(&FullDisclosure, &req, &wallet, &options()).unwrap();
    let b = prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
    let c = prove(&vm, &req, &wallet, &options()).unwrap();
    let store = Store::default();
    let v = verifier(&store);
    let mut reordered = req.clone();
    reordered.keys.reverse();
    reordered.methods.reverse();
    assert_eq!(req.digest(), reordered.digest());
    for mutate in [
        (|r: &mut Request| r.query.push(' ')) as fn(&mut Request),
        |r| r.challenge[0] ^= 1,
        |r| r.audience.push('!'),
        |r| r.valid_from -= 1,
        |r| r.valid_until += 1,
        |r| r.max_result_size += 1,
        |r| r.max_presentation_bytes += 1,
        |r| {
            r.modes.pop();
        },
        |r| r.keys[0].issuer.push('x'),
        |r| r.keys[0].verification_method.push('x'),
        |r| r.methods[1].verification_key.push(1),
        |r| r.methods[1].result_kind = ResultKind::Exact,
        |r| {
            r.methods.retain(|m| m.result_kind == ResultKind::Exact);
            r.commitment = Some([1; 32]);
        },
    ] {
        let mut other = req.clone();
        mutate(&mut other);
        assert_eq!(
            verify(&FullDisclosure, &other, &a.encode(), &v),
            Err(Rejection::RequestDigest)
        );
    }
    verify(&FullDisclosure, &reordered, &a.encode(), &v).unwrap();
    assert_eq!(
        verify(&SelectiveDisclosure, &req, &b.encode(), &v),
        Err(Rejection::Replay)
    );
    assert_eq!(verify(&vm, &req, &c.encode(), &v), Err(Rejection::Replay));
}

#[test]
fn absence_is_never_inferred_from_an_omission() {
    let (wallet, keys) = bank();
    for q in [
        "ASK { FILTER NOT EXISTS { ?s <urn:p> ?x } }",
        "ASK { ?s ?p ?o MINUS { ?s <urn:p> ?x } }",
        "ASK { ?s ?p ?o OPTIONAL { ?s <urn:p> ?x } }",
        "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }",
        "SELECT ?s WHERE { ?s <urn:missing> ?o }",
    ] {
        let req = request(q, &keys, &[&SelectiveDisclosure]);
        assert_eq!(
            prove(&SelectiveDisclosure, &req, &wallet, &options()),
            Err(Rejection::RequiresCompleteDataset),
            "{q}"
        );
    }
    let mut req = request(POSITIVE, &keys, &[&SelectiveDisclosure]);
    let mut p = prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
    p.result = Answer::Ask(false);
    assert_eq!(
        verify(
            &SelectiveDisclosure,
            &req,
            &p.encode(),
            &verifier(&Store::default())
        ),
        Err(Rejection::RequiresCompleteDataset)
    );
    req.query = "ASK { SERVICE <https://example.org/> { ?s ?p ?o } }".into();
    assert_eq!(
        prove(&SelectiveDisclosure, &req, &wallet, &options()),
        Err(Rejection::UnsupportedQuery)
    );
}

fn credential(doc: &str, key: &sparq_vc::SigningKey, method: &str) -> SignedCredential {
    let triples = oxttl::NTriplesParser::new()
        .for_slice(doc.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    sign_ed25519(&triples, method, key).unwrap()
}

#[test]
fn graph_scopes_merge_and_verified_issuer_join() {
    let mut wallet = Wallet::default();
    let mut keys = vec![];
    for i in 0..2 {
        let key = sparq_vc::SigningKey::generate();
        let issuer = format!("did:web:bank{i}.example");
        let vm = format!("{issuer}#assertion");
        let doc = format!(
            r#"_:vc <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
_:vc <https://www.w3.org/2018/credentials#issuer> <{issuer}> .
_:vc <https://www.w3.org/2018/credentials#credentialSubject> _:x .
_:x <urn:record> <urn:item{i}> .
<urn:common> <urn:flag> "same" .
"#
        );
        keys.push(IssuerKey {
            issuer,
            verification_method: vm.clone(),
            key: Key::Ed25519(key.verifying_key().to_bytes()),
        });
        wallet.ed25519.push(credential(&doc, &key, &vm));
    }
    // The zkVM relation, which re-evaluation shares, builds the same dataset
    // shape as full disclosure.
    let vm = ZkVm::development();
    let methods: [&dyn ProofMethod; 3] = [&FullDisclosure, &vm, &DisclosedReevaluation];
    for method in methods {
        let eval = |q: &str| {
            let req = request(q, &keys, &[method]);
            let p = prove(method, &req, &wallet, &options()).unwrap();
            verify(method, &req, &p.encode(), &verifier(&Store::default()))
                .unwrap()
                .result
        };
        let join = "PREFIX vcq: <https://w3id.org/sparq/vcq#> ASK {
        GRAPH ?g { ?s <urn:record> <urn:item0> }
        GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer <did:web:bank0.example> } }";
        assert_eq!(eval(join), Answer::Ask(true));
        assert_eq!(eval(&join.replace("bank0", "bank1")), Answer::Ask(false));
        assert_eq!(
            eval("ASK { ?s <urn:record> <urn:item0>, <urn:item1> }"),
            Answer::Ask(false)
        );
        assert_eq!(
            eval("ASK { ?g <https://w3id.org/sparq/vcq#verifiedIssuer> ?i }"),
            Answer::Ask(false)
        );
        let Answer::Select { rows, .. } =
            eval("SELECT ?g WHERE { GRAPH ?g { <urn:common> <urn:flag> ?flag } }")
        else {
            panic!()
        };
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0], rows[1]);
        assert!(
            rows.iter()
                .all(|r| r[0].as_ref().unwrap().starts_with("_:"))
        );
        let Answer::Select { rows, .. } =
            eval("SELECT ?flag WHERE { <urn:common> <urn:flag> ?flag }")
        else {
            panic!()
        };
        assert_eq!(rows.len(), 1);
    }
}

#[test]
fn full_disclosure_numbers_graphs_in_result_order_after_authentication() {
    use sparq_proved_evaluator_model::authenticated_rdf as auth;
    let key = sparq_vc::SigningKey::generate();
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:key".into(),
        key: Key::Ed25519(key.verifying_key().to_bytes()),
    }];
    // Appendix A escapes this character, so another text has another hash.
    for trial in 0..8 {
        let mut documents = [0, 1].map(|i| {
            let doc = format!("{DOCUMENT}<urn:s> <urn:v> \"{trial}{i}\u{fffe}\" .\n");
            let quads: Vec<_> = oxttl::NTriplesParser::new()
                .for_slice(doc.as_bytes())
                .map(|t| t.unwrap().in_graph(oxrdf::GraphName::DefaultGraph))
                .collect();
            let text =
                sparq_canon::canonicalize_quads_appendix_a_with::<sha2::Sha256>(&quads, None);
            let hash = <sha2::Sha256 as sha2::Digest>::digest(text.unwrap());
            (hash, format!("\"{trial}{i}\\uFFFE\""), doc)
        });
        documents.sort();
        let wallet = Wallet {
            ed25519: documents
                .iter()
                .rev()
                .map(|(_, _, doc)| credential(doc, &key, "urn:key"))
                .collect(),
            ..Default::default()
        };
        let req = request(
            "SELECT ?v ?g WHERE { GRAPH ?g { <urn:s> <urn:v> ?v } }",
            &keys,
            &[&FullDisclosure],
        );
        // Check the commitment order on the authenticated documents. The
        // public graph labels no longer expose those internal positions.
        let data = auth::PrivateCredentials {
            credentials: wallet.ed25519.clone(),
            salt: [7; 32],
        };
        let (commitment, graphs) = auth::disclosed_documents(
            &data,
            &req.issuer_policy(VmSuite::EddsaRdfc2022),
            &req.digest().unwrap(),
        )
        .unwrap();
        let values: Vec<_> = graphs
            .iter()
            .flatten()
            .filter(|q| q.predicate.as_str() == "urn:v")
            .map(|q| q.object.to_string())
            .collect();
        assert_eq!(
            values,
            documents.each_ref().map(|(_, value, _)| value.clone())
        );
        let options = Options {
            salt: Some(data.salt),
            ..options()
        };
        let p = prove(&FullDisclosure, &req, &wallet, &options).unwrap();
        assert_eq!(p.commitment, commitment);
        let Answer::Select { rows, .. } = p.result else {
            panic!("SELECT expected")
        };
        let expected = [0, 1].map(|i| {
            [
                Some(format!("\"{trial}{i}\\uFFFE\"")),
                Some(format!("_:b{i}")),
            ]
        });
        assert_eq!(rows, expected, "{trial}");
    }
}

#[test]
fn an_ill_typed_literal_has_no_effective_boolean_value() {
    const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
    let key = sparq_vc::SigningKey::generate();
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:key".into(),
        key: Key::Ed25519(key.verifying_key().to_bytes()),
    }];
    let document = format!(
        "{DOCUMENT}<urn:a> <urn:flag> \"abc\"^^<{XSD}boolean> .\n\
         <urn:b> <urn:flag> \"x\"^^<{XSD}integer> .\n"
    );
    let wallet = Wallet {
        ed25519: vec![credential(&document, &key, "urn:key")],
        ..Default::default()
    };
    let vm = ZkVm::development();
    let methods: [&dyn ProofMethod; 3] = [&FullDisclosure, &vm, &DisclosedReevaluation];
    for method in methods {
        for (filter, expected) in [("!?x", 0), ("?x", 0), ("?x || true", 2)] {
            let query = format!("SELECT ?s WHERE {{ ?s <urn:flag> ?x FILTER({filter}) }}");
            let req = request(&query, &keys, &[method]);
            let p = prove(method, &req, &wallet, &options()).unwrap();
            let p = verify(method, &req, &p.encode(), &verifier(&Store::default())).unwrap();
            let Answer::Select { rows, .. } = p.result else {
                panic!("SELECT expected")
            };
            assert_eq!(
                rows.len(),
                expected,
                "{} {filter}",
                method.declaration().iri
            );
        }
    }
    // Selective methods answer only a true ASK.
    let (wallet, keys) = bank();
    let methods: [&dyn ProofMethod; 2] = [&SelectiveDisclosure, &SelectiveDisclosureBbs];
    for method in methods {
        let run = |filter: &str| {
            let query = format!("ASK {{ ?s ?p ?o FILTER({filter}) }}");
            prove(
                method,
                &request(&query, &keys, &[method]),
                &wallet,
                &options(),
            )
            .map(|p| p.result)
        };
        let ill_typed = format!("\"abc\"^^<{XSD}boolean>");
        assert_eq!(
            run(&format!("!{ill_typed}")),
            Err(Rejection::RequiresCompleteDataset)
        );
        assert_eq!(run(&format!("{ill_typed} || true")), Ok(Answer::Ask(true)));
    }
}

#[test]
fn every_method_refuses_another_sparql_version_and_minus_inside_exists() {
    let (wallet, keys) = bank();
    let vm = ZkVm::development();
    let mut methods = DISCLOSURE_METHODS.to_vec();
    methods.extend([&vm as &dyn ProofMethod, &DisclosedReevaluation]);
    for method in methods {
        let run = |query: &str| {
            prove(
                method,
                &request(query, &keys, &[method]),
                &wallet,
                &options(),
            )
            .map(|p| p.result)
        };
        let positive = POSITIVE.replace("ASK", "VERSION \"1.2\" ASK");
        assert_eq!(
            run(&positive),
            Ok(Answer::Ask(true)),
            "{}",
            method.declaration().iri
        );
        assert_eq!(
            run(&positive.replace("1.2", "1.1")),
            Err(Rejection::UnsupportedQuery),
            "{}",
            method.declaration().iri
        );
        for exists in ["EXISTS", "NOT EXISTS"] {
            let query = format!(
                "ASK {{ ?s ?p ?o FILTER {exists} {{ ?s ?p ?x MINUS {{ ?s <urn:q> ?z }} }} }}"
            );
            assert_eq!(
                run(&query),
                Err(Rejection::UnsupportedQuery),
                "{} {exists}",
                method.declaration().iri
            );
        }
    }
    // Graph names are blank nodes, which the relation keeps out of EXISTS.
    let vm = ZkVm::development();
    let query = "ASK { GRAPH ?g { ?s ?p ?o } FILTER NOT EXISTS { ?s <urn:absent> ?z } }";
    let req = request(query, &keys, &[&vm]);
    assert_eq!(
        prove(&vm, &req, &wallet, &options()),
        Err(Rejection::UnsupportedQuery)
    );
    // MINUS outside EXISTS and EXISTS without MINUS stay available. Full
    // disclosure evaluates EXISTS beside GRAPH, also when it reads the name.
    let named = "ASK { GRAPH ?g { ?s ?p ?o } FILTER EXISTS { GRAPH ?g { ?s ?p ?o } } }";
    for query in [
        query,
        named,
        "ASK { ?s ?p ?o MINUS { ?s <urn:absent> ?z } }",
        "ASK { ?s ?p ?o FILTER NOT EXISTS { ?s <urn:absent> ?z } }",
    ] {
        let req = request(query, &keys, &[&FullDisclosure]);
        let p = prove(&FullDisclosure, &req, &wallet, &options()).unwrap();
        assert_eq!(p.result, Answer::Ask(true), "{query}");
    }
}

#[test]
fn full_disclosure_rows_follow_the_canonical_order() {
    let key = sparq_vc::SigningKey::generate();
    let method = "urn:key";
    let doc = r#"<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:vc> <https://www.w3.org/2018/credentials#issuer> <https://bank.example/> .
<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .
<urn:s> <urn:p> "b" .
<urn:s> <urn:p> "a" .
<urn:s> <urn:p> <urn:z> .
<urn:s> <urn:p> <urn:y> .
<urn:s> <urn:p> _:blank .
<urn:s> <urn:q> "q" .
"#;
    let wallet = Wallet {
        ed25519: vec![credential(doc, &key, method)],
        ..Default::default()
    };
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: method.into(),
        key: Key::Ed25519(key.verifying_key().to_bytes()),
    }];
    let mut req = request(
        "SELECT ?o ?q WHERE { { ?s <urn:p> ?o } UNION { ?s <urn:q> ?q } }",
        &keys,
        &[&FullDisclosure],
    );
    req.max_result_size = 6;
    let p = prove(&FullDisclosure, &req, &wallet, &options()).unwrap();
    let Answer::Select { rows, .. } = &p.result else {
        panic!()
    };
    let cell = |row: usize| rows[row][0].as_deref();
    assert_eq!(rows[0], [None, Some("\"q\"".into())]);
    assert_eq!(cell(1), Some("_:b0"));
    assert_eq!(
        [cell(2), cell(3), cell(4), cell(5)],
        [
            Some("<urn:y>"),
            Some("<urn:z>"),
            Some("\"a\""),
            Some("\"b\"")
        ]
    );
    let store = Store::default();
    let mut reordered = p.clone();
    let Answer::Select { rows, .. } = &mut reordered.result else {
        panic!()
    };
    rows.swap(3, 4);
    assert_eq!(
        verify(
            &FullDisclosure,
            &req,
            &reordered.encode(),
            &verifier(&store)
        ),
        Err(Rejection::ResultForm)
    );
    assert_eq!(
        verify(&FullDisclosure, &req, &p.encode(), &verifier(&store)),
        Ok(p)
    );
}

#[test]
fn full_disclosure_requires_a_subject_on_the_credential_root() {
    let triples = |doc: &str| {
        oxttl::NTriplesParser::new()
            .for_slice(doc.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    const SUBJECT: &str = "<https://www.w3.org/2018/credentials#credentialSubject>";
    let edge = format!("<urn:record> {SUBJECT}");
    assert!(DOCUMENT.contains(&edge));
    let missing: String = DOCUMENT
        .lines()
        .filter(|line| !line.contains(SUBJECT))
        .map(|line| format!("{line}\n"))
        .collect();
    let ed = sparq_vc::SigningKey::generate();
    let bbs = sparq_zkrdf::bbs::SecretKey::generate();
    let sd_key = p256::ecdsa::SigningKey::generate();
    let point = sd_key.verifying_key().to_sec1_point(true);
    let key = |vm: &str, key| IssuerKey {
        issuer: ISSUER.into(),
        verification_method: vm.into(),
        key,
    };
    let keys = [
        key("urn:ed", Key::Ed25519(ed.verifying_key().to_bytes())),
        key("urn:bbs", Key::Bbs2023(bbs.public_key())),
        key("urn:sd", Key::P256(point.as_bytes().try_into().unwrap())),
    ];
    for (doc, stated) in [
        (DOCUMENT.to_owned(), true),
        (missing.clone(), false),
        // On another node than the root.
        (
            format!("{missing}<urn:account> {SUBJECT} <urn:x> .\n"),
            false,
        ),
    ] {
        let doc = triples(&doc);
        let wallet = Wallet {
            ed25519: vec![sign_ed25519(&doc, "urn:ed", &ed).unwrap()],
            bbs: vec![sd::issue_bbs(&doc, "urn:bbs", None, &bbs).unwrap()],
            selective: vec![sd::issue(&doc, "urn:sd", None, &sd_key).unwrap()],
            ..Default::default()
        };
        for (method, whole) in [
            (FullDisclosure, true),
            (FullDisclosureBbs, true),
            (FullDisclosureEcdsaSd, true),
            // These disclose a view, which can omit the subject.
            (SelectiveDisclosure, false),
            (SelectiveDisclosureBbs, false),
        ] {
            let req = request(POSITIVE, &keys, &[&method]);
            let answer = prove(&method, &req, &wallet, &options()).map(|p| p.result);
            assert_eq!(
                answer,
                if stated || !whole {
                    Ok(Answer::Ask(true))
                } else {
                    Err(Rejection::Credential)
                },
                "{}",
                method.declaration().suite
            );
        }
    }
}

#[test]
fn reserved_assertions_and_issuer_substitution_are_refused_even_when_signed() {
    let key = sparq_vc::SigningKey::generate();
    let method = "urn:key";
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: method.into(),
        key: Key::Ed25519(key.verifying_key().to_bytes()),
    }];
    let req = request(POSITIVE, &keys, &[&FullDisclosure]);
    let doc = "<urn:c> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:c> <https://www.w3.org/2018/credentials#issuer> <https://bank.example/> .\n<urn:c> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .\n";
    let vm = ZkVm::development();
    for invalid in [
        doc.replace("bank.example/", "bank.example"),
        format!("{doc}<urn:c> <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:forged> .\n"),
    ] {
        let wallet = Wallet {
            ed25519: vec![credential(&invalid, &key, method)],
            ..Default::default()
        };
        assert_eq!(
            prove(&FullDisclosure, &req, &wallet, &options()),
            Err(Rejection::Credential)
        );
    }
    // The zkVM relation also requires a subject and keeps the reserved predicate out.
    let vm_req = request(POSITIVE, &keys, &[&vm]);
    let subject = "<urn:c> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .\n";
    for (document, admitted) in [
        (doc.to_string(), true),
        (doc.replace(subject, ""), false),
        (
            format!("{doc}<urn:c> <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:i> .\n"),
            false,
        ),
    ] {
        let wallet = Wallet {
            ed25519: vec![credential(&document, &key, method)],
            ..Default::default()
        };
        assert_eq!(prove(&vm, &vm_req, &wallet, &options()).is_ok(), admitted);
    }
}

#[test]
fn v5_binds_the_original_request_and_agreed_dataset() {
    let (wallet, keys) = bank();
    let vm = ZkVm::development();
    let mut req = request(SELECT, &keys, &[&FullDisclosure, &vm]);
    let mut opts = options();
    opts.salt = Some([3; 32]);
    req.commitment = Some(
        prove(&FullDisclosure, &req, &wallet, &opts)
            .unwrap()
            .commitment,
    );
    let p = prove(&vm, &req, &wallet, &opts).unwrap();
    let store = Store::default();
    let v = verifier(&store);
    let mut other = req.clone();
    other.methods[0].verification_key.push(1);
    let mut changed = p.clone();
    changed.request_digest = other.digest().unwrap();
    assert_eq!(
        verify(&vm, &other, &changed.encode(), &v),
        Err(Rejection::RequestDigest)
    );
    verify(&vm, &req, &p.encode(), &v).unwrap();
    let wrong = ZkVm::new([1; 8], "/no-such-answers-helper");
    let pinned = ZkVm::new(example_image(), "/no-such-answers-helper");
    let req = request(POSITIVE, &keys, &[&pinned]);
    assert_eq!(prove(&wrong, &req, &wallet, &opts), Err(Rejection::Pin));
    let graph = request("ASK { GRAPH ?g { ?s ?p ?o } }", &keys, &[&vm]);
    assert_eq!(
        prove(&vm, &graph, &wallet, &opts).unwrap().result,
        Answer::Ask(true)
    );
}

#[test]
fn issuer_graph_and_repeated_variables_do_not_select_unrelated_statements() {
    let (wallet, keys) = bank();
    let q = "PREFIX vcq: <https://w3id.org/sparq/vcq#> ASK {
        { GRAPH vcq:verifiedIssuers { ?g ?predicate ?issuer } }
        UNION { ?x ?p ?x } UNION { ?x ?x ?y } UNION { ?y ?x ?x }
    }";
    let req = request(q, &keys, &[&SelectiveDisclosure]);
    let mut p = prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
    edit_proof(&mut p, |proof| {
        let text = proof["dataset"]["credentials"][0]["document"]
            .as_str()
            .unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("VerifiableCredential>"));
        assert!(text.contains("#issuer>"));
    });
    verify(
        &SelectiveDisclosure,
        &req,
        &p.encode(),
        &verifier(&Store::default()),
    )
    .unwrap();
}

#[test]
#[ignore = "requires the pinned native Noir compiler, backend and CRS"]
fn native_ecdsa_lender() {
    let dir = tempfile::tempdir().unwrap();
    let crs = std::env::temp_dir().join("sparq_noir_query_crs");
    let compiler = compiler(dir.path(), &crs);
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};
    let signer = SigningKey::generate();
    let (wallet, keys) = bank_with_p256(&signer);
    for (q, expected) in [
        (Q1, Answer::Ask(false)),
        (POSITIVE, Answer::Ask(true)),
        (
            AMOUNTS,
            Answer::Select {
                variables: vec!["amount".into()],
                rows: vec![vec![Some(
                    "\"1310\"^^<http://www.w3.org/2001/XMLSchema#integer>".into(),
                )]],
            },
        ),
    ] {
        let circuit =
            Circuit::prepare_ecdsa(&compiler, q, BOUNDS, SignatureMode::Hidden, BYTES).unwrap();
        assert_eq!(circuit.declaration().suite, "ecdsa-rdfc-2019");
        let req = request(q, &keys, &[&circuit]);
        let p = prove(&circuit, &req, &wallet, &options()).unwrap();
        let frame: serde_json::Value = serde_json::from_slice(&proof_bytes(&p)).unwrap();
        assert_eq!(frame["signatures"], serde_json::json!([]));
        let store = Store::default();
        let v = verifier(&store);
        assert_eq!(p.result_kind, ResultKind::Exact);
        let mut contained = p.clone();
        contained.result_kind = ResultKind::Contained;
        assert_eq!(
            verify(&circuit, &req, &contained.encode(), &v),
            Err(Rejection::ResultForm)
        );
        let mut bad = p.clone();
        bad.commitment[0] ^= 1;
        assert!(verify(&circuit, &req, &bad.encode(), &v).is_err());
        assert_eq!(
            verify(&circuit, &req, &p.encode(), &v).unwrap().result,
            expected
        );
        assert_eq!(
            verify(&circuit, &req, &p.encode(), &v),
            Err(Rejection::Replay)
        );
    }

    let revealed =
        Circuit::prepare_ecdsa(&compiler, POSITIVE, BOUNDS, SignatureMode::Revealed, BYTES)
            .unwrap();
    let mut req = request(POSITIVE, &keys, &[&revealed]);
    req.modes = vec![Mode::Revealed];
    let p = prove(&revealed, &req, &wallet, &options()).unwrap();
    let store = Store::default();
    let mut bad = p.clone();
    edit_proof(&mut bad, |frame| {
        change_message(&mut frame["signatures"][0]);
    });
    assert!(verify(&revealed, &req, &bad.encode(), &verifier(&store)).is_err());

    // Sign a different statement under the same authorized method. The new
    // disclosure passes native verification independently of the proof.
    let original = &wallet.ecdsa[0];
    let other = original.document.replace("1310", "1311");
    assert_ne!(original.document, other);
    let data = sparq_zk_query::ecdsa::hash_data(&other, &original.proof_config);
    let signature: Signature = signer.sign(&data);
    let raw = signature.to_bytes();
    sparq_vc::ecdsa::verify_p256(signer.verifying_key(), &data, &raw).unwrap();
    let mut substituted = p.clone();
    edit_proof(&mut substituted, |frame| {
        let disclosure = &mut frame["signatures"][0];
        let point = signer.verifying_key().to_sec1_point(true);
        assert_eq!(
            disclosure["key"],
            format!("u{}", URL_SAFE_NO_PAD.encode(point))
        );
        assert_ne!(disclosure["message"], serde_json::json!(data.as_slice()));
        disclosure["message"] = serde_json::json!(data.as_slice());
        disclosure["signature"] = format!("u{}", URL_SAFE_NO_PAD.encode(raw)).into();
    });
    assert_eq!(
        verify(&revealed, &req, &substituted.encode(), &verifier(&store)),
        Err(Rejection::InvalidProof)
    );
    assert_eq!(
        verify(&revealed, &req, &p.encode(), &verifier(&store))
            .unwrap()
            .result,
        Answer::Ask(true)
    );
}

#[test]
fn p256_alumni_vector_authenticates_the_same_dataset_for_both_methods() {
    let multikey = "zDnaepBuvsQ8cpsWrVKw8fbpGpvPeNSjVPTWoq6cRqaYzBKVP";
    let key = bs58::decode(&multikey[1..]).into_vec().unwrap();
    let keys = [IssuerKey {
        issuer: "https://vc.example/issuers/5678".into(),
        verification_method: format!("did:key:{multikey}#{multikey}"),
        key: Key::P256Rdfc(key[2..].try_into().unwrap()),
    }];
    let mut wallet = Wallet {
        ecdsa: vec![SignedCredential {
            document: include_str!("../../../crates/sparq-zk/tests/fixtures/w3c-di-vectors/credential.nq").into(),
            proof_config: include_str!("../../../crates/sparq-zk/tests/fixtures/w3c-di-vectors/ecdsa-rdfc-2019.proof-config.nq").into(),
            signature: bs58::decode("aHXrr7AQdydBk3ahpCDpWbxfLokDqmCToYm2dyWvpcFVyWooC2he63w1f7UNQoAMKdhaRtcnaE2KTo5o5vTCcfw").into_vec().unwrap(),
        }],
        ..Wallet::default()
    };
    let vm = ZkVm::development().with_suite(VmSuite::EcdsaRdfc2019);
    let guest =
        ZkVm::new(example_image(), "/no-such-answers-helper").with_suite(VmSuite::EcdsaRdfc2019);
    let mut req = request(
        r#"ASK { ?s <https://schema.org/name> "Alumni Credential" }"#,
        &keys,
        &[&FullDisclosureEcdsa, &vm, &guest],
    );
    let mut opts = options();
    opts.salt = Some([7; 32]);
    let full = prove(&FullDisclosureEcdsa, &req, &wallet, &opts).unwrap();
    req.commitment = Some(full.commitment);
    for method in [&FullDisclosureEcdsa as &dyn ProofMethod, &vm] {
        let p = prove(method, &req, &wallet, &opts).unwrap();
        assert_eq!(p.suite, "ecdsa-rdfc-2019");
        assert_eq!(p.commitment, full.commitment);
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default()))
                .unwrap()
                .result,
            Answer::Ask(true)
        );
    }
    assert_eq!(guest.declaration().mode, Mode::Hidden);
    assert_eq!(
        prove(&guest, &req, &wallet, &opts),
        Err(Rejection::BackendUnavailable)
    );
    req.commitment = None;
    let invalid = |wallet: &Wallet, req: &Request| {
        for method in [&FullDisclosureEcdsa as &dyn ProofMethod, &vm, &guest] {
            assert_eq!(
                prove(method, req, wallet, &opts),
                Err(Rejection::Credential)
            );
        }
    };
    let original = wallet.ecdsa[0].clone();
    wallet.ecdsa[0].document = original.document.replace("School", "College");
    invalid(&wallet, &req);
    wallet.ecdsa[0] = original.clone();
    wallet.ecdsa[0].signature[0] ^= 1;
    invalid(&wallet, &req);
    wallet.ecdsa[0] = original.clone();
    wallet.ecdsa[0].proof_config = original
        .proof_config
        .replace("ecdsa-rdfc-2019", "eddsa-rdfc-2022");
    invalid(&wallet, &req);
    wallet.ecdsa[0] = original;
    let Key::P256Rdfc(pk) = &mut req.keys[0].key else {
        unreachable!()
    };
    pk[0] ^= 1;
    invalid(&wallet, &req);
}

#[test]
fn suite_is_bound_to_each_offer_and_issuer_key() {
    let (wallet, keys) = bank();
    let req = request(
        POSITIVE,
        &keys,
        &[&FullDisclosureEcdsa, &SelectiveDisclosureBbs],
    );
    let mut reordered = req.clone();
    reordered.keys.reverse();
    assert_eq!(req.digest().unwrap(), reordered.digest().unwrap());
    let mut swapped = req.clone();
    for issuer in &mut swapped.keys {
        issuer.key = match issuer.key {
            Key::P256(pk) => Key::P256Rdfc(pk),
            Key::P256Rdfc(pk) => Key::P256(pk),
            _ => continue,
        };
    }
    // The global suite set and each publicKeyMultibase are unchanged.
    assert_ne!(req.digest().unwrap(), swapped.digest().unwrap());
    let mut p = prove(&FullDisclosureEcdsa, &req, &wallet, &options()).unwrap();
    p.suite = sparq_vc::CRYPTOSUITE.into();
    let store = Store::default();
    let verifier = verifier(&store);
    assert_eq!(
        verify(&FullDisclosureEcdsa, &req, &p.encode(), &verifier),
        Err(Rejection::Method)
    );
    assert_eq!(
        verify(&FullDisclosure, &req, &p.encode(), &verifier),
        Err(Rejection::Method)
    );
    // Each method IRI has one offer, whichever suite a second one names.
    for second in [FullDisclosureEcdsa, FullDisclosure, SelectiveDisclosure] {
        let mut repeated = req.clone();
        repeated.methods.push(second.declaration());
        assert_eq!(repeated.digest(), Err(Rejection::InvalidRequest));
    }
    let mut unsupported = req.clone();
    unsupported.methods.retain(|m| m.suite != "bbs-2023");
    assert_eq!(
        prove(&SelectiveDisclosureBbs, &unsupported, &wallet, &options()),
        Err(Rejection::Method)
    );
}

#[test]
fn bbs_disclosure_binds_the_original_request_inside_the_proof() {
    let (wallet, keys) = bank();
    let mut req = request(POSITIVE, &keys, &[&SelectiveDisclosureBbs]);
    let mut p = prove(&SelectiveDisclosureBbs, &req, &wallet, &options()).unwrap();
    req.challenge[0] ^= 1;
    p.challenge = req.challenge;
    p.request_digest = req.digest().unwrap();
    let digest = p.request_digest;
    edit_proof(&mut p, |proof| {
        proof["request_digest"] = serde_json::json!(digest)
    });
    assert_eq!(
        verify(
            &SelectiveDisclosureBbs,
            &req,
            &p.encode(),
            &verifier(&Store::default())
        ),
        Err(Rejection::Credential)
    );
}

#[test]
fn both_p256_request_variants_require_valid_compressed_multikeys() {
    let (_, keys) = bank();
    let valid = request(
        POSITIVE,
        &keys,
        &[&FullDisclosureEcdsa, &SelectiveDisclosure],
    );
    valid.digest().unwrap();
    for rdfc in [false, true] {
        for tag in [5, 2] {
            let mut req = valid.clone();
            let pk = req
                .keys
                .iter_mut()
                .find_map(|issuer| match &mut issuer.key {
                    Key::P256Rdfc(pk) if rdfc => Some(pk),
                    Key::P256(pk) if !rdfc => Some(pk),
                    _ => None,
                })
                .unwrap();
            pk[0] = tag;
            if tag == 2 {
                pk[1..].fill(0xff);
            }
            assert_eq!(req.digest(), Err(Rejection::Issuer));
        }
    }
}

#[test]
fn mldsa44_disclosure_and_replay_share_the_issuer_policy() {
    let (mut wallet, keys) = bank();
    let vm = ZkVm::development().with_suite(VmSuite::Mldsa44Rdfc2024);
    let methods: [&dyn ProofMethod; 2] = [&FullDisclosureMlDsa44, &vm];
    let mut req = request(POSITIVE, &keys, &methods);
    let mut opts = options();
    opts.salt = Some([22; 32]);
    let full = prove(&FullDisclosureMlDsa44, &req, &wallet, &opts).unwrap();
    assert_eq!(full.suite, "mldsa44-rdfc-2024");
    req.commitment = Some(full.commitment);
    let mut wrong = req.clone();
    wrong.keys.retain(|k| !matches!(k.key, Key::MlDsa44(_)));
    let mut wrong_issuer = req.clone();
    wrong_issuer
        .keys
        .iter_mut()
        .find(|k| matches!(k.key, Key::MlDsa44(_)))
        .unwrap()
        .issuer = "urn:other".into();
    for method in methods {
        let p = prove(method, &req, &wallet, &opts).unwrap();
        assert_eq!(p.commitment, full.commitment);
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default()))
                .unwrap()
                .result,
            Answer::Ask(true)
        );
        for other in [&wrong, &wrong_issuer] {
            assert!(prove(method, other, &wallet, &opts).is_err());
        }
    }
    wallet.mldsa44[0].signature[999] ^= 1;
    for method in methods {
        assert_eq!(
            prove(method, &req, &wallet, &opts),
            Err(Rejection::Credential)
        );
    }
}

#[test]
fn selective_identity_follows_the_base_proof_across_views() {
    let signing = p256::ecdsa::SigningKey::generate();
    let keys = [IssuerKey {
        issuer: "urn:issuer".into(),
        verification_method: "urn:issuer:p256".into(),
        key: Key::P256(
            signing
                .verifying_key()
                .to_sec1_point(true)
                .as_bytes()
                .try_into()
                .unwrap(),
        ),
    }];
    let triples = oxttl::NTriplesParser::new()
        .for_slice(br#"
            <urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
            <urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .
            _:member <urn:role> <urn:editor> .
            _:member <urn:team> <urn:blue> .
        "#)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let issue = || sd::issue(&triples, "urn:issuer:p256", None, &signing).unwrap();
    let mut wallet = Wallet {
        selective: vec![issue(), issue()],
        ..Wallet::default()
    };
    let base = &wallet.selective[0];
    let small = base.derive(|t| t.predicate.as_str() == "urn:role").unwrap();
    let large = base.derive(|_| true).unwrap();
    assert_ne!(small.document, large.document);
    let queries = [
        "ASK { GRAPH ?g1 { ?x <urn:role> <urn:editor> }
               GRAPH ?g2 { ?y <urn:role> <urn:editor> } FILTER(?g1 != ?g2) }",
        "ASK { ?x <urn:role> <urn:editor> . ?y <urn:role> <urn:editor> FILTER(?x != ?y) }",
    ];
    for query in queries {
        let req = request(query, &keys, &[&SelectiveDisclosure]);
        // Independent issuances with identical visible triples have distinct keys.
        let p = prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
        let store = Store::default();
        let v = verifier(&store);
        for views in [[&small, &large], [&large, &small]] {
            let mut repeated = p.clone();
            edit_proof(&mut repeated, |proof| {
                proof["dataset"]["credentials"] = serde_json::json!(views);
            });
            assert_eq!(
                verify(&SelectiveDisclosure, &req, &repeated.encode(), &v),
                Err(Rejection::Credential)
            );
        }
        assert_eq!(verify(&SelectiveDisclosure, &req, &p.encode(), &v), Ok(p));
    }
    wallet.selective[1].proof_value = wallet.selective[0].proof_value.clone();
    for query in queries {
        let req = request(query, &keys, &[&SelectiveDisclosure]);
        assert_eq!(
            prove(&SelectiveDisclosure, &req, &wallet, &options()),
            Err(Rejection::Credential)
        );
    }
}

#[test]
fn disclosure_capacity_precedes_credential_parsing() {
    let (mut wallet, keys) = bank();
    let req = request(POSITIVE, &keys, &[&SelectiveDisclosure]);
    let mut p = prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
    edit_proof(&mut p, |proof| {
        proof["dataset"]["credentials"] = serde_json::json!([null, null, null, null, null]);
    });
    assert_eq!(
        verify(
            &SelectiveDisclosure,
            &req,
            &p.encode(),
            &verifier(&Store::default())
        ),
        Err(Rejection::Capacity)
    );
    edit_proof(&mut p, |proof| {
        let mut body = serde_json::json!({"document":"invalid", "proof_config":"", "signature":[]});
        let first = body.clone();
        body["document"] = serde_json::json!("<urn:s> <urn:p> <urn:o> .\n".repeat(129));
        proof["dataset"]["credentials"] = serde_json::json!([first, body]);
    });
    assert_eq!(
        verify(
            &SelectiveDisclosure,
            &req,
            &p.encode(),
            &verifier(&Store::default())
        ),
        Err(Rejection::Capacity)
    );
    wallet.selective = (0..5)
        .map(|_| sd::BaseCredential {
            document: vec![],
            verification_method: String::new(),
            created: None,
            proof_value: String::new(),
        })
        .collect();
    assert_eq!(
        prove(&SelectiveDisclosure, &req, &wallet, &options()),
        Err(Rejection::Capacity)
    );
}

#[test]
fn selective_disclosure_bounds_documents_and_proof_configurations() {
    let (mut wallet, keys) = bank();
    let req = request(POSITIVE, &keys, &[&SelectiveDisclosure]);
    let p = prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
    for (field, n) in [("document", 129), ("proof_config", 9)] {
        let mut oversized = p.clone();
        edit_proof(&mut oversized, |proof| {
            proof["dataset"]["credentials"][0][field] =
                serde_json::json!("<urn:s> <urn:p> <urn:o> .\n".repeat(n));
        });
        assert_eq!(
            verify(
                &SelectiveDisclosure,
                &req,
                &oversized.encode(),
                &verifier(&Store::default())
            ),
            Err(Rejection::Capacity)
        );
    }
    let doc = &mut wallet.selective[0].document;
    doc.resize(129, doc[0].clone());
    assert_eq!(
        prove(&SelectiveDisclosure, &req, &wallet, &options()),
        Err(Rejection::Capacity)
    );
}

#[test]
fn result_kind_is_pinned_and_returned_by_the_verifier() {
    let (wallet, keys) = bank();
    let replay = VM_SUITES.map(|suite| ZkVm::development().with_suite(suite));
    let methods = [
        (&FullDisclosure as &dyn ProofMethod, ResultKind::Exact),
        (&FullDisclosureEcdsa, ResultKind::Exact),
        (&FullDisclosureMlDsa44, ResultKind::Exact),
        (&SelectiveDisclosure, ResultKind::Contained),
        (&SelectiveDisclosureBbs, ResultKind::Contained),
        (&ZkRdf, ResultKind::Contained),
    ];
    for (method, expected) in methods.into_iter().chain(
        replay
            .iter()
            .map(|vm| (vm as &dyn ProofMethod, ResultKind::Exact)),
    ) {
        let req = request(POSITIVE, &keys, &[method]);
        let p = prove(method, &req, &wallet, &options()).unwrap();
        let store = Store::default();
        let v = verifier(&store);
        let mut wrong = p.clone();
        wrong.result_kind = match expected {
            ResultKind::Exact => ResultKind::Contained,
            ResultKind::Contained | ResultKind::AuthenticatedMatches => ResultKind::Exact,
        };
        assert_eq!(
            verify(method, &req, &wrong.encode(), &v),
            Err(Rejection::ResultForm)
        );
        let accepted = verify(method, &req, &p.encode(), &v).unwrap();
        assert_eq!(accepted.result_kind, expected);
        assert_eq!(accepted.result, Answer::Ask(true));
    }
}

#[test]
fn selective_methods_refuse_select_at_both_protocol_boundaries() {
    let (wallet, keys) = bank();
    for method in [
        &SelectiveDisclosure as &dyn ProofMethod,
        &SelectiveDisclosureBbs,
        &ZkRdf,
    ] {
        let mut req = request(POSITIVE, &keys, &[method]);
        let mut p = prove(method, &req, &wallet, &options()).unwrap();
        for query in [
            SELECT,
            "SELECT DISTINCT * { ?s ?p ?o }",
            "SELECT DISTINCT ?s { ?s ?p ?o } LIMIT 1",
            "ASK { ?s ?p ?o } LIMIT 1",
        ] {
            req.query = query.into();
            p.request_digest = req.digest().unwrap();
            assert_eq!(
                prove(method, &req, &wallet, &options()),
                Err(Rejection::RequiresCompleteDataset)
            );
            assert_eq!(
                verify(method, &req, &p.encode(), &verifier(&Store::default())),
                Err(Rejection::RequiresCompleteDataset)
            );
        }
        req.query = "ASK { { SELECT ?s { ?s ?p ?o } } }".into();
        assert_eq!(
            prove(method, &req, &wallet, &options()),
            Err(Rejection::UnsupportedQuery)
        );
    }
}

#[test]
fn selective_filters_require_a_binding_in_every_union_branch() {
    let (wallet, keys) = bank();
    let good = "ASK { { ?s ?p ?o } UNION { ?s ?p ?z } FILTER (?s = ?s) }";
    let bad = "ASK { { ?s ?p ?o } UNION { ?x ?p ?z } FILTER (?s = ?s) }";
    for method in [&SelectiveDisclosure, &SelectiveDisclosureBbs] {
        let mut req = request(good, &keys, &[method]);
        let mut p = prove(method, &req, &wallet, &options()).unwrap();
        req.query = bad.into();
        p.request_digest = req.digest().unwrap();
        assert_eq!(
            prove(method, &req, &wallet, &options()),
            Err(Rejection::UnsupportedQuery)
        );
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default())),
            Err(Rejection::UnsupportedQuery)
        );
    }
}

fn bbs_member(issuer: &str, method: &str) -> (sd::BaseCredential, IssuerKey) {
    let signing = sparq_zkrdf::bbs::SecretKey::generate();
    (
        bbs_credential(issuer, method, &signing, "editor"),
        IssuerKey {
            issuer: issuer.into(),
            verification_method: method.into(),
            key: Key::Bbs2023(signing.public_key()),
        },
    )
}

fn bbs_credential(
    issuer: &str,
    method: &str,
    signing: &sparq_zkrdf::bbs::SecretKey,
    role: &str,
) -> sd::BaseCredential {
    let doc = format!(
        "<{method}:credential> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
         <{method}:credential> <https://www.w3.org/2018/credentials#issuer> <{issuer}> .
         _:member <urn:role> <urn:{role}> .
         _:member <urn:team> <urn:blue> ."
    );
    let triples = oxttl::NTriplesParser::new()
        .for_slice(doc.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    sd::issue_bbs(&triples, method, None, signing).unwrap()
}

#[test]
fn bbs_holder_presents_one_credential_per_issuer_that_answers() {
    let method = &SelectiveDisclosureBbs;
    let (editor, key) = bbs_member("urn:issuer", "urn:key:1");
    let signing = sparq_zkrdf::bbs::SecretKey::generate();
    let admin = bbs_credential("urn:issuer", "urn:key:2", &signing, "admin");
    let keys = [
        key,
        IssuerKey {
            issuer: "urn:issuer".into(),
            verification_method: "urn:key:2".into(),
            key: Key::Bbs2023(signing.public_key()),
        },
    ];
    let wallet = Wallet {
        bbs: vec![editor, admin],
        ..Wallet::default()
    };
    // The holder's order puts one of the two first. Each query is answered
    // only by one of them, so one of the two needs the second choice.
    for role in ["editor", "admin"] {
        let req = request(
            &format!("ASK {{ ?x <urn:role> <urn:{role}> }}"),
            &keys,
            &[method],
        );
        let p = prove(method, &req, &wallet, &options()).unwrap();
        assert_eq!(p.result, Answer::Ask(true));
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default())),
            Ok(p)
        );
    }
    // Neither credential answers alone, and a false ASK is refused as for one credential.
    for query in [
        "ASK { ?x <urn:role> <urn:owner> }",
        "ASK { ?x <urn:role> <urn:editor> . ?y <urn:role> <urn:admin> }",
    ] {
        let req = request(query, &keys, &[method]);
        assert_eq!(
            prove(method, &req, &wallet, &options()),
            Err(Rejection::RequiresCompleteDataset),
            "{query}"
        );
    }
}

#[test]
fn bbs_holder_presents_the_same_credential_in_either_wallet_order() {
    let method = &SelectiveDisclosureBbs;
    let signing = [1, 2].map(|_| sparq_zkrdf::bbs::SecretKey::generate());
    let keys = [1, 2].map(|i| IssuerKey {
        issuer: "urn:issuer".into(),
        verification_method: format!("urn:key:{i}"),
        key: Key::Bbs2023(signing[i - 1].public_key()),
    });
    let member = |i: usize| {
        bbs_credential(
            "urn:issuer",
            &format!("urn:key:{i}"),
            &signing[i - 1],
            "editor",
        )
    };
    let req = request("ASK { ?x <urn:role> <urn:editor> }", &keys, &[method]);
    // Both answer. Report whether the presented credential is the first.
    let presents_first = |bbs| {
        let wallet = Wallet {
            bbs,
            ..Wallet::default()
        };
        let p = prove(method, &req, &wallet, &options()).unwrap();
        assert_eq!(p.result, Answer::Ask(true));
        let proof = String::from_utf8(proof_bytes(&p)).unwrap();
        assert_ne!(proof.contains("urn:key:1"), proof.contains("urn:key:2"));
        proof.contains("urn:key:1")
    };
    assert_eq!(
        presents_first(vec![member(1), member(2)]),
        presents_first(vec![member(2), member(1)])
    );
}

#[test]
fn bbs_holder_finds_a_later_choice_across_two_issuers() {
    let method = &SelectiveDisclosureBbs;
    let mut keys = Vec::new();
    let mut wallet = Wallet::default();
    for issuer in ["urn:a", "urn:b"] {
        let signing = sparq_zkrdf::bbs::SecretKey::generate();
        let vm = format!("{issuer}:key");
        for i in 0..2 {
            let role = format!("{}{i}", &issuer[4..]);
            wallet
                .bbs
                .push(bbs_credential(issuer, &vm, &signing, &role));
        }
        keys.push(IssuerKey {
            issuer: issuer.into(),
            verification_method: vm,
            key: Key::Bbs2023(signing.public_key()),
        });
    }
    // Only the pair (a_i, b_j) answers. One of the four pairs is the last
    // choice in each group.
    for (i, j) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let query = format!("ASK {{ ?x <urn:role> <urn:a{i}> . ?y <urn:role> <urn:b{j}> }}");
        let req = request(&query, &keys, &[method]);
        let p = prove(method, &req, &wallet, &options()).unwrap();
        assert_eq!(p.result, Answer::Ask(true), "{query}");
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default())),
            Ok(p)
        );
    }
}

#[test]
fn bbs_holder_moves_past_a_choice_over_the_size_limit() {
    let method = &SelectiveDisclosureBbs;
    let signing = sparq_zkrdf::bbs::SecretKey::generate();
    let key = IssuerKey {
        issuer: "urn:issuer".into(),
        verification_method: "urn:key".into(),
        key: Key::Bbs2023(signing.public_key()),
    };
    let credential = |note: &str| {
        let doc = format!(
            "<urn:key:credential> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
             <urn:key:credential> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .
             _:member <urn:role> <urn:editor> .
             _:member <urn:note> \"{note}\" ."
        );
        let triples = oxttl::NTriplesParser::new()
            .for_slice(doc.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        sd::issue_bbs(&triples, "urn:key", None, &signing).unwrap()
    };
    let req = request(
        "ASK { ?x <urn:role> <urn:editor> . ?x <urn:note> ?n }",
        std::slice::from_ref(&key),
        &[method],
    );
    // The long note exceeds the disclosed document limit. Whichever of the
    // two comes first in the holder's order, the short one is presented.
    let long = || credential(&"x".repeat(9_000));
    let single = Wallet {
        bbs: vec![long()],
        ..Wallet::default()
    };
    assert_eq!(
        prove(method, &req, &single, &options()),
        Err(Rejection::Capacity)
    );
    for k in 0..8 {
        let wallet = Wallet {
            bbs: vec![long(), credential(&format!("short {k}"))],
            ..Wallet::default()
        };
        let p = prove(method, &req, &wallet, &options()).unwrap();
        assert_eq!(p.result, Answer::Ask(true));
    }
}

#[test]
fn bbs_holder_bounds_its_choices_per_issuer() {
    let method = &SelectiveDisclosureBbs;
    let limit = sparq_zkrdf::MAX_SELECTIONS;
    let mut keys = Vec::new();
    let mut wallet = Wallet::default();
    // Nine and eight credentials from two issuers give 72 choices.
    for (issuer, count) in [("urn:a", 9), ("urn:b", 8)] {
        let signing = sparq_zkrdf::bbs::SecretKey::generate();
        let vm = format!("{issuer}:key");
        for i in 0..count {
            let role = format!("role{i}");
            wallet
                .bbs
                .push(bbs_credential(issuer, &vm, &signing, &role));
        }
        keys.push(IssuerKey {
            issuer: issuer.into(),
            verification_method: vm,
            key: Key::Bbs2023(signing.public_key()),
        });
    }
    let req = request("ASK { ?x <urn:team> <urn:blue> }", &keys, &[method]);
    assert_eq!(
        prove(method, &req, &wallet, &options()),
        Err(Rejection::SelectionLimit { limit })
    );
}

#[test]
fn bbs_verifier_requires_distinct_issuers_across_disclosed_views() {
    use sha2::{Digest as _, Sha256};

    let (base, key) = bbs_member("urn:issuer", "urn:key");
    // A second credential of the same issuer, under another key.
    let (other, other_key) = bbs_member("urn:issuer", "urn:key:2");
    let keys = [key, other_key];
    let method = &SelectiveDisclosureBbs;
    for (query, second) in [
        "PREFIX vcq: <https://w3id.org/sparq/vcq#>
         ASK { GRAPH vcq:verifiedIssuers { ?g1 vcq:verifiedIssuer ?i . ?g2 vcq:verifiedIssuer ?i }
               FILTER(?g1 != ?g2) }",
        "ASK { ?x <urn:role> <urn:editor> . ?y <urn:role> <urn:editor> FILTER(?x != ?y) }",
    ]
    .into_iter()
    .flat_map(|query| [(query, &base), (query, &other)])
    {
        let req = request(query, &keys, &[method]);
        let digest = req.digest().unwrap();
        let views = [
            base.derive_bbs(&digest, |t| t.predicate.as_str() == "urn:role")
                .unwrap(),
            second.derive_bbs(&digest, |_| true).unwrap(),
        ];
        assert_ne!(views[0].document, views[1].document);
        // Commit to the two canonical documents independently of holder admission.
        let salt = [7u8; 32];
        let mut hashes = views.each_ref().map(|v| Sha256::digest(&v.document));
        hashes.sort();
        let mut commitment = Sha256::new();
        commitment.update(b"sparq:selective-disclosure:v1\0");
        commitment.update(salt);
        for hash in hashes {
            commitment.update(hash);
        }
        let proof = serde_json::json!({
            "request_digest": digest, "dataset": {"credentials": views, "salt": salt}
        });
        let p = AnswerPresentation {
            conditions: Vec::new(),
            method: method.declaration().iri.into(),
            suite: sd::BBS_SUITE.into(),
            request_digest: digest,
            challenge: req.challenge,
            audience: req.audience.clone(),
            mode: Mode::Hidden,
            commitment: commitment.finalize().into(),
            result_kind: ResultKind::Contained,
            result: Answer::Ask(true),
            proof: format!(
                "u{}",
                URL_SAFE_NO_PAD.encode(serde_json::to_vec(&proof).unwrap())
            ),
        };
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default())),
            Err(Rejection::Credential),
            "{query}"
        );
    }
}

#[test]
fn bbs_credential_graphs_are_distinct_by_issuer_even_across_keys() {
    let method = &SelectiveDisclosureBbs;
    for issuer in ["urn:a", "urn:b"] {
        let (first, a) = bbs_member("urn:a", "urn:key:1");
        let (second, b) = bbs_member(issuer, "urn:key:2");
        let wallet = Wallet {
            bbs: vec![first, second],
            ..Wallet::default()
        };
        let req = request(
            "ASK { GRAPH ?g1 { ?x <urn:role> <urn:editor> }
                   GRAPH ?g2 { ?y <urn:role> <urn:editor> } FILTER(?g1 != ?g2) }",
            &[a, b],
            &[method],
        );
        let result = prove(method, &req, &wallet, &options());
        if issuer == "urn:a" {
            // The holder presents one of the two, over which the ASK is false.
            assert_eq!(result, Err(Rejection::RequiresCompleteDataset));
        } else {
            let p = result.unwrap();
            assert_eq!(p.result, Answer::Ask(true));
            assert_eq!(
                verify(method, &req, &p.encode(), &verifier(&Store::default())),
                Ok(p)
            );
        }
    }
}

#[test]
fn zkrdf_requires_the_listed_issuer_for_the_signing_key() {
    let (mut wallet, mut keys) = bank();
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    keys.push(IssuerKey {
        issuer: "urn:registry".into(),
        verification_method: "urn:registry#key".into(),
        key: Key::Bbs(key.public_key()),
    });
    let claims = r#"
        <urn:record> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
        <urn:record> <https://www.w3.org/2018/credentials#issuer> <https://bank.example/> .
        <urn:record> <urn:member> <urn:alice> .
    "#;
    let req = request("ASK { ?s <urn:member> ?o }", &keys, &[&ZkRdf]);
    wallet.zkrdf = vec![sparq_zkrdf::issue(&key, claims).unwrap()];
    assert_eq!(
        prove(&ZkRdf, &req, &wallet, &options()),
        Err(Rejection::Issuer)
    );
    wallet.zkrdf = vec![sparq_zkrdf::issue(&key, &claims.replace(ISSUER, "urn:registry")).unwrap()];
    let p = prove(&ZkRdf, &req, &wallet, &options()).unwrap();
    verify(&ZkRdf, &req, &p.encode(), &verifier(&Store::default())).unwrap();
    keys.push(IssuerKey {
        issuer: "urn:second".into(),
        verification_method: "urn:second#key".into(),
        key: Key::Bbs(key.public_key()),
    });
    let duplicate = request(&req.query, &keys, &[&ZkRdf]);
    for candidate in [&wallet, &Wallet::default()] {
        assert_eq!(
            prove(&ZkRdf, &duplicate, candidate, &options()),
            Err(Rejection::Issuer)
        );
    }
}

#[test]
fn selective_limits_apply_across_the_whole_frame() {
    let signing = p256::ecdsa::SigningKey::generate();
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:bank:sd".into(),
        key: Key::P256(
            signing
                .verifying_key()
                .to_sec1_point(true)
                .as_bytes()
                .try_into()
                .unwrap(),
        ),
    }];
    let req = request("ASK { ?s ?p ?o }", &keys, &[&SelectiveDisclosure]);
    let issue = |id, count, size| {
        let mut doc = format!(
            "<urn:vc:{id}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
             <urn:vc:{id}> <https://www.w3.org/2018/credentials#issuer> <https://bank.example/> .\n"
        );
        for n in 0..count {
            doc.push_str(&format!(
                "<urn:vc:{id}> <urn:p:{n}> \"{}\" .\n",
                "a".repeat(size)
            ));
        }
        let triples = oxttl::NTriplesParser::new()
            .for_slice(doc.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        sd::issue(&triples, "urn:bank:sd", None, &signing).unwrap()
    };
    let mut wallet = Wallet {
        selective: (0..4).map(|id| issue(id, 1, 0)).collect(),
        ..Wallet::default()
    };
    let p = prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
    verify(
        &SelectiveDisclosure,
        &req,
        &p.encode(),
        &verifier(&Store::default()),
    )
    .unwrap();
    for (count, size) in [(63, 0), (1, 7700)] {
        wallet.selective = (0..4).map(|id| issue(id, count, size)).collect();
        assert_eq!(
            prove(&SelectiveDisclosure, &req, &wallet, &options()),
            Err(Rejection::Capacity)
        );
        wallet.selective.pop();
        prove(&SelectiveDisclosure, &req, &wallet, &options()).unwrap();
    }
}

fn bank_with_matches() -> (Wallet, Vec<IssuerKey>) {
    let (mut wallet, mut keys) = bank();
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    wallet
        .zkrdf
        .push(sparq_zkrdf::Profile::Matches.issue(&key, DOCUMENT).unwrap());
    keys.push(IssuerKey {
        issuer: "https://bank.example/".into(),
        verification_method: "urn:bank:matches".into(),
        key: Key::BbsMatches(key.public_key()),
    });
    let ask = sparq_zkrdf::bbs::SecretKey::generate();
    wallet
        .zkrdf
        .push(sparq_zkrdf::Profile::AskV3.issue(&ask, DOCUMENT).unwrap());
    keys.push(IssuerKey {
        issuer: "https://bank.example/".into(),
        verification_method: "urn:bank:ask-v2".into(),
        key: Key::BbsAskV3(ask.public_key()),
    });
    (wallet, keys)
}

#[test]
fn zkrdf_binds_authenticated_projection_and_hidden_range_before_consumption() {
    let (wallet, keys) = bank_with_matches();
    let req = request(SELECT, &keys, &[&ZkRdfMatches, &SelectiveDisclosure]);
    let p = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
    assert_eq!(p.result_kind, ResultKind::AuthenticatedMatches);
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["s".into()],
            rows: vec![vec![Some("<urn:payment:2026-07>".into())]],
        }
    );
    let inner: serde_json::Value = serde_json::from_slice(&proof_bytes(&p)).unwrap();
    assert!(!inner["view"].to_string().contains("\"1310\""));
    assert_eq!(inner["ranges"].as_array().unwrap().len(), 1);
    let again = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
    assert_eq!(proof_bytes(&p).len(), proof_bytes(&again).len());
    assert_eq!(p.encode().len(), again.encode().len());
    let mut changed = p.clone();
    changed.commitment = [0; 32];
    let zero_bytes = changed.encode().len();
    changed.commitment = [255; 32];
    assert_eq!(zero_bytes, changed.encode().len());
    assert_ne!(p.commitment, again.commitment);
    let store = Store::default();
    let v = verifier(&store);
    for cell in [Some("<urn:other>".into()), None] {
        let mut bad = p.clone();
        let Answer::Select { rows, .. } = &mut bad.result else {
            unreachable!()
        };
        rows[0][0] = cell;
        assert!(verify(&ZkRdfMatches, &req, &bad.encode(), &v).is_err());
    }
    let mut bad = p.clone();
    bad.result_kind = ResultKind::Exact;
    assert_eq!(
        verify(&ZkRdfMatches, &req, &bad.encode(), &v),
        Err(Rejection::ResultForm)
    );
    let mut bad = p.clone();
    edit_proof(&mut bad, |proof| proof["ranges"] = serde_json::json!([]));
    assert_eq!(
        verify(&ZkRdfMatches, &req, &bad.encode(), &v),
        Err(Rejection::InvalidProof)
    );
    assert_eq!(verify(&ZkRdfMatches, &req, &p.encode(), &v), Ok(p.clone()));
    assert_eq!(
        verify(&ZkRdfMatches, &req, &p.encode(), &v),
        Err(Rejection::Replay)
    );
    assert_eq!(
        prove(&SelectiveDisclosure, &req, &wallet, &options()),
        Err(Rejection::RequiresCompleteDataset)
    );
}

#[test]
fn zkrdf_binds_construct_group_and_limit_in_the_protocol() {
    let (wallet, keys) = bank_with_matches();
    for q in [
        "CONSTRUCT { ?s <urn:v> ?v } WHERE { ?s <https://bank.example/vocab#amount> ?v }",
        "SELECT ?s { ?s <https://bank.example/vocab#amount> ?v } GROUP BY ?s LIMIT 1",
    ] {
        let req = request(q, &keys, &[&ZkRdfMatches]);
        let p = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
        let store = Store::default();
        let v = verifier(&store);
        let mut bad = p.clone();
        match &mut bad.result {
            Answer::Construct { nquads } => {
                assert_eq!(
                    nquads,
                    "<urn:payment:2026-07> <urn:v> \"1310\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
                );
                *nquads = nquads.replace("1310", "1010");
            }
            Answer::Select { rows, .. } => {
                assert_eq!(rows.len(), 1);
                rows[0][0] = Some("<urn:wrong>".into());
            }
            Answer::Ask(_) => unreachable!(),
        }
        assert_eq!(
            verify(&ZkRdfMatches, &req, &bad.encode(), &v),
            Err(Rejection::ResultMismatch)
        );
        let mut bad = p.clone();
        edit_proof(&mut bad, |proof| {
            proof["signatures"] = serde_json::json!([])
        });
        assert_eq!(
            verify(&ZkRdfMatches, &req, &bad.encode(), &v),
            Err(Rejection::InvalidProof)
        );
        assert_eq!(verify(&ZkRdfMatches, &req, &p.encode(), &v), Ok(p));
    }
    let q = "SELECT ?s (COUNT(?v) AS ?n) { ?s <https://bank.example/vocab#amount> ?v } GROUP BY ?s";
    let req = request(q, &keys, &[&ZkRdfMatches]);
    assert_eq!(
        prove(&ZkRdfMatches, &req, &wallet, &options()),
        Err(Rejection::RequiresCompleteDataset)
    );
}

#[test]
fn zk_profiles_bind_different_methods_and_result_kinds_into_the_request() {
    let (wallet, keys) = bank_with_matches();
    assert_ne!(ZkRdf.declaration().iri, ZkRdfMatches.declaration().iri);
    for (q, method, other) in [
        (
            SELECT,
            &ZkRdfMatches as &dyn ProofMethod,
            &ZkRdf as &dyn ProofMethod,
        ),
        (
            POSITIVE,
            &ZkRdf as &dyn ProofMethod,
            &ZkRdfMatches as &dyn ProofMethod,
        ),
    ] {
        let req = request(q, &keys, &[method, other]);
        let p = prove(method, &req, &wallet, &options()).unwrap();
        let refusal = if q == SELECT {
            Rejection::RequiresCompleteDataset
        } else {
            Rejection::UnsupportedQuery
        };
        assert_eq!(prove(other, &req, &wallet, &options()), Err(refusal));
        let mut altered = req.clone();
        altered
            .methods
            .iter_mut()
            .find(|m| m.iri == p.method)
            .unwrap()
            .result_kind = other.declaration().result_kind;
        assert_ne!(req.digest().unwrap(), altered.digest().unwrap());
        assert_eq!(
            prove(method, &altered, &wallet, &options()),
            Err(Rejection::Pin)
        );
        let store = Store::default();
        let v = verifier(&store);
        let expected = if q == SELECT {
            Rejection::Malformed
        } else {
            Rejection::Method
        };
        assert_eq!(verify(other, &req, &p.encode(), &v), Err(expected));
        let mut wrong = p.clone();
        wrong.method = other.declaration().iri.into();
        wrong.suite = other.declaration().suite.into();
        wrong.result_kind = other.declaration().result_kind;
        assert_eq!(verify(other, &req, &wrong.encode(), &v), Err(refusal));
        assert_eq!(verify(method, &req, &p.encode(), &v), Ok(p));
    }
}

#[test]
fn zk_ask_checks_the_original_algebra_at_both_endpoints() {
    let (wallet, keys) = bank();
    let req = request(POSITIVE, &keys, &[&ZkRdf]);
    let p = prove(&ZkRdf, &req, &wallet, &options()).unwrap();
    let store = Store::default();
    let v = verifier(&store);
    for (q, expected) in [
        (
            "ASK { ?s ?p ?o } LIMIT 10",
            Rejection::RequiresCompleteDataset,
        ),
        (
            "ASK { ?s ?p ?o } VALUES ?s { <urn:record> }",
            Rejection::UnsupportedQuery,
        ),
        (
            "ASK { ?s ?p ?o OPTIONAL { ?s ?p ?v } }",
            Rejection::RequiresCompleteDataset,
        ),
        (
            "ASK { ?s ?p ?o } OFFSET 1",
            Rejection::RequiresCompleteDataset,
        ),
    ] {
        let mut changed = req.clone();
        changed.query = q.into();
        let mut envelope = p.clone();
        envelope.request_digest = changed.digest().unwrap();
        assert_eq!(prove(&ZkRdf, &changed, &wallet, &options()), Err(expected));
        assert_eq!(
            verify(&ZkRdf, &changed, &envelope.encode(), &v),
            Err(expected)
        );
    }
    assert_eq!(verify(&ZkRdf, &req, &p.encode(), &v), Ok(p));
}

#[test]
fn zk_original_ask_keeps_the_carrier_allowlist_and_local_errors() {
    let (wallet, keys) = bank_with_matches();
    let (old, new) = (&ZkRdf as &dyn ProofMethod, &ZkRdfAskV3 as &dyn ProofMethod);
    for (compact, spaced) in [("-1", "- 1"), ("7", "+ 7")] {
        let q = format!(
            "ASK {{ ?s <https://bank.example/vocab#amount> ?n FILTER(?n >= {compact} && ?n <= 1310) }}"
        );
        let req = request(&q, &keys, &[old, new]);
        let p = prove(old, &req, &wallet, &options()).unwrap();
        let mut other = req.clone();
        other.query = q.replacen(compact, spaced, 1);
        let mut rebound = p.clone();
        rebound.request_digest = other.digest().unwrap();
        let store = Store::default();
        let v = verifier(&store);
        assert_eq!(
            prove(old, &other, &wallet, &options()),
            Err(Rejection::UnsupportedQuery)
        );
        // A post-proof check alone gives the same refusal on a full
        // wallet. Admission must also precede an empty-wallet error.
        assert_eq!(
            prove(old, &other, &Wallet::default(), &options()),
            Err(Rejection::UnsupportedQuery)
        );
        assert_eq!(
            verify(old, &other, &rebound.encode(), &v),
            Err(Rejection::UnsupportedQuery)
        );
        let current = prove(new, &other, &wallet, &options()).unwrap();
        assert_eq!(
            verify(new, &other, &current.encode(), &verifier(&Store::default())),
            Ok(current)
        );
        if compact == "7" {
            // Attached plus is an integer token. The original native
            // integer check rejects its noncanonical spelling.
            other.query = q.replacen(compact, "+7", 1);
            assert_eq!(
                prove(old, &other, &wallet, &options()),
                Err(Rejection::ZkRdf(sparq_zkrdf::Error::UnsupportedComparison))
            );
        }
        other = req.clone();
        other.commitment = Some([0; 32]);
        assert_eq!(
            prove(old, &other, &wallet, &options()),
            Err(Rejection::InvalidRequest)
        );
        other.commitment = None;
        other.max_presentation_bytes = proof_bytes(&p).len() as u32 + 200;
        assert_eq!(
            prove(old, &other, &wallet, &options()),
            Err(Rejection::PresentationSize)
        );
        other.max_presentation_bytes = 100;
        assert_eq!(
            prove(old, &other, &wallet, &options()),
            Err(Rejection::Capacity)
        );
        assert_eq!(verify(old, &req, &p.encode(), &v), Ok(p));
    }
}

#[test]
fn zk_issuer_key_authorization_is_bound_to_the_requested_suite() {
    let (wallet, keys) = bank_with_matches();
    assert_ne!(ZkRdf.declaration().suite, ZkRdfMatches.declaration().suite);
    for (q, method, other) in [
        (
            POSITIVE,
            &ZkRdf as &dyn ProofMethod,
            &ZkRdfMatches as &dyn ProofMethod,
        ),
        (
            SELECT,
            &ZkRdfMatches as &dyn ProofMethod,
            &ZkRdf as &dyn ProofMethod,
        ),
    ] {
        let req = request(q, &keys, &[method, other]);
        let p = prove(method, &req, &wallet, &options()).unwrap();
        let mut wrong = req.clone();
        wrong
            .keys
            .retain(|k| k.key.suite() != method.declaration().suite);
        assert_eq!(
            prove(method, &wrong, &wallet, &options()),
            Err(Rejection::Issuer)
        );
        let mut envelope = p.clone();
        envelope.request_digest = wrong.digest().unwrap();
        let store = Store::default();
        let v = verifier(&store);
        assert_eq!(
            verify(method, &wrong, &envelope.encode(), &v),
            Err(Rejection::Issuer)
        );
        envelope = p.clone();
        envelope.suite = other.declaration().suite.into();
        assert_eq!(
            verify(method, &req, &envelope.encode(), &v),
            Err(Rejection::Method)
        );
        assert_eq!(verify(method, &req, &p.encode(), &v), Ok(p));
    }
}

#[test]
fn zk_available_matches_is_a_holder_choice_with_an_unchanged_verifier() {
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    let keys = [IssuerKey {
        issuer: "https://bank.example/".into(),
        verification_method: "urn:bank:matches".into(),
        key: Key::BbsMatches(key.public_key()),
    }];
    let doc = format!(
        r#"{DOCUMENT}
<urn:other> <https://bank.example/vocab#amount> "1310.0"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#
    );
    let wallet = Wallet {
        zkrdf: vec![sparq_zkrdf::Profile::Matches.issue(&key, &doc).unwrap()],
        ..Wallet::default()
    };
    let q = "SELECT ?s { ?s <https://bank.example/vocab#amount> ?v FILTER(?v = 1310) }";
    let req = request(q, &keys, &[&ZkRdfMatches]);
    assert_eq!(
        prove(&ZkRdfMatches, &req, &wallet, &options()),
        Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
    );
    let holder = ZkRdfMatches.available();
    assert_eq!(holder.declaration(), ZkRdfMatches.declaration());
    let p = prove(&holder, &req, &wallet, &options()).unwrap();
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["s".into()],
            rows: vec![vec![Some("<urn:payment:2026-07>".into())]],
        }
    );
    let store = Store::default();
    let v = verifier(&store);
    let mut bad = p.clone();
    let Answer::Select { rows, .. } = &mut bad.result else {
        unreachable!()
    };
    rows[0][0] = Some("<urn:other>".into());
    assert_eq!(
        verify(&ZkRdfMatches, &req, &bad.encode(), &v),
        Err(Rejection::ResultMismatch)
    );
    assert_eq!(verify(&ZkRdfMatches, &req, &p.encode(), &v), Ok(p));
}

#[test]
fn zk_separate_masks_disclose_one_chain_match_under_the_original_offer() {
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:bank:matches".into(),
        key: Key::BbsMatches(key.public_key()),
    }];
    let doc = format!(
        "{DOCUMENT}\n<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:c> .\n<urn:c> <urn:p> <urn:d> ."
    );
    let wallet = Wallet {
        zkrdf: vec![sparq_zkrdf::Profile::Matches.issue(&key, &doc).unwrap()],
        ..Wallet::default()
    };
    let q = "SELECT ?x { ?x <urn:p> ?y . ?y <urn:p> ?z }";
    let req = request(q, &keys, &[&ZkRdfMatches]);
    let ordinary = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
    let holder = ZkRdfMatches.separate_masks();
    assert_eq!(holder.declaration(), ZkRdfMatches.declaration());
    let p = prove(&holder, &req, &wallet, &options()).unwrap();
    assert_eq!(p.request_digest, ordinary.request_digest);
    assert_eq!(p.result_kind, ResultKind::AuthenticatedMatches);
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["x".into()],
            rows: vec![vec![Some("<urn:a>".into())]],
        }
    );
    assert!(
        String::from_utf8(proof_bytes(&ordinary))
            .unwrap()
            .contains("urn:b")
    );
    assert!(
        !String::from_utf8(proof_bytes(&p))
            .unwrap()
            .contains("urn:b")
    );
    let store = Store::default();
    let v = verifier(&store);
    let mut bad = p.clone();
    bad.result = ordinary.result;
    assert_eq!(
        verify(&ZkRdfMatches, &req, &bad.encode(), &v),
        Err(Rejection::ResultMismatch)
    );
    assert_eq!(verify(&ZkRdfMatches, &req, &p.encode(), &v), Ok(p.clone()));
    assert_eq!(
        verify(&holder, &req, &p.encode(), &v),
        Err(Rejection::Replay)
    );
}

#[test]
fn zk_detached_public_constants_do_not_require_a_second_range_proof() {
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:bank:matches".into(),
        key: Key::BbsMatches(key.public_key()),
    }];
    // The second pattern discloses an amount which also matches the
    // first pattern. The comparison rejects it in the signed graph.
    let doc = format!(
        r#"{DOCUMENT}
<urn:payment:2026-07> <https://bank.example/vocab#amount> "4"^^<http://www.w3.org/2001/XMLSchema#int> ."#
    );
    let wallet = Wallet {
        zkrdf: vec![sparq_zkrdf::Profile::Matches.issue(&key, &doc).unwrap()],
        ..Wallet::default()
    };
    let query = r#"SELECT ?s {
        ?s <https://bank.example/vocab#amount> ?v, "4"^^<http://www.w3.org/2001/XMLSchema#int> .
        FILTER(?v = 1310)
    }"#;
    let req = request(query, &keys, &[&ZkRdfMatches]);
    let available = ZkRdfMatches.available();
    let separate = ZkRdfMatches.separate_masks();
    let mut size = None;
    for method in [&ZkRdfMatches as &dyn ProofMethod, &available, &separate] {
        let p = prove(method, &req, &wallet, &options()).unwrap();
        let wire = p.encode();
        assert_eq!(*size.get_or_insert(wire.len()), wire.len());
        assert_eq!(p.result_kind, ResultKind::AuthenticatedMatches);
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![Some("<urn:payment:2026-07>".into())]],
            }
        );
        let store = Store::default();
        let v = verifier(&store);
        let mut bad = p.clone();
        let Answer::Select { rows, .. } = &mut bad.result else {
            unreachable!()
        };
        rows[0][0] = Some("<urn:account>".into());
        assert_eq!(
            verify(&ZkRdfMatches, &req, &bad.encode(), &v),
            Err(Rejection::ResultMismatch)
        );
        assert_eq!(verify(&ZkRdfMatches, &req, &wire, &v), Ok(p));
        assert_eq!(verify(method, &req, &wire, &v), Err(Rejection::Replay));
    }
}

enum FrameControl<'a> {
    Interior(&'a [(&'a str, usize)]),
    SeparateMasks {
        conflicting_slice: &'a str,
    },
    Distinct {
        predicate_counts: &'a [(&'a str, usize)],
    },
}

fn check_disclosed_predicates(p: &AnswerPresentation, expected: &[(&str, usize)]) {
    let inner: serde_json::Value = serde_json::from_slice(&proof_bytes(p)).unwrap();
    let views: Vec<sparq_zkrdf::View> = serde_json::from_value(inner["view"].clone()).unwrap();
    assert_eq!(views.len(), 1);
    for &(predicate, count) in expected {
        let actual = views[0]
            .statements
            .iter()
            .flatten()
            .filter(|fact| fact[1].to_string() == predicate)
            .count();
        assert_eq!(actual, count, "{predicate}");
    }
}

// Derive the cap from a restricted query with the same public answer.
// This includes multibase expansion, method identifiers and outer JSON.
fn check_matches_at_control_size(
    claims: &str,
    control: &str,
    queries: &[String],
    fixture: FrameControl<'_>,
) {
    let secret = sparq_zkrdf::bbs::SecretKey::from_bytes(&[1; 32]).unwrap();
    let doc = format!(
        "<urn:vc:0> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:vc:0> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:0> .\n{claims}"
    );
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let masks = ZkRdfMatches.separate_masks();
    let typed_masks = ZkRdfTypedMatches.separate_masks();
    let compact_masks = ZkRdfCompactMatches.separate_masks();
    let methods: [(&dyn ProofMethod, &dyn ProofMethod, _, _); 3] = [
        (
            &ZkRdfMatches,
            &masks,
            sparq_zkrdf::Profile::Matches,
            Key::BbsMatches(secret.public_key()),
        ),
        (
            &ZkRdfTypedMatches,
            &typed_masks,
            sparq_zkrdf::Profile::TypedMatches,
            Key::BbsTypedMatches(secret.public_key()),
        ),
        (
            &ZkRdfCompactMatches,
            &compact_masks,
            sparq_zkrdf::Profile::CompactMatches,
            Key::BbsCompactMatches(secret.public_key()),
        ),
    ];
    for (method, masks, profile, key) in methods {
        let keys = [IssuerKey {
            issuer: "urn:issuer:0".into(),
            verification_method: "urn:issuer:0#key".into(),
            key,
        }];
        let wallet = Wallet {
            zkrdf: vec![profile.issue(&secret, &doc).unwrap()],
            ..Wallet::default()
        };
        let holder = match fixture {
            FrameControl::Interior(_) => masks,
            FrameControl::SeparateMasks { conflicting_slice } => {
                // Filling the larger slice needs both uses of :p. Ordinary
                // disclosure permits them to share a visible position.
                let mut full = request(conflicting_slice, &keys, &[method]);
                full.max_result_size = 4;
                let plain = sparq_engine::query(&graph, conflicting_slice).unwrap();
                assert_eq!(plain.rows.len(), 4);
                assert!(
                    plain
                        .rows
                        .iter()
                        .all(|row| row[0].as_ref().unwrap().to_string() == "<urn:a>")
                );
                let p = prove(method, &full, &wallet, &options()).unwrap();
                assert_eq!(
                    p.result,
                    Answer::Select {
                        variables: vec!["x".into()],
                        rows: vec![vec![Some("<urn:a>".into())]; 4],
                    }
                );
                assert_eq!(
                    verify(method, &full, &p.encode(), &verifier(&Store::default())),
                    Ok(p)
                );
                assert_eq!(
                    prove(masks, &full, &wallet, &options()),
                    Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
                );
                masks
            }
            FrameControl::Distinct { .. } => method,
        };
        let mut req = request(control, &keys, &[method]);
        req.max_result_size = sparq_engine::query(&graph, control)
            .unwrap()
            .rows
            .len()
            .try_into()
            .unwrap();
        let reference = prove(holder, &req, &wallet, &options()).unwrap();
        if let FrameControl::Distinct { predicate_counts }
        | FrameControl::Interior(predicate_counts) = fixture
        {
            check_disclosed_predicates(&reference, predicate_counts);
        }
        let cap = reference.encode().len();
        for query in queries {
            let plain = sparq_engine::query(&graph, query).unwrap();
            let mut rows: Vec<Vec<Option<String>>> = plain
                .rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|term| term.map(|t| t.to_string()))
                        .collect()
                })
                .collect();
            rows.sort();
            let expected = Answer::Select {
                variables: plain.vars.iter().map(|v| v.as_str().to_owned()).collect(),
                rows,
            };
            assert_eq!(reference.result, expected);
            req.query.clone_from(query);
            req.max_presentation_bytes = cap.try_into().unwrap();
            let p = prove(holder, &req, &wallet, &options()).unwrap();
            let wire = p.encode();
            assert_eq!(p.result, expected);
            if let FrameControl::Distinct { predicate_counts }
            | FrameControl::Interior(predicate_counts) = fixture
            {
                check_disclosed_predicates(&p, predicate_counts);
            }
            assert_eq!(wire.len(), cap);
            assert_eq!(
                verify(method, &req, &wire, &verifier(&Store::default())),
                Ok(p)
            );
            req.max_presentation_bytes -= 1;
            assert_eq!(
                verify(method, &req, &wire, &verifier(&Store::default())),
                Err(Rejection::PresentationSize)
            );
            assert_eq!(
                prove(holder, &req, &wallet, &options()),
                Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
            );
            // Check the adapter before the outer size guard can return
            // the same refusal for an already completed presentation.
            let digest = req.digest().unwrap();
            assert_eq!(
                holder
                    .make_evidence(&req, digest, &wallet, [0; 32], options().now)
                    .err(),
                Some(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
            );
        }
    }
}

#[test]
fn separate_masks_keep_the_fitting_detached_frame_in_both_arm_orders() {
    let claims = "<urn:a> <urn:related> <urn:b> .
        <urn:a> <urn:related> <urn:c> .
        <urn:j> <urn:k> <urn:l> .
        <urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:o> .";
    let query = |arms: &str, limit| {
        format!(
            "PREFIX : <urn:> SELECT ?x {{ {{ ?x :related ?w . :j :k :l }} UNION {arms} }} LIMIT {limit}"
        )
    };
    let join = "{ ?x :p ?y . ?y :q ?a }";
    let direct = "{ ?z :p ?x }";
    let both = format!("{join} UNION {direct}");
    check_matches_at_control_size(
        claims,
        &query(direct, 2),
        &[query(&both, 2), query(&format!("{direct} UNION {join}"), 2)],
        FrameControl::SeparateMasks {
            conflicting_slice: &query(&both, 4),
        },
    );
}

#[test]
fn interior_mask_witness_fits_the_same_detached_frame() {
    let query = |arms: &str| {
        format!(
            "PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} UNION {{ VALUES ?s {{ :b }} ?x :p :a }} }} LIMIT 2"
        )
    };
    let left = "{ VALUES ?s { :a } :a :p ?y }";
    let middle = "{ ?z :p ?s }";
    let right = "{ VALUES ?s { :a } :a :p :a }";
    check_matches_at_control_size(
        "<urn:a> <urn:p> <urn:a> .",
        &query(middle),
        &[
            query(&format!("{left} UNION {middle} UNION {right}")),
            query(&format!("{right} UNION {middle} UNION {left}")),
        ],
        FrameControl::Interior(&[]),
    );
}

#[test]
fn forward_distinct_choice_keeps_the_fitting_detached_frame() {
    let h = format!(
        "<urn:{}> <urn:k> <urn:{}>",
        "h".repeat(174),
        "l".repeat(174)
    );
    let t = format!("<urn:{}>", "a".repeat(240));
    let claims = format!(
        "<urn:g> <urn:k> <urn:u> .\n{h} .\n{t} <urn:p> <urn:o> .\n\
         {t} <urn:q> <urn:o> .\n<urn:j> <urn:k> <urn:v> ."
    );
    let keys = ":y0 :y1 :y2 :y3 :y4 :y5 :y6";
    let x = format!("{{ VALUES ?s {{ :x }} :g :k :u . {h} }}");
    let y = format!("{{ VALUES ?s {{ {keys} }} {t} :p :o . :j :k :v }}");
    let head = "PREFIX : <urn:> SELECT DISTINCT ?s";
    let control = format!("{head} {{ {x} UNION {y} }}");
    // The shared :p subject also becomes visible at :q in the joined arm.
    let query = format!(
        "{head} {{ {x} UNION {{ VALUES ?s {{ :x }} ?t :p :o . ?t :q :o }} \
         UNION {y} UNION {{ VALUES ?s {{ {keys} }} {h} }} }}"
    );
    check_matches_at_control_size(
        &claims,
        &control,
        &[query],
        FrameControl::Distinct {
            predicate_counts: &[("<urn:p>", 1), ("<urn:q>", 0)],
        },
    );
}

#[test]
fn issuer_choices_retain_a_fitting_detached_slice() {
    let secret = sparq_zkrdf::bbs::SecretKey::from_bytes(&[1; 32]).unwrap();
    let first = format!(
        "{DOCUMENT}<urn:a> <urn:p> <urn:a> .
         <urn:a> <urn:q> <urn:v> .
         <urn:c> <urn:r> <urn:c> ."
    );
    let other = format!("{DOCUMENT}<urn:b> <urn:r> <urn:c> .");
    let direct = "{ ?s :p ?y }";
    let joined = "{ ?z :p ?s . ?z :q ?w }";
    let query = |arms: &str| {
        format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} UNION {{ ?s :r :c }} }} LIMIT 2")
    };
    let masks = ZkRdfMatches.separate_masks();
    let typed_masks = ZkRdfTypedMatches.separate_masks();
    let compact_masks = ZkRdfCompactMatches.separate_masks();
    let methods: [(&dyn ProofMethod, &dyn ProofMethod, _, _); 3] = [
        (
            &ZkRdfMatches,
            &masks,
            sparq_zkrdf::Profile::Matches,
            Key::BbsMatches(secret.public_key()),
        ),
        (
            &ZkRdfTypedMatches,
            &typed_masks,
            sparq_zkrdf::Profile::TypedMatches,
            Key::BbsTypedMatches(secret.public_key()),
        ),
        (
            &ZkRdfCompactMatches,
            &compact_masks,
            sparq_zkrdf::Profile::CompactMatches,
            Key::BbsCompactMatches(secret.public_key()),
        ),
    ];
    let answer = |last: &str| Answer::Select {
        variables: vec!["s".into()],
        rows: vec![vec![Some("<urn:a>".into())], vec![Some(last.into())]],
    };
    for (method, holder, profile, key) in methods {
        let keys = [IssuerKey {
            issuer: ISSUER.into(),
            verification_method: "urn:bank:matches".into(),
            key,
        }];
        let mut wallet = Wallet {
            zkrdf: vec![profile.issue(&secret, &first).unwrap()],
            ..Wallet::default()
        };
        let mut req = request(&query(direct), &keys, &[method]);
        req.max_result_size = 2;
        let control = prove(holder, &req, &wallet, &options()).unwrap();
        let cap = control.encode().len();
        assert_eq!(control.result, answer("<urn:c>"));
        wallet.zkrdf.push(profile.issue(&secret, &other).unwrap());
        for (one, two) in [(direct, joined), (joined, direct)] {
            req.query = query(&format!(
                "{one} UNION {two} UNION {{ VALUES ?s {{ :b }} ?x :p :a }}"
            ));
            for _ in 0..2 {
                req.max_presentation_bytes = 100_000;
                let full = prove(holder, &req, &wallet, &options()).unwrap();
                assert_eq!(full.result, answer("<urn:b>"));
                assert!(full.encode().len() > cap);
                req.max_presentation_bytes = cap.try_into().unwrap();
                let p = prove(holder, &req, &wallet, &options()).unwrap();
                let wire = p.encode();
                assert_eq!(wire.len(), cap);
                assert_eq!(p.result, control.result);
                assert_eq!(
                    verify(method, &req, &wire, &verifier(&Store::default())),
                    Ok(p)
                );
                req.max_presentation_bytes -= 1;
                assert_eq!(
                    verify(method, &req, &wire, &verifier(&Store::default())),
                    Err(Rejection::PresentationSize)
                );
                assert!(prove(holder, &req, &wallet, &options()).is_err());
                wallet.zkrdf.reverse();
            }
        }
    }
}

#[test]
fn detached_wallet_fallback_uses_the_preferred_slice_of_one_issuer() {
    let secrets = [
        sparq_zkrdf::bbs::SecretKey::from_bytes(&[1; 32]).unwrap(),
        sparq_zkrdf::bbs::SecretKey::from_bytes(&[2; 32]).unwrap(),
    ];
    let doc = |i, claims: &str| {
        format!(
            "<urn:vc:{i}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:vc:{i}> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:{i}> .\n{claims}"
        )
    };
    let extra = doc(0, "<urn:c> <urn:r> <urn:o> .\n<urn:z> <urn:x> <urn:k> .");
    let complete = doc(
        1,
        "<urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:v> .
        <urn:d1> <urn:r> <urn:o> .",
    );
    let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { VALUES ?s { :a } ?t :p ?y . :z :x :k }
        UNION { ?z :p ?s . ?z :q ?w }
        UNION { ?s :p ?y }
        UNION { VALUES ?s { :b } :a :p ?y . :z :x :k }
        UNION { VALUES ?s { :c } ?x :p :a }
        UNION { ?s :r :o }
    } LIMIT 2";
    let answer = |last: &str| Answer::Select {
        variables: vec!["s".into()],
        rows: vec![vec![Some("<urn:a>".into())], vec![Some(last.into())]],
    };
    let masks = ZkRdfMatches.separate_masks();
    let typed_masks = ZkRdfTypedMatches.separate_masks();
    let compact_masks = ZkRdfCompactMatches.separate_masks();
    let methods: [(&dyn ProofMethod, &dyn ProofMethod, _); 3] = [
        (&ZkRdfMatches, &masks, sparq_zkrdf::Profile::Matches),
        (
            &ZkRdfTypedMatches,
            &typed_masks,
            sparq_zkrdf::Profile::TypedMatches,
        ),
        (
            &ZkRdfCompactMatches,
            &compact_masks,
            sparq_zkrdf::Profile::CompactMatches,
        ),
    ];
    for (method, holder, profile) in methods {
        let keys = [0, 1].map(|i| IssuerKey {
            issuer: format!("urn:issuer:{i}"),
            verification_method: format!("urn:issuer:{i}#key"),
            key: match profile {
                sparq_zkrdf::Profile::Matches => Key::BbsMatches(secrets[i].public_key()),
                sparq_zkrdf::Profile::TypedMatches => Key::BbsTypedMatches(secrets[i].public_key()),
                _ => Key::BbsCompactMatches(secrets[i].public_key()),
            },
        });
        let mut wallet = Wallet {
            zkrdf: vec![profile.issue(&secrets[1], &complete).unwrap()],
            ..Wallet::default()
        };
        let mut req = request(query, &keys, &[method]);
        req.max_result_size = 2;
        let control = prove(holder, &req, &wallet, &options()).unwrap();
        assert_eq!(control.result, answer("<urn:c>"));
        let cap = control.encode().len();
        wallet
            .zkrdf
            .push(profile.issue(&secrets[0], &extra).unwrap());
        let full = prove(holder, &req, &wallet, &options()).unwrap();
        assert_eq!(full.result, answer("<urn:b>"));
        let below = full.encode().len() - 1;
        assert!(below > cap);
        for allowance in [below, cap] {
            req.max_presentation_bytes = allowance.try_into().unwrap();
            for _ in 0..2 {
                let p = prove(holder, &req, &wallet, &options()).unwrap();
                let wire = p.encode();
                assert_eq!(p.result, control.result);
                assert_eq!(wire.len(), cap);
                check_disclosed_predicates(
                    &p,
                    &[
                        ("<urn:p>", 1),
                        ("<urn:q>", 1),
                        ("<urn:r>", 0),
                        ("<urn:x>", 0),
                    ],
                );
                let mut wrong = p.clone();
                wrong.result = full.result.clone();
                let store = Store::default();
                let verifier = verifier(&store);
                assert_eq!(
                    verify(method, &req, &wrong.encode(), &verifier),
                    Err(Rejection::ResultMismatch)
                );
                assert_eq!(verify(method, &req, &wire, &verifier), Ok(p));
                assert_eq!(
                    verify(method, &req, &wire, &verifier),
                    Err(Rejection::Replay)
                );
                wallet.zkrdf.reverse();
            }
        }
        // A later slice still fits once this one does not.
        req.max_presentation_bytes -= 1;
        for _ in 0..2 {
            let p = prove(holder, &req, &wallet, &options()).unwrap();
            assert_eq!(p.result, answer("<urn:d1>"));
            let store = Store::default();
            assert_eq!(verify(method, &req, &p.encode(), &verifier(&store)), Ok(p));
            wallet.zkrdf.reverse();
        }
        req.max_presentation_bytes = 1000;
        assert!(prove(holder, &req, &wallet, &options()).is_err());
    }
}

#[test]
fn separate_masks_fill_the_same_slice_in_both_arm_orders() {
    let secret = sparq_zkrdf::bbs::SecretKey::generate();
    let claims = format!(
        r#"{DOCUMENT}<urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
        <urn:a> <urn:q> "2"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
    );
    let graph = sparq_core::Graph::load_str(&claims, "nt").unwrap();
    let wallet = Wallet {
        zkrdf: vec![
            sparq_zkrdf::Profile::TypedMatches
                .issue(&secret, &claims)
                .unwrap(),
        ],
        ..Wallet::default()
    };
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:bank:typed".into(),
        key: Key::BbsTypedMatches(secret.public_key()),
    }];
    let direct = "{ ?s :p ?y }";
    let filtered = "{ ?z :p ?s . ?z :q ?w FILTER(?w >= xsd:integer(1) && ?w <= xsd:integer(2)) }";
    let method = &ZkRdfTypedMatches;
    let masks = ZkRdfTypedMatches.separate_masks();
    let mut size = None;
    for (one, two) in [(direct, filtered), (filtered, direct)] {
        let query = format!(
            "PREFIX : <urn:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>              SELECT ?s {{ {one} UNION {two} }} LIMIT 2"
        );
        let mut req = request(&query, &keys, &[method]);
        let plain = sparq_engine::query(&graph, &query).unwrap();
        assert_eq!(plain.rows.len(), 2);
        let presentation = prove(&masks, &req, &wallet, &options()).unwrap();
        let mut short = presentation.clone();
        let Answer::Select { rows, .. } = &mut short.result else {
            panic!()
        };
        assert_eq!(rows.len(), 2);
        for (row, expected) in rows.iter().zip(&plain.rows) {
            assert_eq!(row, &[Some(expected[0].as_ref().unwrap().to_string())]);
        }
        rows.pop();
        assert!(verify(method, &req, &short.encode(), &verifier(&Store::default())).is_err());
        let wire = presentation.encode();
        assert_eq!(*size.get_or_insert(wire.len()), wire.len());
        assert_eq!(
            verify(method, &req, &wire, &verifier(&Store::default())),
            Ok(presentation)
        );
        req.query = query.replace("LIMIT 2", "LIMIT 3");
        assert_eq!(
            prove(&masks, &req, &wallet, &options()),
            Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
        );
    }
}

#[test]
fn later_shared_cost_keeps_the_fitting_detached_distinct_frame() {
    let a = format!("<urn:{}>", "a".repeat(224));
    let b = format!("<urn:{}>", "b".repeat(130));
    let g = "<urn:j> <urn:k> <urn:l> .";
    let h = format!(
        "<urn:{}> <urn:k> <urn:{}> .",
        "h".repeat(220),
        "l".repeat(221)
    );
    let extra = "<urn:j> <urn:k> <urn:t> .";
    let mut claims = format!("{g}\n{h}\n{extra}\n");
    for i in 0..6 {
        for pred in [&a[..], &b, "<urn:q>"] {
            claims.push_str(&format!("<urn:s{i}> {pred} <urn:v> .\n"));
        }
    }
    let query = |arm: &str| {
        format!(
            "SELECT DISTINCT ?s {{ {{ ?s {b} <urn:v> . {g} }} {arm} UNION {{ ?s <urn:q> <urn:v> . {h} }} }}"
        )
    };
    check_matches_at_control_size(
        &claims,
        &query(""),
        &[query(&format!("UNION {{ ?s {a} <urn:v> . {extra} }}"))],
        FrameControl::Distinct {
            predicate_counts: &[(&b, 1), ("<urn:q>", 5), (&a, 0)],
        },
    );
}

#[test]
fn zk_detached_search_keeps_the_short_witness_as_the_budget_grows() {
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    let keys = [IssuerKey {
        issuer: "urn:issuer:0".into(),
        verification_method: "urn:issuer:0#key".into(),
        key: Key::BbsMatches(key.public_key()),
    }];
    let doc = format!(
        "<urn:vc:0> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:vc:0> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:0> .\n\
         <urn:a> <http://a.org/{}> <urn:v> .\n<urn:a> <urn:p> <urn:v> .",
        "x".repeat(1900)
    );
    let long = doc.replace("<urn:a> <urn:p> <urn:v> .", "");
    let wallet = Wallet {
        zkrdf: [&long, &doc]
            .map(|data| sparq_zkrdf::Profile::Matches.issue(&key, data).unwrap())
            .to_vec(),
        ..Wallet::default()
    };
    let query = "SELECT DISTINCT ?s { ?s ?p <urn:v> }";
    let mut req = request(query, &keys, &[&ZkRdfMatches]);
    let mut size = None;
    for cap in [4000, 5000, 10000] {
        req.max_presentation_bytes = cap;
        let p = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
        assert_eq!(p.request_digest, req.digest().unwrap());
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![Some("<urn:a>".into())]]
            }
        );
        assert!(p.encode().len() <= cap as usize);
        assert_eq!(*size.get_or_insert(p.encode().len()), p.encode().len());
        assert!(
            !String::from_utf8(proof_bytes(&p))
                .unwrap()
                .contains("http://a.org/")
        );
        assert_eq!(
            verify(
                &ZkRdfMatches,
                &req,
                &p.encode(),
                &verifier(&Store::default())
            ),
            Ok(p)
        );
    }
    req.max_presentation_bytes = size.unwrap() as u32;
    let p = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
    assert_eq!(p.encode().len(), req.max_presentation_bytes as usize);
    assert_eq!(
        verify(
            &ZkRdfMatches,
            &req,
            &p.encode(),
            &verifier(&Store::default())
        ),
        Ok(p)
    );
    req.max_presentation_bytes -= 1;
    assert_eq!(
        prove(&ZkRdfMatches, &req, &wallet, &options()),
        Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
    );

    // One candidate uses a single long predicate.
    // Its native proof fits but the carrier needs the two-triple witness.
    let doc = doc.replace(
        "<urn:a> <urn:p> <urn:v> .",
        "<urn:a> <urn:p> <urn:x> .\n<urn:a> <urn:q> <urn:x> .",
    );
    let wallet = Wallet {
        zkrdf: vec![sparq_zkrdf::Profile::Matches.issue(&key, &doc).unwrap()],
        ..Wallet::default()
    };
    let query = "SELECT DISTINCT ?s { { ?s ?p <urn:v> } UNION { ?s <urn:p> ?x ; <urn:q> ?x } }";
    let mut req = request(query, &keys, &[&ZkRdfMatches]);
    req.max_presentation_bytes = 5000;
    let p = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
    let proof = String::from_utf8(proof_bytes(&p)).unwrap();
    assert!(!proof.contains("http://a.org/"));
    assert!(proof.contains("urn:p") && proof.contains("urn:q"));
    assert_eq!(
        verify(
            &ZkRdfMatches,
            &req,
            &p.encode(),
            &verifier(&Store::default())
        ),
        Ok(p)
    );
}

#[test]
fn zk_extended_wallet_failures_share_a_public_refusal_after_admission() {
    let (wallet, keys) = bank_with_matches();
    let refused = Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable);
    let available = ZkRdfMatches.available();
    let separate = ZkRdfMatches.separate_masks();
    for (method, query) in [
        (
            &ZkRdfAskV3 as &dyn ProofMethod,
            "ASK { ?s <https://bank.example/vocab#amount> ?v }",
        ),
        (
            &ZkRdfMatches,
            "SELECT ?s { ?s <https://bank.example/vocab#amount> ?v }",
        ),
        (
            &available,
            "SELECT ?s { ?s <https://bank.example/vocab#amount> ?v }",
        ),
        (
            &separate,
            "SELECT ?s { ?s <https://bank.example/vocab#amount> ?v }",
        ),
    ] {
        let mut req = request(query, &keys, &[method]);
        let p = prove(method, &req, &wallet, &options()).unwrap();
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default())),
            Ok(p.clone())
        );
        assert_eq!(
            prove(method, &req, &Wallet::default(), &options()),
            Err(refused)
        );
        // Refused from the request alone, whatever the wallet holds.
        req.commitment = Some([0; 32]);
        for wallet in [&wallet, &Wallet::default()] {
            assert_eq!(
                prove(method, &req, wallet, &options()),
                Err(Rejection::InvalidRequest)
            );
        }
        req.commitment = None;
        req.max_presentation_bytes = (p.encode().len() - 1) as u32;
        assert_eq!(prove(method, &req, &wallet, &options()), Err(refused));
        assert_eq!(
            verify(method, &req, &p.encode(), &verifier(&Store::default())),
            Err(Rejection::PresentationSize)
        );
        req.max_presentation_bytes = 100;
        assert_eq!(prove(method, &req, &wallet, &options()), Err(refused));
    }
}

#[test]
fn zk_unavailable_issuer_cannot_change_a_fixed_offer() {
    use sparq_zkrdf::{Profile, bbs::SecretKey};

    let (mut wallet, mut keys) = bank_with_matches();
    let wrong_issuer = SecretKey::generate();
    let wrong_suite = SecretKey::generate();
    keys.extend([
        IssuerKey {
            issuer: "urn:registry".into(),
            verification_method: "urn:registry#key".into(),
            key: Key::BbsMatches(wrong_issuer.public_key()),
        },
        IssuerKey {
            issuer: ISSUER.into(),
            verification_method: "urn:bank:ask".into(),
            key: Key::Bbs(wrong_suite.public_key()),
        },
    ]);
    // Keep the request, signing keys, document lengths and issuer values
    // fixed. A smaller subject from either unrelated graph would win LIMIT.
    let extra = DOCUMENT.replace("2026-07", "2026-01");
    assert_eq!(extra.len(), DOCUMENT.len());
    let unrelated =
        [&wrong_issuer, &wrong_suite].map(|key| Profile::Matches.issue(key, &extra).unwrap());
    let base = wallet.zkrdf.clone();
    let separate = ZkRdfMatches.separate_masks();
    let available = ZkRdfMatches.available();
    for q in [
        "SELECT ?s { ?s <https://bank.example/vocab#amount> ?v } LIMIT 1",
        "CONSTRUCT { ?s <urn:amount> ?v } WHERE { ?s <https://bank.example/vocab#amount> ?v }",
    ] {
        let req = request(q, &keys, &[&ZkRdfMatches]);
        wallet.zkrdf.clone_from(&base);
        let mut expected = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
        let bytes = expected.encode().len();
        expected.commitment = [0; 32];
        expected.proof.clear();
        for method in [&ZkRdfMatches as &dyn ProofMethod, &available, &separate] {
            wallet.zkrdf = unrelated.to_vec();
            assert_eq!(
                prove(method, &req, &wallet, &options()),
                Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
            );
            wallet.zkrdf.extend_from_slice(&base);
            let mut p = prove(method, &req, &wallet, &options()).unwrap();
            let wire = p.encode();
            assert_eq!(wire.len(), bytes);
            let store = Store::default();
            let v = verifier(&store);
            let mut bad = p.clone();
            edit_proof(&mut bad, |value| value["view"][0]["issuer"] = 1.into());
            assert!(verify(&ZkRdfMatches, &req, &bad.encode(), &v).is_err());
            assert_eq!(verify(&ZkRdfMatches, &req, &wire, &v), Ok(p.clone()));
            assert_eq!(
                verify(&ZkRdfMatches, &req, &wire, &v),
                Err(Rejection::Replay)
            );
            p.commitment = [0; 32];
            p.proof.clear();
            assert_eq!(p, expected);
        }
    }
}

#[test]
fn compact_matches_evaluate_shown_terms_and_hide_the_filtered_amount() {
    let (mut wallet, mut keys) = bank_with_matches();
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    let compact = sparq_zkrdf::Profile::CompactMatches;
    wallet.zkrdf.push(compact.issue(&key, DOCUMENT).unwrap());
    keys.push(IssuerKey {
        issuer: "https://bank.example/".into(),
        verification_method: "urn:bank:compact".into(),
        key: Key::BbsCompactMatches(key.public_key()),
    });
    let declaration = ZkRdfCompactMatches.declaration();
    assert_eq!(
        declaration.iri,
        "urn:sparq:vcq:method:zkrdf-matches:compact-v1"
    );
    assert_eq!(declaration.suite, "zkrdf-matches-bbs-sha256-compact-v1");
    assert_eq!(declaration.mode, Mode::Hidden);
    let methods: [&dyn ProofMethod; 2] = [&ZkRdfMatches, &ZkRdfCompactMatches];
    let query = "SELECT ?i ?host {
        ?s <https://bank.example/vocab#amount> ?n FILTER(?n >= 1300)
        ?c <https://www.w3.org/2018/credentials#issuer> ?i
        FILTER(isIRI(?i) && STRSTARTS(STR(?i), 'https:'))
        BIND(STRBEFORE(STRAFTER(STR(?i), '//'), '/') AS ?host)
    }";
    let req = request(query, &keys, &methods);
    assert!(matches!(
        prove(&ZkRdfMatches, &req, &wallet, &options()),
        Err(Rejection::ZkRdf(_))
    ));
    let mut missing = req.clone();
    missing.keys.pop();
    assert_eq!(
        prove(&ZkRdfCompactMatches, &missing, &wallet, &options()),
        Err(Rejection::Issuer)
    );
    let available = ZkRdfCompactMatches.available();
    let separate = ZkRdfCompactMatches.separate_masks();
    let holders: [&dyn ProofMethod; 3] = [&ZkRdfCompactMatches, &available, &separate];
    for holder in holders {
        let p = prove(holder, &req, &wallet, &options()).unwrap();
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["i".into(), "host".into()],
                rows: vec![vec![
                    Some("<https://bank.example/>".into()),
                    Some("\"bank.example\"".into())
                ]],
            }
        );
        let store = Store::default();
        let v = verifier(&store);
        let refused = |bad: &AnswerPresentation, error| {
            assert_eq!(
                verify(&ZkRdfCompactMatches, &req, &bad.encode(), &v),
                Err(error)
            );
        };
        let mut bad = p.clone();
        edit_proof(&mut bad, |proof| {
            let proof = proof.as_object_mut().unwrap();
            assert!(proof.remove("range_proof").is_some());
        });
        refused(&bad, Rejection::InvalidProof);
        let mut bad = p.clone();
        let Answer::Select { rows, .. } = &mut bad.result else {
            unreachable!()
        };
        rows[0][1] = Some("\"other.example\"".into());
        refused(&bad, Rejection::ResultMismatch);
        let mut bad = p.clone();
        bad.method = ZkRdfMatches.declaration().iri.into();
        assert!(verify(&ZkRdfMatches, &req, &bad.encode(), &v).is_err());
        assert!(!String::from_utf8(p.encode()).unwrap().contains("1310"));
        assert_eq!(
            verify(&ZkRdfCompactMatches, &req, &p.encode(), &v),
            Ok(p.clone())
        );
        refused(&p, Rejection::Replay);
    }
}

#[test]
fn typed_matches_pin_the_suite_and_check_casts_at_both_endpoints() {
    let (mut wallet, mut keys) = bank_with_matches();
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    let typed = sparq_zkrdf::Profile::TypedMatches;
    wallet.zkrdf.push(typed.issue(&key, DOCUMENT).unwrap());
    keys.push(IssuerKey {
        issuer: "https://bank.example/".into(),
        verification_method: "urn:bank:typed".into(),
        key: Key::BbsTypedMatches(key.public_key()),
    });
    assert_eq!(
        ZkRdfTypedMatches.declaration().iri,
        "urn:sparq:vcq:method:zkrdf-matches:typed-v1"
    );
    assert_eq!(
        ZkRdfTypedMatches.declaration().suite,
        "zkrdf-matches-bbs-sha256-typed-v1"
    );
    assert_eq!(ZkRdfTypedMatches.declaration().mode, Mode::Hidden);
    let methods: [&dyn ProofMethod; 2] = [&ZkRdfMatches, &ZkRdfTypedMatches];
    let query = SELECT.replace("1300", "<http://www.w3.org/2001/XMLSchema#integer>(1300)");
    let req = request(&query, &keys, &methods);
    assert_eq!(
        prove(&ZkRdfMatches, &req, &wallet, &options()),
        Err(Rejection::ZkRdf(sparq_zkrdf::Error::UnsupportedComparison))
    );
    let mut missing = req.clone();
    missing.keys.pop();
    assert_eq!(
        prove(&ZkRdfTypedMatches, &missing, &wallet, &options()),
        Err(Rejection::Issuer)
    );
    let available = ZkRdfTypedMatches.available();
    let separate = ZkRdfTypedMatches.separate_masks();
    let holders: [&dyn ProofMethod; 3] = [&ZkRdfTypedMatches, &available, &separate];
    let mut sizes = Vec::new();
    for holder in holders {
        let p = prove(holder, &req, &wallet, &options()).unwrap();
        let store = Store::default();
        let v = verifier(&store);
        sizes.push(p.encode().len());
        let mut bad = p.clone();
        bad.commitment = [0; 32];
        let zero = bad.encode().len();
        bad.commitment = [255; 32];
        assert_eq!(bad.encode().len(), zero);
        let mut bad = p.clone();
        edit_proof(&mut bad, |proof| proof["ranges"] = serde_json::json!([]));
        assert_eq!(
            verify(&ZkRdfTypedMatches, &req, &bad.encode(), &v),
            Err(Rejection::InvalidProof)
        );
        let mut bad = p.clone();
        let Answer::Select { rows, .. } = &mut bad.result else {
            unreachable!()
        };
        rows[0][0] = Some("<urn:wrong>".into());
        assert_eq!(
            verify(&ZkRdfTypedMatches, &req, &bad.encode(), &v),
            Err(Rejection::ResultMismatch)
        );
        assert_eq!(p.result_kind, ResultKind::AuthenticatedMatches);
        assert_eq!(
            verify(&ZkRdfTypedMatches, &req, &p.encode(), &v),
            Ok(p.clone())
        );
        assert_eq!(
            verify(&ZkRdfTypedMatches, &req, &p.encode(), &v),
            Err(Rejection::Replay)
        );
    }
    assert!(sizes.windows(2).all(|p| p[0] == p[1]));
    let common = request(SELECT, &keys, &methods);
    for (method, other) in [(methods[0], methods[1]), (methods[1], methods[0])] {
        let mut p = prove(method, &common, &wallet, &options()).unwrap();
        p.method = other.declaration().iri.into();
        p.suite = other.declaration().suite.into();
        assert!(verify(other, &common, &p.encode(), &verifier(&Store::default())).is_err());
    }
}

#[test]
fn zk_ask_versions_pin_their_credentials_keys_and_envelopes() {
    let (wallet, keys) = bank_with_matches();
    let query = "ASK { ?s <https://bank.example/vocab#amount> ?v }";
    let methods: [&dyn ProofMethod; 3] = [&ZkRdf, &ZkRdfAskV3, &ZkRdfMatches];
    let req = request(query, &keys, &methods);
    assert_eq!(
        ZkRdfAskV3.declaration().iri,
        "urn:sparq:vcq:method:zkrdf:v3"
    );
    assert_eq!(ZkRdfAskV3.declaration().suite, "zkrdf-bbs-sha256-v2");
    for method in &methods[..2] {
        let method = *method;
        let p = prove(method, &req, &wallet, &options()).unwrap();
        let mut missing = req.clone();
        missing
            .keys
            .retain(|k| k.key.suite() != method.declaration().suite);
        assert_eq!(
            prove(method, &missing, &wallet, &options()),
            Err(Rejection::Issuer)
        );
        let store = Store::default();
        let v = verifier(&store);
        for other in methods {
            if other.declaration() == method.declaration() {
                continue;
            }
            let mut rebound = p.clone();
            rebound.method = other.declaration().iri.into();
            rebound.suite = other.declaration().suite.into();
            rebound.result_kind = other.declaration().result_kind;
            assert!(verify(other, &req, &rebound.encode(), &v).is_err());
        }
        assert_eq!(verify(method, &req, &p.encode(), &v), Ok(p.clone()));
        assert_eq!(
            verify(method, &req, &p.encode(), &v),
            Err(Rejection::Replay)
        );
    }
    let mut zero = req.clone();
    zero.max_result_size = 0;
    let p = prove(&ZkRdf, &zero, &wallet, &options()).unwrap();
    assert_eq!(p.encode(), serde_json::to_vec(&p).unwrap());
    assert_eq!(
        verify(&ZkRdf, &zero, &p.encode(), &verifier(&Store::default())),
        Ok(p)
    );
    assert_eq!(
        prove(&ZkRdfAskV3, &zero, &wallet, &options()),
        Err(Rejection::ResultSize)
    );
    let (original, mut keys) = bank();
    let pk = keys
        .iter()
        .find_map(|k| {
            if let Key::Bbs(pk) = k.key {
                Some(pk)
            } else {
                None
            }
        })
        .unwrap();
    keys.push(IssuerKey {
        issuer: "https://bank.example/".into(),
        verification_method: "urn:bank:other".into(),
        key: Key::BbsAskV3(pk),
    });
    let offer = request(query, &keys, &methods);
    assert_eq!(
        prove(&ZkRdfAskV3, &offer, &original, &options()),
        Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
    );
}

#[test]
fn original_ask_refuses_new_carrier_variants_before_the_digest() {
    let (wallet, keys) = bank_with_matches();
    let req = request(POSITIVE, &keys, &[&ZkRdf]);
    let p = prove(&ZkRdf, &req, &wallet, &options()).unwrap();
    let store = Store::default();
    let v = verifier(&store);
    for stale in [false, true] {
        let mut bad = p.clone();
        if stale {
            bad.request_digest[0] ^= 1;
            assert_eq!(
                verify(&ZkRdf, &req, &bad.encode(), &v),
                Err(Rejection::RequestDigest)
            );
        }
        let mut kind = bad.clone();
        kind.result_kind = ResultKind::AuthenticatedMatches;
        bad.result = Answer::Construct {
            nquads: String::new(),
        };
        for changed in [kind, bad] {
            assert_eq!(
                verify(&ZkRdf, &req, &changed.encode(), &v),
                Err(Rejection::Malformed)
            );
        }
    }
    assert_eq!(verify(&ZkRdf, &req, &p.encode(), &v), Ok(p));
    let req = request(SELECT, &keys, &[&ZkRdfMatches]);
    let p = prove(&ZkRdfMatches, &req, &wallet, &options()).unwrap();
    assert_eq!(
        verify(
            &ZkRdfMatches,
            &req,
            &p.encode(),
            &verifier(&Store::default())
        ),
        Ok(p)
    );
}

#[test]
fn zk_detached_bag_uses_the_remaining_envelope_budget_for_the_same_offer() {
    let keys = [1, 2].map(|n| sparq_zkrdf::bbs::SecretKey::from_bytes(&[n; 32]).unwrap());
    let issuers = [0, 1].map(|i| IssuerKey {
        issuer: format!("urn:issuer:{i}"),
        verification_method: format!("urn:issuer:{i}#key"),
        key: Key::BbsMatches(keys[i].public_key()),
    });
    let mut wallet = Wallet::default();
    for (i, pred) in ["p", "q"].into_iter().enumerate() {
        let doc = format!(
            "<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
             <urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:{i}> .\n\
             <urn:a> <urn:{pred}> <urn:v> ."
        );
        wallet
            .zkrdf
            .push(sparq_zkrdf::Profile::Matches.issue(&keys[i], &doc).unwrap());
    }
    let mut req = request("SELECT ?s { ?s ?p <urn:v> }", &issuers, &[&ZkRdfMatches]);
    let expected = |n| Answer::Select {
        variables: vec!["s".into()],
        rows: vec![vec![Some("<urn:a>".into())]; n],
    };
    let check = |req: &Request, wallet: &Wallet, n| {
        let p = prove(&ZkRdfMatches, req, wallet, &options()).unwrap();
        assert_eq!(p.result, expected(n));
        let mut changed = p.clone();
        changed.result = expected(3 - n);
        let store = Store::default();
        let v = verifier(&store);
        assert!(verify(&ZkRdfMatches, req, &changed.encode(), &v).is_err());
        let bytes = p.encode();
        assert_eq!(verify(&ZkRdfMatches, req, &bytes, &v), Ok(p));
        bytes.len() as u32
    };
    req.max_result_size = 2;
    let full = check(&req, &wallet, 2);
    req.max_result_size = 1;
    let single = check(&req, &wallet, 1);
    assert!(full > single);
    req.max_result_size = 2;
    for _ in 0..2 {
        req.max_presentation_bytes = single;
        assert_eq!(check(&req, &wallet, 1), single);
        req.max_presentation_bytes -= 1;
        assert_eq!(
            prove(&ZkRdfMatches, &req, &wallet, &options()),
            Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
        );
        req.max_presentation_bytes = full;
        assert_eq!(check(&req, &wallet, 2), full);
        wallet.zkrdf.reverse();
    }
}

#[test]
fn typed_timestamp_matches_hide_the_operand_and_preserve_construct_terms() {
    let secret = sparq_zkrdf::bbs::SecretKey::generate();
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:bank:typed".into(),
        key: Key::BbsTypedMatches(secret.public_key()),
    }];
    let method = &ZkRdfTypedMatches;
    let pattern = r#"{ ?s <urn:at> ?t
        FILTER (xsd:dateTime("2024-03-01T00:00:00+01:00"^^xsd:dateTimeStamp) <= ?t &&
                ?t < xsd:dateTime("2024-02-29T23:00:02Z"^^xsd:dateTime)) }"#;
    let prefix = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    let select = format!("{prefix} SELECT ?s {pattern} GROUP BY ?s");
    let construct = format!("{prefix} CONSTRUCT {{ ?s <urn:seen> ?t }} WHERE {pattern}");
    let mut size = None;
    let mut previous_graph = None;
    for (time, datatype) in [
        ("2024-02-29T23:00:00Z", "dateTime"),
        ("2024-03-01T00:00:00+01:00", "dateTimeStamp"),
        ("2024-02-29T23:00:02Z", "dateTime"),
    ] {
        let data = format!(
            r#"{DOCUMENT}<urn:account> <urn:at> "{time}"^^<http://www.w3.org/2001/XMLSchema#{datatype}> ."#
        );
        let graph = sparq_core::Graph::load_str(&data, "nt").unwrap();
        let wallet = Wallet {
            zkrdf: vec![
                sparq_zkrdf::Profile::TypedMatches
                    .issue(&secret, &data)
                    .unwrap(),
            ],
            ..Wallet::default()
        };
        let req = request(&select, &keys, &[method]);
        let plain = sparq_engine::query(&graph, &select).unwrap();
        let result = prove(method, &req, &wallet, &options());
        if time == "2024-02-29T23:00:02Z" {
            assert!(plain.rows.is_empty());
            assert_eq!(
                result,
                Err(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
            );
            continue;
        }
        let p = result.unwrap();
        assert_eq!(plain.rows.len(), 1);
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![Some(plain.rows[0][0].as_ref().unwrap().to_string())]],
            }
        );
        let wire = p.encode();
        assert_eq!(*size.get_or_insert(wire.len()), wire.len());
        let inner: serde_json::Value = serde_json::from_slice(&proof_bytes(&p)).unwrap();
        let views: Vec<sparq_zkrdf::View> = serde_json::from_value(inner["view"].clone()).unwrap();
        let event = views[0]
            .statements
            .iter()
            .flatten()
            .find(|fact| fact[1].to_string() == "<urn:at>")
            .unwrap();
        assert_eq!(event[0].to_string(), "<urn:account>");
        assert!(matches!(event[2], oxrdf::Term::BlankNode(_)));
        assert!(!inner.to_string().contains(time));
        assert!(!String::from_utf8_lossy(&wire).contains(time));
        assert_eq!(inner["ranges"].as_array().unwrap().len(), 1);
        let store = Store::default();
        let v = verifier(&store);
        let mut changed = req.clone();
        changed.query = select.replace("2024-03-01T00:00:00+01:00", "2024-02-29T23:00:00Z");
        assert_eq!(
            verify(method, &changed, &wire, &v),
            Err(Rejection::RequestDigest)
        );
        assert_eq!(verify(method, &req, &wire, &v), Ok(p));

        // Equal instants do not make the disclosed RDF terms interchangeable.
        let req = request(&construct, &keys, &[method]);
        let p = prove(method, &req, &wallet, &options()).unwrap();
        let expected = sparq_engine::construct_ntriples(&graph, &construct).unwrap();
        assert!(expected.contains(time));
        assert_eq!(p.result, Answer::Construct { nquads: expected });
        if let Some(first) = previous_graph.replace(p.result.clone()) {
            let mut changed = p.clone();
            changed.result = first;
            assert_ne!(changed.result, p.result);
            assert_eq!(
                verify(method, &req, &changed.encode(), &v),
                Err(Rejection::ResultMismatch)
            );
        }
        assert_eq!(verify(method, &req, &p.encode(), &v), Ok(p));
    }
}

#[test]
fn equal_slice_interior_mask_fits_the_same_detached_frame() {
    let long = format!("<urn:{}>", "t".repeat(512));
    let left = format!("{{ VALUES ?s {{ :a }} :a :p ?y . ?k {long} ?m }}");
    let middle = "{ ?z :p ?s }";
    let right = format!("{{ VALUES ?s {{ :a }} :a :p :a . ?k {long} ?m }}");
    let query = |arms: &str| format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} }} LIMIT 1");
    check_matches_at_control_size(
        &format!("<urn:a> <urn:p> <urn:a> .\n<urn:k> {long} <urn:m> ."),
        &query(middle),
        &[
            query(&format!("{left} UNION {middle} UNION {right}")),
            query(&format!("{right} UNION {middle} UNION {left}")),
        ],
        FrameControl::Interior(&[]),
    );
}

#[test]
fn detached_masks_can_share_a_statement_across_two_ties() {
    let claims = "<urn:a> <urn:p> <urn:a> .\n<urn:b> <urn:p> <urn:b> .\n<urn:k> <urn:shared> <urn:v> .\n<urn:k> <urn:ownA> <urn:v> .\n<urn:k> <urn:ownB> <urn:v> .";
    let arms = "{ VALUES ?s { :a } ?s :p ?y . ?k :shared ?v }
        UNION { VALUES ?s { :a } ?z :p ?s . ?k :ownA ?v }
        UNION { VALUES ?s { :b } ?z :p ?s . ?k :ownB ?v }
        UNION { VALUES ?s { :b } ?s :p ?y . ?k :shared ?v }";
    check_matches_at_control_size(
        claims,
        "PREFIX : <urn:> SELECT DISTINCT ?s { ?s :p ?y . ?k :shared ?v }",
        &[
            format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} }} LIMIT 2"),
            format!("PREFIX : <urn:> SELECT ?s {{ {arms} }} GROUP BY ?s"),
        ],
        FrameControl::Interior(&[
            ("<urn:p>", 2),
            ("<urn:shared>", 1),
            ("<urn:ownA>", 0),
            ("<urn:ownB>", 0),
        ]),
    );
}

#[test]
fn detached_wallet_answer_has_priority_while_its_envelope_fits() {
    let secret = sparq_zkrdf::bbs::SecretKey::from_bytes(&[1; 32]).unwrap();
    // Make the wallet's answer more expensive than the first local
    // fallback. Both answers are legal for an unordered LIMIT.
    let extra = format!("<urn:{}>", "cost".repeat(96));
    let a = format!(
        "{DOCUMENT}<urn:a> <urn:p> <urn:a> .
        <urn:k> <urn:q> <urn:o> .
        <urn:d> <urn:r> <urn:o> .
        <urn:k> <urn:extra> {extra} ."
    );
    let b = format!("{DOCUMENT}<urn:k> <urn:walletMarker> <urn:m> .");
    let query = format!(
        "PREFIX : <urn:> SELECT DISTINCT ?s {{
        {{ VALUES ?s {{ :a }} ?x :p ?s . ?k :q :o . ?u :walletMarker ?v }}
        UNION {{ VALUES ?s {{ :a }} ?s :p ?y . ?k :q :o }}
        UNION {{ VALUES ?s {{ :a }} ?x :p ?s . ?k :q :o }}
        UNION {{ VALUES ?s {{ :c }} ?x :p :a . :k :extra {extra} }}
        UNION {{ VALUES ?s {{ :b }} :k :q ?y }}
        UNION {{ VALUES ?s {{ :d }} ?z :r :o }}
    }} LIMIT 2"
    );
    let graph = sparq_core::Graph::load_str(&format!("{a}\n{b}"), "nt").unwrap();
    let plain = sparq_engine::query(&graph, &query).unwrap();
    let preferred = Answer::Select {
        variables: vec!["s".into()],
        rows: plain
            .rows
            .into_iter()
            .map(|row| vec![row[0].as_ref().map(ToString::to_string)])
            .collect(),
    };
    let masks = ZkRdfMatches.separate_masks();
    let typed_masks = ZkRdfTypedMatches.separate_masks();
    let compact_masks = ZkRdfCompactMatches.separate_masks();
    let methods: [(&dyn ProofMethod, &dyn ProofMethod, _, _); 3] = [
        (
            &ZkRdfMatches,
            &masks,
            sparq_zkrdf::Profile::Matches,
            Key::BbsMatches(secret.public_key()),
        ),
        (
            &ZkRdfTypedMatches,
            &typed_masks,
            sparq_zkrdf::Profile::TypedMatches,
            Key::BbsTypedMatches(secret.public_key()),
        ),
        (
            &ZkRdfCompactMatches,
            &compact_masks,
            sparq_zkrdf::Profile::CompactMatches,
            Key::BbsCompactMatches(secret.public_key()),
        ),
    ];
    let answer = |last: &str| Answer::Select {
        variables: vec!["s".into()],
        rows: vec![vec![Some("<urn:a>".into())], vec![Some(last.into())]],
    };
    assert_eq!(preferred, answer("<urn:c>"));
    let fallback = answer("<urn:d>");
    for (method, holder, profile, key) in methods {
        let keys = [IssuerKey {
            issuer: ISSUER.into(),
            verification_method: "urn:bank:matches".into(),
            key,
        }];
        let mut wallet = Wallet {
            zkrdf: vec![
                profile.issue(&secret, &a).unwrap(),
                profile.issue(&secret, &b).unwrap(),
            ],
            ..Wallet::default()
        };
        let mut req = request(&query, &keys, &[method]);
        req.max_result_size = 2;
        let full = prove(holder, &req, &wallet, &options()).unwrap();
        assert_eq!(full.result, preferred);
        let cap = full.encode().len();
        for _ in 0..2 {
            for (limit, expected) in [(cap, &preferred), (cap - 1, &fallback)] {
                req.max_presentation_bytes = limit.try_into().unwrap();
                let mut p = prove(holder, &req, &wallet, &options()).unwrap();
                assert_eq!(&p.result, expected);
                let wire = p.encode();
                assert_eq!(wire.len() == cap, limit == cap);
                assert_eq!(
                    verify(method, &req, &wire, &verifier(&Store::default())),
                    Ok(p.clone())
                );
                p.result = if limit == cap {
                    fallback.clone()
                } else {
                    preferred.clone()
                };
                assert!(verify(method, &req, &p.encode(), &verifier(&Store::default())).is_err());
            }
            wallet.zkrdf.reverse();
        }
    }
}

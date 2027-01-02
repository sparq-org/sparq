use super::*;
use crate::{
    capacity::{Bounds, OpeningProfile},
    codegen,
    credential::assemble_dataset,
    envelope_policy::canonical_set_root,
    interp::{evaluate_dataset, ResultValue, Trace},
    lower::lower,
    statement::EnvelopeInputs,
    witness,
};
use sparq_zk_compose::driver::{DriverError, ProgramProver};

const BYTES: EcdsaBounds = EcdsaBounds {
    document_bytes: 1080,
    config_bytes: 597,
};
const QUERY: &str =
    "ASK { <did:example:abcdefgh> <https://www.w3.org/ns/credentials/examples#alumniOf> ?school }";

const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 2,
};

fn plan(bytes: EcdsaBounds) -> crate::plan::Plan {
    lower(QUERY, BOUNDS)
        .unwrap()
        .with_opening_profile(OpeningProfile::EcdsaRdfc2019(bytes))
}

fn hex<const N: usize>(s: &str) -> [u8; N] {
    assert_eq!(s.len(), N * 2);
    std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
}

// W3C VC DI ECDSA, Appendix A.1. The compressed point is the published
// Multikey after decoding base58btc and removing the P-256 multicodec.
fn vector() -> (Credential, TrustMember) {
    let key = hex("0360fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6");
    let credential = Credential {
        document: include_str!("../../sparq-zk/tests/fixtures/w3c-di-vectors/credential.nq").into(),
        proof_config: include_str!(
            "../../sparq-zk/tests/fixtures/w3c-di-vectors/ecdsa-rdfc-2019.proof-config.nq"
        )
        .into(),
        key,
        signature: hex(concat!(
            "1cb4290918ffb04a55ff7ae1e55e316a9990fda8eec67325eac7fcbf2ddf9dd2",
            "b06716a657e72b284c9604df3a172ecbf06a1a475b49ac807b1d9162df855636"
        )),
    };
    let member = TrustMember {
        issuer: NamedNode::new("https://vc.example/issuers/5678").unwrap(),
        verification_method: NamedNode::new("did:key:zDnaepBuvsQ8cpsWrVKw8fbpGpvPeNSjVPTWoq6cRqaYzBKVP#zDnaepBuvsQ8cpsWrVKw8fbpGpvPeNSjVPTWoq6cRqaYzBKVP").unwrap(),
        key,
    };
    (credential, member)
}

#[test]
fn opening_normalizes_only_the_circuit_signature() {
    let (mut credential, member) = vector();
    let leaves = [member.digest().unwrap()];
    let low = hex(concat!(
        "1cb4290918ffb04a55ff7ae1e55e316a9990fda8eec67325eac7fcbf2ddf9dd2",
        "4f98e958a818d4d8b369fb20c5e8d133cc7ce0664bcdf204789c39601cddcf1b"
    ));
    let hash = hex(concat!(
        "3a8a522f689025727fb9d1f0fa99a618da023e8494ac74f51015d009d35abc2e",
        "517744132ae165a5349155bef0bb0cf2258fff99dfe1dbd914b938d775a36017"
    ));
    for signature in [credential.signature, low] {
        credential.signature = signature;
        let opened = credential.open(BYTES, &leaves).unwrap();
        assert_eq!(opened.normalized, low);
        assert_eq!(opened.disclosure.signature, signature);
        assert_eq!(opened.disclosure.hash_data, hash);
    }
}

#[test]
fn exact_bounds_and_identity_are_required() {
    let (c, mut member) = vector();
    let leaves = [member.digest().unwrap()];
    let opened = c.open(BYTES, &leaves).unwrap();
    assert_eq!(opened.quads.len(), 8);
    assert_eq!(opened.disclosure.signature, c.signature);
    assert_ne!(opened.normalized, c.signature);
    for (bytes, name) in [
        (
            EcdsaBounds {
                document_bytes: 1079,
                ..BYTES
            },
            "document",
        ),
        (
            EcdsaBounds {
                config_bytes: 596,
                ..BYTES
            },
            "config",
        ),
    ] {
        assert_ne!(plan(bytes).hash(), plan(BYTES).hash());
        assert!(
            matches!(c.open(bytes,&leaves), Err(Error::Capacity(e)) if e == format!("ecdsa-rdfc-2019 {name} bytes"))
        );
    }
    member.verification_method = NamedNode::new("urn:other").unwrap();
    assert!(c.open(BYTES, &[member.digest().unwrap()]).is_err());
    for mutate in [
        (|c: &mut Credential| c.signature[0] ^= 1) as fn(&mut Credential),
        |c| c.key[0] ^= 1,
        |c| c.document = c.document.replace("School", "school"),
        |c| c.proof_config = c.proof_config.replace("2023", "2024"),
    ] {
        let mut bad = c.clone();
        mutate(&mut bad);
        assert!(matches!(bad.open(BYTES, &leaves), Err(Error::Invalid(_))));
    }
}

#[test]
fn equivalent_signatures_still_identify_one_document() {
    let (credential, member) = vector();
    let leaves = [member.digest().unwrap()];
    let first = credential.open(BYTES, &leaves).unwrap();
    // The vector and its low-S equivalent disclose different valid signatures.
    let mut other = credential.clone();
    other.signature = first.normalized;
    let second = other.open(BYTES, &leaves).unwrap();
    assert_ne!(first.disclosure.signature, second.disclosure.signature);
    assert_eq!(
        verify_disclosures(&[first.disclosure, second.disclosure], &[member]).unwrap_err(),
        Error::DuplicateCredential
    );
    let plan = lower(
        QUERY,
        Bounds {
            credentials: 2,
            ..BOUNDS
        },
    )
    .unwrap()
    .with_opening_profile(OpeningProfile::EcdsaRdfc2019(BYTES));
    assert!(matches!(
        open(&plan, &leaves, &[credential, other], [3; 32]),
        Err(Error::DuplicateCredential)
    ));
}

#[test]
fn signed_string_uses_the_shared_equality_rule() {
    let (credential, member) = vector();
    let credentials = [credential];
    let leaves = [member.digest().unwrap()];
    let data = open(&plan(BYTES), &leaves, &credentials, [3; 32]).unwrap();
    let dataset = assemble_dataset(&data.cells, &data.issuers, [7; 32]).unwrap();
    // Negation distinguishes unequal values from an expression error.
    for (rhs, expected) in [
        (r#""The School of Examples""#, false),
        (r#""Another school""#, true),
        ("1", true),
    ] {
        let query = QUERY.replace(" }", &format!(" FILTER(!(?school = {rhs})) }}"));
        let plan = lower(&query, BOUNDS)
            .unwrap()
            .with_opening_profile(OpeningProfile::EcdsaRdfc2019(BYTES));
        let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
    }
}

#[test]
fn signed_hidden_iris_order_the_released_predicates() {
    let (credential, member) = vector();
    let credentials = [credential];
    let leaves = [member.digest().unwrap()];
    let plan = lower("SELECT ?p { ?s ?p ?v } ORDER BY ?v LIMIT 2", BOUNDS)
        .unwrap()
        .with_opening_profile(OpeningProfile::EcdsaRdfc2019(BYTES));
    let data = open(&plan, &leaves, &credentials, [3; 32]).unwrap();
    let dataset = assemble_dataset(&data.cells, &data.issuers, [7; 32]).unwrap();
    let mut trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    let answer = trace
        .release(&plan, &data.vocabulary, &SuiteEncoder)
        .unwrap();
    // The subject's did: IRI precedes the issuer's https://vc.example IRI,
    // then the two rdf:type objects and the literals.
    let predicates = ["credentialSubject", "issuer"].map(|name| {
        let iri = NamedNode::new(format!("https://www.w3.org/2018/credentials#{name}")).unwrap();
        vec![Some(Term::NamedNode(iri))]
    });
    assert_eq!(
        answer,
        crate::answer::Answer::Select {
            variables: vec!["p".into()],
            rows: predicates.into(),
        }
    );
    assert_eq!(answer.encode_for_plan(&plan).unwrap(), trace.result);
}

#[test]
fn construct_releases_the_signed_literal_and_renders_its_blank_label() {
    let (credential, member) = vector();
    let credentials = [credential];
    let set = canonical_set_root(&[member.digest().unwrap()]).unwrap();
    let mut envelope = EnvelopeInputs::issuer_only(set.root);
    envelope.issuer_depth = set.depth;
    let query = QUERY.replace("ASK", "CONSTRUCT { _:n <urn:school> ?school } WHERE");
    let plan = lower(&query, BOUNDS)
        .unwrap()
        .with_opening_profile(OpeningProfile::EcdsaRdfc2019(BYTES));
    let data = open(&plan, &set.members, &credentials, [3; 32]).unwrap();
    let dataset = assemble_dataset(&data.cells, &data.issuers, [7; 32]).unwrap();
    let mut trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    let answer = trace
        .release(&plan, &data.vocabulary, &SuiteEncoder)
        .unwrap();
    assert_eq!(
        answer,
        crate::answer::Answer::Construct {
            ntriples: "_:c14n0 <urn:school> \"The School of Examples\" .\n".into()
        }
    );
    assert_eq!(answer.encode_for_plan(&plan).unwrap(), trace.result);
    let input =
        witness::render_ecdsa(&plan, &data, &trace, [7; 32], [3; 32], &envelope, None).unwrap();
    assert!(input.contains("labels = [[1, 0], [0, 0]]"));
}

#[test]
fn exact_slot_limit_applies_inside_a_larger_bucket() {
    let (c, member) = vector();
    let limits = plan(BYTES).with_credential_quad_bounds(&[7]).unwrap();
    assert_eq!(limits.credential_quad_capacities(), [8]);
    assert!(matches!(
        open(&limits, &[member.digest().unwrap()], &[c], [3; 32]),
        Err(Error::Capacity(reason)) if reason == "per-credential quad count"
    ));
}

#[test]
#[ignore = "requires pinned nargo and bb"]
fn w3c_rdfc_opening_and_query_controls() {
    let Some(gate) = crate::support::gate("w3c_rdfc_opening_and_query_controls", &["nargo", "bb"])
    else {
        return;
    };
    let (c, member) = vector();
    let other = TrustMember {
        issuer: NamedNode::new("urn:other").unwrap(),
        ..member.clone()
    };
    let set = canonical_set_root(&[other.digest().unwrap(), member.digest().unwrap()]).unwrap();
    let mut envelope = EnvelopeInputs::issuer_only(set.root);
    envelope.issuer_depth = set.depth;
    let plan = plan(BYTES);
    let credentials = [c];
    let mut data = open(&plan, &set.members, &credentials, [3; 32]).unwrap();
    let dataset = assemble_dataset(&data.cells, &data.issuers, [7; 32]).unwrap();
    let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
    let dir = tempfile::tempdir().unwrap();
    let driver = program(&plan, dir.path());
    let render = |data: &Dataset<'_>, t: &Trace| {
        witness::render_ecdsa(&plan, data, t, [7; 32], [3; 32], &envelope, None).unwrap()
    };
    let input = render(&data, &trace);
    driver.execute(&input, "w3c").unwrap();
    let artifact = driver.compile().unwrap();
    let gates = crate::support::live_tool(&gate, "bb")
        .args(["gates", "-s", "ultra_honk", "-b"])
        .arg(artifact)
        .output()
        .unwrap();
    assert!(gates.status.success());
    eprintln!("RDFC gates {}", String::from_utf8_lossy(&gates.stdout));
    let reject = |bad: String, name: &str, reason: &str| {
        assert_ne!(input, bad);
        let err = driver.execute(&bad, name).unwrap_err();
        assert!(
            matches!(&err,DriverError::Tool {tool,stderr} if tool=="nargo execute" && stderr.contains(reason)),
            "{name}: {err}"
        );
    };
    let mut altered = trace.clone();
    altered.result = ResultValue::Ask(false);
    reject(render(&data, &altered), "result", "ASK result");
    reject(
        input.replace("document = [60,", "document = [59,"),
        "document",
        "RDFC token",
    );
    reject(
        input.replace("signature = [28,", "signature = [29,"),
        "signature",
        "RDFC signature",
    );
    reject(
        input.replace(", x = [96,", ", x = [97,"),
        "key",
        "RDFC issuer authorization",
    );
    reject(
        input.replace("counts = [8]", "counts = [9]"),
        "added",
        "per-credential quad count",
    );
    // Change the lexical hint and its signed bytes together. Token parsing
    // still succeeds, so this exercises the document digest in the signature.
    let mut altered_doc = credentials[0].clone();
    altered_doc.document = altered_doc.document.replace("School", "school");
    data.openings[0].credential = &altered_doc;
    data.openings[0].quads = parse(&altered_doc.document).unwrap();
    reject(render(&data, &trace), "document_and_hint", "RDFC signature");
    data.openings[0].quads = parse(&credentials[0].document).unwrap();
    let mut altered_config = credentials[0].clone();
    altered_config.proof_config = altered_config.proof_config.replace("2023", "2024");
    data.openings[0].credential = &altered_config;
    let old_created = data.openings[0].created.replace(
        oxrdf::Literal::new_typed_literal("2024-02-24T23:36:38Z", oxrdf::vocab::xsd::DATE_TIME)
            .into(),
    );
    reject(render(&data, &trace), "config_and_hint", "RDFC signature");
    // A configuration and hint without a time zone fail before the signature.
    let mut local_config = credentials[0].clone();
    local_config.proof_config = local_config
        .proof_config
        .replace("23:36:38Z\"", "23:36:38\"");
    data.openings[0].credential = &local_config;
    data.openings[0].created = Some(
        oxrdf::Literal::new_typed_literal("2023-02-24T23:36:38", oxrdf::vocab::xsd::DATE_TIME)
            .into(),
    );
    reject(render(&data, &trace), "local_created", "RDFC created");
    data.openings[0].created = old_created;
    data.openings[0].credential = &credentials[0];
    data.openings[0].quads.swap(0, 1);
    reject(render(&data, &trace), "reordered", "RDFC token");
    data.openings[0].quads.swap(0, 1);
    altered = trace.clone();
    altered.tables[0].rows[0][0].enc[31] ^= 1;
    reject(render(&data, &altered), "table", "scan");
    // Omit a non-matching quad with valid count and padding. The cursor
    // must still reach the end of the original signed document.
    data.openings[0].quads.pop().unwrap();
    data.cells[0].quads.pop().unwrap();
    reject(render(&data, &trace), "dropped", "RDFC complete input");
    crate::support::complete(gate);
}

fn program(plan: &crate::plan::Plan, dir: &std::path::Path) -> ProgramProver {
    let package = codegen::generate(plan).unwrap();
    for (name, contents) in &package.files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    std::os::unix::fs::symlink(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk")
            .canonicalize()
            .unwrap(),
        dir.join("zk"),
    )
    .unwrap();
    ProgramProver::new(dir, &package.name).unwrap()
}

const PAIR_BYTES: EcdsaBounds = EcdsaBounds {
    document_bytes: 384,
    config_bytes: 512,
};

fn pair_plan() -> crate::plan::Plan {
    lower(
        "ASK {}",
        Bounds {
            credentials: 2,
            quads_per_credential: 4,
            rows_per_table: 1,
        },
    )
    .unwrap()
    .with_opening_profile(OpeningProfile::EcdsaRdfc2019(PAIR_BYTES))
}

fn issue(issuer: &str, day: u8, subject: &str, extra: &str) -> (Credential, TrustMember) {
    let created = format!("2026-01-{day:02}T00:00:00Z");
    issue_at(issuer, &created, subject, extra)
}

fn issue_at(issuer: &str, created: &str, subject: &str, extra: &str) -> (Credential, TrustMember) {
    use p256::ecdsa::{signature::Signer, SigningKey};
    let key = SigningKey::from_slice(&[9; 32]).unwrap();
    let member = TrustMember {
        issuer: NamedNode::new(issuer).unwrap(),
        verification_method: NamedNode::new(format!("{issuer}#key")).unwrap(),
        key: key
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .try_into()
            .unwrap(),
    };
    let text = format!(concat!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <{}> .\n",
        "<{}> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .\n",
        "<urn:vc> <{}> <urn:t> .\n"
    ), issuer, subject, extra);
    let quads = sparq_canon::parse_nquads(&text).unwrap();
    let document = sparq_canon::canonicalize_quads_appendix_a_with::<Sha256>(&quads, None).unwrap();
    let proof_config = configuration(&member.verification_method, Some(created));
    let signature: Signature = key.sign(&hash_data(&document, &proof_config));
    (
        Credential {
            document,
            proof_config,
            key: member.key,
            signature: signature.to_bytes().into(),
        },
        member,
    )
}

#[test]
fn rdfc_creation_time_requires_a_time_zone() {
    for created in [
        "2026-12-01T12:00:00Z",
        "2026-12-01T12:00:00+01:00",
        "2026-12-01T12:00:00-14:00",
        "2024-02-29T24:00:00Z",
    ] {
        let (c, member) = issue_at("urn:i", created, "urn:vc", "urn:claim");
        c.open(PAIR_BYTES, &[member.digest().unwrap()])
            .unwrap_or_else(|e| panic!("{created}: {e}"));
    }
    for created in [
        "2026-12-01T12:00:00",
        "2024-02-29T24:00:00",
        "2026-12-01T12:00:00.5",
    ] {
        let (c, member) = issue_at("urn:i", created, "urn:vc", "urn:claim");
        assert!(
            matches!(
                c.open(PAIR_BYTES, &[member.digest().unwrap()]),
                Err(Error::Invalid(s)) if s == "RDFC created"
            ),
            "{created}"
        );
    }
}

#[test]
fn rdfc_identity_uses_the_document_even_when_created_changes() {
    let (first, member) = issue("urn:i", 1, "urn:vc", "urn:claim");
    let (second, _) = issue("urn:i", 2, "urn:vc", "urn:claim");
    let leaves = [member.digest().unwrap()];
    let a = first.open(PAIR_BYTES, &leaves).unwrap().disclosure;
    let b = second.open(PAIR_BYTES, &leaves).unwrap().disclosure;
    assert_ne!(a.message(), b.message());
    assert_ne!(a.signature, b.signature);
    assert_eq!(a.content(), b.content());
    assert_eq!(
        a.content(),
        <Word>::from(Sha256::digest(first.document.as_bytes()))
    );
    assert_eq!(
        verify_disclosures(&[a, b], std::slice::from_ref(&member)).unwrap_err(),
        Error::DuplicateCredential
    );
    assert!(matches!(
        open(&pair_plan(), &leaves, &[first.clone(), second], [3; 32]),
        Err(Error::DuplicateCredential)
    ));

    let (other, _) = issue(
        "urn:i",
        1,
        "urn:vc",
        "https://www.w3.org/2018/credentials#credentialSubject",
    );
    let pair = [first.clone(), other];
    let good = open(&pair_plan(), &leaves, &pair, [3; 32]).unwrap();
    let signatures: Vec<_> = good.openings.iter().map(|o| o.disclosure.clone()).collect();
    verify_disclosures(&signatures, std::slice::from_ref(&member)).unwrap();

    let (other, other_member) = issue("urn:j", 1, "urn:vc", "urn:claim");
    open(
        &pair_plan(),
        &[leaves[0], other_member.digest().unwrap()],
        &[first, other],
        [3; 32],
    )
    .unwrap();
    // An actual document contains its issuer triple. Exercise the equal
    // content / different issuer branch independently of serialization.
    let mut seen = CredentialIdentities::default();
    for issuer in [member.issuer, other_member.issuer] {
        seen.insert(issuer, signatures[0].content()).unwrap();
    }
}

#[test]
fn rdfc_admission_checks_all_signed_rows_without_a_scan() {
    let (wrong_root, member) = issue("urn:i", 1, "urn:other", "urn:claim");
    let (reserved, _) = issue("urn:i", 1, "urn:vc", crate::credential::VERIFIED_ISSUER);
    let leaves = [member.digest().unwrap()];
    assert!(
        matches!(open(&pair_plan(), &leaves, &[wrong_root], [3; 32]),
        Err(Error::Invalid(s)) if s == "credentialSubject absent on credential root")
    );
    assert!(matches!(open(&pair_plan(), &leaves, &[reserved], [3; 32]),
        Err(Error::Excluded(s)) if s == "credential verifiedIssuer assertion"));
}

#[test]
#[ignore = "requires pinned nargo"]
fn rdfc_admission_in_generated_program() {
    let Some(gate) = crate::support::gate("rdfc_admission_in_generated_program", &["nargo"]) else {
        return;
    };
    let plan = pair_plan();
    let (first, member) = issue("urn:i", 1, "urn:vc", "urn:claim");
    let leaves = [member.digest().unwrap()];
    let set = canonical_set_root(&leaves).unwrap();
    let mut envelope = EnvelopeInputs::issuer_only(set.root);
    envelope.issuer_depth = set.depth;
    let (other, _) = issue("urn:i", 2, "urn:vc", "urn:different");
    let valid = [first, other];
    let mut data = open(&plan, &leaves, &valid, [3; 32]).unwrap();
    let dataset = assemble_dataset(&data.cells, &data.issuers, [7; 32]).unwrap();
    let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let driver = program(&plan, dir.path());
    let cases = [
        ("valid", valid[1].clone(), None),
        (
            "created",
            issue("urn:i", 2, "urn:vc", "urn:claim").0,
            Some("duplicate credential content"),
        ),
        (
            "misplaced",
            issue("urn:i", 2, "urn:other", "urn:claim").0,
            Some("credentialSubject absent on credential root"),
        ),
        (
            "reserved",
            issue("urn:i", 2, "urn:vc", crate::credential::VERIFIED_ISSUER).0,
            Some("reserved issuer predicate"),
        ),
    ];
    for (label, c, expected) in &cases {
        // The issuer and configuration are fixed. Replace the complete signed
        // document and recompute both the commitment and public disclosures.
        // ASK {} reads no cells. Each document has the same four-row layout.
        let second = &mut data.openings[1];
        second.credential = c;
        second.quads = parse(&c.document).unwrap();
        assert_eq!(data.cells[1].quads.len(), second.quads.len());
        second.disclosure.signature = c.signature;
        second.disclosure.hash_data = hash_data(&c.document, &c.proof_config);
        let sig = Signature::from_slice(&c.signature).unwrap();
        second.normalized = sig.normalize_s().to_bytes().into();
        let mut inputs = RevealedInputs::default();
        for o in &data.openings {
            let key = o.disclosure.verify().unwrap();
            let method = &o.disclosure.identifiers.verification_method;
            inputs
                .push(
                    o.disclosure.message(),
                    suite::field_bytes(key_word(&key)),
                    method,
                    &o.issuer,
                )
                .unwrap();
        }
        data.commitment = commit_messages(&inputs.messages, [3; 32]);
        for revealed in [false, true] {
            let input = witness::render_ecdsa(
                &plan,
                &data,
                &trace,
                [7; 32],
                [3; 32],
                &envelope,
                revealed.then_some(&inputs),
            )
            .unwrap();
            let result = driver.execute(&input, &format!("{label}_{revealed}"));
            if let Some(reason) = expected {
                let err = result.unwrap_err();
                assert!(
                    matches!(&err, DriverError::Tool{tool,stderr} if tool=="nargo execute" && stderr.contains(reason)),
                    "{label}: {err}"
                );
            } else {
                result.unwrap();
            }
        }
    }

    // One key signs for two issuers under two verification methods. Each
    // record's method and issuer must be those of its own slot.
    let (first, a) = issue("urn:i", 1, "urn:vc", "urn:claim");
    let (second, b) = issue("urn:j", 1, "urn:vc", "urn:claim");
    assert_eq!(a.key, b.key);
    let members = [a, b];
    let set =
        canonical_set_root(&[members[0].digest().unwrap(), members[1].digest().unwrap()]).unwrap();
    envelope.issuer_root = set.root;
    envelope.issuer_depth = set.depth;
    let pair = [first, second];
    let data = open(&plan, &set.members, &pair, [3; 32]).unwrap();
    let records: Vec<_> = data.openings.iter().map(|o| o.disclosure.clone()).collect();
    let dataset = assemble_dataset(&data.cells, &data.issuers, [7; 32]).unwrap();
    let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    let execute = |inputs: &RevealedInputs, name: &str| {
        let revealed = Some(inputs);
        let input =
            witness::render_ecdsa(&plan, &data, &trace, [7; 32], [3; 32], &envelope, revealed)
                .unwrap();
        driver.execute(&input, name)
    };
    let honest = verify_disclosures(&records, &members).unwrap();
    execute(&honest, "two_issuers").unwrap();
    let mut exchanged = records.clone();
    let [x, y] = &mut exchanged[..] else {
        unreachable!()
    };
    std::mem::swap(&mut x.identifiers, &mut y.identifiers);
    // The key resolves both ways, so only the opening tells the slots apart.
    let exchanged = verify_disclosures(&exchanged, &members).unwrap();
    assert_eq!(exchanged.keys, honest.keys);
    let mut methods = honest.clone();
    methods.methods.reverse();
    let mut issuers = honest.clone();
    issuers.issuers.reverse();
    for (name, inputs) in [
        ("exchanged", exchanged),
        ("methods", methods),
        ("issuers", issuers),
    ] {
        let err = execute(&inputs, name).unwrap_err();
        assert!(
            matches!(&err, DriverError::Tool{tool,stderr} if tool=="nargo execute" && stderr.contains("RDFC disclosure")),
            "{name}: {err}"
        );
    }
    crate::support::complete(gate);
}

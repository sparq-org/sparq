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
fn signed_message_identifies_both_private_and_revealed_credentials() {
    let (credential, member) = vector();
    let leaves = [member.digest().unwrap()];
    let first = credential.open(BYTES, &leaves).unwrap();
    // The vector and its low-S equivalent disclose different valid signatures.
    let mut other = credential.clone();
    other.signature = first.normalized;
    let second = other.open(BYTES, &leaves).unwrap();
    assert_ne!(first.disclosure.signature, second.disclosure.signature);
    assert_eq!(
        verify_disclosures(&[first.disclosure, second.disclosure]).unwrap_err(),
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
    for (rhs, expected) in [(r#""The School of Examples""#, false), ("1", true)] {
        let query = QUERY.replace(" }", &format!(" FILTER(!(?school = {rhs})) }}"));
        let plan = lower(&query, BOUNDS)
            .unwrap()
            .with_opening_profile(OpeningProfile::EcdsaRdfc2019(BYTES));
        let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
    }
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
    assert!(input.contains("graph_labels = [[1, 0], [0, 0]]"));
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
    let package = codegen::generate(&plan).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (name, contents) in &package.files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    std::os::unix::fs::symlink(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk")
            .canonicalize()
            .unwrap(),
        dir.path().join("zk"),
    )
    .unwrap();
    let driver = ProgramProver::new(dir.path(), &package.name).unwrap();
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
        input.replace("request_digest = [7,", "request_digest = [8,"),
        "digest",
        "statement binding",
    );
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

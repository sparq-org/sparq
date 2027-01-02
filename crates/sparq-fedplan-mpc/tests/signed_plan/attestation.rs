//! Opt-in native round trip with the repository-pinned nargo and bb.
use super::{PlanParty, SourceId, View, FACTS, NAMES};
use oxrdf::NamedNode;
use sparq_fedplan_mpc::disclosure::{
    self,
    attestation::{query, Entry, Verifier},
};
use sparq_merkle_suite::poseidon;
use sparq_query_protocol::*;
use sparq_zk_query::{
    capacity::{Bounds, BucketPolicy},
    credential::{Credential, SuiteEncoder},
    envelope_policy::{PolicyInput, TrustMember},
    method::{Compiler, Prepared},
    request::{Request, PROFILE, SUITE},
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Mutex,
};

const NOW: u64 = 1_794_576_000;
const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 4,
};
const READER: &str = "urn:reader";

fn id(s: &str) -> Identifier {
    Identifier::new(s).unwrap()
}

fn stored(prepared: &Prepared, query: &str) -> StoredRequest {
    StoredRequest::new(StoredRequestSpec {
        requirements: QueryRequirements::new(RequirementsSpec {
            contract: ResultContract::AskBoolean,
            mode: EvaluationMode::ExactBounded,
            authority: ScopeAuthority::HolderDeclared,
            anchor: None,
            source_evidence: Some(SourceEvidence::IssuerAuthenticated),
            status: Some(StatusPolicy::NotRequested),
            holder: Some(HolderPolicy::BearerAccepted),
            assembly: DatasetAssembly::UnionDefaultGraph,
            query_profile: QueryProfile {
                dialect: id("urn:sparq:sparql11"),
                fragment: id(PROFILE),
            },
            accepted_suites: vec![id(SUITE)],
            accepted_mappings: vec![id(PROFILE)],
            accepted_linking: vec![id(PROFILE)],
            resources: ResourceBounds::new(prepared.plan.bounds().rows_per_table, 1 << 24).unwrap(),
            methods: vec![prepared.descriptor.clone()],
        })
        .unwrap(),
        query: query.into(),
        challenge: Challenge32::new([7; 32]).unwrap(),
        audience: id("urn:verifier"),
        not_before: NOW - 60,
        not_after: NOW + 3600,
        form: QueryForm::Ask,
        base_iri: None,
        describe_policy: None,
    })
    .unwrap()
}

#[derive(Default)]
struct Store(Mutex<HashSet<[u8; 32]>>);
impl ChallengeStore for Store {
    fn consume(&self, c: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        Ok(if self.0.lock().unwrap().insert(*c.as_bytes()) {
            ChallengeOutcome::Fresh
        } else {
            ChallengeOutcome::AlreadyConsumed
        })
    }
}

fn policies() -> BTreeMap<SourceId, sparq_policy::ValidatedPolicy> {
    NAMES.into_iter().map(|name| {
        let permissions = FACTS.map(|p| {
            let duty = if name == NAMES[0] && p == FACTS[0] {
                "; o:duty [o:action <urn:sparq:odrl:proveAttestation>]"
            } else {""};
            format!("o:permission [o:action <urn:sparq:odrl:disclose>; o:target <{p}>; o:assignee <{READER}>{duty}]")
        }).join("; ");
        let policy = sparq_policy::parse_policy_str(&format!(
            "@prefix o: <http://www.w3.org/ns/odrl/2/> . <urn:set> a o:Set; {permissions} ."
        ),"turtle").unwrap();
        (SourceId::new(name),policy)
    }).collect()
}

#[test]
fn attestation_requires_evidence_and_lowers_as_ask() {
    let view = View::agreed();
    let query = query(READER, FACTS[0]).unwrap();
    let plan = sparq_zk_query::lower::lower(&query, B).unwrap();
    assert_eq!(plan.form(), sparq_zk_query::plan::ResultForm::Ask);
    assert!(matches!(
        disclosure::accept(
            &view.inputs(),
            &view.plan().commitment,
            PlanParty::Verifier {
                max_disclosed_operands: None
            },
            &policies(),
            READER
        ),
        Err(super::SeamError::RunRoutedDifferently { index: 0 })
    ));
}

#[test]
#[ignore = "requires pinned nargo and bb plus an artifact directory"]
fn live_attestation() {
    let root = std::env::var_os("SPARQ_ODRL_TEST_ROOT").expect("set a fresh artifact directory");
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(&root, zk)
        .unwrap()
        .with_crs_path(std::path::Path::new(&root).join("crs"));
    let query = query(READER, FACTS[0]).unwrap();
    let prepared = compiler.prepare(&query, B).unwrap();
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let (policy, credential) = issuer_fixture();
    let issuer_root = sparq_zk_query::envelope_policy::derive(&policy)
        .unwrap()
        .issuer_root;
    let request = Request::new_authenticated_with_envelope(
        stored(&prepared, &query),
        B,
        prepared.verification_key,
        policy,
        None,
    )
    .unwrap();
    let proof = compiler
        .prove(&request, &[credential], &[], &SuiteEncoder, [3; 32], || NOW)
        .unwrap();
    let store = Store::default();
    let verifier = Verifier {
        compiler: &compiler,
        audience: &id("urn:verifier"),
        challenges: &store,
        now: &|| NOW,
    };
    let entry = Entry {
        source: &SourceId::new(NAMES[0]),
        predicate: FACTS[0],
        issuer_root,
        request: &request,
        presentation: &proof,
    };
    let view = View::agreed();
    let plan = view.plan();
    let parameters = verifier
        .accept(
            &view.inputs(),
            &plan.commitment,
            PlanParty::Verifier {
                max_disclosed_operands: None,
            },
            &policies(),
            READER,
            &[entry],
        )
        .unwrap();
    assert_eq!(
        parameters.as_parameters(),
        view.accept_as_verifier(&plan.commitment)
            .unwrap()
            .as_parameters()
    );
    assert!(store
        .0
        .lock()
        .unwrap()
        .contains(request.stored().challenge().as_bytes()));
}

fn issuer_fixture() -> (PolicyInput, Credential) {
    let key = poseidon::keypair_from_seed(&[19; 32]);
    let method = NamedNode::new("urn:method").unwrap();
    let config =
        sparq_merkle_suite::configuration(poseidon::SCHNORR_POSEIDON2_MERKLE_2026, &method, None);
    let policy = PolicyInput {
        trust_members: vec![TrustMember {
            issuer: NamedNode::new("urn:issuer").unwrap(),
            verification_method: method,
            key: key.public_key(),
        }],
        ..Default::default()
    };
    let doc = r#"<urn:credential> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:credential> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .
<urn:credential> <https://www.w3.org/2018/credentials#credentialSubject> <urn:reader> .
<urn:reader> <urn:sparq:odrl:attestedFor> <http://ex/rent> .
"#;
    let credential = Credential {
        credential: poseidon::issue_deterministic(doc, &config, &key, &[31; 32]).unwrap(),
        issuer: key.public_key(),
        issuer_index: 0,
        issuer_siblings: vec![],
    };
    (policy, credential)
}

#[test]
fn attestation_credential_matches_the_listed_issuer_and_query() {
    use sparq_zk_query::{
        envelope_policy::derive,
        interp::{evaluate, ResultValue},
    };
    let (policy, credential) = issuer_fixture();
    let expected = derive(&policy).unwrap();
    let (set, index, path) = credential
        .authorization_path(&policy.trust_members)
        .unwrap();
    assert_eq!(credential.issuer_index, u64::from(index));
    assert!(path.is_empty());
    assert_eq!(set.root, expected.issuer_root);
    assert_eq!(
        credential
            .canonical_issuer_root(expected.issuer_depth)
            .unwrap(),
        expected.issuer_root
    );
    let plan = sparq_zk_query::lower::lower(&query(READER, FACTS[0]).unwrap(), B).unwrap();
    let result = evaluate(&plan, &[credential.cells(0).unwrap()], &SuiteEncoder).unwrap();
    assert_eq!(result.result, ResultValue::Ask(true));
}

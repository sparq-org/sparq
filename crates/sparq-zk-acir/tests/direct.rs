mod fixture;
use fixture::{catalogue, Fixture, SALT};
use sparq_query_protocol::*;
use sparq_zk_acir::{compiler, emit};
use sparq_zk_query::{
    answer::Answer,
    credential::SuiteEncoder,
    driver::Compiler,
    request::{Request, PROFILE, SUITE},
    Error,
};
use std::{path::Path, sync::Mutex};

#[test]
fn witness_is_independent_of_program_and_checks_four_controls() {
    for name in ["authenticated-smoke", "bgp", "integer-range", "date-range"] {
        let f = Fixture::new(&catalogue(name)).unwrap();
        let compiled = emit(&f.plan, None).unwrap();
        let solved = emit(&f.plan, Some(f.input())).unwrap();
        assert_eq!(compiled.artifact, solved.artifact);
        assert!(compiled.witness.is_none() && solved.witness.is_some());
        assert!(!compiled.opcodes.contains_key("BrilligCall"));
        f.controls();
    }
}

#[test]
fn same_shape_uses_same_bytecode_across_query_constants() {
    let mut x = catalogue("bgp");
    let a = Fixture::new(&x).unwrap();
    x["query"] = "SELECT ?s ?x WHERE {?s <urn:other> ?x}".into();
    let b = Fixture::new(&x).unwrap();
    assert_eq!(a.plan.canonical_bytes(), b.plan.canonical_bytes());
    assert_ne!(a.public, b.public);
    assert_eq!(
        emit(&a.plan, Some(a.input())).unwrap().artifact,
        emit(&b.plan, Some(b.input())).unwrap().artifact
    );
}

#[test]
fn refuses_unsupported_path_before_proving() {
    let mut x = catalogue("bgp");
    x["query"] = "SELECT ?x WHERE { <urn:s> <urn:p>+ ?x }".into();
    let p = fixture::plan(&x).unwrap();
    assert!(matches!(emit(&p, None), Err(Error::Unsupported(_))));
}

#[test]
fn aggregate_output_and_its_spelling_are_bound() {
    let mut x = catalogue("bgp");
    x["query"] =
        "SELECT (SUM(?x) AS ?v) (MIN(?x) AS ?m) (COUNT(DISTINCT ?s) AS ?n) WHERE { ?s <urn:p> ?x }"
            .into();
    x["sources"]=serde_json::json!(["<urn:s> <urn:p> \"-1.25\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n<urn:t> <urn:p> \"2.50\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."]);
    let f = Fixture::new(&x).unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    f.controls();
}

#[test]
fn holder_status_and_time_are_bound_to_one_credential() {
    let mut x = catalogue("target-insurance-1a");
    x["query"] = "ASK {}".into();
    x["sources"] = serde_json::json!([""]);
    x["created"] = "2026-09-01T00:00:00Z".into();
    x["bounds"] = serde_json::json!({"credentials":1,"quadsPerCredential":16,"rowsPerTable":1});
    x["credentialQuadBounds"] = serde_json::Value::Null;
    let mut f = Fixture::new(&x).unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    f.evidence.credentials[0].statuses[0].path[0][31] ^= 1;
    assert!(
        matches!(emit(&f.plan,Some(f.input())),Err(Error::Invalid(ref why)) if why.contains("status"))
    );
    f.evidence.credentials[0].statuses[0].path[0][31] ^= 1;
    f.evidence.credentials[0].statuses[0].root[31] ^= 1;
    assert!(
        matches!(emit(&f.plan,Some(f.input())),Err(Error::Invalid(ref why)) if why.contains("status"))
    );
    f.evidence.credentials[0].statuses[0].root[31] ^= 1;
    f.evidence.holders[0].signature.s += ark_ed_on_bn254::Fr::from(1);
    assert!(
        matches!(emit(&f.plan,Some(f.input())),Err(Error::Invalid(ref why)) if why.contains("holder signature"))
    );
    f.evidence.holders[0].signature.s -= ark_ed_on_bn254::Fr::from(1);
    f.evidence.credentials[0].statuses[0].path_index = 1;
    assert!(matches!(
        emit(&f.plan, Some(f.input())),
        Err(Error::Unsupported(_))
    ));
    x["created"] = "2025-09-01T00:00:00Z".into();
    let older = Fixture::new(&x).unwrap();
    assert!(
        matches!(emit(&older.plan,Some(older.input())),Err(Error::Invalid(ref why)) if why.contains("validity"))
    );
}

#[derive(Default)]
struct Store(Mutex<Option<Challenge32>>);
impl ChallengeStore for Store {
    fn consume(&self, challenge: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        Ok(if self.0.lock().unwrap().replace(*challenge).is_none() {
            ChallengeOutcome::Fresh
        } else {
            ChallengeOutcome::AlreadyConsumed
        })
    }
}

#[test]
#[ignore = "requires pinned nargo, bb and local CRS"]
fn same_request_workflow_with_separate_keys_and_single_use_challenges() {
    let root = tempfile::tempdir().unwrap();
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let crs = "/tmp/sparq_noir_query_crs";
    let x = catalogue("authenticated-smoke");
    let f = Fixture::new(&x).unwrap();
    let bounds = f.plan.bounds();
    let query = x["query"].as_str().unwrap();
    let now = 1_794_576_000;
    let id = |s: &str| Identifier::new(s).unwrap();
    let audience = id("urn:verifier");
    let mut keys = vec![];
    for backend in [
        compiler(root.path(), crs).unwrap(),
        Compiler::new(root.path(), tree).unwrap().with_crs_path(crs),
    ] {
        let prepared = backend.prepare(query, bounds).unwrap();
        keys.push(prepared.verification_key.clone());
        let stored = StoredRequest::new(StoredRequestSpec {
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
                resources: ResourceBounds::new(bounds.rows_per_table, 1 << 24).unwrap(),
                methods: vec![prepared.descriptor],
            })
            .unwrap(),
            query: query.into(),
            challenge: Challenge32::new([8; 32]).unwrap(),
            audience: audience.clone(),
            not_before: now - 1,
            not_after: now + 60,
            form: QueryForm::Ask,
            base_iri: None,
            describe_policy: None,
        })
        .unwrap();
        let request = Request::new_authenticated_with_envelope(
            stored,
            bounds,
            prepared.verification_key,
            f.policy.clone(),
            None,
        )
        .unwrap();
        let presentation = backend
            .prove(&request, &f.credentials, &[], &SuiteEncoder, SALT, || now)
            .unwrap();
        let store = Store::default();
        let verify = |p: &_| backend.verify(&request, p, &SuiteEncoder, &audience, &store, || now);
        let mut bad = presentation.clone();
        bad.proof[0] ^= 1;
        assert!(verify(&bad).is_err());
        assert!(store.0.lock().unwrap().is_none());
        assert_eq!(verify(&presentation).unwrap(), Answer::Ask(true));
        assert!(verify(&presentation).is_err());
    }
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn changed_salt_and_rebound_issuer_root_are_rejected() {
    use sparq_zk_query::driver::BackendWitness;
    let f = Fixture::new(&catalogue("authenticated-smoke")).unwrap();
    let changed = BackendWitness {
        salt: [4; 32],
        ..f.input()
    };
    assert!(
        matches!(emit(&f.plan,Some(changed)),Err(Error::Invalid(ref why)) if why.ends_with("commitment"))
    );
    let mut public = f.public.clone();
    // The empty parameter arrays still occupy canonical ABI slots.
    let layout = sparq_zk_query::statement::Layout::new(&f.plan);
    let root = 68 + layout.parameters * 8 + layout.indices + 1;
    public[root * 32 + 31] ^= 1;
    Fixture::rebind(&mut public);
    let changed = BackendWitness {
        public: &public,
        ..f.input()
    };
    assert!(
        matches!(emit(&f.plan,Some(changed)),Err(Error::Invalid(ref why)) if why.ends_with("issuer"))
    );
}

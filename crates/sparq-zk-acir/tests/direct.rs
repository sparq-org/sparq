mod fixture;
use fixture::{catalogue, Fixture, SALT};
use sparq_query_protocol::*;
use sparq_zk_acir::{compiler, emit};
use sparq_zk_query::{
    answer::Answer,
    credential::SuiteEncoder,
    driver::{BackendWitness, Compiler},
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

fn with_object(query: &str, object: &str) -> Fixture {
    let mut x = catalogue("bgp");
    x["query"] = query.into();
    x["sources"] = serde_json::json!([format!("<urn:s> <urn:p> {object} .")]);
    Fixture::new(&x).unwrap()
}

fn typed(lex: &str, ty: &str) -> String {
    format!(r#""{lex}"^^<http://www.w3.org/2001/XMLSchema#{ty}>"#)
}

#[test]
fn credential_admission_names_unsupported_keys_even_without_a_scan() {
    for (lex, ty, error) in [
        (
            "abc",
            "integer",
            Error::Unsupported("ACIR ill-typed literal".into()),
        ),
        (
            "0.0000000000000000001",
            "decimal",
            Error::Capacity("ACIR literal key range".into()),
        ),
        (
            "2026-01-01T00:00:00",
            "dateTime",
            Error::Unsupported("ACIR local dateTime".into()),
        ),
    ] {
        let f = with_object("ASK {}", &typed(lex, ty));
        assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(error), "{ty}");
    }
}

#[test]
fn decimal_admission_counts_trailing_zeros_only_on_value_reads() {
    let query = "ASK { ?s <urn:p> ?x FILTER(?x > 0) }";
    let decimal = |n| typed(&format!("1.5{}", "0".repeat(n)), "decimal");
    let f = with_object(query, &decimal(17));
    emit(&f.plan, Some(f.input())).unwrap();
    let f = with_object("ASK { ?s <urn:p> ?x }", &decimal(18));
    emit(&f.plan, Some(f.input())).unwrap();
    let f = with_object(query, &decimal(18));
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Capacity("ACIR decimal fractional digits".into()))
    );
}

#[test]
fn value_reads_name_out_of_profile_numeric_and_temporal_spellings() {
    for (lex, ty, error) in [
        (
            "000000000000000000000000000000001",
            "integer",
            Error::Capacity("ACIR numeric lexical bytes".into()),
        ),
        (
            "2026-01-01T00:00:00.100Z",
            "dateTime",
            Error::Unsupported("ACIR dateTime outside whole-second UTC form".into()),
        ),
    ] {
        let f = with_object("ASK { ?s <urn:p> ?x FILTER(?x = ?x) }", &typed(lex, ty));
        assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(error), "{ty}");
    }
}

#[test]
fn numeric_aggregates_name_a_bound_nonnumeric_operand() {
    // Graph labels reach both extrema through the interpreter's order check.
    for query in [
        "SELECT (SUM(?x) AS ?v) WHERE { ?s <urn:p> ?x }",
        "ASK { SELECT (MIN(?g) AS ?v) WHERE { GRAPH ?g { ?s <urn:p> ?x } } }",
        "ASK { SELECT (MAX(?g) AS ?v) WHERE { GRAPH ?g { ?s <urn:p> ?x } } }",
    ] {
        let f = with_object(query, r#""abc""#);
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Unsupported(
                "ACIR nonnumeric aggregate operand".into()
            )),
            "{query}"
        );
    }
}

#[test]
fn numeric_extrema_refuse_both_signs_at_the_first_integer_over_capacity() {
    let largest = ((1u128 << 112) - 1) / 1_000_000_000_000_000_000;
    for op in ["MIN", "MAX"] {
        for sign in ["", "-"] {
            let fixture = |n| {
                with_object(
                    &format!("SELECT ({op}(?n) AS ?v) WHERE {{ VALUES ?n {{ {sign}{n} }} }}"),
                    "<urn:o>",
                )
            };
            let f = fixture(largest);
            emit(&f.plan, Some(f.input())).unwrap();
            let f = fixture(largest + 1);
            assert_eq!(
                emit(&f.plan, Some(f.input())).err(),
                Some(Error::Capacity("ACIR numeric magnitude".into())),
                "{op} {sign}"
            );
        }
    }
}

#[test]
fn only_live_graph_labels_and_enabled_comparison_literals_are_excluded() {
    for query in [
        "SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> ?x } }",
        "SELECT (SAMPLE(?g) AS ?v) WHERE { GRAPH ?g { ?s <urn:p> ?x } }",
        r#"ASK { ?s <urn:p> ?x FILTER(?x = "2025-06-01T00:00:00"^^<http://www.w3.org/2001/XMLSchema#dateTime>) }"#,
    ] {
        let f = with_object(query, "<urn:o>");
        f.noir_toml().unwrap();
        let reason = if query.starts_with("ASK") {
            "ACIR comparison literal class"
        } else {
            "ACIR released graph label"
        };
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Unsupported(reason.into()))
        );
        let empty = with_object(&query.replace("urn:p", "urn:absent"), "<urn:o>");
        assert_eq!(empty.plan.hash(), f.plan.hash());
        emit(&empty.plan, Some(empty.input())).unwrap();
    }
}

#[test]
fn filter_admission_distinguishes_boolean_and_ordering_profiles() {
    let f = with_object("ASK { ?s <urn:p> ?x FILTER(?x) }", r#""abc""#);
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Unsupported(
            "ACIR effective boolean value of a non-boolean term".into()
        ))
    );
    // Equality uses identity, even when only a prefix fits in the string key.
    let long = format!(r#""{}""#, "a".repeat(31));
    let f = with_object(r#"ASK { ?s <urn:p> ?x FILTER(?x = "a") }"#, &long);
    emit(&f.plan, Some(f.input())).unwrap();
    // Unlike string/string ordering, this pair passes the shared interpreter.
    let f = with_object("ASK { ?s <urn:p> ?x FILTER(?x < 1) }", &long);
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Unsupported(
            "ACIR ordering with a string prefix key".into()
        ))
    );
}

fn rejects_rebound_word(f: &Fixture, word: usize, value: u8, section: &str) {
    let mut public = f.public.clone();
    public[word * 32 + 31] = value;
    Fixture::rebind(&mut public);
    let input = BackendWitness {
        public: &public,
        ..f.input()
    };
    assert_eq!(
        emit(&f.plan, Some(input)).err(),
        Some(Error::Invalid(format!("ACIR constraint in {section}"))),
        "word {word} = {value}"
    );
}

#[test]
fn rebound_public_limits_and_padding_are_checked() {
    let mut f = Fixture::new(&catalogue("authenticated-smoke")).unwrap();
    assert!(f.plan.parameters().is_empty());
    f.credentials.clear();
    let digest = sparq_zk_query::credential::dataset_commitment(&[], SALT).unwrap();
    for (i, byte) in digest.into_iter().enumerate() {
        f.public[(32 + i) * 32 + 31] = byte;
    }
    Fixture::rebind(&mut f.public);
    emit(&f.plan, Some(f.input())).unwrap();
    for bound in [0, 2] {
        rejects_rebound_word(&f, 65, bound, "statement");
    }
    // The two empty parameter arrays occupy one cell and one index in the ABI.
    for word in 68..77 {
        rejects_rebound_word(&f, word, 1, "parameters");
    }
    let two = Fixture::new(&catalogue("join-two-credentials")).unwrap();
    assert_eq!(two.credentials.len(), 2);
    rejects_rebound_word(&two, 65, 1, "statement");
}

#[test]
fn rebound_constant_requires_a_valid_term_kind_even_when_the_scan_is_empty() {
    let f = with_object("ASK { ?s <urn:absent> ?x }", r#""abc""#);
    emit(&f.plan, Some(f.input())).unwrap();
    for kind in [0, 4] {
        rejects_rebound_word(&f, 69, kind, "parameters");
    }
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

fn envelope_case() -> serde_json::Value {
    let mut x = catalogue("target-insurance-1a");
    x["query"] = "ASK {}".into();
    x["sources"] = serde_json::json!([""]);
    x["created"] = "2026-09-01T00:00:00Z".into();
    x["bounds"] = serde_json::json!({"credentials":1,"quadsPerCredential":16,"rowsPerTable":1});
    x["credentialQuadBounds"] = serde_json::Value::Null;
    x
}

fn assert_both_refuse(f: &Fixture, error: Error) {
    assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(error.clone()));
    assert_eq!(f.noir_toml().err(), Some(error));
}

#[test]
fn evidence_is_bounded_by_presented_credentials_and_holder_capacity() {
    let mut enabled = envelope_case();
    enabled["bounds"]["credentials"] = 2.into();
    let enabled = Fixture::new(&enabled).unwrap();
    let holder = enabled.evidence.holders[0].clone();
    let mut disabled = catalogue("authenticated-smoke");
    // Leave a spare planned slot. It cannot receive credential evidence.
    disabled["bounds"]["credentials"] = 2.into();
    for mut f in [enabled, Fixture::new(&disabled).unwrap()] {
        f.evidence.credentials.resize(1, Default::default());
        f.noir_toml().unwrap();
        emit(&f.plan, Some(f.input())).unwrap();
        let capacity = Error::Capacity("envelope evidence slots".into());
        f.evidence.credentials.push(Default::default());
        assert_both_refuse(&f, capacity.clone());
        f.evidence.credentials.pop();
        let cap = f.plan.capacity().credentials as usize;
        f.evidence.holders.resize(cap, holder.clone());
        f.noir_toml().unwrap();
        let direct_limit = if f.plan.envelope_features().holder {
            Error::Capacity("ACIR shared holder key".into())
        } else {
            Error::Invalid("disabled holder evidence".into())
        };
        assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(direct_limit));
        f.evidence.holders.push(holder.clone());
        assert_both_refuse(&f, capacity);
    }
}

#[test]
fn status_words_must_be_canonical_in_both_backends() {
    use ark_ff::{BigInteger, PrimeField};
    use sparq_zk::Fr;
    let mut f = Fixture::new(&envelope_case()).unwrap();
    let set = &mut f.policy.accepted_snapshots.as_mut().unwrap().digests;
    set.push([1; 32]);
    let (_, index, path) =
        sparq_zk_query::envelope_policy::canonical_set_membership(set, set[0]).unwrap();
    let status = &mut f.evidence.credentials[0].statuses[0];
    status.accepted_index = index;
    status.accepted_siblings = path;
    let canonical = status.clone();
    f.reconstruct().unwrap();
    f.noir_toml().unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    for i in 0..3 {
        let mut status = canonical.clone();
        let word = match i {
            0 => &mut status.root,
            1 => &mut status.path[0],
            _ => &mut status.accepted_siblings[0],
        };
        let mut alias = Fr::from_be_bytes_mod_order(word).into_bigint();
        assert!(!alias.add_with_carry(&Fr::MODULUS));
        word.copy_from_slice(&alias.to_bytes_be());
        f.evidence.credentials[0].statuses[0] = status;
        assert_both_refuse(&f, Error::Invalid("noncanonical field word".into()));
    }
}

#[test]
fn status_selector_must_name_the_signed_status_property() {
    let mut x = envelope_case();
    x["sources"][0] =
        "<urn:other> <https://www.w3.org/2018/credentials#credentialStatus> <urn:other-entry> ."
            .into();
    let mut f = Fixture::new(&x).unwrap();
    let quads = oxttl::NQuadsParser::new()
        .for_slice(f.credentials[0].credential.document.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let issuer = quads
        .iter()
        .position(|q| q.predicate.as_str().ends_with("#issuer"))
        .unwrap();
    let other = quads
        .iter()
        .position(|q| q.subject.to_string() == "<urn:other>")
        .unwrap();
    let valid = quads
        .iter()
        .position(|q| {
            q.subject == quads[issuer].subject
                && q.predicate.as_str().ends_with("#credentialStatus")
        })
        .unwrap();
    f.evidence.credentials[0].statuses[0].quad_index = valid;
    f.noir_toml().unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    for index in [usize::MAX, quads.len(), issuer, other] {
        f.evidence.credentials[0].statuses[0].quad_index = index;
        assert!(matches!(f.noir_toml(), Err(Error::Invalid(_))));
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Invalid("status evidence row".into()))
        );
    }
}

fn excluded_policies() -> [(Fixture, &'static str); 2] {
    let mut status = Fixture::new(&envelope_case()).unwrap();
    status
        .policy
        .accepted_snapshots
        .as_mut()
        .unwrap()
        .allow_missing = true;
    status.reconstruct().unwrap();

    let mut holder = Fixture::new(&envelope_case()).unwrap();
    holder.policy.holder_binding.as_mut().unwrap().issuers =
        Some(vec![holder.policy.trust_members[0].issuer.clone()]);
    holder.reconstruct().unwrap();
    [
        (status, "ACIR status allowMissing"),
        (holder, "ACIR issuer-scoped holder binding"),
    ]
}

#[test]
fn direct_admission_names_excluded_policies_with_matching_evidence() {
    let usual = Fixture::new(&envelope_case()).unwrap();
    for (f, reason) in excluded_policies() {
        assert_eq!(usual.plan.hash(), f.plan.hash());
        assert_ne!(usual.public, f.public);
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Unsupported(reason.into()))
        );
    }
}

#[test]
#[ignore = "requires pinned nargo and bb"]
fn noir_solves_both_policies_refused_by_direct_admission() {
    use sparq_zk_compose::driver::ProgramProver;
    let root = tempfile::tempdir().unwrap();
    let fixtures = excluded_policies();
    let (first, _) = &fixtures[0];
    let package = sparq_zk_query::codegen::generate(&first.plan).unwrap();
    for (name, source) in package.files {
        let path = root.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as symlink;
    symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk"),
        root.path().join("zk"),
    )
    .unwrap();
    let prover = ProgramProver::new(root.path(), &package.name).unwrap();
    for (f, reason) in fixtures {
        prover.execute(&f.noir_toml().unwrap(), "policy").unwrap();
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Unsupported(reason.into()))
        );
    }
}

#[test]
fn holder_status_and_time_are_bound_to_one_credential() {
    let mut x = envelope_case();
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
        let mut evidence = sparq_zk_query::witness::EnvelopeWitness::default();
        evidence.credentials.resize(2, Default::default());
        assert_eq!(
            backend
                .prove_with_envelope(&request, &f.credentials, &[], SALT, &evidence, || now)
                .err(),
            Some(Error::Capacity("envelope evidence slots".into()))
        );
        // The shared count check runs before private credential processing,
        // independently of either backend's own admission checks.
        let mut malformed = f.credentials.clone();
        malformed[0].credential.document.clear();
        assert_eq!(
            backend
                .prove_with_envelope(&request, &malformed, &[], SALT, &evidence, || now)
                .err(),
            Some(Error::Capacity("envelope evidence slots".into()))
        );
        evidence.credentials.pop();
        let presentation = backend
            .prove_with_envelope(&request, &f.credentials, &[], SALT, &evidence, || now)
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

#[test]
fn exact_average_and_canonical_sample_match_the_shared_trace() {
    for query in [
        "SELECT (AVG(?x) AS ?a) WHERE { VALUES ?x { 1 4 } }",
        "SELECT (AVG(DISTINCT ?x) AS ?a) WHERE { VALUES ?x { -3 -3 4 } }",
        "SELECT (AVG(?x) AS ?a) WHERE { VALUES ?x { UNDEF } }",
        "SELECT (SAMPLE(?x) AS ?s) WHERE { VALUES (?i ?x) { (1 <urn:a>) (2 <urn:b>) (3 UNDEF) } }",
        "SELECT (SAMPLE(?x) AS ?s) WHERE { VALUES (?i ?x) { (1 <urn:b>) (2 <urn:a>) (3 UNDEF) } }",
    ] {
        let f = with_object(query, "<urn:o>");
        let solved = emit(&f.plan, Some(f.input())).unwrap();
        assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
        assert!(!f.noir_toml().unwrap().is_empty());
        let sample = query.contains("SAMPLE");
        assert_eq!(f.controls(), [if sample { "sample" } else { "avg" }]);
        if sample {
            let (_, altered) = f.altered_outputs().pop().unwrap();
            let other = altered.tables[1].rows[0][0];
            assert!(other.bound && !other.same_term(f.trace.tables[1].rows[0][0]));
            assert!(f.trace.tables[0].rows.iter().any(|r| r.contains(&other)));
        }
    }
    let mut x = catalogue("bgp");
    x["query"] = "SELECT (AVG(?x) AS ?a) WHERE { VALUES ?x { 0 0 1 } }".into();
    assert!(matches!(
        Fixture::new(&x),
        Err(Error::Capacity(_) | Error::EvaluationCapacity)
    ));
}

#[test]
fn negated_sets_deduplicate_per_direction_and_preserve_union_bags() {
    let mut x = catalogue("bgp");
    x["sources"] = serde_json::json!(["<urn:a> <urn:p> <urn:b> .
        <urn:a> <urn:q> <urn:b> .
        <urn:b> <urn:r> <urn:a> .
        <urn:a> <urn:excluded> <urn:c> ."]);
    x["bounds"]["quadsPerCredential"] = 8.into();
    for (query, endpoints) in [
        (
            "SELECT ?x { <urn:a> !(<urn:excluded>|^<urn:excluded>) ?x }",
            2,
        ),
        ("SELECT ?x { ?x !<urn:excluded> ?x }", 0),
    ] {
        x["query"] = query.into();
        let f = Fixture::new(&x).unwrap();
        let solved = emit(&f.plan, Some(f.input())).unwrap();
        assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
        assert_eq!(f.controls(), vec!["negated"; endpoints]);
    }
}

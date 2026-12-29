use ark_ff::PrimeField;
use serde_json::{json, Value};
use sparq_merkle_suite::poseidon;
use sparq_zk::{sig, Fr};
use sparq_zk_query::{
    answer::Answer,
    capacity::{Bounds, OpeningProfile},
    credential::{self, Credential, SuiteEncoder},
    driver::{release_vocabulary, BackendWitness},
    envelope_policy::{self, PolicyInput},
    interp::{self, EncodeTerm, ResultValue, Trace},
    lower,
    plan::{CommitmentHash, EnvelopeFeatures, Plan},
    plan_closed,
    statement::{self, Layout, Statement},
    witness::{self, EnvelopeWitness},
    Error,
};
use std::time::{Duration, Instant};

pub const SALT: [u8; 32] = [3; 32];
pub const DIGEST: [u8; 32] = [7; 32];

pub struct Fixture {
    pub plan: Plan,
    pub credentials: Vec<Credential>,
    pub policy: PolicyInput,
    pub trace: Trace,
    pub public: Vec<u8>,
    pub evidence: EnvelopeWitness,
}

pub fn catalogue(name: &str) -> Value {
    let catalogue: Value = serde_json::from_str(include_str!(
        "../../../../js/zk-query/assets/catalogue.json"
    ))
    .unwrap();
    let examples: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../js/zk-query/test/fixtures/n0.json"
    ))
    .unwrap();
    let mut x = catalogue["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["example"]["name"] == name)
        .unwrap()["example"]
        .clone();
    if let Some(sample) = examples.iter().find(|e| e["name"] == name) {
        x["sources"] = sample["sources"].clone();
    } else if name == "authenticated-smoke" {
        x["sources"] = json!([""]);
    } else if name == "released-bindings" {
        x["sources"] = json!([concat!(
            "<urn:s17> <urn:age> \"17\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<urn:s19> <urn:age> \"19\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        )]);
    }
    x
}

pub fn plan(x: &Value) -> Result<Plan, Error> {
    let b = &x["bounds"];
    let bounds = Bounds {
        credentials: b["credentials"].as_u64().unwrap() as u32,
        quads_per_credential: b["quadsPerCredential"].as_u64().unwrap() as u32,
        rows_per_table: b["rowsPerTable"].as_u64().unwrap() as u32,
    };
    let e = &x["envelope"];
    let profile = match e["openingProfile"].as_str() {
        Some("extended") => OpeningProfile::Extended,
        Some("long-objects") => OpeningProfile::LongObjects,
        _ => OpeningProfile::Solid,
    };
    let mut p = lower::lower(x["query"].as_str().unwrap(), bounds)?
        .with_opening_profile(profile)
        .with_envelope_features(EnvelopeFeatures {
            status: e["status"] == true,
            holder: e["holder"] == true,
            validity: e["validity"] == true,
            freshness: e["freshness"] == true,
        });
    if x["commitmentHash"] == "poseidon2" {
        p = p.with_commitment_hash(CommitmentHash::Poseidon2);
    }
    if let Some(a) = e["tableRowBounds"].as_array() {
        p = plan_closed::with_row_bounds(
            p,
            bounds,
            &a.iter()
                .map(|x| x.as_u64().unwrap() as u32)
                .collect::<Vec<_>>(),
        )?;
    }
    if let Some(a) = x["credentialQuadBounds"].as_array() {
        p = p.with_credential_quad_bounds(
            &a.iter()
                .map(|x| x.as_u64().unwrap() as u32)
                .collect::<Vec<_>>(),
        )?;
    }
    Ok(p)
}

impl Fixture {
    pub fn new(x: &Value) -> Result<Self, Error> {
        let plan = plan(x)?;
        let mut credentials = vec![];
        let mut policy = PolicyInput::default();
        let purpose =
            oxrdf::Literal::new_simple_literal(x["statusPurpose"].as_str().unwrap_or("revocation"));
        // The issuer-scoped controls pin the verifier's complete roster,
        // including the other trusted bank, before signing any document.
        let roster = x["roster"].as_object();
        if let Some(roster) = roster {
            for (name, seed) in roster {
                policy.trust_members.push(envelope_policy::TrustMember {
                    issuer: oxrdf::NamedNode::new(name).unwrap(),
                    verification_method: oxrdf::NamedNode::new(format!("{name}#key-1")).unwrap(),
                    key: sig::SecretKey::from_seed(seed.as_u64().unwrap()).public_key(),
                });
            }
        }
        let mut issuers = Vec::new();
        let mut cells = Vec::new();
        for (i, source) in x["sources"]
            .as_array()
            .ok_or_else(|| Error::Unsupported("fixture sources".into()))?
            .iter()
            .enumerate()
        {
            let doc = source.as_str().unwrap();
            let issuer = x["issuers"][i].as_str().unwrap_or("urn:issuer");
            let method = x["methods"][i].as_str().unwrap_or("urn:method");
            let mut config=format!("<urn:proof> <https://w3id.org/security#cryptosuite> \"schnorr-poseidon2-merkle-2026\" .\n<urn:proof> <https://w3id.org/security#verificationMethod> <{method}> .\n");
            if let Some(date) = x["created"].as_str() {
                let datatype = x["createdDatatype"].as_str().unwrap_or("dateTime");
                let datatype =
                    oxrdf::NamedNode::new(format!("http://www.w3.org/2001/XMLSchema#{datatype}"))
                        .unwrap();
                let created = oxrdf::Literal::new_typed_literal(date, datatype);
                config += &format!("<urn:proof> <http://purl.org/dc/terms/created> {created} .\n");
            }
            let seed = match roster {
                Some(roster) => roster[issuer].as_u64().unwrap(),
                None if plan.envelope_features().status => 19 + i as u64,
                None => 19,
            };
            let key = sig::SecretKey::from_seed(seed);
            let mut source = doc.to_owned();
            if !doc.contains("credentials#VerifiableCredential>") {
                source+=&format!("\n<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:vc> <https://www.w3.org/2018/credentials#issuer> <{issuer}> .\n<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n");
            }
            if plan.envelope_features().status {
                let index =
                    oxrdf::Literal::new_simple_literal(x["statusIndex"].as_str().unwrap_or("0"));
                source+=&format!("<urn:vc> <{VC}credentialStatus> <urn:entry> .\n<urn:entry> <{TYPE}> <{STATUS}BitstringStatusListEntry> .\n<urn:entry> <{STATUS}statusListCredential> <urn:list:{i}> .\n<urn:entry> <{STATUS}statusPurpose> {purpose} .\n<urn:entry> <{STATUS}statusListIndex> {index} .\n");
                for (kind, year) in [("validFrom", 2020), ("validUntil", 2030)] {
                    source+=&format!("<urn:vc> <{VC}{kind}> \"{year}-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n");
                }
                if plan.envelope_features().holder {
                    let key = sparq_merkle_suite::metadata::multikey(
                        &sig::SecretKey::from_seed(23).public_key(),
                    )
                    .unwrap();
                    source+=&format!("<urn:subject> <{VC}confidenceMethod> <urn:holder:key> .\n<urn:holder:key> <{TYPE}> <https://w3id.org/security#Multikey> .\n<urn:holder:key> <https://w3id.org/security#publicKeyMultibase> \"{key}\" .\n");
                }
            }
            let credential = poseidon::issue(&source, &config, &key, Fr::from(i as u32 + 101))
                .map_err(|e| Error::Invalid(e.to_string()))?;
            let cred = Credential {
                credential,
                issuer: key.public_key(),
                issuer_index: 0,
                issuer_siblings: vec![],
            };
            let member = cred.trust_member()?;
            issuers.push(SuiteEncoder.encode(&member.issuer.clone().into())?);
            if roster.is_none()
                && !policy.trust_members.iter().any(|m| {
                    m.issuer == member.issuer
                        && m.verification_method == member.verification_method
                        && m.key == member.key
                })
            {
                policy.trust_members.push(member);
            }
            cells.push(cred.cells_with_profile(i as u32, plan.opening_profile())?);
            credentials.push(cred);
        }
        for cred in &mut credentials {
            let (_, index, path) = cred.authorization_path(&policy.trust_members)?;
            cred.issuer_index = index.into();
            cred.issuer_siblings = path
                .iter()
                .map(|w| Fr::from_be_bytes_mod_order(w))
                .collect();
        }
        let evidence = make_evidence(&plan, &credentials, &mut policy, purpose)?;
        let dataset = credential::assemble_dataset(&cells, &issuers, DIGEST)?;
        let trace = interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder)?;
        let mut fixture = Self {
            plan,
            credentials,
            trace,
            policy,
            public: Vec::new(),
            evidence,
        };
        let terms = x["resultTerms"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| t.as_str().unwrap().parse().unwrap())
            .collect::<Vec<_>>();
        // A raw trace whose computed terms are not listed keeps a zero digest.
        if fixture.release(&terms).is_err() {
            fixture.reconstruct()?;
        }
        Ok(fixture)
    }
    /// Fix the result digest from the released RDF, as a prover does.
    pub fn release(&mut self, terms: &[oxrdf::Term]) -> Result<Answer, Error> {
        let vocabulary = release_vocabulary(&self.credentials, terms)?;
        let answer = self.trace.release(&self.plan, &vocabulary, &SuiteEncoder)?;
        self.reconstruct()?;
        Ok(answer)
    }
    pub fn reconstruct(&mut self) -> Result<(), Error> {
        self.public = self.public_for(&self.trace)?;
        Ok(())
    }
    fn public_for(&self, trace: &Trace) -> Result<Vec<u8>, Error> {
        self.statement(Statement {
            request_digest: DIGEST,
            input_commitment: self.commitment()?,
            signature_mode: 1,
            result: trace.witness_result(&self.plan)?,
            result_digest: trace.result_digest,
        })
    }

    pub fn commitment(&self) -> Result<[u8; 32], Error> {
        credential::dataset_commitment_with(&self.credentials, SALT, self.plan.commitment_hash())
    }

    // Keep the raw trace path above for circuit controls. Campaign admission
    // also reconstructs the statement independently from the released RDF.
    pub fn check_release(&self, terms: &[oxrdf::Term]) -> Result<Duration, Error> {
        let vocabulary = release_vocabulary(&self.credentials, terms)?;
        let answer = Answer::release(&self.trace.result, &self.plan, &vocabulary, &SuiteEncoder)?;
        let commitment = self.commitment()?;
        let start = Instant::now();
        let expected = self.statement(Statement::for_answer(
            &self.plan, DIGEST, commitment, 1, &answer,
        )?)?;
        if expected != self.public {
            return Err(Error::Invalid("released statement mismatch".into()));
        }
        Ok(start.elapsed())
    }

    fn statement(&self, statement: Statement) -> Result<Vec<u8>, Error> {
        let envelope = envelope_policy::derive(&self.policy)?.into();
        Ok(statement::public_input_bytes(
            &Layout::new(&self.plan)
                .reconstruct_authenticated_with_envelope(&self.plan, &statement, &envelope)?,
        ))
    }
    pub fn noir_toml(&self) -> Result<String, Error> {
        self.noir_trace(&self.trace)
    }
    pub fn noir_trace(&self, trace: &Trace) -> Result<String, Error> {
        witness::prover_toml_enveloped(
            &self.plan,
            &self.credentials,
            trace,
            DIGEST,
            SALT,
            witness::EnvelopeInput {
                policy: &self.policy,
                evidence: &self.evidence,
                revealed: None,
            },
        )
    }
    pub fn input(&self) -> BackendWitness<'_> {
        BackendWitness {
            credentials: &self.credentials,
            trace: &self.trace,
            salt: SALT,
            evidence: &self.evidence,
            public: &self.public,
        }
    }
}
impl Fixture {
    // Change only the public answer. Both renderers derive padding and the
    // binding from this trace, leaving all private operator tables intact.
    pub fn altered_result(&self) -> Trace {
        let mut trace = self.trace.clone();
        match &mut trace.result {
            ResultValue::Construct(rows) => {
                if rows.pop().is_none() {
                    let term = oxrdf::NamedNode::new_unchecked("urn:extra");
                    rows.push(vec![SuiteEncoder.encode(&term.into()).unwrap(); 3]);
                }
            }
            ResultValue::Ask(value) => *value = !*value,
            ResultValue::Select { variables, rows } => {
                if rows.pop().is_none() {
                    rows.push(vec![Default::default(); variables.len()]);
                }
            }
        }
        trace
    }

    // Change only the measured output. Keep table order, canonical cells,
    // padding, downstream tables and the public answer intact.
    pub fn altered_outputs(&self) -> Vec<(&'static str, Trace)> {
        use sparq_zk_query::{
            interp_closed_group::AggregateKind, plan::Operator, plan_closed::ClosedOperator,
        };

        let mut controls = Vec::new();
        for (i, node) in self.plan.nodes().iter().enumerate() {
            let Operator::Closed(op) = &node.operator else {
                continue;
            };
            match op {
                ClosedOperator::Group {
                    input,
                    keys,
                    aggregates,
                } if keys.is_empty() => {
                    // The global aggregate controls have one output row and column.
                    let [agg] = aggregates.as_slice() else {
                        continue;
                    };
                    let actual = self.trace.tables[i].rows[0][0];
                    let (label, other) = match agg.kind {
                        AggregateKind::Avg => {
                            let decimal = |s| {
                                let lit = oxrdf::Literal::new_typed_literal(
                                    s,
                                    oxrdf::vocab::xsd::DECIMAL,
                                );
                                SuiteEncoder.encode(&lit.into()).unwrap()
                            };
                            let alternative = decimal("3.5");
                            (
                                "avg",
                                if actual == alternative {
                                    decimal("2.5")
                                } else {
                                    alternative
                                },
                            )
                        }
                        AggregateKind::Sample => {
                            let source = *input as usize;
                            let schema = &self.plan.nodes()[source].output.variables;
                            let operand =
                                schema.iter().position(|v| Some(*v) == agg.operand).unwrap();
                            let candidate = self.trace.tables[source]
                                .rows
                                .iter()
                                .map(|r| r[operand])
                                .find(|cell| cell.bound && !cell.same_term(actual));
                            // The unambiguous corpus case repeats one term.
                            ("sample", candidate.unwrap_or_default())
                        }
                        _ => continue,
                    };
                    if actual != other {
                        let mut trace = self.trace.clone();
                        trace.tables[i].rows[0][0] = other;
                        controls.push((label, trace));
                    }
                }
                ClosedOperator::PathNegated { .. } if !self.trace.tables[i].rows.is_empty() => {
                    let mut trace = self.trace.clone();
                    trace.tables[i].rows.pop();
                    controls.push(("negated", trace));
                }
                _ => {}
            }
        }
        controls
    }

    pub fn controls(&self) -> Vec<&'static str> {
        use sparq_zk_acir::emit;
        let mut trace = self.trace.clone();
        if trace.tables[0].rows.is_empty() {
            trace.tables[0].rows.push(vec![
                Default::default();
                self.plan.nodes()[0].output.variables.len()
            ]);
        } else {
            trace.tables[0].rows.pop();
        }
        let check = |input| {
            assert!(
                matches!(emit(&self.plan,Some(input)),Err(Error::Invalid(ref why)) if why.starts_with("ACIR constraint"))
            )
        };
        check(BackendWitness {
            trace: &trace,
            ..self.input()
        });
        let mut creds = self.credentials.clone();
        creds[0].credential.signature.s += ark_ed_on_bn254::Fr::from(1);
        check(BackendWitness {
            credentials: &creds,
            ..self.input()
        });
        let mut digest = self.public.clone();
        digest[31] ^= 1;
        check(BackendWitness {
            public: &digest,
            ..self.input()
        });
        let result = self.public_for(&self.altered_result()).unwrap();
        let input = BackendWitness {
            public: &result,
            ..self.input()
        };
        assert_eq!(
            emit(&self.plan, Some(input)).err(),
            Some(Error::Invalid("ACIR constraint in answer".into()))
        );
        let mut checked = Vec::new();
        for (label, trace) in self.altered_outputs() {
            let input = BackendWitness {
                trace: &trace,
                ..self.input()
            };
            let section = if label == "negated" {
                "negated path output"
            } else {
                "group output"
            };
            assert_eq!(
                emit(&self.plan, Some(input)).err(),
                Some(Error::Invalid(format!("ACIR constraint in {section}"))),
                "{label}"
            );
            checked.push(label);
        }
        checked
    }
}

const VC: &str = "https://www.w3.org/2018/credentials#";
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const STATUS: &str = "https://www.w3.org/ns/credentials/status#";

fn make_evidence(
    plan: &Plan,
    creds: &[Credential],
    policy: &mut PolicyInput,
    purpose: oxrdf::Literal,
) -> Result<EnvelopeWitness, Error> {
    use sparq_zk_query::{
        envelope_policy::{AcceptedSnapshots, HolderBinding},
        witness::{CredentialEvidence, HolderWitness, StatusWitness},
    };
    let mut evidence = EnvelopeWitness::default();
    let f = plan.envelope_features();
    if f.holder {
        let key = sig::SecretKey::from_seed(23);
        policy.holder_binding = Some(HolderBinding { issuers: None });
        evidence.holders.push(HolderWitness {
            key: key.public_key(),
            signature: sig::sign_deterministic(&key, &envelope_policy::holder_message(&DIGEST)),
        });
    }
    let instant = 1_788_220_800_000;
    policy.validity_time = f.validity.then_some(instant);
    policy.earliest_created = f.freshness.then_some(instant);
    if !f.status {
        return Ok(evidence);
    }
    let mut node = envelope_policy::status_leaf(false);
    let mut empty = Fr::from(0);
    let mut path = Vec::new();
    for _ in 0..32 {
        path.push(poseidon::field_bytes(empty));
        node = sparq_zk::poseidon2::hash(&[node, empty]);
        empty = sparq_zk::poseidon2::hash(&[empty, empty]);
    }
    let root = poseidon::field_bytes(node);
    let encoded = |t| poseidon::field_bytes(poseidon::term_cell(&t, 0).unwrap().enc);
    let purpose = encoded(purpose.into());
    let mut digests = Vec::new();
    for i in 0..creds.len() {
        let list = encoded(oxrdf::NamedNode::new_unchecked(format!("urn:list:{i}")).into());
        digests.push(envelope_policy::snapshot_digest(
            list, purpose, 1, 32, root,
        )?);
    }
    for (cred, &digest) in creds.iter().zip(&digests) {
        let (_, accepted_index, accepted_siblings) =
            envelope_policy::canonical_set_membership(&digests, digest)?;
        let quad_index = oxttl::NQuadsParser::new()
            .for_slice(cred.credential.document.as_bytes())
            .position(|q| q.unwrap().predicate.as_str() == format!("{VC}credentialStatus"))
            .unwrap();
        evidence.credentials.push(CredentialEvidence {
            holder_slot: 0,
            statuses: vec![StatusWitness {
                quad_index,
                bit_len: 1,
                depth: 32,
                root,
                accepted_index,
                accepted_siblings,
                bit: false,
                path_index: 0,
                path: path.clone(),
            }],
        });
    }
    policy.accepted_snapshots = Some(AcceptedSnapshots {
        digests,
        allow_missing: false,
    });
    Ok(evidence)
}

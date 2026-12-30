use crate::codec::{bytes, digest, err, hex, word, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sparq_query_protocol::*;
use sparq_zk::sig;
use sparq_zk_query::{
    capacity::{Bounds, BucketPolicy, OpeningProfile},
    envelope_policy::{AcceptedSnapshots, HolderBinding, PolicyInput, TrustMember},
    lower::lower,
    plan::{CommitmentHash, EnvelopeFeatures, Plan, ResultForm},
    request::{self, Request, SignatureMode},
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TrustMemberWire {
    pub issuer: String,
    pub verification_method: String,
    pub public_key: String,
}

/// Holder binding: omit `issuers` to bind every credential; a present list is nonempty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HolderBindingWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuers: Option<Vec<String>>,
}
/// Verifier-curated status snapshot digests (see `statusSnapshot`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotsWire {
    pub digests: Vec<String>,
    #[serde(default)]
    pub allow_missing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Limits {
    pub credentials: u32,
    pub quads_per_credential: u32,
    pub rows_per_table: u32,
}
impl Limits {
    pub fn bounds(&self) -> Bounds {
        Bounds {
            credentials: self.credentials,
            quads_per_credential: self.quads_per_credential,
            rows_per_table: self.rows_per_table,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SignatureModeWire {
    Hidden,
    Revealed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CommitmentHashWire {
    Sha256,
    Poseidon2,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Policy {
    pub bounds: Limits,
    pub trusted_issuers: Vec<String>,
    #[serde(default)]
    pub trust_members: Vec<TrustMemberWire>,
    pub audience: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature_mode: Option<SignatureModeWire>,
    /// The hash of the salted dataset commitment, a part of the plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commitment_hash: Option<CommitmentHashWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_quad_bounds: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_commitment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_presentation_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_result_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_binding: Option<HolderBindingWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_snapshots: Option<SnapshotsWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validity_time: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_created: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_row_bounds: Option<Vec<u32>>,
    /// Lexical opening limits; holder keys need `long-objects`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_run: Option<u32>,
}
impl Policy {
    pub fn normalize(&self) -> Result<Self> {
        let mut p = self.clone();
        if p.signature_mode == Some(SignatureModeWire::Hidden) {
            p.signature_mode = None;
        }
        if p.commitment_hash == Some(CommitmentHashWire::Sha256) {
            p.commitment_hash = None;
        }
        if p.opening_profile.as_deref() == Some(OpeningProfile::default().name()) {
            p.opening_profile = None;
        }
        p.profile()?;
        if let Some(HolderBindingWire {
            issuers: Some(issuers),
        }) = &mut p.holder_binding
        {
            for issuer in issuers.iter() {
                oxrdf::NamedNode::new(issuer.as_str()).map_err(err)?;
            }
            issuers.sort();
            issuers.dedup();
        }
        if let Some(snapshots) = &mut p.accepted_snapshots {
            snapshots.digests = snapshots
                .digests
                .iter()
                .map(|d| word(d).map(|w| hex(&w)))
                .collect::<Result<_>>()?;
            snapshots.digests.sort();
            snapshots.digests.dedup();
        }
        if self.envelope_features() != EnvelopeFeatures::default() && self.trust_members.is_empty()
        {
            return Err("credential envelope features need canonical trust members".into());
        }
        p.trusted_issuers = self.keys()?.iter().map(sig::public_key_to_hex).collect();
        p.trusted_issuers.sort();
        p.trusted_issuers.dedup();
        if p.trusted_issuers.is_empty() {
            return Err("trusted issuer set is empty".into());
        }
        for member in &mut p.trust_members {
            let key =
                sig::public_key_from_hex(&member.public_key).ok_or("trust member key rejected")?;
            member.public_key = sig::public_key_to_hex(&key);
        }
        p.trust_members.sort();
        p.trust_members.dedup();
        if !p.trust_members.is_empty() {
            p.envelope_policy()?;
        }
        Ok(p)
    }
    pub fn envelope_policy(&self) -> Result<PolicyInput> {
        if self.trust_members.is_empty() {
            return Err("canonical trust members required".into());
        }
        let mut keys: Vec<_> = self
            .trust_members
            .iter()
            .map(|m| m.public_key.clone())
            .collect();
        keys.sort();
        keys.dedup();
        if keys != self.trusted_issuers {
            return Err("trust member keys differ from trusted issuers".into());
        }
        let trust_members = self
            .trust_members
            .iter()
            .map(|m| {
                Ok(TrustMember {
                    issuer: oxrdf::NamedNode::new(m.issuer.clone()).map_err(err)?,
                    verification_method: oxrdf::NamedNode::new(m.verification_method.clone())
                        .map_err(err)?,
                    key: sig::public_key_from_hex(&m.public_key)
                        .ok_or("trust member key rejected")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let policy = PolicyInput {
            trust_members,
            holder_binding: self
                .holder_binding
                .as_ref()
                .map(|h| {
                    Ok::<_, String>(HolderBinding {
                        issuers: h
                            .issuers
                            .as_ref()
                            .map(|list| {
                                list.iter()
                                    .map(|i| oxrdf::NamedNode::new(i.as_str()).map_err(err))
                                    .collect::<Result<Vec<_>>>()
                            })
                            .transpose()?,
                    })
                })
                .transpose()?,
            accepted_snapshots: self
                .accepted_snapshots
                .as_ref()
                .map(|a| {
                    Ok::<_, String>(AcceptedSnapshots {
                        digests: a.digests.iter().map(|d| word(d)).collect::<Result<_>>()?,
                        allow_missing: a.allow_missing,
                    })
                })
                .transpose()?,
            validity_time: self.validity_time,
            earliest_created: self.earliest_created,
        };
        sparq_zk_query::envelope_policy::derive(&policy).map_err(err)?;
        Ok(policy)
    }
    pub fn keys(&self) -> Result<Vec<sig::PublicKey>> {
        self.trusted_issuers
            .iter()
            .map(|key| {
                sig::public_key_from_hex(key).ok_or_else(|| "trusted issuer key rejected".into())
            })
            .collect()
    }
    pub fn profile(&self) -> Result<OpeningProfile> {
        if let Some(run) = self.opened_run {
            let presence = match self.opening_profile.as_deref() {
                Some("indexed-presence") => true,
                Some("indexed") => false,
                _ => return Err("openedRun requires an indexed opening".into()),
            };
            return Ok(OpeningProfile::Indexed { run, presence });
        }
        match self.opening_profile.as_deref() {
            None => Ok(OpeningProfile::default()),
            Some(name) => [
                OpeningProfile::Solid,
                OpeningProfile::LongObjects,
                OpeningProfile::Extended,
                OpeningProfile::Wide,
            ]
            .into_iter()
            .find(|p| p.name() == name)
            .ok_or_else(|| "opening profile rejected".into()),
        }
    }
    /// Circuit consumers follow the requested policy properties, as in the native request.
    pub fn envelope_features(&self) -> EnvelopeFeatures {
        EnvelopeFeatures {
            holder: self.holder_binding.is_some(),
            status: self.accepted_snapshots.is_some(),
            validity: self.validity_time.is_some(),
            freshness: self.earliest_created.is_some(),
        }
    }
    /// The same plan shaping as the query crate's request reconstruction: lower, opening
    /// profile, envelope features, per-table rows, then per-credential quad bounds.
    pub fn plan(&self, query: &str) -> Result<Plan> {
        let bounds = self.bounds.bounds();
        let mut plan = lower(query, bounds)
            .map_err(err)?
            .with_opening_profile(self.profile()?)
            .with_envelope_features(self.envelope_features())
            .with_commitment_hash(match self.commitment_hash {
                Some(CommitmentHashWire::Poseidon2) => CommitmentHash::Poseidon2,
                _ => CommitmentHash::Sha256,
            });
        if plan.form() == ResultForm::Construct {
            return Err("CONSTRUCT is outside the Node catalogue".into());
        }
        if let Some(rows) = &self.table_row_bounds {
            plan = sparq_zk_query::plan_closed::with_row_bounds(plan, bounds, rows).map_err(err)?;
        }
        if let Some(limits) = &self.credential_quad_bounds {
            plan = plan.with_credential_quad_bounds(limits).map_err(err)?;
        }
        Ok(plan)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RequestWire {
    pub query: String,
    pub policy: Policy,
    pub nonce: String,
    pub plan_hash: String,
    pub verification_key: String,
    pub digest: String,
    pub request_rdf: String,
}
fn id(s: &str) -> Result<Identifier> {
    Identifier::new(s).map_err(err)
}
pub(crate) fn native(query: &str, p: &Policy, nonce: &str, key: &[u8]) -> Result<Request> {
    let plan = p.plan(query)?;
    let envelope = p.envelope_policy()?;
    let anchor = p
        .input_commitment
        .as_deref()
        .map(word)
        .transpose()?
        .map(Digest32::new)
        .transpose()
        .map_err(err)?;
    let is_ask = plan.form() == ResultForm::Ask;
    let requirements = QueryRequirements::new(RequirementsSpec {
        contract: if is_ask {
            ResultContract::AskBoolean
        } else {
            ResultContract::SelectSequence
        },
        mode: EvaluationMode::ExactBounded,
        authority: if anchor.is_some() {
            ScopeAuthority::VerifierAgreedAnchor
        } else {
            ScopeAuthority::HolderDeclared
        },
        anchor,
        source_evidence: Some(SourceEvidence::IssuerAuthenticated),
        status: Some(if p.accepted_snapshots.is_some() {
            StatusPolicy::Required
        } else {
            StatusPolicy::NotRequested
        }),
        holder: Some(if p.holder_binding.is_some() {
            HolderPolicy::Required
        } else {
            HolderPolicy::BearerAccepted
        }),
        assembly: DatasetAssembly::UnionDefaultGraph,
        query_profile: QueryProfile {
            dialect: id(request::DIALECT)?,
            fragment: id(request::PROFILE)?,
        },
        accepted_suites: vec![id(plan.opening_profile().suite())?],
        accepted_mappings: vec![id(request::PROFILE)?],
        accepted_linking: vec![id(request::PROFILE)?],
        resources: ResourceBounds::new(
            p.max_result_size.unwrap_or(p.bounds.rows_per_table),
            p.max_presentation_bytes.unwrap_or(1 << 24),
        )
        .map_err(err)?,
        methods: vec![request::descriptor(&plan, key).map_err(err)?],
    })
    .map_err(err)?;
    let stored = StoredRequest::new(StoredRequestSpec {
        requirements,
        query: query.into(),
        challenge: Challenge32::new(word(nonce)?).map_err(err)?,
        audience: id(&p.audience)?,
        not_before: p
            .not_before
            .ok_or("stored request needs its validity start")?,
        not_after: p.not_after.ok_or("stored request needs its validity end")?,
        form: if is_ask {
            QueryForm::Ask
        } else {
            QueryForm::Select
        },
        base_iri: None,
        describe_policy: None,
    })
    .map_err(err)?;
    Request::new_authenticated_with_envelope_profile_and_table_rows(
        stored,
        p.bounds.bounds(),
        key.to_vec(),
        envelope,
        p.credential_quad_bounds.as_deref(),
        p.profile()?,
        p.table_row_bounds.as_deref(),
    )
    .and_then(|request| {
        request.with_signature_mode(match p.signature_mode {
            Some(SignatureModeWire::Revealed) => SignatureMode::Revealed,
            Some(SignatureModeWire::Hidden) | None => SignatureMode::Hidden,
        })
    })
    .map_err(err)
}
/// A plan hash names a query shape, not a program. Accept a key only together
/// with the plan hash it is pinned to in this release.
pub(crate) fn checked_key(plan: &Plan, key: &[u8]) -> Result<()> {
    let table: Value = serde_json::from_str(crate::CATALOGUE).map_err(err)?;
    let h = hex(&plan.hash());
    let entry = table["entries"]
        .as_array()
        .ok_or("catalogue rejected")?
        .iter()
        .find(|e| e["planHash"] == h)
        .ok_or("missing catalogue plan")?;
    if entry["vkSha256"].as_str() != Some(digest(key).as_str()) {
        return Err("verification key mismatch".into());
    }
    Ok(())
}
pub(crate) fn checked_holder_key(plan: &Plan, key: &[u8]) -> Result<()> {
    checked_key(plan, key)?;
    BucketPolicy::catalogue()
        .and_then(|policy| policy.check(plan))
        .map_err(err)
}
pub(crate) fn create(input: &str) -> Result<RequestWire> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Input {
        query: String,
        policy: Policy,
        nonce: String,
        verification_key: String,
        clock: u64,
    }
    let input: Input = crate::codec::parse(input)?;
    let mut policy = input.policy.normalize()?;
    policy.not_before.get_or_insert(input.clock);
    policy.not_after.get_or_insert(
        input
            .clock
            .checked_add(3600)
            .ok_or("request time overflow")?,
    );
    let key = bytes(&input.verification_key)?;
    let plan = policy.plan(&input.query)?;
    checked_holder_key(&plan, &key)?;
    let nonce = hex(&word(&input.nonce)?);
    let request = native(&input.query, &policy, &nonce, &key)?;
    Ok(RequestWire {
        query: input.query,
        policy,
        nonce,
        plan_hash: hex(&plan.hash()),
        verification_key: hex(&key),
        digest: hex(&request.digest()),
        request_rdf: request.canonical_rdf().into(),
    })
}
pub(crate) fn restore(wire: &RequestWire) -> Result<Request> {
    let policy = wire.policy.normalize()?;
    if policy != wire.policy {
        return Err("noncanonical stored policy".into());
    }
    let key = bytes(&wire.verification_key)?;
    let request = native(&wire.query, &policy, &wire.nonce, &key)?;
    if wire.plan_hash != hex(&request.plan().map_err(err)?.hash())
        || wire.digest != hex(&request.digest())
        || wire.request_rdf != request.canonical_rdf()
        || wire.nonce != hex(request.stored().challenge().as_bytes())
        || wire.verification_key != hex(&key)
    {
        return Err("stored request reconstruction differs".into());
    }
    Ok(request)
}
pub(crate) fn plan_info(input: &str) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        query: String,
        policy: Policy,
    }
    let input: Input = crate::codec::parse(input)?;
    let policy = input.policy.normalize()?;
    let plan = policy.plan(&input.query)?;
    let package = sparq_zk_query::codegen::generate(&plan).map_err(err)?;
    let capacity = plan.capacity();
    Ok(
        json!({"planHash":hex(&plan.hash()),"packageName":package.name,"files":package.files,
        "capacity":{"credentials":capacity.credentials,"quadsPerCredential":capacity.quads_per_credential,"rowsPerTable":capacity.rows_per_table},
        "publicInputDeclarations":sparq_zk_query::statement::Layout::new(&plan).declarations_authenticated()}),
    )
}
pub(crate) fn freshness(request: &Request, clock: u64) -> Result<()> {
    if clock < request.stored().not_before() || clock >= request.stored().not_after() {
        Err("request validity window".into())
    } else {
        Ok(())
    }
}
pub(crate) fn agreement(request: &Request, commitment: [u8; 32]) -> Result<()> {
    if request
        .stored()
        .requirements()
        .anchor()
        .is_some_and(|a| a.as_bytes() != &commitment)
    {
        Err("dataset commitment agreement".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both halves of an indexed choice travel over the wire, and half of one is
    /// refused rather than quietly dropped out of the plan the hash commits.
    #[test]
    fn an_indexed_wire_profile_needs_both_the_name_and_the_run() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../js/zk-query/test/fixtures/authenticated.json"
        ))
        .unwrap();
        let wire: RequestWire = serde_json::from_value(fixture["request"].clone()).unwrap();
        let with = |name: Option<&str>, run: Option<u32>| {
            let mut policy = wire.policy.clone();
            policy.opening_profile = name.map(str::to_owned);
            policy.opened_run = run;
            policy.profile()
        };
        assert_eq!(
            with(Some("indexed"), Some(3)).unwrap(),
            OpeningProfile::Indexed {
                run: 3,
                presence: false
            }
        );
        assert_eq!(
            with(Some("indexed-presence"), Some(1)).unwrap(),
            OpeningProfile::Indexed {
                run: 1,
                presence: true
            }
        );
        for refused in [
            with(Some("solid"), Some(3)),
            with(None, Some(3)),
            with(Some("indexed"), None),
            with(Some("indexed-presence"), None),
        ] {
            assert!(refused.is_err(), "{:?}", refused);
        }
    }

    /// The request's canonical RDF declares the method identifier of its
    /// opening profile, the same one the descriptor carries. Making
    /// `request::method` constant makes the assertions below fail.
    #[test]
    fn the_request_rdf_declares_the_profile_s_method_identifier() {
        use sparq_zk_query::request::{descriptor, method, INDEXED_METHOD, METHOD};
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../js/zk-query/test/fixtures/authenticated.json"
        ))
        .unwrap();
        let wire: RequestWire = serde_json::from_value(fixture["request"].clone()).unwrap();
        let key = bytes(&wire.verification_key).unwrap();
        for (name, run, expected) in [
            (None, None, METHOD),
            (Some("indexed"), Some(1), INDEXED_METHOD),
        ] {
            let mut policy = wire.policy.clone();
            policy.opening_profile = name.map(str::to_owned);
            policy.opened_run = run;
            let request = native(&wire.query, &policy, &wire.nonce, &key).unwrap();
            let plan = request.plan().unwrap();
            assert_eq!(method(plan.opening_profile()), expected);
            assert_eq!(descriptor(&plan, &key).unwrap().method().as_str(), expected);
            assert!(
                request.canonical_rdf().contains(&format!("<{}>", expected)),
                "{}",
                request.canonical_rdf()
            );
            // The other identifier is nowhere in the same document.
            let other = if expected == METHOD {
                INDEXED_METHOD
            } else {
                METHOD
            };
            assert!(!request.canonical_rdf().contains(&format!("<{}>", other)));
        }
    }

    #[test]
    fn catalogue_checks_public_row_limit_before_witness_preparation() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../js/zk-query/test/fixtures/authenticated.json"
        ))
        .unwrap();
        let mut wire: RequestWire = serde_json::from_value(fixture["request"].clone()).unwrap();
        let allowed_plan = wire.policy.plan(&wire.query).unwrap();
        let allowed = json!({ "request": wire, "clock": 1 });
        let admitted = crate::host_call("holder", &allowed.to_string()).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&admitted).unwrap()["planHash"],
            wire.plan_hash
        );

        // Keep the rounded table buckets and independent bound check while
        // changing the exact public limit.
        wire.policy.bounds.rows_per_table = 3;
        wire.policy.table_row_bounds = Some(
            allowed_plan
                .nodes()
                .iter()
                .map(|node| node.output.capacity)
                .collect(),
        );
        let key = bytes(&wire.verification_key).unwrap();
        let request = native(&wire.query, &wire.policy, &wire.nonce, &key).unwrap();
        let plan = request.plan().unwrap();
        assert_eq!(hex(&plan.hash()), wire.plan_hash);
        wire.digest = hex(&request.digest());
        wire.request_rdf = request.canonical_rdf().into();
        let denied = json!({ "request": wire, "clock": 1, "credentials": null });

        let refusal = "row buckets not allowed by holder policy";
        assert_eq!(checked_holder_key(&plan, &key).unwrap_err(), refusal);
        for operation in ["holder", "prepareProof"] {
            assert_eq!(
                crate::host_call(operation, &denied.to_string()).unwrap_err(),
                refusal
            );
        }
        let creation = json!({
            "query": wire.query, "policy": wire.policy, "nonce": wire.nonce,
            "verificationKey": wire.verification_key, "clock": 1,
        });
        assert_eq!(
            crate::host_call("request", &creation.to_string()).unwrap_err(),
            refusal
        );
    }
}

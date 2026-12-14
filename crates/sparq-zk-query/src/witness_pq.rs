//! Witness rendering for the opt-in post-quantum issuer suite members.
use super::{
    envelope::raw_credential, json_toml, metadata_opening, render_slots, resource_digest,
    resource_opening, term_opening_with_capacity, Slots,
};
use crate::{
    credential::{commit_messages, SuiteEncoder, CREATION_CAPACITY, METHOD_CAPACITY},
    credential_pq::{self, PqCredential, PqIssuer, PqTrustMember},
    envelope_policy::PolicyInput,
    interp::{EncodeTerm, Trace, Word},
    plan::{IssuerSuite, Plan},
    statement::EnvelopeInputs,
    Error,
};
use serde_json::{json, Value};
use sparq_merkle_suite::{poseidon as suite, Fr};
use sparq_zk::field::field_to_hex;

/// Holder evidence for one slot: the attested hash key and its preimage.
#[derive(Clone, Debug)]
pub struct HashHolderWitness {
    pub secret: Fr,
}

/// Private and public inputs of one post-quantum presentation.
pub struct PqInput<'a> {
    pub policy: &'a PolicyInput,
    pub members: &'a [PqTrustMember],
    /// Holder slots in order; each credential names its slot.
    pub holders: &'a [HashHolderWitness],
    /// Holder slot of each presented credential, when holder binding applies.
    pub holder_slots: &'a [u32],
}

fn padded(values: Vec<String>, capacity: usize) -> Vec<String> {
    let mut values = values;
    values.resize(capacity, "0".into());
    values
}

fn proof(c: &PqCredential, capacity: u32) -> Result<Value, Error> {
    let config = c.config_digest();
    let metadata = c.metadata()?;
    let salts = (0..capacity)
        .map(|i| {
            field_to_hex(&if i < c.count {
                suite::leaf_salt(c.salt, i)
            } else {
                Fr::from(0u64)
            })
        })
        .collect::<Vec<_>>();
    let mut proof = json!({
        "created": metadata_opening(metadata.created.as_ref(), CREATION_CAPACITY)?,
        "method": resource_opening(metadata.verification_method.as_ref(), METHOD_CAPACITY)?,
        "salt": field_to_hex(&c.salt), "salts": salts,
        "config": [u128::from_be_bytes(config[..16].try_into().unwrap()).to_string(),
                   u128::from_be_bytes(config[16..].try_into().unwrap()).to_string()],
        "issuer_index": c.issuer_index,
        "issuer_siblings": padded(c.issuer_siblings.iter().map(field_to_hex).collect(), 4),
    });
    match &c.issuer {
        PqIssuer::HashBased { key, signature } => {
            proof["pk"] = json!({"id": key.id.to_string(), "root": field_to_hex(&key.root)});
            proof["sig"] = json!({"q": signature.q, "c": field_to_hex(&signature.c),
                "y": signature.y.iter().map(field_to_hex).collect::<Vec<_>>(),
                "path": signature.path.iter().map(field_to_hex).collect::<Vec<_>>()});
        }
        PqIssuer::MlDsa44 { key, .. } => {
            proof["key"] = json!(field_to_hex(&sparq_merkle_suite::mldsa::key_digest(key)));
        }
    }
    Ok(proof)
}

fn padding_proof(suite_member: IssuerSuite, capacity: u32) -> Result<Value, Error> {
    let mut proof = json!({
        "created": metadata_opening(None, CREATION_CAPACITY)?,
        "method": resource_opening(None, METHOD_CAPACITY)?,
        "salt": "0", "salts": vec!["0"; capacity as usize], "config": ["0", "0"],
        "issuer_index": 0, "issuer_siblings": vec!["0"; 4],
    });
    if suite_member == IssuerSuite::HashBased {
        let p = sparq_zk::hbs::Params::SUITE;
        proof["pk"] = json!({"id": "0", "root": "0"});
        proof["sig"] = json!({"q": 0, "c": "0", "y": vec!["0"; p.chains() as usize],
            "path": vec!["0"; p.height as usize]});
    } else {
        proof["key"] = json!("0");
    }
    Ok(proof)
}

fn quad_openings(c: Option<&PqCredential>, capacity: u32, object: usize) -> Result<Value, Error> {
    let mut quads = vec![];
    for q in c.map(PqCredential::quads).transpose()?.unwrap_or_default() {
        let mut o = term_opening_with_capacity(Some(&q.object), object)?;
        o.as_object_mut().unwrap().remove("bound");
        quads.push(json!({
            "subject": resource_digest(Some(&oxrdf::Term::from(q.subject)))?,
            "predicate": resource_digest(Some(&oxrdf::Term::NamedNode(q.predicate)))?,
            "object": o,
        }));
    }
    let mut o = term_opening_with_capacity(None, object)?;
    o.as_object_mut().unwrap().remove("bound");
    let resource = resource_digest(None)?;
    quads.resize(
        capacity as usize,
        json!({"subject": resource, "predicate": resource, "object": o}),
    );
    Ok(Value::Array(quads))
}

/// Public envelope inputs of a post-quantum presentation.
pub fn envelope_inputs(
    policy: &PolicyInput,
    members: &[PqTrustMember],
) -> Result<EnvelopeInputs, Error> {
    let envelope: EnvelopeInputs = credential_pq::derive_policy(policy, members)?.into();
    envelope.validate()?;
    Ok(envelope)
}

/// Render inputs for a canonical program generated for a post-quantum member.
/// The ML-DSA-44 member releases its signed messages and key encodings; the
/// caller presents the signatures from [`credential_pq::released_signatures`].
pub fn prover_toml_pq(
    plan: &Plan,
    credentials: &[PqCredential],
    trace: &Trace,
    digest: Word,
    salt: Word,
    input: PqInput<'_>,
) -> Result<String, Error> {
    let member = plan.issuer_suite();
    if !member.post_quantum() || credentials.iter().any(|c| c.suite() != member) {
        return Err(Error::Invalid("credential suite mismatch".into()));
    }
    let envelope = envelope_inputs(input.policy, input.members)?;
    plan.envelope_features().check(&envelope)?;
    let (credentials, _) = credential_pq::authorize(
        credentials,
        input.members,
        envelope.issuer_root,
        envelope.issuer_depth,
    )?;
    let cap = plan.capacity().credentials as usize;
    if input.holders.len() > cap
        || input
            .holder_slots
            .iter()
            .any(|&s| s as usize >= input.holders.len().max(1))
    {
        return Err(Error::Capacity("envelope evidence slots".into()));
    }
    let cells = credentials
        .iter()
        .enumerate()
        .map(|(i, c)| c.cells_with_profile(i as u32, plan.opening_profile()))
        .collect::<Result<Vec<_>, _>>()?;
    plan.check_credential_counts(&cells.iter().map(|c| c.quads.len()).collect::<Vec<_>>())?;
    let messages = credential_pq::messages(&credentials)?;
    let input_commitment = commit_messages(&messages, salt);
    let revealed = match member {
        IssuerSuite::MlDsa44 => Some(credential_pq::verify_released(
            &credential_pq::released_signatures(&credentials)?,
        )?),
        _ => None,
    };
    let object = plan.opening_profile().limits().object as usize;
    let mut raw = vec![];
    let mut proofs = vec![];
    for (c, &capacity) in plan.credential_quad_capacities().iter().enumerate() {
        let credential = credentials.get(c);
        raw.push(quad_openings(credential, capacity, object)?);
        proofs.push(match credential {
            Some(credential) => proof(credential, capacity)?,
            None => padding_proof(member, capacity)?,
        });
    }
    let mut literals = Vec::new();
    for credential in &credentials {
        for quad in credential.quads()? {
            if let oxrdf::Term::Literal(_) = &quad.object {
                literals.push((SuiteEncoder.encode(&quad.object)?, quad.object));
            }
        }
    }
    let mut out = render_slots(
        plan,
        trace,
        digest,
        salt,
        &envelope,
        Slots {
            cells: &cells,
            input_commitment,
            revealed: revealed.as_ref(),
            canonical_envelope: true,
            raw,
            proofs,
            literals: literals.clone(),
        },
    )?;
    let mut holders = vec![json!({"present": false, "key": "0", "secret": "0"}); cap];
    for (i, holder) in input.holders.iter().enumerate() {
        let key = credential_pq::holder_key(holder.secret)?;
        holders[i] = json!({"present": true, "key": field_to_hex(&key),
            "secret": field_to_hex(&holder.secret)});
    }
    out.push_str(&format!(
        "holder_evidence = {}\n",
        json_toml(&Value::Array(holders))
    ));
    for (i, n) in plan.credential_quad_capacities().into_iter().enumerate() {
        let evidence = crate::witness::CredentialEvidence {
            holder_slot: input.holder_slots.get(i).copied().unwrap_or(0),
            statuses: vec![],
        };
        out.push_str(&format!(
            "envelope_{i} = {}\n",
            json_toml(&raw_credential(
                None,
                Some(&evidence),
                n as usize,
                plan.envelope_features()
            )?)
        ));
    }
    crate::witness_closed::append_reads(plan, &literals, trace, &mut out)?;
    Ok(out)
}

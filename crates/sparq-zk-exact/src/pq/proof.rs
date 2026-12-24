//! Holder and verifier paths of the post-quantum method.
use super::{decode_field, encode_field, METHOD, PROOF_BOUND};
use crate::{
    admission::Shape,
    artifacts::pq_template,
    relation::Relation,
    statement::Statement,
    witness::{precheck, Evidence, Imported, Inputs},
    Digest, Error, Request, Result,
};
use std::sync::{Arc, LazyLock, Mutex};

type Key = sparq_whir::Key;

// Process-wide cache of compiled shapes. Each entry is derived only from
// local synthesis of a public shape, never from peer-supplied material.
type Keys = Mutex<Vec<(Shape, Arc<Key>)>>;
static KEYS: LazyLock<Keys> = LazyLock::new(Default::default);
const CACHED_KEYS: usize = 8;
/// Largest compiled shape either party derives a key for.
const MAX_ROWS: usize = 1 << 21;

fn key(shape: &Shape) -> Result<Arc<Key>> {
    if let Some((_, k)) = KEYS
        .lock()
        .map_err(|_| Error::Plan)?
        .iter()
        .find(|(s, _)| s.same_template(shape))
    {
        return Ok(k.clone());
    }
    let t = pq_template(shape)?;
    let [a, b, c] = t.matrices.as_slice() else {
        return Err(Error::Plan);
    };
    if a.len() > MAX_ROWS || t.variables > MAX_ROWS {
        return Err(Error::Capacity);
    }
    let circuit =
        sparq_whir::Circuit::from_rows(a, b, c, t.variables, 1).map_err(|_| Error::Plan)?;
    let k = Arc::new(Key::new(Arc::new(circuit), Default::default()).map_err(|_| Error::Plan)?);
    if k.proof_bytes() > PROOF_BOUND {
        return Err(Error::Capacity);
    }
    let mut keys = KEYS.lock().map_err(|_| Error::Plan)?;
    if keys.len() == CACHED_KEYS {
        keys.remove(0);
    }
    keys.push((shape.clone(), k.clone()));
    Ok(k)
}

/// The request's verification key: a digest of the locally compiled
/// matrices and the proof parameters. Both parties derive it independently.
pub fn verification_key(req: &Request) -> Result<Digest> {
    if !req.is_pq() {
        return Err(Error::Key);
    }
    Ok(key(&req.shape_for_generation()?)?.digest())
}

/// Prove one request over a holder-selected set of registry credentials.
/// Consent follows successful proving and self-verification.
pub fn prove(
    req: &Request,
    origin: &str,
    wallet: &[Imported],
    inputs: &Inputs<'_>,
    select: impl FnOnce(&Request) -> Option<Vec<usize>>,
    consent: impl FnOnce(&Request, &Evidence) -> bool,
) -> Result<Evidence> {
    if !req.is_pq() || origin != req.domain {
        return Err(Error::Refused);
    }
    let plan = req.admit(verification_key(req)?)?;
    // The holder's own anonymity floor on every listed registry root.
    if !req.issuers.iter().all(|k| {
        matches!(&k.key, crate::IssuerKey::Registry { root, .. } if root.size >= inputs.min_registry)
    }) {
        return Err(Error::Refused);
    }
    let indices = select(req).ok_or(Error::Refused)?;
    if indices.len() < req.min_credentials as usize || indices.len() > req.max_credentials as usize
    {
        return Err(Error::Refused);
    }
    let selected = indices
        .iter()
        .map(|&i| wallet.get(i).ok_or(Error::Refused))
        .collect::<Result<Vec<_>>>()?;
    let evidence = prove_selected(req, &plan, &selected, inputs).map_err(|_| Error::Refused)?;
    if !consent(req, &evidence) {
        return Err(Error::Refused);
    }
    Ok(evidence)
}

fn prove_selected(
    req: &Request,
    plan: &crate::Plan,
    selected: &[&Imported],
    inputs: &Inputs<'_>,
) -> Result<Evidence> {
    precheck(req, selected)?;
    let relation = Relation::select(req, plan, selected, inputs)?;
    let key = key(&relation.statement.shape)?;
    let answer = relation.statement.answer;
    let select = relation.statement.release.select.clone();
    let graph = relation.statement.release.graph.clone();
    let commitment = encode_field(relation.statement.pq_commitment);
    let z = relation.assign_with(key.circuit().variables(), cfg!(feature = "fast-prover"))?;
    let proof = key.prove(&z, METHOD.as_bytes()).map_err(|_| Error::Proof)?;
    let evidence = Evidence {
        graph,
        select,
        answer,
        commitment,
        proof,
    };
    verify(req, &evidence)?;
    Ok(evidence)
}

/// Verify a post-quantum presentation against its stored request.
pub fn verify(req: &Request, e: &Evidence) -> Result<()> {
    let digest = verification_key(req)?;
    let plan = req.admit(digest)?;
    if req.input_commitment.is_some_and(|k| e.commitment != k) {
        return Err(Error::Commitment);
    }
    let k = decode_field(&e.commitment)?;
    let release = if let Some(p) = &plan.program {
        p.checked(e.select.clone(), e.graph.clone())?
    } else if e.select.is_some() || e.graph.is_some() {
        return Err(Error::Encoding);
    } else {
        Default::default()
    };
    let mut statement = Statement::new(req, &plan, e.answer, Default::default(), release);
    statement.pq_commitment = k;
    let key = key(&statement.shape)?;
    if e.proof.len() != key.proof_bytes() {
        return Err(Error::Encoding);
    }
    key.verify(&[statement.public()], METHOD.as_bytes(), &e.proof)
        .map_err(|_| Error::Proof)
}

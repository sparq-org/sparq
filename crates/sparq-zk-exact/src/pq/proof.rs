//! Holder and verifier paths of the post-quantum method.
use super::{decode_field, encode_field, METHOD, PROOF_BOUND};
use crate::{
    admission::Shape,
    artifacts::{pq_template, setup_bytes, MAX_ARTIFACT},
    relation::Relation,
    statement::Statement,
    witness::{precheck, Evidence, Imported, Inputs},
    Digest, Error, Request, Result,
};
use std::sync::{Arc, LazyLock, Mutex};

type Key = sparq_whir::Key;

struct Entry {
    shape: Shape,
    bytes: usize,
    key: Arc<Key>,
}

// Process-wide cache of compiled shapes, oldest first. Each entry is derived
// only from local synthesis of a public shape, never from peer-supplied
// material.
static KEYS: LazyLock<Mutex<Vec<Entry>>> = LazyLock::new(Default::default);
const CACHED_KEYS: usize = 8;
/// Total size of the cached shapes, by the rule that bounds one shape.
const CACHED_BYTES: usize = 2 * MAX_ARTIFACT;

// Sizes of the last measured shapes that have no entry above, also of shapes
// that are too large. The choice of a lowering measures them for each request.
static SIZES: Mutex<Vec<(Shape, Result<usize>)>> = Mutex::new(Vec::new());

fn cached<T>(shape: &Shape, get: impl FnOnce(&Entry) -> T) -> Result<Option<T>> {
    let keys = KEYS.lock().map_err(|_| Error::Plan)?;
    Ok(keys.iter().find(|e| e.shape.same_template(shape)).map(get))
}

/// Size of a shape's circuit by the rule that bounds a Groth16 setup, so both
/// methods refuse oversized queries alike.
pub(crate) fn circuit_bytes(shape: Shape) -> Result<usize> {
    if let Some(bytes) = cached(&shape, |e| e.bytes)? {
        return Ok(bytes);
    }
    let find = |sizes: &[(Shape, Result<usize>)]| {
        let hit = sizes.iter().find(|(s, _)| s.same_template(&shape));
        hit.map(|(_, bytes)| *bytes)
    };
    if let Some(bytes) = find(&SIZES.lock().map_err(|_| Error::Plan)?) {
        return bytes;
    }
    let bytes = setup_bytes(shape.clone());
    let mut sizes = SIZES.lock().map_err(|_| Error::Plan)?;
    if find(&sizes).is_none() {
        if sizes.len() == CACHED_KEYS {
            sizes.drain(..1);
        }
        sizes.push((shape, bytes));
    }
    bytes
}

fn key(shape: &Shape) -> Result<Arc<Key>> {
    if let Some(key) = cached(shape, |e| e.key.clone())? {
        return Ok(key);
    }
    let (bytes, t) = pq_template(shape)?;
    let [a, b, c] = t.matrices.as_slice() else {
        return Err(Error::Plan);
    };
    let circuit = sparq_whir::Circuit::from_rows(a, b, c, t.variables, t.inputs - 1)
        .map_err(|_| Error::Plan)?;
    let params = sparq_whir::Params::for_circuit(&circuit);
    let key = Arc::new(Key::new(Arc::new(circuit), params).map_err(|_| Error::Plan)?);
    if key.proof_bytes() > PROOF_BOUND {
        return Err(Error::Capacity);
    }
    let mut keys = KEYS.lock().map_err(|_| Error::Plan)?;
    // Another thread may have compiled the same shape in the meantime.
    if let Some(e) = keys.iter().find(|e| e.shape.same_template(shape)) {
        return Ok(e.key.clone());
    }
    while keys.len() >= CACHED_KEYS
        || keys.iter().map(|e| e.bytes).sum::<usize>() + bytes > CACHED_BYTES
    {
        keys.remove(0);
    }
    keys.push(Entry {
        shape: shape.clone(),
        bytes,
        key: key.clone(),
    });
    Ok(key)
}

/// Drop every compiled or measured shape this process holds, with the prover's encoding tables.
///
/// Compiled shapes are kept for reuse, keyed by query and parameters. A later
/// request of a kept shape is answered faster, so its timing can reveal that
/// this process has handled the same query before. A holder that must not show
/// this calls `forget_keys` after each request, once no other is in progress:
/// a request that is still compiling keeps its shape afterwards.
pub fn forget_keys() {
    KEYS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    SIZES.lock().unwrap_or_else(|e| e.into_inner()).clear();
    sparq_whir::forget_tables();
}

/// The request's verification key: a digest of the locally compiled
/// matrices and the proof parameters. Both parties derive it independently.
pub fn verification_key(req: &Request) -> Result<Digest> {
    if !req.is_pq() {
        return Err(Error::Key);
    }
    Ok(key(&req.shape_for_generation()?)?.digest())
}

/// Admit a request under the key that this process derives for it.
fn admit(req: &Request) -> Result<crate::Plan> {
    if !req.is_pq() {
        return Err(Error::Key);
    }
    req.admit_derived(|shape| Ok(key(shape)?.digest()))
}

/// Prove one request over a holder-selected set of registry credentials.
/// Consent follows successful proving and self-verification. Keep
/// [`Error::TooManyRows`] and [`Error::OutsideConditions`] local, as for
/// [`crate::Approved::prove`].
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
    // Report a wrong public condition list even to a wallet that has not
    // opted in. No wallet access occurs before both checks.
    let plan = admit(req).map_err(Error::admission_refusal)?;
    if !inputs.allows(req) {
        return Err(Error::Refused);
    }
    // The holder's own anonymity floor on every listed registry root. Zero
    // means that none was chosen.
    if inputs.min_registry == 0 || !req.issuers.iter().all(|k| {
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
    let evidence = prove_selected(req, &plan, &selected, inputs).map_err(|e| match e {
        Error::TooManyRows | Error::OutsideConditions(_) => e,
        _ => Error::Refused,
    })?;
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
    let pseudonym = relation.statement.nullifier();
    let z = relation.assign_with(key.circuit().variables(), cfg!(feature = "fast-prover"))?;
    let proof = key.prove(&z, METHOD.as_bytes()).map_err(|_| Error::Proof)?;
    let evidence = Evidence {
        pseudonym,
        conditions: plan.conditions().to_vec(),
        graph,
        select,
        answer,
        commitment,
        proof,
    };
    // The plan is a function of the borrowed request alone, so admitting the
    // request a second time could only repeat the same answer.
    verify_admitted(req, plan, &evidence)?;
    Ok(evidence)
}

/// Verify a post-quantum presentation against its stored request.
pub fn verify(req: &Request, e: &Evidence) -> Result<()> {
    verify_admitted(req, &admit(req)?, e)
}

fn verify_admitted(req: &Request, plan: &crate::Plan, e: &Evidence) -> Result<()> {
    if e.conditions != plan.conditions() {
        return Err(Error::NeededConditions(crate::ConditionSet::new(
            plan.conditions(),
        )));
    }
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
    let mut statement = Statement::new(req, plan, e.answer, Default::default(), release);
    statement.pq_commitment = k;
    statement.disclose(e.pseudonym.as_ref())?;
    let key = key(&statement.shape)?;
    if e.proof.len() != key.proof_bytes() {
        return Err(Error::Encoding);
    }
    key.verify(&statement.public(), METHOD.as_bytes(), &e.proof)
        .map_err(|_| Error::Proof)
}

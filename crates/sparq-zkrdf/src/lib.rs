//! Research-grade, externally unaudited zkRDF selective disclosure for SPARQL.
#![forbid(unsafe_code)]
pub mod bbs;

/// Failure at query admission, issuance, proof generation or verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidKey,
    InvalidSignature,
    InvalidProof,
    UntrustedIssuer,
    UnsupportedRdf,
    UnsupportedQuery,
    UnsupportedComparison,
    AbsenceDependent,
    Aggregate,
    FalseAsk,
    NoSolutions,
    InvalidRequest,
    Capacity,
    Evaluation,
    WrongAnswer,
}

type Result<T> = std::result::Result<T, Error>;

mod query;
mod range;
mod rdf;

use bbs::{Proof, PublicKey};
use bls12_381_plus::Scalar;
use elliptic_curve::hash2curve::ExpandMsgXmd;
use oxrdf::{BlankNode, Term, Variable};
use query::{Claims, Plan};
pub use rdf::{issue, Credential, View};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub type Fact = [Term; 3];

/// Fixed version of the proof method. Its only signature mode is disclosed.
pub fn iri() -> &'static str {
    "urn:sparq:vcq:method:zkrdf:v1"
}

#[derive(Debug, Serialize)]
pub struct Declaration {
    pub method: &'static str,
    pub signature_mode: &'static str,
    pub cryptosuite: &'static str,
    pub evidence: &'static str,
    pub publicly_verifiable: bool,
    pub complete: bool,
}

pub fn declaration() -> Declaration {
    Declaration {
        method: iri(),
        signature_mode: "disclosed",
        cryptosuite: "zkrdf-bbs-sha256-v1",
        evidence: "selectively disclosed credentials",
        publicly_verifiable: true,
        complete: false,
    }
}

impl Declaration {
    /// Admission for a positive SELECT or ASK query. Only true ASK answers are admissible.
    pub fn admit(&self, query: &str) -> Result<()> {
        Plan::parse(query).map(|_| ())
    }

    /// Positive evidence cannot attest to the absence of solutions.
    pub fn admit_answer(&self, result: &Answer) -> Result<()> {
        match result {
            Answer::Ask(false) => Err(Error::FalseAsk),
            Answer::Select { rows, .. } if rows.is_empty() => Err(Error::NoSolutions),
            _ => Ok(()),
        }
    }
}

/// The verifier supplies the original request and trusted keys independently.
/// Challenge issuance, expiry and atomic single use belong to the verifier service.
#[derive(Clone, Debug, Serialize)]
pub struct QueryRequest {
    pub query: String,
    pub trusted_issuers: Vec<PublicKey>,
    pub domain: String,
    pub challenge: [u8; 32],
    pub max_result_size: usize,
    pub max_presentation_bytes: usize,
}

impl QueryRequest {
    fn plan(&self) -> Result<Plan> {
        if self.domain.is_empty() || self.trusted_issuers.is_empty() {
            return Err(Error::InvalidRequest);
        }
        Plan::parse(&self.query)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub enum Answer {
    Select {
        variables: Vec<String>,
        rows: Vec<Vec<Term>>,
    },
    Ask(bool),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RangeKey {
    node: BlankNode,
    variable: String,
}

/// The proof contains the randomized signature and range proofs, never issuer signatures.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    pub request_digest: [u8; 32],
    pub input_commitment: [u8; 32],
    pub view: Vec<View>,
    pub result: Answer,
    signatures: Vec<Proof>,
    ranges: Vec<(RangeKey, [range::Side; 2])>,
    challenge: Scalar,
}

impl Presentation {
    /// Decode the standalone JSON evidence within the request's byte budget.
    pub fn decode(request: &QueryRequest, bytes: &[u8]) -> Result<Self> {
        if bytes.len() > request.max_presentation_bytes {
            return Err(Error::Capacity);
        }
        serde_json::from_slice(bytes).map_err(|_| Error::InvalidProof)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|_| Error::InvalidProof)
    }
}

fn digest(value: impl Serialize) -> Result<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(&value).map_err(|_| Error::InvalidProof)?).into())
}

fn frame(bytes: &mut Vec<u8>, part: &[u8]) {
    bytes.extend((part.len() as u64).to_be_bytes());
    bytes.extend(part);
}

// All BBS commitments and all range commitments are fixed before computing
// the shared challenge. Bind the labels and the exact public statement too.
fn challenge(
    request: [u8; 32],
    input: [u8; 32],
    answer: &Answer,
    keys: &[&RangeKey],
    mut commitments: Vec<u8>,
) -> Result<Scalar> {
    commitments.extend(digest((request, input, answer, keys))?);
    Ok(Scalar::hash::<ExpandMsgXmd<Sha256>>(
        &commitments,
        b"SPARQ_ZKRDF_COMPOSITE_V1_",
    ))
}

/// Produce a holder-selected view, keeping only facts that contribute to solutions.
pub fn prove(request: &QueryRequest, credentials: &[Credential]) -> Result<Presentation> {
    let plan = request.plan()?;
    let facts = credentials
        .iter()
        .flat_map(|c| c.facts.iter().cloned())
        .collect();
    let rows = plan.evaluate(facts, &Claims::new())?;
    let result = plan.answer(&rows)?;
    let (mut used, visible) = plan.origins(&rows);
    let mut placeholders = HashMap::<Term, BlankNode>::new();
    let mut masks = HashMap::new();
    let mut view = vec![];
    let mut pending = vec![];
    let mut commitments = vec![];
    for credential in credentials {
        let statements: Vec<_> = credential
            .facts
            .iter()
            .map(|fact| {
                used.remove(fact).then(|| {
                    fact.each_ref().map(|term| {
                        if visible.contains(term) {
                            term.clone()
                        } else {
                            Term::BlankNode(placeholders.entry(term.clone()).or_default().clone())
                        }
                    })
                })
            })
            .collect();
        if statements.iter().all(Option::is_none) {
            continue;
        }
        let issuer = request
            .trusted_issuers
            .iter()
            .position(|pk| *pk == credential.issuer)
            .ok_or(Error::UntrustedIssuer)?;
        let graph = View { issuer, statements };
        let (init, input) = credential.init(&graph, &mut masks)?;
        frame(&mut commitments, &input);
        pending.push(init);
        view.push(graph);
    }
    let mut claims = Claims::new();
    let mut pending_ranges = vec![];
    for row in &rows {
        for (var, bounds) in &plan.ranges {
            let term = &row[var];
            let Some(node) = placeholders.get(term) else {
                continue;
            };
            if !claims.insert((node.clone(), var.clone())) {
                continue;
            }
            let Term::Literal(lit) = term else {
                return Err(Error::UnsupportedComparison);
            };
            let (_, x) = query::number(lit).ok_or(Error::UnsupportedComparison)?;
            let key = RangeKey {
                node: node.clone(),
                variable: var.as_str().to_owned(),
            };
            let mut input = vec![];
            let init = range::init(*bounds, x, masks[node], &mut input)?;
            frame(&mut commitments, &input);
            pending_ranges.push((key, init));
        }
    }
    let presentation = assemble(request, view, result, pending, pending_ranges, commitments)?;
    verify(request, &presentation)?;
    Ok(presentation)
}

fn assemble(
    request: &QueryRequest,
    view: Vec<View>,
    result: Answer,
    pending: Vec<bbs::Pending>,
    pending_ranges: Vec<(RangeKey, [range::Pending; 2])>,
    commitments: Vec<u8>,
) -> Result<Presentation> {
    let request_digest = digest((declaration(), request))?;
    let input_commitment = digest(&view)?;
    let keys: Vec<_> = pending_ranges.iter().map(|(k, _)| k).collect();
    let c = challenge(
        request_digest,
        input_commitment,
        &result,
        &keys,
        commitments,
    )?;
    let presentation = Presentation {
        request_digest,
        input_commitment,
        view,
        result,
        signatures: pending.into_iter().map(|p| p.finish(c)).collect(),
        ranges: pending_ranges
            .into_iter()
            .map(|(key, p)| (key, range::finish(p, c)))
            .collect(),
        challenge: c,
    };
    Ok(presentation)
}

/// Check the evidence against the verifier's request, evaluate the signed view
/// and compare the complete projected bag over that view with the claimed answer.
pub fn verify(request: &QueryRequest, presentation: &Presentation) -> Result<()> {
    let plan = request.plan()?;
    let p = presentation;
    if p.encode()?.len() > request.max_presentation_bytes {
        return Err(Error::Capacity);
    }
    declaration().admit_answer(&p.result)?;
    match &p.result {
        Answer::Select { rows, .. } if rows.len() > request.max_result_size => {
            return Err(Error::Capacity)
        }
        _ => (),
    }
    if p.request_digest != digest((declaration(), request))?
        || p.input_commitment != digest(&p.view)?
        || p.view.is_empty()
        || p.signatures.len() != p.view.len()
    {
        return Err(Error::InvalidProof);
    }
    let mut commitments = vec![];
    let mut responses = HashMap::new();
    for (graph, proof) in p.view.iter().zip(&p.signatures) {
        let key = request
            .trusted_issuers
            .get(graph.issuer)
            .ok_or(Error::UntrustedIssuer)?;
        let layout = graph.layout(*key)?;
        let input = layout
            .params
            .verify_init(proof, &layout.disclosed, p.challenge)?;
        frame(&mut commitments, &input);
        for (node, response) in layout.links.into_iter().zip(&proof.hidden) {
            if let Some(node) = node {
                if responses
                    .insert(node, *response)
                    .is_some_and(|prev| prev != *response)
                {
                    return Err(Error::InvalidProof);
                }
            }
        }
    }
    let mut claims = Claims::new();
    let mut keys = vec![];
    for (key, proof) in &p.ranges {
        let var = Variable::new(&key.variable).map_err(|_| Error::InvalidProof)?;
        let bounds = plan.ranges.get(&var).ok_or(Error::InvalidProof)?;
        let response = responses.get(&key.node).ok_or(Error::InvalidProof)?;
        let mut input = vec![];
        range::verify_init(*bounds, proof, *response, p.challenge, &mut input)?;
        frame(&mut commitments, &input);
        keys.push(key);
        if !claims.insert((key.node.clone(), var)) {
            return Err(Error::InvalidProof);
        }
    }
    if p.challenge
        != challenge(
            p.request_digest,
            p.input_commitment,
            &p.result,
            &keys,
            commitments,
        )?
    {
        return Err(Error::InvalidProof);
    }
    let facts = p
        .view
        .iter()
        .flat_map(|g| g.statements.iter().flatten().cloned())
        .collect();
    let rows = plan.evaluate(facts, &claims)?;
    if plan.answer(&rows)? != p.result {
        return Err(Error::WrongAnswer);
    }
    Ok(())
}

#[cfg(test)]
mod tests;

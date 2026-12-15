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
    /// The holder would need more than `limit` ([`MAX_SELECTIONS`]) choices of
    /// one credential per issuer IRI.
    SelectionLimit {
        limit: usize,
    },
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
use std::collections::{BTreeMap, HashMap, HashSet};

pub type Fact = [Term; 3];

// Match the disclosure limit without depending on the detached evaluator.
const MAX_CREDENTIALS: usize = 4;

/// The most choices of one credential per issuer IRI that [`prove`] tries.
pub const MAX_SELECTIONS: usize = 64;

fn check_view_count(count: usize) -> Result<()> {
    if count > MAX_CREDENTIALS {
        return Err(Error::Capacity);
    }
    Ok(())
}

/// Meaning of an accepted answer. zkRDF supports only contained results.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResultKind {
    Exact,
    Contained,
}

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
    pub result_kind: ResultKind,
}

pub fn declaration() -> Declaration {
    Declaration {
        method: iri(),
        signature_mode: "disclosed",
        cryptosuite: "zkrdf-bbs-sha256-v1",
        evidence: "selectively disclosed credentials",
        publicly_verifiable: true,
        complete: false,
        result_kind: ResultKind::Contained,
    }
}

impl Declaration {
    /// Admit a positive ASK query for a contained result.
    pub fn admit(&self, query: &str) -> Result<()> {
        if self.method != iri() || self.result_kind != ResultKind::Contained {
            return Err(Error::UnsupportedQuery);
        }
        Plan::parse(query).map(|_| ())
    }

    /// Positive evidence cannot attest to the absence of solutions.
    pub fn admit_answer(&self, result: &Answer) -> Result<()> {
        match result {
            Answer::Ask(false) => Err(Error::FalseAsk),
            Answer::Ask(true)
                if self.method == iri() && self.result_kind == ResultKind::Contained =>
            {
                Ok(())
            }
            _ => Err(Error::WrongAnswer),
        }
    }
}

/// A verifier-authorized issuer, verification method and BBS key.
#[derive(Clone, Debug, Serialize)]
pub struct IssuerKey {
    pub issuer: String,
    pub verification_method: String,
    pub key: PublicKey,
}

/// The verifier supplies the original request and trusted keys independently.
/// Challenge issuance, expiry and atomic single use belong to the verifier service.
#[derive(Clone, Debug, Serialize)]
pub struct QueryRequest {
    pub query: String,
    /// Strictly ordered by verification method IRI, with distinct public keys.
    pub trusted_issuers: Vec<IssuerKey>,
    pub domain: String,
    pub challenge: [u8; 32],
    pub max_result_size: usize,
    pub max_presentation_bytes: usize,
}

impl QueryRequest {
    // Several authorized keys can belong to one issuer. Count only the
    // credentials contributing to this presentation, by issuer IRI.
    fn view_key<'a>(&'a self, index: usize, seen: &mut HashSet<&'a str>) -> Result<&'a IssuerKey> {
        let key = self
            .trusted_issuers
            .get(index)
            .ok_or(Error::UntrustedIssuer)?;
        if !seen.insert(&key.issuer) {
            return Err(Error::UntrustedIssuer);
        }
        Ok(key)
    }

    fn plan(&self) -> Result<Plan> {
        if self.domain.is_empty() || self.trusted_issuers.is_empty() {
            return Err(Error::InvalidRequest);
        }
        let mut keys = HashSet::new();
        let mut previous = None;
        for entry in &self.trusted_issuers {
            if oxrdf::NamedNodeRef::new(&entry.issuer).is_err()
                || oxrdf::NamedNodeRef::new(&entry.verification_method).is_err()
                || previous.is_some_and(|vm| vm >= entry.verification_method.as_str())
            {
                return Err(Error::InvalidRequest);
            }
            if !keys.insert(entry.key.to_bytes()) {
                return Err(Error::InvalidKey);
            }
            previous = Some(entry.verification_method.as_str());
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
    pub result_kind: ResultKind,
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
        let presentation: Self = serde_json::from_slice(bytes).map_err(|_| Error::InvalidProof)?;
        check_view_count(presentation.view.len())?;
        Ok(presentation)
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

// A view holds at most one credential per issuer IRI. When the wallet has
// several from one issuer, try each choice in order of issuer IRI and document
// hash, and use the first under which the ASK holds, or else the first choice.
fn choose<'a>(
    request: &QueryRequest,
    plan: &Plan,
    credentials: &'a [Credential],
) -> Result<Vec<&'a Credential>> {
    let mut groups = BTreeMap::<&str, Vec<_>>::new();
    for (index, credential) in credentials.iter().enumerate() {
        if let Some(entry) = request
            .trusted_issuers
            .iter()
            .find(|entry| entry.key == credential.issuer)
        {
            let group = groups.entry(&entry.issuer).or_default();
            group.push((credential.document_hash(), index));
        }
    }
    let groups: Vec<_> = groups
        .into_values()
        .filter(|group| group.len() > 1)
        .map(|mut group| {
            group.sort();
            group
        })
        .collect();
    let choices = groups
        .iter()
        .try_fold(1usize, |n, group| {
            n.checked_mul(group.len()).filter(|&n| n <= MAX_SELECTIONS)
        })
        .ok_or(Error::SelectionLimit {
            limit: MAX_SELECTIONS,
        })?;
    let subset = |mut choice: usize| {
        let mut left_out = HashSet::new();
        for group in groups.iter().rev() {
            let keep = choice % group.len();
            choice /= group.len();
            left_out.extend(
                group
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != keep)
                    .map(|(_, &(_, index))| index),
            );
        }
        credentials
            .iter()
            .enumerate()
            .filter(|(index, _)| !left_out.contains(index))
            .map(|(_, credential)| credential)
            .collect::<Vec<_>>()
    };
    if choices > 1 {
        for choice in 0..choices {
            let selection = subset(choice);
            let facts = selection
                .iter()
                .flat_map(|c| c.facts.iter().cloned())
                .collect();
            if !plan.evaluate(facts, &Claims::new())?.is_empty() {
                return Ok(selection);
            }
        }
    }
    Ok(subset(0))
}

/// Include the facts supporting the ASK and the root metadata of each contributing credential.
/// From several credentials of one issuer IRI, the holder presents at most one.
pub fn prove(request: &QueryRequest, credentials: &[Credential]) -> Result<Presentation> {
    let plan = request.plan()?;
    let credentials = choose(request, &plan, credentials)?;
    let facts = credentials
        .iter()
        .flat_map(|c| c.facts.iter().cloned())
        .collect();
    let rows = plan.evaluate(facts, &Claims::new())?;
    let result = plan.answer(&rows)?;
    let (mut used, mut visible) = plan.origins(&rows);
    // Select credentials before adding mandatory statements. A shared root
    // fact still needs its own signed position in each contributing view.
    let mut selected = Vec::new();
    let mut issuers = HashSet::new();
    for credential in credentials {
        let mut filled: Vec<_> = credential
            .facts
            .iter()
            .map(|fact| used.remove(fact))
            .collect();
        if !filled.contains(&true) {
            continue;
        }
        check_view_count(selected.len() + 1)?;
        let issuer = request
            .trusted_issuers
            .iter()
            .position(|entry| entry.key == credential.issuer)
            .ok_or(Error::UntrustedIssuer)?;
        request.view_key(issuer, &mut issuers)?;
        for (show, fact) in filled.iter_mut().zip(&credential.facts) {
            *show |= rdf::required(fact);
            if *show {
                visible.insert(fact[1].clone());
                if rdf::show_object(fact) {
                    visible.insert(fact[2].clone());
                }
            }
        }
        selected.push((credential, issuer, filled));
    }
    let mut placeholders = HashMap::<Term, BlankNode>::new();
    let mut masks = HashMap::new();
    let mut view = vec![];
    let mut pending = vec![];
    let mut commitments = vec![];
    for (credential, issuer, filled) in selected {
        let statements: Vec<_> = credential
            .facts
            .iter()
            .zip(filled)
            .map(|(fact, show)| {
                show.then(|| {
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
        result_kind: ResultKind::Contained,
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

/// Check every credential against the verifier's key table and require a true ASK.
pub fn verify(request: &QueryRequest, presentation: &Presentation) -> Result<ResultKind> {
    let p = presentation;
    check_view_count(p.view.len())?;
    let plan = request.plan()?;
    if p.encode()?.len() > request.max_presentation_bytes {
        return Err(Error::Capacity);
    }
    declaration().admit_answer(&p.result)?;
    if p.result_kind != declaration().result_kind {
        return Err(Error::WrongAnswer);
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
    let mut issuers = HashSet::new();
    for (graph, proof) in p.view.iter().zip(&p.signatures) {
        let key = request.view_key(graph.issuer, &mut issuers)?;
        let layout = graph.layout(key.key)?;
        let input = layout
            .params
            .verify_init(proof, &layout.disclosed, p.challenge)?;
        graph.check_issuer(&key.issuer)?;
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
    Ok(p.result_kind)
}

#[cfg(test)]
mod tests;

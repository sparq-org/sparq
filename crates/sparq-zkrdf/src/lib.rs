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
    /// A false ASK answer, which positive evidence cannot attest.
    FalseAsk,
    NoSolutions,
    InvalidRequest,
    Capacity,
    Evaluation,
    WrongAnswer,
    /// No choice of the holder's credentials establishes a positive result, as `prove`
    /// reports it. The specification names this `RESULT_NOT_PROVABLE_ERROR`
    /// (Choose Selection). [`Error::FalseAsk`] stays the refusal of a false ASK
    /// answer by the declaration and the verifier.
    ResultNotProvable,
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
use query::{Claims, Plan, Row};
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
    /// Admit a query for a contained result.
    pub fn admit(&self, query: &str) -> Result<()> {
        if self.method != iri() || self.result_kind != ResultKind::Contained {
            return Err(Error::UnsupportedQuery);
        }
        Plan::parse(query).map(|_| ())
    }

    /// Positive evidence cannot attest to the absence of solutions.
    pub fn admit_answer(&self, result: &Answer) -> Result<()> {
        if self.method != iri() || self.result_kind != ResultKind::Contained {
            return Err(Error::WrongAnswer);
        }
        match result {
            Answer::Ask(false) => Err(Error::FalseAsk),
            Answer::Ask(true) => Ok(()),
            Answer::Select { variables, rows } => {
                if rows.is_empty() {
                    return Err(Error::NoSolutions);
                }
                let mut seen = HashSet::new();
                if variables
                    .iter()
                    .any(|v| Variable::new(v.as_str()).is_err() || !seen.insert(v))
                    || rows.iter().any(|row| {
                        row.len() != variables.len()
                            || row
                                .iter()
                                .any(|t| !matches!(t, Term::NamedNode(_) | Term::Literal(_)))
                    })
                {
                    return Err(Error::WrongAnswer);
                }
                Ok(())
            }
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
        encode_presentation(self).map_err(|_| Error::InvalidProof)
    }
}

/// Serialize a zkRDF presentation or its enclosing protocol envelope.
/// Write digest bytes in fixed-width JSON number fields so random bytes
/// cannot change the wire size. Transcript hashing uses compact JSON.
pub fn encode_presentation(value: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    struct FixedBytes;
    impl serde_json::ser::Formatter for FixedBytes {
        fn write_u8<W: std::io::Write + ?Sized>(
            &mut self,
            out: &mut W,
            value: u8,
        ) -> std::io::Result<()> {
            write!(out, "{value:3}")
        }
    }
    let mut bytes = Vec::new();
    value.serialize(&mut serde_json::Serializer::with_formatter(
        &mut bytes, FixedBytes,
    ))?;
    Ok(bytes)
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

fn facts(selection: &[&Credential]) -> Vec<Fact> {
    selection
        .iter()
        .flat_map(|c| c.facts.iter().cloned())
        .collect()
}

// The credentials that `build` presents: those holding a fact of some
// solution, in wallet order. A fact held by several counts for the first.
fn contributors<'a>(
    plan: &Plan,
    selection: &[&'a Credential],
    rows: &[Row],
) -> Vec<&'a Credential> {
    let (mut used, _) = plan.origins(rows);
    selection
        .iter()
        .filter(|c| c.facts.iter().fold(false, |hit, f| used.remove(f) | hit))
        .copied()
        .collect()
}

fn issuer_iri<'a>(request: &'a QueryRequest, credential: &Credential) -> Option<&'a str> {
    request
        .trusted_issuers
        .iter()
        .find(|entry| entry.key == credential.issuer)
        .map(|entry| entry.issuer.as_str())
}

// Contributing credentials of an authorized issuer IRI that has several, in
// order of issuer IRI and then of the hash of the signed N-Triples.
fn conflicts<'a>(
    request: &QueryRequest,
    contributing: &[&'a Credential],
) -> Vec<Vec<&'a Credential>> {
    let mut groups = BTreeMap::<&str, Vec<_>>::new();
    for &credential in contributing {
        if let Some(issuer) = issuer_iri(request, credential) {
            groups.entry(issuer).or_default().push(credential);
        }
    }
    groups
        .into_values()
        .filter(|group| group.len() > 1)
        .map(|mut group| {
            group.sort_by_cached_key(|c| c.document_hash());
            group
        })
        .collect()
}

/// Include the facts supporting the answer and the root metadata of each contributing credential.
///
/// A view holds at most one credential per issuer IRI. Only contributing
/// credentials count: when those of the whole wallet have distinct issuer IRIs,
/// `prove` presents them. Otherwise it keeps one contributing credential of
/// each such issuer and tries the choices in order of issuer IRI and then of
/// the hash of the signed N-Triples, at most [`MAX_SELECTIONS`] of them. It
/// presents the first choice yielding a positive result with one credential per
/// issuer IRI and the proof succeeds. A choice that fails moves to the next.
/// When no choice establishes a result, it returns [`Error::ResultNotProvable`].
pub fn prove(request: &QueryRequest, credentials: &[Credential]) -> Result<Presentation> {
    let plan = request.plan()?;
    let wallet: Vec<_> = credentials.iter().collect();
    let rows = plan.evaluate(facts(&wallet), &Claims::new())?;
    if rows.is_empty() {
        return Err(Error::ResultNotProvable);
    }
    let groups = conflicts(request, &contributors(&plan, &wallet, &rows));
    if groups.is_empty() {
        return build(request, &plan, wallet, rows);
    }
    let choices = selection_count(groups.iter().map(Vec::len))?;
    let mut first_error = None;
    for choice in 0..choices {
        // The last group varies fastest.
        let mut left_out = Vec::new();
        let mut rest = choice;
        for group in groups.iter().rev() {
            let keep = rest % group.len();
            rest /= group.len();
            left_out.extend(
                group
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != keep)
                    .map(|(_, &c)| c),
            );
        }
        let selection: Vec<_> = wallet
            .iter()
            .copied()
            .filter(|&c| !left_out.iter().any(|&o| std::ptr::eq(o, c)))
            .collect();
        let outcome = plan
            .evaluate(facts(&selection), &Claims::new())
            .and_then(|rows| {
                let mut seen = HashSet::new();
                let distinct = contributors(&plan, &selection, &rows)
                    .iter()
                    .filter_map(|&c| issuer_iri(request, c))
                    .all(|issuer| seen.insert(issuer));
                if rows.is_empty() || !distinct {
                    return Ok(None);
                }
                build(request, &plan, selection, rows).map(Some)
            });
        match outcome {
            Ok(Some(presentation)) => return Ok(presentation),
            Ok(None) => (),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error.unwrap_or(Error::ResultNotProvable))
}

// The product of the group sizes, if it is at most `MAX_SELECTIONS`.
fn selection_count(sizes: impl IntoIterator<Item = usize>) -> Result<usize> {
    sizes
        .into_iter()
        .try_fold(1usize, |n, size| {
            n.checked_mul(size).filter(|&n| n <= MAX_SELECTIONS)
        })
        .ok_or(Error::SelectionLimit {
            limit: MAX_SELECTIONS,
        })
}

fn fresh_placeholder(labels: &mut HashSet<BlankNode>) -> BlankNode {
    use rand_core::{OsRng, RngCore};
    loop {
        let mut nonce = [0; 16];
        OsRng.fill_bytes(&mut nonce);
        let node = BlankNode::new_unchecked(format!("{:032x}", u128::from_be_bytes(nonce)));
        if labels.insert(node.clone()) {
            return node;
        }
    }
}

fn build(
    request: &QueryRequest,
    plan: &Plan,
    credentials: Vec<&Credential>,
    rows: Vec<Row>,
) -> Result<Presentation> {
    let result = plan.answer(&rows, None)?;
    plan.check_result(&result, request.max_result_size)?;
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
    let mut labels = HashSet::new();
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
                            Term::BlankNode(
                                placeholders
                                    .entry(term.clone())
                                    .or_insert_with(|| fresh_placeholder(&mut labels))
                                    .clone(),
                            )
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

/// Check every credential against the verifier's key table and recompute the contained result.
pub fn verify(request: &QueryRequest, presentation: &Presentation) -> Result<ResultKind> {
    let p = presentation;
    check_view_count(p.view.len())?;
    let plan = request.plan()?;
    if p.encode()?.len() > request.max_presentation_bytes {
        return Err(Error::Capacity);
    }
    declaration().admit_answer(&p.result)?;
    plan.check_result(&p.result, request.max_result_size)?;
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
    if plan.answer(&rows, Some(&p.view))? != p.result {
        return Err(Error::WrongAnswer);
    }
    Ok(p.result_kind)
}

#[cfg(test)]
mod tests;

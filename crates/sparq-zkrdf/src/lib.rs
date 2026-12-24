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

mod filters;
mod legacy;
mod patterns;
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

#[cfg(test)]
thread_local! {
    static PROOF_STARTS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
}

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

/// Meaning of an accepted answer, pinned by the method declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResultKind {
    Exact,
    Contained,
    /// Each match is authenticated. The whole answer may grow with the graph.
    #[serde(rename = "authenticatedMatches")]
    AuthenticatedMatches,
}

/// Fixed version of the proof method. Its only signature mode is disclosed.
pub fn iri() -> &'static str {
    "urn:sparq:vcq:method:zkrdf:v1"
}

/// Positive ASK with one witness and a distinct credential suite.
pub fn ask_v3_iri() -> &'static str {
    "urn:sparq:vcq:method:zkrdf:v3"
}

/// Separate research method for individually authenticated SELECT and CONSTRUCT matches.
pub fn matches_iri() -> &'static str {
    "urn:sparq:vcq:method:zkrdf-matches:ordered-v1"
}

/// Authenticated matches with typed literal arguments to integer and timestamp casts.
pub fn typed_matches_iri() -> &'static str {
    "urn:sparq:vcq:method:zkrdf-matches:typed-v1"
}

/// The verifier selects the method and result semantics before requesting a proof.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub enum Profile {
    /// The original compact ASK protocol, including all matching witnesses.
    Ask,
    /// A single positive witness, with fixed-width framing.
    AskV3,
    Matches,
    /// Matches with value-preserving casts of typed comparison constants.
    TypedMatches,
}

impl Profile {
    fn is_matches(self) -> bool {
        matches!(self, Self::Matches | Self::TypedMatches)
    }

    fn is_v1(&self) -> bool {
        *self == Self::Ask
    }

    pub fn declaration(self) -> Declaration {
        match self {
            Self::Ask => declaration(),
            Self::AskV3 => Declaration {
                method: ask_v3_iri(),
                cryptosuite: "zkrdf-bbs-sha256-v2",
                ..declaration()
            },
            Self::TypedMatches => Declaration {
                method: typed_matches_iri(),
                cryptosuite: "zkrdf-matches-bbs-sha256-typed-v1",
                result_kind: ResultKind::AuthenticatedMatches,
                ..declaration()
            },
            Self::Matches => Declaration {
                method: matches_iri(),
                cryptosuite: "zkrdf-matches-bbs-sha256-ordered-v1",
                result_kind: ResultKind::AuthenticatedMatches,
                ..declaration()
            },
        }
    }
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
    fn profile(&self) -> Profile {
        match self.method {
            name if name == matches_iri() => Profile::Matches,
            name if name == typed_matches_iri() => Profile::TypedMatches,
            name if name == ask_v3_iri() => Profile::AskV3,
            _ => Profile::Ask,
        }
    }

    fn permits(&self, ask: bool) -> bool {
        let profile = self.profile();
        let expected = profile.declaration();
        // Original ASK admission checked only the method and result kind.
        // Actual requests always use the declaration pinned by the profile.
        ask != profile.is_matches()
            && self.method == expected.method
            && self.result_kind == expected.result_kind
            && (self.method == iri() || self.cryptosuite == expected.cryptosuite)
    }

    fn plan(&self, query: &str) -> Result<Plan> {
        let ask = !self.profile().is_matches();
        if !self.permits(ask) {
            return Err(Error::UnsupportedQuery);
        }
        let plan = Plan::parse(query, self.profile())?;
        if plan.is_ask() != ask {
            return Err(Error::UnsupportedQuery);
        }
        Ok(plan)
    }

    /// Check the query against this method's result contract.
    pub fn admit(&self, query: &str) -> Result<()> {
        self.plan(query).map(|_| ())
    }

    /// Positive evidence cannot attest to the absence of solutions.
    pub fn admit_answer(&self, result: &Answer) -> Result<()> {
        if matches!(result, Answer::Ask(false)) && !self.profile().is_matches() {
            return Err(Error::FalseAsk);
        }
        if !self.permits(matches!(result, Answer::Ask(_))) {
            return Err(Error::WrongAnswer);
        }
        match result {
            Answer::Ask(false) => Err(Error::FalseAsk),
            Answer::Ask(true) => Ok(()),
            Answer::Construct { nquads } => {
                let mut count = 0;
                for triple in oxttl::NTriplesParser::new().for_slice(nquads.as_bytes()) {
                    triple.map_err(|_| Error::WrongAnswer)?;
                    count += 1;
                }
                if count == 0 {
                    return Err(Error::NoSolutions);
                }
                Ok(())
            }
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
    /// Pins both the method IRI and result kind in the request digest.
    #[serde(skip_serializing_if = "Profile::is_v1")]
    pub profile: Profile,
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
        if self.profile != Profile::Ask && self.max_result_size == 0 {
            return Err(Error::Capacity);
        }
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
        self.profile.declaration().plan(&self.query)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub enum Answer {
    Select {
        variables: Vec<String>,
        rows: Vec<Vec<Term>>,
    },
    Ask(bool),
    /// Sorted default-graph N-Triples, one line per unique triple.
    Construct {
        nquads: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RangeKey {
    node: BlankNode,
    variable: String,
    #[serde(
        default,
        skip_serializing_if = "root_scope",
        deserialize_with = "non_root_scope"
    )]
    scope: usize,
}

impl RangeKey {
    // Both the row estimate and the final frame add the two bit arrays
    // arithmetically. Keep the key and both response fields in the sample.
    fn size_sample(self) -> (Self, [range::Side; 2]) {
        (self, std::array::from_fn(|_| range::Side::size_sample()))
    }
}

// The original ASK wire format had no scope field, even with value zero.
// Only non-root scopes in matches have an explicit index.
fn non_root_scope<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<usize, D::Error> {
    std::num::NonZeroUsize::deserialize(d).map(std::num::NonZeroUsize::get)
}

fn root_scope(index: &usize) -> bool {
    *index == 0
}

/// The proof contains the randomized signature and range proofs, never issuer signatures.
/// Only the request distinguishes compact ASK from fixed-width ASK. Use
/// [`Presentation::decode`] for every receiving path, including cached JSON.
///
/// ```compile_fail
/// let _: sparq_zkrdf::Presentation = serde_json::from_slice(b"{}").unwrap();
/// ```
#[derive(Clone, Debug, Serialize)]
pub struct Presentation {
    // Derived only from the request at construction or decoding. Never
    // take a framing hint from an untrusted proof.
    #[serde(skip_serializing)]
    profile: Profile,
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
    /// The profile comes from the independently pinned request. Neither ASK
    /// wire format carries a version flag.
    pub fn decode(request: &QueryRequest, bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            request_digest: [u8; 32],
            input_commitment: [u8; 32],
            view: Vec<View>,
            result_kind: ResultKind,
            result: Answer,
            signatures: Vec<Proof>,
            ranges: Vec<(RangeKey, [range::Side; 2])>,
            challenge: Scalar,
        }
        if bytes.len() > request.max_presentation_bytes {
            return Err(Error::Capacity);
        }
        let presentation: Wire = serde_json::from_slice(bytes).map_err(|_| Error::InvalidProof)?;
        if request.profile == Profile::Ask
            && (matches!(presentation.result, Answer::Construct { .. })
                || presentation.result_kind == ResultKind::AuthenticatedMatches)
        {
            return Err(Error::InvalidProof);
        }
        if !request.profile.is_matches()
            && presentation.ranges.iter().any(|(key, _)| key.scope != 0)
        {
            return Err(Error::InvalidProof);
        }
        check_view_count(presentation.view.len())?;
        Ok(Self {
            profile: request.profile,
            request_digest: presentation.request_digest,
            input_commitment: presentation.input_commitment,
            view: presentation.view,
            result_kind: presentation.result_kind,
            result: presentation.result,
            signatures: presentation.signatures,
            ranges: presentation.ranges,
            challenge: presentation.challenge,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.profile == Profile::Ask {
            serde_json::to_vec(self)
        } else {
            encode_presentation(self)
        }
        .map_err(|_| Error::InvalidProof)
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
    profile: Profile,
    request: [u8; 32],
    input: [u8; 32],
    answer: &Answer,
    keys: &[&RangeKey],
    mut commitments: Vec<u8>,
) -> Result<Scalar> {
    commitments.extend(digest((request, input, answer, keys))?);
    Ok(Scalar::hash::<ExpandMsgXmd<Sha256>>(
        &commitments,
        match profile {
            Profile::Ask => b"SPARQ_ZKRDF_COMPOSITE_V1_",
            Profile::AskV3 => b"SPARQ_ZKRDF_COMPOSITE_V2_",
            Profile::Matches => b"SPARQ_ZKRDF_MATCHES_ORDERED_V1_",
            Profile::TypedMatches => b"SPARQ_ZKRDF_MATCHES_TYPED_V1_",
        },
    ))
}

fn facts(selection: &[&Credential]) -> Vec<Fact> {
    selection
        .iter()
        .flat_map(|c| c.facts.iter().cloned())
        .collect()
}

// A provider remains eligible even if all its facts also occur in
// other credentials. It may be the only one covering a complete join.
fn contributors<'a>(
    plan: &Plan,
    selection: &[&'a Credential],
    rows: &[Row],
) -> Vec<&'a Credential> {
    supplying(selection, &plan.origins(rows))
}

fn supplying<'a>(selection: &[&'a Credential], used: &HashSet<Fact>) -> Vec<&'a Credential> {
    selection
        .iter()
        .copied()
        .filter(|c| c.facts.iter().any(|f| used.contains(f)))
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

// Rank a document only if it contains a complete witness for each
// required tuple. Start with the least common fact of each alternative.
// The caller still evaluates the original query on every chosen cover.
fn complete_documents<'r>(
    plan: &Plan,
    credentials: &[&Credential],
    groups: impl IntoIterator<Item = &'r [Row]>,
) -> HashSet<*const Credential> {
    let mut owners = HashMap::<&Fact, Vec<usize>>::new();
    for (i, doc) in credentials.iter().enumerate() {
        for fact in &doc.facts {
            owners.entry(fact).or_default().push(i);
        }
    }
    let mut covered = vec![0; credentials.len()];
    let mut required = 0;
    for alternatives in groups {
        let mut any = false;
        for row in alternatives {
            let facts = plan.origins(std::slice::from_ref(row));
            let Some(first) = facts.iter().min_by_key(|f| owners[*f].len()) else {
                continue;
            };
            for &i in &owners[first] {
                if covered[i] == required
                    && facts.iter().all(|f| owners[f].binary_search(&i).is_ok())
                {
                    covered[i] += 1;
                    any = true;
                }
            }
        }
        if !any {
            return HashSet::new();
        }
        required += 1;
    }
    credentials
        .iter()
        .zip(covered)
        .filter(|(_, n)| *n == required)
        .map(|(&c, _)| std::ptr::from_ref(c))
        .collect()
}

// Two documents that support exactly the same facts of the target
// are interchangeable for counting issuer choices. Keep every physical
// document in the bucket for the provider, mask and byte checks. On a
// strict retry also distinguish facts that can contribute rejected rows.
fn provider_choices<'a>(
    request: &QueryRequest,
    candidates: &[&'a Credential],
    used: &HashSet<Fact>,
    strict_retry: Option<&Plan>,
) -> Vec<Vec<Vec<&'a Credential>>> {
    let mut choices = Vec::new();
    for group in conflicts(request, candidates) {
        let mut by_facts = HashMap::new();
        let mut buckets: Vec<Vec<_>> = Vec::new();
        for doc in group {
            let mut facts: Vec<_> = doc
                .facts
                .iter()
                .filter(|fact| {
                    used.contains(*fact) || strict_retry.is_some_and(|plan| plan.may_use(fact))
                })
                .collect();
            // Keyed statement order can differ even for the same issuer.
            facts.sort_by_cached_key(|f| f.each_ref().map(ToString::to_string));
            let i = *by_facts.entry(facts).or_insert_with(|| {
                buckets.push(Vec::new());
                buckets.len() - 1
            });
            buckets[i].push(doc);
        }
        if buckets.len() > 1 {
            choices.push(buckets);
        }
    }
    choices
}

/// Include the facts supporting the answer and the root metadata of each contributing credential.
///
/// Original ASK uses the first owner of each matched fact in wallet
/// order and includes every matching witness. For single-witness ASK and
/// matches, first exclude credentials with an unlisted key or mandatory statements
/// that fail the issuer check. Only these eligible graphs enter the query.
/// A view holds at most one credential per issuer IRI. Only contributing
/// credentials count. Equivalent providers can share one issuer choice.
/// Prefer the eligible wallet's answer when a choice proves it. Otherwise
/// keep the first feasible answer in issuer IRI and document hash order.
/// For that answer prefer fewer views, then smaller frames, and sample
/// among tied candidates. Try up to [`MAX_SELECTIONS`] issuer choices
/// and up to that many smaller-cover trials per choice, including
/// witness and provider retries. The full selection
/// is the fallback. Original ASK refuses excess issuer choices up front.
/// A failed ungrouped SELECT bag without LIMIT can retry one witness
/// per tuple, including after a row or byte overflow. A full choice
/// takes priority over a different lower bound. A reduction giving
/// exactly the same answer can still reduce the disclosure. The verifier
/// checks every returned match against the original query and limits.
/// When no choice establishes a result, it returns [`Error::ResultNotProvable`].
pub fn prove(request: &QueryRequest, credentials: &[Credential]) -> Result<Presentation> {
    Selection::Strict.prove_with_budget(request, credentials, |_| usize::MAX)
}

/// Opt in to omitting rows lacking an OPTIONAL witness or a provable
/// comparison operand. Only available for the two matches profiles. The
/// original query, its limits and the verifier are unchanged. Use [`prove`]
/// to retain explicit refusals for these cases.
pub fn prove_available_matches(
    request: &QueryRequest,
    credentials: &[Credential],
) -> Result<Presentation> {
    Selection::Available.prove_with_budget(request, credentials, |_| usize::MAX)
}

/// Keep independent hidden positions separate in either matches profile.
/// As in [`prove_available_matches`], the holder may omit unprovable rows.
/// In projection order, skip a row if a shared position would have to be
/// hidden in one match and public in another. Use a separate placeholder
/// and, if needed, range proof for each independent hidden binding.
/// For LIMIT, check the local order and reuse compatible wallet rows
/// when the local slice differs. Each issuer choice reserves up to
/// [`MAX_SELECTIONS`] smaller-cover evaluations for each of its full
/// and reduced searches. Repeated slices share these reservations.
/// The holder compares complete frames for small combinations of
/// conflicting masks and keeps alternative filled slices for retries.
/// This can reduce the answer or increase proof size. No fallback to wider
/// disclosure is allowed. The verifier checks the original query and limits.
pub fn prove_with_separate_masks(
    request: &QueryRequest,
    credentials: &[Credential],
) -> Result<Presentation> {
    Selection::SeparateMasks.prove_with_budget(request, credentials, |_| usize::MAX)
}

/// Holder policy for selecting authenticated matches. Only strict
/// selection is available for ASK.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// Apply the rules of [`prove`].
    Strict,
    /// Apply the rules of [`prove_available_matches`].
    Available,
    /// Apply the rules of [`prove_with_separate_masks`].
    SeparateMasks,
}

impl Selection {
    /// Reserve room for a local carrier without modifying the signed request.
    /// The callback returns the maximum native evidence length in bytes for
    /// a candidate answer. Keep trial answers local. The request cap always
    /// applies, even when the callback returns a larger budget.
    pub fn prove_with_budget(
        self,
        request: &QueryRequest,
        credentials: &[Credential],
        budget: impl Fn(&Answer) -> usize,
    ) -> Result<Presentation> {
        prove_with(
            request,
            credentials,
            Holder {
                choice: 0,
                pricing: Pricing::Search(None),
                policy: self,
                budget: &budget,
                orders: &query::MaskBudget::default(),
            },
        )
    }
}

#[derive(Clone, Copy)]
enum Pricing<'a> {
    Search(Option<&'a query::LocalOrders>),
    Removal,
}

#[derive(Clone, Copy)]
struct Holder<'a> {
    choice: usize,
    pricing: Pricing<'a>,
    policy: Selection,
    budget: &'a dyn Fn(&Answer) -> usize,
    orders: &'a query::MaskBudget,
}

impl Holder<'_> {
    // A competing mask can use a join partner absent from the first
    // compatible order. Count every positive supplier on this input,
    // both when grouping issuer choices and when trying smaller covers.
    fn supplier_rows<'r>(&'r self, rows: &'r [Row]) -> &'r [Row] {
        match self.pricing {
            Pricing::Search(Some(local)) => local.available(),
            _ => rows,
        }
    }
}

fn prove_with(
    request: &QueryRequest,
    credentials: &[Credential],
    holder: Holder<'_>,
) -> Result<Presentation> {
    let policy = holder.policy;
    if policy != Selection::Strict && !request.profile.is_matches() {
        return Err(Error::UnsupportedQuery);
    }
    let plan = request.plan()?;
    if request.profile == Profile::Ask {
        return legacy::prove(request, &plan, credentials, holder);
    }
    // Only a credential that can supply its mandatory statements may
    // influence joins, OPTIONAL, FILTER, slicing or the target answer.
    let mut no_match = Error::ResultNotProvable;
    let mut wallet: Vec<_> = credentials
        .iter()
        .filter(|c| c.profile == request.profile)
        .filter(|c| {
            let eligible = issuer_iri(request, c).is_some_and(|iri| c.check_issuer(iri).is_ok());
            if !eligible {
                no_match = Error::UntrustedIssuer;
            }
            eligible
        })
        .collect();
    if wallet.is_empty() {
        return Err(no_match);
    }
    wallet.sort_by_cached_key(|c| {
        (
            issuer_iri(request, c),
            c.document_hash(),
            c.issuer.to_bytes(),
        )
    });
    // Equal copies from the same signing key are one document choice.
    wallet.dedup_by(|a, b| a.issuer == b.issuer && a.facts == b.facts);
    let initial = plan.wallet_selection(
        facts(&wallet),
        policy,
        holder.orders,
        query::MaskStage::Selection,
        &query::Preferred::default(),
    );
    let query::WalletRows {
        first,
        others,
        local,
    } = match initial {
        Ok(rows) => rows,
        Err(error) => return search_wallet(request, &plan, holder, wallet, Err(error), no_match),
    };
    let holder = Holder {
        pricing: Pricing::Search(local.as_ref()),
        ..holder
    };
    if let Some(others) = others {
        // Try the wallet projection first. A later full slice can need
        // different providers, including a different issuer choice.
        let mut last = Err(no_match);
        for rows in std::iter::once(first).chain(others) {
            last = search_wallet(request, &plan, holder, wallet.clone(), Ok(rows), no_match);
            if last.is_ok() {
                break;
            }
        }
        return last;
    }
    search_wallet(request, &plan, holder, wallet, Ok(first), no_match)
}

fn search_wallet(
    request: &QueryRequest,
    plan: &Plan,
    holder: Holder<'_>,
    mut wallet: Vec<&Credential>,
    initial: Result<Vec<Row>>,
    no_match: Error,
) -> Result<Presentation> {
    let policy = holder.policy;
    let mut first_error = None;
    let rows = match initial {
        Ok(rows) => rows,
        Err(e @ (Error::UnsupportedComparison | Error::ResultNotProvable))
            if policy == Selection::Strict
                && !plan.is_ask()
                && wallet
                    .windows(2)
                    .any(|pair| issuer_iri(request, pair[0]) == issuer_iri(request, pair[1])) =>
        {
            // Alternatives from the same issuer cannot be presented together.
            // Use positive rows only to locate possible providers. Each choice
            // below still has to pass strict evaluation on its own graph.
            first_error = Some(e);
            plan.wallet_rows(facts(&wallet), Selection::Available)
                .map_err(|_| e)?
        }
        Err(e) => return Err(e),
    };
    if rows.is_empty() {
        return Err(first_error.unwrap_or(no_match));
    }
    let used = plan.origins(holder.supplier_rows(&rows));
    let candidates = supplying(&wallet, &used);
    let mut groups = provider_choices(request, &candidates, &used, first_error.map(|_| plan));
    if let Some(error) = first_error {
        // Replace only issuers with a candidate. An unsupported row from
        // a different issuer must still cause a strict refusal.
        let issuers: HashSet<_> = candidates
            .iter()
            .filter_map(|c| issuer_iri(request, c))
            .collect();
        let original = wallet.len();
        wallet.retain(|c| !issuer_iri(request, c).is_some_and(|i| issuers.contains(i)));
        wallet.extend_from_slice(&candidates);
        if groups.is_empty() && wallet.len() == original {
            return Err(error);
        }
    }
    // A large product of distinct provider sets still has a deterministic
    // prefix. Limit the work, even if the product would overflow usize.
    let attempts = selection_count(groups.iter().map(Vec::len));
    if attempts.is_err()
        && plan.is_ask()
        && candidates
            .iter()
            .all(|c| issuer_iri(request, c) == issuer_iri(request, candidates[0]))
    {
        // A single issuer cannot combine two documents. Prioritize a
        // complete join before truncation, preserving hash order within
        // each class. Each bucket has an identical set of used facts.
        let complete = complete_documents(plan, &candidates, [rows.as_slice()]);
        groups[0].sort_by_key(|bucket| !complete.contains(&std::ptr::from_ref(bucket[0])));
    }
    // Positive rows can identify the desired answer even when their
    // union failed strict evaluation. They never authorize a proof.
    let mut search = Search::default();
    let mut reduced = Search {
        reduced: true,
        ..Search::default()
    };
    let mut preferred_rows = query::Preferred::default();
    let mut initial = if groups.is_empty() {
        first_error.is_none().then_some(rows)
    } else {
        if policy == Selection::SeparateMasks {
            preferred_rows = query::Preferred::new(&rows);
        }
        let preferred = plan.witnesses(rows);
        search.target = plan
            .answer(&preferred.first(), None, request.max_result_size)
            .ok();
        if let Some(lower) = plan.bag_representatives(preferred) {
            reduced.target = plan
                .answer(&lower.first(), None, request.max_result_size)
                .ok();
        }
        None
    };
    let select = |choice: usize| {
        // The last group varies fastest.
        let mut left_out = HashSet::new();
        let mut rest = choice;
        for group in groups.iter().rev() {
            let keep = rest % group.len();
            rest /= group.len();
            left_out.extend(
                group
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != keep)
                    .flat_map(|(_, docs)| docs.iter().map(|&doc| std::ptr::from_ref(doc))),
            );
        }
        wallet
            .iter()
            .copied()
            .filter(|&c| !left_out.contains(&std::ptr::from_ref(c)))
            .collect::<Vec<_>>()
    };
    let mut retries = Vec::new();
    let mut mask_retries = Vec::new();
    let mut retained = 0;
    for choice in 0..attempts.unwrap_or(MAX_SELECTIONS) {
        let holder = Holder { choice, ..holder };
        let selection = select(choice);
        let outcome = if let Some(rows) = initial.take() {
            search.build(request, plan, &selection, rows, holder, MAX_SELECTIONS)
        } else {
            plan.wallet_selection(
                facts(&selection),
                policy,
                holder.orders,
                search
                    .target
                    .as_ref()
                    .map_or(query::MaskStage::Selection, |target| {
                        query::MaskStage::Choice {
                            target,
                            max_size: request.max_result_size,
                        }
                    }),
                &preferred_rows,
            )
            .and_then(
                |query::WalletRows {
                     first: rows,
                     others,
                     local,
                 }| {
                    let holder = Holder {
                        pricing: Pricing::Search(local.as_ref()),
                        ..holder
                    };
                    let outcome =
                        search.build(request, plan, &selection, rows, holder, MAX_SELECTIONS);
                    // A fitting local answer is provisional. The other
                    // ordinary pass can still supply the wallet target.
                    if let Some(mut others) = others {
                        let mut tried_target = search.last_target;
                        while !(tried_target && search.won_target()) {
                            let Some(rows) = others.immediate(retained) else {
                                if let Some(deferred) = others.defer(&mut retained) {
                                    mask_retries.push((choice, tried_target, deferred, local));
                                }
                                break;
                            };
                            if let Err(error) = search.build(
                                request,
                                plan,
                                &selection,
                                rows,
                                holder,
                                MAX_SELECTIONS,
                            ) {
                                first_error.get_or_insert(error);
                            }
                            tried_target |= search.last_target;
                        }
                    }
                    outcome
                },
            )
        };
        match outcome {
            Ok(Some(remaining)) => retries.push((choice, remaining)),
            Ok(None) => (),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if !mask_retries.is_empty() {
        search.checked.retain(|_, check| check.outcome.is_ok());
        for (choice, tried_target, others, local) in mask_retries {
            // Each iterator yields a projected slice only once. A
            // fallback must never replace the wallet's target here.
            search.require_target = search.won_target();
            if tried_target && search.require_target {
                continue;
            }
            let holder = Holder {
                choice,
                pricing: Pricing::Search(local.as_ref()),
                ..holder
            };
            let selection = select(choice);
            for rows in others {
                if let Err(error) =
                    search.build(request, plan, &selection, rows, holder, MAX_SELECTIONS)
                {
                    first_error.get_or_insert(error);
                }
                if search.last_target && search.won_target() {
                    break;
                }
            }
        }
    }
    // A full answer takes precedence. A pending reduction can still
    // produce that very answer with fewer views or a smaller frame.
    if let Some(full) = &search.best {
        reduced.target = Some(full.result.clone());
        reduced.require_target = true;
        // A cover already proving this answer has entered the draw.
        // Failed full-bag checks say nothing about a lower bound.
        search.checked.retain(|_, check| check.outcome.is_ok());
        reduced.checked = search.checked;
    }
    let mut reduced_error = None;
    for (choice, remaining) in retries {
        let holder = Holder { choice, ..holder };
        let selection = select(choice);
        let outcome = plan
            .wallet_selection(
                facts(&selection),
                policy,
                holder.orders,
                query::MaskStage::Reduced,
                &preferred_rows,
            )
            .and_then(|rows| {
                let holder = Holder {
                    pricing: Pricing::Search(rows.local.as_ref()),
                    ..holder
                };
                reduced.build(request, plan, &selection, rows.first, holder, remaining)
            });
        if let Err(error) = outcome {
            reduced_error.get_or_insert(error);
        }
    }
    if let Some(candidate) = reduced.best {
        Feasible::consider_answer(&mut search.best, candidate, reduced.target.as_ref());
    }
    if let Some(candidate) = search.best {
        let candidate = if holder.policy == Selection::SeparateMasks {
            candidate.minimize(request, plan, holder)
        } else {
            candidate
        };
        return candidate.finish(request);
    }
    attempts?;
    Err(reduced_error
        .or(first_error)
        .unwrap_or(Error::ResultNotProvable))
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

fn placeholder(nonce: u128) -> BlankNode {
    BlankNode::new_unchecked(format!("{nonce:032x}"))
}

fn fresh_placeholder(labels: &mut HashSet<BlankNode>) -> BlankNode {
    use rand_core::{OsRng, RngCore};
    loop {
        let mut nonce = [0; 16];
        OsRng.fill_bytes(&mut nonce);
        let node = placeholder(u128::from_be_bytes(nonce));
        if labels.insert(node.clone()) {
            return node;
        }
    }
}

// The same set of documents can recur under several issuer choices.
// Keep only its outcome and work spent, scoped to one answer and bag
// phase. Pointer identity is local to this borrowed wallet.
#[derive(Hash, Eq, PartialEq)]
struct Cover {
    documents: Vec<*const Credential>,
    answer: [u8; 32],
}

struct Checked {
    allowance: usize,
    spent: usize,
    outcome: Result<()>,
}

#[derive(Default)]
struct Search<'a> {
    last_target: bool,
    target: Option<Answer>,
    require_target: bool,
    reduced: bool,
    best: Option<Feasible<'a>>,
    checked: HashMap<Cover, Checked>,
}

impl<'a> Search<'a> {
    fn won_target(&self) -> bool {
        self.best
            .as_ref()
            .is_some_and(|best| self.target.as_ref() == Some(&best.result))
    }

    fn check_cover(
        &mut self,
        credentials: &[&'a Credential],
        answer: [u8; 32],
        remaining: &mut usize,
        evaluate: impl FnOnce(&mut usize) -> Result<Feasible<'a>>,
    ) -> Result<()> {
        let mut documents: Vec<_> = credentials.iter().map(|&c| std::ptr::from_ref(c)).collect();
        documents.sort_unstable();
        let key = Cover { documents, answer };
        let allowance = *remaining;
        if let Some(previous) = self.checked.get(&key) {
            // A successful group entered the draw once. Retry a failed
            // search only when a larger quota could reach new witnesses.
            if previous.outcome.is_ok()
                || previous.spent < previous.allowance
                || allowance <= previous.allowance
            {
                *remaining = allowance.saturating_sub(previous.spent);
                return previous.outcome;
            }
        }
        let outcome = evaluate(remaining).map(|candidate| {
            Feasible::consider_answer(&mut self.best, candidate, self.target.as_ref());
        });
        self.checked.insert(
            key,
            Checked {
                allowance,
                spent: allowance - *remaining,
                outcome,
            },
        );
        outcome
    }

    fn build(
        &mut self,
        request: &QueryRequest,
        plan: &Plan,
        credentials: &[&'a Credential],
        rows: Vec<Row>,
        holder: Holder<'_>,
        remaining: usize,
    ) -> Result<Option<usize>> {
        // Once the target wins, a different result cannot improve it.
        // Do this before every primary and immediate pass as well as
        // deferred retries. Keep looking for a cheaper matching cover.
        if holder.policy == Selection::SeparateMasks {
            self.require_target |= self.won_target();
        }
        let primary = self.build_order(request, plan, credentials, rows, holder, remaining);
        let Pricing::Search(local) = holder.pricing else {
            return primary;
        };
        if self.last_target && self.won_target() {
            return primary;
        }
        let Some(other) = plan.unsliced_seed(local).next() else {
            return primary;
        };
        let second = self.build_order(request, plan, credentials, other, holder, remaining);
        // One reduced evaluation will also try both local orders. Keep
        // its reservation if either full bag can use a reduction.
        match (primary, second) {
            (Ok(Some(a)), Ok(Some(b))) => Ok(Some(a.max(b))),
            (Ok(Some(n)), _) | (_, Ok(Some(n))) => Ok(Some(n)),
            (Ok(None), _) | (_, Ok(None)) => Ok(None),
            (Err(error), Err(_)) => Err(error),
        }
    }

    fn build_order(
        &mut self,
        request: &QueryRequest,
        plan: &Plan,
        credentials: &[&'a Credential],
        rows: Vec<Row>,
        holder: Holder<'_>,
        mut remaining: usize,
    ) -> Result<Option<usize>> {
        self.last_target = false;
        if rows.is_empty() {
            return Ok(None);
        }
        let candidates = contributors(plan, credentials, holder.supplier_rows(&rows));
        let preferred = if candidates.len() > 1 && holder.policy == Selection::SeparateMasks {
            query::Preferred::new(&rows)
        } else {
            query::Preferred::default()
        };
        let groups = plan.witnesses(rows);
        let groups = if self.reduced {
            plan.bag_representatives(groups)
                .ok_or(Error::ResultNotProvable)?
        } else {
            groups
        };
        let first = groups.first();
        let attempt = plan
            .answer(&first, None, request.max_result_size)
            .and_then(|result| {
                plan.check_result(&result, request.max_result_size)?;
                if self.require_target && self.target.as_ref() != Some(&result) {
                    return Ok(());
                }
                let answer = digest(&result)?;
                self.last_target = self.target.as_ref() == Some(&result);
                let mut smaller = remaining;
                let mut ordered = candidates.clone();
                if ordered.len() > 1 {
                    let complete = if self.reduced && remaining < ordered.len() {
                        // The last trial must reach a document known to
                        // support every tuple before any partial cover.
                        complete_documents(plan, &ordered, groups.groups.iter().map(Vec::as_slice))
                    } else {
                        HashSet::new()
                    };
                    ordered.sort_by_cached_key(|&c| {
                        (
                            !complete.contains(&std::ptr::from_ref(c)),
                            c.facts.len(),
                            c.document_hash(),
                            c.issuer.to_bytes(),
                        )
                    });
                }
                if self.smaller_cover(
                    request,
                    plan,
                    &ordered,
                    (&result, &preferred),
                    holder,
                    &mut smaller,
                ) {
                    return Ok(());
                }
                // Full answers have an independent cover allowance. A
                // reduction shares what remains with its smaller covers.
                if self.reduced {
                    remaining = smaller;
                }
                self.check_cover(&candidates, answer, &mut remaining, |retries| {
                    try_cover(
                        request,
                        plan,
                        &candidates,
                        &groups,
                        &result,
                        holder,
                        retries,
                    )
                })
            });
        match attempt {
            Err(error @ (Error::Capacity | Error::ResultNotProvable)) if !self.reduced => {
                let count = groups.count;
                if plan
                    .bag_representatives(groups)
                    .is_some_and(|c| c.count < count)
                {
                    // Provider backtracking can exhaust the full search.
                    // Still allow a smaller cover to try the lower bound.
                    Ok(Some(remaining.saturating_sub(1).max(1)))
                } else {
                    Err(error)
                }
            }
            outcome => outcome.map(|()| None),
        }
    }

    fn smaller_cover(
        &mut self,
        request: &QueryRequest,
        plan: &Plan,
        credentials: &[&'a Credential],
        (result, preferred): (&Answer, &query::Preferred),
        holder: Holder<'_>,
        remaining: &mut usize,
    ) -> bool {
        if credentials.len() < 2 {
            return false;
        }
        let mut found = false;
        let target = digest(result).expect("serializable answer");
        let candidates = credentials;
        for size in 1..=candidates.len().saturating_sub(1).min(MAX_CREDENTIALS) {
            // Share the budget across covers of this size. Bound the binomial
            // calculation by the number of candidates we can actually reach.
            let n = candidates.len().min(MAX_SELECTIONS);
            let mut covers = (0..size).fold(1, |count, i| count * (n - i) / (i + 1));
            let mut indices: Vec<_> = (0..size).collect();
            loop {
                if *remaining == 0 {
                    return found;
                }
                let share = (*remaining).div_ceil(covers);
                covers -= 1;
                *remaining -= 1;
                let cover: Vec<_> = indices.iter().map(|&i| candidates[i]).collect();
                let mut retries = share - 1;
                let reduced = self.reduced;
                let success = self.check_cover(&cover, target, &mut retries, |budget| {
                    // The wallet's fallback can be the smaller cover's
                    // preferred answer or vice versa. Match the answer
                    // itself, independently of the wallet's search order.
                    let query::WalletRows {
                        first,
                        others,
                        local,
                    } = plan.wallet_selection(
                        facts(&cover),
                        holder.policy,
                        holder.orders,
                        query::MaskStage::Cover {
                            choice: holder.choice,
                            reduced,
                        },
                        preferred,
                    )?;
                    for matches in std::iter::once(first)
                        .chain(plan.unsliced_seed(local.as_ref()))
                        .chain(others.into_iter().flatten())
                    {
                        let choices = plan.witnesses(matches);
                        let choices = if reduced {
                            plan.bag_representatives(choices).expect("reducible bag")
                        } else {
                            choices
                        };
                        if plan
                            .answer(&choices.first(), None, request.max_result_size)
                            .as_ref()
                            == Ok(result)
                        {
                            return try_cover(
                                request,
                                plan,
                                &cover,
                                &choices,
                                result,
                                Holder {
                                    pricing: Pricing::Search(local.as_ref()),
                                    ..holder
                                },
                                budget,
                            );
                        }
                    }
                    Err(Error::ResultNotProvable)
                });
                found |= success.is_ok();
                *remaining -= share - 1 - retries;
                if !query::next_combination(&mut indices, candidates.len()) {
                    break;
                }
            }
            // Do not add an issuer once this many suffice.
            if found {
                break;
            }
        }
        found
    }
}

// Advance one mixed-radix assignment. Charge alternatives against the same
// bounded search as credential covers, including failed masked evaluations.
fn advance(indices: &mut [usize], sizes: &[usize], remaining: &mut usize) -> bool {
    if *remaining == 0 {
        return false;
    }
    for (i, size) in indices.iter_mut().zip(sizes).rev() {
        *i += 1;
        if *i < *size {
            *remaining -= 1;
            return true;
        }
        *i = 0;
    }
    false
}

// A shuffled order can revisit a combination in reverse. Keep every
// binding (including UNION markers) and the number of equal occurrences.
fn witness_bag(rows: &[Row], ids: &mut HashMap<BTreeMap<Variable, Term>, usize>) -> Vec<usize> {
    let mut bag = Vec::with_capacity(rows.len());
    for row in rows {
        let next = ids.len();
        bag.push(
            *ids.entry(row.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .or_insert(next),
        );
    }
    bag.sort_unstable();
    bag
}

// A local order may also reproduce the target as a lower-bound bag.
fn matching_witnesses(
    request: &QueryRequest,
    plan: &Plan,
    rows: Vec<Row>,
    expected: &Answer,
) -> Option<query::Witnesses> {
    if rows.is_empty() {
        return None;
    }
    let matches = |w: &query::Witnesses| {
        plan.answer(&w.first(), None, request.max_result_size)
            .as_ref()
            == Ok(expected)
    };
    let choices = plan.witnesses(rows);
    if matches(&choices) {
        Some(choices)
    } else {
        plan.bag_representatives(choices).filter(matches)
    }
}

fn try_cover<'a>(
    request: &QueryRequest,
    plan: &Plan,
    credentials: &[&'a Credential],
    choices: &query::Witnesses,
    expected: &Answer,
    holder: Holder<'_>,
    remaining: &mut usize,
) -> Result<Feasible<'a>> {
    let mut best = None;
    let mut error = None;
    // The two ordinary orders do not spend a speculative order. Price
    // both even when the primary order already fits. A different
    // witness for the same projection can require fewer disclosures.
    let (local, alternatives) = match holder.pricing {
        Pricing::Search(local) if holder.policy == Selection::SeparateMasks => (
            local.filter(|passes| passes.has_seeded()),
            plan.alternate_masks(facts(credentials), false, holder.orders),
        ),
        _ => (None, Vec::new()),
    };
    let compatible = alternatives.iter().filter(|other| {
        plan.answer(&other.first(), None, request.max_result_size)
            .as_ref()
            == Ok(expected)
    });
    let check = |rows: &[Row]| {
        if plan.answer(rows, None, request.max_result_size).as_ref() != Ok(expected) {
            return Err(Error::ResultNotProvable);
        }
        let selected = providers(plan, rows, credentials)
            .into_iter()
            .map(|(fact, available)| (fact, available[0]))
            .collect();
        prepare_candidate(
            request,
            plan,
            credentials,
            rows,
            expected.clone(),
            selected,
            holder,
        )
    };
    // Marginal witness orders compete after the bounded prefix.
    let marginal = if choices.exceeds(*remaining + 1) {
        choices.marginal(plan, holder.policy)
    } else {
        None
    };
    let mut primary_prefix = 0;
    let local: Vec<_> = local
        .into_iter()
        .flat_map(query::LocalOrders::rows)
        .filter_map(|rows| matching_witnesses(request, plan, rows, expected))
        .collect();
    let sets = std::iter::once((choices, false))
        .chain(local.iter().map(|w| (w, true)))
        .chain(compatible.map(|w| (w, false)));
    let mut truncated = false;
    // Two mask orders can start with the same bag but disagree later.
    // Charge a bag once and try every permitted provider assignment for it.
    let mut ids = HashMap::new();
    let mut visited = HashSet::new();
    // Bound traversal as well as charged trials, even when an order
    // repeats a bag. Each order gets to inspect the same prefix.
    let per_order = *remaining + 1;
    for (index, (set, ordinary)) in sets.enumerate() {
        for (attempt, rows) in set.selections().enumerate() {
            if attempt == per_order {
                truncated = true;
                break;
            }
            let bag = (!alternatives.is_empty() || marginal.is_some() || !local.is_empty())
                .then(|| witness_bag(&rows, &mut ids));
            if bag.as_ref().is_some_and(|key| visited.contains(key)) {
                continue;
            }
            // Always price the first bag of each ordinary order. Later
            // assignments and bags share the normal retry allowance.
            if primary_prefix > 0 && !(ordinary && attempt == 0) {
                if *remaining == 0 {
                    truncated = true;
                    break;
                }
                *remaining -= 1;
            }
            if plan.answer(&rows, None, request.max_result_size).as_ref() != Ok(expected) {
                return Err(Error::ResultNotProvable);
            }
            if let Some(key) = bag {
                visited.insert(key);
            }
            // Only the primary order's own prefix can be subtracted
            // when drawing its remaining witnesses.
            if index == 0 {
                primary_prefix = attempt + 1;
            }
            let assignments = providers(plan, &rows, credentials);
            let counts: Vec<_> = assignments.iter().map(|(_, v)| v.len()).collect();
            let mut options = vec![0; assignments.len()];
            loop {
                let selected = assignments
                    .iter()
                    .zip(&options)
                    .map(|((fact, available), &i)| (*fact, available[i]))
                    .collect();
                match prepare_candidate(
                    request,
                    plan,
                    credentials,
                    &rows,
                    expected.clone(),
                    selected,
                    holder,
                ) {
                    Ok(candidate) => Feasible::consider(&mut best, candidate),
                    Err(e) => {
                        error.get_or_insert(e);
                    }
                }
                if !advance(&mut options, &counts, remaining) {
                    break;
                }
            }
        }
    }
    // The forward and revised choices can overlap the prefix or each
    // other. Size each new bag once, including the actual join disclosure.
    for pick in marginal.iter().flatten() {
        let rows = choices.rows(pick.clone());
        if visited.insert(witness_bag(&rows, &mut ids)) {
            if let Ok(candidate) = check(&rows) {
                Feasible::consider(&mut best, candidate);
            }
        }
    }
    let fallback = best
        .as_ref()
        .map(Feasible::cost)
        .ok_or(error.unwrap_or(Error::ResultNotProvable))?;
    // A sampled assignment may join the reservoir only at the exact
    // established cost. Its weight counts the represented alternatives
    // outside the deterministic prefix. It never overrides the draw.
    let sample = if !truncated {
        None
    } else if !alternatives.is_empty() {
        // A shuffled mask order can overlap deterministic orders.
        // Credit only the observed combination, and only if it is new.
        plan.alternate_masks(facts(credentials), true, holder.orders)
            .pop()
            .and_then(|other| other.draw(plan, 0, &[], query::draw_index))
            .filter(|(rows, _)| !visited.contains(&witness_bag(rows, &mut ids)))
            .map(|(rows, _)| (rows, 1))
    } else {
        choices
            .draw(
                plan,
                primary_prefix,
                marginal.as_deref().unwrap_or_default(),
                query::draw_index,
            )
            .filter(|(rows, _)| {
                visited.is_empty() || !visited.contains(&witness_bag(rows, &mut ids))
            })
            // Another local order may already have priced part of the
            // tail. In that case only the observed bag earns a vote.
            .map(|(rows, weight)| (rows, if local.is_empty() { weight } else { 1 }))
    };
    if let Some((rows, weight)) = sample {
        if let Ok(mut candidate) = check(&rows) {
            if candidate.cost() == fallback {
                candidate.ties = weight.into();
                Feasible::consider(&mut best, candidate);
            }
        }
    }
    best.ok_or(Error::ResultNotProvable)
}

// Choose a signed position independently for each required fact. Prefer
// providers covering more of the same projected tuple. Preserve credential
// and canonical statement order for ties and for bounded backtracking.
fn providers<'a>(
    plan: &Plan,
    rows: &[Row],
    credentials: &[&'a Credential],
) -> Vec<(&'a Fact, Vec<usize>)> {
    let groups = plan.origin_groups(rows);
    let mut positions: HashMap<&Fact, Vec<usize>> = HashMap::new();
    let mut order = vec![];
    for (index, credential) in credentials.iter().enumerate() {
        for fact in &credential.facts {
            let entries = positions.entry(fact).or_default();
            if entries.is_empty() {
                order.push(fact);
            }
            entries.push(index);
        }
    }
    let mut scores = HashMap::new();
    for group in &groups {
        let mut totals = HashMap::<usize, usize>::new();
        for fact in group {
            for &owner in &positions[fact] {
                *totals.entry(owner).or_default() += 1;
            }
        }
        for fact in group {
            for &owner in &positions[fact] {
                *scores.entry((fact, owner)).or_insert(0usize) += totals[&owner];
            }
        }
    }
    order
        .into_iter()
        .filter_map(|fact| {
            let mut owners = positions.remove(fact)?;
            if !scores.contains_key(&(fact, owners[0])) {
                return None;
            }
            owners.sort_by_key(|&owner| std::cmp::Reverse(scores[&(fact, owner)]));
            Some((fact, owners))
        })
        .collect()
}

// An exact-size, self-checked candidate, before any signature or range
// commitment. Selection retains just one sample, regardless of the cap.
struct Feasible<'a> {
    seed: Vec<Row>,
    view: Vec<View>,
    result: Answer,
    contributors: Vec<&'a Credential>,
    openings: Vec<(RangeKey, &'a Term, range::Bounds)>,
    predicted: usize,
    ties: u128,
}

fn prepare_candidate<'a>(
    request: &QueryRequest,
    plan: &Plan,
    credentials: &[&'a Credential],
    rows: &[Row],
    result: Answer,
    selected_facts: HashMap<&Fact, usize>,
    holder: Holder<'_>,
) -> Result<Feasible<'a>> {
    let policy = holder.policy;
    let mut origins = HashMap::new();
    // Select credentials before adding mandatory statements. A shared root
    // fact still needs its own signed position in each contributing view.
    let mut selected = Vec::new();
    let mut shown = Vec::new();
    let mut roots = Vec::new();
    let mut issuers = HashSet::new();
    for (owner, &credential) in credentials.iter().enumerate() {
        let filled: Vec<_> = credential
            .facts
            .iter()
            .map(|fact| selected_facts.get(fact) == Some(&owner))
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
        let mut root = None;
        let positions: Vec<_> = filled
            .into_iter()
            .zip(&credential.facts)
            .map(|(show, fact)| {
                let required = rdf::required(fact);
                if !show && !required {
                    return None;
                }
                let index = shown.len();
                if show {
                    origins.insert(fact, 3 * index);
                }
                if required {
                    if let Some(other) = root.replace(index) {
                        roots.push((other, index));
                    }
                }
                shown.push(fact);
                Some(index)
            })
            .collect();
        selected.push((credential, issuer, positions));
    }
    let disclosure = plan.disclosure(rows, &shown, &origins, &roots)?;
    // Separate labels use the equality classes required by this view,
    // including root links and cross-credential joins. The ordinary
    // holder reuses a label for every hidden occurrence of an RDF term.
    let mask_class = |class| (policy == Selection::SeparateMasks).then_some(class);
    let mut placeholders = HashMap::new();
    let mut labels = HashSet::new();
    let mut view = vec![];
    let mut contributors = vec![];
    for (credential, issuer, positions) in selected {
        let statements = positions
            .into_iter()
            .map(|position| {
                position.map(|index| {
                    std::array::from_fn(|i| match disclosure.classes[3 * index + i] {
                        None => shown[index][i].clone(),
                        Some(class) => Term::BlankNode(
                            placeholders
                                .entry((&shown[index][i], mask_class(class)))
                                .or_insert_with(|| fresh_placeholder(&mut labels))
                                .clone(),
                        ),
                    })
                })
            })
            .collect();
        let graph = View { issuer, statements };
        graph.check_issuer(&request.trusted_issuers[issuer].issuer)?;
        view.push(graph);
        contributors.push(credential);
    }
    let mut claims = Claims::new();
    let mut openings = vec![];
    for (class, var, scope) in disclosure.ranges {
        let term = &shown[class / 3][class % 3];
        let node = &placeholders[&(term, mask_class(class))];
        if claims.insert((node.clone(), var.clone(), scope)) {
            let bounds = plan.bounds(scope, &var)?;
            let key = RangeKey {
                scope,
                node: node.clone(),
                variable: var.as_str().to_owned(),
            };
            openings.push((key, term, bounds));
        }
    }
    // Check multiplicities with the same information as the verifier, before
    // spending work on proofs. A failed selection can then yield to the next.
    if plan
        .view_answer(&view, &claims, request.max_result_size, &result)
        .as_ref()
        != Ok(&result)
    {
        return Err(Error::ResultNotProvable);
    }
    // Measure the exact JSON frame with fixed-width samples. Account for
    // range arrays arithmetically so a small budget never allocates them.
    let cap = request.max_presentation_bytes.min((holder.budget)(&result));
    let bits = openings.iter().fold(0usize, |size, (_, _, bounds)| {
        size.saturating_add(bounds.bit_bytes())
    });
    if bits > cap {
        return Err(Error::Capacity);
    }
    let sample = Presentation {
        profile: request.profile,
        request_digest: [0; 32],
        input_commitment: [0; 32],
        result_kind: request.profile.declaration().result_kind,
        signatures: view
            .iter()
            .map(|graph| Proof::size_sample(graph.hidden_responses()))
            .collect(),
        ranges: openings
            .iter()
            .map(|(key, _, _)| key.clone().size_sample())
            .collect(),
        challenge: Scalar::ZERO,
        view,
        result,
    };
    let predicted = sample.encode()?.len().saturating_add(bits);
    if predicted > cap {
        return Err(Error::Capacity);
    }
    Ok(Feasible {
        seed: if policy == Selection::SeparateMasks && contributors.len() > 1 {
            rows.to_vec()
        } else {
            Vec::new()
        },
        view: sample.view,
        result: sample.result,
        contributors,
        openings,
        predicted,
        ties: 1,
    })
}

impl<'a> Feasible<'a> {
    // Recheck each one-document removal before generating the proof.
    // Each remainder shares one evaluation between its two local
    // orders. Keep the answer fixed even on a reduced bag.
    // The rows compatible with the winner guide the second order.
    fn minimize(mut self, request: &QueryRequest, plan: &Plan, holder: Holder<'_>) -> Self {
        let holder = Holder {
            pricing: Pricing::Removal,
            ..holder
        };
        while self.contributors.len() > 1 {
            let mut smaller = None;
            let winner = query::Preferred::new(&self.seed);
            let preferred = plan
                .removal_orders(facts(&self.contributors), &winner, holder.orders)
                .map_or(winner, |orders| orders.guide());
            for skip in 0..self.contributors.len() {
                let mut rest = self.contributors.clone();
                rest.remove(skip);
                let Ok(orders) = plan.removal_orders(facts(&rest), &preferred, holder.orders)
                else {
                    continue;
                };
                for rows in orders.rows() {
                    let Some(choices) = matching_witnesses(request, plan, rows, &self.result)
                    else {
                        continue;
                    };
                    let mut remaining = MAX_SELECTIONS - 1;
                    if let Ok(candidate) = try_cover(
                        request,
                        plan,
                        &rest,
                        &choices,
                        &self.result,
                        holder,
                        &mut remaining,
                    ) {
                        Self::consider(&mut smaller, candidate);
                    }
                }
            }
            let Some(next) = smaller else {
                break;
            };
            self = next;
        }
        self
    }

    fn cost(&self) -> (usize, usize, usize) {
        let facts = self
            .view
            .iter()
            .map(|v| v.statements.iter().flatten().count())
            .sum();
        (self.view.len(), self.predicted, facts)
    }

    // Competing answers must never enter the random draw. Keep the
    // deterministic fallback until a choice can supply the whole target.
    fn consider_answer(best: &mut Option<Self>, next: Self, target: Option<&Answer>) {
        if best
            .as_ref()
            .is_some_and(|current| current.result != next.result)
        {
            if target == Some(&next.result) {
                *best = Some(next);
            }
            return;
        }
        Self::consider(best, next);
    }

    // Compare only candidates that already fit and reproduce the answer.
    // Carry group weights through both levels of the reservoir. Each
    // cover contributes at most a u64 group plus its bounded prefix.
    // The bounded number of covers leaves ample room in a u128 sum.
    fn consider(best: &mut Option<Self>, mut next: Self) {
        use rand_core::{OsRng, RngCore};
        let Some(current) = best else {
            *best = Some(next);
            return;
        };
        match next.cost().cmp(&current.cost()) {
            std::cmp::Ordering::Greater => return,
            std::cmp::Ordering::Less => (),
            std::cmp::Ordering::Equal => {
                let total = current.ties + next.ties;
                let threshold = total.wrapping_neg() % total;
                let random = || (u128::from(OsRng.next_u64()) << 64) | u128::from(OsRng.next_u64());
                let mut draw = random();
                while draw < threshold {
                    draw = random();
                }
                if draw % total < current.ties {
                    current.ties = total;
                    return;
                }
                next.ties = total;
            }
        }
        *current = next;
    }

    fn finish(self, request: &QueryRequest) -> Result<Presentation> {
        let Self {
            view,
            result,
            contributors,
            openings,
            predicted,
            ..
        } = self;
        let mut masks = HashMap::new();
        let mut pending = vec![];
        let mut commitments = vec![];
        for (credential, graph) in contributors.into_iter().zip(&view) {
            let (init, input) = credential.init(graph, &mut masks)?;
            frame(&mut commitments, &input);
            pending.push(init);
        }
        let mut pending_ranges = vec![];
        for (key, term, bounds) in openings {
            let Term::Literal(lit) = term else {
                return Err(Error::UnsupportedComparison);
            };
            let (kind, x) = filters::number(lit).ok_or(Error::UnsupportedComparison)?;
            let kind = if !request.profile.is_matches() {
                bounds.kind
            } else {
                kind
            };
            let mut input = vec![];
            let init = range::init(
                range::Bounds { kind, ..bounds },
                x,
                masks[&key.node],
                &mut input,
            )?;
            frame(&mut commitments, &input);
            pending_ranges.push((key, init));
        }
        let presentation = assemble(request, view, result, pending, pending_ranges, commitments)?;
        let actual = presentation.encode()?.len();
        debug_assert_eq!(predicted, actual);
        if actual != predicted {
            return Err(Error::Capacity);
        }
        verify(request, &presentation)?;
        Ok(presentation)
    }
}

fn assemble(
    request: &QueryRequest,
    view: Vec<View>,
    result: Answer,
    pending: Vec<bbs::Pending>,
    pending_ranges: Vec<(RangeKey, [range::Pending; 2])>,
    commitments: Vec<u8>,
) -> Result<Presentation> {
    let request_digest = digest((request.profile.declaration(), request))?;
    let input_commitment = digest(&view)?;
    let keys: Vec<_> = pending_ranges.iter().map(|(k, _)| k).collect();
    let c = challenge(
        request.profile,
        request_digest,
        input_commitment,
        &result,
        &keys,
        commitments,
    )?;
    let presentation = Presentation {
        profile: request.profile,
        request_digest,
        input_commitment,
        view,
        result_kind: request.profile.declaration().result_kind,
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

/// Check every credential against the verifier's key table and recompute the requested result.
pub fn verify(request: &QueryRequest, presentation: &Presentation) -> Result<ResultKind> {
    let p = presentation;
    check_view_count(p.view.len())?;
    let plan = request.plan()?;
    // Early ASK issuers used compact JSON. Decode checks the actual
    // incoming bytes, while typed verification must preserve their budget.
    let length = match request.profile {
        Profile::Ask => serde_json::to_vec(p)
            .map_err(|_| Error::InvalidProof)?
            .len(),
        Profile::AskV3 | Profile::Matches | Profile::TypedMatches => encode_presentation(p)
            .map_err(|_| Error::InvalidProof)?
            .len(),
    };
    if length > request.max_presentation_bytes {
        return Err(Error::Capacity);
    }
    let method = request.profile.declaration();
    method.admit_answer(&p.result)?;
    plan.check_result(&p.result, request.max_result_size)?;
    if p.result_kind != method.result_kind {
        return Err(Error::WrongAnswer);
    }
    if p.request_digest != digest((request.profile.declaration(), request))?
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
        let layout = graph.layout(request.profile, key.key)?;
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
        let bounds = plan.bounds(key.scope, &var)?;
        let response = responses.get(&key.node).ok_or(Error::InvalidProof)?;
        let mut input = vec![];
        range::verify_init(bounds, proof, *response, p.challenge, &mut input)?;
        frame(&mut commitments, &input);
        keys.push(key);
        if !claims.insert((key.node.clone(), var, key.scope)) {
            return Err(Error::InvalidProof);
        }
    }
    if p.challenge
        != challenge(
            request.profile,
            p.request_digest,
            p.input_commitment,
            &p.result,
            &keys,
            commitments,
        )?
    {
        return Err(Error::InvalidProof);
    }
    if plan.view_answer(&p.view, &claims, request.max_result_size, &p.result)? != p.result {
        return Err(Error::WrongAnswer);
    }
    Ok(p.result_kind)
}

#[cfg(test)]
mod tests;

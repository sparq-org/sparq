use super::*;
use crate::request::VC;
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Term, Triple, vocab::rdf};
use sha2::{Digest as _, Sha256};
use sparq_core::Graph;
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use sparq_zk::vc_bridge_sd::{SdCryptosuite, SdPresentation, verify_disclosed_proof};
use sparq_zk_query::credential::{VERIFIED_ISSUER, VERIFIED_ISSUERS, credential_graph};

const SELECTIVE_IRI: &str = "urn:sparq:vcq:method:selective-disclosure:v1";
pub(crate) const ISSUER: &str = "https://www.w3.org/2018/credentials#issuer";
const SUBJECT: &str = "https://www.w3.org/2018/credentials#credentialSubject";

pub(crate) fn parse(text: &str) -> Outcome<Vec<Triple>> {
    oxttl::NTriplesParser::new()
        .for_slice(text.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|_| Rejection::Credential)
}

fn named(iri: &str) -> Outcome<NamedNode> {
    NamedNode::new(iri).map_err(|_| Rejection::Credential)
}

pub(crate) fn configuration(
    method: &str,
    suite: &str,
    created: Option<&str>,
) -> Outcome<Vec<Triple>> {
    let mut options = sparq_vc::ProofConfig::new(method);
    options.created = created.map(str::to_owned);
    options.to_triples(suite).map_err(|_| Rejection::Credential)
}

/// Produce the split, signed RDF credential shared with the authenticated V5 evaluator.
pub fn sign_ed25519(
    doc: &[Triple],
    method: &str,
    key: &sparq_vc::SigningKey,
) -> Outcome<SignedCredential> {
    let proof = sparq_vc::sign(doc, key, &sparq_vc::ProofConfig::new(method))
        .map_err(|_| Rejection::Credential)?;
    let signature = bs58::decode(
        proof
            .proof_value
            .strip_prefix('z')
            .ok_or(Rejection::Credential)?,
    )
    .into_vec()
    .map_err(|_| Rejection::Credential)?;
    split_proof(doc, &proof, signature)
}

/// Issue an ML-DSA-44 credential for full disclosure or the V5 guest.
pub fn sign_mldsa44(
    doc: &[Triple],
    method: &str,
    key: &sparq_vc::MlDsa44SigningKey,
) -> Outcome<SignedCredential> {
    let proof = sparq_vc::sign_mldsa44(doc, key, &sparq_vc::ProofConfig::new(method))
        .map_err(|_| Rejection::Credential)?;
    let signature = sparq_vc::decode_mldsa44_proof_value(&proof.proof_value)
        .map_err(|_| Rejection::Credential)?;
    split_proof(doc, &proof, signature)
}

fn split_proof(
    doc: &[Triple],
    proof: &sparq_vc::DataIntegrityProof,
    signature: Vec<u8>,
) -> Outcome<SignedCredential> {
    let config = proof
        .config
        .to_triples(&proof.cryptosuite)
        .map_err(|_| Rejection::Credential)?;
    split(doc, &config, signature)
}

/// Sign the original JSON-LD bytes with a protected vc+jwt ES256 header.
/// The split credential preserves the two encoded JWS segments for verification.
pub fn sign_vc_jwt(
    payload: &str,
    method: &str,
    key: &p256::ecdsa::SigningKey,
) -> Outcome<SignedCredential> {
    use p256::ecdsa::{Signature, signature::Signer};
    named(method)?;
    let header = serde_json::json!({"alg": "ES256", "typ": "vc+jwt", "kid": method});
    let proof_config = URL_SAFE_NO_PAD.encode(header.to_string());
    let document = URL_SAFE_NO_PAD.encode(payload);
    let signature: Signature = key.sign(format!("{proof_config}.{document}").as_bytes());
    Ok(SignedCredential {
        document,
        proof_config,
        signature: signature.to_bytes().to_vec(),
    })
}

/// Issue a P-256 ecdsa-rdfc-2019 credential for the circuit, full disclosure or the V5 guest.
pub fn sign_p256(
    doc: &[Triple],
    method: &str,
    key: &p256::ecdsa::SigningKey,
) -> Outcome<SignedCredential> {
    use p256::ecdsa::{Signature, signature::Signer};
    let config = configuration(method, sparq_vc::ECDSA_RDFC_2019, None)?;
    let data =
        sparq_vc::rdfc_hash_data::<Sha256>(doc, &config).map_err(|_| Rejection::Credential)?;
    let sig: Signature = key.sign(&data);
    split(doc, &config, sig.to_bytes().to_vec())
}

// Preserve the existing transport and commitment representation. The signer
// has already built the suite's hashData from the original RDF.
fn split(doc: &[Triple], config: &[Triple], signature: Vec<u8>) -> Outcome<SignedCredential> {
    let canonical = |graph: &[Triple]| {
        sparq_canon::canonicalize_triples(graph)
            .map(|g| g.to_nquads())
            .map_err(|_| Rejection::Credential)
    };
    Ok(SignedCredential {
        document: canonical(doc)?,
        proof_config: canonical(config)?,
        signature,
    })
}

pub(crate) fn credential_root(doc: &[Triple]) -> Outcome<(NamedOrBlankNode, NamedNode)> {
    let vc = Term::NamedNode(named(&format!("{VC}VerifiableCredential"))?);
    let mut roots = doc
        .iter()
        .filter(|t| t.predicate == rdf::TYPE && t.object == vc);
    let root = &roots.next().ok_or(Rejection::Credential)?.subject;
    let mut issuers = doc
        .iter()
        .filter(|t| &t.subject == root && t.predicate.as_str() == ISSUER);
    let Term::NamedNode(issuer) = &issuers.next().ok_or(Rejection::Issuer)?.object else {
        return Err(Rejection::Issuer);
    };
    if roots.next().is_some()
        || issuers.next().is_some()
        || doc.iter().any(|t| {
            matches!(
                t.predicate.as_str(),
                VERIFIED_ISSUER
                    | "https://w3id.org/security#proof"
                    | "https://w3id.org/security#proofValue"
            )
        })
    {
        return Err(Rejection::Credential);
    }
    Ok((root.clone(), issuer.clone()))
}

pub(crate) fn relabel(
    t: &Triple,
    rename: impl Fn(&BlankNode) -> Outcome<BlankNode>,
) -> Outcome<Triple> {
    let mut triple = t.clone();
    if let NamedOrBlankNode::BlankNode(n) = &t.subject {
        triple.subject = rename(n)?.into();
    }
    match &t.object {
        Term::BlankNode(n) => triple.object = rename(n)?.into(),
        Term::Triple(_) => return Err(Rejection::Credential),
        _ => {}
    }
    Ok(triple)
}

fn verify_sd(
    req: &Request,
    credential: &SignedCredential,
    doc: &[Triple],
    issuer: &NamedNode,
    suite: SdCryptosuite,
    digest: Digest,
) -> Outcome<Option<Vec<u8>>> {
    let config = parse(&credential.proof_config)?;
    if config.len() > auth::MAX_PROOF_CONFIG_QUADS {
        return Err(Rejection::Capacity);
    }
    let method = sd::verification_method(&config)?;
    let key = req
        .keys
        .iter()
        .find(|k| k.issuer == issuer.as_str() && k.verification_method == method)
        .ok_or(Rejection::Issuer)?;
    let bbs_key;
    let issuer_pk: &[u8] = match (&key.key, suite) {
        (Key::P256(pk), SdCryptosuite::EcdsaSd2023) => pk,
        (Key::Bbs2023(pk), SdCryptosuite::Bbs2023) => {
            bbs_key = pk.to_bytes();
            &bbs_key
        }
        _ => return Err(Rejection::Issuer),
    };
    let presentation = SdPresentation {
        suite,
        disclosed_credential: doc,
        proof_config: &config,
        derived_proof_value: &credential.signature,
        issuer_pk,
    };
    match suite {
        SdCryptosuite::EcdsaSd2023 => sd::verify_derived(&presentation)
            .map(Some)
            .map_err(|_| Rejection::Credential),
        SdCryptosuite::Bbs2023 => verify_disclosed_proof(
            &presentation,
            &sd::Bbs2023 {
                presentation_header: &digest,
            },
        )
        .map(|()| None)
        .map_err(|_| Rejection::Credential),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Disclosed {
    request_digest: Digest,
    dataset: auth::PrivateCredentials,
}

pub(crate) fn check_count(count: usize) -> Outcome<()> {
    if count > auth::MAX_CREDENTIALS {
        return Err(Rejection::Capacity);
    }
    if count == 0 {
        return Err(Rejection::Credential);
    }
    Ok(())
}

// Count the JSON array without deserializing credential bodies or signatures.
fn decode_disclosed(bytes: &[u8]) -> Outcome<Disclosed> {
    #[derive(Deserialize)]
    struct Frame {
        dataset: Dataset,
    }
    #[derive(Deserialize)]
    struct Dataset {
        credentials: Vec<serde::de::IgnoredAny>,
    }
    let frame: Frame = serde_json::from_slice(bytes).map_err(|_| Rejection::Malformed)?;
    check_count(frame.dataset.credentials.len())?;
    serde_json::from_slice(bytes).map_err(|_| Rejection::Malformed)
}

#[derive(Clone)]
struct VerifiedView {
    hash: Digest,
    scoped_key: Option<Vec<u8>>,
    issuer: NamedNode,
    canonical: String,
}

fn order(views: &mut [VerifiedView], method: Reevaluation) -> Outcome<()> {
    // Each frame uses one suite. Baseline BBS has no proof-scoped key, so
    // each authenticated issuer can contribute only one credential.
    let mut identities = std::collections::HashSet::new();
    for view in views.iter() {
        let identity: &[u8] = match method {
            Reevaluation::Full(_) => &view.hash,
            Reevaluation::Selective(SdCryptosuite::EcdsaSd2023) => {
                view.scoped_key.as_deref().ok_or(Rejection::Credential)?
            }
            Reevaluation::Selective(SdCryptosuite::Bbs2023) => view.issuer.as_str().as_bytes(),
        };
        if !identities.insert(identity) {
            return Err(Rejection::Credential);
        }
    }
    views.sort_by(|a, b| (a.hash, &a.scoped_key).cmp(&(b.hash, &b.scoped_key)));
    Ok(())
}

fn evaluate(
    req: &Request,
    digest: Digest,
    data: &auth::PrivateCredentials,
    method: Reevaluation,
) -> Outcome<(Answer, Digest)> {
    if data.salt == [0; 32] {
        return Err(Rejection::Credential);
    }
    let (entries, full_commitment) = match method {
        Reevaluation::Full(suite) => {
            // Use V5's authenticated graphs directly, including expanded vc+jwt payloads.
            let (commitment, documents) =
                auth::disclosed_documents(data, &req.issuer_policy(suite), &digest)
                    .map_err(|_| Rejection::Credential)?;
            let entries = documents
                .into_iter()
                .map(|quads| {
                    let doc: Vec<_> = quads.into_iter().map(Triple::from).collect();
                    // An ECDSA SD proof authenticates a view. Every other
                    // suite covers the whole credential.
                    view(&doc, suite != VmSuite::EcdsaSd2023, |_| Ok(None))
                })
                .collect::<Outcome<_>>()?;
            (entries, Some(commitment))
        }
        Reevaluation::Selective(suite) => {
            auth::check_rdf_sizes(&data.credentials).map_err(|_| Rejection::Capacity)?;
            let entries = data
                .credentials
                .iter()
                .map(|credential| selective_view(req, credential, digest, suite))
                .collect::<Outcome<_>>()?;
            (entries, None)
        }
    };
    answer(req, digest, data.salt, entries, method, full_commitment)
}

fn selective_view(
    req: &Request,
    credential: &SignedCredential,
    digest: Digest,
    suite: SdCryptosuite,
) -> Outcome<VerifiedView> {
    let doc = parse(&credential.document)?;
    view(&doc, false, |issuer| {
        verify_sd(req, credential, &doc, issuer, suite, digest)
    })
}

// A `whole` credential states at least one subject on its root. A view can
// leave it out.
fn view(
    doc: &[Triple],
    whole: bool,
    verify: impl FnOnce(&NamedNode) -> Outcome<Option<Vec<u8>>>,
) -> Outcome<VerifiedView> {
    let canonical = sd::canonical(doc)?;
    let (root, issuer) = credential_root(doc)?;
    if whole
        && !doc
            .iter()
            .any(|t| t.subject == root && t.predicate.as_str() == SUBJECT)
    {
        return Err(Rejection::Credential);
    }
    let scoped_key = verify(&issuer)?;
    Ok(VerifiedView {
        hash: Sha256::digest(&canonical).into(),
        scoped_key,
        issuer,
        canonical,
    })
}

fn answer(
    req: &Request,
    digest: Digest,
    salt: Digest,
    mut entries: Vec<VerifiedView>,
    method: Reevaluation,
    full_commitment: Option<Digest>,
) -> Outcome<(Answer, Digest)> {
    order(&mut entries, method)?;
    let commitment = if let Some(full) = full_commitment {
        full
    } else {
        let mut hash = Sha256::new();
        hash.update(b"sparq:selective-disclosure:v1\0");
        hash.update(salt);
        for entry in &entries {
            hash.update(entry.hash);
        }
        hash.finalize().into()
    };
    let mut dataset = Graph::new();
    let mut issuers = Graph::new();
    for (i, entry) in entries.into_iter().enumerate() {
        let graph = credential_graph(digest, u32::try_from(i).map_err(|_| Rejection::Capacity)?)
            .map_err(|_| Rejection::Credential)?;
        let name = BlankNode::new(format!("g{}", multibase(&graph.enc)))
            .map_err(|_| Rejection::Credential)?;
        let mut claims = Graph::new();
        for t in parse(&entry.canonical)? {
            let scoped = relabel(&t, |b| {
                BlankNode::new(format!("c{}_{}", graph.scope, b.as_str()))
                    .map_err(|_| Rejection::Credential)
            })?;
            for target in [&mut claims, &mut dataset] {
                target
                    .insert_triple(
                        scoped.subject.clone(),
                        scoped.predicate.clone(),
                        scoped.object.clone(),
                    )
                    .map_err(|_| Rejection::Credential)?;
            }
        }
        dataset
            .add_named(name.clone().into(), claims)
            .map_err(|_| Rejection::Credential)?;
        issuers
            .insert_triple(name, named(VERIFIED_ISSUER)?, entry.issuer)
            .map_err(|_| Rejection::Credential)?;
    }
    dataset
        .add_named(named(VERIFIED_ISSUERS)?.into(), issuers)
        .map_err(|_| Rejection::Credential)?;
    let query = spargebra::SparqlParser::new()
        .parse_query(&req.query)
        .map_err(|_| Rejection::UnsupportedQuery)?;
    // SPARQL 1.2: an ill-typed boolean or number has no effective boolean value.
    let budget = sparq_engine::QueryBudget {
        ebv_semantics: Some(auth::EBV_SEMANTICS),
        ..Default::default()
    };
    let answer = if matches!(query, spargebra::Query::Ask { .. }) {
        Answer::Ask(
            sparq_engine::ask_with_budget(&dataset, &req.query, &budget)
                .map_err(|_| Rejection::UnsupportedQuery)?,
        )
    } else {
        let result = sparq_engine::query_with_budget(&dataset, &req.query, &budget)
            .map_err(|_| Rejection::UnsupportedQuery)?;
        let mut rows = result.rows;
        rows.sort_by_cached_key(|row| row_key(row));
        Answer::Select {
            variables: result.vars.iter().map(|v| v.as_str().to_owned()).collect(),
            rows: rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|t| t.as_ref().map(ToString::to_string))
                        .collect()
                })
                .collect(),
        }
    };
    Ok((answer, commitment))
}

/// The canonical row order: cells in projection order, unbound first, then
/// blank nodes, IRIs, literals and triple terms, each kind by its N-Triples
/// text. Blank nodes compare equal until the whole row ties, and then by label.
fn row_key(row: &[Option<Term>]) -> (Vec<(u8, String)>, Vec<Option<String>>) {
    let label = |cell: &Option<Term>| match cell {
        Some(Term::BlankNode(node)) => Some(node.as_str().to_owned()),
        _ => None,
    };
    let term = |cell: &Option<Term>| match cell {
        None => (0, String::new()),
        Some(Term::BlankNode(_)) => (1, String::new()),
        Some(iri @ Term::NamedNode(_)) => (2, iri.to_string()),
        Some(literal @ Term::Literal(_)) => (3, literal.to_string()),
        // Admitted credentials hold no triple terms, so no row does either.
        Some(triple @ Term::Triple(_)) => (4, triple.to_string()),
    };
    (
        row.iter().map(term).collect(),
        row.iter().map(label).collect(),
    )
}

type Derived = (SignedCredential, VerifiedView);

// The number of choices of one credential per group, if it is at most
// `sparq_zkrdf::MAX_SELECTIONS`.
fn selection_count(sizes: impl IntoIterator<Item = usize>) -> Outcome<usize> {
    let limit = sparq_zkrdf::MAX_SELECTIONS;
    sizes
        .into_iter()
        .try_fold(1usize, |n, size| {
            n.checked_mul(size).filter(|&n| n <= limit)
        })
        .ok_or(Rejection::SelectionLimit { limit })
}

// Baseline BBS admits one credential per issuer IRI, and the holder presents
// one for every issuer IRI of the wallet. Group by the issuer IRI of each
// credential root and check both counts before any hashing. Order a group of
// several by the hash of its canonical base document. Choices run in order of
// issuer IRI and then of that hash. A SELECT takes the first choice. An ASK
// takes the first choice under which it holds over the disclosed views; a
// choice that fails, including on size, moves to the next.
fn select_bbs(
    req: &Request,
    digest: Digest,
    salt: Digest,
    bases: &[sd::BaseCredential],
    select: impl Fn(&Triple) -> bool,
) -> Outcome<Vec<SignedCredential>> {
    let mut groups = BTreeMap::<NamedNode, Vec<&sd::BaseCredential>>::new();
    for base in bases {
        let (_, issuer) = credential_root(&base.document)?;
        groups.entry(issuer).or_default().push(base);
    }
    check_count(groups.len())?;
    let choices = selection_count(groups.values().map(Vec::len))?;
    let mut groups: Vec<_> = groups.into_values().collect();
    for group in groups.iter_mut().filter(|group| group.len() > 1) {
        let mut keyed = group
            .iter()
            .map(|&base| {
                let hash: Digest = Sha256::digest(sd::canonical(&base.document)?).into();
                Ok((hash, base))
            })
            .collect::<Outcome<Vec<_>>>()?;
        keyed.sort_by_key(|&(hash, _)| hash);
        *group = keyed.into_iter().map(|(_, base)| base).collect();
    }
    // The last group varies fastest.
    let pick = |mut choice: usize| {
        let mut picks = vec![0; groups.len()];
        for (k, group) in groups.iter().enumerate().rev() {
            picks[k] = choice % group.len();
            choice /= group.len();
        }
        picks
    };
    let ask = matches!(
        spargebra::SparqlParser::new().parse_query(&req.query),
        Ok(spargebra::Query::Ask { .. })
    );
    if choices == 1 || !ask {
        return groups
            .iter()
            .zip(pick(0))
            .map(|(group, j)| group[j].derive_bbs(&digest, &select))
            .collect();
    }
    let method = SELECTIVE_DISCLOSURE_BBS;
    // Derive and verify each credential once, when a choice first needs it.
    let mut derived: Vec<Vec<Option<Outcome<Derived>>>> =
        groups.iter().map(|group| vec![None; group.len()]).collect();
    let mut first_false = None;
    let mut first_error = None;
    for choice in 0..choices {
        let candidate = pick(choice)
            .into_iter()
            .enumerate()
            .map(|(k, j)| {
                derived[k][j]
                    .get_or_insert_with(|| {
                        let credential = groups[k][j].derive_bbs(&digest, &select)?;
                        let view =
                            selective_view(req, &credential, digest, SdCryptosuite::Bbs2023)?;
                        Ok((credential, view))
                    })
                    .clone()
            })
            .collect::<Outcome<Vec<_>>>();
        let outcome = candidate.and_then(|candidate| {
            let (credentials, views): (Vec<_>, Vec<_>) = candidate.into_iter().unzip();
            auth::check_rdf_sizes(&credentials).map_err(|_| Rejection::Capacity)?;
            Ok((
                answer(req, digest, salt, views, method, None)?.0,
                credentials,
            ))
        });
        match outcome {
            Ok((Answer::Ask(true), credentials)) => return Ok(credentials),
            Ok((_, credentials)) => {
                first_false.get_or_insert(credentials);
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    // No choice answers. Present the first that evaluates, so that the
    // exchange refuses the false ASK as for a single credential.
    match (first_false, first_error) {
        (Some(credentials), _) => Ok(credentials),
        (None, Some(error)) => Err(error),
        (None, None) => Err(Rejection::Credential),
    }
}

/// Re-evaluate complete signed credentials, or only authenticated disclosed statements.
#[derive(Clone, Copy)]
pub enum Reevaluation {
    Full(VmSuite),
    Selective(SdCryptosuite),
}

// Keep the original unit-style adapters and the same method IRIs across suites.
pub const FULL_DISCLOSURE: Reevaluation = Reevaluation::Full(VmSuite::EddsaRdfc2022);
pub const FULL_DISCLOSURE_MLDSA44: Reevaluation = Reevaluation::Full(VmSuite::Mldsa44Rdfc2024);
pub const FULL_DISCLOSURE_ECDSA: Reevaluation = Reevaluation::Full(VmSuite::EcdsaRdfc2019);
pub const FULL_DISCLOSURE_JWT: Reevaluation = Reevaluation::Full(VmSuite::VcJwtEs256);
pub const FULL_DISCLOSURE_ECDSA_SD: Reevaluation = Reevaluation::Full(VmSuite::EcdsaSd2023);
pub const FULL_DISCLOSURE_BBS: Reevaluation = Reevaluation::Full(VmSuite::Bbs2023);
pub const FULL_DISCLOSURE_MERKLE: Reevaluation = Reevaluation::Full(VmSuite::EddsaSha256Merkle2026);
pub const SELECTIVE_DISCLOSURE: Reevaluation = Reevaluation::Selective(SdCryptosuite::EcdsaSd2023);
pub const SELECTIVE_DISCLOSURE_BBS: Reevaluation = Reevaluation::Selective(SdCryptosuite::Bbs2023);

impl ProofMethod for Reevaluation {
    fn declaration(&self) -> Declaration {
        let (iri, suite, disclosure) = match self {
            Self::Full(suite) => (
                "urn:sparq:vcq:method:full-disclosure:v1",
                suite.name(),
                Disclosure::Credentials,
            ),
            Self::Selective(suite) => {
                (SELECTIVE_IRI, suite.token(), Disclosure::MatchingStatements)
            }
        };
        let (profile, result_kind) = match self {
            Self::Full(VmSuite::EcdsaSd2023) => {
                (QueryProfile::PositiveDisclosed, ResultKind::Contained)
            }
            Self::Full(_) => (QueryProfile::CredentialGraphs, ResultKind::Exact),
            Self::Selective(_) => (QueryProfile::PositiveDisclosed, ResultKind::Contained),
        };
        Declaration {
            iri,
            suite,
            disclosure,
            profile,
            result_kind,
            mode: Mode::Disclosed,
            verification_key: vec![],
            parameters: BTreeMap::new(),
        }
    }

    fn make_evidence(
        &self,
        req: &Request,
        digest: Digest,
        wallet: &Wallet,
        salt: Digest,
        _: &dyn Fn() -> u64,
    ) -> Outcome<Evidence> {
        let credentials = match self {
            Self::Full(suite) => wallet.disclosed_credentials(*suite, &digest)?,
            Self::Selective(suite) => {
                let patterns = query::check(req, &self.declaration(), None)?;
                let select = |t: &Triple| patterns.iter().any(|p| query::matches(p, t));
                match suite {
                    SdCryptosuite::EcdsaSd2023 => {
                        check_count(wallet.selective.len())?;
                        wallet
                            .selective
                            .iter()
                            .map(|base| base.derive(select))
                            .collect::<Outcome<_>>()?
                    }
                    SdCryptosuite::Bbs2023 => select_bbs(req, digest, salt, &wallet.bbs, select)?,
                }
            }
        };
        let disclosed = Disclosed {
            request_digest: digest,
            dataset: auth::PrivateCredentials { credentials, salt },
        };
        let (result, commitment) = evaluate(req, digest, &disclosed.dataset, *self)?;
        Ok(Evidence {
            result,
            commitment,
            proof: serde_json::to_vec(&disclosed).map_err(|_| Rejection::Malformed)?,
        })
    }

    fn check_evidence(
        &self,
        req: &Request,
        p: &AnswerPresentation,
        proof: &[u8],
        _: &dyn Fn() -> u64,
    ) -> Outcome<()> {
        let disclosed = decode_disclosed(proof)?;
        if disclosed.request_digest != p.request_digest {
            return Err(Rejection::RequestDigest);
        }
        let (result, commitment) = evaluate(req, p.request_digest, &disclosed.dataset, *self)?;
        p.check_result(commitment, result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_count_is_bounded_by_the_product() {
        let limit = sparq_zkrdf::MAX_SELECTIONS;
        assert_eq!(selection_count([1, 1, 1, 1]), Ok(1));
        assert_eq!(selection_count([8, 8]), Ok(limit));
        assert_eq!(selection_count([4, 4, 4]), Ok(limit));
        let over = Err(Rejection::SelectionLimit { limit });
        assert_eq!(selection_count([8, 9]), over);
        assert_eq!(selection_count([limit + 1]), over);
        assert_eq!(selection_count([usize::MAX, 2]), over);
    }

    #[test]
    fn row_order_ranks_kinds_and_reads_blank_labels_last() {
        let blank = |label: &str| Some(Term::from(BlankNode::new(label).unwrap()));
        let iri = |iri: &str| Some(Term::from(named(iri).unwrap()));
        let text = |text: &str| Some(Term::from(oxrdf::Literal::new_simple_literal(text)));
        // The first column decides before the second. Blank nodes tie there,
        // so the second cell decides before any label does.
        let ordered = [
            [None, text("z")],
            [blank("c0_b"), None],
            [blank("c0_b"), blank("c0_a")],
            [blank("c1_a"), blank("c0_a")],
            [blank("c0_a"), iri("urn:a")],
            [iri("urn:a1"), None],
            // `>` closes the shorter IRI and sorts after `1`.
            [iri("urn:a"), None],
            [text("a"), None],
            [text("b"), None],
        ];
        for i in 0..ordered.len() {
            for j in 0..ordered.len() {
                assert_eq!(
                    row_key(&ordered[i]).cmp(&row_key(&ordered[j])),
                    i.cmp(&j),
                    "{i} {j}"
                );
            }
        }
    }

    #[test]
    fn view_order_uses_the_hash_before_the_scoped_key() {
        let entry = |hash, key| VerifiedView {
            hash: [hash; 32],
            scoped_key: Some(vec![key]),
            issuer: named("urn:issuer").unwrap(),
            canonical: String::new(),
        };
        let mut entries = [entry(2, 1), entry(1, 3), entry(1, 2)];
        order(&mut entries, SELECTIVE_DISCLOSURE).unwrap();
        assert_eq!(entries.map(|e| e.scoped_key.unwrap()[0]), [2, 3, 1]);
        let mut repeated = [entry(1, 1), entry(2, 2), entry(3, 1)];
        assert_eq!(
            order(&mut repeated, SELECTIVE_DISCLOSURE),
            Err(Rejection::Credential)
        );
        let mut complete = [entry(2, 1), entry(2, 2)];
        for e in &mut complete {
            e.scoped_key = None;
        }
        assert_eq!(
            order(&mut complete, FULL_DISCLOSURE),
            Err(Rejection::Credential)
        );
    }
}

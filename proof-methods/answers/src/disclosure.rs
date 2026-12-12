use super::*;
use crate::request::{SEC, VC};
use oxrdf::{
    BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple,
    vocab::{rdf, xsd},
};
use sha2::{Digest as _, Sha256};
use sparq_core::Graph;
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use sparq_zk::vc_bridge_sd::{SdCryptosuite, SdPresentation, verify_disclosed_proof};
use sparq_zk_query::credential::{VERIFIED_ISSUER, VERIFIED_ISSUERS, credential_graph};

pub(crate) const ISSUER: &str = "https://www.w3.org/2018/credentials#issuer";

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
    options.validate().map_err(|_| Rejection::Credential)?;
    let node = BlankNode::new_unchecked("proof");
    let sec = |name| NamedNode::new_unchecked(format!("{SEC}{name}"));
    let mut config = vec![
        Triple::new(node.clone(), rdf::TYPE, sec("DataIntegrityProof")),
        Triple::new(
            node.clone(),
            sec("cryptosuite"),
            Literal::new_typed_literal(suite, sec("cryptosuiteString")),
        ),
        Triple::new(node.clone(), sec("proofPurpose"), sec("assertionMethod")),
        Triple::new(node.clone(), sec("verificationMethod"), named(method)?),
    ];
    if let Some(time) = created {
        config.push(Triple::new(
            node,
            named("http://purl.org/dc/terms/created")?,
            Literal::new_typed_literal(time, xsd::DATE_TIME),
        ));
    }
    Ok(config)
}

/// Produce the split, signed RDF credential shared with the authenticated V5 evaluator.
pub fn sign_ed25519(
    doc: &[Triple],
    method: &str,
    key: &sparq_vc::SigningKey,
) -> Outcome<SignedCredential> {
    let proof = sparq_vc::sign(doc, key, &sparq_vc::ProofConfig::new(method))
        .map_err(|_| Rejection::Credential)?;
    let config = configuration(method, sparq_vc::CRYPTOSUITE, None)?;
    Ok(SignedCredential {
        document: sparq_canon::canonicalize_triples(doc)
            .map_err(|_| Rejection::Credential)?
            .to_nquads(),
        proof_config: sparq_canon::canonicalize_triples(&config)
            .map_err(|_| Rejection::Credential)?
            .to_nquads(),
        signature: bs58::decode(
            proof
                .proof_value
                .strip_prefix('z')
                .ok_or(Rejection::Credential)?,
        )
        .into_vec()
        .map_err(|_| Rejection::Credential)?,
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
) -> Outcome<()> {
    let config = parse(&credential.proof_config)?;
    let method = sd::verification_method(&config)?;
    let key = req
        .keys
        .iter()
        .find(|k| k.issuer == issuer.as_str() && k.verification_method == method)
        .ok_or(Rejection::Issuer)?;
    let Key::P256(pk) = &key.key else {
        return Err(Rejection::Issuer);
    };
    verify_disclosed_proof(
        &SdPresentation {
            suite: SdCryptosuite::EcdsaSd2023,
            disclosed_credential: doc,
            proof_config: &config,
            derived_proof_value: &credential.signature,
            issuer_pk: pk,
        },
        &sd::EcdsaSd2023,
    )
    .map_err(|_| Rejection::Credential)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Disclosed {
    request_digest: Digest,
    dataset: auth::PrivateCredentials,
}

fn evaluate(
    req: &Request,
    digest: Digest,
    data: &auth::PrivateCredentials,
    selective: bool,
) -> Outcome<(Answer, Digest)> {
    if data.credentials.is_empty() || data.salt == [0; 32] {
        return Err(Rejection::Credential);
    }
    // V5 authenticates every Ed25519 signature and the issuer/configuration pair.
    let full_commitment = if selective {
        None
    } else {
        Some(auth::dataset_commitment(data, &vm::policy(req)).map_err(|_| Rejection::Credential)?)
    };
    let mut entries = Vec::new();
    for credential in &data.credentials {
        let doc = parse(&credential.document)?;
        let (_, issuer) = credential_root(&doc)?;
        if selective {
            verify_sd(req, credential, &doc, &issuer)?;
        }
        let canonical =
            sparq_canon::canonicalize_triples(&doc).map_err(|_| Rejection::Credential)?;
        let hash: Digest = Sha256::digest(canonical.to_nquads()).into();
        entries.push((hash, issuer, canonical.triples));
    }
    entries.sort_by_key(|(hash, _, _)| *hash);
    if entries.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(Rejection::Credential);
    }
    let commitment = if let Some(full) = full_commitment {
        full
    } else {
        let mut hash = Sha256::new();
        hash.update(b"sparq:selective-disclosure:v1\0");
        hash.update(data.salt);
        for (id, _, _) in &entries {
            hash.update(id);
        }
        hash.finalize().into()
    };
    let mut dataset = Graph::new();
    let mut issuers = Graph::new();
    for (i, (_, issuer, triples)) in entries.into_iter().enumerate() {
        let graph = credential_graph(digest, u32::try_from(i).map_err(|_| Rejection::Capacity)?)
            .map_err(|_| Rejection::Credential)?;
        let name = BlankNode::new(format!("g{}", multibase(&graph.enc)))
            .map_err(|_| Rejection::Credential)?;
        let mut claims = Graph::new();
        for t in triples {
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
            .insert_triple(name, named(VERIFIED_ISSUER)?, issuer)
            .map_err(|_| Rejection::Credential)?;
    }
    dataset
        .add_named(named(VERIFIED_ISSUERS)?.into(), issuers)
        .map_err(|_| Rejection::Credential)?;
    let query = spargebra::SparqlParser::new()
        .parse_query(&req.query)
        .map_err(|_| Rejection::UnsupportedQuery)?;
    let answer = if matches!(query, spargebra::Query::Ask { .. }) {
        Answer::Ask(
            sparq_engine::ask(&dataset, &req.query).map_err(|_| Rejection::UnsupportedQuery)?,
        )
    } else {
        let result =
            sparq_engine::query(&dataset, &req.query).map_err(|_| Rejection::UnsupportedQuery)?;
        let mut rows: Vec<_> = result
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|t| t.as_ref().map(ToString::to_string))
                    .collect::<Vec<_>>()
            })
            .collect();
        rows.sort();
        Answer::Select {
            variables: result.vars.iter().map(|v| v.as_str().to_owned()).collect(),
            rows,
        }
    };
    Ok((answer, commitment))
}

/// Re-evaluate complete signed credentials, or only authenticated disclosed statements.
#[derive(Clone, Copy)]
pub enum Reevaluation {
    FullDisclosure,
    SelectiveDisclosure,
}
pub use Reevaluation::*;

impl ProofMethod for Reevaluation {
    fn declaration(&self) -> Declaration {
        let (iri, suite, disclosure) = match self {
            FullDisclosure => (
                "urn:sparq:vcq:method:full-disclosure:v1",
                sparq_vc::CRYPTOSUITE,
                Disclosure::Credentials,
            ),
            SelectiveDisclosure => (
                "urn:sparq:vcq:method:selective-disclosure:v1",
                sd::SUITE,
                Disclosure::MatchingStatements,
            ),
        };
        let profile = match self {
            FullDisclosure => QueryProfile::CredentialGraphs,
            SelectiveDisclosure => QueryProfile::PositiveDisclosed,
        };
        Declaration {
            iri,
            suite,
            disclosure,
            profile,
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
            FullDisclosure => wallet.ed25519.clone(),
            SelectiveDisclosure => {
                let patterns = query::check(req, &self.declaration(), None)?;
                wallet
                    .selective
                    .iter()
                    .map(|base| base.derive(|t| patterns.iter().any(|p| query::matches(p, t))))
                    .collect::<Outcome<_>>()?
            }
        };
        let disclosed = Disclosed {
            request_digest: digest,
            dataset: auth::PrivateCredentials { credentials, salt },
        };
        let (result, commitment) = evaluate(
            req,
            digest,
            &disclosed.dataset,
            matches!(self, SelectiveDisclosure),
        )?;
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
        let disclosed: Disclosed =
            serde_json::from_slice(proof).map_err(|_| Rejection::Malformed)?;
        if disclosed.request_digest != p.request_digest {
            return Err(Rejection::RequestDigest);
        }
        let (result, commitment) = evaluate(
            req,
            p.request_digest,
            &disclosed.dataset,
            matches!(self, SelectiveDisclosure),
        )?;
        if commitment != p.commitment {
            return Err(Rejection::Commitment);
        }
        if result != p.result {
            return Err(Rejection::ResultMismatch);
        }
        Ok(())
    }
}

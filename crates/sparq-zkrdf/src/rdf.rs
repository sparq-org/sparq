//! Canonical ground statements plus fixed term slots under one signature.
use crate::bbs::{message, random, Parameters, PublicKey, SecretKey, Signature, RDF};
use crate::curve::{self, text::Text, Scalar};
use crate::filters::number;
use crate::{Error, Fact, Profile, Result};
use oxrdf::{
    vocab::{rdf, xsd},
    BlankNode, Literal, Term,
};
use oxttl::NTriplesParser;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use sparq_jsonld::rdf_text::check_turtle;
use std::collections::HashMap;

impl Profile {
    fn api(self) -> &'static [u8] {
        match self {
            Self::Ask => RDF,
            Self::AskV3 => b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_V2_",
            Self::Matches => b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_MATCHES_ORDERED_V1_",
            Self::TypedMatches => b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_MATCHES_TYPED_V1_",
            Self::CompactMatches => b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_MATCHES_COMPACT_V1_",
        }
    }

    fn header(self) -> &'static [u8] {
        match self {
            Self::Ask => b"urn:sparq:vcq:zkrdf:ground-statements:v1",
            Self::AskV3 => b"urn:sparq:vcq:zkrdf:ground-statements:v3",
            Self::Matches => b"urn:sparq:vcq:zkrdf-matches:ground-statements:ordered-v1",
            Self::TypedMatches => b"urn:sparq:vcq:zkrdf-matches:ground-statements:typed-v1",
            Self::CompactMatches => b"urn:sparq:vcq:zkrdf-matches:ground-statements:compact-v1",
        }
    }
}
pub(crate) const MAX_STATEMENTS: usize = 256;

const VC_TYPE: &str = "https://www.w3.org/2018/credentials#VerifiableCredential";
const ISSUER: &str = "https://www.w3.org/2018/credentials#issuer";
const VERIFIED_ISSUER: &str = "https://w3id.org/sparq/vcq#verifiedIssuer";

fn is_iri(term: &Term, iri: &str) -> bool {
    matches!(term, Term::NamedNode(node) if node.as_str() == iri)
}

pub(crate) fn required([_, predicate, object]: &Fact) -> bool {
    is_iri(predicate, ISSUER) || (is_iri(predicate, rdf::TYPE.as_str()) && is_iri(object, VC_TYPE))
}

pub(crate) fn show_object([_, predicate, _]: &Fact) -> bool {
    is_iri(predicate, ISSUER) || is_iri(predicate, rdf::TYPE.as_str())
}

fn line([s, p, o]: &Fact) -> String {
    format!("{s} {p} {o} .\n")
}

fn encode(profile: Profile, t: &Term) -> Result<Scalar> {
    match t {
        Term::Literal(l) if !profile.permits(l) => Err(Error::UnsupportedRdf),
        Term::Literal(l)
            if !profile.is_matches()
                && (l.datatype() == xsd::INTEGER || l.datatype() == xsd::DATE) =>
        {
            let (kind, x) = number(l).ok_or(Error::UnsupportedRdf)?;
            Ok(kind.encode(x))
        }
        Term::Literal(l) if profile.is_matches() => Ok(match number(l) {
            Some((kind, x)) => kind.encode(x),
            None => message(profile.api(), t.to_string().as_bytes()),
        }),
        Term::NamedNode(_) | Term::Literal(_) => {
            Ok(message(profile.api(), t.to_string().as_bytes()))
        }
        _ => Err(Error::UnsupportedRdf),
    }
}

fn messages(profile: Profile, facts: &[Fact]) -> Result<Vec<Scalar>> {
    let mut values = Vec::with_capacity(4 * facts.len());
    for fact in facts {
        values.push(message(profile.api(), line(fact).as_bytes()));
        for t in fact {
            values.push(encode(profile, t)?);
        }
    }
    Ok(values)
}

/// An issuer-signed private graph. Only derived presentations go to the verifier.
#[derive(Clone)]
pub struct Credential {
    pub(crate) profile: Profile,
    pub(crate) issuer: PublicKey,
    pub(crate) facts: Vec<Fact>,
    pub(crate) signature: Signature,
}

impl Credential {
    // These statements must be in every presentation of this credential.
    pub(crate) fn check_issuer(&self, issuer: &str) -> Result<()> {
        check_issuer(issuer, self.facts.iter().filter(|fact| required(fact)))
    }

    // Order a holder's credentials by their signed N-Triples.
    pub(crate) fn document_hash(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        for fact in &self.facts {
            hash.update(line(fact));
        }
        hash.finalize().into()
    }
}

/// Issue a legacy ASK credential. Equivalent to calling [`Profile::issue`] on [`Profile::Ask`].
pub fn issue(key: &SecretKey, triples: &str) -> Result<Credential> {
    Profile::Ask.issue(key, triples)
}

impl Profile {
    // Published original ASK proofs can contain a literal with a base
    // direction. No other profile signs, queries or returns one.
    pub(crate) fn permits(self, literal: &Literal) -> bool {
        self == Profile::Ask || literal.direction().is_none()
    }

    /// Sign deduplicated ground N-Triples for this profile only. The original
    /// ASK profile uses lexical order. The others order by a keyed digest.
    pub fn issue(self, key: &SecretKey, triples: &str) -> Result<Credential> {
        check_turtle(triples.as_bytes(), 0).map_err(|_| Error::UnsupportedRdf)?;
        let mut facts = vec![];
        for t in NTriplesParser::new().for_slice(triples) {
            let t = t.map_err(|_| Error::UnsupportedRdf)?;
            facts.push([t.subject.into(), t.predicate.into(), t.object]);
        }
        facts.sort_by_cached_key(line);
        facts.dedup();
        if facts.is_empty() || facts.len() > MAX_STATEMENTS {
            return Err(Error::Capacity);
        }
        if self != Profile::Ask {
            let order = key.statement_order(self.header());
            facts.sort_by_cached_key(|fact| order(&line(fact)));
        }
        let issuer = key.public_key();
        let values = messages(self, &facts)?;
        let signature =
            Parameters::new(self.api(), issuer, self.header(), values.len()).sign(key, &values)?;
        Ok(Credential {
            profile: self,
            issuer,
            facts,
            signature,
        })
    }
}

/// One graph in the view. The issuer indexes the verifier's key table.
/// A missing statement is wholly undisclosed. A blank node is a hidden term.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    pub issuer: usize,
    pub statements: Vec<Option<Fact>>,
}

pub(crate) struct Layout {
    pub params: Parameters,
    pub disclosed: Vec<Option<Scalar>>,
    // One entry per undisclosed message, in BBS response order.
    pub links: Vec<Option<BlankNode>>,
}

// Check the mandatory statements on the holder's input and every filled
// position on the verifier's view. The root can be a shared placeholder.
fn check_issuer<'a>(issuer: &str, statements: impl Iterator<Item = &'a Fact>) -> Result<()> {
    let mut root = None;
    let mut issuer_subject = None;
    for [subject, predicate, object] in statements {
        if is_iri(predicate, rdf::TYPE.as_str()) {
            if matches!(object, Term::BlankNode(_))
                || (is_iri(object, VC_TYPE) && root.replace(subject).is_some())
            {
                return Err(Error::InvalidProof);
            }
        } else if is_iri(predicate, ISSUER) {
            if !is_iri(object, issuer) || issuer_subject.replace(subject).is_some() {
                return Err(Error::UntrustedIssuer);
            }
        } else if is_iri(predicate, VERIFIED_ISSUER) {
            return Err(Error::InvalidProof);
        }
    }
    if root.is_none() || root != issuer_subject {
        return Err(Error::UntrustedIssuer);
    }
    Ok(())
}

// A partially disclosed statement hides the statement message and
// each masked slot. Omitting it hides all four messages.
fn hidden_responses(fact: &Fact) -> usize {
    let hidden = fact.iter().filter(|t| t.is_blank_node()).count();
    hidden + usize::from(hidden > 0)
}

// Relative to a null statement and four hidden responses. A fully
// visible short statement can actually shrink a fixed-width proof.
// The exact frame check also handles an empty response array.
pub(crate) fn statement_delta(fact: &Fact) -> i128 {
    use std::sync::LazyLock;
    static RESPONSE: LazyLock<usize> = LazyLock::new(|| {
        crate::encode_presentation(&Text(&curve::ZERO))
            .expect("serializable scalar")
            .len()
            + 1
    });
    let bytes = crate::encode_presentation(fact)
        .expect("serializable fact")
        .len();
    bytes as i128 - b"null".len() as i128 - ((4 - hidden_responses(fact)) * *RESPONSE) as i128
}

impl View {
    pub(crate) fn hidden_responses(&self) -> usize {
        self.statements
            .iter()
            .map(|entry| entry.as_ref().map_or(4, hidden_responses))
            .sum()
    }

    pub(crate) fn check_issuer(&self, issuer: &str) -> Result<()> {
        check_issuer(issuer, self.statements.iter().flatten())
    }

    /// The messages of one signature. A verifier gives the number of hidden
    /// responses that it received, so that a proof with another number fails
    /// before the work on the generators.
    pub(crate) fn layout(
        &self,
        profile: Profile,
        key: PublicKey,
        responses: Option<usize>,
    ) -> Result<Layout> {
        if self.statements.len() > MAX_STATEMENTS || self.statements.iter().all(Option::is_none) {
            return Err(Error::InvalidProof);
        }
        let mut disclosed = vec![];
        let mut links = vec![];
        for entry in &self.statements {
            let Some(fact) = entry else {
                disclosed.extend([None; 4]);
                links.extend([None, None, None, None]);
                continue;
            };
            if !matches!(fact[0], Term::NamedNode(_) | Term::BlankNode(_))
                || !matches!(fact[1], Term::NamedNode(_))
            {
                return Err(Error::UnsupportedRdf);
            }
            if fact.iter().any(|t| matches!(t, Term::BlankNode(_))) {
                disclosed.push(None);
                links.push(None);
            } else {
                disclosed.push(Some(message(profile.api(), line(fact).as_bytes())));
            }
            for t in fact {
                if let Term::BlankNode(node) = t {
                    disclosed.push(None);
                    links.push(Some(node.clone()));
                } else {
                    disclosed.push(Some(encode(profile, t)?));
                }
            }
        }
        if responses.is_some_and(|count| count != links.len()) {
            return Err(Error::InvalidProof);
        }
        Ok(Layout {
            params: Parameters::new(profile.api(), key, profile.header(), disclosed.len()),
            disclosed,
            links,
        })
    }
}

impl Credential {
    pub(crate) fn init(
        &self,
        view: &View,
        masks: &mut HashMap<BlankNode, Scalar>,
    ) -> Result<(crate::bbs::Pending, Vec<u8>)> {
        #[cfg(test)]
        crate::PROOF_STARTS.with(|count| count.set(count.get() + 1));
        let layout = view.layout(self.profile, self.issuer, None)?;
        let mut links = layout.links.iter();
        let blindings: Vec<_> = layout
            .disclosed
            .iter()
            .map(|value| {
                if value.is_some() {
                    None
                } else {
                    Some(match links.next().unwrap() {
                        Some(label) => *masks.entry(label.clone()).or_insert_with(random),
                        None => random(),
                    })
                }
            })
            .collect();
        layout.params.init(
            &self.signature,
            &messages(self.profile, &self.facts)?,
            &blindings,
            std::array::from_fn(|_| random()),
        )
    }
}

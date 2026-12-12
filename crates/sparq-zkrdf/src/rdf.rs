//! Canonical ground statements plus fixed term slots under one signature.
use crate::bbs::{message, random, Parameters, PublicKey, SecretKey, Signature, RDF};
use crate::query::number;
use crate::{Error, Fact, Result};
use bls12_381_plus::Scalar;
use oxrdf::{vocab::xsd, BlankNode, Term};
use oxttl::NTriplesParser;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const HEADER: &[u8] = b"urn:sparq:vcq:zkrdf:ground-statements:v1";
pub(crate) const MAX_STATEMENTS: usize = 256;

fn line([s, p, o]: &Fact) -> String {
    format!("{s} {p} {o} .\n")
}

fn encode(t: &Term) -> Result<Scalar> {
    match t {
        Term::Literal(l) if l.datatype() == xsd::INTEGER || l.datatype() == xsd::DATE => {
            let (kind, x) = number(l).ok_or(Error::UnsupportedRdf)?;
            Ok(kind.encode(x))
        }
        Term::NamedNode(_) | Term::Literal(_) => Ok(message(RDF, t.to_string().as_bytes())),
        _ => Err(Error::UnsupportedRdf),
    }
}

fn messages(facts: &[Fact]) -> Result<Vec<Scalar>> {
    let mut values = Vec::with_capacity(4 * facts.len());
    for fact in facts {
        values.push(message(RDF, line(fact).as_bytes()));
        for t in fact {
            values.push(encode(t)?);
        }
    }
    Ok(values)
}

/// An issuer-signed private graph. Only derived presentations go to the verifier.
#[derive(Clone)]
pub struct Credential {
    pub(crate) issuer: PublicKey,
    pub(crate) facts: Vec<Fact>,
    pub(crate) signature: Signature,
}

/// Issue one credential from ground N-Triples. Statements are sorted and deduplicated.
pub fn issue(key: &SecretKey, triples: &str) -> Result<Credential> {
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
    let issuer = key.public_key();
    let values = messages(&facts)?;
    let signature = Parameters::new(RDF, issuer, HEADER, values.len()).sign(key, &values)?;
    Ok(Credential {
        issuer,
        facts,
        signature,
    })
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

impl View {
    pub(crate) fn layout(&self, key: PublicKey) -> Result<Layout> {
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
                disclosed.push(Some(message(RDF, line(fact).as_bytes())));
            }
            for t in fact {
                if let Term::BlankNode(node) = t {
                    disclosed.push(None);
                    links.push(Some(node.clone()));
                } else {
                    disclosed.push(Some(encode(t)?));
                }
            }
        }
        Ok(Layout {
            params: Parameters::new(RDF, key, HEADER, disclosed.len()),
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
        let layout = view.layout(self.issuer)?;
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
            &messages(&self.facts)?,
            &blindings,
            std::array::from_fn(|_| random()),
        )
    }
}

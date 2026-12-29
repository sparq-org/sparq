//! Research-grade, externally unaudited issuer policy for the Noir query method.
//! Trust lists travel as detached bytes. No component dereferences a URL.

use crate::{credential::Credential, envelope_policy::TrustMember, Error};
use oxrdf::{NamedNode, NamedNodeRef};
use sha2::{Digest, Sha256};
use sparq_zk::sig;

/// The verifier's choice. Listed requests retain their original encoding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum IssuerPolicy {
    /// Use the verifier's existing authorization set.
    #[default]
    Listed,
    /// Check the exact holder-supplied bytes against this SHA-256 digest.
    TrustList { url: NamedNode, sha256: [u8; 32] },
    /// Require disclosure and a decision over the proof-bound signing keys.
    Open,
}

impl IssuerPolicy {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if let Self::TrustList { url, .. } = self {
            let valid = url
                .as_str()
                .split_once("://")
                .is_some_and(|(scheme, rest)| {
                    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
                    let host = authority.rsplit('@').next().unwrap_or_default();
                    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
                        && !host.is_empty()
                        && !host.starts_with(':')
                });
            if !valid || NamedNodeRef::new(url.as_str()).is_err() {
                return Err(Error::Invalid("trust list URL".into()));
            }
        }
        Ok(())
    }

    pub(crate) fn members(&self, content: &[u8]) -> Result<Vec<TrustMember>, Error> {
        match self {
            Self::Listed => return Err(Error::Invalid("unexpected issuer evidence".into())),
            Self::TrustList { sha256, .. } if Sha256::digest(content)[..] != *sha256 => {
                return Err(Error::Invalid("trust list digest".into()));
            }
            _ => {}
        }
        let invalid = || Error::Invalid("issuer list entry".into());
        let entries: Vec<[String; 3]> = serde_json::from_slice(content).map_err(|_| invalid())?;
        if entries.len() > 1 << crate::credential::ISSUER_DEPTH {
            return Err(Error::Capacity("issuer list entries".into()));
        }
        entries
            .into_iter()
            .map(|[issuer, method, hex]| {
                if hex.len() != 64 {
                    return Err(invalid());
                }
                let key = sig::public_key_from_hex(&hex)
                    .filter(|key| sig::public_key_to_hex(key) == hex)
                    .ok_or_else(invalid)?;
                Ok(TrustMember {
                    issuer: NamedNode::new(issuer).map_err(|_| invalid())?,
                    verification_method: NamedNode::new(method).map_err(|_| invalid())?,
                    key,
                })
            })
            .collect()
    }
}

/// UTF-8 JSON array of `[issuer IRI, verification method IRI, compressed key hex]`.
/// Hash the exact bytes distributed by the list publisher.
pub fn encode_trust_list(members: &[TrustMember]) -> Vec<u8> {
    let entries: Vec<_> = members
        .iter()
        .map(|m| {
            (
                m.issuer.as_str(),
                m.verification_method.as_str(),
                sig::public_key_to_hex(&m.key),
            )
        })
        .collect();
    serde_json::to_vec(&entries).expect("string triples serialize")
}

/// Build the auxiliary issuer set for open mode, one entry per active slot.
/// The public signature inputs independently bind each signing key in order.
pub fn disclose_issuers(credentials: &[Credential]) -> Result<Vec<u8>, Error> {
    let members = credentials
        .iter()
        .map(Credential::trust_member)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(encode_trust_list(&members))
}

//! Checking identifiers of revealed signature records and the four public
//! blocks that they give (CIRC-25 item 10, CIRC-33).

use crate::{
    capacity::MAX_CREDENTIALS, envelope_policy::issuer_encoding, interp::Word, plan::Plan, Error,
};
use oxrdf::NamedNode;

/// Securing mechanism of the Merkle suite members.
pub const MERKLE_ROOT: &str = "https://w3id.org/sparq/vcq#MerkleRoot";
/// Securing mechanism of W3C Data Integrity proofs over RDFC-1.0.
pub const DATA_INTEGRITY_RDFC: &str = "https://w3id.org/sparq/vcq#DataIntegrityRdfc";

/// The record members that identify a revealed signature's suite and signer.
/// The credential index is the record's position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordIdentifiers {
    pub securing_mechanism: NamedNode,
    pub cryptosuite: String,
    pub verification_method: NamedNode,
    /// Present exactly under open issuers. Otherwise the policy supplies it.
    pub issuer: Option<NamedNode>,
}

impl RecordIdentifiers {
    /// Identifiers of a Merkle suite member's record.
    pub fn merkle(cryptosuite: &str, verification_method: NamedNode) -> Self {
        Self::new(MERKLE_ROOT, cryptosuite, verification_method)
    }
    /// Identifiers of an `ecdsa-rdfc-2019` record.
    pub fn ecdsa_rdfc(verification_method: NamedNode) -> Self {
        Self::new(DATA_INTEGRITY_RDFC, "ecdsa-rdfc-2019", verification_method)
    }
    fn new(mechanism: &str, cryptosuite: &str, verification_method: NamedNode) -> Self {
        Self {
            securing_mechanism: NamedNode::new_unchecked(mechanism),
            cryptosuite: cryptosuite.into(),
            verification_method,
            issuer: None,
        }
    }
    /// Name the issuer, as open issuers require.
    pub fn with_issuer(mut self, issuer: NamedNode) -> Self {
        self.issuer = Some(issuer);
        self
    }
    /// JSON members shared by every credential family's record.
    pub fn members(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut members = serde_json::Map::new();
        for (name, value) in [
            ("securingMechanism", self.securing_mechanism.as_str()),
            ("cryptosuite", &self.cryptosuite),
            ("verificationMethod", self.verification_method.as_str()),
        ] {
            members.insert(name.into(), value.into());
        }
        if let Some(issuer) = &self.issuer {
            members.insert("issuer".into(), issuer.as_str().into());
        }
        members
    }
}

/// One entry of the verifier's authorization set: issuer, verification method
/// and the member's key.
pub(crate) type Authorized<'a, K> = (&'a NamedNode, &'a NamedNode, K);

/// Who supplies a record's issuer and key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The policy entry with the record's verification method.
    Policy,
    /// The record itself, with the detached issuer evidence in slot order.
    Record,
}

/// Refuse a verification method with two issuers or two keys.
pub(crate) fn check_methods<K: PartialEq>(members: &[Authorized<'_, K>]) -> Result<(), Error> {
    let mut methods = std::collections::HashMap::new();
    for (issuer, method, key) in members {
        if *methods.entry(method).or_insert((issuer, key)) != (issuer, key) {
            return Err(Error::Invalid("ambiguous verification method".into()));
        }
    }
    Ok(())
}

/// Resolve every record's issuer from its trusted source. A record whose
/// suite, verification method, key or issuer disagrees with it is refused.
pub(crate) fn resolve_issuers<'a, K: PartialEq>(
    records: &[(&RecordIdentifiers, K)],
    suite: (&str, &str),
    source: Source,
    members: impl IntoIterator<Item = Authorized<'a, K>>,
) -> Result<Vec<NamedNode>, Error> {
    let members: Vec<_> = members.into_iter().collect();
    if source == Source::Record && members.len() != records.len() {
        return Err(Error::Invalid("open issuer disclosure".into()));
    }
    check_methods(&members)?;
    records
        .iter()
        .enumerate()
        .map(|(slot, (record, key))| {
            if (
                record.securing_mechanism.as_str(),
                record.cryptosuite.as_str(),
            ) != suite
            {
                return Err(Error::Invalid("revealed record suite".into()));
            }
            match source {
                Source::Policy => {
                    if record.issuer.is_some() {
                        return Err(Error::Invalid("revealed record issuer".into()));
                    }
                    let (issuer, _, authorized) = members
                        .iter()
                        .find(|(_, method, _)| *method == &record.verification_method)
                        .ok_or_else(|| {
                            Error::Invalid("revealed verification method is untrusted".into())
                        })?;
                    if authorized != key {
                        return Err(Error::Invalid("revealed issuer key is untrusted".into()));
                    }
                    Ok((*issuer).clone())
                }
                Source::Record => {
                    let (issuer, method, evidence) = &members[slot];
                    if record.issuer.as_ref() != Some(issuer)
                        || &record.verification_method != *method
                        || key != evidence
                    {
                        return Err(Error::Invalid("open issuer disclosure".into()));
                    }
                    Ok((*issuer).clone())
                }
            }
        })
        .collect()
}

/// Public blocks of revealed mode, admitted only after external signature
/// verification and resolution against the verifier's issuer source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RevealedInputs {
    pub(crate) messages: Vec<Word>,
    pub(crate) keys: Vec<Word>,
    pub(crate) methods: Vec<Word>,
    pub(crate) issuers: Vec<Word>,
}

impl RevealedInputs {
    /// Add the record in the next slot after its signature verified.
    pub(crate) fn push(
        &mut self,
        message: Word,
        key: Word,
        method: &NamedNode,
        issuer: &NamedNode,
    ) -> Result<(), Error> {
        self.methods.push(issuer_encoding(method)?);
        self.issuers.push(issuer_encoding(issuer)?);
        self.messages.push(message);
        self.keys.push(key);
        Ok(())
    }
    /// The record count and the message, key, method and issuer blocks, each
    /// padded with zeros to the credential capacity.
    pub(crate) fn words(&self, plan: &Plan) -> Result<(u32, [Vec<Word>; 4]), Error> {
        if self.messages.len() > plan.bounds().credentials as usize {
            return Err(Error::Capacity("revealed credential count".into()));
        }
        let pad = |block: &Vec<Word>| {
            let mut block = block.clone();
            block.resize(plan.capacity().credentials as usize, [0; 32]);
            block
        };
        Ok((
            self.messages.len() as u32,
            [&self.messages, &self.keys, &self.methods, &self.issuers].map(pad),
        ))
    }
    /// The blocks of hidden mode, `4·cap + 1` zero words with the count.
    pub(crate) fn hidden(capacity: usize) -> (u32, [Vec<Word>; 4]) {
        (0, std::array::from_fn(|_| vec![[0; 32]; capacity]))
    }
}

pub(crate) fn check_count(count: usize) -> Result<(), Error> {
    if count > MAX_CREDENTIALS as usize {
        return Err(Error::Capacity("revealed credential count".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUITE: (&str, &str) = (MERKLE_ROOT, "suite");
    fn iri(s: &str) -> NamedNode {
        NamedNode::new(s).unwrap()
    }
    fn record(method: &str) -> RecordIdentifiers {
        RecordIdentifiers::merkle("suite", iri(method))
    }

    #[test]
    fn a_method_can_repeat_only_with_the_same_issuer_and_identifier() {
        let issuer = iri("urn:issuer:a");
        let other = iri("urn:issuer:b");
        let first = iri("urn:method:one");
        let second = iri("urn:method:two");
        let entries = [(&issuer, &first, 1), (&other, &second, 2)];
        assert_eq!(check_methods(&[entries[0], entries[1], entries[0]]), Ok(()));
        for conflicting in [(&other, &first, 1), (&issuer, &first, 2)] {
            assert_eq!(
                check_methods(&[entries[0], entries[1], conflicting]),
                Err(Error::Invalid("ambiguous verification method".into()))
            );
        }
    }

    #[test]
    fn check_count_admits_at_most_the_credential_limit() {
        let limit = MAX_CREDENTIALS as usize;
        assert_eq!(check_count(0), Ok(()));
        assert_eq!(check_count(limit), Ok(()));
        assert_eq!(
            check_count(limit + 1),
            Err(Error::Capacity("revealed credential count".into()))
        );
    }

    #[test]
    fn policy_entries_supply_the_issuer_by_verification_method() {
        let (a, b, m, n) = (iri("urn:a"), iri("urn:b"), iri("urn:m"), iri("urn:n"));
        let members = [(&a, &m, 1), (&b, &n, 1)];
        let resolve = |r: &RecordIdentifiers, key: i32| {
            resolve_issuers(&[(r, key)], SUITE, Source::Policy, members)
        };
        assert_eq!(resolve(&record("urn:m"), 1).unwrap()[0], a);
        assert_eq!(resolve(&record("urn:n"), 1).unwrap()[0], b);
        for (r, key, reason) in [
            (
                record("urn:x"),
                1,
                "revealed verification method is untrusted",
            ),
            (record("urn:m"), 2, "revealed issuer key is untrusted"),
            (
                record("urn:m").with_issuer(a.clone()),
                1,
                "revealed record issuer",
            ),
            (
                RecordIdentifiers::merkle("other", m.clone()),
                1,
                "revealed record suite",
            ),
            (
                RecordIdentifiers::new(DATA_INTEGRITY_RDFC, "suite", m.clone()),
                1,
                "revealed record suite",
            ),
        ] {
            assert_eq!(resolve(&r, key), Err(Error::Invalid(reason.into())));
        }
        let repeated = [(&a, &m, 1), (&b, &m, 1)];
        assert_eq!(
            resolve_issuers(&[(&record("urn:m"), 1)], SUITE, Source::Policy, repeated),
            Err(Error::Invalid("ambiguous verification method".into()))
        );
    }

    #[test]
    fn open_records_must_match_the_issuer_evidence_in_slot_order() {
        let (a, b, m, n) = (iri("urn:a"), iri("urn:b"), iri("urn:m"), iri("urn:n"));
        let first = record("urn:m").with_issuer(a.clone());
        let second = record("urn:n").with_issuer(b.clone());
        let members = [(&a, &m, 1), (&b, &n, 1)];
        let resolve = |records: &[(&RecordIdentifiers, i32)]| {
            resolve_issuers(records, SUITE, Source::Record, members)
        };
        assert_eq!(
            resolve(&[(&first, 1), (&second, 1)]).unwrap(),
            [a.clone(), b.clone()]
        );
        let refused = Err(Error::Invalid("open issuer disclosure".into()));
        assert_eq!(resolve(&[(&second, 1), (&first, 1)]), refused);
        assert_eq!(resolve(&[(&first, 1)]), refused);
        assert_eq!(resolve(&[(&first, 2), (&second, 1)]), refused);
        assert_eq!(resolve(&[(&record("urn:m"), 1), (&second, 1)]), refused);
        let same_method = [(&a, &m, 1), (&b, &m, 1)];
        let other = record("urn:m").with_issuer(b.clone());
        assert_eq!(
            resolve_issuers(
                &[(&first, 1), (&other, 1)],
                SUITE,
                Source::Record,
                same_method
            ),
            Err(Error::Invalid("ambiguous verification method".into()))
        );
    }
}

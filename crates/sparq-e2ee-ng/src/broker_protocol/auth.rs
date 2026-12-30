//! The signed statements a broker checks. Each signature covers a purpose label
//! followed by the canonical CBOR of the signed fields, so a signature made for
//! one statement is never valid for another.

use super::wire::{boolean, decode_all, version, Enc, Fields};
use super::PROTOCOL_V0;
use crate::capability::Validity;
use crate::cbor::{Limits, Reader};
use crate::error::{Error, Result};
use crate::ids::{BlockId, Challenge, CommitId, Epoch, TopicId};
use crate::sign::{PublicVerifyingKey, SecretSigningKey, PUBLIC_KEY_LEN, SIGNATURE_LEN};
use crate::suite::{check_suite, SUITE_V0};

const GRANT_LABEL: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 broker-admission v0";
const OPEN_LABEL: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 broker-open v0";
const PUBLISH_LABEL: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 broker-publish v0";
const ADVANCE_LABEL: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 broker-epoch-advance v0";

fn labelled(label: &[u8], body: Enc) -> Vec<u8> {
    [label, &body.0].concat()
}

fn check(key: &[u8; PUBLIC_KEY_LEN], msg: &[u8], sig: &[u8; SIGNATURE_LEN]) -> Result<()> {
    PublicVerifyingKey::from_bytes(key)?.verify(msg, sig)
}

/// The admin's statement to a broker that a topic exists and, optionally, that
/// one publisher key may upload and publish to it.
///
/// It names no repository or branch, which is why it is not a
/// [`crate::capability::PublicGrant`]. It is public: holding a grant proves
/// nothing without the matching key (see [`OpenAuth`]). The admin key in it is the
/// same for all topics of a repository, so a broker can group them by it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionGrant {
    /// Topic the grant is for.
    pub topic: TopicId,
    /// Epoch of that topic.
    pub epoch: Epoch,
    /// Admin public key.
    pub admin: [u8; PUBLIC_KEY_LEN],
    /// Admitted publisher. Without one, the grant opens the topic for the holder
    /// of the admin key itself.
    pub publisher: Option<[u8; PUBLIC_KEY_LEN]>,
    /// When the grant is valid (inclusive unix seconds).
    pub validity: Validity,
    signature: [u8; SIGNATURE_LEN],
}

impl AdmissionGrant {
    /// Sign a grant with the repository admin key.
    pub fn sign(
        admin: &SecretSigningKey,
        topic: TopicId,
        epoch: Epoch,
        publisher: Option<&PublicVerifyingKey>,
        validity: Validity,
    ) -> Result<Self> {
        let mut g = AdmissionGrant {
            topic,
            epoch,
            admin: admin.public().to_bytes(),
            publisher: publisher.map(PublicVerifyingKey::to_bytes),
            validity,
            signature: [0; SIGNATURE_LEN],
        };
        g.check_fields()?;
        g.signature = admin.sign(&g.signed_bytes());
        Ok(g)
    }

    fn check_fields(&self) -> Result<()> {
        if self.validity.not_before > self.validity.not_after {
            return Err(Error::Schema("validity window is inverted"));
        }
        if self.publisher == Some(self.admin) {
            return Err(Error::Separation("admin key admitted as publisher"));
        }
        Ok(())
    }

    /// Fields 1..=7, for a map of `entries` entries.
    fn put(&self, e: &mut Enc, entries: usize) {
        e.map(entries).uint(1).uint(PROTOCOL_V0);
        e.uint(2).bytes(self.topic.as_bytes());
        e.uint(3).uint(self.epoch.0);
        e.uint(4).text(SUITE_V0);
        e.uint(5).bytes(&self.admin);
        e.uint(6).map(2);
        e.uint(1).uint(self.validity.not_before);
        e.uint(2).uint(self.validity.not_after);
        if let Some(p) = &self.publisher {
            e.uint(7).bytes(p);
        }
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut e = Enc::default();
        self.put(&mut e, 6 + usize::from(self.publisher.is_some()));
        labelled(GRANT_LABEL, e)
    }

    /// Check the signature against the admin key the grant itself names. Whether
    /// that key is the right admin for the topic is the broker's decision.
    pub fn verify(&self) -> Result<()> {
        self.check_fields()?;
        check(&self.admin, &self.signed_bytes(), &self.signature)
    }

    /// Whether `now` (unix seconds) lies in the validity window.
    pub fn is_valid_at(&self, now: u64) -> bool {
        (self.validity.not_before..=self.validity.not_after).contains(&now)
    }

    pub(super) fn write(&self, e: &mut Enc) {
        self.put(e, 7 + usize::from(self.publisher.is_some()));
        e.uint(8).bytes(&self.signature);
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut f = Fields::new(r)?;
        f.req(1, version)?;
        let g = AdmissionGrant {
            topic: TopicId(f.req(2, Reader::bytes_fixed)?),
            epoch: Epoch(f.req(3, Reader::uint)?),
            admin: {
                f.req(4, |r| check_suite(r.text()?))?;
                f.req(5, Reader::bytes_fixed)?
            },
            validity: f.req(6, |r| {
                let mut f = Fields::new(r)?;
                let v = Validity {
                    not_before: f.req(1, Reader::uint)?,
                    not_after: f.req(2, Reader::uint)?,
                };
                f.end()?;
                Ok(v)
            })?,
            publisher: f.opt(7, Reader::bytes_fixed)?,
            signature: f.req(8, Reader::bytes_fixed)?,
        };
        f.end()?;
        g.check_fields()?;
        Ok(g)
    }

    /// Canonical bytes, for handing the grant to its publisher.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        self.write(&mut e);
        e.0
    }

    /// Decode [`Self::encode`] output. Does not check the signature.
    pub fn decode(bytes: &[u8], limits: Limits) -> Result<Self> {
        decode_all(bytes, limits, Self::read)
    }
}

/// A grant plus proof that the sender holds the key it names: the publisher key,
/// or the admin key when the grant names no publisher. The proof signs the
/// connection's [`Challenge`], so it cannot be replayed on another connection.
///
/// It is not bound to the transport: a malicious broker that a client connects
/// to can relay the challenge of another broker and obtain a session there. Such
/// a session can upload and pin, but every publication needs its own signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAuth {
    /// The admission grant.
    pub grant: AdmissionGrant,
    proof: [u8; SIGNATURE_LEN],
}

impl OpenAuth {
    fn prover(grant: &AdmissionGrant) -> &[u8; PUBLIC_KEY_LEN] {
        grant.publisher.as_ref().unwrap_or(&grant.admin)
    }

    fn signed_bytes(grant: &AdmissionGrant, challenge: &Challenge) -> Vec<u8> {
        let mut e = Enc::default();
        e.map(5).uint(1).uint(PROTOCOL_V0);
        e.uint(2).bytes(challenge.as_bytes());
        e.uint(3).bytes(grant.topic.as_bytes());
        e.uint(4).uint(grant.epoch.0);
        e.uint(5).bytes(Self::prover(grant));
        labelled(OPEN_LABEL, e)
    }

    /// Prove possession of `key` for this connection's challenge.
    pub fn sign(
        grant: AdmissionGrant,
        key: &SecretSigningKey,
        challenge: &Challenge,
    ) -> Result<Self> {
        if &key.public().to_bytes() != Self::prover(&grant) {
            return Err(Error::Separation("key is not the one the grant names"));
        }
        let proof = key.sign(&Self::signed_bytes(&grant, challenge));
        Ok(OpenAuth { grant, proof })
    }

    /// Check both signatures.
    pub fn verify(&self, challenge: &Challenge) -> Result<()> {
        self.grant.verify()?;
        let msg = Self::signed_bytes(&self.grant, challenge);
        check(Self::prover(&self.grant), &msg, &self.proof)
    }

    pub(super) fn write(&self, e: &mut Enc) {
        e.map(2).uint(1);
        self.grant.write(e);
        e.uint(2).bytes(&self.proof);
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut f = Fields::new(r)?;
        let a = OpenAuth {
            grant: f.req(1, AdmissionGrant::read)?,
            proof: f.req(2, Reader::bytes_fixed)?,
        };
        f.end()?;
        Ok(a)
    }
}

/// The announcement of an uploaded commit, signed by its publisher. The broker
/// fans it out unchanged, so subscribers can check it too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishEvent {
    /// Topic published to.
    pub topic: TopicId,
    /// Epoch of that topic.
    pub epoch: Epoch,
    /// SHA-256 of the encrypted root block.
    pub commit: CommitId,
    /// Id of that root block.
    pub root_block: BlockId,
    /// Publisher public key.
    pub publisher: [u8; PUBLIC_KEY_LEN],
    signature: [u8; SIGNATURE_LEN],
}

impl PublishEvent {
    /// Sign an announcement.
    pub fn sign(
        publisher: &SecretSigningKey,
        topic: TopicId,
        epoch: Epoch,
        commit: CommitId,
        root_block: BlockId,
    ) -> Self {
        let mut p = PublishEvent {
            topic,
            epoch,
            commit,
            root_block,
            publisher: publisher.public().to_bytes(),
            signature: [0; SIGNATURE_LEN],
        };
        p.signature = publisher.sign(&p.signed_bytes());
        p
    }

    fn put(&self, e: &mut Enc, entries: usize) {
        e.map(entries).uint(1).uint(PROTOCOL_V0);
        e.uint(2).bytes(self.topic.as_bytes());
        e.uint(3).uint(self.epoch.0);
        e.uint(4).bytes(self.commit.as_bytes());
        e.uint(5).bytes(self.root_block.as_bytes());
        e.uint(6).bytes(&self.publisher);
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut e = Enc::default();
        self.put(&mut e, 6);
        labelled(PUBLISH_LABEL, e)
    }

    /// Check the signature against the publisher key the event itself names.
    /// Whether that key may publish is decided from a grant.
    pub fn verify(&self) -> Result<()> {
        check(&self.publisher, &self.signed_bytes(), &self.signature)
    }

    pub(super) fn write(&self, e: &mut Enc) {
        self.put(e, 7);
        e.uint(7).bytes(&self.signature);
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut f = Fields::new(r)?;
        f.req(1, version)?;
        let p = PublishEvent {
            topic: TopicId(f.req(2, Reader::bytes_fixed)?),
            epoch: Epoch(f.req(3, Reader::uint)?),
            commit: CommitId(f.req(4, Reader::bytes_fixed)?),
            root_block: BlockId(f.req(5, Reader::bytes_fixed)?),
            publisher: f.req(6, Reader::bytes_fixed)?,
            signature: f.req(7, Reader::bytes_fixed)?,
        };
        f.end()?;
        Ok(p)
    }

    /// Canonical bytes, for a broker's own storage.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        self.write(&mut e);
        e.0
    }

    /// Decode [`Self::encode`] output. Does not check the signature.
    pub fn decode(bytes: &[u8], limits: Limits) -> Result<Self> {
        decode_all(bytes, limits, Self::read)
    }
}

/// The admin's instruction to a broker to retire a topic in favour of the topic
/// of a later epoch.
///
/// It accompanies an [`crate::epoch::EpochTransition`], which only members see.
/// It does not carry the new publisher set: each publisher of the new epoch
/// presents its own [`AdmissionGrant`]. The broker does not repeat the new topic
/// to the old topic's subscribers, who may include removed members.
///
/// The broker must know the old topic. If that expired, open it first with an
/// admin grant, or a removed publisher's old grant can bring it back. The broker
/// does not check that the transition commit was uploaded. That commit is sealed for
/// the new epoch and belongs in the new topic, where only members with the new
/// capability look for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpochAdvance {
    /// Topic being retired. It becomes read-only.
    pub old_topic: TopicId,
    /// Its epoch.
    pub old_epoch: Epoch,
    /// Topic of the new epoch.
    pub new_topic: TopicId,
    /// The new, strictly greater epoch.
    pub new_epoch: Epoch,
    /// The commit in the new topic that carries the epoch transition. Subscribers
    /// of the old topic are told its id, so that those who get the new capability
    /// can check that it is the one they find there.
    pub transition_commit: CommitId,
    /// Unpin the old topic, so that its blocks expire (`history-rekeyed`).
    /// Otherwise it stays pinned if it was (`forward-only`).
    pub release_old: bool,
    signature: [u8; SIGNATURE_LEN],
}

impl EpochAdvance {
    /// Sign an advance with the admin key pinned for the old topic.
    pub fn sign(
        admin: &SecretSigningKey,
        old: (TopicId, Epoch),
        new: (TopicId, Epoch),
        transition_commit: CommitId,
        release_old: bool,
    ) -> Result<Self> {
        let mut a = EpochAdvance {
            old_topic: old.0,
            old_epoch: old.1,
            new_topic: new.0,
            new_epoch: new.1,
            transition_commit,
            release_old,
            signature: [0; SIGNATURE_LEN],
        };
        a.check_fields()?;
        a.signature = admin.sign(&a.signed_bytes());
        Ok(a)
    }

    fn check_fields(&self) -> Result<()> {
        if self.new_epoch <= self.old_epoch {
            return Err(Error::Schema("epoch does not increase"));
        }
        if self.new_topic == self.old_topic {
            return Err(Error::Schema("new epoch must use a fresh topic"));
        }
        Ok(())
    }

    fn put(&self, e: &mut Enc, entries: usize) {
        e.map(entries).uint(1).uint(PROTOCOL_V0);
        e.uint(2).bytes(self.old_topic.as_bytes());
        e.uint(3).uint(self.old_epoch.0);
        e.uint(4).bytes(self.new_topic.as_bytes());
        e.uint(5).uint(self.new_epoch.0);
        e.uint(6).bytes(self.transition_commit.as_bytes());
        e.uint(7).uint(self.release_old.into());
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut e = Enc::default();
        self.put(&mut e, 7);
        labelled(ADVANCE_LABEL, e)
    }

    /// Check the signature against a trusted admin key.
    pub fn verify(&self, admin: &[u8; PUBLIC_KEY_LEN]) -> Result<()> {
        self.check_fields()?;
        check(admin, &self.signed_bytes(), &self.signature)
    }

    pub(super) fn write(&self, e: &mut Enc) {
        self.put(e, 8);
        e.uint(8).bytes(&self.signature);
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut f = Fields::new(r)?;
        f.req(1, version)?;
        let a = EpochAdvance {
            old_topic: TopicId(f.req(2, Reader::bytes_fixed)?),
            old_epoch: Epoch(f.req(3, Reader::uint)?),
            new_topic: TopicId(f.req(4, Reader::bytes_fixed)?),
            new_epoch: Epoch(f.req(5, Reader::uint)?),
            transition_commit: CommitId(f.req(6, Reader::bytes_fixed)?),
            release_old: f.req(7, boolean)?,
            signature: f.req(8, Reader::bytes_fixed)?,
        };
        f.end()?;
        a.check_fields()?;
        Ok(a)
    }

    /// Canonical bytes, for a broker's own storage.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        self.write(&mut e);
        e.0
    }

    /// Decode [`Self::encode`] output. Does not check the signature.
    pub fn decode(bytes: &[u8], limits: Limits) -> Result<Self> {
        decode_all(bytes, limits, Self::read)
    }
}

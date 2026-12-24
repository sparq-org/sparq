//! **Capabilities** (§4.2, §8.2): bearer secrets that encode *possession =
//! authority*. The profile keeps three authorities strictly separate, and this
//! module encodes that separation in the type + validation:
//!
//! * a **read** capability carries the read secret `K_read` of every branch it is
//!   scoped to (and permits intended decryption + topic subscription);
//! * a **publish** (write) capability additionally carries a publisher private
//!   key `sk_publish` (and registers `pk_publish` with the broker) — it does
//!   **not** carry admin authority;
//! * an **admin** capability carries a *distinct* `sk_admin` and never reuses
//!   `K_read` or `sk_publish`.
//!
//! A capability has a **canonical CBOR** representation (deterministic, so the
//! `cap_id` is stable) split into a **public grant** (no key material, and the
//! thing an admin signature authenticates; for members only, never for a broker,
//! see [`PublicGrant`]) and **secret
//! fields** (`K_read`, private keys) that MUST be recipient-wrapped
//! ([`crate::wrap`]) or moved out of band — never placed in RDF, logs, URLs, or
//! topic messages (§4.2). [`wrap_capability`] / [`unwrap_capability`] are the
//! typed form of that recipient-wrapped path, under a fixed domain-separation
//! AAD ([`CAPABILITY_WRAP_AAD`]).
//!
//! A grant is scoped to a **branch set** ([`ScopedBranch`]) — usually one
//! branch, since a read secret and a topic are per-branch — and [`delegate`]
//! may narrow that set along with the authority set, validity window, and epoch
//! ceiling (§4.2), never widen any of them. [`delegate_capability`] does the same
//! for a whole capability and leaves behind the secrets of what it dropped.
//!
//! The admin signature also covers *which* secrets go with a grant: the grant
//! carries a digest of each branch's read secret
//! ([`PublicGrant::read_secret_digests`]). There is no way to decode a
//! secret-bearing capability without naming the expected admin key, and
//! [`Capability::verify`] then ties every secret in it to that admin's signature.

use crate::cbor::{
    enc_array, enc_bytes, enc_map, enc_text, enc_uint, push_head, read_struct_map, Limits,
    Reader, MAJOR_ARRAY, MAJOR_BYTES, MAJOR_MAP, MAJOR_UINT, MAX_HEAD_LEN,
};
use crate::error::{Error, Result};
use crate::ids::{BranchId, CapId, Epoch, ReadSecretDigest, RepoId, Secret32, TopicId};
use crate::keyschedule::read_secret_digest;
use crate::sign::{PublicVerifyingKey, SecretSigningKey, PUBLIC_KEY_LEN, SIGNATURE_LEN};
use crate::suite::{check_suite, SUITE_V0};
use crate::wrap::{self, RecipientPublicKey, RecipientSecretKey, WrappedSecret};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// One of the three separated authorities (§4.2). The set carried by a
/// capability is canonicalized to this order (`read < publish < admin`) with no
/// duplicates, so its CBOR is deterministic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Authority {
    /// Decrypt branch blocks and subscribe to its topic.
    Read,
    /// Publish signed commits to the branch topic.
    Publish,
    /// Create/rotate branches, change the publisher set, sign epoch transitions.
    Admin,
}

impl Authority {
    fn as_str(self) -> &'static str {
        match self {
            Authority::Read => "read",
            Authority::Publish => "publish",
            Authority::Admin => "admin",
        }
    }
    fn from_token(s: &str) -> Result<Self> {
        match s {
            "read" => Ok(Authority::Read),
            "publish" => Ok(Authority::Publish),
            "admin" => Ok(Authority::Admin),
            _ => Err(Error::Schema("unknown authority token")),
        }
    }
}

/// Canonicalize an authority set: sorted, deduplicated.
fn canon_authorities(mut v: Vec<Authority>) -> Vec<Authority> {
    v.sort();
    v.dedup();
    v
}

/// Validity window (§8.2 field 7): unix-second bounds. `not_before <= not_after`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Validity {
    /// Not valid before this unix second.
    pub not_before: u64,
    /// Not valid after this unix second.
    pub not_after: u64,
}

/// One branch in a grant's **branch set** (§4.2), paired with the
/// epoch-specific [`TopicId`] that routes it. A topic is epoch-specific to *one*
/// branch (§4.1), so a branch is never in scope without the topic it is reached
/// by — carrying the pair keeps a multi-branch grant self-consistent instead of
/// naming branches it has no routing material for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopedBranch {
    /// The branch in scope.
    pub branch: BranchId,
    /// That branch's epoch-specific topic, for the grant's [`PublicGrant::epoch`].
    pub topic: TopicId,
}

/// Canonicalize a branch set: ascending by branch id, rejecting a degenerate
/// set. The result's first entry is the grant's *primary* branch (§8.2 fields
/// 3 + 5) and the rest go in the extra-branch field.
fn canon_scope(mut scope: Vec<ScopedBranch>) -> Result<Vec<ScopedBranch>> {
    if scope.is_empty() {
        return Err(Error::Schema("branch set must not be empty"));
    }
    scope.sort_by_key(|e| e.branch);
    check_scope(&scope)?;
    Ok(scope)
}

/// Fail-closed checks on an already-ordered branch set (primary entry first):
///
/// * **strictly ascending** branch ids — this both deduplicates and pins exactly
///   one byte encoding per logical branch set, which is what `cap_id` and the
///   admin signature rest on;
/// * **pairwise-distinct topics** — an epoch-specific topic identifies one
///   branch (§4.1), so two branches sharing one is a malformed grant rather than
///   a narrow one.
fn check_scope(scope: &[ScopedBranch]) -> Result<()> {
    if scope.windows(2).any(|w| w[1].branch <= w[0].branch) {
        return Err(Error::NonCanonical(
            "branch set not strictly ascending by branch id",
        ));
    }
    let mut topics: Vec<TopicId> = scope.iter().map(|e| e.topic).collect();
    topics.sort();
    if topics.windows(2).any(|w| w[0] == w[1]) {
        return Err(Error::Schema("two branches share one epoch-specific topic"));
    }
    Ok(())
}

/// The **public grant** — the exact bytes an admin signature authenticates.
/// Contains no secret key material, but it is for repository members only: it
/// names the stable [`RepoId`] and [`BranchId`], which a broker must not learn
/// (§5). Broker admission uses the topic-scoped
/// [`crate::broker_protocol::AdmissionGrant`] instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicGrant {
    /// Repository identifier (§8.2 field 2).
    pub repo: RepoId,
    /// **Primary** branch identifier (§8.2 field 3) — the lowest-ordered branch
    /// of the grant's branch set, and the branch [`Self::topic`] and a
    /// [`Capability::read_secret`] belong to. For a single-branch grant (the
    /// common case, and the only shape the profile's own §8.2 example shows)
    /// this is simply *the* branch.
    pub branch: BranchId,
    /// Epoch this grant is scoped to (§8.2 field 4).
    pub epoch: Epoch,
    /// Epoch-specific topic (§8.2 field 5) of [`Self::branch`].
    pub topic: TopicId,
    /// Authorities granted (§8.2 field 6), canonicalized.
    pub authority: Vec<Authority>,
    /// Validity window (§8.2 field 7).
    pub validity: Validity,
    /// Broker locators (§8.2 field 8).
    pub brokers: Vec<String>,
    /// Bound suite id (§8.2 field 9); MUST be the deployment's reviewed suite.
    pub suite: String,
    /// Random capability nonce (§8.2 field 13); makes the `cap_id` unlinkable to
    /// the grant's semantic fields.
    pub cap_nonce: [u8; 32],
    /// Publisher public key (profile field 15), present iff `publish` is granted.
    pub publisher_pub: Option<[u8; PUBLIC_KEY_LEN]>,
    /// Parent grant id for a delegated grant (profile field 16).
    pub parent_grant_id: Option<CapId>,
    /// Optional **maximum epoch** ceiling (profile field 17): the last epoch this
    /// grant may be exercised in. This is a *separate* bound from [`Self::epoch`]
    /// — `epoch` is the exact epoch (and epoch-specific [`Self::topic`]) the grant
    /// is scoped to, whereas `max_epoch` bounds how far a delegated chain may be
    /// carried forward. `None` means unbounded; when set it MUST be `>= epoch`.
    pub max_epoch: Option<Epoch>,
    /// The branch set's **additional** branches beyond [`Self::branch`] (profile
    /// field 18), each with its epoch-specific topic. Empty (and omitted from
    /// the wire) for a single-branch grant.
    ///
    /// This must already be **canonical**: strictly ascending by branch id and
    /// every entry greater than [`Self::branch`], with topics distinct across
    /// the whole set. Use [`Self::set_branch_scope`] to establish that (and
    /// [`Self::branch_scope`] to read the whole set back) rather than assigning
    /// here; a non-canonical set is rejected by [`Self::decode`].
    ///
    /// The set is an **authorization** constraint on the admin-signed grant, not
    /// a key: per §4.2 "cryptographic key possession remains necessary; the
    /// signed grant alone is not a decryption key". The matching read secrets
    /// travel only in the secret-bearing [`Capability`]
    /// ([`Capability::read_secret_for`]), never here.
    pub extra_branches: Vec<ScopedBranch>,
    /// Which read secret each branch has in [`Self::epoch`] (profile field 20):
    /// for a grant with `read` authority exactly one [`read_secret_digest`] per
    /// entry of [`Self::branch_scope`], in that order; otherwise empty, and
    /// omitted from the wire. The [`Capability`] constructors that take read
    /// secrets fill it in.
    pub read_secret_digests: Vec<ReadSecretDigest>,
    /// Admin signature over the canonical public grant (§8.2 field 14).
    pub admin_sig: Option<[u8; SIGNATURE_LEN]>,
}

// wire keys (§8.2)
const K_VERSION: u64 = 1;
const K_REPO: u64 = 2;
const K_BRANCH: u64 = 3;
const K_EPOCH: u64 = 4;
const K_TOPIC: u64 = 5;
const K_AUTHORITY: u64 = 6;
const K_VALIDITY: u64 = 7;
const K_BROKERS: u64 = 8;
const K_SUITE: u64 = 9;
const K_READ_SECRET: u64 = 10;
const K_PUBLISHER_SK: u64 = 11;
const K_ADMIN_SK: u64 = 12;
const K_CAP_NONCE: u64 = 13;
const K_ADMIN_SIG: u64 = 14;
const K_PUBLISHER_PK: u64 = 15;
const K_PARENT_GRANT: u64 = 16;
const K_MAX_EPOCH: u64 = 17;
const K_EXTRA_BRANCHES: u64 = 18;
const K_EXTRA_READ_SECRETS: u64 = 19;
const K_READ_SECRET_DIGESTS: u64 = 20;
const VERSION: u64 = 0;

// validity sub-map keys
const K_NB: u64 = 1;
const K_NA: u64 = 2;

// extra-branch entry sub-map keys
const K_SB_BRANCH: u64 = 1;
const K_SB_TOPIC: u64 = 2;

// extra-read-secret entry sub-map keys
const K_RS_BRANCH: u64 = 1;
const K_RS_SECRET: u64 = 2;

impl PublicGrant {
    /// The canonical public-grant fields **excluding** the admin signature
    /// (field 14). These are the exact bytes the admin signs and the `cap_id`
    /// hashes.
    fn signing_entries(&self) -> Vec<(u64, Vec<u8>)> {
        let mut e = vec![
            (K_VERSION, enc_uint(VERSION)),
            (K_REPO, enc_bytes(self.repo.as_bytes())),
            (K_BRANCH, enc_bytes(self.branch.as_bytes())),
            (K_EPOCH, enc_uint(self.epoch.0)),
            (K_TOPIC, enc_bytes(self.topic.as_bytes())),
            (
                K_AUTHORITY,
                enc_array(
                    &canon_authorities(self.authority.clone())
                        .iter()
                        .map(|a| enc_text(a.as_str()))
                        .collect::<Vec<_>>(),
                ),
            ),
            (
                K_VALIDITY,
                enc_map(vec![
                    (K_NB, enc_uint(self.validity.not_before)),
                    (K_NA, enc_uint(self.validity.not_after)),
                ]),
            ),
            (
                K_BROKERS,
                enc_array(&self.brokers.iter().map(|b| enc_text(b)).collect::<Vec<_>>()),
            ),
            (K_SUITE, enc_text(&self.suite)),
            (K_CAP_NONCE, enc_bytes(&self.cap_nonce)),
        ];
        if let Some(pk) = &self.publisher_pub {
            e.push((K_PUBLISHER_PK, enc_bytes(pk)));
        }
        if let Some(p) = &self.parent_grant_id {
            e.push((K_PARENT_GRANT, enc_bytes(p.as_bytes())));
        }
        if let Some(m) = &self.max_epoch {
            e.push((K_MAX_EPOCH, enc_uint(m.0)));
        }
        // Omitted entirely when the branch set is just the primary branch.
        // Unlike the authority array this is emitted
        // verbatim rather than re-canonicalized: an authority token is an atom,
        // so sorting/deduplicating it preserves meaning, whereas each branch
        // entry binds a topic — silently reordering or dropping one would
        // silently change which topic the grant binds to which branch. A
        // non-canonical set is therefore validated (and rejected) on decode,
        // never rewritten here.
        if !self.extra_branches.is_empty() {
            e.push((
                K_EXTRA_BRANCHES,
                enc_array(
                    &self
                        .extra_branches
                        .iter()
                        .map(|s| {
                            enc_map(vec![
                                (K_SB_BRANCH, enc_bytes(s.branch.as_bytes())),
                                (K_SB_TOPIC, enc_bytes(s.topic.as_bytes())),
                            ])
                        })
                        .collect::<Vec<_>>(),
                ),
            ));
        }
        if !self.read_secret_digests.is_empty() {
            let digests = self.read_secret_digests.iter().map(|d| enc_bytes(d.as_bytes()));
            e.push((K_READ_SECRET_DIGESTS, enc_array(&digests.collect::<Vec<_>>())));
        }
        e
    }

    /// The grant's whole **branch set** (§4.2) in canonical order: the primary
    /// branch entry ([`Self::branch`] + [`Self::topic`]) followed by
    /// [`Self::extra_branches`]. A single-branch grant yields one entry.
    pub fn branch_scope(&self) -> Vec<ScopedBranch> {
        let mut v = Vec::with_capacity(1 + self.extra_branches.len());
        v.push(ScopedBranch { branch: self.branch, topic: self.topic });
        v.extend_from_slice(&self.extra_branches);
        v
    }

    /// Whether `branch` is in this grant's branch set — the membership test an
    /// authorization check makes before honouring the grant for a branch.
    pub fn covers_branch(&self, branch: &BranchId) -> bool {
        self.branch == *branch || self.extra_branches.iter().any(|e| e.branch == *branch)
    }

    /// Replace the grant's branch set with `scope`, canonicalizing it: the
    /// lowest-ordered entry becomes the primary branch/topic and the rest become
    /// [`Self::extra_branches`] in ascending order.
    ///
    /// Fails closed on an empty set, a repeated branch, or two branches sharing
    /// one epoch-specific topic. The grant's admin signature (if any) is **not**
    /// refreshed — re-[`sign`](Self::sign) after changing the scope. The
    /// [read-secret digests](Self::read_secret_digests) go by position in the old
    /// scope, so they are cleared.
    pub fn set_branch_scope(&mut self, scope: Vec<ScopedBranch>) -> Result<()> {
        let canon = canon_scope(scope)?;
        let Some((primary, rest)) = canon.split_first() else {
            return Err(Error::Schema("branch set must not be empty"));
        };
        self.branch = primary.branch;
        self.topic = primary.topic;
        self.extra_branches = rest.to_vec();
        self.read_secret_digests.clear();
        Ok(())
    }

    /// The exact bytes the admin signs / the `cap_id` hashes.
    pub fn signing_bytes(&self) -> Vec<u8> {
        enc_map(self.signing_entries())
    }

    /// Local lookup handle `cap_id = SHA-256(canonical public grant)` (§4.2). The
    /// secret-bearing serialization is never used as an identifier.
    pub fn cap_id(&self) -> CapId {
        let mut h = Sha256::new();
        h.update(self.signing_bytes());
        CapId::from_bytes(h.finalize().into())
    }

    /// Canonical CBOR of the public grant, including the admin signature when set.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = self.signing_entries();
        if let Some(sig) = &self.admin_sig {
            e.push((K_ADMIN_SIG, enc_bytes(sig)));
        }
        enc_map(e)
    }

    /// Sign this grant with an admin key, setting `admin_sig`.
    pub fn sign(&mut self, admin: &SecretSigningKey) {
        let sig = admin.sign(&self.signing_bytes());
        self.admin_sig = Some(sig);
    }

    /// Verify the admin signature against a trusted admin public key.
    pub fn verify(&self, admin_pub: &PublicVerifyingKey) -> Result<()> {
        let sig = self.admin_sig.ok_or(Error::Schema("missing admin signature"))?;
        admin_pub.verify(&self.signing_bytes(), &sig)
    }

    /// Exercise-time epoch check: is this grant usable in epoch `current`?
    ///
    /// The grant authorizes the inclusive range `epoch ..= max_epoch` (with no
    /// upper bound when [`Self::max_epoch`] is `None`). Returns
    /// [`Error::EpochOutOfRange`] when `current` precedes the epoch the grant
    /// is scoped to or exceeds its ceiling.
    ///
    /// This is the single canonical enforcement point for the ceiling: the
    /// capability/envelope layer never learns a "current epoch" on its own, so
    /// nothing else in this crate rejects an over-ceiling grant. The caller that
    /// admits the grant (a broker/sync tier) must call this alongside
    /// [`Self::verify`]; a verified signature does **not** imply an in-range
    /// epoch.
    pub fn check_epoch(&self, current: Epoch) -> Result<()> {
        if current.0 < self.epoch.0 {
            return Err(Error::EpochOutOfRange("current epoch precedes the grant epoch"));
        }
        if self.max_epoch.is_some_and(|m| current.0 > m.0) {
            return Err(Error::EpochOutOfRange("current epoch exceeds max_epoch"));
        }
        Ok(())
    }

    /// Decode + validate a public grant (fail-closed). Rejects an unknown suite,
    /// any secret field (10/11/12/19 are not permitted in a public grant), unknown
    /// mandatory fields, non-canonical CBOR, and an inconsistent authority set.
    pub fn decode(bytes: &[u8], limits: Limits) -> Result<Self> {
        let mut r = Reader::new(bytes, limits);
        let g = Self::decode_from(&mut r, false)?;
        r.finish()?;
        Ok(g)
    }

    /// Decode the public fields from an in-progress reader. `allow_secret`
    /// controls whether secret keys (10/11/12/19) are tolerated (they are consumed
    /// by [`Capability::decode`], never here).
    fn decode_from(r: &mut Reader<'_>, allow_secret: bool) -> Result<Self> {
        let mut version = None;
        let mut repo = None;
        let mut branch = None;
        let mut epoch = None;
        let mut topic = None;
        let mut authority: Option<Vec<Authority>> = None;
        let mut validity = None;
        let mut brokers: Option<Vec<String>> = None;
        let mut suite: Option<String> = None;
        let mut cap_nonce = None;
        let mut publisher_pub = None;
        let mut parent = None;
        let mut max_epoch = None;
        let mut extra_branches: Option<Vec<ScopedBranch>> = None;
        let mut read_secret_digests = Vec::new();
        let mut admin_sig = None;

        read_struct_map(r, |r, key| match key {
            K_VERSION => {
                version = Some(r.uint()?);
                Ok(true)
            }
            K_REPO => {
                repo = Some(RepoId::from_bytes(r.bytes_fixed::<32>()?));
                Ok(true)
            }
            K_BRANCH => {
                branch = Some(BranchId::from_bytes(r.bytes_fixed::<32>()?));
                Ok(true)
            }
            K_EPOCH => {
                epoch = Some(Epoch(r.uint()?));
                Ok(true)
            }
            K_TOPIC => {
                topic = Some(TopicId::from_bytes(r.bytes_fixed::<32>()?));
                Ok(true)
            }
            K_AUTHORITY => {
                let n = r.array_header()?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(Authority::from_token(r.text()?)?);
                }
                authority = Some(v);
                Ok(true)
            }
            K_VALIDITY => {
                let mut nb = None;
                let mut na = None;
                read_struct_map(r, |r, k| match k {
                    K_NB => {
                        nb = Some(r.uint()?);
                        Ok(true)
                    }
                    K_NA => {
                        na = Some(r.uint()?);
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
                validity = Some(Validity {
                    not_before: nb.ok_or(Error::Schema("missing not_before"))?,
                    not_after: na.ok_or(Error::Schema("missing not_after"))?,
                });
                Ok(true)
            }
            K_BROKERS => {
                let n = r.array_header()?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(r.text()?.to_owned());
                }
                brokers = Some(v);
                Ok(true)
            }
            K_SUITE => {
                suite = Some(r.text()?.to_owned());
                Ok(true)
            }
            K_CAP_NONCE => {
                cap_nonce = Some(r.bytes_fixed::<32>()?);
                Ok(true)
            }
            K_PUBLISHER_PK => {
                publisher_pub = Some(r.bytes_fixed::<PUBLIC_KEY_LEN>()?);
                Ok(true)
            }
            K_PARENT_GRANT => {
                parent = Some(CapId::from_bytes(r.bytes_fixed::<32>()?));
                Ok(true)
            }
            K_MAX_EPOCH => {
                max_epoch = Some(Epoch(r.uint()?));
                Ok(true)
            }
            K_EXTRA_BRANCHES => {
                let n = r.array_header()?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    let mut b = None;
                    let mut t = None;
                    read_struct_map(r, |r, k| match k {
                        K_SB_BRANCH => {
                            b = Some(BranchId::from_bytes(r.bytes_fixed::<32>()?));
                            Ok(true)
                        }
                        K_SB_TOPIC => {
                            t = Some(TopicId::from_bytes(r.bytes_fixed::<32>()?));
                            Ok(true)
                        }
                        _ => Ok(false),
                    })?;
                    v.push(ScopedBranch {
                        branch: b.ok_or(Error::Schema("missing branch in branch-set entry"))?,
                        topic: t.ok_or(Error::Schema("missing topic in branch-set entry"))?,
                    });
                }
                extra_branches = Some(v);
                Ok(true)
            }
            K_READ_SECRET_DIGESTS => {
                let n = r.array_header()?;
                if n == 0 {
                    return Err(Error::NonCanonical("empty digest array; omit the field instead"));
                }
                read_secret_digests = Vec::with_capacity(n);
                for _ in 0..n {
                    read_secret_digests.push(ReadSecretDigest(r.bytes_fixed::<32>()?));
                }
                Ok(true)
            }
            K_ADMIN_SIG => {
                admin_sig = Some(r.bytes_fixed::<SIGNATURE_LEN>()?);
                Ok(true)
            }
            // Secret keys: consumed by Capability::decode, never valid in a
            // standalone public grant.
            K_READ_SECRET | K_PUBLISHER_SK | K_ADMIN_SK | K_EXTRA_READ_SECRETS
                if allow_secret =>
            {
                // Let the caller re-read; signal "recognized but skip here".
                r.skip_value()?;
                Ok(true)
            }
            _ => Ok(false),
        })?;

        if version != Some(VERSION) {
            return Err(Error::Schema("capability version"));
        }
        // The wire authority array must ALREADY be canonical (sorted, deduplicated):
        // normalizing here would accept multiple byte encodings of one logical
        // grant, breaking the bytes-level contract behind cap_id / admin_sig.
        // This is a *bytes-level* check, so it stays here rather than in
        // `validate_structure`: an in-memory array is re-canonicalized by
        // `signing_entries`, so only the wire form can be non-canonical.
        let authority = authority.ok_or(Error::Schema("missing authority"))?;
        if authority != canon_authorities(authority.clone()) {
            return Err(Error::NonCanonical("authority array not sorted/deduplicated"));
        }
        // Likewise bytes-level: an ABSENT field 18 is the single-branch form, so
        // an empty array would be a second encoding of one logical grant —
        // reject it rather than normalize, or `cap_id` stops being a function of
        // the grant. (An in-memory empty `extra_branches` IS the single-branch
        // form and is omitted by `signing_entries`.)
        let extra_branches = match extra_branches {
            Some(v) if v.is_empty() => {
                return Err(Error::NonCanonical(
                    "empty extra-branch array; omit the field for a single-branch grant",
                ))
            }
            Some(v) => v,
            None => Vec::new(),
        };
        let g = PublicGrant {
            repo: repo.ok_or(Error::Schema("missing repo"))?,
            branch: branch.ok_or(Error::Schema("missing branch"))?,
            epoch: epoch.ok_or(Error::Schema("missing epoch"))?,
            topic: topic.ok_or(Error::Schema("missing topic"))?,
            authority,
            validity: validity.ok_or(Error::Schema("missing validity"))?,
            brokers: brokers.ok_or(Error::Schema("missing brokers"))?,
            suite: suite.ok_or(Error::Schema("missing suite"))?,
            cap_nonce: cap_nonce.ok_or(Error::Schema("missing cap_nonce"))?,
            publisher_pub,
            parent_grant_id: parent,
            max_epoch,
            extra_branches,
            read_secret_digests,
            admin_sig,
        };
        g.validate_structure()?;
        Ok(g)
    }

    /// The structural invariants of a well-formed grant, checked on the
    /// **in-memory** value rather than on its wire bytes.
    ///
    /// This is the shared routine behind both directions: [`Self::decode_from`]
    /// runs it on every decoded grant, and [`wrap_capability`] runs it on a
    /// caller-constructed one, so a grant that a caller assembled field-by-field
    /// (every [`PublicGrant`] field is public) cannot be wrapped into bytes that
    /// its intended recipient would then be forced to reject.
    ///
    /// The two *bytes-level* canonicality rules — a sorted/deduplicated wire
    /// authority array and an omitted-not-empty extra-branch or digest field — are
    /// deliberately NOT here: `signing_entries` establishes both when it
    /// encodes, so they can only be violated by a wire encoding, and
    /// [`Self::decode_from`] checks them directly.
    pub(crate) fn validate_structure(&self) -> Result<()> {
        check_suite(&self.suite)?;
        if self.validity.not_before > self.validity.not_after {
            return Err(Error::Schema("validity not_before > not_after"));
        }
        // The publisher public key is present iff publish is granted: a grant
        // without publish authority must not carry (and have authenticated) an
        // unrelated publisher key.
        if self.authority.contains(&Authority::Publish) != self.publisher_pub.is_some() {
            return Err(Error::Separation("publisher key presence must match publish authority"));
        }
        // The ceiling is a forward bound on the grant's own scope: a grant whose
        // max_epoch precedes the epoch it is scoped to could never be exercised,
        // so it is a malformed grant rather than a maximally-narrow one.
        if self.max_epoch.is_some_and(|m| m.0 < self.epoch.0) {
            return Err(Error::Schema("max_epoch precedes the grant epoch"));
        }
        // Validated over the WHOLE set (primary entry first), so this also pins
        // the primary branch as the lowest-ordered one: the same branch set can
        // therefore only be encoded one way.
        if !self.extra_branches.is_empty() {
            check_scope(&self.branch_scope())?;
        }
        // A grant with read authority names the secret of every branch,
        // and one without names none.
        let read = self.authority.contains(&Authority::Read);
        let named = if read { 1 + self.extra_branches.len() } else { 0 };
        if self.read_secret_digests.len() != named {
            return Err(Error::Separation(
                "read-secret digests must match read authority and branch set",
            ));
        }
        Ok(())
    }
}

/// Constraints a delegated grant may narrow (never widen) relative to its parent
/// (§4.2): the **branch set**, the authority set, the validity window, and an
/// optional maximum epoch may only shrink.
#[derive(Debug, Clone)]
pub struct Delegation {
    /// Branches the child may act on — MUST be a non-empty **subset** of the
    /// parent's branch set. `None` inherits the parent's set unchanged, so a
    /// delegation can never reach a branch the parent was not already scoped to.
    /// Each retained branch keeps the parent's epoch-specific topic for it; a
    /// delegation never invents routing material.
    pub branches: Option<Vec<BranchId>>,
    /// Authorities the child may exercise — MUST be a subset of the parent's.
    pub authority: Vec<Authority>,
    /// Child validity window — MUST be within the parent's.
    pub validity: Validity,
    /// Optional maximum epoch the child may be exercised in — MUST NOT exceed a
    /// ceiling the parent is already under, and MUST NOT precede the epoch the
    /// grant is scoped to. Leaving it `None` inherits the parent's ceiling. This
    /// narrows the grant's *forward* extent; it never rewrites the exact epoch
    /// (and epoch-specific topic) the child inherits from its parent.
    pub max_epoch: Option<u64>,
}

/// The read secret of one branch, for the grant's [`PublicGrant::epoch`]. Its
/// [`Debug`](core::fmt::Debug) prints the public branch id and redacts the
/// secret; the secret zeroizes on drop.
#[derive(Debug, Clone)]
pub struct BranchReadSecret {
    /// The branch this secret decrypts.
    pub branch: BranchId,
    /// That branch's `K_read`.
    pub secret: Secret32,
}

/// Pick the read secret of every branch in `scope`, in `scope` order: the
/// primary branch's secret, and the rest for `Capability::extra_read_secrets`.
/// Secrets are cloned into a buffer of the exact final size, so none is moved
/// out of (and left behind in) an allocation that does not zeroize it.
fn select_read_secrets<'a>(
    scope: &[ScopedBranch],
    lookup: impl Fn(&BranchId) -> Option<&'a Secret32>,
) -> Result<(Secret32, Vec<BranchReadSecret>)> {
    let get = |b: &BranchId| {
        lookup(b).cloned().ok_or(Error::Separation("branch in scope has no read secret"))
    };
    let Some((primary, rest)) = scope.split_first() else {
        return Err(Error::Schema("branch set must not be empty"));
    };
    let mut extra = Vec::with_capacity(rest.len());
    for e in rest {
        extra.push(BranchReadSecret { branch: e.branch, secret: get(&e.branch)? });
    }
    Ok((get(&primary.branch)?, extra))
}

/// A full capability, optionally bearing secrets. The secret fields never appear
/// in the public grant; serialize them only via [`Capability::encode_secret`]
/// for recipient-wrapped / out-of-band transfer — or, for the recipient-wrapped
/// case, prefer [`wrap_capability`] / [`unwrap_capability`], which do that under a
/// fixed domain-separation AAD without exposing the plaintext to the caller.
///
/// The secret fields are private: [`Self::read_secret_for`] hands out a read secret
/// only for the epoch it belongs to, and [`Self::publisher_key`] and
/// [`Self::admin_key`] return the signing keys.
///
/// Its [`Debug`](core::fmt::Debug) is hand-written and redacts every secret
/// field — see the impl below.
pub struct Capability {
    /// The public, signable grant.
    pub grant: PublicGrant,
    /// Read secret `K_read` of the grant's primary branch (§8.2 field 10) —
    /// present for a read+ capability.
    read_secret: Option<Secret32>,
    /// Read secrets of the grant's additional branches (§8.2 field 19): for a
    /// read+ capability exactly one per [`PublicGrant::extra_branches`] entry, in
    /// the same (ascending) order; otherwise empty, and omitted from the wire.
    /// [`Self::new_read_set`] / [`Self::new_write_set`] establish the
    /// order and [`Self::read_secret_for`] looks a secret up by branch.
    extra_read_secrets: Vec<BranchReadSecret>,
    /// Publisher private key seed (§8.2 field 11) — present for a write capability.
    publisher_sk: Option<[u8; 32]>,
    /// Admin private key seed (§8.2 field 12) — present for an admin capability.
    admin_sk: Option<[u8; 32]>,
}

/// Debug stand-in for a secret field: prints `REDACTED` where the bytes would
/// go, so an `Option<[u8; 32]>` seed renders as `Some(REDACTED)` / `None`.
struct Redacted;

impl core::fmt::Debug for Redacted {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("REDACTED")
    }
}

/// Hand-written so `{:?}` NEVER prints private key material (§4.2: secret fields
/// must not reach logs). `read_secret` is a [`Secret32`] and redacts through its
/// own `Debug`, but `publisher_sk` / `admin_sk` are bare `[u8; 32]` seeds that a
/// derived `Debug` would print verbatim. Only their *presence* is shown, which
/// [`Capability::validate`] already ties one-to-one to the public grant's
/// authority set.
impl core::fmt::Debug for Capability {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Capability")
            .field("grant", &self.grant)
            .field("read_secret", &self.read_secret)
            .field("extra_read_secrets", &self.extra_read_secrets)
            .field("publisher_sk", &self.publisher_sk.as_ref().map(|_| Redacted))
            .field("admin_sk", &self.admin_sk.as_ref().map(|_| Redacted))
            .finish()
    }
}

impl Capability {
    /// Validate the read/publish/admin **separation** invariants (§4.2, §8.2):
    /// * a publisher private key and an admin private key are never combined;
    /// * `publish` authority ⟺ a publisher key pair is present, and the secret
    ///   key actually derives the grant's `publisher_pub` (so the key the
    ///   bearer signs with is the key the admin-signed grant / broker
    ///   registration binds);
    /// * `admin` authority ⟺ an admin private key is present;
    /// * every read secret is the one the grant names for its branch and epoch
    ///   ([`PublicGrant::read_secret_digests`]);
    /// * `read` authority ⟺ a read secret is present for **exactly every**
    ///   branch in the grant's branch set, with no two branches sharing one (a
    ///   shared secret would let a delegate that was narrowed to one of the
    ///   branches keep reading the other).
    ///
    /// This does not look at the grant's signature; [`Self::verify`] does.
    pub fn validate(&self) -> Result<()> {
        if self.publisher_sk.is_some() && self.admin_sk.is_some() {
            return Err(Error::Separation(
                "publisher and admin private keys must not be combined",
            ));
        }
        let auth = &self.grant.authority;
        if auth.contains(&Authority::Read) != self.read_secret.is_some() {
            return Err(Error::Separation("read authority <-> read secret mismatch"));
        }
        if self.read_secret.is_some() {
            let granted = self.grant.extra_branches.iter().map(|e| e.branch);
            if !granted.eq(self.extra_read_secrets.iter().map(|s| s.branch)) {
                return Err(Error::Separation(
                    "read secrets do not match the granted branch set",
                ));
            }
        } else if !self.extra_read_secrets.is_empty() {
            return Err(Error::Separation("read secret without read authority"));
        }
        // Compared through their digests: no secret-dependent comparison, and no
        // copy of a secret in a buffer that does not zeroize.
        let mut seen = BTreeSet::new();
        let extra = self.extra_read_secrets.iter().map(|s| &s.secret);
        if !self.read_secret.iter().chain(extra).all(|s| seen.insert(Sha256::digest(s.expose()))) {
            return Err(Error::Separation("two branches share one read secret"));
        }
        let scope = self.grant.branch_scope();
        let held: Vec<ReadSecretDigest> = scope
            .iter()
            .filter_map(|e| Some((e.branch, self.read_secret_for(&e.branch, self.grant.epoch)?)))
            .map(|(b, k)| read_secret_digest(k, &self.grant.repo, &b, self.grant.epoch))
            .collect();
        if held != self.grant.read_secret_digests {
            return Err(Error::Integrity("read secrets are not the ones the grant names"));
        }
        // Check the secret and public halves independently, so a non-publish
        // capability carrying only one of them (e.g. a stray publisher_pub) is
        // still rejected.
        let publish = auth.contains(&Authority::Publish);
        if publish != self.publisher_sk.is_some() {
            return Err(Error::Separation("publish authority <-> publisher secret mismatch"));
        }
        if publish != self.grant.publisher_pub.is_some() {
            return Err(Error::Separation("publish authority <-> publisher_pub mismatch"));
        }
        if let (Some(sk), Some(pk)) = (&self.publisher_sk, &self.grant.publisher_pub) {
            let derived = SecretSigningKey::from_seed(*sk).public().to_bytes();
            if !bool::from(derived.as_slice().ct_eq(pk.as_slice())) {
                return Err(Error::Separation(
                    "publisher secret does not derive the granted publisher_pub",
                ));
            }
        }
        if auth.contains(&Authority::Admin) != self.admin_sk.is_some() {
            return Err(Error::Separation("admin authority <-> admin key mismatch"));
        }
        Ok(())
    }

    /// The check a recipient makes before using a capability: it is well formed
    /// ([`Self::validate`] and the grant's own structure), the grant is signed by
    /// `admin`, and **every** secret in it is one that signature covers — each read
    /// secret through its digest, the publisher key through its public key, and an
    /// admin key by being `admin`'s own.
    ///
    /// [`Self::decode_secret`] and [`unwrap_capability`] always make it. `admin`
    /// must come from somewhere other than the capability. Still up to the caller:
    /// that the grant is for the repository it expects, that the current time is in
    /// [`PublicGrant::validity`], and [`PublicGrant::check_epoch`]. The read secrets
    /// are for [`PublicGrant::epoch`] only, whatever epochs the grant may be
    /// exercised in ([`Self::read_secret_for`]).
    pub fn verify(&self, admin: &PublicVerifyingKey) -> Result<()> {
        self.grant.validate_structure()?;
        self.validate()?;
        self.grant.verify(admin)?;
        if self.admin_key().is_some_and(|k| k.public() != *admin) {
            return Err(Error::Separation("admin key is not the one that signed the grant"));
        }
        Ok(())
    }

    /// Build a **read** capability (authority = {read}) for a single-branch
    /// grant, carrying only that branch's `K_read`. A grant with more than one
    /// branch in scope needs [`Self::new_read_set`] and fails here.
    pub fn new_read(grant_base: PublicGrant, read_secret: Secret32) -> Result<Self> {
        let branch = grant_base.branch;
        Self::new_read_set(grant_base, vec![BranchReadSecret { branch, secret: read_secret }])
    }

    /// Build a **read** capability carrying the `K_read` of every branch in the
    /// grant's branch set. `read_secrets` may be in any order but must name
    /// exactly the branches in scope, once each, with pairwise-distinct secrets.
    /// Their digests go into the grant, which has to be
    /// [signed](PublicGrant::sign) after this.
    pub fn new_read_set(
        grant_base: PublicGrant,
        read_secrets: Vec<BranchReadSecret>,
    ) -> Result<Self> {
        Self::with_read_secrets(grant_base, read_secrets, None)
    }

    /// Build a **write** (read+publish) capability for a single-branch grant,
    /// carrying `K_read` and a publisher key pair. Not admin. A grant with more
    /// than one branch in scope needs [`Self::new_write_set`] and fails here.
    pub fn new_write(
        grant_base: PublicGrant,
        read_secret: Secret32,
        publisher: &SecretSigningKey,
    ) -> Result<Self> {
        let branch = grant_base.branch;
        let secrets = vec![BranchReadSecret { branch, secret: read_secret }];
        Self::new_write_set(grant_base, secrets, publisher)
    }

    /// Build a **write** (read+publish) capability carrying the `K_read` of every
    /// branch in the grant's branch set (see [`Self::new_read_set`]) and a
    /// publisher key pair. Not admin.
    pub fn new_write_set(
        grant_base: PublicGrant,
        read_secrets: Vec<BranchReadSecret>,
        publisher: &SecretSigningKey,
    ) -> Result<Self> {
        Self::with_read_secrets(grant_base, read_secrets, Some(publisher))
    }

    fn with_read_secrets(
        mut grant: PublicGrant,
        read_secrets: Vec<BranchReadSecret>,
        publisher: Option<&SecretSigningKey>,
    ) -> Result<Self> {
        let scope = grant.branch_scope();
        // With a duplicate-free scope, equal counts and a secret found for every
        // branch leave no room for a repeated or out-of-scope entry.
        check_scope(&scope)?;
        if read_secrets.len() != scope.len() {
            return Err(Error::Separation("read secrets do not match the granted branch set"));
        }
        let (primary, extra) = select_read_secrets(&scope, |b| {
            read_secrets.iter().find(|s| s.branch == *b).map(|s| &s.secret)
        })?;
        grant.authority = vec![Authority::Read];
        if publisher.is_some() {
            grant.authority.push(Authority::Publish);
        }
        grant.publisher_pub = publisher.map(|p| p.public().to_bytes());
        let mut digests = vec![read_secret_digest(&primary, &grant.repo, &grant.branch, grant.epoch)];
        for s in &extra {
            digests.push(read_secret_digest(&s.secret, &grant.repo, &s.branch, grant.epoch));
        }
        grant.read_secret_digests = digests;
        let cap = Capability {
            grant,
            read_secret: Some(primary),
            extra_read_secrets: extra,
            publisher_sk: publisher.map(SecretSigningKey::to_seed),
            admin_sk: None,
        };
        cap.validate()?;
        Ok(cap)
    }

    /// The `K_read` this capability bears for `branch` in `epoch`, or `None` if the
    /// branch is not in scope, the capability has no read authority, or `epoch` is
    /// not the grant's own [`PublicGrant::epoch`].
    ///
    /// A grant may be exercised in later epochs ([`PublicGrant::check_epoch`]), but
    /// its read secrets are for that one epoch. The secret of a later one arrives
    /// separately and is checked with
    /// [`EpochTransition::verify_read_secret`](crate::epoch::EpochTransition::verify_read_secret).
    pub fn read_secret_for(&self, branch: &BranchId, epoch: Epoch) -> Option<&Secret32> {
        if epoch != self.grant.epoch {
            return None;
        }
        if *branch == self.grant.branch {
            return self.read_secret.as_ref();
        }
        self.extra_read_secrets.iter().find(|s| s.branch == *branch).map(|s| &s.secret)
    }

    /// Build an **admin** capability, carrying a distinct `sk_admin`. It carries
    /// `admin` authority and MUST NOT reuse `K_read` or `sk_publish`.
    pub fn new_admin(grant_base: PublicGrant, admin: &SecretSigningKey) -> Result<Self> {
        let mut grant = grant_base;
        grant.authority = vec![Authority::Admin];
        grant.publisher_pub = None;
        grant.read_secret_digests = Vec::new();
        let cap = Capability {
            grant,
            read_secret: None,
            extra_read_secrets: Vec::new(),
            publisher_sk: None,
            admin_sk: Some(admin.to_seed()),
        };
        cap.validate()?;
        Ok(cap)
    }

    /// Canonical CBOR including secret fields, for recipient-wrapped / out-of-band
    /// transfer ONLY. The result is a bearer secret; wrap it ([`crate::wrap`])
    /// before it leaves protected local storage.
    ///
    /// Returned as a [`Zeroizing`] buffer that erases itself on drop. The secret
    /// fields are written straight into that one buffer, which is reserved up
    /// front so it never reallocates: no intermediate CBOR fragment or freed
    /// allocation ever holds `K_read` or a private-key seed. (The public grant
    /// fields are still built as ordinary fragments; they carry no secret.)
    pub fn encode_secret(&self) -> Zeroizing<Vec<u8>> {
        // A map value is either an already-encoded public fragment, or a raw
        // 32-byte secret / the per-branch secrets, encoded below directly into
        // `out`.
        enum Value<'a> {
            Public(Vec<u8>),
            Secret(&'a [u8; 32]),
            BranchSecrets(&'a [BranchReadSecret]),
        }
        fn push_bytes32(out: &mut Vec<u8>, b: &[u8; 32]) {
            push_head(out, MAJOR_BYTES, b.len() as u64);
            out.extend_from_slice(b);
        }
        let mut entries: Vec<(u64, Value<'_>)> = self
            .grant
            .signing_entries()
            .into_iter()
            .map(|(k, v)| (k, Value::Public(v)))
            .collect();
        if let Some(sig) = &self.grant.admin_sig {
            entries.push((K_ADMIN_SIG, Value::Public(enc_bytes(sig))));
        }
        if let Some(rs) = &self.read_secret {
            entries.push((K_READ_SECRET, Value::Secret(rs.expose())));
        }
        if let Some(sk) = &self.publisher_sk {
            entries.push((K_PUBLISHER_SK, Value::Secret(sk)));
        }
        if let Some(sk) = &self.admin_sk {
            entries.push((K_ADMIN_SK, Value::Secret(sk)));
        }
        if !self.extra_read_secrets.is_empty() {
            entries.push((K_EXTRA_READ_SECRETS, Value::BranchSecrets(&self.extra_read_secrets)));
        }
        // Canonical map order: unsigned-int keys ascending (as `enc_map`).
        entries.sort_by_key(|(k, _)| *k);
        debug_assert!(entries.windows(2).all(|w| w[0].0 < w[1].0), "duplicate map key");

        let capacity = MAX_HEAD_LEN
            + entries
                .iter()
                .map(|(_, v)| {
                    MAX_HEAD_LEN
                        + match v {
                            Value::Public(b) => b.len(),
                            Value::Secret(s) => MAX_HEAD_LEN + s.len(),
                            // Array head, then per entry: a map head, two key
                            // heads and two 32-byte strings.
                            Value::BranchSecrets(v) => {
                                MAX_HEAD_LEN + v.len() * (5 * MAX_HEAD_LEN + 2 * 32)
                            }
                        }
                })
                .sum::<usize>();
        let mut out = Zeroizing::new(Vec::with_capacity(capacity));
        let reserved = out.capacity();
        push_head(&mut out, MAJOR_MAP, entries.len() as u64);
        for (k, v) in &entries {
            push_head(&mut out, MAJOR_UINT, *k);
            match v {
                Value::Public(b) => out.extend_from_slice(b),
                Value::Secret(s) => push_bytes32(&mut out, s),
                Value::BranchSecrets(v) => {
                    push_head(&mut out, MAJOR_ARRAY, v.len() as u64);
                    for s in *v {
                        push_head(&mut out, MAJOR_MAP, 2);
                        push_head(&mut out, MAJOR_UINT, K_RS_BRANCH);
                        push_bytes32(&mut out, s.branch.as_bytes());
                        push_head(&mut out, MAJOR_UINT, K_RS_SECRET);
                        push_bytes32(&mut out, s.secret.expose());
                    }
                }
            }
        }
        // The capacity bound above is an over-estimate, so the buffer holding
        // secrets was never moved (a move would leave a stale copy behind).
        debug_assert_eq!(out.capacity(), reserved, "secret buffer reallocated");
        out
    }

    /// Decode a full (possibly secret-bearing) capability and [`verify`](Self::verify)
    /// it against the key of the admin it is expected to come from.
    pub fn decode_secret(
        bytes: &[u8],
        admin: &PublicVerifyingKey,
        limits: Limits,
    ) -> Result<Self> {
        // We need the secret fields too, so decode the map twice: once for the
        // public grant (canonical validation), once to pull the secret fields.
        // A single pass keeps ordering checks intact.
        let mut r = Reader::new(bytes, limits);
        let mut read_secret: Option<Secret32> = None;
        let mut extra_read_secrets: Vec<BranchReadSecret> = Vec::new();
        let mut publisher_sk: Option<[u8; 32]> = None;
        let mut admin_sk: Option<[u8; 32]> = None;

        // First pass over a cloned reader for the public grant.
        let grant = {
            let mut r2 = Reader::new(bytes, limits);
            let g = PublicGrant::decode_from(&mut r2, true)?;
            r2.finish()?;
            g
        };

        // Second pass to capture secrets (canonical order already validated).
        read_struct_map(&mut r, |r, key| match key {
            K_READ_SECRET => {
                read_secret = Some(Secret32(r.bytes_fixed::<32>()?));
                Ok(true)
            }
            K_EXTRA_READ_SECRETS => {
                extra_read_secrets = decode_extra_read_secrets(r)?;
                Ok(true)
            }
            K_PUBLISHER_SK => {
                publisher_sk = Some(r.bytes_fixed::<32>()?);
                Ok(true)
            }
            K_ADMIN_SK => {
                admin_sk = Some(r.bytes_fixed::<32>()?);
                Ok(true)
            }
            // Skip every public field in this pass.
            K_VERSION | K_EPOCH | K_MAX_EPOCH => {
                r.uint()?;
                Ok(true)
            }
            K_REPO | K_BRANCH | K_TOPIC | K_CAP_NONCE | K_PUBLISHER_PK | K_PARENT_GRANT
            | K_ADMIN_SIG => {
                r.skip_value()?;
                Ok(true)
            }
            K_AUTHORITY | K_VALIDITY | K_BROKERS | K_SUITE | K_EXTRA_BRANCHES
            | K_READ_SECRET_DIGESTS => {
                r.skip_value()?;
                Ok(true)
            }
            _ => Ok(false),
        })?;
        r.finish()?;

        let cap = Capability {
            grant,
            read_secret,
            extra_read_secrets,
            publisher_sk,
            admin_sk,
        };
        cap.verify(admin)?;
        Ok(cap)
    }

    /// The corresponding publisher signing key, if this is a write capability.
    pub fn publisher_key(&self) -> Option<SecretSigningKey> {
        self.publisher_sk.map(SecretSigningKey::from_seed)
    }

    /// The corresponding admin signing key, if this is an admin capability.
    pub fn admin_key(&self) -> Option<SecretSigningKey> {
        self.admin_sk.map(SecretSigningKey::from_seed)
    }

    /// Overwrite the raw private-key seeds in place. The read secrets are
    /// [`Secret32`]s and zeroize via their own `Drop`; these two fields are bare
    /// `[u8; 32]` seeds, so [`Drop`] routes through here to give the whole
    /// capability the same secret-memory hygiene.
    fn zeroize_secrets(&mut self) {
        use zeroize::Zeroize;
        if let Some(sk) = self.publisher_sk.as_mut() {
            sk.zeroize();
        }
        if let Some(sk) = self.admin_sk.as_mut() {
            sk.zeroize();
        }
    }
}

/// Decode §8.2 field 19. Bytes-level canonicality only (present means non-empty,
/// strictly ascending by branch id); [`Capability::validate`] then ties the set
/// to the grant's branches. The buffer is sized up front (the count is
/// limit-checked), so no reallocation leaves a secret behind.
fn decode_extra_read_secrets(r: &mut Reader<'_>) -> Result<Vec<BranchReadSecret>> {
    let n = r.array_header()?;
    if n == 0 {
        return Err(Error::NonCanonical("empty read-secret array; omit the field instead"));
    }
    let mut out: Vec<BranchReadSecret> = Vec::with_capacity(n);
    for _ in 0..n {
        let mut branch = None;
        let mut secret = None;
        read_struct_map(r, |r, k| match k {
            K_RS_BRANCH => {
                branch = Some(BranchId::from_bytes(r.bytes_fixed::<32>()?));
                Ok(true)
            }
            K_RS_SECRET => {
                secret = Some(Secret32(r.bytes_fixed::<32>()?));
                Ok(true)
            }
            _ => Ok(false),
        })?;
        let entry = BranchReadSecret {
            branch: branch.ok_or(Error::Schema("missing branch in read-secret entry"))?,
            secret: secret.ok_or(Error::Schema("missing secret in read-secret entry"))?,
        };
        if out.last().is_some_and(|prev| entry.branch <= prev.branch) {
            return Err(Error::NonCanonical("read secrets not strictly ascending by branch id"));
        }
        out.push(entry);
    }
    Ok(out)
}

/// Zero the raw private-key seed bytes when a capability is dropped, so a decoded
/// or constructed write/admin capability does not leave `sk_publish` / `sk_admin`
/// in freed memory (Cargo.toml secret-memory hygiene). Every read secret is a
/// [`Secret32`] and already zeroizes itself.
impl Drop for Capability {
    fn drop(&mut self) {
        self.zeroize_secrets();
    }
}

/// The fixed domain-separation AAD every capability wrapping is bound to.
///
/// [`wrap_capability`] / [`unwrap_capability`] always pass exactly these bytes as
/// the AEAD associated data, so a capability wrapping can never be opened as — or
/// substituted for — a wrapping made for another purpose (a per-object DEK, a bare
/// `K_read`, a future wrapped payload), each of which carries its own label under
/// the generic [`crate::wrap::wrap`]. The label is versioned like the key-schedule
/// labels (§8.3): a v1 capability wrapping would use a distinct one.
pub const CAPABILITY_WRAP_AAD: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 capability-wrap v0";

/// Recipient-wrap a capability **including its secret fields** — the recommended
/// secret-transfer path of §4.2.
///
/// This is [`Capability::encode_secret`] followed by [`crate::wrap::wrap`] under the
/// fixed [`CAPABILITY_WRAP_AAD`], with two things the hand-rolled two-step does not
/// give you: the caller never handles the bearer-secret plaintext (this helper
/// zeroizes its own copy before returning), and the AAD is not a caller-chosen
/// string that the two ends can disagree on.
///
/// The capability is [verified](Capability::verify) against `admin` first, the
/// same check [`unwrap_capability`] makes, so one that is malformed, unsigned or
/// changed since it was signed fails here rather than producing bytes that every
/// recipient rejects.
///
/// The plaintext is the [`Zeroizing`] buffer `encode_secret` returns, which
/// holds the secret fields without intermediate fragments and is erased when
/// this function returns.
///
/// ```
/// use sparq_e2ee_ng::capability::{
///     base_grant, unwrap_capability, wrap_capability, Capability, Validity,
/// };
/// use sparq_e2ee_ng::cbor::Limits;
/// use sparq_e2ee_ng::ids::{BranchId, Epoch, RepoId, Secret32, TopicId};
/// use sparq_e2ee_ng::sign::SecretSigningKey;
/// use sparq_e2ee_ng::wrap::RecipientSecretKey;
///
/// let admin = SecretSigningKey::generate();
/// let grant = base_grant(
///     RepoId::random(),
///     BranchId::random(),
///     Epoch(0),
///     TopicId::random(),
///     Validity { not_before: 0, not_after: 100 },
///     vec!["wss://broker.example".to_string()],
/// );
/// let mut cap = Capability::new_read(grant, Secret32::random()).unwrap();
/// cap.grant.sign(&admin);
///
/// let recipient = RecipientSecretKey::generate();
/// let wrapped = wrap_capability(&cap, &admin.public(), &recipient.public()).unwrap();
/// // The recipient knows the admin key from elsewhere.
/// let opened =
///     unwrap_capability(&recipient, &wrapped, &admin.public(), Limits::default()).unwrap();
/// assert_eq!(opened.grant, cap.grant);
/// ```
pub fn wrap_capability(
    cap: &Capability,
    admin: &PublicVerifyingKey,
    recipient: &RecipientPublicKey,
) -> Result<WrappedSecret> {
    cap.verify(admin)?;
    // `encode_secret` returns a zeroizing buffer, erased when it drops here.
    let plaintext = cap.encode_secret();
    wrap::wrap(recipient, &plaintext, CAPABILITY_WRAP_AAD)
}

/// Open a capability wrapped by [`wrap_capability`], with the recipient's private
/// key, and [verify](Capability::verify) it against `admin`, the key of the admin
/// it is expected to come from. A wrapping says nothing about who made it; that
/// check does, for the grant and for every secret delivered with it.
///
/// Fails closed as [`Error::Decrypt`] on a wrong key, tampered ciphertext, or a
/// wrapping made under any other AAD (including one produced by the generic
/// [`crate::wrap::wrap`] with a caller-chosen label); the decrypted plaintext then
/// goes through [`Capability::decode_secret`], so canonical encoding,
/// read/publish/admin separation, the admin signature and the read-secret digests
/// are all enforced, and nothing is returned if any of them fails. The
/// decrypted plaintext buffer is zeroized before returning either way.
pub fn unwrap_capability(
    sk: &RecipientSecretKey,
    wrapped: &WrappedSecret,
    admin: &PublicVerifyingKey,
    limits: Limits,
) -> Result<Capability> {
    use zeroize::Zeroize;
    let mut plaintext = wrap::unwrap(sk, wrapped, CAPABILITY_WRAP_AAD)?;
    let cap = Capability::decode_secret(&plaintext, admin, limits);
    plaintext.zeroize();
    cap
}

/// Delegate a **new** public grant from `parent`, narrowing constraints, and
/// sign it with the admin key. The child's branch set MUST be a subset of the
/// parent's, its authority set a subset of the parent's, its validity window
/// within the parent's, and its `max_epoch` (if any) no greater than the
/// parent's ceiling. The child always keeps the parent's exact `epoch`, and each
/// branch it retains keeps that branch's epoch-specific topic — an epoch ceiling
/// is carried in the separate, admin-signed `max_epoch` field, never by
/// rewriting the epoch scope out from under a topic. Cryptographic key
/// possession is still required to act — a signed grant alone is not a
/// decryption key.
///
/// The read-secret digests of the retained branches carry over when `read` does.
///
/// `parent` must be well formed and signed by the same `admin`, so everything the
/// child inherits is something that admin already signed.
pub fn delegate(
    parent: &PublicGrant,
    admin: &SecretSigningKey,
    d: Delegation,
) -> Result<PublicGrant> {
    // The branch set narrows by SELECTION out of the parent's set: an entry is
    // only ever copied from the parent (with its topic), so a delegation cannot
    // name a branch the parent lacked, and re-delegation cannot recover a branch
    // an ancestor already dropped.
    let parent_scope = parent.branch_scope();
    // The parent's OWN set is validated first, before either branch below. Every
    // field of a `PublicGrant` is public, so a parent can reach here without ever
    // having been through `decode` / `set_branch_scope` — and the inheriting path
    // copies its set verbatim. Without this the child would inherit a
    // non-canonical set, get admin-signed over it (`signing_bytes` validates
    // nothing), and then `verify` on the child would succeed while
    // `PublicGrant::decode(child.encode())` rejects it: an authenticated but
    // structurally invalid grant. The error propagates unchanged rather than
    // being relabelled `Delegation`, since it is the parent that is malformed,
    // not this delegation request.
    parent.validate_structure()?;
    parent.verify(&admin.public())?;
    let child_scope = match d.branches {
        None => parent_scope,
        Some(sel) => {
            if sel.is_empty() {
                return Err(Error::Delegation("branch set must not be empty"));
            }
            let mut out: Vec<ScopedBranch> = Vec::with_capacity(sel.len());
            for b in &sel {
                // A repeated branch is rejected rather than silently collapsed,
                // so the child's set is exactly the one that was asked for.
                if out.iter().any(|e| e.branch == *b) {
                    return Err(Error::Delegation("duplicate branch in branch set"));
                }
                match parent_scope.iter().find(|e| e.branch == *b) {
                    Some(e) => out.push(*e),
                    None => return Err(Error::Delegation("branch not in parent branch set")),
                }
            }
            // Sorts the selection into canonical order. Its remaining
            // fail-closed checks can only trip if the PARENT's own set was
            // malformed, so that error propagates unchanged rather than being
            // relabelled as a mistake in this delegation request.
            canon_scope(out)?
        }
    };
    let Some((primary, extra_branches)) = child_scope.split_first() else {
        return Err(Error::Delegation("branch set must not be empty"));
    };

    let child_auth = canon_authorities(d.authority);
    let parent_auth = canon_authorities(parent.authority.clone());
    for a in &child_auth {
        if !parent_auth.contains(a) {
            return Err(Error::Delegation("authority not a subset of parent"));
        }
    }
    if d.validity.not_before < parent.validity.not_before
        || d.validity.not_after > parent.validity.not_after
        || d.validity.not_before > d.validity.not_after
    {
        return Err(Error::Delegation("validity window widens parent"));
    }
    // The epoch ceiling is its own authenticated field: the child keeps the
    // parent's exact epoch scope (and therefore the parent's epoch-specific
    // topic), and narrows only how far forward the grant may be carried.
    let max_epoch = match (d.max_epoch, parent.max_epoch) {
        (Some(m), Some(p)) if m > p.0 => {
            return Err(Error::Delegation("max_epoch exceeds parent max_epoch"))
        }
        (Some(m), _) if m < parent.epoch.0 => {
            return Err(Error::Delegation("max_epoch precedes the grant epoch"))
        }
        (Some(m), _) => Some(Epoch(m)),
        // An unspecified ceiling inherits the parent's, so a delegation can
        // never escape a bound the parent is already under.
        (None, p) => p,
    };
    // A delegated grant does not itself carry the publisher key pair unless
    // publish is delegated AND the parent carried one to bind.
    let publisher_pub = if child_auth.contains(&Authority::Publish) {
        parent.publisher_pub
    } else {
        None
    };
    if child_auth.contains(&Authority::Publish) && publisher_pub.is_none() {
        return Err(Error::Delegation("cannot delegate publish without a publisher key"));
    }
    // One per parent branch, in scope order (`validate_structure`); none if the
    // parent has no read authority, and then the child has none either.
    let read_secret_digests = if child_auth.contains(&Authority::Read) {
        let named = parent.branch_scope().into_iter().zip(&parent.read_secret_digests);
        named.filter(|(e, _)| child_scope.contains(e)).map(|(_, d)| *d).collect()
    } else {
        Vec::new()
    };
    let mut child = PublicGrant {
        repo: parent.repo,
        branch: primary.branch,
        epoch: parent.epoch,
        topic: primary.topic,
        authority: child_auth,
        validity: d.validity,
        brokers: parent.brokers.clone(),
        suite: parent.suite.clone(),
        cap_nonce: Secret32::random().0, // fresh nonce so the child cap_id differs
        publisher_pub,
        parent_grant_id: Some(parent.cap_id()),
        max_epoch,
        extra_branches: extra_branches.to_vec(),
        read_secret_digests,
        admin_sig: None,
    };
    child.sign(admin);
    Ok(child)
}

/// [`delegate`] a whole **capability**: narrow the grant, sign the child with the
/// admin key, and carry over only the secrets the child is still authorized for.
///
/// The read secrets of branches the child drops are not copied, nor is any read
/// secret when `read` is dropped, nor the publisher key when `publish` is
/// dropped. This narrows what the *child* bears; anyone who also holds the
/// parent capability keeps everything the parent bears (§4.2: revocation is an
/// epoch transition).
///
/// Delegating `admin` is refused: the child would have to carry the parent's own
/// admin key, whose holder can sign any grant, so none of the narrowing would
/// bind.
pub fn delegate_capability(
    parent: &Capability,
    admin: &SecretSigningKey,
    d: Delegation,
) -> Result<Capability> {
    if d.authority.contains(&Authority::Admin) {
        return Err(Error::Delegation("an admin key cannot be delegated under constraints"));
    }
    parent.verify(&admin.public())?;
    let grant = delegate(&parent.grant, admin, d)?;
    let (read_secret, extra_read_secrets) = if grant.authority.contains(&Authority::Read) {
        let (primary, extra) =
            select_read_secrets(&grant.branch_scope(), |b| {
                parent.read_secret_for(b, parent.grant.epoch)
            })?;
        (Some(primary), extra)
    } else {
        (None, Vec::new())
    };
    let publish = grant.authority.contains(&Authority::Publish);
    let publisher_sk = parent.publisher_sk.filter(|_| publish);
    let child = Capability { grant, read_secret, extra_read_secrets, publisher_sk, admin_sk: None };
    child.validate()?;
    Ok(child)
}

/// Convenience constructor for a base public grant with a fresh random cap nonce.
/// The suite is fixed to the bound v0 suite; authority/publisher fields are set
/// by the [`Capability`] constructors. The branch set starts as the single
/// `branch` given here — widen it with [`PublicGrant::set_branch_scope`].
#[allow(clippy::too_many_arguments)]
pub fn base_grant(
    repo: RepoId,
    branch: BranchId,
    epoch: Epoch,
    topic: TopicId,
    validity: Validity,
    brokers: Vec<String>,
) -> PublicGrant {
    PublicGrant {
        repo,
        branch,
        epoch,
        topic,
        authority: vec![],
        validity,
        brokers,
        suite: SUITE_V0.to_string(),
        cap_nonce: Secret32::random().0,
        publisher_pub: None,
        parent_grant_id: None,
        max_epoch: None,
        extra_branches: Vec::new(),
        read_secret_digests: Vec::new(),
        admin_sig: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_admin() -> SecretSigningKey {
        SecretSigningKey::from_seed([1u8; 32])
    }

    /// Encode a sample grant whose authority array carries exactly `tokens`,
    /// bypassing the canonicalization the honest encoder applies.
    fn grant_bytes_with_authority_tokens(tokens: &[&str]) -> Vec<u8> {
        let mut g = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([2u8; 32]),
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );
        g.authority = vec![Authority::Read];
        g.read_secret_digests = vec![ReadSecretDigest([0xD1; 32])];
        let mut entries = g.signing_entries();
        let auth = enc_array(&tokens.iter().map(|t| enc_text(t)).collect::<Vec<_>>());
        for e in &mut entries {
            if e.0 == K_AUTHORITY {
                e.1 = auth.clone();
            }
        }
        enc_map(entries)
    }

    #[test]
    fn decode_rejects_out_of_order_authority_array() {
        let bytes = grant_bytes_with_authority_tokens(&["publish", "read"]);
        assert!(matches!(
            PublicGrant::decode(&bytes, Limits::default()),
            Err(Error::NonCanonical(_))
        ));
    }

    #[test]
    fn decode_rejects_duplicate_authority_array() {
        let bytes = grant_bytes_with_authority_tokens(&["read", "read"]);
        assert!(matches!(
            PublicGrant::decode(&bytes, Limits::default()),
            Err(Error::NonCanonical(_))
        ));
    }

    #[test]
    fn decode_accepts_canonical_authority_array() {
        let bytes = grant_bytes_with_authority_tokens(&["read"]);
        let g = PublicGrant::decode(&bytes, Limits::default()).unwrap();
        assert_eq!(g.authority, vec![Authority::Read]);
    }

    /// The `Drop` path must overwrite the raw private-key seeds. Observed via the
    /// same `zeroize_secrets` routine `Drop` calls, so a future field change that
    /// silently drops the guarantee fails here. `read_secret` is a `Secret32` and
    /// zeroizes through its own `Drop`.
    #[test]
    fn drop_zeroizes_private_key_seeds() {
        let base = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([2u8; 32]),
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );

        let publisher = SecretSigningKey::from_seed([7u8; 32]);
        let mut write = Capability::new_write(base.clone(), Secret32([9u8; 32]), &publisher).unwrap();
        assert_eq!(write.publisher_sk, Some([7u8; 32]));
        write.zeroize_secrets();
        assert_eq!(write.publisher_sk, Some([0u8; 32]));

        let admin = SecretSigningKey::from_seed([5u8; 32]);
        let mut admin_cap = Capability::new_admin(base, &admin).unwrap();
        assert_eq!(admin_cap.admin_sk, Some([5u8; 32]));
        admin_cap.zeroize_secrets();
        assert_eq!(admin_cap.admin_sk, Some([0u8; 32]));
    }

    /// `{:?}` must never disclose private key material: the two bare seed fields
    /// are redacted like `read_secret`'s `Secret32` already is, so a capability
    /// reaching a log/panic message leaks only which authorities it bears. A
    /// derived `Debug` would print the seed bytes verbatim and fail here.
    #[test]
    fn debug_redacts_private_key_seeds() {
        let mut base = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([2u8; 32]),
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );
        // Pin the otherwise-random nonce so the whole rendering is deterministic
        // and the "no seed byte anywhere" assertions below cannot flake.
        base.cap_nonce = [4u8; 32];

        // A seed byte distinct from every public field's fill byte, so a hit in
        // the rendering can only have come from the seed itself.
        let publisher = SecretSigningKey::from_seed([0xAB; 32]);
        let write = Capability::new_write(base.clone(), Secret32([0xCD; 32]), &publisher).unwrap();
        let s = format!("{write:?}");
        assert!(s.contains("publisher_sk: Some(REDACTED)"), "{s}");
        assert!(s.contains("admin_sk: None"), "{s}");
        assert!(s.contains("read_secret: Some(Secret32(REDACTED))"), "{s}");
        assert!(!s.contains("171"), "publisher seed byte leaked: {s}");
        assert!(!s.contains("205"), "read secret byte leaked: {s}");

        let admin = SecretSigningKey::from_seed([0xAB; 32]);
        let admin_cap = Capability::new_admin(base, &admin).unwrap();
        let s = format!("{admin_cap:?}");
        assert!(s.contains("admin_sk: Some(REDACTED)"), "{s}");
        assert!(s.contains("publisher_sk: None"), "{s}");
        assert!(!s.contains("171"), "admin seed byte leaked: {s}");
    }

    #[test]
    fn debug_redacts_extra_read_secrets() {
        let (mut grant, _) = multi_branch(2);
        grant.cap_nonce = [4u8; 32];
        let secret = |b: u8, s: u8| BranchReadSecret {
            branch: BranchId::from_bytes([b; 32]),
            secret: Secret32([s; 32]),
        };
        let cap =
            Capability::new_read_set(grant, vec![secret(1, 0xCD), secret(2, 0xEF)]).unwrap();
        let s = format!("{cap:?}");
        assert!(s.contains("secret: Secret32(REDACTED)"), "{s}");
        assert!(!s.contains("205") && !s.contains("239"), "read secret byte leaked: {s}");
    }

    /// The epoch ceiling is a forward bound, so a grant whose `max_epoch`
    /// precedes its own epoch scope is malformed and must fail closed on decode
    /// (it could never be exercised). A ceiling at or after the epoch decodes.
    #[test]
    fn decode_rejects_max_epoch_before_grant_epoch() {
        let mut g = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([2u8; 32]),
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );
        g.authority = vec![Authority::Read];
        g.read_secret_digests = vec![ReadSecretDigest([0xD1; 32])];
        g.max_epoch = Some(Epoch(3));
        assert!(matches!(
            PublicGrant::decode(&g.encode(), Limits::default()),
            Err(Error::Schema(_))
        ));

        g.max_epoch = Some(Epoch(7));
        let ok = PublicGrant::decode(&g.encode(), Limits::default()).unwrap();
        assert_eq!(ok.max_epoch, Some(Epoch(7)));
        assert_eq!(ok.epoch, Epoch(7));
    }

    /// A grant whose extra-branch field is written by hand (bypassing
    /// [`PublicGrant::set_branch_scope`]) must fail closed on decode unless the
    /// whole branch set is canonical: strictly ascending from the primary entry,
    /// with distinct topics, and absent rather than empty when there is only one
    /// branch. Otherwise one logical branch set would have several encodings and
    /// `cap_id` / the admin signature would stop pinning it.
    #[test]
    fn decode_rejects_non_canonical_branch_set() {
        let scoped = |b: u8, t: u8| ScopedBranch {
            branch: BranchId::from_bytes([b; 32]),
            topic: TopicId::from_bytes([t; 32]),
        };
        let mut g = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([0x20; 32]),
            Epoch(7),
            TopicId::from_bytes([0xA2; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );
        g.authority = vec![Authority::Read];

        // Canonical: two extras, both above the primary, ascending, topics distinct.
        g.extra_branches = vec![scoped(0x30, 0xA3), scoped(0x40, 0xA4)];
        g.read_secret_digests = vec![ReadSecretDigest([0xD1; 32]); 3];
        let ok = PublicGrant::decode(&g.encode(), Limits::default()).unwrap();
        assert_eq!(ok.branch_scope().len(), 3);
        assert!(ok.covers_branch(&BranchId::from_bytes([0x40; 32])));

        for bad in [
            // extras out of order
            vec![scoped(0x40, 0xA4), scoped(0x30, 0xA3)],
            // an extra repeating the primary branch
            vec![scoped(0x20, 0xA9)],
            // an extra below the primary (the primary must be the lowest)
            vec![scoped(0x10, 0xA1)],
            // a duplicated extra
            vec![scoped(0x30, 0xA3), scoped(0x30, 0xA9)],
        ] {
            g.extra_branches = bad;
            assert!(matches!(
                PublicGrant::decode(&g.encode(), Limits::default()),
                Err(Error::NonCanonical(_))
            ));
        }

        // A topic is epoch-specific to ONE branch: sharing one is malformed.
        g.extra_branches = vec![scoped(0x30, 0xA2)];
        assert!(matches!(
            PublicGrant::decode(&g.encode(), Limits::default()),
            Err(Error::Schema(_))
        ));

        // A present-but-empty array is a second encoding of the single-branch
        // form; only omitting the field is canonical.
        g.extra_branches = vec![];
        g.read_secret_digests = vec![ReadSecretDigest([0xD1; 32])];
        let mut entries = g.signing_entries();
        entries.push((K_EXTRA_BRANCHES, enc_array(&[])));
        assert!(matches!(
            PublicGrant::decode(&enc_map(entries), Limits::default()),
            Err(Error::NonCanonical(_))
        ));
    }

    /// The digest field has one encoding: absent when there is nothing to name,
    /// never an empty array, and every entry is 32 bytes.
    #[test]
    fn decode_rejects_bad_digest_arrays() {
        let decode = |field: Option<Vec<u8>>, authority| {
            let mut g = secret_test_grant();
            g.authority = vec![authority];
            let mut e = g.signing_entries();
            e.extend(field.map(|f| (K_READ_SECRET_DIGESTS, f)));
            PublicGrant::decode(&enc_map(e), Limits::default())
        };
        decode(Some(enc_array(&[enc_bytes(&[1; 32])])), Authority::Read).unwrap();
        decode(None, Authority::Admin).unwrap();
        assert!(matches!(decode(None, Authority::Read), Err(Error::Separation(_))));
        for authority in [Authority::Read, Authority::Admin] {
            let got = decode(Some(enc_array(&[])), authority);
            assert!(matches!(got, Err(Error::NonCanonical(_))), "{got:?}");
        }
        assert!(decode(Some(enc_array(&[enc_bytes(&[1; 31])])), Authority::Read).is_err());
        assert!(decode(Some(enc_bytes(&[1; 32])), Authority::Read).is_err());
    }

    /// A read-only grant carrying a publisher_pub violates the
    /// `publisher_pub iff publish` invariant on public decode.
    #[test]
    fn public_decode_rejects_publisher_pub_without_publish() {
        let mut g = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([2u8; 32]),
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );
        g.authority = vec![Authority::Read];
        g.read_secret_digests = vec![ReadSecretDigest([0xD1; 32])];
        g.publisher_pub = Some([4u8; PUBLIC_KEY_LEN]);
        assert!(matches!(
            PublicGrant::decode(&g.encode(), Limits::default()),
            Err(Error::Separation(_))
        ));
    }

    /// Same reverse mismatch through the secret-bearing decode path: a read
    /// capability whose grant smuggles a publisher_pub (no publisher_sk).
    #[test]
    fn secret_decode_rejects_publisher_pub_without_publish() {
        let mut g = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([2u8; 32]),
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );
        g.authority = vec![Authority::Read];
        let k = Secret32([9u8; 32]);
        g.read_secret_digests = vec![read_secret_digest(&k, &g.repo, &g.branch, g.epoch)];
        g.publisher_pub = Some([4u8; PUBLIC_KEY_LEN]);
        g.sign(&test_admin());
        let cap = Capability {
            grant: g,
            read_secret: Some(Secret32([9u8; 32])),
            extra_read_secrets: Vec::new(),
            publisher_sk: None,
            admin_sk: None,
        };
        assert!(matches!(
            Capability::decode_secret(
                &cap.encode_secret(),
                &test_admin().public(),
                Limits::default()
            ),
            Err(Error::Separation(_))
        ));
        // validate() itself must also catch it, independent of decoding.
        assert!(matches!(cap.validate(), Err(Error::Separation(_))));
    }

    /// The pre-#5267 construction of `encode_secret` (one CBOR fragment per
    /// field, merged by `enc_map`), kept as the byte-level reference the
    /// single-buffer writer must reproduce exactly.
    fn reference_encode_secret(cap: &Capability) -> Vec<u8> {
        let mut e = cap.grant.signing_entries();
        if let Some(sig) = &cap.grant.admin_sig {
            e.push((K_ADMIN_SIG, enc_bytes(sig)));
        }
        if let Some(rs) = &cap.read_secret {
            e.push((K_READ_SECRET, enc_bytes(rs.expose())));
        }
        if let Some(sk) = &cap.publisher_sk {
            e.push((K_PUBLISHER_SK, enc_bytes(sk)));
        }
        if let Some(sk) = &cap.admin_sk {
            e.push((K_ADMIN_SK, enc_bytes(sk)));
        }
        if !cap.extra_read_secrets.is_empty() {
            let entries: Vec<Vec<u8>> = cap
                .extra_read_secrets
                .iter()
                .map(|s| {
                    enc_map(vec![
                        (K_RS_BRANCH, enc_bytes(s.branch.as_bytes())),
                        (K_RS_SECRET, enc_bytes(s.secret.expose())),
                    ])
                })
                .collect();
            e.push((K_EXTRA_READ_SECRETS, enc_array(&entries)));
        }
        enc_map(e)
    }

    /// A grant over `n` branches `[1; 32]..=[n; 32]` and a distinct read secret
    /// for each.
    fn multi_branch(n: u8) -> (PublicGrant, Vec<BranchReadSecret>) {
        let mut g = secret_test_grant();
        let scoped = |i: u8| ScopedBranch {
            branch: BranchId::from_bytes([i; 32]),
            topic: TopicId::from_bytes([i; 32]),
        };
        g.set_branch_scope((1..=n).map(scoped).collect()).unwrap();
        let secret = |i: u8| BranchReadSecret {
            branch: BranchId::from_bytes([i; 32]),
            secret: Secret32([i ^ 0xFF; 32]),
        };
        (g, (1..=n).map(secret).collect())
    }

    /// Re-encode `cap` with field 19 replaced by `entries` (`None` = omitted).
    fn with_field_19(cap: &Capability, entries: Option<&[(u8, u8)]>) -> Vec<u8> {
        let mut e = cap.grant.signing_entries();
        e.push((K_ADMIN_SIG, enc_bytes(cap.grant.admin_sig.as_ref().unwrap())));
        e.push((K_READ_SECRET, enc_bytes(cap.read_secret.as_ref().unwrap().expose())));
        if let Some(entries) = entries {
            let items: Vec<Vec<u8>> = entries
                .iter()
                .map(|(b, s)| {
                    enc_map(vec![
                        (K_RS_BRANCH, enc_bytes(&[*b; 32])),
                        (K_RS_SECRET, enc_bytes(&[*s; 32])),
                    ])
                })
                .collect();
            e.push((K_EXTRA_READ_SECRETS, enc_array(&items)));
        }
        enc_map(e)
    }

    /// Field 19 has one encoding per capability, and it must cover exactly the
    /// branches the grant adds.
    #[test]
    fn decode_rejects_bad_extra_read_secrets() {
        let admin = test_admin();
        let decode =
            |bytes: &[u8]| Capability::decode_secret(bytes, &admin.public(), Limits::default());
        let (grant, secrets) = multi_branch(3);
        let mut cap = Capability::new_read_set(grant, secrets).unwrap();
        cap.grant.sign(&admin);
        decode(&with_field_19(&cap, Some(&[(2, 0xFD), (3, 0xFC)]))).unwrap();

        for non_canonical in [&[][..], &[(3, 0xFC), (2, 0xFD)], &[(2, 0xFD), (2, 0xFC)]] {
            let got = decode(&with_field_19(&cap, Some(non_canonical)));
            assert!(matches!(got, Err(Error::NonCanonical(_))), "{non_canonical:?}: {got:?}");
        }
        for mismatched in [
            None,                                         // omitted
            Some(&[(2, 0xFD)][..]),                       // branch 3 missing
            Some(&[(2, 0xFD), (4, 0xFB)]),                // branch 4 not granted
            Some(&[(1, 0xFE), (2, 0xFD), (3, 0xFC)]),     // primary repeated
            Some(&[(2, 0xFD), (3, 0xFC), (4, 0xFB)]),     // one too many
            Some(&[(2, 0xFD), (3, 0xFD)]),                // shared secret
            Some(&[(2, 0xFE), (3, 0xFC)]),                // shared with the primary
        ] {
            let got = decode(&with_field_19(&cap, mismatched));
            assert!(matches!(got, Err(Error::Separation(_))), "{mismatched:?}: {got:?}");
        }

        // The right branches, but a secret the grant does not name.
        for wrong in [&[(2, 0x72), (3, 0xFC)], &[(2, 0xFD), (3, 0x73)], &[(2, 0xFC), (3, 0xFD)]] {
            let got = decode(&with_field_19(&cap, Some(wrong)));
            assert!(matches!(got, Err(Error::Integrity(_))), "{wrong:?}: {got:?}");
        }

        // A single-branch capability may not carry the field at all.
        let mut single = Capability::new_read(secret_test_grant(), Secret32([9u8; 32])).unwrap();
        single.grant.sign(&admin);
        decode(&with_field_19(&single, None)).unwrap();
        assert!(matches!(
            decode(&with_field_19(&single, Some(&[(3, 0xFC)]))),
            Err(Error::Separation(_))
        ));
    }

    fn secret_test_grant() -> PublicGrant {
        let mut g = base_grant(
            RepoId::from_bytes([1u8; 32]),
            BranchId::from_bytes([2u8; 32]),
            Epoch(7),
            TopicId::from_bytes([3u8; 32]),
            Validity { not_before: 100, not_after: 200 },
            vec!["wss://broker.example".to_string()],
        );
        g.max_epoch = Some(Epoch(9));
        g.parent_grant_id = Some(CapId::from_bytes([6u8; 32]));
        g
    }

    /// Every capability shape (read, write, admin; signed and unsigned grant;
    /// a multi-branch grant) encodes byte-for-byte as the reference, and
    /// round-trips through `decode_secret`.
    #[test]
    fn encode_secret_matches_reference_bytes() {
        let admin = SecretSigningKey::from_seed([1u8; 32]);
        let publisher = SecretSigningKey::from_seed([2u8; 32]);
        let mut caps = vec![
            Capability::new_read(secret_test_grant(), Secret32([9u8; 32])).unwrap(),
            Capability::new_write(secret_test_grant(), Secret32([8u8; 32]), &publisher)
                .unwrap(),
            Capability::new_admin(secret_test_grant(), &admin).unwrap(),
        ];
        let (grant, secrets) = multi_branch(3);
        caps.push(Capability::new_read_set(grant, secrets).unwrap());
        // Enough branches for a multi-byte array head.
        let (grant, secrets) = multi_branch(200);
        caps.push(Capability::new_write_set(grant, secrets, &publisher).unwrap());
        for mut cap in caps {
            for signed in [false, true] {
                if signed {
                    cap.grant.sign(&admin);
                }
                let bytes = cap.encode_secret();
                assert_eq!(bytes.as_slice(), reference_encode_secret(&cap).as_slice());
                let back =
                    Capability::decode_secret(&bytes, &admin.public(), Limits::default());
                if !signed {
                    assert_eq!(back.unwrap_err(), Error::Schema("missing admin signature"));
                    continue;
                }
                let back = back.unwrap();
                assert_eq!(back.grant, cap.grant);
                assert_eq!(back.encode_secret(), bytes);
            }
        }
    }

    /// The secret-bearing encoding is handed back in a buffer that zeroizes on
    /// drop, so a direct caller cannot forget to erase it.
    #[test]
    fn encode_secret_returns_zeroizing_buffer() {
        let cap = Capability::new_read(secret_test_grant(), Secret32([9u8; 32])).unwrap();
        let bytes: zeroize::Zeroizing<Vec<u8>> = cap.encode_secret();
        assert!(!bytes.is_empty());
    }

    /// `validate`, wrapping and delegation all refuse `cap`.
    fn assert_inseparable(cap: &Capability) {
        let admin = test_admin();
        let recipient = RecipientSecretKey::from_bytes([5u8; 32]);
        assert!(matches!(cap.validate(), Err(Error::Separation(_))));
        assert!(matches!(
            wrap_capability(cap, &admin.public(), &recipient.public()),
            Err(Error::Separation(_))
        ));
        let d = Delegation {
            branches: None,
            authority: vec![Authority::Read],
            validity: cap.grant.validity,
            max_epoch: None,
        };
        let child = delegate_capability(cap, &admin, d);
        assert!(matches!(child, Err(Error::Separation(_))), "{child:?}");
    }

    #[test]
    fn publisher_and_admin_keys_never_combined() {
        let publisher = SecretSigningKey::from_seed([2u8; 32]);
        let mut cap =
            Capability::new_write(secret_test_grant(), Secret32([9u8; 32]), &publisher).unwrap();
        cap.admin_sk = Some(test_admin().to_seed());
        cap.grant.authority.push(Authority::Admin);
        cap.grant.sign(&test_admin());
        assert_inseparable(&cap);
    }

    /// Read secrets that no constructor lets a caller put together.
    #[test]
    fn inconsistent_read_secrets_are_refused() {
        let signed = |change: &dyn Fn(&mut Capability)| {
            let (grant, secrets) = multi_branch(3);
            let mut cap = Capability::new_read_set(grant, secrets).unwrap();
            change(&mut cap);
            cap.grant.sign(&test_admin());
            cap
        };
        signed(&|_| ()).verify(&test_admin().public()).unwrap();
        assert_inseparable(&signed(&|c| c.extra_read_secrets.swap(0, 1)));
        assert_inseparable(&signed(&|c| {
            c.extra_read_secrets.pop();
        }));
        assert_inseparable(&signed(&|c| {
            c.extra_read_secrets[1].secret = c.extra_read_secrets[0].secret.clone();
        }));

        // Secrets for additional branches only, in a capability that cannot read.
        let (grant, secrets) = multi_branch(3);
        let mut adm = Capability::new_admin(grant, &test_admin()).unwrap();
        adm.extra_read_secrets = secrets[1..].to_vec();
        adm.grant.sign(&test_admin());
        assert_inseparable(&adm);
    }

    /// Every per-branch secret is held in the zeroize-on-drop [`Secret32`]: a
    /// plain `[u8; 32]` field would make the entry drop-free.
    #[test]
    fn branch_read_secrets_run_a_destructor() {
        assert!(std::mem::needs_drop::<BranchReadSecret>());
    }
}

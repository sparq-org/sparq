//! Detached issuer authentication of expanded status lists. The request
//! carries the same public tree summaries for every holder.
use super::*;
use crate::{Issuer, IssuerKey, Request};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use sparq_merkle_suite::columns::{self, registry};
use sparq_zk::sig;

const SIGNED: u64 = u64::from_be_bytes(*b"EXACTSM1");
pub(super) const DEPTH: usize = 5;
pub(super) const BLOCK: usize = LEAF * ARITY.pow(DEPTH as u32);
pub(super) const ROOTS: usize = (Snapshot::MAX_BITS as usize).div_ceil(BLOCK);
const LISTS: usize = 8;
const MIN_ROOTS: usize = (Snapshot::MIN_SIGNED_BITS as usize).div_ceil(BLOCK);
const LIGHT_LISTS: usize = ROOTS / MIN_ROOTS;

/// The part of an [`Issuer`] that a summary names. It leaves out the registry
/// root, so a new root of the issuer needs no new summary.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Signer {
    schema: u64,
    iri: String,
    method: String,
    key: SignerKey,
}

/// The type of the issuer key selects the signature format.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SignerKey {
    Hidden(sig::PublicKey),
    Registry(registry::Key),
}

impl Signer {
    fn of(issuer: &Issuer) -> Result<Self> {
        Ok(Self {
            schema: issuer.schema,
            iri: issuer.iri.clone(),
            method: issuer.method.clone(),
            key: match &issuer.key {
                IssuerKey::Hidden(key) => SignerKey::Hidden(*key),
                IssuerKey::Registry { key, .. } => SignerKey::Registry(key.clone()),
                IssuerKey::Linkable(_) => return Err(Error::Issuer),
            },
        })
    }
}

/// An issuer-authenticated public summary. Validity is checked separately
/// against the entire request window. Use the same key as for issuance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedSnapshot {
    signer: Signer,
    url: String,
    purpose: Purpose,
    len: u64,
    as_of: u64,
    expires: u64,
    roots: Vec<Fr>,
    digest: Fr,
    pub(crate) signature: String,
}

impl Snapshot {
    /// Minimum expanded length of a single-bit signed list.
    pub const MIN_SIGNED_BITS: u64 = 1 << 17;

    /// Sign a single-purpose snapshot. Times are Unix seconds, expiry exclusive.
    pub fn sign(
        &self,
        issuer: &Issuer,
        key: &sig::SecretKey,
        as_of: u64,
        expires: u64,
    ) -> Result<SignedSnapshot> {
        let mut cert = self.summary(issuer, as_of, expires)?;
        if cert.signer.key != SignerKey::Hidden(key.public_key()) {
            return Err(Error::Issuer);
        }
        cert.signature = sig::signature_to_hex(&sig::sign_deterministic(key, &cert.message()?));
        Ok(cert)
    }

    /// [`Self::sign`] for an issuer of the post-quantum method. The summary
    /// does not depend on the registry root that `issuer` names.
    pub fn sign_registry(
        &self,
        issuer: &Issuer,
        key: &registry::SigningKey,
        as_of: u64,
        expires: u64,
    ) -> Result<SignedSnapshot> {
        let mut cert = self.summary(issuer, as_of, expires)?;
        if cert.signer.key != SignerKey::Registry(key.public_key()) {
            return Err(Error::Issuer);
        }
        cert.signature = crate::service::mb(&key.sign_status(&cert.status()));
        Ok(cert)
    }

    // All fields of a summary, not yet signed.
    fn summary(&self, issuer: &Issuer, as_of: u64, expires: u64) -> Result<SignedSnapshot> {
        let purpose = match self.purposes {
            1 => Purpose::Revocation,
            2 => Purpose::Suspension,
            _ => return Err(Error::Credential),
        };
        if self.len < Self::MIN_SIGNED_BITS || as_of >= expires {
            return Err(Error::Credential);
        }
        let cert = SignedSnapshot {
            signer: Signer::of(issuer)?,
            url: self.source.clone(),
            purpose,
            len: self.len,
            as_of,
            expires,
            roots: self.levels[DEPTH][..(self.len as usize).div_ceil(BLOCK)].to_vec(),
            digest: field(&self.digest).ok_or(Error::Credential)?,
            signature: String::new(),
        };
        if cert.digest.is_zero() {
            return Err(Error::Issuer);
        }
        Ok(cert)
    }
}

// Rebuild the existing tree above the supplied layer. Omitted subtrees
// consist entirely of set bits, including at the last partial node.
fn tree_digest(url: &str, purpose: Purpose, roots: &[Fr]) -> Result<Fr> {
    let [a, b] = url_id(url).map_err(|_| Error::Credential)?;
    let mut layer = roots.to_vec();
    let mut fill = Fr::from((1u128 << LEAF) - 1);
    for level in 0..LEVELS {
        if level >= DEPTH {
            layer.resize(layer.len().next_multiple_of(ARITY), fill);
            layer = layer.chunks_exact(ARITY).map(hash).collect();
        }
        fill = hash(&[fill; ARITY]);
    }
    let [root] = layer[..] else {
        return Err(Error::Credential);
    };
    Ok(permutation(&[root, a, b, capacity(purpose as u64)])[0])
}

impl SignedSnapshot {
    // What a registry key signs.
    fn status(&self) -> registry::Status<'_> {
        registry::Status {
            issuer: &self.signer.iri,
            method: &self.signer.method,
            schema: self.signer.schema,
            digest: self.digest,
            bits: self.len,
            as_of: self.as_of,
            expires: self.expires,
        }
    }

    // What a Baby Jubjub key signs.
    fn message(&self) -> Result<Fr> {
        let [a, b] =
            columns::identity(&self.signer.iri, &self.signer.method).map_err(|_| Error::Issuer)?;
        Ok(hash(&[
            SIGNED.into(),
            a,
            b,
            self.signer.schema.into(),
            self.digest,
            self.len.into(),
            self.as_of.into(),
            self.expires.into(),
        ]))
    }

    fn json(&self) -> Value {
        let roots = self
            .roots
            .iter()
            .flat_map(|r| r.into_bigint().to_bytes_be())
            .collect::<Vec<_>>();
        let purpose = match self.purpose {
            Purpose::Revocation => "revocation",
            Purpose::Suspension => "suspension",
        };
        json!({"url":self.url, "purpose":purpose, "bits":self.len,
            "asOf":self.as_of, "expires":self.expires,
            "roots":URL_SAFE_NO_PAD.encode(roots), "signature":self.signature})
    }

    /// Canonical detached summary for distribution alongside the list.
    pub fn encode(&self) -> Vec<u8> {
        crate::compact_json(&self.json()).into_bytes()
    }

    /// Authenticate a detached summary with an independently resolved issuer.
    pub fn read(issuer: &Issuer, bytes: &[u8]) -> Result<Self> {
        Self::read_from(Signer::of(issuer)?, bytes)
    }

    fn read_from(signer: Signer, bytes: &[u8]) -> Result<Self> {
        let pq = matches!(signer.key, SignerKey::Registry(_));
        if bytes.len() > crate::service::request_bounds(pq).0 {
            return Err(Error::Capacity);
        }
        let v = serde_json::from_slice(bytes).map_err(|_| Error::Encoding)?;
        let cert = Self::parse(signer, &v)?;
        if cert.encode() != bytes {
            return Err(Error::Encoding);
        }
        Ok(cert)
    }

    fn parse(signer: Signer, v: &Value) -> Result<Self> {
        let number = |k: &str| v[k].as_u64().ok_or(Error::Encoding);
        let text = |k: &str| v[k].as_str().ok_or(Error::Encoding);
        let purpose = match text("purpose")? {
            "revocation" => Purpose::Revocation,
            "suspension" => Purpose::Suspension,
            _ => return Err(Error::Credential),
        };
        let len = number("bits")?;
        let as_of = number("asOf")?;
        let expires = number("expires")?;
        if !(Snapshot::MIN_SIGNED_BITS..=Snapshot::MAX_BITS).contains(&len) || as_of >= expires {
            return Err(Error::Credential);
        }
        let url = text("url")?;
        let bytes = URL_SAFE_NO_PAD
            .decode(text("roots")?)
            .map_err(|_| Error::Encoding)?;
        if bytes.len() != (len as usize).div_ceil(BLOCK) * 32 {
            return Err(Error::Encoding);
        }
        let roots = bytes
            .chunks_exact(32)
            .map(|b| field(b.try_into().expect("field width")).ok_or(Error::Encoding))
            .collect::<Result<Vec<_>>>()?;
        let digest = tree_digest(url, purpose, &roots)?;
        let cert = Self {
            signer,
            url: url.into(),
            purpose,
            len,
            as_of,
            expires,
            roots,
            digest,
            signature: text("signature")?.into(),
        };
        if digest.is_zero() || !cert.signed()? {
            return Err(Error::Issuer);
        }
        Ok(cert)
    }

    // The signature has one spelling, so the text of a summary has too.
    fn signed(&self) -> Result<bool> {
        let text = &self.signature;
        match &self.signer.key {
            SignerKey::Hidden(key) => {
                let sig = sig::signature_from_hex(text).ok_or(Error::Encoding)?;
                if sig::signature_to_hex(&sig) != *text {
                    return Err(Error::Encoding);
                }
                Ok(sig::verify(key, &self.message()?, &sig))
            }
            SignerKey::Registry(key) => {
                let sig = crate::service::multibase(text)?;
                Ok(key.verify_status(&self.status(), &sig))
            }
        }
    }

    /// The same summary by a registry issuer.
    #[cfg(test)]
    pub(crate) fn signed_by(&self, issuer: &Issuer, key: &registry::SigningKey) -> Self {
        let mut cert = self.clone();
        cert.signer = Signer::of(issuer).unwrap();
        cert.signature = crate::service::mb(&key.sign_status(&cert.status()));
        Self::read(issuer, &cert.encode()).unwrap()
    }

    /// Sign other subtree roots, as an issuer with its own signer could.
    #[cfg(test)]
    pub(crate) fn with_roots(&self, key: &sig::SecretKey, edit: impl Fn(&mut [Fr])) -> Self {
        let mut cert = self.clone();
        edit(&mut cert.roots);
        cert.digest = tree_digest(&cert.url, cert.purpose, &cert.roots).unwrap();
        let message = cert.message().unwrap();
        cert.signature = sig::signature_to_hex(&sig::sign_deterministic(key, &message));
        let bytes = cert.encode();
        Self::read_from(cert.signer, &bytes).unwrap()
    }

    /// The signed list URL, purpose and as-of instant in Unix seconds.
    pub fn list(&self) -> (&str, Purpose, u64) {
        (&self.url, self.purpose, self.as_of)
    }

    /// The signed length in bits.
    pub fn bits(&self) -> u64 {
        self.len
    }

    /// The signed expiry in Unix seconds, exclusive.
    pub fn expires(&self) -> u64 {
        self.expires
    }

    /// Whether two summaries describe one list at one instant differently.
    /// An honest issuer signs one description only, so a holder should refuse
    /// both. Summaries for different instants are not compared.
    pub fn conflicts(&self, other: &Self) -> bool {
        self.signer == other.signer
            && self.list() == other.list()
            && (self.digest, self.len, self.expires) != (other.digest, other.len, other.expires)
    }

    /// Match an expanded local snapshot, including its exact length.
    pub fn matches(&self, snapshot: &Snapshot) -> bool {
        self.len == snapshot.len && field(&snapshot.digest) == Some(self.digest)
    }
}

/// A signed summary and the zero-based position of its key in the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusList {
    pub issuer: usize,
    pub snapshot: SignedSnapshot,
}

impl StatusList {
    fn order(&self) -> (usize, u8, &str) {
        (self.issuer, self.snapshot.purpose as u8, &self.snapshot.url)
    }
}

/// Require status for every selected credential. Order lists by issuer
/// position, purpose (revocation first), then URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedStatus {
    pub max_age_seconds: u32,
    pub lists: Vec<StatusList>,
}

impl SignedStatus {
    pub(crate) fn requires_full_paths(&self) -> bool {
        self.lists
            .iter()
            .any(|s| s.snapshot.purpose == Purpose::Suspension)
    }

    pub(crate) fn check(&self, req: &Request) -> Result<()> {
        if req.checks.status.is_some()
            || req.input_commitment.is_some()
            || req.link_key().is_some()
            || !(1..=LISTS).contains(&self.lists.len())
            || req.from >= req.until
        {
            return Err(Error::UnsupportedChecks);
        }
        let mut count = 0;
        for (i, list) in self.lists.iter().enumerate() {
            let cert = &list.snapshot;
            let issuer = req.issuers.get(list.issuer).ok_or(Error::Issuer)?;
            if Signer::of(issuer)? != cert.signer {
                return Err(Error::Issuer);
            }
            if i != 0 && self.lists[i - 1].order() >= list.order() {
                return Err(Error::UnsupportedChecks);
            }
            if cert.as_of > req.from
                || req.until >= cert.expires
                || req.until - cert.as_of > u64::from(self.max_age_seconds)
            {
                return Err(Error::Window);
            }
            count += cert.roots.len();
        }
        for i in 0..req.issuers.len() {
            if !self
                .lists
                .iter()
                .any(|l| l.issuer == i && l.snapshot.purpose == Purpose::Revocation)
            {
                return Err(Error::UnsupportedChecks);
            }
        }
        if !self.requires_full_paths() && count > ROOTS {
            return Err(Error::Capacity);
        }
        Ok(())
    }

    pub(crate) fn json(&self) -> Value {
        let rows = self
            .lists
            .iter()
            .map(|s| {
                let mut row = s.snapshot.json();
                row["issuer"] = json!(s.issuer);
                row
            })
            .collect::<Vec<_>>();
        json!({"maxAgeSeconds":self.max_age_seconds,"lists":rows})
    }

    pub(crate) fn parse(v: &Value, issuers: &[Issuer]) -> Result<Self> {
        let rows = v["lists"].as_array().ok_or(Error::Encoding)?;
        if !(1..=LISTS).contains(&rows.len()) {
            return Err(Error::UnsupportedChecks);
        }
        let max_age_seconds = v["maxAgeSeconds"]
            .as_u64()
            .and_then(|n| n.try_into().ok())
            .ok_or(Error::Encoding)?;
        let mut lists = vec![];
        for row in rows {
            let issuer: usize = row["issuer"]
                .as_u64()
                .and_then(|n| n.try_into().ok())
                .ok_or(Error::Encoding)?;
            let key = issuers.get(issuer).ok_or(Error::Issuer)?;
            lists.push(StatusList {
                issuer,
                snapshot: SignedSnapshot::parse(Signer::of(key)?, row)?,
            });
        }
        Ok(Self {
            max_age_seconds,
            lists,
        })
    }

    pub(crate) fn open(
        &self,
        slot: &mut crate::relation::Slot,
        entries: &[Entry],
        snapshots: &[Snapshot],
    ) -> Result<()> {
        if !entries.iter().any(|e| e.purpose == Purpose::Revocation)
            || (!self.requires_full_paths() && entries.len() != 1)
        {
            return Err(Error::Credential);
        }
        for (i, e) in entries.iter().enumerate() {
            let list = self
                .lists
                .iter()
                .position(|s| {
                    s.issuer == slot.index
                        && s.snapshot.purpose == e.purpose
                        && url_id(&s.snapshot.url).ok() == Some(e.url)
                })
                .ok_or(Error::Credential)?;
            slot.entries[i] = Some(*e);
            slot.paths[i] = snapshots
                .iter()
                .find(|s| self.lists[list].snapshot.matches(s))
                .and_then(|s| s.path(e))
                .ok_or(Error::Credential)?;
            if !self.requires_full_paths() {
                let offset = self.lists[..list]
                    .iter()
                    .map(|s| s.snapshot.roots.len())
                    .sum::<usize>();
                let number = e.index as usize / BLOCK;
                slot.status_list = list;
                slot.status_root = offset + number;
                slot.status_rest = self.lists[list].snapshot.roots.len() - 1 - number;
            }
        }
        Ok(())
    }
}

mod relation;
pub(crate) use relation::{blank, check};

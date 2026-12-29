//! Opt-in post-quantum issuer suite members of the canonical envelope.
//!
//! Both members keep the default member's quads, salted tree, metadata and
//! trust-set layout, and bind the holder with a hash-preimage key:
//! * `lms-poseidon2-merkle-2026`: the stateful hash-based issuer signature is
//!   verified inside the proof (hidden signature mode).
//! * `mldsa44-poseidon2-merkle-2026`: the proof releases each signed message
//!   and key encoding (revealed signature mode) and the verifier checks the
//!   ML-DSA-44 signature natively with [`verify_released`]. Released messages
//!   recur across presentations of one credential and are linkable.
//!
//! Research grade and externally unaudited.
use crate::{
    capacity::OpeningProfile,
    credential::{self, suite_error, SuiteEncoder, ISSUER_DEPTH},
    envelope_policy::{self, CanonicalSet, PolicyInput, PublicPolicy},
    interp::{Cell, CredentialCells, Dataset, EncodeTerm, Word},
    plan::IssuerSuite,
    revealed::{
        check_count, resolve_issuers, RecordIdentifiers, RevealedInputs, Source, MERKLE_ROOT,
    },
    Error,
};
use oxrdf::{NamedNode, Quad, Term};
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{
    hbs as member_hbs, metadata::Metadata, mldsa as member_mldsa, poseidon as suite, Fr,
};
use sparq_zk::hbs;

/// The issuer key and signature of one post-quantum member.
#[derive(Clone, Debug)]
pub enum PqIssuer {
    HashBased {
        key: hbs::PublicKey,
        signature: hbs::Signature,
    },
    MlDsa44 {
        key: Box<[u8; member_mldsa::KEY_BYTES]>,
        signature: Vec<u8>,
    },
}

/// A complete credential under a post-quantum member, with its private
/// issuer-set membership witness.
#[derive(Clone, Debug)]
pub struct PqCredential {
    pub document: String,
    pub proof_config: String,
    pub salt: Fr,
    pub count: u32,
    pub root: Fr,
    pub issuer: PqIssuer,
    pub issuer_index: u64,
    pub issuer_siblings: Vec<Fr>,
}

/// Verifier trust-set entry; `key_word` is the member's key word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PqTrustMember {
    pub issuer: NamedNode,
    pub verification_method: NamedNode,
    pub key_word: Fr,
}

/// Listed issuer policy owned by the verifier. The shared envelope carries
/// the optional holder and freshness rules. Its Schnorr trust set must be empty.
#[derive(Clone, Debug)]
pub struct PqPolicy {
    pub suite: IssuerSuite,
    pub members: Vec<PqTrustMember>,
    pub envelope: PolicyInput,
}

impl PqPolicy {
    pub(crate) fn inputs(&self) -> Result<crate::statement::EnvelopeInputs, Error> {
        if !self.suite.post_quantum() {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        Ok(derive_policy(&self.envelope, &self.members)?.into())
    }
}

impl PqCredential {
    pub fn hash_based(c: member_hbs::Credential, key: hbs::PublicKey) -> Self {
        Self {
            document: c.document,
            proof_config: c.proof_config,
            salt: c.salt,
            count: c.count,
            root: c.root,
            issuer: PqIssuer::HashBased {
                key,
                signature: c.signature,
            },
            issuer_index: 0,
            issuer_siblings: vec![],
        }
    }
    pub fn ml_dsa(c: member_mldsa::Credential, key: [u8; member_mldsa::KEY_BYTES]) -> Self {
        Self {
            document: c.document,
            proof_config: c.proof_config,
            salt: c.salt,
            count: c.count,
            root: c.root,
            issuer: PqIssuer::MlDsa44 {
                key: Box::new(key),
                signature: c.signature,
            },
            issuer_index: 0,
            issuer_siblings: vec![],
        }
    }
    pub fn suite(&self) -> IssuerSuite {
        match self.issuer {
            PqIssuer::HashBased { .. } => IssuerSuite::HashBased,
            PqIssuer::MlDsa44 { .. } => IssuerSuite::MlDsa44,
        }
    }
    fn hbs_view(&self, signature: &hbs::Signature) -> member_hbs::Credential {
        member_hbs::Credential {
            document: self.document.clone(),
            proof_config: self.proof_config.clone(),
            salt: self.salt,
            count: self.count,
            root: self.root,
            signature: signature.clone(),
        }
    }
    fn mldsa_view(&self, signature: &[u8]) -> member_mldsa::Credential {
        member_mldsa::Credential {
            document: self.document.clone(),
            proof_config: self.proof_config.clone(),
            salt: self.salt,
            count: self.count,
            root: self.root,
            signature: signature.to_vec(),
        }
    }
    /// Native check of the tree and the issuer signature.
    pub fn verify(&self) -> bool {
        match &self.issuer {
            PqIssuer::HashBased { key, signature } => {
                member_hbs::verify(&self.hbs_view(signature), key)
            }
            PqIssuer::MlDsa44 { key, signature } => {
                member_mldsa::verify(&self.mldsa_view(signature), key)
            }
        }
    }
    pub fn signed_message(&self) -> Result<Fr, Error> {
        match &self.issuer {
            PqIssuer::HashBased { key, signature } => {
                member_hbs::message(&self.hbs_view(signature), key)
            }
            PqIssuer::MlDsa44 { key, signature } => {
                member_mldsa::message(&self.mldsa_view(signature), key)
            }
        }
        .map_err(suite_error)
    }
    pub fn key_cell(&self) -> Result<suite::TermCell, Error> {
        match &self.issuer {
            PqIssuer::HashBased { key, .. } => member_hbs::key_cell(key),
            PqIssuer::MlDsa44 { key, .. } => member_mldsa::key_cell(key),
        }
        .map_err(suite_error)
    }
    pub fn key_word(&self) -> Fr {
        match &self.issuer {
            PqIssuer::HashBased { key, .. } => member_hbs::key_word(key),
            PqIssuer::MlDsa44 { key, .. } => member_mldsa::key_word(key),
        }
    }
    pub fn metadata(&self) -> Result<Metadata, Error> {
        sparq_merkle_suite::metadata::from_configuration_with_key(
            &self.proof_config,
            self.suite().name(),
            self.key_cell()?,
        )
        .map_err(suite_error)
    }
    pub(crate) fn config_digest(&self) -> [u8; 32] {
        Sha256::digest(self.proof_config.as_bytes()).into()
    }
    pub fn quads(&self) -> Result<Vec<Quad>, Error> {
        oxttl::NQuadsParser::new()
            .for_slice(self.document.as_bytes())
            .map(|q| q.map_err(|e| Error::Invalid(e.to_string())))
            .collect()
    }
    /// Verify before opening; the circuit or the verifier checks it again.
    pub fn cells(&self, credential_index: u32) -> Result<CredentialCells, Error> {
        if !self.verify() {
            return Err(Error::Invalid(
                "credential suite signature or opening".into(),
            ));
        }
        if self.issuer_siblings.len() > ISSUER_DEPTH as usize
            || self.issuer_index >= (1u64 << self.issuer_siblings.len())
        {
            return Err(Error::Invalid("issuer membership shape".into()));
        }
        credential::open_cells(self.quads()?, credential_index)
    }
    pub fn cells_with_profile(
        &self,
        credential_index: u32,
        profile: OpeningProfile,
    ) -> Result<CredentialCells, Error> {
        if matches!(
            profile,
            OpeningProfile::Indexed { .. } | OpeningProfile::EcdsaRdfc2019(_)
        ) {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        let cells = self.cells(credential_index)?;
        credential::check_profile(&self.quads()?, &self.metadata()?, profile)?;
        Ok(cells)
    }
    /// Signed issuer, verification method and key word.
    pub fn trust_member(&self) -> Result<PqTrustMember, Error> {
        if !self.verify() {
            return Err(Error::Invalid(
                "credential suite signature or opening".into(),
            ));
        }
        let issuer = credential::credential_issuer(&self.quads()?)?;
        let Some(Term::NamedNode(method)) = self.metadata()?.verification_method else {
            return Err(Error::Invalid("credential verification method".into()));
        };
        Ok(PqTrustMember {
            issuer,
            verification_method: method,
            key_word: self.key_word(),
        })
    }
}

/// Trust-set leaf of a post-quantum member, as `envelope_policy::trust_member_digest`.
pub fn trust_member_digest(member: &PqTrustMember) -> Result<Word, Error> {
    envelope_policy::trust_leaf(&member.issuer, &member.verification_method, member.key_word)
}

fn trust_set(members: &[PqTrustMember]) -> Result<Vec<Word>, Error> {
    let entries = members.iter();
    let entries = entries.map(|m| (&m.issuer, &m.verification_method, m.key_word));
    crate::revealed::check_methods(&entries.collect::<Vec<_>>())?;
    members.iter().map(trust_member_digest).collect()
}

/// Public policy over a post-quantum trust set. `input.trust_members` must be
/// empty: the members of this set are `members`.
pub fn derive_policy(
    input: &PolicyInput,
    members: &[PqTrustMember],
) -> Result<PublicPolicy, Error> {
    if !input.trust_members.is_empty() {
        return Err(Error::Invalid("mixed issuer suite trust set".into()));
    }
    if input.accepted_snapshots.is_some() || input.validity_time.is_some() {
        return Err(Error::Unsupported("post-quantum status or validity".into()));
    }
    let set: CanonicalSet = envelope_policy::canonical_set_root(&trust_set(members)?)?;
    if set.depth > ISSUER_DEPTH {
        return Err(Error::Capacity("issuer set depth".into()));
    }
    envelope_policy::derive_with_root(input, set.root, set.depth)
}

/// Fill each credential's canonical membership path and check the root.
pub fn authorize(
    credentials: &[PqCredential],
    members: &[PqTrustMember],
    issuer_root: Word,
    issuer_depth: u32,
) -> Result<(Vec<PqCredential>, Vec<Cell>), Error> {
    let leaves = trust_set(members)?;
    credentials
        .iter()
        .map(|credential| {
            let member = credential.trust_member()?;
            if !members.contains(&member) {
                return Err(Error::Invalid("issuer authorization set".into()));
            }
            let (set, index, path) =
                envelope_policy::canonical_set_membership(&leaves, trust_member_digest(&member)?)?;
            if set.root != issuer_root || set.depth != issuer_depth {
                return Err(Error::Invalid("issuer membership root".into()));
            }
            let mut c = credential.clone();
            c.issuer_index = u64::from(index);
            c.issuer_siblings = path
                .into_iter()
                .map(credential::field)
                .collect::<Result<Vec<_>, _>>()?;
            Ok((c, SuiteEncoder.encode(&member.issuer.into())?))
        })
        .collect()
}

/// Signed messages in presentation order, after the same identity check as
/// the default member: no two credentials share an issuer and content value.
pub fn messages(credentials: &[PqCredential]) -> Result<Vec<Word>, Error> {
    if credentials.len() > 1 {
        let mut seen = credential::CredentialIdentities::default();
        for c in credentials {
            let quads = c.quads()?;
            seen.insert(
                credential::credential_issuer(&quads)?,
                crate::credential_content::content_value_of(&quads, c.count)?.digest()?,
            )?;
        }
    }
    credentials
        .iter()
        .map(|c| c.signed_message().map(suite::field_bytes))
        .collect()
}

/// Graph views and the reserved issuer graph of authorized credentials.
pub fn assemble_dataset(
    credentials: &[PqCredential],
    members: &[PqTrustMember],
    request_digest: Word,
) -> Result<Dataset, Error> {
    let set = envelope_policy::canonical_set_root(&trust_set(members)?)?;
    let (credentials, issuers) = authorize(credentials, members, set.root, set.depth)?;
    messages(&credentials)?;
    let opened = credentials
        .iter()
        .enumerate()
        .map(|(i, c)| c.cells(i as u32))
        .collect::<Result<Vec<_>, _>>()?;
    let mut dataset = credential::assemble_dataset(&opened, &issuers, request_digest)?;
    dataset.vocabulary = crate::lexical::vocabulary(credentials.iter().map(|c| c.quads()))?;
    Ok(dataset)
}

/// Hash-based presentations carry no disclosed signatures.
pub type Presentation = crate::presentation::Presentation<ReleasedSignature>;

/// One released ML-DSA-44 signature as presented beside the proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasedSignature {
    pub identifiers: RecordIdentifiers,
    pub key: Box<[u8; member_mldsa::KEY_BYTES]>,
    pub message: Word,
    pub signature: Vec<u8>,
}

/// Verifier check for `mldsa44-poseidon2-merkle-2026`: every released
/// signature verifies natively under the listed key of its verification method.
/// The proof's public blocks are exactly these messages, key encodings and the
/// term hashes of the verification methods and listed issuers, in order.
pub fn verify_released(
    signatures: &[ReleasedSignature],
    members: &[PqTrustMember],
) -> Result<RevealedInputs, Error> {
    check_count(signatures.len())?;
    let records: Vec<_> = signatures
        .iter()
        .map(|s| (&s.identifiers, member_mldsa::key_word(&s.key)))
        .collect();
    let issuers = resolve_issuers(
        &records,
        (MERKLE_ROOT, IssuerSuite::MlDsa44.name()),
        Source::Policy,
        members
            .iter()
            .map(|m| (&m.issuer, &m.verification_method, m.key_word)),
    )?;
    let mut inputs = RevealedInputs::default();
    for (s, issuer) in signatures.iter().zip(issuers) {
        let message = credential::field(s.message)?;
        if !member_mldsa::verify_message(&s.key, message, &s.signature) {
            return Err(Error::Invalid("revealed credential signature".into()));
        }
        // As for the default member's revealed mode, an exact repeat refuses
        // here and the circuit checks identity on the private openings.
        if inputs.messages.contains(&s.message) {
            return Err(Error::DuplicateCredential);
        }
        let key = member_mldsa::key_cell(&s.key).map_err(suite_error)?;
        // The suite cell encoding, as in the default member's revealed mode.
        inputs.push(
            s.message,
            suite::field_bytes(key.enc),
            &s.identifiers.verification_method,
            &issuer,
        )?;
    }
    Ok(inputs)
}

/// Released signatures of ML-DSA-44 credentials, in presentation order.
pub fn released_signatures(credentials: &[PqCredential]) -> Result<Vec<ReleasedSignature>, Error> {
    credentials
        .iter()
        .map(|c| match &c.issuer {
            PqIssuer::MlDsa44 { key, signature } => Ok(ReleasedSignature {
                identifiers: RecordIdentifiers::merkle(
                    IssuerSuite::MlDsa44.name(),
                    c.trust_member()?.verification_method,
                ),
                key: key.clone(),
                message: suite::field_bytes(c.signed_message()?),
                signature: signature.clone(),
            }),
            PqIssuer::HashBased { .. } => Err(Error::Invalid("credential suite mismatch".into())),
        })
        .collect()
}

/// Holder hash key `Poseidon2(tag, secret)`; a zero secret is refused.
pub fn holder_key(secret: Fr) -> Result<Fr, Error> {
    hbs::holder_hash_key(&secret).ok_or_else(|| Error::Invalid("holder secret".into()))
}

/// The holder key node quads to append to a credential before issuance.
pub fn holder_key_quads(subject: &str, key_node: &str, key: Fr) -> String {
    format!("<{subject}> <https://www.w3.org/2018/credentials#confidenceMethod> <{key_node}> .\n<{key_node}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .\n<{key_node}> <https://w3id.org/security#publicKeyMultibase> \"{}\" .\n", member_hbs::holder_multikey(key))
}

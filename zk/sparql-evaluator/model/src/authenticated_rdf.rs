// Issuer-authenticated RDF relation V5; zkp-14.5 runs it in a separate guest.
//! Issuer-authenticated bounded RDF queries over W3C `eddsa-rdfc-2022`, P-256 `ecdsa-rdfc-2019`,
//! ES256 `vc+jwt`, `ecdsa-sd-2023`, `bbs-2023`, `mldsa44-rdfc-2024` and
//! `eddsa-sha256-merkle-2026` credentials.
//!
//! This is relation version 5. Source for a separately pinned optional guest
//! (methods feature `authenticated-rdf`) runs this relation unchanged behind a
//! low-level host API (host feature `authenticated-rdf`).
//! It makes no conformance or performance claim. It is not a complete Data
//! Integrity processor and is not externally audited.
//!
//! # Relation
//!
//! A verifier-owned [`Request`] binds a V3 query, V3 evaluation policy, dataset
//! authority and nonce plus a bounded [`AuthorizedKey`] table and the fixed
//! [`Cryptosuite`] and [`Mapping`] profile. The private [`Witness`] holds only 1–4
//! signed credentials and a salt. There is no separately supplied query dataset.
//! For compact JWS the relation verifies the original protected and payload segments
//! under the pinned `kid` before expanding the payload with the bundled VC v2 context.
//! An integer `exp` supplies the credential's UTC `validUntil`. The relation
//! type-checks `iat` without adding it to the graph.
//! For the two selective suites it checks a base proof with `["/issuer"]`
//! mandatory pointers on private input and a derived proof with signed mandatory
//! statements on public input. ECDSA-SD allows only positive ASK witnesses
//! because the optional statement count is unsigned.
//!
//! For RDFC inputs [`evaluate`] and [`dataset_commitment`] perform these steps.
//!
//! 1. enforce byte and statement bounds before any parsing;
//! 2. parse both inputs, admitting only the default graph and rejecting triple
//!    terms and directional literals, then canonicalize each with bounded
//!    RDFC-1.0/SHA-256;
//! 3. check the canonical RDF for one blank proof node with exactly
//!    `rdf:type sec:DataIntegrityProof`, a `sec:cryptosuite` literal typed
//!    `sec:cryptosuiteString`, one IRI `sec:verificationMethod`,
//!    `sec:proofPurpose sec:assertionMethod` and at most one `dcterms:created`
//!    typed `xsd:dateTime`, with no other option. The document has one
//!    `VerifiableCredential` node and one IRI issuer. It excludes `sec:proof`,
//!    `sec:proofValue` and `vcq:verifiedIssuer` predicates;
//! 4. require the verification method to be in the table and the document issuer
//!    to equal that entry's pinned issuer;
//! 5. in [`SignatureMode::Hidden`], verify strict Ed25519, ML-DSA-44 or P-256 ECDSA over the signed message
//!    `SHA-256(config) || SHA-256(document)`; in [`SignatureMode::Revealed`],
//!    publish that signed message in the journal instead (see below).
//!
//! Verified credentials are sorted by document hash (for the Merkle suite, by the
//! salted signed message), and duplicates reject. The relation then builds the
//! input dataset ([`Mapping::VerifiedIssuerGraphs`]) from the exact hashed
//! canonical document quads, with blank nodes renamed `k{index}_{label}` so that
//! credentials never share a blank node:
//!
//! - the credential at sorted index `i` is the named graph
//!   `urn:sparq:vcq:credential:{i}`;
//! - the named graph `vcq:verifiedIssuers` holds exactly one
//!   `(graph name, vcq:verifiedIssuer, issuer)` triple per credential, where the
//!   issuer is that of the table entry whose key authenticated the credential;
//! - the default graph is the RDF merge of the credential graphs.
//!
//! V3 source capacities count each credential quad once and each issuer-graph
//! quad once, so the issuer graph adds one quad per credential to `max_triples`.
//!
//! A pattern outside `GRAPH` therefore reads all credentials together and does
//! not attribute a claim to an issuer; a query does that by joining `GRAPH ?g`
//! with the issuer graph. Literal lexical forms are copied unchanged. V3 then
//! evaluates the dataset under an internal `HolderDeclared` authority; only its
//! result is kept.
//!
//! # Merkle suite
//!
//! Under [`Cryptosuite::EddsaSha256Merkle2026`], step 2 canonicalizes only the
//! proof configuration. The document quads are not canonicalized: the guest
//! computes each quad's leaf with [`crate::merkle_suite::leaf`], requires the leaves
//! to be strictly increasing, and builds the salted root message from them, the
//! quad count, the 32-byte tree salt that follows the signature in the witness
//! `signature` bytes, and the configuration hash. Step 5 verifies (or, in revealed
//! mode, publishes) that 32-byte message. The commitment and the credential order
//! use the message in place of the document hash. Duplicate rejection uses SHA-256
//! of the quad count and root, so reissuing a document under a new salt is still a
//! duplicate; nothing published depends on that unsalted value. Blank node labels are those the issuer signed.
//!
//! # Signature modes
//!
//! [`SignatureMode::Hidden`] (the default) keeps signatures, signed messages and
//! the key-to-credential mapping private: the proof shows a valid signature from a
//! table key on every credential. [`SignatureMode::Revealed`] moves only the
//! Ed25519, P-256 RDFC or ML-DSA-44 check out of the proof. The witness then carries no signatures, and the
//! journal lists one [`SignedMessage`] per credential, in that credential order:
//! the verification method and the exact 64 signed bytes derived in-proof from
//! the canonical inputs that were mapped into the queried dataset. The verifier
//! checks the presented `proofValue`s against those messages and table keys with
//! [`check_revealed_signatures`]. Revealed mode publishes each credential's
//! document and configuration hashes and its verification method, so
//! presentations become linkable and low-entropy documents can be guessed.
//! Hidden-mode policy digests and commitments are unchanged by the mode field.
//!
//! # Commitment
//!
//! [`dataset_commitment`] is SHA-256 over a version-5 domain tag, the policy
//! digest, the salt, a `u32` credential count and, per sorted credential, the
//! 32-byte document and configuration hashes in the original V5 encoding.
//! Data Integrity signatures use Appendix A on the same RDF. The two encodings
//! can differ when literals contain U+FFFE or U+FFFF.
//! The policy digest frames the suite and mapping profile tags, every fixed bound,
//! the serialized V3 policy and the table, sorted by verification method. A
//! commitment under one policy therefore cannot stand for another. Salt reuse is
//! publicly linkable.
//!
//! # Not established
//!
//! Neither [`Provenance`] implies wallet or world completeness: the holder may
//! omit credentials. Credential status, holder binding, validity periods,
//! `created` against a clock, and DID or controller resolution are not checked.
//! The table is the verifier's only trust input.
//!
//! `created` accepts only a restricted lexical profile: positive four-digit years
//! from `0001`, whole seconds and `Z`. Other valid XML Schema 1.1
//! `dateTimeStamp` values reject as unsupported, and malformed values reject as
//! malformed. Full typed proof-option handling is left to a later integration.

#[path = "../../../../crates/sparq-vc/src/ecdsa.rs"]
mod ecdsa;
mod jwt;
#[path = "../../../../crates/sparq-vc/src/mldsa.rs"]
mod mldsa;
pub mod sd;
pub use jwt::verify_vc_jwt;

use crate::merkle_suite as merkle;
use crate::{DatasetAuthority, ProofContract, Rejected, v3};
use ed25519_dalek::{Signature, VerifyingKey};
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Quad, Term};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sparq_canon::{
    CanonicalizationLimits, canonicalize_quads_appendix_a_with, canonicalize_quads_bounded_with,
};
use std::fmt::{self, Write};

/// Wire version, distinct from V1–V3 and from historical V4 work.
pub const VERSION: u32 = 5;
/// Maximum signed credentials per witness; at least one is required.
pub const MAX_CREDENTIALS: usize = 4;
/// Maximum verifier-authorized keys in one request.
pub const MAX_AUTHORIZED_KEYS: usize = 16;
/// Standard IRI bound. Use [`Cryptosuite::iri_bytes`] for the selected suite.
pub const MAX_IRI_BYTES: usize = 512;
/// Maximum source bytes of one document input.
pub const MAX_DOCUMENT_BYTES: usize = 8_192;
/// Standard configuration bound. Use [`Cryptosuite::config_bytes`] for the selected suite.
pub const MAX_PROOF_CONFIG_BYTES: usize = 2_048;
/// Maximum document plus proof-configuration bytes across the witness.
pub const MAX_TOTAL_BYTES: usize = 32_768;
/// Maximum statements in one document.
pub const MAX_DOCUMENT_QUADS: usize = 128;
/// Maximum statements in one proof configuration before option checks.
pub const MAX_PROOF_CONFIG_QUADS: usize = 8;
/// Maximum document statements across the witness; equals the V3 default ceiling.
pub const MAX_TOTAL_QUADS: usize = 256;
// Accommodate the FPWD did:key, including a repeated Multikey fragment.
const MLDSA_IRI_BYTES: usize = 4096;
const MLDSA_CONFIG_BYTES: usize = 8192;
/// Upper bound on one tagged proof with a signature per statement and label map.
pub const MAX_SD_PROOF_BYTES: usize = 16_384;
/// Standard V5 wire ceiling, sized for ML-DSA-44. The VCQ parameter digest
/// binds this value for both Ed25519 and ML-DSA-44 RDFC.
pub const MAX_WITNESS_BYTES: usize =
    wire_capacity(Cryptosuite::Mldsa44Rdfc2024, mldsa::SIGNATURE_BYTES);
/// Selective suites can carry four tagged proofs. BBS has the larger issuer key.
pub const MAX_SD_WITNESS_BYTES: usize = wire_capacity(Cryptosuite::Bbs2023, MAX_SD_PROOF_BYTES);

// The SDK packs strings but uses one word per key or signature byte. The
// fixed margin covers length words, tags, policy, anchor, nonce, salt and padding.
const fn wire_capacity(suite: Cryptosuite, proof_bytes: usize) -> usize {
    crate::MAX_QUERY_BYTES
        + MAX_TOTAL_BYTES
        + MAX_AUTHORIZED_KEYS * (2 * suite.iri_bytes() + (1 + suite.key_bytes()) * 4)
        + MAX_CREDENTIALS * proof_bytes * 4
        + 4_096
}

// Per-input RDFC-1.0 limits. Input and output allow re-serialization escapes and
// canonical labels; exceeding them rejects and never truncates. HNDQ and
// permutation ceilings equal the V3 defaults.
/// Per-input RDFC work limits shared with disclosure adapters.
pub const RDFC_LIMITS: CanonicalizationLimits = CanonicalizationLimits {
    max_quads: MAX_DOCUMENT_QUADS,
    max_input_bytes: 2 * MAX_DOCUMENT_BYTES,
    max_output_bytes: 2 * MAX_DOCUMENT_BYTES + 4_096,
    max_hndq_calls: 64,
    max_permutation_steps: 1_048_576,
};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const VC_TYPE: &str = "https://www.w3.org/2018/credentials#VerifiableCredential";
const VC_ISSUER: &str = "https://www.w3.org/2018/credentials#issuer";
const VERIFIED_ISSUER: &str = "https://w3id.org/sparq/vcq#verifiedIssuer";
const VERIFIED_ISSUERS: &str = "https://w3id.org/sparq/vcq#verifiedIssuers";
const SEC_PROOF: &str = "https://w3id.org/security#proof";
const SEC_PROOF_VALUE: &str = "https://w3id.org/security#proofValue";
const SEC_DATA_INTEGRITY_PROOF: &str = "https://w3id.org/security#DataIntegrityProof";
const SEC_CRYPTOSUITE: &str = "https://w3id.org/security#cryptosuite";
const SEC_CRYPTOSUITE_STRING: &str = "https://w3id.org/security#cryptosuiteString";
const SEC_VERIFICATION_METHOD: &str = "https://w3id.org/security#verificationMethod";
const SEC_PROOF_PURPOSE: &str = "https://w3id.org/security#proofPurpose";
const SEC_ASSERTION_METHOD: &str = "https://w3id.org/security#assertionMethod";
const DC_CREATED: &str = "http://purl.org/dc/terms/created";
const XSD_DATE_TIME: &str = "http://www.w3.org/2001/XMLSchema#dateTime";
const EDDSA_RDFC_2022: &str = "eddsa-rdfc-2022";

/// Fixed cryptosuite profile; a holder cannot substitute another algorithm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cryptosuite {
    /// W3C `eddsa-rdfc-2022`: RDFC-1.0, SHA-256, strict Ed25519, `assertionMethod`.
    EddsaRdfc2022,
    /// `eddsa-sha256-merkle-2026`: strict Ed25519 over a salted SHA-256 Merkle root
    /// of the document quads; see [`crate::merkle_suite`].
    EddsaSha256Merkle2026,
    /// W3C P-256/SHA-256 with a compressed SEC1 issuer key.
    EcdsaRdfc2019,
    /// W3C FPWD ML-DSA-44 with SHA-256 and the empty FIPS 204 context.
    Mldsa44Rdfc2024,
    /// Compact application/vc+jwt, with an ES256 issuer key.
    VcJwtEs256,
    /// P-256 selective disclosure with a proof-scoped key.
    EcdsaSd2023,
    /// Baseline BBS over BLS12-381 and SHA-256.
    Bbs2023,
}

/// Whether issuer signatures are verified inside the proof or by the verifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignatureMode {
    /// The proof checks every signature; signatures and signed messages stay private.
    #[default]
    Hidden,
    /// The journal publishes every signed message; the verifier checks signatures.
    Revealed,
}

impl SignatureMode {
    /// The data-model identifier: `"hidden"` or `"revealed"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Revealed => "revealed",
        }
    }
}

/// Fixed mapping from verified credentials to the private V3 dataset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mapping {
    /// One named graph per sorted credential, a relation-written
    /// `vcq:verifiedIssuers` graph linking each graph name to the issuer of the
    /// table entry that authenticated it, and a default graph that is the RDF
    /// merge of the credential graphs. Blank nodes are scoped per credential.
    #[default]
    VerifiedIssuerGraphs,
}

/// One verifier-pinned key authorized for an issuer's assertions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedKey {
    /// Absolute issuer IRI that the credential's single `issuer` must equal.
    pub issuer: String,
    /// Absolute IRI the proof configuration must name; unique within a table.
    pub verification_method: String,
    /// Policy selects 32 Ed25519, 1312 ML-DSA-44, 96 BBS or 33 compressed P-256 bytes.
    pub public_key: Vec<u8>,
}

/// Complete verifier-owned policy bound into the request and commitment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Unchanged V3 source, result and canonicalization capacities.
    pub evaluation: v3::Policy,
    /// 1–16 entries; order is not significant and digests sort by method IRI.
    pub authorization: Vec<AuthorizedKey>,
    pub cryptosuite: Cryptosuite,
    pub mapping: Mapping,
    /// Defaults to [`SignatureMode::Hidden`].
    #[serde(default)]
    pub signature_mode: SignatureMode,
}

impl Policy {
    /// Creates the fixed-profile policy with default V3 capacities.
    pub fn new(authorization: Vec<AuthorizedKey>) -> Self {
        Self {
            evaluation: v3::Policy::default(),
            authorization,
            cryptosuite: Cryptosuite::EddsaRdfc2022,
            mapping: Mapping::VerifiedIssuerGraphs,
            signature_mode: SignatureMode::Hidden,
        }
    }

    /// The same policy with the given cryptosuite.
    #[must_use]
    pub fn with_cryptosuite(mut self, cryptosuite: Cryptosuite) -> Self {
        self.cryptosuite = cryptosuite;
        self
    }

    /// The same policy with the given signature mode.
    #[must_use]
    pub fn with_signature_mode(mut self, mode: SignatureMode) -> Self {
        self.signature_mode = mode;
        self
    }
}

/// Independent verifier expectations; never derive these from a presentation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub query: String,
    /// `VerifierAgreed` names a commitment from [`dataset_commitment`], not a V3 anchor.
    pub authority: DatasetAuthority,
    pub policy: Policy,
    pub nonce: [u8; 32],
}

/// One secured credential split into its signed parts.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedCredential {
    /// Unsecured document N-Quads, or the exact encoded JWS payload segment.
    pub document: String,
    /// Proof configuration N-Quads, or the exact encoded JWS protected segment.
    pub proof_config: String,
    /// Raw JWS signature, tagged CBOR for selective suites, or the ML-DSA-44, Ed25519 or P-256 signature,
    /// followed for the Merkle suite by its 32-byte tree salt. In
    /// [`SignatureMode::Revealed`] the signature is omitted (the verifier receives
    /// it instead), leaving only the salt, if any.
    pub signature: Vec<u8>,
}

impl fmt::Debug for SignedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignedCredential([REDACTED])")
    }
}

/// Private credentials and blinding; debug output redacts both.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateCredentials {
    pub credentials: Vec<SignedCredential>,
    /// Independently sampled cryptographic salt; never reuse fixture salts.
    pub salt: [u8; 32],
}

impl fmt::Debug for PrivateCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PrivateCredentials([REDACTED])")
    }
}

/// Private input; the relation builds its own query dataset and result.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    pub request: Request,
    pub dataset: PrivateCredentials,
}

/// Source assurance; neither variant implies completeness, status or holder binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provenance {
    /// Pinned-key-authenticated credentials matching the verifier's accepted commitment.
    VerifierAgreedAuthenticated,
    /// Pinned-key-authenticated credentials that the holder chose to include.
    HolderSelectedAuthenticated,
}

/// Public relation output, bound to the independently expected request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub version: u32,
    /// W3C cryptosuite identifier, checked against the verifier's policy.
    pub cryptosuite: String,
    pub request_digest: [u8; 32],
    /// Authenticated commitment; it publishes no credential count or issuer list.
    pub dataset_commitment: [u8; 32],
    pub provenance: Provenance,
    pub result: v3::CanonicalResult,
    /// Empty in [`SignatureMode::Hidden`]; one entry per credential, in the
    /// relation's credential order, in [`SignatureMode::Revealed`].
    pub signed_messages: Vec<SignedMessage>,
}

/// One credential's signed bytes, published only in [`SignatureMode::Revealed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedMessage {
    /// The verification method named by the credential's proof configuration.
    pub verification_method: String,
    /// The bytes signed: `SHA-256(canonical config) || SHA-256(canonical document)`
    /// for `eddsa-rdfc-2022`, or the 32-byte salted root message for the Merkle suite.
    pub message: Vec<u8>,
}

impl Cryptosuite {
    fn profile(self) -> &'static str {
        match self {
            Self::VcJwtEs256 => "vc+jwt:ES256:vc-v2:offline:v1",
            Self::EcdsaSd2023 => "ecdsa-sd-2023:p256:issuer:v1",
            Self::Bbs2023 => "bbs-2023:baseline:sha-256:issuer:v1",
            Self::Mldsa44Rdfc2024 => "mldsa44-rdfc-2024:rdfc-1.0:sha-256:ml-dsa-44:assertionMethod",
            Self::EcdsaRdfc2019 => "ecdsa-rdfc-2019:rdfc-1.0:sha-256:p256:assertionMethod",
            Self::EddsaRdfc2022 => "eddsa-rdfc-2022:rdfc-1.0:sha-256:ed25519-strict:assertionMethod",
            Self::EddsaSha256Merkle2026 => {
                "eddsa-sha256-merkle-2026:sha-256-merkle:comparison-keys-v1:ed25519-strict:assertionMethod"
            }
        }
    }

    /// The `cryptosuite` value its proof configurations carry.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::VcJwtEs256 => "ES256",
            Self::EcdsaSd2023 => "ecdsa-sd-2023",
            Self::Bbs2023 => "bbs-2023",
            Self::Mldsa44Rdfc2024 => mldsa::SUITE,
            Self::EcdsaRdfc2019 => "ecdsa-rdfc-2019",
            Self::EddsaRdfc2022 => EDDSA_RDFC_2022,
            Self::EddsaSha256Merkle2026 => merkle::EDDSA_SHA256_MERKLE_2026,
        }
    }

    /// Maximum authorized issuer or verification method IRI length in bytes.
    pub const fn iri_bytes(self) -> usize {
        match self {
            Self::Mldsa44Rdfc2024 => MLDSA_IRI_BYTES,
            _ => MAX_IRI_BYTES,
        }
    }

    /// Maximum proof configuration length in bytes.
    pub const fn config_bytes(self) -> usize {
        match self {
            Self::Mldsa44Rdfc2024 => MLDSA_CONFIG_BYTES,
            _ => MAX_PROOF_CONFIG_BYTES,
        }
    }

    /// Expected raw issuer public key size in bytes.
    pub const fn key_bytes(self) -> usize {
        match self {
            Self::Mldsa44Rdfc2024 => mldsa::KEY_BYTES,
            Self::EcdsaRdfc2019 | Self::EcdsaSd2023 | Self::VcJwtEs256 => 33,
            Self::Bbs2023 => 96,
            Self::EddsaRdfc2022 | Self::EddsaSha256Merkle2026 => 32,
        }
    }

    /// Maximum encoded size of the entire V5 witness for this suite.
    pub const fn max_witness_bytes(self) -> usize {
        match self {
            Self::EcdsaSd2023 | Self::Bbs2023 => MAX_SD_WITNESS_BYTES,
            _ => MAX_WITNESS_BYTES,
        }
    }

    /// Maximum witness `signature` bytes. The issuer signature in hidden mode
    /// (none in revealed mode), then the 32-byte tree salt for the Merkle suite.
    pub fn witness_bytes(self, mode: SignatureMode) -> usize {
        let signature = match (mode, self) {
            (SignatureMode::Revealed, _) => 0,
            (_, Self::Mldsa44Rdfc2024) => mldsa::SIGNATURE_BYTES,
            _ => 64,
        };
        match self {
            Self::EcdsaSd2023 | Self::Bbs2023 => MAX_SD_PROOF_BYTES,
            Self::EddsaRdfc2022
            | Self::EcdsaRdfc2019
            | Self::Mldsa44Rdfc2024
            | Self::VcJwtEs256 => signature,
            Self::EddsaSha256Merkle2026 => signature + merkle::SALT_BYTES,
        }
    }
}

impl Mapping {
    fn profile(self) -> &'static str {
        match self {
            Self::VerifiedIssuerGraphs => {
                "verified-issuer-graphs:sorted-credential-index:default-graph-merge:v2"
            }
        }
    }
}

enum IssuerKey<'a> {
    MlDsa44(&'a [u8]),
    Ed25519(VerifyingKey),
    P256(p256::ecdsa::VerifyingKey),
    Bbs(sparq_zkrdf::bbs::PublicKey),
}

impl IssuerKey<'_> {
    fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), Rejected> {
        match self {
            Self::Bbs(_) => Err(Rejected("BBS requires statement verification")),
            Self::MlDsa44(key) => mldsa::verify(key, message, signature)
                .then_some(())
                .ok_or(Rejected("ML-DSA-44 signature verification failed")),
            Self::Ed25519(key) => {
                let signature = signature.try_into()
                    .map_err(|_| Rejected("Ed25519 signature must be 64 bytes"))?;
                key.verify_strict(message, &Signature::from_bytes(signature))
                    .map_err(|_| Rejected("Ed25519 signature verification failed"))
            }
            Self::P256(key) => ecdsa::verify_p256(key, message, signature)
                .map_err(|_| Rejected("P-256 signature verification failed")),
        }
    }
}

type Entry<'a> = (&'a AuthorizedKey, IssuerKey<'a>);

fn checked_table(policy: &Policy) -> Result<Vec<Entry<'_>>, Rejected> {
    let keys = &policy.authorization;
    if policy.signature_mode == SignatureMode::Revealed
        && matches!(
            policy.cryptosuite,
            Cryptosuite::VcJwtEs256 | Cryptosuite::EcdsaSd2023 | Cryptosuite::Bbs2023
        )
    {
        return Err(Rejected("suite has no detached signature mode"));
    }
    if keys.is_empty() || keys.len() > MAX_AUTHORIZED_KEYS {
        return Err(Rejected("authorization table must hold 1 to 16 keys"));
    }
    let mut table = Vec::with_capacity(keys.len());
    for entry in keys {
        for iri in [&entry.issuer, &entry.verification_method] {
            if iri.len() > policy.cryptosuite.iri_bytes() || NamedNode::new(iri.as_str()).is_err() {
                return Err(Rejected("authorization table IRI rejected"));
            }
        }
        let key = match policy.cryptosuite {
            Cryptosuite::Mldsa44Rdfc2024 => {
                if entry.public_key.len() != mldsa::KEY_BYTES {
                    return Err(Rejected("ML-DSA-44 key must be 1312 bytes"));
                }
                IssuerKey::MlDsa44(&entry.public_key)
            }
            Cryptosuite::Bbs2023 => IssuerKey::Bbs(sd::public(&entry.public_key)?),
            Cryptosuite::EcdsaRdfc2019 | Cryptosuite::EcdsaSd2023 | Cryptosuite::VcJwtEs256 => {
                IssuerKey::P256(
                    ecdsa::compressed_p256_key(&entry.public_key)
                        .map_err(|_| Rejected("P-256 key must be compressed SEC1"))?,
                )
            }
            Cryptosuite::EddsaRdfc2022 | Cryptosuite::EddsaSha256Merkle2026 => {
                let bytes = entry
                    .public_key
                    .as_slice()
                    .try_into()
                    .map_err(|_| Rejected("Ed25519 key must be 32 bytes"))?;
                let key = VerifyingKey::from_bytes(bytes)
                    .map_err(|_| Rejected("authorized key is not a valid Ed25519 point"))?;
                if key.is_weak() {
                    return Err(Rejected("authorized key has small order"));
                }
                IssuerKey::Ed25519(key)
            }
        };
        table.push((entry, key));
    }
    table.sort_unstable_by(|a, b| a.0.verification_method.cmp(&b.0.verification_method));
    if table
        .windows(2)
        .any(|pair| pair[0].0.verification_method == pair[1].0.verification_method)
    {
        return Err(Rejected("authorization table verification methods are not unique"));
    }
    Ok(table)
}

fn frame(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn policy_digest(policy: &Policy, table: &[Entry<'_>]) -> Result<[u8; 32], Rejected> {
    let evaluation = serde_json::to_vec(&policy.evaluation)
        .map_err(|_| Rejected("authenticated evaluation policy serialization"))?;
    let mut hash = Sha256::new();
    hash.update(b"sparq:proved-evaluator:authenticated-rdf:policy:v5\0");
    frame(&mut hash, policy.cryptosuite.profile().as_bytes());
    frame(&mut hash, policy.mapping.profile().as_bytes());
    // Hidden adds nothing, so digests from before the mode field are unchanged.
    if policy.signature_mode == SignatureMode::Revealed {
        frame(&mut hash, b"signature-mode:revealed");
    }
    for bound in [
        MAX_CREDENTIALS,
        MAX_AUTHORIZED_KEYS,
        policy.cryptosuite.iri_bytes(),
        MAX_DOCUMENT_BYTES,
        policy.cryptosuite.config_bytes(),
        MAX_TOTAL_BYTES,
        MAX_DOCUMENT_QUADS,
        MAX_PROOF_CONFIG_QUADS,
        MAX_TOTAL_QUADS,
        RDFC_LIMITS.max_quads,
        RDFC_LIMITS.max_input_bytes,
        RDFC_LIMITS.max_output_bytes,
        RDFC_LIMITS.max_hndq_calls,
        RDFC_LIMITS.max_permutation_steps,
    ] {
        hash.update((bound as u64).to_le_bytes());
    }
    if matches!(
        policy.cryptosuite,
        Cryptosuite::EcdsaSd2023 | Cryptosuite::Bbs2023
    ) {
        hash.update((MAX_SD_PROOF_BYTES as u64).to_le_bytes());
    }
    if policy.cryptosuite == Cryptosuite::VcJwtEs256 {
        frame(&mut hash, &Sha256::digest(jwt::V2));
    }
    frame(&mut hash, &evaluation);
    hash.update((table.len() as u32).to_le_bytes());
    for (entry, _) in table {
        frame(&mut hash, entry.issuer.as_bytes());
        frame(&mut hash, entry.verification_method.as_bytes());
        hash.update(&entry.public_key);
    }
    Ok(hash.finalize().into())
}

fn inner_request(request: &Request) -> v3::Request {
    v3::Request {
        version: v3::VERSION,
        contract: ProofContract::ExactDataset,
        dialect: v3::Dialect::SparqSparql11GraphResultsV3,
        query: request.query.clone(),
        authority: DatasetAuthority::HolderDeclared,
        policy: request.policy.evaluation.clone(),
        nonce: request.nonce,
    }
}

/// Validates the version, embedded V3 request fields and authorization table.
///
/// # Errors
/// Rejects other versions, V3 query/nonce/policy violations, and tables that are
/// empty, oversized, hold invalid IRIs or keys, or repeat a verification method.
pub fn validate_request(request: &Request) -> Result<(), Rejected> {
    if request.version != VERSION {
        return Err(Rejected("unsupported authenticated RDF version"));
    }
    v3::validate_request(&inner_request(request))?;
    if request.policy.cryptosuite == Cryptosuite::EcdsaSd2023 {
        sd::check_query(&request.query)?;
    }
    checked_table(&request.policy).map(drop)
}

/// Hashes every request and policy field under a framed version-5 domain.
///
/// The inner V3 contract and dialect are fixed by this version and domain.
///
/// # Errors
/// Rejects requests that fail [`validate_request`].
pub fn request_digest(request: &Request) -> Result<[u8; 32], Rejected> {
    validate_request(request)?;
    let table = checked_table(&request.policy)?;
    let mut hash = Sha256::new();
    hash.update(b"sparq:proved-evaluator:authenticated-rdf:request:v5\0");
    hash.update(request.version.to_le_bytes());
    hash.update(policy_digest(&request.policy, &table)?);
    frame(&mut hash, request.query.as_bytes());
    match &request.authority {
        DatasetAuthority::HolderDeclared => hash.update([0u8]),
        DatasetAuthority::VerifierAgreed { commitment } => {
            hash.update([1u8]);
            hash.update(commitment);
        }
    }
    hash.update(request.nonce);
    Ok(hash.finalize().into())
}

/// Authenticates every credential and returns the blinded authenticated commitment.
///
/// A verifier computes this from an independently obtained credential set and
/// salt before selecting `VerifierAgreed`. The module docs list what is committed.
///
/// # Errors
/// Rejects evaluation policies outside the V3 program ceilings (with the same
/// rejection as [`validate_request`]), invalid tables, zero salt, capacity
/// violations, malformed or unsupported RDF or proof options, unauthorized
/// methods or issuers, failed signatures and duplicate canonical documents.
pub fn dataset_commitment(dataset: &PrivateCredentials, policy: &Policy) -> Result<[u8; 32], Rejected> {
    authenticate(dataset, policy, None, &mut |_| {}).map(|authenticated| authenticated.commitment)
}

/// Authenticate public evidence and return exactly the graphs used by V5,
/// in credential order. Selective suites require derived proofs here.
pub fn disclosed_documents(
    dataset: &PrivateCredentials,
    policy: &Policy,
    nonce: &[u8; 32],
) -> Result<([u8; 32], Vec<Vec<Quad>>), Rejected> {
    if policy.signature_mode != SignatureMode::Hidden {
        return Err(Rejected("disclosure requires attached proofs"));
    }
    let result = authenticate(dataset, policy, Some(nonce), &mut |_| {})?;
    Ok((result.commitment, result.documents))
}

/// Re-evaluate public credentials. Never admit private base proofs as evidence.
pub fn evaluate_disclosed(witness: &Witness) -> Result<Journal, Rejected> {
    if witness.request.policy.signature_mode != SignatureMode::Hidden {
        return Err(Rejected("disclosure requires attached proofs"));
    }
    evaluate_inner(witness, Some(&witness.request.nonce), &mut |_| {})
}

/// Authenticates the credentials and evaluates the V3 query on their input dataset.
///
/// # Errors
/// Rejects invalid requests, any authentication failure, an unequal
/// verifier-agreed commitment, and every V3 evaluation or capacity rejection.
pub fn evaluate(witness: &Witness) -> Result<Journal, Rejected> {
    evaluate_observed(witness, &mut |_| {})
}

/// The end of one stage of [`evaluate_observed`], reported only to attribute cost.
///
/// Per-credential stages are reported once per credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Request validation, the policy digest and size admission.
    Request,
    /// Parsing and canonicalizing one proof configuration and finding its key.
    ProofConfig,
    /// One document: RDFC-1.0 and SHA-256 for `eddsa-rdfc-2022`, or leaves, root
    /// and signed message for the Merkle suite, then the issuer check.
    Document,
    /// One issuer proof verification (hidden mode only).
    Signature,
    /// Sorting, the dataset commitment and the credential and issuer graphs.
    Mapping,
    /// V3 evaluation of the query over the mapped dataset.
    Query,
    /// The request digest and the journal.
    Journal,
}

/// [`evaluate`], calling `observe` at the end of each [`Phase`].
///
/// The result is identical to [`evaluate`]; `observe` cannot influence it.
///
/// # Errors
/// As [`evaluate`].
pub fn evaluate_observed(witness: &Witness, observe: &mut dyn FnMut(Phase)) -> Result<Journal, Rejected> {
    evaluate_inner(witness, None, observe)
}

fn evaluate_inner(
    witness: &Witness,
    disclosure: Option<&[u8; 32]>,
    observe: &mut dyn FnMut(Phase),
) -> Result<Journal, Rejected> {
    let request = &witness.request;
    validate_request(request)?;
    let authenticated = authenticate(&witness.dataset, &request.policy, disclosure, observe)?;
    let provenance = match &request.authority {
        DatasetAuthority::VerifierAgreed { commitment } if *commitment == authenticated.commitment => {
            Provenance::VerifierAgreedAuthenticated
        }
        DatasetAuthority::VerifierAgreed { .. } => {
            return Err(Rejected("authenticated dataset anchor mismatch"));
        }
        DatasetAuthority::HolderDeclared => Provenance::HolderSelectedAuthenticated,
    };
    // The inner V3 journal's request digest and source commitment are discarded;
    // only this outer journal binds the request and authenticated commitment.
    let inner = v3::evaluate_merged_default(
        &v3::Witness {
            request: inner_request(request),
            dataset: v3::PrivateDataset {
                nquads: authenticated.nquads,
                named_graphs: authenticated.named_graphs,
                salt: witness.dataset.salt,
            },
        },
        VERIFIED_ISSUERS,
    )?;
    if inner.version != v3::VERSION || inner.provenance != crate::Provenance::HolderDeclaredOnly {
        return Err(Rejected("internal V3 provenance mismatch"));
    }
    check_coverage(request, &inner.result)?;
    observe(Phase::Query);
    let journal = Journal {
        version: VERSION,
        cryptosuite: request.policy.cryptosuite.name().into(),
        request_digest: request_digest(request)?,
        dataset_commitment: authenticated.commitment,
        provenance,
        result: inner.result,
        signed_messages: authenticated.signed_messages,
    };
    observe(Phase::Journal);
    Ok(journal)
}

fn check_coverage(request: &Request, result: &v3::CanonicalResult) -> Result<(), Rejected> {
    if request.policy.cryptosuite == Cryptosuite::EcdsaSd2023
        && result != &v3::CanonicalResult::Ask(true)
    {
        return Err(Rejected("ecdsa-sd-2023 requires a true ASK"));
    }
    Ok(())
}

/// Checks request and authority binding after cryptographic receipt verification.
///
/// This verifies no proof. `VerifierAgreed` requires the journal commitment to
/// equal the request's authenticated commitment; both authorities require their
/// own provenance variant.
///
/// # Errors
/// Rejects other versions, substituted requests or policies, unequal
/// commitments and provenance from the other authority.
pub fn bind_journal(journal: &Journal, expected: &Request) -> Result<(), Rejected> {
    if journal.version != VERSION
        || journal.cryptosuite != expected.policy.cryptosuite.name()
        || journal.request_digest != request_digest(expected)?
    {
        return Err(Rejected("authenticated journal request mismatch"));
    }
    check_coverage(expected, &journal.result)?;
    let revealed = expected.policy.signature_mode == SignatureMode::Revealed;
    if revealed == journal.signed_messages.is_empty() {
        return Err(Rejected("authenticated journal signature mode mismatch"));
    }
    match &expected.authority {
        DatasetAuthority::VerifierAgreed { commitment } => {
            if *commitment != journal.dataset_commitment
                || journal.provenance != Provenance::VerifierAgreedAuthenticated
            {
                return Err(Rejected("authenticated journal dataset authority mismatch"));
            }
        }
        DatasetAuthority::HolderDeclared => {
            if journal.provenance != Provenance::HolderSelectedAuthenticated {
                return Err(Rejected("authenticated journal holder-selected provenance mismatch"));
            }
        }
    }
    Ok(())
}

/// Verifies presented signatures against a bound revealed-mode journal.
///
/// Call after [`bind_journal`]. `signatures` holds one raw `proofValue` per
/// journal entry, in journal order. Each is checked with the policy suite under the
/// request table key for that entry's verification method.
///
/// # Errors
/// Rejects hidden-mode requests, a count or length mismatch, methods outside the
/// table and failed signatures.
pub fn check_revealed_signatures(
    journal: &Journal,
    expected: &Request,
    signatures: &[Vec<u8>],
) -> Result<(), Rejected> {
    if expected.policy.signature_mode != SignatureMode::Revealed
        || journal.signed_messages.is_empty()
        || journal.signed_messages.len() != signatures.len()
    {
        return Err(Rejected("revealed signature count mismatch"));
    }
    let table = checked_table(&expected.policy)?;
    for (entry, signature) in journal.signed_messages.iter().zip(signatures) {
        let key = lookup(&table, &entry.verification_method)?;
        key.1.verify(&entry.message, signature)?;
    }
    Ok(())
}

fn lookup<'t>(table: &'t [Entry<'_>], method: &str) -> Result<&'t Entry<'t>, Rejected> {
    table
        .binary_search_by(|(entry, _)| entry.verification_method.as_str().cmp(method))
        .map(|index| &table[index])
        .map_err(|_| Rejected("verification method is not authorized"))
}

struct Authenticated {
    documents: Vec<Vec<Quad>>,
    commitment: [u8; 32],
    nquads: String,
    named_graphs: Vec<String>,
    signed_messages: Vec<SignedMessage>,
}

struct Verified {
    /// SHA-256 of the canonical document, or the Merkle suite's signed message.
    document_hash: [u8; 32],
    /// Unsalted document identity for duplicate rejection only: the document
    /// hash, or SHA-256 of the Merkle quad count and root.
    identity: [u8; 32],
    config_hash: [u8; 32],
    quads: Vec<Quad>,
    method: String,
    message: Vec<u8>,
}

fn authenticate(
    dataset: &PrivateCredentials,
    policy: &Policy,
    disclosure: Option<&[u8; 32]>,
    observe: &mut dyn FnMut(Phase),
) -> Result<Authenticated, Rejected> {
    // Same V3 program ceilings as `validate_request`, before any source work.
    v3::validate_policy(&policy.evaluation)?;
    let table = checked_table(policy)?;
    let policy_digest = policy_digest(policy, &table)?;
    if dataset.salt == [0; 32] {
        return Err(Rejected("authenticated dataset blinding rejected"));
    }
    admit_sizes(
        &dataset.credentials,
        policy.cryptosuite,
        policy.signature_mode,
    )?;
    observe(Phase::Request);
    let mut verified = dataset
        .credentials
        .iter()
        .map(|credential| {
            verify(
                credential,
                &table,
                policy.cryptosuite,
                policy.signature_mode,
                disclosure,
                observe,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    if verified.iter().map(|v| v.quads.len()).sum::<usize>() > MAX_TOTAL_QUADS {
        return Err(Rejected("expanded document statement capacity"));
    }
    // Duplicates compare unsalted identities, so reissuing one document under a
    // fresh salt is still a duplicate. The published order uses the salted
    // message instead: an order by unsalted identity would let a verifier compare
    // a private credential's hash with a known one's.
    let mut identities: Vec<[u8; 32]> = verified.iter().map(|v| v.identity).collect();
    identities.sort_unstable();
    verified.sort_unstable_by_key(|a| a.document_hash);
    if identities.windows(2).any(|pair| pair[0] == pair[1])
        || verified
            .windows(2)
            .any(|pair| pair[0].document_hash == pair[1].document_hash)
    {
        return Err(Rejected("duplicate authenticated credential document"));
    }
    let mut hash = Sha256::new();
    hash.update(b"sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5\0");
    hash.update(policy_digest);
    hash.update(dataset.salt);
    hash.update((verified.len() as u32).to_le_bytes());
    // Only the relation writes the issuer graph, after the checks above; a
    // credential that uses the reserved predicate has been refused. The default
    // graph is not written here: V3 builds it as the merge of the credential graphs.
    let Mapping::VerifiedIssuerGraphs = policy.mapping;
    let mut named_graphs = vec![VERIFIED_ISSUERS.to_owned()];
    let mut nquads = String::new();
    let mut signed_messages = Vec::new();
    for (scope, credential) in verified.iter().enumerate() {
        hash.update(credential.document_hash);
        hash.update(credential.config_hash);
        let issuer = &lookup(&table, &credential.method)?.0.issuer;
        let name = format!("urn:sparq:vcq:credential:{scope}");
        writeln!(
            nquads,
            "<{name}> <{VERIFIED_ISSUER}> <{issuer}> <{VERIFIED_ISSUERS}> ."
        )
        .map_err(|_| Rejected("issuer mapping serialization"))?;
        let graph = format!(" <{name}>");
        named_graphs.push(name);
        map_scoped(&mut nquads, scope, &credential.quads, &graph)?;
        if policy.signature_mode == SignatureMode::Revealed {
            signed_messages.push(SignedMessage {
                verification_method: credential.method.clone(),
                message: credential.message.clone(),
            });
        }
    }
    let authenticated = Authenticated {
        documents: if disclosure.is_some() {
            verified.into_iter().map(|v| v.quads).collect()
        } else {
            Vec::new()
        },
        commitment: hash.finalize().into(),
        nquads,
        named_graphs,
        signed_messages,
    };
    observe(Phase::Mapping);
    Ok(authenticated)
}

// N-Quads admits at most one statement per EOL-separated line, so this counts
// an upper bound without parsing. Comment-only lines only overestimate.
fn statement_bound(text: &str) -> usize {
    text.split(['\n', '\r'])
        .filter(|line| !line.trim().is_empty())
        .count()
}

fn admit_sizes(
    credentials: &[SignedCredential],
    suite: Cryptosuite,
    mode: SignatureMode,
) -> Result<(), Rejected> {
    check_rdf_sizes_with_limit(credentials, suite.config_bytes())?;
    for credential in credentials {
        if matches!(suite, Cryptosuite::EcdsaSd2023 | Cryptosuite::Bbs2023)
            && (1..=MAX_SD_PROOF_BYTES).contains(&credential.signature.len())
        {
            continue;
        }
        if credential.signature.len() != suite.witness_bytes(mode) {
            return Err(match (suite, mode) {
                (Cryptosuite::Mldsa44Rdfc2024, SignatureMode::Hidden) => {
                    Rejected("ML-DSA-44 signature must be 2420 bytes")
                }
                (Cryptosuite::EcdsaSd2023 | Cryptosuite::Bbs2023, _) => {
                    Rejected("selective proof capacity")
                }
                (Cryptosuite::EcdsaRdfc2019 | Cryptosuite::VcJwtEs256, _) => {
                    Rejected("P-256 signature must be 64 bytes")
                }
                (Cryptosuite::EddsaRdfc2022, SignatureMode::Hidden) => {
                    Rejected("Ed25519 signature must be 64 bytes")
                }
                (
                    Cryptosuite::EddsaRdfc2022 | Cryptosuite::Mldsa44Rdfc2024,
                    SignatureMode::Revealed,
                ) => Rejected("revealed mode carries no witness signature"),
                (Cryptosuite::EddsaSha256Merkle2026, _) => {
                    Rejected("Merkle proof value must be the signature (hidden mode only) and salt")
                }
            });
        }
    }
    Ok(())
}

/// Check the standard disclosure frame bounds before parsing.
/// V5 applies the same checks with the selected suite's configuration limit.
/// Signature length and proof validity are checked separately by each suite.
pub fn check_rdf_sizes(credentials: &[SignedCredential]) -> Result<(), Rejected> {
    check_rdf_sizes_with_limit(credentials, MAX_PROOF_CONFIG_BYTES)
}

fn check_rdf_sizes_with_limit(
    credentials: &[SignedCredential],
    config_bytes: usize,
) -> Result<(), Rejected> {
    if credentials.is_empty() || credentials.len() > MAX_CREDENTIALS {
        return Err(Rejected("authenticated credential count must be 1 to 4"));
    }
    let (mut bytes, mut quads) = (0, 0);
    for credential in credentials {
        if credential.document.len() > MAX_DOCUMENT_BYTES
            || credential.proof_config.len() > config_bytes
        {
            return Err(Rejected("authenticated credential input capacity"));
        }
        let statements = statement_bound(&credential.document);
        if statements > MAX_DOCUMENT_QUADS
            || statement_bound(&credential.proof_config) > MAX_PROOF_CONFIG_QUADS
        {
            return Err(Rejected("authenticated credential input capacity"));
        }
        bytes += credential.document.len() + credential.proof_config.len();
        quads += statements;
    }
    if bytes > MAX_TOTAL_BYTES || quads > MAX_TOTAL_QUADS {
        return Err(Rejected("authenticated credential total capacity"));
    }
    Ok(())
}

fn parse(text: &str, max_quads: usize) -> Result<Vec<Quad>, Rejected> {
    let mut quads = Vec::new();
    for quad in oxttl::NQuadsParser::new().for_slice(text.as_bytes()) {
        if quads.len() >= max_quads {
            return Err(Rejected("authenticated RDF statement capacity"));
        }
        let quad = quad.map_err(|_| Rejected("authenticated RDF N-Quads parse rejected"))?;
        if !quad.graph_name.is_default_graph() {
            return Err(Rejected("only the default graph is admitted"));
        }
        match &quad.object {
            Term::Triple(_) => return Err(Rejected("RDF 1.2 triple terms are not admitted")),
            Term::Literal(literal) if literal.direction().is_some() => {
                return Err(Rejected("directional language strings are not admitted"));
            }
            _ => {}
        }
        quads.push(quad);
    }
    Ok(quads)
}

struct CanonicalInput {
    quads: Vec<Quad>,
    commitment_hash: [u8; 32],
    signature_hash: [u8; 32],
}

fn canonical(text: &str, limit: usize, suite: Cryptosuite) -> Result<CanonicalInput, Rejected> {
    canonical_quads(parse(text, limit)?, limit, suite)
}

fn canonical_quads(
    input: Vec<Quad>,
    limit: usize,
    suite: Cryptosuite,
) -> Result<CanonicalInput, Rejected> {
    let rejected = |_| Rejected("bounded RDFC-1.0 canonicalization rejected");
    let legacy =
        || canonicalize_quads_bounded_with::<Sha256>(&input, &RDFC_LIMITS).map_err(rejected);
    let rdfc = suite != Cryptosuite::EddsaSha256Merkle2026;
    let signed = if rdfc {
        canonicalize_quads_appendix_a_with::<Sha256>(&input, Some(&RDFC_LIMITS))
            .map_err(rejected)?
    } else {
        legacy()?
    };
    let signature_hash = Sha256::digest(&signed).into();
    // Only these literal characters differ between the two renderers. They
    // can also change blank-node labels, so rebuild the original V5 mapping
    // from the same input quads when the encodings can differ.
    let (stored, commitment_hash) = if rdfc && input.iter().any(
        |q| matches!(&q.object, Term::Literal(l) if l.value().contains(['\u{fffe}', '\u{ffff}'])),
    ) {
        let stored = legacy()?;
        let hash = Sha256::digest(&stored).into();
        (stored, hash)
    } else {
        (signed, signature_hash)
    };
    Ok(CanonicalInput {
        quads: parse(&stored, limit)?,
        commitment_hash,
        signature_hash,
    })
}

fn signed_bytes(config_hash: &[u8; 32], document_hash: &[u8; 32]) -> [u8; 64] {
    let mut bytes = [0; 64];
    bytes[..32].copy_from_slice(config_hash);
    bytes[32..].copy_from_slice(document_hash);
    bytes
}

fn verify(
    credential: &SignedCredential,
    table: &[Entry<'_>],
    suite: Cryptosuite,
    mode: SignatureMode,
    disclosure: Option<&[u8; 32]>,
    observe: &mut dyn FnMut(Phase),
) -> Result<Verified, Rejected> {
    if suite == Cryptosuite::VcJwtEs256 {
        return jwt::verify(credential, table, observe)
            .map_err(|_| Rejected("vc+jwt ES256 verification failed"));
    }
    let config = canonical(&credential.proof_config, MAX_PROOF_CONFIG_QUADS, suite)?;
    let method = proof_method(&config.quads, suite)?;
    let (entry, key) = lookup(table, &method)?;
    observe(Phase::ProofConfig);
    let (quads, document_hash, identity, message) = match suite {
        Cryptosuite::VcJwtEs256 => unreachable!(),
        Cryptosuite::EcdsaSd2023 | Cryptosuite::Bbs2023 => {
            let document = canonical(&credential.document, MAX_DOCUMENT_QUADS, suite)?;
            let root = check_document(&document.quads, &entry.issuer)?;
            observe(Phase::Document);
            let identity = sd::verify(
                &document,
                &config,
                &credential.signature,
                key,
                root,
                disclosure,
            )?;
            observe(Phase::Signature);
            return Ok(Verified {
                document_hash: document.commitment_hash,
                identity,
                config_hash: config.commitment_hash,
                quads: document.quads,
                method,
                message: Vec::new(),
            });
        }
        Cryptosuite::EddsaRdfc2022 | Cryptosuite::EcdsaRdfc2019 | Cryptosuite::Mldsa44Rdfc2024 => {
            let document = canonical(&credential.document, MAX_DOCUMENT_QUADS, suite)?;
            let message = signed_bytes(&config.signature_hash, &document.signature_hash);
            (
                document.quads,
                document.commitment_hash,
                document.commitment_hash,
                message.to_vec(),
            )
        }
        Cryptosuite::EddsaSha256Merkle2026 => {
            // No canonicalization: the signed object is the leaf set itself.
            let quads = parse(&credential.document, MAX_DOCUMENT_QUADS)?;
            let leaves = quads
                .iter()
                .map(merkle::leaf)
                .collect::<Option<Vec<_>>>()
                .ok_or(Rejected("RDF 1.2 triple terms are not admitted"))?;
            let root = merkle::root(&leaves)
                .ok_or(Rejected("Merkle leaves must be non-empty and strictly increasing"))?;
            let salt_at = credential.signature.len() - merkle::SALT_BYTES;
            let salt: [u8; merkle::SALT_BYTES] = credential.signature[salt_at..]
                .try_into()
                .map_err(|_| Rejected("Merkle tree salt must be 32 bytes"))?;
            let message =
                merkle::signed_message(&salt, leaves.len() as u32, &root, &config.signature_hash);
            let mut identity = Sha256::new();
            identity.update((leaves.len() as u32).to_be_bytes());
            identity.update(root);
            (quads, message, identity.finalize().into(), message.to_vec())
        }
    };
    check_document(&quads, &entry.issuer)?;
    observe(Phase::Document);
    if mode == SignatureMode::Hidden {
        let signature = match suite {
            Cryptosuite::EddsaSha256Merkle2026 => &credential.signature[..64],
            _ => &credential.signature[..],
        };
        key.verify(&message, signature)?;
        observe(Phase::Signature);
    }
    Ok(Verified {
        document_hash,
        identity,
        config_hash: config.commitment_hash,
        quads,
        method,
        message,
    })
}

fn is_iri(term: &Term, iri: &str) -> bool {
    matches!(term, Term::NamedNode(node) if node.as_str() == iri)
}

fn proof_method(quads: &[Quad], suite: Cryptosuite) -> Result<String, Rejected> {
    let Some(subject @ NamedOrBlankNode::BlankNode(_)) = quads.first().map(|q| &q.subject) else {
        return Err(Rejected("proof configuration subject must be a blank node"));
    };
    if quads.iter().any(|quad| &quad.subject != subject) {
        return Err(Rejected("proof configuration must describe one proof node"));
    }
    let mut seen = [false; 5];
    let mut method = None;
    for quad in quads {
        let slot = match quad.predicate.as_str() {
            RDF_TYPE => 0,
            SEC_CRYPTOSUITE => 1,
            SEC_VERIFICATION_METHOD => 2,
            SEC_PROOF_PURPOSE => 3,
            DC_CREATED => 4,
            _ => return Err(Rejected("unsupported proof configuration option")),
        };
        if std::mem::replace(&mut seen[slot], true) {
            return Err(Rejected("duplicate proof configuration predicate"));
        }
        match (slot, &quad.object) {
            (0, object) if is_iri(object, SEC_DATA_INTEGRITY_PROOF) => {}
            (0, _) => return Err(Rejected("proof type must be DataIntegrityProof")),
            (1, Term::Literal(literal))
                if literal.value() == suite.name()
                    && literal.datatype().as_str() == SEC_CRYPTOSUITE_STRING => {}
            (1, _) => return Err(Rejected("cryptosuite must be the policy's typed cryptosuite value")),
            (2, Term::NamedNode(node)) => method = Some(node.as_str().to_owned()),
            (2, _) => return Err(Rejected("verification method must be an IRI")),
            (3, object) if is_iri(object, SEC_ASSERTION_METHOD) => {}
            (3, _) => return Err(Rejected("proof purpose must be assertionMethod")),
            (_, Term::Literal(literal)) if literal.datatype().as_str() == XSD_DATE_TIME => {
                match classify_created(literal.value()) {
                    Created::Supported => {}
                    Created::Unsupported => {
                        return Err(Rejected(
                            "created is outside the restricted whole-second UTC profile",
                        ));
                    }
                    Created::Malformed => {
                        return Err(Rejected("created is not a valid XSD 1.1 dateTimeStamp"));
                    }
                }
            }
            _ => return Err(Rejected("created must be an xsd:dateTime literal")),
        }
    }
    match method {
        Some(method) if seen[..4].iter().all(|present| *present) => Ok(method),
        _ => Err(Rejected("proof configuration is missing a required field")),
    }
}

fn check_document(quads: &[Quad], issuer: &str) -> Result<(NamedOrBlankNode, NamedNode), Rejected> {
    if quads
        .iter()
        .any(|quad| matches!(quad.predicate.as_str(), SEC_PROOF | SEC_PROOF_VALUE))
    {
        return Err(Rejected("embedded proofs are not admitted"));
    }
    if quads
        .iter()
        .any(|q| q.predicate.as_str() == VERIFIED_ISSUER)
    {
        return Err(Rejected("verifiedIssuer is reserved for the verifier"));
    }
    let mut credentials = quads
        .iter()
        .filter(|quad| quad.predicate.as_str() == RDF_TYPE && is_iri(&quad.object, VC_TYPE))
        .map(|quad| &quad.subject);
    let (Some(credential), None) = (credentials.next(), credentials.next()) else {
        return Err(Rejected("document must have exactly one VerifiableCredential node"));
    };
    let mut issuers = quads
        .iter()
        .filter(|quad| quad.subject == *credential && quad.predicate.as_str() == VC_ISSUER);
    let (Some(stated), None) = (issuers.next(), issuers.next()) else {
        return Err(Rejected("credential must have exactly one issuer"));
    };
    match &stated.object {
        Term::NamedNode(name) if name.as_str() == issuer => Ok((credential.clone(), name.clone())),
        _ => Err(Rejected(
            "credential issuer does not match the authorized issuer",
        )),
    }
}

fn map_scoped(out: &mut String, scope: usize, quads: &[Quad], graph: &str) -> Result<(), Rejected> {
    // Canonical labels start with `c14n`, so each scope prefix yields disjoint labels.
    let relabel = |node: &BlankNode| BlankNode::new_unchecked(format!("k{scope}_{}", node.as_str()));
    for quad in quads {
        let subject = match &quad.subject {
            NamedOrBlankNode::BlankNode(node) => NamedOrBlankNode::from(relabel(node)),
            subject => subject.clone(),
        };
        let object = match &quad.object {
            Term::BlankNode(node) => Term::from(relabel(node)),
            object => object.clone(),
        };
        writeln!(out, "{subject} {} {object}{graph} .", quad.predicate)
            .map_err(|_| Rejected("authenticated mapping serialization"))?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Created {
    Supported,
    Unsupported,
    Malformed,
}

fn classify_created(lexical: &str) -> Created {
    match date_time_stamp(lexical) {
        Some(true) => Created::Supported,
        Some(false) => Created::Unsupported,
        None => Created::Malformed,
    }
}

fn two_digits(text: &str) -> Option<u32> {
    let &[high, low] = text.as_bytes() else {
        return None;
    };
    (high.is_ascii_digit() && low.is_ascii_digit())
        .then(|| u32::from(high - b'0') * 10 + u32::from(low - b'0'))
}

// Recognizes the XML Schema 1.1 dateTimeStamp lexical space, which requires a
// timezone and, unlike XSD 1.0, admits year 0000 (a leap year). Returns whether
// the value is in the restricted profile: positive four-digit year from 0001,
// hour below 24, whole seconds and `Z`.
fn date_time_stamp(lexical: &str) -> Option<bool> {
    let (negative, text) = lexical
        .strip_prefix('-')
        .map_or((false, lexical), |rest| (true, rest));
    let (year, rest) = text.split_once('-')?;
    let (month, rest) = rest.split_once('-')?;
    let (day, rest) = rest.split_once('T')?;
    let (time, zone) = rest.split_at(rest.find(['Z', '+', '-'])?);
    let mut fields = time.split(':');
    let (hour, minute, second) = (fields.next()?, fields.next()?, fields.next()?);
    if fields.next().is_some() {
        return None;
    }
    let (whole, fraction) = second
        .split_once('.')
        .map_or((second, None), |(whole, fraction)| (whole, Some(fraction)));
    if year.len() < 4
        || (year.len() > 4 && year.starts_with('0'))
        || !year.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.is_some_and(|digits| digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let (month, day) = (two_digits(month)?, two_digits(day)?);
    let (hour, minute, whole) = (two_digits(hour)?, two_digits(minute)?, two_digits(whole)?);
    // Divisibility by 4, 100 and 400 survives reduction modulo 400 and negation.
    let cycle = year
        .bytes()
        .fold(0, |acc, byte| (acc * 10 + u32::from(byte - b'0')) % 400);
    let leap = cycle == 0 || (cycle % 4 == 0 && cycle % 100 != 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    let zero_fraction = fraction.is_none_or(|digits| digits.bytes().all(|byte| byte == b'0'));
    let end_of_day = hour == 24 && minute == 0 && whole == 0 && zero_fraction;
    if day == 0 || day > days || !(end_of_day || (hour < 24 && minute < 60 && whole < 60)) {
        return None;
    }
    let utc = zone == "Z";
    if !utc {
        let (sign, offset_hour, colon, offset_minute) =
            (zone.as_bytes().first()?, zone.get(1..3)?, zone.as_bytes().get(3)?, zone.get(4..)?);
        let (offset_hour, offset_minute) = (two_digits(offset_hour)?, two_digits(offset_minute)?);
        if !matches!(*sign, b'+' | b'-')
            || *colon != b':'
            || offset_minute > 59
            || offset_hour > 14
            || (offset_hour == 14 && offset_minute != 0)
        {
            return None;
        }
    }
    Some(!negative && year.len() == 4 && year != "0000" && hour < 24 && fraction.is_none() && utc)
}

#[cfg(test)]
mod tests {
    use super::{Created, classify_created};

    #[test]
    fn created_profile_separates_supported_unsupported_and_malformed() {
        for value in [
            "2023-02-24T23:36:38Z",
            "2024-02-29T00:00:00Z",
            "2000-02-29T12:00:00Z",
            "0001-01-01T00:00:00Z",
            "9999-12-31T23:59:59Z",
        ] {
            assert_eq!(classify_created(value), Created::Supported, "{value}");
        }
        // Valid XSD 1.1 dateTimeStamp values outside the restricted profile,
        // including the XSD 1.1 year zero, which is a leap year.
        for value in [
            "0000-02-29T00:00:00Z",
            "-0001-01-01T00:00:00Z",
            "10000-01-01T00:00:00Z",
            "2023-02-24T23:36:38.5Z",
            "2023-02-24T23:36:38.000Z",
            "2023-02-24T24:00:00Z",
            "2023-02-24T23:36:38+01:00",
            "2023-02-24T23:36:38-00:00",
            "2023-02-24T23:36:38+14:00",
        ] {
            assert_eq!(classify_created(value), Created::Unsupported, "{value}");
        }
        for value in [
            "",
            "2023-02-24T23:36:38",
            "2023-02-29T00:00:00Z",
            "1900-02-29T00:00:00Z",
            "2023-04-31T00:00:00Z",
            "2023-13-01T00:00:00Z",
            "2023-02-24T24:00:01Z",
            "2023-02-24T24:00:00.1Z",
            "2023-02-24T23:60:00Z",
            "2023-02-24T23:36:60Z",
            "2023-02-24T23:36:38.Z",
            "2023-02-24T23:36:38ZZ",
            "2023-02-24T23:36:38+14:01",
            "2023-02-24T23:36:38+1:00",
            "2023-02-24 23:36:38Z",
            "02023-01-01T00:00:00Z",
            "+2023-01-01T00:00:00Z",
            "123-01-01T00:00:00Z",
            "2023-1-01T00:00:00Z",
            "\u{ff12}023-02-24T23:36:38Z",
        ] {
            assert_eq!(classify_created(value), Created::Malformed, "{value}");
        }
    }
}

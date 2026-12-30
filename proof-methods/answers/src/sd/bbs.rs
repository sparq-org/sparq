//! vc-di-bbs baseline over expanded default-graph RDF. Issuance and derivation
//! use /issuer. Verification also accepts additional signed mandatory statements.
use super::*;
use shared::{BBS_BASE as BASE, BBS_DERIVED as DERIVED, public, rows, shuffled};
use sparq_zkrdf::bbs::{SecretKey, proof_gen, sign};

pub const BBS_SUITE: &str = "bbs-2023";
/// Issue a baseline BBS credential with a fresh HMAC key for blank node labels.
pub fn issue_bbs(
    doc: &[Triple],
    method: &str,
    created: Option<&str>,
    key: &SecretKey,
) -> Outcome<BaseCredential> {
    let config = configuration(method, BBS_SUITE, created)?;
    let mut hmac = [0; 32];
    OsRng.fill_bytes(&mut hmac);
    let sorted = rows(doc, &shuffled(doc, &hmac)?)?;
    let is_mandatory = mandatory(doc)?;
    let mut required = String::new();
    let mut messages = Vec::new();
    for (line, t) in &sorted {
        if is_mandatory(t) {
            required.push_str(line);
        } else {
            messages.push(line.as_bytes());
        }
    }
    let header = sign_data(&config, &[], required.as_bytes())?;
    let signature = sign(key, &header, &messages).map_err(|_| INVALID)?;
    let proof = encode(
        BASE,
        [
            Cbor::Bytes(signature.to_vec()),
            Cbor::Bytes(header),
            Cbor::Bytes(key.public_key().to_bytes().to_vec()),
            Cbor::Bytes(hmac.to_vec()),
            pointers(),
        ],
    )?;
    Ok(BaseCredential {
        document: doc.to_vec(),
        verification_method: method.into(),
        created: created.map(str::to_owned),
        proof_value: multibase(&proof),
    })
}

impl BaseCredential {
    /// Generate a randomized proof with the verifier's presentation header.
    pub fn derive_bbs(
        &self,
        presentation_header: &[u8],
        select: impl Fn(&Triple) -> bool,
    ) -> Outcome<SignedCredential> {
        let [signature, header, pk, hmac, required] =
            components(&decode(&self.proof_value)?, BASE)?;
        let key = public(pk.as_bytes().ok_or(INVALID)?)?;
        let hmac = hmac_key(&hmac, &required)?;
        let labels = shuffled(&self.document, hmac)?;
        let sorted = rows(&self.document, &labels)?;
        let is_mandatory = mandatory(&self.document)?;
        let mut revealed = Vec::new();
        let mut messages = Vec::new();
        let mut mandatory_indexes = Vec::new();
        let mut selected = Vec::new();
        let mut required = String::new();
        for (line, t) in &sorted {
            if is_mandatory(t) {
                mandatory_indexes.push(Cbor::from(revealed.len() as u64));
                required.push_str(line);
            } else {
                let index = messages.len();
                messages.push(line.as_bytes());
                if !select(t) {
                    continue;
                }
                selected.push(index);
            }
            revealed.push((*t).clone());
        }
        let config = configuration(
            &self.verification_method,
            BBS_SUITE,
            self.created.as_deref(),
        )?;
        let expected = sign_data(&config, &[], required.as_bytes())?;
        if header.as_bytes() != Some(&expected) {
            return Err(INVALID);
        }
        let signature = signature
            .as_bytes()
            .ok_or(INVALID)?
            .as_slice()
            .try_into()
            .map_err(|_| INVALID)?;
        let proof = proof_gen(
            key,
            &expected,
            presentation_header,
            &messages,
            signature,
            &selected,
        )
        .map_err(|_| INVALID)?;
        let map = compressed_map(&revealed, |id| {
            Ok(Cbor::from(*labels.get(id).ok_or(INVALID)? as u64))
        })?;
        derived(
            &revealed,
            &config,
            DERIVED,
            [
                Cbor::Bytes(proof),
                map,
                Cbor::Array(mandatory_indexes),
                Cbor::Array(selected.into_iter().map(|i| Cbor::from(i as u64)).collect()),
                Cbor::Bytes(presentation_header.to_vec()),
            ],
        )
    }
}

/// Baseline BBS bridge verifier. Supply the expected header independently.
pub struct Bbs2023<'a> {
    pub presentation_header: &'a [u8],
}

impl SelectiveDisclosureVerifier for Bbs2023<'_> {
    fn id(&self) -> &str {
        "sparq-zk-answers/bbs-2023"
    }
    fn supports(&self, suite: SdCryptosuite) -> bool {
        suite == SdCryptosuite::Bbs2023
    }
    fn verify_derived_proof(&self, p: &SdPresentation<'_>) -> Result<(), String> {
        if !self.supports(p.suite) {
            return Err("unsupported cryptosuite".into());
        }
        verify(p, self.presentation_header).map_err(|_| "invalid bbs-2023 disclosure".into())
    }
}

fn verify(p: &SdPresentation<'_>, presentation_header: &[u8]) -> Outcome<()> {
    check_config(p.proof_config, BBS_SUITE)?;
    let hash = Sha256::digest(canonical(p.proof_config)?).into();
    let key = public(p.issuer_pk)?;
    shared::check(|pairings| {
        shared::verify_bbs_view(
            p.disclosed_credential,
            &hash,
            p.derived_proof_value,
            key,
            presentation_header,
            false,
            pairings,
        )
    })
    .map_err(|_| INVALID)
}

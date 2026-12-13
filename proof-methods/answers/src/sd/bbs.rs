//! vc-di-bbs baseline over expanded default-graph RDF. Issuance and derivation
//! use /issuer. Verification also accepts additional signed mandatory statements.
use super::*;
use sparq_zkrdf::bbs::{PublicKey, SecretKey, proof_gen, proof_verify, sign};

pub const BBS_SUITE: &str = "bbs-2023";
const BASE: &[u8] = &[0xd9, 0x5d, 0x02];
const DERIVED: &[u8] = &[0xd9, 0x5d, 0x03];

// Rank multibase HMAC identifiers in lexical order. Only bN travels with a proof.
fn shuffled(doc: &[Triple], key: &[u8]) -> Outcome<HashMap<String, usize>> {
    let mut labels = pseudonyms(doc, key)?
        .into_iter()
        .map(|(id, digest)| (multibase(&digest), id))
        .collect::<Vec<_>>();
    labels.sort_unstable();
    Ok(labels
        .into_iter()
        .enumerate()
        .map(|(i, (_, id))| (id, i))
        .collect())
}

fn rows<'a>(
    doc: &'a [Triple],
    labels: &HashMap<String, usize>,
) -> Outcome<Vec<(String, &'a Triple)>> {
    ordered_with(doc, |label| {
        Ok(format!("b{}", labels.get(label).ok_or(INVALID)?))
    })
}

fn public(bytes: &[u8]) -> Outcome<PublicKey> {
    PublicKey::from_bytes(bytes.try_into().map_err(|_| INVALID)?).map_err(|_| INVALID)
}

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
        let hmac = hmac.as_bytes().filter(|k| k.len() == 32).ok_or(INVALID)?;
        if required != pointers() {
            return Err(INVALID);
        }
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
    let [proof, map, required, selected, ph] = components(p.derived_proof_value, DERIVED)?;
    if ph.as_bytes().ok_or(INVALID)? != presentation_header {
        return Err(INVALID);
    }
    let proof = proof.as_bytes().ok_or(INVALID)?;
    // Draft-15 proof encoding has three points, four fixed scalars, and
    // one more scalar for each undisclosed message.
    let extra = proof.len().checked_sub(272).ok_or(INVALID)?;
    if extra % 32 != 0 {
        return Err(INVALID);
    }
    let doc = sparq_canon::canonicalize_triples(p.disclosed_credential)
        .map_err(|_| INVALID)?
        .triples;
    let labels = expand_map(&doc, &map, index)?;
    let required = indices(&required, doc.len())?;
    let total = doc.len() - required.len() + extra / 32;
    let selected = indices(&selected, total)?;
    if selected.len() != doc.len() - required.len() {
        return Err(INVALID);
    }
    let sorted = rows(&doc, &labels)?;
    let mut mandatory_lines = String::new();
    let mut messages = vec![None; total];
    let mut disclosed = selected.into_iter();
    for (i, (line, _)) in sorted.iter().enumerate() {
        if required.binary_search(&i).is_ok() {
            mandatory_lines.push_str(line);
        } else {
            messages[disclosed.next().ok_or(INVALID)?] = Some(line.as_bytes());
        }
    }
    let header = sign_data(p.proof_config, &[], mandatory_lines.as_bytes())?;
    proof_verify(
        public(p.issuer_pk)?,
        &header,
        presentation_header,
        &messages,
        proof,
    )
    .map_err(|_| INVALID)
}

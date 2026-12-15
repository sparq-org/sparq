//! The content value of a Poseidon2 Merkle credential (MRK-35) and its
//! digest, the value that `core::credential_content::digest` computes in the
//! generated program. One construction serves the host and both circuits.

use crate::{credential::Credential, interp::Word, Error};
use sparq_merkle_suite::{poseidon as suite, Fr};
use sparq_zk::poseidon2;

/// The content value of a credential: its quad count together with its
/// unsalted quad hashes in increasing order. No salt enters it, so two
/// issuances of the same quads have one content value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ContentValue {
    pub count: usize,
    pub quad_hashes: Vec<[u8; 32]>,
}

/// The signed tree requires the signed count and strictly increasing
/// unsalted quad hashes, so the signed order is the increasing order.
pub(crate) fn content_value(credential: &Credential) -> Result<ContentValue, Error> {
    content_value_of(&credential.quads()?, credential.credential.count)
}

/// The content value of any Poseidon2 Merkle member's signed quads.
pub(crate) fn content_value_of(quads: &[oxrdf::Quad], count: u32) -> Result<ContentValue, Error> {
    if quads.len() != count as usize {
        return Err(Error::Invalid("credential quad count".into()));
    }
    let mut quad_hashes = Vec::with_capacity(quads.len());
    let mut previous = None;
    for quad in quads {
        let hash = suite::quad_hash(quad).map_err(|e| Error::Invalid(e.to_string()))?;
        if previous.is_some_and(|prior| prior >= hash) {
            return Err(Error::Invalid("credential quad order".into()));
        }
        previous = Some(hash);
        quad_hashes.push(suite::field_bytes(hash));
    }
    Ok(ContentValue {
        count: quad_hashes.len(),
        quad_hashes,
    })
}

impl ContentValue {
    /// `Poseidon2(MS26CONT, count)`, then `Poseidon2(state, quad_hash)` for
    /// each quad hash in increasing order. Equal digests for different values
    /// require a Poseidon2 collision.
    pub(crate) fn digest(&self) -> Result<Word, Error> {
        let mut state =
            poseidon2::hash(&[Fr::from(suite::CONTENT_DOMAIN), Fr::from(self.count as u64)]);
        for hash in &self.quad_hashes {
            state = poseidon2::hash(&[state, crate::statement::field(*hash)?]);
        }
        Ok(suite::field_bytes(state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{NamedNode, Term};

    fn hex(bytes: &[u8; 32]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    const IRIS: [&str; 4] = [
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
        "https://www.w3.org/2018/credentials#VerifiableCredential",
        "https://www.w3.org/2018/credentials#issuer",
        "https://www.w3.org/2018/credentials#credentialSubject",
    ];

    // Quads over the fixed IRIs that the Noir core exposes, with an unbound
    // graph cell, as [subject, predicate, object] indices into IRIS.
    const VECTOR: [[usize; 3]; 2] = [[2, 0, 1], [3, 2, 0]];

    fn vector() -> ContentValue {
        let enc = |i: usize| {
            suite::term_cell(&Term::NamedNode(NamedNode::new_unchecked(IRIS[i])), 0)
                .unwrap()
                .enc
        };
        let quad_hashes: Vec<_> = VECTOR
            .iter()
            .map(|[s, p, o]| {
                suite::field_bytes(suite::hash_quad([
                    enc(*s),
                    enc(*p),
                    enc(*o),
                    Fr::from(0u64),
                ]))
            })
            .collect();
        ContentValue {
            count: quad_hashes.len(),
            quad_hashes,
        }
    }

    #[test]
    fn digest_binds_count_order_and_every_hash() {
        let value = vector();
        let digest = value.digest().unwrap();
        let mut fewer = value.clone();
        fewer.quad_hashes.pop();
        fewer.count -= 1;
        let mut miscounted = value.clone();
        miscounted.count += 1;
        let mut reordered = value.clone();
        reordered.quad_hashes.reverse();
        let mut changed = value.clone();
        changed.quad_hashes[1][31] ^= 1;
        for other in [fewer, miscounted, reordered, changed] {
            assert_ne!(other.digest().unwrap(), digest);
        }
    }

    // Executes `core::credential_content::digest` with the pinned nargo and
    // compares it with the host digest of the same quads.
    #[test]
    #[ignore = "requires pinned nargo"]
    fn noir_digest_matches_the_host_digest() {
        let Some(gate) = crate::support::gate("noir_digest_matches_the_host_digest", &["nargo"])
        else {
            return;
        };
        let core = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk/noir-query/core")
            .canonicalize()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("Nargo.toml"),
            format!(
                "[package]\nname = \"content_pin\"\ntype = \"lib\"\nauthors = [\"sparq\"]\n\
                 [dependencies]\ncore = {{ path = {core:?} }}\n"
            ),
        )
        .unwrap();
        let cell = [
            "iri_rdf_type()",
            "iri_vc_type()",
            "iri_issuer()",
            "iri_subject()",
        ];
        let rows: Vec<String> = VECTOR
            .iter()
            .map(|[s, p, o]| format!("[{}, {}, {}, padding()]", cell[*s], cell[*p], cell[*o]))
            .collect();
        let digest = vector().digest().unwrap();
        // A third, nonzero row beyond the count must not enter the digest.
        std::fs::write(
            dir.path().join("src/lib.nr"),
            format!(
                "use core::term::{{iri_rdf_type, iri_vc_type, iri_issuer, iri_subject, padding}};\n\
                 #[test]\nfn digest_matches_the_host() {{\n    \
                 let quads = [{}, [iri_issuer(), iri_issuer(), iri_issuer(), padding()]];\n    \
                 assert(core::credential_content::digest(quads, {}) == 0x{});\n}}\n",
                rows.join(", "),
                VECTOR.len(),
                hex(&digest)
            ),
        )
        .unwrap();
        let out = crate::support::live_tool(&gate, "nargo")
            .args(["test", "--program-dir"])
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        crate::support::complete(gate);
    }
}

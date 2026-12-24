//! Checks an `x5c` certificate chain from the attestation service's key set
//! or token header (leaf first, standard base64 DER) up to a pinned root.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use der::{Decode, Encode};
use ring::signature::{
    RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_2048_8192_SHA384, RsaPublicKeyComponents,
};
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::traits::PublicKeyParts;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;

/// SHA-256 of the DER of "Microsoft Root Certificate Authority 2011"
/// (SHA-1 thumbprint 8f43288ad272f3103b6fb1428485ea3014c0bcfe).
pub const MICROSOFT_ROOT_2011_SHA256: &str =
    "847df6a78497943f27fc72eb93f9a637320a02b561d0a91b09e87a7807ed7c61";

const SHA256_RSA: &str = "1.2.840.113549.1.1.11";
const SHA384_RSA: &str = "1.2.840.113549.1.1.12";

/// One certificate of a checked chain.
#[derive(Clone, Debug)]
pub struct Link {
    pub subject: String,
    pub issuer: String,
    pub signature_algorithm: &'static str,
    pub key_bits: usize,
    pub not_after: String,
}

fn rsa_key(cert: &Certificate) -> Result<rsa::RsaPublicKey, String> {
    let spki = cert
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();
    rsa::RsaPublicKey::from_pkcs1_der(spki).map_err(|e| format!("certificate key is not RSA: {e}"))
}

/// Checks that each certificate is signed by the next with RSA PKCS#1 v1.5,
/// that the last is self-signed with DER SHA-256 `root_sha256` (hex), and
/// that the leaf's key has modulus `n` and exponent `e` (big-endian).
/// Validity periods and extensions are not checked.
///
/// # Errors
/// Malformed certificates, a broken signature, another root or leaf key.
pub fn check(x5c: &[String], root_sha256: &str, n: &[u8], e: &[u8]) -> Result<Vec<Link>, String> {
    let ders: Vec<Vec<u8>> = x5c
        .iter()
        .map(|c| STANDARD.decode(c).map_err(|e| format!("x5c base64: {e}")))
        .collect::<Result<_, _>>()?;
    let certs: Vec<Certificate> = ders
        .iter()
        .map(|d| Certificate::from_der(d).map_err(|e| format!("x5c DER: {e}")))
        .collect::<Result<_, _>>()?;
    let root = ders.last().ok_or("empty x5c chain")?;
    let root_hash: String = Sha256::digest(root)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if root_hash != root_sha256 {
        return Err(format!("chain ends at another root ({root_hash})"));
    }
    let mut links = Vec::new();
    for (i, cert) in certs.iter().enumerate() {
        let signer = rsa_key(certs.get(i + 1).unwrap_or(cert))?;
        let (algorithm, name) = match cert.signature_algorithm.oid.to_string().as_str() {
            SHA256_RSA => (&RSA_PKCS1_2048_8192_SHA256, "sha256WithRSAEncryption"),
            SHA384_RSA => (&RSA_PKCS1_2048_8192_SHA384, "sha384WithRSAEncryption"),
            other => {
                return Err(format!(
                    "unsupported certificate signature algorithm {other}"
                ));
            }
        };
        let tbs = cert.tbs_certificate.to_der().map_err(|e| e.to_string())?;
        let (sn, se) = (signer.n().to_bytes_be(), signer.e().to_bytes_be());
        RsaPublicKeyComponents { n: &sn, e: &se }
            .verify(algorithm, &tbs, cert.signature.raw_bytes())
            .map_err(|_| format!("certificate {i} signature does not verify"))?;
        links.push(Link {
            subject: cert.tbs_certificate.subject.to_string(),
            issuer: cert.tbs_certificate.issuer.to_string(),
            signature_algorithm: name,
            key_bits: rsa_key(cert)?.size() * 8,
            not_after: cert.tbs_certificate.validity.not_after.to_string(),
        });
    }
    let leaf = rsa_key(&certs[0])?;
    let strip = |b: &[u8]| {
        b.iter()
            .skip_while(|x| **x == 0)
            .copied()
            .collect::<Vec<u8>>()
    };
    if leaf.n().to_bytes_be() != strip(n) || leaf.e().to_bytes_be() != strip(e) {
        return Err("chain leaf is not the signing key".into());
    }
    Ok(links)
}

#[cfg(test)]
mod tests {
    /// Checks every key of a saved `<instance>/certs` document named by
    /// `SPARQ_VBS_CERTS`; skipped when unset.
    #[test]
    fn saved_key_set_chains() {
        let Ok(path) = std::env::var("SPARQ_VBS_CERTS") else {
            return;
        };
        let set: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let jwks = sparq_vcq_tee::azure_vbs::Jwks::from_json(set.to_string().as_bytes()).unwrap();
        let mut chained = 0;
        for key in set["keys"].as_array().unwrap() {
            let x5c: Vec<String> = key["x5c"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_str().unwrap().into())
                .collect();
            let (n, e) = jwks.rsa_key(key["kid"].as_str().unwrap()).unwrap();
            match super::check(&x5c, super::MICROSOFT_ROOT_2011_SHA256, n, e) {
                Ok(links) => {
                    eprintln!("{links:#?}");
                    chained += 1;
                }
                Err(error) => eprintln!("{}: {error}", key["kid"]),
            }
        }
        assert!(chained > 0);
    }
}

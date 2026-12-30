//! X.509 checks shared by the verifiers whose evidence carries a certificate chain.

use der::Decode;
use rustls_pki_types::{CertificateDer, SignatureVerificationAlgorithm, UnixTime};
use webpki::Error;
use x509_cert::{Certificate, ext::pkix::KeyUsage};

use crate::Rejected;

/// Validates the path from `leaf` through `intermediates` to `root` at
/// `unix_seconds`, accepting only certificate signatures in `algorithms`.
/// `expired` is the rejection for a certificate outside its validity period.
/// Key usage is not checked; see [`key_usage`].
///
/// # Errors
/// A malformed certificate, or a path that does not verify.
pub fn validate_path(
    algorithms: &[&dyn SignatureVerificationAlgorithm],
    root: &[u8],
    intermediates: &[Vec<u8>],
    leaf: &[u8],
    unix_seconds: u64,
    expired: &'static str,
) -> Result<(), Rejected> {
    let root = CertificateDer::from(root);
    let anchor = webpki::anchor_from_trusted_cert(&root)
        .map_err(|_| Rejected("malformed trusted root certificate"))?;
    let intermediates: Vec<CertificateDer<'_>> = intermediates
        .iter()
        .map(|der| CertificateDer::from(der.as_slice()))
        .collect();
    let leaf = CertificateDer::from(leaf);
    let leaf =
        webpki::EndEntityCert::try_from(&leaf).map_err(|_| Rejected("malformed certificate"))?;
    leaf.verify_for_usage(
        algorithms,
        &[anchor],
        &intermediates,
        UnixTime::since_unix_epoch(std::time::Duration::from_secs(unix_seconds)),
        AnyExtendedKeyUsage,
        None,
        None,
    )
    .map(|_| ())
    .map_err(|error| {
        Rejected(match error {
            Error::CertExpired { .. } | Error::CertNotValidYet { .. } => expired,
            Error::PathLenConstraintViolated => {
                "attestation chain exceeds a path length constraint"
            }
            Error::UnsupportedCriticalExtension => {
                "attestation certificate has an unsupported critical extension"
            }
            Error::InvalidSignatureForPublicKey => "certificate signature does not verify",
            _ => "attestation certificate chain does not verify",
        })
    })
}

/// Attestation certificates assign no meaning to extended key usage, so any
/// well-formed list is accepted.
struct AnyExtendedKeyUsage;

impl webpki::ExtendedKeyUsageValidator for AnyExtendedKeyUsage {
    fn validate(&self, purposes: webpki::KeyPurposeIdIter<'_, '_>) -> Result<(), Error> {
        for purpose in purposes {
            purpose?;
        }
        Ok(())
    }
}

/// The key usage that `cert` states, or `None`.
///
/// # Errors
/// A malformed extension.
pub fn key_usage(cert: &Certificate) -> Result<Option<KeyUsage>, Rejected> {
    let Some(extensions) = &cert.tbs_certificate.extensions else {
        return Ok(None);
    };
    extensions
        .iter()
        .find(|ext| ext.extn_id == const_oid::db::rfc5280::ID_CE_KEY_USAGE)
        .map(|ext| {
            KeyUsage::from_der(ext.extn_value.as_bytes())
                .map_err(|_| Rejected("malformed certificate key usage"))
        })
        .transpose()
}

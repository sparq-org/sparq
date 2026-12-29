//! Shared by the JOSE and credential issuers so they sign the same bytes.

use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::Curve;
use sha2::{Digest, Sha256};

/// Sign the exact ES256 message bytes with the same nonce input as earlier issuers.
pub fn sign(key: &SigningKey, message: &[u8]) -> Signature {
    sign_digest(key, &Sha256::digest(message).into())
}

fn sign_digest(key: &SigningKey, digest: &[u8; 32]) -> Signature {
    use p256::elliptic_curve::zeroize::Zeroizing;
    use p256::{NistP256, NonZeroScalar};
    use rfc6979::ByteArray;

    // ECDSA 0.16 seeded RFC 6979 with the full digest, even above the order.
    // Keep that seed and let the new curve library perform the signing.
    let secret = Zeroizing::new(key.to_bytes());
    let nonce: Zeroizing<[u8; 32]> = Zeroizing::new(
        rfc6979::generate_k::<Sha256, _>(
            ByteArray::from_slice(&secret),
            ByteArray::from_slice(NistP256::ORDER.to_be_bytes().as_ref()),
            digest.into(),
            &[],
        )
        .into(),
    );
    let k = Zeroizing::new(NonZeroScalar::from_repr((*nonce).into()).unwrap());
    ecdsa::hazmat::sign_prehashed(key.as_nonzero_scalar(), &k, digest)
        .expect("valid ES256 signature")
        .0
}

#[test]
fn nonce_uses_the_full_digest() {
    use base64::Engine as _;
    use p256::ecdsa::signature::hazmat::PrehashVerifier;

    let key = SigningKey::from_slice(&[7; 32]).unwrap();
    let digest = [0xff; 32];
    let sig = sign_digest(&key, &digest);
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sig.to_bytes()),
        "7x8XDqQfroCkpXjdwybTQqprIYQEMT59B1fyBs9P145hjLHK8TwIOW-_vyOhkkD1IX_xF2cs0qW9746IDsU5Xw"
    );
    key.verifying_key().verify_prehash(&digest, &sig).unwrap();
}

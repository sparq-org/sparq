//! ECDSA bytes from the original Data Integrity bridge.

use p256::ecdsa::signature::{
    hazmat::{PrehashSigner, PrehashVerifier},
    Signer,
};
use p256::elliptic_curve::zeroize::ZeroizeOnDrop;
use sparq_vc::{ecdsa::Error, verify_ecdsa_hash_data};

fn bytes(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

fn check_key<T: ZeroizeOnDrop + std::fmt::Debug>(key: &T, other: &T) {
    assert!(std::mem::needs_drop::<T>());
    assert_eq!(format!("{key:?}"), format!("{other:?}"));
    assert!(format!("{key:?}").ends_with(" { .. }"));
}

fn check_bridge(
    compressed: &[u8],
    uncompressed: &[u8],
    hash_data: &[u8],
    high: &[u8],
    low: &[u8],
    der: &[u8],
) {
    for key in [compressed, uncompressed] {
        for sig in [high, low] {
            verify_ecdsa_hash_data(key, hash_data, sig).unwrap();
        }
        let mut changed = hash_data.to_vec();
        changed[0] ^= 1;
        for bad in [&changed[..], &hash_data[1..], &[hash_data, &[0]].concat()] {
            assert_eq!(
                verify_ecdsa_hash_data(key, bad, high),
                Err(Error::VerificationFailed)
            );
        }
    }

    let verify = |sig| verify_ecdsa_hash_data(compressed, hash_data, sig);
    let mut zero_r = high.to_vec();
    zero_r[..high.len() / 2].fill(0);
    let mut zero_s = high.to_vec();
    zero_s[high.len() / 2..].fill(0);
    for bad in [der, &high[1..], &[high, &[0]].concat(), &zero_r, &zero_s] {
        assert_eq!(verify(bad), Err(Error::MalformedSignature));
    }

    let mut off_curve = uncompressed.to_vec();
    off_curve[1..].fill(0);
    for bad in [
        &[0][..],
        &off_curve,
        &compressed[1..],
        &[uncompressed, &[0]].concat(),
    ] {
        assert_eq!(
            verify_ecdsa_hash_data(bad, hash_data, high),
            Err(Error::MalformedPublicKey)
        );
    }
}

#[test]
fn p256_rfc6979_and_data_integrity_bytes() {
    use p256::{
        ecdsa::{Signature, SigningKey, VerifyingKey},
        SecretKey,
    };

    let compressed = bytes("031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e");
    let uncompressed = bytes(concat!(
        "041e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e",
        "a46c311c4e2ff40dd96a3653e6e45445d32dfe486eced75c7a90c6a18881c0a3",
    ));
    let data = [1; 64];
    let prehash = bytes("7c8975e1e60a5c8337f28edf8c33c3b180360b7279644a9bc1af3c51e6220bf5");
    let high = bytes(concat!(
        "b94826e1eb8584c88ca8d5cefae63c7ddca032362516c1dbf3a20118bcdf2712",
        "d0876d85ad95ff703e404a412d2f8f22c25ff51d93cf9e72f333d0d2f8b3fe85",
    ));
    let low = bytes(concat!(
        "b94826e1eb8584c88ca8d5cefae63c7ddca032362516c1dbf3a20118bcdf2712",
        "2f789279526a0090c1bfb5bed2d070dcfa870590134800120085f9f003af26cc",
    ));
    let der = bytes(concat!(
        "3046022100b94826e1eb8584c88ca8d5cefae63c7ddca032362516c1dbf3a20118bcdf2712",
        "022100d0876d85ad95ff703e404a412d2f8f22c25ff51d93cf9e72f333d0d2f8b3fe85",
    ));

    let key = SigningKey::from_slice(&[7; 32]).unwrap();
    for encoding in [&compressed, &uncompressed] {
        assert_eq!(
            &VerifyingKey::from_sec1_bytes(encoding).unwrap(),
            key.verifying_key()
        );
    }
    assert!(VerifyingKey::from_sec1_bytes(&[0]).is_err());
    let sig: Signature = key.sign(&data);
    assert_eq!(&sig.to_bytes()[..], high);
    let prehashed: Signature = key.sign_prehash(&prehash).unwrap();
    assert_eq!(prehashed, sig);
    key.verifying_key().verify_prehash(&prehash, &sig).unwrap();
    assert!(key.verifying_key().verify_prehash(&data, &sig).is_err());
    assert_eq!(sig.to_der().as_bytes(), der);
    assert_eq!(Signature::from_der(&der).unwrap(), sig);
    assert!(Signature::from_der(&der[..der.len() - 1]).is_err());
    assert!(Signature::from_der(&[&der[..], &[0]].concat()).is_err());
    let low_output: Signature = key.sign(&[0; 64]);
    assert_eq!(
        hex::encode(low_output.to_bytes()),
        concat!(
            "b6dd9cc8813af8d78a7a6cbd36cb14bc8728df9fe0140dcba3e17fb6b90ae19a",
            "158a84934b2ffb16813b93826bf5a6316a27376d0184d68c7896e676cb912d79",
        )
    );
    check_bridge(&compressed, &uncompressed, &data, &high, &low, &der);

    for bad in [&[0; 32][..], &[7; 23], &[7; 33], &[0xff; 32]] {
        assert!(SigningKey::from_slice(bad).is_err());
        assert!(SecretKey::from_slice(bad).is_err());
    }
    check_key(&key, &SigningKey::from_slice(&[8; 32]).unwrap());
    check_key(
        &SecretKey::from_slice(&[7; 32]).unwrap(),
        &SecretKey::from_slice(&[8; 32]).unwrap(),
    );
}

#[test]
fn p384_rfc6979_and_data_integrity_bytes() {
    use p384::{
        ecdsa::{Signature, SigningKey, VerifyingKey},
        SecretKey,
    };

    let compressed = bytes("03b01bfc4a2d7fe2095e6627cc5caf9abd153d5b551fe7f6da615da9d1bfd101e8d191e85902c0a34eaa3a16e666880b73");
    let uncompressed = bytes(concat!(
        "04b01bfc4a2d7fe2095e6627cc5caf9abd153d5b551fe7f6da615da9d1bfd101e8d191e85902c0a34eaa3a16e666880b73",
        "059f658c4d6a6e57c0959de80109b0fa6b56bd63d1d5701a93d15322f2267a15526641c60cd07c912a6df58aa993d89b",
    ));
    let data = [0; 96];
    let prehash = bytes("f57bb7ed82c6ae4a29e6c9879338c592c7d42a39135583e8ccbe3940f2344b0eb6eb8503db0ffd6a39ddd00cd07d8317");
    let high = bytes(concat!(
        "6fde081688d28baf1ea8f2593915f499876f068a8fa574b21be74833127d4602ce75f720891c445af75930aad6283aa6",
        "dd203fd0330527faaf83d9f7e36b54c71d1e8c1e45fd5708c6b51da3d20abf72aa95d3b4f69965bcfc8ce89c7f8f8352",
    ));
    let low = bytes(concat!(
        "6fde081688d28baf1ea8f2593915f499876f068a8fa574b21be74833127d4602ce75f720891c445af75930aad6283aa6",
        "22dfc02fccfad805507c26081c94ab38e2e173e1ba02a8f700ae2fde222c6e6cad8439fd521741bdf05f30ce4d35a621",
    ));
    let der = bytes(concat!(
        "306502306fde081688d28baf1ea8f2593915f499876f068a8fa574b21be74833127d4602ce75f720891c445af75930aad6283aa602",
        "3100dd203fd0330527faaf83d9f7e36b54c71d1e8c1e45fd5708c6b51da3d20abf72aa95d3b4f69965bcfc8ce89c7f8f8352",
    ));

    let key = SigningKey::from_slice(&[7; 48]).unwrap();
    for encoding in [&compressed, &uncompressed] {
        assert_eq!(
            &VerifyingKey::from_sec1_bytes(encoding).unwrap(),
            key.verifying_key()
        );
    }
    assert!(VerifyingKey::from_sec1_bytes(&[0]).is_err());
    let sig: Signature = key.sign(&data);
    assert_eq!(&sig.to_bytes()[..], high);
    let prehashed: Signature = key.sign_prehash(&prehash).unwrap();
    assert_eq!(prehashed, sig);
    key.verifying_key().verify_prehash(&prehash, &sig).unwrap();
    assert!(key.verifying_key().verify_prehash(&data, &sig).is_err());
    assert_eq!(sig.to_der().as_bytes(), der);
    assert_eq!(Signature::from_der(&der).unwrap(), sig);
    assert!(Signature::from_der(&der[..der.len() - 1]).is_err());
    assert!(Signature::from_der(&[&der[..], &[0]].concat()).is_err());
    let low_output: Signature = key.sign(&[1; 96]);
    assert_eq!(hex::encode(low_output.to_bytes()), concat!(
        "94fb25a6af1e1fcbb9a659b03a251909424250b366b51dc2ea573dde49046c946cae5a670f85eebec9e7cbc36db00b1e",
        "0412b30109577d11fcaaf576cbc285f471187ffe8e1e12794a2df6340bbc4c35ca0107fa2c7241de7aaf85353a619058",
    ));
    check_bridge(&compressed, &uncompressed, &data, &high, &low, &der);

    for bad in [&[0; 48][..], &[7; 23], &[7; 49], &[0xff; 48]] {
        assert!(SigningKey::from_slice(bad).is_err());
        assert!(SecretKey::from_slice(bad).is_err());
    }
    check_key(&key, &SigningKey::from_slice(&[8; 48]).unwrap());
    check_key(
        &SecretKey::from_slice(&[7; 48]).unwrap(),
        &SecretKey::from_slice(&[8; 48]).unwrap(),
    );
}

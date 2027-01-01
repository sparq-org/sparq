//! One use per period without a name: the number that a holder of a set shows in the
//! circuits `holder_set_once_d{D}` of `zk/compose`.
//!
//! A proof of `holder_set_d{D}` says "I am one of these holders" and nothing else, so a
//! verifier can't count how often one of them comes back. Here the holder also shows a
//! *nullifier*, a hash of the holder's secret and an *epoch*. The epoch names the verifier
//! and a period, so a holder has one number per period, and different numbers for different
//! verifiers and periods, which nobody without the secret can connect.
//!
//! The verifier computes the epoch itself, compares it with the public input, checks the
//! proof, and records the number. A number that was recorded before is refused. The store is
//! the caller's: `sparq_zk_compose::verifier::SeenNonces` keeps such numbers.
//!
//! # Limits
//! - One use per *key*. The number says nothing about a credential: two credentials for one
//!   key share the use, and a holder with two keys in the set has two.
//! - Whoever learns a holder's secret can compute every number the holder has shown.
//! - The circuits are not externally audited (sq-qhy4).

use ark_ff::PrimeField;

use crate::field::Fr;
use crate::poseidon2;
use crate::sig::{in_circuit_holder_witness, SecretKey};

pub(crate) const DOMAIN_NULLIFIER: u64 = 0x5a4b_5349_475f_4e46; // "ZKSIG_NF"
pub(crate) const DOMAIN_EPOCH: u64 = 0x5a4b_5349_475f_4e45; // "ZKSIG_NE"
pub(crate) const DOMAIN_CREDENTIAL: u64 = 0x5a4b_5349_475f_4e43; // "ZKSIG_NC"

/// The public input `epoch`: which verifier, and which period.
///
/// `verifier` is what names the verifier to its users, such as the origin of its website.
/// `period` is any text that changes when a holder may come back, such as `2027-01-31`.
pub fn epoch(verifier: &str, period: &str) -> Fr {
    let mut input = vec![Fr::from(DOMAIN_EPOCH)];
    for text in [verifier, period] {
        // The length first, so that no text can move from one part to the other.
        input.push(Fr::from(text.len() as u64));
        input.extend(text.as_bytes().chunks(31).map(Fr::from_be_bytes_mod_order));
    }
    poseidon2::hash(&input)
}

/// The number that this holder shows in this epoch: `Poseidon2([ZKSIG_NF, secret, epoch])`.
///
/// `None` for the secret of the neutral point, for which no circuit makes a proof either.
pub fn nullifier(holder: &SecretKey, epoch: &Fr) -> Option<Fr> {
    let secret = in_circuit_holder_witness(holder)?.hsk;
    Some(poseidon2::hash(&[
        Fr::from(DOMAIN_NULLIFIER),
        secret,
        *epoch,
    ]))
}

/// The number that a credential has in this epoch, for the circuit `unlinkable_delegated_*`:
/// `Poseidon2([ZKSIG_NC, credential, epoch])`. `credential` is the message that the issuer
/// signed.
///
/// A delegate doesn't know the secret of the holder, so [`nullifier`] is not for them. The
/// issuer and everybody else who knows the credential can compute this number.
pub fn credential_nullifier(credential: &Fr, epoch: &Fr) -> Fr {
    poseidon2::hash(&[Fr::from(DOMAIN_CREDENTIAL), *credential, *epoch])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::field_to_hex;

    fn holder(seed: u64) -> SecretKey {
        SecretKey::from_seed(seed)
    }

    #[test]
    fn a_holder_has_one_number_per_verifier_and_period() {
        let day = epoch("https://shop.example", "2027-01-31");
        let first = nullifier(&holder(102), &day);
        assert!(first.is_some());
        assert_eq!(first, nullifier(&holder(102), &day));
        for other in [
            nullifier(&holder(103), &day),
            nullifier(&holder(102), &epoch("https://shop.example", "2027-02-01")),
            nullifier(&holder(102), &epoch("https://bank.example", "2027-01-31")),
        ] {
            assert!(other.is_some());
            assert_ne!(first, other);
        }
    }

    #[test]
    fn no_text_moves_between_verifier_and_period() {
        assert_ne!(epoch("ab", "c"), epoch("a", "bc"));
        assert_ne!(epoch("", "a"), epoch("a", ""));
        // A text of more than one field, and one that differs only in a leading zero byte.
        let long = "https://a-shop-with-a-long-name.example/";
        assert!(long.len() > 31);
        assert_ne!(epoch(long, "1"), epoch(&long[..long.len() - 1], "1"));
        assert_ne!(epoch("a", "b"), epoch("\0a", "b"));
    }

    /// The same values as in `zk/compose/compose_core/src/tests.nr`.
    #[test]
    fn known_answers_for_the_circuit() {
        let epoch = epoch("https://shop.example", "2027-01-31");
        assert_eq!(
            field_to_hex(&epoch),
            "0x1ba91f645aeff03888f247259588fc1c9df5f13d3a5c09814b5fca4b714e8d33"
        );
        let number = nullifier(&holder(102), &epoch).unwrap();
        assert_eq!(
            field_to_hex(&number),
            "0x0e13756d86ae23e50c11cab5faeaa3a56ac043e8f10af8b2664d962edf6ea24d"
        );
    }
    #[test]
    fn a_credential_has_one_number_per_period() {
        let day = epoch("https://shop.example", "2027-01-31");
        let first = credential_nullifier(&Fr::from(5u64), &day);
        assert_ne!(first, credential_nullifier(&Fr::from(6u64), &day));
        assert_ne!(
            first,
            credential_nullifier(
                &Fr::from(5u64),
                &epoch("https://shop.example", "2027-02-01")
            )
        );
        // The number of a holder is made of two fields in the same way, under another tag.
        let digest = [DOMAIN_NULLIFIER, DOMAIN_CREDENTIAL]
            .map(|tag| poseidon2::hash(&[Fr::from(tag), Fr::from(5u64), day]));
        assert_ne!(digest[0], first);
        assert_eq!(digest[1], first);
    }
}

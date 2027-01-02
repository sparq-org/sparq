//! Acting for the holder of a credential: what the holder signs for a delegate, as the circuit
//! `unlinkable_delegated_*` of `zk/compose` checks it.
//!
//! The holder names the key of the delegate and the terms: the only verifier or each one, the
//! last moment, and the predicates that may be shown. The message also contains the one that the
//! issuer signed, so a delegation is for one credential. `sparq_zk_unlinkable::delegated` makes
//! and checks delegations. The circuit is not externally audited (sq-qhy4).

use ark_ff::PrimeField;

use crate::field::Fr;
use crate::poseidon2;

pub(crate) const DOMAIN_DELEGATION: u64 = 0x5a4b_5349_475f_4447; // "ZKSIG_DG"
pub(crate) const DOMAIN_VERIFIER: u64 = 0x5a4b_5349_475f_564e; // "ZKSIG_VN"

/// The name of a verifier, such as the origin of its website, as one number.
pub fn verifier_name(verifier: &str) -> Fr {
    let mut input = vec![
        Fr::from(DOMAIN_VERIFIER),
        // The length first, so that a zero at the end makes another name.
        Fr::from(verifier.len() as u64),
    ];
    let bytes = verifier.as_bytes().chunks(31);
    input.extend(bytes.map(Fr::from_be_bytes_mod_order));
    poseidon2::hash(&input)
}

/// What the holder signs. `credential` is the message that the issuer signed, and `delegate`
/// the digest of the delegate's key ([`holder_key_digest`](crate::sig::holder_key_digest)).
///
/// The terms are the [`verifier_name`] or zero for each verifier, the last moment in seconds
/// since 1970, one if every claim may be shown or else zero, and the encoding of four
/// predicates.
pub fn delegation_message(credential: &Fr, delegate: &Fr, terms: &[Fr; 7]) -> Fr {
    let mut input = vec![Fr::from(DOMAIN_DELEGATION), *credential, *delegate];
    input.extend(terms);
    poseidon2::hash(&input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn different_names_give_different_numbers() {
        let long = "https://cars.example/a/rather/long/address/of/a/website";
        let names = ["", "\0", "a", "\0a", "a\0", &long[..31], &long[..32], long];
        let numbers: HashSet<Fr> = names.map(verifier_name).into();
        assert_eq!(numbers.len(), names.len());
        let expected = [DOMAIN_VERIFIER, 2, 0x6162].map(Fr::from);
        assert_eq!(verifier_name("ab"), poseidon2::hash(&expected));
    }

    #[test]
    fn every_part_of_a_delegation_is_signed() {
        let numbers = |changed: Option<usize>| -> Vec<Fr> {
            let number = |i| Fr::from(i as u64 + u64::from(changed == Some(i)) * 100);
            (1..10).map(number).collect()
        };
        let message = |changed| {
            let n = numbers(changed);
            delegation_message(&n[0], &n[1], n[2..].try_into().unwrap())
        };
        let mut all = vec![Fr::from(DOMAIN_DELEGATION)];
        all.extend(numbers(None));
        assert_eq!(message(None), poseidon2::hash(&all));
        let messages: HashSet<Fr> = (1..10).map(|i| message(Some(i))).collect();
        assert_eq!(messages.len(), 9);
        assert!(!messages.contains(&message(None)));
    }
}

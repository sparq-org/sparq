//! Per-domain and per-purpose holder pseudonyms for hidden issuance.
use crate::{
    r1cs::{constant, fixed, sponge, Cs, Point, Wire},
    Error, Request, Result,
};
use ark_bn254::Fr;
use ark_ec::PrimeGroup;
use ark_ed_on_bn254::{EdwardsProjective, Fr as Scalar};
use ark_ff::PrimeField;
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result as Synthesis;
use sha2::{Digest as _, Sha256};
use sparq_merkle_suite::columns::limbs;
use sparq_zk::poseidon2::hash;
use zeroize::Zeroizing;

const TAG: u64 = u64::from_be_bytes(*b"EXACTNY1");

/// Public use policy. The request's authenticated domain completes the scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pseudonym {
    /// Printable ASCII purpose, optionally including the epoch (1..=128 bytes).
    pub label: String,
    /// Maximum uses of one holder key in this scope (1..=255).
    pub uses: u8,
}

/// Show the domain, purpose and limit to the holder before proving.
/// Return a private zero-based use number, or decline with `None`.
pub type ChooseUse<'a> = dyn Fn(&str, &Pseudonym) -> Option<u8> + 'a;

impl Pseudonym {
    pub(crate) fn check(&self, r: &Request) -> Result<()> {
        if r.checks.holder_binding.is_some()
            || r.min_credentials == 0
            || r.link_key().is_some()
            || self.uses == 0
            || !(1..=128).contains(&self.label.len())
            || !self.label.bytes().all(|b| (b' '..=b'~').contains(&b))
        {
            return Err(Error::UnsupportedChecks);
        }
        Ok(())
    }

    pub(crate) fn scope(&self, domain: &str) -> [Fr; 2] {
        let mut h = Sha256::new_with_prefix(b"sparq/exact-g16/pseudonym/scope/v1");
        for s in [domain, &self.label] {
            h.update((s.len() as u64).to_be_bytes());
            h.update(s.as_bytes());
        }
        limbs(&h.finalize().into())
    }
}

// Cleared on drop. The native sponge state, and the bits and states that the
// gadgets allocate, are not cleared beyond the assignment of the prover.
#[derive(Clone, Default)]
pub(crate) struct Opening {
    pub secret: Fr,
    pub index: Fr,
}

impl Drop for Opening {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
        self.index.zeroize();
    }
}

impl Opening {
    pub(crate) fn value(&self, [hi, lo]: [Fr; 2]) -> Fr {
        let words = Zeroizing::new([TAG.into(), self.secret, hi, lo, self.index]);
        hash(&*words)
    }

    // The same bits determine the integer hashed and the signed point. The
    // subgroup order is smaller than the circuit field, so packing is exact.
    pub(crate) fn enforce(&self, cs: &Cs, [hi, lo, uses, n]: &[Wire; 4]) -> Synthesis<Point> {
        let x = Wire::new_witness(cs.clone(), || Ok(self.secret))?;
        // Both x and (order - 1 - x) fit in 251 bits. Their sum is below
        // the circuit modulus, so this also establishes the integer bound.
        let width = Scalar::MODULUS_BIT_SIZE as usize;
        let (bits, _) = x.to_bits_le_with_top_bits_zero(width)?;
        x.enforce_not_equal(&constant(0))?;
        let order = Fr::from_bigint(Scalar::MODULUS).expect("scalar order fits");
        let _ = (Wire::Constant(order) - constant(1) - &x).to_bits_le_with_top_bits_zero(width)?;
        let index = Wire::new_witness(cs.clone(), || Ok(self.index))?;
        let _ = index.to_bits_le_with_top_bits_zero(8)?;
        let _ = (uses - &index - constant(1)).to_bits_le_with_top_bits_zero(8)?;
        sponge(&[constant(TAG), x, hi.clone(), lo.clone(), index])?.enforce_equal(n)?;
        fixed(EdwardsProjective::generator(), &bits)
    }
}

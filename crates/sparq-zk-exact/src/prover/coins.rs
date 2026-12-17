//! Hedge the OS draw against reuse across different witnesses, statements
//! or verifier keys. The hedge never substitutes for fresh OS entropy.
use crate::{Digest, Error, Result};
use ark_bn254::Fr;
use ark_ff::Field;
use ark_serialize::CanonicalSerialize;
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest as _, Sha256};
use shake::{ExtendableOutput, Shake256, Update, XofReader};
use zeroize::Zeroizing;

pub(super) fn fresh(z: &[Fr], key: &Digest) -> Result<(Fr, Fr)> {
    let mut entropy = Zeroizing::new([0u8; 64]);
    OsRng
        .try_fill_bytes(&mut *entropy)
        .map_err(|_| Error::Proof)?;
    derive(&entropy, z, key)
}

fn derive(entropy: &[u8; 64], z: &[Fr], key: &Digest) -> Result<(Fr, Fr)> {
    let [_, statement, witness @ ..] = z else {
        return Err(Error::Plan);
    };
    // Hash the length-prefixed canonical private assignment without making
    // another serialized copy. The sole public wire binds the full statement.
    let mut hash = Sha256::new();
    witness
        .serialize_compressed(&mut hash)
        .map_err(|_| Error::Proof)?;
    let digest = Zeroizing::new(<[u8; 32]>::from(hash.finalize()));
    let mut xof = Shake256::default();
    xof.update(b"sparq/exact-g16/blinding/v1");
    xof.update(entropy);
    xof.update(&*digest);
    xof.update(&crate::witness::encode(statement));
    xof.update(key);
    let mut reader = xof.finalize_xof();
    // Consecutive independent draws from one stream. Arkworks masks the
    // high bits and rejects out-of-field candidates. Zero is admissible.
    let mut draw = || {
        let mut candidate = Zeroizing::new([0u8; 32]);
        loop {
            reader.read(&mut *candidate);
            if let Some(x) = Fr::from_random_bytes(&*candidate) {
                return x;
            }
        }
    };
    Ok((draw(), draw()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_ff::AdditiveGroup;

    #[test]
    fn repeated_entropy_is_bound_to_every_input() {
        let z = [Fr::ONE, Fr::from(2), Fr::from(3), Fr::from(4)];
        let sample = |seed, z: &[Fr], key| derive(&[seed; 64], z, &[key; 32]).unwrap();
        let (r, s) = sample(7, &z, 8);
        assert_ne!(r, s);
        let different = |(a, b)| {
            assert_ne!(a, r);
            assert_ne!(b, s);
            assert_ne!(a, b);
        };
        different(sample(6, &z, 8));
        different(sample(7, &z, 9));
        different(sample(7, &z[..3], 8));
        for i in 1..z.len() {
            let mut changed = z;
            changed[i] += Fr::ONE;
            different(sample(7, &changed, 8));
        }
        assert_eq!(derive(&[0; 64], &[Fr::ZERO], &[0; 32]), Err(Error::Plan));
    }
}

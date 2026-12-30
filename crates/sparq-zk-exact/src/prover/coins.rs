//! Fresh independent OS masks make the proof coins uniform even conditional
//! on the entire hedge. The hedge gives a second line of defense on reuse.
use crate::{Approved, Digest, Error, Result};
use ark_bn254::Fr;
use ark_ff::{AdditiveGroup, Field, PrimeField};
use ark_serialize::CanonicalSerialize;
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest as _, Sha256};
use shake::{ExtendableOutput, Shake256, Update, XofReader};
use zeroize::{Zeroize, Zeroizing};

type Coins = Zeroizing<[Fr; 2]>;

pub(super) fn fresh(z: &[Fr], key: &Approved) -> Result<Coins> {
    with_reader(z, key, |dest| {
        OsRng.try_fill_bytes(dest).map_err(|_| Error::Proof)
    })
}

fn with_reader(
    z: &[Fr],
    key: &Approved,
    read: impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<Coins> {
    masked(z, &key.digest(), &key.artifact_digest, read)
}

#[cfg(test)]
pub(super) fn check_key_binding(z: &[Fr], key: &Approved, pin: Digest, bytes: &[u8]) {
    let artifact = Sha256::digest(bytes).into();
    assert_ne!(pin, artifact);
    // A zero seed and two zero masks expose exactly the production offsets.
    let observed = with_reader(z, key, |dest| {
        dest.fill(0);
        Ok(())
    })
    .unwrap();
    assert_eq!(observed, derive(&[0; 64], z, &pin, &artifact).unwrap());
}

fn masked(
    z: &[Fr],
    vk: &Digest,
    artifact: &Digest,
    mut read: impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<Coins> {
    let mut entropy = Zeroizing::new([0u8; 64]);
    read(&mut *entropy)?;
    let mut coins = derive(&entropy, z, vk, artifact)?;
    // These OS draws are separate from the hedge seed and from each
    // other. Translation by any fixed pair is a bijection on Fr x Fr.
    for coin in coins.iter_mut() {
        let mask = Zeroizing::new(sample(&mut read)?);
        *coin += &*mask;
    }
    Ok(coins)
}

fn sample(mut read: impl FnMut(&mut [u8]) -> Result<()>) -> Result<Fr> {
    let mut candidate = Zeroizing::new([0u8; 32]);
    // Fail closed on a stuck source. Each trial masks the high two bits
    // and rejects noncanonical values, including the modulus itself.
    for _ in 0..128 {
        read(&mut *candidate)?;
        if let Some(x) = Fr::from_random_bytes(&*candidate) {
            return Ok(x);
        }
    }
    Err(Error::Proof)
}

fn derive(entropy: &[u8; 64], z: &[Fr], vk: &Digest, artifact: &Digest) -> Result<Coins> {
    let [_, statement, witness @ ..] = z else {
        return Err(Error::Plan);
    };
    // Hash the length-prefixed canonical private assignment without making
    // another serialized copy. The first public wire binds the full statement.
    let mut hash = Sha256::new();
    let encoded = witness.serialize_compressed(&mut hash);
    let mut digest = Zeroizing::new([0u8; 32]);
    hash.finalize_into_reset((&mut *digest).into());
    // Reset clears the hash state but only rewinds the block cursor.
    // Clear the partial block even if serialization failed.
    let (_, mut block) = hash.decompose();
    block.pad_with_zeros()[..].zeroize();
    encoded.map_err(|_| Error::Proof)?;
    let mut xof = Shake256::default();
    xof.update(b"sparq/exact-g16/blinding/v3");
    xof.update(entropy);
    xof.update(&*digest);
    xof.update(&crate::witness::encode(statement));
    xof.update(vk);
    xof.update(artifact);
    let mut reader = xof.finalize_xof();
    // Every XOF output defines two offsets. Only the independent OS
    // masks need uniform sampling, so the hedge never retries or refuses.
    let mut wide = Zeroizing::new([0u8; 64]);
    let mut coins = Zeroizing::new([Fr::ZERO; 2]);
    for coin in coins.iter_mut() {
        reader.read(&mut *wide);
        *coin = Fr::from_le_bytes_mod_order(&*wide);
    }
    Ok(coins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_ff::MontFp;

    #[test]
    fn repeated_entropy_is_bound_to_every_input() {
        let z = [Fr::ONE, Fr::from(2), Fr::from(3), Fr::from(4)];
        let hedge = |seed, z: &[Fr], vk, artifact| {
            *derive(&[seed; 64], z, &[vk; 32], &[artifact; 32]).unwrap()
        };
        let [r, s] = hedge(7, &z, 8, 9);
        // Independent SHA-256/SHAKE256 vector, two wide little-endian offsets.
        assert_eq!(
            r,
            MontFp!(
                "16390961856709624375005646103762166052259109808106496075341696186930792711784"
            )
        );
        assert_eq!(
            s,
            MontFp!(
                "17659992900629232768301925961593736598196457144813863579755181452323120901306"
            )
        );
        let different = |[a, b]: [Fr; 2]| {
            assert_ne!(a, r);
            assert_ne!(b, s);
            assert_ne!(a, b);
        };
        different(hedge(6, &z, 8, 9));
        different(hedge(7, &z, 7, 9));
        different(hedge(7, &z, 8, 10));
        different(hedge(7, &z[..3], 8, 9));
        for i in 1..z.len() {
            let mut changed = z;
            changed[i] += Fr::ONE;
            different(hedge(7, &changed, 8, 9));
        }
        assert_eq!(
            derive(&[0; 64], &[Fr::ZERO], &[0; 32], &[0; 32]).unwrap_err(),
            Error::Plan
        );
    }

    #[test]
    fn independent_os_masks_reject_without_reducing() {
        use crate::witness::encode;
        let modulus = encode(&Fr::MODULUS);
        let max = encode(&-Fr::ONE);
        assert_eq!(Fr::from_random_bytes(&modulus), None);
        assert_eq!(Fr::from_random_bytes(&[0xff; 32]), None);
        assert_eq!(Fr::from_random_bytes(&max), Some(-Fr::ONE));
        let mut one = encode(&Fr::ONE);
        one[31] |= 0xc0;
        assert_eq!(Fr::from_random_bytes(&one), Some(Fr::ONE));

        let z = [Fr::ONE, Fr::from(2), Fr::from(3)];
        let [r, s] = *derive(&[7; 64], &z, &[8; 32], &[9; 32]).unwrap();
        let seed = vec![7; 64];
        let zero = vec![0; 32];
        let run = |draws: &[&[u8]]| {
            let mut inputs = draws.iter();
            let result = masked(&z, &[8; 32], &[9; 32], |dest| {
                dest.copy_from_slice(inputs.next().ok_or(Error::Proof)?);
                Ok(())
            });
            assert!(inputs.next().is_none());
            result
        };
        assert_eq!(
            *run(&[&seed, &modulus, &max, &[0xff; 32], &one]).unwrap(),
            [r - Fr::ONE, s + Fr::ONE]
        );
        assert_eq!(*run(&[&seed, &zero, &max]).unwrap(), [r, s - Fr::ONE]);
        assert_eq!(*run(&[&seed, &one, &zero]).unwrap(), [r + Fr::ONE, s]);
        for inputs in [&[][..], &[&seed[..]], &[&seed[..], &one[..]]] {
            assert_eq!(run(inputs).unwrap_err(), Error::Proof);
        }
        // A stuck reader never reports an error. The sampler itself must
        // stop, and the last allowed draw must still work for either mask.
        for stuck in 0..2 {
            for recover in [false, true] {
                let mut draws = [0; 2];
                let mut mask = 0;
                let result = masked(&z, &[8; 32], &[9; 32], |dest| {
                    if dest.len() == seed.len() {
                        dest.copy_from_slice(&seed);
                        return Ok(());
                    }
                    draws[mask] += 1;
                    assert!(draws[mask] <= 128, "extra read for mask {mask}");
                    if mask == stuck && !(recover && draws[mask] == 128) {
                        dest.copy_from_slice(&modulus);
                    } else {
                        dest.copy_from_slice(&one);
                        mask += 1;
                    }
                    Ok(())
                });
                assert_eq!(draws[stuck], 128);
                if recover {
                    assert_eq!(draws[1 - stuck], 1);
                    assert_eq!(*result.unwrap(), [r + Fr::ONE, s + Fr::ONE]);
                } else {
                    assert_eq!(draws, if stuck == 0 { [128, 0] } else { [1, 128] });
                    assert_eq!(result.unwrap_err(), Error::Proof);
                }
            }
        }
    }
}

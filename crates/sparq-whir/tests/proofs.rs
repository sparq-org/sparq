//! Completeness and soundness-facing checks for the R1CS proof system.

use std::sync::Arc;

use ark_ff::{Field, One, UniformRand};
use ark_serialize::CanonicalDeserialize;
use ark_std::rand::{rngs::StdRng, Rng, SeedableRng};
use sparq_whir::{Circuit, Error, Fr, Hash, Key, Params};

type Rows = Vec<Vec<(Fr, usize)>>;

/// A random satisfiable circuit: returns `(a, b, c, num_variables, z)`.
///
/// Constraint `i` multiplies two random combinations of already-assigned columns
/// and defines a fresh private column through a two-term `C` row; one extra row
/// per public input references it, so every column is constrained.
fn random_circuit(
    rng: &mut StdRng,
    num_constraints: usize,
    num_public: usize,
) -> (Rows, Rows, Rows, usize, Vec<Fr>) {
    let num_inputs = 1 + num_public + 2;
    let num_variables = num_inputs + num_constraints;
    let mut z = vec![Fr::one()];
    z.extend((1..num_inputs).map(|_| Fr::rand(rng)));
    let (mut a, mut b, mut c) = (Vec::new(), Vec::new(), Vec::new());
    let dot = |row: &[(Fr, usize)], z: &[Fr]| row.iter().map(|&(k, j)| k * z[j]).sum::<Fr>();
    let combo = |rng: &mut StdRng, upto: usize| -> Vec<(Fr, usize)> {
        (0..rng.gen_range(1..4))
            .map(|_| {
                let coeff = if rng.gen_bool(0.5) {
                    Fr::from(rng.gen_range(1u64..4))
                } else {
                    Fr::rand(rng)
                };
                (coeff, rng.gen_range(0..upto))
            })
            .collect()
    };
    for i in 0..num_constraints {
        let out = num_inputs + i;
        let ra = combo(rng, out);
        let rb = combo(rng, out);
        let k = rng.gen_range(0..out);
        let (ck, d) = (Fr::from(rng.gen_range(1u64..5)), Fr::rand(rng));
        // ck·z[out] + d·z[k] = (A z)(B z).
        let value = (dot(&ra, &z) * dot(&rb, &z) - d * z[k]) * ck.inverse().unwrap();
        z.push(value);
        a.push(ra);
        b.push(rb);
        c.push(vec![(ck, out), (d, k)]);
    }
    for p in 1..=num_public {
        a.push(vec![(Fr::one(), p)]);
        b.push(vec![(Fr::one(), 0)]);
        c.push(vec![(Fr::one(), p)]);
    }
    (a, b, c, num_variables, z)
}

fn setup(seed: u64, constraints: usize, num_public: usize) -> (Key, Vec<Fr>) {
    let mut rng = StdRng::seed_from_u64(seed);
    let (a, b, c, n, z) = random_circuit(&mut rng, constraints, num_public);
    let circuit = Arc::new(Circuit::from_rows(&a, &b, &c, n, num_public).unwrap());
    assert!(circuit.is_satisfied(&z));
    (Key::new(circuit, Params::default()).unwrap(), z)
}

fn public(key: &Key, z: &[Fr]) -> Vec<Fr> {
    z[1..=key.circuit().public_inputs()].to_vec()
}

#[test]
fn completeness_on_random_circuits() {
    for (seed, constraints, num_public) in [(1, 40, 0), (2, 300, 1), (3, 1500, 3), (4, 1, 1)] {
        let (key, z) = setup(seed, constraints, num_public);
        let proof = key.prove(&z, b"ctx").unwrap();
        assert_eq!(proof.len(), key.proof_bytes());
        assert_eq!(key.max_proof_bytes(), key.proof_bytes());
        key.verify(&public(&key, &z), b"ctx", &proof).unwrap();
    }
}

#[test]
fn completeness_across_params() {
    let mut rng = StdRng::seed_from_u64(9);
    let (a, b, c, n, z) = random_circuit(&mut rng, 200, 2);
    let circuit = Arc::new(Circuit::from_rows(&a, &b, &c, n, 2).unwrap());
    for rate in [1, 2, 3] {
        for folds in [[3, 3], [4, 4], [4, 3]] {
            for (knee, hash) in [(0.5, Hash::Sha2), (1.0, Hash::Blake3)] {
                let params = Params {
                    rate,
                    folds,
                    knee,
                    hash,
                };
                let key = Key::new(circuit.clone(), params).unwrap();
                // `prove` refuses to emit a proof whose NARG length differs from the
                // derived one or whose hints exceed the derived bound.
                let proof = key.prove(&z, b"").unwrap();
                key.verify(&z[1..=2], b"", &proof)
                    .unwrap_or_else(|e| panic!("{params:?}: {e}"));
            }
        }
    }
}

#[test]
fn proofs_have_constant_length() {
    let (key, z) = setup(5, 500, 1);
    let lengths: Vec<usize> = (0..4).map(|_| key.prove(&z, b"x").unwrap().len()).collect();
    assert!(lengths.iter().all(|&l| l == key.proof_bytes()));
}

#[test]
fn completeness_on_base_circuit() {
    let Ok(bytes) = std::fs::read("/home/user/pqproto/base.bin") else {
        return;
    };
    let mut reader = &bytes[..];
    let n = u64::deserialize_compressed(&mut reader).unwrap() as usize;
    let m: Vec<Rows> = Vec::deserialize_compressed_unchecked(&mut reader).unwrap();
    let z: Vec<Fr> = Vec::deserialize_compressed_unchecked(&mut reader).unwrap();
    let circuit = Arc::new(Circuit::from_rows(&m[0], &m[1], &m[2], n, 1).unwrap());
    let key = Key::new(circuit, Params::default()).unwrap();
    let proof = key.prove(&z, b"base").unwrap();
    key.verify(&z[1..2], b"base", &proof).unwrap();
    let wrong = [z[1] + Fr::one()];
    assert_eq!(key.verify(&wrong, b"base", &proof), Err(Error::Rejected));
}

#[test]
fn prover_refuses_bad_assignments() {
    let (key, z) = setup(6, 100, 1);
    let mut bad = z.clone();
    let last = bad.len() - 1;
    bad[last] += Fr::one();
    assert!(!key.circuit().is_satisfied(&bad));
    assert_eq!(key.prove(&bad, b""), Err(Error::Unsatisfied));

    let mut not_one = z.clone();
    not_one[0] = Fr::from(2u64);
    assert_eq!(key.prove(&not_one, b""), Err(Error::ConstantNotOne));

    assert!(matches!(
        key.prove(&z[..z.len() - 1], b""),
        Err(Error::WitnessLength { .. })
    ));
    assert!(matches!(
        key.prove(&[], b""),
        Err(Error::WitnessLength { .. })
    ));
}

#[test]
fn verifier_rejects_tampering() {
    let (key, z) = setup(7, 300, 3);
    let pubs = public(&key, &z);
    let proof = key.prove(&z, b"context").unwrap();
    key.verify(&pubs, b"context", &proof).unwrap();

    // Changed public input, changed context, wrong public-input count.
    for i in 0..pubs.len() {
        let mut changed = pubs.clone();
        changed[i] += Fr::one();
        assert_eq!(
            key.verify(&changed, b"context", &proof),
            Err(Error::Rejected)
        );
    }
    assert_eq!(key.verify(&pubs, b"contexT", &proof), Err(Error::Rejected));
    assert_eq!(key.verify(&pubs, b"", &proof), Err(Error::Rejected));
    assert!(matches!(
        key.verify(&pubs[..2], b"context", &proof),
        Err(Error::PublicInputCount { .. })
    ));

    // Single-byte flips anywhere: prefixes, NARG, hints and padding.
    let mut rng = StdRng::seed_from_u64(77);
    let narg_len = u32::from_be_bytes(proof[..4].try_into().unwrap()) as usize;
    let hints_len =
        u32::from_be_bytes(proof[4 + narg_len..8 + narg_len].try_into().unwrap()) as usize;
    let payload = 8 + narg_len + hints_len;
    assert!(payload < proof.len(), "expected some zero padding");
    let mut positions: Vec<usize> = (0..64).map(|_| rng.gen_range(0..proof.len())).collect();
    positions.extend([0, 3, 4, 4 + narg_len, 7 + narg_len, payload - 1, payload]);
    positions.push(proof.len() - 1);
    for pos in positions {
        let mut flipped = proof.clone();
        flipped[pos] ^= 1 << rng.gen_range(0..8);
        assert!(
            key.verify(&pubs, b"context", &flipped).is_err(),
            "flip at {pos} accepted"
        );
    }

    // Non-zero padding is rejected even when the payload is intact.
    let mut padded = proof.clone();
    padded[payload + (proof.len() - payload) / 2] = 0xff;
    assert_eq!(
        key.verify(&pubs, b"context", &padded),
        Err(Error::MalformedProof)
    );

    // Wrong lengths: truncation, an appended byte, an empty proof.
    for len in [proof.len() - 1, payload, 0, 3] {
        assert!(matches!(
            key.verify(&pubs, b"context", &proof[..len]),
            Err(Error::ProofLength { .. })
        ));
    }
    let mut appended = proof.clone();
    appended.push(0);
    assert!(matches!(
        key.verify(&pubs, b"context", &appended),
        Err(Error::ProofLength { .. })
    ));

    // Length prefixes that overflow the buffer.
    for (at, value) in [(0usize, u32::MAX), (4 + narg_len, u32::MAX), (0, 0)] {
        let mut bad = proof.clone();
        bad[at..at + 4].copy_from_slice(&value.to_be_bytes());
        assert!(key.verify(&pubs, b"context", &bad).is_err());
    }
    // Hints length that swallows the padding (still within the buffer).
    let mut long_hints = proof.clone();
    long_hints[4 + narg_len..8 + narg_len]
        .copy_from_slice(&((proof.len() - 8 - narg_len) as u32).to_be_bytes());
    assert!(key.verify(&pubs, b"context", &long_hints).is_err());

    // Garbage of the right length never panics.
    for seed in 0..4u64 {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut junk = vec![0u8; proof.len()];
        rng.fill(&mut junk[..]);
        junk[..4].copy_from_slice(&(narg_len as u32).to_be_bytes());
        assert!(key.verify(&pubs, b"context", &junk).is_err());
    }
}

#[test]
fn proof_does_not_transfer_between_keys() {
    let mut rng = StdRng::seed_from_u64(8);
    let (a, b, mut c, n, z) = random_circuit(&mut rng, 120, 1);
    let circuit = Arc::new(Circuit::from_rows(&a, &b, &c, n, 1).unwrap());
    let key = Key::new(circuit.clone(), Params::default()).unwrap();
    let proof = key.prove(&z, b"").unwrap();

    // Same shape, one coefficient changed (and z still satisfying is irrelevant:
    // the proof was made under the other key).
    c[0][1].0 += Fr::one();
    let other = Arc::new(Circuit::from_rows(&a, &b, &c, n, 1).unwrap());
    let other_key = Key::new(other, Params::default()).unwrap();
    assert_ne!(key.digest(), other_key.digest());
    assert_eq!(other_key.proof_bytes(), key.proof_bytes());
    assert_eq!(
        other_key.verify(&z[1..2], b"", &proof),
        Err(Error::Rejected)
    );

    // Same circuit, different params.
    let params = Params {
        hash: Hash::Sha2,
        ..Params::default()
    };
    let sha_key = Key::new(circuit, params).unwrap();
    assert!(sha_key.verify(&z[1..2], b"", &proof).is_err());
}

#[test]
fn digest_binds_circuit_and_params() {
    let mut rng = StdRng::seed_from_u64(10);
    let (a, b, c, n, _) = random_circuit(&mut rng, 50, 1);
    let circuit = Arc::new(Circuit::from_rows(&a, &b, &c, n, 1).unwrap());
    let base = Key::new(circuit.clone(), Params::default()).unwrap();
    let again = Key::new(
        Arc::new(Circuit::from_rows(&a, &b, &c, n, 1).unwrap()),
        Params::default(),
    )
    .unwrap();
    assert_eq!(base.digest(), again.digest());

    let defaults = Params::default();
    let variants = [
        Params {
            rate: defaults.rate + 1,
            ..defaults
        },
        Params {
            folds: [defaults.folds[0], defaults.folds[1] + 1],
            ..defaults
        },
        Params {
            knee: if defaults.knee < 0.5 { 0.9 } else { 0.1 },
            ..defaults
        },
        Params {
            hash: if defaults.hash == Hash::Sha2 {
                Hash::Blake3
            } else {
                Hash::Sha2
            },
            ..defaults
        },
    ];
    for params in variants {
        let key = Key::new(circuit.clone(), params).unwrap();
        assert_ne!(key.digest(), base.digest(), "{params:?}");
    }

    let mut a2 = a.clone();
    a2[3][0].0 += Fr::one();
    let changed = Key::new(
        Arc::new(Circuit::from_rows(&a2, &b, &c, n, 1).unwrap()),
        defaults,
    )
    .unwrap();
    assert_ne!(changed.digest(), base.digest());

    // Public-input count is part of the circuit.
    let fewer = Key::new(
        Arc::new(Circuit::from_rows(&a, &b, &c, n, 0).unwrap()),
        defaults,
    )
    .unwrap();
    assert_ne!(fewer.digest(), base.digest());
}

#[test]
fn circuit_accessors_report_caller_sizes() {
    let one = Fr::one();
    let a = vec![vec![(one, 2)]];
    let b = vec![vec![(one, 2)]];
    let c = vec![vec![(one, 1)]];
    let circuit = Circuit::from_rows(&a, &b, &c, 3, 1).unwrap();
    assert_eq!(circuit.constraints(), 1);
    assert_eq!(circuit.variables(), 3);
    let z = [one, Fr::from(9u64), Fr::from(3u64)];
    assert!(circuit.is_satisfied(&z));
    assert!(!circuit.is_satisfied(&[one, Fr::from(8u64), Fr::from(3u64)]));
    assert!(!circuit.is_satisfied(&z[..2]));
}

/// The derived layout uses floating-point logarithms. These values must be the same on
/// every platform, or a prover and a verifier would derive different keys.
#[test]
fn layout_is_the_same_on_every_platform() {
    let one = Fr::one();
    for (rows, bytes, digest) in [
        (
            3usize,
            176_392usize,
            "7ddac2fe269d89f39af629ba180e41ec9886e0da9b2c360f384e3c891cceb530",
        ),
        (
            1 << 10,
            177_160,
            "e1fdb255d7a085d9994f5cf61ec48a41238504f33c259d4e7870fe9a976a0d39",
        ),
        (
            1 << 13,
            177_448,
            "ba922d3cbb65f1c1a34bf322e694f3b27f1af1d7df7c36f47cfd46453302db6e",
        ),
        (
            1 << 16,
            241_800,
            "8b1cf3c906b38dd2217758dc5ea6af939954953623b2ef55b5b63042956906ee",
        ),
    ] {
        let a: Rows = (0..rows).map(|i| vec![(one, i + 1)]).collect();
        let b: Rows = (0..rows).map(|i| vec![(one, 0), (one, i + 1)]).collect();
        let c: Rows = (0..rows).map(|i| vec![(one, i + 2)]).collect();
        let circuit = Arc::new(Circuit::from_rows(&a, &b, &c, rows + 2, 1).unwrap());
        let key = Key::new(circuit, Params::default()).unwrap();
        let hex: String = key.digest().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!((key.proof_bytes(), &*hex), (bytes, digest), "{rows} rows");
    }
}

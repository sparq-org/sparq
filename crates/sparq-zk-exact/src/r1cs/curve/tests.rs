use super::*;
use crate::{relation::Signature, statement::BASES};
use ark_ec::PrimeGroup;
use ark_ff::{BigInteger, UniformRand};
use ark_relations::gr1cs::ConstraintSystem;
use rand::{rngs::StdRng, SeedableRng};

fn order() -> Fr {
    Fr::from_bigint(Scalar::MODULUS).unwrap()
}

// Field elements that stress carries, the subgroup order and the modulus.
fn edges() -> Vec<Fr> {
    let l = order();
    let mut v = vec![Fr::ZERO, Fr::ONE, -Fr::ONE, l, l - Fr::ONE, l + Fr::ONE];
    for k in 2..8u64 {
        v.extend([l * Fr::from(k), l * Fr::from(k) - Fr::ONE]);
    }
    for i in [
        1u64, 2, 5, 6, 7, 8, 120, 121, 247, 248, 249, 250, 251, 252, 253,
    ] {
        let p = Fr::from(2u64).pow([i]);
        v.extend([p - Fr::ONE, p, p + Fr::ONE]);
    }
    let mut rng = StdRng::seed_from_u64(7);
    v.extend((0..8).map(|_| Fr::rand(&mut rng)));
    v
}

fn bits_of(cs: &Cs, k: Fr) -> Vec<Bit> {
    Wire::new_witness(cs.clone(), || Ok(k))
        .unwrap()
        .to_bits_le()
        .unwrap()
}

fn residue(k: Fr) -> Scalar {
    Scalar::from_le_bytes_mod_order(&k.into_bigint().to_bytes_le())
}

// Every witness must be fixed by the constraints: changing any one value
// from index `from` on (the gadget's own wires; ark-r1cs-std's zero test
// leaves its unused inverse free) must break some row. Rows are read
// from the finalized matrices, so cached linear-combination values play
// no part.
pub(crate) fn each_witness_is_bound(cs: &Cs, from: usize) {
    assert_eq!(free_witnesses(cs, from), [0usize; 0]);
}
// The witnesses from `from` on that no row fixes.
pub(crate) fn free_witnesses(cs: &Cs, from: usize) -> Vec<usize> {
    use ark_relations::gr1cs::R1CS_PREDICATE_LABEL;
    assert!(cs.is_satisfied().unwrap());
    cs.finalize();
    let m = cs
        .to_matrices()
        .unwrap()
        .remove(R1CS_PREDICATE_LABEL)
        .unwrap();
    let mut z = cs.borrow().unwrap().assignments.instance_assignment.clone();
    let public = z.len();
    z.extend(cs.borrow().unwrap().assignments.witness_assignment.clone());
    let mut touching = vec![vec![]; z.len()];
    for matrix in &m {
        for (r, row) in matrix.iter().enumerate() {
            for (_, i) in row {
                touching[*i].push(r);
            }
        }
    }
    let dot = |row: &Vec<(Fr, usize)>, z: &[Fr]| row.iter().map(|(c, i)| *c * z[*i]).sum::<Fr>();
    let holds = |r: usize, z: &[Fr]| dot(&m[0][r], z) * dot(&m[1][r], z) == dot(&m[2][r], z);
    assert!((0..m[0].len()).all(|r| holds(r, &z)));
    let mut free = vec![];
    for i in public + from..z.len() {
        let old = z[i];
        z[i] = old + Fr::from(3u64);
        if touching[i].iter().all(|&r| holds(r, &z)) {
            free.push(i - public);
        }
        z[i] = old;
    }
    free
}

#[test]
fn fixed_base_matches_native_for_edge_scalars() {
    let bases = [EdwardsProjective::generator(), BASES[0], BASES[1], BASES[2]];
    for (i, k) in edges().into_iter().enumerate() {
        let base = bases[i % 4];
        for width in [251usize, 254, 128, 126, 1, 2, 3] {
            let cs = ConstraintSystem::new_ref();
            let bits = &bits_of(&cs, k)[..width];
            let mut truncated = k.into_bigint();
            for j in width..256 {
                truncated.0[j / 64] &= !(1u64 << (j % 64));
            }
            let expect = base
                * Scalar::from_bigint(truncated)
                    .unwrap_or_else(|| Scalar::from_le_bytes_mod_order(&truncated.to_bytes_le()));
            let p = fixed(base, bits).unwrap();
            assert_eq!(p.value().unwrap(), expect, "k {k} width {width}");
            assert!(cs.is_satisfied().unwrap());
        }
    }
}

#[test]
fn precomputed_inverses_change_no_wire() {
    use ark_relations::gr1cs::SynthesisMode;
    let k = (EdwardsProjective::generator() * Scalar::from(77u64)).into_affine();
    let run = |hints: bool, wrong: bool, h: Fr| {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Prove {
            construct_matrices: false,
            generate_lc_assignments: true,
        });
        if hints {
            super::hints::enable(&cs).unwrap();
        }
        let key = Point::new_witness(cs.clone(), || Ok(k)).unwrap();
        let bits = bits_of(&cs, h);
        INVERSIONS.set(0);
        // A native point that disagrees with the wires is only a bad hint.
        let point = if wrong { (k + k).into_affine() } else { k };
        let a = variable(&key, point, &bits);
        let b = fixed(BASES[1], &bits[..251]).unwrap();
        if !wrong {
            assert_eq!(a.unwrap().value().unwrap(), k * residue(h));
        }
        assert_eq!(
            b.value().unwrap(),
            fixed(
                BASES[1],
                &bits[..251]
                    .iter()
                    .map(|b| Bit::constant(b.value().unwrap()))
                    .collect::<Vec<_>>()
            )
            .unwrap()
            .value()
            .unwrap()
        );
        let wires = cs.borrow().unwrap().witness_assignment().unwrap().to_vec();
        (wires, INVERSIONS.get())
    };
    for h in edges() {
        let (plain, slow) = run(false, false, h);
        let (hinted, fast) = run(true, false, h);
        assert_eq!(plain, hinted, "h {h}");
        assert!(slow > 400 && fast < 20, "h {h}: {slow} {fast}");
        assert_eq!(run(false, true, h).0, run(true, true, h).0);
    }
}

#[test]
fn variable_base_matches_native_for_edge_challenges() {
    let mut rng = StdRng::seed_from_u64(9);
    let mut keys = vec![EdwardsAffine::generator(), BASES[0].into_affine()];
    keys.extend(
        (0..4).map(|_| (EdwardsProjective::generator() * Scalar::rand(&mut rng)).into_affine()),
    );
    for (i, h) in edges().into_iter().enumerate() {
        let k = keys[i % keys.len()];
        let cs = ConstraintSystem::new_ref();
        let key = Point::new_witness(cs.clone(), || Ok(k)).unwrap();
        let p = variable(&key, k, &bits_of(&cs, h)).unwrap();
        assert_eq!(p.value().unwrap(), k * residue(h), "h {h}");
        assert!(cs.is_satisfied().unwrap());
    }
    // Every 254-bit pattern, including non-canonical ones, computes [h]K.
    let cs = ConstraintSystem::new_ref();
    let ones = (0..254)
        .map(|_| Bit::new_witness(cs.clone(), || Ok(true)).unwrap())
        .collect::<Vec<_>>();
    let k = keys[3];
    let key = Point::new_witness(cs.clone(), || Ok(k)).unwrap();
    let p = variable(&key, k, &ones).unwrap();
    let all = Scalar::from(2u64).pow([254]) - Scalar::ONE;
    assert_eq!(p.value().unwrap(), k * all);
    assert!(cs.is_satisfied().unwrap());
}

#[test]
fn gadgets_leave_no_free_witness() {
    let k = (EdwardsProjective::generator() * Scalar::from(12345u64)).into_affine();
    for h in [Fr::ZERO, Fr::ONE, -Fr::ONE, order() + Fr::ONE] {
        let cs = ConstraintSystem::new_ref();
        let bits = bits_of(&cs, h);
        let key = Point::new(
            Wire::new_witness(cs.clone(), || Ok(k.x)).unwrap(),
            Wire::new_witness(cs.clone(), || Ok(k.y)).unwrap(),
        );
        let from = cs.num_witness_variables();
        let p = variable(&key, k, &bits).unwrap();
        p.enforce_equal(&Point::constant(k * residue(h))).unwrap();
        key.enforce_equal(&Point::constant(k.into_group())).unwrap();
        each_witness_is_bound(&cs, from);
        let cs = ConstraintSystem::new_ref();
        let bits = bits_of(&cs, h);
        let from = cs.num_witness_variables();
        let p = fixed(BASES[0], &bits[..251]).unwrap();
        let mut b = h.into_bigint();
        for j in 251..256 {
            b.0[j / 64] &= !(1u64 << (j % 64));
        }
        let expect = BASES[0] * Scalar::from_le_bytes_mod_order(&b.to_bytes_le());
        p.enforce_equal(&Point::constant(expect)).unwrap();
        each_witness_is_bound(&cs, from);
        // The bits themselves are bound too: flipping any one changes [k]B.
        for i in 0..251 {
            let cs2 = ConstraintSystem::new_ref();
            let mut b = h.into_bigint();
            b.0[i / 64] ^= 1 << (i % 64);
            let bits = (0..251)
                .map(|j| Bit::new_witness(cs2.clone(), || Ok(b.get_bit(j))).unwrap())
                .collect::<Vec<_>>();
            fixed(BASES[0], &bits)
                .unwrap()
                .enforce_equal(&Point::constant(expect))
                .unwrap();
            assert!(!cs2.is_satisfied().unwrap(), "bit {i}");
        }
    }
}

#[test]
fn variable_base_rejects_bad_keys() {
    let k = (EdwardsProjective::generator() * Scalar::from(77u64)).into_affine();
    let h = Fr::from(5u64);
    // A halved key that does not double to K.
    let cs = ConstraintSystem::new_ref();
    let key = Point::new_witness(cs.clone(), || Ok(k)).unwrap();
    let other = (k.into_group() + EdwardsProjective::generator()).into_affine();
    let _ = variable(&key, other, &bits_of(&cs, h));
    assert!(!cs.is_satisfied().unwrap_or(false));
    // A key with a small-order component cannot be halved in the subgroup.
    let torsion = EdwardsAffine::new_unchecked(Fr::ZERO, -Fr::ONE);
    let bad = (k.into_group() + torsion).into_affine();
    let cs = ConstraintSystem::new_ref();
    let key = Point::new(
        Wire::new_witness(cs.clone(), || Ok(bad.x)).unwrap(),
        Wire::new_witness(cs.clone(), || Ok(bad.y)).unwrap(),
    );
    let _ = variable(&key, bad, &bits_of(&cs, h));
    assert!(!cs.is_satisfied().unwrap_or(false));
    // The identity key.
    let cs = ConstraintSystem::new_ref();
    let key = Point::new(
        Wire::new_witness(cs.clone(), || Ok(Fr::ZERO)).unwrap(),
        Wire::new_witness(cs.clone(), || Ok(Fr::ONE)).unwrap(),
    );
    let r = variable(&key, EdwardsAffine::zero(), &bits_of(&cs, h));
    assert!(r.is_err() || !cs.is_satisfied().unwrap_or(false));
}

const DOMAIN: u64 = sparq_zk::sig::columns::CHALLENGE;

// Build a native signature with a chosen response s by solving for the
// nonce n = s - e x. Verified natively before use.
fn signature(x: Scalar, m: Fr, n: Scalar) -> (EdwardsAffine, Signature) {
    let g = EdwardsProjective::generator();
    let pk = (g * x).into_affine();
    let r = (g * n).into_affine();
    let e_base = sparq_zk::poseidon2::hash(&[Fr::from(DOMAIN), r.x, r.y, pk.x, pk.y, m]);
    let e = residue(e_base);
    let s = n + e * x;
    let e_field = Fr::from_bigint(e.into_bigint()).unwrap();
    let sig = Signature {
        e: e_field,
        quotient: (e_base - e_field) / order(),
        nonce: r,
        response: s,
    };
    let native = sparq_zk::sig::Signature { r, s };
    assert!(sparq_zk::sig::columns::verify(
        &sparq_zk::sig::PublicKey(pk),
        &m,
        &native
    ));
    (pk, sig)
}

fn verify(sig: &Signature, pk: EdwardsAffine, coords: EdwardsAffine, m: Fr, active: bool) -> bool {
    let cs = ConstraintSystem::new_ref();
    let on = Bit::new_witness(cs.clone(), || Ok(active)).unwrap();
    let c = [
        Wire::new_witness(cs.clone(), || Ok(coords.x)).unwrap(),
        Wire::new_witness(cs.clone(), || Ok(coords.y)).unwrap(),
    ];
    let msg = Wire::new_witness(cs.clone(), || Ok(m)).unwrap();
    match sig.verify(cs.clone(), &on, &c, pk, &msg, DOMAIN) {
        Ok(()) => cs.is_satisfied().unwrap(),
        Err(_) => false,
    }
}

#[test]
fn signatures_agree_with_the_native_verifier() {
    let mut rng = StdRng::seed_from_u64(11);
    let m = Fr::from(99u64);
    for case in 0..12 {
        let x = Scalar::rand(&mut rng);
        // A valid response depends on the hash of R, so edge responses are
        // covered by the fixed-base test. Use random nonces here.
        let n = Scalar::rand(&mut rng);
        let (pk, sig) = signature(x, m, n);
        assert!(verify(&sig, pk, pk, m, true), "case {case}");
        // Wrong message, key, response, challenge or quotient.
        assert!(!verify(&sig, pk, pk, m + Fr::ONE, true));
        let other = (pk.into_group() + EdwardsProjective::generator()).into_affine();
        assert!(!verify(&sig, other, other, m, true));
        assert!(!verify(&sig, pk, other, m, true));
        // Off-curve coordinates fail without a panic.
        let off = EdwardsAffine::new_unchecked(pk.x + Fr::ONE, pk.y);
        assert!(!verify(&sig, pk, off, m, true));
        let mut bad = sig.clone();
        bad.response += Scalar::ONE;
        assert!(!verify(&bad, pk, pk, m, true));
        let mut bad = sig.clone();
        bad.e += Fr::ONE;
        assert!(!verify(&bad, pk, pk, m, true));
        let mut bad = sig.clone();
        bad.quotient += Fr::ONE;
        assert!(!verify(&bad, pk, pk, m, true));
        // The same signature cannot stand in for an unused slot.
        assert!(!verify(&sig, pk, pk, m, false));
    }
    // The dummy slot: generator key, zero challenge and response.
    let g = EdwardsAffine::generator();
    let blank = Signature::default();
    assert!(verify(&blank, g, EdwardsAffine::zero(), m, false));
    assert!(!verify(&blank, g, g, m, true));
    let mut bad = blank.clone();
    bad.response = Scalar::ONE;
    assert!(!verify(&bad, g, g, m, false));
    let mut bad = blank;
    bad.e = Fr::ONE;
    assert!(!verify(&bad, g, g, m, false));
}

#[test]
fn signature_rows_and_free_witnesses() {
    let mut rng = StdRng::seed_from_u64(13);
    let x = Scalar::rand(&mut rng);
    let m = Fr::from(5u64);
    let (pk, sig) = signature(x, m, Scalar::rand(&mut rng));
    let cs = ConstraintSystem::new_ref();
    let on = Bit::new_witness(cs.clone(), || Ok(true)).unwrap();
    let c = [pk.x, pk.y].map(|v| Wire::new_witness(cs.clone(), || Ok(v)).unwrap());
    let msg = Wire::new_witness(cs.clone(), || Ok(m)).unwrap();
    for w in c.iter().chain([&msg]) {
        w.enforce_equal(&Wire::Constant(w.value().unwrap()))
            .unwrap();
    }
    on.enforce_equal(&Bit::TRUE).unwrap();
    let before = cs.num_constraints();
    sig.verify(cs.clone(), &on, &c, pk, &msg, DOMAIN).unwrap();
    println!("signature rows {}", cs.num_constraints() - before);
    each_witness_is_bound(&cs, 0);
}

// Building a table uses the shared pool. If the builder held a lock while
// every thread of the pool waited for it, neither could go on.
#[test]
fn tables_build_while_the_whole_pool_asks_for_them() {
    use rayon::prelude::*;
    let base = |i: u32| EdwardsProjective::generator() * Scalar::from(1000 + i);
    std::thread::scope(|s| {
        for k in 0..2 {
            s.spawn(move || {
                for i in 0..64 {
                    assert_eq!(cached(base(2 * i + k), 8).xy.len(), 8);
                }
            });
        }
        s.spawn(|| {
            (0..4096u32).into_par_iter().with_max_len(1).for_each(|i| {
                let base = base(i % 128);
                assert!(Arc::ptr_eq(&cached(base, 8), &cached(base, 8)));
            })
        });
    });
}

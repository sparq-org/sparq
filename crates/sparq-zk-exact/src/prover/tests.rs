use super::*;
use crate::{Imported, Inputs, Request};
use ark_ec::pairing::Pairing;
use ark_ff::{AdditiveGroup, UniformRand};
use ark_groth16::r1cs_to_qap::{LibsnarkReduction, R1CSToQAP};
use ark_poly::GeneralEvaluationDomain;
use ark_serialize::CanonicalSerialize;
use rand::rngs::OsRng;
use rayon::prelude::*;

// Exercise real, already approved setups from the family-specific exchange
// tests. Both backends receive the same private statement, including its
// blinder. Pin the complete assignment and the proof, not just verification.
pub(crate) fn cross_verify(
    key: &Approved,
    req: &Request,
    selected: &[&Imported],
    inputs: &Inputs<'_>,
) {
    let plan = key.validated(req).unwrap();
    let relation = Relation::select(req, &plan, selected, inputs).unwrap();
    let public = relation.statement.public();
    let t = &key.template;
    let ordinary = relation.clone().assign_with(t.variables, false).unwrap();
    let hinted = relation.assign_with(t.variables, true).unwrap();
    assert_eq!(ordinary.len(), hinted.len());
    assert_eq!(ordinary[0], Fr::ONE);
    assert_eq!(ordinary[1..t.inputs], public);
    for (i, (a, b)) in ordinary.iter().zip(&hinted).enumerate() {
        assert_eq!(a, b, "wire {i}");
    }
    let fast = match &key.prover {
        Prover::Portable(_) => key.prover.clone(),
        Prover::Arkworks => Prover::portable(t, &key.pk, None).unwrap(),
    };
    assert_eq!(
        matches!(key.prover, Prover::Portable(_)),
        cfg!(feature = "fast-prover")
    );
    let Prover::Portable(prepared) = &fast else {
        unreachable!()
    };
    let rows = prepared.rows.check(t, &hinted).unwrap();
    let quotient = prepared.transform.quotient(rows).unwrap();
    let mut reference = LibsnarkReduction::witness_map_from_matrices::<
        Fr,
        GeneralEvaluationDomain<Fr>,
    >(&t.matrices, t.inputs, t.matrices[0].len(), &ordinary)
    .unwrap();
    assert_eq!(reference.pop(), Some(Fr::ZERO));
    assert_eq!(*quotient, reference);

    let (r, s) = (Fr::rand(&mut OsRng), Fr::rand(&mut OsRng));
    let expected = Prover::Arkworks.blinded(key, &ordinary, &[r, s]).unwrap();
    let actual = fast.blinded(key, &hinted, &[r, s]).unwrap();
    for proof in [&expected, &actual] {
        assert_eq!(proof.compressed_size(), 128);
        assert!(Groth16::<Bn254>::verify_proof(&key.verifier.prepared, proof, &public).unwrap());
    }
    every_input_is_bound(&key.verifier, &expected, &public);
    assert_eq!(actual, expected);
}

// The verifier accepts exactly this list. A change of any single word, padding
// included, and any other length must fail, with an otherwise honest proof.
fn every_input_is_bound(key: &crate::VerifierKey, proof: &Proof<Bn254>, public: &[Fr]) {
    assert!(key.accepts(proof, public).unwrap());
    let stock = |p: &Proof<Bn254>, x: &[Fr]| {
        let fast = key.accepts(p, x).unwrap();
        assert_eq!(
            fast,
            Groth16::<Bn254>::verify_proof(&key.prepared, p, x).unwrap()
        );
        fast
    };
    let mut changed = public.to_vec();
    for i in 0..public.len() {
        for other in [public[i] + Fr::ONE, -public[i], Fr::ZERO, Fr::ONE, -Fr::ONE] {
            if other != public[i] {
                changed[i] = other;
                assert!(!stock(proof, &changed), "input {i}");
            }
        }
        changed[i] = public[i];
    }
    // Points at infinity and swapped or negated points, against arkworks.
    use ark_ec::AffineRepr;
    let g1 = <Bn254 as Pairing>::G1Affine::generator();
    for edit in [
        |p: &mut Proof<Bn254>| p.a = Default::default(),
        |p: &mut Proof<Bn254>| p.b = Default::default(),
        |p: &mut Proof<Bn254>| p.c = Default::default(),
        |p: &mut Proof<Bn254>| std::mem::swap(&mut p.a, &mut p.c),
        |p: &mut Proof<Bn254>| p.a = -p.a,
        |p: &mut Proof<Bn254>| p.c = -p.c,
    ] {
        let mut altered = proof.clone();
        edit(&mut altered);
        assert!(!stock(&altered, public));
    }
    let mut shifted = proof.clone();
    shifted.c = (shifted.c + g1).into();
    assert!(!stock(&shifted, public));
    assert_eq!(
        key.input_sum(public).unwrap() + key.prepared.vk.gamma_abc_g1[0],
        Groth16::<Bn254>::prepare_inputs(&key.prepared, public).unwrap()
    );
    let zeros = vec![Fr::ZERO; public.len()];
    assert!(ark_ff::Zero::is_zero(&key.input_sum(&zeros).unwrap()));
    assert_eq!(key.accepts(proof, &public[1..]), Err(Error::Plan));
    changed.push(Fr::ZERO);
    assert_eq!(key.accepts(proof, &changed), Err(Error::Plan));
}

#[test]
fn fresh_blinding_and_wrong_witness() {
    let setup = crate::Setup::generate().unwrap();
    let owner = setup.verifier().unwrap();
    let req = crate::tests::request(owner.digest());
    let bytes = setup.encode();
    let key = crate::HolderCache::default()
        .prefetch(owner.digest(), &bytes)
        .unwrap();
    let c = crate::tests::imported(1, &["2009-05-23"], false);
    let relation = Relation::prepare(&req, &key.validated(&req).unwrap(), &c).unwrap();
    let public = relation.statement.public();
    let mut fast = Prover::portable(&key.template, &key.pk, None).unwrap();
    let mut wrong = relation.clone();
    wrong.statement.answer = !wrong.statement.answer;
    let mut z = relation
        .clone()
        .assign_with(key.template.variables, true)
        .unwrap();
    coins::check_key_binding(&z, &key, owner.digest(), &bytes);
    // Change only one blinder at a time, including both field endpoints.
    let compare = |r, s| {
        let proof = fast.blinded(&key, &z, &[r, s]).unwrap();
        assert_eq!(proof, Prover::Arkworks.blinded(&key, &z, &[r, s]).unwrap());
        assert!(Groth16::<Bn254>::verify_proof(&owner.prepared, &proof, &public).unwrap());
        proof
    };
    let base = compare(Fr::ZERO, Fr::ZERO);
    let r_only = compare(-Fr::ONE, Fr::ZERO);
    let s_only = compare(Fr::ZERO, -Fr::ONE);
    assert_eq!(base.a, s_only.a);
    assert_ne!(base.a, r_only.a);
    assert_eq!(base.b, r_only.b);
    assert_ne!(base.b, s_only.b);
    let mut different_key = key.clone();
    different_key.pk = Arc::new((*key.pk).clone());
    assert_eq!(
        fast.blinded(&different_key, &z, &[Fr::ONE, Fr::ONE]),
        Err(Error::Plan)
    );
    for prover in [&fast, &Prover::Arkworks] {
        // Observe the actual synthesis selected by prove, not just an
        // explicitly enabled assignment in the wire comparison above.
        crate::witness::LAST_HINTS.set(None);
        let a = prover.prove(&key, relation.clone()).unwrap();
        let hits = crate::witness::LAST_HINTS.take().unwrap();
        match prover {
            Prover::Portable(_) => assert!(hits.sponge > 0, "{hits:?}"),
            Prover::Arkworks => assert_eq!(hits, crate::r1cs::hints::Hits::default()),
        }
        let b = prover.prove(&key, relation.clone()).unwrap();
        assert_ne!(a.a, b.a);
        assert_ne!(a.b, b.b);
        // For a fixed assignment the two differences are scaled deltas.
        // In particular, s = r (or a constant offset) fails this check.
        assert_ne!(
            Bn254::pairing(a.a - b.a, key.pk.vk.delta_g2),
            Bn254::pairing(key.pk.delta_g1, a.b - b.b)
        );
        for proof in [a, b] {
            assert!(Groth16::<Bn254>::verify_proof(&owner.prepared, &proof, &public).unwrap());
        }
        assert_eq!(prover.prove(&key, wrong.clone()), Err(Error::Proof));
        let check = |z: &[Fr]| prover.blinded(&key, z, &[Fr::ONE, Fr::ONE]);
        assert_eq!(check(&z[1..]), Err(Error::Plan));
        for i in [0, 2, 3, z.len() - 1] {
            z[i] += Fr::ONE;
            assert_eq!(
                check(&z),
                Err(if i == 0 { Error::Plan } else { Error::Proof })
            );
            z[i] -= Fr::ONE;
        }
        // No row reads the binding of the whole statement. A proof made for
        // another binding verifies under that binding and no other.
        z[1] += Fr::ONE;
        let other = check(&z).unwrap();
        let accepts = |public: &[Fr]| {
            Groth16::<Bn254>::verify_proof(&owner.prepared, &other, public).unwrap()
        };
        assert!(!accepts(&public));
        assert!(accepts(&z[1..=public.len()]));
        z[1] -= Fr::ONE;
    }
    // Even a locally inconsistent query plan must return an error.
    let Prover::Portable(plan) = &mut fast else {
        unreachable!()
    };
    Arc::get_mut(plan).unwrap().a = msm::Query::new(&key.pk.a_query[1..]);
    assert_eq!(fast.blinded(&key, &z, &[Fr::ONE; 2]), Err(Error::Plan));
}

// Nested joins must neither deadlock nor depend on the number of threads,
// with one caller or several sharing a pool.
#[test]
fn pools_of_any_size_agree() {
    let setup = crate::Setup::generate().unwrap();
    let owner = setup.verifier().unwrap();
    let req = crate::tests::request(owner.digest());
    let bytes = setup.encode();
    let c = crate::tests::imported(1, &["2009-05-23"], false);
    let coins = [Fr::from(3), -Fr::from(5)];
    let mut expected = None;
    for threads in [1, 2, 4, 8] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let key = pool
            .install(|| crate::HolderCache::default().prefetch(owner.digest(), &bytes))
            .unwrap();
        let relation = Relation::prepare(&req, &key.validated(&req).unwrap(), &c).unwrap();
        // The commitment is freshly blinded. Fix it after the first pool.
        let (z, public) = expected
            .get_or_insert_with(|| {
                let public = relation.statement.public();
                let z = relation.assign_with(key.template.variables, true).unwrap();
                let proof = Prover::Arkworks.blinded(&key, &z, &coins).unwrap();
                ((z, public), proof)
            })
            .0
            .clone();
        let proof = &expected.as_ref().unwrap().1;
        let fast = Prover::portable(&key.template, &key.pk, None).unwrap();
        let run = || {
            assert_eq!(&fast.blinded(&key, &z, &coins).unwrap(), proof);
            assert!(owner.accepts(proof, &public).unwrap());
        };
        pool.install(run);
        pool.install(|| (0..2 * threads).into_par_iter().for_each(|_| run()));
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| pool.install(run));
            }
        });
    }
}

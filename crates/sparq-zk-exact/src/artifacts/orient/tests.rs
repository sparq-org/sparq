use crate::artifacts::*;
use ark_relations::{gr1cs::Variable, lc};

// Independently synthesize both orders of x * (2y - 1) = public.
// x also occurs on both sides of a square. Include an empty factor
// and leave room in the evaluation domain for padding.
fn system(reverse: bool) -> ConstraintSystemRef<Fr> {
    let cs = ConstraintSystem::new_ref();
    cs.set_mode(SynthesisMode::Setup);
    let public = cs.new_input_variable(|| Ok(Fr::from(10))).unwrap();
    let x = cs.new_witness_variable(|| Ok(Fr::from(2))).unwrap();
    let y = cs.new_witness_variable(|| Ok(Fr::from(3))).unwrap();
    let mut left = lc!() + x;
    let mut right = lc!() + (Fr::from(2), y) - Variable::One;
    if reverse {
        std::mem::swap(&mut left, &mut right);
    }
    cs.enforce_r1cs_constraint(|| left, || right, || lc!() + public)
        .unwrap();
    cs.enforce_r1cs_constraint(
        || lc!() + x,
        || lc!() + x,
        || lc!() + (Fr::from(4), Variable::One),
    )
    .unwrap();
    cs.enforce_r1cs_constraint(
        || lc!() + public - (Fr::from(10), Variable::One),
        || lc!(),
        || lc!(),
    )
    .unwrap();
    cs.finalize();
    cs
}

#[test]
fn whole_products_preserve_the_assignment_relation() {
    let original = extract(system(false));
    let ordered = template(system(false));
    let expected = extract(system(true));
    assert_ne!(original.digest(), ordered.digest());
    assert_eq!(ordered.matrices, expected.matrices);
    assert_eq!(ordered.digest(), template(system(true)).digest());
    for t in [&original, &ordered] {
        let z = [1, 10, 2, 3].map(Fr::from);
        t.check(&z).unwrap();
        for j in 0..z.len() {
            let mut other = z;
            other[j] += Fr::from(1);
            assert!(t.check(&other).is_err());
        }
    }
}

#[test]
fn instance_evaluation_matches_arkworks() {
    let t = template(system(false));
    let cs = system(true);
    for point in [Fr::from(0), Fr::from(7), Fr::from(17)]
        .into_iter()
        .chain(t.domain.elements())
    {
        let (a, b, c, z, vars, n) =
            LibsnarkReduction::instance_map_with_evaluation::<Fr, Domain<Fr>>(cs.clone(), &point)
                .unwrap();
        assert_eq!((vars + 1, n), (t.variables, t.domain.size()));
        assert_eq!(z, t.domain.evaluate_vanishing_polynomial(point));
        for (values, expected) in t.evaluate(&point).iter().zip([a, b, c]) {
            assert_eq!(values.as_slice(), expected);
        }
    }
}

#[test]
fn same_size_keys_require_the_same_factor_order() {
    let original = extract(system(false));
    let ordered = template(system(false));
    for (own, other) in [(&original, &ordered), (&ordered, &original)] {
        let key = Artifact::generate(own).unwrap();
        key.validate_queries(own).unwrap();
        key.check_shape(other).unwrap();
        assert_eq!(key.validate_queries(other), Err(Error::Plan));
    }
}

#[test]
fn repeated_column_moves_to_b_in_both_products() {
    let row = |j| vec![(Fr::from(1), j)];
    let (x, y, z) = (row(2), row(3), row(4));
    let outputs = vec![row(1), row(0)];
    let mut t = Template {
        inputs: 2,
        matrices: vec![
            vec![x.clone(), x.clone()],
            vec![y.clone(), z.clone()],
            outputs.clone(),
        ],
        variables: 5,
        domain: Domain::new(4).unwrap(),
    };
    super::orient(&mut t);
    // Without occurrence weighting the first row ties and neither swaps.
    assert_eq!(t.matrices, [vec![y, z], vec![x.clone(), x], outputs]);
}

#[test]
fn base_matrix_matches_the_ordered_profile() {
    // A different digest requires an explicit setup migration decision,
    // even if all assignment checks and dimensions still match.
    assert_eq!(
        TEMPLATE.digest(),
        [
            212, 180, 225, 30, 115, 15, 209, 181, 147, 44, 231, 168, 104, 126, 196, 15, 129, 44,
            48, 151, 150, 226, 150, 21, 87, 22, 25, 123, 197, 204, 42, 197
        ]
    );
}

#[test]
fn previous_profile_setup_is_refused_even_with_its_own_pins() {
    use ark_ff::PrimeField;

    // The specialized ASK has no expression changes. Undo just the profile
    // factor in the last equality and check the previous published matrix.
    let mut previous = template(compile(Shape::BASE));
    let profile = Fr::from_be_bytes_mod_order(crate::PROFILE.as_bytes());
    for matrix in &mut previous.matrices {
        for (coefficient, _) in matrix.last_mut().unwrap() {
            if *coefficient == profile {
                *coefficient = Fr::from(1);
            } else if *coefficient == -profile {
                *coefficient = -Fr::from(1);
            }
        }
    }
    assert_eq!(
        previous.digest(),
        [
            197, 245, 249, 202, 5, 69, 3, 221, 220, 128, 187, 87, 207, 13, 49, 112, 140, 114, 12,
            157, 55, 201, 192, 234, 241, 226, 66, 59, 63, 193, 241, 51
        ]
    );
    let artifact = Artifact::generate(&previous).unwrap();
    artifact.validate_queries(&previous).unwrap();
    let pin = vk_digest(&artifact.pk.vk);
    let bytes = Setup(artifact, Shape::BASE).encode();
    let owner = artifact_digest(&bytes).unwrap();
    assert_eq!(
        HolderCache::default().prefetch(pin, &bytes).err(),
        Some(Error::Plan)
    );
    assert_eq!(
        VerifierKey::register_own(&bytes, owner).err(),
        Some(Error::Plan)
    );
}

#[test]
fn retain_original_on_either_cost_tie() {
    let row = |indices: &[usize]| {
        indices
            .iter()
            .map(|&j| (Fr::from(1), j))
            .collect::<Vec<_>>()
    };
    for (a, b) in [
        // Moving the constant to A saves an A column but leaves B tied.
        (vec![row(&[2])], vec![row(&[0])]),
        // Moving the last factor to A trades one B for three A columns.
        (vec![row(&[4]), row(&[0])], vec![row(&[3]), row(&[2, 3, 5])]),
    ] {
        let c = vec![row(&[1]); a.len()];
        let mut t = Template {
            inputs: 2,
            matrices: vec![a, b, c],
            variables: 6,
            domain: Domain::new(4).unwrap(),
        };
        let digest = t.digest();
        super::orient(&mut t);
        assert_eq!(t.digest(), digest);
    }
}

#[test]
fn instance_evaluation_at_domain_boundaries_and_real_shapes() {
    use rand::{rngs::StdRng, SeedableRng};
    let mut rng = StdRng::seed_from_u64(543);
    let mut check = |cs: ConstraintSystemRef<Fr>| {
        // Keep the original row order on both sides of this comparison.
        let t = extract(cs.clone());
        for point in [
            t.domain.sample_element_outside_domain(&mut rng),
            t.domain.element(t.matrices[0].len()),
            t.domain.element(t.matrices[0].len() + 1),
        ] {
            let (a, b, c, z, vars, n) = LibsnarkReduction::instance_map_with_evaluation::<
                Fr,
                Domain<Fr>,
            >(cs.clone(), &point)
            .unwrap();
            assert_eq!((vars + 1, n), (t.variables, t.domain.size()));
            assert_eq!(z, t.domain.evaluate_vanishing_polynomial(point));
            for (values, expected) in t.evaluate(&point).iter().zip([a, b, c]) {
                assert_eq!(values.as_slice(), expected);
            }
        }
    };

    for rows in [5, 6, 7, 13, 14, 15] {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Setup);
        let public = cs.new_input_variable(|| Ok(Fr::from(4))).unwrap();
        let x = cs.new_witness_variable(|| Ok(Fr::from(2))).unwrap();
        for _ in 0..rows {
            cs.enforce_r1cs_constraint(|| lc!() + x, || lc!() + x, || lc!() + public)
                .unwrap();
        }
        cs.finalize();
        assert_eq!(cs.num_constraints(), rows);
        check(cs);
    }
    check(compile(Shape::BASE));
    let mut req = crate::tests::request([1; 32]);
    req.query = "SELECT ?v { ?s <urn:payments:amount> ?v }".into();
    req.max_results = 8;
    req.max_bytes = 1 << 18;
    check(compile(req.shape().unwrap()));
}

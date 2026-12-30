use super::*;
use crate::artifacts::{extract, synthesize, Shape, SynthesisMode};
use ark_ff::{Field, UniformRand};
use ark_relations::lc;
use rand::{rngs::StdRng, Rng, SeedableRng};

// Compare every raw row before orienting the products. A prover and owner
// that share the same extraction bug could still accept each other's keys.
fn compare(cs: ConstraintSystemRef<Fr>) {
    let actual = matrices(&cs);
    cs.finalize();
    let expected = extract(cs);
    for (matrix, (a, b)) in actual.iter().zip(&expected.matrices).enumerate() {
        assert_eq!(a.len(), b.len());
        for (row, (x, y)) in a.iter().zip(b).enumerate() {
            assert_eq!(x, y, "matrix {matrix}, row {row}");
        }
    }
    assert_eq!(actual.len(), expected.matrices.len());
}

#[test]
fn real_rows_match_arkworks() {
    use crate::{IssuerKey, StatusPolicy};
    use sparq_merkle_suite::columns;

    for shape in [
        Shape::BASE,
        Shape {
            pseudonym: true,
            ..Shape::BASE
        },
        Shape {
            linkable: true,
            ..Shape::BASE
        },
        Shape {
            slots: 2,
            holder: true,
            status: true,
            ..Shape::BASE
        },
        Shape {
            subject: true,
            holder: true,
            status: true,
            ..Shape::BASE
        },
    ] {
        compare(synthesize(shape.check().unwrap()).unwrap());
    }

    for (schema, query) in [
        (columns::SCHEMA, "SELECT ?v { ?s <urn:payments:amount> ?v }"),
        (columns::WIDE_SCHEMA, "CONSTRUCT { ?s <urn:value> ?v } WHERE { ?s <urn:payments:amount> ?v }"),
        (columns::NUMERIC_SCHEMA, "SELECT ?v { ?s <urn:payments:amount> ?v FILTER(?v > 0) }"),
        (columns::INDEXED_SCHEMA, "SELECT ?v { <urn:s> ?p ?v }"),
        (columns::TEXT_SCHEMA, "SELECT (UCASE(?name) AS ?v) { ?s <https://schema.org/name> ?name }"),
        (columns::REFERENCE_SCHEMA, "BASE <https://example.org/> SELECT (IRI(?x) AS ?v) { ?s <https://schema.org/name> ?x }"),
    ] {
        let mut req = crate::tests::request([1; 32]);
        for issuer in &mut req.issuers {
            issuer.schema = schema;
        }
        req.query = query.into();
        req.max_results = 256;
        req.max_bytes = 1 << 20;
        let shape = req.shape_for_generation().unwrap();
        let program = shape.program.as_ref().unwrap();
        assert_eq!(shape.schema, schema);
        assert_eq!(program.has_text_transform(), schema == columns::TEXT_SCHEMA);
        assert_eq!(program.has_reference_resolver(), schema == columns::REFERENCE_SCHEMA);
        compare(synthesize(shape).unwrap());
    }

    // Exercise program rows together with the slot and policy checks.
    let mut req = crate::tests::request([1; 32]);
    req.query = "SELECT ?v { ?s <urn:payments:amount> ?v }".into();
    req.max_results = 16;
    req.max_bytes = 1 << 18;
    let mut checked = req.clone();
    checked.max_credentials = 2;
    checked.checks.holder_binding = Some(vec![]);
    checked.checks.status = Some(StatusPolicy {
        accepted: vec![[1; 32]],
        allow_missing: false,
    });
    checked.check_fields(checked.verification_key).unwrap();
    let shape = checked.shape_for_generation().unwrap();
    assert_eq!(shape.slots, 2);
    assert!(shape.holder && shape.status && shape.program.is_some());
    compare(synthesize(shape).unwrap());

    req.issuers.truncate(1);
    let key = columns::link::SigningKey::ed25519([7; 32]);
    req.issuers[0].key = IssuerKey::Linkable(key.public_key());
    req.check_fields(req.verification_key).unwrap();
    let shape = req.shape_for_generation().unwrap();
    assert!(shape.linkable && shape.program.is_some());
    compare(synthesize(shape).unwrap());
}

#[test]
fn unused_nested_lc_changes_duplicate_handling() {
    for nested in [false, true] {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Setup);
        let y = cs.new_input_variable(|| Ok(Fr::ONE)).unwrap();
        let x = cs.new_witness_variable(|| Ok(Fr::ONE)).unwrap();
        let duplicate = cs
            .new_lc(|| Lc(vec![(Fr::ONE, x), (Fr::ONE, y), (-Fr::ONE, x)]))
            .unwrap();
        cs.enforce_r1cs_constraint(|| lc!() + duplicate, || lc!() + duplicate, Lc::zero)
            .unwrap();
        if nested {
            let _ = cs.new_lc(|| lc!() + duplicate + y).unwrap();
        }
        assert_eq!(matrices(&cs)[0][0].len(), if nested { 1 } else { 3 });
        compare(cs);
    }
}

#[test]
fn compacted_rows_release_duplicate_storage() {
    for width in [2, 3, 64, 4096] {
        for uses in [1, 3] {
            let cs = ConstraintSystem::new_ref();
            cs.set_mode(SynthesisMode::Setup);
            let y = cs.new_input_variable(|| Ok(Fr::ONE)).unwrap();
            let x = cs.new_witness_variable(|| Ok(Fr::ONE)).unwrap();
            let duplicate = cs.new_lc(|| Lc(vec![(Fr::ONE, x); width])).unwrap();
            for _ in 0..uses {
                cs.enforce_r1cs_constraint(|| lc!() + duplicate, Lc::zero, Lc::zero)
                    .unwrap();
            }
            // Even a dead nested expression triggers global compaction.
            let _ = cs.new_lc(|| lc!() + duplicate + y).unwrap();
            let rows = matrices(&cs);
            cs.finalize();
            let reference = extract(cs);
            assert_eq!(rows, reference.matrices);
            assert_eq!(rows[0].len(), uses);
            for (row, expected) in rows[0].iter().zip(&reference.matrices[0]) {
                assert_eq!(row.len(), 1);
                assert!(
                    row.capacity() <= expected.capacity(),
                    "width {width}, uses {uses}, retained {} slots, expected {}",
                    row.capacity(),
                    expected.capacity()
                );
            }
        }
    }
}

#[test]
fn shared_rows_and_coefficient_cache_boundary() {
    let cs = ConstraintSystem::new_ref();
    cs.set_mode(SynthesisMode::Setup);
    let y = cs.new_input_variable(|| Ok(Fr::ONE)).unwrap();
    let mut wide = Lc::zero();
    for i in 0..MAX_COEFFICIENTS + 2 {
        let x = cs.new_witness_variable(|| Ok(Fr::ONE)).unwrap();
        wide.push((Fr::from(10 + i as u64), x));
    }
    let wide = cs.new_lc(|| wide).unwrap();
    let shared = cs.new_lc(|| lc!() + (Fr::from(5), wide) + y).unwrap();
    // A row is also an intermediate and is read with different weights.
    cs.enforce_r1cs_constraint(
        || lc!() + shared,
        || lc!() - shared + (Fr::from(2), wide),
        || lc!() + shared + (Fr::from(4), shared),
    )
    .unwrap();
    cs.enforce_r1cs_constraint(|| lc!() + shared, Lc::zero, || lc!() + shared)
        .unwrap();
    compare(cs);
}

#[test]
fn random_symbolic_systems_match_arkworks() {
    let mut rng = StdRng::seed_from_u64(88317);
    for test in 0..128 {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Setup);
        let mut vars = vec![
            Variable::zero(),
            Variable::one(),
            cs.new_input_variable(|| Ok(Fr::ONE)).unwrap(),
        ];
        for _ in 0..6 {
            vars.push(cs.new_witness_variable(|| Ok(Fr::ONE)).unwrap());
        }
        let combination = |rng: &mut StdRng, vars: &[Variable]| {
            let mut out = Lc::zero();
            for _ in 0..rng.gen_range(0..7) {
                let v = vars[rng.gen_range(0..vars.len())];
                let k = match rng.gen_range(0..6) {
                    0 => Fr::zero(),
                    1 => Fr::ONE,
                    2 => -Fr::ONE,
                    _ => Fr::rand(rng),
                };
                out.push((k, v));
                if rng.gen_bool(0.25) {
                    out.push((-k, v));
                }
            }
            out
        };
        let base = vars.len();
        if test % 4 != 0 {
            for _ in 0..40 {
                let v = cs.new_lc(|| combination(&mut rng, &vars)).unwrap();
                vars.push(v);
            }
        }
        if test % 4 == 1 {
            vars.truncate(base);
        }
        for _ in 0..test % 33 {
            let a = combination(&mut rng, &vars);
            let b = combination(&mut rng, &vars);
            let c = combination(&mut rng, &vars);
            cs.enforce_r1cs_constraint(|| a, || b, || c).unwrap();
        }
        compare(cs);
    }
}

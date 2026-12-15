//! Per-template verifier setup and independent holder validation. The auxiliary
//! powers are public CRS elements. No trapdoor scalars go to the holder.
use crate::{relation::Relation, Digest, Error};
use ark_bn254::{Bn254, Fr, G1Affine, G1Projective as G1, G2Affine, G2Projective as G2};
use ark_ec::{
    pairing::Pairing, scalar_mul::BatchMulPreprocessing, AffineRepr, PrimeGroup, VariableBaseMSM,
};
use ark_ff::{Field, UniformRand, Zero};
use ark_groth16::{prepare_verifying_key, PreparedVerifyingKey, ProvingKey, VerifyingKey};
use ark_poly::{EvaluationDomain, Radix2EvaluationDomain as Domain};
use ark_relations::gr1cs::{
    ConstraintSynthesizer, ConstraintSystem, Matrix, SynthesisMode, R1CS_PREDICATE_LABEL,
};
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize, Valid};
use rand::rngs::OsRng;
use sha2::{Digest as _, Sha256};
use std::sync::LazyLock;

pub(crate) struct Template {
    pub matrices: Vec<Matrix<Fr>>,
    pub variables: usize,
    pub domain: Domain<Fr>,
}

pub(crate) static TEMPLATE: LazyLock<Template> = LazyLock::new(|| {
    let cs = ConstraintSystem::new_ref();
    cs.set_mode(SynthesisMode::Setup);
    Relation::template()
        .generate_constraints(cs.clone())
        .expect("static relation");
    cs.finalize();
    assert_eq!(cs.num_instance_variables(), 2);
    let domain = Domain::new(cs.num_constraints() + 2).expect("bounded domain");
    let mut all = cs.to_matrices().expect("R1CS");
    assert_eq!(all.len(), 1);
    let matrices = all.remove(R1CS_PREDICATE_LABEL).expect("R1CS");
    Template {
        matrices,
        variables: cs.num_witness_variables() + 2,
        domain,
    }
});

#[derive(Clone, CanonicalSerialize, CanonicalDeserialize)]
pub struct Setup {
    pub(crate) pk: ProvingKey<Bn254>,
    powers: Vec<G1Affine>,
    tau: G2Affine,
}

/// Only constructed after checking the key against the local R1CS.
pub struct Approved {
    pub(crate) pk: ProvingKey<Bn254>,
    pub(crate) verifier: VerifierKey,
}

/// Keep this verifier-owned key pinned separately from holder material.
pub struct VerifierKey {
    pub(crate) prepared: PreparedVerifyingKey<Bn254>,
    pub(crate) digest: Digest,
}
impl VerifierKey {
    fn new(vk: &VerifyingKey<Bn254>) -> Self {
        let mut bytes = vec![];
        vk.serialize_compressed(&mut bytes).expect("vector");
        Self {
            prepared: prepare_verifying_key(vk),
            digest: Sha256::digest(bytes).into(),
        }
    }
    pub fn digest(&self) -> Digest {
        self.digest
    }
}

impl Approved {
    /// Import the canonical artifact from an untrusted key generator. Enforce
    /// the local profile's size cap before decoding variable-length vectors.
    pub fn import(bytes: &[u8]) -> crate::Result<Self> {
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(Error::Capacity);
        }
        let mut reader = bytes;
        let setup = Setup::deserialize_compressed_unchecked(&mut reader).map_err(|_| Error::Key)?;
        if !reader.is_empty() || setup.encode() != bytes {
            return Err(Error::Key);
        }
        // validate() checks every point before any group operations.
        setup.validate()
    }

    pub fn verifier(&self) -> &VerifierKey {
        &self.verifier
    }
}

fn random(n: usize) -> Vec<Fr> {
    (0..n).map(|_| Fr::rand(&mut OsRng)).collect()
}

impl Setup {
    pub fn encode(&self) -> Vec<u8> {
        crate::witness::encode(self)
    }

    /// Generate locally at the verifier or trusted registry. One shape covers
    /// all admitted cutoffs and policies.
    pub fn generate() -> crate::Result<Self> {
        let t = &*TEMPLATE;
        let d = t.domain;
        let n = d.size();
        let tau = d.sample_element_outside_domain(&mut OsRng);
        let [alpha, beta, gamma, delta] = std::array::from_fn(|_| Fr::rand(&mut OsRng));
        let gi = gamma.inverse().ok_or(Error::Key)?;
        let di = delta.inverse().ok_or(Error::Key)?;
        let u = d.evaluate_all_lagrange_coefficients(tau);
        let [a, b, c] = std::array::from_fn(|i| {
            let mut col = vec![Fr::zero(); t.variables];
            let m = &t.matrices[i];
            if i == 0 {
                col[..2].copy_from_slice(&u[m.len()..m.len() + 2]);
            }
            for (row, w) in m.iter().zip(&u) {
                for &(coefficient, j) in row {
                    col[j] += coefficient * w
                }
            }
            col
        });
        let abc = (0..t.variables)
            .map(|j| (beta * a[j] + alpha * b[j] + c[j]) * if j < 2 { gi } else { di })
            .collect::<Vec<_>>();
        let powers = std::iter::successors(Some(Fr::from(1)), |x| Some(*x * tau))
            .take(n + 1)
            .collect::<Vec<_>>();
        let z = d.evaluate_vanishing_polynomial(tau) * di;
        let h = powers[..n - 1].iter().map(|p| *p * z).collect::<Vec<_>>();
        let g = G1::generator();
        let q = G2::generator();
        let table = BatchMulPreprocessing::new(g, n);
        let vk = VerifyingKey {
            alpha_g1: (g * alpha).into(),
            beta_g2: (q * beta).into(),
            gamma_g2: (q * gamma).into(),
            delta_g2: (q * delta).into(),
            gamma_abc_g1: table.batch_mul(&abc[..2]),
        };
        let pk = ProvingKey {
            vk,
            beta_g1: (g * beta).into(),
            delta_g1: (g * delta).into(),
            a_query: table.batch_mul(&a),
            b_g1_query: table.batch_mul(&b),
            b_g2_query: BatchMulPreprocessing::new(q, n).batch_mul(&b),
            h_query: table.batch_mul(&h),
            l_query: table.batch_mul(&abc[2..]),
        };
        Ok(Self {
            pk,
            powers: table.batch_mul(&powers),
            tau: (q * tau).into(),
        })
    }

    pub fn verifier(&self) -> VerifierKey {
        VerifierKey::new(&self.pk.vk)
    }

    /// Validate even verifier-generated keys once, before accessing a wallet.
    /// Each batch uses fresh private coefficients after the artifact is fixed.
    pub fn validate(self) -> crate::Result<Approved> {
        self.check().map_err(|_| Error::Key)?;
        self.validate_queries(&TEMPLATE)?;
        Ok(Approved {
            verifier: self.verifier(),
            pk: self.pk,
        })
    }

    fn validate_queries(&self, t: &Template) -> crate::Result<()> {
        let p = &self.pk;
        let v = &p.vk;
        let g = G1Affine::generator();
        let q = G2Affine::generator();
        let n = t.domain.size();
        let len = t.variables;
        if self.powers.len() != n + 1
            || self.powers[0] != g
            || self.powers[n] == g
            || p.h_query.len() != n - 1
            || p.l_query.len() != len - 2
            || v.gamma_abc_g1.len() != 2
            || p.a_query.len() != len
            || p.b_g1_query.len() != len
            || p.b_g2_query.len() != len
        {
            return Err(Error::Plan);
        }
        let pair = |a: G1Affine, b: G2Affine| Bn254::pairing(a, b);
        if self.tau.is_zero()
            || v.alpha_g1.is_zero()
            || v.beta_g2.is_zero()
            || v.gamma_g2.is_zero()
            || v.delta_g2.is_zero()
            || v.gamma_abc_g1[1].is_zero()
            || pair(p.beta_g1, q) != pair(g, v.beta_g2)
            || pair(p.delta_g1, q) != pair(g, v.delta_g2)
            || pair(p.h_query[0], v.delta_g2) != Bn254::pairing(self.powers[n] - g, q)
        {
            return Err(Error::Key);
        }
        // tau^i and H_i = tau^i Z(tau)/delta have the same recurrence.
        for seq in [&self.powers, &p.h_query] {
            let r = random(seq.len() - 1);
            if Bn254::pairing(G1::msm_unchecked(&seq[1..], &r), q)
                != Bn254::pairing(G1::msm_unchecked(&seq[..r.len()], &r), self.tau)
            {
                return Err(Error::Key);
            }
        }
        // Evaluate random linear combinations of the LOCAL QAP columns
        // in G1 by interpolating their row sums against the checked powers.
        let r = random(len);
        let eval = |i: usize| {
            let m = &t.matrices[i];
            let mut values = vec![Fr::zero(); n];
            for (out, row) in values.iter_mut().zip(m) {
                *out = row.iter().map(|&(c, j)| c * r[j]).sum();
            }
            if i == 0 {
                values[m.len()..m.len() + 2].copy_from_slice(&r[..2])
            }
            t.domain.ifft_in_place(&mut values);
            G1::msm_unchecked(&self.powers[..n], &values)
        };
        let a = eval(0);
        let b = eval(1);
        let b2 = G2::msm_unchecked(&p.b_g2_query, &r);
        if a != G1::msm_unchecked(&p.a_query, &r)
            || b != G1::msm_unchecked(&p.b_g1_query, &r)
            || Bn254::pairing(b, q) != Bn254::pairing(g, b2)
        {
            return Err(Error::Plan);
        }
        let public = G1::msm_unchecked(&v.gamma_abc_g1, &r[..2]);
        let private = G1::msm_unchecked(&p.l_query, &r[2..]);
        if Bn254::pairing(public, v.gamma_g2) + Bn254::pairing(private, v.delta_g2)
            != Bn254::pairing(a, v.beta_g2)
                + Bn254::pairing(v.alpha_g1, b2)
                + Bn254::pairing(eval(2), q)
        {
            return Err(Error::Key);
        }
        Ok(())
    }
}

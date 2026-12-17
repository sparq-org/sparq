//! Holder-only Groth16. Preparation follows canonical key decoding and the
//! full query checks. No plan, matrix or witness hint comes from the peer.
mod map;
mod msm;
mod ntt;

use crate::{artifacts::Template, relation::Relation, Approved, Error, Result};
use ark_bn254::{Bn254, Fr};
use ark_ec::CurveGroup;
use ark_ff::{Field, UniformRand};
use ark_groth16::{Groth16, Proof, ProvingKey};
use ark_poly::EvaluationDomain;
use rand::rngs::OsRng;
use rayon::prelude::*;
use std::sync::Arc;

const FAST: bool = cfg!(feature = "fast-prover");

/// Holder implementation selected at build time. This label is for local
/// measurements only and is never part of a statement or presentation.
pub const PROVER: &str = if FAST { "portable" } else { "arkworks" };

#[derive(Clone)]
pub(crate) enum Prover {
    Arkworks,
    Portable(Arc<Prepared>),
}

// Owned by one approval, shared by its clones. The only retained data are
// functions of the validated public key and the locally compiled relation.
pub(crate) struct Prepared {
    rows: map::Rows,
    transform: ntt::Plan,
    h: msm::glv::Table,
    a: msm::Query,
    b: msm::Query,
    b2: msm::Query,
    l: msm::Query,
}

impl Prover {
    pub(crate) fn prepare(t: &Template, pk: &ProvingKey<Bn254>) -> Result<Self> {
        if FAST {
            Self::portable(t, pk)
        } else {
            Ok(Self::Arkworks)
        }
    }

    fn portable(t: &Template, pk: &ProvingKey<Bn254>) -> Result<Self> {
        let n = t.domain.size();
        if n != pk.h_query.len() + 1 || n != (t.matrices[0].len() + 2).next_power_of_two() {
            return Err(Error::Plan);
        }
        Ok(Self::Portable(Arc::new(Prepared {
            rows: map::Rows::new(t)?,
            transform: ntt::Plan::new(n, t.domain.group_gen())?,
            h: msm::glv::Table::new(&pk.h_query),
            a: msm::Query::new(&pk.a_query),
            b: msm::Query::new(&pk.b_g1_query),
            b2: msm::Query::new(&pk.b_g2_query),
            l: msm::Query::new(&pk.l_query),
        })))
    }

    pub(crate) fn prove(&self, key: &Approved, relation: Relation) -> Result<Proof<Bn254>> {
        let z = relation.assign_with(key.template.variables, matches!(self, Self::Portable(_)))?;
        self.blinded(key, &z, Fr::rand(&mut OsRng), Fr::rand(&mut OsRng))
    }

    // Only this module's differential tests can supply the coins directly.
    fn blinded(&self, key: &Approved, z: &[Fr], r: Fr, s: Fr) -> Result<Proof<Bn254>> {
        let t = &key.template;
        let pk = &key.pk;
        match self {
            Self::Arkworks => {
                t.check(z)?;
                Ok(Groth16::<Bn254>::create_proof_with_reduction_and_matrices(
                    pk,
                    r,
                    s,
                    &t.matrices,
                    2,
                    t.matrices[0].len(),
                    z,
                )?)
            }
            Self::Portable(plan) => {
                if z.len() != t.variables || z.first() != Some(&Fr::ONE) {
                    return Err(Error::Plan);
                }
                // Every original row must hold, also in release builds.
                let rows = plan.rows.check(t, z)?;
                let h = plan.transform.quotient(rows)?;
                let scalars = z
                    .par_iter()
                    .map(|&x| msm::Scalar::from_fr(x))
                    .collect::<Vec<_>>();
                let a = plan.a.run(&pk.a_query, &scalars) + pk.vk.alpha_g1 + pk.delta_g1 * r;
                let b1 = plan.b.run(&pk.b_g1_query, &scalars) + pk.beta_g1;
                let b2 = plan.b2.run(&pk.b_g2_query, &scalars) + pk.vk.beta_g2 + pk.vk.delta_g2 * s;
                let l = plan.l.run(&pk.l_query, &scalars[2..]);
                let high = plan.h.run(&pk.h_query, &h);
                // s*A already includes r*s*delta. Using unblinded B1 here
                // cancels the +r*s*delta and -r*s*delta of the stock formula.
                let c = l + high + a * s + b1 * r;
                Ok(Proof {
                    a: a.into_affine(),
                    b: b2.into_affine(),
                    c: c.into_affine(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::cross_verify;

//! Holder-only Groth16. Preparation follows canonical key decoding and the
//! full query checks. No plan, matrix or witness hint comes from the peer.
mod coins;
mod map;
mod msm;
mod ntt;

use crate::{artifacts::Template, relation::Relation, Approved, Error, Result};
use ark_bn254::{Bn254, Fr, G1Projective, G2Projective};
use ark_ec::CurveGroup;
use ark_ff::Field;
use ark_groth16::{Groth16, Proof, ProvingKey};
use ark_poly::EvaluationDomain;
use std::sync::Arc;
use zeroize::Zeroizing;

const FAST: bool = cfg!(feature = "fast-prover");

/// Holder implementation selected at build time. This label is for local
/// measurements only and is never part of a statement or presentation.
pub const PROVER: &str = if FAST { "portable" } else { "arkworks" };

#[derive(Clone)]
pub(crate) enum Prover {
    Arkworks,
    Portable(Arc<Prepared>),
}

// Only the transform is shared across approvals. All other tables
// are bound to this exact validated key and locally compiled template.
pub(crate) struct Prepared {
    key: Arc<ProvingKey<Bn254>>,
    template: Arc<Template>,
    rows: map::Rows,
    transform: Arc<ntt::Plan>,
    h: msm::glv::Table,
    a: msm::Query,
    b: msm::Query,
    b2: msm::Query,
    l: msm::Query,
}

impl Prover {
    pub(crate) fn prepare(
        t: &Arc<Template>,
        pk: &Arc<ProvingKey<Bn254>>,
        cached: Option<&Self>,
    ) -> Result<Self> {
        if FAST {
            Self::portable(t, pk, cached)
        } else {
            Ok(Self::Arkworks)
        }
    }

    fn portable(
        t: &Arc<Template>,
        pk: &Arc<ProvingKey<Bn254>>,
        cached: Option<&Self>,
    ) -> Result<Self> {
        let n = t.domain.size();
        if n != pk.h_query.len() + 1 || n != (t.matrices[0].len() + t.inputs).next_power_of_two() {
            return Err(Error::Plan);
        }
        let transform = match cached {
            Some(Self::Portable(p)) if p.template.domain == t.domain => p.transform.clone(),
            _ => Arc::new(ntt::Plan::new(n, t.domain.group_gen())?),
        };
        Ok(Self::Portable(Arc::new(Prepared {
            key: pk.clone(),
            template: t.clone(),
            rows: map::Rows::new(t)?,
            transform,
            h: msm::glv::Table::new(&pk.h_query),
            a: msm::Query::new(&pk.a_query),
            b: msm::Query::new(&pk.b_g1_query),
            b2: msm::Query::new(&pk.b_g2_query),
            l: msm::Query::new(&pk.l_query),
        })))
    }

    pub(crate) fn shares_transform(&self, other: &Self) -> bool {
        matches!((self,other), (Self::Portable(a),Self::Portable(b)) if Arc::ptr_eq(&a.transform,&b.transform))
    }

    pub(crate) fn bytes(&self, include_transform: bool) -> usize {
        let Self::Portable(p) = self else { return 0 };
        let shared = if include_transform {
            p.transform.bytes()
        } else {
            0
        };
        shared
            + p.rows.bytes()
            + p.h.bytes()
            + p.a.bytes()
            + p.b.bytes()
            + p.b2.bytes()
            + p.l.bytes()
    }

    pub(crate) fn prove(&self, key: &Approved, relation: Relation) -> Result<Proof<Bn254>> {
        let z = Zeroizing::new(
            relation.assign_with(key.template.variables, matches!(self, Self::Portable(_)))?,
        );
        let coins = coins::fresh(&z, key)?;
        self.blinded(key, &z, &coins)
    }

    // Only this module's differential tests can supply the coins directly.
    fn blinded(&self, key: &Approved, z: &[Fr], coins: &[Fr; 2]) -> Result<Proof<Bn254>> {
        let [r, s] = coins;
        let t = &key.template;
        let pk = &key.pk;
        match self {
            Self::Arkworks => {
                t.check(z)?;
                Ok(Groth16::<Bn254>::create_proof_with_reduction_and_matrices(
                    pk,
                    *r,
                    *s,
                    &t.matrices,
                    t.inputs,
                    t.matrices[0].len(),
                    z,
                )?)
            }
            Self::Portable(plan) => {
                if !Arc::ptr_eq(&plan.key, pk) || !Arc::ptr_eq(&plan.template, t) {
                    return Err(Error::Plan);
                }
                if z.len() != t.variables || z.first() != Some(&Fr::ONE) {
                    return Err(Error::Plan);
                }
                // Every original row must hold, also in release builds.
                let rows = plan.rows.check(t, z)?;
                let scalars = msm::Scalar::split_all(z)?;
                // The quotient feeds only H. Overlap it with the other sums,
                // which are independent and leave cores idle on their own.
                let (high, ((a, b1), (b2, l))) = rayon::join(
                    || plan.h.run(&pk.h_query, &plan.transform.quotient(rows)?),
                    || {
                        rayon::join(
                            || {
                                rayon::join(
                                    || plan.a.run(&pk.a_query, &scalars),
                                    || plan.b.run(&pk.b_g1_query, &scalars),
                                )
                            },
                            || {
                                rayon::join(
                                    || plan.b2.run(&pk.b_g2_query, &scalars),
                                    || plan.l.run(&pk.l_query, &scalars[t.inputs..]),
                                )
                            },
                        )
                    },
                );
                let a = a? + pk.vk.alpha_g1 + pk.delta_g1 * r;
                let b1 = b1? + pk.beta_g1;
                let b2 = b2? + pk.vk.beta_g2 + pk.vk.delta_g2 * s;
                let (l, high) = (l?, high?);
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

/// The sums that one of several proving parties computes from its additive
/// share of the assignment.
pub(crate) struct Sums {
    pub a: G1Projective,
    pub b1: G1Projective,
    pub b2: G2Projective,
    /// The private wires and the quotient. Mask it before it leaves the party.
    pub c: G1Projective,
}

impl Prover {
    /// The tables for [`Prepared::sums`], also without the fast prover.
    pub(crate) fn tables(&self, key: &Approved) -> Result<Arc<Prepared>> {
        match self {
            Self::Portable(p) => Ok(p.clone()),
            Self::Arkworks => match Self::portable(&key.template, &key.pk, None)? {
                Self::Portable(p) => Ok(p),
                Self::Arkworks => Err(Error::Plan),
            },
        }
    }
}

impl Prepared {
    /// `z` is an additive share of the assignment. `rows` is as in
    /// [`ntt::Plan::summand`], with the public inputs after the rows of A.
    pub(crate) fn sums(&self, z: &[Fr], rows: [Zeroizing<Vec<Fr>>; 5]) -> Result<Sums> {
        let (pk, t) = (&self.key, &self.template);
        let n = t.domain.size();
        if z.len() != t.variables || rows.iter().any(|r| r.len() != n) {
            return Err(Error::Plan);
        }
        let scalars = msm::Scalar::split_all(z)?;
        let (high, ((a, b1), (b2, l))) = rayon::join(
            || self.h.run(&pk.h_query, &self.transform.summand(rows)),
            || {
                rayon::join(
                    || {
                        rayon::join(
                            || self.a.dense(&pk.a_query, &scalars),
                            || self.b.dense(&pk.b_g1_query, &scalars),
                        )
                    },
                    || {
                        rayon::join(
                            || self.b2.dense(&pk.b_g2_query, &scalars),
                            || self.l.dense(&pk.l_query, &scalars[t.inputs..]),
                        )
                    },
                )
            },
        );
        Ok(Sums {
            a: a?,
            b1: b1?,
            b2: b2?,
            c: l? + high?,
        })
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::cross_verify;

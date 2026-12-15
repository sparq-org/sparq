use crate::{Digest, Plan, Request, METHOD, PROFILE};
use ark_bn254::Fr;
use ark_ec::{AffineRepr, CurveGroup};
use ark_ed_on_bn254::{EdwardsAffine as Point, EdwardsProjective, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField};
use sha2::{Digest as _, Sha256};
use sparq_merkle_suite::columns::{identity, limbs, schema_digest, MESSAGE, SUITE};
use sparq_zk::poseidon2::hash;
use std::sync::LazyLock;

pub const STATEMENT: u64 = u64::from_be_bytes(*b"EXACTST1");
pub const DATASET: u64 = u64::from_be_bytes(*b"EXACTDS1");

pub static BASES: LazyLock<[EdwardsProjective; 3]> = LazyLock::new(|| {
    [0u8, 1, 2].map(|index| {
        for counter in 0u32.. {
            let bytes = Sha256::new_with_prefix(b"sparq/exact-g16/commit/v1")
                .chain_update([index])
                .chain_update(counter.to_be_bytes())
                .finalize();
            let y = Fr::from_be_bytes_mod_order(&bytes);
            if y.into_bigint().to_bytes_be() != bytes.as_slice() {
                continue;
            }
            if let Some(p) = Point::get_point_from_y_unchecked(y, false) {
                let p = p.clear_cofactor();
                if !p.is_zero() && p.is_on_curve() && p.is_in_correct_subgroup_assuming_on_curve() {
                    return p.into_group();
                }
            }
        }
        unreachable!()
    })
});

pub fn commit(message: Fr, r: Scalar) -> Point {
    let d = hash(&[DATASET.into(), MESSAGE.into(), 1u64.into(), message])
        .into_bigint()
        .to_bytes_be();
    (BASES[0] * r
        + BASES[1] * Scalar::from_be_bytes_mod_order(&d[..16])
        + BASES[2] * Scalar::from_be_bytes_mod_order(&d[16..]))
    .into_affine()
}

/// SHA-256 frames opaque verifier-reconstructed bytes. All values the circuit
/// actually consumes occur as explicit words of the same Poseidon2 fold.
#[derive(Default, Clone)]
pub struct Statement {
    pub context: [Fr; 2],
    pub keys: [[Fr; 5]; 2],
    pub schema_digest: [Fr; 2],
    pub has_second: bool,
    pub cutoff: u32,
    pub answer: bool,
    pub commitment: Point,
}
impl Statement {
    pub fn new(req: &Request, plan: Plan, answer: bool, commitment: Point) -> Self {
        let Plan::AnyBirthDateThrough(cutoff) = plan;
        let mut h = Sha256::new_with_prefix(b"EXACTX01");
        let result = if answer {
            r#"{"boolean":true,"head":{}}"#
        } else {
            r#"{"boolean":false,"head":{}}"#
        };
        for field in [
            METHOD,
            SUITE,
            PROFILE,
            "hidden/freshProof/SHA256/1x64/issuer-only/ASK/exact/[]",
            &req.domain,
            &req.query,
            result,
        ] {
            h.update((field.len() as u64).to_be_bytes());
            h.update(field.as_bytes());
        }
        h.update(req.digest);
        h.update(req.challenge);
        h.update(req.from.to_be_bytes());
        h.update(req.until.to_be_bytes());
        h.update(req.max_bytes.to_be_bytes());
        h.update(req.max_results.to_be_bytes());
        h.update(req.verification_key);
        h.update([req.min_credentials, req.max_credentials]);
        h.update([req.issuers.len() as u8]);
        let context: Digest = h.finalize().into();
        let keys = std::array::from_fn(|i| {
            let Some(k) = req.issuers.get(i) else {
                return [Fr::from(0); 5];
            };
            let [a, b] = identity(&k.iri, &k.method).expect("admitted");
            [a, b, k.key.0.x, k.key.0.y, k.schema.into()]
        });
        Self {
            context: limbs(&context),
            keys,
            schema_digest: schema_digest(&req.allowed_types[0]),
            has_second: req.issuers.len() == 2,
            cutoff,
            answer,
            commitment,
        }
    }
    pub fn public(&self) -> Fr {
        let mut words = vec![STATEMENT.into()];
        words.extend(self.context);
        words.extend(self.keys.into_iter().flatten());
        words.extend(self.schema_digest);
        words.extend([
            self.has_second.into(),
            self.cutoff.into(),
            self.answer.into(),
            self.commitment.y,
            (self.commitment.x > -self.commitment.x).into(),
        ]);
        hash(&words)
    }
}

use crate::{Plan, Request, PROFILE};
use ark_bn254::Fr;
use ark_ec::{AffineRepr, CurveGroup};
use ark_ed_on_bn254::{EdwardsAffine as Point, EdwardsProjective, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField};
use sha2::{Digest as _, Sha256};
use sparq_merkle_suite::columns::{identity, limbs, schema_digest};
use sparq_zk::poseidon2::hash;
use std::sync::LazyLock;

pub const STATEMENT: u64 = u64::from_be_bytes(*b"EXACTST2");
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

pub fn commit(messages: &[Fr], r: Scalar, domain: u64) -> Point {
    let mut data = vec![
        DATASET.into(),
        domain.into(),
        Fr::from(messages.len() as u64),
    ];
    data.extend(messages);
    let d = hash(&data).into_bigint().to_bytes_be();
    (BASES[0] * r
        + BASES[1] * Scalar::from_be_bytes_mod_order(&d[..16])
        + BASES[2] * Scalar::from_be_bytes_mod_order(&d[16..]))
    .into_affine()
}

use crate::admission::{Shape, MAX_KEYS};
use sparq_merkle_suite::columns::time_code;
pub const AUTH: u64 = u64::from_be_bytes(*b"EXACTAU1");
pub const HOLDER: u64 = u64::from_be_bytes(*b"EXACTHL1");

/// The verifier builds each tuple from its resolved issuer set. The issuer
/// class is the first index of that IRI, independent of method and key.
#[derive(Clone)]
pub struct Statement {
    pub shape: Shape,
    pub release: crate::plan::Release,
    pub context: [Fr; 2],
    pub digest: [Fr; 2],
    pub revealed: Vec<Fr>,
    pub key_count: usize,
    pub keys: [[Fr; 8]; MAX_KEYS],
    pub schema_digest: [Fr; 2],
    pub times: [Fr; 2],
    pub minimum: u8,
    pub cutoff: u32,
    pub issuer_only: bool,
    pub allow_missing: bool,
    pub snapshots: [Option<Fr>; MAX_KEYS],
    pub answer: bool,
    pub commitment: Point,
    /// Hash commitment of the post-quantum method. Unused otherwise.
    pub pq_commitment: Fr,
}
impl Statement {
    pub fn blank(shape: Shape) -> Self {
        Self {
            release: shape
                .program
                .as_ref()
                .map_or_else(Default::default, |p| p.blank()),
            shape,
            context: Default::default(),
            digest: Default::default(),
            revealed: vec![],
            key_count: 0,
            keys: Default::default(),
            schema_digest: Default::default(),
            times: Default::default(),
            minimum: 0,
            cutoff: 0,
            issuer_only: false,
            allow_missing: false,
            snapshots: Default::default(),
            answer: false,
            commitment: Default::default(),
            pq_commitment: Default::default(),
        }
    }
    pub fn new(
        req: &Request,
        plan: &Plan,
        answer: bool,
        commitment: Point,
        release: crate::plan::Release,
    ) -> Self {
        let mut h = Sha256::new_with_prefix(b"EXACTX02");
        let json;
        let result = if let Some(g) = &release.graph {
            g.nquads()
        } else if let Some(s) = &release.select {
            json = crate::compact_json(&mut s.json());
            &json
        } else if answer {
            r#"{"boolean":true,"head":{}}"#
        } else {
            r#"{"boolean":false,"head":{}}"#
        };
        let frame = |h: &mut Sha256, s: &str| {
            h.update((s.len() as u64).to_be_bytes());
            h.update(s.as_bytes());
        };
        let kind = if release.graph.is_some() {
            "CONSTRUCT"
        } else if release.select.is_some() {
            "SELECT"
        } else {
            "ASK"
        };
        let presentation = format!("{}/freshProof/SHA256/{kind}/exact/[]", req.mode());
        for s in [
            req.method(),
            req.suite(),
            PROFILE,
            &presentation,
            &req.domain,
            &req.query,
            result,
        ] {
            frame(&mut h, s)
        }
        h.update(req.challenge);
        h.update(req.from.to_be_bytes());
        h.update(req.until.to_be_bytes());
        h.update(req.max_bytes.to_be_bytes());
        h.update(req.max_results.to_be_bytes());
        h.update(req.verification_key);
        h.update([
            req.max_credentials,
            req.issuers.len() as u8,
            req.trust_list.is_some() as u8,
            req.input_commitment.is_some() as u8,
            req.checks.status.is_some() as u8,
            req.checks.holder_binding.is_some() as u8,
        ]);
        if let Some(k) = req.input_commitment {
            h.update(k)
        }
        if let Some(t) = &req.trust_list {
            frame(&mut h, &t.url);
            h.update(t.digest)
        }
        if let Some(scope) = &req.checks.holder_binding {
            for iri in scope {
                frame(&mut h, iri)
            }
        }
        let keys = std::array::from_fn(|i| {
            let Some(k) = req.issuers.get(i) else {
                return [Fr::from(0); 8];
            };
            let [a, b] = identity(&k.iri, &k.method).expect("admitted");
            let [x, y] = match &k.key {
                crate::IssuerKey::Hidden(pk) => [pk.0.x, pk.0.y],
                crate::IssuerKey::Linkable(pk) => pk.words(),
                crate::IssuerKey::Registry { key, root } => [key.word(), root.root],
            };
            let class = req
                .issuers
                .iter()
                .position(|j| j.iri == k.iri)
                .expect("issuer")
                + 1;
            [
                a,
                b,
                x,
                y,
                k.schema.into(),
                Fr::from(class as u64),
                req.checks.binds(&k.iri).into(),
                if plan.program.is_some() {
                    issuer_id(&k.iri)
                } else {
                    plan.accepts(&k.iri).into()
                },
            ]
        });
        let status = req.checks.status.as_ref();
        Self {
            shape: req.shape_for(plan),
            release,
            context: limbs(&h.finalize().into()),
            digest: limbs(&req.digest),
            revealed: vec![],
            key_count: req.issuers.len(),
            keys,
            schema_digest: schema_digest(&req.allowed_types[0]),
            times: [
                time_code(req.checks.validity_time),
                time_code(req.checks.earliest_created),
            ],
            minimum: req.min_credentials,
            cutoff: plan.cutoff,
            issuer_only: plan.issuer_only(),
            allow_missing: status.is_some_and(|s| s.allow_missing),
            snapshots: std::array::from_fn(|i| {
                status?.accepted.get(i).and_then(crate::status::field)
            }),
            answer,
            commitment,
            pq_commitment: Default::default(),
        }
    }
    /// Fold one digest per policy row. The verifier derives these from the
    /// resolved set, while each live slot opens just its selected row.
    pub fn authorizations(&self) -> [Fr; MAX_KEYS] {
        std::array::from_fn(|i| {
            if i >= self.key_count {
                return Fr::from(0);
            }
            let mut words = [Fr::from(AUTH); 9];
            words[1..].copy_from_slice(&self.keys[i]);
            hash(&words)
        })
    }

    /// Bind the exact ordered native signature bytes, including any signing
    /// randomness. The circuit independently derives the digest words.
    pub fn bind_revealed(&mut self, messages: Vec<Fr>, pairs: &[u8]) {
        let mut h = Sha256::new_with_prefix(b"LINKCTX1");
        for word in self.context {
            h.update(sparq_merkle_suite::poseidon::field_bytes(word));
        }
        h.update((pairs.len() as u64).to_be_bytes());
        h.update(pairs);
        self.context = limbs(&h.finalize().into());
        self.revealed = messages;
    }

    pub fn public(&self) -> Fr {
        let mut words = vec![self.shape.statement_domain().into()];
        words.extend(self.context);
        words.extend(self.digest);
        words.push(Fr::from(self.key_count as u64));
        words.extend(self.authorizations());
        words.extend(self.schema_digest);
        words.extend(self.times);
        words.extend([
            Fr::from(self.minimum),
            self.cutoff.into(),
            self.issuer_only.into(),
        ]);
        if self.shape.status {
            words.push(self.allow_missing.into());
            for d in self.snapshots {
                words.extend([d.unwrap_or_default(), d.is_some().into()]);
            }
        }
        words.extend(&self.revealed);
        words.extend(&self.release.words);
        if self.shape.pq {
            words.extend([Fr::from(self.answer), self.pq_commitment]);
            return hash(&words);
        }
        words.extend([
            Fr::from(self.answer),
            self.commitment.y,
            (self.commitment.x > -self.commitment.x).into(),
        ]);
        hash(&words)
    }
}

pub(crate) fn issuer_id(iri: &str) -> Fr {
    sparq_merkle_suite::columns::table::encode(&oxrdf::NamedNode::new_unchecked(iri).into())
        .expect("issuer")[0]
}

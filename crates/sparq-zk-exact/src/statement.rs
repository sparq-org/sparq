use crate::{
    r1cs::{constant, sponge, Cs, Wire},
    Plan, Request, PROFILE,
};
use ark_bn254::Fr;
use ark_ec::{AffineRepr, CurveGroup};
use ark_ed_on_bn254::{EdwardsAffine as Point, EdwardsProjective, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result as Synthesis;
use sha2::{Digest as _, Sha256};
use sparq_merkle_suite::columns::{identity, limbs, registry, schema_digest};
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

/// The digest of the selected signed messages.
pub fn dataset(messages: &[Fr], domain: u64) -> Fr {
    if domain == registry::MESSAGE {
        return crate::pq::dataset(messages);
    }
    let mut data = vec![
        DATASET.into(),
        domain.into(),
        Fr::from(messages.len() as u64),
    ];
    data.extend(messages);
    hash(&data)
}

/// A hiding commitment to a [`dataset`] digest.
pub fn commit(digest: Fr, r: Scalar) -> Point {
    let d = digest.into_bigint().to_bytes_be();
    (BASES[0] * r
        + BASES[1] * Scalar::from_be_bytes_mod_order(&d[..16])
        + BASES[2] * Scalar::from_be_bytes_mod_order(&d[16..]))
    .into_affine()
}

use crate::admission::{Shape, MAX_KEYS};
use sparq_merkle_suite::columns::time_code;
pub const AUTH: u64 = u64::from_be_bytes(*b"EXACTAU2");
pub const HOLDER: u64 = u64::from_be_bytes(*b"EXACTHL1");
const PUBLIC: u64 = u64::from_be_bytes(*b"EXACTPI2");
/// Words per issuer in the post-quantum layout: the key word, the registry
/// root, the identity or the eligibility, the issuer class and the holder scope.
pub const ISSUER_WORDS: usize = 5;
/// Shapes with more words than this fold the words past this many, less one,
/// into one last public input.
pub const MAX_INPUTS: usize = 256;

/// The words of the statement that the relation reads, in the order of the
/// public inputs. The verifier computes every one from its stored request,
/// the resolved issuers and the presentation, and compares the length with
/// its key. Nothing here is a value that the verifier does not already hold.
///
/// 1. `binding`: [`Statement::digest`], the sponge over *all* statement words,
///    including those the relation never reads (request, context and type
///    digests, key count, unused policy words). No constraint reads this
///    input. The Groth16 key has an independent point for it, so a proof made
///    for one value fails for another as long as Groth16 is weakly simulation
///    extractable. The method specification states that assumption. The
///    post-quantum proof absorbs every input into its transcript first.
/// 2. `holder`: with holder binding by signature, the message the holder key
///    signs, a hash of the request digest. Pseudonym mode replaces it with
///    the scope limbs, use limit and disclosed pseudonym.
/// 3. `times`: validity instant and earliest creation, zero when unused, in
///    the narrower codes [`registry::instant`] for the post-quantum method.
/// 4. `minimum`: the least number of selected credentials.
/// 5. `cutoff`: the date bound, only without a compiled program.
/// 6. `issuer_only`: only for the date column scan.
/// 7. `allow_missing`, then `MAX_KEYS` accepted snapshot digests padded with
///    zero, only for digest pins. Signed status instead supplies the
///    issuer-specific list inputs derived from the authenticated summaries.
/// 8. `issuers`: `MAX_KEYS` authorization digests padded with zero. The
///    post-quantum method reads public words at no cost, so it lists the
///    [`ISSUER_WORDS`] of each issuer themselves, and pads with the first
///    issuer, so that every choice is a listed one.
/// 9. `revealed`: one signed digest per slot, only for linkable suites.
/// 10. `release`: query constants, live count and zero-padded core rows.
///     The profile and query in `binding` determine the split. Both endpoints
///     derive these columns from the complete answer, also in `binding`.
///     Where each live row has its own released run of term identities, the
///     first word of a run holds its count or ordered step in two bits, then
///     one bit per column that is set for a released IRI. With more than one
///     credential slot, unless the release uses text images, the first word
///     holds no such bits, and each cell takes three words: identity, kind
///     and value. A blank node is its label number, the blank kind and zero.
///     An unbound cell is three zeros.
/// 11. `answer`, then the dataset commitment: both coordinates of the point,
///     or the single word of the post-quantum method's hash commitment.
///
/// The length depends only on [`Shape`]. Each word read by the relation is an
/// input of its own because absorbing it in the circuit takes a third of a
/// permutation, while the verifier adds one scaled key point, and none for
/// padding. Words that the relation does not read would save nothing, so they
/// share `binding`. Only very wide results exceed [`MAX_INPUTS`]. There the
/// verifier's sum would dominate. The first `MAX_INPUTS - 1` words stay inputs
/// of their own, and the last input holds a sponge over the remaining words.
/// The post-quantum proof reads public inputs at no cost in key points, so its
/// shapes never fold.
#[derive(Clone, Debug)]
pub struct Inputs<T> {
    pub binding: T,
    pub holder: Option<T>,
    pub pseudonym: Option<[T; 4]>,
    pub times: [T; 2],
    pub minimum: T,
    pub cutoff: Option<T>,
    pub issuer_only: Option<T>,
    pub allow_missing: Option<T>,
    pub snapshots: Vec<T>,
    pub issuers: Vec<T>,
    pub revealed: Vec<T>,
    pub release: Vec<T>,
    pub answer: T,
    pub commitment: Vec<T>,
}

impl<T> Inputs<T> {
    // The only definition of the order, shared by both endpoints. Fields of
    // a struct expression are evaluated as written.
    fn try_map<U, E>(
        self,
        mut f: impl FnMut(T) -> std::result::Result<U, E>,
    ) -> std::result::Result<Inputs<U>, E> {
        let [at, earliest] = self.times;
        Ok(Inputs {
            binding: f(self.binding)?,
            holder: self.holder.map(&mut f).transpose()?,
            pseudonym: match self.pseudonym {
                Some([hi, lo, uses, n]) => Some([f(hi)?, f(lo)?, f(uses)?, f(n)?]),
                None => None,
            },
            times: [f(at)?, f(earliest)?],
            minimum: f(self.minimum)?,
            cutoff: self.cutoff.map(&mut f).transpose()?,
            issuer_only: self.issuer_only.map(&mut f).transpose()?,
            allow_missing: self.allow_missing.map(&mut f).transpose()?,
            snapshots: self
                .snapshots
                .into_iter()
                .map(&mut f)
                .collect::<std::result::Result<_, E>>()?,
            issuers: self
                .issuers
                .into_iter()
                .map(&mut f)
                .collect::<std::result::Result<_, E>>()?,
            revealed: self
                .revealed
                .into_iter()
                .map(&mut f)
                .collect::<std::result::Result<_, E>>()?,
            release: self
                .release
                .into_iter()
                .map(&mut f)
                .collect::<std::result::Result<_, E>>()?,
            answer: f(self.answer)?,
            commitment: self
                .commitment
                .into_iter()
                .map(&mut f)
                .collect::<std::result::Result<_, E>>()?,
        })
    }

    fn into_words(self) -> Vec<T> {
        let mut words = vec![];
        let _ = self.try_map(|w| {
            words.push(w);
            Ok::<_, std::convert::Infallible>(())
        });
        words
    }
}

// The number of words that stay inputs of their own. A longer list keeps
// this prefix and folds its tail into one last input.
fn direct(words: usize, pq: bool) -> usize {
    if words > MAX_INPUTS && !pq {
        MAX_INPUTS - 1
    } else {
        words
    }
}

impl Inputs<Fr> {
    /// The instance without its leading constant.
    fn instance(self, pq: bool) -> Vec<Fr> {
        let mut words = self.into_words();
        let tail = words.split_off(direct(words.len(), pq));
        if !tail.is_empty() {
            words.push(fold(&tail));
        }
        words
    }

    /// Allocate the instance first. In the folded layout the words past the
    /// prefix are private wires and their sponge must equal the last input.
    pub fn allocate(self, cs: &Cs, pq: bool) -> Synthesis<Inputs<Wire>> {
        let words = self.clone().into_words();
        let prefix = direct(words.len(), pq);
        if prefix == words.len() {
            return self.try_map(|w| Wire::new_input(cs.clone(), || Ok(w)));
        }
        let mut wires = vec![constant(PUBLIC)];
        let mut next = 0;
        let inputs = self.try_map(|w| {
            next += 1;
            if next <= prefix {
                return Wire::new_input(cs.clone(), || Ok(w));
            }
            let wire = Wire::new_witness(cs.clone(), || Ok(w))?;
            wires.push(wire.clone());
            Synthesis::Ok(wire)
        })?;
        let input = Wire::new_input(cs.clone(), || Ok(fold(&words[prefix..])))?;
        sponge(&wires)?.enforce_equal(&input)?;
        Ok(inputs)
    }
}

fn fold(words: &[Fr]) -> Fr {
    let mut tagged = vec![Fr::from(PUBLIC)];
    tagged.extend(words);
    hash(&tagged)
}

/// The verifier builds each tuple from its resolved issuer set. The issuer
/// class is the first index of that IRI, independent of method and key.
#[derive(Clone)]
pub struct Statement {
    pub shape: Shape,
    pub release: crate::plan::Release,
    pub context: [Fr; 2],
    pub pseudonym: Option<[Fr; 4]>,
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
    pub signed_lists: Vec<Fr>,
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
            signed_lists: crate::status::signed::blank(&shape),
            pseudonym: shape.pseudonym.then(Default::default),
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
            json = crate::compact_json(&s.json());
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
        // Local callers may supply the same request digest for different
        // checks. Preserve the original context byte for byte when empty.
        if !req.checks.conditions.is_empty() {
            h.update(b"EXACTDC1");
            h.update([req.checks.conditions.len() as u8]);
            for condition in &req.checks.conditions {
                frame(&mut h, condition.as_str());
            }
        }
        if let Some(scope) = &req.checks.holder_binding {
            for iri in scope {
                frame(&mut h, iri)
            }
        }
        let pseudonym = req.checks.pseudonym.as_ref().map(|policy| {
            h.update(b"EXACTNY1");
            frame(&mut h, &policy.label);
            h.update([policy.uses]);
            let [hi, lo] = policy.scope(&req.domain, req.is_pq());
            [hi, lo, policy.uses.into(), Fr::default()]
        });
        let keys = std::array::from_fn(|i| {
            let Some(k) = req.issuers.get(i) else {
                return [Fr::from(0); 8];
            };
            let [a, b] = identity(&k.iri, &k.method).expect("admitted");
            let [x, y] = match &k.key {
                crate::IssuerKey::Hidden(pk) => [pk.0.x, pk.0.y],
                crate::IssuerKey::Linkable(pk) => pk.words(),
                crate::IssuerKey::Registry { key, root } => [key.word([a, b]), root.root],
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
        let signed_lists = if let Some(policy) = &req.checks.signed_status {
            // Include the complete policy even for local proof calls with
            // a caller-supplied request digest.
            h.update(b"EXACTSX1");
            frame(&mut h, &crate::compact_json(&policy.json()));
            policy.inputs()
        } else {
            vec![]
        };
        Self {
            shape: req.shape_for(plan),
            pseudonym,
            signed_lists,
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
    /// resolved set, while each live slot opens just its selected row. The
    /// first word packs the tag, schema, issuer class and holder scope.
    pub fn authorizations(&self) -> [Fr; MAX_KEYS] {
        std::array::from_fn(|i| {
            if i >= self.key_count {
                return Fr::from(0);
            }
            let [a, b, x, y, schema, class, scope, eligible] = self.keys[i];
            let flags = policy_tag(0) + schema * Fr::from(256) + class * Fr::from(2) + scope;
            hash(&[flags, a, b, x, y, eligible])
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

    /// The disclosed pseudonym in canonical bytes.
    pub fn nullifier(&self) -> Option<crate::Digest> {
        self.pseudonym
            .map(|words| sparq_merkle_suite::poseidon::field_bytes(words[3]))
    }

    /// Take over the pseudonym of a presentation, which has one exactly if
    /// the request asks for it.
    pub fn disclose(&mut self, bytes: Option<&crate::Digest>) -> crate::Result<()> {
        match (&mut self.pseudonym, bytes) {
            (Some([_, _, _, n]), Some(bytes)) => {
                *n = crate::status::field(bytes).ok_or(crate::Error::Encoding)?;
                Ok(())
            }
            (None, None) => Ok(()),
            _ => Err(crate::Error::Encoding),
        }
    }

    /// The sponge over every statement word, in the original order.
    pub fn digest(&self) -> Fr {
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
        if self.shape.signed {
            words.extend(&self.signed_lists);
        } else if self.shape.status {
            words.push(self.allow_missing.into());
            for d in self.snapshots {
                words.extend([d.unwrap_or_default(), d.is_some().into()]);
            }
        }
        if let Some(inputs) = self.pseudonym {
            words.extend(inputs);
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

    pub fn inputs(&self) -> Inputs<Fr> {
        let shape = &self.shape;
        let scan = shape.program.is_none();
        let [hi, lo] = self.digest;
        Inputs {
            binding: self.digest(),
            holder: (shape.holder && !shape.pq).then(|| hash(&[HOLDER.into(), hi, lo])),
            pseudonym: self.pseudonym,
            times: if shape.pq {
                self.times.map(registry::instant)
            } else {
                self.times
            },
            minimum: self.minimum.into(),
            cutoff: scan.then(|| self.cutoff.into()),
            issuer_only: (scan && !shape.subject).then(|| self.issuer_only.into()),
            allow_missing: (shape.status && !shape.signed).then(|| self.allow_missing.into()),
            snapshots: if shape.signed {
                self.signed_lists.clone()
            } else if shape.status {
                self.snapshots.map(Option::unwrap_or_default).to_vec()
            } else {
                vec![]
            },
            issuers: if shape.pq {
                let rows = (0..MAX_KEYS).map(|i| if i < self.key_count { i } else { 0 });
                rows.flat_map(|i| crate::pq::credential::ISSUER.map(|j| self.keys[i][j]))
                    .collect()
            } else {
                self.authorizations().to_vec()
            },
            revealed: if shape.linkable {
                let mut words = self.revealed.clone();
                words.resize(shape.slots as usize, Fr::from(0));
                words
            } else {
                vec![]
            },
            release: self.release.words.clone(),
            answer: self.answer.into(),
            commitment: if shape.pq {
                vec![self.pq_commitment]
            } else {
                vec![self.commitment.x, self.commitment.y]
            },
        }
    }

    /// The public inputs of the proof. See [`Inputs`] for the layout.
    pub fn public(&self) -> Vec<Fr> {
        self.inputs().instance(self.shape.pq)
    }

    /// The columns of the released words past the first `known` ones and of
    /// the answer, or none if some words share one input.
    pub fn result_columns(&self, known: usize) -> Option<Vec<usize>> {
        let words = self.inputs().into_words().len();
        if words > MAX_INPUTS {
            return None;
        }
        // Column zero is the constant. The answer precedes the commitment.
        let answer = words - 2;
        let first = answer - self.release.words.len() + known;
        Some((first..=answer).collect())
    }
}

/// First word of an authorization row, without its class and holder scope.
/// Both fit below the schema, so the packing has one opening in range.
pub(crate) fn policy_tag(schema: u64) -> Fr {
    Fr::from(AUTH) * Fr::from(1u128 << 72) + Fr::from(u128::from(schema) << 8)
}

pub(crate) fn issuer_id(iri: &str) -> Fr {
    sparq_merkle_suite::columns::table::encode(&oxrdf::NamedNode::new_unchecked(iri).into())
        .expect("issuer")[0]
}

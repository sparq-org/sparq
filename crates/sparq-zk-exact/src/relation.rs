use crate::{
    admission::Shape,
    r1cs::*,
    statement::{Statement, AUTH, BASES, DATASET, HOLDER},
    status::{self, Path},
};
use ark_bn254::Fr;
use ark_ec::{AffineRepr, PrimeGroup};
use ark_ed_on_bn254::{EdwardsAffine, EdwardsProjective, Fr as Scalar};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::{ConstraintSynthesizer, Result};
use sparq_merkle_suite::columns::{
    registry, schema_digest, Entry, CAPACITY, COLUMN, LICENCE, MAX_ENTRIES, SCHEMA, WIDE_CAPACITY,
};

#[derive(Clone, Default)]
pub struct Signature {
    pub e: Fr,
    pub quotient: Fr,
    pub nonce: EdwardsAffine,
    pub response: Scalar,
}

impl Signature {
    fn verify(
        &self,
        cs: Cs,
        active: &Bit,
        coords: &[Wire; 2],
        point: EdwardsAffine,
        message: &Wire,
        challenge_domain: u64,
    ) -> Result<()> {
        // For an unused signature use a fixed generator and zero responses.
        // Active keys and nonces must both be nonidentity subgroup members.
        let dummy = EdwardsAffine::generator();
        let key = Point::new_witness(cs.clone(), || Ok(point))?;
        key.enforce_not_equal(&Point::zero())?;
        key.x
            .enforce_equal(&active.select(&coords[0], &Wire::Constant(dummy.x))?)?;
        key.y
            .enforce_equal(&active.select(&coords[1], &Wire::Constant(dummy.y))?)?;
        let r = Point::new_witness(cs.clone(), || Ok(self.nonce))?;
        r.is_neq(&Point::zero())?.enforce_equal(active)?;
        let challenge = sponge(&[
            constant(challenge_domain),
            r.x.clone(),
            r.y.clone(),
            key.x.clone(),
            key.y.clone(),
            message.clone(),
        ])?;
        let e = challenge_scalar(
            &active.select(&challenge, &constant(0))?,
            &private(&cs, self.e)?,
            &private(&cs, self.quotient)?,
        )?;
        let lhs = fixed(EdwardsProjective::generator(), &scalar(cs, self.response)?)?;
        lhs.enforce_equal(&(r + hints::variable(&key, &e)?))
    }
}

#[derive(Clone)]
pub struct Slot {
    pub table: sparq_merkle_suite::columns::table::Table,
    pub selected: bool,
    pub index: usize,
    pub authorization: [Fr; 8],
    pub schema: u64,
    pub salt: [Fr; 2],
    pub header: [Fr; 2],
    pub graph: [Fr; 2],
    pub count: usize,
    pub date_digest: Fr,
    pub dates: [u32; WIDE_CAPACITY],
    pub subject_date: u32,
    pub issuer: EdwardsAffine,
    pub signature: Signature,
    pub times: [Fr; 4],
    pub holder: [Fr; 2],
    pub signer: EdwardsAffine,
    pub binding: Signature,
    pub entries: [Option<Entry>; MAX_ENTRIES],
    pub status_digest: Fr,
    pub paths: [Path; MAX_ENTRIES],
    /// Registry issuer key words, leaf position and siblings (post-quantum).
    pub key_words: [Fr; 2],
    pub registry_index: u32,
    pub registry_path: [Fr; registry::DEPTH],
    /// Opening of the post-quantum holder commitment, for bound first slots.
    pub holder_secret: Fr,
}

impl Slot {
    pub fn blank() -> Self {
        Self {
            table: Default::default(),
            selected: false,
            index: 0,
            authorization: Default::default(),
            schema: 0,
            salt: Default::default(),
            header: Default::default(),
            graph: Default::default(),
            count: 0,
            date_digest: Default::default(),
            dates: [0; WIDE_CAPACITY],
            subject_date: 0,
            issuer: EdwardsAffine::generator(),
            signature: Default::default(),
            times: Default::default(),
            holder: Default::default(),
            signer: EdwardsAffine::generator(),
            binding: Default::default(),
            entries: [None; MAX_ENTRIES],
            status_digest: Default::default(),
            paths: Default::default(),
            key_words: Default::default(),
            registry_index: 0,
            registry_path: [Fr::from(0); registry::DEPTH],
            holder_secret: Fr::from(0),
        }
    }

    fn scan(&self, cs: Cs, cutoff: &Wire, selected: &Bit, cap: usize) -> Result<(Wire, Wire, Bit)> {
        let mut count = constant(0);
        let mut prev = selected.clone();
        let mut any = Bit::FALSE;
        let mut packed = vec![constant(COLUMN)];
        let mut dates = Vec::with_capacity(cap);
        for (i, &code) in self.dates[..cap].iter().enumerate() {
            let live = Bit::new_witness(cs.clone(), || Ok(i < self.count))?;
            live.conditional_enforce_equal(&Bit::FALSE, &!&prev)?;
            if i == 0 {
                live.enforce_equal(selected)?
            }
            count += Wire::from(live.clone());
            let (date, hit) = date(cs.clone(), code, &live, cutoff)?;
            prev = live;
            any |= hit;
            dates.push(date);
        }
        for block in dates.chunks(7) {
            packed.push(pack(block)?);
        }
        Ok((count, sponge(&packed)?, any))
    }
}

#[derive(Clone)]
pub struct Relation {
    pub statement: Statement,
    pub slots: Vec<Slot>,
    pub blinder: Scalar,
    /// Blinder of the post-quantum hash commitment.
    pub pq_blinder: Fr,
}

impl Relation {
    pub fn template(shape: Shape) -> Self {
        Self {
            statement: Statement::blank(shape.clone()),
            slots: vec![Slot::blank(); shape.slots as usize],
            blinder: Default::default(),
            pq_blinder: Default::default(),
        }
    }
}

fn private(cs: &Cs, v: Fr) -> Result<Wire> {
    Wire::new_witness(cs.clone(), || Ok(v))
}

fn check_times(values: &[Wire], requested: &[Wire], live: &Bit) -> Result<()> {
    let [from, until, created, expires] = values else {
        unreachable!()
    };
    let [at, earliest] = requested else {
        unreachable!()
    };
    let zero = constant(0);
    for w in values {
        let present = w.is_neq(&zero)?;
        let _ = (w - Wire::from(present)).to_bits_le_with_top_bits_zero(64)?;
    }
    // Nonzero codes lie in 1..=2^64. A negative difference cannot
    // decompose into 64 bits, including at either signed endpoint.
    let ge = |a: &Wire, b: &Wire, strict: bool, on: &Bit| -> Result<()> {
        let delta = a - b - constant(u64::from(strict));
        let _ = on
            .select(&delta, &zero)?
            .to_bits_le_with_top_bits_zero(64)?;
        Ok(())
    };
    let validity = live & at.is_neq(&zero)?;
    let start = from.is_eq(&zero)?.select(created, from)?;
    start
        .is_neq(&zero)?
        .conditional_enforce_equal(&Bit::TRUE, &validity)?;
    ge(at, &start, false, &validity)?;
    ge(until, at, false, &(&validity & until.is_neq(&zero)?))?;
    ge(expires, at, true, &(validity & expires.is_neq(&zero)?))?;
    ge(created, earliest, false, &(live & earliest.is_neq(&zero)?))
}

struct Prior {
    live: Bit,
    class: Wire,
    graph: [Wire; 2],
    bound: Bit,
    holder: [Wire; 2],
}

impl ConstraintSynthesizer<Fr> for Relation {
    fn generate_constraints(self, cs: Cs) -> Result<()> {
        let x = &self.statement;
        let input = Wire::new_input(cs.clone(), || Ok(x.public()))?;
        let alloc = |v| private(&cs, v);
        let pair =
            |[a, b]: [Fr; 2]| Ok::<_, ark_relations::gr1cs::SynthesisError>([alloc(a)?, alloc(b)?]);
        let boolean = |v| Bit::new_witness(cs.clone(), || Ok(v));
        let mut words = vec![constant(x.shape.statement_domain())];
        words.extend(pair(x.context)?);
        let digest = pair(x.digest)?;
        words.extend(digest.clone());
        let mut keys = vec![];
        let key_count = alloc(Fr::from(x.key_count as u64))?;
        words.push(key_count.clone());
        let mut size = constant(0);
        let mut previous = Bit::TRUE;
        for (i, digest) in x.authorizations().into_iter().enumerate() {
            let enabled = boolean(i < x.key_count)?;
            enabled.conditional_enforce_equal(&Bit::FALSE, &!previous)?;
            previous = enabled.clone();
            size += Wire::from(enabled.clone());
            let row = alloc(digest)?;
            words.push(row.clone());
            row.conditional_enforce_equal(&constant(0), &!&enabled)?;
            keys.push((row, enabled));
        }
        key_count.enforce_equal(&size)?;
        let types = pair(x.schema_digest)?;
        for (word, expected) in types.iter().zip(schema_digest(LICENCE)) {
            word.enforce_equal(&Wire::Constant(expected))?;
        }
        words.extend(types.clone());
        let times = pair(x.times)?;
        words.extend(times.clone());
        let minimum = alloc(x.minimum.into())?;
        let cutoff = alloc(x.cutoff.into())?;
        let issuer_only = boolean(x.issuer_only)?;
        words.extend([
            minimum.clone(),
            cutoff.clone(),
            Wire::from(issuer_only.clone()),
        ]);
        let mut allow = Bit::FALSE;
        let mut accepted = vec![];
        if x.shape.status {
            allow = boolean(x.allow_missing)?;
            words.push(Wire::from(allow.clone()));
            for d in x.snapshots {
                let value = alloc(d.unwrap_or_default())?;
                let present = boolean(d.is_some())?;
                words.extend([value.clone(), Wire::from(present.clone())]);
                accepted.push((value, present));
            }
        }
        let holder_message = x
            .shape
            .holder
            .then(|| sponge(&[constant(HOLDER), digest[0].clone(), digest[1].clone()]))
            .transpose()?;
        let mut db = crate::plan::Database::default();
        let mut prior: Vec<Prior> = vec![];
        let mut messages = vec![];
        let mut n = constant(0);
        let mut answer = Bit::FALSE;
        let zero = constant(0);
        for slot in &self.slots {
            let live = boolean(slot.selected)?;
            let off = !&live;
            if let Some(prev) = prior.last() {
                live.conditional_enforce_equal(&Bit::FALSE, &!&prev.live)?;
            }
            n += Wire::from(live.clone());
            // Exactly one real tuple per live slot. No selection for padding.
            let mut chosen = constant(0);
            let mut choices = constant(0);
            for (i, (row, enabled)) in keys.iter().enumerate() {
                let pick = boolean(slot.selected && slot.index == i)?;
                pick.conditional_enforce_equal(&Bit::FALSE, &!enabled)?;
                let weight = Wire::from(pick);
                choices += &weight;
                chosen += weight * row;
            }
            choices.enforce_equal(&Wire::from(live.clone()))?;
            let mut tuple = vec![constant(AUTH)];
            for v in slot.authorization {
                let w = alloc(v)?;
                w.conditional_enforce_equal(&zero, &off)?;
                tuple.push(w);
            }
            sponge(&tuple)?.conditional_enforce_equal(&chosen, &live)?;
            let [_, id1, id2, kx, ky, profile, class, scope, eligible]: [Wire; 9] =
                tuple.try_into().expect("fixed authorization layout");
            let schema = alloc(slot.schema.into())?;
            schema.enforce_equal(&profile)?;
            schema.enforce_equal(&(Wire::from(live.clone()) * Fr::from(x.shape.schema)))?;
            let subject_date = if x.shape.subject {
                let (code, hit) = date(cs.clone(), slot.subject_date, &live, &cutoff)?;
                code.enforce_not_equal(&zero)?;
                answer |= hit;
                code
            } else {
                let code = alloc(slot.subject_date.into())?;
                code.conditional_enforce_equal(&zero, &off)?;
                code
            };
            let (count, column, roots) = if x.shape.program.is_some() || x.shape.subject {
                // The age-only projection has no consumer in the algebra.
                // Open the signed table count and carry the digest unchanged.
                let count = alloc(Fr::from(slot.count as u64))?;
                let column = alloc(slot.date_digest)?;
                column.conditional_enforce_equal(&zero, &off)?;
                count.conditional_enforce_equal(&zero, &off)?;
                let _ = (&count - Wire::from(live.clone()))
                    .to_bits_le_with_top_bits_zero(if x.shape.schema != SCHEMA { 8 } else { 6 })?;
                let roots = if let Some(plan) = &x.shape.program {
                    db.open(&cs, plan, slot, &live, eligible, &count)?
                } else {
                    slot.table
                        .signed_roots(x.shape.schema)
                        .map(alloc)
                        .collect::<Result<Vec<_>>>()?
                };
                (count, column, roots)
            } else {
                let (count, column, hit) = slot.scan(
                    cs.clone(),
                    &cutoff,
                    &live,
                    if x.shape.schema != SCHEMA {
                        WIDE_CAPACITY
                    } else {
                        CAPACITY
                    },
                )?;
                answer |= eligible.is_eq(&constant(1))? & (&issuer_only | hit);
                let roots = slot
                    .table
                    .signed_roots(x.shape.schema)
                    .map(alloc)
                    .collect::<Result<Vec<_>>>()?;
                for root in &roots {
                    root.conditional_enforce_equal(&zero, &off)?;
                }
                (count, column, roots)
            };
            let salt = pair(slot.salt)?;
            let header = pair(slot.header)?;
            let graph = pair(slot.graph)?;
            let stamps = slot
                .times
                .into_iter()
                .map(alloc)
                .collect::<Result<Vec<_>>>()?;
            let holder = pair(slot.holder)?;
            for w in salt
                .iter()
                .chain(&header)
                .chain(&graph)
                .chain(&stamps)
                .chain(&holder)
            {
                w.conditional_enforce_equal(&zero, &off)?;
            }
            check_times(&stamps, &times, &live)?;
            let status = if x.shape.status {
                status::check(
                    cs.clone(),
                    &slot.entries,
                    &slot.paths,
                    &live,
                    &allow,
                    &accepted,
                )?
            } else {
                let d = alloc(slot.status_digest)?;
                d.conditional_enforce_equal(&zero, &off)?;
                d
            };
            // A registry tuple carries one word for the key and the signed
            // root. The message opens the two key words behind that word.
            let [k0, k1] = if x.shape.pq {
                let words = pair(slot.key_words)?;
                for w in &words {
                    w.conditional_enforce_equal(&zero, &off)?;
                }
                sponge(&[
                    constant(registry::KEYWORD),
                    words[0].clone(),
                    words[1].clone(),
                ])?
                .conditional_enforce_equal(&kx, &live)?;
                words
            } else {
                [kx.clone(), ky.clone()]
            };
            let mut signed = vec![
                constant(x.shape.message_domain()),
                schema,
                types[0].clone(),
                types[1].clone(),
                id1,
                id2,
                k0,
                k1,
            ];
            signed.extend(salt);
            signed.extend(header);
            signed.extend([count, column]);
            signed.extend(graph.clone());
            signed.extend(stamps);
            signed.extend(holder.clone());
            signed.push(status);
            signed.push(subject_date);
            signed.extend(roots);
            let message = sponge(&signed)?;
            if x.shape.pq {
                // Fixed-depth membership of the private message under the
                // private choice among the listed, natively verified roots.
                let mut node = message.clone();
                for (level, sibling) in slot.registry_path.iter().enumerate() {
                    let right = boolean(slot.registry_index >> level & 1 == 1)?;
                    let sibling = alloc(*sibling)?;
                    let l = right.select(&sibling, &node)?;
                    let r = right.select(&node, &sibling)?;
                    node = sponge(&[constant(registry::NODE), l, r])?;
                }
                node.conditional_enforce_equal(&ky, &live)?;
            } else if x.shape.linkable {
                live.enforce_equal(&Bit::TRUE)?;
                // Fold the same signed digest used by the dataset commitment.
                words.push(message.clone());
            } else {
                slot.signature.verify(
                    cs.clone(),
                    &live,
                    &[kx, ky],
                    slot.issuer,
                    &message,
                    sparq_zk::sig::columns::CHALLENGE,
                )?;
            }
            messages.push(message);
            let bound = scope.is_eq(&constant(1))?;
            let mut first = bound.clone();
            for prev in &prior {
                let both = &live & &prev.live;
                let same = class.is_eq(&prev.class)? & graph.is_eq(&prev.graph)?;
                same.conditional_enforce_equal(&Bit::FALSE, &both)?;
                if x.shape.holder {
                    first &= !(&prev.bound & holder.is_eq(&prev.holder)?);
                }
            }
            if x.shape.pq && x.shape.holder {
                // The holder value is (P2(HOLDER, s), 0). Knowledge of s is
                // proved for this statement, which carries the request digest.
                let secret = private(&cs, slot.holder_secret)?;
                sponge(&[constant(registry::HOLDER), secret])?
                    .conditional_enforce_equal(&holder[0], &first)?;
                holder[1].conditional_enforce_equal(&zero, &first)?;
            } else if let Some(h) = &holder_message {
                slot.binding.verify(
                    cs.clone(),
                    &first,
                    &holder,
                    slot.signer,
                    h,
                    sparq_zk::sig::columns_holder::CHALLENGE,
                )?;
            }
            prior.push(Prior {
                live,
                class,
                graph,
                bound,
                holder,
            });
        }
        if let Some(plan) = &x.shape.program {
            answer = plan.enforce(&cs, &mut db, &x.release, &mut words)?;
        }
        let _ = (&n - minimum).to_bits_le_with_top_bits_zero(3)?;
        // Select the exact-length domain, including the empty selection.
        // The empty digest survives only when every slot is inactive.
        // Each nonempty prefix still hashes the constrained total count.
        let mut data = vec![
            constant(DATASET),
            constant(x.shape.message_domain()),
            constant(0),
        ];
        let mut d = sponge(&data)?;
        data[2] = n;
        for (slot, message) in prior.iter().zip(messages) {
            data.push(message);
            d = slot.live.select(&sponge(&data)?, &d)?;
        }
        if x.shape.pq {
            let k = sponge(&[
                constant(crate::pq::COMMIT),
                d,
                private(&cs, self.pq_blinder)?,
            ])?;
            words.push(Wire::from(answer));
            words.push(k);
            return sponge(&words)?.enforce_equal(&input);
        }
        let bits = d.to_bits_le()?;
        let k = fixed(BASES[0], &scalar(cs, self.blinder)?)?
            + fixed(BASES[1], &bits[128..])?
            + fixed(BASES[2], &bits[..128])?;
        words.push(Wire::from(answer));
        words.extend(compressed(&k)?);
        sponge(&words)?.enforce_equal(&input)
    }
}

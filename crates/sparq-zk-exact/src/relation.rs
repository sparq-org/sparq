use crate::{
    admission::Shape,
    joint::tape::{expose, mark, Part},
    pq::credential,
    r1cs::*,
    statement::{policy_tag, Statement, BASES, DATASET},
    status::{self, Path},
};
use ark_bn254::Fr;
use ark_ec::{AffineRepr, PrimeGroup};
use ark_ed_on_bn254::{EdwardsAffine, EdwardsProjective, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField};
use ark_r1cs_std::{fields::fp::AllocatedFp, prelude::*};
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
    pub(crate) fn verify(
        &self,
        cs: Cs,
        active: &Bit,
        coords: &[Wire; 2],
        point: EdwardsAffine,
        message: &Wire,
        challenge_domain: u64,
    ) -> Result<()> {
        // An unused slot verifies the generator with h = 0, s = 0 and R = O.
        // `variable` proves the key is a nonidentity prime-order point.
        let dummy = EdwardsAffine::generator();
        let key = Point::new(
            active.select(&coords[0], &Wire::Constant(dummy.x))?,
            active.select(&coords[1], &Wire::Constant(dummy.y))?,
        );
        // h is the challenge hash as a canonical field element, h < p.
        // [h]K = [h mod ℓ]K = [e]K for the native e. Canonical bits keep
        // this exactly the native relation.
        let order = Fr::from_bigint(Scalar::MODULUS).expect("scalar order fits");
        let h = private(&cs, self.e + order * self.quotient)?;
        let bits = h.to_bits_le()?;
        // Any integer s' ≡ s (mod ℓ) gives [s']G = [s]G, and its reduction
        // is a canonical native response, so s needs no range check.
        let lhs = fixed(
            EdwardsProjective::generator(),
            &representative(cs.clone(), self.response)?,
        )?;
        // R = [s]G - [h]K is a prime-order point, as the native verifier
        // requires. Active slots reject R = O as before.
        let r = lhs - variable(&key, point, &bits)?;
        // Witness-time consistency with the native nonce. No constraint.
        if matches!(r.value(), Ok(v) if v != self.nonce) {
            return Err(ark_relations::gr1cs::SynthesisError::Unsatisfiable);
        }
        r.is_neq(&Point::zero())?.enforce_equal(active)?;
        let challenge = sponge(&[
            constant(challenge_domain),
            r.x,
            r.y,
            key.x,
            key.y,
            message.clone(),
        ])?;
        active.select(&challenge, &constant(0))?.enforce_equal(&h)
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
    pub status_list: usize,
    pub status_root: usize,
    pub status_rest: usize,
    pub paths: [Path; MAX_ENTRIES],
    /// Registry leaf position and siblings (post-quantum).
    pub registry_index: u32,
    pub registry_path: [[Fr; 3]; registry::DEPTH],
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
            status_list: 0,
            status_root: 0,
            status_rest: 0,
            paths: Default::default(),
            registry_index: 0,
            registry_path: [[Fr::from(0); 3]; registry::DEPTH],
            holder_secret: Fr::from(0),
        }
    }
}

/// Recompute the signed date column and report whether it holds a date at or
/// before the cutoff.
///
/// The column packs seven codes per word in base 2^32. [`at_most`] confines
/// each code to one interval of 2^28 values around the public cutoff. Two
/// different openings of a word would differ by digits below 2^28 in absolute
/// value, whose weighted sum is a nonzero integer below the field size. The
/// opening is therefore the signed one.
///
/// A miss requires that each code that passes is zero, the padding. A hit names
/// one passing code and derives it from the calendar. A signed column therefore
/// admits at most one answer, whatever codes the issuer signed.
pub(crate) fn scan(cs: &Cs, dates: &[u32], cutoff: &Wire) -> Result<(Wire, Bit)> {
    let through = cutoff.value().ok();
    let first = dates
        .iter()
        .position(|&d| d != 0 && through.is_some_and(|c| Fr::from(d) <= c));
    let codes: Vec<Fr> = dates.iter().map(|&d| d.into()).collect();
    scan_at(cs, &codes, first.map(|i| (i, dates[i])), cutoff)
}

/// The constraints of [`scan`] for any signed codes and a claimed hit.
pub(crate) fn scan_at(
    cs: &Cs,
    codes: &[Fr],
    first: Option<(usize, u32)>,
    cutoff: &Wire,
) -> Result<(Wire, Bit)> {
    let boolean = |v| Bit::new_witness(cs.clone(), || Ok(v));
    let hit = boolean(first.is_some())?;
    let mut packed = vec![constant(COLUMN)];
    let mut picks = constant(0);
    let mut picked = constant(0);
    for (b, block) in codes.chunks(7).enumerate() {
        let mut word = constant(0);
        for i in 0..7 {
            word *= Fr::from(1u64 << 32);
            // Final padding is literal zero, with no witness slots.
            if let Some(&code) = block.get(i) {
                let code = private(cs, code)?;
                let passes = &code * Wire::from(at_most(&code, cutoff)?);
                let pick = Wire::from(boolean(first.is_some_and(|(at, _)| at == 7 * b + i))?);
                picked += &pick * &passes;
                picks += pick;
                passes.conditional_enforce_equal(&constant(0), &!&hit)?;
                word += code;
            }
        }
        packed.push(word);
    }
    picks.enforce_equal(&Wire::from(hit.clone()))?;
    let date = calendar(cs, first.map_or(10101, |(_, date)| date))?;
    date.conditional_enforce_equal(&picked, &hit)?;
    Ok((sponge(&packed)?, hit))
}

/// [`scan`] for the registry suite, whose column writes a row without a date
/// as [`registry::UNDATED`]. Every code that passes is then a date, so the
/// number of passing codes decides the answer. Each code is read off its
/// comparison, which confines it as in [`scan`]: the opening is the signed one.
pub(crate) fn scan_registry(cs: &Cs, dates: &[u32], cutoff: &Wire) -> Result<(Wire, Bit)> {
    let top = 1u64 << 27;
    let mut packed = vec![constant(COLUMN)];
    let mut passing = constant(0);
    for block in dates.chunks(7) {
        let mut word = constant(0);
        for i in 0..7 {
            word *= Fr::from(1u64 << 32);
            if let Some(&code) = block.get(i) {
                // A code passes when `cutoff - code` is not negative.
                let shifted = cutoff + Fr::from(top);
                #[cfg(feature = "fast-age-scan")]
                if let Some((date, last)) = hints::age_row(cs, &shifted, code)? {
                    passing += Wire::from(last);
                    word += date;
                    continue;
                }
                let value = shifted.value().ok().map(|s| s - Fr::from(code));
                let mut rest = constant(0);
                let mut last = Bit::FALSE;
                for k in 0..28 {
                    last = Bit::new_witness(cs.clone(), || {
                        Ok(value.unwrap_or_default().into_bigint().get_bit(k as usize))
                    })?;
                    rest += Wire::from(last.clone()) * Fr::from(1u64 << k);
                }
                passing += Wire::from(last);
                word += shifted - rest;
            }
        }
        packed.push(word);
    }
    Ok((sponge(&packed)?, passing.is_neq(&constant(0))?))
}

/// The digest of the selected messages, equal to the native hash of the
/// exact-length list. The length sits in the capacity and is linear in the
/// count, and absorbing zero equals absorbing nothing. One pass over the
/// maximum therefore visits the state of every shorter list.
fn dataset(domain: u64, n: &Wire, live: &[Bit], messages: &[Wire]) -> Result<Wire> {
    let head = 3;
    let mut state = start((n + constant(head)) * Fr::from(1u128 << 64));
    absorb(
        &mut state,
        &[constant(DATASET), constant(domain), n.clone()],
    );
    let mut digest = state[0].clone();
    for (block, on) in messages.chunks(3).zip(live.chunks(3)) {
        let mut words = vec![];
        for (message, on) in block.iter().zip(on) {
            words.push(message * Wire::from(on.clone()));
        }
        absorb(&mut state, &words);
        // Live slots form a prefix, so the first one marks a used block.
        digest = on[0].select(&state[0], &digest)?;
    }
    Ok(digest)
}

#[derive(Clone)]
pub struct Relation {
    pub statement: Statement,
    pub slots: Vec<Slot>,
    pub blinder: Scalar,
    pub pseudonym: crate::pseudonym::Opening,
    /// Blinder of the post-quantum hash commitment.
    pub pq_blinder: Fr,
    /// The signed digests that several holders agreed on. A value for a slot
    /// replaces the digest computed from it, and the program is left out. The
    /// constraints of the rest do not change.
    pub agreed: Option<Vec<Fr>>,
}

impl Relation {
    pub fn template(shape: Shape) -> Self {
        Self {
            statement: Statement::blank(shape.clone()),
            slots: vec![Slot::blank(); shape.slots as usize],
            blinder: Default::default(),
            pseudonym: Default::default(),
            pq_blinder: Default::default(),
            agreed: None,
        }
    }
}

pub(crate) fn private(cs: &Cs, v: Fr) -> Result<Wire> {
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
    // Nonzero codes lie in 1..=2^64. A negative difference cannot
    // decompose into 64 bits, including at either signed endpoint. The
    // verifier encodes the request. The issuer may sign any stamps, but one
    // that passes lies less than 2^64 above or below the requested code. The
    // nearest regular stamp, or none for an expiry past the last code, then
    // passes every comparison as well. The stamps decide nothing else.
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

pub(crate) struct Prior {
    pub live: Bit,
    pub class: Wire,
    pub graph: [Wire; 2],
    pub bound: Bit,
    pub holder: [Wire; 2],
}

impl ConstraintSynthesizer<Fr> for Relation {
    fn generate_constraints(self, cs: Cs) -> Result<()> {
        let x = &self.statement;
        mark(&cs, Part::Public);
        let public = x.inputs().allocate(&cs, x.shape.pq)?;
        let alloc = |v| private(&cs, v);
        let pair =
            |[a, b]: [Fr; 2]| Ok::<_, ark_relations::gr1cs::SynthesisError>([alloc(a)?, alloc(b)?]);
        let boolean = |v| Bit::new_witness(cs.clone(), || Ok(v));
        // The verifier admits a single type and every row of one request has
        // the schema of the shape, so both are constants of the matrix.
        let types = schema_digest(LICENCE).map(Wire::Constant);
        let allow = match &public.allow_missing {
            Some(word) => {
                let bit = boolean(x.allow_missing)?;
                word.enforce_equal(&Wire::from(bit.clone()))?;
                bit
            }
            None => Bit::FALSE,
        };
        let issuer_only = match &public.issuer_only {
            Some(word) => {
                let bit = boolean(x.issuer_only)?;
                word.enforce_equal(&Wire::from(bit.clone()))?;
                bit
            }
            None => Bit::FALSE,
        };
        // The holder that made the pseudonym must hold every credential.
        let (mut shared_key, mut shared_value) = (None, None);
        if let Some(words) = &public.pseudonym {
            if x.shape.pq {
                shared_value = Some(self.pseudonym.enforce_registry(&cs, words)?);
            } else {
                shared_key = Some(self.pseudonym.enforce(&cs, words)?);
            }
        }
        let mut db = crate::plan::Database::default();
        let mut prior: Vec<Prior> = vec![];
        let mut messages = vec![];
        let mut n = constant(0);
        let mut answer = Bit::FALSE;
        let zero = constant(0);
        for slot in &self.slots {
            mark(&cs, Part::Public);
            let live = boolean(slot.selected)?;
            mark(&cs, Part::Slot(prior.len()));
            let off = !&live;
            if let Some(prev) = prior.last() {
                live.conditional_enforce_equal(&Bit::FALSE, &!&prev.live)?;
            }
            n += Wire::from(live.clone());
            if x.shape.pq {
                let flags = [&allow, &issuer_only];
                let shared = shared_value.as_ref();
                let opened = credential::open(
                    &cs, &self, &public, slot, live, &prior, flags, shared, &mut db,
                )?;
                answer |= opened.answer;
                messages.push(opened.message);
                prior.push(opened.prior);
                continue;
            }
            // Exactly one real tuple per live slot. No selection for padding.
            let mut chosen = constant(0);
            let mut choices = constant(0);
            let mut issuer_position = constant(0);
            for (i, row) in public.issuers.iter().enumerate() {
                let weight = Wire::from(boolean(slot.selected && slot.index == i)?);
                if x.shape.signed {
                    issuer_position += &weight * Fr::from((i + 1) as u64);
                }
                choices += &weight;
                chosen += weight * row;
            }
            choices.enforce_equal(&Wire::from(live.clone()))?;
            let [id1, id2, kx, ky, profile, class, scope, eligible] = {
                let words = slot.authorization.map(alloc);
                let mut opened = Vec::with_capacity(words.len());
                for word in words {
                    let word = word?;
                    word.conditional_enforce_equal(&zero, &off)?;
                    opened.push(word);
                }
                <[Wire; 8]>::try_from(opened).expect("fixed authorization layout")
            };
            let schema = Wire::from(live.clone()) * Fr::from(x.shape.schema);
            profile.enforce_equal(&schema)?;
            alloc(slot.schema.into())?.enforce_equal(&schema)?;
            // The class has five bits and the scope one, so the packed word
            // determines both.
            let _ = class.to_bits_le_with_top_bits_zero(5)?;
            let bound = boolean(slot.authorization[6] == Fr::from(1))?;
            scope.enforce_equal(&Wire::from(bound.clone()))?;
            let flags = Wire::Constant(policy_tag(x.shape.schema))
                + class.double()?
                + Wire::from(bound.clone());
            let row = sponge(&[
                flags,
                id1.clone(),
                id2.clone(),
                kx.clone(),
                ky.clone(),
                eligible.clone(),
            ])?;
            // A zero digest is padding and never opens.
            row.enforce_not_equal(&zero)?;
            row.conditional_enforce_equal(&chosen, &live)?;
            let subject_date = alloc(slot.subject_date.into())?;
            subject_date.conditional_enforce_equal(&zero, &off)?;
            // Open the signed table count. Each branch below reads what the
            // query needs and carries the other signed digests unchanged.
            let count = alloc(Fr::from(slot.count as u64))?;
            count.conditional_enforce_equal(&zero, &off)?;
            let _ = (&count - Wire::from(live.clone()))
                .to_bits_le_with_top_bits_zero(if x.shape.schema != SCHEMA { 8 } else { 6 })?;
            let column = if x.shape.program.is_some() || x.shape.subject {
                let column = alloc(slot.date_digest)?;
                column.conditional_enforce_equal(&zero, &off)?;
                column
            } else {
                let cap = if x.shape.schema != SCHEMA {
                    WIDE_CAPACITY
                } else {
                    CAPACITY
                };
                let cutoff = public.cutoff.as_ref().expect("scan layout");
                let (column, hit) = scan(&cs, &slot.dates[..cap], cutoff)?;
                answer |= eligible.is_eq(&constant(1))? & (&issuer_only | hit);
                column
            };
            if x.shape.subject {
                let date = match slot.subject_date {
                    0 => 10101,
                    v => v,
                };
                calendar(&cs, date)?.enforce_equal(&subject_date)?;
                let cutoff = public.cutoff.as_ref().expect("subject layout");
                answer |= at_most(&subject_date, cutoff)?;
            }
            let roots = if let Some(plan) = &x.shape.program {
                db.open(&cs, plan, slot, &live, eligible, &count, None)?
            } else {
                let roots = slot
                    .table
                    .signed_roots(x.shape.schema)
                    .map(alloc)
                    .collect::<Result<Vec<_>>>()?;
                for root in &roots {
                    root.conditional_enforce_equal(&zero, &off)?;
                }
                roots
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
            if let Some(key) = &shared_key {
                holder[0].conditional_enforce_equal(&key.x, &live)?;
                holder[1].conditional_enforce_equal(&key.y, &live)?;
            }
            for w in salt
                .iter()
                .chain(&header)
                .chain(&graph)
                .chain(&stamps)
                .chain(&holder)
            {
                w.conditional_enforce_equal(&zero, &off)?;
            }
            check_times(&stamps, &public.times, &live)?;
            let status = if x.shape.signed {
                status::signed::check(
                    &cs,
                    slot,
                    &live,
                    &issuer_position,
                    &public.snapshots,
                    &x.shape,
                )?
            } else if x.shape.status {
                status::check(
                    cs.clone(),
                    &slot.entries,
                    &slot.paths,
                    &live,
                    &allow,
                    &public.snapshots,
                    None,
                )?
            } else {
                let d = alloc(slot.status_digest)?;
                d.conditional_enforce_equal(&zero, &off)?;
                d
            };
            let mut signed = vec![
                constant(x.shape.message_domain()),
                constant(x.shape.schema),
                types[0].clone(),
                types[1].clone(),
                id1,
                id2,
                kx.clone(),
                ky.clone(),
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
            let mut message = sponge(&signed)?;
            let agreed = self.agreed.as_ref().and_then(|a| a.get(prior.len()));
            if let (Some(&value), Wire::Var(own)) = (agreed, &message) {
                message = Wire::Var(AllocatedFp::new(Some(value), own.variable, own.cs.clone()));
            }
            if x.shape.linkable {
                live.enforce_equal(&Bit::TRUE)?;
                // Reveal the same signed digest used by the dataset commitment.
                message.enforce_equal(&public.revealed[prior.len()])?;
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
            let mut first = bound.clone();
            for prev in &prior {
                let both = &live & &prev.live;
                let same = class.is_eq(&prev.class)? & graph.is_eq(&prev.graph)?;
                same.conditional_enforce_equal(&Bit::FALSE, &both)?;
                if x.shape.holder {
                    first &= !(&prev.bound & holder.is_eq(&prev.holder)?);
                }
            }
            if let Some(h) = &public.holder {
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
        mark(&cs, Part::Public);
        let _ = (&n - &public.minimum).to_bits_le_with_top_bits_zero(3)?;
        let live = prior.iter().map(|p| p.live.clone()).collect::<Vec<_>>();
        let d = if x.shape.pq {
            credential::dataset(&live, &messages)?
        } else {
            dataset(x.shape.message_domain(), &n, &live, &messages)?
        };
        if let Some(plan) = &x.shape.program {
            // The digest covers every signed table that `open` read.
            mark(&cs, Part::Program);
            if self.agreed.is_none() {
                answer = plan.enforce(&cs, &mut db, &x.release, &public.release, &d)?;
                expose(&cs, |out, row| out.answer = row(&answer.clone().into()));
            }
            mark(&cs, Part::Public);
        }
        // Every setup must identify this relation, even for a program with
        // no literal comparisons. Scale the existing answer equality by the
        // nonzero profile string so old matrices cannot validate a new pin.
        let profile = Fr::from_be_bytes_mod_order(crate::PROFILE.as_bytes());
        let check_answer =
            || (&public.answer * profile).enforce_equal(&(Wire::from(answer) * profile));
        if x.shape.pq {
            check_answer()?;
            let blinder = private(&cs, self.pq_blinder)?;
            return sponge(&[constant(crate::pq::COMMIT), d, blinder])?
                .enforce_equal(&public.commitment[0]);
        }
        let bits = d.to_bits_le()?;
        // Any integer representative of the blinder commits to the same K.
        let k = fixed(BASES[0], &representative(cs.clone(), self.blinder)?)?
            + fixed(BASES[1], &bits[128..])?
            + fixed(BASES[2], &bits[..128])?;
        // The verifier decoded this point canonically and checked its
        // subgroup, so both coordinates are the complete encoding.
        for (word, own) in public.commitment.iter().zip([&k.x, &k.y]) {
            word.enforce_equal(own)?;
        }
        check_answer()?;
        Ok(())
    }
}

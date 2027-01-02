//! One proof made by three computing parties for several credential holders.
//!
//! The holders' credentials fill the slots of one ordinary statement. Each
//! holder computes the private wires of its own slots and splits them among the
//! parties. The parties derive the remaining wires, check every constraint,
//! open the result and make one Groth16 proof, all on shares. The evidence has
//! the form that a single holder makes, and [`crate::VerifierKey::verify`] checks it.
//!
//! What this gives and what it does not is in `skills/zk-answers/references/exact-joint.md`.
mod link;
mod shares;
pub(crate) mod tape;

use crate::{
    prover::Prepared,
    relation::{Relation, Slot},
    statement::{commit, dataset, Statement},
    witness::{decode, encode},
    Approved, Digest, Error, Evidence, Imported, Inputs, Plan, Request, Result,
};
use ark_bn254::{Fr, G1Affine, G1Projective, G2Affine, G2Projective};
use ark_ec::CurveGroup;
use ark_ed_on_bn254::Fr as Scalar;
use ark_ff::{AdditiveGroup, Field, Zero};
use ark_groth16::Proof;
use ark_poly::EvaluationDomain;
use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem, SynthesisMode};
use ark_serialize::CanonicalSerialize;
pub use link::{Link, Local};
use rayon::prelude::*;
use sha2::{Digest as _, Sha256};
pub use shares::Traffic;
use shares::{from_bytes, secret, Party, Share, Shares, Stream};
use std::sync::Arc;
use tape::{dot, Class, Marks, Part, Rule, Tape};
use zeroize::Zeroizing;

/// The rules that the parties apply between two exchanges of messages.
enum Step {
    Linear(usize),
    Products(Vec<usize>),
    /// Runs of products where each needs the one before, with that wire.
    Runs(Vec<Vec<(usize, usize)>>),
    /// Zero tests and bit decompositions, which take several rounds.
    Slow(Vec<usize>),
}

/// One request that several holders answer together. Every holder and every
/// computing party builds its own from the request and the pinned key.
///
/// The holders first exchange the digests of their credentials in one order,
/// see [`Session::digest`]. Each holder then calls [`Session::contribute`]
/// for each of its credentials and sends one piece to each party, over a
/// confidential channel. A contribution is the holder's consent to release
/// the answer of this request. The parties call [`Session::compute`].
pub struct Session<'a> {
    key: &'a Approved,
    req: &'a Request,
    plan: Arc<Plan>,
    marks: Marks,
    tape: Tape,
    /// The steps before and after the result is open.
    steps: [Vec<Step>; 2],
    tables: Arc<Prepared>,
}

impl Approved {
    /// Prepare a joint answer. Fails for requests whose answer the parties
    /// cannot compute on shares.
    pub fn joint<'a>(&'a self, req: &'a Request, origin: &str) -> Result<Session<'a>> {
        if origin != req.domain {
            return Err(Error::Refused);
        }
        // The parties make a Groth16 proof.
        if req.is_pq() {
            return Err(Error::UnsupportedChecks);
        }
        let plan = self.validated(req)?;
        let shape = req.shape_for(&plan);
        let bound = shape.holder || shape.pseudonym;
        let listed = shape.status || shape.signed;
        // A failed condition would tell the parties about somebody's data.
        let conditioned = !req.checks.conditions.is_empty();
        if shape.linkable || bound || listed || conditioned || req.input_commitment.is_some() {
            return Err(Error::UnsupportedChecks);
        }
        let program = shape.program.clone().ok_or(Error::UnsupportedQuery)?;
        if shape.slots < 2 || !program.single() {
            return Err(Error::UnsupportedQuery);
        }
        let relation = Relation::template(shape);
        let columns = relation
            .statement
            .result_columns(program.fixed_words())
            .ok_or(Error::Capacity)?;
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Setup);
        tape::watch(&cs);
        relation.generate_constraints(cs.clone())?;
        let marks = tape::marks(&cs);
        let t = &self.template;
        if cs.num_instance_variables() != t.inputs || cs.num_variables() != t.variables {
            return Err(Error::Plan);
        }
        let tape = Tape::new(t, &marks.parts, &columns).ok_or(Error::UnsupportedQuery)?;
        let out = &marks.outcome;
        // Which of several rows is live would tell who contributed it. The
        // prover also chooses their order, which the tape refuses already.
        if (!plan_is_ask(&plan) && out.rows != 1) || out.reads().any(|j| tape.late[j]) {
            return Err(Error::UnsupportedQuery);
        }
        Ok(Session {
            key: self,
            req,
            steps: [false, true].map(|late| schedule(&tape, t.variables, late)),
            plan,
            marks,
            tape,
            tables: self.prover.tables(self)?,
        })
    }
}

fn plan_is_ask(plan: &Plan) -> bool {
    plan.program.as_ref().is_some_and(|p| p.ask())
}

/// Shorter runs save no round.
const RUN: usize = 5;

// Group the shared rules into steps. Products run as soon as they can. Slow
// rules wait until no single product is left, and long runs wait for both, so
// that a run is as long as it can be.
fn schedule(tape: &Tape, wires: usize, late: bool) -> Vec<Step> {
    let entries = &tape.entries;
    let mut waiting: Vec<usize> = (0..entries.len())
        .filter(|&i| entries[i].class == Class::Shared && entries[i].late == late)
        .collect();
    let mut ready = vec![true; wires];
    // The rules that read a wire, and the longest way from a rule to the end.
    let mut readers: Vec<Vec<usize>> = vec![vec![]; wires];
    let mut height = vec![0usize; entries.len()];
    for &i in waiting.iter().rev() {
        let (first, width) = entries[i].rule.span();
        ready[first..first + width].fill(false);
        let after = (first..first + width).flat_map(|j| &readers[j]);
        height[i] = after.map(|&k| height[k] + 1).max().unwrap_or(0);
        for j in entries[i].rule.reads() {
            if readers[j].last() != Some(&i) {
                readers[j].push(i);
            }
        }
    }
    let output = |i: usize| entries[i].rule.span().0;
    // Follow a product that can run now for as long as each next product
    // needs only the one before.
    let follow = |start: usize, ready: &[bool]| {
        let mut run = vec![(start, 0)];
        let mut last = start;
        loop {
            let prev = output(last);
            let next = readers[prev]
                .iter()
                .copied()
                .filter(|&k| {
                    entries[k].rule.affine(prev).is_some()
                        && entries[k].rule.reads().all(|j| ready[j] || j == prev)
                })
                .max_by_key(|&k| height[k]);
            let Some(next) = next else { return run };
            run.push((next, prev));
            last = next;
        }
    };
    let mut steps = vec![];
    while !waiting.is_empty() {
        let (mut products, mut slow, mut runs) = (vec![], vec![], vec![]);
        let mut linear = false;
        for &i in &waiting {
            let rule = &entries[i].rule;
            if !rule.reads().all(|j| ready[j]) {
                continue;
            }
            match rule {
                Rule::Linear { out, .. } => {
                    steps.push(Step::Linear(i));
                    ready[*out] = true;
                    linear = true;
                }
                Rule::Product { .. } => {
                    let run = follow(i, &ready);
                    if run.len() < RUN {
                        products.push(i);
                    } else {
                        runs.push(run);
                    }
                }
                _ => slow.push(i),
            }
        }
        let done: Vec<usize> = if !products.is_empty() {
            steps.push(Step::Products(products.clone()));
            products
        } else if !slow.is_empty() {
            steps.push(Step::Slow(slow.clone()));
            slow
        } else {
            // Two runs may meet in one product. The first keeps it.
            let mut taken = std::collections::HashSet::new();
            for run in &mut runs {
                let free = run.iter().take_while(|x| taken.insert(x.0)).count();
                run.truncate(free);
            }
            let done = runs.iter().flatten().map(|x| x.0).collect();
            if !runs.is_empty() {
                steps.push(Step::Runs(runs));
            }
            done
        };
        // The rules are in the order of their wires, so some rule is ready.
        debug_assert!(linear || !done.is_empty());
        for i in done {
            let (first, width) = entries[i].rule.span();
            ready[first..first + width].fill(true);
        }
        waiting.retain(|&i| !ready[output(i)]);
    }
    steps
}

// What a participant can compute in the clear.
struct Known {
    z: Zeroizing<Vec<Fr>>,
    statement: Statement,
}

impl Session<'_> {
    /// The signed digest of a credential, for the other holders and the
    /// computing parties. It hides the content behind the issuer's salt but
    /// is the same in every joint answer that uses the credential.
    ///
    /// Fails if the credential's issuer or validity does not meet the request.
    /// What else can make [`Self::contribute`] fail depends on the order of
    /// the digests or on a damaged credential.
    pub fn digest(&self, credential: &Imported) -> Result<Digest> {
        self.fill(&mut Slot::blank(), credential)?;
        Ok(sparq_merkle_suite::poseidon::field_bytes(
            credential.message(),
        ))
    }

    fn fill(&self, slot: &mut Slot, credential: &Imported) -> Result<()> {
        if !credential.fits(&self.req.checks) {
            return Err(Error::Credential);
        }
        slot.fill(
            self.req,
            &self.plan,
            credential,
            &Inputs::default(),
            &mut vec![],
            &mut false,
        )
    }

    fn messages(&self, digests: &[Digest]) -> Result<Vec<Fr>> {
        let n = digests.len();
        if n < self.req.min_credentials.max(1) as usize || n > self.req.max_credentials as usize {
            return Err(Error::Capacity);
        }
        let messages = digests
            .iter()
            .map(|d| crate::status::field(d).ok_or(Error::Encoding))
            .collect::<Result<Vec<_>>>()?;
        if (1..n).any(|i| messages[..i].contains(&messages[i])) {
            return Err(Error::Credential);
        }
        Ok(messages)
    }

    // The request, the answer key and the order of the slots.
    fn tag(&self, x: &Statement, digests: &[Digest]) -> Digest {
        let mut h = Sha256::new_with_prefix(b"sparq/exact-g16/joint/session/v1");
        h.update(self.key.matrix_digest);
        for word in x.context.iter().chain(&x.digest) {
            h.update(sparq_merkle_suite::poseidon::field_bytes(*word));
        }
        h.update((digests.len() as u64).to_be_bytes());
        for d in digests {
            h.update(d);
        }
        h.finalize().into()
    }

    fn statement(&self, answer: bool, k: ark_ed_on_bn254::EdwardsAffine) -> Statement {
        let program = self.plan.program.as_ref().expect("checked");
        Statement::new(self.req, &self.plan, answer, k, program.blank())
    }

    /// Every early wire that follows from the public values, the agreed
    /// digests, the commitment and the given credential.
    fn known(
        &self,
        messages: &[Fr],
        own: Option<(usize, &Imported)>,
        blinder: Scalar,
    ) -> Result<Known> {
        let t = &self.key.template;
        let domain = self.req.shape_for(&self.plan).message_domain();
        let commitment = commit(dataset(messages, domain), blinder);
        let statement = self.statement(false, commitment);
        let mut slots = vec![Slot::blank(); self.req.max_credentials as usize];
        for slot in &mut slots[..messages.len()] {
            slot.selected = true;
        }
        if let Some((i, c)) = own {
            let slot = &mut slots[i];
            self.fill(slot, c)?;
            slot.authorization = statement.keys[slot.index];
        }
        let relation = Relation {
            statement: statement.clone(),
            slots,
            blinder,
            pseudonym: Default::default(),
            pq_blinder: Fr::from(0),
            agreed: Some(messages.to_vec()),
        };
        let (native, parts) = relation.assign_parts()?;
        let mut z = Zeroizing::new(vec![Fr::ZERO; t.variables]);
        z[..t.inputs].copy_from_slice(&native[..t.inputs]);
        // The same parts in the same order, but the program is empty here.
        let ends = |parts: &[(usize, Part)], total: usize| {
            let ends = parts.iter().map(|p| p.0).skip(1).chain([total - t.inputs]);
            parts
                .iter()
                .zip(ends.collect::<Vec<_>>())
                .map(|(&(start, part), end)| (start, end, part))
                .collect::<Vec<_>>()
        };
        let full = ends(&self.marks.parts, t.variables);
        let short = ends(&parts, native.len());
        if full.len() != short.len() {
            return Err(Error::Plan);
        }
        for ((a, b, part), (c, d, same)) in full.into_iter().zip(short) {
            if part != same || (part != Part::Program && b - a != d - c) {
                return Err(Error::Plan);
            }
            if part != Part::Program {
                z[t.inputs + a..t.inputs + b].copy_from_slice(&native[t.inputs + c..t.inputs + d]);
            }
        }
        for e in &self.tape.entries {
            let mine = match e.class {
                Class::Public => true,
                Class::Slot(i) => i >= messages.len() || own.is_some_and(|(j, _)| i == j),
                Class::Shared => false,
            };
            if !e.late && !e.native && mine {
                e.rule.apply(&mut z);
            }
        }
        Ok(Known { z, statement })
    }

    // The wires that the holder of a slot contributes, in order.
    fn contributed(&self, slot: usize) -> impl Iterator<Item = usize> + '_ {
        let entries = self.tape.entries.iter();
        entries
            .filter(move |e| e.class == Class::Slot(slot) && !e.late)
            .flat_map(|e| {
                let (first, width) = e.rule.span();
                first..first + width
            })
    }

    /// Split the credential for one slot among the three parties.
    ///
    /// Fails without any message if the credential does not meet the request.
    pub fn contribute(
        &self,
        digests: &[Digest],
        slot: usize,
        credential: &Imported,
    ) -> Result<[Zeroizing<Vec<u8>>; 3]> {
        use rand::{rngs::OsRng, RngCore};
        let messages = self.messages(digests)?;
        if messages.get(slot) != Some(&credential.message()) {
            return Err(Error::Commitment);
        }
        let known = self.known(&messages, Some((slot, credential)), Scalar::zero())?;
        let z = &known.z;
        // Every constraint that this holder can read must hold already.
        let mut mine = vec![true; z.len()];
        for e in &self.tape.entries {
            let (first, width) = e.rule.span();
            let known = match e.class {
                Class::Public => true,
                Class::Slot(i) => i == slot || i >= messages.len(),
                Class::Shared => false,
            };
            mine[first..first + width].fill(known && !e.late);
        }
        for (column, late) in self.tape.late.iter().enumerate() {
            mine[column] &= !late;
        }
        let [a, b, c] = self.key.template.matrices.as_slice() else {
            return Err(Error::Plan);
        };
        // The blinder and with it the commitment belong to the parties. The
        // wires here are consistent for the blinder zero.
        for ((a, b), c) in a.iter().zip(b).zip(c) {
            let clear = [a, b, c].into_iter().flatten().all(|x| mine[x.1]);
            if clear && dot(a, z) * dot(b, z) != dot(c, z) {
                return Err(Error::Credential);
            }
        }
        let tag = self.tag(&known.statement, digests);
        let mut fresh = Zeroizing::new([0u8; 32]);
        OsRng
            .try_fill_bytes(&mut *fresh)
            .map_err(|_| Error::Proof)?;
        let wires: Vec<usize> = self.contributed(slot).collect();
        // The seeds also depend on what they hide, in case the system's
        // random bytes repeat.
        let mut label = Zeroizing::new(Vec::with_capacity(48 + 32 * wires.len()));
        label.extend(b"split");
        label.extend(tag);
        label.extend((slot as u64).to_be_bytes());
        put(wires.iter().map(|&j| z[j]), &mut label);
        let mut split = Stream::new(&fresh, &label);
        let seeds = Zeroizing::new([split.bytes(), split.bytes()]);
        let mut streams = seeds.each_ref().map(|s| Stream::new(s, b"holder"));
        let mut rest = Zeroizing::new(Vec::with_capacity(32 * wires.len()));
        let last = |&j: &usize| streams.iter_mut().fold(z[j], |v, s| v - s.field::<Fr>());
        put(wires.iter().map(last), &mut rest);
        let component = |j: usize| if j < 2 { &seeds[j][..] } else { &rest[..] };
        Ok(std::array::from_fn(|party| {
            let parts = [&tag[..], component(party), component((party + 1) % 3)];
            Zeroizing::new(parts.concat())
        }))
    }

    /// Exact byte length of one holder's contribution for party `id` and
    /// zero-based credential slot. This uses the approved circuit, independent
    /// of the number of occupied rows. The slot must be within its capacity.
    pub fn piece_bytes(&self, id: usize, slot: usize) -> Result<usize> {
        if id > 2 || slot >= self.req.max_credentials as usize {
            return Err(Error::Peer);
        }
        // Each piece contains the tag and two adjacent components. Party
        // zero has both seeds. The other two get a seed and one field per
        // contributed wire (including the padding of the signed table).
        let words = if id == 0 {
            1
        } else {
            self.contributed(slot).count()
        };
        words
            .checked_add(2)
            .and_then(|n| n.checked_mul(32))
            .ok_or(Error::Capacity)
    }

    /// Run [`Self::compute`] with one finite reader per holder, in digest order.
    /// Each reader must end exactly at the end of this party's piece. Use a
    /// separate frame per slot, never an unframed persistent connection.
    /// The caller supplies private authenticated transport and timeouts.
    ///
    /// Lengths come from the session. All pieces are buffered in zeroizing
    /// storage before computation. I/O and framing errors return [`Error::Peer`]
    /// before any exchange over `link`. This experimental adapter is unaudited.
    pub fn compute_from_readers(
        &self,
        id: usize,
        digests: &[Digest],
        frames: &mut [impl std::io::Read],
        link: &mut dyn Link,
    ) -> Result<(Evidence, Traffic)> {
        use std::io::Read;
        self.messages(digests)?;
        if id > 2 || frames.len() != digests.len() {
            return Err(Error::Peer);
        }
        let mut pieces = Vec::with_capacity(frames.len());
        for (slot, frame) in frames.iter_mut().enumerate() {
            let mut piece = Zeroizing::new(vec![0; self.piece_bytes(id, slot)?]);
            frame.read_exact(&mut piece).map_err(|_| Error::Peer)?;
            if std::io::copy(&mut frame.take(1), &mut std::io::sink()).map_err(|_| Error::Peer)?
                != 0
            {
                return Err(Error::Peer);
            }
            pieces.push(piece);
        }
        self.compute(id, digests, &pieces, link)
    }

    /// Act as computing party `id`. `pieces` holds the piece of each slot for
    /// this party. Returns the evidence after verifying it.
    ///
    /// The three parties all learn the answer. On an error after the first
    /// message, drop the link so that the others stop as well.
    pub fn compute(
        &self,
        id: usize,
        digests: &[Digest],
        pieces: &[impl AsRef<[u8]>],
        link: &mut dyn Link,
    ) -> Result<(Evidence, Traffic)> {
        let messages = self.messages(digests)?;
        if id > 2 || pieces.len() != messages.len() {
            return Err(Error::Peer);
        }
        let blank = self.statement(false, ark_ed_on_bn254::EdwardsAffine::zero());
        let tag = self.tag(&blank, digests);
        let t = &self.key.template;
        let mut z: Shares = Zeroizing::new(vec![[Fr::ZERO; 2]; t.variables]);
        let mut held = [id, (id + 1) % 3].map(|component| {
            let mut h = Sha256::new_with_prefix(b"sparq/exact-g16/joint/component/v1");
            h.update(tag);
            h.update([component as u8]);
            h
        });
        for (slot, piece) in pieces.iter().enumerate() {
            self.receive(id, slot, &tag, piece.as_ref(), &mut held, &mut z)?;
        }
        // Two parties hold each component. They compare it before anything is
        // computed, since the steps below hide values only if both have the
        // same. The common coins are drawn after all contributions are fixed.
        let held = held.map(|h| h.finalize().into());
        let (mut party, coins) = Party::join(id, link, &tag, held)?;
        let blinder = Stream::new(&coins, b"blinder").field();
        let Known {
            z: known,
            statement,
        } = self.known(&messages, None, blinder)?;
        for j in (0..t.inputs).filter(|&j| !self.tape.late[j]) {
            z[j] = party.public(known[j]);
        }
        for e in &self.tape.entries {
            let public = match e.class {
                Class::Public => true,
                Class::Slot(i) => i >= messages.len(),
                Class::Shared => false,
            };
            if public && !e.late {
                let (first, width) = e.rule.span();
                for j in first..first + width {
                    z[j] = party.public(known[j]);
                }
            }
        }
        self.derive(&mut party, &self.steps[0], &mut z)?;
        let mut rows = Rows::new(self.key);
        let mut coefficients = Stream::new(&coins, b"rows");
        rows.check(&mut party, &z, &mut coefficients, |j| !self.tape.late[j])?;

        // Nothing was open so far but whether the constraints hold.
        let out = &self.marks.outcome;
        // A SELECT query has the answer true if it has a row.
        let answer = open_bit(&mut party, &out.answer, &z)?;
        let program = self.plan.program.as_ref().expect("checked");
        let release = if answer && !program.ask() {
            let cells: Vec<Share> = out.cells.iter().flatten().map(|r| linear(r, &z)).collect();
            let values = party.open(&cells)?;
            let cells: Vec<_> = values.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            program.opened(Some(&cells))
        } else {
            program.opened(None)
        }?;
        let select = release.select.clone();
        let commitment = statement.commitment;
        let statement = Statement::new(self.req, &self.plan, answer, commitment, release);
        let public = [vec![Fr::ONE], statement.public()].concat();
        if public.len() != t.inputs {
            return Err(Error::Plan);
        }
        let mut known = known;
        known[..t.inputs].copy_from_slice(&public);
        for (j, v) in public.iter().enumerate() {
            z[j] = party.public(*v);
        }
        for e in self.tape.entries.iter().filter(|e| e.late) {
            if e.class == Class::Public {
                e.rule.apply(&mut known);
                let (first, width) = e.rule.span();
                for j in first..first + width {
                    z[j] = party.public(known[j]);
                }
            }
        }
        self.derive(&mut party, &self.steps[1], &mut z)?;
        rows.check(&mut party, &z, &mut coefficients, |_| true)?;
        let proof = self.prove(&mut party, &z, rows)?;
        let evidence = Evidence {
            conditions: vec![],
            pseudonym: None,
            answer,
            select,
            graph: None,
            commitment: encode(&commitment)
                .try_into()
                .map_err(|_| Error::Commitment)?,
            proof: encode(&proof),
        };
        self.key.verifier.verify(self.req, &evidence)?;
        Ok((evidence, party.traffic))
    }

    fn receive(
        &self,
        id: usize,
        slot: usize,
        tag: &Digest,
        piece: &[u8],
        held: &mut [Sha256; 2],
        z: &mut [Share],
    ) -> Result<()> {
        let Some(mut rest) = piece.strip_prefix(tag.as_slice()) else {
            return Err(Error::Peer);
        };
        let wires: Vec<usize> = self.contributed(slot).collect();
        for (side, component) in [id, (id + 1) % 3].into_iter().enumerate() {
            let width = if component == 2 { 32 * wires.len() } else { 32 };
            let (bytes, tail) = rest.split_at_checked(width).ok_or(Error::Peer)?;
            rest = tail;
            held[side].update(bytes);
            if component == 2 {
                let values = Zeroizing::new(from_bytes::<Fr>(bytes, wires.len())?);
                for (&j, v) in wires.iter().zip(values.iter()) {
                    z[j][side] = *v;
                }
            } else {
                let mut stream = Stream::new(bytes.try_into().expect("seed"), b"holder");
                for &j in &wires {
                    z[j][side] = stream.field();
                }
            }
        }
        if rest.is_empty() {
            Ok(())
        } else {
            Err(Error::Peer)
        }
    }

    fn derive(&self, party: &mut Party<'_>, steps: &[Step], z: &mut [Share]) -> Result<()> {
        let rule = |i: &usize| &self.tape.entries[*i].rule;
        for step in steps {
            match step {
                Step::Linear(i) => {
                    if let Rule::Linear { out, value } = rule(i) {
                        z[*out] = linear(value, z);
                    }
                }
                Step::Products(ids) => {
                    let mut pairs = Zeroizing::new(Vec::with_capacity(ids.len()));
                    let mut rest = Zeroizing::new(Vec::with_capacity(ids.len()));
                    for rule in ids.iter().map(rule) {
                        if let Rule::Product { out, a, b, c } = rule {
                            pairs.push((linear(a, z), linear(b, z)));
                            rest.push((*out, linear(c, z)));
                        }
                    }
                    let products = party.multiply(&pairs)?;
                    for (p, (out, c)) in products.iter().zip(rest.iter()) {
                        z[*out] = [p[0] + c[0], p[1] + c[1]];
                    }
                }
                Step::Runs(runs) => {
                    // Write each product as u * prev + v. First the products
                    // that v needs, and the start of each run.
                    let total = runs.iter().map(Vec::len).sum();
                    let mut pairs = Zeroizing::new(Vec::with_capacity(total));
                    let mut forms = Zeroizing::new(Vec::with_capacity(total));
                    for (i, prev) in runs.iter().flatten() {
                        let Rule::Product { a, b, c, .. } = rule(i) else {
                            return Err(Error::Plan);
                        };
                        if *prev == 0 {
                            pairs.push((linear(a, z), linear(b, z)));
                            forms.push([Share::default(), linear(c, z)]);
                            continue;
                        }
                        let f = rule(i).affine(*prev).ok_or(Error::Plan)?;
                        let [x, y, c] = [&f.x, &f.y, &f.c].map(|row| linear(row, z));
                        let mut u = [y[0] * f.k, y[1] * f.k];
                        u = shares::sum(&u, &party.public(f.extra));
                        pairs.push((x, y));
                        forms.push([u, c]);
                    }
                    let products = party.multiply(&pairs)?;
                    for (form, p) in forms.iter_mut().zip(products.iter()) {
                        form[1] = shares::sum(&form[1], p);
                    }
                    let mut rest = forms.iter().copied();
                    let split: Vec<_> = runs
                        .iter()
                        .map(|run| secret(rest.by_ref().take(run.len())))
                        .collect();
                    for (run, values) in runs.iter().zip(party.run(&split)?) {
                        for ((i, _), v) in run.iter().zip(values.iter()) {
                            z[rule(i).span().0] = *v;
                        }
                    }
                }
                Step::Slow(ids) => {
                    let mut tests = Zeroizing::new(Vec::with_capacity(ids.len()));
                    let mut splits = Zeroizing::new(Vec::with_capacity(ids.len()));
                    for rule in ids.iter().map(rule) {
                        match rule {
                            Rule::Nonzero { out, value } => tests.push((*out, linear(value, z))),
                            Rule::Bits { first, bits, value } => {
                                splits.push((*first, (linear(value, z), *bits)))
                            }
                            _ => return Err(Error::Plan),
                        }
                    }
                    if !tests.is_empty() {
                        let values: Shares = secret(tests.iter().map(|x| x.1));
                        let pairs = party.nonzero(&values)?;
                        for ((out, _), pair) in tests.iter().zip(pairs.iter()) {
                            z[*out..out + 2].copy_from_slice(pair);
                        }
                    }
                    if !splits.is_empty() {
                        let values = secret(splits.iter().map(|x| x.1));
                        for ((first, _), bits) in splits.iter().zip(party.decompose(&values)?) {
                            z[*first..first + bits.len()].copy_from_slice(&bits);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn prove(
        &self,
        party: &mut Party<'_>,
        z: &[Share],
        rows: Rows<'_>,
    ) -> Result<Proof<ark_bn254::Bn254>> {
        let t = &self.key.template;
        let pk = &self.key.pk;
        let own = Zeroizing::new(z.iter().map(|s| s[0]).collect::<Vec<_>>());
        let sums = self.tables.sums(&own, rows.padded(z, t.domain.size()))?;
        let (r, s) = (party.random(), party.random());
        let rs = Party::cross(&r, &s);
        let one = party.public(Fr::ONE)[0];
        // Each is a sum of single components, so its opening shows no more
        // than the total. B in the first group has the exponent of the
        // second proof element, whose blinder is uniform.
        let a = sums.a + pk.vk.alpha_g1 * one + pk.delta_g1 * r[0];
        let b1 = sums.b1 + pk.beta_g1 * one + pk.delta_g1 * s[0];
        let b2 = sums.b2 + pk.vk.beta_g2 * one + pk.vk.delta_g2 * s[0];
        let mut message = [encode(&a.into_affine()), encode(&b1.into_affine())].concat();
        message.extend(encode(&b2.into_affine()));
        let (mut a, mut b1, mut b2): (G1Projective, G1Projective, G2Projective) = (a, b1, b2);
        for theirs in party.broadcast(message)? {
            if theirs.len() != 128 {
                return Err(Error::Peer);
            }
            a += point::<G1Affine>(&theirs[..32])?;
            b1 += point::<G1Affine>(&theirs[32..64])?;
            b2 += point::<G2Affine>(&theirs[64..])?;
        }
        let c = sums.c + a * s[0] + b1 * r[0] - pk.delta_g1 * rs;
        let c = party.open_point(c)?;
        Ok(Proof {
            a: a.into_affine(),
            b: b2.into_affine(),
            c: c.into_affine(),
        })
    }
}

fn point<T: ark_serialize::CanonicalSerialize + ark_serialize::CanonicalDeserialize>(
    bytes: &[u8],
) -> Result<T> {
    decode(bytes).map_err(|_| Error::Peer)
}

// Append field elements to a buffer that has room for them.
fn put(values: impl Iterator<Item = Fr>, out: &mut Vec<u8>) {
    for v in values {
        v.serialize_compressed(&mut *out).expect("vector");
    }
}

fn linear(row: &[(Fr, usize)], z: &[Share]) -> Share {
    let mut out = [Fr::ZERO; 2];
    for &(k, j) in row {
        if k == Fr::ONE {
            out[0] += z[j][0];
            out[1] += z[j][1];
        } else {
            out[0] += k * z[j][0];
            out[1] += k * z[j][1];
        }
    }
    out
}

fn open_bit(party: &mut Party<'_>, row: &[(Fr, usize)], z: &[Share]) -> Result<bool> {
    let v = party.open(&[linear(row, z)])?[0];
    match v {
        v if v == Fr::ZERO => Ok(false),
        v if v == Fr::ONE => Ok(true),
        _ => Err(Error::Proof),
    }
}

/// Shares of the three linear forms of each constraint.
struct Rows<'a> {
    key: &'a Approved,
    values: Zeroizing<Vec<[Share; 3]>>,
    done: Vec<bool>,
}

impl<'a> Rows<'a> {
    fn new(key: &'a Approved) -> Self {
        let n = key.template.matrices[0].len();
        Self {
            key,
            values: Zeroizing::new(vec![Default::default(); n]),
            done: vec![false; n],
        }
    }

    /// Check at once every constraint not checked before whose wires are all
    /// ready. The parties learn one bit, whether all of them hold.
    fn check(
        &mut self,
        party: &mut Party<'_>,
        z: &[Share],
        coefficients: &mut Stream,
        ready: impl Fn(usize) -> bool + Sync,
    ) -> Result<()> {
        let m = &self.key.template.matrices;
        let new: Vec<(usize, [Share; 3])> = (0..self.values.len())
            .into_par_iter()
            .with_min_len(256)
            .filter(|&i| !self.done[i])
            .filter_map(|i| {
                let forms = [&m[0][i], &m[1][i], &m[2][i]];
                let mut wires = forms.iter().copied().flatten();
                let all = wires.all(|x| ready(x.1));
                all.then(|| (i, forms.map(|row| linear(row, z))))
            })
            .collect();
        let new = Zeroizing::new(new);
        let mut total = Fr::ZERO;
        for (i, row) in new.iter() {
            let k: Fr = coefficients.field();
            total += k * (Party::cross(&row[0], &row[1]) - row[2][0]);
            self.values[*i] = *row;
            self.done[*i] = true;
        }
        // A random factor hides the sum if it is not zero.
        let factor = party.random();
        let sum = party.reshare(Zeroizing::new(vec![total]))?;
        let own = Zeroizing::new(vec![Party::cross(&sum[0], &factor)]);
        let opened = party.open_sums(own)?;
        if opened[0].is_zero() {
            Ok(())
        } else {
            Err(Error::Proof)
        }
    }

    /// The inputs of [`Prepared::sums`].
    fn padded(&self, z: &[Share], n: usize) -> [Zeroizing<Vec<Fr>>; 5] {
        let inputs = self.key.template.inputs;
        [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0)].map(|(form, side)| {
            let mut out = Zeroizing::new(Vec::with_capacity(n));
            out.extend(self.values.iter().map(|row| row[form][side]));
            if form == 0 {
                out.extend(z[..inputs].iter().map(|s| s[side]));
            }
            out.resize(n, Fr::ZERO);
            out
        })
    }
}

#[cfg(test)]
mod tests;

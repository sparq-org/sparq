//! The run of a plan at one computing party.
//!
//! When weights must reach single rows, subtract neighbouring bin weights.
//! One hidden reordering spreads the differences. Running sums give every
//! row its weight. A second reordering aligns all joins with the values.
//! The products stay split over two parties. With groups, use one more
//! reordering to select running sums at markers, then subtract neighbours.
//! Only the requested totals, group presence or threshold bits are opened.

use std::time::Duration;
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;

use rayon::prelude::*;

use super::holder::{pack, unpack, Commit, TableCommitment};
use super::math::{add, cross_sum, sub, Stream, CHUNK, MASK, P};
use super::net::{at_the_same_time, Link};
use super::party::{finish_open, finish_reshare, thirds, Field, Party, Round, Traffic};
use super::plan::{stage_parts, Batch, Output, Plan, Weight};
use super::reorder::{validate, SplitMap};
use super::store;
use super::tables::{Kind, RowFactors};
use crate::partial::MpcError;
#[cfg(target_family = "wasm")]
use web_time::Instant;

/// What a run opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The total of each group, for [`Output::Total`]. A group without a row that counts has
    /// `None`. A query without groups always has a total.
    Totals(Vec<Option<u64>>),
    /// Whether the total of each group is above the threshold, for [`Output::Above`].
    Above(Vec<bool>),
}

/// The cost of one phase at one party.
#[derive(Debug, Clone)]
pub struct Phase {
    /// What was done.
    pub name: &'static str,
    /// Time, with waiting.
    pub time: Duration,
    /// Rounds and bytes.
    pub traffic: Traffic,
}

/// XOR parts of one register store.
pub(super) struct Register {
    pub(super) matches: Field,
    pub(super) amounts: Option<(usize, Field)>,
}

/// The shares of one fact table.
pub(super) struct Fact {
    /// For each join, two XOR words per bin.
    pub(super) rows: Vec<Option<Field>>,
    pub(super) values: Field,
    /// Local pair counts, per bin or already multiplied into totals.
    pub(super) own: Vec<(usize, Field)>,
    /// For each join, the spread and last maps.
    pub(super) maps: Vec<Option<[SplitMap; 2]>>,
    pub(super) markers: Option<SplitMap>,
}

/// The result of a run at one party.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The digest of the plan that was run, see [`Plan::digest`].
    pub plan: [u64; 4],
    /// What was opened. All three parties get the same.
    pub answer: Answer,
    /// The commitments of each holder, as [`super::share_rows`] returns them. The party has checked
    /// those to its own parts, and that the other two parties have the same list.
    pub commitments: Vec<Vec<TableCommitment>>,
    /// The cost of each phase at this party.
    pub phases: Vec<Phase>,
}

/// Runs the plan. `holders[h]` leads to holder `h`.
///
/// All links are read at the same time. So an error of one holder is returned only after all others
/// have sent their inputs or closed their links, and a holder that stays silent keeps the party
/// waiting. Set a time limit outside if this matters.
///
/// Call this from an ordinary thread. The work then uses the global thread pool of rayon. On a
/// worker thread of rayon, also inside `ThreadPool::install`, the result is the same but the links are
/// read one after another, which is slower.
pub fn run(party: &mut Party, plan: &Plan, holders: &mut [Link]) -> Result<Outcome, MpcError> {
    if holders.len() != plan.holders() {
        return Err(MpcError::Protocol(
            "a party needs one link to each holder".into(),
        ));
    }
    let mut phases = vec![];
    let mut clock = (Instant::now(), party.traffic());
    let mut done = |name, party: &Party| {
        let (time, traffic) = (clock.0.elapsed(), party.traffic());
        phases.push(Phase {
            name,
            time,
            traffic: Traffic {
                rounds: traffic.rounds - clock.1.rounds,
                sent_bytes: traffic.sent_bytes - clock.1.sent_bytes,
                input_bytes: traffic.input_bytes - clock.1.input_bytes,
            },
        });
        clock = (Instant::now(), traffic);
    };

    let (registers, facts, commitments) = receive_inputs(party, plan, holders)?;
    done("input", party);
    if plan.is_checked() {
        let answer = super::checked::compute(party, plan, &registers, &facts, &commitments, done)?;
        return Ok(Outcome {
            plan: plan.digest(),
            answer,
            commitments,
            phases,
        });
    }
    let matches = match_keys(party, plan, registers, &facts)?;
    let parts = test_matches(party, plan, matches, &facts)?;
    let mut totals = if plan.sums_with_tests() {
        done("match", party);
        parts.into_iter().next().expect("one join")
    } else if plan.needs_rows() {
        done("match", party);
        sum_rows(party, plan, parts, &facts)?
    } else {
        let weights = weigh(party, parts.into_iter().next().expect("one join"))?;
        done("match", party);
        sum_bins(plan, &weights, &facts)
    };
    if !plan.needs_rows() {
        for (f, fact) in facts.iter().enumerate() {
            if !plan.tests[0].active.includes(f) {
                // Weight one. Each party adds its first value share, also for indicators.
                for (total, values) in totals
                    .iter_mut()
                    .zip(fact.values.a.chunks(plan.sizes[0].bins))
                {
                    *total = values.iter().copied().fold(*total, add);
                }
            }
            for (_, sums) in &fact.own {
                for (total, &part) in totals.iter_mut().zip(&sums.a) {
                    *total = add(*total, part);
                }
            }
        }
    }
    done("sum", party);
    let answer = open(party, plan, totals)?;
    done("open", party);
    Ok(Outcome {
        plan: plan.digest(),
        answer,
        commitments,
        phases,
    })
}

/// Opens the answer. For each group `totals` has a summand of the sum and, if the plan needs it, after
/// those for each group one of the number of rows.
fn open(party: &mut Party, plan: &Plan, mut totals: Vec<u64>) -> Result<Answer, MpcError> {
    let mut round = Round::default();
    if let Output::Above(limit) = plan.query().output {
        let mut tests = party.start_thresholds(totals, limit, &mut round);
        let (mut heard, mut round) = (party.exchange(round)?, Round::default());
        tests.count(&mut heard, &mut round);
        let (mut heard, mut round) = (party.exchange(round)?, Round::default());
        let above = tests.start_open(party, &mut heard, &mut round);
        return Ok(Answer::Above(above.finish(&mut party.exchange(round)?)));
    }
    let counts = totals.split_off(plan.query().groups);
    let totals = party.start_open(totals, &mut round);
    if !plan.shows_groups() {
        let totals = finish_open(totals, &mut party.exchange(round)?);
        return Ok(Answer::Totals(totals.into_iter().map(Some).collect()));
    }
    let mut tests =
        party.start_zero_tests(counts, Kind::Field, thirds(plan.query.groups), &mut round);
    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
    let totals = finish_open(totals, &mut heard);
    tests.count(&mut heard, &mut round);
    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
    let empty = tests.start_open(party, &mut heard, &mut round);
    let empty = empty.finish(&mut party.exchange(round)?);
    let shown = totals.into_iter().zip(empty);
    Ok(Answer::Totals(
        shown.map(|(t, empty)| (!empty).then_some(t)).collect(),
    ))
}

/// The parts that a holder shares with this party.
struct Receiver<'a> {
    id: usize,
    link: &'a mut Link,
    /// Expand the seeds of parts `id` and `id + 1`.
    own: Stream,
    after: Stream,
    /// Hash parts `id` and `id + 1` of the table that is being received.
    commits: Option<[Commit; 2]>,
}

impl Receiver<'_> {
    fn hash(&mut self, own: &[u64], after: &[u64]) {
        let [a, b] = self.commits.as_mut().expect("a table was begun");
        rayon::join(|| a.words(own), || b.words(after));
    }

    fn column(&mut self, len: usize, xor: bool) -> Result<Field, MpcError> {
        let draw = if xor { Stream::bits } else { Stream::field };
        let ranges = thirds(len);
        let mut out = Field::zeros(len);
        let explicit = ranges[(self.id + 1) % 3].len() + ranges[(self.id + 2) % 3].len();
        let message = self.link.receive(explicit)?;
        if !xor && message.iter().any(|&word| word >= P) {
            return Err(MpcError::Protocol(
                "a holder sent a number outside the field".into(),
            ));
        }
        let mut at = 0;
        // In range `o`, parts `o` and `o + 1` come from seeds and part `o + 2` from the message.
        for (o, range) in ranges.into_iter().enumerate() {
            let n = range.len();
            let mut sent = |out: &mut [u64]| {
                out.copy_from_slice(&message[at..at + n]);
                at += n;
            };
            let (a, b) = (&mut out.a[range.clone()], &mut out.b[range]);
            match (o + 3 - self.id) % 3 {
                0 => {
                    a.copy_from_slice(&draw(&mut self.own, n));
                    b.copy_from_slice(&draw(&mut self.after, n));
                }
                1 => {
                    b.copy_from_slice(&draw(&mut self.after, n));
                    sent(a);
                }
                _ => {
                    a.copy_from_slice(&draw(&mut self.own, n));
                    sent(b);
                }
            }
        }
        self.hash(&out.a, &out.b);
        Ok(out)
    }

    fn reorder(
        &mut self,
        from: usize,
        len: usize,
        roles: [usize; 3],
    ) -> Result<SplitMap, MpcError> {
        let parts = stage_parts(roles);
        let mut stages: [Vec<u32>; 3] = Default::default();
        for i in 0..2 {
            if parts[i] == self.id {
                stages[i] = self.own.permutation(from);
            } else if parts[i] == (self.id + 1) % 3 {
                stages[i] = self.after.permutation(from);
            }
        }
        if self.id != roles[1] {
            let last = unpack(&self.link.receive(len.div_ceil(2))?, len);
            validate(from, &last)?;
            stages[2] = last;
        }
        let part = |p| {
            let stage = parts
                .iter()
                .position(|&i| i == p)
                .expect("one stage per part");
            pack(&stages[stage])
        };
        self.hash(&part(self.id), &part((self.id + 1) % 3));
        Ok(SplitMap {
            roles,
            stages,
            from,
            len,
        })
    }
}

type Inputs = (Vec<Vec<Register>>, Vec<Fact>, Vec<Vec<TableCommitment>>);

/// Receives the inputs of all holders. Their links are read at the same time, so an error of one
/// holder is returned only after all others have sent their inputs or closed their links.
pub(super) fn receive_inputs(
    party: &mut Party,
    plan: &Plan,
    holders: &mut [Link],
) -> Result<Inputs, MpcError> {
    let (id, digest) = (party.id, plan.digest());
    let inputs = at_the_same_time(holders.iter_mut().enumerate(), |(holder, link)| {
        receive_holder(id, plan, digest, holder, link)
    })?;
    let mut registers: Vec<Vec<Register>> = plan.steps.iter().map(|_| vec![]).collect();
    let mut facts: Vec<_> = (0..plan.facts()).map(|_| None).collect();
    let mut commitments = vec![];
    for input in inputs {
        for (join, register) in input.registers {
            registers[join].push(register);
        }
        for (f, fact) in input.facts {
            facts[f] = Some(fact);
        }
        commitments.push(input.commitments);
        party.input_bytes += input.bytes;
    }
    let all: Vec<u64> = commitments
        .iter()
        .flat_map(|c| c.as_flattened().as_flattened())
        .copied()
        .collect();
    // The first messages that depend on the shares look random whatever the shares are, so the
    // comparison can go with them. Nothing is opened before it.
    party.compare_next(&all, "the holders gave the parties different commitments");
    let facts = facts
        .into_iter()
        .map(|f| f.expect("each table has a holder"));
    Ok((registers, facts.collect(), commitments))
}

/// What one holder shares with this party.
struct HolderInput {
    /// Its parts of the registers, with the join of each.
    registers: Vec<(usize, Register)>,
    /// Its fact tables, with the number of each.
    facts: Vec<(usize, Fact)>,
    commitments: Vec<TableCommitment>,
    bytes: u64,
}

fn receive_holder(
    id: usize,
    plan: &Plan,
    digest: [u64; 4],
    holder: usize,
    link: &mut Link,
) -> Result<HolderInput, MpcError> {
    let before = link.received_bytes();
    let head = link.receive(13)?;
    if head[..4] != digest || head[4] != holder as u64 {
        return Err(MpcError::Protocol(
            "a holder has another plan or the wrong number".into(),
        ));
    }
    let seed = |at: usize| Stream::new(head[at..at + 4].try_into().expect("four words"), &digest);
    let mut from = Receiver {
        id,
        link,
        own: seed(5),
        after: seed(9),
        commits: None,
    };
    let mut mine = vec![];
    let mut begin = |from: &mut Receiver, table: Option<usize>| {
        let next = table.map(|table| {
            let own = Commit::new(&digest, holder, table, id, &from.own.bits(4));
            [
                own,
                Commit::new(&digest, holder, table, (id + 1) % 3, &from.after.bits(4)),
            ]
        });
        mine.extend(std::mem::replace(&mut from.commits, next).map(|c| c.map(Commit::finish)));
    };
    let mut registers = vec![];
    for (join, sizes) in plan.sizes.iter().enumerate() {
        let Some(step) = sizes.step(holder) else {
            continue;
        };
        begin(&mut from, Some(join));
        let len = store::length(sizes.buckets(), step);
        let matches = from.column(len, true)?;
        let amounts = if let Some(bits) = plan.steps[join].bits(holder) {
            let packed = from.column(len.div_ceil(64 / bits), true)?;
            Some((
                bits,
                packed.map_parts(|words| (0..len).map(|i| store::unpack(words, i, bits)).collect()),
            ))
        } else {
            None
        };
        registers.push((join, Register { matches, amounts }));
    }
    let mut facts = vec![];
    for (part, f) in plan.facts_of(holder).into_iter().enumerate() {
        begin(&mut from, Some(plan.steps.len() + part));
        facts.push((f, receive_fact(plan, holder, f, &mut from)?));
    }
    begin(&mut from, None);
    let list = link.receive(12 * mine.len())?;
    let commitments: Vec<TableCommitment> = list
        .chunks_exact(12)
        .map(|c| std::array::from_fn(|part| std::array::from_fn(|i| c[4 * part + i])))
        .collect();
    if !commitments
        .iter()
        .zip(&mine)
        .all(|(all, two)| all[id] == two[0] && all[(id + 1) % 3] == two[1])
    {
        return Err(MpcError::Protocol(
            "the shares of a holder do not match its commitments".into(),
        ));
    }
    Ok(HolderInput {
        registers,
        facts,
        commitments,
        bytes: link.received_bytes() - before,
    })
}

fn receive_fact(
    plan: &Plan,
    holder: usize,
    f: usize,
    from: &mut Receiver,
) -> Result<Fact, MpcError> {
    let mut keys = vec![];
    for (sizes, tests) in plan.sizes.iter().zip(&plan.tests) {
        keys.push(
            tests
                .active
                .includes(f)
                .then(|| from.column(2 * sizes.bins, true))
                .transpose()?,
        );
    }
    let wide = plan.wide_rows();
    let columns = plan.sums() * plan.query.groups;
    let len = if plan.needs_rows() {
        plan.sums() * wide
    } else {
        columns * plan.sizes[0].bins
    };
    let values = from.column(len, false)?;
    let mut own = vec![];
    for (join, size) in plan.sizes.iter().enumerate() {
        if plan.own_amounts(holder, join) {
            let len = if plan.needs_rows() {
                size.bins
            } else {
                columns
            };
            own.push((join, from.column(len, false)?));
        }
    }
    if !plan.needs_rows() {
        return Ok(Fact {
            rows: keys,
            values,
            own,
            maps: vec![],
            markers: None,
        });
    }
    let mut maps = vec![];
    for join in 0..plan.sizes.len() {
        if !plan.tests[join].active.includes(f) {
            maps.push(None);
            continue;
        }
        let spread = plan.spread(join);
        let [first, last] = plan.maps(f, join);
        maps.push(Some([
            from.reorder(spread, spread, first)?,
            from.reorder(spread, wide, last)?,
        ]));
    }
    let markers = if plan.sorts_groups() {
        Some(from.reorder(wide, plan.query().groups, plan.markers(f))?)
    } else {
        None
    };
    Ok(Fact {
        rows: keys,
        values,
        own,
        maps,
        markers,
    })
}

/// One zero test per bin, either on a product or for a single amount store.
struct Matches {
    join: usize,
    batch: Batch,
    tested: Vec<u64>,
    amounts: Option<(usize, Vec<u64>)>,
}

/// Evaluate every store locally. For a join that counts each row once,
/// multiply the results across register holders before testing for zero.
fn match_keys(
    party: &mut Party,
    plan: &Plan,
    registers: Vec<Vec<Register>>,
    facts: &[Fact],
) -> Result<Vec<Matches>, MpcError> {
    let mut groups = vec![];
    let mut matches = vec![];
    for (join, (sizes, registers)) in plan.sizes.iter().zip(registers).enumerate() {
        let tests = &plan.tests[join];
        let evaluate = |f: usize, step: usize, table: &Field, mask| {
            let rows = facts[f].rows[join].as_ref().expect("tested table");
            store::evaluate(
                step,
                sizes.bucket,
                (&rows.a, &rows.b),
                (&table.a, &table.b),
                mask,
            )
        };
        if !plan.steps[join].pairs() {
            for class in &tests.classes {
                let mut factors: Vec<_> = (0..class.factors)
                    .map(|_| Vec::with_capacity(class.facts.len() * sizes.bins))
                    .collect();
                for &f in &class.facts {
                    let tested = registers
                        .iter()
                        .zip(&sizes.steps)
                        .filter(|(_, (h, _))| tests.batch(*h).includes(f));
                    for (out, (register, &(_, step))) in factors.iter_mut().zip(tested) {
                        out.extend(evaluate(f, step, &register.matches, MASK));
                    }
                }
                groups.push(factors);
            }
        } else {
            for (register, &(holder, step)) in registers.into_iter().zip(&sizes.steps) {
                let batch = tests.batch(holder);
                let (bits, amounts) = register.amounts.expect("pair store");
                let column = |table: &Field, mask| {
                    let mut out = Vec::with_capacity(batch.len() * sizes.bins);
                    for i in 0..batch.len() {
                        out.extend(evaluate(batch.fact(i), step, table, mask));
                    }
                    out
                };
                matches.push(Matches {
                    join,
                    batch,
                    tested: column(&register.matches, MASK),
                    amounts: Some((bits, column(&amounts, (1 << bits) - 1))),
                });
            }
        }
    }
    // Shorter classes can finish early. Reassemble one zero test per join.
    let mut products = party.multiply_summands(groups)?.into_iter();
    for (join, tests) in plan.tests.iter().enumerate() {
        if !plan.steps[join].pairs() {
            let bins = plan.sizes[join].bins;
            let tested = if tests.classes.len() == 1 {
                products.next().expect("one class")
            } else {
                let mut all = vec![0; tests.active.len() * bins];
                for class in &tests.classes {
                    let product = products.next().expect("one product per class");
                    for (&f, chunk) in class.facts.iter().zip(product.chunks_exact(bins)) {
                        let i = tests.active.index(f).expect("positive factor count");
                        all[i * bins..(i + 1) * bins].copy_from_slice(chunk);
                    }
                }
                all
            };
            matches.push(Matches {
                join,
                batch: tests.active,
                tested,
                amounts: None,
            });
        }
    }
    matches.sort_by_key(|m| m.join);
    Ok(matches)
}

/// Three rounds for all joins and holders. Return one vector per join.
/// It contains either the sums themselves or a weight per bin.
fn test_matches(
    party: &mut Party,
    plan: &Plan,
    matches: Vec<Matches>,
    facts: &[Fact],
) -> Result<Vec<Vec<u64>>, MpcError> {
    let columns = if plan.sums_with_tests() {
        plan.sums() * plan.query.groups
    } else {
        0
    };
    // Only a single join can sum during the tests.
    let value = |batch: Batch| {
        move |column: usize, row: usize| {
            let bins = plan.sizes[0].bins;
            let v = &facts[batch.fact(row / bins)].values;
            let i = column * bins + row % bins;
            (v.a[i], v.b[i])
        }
    };
    let mut round = Round::default();
    let mut started = vec![];
    for m in matches {
        let tests = party.start_zero_tests(
            m.tested,
            Kind::Xor,
            m.batch
                .ranges(plan.sizes[m.join].bins, plan.needs_rows(), m.join),
            &mut round,
        );
        let amounts = m.amounts.map(|(bits, a)| {
            party.start_amounts(&tests, a, bits, columns, value(m.batch), &mut round)
        });
        let choice = (columns > 0 && amounts.is_none())
            .then(|| party.start_choice(&tests, columns, value(m.batch), &mut round));
        started.push(((m.join, m.batch), tests, amounts, choice));
    }
    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
    for (_, tests, amounts, choice) in &mut started {
        tests.count(&mut heard, &mut round);
        if let Some(a) = amounts {
            a.count(&mut heard, &mut round);
        }
        if let Some(c) = choice {
            c.finish(tests, &mut heard);
        }
    }
    let (mut heard, mut round) = (party.exchange(round)?, Round::default());
    for (_, tests, amounts, _) in &mut started {
        tests.look_up(&mut heard, &mut round);
        if let Some(a) = amounts {
            a.look_up(&mut heard, &mut round);
        }
    }
    let mut heard = party.exchange(round)?;
    let mut parts: Vec<_> = plan
        .sizes
        .iter()
        .zip(&plan.tests)
        .map(|(sizes, tests)| {
            let len = if columns == 0 {
                tests.active.len() * sizes.bins
            } else {
                columns
            };
            vec![0; len]
        })
        .collect();
    for ((join, batch), mut tests, amounts, choice) in started {
        tests.finish(&mut heard, plan.steps[join].weight == Weight::Absent);
        if let Some(mut a) = amounts {
            a.finish(&mut heard);
            if columns == 0 {
                a.add_weights(&tests, &mut parts[join], batch, plan.sizes[join].bins);
            } else {
                a.add_sums(&tests, &mut parts[join], value(batch));
            }
        } else if let Some(c) = choice {
            parts[join] = tests.chosen_sums(&c, value(batch));
        } else {
            parts[join] = tests.results();
        }
    }
    if plan.needs_rows() {
        for (f, fact) in facts.iter().enumerate() {
            for (join, amounts) in &fact.own {
                // Keep the dealer's summand zero. First takes both its
                // parts, second takes the remaining part (the dealer's).
                let role = (party.id + 3 - plan.dealer(f, *join)) % 3;
                let bins = plan.sizes[*join].bins;
                let weights = &mut parts[*join][f * bins..(f + 1) * bins];
                for ((w, &a), &b) in weights.iter_mut().zip(&amounts.a).zip(&amounts.b) {
                    *w = match role {
                        1 => add(*w, add(a, b)),
                        2 => add(*w, b),
                        _ => *w,
                    };
                }
            }
        }
    }
    Ok(parts)
}

/// Reshare once after summing the weights over all register holders.
fn weigh(party: &mut Party, parts: Vec<u64>) -> Result<Field, MpcError> {
    let mut round = Round::default();
    let weights = party.start_reshare(parts, &mut round);
    Ok(finish_reshare(weights, &mut party.exchange(round)?))
}

/// This party's summand of an inner product of two shared vectors.
fn inner_product(x: (&[u64], &[u64]), y: &Field) -> u64 {
    x.0.par_chunks(CHUNK)
        .zip(x.1.par_chunks(CHUNK))
        .zip(y.a.par_chunks(CHUNK).zip(y.b.par_chunks(CHUNK)))
        .map(|((xa, xb), (ya, yb))| cross_sum(xa, xb, ya, yb))
        .reduce(|| 0, add)
}

/// For each group a summand of the sum of the values and, if the plan needs it, after those for each
/// group one of the sum of a 1 for each row.
fn sum_bins(plan: &Plan, weights: &Field, facts: &[Fact]) -> Vec<u64> {
    let bins = plan.sizes[0].bins;
    (0..plan.sums() * plan.query().groups)
        .map(|group| {
            let active = plan.tests[0].active;
            (0..active.len()).fold(0, |sum, i| {
                let fact = &facts[active.fact(i)];
                let range = i * bins..(i + 1) * bins;
                let values = fact.values.part(group * bins..(group + 1) * bins);
                add(
                    sum,
                    inner_product((&weights.a[range.clone()], &weights.b[range]), &values),
                )
            })
        })
        .collect()
}

pub(super) fn running_sums(part: &[u64]) -> Vec<u64> {
    let mut sum = 0;
    part.iter()
        .map(|&x| {
            sum = add(sum, x);
            sum
        })
        .collect()
}

pub(super) fn differences(part: &[u64]) -> Vec<u64> {
    let before = std::iter::once(&0).chain(part);
    part.iter().zip(before).map(|(&x, &b)| sub(x, b)).collect()
}

/// The same sums as [`sum_bins`].
fn sum_rows(
    party: &mut Party,
    plan: &Plan,
    weights: Vec<Vec<u64>>,
    facts: &[Fact],
) -> Result<Vec<u64>, MpcError> {
    let mut round = Round::default();
    let mut spread = vec![];
    for (join, bins) in weights.into_iter().enumerate() {
        let mut weights = bins.chunks(plan.sizes[join].bins);
        for fact in facts {
            spread.push(fact.maps[join].as_ref().map(|[first, last]| {
                let mut x = differences(weights.next().expect("tested table"));
                x.resize(plan.spread(join), 0);
                (party.start_reorder(&x, first, &mut round), last)
            }));
        }
    }
    let mut heard = party.exchange(round)?;
    let mut round = Round::default();
    let mut ordered = vec![];
    for maps in spread {
        ordered.push(maps.map(|(first, last)| {
            let sums = running_sums(&first.finish(&mut heard));
            party.start_reorder(&sums, last, &mut round)
        }));
    }
    let mut heard = party.exchange(round)?;
    let wide = plan.wide_rows();
    let mut rows: Vec<_> = facts
        .iter()
        .enumerate()
        .map(|(f, fact)| {
            let dealer = plan.block(f);
            let values = fact
                .values
                .a
                .chunks(wide)
                .zip(fact.values.b.chunks(wide))
                .map(|(a, b)| {
                    // P takes parts P and Q. Q takes its second part, the dealer's.
                    match (party.id + 3 - dealer) % 3 {
                        1 => a.iter().zip(b).map(|(&x, &y)| add(x, y)).collect(),
                        2 => b.to_vec(),
                        _ => vec![0; wide],
                    }
                })
                .collect();
            RowFactors {
                dealer,
                weights: vec![],
                values,
            }
        })
        .collect();
    for (i, last) in ordered.into_iter().enumerate() {
        let row = &mut rows[i % facts.len()];
        let weight = match last {
            Some(last) => last.finish(&mut heard),
            // No factors. P contributes one and the other summands are zero.
            None => vec![u64::from(party.id == (row.dealer + 1) % 3); wide],
        };
        row.weights.push(weight);
    }
    let products = party.multiply_rows(rows, !plan.sorts_groups())?;
    if !plan.sorts_groups() {
        return Ok(vec![products.iter().fold(0, |sum, p| add(sum, p[0][0]))]);
    }
    let mut round = Round::default();
    let mut markers = vec![];
    for (fact, columns) in facts.iter().zip(products) {
        let map = fact.markers.as_ref().expect("grouped rows");
        for column in columns {
            markers.push(party.start_reorder(&running_sums(&column), map, &mut round));
        }
    }
    let mut heard = party.exchange(round)?;
    let groups = plan.query.groups;
    let mut totals = vec![0; plan.sums() * groups];
    for (i, ends) in markers.into_iter().enumerate() {
        let start = i % plan.sums() * groups;
        for (total, sum) in totals[start..]
            .iter_mut()
            .zip(differences(&ends.finish(&mut heard)))
        {
            *total = add(*total, sum);
        }
    }
    Ok(totals)
}

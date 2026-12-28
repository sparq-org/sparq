//! The run of a plan at one computing party.
//!
//! The steps and their costs are in `research/mpc-three-party-engine.md`. When a query has several
//! joins or many groups, the weights have to reach single rows. For each join and fact holder:
//!
//! 1. A hidden reordering puts the used bins in the order of their keys.
//! 2. The parties subtract neighbours, and a second reordering puts each difference at the first
//!    row of its key, with zeros at the other rows. Running sums then give every row the weight of
//!    its key.
//! 3. A third reordering brings the rows in one order for all joins, or in the order of the groups.
//!    With groups, every group ends with a marker row whose weight is 0.
//! 4. For groups, running sums of `weight · value` are taken, a last reordering picks the marker
//!    rows, and differences of neighbours give the sum of each group.

use std::time::{Duration, Instant};

use rayon::prelude::*;

use super::holder::{pack, unpack, Commit, TableCommitment};
use super::math::{add, cross_sum, sub, Stream, CHUNK, MASK, P};
use super::net::Link;
use super::party::{finish_open, finish_reshare, thirds, Field, Party, Round, SplitMap, Traffic};
use super::plan::{Output, Plan};
use super::store;
use super::tables::Kind;
use crate::partial::MpcError;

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
struct Register {
    matches: Field,
    amounts: Option<(usize, Field)>,
}

/// The shares of one fact holder.
struct Fact {
    /// For each join, two XOR words per bin.
    rows: Vec<Field>,
    values: Field,
    /// For each join, the reorderings 1, 2 and maybe 3.
    maps: Vec<Vec<SplitMap>>,
    markers: Option<SplitMap>,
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
    let matches = match_keys(party, plan, registers, &facts)?;
    let parts = test_matches(party, plan, matches, &facts)?;
    let totals = if plan.sums_with_tests() {
        done("match", party);
        parts.into_iter().next().expect("one join")
    } else {
        let weights = weigh(party, parts)?;
        done("match", party);
        if plan.needs_rows() {
            sum_rows(party, plan, weights, &facts)?
        } else {
            sum_bins(plan, &weights[0], &facts)
        }
    };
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
    let mut tests = party.start_zero_tests(counts, Kind::Field, &mut round);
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

    fn reorder(&mut self, from: usize, len: usize) -> Result<SplitMap, MpcError> {
        let mut stages = [None, None, None];
        match self.id {
            0 => stages[0] = Some(self.after.permutation(from)),
            1 => {
                stages[0] = Some(self.own.permutation(from));
                stages[1] = Some(self.after.permutation(from));
            }
            _ => stages[1] = Some(self.own.permutation(from)),
        }
        if self.id != 1 {
            let last = unpack(&self.link.receive(len.div_ceil(2))?, len);
            if last.iter().any(|&l| l as usize >= from) {
                return Err(MpcError::Protocol(
                    "a holder sent a place outside its table".into(),
                ));
            }
            stages[2] = Some(last);
        }
        // Part 0 has the last stage, part 1 the first, part 2 the second.
        let of_part = |part: usize| pack(stages[(part + 2) % 3].as_ref().expect("known here"));
        let (own, after) = (of_part(self.id), of_part((self.id + 1) % 3));
        self.hash(&own, &after);
        Ok(SplitMap {
            stages,
            lens: [from, from, len],
        })
    }
}

type Inputs = (Vec<Vec<Register>>, Vec<Fact>, Vec<Vec<TableCommitment>>);

fn receive_inputs(
    party: &mut Party,
    plan: &Plan,
    holders: &mut [Link],
) -> Result<Inputs, MpcError> {
    let query = plan.query();
    let mut registers: Vec<Vec<Register>> = query.joins.iter().map(|_| vec![]).collect();
    let mut facts = vec![];
    let mut commitments = vec![];
    let digest = plan.digest();
    for (holder, link) in holders.iter_mut().enumerate() {
        let before = link.received_bytes();
        let head = link.receive(13)?;
        if head[..4] != digest || head[4] != holder as u64 {
            return Err(MpcError::Protocol(
                "a holder has another plan or the wrong number".into(),
            ));
        }
        let seed =
            |at: usize| Stream::new(head[at..at + 4].try_into().expect("four words"), &digest);
        let id = party.id;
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
        for (join, sizes) in plan.sizes.iter().enumerate() {
            let Some(&(_, step)) = sizes.steps.iter().find(|&&(h, _)| h == holder) else {
                continue;
            };
            begin(&mut from, Some(join));
            let len = store::length(sizes.bins, step);
            let matches = from.column(len, true)?;
            let amounts = if let Some(bits) = query.joins[join].bits(holder) {
                let packed = from.column(len.div_ceil(64 / bits), true)?;
                Some((
                    bits,
                    packed.map_parts(|words| {
                        (0..len).map(|i| store::unpack(words, i, bits)).collect()
                    }),
                ))
            } else {
                None
            };
            registers[join].push(Register { matches, amounts });
        }
        if query.fact_rows[holder] > 0 {
            begin(&mut from, Some(query.joins.len()));
            facts.push(receive_fact(plan, &mut from)?);
        }
        begin(&mut from, None);
        let list = link.receive(12 * mine.len())?;
        let list: Vec<TableCommitment> = list
            .chunks_exact(12)
            .map(|c| std::array::from_fn(|part| std::array::from_fn(|i| c[4 * part + i])))
            .collect();
        if !list
            .iter()
            .zip(&mine)
            .all(|(all, two)| all[id] == two[0] && all[(id + 1) % 3] == two[1])
        {
            return Err(MpcError::Protocol(
                "the shares of a holder do not match its commitments".into(),
            ));
        }
        commitments.push(list);
        party.input_bytes += link.received_bytes() - before;
    }
    let all: Vec<u64> = commitments
        .iter()
        .flat_map(|c| c.as_flattened().as_flattened())
        .copied()
        .collect();
    // The first messages that depend on the shares look random whatever the shares are, so the
    // comparison can go with them. Nothing is opened before it.
    party.compare_next(&all, "the holders gave the parties different commitments");
    Ok((registers, facts, commitments))
}

fn receive_fact(plan: &Plan, from: &mut Receiver) -> Result<Fact, MpcError> {
    let mut keys = vec![];
    for sizes in &plan.sizes {
        keys.push(from.column(2 * sizes.bins, true)?);
    }
    if !plan.needs_rows() {
        let values = from.column(
            plan.sums() * plan.query().groups * plan.sizes[0].bins,
            false,
        )?;
        return Ok(Fact {
            rows: keys,
            values,
            maps: vec![],
            markers: None,
        });
    }
    let (rows, wide) = (plan.rows, plan.wide_rows());
    let values = from.column(plan.sums() * wide, false)?;
    let mut maps = vec![];
    for (join, sizes) in plan.sizes.iter().enumerate() {
        let kept = sizes.bins.min(rows);
        let mut steps = vec![
            from.reorder(sizes.bins, kept)?,
            from.reorder(kept + rows, rows)?,
        ];
        if join > 0 || plan.sorts_groups() {
            steps.push(from.reorder(wide, wide)?);
        }
        maps.push(steps);
    }
    let markers = if plan.sorts_groups() {
        Some(from.reorder(wide, plan.query().groups)?)
    } else {
        None
    };
    Ok(Fact {
        rows: keys,
        values,
        maps,
        markers,
    })
}

/// One zero test per bin, either on a product or for a single amount store.
struct Matches {
    join: usize,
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
    let mut once = vec![];
    let mut matches = vec![];
    for (join, (sizes, registers)) in plan.sizes.iter().zip(registers).enumerate() {
        let mut factors = vec![];
        for (register, &(_, step)) in registers.into_iter().zip(&sizes.steps) {
            let evaluate = |table: &Field, mask| {
                let mut out = Vec::with_capacity(facts.len() * sizes.bins);
                for fact in facts {
                    let rows = &fact.rows[join];
                    out.extend(store::evaluate(
                        step,
                        (&rows.a, &rows.b),
                        (&table.a, &table.b),
                        mask,
                    ));
                }
                out
            };
            let tested = evaluate(&register.matches, MASK);
            if let Some((bits, amounts)) = register.amounts {
                let amounts = Some((bits, evaluate(&amounts, (1 << bits) - 1)));
                matches.push(Matches {
                    join,
                    tested,
                    amounts,
                });
            } else {
                factors.push(tested);
            }
        }
        if !factors.is_empty() {
            groups.push(factors);
            once.push(join);
        }
    }
    for (join, tested) in once.into_iter().zip(party.multiply_summands(groups)?) {
        matches.push(Matches {
            join,
            tested,
            amounts: None,
        });
    }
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
    let value = |column: usize, row: usize| {
        let bins = plan.sizes[0].bins;
        let v = &facts[row / bins].values;
        let i = column * bins + row % bins;
        (v.a[i], v.b[i])
    };
    let mut round = Round::default();
    let mut started = vec![];
    for m in matches {
        let tests = party.start_zero_tests(m.tested, Kind::Xor, &mut round);
        let amounts = m
            .amounts
            .map(|(bits, a)| party.start_amounts(&tests, a, bits, columns, value, &mut round));
        let choice = (columns > 0 && amounts.is_none())
            .then(|| party.start_choice(&tests, columns, value, &mut round));
        started.push((m.join, tests, amounts, choice));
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
        .map(|sizes| {
            let len = if columns == 0 {
                facts.len() * sizes.bins
            } else {
                columns
            };
            vec![0; len]
        })
        .collect();
    for (join, mut tests, amounts, choice) in started {
        tests.finish(&mut heard);
        if let Some(mut a) = amounts {
            a.finish(&mut heard);
            if columns == 0 {
                a.add_weights(&tests, &mut parts[join]);
            } else {
                a.add_sums(&tests, &mut parts[join], value);
            }
        } else if let Some(c) = choice {
            parts[join] = tests.chosen_sums(&c, value);
        } else {
            parts[join] = tests.results();
        }
    }
    Ok(parts)
}

/// Reshare once after summing the weights over all register holders.
fn weigh(party: &mut Party, parts: Vec<Vec<u64>>) -> Result<Vec<Field>, MpcError> {
    let mut round = Round::default();
    let weights: Vec<_> = parts
        .into_iter()
        .map(|p| party.start_reshare(p, &mut round))
        .collect();
    let mut heard = party.exchange(round)?;
    Ok(weights
        .into_iter()
        .map(|w| finish_reshare(w, &mut heard))
        .collect())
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
            facts.iter().enumerate().fold(0, |sum, (holder, fact)| {
                let range = holder * bins..(holder + 1) * bins;
                let values = fact.values.part(group * bins..(group + 1) * bins);
                add(
                    sum,
                    inner_product((&weights.a[range.clone()], &weights.b[range]), &values),
                )
            })
        })
        .collect()
}

fn running_sums(part: &[u64]) -> Vec<u64> {
    let mut sum = 0;
    part.iter()
        .map(|&x| {
            sum = add(sum, x);
            sum
        })
        .collect()
}

fn differences(part: &[u64]) -> Vec<u64> {
    let before = std::iter::once(&0).chain(part);
    part.iter().zip(before).map(|(&x, &b)| sub(x, b)).collect()
}

/// The same sums as [`sum_bins`].
fn sum_rows(
    party: &mut Party,
    plan: &Plan,
    weights: Vec<Field>,
    facts: &[Fact],
) -> Result<Vec<u64>, MpcError> {
    let mut columns = vec![];
    for (sizes, weights) in plan.sizes.iter().zip(&weights) {
        for holder in 0..facts.len() {
            columns.push(weights.part(holder * sizes.bins..(holder + 1) * sizes.bins));
        }
    }
    drop(weights);
    let maps = |step: usize, first: usize| -> Vec<&SplitMap> {
        (first..plan.sizes.len())
            .flat_map(|join| facts.iter().map(move |fact| &fact.maps[join][step]))
            .collect()
    };
    let mut columns = party.reorder(columns, &maps(0, 0))?;
    for column in &mut columns {
        *column = column.map_parts(differences);
        column.append(Field::zeros(plan.rows));
    }
    let mut columns = party.reorder(columns, &maps(1, 0))?;
    for column in &mut columns {
        *column = column.map_parts(running_sums);
        column.append(Field::zeros(plan.wide_rows() - plan.rows));
    }
    // Without groups, the order of the first join is the last order.
    let first = usize::from(!plan.sorts_groups());
    if first < plan.sizes.len() {
        let rest = columns.split_off(first * facts.len());
        columns.extend(party.reorder(rest, &maps(2, first))?);
    }

    let mut lists: Vec<Vec<Field>> = facts.iter().map(|_| vec![]).collect();
    for (i, column) in columns.into_iter().enumerate() {
        lists[i % facts.len()].push(column);
    }
    let weights = party.multiply_all(lists)?;
    if !plan.sorts_groups() {
        let total = weights.iter().zip(facts).fold(0, |sum, (weight, fact)| {
            add(sum, inner_product((&weight.a, &weight.b), &fact.values))
        });
        return Ok(vec![total]);
    }

    let (mut all_weights, mut values) = (Field::default(), Field::default());
    for (weight, fact) in weights.into_iter().zip(facts) {
        for _ in 0..plan.sums() {
            all_weights.append(weight.clone());
        }
        values.append(fact.values.clone());
    }
    let products = party.multiply(&all_weights, &values)?;
    let wide = plan.wide_rows();
    let sums = (0..facts.len() * plan.sums())
        .map(|i| {
            products
                .part(i * wide..(i + 1) * wide)
                .map_parts(running_sums)
        })
        .collect();
    let markers: Vec<&SplitMap> = facts
        .iter()
        .flat_map(|f| std::iter::repeat_n(f.markers.as_ref(), plan.sums()))
        .flatten()
        .collect();
    let groups = plan.query().groups;
    let mut totals = vec![0; plan.sums() * groups];
    for (i, ends) in party.reorder(sums, &markers)?.into_iter().enumerate() {
        // One of the two parts of a share is this party's summand.
        let start = i % plan.sums() * groups;
        for (total, sum) in totals[start..].iter_mut().zip(differences(&ends.a)) {
            *total = add(*total, sum);
        }
    }
    Ok(totals)
}

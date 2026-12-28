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
use super::math::{add, cross_sum, sub, Stream, CHUNK, P};
use super::net::Link;
use super::party::{thirds, Field, Party, SplitMap, Traffic};
use super::plan::{Output, Plan, Sizes, Weight};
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

/// The shares of one table of coefficients.
struct Register {
    roots: Field,
    amounts: Option<Field>,
}

/// The shares of one fact holder.
struct Fact {
    /// For each join, the low and the high powers of the keys.
    powers: Vec<(Field, Field)>,
    values: Field,
    /// For each join, the reorderings 1, 2 and maybe 3.
    maps: Vec<Vec<SplitMap>>,
    markers: Option<SplitMap>,
}

/// The result of a run at one party.
#[derive(Debug, Clone)]
pub struct Outcome {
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
    let weights = match_keys(party, plan, &registers, &facts)?;
    drop(registers);
    done("match", party);
    let totals = if plan.needs_rows() {
        sum_rows(party, plan, weights, &facts)?
    } else {
        sum_bins(party, plan, &weights[0], &facts)?
    };
    done("sum", party);
    let answer = match plan.query().output {
        Output::Total => {
            let groups = plan.query().groups;
            let shown = if plan.shows_groups() {
                let empty = party.is_zero(&totals.part(groups..2 * groups))?;
                party
                    .open_bits(&empty, groups)?
                    .into_iter()
                    .map(|empty| !empty)
                    .collect()
            } else {
                vec![true; groups]
            };
            let totals = party.open(&totals.part(0..groups))?;
            Answer::Totals(
                totals
                    .into_iter()
                    .zip(shown)
                    .map(|(t, s)| s.then_some(t))
                    .collect(),
            )
        }
        Output::Above(limit) => {
            let above = party.is_above(&totals, limit)?;
            Answer::Above(party.open_bits(&above, totals.len())?)
        }
    };
    done("open", party);
    Ok(Outcome {
        answer,
        commitments,
        phases,
    })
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

    fn column(&mut self, len: usize) -> Result<Field, MpcError> {
        let ranges = thirds(len);
        let mut out = Field::zeros(len);
        let explicit = ranges[(self.id + 1) % 3].len() + ranges[(self.id + 2) % 3].len();
        let message = self.link.receive(explicit)?;
        if message.iter().any(|&word| word >= P) {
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
                    a.copy_from_slice(&self.own.field(n));
                    b.copy_from_slice(&self.after.field(n));
                }
                1 => {
                    b.copy_from_slice(&self.after.field(n));
                    sent(a);
                }
                _ => {
                    a.copy_from_slice(&self.own.field(n));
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
            let Some(&(_, load)) = sizes.loads.iter().find(|&&(h, _)| h == holder) else {
                continue;
            };
            begin(&mut from, Some(join));
            let roots = from.column(sizes.bins * load)?;
            let amounts = match query.joins[join].weight {
                Weight::Once => None,
                Weight::Pairs { .. } => Some(from.column(sizes.bins * load)?),
            };
            registers[join].push(Register { roots, amounts });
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
    party.agree(&all, "the holders gave the parties different commitments")?;
    Ok((registers, facts, commitments))
}

fn receive_fact(plan: &Plan, from: &mut Receiver) -> Result<Fact, MpcError> {
    let mut powers = vec![];
    for sizes in &plan.sizes {
        let low = from.column(sizes.bins * (sizes.columns - 1))?;
        let high = from.column(sizes.bins * (sizes.rows - 1))?;
        powers.push((low, high));
    }
    if !plan.needs_rows() {
        let values = from.column(plan.sums() * plan.query().groups * plan.sizes[0].bins)?;
        return Ok(Fact {
            powers,
            values,
            maps: vec![],
            markers: None,
        });
    }
    let (rows, wide) = (plan.rows, plan.wide_rows());
    let values = from.column(plan.sums() * wide)?;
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
        powers,
        values,
        maps,
        markers,
    })
}

/// For each join, the weight of each bin of each fact holder.
fn match_keys(
    party: &mut Party,
    plan: &Plan,
    registers: &[Vec<Register>],
    facts: &[Fact],
) -> Result<Vec<Field>, MpcError> {
    // Every polynomial of every register holder at the key of every bin.
    let mut tasks = vec![];
    for (join, (sizes, registers)) in plan.sizes.iter().zip(registers).enumerate() {
        for (register, &(_, load)) in registers.iter().zip(&sizes.loads) {
            tasks.push((join, sizes, load, &register.roots, true));
            if let Some(amounts) = &register.amounts {
                tasks.push((join, sizes, load, amounts, false));
            }
        }
    }
    let mut summand = vec![];
    for &(join, sizes, load, coefficients, monic) in &tasks {
        for fact in facts {
            let low = &fact.powers[join].0;
            evaluate_rows(
                party.id,
                sizes,
                load,
                coefficients,
                monic,
                low,
                &mut summand,
            );
        }
    }
    let first = party.reshare(summand)?;
    let mut parts = vec![];
    let mut at = 0;
    for &(_, sizes, ..) in &tasks {
        let len = facts.len() * sizes.bins * sizes.rows;
        parts.push(first.part(at..at + len));
        at += len;
    }
    drop(first);
    let mut summand = vec![];
    for (&(join, sizes, ..), part) in tasks.iter().zip(&parts) {
        if sizes.rows > 1 {
            for (fact, start) in facts.iter().zip((0..).step_by(sizes.bins * sizes.rows)) {
                join_rows(sizes, part, start, &fact.powers[join].1, &mut summand);
            }
        }
    }
    if !summand.is_empty() {
        let second = party.reshare(summand)?;
        let mut at = 0;
        for (&(_, sizes, ..), part) in tasks.iter().zip(&mut parts) {
            if sizes.rows > 1 {
                let len = facts.len() * sizes.bins;
                *part = second.part(at..at + len);
                at += len;
            }
        }
    }

    // A fact key is in the register of one of several holders when the product is zero.
    let mut roots: Vec<Vec<Field>> = registers.iter().map(|_| vec![]).collect();
    let mut amounts: Vec<Vec<Field>> = registers.iter().map(|_| vec![]).collect();
    for ((join, .., is_roots), part) in tasks.into_iter().zip(parts) {
        let into = if is_roots { &mut roots } else { &mut amounts };
        into[join].push(part);
    }
    let once = |join: usize| plan.query().joins[join].weight == Weight::Once;
    let lists = (0..roots.len())
        .filter(|&j| once(j))
        .map(|j| std::mem::take(&mut roots[j]))
        .collect();
    let mut products = party.multiply_all(lists)?.into_iter();
    for (join, roots) in roots.iter_mut().enumerate() {
        if once(join) {
            roots.extend(products.next());
        }
    }

    let mut tested = Field::default();
    let counts: Vec<usize> = roots.iter().map(Vec::len).collect();
    roots.into_iter().flatten().for_each(|r| tested.append(r));
    let zero = party.is_zero(&tested)?;
    let matched = party.bits_as_numbers(&zero, tested.len())?;

    let mut weights = vec![];
    let mut sums = vec![];
    let mut at = 0;
    for (join, count) in counts.into_iter().enumerate() {
        let len = facts.len() * plan.sizes[join].bins;
        if once(join) {
            weights.push(matched.part(at..at + len));
        } else {
            let mut sum = vec![0; len];
            for (holder, amount) in amounts[join].iter().enumerate() {
                let start = at + holder * len;
                sum.par_iter_mut()
                    .with_min_len(CHUNK)
                    .enumerate()
                    .for_each(|(i, s)| {
                        let (m, a) = (start + i, i);
                        let one = |v: &Vec<u64>, i: usize| [v[i]];
                        *s = add(
                            *s,
                            cross_sum(
                                &one(&matched.a, m),
                                &one(&matched.b, m),
                                &one(&amount.a, a),
                                &one(&amount.b, a),
                            ),
                        );
                    });
            }
            sums.extend(sum);
            weights.push(Field::default());
        }
        at += count * len;
    }
    if !sums.is_empty() {
        let sums = party.reshare(sums)?;
        let mut at = 0;
        for (join, weight) in weights.iter_mut().enumerate() {
            if !once(join) {
                let len = facts.len() * plan.sizes[join].bins;
                *weight = sums.part(at..at + len);
                at += len;
            }
        }
    }
    Ok(weights)
}

/// For each bin, cuts the polynomial in rows of `columns` coefficients and appends this party's
/// summand of each row at the key. A monic polynomial has a leading 1 that is not shared.
fn evaluate_rows(
    id: usize,
    sizes: &Sizes,
    load: usize,
    coefficients: &Field,
    monic: bool,
    low: &Field,
    out: &mut Vec<u64>,
) {
    let (columns, rows) = (sizes.columns, sizes.rows);
    let powers = columns - 1;
    let start = out.len();
    out.resize(start + sizes.bins * rows, 0);
    out[start..]
        .par_chunks_mut(rows)
        .with_min_len(256)
        .enumerate()
        .for_each(|(bin, out)| {
            let xa = &low.a[bin * powers..][..powers];
            let xb = &low.b[bin * powers..][..powers];
            for (row, o) in out.iter_mut().enumerate() {
                let from = (row * columns).min(load);
                let to = (from + columns).min(load);
                if from < to {
                    let ca = &coefficients.a[bin * load + from..bin * load + to];
                    let cb = &coefficients.b[bin * load + from..bin * load + to];
                    let n = to - from - 1;
                    *o = add(ca[0], cross_sum(&ca[1..], &cb[1..], &xa[..n], &xb[..n]));
                }
                if monic && load / columns == row {
                    // The power `x^0` is 1, which is part 0 of its sharing.
                    let leading = match load % columns {
                        0 => u64::from(id == 0),
                        i => xa[i - 1],
                    };
                    *o = add(*o, leading);
                }
            }
        });
}

/// Appends this party's summand of the polynomial of each bin, from the values of its rows, which
/// start at `start`.
fn join_rows(sizes: &Sizes, rows: &Field, start: usize, high: &Field, out: &mut Vec<u64>) {
    let (n, powers) = (sizes.rows, sizes.rows - 1);
    out.par_extend(
        (0..sizes.bins)
            .into_par_iter()
            .with_min_len(256)
            .map(|bin| {
                let ya = &rows.a[start + bin * n..][..n];
                let yb = &rows.b[start + bin * n..][..n];
                let xa = &high.a[bin * powers..][..powers];
                let xb = &high.b[bin * powers..][..powers];
                add(ya[0], cross_sum(&ya[1..], &yb[1..], xa, xb))
            }),
    );
}

/// This party's summand of an inner product of two shared vectors.
fn inner_product(x: (&[u64], &[u64]), y: &Field) -> u64 {
    x.0.par_chunks(CHUNK)
        .zip(x.1.par_chunks(CHUNK))
        .zip(y.a.par_chunks(CHUNK).zip(y.b.par_chunks(CHUNK)))
        .map(|((xa, xb), (ya, yb))| cross_sum(xa, xb, ya, yb))
        .reduce(|| 0, add)
}

/// For each group the sum of the values and, if the plan needs it, after those for each group the
/// sum of a 1 for each row.
fn sum_bins(
    party: &mut Party,
    plan: &Plan,
    weights: &Field,
    facts: &[Fact],
) -> Result<Field, MpcError> {
    let bins = plan.sizes[0].bins;
    let totals = (0..plan.sums() * plan.query().groups)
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
        .collect();
    party.reshare(totals)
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
) -> Result<Field, MpcError> {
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
        return party.reshare(vec![total]);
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
    let mut totals = Field::zeros(plan.sums() * groups);
    for (i, ends) in party.reorder(sums, &markers)?.into_iter().enumerate() {
        let sums = ends.map_parts(differences);
        let start = i % plan.sums() * groups;
        let into = |out: &mut Vec<u64>, part: &[u64]| {
            out[start..]
                .iter_mut()
                .zip(part)
                .for_each(|(o, &p)| *o = add(*o, p));
        };
        into(&mut totals.a, &sums.a);
        into(&mut totals.b, &sums.b);
    }
    Ok(totals)
}

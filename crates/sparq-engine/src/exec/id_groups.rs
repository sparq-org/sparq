//! Grouping and aggregation over term IDs.
//!
//! The general path in `aggregation` collects each group's row numbers, evaluates the
//! aggregate's argument for every member and folds the resulting terms. When the argument is
//! a plain variable the ID already decides most of that: an ID names one term, so counting,
//! removing duplicates and choosing a member need no term at all, and a sum only needs its
//! numeric value. A single triple pattern is folded straight from its index range.
//!
//! Aggregates that a few bytes per group can hold are folded in row order, a block of a column
//! at a time. The others, and any that meets a member it cannot hold, get each group's member
//! IDs laid out together and fold one group after another, on several threads for large inputs.
//!
//! Groups are numbered in first-seen row order and members are folded in row order, so the
//! output rows (and the order-dependent results: SAMPLE, GROUP_CONCAT, floating sums, ties in
//! MIN and MAX) match the general path exactly. Any aggregate outside the supported set makes
//! the whole operator decline.
use super::*;

/// Rows folded per block. A block of one column fits in the L1 cache.
const BLOCK: usize = 2048;

/// A table of IDs read one column block at a time.
trait IdRows {
    fn len(&self) -> usize;
    fn read(&self, col: usize, start: usize, out: &mut [Id]);
}

impl IdRows for [Row] {
    fn len(&self) -> usize {
        self.len()
    }
    fn read(&self, col: usize, start: usize, out: &mut [Id]) {
        for (cell, row) in out.iter_mut().zip(&self[start..]) {
            *cell = row[col];
        }
    }
}

impl IdRows for [[Id; 3]] {
    fn len(&self) -> usize {
        self.len()
    }
    fn read(&self, col: usize, start: usize, out: &mut [Id]) {
        for (cell, row) in out.iter_mut().zip(&self[start..]) {
            *cell = row[col];
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fold<'q> {
    Rows,
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
    Sample,
    Concat(&'q str),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Plan<'q> {
    pub(super) fold: Fold<'q>,
    /// `None` when no solution binds the variable (or the fold reads no column).
    pub(super) col: Option<usize>,
    /// Skip repeated members. Counting distinct members has its own fold.
    pub(super) distinct: bool,
}

impl<'q> Plan<'q> {
    fn new(agg: &'q AggregateExpression, col: impl Fn(&Variable) -> Option<usize>) -> Option<Self> {
        let (name, expr, distinct) = match agg {
            AggregateExpression::CountSolutions { distinct: true } => return None,
            AggregateExpression::CountSolutions { distinct: false } => {
                return Some(Plan { fold: Fold::Rows, col: None, distinct: false })
            }
            AggregateExpression::FunctionCall { name, expr, distinct } => (name, expr, *distinct),
        };
        let Expression::Variable(v) = expr else { return None };
        let fold = match name {
            AggregateFunction::Count if distinct => {
                return Some(Plan { fold: Fold::CountDistinct, col: col(v), distinct: false })
            }
            AggregateFunction::Count => Fold::Count,
            AggregateFunction::Sum => Fold::Sum,
            AggregateFunction::Avg => Fold::Avg,
            AggregateFunction::Min | AggregateFunction::Max if budget::canonical_answers() => return None,
            AggregateFunction::Min => Fold::Min,
            AggregateFunction::Max => Fold::Max,
            AggregateFunction::Sample => Fold::Sample,
            AggregateFunction::GroupConcat { separator } => Fold::Concat(separator.as_deref().unwrap_or(" ")),
            _ => return None,
        };
        Some(Plan { fold, col: col(v), distinct })
    }
}

/// Numbers the groups in first-seen order.
enum Groups {
    One,
    /// Group number + 1 for each ID from `base`, zero while unseen.
    Dense { base: Id, slots: Vec<u32> },
    Single(FxHashMap<Id, u32>),
    Pair(FxHashMap<(Id, Id), u32>),
    Wide(FxHashMap<Key, u32>),
}

impl Groups {
    fn new<R: IdRows + ?Sized>(rows: &R, keys: &[usize], charge_scan: bool) -> Result<Self, String> {
        Ok(match keys {
            [] => Groups::One,
            [col] => {
                let (mut lo, mut hi) = (Id::MAX, 0);
                blocks(rows, &[Some(*col)], |_, cols| {
                    for &id in cols[0].iter() {
                        lo = lo.min(id);
                        hi = hi.max(id);
                    }
                    Ok(())
                })?;
                let span = (hi as usize + 1).saturating_sub(lo as usize);
                if span <= rows.len().saturating_mul(2).saturating_add(1024) {
                    if charge_scan {
                        budget::charge_scratch(span * size_of::<u32>());
                        budget::check(0)?;
                    }
                    Groups::Dense { base: lo, slots: vec![0; span] }
                } else {
                    Groups::Single(FxHashMap::default())
                }
            }
            [_, _] => Groups::Pair(FxHashMap::default()),
            _ => Groups::Wide(FxHashMap::default()),
        })
    }

    fn lookup_bytes(&self) -> usize {
        match self {
            Groups::One => 0,
            Groups::Dense { slots, .. } => std::mem::size_of_val(slots.as_slice()),
            Groups::Single(map) => map.len() * size_of::<(Id, u32)>(),
            Groups::Pair(map) => map.len() * size_of::<((Id, Id), u32)>(),
            Groups::Wide(map) => map.len() * size_of::<(Key, u32)>(),
        }
    }

    /// Writes each row's group number to `out`, and the row number of every new group's
    /// first member to `first`.
    fn assign(&mut self, start: usize, keys: &[Vec<Id>], out: &mut [u32], first: &mut Vec<u32>) {
        let mut fresh = |i: usize| {
            first.push((start + i) as u32);
            first.len() as u32 - 1
        };
        match self {
            Groups::One => {
                if start == 0 {
                    fresh(0);
                }
                out.fill(0);
            }
            Groups::Dense { base, slots } => {
                for (i, (g, id)) in out.iter_mut().zip(&keys[0]).enumerate() {
                    let slot = &mut slots[(id - *base) as usize];
                    if *slot == 0 {
                        *slot = fresh(i) + 1;
                    }
                    *g = *slot - 1;
                }
            }
            Groups::Single(map) => {
                for (i, (g, id)) in out.iter_mut().zip(&keys[0]).enumerate() {
                    *g = *map.entry(*id).or_insert_with(|| fresh(i));
                }
            }
            Groups::Pair(map) => {
                for (i, g) in out.iter_mut().enumerate() {
                    *g = *map.entry((keys[0][i], keys[1][i])).or_insert_with(|| fresh(i));
                }
            }
            Groups::Wide(map) => {
                for (i, g) in out.iter_mut().enumerate() {
                    let key: Key = keys.iter().map(|k| k[i]).collect();
                    *g = *map.entry(key).or_insert_with(|| fresh(i));
                }
            }
        }
    }
}

/// Calls `visit` with the start row and the requested columns of each block. A `None` column
/// is never bound.
fn blocks<R: IdRows + ?Sized>(
    rows: &R,
    cols: &[Option<usize>],
    mut visit: impl FnMut(usize, &[Vec<Id>]) -> Result<(), String>,
) -> Result<(), String> {
    let mut data = vec![vec![NO_ID; BLOCK.min(rows.len())]; cols.len()];
    for (n, start) in (0..rows.len()).step_by(BLOCK).enumerate() {
        if n.is_multiple_of(8) {
            budget::check(0)?;
        }
        let len = BLOCK.min(rows.len() - start);
        for (out, col) in data.iter_mut().zip(cols) {
            out.truncate(len);
            if let Some(col) = col {
                rows.read(*col, start, out);
            }
        }
        visit(start, &data)?;
    }
    Ok(())
}

/// An aggregate folded in row order. It holds a few bytes per group, which is all that
/// counting, choosing a member and adding small integers need.
pub(super) enum Acc {
    Count(Vec<u32>),
    /// The distinct members so far, as long as each group's IDs never decrease.
    Rising { last: Vec<Id>, count: Vec<u32> },
    Sum(Vec<i64>),
    Avg(Vec<i64>, Vec<u32>),
    /// The chosen member, `NO_ID` before the first.
    Pick(Vec<Id>),
}

impl Acc {
    /// `None` for an aggregate that has to see a group's members together.
    fn new(plan: &Plan) -> Option<Self> {
        Some(match plan.fold {
            Fold::Rows | Fold::Count => Acc::Count(Vec::new()),
            Fold::CountDistinct => Acc::Rising { last: Vec::new(), count: Vec::new() },
            Fold::Sum if !plan.distinct => Acc::Sum(Vec::new()),
            Fold::Avg if !plan.distinct => Acc::Avg(Vec::new(), Vec::new()),
            // Repeating a member never changes these.
            Fold::Min | Fold::Max | Fold::Sample => Acc::Pick(Vec::new()),
            Fold::Sum | Fold::Avg | Fold::Concat(_) => return None,
        })
    }

    fn bytes_per_group(&self) -> usize {
        match self {
            Acc::Count(_) => size_of::<u32>(),
            Acc::Rising { .. } => size_of::<Id>() + size_of::<u32>(),
            Acc::Sum(_) => size_of::<i64>(),
            Acc::Avg(..) => size_of::<i64>() + size_of::<u32>(),
            Acc::Pick(_) => size_of::<Id>(),
        }
    }

    fn grow(&mut self, groups: usize) {
        match self {
            Acc::Count(count) => count.resize(groups, 0),
            Acc::Rising { last, count } => {
                last.resize(groups, NO_ID);
                count.resize(groups, 0);
            }
            Acc::Sum(sum) => sum.resize(groups, 0),
            Acc::Avg(sum, count) => {
                sum.resize(groups, 0);
                count.resize(groups, 0);
            }
            Acc::Pick(best) => best.resize(groups, NO_ID),
        }
    }

    /// Folds one block of bound members. `false` if they need more than this holds, and the
    /// aggregate has to start again from each group's members.
    pub(super) fn fold(&mut self, fold: Fold, mut members: impl Iterator<Item = (usize, Id)>) -> bool {
        // Inline IDs are the small integers, in numeric order.
        let add = |sum: &mut i64, id: Id| {
            let next = dict::is_inline(id).then(|| sum.checked_add((id - dict::INLINE_BASE).into())).flatten();
            next.map(|next| *sum = next).is_some()
        };
        match self {
            Acc::Count(count) => {
                members.for_each(|(g, _)| count[g] += 1);
                true
            }
            Acc::Rising { last, count } => members.all(|(g, id)| {
                let old = std::mem::replace(&mut last[g], id);
                count[g] += u32::from(id != old);
                id >= old
            }),
            Acc::Sum(sum) => members.all(|(g, id)| add(&mut sum[g], id)),
            Acc::Avg(sum, count) => members.all(|(g, id)| {
                count[g] += 1;
                add(&mut sum[g], id)
            }),
            Acc::Pick(best) if fold == Fold::Sample => {
                members.for_each(|(g, id)| {
                    if best[g] == NO_ID {
                        best[g] = id;
                    }
                });
                true
            }
            Acc::Pick(best) => members.all(|(g, id)| {
                if best[g] == NO_ID || (id < best[g]) == (fold == Fold::Min) {
                    best[g] = id;
                }
                dict::is_inline(id)
            }),
        }
    }

    fn finish(&self, g: usize) -> Answer {
        Answer::New(Value::Num(match self {
            Acc::Count(count) | Acc::Rising { count, .. } => Num::Int(count[g].into()),
            Acc::Sum(sum) => Num::Int(sum[g]),
            Acc::Avg(sum, count) => return average(Num::Int(sum[g]), count[g]),
            Acc::Pick(best) => return Answer::Member(best[g]),
        }))
    }
}

/// An aggregate's result for one group.
pub(super) enum Answer {
    Member(Id),
    New(Value),
}

fn average(sum: Num, count: u32) -> Answer {
    Answer::New(match count {
        0 => Value::Num(Num::Int(0)),
        n => numeric_capacity::binop(sum, Num::Int(n.into()), ArithOp::Div).map_or(Value::Error, Value::Num),
    })
}

/// Looks at the deadline after a fair amount of text, however few terms hold it.
pub(super) struct Meter {
    pub(super) limits: budget::Limits,
    pub(super) read: usize,
}

impl Meter {
    fn read(&mut self, bytes: usize) -> Result<(), crate::BudgetExceeded> {
        self.read += bytes + 16;
        if self.read >= 1 << 18 {
            self.read = 0;
            if let Some(why) = self.limits.why(0) {
                return Err(why);
            }
        }
        Ok(())
    }
}

/// Reads terms by ID, borrowing them where possible.
pub(super) struct Terms<'a> {
    pub(super) graph: &'a Graph,
    pub(super) local: &'a LocalVocab<'a>,
}

/// A member of a MIN or MAX, read once however often it is compared.
struct Member<'a> {
    id: Id,
    key: MemberKey<'a>,
    /// The term and its exact number, once a comparison has needed them.
    value: Option<(Value, Option<Dec>)>,
}

enum MemberKey<'a> {
    Text(&'a str),
    Number(f64),
    Time(ExactTemporal<'a>),
    Other,
}

impl<'a> Terms<'a> {
    fn value(&self, id: Id, meter: &mut Meter) -> Result<Value, crate::BudgetExceeded> {
        let term = term_of(self.graph, self.local, id).expect("aggregate member id resolves");
        meter.read(match &term {
            Term::Literal(l) => l.value().len(),
            Term::NamedNode(n) => n.as_str().len(),
            Term::BlankNode(_) => 0,
            // Anything may be nested in a triple term.
            _ => 1 << 12,
        })?;
        #[cfg(test)]
        BUILT.set(BUILT.get() + 1);
        Ok(Value::Term(term))
    }

    fn number(&self, id: Id, meter: &mut Meter) -> Result<Option<Num>, crate::BudgetExceeded> {
        if dict::is_inline(id) {
            return Ok(Some(Num::Int((id - dict::INLINE_BASE).into())));
        }
        if is_local(id) {
            let Term::Literal(l) = self.local.term(id) else { return Ok(None) };
            meter.read(l.value().len())?;
            return Ok(numeric_capacity::operand(l));
        }
        Ok(match self.graph.dict().term_parts(id) {
            dict::TermParts::Lit { value, datatype, lang: None } => {
                meter.read(value.len())?;
                Num::of_parts(value, datatype)
            }
            _ => None,
        })
    }

    fn member(&self, id: Id) -> Member<'a> {
        let key = if is_local(id) {
            MemberKey::Other
        } else if let Some(number) = self.graph.numeric_value(id) {
            MemberKey::Number(number)
        } else if let Some(text) = self.graph.dict().plain_string_value(id) {
            MemberKey::Text(text)
        } else {
            temporal_of_id(self.graph, id).map_or(MemberKey::Other, MemberKey::Time)
        };
        Member { id, key, value: None }
    }

    /// The order MIN and MAX use on two members (see `minmax_values`).
    fn order(
        &self,
        a: &mut Member<'a>,
        b: &mut Member<'a>,
        meter: &mut Meter,
    ) -> Result<Ordering, crate::BudgetExceeded> {
        match (&a.key, &b.key) {
            (MemberKey::Text(x), MemberKey::Text(y)) => {
                meter.read(x.len().min(y.len()))?;
                return Ok(x.cmp(y));
            }
            // Unequal numbers can still round to one float.
            (MemberKey::Number(x), MemberKey::Number(y)) if x != y => return Ok(x.total_cmp(y)),
            (MemberKey::Time(x), MemberKey::Time(y)) => return Ok(ExactTemporal::compare_total(*x, *y)),
            _ => {}
        }
        for member in [&mut *a, &mut *b] {
            if member.value.is_none() {
                let value = self.value(member.id, meter)?;
                let exact = as_numeric(&value).and_then(Num::to_dec);
                member.value = Some((value, exact));
            }
        }
        let ((x, dx), (y, dy)) = a.value.as_ref().zip(b.value.as_ref()).expect("both were just set");
        Ok(minmax_order(x, *dx, y, *dy))
    }

    /// Returns false for a bound member without a string form.
    fn append(
        &self,
        id: Id,
        sep: &str,
        text: &mut Option<String>,
        meter: &mut Meter,
    ) -> Result<bool, crate::BudgetExceeded> {
        use std::fmt::Write;
        let before = text.as_ref().map_or(0, String::len);
        let mut push = |parts: std::fmt::Arguments| {
            let text = match text {
                Some(text) => {
                    text.push_str(sep);
                    text
                }
                None => text.insert(String::new()),
            };
            text.write_fmt(parts).expect("writing to a string");
        };
        let parts = if is_local(id) { None } else { Some(self.graph.dict().term_parts(id)) };
        match parts {
            _ if dict::is_inline(id) => push(format_args!("{}", id - dict::INLINE_BASE)),
            Some(dict::TermParts::Lit { value, .. }) => push(format_args!("{value}")),
            Some(dict::TermParts::Iri { prefix, suffix }) => push(format_args!("{prefix}{suffix}")),
            _ => {
                let Some(value) = string_form(&self.value(id, meter)?) else { return Ok(false) };
                push(format_args!("{value}"));
            }
        }
        meter.read(text.as_ref().map_or(0, String::len) - before)?;
        Ok(true)
    }
}

/// What a thread needs to fold one group after another.
pub(super) struct Work {
    pub(super) meter: Meter,
    pub(super) ids: Vec<Id>,
    pub(super) bits: Vec<u64>,
}

impl Work {
    /// Folds one group from its members, in row order.
    pub(super) fn group(&mut self, terms: &Terms, plan: &Plan, members: &[Id]) -> Result<Answer, crate::BudgetExceeded> {
        let Work { meter, ids, bits } = self;
        ids.clear();
        let mut members = members;
        if plan.fold == Fold::CountDistinct {
            ids.extend_from_slice(members);
            meter.read(members.len())?;
            return Ok(Answer::New(Value::Num(Num::Int(distinct_ids(ids, bits).into()))));
        }
        if plan.distinct {
            unique(members, ids);
            meter.read(members.len())?;
            members = ids;
        }
        let members = members.iter().copied().filter(|&id| id != NO_ID);
        Ok(match plan.fold {
            Fold::Rows | Fold::Count | Fold::CountDistinct | Fold::Sample => unreachable!("needs no terms"),
            Fold::Sum | Fold::Avg => {
                let (mut sum, mut count) = (Num::Int(0), 0);
                // Consecutive members often repeat one value.
                let mut last = (NO_ID, None);
                for id in members {
                    if last.0 != id {
                        last = (id, terms.number(id, meter)?);
                    }
                    let next = last.1.and_then(|n| numeric_capacity::binop(sum, n, ArithOp::Add));
                    let Some(next) = next else { return Ok(Answer::New(Value::Error)) };
                    sum = next;
                    count += 1;
                }
                // SUM trims its lexical form and AVG keeps the quotient's, as `eval_aggregate` does.
                match plan.fold {
                    Fold::Sum => Answer::New(num_canonical_term(sum)),
                    _ => average(sum, count),
                }
            }
            Fold::Min | Fold::Max => {
                let mut best: Option<Member> = None;
                for id in members {
                    let mut next = terms.member(id);
                    if let Some(best) = &mut best {
                        // MIN keeps the first of equal members and MAX the last.
                        if best.id == id
                            || (terms.order(&mut next, best, meter)? == Ordering::Less) != (plan.fold == Fold::Min)
                        {
                            continue;
                        }
                    }
                    best = Some(next);
                }
                Answer::Member(best.map_or(NO_ID, |best| best.id))
            }
            Fold::Concat(sep) => {
                let mut text = None;
                for id in members {
                    if !terms.append(id, sep, &mut text, meter)? {
                        return Ok(Answer::New(Value::Error));
                    }
                }
                Answer::New(Value::Term(Term::Literal(Literal::new_simple_literal(text.unwrap_or_default()))))
            }
        })
    }
}

/// Copies the first of each distinct member to `out`.
fn unique(members: &[Id], out: &mut Vec<Id>) {
    if members.len() <= 16 {
        for &id in members {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    } else {
        let mut seen = FxHashSet::default();
        out.extend(members.iter().filter(|&&id| seen.insert(id)));
    }
}

/// A column's cells laid out group by group, and where each group's cells end.
fn members<R: IdRows + ?Sized>(
    rows: &R,
    col: Option<usize>,
    groups: &[u32],
    total: usize,
) -> Result<(Vec<Id>, Vec<u32>), String> {
    let mut ends = vec![0u32; total];
    let Some(col) = col else { return Ok((Vec::new(), ends)) };
    for &g in groups {
        ends[g as usize] += 1;
    }
    let mut end = 0;
    for slot in &mut ends {
        // The start of the group for now. Filling moves it to the end.
        end += std::mem::replace(slot, end);
    }
    let mut members = vec![NO_ID; rows.len()];
    blocks(rows, &[Some(col)], |start, cols| {
        for (&g, &id) in groups[start..].iter().zip(&cols[0]) {
            let slot = &mut ends[g as usize];
            members[*slot as usize] = id;
            *slot += 1;
        }
        Ok(())
    })?;
    Ok((members, ends))
}

/// The number of distinct bound IDs, reordering `ids`. `bits` is scratch space, all zero
/// between calls.
pub(super) fn distinct_ids(ids: &mut [Id], bits: &mut Vec<u64>) -> u32 {
    let bound = ids.iter().filter(|&&id| id != NO_ID);
    if ids.len() > 64 {
        let (Some(&lo), Some(&hi)) = (bound.clone().min(), bound.clone().max()) else { return 0 };
        let words = (hi - lo) as usize / 64 + 1;
        // Marking costs a write per member and a read per word, less than sorting.
        if words <= ids.len() * 2 {
            if bits.len() < words {
                bits.resize(words, 0);
            }
            for &id in bound {
                bits[(id - lo) as usize / 64] |= 1 << ((id - lo) % 64);
            }
            return bits[..words].iter_mut().map(|word| std::mem::take(word).count_ones()).sum();
        }
    }
    ids.sort_unstable();
    let mut last = NO_ID;
    let mut n = 0;
    for &id in ids.iter() {
        n += u32::from(id != last);
        last = id;
    }
    n
}

/// Evaluates an aggregate for every group and finds or makes the ID of each result. At most
/// one batch of new terms is held next to the vocabulary.
fn resolve(
    graph: &Graph,
    local: &mut LocalVocab,
    groups: usize,
    parallel: bool,
    answer: impl Fn(&mut Work, &LocalVocab, usize) -> Result<Answer, crate::BudgetExceeded> + Sync,
) -> Result<Vec<Id>, String> {
    let limits = budget::snapshot();
    let work = || Work { meter: Meter { limits, read: 0 }, ids: Vec::new(), bits: Vec::new() };
    let mut ids = Vec::with_capacity(groups);
    #[cfg(feature = "parallel")]
    if parallel {
        use rayon::prelude::*;
        for start in (0..groups).step_by(PAR_THRESHOLD) {
            let vocab: &LocalVocab = local;
            let batch: Vec<Result<Id, Term>> = (start..groups.min(start + PAR_THRESHOLD))
                .into_par_iter()
                .map_init(work, |work, g| {
                    Ok(match answer(work, vocab, g)? {
                        Answer::Member(id) => Ok(id),
                        Answer::New(value) => value_to_id_readonly(graph, vocab, &value),
                    })
                })
                .collect::<Result<_, _>>()
                .map_err(budget::worker_error)?;
            ids.extend(batch.into_iter().map(|id| id.unwrap_or_else(|term| local.intern(term))));
        }
        return Ok(ids);
    }
    let _ = parallel;
    let mut work = work();
    for g in 0..groups {
        ids.push(match answer(&mut work, local, g).map_err(budget::worker_error)? {
            Answer::Member(id) => id,
            Answer::New(value) => value_to_id(graph, local, &value),
        });
    }
    Ok(ids)
}

fn fold_rows<R: IdRows + ?Sized>(
    graph: &Graph,
    local: &mut LocalVocab,
    rows: &R,
    keys: &[Option<usize>],
    plans: &[Plan],
    charge_scan: bool,
) -> Result<Vec<Row>, String> {
    // A key variable that is never bound gives every row the same (unbound) key.
    let bound_keys: Vec<usize> = keys.iter().flatten().copied().collect();
    let mut groups = Groups::new(rows, &bound_keys, charge_scan)?;
    // An aggregate repeated in HAVING or ORDER BY is folded once.
    let mut folds: Vec<Plan> = Vec::new();
    let slots: Vec<usize> = plans
        .iter()
        .map(|plan| {
            folds.iter().position(|p| p == plan).unwrap_or_else(|| {
                folds.push(*plan);
                folds.len() - 1
            })
        })
        .collect();
    let mut accs: Vec<Option<Acc>> = folds.iter().map(Acc::new).collect();
    let mut first: Vec<u32> = Vec::new();
    // Laying out a group's members takes every row's group number.
    let keep = folds.iter().any(|p| p.col.is_some() && !matches!(p.fold, Fold::Count | Fold::Sample));
    let number_count = if keep { rows.len() } else { 0 };
    let number_bytes = number_count * size_of::<u32>();
    let capacity = if charge_scan { budget::cap_alloc(number_count) } else { number_count };
    let mut numbers: Vec<u32> = Vec::with_capacity(capacity);

    let mut cols: Vec<Option<usize>> = bound_keys.iter().map(|&c| Some(c)).collect();
    cols.extend(folds.iter().zip(&accs).map(|(p, acc)| acc.as_ref().and(p.col)));
    let width = keys.len() + plans.len();
    let charge = |groups: &Groups, count: usize, accs: &[Option<Acc>]| {
        // Each group holds its first row number and one state per distinct
        // fold. The lookup and any member numbers live alongside.
        let state = size_of::<u32>() + accs.iter().flatten().map(Acc::bytes_per_group).sum::<usize>();
        budget::charge_scratch(number_bytes + groups.lookup_bytes() + count * state);
        budget::check_with_width(count, width)
    };
    let mut block = vec![0; BLOCK];
    blocks(rows, &cols, |start, cols| {
        let (keys, args) = cols.split_at(bound_keys.len());
        let len = BLOCK.min(rows.len() - start);
        let block = &mut block[..len];
        groups.assign(start, keys, block, &mut first);
        if charge_scan {
            charge(&groups, first.len(), &accs)?;
        }
        if keep {
            numbers.extend_from_slice(block);
        }
        for ((plan, slot), arg) in folds.iter().zip(&mut accs).zip(args) {
            let Some(acc) = slot else { continue };
            acc.grow(first.len());
            if let (Fold::Rows, Acc::Count(count)) = (plan.fold, &mut *acc) {
                block.iter().for_each(|&g| count[g as usize] += 1);
                continue;
            }
            let members = block.iter().zip(arg).filter(|(_, &id)| id != NO_ID);
            if !acc.fold(plan.fold, members.map(|(&g, &id)| (g as usize, id))) {
                *slot = None;
            }
        }
        Ok(())
    })?;

    // Without GROUP BY an empty input still forms one group.
    if keys.is_empty() && first.is_empty() {
        first.push(0);
        if charge_scan {
            charge(&groups, 1, &accs)?;
        }
        accs.iter_mut().flatten().for_each(|acc| acc.grow(1));
    }
    drop(groups);
    #[cfg(feature = "parallel")]
    let parallel = rows.len() >= PAR_THRESHOLD && first.len() > 1;
    #[cfg(not(feature = "parallel"))]
    let parallel = false;
    let mut results: Vec<Vec<Id>> = Vec::with_capacity(folds.len());
    for (plan, acc) in folds.iter().zip(&mut accs) {
        results.push(match acc.take() {
            Some(acc) => {
                // Only a quotient takes longer to resolve than to hand to another thread.
                let parallel = parallel && matches!(acc, Acc::Avg(..)) && first.len() >= BLOCK;
                resolve(graph, local, first.len(), parallel, |_, _, g| Ok(acc.finish(g)))?
            }
            None => {
                if charge_scan {
                    // The column is laid out alongside its group numbers,
                    // with a start row and an end offset for each group.
                    let cells = if plan.col.is_some() { rows.len() } else { 0 };
                    budget::check_with_width(cells, 1)?;
                    let offsets = first.len() * 2 * size_of::<u32>();
                    budget::charge_scratch(number_bytes + cells * size_of::<Id>() + offsets);
                    budget::check(0)?;
                }
                let (members, ends) = members(rows, plan.col, &numbers, first.len())?;
                resolve(graph, local, first.len(), parallel, |work, local, g| {
                    let start = g.checked_sub(1).map_or(0, |before| ends[before]);
                    work.group(&Terms { graph, local }, plan, &members[start as usize..ends[g] as usize])
                })?
            }
        });
    }
    drop(numbers);

    let mut out = Vec::with_capacity(first.len());
    let mut key = [NO_ID];
    for (g, &row_number) in first.iter().enumerate() {
        let mut row = Row::with_capacity(keys.len() + slots.len());
        for col in keys {
            key[0] = NO_ID;
            if let Some(col) = col {
                rows.read(*col, row_number as usize, &mut key);
            }
            row.push(key[0]);
        }
        row.extend(slots.iter().map(|&slot| results[slot][g]));
        out.push(row);
    }
    Ok(out)
}

/// Whether IDs alone may decide this evaluation. The strict capacity limits inspect every
/// member's value.
fn allowed(local: &LocalVocab, rows: usize) -> bool {
    local.correlation.is_empty() && !budget::evaluation_capacity_active() && u32::try_from(rows).is_ok()
}

fn plans<'q>(
    aggregates: &'q [(Variable, AggregateExpression)],
    col: impl Fn(&Variable) -> Option<usize>,
) -> Option<Vec<Plan<'q>>> {
    aggregates.iter().map(|(_, agg)| Plan::new(agg, &col)).collect()
}

/// Folds an evaluated table. `None` leaves it to the general path.
pub(super) fn try_group_rows(
    graph: &Graph,
    local: &mut LocalVocab,
    b: &Bindings,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Option<Vec<Row>>, String> {
    if !allowed(local, b.rows.len()) {
        return Ok(None);
    }
    let Some(plans) = plans(aggregates, |v| b.col(v)) else { return Ok(None) };
    let keys: Vec<Option<usize>> = group_vars.iter().map(|v| b.col(v)).collect();
    fold_rows(graph, local, b.rows.as_slice(), &keys, &plans, false).map(Some)
}

/// Folds a single triple pattern from its index range, in the order the pattern's solutions
/// would have been listed. `None` leaves it to the general path.
pub(super) fn try_group_scan(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Option<Bindings>, String> {
    let GraphPattern::Bgp { patterns } = inner else { return Ok(None) };
    let [tp] = patterns.as_slice() else { return Ok(None) };
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(None);
    }
    if local.substitute_exists_domains
        || trace::enabled()
        || view::default_is_empty()
        || has_quoted_triple_term(tp)
        || !allowed(local, 0)
    {
        return Ok(None);
    }
    let (pattern, vars, unsatisfiable) = prepare_pattern(graph, tp)?;
    if unsatisfiable || !distinct_pattern_vars(&vars) {
        return Ok(None);
    }
    let position = |v: &Variable| vars.iter().position(|p| p.as_ref() == Some(v));
    if plans(aggregates, position).is_none() {
        return Ok(None);
    }
    let scan = graph.store().scan(&pattern);
    if !allowed(local, scan.rows.len()) {
        return Ok(None);
    }
    let order = scan.perm.order();
    let col = |v: &Variable| position(v).and_then(|p| order.iter().position(|&c| c == p));
    let plans = plans(aggregates, col).expect("the same aggregates");
    if budget::working_set_limited() && plans.iter().any(|p| matches!(p.fold, Fold::Concat(_))) {
        return Ok(None);
    }
    let keys: Vec<Option<usize>> = group_vars.iter().map(col).collect();
    if budget::keep_ordinary_plan() {
        return Ok(None);
    }
    let rows = fold_rows(graph, local, scan.rows.as_ref(), &keys, &plans, budget::replanned())?;
    budget::check_with_width(rows.len(), keys.len() + plans.len())?;
    let vars = group_vars.iter().chain(aggregates.iter().map(|(v, _)| v)).cloned().collect();
    Ok(Some(Bindings::unsorted(vars, rows)))
}

#[cfg(test)]
thread_local! {
    /// The terms built on this thread.
    pub(super) static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[test]
fn dense_group_table_checks_its_size_before_allocation() {
    let rows = [[1, 1, 1], [8, 2, 2]];
    let budget = crate::QueryBudget { max_bytes: Some(31), ..Default::default() };
    budget::with_query_budget(&budget, Default::default(), true, || {
        if !budget::keep_ordinary_plan() {
            let result = Groups::new(&rows[..], &[0], true);
            assert!(matches!(result, Err(e) if e.contains("max-bytes")));
        }
    });
}

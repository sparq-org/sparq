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
//! Expressions share a layout of row numbers so each argument can be evaluated as it is folded.
//!
//! Groups are numbered in first-seen row order and members are folded in row order, so the
//! output rows (and the order-dependent results: SAMPLE, GROUP_CONCAT, floating sums, ties in
//! MIN and MAX) match the general path exactly. Any aggregate outside the supported set makes
//! the whole operator decline.
use super::borrowed::Computed;
use super::computed::BLOCK;
use super::*;

/// A table of IDs read one column block at a time.
trait IdRows {
    fn len(&self) -> usize;
    fn read(&self, col: usize, start: usize, out: &mut [Id]);
}

/// All computed arguments share the same column of row numbers.
struct Numbers(usize);

impl IdRows for Numbers {
    fn len(&self) -> usize {
        self.0
    }

    fn read(&self, _: usize, start: usize, out: &mut [Id]) {
        out.iter_mut()
            .zip(start as Id..)
            .for_each(|(cell, n)| *cell = n);
    }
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
    /// Only materialized rows can supply a computed argument.
    pub(super) arg: Option<&'q Expression>,
    /// Counting distinct IDs has its own fold. Expressions use the general value key.
    pub(super) distinct: bool,
}

impl<'q> Plan<'q> {
    fn new(agg: &'q AggregateExpression, col: impl Fn(&Variable) -> Option<usize>) -> Option<Self> {
        let (name, expr, distinct) = match agg {
            AggregateExpression::CountSolutions { distinct: true } => return None,
            AggregateExpression::CountSolutions { distinct: false } => {
                return Some(Plan {
                    fold: Fold::Rows,
                    col: None,
                    arg: None,
                    distinct: false,
                })
            }
            AggregateExpression::FunctionCall { name, expr, distinct } => (name, expr, *distinct),
        };
        let (col, arg) = match expr {
            Expression::Variable(v) => (col(v), None),
            e if computed::aggregate_argument(e) => (None, Some(e)),
            _ => return None,
        };
        let fold = match name {
            AggregateFunction::Count if distinct && arg.is_none() => {
                return Some(Plan {
                    fold: Fold::CountDistinct,
                    col,
                    arg,
                    distinct: false,
                })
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
        Some(Plan {
            fold,
            col,
            arg,
            distinct,
        })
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
    fn new<R: IdRows + ?Sized>(
        rows: &R,
        keys: &[usize],
        charge_layout: bool,
    ) -> Result<Self, String> {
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
                    if charge_layout {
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
    for start in (0..rows.len()).step_by(BLOCK) {
        budget::check(0)?;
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
    /// The least or greatest computed integer.
    Best(Vec<Option<i64>>),
}

impl Acc {
    /// `None` for an aggregate that has to see a group's members together.
    fn new(plan: &Plan) -> Option<Self> {
        if plan.arg.is_some() {
            return None;
        }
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

    /// For an argument that [`integers`] computes.
    fn computed(plan: &Plan) -> Option<Self> {
        if matches!(plan.fold, Fold::Min | Fold::Max) {
            return Some(Acc::Best(Vec::new()));
        }
        if plan.distinct || plan.fold == Fold::Sample {
            return None;
        }
        Acc::new(&Plan { arg: None, ..*plan })
    }

    fn bytes_per_group(&self) -> usize {
        match self {
            Acc::Count(_) => size_of::<u32>(),
            Acc::Rising { .. } => size_of::<Id>() + size_of::<u32>(),
            Acc::Sum(_) => size_of::<i64>(),
            Acc::Avg(..) => size_of::<i64>() + size_of::<u32>(),
            Acc::Pick(_) => size_of::<Id>(),
            Acc::Best(_) => size_of::<Option<i64>>(),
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
            Acc::Best(best) => best.resize(groups, None),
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
            Acc::Best(_) => false,
            Acc::Pick(best) => members.all(|(g, id)| {
                if best[g] == NO_ID || (id < best[g]) == (fold == Fold::Min) {
                    best[g] = id;
                }
                dict::is_inline(id)
            }),
        }
    }

    /// Folds one computed member. `false` as for [`Acc::fold`].
    fn add(&mut self, fold: Fold, g: usize, n: i64) -> bool {
        let sum = match self {
            Acc::Count(count) => {
                count[g] += 1;
                return true;
            }
            Acc::Best(best) => {
                let better = |old: i64| if fold == Fold::Min { old.min(n) } else { old.max(n) };
                best[g] = Some(best[g].map_or(n, better));
                return true;
            }
            Acc::Sum(sum) => &mut sum[g],
            Acc::Avg(sum, count) => {
                count[g] += 1;
                &mut sum[g]
            }
            Acc::Rising { .. } | Acc::Pick(_) => return false,
        };
        let next = sum.checked_add(n);
        next.map(|next| *sum = next).is_some()
    }

    fn finish(&self, g: usize) -> Answer {
        Answer::New(Value::Num(match self {
            Acc::Count(count) | Acc::Rising { count, .. } => Num::Int(count[g].into()),
            Acc::Sum(sum) => Num::Int(sum[g]),
            Acc::Avg(sum, count) => return average(Num::Int(sum[g]), count[g]),
            Acc::Pick(best) => return Answer::Member(best[g]),
            Acc::Best(best) => match best[g] {
                Some(n) => Num::Int(n),
                None => return Answer::Member(NO_ID),
            },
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
    /// The term, its length and its exact number, once a comparison has needed them.
    value: Option<(Value, usize, Option<Dec>)>,
}

enum MemberKey<'a> {
    Text(&'a str),
    Iri(order_keys::Text<'a>),
    Number(f64),
    Time(ExactTemporal<'a>),
    Other(TermClass),
}

impl MemberKey<'_> {
    fn class(&self) -> TermClass {
        match self {
            Self::Other(class) => *class,
            Self::Iri(_) => TermClass::Iri,
            _ => TermClass::Literal,
        }
    }
}

/// The bytes a comparison of a term may look at.
fn text_len(term: &Term) -> usize {
    match term {
        Term::Literal(l) => l.value().len() + l.language().map_or(0, str::len) + l.datatype().as_str().len(),
        Term::NamedNode(n) => n.as_str().len(),
        Term::BlankNode(b) => b.as_str().len(),
        Term::Triple(t) => {
            let subject = match &t.subject {
                NamedOrBlankNode::NamedNode(n) => n.as_str().len(),
                NamedOrBlankNode::BlankNode(b) => b.as_str().len(),
            };
            subject + t.predicate.as_str().len() + text_len(&t.object)
        }
    }
}

impl<'a> Terms<'a> {
    /// A member's term and its length.
    fn value(&self, id: Id, meter: &mut Meter) -> Result<(Value, usize), crate::BudgetExceeded> {
        let term = term_of(self.graph, self.local, id).expect("aggregate member id resolves");
        let len = text_len(&term);
        meter.read(len)?;
        #[cfg(test)]
        BUILT.set(BUILT.get() + 1);
        Ok((Value::Term(term), len))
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

    // Keep the borrowed member in the fold so that each step need not copy a whole value.
    #[inline(always)]
    fn member(&self, id: Id) -> Member<'a> {
        let key = if is_local(id) {
            match self.local.term(id) {
                Term::NamedNode(iri) => MemberKey::Iri([iri.as_str().as_bytes(), &[]]),
                Term::BlankNode(_) => MemberKey::Other(TermClass::Blank),
                Term::Literal(_) => MemberKey::Other(TermClass::Literal),
                Term::Triple(_) => MemberKey::Other(TermClass::Triple),
            }
        } else if let Some(number) = self.graph.numeric_value(id) {
            MemberKey::Number(number)
        } else {
            match self.graph.dict().term_parts(id) {
                dict::TermParts::Iri { prefix, suffix } => {
                    MemberKey::Iri([prefix.as_bytes(), suffix.as_bytes()])
                }
                dict::TermParts::Lit {
                    value,
                    datatype,
                    lang: None,
                } if datatype == xsd::STRING.as_str() => MemberKey::Text(value),
                dict::TermParts::Lit { .. } => temporal_of_id(self.graph, id)
                    .map_or(MemberKey::Other(TermClass::Literal), MemberKey::Time),
                dict::TermParts::Blank(_) => MemberKey::Other(TermClass::Blank),
                dict::TermParts::Triple(_) => MemberKey::Other(TermClass::Triple),
            }
        };
        Member { id, key, value: None }
    }

    /// The order MIN and MAX use on two members (see `minmax_values`).
    #[inline(always)]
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
            (MemberKey::Iri(x), MemberKey::Iri(y)) => {
                meter.read((x[0].len() + x[1].len()).min(y[0].len() + y[1].len()))?;
                return Ok(order_keys::cmp_joined(*x, *y));
            }
            // A mixed group need not reconstruct either IRI to decide a cross-class comparison.
            (MemberKey::Iri(_), _) | (_, MemberKey::Iri(_)) => {
                return Ok(a.key.class().cmp(&b.key.class()))
            }
            // Unequal numbers can still round to one float.
            (MemberKey::Number(x), MemberKey::Number(y)) if x != y => return Ok(x.total_cmp(y)),
            (MemberKey::Time(x), MemberKey::Time(y)) => {
                meter.read(x.timeline.fraction().len().min(y.timeline.fraction().len()))?;
                return Ok(ExactTemporal::compare_total(*x, *y));
            }
            _ => {}
        }
        for member in [&mut *a, &mut *b] {
            if member.value.is_none() {
                let (value, len) = self.value(member.id, meter)?;
                let exact = as_numeric(&value).and_then(Num::to_dec);
                member.value = Some((value, len, exact));
            }
        }
        let ((x, len_x, dx), (y, len_y, dy)) = a.value.as_ref().zip(b.value.as_ref()).expect("both were just set");
        // Tied numbers are read again in full, so the shorter text is not a bound.
        meter.read(len_x + len_y)?;
        Ok(minmax_order(x, *dx, y, *dy))
    }

    /// Read both a stored column and the row numbers shared with computed arguments as IDs.
    /// A repeated ID or a comparison across classes may read no text, so poll by row too.
    fn extreme(
        &self,
        plan: &Plan,
        members: impl Iterator<Item = Id>,
        meter: &mut Meter,
        scratch: Option<usize>,
    ) -> Result<Answer, crate::BudgetExceeded> {
        let mut seen = FxHashSet::default();
        let mut best: Option<Member> = None;
        for (n, id) in members.enumerate() {
            if n > 0 && n % BLOCK == 0 {
                if let Some(why) = meter.limits.why(0) {
                    return Err(why);
                }
            }
            if id == NO_ID || best.as_ref().is_some_and(|b| b.id == id) {
                continue;
            }
            if plan.distinct {
                if !seen.insert(id) {
                    continue;
                }
                if let Some(bytes) = scratch {
                    if !budget::scratch_fits(bytes + seen.capacity() * size_of::<Id>()) {
                        return Err(crate::BudgetExceeded::Bytes);
                    }
                }
            }
            let mut next = self.member(id);
            if let Some(best) = &mut best {
                // MIN keeps the first of equal members and MAX the last.
                if (self.order(&mut next, best, meter)? == Ordering::Less)
                    != (plan.fold == Fold::Min)
                {
                    continue;
                }
            }
            best = Some(next);
        }
        Ok(Answer::Member(best.map_or(NO_ID, |best| best.id)))
    }

    /// Returns false for a bound member without a string form. A member that would take the text
    /// beyond the bound on computed strings is refused.
    fn append(
        &self,
        id: Id,
        sep: &str,
        text: &mut Option<String>,
        meter: &mut Meter,
    ) -> Result<bool, crate::BudgetExceeded> {
        use std::fmt::Write;
        let before = text.as_ref().map_or(0, String::len);
        let mut push = |len: usize, parts: std::fmt::Arguments| {
            let grown = text.as_ref().map_or(0, |text| text.len() + sep.len()).saturating_add(len);
            if !self.local.strings.fits(grown) {
                return Err(crate::BudgetExceeded::Bytes);
            }
            let text = match text {
                Some(text) => {
                    text.push_str(sep);
                    text
                }
                None => text.insert(String::new()),
            };
            text.write_fmt(parts).expect("writing to a string");
            Ok(())
        };
        let parts = if is_local(id) { None } else { Some(self.graph.dict().term_parts(id)) };
        match parts {
            _ if dict::is_inline(id) => {
                let n = id - dict::INLINE_BASE;
                push(n.checked_ilog10().unwrap_or(0) as usize + 1, format_args!("{n}"))?
            }
            Some(dict::TermParts::Lit { value, .. }) => push(value.len(), format_args!("{value}"))?,
            Some(dict::TermParts::Iri { prefix, suffix }) => {
                push(prefix.len() + suffix.len(), format_args!("{prefix}{suffix}"))?
            }
            _ => {
                let Some(value) = string_form(&self.value(id, meter)?.0) else { return Ok(false) };
                push(value.len(), format_args!("{value}"))?;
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
        meter.read(members.len())?;
        if matches!(plan.fold, Fold::Min | Fold::Max) {
            return terms.extreme(plan, members.iter().copied(), meter, None);
        }
        let mut members = members;
        if plan.fold == Fold::CountDistinct {
            ids.extend_from_slice(members);
            return Ok(Answer::New(Value::Num(Num::Int(distinct_ids(ids, bits).into()))));
        }
        if plan.distinct {
            unique(members, ids);
            members = ids;
        }
        let bound = members.iter().copied().filter(|&id| id != NO_ID);
        Ok(match plan.fold {
            Fold::Rows
            | Fold::Count
            | Fold::CountDistinct
            | Fold::Sample
            | Fold::Min
            | Fold::Max => unreachable!("folded by ID"),
            Fold::Sum | Fold::Avg => {
                let (mut sum, mut count) = (Num::Int(0), 0);
                // Consecutive members often repeat one value.
                let mut last = (NO_ID, None);
                for id in bound {
                    meter.read(0)?;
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
            Fold::Concat(sep) => {
                let mut text = None;
                for id in bound {
                    if !terms.append(id, sep, &mut text, meter)? {
                        return Ok(Answer::New(Value::Error));
                    }
                }
                let text = computed_strings::compact(text.unwrap_or_default());
                Answer::New(Value::Term(Term::Literal(Literal::new_simple_literal(text))))
            }
        })
    }
}

impl Computed<'_> {
    /// Two values have the same key when they are the same RDF term, whether the text is
    /// borrowed or in a term. The value comes last and unescaped, so a key is hardly longer
    /// than the string. No language tag or datatype contains the quote that ends it.
    fn distinct_key(&self) -> String {
        fn of_term(t: &Term) -> String {
            match t {
                Term::NamedNode(n) => ["<", n.as_str()].concat(),
                Term::BlankNode(b) => ["_", b.as_str()].concat(),
                Term::Literal(l) => match (l.language(), l.direction()) {
                    (Some(tag), Some(dir)) => format!("@{tag}--{dir}\"{}", l.value()),
                    (Some(tag), None) => ["@", tag, "\"", l.value()].concat(),
                    _ if l.datatype() == xsd::STRING => ["\"", l.value()].concat(),
                    _ => ["^", l.datatype().as_str(), "\"", l.value()].concat(),
                },
                Term::Triple(t) => format!("T{t}"),
            }
        }
        match self {
            Self::Value(Value::Term(t)) => of_term(t),
            Self::Value(v) => value_as_term(v).as_ref().map_or_else(String::new, of_term),
            Self::Iri(iri) => ["<", iri].concat(),
            Self::Text(s, None) => ["\"", s].concat(),
            Self::Text(s, Some(slot)) => ["@", slot, "\"", s].concat(),
        }
    }

    fn exact(&self) -> Option<Dec> {
        match self {
            Self::Value(v) => as_numeric(v).and_then(Num::to_dec),
            _ => None,
        }
    }

    /// A borrowed result comes only from a call that always returns text or always returns
    /// an IRI. The same call may have needed the evaluator for a query-local operand.
    fn lexical(&self) -> (bool, &str) {
        match self {
            Self::Text(s, lang) => (lang.is_some(), s),
            Self::Iri(iri) => (false, iri),
            Self::Value(Value::Term(Term::NamedNode(iri))) => (false, iri.as_str()),
            Self::Value(Value::Term(Term::Literal(l))) => (l.language().is_some(), l.value()),
            _ => unreachable!("the same call returned borrowed text"),
        }
    }

    fn order(&self, exact: Option<Dec>, other: &Self, other_exact: Option<Dec>) -> Ordering {
        match (self, other) {
            (Self::Value(a), Self::Value(b)) => minmax_order(a, exact, b, other_exact),
            _ => self.lexical().cmp(&other.lexical()),
        }
    }
}

/// Fold in member order, even when the expression can run on several workers. Only DISTINCT
/// and GROUP_CONCAT retain more than one value after a block.
pub(super) fn fold_values<'a>(
    plan: &Plan,
    members: &[u32],
    cost: usize,
    scratch: Option<usize>,
    strings: &computed_strings::ComputedStrings,
    eval: impl Fn(&u32) -> Result<Computed<'a>, String> + Sync,
) -> Result<Answer, String> {
    let held_keys = strings.scoped();
    let mut held_text = strings.scoped();
    let mut seen = WorkSet::new();
    let mut key_bytes = 0usize;
    let mut count = 0;
    let mut sum = Some(Num::Int(0));
    let mut best: Option<(Computed, Option<Dec>)> = None;
    let mut text: Option<String> = None;
    // GROUP_CONCAT has no answer once one member has failed or has no string form.
    let mut failed = false;
    let mut live = scratch;
    computed::evaluate(members, cost, eval, strings, &mut live, |value, live| {
        match value {
            Computed::Value(Value::Unbound) => return Ok(true),
            Computed::Value(Value::Error) => {
                sum = None;
                failed = true;
                text = None;
                held_text = strings.scoped();
                return Ok(true);
            }
            _ => {}
        }
        if plan.distinct || plan.fold == Fold::CountDistinct {
            let key = value.distinct_key();
            let bytes = key.capacity();
            if !seen.insert(key) {
                return Ok(true);
            }
            held_keys.add(computed_strings::counted(bytes))?;
            key_bytes += bytes;
        }
        count += 1;
        match plan.fold {
            Fold::Sum | Fold::Avg => {
                sum = sum.and_then(|sum| {
                    let Computed::Value(v) = value else {
                        return None;
                    };
                    numeric_capacity::binop(sum, as_numeric(&v)?, ArithOp::Add)
                });
            }
            Fold::Min | Fold::Max => {
                let exact = value.exact();
                // MIN keeps the first of equal members and MAX the last.
                if best.as_ref().is_none_or(|(old, old_exact)| {
                    (value.order(exact, old, *old_exact) == Ordering::Less)
                        == (plan.fold == Fold::Min)
                }) {
                    best = Some((value, exact));
                }
            }
            Fold::Sample if best.is_none() => best = Some((value, None)),
            Fold::Concat(sep) if !failed => {
                // DISTINCT still retains the key of a member without a string form.
                let owned;
                let s = match &value {
                    Computed::Text(s, _) => Some(s.as_ref()),
                    Computed::Iri(iri) => Some(*iri),
                    Computed::Value(v) => {
                        owned = string_form(v);
                        owned.as_deref()
                    }
                };
                let Some(s) = s else {
                    failed = true;
                    text = None;
                    held_text = strings.scoped();
                    return Ok(true);
                };
                let before = text.as_ref().map_or(0, |text| text.len() + sep.len());
                strings.check_len(before.saturating_add(s.len()))?;
                match &mut text {
                    Some(text) => {
                        text.push_str(sep);
                        text.push_str(s);
                    }
                    None => text = Some(s.to_owned()),
                }
                held_text.grow_to(before + s.len())?;
            }
            _ => {}
        }
        if let Some(bytes) = scratch {
            let kept = best.as_ref().map_or(0, |(v, _)| v.heap_bytes());
            let concat = text.as_ref().map_or(0, String::capacity);
            #[cfg(not(target_os = "zkvm"))]
            let slots = seen.capacity();
            #[cfg(target_os = "zkvm")]
            let slots = seen.len();
            *live = Some(bytes + slots * size_of::<String>() + key_bytes + concat + kept);
        }
        Ok(true)
    })?;
    Ok(match plan.fold {
        Fold::Rows => unreachable!("COUNT(*) reads no argument"),
        Fold::Count | Fold::CountDistinct => Answer::New(Value::Num(Num::Int(count.into()))),
        Fold::Sum => Answer::New(sum.map_or(Value::Error, num_canonical_term)),
        // AVG looks at COUNT before it looks at the sum, so errors alone still give zero.
        Fold::Avg if count == 0 => average(Num::Int(0), 0),
        Fold::Avg => sum.map_or(Answer::New(Value::Error), |sum| average(sum, count)),
        Fold::Min | Fold::Max | Fold::Sample => {
            Answer::New(best.map_or(Value::Unbound, |(v, _)| v.into()))
        }
        Fold::Concat(_) if failed => Answer::New(Value::Error),
        Fold::Concat(_) => Answer::New(Value::Term(Term::Literal(Literal::new_simple_literal(
            computed_strings::compact(text.unwrap_or_default()),
        )))),
    })
}

/// Share the member layout between expressions and intern in group order. A direct scan never
/// reaches this path because it has no materialized bindings to evaluate.
fn resolve_arguments(
    graph: &Graph,
    local: &mut LocalVocab,
    b: &Bindings,
    plans: &[Plan],
    accs: &[Option<Acc>],
    numbers: Vec<u32>,
    groups: usize,
) -> Result<Vec<Vec<Id>>, String> {
    let scratch = if budget::replanned() {
        let state = accs
            .iter()
            .flatten()
            .map(Acc::bytes_per_group)
            .sum::<usize>();
        let layout = numbers.len() * size_of::<u32>() + groups * (2 * size_of::<u32>() + state);
        budget::charge_scratch(layout + std::mem::size_of_val(numbers.as_slice()));
        budget::check(0)?;
        let bytes = layout + groups * plans.len() * size_of::<Id>();
        budget::charge_scratch(bytes);
        budget::check(0)?;
        Some(bytes)
    } else {
        None
    };
    let (rows, ends) = members(&Numbers(numbers.len()), Some(0), &numbers, groups)?;
    drop(numbers);
    let args: Vec<_> = plans
        .iter()
        .map(|plan| plan.arg.map(|e| (compile_expr(e, b, local), budget::rows_for_expressions([e]))))
        .collect();
    let limits = budget::snapshot();
    let answers = |local: &LocalVocab, g: usize| {
        let start = g.checked_sub(1).map_or(0, |before| ends[before]);
        let group = &rows[start as usize..ends[g] as usize];
        let mut work = Work {
            meter: Meter { limits, read: 0 },
            ids: Vec::new(),
            bits: Vec::new(),
        };
        let mut ids = Vec::new();
        let mut bytes = scratch;
        let mut results = Vec::with_capacity(plans.len());
        for ((plan, arg), acc) in plans.iter().zip(&args).zip(accs) {
            let answer = if let Some(acc) = acc {
                acc.finish(g)
            } else if let Some((arg, cost)) = arg {
                fold_values(plan, group, *cost, bytes, &local.strings, |&r| {
                    eval_computed(graph, local, b, &b.rows[r as usize], arg)
                })?
            } else if matches!(plan.fold, Fold::Min | Fold::Max) {
                let col = plan
                    .col
                    .expect("an unbound column stays in its accumulator");
                let members = group.iter().map(|&r| b.rows[r as usize][col]);
                Terms { graph, local }
                    .extreme(plan, members, &mut work.meter, bytes)
                    .map_err(budget::worker_error)?
            } else if bytes.is_some() {
                // Mixed queries must charge the stored folds' DISTINCT sets and text too.
                let arg = CompiledExpr::Var(plan.col);
                fold_values(plan, group, 1, bytes, &local.strings, |&r| {
                    eval_computed(graph, local, b, &b.rows[r as usize], &arg)
                })?
            } else {
                ids.clear();
                if let Some(col) = plan.col {
                    ids.extend(group.iter().map(|&r| b.rows[r as usize][col]));
                }
                work.group(&Terms { graph, local }, plan, &ids)
                    .map_err(budget::worker_error)?
            };
            if let (Some(bytes), Answer::New(Value::Term(t))) = (&mut bytes, &answer) {
                *bytes += local_term_bytes(t);
                budget::charge_scratch(*bytes);
                budget::check(0)?;
            }
            if let Answer::New(value) = &answer {
                local.strings.hold_bytes(computed_strings::counted_value(value))?;
            }
            results.push(answer);
        }
        Ok::<_, String>(results)
    };
    let mut columns: Vec<Vec<Id>> = plans.iter().map(|_| Vec::with_capacity(groups)).collect();
    let mut push = |local: &mut LocalVocab, answers: Vec<Answer>| {
        for (col, answer) in columns.iter_mut().zip(answers) {
            col.push(match answer {
                Answer::Member(id) => id,
                Answer::New(value) => {
                    // The vocabulary counts what it takes in.
                    local.strings.release(computed_strings::counted_value(&value));
                    value_to_id(graph, local, &value)
                }
            });
        }
        local.strings.check_held()
    };
    for start in (0..groups).step_by(BLOCK) {
        budget::check(0)?;
        let range = start..groups.min(start + BLOCK);
        #[cfg(feature = "parallel")]
        if b.rows.len() >= PAR_THRESHOLD && groups > 1 && scratch.is_none() {
            for values in computed::parallel_block(range, |g| answers(local, g))? {
                push(local, values)?;
            }
            continue;
        }
        for g in range {
            push(local, answers(local, g)?)?;
            if let Some(bytes) = scratch {
                budget::charge_scratch(bytes);
                budget::check(0)?;
            }
        }
    }
    Ok(columns)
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
    for block in groups.chunks(BLOCK) {
        budget::check(0)?;
        for &g in block {
            ends[g as usize] += 1;
        }
    }
    let mut end = 0;
    for block in ends.chunks_mut(BLOCK) {
        budget::check(0)?;
        for slot in block {
            // Filling the layout advances each group's start to its end.
            end += std::mem::replace(slot, end);
        }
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
pub(super) fn resolve(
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
            // Threads may each hold too few groups to look.
            if start > 0 {
                budget::check(0)?;
            }
            let vocab: &LocalVocab = local;
            let held = vocab.strings.mark();
            let batch: Vec<Result<Id, Term>> = (start..groups.min(start + PAR_THRESHOLD))
                .into_par_iter()
                .map_init(work, |work, g| {
                    work.meter.read(0)?;
                    Ok(match answer(work, vocab, g)? {
                        Answer::Member(id) => Ok(id),
                        Answer::New(value) => {
                            let id = value_to_id_readonly(graph, vocab, &value);
                            if id.as_ref().is_err_and(|term| !vocab.strings.try_hold(term)) {
                                return Err(crate::BudgetExceeded::Bytes);
                            }
                            id
                        }
                    })
                })
                .collect::<Result<_, _>>()
                .map_err(budget::worker_error)?;
            local.strings.reset(held);
            ids.extend(batch.into_iter().map(|id| id.unwrap_or_else(|term| local.intern(term))));
            local.strings.check_held()?;
        }
        return Ok(ids);
    }
    let _ = parallel;
    let mut work = work();
    for g in 0..groups {
        work.meter.read(0).map_err(budget::worker_error)?;
        ids.push(match answer(&mut work, local, g).map_err(budget::worker_error)? {
            Answer::Member(id) => id,
            Answer::New(value) => value_to_id(graph, local, &value),
        });
        local.strings.check_held()?;
    }
    Ok(ids)
}

fn fold_rows<R: IdRows + ?Sized>(
    graph: &Graph,
    local: &mut LocalVocab,
    rows: &R,
    keys: &[Option<usize>],
    plans: &[Plan],
    bindings: Option<&Bindings>,
) -> Result<Vec<Row>, String> {
    let has_arguments = plans.iter().any(|p| p.arg.is_some());
    let charge_layout = (bindings.is_none() || has_arguments) && budget::replanned();
    if has_arguments && charge_layout {
        budget::check_with_width(rows.len(), 1)?;
    }
    // A key variable that is never bound gives every row the same (unbound) key.
    let bound_keys: Vec<usize> = keys.iter().flatten().copied().collect();
    let mut groups = Groups::new(rows, &bound_keys, charge_layout)?;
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
    let computed: Vec<Option<(integers::Program, usize)>> = folds
        .iter()
        .map(|plan| {
            let (Some(e), Some(b)) = (plan.arg, bindings) else { return None };
            let program = integers::numbers(&compile_expr(e, b, local), b.rows.len())?;
            Some((program, budget::rows_for_expressions([e])))
        })
        .collect();
    let mut accs: Vec<Option<Acc>> = folds
        .iter()
        .zip(&computed)
        .map(|(plan, computed)| if computed.is_some() { Acc::computed(plan) } else { Acc::new(plan) })
        .collect();
    let mut first: Vec<u32> = Vec::new();
    // Laying out a group's members takes every row's group number.
    let keep = has_arguments
        || folds
            .iter()
            .any(|p| p.col.is_some() && !matches!(p.fold, Fold::Count | Fold::Sample));
    let number_count = if keep { rows.len() } else { 0 };
    let number_bytes = number_count * size_of::<u32>();
    let capacity = if charge_layout {
        budget::cap_alloc(number_count)
    } else {
        number_count
    };
    if has_arguments && charge_layout {
        budget::charge_scratch(number_bytes + groups.lookup_bytes());
        budget::check(0)?;
    }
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
        if charge_layout {
            charge(&groups, first.len(), &accs)?;
        }
        if keep {
            numbers.extend_from_slice(block);
        }
        for (((plan, slot), arg), computed) in folds.iter().zip(&mut accs).zip(args).zip(&computed) {
            let Some(acc) = slot else { continue };
            acc.grow(first.len());
            if let (Some((program, cost)), Some(b)) = (computed, bindings) {
                let mut groups = block.iter();
                let mut fits = true;
                program.run(&b.rows[start..start + len], *cost, |values, undecided| {
                    for ((&n, &undecided), &g) in values.iter().zip(undecided).zip(groups.by_ref()) {
                        fits &= !undecided && acc.add(plan.fold, g as usize, n);
                    }
                })?;
                if !fits {
                    *slot = None;
                }
                continue;
            }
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
        if charge_layout {
            charge(&groups, 1, &accs)?;
        }
        accs.iter_mut().flatten().for_each(|acc| acc.grow(1));
    }
    drop(groups);
    #[cfg(feature = "parallel")]
    let parallel = rows.len() >= PAR_THRESHOLD && first.len() > 1;
    #[cfg(not(feature = "parallel"))]
    let parallel = false;
    let evaluate = folds.iter().zip(&accs).any(|(plan, acc)| plan.arg.is_some() && acc.is_none());
    let results = if evaluate {
        let b = bindings.expect("a direct scan accepts variables only");
        resolve_arguments(graph, local, b, &folds, &accs, numbers, first.len())?
    } else {
        let mut results: Vec<Vec<Id>> = Vec::with_capacity(folds.len());
        for (plan, acc) in folds.iter().zip(&mut accs) {
            results.push(match acc.take() {
                Some(acc) => {
                    // Only a quotient takes longer to resolve than to hand to another thread.
                    let parallel = parallel && matches!(acc, Acc::Avg(..)) && first.len() >= BLOCK;
                    resolve(graph, local, first.len(), parallel, |_, _, g| {
                        Ok(acc.finish(g))
                    })?
                }
                None => {
                    if charge_layout {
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
                        work.group(
                            &Terms { graph, local },
                            plan,
                            &members[start as usize..ends[g] as usize],
                        )
                    })?
                }
            });
        }
        results
    };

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
    if wide(group_vars) || !allowed(local, b.rows.len()) {
        return Ok(None);
    }
    let Some(plans) = plans(aggregates, |v| b.col(v)) else { return Ok(None) };
    let keys: Vec<Option<usize>> = group_vars.iter().map(|v| b.col(v)).collect();
    let computed = plans.iter().any(|p| p.arg.is_some());
    let mark = local.savepoint();
    let held = local.strings.mark();
    let rows = budget::with_computed_scratch(computed, || {
        fold_rows(graph, local, b.rows.as_slice(), &keys, &plans, Some(b)).map(Some)
    })?;
    if rows.is_none() {
        local.rollback_to(mark);
        local.strings.reset(held);
    }
    Ok(rows)
}

/// Keys so wide that a row costs more than the folds here count it as. The general path does.
fn wide(group_vars: &[Variable]) -> bool {
    budget::rows_for(group_vars.len()) > 1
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
        || wide(group_vars)
        || !allowed(local, 0)
    {
        return Ok(None);
    }
    let (pattern, vars, unsatisfiable) = prepare_pattern(graph, tp)?;
    if unsatisfiable || !distinct_pattern_vars(&vars) {
        return Ok(None);
    }
    let position = |v: &Variable| vars.iter().position(|p| p.as_ref() == Some(v));
    if plans(aggregates, position).is_none_or(|plans| plans.iter().any(|p| p.arg.is_some())) {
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
    let rows = fold_rows(graph, local, scan.rows.as_ref(), &keys, &plans, None)?;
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

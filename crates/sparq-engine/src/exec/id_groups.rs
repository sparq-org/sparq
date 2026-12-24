//! Grouping and aggregation over term IDs.
//!
//! The general path in `aggregation` collects each group's row numbers, evaluates the
//! aggregate's argument for every member and folds the resulting terms. When the argument is
//! a plain variable the ID already decides most of that: an ID names one term, so counting,
//! removing duplicates and choosing a member need no term at all, and a sum only needs its
//! numeric value. This module folds the columns in blocks, keeping one accumulator per group
//! and no member lists. A single triple pattern is folded straight from its index range.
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
enum Fold<'q> {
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
struct Plan<'q> {
    fold: Fold<'q>,
    /// `None` when no solution binds the variable (or the fold reads no column).
    col: Option<usize>,
    /// Skip repeated members. Counting distinct members has its own fold.
    distinct: bool,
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
    fn new<R: IdRows + ?Sized>(rows: &R, keys: &[usize]) -> Result<Self, String> {
        Ok(match keys {
            [] => Groups::One,
            [col] => {
                let (mut lo, mut hi) = (Id::MAX, 0);
                blocks(rows, &[Some(*col)], |_, cols| {
                    for &id in cols[0].iter() {
                        lo = lo.min(id);
                        hi = hi.max(id);
                    }
                })?;
                let span = (hi as usize + 1).saturating_sub(lo as usize);
                if span <= rows.len().saturating_mul(2).saturating_add(1024) {
                    Groups::Dense { base: lo, slots: vec![0; span] }
                } else {
                    Groups::Single(FxHashMap::default())
                }
            }
            [_, _] => Groups::Pair(FxHashMap::default()),
            _ => Groups::Wide(FxHashMap::default()),
        })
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
    mut visit: impl FnMut(usize, &[Vec<Id>]),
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
        visit(start, &data);
    }
    Ok(())
}

/// One aggregate's accumulators, indexed by group number.
enum Acc<'q> {
    Count(Vec<u32>),
    /// The distinct members so far, as long as each group's IDs never decrease.
    Rising { last: Vec<Id>, count: Vec<u32>, holds: bool },
    /// The running total and the number of members. `None` marks a type error.
    Sum(Vec<(Option<Num>, u32)>),
    /// The chosen member, `NO_ID` before the first.
    Pick(Vec<Id>),
    Concat(&'q str, Vec<Option<String>>),
}

impl<'q> Acc<'q> {
    fn new(fold: Fold<'q>) -> Self {
        match fold {
            Fold::Rows | Fold::Count => Acc::Count(Vec::new()),
            Fold::CountDistinct => Acc::Rising { last: Vec::new(), count: Vec::new(), holds: true },
            Fold::Sum | Fold::Avg => Acc::Sum(Vec::new()),
            Fold::Min | Fold::Max | Fold::Sample => Acc::Pick(Vec::new()),
            Fold::Concat(sep) => Acc::Concat(sep, Vec::new()),
        }
    }

    fn grow(&mut self, groups: usize) {
        match self {
            Acc::Count(count) => count.resize(groups, 0),
            Acc::Rising { last, count, .. } => {
                last.resize(groups, NO_ID);
                count.resize(groups, 0);
            }
            Acc::Sum(sums) => sums.resize(groups, (Some(Num::Int(0)), 0)),
            Acc::Pick(best) => best.resize(groups, NO_ID),
            Acc::Concat(_, text) => text.resize(groups, None),
        }
    }

    /// Folds one block of bound members.
    fn fold(&mut self, terms: &Terms, fold: Fold, members: impl Iterator<Item = (usize, Id)>) {
        match self {
            Acc::Count(count) => members.for_each(|(g, _)| count[g] += 1),
            Acc::Rising { last, count, holds } => {
                for (g, id) in members {
                    if id != last[g] {
                        *holds &= id > last[g];
                        last[g] = id;
                        count[g] += 1;
                    }
                }
            }
            Acc::Sum(sums) => {
                // Consecutive members often repeat one value.
                let mut seen = (NO_ID, None);
                for (g, id) in members {
                    if seen.0 != id {
                        seen = (id, terms.number(id));
                    }
                    let (sum, count) = &mut sums[g];
                    *count += 1;
                    *sum = match (*sum, seen.1) {
                        (Some(Num::Int(a)), Some(Num::Int(b))) if a.checked_add(b).is_some() => Some(Num::Int(a + b)),
                        (Some(a), Some(b)) => numeric_capacity::binop(a, b, ArithOp::Add),
                        _ => None,
                    };
                }
            }
            Acc::Pick(best) => match fold {
                Fold::Sample => {
                    for (g, id) in members {
                        if best[g] == NO_ID {
                            best[g] = id;
                        }
                    }
                }
                // MIN keeps the first of equal members and MAX the last.
                _ => {
                    let min = fold == Fold::Min;
                    for (g, id) in members {
                        let old = best[g];
                        if old == NO_ID || (terms.order(id, old) == Ordering::Less) == min {
                            best[g] = id;
                        }
                    }
                }
            },
            Acc::Concat(sep, text) => {
                for (g, id) in members {
                    terms.append(id, sep, &mut text[g]);
                }
            }
        }
    }
}

/// Reads terms by ID, borrowing them where possible.
struct Terms<'a> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
}

impl Terms<'_> {
    fn value(&self, id: Id) -> Value {
        Value::Term(term_of(self.graph, self.local, id).expect("aggregate member id resolves"))
    }

    fn number(&self, id: Id) -> Option<Num> {
        if dict::is_inline(id) {
            return Some(Num::Int((id - dict::INLINE_BASE).into()));
        }
        if is_local(id) {
            return match self.local.term(id) {
                Term::Literal(l) => numeric_capacity::operand(l),
                _ => None,
            };
        }
        match self.graph.dict().term_parts(id) {
            dict::TermParts::Lit { value, datatype, lang: None } => Num::of_parts(value, datatype),
            _ => None,
        }
    }

    /// The order MIN and MAX use on two members (see `minmax_values`).
    fn order(&self, a: Id, b: Id) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        if dict::is_inline(a) && dict::is_inline(b) {
            return a.cmp(&b);
        }
        if !is_local(a) && !is_local(b) {
            let dict = self.graph.dict();
            if let (Some(x), Some(y)) = (dict.plain_string_value(a), dict.plain_string_value(b)) {
                return x.cmp(y);
            }
            if let (Some(x), Some(y)) = (self.graph.numeric_value(a), self.graph.numeric_value(b)) {
                return cmp_sort_num(self.graph, x, a, y, b);
            }
            if let (Some(x), Some(y)) = (temporal_of_id(self.graph, a), temporal_of_id(self.graph, b)) {
                return ExactTemporal::compare_total(x, y);
            }
        }
        minmax_order(&self.value(a), &self.value(b))
    }

    /// Adds a member to a GROUP_CONCAT. A term without a string form is skipped.
    fn append(&self, id: Id, sep: &str, text: &mut Option<String>) {
        use std::fmt::Write;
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
        if dict::is_inline(id) {
            return push(format_args!("{}", id - dict::INLINE_BASE));
        }
        if !is_local(id) {
            match self.graph.dict().term_parts(id) {
                dict::TermParts::Lit { value, .. } => return push(format_args!("{value}")),
                dict::TermParts::Iri { prefix, suffix } => return push(format_args!("{prefix}{suffix}")),
                _ => {}
            }
        }
        if let Some(value) = value_str(&self.value(id)) {
            push(format_args!("{value}"));
        }
    }
}

/// Counts the distinct bound members of each group from a full list of them.
fn count_distinct<R: IdRows + ?Sized>(rows: &R, col: usize, groups: &[u32], total: usize) -> Result<Vec<u32>, String> {
    // Lay the members out group by group.
    let mut ends = vec![0u32; total];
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
    })?;
    let mut bits: Vec<u64> = Vec::new();
    let mut start = 0;
    let mut since_check = 0;
    let mut counts = ends;
    for slot in &mut counts {
        let end = *slot as usize;
        let ids = &mut members[start..end];
        since_check += ids.len() + 1;
        if since_check >= 1 << 16 {
            since_check = 0;
            budget::check(0)?;
        }
        *slot = distinct_ids(ids, &mut bits);
        start = end;
    }
    Ok(counts)
}

/// The number of distinct bound IDs, reordering `ids`. `bits` is scratch space, all zero
/// between calls.
fn distinct_ids(ids: &mut [Id], bits: &mut Vec<u64>) -> u32 {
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

fn fold_rows<R: IdRows + ?Sized>(
    graph: &Graph,
    local: &mut LocalVocab,
    rows: &R,
    keys: &[Option<usize>],
    plans: &[Plan],
) -> Result<Vec<Row>, String> {
    // A key variable that is never bound gives every row the same (unbound) key.
    let bound_keys: Vec<usize> = keys.iter().flatten().copied().collect();
    let mut groups = Groups::new(rows, &bound_keys)?;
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
    let mut accs: Vec<Acc> = folds.iter().map(|p| Acc::new(p.fold)).collect();
    let mut seen: Vec<FxHashSet<(u32, Id)>> = folds.iter().map(|_| FxHashSet::default()).collect();
    let mut first: Vec<u32> = Vec::new();
    // Row numbers are only needed again if a group's IDs turn out not to rise.
    let keep = folds.iter().any(|p| p.fold == Fold::CountDistinct && p.col.is_some());
    let mut numbers: Vec<u32> = Vec::with_capacity(if keep { rows.len() } else { 0 });

    let mut cols: Vec<Option<usize>> = bound_keys.iter().map(|&c| Some(c)).collect();
    cols.extend(folds.iter().map(|p| p.col));
    let mut block = vec![0; BLOCK];
    let terms = Terms { graph, local };
    blocks(rows, &cols, |start, cols| {
        let (keys, args) = cols.split_at(bound_keys.len());
        let len = BLOCK.min(rows.len() - start);
        let block = &mut block[..len];
        groups.assign(start, keys, block, &mut first);
        if keep {
            numbers.extend_from_slice(block);
        }
        for (((plan, acc), seen), arg) in folds.iter().zip(&mut accs).zip(&mut seen).zip(args) {
            acc.grow(first.len());
            if let (Fold::Rows, Acc::Count(count)) = (plan.fold, &mut *acc) {
                block.iter().for_each(|&g| count[g as usize] += 1);
                continue;
            }
            let members = block.iter().zip(arg).filter(|(_, &id)| id != NO_ID);
            if plan.distinct {
                let members = members.filter(|(&g, &id)| seen.insert((g, id)));
                acc.fold(&terms, plan.fold, members.map(|(&g, &id)| (g as usize, id)));
            } else {
                acc.fold(&terms, plan.fold, members.map(|(&g, &id)| (g as usize, id)));
            }
        }
    })?;
    drop(seen);
    for (plan, acc) in folds.iter().zip(&mut accs) {
        if let (Acc::Rising { holds: false, .. }, Some(col)) = (&*acc, plan.col) {
            *acc = Acc::Count(count_distinct(rows, col, &numbers, first.len())?);
        }
    }
    drop((groups, numbers));

    // Without GROUP BY an empty input still forms one group.
    if keys.is_empty() && first.is_empty() {
        first.push(0);
        accs.iter_mut().for_each(|acc| acc.grow(1));
    }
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
        for &slot in &slots {
            row.push(accs[slot].finish(graph, local, folds[slot].fold, g));
        }
        out.push(row);
    }
    Ok(out)
}

impl Acc<'_> {
    fn finish(&self, graph: &Graph, local: &mut LocalVocab, fold: Fold, g: usize) -> Id {
        let value = match self {
            Acc::Count(count) | Acc::Rising { count, .. } => Value::Num(Num::Int(count[g].into())),
            // SUM trims its lexical form and AVG keeps the quotient's, as `eval_aggregate` does.
            Acc::Sum(sums) => match sums[g] {
                (Some(sum), _) if fold == Fold::Sum => num_canonical_term(sum),
                (Some(_), 0) => Value::Num(Num::Int(0)),
                (Some(sum), n) => numeric_capacity::binop(sum, Num::Int(n.into()), ArithOp::Div)
                    .map_or(Value::Error, Value::Num),
                (None, _) => Value::Error,
            },
            Acc::Pick(best) => return best[g],
            Acc::Concat(_, text) => Value::Term(Term::Literal(Literal::new_simple_literal(
                text[g].as_deref().unwrap_or_default(),
            ))),
        };
        value_to_id(graph, local, &value)
    }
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
    fold_rows(graph, local, b.rows.as_slice(), &keys, &plans).map(Some)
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
        || budget::working_set_limited()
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
    let keys: Vec<Option<usize>> = group_vars.iter().map(col).collect();
    let rows = fold_rows(graph, local, scan.rows.as_ref(), &keys, &plans)?;
    let vars = group_vars.iter().chain(aggregates.iter().map(|(v, _)| v)).cloned().collect();
    Ok(Some(Bindings::unsorted(vars, rows)))
}

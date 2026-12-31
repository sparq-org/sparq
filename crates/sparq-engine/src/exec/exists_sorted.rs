//! Finds the solutions of a group that can pass a comparison with an outer solution.
//!
//! `exists_join.rs` tests the conditions of an EXISTS for each pair of solutions, until one
//! pair passes. If few pass, the time grows with the product of both sizes. Here the
//! solutions of the group are sorted by the value that a condition compares, so that the
//! ones that pass are next to each other.
//!
//! The order has one block for each kind of value in which all values are comparable. In a
//! block, `?v > x` holds from some place on, whatever `x` is: comparing two numbers may
//! round one of them, but never changes their order. Integers and decimals are apart from
//! `xsd:float` and `xsd:double` for the same reason, since each of the three rounds in its
//! own way, and times with a time zone are apart from times without. The same is true of
//! `?v - ?o > x` while the numbers are small enough for exact results. The place is found by
//! evaluating the condition itself. A value whose order isn't known, such as one of another
//! datatype, is tested against every outer solution as before.
//!
//! A second condition on another value of the group, as in a test for two periods that
//! overlap, uses a tree with the largest or smallest value of each part of a block.

use super::borrowed::Computed;
use super::order_keys::sort_polled;
use super::*;
use oxrdf::BaseDirection;
use sparq_core::temporal::TemporalKind;
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::OnceLock;

/// Smaller groups are tested pair by pair.
const MIN_ROWS: usize = 32;
/// Sorting a group takes about as long as testing each solution this many times.
const TESTS_PER_ROW: usize = 8;
/// A group with more kinds of values, which are mostly language tags, is not sorted.
const MAX_KINDS: usize = 64;
/// How much computed text one group may hold while it is sorted.
const MAX_TEXT: usize = 16 << 20;
/// Rows between two looks at the limits.
const POLL_ROWS: usize = 1024;
/// A sum of two decimals with at most this many places, and digits that fit 64 bits, is exact.
const MAX_SCALE: u32 = 18;

#[cfg(test)]
thread_local! {
    /// Sort every group at once, however small it is.
    pub(super) static EAGER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Groups that this thread sorted.
    pub(super) static SORTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The cause goes back to the thread that owns the limits.
pub(super) type Stop = (Option<crate::BudgetExceeded>, String);

pub(super) fn exceeded(why: crate::BudgetExceeded) -> Stop {
    (Some(why), format!("query budget exceeded ({why})"))
}

/// The values of a condition that pass, among the sorted ones.
enum Passing {
    /// From some place on.
    From(CompiledExpr),
    /// Up to some place.
    To(CompiledExpr),
    /// Those that are neither less nor greater.
    Equal { less: CompiledExpr, greater: CompiledExpr },
}

/// A comparison with a value that the group doesn't change.
struct Bound {
    outer: CompiledExpr,
    /// What the condition adds to the value of the group or subtracts from it.
    moved: Option<CompiledExpr>,
    passing: Passing,
}

/// The value of the group that conditions compare.
struct Key {
    value: CompiledExpr,
    /// Whether one of the conditions computes with it.
    moved: bool,
}

impl Key {
    fn new(e: &Expression, bounds: &[Bound], layout: &Bindings, local: &LocalVocab) -> Self {
        Self { value: compile_expr(e, layout, local), moved: bounds.iter().any(|b| b.moved.is_some()) }
    }
}

/// The comparisons that can use an order of the group.
pub(super) struct Lookup {
    key: Key,
    bounds: Vec<Bound>,
    /// Another value of the group, with one end.
    second: Option<(Key, Bound)>,
}

impl Lookup {
    /// `extra` are the columns that only the group has. `layout` has the columns of both.
    pub(super) fn new<'e>(
        conditions: impl IntoIterator<Item = &'e Expression>,
        extra: &[Variable],
        layout: &Bindings,
        local: &LocalVocab,
    ) -> Option<Self> {
        let mut keys: Vec<(&Expression, Vec<Bound>)> = Vec::new();
        for condition in conditions {
            let Some((key, more)) = split(condition, extra, layout, local) else {
                continue;
            };
            match keys.iter_mut().find(|(k, _)| *k == key) {
                Some((_, bounds)) => bounds.extend(more),
                None => keys.push((key, more)),
            }
        }
        // The fewest solutions are left by an equality, then by two ends.
        let narrow = |(_, bounds): &(&Expression, Vec<Bound>)| {
            let has = |f: fn(&Passing) -> bool| bounds.iter().any(|b| f(&b.passing));
            let ends = [has(|p| matches!(p, Passing::From(_))), has(|p| matches!(p, Passing::To(_)))];
            if has(|p| matches!(p, Passing::Equal { .. })) {
                3
            } else {
                ends.into_iter().filter(|&end| end).count()
            }
        };
        let first = (0..keys.len()).rev().max_by_key(|&i| narrow(&keys[i]))?;
        let (key, bounds) = keys.remove(first);
        let second = keys.into_iter().find_map(|(key, bounds)| {
            let bound = bounds.into_iter().find(|b| !matches!(b.passing, Passing::Equal { .. }))?;
            Some((Key::new(key, std::slice::from_ref(&bound), layout, local), bound))
        });
        Some(Self { key: Key::new(key, &bounds, layout, local), bounds, second })
    }
}

/// The value of a BIND stands in a COALESCE of its own.
fn bare(mut e: &Expression) -> &Expression {
    while let Expression::Coalesce(list) = e {
        let [one] = list.as_slice() else { break };
        e = one;
    }
    e
}

/// The value of the group that a condition compares with one of the outer solution.
fn split<'e>(
    condition: &'e Expression,
    extra: &[Variable],
    layout: &Bindings,
    local: &LocalVocab,
) -> Option<(&'e Expression, Vec<Bound>)> {
    use Expression as E;
    let (E::Less(a, b) | E::LessOrEqual(a, b) | E::Greater(a, b) | E::GreaterOrEqual(a, b) | E::Equal(a, b)) =
        condition
    else {
        return None;
    };
    let of_group = |e: &E| match e {
        E::Variable(v) => extra.contains(v),
        E::FunctionCall(..) => {
            extra.iter().any(|v| expr_has_var(e, v))
                && layout.vars.iter().all(|v| extra.contains(v) || !expr_has_var(e, v))
                && computed::order_key(&compile_expr(e, layout, local))
        }
        _ => false,
    };
    let outer = |e: &E| !exists_value::has_exists(e) && !extra.iter().any(|v| expr_has_var(e, v));
    // The value of the group, what moves it, and whether it falls where the group's rises.
    let moved = |e: &'e E| match bare(e) {
        E::Add(v, by) | E::Subtract(v, by) if of_group(v) && outer(by) => Some((v.as_ref(), by.as_ref(), false)),
        E::Add(by, v) if of_group(v) && outer(by) => Some((v.as_ref(), by.as_ref(), false)),
        E::Subtract(by, v) if of_group(v) && outer(by) => Some((v.as_ref(), by.as_ref(), true)),
        _ => None,
    };
    let (side, other, on_left) = if outer(b) { (a.as_ref(), b.as_ref(), true) } else { (b.as_ref(), a.as_ref(), false) };
    if !outer(other) {
        return None;
    }
    let equal = matches!(condition, E::Equal(..));
    let greater = matches!(condition, E::Greater(..) | E::GreaterOrEqual(..)) == on_left;
    // `ABS(?v - ?o) < x` holds between two ends.
    let distance = match bare(side) {
        E::FunctionCall(spargebra::algebra::Function::Abs, args) if !equal && !greater => args.first().filter(|e| moved(e).is_some()),
        _ => None,
    };
    let side = distance.unwrap_or(side);
    let (key, by, falls) = if of_group(bare(side)) {
        (bare(side), None, false)
    } else {
        moved(side).map(|(key, by, falls)| (key, Some(by), falls))?
    };
    let boxed = |e: &E| Box::new(e.clone());
    let passing = |e: &E, from: bool| {
        let e = compile_expr(e, layout, local);
        if from {
            Passing::From(e)
        } else {
            Passing::To(e)
        }
    };
    let passing = if equal {
        let less = compile_expr(&E::Less(boxed(side), boxed(other)), layout, local);
        let greater = compile_expr(&E::Greater(boxed(side), boxed(other)), layout, local);
        vec![if falls { Passing::Equal { less: greater, greater: less } } else { Passing::Equal { less, greater } }]
    } else if distance.is_some() {
        let within = |e| E::LessOrEqual(e, boxed(other));
        vec![
            passing(&within(boxed(side)), falls),
            passing(&within(Box::new(E::UnaryMinus(boxed(side)))), !falls),
        ]
    } else {
        vec![passing(condition, greater != falls)]
    };
    let bound = |passing| Bound {
        outer: compile_expr(other, layout, local),
        moved: by.map(|e| compile_expr(e, layout, local)),
        passing,
    };
    Some((key, passing.into_iter().map(bound).collect()))
}

/// Values of one kind can be compared, and all of them in the same way.
#[derive(Clone, PartialEq, Eq)]
enum Kind {
    Exact,
    Float,
    Double,
    Boolean,
    Text,
    Tagged(String, Option<BaseDirection>),
    Time { date: bool, zone: bool },
}

impl Kind {
    /// Can a comparison of a value of the group with an outer one pass?
    fn fits(&self, outer: &Kind, equal: bool) -> bool {
        use Kind::*;
        match (self, outer) {
            (Exact | Float | Double, Exact | Float | Double) => true,
            (Tagged(a, _), Tagged(b, _)) => a == b,
            (Time { date: a, zone: x }, Time { date: b, zone: y }) => a == b && (!equal || x == y),
            _ => self == outer,
        }
    }
}

enum Body<'a> {
    Number(Num),
    Boolean(bool),
    Text(Cow<'a, str>),
    Time(i128, Cow<'a, str>),
}

impl Body<'_> {
    /// Orders two values of one kind.
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Body::Number(a), Body::Number(b)) => comparison_num_cmp(*a, *b).unwrap_or(Ordering::Equal),
            (Body::Boolean(a), Body::Boolean(b)) => a.cmp(b),
            (Body::Text(a), Body::Text(b)) => a.cmp(b),
            (Body::Time(a, x), Body::Time(b, y)) => a.cmp(b).then_with(|| x.cmp(y)),
            _ => Ordering::Equal,
        }
    }

    fn owned_bytes(&self) -> usize {
        match self {
            Body::Text(Cow::Owned(s)) | Body::Time(_, Cow::Owned(s)) => s.capacity(),
            _ => 0,
        }
    }
}

enum Read<'a> {
    Value(Kind, Body<'a>),
    /// An IRI or a blank node, which only equals itself. It has no ID if the graph doesn't
    /// have the term.
    Name(Option<Id>),
    /// No comparison with it can pass.
    Never,
    /// Not known here.
    Other,
}

fn number<'a>(n: Num) -> Read<'a> {
    let kind = match n {
        Num::Int(_) | Num::Dec(_) => Kind::Exact,
        Num::Float(_) => Kind::Float,
        Num::Double(_) => Kind::Double,
    };
    if n.is_nan() {
        return Read::Never;
    }
    Read::Value(kind, Body::Number(n))
}

impl Read<'_> {
    /// Whether adding it to another such number, or subtracting it, keeps the order of values.
    /// Two infinite ones can give NaN.
    fn moves(&self) -> bool {
        match self {
            Read::Value(_, Body::Number(n)) => match n.to_dec() {
                Some(d) => d.scale <= MAX_SCALE && i64::try_from(d.mant).is_ok(),
                None => n.f64().is_finite(),
            },
            _ => false,
        }
    }
}

fn text<'a>(value: Cow<'a, str>, lang: Option<&str>) -> Read<'a> {
    let Some((tag, direction)) = lang.map(dict::split_lang_dir) else {
        return Read::Value(Kind::Text, Body::Text(value));
    };
    let direction = direction.and_then(dict::parse_base_direction);
    Read::Value(Kind::Tagged(tag.to_ascii_lowercase(), direction), Body::Text(value))
}

fn term<'a>(l: &Literal, value: Cow<'a, str>) -> Read<'a> {
    match l.language() {
        Some(tag) => Read::Value(Kind::Tagged(tag.to_ascii_lowercase(), l.direction()), Body::Text(value)),
        None => literal(value, l.datatype().as_str(), None),
    }
}

fn literal<'a>(value: Cow<'a, str>, datatype: &str, lang: Option<&str>) -> Read<'a> {
    if lang.is_some() || datatype == xsd::STRING.as_str() {
        return text(value, lang);
    }
    if datatype == xsd::BOOLEAN.as_str() {
        return match value.as_ref() {
            "true" | "1" => Read::Value(Kind::Boolean, Body::Boolean(true)),
            "false" | "0" => Read::Value(Kind::Boolean, Body::Boolean(false)),
            _ => Read::Other,
        };
    }
    if let Some(n) = Num::of_parts(&value, datatype) {
        return number(n);
    }
    let time = |time: ExactTemporal, fraction| {
        let (zone, seconds, _) = time.timeline.equality_key();
        Read::Value(Kind::Time { date: time.kind == TemporalKind::Date, zone }, Body::Time(seconds, fraction))
    };
    match &value {
        Cow::Borrowed(value) => {
            ExactTemporal::of_lit(value, datatype).map(|t| time(t, Cow::Borrowed(t.timeline.fraction())))
        }
        Cow::Owned(value) => {
            ExactTemporal::of_lit(value, datatype).map(|t| time(t, Cow::Owned(t.timeline.fraction().to_owned())))
        }
    }
    .unwrap_or(Read::Other)
}

fn stored<'a>(graph: &'a Graph, local: &'a LocalVocab, id: Id) -> Read<'a> {
    use dict::TermParts;
    if id == NO_ID {
        return Read::Never;
    }
    if dict::is_inline(id) {
        return number(Num::Int((id - dict::INLINE_BASE).into()));
    }
    if is_local(id) {
        let known = local.term(id);
        return match known {
            Term::Literal(l) => term(l, l.value().into()),
            Term::NamedNode(_) | Term::BlankNode(_) => Read::Name(Some(graph.id_of(known).unwrap_or(id))),
            Term::Triple(_) => Read::Other,
        };
    }
    match graph.dict().term_parts(id) {
        TermParts::Iri { .. } | TermParts::Blank(_) => Read::Name(Some(id)),
        TermParts::Lit { value, datatype, lang } => literal(value.into(), datatype, lang),
        TermParts::Triple(_) => Read::Other,
    }
}

/// Evaluates expressions over an outer solution and one of the group.
pub(super) struct Reader<'a, 'r> {
    pub(super) graph: &'a Graph,
    pub(super) local: &'a LocalVocab<'a>,
    pub(super) layout: &'a Bindings,
    /// The other columns of the group, which come last in the layout.
    pub(super) extra: &'a [usize],
    /// Called before each evaluation.
    pub(super) poll: &'r dyn Fn() -> Result<(), Stop>,
    merged: Row,
}

impl<'a, 'r> Reader<'a, 'r> {
    pub(super) fn new(
        graph: &'a Graph,
        local: &'a LocalVocab<'a>,
        layout: &'a Bindings,
        extra: &'a [usize],
        poll: &'r dyn Fn() -> Result<(), Stop>,
    ) -> Self {
        Self { graph, local, layout, extra, poll, merged: Row::new() }
    }

    /// The columns that both have are bound in the outer solution, as part of the key of the group.
    fn merge(&mut self, outer: Option<&Row>, inner: Option<&Row>) {
        self.merged.clear();
        match outer {
            Some(outer) => self.merged.extend_from_slice(outer),
            None => self.merged.resize(self.layout.vars.len() - self.extra.len(), NO_ID),
        }
        let Some(inner) = inner else {
            self.merged.resize(self.layout.vars.len(), NO_ID);
            return;
        };
        self.merged.extend(self.extra.iter().map(|&c| inner[c]));
    }

    fn read<'e>(
        &mut self,
        e: &'e CompiledExpr,
        outer: Option<&Row>,
        inner: Option<&Row>,
    ) -> Result<Read<'e>, Stop>
    where
        'a: 'e,
    {
        (self.poll)()?;
        self.merge(outer, inner);
        if let CompiledExpr::Var(column) = e {
            return Ok(column.map_or(Read::Never, |c| stored(self.graph, self.local, self.merged[c])));
        }
        let value = eval_computed(self.graph, self.local, self.layout, &self.merged, e).map_err(|e| (None, e))?;
        Ok(match value {
            Computed::Text(value, lang) => text(value, lang),
            Computed::Value(Value::Num(n)) => number(n),
            Computed::Value(Value::Bool(b)) => Read::Value(Kind::Boolean, Body::Boolean(b)),
            // A comparison may still get a value where arithmetic alone goes too far.
            Computed::Value(Value::Unbound | Value::Error) if !compiled_expr_has_arith(e) => Read::Never,
            Computed::Value(Value::Term(Term::Literal(l))) => term(&l, l.value().to_owned().into()),
            Computed::Value(Value::Term(name @ (Term::NamedNode(_) | Term::BlankNode(_)))) => {
                Read::Name(self.graph.id_of(&name))
            }
            _ => Read::Other,
        })
    }

    /// The value of a solution of the group.
    fn key<'e>(&mut self, key: &'e Key, inner: &Row) -> Result<Read<'e>, Stop>
    where
        'a: 'e,
    {
        let value = self.read(&key.value, None, Some(inner))?;
        Ok(if !key.moved || value.moves() || matches!(value, Read::Never) { value } else { Read::Other })
    }

    /// The value that an outer solution is compared with.
    fn outer<'e>(&mut self, bound: &'e Bound, outer: &Row) -> Result<Read<'e>, Stop>
    where
        'a: 'e,
    {
        let value = self.read(&bound.outer, Some(outer), None)?;
        let Some(by) = &bound.moved else {
            return Ok(value);
        };
        Ok(match (self.read(by, Some(outer), None)?, value) {
            (Read::Never, _) | (_, Read::Never) => Read::Never,
            (by, value @ Read::Value(_, Body::Number(_))) if by.moves() => value,
            _ => Read::Other,
        })
    }

    fn holds(&mut self, e: &CompiledExpr, outer: &Row, inner: &Row) -> Result<bool, Stop> {
        (self.poll)()?;
        self.merge(Some(outer), Some(inner));
        let value = eval_compiled(self.graph, self.local, self.layout, &self.merged, e).map_err(|e| (None, e))?;
        Ok(matches!(value, Value::Bool(true)))
    }
}

/// The solutions of a group with values of the same kinds, in the order of the first one.
struct Block {
    kind: Kind,
    second: Option<(Kind, Tree)>,
    rows: Vec<u32>,
}

/// The solutions of one group, sorted.
struct Sorted {
    blocks: Vec<Block>,
    /// Solutions with an IRI or a blank node, sorted by it.
    names: Vec<(Id, u32)>,
    /// Solutions with a value whose order isn't known.
    others: Vec<u32>,
}

/// Has the best place of each part of a block, by the second value. The parts are halves of
/// halves. The children of `i` are `2 * i` and `2 * i + 1`.
pub(super) struct Tree {
    size: usize,
    best: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl Tree {
    /// `ranks` is the place of each value among all, with the best one first.
    pub(super) fn new(ranks: &[u32]) -> Self {
        let size = ranks.len().next_power_of_two();
        let mut best = vec![NONE; 2 * size];
        for (i, slot) in best[size..].iter_mut().take(ranks.len()).enumerate() {
            *slot = i as u32;
        }
        let rank = |i: u32| ranks.get(i as usize).copied().unwrap_or(NONE);
        for i in (1..size).rev() {
            let (a, b) = (best[2 * i], best[2 * i + 1]);
            best[i] = if rank(b) < rank(a) { b } else { a };
        }
        Self { size, best }
    }

    /// Looks for a place within `range` that passes `test`. If the best place of a part
    /// fails `bound`, so does the whole part.
    pub(super) fn find(
        &self,
        range: &std::ops::Range<usize>,
        bound: &mut dyn FnMut(usize) -> Result<bool, Stop>,
        test: &mut dyn FnMut(usize) -> Result<bool, Stop>,
    ) -> Result<bool, Stop> {
        // The nodes to visit, each with a place in it that failed the test.
        let mut open = vec![(1, 0, self.size, NONE)];
        while let Some((node, from, to, mut failed)) = open.pop() {
            if to <= range.start || range.end <= from || self.best[node] == NONE {
                continue;
            }
            let best = self.best[node];
            if range.start <= from && to <= range.end && best != failed {
                if !bound(best as usize)? {
                    continue;
                }
                if test(best as usize)? {
                    return Ok(true);
                }
                failed = best;
            }
            if node < self.size {
                let middle = from + (to - from) / 2;
                open.push((2 * node + 1, middle, to, failed));
                open.push((2 * node, from, middle, failed));
            }
        }
        Ok(false)
    }
}

/// The first place of `0..len` where `before` no longer holds.
fn boundary(len: usize, mut before: impl FnMut(usize) -> Result<bool, Stop>) -> Result<usize, Stop> {
    let (mut from, mut to) = (0, len);
    while from < to {
        let middle = from + (to - from) / 2;
        if before(middle)? {
            from = middle + 1;
        } else {
            to = middle;
        }
    }
    Ok(from)
}

/// The order of one group, made once enough pairs were tested without it.
#[derive(Default)]
pub(super) struct Order {
    tested: AtomicUsize,
    started: AtomicBool,
    sorted: OnceLock<Option<Sorted>>,
}

/// The inner solutions, and one group of them.
#[derive(Clone, Copy)]
pub(super) struct Group<'g> {
    pub(super) rows: &'g [Row],
    pub(super) members: &'g [u32],
}

impl Order {
    pub(super) fn worthwhile(members: usize) -> bool {
        #[cfg(test)]
        if EAGER.get() {
            return true;
        }
        members >= MIN_ROWS
    }

    /// Does a solution of the group pass `test` together with `outer`?
    pub(super) fn find(
        &self,
        lookup: &Lookup,
        reader: &mut Reader,
        group: Group,
        outer: &Row,
        limits: &budget::Limits,
        test: &mut dyn FnMut(&Row, &Row) -> Result<bool, Stop>,
    ) -> Result<bool, Stop> {
        #[cfg(test)]
        if EAGER.get() && !self.started.swap(true, Relaxed) {
            let _ = self.sorted.set(Sorted::new(lookup, reader, group, limits)?);
        }
        if let Some(Some(sorted)) = self.sorted.get() {
            return sorted.find(lookup, reader, group, outer, test);
        }
        let mut tested = 0;
        let mut hit = false;
        for &i in group.members {
            tested += 1;
            if test(outer, &group.rows[i as usize])? {
                hit = true;
                break;
            }
        }
        let all = self.tested.fetch_add(tested, Relaxed).saturating_add(tested);
        // Another thread goes on without the order until it is there.
        if all >= group.members.len().saturating_mul(TESTS_PER_ROW) && !self.started.swap(true, Relaxed) {
            let _ = self.sorted.set(Sorted::new(lookup, reader, group, limits)?);
        }
        Ok(hit)
    }
}

impl Sorted {
    fn new(
        lookup: &Lookup,
        reader: &mut Reader,
        group: Group,
        limits: &budget::Limits,
    ) -> Result<Option<Self>, Stop> {
        let look = |i: usize| match i.is_multiple_of(POLL_ROWS).then(|| limits.why(0)).flatten() {
            Some(why) => Err(exceeded(why)),
            None => Ok(()),
        };
        let mut kinds: Vec<(Kind, Option<Kind>)> = Vec::new();
        let mut entries: Vec<(u32, Body, u32)> = Vec::new();
        let mut names = Vec::new();
        let mut others = Vec::new();
        let mut bytes = 0;
        for (n, &i) in group.members.iter().enumerate() {
            look(n)?;
            let row = &group.rows[i as usize];
            let first = reader.key(&lookup.key, row)?;
            let second = match &lookup.second {
                None => None,
                Some((key, _)) => match reader.key(key, row)? {
                    Read::Value(kind, _) => Some(kind),
                    // It has no order.
                    Read::Never | Read::Name(_) => continue,
                    Read::Other => {
                        others.push(i);
                        continue;
                    }
                },
            };
            match first {
                Read::Value(kind, body) => {
                    bytes += body.owned_bytes();
                    let kinds_of_row = (kind, second);
                    let kind = match kinds.iter().position(|k| *k == kinds_of_row) {
                        Some(kind) => kind,
                        None => {
                            kinds.push(kinds_of_row);
                            kinds.len() - 1
                        }
                    };
                    if kinds.len() > MAX_KINDS || bytes > MAX_TEXT {
                        return Ok(None);
                    }
                    entries.push((kind as u32, body, i));
                }
                Read::Name(Some(id)) => names.push((id, i)),
                Read::Never => {}
                Read::Name(None) | Read::Other => others.push(i),
            }
        }
        #[cfg(test)]
        SORTED.set(SORTED.get() + 1);
        let sort = |entries: &mut Vec<(u32, Body, u32)>| {
            sort_polled(entries, |a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)), limits)
                .map_err(|why| why.map_or_else(|| (None, String::new()), exceeded))
        };
        sort(&mut entries)?;
        names.sort_unstable();
        let mut blocks: Vec<Block> = Vec::new();
        for part in entries.chunk_by(|a, b| a.0 == b.0) {
            let (kind, second) = kinds[part[0].0 as usize].clone();
            blocks.push(Block {
                kind,
                second: second.map(|kind| (kind, Tree { size: 0, best: Vec::new() })),
                rows: part.iter().map(|e| e.2).collect(),
            });
        }
        drop(entries);
        let Some((key, bound)) = &lookup.second else {
            return Ok(Some(Self { blocks, names, others }));
        };
        for block in &mut blocks {
            let mut values: Vec<(u32, Body, u32)> = Vec::with_capacity(block.rows.len());
            for (n, &i) in block.rows.iter().enumerate() {
                look(n)?;
                match reader.key(key, &group.rows[i as usize])? {
                    Read::Value(_, body) => values.push((0, body, n as u32)),
                    _ => return Ok(None),
                }
            }
            sort(&mut values)?;
            let mut ranks = vec![0; values.len()];
            // The largest one is best if larger ones pass.
            let reversed = matches!(bound.passing, Passing::From(_));
            for (n, (.., at)) in values.iter().enumerate() {
                ranks[*at as usize] = if reversed { values.len() - 1 - n } else { n } as u32;
            }
            if let Some((_, tree)) = &mut block.second {
                *tree = Tree::new(&ranks);
            }
        }
        Ok(Some(Self { blocks, names, others }))
    }

    fn find(
        &self,
        lookup: &Lookup,
        reader: &mut Reader,
        group: Group,
        outer: &Row,
        test: &mut dyn FnMut(&Row, &Row) -> Result<bool, Stop>,
    ) -> Result<bool, Stop> {
        let row = |i: u32| &group.rows[i as usize];
        let any = |rows: &mut dyn Iterator<Item = u32>, test: &mut dyn FnMut(&Row, &Row) -> Result<bool, Stop>| {
            for i in rows {
                if test(outer, row(i))? {
                    return Ok(true);
                }
            }
            Ok::<_, Stop>(false)
        };
        // The kinds of the outer values. An IRI or a blank node only passes an equality.
        let mut kinds = Vec::with_capacity(lookup.bounds.len());
        let mut name = None;
        for bound in &lookup.bounds {
            let equal = matches!(bound.passing, Passing::Equal { .. });
            match reader.outer(bound, outer)? {
                Read::Value(kind, _) => kinds.push((kind, equal)),
                Read::Name(id) if equal => name = Some(id),
                Read::Never | Read::Name(_) => return Ok(false),
                Read::Other => return any(&mut group.members.iter().copied(), test),
            }
        }
        let mut second = None;
        if let Some((_, bound)) = &lookup.second {
            match reader.outer(bound, outer)? {
                Read::Value(kind, _) => second = Some(kind),
                Read::Never | Read::Name(_) => return Ok(false),
                Read::Other => return any(&mut group.members.iter().copied(), test),
            }
        }
        if any(&mut self.others.iter().copied(), test)? {
            return Ok(true);
        }
        if let Some(id) = name {
            let Some(id) = id else { return Ok(false) };
            let from = self.names.partition_point(|&(other, _)| other < id);
            let same = self.names[from..].iter().take_while(|&&(other, _)| other == id);
            return any(&mut same.map(|&(_, i)| i), test);
        }
        for block in &self.blocks {
            let fits = kinds.iter().all(|(kind, equal)| block.kind.fits(kind, *equal))
                && block.second.as_ref().is_none_or(|(kind, _)| second.as_ref().is_some_and(|s| kind.fits(s, false)));
            if fits && block.find(lookup, reader, group, outer, test)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Block {
    fn find(
        &self,
        lookup: &Lookup,
        reader: &mut Reader,
        group: Group,
        outer: &Row,
        test: &mut dyn FnMut(&Row, &Row) -> Result<bool, Stop>,
    ) -> Result<bool, Stop> {
        let row = |place: usize| &group.rows[self.rows[place] as usize];
        // Whether a place is on the right side of one end of the range.
        let after = |bound: &Bound, reader: &mut Reader, place: usize| match &bound.passing {
            Passing::From(e) => reader.holds(e, outer, row(place)),
            Passing::Equal { less, .. } => reader.holds(less, outer, row(place)).map(|less| !less),
            Passing::To(_) => Ok(true),
        };
        let before = |bound: &Bound, reader: &mut Reader, place: usize| match &bound.passing {
            Passing::To(e) => reader.holds(e, outer, row(place)),
            Passing::Equal { greater, .. } => reader.holds(greater, outer, row(place)).map(|greater| !greater),
            Passing::From(_) => Ok(true),
        };
        let mut range = 0..self.rows.len();
        let starts = lookup.bounds.iter().any(|b| !matches!(b.passing, Passing::To(_)));
        let ends = lookup.bounds.iter().any(|b| !matches!(b.passing, Passing::From(_)));
        if starts && (ends || self.second.is_some()) {
            for bound in &lookup.bounds {
                if !matches!(bound.passing, Passing::To(_)) {
                    let from = boundary(self.rows.len(), |i| after(bound, reader, i).map(|after| !after))?;
                    range.start = range.start.max(from);
                }
            }
        }
        if let (Some((_, tree)), Some((_, bound))) = (&self.second, &lookup.second) {
            for bound in &lookup.bounds {
                if !matches!(bound.passing, Passing::From(_)) {
                    let to = boundary(self.rows.len(), |i| before(bound, reader, i))?;
                    range.end = range.end.min(to);
                }
            }
            let (Passing::From(e) | Passing::To(e)) = &bound.passing else {
                return Ok(false);
            };
            return tree.find(&range, &mut |i| reader.holds(e, outer, row(i)), &mut |i| test(outer, row(i)));
        }
        // From the end that passes, until a comparison of the order fails.
        while !range.is_empty() {
            let place = if ends { range.start } else { range.end - 1 };
            if test(outer, row(place))? {
                return Ok(true);
            }
            for bound in &lookup.bounds {
                if !(if ends { before(bound, reader, place)? } else { after(bound, reader, place)? }) {
                    return Ok(false);
                }
            }
            if ends {
                range.start += 1;
            } else {
                range.end -= 1;
            }
        }
        Ok(false)
    }
}

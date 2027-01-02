//! ORDER BY uses one integer key per row for each stored or computed column.
//!
//! The general sort in `modifiers` builds every key of every row and compares through them.
//! Here each column gets a `u64` that never contradicts the full comparison: a smaller key
//! means the term sorts no later. Only the rows of a run with equal keys have their values
//! read, once each, and a later column is compared only for rows that still tie on the earlier
//! ones. With a row limit, the rows past the cutoff are dropped before the others are sorted.
//!
//! The order is exactly that of [`cmp_sort_cells`], with ties kept in input order.
use super::borrowed::Computed;
use super::modifiers::reorder_rows;
use super::*;
use sparq_core::temporal::TemporalKind;
use sparq_substrate::numeric::cmp_decimal_parts;

/// Below this many rows the general path has little to gain.
const MIN_ROWS: usize = 256;

/// Rows handled between two looks at the query's deadline.
const POLL_ROWS: usize = 1 << 14;

/// Sorting key ranks, in the order `cmp_sort_cells` ranks classes and literal kinds.
const BLANK: u64 = 1;
const IRI: u64 = 2;
const LITERAL: u64 = 3;
const NUMERIC: u64 = LITERAL + LiteralKind::Numeric as u64;
const STRING: u64 = LITERAL + LiteralKind::String as u64;
const LANG: u64 = LITERAL + LiteralKind::Lang as u64;
const OTHER_TIME: u64 = LITERAL + LiteralKind::OtherTime as u64;
const OTHER: u64 = LITERAL + LiteralKind::Other as u64;
const BODY: u32 = 60;

/// A row's key and its number.
type Entry = (u64, u32);

/// A text as it is stored, in two pieces.
pub(super) type Text<'a> = [&'a [u8]; 2];

/// The start and length of a run of rows that tie on every column so far.
type Run = (u32, u32);

/// The sign, the integer digits and the fraction digits of a number.
type Digits<'a> = (bool, &'a str, &'a str);

/// Why a sort stopped early: the query's budget, or `None` at a term that has no key.
pub(super) type Stop = Option<crate::BudgetExceeded>;

/// What decides the order of two terms of one rank.
enum Body<'a> {
    Unbound,
    Number(f64),
    Time(ExactTemporal<'a>),
    OtherTime(OtherTime<'a>),
    Text(Text<'a>),
}

/// Stored columns stay in the input table. Computed columns retain the exact value of each row.
enum Source<'a> {
    Stored(usize),
    Computed(Vec<Computed<'a>>),
}

#[derive(Clone, Copy)]
enum Cell<'a> {
    Id(Id),
    Computed(&'a Computed<'a>),
}

impl Cell<'_> {
    /// Skip a run only if equality is certain. Equal floating images can hide different digits.
    fn same(self, other: Self) -> bool {
        match (self, other) {
            (Cell::Id(a), Cell::Id(b)) => a == b,
            (Cell::Computed(Computed::Value(a)), Cell::Computed(Computed::Value(b))) => {
                match (a, b) {
                    (Value::Num(Num::Int(x)), Value::Num(Num::Int(y))) => x == y,
                    (Value::Unbound | Value::Error, Value::Unbound | Value::Error) => true,
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

struct Column<'a> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    rows: &'a [Row],
    source: &'a Source<'a>,
    desc: bool,
    /// For each rank, the leading bytes most of the column's texts share. They would fill the
    /// key without telling rows apart.
    shared: [Vec<u8>; OTHER as usize + 1],
}

/// The bytes that at least the middle half of `texts` start with.
pub(super) fn shared_prefix(texts: &mut [Text]) -> Vec<u8> {
    texts.sort_unstable_by(|a, b| cmp_joined(*a, *b));
    let middle = &texts[texts.len() / 4..texts.len() - texts.len() / 4];
    let (Some(first), Some(last)) = (middle.first(), middle.last()) else { return Vec::new() };
    // The texts between two in sorted order share whatever those two share.
    let pairs = first.iter().copied().flatten().zip(last.iter().copied().flatten());
    pairs.take_while(|(a, b)| a == b).map(|(a, _)| *a).collect()
}

/// The first bytes of the text after `shared`, or an end of the range for a text that does
/// not start with it.
fn text_key(shared: &[u8], [head, tail]: Text) -> u64 {
    const END: u64 = (1 << BODY) - 1;
    let (a, b) = shared.split_at(shared.len().min(head.len()));
    let split = b.len().min(tail.len());
    match (head[..a.len()].cmp(a), tail[..split].cmp(b)) {
        (Ordering::Equal, Ordering::Equal) => {}
        (Ordering::Less, _) | (Ordering::Equal, Ordering::Less) => return 0,
        _ => return END,
    }
    let mut key = [0; 8];
    for (slot, &byte) in key.iter_mut().zip(head[a.len()..].iter().chain(&tail[split..])) {
        *slot = byte;
    }
    u64::from_be_bytes(key) >> (64 - BODY)
}

impl<'a> Column<'a> {
    fn new(
        graph: &'a Graph,
        local: &'a LocalVocab<'a>,
        rows: &'a [Row],
        source: &'a Source<'a>,
        desc: bool,
    ) -> Self {
        let mut column = Column {
            graph,
            local,
            rows,
            source,
            desc,
            shared: Default::default(),
        };
        // Any choice of shared bytes keeps the keys in order, so a sample will do.
        let mut texts: [Vec<Text>; OTHER as usize + 1] = Default::default();
        for row in (0..rows.len()).step_by(rows.len().div_ceil(64).max(1)) {
            if let Some((rank, Body::Text(text))) = column.read(column.cell(row as u32)) {
                texts[rank as usize].push(text);
            }
        }
        column.shared = texts.map(|mut texts| shared_prefix(&mut texts));
        column
    }

    fn cell(&self, row: u32) -> Cell<'a> {
        match self.source {
            Source::Stored(col) => Cell::Id(self.rows[row as usize][*col]),
            Source::Computed(values) => Cell::Computed(&values[row as usize]),
        }
    }

    fn key(&self, row: u32) -> Option<u64> {
        let key = self.cell_key(self.cell(row))?;
        Some(if self.desc { !key } else { key })
    }

    /// Never decreases along the order of `cmp_sort_cells`.
    fn cell_key(&self, cell: Cell<'a>) -> Option<u64> {
        let (rank, body) = self.read(cell)?;
        let body = match body {
            Body::Unbound => 0,
            Body::Number(f) => number_key(f) >> (64 - BODY),
            Body::Time(t) => temporal_key(&t),
            Body::OtherTime(t) => t.sort_key(BODY),
            Body::Text(text) => text_key(&self.shared[rank as usize], text),
        };
        Some(rank << BODY | body)
    }

    /// A computed or query-local term needs no dictionary lookup.
    fn term(&self, cell: Cell<'a>) -> Option<&'a Term> {
        match cell {
            Cell::Id(id) => is_local(id).then(|| self.local.term(id)),
            Cell::Computed(Computed::Value(Value::Term(term))) => Some(term),
            Cell::Computed(_) => None,
        }
    }

    /// Return the rank and tie breaker, or decline a cell without a key.
    fn read(&self, cell: Cell<'a>) -> Option<(u64, Body<'a>)> {
        #[cfg(test)]
        READS.set(READS.get() + 1);
        let id = match cell {
            Cell::Id(NO_ID) | Cell::Computed(Computed::Value(Value::Unbound | Value::Error)) => {
                return Some((0, Body::Unbound))
            }
            Cell::Computed(Computed::Text(text, lang)) => {
                return Some((
                    if lang.is_some() { LANG } else { STRING },
                    Body::Text([text.as_bytes(), &[]]),
                ))
            }
            Cell::Computed(Computed::Iri(iri)) => {
                return Some((IRI, Body::Text([iri.as_bytes(), &[]])))
            }
            Cell::Computed(Computed::Value(Value::Num(n))) => {
                return Some((NUMERIC, Body::Number(n.f64())))
            }
            Cell::Computed(Computed::Value(Value::Bool(_))) => return None,
            Cell::Computed(Computed::Value(Value::Term(_))) => NO_ID,
            Cell::Id(id) => id,
        };
        let term = self.term(cell);
        let (value, datatype, tagged) = if let Some(term) = term {
            match term {
                Term::NamedNode(n) => return Some((IRI, Body::Text([n.as_str().as_bytes(), &[]]))),
                Term::BlankNode(b) => return Some((BLANK, Body::Text([b.as_str().as_bytes(), &[]]))),
                Term::Literal(l) => (l.value(), l.datatype().as_str(), l.language().is_some()),
                Term::Triple(_) => return None,
            }
        } else {
            if let Some(f) = self.graph.numeric_value(id) {
                return Some((NUMERIC, Body::Number(f)));
            }
            match self.graph.dict().term_parts(id) {
                dict::TermParts::Iri { prefix, suffix } => {
                    return Some((IRI, Body::Text([prefix.as_bytes(), suffix.as_bytes()])))
                }
                dict::TermParts::Blank(label) => return Some((BLANK, Body::Text([label.as_bytes(), &[]]))),
                dict::TermParts::Lit { value, datatype, lang } => (value, datatype, lang.is_some()),
                dict::TermParts::Triple(_) => return None,
            }
        };
        let text = Body::Text([value.as_bytes(), &[]]);
        if tagged {
            return Some((LANG, text));
        }
        if datatype == xsd::STRING.as_str() {
            return Some((STRING, text));
        }
        if datatype == xsd::BOOLEAN.as_str() {
            return None;
        }
        let time = match term {
            Some(_) => ExactTemporal::of_lit(value, datatype),
            None => temporal_of_id(self.graph, id),
        };
        if let Some(t) = time {
            let kind = match t.kind {
                TemporalKind::DateTime => LiteralKind::DateTime,
                TemporalKind::Date => LiteralKind::Date,
            };
            return Some((LITERAL + kind as u64, Body::Time(t)));
        }
        if let Some(t) = OtherTime::of_lit(value, datatype) {
            return Some((OTHER_TIME, Body::OtherTime(t)));
        }
        // Numbers outside the cache still need a numeric key. Invalid literals keep their text.
        let stored;
        let value = match cell {
            Cell::Computed(Computed::Value(value)) => value,
            Cell::Computed(_) => unreachable!("text already has a key"),
            Cell::Id(id) => {
                stored = sort_cell_term(self.graph, self.local, id);
                &stored
            }
        };
        if value.literal_kind() == LiteralKind::Numeric {
            return Some((NUMERIC, Body::Number(value.as_f64().unwrap_or(f64::NAN))));
        }
        Some((OTHER, text))
    }

    /// Sorts rows whose keys are equal by the values behind them, each read once.
    fn sort_ties(&self, entries: &mut [Entry], sort: Sort, start: u32, ties: &mut Vec<Run>) -> Result<(), Stop> {
        // Often it is one term that repeats, and the rows already are in input order.
        let first = self.cell(entries[0].1);
        if entries[1..].iter().all(|e| self.cell(e.1).same(first)) {
            if !sort.last {
                ties.push((start, entries.len() as u32));
            }
            return Ok(());
        }
        // Equal keys mean equal ranks.
        let body = |row| self.read(self.cell(row)).map(|(_, body)| body).ok_or(None);
        match body(entries[0].1)? {
            Body::Unbound => unreachable!("one value"),
            Body::Time(_) => {
                let times = read_all(entries, sort.limits, |row| match body(row)? {
                    Body::Time(t) => Ok(t),
                    _ => Err(None),
                })?;
                self.sort_values(entries, times, |a, b| ExactTemporal::compare_total(*a, *b), sort, start, ties)
            }
            Body::OtherTime(_) => {
                let times = read_all(entries, sort.limits, |row| match body(row)? {
                    Body::OtherTime(t) => Ok(t),
                    _ => Err(None),
                })?;
                self.sort_values(entries, times, |a, b| OtherTime::compare_total(*a, *b), sort, start, ties)
            }
            Body::Text(_) => {
                let text = |row| match body(row)? {
                    Body::Text(text) => Ok(text),
                    _ => Err(None),
                };
                // The bytes this run shares are new ones. A few rows are quicker to compare
                // than to measure.
                let mut shared = Vec::new();
                if entries.len() >= 64 {
                    let step = entries.len().div_ceil(64);
                    let sample: Result<Vec<Text>, Stop> = entries.iter().step_by(step).map(|e| text(e.1)).collect();
                    shared = shared_prefix(&mut sample?);
                }
                let texts = read_all(entries, sort.limits, |row| {
                    let text = text(row)?;
                    Ok((text_key(&shared, text), self.cell(row), text))
                })?;
                let cmp = |a: &(u64, Cell, Text), b: &(u64, Cell, Text)| {
                    a.0.cmp(&b.0).then_with(|| {
                        if a.1.same(b.1) {
                            Ordering::Equal
                        } else {
                            cmp_joined(a.2, b.2)
                        }
                    })
                };
                self.sort_values(entries, texts, cmp, sort, start, ties)
            }
            Body::Number(_) if matches!(self.source, Source::Computed(_)) => {
                // The exact integer or decimal is still in the value. Only a floating tie
                // needs the same exact comparison as the general sort.
                let numbers = read_all(entries, sort.limits, |row| match self.cell(row) {
                    Cell::Computed(Computed::Value(value)) => {
                        Ok((value.as_f64().ok_or(None)?, value))
                    }
                    _ => Err(None),
                })?;
                let cmp = |(x, a): &(f64, &Value), (y, b): &(f64, &Value)| {
                    number_key(*x)
                        .cmp(&number_key(*y))
                        .then_with(|| a.exact_cmp(b).unwrap_or(Ordering::Equal))
                };
                self.sort_values(entries, numbers, cmp, sort, start, ties)
            }
            Body::Number(_) => {
                let numbers = read_all(entries, sort.limits, |row| match body(row)? {
                    Body::Number(f) => Ok((f, self.digits(self.cell(row)))),
                    _ => Err(None),
                })?;
                self.sort_values(entries, numbers, cmp_numbers, sort, start, ties)
            }
        }
    }

    /// Sorts the rows of a run by their values.
    fn sort_values<T: Send + Sync>(
        &self,
        entries: &mut [Entry],
        mut values: Vec<(T, u32)>,
        cmp: impl Fn(&T, &T) -> Ordering + Sync,
        sort: Sort,
        start: u32,
        ties: &mut Vec<Run>,
    ) -> Result<(), Stop> {
        let cmp = |a: &(T, u32), b: &(T, u32)| {
            #[cfg(test)]
            COMPARISONS.set(COMPARISONS.get() + 1);
            let order = cmp(&a.0, &b.0);
            if self.desc {
                order.reverse()
            } else {
                order
            }
        };
        let total = |a: &(T, u32), b: &(T, u32)| cmp(a, b).then_with(|| a.1.cmp(&b.1));
        let limit = sort.limit - start as usize;
        // A later column still has to choose among the rows that tie with the last one kept.
        let kept = if !sort.last {
            keep_first(&mut values, limit, cmp)
        } else if limit < values.len() {
            // Row numbers break every tie, so nothing ties with the last one.
            values.select_nth_unstable_by(limit - 1, total);
            &mut values[..limit]
        } else {
            &mut values
        };
        sort_polled(kept, total, sort.limits)?;
        for (e, (_, row)) in entries.iter_mut().zip(kept.iter()) {
            e.1 = *row;
        }
        if !sort.last {
            push_runs(kept, |a, b| cmp(a, b) == Ordering::Equal, start, ties);
        }
        Ok(())
    }

    /// The digits of an integer or decimal that its float may round away. A small integer and
    /// a float or double have none: the float is their value.
    fn digits(&self, cell: Cell<'a>) -> Option<Digits<'a>> {
        let (value, datatype) = match (self.term(cell), cell) {
            (Some(Term::Literal(l)), _) => (l.value(), l.datatype().as_str()),
            (None, Cell::Id(id)) if !dict::is_inline(id) => match self.graph.dict().term_parts(id) {
                dict::TermParts::Lit { value, datatype, .. } => (value, datatype),
                _ => return None,
            },
            _ => return None,
        };
        let rounded = datatype == xsd::DOUBLE.as_str() || datatype == xsd::FLOAT.as_str();
        if rounded { None } else { split_decimal(value) }
    }
}

/// Orders numbers by their floats, and exactly where those are equal.
fn cmp_numbers((f, x): &(f64, Option<Digits>), (g, y): &(f64, Option<Digits>)) -> Ordering {
    number_key(*f).cmp(&number_key(*g)).then_with(|| match (*x, *y) {
        (Some(x), Some(y)) => cmp_decimal_parts(x, y),
        (Some(x), None) => cmp_with_float(x, *g),
        (None, Some(y)) => cmp_with_float(y, *f).reverse(),
        (None, None) => Ordering::Equal,
    })
}

fn cmp_with_float(x: Digits, f: f64) -> Ordering {
    if f.is_infinite() {
        // No integer or decimal is infinite, whatever it rounds to.
        return if f > 0.0 { Ordering::Less } else { Ordering::Greater };
    }
    let exact = f64_exact_decimal(f);
    let digits = exact.as_deref().and_then(split_decimal);
    digits.map_or(Ordering::Equal, |digits| cmp_decimal_parts(x, digits))
}

/// What holds for every run of one column.
#[derive(Clone, Copy)]
struct Sort<'l> {
    /// The number of rows, from the start of the table, that need to end up in their place.
    limit: usize,
    limits: &'l budget::Limits,
    /// Whether no later column follows, so that ties keep their input order.
    last: bool,
}

/// Reads something of every row, next to the row's number.
///
/// Reading a date or a number looks at the limits of the thread it runs on, so the workers here and
/// below take on the query's. They evaluate no expressions and need nothing else of its state.
fn read_all<T: Send>(
    entries: &[Entry],
    #[cfg_attr(not(feature = "parallel"), allow(unused_variables))] limits: &budget::Limits,
    read: impl Fn(u32) -> Result<T, Stop> + Sync,
) -> Result<Vec<(T, u32)>, Stop> {
    let read = |e: &Entry| Ok((read(e.1)?, e.1));
    #[cfg(feature = "parallel")]
    if entries.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        return entries.par_iter().map_init(|| budget::worker_install(limits, 0), |_, e| read(e)).collect();
    }
    entries.iter().map(read).collect()
}

/// Adds the runs of more than one item to `runs`.
fn push_runs<T>(items: &[T], same: impl Fn(&T, &T) -> bool, mut start: u32, runs: &mut Vec<Run>) {
    for run in items.chunk_by(same) {
        let len = run.len() as u32;
        if len > 1 {
            runs.push((start, len));
        }
        start += len;
    }
}

/// Whether the term can take part. Booleans, and the triple terms that may hold one, have no
/// key: only the general path compares them.
fn has_key(graph: &Graph, local: &LocalVocab, id: Id) -> bool {
    if id == NO_ID || dict::is_inline(id) {
        return true;
    }
    if is_local(id) {
        return term_has_key(local.term(id));
    }
    match graph.dict().term_parts(id) {
        dict::TermParts::Lit { datatype, .. } => datatype != xsd::BOOLEAN.as_str(),
        dict::TermParts::Triple(_) => false,
        _ => true,
    }
}

fn term_has_key(term: &Term) -> bool {
    match term {
        Term::Literal(l) => l.datatype() != xsd::BOOLEAN,
        Term::Triple(_) => false,
        _ => true,
    }
}

/// Compares two texts that are each stored in two pieces, a slice at a time.
pub(super) fn cmp_joined([p, s]: [&[u8]; 2], [q, t]: [&[u8]; 2]) -> Ordering {
    let shared = p.len().min(q.len());
    p[..shared].cmp(&q[..shared]).then_with(|| {
        // At least one head is used up. The rest of the other lines up with the first tail.
        let (p, q) = (&p[shared..], &q[shared..]);
        let (a, b) = (s.len().min(q.len()), t.len().min(p.len()));
        (p, &s[..a]).cmp(&(&t[..b], q)).then_with(|| s[a..].cmp(&t[b..]))
    })
}

/// The value's position on the number line, `NaN` first and both zeros together.
fn number_key(f: f64) -> u64 {
    match f.to_bits() {
        _ if f.is_nan() => 0,
        bits if f < 0.0 => !bits,
        bits => bits | 1 << 63,
    }
}

fn temporal_key(t: &ExactTemporal<'_>) -> u64 {
    const HALF: i128 = 1 << (BODY - 1);
    (t.timeline.whole_micros().clamp(-HALF, HALF - 1) + HALF) as u64
}

/// Moves the first `limit` items in the order of `cmp`, and all that tie with the last of
/// them, to the front.
fn keep_first<T>(items: &mut [T], limit: usize, cmp: impl Fn(&T, &T) -> Ordering) -> &mut [T] {
    if limit >= items.len() {
        return items;
    }
    items.select_nth_unstable_by(limit - 1, &cmp);
    let mut kept = limit;
    for i in limit..items.len() {
        if cmp(&items[i], &items[limit - 1]) == Ordering::Equal {
            items.swap(i, kept);
            kept += 1;
        }
    }
    &mut items[..kept]
}

fn poll(limits: &budget::Limits) -> Result<(), Stop> {
    limits.why(0).map_or(Ok(()), |why| Err(Some(why)))
}

/// Sorts by a total order. A long sort goes piece by piece, looking at the deadline between
/// them, and ends by merging the sorted pieces.
pub(super) fn sort_polled<T: Send>(
    items: &mut [T],
    cmp: impl Fn(&T, &T) -> Ordering + Sync,
    limits: &budget::Limits,
) -> Result<(), Stop> {
    if items.len() < 2 * POLL_ROWS {
        items.sort_unstable_by(cmp);
        return Ok(());
    }
    let sort_piece = |piece: &mut [T]| {
        poll(limits)?;
        piece.sort_unstable_by(&cmp);
        Ok::<_, Stop>(())
    };
    #[cfg(feature = "parallel")]
    if items.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        items.par_chunks_mut(POLL_ROWS).try_for_each(sort_piece)?;
        poll(limits)?;
        items.par_sort_by(&cmp);
        return Ok(());
    }
    items.chunks_mut(POLL_ROWS).try_for_each(sort_piece)?;
    poll(limits)?;
    items.sort_by(cmp);
    Ok(())
}

/// Gives every row of a run its key and sorts the run by it. The rows that `sort` cuts off are
/// left behind the others, in no order.
fn sort_keys(entries: &mut [Entry], column: &Column, sort: Sort, start: u32, ties: &mut Vec<Run>) -> Result<(), Stop> {
    let set_key = |e: &mut Entry| column.key(e.1).map(|key| e.0 = key);
    #[cfg(feature = "parallel")]
    let keyed = if entries.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        entries.par_iter_mut().try_for_each_init(|| budget::worker_install(sort.limits, 0), |_, e| set_key(e))
    } else {
        entries.iter_mut().try_for_each(set_key)
    };
    #[cfg(not(feature = "parallel"))]
    let keyed = entries.iter_mut().try_for_each(set_key);
    keyed.ok_or(None)?;
    let entries = keep_first(entries, sort.limit - start as usize, |a, b| a.0.cmp(&b.0));
    sort_polled(entries, Entry::cmp, sort.limits)?;
    push_runs(entries, |a, b| a.0 == b.0, start, ties);
    Ok(())
}

/// Calls `visit` for each run, with its start and a list for the runs of ties it leaves.
fn for_runs(
    entries: &mut [Entry],
    runs: &[Run],
    limits: &budget::Limits,
    visit: impl Fn(u32, &mut [Entry], &mut Vec<Run>) -> Result<(), Stop> + Sync,
) -> Result<Vec<Run>, Stop> {
    // Reading the clock for every short run would cost more than sorting it.
    let polled = |(mut ties, mut seen): (Vec<Run>, usize), (start, run): (u32, &mut [Entry])| {
        seen += run.len();
        if seen >= POLL_ROWS {
            seen = 0;
            poll(limits)?;
        }
        visit(start, run, &mut ties)?;
        Ok((ties, seen))
    };
    let mut rest = entries;
    let mut end = 0;
    let mut slices = runs.iter().map(|&(start, len)| {
        let (run, after) = std::mem::take(&mut rest)[(start - end) as usize..].split_at_mut(len as usize);
        rest = after;
        end = start + len;
        (start, run)
    });
    #[cfg(feature = "parallel")]
    if runs.len() > 1 && runs.iter().map(|run| run.1 as usize).sum::<usize>() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        return slices
            .collect::<Vec<_>>()
            .into_par_iter()
            .map_init(|| budget::worker_install(limits, 0), |_, run| run)
            .try_fold(Default::default, polled)
            .map(|done| done.map(|(ties, _)| ties))
            .try_reduce(Vec::new, |mut a, mut b| {
                a.append(&mut b);
                Ok(a)
            });
    }
    slices.try_fold(Default::default(), polled).map(|(ties, _)| ties)
}

/// Sort the rows or select the first `limit` in order. Leave expressions that can return
/// a boolean or a different value on each call to the general evaluator. Each row counts as
/// `cost` rows while a computed key is made.
pub(super) fn try_order_ids(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    order: &[(bool, CompiledExpr)],
    cost: usize,
    limit: Option<usize>,
) -> Result<bool, String> {
    // The computed keys end with the sort, or with the attempt.
    let held = local.strings.mark();
    let sorted = order_ids(graph, local, b, order, cost, limit);
    local.strings.reset(held);
    sorted
}

fn order_ids(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    order: &[(bool, CompiledExpr)],
    cost: usize,
    limit: Option<usize>,
) -> Result<bool, String> {
    let n = b.rows.len();
    if n < MIN_ROWS || limit == Some(0) || u32::try_from(n).is_err() || budget::evaluation_capacity_active() {
        return Ok(false);
    }
    // A column that is never bound, or that an earlier key has settled, orders nothing.
    let mut keys = SmallVec::<[(&CompiledExpr, bool); 4]>::new();
    let mut stored = SmallVec::<[usize; 4]>::new();
    let mut seen = FxHashSet::default();
    for (desc, e) in order {
        match e {
            CompiledExpr::Var(Some(col)) if !seen.insert(*col) => continue,
            CompiledExpr::Var(Some(col)) => stored.push(*col),
            CompiledExpr::Var(None) => continue,
            e if computed::order_key(e) => {}
            _ => return Ok(false),
        }
        keys.push((e, *desc));
    }
    // For a stored-only sort the first column checks itself as it makes its keys. If a
    // computed column follows, check even the first column before doing any evaluation.
    let computed = keys.len() - stored.len();
    let check = if computed == 0 {
        stored.get(1..).unwrap_or_default()
    } else {
        &stored
    };
    if !all_have_keys(graph, local, &b.rows, check)? {
        return Ok(false);
    }
    let Some(cols) = budget::with_computed_scratch(computed != 0, || {
        let mut bytes = None;
        if computed != 0 && budget::replanned() {
            budget::check_with_width(n, 1)?;
            let slots = computed
                .saturating_mul(n)
                .saturating_mul(size_of::<Computed>());
            bytes = Some(slots);
            budget::charge_scratch(slots);
            budget::check(0)?;
        }
        let mut cols = Vec::with_capacity(keys.len());
        for (e, desc) in keys {
            let source = match e {
                CompiledExpr::Var(Some(col)) => Source::Stored(*col),
                e => {
                    let Some(values) = evaluate_column(graph, local, b, e, cost, &mut bytes)? else {
                        return Ok(None);
                    };
                    Source::Computed(values)
                }
            };
            cols.push((source, desc));
        }
        Ok(Some(cols))
    })?
    else {
        return Ok(false);
    };
    let limit = limit.unwrap_or(n).min(n);
    let mut entries: Vec<Entry> = (0..n as u32).map(|i| (0, i)).collect();
    match sort_columns(graph, local, &b.rows, &cols, &mut entries, limit) {
        Ok(()) => {}
        Err(None) => return Ok(false),
        Err(Some(why)) => return Err(budget::worker_error(why)),
    }
    entries.truncate(limit);
    reorder_rows(b, entries.into_iter().map(|(_, i)| ((), i as usize)).collect());
    Ok(true)
}

fn all_have_keys(
    graph: &Graph,
    local: &LocalVocab,
    rows: &[Row],
    cols: &[usize],
) -> Result<bool, String> {
    if cols.is_empty() {
        return Ok(true);
    }
    let limits = budget::snapshot();
    let check = |block: &[Row]| {
        poll(&limits)?;
        block
            .iter()
            .all(|row| cols.iter().all(|&col| has_key(graph, local, row[col])))
            .then_some(())
            .ok_or(None)
    };
    #[cfg(feature = "parallel")]
    let checked = if rows.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        rows.par_chunks(computed::BLOCK).try_for_each(check)
    } else {
        rows.chunks(computed::BLOCK).try_for_each(check)
    };
    #[cfg(not(feature = "parallel"))]
    let checked = rows.chunks(computed::BLOCK).try_for_each(check);
    match checked {
        Ok(()) => Ok(true),
        Err(None) => Ok(false),
        Err(Some(why)) => Err(budget::worker_error(why)),
    }
}

fn evaluate_column<'a>(
    graph: &'a Graph,
    local: &LocalVocab,
    b: &Bindings,
    e: &'a CompiledExpr,
    cost: usize,
    bytes: &mut Option<usize>,
) -> Result<Option<Vec<Computed<'a>>>, String> {
    let eval = |row: &Row| eval_computed(graph, local, b, row, e);
    let mut values = Vec::with_capacity(b.rows.len());
    let taken = computed::evaluate(&b.rows, cost, eval, &local.strings, bytes, |value, live| {
        // A later column might never see this row during the sort, even if it has no key.
        match &value {
            Computed::Value(Value::Bool(_)) => return Ok(false),
            Computed::Value(Value::Term(t)) if !term_has_key(t) => return Ok(false),
            _ => {}
        }
        if let Some(bytes) = live {
            *bytes = bytes.saturating_add(value.heap_bytes());
        }
        local.strings.hold_bytes(value.counted_bytes())?;
        values.push(value);
        Ok(true)
    })?;
    Ok(taken.then_some(values))
}

/// Only rows that still tie need the next column.
fn sort_columns(
    graph: &Graph,
    local: &LocalVocab,
    rows: &[Row],
    cols: &[(Source, bool)],
    entries: &mut [Entry],
    limit: usize,
) -> Result<(), Stop> {
    let limits = &budget::snapshot();
    let mut runs: Vec<Run> = vec![(0, entries.len() as u32)];
    for (i, (source, desc)) in cols.iter().enumerate() {
        if runs.is_empty() {
            break;
        }
        poll(limits)?;
        let column = Column::new(graph, local, rows, source, *desc);
        let sort = Sort { limit, limits, last: i + 1 == cols.len() };
        let ties = for_runs(entries, &runs, limits, |start, run, ties| sort_keys(run, &column, sort, start, ties))?;
        runs = for_runs(entries, &ties, limits, |start, run, ties| column.sort_ties(run, sort, start, ties))?;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Comparisons of values, and terms read, on this thread.
    pub(super) static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn term_key_for_test(graph: &Graph, local: &LocalVocab, rows: &[Row], id: Id) -> Option<u64> {
    Column::new(graph, local, rows, &Source::Stored(0), false).cell_key(Cell::Id(id))
}

/// Check the runtime guard independently of the static restriction on result types.
#[cfg(test)]
#[test]
fn a_computed_boolean_or_triple_cannot_be_hidden_in_a_later_key() {
    let graph = Graph::load_str(
        "<urn:s> <urn:p> true, <<( <urn:x> <urn:p> 1 )>> .",
        "turtle",
    )
    .unwrap();
    let local = LocalVocab::for_dataset(&graph);
    let mut b = Bindings::unsorted(
        vec![Variable::new_unchecked("x")],
        vec![Row::from_slice(&[NO_ID]); 300],
    );
    let read = |b: &Bindings, e| {
        evaluate_column(&graph, &local, b, &e, 1, &mut None)
            .unwrap()
            .is_some()
    };
    assert!(read(&b, CompiledExpr::Var(Some(0))));
    assert!(!read(&b, CompiledExpr::BoundCol(Some(0))));
    #[cfg(feature = "parallel")]
    b.rows.resize(PAR_THRESHOLD, Row::from_slice(&[NO_ID]));
    for t in graph.iter_ids() {
        b.rows.last_mut().unwrap()[0] = t[2];
        assert!(!read(&b, CompiledExpr::Var(Some(0))));
    }
}

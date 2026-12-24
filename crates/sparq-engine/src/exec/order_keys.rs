//! ORDER BY on plain variables, sorted by one integer per row and column.
//!
//! The general sort in `modifiers` builds every key of every row and compares through them.
//! Here each column gets a `u64` that never contradicts the full comparison: a smaller key
//! means the term sorts no later. Only rows with equal keys compare their terms, and a later
//! column is read only for rows that still tie on the earlier ones. With a row limit, the
//! rows whose first key is past the cutoff are dropped before anything else happens.
//!
//! The order is exactly that of [`cmp_sort_cells`], with ties kept in input order.
use super::modifiers::reorder_rows;
use super::*;
use sparq_core::temporal::TemporalKind;

/// Below this many rows the general path has little to gain.
const MIN_ROWS: usize = 256;

/// Rows sorted between two looks at the query's deadline.
const POLL_ROWS: usize = 1 << 12;

/// Sorting key ranks, in the order `cmp_sort_cells` ranks classes and literal kinds.
const IRI: u64 = 2;
const LITERAL: u64 = 3;
const NUMERIC: u64 = LITERAL + LiteralKind::Numeric as u64;
const STRING: u64 = LITERAL + LiteralKind::String as u64;
const BODY: u32 = 60;

type Entry = (u64, u32);

struct Column<'a> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    rows: &'a [Row],
    col: Option<usize>,
    desc: bool,
    /// The leading bytes most of the column's IRIs (or plain strings) share. They would fill
    /// the key without telling rows apart.
    iri: Vec<u8>,
    string: Vec<u8>,
}

/// The first eight bytes of the text after `shared`, or an end of the range for a text that
/// does not start with it.
fn text_key(shared: &[u8], head: &[u8], tail: &[u8]) -> u64 {
    const END: u64 = (1 << BODY) - 1;
    let mut rest = head.iter().chain(tail);
    for &byte in shared {
        match rest.next() {
            Some(&b) if b == byte => {}
            Some(&b) if b > byte => return END,
            _ => return 0,
        }
    }
    let mut key = [0; 8];
    for (slot, &byte) in key.iter_mut().zip(rest) {
        *slot = byte;
    }
    u64::from_be_bytes(key) >> (64 - BODY)
}

/// Appends a term's text to `out`.
fn text(graph: &Graph, id: Id, out: &mut Vec<u8>) -> Option<u64> {
    match graph.dict().term_parts(id) {
        dict::TermParts::Iri { prefix, suffix } => {
            out.extend_from_slice(prefix.as_bytes());
            out.extend_from_slice(suffix.as_bytes());
            Some(IRI)
        }
        dict::TermParts::Lit { value, datatype, lang: None } if datatype == xsd::STRING.as_str() => {
            out.extend_from_slice(value.as_bytes());
            Some(STRING)
        }
        _ => None,
    }
}

impl<'a> Column<'a> {
    fn new(graph: &'a Graph, local: &'a LocalVocab<'a>, rows: &'a [Row], col: Option<usize>, desc: bool) -> Self {
        let mut column = Column { graph, local, rows, col, desc, iri: Vec::new(), string: Vec::new() };
        // Any choice of shared bytes keeps the keys in order, so a sample will do.
        let (mut iris, mut strings) = (0, 0);
        let mut bytes = Vec::new();
        for row in rows.iter().step_by(rows.len().div_ceil(64).max(1)) {
            let id = col.map_or(NO_ID, |c| row[c]);
            if id == NO_ID || is_local(id) || dict::is_inline(id) {
                continue;
            }
            bytes.clear();
            let (seen, shared) = match text(graph, id, &mut bytes) {
                Some(IRI) => (&mut iris, &mut column.iri),
                Some(_) => (&mut strings, &mut column.string),
                None => continue,
            };
            if *seen == 0 {
                shared.clone_from(&bytes);
            } else {
                let common = shared.iter().zip(&bytes).take_while(|(a, b)| a == b).count();
                shared.truncate(common);
            }
            *seen += 1;
        }
        column
    }

    fn id(&self, row: u32) -> Id {
        self.col.map_or(NO_ID, |c| self.rows[row as usize][c])
    }

    fn key(&self, row: u32) -> Option<u64> {
        let key = self.term_key(self.id(row))?;
        Some(if self.desc { !key } else { key })
    }

    /// Never decreases along the order of `cmp_sort_cells`. Booleans, and the triple terms
    /// that may hold one, have no key: only the general path compares them.
    fn term_key(&self, id: Id) -> Option<u64> {
        let ranked = |rank: u64, body: u64| Some(rank << BODY | body);
        if id == NO_ID {
            return Some(0);
        }
        if !is_local(id) {
            if let Some(f) = self.graph.numeric_value(id) {
                return ranked(NUMERIC, number_key(f));
            }
            match self.graph.dict().term_parts(id) {
                dict::TermParts::Iri { prefix, suffix } => {
                    return ranked(IRI, text_key(&self.iri, prefix.as_bytes(), suffix.as_bytes()));
                }
                dict::TermParts::Lit { value, datatype, lang: None } if datatype == xsd::STRING.as_str() => {
                    return ranked(STRING, text_key(&self.string, value.as_bytes(), &[]));
                }
                _ => {}
            }
            if let Some(t) = temporal_of_id(self.graph, id) {
                return ranked(temporal_rank(&t), temporal_key(&t));
            }
        }
        match sort_cell_val(sort_cell_term(self.graph, self.local, id)) {
            SortCell::Val { class, kind, key, v }
                if u64::from(class) == LITERAL && kind != LiteralKind::Boolean as u8 =>
            {
                let body = match &v {
                    _ if kind == LiteralKind::Numeric as u8 => v.as_f64().map_or(0, number_key),
                    _ if kind == LiteralKind::String as u8 => {
                        text_key(&self.string, key.as_deref().unwrap_or_default().as_bytes(), &[])
                    }
                    Value::Term(Term::Literal(l))
                        if kind == LiteralKind::DateTime as u8 || kind == LiteralKind::Date as u8 =>
                    {
                        temporal_of_lit(l).map_or(0, |t| temporal_key(&t))
                    }
                    _ => key.map_or(0, |key| text_key(&[], key.as_bytes(), &[])),
                };
                ranked(LITERAL + u64::from(kind), body)
            }
            SortCell::Val { class, key, .. } if u64::from(class) < IRI => {
                ranked(class.into(), key.map_or(0, |key| text_key(&[], key.as_bytes(), &[])))
            }
            SortCell::Val { v: Value::Term(Term::NamedNode(n)), .. } => {
                ranked(IRI, text_key(&self.iri, n.as_str().as_bytes(), &[]))
            }
            _ => None,
        }
    }

    /// The full comparison, for two rows whose keys are equal.
    fn compare(&self, a: u32, b: u32) -> Ordering {
        let (a, b) = (self.id(a), self.id(b));
        if a == b {
            return Ordering::Equal;
        }
        let order = self.compare_terms(a, b);
        if self.desc {
            order.reverse()
        } else {
            order
        }
    }

    fn compare_terms(&self, a: Id, b: Id) -> Ordering {
        if a != NO_ID && b != NO_ID && !is_local(a) && !is_local(b) {
            let dict = self.graph.dict();
            if let (Some(x), Some(y)) = (dict.plain_string_value(a), dict.plain_string_value(b)) {
                return x.cmp(y);
            }
            if !dict::is_inline(a) && !dict::is_inline(b) {
                if let (
                    dict::TermParts::Iri { prefix: p, suffix: s },
                    dict::TermParts::Iri { prefix: q, suffix: t },
                ) = (dict.term_parts(a), dict.term_parts(b))
                {
                    return cmp_joined([p.as_bytes(), s.as_bytes()], [q.as_bytes(), t.as_bytes()]);
                }
            }
        }
        let cell = |id| id_sort_cell(self.graph, self.local, id);
        cmp_sort_cells(self.graph, self.local, &cell(a), &cell(b))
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
    if f.is_nan() {
        return 0;
    }
    let bits = (f + 0.0).to_bits();
    (if f < 0.0 { !bits } else { bits | 1 << 63 }) >> (64 - BODY)
}

fn temporal_rank(t: &ExactTemporal<'_>) -> u64 {
    LITERAL
        + match t.kind {
            TemporalKind::DateTime => LiteralKind::DateTime,
            TemporalKind::Date => LiteralKind::Date,
        } as u64
}

fn temporal_key(t: &ExactTemporal<'_>) -> u64 {
    const HALF: i128 = 1 << (BODY - 1);
    (t.timeline.whole_seconds().clamp(-HALF, HALF - 1) + HALF) as u64
}

/// Sorts `entries` by the columns from the first on, keeping input order among ties. Only the
/// first `limit` entries need to end up in their final place. `false` stops at a term that has
/// no key.
fn sort_columns(entries: &mut [Entry], columns: &[Column], limit: usize) -> Result<bool, String> {
    let Some((column, rest)) = columns.split_first() else {
        return Ok(true);
    };
    // Reading the clock for every short run of ties would cost more than sorting it.
    let poll = |from: usize, to: usize| {
        if from / POLL_ROWS != to / POLL_ROWS {
            budget::check(0)?;
        }
        Ok::<_, String>(())
    };
    poll(0, entries.len())?;
    let set_key = |e: &mut Entry| column.key(e.1).map(|key| e.0 = key);
    #[cfg(feature = "parallel")]
    let keyed = if entries.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        entries.par_iter_mut().try_for_each(set_key)
    } else {
        entries.iter_mut().try_for_each(set_key)
    };
    #[cfg(not(feature = "parallel"))]
    let keyed = entries.iter_mut().try_for_each(set_key);
    if keyed.is_none() {
        return Ok(false);
    }

    let mut entries = entries;
    if limit < entries.len() {
        // Keep the best `limit` keys and everything that ties with the last of them.
        let last = entries.select_nth_unstable_by_key(limit - 1, |e| e.0).1 .0;
        let mut kept = limit;
        for i in limit..entries.len() {
            if entries[i].0 == last {
                entries.swap(i, kept);
                kept += 1;
            }
        }
        entries = &mut entries[..kept];
    }
    poll(0, entries.len())?;
    let by_term = |a: &Entry, b: &Entry| a.0.cmp(&b.0).then_with(|| column.compare(a.1, b.1));
    let total = |a: &Entry, b: &Entry| by_term(a, b).then_with(|| a.1.cmp(&b.1));
    #[cfg(feature = "parallel")]
    if entries.len() >= PAR_THRESHOLD {
        use rayon::prelude::*;
        entries.par_sort_unstable_by(total);
    } else {
        entries.sort_unstable_by(total);
    }
    #[cfg(not(feature = "parallel"))]
    entries.sort_unstable_by(total);
    if rest.is_empty() {
        return Ok(true);
    }

    let mut done = 0;
    while done < entries.len().min(limit) {
        let run = &mut entries[done..];
        let head = run[0];
        let len = run.partition_point(|e| by_term(&head, e) != Ordering::Less);
        if len > 1 && !sort_columns(&mut run[..len], rest, limit - done)? {
            return Ok(false);
        }
        poll(done, done + len)?;
        done += len;
    }
    Ok(true)
}

/// Sorts the rows, or picks the first `limit` in order. `false` leaves them to the general
/// path: another expression may fail, or give a new value each time it is evaluated.
pub(super) fn try_order_ids(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    order: &[(bool, CompiledExpr)],
    limit: Option<usize>,
) -> Result<bool, String> {
    let n = b.rows.len();
    if n < MIN_ROWS || limit == Some(0) || u32::try_from(n).is_err() || budget::evaluation_capacity_active() {
        return Ok(false);
    }
    let cols: Option<Vec<_>> = order
        .iter()
        .map(|(desc, e)| match e {
            CompiledExpr::Var(col) => Some((*col, *desc)),
            _ => None,
        })
        .collect();
    let Some(cols) = cols else { return Ok(false) };
    let limit = limit.unwrap_or(n).min(n);
    let columns: Vec<Column> =
        cols.into_iter().map(|(col, desc)| Column::new(graph, local, &b.rows, col, desc)).collect();
    let mut entries: Vec<Entry> = (0..n as u32).map(|i| (0, i)).collect();
    if !sort_columns(&mut entries, &columns, limit)? {
        return Ok(false);
    }
    drop(columns);
    entries.truncate(limit);
    reorder_rows(b, entries.into_iter().map(|(_, i)| ((), i as usize)).collect());
    Ok(true)
}

#[cfg(test)]
pub(super) fn term_key_for_test(graph: &Graph, local: &LocalVocab, rows: &[Row], id: Id) -> Option<u64> {
    Column::new(graph, local, rows, Some(0), false).term_key(id)
}

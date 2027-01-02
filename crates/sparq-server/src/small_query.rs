//! Answers a basic graph pattern on the request thread when its whole cost is
//! provably tiny.
//!
//! Handing a query to the blocking pool costs more than a short index join.
//! This module joins a plain BGP by index lookups under one hard cap on the
//! work it does: index searches, index rows read and terms decoded. It pays
//! for each step before taking it and declines when the cap would be passed,
//! so a wrong estimate costs at most the cap and never a long scan. A
//! declined query goes to the engine unchanged.
//!
//! Only raw in-memory indexes with bounded pending changes qualify.
//! Check exact predicate counts before opening any ranges. Each join
//! reads borrowed slices whose sizes are known before reading any rows.

use std::borrow::Cow;

use oxrdf::Variable;
use spargebra::algebra::GraphPattern;
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern};
use spargebra::Query;
use sparq_core::dict::{self, Id, TermParts};
use sparq_core::store::{Pattern, Perm};
use sparq_core::Graph;
use sparq_engine::{PreparedQuery, QueryBudget};

/// These limits keep a join about as short as the hand-over to a worker that
/// it replaces. It can take a few times longer when most reads miss the CPU
/// caches.
const MAX_PATTERNS: usize = 12;
const MAX_VARIABLES: usize = 16;
/// Work is counted in units of one index row. A search of a whole index can
/// miss the CPU caches a dozen times, reading a term a few times.
const MAX_WORK: usize = 1800;
const SEARCH: usize = 16;
const TERM: usize = 6;
/// A search inside the triples of one subject. It reads little when they are
/// few. In a larger block it costs as much as a search of a whole index.
const NARROW: usize = 2;
const NARROW_ROWS: usize = 1024;
/// Searches that run together, and what one of them costs.
const LOCKSTEP: usize = 16;
const LOCATE: usize = 16;
const MAX_TERM_BYTES: usize = 8 * 1024;
/// Hashing a constant and repeating a variable name cost per byte.
const MAX_CONSTANT_BYTES: usize = 1024;
const MAX_NAME_BYTES: usize = 128;
/// Far below the size at which the engine's own document would be split into
/// more than one chunk, so the response framing cannot differ.
const MAX_BODY_BYTES: usize = 32 * 1024;

/// The SPARQL JSON document of a plain `SELECT` over one small BGP.
pub(crate) fn select_json(
    graph: &Graph,
    query: &PreparedQuery,
    budget: &QueryBudget,
) -> Option<String> {
    let Query::Select {
        dataset: None,
        pattern: GraphPattern::Project { inner, variables },
        ..
    } = query.query()
    else {
        return None;
    };
    if variables.len() > MAX_VARIABLES
        || variables.iter().any(|v| v.as_str().len() > MAX_NAME_BYTES)
    {
        return None;
    }
    guarded(graph, query, budget, inner, |table| {
        let body = table.to_json(graph, variables)?;
        (body.len() <= MAX_BODY_BYTES).then_some(body)
    })
}

/// Whether a small BGP has a solution.
pub(crate) fn ask(graph: &Graph, query: &PreparedQuery, budget: &QueryBudget) -> Option<bool> {
    let Query::Ask {
        dataset: None,
        pattern,
        ..
    } = query.query()
    else {
        return None;
    };
    // The parser wraps the ASK body in a projection over its variables.
    let body = match pattern {
        GraphPattern::Project { inner, .. } => inner.as_ref(),
        other => other,
    };
    guarded(graph, query, budget, body, |table| Some(!table.is_empty()))
}

fn guarded<T>(
    graph: &Graph,
    query: &PreparedQuery,
    budget: &QueryBudget,
    body: &GraphPattern,
    finish: impl FnOnce(&Table) -> Option<T>,
) -> Option<T> {
    let GraphPattern::Bgp { patterns } = body else {
        return None;
    };
    if patterns.is_empty()
        || patterns.len() > MAX_PATTERNS
        || budget.cancel.is_some()
        // Decided here, because the join can end before it sees every term.
        || !patterns.iter().all(|t| is_plain(&t.subject) && is_plain(&t.object))
        || !can_probe_inline(graph, query)
    {
        return None;
    }
    // The worker maps an engine panic to its own response. Let it.
    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        finish(&join(graph, patterns, budget)?)
    }))
    .unwrap_or(None);
    // A late result must go through the normal budget error mapping.
    if budget
        .deadline
        .is_some_and(|end| std::time::Instant::now() >= end)
    {
        return None;
    }
    answer
}

/// Whether index and dictionary lookups on `graph` cost what they seem to.
pub(crate) fn can_probe_inline(graph: &Graph, query: &PreparedQuery) -> bool {
    query.versions().is_empty()
        // The worker would not inherit a caller's thread-local empty default.
        && !sparq_engine::view_empties_default_graph()
        // Bound the first sort of pending changes on the request thread.
        && graph.store().overlay_len() <= 4096
        && graph.has_raw_memory_indexes()
}

/// A query variable, or a blank node of the pattern, which joins like a
/// variable but can never be projected.
#[derive(Clone, Copy, PartialEq)]
enum Name<'q> {
    Variable(&'q str),
    Blank(&'q str),
}

#[derive(Clone, Copy)]
enum Slot {
    Constant(Id),
    Column(usize),
}

/// Solutions as rows of ids, one column per name. A name that no joined
/// pattern has bound yet holds `NO_ID`.
struct Table<'q> {
    names: Vec<Name<'q>>,
    cells: Vec<Id>,
    /// Work the join left over.
    work: usize,
}

impl<'q> Table<'q> {
    fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    fn column(&mut self, name: Name<'q>) -> Option<usize> {
        let (Name::Variable(text) | Name::Blank(text)) = name;
        if let Some(column) = self.names.iter().position(|known| *known == name) {
            return Some(column);
        }
        if self.names.len() == MAX_VARIABLES || text.len() > MAX_NAME_BYTES {
            return None;
        }
        self.names.push(name);
        Some(self.names.len() - 1)
    }

    fn to_json(&self, graph: &Graph, variables: &[Variable]) -> Option<String> {
        let width = self.names.len().max(1);
        let columns: Vec<Option<usize>> = variables
            .iter()
            .map(|v| {
                self.names
                    .iter()
                    .position(|n| *n == Name::Variable(v.as_str()))
            })
            .collect();
        if self.cells.len() / width * variables.len() * TERM > self.work {
            return None;
        }
        let mut bytes = 0;
        let mut rows = Vec::with_capacity(self.cells.len() / width);
        for row in self.cells.chunks_exact(width) {
            let mut terms = Vec::with_capacity(columns.len());
            for column in &columns {
                terms.push(match column {
                    // Projected, but not part of the pattern.
                    None => None,
                    Some(column) => {
                        let id = row[*column];
                        bytes += term_bytes(graph, id)?;
                        if bytes > MAX_TERM_BYTES {
                            return None;
                        }
                        Some(graph.dict().term(id))
                    }
                });
            }
            rows.push(terms);
        }
        Some(sparq_engine::json::to_sparql_json_rows(variables, &rows))
    }
}

/// The text a term adds to the document, known without copying it. A triple
/// term nests to any depth, so leave those to the engine.
fn term_bytes(graph: &Graph, id: Id) -> Option<usize> {
    if dict::is_inline(id) {
        return Some(0);
    }
    match graph.dict().term_parts(id) {
        TermParts::Iri { prefix, suffix } => Some(prefix.len() + suffix.len()),
        TermParts::Lit {
            value,
            datatype,
            lang,
        } => Some(value.len() + datatype.len() + lang.map_or(0, str::len)),
        TermParts::Blank(label) => Some(label.len()),
        TermParts::Triple(_) => None,
    }
}

/// Index rows and the permutation that lays them out.
#[derive(Clone, Copy)]
struct Range<'g> {
    rows: &'g [[Id; 3]],
    order: [usize; 3],
}

/// All triples of one subject, in SPO order.
type Block<'g> = (Id, &'g [[Id; 3]]);

/// Index access that pays for its work before doing it.
struct Reader<'g> {
    graph: &'g Graph,
    work: usize,
    /// The subjects found so far, sorted. The patterns of a star share their
    /// subject, so only the first one searches the whole index.
    blocks: Vec<Block<'g>>,
}

impl<'g> Reader<'g> {
    fn new(graph: &'g Graph) -> Self {
        Self {
            graph,
            work: MAX_WORK,
            blocks: Vec::new(),
        }
    }

    fn spend(&mut self, work: usize) -> Option<()> {
        self.work = self.work.checked_sub(work)?;
        Some(())
    }

    fn search(&mut self, key: &Pattern) -> Option<Range<'g>> {
        self.spend(SEARCH)?;
        let scan = self.graph.store().scan(key);
        match scan.rows {
            Cow::Borrowed(rows) => Some(Range {
                rows,
                order: scan.perm.order(),
            }),
            Cow::Owned(_) => None,
        }
    }

    /// Finds the triples of every subject that is not known yet.
    fn locate(&mut self, subjects: impl Iterator<Item = Id>) -> Option<()> {
        let known = self.blocks.len();
        for subject in subjects {
            // Rows that one solution fanned out to are adjacent.
            if self.blocks[known..].last().is_some_and(|b| b.0 == subject)
                || find(&self.blocks[..known], subject).is_some()
            {
                continue;
            }
            self.blocks.push((subject, &[]));
        }
        let new = &mut self.blocks[known..];
        if new.is_empty() {
            return Some(());
        }
        // Every pending change intersects the complete SPO range. Decline
        // before scan_perm could materialize it on the request thread.
        if self.graph.store().has_overlay() {
            return None;
        }
        let all = self.graph.store().scan_perm(&[None; 3], Perm::Spo)?;
        let Cow::Borrowed(all) = all.rows else {
            return None;
        };
        self.work = self.work.checked_sub(LOCATE * new.len())?;
        find_blocks(all, new);
        self.blocks.sort_unstable_by_key(|block| block.0);
        self.blocks.dedup_by_key(|block| block.0);
        Some(())
    }

    /// The exact range of `key`. None of its rows has been read or paid for.
    fn range(&mut self, key: &Pattern) -> Option<Range<'g>> {
        let [Some(subject), Some(predicate), object] = *key else {
            return self.search(key);
        };
        let Some(rows) = find(&self.blocks, subject) else {
            return self.search(key);
        };
        self.spend(if rows.len() <= NARROW_ROWS {
            NARROW
        } else {
            SEARCH
        })?;
        let from = [predicate, object.unwrap_or(Id::MIN)];
        let to = [predicate, object.unwrap_or(Id::MAX)];
        let start = rows.partition_point(|row| [row[1], row[2]] < from);
        let rows = &rows[start..];
        let end = rows.partition_point(|row| [row[1], row[2]] <= to);
        Some(Range {
            rows: &rows[..end],
            order: Perm::Spo.order(),
        })
    }
}

fn find<'g>(blocks: &[Block<'g>], subject: Id) -> Option<&'g [[Id; 3]]> {
    let index = blocks
        .binary_search_by_key(&subject, |block| block.0)
        .ok()?;
    Some(blocks[index].1)
}

/// Fills in the triples of each subject from `all`, which is sorted.
///
/// The searches advance together, one halving at a time. Their reads do not
/// depend on each other, so the CPU waits for many cache misses at once.
fn find_blocks<'g>(all: &'g [[Id; 3]], blocks: &mut [Block<'g>]) {
    let mut starts = [0usize; LOCKSTEP];
    for blocks in blocks.chunks_mut(LOCKSTEP) {
        let starts = &mut starts[..blocks.len()];
        starts.fill(0);
        let mut size = all.len();
        while size > 0 {
            let half = size.div_ceil(2);
            for (start, block) in starts.iter_mut().zip(&*blocks) {
                // Of the `size` rows from `start`, skip those known smaller.
                let skip = all[*start + half - 1][0] < block.0;
                *start += if skip { half } else { 0 };
            }
            size -= half;
        }
        for (&start, block) in starts.iter().zip(blocks) {
            let rows = &all[start..];
            let mut reach = 8;
            while rows.get(reach).is_some_and(|row| row[0] <= block.0) {
                reach *= 2;
            }
            let rows = &rows[..rows.len().min(reach)];
            block.1 = &rows[..rows.partition_point(|row| row[0] <= block.0)];
        }
    }
}

struct Step<'g> {
    slots: [Slot; 3],
    /// The exact number of triples that match the constants alone.
    matches: usize,
    /// Those triples, when a constant subject or object narrows them.
    range: Option<Range<'g>>,
}

impl Step<'_> {
    /// The fixed positions for one row: constants and columns bound so far.
    fn key(&self, row: &[Id]) -> Pattern {
        self.slots.map(|slot| match slot {
            Slot::Constant(id) => Some(id),
            Slot::Column(column) => Some(row[column]).filter(|id| *id != dict::NO_ID),
        })
    }

    /// Mean matches per row for a pattern that shares a bound column.
    /// `None` when the statistics say nothing about it.
    fn fan_out(&self, graph: &Graph, key: &Pattern) -> Option<f64> {
        let (subject, object) = match key {
            [Some(_), Some(_), Some(_)] => return Some(1.0),
            [s, Some(_), o] => (s.is_some(), o.is_some()),
            _ => return None,
        };
        let Slot::Constant(predicate) = self.slots[1] else {
            return None;
        };
        let stat = graph.store().pred_stat(predicate)?;
        let distinct = match (subject, object) {
            (true, _) => stat.ndv_subj,
            (_, true) => stat.ndv_obj,
            _ => return None,
        };
        Some(stat.count as f64 / distinct.max(1) as f64)
    }

    /// Appends `row` extended by every triple of `range` that agrees with it.
    fn extend(&self, range: &Range<'_>, row: &[Id], out: &mut Vec<Id>) {
        for triple in range.rows {
            let start = out.len();
            out.extend_from_slice(row);
            let agrees =
                range
                    .order
                    .iter()
                    .zip(triple)
                    .all(|(&position, &id)| match self.slots[position] {
                        Slot::Constant(constant) => constant == id,
                        Slot::Column(column) => {
                            let cell = &mut out[start + column];
                            if *cell == dict::NO_ID {
                                *cell = id;
                            }
                            *cell == id
                        }
                    });
            if !agrees {
                out.truncate(start);
            }
        }
    }
}

/// Every solution of the pattern, or `None` when finding them could cost more
/// than the cap allows.
fn join<'q>(
    graph: &Graph,
    patterns: &'q [TriplePattern],
    budget: &QueryBudget,
) -> Option<Table<'q>> {
    let mut table = Table {
        names: Vec::with_capacity(MAX_VARIABLES),
        cells: Vec::new(),
        work: 0,
    };
    let mut reader = Reader::new(graph);
    let mut steps = Vec::with_capacity(patterns.len());
    for triple in patterns {
        let mut slots = [Slot::Constant(dict::NO_ID); 3];
        let mut key = [None; 3];
        for position in 0..3 {
            let slot = match compile(graph, &mut table, triple, position)? {
                Some(slot) => slot,
                // A term the dictionary lacks matches nothing.
                None => return Some(table),
            };
            if let Slot::Constant(id) = slot {
                key[position] = Some(id);
            }
            slots[position] = slot;
        }
        // Check before searching. Every later lookup only adds bindings
        // to this pattern, so it too will borrow its entire range.
        let exact = match key[1] {
            Some(p) => graph.store().has_exact_pred_stat(p),
            None => graph.store().has_exact_pred_stats(),
        };
        if !exact {
            return None;
        }
        let range = if key[0].is_some() || key[2].is_some() {
            Some(reader.search(&key)?)
        } else {
            None
        };
        let matches = match (&range, key[1]) {
            (Some(range), _) => range.rows.len(),
            (None, Some(p)) => graph.store().pred_stat(p).map_or(0, |stat| stat.count),
            (None, None) => graph.store().len(),
        };
        if matches == 0 {
            return Some(table);
        }
        steps.push(Step {
            slots,
            matches,
            range,
        });
    }

    // A pattern of constants only still has one (empty) solution to extend.
    let width = table.names.len().max(1);
    let mut rows = vec![dict::NO_ID; width];
    let mut joined = Vec::with_capacity(width);
    // Columns whose subjects have been looked up for every row.
    let mut located = [false; MAX_VARIABLES];
    while !steps.is_empty() {
        let count = rows.len() / width;
        // Every row has the same columns bound.
        let bound = &rows[..width];
        let (next, shares, fan_out) = steps
            .iter()
            .enumerate()
            .filter_map(|(index, step)| {
                let shares = step.slots.iter().any(
                    |slot| matches!(slot, Slot::Column(column) if bound[*column] != dict::NO_ID),
                );
                let fan_out = if shares {
                    step.fan_out(graph, &step.key(bound))?
                } else {
                    f64::INFINITY
                };
                let fan_out = fan_out.min(step.matches as f64);
                Some((index, shares, fan_out))
            })
            .min_by(|(_, _, a), (_, _, b)| a.total_cmp(b))?;
        let step = steps.swap_remove(next);
        // Decline before reading anything when this step and the ones after
        // it are expected to pass the cap. The size of a range that every row
        // extends is exact. For a lookup per row only a mean is known, which
        // leaves out the rows that find nothing, so take one match per row.
        let read = count as f64 * fan_out;
        let kept = if shares { count as f64 } else { read };
        let subject = match step.slots[0] {
            Slot::Column(column) if bound[column] != dict::NO_ID => Some(column),
            _ => None,
        };
        let now = match subject {
            _ if !shares => 0,
            Some(column) if located[column] => NARROW,
            Some(_) => LOCATE + NARROW,
            None => SEARCH,
        };
        if let Some(column) = subject {
            located[column] = true;
        }
        let mut seen = located;
        let later: usize = steps
            .iter()
            .map(|step| match step.slots[0] {
                Slot::Column(column) if !std::mem::replace(&mut seen[column], true) => LOCATE,
                _ => NARROW,
            })
            .sum();
        if (count * now) as f64 + read + kept * later as f64 > reader.work as f64 {
            return None;
        }
        joined.clear();
        if shares {
            if let Some(column) = subject {
                reader.locate(rows.chunks_exact(width).map(|row| row[column]))?;
            }
            let mut last: Option<(Pattern, Range<'_>)> = None;
            for row in rows.chunks_exact(width) {
                let key = step.key(row);
                // Rows that one solution fanned out to are adjacent.
                let range = match last {
                    Some((known, range)) if known == key => range,
                    _ => reader.range(&key)?,
                };
                last = Some((key, range));
                reader.spend(range.rows.len())?;
                step.extend(&range, row, &mut joined);
            }
        } else {
            reader.spend(count.checked_mul(step.matches)?)?;
            let range = match step.range {
                Some(range) => range,
                None => reader.search(&step.key(bound))?,
            };
            for row in rows.chunks_exact(width) {
                step.extend(&range, row, &mut joined);
            }
        }
        // Each row occupies the full width, including still-unbound columns.
        // If this plan exceeds a cap, let the engine try its own plan.
        let count = joined.len() / width;
        let bytes = size_of_val(joined.as_slice());
        if budget.max_rows.is_some_and(|max| count > max)
            || budget.max_bytes.is_some_and(|max| bytes > max)
        {
            return None;
        }
        if joined.is_empty() {
            return Some(table);
        }
        std::mem::swap(&mut rows, &mut joined);
    }
    table.cells = rows;
    table.work = reader.work;
    Some(table)
}

/// Whether a term is anything but a triple term.
fn is_plain(term: &TermPattern) -> bool {
    matches!(
        term,
        TermPattern::NamedNode(_)
            | TermPattern::Literal(_)
            | TermPattern::Variable(_)
            | TermPattern::BlankNode(_)
    )
}

/// The slot of one position. `None` declines, `Some(None)` is a constant that
/// does not occur in the graph.
fn compile<'q>(
    graph: &Graph,
    table: &mut Table<'q>,
    triple: &'q TriplePattern,
    position: usize,
) -> Option<Option<Slot>> {
    let term = match position {
        0 => &triple.subject,
        1 => {
            return match &triple.predicate {
                NamedNodePattern::NamedNode(p) => iri(graph, p.as_str()),
                NamedNodePattern::Variable(v) => table
                    .column(Name::Variable(v.as_str()))
                    .map(|column| Some(Slot::Column(column))),
            }
        }
        _ => &triple.object,
    };
    match term {
        TermPattern::NamedNode(n) => iri(graph, n.as_str()),
        TermPattern::Literal(l) => {
            let bytes =
                l.value().len() + l.datatype().as_str().len() + l.language().map_or(0, str::len);
            constant(bytes, || graph.dict().lookup(&l.clone().into()))
        }
        TermPattern::Variable(v) => table
            .column(Name::Variable(v.as_str()))
            .map(|column| Some(Slot::Column(column))),
        TermPattern::BlankNode(b) => table
            .column(Name::Blank(b.as_str()))
            .map(|column| Some(Slot::Column(column))),
        #[allow(unreachable_patterns)] // Triple terms exist under a parser feature.
        _ => None,
    }
}

fn iri(graph: &Graph, iri: &str) -> Option<Option<Slot>> {
    constant(iri.len(), || graph.dict().lookup_iri(iri))
}

fn constant(bytes: usize, lookup: impl FnOnce() -> Id) -> Option<Option<Slot>> {
    if bytes > MAX_CONSTANT_BYTES {
        return None;
    }
    let id = lookup();
    Some((id != dict::NO_ID).then_some(Slot::Constant(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(text: &str) -> PreparedQuery {
        PreparedQuery::parse(text).unwrap()
    }

    fn select(graph: &Graph, text: &str) -> Option<String> {
        select_json(graph, &prepare(text), &QueryBudget::default())
    }

    /// The head and the sorted solutions of a JSON document.
    fn solutions(json: &str) -> (serde_json::Value, Vec<String>) {
        let mut document: serde_json::Value = serde_json::from_str(json).unwrap();
        let rows = document["results"]["bindings"].as_array().unwrap();
        let mut rows: Vec<_> = rows.iter().map(ToString::to_string).collect();
        rows.sort();
        (document["head"].take(), rows)
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }

        fn pick(&mut self, from: &[&str]) -> String {
            from[self.below(from.len())].to_owned()
        }
    }

    #[test]
    fn random_patterns_match_the_engine() {
        const NODES: [&str; 6] = [":a", ":b", ":c", ":d", ":p", "_:n"];
        const LITERALS: [&str; 6] = [
            "1",
            "01",
            "\"x\"",
            "\"x\"@en",
            "\"q\\\"\\n\"",
            "\"2020-01-01\"^^<urn:t>",
        ];
        const PREDICATES: [&str; 4] = [":p", ":q", ":r", ":absent"];
        const VARIABLES: [&str; 5] = ["?v", "?b", "?x", "?y", "_:b"];
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let (mut answered, mut nonempty, mut multiple) = (0, 0, 0);
        for _ in 0..60 {
            let mut ttl = String::from("@prefix : <urn:> .\n");
            for _ in 0..random.below(40) {
                let object = if random.below(3) == 0 {
                    random.pick(&LITERALS)
                } else {
                    random.pick(&NODES)
                };
                let subject = random.pick(&NODES);
                let predicate = random.pick(&PREDICATES[..3]);
                ttl.push_str(&format!("{subject} {predicate} {object} .\n"));
            }
            let graph = Graph::load_str(&ttl, "turtle").unwrap();
            for _ in 0..60 {
                let mut body = String::new();
                for _ in 0..=random.below(4) {
                    let subject = match random.below(3) {
                        0 => random.pick(&NODES[..5]),
                        _ => random.pick(&VARIABLES),
                    };
                    let predicate = match random.below(5) {
                        0 => random.pick(&VARIABLES[..4]),
                        _ => random.pick(&PREDICATES),
                    };
                    let object = match random.below(6) {
                        0 => random.pick(&NODES[..5]),
                        1 => random.pick(&LITERALS),
                        _ => random.pick(&VARIABLES),
                    };
                    body.push_str(&format!("{subject} {predicate} {object} . "));
                }
                let head = random.pick(&["*", "?v", "?b ?v", "?y ?missing ?x"]);
                let text = format!("PREFIX : <urn:> SELECT {head} WHERE {{ {body} }}");
                if let Some(json) = select(&graph, &text) {
                    let expected = sparq_engine::query_json(&graph, &text).unwrap();
                    let (got, want) = (solutions(&json), solutions(&expected));
                    assert_eq!(got, want, "{text}\n{ttl}");
                    assert_eq!(json.len(), expected.len());
                    answered += 1;
                    nonempty += usize::from(!want.1.is_empty());
                    multiple += usize::from(want.1.len() > 1);
                }
                let text = format!("PREFIX : <urn:> ASK {{ {body} }}");
                let query = prepare(&text);
                if let Some(answer) = ask(&graph, &query, &QueryBudget::default()) {
                    let expected = sparq_engine::ask_prepared(&graph, &query).unwrap();
                    assert_eq!(answer, expected, "{text}\n{ttl}");
                }
            }
        }
        assert!(answered > 1500, "{answered}");
        assert!(nonempty > 400, "{nonempty}");
        assert!(multiple > 200, "{multiple}");
    }

    #[test]
    fn a_skewed_join_stops_at_the_cap() {
        // On average each :p subject has two objects. One has thousands.
        let mut ttl = String::from("@prefix : <urn:> . :hub :to :many . :x :to :few . :few :p 1 .");
        for n in 0..5000 {
            ttl.push_str(&format!(" :many :p {n} . :s{n} :p {n} ."));
        }
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let run = |start: &str| {
            let text = format!("PREFIX : <urn:> SELECT * WHERE {{ {start} :to ?m . ?m :p ?o }}");
            select(&graph, &text)
        };
        assert!(run(":x").unwrap().contains("\"value\":\"1\""));
        assert!(run(":hub").is_none());
        // Writing no terms does not make the join itself cheap.
        let text = "PREFIX : <urn:> ASK { :hub :to ?m . ?m :p ?o }";
        assert!(ask(&graph, &prepare(text), &QueryBudget::default()).is_none());
        // Reading a range is paid for in full before its first row.
        let mut reader = Reader::new(&graph);
        assert!(reader.spend(MAX_WORK).is_some());
        assert!(reader.spend(1).is_none());
        let id = |name: &str| {
            graph.id_of(&oxrdf::NamedNode::new_unchecked(format!("urn:{name}")).into())
        };
        assert!(reader.range(&[id("x"), id("to"), None]).is_none());
    }

    #[test]
    fn a_star_searches_the_index_once_per_subject() {
        let ttl = "@prefix : <urn:> . :s :p 1 ; :q 2 ; :r 3 . :t :p 1 .";
        let graph = Graph::load_str(ttl, "turtle").unwrap();
        let id = |name: &str| {
            let iri = oxrdf::NamedNode::new_unchecked(format!("urn:{name}"));
            graph.id_of(&iri.into()).unwrap()
        };
        let mut reader = Reader::new(&graph);
        for (subjects, searches) in [
            (vec!["t"], 1),
            (vec!["s", "t", "s", "s"], 1),
            (vec!["s"], 0),
        ] {
            let before = reader.work;
            reader.locate(subjects.into_iter().map(id)).unwrap();
            assert_eq!(before - reader.work, searches * LOCATE);
        }
        for (subject, predicate, rows) in
            [("s", "p", 1), ("s", "q", 1), ("t", "p", 1), ("t", "q", 0)]
        {
            let before = reader.work;
            let key = [Some(id(subject)), Some(id(predicate)), None];
            assert_eq!(reader.range(&key).unwrap().rows.len(), rows);
            assert_eq!(before - reader.work, NARROW);
        }
        let query = "PREFIX : <urn:> SELECT * WHERE { ?s :p ?a . ?s :q ?b . ?s :r ?c }";
        let query = prepare(query);
        let Query::Select { pattern, .. } = query.query() else {
            panic!()
        };
        let GraphPattern::Project { inner, .. } = pattern else {
            panic!()
        };
        let GraphPattern::Bgp { patterns } = inner.as_ref() else {
            panic!()
        };
        let table = join(&graph, patterns, &QueryBudget::default()).unwrap();
        let used = SEARCH + LOCATE + 2 * NARROW + 3;
        assert_eq!(MAX_WORK - table.work, used);
    }

    #[test]
    fn a_lookup_among_many_triples_of_a_subject_costs_a_search() {
        // `:few` has as many triples as the low price covers, `:many` one more.
        let mut ttl = String::from("@prefix : <urn:> .");
        for n in 1..=NARROW_ROWS {
            ttl.push_str(&format!(" :few :p {n} . :many :p {n} ."));
        }
        ttl.push_str(" :many :q 1 .");
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let id = |name: &str| {
            let iri = oxrdf::NamedNode::new_unchecked(format!("urn:{name}"));
            graph.id_of(&iri.into()).unwrap()
        };
        let mut reader = Reader::new(&graph);
        reader.locate(["few", "many"].map(id).into_iter()).unwrap();
        for (subject, cost) in [("few", NARROW), ("many", SEARCH)] {
            let before = reader.work;
            let key = [Some(id(subject)), Some(id("p")), None];
            assert_eq!(reader.range(&key).unwrap().rows.len(), NARROW_ROWS);
            assert_eq!(before - reader.work, cost, "{subject}");
        }
    }

    #[test]
    fn searches_that_run_together_find_every_subject() {
        for subjects in 1..70 {
            // Runs of one to many rows, with ids missing between them.
            let mut all: Vec<[Id; 3]> = Vec::new();
            for n in 0..subjects {
                let rows = if n % 7 == 3 { 40 } else { n % 3 + 1 };
                all.extend((0..rows).map(|row| [2 * n + 1, 1, row]));
            }
            // Present and absent subjects, in no order.
            let keys = (0..=2 * subjects + 1).map(|n| (n * 37) % (2 * subjects + 2));
            let mut blocks: Vec<Block<'_>> = keys.map(|id| (id, &[][..])).collect();
            find_blocks(&all, &mut blocks);
            for (id, rows) in blocks {
                let expected: Vec<_> = all.iter().filter(|row| row[0] == id).copied().collect();
                assert_eq!(rows, expected, "{id} of {subjects}");
            }
        }
        find_blocks(&[], &mut [(1, &[][..])]);
    }

    #[test]
    fn large_answers_and_long_terms_decline() {
        let mut ttl = String::from("@prefix : <urn:> .");
        // Short enough to write, too many terms to read.
        for n in 0..280 {
            ttl.push_str(&format!(" :wide :p {n} ."));
        }
        ttl.push_str(&format!(
            " :long :p \"{}\" .",
            "x".repeat(MAX_TERM_BYTES + 1)
        ));
        ttl.push_str(&format!(" :quoted :p \"{}\" .", "\\u0001".repeat(6000)));
        ttl.push_str(" :short :p :o .");
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        for (subject, answered) in [
            ("short", true),
            ("wide", false),
            ("long", false),
            ("quoted", false),
        ] {
            let text = format!("SELECT * WHERE {{ <urn:{subject}> <urn:p> ?o }}");
            assert_eq!(select(&graph, &text).is_some(), answered, "{subject}");
            // Existence needs no terms.
            let text = format!("ASK {{ <urn:{subject}> <urn:p> ?o }}");
            let answer = ask(&graph, &prepare(&text), &QueryBudget::default());
            assert_eq!(answer, Some(true), "{subject}");
        }
    }

    #[test]
    fn limits_cover_the_largest_intermediate_and_the_final_table() {
        let ttl = "@prefix : <urn:> . :root :p :a . :a :q :b, :c, :d, :e .
                   :b :r 1, 2 . :other :r 3, 4, 5 .";
        let graph = Graph::load_str(ttl, "turtle").unwrap();
        // The second step produces four rows. The third keeps two, both
        // projecting to the same ?x. All columns occupy space from step one.
        for (body, width, results) in [
            (":root :p ?x . ?x :q ?y . ?y :r ?z", 3, 2),
            (":root :p ?x . ?x :q ?y", 2, 4),
        ] {
            let text = format!("PREFIX : <urn:> SELECT ?x WHERE {{ {body} }}");
            let query = prepare(&text);
            let exists = prepare(&format!("PREFIX : <urn:> ASK {{ {body} }}"));
            let expected = solutions(&sparq_engine::query_json(&graph, &text).unwrap());
            assert_eq!(expected.1.len(), results);
            let bytes = 4 * width * size_of::<Id>();
            for (max_rows, max_bytes, fits) in [
                (Some(4), None, true),
                (Some(3), None, false),
                (None, Some(bytes), true),
                (None, Some(bytes - 1), false),
                (Some(4), Some(bytes - 1), false),
                (Some(3), Some(bytes), false),
            ] {
                let budget = QueryBudget {
                    max_rows,
                    max_bytes,
                    ..Default::default()
                };
                let got = select_json(&graph, &query, &budget)
                    .as_deref()
                    .map(solutions);
                assert_eq!(got.as_ref(), fits.then_some(&expected), "{body} {budget:?}");
                assert_eq!(ask(&graph, &exists, &budget), fits.then_some(true));
            }
        }
    }

    #[test]
    fn anything_but_a_plain_pattern_on_raw_indexes_declines() {
        let mut graph = Graph::load_str("<urn:s> <urn:p> <urn:o> .", "nt").unwrap();
        let plain = "SELECT * WHERE { <urn:s> <urn:p> ?o }";
        let query = prepare(plain);
        let unlimited = QueryBudget::default();
        assert!(select_json(&graph, &query, &unlimited).is_some());
        for budget in [
            QueryBudget {
                max_rows: Some(0),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(1),
                ..Default::default()
            },
            QueryBudget {
                deadline: Some(std::time::Instant::now()),
                ..Default::default()
            },
            QueryBudget::cancelled_by(Default::default()),
        ] {
            assert!(select_json(&graph, &query, &budget).is_none());
        }
        let long = "x".repeat(MAX_CONSTANT_BYTES);
        let names = |count: usize| (0..count).map(|n| format!("?v{n} ")).collect::<String>();
        let most = format!(
            "SELECT {} WHERE {{ <urn:s> <urn:p> ?v0 }}",
            names(MAX_VARIABLES)
        );
        assert!(select(&graph, &most).is_some());
        assert!(select(&graph, &format!("BASE <urn:x> {plain}")).is_some());
        for text in [
            "SELECT * FROM <urn:g> WHERE { <urn:s> <urn:p> ?o }".to_owned(),
            format!("VERSION \"1.2\" {plain}"),
            format!("{plain} LIMIT 1"),
            format!("{plain} ORDER BY ?o"),
            "SELECT DISTINCT * WHERE { <urn:s> <urn:p> ?o }".into(),
            "SELECT (?o AS ?x) WHERE { <urn:s> <urn:p> ?o }".into(),
            "SELECT * WHERE { <urn:s> <urn:p> ?o FILTER(?o != <urn:x>) }".into(),
            "SELECT * WHERE { <urn:s> <urn:p> ?o OPTIONAL { ?o <urn:p> ?x } }".into(),
            "SELECT * WHERE { { <urn:s> <urn:p> ?o } UNION { ?o <urn:p> <urn:s> } }".into(),
            "SELECT * WHERE { <urn:s> <urn:p>+ ?o }".into(),
            "SELECT * WHERE { GRAPH <urn:g> { <urn:s> <urn:p> ?o } }".into(),
            "SELECT * WHERE { <urn:s> <urn:p> <<( ?a ?b ?c )>> }".into(),
            "SELECT * WHERE { }".into(),
            // The projection has more names than the pattern.
            format!("SELECT {} WHERE {{ <urn:s> <urn:p> ?v0 }}", names(17)),
            format!("SELECT * WHERE {{ <urn:{long}> <urn:p> ?o }}"),
            format!("SELECT ?o WHERE {{ <urn:s> <urn:p> ?o ; ?{long} ?x }}"),
            format!(
                "SELECT ?{} WHERE {{ <urn:s> <urn:p> ?o }}",
                &long[..=MAX_NAME_BYTES]
            ),
            format!(
                "SELECT * WHERE {{ {} }}",
                "<urn:s> <urn:p> ?o . ".repeat(MAX_PATTERNS + 1)
            ),
        ] {
            assert!(select(&graph, &text).is_none(), "{text}");
        }
        for (text, answer) in [
            ("ASK { <urn:s> <urn:p> ?o }".to_owned(), Some(true)),
            ("BASE <urn:x> ASK { <urn:s> <urn:p> ?o }".into(), Some(true)),
            (format!("ASK {{ <urn:s> <urn:p> ?{long} }}"), None),
        ] {
            assert_eq!(ask(&graph, &prepare(&text), &unlimited), answer, "{text}");
        }
        let compressed = graph.fork().into_compressed();
        assert!(select(&compressed, plain).is_none());
        let view = sparq_engine::DatasetView {
            base: &graph,
            named: Default::default(),
            default: sparq_engine::DefaultGraphMode::Empty,
        };
        assert!(sparq_engine::with_view(&view, || select(&graph, plain)).is_none());
        let [s, p, o] = graph
            .iter_ids()
            .next()
            .unwrap()
            .map(|id| graph.dict().term(id));
        graph.remove_triple(s, p, o).unwrap();
        assert!(select(&graph, plain).is_none());
    }

    #[test]
    fn one_variable_too_many_declines() {
        let graph = Graph::load_str("<urn:s> <urn:p> <urn:o> .", "nt").unwrap();
        let run = |variables: usize| {
            let mut body = String::new();
            for n in 0..variables / 2 {
                body.push_str(&format!("<urn:s> ?p{n} ?o{n} . "));
            }
            if variables % 2 == 1 {
                body.push_str("<urn:s> <urn:p> ?last . ");
            }
            let query = prepare(&format!("ASK {{ {body} }}"));
            ask(&graph, &query, &QueryBudget::default())
        };
        assert_eq!(run(MAX_VARIABLES), Some(true));
        assert_eq!(run(MAX_VARIABLES + 1), None);
    }

    #[test]
    fn triple_terms_decline_whatever_the_data_holds() {
        let ttl = "<urn:s> <urn:p> <<( <urn:a> <urn:b> <urn:c> )>> ; <urn:q> 1 .";
        let graph = Graph::load_str(ttl, "turtle").unwrap();
        let quoted = "<<( <urn:a> <urn:b> ?x )>>";
        for body in [
            format!("<urn:s> <urn:p> {quoted}"),
            // Nothing is left to join before the triple term is reached.
            format!("<urn:absent> <urn:p> {quoted}"),
            format!("<urn:s> <urn:q> 2 . <urn:s> <urn:p> {quoted}"),
        ] {
            let query = prepare(&format!("ASK {{ {body} }}"));
            assert!(
                ask(&graph, &query, &QueryBudget::default()).is_none(),
                "{body}"
            );
            let text = format!("SELECT * WHERE {{ {body} }}");
            assert!(select(&graph, &text).is_none(), "{body}");
        }
        // One in the answer needs the engine to write it. Finding it does not.
        let body = "{ <urn:s> <urn:p> ?o }";
        assert!(select(&graph, &format!("SELECT * WHERE {body}")).is_none());
        let query = prepare(&format!("ASK {body}"));
        let answer = ask(&graph, &query, &QueryBudget::default());
        assert_eq!(answer, Some(true));
    }

    #[test]
    fn pending_changes_allow_only_unchanged_predicates_inline() {
        let base = Graph::load_str(
            "<urn:s> <urn:p> _:b .\n<urn:t> <urn:q> _:b .\n<urn:s> <urn:r> <urn:t> .",
            "nt",
        )
        .unwrap();
        let text = "SELECT ?s ?t WHERE { ?s <urn:p> ?x . ?t <urn:q> ?x }";
        let query = prepare("ASK { ?s <urn:p> ?x . ?t <urn:q> ?x }");
        let budget = QueryBudget::default();
        let insert = "<urn:t> <urn:p> _:b .";
        let delete = "<urn:t> <urn:q> _:b .";
        for (add, del, eligible) in [
            ("<urn:s> <urn:r> _:b .", "", true),
            ("", "<urn:s> <urn:r> <urn:t> .", true),
            (insert, "", false),
            ("", delete, false),
            (insert, delete, false),
        ] {
            let mut graph = base.fork();
            graph.apply_delta_nquads(add, del).unwrap();
            assert!(graph.store().has_overlay());
            let got = select(&graph, text);
            assert_eq!(got.is_some(), eligible);
            assert_eq!(ask(&graph, &query, &budget), eligible.then_some(true));
            if let Some(json) = got {
                assert_eq!(
                    solutions(&json),
                    solutions(&sparq_engine::query_json(&graph, text).unwrap())
                );
            }
            assert!(select(&graph, "SELECT * WHERE { <urn:s> ?p ?x }").is_none());
            // Locating a shared subject needs a borrowed whole index.
            assert!(select(&graph, "SELECT * WHERE { ?s <urn:p> ?x ; <urn:q> ?y }").is_none());
        }
    }

    #[test]
    fn inline_probe_bounds_pending_sort_work() {
        let mut graph = Graph::load_str("<urn:s> <urn:p> <urn:o> .", "nt").unwrap();
        let q = prepare("ASK { <urn:s> <urn:p> ?o }");
        let data: String = (0..4096)
            .map(|i| format!("<urn:x{i}> <urn:q> <urn:s> .\n"))
            .collect();
        graph.apply_delta_nquads(&data, "").unwrap();
        assert_eq!(graph.store().overlay_len(), 4096);
        assert_eq!(ask(&graph, &q, &QueryBudget::default()), Some(true));
        graph
            .apply_delta_nquads("<urn:last> <urn:q> <urn:s> .", "")
            .unwrap();
        assert_eq!(ask(&graph, &q, &QueryBudget::default()), None);
        assert!(sparq_engine::ask_prepared(&graph, &q).unwrap());
    }

    #[test]
    fn inline_probes_follow_live_deletions_after_bulk_undelete() {
        let first: String = (0..4096)
            .map(|i| format!("<urn:x{i}> <urn:q> <urn:s> .\n"))
            .collect();
        let extra = "<urn:next> <urn:q> <urn:s> .\n";
        let rest: String = (4096..32768)
            .map(|i| format!("<urn:x{i}> <urn:q> <urn:s> .\n"))
            .collect();
        let mut graph = Graph::load_str(
            &format!("<urn:s> <urn:p> <urn:o> .\n{first}{extra}{rest}"),
            "nt",
        )
        .unwrap();
        let q = prepare("ASK { <urn:s> <urn:p> ?o }");
        for (insert, delete, count, inline) in [
            ("", first.as_str(), 4096, true),
            ("", extra, 4097, false),
            ("", rest.as_str(), 32769, false),
            (rest.as_str(), "", 4097, false),
            (extra, "", 4096, true),
        ] {
            graph.apply_delta_nquads(insert, delete).unwrap();
            assert_eq!(graph.store().overlay_len(), count);
            assert_eq!(
                ask(&graph, &q, &QueryBudget::default()),
                inline.then_some(true)
            );
            assert!(sparq_engine::ask_prepared(&graph, &q).unwrap());
        }
    }

    #[test]
    fn stale_predicate_counts_decline() {
        let mut graph = Graph::load_str("<urn:s> <urn:p> <urn:o> .", "nt").unwrap();
        let query = prepare("ASK { ?s <urn:new> ?o }");
        let Query::Ask { pattern, .. } = query.query() else {
            panic!()
        };
        let body = match pattern {
            GraphPattern::Project { inner, .. } => inner.as_ref(),
            other => other,
        };
        let GraphPattern::Bgp { patterns } = body else {
            panic!()
        };
        let budget = QueryBudget::default();
        assert!(join(&graph, patterns, &budget).unwrap().is_empty());
        // The counts do not know a predicate that only an update holds.
        let iri = |name: &str| oxrdf::Term::from(oxrdf::NamedNode::new_unchecked(name));
        let [s, p, o] = ["urn:s", "urn:new", "urn:o"].map(iri);
        graph.insert_triple(s, p, o).unwrap();
        assert!(join(&graph, patterns, &budget).is_none());
    }
}

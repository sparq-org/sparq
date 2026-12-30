//! Evaluate `GRAPH` for the solutions of the other operand of a join.
//!
//! Known graph names decide which graphs [`eval_graph_named_pref`] visits. In
//! each graph, the pattern starts from the other known variables, as described
//! in [`restrict`]. A named graph has a dictionary of its own, so the keys are
//! translated first. As there, solutions without a compatible key may be
//! missing from the result.

use super::*;
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    /// Patterns that got the known graphs only, and graphs that got keys.
    pub(super) static LISTED: Cell<usize> = const { Cell::new(0) };
    pub(super) static KEYED: Cell<usize> = const { Cell::new(0) };
    /// Graphs whose pattern was evaluated.
    pub(super) static VISITED: Cell<usize> = const { Cell::new(0) };
}

/// Below this many triples, reading a graph costs less than planning lookups.
const SMALL: usize = 1024;

/// The keys, and which of them can match in which graph.
pub(super) struct GraphKeys<'a> {
    known: &'a Bindings,
    /// See [`restrict`].
    most: f64,
    /// The known columns that the pattern inside mentions.
    columns: Vec<usize>,
    /// The positions of the graphs that `known` names, in order, each with the
    /// rows that name it.
    pub(super) graphs: Option<Vec<(usize, Vec<usize>)>>,
    /// Leave the pattern out unless it starts from the keys.
    required: bool,
    left_out: Cell<bool>,
}

/// The solutions of `GRAPH name { inner }` for the rows of `known`, or `None`
/// if they do not make it cheaper.
pub(super) fn eval_known(
    graph: &Graph,
    local: &mut LocalVocab,
    name: &NamedNodePattern,
    inner: &GraphPattern,
    known: &Bindings,
    most: f64,
) -> Result<Option<Bindings>, String> {
    if budget::keep_ordinary_plan() {
        return Ok(None);
    }
    let dataset = local.dataset.unwrap_or(graph);
    // Reading many rows for the names can cost more than the graphs.
    let rows = known.rows.len();
    if rows > SMALL && !hold_more(dataset, (rows as f64 / most) as usize) {
        return Ok(None);
    }
    let columns: Vec<usize> = (0..known.vars.len())
        .filter(|&c| pattern_has_var(inner, &known.vars[c]))
        .collect();
    let graphs = match name {
        NamedNodePattern::NamedNode(_) => None,
        NamedNodePattern::Variable(v) => {
            match listed(graph, local, v, known, !columns.is_empty())? {
                Listed::Unknown => None,
                Listed::Most => return Ok(None),
                Listed::Graphs(graphs) => Some(graphs),
            }
        }
    };
    let useful = graphs.is_some()
        || !columns.is_empty()
            && match name {
                NamedNodePattern::NamedNode(_) => true,
                NamedNodePattern::Variable(_) => dataset
                    .named()
                    .iter()
                    .any(|(name, g)| g.is_open() && worthwhile(rows, g) && view::allows(name)),
            };
    if !useful {
        return Ok(None);
    }
    #[cfg(test)]
    LISTED.set(LISTED.get() + usize::from(graphs.is_some()));
    let keys = GraphKeys {
        known,
        most,
        columns,
        graphs,
        required: matches!(name, NamedNodePattern::NamedNode(_)),
        left_out: Cell::new(false),
    };
    let b = eval_graph_named_pref(graph, local, name, inner, Visit::Keys(&keys), None)?;
    Ok((!keys.left_out.get()).then_some(b))
}

/// Stop at the deadline of the query, also between terms that are only looked up.
pub(super) fn poll(i: usize) -> Result<(), String> {
    if i.is_multiple_of(1024) {
        budget::check(0)?;
    }
    Ok(())
}

/// Can lookups for this many keys cost less than reading the graph?
fn worthwhile(keys: usize, graph: &Graph) -> bool {
    #[cfg(test)]
    if restrict::ALWAYS.get() {
        return true;
    }
    graph.len() >= SMALL.max(keys.saturating_mul(BIND_PROBE_COST))
}

/// Do the named graphs hold more than `limit` triples? One that is not open yet
/// counts as a large one.
fn hold_more(dataset: &Graph, limit: usize) -> bool {
    let mut held = 0;
    let visible = dataset
        .named()
        .iter()
        .filter(|(name, _)| view::allows(name));
    visible.into_iter().any(|(_, g)| {
        !g.is_open() || {
            held += g.len();
            held > limit
        }
    })
}

/// Which graphs a column names.
enum Listed {
    Unknown,
    /// As many names as graphs.
    Most,
    /// See [`GraphKeys::graphs`].
    Graphs(Vec<(usize, Vec<usize>)>),
}

/// The graphs that the column `v` of `known` names. `keys` tells if their rows
/// are needed as well.
fn listed(
    graph: &Graph,
    local: &LocalVocab,
    v: &Variable,
    known: &Bindings,
    keys: bool,
) -> Result<Listed, String> {
    let Some(col) = known
        .col(v)
        .filter(|&col| !any_unbound(&known.rows, &[col]))
    else {
        return Ok(Listed::Unknown);
    };
    let mut names: FxHashMap<Id, Vec<usize>> = FxHashMap::default();
    for (i, row) in known.rows.iter().enumerate() {
        let rows = names.entry(row[col]).or_default();
        if keys {
            rows.push(i);
        }
    }
    let dataset = local.dataset.unwrap_or(graph);
    if !keys && names.len() >= dataset.named().len() {
        return Ok(Listed::Most);
    }
    let mut graphs = Vec::new();
    for (i, (id, rows)) in names.into_iter().enumerate() {
        poll(i)?;
        let name = term_of(graph, local, id).expect("a bound cell");
        graphs.extend(
            dataset
                .named_graph_positions(&name)
                .map(|i| (i, rows.clone())),
        );
    }
    graphs.sort_unstable_by_key(|(i, _)| *i);
    Ok(Listed::Graphs(graphs))
}

impl GraphKeys<'_> {
    /// The solutions of `inner` in the named graph `sub` for the given rows, or
    /// all rows, or `None` to evaluate it without them.
    pub(super) fn operand(
        &self,
        graph: &Graph,
        local: &LocalVocab,
        sub: &Graph,
        sub_local: &mut LocalVocab,
        inner: &GraphPattern,
        rows: Option<&[usize]>,
    ) -> Result<Option<Bindings>, String> {
        let b = self.start(graph, local, sub, sub_local, inner, rows)?;
        #[cfg(test)]
        KEYED.set(KEYED.get() + usize::from(b.is_some()));
        if b.is_none() && self.required {
            self.left_out.set(true);
            return Ok(Some(Bindings::unsorted(Vec::new(), Vec::new())));
        }
        Ok(b)
    }

    fn start(
        &self,
        graph: &Graph,
        local: &LocalVocab,
        sub: &Graph,
        sub_local: &mut LocalVocab,
        inner: &GraphPattern,
        rows: Option<&[usize]>,
    ) -> Result<Option<Bindings>, String> {
        let count = rows.map_or(self.known.rows.len(), <[usize]>::len);
        if self.columns.is_empty() || !worthwhile(count, sub) {
            return Ok(None);
        }
        let key = |row: &Row| -> Row { self.columns.iter().map(|&c| row[c]).collect() };
        let mut keys: Vec<Row> = match rows {
            Some(rows) => rows.iter().map(|&i| key(&self.known.rows[i])).collect(),
            None => self.known.rows.iter().map(key).collect(),
        };
        keys.sort_unstable();
        keys.dedup();
        let mark = sub_local.savepoint();
        let bytes = budget::byte_savepoint();
        for (i, id) in keys.iter_mut().flatten().enumerate() {
            poll(i)?;
            if let Some(term) = term_of(graph, local, *id) {
                *id = sub.id_of(&term).unwrap_or_else(|| sub_local.intern(term));
            }
        }
        let vars = self
            .columns
            .iter()
            .map(|&c| self.known.vars[c].clone())
            .collect();
        let keys = Bindings::unsorted(vars, keys);
        let b = restrict::try_restricted(sub, sub_local, inner, &keys, self.most)?;
        if b.is_none() {
            sub_local.rollback_to(mark);
            budget::restore_bytes(bytes);
        }
        Ok(b)
    }
}

/// Whether `right` should run before a `GRAPH` on its left: it is a group of
/// triple patterns that reads much less than all named graphs hold.
pub(super) fn comes_last(
    graph: &Graph,
    local: &LocalVocab,
    left: &GraphPattern,
    right: &GraphPattern,
) -> Result<bool, String> {
    let GraphPattern::Graph { .. } = left else {
        return Ok(false);
    };
    if !is_conjunctive(right) || !restrict::allowed(local) || budget::keep_ordinary_plan() {
        return Ok(false);
    }
    let mut patterns = Vec::new();
    flatten_conjunction(right, &mut patterns, &mut Vec::new());
    let shared = |v: &Variable| pattern_has_var(left, v) && pattern_has_var(right, v);
    if !in_scope_vars(left).iter().any(shared) || patterns.iter().any(has_quoted_triple_term) {
        return Ok(false);
    }
    let Some(least) = prepare_bgp(graph, &patterns)?.iter().map(|p| p.est).min() else {
        return Ok(false);
    };
    let dataset = local.dataset.unwrap_or(graph);
    Ok(hold_more(dataset, least.saturating_mul(BIND_PROBE_COST)))
}

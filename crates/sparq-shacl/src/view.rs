//! A term-level read view over a dictionary-encoded [`sparq_core::Graph`].
//!
//! SHACL evaluation is term-oriented (focus nodes, value nodes, shape parameters
//! are RDF terms), so this wraps the id-level permutation scans of the store and
//! materialises `oxrdf::Term`s at the boundary. Every lookup is index-backed
//! (bound-prefix range scan on the best permutation), never a full-graph filter.

use oxrdf::{NamedNode, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::Id;
use sparq_core::store::Perm;
use sparq_core::Graph;
use std::borrow::Cow;

pub(crate) const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
pub(crate) const RDF_FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
pub(crate) const RDF_REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
pub(crate) const RDF_NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
pub(crate) const RDFS_SUBCLASS_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";

#[cfg(test)]
thread_local! {
    pub(crate) static OUTGOING_POINT_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static TERM_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static ID_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static TERM_OBJECT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A borrowed, term-level view of a graph.
#[derive(Clone, Copy)]
pub struct GraphView<'g> {
    g: &'g Graph,
    /// A second graph whose `rdfs:subClassOf` triples count.
    classes: Option<&'g Graph>,
}

impl<'g> GraphView<'g> {
    pub fn new(g: &'g Graph) -> Self {
        GraphView { g, classes: None }
    }

    /// Lets the `rdfs:subClassOf` triples of `classes` count too, where this view looks for
    /// the subclasses or superclasses of a class.
    pub(crate) fn with_classes_of(self, classes: Option<&'g Graph>) -> Self {
        GraphView { classes, ..self }
    }

    /// The underlying graph — the seam SHACL-SPARQL (`sh:sparql`) uses to run its
    /// `sh:select` query through `sparq-engine`.
    pub fn graph(&self) -> &'g Graph {
        self.g
    }

    /// All triples matching the optional-term pattern, as `[s, p, o]` terms.
    /// A bound term absent from the graph's dictionary matches nothing.
    pub fn triples(&self, s: Option<&Term>, p: Option<&str>, o: Option<&Term>) -> Vec<[Term; 3]> {
        let p_node = match p {
            None => None,
            Some(iri) => match NamedNode::new(iri) {
                Ok(n) => Some(n),
                Err(_) => return Vec::new(),
            },
        };
        let Some(pattern) = self.g.pattern(s, p_node.as_ref(), o) else {
            return Vec::new();
        };
        let scan = self.g.store().scan(&pattern);
        // Only nodes can be shared; a scan without one reads the graph once.
        let counted = s.is_some() && crate::expansion::counts_text();
        let mut out = Vec::with_capacity(scan.rows.len());
        for r in scan.rows.iter() {
            let triple = scan.to_spo(r).map(|id| self.g.dict().term(id));
            if counted && !crate::expansion::take_text(self, &triple) {
                return Vec::new();
            }
            out.push(triple);
        }
        out
    }

    // ---- id-level twins (sq-7d3dj.33.4) --------------------------------
    // The Term-level lookups above pay a dictionary hash of every bound term PLUS an
    // `oxrdf::Term` materialisation per matched row on EVERY call — the profiled hot
    // cost of core-constraint validation (find_iri/hash_iri + Term alloc churn per
    // focus node). These twins keep the whole per-focus walk at the `Id` level and
    // materialise a `Term` only at the report boundary. Row order is identical to
    // the Term-level methods (same permutation scans).

    /// The dictionary id of `t`, or `None` when absent (matches nothing).
    pub(crate) fn id_of(&self, t: &Term) -> Option<Id> {
        #[cfg(test)]
        ID_LOOKUPS.with(|n| n.set(n.get() + 1));
        self.g.id_of(t)
    }

    /// The id of a predicate IRI string (`None`: invalid IRI or absent from the
    /// dictionary — either way the predicate matches nothing, exactly like the
    /// Term-level `triples` guard).
    pub(crate) fn pred_id(&self, iri: &str) -> Option<Id> {
        let n = NamedNode::new(iri).ok()?;
        self.id_of(&Term::NamedNode(n))
    }

    /// Materialises the term for `id` (the report boundary).
    pub(crate) fn term_of(&self, id: Id) -> Term {
        #[cfg(test)]
        TERM_READS.with(|n| n.set(n.get() + 1));
        self.g.dict().term(id)
    }

    /// The distinct predicates of the triples with subject `s`.
    pub(crate) fn predicate_ids(&self, s: &Term) -> FxHashSet<Id> {
        let Some(s) = self.id_of(s) else {
            return FxHashSet::default();
        };
        let scan = self.g.store().scan(&[Some(s), None, None]);
        scan.rows.iter().map(|row| scan.to_spo(row)[1]).collect()
    }

    /// The subjects with more than one value for `p`.
    pub(crate) fn subjects_with_several(&self, p: &str) -> Vec<Term> {
        let Some(p) = self.pred_id(p) else {
            return Vec::new();
        };
        let scan = self.g.store().scan(&[None, Some(p), None]);
        let mut values: FxHashMap<Id, usize> = FxHashMap::default();
        let mut several = Vec::new();
        for row in scan.rows.iter() {
            let subject = scan.to_spo(row)[0];
            let count = values.entry(subject).or_default();
            *count += 1;
            if *count == 2 {
                several.push(self.term_of(subject));
            }
        }
        several
    }

    /// Object ids of `(s, p, ?)` — id twin of [`Self::objects`], same row order.
    pub(crate) fn object_ids(&self, s: Id, p: Id) -> impl ExactSizeIterator<Item = Id> + '_ {
        last_column(point_rows(self.g, s, p, true))
    }

    /// Subject ids of `(?, p, o)` — id twin of [`Self::subjects`], same row order.
    pub(crate) fn subject_ids(&self, p: Id, o: Id) -> impl ExactSizeIterator<Item = Id> + '_ {
        last_column(point_rows(self.g, o, p, false))
    }

    /// True iff the fully-ground triple is present.
    pub fn contains(&self, s: &Term, p: &str, o: &Term) -> bool {
        let Ok(p) = NamedNode::new(p) else {
            return false;
        };
        match self.g.pattern(Some(s), Some(&p), Some(o)) {
            Some([Some(s), Some(p), Some(o)]) => self.g.store().contains([s, p, o]),
            _ => false,
        }
    }

    pub fn objects(&self, s: &Term, p: &str) -> Vec<Term> {
        #[cfg(test)]
        TERM_OBJECT_LOOKUPS.with(|n| n.set(n.get() + 1));
        self.triples(Some(s), Some(p), None)
            .into_iter()
            .map(|[_, _, o]| o)
            .collect()
    }

    pub fn object(&self, s: &Term, p: &str) -> Option<Term> {
        self.objects(s, p).into_iter().next()
    }

    pub fn subjects(&self, p: &str, o: &Term) -> Vec<Term> {
        self.triples(None, Some(p), Some(o))
            .into_iter()
            .map(|[s, _, _]| s)
            .collect()
    }

    /// The nodes that a `sh:shape` triple of the data graph links to the shape `node`.
    pub(crate) fn linked_to_shape(&self, node: &Term) -> Vec<Term> {
        // Each value of `sh:shape` is an IRI. A blank node here is not that of the shapes graph.
        if !node.is_named_node() {
            return Vec::new();
        }
        self.subjects("http://www.w3.org/ns/shacl#shape", node)
    }

    /// The nodes of the graph: every distinct subject and object of a triple.
    pub(crate) fn nodes(&self) -> Vec<Term> {
        let triples = self.triples(None, None, None);
        dedup(triples.into_iter().flat_map(|[s, _, o]| [s, o]))
    }

    /// Distinct subjects of any triple with predicate `p`.
    pub fn subjects_of(&self, p: &str) -> Vec<Term> {
        dedup(
            self.triples(None, Some(p), None)
                .into_iter()
                .map(|[s, _, _]| s),
        )
    }

    /// Distinct objects of any triple with predicate `p`.
    pub fn objects_of(&self, p: &str) -> Vec<Term> {
        dedup(
            self.triples(None, Some(p), None)
                .into_iter()
                .map(|[_, _, o]| o),
        )
    }

    /// All `(predicate, object)` pairs of triples with subject `s` (sh:closed).
    pub fn predicate_objects(&self, s: &Term) -> Vec<(Term, Term)> {
        self.triples(Some(s), None, None)
            .into_iter()
            .map(|[_, p, o]| (p, o))
            .collect()
    }

    /// The lexical form of the first literal object, if any.
    pub fn str_object(&self, s: &Term, p: &str) -> Option<String> {
        match self.object(s, p) {
            Some(Term::Literal(l)) => Some(l.value().to_string()),
            _ => None,
        }
    }

    /// True iff `s` has `rdf:type o`.
    pub fn has_type(&self, s: &Term, class: &str) -> bool {
        match NamedNode::new(class) {
            Ok(c) => self.contains(s, RDF_TYPE, &Term::NamedNode(c)),
            Err(_) => false,
        }
    }

    /// Walks an `rdf:first`/`rdf:rest` list from `head` (cycle-safe).
    pub fn list(&self, head: &Term) -> Vec<Term> {
        let mut out = Vec::new();
        let mut seen: FxHashSet<Term> = FxHashSet::default();
        let mut cur = head.clone();
        loop {
            if matches!(&cur, Term::NamedNode(n) if n.as_str() == RDF_NIL) {
                break;
            }
            if !seen.insert(cur.clone()) {
                break; // malformed cyclic list
            }
            match self.object(&cur, RDF_FIRST) {
                Some(f) => out.push(f),
                None => break, // not a (well-formed) list node
            }
            match self.object(&cur, RDF_REST) {
                Some(r) => cur = r,
                None => break,
            }
        }
        out
    }

    /// [`Self::list`] with whether [`Self::list_strict`] accepts it, and how many
    /// triples it read. `None` for a list of more than `max` triples.
    pub(crate) fn list_within(&self, head: &Term, max: usize) -> Option<(Vec<Term>, bool, usize)> {
        let mut out = Vec::new();
        let mut well_formed = !matches!(head, Term::Literal(_));
        let mut read = 0;
        let mut seen: FxHashSet<Term> = FxHashSet::default();
        let mut cur = head.clone();
        loop {
            let firsts = self.objects(&cur, RDF_FIRST);
            let rests = self.objects(&cur, RDF_REST);
            read += firsts.len() + rests.len();
            if read > max {
                return None;
            }
            if matches!(&cur, Term::NamedNode(n) if n.as_str() == RDF_NIL) {
                well_formed &= firsts.is_empty() && rests.is_empty();
                break;
            }
            well_formed &= firsts.len() == 1 && rests.len() == 1 && !seen.contains(&cur);
            let Some(first) = firsts.into_iter().next().filter(|_| seen.insert(cur)) else {
                break;
            };
            out.push(first);
            match rests.into_iter().next() {
                Some(rest) => cur = rest,
                None => break,
            }
        }
        Some((out, well_formed, read))
    }

    /// (sq-vg3y) The members of `head` iff it is a WELL-FORMED SHACL
    /// list (SHACL §1.4 "SHACL Lists"), else `None`. A SHACL list is `rdf:nil`
    /// (with no `rdf:first`/`rdf:rest` — empty list), or a node with EXACTLY ONE
    /// `rdf:first`, EXACTLY ONE `rdf:rest` that is itself a SHACL list, and that
    /// does not reach itself via `rdf:rest+` (no cycle). A literal head, a missing
    /// or duplicated `rdf:first`/`rdf:rest`, or a cycle ⇒ NOT a SHACL list. This is
    /// the strict check `sh:memberShape` / `sh:{min,max}ListLength` /
    /// `sh:uniqueMembers` need (the lenient [`Self::list`] tolerates malformed
    /// tails, which would silently truncate those constraints).
    pub fn list_strict(&self, head: &Term) -> Option<Vec<Term>> {
        if matches!(head, Term::Literal(_)) {
            return None; // a literal is never a SHACL list
        }
        let mut out = Vec::new();
        let mut seen: FxHashSet<Term> = FxHashSet::default();
        let mut cur = head.clone();
        loop {
            if matches!(&cur, Term::NamedNode(n) if n.as_str() == RDF_NIL) {
                // rdf:nil must carry no rdf:first/rdf:rest to be the empty list.
                if self.object(&cur, RDF_FIRST).is_some() || self.object(&cur, RDF_REST).is_some() {
                    return None;
                }
                return Some(out);
            }
            if !seen.insert(cur.clone()) {
                return None; // cycle via rdf:rest+
            }
            // Exactly one rdf:first and exactly one rdf:rest.
            let firsts = self.objects(&cur, RDF_FIRST);
            let rests = self.objects(&cur, RDF_REST);
            if firsts.len() != 1 || rests.len() != 1 {
                return None;
            }
            out.push(firsts.into_iter().next().unwrap());
            cur = rests.into_iter().next().unwrap();
        }
    }

    /// The SHACL instances of `class`: nodes whose `rdf:type` is `class` or any
    /// `rdfs:subClassOf`-descendant of it.
    pub fn instances_of(&self, class: &Term) -> Vec<Term> {
        let mut out = Vec::new();
        let mut seen: FxHashSet<Term> = FxHashSet::default();
        for c in self.subclass_closure(class) {
            for s in self.subjects(RDF_TYPE, &c) {
                if seen.insert(s.clone()) {
                    out.push(s);
                }
            }
        }
        out
    }

    /// `class` plus all its `rdfs:subClassOf`-descendants (reflexive-transitive).
    pub fn subclass_closure(&self, class: &Term) -> Vec<Term> {
        let mut out = Vec::new();
        self.walk_classes(
            class,
            |g, class| g.subjects(RDFS_SUBCLASS_OF, class),
            |class| {
                out.push(class.clone());
                false
            },
        );
        out
    }

    /// True iff `node` is a SHACL instance of `class` in this graph.
    pub fn is_instance_of(&self, node: &Term, class: &Term) -> bool {
        if matches!(node, Term::Literal(_)) {
            return false;
        }
        self.objects(node, RDF_TYPE).iter().any(|ty| {
            let superclasses = |g: &GraphView, class: &Term| g.objects(class, RDFS_SUBCLASS_OF);
            self.walk_classes(ty, superclasses, |c| c == class)
        })
    }

    /// Calls `visit` for `start` and each class that repeated steps of `next` reach from
    /// it, breadth-first, until `visit` returns `true`. Returns whether it did.
    fn walk_classes(
        &self,
        start: &Term,
        next: impl Fn(&GraphView, &Term) -> Vec<Term>,
        mut visit: impl FnMut(&Term) -> bool,
    ) -> bool {
        let graphs = [Some(self.g), self.classes].map(|g| g.map(GraphView::new));
        // A blank node stands for something in its own graph only, so it is kept with the
        // graph's index. `visit` gets the nodes that this view's own graph can use.
        let home = |class: &Term, graph| matches!(class, Term::BlankNode(_)).then_some(graph);
        let mut classes = vec![(start.clone(), home(start, 0))];
        let mut seen: FxHashSet<_> = classes.iter().cloned().collect();
        let mut i = 0;
        while i < classes.len() {
            let (class, own) = classes[i].clone();
            i += 1;
            if own != Some(1) && visit(&class) {
                return true;
            }
            for (graph, view) in graphs.iter().enumerate() {
                let Some(view) = view.as_ref().filter(|_| own.is_none_or(|g| g == graph)) else {
                    continue;
                };
                for found in next(view, &class) {
                    let own = home(&found, graph);
                    let found = (found, own);
                    if seen.insert(found.clone()) {
                        classes.push(found);
                    }
                }
            }
        }
        false
    }
}

/// One predicate in PSO or POS order. The remaining columns are the
/// lookup key and its neighbours, in the same order as a point scan.
struct PredicateCursor<'g> {
    rows: Cow<'g, [[Id; 3]]>,
    next: usize,
}

impl PredicateCursor<'_> {
    fn seek(&mut self, key: Id) -> &[[Id; 3]] {
        let rows = &self.rows;
        // Class targets usually arrive in dictionary order. Seek by binary
        // search on a revisit, a backwards step or a long gap, so arbitrary
        // path traversals never repeatedly walk a whole predicate.
        let mut i = self.next;
        if (i > 0 && rows[i - 1][1] >= key) || rows.get(i + 8).is_some_and(|r| r[1] < key) {
            i = rows.partition_point(|r| r[1] < key);
        } else {
            while i < rows.len() && rows[i][1] < key {
                i += 1;
            }
        }
        let start = i;
        while i < rows.len() && rows[i][1] == key {
            i += 1;
        }
        self.next = i;
        &rows[start..i]
    }
}

/// Keep point scans when there are too few probes to amortize range setup.
pub(crate) const MIN_RANGE_PROBES: usize = 32;
/// Bound range and membership materialization relative to the focus set.
pub(crate) const ROWS_PER_FOCUS: usize = 16;

/// Lazy per-focus-set scans shared by property paths and indexed SELECTs.
pub(crate) struct PredicateRanges<'g> {
    pub(crate) data: &'g Graph,
    remaining: usize,
    // Single-edge checks revisit the same predicate and direction for
    // every focus. Keep that first lookup (including a declined scan)
    // inline and allocate the map only when another key is used.
    first: Option<((Id, bool), Option<PredicateCursor<'g>>)>,
    cursors: FxHashMap<(Id, bool), Option<PredicateCursor<'g>>>,
}

impl<'g> PredicateRanges<'g> {
    pub(crate) fn new(data: &'g Graph, foci: usize) -> Self {
        // Bound decoding and overlay merges to a small multiple of the
        // number of point probes the scan could replace.
        let remaining = if foci < MIN_RANGE_PROBES {
            0
        } else {
            foci.saturating_mul(ROWS_PER_FOCUS)
        };
        Self {
            data,
            remaining,
            first: None,
            cursors: FxHashMap::default(),
        }
    }

    fn cursor(&mut self, predicate: Id, forward: bool) -> Option<&mut PredicateCursor<'g>> {
        if self.remaining == 0 && self.first.is_none() {
            return None;
        }
        let key = (predicate, forward);
        let mut open = || {
            if self.remaining == 0 {
                return None;
            }
            let pattern = [None, Some(predicate), None];
            let store = self.data.store();
            let count = store.estimate(&pattern);
            if count > self.remaining {
                return None;
            }
            let perm = if forward { Perm::Pso } else { Perm::Pos };
            let rows = match store.scan_perm(&pattern, perm) {
                Some(scan) => scan.rows,
                // Compact indexes have POS but no PSO. Restore subject
                // order once for sparse predicates or when point scans
                // would repeatedly walk the deletion table.
                None if forward
                    && (store.has_overlay() || count <= self.remaining / ROWS_PER_FOCUS) =>
                {
                    let mut rows = store.scan_perm(&pattern, Perm::Pos)?.rows.into_owned();
                    for row in &mut rows {
                        row.swap(1, 2);
                    }
                    rows.sort_unstable();
                    Cow::Owned(rows)
                }
                None => return None,
            };
            // Charge decoded, merged or reordered rows to the batch.
            if matches!(rows, Cow::Owned(_)) {
                self.remaining -= rows.len();
            }
            Some(PredicateCursor { rows, next: 0 })
        };
        let (first, cursor) = self.first.get_or_insert_with(|| (key, open()));
        if *first == key {
            cursor.as_mut()
        } else {
            self.cursors.entry(key).or_insert_with(open).as_mut()
        }
    }

    /// Point scans can walk the deletion table per focus. Even a small
    /// overlay can retain a large table after reinsertion, so require a
    /// reusable range whenever updates are pending.
    pub(crate) fn can_probe_outgoing(&mut self, predicate: Id) -> bool {
        !self.data.store().has_overlay() || self.cursor(predicate, true).is_some()
    }

    pub(crate) fn neighbors(
        &mut self,
        node: Id,
        predicate: Id,
        forward: bool,
    ) -> impl ExactSizeIterator<Item = Id> + '_ {
        let data = self.data;
        let rows = match self.cursor(predicate, forward) {
            Some(c) => Cow::Borrowed(c.seek(node)),
            None => point_rows(data, node, predicate, forward),
        };
        last_column(rows)
    }
}

// In a point scan both bound positions lead the chosen permutation.
// The remaining column has the same order as in the predicate cursor.
fn point_rows(data: &Graph, node: Id, predicate: Id, forward: bool) -> Cow<'_, [[Id; 3]]> {
    #[cfg(test)]
    if forward {
        OUTGOING_POINT_SCANS.with(|n| n.set(n.get() + 1));
    }
    let pattern = if forward {
        [Some(node), Some(predicate), None]
    } else {
        [None, Some(predicate), Some(node)]
    };
    data.store().scan(&pattern).rows
}

fn last_column(rows: Cow<'_, [[Id; 3]]>) -> impl ExactSizeIterator<Item = Id> + '_ {
    (0..rows.len()).map(move |i| rows[i][2])
}

/// Order-preserving dedup.
pub(crate) fn dedup(items: impl IntoIterator<Item = Term>) -> Vec<Term> {
    let mut seen: FxHashSet<Term> = FxHashSet::default();
    let mut out = Vec::new();
    for t in items {
        if seen.insert(t.clone()) {
            out.push(t);
        }
    }
    out
}

/// Order-preserving dedup over ids — the id twin of [`dedup`]. Ids and terms are
/// in bijection (the dictionary is injective), so deduplicating ids keeps exactly
/// the elements (and order) the Term-level dedup would. (sq-7d3dj.33.4)
pub(crate) fn dedup_ids(items: impl IntoIterator<Item = Id>) -> Vec<Id> {
    let mut seen: rustc_hash::FxHashSet<Id> = rustc_hash::FxHashSet::default();
    let mut out = Vec::new();
    for id in items {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

// (sq-bif) Direct unit coverage for the public `GraphView` read-view.
// The W3C-suite harness drives `view.object`/`view.list` indirectly, but the
// edge-case branches of this term-level API — the invalid-IRI guards, the
// cycle-safe lenient `list` vs the strict `list_strict` (which must REJECT a
// malformed/duplicated/cyclic list rather than silently truncate), and the
// `rdfs:subClassOf` closure walk in `instances_of`/`is_instance_of` — are
// load-bearing and were previously unexercised at the assertion level. Graphs are
// built term-exactly via `crate::graph_from_triples` so malformed lists, cycles
// and subclass hierarchies can be constructed precisely.
#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Triple};

    const EX: &str = "http://example.org/";

    fn nn(s: &str) -> NamedNode {
        NamedNode::new_unchecked(s.to_string())
    }
    fn iri(s: &str) -> Term {
        Term::NamedNode(nn(s))
    }
    fn ex(local: &str) -> Term {
        iri(&format!("{EX}{local}"))
    }
    fn lit(s: &str) -> Term {
        Term::Literal(Literal::new_simple_literal(s))
    }

    /// Build a graph from `(subject, predicate, object)` term triples. A literal
    /// subject is illegal in RDF and is skipped (no such triple in our fixtures).
    fn graph(triples: &[(Term, &str, Term)]) -> Graph {
        let ts: Vec<Triple> = triples
            .iter()
            .filter_map(|(s, p, o)| {
                let subj = match s {
                    Term::NamedNode(n) => NamedOrBlankNode::NamedNode(n.clone()),
                    Term::BlankNode(b) => NamedOrBlankNode::BlankNode(b.clone()),
                    // A literal (or RDF-star quoted-triple) subject is illegal in
                    // RDF 1.1 and never appears in our fixtures — skip it.
                    _ => return None,
                };
                Some(Triple::new(subj, nn(p), o.clone()))
            })
            .collect();
        crate::graph_from_triples(ts)
    }

    #[test]
    fn one_edge_needs_no_cursor_map_even_when_the_range_is_declined() {
        let graph = Graph::load_str(
            "<urn:a> <urn:p> <urn:b>, <urn:c> . <urn:b> <urn:q> <urn:c> .",
            "turtle",
        )
        .unwrap();
        let view = GraphView::new(&graph);
        let a = view.pred_id("urn:a").unwrap();
        let b = view.pred_id("urn:b").unwrap();
        let p = view.pred_id("urn:p").unwrap();
        let q = view.pred_id("urn:q").unwrap();
        for forward in [false, true] {
            let (key, count) = if forward { (a, 2) } else { (b, 1) };
            for budget in [1, 2] {
                let mut ranges = PredicateRanges::new(&graph, MIN_RANGE_PROBES);
                ranges.remaining = budget;
                for _ in 0..2 {
                    assert_eq!(ranges.neighbors(key, p, forward).len(), count);
                }
                assert_eq!(ranges.cursors.capacity(), 0);
                if !forward {
                    // The predicate has two rows, which a budget of two still covers.
                    assert_eq!(ranges.first.as_ref().unwrap().1.is_some(), budget == 2);
                }
                // Neither another predicate nor the opposite direction
                // can use the first range, even for the same lookup key.
                assert_eq!(ranges.neighbors(key, q, forward).len(), 0);
                assert_eq!(ranges.neighbors(key, p, !forward).len(), 0);
                assert_eq!(ranges.neighbors(key, p, forward).len(), count);
            }
        }
    }

    #[test]
    fn predicate_ranges_match_point_scans_across_jumps_and_revisits() {
        let triples: String = (0..320)
            .map(|i| format!("<urn:n{i}> <urn:p> <urn:n{}>, <urn:hub> .\n", i % 7))
            .collect();
        let mut data = Graph::load_str(&triples, "turtle").unwrap();
        let compressed = data.fork().into_compressed();
        data.apply_delta_nquads(
            "<urn:n1> <urn:p> <urn:added> .",
            "<urn:n1> <urn:p> <urn:hub> .",
        )
        .unwrap();
        for graph in [&data, &compressed] {
            let view = GraphView::new(graph);
            let p = view.pred_id("urn:p").unwrap();
            let mut ids: Vec<_> = graph.iter_ids().flat_map(|[s, _, o]| [s, o]).collect();
            ids.sort_unstable();
            ids.dedup();
            let has_pso = graph
                .store()
                .scan_perm(&[None, Some(p), None], Perm::Pso)
                .is_some();
            // Exercise hits, misses, long jumps, and rewinds from the end.
            for (batch, enabled) in [(1, false), (32, false), (96, true)] {
                let mut ranges = PredicateRanges::new(graph, batch);
                let gaps = (2..12).flat_map(|gap| ids.iter().step_by(gap));
                let jumps = ids.iter().step_by(19).chain(ids.iter().rev());
                for id in jumps.chain(&ids).chain(gaps) {
                    for forward in [true, false] {
                        let node = view.term_of(*id);
                        let terms = if forward {
                            view.objects(&node, "urn:p")
                        } else {
                            view.subjects("urn:p", &node)
                        };
                        let expected: Vec<_> =
                            terms.iter().map(|t| view.id_of(t).unwrap()).collect();
                        for _ in 0..2 {
                            let actual = ranges.neighbors(*id, p, forward);
                            assert_eq!(actual.len(), expected.len());
                            assert_eq!(actual.collect::<Vec<_>>(), expected);
                        }
                    }
                }
                for forward in [true, false] {
                    let key = (p, forward);
                    let cached = ranges
                        .first
                        .as_ref()
                        .filter(|(first, _)| *first == key)
                        .map(|(_, cursor)| cursor)
                        .or_else(|| ranges.cursors.get(&key));
                    assert_eq!(
                        cached.is_some_and(Option::is_some),
                        enabled && (!forward || has_pso || graph.store().has_overlay())
                    );
                }
            }
        }
    }

    /// Decoded rows use up the budget of a batch, rows that are read in place don't.
    #[test]
    fn decoded_ranges_are_charged_to_the_batch() {
        let triples: String = (0..320)
            .map(|i| format!("<urn:n{i}> <urn:p> <urn:hub> .\n"))
            .collect();
        let data = Graph::load_str(&triples, "turtle").unwrap();
        let compressed = data.fork().into_compressed();
        for (graph, decoded) in [(&data, 0), (&compressed, 320)] {
            let p = GraphView::new(graph).pred_id("urn:p").unwrap();
            let hub = GraphView::new(graph).pred_id("urn:hub").unwrap();
            let mut ranges = PredicateRanges::new(graph, 40);
            let before = ranges.remaining;
            assert_eq!(ranges.neighbors(hub, p, false).len(), 320);
            assert_eq!(before - ranges.remaining, decoded);
        }
    }

    #[test]
    fn point_scans_are_counted_for_outgoing_edges() {
        let graph = Graph::load_str("<urn:a> <urn:p> <urn:b> .", "turtle").unwrap();
        let id = |iri: &str| GraphView::new(&graph).pred_id(iri).unwrap();
        let count = || OUTGOING_POINT_SCANS.with(std::cell::Cell::get);
        let (a, b, p) = (id("urn:a"), id("urn:b"), id("urn:p"));
        let before = count();
        let mut ranges = PredicateRanges::new(&graph, 1);
        assert_eq!(ranges.neighbors(a, p, true).len(), 1);
        assert_eq!(count(), before + 1);
        assert_eq!(ranges.neighbors(b, p, false).len(), 1);
        assert_eq!(count(), before + 1);
    }

    // ---- pattern scans + invalid-IRI guards ----

    #[test]
    fn triples_invalid_predicate_iri_matches_nothing() {
        let g = graph(&[(ex("s"), &format!("{EX}p"), ex("o"))]);
        let v = GraphView::new(&g);
        // A syntactically invalid predicate IRI (contains a space) cannot name a
        // term, so the scan returns nothing rather than erroring.
        assert!(v.triples(None, Some("not a valid iri"), None).is_empty());
        // A well-formed but ABSENT predicate also matches nothing (dict miss).
        assert!(v
            .triples(None, Some(&format!("{EX}absent")), None)
            .is_empty());
        // The real predicate matches the one triple.
        assert_eq!(v.triples(None, Some(&format!("{EX}p")), None).len(), 1);
    }

    #[test]
    fn contains_respects_ground_terms_and_invalid_iri() {
        let g = graph(&[(ex("s"), &format!("{EX}p"), ex("o"))]);
        let v = GraphView::new(&g);
        assert!(v.contains(&ex("s"), &format!("{EX}p"), &ex("o")));
        // Wrong object — not present.
        assert!(!v.contains(&ex("s"), &format!("{EX}p"), &ex("other")));
        // A subject term absent from the dictionary — not present.
        assert!(!v.contains(&ex("ghost"), &format!("{EX}p"), &ex("o")));
        // An invalid predicate IRI — false, not a panic.
        assert!(!v.contains(&ex("s"), "bad iri", &ex("o")));
    }

    // ---- objects / subjects / dedup projections ----

    #[test]
    fn object_objects_subjects_and_str_object() {
        let g = graph(&[
            (ex("s"), &format!("{EX}p"), ex("a")),
            (ex("s"), &format!("{EX}p"), ex("b")),
            (ex("s"), &format!("{EX}label"), lit("hi")),
            (ex("t"), &format!("{EX}p"), ex("a")),
        ]);
        let v = GraphView::new(&g);
        // objects: both a and b (order not guaranteed → compare as a set).
        let mut objs: Vec<String> = v
            .objects(&ex("s"), &format!("{EX}p"))
            .iter()
            .map(|t| t.to_string())
            .collect();
        objs.sort();
        assert_eq!(objs, vec![ex("a").to_string(), ex("b").to_string()]);
        // object: the first (some) value of p; absent predicate → None.
        assert!(v.object(&ex("s"), &format!("{EX}p")).is_some());
        assert!(v.object(&ex("s"), &format!("{EX}absent")).is_none());
        // subjects of (p, a): both s and t.
        let mut subs: Vec<String> = v
            .subjects(&format!("{EX}p"), &ex("a"))
            .iter()
            .map(|t| t.to_string())
            .collect();
        subs.sort();
        assert_eq!(subs, vec![ex("s").to_string(), ex("t").to_string()]);
        // str_object: the lexical form of a literal object; None for an IRI object.
        assert_eq!(
            v.str_object(&ex("s"), &format!("{EX}label")),
            Some("hi".to_string())
        );
        assert_eq!(v.str_object(&ex("s"), &format!("{EX}p")), None);
    }

    #[test]
    fn subjects_of_and_objects_of_dedup() {
        // Two subjects each with the predicate twice over distinct objects: the
        // DISTINCT subjects of p is {s, t}; the DISTINCT objects is {a, b, c}.
        let g = graph(&[
            (ex("s"), &format!("{EX}p"), ex("a")),
            (ex("s"), &format!("{EX}p"), ex("b")),
            (ex("t"), &format!("{EX}p"), ex("b")),
            (ex("t"), &format!("{EX}p"), ex("c")),
        ]);
        let v = GraphView::new(&g);
        assert_eq!(v.subjects_of(&format!("{EX}p")).len(), 2);
        assert_eq!(v.objects_of(&format!("{EX}p")).len(), 3);
    }

    #[test]
    fn predicate_objects_lists_every_pair() {
        let g = graph(&[
            (ex("s"), &format!("{EX}p"), ex("a")),
            (ex("s"), &format!("{EX}q"), lit("x")),
        ]);
        let v = GraphView::new(&g);
        let mut pairs: Vec<(String, String)> = v
            .predicate_objects(&ex("s"))
            .into_iter()
            .map(|(p, o)| (p.to_string(), o.to_string()))
            .collect();
        pairs.sort();
        assert_eq!(pairs.len(), 2);
        assert!(pairs.iter().any(|(p, _)| p.ends_with("q>")));
    }

    // ---- has_type / instances_of / subclass closure ----

    #[test]
    fn has_type_direct_only_and_invalid_class() {
        let g = graph(&[(ex("alice"), RDF_TYPE, ex("Person"))]);
        let v = GraphView::new(&g);
        assert!(v.has_type(&ex("alice"), &format!("{EX}Person")));
        // has_type is direct (no subclass walk); a superclass is NOT a direct type.
        assert!(!v.has_type(&ex("alice"), &format!("{EX}Agent")));
        // An invalid class IRI → false, not a panic.
        assert!(!v.has_type(&ex("alice"), "not an iri"));
    }

    #[test]
    fn instances_of_walks_subclass_closure() {
        // Worker ⊑ Employee ⊑ Person. An instance of the most-derived class is an
        // instance of every ancestor.
        let g = graph(&[
            (ex("Employee"), RDFS_SUBCLASS_OF, ex("Person")),
            (ex("Worker"), RDFS_SUBCLASS_OF, ex("Employee")),
            (ex("alice"), RDF_TYPE, ex("Worker")),
            (ex("bob"), RDF_TYPE, ex("Employee")),
            (ex("carol"), RDF_TYPE, ex("Person")),
        ]);
        let v = GraphView::new(&g);
        // instances_of(Person) = closure {Person, Employee, Worker} typed nodes.
        let mut insts: Vec<String> = v
            .instances_of(&ex("Person"))
            .iter()
            .map(|t| t.to_string())
            .collect();
        insts.sort();
        assert_eq!(
            insts,
            vec![
                ex("alice").to_string(),
                ex("bob").to_string(),
                ex("carol").to_string()
            ]
        );
        // instances_of(Employee) excludes the Person-only carol.
        let mut insts: Vec<String> = v
            .instances_of(&ex("Employee"))
            .iter()
            .map(|t| t.to_string())
            .collect();
        insts.sort();
        assert_eq!(insts, vec![ex("alice").to_string(), ex("bob").to_string()]);
    }

    #[test]
    fn instances_of_dedupes_across_subclass_routes() {
        // A node typed BOTH as the class and a subclass must appear once.
        let g = graph(&[
            (ex("Sub"), RDFS_SUBCLASS_OF, ex("Super")),
            (ex("x"), RDF_TYPE, ex("Super")),
            (ex("x"), RDF_TYPE, ex("Sub")),
        ]);
        let v = GraphView::new(&g);
        assert_eq!(v.instances_of(&ex("Super")).len(), 1);
    }

    #[test]
    fn subclass_closure_is_cycle_safe_and_reflexive() {
        // A subclass CYCLE (A ⊑ B ⊑ A) must not loop forever; the closure is the
        // reflexive set {A, B}.
        let g = graph(&[
            (ex("A"), RDFS_SUBCLASS_OF, ex("B")),
            (ex("B"), RDFS_SUBCLASS_OF, ex("A")),
        ]);
        let v = GraphView::new(&g);
        let mut clo: Vec<String> = v
            .subclass_closure(&ex("A"))
            .iter()
            .map(|t| t.to_string())
            .collect();
        clo.sort();
        assert_eq!(clo, vec![ex("A").to_string(), ex("B").to_string()]);
        // A class with no declared subclasses → just itself (reflexive).
        assert_eq!(v.subclass_closure(&ex("Lonely")).len(), 1);
    }

    #[test]
    fn is_instance_of_walks_superclasses_and_rejects_literals() {
        let g = graph(&[
            (ex("Employee"), RDFS_SUBCLASS_OF, ex("Person")),
            (ex("alice"), RDF_TYPE, ex("Employee")),
        ]);
        let v = GraphView::new(&g);
        // Direct type.
        assert!(v.is_instance_of(&ex("alice"), &ex("Employee")));
        // Via the rdfs:subClassOf walk (Employee ⊑ Person).
        assert!(v.is_instance_of(&ex("alice"), &ex("Person")));
        // Not an instance of an unrelated class.
        assert!(!v.is_instance_of(&ex("alice"), &ex("Robot")));
        // A literal is never a SHACL instance of any class (early return).
        assert!(!v.is_instance_of(&lit("x"), &ex("Person")));
    }

    #[test]
    fn is_instance_of_handles_superclass_cycle() {
        // A ⊑ B ⊑ A with x typed A: the superclass walk must terminate.
        let g = graph(&[
            (ex("A"), RDFS_SUBCLASS_OF, ex("B")),
            (ex("B"), RDFS_SUBCLASS_OF, ex("A")),
            (ex("x"), RDF_TYPE, ex("A")),
        ]);
        let v = GraphView::new(&g);
        assert!(v.is_instance_of(&ex("x"), &ex("A")));
        assert!(v.is_instance_of(&ex("x"), &ex("B")));
        assert!(!v.is_instance_of(&ex("x"), &ex("Unrelated")));
    }

    // ---- list (lenient) vs list_strict (well-formed only) ----

    /// Build an `rdf:first`/`rdf:rest` chain over the given members rooted at a
    /// fresh blank node; the tail is `rdf:nil`. Returns (head, triples).
    fn well_formed_list(members: &[Term]) -> (Term, Vec<(Term, &'static str, Term)>) {
        let nil = iri(RDF_NIL);
        let mut triples: Vec<(Term, &'static str, Term)> = Vec::new();
        let mut next = nil.clone();
        // Build right-to-left so each cons cell points at the previously-built tail.
        for m in members.iter().rev() {
            let cell = Term::BlankNode(BlankNode::default());
            triples.push((cell.clone(), RDF_FIRST, m.clone()));
            triples.push((cell.clone(), RDF_REST, next.clone()));
            next = cell;
        }
        (next, triples)
    }

    #[test]
    fn list_and_list_strict_well_formed() {
        let (head, ts) = well_formed_list(&[ex("a"), ex("b"), ex("c")]);
        let g = graph(&ts);
        let v = GraphView::new(&g);
        let want = vec![ex("a"), ex("b"), ex("c")];
        assert_eq!(v.list(&head), want);
        assert_eq!(v.list_strict(&head), Some(want));
        // The empty list: rdf:nil with nothing attached.
        let empty = graph(&[(ex("s"), &format!("{EX}p"), ex("o"))]);
        let ev = GraphView::new(&empty);
        assert!(ev.list(&iri(RDF_NIL)).is_empty());
        assert_eq!(ev.list_strict(&iri(RDF_NIL)), Some(vec![]));
    }

    #[test]
    fn list_strict_rejects_literal_head() {
        let g = graph(&[(ex("s"), &format!("{EX}p"), ex("o"))]);
        let v = GraphView::new(&g);
        // A literal is never a SHACL list.
        assert_eq!(v.list_strict(&lit("x")), None);
        // The lenient walk also yields nothing for a literal head (no rdf:first).
        assert!(v.list(&lit("x")).is_empty());
    }

    #[test]
    fn list_strict_rejects_nil_with_extra_triples() {
        // rdf:nil carrying an rdf:first is NOT the empty list under the strict check.
        let g = graph(&[(iri(RDF_NIL), RDF_FIRST, ex("a"))]);
        let v = GraphView::new(&g);
        assert_eq!(v.list_strict(&iri(RDF_NIL)), None);
    }

    #[test]
    fn list_strict_rejects_duplicate_first_or_rest() {
        // A cons cell with TWO rdf:first values is malformed → rejected.
        let cell = Term::BlankNode(BlankNode::default());
        let g = graph(&[
            (cell.clone(), RDF_FIRST, ex("a")),
            (cell.clone(), RDF_FIRST, ex("b")),
            (cell.clone(), RDF_REST, iri(RDF_NIL)),
        ]);
        let v = GraphView::new(&g);
        assert_eq!(v.list_strict(&cell), None);
        // But the lenient `list` still extracts ONE member (it tolerates the
        // malformation) — exactly the silent-truncation `list_strict` guards against.
        assert_eq!(v.list(&cell).len(), 1);
    }

    #[test]
    fn list_strict_rejects_missing_first() {
        // A cell with only rdf:rest (no rdf:first) is not a well-formed list node.
        let cell = Term::BlankNode(BlankNode::default());
        let g = graph(&[(cell.clone(), RDF_REST, iri(RDF_NIL))]);
        let v = GraphView::new(&g);
        assert_eq!(v.list_strict(&cell), None);
        // Lenient `list` breaks at the missing rdf:first → empty.
        assert!(v.list(&cell).is_empty());
    }

    #[test]
    fn list_and_list_strict_reject_cycle() {
        // A cell whose rdf:rest points back at itself: a cycle via rdf:rest+.
        let cell = Term::BlankNode(BlankNode::default());
        let g = graph(&[
            (cell.clone(), RDF_FIRST, ex("a")),
            (cell.clone(), RDF_REST, cell.clone()),
        ]);
        let v = GraphView::new(&g);
        // list_strict rejects a cycle outright.
        assert_eq!(v.list_strict(&cell), None);
        // The lenient `list` is cycle-SAFE: it terminates, yielding the members
        // seen before re-entry (here the single 'a') rather than looping forever.
        assert_eq!(v.list(&cell), vec![ex("a")]);
    }

    /// The bounded reading of a list agrees with the two others, and counts its triples.
    #[test]
    fn a_bounded_list_is_the_same_list() {
        let first = |node: &str, o: &str| (ex(node), RDF_FIRST, ex(o));
        let rest = |node: &str, o: Term| (ex(node), RDF_REST, o);
        let nil = || iri(RDF_NIL);
        for (name, triples, head, read) in [
            ("empty", vec![first("other", "a")], nil(), 0),
            ("one", vec![first("l", "a"), rest("l", nil())], ex("l"), 2),
            (
                "two",
                vec![
                    first("l", "a"),
                    rest("l", ex("m")),
                    first("m", "b"),
                    rest("m", nil()),
                ],
                ex("l"),
                4,
            ),
            ("literal", vec![first("other", "a")], lit("l"), 0),
            ("no first", vec![rest("l", nil())], ex("l"), 1),
            ("no rest", vec![first("l", "a")], ex("l"), 1),
            (
                "two firsts",
                vec![first("l", "a"), first("l", "b"), rest("l", nil())],
                ex("l"),
                3,
            ),
            (
                "two rests",
                vec![first("l", "a"), rest("l", nil()), rest("l", ex("m"))],
                ex("l"),
                3,
            ),
            (
                "nil with a first",
                vec![(nil(), RDF_FIRST, ex("a"))],
                nil(),
                1,
            ),
            (
                "nil with a rest",
                vec![(nil(), RDF_REST, ex("a"))],
                nil(),
                1,
            ),
            (
                "cycle",
                vec![first("l", "a"), rest("l", ex("l"))],
                ex("l"),
                4,
            ),
        ] {
            let g = graph(&triples);
            let v = GraphView::new(&g);
            let (members, well_formed, counted) = v.list_within(&head, usize::MAX).unwrap();
            assert_eq!(members, v.list(&head), "{name}");
            assert_eq!(well_formed, v.list_strict(&head).is_some(), "{name}");
            assert_eq!(counted, read, "{name}");
            assert!(v.list_within(&head, read).is_some(), "{name}");
            if read > 0 {
                assert!(v.list_within(&head, read - 1).is_none(), "{name}");
            }
        }
    }

    #[test]
    fn list_lenient_truncates_malformed_tail() {
        // head -> a -> (cell with no rdf:rest): lenient `list` returns [a, b] then
        // stops; list_strict rejects because the second cell has no rdf:rest.
        let c1 = Term::BlankNode(BlankNode::default());
        let c2 = Term::BlankNode(BlankNode::default());
        let g = graph(&[
            (c1.clone(), RDF_FIRST, ex("a")),
            (c1.clone(), RDF_REST, c2.clone()),
            (c2.clone(), RDF_FIRST, ex("b")),
            // c2 has NO rdf:rest → malformed tail.
        ]);
        let v = GraphView::new(&g);
        assert_eq!(v.list(&c1), vec![ex("a"), ex("b")]);
        assert_eq!(v.list_strict(&c1), None);
    }

    #[test]
    fn graph_accessor_returns_underlying() {
        let g = graph(&[(ex("s"), &format!("{EX}p"), ex("o"))]);
        let v = GraphView::new(&g);
        // The seam SHACL-SPARQL uses: the accessor hands back the same graph.
        assert!(std::ptr::eq(v.graph(), &g));
    }
}

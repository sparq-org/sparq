//! SHACL-SPARQL constraints, component validators and SPARQL node expressions.
//!
//! Pre-binding inserts a table at BGP/path leaves, including OPTIONAL, EXISTS
//! and subquery scopes. Subquery projections are preserved. Blank terms use an
//! internal term-valued expression; ground triple terms can appear in VALUES.
//! Query-local function registries carry the supplied shapes' custom functions.
//!
//! Strict validation rejects disallowed algebra and declared solution failures.
//! Message precedence is solution, constraint/validator, component, then shape;
//! literal metadata and result-variable template substitutions are retained.

use crate::model::SparqlConstraint;
use crate::report::ValidationResult;
use crate::view::{GraphView, PredicateRanges, MIN_RANGE_PROBES, ROWS_PER_FOCUS};
use oxrdf::{Term, Variable};
use rustc_hash::{FxHashMap, FxHashSet};
use spargebra::algebra::{Expression, Function, GraphPattern};
use spargebra::term::{GroundTerm, NamedNodePattern, TermPattern};
use spargebra::{Query, SparqlParser};
use sparq_core::{dict::Id, Graph};
use sparq_engine::PreparedQuery;
use std::cell::Cell;

// Preserve announcements without enabling an extra optimizer pass.
fn parse_prepared(text: &str) -> Option<PreparedQuery> {
    let (query, versions) = sparq_engine::parse_versioned_query(SparqlParser::new(), text).ok()?;
    PreparedQuery::from_query_with_versions(query, versions).ok()
}

thread_local! {
    /// (sq-7d3dj.33.1) Per-thread monotonic count of `sh:sparql`
    /// constraint query executions (one per `sparq_engine::query_prepared` call the
    /// SHACL-SPARQL path makes). The per-focus-node path runs one query PER focus
    /// node — O(N_focus); the batched path ([`PreparedSparql::evaluate_batch`]) runs
    /// one query per ~10 000-focus chunk — O(N_focus / chunk). A perf-regression
    /// guard or an anti-vacuity test can assert the batched delta is ~O(#shapes),
    /// not O(#focus_nodes). Thread-local (not a global atomic) so a `validate` on one
    /// thread is not perturbed by a concurrent `validate` on another — the SHACL-SPARQL
    /// evaluation runs the query on the calling thread, so the count is exact there.
    /// Read via [`exec_count`].
    static SPARQL_EXEC_COUNT: Cell<u64> = const { Cell::new(0) };
}

/// (sq-7d3dj.33.1) Bumps the calling thread's `sh:sparql`
/// query-execution counter by one (called at each engine query the path runs).
fn bump_exec_count() {
    SPARQL_EXEC_COUNT.with(|c| c.set(c.get() + 1));
}

/// (sq-7d3dj.33.1) Read the calling thread's `sh:sparql`
/// query-execution counter (see [`SPARQL_EXEC_COUNT`]). Monotonic; snapshot before
/// and after a [`crate::validate`] call on the same thread and take the delta.
pub(crate) fn exec_count() -> u64 {
    SPARQL_EXEC_COUNT.with(Cell::get)
}

/// (sq-7d3dj.33.1) The maximum number of focus nodes injected into a
/// single batched `VALUES ?this { … }` execution. Very large focus sets are
/// chunked so query plans stay sane; chunking never changes the result set (the
/// VALUES table partitions cleanly by `?this`, and results are grouped by `?this`
/// afterwards regardless of chunk boundaries).
const FOCUS_BATCH_CHUNK: usize = 10_000;

/// One `($name, value)` pre-binding for a validator/constraint query: the value
/// is injected as a single-row `VALUES (?name) { (value) }` table. SHACL §6.3
/// pre-binds `$this`, `$value`, each shape parameter (`$paramName`) and (on a
/// property shape) `$PATH` this way.
pub(crate) type Binding<'a> = (&'a str, &'a Term);

/// (sq-0mjfd) The variable a `sh:sparql` constraint query always has
/// pre-bound: `$this` (the focus node). A SPARQL-based constraint COMPONENT
/// validator additionally pre-binds `$value` and each parameter — see
/// [`check_pre_binding`], which takes the pre-bound name set.
const PRE_BOUND_THIS: &[&str] = &["this", "currentShape", "shapesGraph"];

/// Which of `$currentShape` and `$shapesGraph` a query of a constraint or validator reads.
/// Only those are pre-bound: `$shapesGraph` needs a dataset that holds the shapes graph.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ShapeVariables {
    current_shape: bool,
    pub(crate) shapes_graph: bool,
}

impl ShapeVariables {
    fn of(pattern: &GraphPattern) -> Self {
        Self {
            current_shape: mentions_variable(pattern, "currentShape"),
            shapes_graph: mentions_variable(pattern, "shapesGraph"),
        }
    }

    /// Leaves out the names that `taken` reports.
    pub(crate) fn without(self, taken: impl Fn(&str) -> bool) -> Self {
        Self {
            current_shape: self.current_shape && !taken("currentShape"),
            shapes_graph: self.shapes_graph && !taken("shapesGraph"),
        }
    }

    fn any(self) -> bool {
        self.current_shape || self.shapes_graph
    }

    /// The name of the shapes graph, if the query reads it.
    pub(crate) fn graph_name(self) -> Option<Term> {
        self.shapes_graph
            .then(crate::functions::shapes_graph)
            .flatten()
    }

    /// The bindings for a constraint of `shape`, with the result of [`Self::graph_name`].
    pub(crate) fn bindings<'a>(
        self,
        shape: Option<&'a Term>,
        graph_name: Option<&'a Term>,
    ) -> impl Iterator<Item = Binding<'a>> + Clone {
        let shape = shape.filter(|_| self.current_shape);
        let shape = shape.map(|shape| ("currentShape", shape));
        shape
            .into_iter()
            .chain(graph_name.map(|name| ("shapesGraph", name)))
    }
}

/// A query violates the SHACL 1.2 pre-binding admission rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreBindingViolation {
    /// A `MINUS` clause — pre-binding is not defined across `MINUS`.
    Minus,
    /// An author-written VALUES table mentions a potentially pre-bound name.
    Values,
    /// A `SERVICE` (federated) clause — not evaluable under pre-binding here.
    Service,
    /// A `BIND (expr AS ?v)` that re-binds an already-pre-bound variable `?v`.
    RebindsPreBound(String),
}

impl PreBindingViolation {
    /// A human-readable explanation (for a `ShapeDiagnostic` / failure message).
    pub(crate) fn message(&self) -> String {
        match self {
            PreBindingViolation::Minus => {
                "SHACL-SPARQL pre-binding is not defined across a MINUS clause".to_string()
            }
            PreBindingViolation::Values => {
                "a VALUES table mentions a potentially pre-bound variable".to_string()
            }
            PreBindingViolation::Service => {
                "a SERVICE clause cannot be evaluated under SHACL pre-binding".to_string()
            }
            PreBindingViolation::RebindsPreBound(v) => {
                format!("a BIND re-binds the pre-bound variable ?{}", v)
            }
        }
    }
}

/// A parsed-and-validated `sh:sparql` constraint, ready to run per focus node.
/// Built once when the shapes model is parsed (so a malformed query is rejected
/// up front, not per focus node).
#[derive(Debug, Clone)]
pub(crate) struct PreparedSparql {
    /// The parsed `sh:select` algebra (prefixes already resolved at parse time).
    query: PreparedQuery,
    /// Whether the query has no scope/modifier requiring per-focus evaluation.
    batchable: bool,
    variables: ShapeVariables,
}

#[derive(Default)]
pub(crate) struct BatchedSparqlResult {
    pub(crate) results: Vec<ResultFields>,
    pub(crate) failures: usize,
}

/// The fixed second edge is a test, never a source of additional rows.
enum Membership {
    Triple(Id, Id),
    Subjects(FxHashSet<Id>),
}

impl Membership {
    fn plan(data: &Graph, edge: Id, p: Id, o: Id, foci: usize) -> Option<Self> {
        let pattern = [None, Some(p), Some(o)];
        let store = data.store();
        let count = store.estimate(&pattern);
        let budget = foci.saturating_mul(ROWS_PER_FOCUS);
        let edges = store.estimate(&[None, Some(edge), None]);
        // A reverse join can start with the matching subjects. Even with
        // cheap hash probes, shared objects cost a visit per incoming edge.
        if edges > budget
            && (edges > count.saturating_mul(64)
                || store
                    .pred_stat(edge)
                    .is_some_and(|s| s.ndv_obj > count.saturating_mul(16)))
        {
            return None;
        }
        // Cap the estimated probes since the predicate also includes non-targets.
        let probes = edges.min(budget);
        if probes < MIN_RANGE_PROBES || count > probes {
            // The predicate size bounds the number of store lookups.
            // Counting individual degrees can decode the same compressed
            // blocks again before the batched join.
            return (edges <= foci.max(MIN_RANGE_PROBES)).then_some(Self::Triple(p, o));
        }
        Some(Self::Subjects(
            GraphView::new(data).subject_ids(p, o).collect(),
        ))
    }

    fn matches(&self, data: &Graph, subject: Id) -> bool {
        match self {
            Self::Triple(p, o) => data.store().contains([subject, *p, *o]),
            Self::Subjects(ids) => ids.contains(&subject),
        }
    }
}

/// A SELECT over an outgoing edge and an optional ground test on its
/// object. With the subject fixed, the only free column is the object.
/// Both the scan and the join on that column visit it in dictionary order.
pub(crate) struct IndexedSelect {
    predicate: Id,
    required: Option<Membership>,
    columns: SolutionColumns,
    bind_this: bool,
}

/// A correlated edge in an otherwise empty WHERE contributes at most one
/// solution per focus. The other endpoint is local to EXISTS.
pub(crate) struct IndexedExists {
    predicate: Option<Id>,
    forward: bool,
    negated: bool,
    columns: SolutionColumns,
}

impl IndexedExists {
    pub(crate) fn solution(
        &self,
        ranges: &mut PredicateRanges<'_>,
        fid: Id,
        constraint: &SparqlConstraint,
    ) -> Option<(Term, ResultFields)> {
        // A missing predicate also satisfies NOT EXISTS.
        let found = self
            .predicate
            .is_some_and(|p| ranges.neighbors(fid, p, self.forward).len() != 0);
        if found == self.negated {
            return None;
        }
        let mut row = [Some(GraphView::new(ranges.data).term_of(fid))];
        let fields = self
            .columns
            .fields(&mut row, None, constraint.message.as_deref());
        Some((row[0].take().expect("bound ?this"), fields))
    }
}

/// A fixed predicate joining distinct variables. Repeating a variable
/// would require an equality test on the two endpoints.
fn variable_edge(
    edge: &spargebra::term::TriplePattern,
) -> Option<(&Variable, &oxrdf::NamedNode, &Variable)> {
    use spargebra::term::{NamedNodePattern, TermPattern};
    let (
        TermPattern::Variable(subject),
        NamedNodePattern::NamedNode(predicate),
        TermPattern::Variable(object),
    ) = (&edge.subject, &edge.predicate, &edge.object)
    else {
        return None;
    };
    (subject != object).then_some((subject, predicate, object))
}

impl PreparedSparql {
    fn projection(&self) -> Option<(&GraphPattern, &[Variable])> {
        if sparq_engine::view_empties_default_graph() {
            return None;
        }
        let Query::Select {
            dataset: None,
            pattern: GraphPattern::Project { inner, variables },
            ..
        } = self.query.query()
        else {
            return None;
        };
        Some((inner, variables))
    }

    /// Reserve this probe for the direct node-shape walk. Other walks can
    /// revisit foci or share their scan budget with property paths.
    pub(crate) fn indexed_exists(
        &self,
        data: &Graph,
        constraint: &SparqlConstraint,
    ) -> Option<IndexedExists> {
        if data.store().has_overlay() {
            return None;
        }
        let (GraphPattern::Filter { expr, inner }, [this]) = self.projection()? else {
            return None;
        };
        if this.as_str() != "this"
            || !matches!(inner.as_ref(), GraphPattern::Bgp { patterns } if patterns.is_empty())
        {
            return None;
        }
        let (expr, negated) = match expr {
            Expression::Not(e) => (e.as_ref(), true),
            e => (e, false),
        };
        let Expression::Exists(pattern) = expr else {
            return None;
        };
        let GraphPattern::Bgp { patterns } = pattern.as_ref() else {
            return None;
        };
        let [edge] = patterns.as_slice() else {
            return None;
        };
        let (subject, predicate, object) = variable_edge(edge)?;
        if subject != this && object != this {
            return None;
        }
        Some(IndexedExists {
            predicate: data.id_of(&predicate.clone().into()),
            forward: subject == this,
            negated,
            columns: SolutionColumns::new(
                std::slice::from_ref(this),
                crate::functions::messages(&constraint.node),
            ),
        })
    }

    /// Plan a projection shared by the ID-only and materialized focus walks.
    pub(crate) fn indexed_select(
        &self,
        ranges: &mut PredicateRanges<'_>,
        constraint: &SparqlConstraint,
        foci: usize,
    ) -> Option<IndexedSelect> {
        use spargebra::term::{NamedNodePattern, TermPattern};
        let (GraphPattern::Bgp { patterns }, variables) = self.projection()? else {
            return None;
        };
        let (edge, test) = match patterns.as_slice() {
            [edge] => (edge, None),
            [test, edge] if matches!(test.object, TermPattern::NamedNode(_)) => (edge, Some(test)),
            [edge, test] => (edge, Some(test)),
            _ => return None,
        };
        let (subject, predicate, object) = variable_edge(edge)?;
        if subject.as_str() != "this" || variables.iter().any(|v| v != subject && v != object) {
            return None;
        }
        let data = ranges.data;
        let predicate = data.id_of(&predicate.clone().into())?;
        let required = if let Some(test) = test {
            let (
                TermPattern::Variable(v),
                NamedNodePattern::NamedNode(p),
                TermPattern::NamedNode(o),
            ) = (&test.subject, &test.predicate, &test.object)
            else {
                return None;
            };
            if v != object {
                return None;
            }
            Some(Membership::plan(
                data,
                predicate,
                data.id_of(&p.clone().into())?,
                data.id_of(&o.clone().into())?,
                foci,
            )?)
        } else {
            None
        };
        if !ranges.can_probe_outgoing(predicate) {
            return None;
        }
        // Pre-binding adds ?this even when omitted. Hidden object variables
        // must stay hidden from the message template and result mapping.
        let messages = crate::functions::messages(&constraint.node);
        let columns = if variables.contains(object) {
            SolutionColumns::new(&[subject.clone(), object.clone()], messages)
        } else {
            SolutionColumns::new(std::slice::from_ref(subject), messages)
        };
        // The caller already has the focus for stamping and defaulting ?value.
        // Only message substitution can need a second copy in the row.
        let bind_this = columns.message.is_some()
            || (columns.templates.is_empty() && constraint.message.is_some())
            || columns
                .templates
                .iter()
                .any(|m| m.slots.iter().any(|s| s.column == 0));
        Some(IndexedSelect {
            predicate,
            required,
            columns,
            bind_this,
        })
    }
}

impl IndexedSelect {
    fn matches<'a>(
        &'a self,
        ranges: &'a mut PredicateRanges<'_>,
        fid: Id,
    ) -> impl Iterator<Item = (Id, Id)> + 'a {
        let data = ranges.data;
        ranges
            .neighbors(fid, self.predicate, true)
            .filter(move |&id| {
                self.required
                    .as_ref()
                    .is_none_or(|test| test.matches(data, id))
            })
            .map(move |id| (fid, id))
    }

    /// An indexed node shape visits each target once. Keep the matching
    /// IDs in traversal order so we can size the report before decoding
    /// terms. Stream shared reports, small target sets and projected
    /// ?failure rows, where the match count may not be the report size.
    pub(crate) fn emit_targets(
        &self,
        ranges: &mut PredicateRanges<'_>,
        sole_batch: bool,
        ids: &[Id],
        constraint: &SparqlConstraint,
        mut stamp: impl FnMut(Term, ResultFields) -> ValidationResult,
        out: &mut Vec<ValidationResult>,
    ) {
        let data = ranges.data;
        if !sole_batch || ids.len() < MIN_RANGE_PROBES || self.columns.failure.is_some() {
            for &fid in ids {
                let pairs = self.matches(ranges, fid);
                self.emit(data, None, pairs, constraint, &mut stamp, out);
            }
            return;
        }

        let mut pairs = Vec::new();
        for &fid in ids {
            for pair in self.matches(ranges, fid) {
                pairs.push(pair);
            }
        }
        out.reserve(pairs.len());
        self.emit(data, None, pairs.into_iter(), constraint, stamp, out);
    }

    fn emit(
        &self,
        data: &Graph,
        focus: Option<&Term>,
        pairs: impl Iterator<Item = (Id, Id)>,
        constraint: &SparqlConstraint,
        mut stamp: impl FnMut(Term, ResultFields) -> ValidationResult,
        out: &mut Vec<ValidationResult>,
    ) {
        let mut row = [None, None];
        let mut pairs = pairs.peekable();
        while let Some((fid, object)) = pairs.next() {
            // For ID-only targets, the ?this binding doubles as the focus.
            // Resolve it on the first match, after testing the object.
            if focus.is_none() || self.bind_this {
                row[0].get_or_insert_with(|| {
                    focus
                        .cloned()
                        .unwrap_or_else(|| GraphView::new(data).term_of(fid))
                });
            }
            if self.columns.names.len() == 2 {
                row[1] = Some(data.dict().term(object));
            }
            if let Some(fields) = self.columns.focus_fields(&mut row, focus, constraint) {
                // Matches for one focus are adjacent. Move its binding into
                // the last result so the next focus starts with an empty slot.
                let node = if pairs.peek().is_none_or(|&(next, _)| next != fid) {
                    row[0].take()
                } else {
                    row[0].clone()
                };
                let node = node
                    .or_else(|| focus.cloned())
                    .expect("indexed SELECT always binds the focus");
                out.push(stamp(node, fields));
            }
        }
    }
}

/// Keep the coverage rule with the plan used for this focus set.
pub(crate) enum SparqlBatch {
    Indexed(IndexedSelect),
    Grouped {
        groups: FxHashMap<Term, BatchedSparqlResult>,
        single_use: bool,
    },
}

impl SparqlBatch {
    #[cfg(test)]
    pub(crate) fn groups(&self) -> &FxHashMap<Term, BatchedSparqlResult> {
        let Self::Grouped { groups, .. } = self else {
            panic!("expected a grouped batch");
        };
        groups
    }

    /// Returns false for a focus that still needs per-focus evaluation.
    pub(crate) fn emit(
        &mut self,
        ranges: &mut PredicateRanges<'_>,
        focus: &Term,
        fid: Option<Id>,
        constraint: &SparqlConstraint,
        mut stamp: impl FnMut(Term, ResultFields) -> ValidationResult,
        out: &mut Vec<ValidationResult>,
    ) -> bool {
        let (groups, single_use) = match self {
            Self::Indexed(plan) => {
                if let Some(id) = fid.or_else(|| ranges.data.id_of(focus)) {
                    let data = ranges.data;
                    let pairs = plan.matches(ranges, id);
                    plan.emit(data, Some(focus), pairs, constraint, stamp, out);
                }
                return true;
            }
            Self::Grouped { groups, single_use } => (groups, *single_use),
        };
        let Some(group) = groups.get_mut(focus) else {
            return single_use && is_ground(focus);
        };
        // Record failures in the scope consuming the group, including revisits.
        for _ in 0..group.failures {
            crate::functions::record_failure(&constraint.node);
        }
        let stamp = |fields| stamp(focus.clone(), fields);
        if single_use {
            out.extend(group.results.drain(..).map(stamp));
        } else {
            out.extend(group.results.iter().cloned().map(stamp));
        }
        true
    }
}

impl PreparedSparql {
    /// Parse and check the author's SELECT before inserting pre-bindings.
    /// Malformed queries return `Ok(None)`; admission violations return `Err`.
    pub(crate) fn build(
        constraint: &SparqlConstraint,
    ) -> Result<Option<PreparedSparql>, PreBindingViolation> {
        let text = format!("{}\n{}", constraint.prefixes, constraint.select);
        let Some(query) = parse_prepared(&text) else {
            return Ok(None);
        };
        // Only SELECT is meaningful for sh:sparql; the solutions drive the result count.
        let Query::Select { pattern, .. } = query.query() else {
            return Ok(None);
        };
        // Check the author's algebra before inserting the adapter's own tables.
        let body = match pattern {
            GraphPattern::Project { inner, .. } => inner.as_ref(),
            other => other,
        };
        check_pre_binding(body, PRE_BOUND_THIS)?;
        let variables = ShapeVariables::of(pattern);
        let batchable = query_batchable(pattern) && !variables.any();
        Ok(Some(PreparedSparql {
            query,
            batchable,
            variables,
        }))
    }

    /// The syntax rule that the query breaks, see [`PreparedValidator::misuse`].
    pub(crate) fn misuse(&self, names_path: bool) -> Option<&'static str> {
        select_misuse(&self.query, names_path)
    }

    /// Whether this constraint can share a plan across the whole focus set.
    pub(crate) fn is_batchable(&self) -> bool {
        self.batchable
    }

    /// Runs the constraint for one `focus` node against `data`, pushing one
    /// [`ValidationResult`] per solution. `make_result` lets the caller stamp the
    /// shape-owned fields (source shape/component, severity, shape messages).
    ///
    /// This and [`Self::evaluate_batch`] share [`SolutionColumns::fields`].
    pub(crate) fn evaluate(
        &self,
        data: &sparq_core::Graph,
        focus: &Term,
        constraint: &SparqlConstraint,
        mut make_result: impl FnMut(ResultFields) -> ValidationResult,
        out: &mut Vec<ValidationResult>,
    ) {
        let graph_name = self.variables.graph_name();
        let mut bindings = vec![("this", focus)];
        bindings.extend(
            self.variables
                .bindings(constraint.current_shape.as_ref(), graph_name.as_ref()),
        );
        let Some(bound) = pre_bind_select(self.query.query(), &bindings) else {
            return; // focus node not expressible as a VALUES ground term (unreachable today)
        };
        bump_exec_count();
        let prepared = self.query.with_query(bound);
        let Ok(result) = crate::functions::query(data, &prepared, self.variables.shapes_graph)
        else {
            return; // a runtime query error → no solutions (lenient; never panics validate())
        };
        if result.rows.is_empty() {
            return;
        }
        let messages = crate::functions::messages(&constraint.node);
        let columns = SolutionColumns::new(&result.vars, messages);
        for mut row in result.rows {
            if let Some(fields) = columns.focus_fields(&mut row, Some(focus), constraint) {
                out.push(make_result(fields));
            }
        }
    }

    /// Plan direct focus lookups or group solutions for the report walk.
    /// A single-use batch covers every ground target implicitly. Reusable batches
    /// need explicit empty groups to distinguish nested non-targets from targets.
    pub(crate) fn evaluate_batch(
        &self,
        ranges: &mut PredicateRanges<'_>,
        foci: &[Term],
        constraint: &SparqlConstraint,
        single_use: bool,
    ) -> SparqlBatch {
        if single_use && foci.iter().all(|f| matches!(f, Term::NamedNode(_))) {
            if let Some(plan) = self.indexed_select(ranges, constraint, foci.len()) {
                return SparqlBatch::Indexed(plan);
            }
        }
        let data = ranges.data;
        let mut grouped: FxHashMap<Term, BatchedSparqlResult> = FxHashMap::default();
        let ground: Vec<&Term> = foci.iter().filter(|f| is_ground(f)).collect();
        if !single_use {
            grouped.reserve(ground.len());
            for f in &ground {
                grouped.entry((*f).clone()).or_default();
            }
        }
        let messages = crate::functions::messages(&constraint.node);
        for chunk in ground.chunks(FOCUS_BATCH_CHUNK) {
            let Some(bound) = pre_bind_select_multi(self.query.query(), "this", chunk) else {
                continue; // inexpressible term in the chunk (unreachable — all ground)
            };
            bump_exec_count();
            let prepared = self.query.with_query(bound);
            let Ok(result) = crate::functions::query(data, &prepared, false) else {
                continue; // runtime query error → no solutions for this chunk (lenient)
            };
            if single_use {
                grouped.reserve(result.rows.len().min(chunk.len()));
            }
            let columns = SolutionColumns::new(&result.vars, messages.iter().cloned());
            let Some(tpos) = columns.this else { continue };
            for mut row in result.rows {
                // Templates can reference any binding. Move ?this into the map
                // only after expanding them, and skip rows without a group key.
                let fields = (!columns.failure(&row))
                    .then(|| columns.fields(&mut row, None, constraint.message.as_deref()));
                let Some(this) = row.get_mut(tpos).and_then(Option::take) else {
                    continue;
                };
                let batch = grouped.entry(this).or_default();
                if let Some(fields) = fields {
                    batch.results.push(fields);
                } else {
                    batch.failures += 1;
                }
            }
        }
        SparqlBatch::Grouped {
            groups: grouped,
            single_use,
        }
    }
}

/// Positions in the executed SELECT, which can project extra pre-bound names.
struct SolutionColumns {
    names: Vec<String>,
    templates: Vec<MessageTemplate>,
    this: Option<usize>,
    value: Option<usize>,
    path: Option<usize>,
    message: Option<usize>,
    failure: Option<usize>,
}

impl SolutionColumns {
    fn new(vars: &[Variable], messages: impl IntoIterator<Item = Term>) -> Self {
        let pos = |name: &str| vars.iter().position(|v| v.as_str() == name);
        let names: Vec<_> = vars.iter().map(|v| v.as_str().to_owned()).collect();
        let templates = messages
            .into_iter()
            .filter_map(|m| {
                let Term::Literal(literal) = m else {
                    return None;
                };
                let slots = message_slots(literal.value(), &names).collect();
                Some(MessageTemplate { literal, slots })
            })
            .collect();
        Self {
            names,
            templates,
            this: pos("this"),
            value: pos("value"),
            path: pos("path"),
            message: pos("message"),
            failure: pos("failure"),
        }
    }

    fn failure(&self, row: &[Option<Term>]) -> bool {
        matches!(self.failure.and_then(|i| row.get(i)), Some(Some(Term::Literal(value)))
            if value.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#boolean"
                && matches!(value.value(), "true" | "1"))
    }

    /// Map a solution while validating its focus. Grouped solutions must
    /// instead defer failures until the corresponding focus is visited.
    fn focus_fields(
        &self,
        row: &mut [Option<Term>],
        focus: Option<&Term>,
        constraint: &SparqlConstraint,
    ) -> Option<ResultFields> {
        if self.failure(row) {
            crate::functions::record_failure(&constraint.node);
            return None;
        }
        Some(self.fields(row, focus, constraint.message.as_deref()))
    }

    /// SHACL §5.2.2 and §6.3 share the same solution mapping. A single-focus
    /// evaluation supplies the focus explicitly. Batches read it from ?this.
    fn fields(
        &self,
        row: &mut [Option<Term>],
        focus: Option<&Term>,
        fallback: Option<&str>,
    ) -> ResultFields {
        let limits = crate::limits::Limits::current();
        if !limits.count([], 0) {
            return ResultFields::default(); // The results are not used.
        }
        let messages = if let Some(Some(Term::Literal(l))) = self.message.and_then(|i| row.get(i)) {
            vec![substitute_literal(l, &self.names, row)]
        } else {
            self.templates.iter().map(|m| m.expand(row)).collect()
        };
        let default_message = messages
            .first()
            .map(term_lexical)
            .or_else(|| fallback.map(|m| substitute(m, &self.names, row)))
            .unwrap_or_else(|| "Violates SPARQL-based constraint".into());

        // Only an absent projection defaults to the focus. A projected but
        // unbound ?value stays absent. Take bindings after all substitutions.
        let value = match self.value {
            Some(i) => row.get_mut(i).and_then(Option::take),
            None => focus
                .or_else(|| self.this.and_then(|i| row.get(i)?.as_ref()))
                .cloned(),
        };
        let path = match self.path.and_then(|i| row.get_mut(i)?.take()) {
            Some(Term::NamedNode(n)) => Some(crate::path::Path::Predicate(n.into_string())),
            _ => None,
        };
        limits.count(value.iter().chain(&messages), default_message.len());
        ResultFields {
            value,
            path,
            default_message,
            messages,
        }
    }
}

/// A shared focus table is safe while every scope retains the partition key.
fn query_batchable(pattern: &GraphPattern) -> bool {
    partitioned(pattern, true)
}

fn partitioned(pattern: &GraphPattern, outer_projection: bool) -> bool {
    let expr_safe = |expr: &Expression| {
        let mut safe = true;
        walk_expr(&mut expr.clone(), &mut |p: &mut GraphPattern| {
            safe &= partitioned(p, false)
        });
        safe
    };
    match pattern {
        GraphPattern::Slice { .. } | GraphPattern::Reduced { .. } => false,
        GraphPattern::Project { inner, variables } => {
            (outer_projection || variables.iter().any(|v| v.as_str() == "this"))
                && partitioned(inner, false)
        }
        GraphPattern::Group {
            inner,
            variables,
            aggregates,
        } => {
            variables.iter().any(|v| v.as_str() == "this")
                && partitioned(inner, false)
                && aggregates.iter().all(|(_, a)| match a {
                    spargebra::algebra::AggregateExpression::FunctionCall { expr, .. } => {
                        expr_safe(expr)
                    }
                    _ => true,
                })
        }
        GraphPattern::Filter { inner, expr }
        | GraphPattern::Extend {
            inner,
            expression: expr,
            ..
        } => expr_safe(expr) && partitioned(inner, outer_projection),
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            expression.as_ref().is_none_or(expr_safe)
                && partitioned(left, false)
                && partitioned(right, false)
        }
        GraphPattern::Join { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right }
        | GraphPattern::Lateral { left, right } => {
            partitioned(left, false) && partitioned(right, false)
        }
        GraphPattern::OrderBy { inner, expression } => {
            expression.iter().all(|e| match e {
                spargebra::algebra::OrderExpression::Asc(e)
                | spargebra::algebra::OrderExpression::Desc(e) => expr_safe(e),
            }) && partitioned(inner, outer_projection)
        }
        GraphPattern::Distinct { inner }
        | GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. } => partitioned(inner, outer_projection),
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Values { .. } => true,
    }
}

// Include references in expressions and hidden subqueries, not just output variables.
fn mentions_variable(pattern: &GraphPattern, name: &str) -> bool {
    let mut found = false;
    pattern.on_in_scope_variable(|v| found |= v.as_str() == name);
    if found {
        return true;
    }
    let expr_mentions = |e: &Expression| expression_mentions(e, name);
    match pattern {
        GraphPattern::Filter { inner, expr }
        | GraphPattern::Extend { inner, expression: expr, .. } => {
            expr_mentions(expr) || mentions_variable(inner, name)
        }
        GraphPattern::LeftJoin { left, right, expression } => {
            expression.as_ref().is_some_and(expr_mentions)
                || mentions_variable(left, name) || mentions_variable(right, name)
        }
        GraphPattern::Join { left, right } | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } | GraphPattern::Lateral { left, right } => {
            mentions_variable(left, name) || mentions_variable(right, name)
        }
        GraphPattern::OrderBy { inner, expression } => {
            expression.iter().any(|e| match e {
                spargebra::algebra::OrderExpression::Asc(e)
                | spargebra::algebra::OrderExpression::Desc(e) => expr_mentions(e),
            }) || mentions_variable(inner, name)
        }
        GraphPattern::Group { inner, aggregates, .. } => {
            aggregates.iter().any(|(_, a)| matches!(a,
                spargebra::algebra::AggregateExpression::FunctionCall { expr, .. } if expr_mentions(expr)))
                || mentions_variable(inner, name)
        }
        GraphPattern::Project { inner, .. } | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner } | GraphPattern::Slice { inner, .. }
        | GraphPattern::Graph { inner, .. } | GraphPattern::Service { inner, .. } => mentions_variable(inner, name),
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Values { .. } => false,
    }
}

fn expression_mentions(e: &Expression, name: &str) -> bool {
    use Expression::*;
    match e {
        Variable(v) | Bound(v) => v.as_str() == name,
        Exists(p) => mentions_variable(p, name),
        Or(a, b)
        | And(a, b)
        | Equal(a, b)
        | SameTerm(a, b)
        | Greater(a, b)
        | GreaterOrEqual(a, b)
        | Less(a, b)
        | LessOrEqual(a, b)
        | Add(a, b)
        | Subtract(a, b)
        | Multiply(a, b)
        | Divide(a, b) => expression_mentions(a, name) || expression_mentions(b, name),
        In(a, args) => {
            expression_mentions(a, name) || args.iter().any(|a| expression_mentions(a, name))
        }
        UnaryPlus(a) | UnaryMinus(a) | Not(a) => expression_mentions(a, name),
        If(a, b, c) => {
            expression_mentions(a, name)
                || expression_mentions(b, name)
                || expression_mentions(c, name)
        }
        Coalesce(args) | FunctionCall(_, args) => args.iter().any(|a| expression_mentions(a, name)),
        NamedNode(_) | Literal(_) => false,
    }
}

/// The per-solution fields the SPARQL evaluation contributes; the caller fills in
/// the shape-owned fields (focus node, source shape/component, severity, messages).
#[derive(Clone, Default)]
pub(crate) struct ResultFields {
    pub value: Option<Term>,
    pub path: Option<crate::path::Path>,
    pub default_message: String,
    pub messages: Vec<Term>,
}

/// (sq-rnkdh) A parsed SHACL 1.2 **SPARQL-based node expression**
/// (`sh:select` / `sh:sparqlExpr`, SHACL 1.2 §"SPARQL-based Node Expressions"):
/// a SELECT query that, run with `$this` pre-bound to a focus node, yields the
/// output nodes as the bindings of its FIRST result variable. Used by the
/// SHACL-1.2 SPARQL-valued **targets** (`sh:targetNode [ sh:select … ]`) and the
/// SPARQL-valued **value nodes** of a property shape (`sh:values [ sh:select … ]`
/// / `[ sh:sparqlExpr … ]`). Built once at shapes-model parse so a malformed
/// query is rejected up front (`None`), not per focus node.
///
/// This deliberately reuses the always-on `sh:sparql` pre-binding machinery
/// ([`pre_bind_select`] / `sparq_engine::query_prepared`), so it works in BOTH
/// the default and `shacl-af` feature states (it is SHACL-1.2 core/SPARQL, not a
/// SHACL-AF rule).
#[derive(Debug, Clone)]
pub(crate) struct PreparedSelectExpr {
    /// The parsed SELECT algebra (prefixes already resolved at build time).
    query: PreparedQuery,
}

impl PreparedSelectExpr {
    /// Builds from a `sh:select` SELECT query (with its `sh:prefixes` prepended).
    /// `None` for a non-SELECT / unparsable query (ill-formed → the expression is
    /// dropped leniently, so its target/value set is empty rather than misfiring).
    pub(crate) fn build_select(prefixes: &str, select: &str) -> Option<PreparedSelectExpr> {
        let text = format!("{}\n{}", prefixes, select);
        let query = parse_prepared(&text)?;
        let Query::Select { pattern, .. } = query.query() else {
            return None;
        };
        reads_local_graphs(pattern, false).then_some(PreparedSelectExpr { query })
    }

    /// Builds from a `sh:sparqlExpr` SPARQL EXPRESSION string. The SHACL-1.2
    /// derivation wraps the expression in a single-solution projection
    /// `SELECT ((EXPR) AS ?result) WHERE {}`; running it with `$this` pre-bound
    /// evaluates the expression for the focus node and yields its value as the
    /// (single) output node. `None` if the derived query does not parse.
    pub(crate) fn build_expr(prefixes: &str, expr: &str) -> Option<PreparedSelectExpr> {
        let select = format!("SELECT (({}) AS ?result) WHERE {{ }}", expr);
        Self::build_select(prefixes, &select)
    }

    /// Evaluates the expression for `focus` against `data`, returning the output
    /// nodes (the bindings of the FIRST result variable, in solution order,
    /// duplicates preserved — the caller dedups/uses them as value nodes). An
    /// unbound first-variable solution contributes no node. A runtime query error
    /// yields an empty set (lenient; never panics `validate`).
    pub(crate) fn eval(&self, data: &sparq_core::Graph, focus: &Term) -> Vec<Term> {
        let Some(bound) = pre_bind_select(self.query.query(), &[("this", focus)]) else {
            return Vec::new();
        };
        Self::run(data, self.query.with_query(bound))
    }

    /// Whether the query keeps to the pre-binding rules when the variables `names` are
    /// pre-bound.
    pub(crate) fn check(&self, names: &[&str]) -> Result<(), PreBindingViolation> {
        match self.query.query() {
            Query::Select { pattern, .. } => check_pre_binding(pattern, names),
            _ => Ok(()),
        }
    }

    /// (sq-7d3dj.33.5) Batch-evaluates the node expression for ALL
    /// `foci` in ONE batched execution: injects a single `VALUES ?this { <f1> … }`
    /// (chunked at [`FOCUS_BATCH_CHUNK`]), executes once per chunk, then GROUPS the
    /// first-result-variable bindings by `?this` to build the per-focus value-node
    /// sets. This is the O(1)-query replacement for calling [`Self::eval`] per focus
    /// node (the O(N_focus) root cause for `sh:values` property shapes).
    ///
    /// Returns a map with an entry for EVERY expressible focus in `foci` (empty
    /// `Vec` when a focus yields no output nodes). A blank-node focus (not a VALUES
    /// ground term) is absent — identical to the empty-return of [`Self::eval`].
    pub(crate) fn eval_batch(
        &self,
        data: &sparq_core::Graph,
        foci: &[Term],
    ) -> FxHashMap<Term, Vec<Term>> {
        let mut grouped: FxHashMap<Term, Vec<Term>> = FxHashMap::default();
        let ground: Vec<&Term> = foci.iter().filter(|f| is_ground(f)).collect();
        for f in &ground {
            grouped.entry((*f).clone()).or_default();
        }
        for chunk in ground.chunks(FOCUS_BATCH_CHUNK) {
            let Some(bound) = pre_bind_select_multi(self.query.query(), "this", chunk) else {
                continue; // inexpressible term in chunk (unreachable — all ground)
            };
            bump_exec_count();
            let prepared = self.query.with_query(bound);
            let Ok(result) = crate::functions::query(data, &prepared, false) else {
                continue; // runtime query error → no nodes for this chunk (lenient)
            };
            // The output nodes are the bindings of the FIRST result variable (position 0).
            // pre_bind_select_multi appends ?this to the projection when absent, so the
            // author's first projected variable stays at position 0.
            let tpos = result.vars.iter().position(|v| v.as_str() == "this");
            for row in &result.rows {
                let Some(this) = tpos.and_then(|i| row.get(i)).and_then(|c| c.clone()) else {
                    continue;
                };
                if let Some(Some(node)) = row.first() {
                    grouped.entry(this).or_default().push(node.clone());
                }
            }
        }
        grouped
    }

    /// Runs a (possibly pre-bound) SELECT and collects the FIRST-result-variable
    /// bindings, skipping unbound rows. A runtime query error yields no nodes
    /// (lenient; never panics `validate`).
    fn run(data: &sparq_core::Graph, prepared: PreparedQuery) -> Vec<Term> {
        let Ok(result) = crate::functions::query(data, &prepared, false) else {
            return Vec::new();
        };
        // The output nodes are the bindings of the FIRST result variable. For an
        // `eval` (pre-bound) query the injection appends `?this` to the projection
        // only if it was absent, so the author's first projected variable stays at
        // position 0.
        let mut out = Vec::new();
        for row in &result.rows {
            if let Some(Some(t)) = row.first() {
                out.push(t.clone());
            }
        }
        out
    }
}

pub(crate) fn expression_query(
    view: &crate::view::GraphView,
    expr: &Term,
) -> Option<PreparedSelectExpr> {
    use crate::expansion::{note, take_query};
    let select = crate::model::query_text(view, expr, "select");
    let part = crate::model::query_text(view, expr, "sparqlExpr");
    if select.is_some() && part.is_some() {
        note(
            expr,
            "sparqlExpr",
            "a node expression has sh:select or sh:sparqlExpr, not both",
        );
    }
    let (local, text) = match (select, part) {
        (Some(text), _) => ("select", text),
        (None, Some(text)) => ("sparqlExpr", text),
        (None, None) => return None,
    };
    let prefixes = crate::model::collect_prefixes_from(
        view,
        &view.objects(expr, &crate::model::sh("prefixes")),
    );
    if !take_query(view, expr, local, prefixes.len(), text.len()) {
        return None;
    }
    let (built, kind) = if local == "select" {
        let kind =
            "the sh:select of a SPARQL-based node expression must parse as a SPARQL SELECT query";
        (PreparedSelectExpr::build_select(&prefixes, &text), kind)
    } else {
        let kind =
            "the sh:sparqlExpr of a SPARQL-based node expression must parse as a SPARQL expression";
        (PreparedSelectExpr::build_expr(&prefixes, &text), kind)
    };
    match &built {
        None => note(expr, local, kind),
        Some(e) if projection(e.query.query()).len() != 1 => {
            note(
                expr,
                local,
                "the sh:select of a SPARQL-based node expression must project one variable",
            );
        }
        Some(_) => {}
    }
    built
}

pub(crate) fn expression_bindings(
    expr: &PreparedSelectExpr,
    data: &sparq_core::Graph,
    bindings: &[Binding],
) -> Result<Vec<Term>, String> {
    let bound =
        pre_bind_select(expr.query.query(), bindings).ok_or("Invalid expression bindings")?;
    let result = crate::functions::query(data, &expr.query.with_query(bound), false)?;
    Ok(result
        .rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .collect())
}

/// SHACL-AF SPARQL functions return the `result` column, unlike SHACL 1.2
/// select expressions whose output is the first projected variable.
pub(crate) fn function_bindings(
    expr: &PreparedSelectExpr,
    data: &sparq_core::Graph,
    bindings: &[Binding],
) -> Result<Vec<Term>, String> {
    let bound = pre_bind_select(expr.query.query(), bindings).ok_or("Invalid function bindings")?;
    let result = crate::functions::query(data, &expr.query.with_query(bound), false)?;
    let Some(column) = result.vars.iter().position(|v| v.as_str() == "result") else {
        return Ok(Vec::new());
    };
    Ok(crate::view::dedup(
        result
            .rows
            .into_iter()
            .filter_map(|row| row.get(column).cloned().flatten()),
    ))
}

/// The CONSTRUCT `query` with `bindings` pre-bound.
#[cfg(feature = "shacl-af")]
pub(crate) fn pre_bind_construct(query: &Query, bindings: &[Binding]) -> Result<Query, String> {
    let Query::Construct {
        template,
        dataset,
        pattern,
        base_iri,
    } = query
    else {
        return Err("Expected CONSTRUCT".into());
    };
    Ok(Query::Construct {
        template: template.clone(),
        dataset: dataset.clone(),
        base_iri: base_iri.clone(),
        pattern: if bindings.is_empty() {
            pattern.clone()
        } else {
            inject_values(
                pattern,
                pre_bind_values(bindings).ok_or("Invalid rule bindings")?,
                bindings.iter().map(|(n, _)| *n),
            )
        },
    })
}

/// A rule's CONSTRUCT that pre-binds `$this`. `None` for any other query.
#[cfg(feature = "shacl-af")]
pub(crate) fn prepare_construct(text: &str) -> Option<Result<PreparedQuery, PreBindingViolation>> {
    let prepared = parse_prepared(text)?;
    let Query::Construct { pattern, .. } = prepared.query() else {
        return None;
    };
    Some(check_pre_binding(pattern, &["this"]).map(|()| prepared))
}

/// Even a host with federation enabled must keep shapes queries local.
/// Repair generators are further restricted to the default graph.
pub(crate) fn reads_local_graphs(pattern: &GraphPattern, default_only: bool) -> bool {
    struct Scan {
        default_only: bool,
        allowed: bool,
    }
    impl AlgebraVisitor for Scan {
        fn pattern(&mut self, pattern: &mut GraphPattern) {
            if matches!(pattern, GraphPattern::Service { .. })
                || (self.default_only && matches!(pattern, GraphPattern::Graph { .. }))
            {
                self.allowed = false;
            } else if self.allowed {
                walk_pattern(pattern, self);
            }
        }
    }
    let mut scan = Scan {
        default_only,
        allowed: true,
    };
    // The same walker visits EXISTS and subqueries in binding rewrites.
    scan.pattern(&mut pattern.clone());
    scan.allowed
}

/// The variables that a SELECT query projects.
fn projection(query: &Query) -> &[Variable] {
    let Query::Select { pattern, .. } = query else {
        return &[];
    };
    let mut pattern = pattern;
    loop {
        match pattern {
            GraphPattern::Project { variables, .. } => return variables,
            GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::Slice { inner, .. } => pattern = inner,
            _ => return &[],
        }
    }
}

/// The rule for the variable `PATH` in the queries of constraints and validators.
pub(crate) const PATH_USE: &str = "the variable PATH can only be the predicate of a triple pattern";

/// The rule for the queries of constraints and SELECT-based validators that `query` breaks.
/// `names_path` says whether its text has the variable `PATH`.
fn select_misuse(query: &PreparedQuery, names_path: bool) -> Option<&'static str> {
    let query = query.query();
    if !projection(query).iter().any(|v| v.as_str() == "this") {
        return Some("the query must project the variable this");
    }
    let Query::Select { pattern, .. } = query else {
        return None;
    };
    let mut other = PathElsewhere(false);
    if names_path {
        other.pattern(&mut pattern.clone());
    }
    other.0.then_some(PATH_USE)
}

/// Whether the variable `PATH` is anything else than the predicate of a triple. The
/// variables of a projection don't count, because `SELECT *` has them all.
struct PathElsewhere(bool);

impl PathElsewhere {
    fn variable(&mut self, variable: &Variable) {
        self.0 |= variable.as_str() == "PATH";
    }

    fn term(&mut self, term: &TermPattern) {
        match term {
            TermPattern::Variable(v) => self.variable(v),
            TermPattern::Triple(t) => {
                self.term(&t.subject);
                self.term(&t.object);
            }
            _ => {}
        }
    }

    fn name(&mut self, name: &NamedNodePattern) {
        if let NamedNodePattern::Variable(v) = name {
            self.variable(v);
        }
    }
}

impl AlgebraVisitor for PathElsewhere {
    fn expression(&mut self, expr: &mut Expression) {
        if let Expression::Variable(v) | Expression::Bound(v) = expr {
            self.variable(v);
        }
        walk_expr(expr, self);
    }

    fn pattern(&mut self, pattern: &mut GraphPattern) {
        match pattern {
            GraphPattern::Bgp { patterns } => {
                for t in patterns {
                    self.term(&t.subject);
                    self.term(&t.object);
                }
            }
            GraphPattern::Path {
                subject, object, ..
            } => {
                self.term(subject);
                self.term(object);
            }
            GraphPattern::Graph { name, .. } | GraphPattern::Service { name, .. } => {
                self.name(name);
            }
            GraphPattern::Extend { variable, .. } => self.variable(variable),
            GraphPattern::Values { variables, .. } => {
                variables.iter().for_each(|v| self.variable(v));
            }
            GraphPattern::Group {
                variables,
                aggregates,
                ..
            } => {
                variables.iter().for_each(|v| self.variable(v));
                aggregates.iter().for_each(|(v, _)| self.variable(v));
            }
            _ => {}
        }
        walk_pattern(pattern, self);
    }
}

/// Check admission rules in the author's algebra, including nested expressions.
/// Local VALUES and hidden subquery projections are permitted by SHACL 1.2.
pub(crate) fn check_pre_binding(
    pattern: &GraphPattern,
    in_scope: &[&str],
) -> Result<(), PreBindingViolation> {
    match pattern {
        GraphPattern::Minus { .. } => Err(PreBindingViolation::Minus),
        GraphPattern::Values { variables, .. } => {
            if variables.iter().any(|v| in_scope.contains(&v.as_str())) {
                Err(PreBindingViolation::Values)
            } else {
                Ok(())
            }
        }
        GraphPattern::Service { .. } => Err(PreBindingViolation::Service),
        GraphPattern::Extend {
            inner,
            variable,
            expression,
        } => {
            if in_scope.contains(&variable.as_str()) {
                return Err(PreBindingViolation::RebindsPreBound(
                    variable.as_str().to_string(),
                ));
            }
            check_expr(expression, in_scope)?;
            check_pre_binding(inner, in_scope)
        }
        GraphPattern::Project { inner, .. } => check_pre_binding(inner, in_scope),
        GraphPattern::Filter { expr, inner } => {
            check_expr(expr, in_scope)?;
            check_pre_binding(inner, in_scope)
        }
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            if let Some(expr) = expression {
                check_expr(expr, in_scope)?;
            }
            check_pre_binding(left, in_scope)?;
            check_pre_binding(right, in_scope)
        }
        GraphPattern::OrderBy { inner, expression } => {
            for e in expression {
                let (spargebra::algebra::OrderExpression::Asc(e)
                | spargebra::algebra::OrderExpression::Desc(e)) = e;
                check_expr(e, in_scope)?;
            }
            check_pre_binding(inner, in_scope)
        }
        GraphPattern::Group {
            inner, aggregates, ..
        } => {
            for (variable, aggregate) in aggregates {
                if in_scope.contains(&variable.as_str()) {
                    return Err(PreBindingViolation::RebindsPreBound(
                        variable.as_str().into(),
                    ));
                }
                if let spargebra::algebra::AggregateExpression::FunctionCall { expr, .. } =
                    aggregate
                {
                    check_expr(expr, in_scope)?;
                }
            }
            check_pre_binding(inner, in_scope)
        }
        // Single-child wrappers keep the outer scope; descend.
        GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. }
        | GraphPattern::Graph { inner, .. } => check_pre_binding(inner, in_scope),
        // Both children share the outer scope (a UNION branch / JOIN sibling / the
        // optional side of an OPTIONAL each keeps the pre-bound names in scope).
        // (#4291) A LATERAL's right side is evaluated per left solution with the
        // left's bindings substituted, so the pre-bound names are in scope on both
        // sides, exactly as for a JOIN.
        GraphPattern::Join { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Lateral { left, right } => {
            check_pre_binding(left, in_scope)?;
            check_pre_binding(right, in_scope)
        }
        // Leaves carry no pre-binding-affecting construct. No catch-all: the match
        // is exhaustive, so a new algebra variant is a compile error here rather
        // than a silent pass of the soundness check.
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } => Ok(()),
    }
}

// SHACL 1.0 Appendix A rejects all VALUES and subqueries that drop a
// potentially pre-bound name. Keep that policy explicit at the 1.0 entry point.
pub(crate) fn legacy_failures(
    model: &crate::model::ShapesModel,
) -> Vec<crate::model::PreBindingFailure> {
    let mut failures = Vec::new();
    for constraint in &model.sparql {
        if let Some(prepared) = &constraint.prepared {
            if legacy_query(&prepared.query, &["this"]) {
                failures.push(crate::model::PreBindingFailure {
                    node: constraint.node.clone(),
                    message: "Query violates the SHACL 1.0 pre-binding restrictions".into(),
                });
            }
        }
    }
    for component in &model.components {
        let mut names = vec!["this", "value"];
        names.extend(component.parameters.iter().map(|p| p.var.as_str()));
        for validator in [
            &component.validator,
            &component.node_validator,
            &component.property_validator,
        ]
        .into_iter()
        .flatten()
        {
            let (PreparedValidator::Ask(q) | PreparedValidator::Select(q)) = &validator.prepared;
            if legacy_query(q, &names) {
                failures.push(crate::model::PreBindingFailure {
                    node: component.node.clone(),
                    message: "Validator violates the SHACL 1.0 pre-binding restrictions".into(),
                });
            }
        }
    }
    failures
}

fn legacy_query(query: &PreparedQuery, names: &[&str]) -> bool {
    let pattern = match query.query() {
        Query::Select { pattern, .. } | Query::Ask { pattern, .. } => pattern,
        _ => return false,
    };
    let body = match pattern {
        GraphPattern::Project { inner, .. } => inner.as_ref(),
        other => other,
    };
    legacy_pattern(body, names)
}

fn legacy_pattern(p: &GraphPattern, names: &[&str]) -> bool {
    match p {
        GraphPattern::Values { .. } => true,
        GraphPattern::Project { inner, variables } => {
            names
                .iter()
                .any(|n| !variables.iter().any(|v| v.as_str() == *n))
                || legacy_pattern(inner, names)
        }
        GraphPattern::Filter { inner, expr }
        | GraphPattern::Extend {
            inner,
            expression: expr,
            ..
        } => {
            let mut illegal = false;
            walk_expr(&mut expr.clone(), &mut |p: &mut GraphPattern| {
                illegal |= legacy_pattern(p, names)
            });
            illegal || legacy_pattern(inner, names)
        }
        GraphPattern::Join { left, right }
        | GraphPattern::LeftJoin { left, right, .. }
        | GraphPattern::Union { left, right }
        | GraphPattern::Lateral { left, right }
        | GraphPattern::Minus { left, right } => {
            legacy_pattern(left, names) || legacy_pattern(right, names)
        }
        GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. }
        | GraphPattern::Group { inner, .. }
        | GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. } => legacy_pattern(inner, names),
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } => false,
    }
}

/// Mutable algebra traversal shared by pre-binding and rule-query rewrites.
pub(crate) trait AlgebraVisitor {
    fn expression(&mut self, expr: &mut Expression) {
        walk_expr(expr, self);
    }

    fn pattern(&mut self, pattern: &mut GraphPattern) {
        walk_pattern(pattern, self);
    }
}

// Pre-binding callbacks own the recursion into EXISTS patterns because each
// operation has its own admission, correlation or projection semantics.
impl<F: FnMut(&mut GraphPattern)> AlgebraVisitor for F {
    fn pattern(&mut self, pattern: &mut GraphPattern) {
        self(pattern);
    }
}

pub(crate) fn walk_expr<V: AlgebraVisitor + ?Sized>(expr: &mut Expression, visit: &mut V) {
    use Expression::*;
    match expr {
        Exists(p) => visit.pattern(p),
        Or(a, b)
        | And(a, b)
        | Equal(a, b)
        | SameTerm(a, b)
        | Greater(a, b)
        | GreaterOrEqual(a, b)
        | Less(a, b)
        | LessOrEqual(a, b)
        | Add(a, b)
        | Subtract(a, b)
        | Multiply(a, b)
        | Divide(a, b) => {
            visit.expression(a);
            visit.expression(b);
        }
        In(a, args) => {
            visit.expression(a);
            for a in args {
                visit.expression(a);
            }
        }
        UnaryPlus(a) | UnaryMinus(a) | Not(a) => visit.expression(a),
        If(a, b, c) => {
            visit.expression(a);
            visit.expression(b);
            visit.expression(c);
        }
        Coalesce(args) | FunctionCall(_, args) => {
            for a in args {
                visit.expression(a);
            }
        }
        NamedNode(_) | Literal(_) | Variable(_) | Bound(_) => {}
    }
}

pub(crate) fn walk_pattern<V: AlgebraVisitor + ?Sized>(p: &mut GraphPattern, visit: &mut V) {
    use GraphPattern::*;
    match p {
        Join { left, right }
        | Union { left, right }
        | Minus { left, right }
        | Lateral { left, right } => {
            visit.pattern(left);
            visit.pattern(right);
        }
        LeftJoin {
            left,
            right,
            expression,
        } => {
            visit.pattern(left);
            visit.pattern(right);
            if let Some(e) = expression {
                visit.expression(e);
            }
        }
        Filter { inner, expr }
        | Extend {
            inner,
            expression: expr,
            ..
        } => {
            visit.pattern(inner);
            visit.expression(expr);
        }
        OrderBy { inner, expression } => {
            visit.pattern(inner);
            for e in expression {
                let (spargebra::algebra::OrderExpression::Asc(e)
                | spargebra::algebra::OrderExpression::Desc(e)) = e;
                visit.expression(e);
            }
        }
        Group {
            inner, aggregates, ..
        } => {
            visit.pattern(inner);
            for (_, a) in aggregates {
                if let spargebra::algebra::AggregateExpression::FunctionCall { expr, .. } = a {
                    visit.expression(expr);
                }
            }
        }
        Graph { inner, .. }
        | Service { inner, .. }
        | Distinct { inner }
        | Reduced { inner }
        | Slice { inner, .. }
        | Project { inner, .. } => visit.pattern(inner),
        Bgp { .. } | Path { .. } | Values { .. } => {}
    }
}

fn check_expr(expr: &Expression, names: &[&str]) -> Result<(), PreBindingViolation> {
    let mut result = Ok(());
    walk_expr(&mut expr.clone(), &mut |p: &mut GraphPattern| {
        if result.is_ok() {
            result = check_pre_binding(p, names);
        }
    });
    result
}

fn bind_expr(expr: &Expression, values: &GraphPattern) -> Expression {
    // EXISTS sees the current outer row through the engine's correlation map.
    // Rebind that row's terms at the leaves, including empty OPTIONAL branches.
    let batched = matches!(values, GraphPattern::Values { bindings, .. } if bindings.len() > 1);
    let correlated;
    let values = if let GraphPattern::Values {
        variables,
        bindings,
    } = values
    {
        if bindings.len() > 1 {
            correlated = variables.iter().fold(
                GraphPattern::Bgp {
                    patterns: Vec::new(),
                },
                |inner, variable| GraphPattern::Extend {
                    inner: Box::new(inner),
                    variable: variable.clone(),
                    expression: Expression::Variable(variable.clone()),
                },
            );
            &correlated
        } else {
            values
        }
    } else {
        values
    };
    let mut expr = expr.clone();
    walk_expr(&mut expr, &mut |p: &mut GraphPattern| {
        // BGP and path correlation already work directly in the engine.
        if !batched || !matches!(p, GraphPattern::Bgp { .. } | GraphPattern::Path { .. }) {
            *p = push_values_down(p, values);
        }
    });
    expr
}

fn term_expression(term: &Term) -> Expression {
    match term {
        Term::NamedNode(n) => Expression::NamedNode(n.clone()),
        Term::Literal(l) => Expression::Literal(l.clone()),
        Term::BlankNode(b) => Expression::FunctionCall(
            Function::Custom(oxrdf::NamedNode::new_unchecked(crate::functions::BLANK)),
            vec![
                Expression::Literal(oxrdf::Literal::new_simple_literal(b.as_str())),
                Expression::Literal(oxrdf::Literal::new_simple_literal(
                    crate::functions::binding_token(),
                )),
            ],
        ),
        Term::Triple(t) => Expression::FunctionCall(
            Function::Triple,
            vec![
                term_expression(&t.subject.clone().into()),
                Expression::NamedNode(t.predicate.clone()),
                term_expression(&t.object),
            ],
        ),
    }
}

fn substitute_literal(l: &oxrdf::Literal, vars: &[String], row: &[Option<Term>]) -> Term {
    if !l.value().contains('{') {
        return l.clone().into();
    }
    message_literal(l, substitute(l.value(), vars, row))
}

fn message_literal(l: &oxrdf::Literal, text: String) -> Term {
    if let Some(lang) = l.language() {
        if let Some(dir) = l.direction() {
            oxrdf::Literal::new_directional_language_tagged_literal_unchecked(text, lang, dir)
                .into()
        } else {
            oxrdf::Literal::new_language_tagged_literal_unchecked(text, lang).into()
        }
    } else if l.datatype() == oxrdf::vocab::xsd::STRING {
        oxrdf::Literal::new_simple_literal(text).into()
    } else {
        oxrdf::Literal::new_typed_literal(text, l.datatype().into_owned()).into()
    }
}

/// Builds the single-row `VALUES (?n1 ?n2 …) { (v1 v2 …) }` table that pre-binds
/// each `(name, term)` in `bindings`. Returns `None` if any value is not
/// expressible as a SPARQL ground term (e.g. a blank node — see `term_to_ground`).
pub(crate) fn pre_bind_values(bindings: &[Binding]) -> Option<GraphPattern> {
    let mut variables = Vec::with_capacity(bindings.len());
    let mut row = Vec::with_capacity(bindings.len());
    let mut extra = Vec::new();
    for (name, term) in bindings {
        if let Some(ground) = term_to_ground(term) {
            variables.push(Variable::new_unchecked(*name));
            row.push(Some(ground));
        } else {
            extra.push((Variable::new_unchecked(*name), term_expression(term)));
        }
    }
    let mut table = GraphPattern::Values {
        variables,
        bindings: vec![row],
    };
    for (variable, expression) in extra {
        table = GraphPattern::Extend {
            inner: Box::new(table),
            variable,
            expression,
        };
    }
    Some(table)
}

/// (sq-7d3dj.33.1) Builds the MULTI-row `VALUES (?name) { (v1) (v2) … }`
/// table that pre-binds `name` to EACH term in `foci` (one row per focus), for the
/// batched `sh:sparql` path. Single column, N rows — as opposed to
/// [`pre_bind_values`]'s single-row/N-column shape. Returns `None` if any focus is
/// not a SPARQL ground term (all callers pre-filter to ground terms).
fn pre_bind_values_multi(name: &str, foci: &[&Term]) -> Option<GraphPattern> {
    let variables = vec![Variable::new_unchecked(name)];
    let mut bindings = Vec::with_capacity(foci.len());
    for f in foci {
        bindings.push(vec![Some(term_to_ground(f)?)]);
    }
    Some(GraphPattern::Values {
        variables,
        bindings,
    })
}

/// (sq-7d3dj.33.1) Pre-binds `name` to EVERY term in `foci` at once by
/// injecting the multi-row `VALUES` from [`pre_bind_values_multi`] through the SAME
/// [`inject_values`] push-down the single-focus [`pre_bind_select`] uses, so the
/// batched query is the per-focus query unioned over foci. `name` is added to the
/// projection so the executor returns it (used to group solutions by focus). The
/// batched result set is exactly the per-focus results' union because the natural
/// join on the distinct-`?this` VALUES is idempotent per branch.
fn pre_bind_select_multi(query: &Query, name: &str, foci: &[&Term]) -> Option<Query> {
    let Query::Select {
        dataset,
        pattern,
        base_iri,
    } = query
    else {
        return None;
    };
    let values = pre_bind_values_multi(name, foci)?;
    Some(Query::Select {
        dataset: dataset.clone(),
        pattern: inject_values(pattern, values, std::iter::once(name)),
        base_iri: base_iri.clone(),
    })
}

/// Pre-binds each `(name, value)` in `bindings` into a SELECT query by injecting a
/// single-row `VALUES` table joined under the projection, and ensures every bound
/// name is itself projected (so a consumer reading `?this` / `?value` back gets
/// the pre-bound term). Returns `None` for a non-SELECT query or an inexpressible
/// value. SHACL §5.2 (`$this`) and §6.3 (`$this`/`$value`/`$paramName`).
fn pre_bind_select(query: &Query, bindings: &[Binding]) -> Option<Query> {
    let Query::Select {
        dataset,
        pattern,
        base_iri,
    } = query
    else {
        return None;
    };
    let values = pre_bind_values(bindings)?;
    let names = bindings.iter().map(|(n, _)| *n);
    Some(Query::Select {
        dataset: dataset.clone(),
        pattern: inject_values(pattern, values, names),
        base_iri: base_iri.clone(),
    })
}

/// Pre-binds `bindings` into an ASK query's WHERE pattern (no projection to
/// extend) and returns the boolean. A SELECT-validator never reaches here.
/// `None` for a non-ASK query or an inexpressible value.
fn pre_bind_ask(query: &Query, bindings: &[Binding]) -> Option<Query> {
    let Query::Ask {
        dataset,
        pattern,
        base_iri,
    } = query
    else {
        return None;
    };
    let values = pre_bind_values(bindings)?;
    // An ASK's WHERE is wrapped in a (zero-variable) `Project`; descend through it
    // so the VALUES lands in its body while the ASK projection stays unchanged.
    let bound_pattern = match pattern {
        GraphPattern::Project { inner, variables } => GraphPattern::Project {
            inner: Box::new(push_values_owned(inner, values)),
            variables: variables.clone(),
        },
        other => push_values_owned(other, values),
    };
    Some(Query::Ask {
        dataset: dataset.clone(),
        pattern: bound_pattern,
        base_iri: base_iri.clone(),
    })
}

// Move a binding table through common unary scopes; branch scopes share the
// borrowed insertion below. Both paths apply the same expression pre-binding.
fn push_values_owned(pattern: &GraphPattern, values: GraphPattern) -> GraphPattern {
    match pattern {
        GraphPattern::Filter { expr, inner } => GraphPattern::Filter {
            expr: bind_expr(expr, &values),
            inner: Box::new(push_values_owned(inner, values)),
        },
        GraphPattern::Extend {
            inner,
            variable,
            expression,
        } => GraphPattern::Extend {
            expression: bind_expr(expression, &values),
            variable: variable.clone(),
            inner: Box::new(push_values_owned(inner, values)),
        },
        leaf @ (GraphPattern::Bgp { .. }
        | GraphPattern::Path { .. }
        | GraphPattern::Values { .. }
        | GraphPattern::Service { .. }) => GraphPattern::Join {
            left: Box::new(values),
            right: Box::new(leaf.clone()),
        },
        other => push_values_down(other, &values),
    }
}

/// Apply Values Insertion throughout the algebra. Expressions are traversed so
/// EXISTS receives its own tables; projections keep their original variables.
fn push_values_down(pattern: &GraphPattern, values: &GraphPattern) -> GraphPattern {
    match pattern {
        GraphPattern::Filter { expr, inner } => GraphPattern::Filter {
            expr: bind_expr(expr, values),
            inner: Box::new(push_values_down(inner, values)),
        },
        GraphPattern::Extend {
            inner,
            variable,
            expression,
        } => GraphPattern::Extend {
            inner: Box::new(push_values_down(inner, values)),
            variable: variable.clone(),
            expression: bind_expr(expression, values),
        },
        GraphPattern::OrderBy { inner, expression } => GraphPattern::OrderBy {
            inner: Box::new(push_values_down(inner, values)),
            expression: expression
                .iter()
                .map(|e| match e {
                    spargebra::algebra::OrderExpression::Asc(e) => {
                        spargebra::algebra::OrderExpression::Asc(bind_expr(e, values))
                    }
                    spargebra::algebra::OrderExpression::Desc(e) => {
                        spargebra::algebra::OrderExpression::Desc(bind_expr(e, values))
                    }
                })
                .collect(),
        },
        GraphPattern::Distinct { inner } => GraphPattern::Distinct {
            inner: Box::new(push_values_down(inner, values)),
        },
        GraphPattern::Reduced { inner } => GraphPattern::Reduced {
            inner: Box::new(push_values_down(inner, values)),
        },
        GraphPattern::Slice {
            inner,
            start,
            length,
        } => GraphPattern::Slice {
            inner: Box::new(push_values_down(inner, values)),
            start: *start,
            length: *length,
        },
        GraphPattern::Group {
            inner,
            variables,
            aggregates,
        } => GraphPattern::Group {
            inner: Box::new(push_values_down(inner, values)),
            variables: variables.clone(),
            aggregates: aggregates
                .iter()
                .map(|(v, a)| {
                    (
                        v.clone(),
                        match a {
                            spargebra::algebra::AggregateExpression::FunctionCall {
                                name,
                                expr,
                                distinct,
                            } => spargebra::algebra::AggregateExpression::FunctionCall {
                                name: name.clone(),
                                expr: bind_expr(expr, values),
                                distinct: *distinct,
                            },
                            other => other.clone(),
                        },
                    )
                })
                .collect(),
        },
        // A GRAPH block keeps the outer pre-bound variables in scope; descend.
        GraphPattern::Graph { name, inner } => {
            let graph = GraphPattern::Graph {
                name: name.clone(),
                inner: Box::new(push_values_down(inner, values)),
            };
            if matches!(name, spargebra::term::NamedNodePattern::Variable(_)) {
                GraphPattern::Join {
                    left: Box::new(values.clone()),
                    right: Box::new(graph),
                }
            } else {
                graph
            }
        }
        // Both sides of OPTIONAL receive the same pre-binding table.
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => GraphPattern::LeftJoin {
            left: Box::new(push_values_down(left, values)),
            right: Box::new(push_values_down(right, values)),
            expression: expression.as_ref().map(|e| bind_expr(e, values)),
        },
        GraphPattern::Minus { left, right } => GraphPattern::Minus {
            left: Box::new(push_values_down(left, values)),
            right: right.clone(),
        },
        // (sq-mue75) UNION: each branch is an independent scope; push
        // the pre-binding into BOTH so a variable used only inside one branch's
        // FILTER is bound there (shacl12 sparql/pre-binding-002).
        GraphPattern::Union { left, right } => GraphPattern::Union {
            left: Box::new(push_values_down(left, values)),
            right: Box::new(push_values_down(right, values)),
        },
        // (sq-mue75) JOIN: push into BOTH siblings so a sibling block
        // that wraps a FILTER over an empty inner still sees the binding (shacl12
        // sparql/pre-binding-005). Joining the single-row VALUES into a sibling
        // that does not mention the variable is idempotent (a cross product with
        // one deterministic row).
        GraphPattern::Join { left, right } => GraphPattern::Join {
            left: Box::new(push_values_down(left, values)),
            right: Box::new(push_values_down(right, values)),
        },
        // (#4291) LATERAL: the right side is a REQUIRED part evaluated once per
        // left solution (an inner join, not an optional/excluded side), so push
        // into BOTH, as for JOIN. Pushing into the right is sound: SHACL
        // pre-binding substitutes every occurrence of the variable, and a VALUES
        // join inside the right only drops right-rows whose pre-bound variable
        // disagrees with the focus row the left already carries. Without the
        // right-side push a pre-bound variable used only inside the LATERAL block
        // would be unbound there.
        GraphPattern::Lateral { left, right } => GraphPattern::Lateral {
            left: Box::new(push_values_down(left, values)),
            right: Box::new(push_values_down(right, values)),
        },
        GraphPattern::Project { inner, variables } => GraphPattern::Project {
            inner: Box::new(push_values_down(inner, values)),
            variables: variables.clone(),
        },
        // A leaf: join the table here so its bindings flow up
        // into every parent. Listed exhaustively (no catch-all) so a new algebra
        // variant must be classified here rather than silently treated as a leaf.
        other @ (GraphPattern::Bgp { .. }
        | GraphPattern::Path { .. }
        | GraphPattern::Values { .. }
        | GraphPattern::Service { .. }) => GraphPattern::Join {
            left: Box::new(values.clone()),
            right: Box::new(other.clone()),
        },
    }
}

/// Joins `values` into a SELECT pattern at the right depth: it descends through
/// the solution-modifier wrappers (`Distinct`/`Reduced`/`Slice`/`OrderBy`) so the
/// VALUES table lands *below* them (a `LIMIT`/`DISTINCT` must apply to the
/// pre-bound results, not the other way around), then joins it under the
/// `Project`'s inner and adds every pre-bound `names` variable to the projection
/// if absent. If there is no `Project` (`SELECT *`), it joins at that point — the
/// pre-bound variables surface regardless.
pub(crate) fn inject_values<'a>(
    pattern: &GraphPattern,
    values: GraphPattern,
    names: impl Iterator<Item = &'a str>,
) -> GraphPattern {
    match pattern {
        GraphPattern::Project { inner, variables } => {
            let mut variables = variables.clone();
            for name in names {
                if !variables.iter().any(|v| v.as_str() == name) {
                    variables.push(Variable::new_unchecked(name));
                }
            }
            // Push the VALUES down through the WHERE pattern so a pre-bound
            // variable used only inside a FILTER/BIND is still in scope there.
            GraphPattern::Project {
                inner: Box::new(push_values_owned(inner, values)),
                variables,
            }
        }
        GraphPattern::Distinct { inner } => GraphPattern::Distinct {
            inner: Box::new(inject_values(inner, values, names)),
        },
        GraphPattern::Reduced { inner } => GraphPattern::Reduced {
            inner: Box::new(inject_values(inner, values, names)),
        },
        GraphPattern::Slice {
            inner,
            start,
            length,
        } => GraphPattern::Slice {
            inner: Box::new(inject_values(inner, values, names)),
            start: *start,
            length: *length,
        },
        GraphPattern::OrderBy { inner, expression } => GraphPattern::OrderBy {
            inner: Box::new(inject_values(inner, values, names)),
            expression: expression.clone(),
        },
        // No projection wrapper (SELECT *): push down; the bound vars surface regardless.
        other => push_values_owned(other, values),
    }
}

fn is_ground(term: &Term) -> bool {
    match term {
        Term::NamedNode(_) | Term::Literal(_) => true,
        Term::BlankNode(_) => false,
        Term::Triple(t) => {
            matches!(t.subject, oxrdf::NamedOrBlankNode::NamedNode(_)) && is_ground(&t.object)
        }
    }
}

/// Convert a term representable by the VALUES ground-term vocabulary.
fn term_to_ground(t: &Term) -> Option<GroundTerm> {
    GroundTerm::try_from(t.clone()).ok()
}

/// Borrow the prefix and lexical text when a slot needs no formatting.
fn lexical_parts(t: &Term) -> Option<(&'static str, &str)> {
    match t {
        Term::NamedNode(n) => Some(("", n.as_str())),
        Term::Literal(l) => Some(("", l.value())),
        Term::BlankNode(b) => Some(("_:", b.as_str())),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

fn term_lexical(t: &Term) -> String {
    match lexical_parts(t) {
        Some(("", text)) => text.to_owned(),
        Some((prefix, text)) => [prefix, text].concat(),
        None => t.to_string(),
    }
}

/// A constraint or validator message has the same placeholders across a
/// SELECT's rows. Resolve names against its projection once. A solution's own
/// ?message is dynamic and uses the same parser directly.
struct MessageTemplate {
    literal: oxrdf::Literal,
    slots: Vec<MessageSlot>,
}

#[derive(Clone, Copy)]
struct MessageSlot {
    start: usize,
    end: usize,
    column: usize,
}

fn message_slots<'a>(
    template: &'a str,
    vars: &'a [String],
) -> impl Iterator<Item = MessageSlot> + 'a {
    let mut next = 0;
    std::iter::from_fn(move || loop {
        let start = next + template[next..].find('{')?;
        let after = start + 1;
        let close = after + template[after..].find('}')?;
        next = close + 1;
        let Some(name) = template[after..close].trim().strip_prefix(['?', '$']) else {
            continue;
        };
        if let Some(column) = vars.iter().position(|v| v == name) {
            return Some(MessageSlot {
                start,
                end: next,
                column,
            });
        }
    })
}

impl MessageTemplate {
    fn expand(&self, row: &[Option<Term>]) -> Term {
        if self.slots.is_empty() {
            return self.literal.clone().into();
        }
        let text = self.literal.value();
        let mut capacity = text.len();
        for slot in &self.slots {
            // Leave unbound slots intact and avoid formatting triples twice.
            if let Some((prefix, value)) = row
                .get(slot.column)
                .and_then(Option::as_ref)
                .and_then(lexical_parts)
            {
                capacity = capacity - (slot.end - slot.start) + prefix.len() + value.len();
            }
        }
        let expanded = expand_message(text, self.slots.iter().copied(), row, capacity);
        message_literal(&self.literal, expanded)
    }
}

/// SHACL §5.2.2 leaves unknown and unbound slots verbatim. Copy them with
/// the surrounding text, only splitting at slots with a binding.
fn expand_message(
    template: &str,
    slots: impl Iterator<Item = MessageSlot>,
    row: &[Option<Term>],
    capacity: usize,
) -> String {
    let limits = crate::limits::Limits::current();
    let mut out = String::with_capacity(if limits.fits(capacity) { capacity } else { 0 });
    let mut next = 0;
    for slot in slots {
        let Some(term) = row.get(slot.column).and_then(Option::as_ref) else {
            continue;
        };
        out.push_str(&template[next..slot.start]);
        if let Some((prefix, value)) = lexical_parts(term) {
            // A message can name a long value very many times.
            if !limits.fits(out.len() + value.len()) {
                return out;
            }
            out.push_str(prefix);
            out.push_str(value);
        } else {
            out.push_str(&term.to_string());
        }
        next = slot.end;
    }
    out.push_str(&template[next..]);
    out
}

fn substitute(template: &str, vars: &[String], row: &[Option<Term>]) -> String {
    expand_message(template, message_slots(template, vars), row, template.len())
}

// =============================================================================
// SHACL §6 — SPARQL-based constraint COMPONENTS (sq-sm2).
//
// A `sh:ConstraintComponent` declares parameters (`sh:parameter` → `sh:path`)
// and a validator (`sh:validator` / `sh:nodeValidator` / `sh:propertyValidator`)
// carrying a `sh:ask` or `sh:select` query. When a shape uses the component's
// parameter predicates, the component activates: the parameter VALUES, `$this`,
// `$value` and (on a property shape) `$PATH` are pre-bound, and the validator
// runs — reusing the same VALUES-injection pre-binding + solution→result mapping
// as the §5.2 `sh:sparql` path above.
// =============================================================================

/// A compiled component validator: either an ASK query (run per value node;
/// ASK=false → one violation) or a SELECT query (run per focus node; each
/// solution → one violation, §5.2 mapping). Built once when the shapes model is
/// parsed (so a malformed query is rejected up front, not per focus node).
#[derive(Debug, Clone)]
pub(crate) enum PreparedValidator {
    Ask(PreparedQuery),
    Select(PreparedQuery),
}

impl PreparedValidator {
    /// Which variables about the shape the query reads.
    pub(crate) fn shape_variables(&self) -> ShapeVariables {
        let (Self::Ask(query) | Self::Select(query)) = self;
        match query.query() {
            Query::Select { pattern, .. } | Query::Ask { pattern, .. } => {
                ShapeVariables::of(pattern)
            }
            _ => ShapeVariables::default(),
        }
    }

    /// (sq-0mjfd) Checks the query for a pre-binding violation (§6.3 pre-binds `$this`,
    /// `$value` and each parameter), when the variables `pre_bound` are pre-bound.
    pub(crate) fn check(&self, pre_bound: &[&str]) -> Result<(), PreBindingViolation> {
        let (Self::Ask(query) | Self::Select(query)) = self;
        match query.query() {
            Query::Select { pattern, .. } => {
                // A SELECT-based validator has no `$value`.
                let names = pre_bound.iter().copied().filter(|n| *n != "value");
                check_pre_binding(pattern, &names.collect::<Vec<_>>())
            }
            Query::Ask { pattern, .. } => check_pre_binding(pattern, pre_bound),
            _ => Ok(()),
        }
    }

    /// The syntax rule that the query breaks. `names_path` says whether its text has the
    /// variable `PATH`.
    pub(crate) fn misuse(&self, names_path: bool) -> Option<&'static str> {
        match self {
            Self::Ask(_) => None,
            Self::Select(query) => select_misuse(query, names_path),
        }
    }

    /// Parses a validator's query text (prefixes already prepended): an ASK form
    /// is an [`Ask`](Self::Ask), a SELECT form a [`Select`](Self::Select), any
    /// other form (or an unparsable query) is `None` (ill-formed → skipped).
    pub(crate) fn build(text: &str, is_ask: bool) -> Option<PreparedValidator> {
        let query = parse_prepared(text)?;
        match (query.query(), is_ask) {
            (Query::Ask { .. }, true) => Some(PreparedValidator::Ask(query)),
            (Query::Select { .. }, false) => Some(PreparedValidator::Select(query)),
            _ => None,
        }
    }
}

/// Substitutes `{?name}` / `{$name}` placeholders in a validator `sh:message`
/// with the given `bindings` (the pre-bound `$this` / `$value` / `$paramName`
/// terms). Used by the ASK-validator path, which has no solution row to draw
/// `{?var}` values from (SHACL §6.3 message templates over pre-bound params).
#[cfg(test)]
fn substitute_bindings(template: &str, bindings: &[Binding]) -> String {
    let names: Vec<String> = bindings.iter().map(|(n, _)| (*n).to_string()).collect();
    let row: Vec<Option<Term>> = bindings.iter().map(|(_, t)| Some((*t).clone())).collect();
    substitute(template, &names, &row)
}

pub(crate) fn substitute_message_bindings(messages: &[Term], bindings: &[Binding]) -> Vec<Term> {
    if messages.is_empty() {
        return Vec::new();
    }
    let names: Vec<String> = bindings.iter().map(|(n, _)| (*n).to_string()).collect();
    let row: Vec<_> = bindings.iter().map(|(_, t)| Some((*t).clone())).collect();
    messages
        .iter()
        .filter_map(|m| match m {
            Term::Literal(l) => Some(substitute_literal(l, &names, &row)),
            _ => None,
        })
        .collect()
}

/// Runs an ASK validator for one `value` node (SHACL §6.3): pre-binds `$this`,
/// `$value`, the shape's parameter VALUES and (on a property shape) `$PATH`, and
/// returns `true` when the value VIOLATES the constraint (ASK = false). A query
/// that fails to pre-bind (inexpressible value) or errors at runtime is treated
/// as conforming (lenient — never panics validate()).
pub(crate) fn ask_violates(
    query: &PreparedQuery,
    data: &sparq_core::Graph,
    bindings: &[Binding],
    shapes_graph: bool,
) -> bool {
    let Some(bound) = pre_bind_ask(query.query(), bindings) else {
        return false;
    };
    let prepared = query.with_query(bound);
    match crate::functions::ask(data, &prepared, shapes_graph) {
        Ok(holds) => !holds, // ASK true = conforms; ASK false = violation
        Err(_) => false,
    }
}

/// Runs a SELECT validator for one `focus` node (SHACL §6.3): each returned
/// solution is one violation, mapped exactly as the §5.2 `sh:sparql` path
/// (`?value`/`?path`/`?message` → result fields, with `{?var}` message
/// substitution). `bindings` carries `$this`, the parameter VALUES and (on a
/// property shape) `$PATH`. `message` is the component's `sh:message`, if any.
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_validate(
    query: &PreparedQuery,
    data: &sparq_core::Graph,
    focus: &Term,
    bindings: &[Binding],
    shapes_graph: bool,
    messages: &[Term],
    mut make_result: impl FnMut(ResultFields) -> ValidationResult,
    out: &mut Vec<ValidationResult>,
) {
    let Some(bound) = pre_bind_select(query.query(), bindings) else {
        return;
    };
    let prepared = query.with_query(bound);
    let Ok(result) = crate::functions::query(data, &prepared, shapes_graph) else {
        return;
    };
    if result.rows.is_empty() {
        return;
    }
    let columns = SolutionColumns::new(&result.vars, messages.iter().cloned());
    for mut row in result.rows {
        if columns.failure(&row) {
            crate::functions::record_failure(focus);
            continue;
        }
        let fields = columns.fields(&mut row, Some(focus), None);
        out.push(make_result(fields));
    }
}

// =============================================================================
// 🤖 SPARQ agent — sq-qcnn.1 (epic sq-qcnn test-quality program).
//
// Correctness coverage for the DARK branches of the SHACL-SPARQL pre-binding
// (`sh:sparql` §5.2 and the §6 component validators): the deep-algebra arms of
// `push_values_down` (Group / Slice / Distinct / Reduced / OrderBy / Minus) and
// the fail-closed error paths of `ask_violates` / `select_validate` /
// `PreparedSparql::evaluate` / `pre_bind_ask` / `PreparedValidator::build`.
//
// Two complementary layers:
//   * STRUCTURAL — drive `push_values_down` directly over a hand-shaped
//     `Modifier { Filter { Bgp } }` algebra and assert the load-bearing
//     invariant: the pre-binding VALUES table is JOINED at the deepest leaf
//     (BELOW the modifier and the FILTER), with the modifier wrapper preserved
//     unchanged. This is the real production recursion (not a mock).
//   * SEMANTIC — run a real `sh:select` / `sh:ask` validator whose WHERE wraps
//     the FILTER in each solution-modifier shape against real data, and assert
//     the conforms/violation count derived BY HAND from SHACL §5.2 / §6.3 (the
//     pre-bound `$this` / `$value` / `$param` stays in scope through the
//     modifier, so the constraint evaluates correctly).
//
// Test-only: no behaviour change. (The provably-equivalent `func.rs:318` mutant
// noted on sq-qcnn.1 is in a different module and is deliberately not chased.)
// =============================================================================
#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{Literal, NamedNode};
    use spargebra::algebra::GraphPattern;
    use sparq_core::Graph;

    /// Parse a SELECT and return its top-level WHERE pattern.
    fn select_pattern(q: &str) -> GraphPattern {
        match SparqlParser::new().parse_query(q).unwrap() {
            Query::Select { pattern, .. } => pattern,
            other => panic!("expected SELECT, got {:?}", other),
        }
    }

    /// A `Filter { Bgp }` leaf to nest under a solution modifier — exactly the
    /// shape an authored `{ ?this :p ?v . FILTER(?v > 0) }` produces.
    fn filter_bgp() -> GraphPattern {
        // `SELECT * { ?this :p ?v . FILTER(?v > 0) }` => Project { Filter { Bgp } };
        // unwrap the Project to get the inner Filter { Bgp }.
        match select_pattern("SELECT * WHERE { ?this <http://x/p> ?v . FILTER(?v > 0) }") {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        }
    }

    /// A single-row VALUES table binding `?this` to an IRI (the pre-binding the
    /// production code injects).
    fn values_this() -> GraphPattern {
        let term = Term::NamedNode(NamedNode::new("http://example.org/n").unwrap());
        pre_bind_values(&[("this", &term)]).unwrap()
    }

    /// Assert that `pushed` is `Wrapper -> … -> Filter { Join { Values, Bgp } }`:
    /// the modifier wrapper(s) are preserved above, and the VALUES table is joined
    /// at the deepest leaf (BELOW the FILTER). Walks past the modifier shells the
    /// caller named (`wrappers`), then a Filter, then the Join.
    fn assert_values_at_leaf(pushed: &GraphPattern, descend_filter: bool) {
        // Descend any chain down to the Join that wraps Values + the BGP leaf.
        fn find_values_join(p: &GraphPattern) -> bool {
            match p {
                GraphPattern::Join { left, right } => {
                    matches!(**left, GraphPattern::Values { .. })
                        && matches!(**right, GraphPattern::Bgp { .. })
                        || find_values_join(left)
                        || find_values_join(right)
                }
                GraphPattern::Filter { inner, .. }
                | GraphPattern::Extend { inner, .. }
                | GraphPattern::OrderBy { inner, .. }
                | GraphPattern::Distinct { inner }
                | GraphPattern::Reduced { inner }
                | GraphPattern::Slice { inner, .. }
                | GraphPattern::Group { inner, .. } => find_values_join(inner),
                GraphPattern::Minus { left, .. } | GraphPattern::LeftJoin { left, .. } => {
                    find_values_join(left)
                }
                _ => false,
            }
        }
        assert!(
            find_values_join(pushed),
            "VALUES table not joined at the deepest leaf: {:?}",
            pushed
        );
        if descend_filter {
            // The FILTER must STILL wrap the join (the pre-bound vars are in scope
            // inside it) — i.e. there is a Filter somewhere above the Values join.
            fn has_filter_above_join(p: &GraphPattern) -> bool {
                match p {
                    GraphPattern::Filter { inner, .. } => {
                        find_values_join_inner(inner) || has_filter_above_join(inner)
                    }
                    GraphPattern::Extend { inner, .. }
                    | GraphPattern::OrderBy { inner, .. }
                    | GraphPattern::Distinct { inner }
                    | GraphPattern::Reduced { inner }
                    | GraphPattern::Slice { inner, .. }
                    | GraphPattern::Group { inner, .. } => has_filter_above_join(inner),
                    GraphPattern::Minus { left, .. } | GraphPattern::LeftJoin { left, .. } => {
                        has_filter_above_join(left)
                    }
                    _ => false,
                }
            }
            fn find_values_join_inner(p: &GraphPattern) -> bool {
                match p {
                    GraphPattern::Join { left, .. } => {
                        matches!(**left, GraphPattern::Values { .. })
                    }
                    GraphPattern::Filter { inner, .. } => find_values_join_inner(inner),
                    _ => false,
                }
            }
            assert!(
                has_filter_above_join(pushed),
                "FILTER no longer wraps the pre-binding join: {:?}",
                pushed
            );
        }
    }

    // --- push_values_down: deep-algebra arms (structural invariant) ----------

    #[test]
    fn push_values_down_through_group() {
        let inner = GraphPattern::Group {
            inner: Box::new(filter_bgp()),
            variables: vec![Variable::new_unchecked("this")],
            aggregates: vec![],
        };
        let out = push_values_down(&inner, &values_this());
        // Group preserved on top; VALUES joined below the FILTER at the BGP leaf.
        assert!(matches!(out, GraphPattern::Group { .. }), "{:?}", out);
        assert_values_at_leaf(&out, true);
    }

    #[test]
    fn push_values_down_through_slice() {
        let inner = GraphPattern::Slice {
            inner: Box::new(filter_bgp()),
            start: 1,
            length: Some(5),
        };
        let out = push_values_down(&inner, &values_this());
        // The Slice (LIMIT/OFFSET) MUST stay above the pre-binding join.
        match &out {
            GraphPattern::Slice { start, length, .. } => {
                assert_eq!(*start, 1);
                assert_eq!(*length, Some(5));
            }
            other => panic!("expected Slice, got {:?}", other),
        }
        assert_values_at_leaf(&out, true);
    }

    #[test]
    fn push_values_down_through_distinct() {
        let inner = GraphPattern::Distinct {
            inner: Box::new(filter_bgp()),
        };
        let out = push_values_down(&inner, &values_this());
        assert!(matches!(out, GraphPattern::Distinct { .. }), "{:?}", out);
        assert_values_at_leaf(&out, true);
    }

    #[test]
    fn push_values_down_through_reduced() {
        let inner = GraphPattern::Reduced {
            inner: Box::new(filter_bgp()),
        };
        let out = push_values_down(&inner, &values_this());
        assert!(matches!(out, GraphPattern::Reduced { .. }), "{:?}", out);
        assert_values_at_leaf(&out, true);
    }

    #[test]
    fn push_values_down_through_order_by() {
        let inner = match select_pattern(
            "SELECT * WHERE { ?this <http://x/p> ?v . FILTER(?v > 0) } ORDER BY ?v",
        ) {
            // `Project { OrderBy { Filter { Bgp } } }` => take the OrderBy inner.
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        };
        assert!(matches!(inner, GraphPattern::OrderBy { .. }));
        let out = push_values_down(&inner, &values_this());
        assert!(matches!(out, GraphPattern::OrderBy { .. }), "{:?}", out);
        assert_values_at_leaf(&out, true);
    }

    #[test]
    fn push_values_down_through_minus_binds_left_only() {
        // `Minus { left, right }` => VALUES joins into the (required) LEFT only;
        // the RIGHT (the excluded set) is left untouched (SHACL §6.3: pre-bind the
        // value everywhere it occurs in the REQUIRED pattern).
        let inner = match select_pattern(
            "SELECT * WHERE { ?this <http://x/p> ?v MINUS { ?this <http://x/q> ?w } }",
        ) {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        };
        assert!(matches!(inner, GraphPattern::Minus { .. }));
        let out = push_values_down(&inner, &values_this());
        match &out {
            GraphPattern::Minus { left, right } => {
                // Left now joins the VALUES table; right is unchanged (still a Bgp).
                assert!(
                    matches!(
                        &**left,
                        GraphPattern::Join { left: jl, .. } if matches!(**jl, GraphPattern::Values { .. })
                    ),
                    "MINUS left should join VALUES, got {:?}",
                    left
                );
                assert!(
                    matches!(&**right, GraphPattern::Bgp { .. }),
                    "MINUS right must be untouched, got {:?}",
                    right
                );
            }
            other => panic!("expected Minus, got {:?}", other),
        }
    }

    #[test]
    fn push_values_down_left_join_binds_left_only() {
        // OPTIONAL => LeftJoin; the pre-binding joins the required LEFT only.
        let inner = match select_pattern(
            "SELECT * WHERE { ?this <http://x/p> ?v OPTIONAL { ?this <http://x/q> ?w } }",
        ) {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        };
        assert!(matches!(inner, GraphPattern::LeftJoin { .. }));
        let out = push_values_down(&inner, &values_this());
        match &out {
            GraphPattern::LeftJoin { left, .. } => assert!(
                matches!(
                    &**left,
                    GraphPattern::Join { left: jl, .. } if matches!(**jl, GraphPattern::Values { .. })
                ),
                "LeftJoin left should join VALUES, got {:?}",
                left
            ),
            other => panic!("expected LeftJoin, got {:?}", other),
        }
    }

    // --- (sq-mue75) push_values_down: the new multi-scope arms --------
    //
    // UNION / sibling-JOIN / sub-SELECT projection. Each pre-bound variable must
    // reach EVERY scope it can appear in (shacl12 sparql/pre-binding-002/005/007),
    // not just one descent chain. Structural assertions over the real recursion.

    /// Is there a `Join { Values, … }` directly under `p` (the pre-binding join)?
    fn values_join_here(p: &GraphPattern) -> bool {
        matches!(p, GraphPattern::Join { left, .. } if matches!(**left, GraphPattern::Values { .. }))
    }

    /// Does some node in `p`'s subtree wrap the FILTER over a `Join { Values, … }`
    /// (i.e. the pre-binding is in scope INSIDE the filter)?
    fn filter_over_values_join(p: &GraphPattern) -> bool {
        match p {
            GraphPattern::Filter { inner, .. } => {
                values_join_here(inner) || filter_over_values_join(inner)
            }
            GraphPattern::Join { left, right }
            | GraphPattern::Union { left, right }
            | GraphPattern::Minus { left, right }
            | GraphPattern::LeftJoin { left, right, .. } => {
                filter_over_values_join(left) || filter_over_values_join(right)
            }
            GraphPattern::Project { inner, .. }
            | GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::Slice { inner, .. }
            | GraphPattern::OrderBy { inner, .. }
            | GraphPattern::Group { inner, .. }
            | GraphPattern::Extend { inner, .. } => filter_over_values_join(inner),
            _ => false,
        }
    }

    #[test]
    fn push_values_down_into_both_union_branches() {
        // pre-binding-002: `{ FILTER(false) } UNION { FILTER($this = <x>) }`.
        // The VALUES must be joined under BOTH branches' FILTER so $this is in
        // scope inside each (joining ABOVE the Union leaves it unbound there).
        let inner = match select_pattern(
            "SELECT $this WHERE { { FILTER(false) } UNION { FILTER(?this = <http://x/n>) } }",
        ) {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        };
        assert!(matches!(inner, GraphPattern::Union { .. }), "{:?}", inner);
        let out = push_values_down(&inner, &values_this());
        match &out {
            GraphPattern::Union { left, right } => {
                // Each branch is `Filter { Join { Values, Bgp } }`.
                assert!(
                    matches!(&**left, GraphPattern::Filter { inner, .. } if values_join_here(inner)),
                    "UNION left branch missing pre-binding: {:?}",
                    left
                );
                assert!(
                    matches!(&**right, GraphPattern::Filter { inner, .. } if values_join_here(inner)),
                    "UNION right branch missing pre-binding: {:?}",
                    right
                );
            }
            other => panic!("expected Union, got {:?}", other),
        }
    }

    #[test]
    fn push_values_down_into_join_siblings() {
        // pre-binding-005: `{ FILTER(bound($this)) } ?this :p "L" . FILTER(bound($this))`.
        // The inner `{ FILTER(bound($this)) }` sibling-block wraps a FILTER over an
        // EMPTY inner; the pre-binding must reach inside it (not just the first
        // descent), so $this is bound in that filter too.
        let inner = match select_pattern(
            "SELECT $this WHERE { { FILTER(bound(?this)) } ?this <http://x/p> \"L\" }",
        ) {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        };
        assert!(matches!(inner, GraphPattern::Join { .. }), "{:?}", inner);
        let out = push_values_down(&inner, &values_this());
        match &out {
            GraphPattern::Join { left, right } => {
                // The FILTER sibling now wraps a Values-join (its empty inner is
                // bound); the BGP sibling is joined with Values directly.
                assert!(
                    filter_over_values_join(left),
                    "JOIN sibling FILTER block not pre-bound: {:?}",
                    left
                );
                assert!(
                    values_join_here(right) || filter_over_values_join(right),
                    "JOIN BGP sibling not pre-bound: {:?}",
                    right
                );
            }
            other => panic!("expected Join, got {:?}", other),
        }
    }

    #[test]
    fn push_values_down_through_projecting_subselect() {
        // pre-binding-007: `{ SELECT $this WHERE { FILTER($this = <x>) } }`. The
        // inner sub-SELECT explicitly projects ?this, so it stays in scope inside;
        // the pre-binding must descend THROUGH the Project to the FILTER.
        let inner = match select_pattern(
            "SELECT $this WHERE { { SELECT $this WHERE { FILTER(?this = <http://x/n>) } } }",
        ) {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        };
        assert!(matches!(inner, GraphPattern::Project { .. }), "{:?}", inner);
        let out = push_values_down(&inner, &values_this());
        match &out {
            GraphPattern::Project { inner, variables } => {
                assert!(
                    variables.iter().any(|v| v.as_str() == "this"),
                    "sub-SELECT must keep ?this projected: {:?}",
                    variables
                );
                assert!(
                    filter_over_values_join(inner),
                    "sub-SELECT FILTER not pre-bound: {:?}",
                    inner
                );
            }
            other => panic!("expected Project, got {:?}", other),
        }
    }

    #[test]
    fn push_values_down_through_select_star_subselect() {
        let inner = match select_pattern(
            "SELECT $this WHERE { { SELECT * WHERE { FILTER(?this = <http://x/n>) } } }",
        ) {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        };
        let out = push_values_down(&inner, &values_this());
        assert!(
            matches!(&out, GraphPattern::Project { inner, variables }
            if variables.is_empty() && filter_over_values_join(inner)),
            "{out:?}"
        );
    }

    #[test]
    fn push_values_down_through_graph_block() {
        // (sq-mue75) A GRAPH block keeps the outer pre-bound variable in
        // scope; the pre-binding descends into its inner.
        let inner = GraphPattern::Graph {
            name: spargebra::term::NamedNodePattern::NamedNode(
                NamedNode::new("http://g/named").unwrap(),
            ),
            inner: Box::new(filter_bgp()),
        };
        let out = push_values_down(&inner, &values_this());
        match &out {
            GraphPattern::Graph { inner, .. } => assert!(
                filter_over_values_join(inner),
                "GRAPH inner not pre-bound: {:?}",
                inner
            ),
            other => panic!("expected Graph, got {:?}", other),
        }
    }

    /// The WHERE of `q` (a top-level SELECT), unwrapped from its result Project.
    fn where_of(q: &str) -> GraphPattern {
        match select_pattern(q) {
            GraphPattern::Project { inner, .. } => *inner,
            other => other,
        }
    }

    #[test]
    fn push_values_down_into_both_lateral_sides() {
        // (#4291) LATERAL { L } { R }: R is evaluated once per L-solution, as an
        // inner (required) join. Pushing the pre-binding into L is the Join case;
        // pushing it into R is sound because SHACL pre-binding is substitution of
        // every occurrence, and R is required, so a VALUES join inside R only
        // drops R-rows whose `?this` disagrees with the focus (which the outer
        // join on `?this` would drop anyway). Without the R push, a `$this` used
        // only inside the LATERAL block is UNBOUND there.
        let inner = where_of(
            "SELECT $this WHERE { ?s <http://x/p> ?o LATERAL { FILTER(?this = <http://x/n>) } }",
        );
        assert!(matches!(inner, GraphPattern::Lateral { .. }), "{:?}", inner);
        let out = push_values_down(&inner, &values_this());
        match &out {
            GraphPattern::Lateral { left, right } => {
                assert!(
                    values_join_here(left),
                    "LATERAL left side not pre-bound: {:?}",
                    left
                );
                assert!(
                    filter_over_values_join(right),
                    "LATERAL right-side FILTER not pre-bound: {:?}",
                    right
                );
            }
            other => panic!("expected Lateral preserved on top, got {:?}", other),
        }
    }

    #[test]
    fn push_values_down_lateral_right_subselect_preserves_projection() {
        let inner = where_of(
            "SELECT $this WHERE { ?s <http://x/p> ?o LATERAL { SELECT * WHERE { FILTER(?this = <http://x/n>) } } }",
        );
        let out = push_values_down(&inner, &values_this());
        assert!(
            matches!(&out, GraphPattern::Lateral { right, .. }
            if matches!(&**right, GraphPattern::Project { inner, variables }
                if variables.is_empty() && filter_over_values_join(inner))),
            "{out:?}"
        );
    }

    // --- inject_values: solution-modifier descent (Reduced/Slice/OrderBy) -----

    #[test]
    fn inject_values_descends_distinct_reduced_slice_orderby() {
        let this = Term::NamedNode(NamedNode::new("http://example.org/n").unwrap());
        // Each top-level modifier above the Project is descended by inject_values
        // (the LIMIT/DISTINCT/ORDER BY apply to the PRE-BOUND results), then the
        // bound var is added to the projection.
        for q in [
            "SELECT DISTINCT ?this WHERE { ?this <http://x/p> ?v . FILTER(?v > 0) }",
            "SELECT REDUCED ?this WHERE { ?this <http://x/p> ?v . FILTER(?v > 0) }",
            "SELECT ?this WHERE { ?this <http://x/p> ?v . FILTER(?v > 0) } ORDER BY ?v LIMIT 3",
        ] {
            let query = SparqlParser::new().parse_query(q).unwrap();
            let bound = pre_bind_select(&query, &[("this", &this)]).unwrap();
            // The pre-bound `?this` must surface in the projection (so a consumer
            // reading it back gets the focus node).
            let Query::Select { pattern, .. } = &bound else {
                unreachable!()
            };
            assert!(
                projection_contains(pattern, "this"),
                "?this not projected for `{}`: {:?}",
                q,
                pattern
            );
        }
    }

    /// Does some Project under `p` list a variable named `name`?
    fn projection_contains(p: &GraphPattern, name: &str) -> bool {
        match p {
            GraphPattern::Project { inner, variables } => {
                variables.iter().any(|v| v.as_str() == name) || projection_contains(inner, name)
            }
            GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::Slice { inner, .. }
            | GraphPattern::OrderBy { inner, .. }
            | GraphPattern::Filter { inner, .. }
            | GraphPattern::Group { inner, .. }
            | GraphPattern::Extend { inner, .. } => projection_contains(inner, name),
            GraphPattern::Join { left, right } | GraphPattern::Minus { left, right } => {
                projection_contains(left, name) || projection_contains(right, name)
            }
            _ => false,
        }
    }

    // --- pre_bind_ask: descend the ASK Project, bind through a modifier --------

    #[test]
    fn pre_bind_ask_descends_into_project_and_modifier() {
        let value = Term::Literal(Literal::new_simple_literal("abcdef"));
        // `ASK { FILTER(STRLEN(STR($value)) <= 3) }` => Project { Filter { Bgp } }.
        let q = SparqlParser::new()
            .parse_query("ASK { FILTER (STRLEN(STR(?value)) <= 3) }")
            .unwrap();
        let bound = pre_bind_ask(&q, &[("value", &value)]).unwrap();
        let Query::Ask { pattern, .. } = &bound else {
            panic!("expected ASK")
        };
        // The outer Project shell is preserved; VALUES joined below the FILTER.
        match pattern {
            GraphPattern::Project { inner, .. } => assert_values_at_leaf(inner, true),
            other => panic!("expected Project shell, got {:?}", other),
        }
    }

    // --- semantic: a real validator whose WHERE uses each modifier ------------

    fn graph(ttl: &str) -> Graph {
        Graph::load_str(ttl, "turtle").unwrap()
    }

    const DATA: &str = r#"
        @prefix ex: <http://example.org/> .
        ex:alice ex:age 30 ; ex:tag "a", "b" .
        ex:bob   ex:age -1 ; ex:tag "c" .
    "#;

    /// SELECT-component validator: run per focus, each solution is a violation.
    /// The WHERE shape (Group/OrderBy/Slice/Minus over the FILTER) must NOT change
    /// the answer — the pre-bound `$this` stays in scope through the modifier.
    fn select_violations(select: &str, focus_iri: &str) -> usize {
        let data = graph(DATA);
        let query = SparqlParser::new().parse_query(select).unwrap();
        let validator = match query {
            Query::Select { .. } => query,
            _ => panic!("expected SELECT"),
        };
        let focus = Term::NamedNode(NamedNode::new(focus_iri).unwrap());
        let bindings: &[Binding] = &[("this", &focus)];
        let mut out = Vec::new();
        select_validate(
            &validator.into(),
            &data,
            &focus,
            bindings,
            false,
            &[],
            |f: ResultFields| ValidationResult {
                focus_node: focus.clone(),
                path: f.path,
                value: f.value,
                source_shape: Term::NamedNode(NamedNode::new("http://example.org/S").unwrap()),
                source_constraint: None,
                source_component: "http://www.w3.org/ns/shacl#SPARQLConstraintComponent"
                    .to_string(),
                severity: "http://www.w3.org/ns/shacl#Violation".to_string(),
                messages: vec![],
                default_message: f.default_message,
                details: vec![],
            },
            &mut out,
        );
        out.len()
    }

    #[test]
    fn select_validate_group_pre_binds_this() {
        // Per focus, GROUP BY $this with HAVING(COUNT > 1): bob has 1 tag, alice 2.
        // The validator flags a focus with MORE than one ex:tag.
        let q = "SELECT ?this WHERE { ?this <http://example.org/tag> ?t } \
                 GROUP BY ?this HAVING (COUNT(?t) > 1)";
        // alice (2 tags) -> 1 solution -> 1 violation.
        assert_eq!(select_violations(q, "http://example.org/alice"), 1);
        // bob (1 tag) -> 0 solutions -> conforms.
        assert_eq!(select_violations(q, "http://example.org/bob"), 0);
    }

    #[test]
    fn select_validate_order_by_slice_pre_binds_this() {
        // ORDER BY + LIMIT over the pre-binding: alice has age 30 (>0 -> conforms,
        // FILTER keeps only negatives), bob has age -1 -> 1 violation.
        let q = "SELECT ?this ?value WHERE { ?this <http://example.org/age> ?value . \
                 FILTER(?value < 0) } ORDER BY ?value LIMIT 10";
        assert_eq!(select_violations(q, "http://example.org/bob"), 1);
        assert_eq!(select_violations(q, "http://example.org/alice"), 0);
    }

    #[test]
    fn select_validate_minus_pre_binds_this() {
        // MINUS over the pre-binding: flag a focus that has an ex:age but is NOT
        // excluded by the MINUS (here MINUS removes nothing matching). bob age -1
        // present -> the pattern { ?this :age ?value } MINUS {} yields a solution.
        let q = "SELECT ?this ?value WHERE { ?this <http://example.org/age> ?value . \
                 FILTER(?value < 0) MINUS { ?this <http://example.org/never> ?z } }";
        assert_eq!(select_violations(q, "http://example.org/bob"), 1);
        assert_eq!(select_violations(q, "http://example.org/alice"), 0);
    }

    /// ASK-component validator: run per value node; ASK=false (constraint not
    /// satisfied) is a violation.
    fn ask_is_violation(ask: &str, value: &Term) -> bool {
        let data = graph(DATA);
        let query = SparqlParser::new().parse_query(ask).unwrap();
        let this = Term::NamedNode(NamedNode::new("http://example.org/alice").unwrap());
        ask_violates(
            &query.clone().into(),
            &data,
            &[("this", &this), ("value", value)],
            false,
        )
    }

    #[test]
    fn ask_violates_filter_pre_binds_value() {
        // ASK { FILTER(STRLEN(STR($value)) <= 3) }: a 6-char value VIOLATES
        // (ASK=false); a 2-char value conforms (ASK=true).
        let q = "ASK { FILTER (STRLEN(STR($value)) <= 3) }";
        let long = Term::Literal(Literal::new_simple_literal("abcdef"));
        let short = Term::Literal(Literal::new_simple_literal("ab"));
        assert!(ask_is_violation(q, &long), "6-char value should violate");
        assert!(!ask_is_violation(q, &short), "2-char value should conform");
    }

    // --- ERROR / fail-closed paths -------------------------------------------

    #[test]
    fn prepared_validator_build_rejects_form_mismatch() {
        // is_ask=true but the query is a SELECT -> None (ill-formed -> skipped).
        assert!(PreparedValidator::build("SELECT * WHERE { ?s ?p ?o }", true).is_none());
        // is_ask=false but the query is an ASK -> None.
        assert!(PreparedValidator::build("ASK { ?s ?p ?o }", false).is_none());
        // A CONSTRUCT (neither ASK nor SELECT) -> None for both flags.
        let construct = "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }";
        assert!(PreparedValidator::build(construct, true).is_none());
        assert!(PreparedValidator::build(construct, false).is_none());
        // Unparsable -> None.
        assert!(PreparedValidator::build("NOT A QUERY", true).is_none());
        // Well-formed matches build OK.
        assert!(matches!(
            PreparedValidator::build("ASK { ?s ?p ?o }", true),
            Some(PreparedValidator::Ask(_))
        ));
        assert!(matches!(
            PreparedValidator::build("SELECT * WHERE { ?s ?p ?o }", false),
            Some(PreparedValidator::Select(_))
        ));
    }

    #[test]
    fn prepared_sparql_build_rejects_non_select() {
        // A non-SELECT sh:select is ill-formed -> None.
        let ask = SparqlConstraint {
            current_shape: None,
            node: Term::NamedNode(NamedNode::new("http://example.org/c").unwrap()),
            select: "ASK { ?s ?p ?o }".to_string(),
            prefixes: "".into(),
            message: None,
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        // (sq-0mjfd) build now returns Result<Option<_>, _>: a non-SELECT
        // / unparsable query is `Ok(None)` (skip), not `Err` (a pre-binding failure).
        assert!(matches!(PreparedSparql::build(&ask), Ok(None)));
        // Unparsable -> Ok(None).
        let bad = SparqlConstraint {
            current_shape: None,
            node: Term::NamedNode(NamedNode::new("http://example.org/c").unwrap()),
            select: "SELECT ??? garbage".to_string(),
            prefixes: "".into(),
            message: None,
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        assert!(matches!(PreparedSparql::build(&bad), Ok(None)));
        // Valid SELECT -> Ok(Some).
        let ok = SparqlConstraint {
            current_shape: None,
            node: Term::NamedNode(NamedNode::new("http://example.org/c").unwrap()),
            select: "SELECT ?this WHERE { ?this ?p ?o }".to_string(),
            prefixes: "".into(),
            message: None,
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        assert!(matches!(PreparedSparql::build(&ok), Ok(Some(_))));
    }

    #[test]
    fn pre_bind_select_rejects_non_select_query() {
        let this = Term::NamedNode(NamedNode::new("http://example.org/n").unwrap());
        let ask = SparqlParser::new().parse_query("ASK { ?s ?p ?o }").unwrap();
        assert!(pre_bind_select(&ask, &[("this", &this)]).is_none());
    }

    #[test]
    fn pre_bind_ask_rejects_non_ask_query() {
        let this = Term::NamedNode(NamedNode::new("http://example.org/n").unwrap());
        let sel = SparqlParser::new()
            .parse_query("SELECT * WHERE { ?s ?p ?o }")
            .unwrap();
        assert!(pre_bind_ask(&sel, &[("this", &this)]).is_none());
    }

    #[test]
    fn pre_bind_accepts_blank_node_through_expression_table() {
        // Blank terms use expression bindings instead of VALUES ground terms.
        let bnode = Term::BlankNode(oxrdf::BlankNode::new("b0").unwrap());
        let sel = SparqlParser::new()
            .parse_query("SELECT ?this WHERE { ?this ?p ?o }")
            .unwrap();
        assert!(pre_bind_select(&sel, &[("this", &bnode)]).is_some());
        let ask = SparqlParser::new().parse_query("ASK { ?s ?p ?o }").unwrap();
        assert!(pre_bind_ask(&ask, &[("this", &bnode)]).is_some());
        // term_to_ground itself returns None for a blank node.
        assert!(term_to_ground(&bnode).is_none());
    }

    #[test]
    fn ask_violates_on_a_blank_value_string_error() {
        // STR(blank) is an error, so this ASK has no matching solution.
        let data = graph(DATA);
        let bnode = Term::BlankNode(oxrdf::BlankNode::new("b1").unwrap());
        let q = SparqlParser::new()
            .parse_query("ASK { FILTER (STRLEN(STR($value)) <= 3) }")
            .unwrap();
        assert!(ask_violates(
            &q.clone().into(),
            &data,
            &[("value", &bnode)],
            false
        ));
    }

    #[test]
    fn select_validate_fail_closed_on_inexpressible_focus() {
        // A blank-node focus -> pre_bind_select None -> no results pushed.
        let data = graph(DATA);
        let bnode = Term::BlankNode(oxrdf::BlankNode::new("b2").unwrap());
        let q = SparqlParser::new()
            .parse_query("SELECT ?this WHERE { ?this ?p ?o }")
            .unwrap();
        let mut out = Vec::new();
        select_validate(
            &q.clone().into(),
            &data,
            &bnode,
            &[("this", &bnode)],
            false,
            &[],
            |_f: ResultFields| unreachable!("no solutions for an inexpressible focus"),
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn solution_fields_take_bindings_after_message_substitution() {
        let vars = ["path", "this", "message", "value"].map(Variable::new_unchecked);
        let focus = iri("urn:f");
        let template =
            Literal::new_language_tagged_literal("{?this} {$path} {?value}", "fr").unwrap();
        for (project, bound, message, expected) in [
            (true, true, true, "urn:f urn:p urn:v"),
            (true, false, false, "urn:f urn:p {?value}"),
            (false, false, true, "urn:f urn:p {?value}"),
        ] {
            let mut row = vec![
                Some(iri("urn:p")),
                Some(focus.clone()),
                message.then(|| template.clone().into()),
            ];
            if project {
                row.push(bound.then(|| iri("urn:v")));
            }
            let fallback = if message {
                Literal::new_simple_literal("unused")
            } else {
                template.clone()
            };
            let templates = [iri("urn:ignored"), fallback.into()];
            let columns = SolutionColumns::new(&vars[..row.len()], templates);
            let fields = columns.fields(&mut row, None, None);
            assert_eq!(fields.default_message, expected);
            assert_eq!(
                fields.messages,
                [Term::Literal(
                    Literal::new_language_tagged_literal(expected, "fr").unwrap()
                )]
            );
            let expected_value = if project {
                bound.then(|| iri("urn:v"))
            } else {
                Some(focus.clone())
            };
            assert_eq!(fields.value, expected_value);
            assert!(matches!(fields.path, Some(crate::path::Path::Predicate(p)) if p == "urn:p"));
            assert!(row[0].is_none() && row.get(3).is_none_or(Option::is_none));
            assert_eq!(row[1].as_ref(), Some(&focus));
        }
    }

    #[test]
    fn solution_templates_match_one_off_substitution_across_bindings() {
        let vars = ["other", "this"].map(Variable::new_unchecked);
        const SUFFIX: &str = "{x} {{?this} {?unknown} {";
        let source = "é { $this } {?other}{$other} {x} {{?this} {?unknown} {";
        let rtl = Literal::new_directional_language_tagged_literal_unchecked(
            source,
            "ar",
            oxrdf::BaseDirection::Rtl,
        );
        let named = NamedNode::new("urn:type").unwrap();
        let triple = Term::Triple(Box::new(oxrdf::Triple::new(
            named.clone(),
            named.clone(),
            iri("urn:o"),
        )));
        let typed = Literal::new_typed_literal("{$other}", named);
        let templates = [rtl.clone().into(), iri("urn:ignored"), typed.clone().into()];
        let columns = SolutionColumns::new(&vars, templates);
        for other in [
            Some(iri("urn:long-identifier-for-this-value")),
            Some(Term::BlankNode(oxrdf::BlankNode::new("b").unwrap())),
            Some(Literal::new_simple_literal("日{?this}").into()),
            Some(Literal::new_simple_literal("").into()),
            Some(triple),
            None,
        ] {
            let mut row = [other, Some(iri("urn:f"))];
            let expected = [&rtl, &typed].map(|l| substitute_literal(l, &columns.names, &row));
            let fields = columns.fields(&mut row, None, None);
            assert_eq!(fields.messages, expected);
            let repeated = match &row[0] {
                Some(t) => term_lexical(t).repeat(2),
                None => "{?other}{$other}".into(),
            };
            assert_eq!(
                fields.default_message,
                format!("é urn:f {repeated} {SUFFIX}")
            );
            // Triple formatting has no cheap length estimate.
            if !matches!(row[0], Some(Term::Triple(_))) {
                for message in fields.messages {
                    let Term::Literal(l) = message else {
                        unreachable!()
                    };
                    let value = l.destruct().0;
                    assert_eq!(value.capacity(), value.len(), "{value}");
                }
            }
        }
    }

    // --- term_lexical / substitute helper edges -------------------------------

    #[test]
    fn term_lexical_covers_each_term_kind() {
        assert_eq!(
            term_lexical(&Term::NamedNode(NamedNode::new("http://x/n").unwrap())),
            "http://x/n"
        );
        assert_eq!(
            term_lexical(&Term::Literal(Literal::new_simple_literal("hi"))),
            "hi"
        );
        assert_eq!(
            term_lexical(&Term::BlankNode(oxrdf::BlankNode::new("b").unwrap())),
            "_:b"
        );
    }

    #[test]
    fn substitute_keeps_unknown_and_unclosed_braces_verbatim() {
        let vars = vec!["this".to_string()];
        let row = vec![Some(Term::NamedNode(NamedNode::new("http://x/n").unwrap()))];
        // Known {?this} substitutes; unknown {?missing} and a non-var {literal}
        // and an unclosed `{` are kept verbatim.
        assert_eq!(
            substitute("a {?this} b {?missing} c {plain} d {", &vars, &row),
            "a http://x/n b {?missing} c {plain} d {"
        );
        // No placeholders at all -> identity.
        assert_eq!(substitute("no braces here", &vars, &row), "no braces here");
    }

    /// The text of a message is typed like its template.
    #[test]
    fn a_message_keeps_the_type_of_its_template() {
        let html = NamedNode::new_unchecked("http://www.w3.org/1999/02/22-rdf-syntax-ns#HTML");
        let row = [Some(Literal::from(7).into())];
        for (template, expected) in [
            (
                Literal::new_simple_literal("{?v}!"),
                Literal::new_simple_literal("7!"),
            ),
            (
                Literal::new_typed_literal("<b>{?v}</b>", html.clone()),
                Literal::new_typed_literal("<b>7</b>", html),
            ),
            (
                Literal::new_language_tagged_literal_unchecked("{?v} zu viel", "de"),
                Literal::new_language_tagged_literal_unchecked("7 zu viel", "de"),
            ),
        ] {
            let message = substitute_literal(&template, &["v".to_string()], &row);
            assert_eq!(message, expected.into());
        }
    }

    #[cfg(feature = "query-budget")]
    #[test]
    fn a_message_grows_only_to_the_byte_cap() {
        let names = ["v".to_string()];
        for (value, template, length) in [
            (60, "{?v}", Ok(60)),
            (60, "{?v}, 40 more", Ok(69)),
            (30, "{?v}{?v}", Ok(60)),
            (60, "{?v}{?v}", Err(60)),
        ] {
            let row = [Some(Literal::new_simple_literal("x".repeat(value)).into())];
            let budget = sparq_engine::QueryBudget {
                max_bytes: Some(100),
                ..Default::default()
            };
            let mut text = String::new();
            let ended = crate::with_query_budget(budget, |_| {
                text = substitute(template, &names, &row);
            });
            let written = ended.map(|()| text.len()).map_err(|_| text.len());
            assert_eq!(written, length, "{template}");
        }
    }

    #[test]
    fn substitute_bindings_over_pre_bound_terms() {
        let value = Term::Literal(Literal::new_simple_literal("xyz"));
        let out = substitute_bindings("len of {$value} too big", &[("value", &value)]);
        assert_eq!(out, "len of xyz too big");
    }

    // --- runtime-query-error fail-closed paths --------------------------------
    //
    // A `SERVICE` clause parses fine but the local-only executor refuses it at
    // RUNTIME (`Err("unsupported graph pattern: Service …")`). The three
    // SHACL-SPARQL entry points must treat that as conforming / no-solutions
    // (lenient — a query error NEVER panics validate(); SHACL §5.2 / §6.3).

    #[test]
    fn ask_violates_fail_closed_on_runtime_query_error() {
        let data = graph(DATA);
        let this = Term::NamedNode(NamedNode::new("http://example.org/alice").unwrap());
        let q = SparqlParser::new()
            .parse_query("ASK { SERVICE <http://example.org/remote> { ?s ?p ?o } }")
            .unwrap();
        // ask_prepared returns Err -> ask_violates returns false (conforms).
        assert!(!ask_violates(
            &q.clone().into(),
            &data,
            &[("this", &this)],
            false
        ));
    }

    #[test]
    fn select_validate_fail_closed_on_runtime_query_error() {
        let data = graph(DATA);
        let focus = Term::NamedNode(NamedNode::new("http://example.org/alice").unwrap());
        let q = SparqlParser::new()
            .parse_query(
                "SELECT ?this WHERE { SERVICE <http://example.org/remote> { ?this ?p ?o } }",
            )
            .unwrap();
        let mut out = Vec::new();
        select_validate(
            &q.clone().into(),
            &data,
            &focus,
            &[("this", &focus)],
            false,
            &[],
            |_f: ResultFields| unreachable!("a runtime query error yields no solutions"),
            &mut out,
        );
        // query_prepared returns Err -> no results pushed.
        assert!(out.is_empty());
    }

    #[test]
    fn prepared_sparql_build_rejects_service_at_build_time() {
        // (sq-0mjfd) The §5.2 `sh:sparql` path: a SERVICE clause is a
        // SHACL-SPARQL pre-binding violation (pre-binding into a federated block is
        // undefined), so `build` now REJECTS it up front (an `Err` failure outcome,
        // shacl12 unsupported-sparql-003) rather than deferring to a runtime error.
        let constraint = SparqlConstraint {
            current_shape: None,
            node: Term::NamedNode(NamedNode::new("http://example.org/c").unwrap()),
            select: "SELECT ?this WHERE { SERVICE <http://example.org/remote> { ?this ?p ?o } }"
                .to_string(),
            prefixes: "".into(),
            message: None,
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        assert!(matches!(
            PreparedSparql::build(&constraint),
            Err(PreBindingViolation::Service)
        ));
    }

    // --- PreparedSparql::evaluate happy path: ?value / ?path / {?var} mapping --
    //
    // Drives the §5.2 solution -> ValidationResult field mapping (the ?value /
    // ?path / {?var}-message branches) directly through the public evaluate().

    #[test]
    fn prepared_sparql_evaluate_maps_value_path_and_message() {
        // Data: alice ex:knows bob (an IRI value on a predicate path).
        let data =
            graph("@prefix ex: <http://example.org/> . ex:alice ex:knows ex:bob ; ex:age 30 .");
        let focus = Term::NamedNode(NamedNode::new("http://example.org/alice").unwrap());
        // Project ?value and ?path; the constraint message references {?value}.
        let constraint = SparqlConstraint {
            current_shape: None,
            node: Term::NamedNode(NamedNode::new("http://example.org/c").unwrap()),
            select: "SELECT ?this ?value ?path WHERE { \
                       BIND(<http://example.org/bob> AS ?value) \
                       BIND(<http://example.org/knows> AS ?path) \
                       ?this <http://example.org/knows> ?value }"
                .to_string(),
            prefixes: "".into(),
            message: Some("offender {?value} via {?path}".to_string()),
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        let prepared = PreparedSparql::build(&constraint).unwrap().unwrap();
        let mut out = Vec::new();
        prepared.evaluate(
            &data,
            &focus,
            &constraint,
            |f: ResultFields| ValidationResult {
                focus_node: focus.clone(),
                path: f.path,
                value: f.value,
                source_shape: focus.clone(),
                source_constraint: None,
                source_component: "x".to_string(),
                severity: "x".to_string(),
                messages: vec![],
                default_message: f.default_message,
                details: vec![],
            },
            &mut out,
        );
        assert_eq!(out.len(), 1, "alice ex:knows ex:bob -> one solution");
        let r = &out[0];
        assert_eq!(
            r.value,
            Some(Term::NamedNode(
                NamedNode::new("http://example.org/bob").unwrap()
            )),
            "?value maps to the bound bob"
        );
        assert!(
            matches!(&r.path, Some(crate::path::Path::Predicate(p)) if p == "http://example.org/knows"),
            "?path (an IRI) maps to a predicate path, got {:?}",
            r.path
        );
        assert_eq!(
            r.default_message, "offender http://example.org/bob via http://example.org/knows",
            "{{?value}}/{{?path}} substituted from the solution row"
        );
    }

    #[test]
    fn prepared_sparql_evaluate_uses_row_message_when_no_constraint_message() {
        // No constraint sh:message + a projected ?message binding -> the result's
        // default_message is taken from the ?message row value (§5.2.2 precedence:
        // constraint message > ?message binding > generated default).
        let data = graph("@prefix ex: <http://example.org/> . ex:alice ex:age 30 .");
        let focus = Term::NamedNode(NamedNode::new("http://example.org/alice").unwrap());
        let constraint = SparqlConstraint {
            current_shape: None,
            node: Term::NamedNode(NamedNode::new("http://example.org/c").unwrap()),
            select: "SELECT ?this ?message WHERE { ?this <http://example.org/age> ?v . \
                       BIND(\"row-level reason\" AS ?message) }"
                .to_string(),
            prefixes: "".into(),
            message: None, // no constraint message -> fall through to ?message
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        let prepared = PreparedSparql::build(&constraint).unwrap().unwrap();
        let mut out = Vec::new();
        prepared.evaluate(
            &data,
            &focus,
            &constraint,
            |f: ResultFields| ValidationResult {
                focus_node: focus.clone(),
                path: f.path,
                value: f.value,
                source_shape: focus.clone(),
                source_constraint: None,
                source_component: "x".to_string(),
                severity: "x".to_string(),
                messages: vec![],
                default_message: f.default_message,
                details: vec![],
            },
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].default_message, "row-level reason");
    }

    #[test]
    fn prepared_sparql_evaluate_fail_closed_on_blank_node_focus() {
        // A blank-node focus is inexpressible as VALUES -> evaluate() returns
        // early (the §5.2 unreachable-today guard): no results pushed.
        let data = graph("@prefix ex: <http://example.org/> . ex:alice ex:age 30 .");
        let bnode = Term::BlankNode(oxrdf::BlankNode::new("focus0").unwrap());
        let constraint = SparqlConstraint {
            current_shape: None,
            node: Term::NamedNode(NamedNode::new("http://example.org/c").unwrap()),
            select: "SELECT ?this WHERE { ?this ?p ?o }".to_string(),
            prefixes: "".into(),
            message: None,
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        let prepared = PreparedSparql::build(&constraint).unwrap().unwrap();
        let mut out = Vec::new();
        prepared.evaluate(
            &data,
            &bnode,
            &constraint,
            |_f: ResultFields| unreachable!("an inexpressible focus yields no solutions"),
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn select_validate_maps_path_when_projected() {
        // A §6 SELECT validator that projects ?path (an IRI) -> the result's
        // sh:resultPath is that predicate path (§5.2.2 mapping in select_validate).
        let data = graph("@prefix ex: <http://example.org/> . ex:alice ex:knows ex:bob .");
        let focus = Term::NamedNode(NamedNode::new("http://example.org/alice").unwrap());
        let query = SparqlParser::new()
            .parse_query(
                "SELECT ?this ?path WHERE { BIND(<http://example.org/knows> AS ?path) \
                 ?this <http://example.org/knows> ?o }",
            )
            .unwrap();
        let mut out = Vec::new();
        select_validate(
            &query.clone().into(),
            &data,
            &focus,
            &[("this", &focus)],
            false,
            &[],
            |f: ResultFields| ValidationResult {
                focus_node: focus.clone(),
                path: f.path,
                value: f.value,
                source_shape: focus.clone(),
                source_constraint: None,
                source_component: "x".to_string(),
                severity: "x".to_string(),
                messages: vec![],
                default_message: f.default_message,
                details: vec![],
            },
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert!(
            matches!(&out[0].path, Some(crate::path::Path::Predicate(p)) if p == "http://example.org/knows"),
            "?path (an IRI) -> a predicate path, got {:?}",
            out[0].path
        );
    }

    #[test]
    fn select_validate_non_iri_path_maps_to_none() {
        // A ?path bound to a NON-IRI (a literal) is not a predicate path -> the
        // result carries no sh:resultPath (the `_ => None` arm of the §5.2.2 path
        // mapping). Spec-correct: only an IRI ?path is a predicate path.
        let data = graph("@prefix ex: <http://example.org/> . ex:alice ex:age 30 .");
        let focus = Term::NamedNode(NamedNode::new("http://example.org/alice").unwrap());
        let query = SparqlParser::new()
            .parse_query(
                "SELECT ?this ?path WHERE { BIND(\"not-an-iri\" AS ?path) \
                 ?this <http://example.org/age> ?o }",
            )
            .unwrap();
        let mut out = Vec::new();
        select_validate(
            &query.clone().into(),
            &data,
            &focus,
            &[("this", &focus)],
            false,
            &[],
            |f: ResultFields| ValidationResult {
                focus_node: focus.clone(),
                path: f.path,
                value: f.value,
                source_shape: focus.clone(),
                source_constraint: None,
                source_component: "x".to_string(),
                severity: "x".to_string(),
                messages: vec![],
                default_message: f.default_message,
                details: vec![],
            },
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert!(
            out[0].path.is_none(),
            "a literal ?path is not a predicate path"
        );
    }

    // --- (sq-rnkdh) SHACL 1.2 SPARQL-based node expressions ---------

    const EXPR_DATA: &str = r#"
        @prefix ex: <http://example.org/> .
        ex:alice ex:age 30 ; ex:firstName "Al" ; ex:lastName "Ice" .
        ex:bob   ex:age 15 .
    "#;

    fn iri(s: &str) -> Term {
        Term::NamedNode(NamedNode::new(s).unwrap())
    }

    #[test]
    fn select_expr_build_rejects_non_select() {
        // A non-SELECT (or unparsable) sh:select is ill-formed -> None.
        assert!(PreparedSelectExpr::build_select("", "ASK { ?s ?p ?o }").is_none());
        assert!(PreparedSelectExpr::build_select("", "SELECT ??? nope").is_none());
        assert!(PreparedSelectExpr::build_select("", "SELECT ?x WHERE { ?x ?p ?o }").is_some());
    }

    #[test]
    fn select_expressions_reject_service_even_when_hidden_in_exists() {
        for select in [
            "SELECT ?o { SERVICE <urn:remote> { ?s ?p ?o } }",
            "SELECT ?s { ?s ?p ?o FILTER EXISTS { SERVICE SILENT <urn:remote> { ?s ?p ?o } } }",
        ] {
            assert!(PreparedSelectExpr::build_select("", select).is_none());
        }
        let local = "SELECT ?s { GRAPH <urn:g> { ?s ?p ?o } }";
        assert!(PreparedSelectExpr::build_select("", local).is_some());
    }

    #[test]
    fn select_expr_eval_pre_binds_this_and_takes_first_var() {
        // sh:values-style: per focus, project the value via $this.
        let data = graph(EXPR_DATA);
        let expr = PreparedSelectExpr::build_select(
            "PREFIX ex: <http://example.org/>",
            "SELECT ?n WHERE { $this ex:firstName ?n }",
        )
        .unwrap();
        let nodes = expr.eval(&data, &iri("http://example.org/alice"));
        assert_eq!(
            nodes,
            vec![Term::Literal(oxrdf::Literal::new_simple_literal("Al"))]
        );
        // A focus with no firstName yields no value nodes.
        assert!(expr.eval(&data, &iri("http://example.org/bob")).is_empty());
    }

    #[test]
    fn select_expr_build_expr_evaluates_expression() {
        // sh:sparqlExpr: SELECT ((EXPR) AS ?result) WHERE {} with $this bound.
        let data = graph(EXPR_DATA);
        let expr = PreparedSelectExpr::build_expr("", "STRLEN(STR($this))").unwrap();
        let nodes = expr.eval(&data, &iri("http://example.org/alice"));
        // STRLEN("http://example.org/alice") = 24.
        assert_eq!(
            nodes,
            vec![Term::Literal(oxrdf::Literal::new_typed_literal(
                "24",
                NamedNode::new("http://www.w3.org/2001/XMLSchema#integer").unwrap(),
            ))]
        );
    }

    #[test]
    fn select_expr_without_this_collects_the_first_variable() {
        // sh:targetNode [ sh:select ]: `$this` is the shape, which this query doesn't use.
        let data = graph(EXPR_DATA);
        let expr = PreparedSelectExpr::build_select(
            "PREFIX ex: <http://example.org/>",
            "SELECT ?p WHERE { ?p ex:age ?a . FILTER (?a < 18) }",
        )
        .unwrap();
        let nodes = expr.eval(&data, &iri("http://example.org/S"));
        assert_eq!(nodes, vec![iri("http://example.org/bob")]);
    }

    // --- (sq-7d3dj.33.5) PreparedSelectExpr::eval_batch ---------------
    //
    // Three tests covering the batched node-expression path:
    //   * anti-vacuity: 4 foci → exactly 1 execution, correct per-focus grouping.
    //   * equivalence: eval_batch and per-focus eval produce the same value-node sets.
    //   * blank-node filtering: blank-node foci are absent from the result map.

    const BATCH_DATA: &str = r#"
        @prefix ex: <http://example.org/> .
        ex:a ex:color "red"    .
        ex:b ex:color "blue"   .
        ex:c ex:color "green"  .
        ex:d ex:color "yellow" .
    "#;

    #[test]
    fn eval_batch_groups_output_nodes_by_focus_and_fires_once() {
        // (sq-7d3dj.33.5) 4 foci → exactly ONE query execution (not 4);
        // each focus's output-node set is correct.
        let data = graph(BATCH_DATA);
        let expr = PreparedSelectExpr::build_select(
            "PREFIX ex: <http://example.org/>",
            "SELECT ?c WHERE { $this ex:color ?c }",
        )
        .unwrap();
        let foci = [
            iri("http://example.org/a"),
            iri("http://example.org/b"),
            iri("http://example.org/c"),
            iri("http://example.org/d"),
        ];
        let before = exec_count();
        let grouped = expr.eval_batch(&data, &foci);
        // Anti-vacuity: 4 foci → 1 execution, not 4.
        assert_eq!(
            exec_count() - before,
            1,
            "eval_batch must fire exactly once"
        );
        // Every expressible focus gets an entry; each has its color literal.
        assert_eq!(grouped.len(), 4);
        assert_eq!(
            grouped[&foci[0]],
            vec![Term::Literal(oxrdf::Literal::new_simple_literal("red"))]
        );
        assert_eq!(
            grouped[&foci[1]],
            vec![Term::Literal(oxrdf::Literal::new_simple_literal("blue"))]
        );
        assert_eq!(
            grouped[&foci[2]],
            vec![Term::Literal(oxrdf::Literal::new_simple_literal("green"))]
        );
        assert_eq!(
            grouped[&foci[3]],
            vec![Term::Literal(oxrdf::Literal::new_simple_literal("yellow"))]
        );
    }

    #[test]
    fn eval_batch_result_equals_per_focus_eval() {
        // (sq-7d3dj.33.5) eval_batch must produce the same value-node
        // sets as calling eval() once per focus node.
        let data = graph(BATCH_DATA);
        let expr = PreparedSelectExpr::build_select(
            "PREFIX ex: <http://example.org/>",
            "SELECT ?c WHERE { $this ex:color ?c }",
        )
        .unwrap();
        let foci = [
            iri("http://example.org/a"),
            iri("http://example.org/b"),
            iri("http://example.org/c"),
            iri("http://example.org/d"),
        ];
        let grouped = expr.eval_batch(&data, &foci);
        for f in &foci {
            let batched = grouped.get(f).cloned().unwrap_or_default();
            let per_focus = expr.eval(&data, f);
            assert_eq!(
                batched, per_focus,
                "eval_batch disagrees with eval() for focus {}",
                f
            );
        }
    }

    #[test]
    fn eval_batch_skips_blank_node_foci() {
        // (sq-7d3dj.33.5) A blank-node focus cannot appear in VALUES
        // syntax; eval_batch must omit it from the result map (not panic or error).
        let data = graph(BATCH_DATA);
        let expr = PreparedSelectExpr::build_select(
            "PREFIX ex: <http://example.org/>",
            "SELECT ?c WHERE { $this ex:color ?c }",
        )
        .unwrap();
        let bnode = Term::BlankNode(oxrdf::BlankNode::new("bn0").unwrap());
        let iri_focus = iri("http://example.org/a");
        let foci = [bnode.clone(), iri_focus.clone()];
        let grouped = expr.eval_batch(&data, &foci);
        // Blank node is absent; the IRI focus has its entry.
        assert!(
            !grouped.contains_key(&bnode),
            "blank-node focus must be absent from eval_batch result"
        );
        assert!(grouped.contains_key(&iri_focus));
    }

    // --- (sq-0mjfd) SHACL-SPARQL pre-binding rejection (sht:Failure) --

    /// Parse a top-level SELECT and run the `$this` pre-binding check on its WHERE,
    /// descending through the top-level result `Project` exactly as `build` does.
    fn check_select(select: &str) -> Result<(), PreBindingViolation> {
        match SparqlParser::new().parse_query(select).unwrap() {
            Query::Select { pattern, .. } => {
                let body = match &pattern {
                    GraphPattern::Project { inner, .. } => inner.as_ref(),
                    other => other,
                };
                check_pre_binding(body, PRE_BOUND_THIS)
            }
            other => panic!("expected SELECT, got {:?}", other),
        }
    }

    #[test]
    fn pre_binding_rejects_minus() {
        // unsupported-sparql-001: MINUS is undefined under pre-binding.
        assert_eq!(
            check_select("SELECT $this WHERE { $this ?x ?any . MINUS { $this ?x \"V\" } }"),
            Err(PreBindingViolation::Minus)
        );
    }

    #[test]
    fn pre_binding_rejects_values_and_service() {
        // unsupported-sparql-002 / 003: an author VALUES table / a SERVICE clause.
        assert_eq!(
            check_select("SELECT $this WHERE { VALUES ?this { true } }"),
            Err(PreBindingViolation::Values)
        );
        assert_eq!(
            check_select("SELECT $this WHERE { $this ?x ?any . SERVICE <http://e/> { ?a ?b ?c } }"),
            Err(PreBindingViolation::Service)
        );
    }

    #[test]
    fn pre_binding_rejects_violations_inside_lateral() {
        // (#4291) A LATERAL block keeps the pre-bound names in scope on both sides,
        // so a MINUS / VALUES / SERVICE / re-bind inside it is rejected exactly as
        // it is outside one (previously the LATERAL fell through to a catch-all).
        assert_eq!(
            check_select(
                "SELECT $this WHERE { $this ?x ?y LATERAL { $this ?x ?any MINUS { $this ?x \"V\" } } }"
            ),
            Err(PreBindingViolation::Minus)
        );
        assert_eq!(
            check_select("SELECT $this WHERE { $this ?x ?y LATERAL { VALUES ?any { true } } }"),
            Ok(())
        );
        assert_eq!(
            check_select(
                "SELECT $this WHERE { $this ?x ?y LATERAL { SERVICE <http://e/> { ?a ?b ?c } } }"
            ),
            Err(PreBindingViolation::Service)
        );
        assert_eq!(
            check_select("SELECT $this WHERE { ?s ?x ?y LATERAL { BIND (true AS $this) } }"),
            Err(PreBindingViolation::RebindsPreBound("this".into()))
        );
        // A sub-SELECT inside LATERAL may hide the pre-bound variable.
        assert_eq!(
            check_select(
                "SELECT $this WHERE { $this ?x ?y LATERAL { SELECT ?a WHERE { ?a ?b ?c } } }"
            ),
            Ok(())
        );
        // The LEFT side of a LATERAL is checked too (a re-bind before the block).
        assert_eq!(
            check_select("SELECT $this WHERE { BIND (true AS $this) LATERAL { ?a ?b ?c } }"),
            Err(PreBindingViolation::RebindsPreBound("this".into()))
        );
        // A clean LATERAL is accepted (no over-rejection).
        assert_eq!(
            check_select(
                "SELECT $this WHERE { $this ?x ?y LATERAL { ?y ?p ?o FILTER(?o != $this) } }"
            ),
            Ok(())
        );
    }

    #[test]
    fn pre_binding_accepts_subselect_dropping_this() {
        // SHACL 1.2 permits a sub-SELECT that hides the pre-bound variable.
        let q =
            "SELECT $this WHERE { $this ?x ?any . { SELECT ?other ?b WHERE { ?other ?b ?c } } }";
        assert_eq!(check_select(q), Ok(()));
        // The table reaches the inner BGP without expanding SELECT *'s projection.
        let star = "SELECT $this WHERE { { SELECT * WHERE { FILTER ($this = <http://e/x>) } } }";
        assert_eq!(check_select(star), Ok(()));
    }

    #[test]
    fn pre_binding_rejects_rebind_of_this() {
        // unsupported-sparql-005: BIND (true AS $this) re-binds the pre-bound var.
        assert_eq!(
            check_select("SELECT $this WHERE { BIND (true AS $this) }"),
            Err(PreBindingViolation::RebindsPreBound("this".into()))
        );
    }

    #[test]
    fn pre_binding_accepts_sound_queries() {
        // The forms the 17 passing entries use must NOT be rejected: a sub-SELECT
        // that re-projects $this (pre-binding-007), a BIND to a NEW var
        // (pre-binding-004), a UNION (pre-binding-002), and a plain BGP+FILTER.
        assert_eq!(
            check_select(
                "SELECT $this WHERE { { SELECT $this WHERE { FILTER ($this = <http://e/x>) } } }"
            ),
            Ok(())
        );
        assert_eq!(
            check_select(
                "SELECT $this WHERE { BIND ($this AS ?that) FILTER (?that = <http://e/x>) }"
            ),
            Ok(())
        );
        assert_eq!(
            check_select(
                "SELECT $this WHERE { { FILTER (false) } UNION { FILTER ($this = <http://e/x>) } }"
            ),
            Ok(())
        );
        assert_eq!(
            check_select("SELECT $this WHERE { $this <http://e/p> \"L\" }"),
            Ok(())
        );
    }

    #[test]
    fn validator_pre_binding_rejects_value_rebind() {
        // unsupported-sparql-006: an ASK validator that re-binds the pre-bound
        // `?value` is a pre-binding violation in the component-validator path.
        let check = |ask| {
            let validator = PreparedValidator::build(ask, true).unwrap();
            validator.check(&["this", "value", "lang"])
        };
        assert_eq!(
            check("ASK { BIND (true AS ?value) FILTER (isLiteral(?value)) }"),
            Err(PreBindingViolation::RebindsPreBound("value".into()))
        );
        // A validator that merely READS ?value is fine.
        assert_eq!(check("ASK { FILTER (isLiteral(?value)) }"), Ok(()));
    }

    // --- (sq-7d3dj.33.1) focus-node batching ----------------------

    fn full_batchable(q: &str) -> bool {
        let constraint = SparqlConstraint {
            current_shape: None,
            node: iri("urn:constraint"),
            select: q.into(),
            prefixes: "".into(),
            message: None,
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        PreparedSparql::build(&constraint)
            .unwrap()
            .unwrap()
            .is_batchable()
    }

    #[test]
    fn batch_exists_rebinds_only_the_correlated_row() {
        let a = iri("urn:a");
        let b = iri("urn:b");
        let table = pre_bind_values_multi("this", &[&a, &b]).unwrap();
        for text in [
            "SELECT ?this WHERE {FILTER NOT EXISTS {?this <urn:p> ?v}}",
            "SELECT ?this WHERE {FILTER EXISTS {OPTIONAL {?this <urn:p> ?v} FILTER(!BOUND(?v))}}",
        ] {
            let Query::Select { pattern, .. } = SparqlParser::new().parse_query(text).unwrap()
            else {
                unreachable!()
            };
            let GraphPattern::Project { inner, .. } = pattern else {
                unreachable!()
            };
            let GraphPattern::Filter { expr, .. } = *inner else {
                unreachable!()
            };
            let bound = bind_expr(&expr, &table);
            // EXISTS receives row-local correlation, never the multi-focus table.
            assert!(!bound.to_string().contains("VALUES"), "{bound}");
            if text.contains("OPTIONAL") {
                assert!(bound.to_string().contains("BIND"), "{bound}");
            } else {
                assert_eq!(bound, expr);
            }
            // The table of a single focus node has no other row to confuse it with.
            let single = pre_bind_values_multi("this", &[&a]).unwrap();
            let bound = bind_expr(&expr, &single).to_string();
            assert!(bound.contains("VALUES"), "{bound}");
        }
    }

    /// One part of a query that mixes the rows of several focus nodes, wherever it stands,
    /// makes the whole query one that runs for each focus node.
    #[test]
    fn every_part_of_a_batched_query_keeps_the_focus_nodes_apart() {
        let safe = "?this <urn:p> ?v";
        let mixes = "{ SELECT ?v WHERE { ?this <urn:p> ?v } }";
        let first = "EXISTS { { SELECT ?this WHERE { ?this <urn:p> ?w } LIMIT 1 } }";
        for body in [
            "{ PART } UNION { ?this <urn:q> ?v }",
            "{ ?this <urn:q> ?v } UNION { PART }",
            "PART OPTIONAL { ?this <urn:q> ?w }",
            "?this <urn:q> ?v OPTIONAL { PART }",
            "GRAPH <urn:g> { PART }",
        ] {
            for (part, batchable) in [(safe, true), (mixes, false)] {
                let text = format!("SELECT ?this WHERE {{ {} }}", body.replace("PART", part));
                assert_eq!(full_batchable(&text), batchable, "{text}");
                let ordered = format!("{text} ORDER BY ?v");
                assert_eq!(full_batchable(&ordered), batchable, "{ordered}");
            }
        }
        for query in [
            "SELECT ?this (COUNT(PART) AS ?n) WHERE { ?this <urn:p> ?v } GROUP BY ?this",
            "SELECT ?this WHERE { ?this <urn:p> ?v } ORDER BY (PART)",
            "SELECT ?this WHERE { ?this <urn:p> ?v BIND(PART AS ?x) }",
            "SELECT ?this WHERE { ?this <urn:p> ?v OPTIONAL { ?this <urn:q> ?w FILTER(PART) } }",
        ] {
            for (part, batchable) in [("BOUND(?v)", true), (first, false)] {
                let text = query.replace("PART", part);
                assert_eq!(full_batchable(&text), batchable, "{text}");
            }
        }
    }

    /// The shape and the shapes graph are bound only for queries that read them. No place
    /// where a query can name them may be overlooked.
    #[test]
    fn a_variable_is_found_in_every_part_of_a_query() {
        let reads = |body: &str| {
            let text = format!("SELECT ?this WHERE {{ {body} }}");
            ShapeVariables::of(&select_pattern(&text)).current_shape
        };
        assert!(!reads(
            "?this ?p ?o FILTER(?o IN (1, ?p) && IF(BOUND(?o), 1, 2) = 1)"
        ));
        for body in [
            "?this ?p $currentShape",
            "?this ?p $currentShape . ?o ?p $currentShape",
            "?this ?p ?o MINUS { ?this ?q $currentShape }",
            "{ SELECT ?this WHERE { ?this ?p $currentShape } }",
        ] {
            assert!(reads(body), "{body}");
        }
        for test in [
            "$currentShape IN (1, 2)",
            "?o IN (1, $currentShape)",
            "IF($currentShape = 1, 2, 3)",
            "IF(?o, $currentShape, 3)",
            "IF(?o, 2, $currentShape)",
            "COALESCE(?o, $currentShape)",
            "STR($currentShape) = 'S'",
            "!BOUND($currentShape)",
            "-?o = $currentShape",
            "EXISTS { ?this ?q ?r FILTER(?r = $currentShape) }",
        ] {
            for body in [
                "?this ?p ?o FILTER(TEST)",
                "?this ?p ?o BIND(TEST AS ?x)",
                "{ ?this ?p ?o FILTER(TEST) } ?this ?q ?r",
                "?this ?q ?r { ?this ?p ?o FILTER(TEST) }",
                "{ ?this ?p ?o FILTER(TEST) } UNION { ?this ?q ?r }",
                "{ ?this ?q ?r } UNION { ?this ?p ?o FILTER(TEST) }",
                "{ ?this ?p ?o FILTER(TEST) } OPTIONAL { ?this ?q ?r }",
                "?this ?p ?o OPTIONAL { { ?this ?q ?o FILTER(TEST) } }",
                "?this ?p ?o OPTIONAL { ?this ?q ?r FILTER(TEST) }",
                "?this ?p ?o MINUS { ?this ?q ?o FILTER(TEST) }",
                "{ SELECT ?this WHERE { ?this ?p ?o } ORDER BY (TEST) }",
                "{ SELECT ?this WHERE { ?this ?p ?o FILTER(TEST) } ORDER BY ?o }",
                "{ SELECT ?this (MAX(TEST) AS ?m) WHERE { ?this ?p ?o } GROUP BY ?this }",
                "{ SELECT ?this (MAX(?o) AS ?m) WHERE { ?this ?p ?o FILTER(TEST) } GROUP BY ?this }",
            ] {
                let body = body.replace("TEST", test);
                assert!(reads(&body), "{body}");
            }
        }
    }

    #[test]
    fn full_batchable_scope_and_exists_cases() {
        for text in [
            "SELECT ?this WHERE { FILTER EXISTS { ?this <urn:p> ?v } }",
            "SELECT ?this WHERE { FILTER NOT EXISTS { ?this <urn:p> ?v } }",
            "SELECT ?this WHERE { FILTER EXISTS { FILTER NOT EXISTS { ?this <urn:p> ?v } } }",
            "SELECT ?this WHERE { { SELECT ?this ?v WHERE { ?this <urn:p> ?v } } }",
            "SELECT ?this WHERE { { SELECT ?this (COUNT(*) AS ?n) WHERE { ?this <urn:p> ?v } GROUP BY ?this } }",
            "SELECT ?this WHERE { FILTER(STR(?this) != \"$shapesGraph\") }",
        ] {
            assert!(full_batchable(text), "{text}");
        }
        for text in [
            "SELECT ?this WHERE { { SELECT ?v WHERE { ?this <urn:p> ?v } } }",
            "SELECT ?this WHERE { { SELECT ?this WHERE { ?this <urn:p> ?v } LIMIT 1 } }",
            "SELECT ?this WHERE { { SELECT ?this WHERE { ?this <urn:p> ?v } OFFSET 1 } }",
            "SELECT ?this WHERE { { SELECT (COUNT(*) AS ?n) WHERE { ?this <urn:p> ?v } } }",
            "SELECT ?this WHERE { FILTER EXISTS { { SELECT ?this WHERE {?this <urn:p> ?v} LIMIT 1 } } }",
            "SELECT ?this WHERE { FILTER(BOUND($shapesGraph)) }",
            "SELECT ?this WHERE { GRAPH $shapesGraph {?s ?p ?o} }",
            "SELECT ?this WHERE { FILTER($currentShape = <urn:S>) }",
        ] {
            assert!(!full_batchable(text), "{text}");
        }
    }

    #[test]
    fn query_batchable_plain_select_is_batchable() {
        // A plain BGP+FILTER SELECT (the common sh:sparql shape) batches.
        assert!(full_batchable(
            "SELECT ?this ?value WHERE { ?this <http://x/p> ?value . FILTER(?value < 0) }"
        ));
    }

    #[test]
    fn query_batchable_distinct_and_orderby_are_batchable() {
        // DISTINCT includes the distinct ?this (collapses per-focus); ORDER BY is
        // irrelevant to the violation bag — both stay batchable.
        assert!(full_batchable(
            "SELECT DISTINCT ?this ?value WHERE { ?this <http://x/p> ?value } ORDER BY ?value"
        ));
    }

    #[test]
    fn query_batchable_rejects_top_level_limit() {
        // A top-level LIMIT is a GLOBAL row cap — not equivalent per focus.
        assert!(!full_batchable(
            "SELECT ?this ?value WHERE { ?this <http://x/p> ?value } LIMIT 5"
        ));
    }

    #[test]
    fn query_batchable_allows_group_by_this() {
        // GROUP BY $this = each focus is its own group → per-focus-equivalent.
        assert!(full_batchable(
            "SELECT ?this (COUNT(?value) AS ?c) WHERE { ?this <http://x/p> ?value } GROUP BY ?this"
        ));
    }

    #[test]
    fn query_batchable_rejects_implicit_aggregate() {
        // An implicit single group (no GROUP BY) aggregates across ALL foci.
        assert!(!full_batchable(
            "SELECT (COUNT(?value) AS ?c) WHERE { ?this <http://x/p> ?value }"
        ));
    }

    #[test]
    fn query_batchable_rejects_group_by_other() {
        // GROUP BY a non-$this variable mixes rows from different foci into one group.
        assert!(!full_batchable(
            "SELECT ?p (COUNT(?value) AS ?c) WHERE { ?this ?p ?value } GROUP BY ?p"
        ));
    }

    #[test]
    fn query_batchable_allows_nested_aggregate_subselect() {
        // A NESTED aggregate sub-select is fine: the pre-binding check forces it to
        // project (hence GROUP BY) $this, so the multi-row VALUES join partitions it
        // per focus. Only the TOP-level chain is inspected.
        assert!(full_batchable(
            "SELECT ?this WHERE { ?this <http://x/p> ?v . \
             { SELECT ?this (COUNT(*) AS ?c) WHERE { ?this <http://x/q> ?w } GROUP BY ?this } \
             FILTER(?c > 1) }"
        ));
    }

    #[test]
    fn pre_bind_values_multi_builds_one_column_n_rows() {
        let a = iri("http://example.org/a");
        let b = iri("http://example.org/b");
        let c = iri("http://example.org/c");
        let vals = pre_bind_values_multi("this", &[&a, &b, &c]).unwrap();
        match vals {
            GraphPattern::Values {
                variables,
                bindings,
            } => {
                assert_eq!(variables.len(), 1);
                assert_eq!(variables[0].as_str(), "this");
                assert_eq!(bindings.len(), 3, "one row per focus");
                assert!(bindings.iter().all(|r| r.len() == 1), "single column");
            }
            other => panic!("expected VALUES, got {:?}", other),
        }
    }

    #[test]
    fn pre_bind_values_multi_none_for_blank_node() {
        // A blank node has no VALUES ground-term form (matches the per-focus skip).
        let bnode = Term::BlankNode(oxrdf::BlankNode::new("b0").unwrap());
        assert!(pre_bind_values_multi("this", &[&bnode]).is_none());
    }

    #[test]
    fn pre_bind_select_multi_projects_this_and_injects_multi_row() {
        // The injected query must project ?this (so results can be grouped by focus)
        // and carry the N-row VALUES table.
        let q = SparqlParser::new()
            .parse_query("SELECT ?value WHERE { ?this <http://x/p> ?value }")
            .unwrap();
        let a = iri("http://example.org/a");
        let b = iri("http://example.org/b");
        let bound = pre_bind_select_multi(&q, "this", &[&a, &b]).unwrap();
        let Query::Select { pattern, .. } = bound else {
            panic!("expected SELECT");
        };
        // ?this added to the projection.
        let GraphPattern::Project { variables, .. } = &pattern else {
            panic!("expected Project at top, got {:?}", pattern);
        };
        assert!(
            variables.iter().any(|v| v.as_str() == "this"),
            "?this must be projected for grouping: {:?}",
            variables
        );
        // A 2-row VALUES exists somewhere in the injected pattern.
        fn max_values_rows(p: &GraphPattern) -> usize {
            match p {
                GraphPattern::Values { bindings, .. } => bindings.len(),
                GraphPattern::Project { inner, .. }
                | GraphPattern::Distinct { inner }
                | GraphPattern::Reduced { inner }
                | GraphPattern::Slice { inner, .. }
                | GraphPattern::OrderBy { inner, .. }
                | GraphPattern::Filter { inner, .. }
                | GraphPattern::Extend { inner, .. }
                | GraphPattern::Group { inner, .. }
                | GraphPattern::Graph { inner, .. } => max_values_rows(inner),
                GraphPattern::Join { left, right }
                | GraphPattern::Union { left, right }
                | GraphPattern::LeftJoin { left, right, .. }
                | GraphPattern::Minus { left, right } => {
                    max_values_rows(left).max(max_values_rows(right))
                }
                _ => 0,
            }
        }
        assert_eq!(max_values_rows(&pattern), 2, "multi-row VALUES injected");
    }

    #[test]
    fn indexed_messages_only_bind_the_focus_when_needed() {
        let data = graph(r#"<urn:s> <urn:p> "From {?this}" ."#);
        for (variable, template, bind, expected) in [
            ("value", "Static", false, "Static"),
            ("value", "Got {?value}", false, "Got From {?this}"),
            ("value", "{$this} {?value}", true, "urn:s From {?this}"),
            ("message", "Ignored", true, "From urn:s"),
        ] {
            let shapes = graph(&format!(
                r#"
                @prefix sh: <http://www.w3.org/ns/shacl#> .
                <urn:S> sh:targetNode <urn:s>, <urn:missing> ; sh:sparql <urn:Q> .
                <urn:Q> sh:message "{template}" ;
                    sh:select "SELECT ?{variable} WHERE {{ $this <urn:p> ?{variable} }}" .
            "#
            ));
            let model = crate::ShapesModel::parse(&shapes);
            crate::functions::with_validation(
                &data,
                &shapes,
                crate::report::SeverityPolicy::Shacl12,
                || {
                    let constraint = &model.sparql[0];
                    let query = constraint.prepared.as_ref().unwrap();
                    let foci = [iri("urn:s"), iri("urn:missing")];
                    let mut ranges = PredicateRanges::new(&data, foci.len());
                    let SparqlBatch::Indexed(plan) =
                        query.evaluate_batch(&mut ranges, &foci, constraint, true)
                    else {
                        panic!("expected indexed projection");
                    };
                    assert_eq!(plan.bind_this, bind);
                },
            );
            let run = || crate::validate_with_model(&data, &model);
            let reference = crate::eval::with_sparql_batching_disabled(run);
            let before = exec_count();
            let actual = run();
            assert_eq!(exec_count(), before);
            assert_eq!(actual.results[0].default_message, expected);
            assert_eq!(format!("{actual:?}"), format!("{reference:?}"));
        }
    }

    #[test]
    fn indexed_membership_matches_individual_queries_and_core_paths() {
        use crate::eval::{with_id_fastpath_disabled, with_sparql_batching_disabled};
        let shapes = graph(
            r#"
            @prefix sh: <http://www.w3.org/ns/shacl#> .
            @prefix ex: <urn:> .
            ex:S sh:targetClass ex:T ; sh:sparql ex:Q .
            ex:Q sh:message "Check {?this} and {?value}"@en ;
                sh:select "SELECT ?value WHERE { $this <urn:p> ?value . ?value <urn:q> <urn:o> }" .
            ex:C sh:targetClass ex:T ;
                sh:property [ sh:path (ex:p [sh:inversePath ex:p]) ; sh:equals ex:p ] .
        "#,
        );
        let model = crate::ShapesModel::parse(&shapes);
        let constraint = &model.sparql[0];
        let query = constraint.prepared.as_ref().unwrap();
        // Tiny batch, balanced ranges, rare outgoing edge, oversized ranges.
        for (targets, linked, extra, plan) in [
            (3, 3, 0, "triple"),
            (48, 48, 0, "subjects"),
            (48, 2, 0, "triple"),
            (96, 16, 0, "triple"),
            (96, 20, 0, "triple"),
            (48, 48, 900, "batch"),
        ] {
            let mut text = String::from("@prefix ex: <urn:> . ex:x ex:q ex:o . ");
            for i in 0..targets {
                text.push_str(&format!("ex:n{i} a ex:T . "));
                if i < linked {
                    text.push_str(&format!("ex:n{i} ex:p ex:x, ex:n{i} . "));
                }
                if i % 2 == 0 {
                    text.push_str(&format!("ex:n{i} ex:q ex:o . "));
                }
            }
            for i in 0..extra {
                text.push_str(&format!("ex:m{i} ex:q ex:o ; ex:p ex:y . "));
            }
            let data = graph(&text);
            let foci: Vec<_> = (0..targets).map(|i| iri(&format!("urn:n{i}"))).collect();
            let mut ranges = PredicateRanges::new(&data, foci.len());
            let actual_plan = match query.evaluate_batch(&mut ranges, &foci, constraint, true) {
                SparqlBatch::Grouped { .. } => "batch",
                SparqlBatch::Indexed(index) => match index.required.unwrap() {
                    Membership::Triple(..) => "triple",
                    Membership::Subjects(_) => "subjects",
                },
            };
            assert_eq!(actual_plan, plan);
            let run = || crate::validate_with_model(&data, &model);
            let expected = with_id_fastpath_disabled(|| with_sparql_batching_disabled(run));
            let before = exec_count();
            let actual = run();
            assert_eq!(exec_count() - before, u64::from(plan == "batch"));
            assert!(!actual.conforms);
            assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
        }
    }

    #[test]
    fn indexed_membership_reuses_matches_across_shared_objects() {
        let shapes = graph(
            r#"@prefix sh: <http://www.w3.org/ns/shacl#> .
               <urn:S> sh:targetClass <urn:Course> ; sh:sparql <urn:Q> .
               <urn:Q> sh:select """SELECT $this ?value WHERE {
                   $this <urn:enrolled> ?value . ?value <urn:status> <urn:Overdue>
               }""" ."#,
        );
        let model = crate::ShapesModel::parse(&shapes);
        let constraint = &model.sparql[0];
        let query = constraint.prepared.as_ref().unwrap();
        // Each student occurs in five courses. More students qualify than
        // there are foci, but far fewer than there are enrolments. With
        // very few foci the matching set exceeds the materialization budget.
        for (courses, calls) in [(50, 0), (10, 0), (5, 1)] {
            let mut text = String::from("@prefix ex: <urn:> . ");
            for course in 0..courses {
                text.push_str(&format!("ex:c{course} a ex:Course . "));
            }
            for student in 0..1000 {
                let status = if student % 10 == 0 {
                    "Overdue"
                } else {
                    "Current"
                };
                text.push_str(&format!("ex:s{student} ex:status ex:{status} . "));
                for offset in 0..5 {
                    let course = (student + offset * 7) % courses;
                    text.push_str(&format!("ex:c{course} ex:enrolled ex:s{student} . "));
                }
            }
            let raw = graph(&text);
            for data in [&raw, &raw.fork().into_compressed()] {
                let run = || crate::validate_with_model(data, &model);
                let expected = crate::eval::with_sparql_batching_disabled(run);
                let before = exec_count();
                let actual = run();
                assert_eq!(exec_count() - before, calls, "{courses} courses");
                assert_eq!(actual.results.len(), 500);
                assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
                if calls == 0 {
                    let mut ranges = PredicateRanges::new(data, courses);
                    let plan = query
                        .indexed_select(&mut ranges, constraint, courses)
                        .unwrap();
                    assert!(matches!(plan.required, Some(Membership::Subjects(_))));
                }
            }
        }
    }

    /// End-to-end batched execution: one `evaluate_batch` groups solutions by focus
    /// with the executed-query count amortised to ONE for many foci.
    #[test]
    fn evaluate_batch_groups_by_focus_and_fires_once() {
        use crate::model::SparqlConstraint;
        let data = Graph::load_str(
            "@prefix ex: <http://example.org/> .\n\
             ex:a ex:age -1 . ex:b ex:age 5 . ex:c ex:age -2 . ex:d ex:age 9 .",
            "turtle",
        )
        .unwrap();
        let constraint = SparqlConstraint {
            current_shape: None,
            node: iri("http://example.org/constraint"),
            select: "SELECT $this ?value WHERE { $this <http://example.org/age> ?value . \
                     FILTER(?value < 0) }"
                .to_string(),
            prefixes: "".into(),
            message: None,
            severity: None,
            deactivated: false,
            deactivated_by: None,
            prepared: None,
        };
        let prepared = PreparedSparql::build(&constraint).unwrap().unwrap();
        assert!(prepared.is_batchable());
        let foci = [
            iri("http://example.org/a"),
            iri("http://example.org/b"),
            iri("http://example.org/c"),
            iri("http://example.org/d"),
        ];
        let before = exec_count();
        let mut ranges = PredicateRanges::new(&data, foci.len());
        let batch = prepared.evaluate_batch(&mut ranges, &foci, &constraint, false);
        let grouped = batch.groups();
        // Anti-vacuity: ONE execution for four focus nodes (not four).
        assert_eq!(
            exec_count() - before,
            1,
            "batched path must fire exactly once"
        );
        // Every focus has an entry; only the negative-age foci have a violation.
        assert_eq!(grouped.len(), 4);
        assert_eq!(grouped[&foci[0]].results.len(), 1); // ex:a age -1
        assert_eq!(grouped[&foci[1]].results.len(), 0); // ex:b age 5
        assert_eq!(grouped[&foci[2]].results.len(), 1); // ex:c age -2
        assert_eq!(grouped[&foci[3]].results.len(), 0); // ex:d age 9
    }
}

// Every pre-binding executor keeps the author's validated metadata.
#[cfg(test)]
mod version_tests {
    use super::*;
    fn record(focus: &Term) -> ValidationResult {
        ValidationResult {
            focus_node: focus.clone(),
            path: None,
            value: None,
            source_shape: focus.clone(),
            source_constraint: None,
            source_component: crate::model::sh("SPARQLConstraintComponent"),
            severity: crate::model::sh("Violation"),
            messages: vec![],
            default_message: String::new(),
            details: vec![],
        }
    }
    #[test]
    fn all_prebinding_paths_preserve_version_ebv() {
        let graph = sparq_core::Graph::load_str("", "ntriples").unwrap();
        let focus: Term = oxrdf::NamedNode::new("urn:focus").unwrap().into();
        let body = "FILTER(!\"z\"^^<http://www.w3.org/2001/XMLSchema#boolean>)";
        for (label, count) in [("1.1", 1), ("1.2", 0)] {
            let text = format!("VERSION '{label}' SELECT (7 AS ?v) WHERE {{{body}}}");
            let expr = PreparedSelectExpr::build_select("", &text).unwrap();
            assert_eq!(expr.eval(&graph, &focus).len(), count);
            assert_eq!(
                expr.eval_batch(&graph, std::slice::from_ref(&focus))[&focus].len(),
                count
            );
            let select = format!("VERSION '{label}' SELECT ?this WHERE {{{body}}}");
            let constraint = SparqlConstraint {
                current_shape: None,
                node: focus.clone(),
                select: select.clone(),
                prefixes: "".into(),
                message: None,
                severity: None,
                deactivated: false,
                deactivated_by: None,
                prepared: None,
            };
            let prepared = PreparedSparql::build(&constraint).unwrap().unwrap();
            let mut out = Vec::new();
            prepared.evaluate(&graph, &focus, &constraint, |_| record(&focus), &mut out);
            assert_eq!(out.len(), count);
            let mut ranges = PredicateRanges::new(&graph, 1);
            let batched = prepared.evaluate_batch(
                &mut ranges,
                std::slice::from_ref(&focus),
                &constraint,
                false,
            );
            assert_eq!(batched.groups()[&focus].results.len(), count);
            let PreparedValidator::Select(query) =
                PreparedValidator::build(&select, false).unwrap()
            else {
                panic!("SELECT validator")
            };
            out.clear();
            select_validate(
                &query,
                &graph,
                &focus,
                &[("this", &focus)],
                false,
                &[],
                |_| record(&focus),
                &mut out,
            );
            assert_eq!(out.len(), count);
            let ask = format!("VERSION '{label}' ASK {{{body}}}");
            let PreparedValidator::Ask(query) = PreparedValidator::build(&ask, true).unwrap()
            else {
                panic!("ASK validator")
            };
            assert_eq!(
                ask_violates(&query, &graph, &[("this", &focus)], false),
                count == 0
            );
        }
        for prefix in ["VERSION 'bogus'", "VERSION '1.1' VERSION '1.2'"] {
            assert!(PreparedSelectExpr::build_select(
                "",
                &format!("{prefix} SELECT ?this WHERE {{}}")
            )
            .is_none());
            assert!(PreparedValidator::build(&format!("{prefix} ASK {{}}"), true).is_none());
        }
    }
}

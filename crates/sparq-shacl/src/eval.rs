//! Constraint-component evaluation: walks each targeted shape's focus nodes and
//! emits [`ValidationResult`]s via direct graph scans (no SPARQL round-trip).

use crate::model::{
    sh, Component, ComponentDef, ComponentMeta, PreparedComponentValidator, Shape, ShapesModel,
    SparqlConstraint, Target,
};
use crate::node_expr::Computed;
use crate::path::{Path, PathIds};
use crate::report::{SeverityPolicy, ShapeDiagnostic, ValidationResult};
use crate::sparql::{PreparedSparql, PreparedValidator, SparqlBatch};
use crate::view::{GraphView, PredicateRanges};
use oxrdf::{Literal, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{is_inline, split_lang_dir, Id, TermParts};
use sparq_core::parse_xsd_f64;
use sparq_core::temporal::ExactTemporal;
use sparq_core::Graph;
use sparq_substrate::numeric::{cmp_decimal_parts, parse_xsd_f32};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::cmp::Ordering;
use std::rc::Rc;

const RDF_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
/// The datatype of every dictionary inline id (sq-7d3dj.33.4).
const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
/// (sq-0mjfd) The RDF-1.2 reification predicate: a reifier `?r` reifies
/// a triple-term via `?r rdf:reifies <<( s p o )>>`. Used by `sh:reifierShape`.
const RDF_REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";

#[cfg(test)]
thread_local! {
    /// (sq-7d3dj.33.1) Test-only: when set, `batch_query` skips
    /// priming so `validate` takes the per-focus path — lets the in-crate
    /// differential test diff the batched report against the per-focus one.
    static FORCE_NO_BATCH: Cell<bool> = const { Cell::new(false) };
    /// (sq-7d3dj.33.4) Test-only: when set, `validate_shape_at` never
    /// resolves a focus-node id, so value nodes are computed by the Term-level
    /// path walk and every constraint takes the Term-level route — lets the
    /// in-crate differential tests diff the id-fast-path report against the
    /// original Term-level one.
    static FORCE_NO_IDFAST: Cell<bool> = const { Cell::new(false) };
    /// (sq-7d3dj.33.4) Test-only: counts (shape, focus) validations that
    /// took the id-level value-node walk, so the differential tests can assert
    /// the fast path actually FIRED (non-vacuity — with a never-firing fast path
    /// the report diff would be trivially, meaninglessly equal).
    static IDFAST_WALKS: Cell<u64> = const { Cell::new(0) };
    /// Dictionary lookups required because a validation frame had no focus id hint.
    static FOCUS_LOOKUPS: Cell<u64> = const { Cell::new(0) };
    /// Test-only: replaces [`NATIVE_DEPTH`].
    static FORCE_NATIVE_DEPTH: Cell<Option<usize>> = const { Cell::new(None) };
    /// Property visits that enter the recursion guard.
    static PROPERTY_FRAMES: Cell<usize> = const { Cell::new(0) };
    /// Predicate sets retained across focus nodes by the last validation.
    static CLOSED_CACHE_ENTRIES: Cell<usize> = const { Cell::new(0) };
    static CLOSED_BASE_BUILDS: Cell<usize> = const { Cell::new(0) };
    /// (sq-j9hls) Test-only: counts the id-level checks taken by the
    /// EXTENDED surfaces (sh:class / comparand paths / sh:closed / focus-target
    /// enumeration / sh:hasValue / sh:in / sh:uniqueLang) — the same non-vacuity
    /// role `IDFAST_WALKS` plays for the value-node walk.
    static IDFAST_EXT: Cell<u64> = const { Cell::new(0) };
}

/// (sq-j9hls) Ticks the extended-surface non-vacuity counter (no-op
/// outside tests). Called once per id-level route taken by an extended arm.
#[cfg(test)]
fn tick_idfast_ext() {
    IDFAST_EXT.with(|c| c.set(c.get() + 1));
}
#[cfg(not(test))]
#[inline]
fn tick_idfast_ext() {}

/// (sq-j9hls) Test-only: the number of extended-surface id-level checks
/// taken on this thread (see `IDFAST_EXT`).
#[cfg(test)]
pub(crate) fn idfast_ext_checks() -> u64 {
    IDFAST_EXT.with(Cell::get)
}

/// (sq-7d3dj.33.4) Test-only: the number of id-level value-node walks
/// taken on this thread (see `IDFAST_WALKS`).
#[cfg(test)]
pub(crate) fn idfast_walks() -> u64 {
    IDFAST_WALKS.with(Cell::get)
}

/// (sq-7d3dj.33.1) Test-only helper: run `f` (typically a `validate`
/// closure) with `sh:sparql` focus-node batching forced OFF, restoring the prior
/// state afterwards. Used by the batched-vs-per-focus report-equivalence test.
#[cfg(test)]
pub(crate) fn with_sparql_batching_disabled<R>(f: impl FnOnce() -> R) -> R {
    let prev = FORCE_NO_BATCH.with(Cell::get);
    FORCE_NO_BATCH.with(|c| c.set(true));
    let r = f();
    FORCE_NO_BATCH.with(|c| c.set(prev));
    r
}

/// (sq-7d3dj.33.4) Test-only helper: run `f` with the id-level
/// core-constraint fast path forced OFF (Term-level walk everywhere), restoring
/// the prior state afterwards. Used by the id-fastpath report-equivalence tests.
#[cfg(test)]
pub(crate) fn with_id_fastpath_disabled<R>(f: impl FnOnce() -> R) -> R {
    let prev = FORCE_NO_IDFAST.with(Cell::get);
    FORCE_NO_IDFAST.with(|c| c.set(true));
    let r = f();
    FORCE_NO_IDFAST.with(|c| c.set(prev));
    r
}

/// Runs every targeted shape over its focus nodes. Results are deliberately NOT
/// deduplicated: the SHACL test suite expects one result per constraint-component
/// OCCURRENCE (e.g. two sh:class violations on one value) and per traversal route
/// (a nested shape reached through two parents reports twice). Duplicate focus
/// nodes from overlapping targets ARE collapsed (in `select_targets`).
pub(crate) fn validate_graph(
    data: &Graph,
    shapes: &ShapesModel,
    severity: SeverityPolicy,
) -> (Vec<ValidationResult>, Vec<ShapeDiagnostic>) {
    let mut v = Validator::new(data, shapes, severity);
    let mut out = Vec::new();
    for &sid in &shapes.targeted {
        if v.limits.stopped(out.len()) {
            break;
        }
        // (sq-7d3dj.33.1) Enumerate this shape's focus nodes ONCE, then
        // prepare its indexed or grouped `sh:sparql` plan for the focus walk.
        // Non-batchable constraints and uncovered foci use individual queries.
        let targets = v.select_targets(sid);
        if let Targets::Indexed(ids) = &targets {
            if v.validate_indexed_select(sid, ids, &mut out)
                || v.validate_indexed_core(sid, ids, &mut out)
            {
                continue;
            }
        }
        let (foci, ids) = targets.materialize(&v.data);
        let shape = &shapes.shapes[sid];
        v.ranges = PredicateRanges::new(data, foci.len());
        if !v.has_shape_conditions(sid) {
            v.prime_sparql_batch(sid, &foci);
            // Batch SPARQL value expressions over the same unconditional focus set.
            if let Some(Computed::Query(query)) = shape.value_expr.map(|i| &shapes.computed[i]) {
                let map = query.eval_batch(v.data.graph(), &foci);
                v.node_expr_cache = Some((sid, map));
            }
        }
        v.single_focus = foci.len() == 1;
        for (i, focus) in foci.iter().enumerate() {
            let hint = ids.get(i).copied().map(Some);
            v.validate_shape_at(sid, focus, hint, &mut out);
        }
        v.single_focus = false;
        v.ranges = PredicateRanges::new(data, 0);
        v.sparql_batch.clear();
        v.node_expr_cache = None;
    }
    // (sq-rnkdh) SHACL 1.2 `sh:shape` data-graph targets: a triple
    // `?n sh:shape ?S` in the DATA graph makes `?n` a focus node of shape `?S`.
    // Unlike the shapes-graph targets above this is discovered per-data-graph, so
    // it is handled here rather than as a per-shape `Target`.
    v.validate_data_shape_targets(shapes, &mut out);
    // The last focus node can exceed the result cap.
    v.limits.stopped(out.len());
    #[cfg(test)]
    CLOSED_CACHE_ENTRIES.with(|n| n.set(v.closed.len()));
    (out, v.diagnostics)
}

/// Validates only `nodes`, against every shape that targets them, plus each
/// `(shape id, node)` pair in `extra` whatever that shape's own targets are.
/// A pair both routes reach is validated once.
// preflight-allow: guard-untested — tested through `validate_focus_nodes`, its only caller
pub(crate) fn validate_nodes(
    data: &Graph,
    shapes: &ShapesModel,
    severity: SeverityPolicy,
    nodes: &[Term],
    extra: &[(usize, Term)],
) -> (Vec<ValidationResult>, Vec<ShapeDiagnostic>) {
    let mut v = Validator::new(data, shapes, severity);
    let mut todo: Vec<(usize, Term)> = Vec::new();
    let mut push = |pair: (usize, Term)| {
        if !todo.contains(&pair) {
            todo.push(pair);
        }
    };
    for &sid in &shapes.targeted {
        if v.limits.stopped(0) {
            return (Vec::new(), v.diagnostics);
        }
        let foci = v.focus_nodes(sid);
        for node in nodes.iter().filter(|n| foci.contains(n)) {
            push((sid, node.clone()));
        }
    }
    for node in nodes {
        for shape in v.data.objects(node, &sh("shape")) {
            if let Some(sid) = shapes.by_node(&shape) {
                push((sid, node.clone()));
            }
        }
    }
    extra.iter().cloned().for_each(&mut push);
    let mut out = Vec::new();
    for (sid, node) in &todo {
        v.validate_shape(*sid, node, &mut out);
        if v.limits.stopped(out.len()) {
            break;
        }
    }
    (out, v.diagnostics)
}

/// (sq-rnkdh) The number of DISTINCT focus nodes the model's targets
/// select over `data` — the deterministic target-selection statistic exposed as
/// [`crate::count_focus_nodes`]. Built on the same [`Validator::focus_nodes`]
/// enumeration the real validation walk uses (plus the `sh:shape` data-graph
/// targets), so it stays in lock-step with validation, including the SHACL-1.2
/// data-dependent targets (`sh:targetWhere` / SPARQL-valued `sh:targetNode`).
pub(crate) fn count_focus_nodes(
    data: &Graph,
    shapes: &ShapesModel,
    severity: SeverityPolicy,
) -> usize {
    let mut v = Validator::new(data, shapes, severity);
    let mut all: Vec<Term> = Vec::new();
    for &sid in &shapes.targeted {
        all.extend(v.focus_nodes(sid));
    }
    // `sh:shape` data-graph targets contribute their linked subjects as focus nodes
    // (only when the linked shape is in the model — matching the validation walk).
    for [focus, _, shape_node] in v.data.triples(None, Some(&sh("shape")), None) {
        if shapes.by_node(&shape_node).is_some() {
            all.push(focus);
        }
    }
    crate::view::dedup(all).len()
}

/// (sq-d1dw, `shacl-af`) True iff `node` conforms to the shape `sid`
/// over `data` — i.e. validating `node` against that shape (as a standalone
/// focus node, ignoring the shape's own targets) produces no disallowed results.
/// The SHACL-AF rules module uses this to evaluate `sh:condition` gating: a rule
/// fires for a focus node only when it conforms to every condition shape. Reuses
/// the full constraint validator (Core + sh:sparql + nested shapes), so a
/// condition may be any shape. Node expressions also use this validation primitive.
pub(crate) fn conforms_node(
    data: &Graph,
    shapes: &ShapesModel,
    sid: usize,
    node: &Term,
    severity: SeverityPolicy,
) -> bool {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            NESTED_CHECKS.with(|n| n.set(n.get() - 1));
        }
    }
    let nested = NESTED_CHECKS.with(|n| n.replace(n.get() + 1));
    let _leave = Leave;
    let mut v = Validator::new(data, shapes, severity);
    if nested > 0 {
        // The checks inside a check share its call stack.
        v.max_depth = 0;
    }
    v.conforms(node, sid) == Conformance::Conforms
}

/// The keys of the checks in which the node violates one of the shapes, with the shapes
/// graph as the data graph. The shapes have nothing but value checks, and the first
/// violation settles a key.
pub(crate) fn violating<'m, K, I: IntoIterator<Item = usize>>(
    shapes: &'m ShapesModel,
    checks: impl Iterator<Item = (K, &'m Term, I)>,
) -> Vec<K> {
    let mut v = Validator::new(&shapes.source, shapes, SeverityPolicy::Shacl12);
    checks
        .filter_map(|(key, node, sids)| {
            let violated = sids
                .into_iter()
                .any(|sid| v.violates_a_value_check(sid, node));
            violated.then_some(key)
        })
        .collect()
}

#[cfg(feature = "shacl-af")]
pub(crate) fn conditions_met(
    data: &Graph,
    shapes: &ShapesModel,
    conditions: &[usize],
    focus: &Term,
    severity: SeverityPolicy,
) -> bool {
    conditions.is_empty()
        || Validator::new(data, shapes, severity).meets_conditions(conditions, focus, None)
}

/// Whether `output`, the nodes of a `sh:deactivated` expression, is `true` alone.
pub(crate) fn is_deactivating(output: &[Term]) -> bool {
    matches!(output, [Term::Literal(l)]
        if l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#boolean"
            && matches!(l.value(), "true" | "1"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conformance {
    Conforms,
    Nonconforming,
    Failed,
}

/// Check every member so a processing failure surfaces even after the number
/// of conforming members can no longer change a logical constraint's verdict.
fn count_conforming(checks: impl Iterator<Item = Conformance>) -> Option<usize> {
    let mut count = 0;
    let mut failed = false;
    for check in checks {
        match check {
            Conformance::Conforms => count += 1,
            Conformance::Nonconforming => {}
            Conformance::Failed => failed = true,
        }
    }
    (!failed).then_some(count)
}

/// A single index target is distinct by ID. Unions and computed targets
/// already require term-level deduplication in first-seen order.
enum Targets {
    Indexed(Vec<Id>),
    Terms(Vec<Term>),
}

impl Targets {
    /// Retain aligned IDs for the ordinary walk only if every term round-trips.
    fn materialize(self, data: &GraphView) -> (Vec<Term>, Vec<Id>) {
        match self {
            Self::Terms(terms) => (terms, Vec::new()),
            Self::Indexed(ids) => {
                let mut keep_ids = true;
                let terms: Vec<_> = ids
                    .iter()
                    .map(|&id| {
                        let term = data.term_of(id);
                        if keep_ids && needs_focus_id_check(&term) && data.id_of(&term) != Some(id)
                        {
                            keep_ids = false;
                        }
                        term
                    })
                    .collect();
                if keep_ids {
                    (terms, ids)
                } else {
                    (crate::view::dedup(terms), Vec::new())
                }
            }
        }
    }
}

/// Materialization can truncate a nested triple term or derive a literal's
/// datatype from its language and direction. The resulting term may look up
/// under a different id, or have no id at all.
fn needs_focus_id_check(term: &Term) -> bool {
    term.is_triple() || matches!(term, Term::Literal(l) if l.language().is_some())
}

fn has_value_overrides(shape: &Shape) -> bool {
    shape.value_expr.is_some()
        || shape.value_constant.is_some()
        || shape.default_expr.is_some()
        || shape.default_constant.is_some()
}

/// Only ID checks that cannot recurse or signal a processing failure can
/// omit the property stack frame and its rollback.
fn is_leaf_id_check(c: &Component) -> bool {
    matches!(
        c,
        Component::MinCount(_)
            | Component::MaxCount(_)
            | Component::Datatype(_)
            | Component::NodeKind(_)
            | Component::MinLength(_)
            | Component::MaxLength(_)
            | Component::Pattern { .. }
            | Component::Class(_)
            | Component::ClassIn(_)
            | Component::Equals(_)
            | Component::Disjoint(_)
            | Component::SubsetOf(_)
            | Component::HasValue(_)
            | Component::In(_)
            | Component::UniqueLang
    )
}

/// A leaf property only needs the focus when reporting. Siblings share
/// the same dictionary read.
#[derive(Clone, Copy)]
enum Focus<'f> {
    Known(&'f Term, Option<Id>),
    Indexed(Id, &'f OnceCell<Term>),
}

impl<'f> Focus<'f> {
    fn term(self, g: &GraphView) -> &'f Term {
        match self {
            Self::Known(term, _) => term,
            Self::Indexed(id, term) => term.get_or_init(|| g.term_of(id)),
        }
    }
}

/// A node shape borrows its focus as its sole value. A property shape
/// starts with path results. The id form comes from the compiled-path walk and lets
/// the id-capable constraint arms check values without materialising terms.
/// [`ValueNodes::materialize`] converts ids in order on first use by a term-level arm.
enum ValueNodes<'f> {
    Focus(&'f Term),
    Terms(Vec<Term>),
    Ids(Vec<Id>),
}

impl ValueNodes<'_> {
    fn from_path(path: &PathIds, ranges: &mut PredicateRanges, id: Id) -> Self {
        #[cfg(test)]
        IDFAST_WALKS.with(|c| c.set(c.get() + 1));
        Self::Ids(path.values_ids(ranges, id))
    }

    /// Each value on its own.
    fn split(&self) -> Vec<Self> {
        match self {
            Self::Focus(f) => vec![Self::Focus(f)],
            Self::Terms(terms) => terms.iter().map(|t| Self::Terms(vec![t.clone()])).collect(),
            Self::Ids(ids) => ids.iter().map(|&id| Self::Ids(vec![id])).collect(),
        }
    }

    /// The Term form, converting from ids on first use (then cached in place).
    fn materialize(&mut self, g: &GraphView) -> &[Term] {
        if let ValueNodes::Ids(ids) = self {
            let terms = ids.iter().map(|&id| g.term_of(id)).collect();
            *self = ValueNodes::Terms(terms);
        }
        match self {
            ValueNodes::Focus(f) => std::slice::from_ref(*f),
            ValueNodes::Terms(v) => v,
            ValueNodes::Ids(_) => unreachable!("converted to Terms above"),
        }
    }
}

/// (sq-j9hls) The id-level `rdfs:subClassOf` closure of one class: the
/// class id plus every descendant present in the data dictionary. `order` keeps
/// the BFS discovery order (the `sh:targetClass` instance enumeration must match
/// the Term-level order exactly); `set` answers the per-value instance check.
/// Both are empty when the class term is absent from the dictionary (no data
/// triple can mention it, so it has no instances — exactly the Term-level
/// outcome).
struct ClassClosure {
    order: Vec<Id>,
    set: FxHashSet<Id>,
}

/// Properties common to every value of this constraint. In ByTypes mode
/// [`ShapesModel::by_types_nodes`] supplies more.
fn closed_base<'a>(
    shapes: &'a ShapesModel,
    sid: usize,
    ignored: &'a [Term],
    by_types: bool,
) -> Vec<&'a str> {
    #[cfg(test)]
    CLOSED_BASE_BUILDS.with(|n| n.set(n.get() + 1));
    let mut names: Vec<_> = ignored
        .iter()
        .filter_map(|t| match t {
            Term::NamedNode(n) => Some(n.as_str()),
            _ => None,
        })
        .collect();
    let shape = &shapes.shapes[sid];
    if by_types {
        names.push(crate::view::RDF_TYPE);
    } else {
        for &child in &shape.property_children {
            if let Some(Path::Predicate(p)) = &shapes.shapes[child].path {
                names.push(p);
            }
        }
    }
    names
}

/// How many shapes refer to each other on the call stack before
/// [`Validator::run_frames`] continues with frames on the heap.
const NATIVE_DEPTH: usize = 8;

/// How many `sh:memberShape` levels keep their `sh:detail` results.
const MAX_MEMBER_DETAILS: usize = 64;

thread_local! {
    /// How many [`conforms_node`] calls are active, one inside the other.
    static NESTED_CHECKS: Cell<usize> = const { Cell::new(0) };
}

/// The (focus, shape) pairs being validated, outermost first.
#[derive(Default)]
struct InProgress {
    pairs: Vec<(Term, usize)>,
    /// The position of each pair beyond [`Self::SCANNED`], by shape.
    deep: FxHashMap<usize, FxHashMap<Term, usize>>,
}

impl InProgress {
    /// A scan of this many pairs costs no more than a hash lookup.
    const SCANNED: usize = 32;

    fn position(&self, node: &Term, sid: usize) -> Option<usize> {
        self.pairs
            .iter()
            .take(Self::SCANNED)
            .position(|(n, s)| *s == sid && n == node)
            .or_else(|| self.deep.get(&sid)?.get(node).copied())
    }

    fn push(&mut self, node: Term, sid: usize) {
        if self.pairs.len() >= Self::SCANNED {
            let position = self.pairs.len();
            let by_node = self.deep.entry(sid).or_default();
            by_node.insert(node.clone(), position);
        }
        self.pairs.push((node, sid));
    }

    fn pop(&mut self) {
        let Some((node, sid)) = self.pairs.pop() else {
            return;
        };
        if self.pairs.len() >= Self::SCANNED {
            if let Some(by_node) = self.deep.get_mut(&sid) {
                by_node.remove(&node);
            }
        }
    }

    fn len(&self) -> usize {
        self.pairs.len()
    }

    fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

/// What the referring component needs from a nested check.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Conformance,
    /// The results themselves, as results of the referring shape.
    Results,
    /// The results for the `sh:detail` of a `sh:memberShape` result.
    MemberResults,
}

/// A nested check that a [`Frame`] waits for.
struct Request {
    sid: usize,
    focus: Term,
    focus_id: Option<Option<Id>>,
    wanted: Wanted,
}

/// The completed form of a [`Request`].
#[derive(Clone)]
struct Answer {
    outcome: Conformance,
    results: Vec<ValidationResult>,
    failures: Vec<Term>,
    reentry: usize,
}

/// The nested checks of the component that a [`Frame`] is evaluating.
#[derive(Default)]
struct Step {
    answers: FxHashMap<(usize, Term), Answer>,
    requests: Vec<Request>,
    requested: FxHashSet<(usize, Term)>,
    /// The shapes computed by `sh:nodeByExpression`, with the failures.
    #[cfg(feature = "shacl-af")]
    computed: Option<(ComputedShapes, Vec<Term>)>,
}

/// Each value node with the shapes that it has to conform to.
#[cfg(feature = "shacl-af")]
type ComputedShapes = Vec<(Term, Vec<usize>)>;

/// One [`Validator::validate_shape_at`] call kept on the heap. It evaluates one
/// component at a time. A component whose nested checks are not all
/// answered is evaluated again when they are, except that a nested
/// [`Wanted::Results`] check adds to the results of its caller directly.
struct Frame {
    request: Request,
    /// The focus id once the value nodes are known.
    ready: Option<Option<Id>>,
    /// The value nodes, or `None` for the focus itself.
    values: Option<ValueNodes<'static>>,
    next: usize,
    step: Step,
    waiting: std::vec::IntoIter<Request>,
    out: Vec<ValidationResult>,
    /// The number of results in `out` that belong to the callers.
    first_result: usize,
    failures: Vec<Term>,
    reentry: usize,
    member_depth: usize,
}

impl Frame {
    fn new(request: Request, member_depth: usize) -> Self {
        Self {
            request,
            ready: None,
            values: None,
            next: 0,
            step: Step::default(),
            waiting: Vec::new().into_iter(),
            out: Vec::new(),
            first_result: 0,
            failures: Vec::new(),
            reentry: usize::MAX,
            member_depth,
        }
    }
}

struct Validator<'a> {
    data: GraphView<'a>,
    ranges: PredicateRanges<'a>,
    shapes: &'a ShapesModel,
    severity: SeverityPolicy,
    limits: crate::limits::Limits,
    /// (focus, shape) pairs currently being validated — the recursion guard for
    /// cyclic sh:node / sh:property references (re-entry counts as conforming).
    stack: InProgress,
    /// Nested [`Self::validate_shape_at`] calls below the outermost one, and how
    /// many are allowed before [`Self::run_frames`] takes over.
    depth: usize,
    max_depth: usize,
    /// Set while [`Self::run_frames`] evaluates one step of a frame.
    step: Option<Step>,
    /// How many `sh:memberShape` checks enclose the current one.
    member_depth: usize,
    /// Conformance memo, indexed by shape id. Stores only completed checks
    /// independent of the call stack. See [`Self::conforms_at`].
    memo: Vec<FxHashMap<Term, Conformance>>,
    /// The lowest stack depth the recursion guard re-entered since the current
    /// `conforms` frame was pushed (`usize::MAX` = none). A frame may be
    /// memoised only if no re-entry pointed BELOW it.
    min_reentry: usize,
    /// Compiled `sh:pattern` regexes, keyed by `source\0flags`. `Rc`-shared —
    /// handing a CLONE of a `regex::Regex` to each focus node gives every clone a
    /// fresh, EMPTY cache pool, so each `is_match` rebuilt the lazy-DFA cache from
    /// scratch (the profiled `Pool::get_slow → create_cache` hot spot on the
    /// `datatype_range` workload); sharing one `Regex` through an `Rc` keeps its
    /// warm cache pool across all focus nodes. (sq-7d3dj.33.4)
    regexes: FxHashMap<String, Option<Rc<regex::Regex>>>,
    /// (sq-vg3y) Per-shape target-node cache for `sh:uniqueValuesFor`
    /// (the constraint needs every target node of the shape, but is evaluated once
    /// per focus node — compute the target scan once).
    uvf_targets: FxHashMap<usize, Vec<Term>>,
    /// Each numeric `sh:min/max{In,Ex}clusive` bound, read once per run and keyed by
    /// `(shape id, component index)`; `None` for a non-numeric bound.
    num_bounds: FxHashMap<(usize, usize), Option<Rc<NumBound>>>,
    /// (sq-lz99x) Non-fatal author-time diagnostics for constraints
    /// that were SKIPPED because they could not be evaluated (currently: an
    /// uncompilable `sh:pattern` regex). De-duplicated per (shape, pattern, flags)
    /// so a skip is reported once, not once per value/focus node.
    diagnostics: Vec<ShapeDiagnostic>,
    /// (sq-pb0wm) The per-constraint-statement RDF-1.2 reified-annotation
    /// override active for the component CURRENTLY being evaluated, set by
    /// `validate_shape` around each `eval_component` call. `result()` reads it to
    /// apply a per-occurrence `sh:message` / `sh:severity` (SHACL 1.2). `None` when
    /// the current constraint carries no annotation (the common case).
    active_meta: Option<ComponentMeta>,
    /// (sq-7d3dj.33.1) Batched `sh:sparql` results, keyed by
    /// `(shape id, sparql-constraint index)` → (focus node → its results). Primed
    /// by [`Validator::prime_sparql_batch`] once per targeted shape (over ALL its
    /// focus nodes in one execution) and drained per focus by
    /// [`Validator::eval_sparql`], replacing the O(N_focus)-query per-focus loop.
    /// A `(sid, idx)` absent here (a non-batchable constraint, or a shape validated
    /// outside the top-level targeted loop) falls back to the per-focus path.
    sparql_batch: FxHashMap<(usize, usize), SparqlBatch>,
    /// (sq-7d3dj.33.5) Pre-computed node-expression value-node map.
    /// Set to `Some((sid, map))` by [`validate_graph`] before iterating over a
    /// shape's focus nodes when the shape carries `sh:values [ sh:select … ]` /
    /// `[ sh:sparqlExpr … ]`, then cleared to `None` after the loop. This allows
    /// [`validate_shape`] to drain from the pre-computed map instead of re-running
    /// the SPARQL query per focus node (the O(N_focus) root cause).
    node_expr_cache: Option<(usize, FxHashMap<Term, Vec<Term>>)>,
    /// (sq-7d3dj.33.4) Per-shape compiled id-level paths (index = shape
    /// id; `None` = the shape has no `sh:path`). Compiled once per validation run
    /// so the per-focus walk never re-hashes a predicate IRI string.
    compiled_paths: Vec<Option<PathIds>>,
    /// (sq-7d3dj.33.4) Id-keyed layer over [`Self::memo`]: `(focus id,
    /// shape) → Conformance`, so the hot `sh:node` route (`conforms_id`)
    /// resolves a memo hit from a u32 hash without materialising the focus term.
    /// An entry is stored ONLY when the Term-keyed memo stored one (the same
    /// context-free rule — see [`Validator::conforms`]).
    memo_ids: Vec<FxHashMap<Id, Conformance>>,
    /// (sq-j9hls) Predicate ids of `rdf:type` / `rdfs:subClassOf` in
    /// the data dictionary (`None` = absent → no typed instances / no subclass
    /// edges), resolved once so the id-level class-instance checks and the
    /// `sh:targetClass` enumeration never re-hash the two IRIs.
    rdf_type_id: Option<Id>,
    subclass_of_id: Option<Id>,
    /// (sq-j9hls) Per-class id-level subclass closures, cached per
    /// class TERM (a shape set names few distinct classes; each closure is built
    /// once per validation run and shared by every focus/value check against it).
    class_closures: FxHashMap<Term, Rc<ClassClosure>>,
    /// (sq-j9hls) Compiled id-level COMPARAND paths (`sh:equals` /
    /// `sh:disjoint` / `sh:lessThan(OrEquals)` / `sh:subsetOf`), indexed by shape
    /// id and keyed by component index — compiled once per validation run exactly
    /// like [`Self::compiled_paths`], so the per-focus comparand walk never
    /// re-hashes a predicate IRI string.
    compiled_comparands: Vec<FxHashMap<usize, PathIds>>,
    /// (sq-j9hls) Dictionary ids of shapes-graph constants
    /// (`sh:hasValue`), memoised per term (`None` = absent
    /// from the data dictionary — such a constant can exactly-equal no data id).
    term_ids: FxHashMap<Term, Option<Id>>,
    /// The data ids of each `sh:in` list, keyed by `(shape id, component index)`.
    in_lists: FxHashMap<(usize, usize), Rc<FxHashSet<Id>>>,
    /// The current top-level shape selected just one distinct focus.
    single_focus: bool,
    /// Fixed closed shapes share allowed predicate IDs within this data dictionary.
    closed: FxHashMap<(usize, usize), FxHashSet<Id>>,
}

impl<'a> Validator<'a> {
    /// (sq-7d3dj.33.4) The one construction site (was triplicated across
    /// `validate_graph` / `count_focus_nodes` / `conforms_node`): builds the empty
    /// caches and eagerly compiles every shape's `sh:path` to its id-level form
    /// (cheap — shapes graphs are small; the data graph never mutates under `'a`).
    fn new(data: &'a Graph, shapes: &'a ShapesModel, severity: SeverityPolicy) -> Self {
        let view = GraphView::new(data);
        let compiled_paths = shapes
            .shapes
            .iter()
            .map(|s| s.path.as_ref().map(|p| p.compile(&view)))
            .collect();
        // (sq-j9hls) Comparand paths, compiled under the same cheap
        // eager rule as `compiled_paths` (shapes graphs are small).
        let compiled_comparands = shapes
            .shapes
            .iter()
            .map(|s| {
                let mut m = FxHashMap::default();
                for (i, c) in s.components.iter().enumerate() {
                    if let Component::Equals(p)
                    | Component::Disjoint(p)
                    | Component::LessThan(p)
                    | Component::LessThanOrEquals(p)
                    | Component::SubsetOf(p) = c
                    {
                        m.insert(i, p.compile(&view));
                    }
                }
                m
            })
            .collect();
        Validator {
            data: view,
            ranges: PredicateRanges::new(data, 0),
            shapes,
            severity,
            limits: crate::functions::limits(),
            stack: InProgress::default(),
            depth: 0,
            #[cfg(not(test))]
            max_depth: NATIVE_DEPTH,
            #[cfg(test)]
            max_depth: FORCE_NATIVE_DEPTH.with(Cell::get).unwrap_or(NATIVE_DEPTH),
            step: None,
            member_depth: 0,
            memo: vec![FxHashMap::default(); shapes.shapes.len()],
            min_reentry: usize::MAX,
            regexes: FxHashMap::default(),
            uvf_targets: FxHashMap::default(),
            num_bounds: FxHashMap::default(),
            diagnostics: Vec::new(),
            active_meta: None,
            sparql_batch: FxHashMap::default(),
            node_expr_cache: None,
            compiled_paths,
            memo_ids: vec![FxHashMap::default(); shapes.shapes.len()],
            rdf_type_id: view.pred_id(crate::view::RDF_TYPE),
            subclass_of_id: view.pred_id(crate::view::RDFS_SUBCLASS_OF),
            class_closures: FxHashMap::default(),
            compiled_comparands,
            term_ids: FxHashMap::default(),
            in_lists: FxHashMap::default(),
            single_focus: false,
            closed: FxHashMap::default(),
        }
    }

    fn focus_nodes(&mut self, sid: usize) -> Vec<Term> {
        self.select_targets(sid).materialize(&self.data).0
    }

    /// The focus nodes selected by shape `sid`'s targets, deduplicated. Takes `sid`
    /// (not a `&Shape`) and `&mut self` because the SHACL-1.2 `sh:targetWhere`
    /// target evaluates conformance through the validator (which mutates the
    /// conformance memo/stack), and the SPARQL-valued target runs a query.
    fn select_targets(&mut self, sid: usize) -> Targets {
        let targets = &self.shapes.shapes[sid].targets;
        let mut out = Vec::new();
        for t in targets {
            let ids = match t {
                Target::Class(c) | Target::ImplicitClass(c) => {
                    #[cfg(test)]
                    if FORCE_NO_IDFAST.with(Cell::get) {
                        out.extend(self.data.instances_of(c));
                        continue;
                    }
                    self.instance_ids(c)
                }
                Target::SubjectsOf(p) | Target::ObjectsOf(p) => {
                    let subjects = matches!(t, Target::SubjectsOf(_));
                    #[cfg(test)]
                    if FORCE_NO_IDFAST.with(Cell::get) {
                        out.extend(if subjects {
                            self.data.subjects_of(p)
                        } else {
                            self.data.objects_of(p)
                        });
                        continue;
                    }
                    let Some(pid) = self.data.pred_id(p) else {
                        continue;
                    };
                    // Use the same permutation as GraphView::triples to keep
                    // first-seen order, projecting only the requested column.
                    let col = if subjects { 0 } else { 2 };
                    let scan = self.data.graph().store().scan(&[None, Some(pid), None]);
                    crate::view::dedup_ids(scan.rows.iter().map(|r| scan.to_spo(r)[col]))
                }
                Target::Node(n) => {
                    out.push(n.clone());
                    continue;
                }
                Target::Where(inner) => {
                    out.extend(self.target_where_nodes(*inner));
                    continue;
                }
                Target::Sparql(idx) => {
                    let shape = &self.shapes.shapes[sid].node;
                    out.extend(self.computed(*idx, shape));
                    continue;
                }
            };
            if targets.len() == 1 {
                return Targets::Indexed(ids);
            }
            out.extend(ids.into_iter().map(|id| self.data.term_of(id)));
        }
        Targets::Terms(crate::view::dedup(out))
    }

    /// (sq-rnkdh) The `sh:targetWhere` focus nodes: every node that
    /// appears in the data graph (as a subject OR object of any triple) and
    /// CONFORMS to the inline shape `inner`. This mirrors the SHACL-1.2 target
    /// definition ("all nodes from the data graph that conform to the given
    /// shape"); a node that appears only as a predicate is not a focus candidate.
    fn target_where_nodes(&mut self, inner: usize) -> Vec<Term> {
        let mut nodes = self.data.nodes();
        nodes.retain(|n| self.conforms(n, inner) == Conformance::Conforms);
        nodes
    }

    /// (sq-rnkdh) SHACL 1.2 `sh:shape` data-graph targets: for every
    /// triple `?n sh:shape ?S` in the DATA graph, `?n` is validated against the
    /// shape `?S` (resolved in the shapes model — a shape not present in the model
    /// is skipped). This is the data-driven dual of `sh:targetNode`: the link lives
    /// in the data graph, so it is discovered here (not as a per-shape `Target`).
    fn validate_data_shape_targets(
        &mut self,
        shapes: &ShapesModel,
        out: &mut Vec<ValidationResult>,
    ) {
        for [focus, _, shape_node] in self.data.triples(None, Some(&sh("shape")), None) {
            if let Some(sid) = shapes.by_node(&shape_node) {
                self.validate_shape(sid, &focus, out);
            }
        }
    }

    /// Checks `node` against `shape` under the validator's severity policy.
    /// Completed checks are memoised per `(focus, shape)` pair — shared shapes reached
    /// through several routes (sh:and members, a sh:node target re-visited per
    /// value, …) validate once.
    ///
    /// # Memoisation under the recursion guard
    ///
    /// Re-entry of an in-progress `(node, shape)` pair counts as conforming
    /// (recursion is undefined in SHACL), which makes a frame's result depend
    /// on the *stack it ran under* whenever a re-entry escaped below it. The
    /// rule that keeps the memo sound: track the LOWEST stack depth any guard
    /// hit pointed at (`min_reentry`) and store a frame's result only when no
    /// re-entry pointed below that frame. A frame that closes its own cycle
    /// (re-entry at exactly its depth) is still memoisable — re-running it
    /// from an empty stack reproduces the same self-referential assumption.
    fn conforms(&mut self, node: &Term, sid: usize) -> Conformance {
        self.conforms_at(node, None, sid)
    }

    fn has_shape_conditions(&self, sid: usize) -> bool {
        // Shape-owned conditions are a SHACL 1.2 feature. Rule-owned conditions
        // are evaluated separately by the rule executors.
        matches!(self.severity, SeverityPolicy::Shacl12)
            && !self.shapes.shapes[sid].conditions.is_empty()
    }

    fn meets_conditions(
        &mut self,
        conditions: &[usize],
        focus: &Term,
        focus_id: Option<Option<Id>>,
    ) -> bool {
        count_conforming(
            conditions
                .iter()
                .map(|&condition| self.conforms_at(focus, focus_id, condition)),
        ) == Some(conditions.len())
    }

    /// (sq-7d3dj.33.4) [`Self::conforms`] with an optional focus-id hint
    /// forwarded to [`Self::validate_shape_at`] (see there); the recursion-guard /
    /// memo logic is unchanged.
    fn conforms_at(&mut self, node: &Term, node_id: Option<Option<Id>>, sid: usize) -> Conformance {
        if let Some(i) = self.stack.position(node, sid) {
            // Recursive re-entry: treat as conforming, and record how deep the
            // cycle reaches so the frames above it skip the memo.
            self.min_reentry = self.min_reentry.min(i);
            return Conformance::Conforms;
        }
        if let Some(&cached) = self.memo[sid].get(node) {
            return cached;
        }
        if self.step.is_some() {
            return match self.answer(sid, node, node_id, Wanted::Conformance) {
                Some(answer) => answer.outcome,
                None => Conformance::Failed,
            };
        }
        let depth = self.stack.len();
        let saved = std::mem::replace(&mut self.min_reentry, usize::MAX);
        self.stack.push(node.clone(), sid);
        let mut tmp = Vec::new();
        let failures_before = crate::functions::failure_count();
        self.validate_nested(sid, node, node_id, &mut tmp);
        self.stack.pop();
        // Propagate cycle reach to the enclosing frame.
        let reentry = self.min_reentry;
        self.min_reentry = saved.min(reentry);
        let failed = crate::functions::failure_count() != failures_before;
        self.conclude(sid, node, depth, reentry, failed, &tmp)
    }

    /// The outcome of a completed check, memoised unless it depends on an
    /// enclosing one. `depth` is the guard depth of the check itself.
    fn conclude(
        &mut self,
        sid: usize,
        node: &Term,
        depth: usize,
        reentry: usize,
        failed: bool,
        results: &[ValidationResult],
    ) -> Conformance {
        if failed {
            return Conformance::Failed;
        }
        let outcome = if self
            .severity
            .conforms(results, self.shapes.conformance_disallows())
        {
            Conformance::Conforms
        } else {
            Conformance::Nonconforming
        };
        if reentry >= depth {
            self.memo[sid].insert(node.clone(), outcome);
        }
        outcome
    }

    /// (sq-7d3dj.33.4) Id-keyed [`Self::conforms`] — the hot `sh:node`
    /// route. A [`Self::memo_ids`] hit answers from a u32 hash with NO term
    /// materialisation; a miss materialises the term once, runs the Term-level
    /// `conforms` (which owns the recursion guard + memo rule), and mirrors the
    /// verdict into `memo_ids` ONLY when the Term-keyed memo stored it — the same
    /// context-free rule, so the two memos never disagree.
    fn conforms_id(&mut self, id: Id, sid: usize) -> Conformance {
        if let Some(&cached) = self.memo_ids[sid].get(&id) {
            return cached;
        }
        let term = self.data.term_of(id);
        let outcome = self.conforms_at(&term, Some(Some(id)), sid);
        if let Some(&cached) = self.memo[sid].get(&term) {
            self.memo_ids[sid].insert(id, cached);
        }
        outcome
    }

    // ---- extended id-level surfaces (sq-j9hls) -------------------------

    /// The cached id-level subclass closure of `class` (see [`ClassClosure`]).
    /// BFS over `subject_ids(rdfs:subClassOf, c)` — the same scans, in the same
    /// order, as the Term-level [`GraphView::subclass_closure`], so the closure
    /// contains exactly the ids of that walk's terms in the same discovery order.
    fn class_closure(&mut self, class: &Term) -> Rc<ClassClosure> {
        if let Some(c) = self.class_closures.get(class) {
            return Rc::clone(c);
        }
        let mut order = Vec::new();
        let mut set = FxHashSet::default();
        if let Some(cid) = self.data.id_of(class) {
            order.push(cid);
            set.insert(cid);
            if let Some(sub_p) = self.subclass_of_id {
                let mut i = 0;
                while i < order.len() {
                    let c = order[i];
                    i += 1;
                    for sub in self.data.subject_ids(sub_p, c) {
                        if set.insert(sub) {
                            order.push(sub);
                        }
                    }
                }
            }
        }
        let rc = Rc::new(ClassClosure { order, set });
        self.class_closures.insert(class.clone(), Rc::clone(&rc));
        rc
    }

    /// Id twin of the [`GraphView::is_instance_of`] decision: `v` is a SHACL
    /// instance iff one of its `rdf:type` ids is in the class's subclass-closure
    /// set — the same reachability relation the Term-level upward superclass walk
    /// decides, answered set-side (closure cached per class). A literal / absent
    /// / type-less `v` has no `rdf:type` triples, so it is not an instance —
    /// exactly the Term-level outcome.
    fn instance_in_closure(&self, v: Id, closure: &ClassClosure) -> bool {
        if closure.set.is_empty() {
            return false;
        }
        let Some(tp) = self.rdf_type_id else {
            return false;
        };
        self.data
            .object_ids(v, tp)
            .any(|t| closure.set.contains(&t))
    }

    /// The same BFS class order and first-seen subject order as
    /// [`GraphView::instances_of`], without materialising terms.
    fn instance_ids(&mut self, class: &Term) -> Vec<Id> {
        let Some(tp) = self.rdf_type_id else {
            // No rdf:type triple exists, so no class has instances.
            return Vec::new();
        };
        tick_idfast_ext();
        let closure = self.class_closure(class);
        // A single (rdf:type, class) scan has distinct subjects in an RDF
        // graph. Across subclasses a subject can have multiple matching types.
        if let [c] = closure.order.as_slice() {
            return self.data.subject_ids(tp, *c).collect();
        }
        crate::view::dedup_ids(
            closure
                .order
                .iter()
                .flat_map(|&c| self.data.subject_ids(tp, c)),
        )
    }

    /// The dictionary id of value node `v` under a RESOLVED focus id: the focus's
    /// own id when `v` IS the focus (the no-path node-shape case — no re-hash),
    /// else one dictionary hash. `None` = absent from the data graph (the term
    /// can match no triple — every graph-scan decision is vacuously empty, which
    /// is exactly what the Term-level scans decide for it).
    fn value_id(&self, focus: &Term, fid: Id, v: &Term) -> Option<Id> {
        if v == focus {
            Some(fid)
        } else {
            self.data.id_of(v)
        }
    }

    /// The comparand path's value-node ids for focus id `fid`, via the per-run
    /// compiled comparand of `(sid, comp_idx)` (present for every comparand
    /// component — compiled eagerly in [`Self::new`]).
    fn comparand_values_ids(&mut self, sid: usize, comp_idx: usize, fid: Id) -> Vec<Id> {
        self.compiled_comparands[sid]
            .get(&comp_idx)
            .expect("comparand path compiled in Validator::new")
            .values_ids(&mut self.ranges, fid)
    }

    /// The comparand path's value nodes as TERMS: the id-level walk +
    /// materialisation when the focus id is resolved (both routes materialise
    /// through the same dictionary and the compiled walk mirrors `Path::values`
    /// order exactly, so the vectors are identical), else the Term-level walk.
    fn comparand_terms(
        &mut self,
        sid: usize,
        comp_idx: usize,
        fid: Option<Id>,
        p: &Path,
        focus: &Term,
    ) -> Vec<Term> {
        match fid {
            Some(f) => {
                tick_idfast_ext();
                self.comparand_values_ids(sid, comp_idx, f)
                    .into_iter()
                    .map(|id| self.data.term_of(id))
                    .collect()
            }
            None => p.values(&self.data, focus),
        }
    }

    /// The memoised dictionary id of a shapes-graph constant term.
    fn term_id(&mut self, t: &Term) -> Option<Id> {
        if let Some(&id) = self.term_ids.get(t) {
            return id;
        }
        let id = self.data.id_of(t);
        self.term_ids.insert(t.clone(), id);
        id
    }

    /// Id twin of the `sh:hasValue` membership check: does any id in `ids` denote `t`?
    /// SHACL membership is RDF-term equality, which is id equality (the dictionary is
    /// injective; a `t` absent from the dictionary equals no data id).
    fn equal_value_ids(&mut self, ids: &[Id], t: &Term) -> bool {
        self.term_id(t).is_some_and(|tid| ids.contains(&tid))
    }

    /// The data ids of the members of an `sh:in` list. Membership is RDF-term equality,
    /// so id equality.
    fn in_list_ids(&mut self, sid: usize, comp_idx: usize, list: &[Term]) -> Rc<FxHashSet<Id>> {
        let data = self.data;
        let ids = self.in_lists.entry((sid, comp_idx));
        Rc::clone(
            ids.or_insert_with(|| Rc::new(list.iter().filter_map(|m| data.id_of(m)).collect())),
        )
    }

    /// For fixed closed shapes, materialize terms only for disallowed pairs.
    fn closed_scan_id(
        &self,
        sid: usize,
        focus: &Term,
        v: Id,
        allowed: &FxHashSet<Id>,
        out: &mut Vec<ValidationResult>,
    ) {
        let scan = self.data.graph().store().scan(&[Some(v), None, None]);
        for row in scan.rows.iter() {
            let [_, pid, oid] = scan.to_spo(row);
            if allowed.contains(&pid) {
                continue;
            }
            if let Term::NamedNode(p) = self.data.term_of(pid) {
                out.push(self.closed_result(sid, focus, p, self.data.term_of(oid)));
            }
        }
    }

    fn closed_result(
        &self,
        sid: usize,
        focus: &Term,
        p: oxrdf::NamedNode,
        object: Term,
    ) -> ValidationResult {
        let mut result = self.result(
            sid,
            focus,
            Some(object),
            "ClosedConstraintComponent",
            format!("Predicate <{}> is not allowed (closed shape)", p.as_str()),
        );
        result.path = Some(Path::Predicate(p.into_string()));
        result
    }

    /// (sq-f8gu) Validate `node` against shape `sid` and RETURN the
    /// results produced (rather than the `conforms` boolean), under the same
    /// recursion guard. Used to collect `sh:memberShape` per-member `sh:detail`
    /// sub-results. Re-entry of an in-progress `(node, shape)` pair yields no
    /// results (the cycle is treated as conforming, exactly as `conforms` does),
    /// so a cyclic member never recurses unboundedly.
    fn member_details(&mut self, node: &Term, sid: usize) -> Vec<ValidationResult> {
        if self.stack.position(node, sid).is_some() {
            return Vec::new();
        }
        if self.step.is_some() {
            return self
                .answer(sid, node, None, Wanted::MemberResults)
                .map_or_else(Vec::new, |answer| answer.results);
        }
        self.stack.push(node.clone(), sid);
        self.member_depth += 1;
        let mut tmp = Vec::new();
        self.validate_nested(sid, node, None, &mut tmp);
        self.member_depth -= 1;
        self.stack.pop();
        tmp
    }

    fn validate_shape(&mut self, sid: usize, focus: &Term, out: &mut Vec<ValidationResult>) {
        self.validate_shape_at(sid, focus, None, out);
    }

    /// The answer to a nested check of the current [`Step`], or `None` after noting
    /// that the step needs it.
    fn answer(
        &mut self,
        sid: usize,
        node: &Term,
        node_id: Option<Option<Id>>,
        wanted: Wanted,
    ) -> Option<Answer> {
        let step = self.step.as_mut()?;
        let key = (sid, node.clone());
        let Some(answer) = step.answers.get(&key) else {
            if step.requested.insert(key) {
                step.requests.push(Request {
                    sid,
                    focus: node.clone(),
                    focus_id: node_id,
                    wanted,
                });
            }
            return None;
        };
        self.min_reentry = self.min_reentry.min(answer.reentry);
        for failure in &answer.failures {
            crate::functions::record_failure(failure);
        }
        Some(answer.clone())
    }

    /// [`Self::validate_shape_at`] with every nested check on the heap. The
    /// results, their order and the memo are the same.
    fn run_frames(
        &mut self,
        sid: usize,
        focus: &Term,
        focus_id: Option<Option<Id>>,
        out: &mut Vec<ValidationResult>,
    ) {
        let caller_meta = self.active_meta.take();
        let caller_reentry = self.min_reentry;
        let caller_member_depth = self.member_depth;
        let root = Request {
            sid,
            focus: focus.clone(),
            focus_id,
            wanted: Wanted::Results,
        };
        let mut frame = Frame::new(root, caller_member_depth);
        // The limits count the results that the caller already has.
        frame.out = std::mem::take(out);
        frame.first_result = frame.out.len();
        let mut callers: Vec<Frame> = Vec::new();
        loop {
            if let Some(request) = frame.waiting.next() {
                if request.wanted == Wanted::Conformance
                    && self.memo[request.sid].contains_key(&request.focus)
                {
                    continue;
                }
                let member_depth =
                    frame.member_depth + usize::from(request.wanted == Wanted::MemberResults);
                self.stack.push(request.focus.clone(), request.sid);
                let mut nested = Frame::new(request, member_depth);
                if nested.request.wanted == Wanted::Results {
                    nested.out = std::mem::take(&mut frame.out);
                    nested.first_result = nested.out.len();
                }
                callers.push(std::mem::replace(&mut frame, nested));
                continue;
            }
            if !self.run_step(&mut frame) {
                continue;
            }
            let Some(caller) = callers.pop() else {
                break;
            };
            let mut done = std::mem::replace(&mut frame, caller);
            self.stack.pop();
            let failed = !done.failures.is_empty();
            let Request {
                sid, focus, wanted, ..
            } = done.request;
            if wanted == Wanted::Results {
                if failed {
                    done.out.truncate(done.first_result);
                }
                frame.out = done.out;
                frame.failures.append(&mut done.failures);
                frame.reentry = frame.reentry.min(done.reentry);
                continue;
            }
            let depth = self.stack.len();
            let (outcome, results) = match wanted {
                Wanted::Conformance => (
                    self.conclude(sid, &focus, depth, done.reentry, failed, &done.out),
                    Vec::new(),
                ),
                _ => (Conformance::Conforms, done.out),
            };
            let answer = Answer {
                outcome,
                results,
                failures: done.failures,
                reentry: done.reentry,
            };
            frame.step.answers.insert((sid, focus), answer);
        }
        self.active_meta = caller_meta;
        self.min_reentry = caller_reentry.min(frame.reentry);
        self.member_depth = caller_member_depth;
        for failure in &frame.failures {
            crate::functions::record_failure(failure);
        }
        *out = frame.out;
    }

    /// Finds the value nodes of `frame` or evaluates its next component. Returns
    /// true when the frame is complete.
    fn run_step(&mut self, frame: &mut Frame) -> bool {
        let Request {
            sid,
            focus,
            focus_id,
            ..
        } = &frame.request;
        self.step = Some(std::mem::take(&mut frame.step));
        self.min_reentry = usize::MAX;
        self.member_depth = frame.member_depth;
        let kept = frame.out.len();
        let mut applies = true;
        let evaluates = frame.ready.is_some();
        let (values, failures) = crate::functions::capture_failures(|| match frame.ready {
            Some(fid) => {
                let mut values = frame.values.take().unwrap_or(ValueNodes::Focus(focus));
                if frame.next < self.shapes.shapes[*sid].components.len() {
                    self.eval_occurrence(*sid, focus, fid, frame.next, &mut values, &mut frame.out);
                }
                values
            }
            None => match self.value_nodes(*sid, focus, *focus_id, kept) {
                Some((fid, values)) => {
                    frame.ready = Some(fid);
                    values
                }
                None => {
                    applies = false;
                    ValueNodes::Focus(focus)
                }
            },
        });
        frame.values = match values {
            ValueNodes::Focus(_) => None,
            ValueNodes::Terms(terms) => Some(ValueNodes::Terms(terms)),
            ValueNodes::Ids(ids) => Some(ValueNodes::Ids(ids)),
        };
        let mut step = self.step.take().unwrap_or_default();
        let repeats = step.requests.iter().any(|r| r.wanted != Wanted::Results);
        if repeats {
            frame.out.truncate(kept);
            frame.waiting = std::mem::take(&mut step.requests).into_iter();
            step.requested.clear();
            frame.step = step;
            return false;
        }
        frame.waiting = step.requests.into_iter();
        frame.failures.extend(failures);
        frame.reentry = frame.reentry.min(self.min_reentry);
        frame.next += usize::from(evaluates);
        let last = self.shapes.shapes[*sid].components.len();
        !applies || (frame.next >= last && frame.waiting.len() == 0)
    }

    /// [`Self::validate_shape_at`] for a shape that another one refers to.
    fn validate_nested(
        &mut self,
        sid: usize,
        focus: &Term,
        focus_id: Option<Option<Id>>,
        out: &mut Vec<ValidationResult>,
    ) {
        if self.depth >= self.max_depth {
            return self.run_frames(sid, focus, focus_id, out);
        }
        self.depth += 1;
        self.validate_shape_at(sid, focus, focus_id, out);
        self.depth -= 1;
    }

    /// (sq-7d3dj.33.4) [`Self::validate_shape`] with an optional focus-id
    /// hint: `Some(fid)` means the caller already resolved `focus` against the data
    /// dictionary (`fid = None` ⇒ absent). With a resolved id, value nodes are
    /// computed by the compiled id-level path walk and the id-capable constraint
    /// arms in [`Self::eval_component`] skip Term materialisation entirely; when
    /// the focus is absent from the data graph (or the hint says so), everything
    /// falls back to the original Term-level route unchanged.
    fn validate_shape_at(
        &mut self,
        sid: usize,
        focus: &Term,
        focus_id: Option<Option<Id>>,
        out: &mut Vec<ValidationResult>,
    ) {
        // Read the model through the validator's own `&'a` reference — independent
        // of the `&mut self` below, so the previous per-focus-node deep clones of
        // `components` / `component_meta` are gone. (sq-7d3dj.33.4)
        let shapes: &'a ShapesModel = self.shapes;
        let shape = &shapes.shapes[sid];
        // (sq-1jemy) Make nested shape evaluation TRANSPARENT to the
        // caller's per-statement annotation override. Every recursing composite
        // (`sh:node` / `sh:not` / `sh:and|or|xone` / qualified / member /
        // reifier-shape / `sh:property`) re-enters this function via
        // `conforms*()` / `validate_shape*()`, and the component loop below
        // resets `self.active_meta` per component — which used to CLOBBER the
        // outer occurrence's `{| sh:message |}` / `{| sh:severity |}` override
        // to `None` before the composite arm's `result()` read it (a silent
        // no-op). Saving the caller's meta here (take: the nested frame starts
        // clean, so an outer override can never leak INTO nested results — those
        // carry the nested shape's own metas) and restoring it on exit lets
        // the override survive the recursion for the composite's OWN result.
        let caller_meta = self.active_meta.take();
        if let Some((fid, mut values)) = self.value_nodes(sid, focus, focus_id, out.len()) {
            for i in 0..shape.components.len() {
                self.eval_occurrence(sid, focus, fid, i, &mut values, out);
            }
        }
        // (sq-1jemy) Hand the caller's per-statement override back
        // (see the take() above): the composite arm that recursed into this
        // frame reads it in `result()` after we return.
        self.active_meta = caller_meta;
    }

    /// Whether a value of `focus` violates shape `sid`, whose constraints each look at one
    /// value at a time, except `sh:hasValue`.
    fn violates_a_value_check(&mut self, sid: usize, focus: &Term) -> bool {
        let shapes: &'a ShapesModel = self.shapes;
        let Some((fid, mut values)) = self.value_nodes(sid, focus, None, 0) else {
            return false;
        };
        let mut single = values.split();
        let mut results = Vec::new();
        let components = shapes.shapes[sid].components.iter().enumerate();
        for (i, component) in components {
            let together = matches!(component, Component::HasValue(_));
            let groups = if together {
                std::slice::from_mut(&mut values)
            } else {
                &mut single[..]
            };
            for group in groups {
                self.eval_occurrence(sid, focus, fid, i, group, &mut results);
                if !results.is_empty() {
                    return true;
                }
            }
        }
        false
    }

    /// The id of `focus` in the data and the value nodes of shape `sid`, or `None`
    /// when the shape does not apply to `focus`, or when a limit stops the validation
    /// with this many `results`.
    #[allow(clippy::type_complexity)]
    fn value_nodes<'f>(
        &mut self,
        sid: usize,
        focus: &'f Term,
        focus_id: Option<Option<Id>>,
        results: usize,
    ) -> Option<(Option<Id>, ValueNodes<'f>)> {
        let shapes: &'a ShapesModel = self.shapes;
        let shape = &shapes.shapes[sid];
        #[cfg(test)]
        let focus_id = if FORCE_NO_IDFAST.with(Cell::get) {
            Some(None) // pretend the focus is unresolved → full Term-level route
        } else {
            focus_id
        };
        if shape.deactivated || self.limits.stopped(results) {
            return None;
        }
        // The focus node's dictionary id, resolved AT MOST ONCE per (shape, focus)
        // validation (the Term-level route paid one dictionary hash per graph
        // lookup instead). `None` = absent from the data graph.
        let fid: Option<Id> = match focus_id {
            Some(f) => f,
            None => {
                #[cfg(test)]
                FOCUS_LOOKUPS.with(|c| c.set(c.get() + 1));
                self.data.id_of(focus)
            }
        };
        if shape
            .deactivated_expr
            .is_some_and(|idx| self.is_true_for(idx, focus))
        {
            return None;
        }
        if self.has_shape_conditions(sid)
            && !self.meets_conditions(&shape.conditions, focus, Some(fid))
        {
            return None;
        }
        let mut values = match &shape.path {
            Some(path) => match (&self.compiled_paths[sid], fid) {
                (Some(pids), Some(f)) => ValueNodes::from_path(pids, &mut self.ranges, f),
                _ => ValueNodes::Terms(path.values(&self.data, focus)),
            },
            None => ValueNodes::Focus(focus),
        };
        if has_value_overrides(shape) {
            let mut terms = values.materialize(&self.data).to_vec();
            if let Some(idx) = shape.value_expr {
                let cached = self.node_expr_cache.as_ref().and_then(|(csid, map)| {
                    (*csid == sid).then(|| map.get(focus).cloned()).flatten()
                });
                terms.extend(cached.unwrap_or_else(|| self.computed(idx, focus)));
            }
            terms.extend(shape.value_constant.iter().cloned());
            if terms.is_empty() {
                terms.extend(shape.default_constant.iter().cloned());
                if let Some(idx) = shape.default_expr {
                    terms.extend(self.computed(idx, focus));
                }
            }
            values = ValueNodes::Terms(crate::view::dedup(terms));
        }
        Some((fid, values))
    }

    /// The output nodes of the expression at index `idx` of the model. The expression can
    /// check other shapes, so it runs outside the frame of its caller.
    #[inline(never)]
    fn computed(&self, idx: usize, focus: &Term) -> Vec<Term> {
        self.shapes.computed[idx].eval(&self.data, self.shapes, focus, self.severity)
    }

    /// Whether the `sh:deactivated` expression at `idx` is true for `focus`.
    fn is_true_for(&self, idx: usize, focus: &Term) -> bool {
        is_deactivating(&self.computed(idx, focus))
    }

    /// Whether the annotation of a constraint deactivates it for `focus`.
    fn is_deactivated(&self, meta: &ComponentMeta, focus: &Term) -> bool {
        let mut by = self.shapes.deactivations(&meta.deactivated_by);
        meta.deactivated || by.any(|idx| self.is_true_for(idx, focus))
    }

    /// Evaluates the component at index `i` of shape `sid`.
    fn eval_occurrence(
        &mut self,
        sid: usize,
        focus: &Term,
        fid: Option<Id>,
        i: usize,
        values: &mut ValueNodes,
        out: &mut Vec<ValidationResult>,
    ) {
        if self.limits.stopped(out.len()) {
            return;
        }
        let shapes: &'a ShapesModel = self.shapes;
        let shape = &shapes.shapes[sid];
        // (sq-pb0wm) Per-constraint-statement RDF-1.2 reified-annotation
        // overrides, PARALLEL to `components`. A `{| sh:deactivated true |}` on a
        // single constraint statement suppresses ONLY that occurrence (the shape
        // keeps validating its other constraints); a `{| sh:message … |}` /
        // `{| sh:severity … |}` overrides the message / severity for ONLY that
        // occurrence's results. `result()` reads `self.active_meta` (set here) to
        // apply the message/severity override; deactivation is handled by skipping
        // the component outright.
        // Index access with a default fallback: a component WITHOUT a parallel
        // meta entry (should never happen — the vectors are kept index-aligned)
        // is treated as un-annotated rather than silently skipped (a `zip` would
        // truncate the longer vector and lose the trailing component). (sq-pb0wm)
        let meta = shape.component_meta.get(i);
        if meta.is_some_and(|meta| self.is_deactivated(meta, focus)) {
            return; // this constraint occurrence is deactivated (sq-pb0wm)
        }
        // Set the active per-statement override so `result()` (used by every
        // Core component arm) can apply a per-occurrence message/severity.
        self.active_meta = match meta {
            Some(m) if !m.is_empty() => Some(m.clone()),
            _ => None,
        };
        let comp = &shape.components[i];
        match comp {
            #[cfg(feature = "shacl-af")]
            Component::Expression(_) | Component::NodeByExpression(_) => {
                self.eval_expression(sid, focus, values.materialize(&self.data), comp, out);
            }
            _ => {
                let first = out.len();
                self.eval_component(sid, Focus::Known(focus, fid), i, values, comp, out);
                // The results of a query are not built by `result()`.
                let query = matches!(comp, Component::Sparql(_) | Component::CustomSparql { .. });
                if let (true, Some(meta)) = (query, &self.active_meta) {
                    for result in &mut out[first..] {
                        if let Some(severity) = &meta.severity {
                            result.severity.clone_from(severity);
                        }
                        if !meta.messages.is_empty() {
                            self.limits.count(&*meta.messages, 0);
                            result.messages = meta.messages.to_vec();
                        }
                    }
                }
            }
        }
        self.active_meta = None;
        // A nested check such as sh:not can discard its results on return.
        if i + 1 == shape.components.len() {
            self.limits.stopped(out.len());
        }
    }

    /// A result owned by shape `sid` for `focus`. (sq-pb0wm) When a
    /// per-constraint-statement override is active (`self.active_meta`, set by
    /// `validate_shape` for the component being evaluated), its `sh:message` /
    /// `sh:severity` REPLACE the shape-level message / severity for this result —
    /// the SHACL 1.2 reified-annotation semantics applying to one occurrence only.
    fn result(
        &self,
        sid: usize,
        focus: &Term,
        value: Option<Term>,
        component: &str,
        message: String,
    ) -> ValidationResult {
        let shape = &self.shapes.shapes[sid];
        let (severity, messages) = match &self.active_meta {
            Some(meta) => (
                meta.severity
                    .clone()
                    .unwrap_or_else(|| shape.severity.clone()),
                if meta.messages.is_empty() {
                    shape.messages.clone()
                } else {
                    meta.messages.to_vec()
                },
            ),
            None => (shape.severity.clone(), shape.messages.clone()),
        };
        self.limits.counted(ValidationResult {
            focus_node: focus.clone(),
            path: shape.path.clone(),
            value,
            source_shape: shape.node.clone(),
            // Only constraints with an expression have one, and set it themselves.
            source_constraint: None,
            source_component: sh(component),
            severity,
            messages,
            default_message: message,
            details: Vec::new(),
        })
    }

    /// (sq-0mjfd) The reifiers of the asserted triple
    /// `(subject, predicate, object)` — the subjects of
    /// `?r rdf:reifies <<(subject predicate object)>>` (the RDF-1.2
    /// reified-annotation `{| … |}` form; the parser stores the triple-term as a
    /// regular `rdf:reifies` object). Returns the reifier nodes (each an
    /// IRI/blank node validated against `sh:reifierShape`). Empty when `subject`
    /// is not an IRI/blank node, or no reifier exists.
    fn reifiers_of(&self, subject: &Term, predicate: &str, object: &Term) -> Vec<Term> {
        use oxrdf::{NamedNode, NamedOrBlankNode, Triple};
        let subj: NamedOrBlankNode = match subject {
            Term::NamedNode(n) => NamedOrBlankNode::NamedNode(n.clone()),
            Term::BlankNode(b) => NamedOrBlankNode::BlankNode(b.clone()),
            _ => return Vec::new(),
        };
        let triple_term = Term::Triple(Box::new(Triple::new(
            subj,
            NamedNode::new_unchecked(predicate),
            object.clone(),
        )));
        self.data
            .triples(None, Some(RDF_REIFIES), Some(&triple_term))
            .into_iter()
            .map(|[s, _, _]| s)
            .collect()
    }

    /// `comp_idx` is the component's index in the shape (the compiled-comparand key).
    /// With no resolved focus ID, every extended check takes the term route.
    #[allow(clippy::too_many_lines)]
    fn eval_component(
        &mut self,
        sid: usize,
        focus: Focus<'_>,
        comp_idx: usize,
        values: &mut ValueNodes,
        comp: &Component,
        out: &mut Vec<ValidationResult>,
    ) {
        let g = self.data;
        let fid = match focus {
            Focus::Known(_, id) => id,
            Focus::Indexed(id, _) => Some(id),
        };
        let focus = || focus.term(&g);
        // ---- id-level fast arms (sq-7d3dj.33.4, extended sq-j9hls) --
        // While the value nodes are still ids (from the compiled-path walk), the
        // hot Core components check them without materialising a single term —
        // only a VIOLATING value materialises, for its report entry. Every arm
        // mirrors its Term-level twin below decision-for-decision over the same
        // dictionary records (differential-tested: `idfast_` tests in lib.rs).
        // Any other component materialises the values once and takes the
        // unchanged Term-level route.
        if let (ValueNodes::Ids(ids), Some(fid)) = (&*values, fid) {
            match comp {
                Component::MinCount(n) => {
                    if (ids.len() as u64) < *n {
                        out.push(self.result(
                            sid,
                            focus(),
                            None,
                            "MinCountConstraintComponent",
                            format!("Fewer than {n} values"),
                        ));
                    }
                    return;
                }
                Component::MaxCount(n) => {
                    if (ids.len() as u64) > *n {
                        out.push(self.result(
                            sid,
                            focus(),
                            None,
                            "MaxCountConstraintComponent",
                            format!("More than {n} values"),
                        ));
                    }
                    return;
                }
                Component::Datatype(dts) => {
                    for &v in ids {
                        if !datatype_ok_id(&g, v, dts) {
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "DatatypeConstraintComponent",
                                iri_set_message("datatype", dts),
                            ));
                        }
                    }
                    return;
                }
                Component::NodeKind(kinds) => {
                    for &v in ids {
                        if !kinds.iter().any(|kind| node_kind_matches_id(&g, v, kind)) {
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "NodeKindConstraintComponent",
                                iri_set_message("node kind", kinds),
                            ));
                        }
                    }
                    return;
                }
                Component::MinLength(n) => {
                    for &v in ids {
                        let ok = string_repr_id(&g, v)
                            .map(|s| s.chars().count() as u64 >= *n)
                            .unwrap_or(false);
                        if !ok {
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "MinLengthConstraintComponent",
                                format!("Value is shorter than {n} characters"),
                            ));
                        }
                    }
                    return;
                }
                Component::MaxLength(n) => {
                    for &v in ids {
                        let ok = string_repr_id(&g, v)
                            .map(|s| s.chars().count() as u64 <= *n)
                            .unwrap_or(false);
                        if !ok {
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "MaxLengthConstraintComponent",
                                format!("Value is longer than {n} characters"),
                            ));
                        }
                    }
                    return;
                }
                Component::Pattern { source, flags } => {
                    match self.regex_for(source, flags.as_deref()) {
                        None => self.note_pattern_skipped(sid, source, flags.as_deref()),
                        Some(re) => {
                            for &v in ids {
                                let ok = match string_repr_id(&g, v) {
                                    Some(s) => re.is_match(&s),
                                    None => false,
                                };
                                if !ok {
                                    out.push(self.result(
                                        sid,
                                        focus(),
                                        Some(g.term_of(v)),
                                        "PatternConstraintComponent",
                                        format!("Value does not match pattern \"{source}\""),
                                    ));
                                }
                            }
                        }
                    }
                    return;
                }
                Component::Node(inner) => {
                    for &v in ids {
                        if self.conforms_id(v, *inner) == Conformance::Nonconforming {
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "NodeConstraintComponent",
                                "Value does not conform to the node shape".into(),
                            ));
                        }
                    }
                    return;
                }
                // ---- extended arms (sq-j9hls) ----------------------
                Component::Class(cls) => {
                    tick_idfast_ext();
                    let closure = self.class_closure(cls);
                    for &v in ids {
                        if !self.instance_in_closure(v, &closure) {
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "ClassConstraintComponent",
                                format!("Value does not have class {cls}"),
                            ));
                        }
                    }
                    return;
                }
                Component::ClassIn(classes) => {
                    tick_idfast_ext();
                    let closures: Vec<Rc<ClassClosure>> =
                        classes.iter().map(|c| self.class_closure(c)).collect();
                    for &v in ids {
                        if !closures.iter().any(|c| self.instance_in_closure(v, c)) {
                            let joined = classes
                                .iter()
                                .map(|c| c.to_string())
                                .collect::<Vec<_>>()
                                .join(" ");
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "ClassConstraintComponent",
                                format!("Value does not have any of the allowed classes {joined}"),
                            ));
                        }
                    }
                    return;
                }
                Component::Equals(_) | Component::Disjoint(_) | Component::SubsetOf(_) => {
                    tick_idfast_ext();
                    let others = self.comparand_values_ids(sid, comp_idx, fid);
                    compare_sets(comp, ids, &others, |&v, kind, message| {
                        out.push(self.result(sid, focus(), Some(g.term_of(v)), kind, message));
                    });
                    return;
                }
                Component::HasValue(t) => {
                    tick_idfast_ext();
                    if !self.equal_value_ids(ids, t) {
                        out.push(self.result(
                            sid,
                            focus(),
                            None,
                            "HasValueConstraintComponent",
                            format!("Missing required value {t}"),
                        ));
                    }
                    return;
                }
                Component::In(list) => {
                    tick_idfast_ext();
                    let members = self.in_list_ids(sid, comp_idx, list);
                    for &v in ids {
                        if !members.contains(&v) {
                            out.push(self.result(
                                sid,
                                focus(),
                                Some(g.term_of(v)),
                                "InConstraintComponent",
                                "Value is not in the enumeration".into(),
                            ));
                        }
                    }
                    return;
                }
                // sh:uniqueLang — the language key comes straight from the
                // stored slot: `split_lang_dir` agrees with the materialised
                // `Literal::language()`/`direction()` pair by construction (the
                // dict documents both paths validate the `--dir` suffix
                // identically), so the keys — and the sorted duplicate list —
                // match the Term arm byte-for-byte with ZERO materialisation.
                Component::UniqueLang => {
                    tick_idfast_ext();
                    let mut counts: FxHashMap<String, usize> = FxHashMap::default();
                    for &v in ids {
                        if is_inline(v) {
                            continue; // inline xsd:integer — no language tag
                        }
                        if let TermParts::Lit {
                            lang: Some(slot), ..
                        } = g.graph().dict().term_parts(v)
                        {
                            let (tag, dir) = split_lang_dir(slot);
                            let key = match dir {
                                Some(d) => format!("{}--{}", tag.to_lowercase(), d),
                                None => tag.to_lowercase(),
                            };
                            *counts.entry(key).or_insert(0) += 1;
                        }
                    }
                    let mut langs: Vec<&String> = counts
                        .iter()
                        .filter(|(_, &c)| c > 1)
                        .map(|(l, _)| l)
                        .collect();
                    langs.sort();
                    for lang in langs {
                        out.push(self.result(
                            sid,
                            focus(),
                            None,
                            "UniqueLangConstraintComponent",
                            format!("Language \"{}\" is used more than once", lang),
                        ));
                    }
                    return;
                }
                _ => {} // no id twin — materialise and take the Term-level route
            }
        }
        let focus = focus();
        let values: &[Term] = values.materialize(&g);
        match comp {
            Component::Class(cls) => {
                // (sq-j9hls) With a resolved focus id, decide via the
                // cached id-level closure (Term-form values arise for node shapes
                // — the value IS the focus — and for `sh:values` expressions).
                // Both routes resolve `v` through the same dictionary hash, so
                // the per-value instance verdicts are identical.
                let closure = fid.map(|_| self.class_closure(cls));
                if closure.is_some() {
                    tick_idfast_ext();
                }
                for v in values {
                    let ok = match (&closure, fid) {
                        (Some(c), Some(f)) => self
                            .value_id(focus, f, v)
                            .is_some_and(|vid| self.instance_in_closure(vid, c)),
                        _ => self.data.is_instance_of(v, cls),
                    };
                    if !ok {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "ClassConstraintComponent",
                            format!("Value does not have class {cls}"),
                        ));
                    }
                }
            }
            // (sq-sx15d) `sh:class ( ex:A ex:B )` (SHACL 1.2): a value
            // conforms iff it is a SHACL instance of ANY listed class (the
            // subclass-aware `is_instance_of` is reused per listed class).
            Component::ClassIn(classes) => {
                // (sq-j9hls) Same id-level closure route as `sh:class`.
                let closures: Option<Vec<Rc<ClassClosure>>> = fid.map(|_| {
                    tick_idfast_ext();
                    classes.iter().map(|c| self.class_closure(c)).collect()
                });
                for v in values {
                    let ok = match (&closures, fid) {
                        (Some(cs), Some(f)) => self
                            .value_id(focus, f, v)
                            .is_some_and(|vid| cs.iter().any(|c| self.instance_in_closure(vid, c))),
                        _ => classes.iter().any(|cls| self.data.is_instance_of(v, cls)),
                    };
                    if !ok {
                        let joined = classes
                            .iter()
                            .map(|c| c.to_string())
                            .collect::<Vec<_>>()
                            .join(" ");
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "ClassConstraintComponent",
                            format!("Value does not have any of the allowed classes {joined}"),
                        ));
                    }
                }
            }
            // (sq-vg3y) A value conforms iff it is a literal whose
            // (well-formed) datatype is ANY of the allowed datatypes — the single
            // IRI is a singleton set, the SHACL-1.2 list form is the disjunction.
            Component::Datatype(dts) => {
                for v in values {
                    let ok = match v {
                        Term::Literal(l) => {
                            dts.iter().any(|dt| l.datatype().as_str() == dt) && well_formed(l)
                        }
                        _ => false,
                    };
                    if !ok {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "DatatypeConstraintComponent",
                            iri_set_message("datatype", dts),
                        ));
                    }
                }
            }
            // (sq-vg3y) A value conforms iff its node kind matches ANY of
            // the allowed kinds (single IRI = singleton; SHACL-1.2 list = disjunction).
            Component::NodeKind(kinds) => {
                for v in values {
                    let ok = kinds.iter().any(|kind| node_kind_matches(v, kind));
                    if !ok {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "NodeKindConstraintComponent",
                            iri_set_message("node kind", kinds),
                        ));
                    }
                }
            }
            Component::MinCount(n) => {
                if (values.len() as u64) < *n {
                    out.push(self.result(
                        sid,
                        focus,
                        None,
                        "MinCountConstraintComponent",
                        format!("Fewer than {n} values"),
                    ));
                }
            }
            Component::MaxCount(n) => {
                if (values.len() as u64) > *n {
                    out.push(self.result(
                        sid,
                        focus,
                        None,
                        "MaxCountConstraintComponent",
                        format!("More than {n} values"),
                    ));
                }
            }
            Component::MinExclusive(b) => self.range(
                sid,
                comp_idx,
                focus,
                values,
                b,
                &[Ordering::Greater],
                "MinExclusiveConstraintComponent",
                out,
            ),
            Component::MinInclusive(b) => self.range(
                sid,
                comp_idx,
                focus,
                values,
                b,
                &[Ordering::Greater, Ordering::Equal],
                "MinInclusiveConstraintComponent",
                out,
            ),
            Component::MaxExclusive(b) => self.range(
                sid,
                comp_idx,
                focus,
                values,
                b,
                &[Ordering::Less],
                "MaxExclusiveConstraintComponent",
                out,
            ),
            Component::MaxInclusive(b) => self.range(
                sid,
                comp_idx,
                focus,
                values,
                b,
                &[Ordering::Less, Ordering::Equal],
                "MaxInclusiveConstraintComponent",
                out,
            ),
            Component::MinLength(n) => {
                for v in values {
                    let ok = string_repr(v)
                        .map(|s| s.chars().count() as u64 >= *n)
                        .unwrap_or(false);
                    if !ok {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "MinLengthConstraintComponent",
                            format!("Value is shorter than {n} characters"),
                        ));
                    }
                }
            }
            Component::MaxLength(n) => {
                for v in values {
                    let ok = string_repr(v)
                        .map(|s| s.chars().count() as u64 <= *n)
                        .unwrap_or(false);
                    if !ok {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "MaxLengthConstraintComponent",
                            format!("Value is longer than {n} characters"),
                        ));
                    }
                }
            }
            Component::Pattern { source, flags } => {
                // (sq-lz99x) An uncompilable `sh:pattern` (e.g. an
                // unbalanced bracket, or a `(?!...)` lookahead the Rust `regex`
                // crate does not support — neither does the XML Schema regex
                // flavour the W3C spec ties `sh:pattern` to) yields no regex.
                // SKIP the constraint (the crate's lenient ill-formed-shape
                // policy) and record a diagnostic, instead of fail-closed
                // flagging EVERY value as a violation.
                match self.regex_for(source, flags.as_deref()) {
                    None => self.note_pattern_skipped(sid, source, flags.as_deref()),
                    Some(re) => {
                        for v in values {
                            let ok = match string_repr(v) {
                                Some(s) => re.is_match(&s),
                                None => false,
                            };
                            if !ok {
                                out.push(self.result(
                                    sid,
                                    focus,
                                    Some(v.clone()),
                                    "PatternConstraintComponent",
                                    format!("Value does not match pattern \"{source}\""),
                                ));
                            }
                        }
                    }
                }
            }
            Component::LanguageIn(tags) => {
                for v in values {
                    let ok = match v {
                        Term::Literal(l) => match l.language() {
                            Some(lang) => tags.iter().any(|t| lang_matches(lang, t)),
                            None => false,
                        },
                        _ => false,
                    };
                    if !ok {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "LanguageInConstraintComponent",
                            "Value language is not in the allowed list".into(),
                        ));
                    }
                }
            }
            // (sq-0mjfd) `sh:uniqueLang true` — no language may repeat
            // across the value set. The key includes the BASE DIRECTION (RDF-1.2
            // `rdf:dirLangString`, `@ar--ltr`): `"X"@ar`, `"Y"@ar--ltr` and
            // `"Z"@ar--rtl` are THREE distinct keys, so a value set with one of each
            // conforms, while two `@ar--ltr` values collide (uniqueLang-003).
            Component::UniqueLang => {
                let mut counts: FxHashMap<String, usize> = FxHashMap::default();
                for v in values {
                    if let Term::Literal(l) = v {
                        if let Some(lang) = l.language() {
                            // positional format args (rust/unused-variable CodeQL FP).
                            let key = match l.direction() {
                                Some(dir) => format!("{}--{}", lang.to_lowercase(), dir),
                                None => lang.to_lowercase(),
                            };
                            *counts.entry(key).or_insert(0) += 1;
                        }
                    }
                }
                let mut langs: Vec<&String> = counts
                    .iter()
                    .filter(|(_, &c)| c > 1)
                    .map(|(l, _)| l)
                    .collect();
                langs.sort();
                for lang in langs {
                    out.push(self.result(
                        sid,
                        focus,
                        None,
                        "UniqueLangConstraintComponent",
                        format!("Language \"{}\" is used more than once", lang),
                    ));
                }
            }
            Component::Equals(p) | Component::Disjoint(p) | Component::SubsetOf(p) => {
                let others = self.comparand_terms(sid, comp_idx, fid, p, focus);
                compare_sets(comp, values, &others, |v, kind, message| {
                    out.push(self.result(sid, focus, Some(v.clone()), kind, message));
                });
            }
            // One result per FAILING PAIR (value, other) — the suite expects e.g.
            // `1 < "a"` and `1 < "b"` to report `sh:value 1` twice.
            // (sq-sx15d) the comparand is a PATH (SHACL 1.2).
            Component::LessThan(p) | Component::LessThanOrEquals(p) => {
                let or_equal = matches!(comp, Component::LessThanOrEquals(_));
                let (kind, relation) = match or_equal {
                    false => ("LessThanConstraintComponent", "less than"),
                    true => (
                        "LessThanOrEqualsConstraintComponent",
                        "less than or equal to",
                    ),
                };
                let holds = |v: &Term, o: &Term| {
                    cmp_terms(v, o).is_some_and(|c| c.is_lt() || or_equal && c.is_eq())
                };
                // (sq-j9hls) The pair comparison needs terms either
                // way, so only the comparand WALK is id-level here.
                let others = self.comparand_terms(sid, comp_idx, fid, p, focus);
                let least = least(&others);
                for v in values {
                    // The pairs can far outnumber the values.
                    if self.limits.stopped(out.len()) {
                        break;
                    }
                    if least.is_some_and(|least| holds(v, least)) {
                        continue;
                    }
                    for o in others.iter().filter(|o| !holds(v, o)) {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            kind,
                            format!("Value is not {relation} {o} (via {})", p.to_turtle()),
                        ));
                    }
                }
            }
            // (sq-sx15d) `sh:someValue` (SHACL 1.2) — EXISTENTIAL: at
            // least one value node must conform to the nested shape. If none do,
            // propagate processing failures or report a violation on the focus/path.
            Component::SomeValue(inner) => {
                let mut failures = Vec::new();
                for v in values {
                    let (outcome, mut candidate_failures) =
                        crate::functions::capture_failures(|| self.conforms(v, *inner));
                    if outcome == Conformance::Conforms {
                        return;
                    }
                    failures.append(&mut candidate_failures);
                }
                if failures.is_empty() {
                    out.push(self.result(
                        sid,
                        focus,
                        None,
                        "SomeValueConstraintComponent",
                        "No value node conforms to the sh:someValue shape".into(),
                    ));
                } else {
                    for failure in &failures {
                        crate::functions::record_failure(failure);
                    }
                }
            }
            // (sq-sx15d) `sh:singleLine true` (SHACL 1.2) — each string
            // value must contain no line-break character (LF / CR / FF / VT). A
            // non-string value contributes its lexical form; a blank node has none
            // and conforms vacuously (no string to break).
            Component::SingleLine => {
                for v in values {
                    if let Some(s) = string_repr(v) {
                        if s.chars().any(is_line_break) {
                            out.push(self.result(
                                sid,
                                focus,
                                Some(v.clone()),
                                "SingleLineConstraintComponent",
                                "Value contains a line break".into(),
                            ));
                        }
                    }
                }
            }
            // (sq-sx15d) `sh:rootClass` (SHACL 1.2) — each value node must
            // be the named class or a transitive `rdfs:subClassOf`-descendant of it
            // (reuses the `sh:class` subclass closure).
            Component::RootClass(cls) => {
                let classes = if matches!(cls, Term::BlankNode(_)) {
                    GraphView::new(&self.shapes.source).list(cls)
                } else {
                    vec![cls.clone()]
                };
                let closure: FxHashSet<Term> = classes
                    .iter()
                    .flat_map(|c| self.data.subclass_closure(c))
                    .collect();
                for v in values {
                    if !matches!(v, Term::NamedNode(_)) || !closure.contains(v) {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "RootClassConstraintComponent",
                            format!("Value is not {cls} or a subclass of it"),
                        ));
                    }
                }
            }
            Component::Not(inner) => {
                for v in values {
                    if self.conforms(v, *inner) == Conformance::Conforms {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "NotConstraintComponent",
                            "Value conforms to the negated shape".into(),
                        ));
                    }
                }
            }
            Component::And(ids) => {
                for v in values {
                    let count = count_conforming(ids.iter().map(|&s| self.conforms(v, s)));
                    if count.is_some_and(|n| n != ids.len()) {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "AndConstraintComponent",
                            "Value does not conform to every member shape".into(),
                        ));
                    }
                }
            }
            Component::Or(ids) => {
                for v in values {
                    if count_conforming(ids.iter().map(|&s| self.conforms(v, s))) == Some(0) {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "OrConstraintComponent",
                            "Value does not conform to any member shape".into(),
                        ));
                    }
                }
            }
            Component::Xone(ids) => {
                for v in values {
                    let count = count_conforming(ids.iter().map(|&s| self.conforms(v, s)));
                    if let Some(n) = count.filter(|&n| n != 1) {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "XoneConstraintComponent",
                            format!("Value conforms to {n} member shapes, not exactly one"),
                        ));
                    }
                }
            }
            Component::Node(inner) => {
                for v in values {
                    if self.conforms(v, *inner) == Conformance::Nonconforming {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "NodeConstraintComponent",
                            "Value does not conform to the node shape".into(),
                        ));
                    }
                }
            }
            // (sq-0mjfd) `sh:reifierShape` (SHACL 1.2): for each value
            // `v`, the reifiers of the asserted triple `(focus, predicate, v)` must
            // conform to the referenced shape; `required` additionally demands a
            // reifier exist. The predicate is the shape's path when it is a single
            // predicate (the only path form for which a reified triple is defined).
            Component::ReifierShape {
                shape: inner,
                required,
            } => {
                let predicate = match &self.shapes.shapes[sid].path {
                    Some(Path::Predicate(p)) => Some(p.clone()),
                    _ => None,
                };
                for v in values {
                    let reifiers = match &predicate {
                        Some(p) => self.reifiers_of(focus, p, v),
                        None => Vec::new(),
                    };
                    let violations = if reifiers.is_empty() {
                        Some(usize::from(*required))
                    } else {
                        count_conforming(reifiers.iter().map(|r| self.conforms(r, *inner)))
                            .map(|n| reifiers.len() - n)
                    };
                    let Some(violations) = violations else {
                        continue;
                    };
                    for _ in 0..violations {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "ReifierShapeConstraintComponent",
                            "A reifier of the value's triple does not conform to sh:reifierShape"
                                .into(),
                        ));
                    }
                }
            }
            Component::Property(child) => {
                for v in values {
                    // Guard the direct validate_shape recursion against cyclic
                    // sh:property references (e.g. A sh:property B / B sh:property A): without the
                    // (focus, shape) re-entry check this overflows the stack. Re-entry into a
                    // (value, child) pair already on the stack counts as conforming (SHACL leaves
                    // recursion undefined and the validator treats a cycle as satisfied), so we
                    // skip it — emitting no further results — and record the cycle reach so any
                    // enclosing `conforms` frame skips its memo. Mirrors `conforms`'s guard. 1616.
                    if let Some(i) = self.stack.position(v, *child) {
                        self.min_reentry = self.min_reentry.min(i);
                        continue;
                    }
                    // An id inherited from a path can differ from the id of
                    // the materialized focus even when the terms are equal.
                    let hint = (!needs_focus_id_check(v) && v == focus).then_some(fid);
                    if let Some(step) = &mut self.step {
                        step.requests.push(Request {
                            sid: *child,
                            focus: v.clone(),
                            focus_id: hint,
                            wanted: Wanted::Results,
                        });
                        continue;
                    }
                    #[cfg(test)]
                    PROPERTY_FRAMES.with(|n| n.set(n.get() + 1));
                    let first_result = out.len();
                    let failures_before = crate::functions::failure_count();
                    self.stack.push(v.clone(), *child);
                    self.validate_nested(*child, v, hint, out);
                    self.stack.pop();
                    if crate::functions::failure_count() != failures_before {
                        out.truncate(first_result);
                    }
                }
            }
            Component::Qualified {
                shape,
                min,
                max,
                disjoint,
                siblings,
            } => {
                let count = count_conforming(values.iter().map(|v| {
                    match self.conforms(v, *shape) {
                        Conformance::Conforms if *disjoint => {
                            match count_conforming(
                                siblings
                                    .iter()
                                    .filter(|(property, _)| *property != sid)
                                    .map(|&(_, s)| self.conforms(v, s)),
                            ) {
                                Some(0) => Conformance::Conforms,
                                Some(_) => Conformance::Nonconforming,
                                None => Conformance::Failed,
                            }
                        }
                        outcome => outcome,
                    }
                }));
                let Some(count) = count.map(|n| n as u64) else {
                    return;
                };
                if let Some(min) = min {
                    if count < *min {
                        // (sq-7os4t) A Qualified component merges
                        // several parameter statements. Select the annotation on
                        // the statement that caused this particular result.
                        let meta = self.shapes.shapes[sid]
                            .qualified_min_meta
                            .get(comp_idx)
                            .cloned()
                            .unwrap_or_default();
                        if !self.is_deactivated(&meta, focus) {
                            let component_meta = self.active_meta.replace(meta);
                            out.push(self.result(
                                sid,
                                focus,
                                None,
                                "QualifiedMinCountConstraintComponent",
                                format!("Fewer than {min} values conform to the qualified shape"),
                            ));
                            self.active_meta = component_meta;
                        }
                    }
                }
                if let Some(max) = max {
                    if count > *max {
                        let meta = self.shapes.shapes[sid]
                            .qualified_max_meta
                            .get(comp_idx)
                            .cloned()
                            .unwrap_or_default();
                        if !self.is_deactivated(&meta, focus) {
                            let component_meta = self.active_meta.replace(meta);
                            out.push(self.result(
                                sid,
                                focus,
                                None,
                                "QualifiedMaxCountConstraintComponent",
                                format!("More than {max} values conform to the qualified shape"),
                            ));
                            self.active_meta = component_meta;
                        }
                    }
                }
            }
            Component::Closed { ignored, by_types } => {
                if values.is_empty() {
                    return;
                }
                let names = || closed_base(self.shapes, sid, ignored, *by_types);
                // ByTypes can inherit many properties that never occur on a value.
                // Compare names below to avoid dictionary probes for each one.
                if let (Some(f), false) = (fid, *by_types) {
                    tick_idfast_ext();
                    let resolve = || names().into_iter().filter_map(|p| g.pred_id(p)).collect();
                    // A nested shape can still be reached repeatedly from one focus.
                    let key = (sid, comp_idx);
                    let local = if self.single_focus && self.stack.is_empty() {
                        Some(resolve())
                    } else {
                        self.closed.entry(key).or_insert_with(resolve);
                        None
                    };
                    let allowed = local.as_ref().unwrap_or_else(|| &self.closed[&key]);
                    for v in values {
                        if let Some(vid) = self.value_id(focus, f, v) {
                            self.closed_scan_id(sid, focus, vid, allowed, out);
                        }
                    }
                    return;
                }

                // A value supplied by sh:values can have outgoing triples
                // even if the focus itself is absent from the dictionary.
                let base: FxHashSet<_> = names().into_iter().collect();
                let shape = &self.shapes.shapes[sid].node;
                for v in values {
                    let types = if *by_types {
                        self.data.objects(v, crate::view::RDF_TYPE)
                    } else {
                        Vec::new()
                    };
                    let allowed_by_types = |p: &str| {
                        let nodes = self.shapes.by_types_nodes(p);
                        nodes.contains(shape) || types.iter().any(|ty| nodes.contains(ty))
                    };
                    for (p, o) in self.data.predicate_objects(v) {
                        if let Term::NamedNode(p) = p {
                            if !base.contains(p.as_str())
                                && !(*by_types && allowed_by_types(p.as_str()))
                            {
                                out.push(self.closed_result(sid, focus, p, o));
                            }
                        }
                    }
                }
            }
            Component::HasValue(t) => {
                if !values.iter().any(|v| equal_value(v, t)) {
                    out.push(self.result(
                        sid,
                        focus,
                        None,
                        "HasValueConstraintComponent",
                        format!("Missing required value {t}"),
                    ));
                }
            }
            Component::In(list) => {
                for v in values {
                    if !list.iter().any(|m| equal_value(v, m)) {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "InConstraintComponent",
                            "Value is not in the enumeration".into(),
                        ));
                    }
                }
            }
            // (sq-vg3y) `sh:memberShape` (SHACL-1.2): each value node must
            // be a well-formed SHACL list whose members all conform to `member`. A
            // non-list (or member non-conformance) is ONE top-level result on the
            // value node. (sq-f8gu) That top-level result carries one `sh:detail`
            // sub-result PER non-conforming member — the actual results of
            // validating that member against the member shape. `sh:detail` is
            // non-normative (the W3C suite compares only top-level result fields),
            // so a non-list value (no members to validate) carries no details.
            Component::MemberShape(member) => {
                for v in values {
                    let members = self.data.list_strict(v);
                    let failures_before = crate::functions::failure_count();
                    // Collect per-member sub-results before any top-level push, so
                    // the borrow of `self` for `member_details` is released first.
                    let details: Vec<ValidationResult> = match &members {
                        None => Vec::new(), // not a SHACL list — no members
                        Some(ms) => ms
                            .iter()
                            .filter_map(|m| {
                                let results = self.member_details(m, *member);
                                (!self
                                    .severity
                                    .conforms(&results, self.shapes.conformance_disallows()))
                                .then_some(results)
                            })
                            .flatten()
                            .collect(),
                    };
                    if crate::functions::failure_count() != failures_before {
                        continue;
                    }
                    // Violation iff the value is not a well-formed list, or any
                    // member produced a disallowed result.
                    if members.is_none() || !details.is_empty() {
                        let mut r = self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "MemberShapeConstraintComponent",
                            "List value is not a well-formed SHACL list, or a member \
                             does not conform to the member shape"
                                .into(),
                        );
                        if self.member_depth < MAX_MEMBER_DETAILS {
                            r.details = details;
                        }
                        out.push(r);
                    }
                }
            }
            // (sq-vg3y) `sh:uniqueMembers true` (SHACL-1.2): each value
            // node must be a SHACL list whose members are pairwise distinct. A
            // non-list, or a list with duplicate members, is one result on v.
            // (sq-f8gu) A duplicate-bearing list carries one `sh:detail` sub-result
            // per DUPLICATED member (each duplicated value reported once via
            // `sh:value`); a non-list value carries no details.
            Component::UniqueMembers => {
                for v in values {
                    let members = self.data.list_strict(v);
                    let duplicates: Vec<Term> = match &members {
                        None => Vec::new(),
                        Some(ms) => duplicate_members(ms),
                    };
                    if members.is_none() || !duplicates.is_empty() {
                        let mut r = self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "UniqueMembersConstraintComponent",
                            "List value is not a well-formed SHACL list, or has \
                             duplicate members"
                                .into(),
                        );
                        r.details = duplicates
                            .into_iter()
                            .map(|d| {
                                let mut detail = self.result(
                                    sid,
                                    focus,
                                    Some(d),
                                    "UniqueMembersConstraintComponent",
                                    "List member is not unique".into(),
                                );
                                // The detail's path is the member, not the parent
                                // shape's path — clear it to avoid a misleading
                                // sh:resultPath on the sub-result.
                                detail.path = None;
                                detail
                            })
                            .collect();
                        out.push(r);
                    }
                }
            }
            // (sq-vg3y) `sh:maxListLength` / `sh:minListLength` (SHACL-1.2):
            // each value node must be a SHACL list with at most / at least N members.
            Component::MaxListLength(n) => {
                for v in values {
                    let violates = match self.data.list_strict(v) {
                        None => true,
                        Some(members) => members.len() as u64 > *n,
                    };
                    if violates {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "MaxListLengthConstraintComponent",
                            format!("List value is not a SHACL list with at most {n} members"),
                        ));
                    }
                }
            }
            Component::MinListLength(n) => {
                for v in values {
                    let violates = match self.data.list_strict(v) {
                        None => true,
                        Some(members) => (members.len() as u64) < *n,
                    };
                    if violates {
                        out.push(self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "MinListLengthConstraintComponent",
                            format!("List value is not a SHACL list with at least {n} members"),
                        ));
                    }
                }
            }
            // One result per value node with a duplicated key, without sh:value.
            Component::UniqueValuesFor(props) => {
                self.eval_unique_values_for(sid, focus, values, props, out)
            }
            // sh:sparql — SPARQL-based constraints (SHACL §5.2). The
            // sh:select runs against the data graph with $this pre-bound to the
            // focus node; every returned solution is one violation. Note this
            // evaluates over the FOCUS NODE (not the path value nodes): a sh:sparql
            // on a property shape sees `values` only through the query (e.g. by
            // re-traversing sh:path inside the SELECT), which matches the spec —
            // the constraint is responsible for its own value selection.
            Component::Sparql(idx) => self.eval_sparql(sid, focus, fid, *idx, out),
            // SHACL §6: a SPARQL-based constraint COMPONENT that
            // activated on this shape. ASK validators run per value node
            // (ASK=false → violation); SELECT validators run per focus node
            // (each solution → violation). Parameters are pre-bound as $paramName.
            Component::CustomSparql {
                component,
                args,
                path_validator,
            } => self.eval_custom_component(
                sid,
                focus,
                values,
                *component,
                args,
                path_validator.map(|i| &self.shapes.path_validators[i]),
                out,
            ),
            #[cfg(feature = "shacl-af")]
            Component::Expression(_) | Component::NodeByExpression(_) => {
                self.eval_expression(sid, focus, values, comp, out);
            }
        }
    }

    /// The components with a node expression. The expression can check other
    /// shapes, so it runs outside the large frame of [`Self::eval_component`].
    #[cfg(feature = "shacl-af")]
    fn eval_expression(
        &mut self,
        sid: usize,
        focus: &Term,
        values: &[Term],
        comp: &Component,
        out: &mut Vec<ValidationResult>,
    ) {
        match comp {
            // (sq-mk9n, `shacl-af`) `sh:expression`
            // (`sh:ExpressionConstraintComponent`): a value node is violated when
            // the node expression does NOT evaluate to `{ true }` for that value.
            Component::Expression(idx) => {
                let data = self.data.graph();
                let (node, expr) = &self.shapes.expressions[*idx];
                for v in values {
                    let result = expr.eval(
                        data,
                        &self.data,
                        self.shapes,
                        focus,
                        &[("value".to_string(), vec![v.clone()])]
                            .into_iter()
                            .collect(),
                        self.severity,
                    );
                    if !crate::rules::is_true_result(&result) {
                        let mut result = self.result(
                            sid,
                            focus,
                            Some(v.clone()),
                            "ExpressionConstraintComponent",
                            "Value does not satisfy the sh:expression".to_string(),
                        );
                        result.source_constraint = Some(node.clone());
                        out.push(result);
                    }
                }
            }
            // (sq-3w6n, `shacl-af`) `sh:nodeByExpression`
            // (`sh:NodeByExpressionConstraintComponent`): for each value node `v`,
            // the node expression is evaluated against `v` as focus to a set of
            // node-shape terms; `v` is violated when it does NOT conform to one of
            // them, and a term that names no shape is a failure. (Per SHACL-AF, `sh:node`
            // is the special case of a constant IRI node-shape expression.) Result-set
            // evaluation borrows the model immutably, so the (value → shape ids) work is
            // collected up front and the recursion-safe `conforms` (which needs `&mut self`)
            // runs after.
            Component::NodeByExpression(idx) => {
                let kept = self.step.as_mut().and_then(|step| step.computed.take());
                let (checks, failures) = kept.unwrap_or_else(|| {
                    crate::functions::capture_failures(|| {
                        let data = self.data.graph();
                        let (_, expr) = &self.shapes.expressions[*idx];
                        values
                            .iter()
                            .map(|v| {
                                let shape_terms = crate::rules::eval_parsed_expr(
                                    data,
                                    self.shapes,
                                    expr,
                                    v,
                                    self.severity,
                                );
                                // Each has to be the IRI of a shape. A blank node of the
                                // data graph is none, whatever its label.
                                let mut sids = Vec::with_capacity(shape_terms.len());
                                for s in &shape_terms {
                                    let named = matches!(s, Term::NamedNode(_));
                                    match self.shapes.by_node(s).filter(|_| named) {
                                        Some(id) => sids.push(id),
                                        None => crate::functions::record_failure(v),
                                    }
                                }
                                (v.clone(), sids)
                            })
                            .collect()
                    })
                });
                for failure in &failures {
                    crate::functions::record_failure(failure);
                }
                if let Some(step) = &mut self.step {
                    step.computed = Some((checks.clone(), failures));
                }
                for (v, sids) in checks {
                    for s in sids {
                        if self.conforms(&v, s) == Conformance::Nonconforming {
                            let message = "Value does not conform to the node shape computed by \
                                           sh:nodeByExpression";
                            let component = "NodeByExpressionConstraintComponent";
                            let value = Some(v.clone());
                            let mut result =
                                self.result(sid, focus, value, component, message.to_string());
                            result.source_constraint = Some(self.shapes.shapes[s].node.clone());
                            out.push(result);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// (sq-7d3dj.33.1) Stamps one `sh:sparql` solution's per-result
    /// [`crate::sparql::ResultFields`] with the shape-owned fields (source
    /// shape/constraint/component, severity, messages). Shared by the per-focus
    /// [`Self::eval_sparql`] fallback and the batched report walk so
    /// both stamp identically — the load-bearing report-equivalence invariant.
    fn stamp_sparql(
        shapes: &ShapesModel,
        sid: usize,
        idx: usize,
        focus: Term,
        fields: crate::sparql::ResultFields,
    ) -> ValidationResult {
        let shape = &shapes.shapes[sid];
        let constraint = &shapes.sparql[idx];
        // (sq-rnkdh) A constraint-level `sh:severity` on the
        // `sh:SPARQLConstraint` node OVERRIDES the shape's default severity (SHACL
        // 1.2 `sparql/node/sparql-001`); otherwise inherit the shape's severity.
        let severity = constraint
            .severity
            .clone()
            .unwrap_or_else(|| shape.severity.clone());
        crate::limits::Limits::current().counted(ValidationResult {
            focus_node: focus,
            // A bound ?path overrides the shape's path; otherwise inherit the
            // (property-shape) path, if any.
            path: fields.path.or_else(|| shape.path.clone()),
            value: fields.value,
            source_shape: shape.node.clone(),
            // (sq-mue75) stamp the originating `sh:SPARQLConstraint` node
            // onto each result as `sh:sourceConstraint` (SHACL §5.2.2).
            source_constraint: Some(constraint.node.clone()),
            source_component: sh("SPARQLConstraintComponent"),
            severity,
            messages: if fields.messages.is_empty() {
                shape.messages.clone()
            } else {
                fields.messages
            },
            default_message: fields.default_message,
            details: Vec::new(),
        })
    }

    fn batch_query(constraint: &SparqlConstraint, foci: usize) -> Option<&PreparedSparql> {
        #[cfg(test)]
        if FORCE_NO_BATCH.with(Cell::get) {
            return None;
        }
        if foci < 2 || constraint.deactivated || constraint.deactivated_by.is_some() {
            return None;
        }
        constraint.prepared.as_ref().filter(|p| p.is_batchable())
    }

    fn unconditional(&self, sid: usize) -> bool {
        let shape = &self.shapes.shapes[sid];
        !shape.deactivated
            && shape.deactivated_expr.is_none()
            && !self.has_shape_conditions(sid)
            && !has_value_overrides(shape)
            && shape.component_meta.iter().all(ComponentMeta::is_empty)
    }

    /// Only IRIs can bypass the ordinary focus identity and pre-binding checks.
    fn iri_targets(&self, ids: &[Id]) -> bool {
        ids.iter()
            .all(|&id| node_kind_matches_id(&self.data, id, "IRI"))
    }

    /// Walk Core checks in target order. Check the entire shape and
    /// target set before emitting any results.
    fn validate_indexed_core(
        &mut self,
        sid: usize,
        ids: &[Id],
        out: &mut Vec<ValidationResult>,
    ) -> bool {
        let shape = &self.shapes.shapes[sid];
        if ids.is_empty() || !self.indexed_node_shape(sid) {
            return false;
        }
        // If any property can recurse or fail, keep the entire shape on
        // the ordinary guarded walk.
        let mut properties = Vec::new();
        for comp in &shape.components {
            let Component::Property(child) = *comp else {
                return false;
            };
            let components = &self.shapes.shapes[child].components;
            if self.compiled_paths[child].is_none()
                || !self.unconditional(child)
                || !components.iter().all(is_leaf_id_check)
            {
                return false;
            }
            properties.push((child, components));
        }
        if properties.is_empty() || !self.iri_targets(ids) {
            return false;
        }
        self.ranges = PredicateRanges::new(self.data.graph(), ids.len());
        for &id in ids {
            if self.limits.stopped(out.len()) {
                break;
            }
            let term = OnceCell::new();
            let focus = Focus::Indexed(id, &term);
            for &(child, components) in &properties {
                let path = self.compiled_paths[child].as_ref().expect("checked above");
                let mut values = ValueNodes::from_path(path, &mut self.ranges, id);
                for (i, comp) in components.iter().enumerate() {
                    self.eval_component(child, focus, i, &mut values, comp, out);
                }
            }
        }
        self.ranges = PredicateRanges::new(self.data.graph(), 0);
        true
    }

    fn indexed_node_shape(&self, sid: usize) -> bool {
        self.shapes.shapes[sid].path.is_none() && self.unconditional(sid)
    }

    /// Walk a sole, unconditional indexed SELECT directly in target order.
    fn validate_indexed_select(
        &self,
        sid: usize,
        ids: &[Id],
        out: &mut Vec<ValidationResult>,
    ) -> bool {
        let shape = &self.shapes.shapes[sid];
        let [Component::Sparql(idx)] = shape.components.as_slice() else {
            return false;
        };
        if !self.indexed_node_shape(sid) {
            return false;
        }
        let constraint = &self.shapes.sparql[*idx];
        let Some(prepared) = Self::batch_query(constraint, ids.len()) else {
            return false;
        };
        if !self.iri_targets(ids) {
            return false;
        }
        let mut ranges = PredicateRanges::new(self.data.graph(), ids.len());
        let stamp = |focus, fields| Self::stamp_sparql(self.shapes, sid, *idx, focus, fields);
        if let Some(plan) = prepared.indexed_select(&mut ranges, constraint, ids.len()) {
            // Data-graph targets run after all shapes-graph targets and may
            // append results even when this is the only targeted shape.
            let sole_batch =
                self.shapes.targeted.len() == 1 && self.data.pred_id(&sh("shape")).is_none();
            for ids in ids.chunks(self.limits.stride(ids.len())) {
                if self.limits.stopped(out.len()) {
                    break;
                }
                plan.emit_targets(&mut ranges, sole_batch, ids, constraint, stamp, out);
            }
        } else if let Some(test) = prepared.indexed_exists(ranges.data, constraint) {
            for &id in ids {
                if self.limits.stopped(out.len()) {
                    break;
                }
                if let Some((node, fields)) = test.solution(&mut ranges, id, constraint) {
                    out.push(stamp(node, fields));
                }
            }
        } else {
            return false;
        }
        true
    }

    /// Prime a constraint for the whole focus set. An indexed projection
    /// scans at the point of emission. Other batchable constraints group
    /// solutions from VALUES queries for the same walk.
    fn prime_sparql_batch(&mut self, sid: usize, foci: &[Term]) {
        for component in &self.shapes.shapes[sid].components {
            let Component::Sparql(idx) = *component else {
                continue;
            };
            let constraint = &self.shapes.sparql[idx];
            let Some(prepared) = Self::batch_query(constraint, foci.len()) else {
                continue;
            };
            // A sole SPARQL component cannot recurse into this shape. The
            // targeted walk visits each focus once and owns its results.
            let batch = prepared.evaluate_batch(
                &mut self.ranges,
                foci,
                constraint,
                self.shapes.shapes[sid].components.len() == 1,
            );
            self.sparql_batch.insert((sid, idx), batch);
        }
    }

    /// SHACL-SPARQL evaluation for one `sh:sparql` constraint occurrence.
    fn eval_sparql(
        &mut self,
        sid: usize,
        focus: &Term,
        fid: Option<Id>,
        idx: usize,
        out: &mut Vec<ValidationResult>,
    ) {
        let shapes = self.shapes;
        let constraint = &shapes.sparql[idx];
        let stamp = |node, fields| Self::stamp_sparql(shapes, sid, idx, node, fields);
        if self
            .sparql_batch
            .get_mut(&(sid, idx))
            .is_some_and(|batch| batch.emit(&mut self.ranges, focus, fid, constraint, stamp, out))
        {
            return;
        }
        // Per-focus fallback: a non-batchable constraint, a focus outside the primed
        // set (a nested / `sh:shape` data-graph validation), or a single-focus shape.
        let mut by = shapes.deactivations(&constraint.deactivated_by);
        if constraint.deactivated || by.any(|idx| self.is_true_for(idx, focus)) {
            return;
        }
        let Some(prepared) = &constraint.prepared else {
            return; // ill-formed sh:select — skipped (lenient, per crate policy)
        };
        let data = self.data.graph();
        prepared.evaluate(
            data,
            focus,
            constraint,
            |fields| stamp(focus.clone(), fields),
            out,
        );
    }

    /// SHACL §6 evaluation for one activated SPARQL-based constraint
    /// component occurrence. The validator (kind-specific or generic) runs with
    /// `$this`, the bound parameter VALUES (`$paramName`) and (on a property
    /// shape) `$PATH` pre-bound; ASK validators additionally run per VALUE NODE
    /// with `$value` pre-bound (ASK=false → one violation for that value),
    /// SELECT validators run once per focus node (§5.2 solution→result mapping).
    #[allow(clippy::too_many_arguments)]
    fn eval_custom_component(
        &mut self,
        sid: usize,
        focus: &Term,
        values: &[Term],
        cidx: usize,
        args: &[(usize, Term)],
        path_validator: Option<&PreparedComponentValidator>,
        out: &mut Vec<ValidationResult>,
    ) {
        let comp: &ComponentDef = &self.shapes.components[cidx];
        let shape = &self.shapes.shapes[sid];
        let is_property_shape = shape.path.is_some();
        // `$PATH` pre-binding (SHACL §6.3): a property shape whose
        // chosen validator references `$PATH` carries a per-shape re-parsed
        // validator (built at model-build time, with the shape's property-path
        // expression substituted). Prefer it; otherwise use the shared one.
        let validator = match path_validator {
            Some(v) => v,
            None => match comp.validator_for(is_property_shape) {
                Some(v) => v,
                None => return, // no usable validator for this shape kind (lenient)
            },
        };
        let messages = &validator.messages;
        let limits = self.limits.clone();
        let component_iri = match &comp.node {
            Term::NamedNode(n) => n.as_str().to_string(),
            // A blank-node component has no IRI for sh:sourceConstraintComponent;
            // fall back to the generic SPARQL component IRI.
            _ => sh("SPARQLConstraintComponent"),
        };

        // Parameter pre-bindings, common to every value node / the SELECT run.
        // `$paramName` ← bound arg; absent optionals contribute no binding.
        let param_bindings = args
            .iter()
            .map(|(p, term)| (comp.parameters[*p].var.as_str(), term));
        // `$PATH` (SHACL §6.3): a property PATH, not a term, so it cannot ride the
        // VALUES table the `$this`/`$value`/`$paramName` bindings use. Instead the
        // chosen validator is RE-PARSED per property shape with the path's SPARQL
        // property-path form textually substituted (the `path_validator` above) —
        // the same approach the §5.2 `sh:sparql` path takes. `$this`/`$value`/the
        // parameters still pre-bind through VALUES below.
        let shape_path = shape.path.clone();
        let severity = shape.severity.clone();
        let shape_messages = shape.messages.clone();
        let shape_node = shape.node.clone();
        let data = self.data.graph();
        let variables = validator.shape_variables;
        let graph_name = variables.graph_name();
        // `$currentShape` and `$shapesGraph`, where the validator reads them.
        let shape_bindings = variables.bindings(Some(&shape.node), graph_name.as_ref());

        match &validator.prepared {
            PreparedValidator::Ask(query) => {
                // One ASK per value node; ASK=false (constraint not satisfied) is a
                // violation reported on that value (SHACL §6.3).
                for v in values {
                    if limits.stopped(out.len()) {
                        break;
                    }
                    let mut bindings: Vec<(&str, &Term)> = vec![("this", focus), ("value", v)];
                    bindings.extend(param_bindings.clone().chain(shape_bindings.clone()));
                    if crate::sparql::ask_violates(query, data, &bindings, variables.shapes_graph) {
                        let result_messages =
                            crate::sparql::substitute_message_bindings(messages, &bindings);
                        let default_message = format!(
                            "Value does not satisfy constraint component <{component_iri}>"
                        );
                        out.push(limits.counted(ValidationResult {
                            focus_node: focus.clone(),
                            path: shape_path.clone(),
                            value: Some(v.clone()),
                            source_shape: shape_node.clone(),
                            // A SPARQL-based constraint COMPONENT has no single
                            // `sh:SPARQLConstraint` node (sq-mue75).
                            source_constraint: None,
                            source_component: component_iri.clone(),
                            severity: severity.clone(),
                            messages: if result_messages.is_empty() {
                                shape_messages.clone()
                            } else {
                                result_messages
                            },
                            default_message,
                            details: Vec::new(),
                        }));
                    }
                }
            }
            PreparedValidator::Select(query) => {
                // One SELECT per focus node; each solution is a violation.
                let mut bindings: Vec<(&str, &Term)> = vec![("this", focus)];
                bindings.extend(param_bindings.chain(shape_bindings));
                crate::sparql::select_validate(
                    query,
                    data,
                    focus,
                    &bindings,
                    variables.shapes_graph,
                    messages,
                    |fields| {
                        limits.counted(ValidationResult {
                        focus_node: focus.clone(),
                        path: fields.path.or_else(|| shape_path.clone()),
                        value: fields.value,
                        source_shape: shape_node.clone(),
                        // A SPARQL-based constraint COMPONENT has no single
                        // `sh:SPARQLConstraint` node (sq-mue75).
                        source_constraint: None,
                        source_component: component_iri.clone(),
                        severity: severity.clone(),
                        messages: if fields.messages.is_empty() {
                            shape_messages.clone()
                        } else {
                            fields.messages
                        },
                        default_message: fields.default_message,
                        details: Vec::new(),
                        })
                    },
                    out,
                );
            }
        }
    }

    /// Compare each value node's exact key against the shape's target nodes.
    fn eval_unique_values_for(
        &mut self,
        sid: usize,
        focus: &Term,
        values: &[Term],
        props: &[String],
        out: &mut Vec<ValidationResult>,
    ) {
        // The shape's target nodes (cached once per shape, reused across foci).
        let targets = self.unique_values_targets(sid);
        for v in values {
            let sig_v = value_signature(&self.data, v, props);
            if sig_v.iter().all(|s| s.is_empty()) {
                continue; // V has no values for any property — never a violation
            }
            if targets
                .iter()
                .any(|other| other != v && value_signature(&self.data, other, props) == sig_v)
            {
                out.push(self.result(
                    sid,
                    focus,
                    None,
                    "UniqueValuesForConstraintComponent",
                    "Another target node has the same values for the unique properties".into(),
                ));
            }
        }
    }

    /// The (deduplicated) target nodes of shape `sid`, for `sh:uniqueValuesFor`.
    /// Memoised on first use so a shape's whole-target scan happens once even
    /// though the constraint is evaluated once per focus node.
    fn unique_values_targets(&mut self, sid: usize) -> Vec<Term> {
        if let Some(cached) = self.uvf_targets.get(&sid) {
            return cached.clone();
        }
        let targets = self.focus_nodes(sid);
        self.uvf_targets.insert(sid, targets.clone());
        targets
    }

    #[allow(clippy::too_many_arguments)] // one call site per range component; a struct would obscure it
    fn range(
        &mut self,
        sid: usize,
        comp_idx: usize,
        focus: &Term,
        values: &[Term],
        bound: &Term,
        accept: &[Ordering],
        component: &str,
        out: &mut Vec<ValidationResult>,
    ) {
        // A numeric bound is read once per validation run, not once per value.
        let numeric = self
            .num_bounds
            .entry((sid, comp_idx))
            .or_insert_with(|| NumBound::of(bound).map(Rc::new))
            .clone();
        for v in values {
            let ord = match (&numeric, v) {
                (Some(nb), Term::Literal(l)) => {
                    let dt = l.datatype().as_str();
                    num_kind(dt).and_then(|kind| nb.cmp_value(l.value(), kind, dt))
                }
                // A non-literal never compares with a number.
                (Some(_), _) => None,
                (None, _) => cmp_terms(v, bound),
            };
            let ok = match ord {
                Some(ord) => accept.contains(&ord),
                None => false, // not comparable: constraint not satisfied
            };
            if !ok {
                out.push(self.result(
                    sid,
                    focus,
                    Some(v.clone()),
                    component,
                    format!("Value is out of range relative to {bound}"),
                ));
            }
        }
    }

    fn regex_for(&mut self, source: &str, flags: Option<&str>) -> Option<Rc<regex::Regex>> {
        let key = format!("{}\u{0}{}", source, flags.unwrap_or(""));
        self.regexes
            .entry(key)
            .or_insert_with(|| {
                regex::Regex::new(&compose_pattern(source, flags))
                    .ok()
                    .map(Rc::new)
            })
            .clone()
    }

    /// (sq-lz99x) Records a diagnostic for an uncompilable
    /// `sh:pattern` that was SKIPPED, de-duplicated per (shape, pattern, flags) so
    /// it is reported once regardless of how many focus nodes / values the shape
    /// has. The recorded message carries the `regex` crate's own compile error
    /// (recomputed here — only on the rare skip path), which names the unsupported
    /// construct (e.g. look-around).
    fn note_pattern_skipped(&mut self, sid: usize, source: &str, flags: Option<&str>) {
        let shape = self.shapes.shapes[sid].node.clone();
        let component = sh("PatternConstraintComponent");
        let needle = format!("\"{source}\"");
        let already = self.diagnostics.iter().any(|d| {
            d.source_shape == shape
                && d.source_component == component
                && d.message.contains(&needle)
        });
        if already {
            return;
        }
        let detail = match regex::Regex::new(&compose_pattern(source, flags)) {
            Err(e) => e.to_string(),
            // Unreachable: this is only called when `regex_for` returned None, but
            // be defensive rather than panic.
            Ok(_) => "the pattern did not compile".to_string(),
        };
        let flag_note = match flags {
            Some(f) if !f.is_empty() => format!(" (flags \"{f}\")"),
            _ => String::new(),
        };
        self.diagnostics.push(ShapeDiagnostic {
            source_shape: shape,
            source_component: component,
            message: format!(
                "sh:pattern \"{source}\"{flag_note} did not compile and was SKIPPED \
                 (the constraint reports no violations); the Rust regex engine has no \
                 lookahead/lookbehind, matching the XML Schema regex flavour the SHACL \
                 spec ties sh:pattern to. regex error: {detail}"
            ),
        });
    }
}

/// (sq-lz99x) Builds the final regex source for a `sh:pattern` /
/// `sh:flags` pair: the supported XPath-regex flags (`i`/`m`/`s`/`x`/`U`) are
/// turned into a leading inline `(?...)` group. Shared by [`Validator::regex_for`]
/// (compile + match) and [`Validator::note_pattern_skipped`] (recompute the error)
/// so both see byte-identical input.
///
/// (sq-8ro) XPath-regex divergences from the Rust `regex` crate are
/// translated here: the XPath F&O `q` flag (literal-pattern mode — only `i` keeps
/// its effect alongside it, mirroring the engine's `build_regex`), and the
/// XPath/XSD `\i` / `\I` / `\c` / `\C` name-character classes (see
/// [`translate_xpath_escapes`]).
fn compose_pattern(source: &str, flags: Option<&str>) -> String {
    let flags = flags.unwrap_or("");
    if flags.contains('q') {
        // Literal-pattern mode: every pattern character matches itself, which
        // also suppresses the other flags' metacharacters — per XPath, only `i`
        // is combinable with `q`.
        let escaped = regex::escape(source);
        return if flags.contains('i') {
            format!("(?i){}", escaped)
        } else {
            escaped
        };
    }
    let source = translate_xpath_escapes(source);
    let mut inline = String::new();
    for f in flags.chars() {
        if matches!(f, 'i' | 'm' | 's' | 'x' | 'U') {
            inline.push(f);
        }
    }
    if inline.is_empty() {
        source
    } else {
        format!("(?{inline}){source}")
    }
}

/// XML 1.0 `NameStartChar` as a Rust-regex character-class BODY (no brackets).
macro_rules! xml_name_start_char {
    () => {
        concat!(
            r":A-Z_a-z\x{C0}-\x{D6}\x{D8}-\x{F6}\x{F8}-\x{2FF}\x{370}-\x{37D}",
            r"\x{37F}-\x{1FFF}\x{200C}-\x{200D}\x{2070}-\x{218F}\x{2C00}-\x{2FEF}",
            r"\x{3001}-\x{D7FF}\x{F900}-\x{FDCF}\x{FDF0}-\x{FFFD}\x{10000}-\x{EFFFF}"
        )
    };
}
const XML_NAME_START_CHAR: &str = xml_name_start_char!();
/// XML 1.0 `NameChar` (`NameStartChar` plus `-` `.` digits #xB7 combining marks).
const XML_NAME_CHAR: &str = concat!(
    xml_name_start_char!(),
    r"\-.0-9\x{B7}\x{300}-\x{36F}\x{203F}-\x{2040}"
);

/// (sq-8ro) Translates the XPath/XSD multi-character escapes the Rust
/// `regex` crate does not recognise — `\i` (XML `NameStartChar`), `\c` (XML
/// `NameChar`) and their complements `\I` / `\C` — into bracketed character
/// classes. The replacement is a bracketed class even INSIDE `[...]`: the Rust
/// regex syntax accepts nested classes, so `[\c!]` becomes `[[…]!]` with the
/// correct union (and `[^\i]` the correct complement-of-union) semantics. Every
/// other escape pair passes through untouched, so `\\i` stays a literal
/// backslash + `i` and constructs the Rust engine genuinely lacks (look-around)
/// still land on the sq-lz99x skip-with-diagnostic path.
fn translate_xpath_escapes(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('i') => {
                out.push('[');
                out.push_str(XML_NAME_START_CHAR);
                out.push(']');
            }
            Some('I') => {
                out.push_str("[^");
                out.push_str(XML_NAME_START_CHAR);
                out.push(']');
            }
            Some('c') => {
                out.push('[');
                out.push_str(XML_NAME_CHAR);
                out.push(']');
            }
            Some('C') => {
                out.push_str("[^");
                out.push_str(XML_NAME_CHAR);
                out.push(']');
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            // A trailing lone backslash: pass through (an invalid regex either
            // way — it takes the skip-with-diagnostic path).
            None => out.push('\\'),
        }
    }
    out
}

/// (sq-f8gu) The DISTINCT members of `members` that appear more than
/// once (each duplicated value listed once, in first-seen order). Uses exact
/// `Term` equality — the same notion `view::dedup` uses for the `sh:uniqueMembers`
/// constraint itself — so the per-duplicate `sh:detail` sub-results agree exactly
/// with the top-level violation decision.
fn duplicate_members(members: &[Term]) -> Vec<Term> {
    let mut seen: rustc_hash::FxHashSet<&Term> = rustc_hash::FxHashSet::default();
    let mut reported: rustc_hash::FxHashSet<&Term> = rustc_hash::FxHashSet::default();
    let mut out = Vec::new();
    for m in members {
        if !seen.insert(m) && reported.insert(m) {
            out.push(m.clone());
        }
    }
    out
}

/// (sq-vg3y) True iff value node `v` matches the single `sh:nodeKind`
/// IRI `kind` (SHACL §4.6.1): an IRI matches sh:IRI / sh:BlankNodeOrIRI /
/// sh:IRIOrLiteral; a blank node matches sh:BlankNode / sh:BlankNodeOrIRI /
/// sh:BlankNodeOrLiteral; a literal matches sh:Literal / sh:BlankNodeOrLiteral /
/// sh:IRIOrLiteral. A list-form `sh:nodeKind` is the OR over its members.
fn node_kind_matches(v: &Term, kind: &str) -> bool {
    let local = kind.strip_prefix(crate::model::SH).unwrap_or(kind);
    match v {
        Term::NamedNode(_) => matches!(local, "IRI" | "BlankNodeOrIRI" | "IRIOrLiteral"),
        Term::BlankNode(_) => {
            matches!(local, "BlankNode" | "BlankNodeOrIRI" | "BlankNodeOrLiteral")
        }
        Term::Literal(_) => matches!(local, "Literal" | "BlankNodeOrLiteral" | "IRIOrLiteral"),
        Term::Triple(_) => local == "TripleTerm",
    }
}

/// (sq-vg3y) A default message for a set-valued `sh:datatype` /
/// `sh:nodeKind` constraint (`label` = "datatype" / "node kind"): the single IRI
/// reads naturally, the list form reads "any of <…> <…>".
fn iri_set_message(label: &str, iris: &[String]) -> String {
    match iris {
        [one] => format!("Value does not have {label} <{one}>"),
        many => {
            let joined = many
                .iter()
                .map(|i| format!("<{i}>"))
                .collect::<Vec<_>>()
                .join(" ");
            format!("Value does not have any of the allowed {label}s {joined}")
        }
    }
}

/// (sq-vg3y) The `sh:uniqueValuesFor` signature of a node: for each
/// listed property (IN ORDER), the SORTED, deduplicated set of its data-graph
/// values (rendered as terms). Two nodes share a key iff their signatures are
/// equal — exact term match, so `"04"^^xsd:byte` ≠ `"4"^^xsd:integer`.
fn value_signature(data: &GraphView, node: &Term, props: &[String]) -> Vec<Vec<String>> {
    props
        .iter()
        .map(|p| {
            let mut vs: Vec<String> = data
                .objects(node, p)
                .iter()
                .map(|t| t.to_string())
                .collect();
            vs.sort();
            vs.dedup();
            vs
        })
        .collect()
}

/// (sq-sx15d) A line-break character for `sh:singleLine`: line feed
/// (U+000A), carriage return (U+000D), form feed (U+000C) or vertical tab
/// (U+000B). The W3C `singleLine-001` test exercises all four.
fn is_line_break(c: char) -> bool {
    matches!(c, '\u{000A}' | '\u{000D}' | '\u{000C}' | '\u{000B}')
}

/// The string a value node contributes to sh:minLength/maxLength/pattern:
/// the IRI string or the literal's lexical form; blank nodes have none (fail).
fn string_repr(t: &Term) -> Option<String> {
    match t {
        Term::NamedNode(n) => Some(n.as_str().to_string()),
        Term::Literal(l) => Some(l.value().to_string()),
        _ => None,
    }
}

// ---- id-level twins of the value-check helpers (sq-7d3dj.33.4) ------
// Each mirrors its Term-level twin decision-for-decision over the dictionary's
// zero-copy record parts, so the id fast arms in `eval_component` report exactly
// what the Term-level arms would (differential-tested in `lib.rs::idfast_*`).

/// Id twin of the `Component::Datatype` value check: a literal whose
/// (well-formed) datatype is in the allowed set. An inline id IS a canonical
/// `xsd:integer` literal (always well-formed); a stored literal checks its
/// zero-copy record parts; IRIs / blank nodes / triple terms are not literals.
fn datatype_ok_id(g: &GraphView, id: Id, dts: &[String]) -> bool {
    if is_inline(id) {
        return dts.iter().any(|dt| dt == XSD_INTEGER);
    }
    match g.graph().dict().term_parts(id) {
        TermParts::Lit {
            value,
            datatype,
            lang,
        } => {
            dts.iter().any(|dt| dt == datatype)
                && well_formed_parts(value, datatype, lang.is_some())
        }
        _ => false,
    }
}

/// Id twin of [`node_kind_matches`] (single `sh:nodeKind` IRI vs one value id).
fn node_kind_matches_id(g: &GraphView, id: Id, kind: &str) -> bool {
    let local = kind.strip_prefix(crate::model::SH).unwrap_or(kind);
    if is_inline(id) {
        // Inline ids are xsd:integer literals.
        return matches!(local, "Literal" | "BlankNodeOrLiteral" | "IRIOrLiteral");
    }
    match g.graph().dict().term_parts(id) {
        TermParts::Iri { .. } => matches!(local, "IRI" | "BlankNodeOrIRI" | "IRIOrLiteral"),
        TermParts::Lit { .. } => {
            matches!(local, "Literal" | "BlankNodeOrLiteral" | "IRIOrLiteral")
        }
        TermParts::Blank(_) => {
            matches!(local, "BlankNode" | "BlankNodeOrIRI" | "BlankNodeOrLiteral")
        }
        // Keep the id and Term paths consistent for RDF 1.2 triple terms.
        TermParts::Triple(_) => local == "TripleTerm",
    }
}

/// Id twin of [`string_repr`]: the string a `sh:pattern` / length constraint
/// checks — zero-copy for stored literals (the hot case) and for prefix-less
/// IRIs; blank nodes and triple terms have none (`None` ⇒ violation, matching
/// the Term-level arms).
fn string_repr_id<'g>(g: &GraphView<'g>, id: Id) -> Option<Cow<'g, str>> {
    if is_inline(id) {
        // Inline xsd:integer: its canonical lexical form (rare on this path).
        return match g.term_of(id) {
            Term::Literal(l) => Some(Cow::Owned(l.value().to_string())),
            _ => None,
        };
    }
    match g.graph().dict().term_parts(id) {
        TermParts::Iri { prefix, suffix } => Some(if prefix.is_empty() {
            Cow::Borrowed(suffix)
        } else {
            Cow::Owned(format!("{prefix}{suffix}"))
        }),
        TermParts::Lit { value, .. } => Some(Cow::Borrowed(value)),
        TermParts::Blank(_) | TermParts::Triple(_) => None,
    }
}

/// HTTP-style basic language-range match: exact (case-insensitive) or prefix
/// followed by `-` (so `en` matches `en-GB`); `*` matches any tag.
fn lang_matches(lang: &str, range: &str) -> bool {
    if range == "*" {
        return !lang.is_empty();
    }
    let lang = lang.to_ascii_lowercase();
    let range = range.to_ascii_lowercase();
    lang == range || (lang.starts_with(&range) && lang.as_bytes().get(range.len()) == Some(&b'-'))
}

/// SHACL membership for `sh:hasValue` / `sh:in`: RDF-term equality (SHACL 1.0
/// §4.8.1–4.8.2), not SPARQL value equality. Two distinct literals with one value
/// (`"1"^^xsd:integer` and `"01"^^xsd:integer`) are different members.
fn equal_value(a: &Term, b: &Term) -> bool {
    a == b
}

/// SPARQL-operator-style comparison of two terms; `None` when not comparable
/// (non-literals, or literals of incompatible / unordered types).
pub(crate) fn cmp_terms(a: &Term, b: &Term) -> Option<Ordering> {
    match (a, b) {
        (Term::Literal(la), Term::Literal(lb)) => cmp_literals(la, lb),
        _ => None,
    }
}

fn cmp_literals(a: &Literal, b: &Literal) -> Option<Ordering> {
    let (da, db) = (a.datatype(), b.datatype());
    let (da, db) = (da.as_str(), db.as_str());
    if let (Some(ka), Some(kb)) = (num_kind(da), num_kind(db)) {
        return cmp_numeric(a.value(), ka, da, b.value(), kb, db);
    }
    if a.language().is_none()
        && b.language().is_none()
        && da == xsd("string")
        && db == xsd("string")
    {
        return Some(a.value().cmp(b.value()));
    }
    if da == xsd("boolean") && db == xsd("boolean") {
        let pa = parse_bool(a.value())?;
        let pb = parse_bool(b.value())?;
        return Some(pa.cmp(&pb));
    }
    if is_date_time(da) || is_date_time(db) {
        return cmp_temporal(a.value(), da, b.value(), db);
    }
    None
}

/// The least of several terms that are all comparable, or `None`. A value that is less than
/// it is less than all of them.
fn least(terms: &[Term]) -> Option<&Term> {
    // Exact numbers are rounded to compare them with one of these. Then the least one can be
    // less than another, but not the value that is less than the least one.
    let rounds = |t: &Term| match t {
        Term::Literal(l) => num_kind(l.datatype().as_str()) >= Some(NumKind::Float),
        _ => false,
    };
    let (first, rest) = terms.split_first().filter(|(_, rest)| !rest.is_empty())?;
    let least = rest.iter().try_fold(first, |least, t| {
        Some(if cmp_terms(t, least)?.is_lt() {
            t
        } else {
            least
        })
    })?;
    (!terms.iter().any(rounds)).then_some(least)
}

/// The one numeric comparison every SHACL constraint uses (`sh:lessThan`,
/// `sh:lessThanOrEquals`, `sh:min/maxInclusive`, `sh:min/maxExclusive`): SPARQL `<` / `=`
/// on the values (SHACL Core §4.3), with XPath's promotion to the least common type.
///
/// Two `xsd:decimal` / integer-family values compare EXACTLY, at any length, by their
/// lexicals: XSD gives both types arbitrary precision, so neither may round through `f64`
/// (`1.000000000000000015` is below `1.00000000000000002`, and `18446744073709551616` is
/// above `18446744073709551615`). Otherwise an `xsd:double` operand promotes the pair to
/// `f64`, and an `xsd:float` operand (with no double) to `f32`, each operand converted from
/// its lexical with one correctly-rounded conversion, whatever its length.
/// `None` (incomparable, so a validation result) for an ill-typed lexical, such as
/// `"1.5"^^xsd:integer` or an out-of-range `xsd:byte`, or a `NaN` operand.
fn cmp_numeric(a: &str, ka: NumKind, da: &str, b: &str, kb: NumKind, db: &str) -> Option<Ordering> {
    match ka.max(kb) {
        NumKind::Double => floating::<f64>(a, ka, da)?.partial_cmp(&floating::<f64>(b, kb, db)?),
        NumKind::Float => floating::<f32>(a, ka, da)?.partial_cmp(&floating::<f32>(b, kb, db)?),
        _ => Some(cmp_decimal_parts(
            exact_parts(a, ka, da)?,
            exact_parts(b, kb, db)?,
        )),
    }
}

/// The XSD numeric datatypes, in XPath promotion order: a pair compares in the greater kind.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum NumKind {
    /// `xsd:integer`.
    Integer,
    /// An `xsd:integer` subtype, whose lexical carries a facet range.
    IntegerSubtype,
    Decimal,
    Float,
    Double,
}

/// A valid exact (integer-family or decimal) lexical, split for [`cmp_decimal_parts`]:
/// `(negative, integer digits without leading zeros, fraction digits without trailing
/// zeros)`. `None` if `v` is not a valid lexical of its datatype. A raw RDF lexical gets no
/// XSD whitespace processing, so a padded value is ill-typed.
fn exact_parts<'a>(v: &'a str, kind: NumKind, dt: &str) -> Option<(bool, &'a str, &'a str)> {
    let b = v.as_bytes();
    let n = b.len();
    let (neg, start) = match b.first()? {
        b'-' => (true, 1),
        b'+' => (false, 1),
        _ => (false, 0),
    };
    // One pass: ASCII digits, plus at most one `.` in a decimal.
    let mut point = n;
    for (j, &c) in b.iter().enumerate().skip(start) {
        if !c.is_ascii_digit() {
            if c != b'.' || kind != NumKind::Decimal || point != n {
                return None;
            }
            point = j;
        }
    }
    if n - start == usize::from(point != n) {
        return None; // no digit at all
    }
    if kind == NumKind::IntegerSubtype && !sparq_core::numeric_literal_valid(v, dt) {
        return None;
    }
    let mut int_start = start;
    while int_start < point && b[int_start] == b'0' {
        int_start += 1;
    }
    let (frac_start, mut frac_end) = if point == n { (n, n) } else { (point + 1, n) };
    while frac_end > frac_start && b[frac_end - 1] == b'0' {
        frac_end -= 1;
    }
    Some((neg, &v[int_start..point], &v[frac_start..frac_end]))
}

/// An operand promoted to the floating type `F` from its lexical: an XSD float/double
/// spelling (`INF`, `-INF`, `NaN`, exponents) for a float/double operand, or the decimal
/// lexical of an exact operand once [`exact_parts`] accepts it. An `xsd:float` read into
/// `f64` is its `f32` value widened, as XPath promotes the float value, not the lexical.
fn floating<F: XsdFloat>(v: &str, kind: NumKind, dt: &str) -> Option<F> {
    match kind {
        NumKind::Double => F::from_f64(parse_xsd_f64(v)?),
        NumKind::Float => Some(F::from_f32(parse_xsd_f32(v)?)),
        _ => {
            exact_parts(v, kind, dt)?;
            v.parse().ok()
        }
    }
}

/// The two floating promotion targets.
trait XsdFloat: std::str::FromStr + PartialOrd {
    /// `None` when narrowing a double would be needed: a double operand always puts the pair
    /// in the `f64` tier, so this never narrows.
    fn from_f64(v: f64) -> Option<Self>;
    fn from_f32(v: f32) -> Self;
}

impl XsdFloat for f64 {
    fn from_f64(v: f64) -> Option<f64> {
        Some(v)
    }
    fn from_f32(v: f32) -> f64 {
        f64::from(v)
    }
}

impl XsdFloat for f32 {
    fn from_f64(_: f64) -> Option<f32> {
        None
    }
    fn from_f32(v: f32) -> f32 {
        v
    }
}

/// A numeric range bound, prepared for [`cmp_numeric`]'s comparison against many values.
struct NumBound {
    kind: NumKind,
    /// The split lexical of a valid exact bound.
    exact: Option<(bool, Box<str>, Box<str>)>,
    /// The bound promoted to each floating type (`f32` is unused for a double bound, which
    /// always puts the pair in the `f64` tier).
    f64: Option<f64>,
    f32: Option<f32>,
}

impl NumBound {
    /// `None` for a non-numeric bound. An ill-typed numeric bound compares with nothing.
    fn of(bound: &Term) -> Option<NumBound> {
        let Term::Literal(l) = bound else { return None };
        let (v, dt) = (l.value(), l.datatype().as_str());
        let kind = num_kind(dt)?;
        let exact = match kind {
            NumKind::Float | NumKind::Double => None,
            _ => exact_parts(v, kind, dt).map(|(n, i, f)| (n, i.into(), f.into())),
        };
        Some(NumBound {
            kind,
            exact,
            f64: floating::<f64>(v, kind, dt),
            f32: floating::<f32>(v, kind, dt),
        })
    }

    /// [`cmp_numeric`] of a value against this bound.
    fn cmp_value(&self, v: &str, kind: NumKind, dt: &str) -> Option<Ordering> {
        match kind.max(self.kind) {
            NumKind::Double => floating::<f64>(v, kind, dt)?.partial_cmp(&self.f64?),
            NumKind::Float => floating::<f32>(v, kind, dt)?.partial_cmp(&self.f32?),
            _ => {
                let (n, i, f) = self.exact.as_ref()?;
                Some(cmp_decimal_parts(exact_parts(v, kind, dt)?, (*n, i, f)))
            }
        }
    }
}

/// The one temporal comparison every SHACL constraint uses (`sh:lessThan`,
/// `sh:lessThanOrEquals`, `sh:min/maxInclusive`, `sh:min/maxExclusive`), through the
/// engine's exact comparator (#3526). `None` (incomparable, so a validation result)
/// for a temporal paired with anything of another family: a date against a dateTime,
/// either against an `xsd:time`, a temporal against a non-temporal. Within a family the
/// ±14h mixed-timezone window is decided on exact instants and an ill-formed raw
/// lexical (a timezone-free dateTimeStamp, a padded value: XSD whitespace processing
/// does not apply to an RDF literal) compares as nothing.
fn cmp_temporal(a: &str, da: &str, b: &str, db: &str) -> Option<Ordering> {
    let time = xsd("time");
    if da == time && db == time {
        // An xsd:time is a dateTime on the XSD reference date (1972-12-31). The strict
        // dateTime parser checks the whole lexical first (fields, hour 24 only as
        // 24:00:00 with a zero fraction, timezone); a value it rejects compares with
        // nothing. Only then is a valid hour 24 read as midnight of the same day.
        let dt = xsd("dateTime");
        let on_ref = |v: &str| -> Option<String> {
            let anchored = format!("1972-12-31T{v}");
            ExactTemporal::of_lit(&anchored, &dt)?;
            Some(match v.strip_prefix("24:00:00") {
                Some(rest) => format!("1972-12-31T00:00:00{}", rest.trim_start_matches(['.', '0'])),
                None => anchored,
            })
        };
        let (a, b) = (on_ref(a)?, on_ref(b)?);
        return ExactTemporal::of_lit(&a, &dt)?.compare(ExactTemporal::of_lit(&b, &dt)?);
    }
    if !(is_exact_temporal(da) && is_exact_temporal(db)) {
        return None;
    }
    ExactTemporal::of_lit(a, da)?.compare(ExactTemporal::of_lit(b, db)?)
}

fn xsd(local: &str) -> String {
    format!("{XSD}{local}")
}

fn num_kind(dt: &str) -> Option<NumKind> {
    Some(match dt.strip_prefix(XSD)? {
        "integer" => NumKind::Integer,
        "decimal" => NumKind::Decimal,
        "double" => NumKind::Double,
        "float" => NumKind::Float,
        "long" | "int" | "short" | "byte" | "nonNegativeInteger" | "positiveInteger"
        | "nonPositiveInteger" | "negativeInteger" | "unsignedLong" | "unsignedInt"
        | "unsignedShort" | "unsignedByte" => NumKind::IntegerSubtype,
        _ => return None,
    })
}

fn is_exact_temporal(dt: &str) -> bool {
    let Some(local) = dt.strip_prefix(XSD) else {
        return false;
    };
    matches!(local, "dateTime" | "date" | "dateTimeStamp")
}

fn is_date_time(dt: &str) -> bool {
    let Some(local) = dt.strip_prefix(XSD) else {
        return false;
    };
    matches!(local, "dateTime" | "date" | "time" | "dateTimeStamp")
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Seconds-since-epoch of an XSD date/time lexical value plus whether it
/// carries an explicit timezone (an untimezoned value is normalised AS IF UTC;
/// against a timezoned value it is ordered via the ±14h determinate window —
/// see `cmp_literals`).
fn timestamp(value: &str, dt: &str) -> Option<(f64, bool)> {
    let local = dt.strip_prefix(XSD)?;
    let v = value.trim();
    let (date_part, rest) = match local {
        "time" => ("2000-01-01", v),
        "date" => {
            // The date may carry a timezone suffix directly.
            let split = date_tz_split(v);
            (&v[..split], &v[split..])
        }
        _ => {
            let i = v.find('T')?;
            (&v[..i], &v[i + 1..])
        }
    };
    let (y, m, d) = parse_date(date_part)?;
    let (mut rest, mut secs) = (rest, 0.0f64);
    if local != "date" {
        let tz_at = rest
            .char_indices()
            .find(|(i, c)| *c == 'Z' || ((*c == '+' || *c == '-') && *i > 0))
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let time_part = &rest[..tz_at];
        rest = &rest[tz_at..];
        // xsd:dateTime / dateTimeStamp REQUIRE a time after the 'T'; the old code left
        // secs=0 for an empty time part, accepting "2024-01-01T" / "2024-01-01TZ". Reject it. 1616.
        if time_part.is_empty() {
            return None;
        }
        let mut it = time_part.split(':');
        let h: f64 = parse_time_field(it.next()?, 2)?;
        let mi: f64 = parse_time_field(it.next()?, 2)?;
        // Seconds may carry a fractional part (ss.sss…); validate the integral part shape.
        let s = parse_seconds_field(it.next().unwrap_or("00"))?;
        if it.next().is_some() {
            return None;
        }
        // Range-check the fields: hour 0..=24 (24 only as 24:00:00), minute/second
        // 0..=59. The old code accepted out-of-range values like 99:99:99. 1616.
        if h > 24.0 || mi > 59.0 || s >= 60.0 || (h == 24.0 && (mi != 0.0 || s != 0.0)) {
            return None;
        }
        secs = h * 3600.0 + mi * 60.0 + s;
    }
    let tz_offset_secs = parse_tz(rest)?;
    let has_tz = !rest.is_empty();
    // xsd:dateTimeStamp requires an explicit timezone; a timezone-less value is NOT in
    // its lexical space (this is the sole lexical difference from xsd:dateTime). See review 1616.
    if local == "dateTimeStamp" && !has_tz {
        return None;
    }
    Some((
        days_from_civil(y, m, d) as f64 * 86_400.0 + secs - tz_offset_secs,
        has_tz,
    ))
}

/// The byte index where a date lexical's optional timezone suffix starts.
fn date_tz_split(v: &str) -> usize {
    if v.ends_with('Z') {
        return v.len() - 1;
    }
    // ±hh:mm — but the leading sign of a negative year is not a timezone.
    if v.len() > 6 {
        let tail = &v[v.len() - 6..];
        if (tail.starts_with('+') || tail.starts_with('-')) && tail.as_bytes()[3] == b':' {
            return v.len() - 6;
        }
    }
    v.len()
}

fn parse_tz(s: &str) -> Option<f64> {
    if s.is_empty() || s == "Z" {
        return Some(0.0);
    }
    let (sign, rest) = match s.as_bytes()[0] {
        b'+' => (1.0, &s[1..]),
        b'-' => (-1.0, &s[1..]),
        _ => return None,
    };
    let mut it = rest.split(':');
    // Enforce the fixed ±hh:mm shape and the XSD timezone range (≤ ±14:00). The old
    // bare f64 parse accepted "+9:5", "+99:99", etc. 1616.
    let h = parse_time_field(it.next()?, 2)?;
    let m = parse_time_field(it.next()?, 2)?;
    if it.next().is_some() || h > 14.0 || m > 59.0 || (h == 14.0 && m != 0.0) {
        return None;
    }
    Some(sign * (h * 3600.0 + m * 60.0))
}

/// Parse a fixed-width all-digit time field (hh / mm) of exactly `width` digits.
/// Rejects signs, whitespace, and wrong widths the bare f64 parse would otherwise accept. 1616.
fn parse_time_field(s: &str, width: usize) -> Option<f64> {
    if s.len() != width || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parse the seconds field `ss` or `ss.sss…`: two leading digits, an optional fraction
/// of one-or-more digits. Returns the numeric value (range-checked by the caller). 1616.
fn parse_seconds_field(s: &str) -> Option<f64> {
    let (int_part, frac_ok) = match s.split_once('.') {
        Some((i, f)) => (i, !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit())),
        None => (s, true),
    };
    if !frac_ok || int_part.len() != 2 || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_date(s: &str) -> Option<(i64, u32, u32)> {
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let mut it = s.split('-');
    let ys = it.next()?;
    let ms = it.next()?;
    let ds = it.next()?;
    // XSD lexical space is fixed-width: yyyy (≥4 digits), mm, dd, all ASCII digits.
    // The plain f64/u32 parse below accepts e.g. "+04" or whitespace; enforce the shape. 1616.
    if ys.len() < 4
        || !ys.bytes().all(|b| b.is_ascii_digit())
        || ms.len() != 2
        || !ms.bytes().all(|b| b.is_ascii_digit())
        || ds.len() != 2
        || !ds.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let y: i64 = ys.parse().ok()?;
    let m: u32 = ms.parse().ok()?;
    let d: u32 = ds.parse().ok()?;
    // Reject impossible calendar days (e.g. 2024-02-30, 2023-02-29, 2024-04-31): the
    // old check only rejected d>31, so February 30th and April 31st passed as well-formed. 1616.
    if it.next().is_some() || m == 0 || m > 12 || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some((if neg { -y } else { y }, m, d))
}

/// Days in a (proleptic-Gregorian) month, accounting for leap years. The `y` is the
/// signed calendar year as written (sign applied by the caller); leap rules are sign-symmetric for
/// the purpose of day-count here. See review 1616.
fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

use sparq_core::civil::days_from_civil;

/// Is the literal's lexical form in the lexical space of its (known XSD)
/// datatype? Unknown datatypes are accepted (no lexical check possible).
pub(crate) fn well_formed(l: &Literal) -> bool {
    well_formed_parts(l.value(), l.datatype().as_str(), l.language().is_some())
}

/// (sq-7d3dj.33.4) The body of [`well_formed`] over raw literal parts,
/// so the id-level datatype arm can check a stored literal's zero-copy record
/// (`Dict::term_parts`) without constructing an `oxrdf::Literal`. `has_lang`
/// covers both a plain language tag and a `lang--dir` RDF 1.2 slot (only
/// presence matters here, exactly as `l.language().is_some()` did).
fn well_formed_parts(v: &str, dt: &str, has_lang: bool) -> bool {
    let Some(local) = dt.strip_prefix(XSD) else {
        return dt != RDF_LANG_STRING || has_lang;
    };
    match local {
        "integer" => parse_integer(v).is_some(),
        "long" => in_range(v, i64::MIN as i128, i64::MAX as i128),
        "int" => in_range(v, i32::MIN as i128, i32::MAX as i128),
        "short" => in_range(v, i16::MIN as i128, i16::MAX as i128),
        "byte" => in_range(v, i8::MIN as i128, i8::MAX as i128),
        "nonNegativeInteger" => parse_integer(v).map(|n| n >= 0).unwrap_or(false),
        "positiveInteger" => parse_integer(v).map(|n| n > 0).unwrap_or(false),
        "nonPositiveInteger" => parse_integer(v).map(|n| n <= 0).unwrap_or(false),
        "negativeInteger" => parse_integer(v).map(|n| n < 0).unwrap_or(false),
        "unsignedLong" => in_range(v, 0, u64::MAX as i128),
        "unsignedInt" => in_range(v, 0, u32::MAX as i128),
        "unsignedShort" => in_range(v, 0, u16::MAX as i128),
        "unsignedByte" => in_range(v, 0, u8::MAX as i128),
        "decimal" => is_decimal(v),
        "float" | "double" => is_float(v),
        "boolean" => parse_bool(v).is_some(),
        "dateTime" | "dateTimeStamp" | "date" | "time" => timestamp(v, dt).is_some(),
        _ => true,
    }
}

fn parse_integer(v: &str) -> Option<i128> {
    let body = v.strip_prefix(['+', '-']).unwrap_or(v);
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse().ok()
}

fn in_range(v: &str, lo: i128, hi: i128) -> bool {
    parse_integer(v)
        .map(|n| n >= lo && n <= hi)
        .unwrap_or(false)
}

fn is_decimal(v: &str) -> bool {
    let body = v.strip_prefix(['+', '-']).unwrap_or(v);
    if body.is_empty() {
        return false;
    }
    let mut dots = 0;
    let mut digits = 0;
    for b in body.bytes() {
        match b {
            b'.' => dots += 1,
            b'0'..=b'9' => digits += 1,
            _ => return false,
        }
    }
    dots <= 1 && digits > 0
}

fn is_float(v: &str) -> bool {
    if matches!(v, "NaN" | "INF" | "-INF" | "+INF") {
        return true;
    }
    let (mantissa, exp) = match v.find(['e', 'E']) {
        Some(i) => (&v[..i], Some(&v[i + 1..])),
        None => (v, None),
    };
    if !is_decimal(mantissa) {
        return false;
    }
    match exp {
        None => true,
        Some(e) => parse_integer(e).is_some(),
    }
}

fn compare_sets<T: Eq + std::hash::Hash>(
    comp: &Component,
    values: &[T],
    others: &[T],
    mut report: impl FnMut(&T, &'static str, String),
) {
    fn membership<T: Eq + std::hash::Hash>(items: &[T]) -> impl Fn(&T) -> bool + '_ {
        let set = (items.len() > 8).then(|| items.iter().collect::<FxHashSet<_>>());
        move |item| match &set {
            Some(set) => set.contains(item),
            None => items.contains(item),
        }
    }

    let contains = membership(others);
    for v in values {
        match comp {
            Component::Equals(p) if !contains(v) => report(
                v,
                "EqualsConstraintComponent",
                format!("Value missing from {}", p.to_turtle()),
            ),
            Component::Disjoint(p) if contains(v) => report(
                v,
                "DisjointConstraintComponent",
                format!("Value shared with {}", p.to_turtle()),
            ),
            Component::SubsetOf(p) if !contains(v) => report(
                v,
                "SubsetOfConstraintComponent",
                format!("Value not in the value set of {}", p.to_turtle()),
            ),
            _ => {}
        }
    }
    if let Component::Equals(p) = comp {
        let contains = membership(values);
        for o in others {
            if !contains(o) {
                report(
                    o,
                    "EqualsConstraintComponent",
                    format!("Value of {} missing from the path values", p.to_turtle()),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_set_comparisons_preserve_order_and_avoid_pairwise_scans() {
        thread_local! { static CHECKS: Cell<usize> = const { Cell::new(0) }; }
        #[derive(Eq)]
        struct Value(i32);
        impl std::hash::Hash for Value {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                state.write_i32(self.0);
            }
        }
        impl PartialEq for Value {
            fn eq(&self, other: &Self) -> bool {
                CHECKS.set(CHECKS.get() + 1);
                self.0 == other.0
            }
        }

        let path = Path::Predicate("urn:p".into());
        let left: Vec<_> = (0..128).chain([1, 0]).map(Value).collect();
        let right: Vec<_> = (2..130).rev().chain([129]).map(Value).collect();
        for (component, expected) in [
            (
                Component::Equals(path.clone()),
                vec![0, 1, 1, 0, 129, 128, 129],
            ),
            (Component::SubsetOf(path.clone()), vec![0, 1, 1, 0]),
            (Component::Disjoint(path), (2..128).collect()),
        ] {
            let mut actual = Vec::new();
            CHECKS.set(0);
            compare_sets(&component, &left, &right, |v, _, _| actual.push(v.0));
            assert_eq!(actual, expected);
            assert!(CHECKS.get() < left.len() * right.len() / 4);
        }
    }

    fn ttl(body: &str) -> Graph {
        let prefixes = "@prefix ex: <urn:ex:> . @prefix sh: <http://www.w3.org/ns/shacl#> .";
        Graph::load_str(&format!("{prefixes} {body}"), "turtle").unwrap()
    }

    #[test]
    fn closed_by_types_skips_empty_property_paths() {
        let shapes = ttl("ex:S sh:targetNode ex:doc ;
                          sh:property [ sh:path ex:author ; sh:node ex:Agent ; sh:closed sh:ByTypes ],
                                      [ sh:path ex:editor ; sh:node ex:Agent ; sh:closed sh:ByTypes ] .
                          ex:Agent sh:property [ sh:path ex:name ], [ sh:path ex:email ] .");
        let model = ShapesModel::parse(&shapes);
        for (links, builds, violations) in [
            ("", 0, 0),
            ("ex:doc ex:author ex:a .", 1, 0),
            ("ex:doc ex:editor ex:b .", 1, 1),
        ] {
            let data = ttl(&format!(
                "ex:doc ex:title 'Report' . ex:a ex:name 'A' . ex:b ex:extra 1 . {links}"
            ));
            let run = || crate::validate_with_model(&data, &model);
            let before = CLOSED_BASE_BUILDS.with(Cell::get);
            let report = run();
            assert_eq!(
                CLOSED_BASE_BUILDS.with(Cell::get) - before,
                builds,
                "{links}"
            );
            let reference = with_id_fastpath_disabled(run);
            assert_eq!(format!("{report:?}"), format!("{reference:?}"));
            assert_eq!(report.results.len(), violations);
            assert_eq!(report.conforms, violations == 0);
        }
    }

    /// Every way in which one shape refers to another, with cycles, shared shapes,
    /// repeated values and statement overrides.
    #[test]
    fn heap_frames_match_the_call_stack() {
        let shapes = ttl("
            ex:A sh:targetClass ex:T ; sh:message 'A' ;
                sh:property [ sh:path ex:next ; sh:minCount 1 ; sh:node ex:A ],
                            [ sh:path ex:next ; sh:property ex:Name ; sh:not ex:Bad ] ;
                sh:property ex:Name, ex:Members, ex:Loop ;
                sh:node ex:B {| sh:message 'node of A' ; sh:severity sh:Warning |} .
            ex:B sh:or ( ex:Bad ex:Named ex:C ) ; sh:xone ( ex:Named ex:C ) ; sh:and ( ex:B ex:C ex:C ) .
            ex:C sh:property [ sh:path ex:next ; sh:someValue ex:Bad ] ; sh:node ex:A .
            ex:Name sh:path ex:name ; sh:minCount 1 ; sh:datatype ex:none .
            ex:Named sh:property ex:Name ; sh:deactivated false .
            ex:Bad sh:in ( ex:b ) ; sh:condition ex:Gate .
            ex:Gate sh:property [ sh:path ex:next ; sh:maxCount 1 ] .
            ex:Loop sh:path ex:next ; sh:property ex:Loop, ex:Name .
            ex:Members sh:path ex:list ; sh:memberShape ex:Member .
            ex:Member sh:property [ sh:path ex:name ; sh:minCount 1 ], ex:Members ; sh:node ex:Bad .
            ex:Q sh:targetNode ex:a, ex:b ;
                sh:property [ sh:path ex:next ; sh:qualifiedValueShape ex:Bad ;
                              sh:qualifiedMinCount 1 ; sh:qualifiedValueShapesDisjoint true ],
                            [ sh:path ex:next ; sh:qualifiedValueShape ex:Gate ;
                              sh:qualifiedMaxCount 0 ; sh:qualifiedValueShapesDisjoint true ],
                            [ sh:path ex:next ; sh:reifierShape ex:Named ] .
            ex:W sh:targetWhere ex:Gate ; sh:node ex:Bad .");
        let data = ttl("
            ex:a a ex:T ; ex:next ex:b, ex:c ; ex:list ( ex:b ex:b ex:c ) .
            ex:b a ex:T ; ex:next ex:a {| ex:name 'r' |} ; ex:name 'b' .
            ex:c a ex:T ; ex:next ex:c {| ex:by ex:a |} ; ex:list ( ex:a ) .");
        let native = format!("{:?}", crate::validate(&data, &shapes));
        assert!(native.contains("QualifiedMaxCount") && native.contains("node of A"));
        for depth in 0..4 {
            FORCE_NATIVE_DEPTH.with(|d| d.set(Some(depth)));
            let heap = format!("{:?}", crate::validate(&data, &shapes));
            FORCE_NATIVE_DEPTH.with(|d| d.set(None));
            assert_eq!(heap, native, "call depth {depth}");
        }
    }

    #[test]
    fn closed_keeps_single_focus_predicates_local() {
        let data = ttl("ex:root ex:link ex:a, ex:b .
                        ex:a ex:owner ex:user ; ex:extra 1 . ex:b ex:owner ex:user .");
        for (target, mode, cached) in [
            ("sh:targetNode ex:a", "true", 0),
            ("sh:targetSubjectsOf ex:extra", "true", 0),
            ("sh:targetNode ex:root ; sh:path ex:link", "true", 0),
            ("sh:targetSubjectsOf ex:owner", "true", 1),
            ("sh:targetNode ex:a", "sh:ByTypes", 0),
        ] {
            let shapes = ttl(&format!(
                "ex:S {target} ; sh:closed {mode} ;
                      sh:property [ sh:path ex:owner ; sh:hasValue ex:user ] ."
            ));
            let model = ShapesModel::parse(&shapes);
            let run = || crate::validate_with_model(&data, &model);
            let report = run();
            assert_eq!(
                CLOSED_CACHE_ENTRIES.with(Cell::get),
                cached,
                "{target} {mode}"
            );
            let reference = with_id_fastpath_disabled(run);
            assert_eq!(format!("{report:?}"), format!("{reference:?}"));
            assert_eq!(report.results.len(), 1);
            assert_eq!(
                report.results[0].path,
                Some(Path::Predicate("urn:ex:extra".into()))
            );
        }

        // Both values of a single focus visit the same nested shape.
        let nested = ttl("ex:S sh:targetNode ex:root ; sh:path ex:link ;
                              sh:node [ sh:closed true ; sh:ignoredProperties (ex:owner ex:extra) ] .");
        assert!(crate::validate(&data, &nested).conforms);
        assert_eq!(CLOSED_CACHE_ENTRIES.with(Cell::get), 1);
    }

    #[test]
    fn closed_predicates_are_resolved_once_per_constraint_and_graph() {
        let shapes = ttl(r#"ex:S sh:targetSubjectsOf ex:p ; sh:closed true ;
                    sh:ignoredProperties (ex:q ex:missing "ignored") ;
                    sh:property [ sh:path ex:p ], [ sh:path [ sh:inversePath ex:r ] ] .
               ex:T sh:targetSubjectsOf ex:p ; sh:closed true ;
                    sh:ignoredProperties (ex:p ex:r) ."#);
        let model = ShapesModel::parse(&shapes);
        // Reuse the shapes with different dictionary assignments.
        for first in ["", "ex:x ex:missing ex:q ; ex:r ex:p ."] {
            let data = ttl(&format!(
                "{first} ex:a ex:p 1 ; ex:q 2 ; ex:r 3, 4 . ex:b ex:p 5 ."
            ));
            let run = || crate::validate_with_model(&data, &model);
            let report = run();
            let reference = with_id_fastpath_disabled(run);
            assert_eq!(format!("{report:?}"), format!("{reference:?}"));
            assert_eq!(report.results.len(), 3);

            let mut v = Validator::new(&data, &model, SeverityPolicy::Shacl12);
            for &sid in &model.targeted {
                let mut out = Vec::new();
                let targets = v.focus_nodes(sid);
                let hint = |i: usize| Some(data.id_of(&targets[i]));
                let before = crate::view::ID_LOOKUPS.with(Cell::get);
                v.validate_shape_at(sid, &targets[0], hint(0), &mut out);
                let lookups = crate::view::ID_LOOKUPS.with(Cell::get);
                assert!(lookups > before);
                v.validate_shape_at(sid, &targets[1], hint(1), &mut out);
                assert_eq!(crate::view::ID_LOOKUPS.with(Cell::get), lookups);
            }
        }
    }

    #[test]
    fn closed_by_types_does_not_resolve_unused_inherited_predicates() {
        let data = ttl("ex:a a ex:A ; ex:updated true ; ex:name 'A' .
                        ex:b a ex:B ; ex:updated true ; ex:name 'B' ; ex:extra 1 .
                        ex:other ex:price 2 .");
        let validate = |extra: &str| {
            let shapes = ttl(&format!(
                "@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
                 ex:S sh:targetSubjectsOf ex:updated ; sh:closed sh:ByTypes ;
                      sh:ignoredProperties (ex:updated) .
                 ex:A rdfs:subClassOf ex:Item . ex:B rdfs:subClassOf ex:Item .
                 ex:Item sh:property [ sh:path ex:name ] {extra} ."
            ));
            let model = ShapesModel::parse(&shapes);
            let count = || crate::view::ID_LOOKUPS.with(Cell::get);
            let before = count();
            // Every validation looks up the paths of all shapes once.
            drop(Validator::new(&data, &model, SeverityPolicy::Shacl12));
            let paths = count() - before;
            let before = count();
            let report = crate::validate_with_model(&data, &model);
            let lookups = count() - before - paths;
            assert_eq!(report.results.len(), 1);
            assert_eq!(
                report.results[0].path,
                Some(Path::Predicate("urn:ex:extra".into()))
            );
            (report.to_json(), lookups)
        };
        // One additional predicate exists elsewhere in the data, the other is absent.
        assert_eq!(
            validate(""),
            validate(", [ sh:path ex:price ], [ sh:path ex:sku ]")
        );
    }

    #[test]
    fn closed_by_types_uses_the_types_of_each_value_in_report_order() {
        let mut data = ttl(r#"ex:f ex:link ex:a, ex:b, ex:c, ex:d, ex:e .
               ex:a ex:p 1 ; ex:q 2 ; a ex:A, ex:B ; ex:own true .
               ex:b a ex:B ; ex:p 3, 4 ; ex:q 5 .
               ex:c ex:q 6 ; ex:p 7 .
               ex:d a ex:A ; ex:p 8 ; ex:q "no"@en .
               ex:e a ex:Unknown ; ex:skip 1 ; ex:own 2 .
               ex:root ex:lang "hello"@en ; ex:dir "hi"@ar--rtl ; ex:triple <<(ex:a ex:p ex:b)>> ."#);
        // Graphs supplied as RDF terms can contain unchecked named nodes.
        let iri = oxrdf::NamedNode::new_unchecked;
        data.insert_triple(iri("urn:ex:a"), iri("urn:raw p"), iri("urn:o"))
            .unwrap();
        for (target, count) in [
            ("sh:targetObjectsOf ex:link", 5),
            ("sh:targetNode ex:f ; sh:path ex:link", 5),
            // An unknown focus can still contribute a value via sh:values.
            ("sh:targetNode ex:missing ; sh:values ex:b", 2),
            ("sh:targetObjectsOf ex:lang ; sh:values ex:b", 2),
            ("sh:targetObjectsOf ex:dir ; sh:values ex:b", 2),
            ("sh:targetObjectsOf ex:triple ; sh:values ex:b", 2),
        ] {
            let mut shapes = ttl(&format!(
                r#"ex:S {target} ; sh:closed sh:ByTypes ; sh:severity sh:Warning ;
                        sh:ignoredProperties (ex:skip) ; sh:property [ sh:path ex:own ] .
                   ex:A <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Base .
                   ex:Base sh:property [ sh:path ex:p ] .
                   ex:B sh:node ex:Q . ex:Q sh:property [ sh:path ex:q ], ex:Raw ."#
            ));
            shapes
                .insert_triple(
                    iri("urn:ex:Raw"),
                    iri("http://www.w3.org/ns/shacl#path"),
                    iri("urn:raw p"),
                )
                .unwrap();
            let model = ShapesModel::parse(&shapes);
            let run = || crate::validate_with_model(&data, &model);
            let before = crate::view::TERM_OBJECT_LOOKUPS.with(Cell::get);
            let report = run();
            let reads = crate::view::TERM_OBJECT_LOOKUPS.with(Cell::get) - before;
            let reference = with_id_fastpath_disabled(run);
            assert_eq!(format!("{report:?}"), format!("{reference:?}"), "{target}");
            assert_eq!(report.results.len(), count, "{target}");
            assert!(reads > 0, "{target}");
        }
    }

    #[test]
    fn unique_keys_match_pairwise_search_in_target_order() {
        // a and b collide on both keys, c only on the first. The non-target
        // x shares c's otherwise unique composite key. Empty keys never match.
        let data = ttl(
            "ex:a a ex:T ; ex:k 1, 2 ; ex:scope ex:s ; ex:link ex:c, ex:x, ex:a .
             ex:b a ex:T ; ex:k 2, 1 ; ex:scope ex:s ; ex:link ex:x, ex:d .
             ex:c a ex:T ; ex:k 1, 2 ; ex:link ex:y, ex:z .
             ex:x ex:k 2, 1 . ex:y ex:k 3 .
             ex:d a ex:T . _:e a ex:T . ex:f a ex:T ; ex:k 2 .",
        );
        for (path, keys, expected) in [
            ("", "ex:k", 3),
            ("", "(ex:k ex:scope)", 2),
            ("", "ex:k, (ex:k ex:scope)", 5),
            ("", "ex:missing", 0),
            ("", "(ex:missing ex:k)", 3),
            ("sh:path ex:link ;", "(ex:k ex:scope)", 3),
            ("sh:path ex:absent ;", "ex:k", 0),
        ] {
            let shapes = ttl(&format!(
                "ex:S sh:targetClass ex:T ; sh:targetNode ex:a ; {path}
                   sh:uniqueValuesFor {keys} ."
            ));
            let model = ShapesModel::parse(&shapes);
            let mut v = Validator::new(&data, &model, SeverityPolicy::Shacl12);
            let sid = model.targeted[0];
            let shape = &model.shapes[sid];
            let targets = v.focus_nodes(sid);
            let mut reference = Vec::new();
            let mut expected_lookups = 0;
            for focus in &targets {
                let values = shape
                    .path
                    .as_ref()
                    .map_or_else(|| vec![focus.clone()], |p| p.values(&v.data, focus));
                for component in &shape.components {
                    let Component::UniqueValuesFor(props) = component else {
                        unreachable!()
                    };
                    // Compare property sets directly, independently of the
                    // sorted string keys. Count probes up to the first match.
                    let before = crate::view::TERM_OBJECT_LOOKUPS.with(Cell::get);
                    let signature = |node| -> Vec<FxHashSet<Term>> {
                        props
                            .iter()
                            .map(|p| v.data.objects(node, p).into_iter().collect())
                            .collect()
                    };
                    for value in &values {
                        let key = signature(value);
                        if key.iter().any(|part| !part.is_empty())
                            && targets.iter().any(|t| t != value && signature(t) == key)
                        {
                            reference.push(focus);
                        }
                    }
                    expected_lookups += crate::view::TERM_OBJECT_LOOKUPS.with(Cell::get) - before;
                }
            }
            assert_eq!(reference.len(), expected);
            let lookups = crate::view::TERM_OBJECT_LOOKUPS.with(Cell::get);
            let report = crate::validate_with_model(&data, &model);
            assert_eq!(report.conforms, expected == 0);
            assert!(report.results.iter().all(|r| r.value.is_none()));
            let actual: Vec<_> = report.results.iter().map(|r| &r.focus_node).collect();
            assert_eq!(actual, reference, "{path} {keys}");
            assert_eq!(
                crate::view::TERM_OBJECT_LOOKUPS.with(Cell::get),
                lookups + expected_lookups,
                "{path} {keys}"
            );
        }
    }

    #[test]
    fn standalone_uniqueness_reads_each_key_once_until_a_match() {
        // Serial parsing places the matching peer halfway through the targets.
        let mut text = String::from("@prefix ex: <urn:ex:> . ");
        for i in 0..80 {
            text.push_str(&format!("ex:u{i} a ex:User ; ex:email ex:e{i} . "));
        }
        text.push_str("ex:applicant a ex:User ; ex:email ex:e40 .");
        let data = Graph::load_str(&text, "trig").unwrap();
        let shapes = ttl("ex:S sh:targetClass ex:User ; sh:uniqueValuesFor ex:email .");
        let model = ShapesModel::parse(&shapes);
        let sid = model.targeted[0];
        // Count both term and ID lookups so a second pass over the keys is visible.
        let reads = || {
            crate::view::TERM_OBJECT_LOOKUPS.with(Cell::get)
                + crate::view::OUTGOING_POINT_SCANS.with(Cell::get)
        };
        for graph in [&data, &data.fork().into_compressed()] {
            assert!(!graph.store().has_overlay());
            let checks = ["applicant", "u1"].map(|name| {
                let focus = oxrdf::NamedNode::new(format!("urn:ex:{name}"))
                    .unwrap()
                    .into();
                let before = reads();
                let holds = conforms_node(graph, &model, sid, &focus, SeverityPolicy::Shacl12);
                (holds, reads() - before)
            });
            // Read the focus, then peers up to and including u40, or all except self.
            assert_eq!(checks, [(false, 42), (true, 81)]);
        }
    }

    #[test]
    fn indexed_focus_ids_reach_properties_in_target_order() {
        let data = ttl(
            "ex:Sub <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:T .
             ex:a a ex:T, ex:Sub ; ex:p ex:a, ex:b, 42 .
             ex:b a ex:Sub ; ex:p ex:a . _:c a ex:T ; ex:p ex:b .",
        );
        for (target, count, lookups) in [
            ("sh:targetClass ex:T", 3, 0),
            ("a sh:ShapeClass", 3, 0),
            ("sh:targetClass ex:Sub", 2, 0),
            ("sh:targetSubjectsOf ex:p", 3, 0),
            ("sh:targetObjectsOf ex:p", 3, 0),
            ("sh:targetClass ex:T ; sh:targetNode ex:a, ex:absent", 4, 4),
            ("sh:targetSubjectsOf ex:missing", 0, 0),
        ] {
            let shapes = ttl(&format!(
                "ex:T a sh:NodeShape ; {target} ; sh:uniqueValuesFor ex:p ;
                   sh:property [ sh:path ex:p ; sh:maxCount 1 ] ;
                   sh:property [ sh:path ex:missing ; sh:minCount 1 ] ."
            ));
            let model = ShapesModel::parse(&shapes);
            assert_eq!(crate::count_focus_nodes(&data, &model), count, "{target}");
            let before = FOCUS_LOOKUPS.with(Cell::get);
            let report = crate::validate_with_model(&data, &model);
            assert_eq!(FOCUS_LOOKUPS.with(Cell::get) - before, lookups, "{target}");
            assert_eq!(
                report.results.len(),
                count + usize::from(count > 0),
                "{target}"
            );
            let reference = with_id_fastpath_disabled(|| crate::validate_with_model(&data, &model));
            assert_eq!(format!("{report:?}"), format!("{reference:?}"), "{target}");
        }
    }

    fn assert_indexed_report(data: &Graph, case: &str, results: usize, reads: usize) {
        let model = ShapesModel::parse(&ttl(case));
        let run = || crate::validate_with_model(data, &model);
        let before = crate::view::TERM_READS.with(Cell::get);
        let actual = run();
        let materialized = crate::view::TERM_READS.with(Cell::get) - before;
        let reference = with_id_fastpath_disabled(run);
        assert_eq!(actual.results.len(), results, "{case}");
        assert_eq!(format!("{actual:?}"), format!("{reference:?}"), "{case}");
        assert_eq!(materialized, reads, "{case}");
    }

    #[test]
    fn indexed_unique_checks_retain_the_term_walk() {
        let data = ttl("ex:a a ex:T ; ex:k 1, 2 ; ex:other ex:x .
             ex:b a ex:T ; ex:k 2, 1 . ex:c a ex:T ; ex:k 1 .
             ex:d a ex:T . ex:e a ex:T .");
        // The ordinary walk materializes the focus list once for the shape
        // and once for its cached uniqueness targets, even for empty keys.
        for (keys, extra, count) in [
            ("ex:k", "", 2),
            ("ex:absent", "", 0),
            ("(ex:k ex:other)", "", 0),
            ("(ex:k ex:absent)", "", 2),
            ("ex:absent", "sh:nodeKind sh:IRI ;", 0),
        ] {
            let case = format!("ex:S sh:targetClass ex:T ; {extra} sh:uniqueValuesFor {keys} .");
            assert_indexed_report(&data, &case, count, 10);
        }
        let literals = "ex:S sh:targetObjectsOf ex:k ; sh:uniqueValuesFor ex:absent .";
        assert_indexed_report(&data, literals, 0, 4);
    }

    #[test]
    fn indexed_properties_only_resolve_foci_for_reports() {
        let data = ttl(
            "ex:Sub <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:T .
             ex:a a ex:T, ex:Sub ; ex:p ex:x, ex:y . ex:b a ex:Sub ; ex:p ex:x .
             ex:c a ex:T . ex:x a ex:Item . ex:y a ex:Item .
             ex:t ex:link ex:a, ex:b, ex:c ; ex:mixed ex:a, ex:b, 42 .",
        );
        let class = "sh:targetClass ex:T";
        let covered = "sh:path ex:p ; sh:nodeKind sh:IRI ; sh:class ex:Item ; sh:maxCount 2";
        let counts = "sh:path ex:p ; sh:minCount 1 ; sh:maxCount 1";
        let siblings = "sh:targetClass ex:T ; sh:property [ sh:path ex:p ; sh:maxCount 1 ]";
        let disabled = "sh:targetClass ex:T ; sh:property ex:P {| sh:deactivated true |}";
        let inverse = "sh:path [ sh:inversePath ex:link ] ; sh:minCount 1";
        let sequence = "sh:path ( ex:p ex:absent ) ; sh:maxCount 0";
        let nested = "sh:path ex:p ; sh:property [ sh:path ex:q ; sh:maxCount 1 ]";
        let annotated = "sh:path ex:p ; sh:datatype ex:Absent {| sh:deactivated true |}";
        let conditional = "sh:path ex:p ; sh:condition [ sh:in (ex:b) ] ; sh:maxCount 0";
        let failing = r#"sh:path ex:q ; sh:minCount 1 ;
            sh:sparql [ sh:select "SELECT $this (true AS ?failure) WHERE {}" ]"#;
        for (target, property, results, reads) in [
            (class, covered, 0, 0),
            (class, counts, 2, 2),
            (siblings, counts, 3, 2),
            (
                class,
                "sh:path ex:p ; sh:minCount 2 ; sh:hasValue ex:x",
                3,
                2,
            ),
            (class, "sh:path ex:p ; sh:datatype ex:Absent", 3, 5),
            (
                class,
                "sh:path ex:p ; sh:equals ex:p ; sh:disjoint ex:link",
                0,
                0,
            ),
            ("sh:targetSubjectsOf ex:p", covered, 0, 0),
            ("sh:targetObjectsOf ex:link", covered, 0, 0),
            (class, inverse, 0, 0),
            (class, sequence, 0, 0),
            (class, r#"sh:path ex:p ; sh:pattern "^urn:""#, 0, 0),
            (class, r#"sh:path ex:p ; sh:pattern "[""#, 0, 0),
            // Mixed targets, recursion and shape-level checks still need terms.
            ("sh:targetObjectsOf ex:mixed", covered, 0, 3),
            ("sh:targetClass ex:T ; sh:nodeKind sh:IRI", covered, 0, 3),
            ("sh:targetClass ex:T ; sh:deactivated true", counts, 0, 3),
            (
                class,
                "sh:path ex:p ; sh:deactivated true ; sh:maxCount 0",
                0,
                3,
            ),
            (class, "sh:path ex:q ; sh:values ex:v ; sh:minCount 1", 0, 3),
            (class, "sh:path ex:p ; sh:node [ sh:nodeKind sh:IRI ]", 0, 5),
            (class, "sh:nodeKind sh:IRI", 0, 3),
            (disabled, counts, 0, 3),
            (class, nested, 0, 6),
            (class, annotated, 0, 3),
            (class, conditional, 1, 3),
            // A processing failure discards this property's results, preserving siblings.
            (siblings, failing, 1, 3),
        ] {
            let case = format!(
                r#"ex:S {target} ; sh:property ex:P, ex:Q .
                   ex:P {property} ; sh:severity sh:Warning ; sh:message "problem" .
                   ex:Q sh:path ex:absent ; sh:maxCount 0 ."#
            );
            assert_indexed_report(&data, &case, results, reads);
        }
    }

    #[test]
    fn indexed_properties_decline_the_whole_shape_for_non_leaf_siblings() {
        let data = ttl("ex:a a ex:T ; ex:p ex:b . ex:b a ex:T ; ex:p ex:a .");
        for (inner, count) in [
            ("ex:P . ex:P sh:path ex:p ; sh:property ex:P", 2),
            ("ex:P . ex:P sh:path ex:p ; sh:node ex:S", 4),
            ("ex:P . ex:P sh:path ex:p ; sh:node ex:Other", 4),
            ("[ sh:path ex:p ; sh:node ex:S ]", 4),
            ("[ sh:path ex:p ; sh:node ex:Other ]", 4),
        ] {
            let shapes = ttl(&format!(
                "ex:S sh:targetClass ex:T ;
                   sh:property [ sh:path ex:q ; sh:minCount 1 ] ;
                   sh:property {inner} .
                 ex:Other sh:nodeKind sh:Literal ."
            ));
            let model = ShapesModel::parse(&shapes);
            let run = || {
                let before = PROPERTY_FRAMES.with(Cell::get);
                let report = crate::validate_with_model(&data, &model);
                (report, PROPERTY_FRAMES.with(Cell::get) - before)
            };
            let (actual, frames) = run();
            let (reference, expected_frames) = with_id_fastpath_disabled(run);
            assert_eq!(format!("{actual:?}"), format!("{reference:?}"));
            assert_eq!(actual.results.len(), count, "{inner}");
            assert_eq!(frames, expected_frames, "{inner}");
        }
    }

    #[test]
    fn nested_property_resolves_a_changed_focus() {
        let data = ttl("ex:a a ex:T ; ex:p ex:b ; ex:q 1 .");
        let shapes = ttl("ex:S sh:targetClass ex:T ;
               sh:property [ sh:path ex:p ; sh:property [ sh:path ex:q ; sh:minCount 1 ] ] .");
        let before = FOCUS_LOOKUPS.with(Cell::get);
        let report = crate::validate(&data, &shapes);
        assert_eq!(FOCUS_LOOKUPS.with(Cell::get) - before, 1);
        assert_eq!(report.results.len(), 1);
        assert_eq!(report.results[0].focus_node.to_string(), "<urn:ex:b>");
    }

    // The two objects differ only at the innermost IRI. They materialize
    // as distinct terms at depth 64 and as the same term at depth 65.
    fn check_triple_term_foci(shape: &str) {
        let shapes = ttl(shape);
        for depth in [64, 65] {
            let objects = ["<urn:o0>", "<urn:o1>"].map(|leaf| {
                format!(
                    "{}{leaf}{}",
                    "<<( <urn:s> <urn:q> ".repeat(depth),
                    " )>>".repeat(depth)
                )
            });
            // Both shapes conform only for a single object reachable via r.
            for (count, linked) in [(1, 0), (2, 0), (2, 1)] {
                let mut text = String::new();
                for object in &objects[..count] {
                    text.push_str(&format!("<urn:a> <urn:p> {object} .\n"));
                }
                text.push_str(&format!("<urn:b> <urn:r> {} .\n", objects[linked]));
                let data = Graph::load_str(&text, "ntriples").unwrap();
                let report = crate::validate_strict(&data, &shapes).unwrap();
                let conforms = depth == 64 && count == 1;
                assert_eq!(report.conforms, conforms, "{depth}/{count}/{linked}");
                assert_eq!(report.results.len(), usize::from(!conforms));
                let reference =
                    with_id_fastpath_disabled(|| crate::validate_strict(&data, &shapes).unwrap());
                assert_eq!(format!("{report:?}"), format!("{reference:?}"));
            }
        }
    }

    #[test]
    fn indexed_triple_term_foci_are_distinct_by_term_before_conditions() {
        check_triple_term_foci(
            "ex:S sh:targetObjectsOf <urn:p> ;
               sh:condition [ sh:path [ sh:inversePath <urn:r> ] ; sh:maxCount 0 ] ;
               sh:nodeKind sh:IRI .",
        );
    }

    #[test]
    fn nested_properties_resolve_materialized_triple_term_foci() {
        check_triple_term_foci(
            "ex:S sh:targetNode <urn:a> ; sh:node [
               sh:property [ sh:path <urn:p> ; sh:node [
                 sh:property [ sh:path [ sh:inversePath <urn:r> ] ; sh:minCount 1 ]
               ] ]
             ] .",
        );
    }

    fn check_directional_foci(shape: &str, predicate: &str) {
        let shapes = ttl(shape);
        for tag in ["en--ltr", "ar--rtl"] {
            let text = format!(r#"<urn:other> <urn:{predicate}> "Hello"@{tag} ."#);
            let (mut dict, mut rows) = Graph::parse_to_triples(&text, "nt").unwrap();
            // N3 log:langlit interns the whole tag with rdf:langString. The
            // parser uses rdf:dirLangString for the same directional term.
            let parsed = rows[0][2];
            let inferred = dict.intern_lit("Hello", RDF_LANG_STRING, Some(tag));
            assert_ne!(parsed, inferred);
            assert_eq!(dict.term(parsed), dict.term(inferred));
            rows.push([dict.intern_iri("urn:s"), dict.intern_iri("urn:p"), inferred]);
            let data = Graph::from_parts(dict, rows);
            let report = crate::validate_strict(&data, &shapes).unwrap();
            let reference =
                with_id_fastpath_disabled(|| crate::validate_strict(&data, &shapes).unwrap());
            assert!(!reference.conforms);
            assert_eq!(reference.results.len(), 1);
            assert_eq!(format!("{report:?}"), format!("{reference:?}"), "{tag}");
        }
    }

    #[test]
    fn indexed_directional_foci_resolve_inverse_paths_by_term() {
        check_directional_foci(
            "ex:S sh:targetObjectsOf <urn:p> ;
               sh:path [ sh:inversePath <urn:q> ] ; sh:maxCount 0 .",
            "q",
        );
    }

    #[test]
    fn indexed_directional_foci_are_distinct_by_term() {
        check_directional_foci(
            "ex:S sh:targetObjectsOf <urn:p> ; sh:nodeKind sh:IRI .",
            "p",
        );
    }

    #[test]
    fn nested_properties_resolve_materialized_directional_foci() {
        check_directional_foci(
            "ex:S sh:targetNode <urn:s> ; sh:path <urn:p> ; sh:node [
               sh:property [ sh:path [ sh:inversePath <urn:q> ] ; sh:maxCount 0 ]
             ] .",
            "q",
        );
    }

    #[test]
    fn reports_build_component_iris_to_length() {
        let data = ttl("ex:a a ex:T . ex:b a ex:T .");
        let shapes = ttl(r#"ex:S sh:targetClass ex:T ; sh:class ex:Other ;
               sh:sparql [ sh:select "SELECT $this WHERE {}" ] ."#);
        let report = crate::validate(&data, &shapes);
        let mut components: Vec<_> = report.results.iter().map(|r| &r.source_component).collect();
        components.sort();
        assert_eq!(components.len(), 4);
        for (component, kind) in components
            .iter()
            .zip(["Class", "Class", "SPARQL", "SPARQL"])
        {
            assert_eq!(
                component.as_str(),
                format!("http://www.w3.org/ns/shacl#{kind}ConstraintComponent")
            );
            assert_eq!(component.capacity(), component.len());
        }
    }

    #[test]
    fn indexed_select_sizes_the_report_from_matching_edges() {
        // The class reaches the batch threshold. Targeting subjects of
        // ex:p yields the same matches from a smaller set of foci.
        let padding: String = (0..26).map(|n| format!("ex:t{n} a ex:T . ")).collect();
        let data = ttl(&format!(
            r#"ex:a a ex:T ; ex:p ex:x, ex:y, ex:z ; ex:flag true, false .
               ex:b a ex:T ; ex:p ex:y, ex:x ; ex:flag true ; ex:bad true .
               ex:c a ex:T ; ex:p ex:z ; ex:flag false .
               ex:d a ex:T ; ex:p ex:y, ex:z, ex:x ; ex:flag true ; ex:bad true .
               ex:e a ex:T ; ex:p ex:x, "hello"@fr .
               ex:f a ex:T .
               ex:x ex:q ex:yes . ex:y ex:q ex:yes . ex:z ex:q ex:no . {padding}"#
        ));
        let second = r#"ex:U sh:targetClass ex:T ;
            sh:sparql [ sh:select "SELECT $this ?value WHERE { $this <urn:ex:flag> ?value }" ] ."#;
        let class = "sh:targetClass ex:T";
        let small = "sh:targetSubjectsOf ex:p";
        let join = "$this ex:p ?v . ?v ex:q ex:yes";
        for (target, projection, pattern, extra, count, reads, capacity) in [
            (class, "?value", "$this ex:p ?value", "", 11, 5, 11),
            (class, "?path", "$this ex:p ?path", "", 11, 5, 11),
            (class, "?message", "$this ex:p ?message", "", 11, 5, 11),
            (class, "", join, "", 7, 4, 7),
            (class, "?value", "$this ex:q ?value", "", 0, 0, 0),
            (class, "?value", "$this ex:p ?value", second, 16, 9, 16),
            (class, "?failure", "$this ex:flag ?failure", "", 2, 4, 4),
            (class, "?failure", "$this ex:bad ?failure", "", 0, 2, 0),
            (small, "?value", "$this ex:p ?value", "", 11, 5, 16),
        ] {
            let shapes = ttl(&format!(
                r#"ex:S {target} ; sh:sparql ex:Q .
                   ex:Q sh:message "For {{$this}} and {{?value}}"@en ;
                     sh:select """PREFIX ex: <urn:ex:> SELECT $this {projection} WHERE {{ {pattern} }}""" .
                   {extra}"#
            ));
            let model = ShapesModel::parse(&shapes);
            let run = || crate::validate_with_model(&data, &model);
            let before = crate::view::TERM_READS.with(Cell::get);
            let report = run();
            let read = crate::view::TERM_READS.with(Cell::get) - before;
            let reference = with_sparql_batching_disabled(|| with_id_fastpath_disabled(run));
            assert_eq!(format!("{report:?}"), format!("{reference:?}"));
            assert_eq!(report.results.len(), count, "{pattern}");
            assert_eq!(!report.diagnostics.is_empty(), projection == "?failure");
            assert_eq!(read, reads, "{pattern}");
            assert_eq!(report.results.capacity(), capacity, "{pattern}");
        }
    }

    #[test]
    fn indexed_select_streams_when_other_targets_share_the_report() {
        let targets: String = (0..48)
            .map(|i| format!("ex:t{i} a ex:T ; ex:p ex:x, ex:y . "))
            .collect();
        let before = "ex:A a sh:NodeShape ; sh:targetNode ex:t0 ; sh:nodeKind sh:Literal .";
        let after = "ex:Z a sh:NodeShape ; sh:targetNode ex:t0 ; sh:nodeKind sh:Literal .";
        let linked = "ex:Z a sh:NodeShape ; sh:nodeKind sh:Literal .";
        for (first, last, link, count) in [
            (before, after, "", 98),
            (before, "", "", 97),
            ("", linked, "ex:t0 sh:shape ex:Z .", 97),
        ] {
            let data = ttl(&format!("{targets} {link}"));
            let shapes = ttl(&format!(
                r#"{first}
                   ex:S a sh:NodeShape ; sh:targetClass ex:T ; sh:sparql ex:Q .
                   ex:Q sh:select "SELECT ?value WHERE {{ $this <urn:ex:p> ?value }}" .
                   {last}"#
            ));
            let model = ShapesModel::parse(&shapes);
            let run = || crate::validate_with_model(&data, &model);
            let report = run();
            let reference = with_sparql_batching_disabled(run);
            assert_eq!(report.results.len(), count);
            assert_eq!(format!("{report:?}"), format!("{reference:?}"));
            assert_eq!(report.results.capacity(), reference.results.capacity());
        }
    }

    #[test]
    fn indexed_select_materializes_only_matching_iri_targets() {
        let data = ttl(
            "ex:Sub <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:T .
             ex:a a ex:T, ex:Sub, ex:Single ; ex:active true ; ex:p ex:x, ex:y .
             ex:b a ex:Sub ; ex:active true ; ex:p ex:z .
             ex:c a ex:T ; ex:active true . ex:d a ex:T ; ex:active true .
             ex:x ex:q ex:yes . ex:y ex:q ex:yes . ex:z ex:q ex:no .
             ex:t ex:link ex:d, ex:b, ex:c, ex:a ; ex:mixed ex:a, ex:b, 42, _:b .",
        );
        let class = "sh:targetClass ex:T";
        let edge = "$this ex:p ?value";
        let join = "$this ex:p ?value . ?value ex:q ex:yes";
        for (target, extra, pattern, count, reads) in [
            (class, "", edge, 3, 2),
            (class, "", join, 2, 1),
            (class, "", "$this ex:q ?value", 0, 0),
            ("sh:targetSubjectsOf ex:active", "", join, 2, 1),
            ("sh:targetObjectsOf ex:link", "", edge, 3, 2),
            // Mixed targets, shape-level checks and general algebra still need terms.
            ("sh:targetObjectsOf ex:mixed", "", edge, 3, 4),
            (class, "sh:deactivated true ;", edge, 0, 4),
            (
                class,
                r#"sh:deactivated [ sh:sparqlExpr "true" ] ;"#,
                edge,
                0,
                4,
            ),
            (class, "sh:nodeKind sh:IRI ;", edge, 3, 4),
            (class, "sh:path ex:absent ;", edge, 3, 4),
            (class, "sh:values ex:z ;", edge, 3, 4),
            ("sh:targetClass ex:Single", "", edge, 2, 1),
            (class, "sh:condition [ sh:in (ex:b) ] ;", edge, 1, 4),
            (class, "", "$this ex:p ?value FILTER (?value != ex:z)", 2, 4),
        ] {
            for projection in ["?value", "$this"] {
                let shapes = ttl(&format!(
                    r#"ex:S {target} ; {extra} sh:sparql ex:Q .
                       ex:Q sh:message "{{$this}} -> {{?value}}"@en ;
                         sh:select """PREFIX ex: <urn:ex:> SELECT {projection} WHERE {{ {pattern} }}""" ."#
                ));
                let model = ShapesModel::parse(&shapes);
                let run = || crate::validate_with_model(&data, &model);
                let before = crate::view::TERM_READS.with(Cell::get);
                let actual = run();
                let materialized = crate::view::TERM_READS.with(Cell::get) - before;
                let expected = with_sparql_batching_disabled(|| with_id_fastpath_disabled(run));
                assert_eq!(actual.results.len(), count, "{target} {extra} {pattern}");
                assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
                assert_eq!(materialized, reads, "{target} {extra} {pattern}");
            }
        }
    }

    fn check_select_plan(data: &Graph, target: &str, pattern: &str, rows: usize, calls: u64) {
        let shapes = ttl(&format!(
            r#"ex:S {target} ; sh:sparql ex:Q .
               ex:Q sh:message "{{$this}} -> {{?value}}" ;
                    sh:select "PREFIX ex: <urn:ex:> SELECT $this ?value WHERE {{ {pattern} }}" ."#
        ));
        let model = ShapesModel::parse(&shapes);
        let run = || crate::validate_with_model(data, &model);
        let expected = with_sparql_batching_disabled(run);
        let before = crate::sparql::exec_count();
        let actual = run();
        assert_eq!(actual.results.len(), rows, "{target} {pattern}");
        assert_eq!(actual.conforms, rows == 0);
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
        assert_eq!(
            crate::sparql::exec_count() - before,
            calls,
            "{target} {pattern}"
        );
    }

    #[test]
    fn indexed_select_follows_the_scoped_default_graph() {
        use sparq_engine::{with_view, DatasetView, DefaultGraphMode};
        let data = ttl("ex:x a ex:T ; ex:p ex:a . ex:y a ex:T ; ex:p ex:b . ex:a ex:q ex:yes .");
        // Exercise both the ID walk and the materialized target list.
        for target in ["sh:targetClass ex:T", "sh:targetNode ex:x, ex:y"] {
            for (pattern, rows) in [
                ("$this ex:p ?value", 2),
                ("$this ex:p ?value . ?value ex:q ex:yes", 1),
            ] {
                for (default, expected, calls) in [
                    (DefaultGraphMode::Empty, 0, 1),
                    (DefaultGraphMode::StoreDefault, rows, 0),
                ] {
                    let view = DatasetView {
                        base: &data,
                        named: Default::default(),
                        default,
                    };
                    with_view(&view, || {
                        check_select_plan(&data, target, pattern, expected, calls)
                    });
                }
            }
        }
    }

    #[test]
    fn indexed_select_leaves_selective_joins_to_the_engine() {
        for (targets, degree, shared, calls) in [
            (4, 128, false, 1),
            (48, 128, false, 1),
            (48, 128, true, 1),
            (48, 2, false, 0), // A selective test alone need not displace a narrow scan.
        ] {
            let mut text = String::from("ex:o0 ex:q ex:yes . ex:o1 ex:q ex:yes . ");
            for i in 0..targets {
                text.push_str(&format!("ex:s{i} a ex:T . "));
                let start = if shared { 0 } else { degree * i };
                for j in 0..degree {
                    text.push_str(&format!("ex:s{i} ex:p ex:o{} . ", start + j));
                }
            }
            let data = ttl(&text);
            let rows = if shared { 2 * targets } else { 2 };
            for graph in [&data, &data.fork().into_compressed()] {
                for pattern in [
                    "$this ex:p ?value . ?value ex:q ex:yes",
                    "?value ex:q ex:yes . $this ex:p ?value",
                ] {
                    check_select_plan(graph, "sh:targetClass ex:T", pattern, rows, calls);
                }
            }
        }
    }

    #[test]
    fn indexed_select_costs_all_edges_to_shared_objects() {
        // Both graphs have few distinct objects relative to the membership
        // set. One set exceeds the focus budget, the other fits.
        for (members, objects, copies) in [(800, 800, 10), (32, 320, 30)] {
            let mut text = String::from("ex:s0 ex:p ex:m0, ex:m1 . ");
            for i in 0..40 {
                text.push_str(&format!("ex:s{i} a ex:T . "));
            }
            for i in 0..members {
                text.push_str(&format!("ex:m{i} ex:q ex:yes . "));
            }
            for i in 0..objects {
                for j in 0..copies {
                    text.push_str(&format!("ex:s{} ex:p ex:o{i} . ", (i + j) % 40));
                }
            }
            let data = ttl(&text);
            for graph in [&data, &data.fork().into_compressed()] {
                check_select_plan(
                    graph,
                    "sh:targetClass ex:T",
                    "$this ex:p ?value . ?value ex:q ex:yes",
                    2,
                    1,
                );
            }
        }
    }

    #[test]
    fn indexed_select_declines_repeated_probes_when_members_outnumber_edges() {
        // Most matching subjects have no incoming edge. A small set of
        // objects is shared across foci, with two hits in different rows.
        for (degree, members, calls) in [
            (1, 120, 1),
            (2, 120, 1),
            (15, 800, 1),
            (30, 1600, 1),
            (30, 400, 0),
        ] {
            let mut text = String::from("ex:s0 ex:p ex:m1 . ex:s1 ex:p ex:m0 . ");
            for i in 0..members {
                text.push_str(&format!("ex:m{i} ex:q ex:yes . "));
            }
            for i in 0..40 {
                text.push_str(&format!("ex:s{i} a ex:T . "));
                for j in 0..degree {
                    text.push_str(&format!("ex:s{i} ex:p ex:o{} . ", i + j));
                }
            }
            let data = ttl(&text);
            for graph in [&data, &data.fork().into_compressed()] {
                check_select_plan(
                    graph,
                    "sh:targetClass ex:T",
                    "$this ex:p ?value . ?value ex:q ex:yes",
                    2,
                    calls,
                );
            }
        }
    }

    #[test]
    fn sparse_projection_reuses_an_outgoing_range() {
        let mut text = String::from("ex:s7 ex:p ex:z, ex:a . ex:s37 ex:p ex:a . ");
        for i in 0..128 {
            text.push_str(&format!("ex:s{i} a ex:T . "));
        }
        let data = ttl(&text).into_compressed();
        let before = crate::view::OUTGOING_POINT_SCANS.with(Cell::get);
        check_select_plan(&data, "sh:targetClass ex:T", "$this ex:p ?value", 3, 0);
        assert_eq!(crate::view::OUTGOING_POINT_SCANS.with(Cell::get), before);
    }

    #[test]
    fn indexed_select_avoids_repeated_scans_with_pending_deletions() {
        let mut text = String::new();
        let mut removed = String::new();
        for i in 0..1600 {
            text.push_str(&format!("ex:s{i} ex:p ex:v . "));
            if i < 64 {
                text.push_str(&format!("ex:s{i} a ex:T ; ex:r ex:v . "));
            }
            if i < 1280 {
                removed.push_str(&format!("<urn:ex:s{i}> <urn:ex:old> <urn:ex:y> .\n"));
            }
        }
        let mut data = ttl(&(text + &removed));
        let check = |g: &Graph, calls| {
            check_select_plan(g, "sh:targetClass ex:T", "$this ex:p ?value", 64, calls)
        };
        check(&data, 0);
        data.apply_delta_nquads("", &removed).unwrap();
        assert_eq!(data.store().overlay_len(), 1280);
        check(&data, 1);

        // Restoring almost all rows leaves a sparse deletion table. A point
        // scan still traverses its retained capacity for every focus.
        let mut refreshed = data.fork();
        let (_, restored) = removed.split_once('\n').unwrap();
        refreshed.apply_delta_nquads(restored, "").unwrap();
        assert_eq!(refreshed.store().overlay_len(), 1);
        check(&refreshed, 1);

        // A sparse predicate fits a shared range even on compact indexes.
        data.apply_delta_nquads("", "<urn:ex:s1> <urn:ex:r> <urn:ex:v> .")
            .unwrap();
        check_select_plan(&data, "sh:targetClass ex:T", "$this ex:r ?value", 63, 0);
    }

    #[test]
    fn indexed_projection_matches_batched_select_in_focus_order() {
        let data = ttl(r#"ex:a ex:p ex:y, ex:x, ex:z ; ex:b true, false .
               ex:b ex:p ex:x ; ex:b "value"@fr . ex:c ex:p ex:z .
               ex:x ex:q ex:yes . ex:y ex:q ex:yes . ex:z ex:q ex:no .
               ex:outside ex:p ex:y . ex:a ex:link ex:a ; ex:term _:n, 3, "3" .
               _:n ex:p ex:y . ex:b ex:link _:n ."#);
        for (select, indexed, count) in [
            ("SELECT $this ?value WHERE { $this ex:p ?value }", true, 5),
            (
                "SELECT ?value WHERE { $this ex:p ?value . ?value ex:q ex:yes }",
                true,
                3,
            ),
            (
                "SELECT ?value WHERE { ?value ex:q ex:yes . $this ex:p ?value }",
                true,
                3,
            ),
            ("SELECT $this WHERE { $this ex:p ?value }", true, 5),
            ("SELECT ?value WHERE { $this ex:term ?value }", true, 3),
            ("SELECT ?path $this WHERE { $this ex:p ?path }", true, 5),
            (
                "SELECT $this ?message WHERE { $this ex:b ?message }",
                true,
                3,
            ),
            ("SELECT ?failure WHERE { $this ex:b ?failure }", true, 2),
            (
                "SELECT $this ?value WHERE { $this ex:p ?value } ORDER BY DESC(?value)",
                false,
                5,
            ),
            (
                "SELECT DISTINCT $this WHERE { $this ex:p ?value }",
                false,
                3,
            ),
            ("SELECT $this WHERE { $this ex:link $this }", false, 1),
            ("SELECT $this WHERE { $this ?p ex:x }", false, 2),
            ("SELECT $this WHERE { $this ex:p ex:x }", false, 2),
            (
                "SELECT $this ?value WHERE { $this ex:p ?value . $this ex:q ex:yes }",
                false,
                0,
            ),
            (
                "SELECT $this ?value WHERE { $this ex:p ?value . ?value ex:q ?kind }",
                false,
                5,
            ),
            (
                "SELECT $this ?value WHERE { $this ex:p ?value FILTER (?value = ex:x) }",
                false,
                2,
            ),
            ("SELECT $this ?value WHERE { $this ex:p ?other }", false, 5),
            ("SELECT $this ?value WHERE { ?s ex:p ?value }", false, 28),
            (
                "SELECT $this WHERE { $this ex:p ?value . ?value ex:q ex:yes . ?value ex:q ex:no }",
                false,
                0,
            ),
            (
                "SELECT $this ?value FROM <urn:empty> WHERE { $this ex:p ?value }",
                false,
                0,
            ),
        ] {
            let validate = |extra: &str| {
                let shapes = ttl(&format!(
                    r#"ex:S sh:targetNode ex:c, ex:a, ex:missing, ex:b ; {extra} sh:sparql ex:Q .
                       ex:Q sh:message "focus {{$this}}, value {{?value}}, path {{?path}}"@en ;
                         sh:select """PREFIX ex: <urn:ex:> {select}""" ."#
                ));
                let model = ShapesModel::parse(&shapes);
                let before = crate::sparql::exec_count();
                let report = crate::validate_with_model(&data, &model);
                (report, crate::sparql::exec_count() - before)
            };
            // An additional satisfied component forces the reusable VALUES batch.
            let (reference, queries) = validate("sh:nodeKind sh:IRI ;");
            assert_eq!(queries, 1, "{select}");
            assert_eq!(reference.results.len(), count, "{select}");
            let (actual, queries) = validate("");
            assert_eq!(format!("{actual:?}"), format!("{reference:?}"), "{select}");
            assert_eq!(queries, u64::from(!indexed), "{select}");
        }

        // Blank targets need the existing non-ground pre-binding fallback.
        let shapes = ttl(r#"ex:S sh:targetObjectsOf ex:link ; sh:sparql ex:Q .
             ex:Q sh:select "SELECT ?value WHERE { $this <urn:ex:p> ?value }" ."#);
        let before = crate::sparql::exec_count();
        let report = crate::validate(&data, &shapes);
        assert_eq!(crate::sparql::exec_count() - before, 2);
        assert_eq!(report.results.len(), 4);
        let reference = with_sparql_batching_disabled(|| crate::validate(&data, &shapes));
        assert_eq!(format!("{report:?}"), format!("{reference:?}"));
    }

    #[test]
    fn indexed_exists_matches_individual_queries_in_both_directions() {
        use sparq_engine::{with_view, DatasetView, DefaultGraphMode};
        let data = ttl(r#"ex:a a ex:T ; ex:p ex:x, ex:y, ex:b, "hi"@en .
               ex:b a ex:T ; ex:p ex:b . ex:c a ex:T . ex:x ex:p ex:b .
               ex:a ex:child _:n, ex:c ; ex:mixed ex:a, "hello"@en, "hi"@ar--rtl, <<(ex:b ex:p ex:b)>> .
               ex:root ex:link ex:a, _:n . _:n ex:p true ."#);
        let class = "sh:targetClass ex:T";
        let explicit = "sh:targetNode ex:c, ex:missing, ex:b, ex:a";
        let edge = "FILTER EXISTS { $this ex:p ?value }";
        let missing = "FILTER NOT EXISTS { $this ex:p ?value }";
        let nested = "sh:path ex:child ; sh:property ex:S ;";
        let no_incoming = "FILTER NOT EXISTS { ?s ex:p $this }";
        let absent = "FILTER NOT EXISTS { $this ex:absent ?x }";
        let outer = "$this ex:p ?v FILTER EXISTS { $this ex:p ?v }";
        let check = |graph: &Graph,
                     target: &str,
                     extra: &str,
                     projection: &str,
                     body: &str,
                     count,
                     calls| {
            let shapes = ttl(&format!(
                r#"ex:S {target} ; {extra} sh:sparql ex:Q .
                   ex:Q sh:message "Check {{$this}} and {{?value}}"@en ;
                     sh:select """PREFIX ex: <urn:ex:> SELECT {projection} WHERE {{ {body} }}""" ."#
            ));
            let model = ShapesModel::parse(&shapes);
            let run = || crate::validate_with_model(graph, &model);
            let before = crate::sparql::exec_count();
            let reads = crate::view::TERM_READS.with(Cell::get);
            let report = run();
            let decoded = crate::view::TERM_READS.with(Cell::get) - reads;
            let executions = crate::sparql::exec_count() - before;
            let reference = with_sparql_batching_disabled(|| with_id_fastpath_disabled(run));
            assert_eq!(format!("{report:?}"), format!("{reference:?}"), "{body}");
            assert_eq!(report.results.len(), count, "{body}");
            assert_eq!(executions, calls, "{target} {body}");
            if calls == 0 && target == class && extra.is_empty() {
                assert_eq!(decoded, count, "{body}");
            }
        };
        for (target, extra, projection, body, count, calls) in [
            (class, "", "$this", edge, 2, 0),
            (class, "", "$this", missing, 1, 0),
            (class, "", "$this", "FILTER EXISTS { ?s ex:p $this }", 1, 0),
            (class, "", "$this", no_incoming, 2, 0),
            (class, "", "$this", absent, 3, 0),
            // Materialized targets, sibling constraints and paths use VALUES.
            (explicit, "", "$this", edge, 2, 1),
            (explicit, "", "$this", missing, 2, 1),
            (class, "sh:nodeKind sh:IRI ;", "$this", missing, 1, 1),
            (class, "sh:path ex:child ;", "$this", missing, 1, 1),
            // Revisit c and validate an untargeted blank child individually.
            (class, nested, "$this", edge, 3, 2),
            (class, nested, "$this", missing, 2, 2),
            // Preserve scope, equality, projection and pre-binding semantics.
            (class, "", "$this ?value", edge, 2, 1),
            (class, "", "?value", edge, 2, 1),
            (class, "", "$this FROM <urn:empty>", edge, 0, 1),
            (class, "", "$this", outer, 5, 1),
            ("sh:targetObjectsOf ex:link", "", "$this", edge, 2, 2),
            ("sh:targetObjectsOf ex:mixed", "", "$this", edge, 1, 1),
        ] {
            check(&data, target, extra, projection, body, count, calls);
        }
        for (pattern, count) in [
            ("?x ex:p ?y", 3),
            ("$this ex:p $this", 1),
            ("$this ?p ?v", 3),
            ("$this ex:p ex:x", 1),
            ("$this ex:p ?v . ?v ex:p ?w", 2),
            ("$this ex:p ?v FILTER(isIRI(?v))", 2),
        ] {
            let body = format!("FILTER EXISTS {{ {pattern} }}");
            check(&data, class, "", "$this", &body, count, 1);
        }

        // Direct probes must respect the same graph view as an engine query.
        let view = DatasetView {
            base: &data,
            named: Default::default(),
            default: DefaultGraphMode::Empty,
        };
        with_view(&view, || {
            check(&data, class, "", "$this", edge, 0, 1);
            check(&data, explicit, "", "$this", no_incoming, 4, 1);
        });

        // Pending updates preclude the probe even for an absent predicate.
        let mut updated = data.fork();
        updated
            .apply_delta_nquads("", "<urn:ex:b> <urn:ex:p> <urn:ex:b> .")
            .unwrap();
        assert!(updated.store().has_overlay());
        check(&updated, class, "", "$this", edge, 1, 1);
        check(&updated, class, "", "$this", absent, 3, 1);
        check(&updated, explicit, "", "$this", no_incoming, 3, 1);
    }

    #[test]
    fn recursive_exists_groups_shared_ancestors() {
        let mut text = String::from("ex:ancestor a ex:T . ");
        for i in 0..64 {
            // All levels are targets, so even nested visits can reuse the batch.
            text.push_str(&format!(
                "ex:n{i} a ex:T . ex:p{i} a ex:T ; ex:parent ex:ancestor .
                 ex:item0 ex:tag ex:n{i}, ex:p{i} . "
            ));
            for j in 0..64 {
                text.push_str(&format!("ex:n{i} ex:parent ex:p{j} . "));
            }
        }
        for i in 0..5000 {
            text.push_str(&format!("ex:item{i} ex:tag ex:ancestor . "));
        }
        let data = ttl(&text).into_compressed();
        check_grouped_not_exists(
            &data,
            "sh:path ex:parent ; sh:property ex:S ;",
            "?x <urn:ex:tag> $this",
        );
    }

    #[test]
    fn pending_updates_leave_the_range_budget_for_the_property_path() {
        let mut text = String::new();
        for i in 0..64 {
            text.push_str(&format!("ex:n{i} a ex:T ; ex:parent ex:mid0 . "));
            for j in 0..15 {
                text.push_str(&format!("ex:n{i} ex:note ex:v{j} . "));
            }
        }
        for i in 0..60 {
            text.push_str(&format!("ex:mid{i} ex:parent ex:mid{} . ", i + 1));
        }
        let mut removed = String::new();
        for i in 0..1000 {
            removed.push_str(&format!("<urn:ex:old{i}> <urn:ex:unused> <urn:ex:old> .\n"));
        }
        let mut data = ttl(&(text + &removed));
        data.apply_delta_nquads("<urn:ex:aux> <urn:ex:note> <urn:ex:v0> .", &removed)
            .unwrap();
        assert_eq!(data.store().overlay_len(), 1001);

        // The note range alone fits, but opening it would crowd out the path.
        let edge = "$this <urn:ex:note> ?v";
        let before = crate::view::OUTGOING_POINT_SCANS.with(Cell::get);
        check_grouped_not_exists(&data, "sh:path [ sh:oneOrMorePath ex:parent ] ;", edge);
        assert_eq!(crate::view::OUTGOING_POINT_SCANS.with(Cell::get), before);
        // Even a sole node constraint must decline while updates are pending.
        check_grouped_not_exists(&data, "", edge);
    }

    fn check_grouped_not_exists(data: &Graph, extra: &str, edge: &str) {
        let shapes = ttl(&format!(
            r#"ex:S sh:targetClass ex:T ; {extra} sh:sparql [
                 sh:select "SELECT $this WHERE {{ FILTER NOT EXISTS {{ {edge} }} }}" ] ."#
        ));
        let before = crate::sparql::exec_count();
        let report = crate::validate(data, &shapes);
        assert!(report.conforms && report.results.is_empty() && report.diagnostics.is_empty());
        assert_eq!(crate::sparql::exec_count() - before, 1, "{extra} {edge}");
    }

    #[test]
    fn sparse_sparql_batches_distinguish_empty_and_uncovered_foci() {
        // b has no solutions. The blank target cannot go in VALUES. Only
        // recursive validation reaches c, which is outside the target set.
        let data = ttl("ex:a a ex:T ; ex:p 0 ; ex:link ex:c . ex:b a ex:T .
             _:z a ex:T ; ex:p 2 . ex:c ex:p 3 .");
        for (extra, groups, queries, violations) in [
            ("", 1, 2, 1),
            ("sh:path ex:link ; sh:property ex:S ;", 2, 3, 2),
        ] {
            let shapes = ttl(&format!(
                r#"ex:S sh:targetClass ex:T ; {extra}
                   sh:sparql [ sh:message "focus {{$this}} value {{?value}}"@en ;
                     sh:select """SELECT $this ?value (?value = 0 AS ?failure)
                       WHERE {{ $this <urn:ex:p> ?value }}""" ] ."#
            ));
            let model = ShapesModel::parse(&shapes);
            let sid = model.targeted[0];
            let mut v = Validator::new(&data, &model, SeverityPolicy::Shacl12);
            let foci = v.focus_nodes(sid);
            v.prime_sparql_batch(sid, &foci);
            let batch = v.sparql_batch.values().next().unwrap().groups();
            assert_eq!(batch.len(), groups, "{extra}");
            assert_eq!(batch.values().map(|b| b.failures).sum::<usize>(), 1);

            let before = crate::sparql::exec_count();
            let report = crate::validate_with_model(&data, &model);
            assert_eq!(crate::sparql::exec_count() - before, queries, "{extra}");
            assert_eq!(report.results.len(), violations, "{extra}");
            assert_eq!(report.diagnostics.len(), 1, "{extra}");
            let reference =
                with_sparql_batching_disabled(|| crate::validate_with_model(&data, &model));
            assert_eq!(format!("{report:?}"), format!("{reference:?}"), "{extra}");
        }
    }

    #[test]
    fn sparql_batch_moves_only_single_use_results() {
        // The recursive property visits b both through a and as a target.
        let data = ttl("ex:a a ex:T ; ex:link ex:b ; ex:p 0 . ex:b a ex:T ; ex:p 1, 2 .");
        for (extra, expected, remaining) in
            [("", 2, 0), ("sh:path ex:link ; sh:property ex:S ;", 4, 2)]
        {
            let shapes = ttl(&format!(
                r#"ex:S sh:targetClass ex:T ; {extra}
                   sh:sparql [ sh:select """SELECT $this ?value (?value = 0 AS ?failure)
                     WHERE {{ $this <urn:ex:p> ?value }} ORDER BY ?value""" ] ."#
            ));
            let model = ShapesModel::parse(&shapes);
            let sid = model.targeted[0];
            let mut v = Validator::new(&data, &model, SeverityPolicy::Shacl12);
            let foci = v.focus_nodes(sid);
            v.prime_sparql_batch(sid, &foci);
            let mut results = Vec::new();
            for focus in &foci {
                v.validate_shape(sid, focus, &mut results);
            }
            let group = v.sparql_batch.values().next().unwrap().groups();
            assert_eq!(
                group.values().map(|b| b.results.len()).sum::<usize>(),
                remaining
            );
            assert_eq!(results.len(), expected);
            let reference =
                with_sparql_batching_disabled(|| crate::validate_with_model(&data, &model));
            assert_eq!(format!("{results:?}"), format!("{:?}", reference.results));
            let report = crate::validate_with_model(&data, &model);
            assert_eq!(report.diagnostics.len(), 1);
            assert_eq!(format!("{report:?}"), format!("{reference:?}"));
        }
    }

    #[test]
    fn xsd_well_formedness() {
        let lit = |v: &str, dt: &str| {
            Literal::new_typed_literal(v, oxrdf::NamedNode::new(xsd(dt)).unwrap())
        };
        assert!(well_formed(&lit("42", "integer")));
        assert!(!well_formed(&lit("aaa", "integer")));
        assert!(well_formed(&lit("-3.14", "decimal")));
        assert!(!well_formed(&lit("3.1.4", "decimal")));
        assert!(well_formed(&lit("1.0e6", "double")));
        assert!(well_formed(&lit("INF", "float")));
        assert!(well_formed(&lit("2024-02-29", "date")));
        assert!(!well_formed(&lit("2024-13-01", "date")));
        assert!(well_formed(&lit("2024-02-29T12:00:00Z", "dateTime")));

        // Stricter XSD date/time lexical validation (review 1616):
        // impossible calendar days are rejected.
        assert!(
            !well_formed(&lit("2023-02-29", "date")),
            "Feb 29 in a non-leap year"
        );
        assert!(
            !well_formed(&lit("2024-02-30", "date")),
            "Feb 30 never exists"
        );
        assert!(
            !well_formed(&lit("2024-04-31", "date")),
            "April has 30 days"
        );
        assert!(well_formed(&lit("2024-04-30", "date")));
        assert!(
            well_formed(&lit("2000-02-29", "date")),
            "2000 is a leap year (÷400)"
        );
        assert!(
            !well_formed(&lit("1900-02-29", "date")),
            "1900 is not (÷100, ¬÷400)"
        );
        // dateTime requires a time component after 'T'.
        assert!(
            !well_formed(&lit("2024-01-01T", "dateTime")),
            "missing time part"
        );
        assert!(
            !well_formed(&lit("2024-01-01TZ", "dateTime")),
            "empty time part"
        );
        // Out-of-range hour/minute/second.
        assert!(
            !well_formed(&lit("2024-01-01T25:00:00", "dateTime")),
            "hour 25"
        );
        assert!(
            !well_formed(&lit("2024-01-01T12:60:00", "dateTime")),
            "minute 60"
        );
        assert!(
            !well_formed(&lit("2024-01-01T12:00:61", "dateTime")),
            "second 61"
        );
        assert!(
            well_formed(&lit("2024-01-01T24:00:00", "dateTime")),
            "24:00:00 is legal"
        );
        assert!(
            !well_formed(&lit("2024-01-01T24:00:01", "dateTime")),
            "24:00:01 is not"
        );
        assert!(
            well_formed(&lit("2024-01-01T12:30:45.5", "dateTime")),
            "fractional seconds"
        );
        // Out-of-range / malformed timezone.
        assert!(
            !well_formed(&lit("2024-01-01T12:00:00+15:00", "dateTime")),
            "tz > ±14:00"
        );
        assert!(well_formed(&lit("2024-01-01T12:00:00+14:00", "dateTime")));
        // dateTimeStamp requires an explicit timezone; dateTime does not.
        assert!(
            well_formed(&lit("2024-01-01T12:00:00", "dateTime")),
            "tz-less dateTime ok"
        );
        assert!(
            !well_formed(&lit("2024-01-01T12:00:00", "dateTimeStamp")),
            "tz-less dateTimeStamp is NOT in its lexical space"
        );
        assert!(well_formed(&lit("2024-01-01T12:00:00Z", "dateTimeStamp")));
    }

    #[test]
    fn date_time_ordering() {
        let cmp = |a: &str, b: &str, dt: &str| {
            timestamp(a, &xsd(dt))
                .unwrap()
                .0
                .partial_cmp(&timestamp(b, &xsd(dt)).unwrap().0)
                .unwrap()
        };
        assert_eq!(cmp("2024-01-01", "2024-01-02", "date"), Ordering::Less);
        assert_eq!(
            cmp(
                "2024-01-01T10:00:00+01:00",
                "2024-01-01T09:00:00Z",
                "dateTime"
            ),
            Ordering::Equal
        );
        // Mixed timezone presence: XSD's ±14h rule. An untimezoned value may
        // lie in any timezone from -14:00 to +14:00, so pairs closer than 14h
        // are INDETERMINATE (None); pairs farther apart are determinate.
        let lit = |v: &str| {
            Literal::new_typed_literal(v, oxrdf::NamedNode::new(xsd("dateTime")).unwrap())
        };
        assert_eq!(
            cmp_literals(
                &lit("2002-10-10T12:00:00-05:00"),
                &lit("2002-10-10T12:00:00")
            ),
            None,
            "inside the ±14h window -> indeterminate"
        );
        assert_eq!(
            cmp_literals(&lit("2000-01-12T12:00:00"), &lit("2000-01-14T12:00:00Z")),
            Some(Ordering::Less),
            "whole window below the instant -> determinate <"
        );
        assert_eq!(
            cmp_literals(&lit("2000-01-14T12:00:00Z"), &lit("2000-01-12T12:00:00")),
            Some(Ordering::Greater),
            "same pair, flipped operands"
        );
        assert_eq!(
            cmp_literals(&lit("2000-01-16T12:00:00"), &lit("2000-01-14T12:00:00Z")),
            Some(Ordering::Greater),
            "whole window above the instant -> determinate >"
        );
        assert_eq!(
            cmp_literals(&lit("2000-01-01T00:00:00"), &lit("2000-01-01T14:00:00Z")),
            None,
            "exactly 14h apart: the -14:00 reading coincides -> indeterminate"
        );
        assert_eq!(
            cmp_literals(&lit("2000-01-01T00:00:00"), &lit("2000-01-01T14:00:01Z")),
            Some(Ordering::Less),
            "one second past the window edge -> determinate <"
        );
        // #3526: pairs exactly 14h apart whose f64 instants rounded across the window
        // edge. The exact comparator keeps them indeterminate.
        let pairs = [
            ("1970-01-01T04:12:16.1", "1970-01-01T18:12:16.1Z"),
            ("1969-12-31T14:16:40.1", "1970-01-01T04:16:40.1Z"),
            (
                "1969-12-31T14:16:40.0000005",
                "1970-01-01T04:16:40.0000005Z",
            ),
        ];
        for (a, b) in pairs {
            assert_eq!(cmp_literals(&lit(a), &lit(b)), None, "{a} vs {b}");
        }
        assert_eq!(
            cmp_literals(
                &lit("2000-01-01T00:00:00"),
                &lit("2000-01-01T14:00:00.0000004Z")
            ),
            Some(Ordering::Less),
            "a fraction past the window edge is determinate"
        );
        // date and dateTime are disjoint XSD types: incomparable, as in SPARQL.
        let typed = |v: &str, dt: &str| {
            Literal::new_typed_literal(v, oxrdf::NamedNode::new(xsd(dt)).unwrap())
        };
        let date = typed("2000-01-01", "date");
        assert_eq!(cmp_literals(&date, &lit("2000-01-05T00:00:00Z")), None);
        // A timezone-free dateTimeStamp is ill-formed, so it compares as nothing.
        let stamp = typed("2000-01-01T00:00:00", "dateTimeStamp");
        assert_eq!(cmp_literals(&stamp, &lit("2000-01-01T00:00:00")), None);
        assert_eq!(
            cmp_literals(
                &typed(" 2000-01-01T00:00:00Z\n", "dateTimeStamp"),
                &lit("2000-01-01T00:00:00Z")
            ),
            None,
            "a padded RDF literal is ill-typed, so it compares as nothing"
        );
    }
}

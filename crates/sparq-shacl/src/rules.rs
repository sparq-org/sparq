//! (sq-d1dw) SHACL Advanced Features (SHACL-AF) **rules** — `sh:rule`.
//!
//! OPT-IN: this whole module is gated behind the `shacl-af` cargo feature, so the
//! base SHACL Core + SHACL-SPARQL validation path carries zero rule code or parse
//! cost when the feature is off.
//!
//! Three rule types from the W3C SHACL-AF Recommendation are supported:
//!
//!   * **`sh:TripleRule`** (§4.2) — carries `sh:subject` / `sh:predicate` /
//!     `sh:object` node expressions. For each focus node, the inferred triples are
//!     the cartesian product `S × P × O` of the three evaluated node-expression
//!     sets.
//!   * **`sh:SPARQLRule`** (§4.3) — carries an `sh:construct` CONSTRUCT query (with
//!     optional `sh:prefixes`). For each focus node, the query runs with `$this`
//!     pre-bound to the focus node and the constructed triples are inferred. This
//!     reuses the very SPARQL engine the `sh:sparql` constraint path already
//!     depends on (here through `sparq_engine::construct`).
//!   * **`sh:values`** value rule (SHACL-AF *Property value rules*) — a property
//!     shape whose `sh:path` is a single predicate IRI and which carries an
//!     `sh:values` node expression infers, for each focus node `n` and each `v` in
//!     `Eval(values-expr, n)`, the triple `(n, predicate, v)`. (A non-predicate
//!     path has no inferable subject/predicate form, so such a shape is skipped.)
//!
//! ## Node-expression algebra (SHACL-AF *Node Expressions*)
//!
//! `sh:subject`/`sh:predicate`/`sh:object` (TripleRule) and `sh:values` (value
//! rule) take **node expressions**, evaluated against a focus node `$this` to a
//! set of nodes. The full algebra is implemented (`NodeExpr`):
//!
//!   * **focus** — the IRI `sh:this` ⇒ `{ $this }`.
//!   * **constant** — any other IRI / literal ⇒ `{ term }`.
//!   * **path** — `[ sh:path P ]` with optional `sh:nodes` (a *nested* node
//!     expression giving the start nodes; defaults to `sh:this`) ⇒ the union of
//!     the path-`P` value nodes of every start node.
//!   * **filter shape** — `[ sh:filterShape S ; sh:nodes N ]` ⇒ the nodes of `N`
//!     that **conform** to shape `S` (evaluated through the constraint validator,
//!     exactly like `sh:condition`).
//!   * **intersection** — `[ sh:intersection ( E1 E2 … ) ]` ⇒ set intersection of
//!     each member's nodes (order-preserving, deduplicated).
//!   * **union** — `[ sh:union ( E1 E2 … ) ]` ⇒ set union of each member's nodes.
//!
//! Node expressions use the shared SHACL 1.2 evaluator, including SPARQL
//! functions and custom named/list-parameter functions.
//!
//! Both rule types honour:
//!   * **`sh:condition`** (§4.1) — a rule only fires for focus nodes that conform
//!     to *every* condition shape (evaluated through the existing constraint
//!     validator: a focus node conforms iff it produces no validation results).
//!   * **`sh:order`** (§4.1) — rules run in ascending numeric order (default `0`);
//!     a rule sees the triples inferred by every *earlier* order group.
//!   * **`sh:deactivated`** — deactivated rules are ignored.
//!
//! ## Execution model & fixpoint
//!
//! The normative SHACL-AF algorithm runs each order group once, with triples from
//! one group visible to later groups. This crate runs the whole shape/order
//! schedule and then, because triple/SPARQL rules can feed each other across
//! shapes (a rule's output can satisfy another rule's `sh:condition` or match
//! another rule's CONSTRUCT/path), **iterates the schedule to a fixpoint**: it
//! repeats until a pass infers no new triple, bounded by [`MAX_ITERATIONS`] so an
//! ill-behaved rule set always terminates. The returned set is the *inferred*
//! triples only (the input data graph is never mutated); [`apply_rules`] returns
//! that set, and [`expand`] returns a fresh graph of data ∪ inferred.

use crate::model::{sh, PreBindingFailure, ShapesModel};
use crate::path::Path;
use crate::sparql::{pre_bind_construct, prepare_construct};
use crate::view::GraphView;
use oxrdf::{NamedNode, NamedOrBlankNode, Term, Triple};
use rustc_hash::FxHashSet;
use sparq_core::Graph;
use sparq_engine::PreparedQuery;
use std::rc::Rc;

use crate::report::SeverityPolicy;
pub use crate::node_expr::{eval_node_expression, eval_node_expression_with_scope, Scope};
pub(crate) use crate::node_expr::{eval_parsed_expr, is_true_result, parse_node_expr, NodeExpr};

/// Upper bound on fixpoint iterations of the rule schedule. SHACL-AF leaves
/// multi-pass entailment to "external orchestration"; we iterate until a pass
/// adds nothing, but cap it so a pathological rule set (e.g. one that mints a
/// fresh blank node each pass) always terminates rather than looping forever.
pub const MAX_ITERATIONS: usize = 100;

/// A parsed SHACL-AF rule attached to a shape.
#[derive(Debug, Clone)]
struct Rule {
    kind: RuleKind,
    /// `sh:order` (default 0.0), the schedule key (ascending).
    order: f64,
    /// `sh:condition` shape ids (into [`ShapesModel::shapes`]); the rule fires for
    /// a focus node only if it conforms to every one.
    conditions: Vec<usize>,
}

#[derive(Debug, Clone)]
enum RuleKind {
    /// `sh:TripleRule`: the three node expressions for subject/predicate/object.
    Triple {
        subject: NodeExpr,
        predicate: NodeExpr,
        object: NodeExpr,
    },
    /// `sh:SPARQLRule`: the CONSTRUCT query, which reads the focus node as `$this`.
    Sparql { construct: PreparedQuery },
    /// `sh:values` value rule: a property shape with a single-predicate `sh:path`
    /// and an `sh:values` node expression. For each focus node `n`, infers
    /// `(n, predicate, v)` for every `v` in `Eval(values, n)`.
    Values {
        predicate: NamedNode,
        values: NodeExpr,
    },
}

/// The shapes that have each shape as a `sh:property` child.
fn property_parents(model: &ShapesModel) -> Vec<Vec<usize>> {
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); model.shapes.len()];
    for (parent, shape) in model.shapes.iter().enumerate() {
        for &child in &shape.property_children {
            if parents[child].last() != Some(&parent) {
                parents[child].push(parent);
            }
        }
    }
    parents
}

/// All rules of the shapes graph, grouped per owning shape and sorted into the
/// execution schedule. Built once (behind the feature) alongside the model.
struct RuleSet {
    /// `(shape_id, rule)` pairs, sorted by `rule.order` ascending so the schedule
    /// is a single left-to-right pass over order groups.
    scheduled: Vec<(usize, Rc<Rule>)>,
    /// The rules left out because they are ill-formed or not supported.
    failures: Vec<PreBindingFailure>,
    /// Whether a limit left out a rule or a shape.
    incomplete: bool,
}

impl RuleSet {
    /// Parses every `sh:rule` of every shape in `model` from the shapes graph
    /// `shapes`, plus every `sh:values` value rule on a property shape. A rule
    /// applies to its owning shape's focus nodes (its targets).
    fn parse(shapes: &Graph, model: &ShapesModel) -> RuleSet {
        let g = GraphView::new(shapes);
        crate::expansion::take_exceeded();
        let mut rules = crate::expansion::shared(&g, || Self::parse_view(g, model));
        rules.incomplete = crate::expansion::take_exceeded() || model.is_incomplete();
        rules
    }

    fn parse_view(g: GraphView, model: &ShapesModel) -> RuleSet {
        let mut scheduled: Vec<(usize, Rc<Rule>)> = Vec::new();
        let mut failures = Vec::new();
        // Shapes can share a rule.
        let mut reported = FxHashSet::default();
        for (sid, parents) in property_parents(model).iter().enumerate() {
            let shape_node = model.shapes[sid].node.clone();
            for rule_node in g.objects(&shape_node, &sh("rule")) {
                match parse_rule(&g, model, &rule_node) {
                    Ok(rule) => scheduled.extend(rule.map(|rule| (sid, Rc::new(rule)))),
                    Err(message) => {
                        if reported.insert(rule_node.clone()) {
                            failures.push(PreBindingFailure {
                                node: rule_node,
                                message,
                            });
                        }
                    }
                }
            }
            // `sh:values` value rule (SHACL-AF): directly on a property shape, NOT
            // a `sh:rule` value. Needs a single-predicate `sh:path`; the values
            // node expression is read from the same shape node.
            if let Some(rule) = parse_values_rule(&g, model, sid, &shape_node).map(Rc::new) {
                // Focus selection: a property shape with its OWN targets fires for
                // those; otherwise (the common `sh:property` child case) it fires
                // for every targeted node shape that references it as a child, so
                // the rule sees the parent's focus nodes (SHACL-AF property value
                // rules attach to the property shape but range over focus nodes).
                if !model.shapes[sid].targets.is_empty() {
                    scheduled.push((sid, rule));
                } else {
                    for &parent in parents {
                        if !model.shapes[parent].targets.is_empty() {
                            scheduled.push((parent, rule.clone()));
                        }
                    }
                }
            }
        }
        // Stable sort by order keeps same-order rules in shapes-graph discovery
        // order (the spec leaves intra-group order unobservable — same-order rules
        // are mutually invisible within a single pass — so any stable order is fine).
        scheduled.sort_by(|a, b| {
            a.1.order
                .partial_cmp(&b.1.order)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        RuleSet { scheduled, failures, incomplete: false }
    }
}

/// The `sh:order` of a rule or property shape. An absent or non-numeric value is the
/// default 0, and so is NaN, which `f64::from_str` accepts but no order can place.
fn parse_order(g: &GraphView, node: &Term) -> f64 {
    match g.object(node, &sh("order")) {
        Some(Term::Literal(l)) => l.value().parse::<f64>().ok().filter(|o| !o.is_nan()),
        _ => None,
    }
    .unwrap_or(0.0)
}

/// Parses one rule node, or says why it is ill-formed or not supported. `None` for a
/// deactivated rule, and for one that a limit of [`crate::expansion`] leaves out.
fn parse_rule(g: &GraphView, model: &ShapesModel, node: &Term) -> Result<Option<Rule>, String> {
    let order = parse_order(g, node);
    if matches!(
        g.object(node, &sh("deactivated")),
        Some(Term::Literal(l)) if l.value() == "true"
    ) {
        return Ok(None);
    }
    // sh:condition shapes → ids into the already-parsed model (a condition that
    // names an unknown shape is dropped; it cannot gate anything meaningfully).
    let conditions: Vec<usize> = g
        .objects(node, &sh("condition"))
        .iter()
        .filter_map(|c| model.by_node(c))
        .collect();

    // Rule kind: a sh:construct ⇒ SPARQLRule; sh:subject/predicate/object ⇒ TripleRule.
    let queries = g.objects(node, &sh("construct"));
    let kind = if let [Term::Literal(l)] = queries.as_slice() {
        let prefixes = collect_rule_prefixes(g, node);
        let query = prefixes.len() + l.value().len();
        if !crate::expansion::take_query(g, node, "construct", query, 0) {
            return Ok(None);
        }
        let construct = prepare_construct(&format!("{prefixes}\n{}", l.value()))
            .ok_or("the sh:construct of a rule must parse as a SPARQL CONSTRUCT query")?;
        RuleKind::Sparql {
            construct: construct.map_err(|violation| violation.message())?,
        }
    } else if queries.is_empty() {
        let operand = |local: &str| {
            let expr = g
                .object(node, &sh(local))
                .ok_or_else(|| format!("a rule needs sh:construct or sh:{local}"))?;
            parse_node_expr(g, model, &expr)
                .ok_or_else(|| format!("the sh:{local} of a rule is unsupported or ill-formed"))
        };
        RuleKind::Triple {
            subject: operand("subject")?,
            predicate: operand("predicate")?,
            object: operand("object")?,
        }
    } else {
        return Err("a rule has one literal as its sh:construct".into());
    };
    Ok(Some(Rule {
        kind,
        order,
        conditions,
    }))
}

/// Parses a `sh:values` value rule on property shape `sid` (SHACL-AF property
/// value rules). Requires a single-predicate `sh:path` (only a predicate path
/// has an inferable subject/predicate form) and an `sh:values` node expression.
/// `None` when the shape carries no `sh:values`, has a non-predicate path, or the
/// values expression is unsupported (skipped — lenient). `sh:order` /
/// `sh:deactivated` / `sh:condition` on the property shape itself are honoured.
fn parse_values_rule(
    g: &GraphView,
    model: &ShapesModel,
    sid: usize,
    shape_node: &Term,
) -> Option<Rule> {
    if model.shapes[sid].deactivated {
        return None;
    }
    let values_term = g.object(shape_node, &sh("values"))?;
    let predicate = match &model.shapes[sid].path {
        Some(Path::Predicate(p)) => NamedNode::new(p).ok()?,
        _ => return None, // a non-predicate (or absent) path cannot be inferred
    };
    let values = parse_node_expr(g, model, &values_term)?;
    let order = parse_order(g, shape_node);
    let conditions: Vec<usize> = g
        .objects(shape_node, &sh("condition"))
        .iter()
        .filter_map(|c| model.by_node(c))
        .collect();
    Some(Rule {
        kind: RuleKind::Values { predicate, values },
        order,
        conditions,
    })
}

/// Assembles SPARQL `PREFIX` declarations from a rule node's `sh:prefixes`
/// (SHACL-AF reuses the SHACL-SPARQL `sh:prefixes` mechanism). Delegates to the
/// model's shared prefix collector via a tiny re-walk here (the collector is
/// crate-private to model.rs; we mirror the simple direct-declare case and the
/// owl:imports chase by reusing GraphView).
fn collect_rule_prefixes(g: &GraphView, node: &Term) -> std::sync::Arc<str> {
    crate::model::collect_prefixes_for(g, &g.objects(node, &sh("prefixes")))
}

/// The result of running the rule engine: the inferred triples (a set), plus the
/// number of fixpoint iterations actually performed (for diagnostics/tests).
#[derive(Debug, Clone, Default)]
pub struct Inference {
    /// The inferred triples, in stable first-seen order (deduplicated).
    pub triples: Vec<Triple>,
    /// Fixpoint iterations performed (1 = the schedule reached a fixpoint after a
    /// single pass; higher = later passes inferred more before settling).
    pub iterations: usize,
    /// True iff the inferred set may be incomplete: the [`MAX_ITERATIONS`] cap was hit
    /// before a fixpoint (an ill-behaved, non-terminating rule set), or a limit left out
    /// a part of the shapes graph ([`ShapesModel::is_incomplete`]).
    pub capped: bool,
    /// The rules that did not run because they are ill-formed or not supported, such as one
    /// whose query does not parse or breaks the SHACL-SPARQL pre-binding rules. The inferred
    /// set lacks what they would add. [`ShapesModel::ill_formed`] has the value rules.
    pub failures: Vec<PreBindingFailure>,
}

/// Runs the SHACL-AF rule engine: parses every `sh:rule` of `shapes`/`model` and
/// applies them to a fixpoint, returning the **inferred** triples (the input
/// `data` is never mutated). Rules fire only for focus nodes conforming to every
/// `sh:condition`, run in ascending `sh:order`, and are iterated until a pass adds
/// nothing (bounded by [`MAX_ITERATIONS`]).
///
/// This is the SHACL-AF (`shacl-af` feature) entry point; it has no effect on —
/// and is independent of — the base [`crate::validate`] path.
pub fn apply_rules(data: &Graph, shapes: &Graph) -> Inference {
    let model = ShapesModel::parse(shapes);
    apply_rules_with_model(data, shapes, &model)
}

/// [`apply_rules`] against an already-parsed shapes model (amortises shape parsing
/// across many data graphs). `shapes` is still required because rule node
/// expressions / CONSTRUCT prefixes are read directly from the shapes graph.
pub fn apply_rules_with_model(data: &Graph, shapes: &Graph, model: &ShapesModel) -> Inference {
    run_rules(data, &[], shapes, model)
}

/// The rule fixpoint over the working default graph `data`, with `named` exposed
/// as the ONLY named graphs a `sh:SPARQLRule` body can reach (`GRAPH <g>` /
/// `GRAPH ?g` / `FROM NAMED`). Inferred triples feed later passes through the
/// working default graph. The legacy entry points pass no named graphs.
fn run_rules(
    data: &Graph,
    named: &[(Term, Graph)],
    shapes: &Graph,
    model: &ShapesModel,
) -> Inference {
    let ruleset = RuleSet::parse(shapes, model);
    if ruleset.scheduled.is_empty() {
        return Inference {
            capped: ruleset.incomplete,
            failures: ruleset.failures,
            ..Inference::default()
        };
    }

    // The accumulated inferred-triple set (dedup + stable order).
    let mut inferred: Vec<Triple> = Vec::new();
    let mut inferred_set: FxHashSet<Triple> = FxHashSet::default();

    let mut iterations = 0;
    let mut capped = ruleset.incomplete;
    let severity = SeverityPolicy::Shacl10;
    loop {
        iterations += 1;
        // Each pass runs over data ∪ inferred-so-far. Build the augmented graph
        // once per pass (cheap relative to the rule SPARQL/conformance work).
        let mut augmented = expand_graph(data, &inferred);
        augmented
            .extend_named(named.iter().map(|(n, g)| (n.clone(), g.fork())))
            .expect("fresh in-memory graphs take in-memory named graphs");
        let view = model.view(&augmented);
        let pass_new = crate::functions::with_validation(&augmented, model, severity, || {
            let limits = crate::functions::limits();
            let mut pass_new = false;

            for (sid, rule) in &ruleset.scheduled {
                for focus in focus_nodes(&view, model, *sid, severity) {
                    if limits.stopped(inferred.len()) {
                        return false;
                    }
                    if !conforms_to_all(&augmented, model, &rule.conditions, &focus, severity) {
                        continue;
                    }
                    for triple in fire_rule(&augmented, &view, model, &focus, rule, severity) {
                        if inferred_set.insert(triple.clone()) {
                            inferred.push(triple);
                            pass_new = true;
                        }
                    }
                }
            }
            pass_new
        })
        .0;

        if !pass_new {
            break;
        }
        if iterations >= MAX_ITERATIONS {
            capped = true;
            break;
        }
    }

    Inference {
        triples: inferred,
        iterations,
        capped,
        failures: ruleset.failures,
    }
}

/// Convenience: the data graph **expanded** with every inferred triple — a fresh
/// `Graph` of `data ∪ apply_rules(data, shapes)` (the input is not mutated).
pub fn expand(data: &Graph, shapes: &Graph) -> Graph {
    let inf = apply_rules(data, shapes);
    expand_graph(data, &inf.triples)
}

/// (gh-6614) Which asserted graphs of a dataset the SHACL-AF rule engine sees.
///
/// The selected graphs are merged into the **working default graph** that target
/// selection, paths, `sh:condition`, node expressions and `sh:SPARQLRule` bodies
/// evaluate against. The selected *named* graphs are additionally exposed as the
/// only named graphs a SPARQL rule body can reach (`GRAPH <g>` / `GRAPH ?g`); an
/// unselected graph is indistinguishable from an absent one, and a query dataset
/// clause (`FROM` / `FROM NAMED`) cannot widen the boundary. Nothing is ever
/// unioned implicitly: including the default graph in a union is explicit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphScope {
    /// The default graph only — the same view as [`apply_rules`].
    Default,
    /// One named graph (an absent name denotes the empty graph).
    Named(Term),
    /// The merge of the listed named graphs, plus the default graph iff `default`.
    Union {
        /// Whether the default graph is part of the union.
        default: bool,
        /// The named graphs in the union (duplicates are ignored; an absent name
        /// contributes nothing).
        named: Vec<Term>,
    },
}

/// (gh-6614) Where [`expand_dataset`] materializes the derived triples. The
/// destination only affects the returned dataset: during the fixpoint, inferred
/// triples always feed later passes through the working scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    /// Into the default graph.
    Default,
    /// Into this named graph (merged with it if the dataset already has it,
    /// otherwise appended as a new named graph). Typed as an IRI or blank node so a
    /// literal or triple term can never become a graph name.
    Named(NamedOrBlankNode),
}

/// (gh-6614) The result of [`expand_dataset`]: the expanded dataset plus the
/// rule-engine diagnostics (`iterations`, `capped`) and the inferred triples.
pub struct DatasetExpansion {
    /// The input dataset with every asserted graph preserved and the derived
    /// triples added to the chosen [`Destination`] (deduplicated there).
    pub dataset: Graph,
    /// The inference run that produced the derived triples.
    pub inference: Inference,
}

/// (gh-6614) [`apply_rules`] over an explicit [`GraphScope`] of a dataset (a
/// `Graph` with named graphs). `GraphScope::Default` is equivalent to
/// [`apply_rules`]. The input is never mutated.
pub fn apply_rules_in_scope(data: &Graph, shapes: &Graph, scope: &GraphScope) -> Inference {
    let model = ShapesModel::parse(shapes);
    apply_rules_in_scope_with_model(data, shapes, &model, scope)
}

/// (gh-6614) [`apply_rules_in_scope`] against an already-parsed shapes model.
pub fn apply_rules_in_scope_with_model(
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
    scope: &GraphScope,
) -> Inference {
    match scope {
        GraphScope::Default => apply_rules_with_model(data, shapes, model),
        _ => {
            let (working, named) = scoped_working_graph(data, scope);
            run_rules(&working, &named, shapes, model)
        }
    }
}

/// (gh-6614) Dataset-preserving SHACL-AF expansion: runs the rules over `scope`
/// and returns a fresh copy of the WHOLE input dataset — every asserted named
/// graph, selected or not, is preserved — with the derived triples materialized
/// into `destination` (deduplicated against what that graph already asserts; an
/// identical triple asserted in another graph is left alone). The input is not
/// mutated, and the fixpoint diagnostics are returned rather than hidden.
pub fn expand_dataset(
    data: &Graph,
    shapes: &Graph,
    scope: &GraphScope,
    destination: &Destination,
) -> DatasetExpansion {
    let inference = apply_rules_in_scope(data, shapes, scope);
    let copy_named = |skip: Option<&Term>| -> Vec<(Term, Graph)> {
        data.named()
            .iter()
            .filter(|(n, _)| Some(n) != skip)
            .map(|(n, g)| (n.clone(), g.fork()))
            .collect()
    };
    let dataset = match destination {
        Destination::Default => {
            let mut out = merge_into(data, &inference.triples);
            out.extend_named(copy_named(None)).expect("fresh in-memory graphs take in-memory named graphs");
            out
        }
        Destination::Named(name) => {
            let name = &Term::from(name.clone());
            let mut out = data.fork();
            let merged = match data.named_graph(name) {
                Some(g) => merge_into(g, &inference.triples),
                None => merge_into(&Graph::default(), &inference.triples),
            };
            // Keep the positional order of the existing graphs; replace in place.
            out.set_named(name.clone(), merged).expect("fresh in-memory graphs take in-memory named graphs");
            out
        }
    };
    DatasetExpansion { dataset, inference }
}

/// `g`'s own triples plus `extra`, deduplicated, as a fresh graph (no named graphs).
fn merge_into(g: &Graph, extra: &[Triple]) -> Graph {
    let mut seen: FxHashSet<Triple> = FxHashSet::default();
    let triples: Vec<Triple> = graph_triples(g)
        .chain(extra.iter().cloned())
        .filter(|t| seen.insert(t.clone()))
        .collect();
    crate::graph_from_triples(triples)
}

/// The working default graph for `scope` (the merge of the selected graphs) and
/// the selected named graphs a SPARQL rule body may reach.
fn scoped_working_graph(data: &Graph, scope: &GraphScope) -> (Graph, Vec<(Term, Graph)>) {
    let (include_default, names): (bool, Vec<&Term>) = match scope {
        GraphScope::Default => (true, Vec::new()),
        GraphScope::Named(n) => (false, vec![n]),
        GraphScope::Union { default, named } => (*default, named.iter().collect()),
    };
    let mut selected: Vec<(Term, &Graph)> = Vec::new();
    for n in names {
        if selected.iter().any(|(s, _)| s == n) {
            continue;
        }
        if let Some(g) = data.named_graph(n) {
            selected.push((n.clone(), g));
        }
    }
    let mut seen: FxHashSet<Triple> = FxHashSet::default();
    let default_part = include_default.then_some(data).into_iter();
    let triples: Vec<Triple> = default_part
        .chain(selected.iter().map(|(_, g)| *g))
        .flat_map(graph_triples)
        .filter(|t| seen.insert(t.clone()))
        .collect();
    let named = selected
        .into_iter()
        .map(|(n, g)| (n, merge_into(g, &[])))
        .collect();
    (crate::graph_from_triples(triples), named)
}

/// Checks standalone focus nodes against `shape_node` using the SHACL 1.0
/// result policy. Any validation result prevents conformance. Shape evaluation
/// ignores the shape's own targets and shape-owned `sh:condition`.
pub fn conforms<'a>(data: &'a Graph, shapes: &Graph, shape_node: &Term) -> ConformanceCheck<'a> {
    conforms_with_policy(data, shapes, shape_node, SeverityPolicy::Shacl10)
}

/// Checks standalone focus nodes against `shape_node` using SHACL 1.2
/// conformance. Applies shape-owned `sh:condition` and uses the shapes graph's
/// `sh:conformanceDisallows` or the default SHACL 1.2 severity set.
pub fn conforms_shacl12<'a>(
    data: &'a Graph,
    shapes: &Graph,
    shape_node: &Term,
) -> ConformanceCheck<'a> {
    conforms_with_policy(data, shapes, shape_node, SeverityPolicy::Shacl12)
}

fn conforms_with_policy<'a>(
    data: &'a Graph,
    shapes: &Graph,
    shape_node: &Term,
    severity: SeverityPolicy,
) -> ConformanceCheck<'a> {
    let mut model = ShapesModel::parse(shapes);
    // Register the target shape on demand: an INLINE anonymous filter shape used by
    // a node expression (`[ sh:minInclusive 3 ]` under `shnex:findFirst`/`matchAll`/
    // `nodesMatching`) is not a top-level root, so `by_node` alone would miss it.
    let sid = model.ensure_shape(shapes, shape_node);
    ConformanceCheck {
        data,
        model,
        sid,
        severity,
    }
}

/// A reusable conformance check for one shape, built by [`conforms`] or
/// [`conforms_shacl12`]. Call [`ConformanceCheck::holds`] per focus node to reuse
/// the parsed shapes model.
pub struct ConformanceCheck<'a> {
    data: &'a Graph,
    model: ShapesModel,
    sid: Option<usize>,
    severity: SeverityPolicy,
}

impl ConformanceCheck<'_> {
    /// True iff `focus` conforms to the shape. A failed evaluation, a literal shape
    /// identifier, or a path or expression beyond the nesting limit returns `false`.
    /// For shapes graph admission failures, use strict validation, such as
    /// [`crate::validate_strict`].
    pub fn holds(&self, focus: &Term) -> bool {
        match self.sid {
            Some(sid) if !self.model.incomplete => {
                let severity = self.severity;
                crate::functions::with_validation(self.data, &self.model, severity, || {
                    crate::eval::conforms_node(self.data, &self.model, sid, focus, severity)
                })
                .0
            }
            _ => false,
        }
    }
}

/// Fires one rule for one focus node, yielding the triples it infers.
fn fire_rule(
    augmented: &Graph,
    view: &GraphView,
    model: &ShapesModel,
    focus: &Term,
    rule: &Rule,
    severity: SeverityPolicy,
) -> Vec<Triple> {
    match &rule.kind {
        RuleKind::Triple {
            subject,
            predicate,
            object,
        } => {
            let scope = Scope::default();
            let subjects = subject.eval(augmented, view, model, focus, &scope, severity);
            let predicates = predicate.eval(augmented, view, model, focus, &scope, severity);
            let objects = object.eval(augmented, view, model, focus, &scope, severity);
            let mut out = Vec::new();
            // The cartesian product S × P × O; only well-typed RDF triples are
            // emitted (subject IRI/blank, predicate IRI), the rest are dropped.
            for s in &subjects {
                let Some(subj) = as_subject(s) else { continue };
                for p in &predicates {
                    let Term::NamedNode(pred) = p else { continue };
                    for o in &objects {
                        out.push(Triple {
                            subject: subj.clone(),
                            predicate: pred.clone(),
                            object: o.clone(),
                        });
                    }
                }
            }
            out
        }
        RuleKind::Sparql { construct } => pre_bind_construct(construct.query(), &[("this", focus)])
            .and_then(|bound| {
                let bound = construct.with_query(bound);
                crate::functions::limits().construct(augmented, &bound)
            })
            .unwrap_or_default(),
        RuleKind::Values { predicate, values } => {
            // (focus, predicate, v) for every value-expression result v. The focus
            // node is the subject, so it must be an IRI/blank node (else skipped).
            let Some(subj) = as_subject(focus) else {
                return Vec::new();
            };
            values
                .eval(augmented, view, model, focus, &Scope::default(), severity)
                .into_iter()
                .map(|o| Triple {
                    subject: subj.clone(),
                    predicate: predicate.clone(),
                    object: o,
                })
                .collect()
        }
    }
}

/// The focus nodes of shape `sid` (its target nodes) over `view`. Mirrors the
/// validator's own target selection so rules and constraints agree on targets.
pub(crate) fn focus_nodes(
    view: &GraphView,
    model: &ShapesModel,
    sid: usize,
    severity: SeverityPolicy,
) -> Vec<Term> {
    use crate::model::Target;
    let mut out: Vec<Term> = Vec::new();
    for t in &model.shapes[sid].targets {
        match t {
            Target::Node(n) => out.push(n.clone()),
            Target::Class(c) | Target::ImplicitClass(c) => out.extend(view.instances_of(c)),
            Target::SubjectsOf(p) => out.extend(view.subjects_of(p)),
            Target::ObjectsOf(p) => out.extend(view.objects_of(p)),
            // (sq-rnkdh) SHACL 1.2 SPARQL-valued `sh:targetNode`: the
            // node expression SELECTs the focus nodes, with the shape as `$this`.
            Target::Sparql(idx) => {
                let shape = &model.shapes[sid].node;
                out.extend(model.computed[*idx].eval(view, model, shape, severity));
            }
            // (sq-rnkdh) SHACL 1.2 `sh:targetWhere`: every data-graph node
            // conforming to the inline shape. Conformance is checked through the
            // full validator (`conforms_node`), mirroring `sh:condition` gating.
            Target::Where(_) if model.incomplete => {}
            Target::Where(inner) => {
                let mut seen: FxHashSet<Term> = FxHashSet::default();
                for [s, _, o] in view.triples(None, None, None) {
                    for n in [s, o] {
                        if seen.insert(n.clone())
                            && crate::eval::conforms_node(view.graph(), model, *inner, &n, severity)
                        {
                            out.push(n);
                        }
                    }
                }
            }
        }
    }
    out.extend(view.linked_to_shape(&model.shapes[sid].node));
    crate::view::dedup(out)
}

/// True iff `focus` conforms to every `sh:condition` shape — i.e. validating
/// `focus` against each condition shape (as a standalone target) yields no
/// results. Reuses the full constraint validator so conditions can be arbitrary
/// shapes (Core constraints, sh:sparql, nested node/property shapes, …).
fn conforms_to_all(
    augmented: &Graph,
    model: &ShapesModel,
    conditions: &[usize],
    focus: &Term,
    severity: SeverityPolicy,
) -> bool {
    conditions.is_empty()
        || !model.incomplete
            && conditions
                .iter()
                .all(|&cid| crate::eval::conforms_node(augmented, model, cid, focus, severity))
}

/// `data` expanded with `extra` triples as a fresh `Graph`. Interns both the data
/// (re-read from its dictionary) and the extra triples into a new dictionary.
pub(crate) fn expand_graph(data: &Graph, extra: &[Triple]) -> Graph {
    crate::graph_from_triples(graph_triples(data).chain(extra.iter().cloned()))
}

/// `data`'s own (default-graph) triples, decoded from its dictionary.
fn graph_triples(data: &Graph) -> impl Iterator<Item = Triple> {
    let view = GraphView::new(data);
    view.triples(None, None, None).into_iter().map(|[s, p, o]| {
        Triple {
            subject: as_subject(&s).unwrap_or_else(|| {
                // A literal subject is impossible in a well-formed graph; fall back
                // to a placeholder blank node (never reached for real data).
                NamedOrBlankNode::BlankNode(oxrdf::BlankNode::default())
            }),
            predicate: match &p {
                Term::NamedNode(n) => n.clone(),
                _ => NamedNode::new_unchecked("urn:x-sparq:ill-formed-predicate"),
            },
            object: o,
        }
    })
}

/// An RDF term as a triple subject (IRI or blank node); `None` for a literal.
fn as_subject(t: &Term) -> Option<NamedOrBlankNode> {
    match t {
        Term::NamedNode(n) => Some(NamedOrBlankNode::NamedNode(n.clone())),
        Term::BlankNode(b) => Some(NamedOrBlankNode::BlankNode(b.clone())),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::RDF_TYPE;

    const PRELUDE: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .\n\
        @prefix ex: <http://example.org/> .\n\
        @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
        @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n";

    fn g(ttl: &str) -> Graph {
        Graph::load_str(&format!("{PRELUDE}{ttl}"), "turtle").unwrap()
    }

    /// True iff the inferred set contains a triple `<s> <p> <o>` (IRI terms).
    fn has(inf: &Inference, s: &str, p: &str, o: &str) -> bool {
        inf.triples.iter().any(|t| {
            t.subject.to_string() == format!("<{}>", s)
                && t.predicate.as_str() == p
                && t.object.to_string() == format!("<{}>", o)
        })
    }

    // ---- sh:TripleRule: infer a triple ----
    #[test]
    fn triple_rule_infers_type() {
        // For every ex:Person focus node, infer (this, rdf:type, ex:Agent).
        let data = g("ex:alice a ex:Person . ex:bob a ex:Person .");
        let shapes = g(r#"
            ex:PersonShape a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:TripleRule ;
                sh:subject sh:this ;
                sh:predicate rdf:type ;
                sh:object ex:Agent ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(has(
            &inf,
            "http://example.org/alice",
            RDF_TYPE,
            "http://example.org/Agent"
        ));
        assert!(has(
            &inf,
            "http://example.org/bob",
            RDF_TYPE,
            "http://example.org/Agent"
        ));
        assert_eq!(inf.triples.len(), 2);
    }

    // ---- sh:TripleRule with a path node expression for the object ----
    #[test]
    fn triple_rule_path_object() {
        // Infer (this, ex:grandparent, X) where X = this/ex:parent/ex:parent.
        let data = g(r#"
            ex:a a ex:Person ; ex:parent ex:b .
            ex:b ex:parent ex:c .
        "#);
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:TripleRule ;
                sh:subject sh:this ;
                sh:predicate ex:grandparent ;
                sh:object [ sh:path ( ex:parent ex:parent ) ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(
            has(
                &inf,
                "http://example.org/a",
                "http://example.org/grandparent",
                "http://example.org/c"
            ),
            "{:?}",
            inf.triples
        );
        assert_eq!(inf.triples.len(), 1);
    }

    // ---- sh:SPARQLRule with sh:construct ----
    #[test]
    fn sparql_rule_construct() {
        let data = g("ex:alice a ex:Person ; ex:firstName \"Alice\" .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:SPARQLRule ;
                sh:construct """
                  CONSTRUCT { $this <http://example.org/label> ?n }
                  WHERE { $this <http://example.org/firstName> ?n }
                """ ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert_eq!(inf.triples.len(), 1, "{:?}", inf.triples);
        let t = &inf.triples[0];
        assert_eq!(t.predicate.as_str(), "http://example.org/label");
        assert_eq!(t.object.to_string(), "\"Alice\"");
    }

    // ---- sh:SPARQLRule with sh:prefixes ----
    #[test]
    fn sparql_rule_with_prefixes() {
        let data = g("ex:alice a ex:Person ; ex:firstName \"Alice\" .");
        let shapes = g(r#"
            ex:prefixes sh:declare [ sh:prefix "ex" ; sh:namespace "http://example.org/"^^xsd:anyURI ] .
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:SPARQLRule ;
                sh:prefixes ex:prefixes ;
                sh:construct "CONSTRUCT { $this ex:label ?n } WHERE { $this ex:firstName ?n }" ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert_eq!(inf.triples.len(), 1, "{:?}", inf.triples);
        assert_eq!(
            inf.triples[0].predicate.as_str(),
            "http://example.org/label"
        );
    }

    // ---- sh:condition gating ----
    #[test]
    fn condition_gates_rule() {
        // Only persons with an ex:active "true" flag get the ex:Agent type.
        let data = g(r#"
            ex:alice a ex:Person ; ex:active true .
            ex:bob   a ex:Person .
        "#);
        let shapes = g(r#"
            ex:ActiveShape a sh:NodeShape ;
              sh:property [ sh:path ex:active ; sh:hasValue true ] .
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:TripleRule ;
                sh:condition ex:ActiveShape ;
                sh:subject sh:this ;
                sh:predicate rdf:type ;
                sh:object ex:Agent ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(has(
            &inf,
            "http://example.org/alice",
            RDF_TYPE,
            "http://example.org/Agent"
        ));
        assert!(
            !has(
                &inf,
                "http://example.org/bob",
                RDF_TYPE,
                "http://example.org/Agent"
            ),
            "bob lacks the condition, must not be inferred: {:?}",
            inf.triples
        );
        assert_eq!(inf.triples.len(), 1);
    }

    // ---- sh:order sequencing (a later rule depends on an earlier rule's output) ----
    #[test]
    fn order_sequences_dependent_rules() {
        // Rule order 1 types every Person as ex:Agent; rule order 2 has a condition
        // (must be an ex:Agent) that ONLY holds because rule 1 already fired.
        let data = g("ex:alice a ex:Person .");
        let shapes = g(r#"
            ex:AgentShape a sh:NodeShape ;
              sh:property [ sh:path rdf:type ; sh:hasValue ex:Agent ] .
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:TripleRule ;
                sh:order 1 ;
                sh:subject sh:this ;
                sh:predicate rdf:type ;
                sh:object ex:Agent ;
              ] ;
              sh:rule [
                a sh:TripleRule ;
                sh:order 2 ;
                sh:condition ex:AgentShape ;
                sh:subject sh:this ;
                sh:predicate rdf:type ;
                sh:object ex:Verified ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(has(
            &inf,
            "http://example.org/alice",
            RDF_TYPE,
            "http://example.org/Agent"
        ));
        assert!(
            has(
                &inf,
                "http://example.org/alice",
                RDF_TYPE,
                "http://example.org/Verified"
            ),
            "the order-2 rule must see the order-1 inference: {:?}",
            inf.triples
        );
        assert_eq!(inf.triples.len(), 2);
    }

    /// `f64::from_str` accepts `NaN`, which compares with nothing. As a sort key it made
    /// the schedule's comparison cyclic, so `sort_by` could panic. Like any other unusable
    /// `sh:order`, it means the default 0, on `sh:rule` and on `sh:values` rules alike.
    #[test]
    fn nan_order_is_the_default_order() {
        let data = g("ex:alice a ex:Person .");
        let rule = |i: usize, order: &str| {
            format!(
                "ex:S sh:rule [ a sh:TripleRule ; sh:order {order} ; sh:subject sh:this ;
                   sh:predicate ex:p{i} ; sh:object ex:o ] ."
            )
        };
        let value = |i: usize, order: &str| {
            format!("ex:S sh:property [ sh:path ex:p{i} ; sh:order {order} ; sh:values ex:o ] .")
        };
        // Few enough rules that the sort compares neighbouring keys directly.
        let orders = ["2", "\"NaN\"^^xsd:double", "1", "\"unusable\"", "-1"];
        let pick = |i: usize| (i * i + i / 5) % 5;
        let key = |i: usize| [2, 0, 1, 0, -1][pick(i)];
        for make in [&rule as &dyn Fn(usize, &str) -> String, &value] {
            let mut shapes = String::from("ex:S a sh:NodeShape ; sh:targetClass ex:Person .\n");
            for i in 0..64 {
                shapes.push_str(&make(i, orders[pick(i)]));
            }
            // Triples are in first-inferred order, which is the schedule's order.
            let inf = apply_rules(&data, &g(&shapes));
            let ran: Vec<i32> = inf
                .triples
                .iter()
                .map(|t| key(t.predicate.as_str().rsplit('p').next().unwrap().parse().unwrap()))
                .collect();
            assert_eq!(ran.len(), 64);
            assert!(ran.is_sorted(), "{ran:?}");
        }
    }

    // ---- sh:deactivated ----
    #[test]
    fn deactivated_rule_is_ignored() {
        let data = g("ex:alice a ex:Person .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:TripleRule ;
                sh:deactivated true ;
                sh:subject sh:this ;
                sh:predicate rdf:type ;
                sh:object ex:Agent ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(inf.triples.is_empty(), "{:?}", inf.triples);
    }

    // ---- fixpoint termination on a transitively-chaining rule ----
    #[test]
    fn fixpoint_transitive_closure_terminates() {
        // A rule that closes ex:sub transitively: (this, ex:sub, Y) where
        // Y = this/ex:sub/ex:sub. Iterating to a fixpoint must add the closure
        // edges and then terminate (no infinite growth).
        let data = g(r#"
            ex:a a ex:N ; ex:sub ex:b .
            ex:b a ex:N ; ex:sub ex:c .
            ex:c a ex:N ; ex:sub ex:d .
            ex:d a ex:N .
        "#);
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:N ;
              sh:rule [
                a sh:TripleRule ;
                sh:subject sh:this ;
                sh:predicate ex:sub ;
                sh:object [ sh:path ( ex:sub ex:sub ) ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        // a reaches c (a/sub/sub) and d (after c→? ... a/sub*/sub) transitively.
        assert!(has(
            &inf,
            "http://example.org/a",
            "http://example.org/sub",
            "http://example.org/c"
        ));
        assert!(has(
            &inf,
            "http://example.org/a",
            "http://example.org/sub",
            "http://example.org/d"
        ));
        assert!(has(
            &inf,
            "http://example.org/b",
            "http://example.org/sub",
            "http://example.org/d"
        ));
        assert!(
            !inf.capped,
            "transitive closure must reach a fixpoint, not the cap"
        );
        assert!(inf.iterations >= 2, "needs >1 pass: {inf:?}");
    }

    // ---- the bounded cap protects against a non-terminating rule ----
    #[test]
    fn a_rule_left_out_by_a_limit_is_reported() {
        let graphs = |shapes: usize| {
            let users: String = (0..shapes)
                .map(|i| format!("ex:s{i} a sh:NodeShape ; sh:targetNode ex:a ; sh:rule ex:r . "))
                .collect();
            let long = "x".repeat(2_000);
            (
                g("@prefix ex: <http://ex/> . ex:a ex:p ex:b ."),
                g(&format!(
                    "@prefix ex: <http://ex/> . @prefix sh: <http://www.w3.org/ns/shacl#> . {users}
                     ex:r a sh:SPARQLRule ; sh:construct
                     \"CONSTRUCT {{ $this <http://ex/q> '{long}' }} WHERE {{ $this ?p ?o }}\" ."
                )),
            )
        };
        let domain = crate::FactDomain::AssertedPlusInferred;
        let (data, shapes) = graphs(5);
        let few = apply_rules(&data, &shapes);
        assert_eq!((few.triples.len(), few.capped), (1, false));
        assert!(crate::validate_with_domain(&data, &shapes, domain).conforms);
        let (data, shapes) = graphs(5_000);
        assert!(!ShapesModel::parse(&shapes).is_incomplete());
        assert!(apply_rules(&data, &shapes).capped);
        assert!(!crate::validate_with_domain(&data, &shapes, domain).conforms);
    }

    /// Long prefix declarations count once for each query, so they leave no rule out.
    #[test]
    fn a_rule_can_have_long_prefixes() {
        let data = g("ex:a ex:p ex:b .");
        let run = |namespace: usize| {
            let namespace = "x".repeat(namespace);
            let shapes = g(&format!(
                "ex:O sh:declare [ sh:prefix 'long' ; sh:namespace 'http://ex/{namespace}'^^xsd:anyURI ] .
                 ex:S a sh:NodeShape ; sh:targetNode ex:a ; sh:rule [
                   a sh:SPARQLRule ; sh:prefixes ex:O ;
                   sh:construct 'CONSTRUCT {{ $this <http://ex/q> 1 }} WHERE {{ $this ?p ?o }}' ] ."
            ));
            let inferred = apply_rules(&data, &shapes);
            (inferred.triples.len(), inferred.capped)
        };
        assert_eq!(run(10), (1, false));
        assert_eq!(run(100_000), (1, false));
    }

    #[test]
    fn a_target_where_selects_the_nodes_that_conform() {
        let data = g("ex:a a ex:N ; ex:p ex:b , ex:c . ex:b a ex:N . ex:c ex:p ex:c .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ; sh:targetWhere [ a sh:NodeShape ; sh:class ex:N ] ;
              sh:rule [ a sh:TripleRule ; sh:subject sh:this ;
                        sh:predicate ex:found ; sh:object ex:yes ] .
        "#);
        let mut found: Vec<_> = apply_rules(&data, &shapes)
            .triples
            .iter()
            .map(|t| t.subject.to_string())
            .collect();
        found.sort();
        assert_eq!(found, ["<http://example.org/a>", "<http://example.org/b>"]);
    }

    #[test]
    fn nonterminating_rule_is_capped() {
        // A CONSTRUCT that mints a FRESH blank node each pass never reaches a
        // fixpoint; the cap must stop it (and flag `capped`).
        let data = g("ex:a a ex:N .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:N ;
              sh:rule [
                a sh:SPARQLRule ;
                sh:construct "CONSTRUCT { $this <http://example.org/has> _:x } WHERE { }" ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(inf.capped, "a fresh-bnode-per-pass rule must hit the cap");
        assert_eq!(inf.iterations, MAX_ITERATIONS);
    }

    // ---- expand() returns data ∪ inferred as a queryable graph ----
    #[test]
    fn expand_merges_inferred() {
        let data = g("ex:alice a ex:Person .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:TripleRule ;
                sh:subject sh:this ;
                sh:predicate rdf:type ;
                sh:object ex:Agent ;
              ] .
        "#);
        let expanded = expand(&data, &shapes);
        let view = GraphView::new(&expanded);
        // Both the original type and the inferred type are present.
        let types = view.objects(
            &Term::NamedNode(NamedNode::new_unchecked("http://example.org/alice")),
            RDF_TYPE,
        );
        let strs: Vec<String> = types.iter().map(|t| t.to_string()).collect();
        assert!(strs.iter().any(|s| s.contains("Person")));
        assert!(strs.iter().any(|s| s.contains("Agent")));
    }

    // ---- no rules ⇒ empty inference, no iteration ----
    #[test]
    fn no_rules_is_noop() {
        let data = g("ex:alice a ex:Person .");
        let shapes = g("ex:S a sh:NodeShape ; sh:targetClass ex:Person ; sh:property [ sh:path ex:name ; sh:minCount 1 ] .");
        let inf = apply_rules(&data, &shapes);
        assert!(inf.triples.is_empty());
        assert_eq!(inf.iterations, 0);
    }

    // (sq-1m0n) -------- full node-expression algebra + sh:values --------

    /// All inferred object IRIs for `(s, p, ?)`, as ex:-local sorted strings.
    fn objs(inf: &Inference, s: &str, p: &str) -> Vec<String> {
        let mut v: Vec<String> = inf
            .triples
            .iter()
            .filter(|t| t.subject.to_string() == format!("<{s}>") && t.predicate.as_str() == p)
            .map(|t| t.object.to_string())
            .collect();
        v.sort();
        v
    }

    // ---- path node expression with explicit sh:nodes (start != focus) ----
    #[test]
    fn node_expr_path_with_explicit_nodes() {
        // Infer (this, ex:grandparentName, X) where the VALUE expression starts at
        // this/ex:parent (sh:nodes) and then walks ex:name — i.e. the parent's name.
        let data = g(r#"
            ex:a a ex:Person ; ex:parent ex:b .
            ex:b ex:name "Bob" .
        "#);
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:property [
                sh:path ex:grandparentName ;
                sh:values [ sh:nodes [ sh:path ex:parent ] ; sh:path ex:name ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        // (ex:a, ex:grandparentName, "Bob")
        assert_eq!(inf.triples.len(), 1, "{:?}", inf.triples);
        let t = &inf.triples[0];
        assert_eq!(t.subject.to_string(), "<http://example.org/a>");
        assert_eq!(t.predicate.as_str(), "http://example.org/grandparentName");
        assert_eq!(t.object.to_string(), "\"Bob\"");
    }

    // ---- filter-shape node expression ----
    #[test]
    fn node_expr_filter_shape() {
        // Of this/ex:item values, keep only those conforming to ex:HasLabelShape
        // (those with an rdfs:label), inferred under ex:goodItem.
        let data = g(r#"
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            ex:a a ex:Coll ; ex:item ex:x , ex:y , ex:z .
            ex:x rdfs:label "X" .
            ex:y rdfs:label "Y" .
            ex:z ex:other "no label" .
        "#);
        let shapes = g(r#"
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            ex:HasLabelShape a sh:NodeShape ;
              sh:property [ sh:path rdfs:label ; sh:minCount 1 ] .
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Coll ;
              sh:property [
                sh:path ex:goodItem ;
                sh:values [ sh:filterShape ex:HasLabelShape ; sh:nodes [ sh:path ex:item ] ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert_eq!(
            objs(&inf, "http://example.org/a", "http://example.org/goodItem"),
            vec![
                "<http://example.org/x>".to_string(),
                "<http://example.org/y>".to_string()
            ],
            "only x and y carry a label: {:?}",
            inf.triples
        );
    }

    // ---- union node expression ----
    #[test]
    fn node_expr_union() {
        // Union of this/ex:a values and this/ex:b values, deduplicated.
        let data = g(r#"
            ex:n a ex:T ; ex:a ex:x , ex:y ; ex:b ex:y , ex:z .
        "#);
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:T ;
              sh:property [
                sh:path ex:all ;
                sh:values [ sh:union ( [ sh:path ex:a ] [ sh:path ex:b ] ) ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert_eq!(
            objs(&inf, "http://example.org/n", "http://example.org/all"),
            vec![
                "<http://example.org/x>".to_string(),
                "<http://example.org/y>".to_string(),
                "<http://example.org/z>".to_string()
            ],
            "union {{x,y}} ∪ {{y,z}} = {{x,y,z}}: {:?}",
            inf.triples
        );
    }

    // ---- intersection node expression (with dedup) ----
    #[test]
    fn node_expr_intersection() {
        // Intersection of this/ex:a values and this/ex:b values.
        let data = g(r#"
            ex:n a ex:T ; ex:a ex:x , ex:y , ex:w ; ex:b ex:y , ex:z , ex:w .
        "#);
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:T ;
              sh:property [
                sh:path ex:both ;
                sh:values [ sh:intersection ( [ sh:path ex:a ] [ sh:path ex:b ] ) ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert_eq!(
            objs(&inf, "http://example.org/n", "http://example.org/both"),
            vec![
                "<http://example.org/w>".to_string(),
                "<http://example.org/y>".to_string()
            ],
            "intersection {{x,y,w}} ∩ {{y,z,w}} = {{y,w}}: {:?}",
            inf.triples
        );
    }

    // ---- a constant node expression in sh:values ----
    #[test]
    fn values_rule_constant() {
        // Every ex:Person gets ex:species ex:Human (a constant value expression).
        let data = g("ex:alice a ex:Person . ex:bob a ex:Person .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:property [ sh:path ex:species ; sh:values ex:Human ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(has(
            &inf,
            "http://example.org/alice",
            "http://example.org/species",
            "http://example.org/Human"
        ));
        assert!(has(
            &inf,
            "http://example.org/bob",
            "http://example.org/species",
            "http://example.org/Human"
        ));
        assert_eq!(inf.triples.len(), 2);
    }

    // ---- sh:values value rule with a path expression (the canonical "copy" rule) ----
    #[test]
    fn values_rule_path_copies() {
        // ex:fullName := this/ex:firstName (a property value rule on a property shape
        // that is a sh:property CHILD of the targeted node shape — fires for the
        // PARENT's focus nodes).
        let data =
            g(r#"ex:a a ex:Person ; ex:firstName "Ann" . ex:b a ex:Person ; ex:firstName "Ben" ."#);
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:property [
                sh:path ex:fullName ;
                sh:values [ sh:path ex:firstName ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert_eq!(inf.triples.len(), 2, "{:?}", inf.triples);
        let ann = inf
            .triples
            .iter()
            .find(|t| t.subject.to_string() == "<http://example.org/a>")
            .unwrap();
        assert_eq!(ann.predicate.as_str(), "http://example.org/fullName");
        assert_eq!(ann.object.to_string(), "\"Ann\"");
    }

    // ---- a non-predicate path on a sh:values shape is skipped (cannot be inferred) ----
    #[test]
    fn values_rule_non_predicate_path_skipped() {
        // sh:path is a sequence (not a single predicate) — no inferable predicate.
        let data = g("ex:a a ex:Person ; ex:x ex:b . ex:b ex:y ex:c .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:property [
                sh:path ( ex:x ex:y ) ;
                sh:values ex:K ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(inf.triples.is_empty(), "{:?}", inf.triples);
    }

    // ---- sh:values honours sh:deactivated on the property shape ----
    #[test]
    fn values_rule_deactivated() {
        let data = g("ex:a a ex:Person .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:property [
                a sh:PropertyShape ;
                sh:deactivated true ;
                sh:path ex:species ;
                sh:values ex:Human ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(inf.triples.is_empty(), "{:?}", inf.triples);
    }

    // ---- a TripleRule using the new union object expression ----
    #[test]
    fn triple_rule_union_object() {
        // (this, ex:contact, X) for X in (this/ex:email ∪ this/ex:phone).
        let data = g(r#"ex:a a ex:Person ; ex:email ex:e1 ; ex:phone ex:p1 ."#);
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:rule [
                a sh:TripleRule ;
                sh:subject sh:this ;
                sh:predicate ex:contact ;
                sh:object [ sh:union ( [ sh:path ex:email ] [ sh:path ex:phone ] ) ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert_eq!(
            objs(&inf, "http://example.org/a", "http://example.org/contact"),
            vec![
                "<http://example.org/e1>".to_string(),
                "<http://example.org/p1>".to_string()
            ],
            "{:?}",
            inf.triples
        );
    }

    // ---- an UNDECLARED custom function IRI is dropped, not misfired ----
    #[test]
    fn function_expression_is_dropped() {
        // [ ex:someFunction ( sh:this ) ] names a function IRI that is NOT declared
        // as a sh:SPARQLFunction, so the registry has no implementation: the value
        // rule must infer nothing (lenient drop), never panic or misfire.
        let data = g("ex:a a ex:Person .");
        let shapes = g(r#"
            ex:S a sh:NodeShape ;
              sh:targetClass ex:Person ;
              sh:property [
                sh:path ex:fx ;
                sh:values [ ex:someFunction ( sh:this ) ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(inf.triples.is_empty(), "{:?}", inf.triples);
    }

    // ---- (sq-mk9n) function-expression operators in a sh:values rule ----
    #[test]
    fn values_rule_function_concat() {
        // A `shnex:concat` function expression in sh:values infers one triple per
        // concatenated member: (focus, ex:both, v) for v in {ex:a-vals ∪ ex:b-vals}.
        let data = g("ex:a a ex:N ; ex:x ex:p ; ex:y ex:q .");
        let shapes = g(r#"
            @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
            ex:S a sh:NodeShape ;
              sh:targetClass ex:N ;
              sh:property [
                sh:path ex:both ;
                sh:values [ shnex:concat ( [ sh:path ex:x ] [ sh:path ex:y ] ) ] ;
              ] .
        "#);
        let inf = apply_rules(&data, &shapes);
        assert!(
            has(
                &inf,
                "http://example.org/a",
                "http://example.org/both",
                "http://example.org/p"
            ),
            "{:?}",
            inf.triples
        );
        assert!(
            has(
                &inf,
                "http://example.org/a",
                "http://example.org/both",
                "http://example.org/q"
            ),
            "{:?}",
            inf.triples
        );
        assert_eq!(inf.triples.len(), 2);
    }

    #[test]
    fn eval_node_expression_function_operators() {
        use crate::view::GraphView;
        // Exercise the registry directly through the public seam: sum/count/if.
        let data = g("ex:a a ex:N .");
        let shapes = g(r#"
            @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
            ex:Decl
              ex:sumExpr   [ shnex:sum ( 4 5 3 ) ] ;
              ex:countExpr [ shnex:count ( 4 3 3 ) ] ;
              ex:ifExpr    [ shnex:if true ; shnex:then 42 ] ;
              ex:distExpr  [ shnex:distinct ( 4 2 4 ) ] .
        "#);
        let view = GraphView::new(&shapes);
        let decl = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/Decl"));
        let focus = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/a"));
        let lex = |p: &str| -> Vec<String> {
            let e = view
                .object(&decl, &format!("http://example.org/{p}"))
                .unwrap();
            let mut v: Vec<String> = eval_node_expression(&data, &shapes, &e, &focus)
                .unwrap()
                .iter()
                .map(|t| match t {
                    Term::Literal(l) => l.value().to_string(),
                    _ => t.to_string(),
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(lex("sumExpr"), vec!["12".to_string()]);
        assert_eq!(lex("countExpr"), vec!["3".to_string()]);
        assert_eq!(lex("ifExpr"), vec!["42".to_string()]);
        assert_eq!(lex("distExpr"), vec!["2".to_string(), "4".to_string()]);
    }

    #[test]
    fn eval_node_expression_custom_sparql_function() {
        use crate::view::GraphView;
        // A declared sh:SPARQLFunction applied to one argument: doubles its input.
        let data = g("ex:a a ex:N .");
        let shapes = g(r#"
            ex:double a sh:SPARQLFunction ;
              sh:parameter [ sh:path ex:arg ] ;
              sh:select "SELECT ((?arg * 2) AS ?result) WHERE { }" .
            ex:Decl ex:call [ ex:double ( 21 ) ] .
        "#);
        let view = GraphView::new(&shapes);
        let decl = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/Decl"));
        let call = view.object(&decl, "http://example.org/call").unwrap();
        let focus = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/a"));
        let got: Vec<String> = eval_node_expression(&data, &shapes, &call, &focus)
            .expect("declared sh:SPARQLFunction must evaluate")
            .iter()
            .map(|t| match t {
                Term::Literal(l) => l.value().to_string(),
                _ => t.to_string(),
            })
            .collect();
        assert_eq!(got, vec!["42".to_string()], "21 * 2 = 42");
    }

    // ---- the public `eval_node_expression` seam, exercised directly ----
    #[test]
    fn eval_node_expression_seam() {
        use crate::view::GraphView;

        // Evaluate node expressions directly through the public seam (NOT via
        // apply_rules). The expression terms are the blank nodes that the SHACL-AF
        // `sh:values` algebra ranges over, so they exercise the real
        // parse_node_expr → NodeExpr::eval machinery — not a Constant short-circuit.
        let data = g(r#"
            ex:a ex:parent ex:b , ex:c .
            ex:b ex:name "Bob" .
            ex:c ex:name "Carol" .
            ex:d ex:name "Dave" .
        "#);
        let shapes = g(r#"
            ex:Decl
              # a path-with-sh:nodes expression: focus/ex:parent, then ex:name
              ex:goodExpr [ sh:nodes [ sh:path ex:parent ] ; sh:path ex:name ] ;
              # an unsupported function expression
              ex:fnExpr [ ex:someFunction ( sh:this ) ] .
        "#);
        let view = GraphView::new(&shapes);
        let decl = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/Decl"));
        let good_expr = view
            .object(&decl, "http://example.org/goodExpr")
            .expect("goodExpr node-expression bnode present");
        let fn_expr = view
            .object(&decl, "http://example.org/fnExpr")
            .expect("fnExpr node-expression bnode present");
        let focus = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/a"));

        let mut got: Vec<String> = eval_node_expression(&data, &shapes, &good_expr, &focus)
            .expect("supported path-with-sh:nodes form must evaluate")
            .iter()
            .map(|t| t.to_string())
            .collect();
        got.sort();
        // focus/ex:parent = {ex:b, ex:c}; their ex:name = {"Bob","Carol"}.
        // ex:d's name is NOT reachable from the focus, so it must be absent.
        assert_eq!(got, vec!["\"Bob\"".to_string(), "\"Carol\"".to_string()]);

        // An unsupported (function) expression returns None — the documented
        // "skip" contract — rather than a wrong/empty result set.
        assert!(
            eval_node_expression(&data, &shapes, &fn_expr, &focus).is_none(),
            "a function expression is not a supported node-expression form"
        );
    }

    /// (sq-u5rxj) A `shnex:var "<name>"` resolves a caller-supplied
    /// scope binding (other than `"focusNode"`); an absent name is the empty set.
    #[test]
    fn node_expr_var_resolves_caller_scope() {
        use crate::view::GraphView;
        let data = g("");
        let shapes = g(r#"
            ex:Decl ex:e [ <http://www.w3.org/ns/shacl-node-expr#var> "bound" ] ;
                    ex:u [ <http://www.w3.org/ns/shacl-node-expr#var> "missing" ] .
        "#);
        let view = GraphView::new(&shapes);
        let decl = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/Decl"));
        let bound_expr = view.object(&decl, "http://example.org/e").unwrap();
        let unbound_expr = view.object(&decl, "http://example.org/u").unwrap();
        let focus = Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://example.org/x"));

        let mut scope = Scope::default();
        let val = Term::Literal(oxrdf::Literal::new_simple_literal("hit"));
        scope.insert("bound".to_string(), vec![val.clone()]);

        // The bound var resolves to the scope value; the unbound var is empty.
        let got = eval_node_expression_with_scope(&data, &shapes, &bound_expr, &focus, &scope)
            .expect("var expression parses");
        assert_eq!(got, vec![val]);
        let none = eval_node_expression_with_scope(&data, &shapes, &unbound_expr, &focus, &scope)
            .expect("var expression parses");
        assert!(none.is_empty(), "an unbound var resolves to the empty set");
    }
}

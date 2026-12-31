//! SHACL 1.2 Inference Rules, separate from the SHACL-AF execution APIs.
//!
//! Rules use a snapshot per order group, iterate each layer separately, and run
//! run-once rules before iterating rules. Inputs are immutable. Failures are
//! returned rather than converted into empty inferences.

use crate::derived::Derived;
use crate::model::{sh, ComponentDef, ShapesModel};
use crate::node_expr::{parse_node_expr, NodeExpr};
use crate::parameters::local_name;
use crate::report::SeverityPolicy;
use crate::rules::{expand_graph, Inference, MAX_ITERATIONS};
use crate::view::GraphView;
use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use rustc_hash::FxHashSet;
use sparq_core::Graph;
use sparq_engine::PreparedQuery;
use std::cmp::Ordering;

use crate::rule_schedule::{clock, saturate};

const RDF_REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";
const BASE_GRAPH: &str = "urn:graph:base";

fn iri(s: &str) -> Term {
    NamedNode::new_unchecked(s).into()
}
fn typed(g: &GraphView, n: &Term, local: &str) -> bool {
    g.is_instance_of(n, &iri(&sh(local)))
}
fn boolean(g: &GraphView, n: &Term, local: &str) -> bool {
    matches!(g.object(n, &sh(local)), Some(Term::Literal(l)) if l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#boolean" && matches!(l.value(), "true" | "1"))
}
fn number(g: &GraphView, n: &Term, local: &str) -> Result<String, String> {
    match g.object(n, &sh(local)) {
        None => Ok("0".into()),
        Some(Term::Literal(l))
            if matches!(
                l.datatype().as_str(),
                "http://www.w3.org/2001/XMLSchema#integer"
                    | "http://www.w3.org/2001/XMLSchema#decimal"
            ) && sparq_substrate::numeric::split_decimal(l.value()).is_some() =>
        {
            Ok(l.value().into())
        }
        _ => Err(format!("Invalid sh:{local} on {n}")),
    }
}
fn cmp(a: &str, b: &str) -> Ordering {
    sparq_substrate::numeric::cmp_plain_decimal(a, b).expect("validated decimal")
}

struct Rule {
    node: Term,
    owners: Vec<usize>,
    global: bool,
    layer: String,
    order: String,
    once: bool,
    kind: Kind,
    conditions: Vec<usize>,
    expected: Vec<Term>,
}
enum Kind {
    /// The subject, predicate and object. An absent one is the focus node.
    Triple([Option<NodeExpr>; 3]),
    Sparql {
        query: spargebra::Query,
        params: Vec<Vec<(String, Term)>>,
    },
}

/// Apply SHACL 1.2 rules, returning only new inferred triples.
///
/// `rule_set = None` selects every rule in the shapes graph; `Some(iri)` selects
/// that rule set and its transitive `sh:includesRuleSet` closure. Unsupported rule
/// types, expression/query failures and an exhausted iteration bound return `Err`.
/// Unsupported processors on any rule or rule set in the shapes graph fail even
/// when that node is unselected or deactivated. The legacy [`crate::apply_rules`]
/// retains SHACL-AF semantics.
pub fn apply_rules(
    data: &Graph,
    shapes: &Graph,
    rule_set: Option<&Term>,
) -> Result<Inference, String> {
    let sets: Vec<Term> = rule_set.cloned().into_iter().collect();
    execute(data, shapes, &sets, rule_set.is_none())
}

pub(crate) fn entailments(shapes: &Graph) -> (Vec<Term>, bool) {
    let g = GraphView::new(shapes);
    let mut sets = Vec::new();
    let mut all = false;
    for [_, _, regime] in g.triples(None, Some(&sh("entailment")), None) {
        if regime == iri(&sh("RulesEntailment")) {
            all = true;
        } else if typed(&g, &regime, "RuleSet") {
            sets.push(regime);
        }
    }
    (sets, all)
}

fn selected(g: &GraphView, sets: &[Term], all: bool) -> Result<Vec<Term>, String> {
    let mut out = Vec::new();
    let mut todo = sets.to_vec();
    let mut seen = FxHashSet::default();
    while let Some(set) = todo.pop() {
        if !seen.insert(set.clone()) {
            continue;
        }
        if !typed(g, &set, "RuleSet") {
            return Err(format!("Unknown rule set {set}"));
        }
        out.extend(g.objects(&set, &sh("hasRule")));
        todo.extend(g.objects(&set, &sh("includesRuleSet")));
    }
    if all {
        out.extend(all_rules(g));
    }
    Ok(crate::view::dedup(out))
}

fn all_rules(g: &GraphView) -> Vec<Term> {
    let mut out = Vec::new();
    for local in ["Rule", "SPARQLRule", "TripleRule"] {
        out.extend(g.instances_of(&iri(&sh(local))));
    }
    for template in g.instances_of(&iri(&sh("SPARQLRuleTemplate"))) {
        out.extend(g.instances_of(&template));
    }
    for [_, _, rule] in g.triples(None, Some(&sh("rule")), None) {
        out.push(rule);
    }
    out
}

fn check_processors(g: &GraphView) -> Result<(), String> {
    // Processor requirements apply across the shapes graph, before selection or
    // deactivation. Checking included sets also covers their inherited values:
    // no custom processor is currently supported by this executor.
    let mut nodes = all_rules(g);
    nodes.extend(g.instances_of(&iri(&sh("RuleSet"))));
    for local in ["hasRule", "includesRuleSet"] {
        for [set, _, member] in g.triples(None, Some(&sh(local)), None) {
            nodes.extend([set, member]);
        }
    }
    for node in crate::view::dedup(nodes) {
        if !g.objects(&node, &sh("ruleProcessor")).is_empty() {
            return Err(format!("Unsupported rule processor on {node}"));
        }
    }
    Ok(())
}

fn parse(shapes: &Graph, model: &mut ShapesModel, nodes: Vec<Term>) -> Result<Vec<Rule>, String> {
    let g = GraphView::new(shapes);
    let mut rules = Vec::new();
    let templates = g.instances_of(&iri(&sh("SPARQLRuleTemplate")));
    for node in nodes {
        if g.objects(&node, &sh("deactivated")).len() > 1 {
            return Err(format!("Multiple sh:deactivated values on {node}"));
        }
        if boolean(&g, &node, "deactivated") {
            continue;
        }
        for local in [
            "layer",
            "order",
            "runOnce",
            "subject",
            "predicate",
            "object",
        ] {
            if g.objects(&node, &sh(local)).len() > 1 {
                return Err(format!("Multiple sh:{local} values on {node}"));
            }
        }
        for local in ["runOnce", "deactivated"] {
            if let Some(value) = g.object(&node, &sh(local)) {
                if !matches!(value, Term::Literal(l) if l.datatype().as_str()=="http://www.w3.org/2001/XMLSchema#boolean" && matches!(l.value(),"true"|"false"|"1"|"0"))
                {
                    return Err(format!("Invalid sh:{local} on {node}"));
                }
            }
        }
        let owners: Vec<_> = g
            .subjects(&sh("rule"), &node)
            .iter()
            .filter_map(|owner| model.ensure_shape(shapes, owner))
            .collect();
        let global = g.subjects(&sh("rule"), &node).is_empty();
        let conditions = model.condition_ids(&g, &node);
        // A template can be a subclass of sh:SPARQLRule. Its rules have no query of their own.
        let kind = if let Some(template) = templates.iter().find(|t| g.is_instance_of(&node, t)) {
            sparql_kind(&g, &node, template, global, true)?
        } else if typed(&g, &node, "SPARQLRule") {
            sparql_kind(&g, &node, &node, global, false)?
        } else if typed(&g, &node, "TripleRule") {
            let mut expressions = [None, None, None];
            for (local, parsed) in ["subject", "predicate", "object"]
                .iter()
                .zip(&mut expressions)
            {
                let Some(expr) = g.object(&node, &sh(local)) else {
                    continue;
                };
                model.register_node_expr_shapes(shapes, &expr);
                let expr = parse_node_expr(&g, model, &expr)
                    .ok_or_else(|| format!("Unsupported or ill-formed sh:{local} on {node}"))?;
                *parsed = Some(expr);
            }
            Kind::Triple(expressions)
        } else {
            return Err(format!("Unsupported rule type on {node}"));
        };
        rules.push(Rule {
            layer: number(&g, &node, "layer")?,
            order: number(&g, &node, "order")?,
            once: boolean(&g, &node, "runOnce"),
            expected: g.objects(&node, &sh("expectedPredicate")),
            node,
            owners,
            global,
            kind,
            conditions,
        });
    }
    rules.sort_by(|a, b| cmp(&a.layer, &b.layer).then_with(|| cmp(&a.order, &b.order)));
    Ok(rules)
}

/// Why [`sparql_kind`] refuses rules beyond the [`crate::expansion`] limits.
const TOO_OFTEN: &str = "The rules use the same queries or values too often";

fn sparql_kind(
    g: &GraphView,
    node: &Term,
    template: &Term,
    global: bool,
    is_template: bool,
) -> Result<Kind, String> {
    let bodies = g.objects(template, &sh("construct"));
    let [Term::Literal(body)] = bodies.as_slice() else {
        return Err("Expected exactly one sh:construct string".into());
    };
    if body.datatype().as_str() != "http://www.w3.org/2001/XMLSchema#string" {
        return Err("sh:construct must be a string".into());
    }
    let body = body.value();
    let prefixes = crate::model::collect_prefixes_from(g, &g.objects(template, &sh("prefixes")));
    if !crate::expansion::take_query(g, node, "construct", prefixes.len(), body.len()) {
        return Err(TOO_OFTEN.into());
    }
    let query = spargebra::SparqlParser::new()
        .parse_query(&format!("{prefixes}\n{body}"))
        .map_err(|e| e.to_string())?;
    let spargebra::Query::Construct { pattern, .. } = &query else {
        return Err("Rule query must be CONSTRUCT".into());
    };
    let mut params = vec![Vec::new()];
    let mut names = Vec::new();
    if is_template {
        for p in g.objects(template, &sh("parameter")) {
            let Term::NamedNode(path) =
                g.object(&p, &sh("path")).ok_or("Parameter without path")?
            else {
                return Err("Parameter path must be an IRI".into());
            };
            let name = local_name(path.as_str()).to_string();
            names.push(name.clone());
            let values = g.objects(node, path.as_str());
            if values.is_empty() {
                if !boolean(g, &p, "optional") {
                    return Err(format!("Missing parameter {path} on {node}"));
                }
                continue;
            }
            // Each combination of values is a run of the rule.
            let long = |values: &[Term]| values.iter().map(crate::expansion::long_text).sum::<usize>();
            let rows = params.len().saturating_mul(values.len());
            let bytes = params.iter().fold(long(&values).saturating_mul(params.len()), |sum, row| {
                let row = row.iter().map(|(_, v)| crate::expansion::long_text(v)).sum::<usize>();
                sum.saturating_add(row.saturating_mul(values.len()))
            });
            let at = || (node.clone(), path.clone().into());
            if !crate::expansion::take(rows.saturating_mul(names.len()))
                || !crate::expansion::take_bytes(g, bytes, at)
            {
                return Err(TOO_OFTEN.into());
            }
            params = params
                .into_iter()
                .flat_map(|row| {
                    values
                        .iter()
                        .map(|v| {
                            let mut r = row.clone();
                            r.push((name.clone(), v.clone()));
                            r
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
        }
    }
    if !global {
        names.push("this".into());
    }
    if !names.is_empty() {
        crate::sparql::check_pre_binding(
            pattern,
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .map_err(|e| format!("{e:?}"))?;
    }
    Ok(Kind::Sparql { query, params })
}

/// Whether two of the values that a component's validator pre-binds share a variable.
fn is_ambiguous(component: &ComponentDef) -> bool {
    let mut names = vec!["this", "value"];
    names.extend(component.parameters.iter().map(|p| p.var.as_str()));
    names.sort_unstable();
    names.windows(2).any(|pair| pair[0] == pair[1])
}

pub(crate) fn execute(
    data: &Graph,
    shapes: &Graph,
    sets: &[Term],
    all: bool,
) -> Result<Inference, String> {
    let mut model = ShapesModel::parse(shapes);
    let g = GraphView::new(shapes);
    check_processors(&g)?;
    let nodes = selected(&g, sets, all)?;
    let parse = || {
        let rules = parse(shapes, &mut model, nodes)?;
        match crate::expansion::take_notes().first() {
            Some((node, _, message)) => Err(format!("{node}: {message}")),
            None => Ok(rules),
        }
    };
    let mut rules = crate::expansion::shared(&g, parse)?;
    if crate::expansion::take_exceeded() || model.incomplete {
        return Err(TOO_OFTEN.into());
    }
    if model.has_unreliable_shapes() || model.components.iter().any(is_ambiguous) {
        return Err("Ill-formed rule shapes or condition query".into());
    }
    if rules
        .iter()
        .any(|r| matches!(&r.kind, Kind::Sparql { query, .. } if clock::needed(query)))
    {
        let clock = sparq_engine::query(data, "SELECT (NOW() AS ?now) WHERE {}")?;
        let Some(Some(Term::Literal(now))) = clock.rows.first().and_then(|r| r.first()) else {
            return Err("NOW unavailable".into());
        };
        for rule in &mut rules {
            if let Kind::Sparql { query, .. } = &mut rule.kind {
                clock::freeze(query, now);
            }
        }
    }
    let base: FxHashSet<Triple> = triples(data).into_iter().collect();
    let mut inferred: FxHashSet<Triple> = FxHashSet::default();
    let mut iterations = 0;
    let mut start = 0;
    while start < rules.len() {
        let end = start
            + rules[start..]
                .partition_point(|r| cmp(&r.layer, &rules[start].layer) == Ordering::Equal);
        let layer = &rules[start..end];
        let snapshot = expand_graph(data, &inferred.iter().cloned().collect::<Vec<_>>());
        let (derived, failures) =
            crate::functions::with_validation(&snapshot, shapes, SeverityPolicy::Shacl12, || {
                derive(&snapshot, &model, layer)
            });
        if !failures.is_empty() {
            return Err("Derived expression evaluation failed".into());
        }
        let derived = derived?;
        iteration(
            data,
            shapes,
            &model,
            &base,
            &derived,
            &mut inferred,
            layer,
            true,
        )?;
        iterations += saturate(MAX_ITERATIONS, "SHACL 1.2 rule iteration limit exceeded", || {
            iteration(data, shapes, &model, &base, &derived, &mut inferred, layer, false)
        })?;
        let kept = |triple: &Triple| base.contains(triple) || inferred.contains(triple);
        let dropped: Vec<_> = derived.into_iter().filter(|triple| !kept(triple)).collect();
        remove(&mut inferred, dropped);
        start = end;
    }
    let temporary = temporary(&inferred);
    remove(&mut inferred, temporary);
    let mut triples: Vec<_> = inferred.into_iter().collect();
    triples.sort_by_key(ToString::to_string);
    Ok(Inference {
        triples,
        iterations,
        capped: false,
        failures: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn iteration(
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
    base: &FxHashSet<Triple>,
    derived: &[Triple],
    inferred: &mut FxHashSet<Triple>,
    rules: &[Rule],
    once: bool,
) -> Result<bool, String> {
    let severity = SeverityPolicy::Shacl12;
    let mut changed = false;
    let mut start = 0;
    while start < rules.len() {
        let end = start
            + rules[start..]
                .partition_point(|r| cmp(&r.order, &rules[start].order) == Ordering::Equal);
        let snapshot = expand_graph(
            data,
            &inferred
                .iter()
                .cloned()
                .chain(derived.iter().cloned())
                .collect::<Vec<_>>(),
        );
        let view = GraphView::new(&snapshot);
        let (output, failures) = crate::functions::with_validation(&snapshot, shapes, severity, || {
            let limits = crate::functions::limits();
            let mut output = Vec::new();
            let mut sparql_dataset = None;
            for rule in &rules[start..end] {
                if rule.once != once {
                    continue;
                }
                let foci = if rule.global {
                    vec![None]
                } else {
                    let derived = Derived {
                        view: &view,
                        model,
                        severity,
                    };
                    let nodes = |&sid| {
                        let mut nodes = derived.target_nodes(sid);
                        nodes.retain(|node| derived.is_active(sid, node));
                        nodes
                    };
                    crate::view::dedup(rule.owners.iter().flat_map(nodes))
                        .into_iter()
                        .map(Some)
                        .collect()
                };
                for focus in foci {
                    if limits.stopped(output.len()) {
                        return Err("Rule evaluation stopped".into());
                    }
                    if focus.as_ref().is_some_and(|focus| {
                        !crate::eval::conditions_met(
                            &snapshot,
                            model,
                            &rule.conditions,
                            focus,
                            severity,
                        )
                    }) {
                        continue;
                    }
                    let rule_data = if matches!(rule.kind, Kind::Sparql { .. }) {
                        if sparql_dataset.is_none() {
                            let mut dataset = snapshot.fork();
                            dataset.add_named(iri(BASE_GRAPH), data.fork())?;
                            sparql_dataset = Some(dataset);
                        }
                        sparql_dataset.as_ref().unwrap()
                    } else {
                        &snapshot
                    };
                    let view = GraphView::new(rule_data);
                    output.extend(fire(&view, model, rule, focus.as_ref())?);
                }
            }
            Ok::<_, String>(output)
        });
        if !failures.is_empty() {
            return Err("Evaluating the targets or conditions of a rule failed".into());
        }
        for triple in output? {
            if !base.contains(&triple) && inferred.insert(triple) {
                changed = true;
            }
        }
        start = end;
    }
    Ok(changed)
}

fn fire(
    data: &GraphView,
    model: &ShapesModel,
    rule: &Rule,
    focus: Option<&Term>,
) -> Result<Vec<Triple>, String> {
    match &rule.kind {
        Kind::Triple(exprs) => {
            let mut values = Vec::new();
            for expr in exprs {
                values.push(match expr {
                    Some(e) => e.output(data, model, focus, SeverityPolicy::Shacl12)?,
                    None => focus.cloned().into_iter().collect(),
                });
            }
            let mut out = Vec::new();
            for s in &values[0] {
                let Ok(subject) = NamedOrBlankNode::try_from(s.clone()) else {
                    continue;
                };
                for p in &values[1] {
                    let Term::NamedNode(predicate) = p else {
                        continue;
                    };
                    for object in &values[2] {
                        out.push(Triple::new(
                            subject.clone(),
                            predicate.clone(),
                            object.clone(),
                        ));
                    }
                }
            }
            Ok(out)
        }
        Kind::Sparql { query, params } => {
            let mut out = Vec::new();
            for row in params {
                let mut bindings: Vec<_> = row.iter().map(|(n, t)| (n.as_str(), t)).collect();
                if let Some(f) = focus {
                    bindings.push(("this", f));
                }
                let triples = crate::sparql::pre_bind_construct(query, &bindings)
                    .and_then(|bound| PreparedQuery::from_query_with_versions(bound, Vec::new()))
                    .and_then(|bound| crate::functions::limits().construct(data.graph(), &bound));
                out.extend(triples.map_err(|e| format!("{}: {e}", rule.node))?);
            }
            Ok(out)
        }
    }
}

/// The triples that the rules expect `sh:values` and `sh:defaultValue` to add to `data`.
fn derive(data: &Graph, model: &ShapesModel, rules: &[Rule]) -> Result<Vec<Triple>, String> {
    let view = GraphView::new(data);
    let expected: FxHashSet<&Term> = rules.iter().flat_map(|r| &r.expected).collect();
    let limits = crate::functions::limits();
    let derived = Derived {
        view: &view,
        model,
        severity: SeverityPolicy::Shacl12,
    };
    let mut out = FxHashSet::default();
    for predicate in expected {
        let Term::NamedNode(path) = predicate else {
            continue;
        };
        let shapes = model.derivations.by_predicate.get(path.as_str());
        for &sid in shapes.into_iter().flatten() {
            for focus in derived.foci(sid)?.iter() {
                if limits.stopped(out.len()) {
                    return Err("Rule evaluation stopped".into());
                }
                let Ok(subject) = NamedOrBlankNode::try_from(focus.clone()) else {
                    continue;
                };
                let values = view.objects(focus, path.as_str());
                for value in derived.added(sid, focus, &values) {
                    out.insert(Triple::new(subject.clone(), path.clone(), value));
                }
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// The triples with a reifier that `sh:tempTriple true` marks as temporary.
fn temporary(inferred: &FxHashSet<Triple>) -> Vec<Triple> {
    let g = crate::graph_from_triples(inferred.iter().cloned());
    let view = GraphView::new(&g);
    view.subjects(&sh("tempTriple"), &Literal::from(true).into())
        .iter()
        .flat_map(|reifier| view.objects(reifier, RDF_REIFIES))
        .filter_map(|term| match term {
            Term::Triple(triple) => Some(*triple),
            _ => None,
        })
        .collect()
}

/// Removes `triples` and their annotations.
fn remove(inferred: &mut FxHashSet<Triple>, triples: Vec<Triple>) {
    if triples.is_empty() {
        return;
    }
    let g = crate::graph_from_triples(inferred.iter().cloned());
    let view = GraphView::new(&g);
    for triple in triples {
        inferred.remove(&triple);
        for reifier in view.subjects(RDF_REIFIES, &Term::Triple(Box::new(triple))) {
            for [s, p, o] in view.triples(Some(&reifier), None, None) {
                if let (Ok(s), Term::NamedNode(p)) = (NamedOrBlankNode::try_from(s), p) {
                    inferred.remove(&Triple::new(s, p, o));
                }
            }
        }
    }
}

fn triples(data: &Graph) -> Vec<Triple> {
    GraphView::new(data)
        .triples(None, None, None)
        .into_iter()
        .map(|[s, p, o]| {
            let Term::NamedNode(p) = p else {
                unreachable!()
            };
            Triple::new(NamedOrBlankNode::try_from(s).expect("RDF subject"), p, o)
        })
        .collect()
}

//! A stateless, offline federation plan. Only the caller can supply descriptor documents.
#![forbid(unsafe_code)]

use serde::Deserialize;
use serde_json::{json, Value};
use sparq_fedclient::select::Select;
use sparq_fedclient::{
    bind_block_size, Action, Capability, FedError, FederatedSource, Federation, Interface,
    LocalSource, Matches, Member, Operation, QuerySize, SourceType, Step, SubQuery,
};
use sparq_fedplan::{
    plan_bgp, JoinAlgo, JoinNode, PatternSources, PlanOptions, SourceDescriptor,
};
use std::sync::Arc;
use wasm_bindgen::prelude::*;

mod source;

const MAX_REQUEST_BYTES: usize = 512 * 1024;
const MAX_QUERY_BYTES: usize = 16 * 1024;
const MAX_EXPANDED_BYTES: usize = 128 * 1024;
const MAX_SOURCES: usize = 32;
const MAX_PATTERNS: usize = 32;
const MAX_DEPTH: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    query: String,
    sources: Vec<source::Source>,
}

/// List the steps in which a query over these sources would be answered. Both documents are JSON,
/// and all indices start at zero.
///
/// The result has `sources` and `steps`, in their order. The steps are those for a query that
/// finds something and compares no blank nodes. If sources are asked in a step, it has:
///
/// - `values`: variables whose values come from earlier steps. Only solutions with these values
///   are needed, so a run adds them to the requests, unless there are too many.
/// - `repeated`: whether it is repeated as long as there are new values, to follow a path.
/// - `selection`: the kept and pruned sources for each pattern, with estimated rows.
/// - `filters` and `requests`: each request lists which filters it has (`pushedFilters`) and which
///   the client applies (`localFilters`). TPF and brTPF use one pattern per request. Their
///   SELECT text describes the pattern.
/// - `plan`: the join tree, its order and estimated cost, or null if nothing is joined.
///
/// Missing counts and the estimates that depend on them are null. The other steps have only
/// `local`, which the client does by itself: `{step}` is the result of an earlier step, and
/// `{operator, parts}` an operator of SPARQL over such results.
#[wasm_bindgen]
pub fn plan(request: &str) -> Result<String, String> {
    if request.len() > MAX_REQUEST_BYTES {
        return Err(format!("Request exceeds {MAX_REQUEST_BYTES} bytes"));
    }
    let input: Input =
        serde_json::from_str(request).map_err(|e| format!("Invalid request: {e}"))?;
    if input.sources.is_empty() || input.sources.len() > MAX_SOURCES {
        return Err(format!("Provide between 1 and {MAX_SOURCES} sources"));
    }
    if input.query.len() > MAX_QUERY_BYTES {
        return Err(format!("Query exceeds {MAX_QUERY_BYTES} bytes"));
    }
    let size = QuerySize::of(&input.query).map_err(|e| e.to_string())?;
    if size.patterns > MAX_PATTERNS {
        return Err(format!("At most {MAX_PATTERNS} patterns are supported"));
    }
    if size.depth > MAX_DEPTH {
        return Err(format!("At most {MAX_DEPTH} nested operators are supported"));
    }
    // Expanded IRIs can repeat in every request when sources overlap.
    if size.bytes > MAX_EXPANDED_BYTES {
        return Err(format!("Expanded query exceeds {MAX_EXPANDED_BYTES} bytes"));
    }
    let mut members = Vec::new();
    let mut sources = Vec::new();
    for (i, source) in input.sources.iter().enumerate() {
        if input.sources[..i].iter().any(|s| s.url == source.url) {
            return Err(format!("Duplicate source URL at source {}", i + 1));
        }
        let (descriptor, capability) = source
            .read()
            .map_err(|e| format!("Source {}: {e}", i + 1))?;
        sources.push(json!({
            "url": source.url, "interface": source.interface,
            "bindBlockSize": bind_block_size(&capability),
            "hasPartitions": descriptor.predicates().next().is_some(),
        }));
        members.push(Member {
            url: source.url.clone(),
            source: Arc::new(Silent(LocalSource {
                id: source.url.clone(),
            })),
            capability,
            descriptor: Some(descriptor),
        });
    }
    let explanation = Federation::new(&members).explain(&input.query);
    let steps = explanation.map_err(|e| e.to_string())?.steps;
    let steps: Result<Vec<Value>, String> = steps.iter().map(|s| step(s, &members)).collect();
    Ok(json!({"sources": sources, "steps": steps?}).to_string())
}

/// A source that must not be asked for anything.
struct Silent(LocalSource);

impl FederatedSource for Silent {
    fn source_type(&self) -> SourceType<'_> {
        SourceType::Local(&self.0)
    }

    fn discover(&self) -> Result<(Capability, Option<SourceDescriptor>), FedError> {
        self.0.discover()
    }

    fn execute(&self, _: &SubQuery) -> Result<String, FedError> {
        Err(FedError::Transport("A plan sends no requests".into()))
    }
}

fn step(step: &Step, members: &[Member]) -> Result<Value, String> {
    let (requests, filters, plan) = match &step.action {
        Action::Here(operation) => return Ok(json!({"local": local(operation)})),
        Action::Join { select, selection } => {
            let filters: Vec<_> = select.filters.iter().map(|f| f.expr.clone()).collect();
            let plan = join_plan(select, selection, &step.patterns, members)?;
            (requests(select, selection, members)?, filters, plan)
        }
        Action::Ask { members, query } => {
            let patterns: Vec<_> = (0..step.patterns.len()).collect();
            let request = |member: &usize| {
                json!({
                    "source": member, "patterns": patterns, "exclusive": members.len() == 1,
                    "fragment": false, "query": query, "pushedFilters": [], "localFilters": [],
                })
            };
            (members.iter().map(request).collect(), vec![], Value::Null)
        }
        _ => return Err("This step is unknown".into()),
    };
    let rows = |p: &Matches| {
        let kept: Vec<_> = p
            .members
            .iter()
            .map(|(source, rows)| json!({"source": source, "estimatedRows": rows}))
            .collect();
        let pruned = |s: &usize| p.members.iter().all(|(member, _)| member != s);
        let pruned: Vec<_> = (0..members.len()).filter(pruned).collect();
        json!({"text": p.pattern, "kept": kept, "pruned": pruned})
    };
    let selection: Vec<_> = step.patterns.iter().map(rows).collect();
    Ok(json!({
        "values": step.values, "repeated": step.repeated, "selection": selection,
        "filters": filters, "requests": requests, "plan": plan,
    }))
}

fn local(operation: &Operation) -> Value {
    match operation {
        Operation::Step(i) => json!({"step": i}),
        Operation::Operator(name, parts) => {
            let parts: Vec<_> = parts.iter().map(local).collect();
            json!({"operator": name, "parts": parts})
        }
    }
}

fn requests(
    select: &Select,
    selection: &[PatternSources],
    members: &[Member],
) -> Result<Vec<Value>, String> {
    if selection.iter().any(|p| p.candidates.is_empty()) {
        return Ok(vec![]);
    }
    let capabilities: Vec<_> = members.iter().map(|m| m.capability.clone()).collect();
    let requests = select.requests(selection, &capabilities)?.into_iter();
    let request = |r: sparq_fedclient::select::Request| {
        let source = r.group.source;
        let fragment = matches!(
            capabilities[source].interface,
            Interface::Tpf | Interface::BrTpf
        );
        json!({
            "source": source, "patterns": r.group.patterns, "exclusive": r.exclusive,
            "fragment": fragment, "query": r.pushed.sub.sparql,
            "pushedFilters": r.pushed.pushed_filters, "localFilters": r.pushed.local_filters,
        })
    };
    Ok(requests.map(request).collect())
}

/// The order in which the patterns are joined, or null if nothing is joined.
fn join_plan(
    select: &Select,
    selection: &[PatternSources],
    patterns: &[Matches],
    members: &[Member],
) -> Result<Value, String> {
    if selection.iter().any(|p| p.candidates.is_empty()) {
        return Ok(Value::Null);
    }
    let descriptors: Vec<_> = members.iter().filter_map(|m| m.descriptor.clone()).collect();
    let options = PlanOptions::default();
    let tree = plan_bgp(&select.bgp, selection, &descriptors, &options)
        .ok_or("The planner returned no join plan")?;
    if !tree.total_cost.is_finite() {
        return Err("The source statistics overflow the estimated plan cost".into());
    }
    let known = |p: &Matches| p.members.iter().all(|(_, rows)| rows.is_some());
    let estimates = selection.iter().zip(patterns);
    let estimates: Vec<_> = estimates
        .map(|(ps, p)| known(p).then(|| ps.total_cardinality()))
        .collect();
    let (root, known) = join(&tree.root, &estimates)?;
    Ok(json!({
        "root": root, "joinOrder": tree.join_order(),
        "estimatedCost": known.then_some(tree.total_cost),
    }))
}

fn join(node: &JoinNode, estimates: &[Option<f64>]) -> Result<(Value, bool), String> {
    if !node.cardinality().is_finite() {
        return Err("The source statistics overflow an estimated row count".into());
    }
    let leaf = |i: usize| json!({"pattern": i, "estimatedRows": estimates[i]});
    Ok(match node {
        JoinNode::Leaf { pattern, .. } => (leaf(*pattern), estimates[*pattern].is_some()),
        JoinNode::Join {
            left,
            right,
            algo,
            cardinality,
            cost,
        } => {
            let algorithm = match algo {
                JoinAlgo::Bind => "Bind",
                JoinAlgo::Hash => "Hash",
                JoinAlgo::Streaming => "Streaming",
            };
            let (child, left_known) = join(left, estimates)?;
            let known = left_known && estimates[*right].is_some();
            let node = json!({
                "algorithm": algorithm, "estimatedRows": known.then_some(cardinality),
                "estimatedCost": known.then_some(cost), "left": child, "right": leaf(*right),
            });
            (node, known)
        }
    })
}

#[cfg(test)]
mod tests;

//! A stateless, offline federation plan. Only the caller can supply descriptor documents.
#![forbid(unsafe_code)]

use serde::Deserialize;
use serde_json::{json, Value};
use sparq_fedclient::select::Select;
use sparq_fedclient::{bind_block_size, Interface};
use sparq_fedplan::{plan_bgp, JoinAlgo, JoinNode, PlanOptions};
use wasm_bindgen::prelude::*;

mod source;

const MAX_REQUEST_BYTES: usize = 512 * 1024;
const MAX_QUERY_BYTES: usize = 16 * 1024;
const MAX_EXPANDED_BYTES: usize = 128 * 1024;
const MAX_SOURCES: usize = 32;
const MAX_PATTERNS: usize = 32;
const MAX_FILTERS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    query: String,
    sources: Vec<source::Source>,
}

/// Explain one SELECT over declared sources. Both documents are JSON.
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
    let query = Select::parse(&input.query)?;
    if query.bgp.len() > MAX_PATTERNS {
        return Err(format!("At most {MAX_PATTERNS} patterns are supported"));
    }
    if query.filters.len() > MAX_FILTERS {
        return Err(format!(
            "At most {MAX_FILTERS} FILTER conjuncts are supported"
        ));
    }
    let patterns = query.patterns()?;
    // Expanded IRIs can repeat in every request when sources overlap.
    let expanded: usize = patterns
        .iter()
        .map(String::len)
        .chain(query.filters.iter().map(|f| f.expr.len()))
        .sum();
    if expanded > MAX_EXPANDED_BYTES {
        return Err(format!("Expanded query exceeds {MAX_EXPANDED_BYTES} bytes"));
    }
    let mut descriptors = Vec::new();
    let mut capabilities = Vec::new();
    let mut sources = Vec::new();
    for (i, source) in input.sources.iter().enumerate() {
        if input.sources[..i].iter().any(|s| s.url == source.url) {
            return Err(format!("Duplicate source URL at source {}", i + 1));
        }
        let (desc, cap) = source
            .read()
            .map_err(|e| format!("Source {}: {e}", i + 1))?;
        sources.push(json!({
            "url": source.url, "interface": source.interface,
            "bindBlockSize": bind_block_size(&cap),
            "hasPartitions": desc.predicates().next().is_some(),
        }));
        capabilities.push(cap);
        descriptors.push(desc);
    }

    let selection = query.select(&descriptors);
    let tree = plan_bgp(
        &query.bgp,
        &selection,
        &descriptors,
        &PlanOptions::default(),
    )
    .ok_or("The planner returned no join plan")?;
    if !tree.total_cost.is_finite() {
        return Err("The source statistics overflow the estimated plan cost".into());
    }
    let mut estimates = Vec::with_capacity(selection.len());
    let rows: Vec<_> = selection
        .iter()
        .zip(patterns)
        .map(|(ps, text)| {
            let predicate = query.bgp.patterns[ps.pattern].predicate_iri();
            let mut known = true;
            let kept: Vec<_> = ps
                .candidates
                .iter()
                .map(|c| {
                    // The planner floors absent counts to one. A reported one is real data.
                    let desc = &descriptors[c.source];
                    let count = predicate
                        .and_then(|p| desc.predicate(p))
                        .map_or(desc.total_triples, |part| part.triples);
                    known &= count > 0;
                    json!({
                        "source": c.source, "estimatedRows": (count > 0).then_some(c.estimated_cardinality),
                    })
                })
                .collect();
            estimates.push(known.then(|| ps.total_cardinality()));
            let pruned: Vec<_> = (0..sources.len())
                .filter(|s| ps.candidates.iter().all(|c| c.source != *s))
                .collect();
            json!({"text": text, "kept": kept, "pruned": pruned})
        })
        .collect();
    let (root, known) = join(&tree.root, &estimates)?;
    let filters: Vec<_> = query.filters.iter().map(|f| &f.expr).collect();
    let requests: Vec<_> = query
        .requests(&selection, &capabilities)?
        .into_iter()
        .map(|r| {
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
        })
        .collect();
    Ok(json!({
        "sources": sources, "selection": rows, "filters": filters, "requests": requests,
        "plan": {"root": root, "joinOrder": tree.join_order(), "estimatedCost": known.then_some(tree.total_cost)},
    })
    .to_string())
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

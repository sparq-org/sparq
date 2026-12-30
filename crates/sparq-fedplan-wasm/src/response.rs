//! Rendering of the planner's decisions as JSON.

use serde::Serialize;
use sparq_fedplan::{JoinAlgo, JoinNode, JoinTree, PatternSources};

#[derive(Serialize)]
struct Response {
    selection: Vec<Selection>,
    plan: Plan,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Selection {
    pattern: usize,
    retained: Vec<Candidate>,
    /// Sources whose descriptor proves they hold no match for the pattern.
    pruned: Vec<usize>,
    total: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    source: usize,
    estimated_cardinality: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
    join_order: Vec<usize>,
    /// The joins of the left-deep tree, innermost first.
    steps: Vec<Step>,
    total_cost: f64,
    root_cardinality: f64,
}

#[derive(Serialize)]
struct Step {
    right: usize,
    algo: &'static str,
    cardinality: f64,
    cost: f64,
}

pub(crate) fn render(
    selection: &[PatternSources],
    plan: &JoinTree,
    sources: usize,
) -> Result<String, String> {
    let selection: Vec<Selection> = selection
        .iter()
        .map(|p| Selection {
            pattern: p.pattern,
            retained: p
                .candidates
                .iter()
                .map(|c| Candidate {
                    source: c.source,
                    estimated_cardinality: c.estimated_cardinality,
                })
                .collect(),
            pruned: (0..sources)
                .filter(|s| p.candidates.iter().all(|c| c.source != *s))
                .collect(),
            // An empty floating-point sum would display as -0 rows.
            total: if p.candidates.is_empty() {
                0.0
            } else {
                p.total_cardinality()
            },
        })
        .collect();
    let mut steps = Vec::new();
    collect_steps(&plan.root, &mut steps);

    // Every estimate feeds the total cost or a step's cardinality. serde_json would write an
    // overflowed one as `null`, so report it instead.
    let finite = plan.total_cost.is_finite()
        && plan.root.cardinality().is_finite()
        && steps.iter().all(|s| s.cardinality.is_finite());
    if !finite {
        return Err("the declared statistics are too large: an estimate overflowed".into());
    }

    serde_json::to_string(&Response {
        selection,
        plan: Plan {
            join_order: plan.join_order(),
            steps,
            total_cost: plan.total_cost,
            root_cardinality: plan.root.cardinality(),
        },
    })
    .map_err(|e| e.to_string())
}

fn collect_steps(node: &JoinNode, out: &mut Vec<Step>) {
    if let JoinNode::Join {
        left,
        right,
        algo,
        cardinality,
        cost,
    } = node
    {
        collect_steps(left, out);
        out.push(Step {
            right: *right,
            algo: match algo {
                JoinAlgo::Bind => "Bind",
                JoinAlgo::Hash => "Hash",
                JoinAlgo::Streaming => "Streaming",
            },
            cardinality: *cardinality,
            cost: *cost,
        });
    }
}

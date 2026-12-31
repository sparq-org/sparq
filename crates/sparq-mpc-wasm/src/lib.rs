//! One function that answers a SPARQL query over the graphs of several holders with the
//! three-party engine of `sparq-mpc`, for the workbench.
//!
//! All programs of the run are in this one module, on one thread. It shows the protocol and
//! protects nothing.
#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashSet};

use oxrdf::{BlankNode, GraphName, NamedOrBlankNode, Quad, Term};
use oxttl::{NQuadsParser, NQuadsSerializer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sparq_core::Graph;
use sparq_engine::{
    query_prepared_with_budget, EbvSemantics, PreparedQuery, QueryBudget, QueryResult,
};
use sparq_mpc::three_party::sparql::{Limits, SumQuery};
use sparq_mpc::three_party::{run_in_turns, HolderRows, Layout};
use sparq_mpc::MpcError;
use wasm_bindgen::prelude::*;

const MAX_REQUEST_BYTES: usize = 8 << 20;
const MAX_HOLDERS: usize = 16;
/// Rows of one table at one holder. Each party runs once per round, so large tables take long.
const MAX_ROWS: usize = 4096;
/// How many words of an input the result shows.
const SHOWN_WORDS: usize = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    query: String,
    /// The N-Quads of each holder. The default graph is not used.
    holders: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    /// The solutions in the SPARQL 1.1 Query Results JSON Format.
    answer: Value,
    /// Whether an ordinary query over all graphs in one place gives the same solutions.
    same_as_plain: bool,
    /// What everybody knows before the run.
    limits: PublicLimits,
    holders: Vec<HolderCost>,
    parties: Vec<PartyCost>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicLimits {
    fact_rows: Vec<usize>,
    register_rows: Vec<Vec<usize>>,
    /// `None` for a count.
    max_value: Option<u64>,
    /// As N-Triples.
    groups: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HolderCost {
    fact_rows: usize,
    register_rows: Vec<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PartyCost {
    rounds: u64,
    sent_bytes: u64,
    input_bytes: u64,
    milliseconds: f64,
    /// The first words of the tables that each holder sent to this party, in hexadecimal.
    seen: Vec<Vec<String>>,
}

/// Answers a query without bringing the graphs of the holders together.
///
/// `request` is JSON: `{"query": "SELECT …", "holders": ["<N-Quads>", …]}`. The result is JSON too.
/// It is an error if the engine does not support the query or the data.
#[wasm_bindgen(js_name = answerInTurns)]
pub fn answer_in_turns(request: &str) -> Result<String, String> {
    if request.len() > MAX_REQUEST_BYTES {
        return Err(format!("the request exceeds {MAX_REQUEST_BYTES} bytes"));
    }
    let request: Request =
        serde_json::from_str(request).map_err(|e| format!("the request is not valid: {e}"))?;
    let response = answer(&request)?;
    serde_json::to_string(&response).map_err(|e| e.to_string())
}

fn plain_message(error: MpcError) -> String {
    match error {
        MpcError::Protocol(message) => message,
        other => other.to_string(),
    }
}

fn answer(request: &Request) -> Result<Response, String> {
    if request.holders.is_empty() || request.holders.len() > MAX_HOLDERS {
        return Err(format!("a run has 1 to {MAX_HOLDERS} holders"));
    }
    let query = SumQuery::parse(&request.query).map_err(plain_message)?;
    let quads = read_holders(&request.holders)?;
    let graphs = quads
        .iter()
        .map(load)
        .collect::<Result<Vec<_>, _>>()?;
    let (limits, rows) = fit_limits(&query, &graphs)?;
    let mut run = [0; 32];
    getrandom_latest::fill(&mut run).map_err(|e| format!("no randomness: {e}"))?;
    let plan = query.plan(&limits, run).map_err(plain_message)?;
    let turns = run_in_turns(&plan, &rows).map_err(plain_message)?;
    let solutions = query
        .solutions(&plan, &turns.outcomes[0].answer, &limits)
        .map_err(plain_message)?;
    let plain = evaluate(&merged(&quads)?, &PreparedQuery::parse(&request.query)?)?;
    let parties = turns.outcomes.iter().enumerate().map(|(p, outcome)| {
        let sum = |of: fn(&sparq_mpc::three_party::Traffic) -> u64| {
            outcome.phases.iter().map(|phase| of(&phase.traffic)).sum()
        };
        PartyCost {
            rounds: sum(|t| t.rounds),
            sent_bytes: sum(|t| t.sent_bytes),
            input_bytes: sum(|t| t.input_bytes),
            milliseconds: outcome
                .phases
                .iter()
                .map(|phase| phase.time.as_secs_f64() * 1000.0)
                .sum(),
            seen: turns
                .inputs
                .iter()
                .map(|input| {
                    // The first message has the plan digest and seeds.
                    let words = input[p].iter().skip(1).flatten();
                    words
                        .take(SHOWN_WORDS)
                        .map(|word| format!("{word:016x}"))
                        .collect()
                })
                .collect(),
        }
    });
    Ok(Response {
        same_as_plain: sorted(&solutions) == sorted(&plain),
        answer: results_json(&solutions),
        holders: rows
            .iter()
            .map(|rows| HolderCost {
                fact_rows: rows.fact.len(),
                register_rows: rows.registers.iter().map(Vec::len).collect(),
            })
            .collect(),
        parties: parties.collect(),
        limits: PublicLimits {
            fact_rows: limits.fact_rows,
            register_rows: limits.register_rows,
            max_value: (!query.counts()).then_some(limits.max_value),
            groups: limits.groups.iter().map(ToString::to_string).collect(),
        },
    })
}

/// The named graphs of each holder. Equal labels at two holders are different blank nodes.
fn read_holders(holders: &[String]) -> Result<Vec<Vec<Quad>>, String> {
    let mut names = HashSet::new();
    holders
        .iter()
        .enumerate()
        .map(|(h, nquads)| {
            let mut own = HashSet::new();
            let mut quads = vec![];
            for quad in NQuadsParser::new().for_slice(nquads) {
                let quad = quad.map_err(|e| format!("the data of holder {h} is not valid: {e}"))?;
                if quad.graph_name != GraphName::DefaultGraph {
                    own.insert(quad.graph_name.clone());
                    quads.push(rename(quad, h));
                }
            }
            for name in own {
                if name.is_named_node() && !names.insert(name.clone()) {
                    return Err(format!("two holders have the graph {name}"));
                }
            }
            Ok(quads)
        })
        .collect()
}

fn rename(quad: Quad, h: usize) -> Quad {
    let node = |node: BlankNode| BlankNode::new_unchecked(format!("h{h}x{}", node.as_str()));
    let subject = |subject: NamedOrBlankNode| match subject {
        NamedOrBlankNode::BlankNode(b) => node(b).into(),
        iri => iri,
    };
    fn object(
        term: Term,
        node: &impl Fn(BlankNode) -> BlankNode,
        subject: &impl Fn(NamedOrBlankNode) -> NamedOrBlankNode,
    ) -> Term {
        match term {
            Term::BlankNode(b) => node(b).into(),
            Term::Triple(mut t) => {
                t.subject = subject(t.subject);
                t.object = object(t.object, node, subject);
                Term::Triple(t)
            }
            other => other,
        }
    }
    Quad {
        subject: subject(quad.subject),
        predicate: quad.predicate,
        object: object(quad.object, &node, &subject),
        graph_name: match quad.graph_name {
            GraphName::BlankNode(b) => node(b).into(),
            other => other,
        },
    }
}

fn load<'a>(quads: impl IntoIterator<Item = &'a Quad>) -> Result<Graph, String> {
    let mut writer = NQuadsSerializer::new().for_writer(vec![]);
    for quad in quads {
        writer.serialize_quad(quad).map_err(|e| e.to_string())?;
    }
    let text = String::from_utf8(writer.finish()).map_err(|e| e.to_string())?;
    Graph::load_dataset(&text, "nquads")
}

/// All graphs in one place, with their merge as the default graph.
fn merged(holders: &[Vec<Quad>]) -> Result<Graph, String> {
    let named = holders.concat();
    let merge: Vec<Quad> = named
        .iter()
        .map(|quad| Quad {
            graph_name: GraphName::DefaultGraph,
            ..quad.clone()
        })
        .collect();
    load(named.iter().chain(&merge))
}

fn evaluate(graph: &Graph, query: &PreparedQuery) -> Result<QueryResult, String> {
    // As the engine evaluates the tables of a holder.
    let budget = QueryBudget {
        ebv_semantics: Some(EbvSemantics::Draft20260912),
        canonical_answers: true,
        ..QueryBudget::default()
    };
    query_prepared_with_budget(graph, query, &budget)
}

/// Public limits that fit these graphs, and the rows of each holder.
///
/// In a real run the holders agree on limits before anybody looks at the data. Here nobody has done
/// that, so the numbers are rounded up to look like such a choice. They do depend on the data.
fn fit_limits(query: &SumQuery, graphs: &[Graph]) -> Result<(Limits, Vec<HolderRows>), String> {
    let mut tables: Vec<_> = (0..).map_while(|n| query.table(n)).collect();
    let fact = tables.pop().ok_or("the query has no tables")?;
    let mut groups = BTreeSet::new();
    let mut largest = 0;
    let prepared = PreparedQuery::from(fact.query);
    let column = |table: &QueryResult, name: &Option<String>| {
        let name = name.as_ref()?;
        table.vars.iter().position(|v| v.as_str() == name)
    };
    for graph in graphs {
        let table = evaluate(graph, &prepared)?;
        if let Some(at) = column(&table, &fact.group) {
            for row in &table.rows {
                let term = row[at].as_ref();
                groups.insert(term.ok_or("a row has no group")?.to_string());
            }
        }
        if let Some(at) = column(&table, &fact.value) {
            let values = table.rows.iter().filter_map(|row| match &row[at] {
                Some(Term::Literal(value)) => value.value().parse::<u64>().ok(),
                _ => None,
            });
            largest = values.fold(largest, u64::max);
        }
    }
    let mut limits = Limits {
        fact_rows: vec![],
        register_rows: vec![],
        max_value: round_number(largest),
        groups: groups
            .iter()
            .map(|term| {
                term.parse()
                    .map_err(|_| format!("an unusable group: {term}"))
            })
            .collect::<Result<_, _>>()?,
        layout: Layout::Cheapest,
    };
    let holders = graphs
        .iter()
        .map(|graph| query.rows(graph, &limits).map_err(plain_message))
        .collect::<Result<Vec<_>, _>>()?;
    let rounded = |rows: Vec<usize>| -> Result<Vec<usize>, String> {
        let rounded = rows.into_iter().map(|rows| match rows {
            0 => Ok(0),
            1..=MAX_ROWS => Ok(rows.next_power_of_two().max(8)),
            _ => Err(format!(
                "a holder has more than {MAX_ROWS} rows for one table"
            )),
        });
        rounded.collect()
    };
    limits.fact_rows = rounded(holders.iter().map(|rows| rows.fact.len()).collect())?;
    limits.register_rows = (0..tables.len())
        .map(|n| rounded(holders.iter().map(|rows| rows.registers[n].len()).collect()))
        .collect::<Result<_, _>>()?;
    Ok((limits, holders))
}

/// The first of 1, 10, 100, … that is at least `n`.
fn round_number(n: u64) -> u64 {
    let mut round: u64 = 1;
    while round < n {
        round = match round.checked_mul(10) {
            Some(next) => next,
            None => return n,
        };
    }
    round
}

fn sorted(table: &QueryResult) -> Vec<Vec<Option<String>>> {
    // The two results may have their columns in another order.
    let mut order: Vec<usize> = (0..table.vars.len()).collect();
    order.sort_by_key(|&at| table.vars[at].as_str());
    let mut rows: Vec<Vec<Option<String>>> = table
        .rows
        .iter()
        .map(|row| {
            order
                .iter()
                .map(|&at| row[at].as_ref().map(ToString::to_string))
                .collect()
        })
        .collect();
    rows.sort();
    rows
}

fn results_json(table: &QueryResult) -> Value {
    let vars: Vec<&str> = table.vars.iter().map(|v| v.as_str()).collect();
    let bindings = table.rows.iter().map(|row| {
        let bound = vars.iter().zip(row);
        let bound =
            bound.filter_map(|(name, term)| Some(((*name).to_owned(), term_json(term.as_ref()?))));
        Value::Object(bound.collect::<Map<_, _>>())
    });
    json!({ "head": { "vars": vars }, "results": { "bindings": bindings.collect::<Vec<_>>() } })
}

/// A group or a total. Neither is ever a blank node or a triple.
fn term_json(term: &Term) -> Value {
    match term {
        Term::Literal(literal) => match literal.language() {
            Some(language) => {
                json!({ "type": "literal", "value": literal.value(), "xml:lang": language })
            }
            None => json!({
                "type": "literal", "value": literal.value(), "datatype": literal.datatype().as_str()
            }),
        },
        Term::NamedNode(iri) => json!({ "type": "uri", "value": iri.as_str() }),
        other => json!({ "type": "uri", "value": other.to_string() }),
    }
}

#[cfg(test)]
mod tests;

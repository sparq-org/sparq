//! What a holder of a [`sparq_mpc::three_party`] run has to prove about its input.
//!
//! [`statement`] gives the public part of the proof from the query, the limits and the plan of a run.
//! The proof shows that the holder's commitments open to the rows that its signed credentials give, see
//! [`sparq_mpc_input`]. The host crate of `zk/sparql-evaluator` proves and verifies it.

use oxrdf::NamedNode;
use spargebra::algebra::{Expression, GraphPattern, PropertyPathExpression};
use spargebra::term::{NamedNodePattern, TermPattern};
use spargebra::{Query, SparqlParser};
use sparq_mpc::three_party::sparql::{self, Limits, SumQuery};
use sparq_mpc::three_party::{Layout, Opening as EngineOpening, Output, Plan, Weight};
use sparq_mpc_input::{Opening, Own, Rejected, Shape, Statement, Table, check_sizes};
use sparq_proved_evaluator_model::{
    DatasetAuthority, ProofContract, authenticated_rdf as auth, v3,
};

/// The graph that the credential relation adds to name the issuers.
const ISSUERS: &str = "https://w3id.org/sparq/vcq#verifiedIssuers";
/// How the parser starts the label of a node between two steps of a property path.
const PATH_MARK: &str = "#sparq-path#";
const ABSENT: Rejected = Rejected("the input proof does not cover absent weights");

/// Converts one private opening from [`sparq_mpc::three_party::share_rows_with_openings`].
/// For the fact table, keep just the bins of join zero in the engine's key order.
///
/// # Errors
/// Rejects openings outside the single-join format and sizes that do not fit the guest.
pub fn opening(engine: EngineOpening) -> Result<Opening, Rejected> {
    convert_opening(engine, false)
}

/// Opt-in, unaudited host conversion with space for all fact bins reserved up front.
///
/// Use in place of [`opening`] when building a witness. Every validated entry
/// contributes exactly one bin. Only the vector capacity changes, which is
/// private to the host and never serialized. The guest and statement are unchanged.
///
/// # Errors
/// Applies the same table, ordering and size checks as [`opening`].
pub fn opening_presized(engine: EngineOpening) -> Result<Opening, Rejected> {
    convert_opening(engine, true)
}

fn convert_opening(engine: EngineOpening, presize: bool) -> Result<Opening, Rejected> {
    let placement = match (engine.table, engine.placement.as_slice()) {
        (0, []) => vec![],
        (1, [entries]) if entries.windows(2).all(|w| w[0].0 < w[1].0) => {
            let bins = entries.iter().map(|&(_, bin)| small(bin));
            if presize {
                let mut placement = Vec::with_capacity(entries.len());
                for bin in bins {
                    placement.push(bin?);
                }
                placement
            } else {
                bins.collect::<Result<_, _>>()?
            }
        }
        _ => return Err(Rejected("invalid table opening")),
    };
    Ok(Opening {
        salts: engine.salts,
        parts: engine.parts,
        placement,
    })
}

/// What `holder` has to prove about its commitments, with the query for all its tables.
///
/// The holder and the verifier both call this with the same query, limits and plan, and get the same
/// statement. A holder should call it before the run. For grouped queries set
/// [`Limits::layout`] to [`Layout::Columns`] before building the plan.
///
/// # Errors
/// Rejects a holder without a part of any table, and a query or limits that this proof does not cover.
pub fn statement(
    query: &SumQuery,
    limits: &Limits,
    plan: &Plan,
    holder: usize,
) -> Result<Statement, Rejected> {
    if plan.query().distinct {
        return Err(Rejected("the input proof does not cover distinct facts"));
    }
    if plan
        .query()
        .joins
        .iter()
        .any(|join| join.weight == Weight::Absent)
    {
        return Err(ABSENT);
    }
    if query.has_outer_filter() {
        return Err(Rejected("the input proof does not cover top-level FILTER"));
    }
    let expected = query
        .plan(limits, *plan.run())
        .map_err(|_| Rejected("the limits do not fit the query"))?;
    if expected != *plan {
        return Err(Rejected("the plan is not the plan of this query"));
    }
    if holder >= plan.holders() {
        return Err(Rejected("the plan does not have this holder"));
    }
    if plan.query().joins.len() != 1 {
        return Err(Rejected("only a query with one join is covered"));
    }
    // The public query exposes the request, but hides the result of automatic selection.
    if plan.query().groups > 1 && plan.query().layout != Layout::Columns {
        return Err(Rejected(
            "set Limits::layout to Layout::Columns for grouped queries",
        ));
    }
    let texts: Vec<String> = (0..)
        .map_while(|n| query.table(n))
        .map(|t| t.query.to_string())
        .collect();
    let unused = |name: &String| !texts.iter().any(|text| text.contains(name.as_str()));
    let number_of_table = (0..).map(|n| format!("sparqTable{n}")).find(unused);
    let mut variables = vec![number_of_table.expect("a query has finitely many names")];
    let mut branches: Vec<String> = vec![];
    let mut base = String::new();
    let mut tables = vec![];
    for number in 0..=plan.query().joins.len() {
        let table = query
            .table(number)
            .ok_or(Rejected("the query has fewer tables than its plan"))?;
        let used = table
            .keys
            .iter()
            .flatten()
            .chain(&table.group)
            .chain(&table.value);
        for variable in used {
            if !variables.contains(variable) {
                variables.push(variable.clone());
            }
        }
        let Some(shape) = shape(query, limits, plan, (holder, number), &table, &variables)? else {
            continue;
        };
        // `IRI()` needs the base, and only the whole query can have one.
        if let Some(iri) = table.query.base_iri() {
            base = format!("BASE <{iri}> ");
        }
        let query = without_issuers(table.query)?;
        branches.push(format!(
            "{{ {{ {query} }} BIND({number} AS ?{}) }}",
            variables[0]
        ));
        tables.push(Table {
            number: small(number)?,
            shape,
        });
    }
    if tables.is_empty() {
        return Err(Rejected("the holder has no part of any table"));
    }
    check_sizes(&tables)?;
    let query = format!(
        "{base}SELECT ?{} WHERE {{ {} }}",
        variables.join(" ?"),
        branches.join(" UNION ")
    );
    let query = with_numbered_blank_nodes(&query);
    let uncovered = |_| Rejected("the evaluator in the proof does not cover the query");
    auth::check_dataset_query(&query).map_err(uncovered)?;
    v3::admit(&v3::Request {
        version: v3::VERSION,
        contract: ProofContract::ExactDataset,
        dialect: v3::Dialect::SparqSparql11GraphResultsV3,
        query: query.clone(),
        authority: DatasetAuthority::HolderDeclared,
        policy: v3::Policy::default(),
        nonce: [1; 32],
    })
    .map_err(uncovered)?;
    Ok(Statement {
        plan: plan.digest(),
        run: *plan.run(),
        holder: small(holder)?,
        query,
        tables,
    })
}

/// The text of a table's query without its base. The GRAPH block leaves out the graph that names the
/// issuers.
///
/// The proof reads the text again, so a query that printing and parsing would change is refused.
fn without_issuers(mut query: Query) -> Result<String, Rejected> {
    let unknown = Rejected("the query of a table is not a SELECT query over one GRAPH block");
    let Query::Select {
        pattern, base_iri, ..
    } = &mut query
    else {
        return Err(unknown);
    };
    *base_iri = None;
    let project = match pattern {
        GraphPattern::Distinct { inner } => &mut **inner,
        other => other,
    };
    let GraphPattern::Project { inner, .. } = project else {
        return Err(unknown);
    };
    let GraphPattern::Graph {
        name: NamedNodePattern::Variable(graph),
        ..
    } = &**inner
    else {
        return Err(unknown);
    };
    if has_nullable_step(inner) {
        return Err(Rejected(
            "a path with an optional step in a sequence is not covered",
        ));
    }
    let graph = Expression::Variable(graph.clone());
    let issuers = Expression::NamedNode(NamedNode::new_unchecked(ISSUERS));
    let expr = Expression::Not(Box::new(Expression::Equal(
        Box::new(graph),
        Box::new(issuers),
    )));
    let block = std::mem::replace(&mut **inner, GraphPattern::Bgp { patterns: vec![] });
    **inner = GraphPattern::Filter {
        expr,
        inner: Box::new(block),
    };
    // The parser marks the nodes inside a property path, and the printer drops the mark. The label
    // without it occurs nowhere else in the query.
    let unmarked = |query: &Query| format!("{query:?}").replace(PATH_MARK, "");
    let text = query.to_string();
    match SparqlParser::new().parse_query(&text) {
        Ok(read) if unmarked(&read) == unmarked(&query) => Ok(text),
        _ => Err(Rejected(
            "the text of the query has another meaning than the query",
        )),
    }
}

/// Whether a sequence has a step that can match without a triple, as in `<urn:a>/<urn:b>*`.
///
/// The evaluator's admission refuses these by the mark on the node between the steps. The printed text
/// has no marks, so this has to look at the parsed query. Paths in `EXISTS` are refused in any case.
fn has_nullable_step(pattern: &GraphPattern) -> bool {
    use GraphPattern as G;
    let inside = |term: &TermPattern| matches!(term, TermPattern::BlankNode(node) if node.as_str().starts_with(PATH_MARK));
    match pattern {
        G::Path {
            subject,
            path,
            object,
        } => (inside(subject) || inside(object)) && is_nullable(path),
        G::Bgp { .. } | G::Values { .. } => false,
        G::Join { left, right }
        | G::LeftJoin { left, right, .. }
        | G::Lateral { left, right }
        | G::Union { left, right }
        | G::Minus { left, right } => has_nullable_step(left) || has_nullable_step(right),
        G::Filter { inner, .. }
        | G::Graph { inner, .. }
        | G::Extend { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. }
        | G::Group { inner, .. }
        | G::Service { inner, .. } => has_nullable_step(inner),
    }
}

fn is_nullable(path: &PropertyPathExpression) -> bool {
    use PropertyPathExpression as P;
    match path {
        P::NamedNode(_) | P::NegatedPropertySet(_) => false,
        P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
        P::Reverse(inner) | P::OneOrMore(inner) => is_nullable(inner),
        P::Sequence(left, right) => is_nullable(left) && is_nullable(right),
        P::Alternative(left, right) => is_nullable(left) || is_nullable(right),
    }
}

/// Numbers the blank nodes in the order in which they occur. The parser takes labels from a counter
/// of the whole process, so that two programs would get different texts.
fn with_numbered_blank_nodes(query: &str) -> String {
    let mut labels: Vec<&str> = vec![];
    let mut out = String::new();
    let mut rest = query;
    while let Some(first) = rest.chars().next() {
        let length = match first {
            '"' => {
                let mut escaped = false;
                let end = rest[1..].find(|c| {
                    let ends = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    ends
                });
                end.map_or(rest.len(), |end| end + 2)
            }
            // An IRI has no spaces, and the operator `<` has one after it.
            '<' => rest.find(['>', ' ']).map_or(rest.len(), |end| end + 1),
            '_' if rest.starts_with("_:") => {
                let end = rest
                    .find([' ', ')', '}', ',', ';', '>'])
                    .unwrap_or(rest.len());
                let label = &rest[..end];
                let number = labels.iter().position(|&l| l == label).unwrap_or_else(|| {
                    labels.push(label);
                    labels.len() - 1
                });
                out += &format!("_:b{number}");
                rest = &rest[end..];
                continue;
            }
            other => other.len_utf8(),
        };
        out += &rest[..length];
        rest = &rest[length..];
    }
    out
}

/// The shape of one table, or `None` if the holder has no part of it.
fn shape(
    query: &SumQuery,
    limits: &Limits,
    plan: &Plan,
    (holder, number): (usize, usize),
    table: &sparql::Table,
    variables: &[String],
) -> Result<Option<Shape>, Rejected> {
    let column = |name: &String| {
        let at = variables.iter().position(|v| v == name);
        small(at.expect("every variable of the table is in the list"))
    };
    let key: Vec<u32> = table.keys[0].iter().map(column).collect::<Result<_, _>>()?;
    let inner = plan.query();
    let [sizes] = plan.sizes() else {
        return Err(Rejected("only a query with one join is covered"));
    };
    if let Some(join) = inner.joins.get(number) {
        let max_rows = small(join.register_rows[holder])?;
        if max_rows == 0 {
            return Ok(None);
        }
        let max_amount = match join.weight {
            Weight::Absent => return Err(ABSENT),
            Weight::Once => None,
            Weight::Pairs { max_amount } => Some(max_amount),
        };
        if !plan.shares_register(number, holder) {
            return Ok(Some(Shape::OwnRegister {
                max_rows,
                max_amount,
                key,
            }));
        }
        let &(_, step) = sizes
            .steps
            .iter()
            .find(|&&(h, _)| h == holder)
            .ok_or(Rejected("a shared register needs a step"))?;
        return Ok(Some(Shape::Register {
            buckets: small(sizes.bins / sizes.bucket)?,
            step: small(step)?,
            max_rows,
            max_amount,
            key,
        }));
    }
    let max_rows = inner.fact_rows[holder];
    if max_rows == 0 {
        return Ok(None);
    }
    let join = &inner.joins[0];
    let own = (join.register_rows[holder] > 0 && !plan.tested(0).contains(&(holder, holder)))
        .then_some(match join.weight {
            Weight::Absent => return Err(ABSENT),
            Weight::Once => Own::ZeroRows,
            Weight::Pairs { .. } => Own::Sums,
        });
    Ok(Some(Shape::Fact {
        bins: small(sizes.bins)?,
        bucket: small(sizes.bucket)?,
        max_rows: small(max_rows)?,
        max_value: inner.max_value,
        key,
        group: table.group.as_ref().map(column).transpose()?,
        groups: limits.groups.iter().map(ToString::to_string).collect(),
        plan_groups: small(inner.groups)?,
        value: table.value.as_ref().map(column).transpose()?,
        counts: query.counts(),
        shows_groups: inner.groups > 1 && inner.output == Output::Total,
        own,
    }))
}

fn small(n: usize) -> Result<u32, Rejected> {
    u32::try_from(n).map_err(|_| Rejected("a size is too large"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_mpc::three_party::JoinKey;

    #[test]
    fn opening_keeps_join_zero_in_key_order() {
        let convert = |table, placement| {
            opening(EngineOpening {
                table,
                placement,
                salts: [[1; 4]; 3],
                parts: [vec![2], vec![3], vec![4]],
            })
        };
        let mut keys = ["<urn:a>", "<urn:b>"].map(JoinKey::of_term);
        keys.sort();
        let [a, b] = keys;
        let fact = convert(1, vec![vec![(a, 7), (b, 2)]]).unwrap();
        assert_eq!(fact.placement, [7, 2]);
        assert_eq!(fact.salts, [[1; 4]; 3]);
        assert_eq!(fact.parts, [vec![2], vec![3], vec![4]]);
        assert!(convert(0, vec![]).unwrap().placement.is_empty());
        assert!(convert(1, vec![vec![]]).unwrap().placement.is_empty());
        assert!(convert(0, vec![vec![(a, 1)]]).is_err());
        assert!(convert(1, vec![]).is_err());
        assert!(convert(1, vec![vec![], vec![]]).is_err());
        assert!(convert(1, vec![vec![(b, 1), (a, 2)]]).is_err());
        assert!(convert(1, vec![vec![(a, 1), (a, 2)]]).is_err());
        if let Ok(bin) = usize::try_from(1u64 << 32) {
            assert!(convert(1, vec![vec![(a, bin)]]).is_err());
        }
    }
}

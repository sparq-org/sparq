//! From a SPARQL query to a run: which queries the engine can answer, what each holder computes
//! from its own graphs, and which solutions an opened answer stands for.
//!
//! The dataset has one named graph for each graph of each holder, and no other. A query is
//!
//! ```text
//! SELECT (SUM(?v) AS ?total) WHERE …              or with > >= < <= and a number
//! SELECT ?g (SUM(?v) AS ?total) WHERE … GROUP BY ?g
//! SELECT ?g WHERE … GROUP BY ?g HAVING (SUM(?v) > number)
//! ```
//!
//! `COUNT(*)` and `COUNT(?v)` can stand for `SUM(?v)`. The pattern joins two or more blocks:
//!
//! - `GRAPH ?m { … }`, where `?m` occurs nowhere else. One such block is the fact table. It binds
//!   the variables of the sum and of the group, and it shares variables with every other block. The
//!   other blocks are register tables and count every pair.
//! - `{ SELECT DISTINCT ?k WHERE { GRAPH ?m { … } } }`, where the fact table binds all of `?k`. It
//!   counts once.
//! - `{ SELECT DISTINCT ?k WHERE { one triple pattern } }`, the same on the merge of all graphs.
//!
//! A holder can evaluate each block alone: a solution of the first kind comes from one graph, so
//! from one holder. In the other two kinds, a solution that two holders find counts once.
//!
//! Filters take the effective boolean value of SPARQL 1.2 and read a date or dateTime without a time
//! zone as UTC, as the proof of a holder's input does. A `VERSION` other than "1.2" is refused.

use std::collections::{HashMap, HashSet};

use oxrdf::{Literal, Term, Variable};
use sha2::{Digest, Sha256};
use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression, Function, GraphPattern,
};
use spargebra::term::NamedNodePattern;
use spargebra::{Query as Sparql, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{
    query_prepared_with_budget, EbvSemantics, PreparedQuery, QueryBudget, QueryResult,
};

use super::{
    Answer, FactRow, HolderRows, Join, JoinKey, Layout, Output, Plan, Query, RegisterRow, Weight,
};
use crate::partial::MpcError;

const INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

/// A SPARQL query that the engine can answer.
#[derive(Debug, Clone)]
pub struct SumQuery {
    text: String,
    /// Binds the join keys, the group and the value.
    fact: Sparql,
    registers: Vec<Register>,
    group: Option<Variable>,
    /// `None` for `COUNT(*)`.
    value: Option<Variable>,
    counts: bool,
    output: Output,
    /// The answer is whether the total is *not* above the limit.
    negated: bool,
    /// The variables of the answer.
    projected: Vec<Variable>,
}

#[derive(Debug, Clone)]
struct Register {
    query: Sparql,
    weight: Weight,
    /// The variables it shares with the fact table.
    keys: Vec<Variable>,
}

/// The query of an input table, and what its variables are for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// The query that a holder evaluates on its own graphs. Its text can mean something else, because
    /// `Display` leaves out some brackets.
    pub query: Sparql,
    /// For the fact table the key of each join, for a register table its one key.
    pub keys: Vec<Vec<String>>,
    /// The group, if the query has groups.
    pub group: Option<String>,
    /// The number that is summed or counted. `None` for `COUNT(*)` and for a register table.
    pub value: Option<String>,
}

/// The public limits of the tables, which holders agree on without looking at their data.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Most solutions of the fact table for each holder. A 0 means that the holder has no part.
    pub fact_rows: Vec<usize>,
    /// The same for each register table.
    pub register_rows: Vec<Vec<usize>>,
    /// The largest number that is summed. Not used for a count.
    pub max_value: u64,
    /// The terms that the group variable can have. Empty for a query without groups.
    pub groups: Vec<Term>,
    /// Requested layout. Use [`Layout::Cheapest`] to choose by cost.
    pub layout: Layout,
}

fn refuse<T>(what: impl Into<String>) -> Result<T, MpcError> {
    Err(MpcError::Protocol(what.into()))
}

/// A part of the pattern that one holder can evaluate.
struct Block {
    pattern: GraphPattern,
    /// The variables that the rest of the query can see.
    variables: Vec<Variable>,
    distinct: bool,
}

impl SumQuery {
    /// Reads a query. Refuses one that the engine cannot answer.
    pub fn parse(text: &str) -> Result<SumQuery, MpcError> {
        let whole = SparqlParser::new()
            .parse_query(text)
            .map_err(|e| MpcError::Protocol(format!("the query is not valid: {e}")))?;
        let announced = PreparedQuery::parse(text)
            .map_err(|e| MpcError::Protocol(format!("the query is not valid: {e}")))?;
        if announced.versions().iter().any(|version| version != "1.2") {
            return refuse("the query announces another VERSION than SPARQL 1.2");
        }
        let Sparql::Select {
            dataset: None,
            pattern,
            ..
        } = whole.clone()
        else {
            return refuse("the query is not a SELECT query on the whole dataset");
        };
        let GraphPattern::Project {
            mut inner,
            variables: projected,
        } = pattern
        else {
            return refuse("the query has a solution modifier that the engine cannot apply");
        };
        // Below the projection: at most one `AS`, at most one `HAVING`, then the group.
        let mut assigned = None;
        if let GraphPattern::Extend {
            inner: below,
            variable,
            expression,
        } = *inner
        {
            assigned = Some((variable, expression));
            inner = below;
        }
        let mut having = None;
        if let GraphPattern::Filter { expr, inner: below } = *inner {
            having = Some(expr);
            inner = below;
        }
        let GraphPattern::Group {
            inner: body,
            variables: groups,
            aggregates,
        } = *inner
        else {
            return refuse("the query is not one sum or count, with at most one AS and one HAVING");
        };
        let [(total, aggregate)] = &aggregates[..] else {
            return refuse("the query needs exactly one sum or count");
        };
        let (value, counts) = summed(aggregate)?;
        if groups.len() > 1 {
            return refuse("the query groups by more than one variable");
        }
        let group = groups.into_iter().next();

        let expected: Vec<&Variable> = group
            .iter()
            .chain(assigned.iter().map(|(variable, _)| variable))
            .collect();
        if projected.len() != expected.len() || !expected.iter().all(|v| projected.contains(v)) {
            return refuse("the query has to return its group and its sum, and nothing else");
        }
        let (output, negated) = match (&assigned, &having, &group) {
            (Some((_, Expression::Variable(v))), None, _) if v == total => (Output::Total, false),
            (Some((_, comparison)), None, None) => compared(comparison, total)?,
            (None, Some(comparison), Some(_)) => match compared(comparison, total)? {
                (output, false) => (output, false),
                _ => return refuse("HAVING would show which groups have no rows"),
            },
            _ => {
                return refuse(
                    "the query compares or returns its sum in a way that is not supported",
                )
            }
        };

        let mut blocks = vec![];
        let mut graphs = HashSet::new();
        split(&body, &mut blocks, &mut graphs)?;
        if blocks
            .iter()
            .flat_map(|b| &b.variables)
            .any(|v| graphs.contains(v))
        {
            return refuse("a graph variable is used a second time");
        }
        let has = |block: &Block, v: &Variable| block.variables.contains(v);
        let is_fact = |at: usize| {
            let fact = &blocks[at];
            !fact.distinct
                && group.iter().chain(&value).all(|v| has(fact, v))
                && blocks.iter().enumerate().all(|(other, block)| {
                    other == at || block.variables.iter().any(|v| has(fact, v))
                })
        };
        let Some(fact) = (0..blocks.len()).find(|&at| is_fact(at)) else {
            return refuse(
                "no GRAPH block has the variables of the sum and the group and shares a variable \
                 with every other block",
            );
        };
        let fact = blocks.remove(fact);
        let mut seen = HashSet::new();
        let mut registers = vec![];
        for block in blocks {
            let (keys, other): (Vec<_>, Vec<_>) =
                block.variables.iter().cloned().partition(|v| has(&fact, v));
            if block.distinct && !other.is_empty() {
                return refuse("SELECT DISTINCT has a variable that is not a join key");
            }
            if !other.into_iter().all(|v| seen.insert(v)) {
                return refuse("two register tables share a variable that the fact table lacks");
            }
            registers.push(Register {
                query: select(&whole, &block.pattern, &keys, block.distinct),
                weight: if block.distinct {
                    Weight::Once
                } else {
                    Weight::Pairs { max_amount: 1 }
                },
                keys,
            });
        }
        if registers.is_empty() {
            return refuse("the query has no join");
        }
        // Each variable once, in the order of the block.
        let wanted = |v: &&Variable| {
            registers.iter().any(|r| r.keys.contains(v))
                || group.as_ref() == Some(*v)
                || value.as_ref() == Some(*v)
        };
        let columns: Vec<Variable> = fact.variables.iter().filter(wanted).cloned().collect();
        Ok(SumQuery {
            text: text.to_owned(),
            fact: select(&whole, &fact.pattern, &columns, false),
            registers,
            group,
            value,
            counts,
            output,
            negated,
            projected,
        })
    }

    /// One input table, numbered as in the commitments of a holder: the register table of each join,
    /// then the fact table.
    pub fn table(&self, number: usize) -> Option<Table> {
        let name = |v: &Variable| v.as_str().to_owned();
        let key = |r: &Register| r.keys.iter().map(name).collect();
        if let Some(register) = self.registers.get(number) {
            return Some(Table {
                query: register.query.clone(),
                keys: vec![key(register)],
                group: None,
                value: None,
            });
        }
        (number == self.registers.len()).then(|| Table {
            query: self.fact.clone(),
            keys: self.registers.iter().map(key).collect(),
            group: self.group.as_ref().map(name),
            value: self.value.as_ref().map(name),
        })
    }

    /// Whether the query counts rows and does not add up values.
    pub fn counts(&self) -> bool {
        self.counts
    }

    /// Hashes the query text as it is and the group terms in order. All holders
    /// must use the same bytes, including the same white space.
    pub fn source(&self, limits: &Limits) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"sparq-mpc/three-party-sparql/1\0");
        hash.update((self.text.len() as u64).to_le_bytes());
        hash.update(self.text.as_bytes());
        hash.update((limits.groups.len() as u64).to_le_bytes());
        for group in &limits.groups {
            let term = group.to_string();
            hash.update((term.len() as u64).to_le_bytes());
            hash.update(term.as_bytes());
        }
        hash.finalize().into()
    }

    /// The plan of a run, including [`Self::source`]. See [`Plan::new`] for the run identifier.
    pub fn plan(&self, limits: &Limits, run: [u8; 32]) -> Result<Plan, MpcError> {
        if limits.register_rows.len() != self.registers.len() {
            return refuse("the limits have another number of register tables than the query");
        }
        let groups = match (&self.group, limits.groups.len()) {
            (None, 0) => 1,
            // With one group, the plan could not say that the group has no solution. So there is a
            // second group that no row is in.
            (Some(_), n) if n > 0 => n.max(2),
            _ => {
                return refuse("a query with a group needs a list of groups, and no other has one")
            }
        };
        numbered(&limits.groups)?;
        let joins = self.registers.iter().zip(&limits.register_rows);
        let plan = Plan::new(
            Query {
                layout: limits.layout,
                fact_rows: limits.fact_rows.clone(),
                joins: joins
                    .map(|(register, rows)| Join {
                        register_rows: rows.clone(),
                        weight: register.weight,
                    })
                    .collect(),
                groups,
                max_value: if self.counts { 1 } else { limits.max_value },
                output: self.output,
            },
            run,
        )?;
        Ok(plan.with_source(self.source(limits)))
    }

    /// Evaluates the input tables on the named graphs of one holder. Triples in the default graph are
    /// not used, so load the data with [`Graph::load_dataset`]. Refuses data that the engine cannot
    /// use, such as a value that is not an `xsd:integer` or a join key that is a blank node.
    /// Fix these rows before learning the run identifier. [`super::share_rows`] checks
    /// their source and the limits of the plan.
    pub fn rows(&self, graph: &Graph, limits: &Limits) -> Result<HolderRows, MpcError> {
        let numbers = numbered(&limits.groups)?;
        let table = evaluate(graph, &self.fact)?;
        let keys: Vec<Vec<usize>> = self
            .registers
            .iter()
            .map(|r| columns(&table, &r.keys))
            .collect::<Result<_, _>>()?;
        let group = self.group.as_ref().map(|v| column(&table, v)).transpose()?;
        let value = self.value.as_ref().map(|v| column(&table, v)).transpose()?;
        let mut fact = Vec::with_capacity(table.rows.len());
        for row in &table.rows {
            let value = value.map(|at| row[at].as_ref());
            fact.push(FactRow {
                keys: keys
                    .iter()
                    .map(|at| key(row, at))
                    .collect::<Result<_, _>>()?,
                group: match group {
                    None => 0,
                    Some(at) => match row[at].as_ref().and_then(|term| numbers.get(term)) {
                        Some(&number) => number,
                        None => return refuse("a row has a group that is not in the list"),
                    },
                },
                value: match value {
                    None => 1,
                    Some(bound) if self.counts => u64::from(bound.is_some()),
                    Some(bound) => integer(bound)?,
                },
            });
        }
        let mut registers = vec![];
        for register in &self.registers {
            let table = evaluate(graph, &register.query)?;
            let at = columns(&table, &register.keys)?;
            let rows = table.rows.iter().map(|row| {
                Ok(RegisterRow {
                    key: key(row, &at)?,
                    amount: 1,
                })
            });
            registers.push(rows.collect::<Result<_, MpcError>>()?);
        }
        Ok(HolderRows {
            source: Some(self.source(limits)),
            fact,
            registers,
        })
    }

    /// The solutions of the query that an opened answer stands for.
    /// Refuses a plan without the source of this query and group list. `answer` does not say which
    /// plan it came from, so compare [`super::Outcome::plan`] with [`Plan::digest`] first.
    pub fn solutions(
        &self,
        plan: &Plan,
        answer: &Answer,
        limits: &Limits,
    ) -> Result<QueryResult, MpcError> {
        plan.check_source(Some(&self.source(limits)))?;
        let number = |n: u64| {
            Term::from(Literal::new_typed_literal(
                n.to_string(),
                oxrdf::vocab::xsd::INTEGER,
            ))
        };
        let row = |group: Option<&Term>, result: Option<Term>| -> Vec<Option<Term>> {
            let of = |v| {
                if self.group.as_ref() == Some(v) {
                    group.cloned()
                } else {
                    result.clone()
                }
            };
            self.projected.iter().map(of).collect()
        };
        let rows = match (answer, &self.group) {
            (Answer::Totals(totals), None) if totals.len() == 1 => {
                vec![row(None, totals[0].map(number))]
            }
            (Answer::Above(above), None) if above.len() == 1 => {
                vec![row(
                    None,
                    Some(Literal::from(above[0] != self.negated).into()),
                )]
            }
            (Answer::Totals(totals), Some(_)) if totals.len() == limits.groups.len().max(2) => {
                let groups = limits.groups.iter().zip(totals);
                groups
                    .filter_map(|(g, t)| t.map(|t| row(Some(g), Some(number(t)))))
                    .collect()
            }
            (Answer::Above(above), Some(_)) if above.len() == limits.groups.len().max(2) => {
                let groups = limits.groups.iter().zip(above);
                groups
                    .filter(|(_, &above)| above)
                    .map(|(g, _)| row(Some(g), None))
                    .collect()
            }
            _ => return refuse("the answer does not belong to this query"),
        };
        Ok(QueryResult {
            vars: self.projected.clone(),
            rows,
        })
    }
}

/// The number of each group.
fn numbered(groups: &[Term]) -> Result<HashMap<&Term, usize>, MpcError> {
    let mut numbers = HashMap::with_capacity(groups.len());
    for (number, term) in groups.iter().enumerate() {
        // Equal labels in the data of two holders are different blank nodes.
        if !matches!(term, Term::NamedNode(_) | Term::Literal(_)) {
            return refuse("a group is a blank node or a triple");
        }
        if numbers.insert(term, number).is_some() {
            return refuse("the list of groups has a term twice");
        }
    }
    Ok(numbers)
}

/// The variable that is summed or counted, and whether it is a count.
fn summed(aggregate: &AggregateExpression) -> Result<(Option<Variable>, bool), MpcError> {
    match aggregate {
        AggregateExpression::CountSolutions { distinct: false } => Ok((None, true)),
        AggregateExpression::FunctionCall {
            name: name @ (AggregateFunction::Sum | AggregateFunction::Count),
            expr: Expression::Variable(v),
            distinct: false,
        } => Ok((Some(v.clone()), *name == AggregateFunction::Count)),
        _ => refuse("the query aggregates something other than SUM(?v), COUNT(?v) or COUNT(*)"),
    }
}

/// Reads a comparison of the total with a number. Returns the threshold, and whether the comparison
/// holds when the total is not above it.
fn compared(comparison: &Expression, total: &Variable) -> Result<(Output, bool), MpcError> {
    let is_total = |e: &Expression| matches!(e, Expression::Variable(v) if v == total);
    // Whether `total` is on the larger side, and whether equality counts.
    let (left, right, larger, equal) = match comparison {
        Expression::Greater(l, r) => (l, r, true, false),
        Expression::GreaterOrEqual(l, r) => (l, r, true, true),
        Expression::Less(l, r) => (l, r, false, false),
        Expression::LessOrEqual(l, r) => (l, r, false, true),
        _ => return refuse("the sum is not compared with a number"),
    };
    let (other, larger) = match (is_total(left), is_total(right)) {
        (true, false) => (right, larger),
        (false, true) => (left, !larger),
        _ => return refuse("the sum is not compared with a number"),
    };
    let limit = match &**other {
        Expression::Literal(l) => integer(Some(&l.clone().into())),
        _ => refuse("the sum is not compared with a number"),
    }?;
    // `>= c` is `> c − 1`, and `< c` is its opposite.
    let limit = if larger == equal {
        match limit.checked_sub(1) {
            Some(limit) => limit,
            None => return refuse("the comparison is the same for every sum"),
        }
    } else {
        limit
    };
    Ok((Output::Above(limit), !larger))
}

fn split(
    pattern: &GraphPattern,
    blocks: &mut Vec<Block>,
    graphs: &mut HashSet<Variable>,
) -> Result<(), MpcError> {
    match pattern {
        GraphPattern::Join { left, right } => {
            split(left, blocks, graphs)?;
            split(right, blocks, graphs)
        }
        GraphPattern::Graph { .. } => {
            let variables = in_one_graph(pattern, graphs)?;
            blocks.push(Block { pattern: pattern.clone(), variables, distinct: false });
            Ok(())
        }
        GraphPattern::Distinct { inner } => {
            let GraphPattern::Project { inner, variables } = &**inner else {
                return refuse("a subquery has a solution modifier other than DISTINCT");
            };
            let (pattern, bound) = match &**inner {
                // A triple is in the merge of all graphs when it is in one of them.
                GraphPattern::Bgp { patterns } if patterns.len() == 1 => {
                    let name = NamedNodePattern::Variable(unused(inner));
                    (GraphPattern::Graph { name, inner: inner.clone() }, in_scope(inner))
                }
                GraphPattern::Graph { .. } => ((**inner).clone(), in_one_graph(inner, graphs)?),
                _ => {
                    return refuse(
                        "SELECT DISTINCT needs one GRAPH block or one triple pattern, because no \
                         holder sees the graphs of the others",
                    )
                }
            };
            if !variables.iter().all(|v| bound.contains(v)) {
                return refuse("SELECT DISTINCT returns a variable that its pattern does not bind");
            }
            blocks.push(Block { pattern, variables: variables.clone(), distinct: true });
            Ok(())
        }
        _ => refuse(
            "the pattern is not a join of GRAPH blocks and SELECT DISTINCT subqueries. A FILTER has \
             to be inside its GRAPH block",
        ),
    }
}

/// Checks a GRAPH block and returns the variables of its inner pattern.
fn in_one_graph(
    block: &GraphPattern,
    graphs: &mut HashSet<Variable>,
) -> Result<Vec<Variable>, MpcError> {
    let GraphPattern::Graph {
        name: NamedNodePattern::Variable(name),
        inner,
    } = block
    else {
        return refuse("GRAPH needs a variable, because the graphs have no public names");
    };
    local(inner)?;
    if mentions(inner, name) || !graphs.insert(name.clone()) {
        return refuse("a graph variable is used a second time");
    }
    Ok(in_scope(inner))
}

fn in_scope(pattern: &GraphPattern) -> Vec<Variable> {
    let mut out: Vec<Variable> = vec![];
    pattern.on_in_scope_variable(|v| {
        if !out.contains(v) {
            out.push(v.clone());
        }
    });
    out
}

/// A variable that does not occur in a pattern.
fn unused(pattern: &GraphPattern) -> Variable {
    (0..)
        .map(|n| Variable::new_unchecked(format!("graph{n}")))
        .find(|v| !mentions(pattern, v))
        .expect("a pattern has finitely many variables")
}

/// Whether a variable occurs anywhere in a pattern that [`local`] accepts.
fn mentions(pattern: &GraphPattern, variable: &Variable) -> bool {
    // Every variable is written with its question mark in the text of the pattern.
    let text = pattern.to_string();
    let name = variable.to_string();
    text.match_indices(&name).any(|(at, _)| {
        !text[at + name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
    })
}

/// Accepts patterns whose value depends on one graph only, and is the same at every evaluation.
fn local(pattern: &GraphPattern) -> Result<(), MpcError> {
    match pattern {
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Values { .. } => {
            Ok(())
        }
        GraphPattern::Join { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => {
            local(left)?;
            local(right)
        }
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            local(left)?;
            local(right)?;
            expression.as_ref().map_or(Ok(()), repeatable)
        }
        GraphPattern::Filter { expr, inner } => {
            local(inner)?;
            repeatable(expr)
        }
        GraphPattern::Extend {
            inner, expression, ..
        } => {
            local(inner)?;
            repeatable(expression)
        }
        _ => refuse("a GRAPH block has a pattern that is not supported, such as a subquery"),
    }
}

fn repeatable(expression: &Expression) -> Result<(), MpcError> {
    use Expression as E;
    match expression {
        E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => Ok(()),
        E::Exists(pattern) => local(pattern),
        E::Or(a, b)
        | E::And(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => {
            repeatable(a)?;
            repeatable(b)
        }
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => repeatable(a),
        E::If(a, b, c) => [a, b, c].into_iter().try_for_each(|e| repeatable(e)),
        E::In(a, list) => std::iter::once(&**a).chain(list).try_for_each(repeatable),
        E::Coalesce(list) => list.iter().try_for_each(repeatable),
        E::FunctionCall(
            Function::Rand | Function::Now | Function::Uuid | Function::StrUuid | Function::BNode,
            _,
        ) => refuse("the query calls a function that gives another value each time"),
        E::FunctionCall(Function::Custom(name), _)
            if !sparq_engine::is_builtin_cast(name.as_str()) =>
        {
            refuse("the query calls a function that SPARQL does not define")
        }
        E::FunctionCall(_, list) => list.iter().try_for_each(repeatable),
    }
}

/// A query like `whole` that returns the solutions of `pattern`.
fn select(
    whole: &Sparql,
    pattern: &GraphPattern,
    variables: &[Variable],
    distinct: bool,
) -> Sparql {
    let project = GraphPattern::Project {
        inner: Box::new(pattern.clone()),
        variables: variables.to_vec(),
    };
    let mut query = whole.clone();
    // The other fields stay. `IRI()` needs the base.
    if let Sparql::Select { pattern, .. } = &mut query {
        *pattern = if distinct {
            GraphPattern::Distinct {
                inner: Box::new(project),
            }
        } else {
            project
        };
    }
    query
}

fn evaluate(graph: &Graph, query: &Sparql) -> Result<QueryResult, MpcError> {
    let budget = QueryBudget {
        ebv_semantics: Some(EbvSemantics::Draft20260912),
        canonical_answers: true,
        ..QueryBudget::default()
    };
    query_prepared_with_budget(graph, &PreparedQuery::from(query.clone()), &budget)
        .map_err(|e| MpcError::Protocol(format!("a holder could not evaluate its table: {e}")))
}

fn column(table: &QueryResult, variable: &Variable) -> Result<usize, MpcError> {
    match table.vars.iter().position(|v| v == variable) {
        Some(at) => Ok(at),
        None => refuse("a table lacks a variable of the query"),
    }
}

fn columns(table: &QueryResult, variables: &[Variable]) -> Result<Vec<usize>, MpcError> {
    variables.iter().map(|v| column(table, v)).collect()
}

/// The join key of a row: the terms of its key variables in N-Triples, with a space between two.
fn key(row: &[Option<Term>], at: &[usize]) -> Result<JoinKey, MpcError> {
    let mut text = String::new();
    for &at in at {
        match &row[at] {
            Some(term @ (Term::NamedNode(_) | Term::Literal(_))) => {
                text += if text.is_empty() { "" } else { " " };
                text += &term.to_string();
            }
            Some(_) => return refuse("a join key is a blank node or a triple"),
            None => return refuse("a join key is not bound in every row"),
        }
    }
    Ok(JoinKey::of_term(&text))
}

/// The value of an `xsd:integer` that is not negative.
fn integer(term: Option<&Term>) -> Result<u64, MpcError> {
    let digits = match term {
        Some(Term::Literal(l)) if l.datatype().as_str() == INTEGER => l.value(),
        _ => return refuse("a value is not an xsd:integer"),
    };
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    match digits.parse() {
        // `parse` would accept a second sign.
        Ok(value) if !digits.starts_with('+') => Ok(value),
        _ => refuse("a value is not a whole number from 0 to 2^64 − 1"),
    }
}

#[cfg(test)]
mod tests;

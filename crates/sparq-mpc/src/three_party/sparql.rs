//! From a SPARQL query to a run: which queries the engine can answer, what each holder computes
//! from its own graphs, and which solutions an opened answer stands for.
//!
//! The engine accepts these projections and comparisons.
//!
//! ```text
//! SELECT (SUM(?v) AS ?total) WHERE …              or with > >= < <= and a number
//! SELECT ?g (SUM(?v) AS ?total) WHERE … GROUP BY ?g
//! SELECT ?g WHERE … GROUP BY ?g HAVING (SUM(?v) > number)
//! ```
//!
//! `COUNT(*)` and `COUNT(?v)` can stand for `SUM(?v)`. Each holder supplies
//! separate named graphs. A single triple on their merge can be evaluated
//! by looking for it in any one graph.
//!
//! The planner tries each `GRAPH ?m { … }` block as the fact table, then each
//! `{ SELECT DISTINCT … WHERE { … } }` block. The body of a DISTINCT block
//! is one GRAPH or one merged triple. Each graph variable occurs only once.
//! The first complete assignment wins. The fact binds the aggregate argument,
//! the group if present and a key for each register. A GRAPH register counts
//! pairs. A DISTINCT register projects just its keys and counts once.
//!
//! A DISTINCT fact uses all returned variables for identity, including unbound
//! positions. A blank node makes the identity differ from those of all other holders. A holder
//! stops on an unbound, blank or triple-valued join key. Several fact holders
//! can run a DISTINCT fact without another join.
//!
//! Top-level FILTERs split at `&&`. Each ordinary conjunct moves to one input
//! block exposing all its variables, preferring the fact. Only returned variables
//! are visible for DISTINCT. Evaluation-dependent and custom functions are refused.
//!
//! A separate `EXISTS` or `NOT EXISTS` conjunct tests presence or absence in one
//! GRAPH or one merged triple. Every variable it shares with a joined table
//! must also be in the fact table.
//! Inside that GRAPH use triples, paths, joins, unions and filters on variables
//! certainly bound by their input. Every branch must bind the shared variables.
//! A shared endpoint of a zero-length path between variables needs another
//! pattern requiring it to occur in the graph.
//!
//! `MINUS` on the left spine tests absence in a register block or a merged triple.
//! Its left side must include the fact and share at least one variable with the
//! right. All shared variables must be in the fact. A variable shared only with
//! later inputs is refused.
//!
//! Registers are numbered in text order, but those of EXISTS and NOT EXISTS come after
//! all others, because a FILTER applies to its whole group. [`SumQuery::table`] shows them.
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

use super::party::random_seed;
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
    /// All projected columns, including columns unused in any join.
    identity: Option<Vec<Variable>>,
    outer_filter: bool,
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
    /// For a register, its one key. For the fact table, one key per explicit
    /// register followed by the identity columns if the facts are distinct.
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
    /// One list per explicit register, in the order of [`SumQuery::table`].
    /// The identity register reuses the fact limits.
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

mod pattern;
use pattern::Pattern;

impl SumQuery {
    /// Reads a query. Refuses one that the engine cannot answer.
    pub fn parse(text: &str) -> Result<SumQuery, MpcError> {
        Self::read(text, false)
    }

    /// Experimental, externally unaudited extensions to [Self::parse].
    /// Accept outer DISTINCT, equality and inequality with integer zero on totals,
    /// and equality or inequality with Boolean literals on EXISTS and NOT EXISTS.
    /// Integer zero may have one optional sign and one or more zero digits
    /// (for example, `"-00"^^xsd:integer`). Boolean literals include `"1"^^xsd:boolean`
    /// and `"0"^^xsd:boolean`. Untyped strings are not accepted in these comparisons.
    /// The usual HAVING restriction and all input and join checks still apply.
    /// Use this entry point on every holder. The source binds the original text.
    pub fn parse_extended(text: &str) -> Result<SumQuery, MpcError> {
        Self::read(text, true)
    }

    fn read(text: &str, extended: bool) -> Result<SumQuery, MpcError> {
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
        // A global aggregate has one row. Each grouped projection below must
        // retain its group key, so DISTINCT cannot remove a solution.
        let pattern = match pattern {
            GraphPattern::Distinct { inner } if extended => *inner,
            other => other,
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
            (Some((_, comparison)), None, None) => compared(comparison, total, extended)?,
            (None, Some(comparison), Some(_)) => match compared(comparison, total, extended)? {
                (output, false) => (output, false),
                _ => return refuse("HAVING would show which groups have no rows"),
            },
            _ => {
                return refuse(
                    "the query compares or returns its sum in a way that is not supported",
                )
            }
        };

        let pattern = Pattern::read(&body, &projected, extended)?;
        let (at, fact, registers) = pattern.tables(&whole, group.iter().chain(&value))?;
        Ok(SumQuery {
            text: text.to_owned(),
            fact,
            identity: pattern.identity(at),
            outer_filter: matches!(*body, GraphPattern::Filter { .. }),
            registers,
            group,
            value,
            counts,
            output,
            negated,
            projected,
        })
    }

    /// The input queries: the registers in text order, with those of EXISTS and NOT EXISTS
    /// after all others, and then the fact table.
    /// With distinct facts the last key of the fact table also describes the
    /// identity register. It takes no separate input or row limits.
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
            keys: self
                .registers
                .iter()
                .map(key)
                .chain(
                    self.identity
                        .iter()
                        .map(|vars| vars.iter().map(name).collect()),
                )
                .collect(),
            group: self.group.as_ref().map(name),
            value: self.value.as_ref().map(name),
        })
    }

    /// Whether the pattern has a top-level FILTER, including EXISTS or NOT EXISTS.
    pub fn has_outer_filter(&self) -> bool {
        self.outer_filter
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
                distinct: self.identity.is_some(),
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
        let identity = self
            .identity
            .as_ref()
            .map(|vars| columns(&table, vars))
            .transpose()?;
        let own: String = random_seed()?.map(|w| format!("{w:016x}")).concat();
        let group = self.group.as_ref().map(|v| column(&table, v)).transpose()?;
        let value = self.value.as_ref().map(|v| column(&table, v)).transpose()?;
        let mut fact = Vec::with_capacity(table.rows.len());
        for row in &table.rows {
            let value = value.map(|at| row[at].as_ref());
            let mut row_keys = keys
                .iter()
                .map(|at| key(row, at))
                .collect::<Result<Vec<_>, _>>()?;
            if let Some(at) = &identity {
                row_keys.push(row_identity(row, at, &own));
            }
            fact.push(FactRow {
                keys: row_keys,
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

fn is_integer_zero(literal: &Literal) -> bool {
    if literal.datatype().as_str() != INTEGER {
        return false;
    }
    let value = literal.value();
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    !digits.is_empty() && digits.bytes().all(|b| b == b'0')
}

/// Reads a comparison of the total with a number. Returns the threshold, and whether the comparison
/// holds when the total is not above it.
fn compared(
    comparison: &Expression,
    total: &Variable,
    extended: bool,
) -> Result<(Output, bool), MpcError> {
    let is_total = |e: &Expression| matches!(e, Expression::Variable(v) if v == total);
    // The input contract admits only nonnegative integers. Equality with
    // zero complements the existing positive-total bit, without opening a sum.
    if extended {
        let (expr, negated) = match comparison {
            Expression::Not(e) => (&**e, true),
            other => (other, false),
        };
        if let Expression::Equal(a, b) = expr {
            for (arg, constant) in [(a, b), (b, a)] {
                if is_total(arg)
                    && matches!(&**constant, Expression::Literal(l) if is_integer_zero(l))
                {
                    return Ok((Output::Above(0), !negated));
                }
            }
        }
    }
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

/// The identity of a row: like a key, with `UNDEF` for a variable without a value. With a blank node,
/// even inside a triple term, no row of another holder is the same, so the text starts with `own`,
/// which is random.
fn row_identity(row: &[Option<Term>], at: &[usize], own: &str) -> JoinKey {
    fn blank(term: &Term) -> bool {
        match term {
            Term::BlankNode(_) => true,
            Term::Triple(t) => t.subject.is_blank_node() || blank(&t.object),
            _ => false,
        }
    }
    let terms = at.iter().map(|&i| match &row[i] {
        Some(term) => term.to_string(),
        None => "UNDEF".to_owned(),
    });
    let mut text = terms.collect::<Vec<_>>().join(" ");
    if at.iter().any(|&i| row[i].as_ref().is_some_and(blank)) {
        text = format!("{own} {text}");
    }
    JoinKey::of_term(&text)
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

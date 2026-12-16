//! Scalar lowering for FILTER, Extend, grouping keys and aggregate operands.
//! A VALUES domain is fixed before any credential is opened. Compile a pure
//! scalar once per possible public tuple, then select by RDF identity in Noir.
//! The selected tuple, its multiplicity and even its presence can stay private.
use super::{closed, Builder};
use crate::{
    plan::{Expr, NodeId, Operator, Parameter, ParameterId, Slot, TermOp, Var},
    plan_closed::{ClosedOperator as C, Predicate},
    Error,
};
use spargebra::{
    algebra::{
        AggregateExpression, AggregateFunction, Expression as E, Function as F, GraphPattern as G,
    },
    term::{GroundTerm, Variable},
};

pub(super) fn computed(e: &E) -> bool {
    matches!(
        e,
        E::If(..)
            | E::Coalesce(..)
            | E::SameTerm(..)
            | E::Bound(..)
            | E::FunctionCall(..)
            | E::Add(..)
            | E::Subtract(..)
            | E::Multiply(..)
            | E::Divide(..)
            | E::UnaryMinus(..)
            | E::UnaryPlus(..)
    )
}

fn pure(e: &E) -> bool {
    match e {
        E::Exists(_) => false,
        E::FunctionCall(f, args) => {
            let allowed = match f {
                F::Custom(iri) => matches!(
                    iri.as_str()
                        .strip_prefix("http://www.w3.org/2001/XMLSchema#"),
                    Some(
                        "integer"
                            | "decimal"
                            | "double"
                            | "float"
                            | "boolean"
                            | "string"
                            | "dateTime"
                    )
                ),
                F::Sha256 | F::Sha384 | F::Sha512 => matches!(&args[..], [E::Literal(_)]),
                F::Str
                | F::Lang
                | F::LangMatches
                | F::Datatype
                | F::Iri
                | F::Abs
                | F::Ceil
                | F::Floor
                | F::Round
                | F::Concat
                | F::SubStr
                | F::StrLen
                | F::Replace
                | F::UCase
                | F::LCase
                | F::EncodeForUri
                | F::Contains
                | F::StrStarts
                | F::StrEnds
                | F::StrBefore
                | F::StrAfter
                | F::Year
                | F::Month
                | F::Day
                | F::Hours
                | F::Minutes
                | F::Seconds
                | F::Timezone
                | F::Tz
                | F::StrLang
                | F::StrDt
                | F::IsIri
                | F::IsBlank
                | F::IsLiteral
                | F::IsNumeric
                | F::Regex => true,
                _ => false,
            };
            allowed && args.iter().all(pure)
        }
        E::Variable(_) | E::Bound(_) | E::NamedNode(_) | E::Literal(_) => true,
        E::Not(a) | E::UnaryMinus(a) | E::UnaryPlus(a) => pure(a),
        E::And(a, b)
        | E::Or(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => pure(a) && pure(b),
        E::If(a, b, c) => pure(a) && pure(b) && pure(c),
        E::Coalesce(args) => args.iter().all(pure),
        E::In(a, args) => pure(a) && args.iter().all(pure),
    }
}

fn public_graph() -> Result<sparq_core::Graph, Error> {
    sparq_core::Graph::load_str("", "ntriples").map_err(|e| Error::Invalid(e.to_string()))
}

type Domain = Vec<Vec<Option<ParameterId>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Consumer {
    Term,
    Boolean,
    Arithmetic,
}

impl Builder {
    pub(super) fn call(&mut self, op: TermOp, args: Vec<Expr>) -> Expr {
        self.plan.scalar_program = true;
        Expr::Call(op, args)
    }

    pub(super) fn compute(&mut self, input: NodeId, variable: Var, e: &E) -> Result<NodeId, Error> {
        let expr = self.scalar(e, input)?;
        self.plan.scalar_program = true;
        let mut vars = self.schema(input);
        vars.push(variable);
        vars.sort_unstable();
        if vars.len() > 16 || self.plan.parameters.len() > super::MAX_PARAMETERS {
            return Err(Error::Capacity("plan structure".into()));
        }
        // Combine independent columns before the canonical row permutation.
        if let Operator::Closed(C::Compute { bindings, .. }) =
            &mut self.plan.nodes[input as usize].operator
        {
            let mut independent = true;
            expr.visit_variables(&mut |v| independent &= bindings.iter().all(|(x, _)| *x != v));
            if independent {
                bindings.push((variable, expr));
                self.plan.nodes[input as usize].output.variables = vars;
                return Ok(input);
            }
        }
        self.push(
            Operator::Closed(C::Compute {
                input,
                bindings: vec![(variable, expr)],
            }),
            vars,
        )
    }

    pub(super) fn coalesce(
        &mut self,
        args: &[E],
        lower: impl Fn(&mut Self, &E) -> Result<Expr, Error>,
    ) -> Result<Expr, Error> {
        let (last, prefix) = args
            .split_last()
            .ok_or_else(|| Error::Unsupported("empty COALESCE".into()))?;
        let mut value = lower(self, last)?;
        for arg in prefix.iter().rev() {
            let first = lower(self, arg)?;
            value = self.call(TermOp::Coalesce, vec![first, value]);
        }
        Ok(value)
    }

    fn scalar(&mut self, e: &E, input: NodeId) -> Result<Expr, Error> {
        match e {
            E::If(c, yes, no) => {
                let c = self.filter_expression(c, input)?;
                let yes = self.scalar(yes, input)?;
                let no = self.scalar(no, input)?;
                Ok(self.call(TermOp::If, vec![c, yes, no]))
            }
            E::Coalesce(args) => self.coalesce(args, |builder, arg| builder.scalar(arg, input)),
            _ => self.scalar_expression(e, input, Consumer::Term),
        }
    }

    pub(super) fn filter_expression(&mut self, e: &E, input: NodeId) -> Result<Expr, Error> {
        self.scalar_expression(e, input, Consumer::Boolean)
    }

    fn scalar_expression(&mut self, e: &E, input: NodeId, usage: Consumer) -> Result<Expr, Error> {
        let Predicate::Expression(expr) = self.with_public_fallback(e, input, usage)? else {
            unreachable!("only arithmetic comparisons use the closed arithmetic evaluator")
        };
        Ok(expr)
    }

    pub(super) fn arithmetic_predicate(
        &mut self,
        e: &E,
        input: NodeId,
    ) -> Result<Predicate, Error> {
        self.with_public_fallback(e, input, Consumer::Arithmetic)
    }

    fn with_public_fallback(
        &mut self,
        e: &E,
        input: NodeId,
        usage: Consumer,
    ) -> Result<Predicate, Error> {
        let start = self.plan.parameters.len();
        let folded = self.plan.folded_terms.len();
        let direct = match usage {
            Consumer::Arithmetic => self.closed_arithmetic(e).map(Predicate::Arithmetic),
            _ => self.expression(e).map(Predicate::Expression),
        };
        if !pure(e) || (usage == Consumer::Term && direct.is_ok()) {
            return direct;
        }
        let mut reads = Vec::new();
        closed::expression_variables(e, &mut reads);
        reads.sort();
        reads.dedup();
        let vars: Vec<_> = reads.iter().map(|v| self.variable(v)).collect();
        let Some(cases) = self.domain(input, &vars) else {
            return direct;
        };
        // A successful lowering alone doesn't guarantee the key representation
        // can express the result. Check all public candidates before choosing
        // the small direct evaluator, including values removed by a private join.
        match &direct {
            Ok(predicate) if self.predicate_fits(predicate, &vars, &cases)? => return direct,
            Ok(_) | Err(Error::Unsupported(_)) => (),
            Err(_) => return direct,
        }
        self.plan.parameters.truncate(start);
        self.plan.folded_terms.truncate(folded);
        let expression = if usage == Consumer::Term {
            e.clone()
        } else {
            E::Not(Box::new(E::Not(Box::new(e.clone()))))
        };
        self.specialize(expression, reads, &vars, cases)
            .map(Predicate::Expression)
    }

    fn predicate_fits(
        &self,
        predicate: &Predicate,
        vars: &[Var],
        cases: &Domain,
    ) -> Result<bool, Error> {
        use crate::{credential::SuiteEncoder, interp};
        let params = interp::parameter_cells(&self.plan.parameters, &SuiteEncoder)?;
        for keys in cases {
            let row: Vec<_> = keys
                .iter()
                .map(|k| k.and_then(|id| params[id as usize]).unwrap_or_default())
                .collect();
            match interp::closed::predicate_value::<false>(
                predicate,
                0,
                vars,
                &row,
                &params,
                &[],
                &self.plan,
            ) {
                // SPARQL errors are already represented in the Boolean lane.
                Ok(_) => (),
                Err(Error::Capacity(_) | Error::Unsupported(_)) => return Ok(false),
                Err(err) => return Err(err),
            }
        }
        Ok(true)
    }

    // Return a superset of possible tuples. Never infer a domain from a
    // witness. UNDEF on the shared side of a join can take an arbitrary
    // value from the other side, so it cannot restrict that column.
    fn domain(&self, input: NodeId, vars: &[Var]) -> Option<Domain> {
        let node = &self.plan.nodes[input as usize];
        let columns = &node.output.variables;
        if vars.iter().all(|v| !columns.contains(v)) {
            return Some(vec![vec![None; vars.len()]]);
        }
        match &node.operator {
            Operator::Values(rows) => Some(
                rows.iter()
                    .map(|row| {
                        vars.iter()
                            .map(|v| columns.iter().position(|x| x == v).and_then(|i| row[i]))
                            .collect()
                    })
                    .collect(),
            ),
            Operator::Closed(C::Compute { input, bindings })
                if bindings.iter().all(|(v, _)| !vars.contains(v)) =>
            {
                self.domain(*input, vars)
            }
            Operator::Closed(
                C::Extend {
                    input, variable, ..
                }
                | C::BindBoolean {
                    input, variable, ..
                },
            ) if !vars.contains(variable) => self.domain(*input, vars),
            Operator::Filter(input, _)
            | Operator::Distinct(input)
            | Operator::Slice { input, .. }
            | Operator::Closed(C::Filter { input, .. } | C::Minus { left: input, .. }) => {
                self.domain(*input, vars)
            }
            Operator::Project(input) if vars.iter().all(|v| columns.contains(v)) => {
                self.domain(*input, vars)
            }
            Operator::Join(a, b) | Operator::Closed(C::Join { left: a, right: b }) => {
                [(*a, *b), (*b, *a)]
                    .into_iter()
                    .find_map(|(source, other)| {
                        let domain = self.domain(source, vars)?;
                        let other = &self.plan.nodes[other as usize].output.variables;
                        domain
                            .iter()
                            .all(|row| {
                                row.iter()
                                    .zip(vars)
                                    .all(|(id, v)| id.is_some() || !other.contains(v))
                            })
                            .then_some(domain)
                    })
            }
            _ => None,
        }
    }

    pub(super) fn constant_scalar(&mut self, e: &E) -> Result<Option<Expr>, Error> {
        let mut reads = vec![];
        closed::expression_variables(e, &mut reads);
        if reads.is_empty() && pure(e) {
            self.specialize(e.clone(), reads, &[], vec![vec![]])
                .map(Some)
        } else {
            Ok(None)
        }
    }

    // A global SUM or AVG over a literal VALUES table can promote to a
    // floating RDF value even when each input is an integer. Specialize only
    // this public aggregate. A scan, join, filter, graph or correlated input
    // must never influence this choice.
    pub(super) fn promoted_aggregate(&mut self, group: &G) -> Result<Option<NodeId>, Error> {
        let G::Group {
            inner,
            variables,
            aggregates,
        } = group
        else {
            unreachable!()
        };
        if !variables.is_empty()
            || !matches!(**inner, G::Values { .. })
            || aggregates.is_empty()
            || !aggregates.iter().all(|(_, agg)| {
                matches!(agg,
                AggregateExpression::FunctionCall {
                    name: AggregateFunction::Sum | AggregateFunction::Avg, expr, ..
                } if pure(expr))
            })
        {
            return Ok(None);
        }
        let empty = public_graph()?;
        let names: Vec<_> = aggregates.iter().map(|(v, _)| v.clone()).collect();
        let row = self.public_row(&empty, names.clone(), group.clone())?;
        if !row.iter().flatten().any(|term| {
            matches!(term,
            oxrdf::Term::Literal(l) if l.datatype() == oxrdf::vocab::xsd::DOUBLE
                || l.datatype() == oxrdf::vocab::xsd::FLOAT)
        }) {
            return Ok(None);
        }
        self.plan.scalar_program = true;
        let columns = names.iter().map(|v| self.variable(v.as_str())).collect();
        let values = row.into_iter().map(|t| t.map(|t| self.folded(t))).collect();
        self.push(Operator::Values(vec![values]), columns).map(Some)
    }

    fn folded(&mut self, term: oxrdf::Term) -> ParameterId {
        let id = self.parameter(Parameter::Term(term));
        self.plan.folded_terms.push(id);
        id
    }

    fn public_row(
        &self,
        empty: &sparq_core::Graph,
        variables: Vec<Variable>,
        inner: G,
    ) -> Result<Vec<Option<oxrdf::Term>>, Error> {
        // Re-parsing Display can lose parentheses, lexical identity and BASE.
        let mut query = self.scalar_query.clone();
        let spargebra::Query::Select { pattern, .. } = &mut query else {
            unreachable!()
        };
        let width = variables.len();
        *pattern = G::Project {
            variables,
            inner: Box::new(inner),
        };
        let query = sparq_engine::PreparedQuery::from_query_with_versions(query, vec![])
            .map_err(Error::Unsupported)?;
        let mut answer = sparq_engine::query_prepared(empty, &query).map_err(Error::Unsupported)?;
        if answer.rows.len() != 1 || answer.rows[0].len() != width {
            return Err(Error::Invalid("public expression shape".into()));
        }
        Ok(answer.rows.remove(0))
    }

    fn specialize(
        &mut self,
        expression: E,
        reads: Vec<String>,
        vars: &[Var],
        cases: Domain,
    ) -> Result<Expr, Error> {
        self.plan.scalar_program = true;
        let missing = Slot::Variable(self.variable("#expression-error"));
        let mut result = Expr::Term(missing.clone());
        let variables: Vec<_> = reads.into_iter().map(Variable::new_unchecked).collect();
        let target = Variable::new_unchecked("#scalar-result");
        let empty = public_graph()?;
        for keys in cases {
            let values = keys
                .iter()
                .map(|key| {
                    key.map(|p| {
                        let Parameter::Term(term) = &self.plan.parameters[p as usize] else {
                            unreachable!("VALUES term")
                        };
                        GroundTerm::try_from(term.clone()).expect("ground VALUES term")
                    })
                })
                .collect();
            let mut row = self.public_row(
                &empty,
                vec![target.clone()],
                G::Extend {
                    variable: target.clone(),
                    expression: expression.clone(),
                    inner: Box::new(G::Values {
                        variables: variables.clone(),
                        bindings: vec![values],
                    }),
                },
            )?;
            let value = Expr::Term(match row.remove(0) {
                Some(term) => Slot::Parameter(self.folded(term)),
                None => missing.clone(),
            });
            let mut guard = None;
            for (&v, key) in vars.iter().zip(keys) {
                let arg = Expr::Term(Slot::Variable(v));
                let expected = Expr::Term(key.map_or_else(|| missing.clone(), Slot::Parameter));
                let test = self.call(TermOp::Matches, vec![arg, expected]);
                guard = Some(match guard {
                    None => test,
                    Some(previous) => Expr::And(Box::new(previous), Box::new(test)),
                });
            }
            result = match guard {
                Some(guard) => self.call(TermOp::If, vec![guard, value, result]),
                None => value,
            };
        }
        Ok(result)
    }
}

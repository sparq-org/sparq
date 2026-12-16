//! Scalar lowering for FILTER, Extend, grouping keys and aggregate operands.
//! A VALUES domain is fixed before any credential is opened. Compile a pure
//! scalar once per possible public tuple, then select by RDF identity in Noir.
//! The selected tuple, its multiplicity and even its presence can stay private.
use super::{closed, Builder};
use crate::{
    plan::{Expr, NodeId, Operator, Parameter, ParameterId, Slot, TermOp, Var},
    plan_closed::ClosedOperator as C,
    Error,
};
use spargebra::{
    algebra::{Expression as E, Function as F, GraphPattern as G},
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

type Domain = Vec<Vec<Option<ParameterId>>>;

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

    fn scalar(&mut self, e: &E, input: NodeId) -> Result<Expr, Error> {
        match e {
            E::If(c, yes, no) => {
                let c = self.filter_expression(c, input)?;
                let yes = self.scalar(yes, input)?;
                let no = self.scalar(no, input)?;
                Ok(self.call(TermOp::If, vec![c, yes, no]))
            }
            E::Coalesce(args) => {
                let mut args = args.iter().rev();
                let mut value = self.scalar(
                    args.next()
                        .ok_or_else(|| Error::Unsupported("empty COALESCE".into()))?,
                    input,
                )?;
                for arg in args {
                    let first = self.scalar(arg, input)?;
                    value = self.call(TermOp::Coalesce, vec![first, value]);
                }
                Ok(value)
            }
            _ => self.with_public_fallback(e, input, false),
        }
    }

    pub(super) fn filter_expression(&mut self, e: &E, input: NodeId) -> Result<Expr, Error> {
        let mut reads = vec![];
        closed::expression_variables(e, &mut reads);
        if reads.is_empty() && pure(e) && matches!(e, E::And(..) | E::Or(..) | E::Equal(..)) {
            let parameters = self.plan.parameters.len();
            let folded = self.plan.folded_terms.len();
            let value = self.with_public_fallback(e, input, true)?;
            // An entirely public expression may compare values outside the
            // scalar key representation (for example a cast to double).
            if self.plan.folded_terms.len() != folded
                && crate::interp::constant_ebv(&value, &self.plan.parameters).is_err()
            {
                self.plan.parameters.truncate(parameters);
                self.plan.folded_terms.truncate(folded);
                let ebv = E::Not(Box::new(E::Not(Box::new(e.clone()))));
                return self.specialize(ebv, vec![], &[], vec![vec![]]);
            }
            return Ok(value);
        }
        self.with_public_fallback(e, input, true)
    }

    fn with_public_fallback(&mut self, e: &E, input: NodeId, ebv: bool) -> Result<Expr, Error> {
        let start = self.plan.parameters.len();
        let names = self.plan.variable_names.len();
        let folded = self.plan.folded_terms.len();
        let refusal = match self.expression(e) {
            Err(err @ Error::Unsupported(_)) if pure(e) => err,
            result => return result,
        };
        self.plan.parameters.truncate(start);
        self.plan.variable_names.truncate(names);
        self.plan.folded_terms.truncate(folded);
        let mut reads = Vec::new();
        closed::expression_variables(e, &mut reads);
        reads.sort();
        reads.dedup();
        let vars: Vec<_> = reads.iter().map(|v| self.variable(v)).collect();
        let cases = self.domain(input, &vars).ok_or(refusal)?;
        let expression = if ebv {
            E::Not(Box::new(E::Not(Box::new(e.clone()))))
        } else {
            e.clone()
        };
        self.specialize(expression, reads, &vars, cases)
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
        let empty = sparq_core::Graph::load_str("", "ntriples")
            .map_err(|e| Error::Invalid(e.to_string()))?;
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
            // Pass the parsed tree directly. Re-parsing Display can lose
            // parentheses, lexical identity and the request's BASE.
            let mut query = self.scalar_query.clone();
            let spargebra::Query::Select { pattern, .. } = &mut query else {
                unreachable!()
            };
            *pattern = G::Project {
                variables: vec![target.clone()],
                inner: Box::new(G::Extend {
                    variable: target.clone(),
                    expression: expression.clone(),
                    inner: Box::new(G::Values {
                        variables: variables.clone(),
                        bindings: vec![values],
                    }),
                }),
            };
            let query = sparq_engine::PreparedQuery::from_query_with_versions(query, vec![])
                .map_err(Error::Unsupported)?;
            let answer =
                sparq_engine::query_prepared(&empty, &query).map_err(Error::Unsupported)?;
            let [row] = answer.rows.as_slice() else {
                return Err(Error::Invalid("public scalar cardinality".into()));
            };
            let value = match row.as_slice() {
                [Some(term)] => {
                    let p = self.parameter(Parameter::Term(term.clone()));
                    self.plan.folded_terms.push(p);
                    Expr::Term(Slot::Parameter(p))
                }
                [None] => Expr::Term(missing.clone()),
                _ => return Err(Error::Invalid("public scalar width".into())),
            };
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

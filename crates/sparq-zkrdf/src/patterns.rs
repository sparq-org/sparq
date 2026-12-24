//! Preserve the positive algebra in the engine. Private query variables record
//! which UNION arm and VALUES row supplied each match. These markers are
//! recomputed by the verifier and never taken from the presentation.
use crate::filters::filters;
use crate::query::Row;
use crate::range::Bounds;
use crate::visible::{
    is_canonical_integer, meets, Need, Reads, ANSWERED, MAX_WORK, SPELLED, TYPED,
};
use crate::{Error, Profile, Result};
use oxrdf::{Literal, Term, Variable};
use spargebra::algebra::{Expression as Expr, Function, GraphPattern as Pattern};
use spargebra::term::{GroundTerm, TermPattern};
use std::collections::{BTreeMap, HashMap, HashSet};

type Bindings = Vec<(Variable, Term)>;

struct Table {
    marker: Variable,
    rows: HashMap<Term, Bindings>,
}

/// A BIND of an expression over visible terms.
struct Computed {
    variable: Variable,
    // Bound to the value only here, so it is unbound exactly after an error.
    marker: Variable,
    // Whether the value is an integer that the engine computed.
    integer: bool,
}

#[derive(Default)]
pub(crate) struct Scope {
    arm: Option<(Variable, Term)>,
    required: Bindings,
    right_matches: Bindings,
    tables: Vec<Table>,
    // Terms that a visible expression reads, with the conditions on them.
    reads: BTreeMap<Variable, Need>,
    computed: Vec<Computed>,
    pub patterns: Vec<[TermPattern; 3]>,
    pub ranges: BTreeMap<Variable, Bounds>,
}

impl Scope {
    fn active(&self, row: &Row) -> bool {
        self.arm.as_ref().is_none_or(|(v, t)| row.get(v) == Some(t))
    }
}

pub(crate) struct Patterns {
    pub scopes: Vec<Scope>,
    pub choices: Vec<Variable>,
    variables: Vec<Variable>,
    pub profile: Profile,
    keep_filters: bool,
    pub optional: bool,
    /// Whether the engine evaluates an expression over visible terms.
    pub expressions: bool,
    answer: Vec<Variable>,
    // Bounds on the evaluated parts and on the growth of a text by BINDs.
    work: usize,
    growth: usize,
}

impl Patterns {
    /// Every result binds the required variables. An expression can read the
    /// variables of the answer.
    pub fn prepare(
        pattern: Pattern,
        required: &[Variable],
        answer: &[Variable],
        profile: Profile,
        keep_filters: bool,
    ) -> Result<(Self, Pattern)> {
        let mut variables = Vec::new();
        pattern.on_in_scope_variable(|v| {
            if !variables.contains(v) {
                variables.push(v.clone());
            }
        });
        if required.iter().any(|v| !variables.contains(v)) {
            return Err(Error::UnsupportedQuery);
        }
        let mut traces = Self {
            scopes: vec![Scope::default()],
            choices: vec![],
            optional: false,
            profile,
            keep_filters,
            variables,
            expressions: false,
            answer: answer.to_vec(),
            work: 0,
            growth: 1,
        };
        let inner = traces.lower(pattern, 0)?;
        if traces.work.saturating_mul(traces.growth) > MAX_WORK {
            return Err(Error::Capacity);
        }
        if traces.scopes.iter().all(|s| s.patterns.is_empty()) {
            return Err(Error::UnsupportedQuery);
        }
        let variables = std::mem::take(&mut traces.variables);
        Ok((
            traces,
            Pattern::Project {
                inner: Box::new(inner),
                variables,
            },
        ))
    }

    fn fresh(&mut self) -> Variable {
        let v = (self.variables.len()..)
            .map(|i| Variable::new_unchecked(format!("zkrdf_{i}")))
            .find(|v| !self.variables.contains(v))
            .expect("finite variable list");
        self.variables.push(v.clone());
        v
    }

    fn arm(&mut self, pattern: Pattern, marker: &Variable, left: bool) -> Result<Box<Pattern>> {
        let value = Literal::from(left);
        let index = self.scopes.len();
        self.scopes.push(Scope {
            arm: Some((marker.clone(), value.clone().into())),
            ..Scope::default()
        });
        Ok(Box::new(Pattern::Extend {
            inner: Box::new(self.lower(pattern, index)?),
            variable: marker.clone(),
            expression: Expr::Literal(value),
        }))
    }

    fn lower(&mut self, pattern: Pattern, scope: usize) -> Result<Pattern> {
        Ok(match pattern {
            Pattern::Bgp { mut patterns } => {
                let mut anonymous = HashMap::new();
                for triple in &mut patterns {
                    for part in [&mut triple.subject, &mut triple.object] {
                        if let TermPattern::BlankNode(node) = part {
                            let var = anonymous
                                .entry(node.clone())
                                .or_insert_with(|| self.fresh());
                            *part = TermPattern::Variable(var.clone());
                        }
                        match part {
                            TermPattern::Variable(_) | TermPattern::NamedNode(_) => {}
                            TermPattern::Literal(l) if self.profile.permits(l) => {}
                            _ => return Err(Error::UnsupportedQuery),
                        }
                    }
                    self.scopes[scope].patterns.push([
                        triple.subject.clone(),
                        triple.predicate.clone().into(),
                        triple.object.clone(),
                    ]);
                }
                Pattern::Bgp { patterns }
            }
            Pattern::Join { left, right } => Pattern::Join {
                left: Box::new(self.lower(*left, scope)?),
                right: Box::new(self.lower(*right, scope)?),
            },
            Pattern::Union { left, right } => {
                let marker = self.fresh();
                self.choices.push(marker.clone());
                Pattern::Union {
                    left: self.arm(*left, &marker, true)?,
                    right: self.arm(*right, &marker, false)?,
                }
            }
            Pattern::LeftJoin {
                left,
                right,
                expression,
            } => {
                // Missing right matches would require absence evidence.
                // A fresh marker detects even a ground OPTIONAL with no new columns.
                self.optional = true;
                let expression = expression
                    .map(|expr| {
                        self.filter(scope, expr, &|v, signed| {
                            binds(&left, v, signed) || binds(&right, v, signed)
                        })
                    })
                    .transpose()?;
                let marker = self.fresh();
                let value = Literal::from(true);
                self.scopes[scope]
                    .right_matches
                    .push((marker.clone(), value.clone().into()));
                Pattern::LeftJoin {
                    left: Box::new(self.lower(*left, scope)?),
                    right: Box::new(Pattern::Extend {
                        inner: Box::new(self.lower(*right, scope)?),
                        variable: marker,
                        expression: Expr::Literal(value),
                    }),
                    expression,
                }
            }
            Pattern::Filter { expr, inner } => {
                let expr = self.filter(scope, expr, &|v, signed| binds(&inner, v, signed))?;
                Pattern::Filter {
                    expr,
                    inner: Box::new(self.lower(*inner, scope)?),
                }
            }
            Pattern::Extend {
                inner,
                variable,
                expression,
            } => {
                let bound = |v: &Variable, signed| binds(&inner, v, signed);
                // Without a condition on the spelling the value is a number.
                let read = |need| Some((self.read(&expression, need, &bound)?, need == 0));
                let read = read(SPELLED).or_else(|| read(0));
                let mut inner = Box::new(self.lower(*inner, scope)?);
                let value = match &expression {
                    Expr::NamedNode(n) => Term::NamedNode(n.clone()),
                    Expr::Literal(l) if self.profile.permits(l) => Term::Literal(l.clone()),
                    _ => {
                        let (read, integer) = read.ok_or(Error::UnsupportedQuery)?;
                        self.growth = self.growth.saturating_mul(read.size);
                        self.record(scope, read);
                        let marker = self.fresh();
                        self.scopes[scope].computed.push(Computed {
                            variable: variable.clone(),
                            marker: marker.clone(),
                            integer,
                        });
                        inner = Box::new(Pattern::Extend {
                            inner,
                            variable: marker.clone(),
                            expression,
                        });
                        return Ok(Pattern::Extend {
                            inner,
                            variable,
                            expression: Expr::Variable(marker),
                        });
                    }
                };
                self.scopes[scope].required.push((variable.clone(), value));
                Pattern::Extend {
                    inner,
                    variable,
                    expression,
                }
            }
            Pattern::Values {
                mut variables,
                mut bindings,
            } => {
                let marker = self.fresh();
                let mut rows = HashMap::new();
                for (i, cells) in bindings.iter_mut().enumerate() {
                    let mut provided = Vec::new();
                    for (var, value) in variables.iter().zip(&*cells) {
                        if let Some(value) = value {
                            let t = Term::from(value.clone());
                            match &t {
                                Term::NamedNode(_) => {}
                                Term::Literal(l) if self.profile.permits(l) => {}
                                _ => return Err(Error::UnsupportedQuery),
                            }
                            provided.push((var.clone(), t));
                        }
                    }
                    let index = Literal::from(i as i64);
                    cells.push(Some(GroundTerm::Literal(index.clone())));
                    rows.insert(index.into(), provided);
                }
                self.scopes[scope].tables.push(Table {
                    marker: marker.clone(),
                    rows,
                });
                self.choices.push(marker.clone());
                variables.push(marker);
                Pattern::Values {
                    variables,
                    bindings,
                }
            }
            Pattern::Minus { .. } => return Err(Error::AbsenceDependent),
            Pattern::Group { .. } => return Err(Error::Aggregate),
            _ => return Err(Error::UnsupportedQuery),
        })
    }

    // Evaluate a conjunct over visible terms directly. Any other one is a
    // comparison of one variable with constants.
    fn filter(&mut self, scope: usize, expr: Expr, binds: &Binds<'_>) -> Result<Expr> {
        if let Expr::And(a, b) = expr {
            return Ok(Expr::And(
                Box::new(self.filter(scope, *a, binds)?),
                Box::new(self.filter(scope, *b, binds)?),
            ));
        }
        if let Some(read) = self.read(&expr, TYPED, binds) {
            self.record(scope, read);
            return Ok(expr);
        }
        let var = self.range(scope, &expr, binds).map_err(|error| {
            // The expression is on the list, but it reads a term that the
            // answer does not show. No FILTER may add this term to the view.
            let bound = |v: &Variable| binds(v, true);
            let listed = Reads::new(self.profile, &bound).admit(&expr, TYPED);
            if self.profile.has_visible_expressions() && listed.is_some() {
                Error::UnsupportedQuery
            } else {
                error
            }
        })?;
        if self.keep_filters {
            return Ok(expr);
        }
        // Preserve each public comparison in its original scope, even if
        // another operand in the conjunction is hidden. Only a placeholder
        // can defer the engine test. Evaluation still requires an
        // authenticated claim for it.
        let hidden = Expr::FunctionCall(Function::IsBlank, vec![Expr::Variable(var)]);
        Ok(Expr::Or(Box::new(hidden), Box::new(expr)))
    }

    // The operand of a comparison with a constant, whose bounds join those of
    // the scope.
    fn range(&mut self, scope: usize, expr: &Expr, binds: &Binds<'_>) -> Result<Variable> {
        let mut local = BTreeMap::new();
        filters(expr, self.profile, &mut local)?;
        // A later join must not supply a value missing at the FILTER.
        let mut vars = local.into_keys();
        let var = vars.next().ok_or(Error::UnsupportedComparison)?;
        if vars.next().is_some() || !binds(&var, true) {
            return Err(Error::UnsupportedQuery);
        }
        let mut ranges = self.scopes[scope].ranges.clone();
        filters(expr, self.profile, &mut ranges)?;
        self.scopes[scope].ranges = ranges;
        Ok(var)
    }

    // Each variable must have a value here, before any later join. That value
    // must be in the answer or follow from the query and from the answer.
    fn read(&self, expr: &Expr, need: Need, binds: &Binds<'_>) -> Option<Read> {
        if !self.profile.has_visible_expressions() {
            return None;
        }
        let readable = |v: &Variable| binds(v, false) || self.answer.contains(v) && binds(v, true);
        let mut reads = Reads::new(self.profile, &readable);
        let size = reads.admit(expr, need)?;
        for (var, need) in &mut reads.terms {
            if !binds(var, false) {
                *need |= ANSWERED;
            }
        }
        Some(Read {
            terms: reads.terms,
            work: reads.work,
            size,
        })
    }

    fn record(&mut self, scope: usize, read: Read) {
        self.expressions = true;
        self.work = self.work.saturating_add(read.work);
        for (var, need) in read.terms {
            *self.scopes[scope].reads.entry(var).or_default() |= need;
        }
    }

    pub fn active<'a>(&'a self, row: &'a Row) -> impl Iterator<Item = (usize, &'a Scope)> {
        self.scopes
            .iter()
            .enumerate()
            .filter(move |(_, s)| s.active(row))
    }

    pub fn triples<'a>(&'a self, row: &'a Row) -> impl Iterator<Item = &'a [TermPattern; 3]> {
        self.active(row).flat_map(|(_, s)| &s.patterns)
    }

    // The UNION arm or VALUES row used at each choice in query order. The
    // left arm precedes the right, and an unused choice precedes both.
    pub fn choice_order(&self, row: &Row) -> Vec<Option<i64>> {
        self.choices
            .iter()
            .map(|v| match row.get(v) {
                Some(Term::Literal(l)) => Some(match l.value() {
                    "true" => 0,
                    "false" => 1,
                    index => index.parse().expect("generated VALUES row marker"),
                }),
                _ => None,
            })
            .collect()
    }

    // An absent marker distinguishes a left-only solution even when a
    // later join supplies every variable of the missing right pattern.
    pub fn left_only(&self, row: &Row) -> bool {
        self.optional
            && self.active(row).any(|(_, scope)| {
                scope
                    .right_matches
                    .iter()
                    .any(|(v, _)| !row.contains_key(v))
            })
    }

    // Check the terms behind the visible expressions of a row. An error in a
    // BIND leaves its marker unbound. Such a row has no provable value, and
    // like a left-only row it cannot contribute to an answer.
    pub fn check_expressions(&self, row: &Row, answered: impl Fn(&Variable) -> bool) -> Result<()> {
        for (_, scope) in self.active(row).filter(|_| self.expressions) {
            for computed in &scope.computed {
                let value = row.get(&computed.marker).ok_or(Error::ResultNotProvable)?;
                if computed.integer && !is_canonical_integer(value) {
                    return Err(Error::UnsupportedComparison);
                }
            }
            for (var, need) in &scope.reads {
                let absent = need & ANSWERED != 0 && !answered(var);
                if absent || !row.get(var).is_some_and(|term| meets(term, *need)) {
                    return Err(Error::UnsupportedComparison);
                }
            }
        }
        Ok(())
    }

    pub fn signed_variables<'a>(&'a self, row: &'a Row) -> HashSet<&'a Variable> {
        #[cfg(test)]
        crate::tests::SIGNED_SCANS.set(crate::tests::SIGNED_SCANS.get() + 1);
        self.triples(row)
            .flatten()
            .filter_map(|part| match part {
                TermPattern::Variable(v) => Some(v),
                _ => None,
            })
            .collect()
    }

    // Validate external bindings before they can stand in for a signed
    // position. Only a bound VALUES cell imposes a public term constraint.
    pub fn inputs<'a>(&'a self, row: &Row) -> Result<HashSet<&'a Variable>> {
        #[cfg(test)]
        crate::tests::INPUT_CHECKS.set(crate::tests::INPUT_CHECKS.get() + 1);
        let mut public = HashSet::new();
        for scope in self.scopes.iter().filter(|s| s.active(row)) {
            let mut check = |bindings: &'a Bindings| -> Result<()> {
                for (v, t) in bindings {
                    if row.get(v) != Some(t) {
                        return Err(Error::ResultNotProvable);
                    }
                    public.insert(v);
                }
                Ok(())
            };
            check(&scope.required)?;
            check(&scope.right_matches)?;
            for table in &scope.tables {
                let values = row
                    .get(&table.marker)
                    .and_then(|k| table.rows.get(k))
                    .ok_or(Error::Evaluation)?;
                check(values)?;
            }
            // Show what the verifier needs to evaluate an expression, and
            // each signed position that joins with a computed value.
            public.extend(scope.reads.keys());
            public.extend(scope.computed.iter().map(|c| &c.variable));
        }
        Ok(public)
    }
}

// Whether a pattern binds a variable in every solution. If triples do not
// count, the value follows from the query and from shown terms.
type Binds<'a> = dyn Fn(&Variable, bool) -> bool + 'a;

struct Read {
    terms: BTreeMap<Variable, Need>,
    work: usize,
    size: usize,
}

fn binds(p: &Pattern, v: &Variable, signed: bool) -> bool {
    match p {
        Pattern::Bgp { .. } => {
            let mut found = false;
            p.on_in_scope_variable(|var| found |= v == var);
            signed && found
        }
        Pattern::Join { left, right } | Pattern::LeftJoin { left, right, .. } => {
            binds(left, v, signed) || binds(right, v, signed)
        }
        Pattern::Union { left, right } => binds(left, v, signed) && binds(right, v, signed),
        Pattern::Extend {
            inner, variable, ..
        } => variable == v || binds(inner, v, signed),
        Pattern::Filter { inner, .. } => binds(inner, v, signed),
        Pattern::Values {
            variables,
            bindings,
        } => variables.iter().position(|c| c == v).is_some_and(|i| {
            bindings
                .iter()
                .all(|r| r.get(i).is_some_and(Option::is_some))
        }),
        _ => false,
    }
}

//! Preserve the positive algebra in the engine. Private query variables record
//! which UNION arm and VALUES row supplied each match. These markers are
//! recomputed by the verifier and never taken from the presentation.
use crate::filters::filters;
use crate::query::Row;
use crate::range::Bounds;
use crate::{Error, Profile, Result};
use oxrdf::{BlankNode, Literal, Term, Variable};
use spargebra::algebra::{Expression as Expr, Function, GraphPattern as Pattern};
use spargebra::term::{GroundTerm, TermPattern};
use std::collections::{BTreeMap, HashMap, HashSet};

type Bindings = Vec<(Variable, Term)>;

struct Table {
    marker: Variable,
    rows: HashMap<Term, Bindings>,
}

#[derive(Default)]
pub(crate) struct Scope {
    arm: Option<(Variable, Term)>,
    required: Bindings,
    right_matches: Bindings,
    tables: Vec<Table>,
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
    labels: HashSet<BlankNode>,
    pub profile: Profile,
    keep_filters: bool,
    pub optional: bool,
}

impl Patterns {
    pub fn prepare(
        pattern: Pattern,
        required: &[Variable],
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
            labels: HashSet::new(),
        };
        let inner = traces.lower(pattern, 0)?;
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
                // SPARQL forbids one blank node label in two basic graph
                // patterns. The parser admits it across BIND and VALUES, and
                // two variables for it would lose the join it seems to state.
                // `whole_bgp` has already joined the triples around a FILTER.
                for label in anonymous.into_keys() {
                    if !self.labels.insert(label) {
                        return Err(Error::UnsupportedQuery);
                    }
                }
                Pattern::Bgp { patterns }
            }
            Pattern::Join { left, right } => {
                let (left, right) = whole_bgp(*left, *right);
                Pattern::Join {
                    left: Box::new(self.lower(left, scope)?),
                    right: Box::new(self.lower(right, scope)?),
                }
            }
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
                        lower_filter(
                            &mut self.scopes[scope],
                            expr,
                            &|v| binds(&left, v) || binds(&right, v),
                            self.profile,
                            self.keep_filters,
                        )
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
                let expr = lower_filter(
                    &mut self.scopes[scope],
                    expr,
                    &|v| binds(&inner, v),
                    self.profile,
                    self.keep_filters,
                )?;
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
                let inner = Box::new(self.lower(*inner, scope)?);
                let value = match &expression {
                    Expr::NamedNode(n) => Term::NamedNode(n.clone()),
                    Expr::Literal(l) if self.profile.permits(l) => Term::Literal(l.clone()),
                    _ => return Err(Error::UnsupportedQuery),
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
        }
        Ok(public)
    }
}

// A FILTER does not end a basic graph pattern, but after BIND, VALUES, UNION
// or OPTIONAL the parser leaves the triples around it in joined parts. Put the
// parts together again if they share a blank node label. The parser refuses a
// label that recurs after a nested group, so no other parts can share one.
fn whole_bgp(mut left: Pattern, right: Pattern) -> (Pattern, Pattern) {
    let Pattern::Bgp { patterns } = right else {
        return (left, right);
    };
    let mut parts = vec![patterns];
    let mut rest = &left;
    while let Pattern::Join { left, right } = rest {
        let Pattern::Bgp { patterns } = &**right else {
            break;
        };
        parts.push(patterns.clone());
        rest = left;
    }
    let mut seen = HashSet::new();
    let shared = parts.iter().any(|part| {
        let labels: HashSet<_> = part
            .iter()
            .flat_map(|t| [&t.subject, &t.object])
            .filter_map(|term| match term {
                TermPattern::BlankNode(node) => Some(node),
                _ => None,
            })
            .collect();
        labels.into_iter().any(|label| !seen.insert(label))
    });
    if shared {
        left = rest.clone();
        parts.reverse();
        parts = vec![parts.concat()];
    }
    let patterns = parts.swap_remove(0);
    (left, Pattern::Bgp { patterns })
}

// Preserve each public comparison in its original scope, even if another
// operand in the conjunction is hidden. Only a placeholder can defer the
// engine test. Evaluation still requires an authenticated claim for it.
fn lower_filter(
    scope: &mut Scope,
    expr: Expr,
    bound: &impl Fn(&Variable) -> bool,
    profile: Profile,
    keep_filters: bool,
) -> Result<Expr> {
    if let Expr::And(a, b) = expr {
        return Ok(Expr::And(
            Box::new(lower_filter(scope, *a, bound, profile, keep_filters)?),
            Box::new(lower_filter(scope, *b, bound, profile, keep_filters)?),
        ));
    }
    let mut local = BTreeMap::new();
    filters(&expr, profile, &mut local)?;
    // A later join must not supply a value missing at the FILTER.
    let mut vars = local.into_keys();
    let var = vars.next().ok_or(Error::UnsupportedComparison)?;
    if vars.next().is_some() || !bound(&var) {
        return Err(Error::UnsupportedQuery);
    }
    filters(&expr, profile, &mut scope.ranges)?;
    if keep_filters {
        return Ok(expr);
    }
    let hidden = Expr::FunctionCall(Function::IsBlank, vec![Expr::Variable(var)]);
    Ok(Expr::Or(Box::new(hidden), Box::new(expr)))
}

fn binds(p: &Pattern, v: &Variable) -> bool {
    match p {
        Pattern::Bgp { .. } => {
            let mut found = false;
            p.on_in_scope_variable(|var| found |= v == var);
            found
        }
        Pattern::Join { left, right } | Pattern::LeftJoin { left, right, .. } => {
            binds(left, v) || binds(right, v)
        }
        Pattern::Union { left, right } => binds(left, v) && binds(right, v),
        Pattern::Extend {
            inner, variable, ..
        } => variable == v || binds(inner, v),
        Pattern::Filter { inner, .. } => binds(inner, v),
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

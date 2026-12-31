//! Brings a rule into the form that is evaluated: nested calls become calls of their own,
//! equalities are solved, and the conditions stand in an order in which every call finds
//! its arguments.

use super::{lower_term, Atom, RifError, Rule, Term};
use crate::rif_dtb::{same, Builtin, Miss};
use crate::xsd_facets::integer_facet_bounds;
use sparq_substrate::numeric::cmp_plain_decimal;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// A rule without equalities and nested calls.
pub(super) struct Resolved {
    pub(super) rule: Rule,
    /// `false` when an equality of the body never holds, so that the rule concludes nothing.
    pub(super) satisfiable: bool,
}

/// Resolve `rule`, whose head holds no call and no equality at the top.
pub(super) fn resolve(rule: &Rule) -> Result<Resolved, RifError> {
    let mut calls = Calls::new(rule);
    for atom in &rule.body {
        calls.condition(atom)?;
    }
    let mut head = Vec::with_capacity(rule.head.len());
    for atom in &rule.head {
        head.push(atom.try_map(&mut |t| calls.flat(t))?);
    }
    let mut solution = Solution { subst: BTreeMap::new(), satisfiable: true };
    for atom in &calls.body {
        if let Atom::Equal { left, right } = atom {
            solution.equate(left, right)?;
        }
    }
    let solved = |a: &Atom| a.map(&mut |t| solution.value_of(t));
    let head: Vec<Atom> = head.iter().map(solved).collect();
    let body = calls.body.iter().filter(|a| !matches!(a, Atom::Equal { .. })).map(solved).collect();
    let (body, bound) = in_order(body)?;
    let mut wanted = BTreeSet::new();
    for atom in &head {
        wanted.append(&mut atom.vars());
    }
    if let Some(var) = wanted.into_iter().find(|v| !bound.contains(v)) {
        return Err(RifError::UnboundHeadVar { var });
    }
    for var in calls.equated {
        let mut left = BTreeSet::new();
        solution.value_of(&Term::Var(var.clone())).vars_into(&mut left);
        if !left.is_subset(&bound) {
            return Err(RifError::UnboundBodyVar { var });
        }
    }
    Ok(Resolved { rule: Rule { head, body }, satisfiable: solution.satisfiable })
}

/// Takes the calls out of the terms of a rule.
struct Calls {
    names: BTreeSet<String>,
    next: usize,
    body: Vec<Atom>,
    /// The variables in equalities. They need a value even where the rule can do without.
    equated: BTreeSet<String>,
}

impl Calls {
    fn new(rule: &Rule) -> Self {
        let mut names = BTreeSet::new();
        for atom in rule.head.iter().chain(&rule.body) {
            names.append(&mut atom.vars());
        }
        Calls { names, next: 0, body: Vec::new(), equated: BTreeSet::new() }
    }

    fn condition(&mut self, atom: &Atom) -> Result<(), RifError> {
        if let Atom::Equal { .. } = atom {
            self.equated.append(&mut atom.vars());
        }
        let atom = match atom {
            // The same call has the same value on both sides, also where it is an error.
            Atom::Equal { left, right } if left == right => return Ok(()),
            // One side is the result of the call on the other.
            Atom::Equal { left: Term::External { op, args }, right: result }
            | Atom::Equal { left: result, right: Term::External { op, args } } => {
                let result = self.flat(result)?;
                return self.call(*op, args, result);
            }
            other => other.try_map(&mut |t| self.flat(t))?,
        };
        self.body.push(atom);
        Ok(())
    }

    /// `t` with a new variable for each call in it.
    fn flat(&mut self, t: &Term) -> Result<Term, RifError> {
        match t {
            Term::External { op, args } => {
                let result = Term::Var(self.fresh());
                self.call(*op, args, result.clone())?;
                Ok(result)
            }
            Term::List(items) => items.iter().map(|i| self.flat(i)).collect::<Result<_, _>>().map(Term::List),
            _ => Ok(t.clone()),
        }
    }

    fn call(&mut self, op: Builtin, args: &[Term], result: Term) -> Result<(), RifError> {
        if op.is_filter() {
            return Err(RifError::PredicateAsTerm { op });
        }
        let mut args = args.iter().map(|a| self.flat(a)).collect::<Result<Vec<_>, _>>()?;
        args.push(result);
        self.body.push(Atom::Builtin { op, args });
        Ok(())
    }

    fn fresh(&mut self) -> String {
        loop {
            let name = format!("_call{}", self.next);
            self.next += 1;
            if self.names.insert(name.clone()) {
                return name;
            }
        }
    }
}

/// The terms that the equalities of a body give to its variables. No variable that has a
/// term occurs in one.
struct Solution {
    subst: BTreeMap<String, Term>,
    satisfiable: bool,
}

impl Solution {
    fn equate(&mut self, left: &Term, right: &Term) -> Result<(), RifError> {
        match (self.value_of(left), self.value_of(right)) {
            (l, r) if l == r => {}
            (Term::Var(v), t) | (t, Term::Var(v)) => self.bind(v, t)?,
            (Term::List(xs), Term::List(ys)) if xs.len() == ys.len() => {
                for (x, y) in xs.iter().zip(&ys) {
                    self.equate(x, y)?;
                }
            }
            (l, r) => match ground_equal(&l, &r) {
                Some(equal) => self.satisfiable &= equal,
                None => {
                    return Err(RifError::DistinctGroundEqual {
                        left: format!("{l:?}"),
                        right: format!("{r:?}"),
                    })
                }
            },
        }
        Ok(())
    }

    fn bind(&mut self, v: String, t: Term) -> Result<(), RifError> {
        let mut vars = BTreeSet::new();
        t.vars_into(&mut vars);
        if vars.contains(&v) {
            // RIF-Core has only ground lists, so this is not a rule of the dialect.
            return Err(RifError::Nonmonotonic {
                what: format!("cyclic equality (occurs-check failed): ?{v} = {t:?}"),
            });
        }
        let one = Solution { subst: BTreeMap::from([(v, t)]), satisfiable: true };
        for value in self.subst.values_mut() {
            *value = one.value_of(value);
        }
        self.subst.extend(one.subst);
        Ok(())
    }

    fn value_of(&self, t: &Term) -> Term {
        match t {
            Term::Var(v) => self.subst.get(v).unwrap_or(t).clone(),
            Term::List(items) => Term::List(items.iter().map(|i| self.value_of(i)).collect()),
            _ => t.clone(),
        }
    }
}

/// Whether two terms, not both lists of one length and neither a variable, are equal in
/// every interpretation that makes the document true. Constants that nothing equates are not:
/// RIF-Core has no equality in conclusions. `None` where a literal is ill-typed or too
/// large to compare.
fn ground_equal(l: &Term, r: &Term) -> Option<bool> {
    match (l, r) {
        (Term::List(_), _) | (_, Term::List(_)) => Some(false),
        _ => match same(&lower_term(l), &lower_term(r)) {
            Ok(equal) => Some(equal),
            Err(Miss::Undefined) => None,
            Err(Miss::Unrepresentable) => {
                let (l, r) = (exact_decimal(l)?, exact_decimal(r)?);
                cmp_plain_decimal(l, r).map(|o| o == Ordering::Equal)
            }
        },
    }
}

/// The written form of a well-formed exact number of any size.
fn exact_decimal(t: &Term) -> Option<&str> {
    let Term::Lit { lex, datatype } = t else { return None };
    let integer = sparq_core::is_integer_datatype(datatype);
    let decimal = datatype == "http://www.w3.org/2001/XMLSchema#decimal";
    ((integer && !lex.contains('.') && in_facets(datatype, lex)) || decimal).then_some(lex.as_str())
}

/// Whether the integer `lex` lies within the bounds of its datatype.
fn in_facets(datatype: &str, lex: &str) -> bool {
    let within = |bound: Option<i128>, side: Ordering| {
        bound.is_none_or(|b| cmp_plain_decimal(lex, &b.to_string()).is_some_and(|o| o != side))
    };
    integer_facet_bounds(datatype)
        .is_none_or(|(min, max)| within(min, Ordering::Less) && within(max, Ordering::Greater))
}

/// The body in an order in which each call has its arguments, and the variables it binds.
/// At each step the first condition that can be evaluated comes next, so a body already in
/// such an order keeps it.
fn in_order(body: Vec<Atom>) -> Result<(Vec<Atom>, BTreeSet<String>), RifError> {
    for atom in &body {
        if let Atom::Builtin { op, args } = atom {
            check_arity(*op, args.len())?;
        }
    }
    let mut bound = BTreeSet::new();
    let mut waiting: Vec<Option<Atom>> = body.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(waiting.len());
    // Everything before this place is taken.
    let mut from = 0;
    while from < waiting.len() {
        let mut missing = None;
        let next = waiting[from..].iter().position(|atom| {
            atom.as_ref().is_some_and(|atom| match unbound(atom, &bound) {
                None => true,
                Some(var) => {
                    missing.get_or_insert(var);
                    false
                }
            })
        });
        let Some(next) = next else {
            let var = missing.expect("a condition is waiting for an argument");
            return Err(RifError::UnboundBuiltinInput { var });
        };
        let atom = waiting[from + next].take().expect("found above");
        bound.append(&mut atom.vars());
        out.push(atom);
        while waiting.get(from).is_some_and(Option::is_none) {
            from += 1;
        }
    }
    Ok((out, bound))
}

/// A variable that has to be bound before `atom` can be evaluated.
fn unbound(atom: &Atom, bound: &BTreeSet<String>) -> Option<String> {
    let Atom::Builtin { op, args } = atom else { return None };
    let missing = |t: &Term| {
        let mut vars = BTreeSet::new();
        t.vars_into(&mut vars);
        vars.into_iter().find(|v| !bound.contains(v))
    };
    match (op, args.as_slice()) {
        // Either argument leads to the other.
        (Builtin::IriString, [iri, text]) => missing(text).and(missing(iri)),
        // The items are found in the list.
        (Builtin::ListContains, [list, _]) => missing(list),
        // The last argument of a function is its result.
        _ => args[..args.len() - usize::from(!op.is_filter())].iter().find_map(missing),
    }
}

/// A function's last argument is its result.
fn check_arity(op: Builtin, got: usize) -> Result<(), RifError> {
    let result = usize::from(!op.is_filter());
    if got.checked_sub(result).is_some_and(|n| op.takes(n)) {
        return Ok(());
    }
    let (min, max) = op.inputs();
    let want = max.filter(|&m| got > m + result).unwrap_or(min);
    Err(RifError::BadBuiltinArity { op, got, want: want + result })
}

//! Joins on blank nodes, where several sources have the patterns.
//!
//! Only one source has a given blank node, so it also has every triple with it. The solutions
//! in which a variable is a blank node are found by asking each source for everything that
//! hangs on this variable at once. In the other solutions the variable has a name that means
//! the same at all sources.

use super::algebra::{certain, exists, joined, parts, scope, with_inner, Vars};
use super::graphs::{quads, uses};
use super::rewrite::{conjuncts, filter, filter_inside, mentions, Want};
use super::{project, Keys, QueryError, Run, Work};
use crate::operators::has_blank;
use crate::Relation;
use oxrdf::{Term, Variable};
use spargebra::algebra::{Expression as E, Function, GraphPattern as G};
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern};
use std::collections::BTreeSet;

/// More than this many variables with blank nodes in one part are left to
/// [`fetch_blanks`](super::Sources::fetch_blanks).
const DEEPEST: usize = 6;

/// A pattern as the join of two parts.
struct Divided {
    /// Everything that hangs on the blank nodes.
    group: Option<G>,
    rest: Option<G>,
}

/// Divide `g` for solutions in which the variables in `blank` are blank nodes of one source.
/// That source has all triples for the solutions of the group.
fn divide(g: &G, blank: &Vars) -> Option<Divided> {
    let bgp = |patterns: Vec<TriplePattern>| {
        (!patterns.is_empty()).then_some(G::Bgp { patterns })
    };
    let (group, rest) = match g {
        G::Bgp { patterns } => {
            let predicate = |t: &TriplePattern| match &t.predicate {
                NamedNodePattern::Variable(v) => blank.contains(v),
                NamedNodePattern::NamedNode(_) => false,
            };
            if patterns.iter().any(predicate) {
                return None;
            }
            let (group, rest) = patterns.iter().cloned().partition(|t| hangs(t, blank));
            (bgp(group), bgp(rest))
        }
        G::Graph {
            name: NamedNodePattern::Variable(v),
            ..
        } if blank.contains(v) => return None,
        G::Graph { name, inner } => {
            let Divided { group, rest } = divide(inner, blank)?;
            let around = |inner: G| G::Graph {
                name: name.clone(),
                inner: Box::new(inner),
            };
            (group.map(around), rest.map(around))
        }
        G::Join { .. } => {
            let (mut groups, mut rests) = (vec![], vec![]);
            for part in joined(g) {
                let Divided { group, rest } = divide(part, blank)?;
                groups.extend(group);
                rests.extend(rest);
            }
            (all(groups), all(rests))
        }
        G::LeftJoin {
            left,
            right,
            expression,
        } => {
            let Divided { group, rest } = divide(left, blank)?;
            let group = group?;
            let bound = certain(&group, false);
            let read = scope(right).into_iter().chain(expression.iter().flat_map(mentions));
            let alone = bound_or_absent(read, &bound, &rest);
            let inner = expression.iter().flat_map(exists).next();
            if !alone || inner.is_some() || !together(right, blank, &bound) {
                return None;
            }
            let group = G::LeftJoin {
                left: Box::new(group),
                right: right.clone(),
                expression: expression.clone(),
            };
            (Some(group), rest)
        }
        G::Minus { left, right } => {
            let Divided { group, rest } = divide(left, blank)?;
            let group = group?;
            let bound = certain(&group, false);
            let alone = bound_or_absent(scope(right), &bound, &rest);
            if !alone || !together(right, blank, &bound) {
                return None;
            }
            let group = G::Minus {
                left: Box::new(group),
                right: right.clone(),
            };
            (Some(group), rest)
        }
        G::Filter { expr, inner } => {
            let Divided { group, rest } = divide(inner, blank)?;
            let (mut inside, mut outside) = (vec![], vec![]);
            for e in conjuncts(expr) {
                let to = |part: &Option<G>, other: &Option<G>| {
                    let bound = part.as_ref().map(|g| certain(g, false));
                    bound.is_some_and(|b| bound_or_absent(mentions(&e), &b, other))
                };
                let whole = |bound: &Vars| exists(&e).iter().all(|g| together(g, blank, bound));
                let bound = group.as_ref().map(|g| certain(g, false)).unwrap_or_default();
                if to(&group, &rest) && whole(&bound) {
                    inside.push(e);
                } else if to(&rest, &group) {
                    outside.push(e);
                } else {
                    return None;
                }
            }
            (group.map(|g| filter(g, inside)), rest.map(|g| filter(g, outside)))
        }
        g if blank.iter().any(|v| uses(g, v.as_str())) => return None,
        g => (None, Some(g.clone())),
    };
    Some(Divided { group, rest })
}

fn all(parts: Vec<G>) -> Option<G> {
    parts.into_iter().reduce(|left, right| G::Join {
        left: Box::new(left),
        right: Box::new(right),
    })
}

/// Whether these variables have the same value in a part that binds `bound` as after the join
/// with `other`.
fn bound_or_absent(
    vars: impl IntoIterator<Item = Variable>,
    bound: &Vars,
    other: &Option<G>,
) -> bool {
    let elsewhere: Vars = other.iter().flat_map(scope).collect();
    vars.into_iter().all(|v| bound.contains(&v) || !elsewhere.contains(&v))
}

/// Whether the pattern has one of these variables where a blank node can be.
fn hangs(t: &TriplePattern, blank: &Vars) -> bool {
    let mut found = false;
    for end in [&t.subject, &t.object] {
        parts(end, &mut |t| {
            found |= matches!(t, TermPattern::Variable(v) if blank.contains(v));
        });
    }
    found
}

/// Whether the source of the blank nodes has all triples for an operand of a pattern that binds
/// `bound`: each triple pattern has one of the blank nodes.
fn together(g: &G, blank: &Vars, bound: &Vars) -> bool {
    let here: Vars = blank.intersection(bound).cloned().collect();
    let inside = |g: &G, left: &G| {
        let bound = here.intersection(&certain(left, false)).cloned().collect();
        together(g, &here, &bound)
    };
    match g {
        G::Bgp { patterns } => patterns.iter().all(|t| hangs(t, &here)),
        G::Join { left, right } | G::Union { left, right } => {
            together(left, blank, bound) && together(right, blank, bound)
        }
        G::Minus { left, right } => together(left, blank, bound) && inside(right, left),
        G::LeftJoin {
            left,
            right,
            expression,
        } => {
            let plain = expression.iter().flat_map(exists).next().is_none();
            plain && together(left, blank, bound) && inside(right, left)
        }
        G::Filter { expr, inner } => {
            together(inner, blank, bound) && exists(expr).into_iter().all(|g| inside(g, inner))
        }
        G::Graph { inner, .. } => together(inner, blank, bound),
        G::Values { .. } => true,
        _ => false,
    }
}

/// The part of `g` that has a triple for each of its patterns in every solution.
fn main(g: &G) -> G {
    match g {
        G::LeftJoin { left, .. } | G::Minus { left, .. } => main(left),
        G::Filter { inner, .. } => main(inner),
        G::Graph { inner, .. } => with_inner(g, main(inner)),
        G::Join { left, right } => G::Join {
            left: Box::new(main(left)),
            right: Box::new(main(right)),
        },
        g => g.clone(),
    }
}

fn is_blank(v: &Variable) -> E {
    E::FunctionCall(Function::IsBlank, vec![v.clone().into()])
}

/// The operators `Slice`, `Project`, `OrderBy` and `Distinct` around a pattern, from the outside
/// in, and that pattern.
pub(super) fn modifiers(mut g: &G) -> (Vec<&G>, &G) {
    let mut around = Vec::new();
    while let G::Slice { inner, .. }
    | G::Project { inner, .. }
    | G::OrderBy { inner, .. }
    | G::Distinct { inner }
    | G::Reduced { inner } = g
    {
        around.push(g);
        g = inner;
    }
    (around, g)
}

/// All rows of these tables.
fn stack(tables: Vec<Relation>) -> Relation {
    let mut vars: Vec<String> = Vec::new();
    for v in tables.iter().flat_map(|t| &t.vars) {
        if !vars.contains(v) {
            vars.push(v.clone());
        }
    }
    let mut rows = Vec::new();
    for table in tables {
        let at = |v: &String| table.vars.iter().position(|w| w == v);
        let columns: Vec<Option<usize>> = vars.iter().map(at).collect();
        let row = |row: Vec<Option<Term>>| columns.iter().map(|i| row[(*i)?].clone()).collect();
        rows.extend(table.rows.into_iter().map(row));
    }
    Relation { vars, rows }
}

impl<W: Work> Run<'_, W> {
    /// The variables that are blank nodes in some of the solutions and join them with `other`,
    /// where the sources of these nodes can have triples for that. To compare the nodes, it
    /// takes [`apart`](Self::apart).
    pub(super) fn joined_blanks(&self, solutions: &Relation, other: &G) -> Vec<Variable> {
        if self.sources.own.is_some() {
            return vec![];
        }
        // A triple term with a blank node is none itself.
        let mut origins = super::origins(solutions);
        origins.retain(|v, _| {
            let column = solutions.vars.iter().position(|w| w == v.as_str());
            let blank = |row: &Vec<_>| column.is_some_and(|i| matches!(row[i], Some(Term::BlankNode(_))));
            solutions.rows.iter().any(blank)
        });
        let mut met = BTreeSet::new();
        quads(other, &self.place(), &mut |place, t| {
            let sources = self.sources.at(place, t);
            for (v, from) in &origins {
                if hangs(t, &Vars::from([v.clone()]))
                    && sources.iter().any(|c| from.iter().any(|(_, source)| *source == c.source))
                {
                    met.insert(v.clone());
                }
            }
        });
        met.into_iter().collect()
    }

    /// The solutions of `g` if a join in it needs blank nodes of several answers for one of
    /// `vars`: those in which the variable is a blank node come from each source as a whole. If
    /// `g` can't be divided like that, there is no result.
    pub(super) fn apart(
        &mut self,
        g: &G,
        vars: &[Variable],
        keys: Option<&Keys>,
    ) -> Result<Option<Relation>, QueryError> {
        if self.sources.own.is_some() || self.divided >= DEEPEST {
            return Ok(None);
        }
        let (around, core) = modifiers(g);
        let bound = certain(core, false);
        let can = |v: &&Variable| {
            let blank = Vars::from([(*v).clone()]);
            bound.contains(v) && divide(core, &blank).is_some_and(|d| d.group.is_some())
        };
        let Some(v) = vars.iter().find(can) else {
            return Ok(None);
        };
        self.divided += 1;
        let result = self.divided_at(&around, core, v, keys);
        self.divided -= 1;
        result.map(Some)
    }

    fn divided_at(
        &mut self,
        around: &[&G],
        core: &G,
        v: &Variable,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        let start = Want::all(around.first().copied().unwrap_or(core));
        let want = around.iter().fold(start, |want, g| want.inside(g));
        let ordered = around.iter().any(|g| matches!(g, G::OrderBy { .. }));
        // Each half needs no more solutions than the whole.
        let mut end = None;
        for g in around {
            if let G::Slice { start, length, .. } = g {
                end = length.map(|n| n.saturating_add(*start));
            }
        }
        let end = end.filter(|_| !ordered);
        let first = |g: G| {
            around.iter().rev().fold(g, |g, outer| match (outer, end) {
                (G::Slice { .. }, _) => G::Slice {
                    inner: Box::new(g),
                    start: 0,
                    length: end,
                },
                _ => with_inner(outer, g),
            })
        };
        let first: Option<&dyn Fn(G) -> G> = if end.is_some() { Some(&first) } else { None };
        let blank = Vars::from([v.clone()]);
        let mut found = self.with_blanks(&want, core, &blank, keys, first)?;
        if let Some(first) = first {
            // Several sources can have the same first solutions after a DISTINCT.
            let table = self.table(found);
            found = self.run(first(table))?;
        }
        let mut tables = vec![found];
        if end.is_none_or(|n| tables[0].rows.len() < n) {
            let test = E::Not(Box::new(is_blank(v)));
            let named = filter(core.clone(), vec![test]);
            tables.push(match first {
                Some(first) => {
                    let named = first(named);
                    self.solve_for(&Want::all(&named), &named, None)?
                }
                None => self.solve_for(&want, &named, keys)?,
            });
        }
        let mut tree = self.table(stack(tables));
        for g in around.iter().rev() {
            tree = with_inner(g, tree);
        }
        self.run(tree)
    }

    /// The solutions of `g` in which all variables in `blank` are blank nodes of one source.
    /// `first` are the modifiers around `g` if they can leave out solutions here.
    fn with_blanks(
        &mut self,
        want: &Want,
        g: &G,
        blank: &Vars,
        keys: Option<&Keys>,
        first: Option<&dyn Fn(G) -> G>,
    ) -> Result<Relation, QueryError> {
        let parts = divide(g, blank).and_then(|d| Some((d.group?, d.rest)));
        let (group, rest) = parts.ok_or(QueryError::BlankNode)?;
        if blank.len() > DEEPEST || !blank.is_subset(&certain(&group, false)) {
            return Err(QueryError::BlankNode);
        }
        let Some(rest) = rest else {
            return self.each_alone(want, &group, blank, keys, first);
        };
        let mut want = want.clone();
        let there = scope(&rest);
        let shared = scope(&group).into_iter().filter(|v| there.contains(v));
        let shared: Vec<Variable> = shared.collect();
        want.vars.extend(shared.iter().cloned());
        // The smaller part goes first, and the other one is asked for what agrees with it.
        let rest_first = !shared.is_empty() && self.size(&rest) < self.size(&group);
        let mut found = if rest_first {
            self.solve_for(&want, &rest, keys)?
        } else {
            self.each_alone(&want, &group, blank, keys, None)?
        };
        // If a shared variable is a blank node as well, more patterns belong to the group.
        let mut tables = Vec::new();
        let mut g = g.clone();
        for v in &shared {
            let Some(column) = found.vars.iter().position(|w| w == v.as_str()) else {
                continue;
            };
            let blank_there = |row: &Vec<_>| matches!(row[column], Some(Term::BlankNode(_)));
            // A filter can't find the triple terms with a blank node in every source.
            let nested = |row: &Vec<Option<Term>>| row[column].as_ref().is_some_and(has_blank);
            if found.rows.iter().any(|row| nested(row) && !blank_there(row)) {
                return Err(QueryError::BlankNode);
            }
            if found.rows.iter().any(blank_there) {
                let mut more = blank.clone();
                more.insert(v.clone());
                tables.push(self.with_blanks(&want, &g, &more, keys, None)?);
                found.rows.retain(|row| !blank_there(row));
                g = filter(g, vec![E::Not(Box::new(is_blank(v)))]);
            }
        }
        if found.rows.is_empty() {
            if tables.is_empty() {
                tables.push(project(found, &scope(&g)));
            }
        } else {
            let first = if rest_first { &rest } else { &group };
            let nodes = certain(first, true);
            let other = if rest_first { scope(&group) } else { there };
            let next = Keys::of(self.sources, &found, nodes).and_then(|k| k.on(&other));
            let next = next.as_ref().or(keys);
            let second = if rest_first {
                self.each_alone(&want, &group, blank, next, None)?
            } else {
                self.solve_for(&want, &rest, next)?
            };
            let tree = G::Join {
                left: Box::new(self.table(found)),
                right: Box::new(self.table(second)),
            };
            want.set = false;
            tables.push(self.run(want.of(&tree))?);
        }
        Ok(stack(tables))
    }

    /// Ask each source for the solutions of `group` in which these variables are blank nodes.
    fn each_alone(
        &mut self,
        want: &Want,
        group: &G,
        blank: &Vars,
        keys: Option<&Keys>,
        first: Option<&dyn Fn(G) -> G>,
    ) -> Result<Relation, QueryError> {
        let mut sources: Option<BTreeSet<usize>> = None;
        quads(&main(group), &self.place(), &mut |place, t| {
            let here = self.sources.at(place, t).into_iter().map(|c| c.source).collect();
            sources = Some(match sources.take() {
                Some(known) => known.intersection(&here).copied().collect(),
                None => here,
            });
        });
        let sources: Vec<usize> = sources.unwrap_or_default().into_iter().collect();
        let tests: Vec<E> = blank.iter().map(is_blank).collect();
        let all = filter(group.clone(), tests.clone());
        let inside = match &all {
            G::Filter { expr, inner } => filter_inside(expr, inner),
            _ => None,
        };
        let all = inside.unwrap_or(all);
        let part = match first {
            Some(first) => first(all.clone()),
            None => want.of(&all),
        };
        if sources.is_empty() {
            return Ok(Relation {
                vars: scope(&part).into_iter().map(Variable::into_string).collect(),
                rows: vec![],
            });
        }
        let keys = keys.filter(|_| first.is_none());
        let keys = keys.and_then(|k| k.on(&certain(group, false)));
        let size = self.size(group);
        if sources.iter().all(|source| self.able(*source, &part)) {
            return self.ask_apart(&sources, &part, size, keys.as_ref());
        }
        // A source that evaluates no FILTER can still join.
        let (mut tests, mut plain) = (tests, group);
        while let G::Filter { expr, inner } = plain {
            tests.extend(conjuncts(expr));
            plain = inner;
        }
        let lookup = tests.iter().any(|e| !exists(e).is_empty());
        if lookup || !sources.iter().all(|source| self.able(*source, plain)) {
            return Err(QueryError::BlankNode);
        }
        let found = self.ask_apart(&sources, plain, size, keys.as_ref())?;
        let table = self.table(found);
        let tree = filter(table, tests);
        self.run(match first {
            Some(first) => first(tree),
            None => want.of(&tree),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::algebra::tests::{pattern, vars};
    use super::*;

    /// The patterns that hang on `?a`, and the others.
    #[test]
    fn what_hangs_on_a_blank_node() {
        for (text, parts) in [
            ("?a :p ?b . ?c :q ?a . ?b :r ?c", Some(("?a :p ?b . ?c :q ?a", "?b :r ?c"))),
            ("?a :p ?b", Some(("?a :p ?b", ""))),
            ("?b :p ?c", Some(("", "?b :p ?c"))),
            (
                "GRAPH :g { ?a :p ?b . ?b :r ?c }",
                Some(("GRAPH :g { ?a :p ?b }", "GRAPH :g { ?b :r ?c }")),
            ),
            ("GRAPH ?g { ?a :p ?b }", Some(("GRAPH ?g { ?a :p ?b }", ""))),
            (
                "{ ?a :p ?b } { ?b :r ?c } { ?a :q ?c } { ?c :s ?d }",
                Some(("{ ?a :p ?b } { ?a :q ?c }", "{ ?b :r ?c } { ?c :s ?d }")),
            ),
            ("?a :p ?b VALUES ?b { 1 }", Some(("?a :p ?b", "VALUES ?b { 1 }"))),
            (
                "?a :p ?b . ?b :r ?c OPTIONAL { ?a :q ?d }",
                Some(("?a :p ?b OPTIONAL { ?a :q ?d }", "?b :r ?c")),
            ),
            (
                "?a :p ?b . ?b :r ?c MINUS { ?a :q ?d }",
                Some(("?a :p ?b MINUS { ?a :q ?d }", "?b :r ?c")),
            ),
            (
                "?a :p ?b . ?b :r ?c FILTER(?b > 1) FILTER(?c > 2)",
                Some(("?a :p ?b FILTER(?b > 1)", "?b :r ?c FILTER(?c > 2)")),
            ),
            (
                "?a :p ?b . ?b :r ?c FILTER EXISTS { ?a :q ?b }",
                Some(("?a :p ?b FILTER EXISTS { ?a :q ?b }", "?b :r ?c")),
            ),
            // A blank node is no predicate, and no name of a graph.
            ("?b ?a ?c", None),
            ("GRAPH ?a { ?b :p ?c }", None),
            ("?a :p ?b VALUES ?a { 1 }", None),
            // This reads a variable of both parts.
            ("?a :p ?b . ?b :r ?c OPTIONAL { ?a :q ?c }", None),
            ("?a :p ?b . ?b :r ?c MINUS { ?a :q ?c }", None),
            ("?a :p ?b . ?b :r ?c FILTER(?a != ?c)", None),
            ("?a :p ?b . ?b :r ?c FILTER EXISTS { ?a :q ?c }", None),
            // Another source can have this triple.
            ("?a :p ?b . ?b :r ?c OPTIONAL { ?d :q ?e }", None),
            ("?a :p ?b . ?b :r ?c MINUS { ?b :q ?e }", None),
            ("?a :p ?b . ?b :r ?c OPTIONAL { ?a :q ?d FILTER EXISTS { ?a :s ?d } }", None),
        ] {
            let part = |text: &str| (!text.is_empty()).then(|| pattern(text));
            let found = divide(&pattern(text), &vars("a")).map(|d| (d.group, d.rest));
            assert_eq!(found, parts.map(|(group, rest)| (part(group), part(rest))), "{text}");
        }
    }

    /// `?a` is a blank node, so its source has all triples with it.
    #[test]
    fn operands_that_one_source_answers() {
        for (text, expected) in [
            ("?a :p ?b", true),
            ("?b :p ?c", false),
            ("{ ?a :p ?b } { ?a :q ?c }", true),
            ("{ ?a :p ?b } { ?b :q ?c }", false),
            ("{ ?b :p ?c } { ?a :q ?c }", false),
            ("{ ?a :p ?b } UNION { ?a :q ?b }", true),
            ("{ ?a :p ?b } UNION { ?b :q ?c }", false),
            ("?a :p ?b MINUS { ?a :q ?c }", true),
            ("?a :p ?b MINUS { ?b :q ?c }", false),
            ("?b :p ?c MINUS { ?a :q ?c }", false),
            ("?a :p ?b OPTIONAL { ?a :q ?c }", true),
            ("?a :p ?b OPTIONAL { ?b :q ?c }", false),
            ("?a :p ?b OPTIONAL { ?a :q ?c FILTER EXISTS { ?a :r ?c } }", false),
            ("?a :p ?b FILTER EXISTS { ?a :q ?c }", true),
            ("?a :p ?b FILTER EXISTS { ?b :q ?c }", false),
            ("?b :p ?c FILTER EXISTS { ?a :q ?c }", false),
            ("?a :p ?b FILTER(?b > 1)", true),
            ("GRAPH ?g { ?a :p ?b }", true),
            ("GRAPH ?g { ?b :p ?c }", false),
            ("VALUES ?b { 1 }", true),
            ("?a :p+ ?b", false),
        ] {
            assert_eq!(together(&pattern(text), &vars("a"), &vars("a")), expected, "{text}");
        }
        assert!(!together(&pattern("?a :p ?b"), &vars("a"), &vars("b")));
    }
}

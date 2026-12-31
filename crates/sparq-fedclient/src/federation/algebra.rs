//! What the federation needs to know about a graph pattern without evaluating it.

use super::graphs::{needs, spread};
use oxrdf::{BlankNode, Variable};
use spargebra::algebra::{
    AggregateExpression, Expression as E, Function, GraphPattern as G, OrderExpression,
    PropertyPathExpression as P,
};
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern};
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) type Vars = BTreeSet<Variable>;

/// The graph patterns directly inside `g`, without those in its expressions.
pub(super) fn children(g: &G) -> Vec<&G> {
    match g {
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => vec![],
        G::Join { left, right }
        | G::LeftJoin { left, right, .. }
        | G::Lateral { left, right }
        | G::Union { left, right }
        | G::Minus { left, right } => vec![left, right],
        G::Filter { inner, .. }
        | G::Graph { inner, .. }
        | G::Extend { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. }
        | G::Group { inner, .. }
        | G::Service { inner, .. } => vec![inner],
    }
}

/// The expressions directly in `g`.
pub(super) fn expressions(g: &G) -> Vec<&E> {
    match g {
        G::LeftJoin {
            expression: Some(e),
            ..
        }
        | G::Filter { expr: e, .. }
        | G::Extend { expression: e, .. } => vec![e],
        G::OrderBy { expression, .. } => expression
            .iter()
            .map(|(OrderExpression::Asc(e) | OrderExpression::Desc(e))| e)
            .collect(),
        G::Group { aggregates, .. } => aggregates
            .iter()
            .filter_map(|(_, a)| match a {
                AggregateExpression::FunctionCall { expr, .. } => Some(expr),
                AggregateExpression::CountSolutions { .. } => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// The expressions directly inside `e`.
pub(super) fn operands(e: &E) -> Vec<&E> {
    match e {
        E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) | E::Exists(_) => vec![],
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
        | E::Divide(a, b) => vec![a, b],
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => vec![a],
        E::If(a, b, c) => vec![a, b, c],
        E::In(a, list) => std::iter::once(&**a).chain(list).collect(),
        E::Coalesce(list) | E::FunctionCall(_, list) => list.iter().collect(),
    }
}

/// The patterns of the EXISTS in `e`.
pub(super) fn exists(e: &E) -> Vec<&G> {
    match e {
        E::Exists(g) => vec![g],
        e => operands(e).into_iter().flat_map(exists).collect(),
    }
}

/// The variables that `e` reads, apart from those in an EXISTS.
pub(super) fn reads(e: &E) -> Vars {
    match e {
        E::Variable(v) | E::Bound(v) => Vars::from([v.clone()]),
        e => operands(e).into_iter().flat_map(reads).collect(),
    }
}

/// Whether two evaluations of `e` give the same value, at every source.
pub(super) fn repeatable(e: &E) -> bool {
    use Function as F;
    let volatile = matches!(
        e,
        E::FunctionCall(
            F::Rand | F::Uuid | F::StrUuid | F::BNode | F::Now | F::Custom(_),
            _
        )
    );
    !volatile && operands(e).into_iter().all(repeatable)
}

/// Call `f` for `g` and every pattern inside it, also those of EXISTS.
pub(super) fn walk<'a>(g: &'a G, f: &mut impl FnMut(&'a G)) {
    let mut todo = vec![g];
    while let Some(g) = todo.pop() {
        f(g);
        todo.extend(children(g));
        todo.extend(expressions(g).into_iter().flat_map(exists));
    }
}

/// Whether `g` means the same at every endpoint: SPARQL 1.1 without SERVICE and functions that
/// give another value each time. A GRAPH must need a triple, because which graphs exist depends
/// on the source.
pub(super) fn portable(g: &G) -> bool {
    let mut ok = true;
    walk(g, &mut |g| {
        ok &= !matches!(g, G::Service { .. } | G::Lateral { .. })
            && !matches!(g, G::Graph { inner, .. } if needs(inner).is_none())
            && expressions(g).into_iter().all(repeatable)
            && !matches!(g, G::Group { aggregates, .. } if aggregates.iter().any(|(_, a)| {
                matches!(a, AggregateExpression::FunctionCall {
                    name: spargebra::algebra::AggregateFunction::Custom(_), ..
                })
            }))
    });
    ok
}

/// The variables that a solution of `g` can bind, in the order of their first use.
pub(super) fn scope(g: &G) -> Vec<Variable> {
    let mut out = Vec::new();
    g.on_in_scope_variable(|v| {
        if !out.contains(v) {
            out.push(v.clone());
        }
    });
    out
}

/// `SELECT` all variables of `g`.
pub(super) fn all_of(g: G) -> G {
    if matches!(g, G::Project { .. }) {
        return g;
    }
    let variables = scope(&g);
    G::Project {
        inner: Box::new(g),
        variables,
    }
}

/// `g` joined with `table`, which binds `vars`, as deep inside as that means the same.
pub(super) fn restrict(g: &G, table: &G, vars: &Vars) -> G {
    let binds = |g: &G| vars.is_subset(&certain(g, false));
    let mut out = g.clone();
    let targets: Vec<&mut Box<G>> = match &mut out {
        G::Union { left, right } => vec![left, right],
        G::LeftJoin { left, .. } | G::Minus { left, .. } => vec![left],
        G::Filter { inner, .. }
        | G::Extend { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Group { inner, .. } => vec![inner],
        _ => vec![],
    };
    if !targets.is_empty() && targets.iter().all(|t| binds(t)) && binds(g) {
        for target in targets {
            **target = restrict(target, table, vars);
        }
        return out;
    }
    G::Join {
        left: Box::new(table.clone()),
        right: Box::new(out),
    }
}

fn node_vars(ends: [&TermPattern; 2]) -> Vars {
    let var = |t: &TermPattern| match t {
        TermPattern::Variable(v) => Some(v.clone()),
        _ => None,
    };
    ends.into_iter().filter_map(var).collect()
}

/// The variables that every solution of `g` binds. With `nodes`, only those that a triple of
/// the pattern binds as its subject or object, directly or along a path from there.
pub(super) fn certain(g: &G, nodes: bool) -> Vars {
    let of = |g| certain(g, nodes);
    match g {
        G::Bgp { patterns } if nodes => patterns
            .iter()
            .flat_map(|t| node_vars([&t.subject, &t.object]))
            .collect(),
        G::Bgp { .. } => scope(g).into_iter().collect(),
        G::Path { path, .. } if nodes && nullable(path) => Vars::new(),
        G::Path {
            subject, object, ..
        } => node_vars([subject, object]),
        G::Join { left, right } | G::Lateral { left, right } => {
            let mut vars: Vars = of(left).union(&of(right)).cloned().collect();
            if !nodes {
                return vars;
            }
            let parts = joined(g);
            loop {
                let known = vars.len();
                for part in &parts {
                    if let G::Path {
                        subject, object, ..
                    } = part
                    {
                        let ends = node_vars([subject, object]);
                        if !ends.is_disjoint(&vars) {
                            vars.extend(ends);
                        }
                    }
                }
                if vars.len() == known {
                    return vars;
                }
            }
        }
        G::Union { left, right } => of(left).intersection(&of(right)).cloned().collect(),
        G::LeftJoin { left, .. } | G::Minus { left, .. } => of(left),
        G::Values {
            variables,
            bindings,
        } => variables
            .iter()
            .enumerate()
            .filter(|(i, _)| !nodes && bindings.iter().all(|row| row[*i].is_some()))
            .map(|(_, v)| v.clone())
            .collect(),
        G::Project { inner, variables }
        | G::Group {
            inner, variables, ..
        } => {
            let inner = of(inner);
            let kept = variables.iter().filter(|v| inner.contains(v));
            kept.cloned().collect()
        }
        G::Service { silent: true, .. } => Vars::new(),
        // The nodes of another graph need not be nodes of this one.
        G::Graph { .. } | G::Service { .. } if nodes => Vars::new(),
        G::Graph { name, inner } => {
            let mut vars = of(inner);
            if let NamedNodePattern::Variable(v) = name {
                vars.insert(v.clone());
            }
            vars
        }
        G::Service { inner, .. }
        | G::Filter { inner, .. }
        | G::Extend { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. } => of(inner),
    }
}

/// The parts of a join.
pub(super) fn joined(g: &G) -> Vec<&G> {
    match g {
        G::Join { left, right } => [joined(left), joined(right)].concat(),
        g => vec![g],
    }
}

/// Whether the path has solutions of length zero.
pub(super) fn nullable(p: &P) -> bool {
    match p {
        P::NamedNode(_) | P::NegatedPropertySet(_) => false,
        P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
        P::Reverse(p) | P::OneOrMore(p) => nullable(p),
        P::Sequence(a, b) => nullable(a) && nullable(b),
        P::Alternative(a, b) => nullable(a) || nullable(b),
    }
}

/// Whether each path in `g` that can have length zero has an end that is a constant or bound by
/// a triple. Then nodes that are in no triple of the pattern don't change its solutions, and a
/// source that has all its triples gives the answer of the merged data. `bound` are the
/// variables that the patterns around `g` bind.
pub(super) fn anchored(g: &G, bound: &Vars) -> bool {
    let with = |other: &G| bound.union(&certain(other, true)).cloned().collect::<Vars>();
    let inside = |outer: &G| {
        let bound = with(outer);
        let expressions = expressions(g).into_iter().flat_map(exists);
        expressions.into_iter().all(|e| anchored(e, &bound))
    };
    match g {
        G::Path {
            subject,
            path,
            object,
        } => {
            let ends = node_vars([subject, object]);
            !nullable(path) || ends.len() < 2 && !loops(subject, object) || !ends.is_disjoint(bound)
        }
        G::Join { left, right } => anchored(left, &with(g)) && anchored(right, &with(g)),
        G::LeftJoin { left, right, .. } => {
            anchored(left, bound) && anchored(right, &with(left)) && inside(left)
        }
        G::Minus { left, right } => anchored(left, bound) && anchored(right, &with(left)),
        G::Graph { inner, .. } => anchored(inner, &Vars::new()),
        // One source has all of it.
        G::Service { .. } => true,
        G::Slice { inner, .. } | G::Group { inner, .. } => {
            anchored(inner, &Vars::new()) && inside(inner)
        }
        G::Project { inner, variables } => {
            let kept = bound.iter().filter(|v| variables.contains(v));
            anchored(inner, &kept.cloned().collect())
        }
        g => children(g).into_iter().all(|c| anchored(c, bound) && inside(c)),
    }
}

/// Whether both ends are the same variable.
fn loops(subject: &TermPattern, object: &TermPattern) -> bool {
    matches!((subject, object), (TermPattern::Variable(s), TermPattern::Variable(o)) if s == o)
}

/// Change `g` from the inside out: `pattern` gets each pattern and `value` each expression.
fn edit(g: &mut G, pattern: &mut dyn FnMut(&mut G), value: &mut dyn FnMut(&mut E)) {
    match g {
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => {}
        G::Join { left, right }
        | G::Lateral { left, right }
        | G::Union { left, right }
        | G::Minus { left, right } => {
            edit(left, pattern, value);
            edit(right, pattern, value);
        }
        G::LeftJoin {
            left,
            right,
            expression,
        } => {
            edit(left, pattern, value);
            edit(right, pattern, value);
            if let Some(e) = expression {
                edit_value(e, pattern, value);
            }
        }
        G::Filter { expr: e, inner }
        | G::Extend {
            expression: e,
            inner,
            ..
        } => {
            edit(inner, pattern, value);
            edit_value(e, pattern, value);
        }
        G::OrderBy { inner, expression } => {
            edit(inner, pattern, value);
            for OrderExpression::Asc(e) | OrderExpression::Desc(e) in expression {
                edit_value(e, pattern, value);
            }
        }
        G::Group {
            inner, aggregates, ..
        } => {
            edit(inner, pattern, value);
            for (_, a) in aggregates {
                if let AggregateExpression::FunctionCall { expr, .. } = a {
                    edit_value(expr, pattern, value);
                }
            }
        }
        G::Graph { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. }
        | G::Service { inner, .. } => edit(inner, pattern, value),
    }
    pattern(g);
}

fn edit_value(e: &mut E, pattern: &mut dyn FnMut(&mut G), value: &mut dyn FnMut(&mut E)) {
    match e {
        E::Exists(g) => edit(g, pattern, value),
        E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => {}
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
            edit_value(a, pattern, value);
            edit_value(b, pattern, value);
        }
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => edit_value(a, pattern, value),
        E::If(a, b, c) => {
            for e in [a, b, c] {
                edit_value(e, pattern, value);
            }
        }
        E::In(a, list) => {
            edit_value(a, pattern, value);
            list.iter_mut().for_each(|e| edit_value(e, pattern, value));
        }
        E::Coalesce(list) | E::FunctionCall(_, list) => {
            list.iter_mut().for_each(|e| edit_value(e, pattern, value));
        }
    }
    value(e);
}

/// Replace NOW() by one time, because the parts of the query are evaluated one after the other.
pub(super) fn set_time(g: &mut G, now: &oxrdf::Literal) {
    edit(g, &mut |_| {}, &mut |e| {
        if matches!(e, E::FunctionCall(Function::Now, _)) {
            *e = now.clone().into();
        }
    });
}

/// Move each `GRAPH ?variable` to the triple patterns in it, where that means the same.
pub(super) fn spread_graphs(g: &mut G) {
    let mut pattern = |g: &mut G| {
        if let G::Graph {
            name: NamedNodePattern::Variable(v),
            inner,
        } = g
        {
            if let Some(new) = spread(v, inner) {
                *g = new;
            }
        }
    };
    edit(g, &mut pattern, &mut |_| {});
}

/// Turn the blank nodes of paths, those that several patterns share, and those of patterns with
/// triple terms into variables: the parser writes the middle of a path such as `:p/:q*` as a
/// blank node. The patterns can go to different sources, and only a variable can join them.
/// COUNT(DISTINCT *) keeps ignoring these variables.
pub(super) fn name_shared_blanks(g: &mut G) {
    let mut uses: HashMap<BlankNode, usize> = HashMap::new();
    walk(g, &mut |g| match g {
        G::Bgp { patterns } => {
            for t in patterns {
                let mut blanks: HashSet<&BlankNode> = HashSet::new();
                for end in [&t.subject, &t.object] {
                    parts(end, &mut |t| blanks.extend(blank(t)));
                }
                for b in blanks {
                    *uses.entry(b.clone()).or_default() += if has_term(t) { 2 } else { 1 };
                }
            }
        }
        G::Path {
            subject, object, ..
        } => {
            for b in [subject, object].into_iter().filter_map(blank) {
                *uses.entry(b.clone()).or_default() += 2;
            }
        }
        _ => {}
    });
    uses.retain(|_, n| *n > 1);
    if uses.is_empty() {
        return;
    }
    let mut prefix = "__middle".to_owned();
    while g.to_string().contains(&prefix) {
        prefix.push('_');
    }
    let names: HashMap<BlankNode, Variable> = uses
        .into_keys()
        .enumerate()
        .map(|(i, b)| (b, Variable::new_unchecked(format!("{prefix}{i}"))))
        .collect();
    let rename = |t: &mut TermPattern| {
        *t = with_parts(t, &|t| Some(names.get(blank(t)?)?.clone().into()));
    };
    let mut pattern = |g: &mut G| match g {
        G::Bgp { patterns } => {
            for t in patterns {
                rename(&mut t.subject);
                rename(&mut t.object);
            }
        }
        G::Path {
            subject, object, ..
        } => {
            rename(subject);
            rename(object);
        }
        G::Group {
            inner, aggregates, ..
        } => {
            let all = AggregateExpression::CountSolutions { distinct: true };
            let mut variables = scope(inner);
            let before = variables.len();
            variables.retain(|v| !v.as_str().starts_with(&prefix));
            if variables.len() < before && aggregates.iter().any(|(_, a)| *a == all) {
                if variables.is_empty() {
                    // Without a column, a request would say `SELECT *`.
                    variables.push(Variable::new_unchecked("__none"));
                }
                let all = std::mem::take(&mut **inner);
                **inner = G::Project {
                    inner: Box::new(all),
                    variables,
                };
            }
        }
        _ => {}
    };
    edit(g, &mut pattern, &mut |_| {});
}

/// Call `f` with `t` and everything inside a triple term.
pub(super) fn parts<'a>(t: &'a TermPattern, f: &mut impl FnMut(&'a TermPattern)) {
    f(t);
    if let TermPattern::Triple(t) = t {
        parts(&t.subject, f);
        parts(&t.object, f);
    }
}

/// `t` with the terms that `new` has something else for replaced, also inside a triple term.
pub(super) fn with_parts(
    t: &TermPattern,
    new: &impl Fn(&TermPattern) -> Option<TermPattern>,
) -> TermPattern {
    match (new(t), t) {
        (Some(t), _) => t,
        (None, TermPattern::Triple(t)) => TermPattern::Triple(Box::new(TriplePattern {
            subject: with_parts(&t.subject, new),
            predicate: t.predicate.clone(),
            object: with_parts(&t.object, new),
        })),
        (None, t) => t.clone(),
    }
}

/// Whether the pattern has a triple term, which the planner doesn't know.
pub(super) fn has_term(t: &TriplePattern) -> bool {
    let triple = |t: &TermPattern| matches!(t, TermPattern::Triple(_));
    triple(&t.subject) || triple(&t.object)
}

/// A basic graph pattern with triple terms, also in a `GRAPH ?variable`, as a join: each pattern
/// with a triple term is a part of its own.
pub(super) fn split_terms(g: &G) -> Option<G> {
    match g {
        G::Bgp { patterns } if patterns.len() > 1 && patterns.iter().any(has_term) => {
            let (apart, plain): (Vec<_>, Vec<_>) = patterns.iter().cloned().partition(has_term);
            let plain = (!plain.is_empty()).then_some(plain);
            let all = plain.into_iter().chain(apart.into_iter().map(|t| vec![t]));
            all.map(|patterns| G::Bgp { patterns }).reduce(|left, right| G::Join {
                left: Box::new(left),
                right: Box::new(right),
            })
        }
        G::Graph {
            name: name @ NamedNodePattern::Variable(_),
            inner,
        } => {
            let mut out = split_terms(inner)?;
            edit(
                &mut out,
                &mut |g| {
                    if matches!(g, G::Bgp { .. }) {
                        *g = G::Graph {
                            name: name.clone(),
                            inner: Box::new(std::mem::take(g)),
                        };
                    }
                },
                &mut |_| {},
            );
            Some(out)
        }
        _ => None,
    }
}

/// The only pattern of `g` if that has a triple term, in a GRAPH if there is one, and with the
/// filters around it that every source can apply.
pub(super) fn one_term(g: &G) -> Option<(Option<&NamedNodePattern>, &TriplePattern, bool)> {
    match g {
        G::Bgp { patterns } => match &patterns[..] {
            [t] if has_term(t) => Some((None, t, false)),
            _ => None,
        },
        G::Graph {
            name: name @ NamedNodePattern::Variable(_),
            inner,
        } if matches!(**inner, G::Bgp { .. }) => {
            one_term(inner).map(|(_, t, filter)| (Some(name), t, filter))
        }
        G::Filter { expr, inner } if repeatable(expr) && exists(expr).is_empty() => {
            one_term(inner).map(|(name, t, _)| (name, t, true))
        }
        _ => None,
    }
}

fn blank(t: &TermPattern) -> Option<&BlankNode> {
    match t {
        TermPattern::BlankNode(b) => Some(b),
        _ => None,
    }
}

/// The modifier or operator `outer` around another pattern.
pub(super) fn with_inner(outer: &G, new: G) -> G {
    let mut out = outer.clone();
    if let G::Slice { inner, .. }
    | G::Graph { inner, .. }
    | G::Filter { inner, .. }
    | G::Extend { inner, .. }
    | G::OrderBy { inner, .. }
    | G::Project { inner, .. }
    | G::Distinct { inner }
    | G::Reduced { inner }
    | G::Group { inner, .. } = &mut out
    {
        **inner = new;
    }
    out
}

/// The predicates in a path, and a variable if it excludes predicates.
pub(super) fn predicates(p: &P) -> Vec<NamedNodePattern> {
    match p {
        P::NamedNode(n) => vec![n.clone().into()],
        P::NegatedPropertySet(_) => vec![Variable::new_unchecked("p").into()],
        P::ZeroOrMore(p) | P::ZeroOrOne(p) | P::Reverse(p) | P::OneOrMore(p) => predicates(p),
        P::Sequence(a, b) | P::Alternative(a, b) => [predicates(a), predicates(b)].concat(),
    }
}

/// `?s <predicate> ?o`
pub(super) fn step(predicate: NamedNodePattern) -> TriplePattern {
    TriplePattern {
        subject: Variable::new_unchecked("s").into(),
        predicate,
        object: Variable::new_unchecked("o").into(),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use oxrdf::Literal;
    use spargebra::{Query, SparqlParser};

    /// The pattern of a query for all of `text`, without the SELECT.
    pub fn pattern(text: &str) -> G {
        match query(&format!("SELECT * {{ {text} }}")) {
            G::Project { inner, .. } => *inner,
            g => panic!("{g}"),
        }
    }

    pub fn query(text: &str) -> G {
        let query = SparqlParser::new().parse_query(&format!("PREFIX : <urn:> {text}"));
        match query.unwrap_or_else(|e| panic!("{text}: {e}")) {
            Query::Select { pattern, .. } => pattern,
            query => panic!("{query}"),
        }
    }

    pub fn vars(names: &str) -> Vars {
        names.split_whitespace().map(Variable::new_unchecked).collect()
    }

    #[test]
    fn values_that_change_are_not_portable() {
        for (text, expected) in [
            ("SELECT ?s { ?s :p ?o } ORDER BY ?o", true),
            ("SELECT ?s { ?s :p ?o } ORDER BY RAND()", false),
            ("SELECT (SUM(?o) AS ?n) { ?s :p ?o }", true),
            ("SELECT (SUM(RAND()) AS ?n) { ?s :p ?o }", false),
            ("SELECT * { ?s :p ?o OPTIONAL { ?s :q ?x FILTER(?x > RAND()) } }", false),
        ] {
            assert_eq!(portable(&query(text)), expected, "{text}");
        }
    }

    #[test]
    fn paths_of_length_zero() {
        for (path, expected) in [
            (":p", false),
            ("!:p", false),
            (":p*", true),
            (":p?", true),
            (":p+", false),
            ("(:p?)+", true),
            ("^(:p*)", true),
            (":p*/:q", false),
            (":p/:q*", false),
            (":p*/:q?", true),
            (":p|:q*", true),
            (":p|:q", false),
        ] {
            // The parser makes a join of a path that starts with a sequence.
            let G::Path { path: p, .. } = pattern(&format!("?s ({path})|({path}) ?o")) else {
                panic!("{path}");
            };
            assert_eq!(nullable(&p), expected, "{path}");
        }
    }

    /// The table goes to each place that a request reads triples from.
    #[test]
    fn restrict_goes_inside() {
        let table = "VALUES ?s { :a }";
        for (before, after) in [
            ("?s :p ?o", "TABLE { ?s :p ?o }"),
            (
                "{ ?s :p ?o } UNION { ?s :q ?o }",
                "{ TABLE { ?s :p ?o } } UNION { TABLE { ?s :q ?o } }",
            ),
            ("?s :p ?o OPTIONAL { ?s :q ?x }", "TABLE { ?s :p ?o } OPTIONAL { ?s :q ?x }"),
            ("?s :p ?o MINUS { ?s :q ?x }", "TABLE { ?s :p ?o } MINUS { ?s :q ?x }"),
            // Not every solution has an `?s`.
            (
                "{ ?s :p ?o } UNION { ?x :q ?o }",
                "TABLE { { ?s :p ?o } UNION { ?x :q ?o } }",
            ),
        ] {
            let after = pattern(&after.replace("TABLE", table));
            assert_eq!(restrict(&pattern(before), &pattern(table), &vars("s")), after, "{before}");
        }
    }

    #[test]
    fn certain_variables() {
        for (text, all, nodes) in [
            ("?s ?p ?o", "s p o", "s o"),
            ("?s :p+ ?o", "s o", "s o"),
            ("?s :p* ?o", "s o", ""),
            // The path starts at a node.
            ("?s :p ?o . ?o :q* ?x", "s o x", "s o x"),
            ("?s :p ?o . ?x :q* ?y", "s o x y", "s o"),
            ("?s :p ?o OPTIONAL { ?s :q ?x }", "s o", "s o"),
            ("VALUES (?s ?o) { (:a UNDEF) }", "s", ""),
            ("GRAPH ?g { ?s :p ?o }", "g s o", ""),
        ] {
            let g = pattern(text);
            assert_eq!(certain(&g, false), vars(all), "{text}");
            assert_eq!(certain(&g, true), vars(nodes), "{text}");
        }
    }

    /// The solutions of a path of length zero are all nodes of the data, if nothing else says
    /// where it starts or ends.
    #[test]
    fn anchored_paths() {
        for (text, expected) in [
            ("?s :p+ ?o", true),
            ("?s :p/:q* ?o", true),
            ("?s :p?/:q* ?o", false),
            ("?s :p|:q* ?o", false),
            ("?s ^(:p*) ?o", false),
            (":a :p* ?o", true),
            ("?s :p ?o . ?o :q* ?x", true),
            ("?s :p ?o OPTIONAL { ?o :q* ?x }", true),
            ("?s :p ?o OPTIONAL { ?x :q* ?y }", false),
            ("?s :p* ?o OPTIONAL { ?o :q ?x }", false),
            ("?s :p ?o OPTIONAL { ?o :q ?x FILTER EXISTS { ?o :r* ?y } }", true),
            ("?s :p ?o OPTIONAL { ?o :q ?x FILTER EXISTS { ?y :r* ?z } }", false),
            ("?s :p ?o MINUS { ?o :q* ?x }", true),
            ("?s :p ?o MINUS { ?x :q* ?y }", false),
            ("?s :p* ?o MINUS { ?o :q ?x }", false),
        ] {
            let mut g = pattern(text);
            name_shared_blanks(&mut g);
            assert_eq!(anchored(&g, &Vars::new()), expected, "{text}");
        }
    }

    #[test]
    fn the_time_is_set_everywhere() {
        let mut g = pattern(
            "?s :p ?o BIND(NOW() AS ?t) FILTER(?o < NOW() || EXISTS { ?s :q ?x FILTER(?x > NOW()) })",
        );
        set_time(&mut g, &Literal::from("then"));
        let text = g.to_string();
        assert_eq!((text.contains("NOW"), text.matches("\"then\"").count()), (false, 3), "{text}");
    }

    /// Only blank nodes that join two patterns become variables, and COUNT(DISTINCT *) counts
    /// none of these.
    #[test]
    fn blank_nodes_with_names() {
        for (text, blank, narrow) in [
            ("SELECT ?s { ?s :p [] }", true, false),
            ("SELECT ?s { ?s :p [ :q ?o ] }", false, false),
            ("SELECT ?s { ?s :p/:q* ?o }", false, false),
            ("SELECT (COUNT(DISTINCT *) AS ?n) { ?s :p/:q* ?o }", false, true),
            ("SELECT (COUNT(*) AS ?n) { ?s :p/:q* ?o }", false, false),
            ("SELECT (COUNT(DISTINCT ?s) AS ?n) { ?s :p/:q* ?o }", false, false),
            (
                "SELECT * { { SELECT (COUNT(DISTINCT *) AS ?n) { ?s :p ?o } } ?x :p/:q* ?y }",
                false,
                false,
            ),
        ] {
            let mut g = query(text);
            name_shared_blanks(&mut g);
            let mut narrowed = false;
            walk(&g, &mut |g| {
                if let G::Group { inner, .. } = g {
                    narrowed |= matches!(**inner, G::Project { .. });
                }
            });
            assert_eq!((g.to_string().contains("_:"), narrowed), (blank, narrow), "{text}: {g}");
        }
    }

    #[test]
    fn one_pattern_with_a_triple_term() {
        let term = "?s :p <<( ?a :q ?b )>>";
        for (text, expected) in [
            ("TERM", Some((false, false))),
            ("GRAPH ?g { TERM }", Some((true, false))),
            ("TERM FILTER(?a = :a)", Some((false, true))),
            ("GRAPH ?g { TERM } FILTER(?a = :a)", Some((true, true))),
            // In the GRAPH, `?g` has no value.
            ("GRAPH ?g { TERM FILTER(?g = :a) }", None),
            ("TERM FILTER(RAND() < 1)", None),
            ("TERM FILTER EXISTS { ?a :r ?x }", None),
            ("?s :p ?o", None),
            ("TERM . ?s :p ?o", None),
        ] {
            let g = pattern(&text.replace("TERM", term));
            let found = one_term(&g).map(|(name, _, filter)| (name.is_some(), filter));
            assert_eq!(found, expected, "{text}");
        }
    }
}

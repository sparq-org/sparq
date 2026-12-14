//! A positive algebra allowlist, shared by admission and statement selection.
use super::*;
use oxrdf::{Term, Triple};
use spargebra::{
    Query, SparqlParser,
    algebra::{Expression as E, GraphPattern as G},
    term::{NamedNodePattern, TermPattern, TriplePattern},
};
use sparq_query_protocol::QueryForm;

pub(crate) fn parse(query: &str) -> Outcome<(QueryForm, G)> {
    let query = SparqlParser::new()
        .parse_query(query)
        .map_err(|_| Rejection::UnsupportedQuery)?;
    if query.dataset().is_some() {
        return Err(Rejection::UnsupportedQuery);
    }
    match query {
        Query::Ask { pattern, .. } => Ok((QueryForm::Ask, pattern)),
        Query::Select { pattern, .. } => Ok((QueryForm::Select, pattern)),
        _ => Err(Rejection::UnsupportedQuery),
    }
}

pub(crate) fn check(
    req: &Request,
    method: &Declaration,
    result: Option<&Answer>,
) -> Outcome<Vec<TriplePattern>> {
    let (form, pattern) = parse(&req.query)?;
    let selective = method.profile == QueryProfile::PositiveDisclosed;
    let mut patterns = Vec::new();
    collect(&pattern, method.profile, &mut patterns)?;
    if let Some(answer) = result {
        match (form, answer) {
            (QueryForm::Ask, Answer::Ask(value)) => {
                if selective && !value {
                    return Err(Rejection::RequiresCompleteDataset);
                }
            }
            (QueryForm::Select, Answer::Select { variables, rows }) => {
                if rows.len() > req.max_result_size as usize {
                    return Err(Rejection::ResultSize);
                }
                let inner = match &pattern {
                    G::Distinct { inner } => inner.as_ref(),
                    _ => &pattern,
                };
                let G::Project {
                    variables: expected,
                    ..
                } = inner
                else {
                    return Err(Rejection::ResultForm);
                };
                if !expected
                    .iter()
                    .map(|v| v.as_str())
                    .eq(variables.iter().map(String::as_str))
                    || rows.iter().any(|row| {
                        row.len() != variables.len()
                            || row.iter().flatten().any(|s| match s.parse::<Term>() {
                                Ok(Term::Triple(_)) | Err(_) => true,
                                Ok(t) => t.to_string() != *s,
                            })
                    })
                {
                    return Err(Rejection::ResultForm);
                }
                if selective && rows.is_empty() {
                    return Err(Rejection::RequiresCompleteDataset);
                }
            }
            _ => return Err(Rejection::ResultForm),
        }
    }
    Ok(patterns)
}

fn collect(g: &G, profile: QueryProfile, out: &mut Vec<TriplePattern>) -> Outcome<()> {
    match g {
        G::Bgp { patterns } => {
            if patterns
                .iter()
                .any(|p| matches!(p.object, TermPattern::Triple(_)))
            {
                return Err(Rejection::UnsupportedQuery);
            }
            out.extend_from_slice(patterns);
        }
        G::Extend { inner, .. } => {
            collect(inner, profile, out)?;
            return Err(Rejection::UnsupportedQuery);
        }
        G::Graph { .. } if profile == QueryProfile::DefaultGraph => {
            return Err(Rejection::UnsupportedQuery);
        }
        // Only the verifier supplies this graph. Its patterns (even wildcards)
        // do not require disclosure of any optional credential statements.
        G::Graph {
            name: NamedNodePattern::NamedNode(n),
            inner,
        } if n.as_str() == sparq_zk_query::credential::VERIFIED_ISSUERS => {
            collect(inner, profile, &mut Vec::new())?
        }
        G::Project { inner, .. } | G::Distinct { inner } | G::Graph { inner, .. } => {
            collect(inner, profile, out)?
        }
        G::Minus { .. } if profile == QueryProfile::PositiveDisclosed => {
            return Err(Rejection::RequiresCompleteDataset);
        }
        G::Join { left, right } | G::Union { left, right } | G::Minus { left, right } => {
            collect(left, profile, out)?;
            collect(right, profile, out)?;
        }
        G::Filter { inner, expr } => {
            collect(inner, profile, out)?;
            expression(expr, profile, out)?;
        }
        G::LeftJoin { .. } | G::Group { .. } | G::Slice { .. }
            if profile == QueryProfile::PositiveDisclosed =>
        {
            return Err(Rejection::RequiresCompleteDataset);
        }
        _ => return Err(Rejection::UnsupportedQuery),
    }
    Ok(())
}

fn expression(e: &E, profile: QueryProfile, out: &mut Vec<TriplePattern>) -> Outcome<()> {
    match e {
        E::Variable(_) | E::NamedNode(_) | E::Literal(_) => Ok(()),
        E::Greater(a, b)
        | E::Less(a, b)
        | E::GreaterOrEqual(a, b)
        | E::LessOrEqual(a, b)
        | E::Equal(a, b)
        | E::And(a, b)
        | E::Or(a, b) => {
            expression(a, profile, out)?;
            expression(b, profile, out)
        }
        E::Not(a) => expression(a, profile, out),
        E::Exists(_) if profile == QueryProfile::PositiveDisclosed => {
            Err(Rejection::RequiresCompleteDataset)
        }
        E::Exists(inner) => collect(inner, profile, out),
        _ => Err(Rejection::UnsupportedQuery),
    }
}

pub(crate) fn matches(p: &TriplePattern, t: &Triple) -> bool {
    let term = |pattern: &TermPattern, value: &Term| match pattern {
        TermPattern::NamedNode(n) => matches!(value,Term::NamedNode(v) if v==n),
        TermPattern::Literal(n) => matches!(value,Term::Literal(v) if v==n),
        TermPattern::BlankNode(_) | TermPattern::Variable(_) => true,
        TermPattern::Triple(_) => false,
    };
    let subject = Term::from(t.subject.clone());
    if p.subject == p.object && subject != t.object {
        return false;
    }
    let pred = match &p.predicate {
        NamedNodePattern::NamedNode(n) => n == &t.predicate,
        NamedNodePattern::Variable(v) => {
            let same = |p: &TermPattern| matches!(p, TermPattern::Variable(var) if var == v);
            let is_pred = |value: &Term| matches!(value, Term::NamedNode(n) if n == &t.predicate);
            (!same(&p.subject) || is_pred(&subject)) && (!same(&p.object) || is_pred(&t.object))
        }
    };
    pred && term(&p.subject, &subject) && term(&p.object, &t.object)
}

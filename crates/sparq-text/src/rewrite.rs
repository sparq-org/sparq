//! The `text:` magic predicates: full-text search inside plain SPARQL,
//! with ZERO engine changes.
//!
//! ```
//! use sparq_core::Graph;
//! use sparq_text::TextIndex;
//!
//! let g = Graph::load_str(r#"
//!     <http://ex/a> <http://ex/comment> "The quick brown fox" .
//!     <http://ex/b> <http://ex/comment> "A lazy dog" .
//! "#, "ntriples").unwrap();
//! let index = TextIndex::build(&g);
//! let r = sparq_text::query_text(&g,
//!     "PREFIX text: <http://sparq.dev/text#>
//!      SELECT ?s WHERE { ?s <http://ex/comment> ?lit . ?lit text:matches \"quick fox\" }",
//!     &index).unwrap();
//! assert_eq!(r.len(), 1); // only <http://ex/a>
//! ```
//!
//! ## The rewrite
//!
//! [`rewrite_query`] walks the parsed spargebra algebra; in every basic graph
//! pattern, also inside `EXISTS` and `NOT EXISTS`, each magic triple pattern
//!
//! - `?lit text:matches "query"` — AND of tokens, `*`-suffix = prefix token;
//! - `?lit text:matchesAny "query"` — OR of tokens;
//! - `?lit text:fuzzy "term"` — with the `fuzzy` feature, a typo-tolerant
//!   single-token match at edit distance one by default; a same-subject
//!   `text:maxDistance N` companion selects `0..=2`.
//! - `?lit text:phrase "foo bar"` — tokens ADJACENT and IN ORDER (a positional
//!   phrase match; needs a positions-enabled index — see below).
//! - `?lit text:near "foo bar"` — tokens IN ORDER within a bounded gap (the
//!   proximity/slop generalisation of `text:phrase`), RELEVANCE-RANKED; the gap
//!   budget defaults to [`DEFAULT_SLOP`] and is set by a `?lit text:slop N`
//!   companion. Also needs a positions-enabled index.
//! - `?lit text:score ?s` — companion to exactly one scored match on the same
//!   `?lit` in the same block of triple patterns, also with property paths between
//!   the two — `text:matches`/`text:matchesAny` (the BM25 score) or `text:near`
//!   (the proximity score `1/(1+gap)`) — binds it as an `xsd:double`. NOT valid for `text:phrase` (boolean adjacency, unscored).
//!
//! is REMOVED and replaced by an inline [`Values`](GraphPattern::Values)
//! table of the index's hits — the matching literal terms (and scores),
//! resolved through the graph's dictionary. The surrounding query then joins
//! those literals to triples through the store's ordinary permutation
//! indexes; the rewritten algebra runs through sparq-engine's prepared-query
//! seam ([`PreparedQuery::with_query`], retaining VERSION metadata), so the engine —
//! planner, executor, wasm bundle — is completely unaware of text search.
//!
//! A query string with a language tag matches only literals in that language, by the rule of
//! `LANGMATCHES`: `"fox"@en` also finds texts in `en-GB`. The scores are the same as without it.
//!
//! Result ordering: `VALUES` rows carry no order through joins — sort with
//! `ORDER BY DESC(?s)` over a `text:score` variable.
//!
//! Constraints (each a hard query error, not a silent mismatch): the
//! subject must be a variable; the query string must be a constant literal
//! (bind-time rewriting has no per-row values); `text:score` needs exactly
//! one match pattern for its variable, and another variable for the score;
//! `text:phrase` requires the index to carry positions
//! ([`TextIndex::build_with_positions`]) and rejects a `text:score` companion; `text:near` likewise requires positions, takes an
//! optional `text:slop N` (a non-negative integer; at most one per `?lit`,
//! valid only beside a `text:near`); a property path can't follow a `text:`
//! predicate; any other IRI in the `text:` namespace is unknown.
//!
//! ## Graphs
//!
//! With a [`DatasetIndex`] a pattern searches in the graph that it is about: inside `GRAPH <g>`
//! in that graph, inside `GRAPH ?g` in each named graph, and with `FROM` in the graphs that it
//! names. The matches of one search in several graphs share one ranking, as if their literals
//! were in one graph. A [`TextIndex`] has only the literals of the default graph, so with it
//! such a pattern is an error.
//!
//! `GRAPH ?g` becomes a `UNION` with one part for each graph that has a match. What is in a
//! `SERVICE` stays as it is, because the other endpoint evaluates it.

use crate::dataset::DatasetIndex;
use crate::index::TextIndex;
use crate::vocab;
use oxrdf::{BlankNode, Literal};
use spargebra::algebra::{
    AggregateExpression, Expression, Function, GraphPattern, OrderExpression,
    PropertyPathExpression,
};
use spargebra::term::{GroundTerm, NamedNodePattern, TermPattern, TriplePattern, Variable};
use spargebra::Query;
use sparq_core::Graph;
use sparq_engine::{PreparedQuery, QueryBudget, QueryResult};

mod graphs;

/// The index that `text:` patterns search: a [`TextIndex`] of the default graph, or a
/// [`DatasetIndex`] of all graphs. The functions here take a reference to either.
///
/// With a [`TextIndex`] alone, a `text:` pattern in `GRAPH` or in a query with `FROM` is an error.
#[derive(Clone, Copy)]
pub enum Indexes<'a> {
    Graph(&'a TextIndex),
    Dataset(&'a DatasetIndex),
}

impl<'a> From<&'a TextIndex> for Indexes<'a> {
    fn from(index: &'a TextIndex) -> Self {
        Self::Graph(index)
    }
}

impl<'a> From<&'a DatasetIndex> for Indexes<'a> {
    fn from(index: &'a DatasetIndex) -> Self {
        Self::Dataset(index)
    }
}

/// Executes a SPARQL query that may use the `text:` magic predicates: parse,
/// [`rewrite_query`], then evaluate with the standard engine.
pub fn query_text<'a>(
    graph: &Graph,
    sparql: &str,
    index: impl Into<Indexes<'a>>,
) -> Result<QueryResult, String> {
    query_text_with_budget(graph, sparql, index, &QueryBudget::unlimited())
}

/// [`query_text`] under a cooperative [`QueryBudget`], which also covers the search.
pub fn query_text_with_budget<'a>(
    graph: &Graph,
    sparql: &str,
    index: impl Into<Indexes<'a>>,
    budget: &QueryBudget,
) -> Result<QueryResult, String> {
    let prepared = parse(sparql)?;
    let query = rewrite_query_with_budget(prepared.query().clone(), graph, index, budget)?;
    sparq_engine::query_prepared_with_budget(graph, &prepared.with_query(query), budget)
}

/// Parses and rewrites into a [`PreparedQuery`] — compose with any of the
/// engine's `*_prepared` entry points (`ask_prepared`, `construct_prepared`,
/// …). Note the hits are frozen at rewrite time: re-prepare after the graph
/// (and index) change.
pub fn prepare_text<'a>(
    graph: &Graph,
    sparql: &str,
    index: impl Into<Indexes<'a>>,
) -> Result<PreparedQuery, String> {
    let prepared = parse(sparql)?;
    Ok(prepared.with_query(rewrite_query(prepared.query().clone(), graph, index)?))
}

fn parse(sparql: &str) -> Result<PreparedQuery, String> {
    let (query, versions) =
        sparq_engine::parse_versioned_query(spargebra::SparqlParser::new(), sparql)
            .map_err(|e| e.to_string())?;
    PreparedQuery::from_query_with_versions(query, versions)
}

/// Rewrites every `text:` magic pattern in the query into inline `VALUES`
/// over the index's hits (see the module docs). A query without `text:`
/// patterns passes through unchanged.
pub fn rewrite_query<'a>(
    query: Query,
    graph: &Graph,
    index: impl Into<Indexes<'a>>,
) -> Result<Query, String> {
    rewrite_query_with_budget(query, graph, index, &QueryBudget::unlimited())
}

/// [`rewrite_query`] under a [`QueryBudget`]: its deadline and its cancellation stop the search,
/// and `max_rows` bounds the rows that the search holds and those of the tables together. The
/// errors are those of the engine.
pub fn rewrite_query_with_budget<'a>(
    mut query: Query,
    graph: &Graph,
    index: impl Into<Indexes<'a>>,
    budget: &QueryBudget,
) -> Result<Query, String> {
    let clause = query.dataset().cloned();
    let search = graphs::Search::new(graph, index.into(), clause.as_ref(), budget);
    search.rewrite(pattern_of(&mut query), graphs::Scope::Default)?;
    Ok(query)
}

/// Whether the query has a `text:` pattern that [`rewrite_query`] would replace or refuse.
pub fn uses_text(query: &Query) -> bool {
    fn find(p: &mut GraphPattern) -> bool {
        let found = for_each_part(p, &mut |part| {
            let found = match part {
                GraphPattern::Bgp { patterns } => patterns.iter().any(is_magic),
                GraphPattern::Graph { inner, .. } => find(inner),
                _ => false,
            };
            if found {
                Err(String::new())
            } else {
                Ok(())
            }
        });
        found.is_err()
    }
    find(pattern_of(&mut query.clone()))
}

fn pattern_of(query: &mut Query) -> &mut GraphPattern {
    match query {
        Query::Select { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. }
        | Query::Ask { pattern, .. } => pattern,
    }
}

fn is_magic(pattern: &TriplePattern) -> bool {
    matches!(&pattern.predicate, NamedNodePattern::NamedNode(predicate)
        if predicate.as_str().starts_with(vocab::TEXT_NS))
}

fn is_match(pattern: &TriplePattern) -> bool {
    matches!(&pattern.predicate, NamedNodePattern::NamedNode(predicate)
        if is_match_predicate(predicate.as_str()))
}

/// Calls `visit` with every basic graph pattern and every `GRAPH` in `p`, also inside `EXISTS`,
/// after [`unite`] has brought together what belongs together, and refuses paths that follow a
/// magic predicate. It doesn't enter a `GRAPH`, and leaves out what is in a `SERVICE`, because
/// that is up to the other endpoint.
fn for_each_part(
    p: &mut GraphPattern,
    visit: &mut impl FnMut(&mut GraphPattern) -> Result<(), String>,
) -> Result<(), String> {
    let mut patterns = vec![p];
    let mut expressions: Vec<&mut Expression> = Vec::new();
    loop {
        if let Some(expression) = expressions.pop() {
            use Expression as E;
            match expression {
                E::Exists(pattern) => patterns.push(pattern),
                E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => {}
                E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => expressions.push(a),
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
                | E::Divide(a, b) => expressions.extend([&mut **a, &mut **b]),
                E::If(a, b, c) => expressions.extend([&mut **a, &mut **b, &mut **c]),
                E::In(a, list) => {
                    expressions.push(a);
                    expressions.extend(list);
                }
                E::Coalesce(list) | E::FunctionCall(_, list) => expressions.extend(list),
            }
            continue;
        }
        let Some(p) = patterns.pop() else {
            return Ok(());
        };
        match p {
            GraphPattern::Bgp { .. } | GraphPattern::Graph { .. } => visit(p)?,
            GraphPattern::Join { left, right } => {
                let mut open = vec![&mut **left, &mut **right];
                let mut joined = Vec::new();
                while let Some(part) = open.pop() {
                    match part {
                        GraphPattern::Join { left, right } => {
                            open.extend([&mut **left, &mut **right]);
                        }
                        part => joined.push(part),
                    }
                }
                // Anything but a path ends the block.
                let in_block =
                    |p: &&mut _| matches!(p, GraphPattern::Bgp { .. } | GraphPattern::Path { .. });
                for block in joined.split_mut(|part| !in_block(part)) {
                    unite(block)?;
                }
                patterns.extend(joined);
            }
            GraphPattern::Union { left, right }
            | GraphPattern::Minus { left, right }
            | GraphPattern::Lateral { left, right } => patterns.extend([&mut **left, &mut **right]),
            GraphPattern::LeftJoin {
                left,
                right,
                expression,
            } => {
                patterns.extend([&mut **left, &mut **right]);
                expressions.extend(expression);
            }
            GraphPattern::Filter {
                expr: expression,
                inner,
            }
            | GraphPattern::Extend {
                inner, expression, ..
            } => {
                patterns.push(inner);
                expressions.push(expression);
            }
            GraphPattern::OrderBy { inner, expression } => {
                patterns.push(inner);
                expressions.extend(expression.iter_mut().map(|key| match key {
                    OrderExpression::Asc(key) | OrderExpression::Desc(key) => key,
                }));
            }
            GraphPattern::Group {
                inner, aggregates, ..
            } => {
                patterns.push(inner);
                expressions.extend(aggregates.iter_mut().filter_map(|(_, call)| match call {
                    AggregateExpression::FunctionCall { expr, .. } => Some(expr),
                    AggregateExpression::CountSolutions { .. } => None,
                }));
            }
            GraphPattern::Project { inner, .. }
            | GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::Slice { inner, .. } => patterns.push(inner),
            GraphPattern::Path { path, .. } => check_path(path)?,
            GraphPattern::Values { .. } | GraphPattern::Service { .. } => {}
        }
    }
}

/// Moves each `text:score` and the like to the match that it is about, if that is in another of
/// the basic graph patterns of this block of the query. A property path between the two ends the
/// first basic graph pattern, so they can be in two of them.
fn unite(block: &mut [&mut GraphPattern]) -> Result<(), String> {
    let mut blocks: Vec<&mut Vec<TriplePattern>> = block
        .iter_mut()
        .filter_map(|part| match &mut **part {
            GraphPattern::Bgp { patterns } => Some(patterns),
            _ => None,
        })
        .collect();
    let matches = |block: &[TriplePattern], subject: &TermPattern| {
        block
            .iter()
            .any(|one| is_match(one) && one.subject == *subject)
    };
    let mut apart: Vec<TriplePattern> = Vec::new();
    for block in &mut blocks {
        let all = std::mem::take(*block);
        let alone =
            |one: &TriplePattern| is_magic(one) && !is_match(one) && !matches(&all, &one.subject);
        let (go, stay): (Vec<_>, Vec<_>) = all.iter().cloned().partition(alone);
        **block = stay;
        apart.extend(go);
    }
    for companion in apart {
        let mut homes = (0..blocks.len()).filter(|&at| matches(blocks[at], &companion.subject));
        // Without a match anywhere, `split` refuses it.
        let home = homes.next().unwrap_or(0);
        if homes.next().is_some() {
            return Err(format!(
                "text: {} on {} is ambiguous ({1} has more than one match pattern that it can \
                 belong to)",
                companion.predicate, companion.subject
            ));
        }
        blocks[home].push(companion);
    }
    Ok(())
}

/// Refuses a path that follows a magic predicate, because it would match no triple. A negated
/// property set only names predicates to leave out, so any IRI is fine there.
fn check_path(path: &PropertyPathExpression) -> Result<(), String> {
    use PropertyPathExpression as P;
    let mut open = vec![path];
    while let Some(path) = open.pop() {
        match path {
            P::NamedNode(predicate) if predicate.as_str().starts_with(vocab::TEXT_NS) => {
                return Err(format!(
                    "text: {predicate} can't be part of a property path; write it as a triple \
                     pattern"
                ));
            }
            P::NamedNode(_) | P::NegatedPropertySet(_) => {}
            P::Reverse(a) | P::ZeroOrMore(a) | P::OneOrMore(a) | P::ZeroOrOne(a) => open.push(a),
            P::Sequence(a, b) | P::Alternative(a, b) => open.extend([&**a, &**b]),
        }
    }
    Ok(())
}

/// Default proximity gap budget for `text:near` when no `text:slop` companion
/// is given. Zero means `text:near "q"` defaults to exact adjacency — the same
/// hits as `text:phrase "q"` — and a `text:slop N` companion only ever widens
/// it; an explicit budget is the common case.
pub const DEFAULT_SLOP: u32 = 0;

fn is_match_predicate(iri: &str) -> bool {
    #[cfg(feature = "fuzzy")]
    if iri == vocab::FUZZY {
        return true;
    }
    matches!(
        iri,
        vocab::MATCHES | vocab::MATCHES_ANY | vocab::PHRASE | vocab::NEAR
    )
}

/// Which index query a `text:` match request runs.
enum ReqKind {
    /// `text:matches` — AND of tokens (BM25-scored).
    All,
    /// `text:matchesAny` — OR of tokens (BM25-scored).
    Any,
    /// `text:fuzzy` — bounded single-token Levenshtein lookup.
    #[cfg(feature = "fuzzy")]
    Fuzzy { max_distance: Option<u8> },
    /// `text:phrase` — adjacent, in-order tokens (positional, unscored).
    Phrase,
    /// `text:near` — in-order tokens within a bounded total gap, proximity-scored
    /// (`1/(1+gap)`); `slop` is `Some` once a `text:slop` companion has set it,
    /// `None` (→ [`DEFAULT_SLOP`] at execution) otherwise. The `Option` makes a
    /// duplicate `text:slop` detectable for ANY value (including 0).
    Near { slop: Option<u32> },
}

/// One `text:matches`/`text:matchesAny`/`text:phrase`/`text:near` request found
/// in a BGP.
struct MatchReq {
    var: Variable,
    query: String,
    /// The language that a match has to have, if the query string has a language tag.
    language: Option<String>,
    kind: ReqKind,
    score: Option<Variable>,
}

/// Splits a BGP into its ordinary patterns and what its magic patterns ask for.
fn split(patterns: Vec<TriplePattern>) -> Result<(Vec<TriplePattern>, Vec<MatchReq>), String> {
    let mut rest: Vec<TriplePattern> = Vec::with_capacity(patterns.len());
    let mut reqs: Vec<MatchReq> = Vec::new();
    let mut scores: Vec<(Variable, Variable)> = Vec::new();
    // (subject var, parsed slop) collected from `text:slop` patterns, attached
    // to the matching `text:near` after the scan (order-independent).
    let mut slops: Vec<(Variable, u32)> = Vec::new();
    #[cfg(feature = "fuzzy")]
    let mut max_distances: Vec<(Variable, u8)> = Vec::new();

    for tp in patterns {
        let NamedNodePattern::NamedNode(pred) = &tp.predicate else {
            rest.push(tp);
            continue;
        };
        let iri = pred.as_str();
        if !iri.starts_with(vocab::TEXT_NS) {
            rest.push(tp);
            continue;
        }
        let subject_var = |s: &TermPattern| -> Result<Variable, String> {
            match s {
                TermPattern::Variable(v) => Ok(v.clone()),
                other => Err(format!(
                    "text: the subject of <{iri}> must be a variable, got {other}"
                )),
            }
        };
        match iri {
            iri if is_match_predicate(iri) => {
                let var = subject_var(&tp.subject)?;
                let TermPattern::Literal(q) = &tp.object else {
                    return Err(format!(
                        "text: the object of <{iri}> must be a constant query-string literal, got {}",
                        tp.object
                    ));
                };
                let kind = match iri {
                    vocab::MATCHES_ANY => ReqKind::Any,
                    vocab::PHRASE => ReqKind::Phrase,
                    vocab::NEAR => ReqKind::Near { slop: None },
                    #[cfg(feature = "fuzzy")]
                    vocab::FUZZY => ReqKind::Fuzzy { max_distance: None },
                    _ => ReqKind::All,
                };
                reqs.push(MatchReq {
                    var,
                    query: q.value().to_string(),
                    language: q.language().map(str::to_owned),
                    kind,
                    score: None,
                });
            }
            vocab::SLOP => {
                let var = subject_var(&tp.subject)?;
                let TermPattern::Literal(n) = &tp.object else {
                    return Err(format!(
                        "text: the object of text:slop must be a constant non-negative integer \
                         literal, got {}",
                        tp.object
                    ));
                };
                // Accept any literal whose lexical form is a non-negative integer
                // (xsd:integer and friends print bare digits); reject anything else.
                let slop: u32 = n.value().parse().map_err(|_| {
                    format!(
                        "text: text:slop must be a non-negative integer, got \"{}\"",
                        n.value()
                    )
                })?;
                slops.push((var, slop));
            }
            #[cfg(feature = "fuzzy")]
            vocab::MAX_DISTANCE => {
                let var = subject_var(&tp.subject)?;
                let TermPattern::Literal(n) = &tp.object else {
                    return Err(format!(
                        "text: the object of text:maxDistance must be a constant integer in \
                         0..={}, got {}",
                        crate::fuzzy::MAX_DISTANCE,
                        tp.object
                    ));
                };
                let distance: u8 = n.value().parse().map_err(|_| {
                    format!(
                        "text: text:maxDistance must be an integer in 0..={}, got \"{}\"",
                        crate::fuzzy::MAX_DISTANCE,
                        n.value()
                    )
                })?;
                if distance > crate::fuzzy::MAX_DISTANCE {
                    return Err(format!(
                        "text: text:maxDistance must be at most {}, got {distance}",
                        crate::fuzzy::MAX_DISTANCE
                    ));
                }
                max_distances.push((var, distance));
            }
            vocab::SCORE => {
                let var = subject_var(&tp.subject)?;
                let TermPattern::Variable(score_var) = &tp.object else {
                    return Err(format!(
                        "text: the object of text:score must be a variable, got {}",
                        tp.object
                    ));
                };
                if *score_var == var {
                    return Err(format!(
                        "text: text:score on {var} needs another variable for the score"
                    ));
                }
                scores.push((var, score_var.clone()));
            }
            _ => {
                return Err(format!(
                    "text: unknown magic predicate <{iri}> (supported: text:matches, \
                     text:matchesAny, text:phrase, text:near, text:slop, text:score{})",
                    if cfg!(feature = "fuzzy") {
                        ", text:fuzzy, text:maxDistance"
                    } else {
                        ""
                    }
                ))
            }
        }
    }

    #[cfg(feature = "fuzzy")]
    for (var, value) in max_distances {
        let mut owners = reqs.iter_mut().filter(|r| r.var == var);
        match (owners.next(), owners.next()) {
            (Some(req), None) => match &mut req.kind {
                ReqKind::Fuzzy { max_distance } => {
                    if max_distance.replace(value).is_some() {
                        return Err(format!("text: duplicate text:maxDistance for {var}"));
                    }
                }
                _ => {
                    return Err(format!(
                        "text: text:maxDistance on {var} is only valid alongside text:fuzzy"
                    ))
                }
            },
            (None, _) => {
                return Err(format!(
                    "text: text:maxDistance on {var} has no text:fuzzy in the same basic graph pattern"
                ))
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "text: text:maxDistance on {var} is ambiguous ({var} has more than one text: match pattern in this basic graph pattern)"
                ))
            }
        }
    }

    // Attach each text:slop to the single text:near request on its variable
    // (before scores: scoring is uniform across the resolved kind).
    for (var, value) in slops {
        let mut owners = reqs.iter_mut().filter(|r| r.var == var);
        match (owners.next(), owners.next()) {
            (Some(req), None) => match &mut req.kind {
                ReqKind::Near { slop } => {
                    // A second text:slop on the same near is ambiguous (caught
                    // for any value, including 0, via the Option).
                    if slop.replace(value).is_some() {
                        return Err(format!("text: duplicate text:slop for {var}"));
                    }
                }
                _ => {
                    return Err(format!(
                        "text: text:slop on {var} is only valid alongside text:near (got a \
                         different text: match for {var})"
                    ))
                }
            },
            (None, _) => {
                return Err(format!(
                    "text: text:slop on {var} has no text:near in the same basic graph pattern"
                ))
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "text: text:slop on {var} is ambiguous ({var} has more than one text: match \
                     pattern in this basic graph pattern)"
                ))
            }
        }
    }

    // Attach each text:score to the single match request on its variable.
    for (var, score_var) in scores {
        let mut owners = reqs.iter_mut().filter(|r| r.var == var);
        match (owners.next(), owners.next()) {
            (Some(req), None) => {
                if matches!(req.kind, ReqKind::Phrase) {
                    return Err(format!(
                        "text: text:score on {var} is not valid for text:phrase (a phrase \
                         match is boolean adjacency, not a ranking; use text:near for a scored \
                         proximity variant)"
                    ));
                }
                if req.score.replace(score_var).is_some() {
                    return Err(format!("text: duplicate text:score for {var}"));
                }
            }
            (None, _) => {
                return Err(format!(
                    "text: text:score on {var} has no text:matches/text:matchesAny/text:near in \
                     the same basic graph pattern"
                ))
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "text: text:score on {var} is ambiguous ({var} has more than one match \
                     pattern in this basic graph pattern)"
                ))
            }
        }
    }

    Ok((rest, reqs))
}

/// A literal that a `text:` pattern matches.
struct Match {
    literal: Literal,
    /// None for a `text:phrase`.
    score: Option<f32>,
    /// Zero if the literal is the object of a triple, else in how many triple terms, one inside
    /// the other, it stands at most.
    depth: usize,
}

/// The ordinary patterns of a BGP, joined with a table of matches for each request. With `check`
/// a match has to be in a triple of the graph.
fn join(
    rest: Vec<TriplePattern>,
    tables: Vec<(MatchReq, Vec<Match>)>,
    check: bool,
) -> GraphPattern {
    let mut out = GraphPattern::Bgp { patterns: rest };
    for (request, matches) in tables {
        let scored = request.score.is_some();
        let depth = matches.iter().map(|found| found.depth).max();
        let row = |found: Match| {
            let mut row = vec![Some(GroundTerm::Literal(found.literal))];
            if scored {
                let score =
                    (found.score).expect("text:score only attaches to scored match requests");
                row.push(Some(GroundTerm::Literal(Literal::from(f64::from(score)))));
            }
            row
        };
        let anywhere = check.then(|| in_a_triple(&request.var, depth.unwrap_or(0)));
        let mut values = GraphPattern::Values {
            variables: std::iter::once(request.var).chain(request.score).collect(),
            bindings: matches.into_iter().map(row).collect(),
        };
        if let Some(expr) = anywhere {
            values = GraphPattern::Filter {
                expr,
                inner: Box::new(values),
            };
        }
        out = match out {
            // An all-magic BGP leaves an empty Bgp behind: drop the unit table.
            GraphPattern::Bgp { ref patterns } if patterns.is_empty() => values,
            other => GraphPattern::Join {
                left: Box::new(values),
                right: Box::new(other),
            },
        };
    }
    out
}

/// Whether the value of a variable is the object of a triple, or of a triple term in at most
/// `depth` others.
fn in_a_triple(literal: &Variable, depth: usize) -> Expression {
    // Names that no query has.
    let new = || Variable::new_unchecked(BlankNode::default().into_string());
    let exists = |object: Variable, condition: Option<Expression>| {
        let mut found = GraphPattern::Bgp {
            patterns: vec![TriplePattern {
                subject: BlankNode::default().into(),
                predicate: new().into(),
                object: object.into(),
            }],
        };
        if let Some(expr) = condition {
            found = GraphPattern::Filter {
                expr,
                inner: Box::new(found),
            };
        }
        Expression::Exists(Box::new(found))
    };
    let or = |one, other| Expression::Or(Box::new(one), Box::new(other));

    let direct = exists(literal.clone(), None);
    let object = new();
    let mut inside = Expression::Variable(object.clone());
    let deeper = (0..depth).map(|_| {
        inside = Expression::FunctionCall(Function::Object, vec![inside.clone()]);
        Expression::SameTerm(
            Box::new(inside.clone()),
            Box::new(Expression::Variable(literal.clone())),
        )
    });
    match deeper.reduce(or) {
        None => direct,
        // This reads the whole graph, so only if it is needed.
        Some(condition) => or(direct, exists(object, Some(condition))),
    }
}

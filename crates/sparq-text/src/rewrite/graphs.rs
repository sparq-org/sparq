//! Which graphs a `text:` pattern searches, and what becomes of a `GRAPH` with a variable.

use super::{for_each_part, is_magic, join, split, Indexes, Match, MatchReq, ReqKind};
use crate::index::{search_in, Hit, TextIndex};
use crate::rewrite::DEFAULT_SLOP;
use oxrdf::{Literal, NamedNode, Term, Variable};
use rustc_hash::{FxHashMap, FxHashSet};
use spargebra::algebra::{Expression, Function, GraphPattern, QueryDataset};
use spargebra::term::{GroundTerm, NamedNodePattern};
use sparq_core::dict::{is_inline, Id, TermParts};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use std::borrow::Cow;
use std::cell::Cell;
use std::sync::atomic::Ordering;

/// Everything that the rewrite of one query needs.
pub(super) struct Search<'a> {
    graph: &'a Graph,
    indexes: Indexes<'a>,
    clause: Option<&'a QueryDataset>,
    budget: &'a QueryBudget,
    /// The rows and bytes held so far.
    held: Cell<(usize, usize)>,
}

/// The graph that a pattern is about.
#[derive(Clone, Copy)]
pub(super) enum Scope<'q> {
    Default,
    Named(&'q NamedNode),
}

/// A graph with its index.
type Place<'a> = (&'a Graph, &'a TextIndex);

impl<'a> Search<'a> {
    pub(super) fn new(
        graph: &'a Graph,
        indexes: Indexes<'a>,
        clause: Option<&'a QueryDataset>,
        budget: &'a QueryBudget,
    ) -> Self {
        let held = Cell::default();
        Self {
            graph,
            indexes,
            clause,
            budget,
            held,
        }
    }

    pub(super) fn rewrite(&self, p: &mut GraphPattern, scope: Scope) -> Result<(), String> {
        for_each_part(p, &mut |part| match part {
            GraphPattern::Bgp { patterns } if patterns.iter().any(is_magic) => {
                let (rest, requests) = split(std::mem::take(patterns))?;
                let places = self.places(scope)?;
                let mut tables = Vec::with_capacity(requests.len());
                for request in requests {
                    let found = self.find(&places, &request)?;
                    tables.push((request, distinct(found)));
                }
                *part = join(rest, tables, false);
                Ok(())
            }
            part => self.rewrite_graph(part),
        })
    }

    /// Rewrites `part` if it is a `GRAPH`.
    fn rewrite_graph(&self, part: &mut GraphPattern) -> Result<(), String> {
        let GraphPattern::Graph { name, inner } = part else {
            return Ok(());
        };
        match name {
            NamedNodePattern::NamedNode(name) => self.rewrite(inner, Scope::Named(name))?,
            NamedNodePattern::Variable(variable) => {
                if let Some(all) = self.in_each_graph(variable, inner)? {
                    *part = all;
                }
            }
        }
        Ok(())
    }

    /// `GRAPH ?variable { inner }`, or `None` if nothing in `inner` searches in that graph.
    ///
    /// Each graph has other matches, so each one that has any gets its own copy of `inner`. What
    /// is left is what `inner` gives without a match, for example if it is in an `OPTIONAL`.
    fn in_each_graph(
        &self,
        variable: &Variable,
        inner: &mut GraphPattern,
    ) -> Result<Option<GraphPattern>, String> {
        let before = self.held.get();
        let mut requests: Vec<MatchReq> = Vec::new();
        for_each_part(inner, &mut |part| match part {
            GraphPattern::Bgp { patterns } => {
                requests.extend(split(patterns.clone())?.1);
                Ok(())
            }
            // This is about other graphs, and is the same in each copy.
            part => self.rewrite_graph(part),
        })?;
        if requests.is_empty() {
            return Ok(None);
        }
        let (rows, bytes) = self.held.get();
        let copied = (rows - before.0, bytes - before.1);

        let (names, places): (Vec<Cow<Term>>, Vec<Place>) =
            self.named_places()?.into_iter().unzip();
        let mut found = Vec::with_capacity(requests.len());
        for request in &requests {
            found.push(self.find(&places, request)?);
        }

        let mut parts = Vec::new();
        let mut own_copy: Vec<Vec<Option<GroundTerm>>> = Vec::new();
        let mut unnamed: Vec<usize> = Vec::new();
        for (place, name) in names.into_iter().enumerate() {
            if found.iter().all(|request| request[place].is_empty()) {
                continue;
            }
            // A pattern can't name a blank node.
            let Term::NamedNode(name) = &*name else {
                unnamed.push(place);
                continue;
            };
            self.hold(copied.0, copied.1)?;
            let mut own = found
                .iter_mut()
                .map(|found| std::mem::take(&mut found[place]));
            let this = vec![Some(GroundTerm::NamedNode(name.clone()))];
            parts.push(GraphPattern::Join {
                left: Box::new(GraphPattern::Values {
                    variables: vec![variable.clone()],
                    bindings: vec![this.clone()],
                }),
                right: Box::new(GraphPattern::Graph {
                    name: name.clone().into(),
                    inner: Box::new(filled(inner, false, || own.next().unwrap_or_default())?),
                }),
            });
            own_copy.push(this);
        }
        let in_each = |inner| GraphPattern::Graph {
            name: variable.clone().into(),
            inner: Box::new(inner),
        };
        let is_blank = Expression::FunctionCall(
            Function::IsBlank,
            vec![Expression::Variable(variable.clone())],
        );
        if !unnamed.is_empty() {
            // One copy for all of them, with the matches of all. A literal scores the same in
            // each graph, so all that is left to see is whether it is there.
            let mut found = found.iter_mut().map(|found| {
                let found = unnamed
                    .iter()
                    .map(|&place| std::mem::take(&mut found[place]));
                distinct(found.collect())
            });
            let inner = filled(inner, true, || found.next().unwrap_or_default())?;
            parts.push(GraphPattern::Filter {
                expr: is_blank.clone(),
                inner: Box::new(in_each(inner)),
            });
        }
        let without = filled(inner, false, Vec::new)?;
        if !matches_nothing(&without) {
            let mut others = in_each(without);
            if !own_copy.is_empty() {
                others = GraphPattern::Minus {
                    left: Box::new(others),
                    right: Box::new(GraphPattern::Values {
                        variables: vec![variable.clone()],
                        bindings: own_copy,
                    }),
                };
            }
            if !unnamed.is_empty() {
                others = GraphPattern::Filter {
                    expr: Expression::Not(Box::new(is_blank)),
                    inner: Box::new(others),
                };
            }
            parts.push(others);
        }
        Ok(Some(union(parts).unwrap_or_else(|| GraphPattern::Values {
            variables: vec![variable.clone()],
            bindings: Vec::new(),
        })))
    }

    /// The graphs that a pattern searches: none if there is no graph of this name.
    fn places(&self, scope: Scope) -> Result<Vec<Place<'a>>, String> {
        let index = match (self.indexes, self.clause, scope) {
            (Indexes::Graph(index), None, Scope::Default) => return Ok(vec![(self.graph, index)]),
            (Indexes::Graph(_), ..) => return Err(ONE_INDEX.to_owned()),
            (Indexes::Dataset(index), ..) => index,
        };
        match (scope, self.clause) {
            (Scope::Default, None) => Ok(vec![(self.graph, index.default_graph())]),
            (Scope::Default, Some(clause)) => {
                let mut seen = FxHashSet::default();
                let names = clause.default.iter().filter(|name| seen.insert(*name));
                names.filter_map(|name| self.place(name)).collect()
            }
            (Scope::Named(name), clause) => {
                let named = clause.map(|clause| clause.named.iter().flatten());
                let listed = named.is_none_or(|mut names| names.any(|listed| listed == name));
                (listed.then(|| self.place(name)).flatten().into_iter()).collect()
            }
        }
    }

    fn place(&self, name: &NamedNode) -> Option<Result<Place<'a>, String>> {
        let name = Term::NamedNode(name.clone());
        let graph = self.graph.named_graph(&name)?;
        Some(self.indexed(&name, graph))
    }

    /// A named graph with its index.
    fn indexed(&self, name: &Term, graph: &'a Graph) -> Result<Place<'a>, String> {
        let index = match self.indexes {
            Indexes::Graph(_) => return Err(ONE_INDEX.to_owned()),
            Indexes::Dataset(index) => index.named_graph(name),
        };
        let index = index.ok_or_else(|| {
            format!("text: the graph {name} is newer than the index; call DatasetIndex::update")
        })?;
        Ok((graph, index))
    }

    /// The graphs that `GRAPH ?g` goes through.
    fn named_places(&self) -> Result<Vec<(Cow<'a, Term>, Place<'a>)>, String> {
        // Also if there is no graph to go through.
        if let Indexes::Graph(_) = self.indexes {
            return Err(ONE_INDEX.to_owned());
        }
        match self.clause {
            None => {
                let mut seen = FxHashSet::default();
                (self.graph.named().iter())
                    .filter(|(name, _)| seen.insert(name))
                    .map(|(name, graph)| Ok((Cow::Borrowed(name), self.indexed(name, graph)?)))
                    .collect()
            }
            Some(clause) => {
                let mut seen = FxHashSet::default();
                (clause.named.iter().flatten())
                    .filter(|name| seen.insert(*name))
                    .filter_map(|name| Some((name, self.place(name)?)))
                    .map(|(name, place)| Ok((Cow::Owned(name.clone().into()), place?)))
                    .collect()
            }
        }
    }

    /// What a request matches in each of the graphs, with scores that can be compared. A literal
    /// stays in the dictionary when its last triple is deleted, so it also has to be in a triple.
    fn find(&self, places: &[Place], request: &MatchReq) -> Result<Vec<Vec<Match>>, String> {
        let indexes: Vec<&TextIndex> = places.iter().map(|(_, index)| *index).collect();
        let query = &request.query;
        let search = |all| search_in(&indexes, query, all, |rows| self.hold(rows, 8 * rows));
        let scored = |hits: Vec<Vec<Hit>>| -> Vec<Vec<(Id, Option<f32>)>> {
            let scored = |hit: Hit| (hit.id, Some(hit.score));
            let each = hits.into_iter();
            each.map(|hits| hits.into_iter().map(scored).collect())
                .collect()
        };
        if matches!(request.kind, ReqKind::Phrase | ReqKind::Near { .. })
            && !indexes.iter().all(|index| index.has_positions())
        {
            return Err(
                "text: text:phrase and text:near require a positions-enabled index; build it with \
                 TextIndex::build_with_positions (the default index stores no positions)"
                    .to_string(),
            );
        }
        let found = match request.kind {
            ReqKind::All => scored(search(true)?),
            ReqKind::Any => scored(search(false)?),
            #[cfg(feature = "fuzzy")]
            ReqKind::Fuzzy { max_distance } => {
                let distance = max_distance.unwrap_or(crate::fuzzy::DEFAULT_MAX_DISTANCE);
                let found = crate::index::fuzzy_in(&indexes, query, distance)
                    .map_err(|error| format!("text: {error}"))?;
                let scored = |hit: crate::FuzzyHit| (hit.id, Some(hit.score));
                let each = found.into_iter();
                each.map(|hits| hits.into_iter().map(scored).collect())
                    .collect()
            }
            ReqKind::Phrase => {
                let phrase = |index: &&TextIndex| {
                    self.hold(0, 0)?;
                    let ids = index.phrase(query).into_iter();
                    Ok(ids.map(|id| (id, None)).collect())
                };
                indexes.iter().map(phrase).collect::<Result<_, String>>()?
            }
            ReqKind::Near { slop } => {
                let near = |index: &&TextIndex| {
                    self.hold(0, 0)?;
                    Ok(index.phrase_near(query, slop.unwrap_or(DEFAULT_SLOP)))
                };
                scored(indexes.iter().map(near).collect::<Result<_, String>>()?)
            }
        };
        let literals = |((graph, _), hits): (&Place, Vec<(Id, Option<f32>)>)| {
            let mut present = Present::of(graph);
            let mut found = Vec::with_capacity(hits.len());
            for (id, score) in hits {
                let Some(depth) = present.depth(id) else {
                    continue;
                };
                let Term::Literal(literal) = graph.dict().term(id) else {
                    unreachable!("text index documents are literals");
                };
                if in_language(&literal, request.language.as_deref()) {
                    self.hold(1, literal.value().len())?;
                    found.push(Match {
                        literal,
                        score,
                        depth,
                    });
                } else {
                    self.hold(1, 0)?;
                }
            }
            Ok(found)
        };
        places.iter().zip(found).map(literals).collect()
    }

    /// Counts rows and bytes that are held from now on, and stops where the budget ends.
    fn hold(&self, rows: usize, bytes: usize) -> Result<(), String> {
        let held = self.held.get();
        let held = (held.0.saturating_add(rows), held.1.saturating_add(bytes));
        self.held.set(held);
        let QueryBudget {
            max_rows,
            max_bytes,
            cancel,
            ..
        } = self.budget;
        let mut reason = None;
        #[cfg(not(target_arch = "wasm32"))]
        if (self.budget.deadline).is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            reason = Some("timeout");
        }
        if max_rows.is_some_and(|max| held.0 > max) {
            reason = Some("max-rows");
        }
        if max_bytes.is_some_and(|max| held.1 > max) {
            reason = Some("max-bytes");
        }
        if (cancel.as_ref()).is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            reason = Some("cancelled");
        }
        reason.map_or(Ok(()), |reason| {
            Err(format!("query budget exceeded ({reason})"))
        })
    }
}

/// Whether a literal is in a language, such as `en`, or in a part of it, such as `en-GB`.
fn in_language(literal: &Literal, language: Option<&str>) -> bool {
    let Some(language) = language else {
        return true;
    };
    literal.language().is_some_and(|tag| {
        let (start, rest) = tag.split_at_checked(language.len()).unwrap_or_default();
        start.eq_ignore_ascii_case(language) && (rest.is_empty() || rest.starts_with('-'))
    })
}

const ONE_INDEX: &str = "text: this index has only the literals of the default graph; to search \
                         in GRAPH or with FROM, pass a DatasetIndex";

/// Says which literals are in a triple of a graph.
struct Present<'a> {
    graph: &'a Graph,
    /// The terms inside the triple terms of the graph, each with its greatest depth. Made when a
    /// literal is no object.
    inside: Option<FxHashMap<Id, usize>>,
}

impl<'a> Present<'a> {
    fn of(graph: &'a Graph) -> Self {
        Self {
            graph,
            inside: None,
        }
    }

    /// The [`Match::depth`] of a literal, `None` if it is in no triple.
    fn depth(&mut self, id: Id) -> Option<usize> {
        let graph = self.graph;
        let is_object = |id| graph.store().estimate(&[None, None, Some(id)]) > 0;
        if is_object(id) {
            return Some(0);
        }
        let inside = self.inside.get_or_insert_with(|| {
            let triples = graph
                .dict()
                .iter()
                .filter(|(id, parts)| matches!(parts, TermParts::Triple(_)) && is_object(*id));
            let mut open: FxHashSet<Id> = triples.map(|(id, _)| id).collect();
            let mut inside = FxHashMap::default();
            let mut depth = 0;
            while !open.is_empty() {
                depth += 1;
                let mut next = FxHashSet::default();
                for id in open {
                    if let TermParts::Triple(terms) = graph.dict().term_parts(id) {
                        next.extend(terms.into_iter().filter(|term| !is_inline(*term)));
                    }
                }
                inside.extend(next.iter().map(|&id| (id, depth)));
                open = next;
            }
            inside
        });
        inside.get(&id).copied()
    }
}

/// `inner` with the tables that `next` gives for its requests, in the order in which
/// [`for_each_part`] finds them.
fn filled(
    inner: &GraphPattern,
    check: bool,
    mut next: impl FnMut() -> Vec<Match>,
) -> Result<GraphPattern, String> {
    let mut inner = inner.clone();
    for_each_part(&mut inner, &mut |part| {
        if let GraphPattern::Bgp { patterns } = part {
            if patterns.iter().any(is_magic) {
                let (rest, requests) = split(std::mem::take(patterns))?;
                let tables = requests.into_iter().map(|request| (request, next()));
                *part = join(rest, tables.collect(), check);
            }
        }
        Ok(())
    })?;
    Ok(inner)
}

/// All matches of several graphs, each literal once. It has the same score in all of them.
fn distinct(mut found: Vec<Vec<Match>>) -> Vec<Match> {
    if found.len() < 2 {
        return found.pop().unwrap_or_default();
    }
    let mut places: FxHashMap<Literal, usize> = FxHashMap::default();
    let mut all: Vec<Match> = Vec::new();
    for one in found.into_iter().flatten() {
        let place = *places.entry(one.literal.clone()).or_insert(all.len());
        match all.get_mut(place) {
            Some(same) => same.depth = same.depth.max(one.depth),
            None => all.push(one),
        }
    }
    all
}

/// Whether a pattern has no solution, whatever is in the graph.
fn matches_nothing(p: &GraphPattern) -> bool {
    match p {
        GraphPattern::Values { bindings, .. } => bindings.is_empty(),
        GraphPattern::Join { left, right } | GraphPattern::Lateral { left, right } => {
            matches_nothing(left) || matches_nothing(right)
        }
        GraphPattern::Union { left, right } => matches_nothing(left) && matches_nothing(right),
        GraphPattern::LeftJoin { left: inner, .. }
        | GraphPattern::Minus { left: inner, .. }
        | GraphPattern::Filter { inner, .. }
        | GraphPattern::Extend { inner, .. }
        | GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Graph { inner, .. }
        | GraphPattern::Project { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => matches_nothing(inner),
        // Without GROUP BY there is a solution for no solutions.
        GraphPattern::Group {
            inner, variables, ..
        } => !variables.is_empty() && matches_nothing(inner),
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Service { .. } => {
            false
        }
    }
}

/// The `UNION` of all parts, nested as little as possible.
fn union(mut parts: Vec<GraphPattern>) -> Option<GraphPattern> {
    while parts.len() > 1 {
        let mut pairs = parts.into_iter();
        parts = Vec::with_capacity(pairs.len().div_ceil(2));
        while let Some(left) = pairs.next() {
            parts.push(match pairs.next() {
                None => left,
                Some(right) => GraphPattern::Union {
                    left: Box::new(left),
                    right: Box::new(right),
                },
            });
        }
    }
    parts.pop()
}

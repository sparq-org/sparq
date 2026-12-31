//! Send the requests that [`Select::requests`](crate::select::Select::requests) plans and join
//! the answers as they arrive.
//!
//! Each request group is one leaf of a left-deep join, in the order that
//! [`plan_bgp`](sparq_fedplan::plan_bgp) chooses. Where the planner picks a bind join, the
//! solutions found so far go to the sources as `VALUES` blocks. All other joins run in a
//! [`StreamingJoin`].
//!
//! Some endpoints return only their first solutions, and say so. Then they are asked again for
//! smaller parts of the answer.

use crate::operators::{
    bgp_vars, fetch_leaf_relation, has_blank, natural_join, rel_row_project, separate_blanks,
};
use crate::planner::pattern_vars;
use crate::pushdown::{bind_block_size, render_values_block, Nested};
use crate::select::{all_true, Request, Select};
use crate::{
    group_vars, parse_srj, Capability, FedError, FederatedSource, FilterClass, Interface,
    InterpError, Relation, ScatterPool, Solution, SolutionSink, SolutionStream, SourceResolver,
    StreamOptions, StreamingJoin, SubQuery,
};
use oxrdf::{Literal, Term as RdfTerm, Variable};
use spargebra::algebra::{Expression, Function, GraphPattern as G};
use spargebra::{Query, SparqlParser};
use sparq_fedplan::{
    plan_bgp, JoinAlgo, JoinNode, PatternSources, PlanOptions, SourceDescriptor, Term,
    TriplePattern,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

pub(crate) type Source = Arc<dyn FederatedSource + Send + Sync>;

/// The solutions of the patterns. The caller applies the [`Select::residual`] filters, then
/// ORDER BY, the projection and LIMIT.
pub struct Answers {
    /// The solutions, as they arrive, in no defined order. Solutions that differ only in
    /// variables left out of `vars` stay separate.
    pub solutions: SolutionStream,
    /// The variables of each solution. Variables that the query does not need are left out.
    pub vars: Vec<String>,
}

impl Select {
    /// The filters that these requests don't apply. The requests for the same patterns go to
    /// different sources, so a filter counts only if each of them has it.
    pub fn residual(&self, requests: &[Request]) -> Option<Expression> {
        let applied = |i: usize, r: &Request| {
            let mut same = requests.iter().filter(|s| s.group.patterns == r.group.patterns);
            same.all(|s| s.pushed.pushed_filters.contains(&i))
        };
        let left = (0..self.filters.len()).filter(|i| !requests.iter().any(|r| applied(*i, r)));
        all_true(left.map(|i| self.expressions[i].clone()).collect())
    }

    /// Send the requests for this `selection`. Source `i` is described by `descriptors[i]` and
    /// `caps[i]` and is asked through `sources[i]`.
    ///
    /// The answer is that of the merged data of all sources: a triple that several of them have
    /// counts once, and no two sources share a blank node. The names of blank nodes mean nothing
    /// outside one answer, so each answer gets its own, and the stream ends with
    /// [`FedError::BlankNode`] if two answers of one source had to be joined on a blank node.
    pub fn stream(
        &self,
        selection: &[PatternSources],
        descriptors: &[SourceDescriptor],
        caps: &[Capability],
        sources: &[Source],
        opts: &StreamOptions,
    ) -> Result<Answers, String> {
        self.stream_from(None, None, selection, descriptors, caps, sources, opts)
    }

    /// [`stream`](Self::stream), joined with the solutions in `seed`. Their variables must be
    /// bound in every row and occur in the patterns. Where that is cheaper, the sources are
    /// asked only for solutions that agree with a row of `seed`.
    ///
    /// The source `own`, if any, is in this process and has the triples with blank nodes of all
    /// the others. Its names are the same in every answer. Where it is asked for a pattern too,
    /// such triples of the others are left out.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stream_from(
        &self,
        seed: Option<Relation>,
        own: Option<usize>,
        selection: &[PatternSources],
        descriptors: &[SourceDescriptor],
        caps: &[Capability],
        sources: &[Source],
        opts: &StreamOptions,
    ) -> Result<Answers, String> {
        if descriptors.len() != sources.len() || caps.len() != sources.len() {
            return Err("Each source needs one descriptor and one capability".into());
        }
        let requests = self.requests_beside(own, selection, caps)?;
        if selection.iter().any(|p| p.candidates.is_empty()) {
            return Ok(Answers {
                solutions: SolutionStream::empty(),
                vars: self.scope.and(bgp_vars(&SourceResolver::new(&self.bgp, &[]))),
            });
        }

        // The variables that can't be blank nodes: a filter says so, or they are predicates.
        let predicate = |t: &TriplePattern| match &t.predicate {
            Term::Var(v) => Some(v.0.clone()),
            _ => None,
        };
        let mut nameless: Vec<String> = self.expressions.iter().filter_map(name_test).collect();
        nameless.extend(self.bgp.patterns.iter().filter_map(predicate));
        let plain = self.without_name_tests(own, selection, caps)?;
        let mut leaves: Vec<Leaf> = Vec::new();
        for (i, request) in requests.into_iter().enumerate() {
            // Its answer must have the variables of the filters, because they are applied here.
            let vars = self.scope.and(group_vars(&request.group, &self.bgp));
            let tested = nameless.iter().filter(|v| vars.contains(v));
            let mut shown = request.pushed.sub.project.iter().chain(tested);
            let plain = plain.get(i).map(|r| &r.pushed.sub);
            let plain = plain.filter(|sub| shown.all(|v| sub.project.contains(v)));
            let plain = plain.map(|sub| sub.sparql.clone());
            let patterns = request.group.patterns;
            let cap = &caps[request.group.source];
            let first = &self.bgp.patterns[patterns[0]];
            let fragment = matches!(cap.interface, Interface::BrTpf | Interface::Tpf);
            let index = request.group.source;
            let asked_too = (0..self.bgp.len()).filter(|i| {
                !patterns.contains(i) && selection[*i].candidates.iter().any(|c| c.source == index)
            });
            let arm = Arm {
                index,
                own: own == Some(index),
                named: false,
                terms: self.scope.terms.contains(&index),
                nested: Arc::clone(&self.scope.nested),
                nameless: nameless.clone(),
                met: Arc::clone(&self.scope.joined),
                kept: self.scope.kept.clone(),
                plain,
                source: Arc::clone(&sources[index]),
                joined: asked_too
                    .flat_map(|i| self.scope.and(pattern_vars(&self.bgp.patterns[i])))
                    .collect(),
                whole: cap.pushable_filters != FilterClass::Full,
                block: if fragment { 0 } else { bind_block_size(cap) },
                ask: if fragment {
                    Ask::Fragment(first.clone())
                } else {
                    Ask::Sparql(request.pushed.sub, None)
                },
            };
            match leaves.iter_mut().find(|l| l.patterns == patterns) {
                Some(leaf) => leaf.arms.push(arm),
                None => {
                    let vars = match &arm.ask {
                        Ask::Sparql(sub, _) => sub.project.clone(),
                        Ask::Fragment(tp) => pattern_vars(tp),
                    };
                    let rows = patterns.iter().map(|&p| selection[p].total_cardinality());
                    leaves.push(Leaf {
                        vars,
                        rows: rows.fold(f64::INFINITY, f64::min),
                        algo: None,
                        apart: false,
                        patterns,
                        arms: vec![arm],
                    })
                }
            }
        }

        let tree = plan_bgp(&self.bgp, selection, descriptors, &PlanOptions::default())
            .ok_or("Missing plan")?;
        let mut steps = Vec::new();
        order(&tree.root, &mut steps);
        let step = |leaf: &Leaf| steps.iter().position(|(p, _)| leaf.patterns.contains(p));
        leaves.sort_by_key(step);
        for leaf in &mut leaves {
            leaf.algo = step(leaf).and_then(|i| steps[i].1);
            let own = leaf.arms.iter().any(|a| a.own);
            for arm in &mut leaf.arms {
                arm.named = own && !arm.own;
            }
        }
        Ok(join_leaves(seed, leaves, opts))
    }

    /// The same requests without the filters that leave out blank nodes. There are none if that
    /// makes no difference, or if no answer is kept.
    fn without_name_tests(
        &self,
        own: Option<usize>,
        selection: &[PatternSources],
        caps: &[Capability],
    ) -> Result<Vec<Request>, String> {
        let tests: Vec<bool> =
            self.expressions.iter().map(|e| name_test(e).is_some()).collect();
        // With a LIMIT, the answers would have other solutions.
        let none = self.scope.kept.is_none() || self.limit.is_some();
        if none || own.is_none() && !tests.contains(&true) {
            return Ok(Vec::new());
        }
        let mut plain = self.clone();
        let mut test = tests.iter();
        plain.filters.retain(|_| test.next() == Some(&false));
        let mut test = tests.iter();
        plain.expressions.retain(|_| test.next() == Some(&false));
        plain.requests_beside(None, selection, caps)
    }
}

/// The variable of a filter `!isBLANK(?v)`.
fn name_test(e: &Expression) -> Option<String> {
    let Expression::Not(e) = e else {
        return None;
    };
    match &**e {
        Expression::FunctionCall(Function::IsBlank, of) => match &of[..] {
            [Expression::Variable(v)] => Some(v.as_str().to_owned()),
            _ => None,
        },
        _ => None,
    }
}

/// The first answers of the sources in one query, up to a size. If it turns out that blank nodes
/// have to be compared, parts of the query are evaluated again.
#[derive(Debug, Default)]
pub(crate) struct Kept(Mutex<Answered>);

#[derive(Debug, Default)]
struct Answered {
    terms: usize,
    answers: HashMap<(usize, String), Relation>,
}

/// The text without the dot after the last pattern, which not every request has.
fn same(text: &str) -> String {
    if text.contains(['"', '\'']) {
        // This could be in a literal.
        return text.to_owned();
    }
    text.replace(" . }", " }")
}

/// The number of terms to keep.
const KEPT: usize = 1 << 16;

impl Kept {
    fn get(&self, source: usize, text: &str) -> Option<Relation> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.answers.get(&(source, same(text))).cloned()
    }

    fn put(&self, source: usize, text: &str, answer: &Relation) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let terms = kept.terms + answer.rows.len() * answer.vars.len().max(1);
        if terms <= KEPT {
            kept.terms = terms;
            kept.answers.insert((source, same(text)), answer.clone());
        }
    }
}

/// Ask each of these sources, given with its index, for the solutions of `sub`, joined with
/// `seed` as in [`Select::stream_from`]. A solution that several sources give counts once. A
/// `VALUES` block with keys goes into each `place` of the query. The blank nodes of the source
/// `own` keep their names, and `scope` says where to put what turns up. With `apart`, two sources
/// never have the same solution. With `whole`, all solutions of a source must come in one answer.
#[cfg(feature = "federate")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn ask_each(
    seed: Option<Relation>,
    sources: &[(usize, &Source, &Capability)],
    own: Option<usize>,
    scope: &crate::pushdown::Scope,
    sub: SubQuery,
    place: String,
    rows: f64,
    apart: bool,
    whole: bool,
    opts: &StreamOptions,
) -> Answers {
    let arm = |&(index, source, cap): &(usize, &Source, &Capability)| Arm {
        index,
        own: own == Some(index),
        named: false,
        terms: false,
        nested: Arc::clone(&scope.nested),
        nameless: Vec::new(),
        met: Arc::clone(&scope.joined),
        kept: scope.kept.clone(),
        plain: None,
        source: Arc::clone(source),
        joined: Vec::new(),
        whole: whole || cap.pushable_filters != FilterClass::Full,
        block: bind_block_size(cap),
        ask: Ask::Sparql(sub.clone(), Some(place.clone())),
    };
    let leaf = Leaf {
        patterns: Vec::new(),
        vars: sub.project.clone(),
        rows,
        algo: None,
        apart,
        arms: sources.iter().map(arm).collect(),
    };
    join_leaves(seed, vec![leaf], opts)
}

/// Join the leaves in their order. After a `seed`, those that share a variable with the
/// solutions so far go first.
fn join_leaves(
    seed: Option<Relation>,
    mut leaves: Vec<Leaf>,
    opts: &StreamOptions,
) -> Answers {
    let arms = leaves.iter().map(|l| l.arms.len()).sum();
    // Every scan is queued before the first solution is read, so the queue holds them all.
    let pool = ScatterPool::new(opts.workers, arms);
    let seeds = seed.as_ref().map(|s| s.rows.len() as f64);
    let (mut vars, mut solutions) = match seed {
        Some(seed) => (
            seed.vars.clone(),
            SolutionStream::from_rows(seed.vars, seed.rows),
        ),
        None => {
            let first = leaves.remove(0);
            (first.vars.clone(), scan(first, &pool, opts))
        }
    };
    while !leaves.is_empty() {
        let next = leaves
            .iter()
            .position(|l| seeds.is_some() && l.vars.iter().any(|v| vars.contains(v)));
        let leaf = leaves.remove(next.unwrap_or(0));
        let key: Vec<String> = vars
            .iter()
            .filter(|v| leaf.vars.contains(v))
            .cloned()
            .collect();
        let bind = match seeds {
            Some(seeds) => seeds <= leaf.rows,
            None => leaf.algo == Some(JoinAlgo::Bind),
        };
        let others = leaf.arms.iter().filter(|a| !a.own);
        let block = others.map(|a| a.block).min().unwrap_or(0);
        let join = StreamingJoin::new(&vars, &leaf.vars, opts.join_opts.clone(), opts.channel_cap);
        let joined = join.out_vars().to_vec();
        solutions = if bind && block > 0 && !key.is_empty() {
            bind_join(solutions, vars, key, leaf, block, opts)
        } else {
            join.run(solutions, scan(leaf, &pool, opts))
        };
        vars = joined;
    }
    Answers { solutions, vars }
}

/// The patterns in join order, each with the algorithm that joins it to those before it.
fn order(node: &JoinNode, out: &mut Vec<(usize, Option<JoinAlgo>)>) {
    match node {
        JoinNode::Leaf { pattern, .. } => out.push((*pattern, None)),
        JoinNode::Join {
            left, right, algo, ..
        } => {
            order(left, out);
            out.push((*right, Some(*algo)));
        }
    }
}

/// One request group: the same patterns, asked at one or more sources.
struct Leaf {
    patterns: Vec<usize>,
    vars: Vec<String>,
    /// About how many solutions the sources have for this leaf.
    rows: f64,
    /// How the plan joins the leaf to those before it.
    algo: Option<JoinAlgo>,
    /// Whether two arms never have the same solution.
    apart: bool,
    arms: Vec<Arm>,
}

struct Arm {
    index: usize,
    /// Whether this is the source in this process that has the blank nodes of all others.
    own: bool,
    /// Whether to leave out triples with blank nodes, because such a source has them.
    named: bool,
    /// Whether to leave out triples with triple terms then, too.
    terms: bool,
    nested: Nested,
    /// The variables that are never blank nodes in a solution. Rows with one are left out.
    nameless: Vec<String>,
    /// Gets the variables in `joined` with a blank node.
    met: Arc<Mutex<BTreeSet<String>>>,
    kept: Option<Arc<Kept>>,
    /// The request without the filters that leave out blank nodes. If this answer is at hand, it
    /// will do, because the rows with blank nodes are left out here, too.
    plain: Option<String>,
    source: Source,
    /// The variables of the patterns that this source gets in other requests.
    joined: Vec<String>,
    ask: Ask,
    /// Whether the solutions can't be asked for in parts, except by keys.
    whole: bool,
    /// The largest `VALUES` block for this source. Zero means that it takes none.
    block: usize,
}

enum Ask {
    /// The text in the query that a `VALUES` block replaces. Without it, the block goes to the
    /// start of the WHERE clause.
    Sparql(SubQuery, Option<String>),
    Fragment(TriplePattern),
}

/// How often an answer is divided by a further digit, if a source doesn't return all of it.
const DIGITS: usize = 2;

impl Arm {
    /// Ask for the solutions with these keys, or for all if there are none, and pass them on
    /// until `send` returns false. The result is what `send` returned last.
    ///
    /// If the source limits the number of solutions, it is asked for one half of the keys and
    /// then for the other.
    fn fetch(
        &self,
        key: &[String],
        keys: &[Vec<Term>],
        vars: &[String],
        send: &mut dyn FnMut(Relation) -> bool,
    ) -> Result<bool, FedError> {
        // Without a block the source returns more than needed, never less.
        let values = (!keys.is_empty()).then(|| render_values_block(key, keys).ok()).flatten();
        // Only variables come before the first brace.
        let with_values = |text: &str| match &values {
            None => text.to_owned(),
            Some(values) => text.replacen('{', &format!("{{ {values}"), 1),
        };
        let text = match &self.ask {
            Ask::Fragment(tp) => format!("{tp:?}"),
            Ask::Sparql(sub, None) => with_values(&sub.sparql),
            // There are no keys without a place for them.
            Ask::Sparql(sub, Some(place)) => {
                sub.sparql.replace(place, values.as_deref().unwrap_or_default())
            }
        };
        let plain = self.plain.as_deref().map(with_values);
        match self.answer(&text, plain.as_deref(), vars) {
            Err(FedError::Cut(_)) if values.is_some() && keys.len() > 1 => {
                let (some, others) = keys.split_at(keys.len() / 2);
                Ok(self.fetch(key, some, vars, send)? && self.fetch(key, others, vars, send)?)
            }
            Err(FedError::Cut(e)) => self.divide(&text, "", e, vars, send),
            answer => Ok(send(answer?)),
        }
    }

    /// Ask for the solutions of this request in 16 parts, each with another next digit in the
    /// hash of the solution after `start`. `cut` says why.
    fn divide(
        &self,
        text: &str,
        start: &str,
        cut: String,
        vars: &[String],
        send: &mut dyn FnMut(Relation) -> bool,
    ) -> Result<bool, FedError> {
        for digit in "0123456789abcdef".chars() {
            let start = format!("{start}{digit}");
            let part = match &self.ask {
                Ask::Sparql(sub, _) if !self.whole && start.len() <= DIGITS => {
                    part(text, &sub.project, &start)
                }
                _ => None,
            };
            let Some(part) = part else {
                // This is a failure of the source, like any other.
                let failed = self.source.request(Box::new(|| Err(FedError::Cut(cut))))?;
                return Ok(send(failed));
            };
            let more = match self.answer(&part, None, vars) {
                Err(FedError::Cut(cut)) => self.divide(text, &start, cut, vars, send)?,
                answer => send(answer?),
            };
            if !more {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The solutions of one request, which are also those of `plain` without blank nodes.
    fn answer(
        &self,
        text: &str,
        plain: Option<&str>,
        vars: &[String],
    ) -> Result<Relation, FedError> {
        let store = self.kept.as_ref().filter(|_| !self.own);
        let kept = |text: &str| store?.get(self.index, text);
        let mut answer = match plain.and_then(kept).or_else(|| kept(text)) {
            Some(answer) => answer,
            None => {
                let answer = self.ask(text)?;
                if let Some(store) = store {
                    store.put(self.index, text, &answer);
                }
                answer
            }
        };
        if self.named {
            let blank = |term: &RdfTerm| match term {
                RdfTerm::BlankNode(_) => true,
                RdfTerm::Triple(_) => self.terms,
                _ => false,
            };
            answer.rows.retain(|row| !row.iter().flatten().any(blank));
        }
        if !self.own {
            let nameless = |v: &String| self.nameless.contains(v);
            let columns: Vec<usize> =
                (0..answer.vars.len()).filter(|&i| nameless(&answer.vars[i])).collect();
            let blank = |row: &Vec<Option<RdfTerm>>, i: usize| {
                matches!(row[i], Some(RdfTerm::BlankNode(_)))
            };
            answer.rows.retain(|row| !columns.iter().any(|&i| blank(row, i)));
            let mut terms = answer.rows.iter().flatten().flatten();
            if terms.any(|term| matches!(term, RdfTerm::Triple(_)) && has_blank(term)) {
                let mut nested = self.nested.lock().unwrap_or_else(PoisonError::into_inner);
                nested.insert(self.index);
            }
            for (i, var) in answer.vars.iter().enumerate() {
                if self.joined.contains(var) && answer.rows.iter().any(|row| blank(row, i)) {
                    let mut met = self.met.lock().unwrap_or_else(PoisonError::into_inner);
                    met.insert(var.clone());
                }
            }
            separate_blanks(&mut answer, self.index, &self.joined)?;
        }
        let project = |row: &Vec<_>| rel_row_project(&answer.vars, row, vars);
        let rows = answer.rows.iter().map(project).collect();
        Ok(Relation {
            vars: vars.to_vec(),
            rows,
        })
    }

    /// Send a request with this text.
    fn ask(&self, text: &str) -> Result<Relation, FedError> {
        let source = Arc::clone(&self.source);
        let Ask::Sparql(sub, _) = &self.ask else {
            let Ask::Fragment(tp) = &self.ask else { unreachable!() };
            let tp = tp.clone();
            let read = move || fetch_leaf_relation(source.as_ref(), &tp).map_err(failure);
            return self.source.request(Box::new(read));
        };
        let (sparql, project) = (text.to_owned(), sub.project.clone());
        let sub = SubQuery { sparql, project };
        // The source hasn't failed yet if it only wants smaller requests.
        let (sender, cut) = std::sync::mpsc::channel();
        let answer = self.source.request(Box::new(move || match source.execute(&sub) {
            Err(FedError::Cut(e)) => {
                // Nobody listens any more after a deadline.
                let _ = sender.send(e);
                Ok(Relation::default())
            }
            body => parse_srj(&body?).map_err(|e| failure(InterpError::BadSrj(e))),
        }))?;
        match cut.try_recv() {
            Ok(e) => Err(FedError::Cut(e)),
            Err(_) => Ok(answer),
        }
    }
}

/// The part of the solutions of `query` whose hash starts with these digits. Equal solutions are
/// in the same part, whatever order the source has them in.
fn part(query: &str, vars: &[String], digits: &str) -> Option<String> {
    let Ok(Query::Select { dataset, pattern, base_iri }) = SparqlParser::new().parse_query(query)
    else {
        return None;
    };
    if vars.is_empty() || matches!(pattern, G::Slice { .. }) {
        return None;
    }
    let text = |s: &str| Expression::Literal(Literal::new_simple_literal(s));
    let vars: Vec<_> = vars.iter().map(Variable::new_unchecked).collect();
    // A blank node has no text, and a variable can be without a value.
    let value = |v: &Variable| {
        let name = Expression::FunctionCall(Function::Str, vec![v.clone().into()]);
        Expression::Coalesce(vec![name, text("")])
    };
    let all = Expression::FunctionCall(Function::Concat, vars.iter().map(value).collect());
    let hash = Expression::FunctionCall(Function::Md5, vec![all]);
    let expr = Expression::FunctionCall(Function::StrStarts, vec![hash, text(digits)]);
    let pattern = G::Project {
        inner: Box::new(G::Filter { expr, inner: Box::new(pattern) }),
        variables: vars,
    };
    Some(Query::Select { dataset, pattern, base_iri }.to_string())
}

fn failure(e: InterpError) -> FedError {
    match e {
        InterpError::Source(e) => e,
        e => FedError::Transport(e.to_string()),
    }
}

/// Drops the solutions that another source of the same leaf gave before. Such a leaf is one
/// pattern. With all its variables, a solution stands for one triple of the merged data. It has
/// fewer variables only if nobody needs to know how often a solution occurs.
#[derive(Default)]
struct Merged(Option<Mutex<HashSet<Vec<Option<RdfTerm>>>>>);

impl Merged {
    fn new(arms: usize) -> Self {
        Merged((arms > 1).then(Mutex::default))
    }

    fn first(&self, row: &[Option<RdfTerm>]) -> bool {
        self.0.as_ref().is_none_or(|seen| {
            let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
            seen.insert(row.to_vec())
        })
    }
}

/// Ask every source of the leaf for all its solutions, one job for each source.
fn scan(leaf: Leaf, pool: &ScatterPool, opts: &StreamOptions) -> SolutionStream {
    let (sink, stream) = SolutionStream::bounded(opts.channel_cap);
    let merged = Arc::new(Merged::new(if leaf.apart { 1 } else { leaf.arms.len() }));
    for arm in leaf.arms {
        let (sink, vars, merged) = (sink.clone(), leaf.vars.clone(), Arc::clone(&merged));
        pool.submit(move || {
            if !sink.is_read() {
                return;
            }
            let mut rows = |answer: Relation| {
                let mut rows = answer.rows.into_iter().filter(|row| merged.first(row));
                rows.all(|row| sink.emit(Solution::new(vars.clone(), row)))
            };
            if let Err(e) = arm.fetch(&[], &[], &vars, &mut rows) {
                sink.emit_err(e);
            }
        });
    }
    stream
}

/// Join `left` with the leaf: collect solutions until they have `block` different keys, ask
/// the sources for those keys only, and join the answers with the collected solutions.
///
/// No source is asked for a blank node. It can only match in answers of its own source, which
/// are checked for it, or in the source in this process.
fn bind_join(
    left: SolutionStream,
    left_vars: Vec<String>,
    key: Vec<String>,
    mut leaf: Leaf,
    block: usize,
    opts: &StreamOptions,
) -> SolutionStream {
    let (sink, out) = SolutionStream::bounded(opts.channel_cap);
    let workers = opts.workers;
    let all = if leaf.apart { 1 } else { leaf.arms.len() };
    let own = leaf.arms.iter().position(|a| a.own);
    let own = own.map(|i| leaf.arms.remove(i));
    let leaf = Arc::new(leaf);
    // Set when a request fails: send no further requests.
    let stop = Arc::new(AtomicBool::new(false));
    thread::spawn(move || {
        // The source in this process is asked once for everything.
        let mut local: HashMap<Vec<Option<RdfTerm>>, Vec<Vec<Option<RdfTerm>>>> = HashMap::new();
        if let Some(own) = own {
            let mut keep = |answer: Relation| {
                for row in answer.rows {
                    let k = rel_row_project(&answer.vars, &row, &key);
                    local.entry(k).or_default().push(row);
                }
                true
            };
            if let Err(e) = own.fetch(&[], &[], &leaf.vars, &mut keep) {
                sink.emit_err(e);
                return;
            }
        }
        // Its own pool: these jobs wait for the reader of `out`, which may itself be a bind join.
        let pool = ScatterPool::new(workers, workers);
        let ask = |rows: Vec<Vec<Option<RdfTerm>>>, keys: HashSet<Vec<Option<RdfTerm>>>| {
            // Another source can have a triple of this process too, if it has a triple term.
            let merged = Merged::new(all);
            let mine = keys.iter().filter_map(|k| local.get(k)).flatten();
            let mine = Relation {
                vars: leaf.vars.clone(),
                rows: mine.filter(|row| merged.first(row)).cloned().collect(),
            };
            let left = Relation {
                vars: left_vars.clone(),
                rows,
            };
            // A blank node only has a name in this process.
            let named = |k: &&Vec<Option<RdfTerm>>| !k.iter().flatten().any(has_blank);
            let keys: Vec<_> = keys.iter().filter(named).collect();
            let arms = if keys.is_empty() { 0 } else { leaf.arms.len() };
            // If one can't be written, the sources are asked for everything.
            let keys: Option<Vec<Vec<Term>>> = keys.into_iter().map(|k| values(k)).collect();
            let shared = Arc::new((left, key.clone(), keys.unwrap_or_default(), merged));
            let send = |sink: &SolutionSink, left: &Relation, answer: &Relation| {
                let Relation { vars, rows } = natural_join(left, answer);
                let mut rows = rows.into_iter();
                rows.all(|row| sink.emit(Solution::new(vars.clone(), row)))
            };
            // The solutions of this process go out in a job too: the reader may not read yet.
            if !mine.rows.is_empty() {
                let (sink, stop, shared) = (sink.clone(), Arc::clone(&stop), Arc::clone(&shared));
                pool.submit(move || {
                    if !send(&sink, &shared.0, &mine) {
                        stop.store(true, Ordering::Relaxed);
                    }
                });
            }
            for arm in 0..arms {
                let (sink, stop, shared) = (sink.clone(), Arc::clone(&stop), Arc::clone(&shared));
                let leaf = Arc::clone(&leaf);
                pool.submit(move || {
                    if stop.load(Ordering::Relaxed) || !sink.is_read() {
                        return;
                    }
                    let (left, key, keys, merged) = &*shared;
                    let mut join = |mut answer: Relation| {
                        answer.rows.retain(|row| merged.first(row));
                        send(&sink, left, &answer)
                    };
                    let read = leaf.arms[arm].fetch(key, keys, &leaf.vars, &mut join);
                    let read = read.unwrap_or_else(|e| {
                        sink.emit_err(e);
                        false
                    });
                    if !read {
                        stop.store(true, Ordering::Relaxed);
                    }
                });
            }
        };
        let mut rows = Vec::new();
        let mut keys = HashSet::new();
        for item in left {
            if stop.load(Ordering::Relaxed) || !sink.is_read() {
                return;
            }
            let solution = match item {
                Ok(solution) => solution,
                Err(e) => {
                    sink.emit_err(e);
                    return;
                }
            };
            let k = rel_row_project(&solution.vars, &solution.cells, &key);
            if keys.len() == block && !keys.contains(&k) {
                ask(std::mem::take(&mut rows), std::mem::take(&mut keys));
            }
            keys.insert(k);
            rows.push(solution.cells);
        }
        if !rows.is_empty() {
            ask(rows, keys);
        }
    });
    out
}

/// One row of a `VALUES` block, or `None` if a term can't be written there.
fn values(key: &[Option<RdfTerm>]) -> Option<Vec<Term>> {
    key.iter()
        .map(|term| match term {
            Some(RdfTerm::NamedNode(n)) => Some(Term::Iri(n.as_str().to_owned())),
            Some(RdfTerm::Literal(l)) => Some(Term::Literal(l.to_string())),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_kept_up_to_a_size() {
        let answer = |vars: usize, rows: usize| Relation {
            vars: (0..vars).map(|v| v.to_string()).collect(),
            rows: vec![vec![None; vars]; rows],
        };
        let kept = Kept::default();
        kept.put(0, "a", &answer(3, 5));
        // A solution without variables takes space too.
        kept.put(0, "b", &answer(0, 7));
        assert_eq!(kept.0.lock().unwrap().terms, 22);
        kept.put(1, "c", &answer(2, (KEPT - 22) / 2 + 1));
        assert!(kept.get(1, "c").is_none());
        kept.put(1, "c", &answer(2, (KEPT - 22) / 2));
        assert_eq!(kept.get(1, "c").unwrap().rows.len(), (KEPT - 22) / 2);
        assert!(kept.get(0, "c").is_none());
    }
}

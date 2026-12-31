//! Send the requests that [`Select::requests`](crate::select::Select::requests) plans and join
//! the answers as they arrive.
//!
//! Each request group is one leaf of a left-deep join, in the order that
//! [`plan_bgp`](sparq_fedplan::plan_bgp) chooses. A planned bind join uses `VALUES`
//! when there are shared variables and every arm supports binding blocks through
//! SPARQL. Other joins use [`StreamingJoin`].

use crate::operators::{bgp_vars, fetch_leaf_relation, natural_join, rel_row_project};
use crate::planner::pattern_vars;
use crate::pushdown::{bind_block_size, render_values_block};
use crate::select::{Request, Select};
use crate::{
    parse_srj, Capability, FedError, FederatedSource, Interface, InterpError, Relation,
    ScatterPool, Solution, SolutionStream, SourceResolver, StreamOptions, StreamingJoin, SubQuery,
};
use oxrdf::{BlankNode, Term as RdfTerm, Triple};
use spargebra::algebra::Expression;
use sparq_fedplan::{
    plan_bgp, JoinAlgo, JoinNode, PatternSources, PlanOptions, SourceDescriptor, Term,
    TriplePattern,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

type Source = Arc<dyn FederatedSource + Send + Sync>;

/// The solutions of the patterns. The caller applies the [`Select::residual`] filters, then
/// ORDER BY, the projection and LIMIT.
pub struct Answers {
    /// The solutions, as they arrive. Duplicates are kept, and there is no defined order.
    pub solutions: SolutionStream,
    /// Variables in solution order. Intermediate answers can include extra variables.
    pub vars: Vec<String>,
}

impl Select {
    /// The filters that none of these requests applies.
    pub fn residual(&self, requests: &[Request]) -> Option<Expression> {
        (0..self.filters.len())
            .filter(|i| !requests.iter().any(|r| r.pushed.pushed_filters.contains(i)))
            .map(|i| self.expressions[i].clone())
            .reduce(|a, b| Expression::And(Box::new(a), Box::new(b)))
    }

    /// Send the requests for this `selection`. Source `i` is described by `descriptors[i]` and
    /// `caps[i]` and is asked through `sources[i]`.
    ///
    /// A pattern kept for several sources gets all their solutions, as SPARQL's UNION would.
    /// The names of blank nodes mean nothing outside one answer, so each answer gets its own,
    /// and the stream ends with an error if two answers had to be joined on a blank node.
    pub fn stream(
        &self,
        selection: &[PatternSources],
        descriptors: &[SourceDescriptor],
        caps: &[Capability],
        sources: &[Source],
        opts: &StreamOptions,
    ) -> Result<Answers, String> {
        if descriptors.len() != sources.len() || caps.len() != sources.len() {
            return Err("Each source needs one descriptor and one capability".into());
        }
        let requests = self.requests(selection, caps)?;
        if selection.iter().any(|p| p.candidates.is_empty()) {
            return Ok(Answers {
                solutions: SolutionStream::empty(),
                vars: bgp_vars(&SourceResolver::new(&self.bgp, &[])),
            });
        }

        let mut leaves: Vec<Leaf> = Vec::new();
        for request in requests {
            let patterns = request.group.patterns;
            let cap = &caps[request.group.source];
            let first = &self.bgp.patterns[patterns[0]];
            let fragment = matches!(cap.interface, Interface::BrTpf | Interface::Tpf);
            let arm = Arm {
                source: Arc::clone(&sources[request.group.source]),
                block: if fragment { 0 } else { bind_block_size(cap) },
                ask: if fragment {
                    Ask::Fragment(first.clone())
                } else {
                    Ask::Sparql(request.pushed.sub)
                },
            };
            match leaves.iter_mut().find(|l| l.patterns == patterns) {
                Some(leaf) => leaf.arms.push(arm),
                None => {
                    let vars = match &arm.ask {
                        Ask::Sparql(sub) => sub.project.clone(),
                        Ask::Fragment(tp) => pattern_vars(tp),
                    };
                    let joins = |v: &String| {
                        self.bgp.patterns.iter().enumerate().any(|(i, tp)| {
                            !patterns.contains(&i) && tp.vars().iter().any(|t| t.0 == *v)
                        })
                    };
                    leaves.push(Leaf {
                        joined: vars.iter().map(joins).collect(),
                        vars,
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

        let arms = leaves.iter().map(|l| l.arms.len()).sum();
        // Every scan is queued before the first solution is read, so the queue holds them all.
        let pool = ScatterPool::new(opts.workers, arms);
        let mut leaves = leaves.into_iter();
        let first = leaves.next().ok_or("Missing pattern")?;
        let mut vars = first.vars.clone();
        let mut solutions = scan(first, &pool, opts);
        for leaf in leaves {
            let key: Vec<String> = vars
                .iter()
                .filter(|v| leaf.vars.contains(v))
                .cloned()
                .collect();
            let algo = step(&leaf).and_then(|i| steps[i].1);
            let block = leaf.arms.iter().map(|a| a.block).min().unwrap_or(0);
            let join =
                StreamingJoin::new(&vars, &leaf.vars, opts.join_opts.clone(), opts.channel_cap);
            let joined = join.out_vars().to_vec();
            solutions = if algo == Some(JoinAlgo::Bind) && block > 0 && !key.is_empty() {
                bind_join(solutions, vars, key, leaf, block, opts)
            } else {
                join.run(solutions, scan(leaf, &pool, opts))
            };
            vars = joined;
        }
        Ok(Answers { solutions, vars })
    }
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
    /// For each variable, whether a pattern of another leaf uses it too.
    joined: Vec<bool>,
    arms: Vec<Arm>,
}

struct Arm {
    source: Source,
    ask: Ask,
    /// The largest `VALUES` block for this source. Zero means that it takes none.
    block: usize,
}

enum Ask {
    Sparql(SubQuery),
    Fragment(TriplePattern),
}

impl Arm {
    fn fetch(&self, values: &str, vars: &[String], joined: &[bool]) -> Result<Relation, FedError> {
        let answer = match &self.ask {
            Ask::Fragment(tp) => fetch_leaf_relation(self.source.as_ref(), tp),
            Ask::Sparql(sub) => {
                // The first brace opens the WHERE clause: only variables come before it.
                let sparql = sub.sparql.replacen('{', &format!("{{ {values}"), 1);
                self.source
                    .execute(&SubQuery {
                        sparql,
                        project: sub.project.clone(),
                    })
                    .map_err(InterpError::Source)
                    .and_then(|body| parse_srj(&body).map_err(InterpError::BadSrj))
            }
        };
        let answer = answer.map_err(|e| match e {
            InterpError::Source(e) => e,
            e => FedError::Transport(e.to_string()),
        })?;
        static ANSWERS: AtomicUsize = AtomicUsize::new(0);
        let scope = ANSWERS.fetch_add(1, Ordering::Relaxed);
        let mut rows = Vec::with_capacity(answer.rows.len());
        for row in &answer.rows {
            let mut row = rel_row_project(&answer.vars, row, vars);
            for (cell, joined) in row.iter_mut().zip(joined) {
                if let Some(term) = cell {
                    if rename_blanks(term, scope) && *joined {
                        return Err(FedError::Unsupported(
                            "two answers would have to be joined on a blank node".into(),
                        ));
                    }
                }
            }
            rows.push(row);
        }
        Ok(Relation {
            vars: vars.to_vec(),
            rows,
        })
    }
}

/// Give the blank nodes of one answer their own names. Returns whether there are any.
fn rename_blanks(term: &mut RdfTerm, scope: usize) -> bool {
    match term {
        RdfTerm::BlankNode(b) => {
            *b = BlankNode::new_unchecked(format!("a{scope}_{}", b.as_str()));
            true
        }
        RdfTerm::Triple(t) => {
            let mut subject = RdfTerm::from(t.subject.clone());
            let mut object = t.object.clone();
            let found = rename_blanks(&mut subject, scope) | rename_blanks(&mut object, scope);
            if let (true, Ok(subject)) = (found, subject.try_into()) {
                **t = Triple {
                    subject,
                    predicate: t.predicate.clone(),
                    object,
                };
            }
            found
        }
        _ => false,
    }
}

/// Ask every source of the leaf for all its solutions, one job for each source.
fn scan(leaf: Leaf, pool: &ScatterPool, opts: &StreamOptions) -> SolutionStream {
    let (sink, stream) = SolutionStream::bounded(opts.channel_cap);
    for arm in leaf.arms {
        let (sink, vars, joined) = (sink.clone(), leaf.vars.clone(), leaf.joined.clone());
        pool.submit(move || match arm.fetch("", &vars, &joined) {
            Ok(answer) => {
                for row in answer.rows {
                    if !sink.emit(Solution::new(vars.clone(), row)) {
                        return;
                    }
                }
            }
            Err(e) => {
                sink.emit_err(e);
            }
        });
    }
    stream
}

/// Join `left` with the leaf: collect solutions until they have `block` different keys, ask
/// the sources for those keys only, and join the answers with the collected solutions.
fn bind_join(
    left: SolutionStream,
    left_vars: Vec<String>,
    key: Vec<String>,
    leaf: Leaf,
    block: usize,
    opts: &StreamOptions,
) -> SolutionStream {
    let (sink, out) = SolutionStream::bounded(opts.channel_cap);
    let workers = opts.workers;
    let leaf = Arc::new(leaf);
    // Set when a request fails or nobody reads `out` any more: send no further requests.
    let stop = Arc::new(AtomicBool::new(false));
    thread::spawn(move || {
        // Its own pool: these jobs wait for the reader of `out`, which may itself be a bind join.
        let pool = ScatterPool::new(workers, workers);
        let ask = |rows: Vec<Vec<Option<RdfTerm>>>, keys: HashSet<Vec<Option<RdfTerm>>>| {
            let (sink, leaf, key) = (sink.clone(), Arc::clone(&leaf), key.clone());
            let stop = Arc::clone(&stop);
            let left = Relation {
                vars: left_vars.clone(),
                rows,
            };
            pool.submit(move || {
                // Without a block the source returns more than needed, never less.
                let keys: Option<Vec<Vec<Term>>> = keys.iter().map(|k| values(k)).collect();
                let values = keys
                    .and_then(|keys| render_values_block(&key, &keys).ok())
                    .unwrap_or_default();
                for arm in &leaf.arms {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let read = match arm.fetch(&values, &leaf.vars, &leaf.joined) {
                        Ok(answer) => {
                            let Relation { vars, rows } = natural_join(&left, &answer);
                            rows.into_iter()
                                .all(|row| sink.emit(Solution::new(vars.clone(), row)))
                        }
                        Err(e) => {
                            sink.emit_err(e);
                            false
                        }
                    };
                    if !read {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
            });
        };
        let mut rows = Vec::new();
        let mut keys = HashSet::new();
        for item in left {
            if stop.load(Ordering::Relaxed) {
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

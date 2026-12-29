//! The written and proposed orders use the same cardinalities. Only the
//! ranges that can start from keys of an earlier input differ in cost.

use super::*;
use PropertyPathExpression as P;

struct Relation {
    rows: f64,
    starts: f64,
    ends: f64,
    reads: f64,
    // Only this upper bound, never a selectivity estimate, can prove that
    // skipping the ordinary relation preserves a working-set limit.
    bound: usize,
}

fn relation(graph: &Graph, path: &P, in_closure: bool) -> Relation {
    let n = graph.store().len();
    let nodes = n as f64;
    match path {
        P::NamedNode(p) => {
            let id = graph.id_of(&Term::NamedNode(p.clone()));
            let pattern = [None, id, None];
            let count = id.map_or(0, |_| graph.store().estimate(&pattern));
            Relation {
                rows: count as f64,
                reads: count as f64,
                starts: pattern_var_ndv(graph, &pattern, 0, count).min(count as f64),
                ends: pattern_var_ndv(graph, &pattern, 2, count).min(count as f64),
                bound: count,
            }
        }
        P::NegatedPropertySet(_) => Relation {
            rows: nodes,
            reads: nodes,
            starts: nodes / EDGES_PER_NODE,
            ends: nodes / EDGES_PER_NODE,
            bound: n,
        },
        P::Reverse(p) => {
            let r = relation(graph, p, in_closure);
            Relation {
                starts: r.ends,
                ends: r.starts,
                ..r
            }
        }
        P::Alternative(a, b) => {
            let (l, r) = (
                relation(graph, a, in_closure),
                relation(graph, b, in_closure),
            );
            Relation {
                rows: l.rows + r.rows,
                reads: l.reads + r.reads,
                starts: l.starts + r.starts,
                ends: l.ends + r.ends,
                bound: l.bound.saturating_add(r.bound),
            }
        }
        P::Sequence(a, b) => {
            let (l, r) = (
                relation(graph, a, in_closure),
                relation(graph, b, in_closure),
            );
            let rows = l.rows * r.rows / l.ends.max(r.starts).max(1.0);
            Relation {
                rows,
                reads: l.reads + r.reads + rows,
                starts: l.starts.min(rows),
                ends: r.ends.min(rows),
                bound: l.bound.max(1).saturating_mul(r.bound.max(1)),
            }
        }
        P::OneOrMore(_) | P::ZeroOrMore(_) | P::ZeroOrOne(_) => {
            let repeat = path_walk::repetition(path);
            let inner = relation(graph, repeat.inner, in_closure || repeat.closure);
            let mut rows = inner.rows;
            let mut bound = inner.bound;
            if repeat.closure {
                // Only the outermost closure prices the extra hops. An inner
                // factor would multiply the allowance for the same traversal.
                if !in_closure {
                    rows *= CLOSURE_GROWTH;
                }
                rows = rows.min(inner.starts * inner.ends);
                let domain = bound.min(n.saturating_mul(2));
                bound = bound.max(domain.saturating_mul(domain));
            }
            if repeat.identity {
                rows += nodes;
                bound = bound.saturating_add(n.saturating_mul(2));
            }
            Relation {
                rows,
                starts: if repeat.identity { nodes } else { inner.starts },
                ends: if repeat.identity { nodes } else { inner.ends },
                reads: inner.reads + rows,
                bound,
            }
        }
    }
}

/// Estimated rows and the number of distinct values in each column.
#[derive(Default)]
pub(super) struct Size {
    pub(super) rows: f64,
    pub(super) keys: FxHashMap<Variable, f64>,
}

impl Size {
    pub(super) fn outer(b: &Bindings) -> Self {
        let rows = b.rows.len() as f64;
        let keys = b.vars.iter().cloned().map(|v| (v, rows)).collect();
        Self { rows, keys }
    }

    pub(super) fn shares(&self, other: &Self) -> bool {
        other.keys.keys().any(|v| self.keys.contains_key(v))
    }

    pub(super) fn output(&self, other: &Self) -> f64 {
        let mut rows = self.rows * other.rows;
        for (v, &ndv) in &other.keys {
            if let Some(&known) = self.keys.get(v) {
                rows /= ndv.max(known).max(1.0);
            }
        }
        rows
    }

    pub(super) fn join(&mut self, other: &Self) {
        self.rows = self.output(other);
        for (v, &ndv) in &other.keys {
            let old = self.keys.entry(v.clone()).or_insert(ndv);
            *old = old.min(ndv);
        }
        for n in self.keys.values_mut() {
            *n = n.min(self.rows);
        }
    }
}

pub(super) struct Unit<'a> {
    pub(super) pattern: Cow<'a, G>,
    pub(super) size: Size,
    pub(super) reads: f64,
    pub(super) bound: Option<usize>,
}

impl<'a> Unit<'a> {
    pub(super) fn new(graph: &Graph, pattern: Cow<'a, G>) -> Result<Self, String> {
        let (size, reads, bound) = match pattern.as_ref() {
            G::Bgp { patterns } => {
                let prepared = prepare_bgp(graph, patterns)?;
                let (rows, keys) = estimate_block(graph, &prepared);
                let bound = prepared
                    .iter()
                    .fold(1usize, |b, p| b.saturating_mul(p.est.max(1)));
                (Size { rows, keys }, rows, Some(bound))
            }
            G::Path {
                subject,
                path,
                object,
            } => {
                let r = relation(graph, path, false);
                let mut rows = r.rows;
                let mut reads = r.reads;
                let mut keys = FxHashMap::default();
                let mut bound = Some(r.bound);
                for (end, ndv) in [(subject, r.starts), (object, r.ends)] {
                    if let Some(var) = tp_var(end) {
                        if keys.insert(var, ndv).is_some() {
                            // The ordinary evaluator uses a cycle test for equal ends.
                            rows = rows.min(ndv);
                        }
                    } else {
                        rows /= ndv.max(1.0);
                        reads /= ndv.max(1.0);
                        // Concrete endpoints may introduce a local term.
                        bound = None;
                    }
                }
                (Size { rows, keys }, reads, bound)
            }
            other => {
                let rows = whole_rows(graph, other);
                let mut keys = FxHashMap::default();
                other.on_in_scope_variable(|v| {
                    if !keys.contains_key(v) {
                        keys.insert(v.clone(), rows);
                    }
                });
                let bound = match other {
                    G::Values { bindings, .. }
                        if budget::working_set_limited()
                            && bindings
                                .iter()
                                .flatten()
                                .flatten()
                                .all(|t| graph.id_of(&ground_to_term(t)).is_some()) =>
                    {
                        Some(bindings.len())
                    }
                    _ => None,
                };
                (Size { rows, keys }, rows, bound)
            }
        };
        Ok(Self {
            pattern,
            size,
            reads,
            bound,
        })
    }

    pub(super) fn path(&self) -> bool {
        matches!(self.pattern.as_ref(), G::Path { .. })
    }

    /// The written join already substitutes small columns of IRIs into
    /// nonnullable paths. VALUES lets us prove that without executing it.
    pub(super) fn already_seeded(&self, first: &Self) -> bool {
        let (
            G::Path { path, .. },
            G::Values {
                variables,
                bindings,
            },
        ) = (self.pattern.as_ref(), first.pattern.as_ref())
        else {
            return false;
        };
        sip::enabled()
            && bindings.len() <= SIP_MAX_SMALL_ROWS
            && !path_nullable(path)
            && variables.iter().enumerate().any(|(i, v)| {
                self.size.keys.contains_key(v)
                    && bindings
                        .iter()
                        .all(|row| matches!(row.get(i), Some(Some(GroundTerm::NamedNode(_)))))
            })
    }

    /// Each lookup pays for the range seek and every match at that key.
    /// A complete scan remains cheaper when most of the domain is known.
    pub(super) fn cost(&self, known: &Size) -> f64 {
        if !matches!(self.pattern.as_ref(), G::Path { .. } | G::Bgp { .. }) {
            return self.reads;
        }
        self.size.keys.iter().fold(self.reads, |cost, (var, &ndv)| {
            let Some(&keys) = known.keys.get(var) else {
                return cost;
            };
            cost.min(keys * (BIND_PROBE_COST as f64 + self.reads / ndv.max(1.0)))
        })
    }
}

/// The whole operand retains its scopes, filters and modifiers. An extension
/// produces exactly one solution per input, including on an expression error.
fn whole_rows(graph: &Graph, p: &G) -> f64 {
    match p {
        G::Values { bindings, .. } => bindings.len() as f64,
        G::Bgp { patterns } if patterns.is_empty() => 1.0,
        // A longer block costs more to plan than its estimate is worth here.
        G::Bgp { patterns } if patterns.len() <= MAX_OPERANDS => prepare_bgp(graph, patterns)
            .map(|prepared| estimate_block(graph, &prepared).0)
            .unwrap_or(graph.store().len() as f64),
        G::Extend { inner, .. }
        | G::Project { inner, .. }
        | G::Filter { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner } => whole_rows(graph, inner),
        G::Union { left, right } => whole_rows(graph, left) + whole_rows(graph, right),
        _ => graph.store().len().max(1) as f64,
    }
}

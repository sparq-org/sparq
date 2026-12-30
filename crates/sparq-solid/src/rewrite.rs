//! Query rewriting for the two session-query paths (design doc §4.4 / §5):
//!
//! 1. **GRAPH wrapping** (always for [`rewrite_for`] and [`wrap_for_view`],
//!    on request for [`wrap_for_view_opt_in`]). Every default-graph
//!    triple/path pattern is wrapped in `GRAPH ?__sgN { … }` (fresh variable per
//!    pattern, joined above — cross-document joins keep working; this is the standard
//!    union-default-graph emulation, modulo duplicate rows when the same triple is
//!    asserted in several accessible graphs);
//! 2. **dataset-clause injection** ([`rewrite_for`] = step 1 + this, the v1/portability
//!    path): the dataset clause is replaced by `FROM NAMED <g>` for exactly the
//!    authorized graphs (intersected with any pre-existing FROM NAMED), so `GRAPH`
//!    patterns range over the authorized set only — enforced by the engine's
//!    `build_active` semantics (the store's own graphs do not leak in; absent graphs
//!    are empty).
//!
//! The honest cost of step 2: `build_active` decodes + rebuilds every listed graph PER
//! QUERY. The default `DatasetView` path (engine L1, design doc §5) deletes that copy:
//! it needs only step 1, because graph visibility is enforced by the view itself
//! (O(1) hash check, zero copy) — see [`crate::PodStore::query_as`].

use oxrdf::{NamedNode, Variable};
use sparq_engine::PreparedQuery;
use spargebra::algebra::{
    AggregateExpression, Expression, GraphPattern, OrderExpression, QueryDataset,
};
use spargebra::term::NamedNodePattern;
use spargebra::{Query, SparqlParser};
use std::collections::HashSet;

/// Bounds on the copies of the `FROM NAMED` list that [`limit_graph_patterns`] makes for
/// several `GRAPH ?g` patterns: names, and bytes in those names.
const MAX_GRAPH_FILTER_ENTRIES: usize = 65_536;
const MAX_GRAPH_FILTER_BYTES: usize = 4 << 20;

/// Rewrite `sparql` so it can only see `allowed` named graphs. Returns the rewritten
/// query string (parse → transform → serialize round-trip).
///
/// Two transformations (see the module docs for the why):
///
/// 1. default-graph triple/path patterns get wrapped in `GRAPH ?fresh { … }`
///    (per-pattern fresh variables — union-default emulation, cross-document joins
///    keep working);
/// 2. the dataset clause becomes `FROM NAMED <g>` for exactly the `allowed` graphs,
///    intersected with any `FROM NAMED` the query already carried (a query can
///    restrict further, never widen). `FROM` (default-graph) clauses are dropped —
///    pod data never lives in the store default graph.
///
/// Fail-closed invariant: an empty `allowed` set yields a query over a single
/// reserved **sentinel** graph (`<urn:sparq:nothing>`, guaranteed absent — the loader
/// strips reserved graphs), because an empty `FROM NAMED` list would not survive the
/// serialize→reparse round-trip and the store's graphs would leak back in.
///
/// [`crate::PodStore::query_as_rewrite`] executes this transformation directly.
/// Prefer it for session reads: in this text `COUNT(DISTINCT *)` also counts the added
/// graph variables, and a `SELECT *` without variables of its own shows them.
///
/// # Errors
///
/// Returns `Err` if `sparql` is not a valid SPARQL query (SELECT / ASK / CONSTRUCT /
/// DESCRIBE), or its VERSION announcements are unsupported or incompatible.
///
/// # Examples
///
/// ```
/// use oxrdf::NamedNode;
/// use sparq_solid::rewrite_for;
///
/// let allowed = [NamedNode::new("https://pod.ex/notes/n1").unwrap()];
/// let q = rewrite_for("SELECT ?t WHERE { ?s <https://ex.dev/ns#title> ?t }", &allowed)?;
/// assert!(q.contains("FROM NAMED <https://pod.ex/notes/n1>"));
/// assert!(q.contains("GRAPH ?__sg0")); // the pattern now ranges over authorized graphs
///
/// // empty set -> the absent sentinel graph keeps the dataset clause fail-closed
/// let none = rewrite_for("SELECT ?t WHERE { ?s ?p ?t }", &[])?;
/// assert!(none.contains("FROM NAMED <urn:sparq:nothing>"));
/// # Ok::<(), String>(())
/// ```
pub fn rewrite_for(sparql: &str, allowed: &[NamedNode]) -> Result<String, String> {
    Rewrite::Named(allowed).render(sparql)
}

fn restrict_dataset(q: &mut Query, allowed: &[NamedNode]) {
    let dataset = match q {
        Query::Select { dataset, .. }
        | Query::Construct { dataset, .. }
        | Query::Describe { dataset, .. }
        | Query::Ask { dataset, .. } => dataset,
    };
    // restrict the dataset: FROM NAMED = allowed (∩ pre-existing), FROM = nothing
    let mut named: Vec<NamedNode> = match dataset.as_ref().and_then(|d| d.named.clone()) {
        Some(existing) => existing.into_iter().filter(|g| allowed.contains(g)).collect(),
        None => allowed.to_vec(),
    };
    if named.is_empty() {
        // an EMPTY FROM NAMED list would vanish in the serialize→reparse round-trip and
        // the store's own graphs would leak back in; a sentinel absent graph keeps the
        // dataset clause present (build_active: absent graph = empty graph)
        named.push(NamedNode::new_unchecked("urn:sparq:nothing"));
    }
    *dataset = Some(QueryDataset { default: Vec::new(), named: Some(named) });
}

/// Rewrite step 1 ONLY — wrap every default-graph triple/path pattern in
/// `GRAPH ?fresh { … }` (union-default emulation), leaving any dataset clause alone.
///
/// This is the text form of the legacy union rewrite. The caller must enforce
/// visibility with a dataset view. [`crate::PodStore::query_as`] executes
/// the algebra directly. In this text `COUNT(DISTINCT *)` also counts the added graph
/// variables, and a `SELECT *` without variables of its own shows them.
///
/// # Errors
///
/// Returns `Err` for invalid syntax or unsupported/incompatible VERSION announcements.
///
/// # Examples
///
/// ```
/// let q = sparq_solid::wrap_for_view("SELECT ?t WHERE { ?s <https://ex.dev/ns#title> ?t }")?;
/// assert!(q.contains("GRAPH ?__sg0")); // pattern ranges over (visible) named graphs
/// assert!(!q.contains("FROM"));        // no dataset clause: the view enforces visibility
/// # Ok::<(), String>(())
/// ```
pub fn wrap_for_view(sparql: &str) -> Result<String, String> {
    Rewrite::Union.render(sparql)
}

/// sq-gq28y (issue #1546). The spec-minted reserved IRI a client uses to opt a
/// query into **union default graph mode**, per the *Access-Controlled SPARQL Query over a
/// Solid Pod* Editor's Draft §"Union default graph mode" (`jeswr/solid-sparql-query`). When
/// it appears among a query's default-graph IRIs — a `FROM` clause here (the
/// `default-graph-uri` protocol parameter is the equivalent signal at the HTTP layer, handled
/// by the Solid server, not this string API) — the default graph FOR THAT QUERY becomes the
/// union of the session's authorized named graphs. `COUNT(*)` counts a triple once for each
/// of those graphs that has it. In `FROM NAMED` it is treated as
/// absent: it names no graph and, as the only name listed, restricts nothing.
///
/// [`wrap_for_view_opt_in`] and `PodStore` reads interpret this IRI. With the
/// `legacy-union-default-graph` feature, reads without it use the union-always rule of
/// [`wrap_for_view`], which itself leaves the IRI alone.
pub const UNION_DEFAULT_GRAPH_IRI: &str = "http://www.w3.org/ns/solid/sparql#union-default-graph";

/// Only an exact `FROM` match opts in. In that case apply any `FROM NAMED` restriction
/// to the query's own `GRAPH` patterns before dropping the dataset clause. Keeping it
/// would restrict the fresh wrappers that implement the full readable union too.
fn take_union_default_opt_in(q: &mut Query) -> Result<bool, String> {
    let (dataset, pattern) = match q {
        Query::Select {
            dataset, pattern, ..
        }
        | Query::Construct {
            dataset, pattern, ..
        }
        | Query::Describe {
            dataset, pattern, ..
        }
        | Query::Ask {
            dataset, pattern, ..
        } => (dataset, pattern),
    };
    let Some(d) = dataset.as_mut() else {
        return Ok(false);
    };
    let reserved = NamedNode::new_unchecked(UNION_DEFAULT_GRAPH_IRI);
    let opt_in = d.default.contains(&reserved);
    d.default.retain(|g| *g != reserved);
    if let Some(named) = d.named.as_mut() {
        named.retain(|g| *g != reserved);
    }
    let named = d.named.as_deref().unwrap_or_default();
    if opt_in && !named.is_empty() {
        limit_graph_patterns(pattern, named)?;
    }
    // Without the opt-in, only a clause that names nothing else is dropped.
    if opt_in || (d.default.is_empty() && named.is_empty()) {
        *dataset = None;
    }
    Ok(opt_in)
}

/// Only variable GRAPH patterns need an IN list. A solution always binds the graph
/// variable, so the filter still works at the end of the serialized group. The view
/// enforces visibility even for fixed names that need no filter.
fn limit_graph_patterns(p: &mut GraphPattern, named: &[NamedNode]) -> Result<(), String> {
    // Borrow the names in first-occurrence order until the expansion check passes.
    let mut seen = HashSet::new();
    let names: Vec<_> = named.iter().filter(|&n| seen.insert(n)).collect();
    let mut patterns = 0;
    filter_graph_patterns(p, &mut |name| {
        patterns += usize::from(matches!(name, NamedNodePattern::Variable(_)));
        None
    });
    let bytes: usize = names.iter().map(|n| n.as_str().len()).sum();
    if patterns > 1
        && (names.len().saturating_mul(patterns) > MAX_GRAPH_FILTER_ENTRIES
            || bytes.saturating_mul(patterns) > MAX_GRAPH_FILTER_BYTES)
    {
        return Err(format!(
            "FROM NAMED expansion exceeds limit of {MAX_GRAPH_FILTER_ENTRIES} names or \
             {MAX_GRAPH_FILTER_BYTES} bytes (distinct names={}, bytes={bytes}, \
             variable GRAPH patterns={patterns})",
            names.len()
        ));
    }
    filter_graph_patterns(p, &mut |name| match name {
        NamedNodePattern::NamedNode(n) if seen.contains(n) => None,
        NamedNodePattern::NamedNode(_) => Some(Expression::Literal(false.into())),
        NamedNodePattern::Variable(v) => Some(Expression::In(
            Box::new(Expression::Variable(v.clone())),
            names
                .iter()
                .map(|&n| Expression::NamedNode(n.clone()))
                .collect(),
        )),
    });
    Ok(())
}

/// Visit local GRAPH patterns in postorder so counting and filtering cover the same scopes.
fn filter_graph_patterns(
    p: &mut GraphPattern,
    filter: &mut impl FnMut(&NamedNodePattern) -> Option<Expression>,
) {
    visit_exists_of(p, &mut |p| filter_graph_patterns(p, filter));
    match p {
        GraphPattern::Graph { name, inner } => {
            filter_graph_patterns(inner, filter);
            if let Some(expr) = filter(name) {
                *p = GraphPattern::Filter {
                    expr,
                    inner: Box::new(std::mem::take(p)),
                };
            }
        }
        GraphPattern::Join { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right }
        | GraphPattern::Lateral { left, right }
        | GraphPattern::LeftJoin { left, right, .. } => {
            filter_graph_patterns(left, filter);
            filter_graph_patterns(right, filter);
        }
        GraphPattern::Filter { inner, .. }
        | GraphPattern::Extend { inner, .. }
        | GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Group { inner, .. }
        | GraphPattern::Project { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => filter_graph_patterns(inner, filter),
        // A SERVICE pattern is evaluated over the remote endpoint's own dataset.
        GraphPattern::Service { .. }
        | GraphPattern::Bgp { .. }
        | GraphPattern::Path { .. }
        | GraphPattern::Values { .. } => {}
    }
}

/// sq-gq28y (issue #1546). The **spec-conformant default** read-path rewrite: the
/// *Access-Controlled SPARQL Query over a Solid Pod* Editor's Draft empty-default +
/// explicit-union semantics. This helper renders the rewrite as text.
/// [`crate::PodStore::query_as`] executes the algebra directly by default so
/// subquery modifiers, shared blank nodes and empty projections survive. With the opt-in,
/// `COUNT(DISTINCT *)` in this text also counts the added graph variables, and a
/// `SELECT *` without variables shows them.
///
/// With [`UNION_DEFAULT_GRAPH_IRI`] in `FROM`, default-graph patterns range over all
/// readable graphs. Other `FROM` clauses add nothing. Without `FROM NAMED`, `GRAPH`
/// ranges over all readable graphs too. Otherwise it is limited to the readable names
/// listed. The rewrite drops the dataset clause and wraps default-graph patterns in
/// `GRAPH`. `DESCRIBE` therefore returns no triples with the opt-in,
/// because the view's default graph remains empty.
///
/// Without the opt-in, ordinary dataset clauses apply and the standing default graph
/// is empty. In either mode a `FROM NAMED` clause with the reserved IRI is ignored.
///
/// # Errors
///
/// Returns `Err` for invalid syntax or unsupported/incompatible VERSION announcements.
/// With the opt-in and multiple variable `GRAPH` patterns, the number of such patterns
/// times the number of distinct non-reserved `FROM NAMED` names must not exceed 65,536, and
/// times the total length of these names must not exceed 4 MiB.
///
/// # Examples
///
/// ```
/// use sparq_solid::{wrap_for_view_opt_in, UNION_DEFAULT_GRAPH_IRI};
///
/// // No opt-in: the bare default-graph pattern is left unwrapped (empty default graph).
/// let plain = wrap_for_view_opt_in("SELECT ?t WHERE { ?s <urn:p> ?t }").unwrap();
/// assert!(!plain.contains("GRAPH"));
///
/// // Opt-in via `FROM <reserved>`: the pattern is wrapped to range over named graphs, and
/// // the reserved IRI is stripped (it never reaches the engine as a graph name).
/// let opted = wrap_for_view_opt_in(
///     &format!("SELECT ?t FROM <{}> WHERE {{ ?s <urn:p> ?t }}", UNION_DEFAULT_GRAPH_IRI),
/// )
/// .unwrap();
/// assert!(opted.contains("GRAPH"));
/// assert!(!opted.contains(UNION_DEFAULT_GRAPH_IRI));
/// ```
pub fn wrap_for_view_opt_in(sparql: &str) -> Result<String, String> {
    Rewrite::OptIn.render(sparql)
}

pub(crate) enum Rewrite<'a> {
    /// Always wrap default patterns, enforcing visibility through FROM NAMED.
    Named(&'a [NamedNode]),
    /// Always wrap default patterns under a view (legacy).
    Union,
    /// Wrap only when the client requests the union under a view.
    OptIn,
    /// Always wrap, and read an explicit request for the union as [`Self::OptIn`] does.
    #[cfg(feature = "legacy-union-default-graph")]
    UnionOrOptIn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Algebra,
    Text,
}

impl Rewrite<'_> {
    pub(crate) fn prepare(self, sparql: &str) -> Result<PreparedQuery, String> {
        Ok(self.transform(sparql, Output::Algebra)?.optimize())
    }

    // Only the public text helpers print the transformed algebra. Query Display
    // omits the validated VERSION labels and cannot express an empty projection.
    fn render(self, sparql: &str) -> Result<String, String> {
        let prepared = self.transform(sparql, Output::Text)?;
        let announcements = prepared
            .versions()
            .iter()
            .map(|label| format!("VERSION \"{label}\"\n"))
            .collect::<String>();
        Ok(format!("{announcements}{}", prepared.query()))
    }

    fn transform(self, sparql: &str, output: Output) -> Result<PreparedQuery, String> {
        let (mut q, versions) = sparq_engine::parse_versioned_query(SparqlParser::new(), sparql)
            .map_err(|e| e.to_string())?;
        let wrap = match self {
            Self::Named(allowed) => {
                restrict_dataset(&mut q, allowed);
                true
            }
            Self::Union => true,
            Self::OptIn => take_union_default_opt_in(&mut q)?,
            #[cfg(feature = "legacy-union-default-graph")]
            Self::UnionOrOptIn => {
                take_union_default_opt_in(&mut q)?;
                true
            }
        };
        if wrap {
            wrap_query(&mut q, sparql, output);
        }
        PreparedQuery::from_query_with_versions(q, versions)
    }
}

/// Apply the per-pattern GRAPH wrap to a parsed query, with a graph-variable prefix
/// that cannot collide with any user variable, as it appears nowhere in the original
/// query text.
fn wrap_query(q: &mut Query, original: &str, output: Output) {
    let pattern = match q {
        Query::Select { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. }
        | Query::Ask { pattern, .. } => pattern,
    };
    let mut fresh = Fresh { prefix: unused_prefix(original), n: 0, output };
    wrap_in_graph(pattern, &mut fresh, false);
}

/// `__sg`, or `__sg<n>_` with the smallest `n` for which `query` does not contain it. The names
/// stay short whatever the query holds, because every wrapped pattern repeats one.
fn unused_prefix(query: &str) -> String {
    const PREFIX: &str = "__sg";
    if !query.contains(PREFIX) {
        return PREFIX.to_owned();
    }
    let used: std::collections::HashSet<usize> = query
        .split(PREFIX)
        .skip(1)
        .filter_map(|rest| {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            rest[..digits].parse().ok()
        })
        .collect();
    let n = (0..).find(|n| !used.contains(n)).expect("fewer numbers are used than there are");
    format!("{PREFIX}{n}_")
}

struct Fresh {
    output: Output,
    prefix: String,
    n: usize,
}

fn fresh_graph_var(fresh: &mut Fresh) -> NamedNodePattern {
    let v = Variable::new_unchecked(format!("{}{}", fresh.prefix, fresh.n));
    fresh.n += 1;
    NamedNodePattern::Variable(v)
}

/// The most `GRAPH` patterns joined in one chain.
const LONGEST_CHAIN: usize = 255;

/// Joins the wrapped patterns of one BGP to the left, in the order they were written.
/// The engine runs these joins in the shape it gets, so a chain keeps each pattern next to
/// the ones that share its variables. Longer BGPs become a balanced tree of such chains.
fn join_wrapped(patterns: &mut impl Iterator<Item = GraphPattern>, len: usize) -> GraphPattern {
    let join = |left, right| GraphPattern::Join { left: Box::new(left), right: Box::new(right) };
    if len <= LONGEST_CHAIN {
        return patterns.take(len).reduce(join).expect("non-empty BGP");
    }
    let mid = len.div_ceil(2);
    let left = join_wrapped(patterns, mid);
    join(left, join_wrapped(patterns, len - mid))
}

/// Recursively wrap default-graph-scoped triple/path patterns in `GRAPH ?fresh { … }`.
/// `in_graph` = already inside a GRAPH scope (leave those patterns alone).
fn wrap_in_graph(p: &mut GraphPattern, fresh: &mut Fresh, in_graph: bool) {
    visit_exists_of(p, &mut |p| wrap_in_graph(p, fresh, in_graph));
    match p {
        GraphPattern::Bgp { patterns } => {
            if in_graph || patterns.is_empty() {
                return;
            }
            // one GRAPH scope PER TRIPLE pattern: a join above the graph operator, so a
            // BGP may join triples from different documents (union-default semantics)
            let len = patterns.len();
            let mut wrapped = std::mem::take(patterns).into_iter().map(|t| GraphPattern::Graph {
                name: fresh_graph_var(fresh),
                inner: Box::new(GraphPattern::Bgp { patterns: vec![t] }),
            });
            *p = join_wrapped(&mut wrapped, len);
        }
        GraphPattern::Path { .. } => {
            if in_graph {
                return;
            }
            let inner = std::mem::replace(p, GraphPattern::Bgp { patterns: Vec::new() });
            *p = GraphPattern::Graph { name: fresh_graph_var(fresh), inner: Box::new(inner) };
        }
        GraphPattern::Graph { inner, .. } => wrap_in_graph(inner, fresh, true),
        GraphPattern::Join { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => {
            wrap_in_graph(left, fresh, in_graph);
            wrap_in_graph(right, fresh, in_graph);
        }
        GraphPattern::Lateral { left, right } => {
            wrap_in_graph(left, fresh, in_graph);
            wrap_in_graph(right, fresh, in_graph);
        }
        GraphPattern::LeftJoin { left, right, .. } => {
            wrap_in_graph(left, fresh, in_graph);
            wrap_in_graph(right, fresh, in_graph);
        }
        GraphPattern::Group { inner, aggregates, .. }
            if !in_graph && fresh.output == Output::Algebra && aggregates.iter().any(|(_, a)| {
                matches!(a, AggregateExpression::CountSolutions { distinct: true })
            }) =>
        {
            // COUNT(DISTINCT *) compares entire mappings BEFORE the SELECT
            // projection. Keep its original scope, including zero variables.
            // A text rewrite cannot express that zero-column projection.
            let mut variables = Vec::new();
            inner.on_in_scope_variable(|v| variables.push(v.clone()));
            variables.sort_unstable();
            variables.dedup();
            let before = fresh.n;
            wrap_in_graph(inner, fresh, false);
            if fresh.n != before {
                **inner = GraphPattern::Project {
                    inner: Box::new(std::mem::take(inner.as_mut())),
                    variables,
                };
            }
        }
        GraphPattern::Filter { inner, .. }
        | GraphPattern::Extend { inner, .. }
        | GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Project { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. }
        | GraphPattern::Group { inner, .. } => wrap_in_graph(inner, fresh, in_graph),
        GraphPattern::Service { inner, .. } => wrap_in_graph(inner, fresh, true),
        GraphPattern::Values { .. } => {}
    }
}

/// Apply `f` to the pattern of each EXISTS / NOT EXISTS in the expressions of `p` itself, not
/// in those of its child patterns.
fn visit_exists_of(p: &mut GraphPattern, f: &mut dyn FnMut(&mut GraphPattern)) {
    match p {
        GraphPattern::LeftJoin {
            expression: Some(e),
            ..
        }
        | GraphPattern::Filter { expr: e, .. }
        | GraphPattern::Extend { expression: e, .. } => visit_exists(e, f),
        GraphPattern::OrderBy { expression, .. } => {
            for OrderExpression::Asc(e) | OrderExpression::Desc(e) in expression {
                visit_exists(e, f);
            }
        }
        GraphPattern::Group { aggregates, .. } => {
            for (_, aggregate) in aggregates {
                if let AggregateExpression::FunctionCall { expr, .. } = aggregate {
                    visit_exists(expr, f);
                }
            }
        }
        _ => {}
    }
}

/// Apply `f` to the pattern of each EXISTS / NOT EXISTS in `e`.
fn visit_exists(e: &mut Expression, f: &mut dyn FnMut(&mut GraphPattern)) {
    match e {
        Expression::Exists(inner) => f(inner),
        Expression::Or(a, b)
        | Expression::And(a, b)
        | Expression::Equal(a, b)
        | Expression::SameTerm(a, b)
        | Expression::Greater(a, b)
        | Expression::GreaterOrEqual(a, b)
        | Expression::Less(a, b)
        | Expression::LessOrEqual(a, b)
        | Expression::Add(a, b)
        | Expression::Subtract(a, b)
        | Expression::Multiply(a, b)
        | Expression::Divide(a, b) => {
            visit_exists(a, f);
            visit_exists(b, f);
        }
        Expression::In(a, list) => {
            visit_exists(a, f);
            for x in list {
                visit_exists(x, f);
            }
        }
        Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => {
            visit_exists(a, f);
        }
        Expression::If(a, b, c) => {
            visit_exists(a, f);
            visit_exists(b, f);
            visit_exists(c, f);
        }
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => {
            for x in list {
                visit_exists(x, f);
            }
        }
        Expression::Bound(_) | Expression::NamedNode(_) | Expression::Literal(_) | Expression::Variable(_) => {}
    }
}

// sq-gq28y: direct unit tests for the spec-conformant default opt-in rewrite
// (`wrap_for_view_opt_in`). End-to-end enforcement (row counts through `PodStore`) is in
// `tests/union_default_graph.rs`; these pin the STRING-rewrite contract directly.
#[cfg(test)]
mod opt_in_tests {
    use super::{wrap_for_view, wrap_for_view_opt_in, UNION_DEFAULT_GRAPH_IRI};

    fn from_reserved(body: &str) -> String {
        format!("SELECT ?t FROM <{}> WHERE {{ {} }}", UNION_DEFAULT_GRAPH_IRI, body)
    }

    /// The names of the added variables are new to the query, and short whatever it holds.
    #[test]
    fn added_variables_are_new_and_short() {
        for (query, name) in [
            ("SELECT * { ?s ?p ?o }", "?__sg0 "),
            ("SELECT * { ?__sg0 ?p ?o }", "?__sg1_0 "),
            ("SELECT * { ?__sg0_0 ?__sg1 ?__sg3_0 }", "?__sg2_0 "),
            ("SELECT * { ?__sg0__sg1_0 ?p ?o }", "?__sg2_0 "),
        ] {
            let out = wrap_for_view(query).unwrap();
            assert!(out.contains(&format!("GRAPH {name}")), "{query}: {out}");
        }
        let long = format!("SELECT * {{ ?__sg{} ?p ?o . {} }}", "x".repeat(50_000), "?s ?p ?o . ".repeat(500));
        assert!(wrap_for_view(&long).unwrap().len() < 4 * long.len());
        // Many numbers in use cost one scan, not one for each number.
        let many: String = (0..100_000).map(|i| format!(" ?__sg{i}_")).collect();
        let start = std::time::Instant::now();
        assert!(wrap_for_view(&format!("SELECT{many} {{ ?s ?p ?o }}")).unwrap().contains("?__sg100000_0"));
        assert!(start.elapsed().as_secs() < 20);
    }

    #[test]
    fn no_opt_in_leaves_bare_pattern_unwrapped() {
        // A bare default-graph pattern with NO opt-in is left as-is: no GRAPH wrap, so it
        // evaluates against the view's empty default graph (zero rows) — draft §4.
        let out = wrap_for_view_opt_in("SELECT ?t WHERE { ?s <urn:p> ?t }").unwrap();
        assert!(!out.contains("GRAPH"), "no opt-in must not wrap: {out}");
        assert!(!out.contains(UNION_DEFAULT_GRAPH_IRI));
    }

    #[test]
    fn opt_in_in_default_position_wraps_and_strips_reserved_iri() {
        let out = wrap_for_view_opt_in(&from_reserved("?s <urn:p> ?t")).unwrap();
        assert!(out.contains("GRAPH ?__sg0"), "opt-in must wrap default-graph pattern: {out}");
        // the reserved IRI is a signal, never a real graph name: it must not survive.
        assert!(!out.contains(UNION_DEFAULT_GRAPH_IRI), "reserved IRI must be stripped: {out}");
    }

    #[test]
    fn reserved_iri_in_from_named_is_stripped_not_opt_in() {
        // In FROM NAMED position the reserved IRI names nothing (draft §4): stripped, and
        // NOT treated as the (default-position) opt-in — so a bare pattern stays unwrapped.
        let q = format!(
            "SELECT ?t FROM NAMED <{}> WHERE {{ ?s <urn:p> ?t }}",
            UNION_DEFAULT_GRAPH_IRI
        );
        let out = wrap_for_view_opt_in(&q).unwrap();
        assert!(!out.contains(UNION_DEFAULT_GRAPH_IRI), "reserved IRI must be stripped: {out}");
        assert!(!out.contains("GRAPH"), "FROM NAMED position is not the opt-in: {out}");
    }

    #[test]
    fn near_miss_iri_does_not_trigger_opt_in_fail_closed() {
        // Exact-match discipline: a near-miss IRI is a normal (absent) dataset reference,
        // NOT the opt-in — the bare pattern stays unwrapped (fail-closed, no silent union).
        let q = "SELECT ?t FROM <http://www.w3.org/ns/solid/sparql#union-default-graphX> \
                 WHERE { ?s <urn:p> ?t }";
        let out = wrap_for_view_opt_in(q).unwrap();
        assert!(!out.contains("GRAPH"), "near-miss IRI must not enable union: {out}");
    }

    #[test]
    fn invalid_query_errors() {
        assert!(wrap_for_view_opt_in("SELECT WHERE nonsense").is_err());
    }
}

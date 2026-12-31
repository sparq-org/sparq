//! Lower a single SELECT basic graph pattern to the planner and pushdown models.
//! No request is issued here: [`Select::stream`] sends the requests.

use crate::planner::{pattern_vars, render_pattern_clause};
use crate::pushdown::{expression_vars, push_group_in, Scope};
use crate::{
    exclusive_groups, group_vars, lower_leaf, Capability, ExclusiveGroup, Filter,
    FilterClass, Interface, OrderKey, PushedGroup,
};
use spargebra::algebra::{Expression as E, GraphPattern as G, OrderExpression};
use spargebra::term::{NamedNodePattern, TermPattern};
use spargebra::{Query, SparqlParser};
use sparq_fedplan::{
    select_sources, Bgp, PatternSources, SourceCandidate, SourceDescriptor, Term, TriplePattern,
    Var,
};
use std::collections::HashMap;

/// A SELECT with one BGP. FILTER indices in requests refer to `filters` in this order.
#[derive(Clone)]
pub struct Select {
    /// The user's projected variables, without the leading question marks.
    pub projection: Vec<String>,
    /// Query-order patterns, in the planner's vocabulary.
    pub bgp: Bgp,
    /// Individual conjuncts. A disjunction stays intact.
    pub filters: Vec<Filter>,
    /// The parsed form of `filters`, in the same order.
    pub(crate) expressions: Vec<E>,
    order: Vec<OrderKey>,
    order_vars: Vec<String>,
    local_order: bool,
    pub(crate) limit: Option<u64>,
    /// Whether only different solutions are of interest, as after a DISTINCT.
    pub(crate) distinct: bool,
    /// The graphs that the patterns read.
    pub(crate) scope: Scope,
}

/// An exclusive group, a single fragment, or one branch of a multi-source leaf.
pub struct Request {
    pub group: ExclusiveGroup,
    pub exclusive: bool,
    pub pushed: PushedGroup,
}

impl Select {
    /// Parse the algebra before lowering it. Silently dropping an operator would change the plan.
    pub fn parse(query: &str) -> Result<Self, String> {
        let (parsed, versions) = SparqlParser::new()
            .with_preserved_path_sequences()
            .parse_query_with_versions(query)
            .map_err(|e| {
                if !query.trim().is_empty() && SparqlParser::new().parse_update(query).is_ok() {
                    unsupported("SPARQL Update")
                } else {
                    format!("Invalid SPARQL: {e}")
                }
            })?;
        if !versions.is_empty() {
            return Err(unsupported("VERSION"));
        }
        let pattern = match parsed {
            Query::Select {
                dataset: None,
                pattern,
                ..
            } => pattern,
            Query::Select { .. } => return Err(unsupported("FROM")),
            Query::Ask { .. } => return Err(unsupported("ASK")),
            Query::Describe { .. } => return Err(unsupported("DESCRIBE")),
            Query::Construct { .. } => return Err(unsupported("CONSTRUCT")),
        };
        let select = Self::from_algebra(pattern)?;
        if select.limit.is_some() || query.contains('^') {
            check_surface(query)?;
        }
        Ok(select)
    }

    /// Lower the pattern of a parsed SELECT. Groups that are joined with each other count as
    /// one basic graph pattern, together with the filters of each group.
    pub fn from_algebra(mut pattern: G) -> Result<Self, String> {
        let mut blank_prefix = "__blank".to_owned();
        let text = pattern.to_string();
        let mut id = 0;
        while text.contains(&blank_prefix) {
            id += 1;
            blank_prefix = format!("__blank{id}_");
        }
        let mut limit = None;
        if let G::Slice {
            inner,
            start,
            length,
        } = pattern
        {
            if start != 0 || length.is_none() {
                return Err(unsupported("OFFSET"));
            }
            limit = length.map(|n| n as u64);
            pattern = *inner;
        }
        let G::Project { inner, variables } = pattern else {
            return Err(unsupported(operator(&pattern)));
        };
        let projection = variables
            .into_iter()
            .map(|v| v.as_str().to_owned())
            .collect();
        pattern = *inner;
        let mut order = Vec::new();
        let mut order_vars = Vec::new();
        let mut local_order = false;
        if let G::OrderBy { inner, expression } = pattern {
            for key in expression {
                let descending = matches!(key, OrderExpression::Desc(_));
                let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = key;
                if !expression_vars(&e, &mut order_vars) {
                    return Err(unsupported("ORDER BY EXISTS"));
                }
                if let E::Variable(v) = e {
                    order.push(OrderKey {
                        var: v.as_str().into(),
                        descending,
                    });
                } else {
                    // The endpoint renderer only accepts variable keys.
                    local_order = true;
                }
            }
            pattern = *inner;
        }
        let mut group = Group {
            blank_prefix,
            blanks: 0,
            bgp: Bgp::default(),
            filters: Vec::new(),
            expressions: Vec::new(),
            foreign_filter: false,
        };
        group.add(pattern, false)?;
        if group.foreign_filter {
            return Err(unsupported("A FILTER on a variable of another group"));
        }
        if group.bgp.is_empty() {
            return Err(unsupported("empty WHERE"));
        }
        Ok(Self {
            projection,
            bgp: group.bgp,
            filters: group.filters,
            expressions: group.expressions,
            order,
            order_vars,
            local_order,
            limit,
            distinct: false,
            scope: Scope::default(),
        })
    }

    /// Render the same patterns used by the leaf and group requests.
    pub fn patterns(&self) -> Result<Vec<String>, String> {
        self.bgp
            .patterns
            .iter()
            .map(|tp| render_pattern_clause(tp).map_err(|e| e.to_string()))
            .collect()
    }

    /// A source without property partitions has no basis for predicate pruning.
    /// Retain it with the planner's open-predicate estimate.
    pub fn select(&self, descriptors: &[SourceDescriptor]) -> Vec<PatternSources> {
        let mut selection = select_sources(&self.bgp, descriptors);
        for (source, d) in descriptors.iter().enumerate() {
            if d.predicates().next().is_none() {
                for (tp, ps) in self.bgp.patterns.iter().zip(&mut selection) {
                    // Class evidence may already have retained this source.
                    if tp.predicate_iri().is_some()
                        && !ps.candidates.iter().any(|c| c.source == source)
                    {
                        ps.candidates.push(SourceCandidate {
                            source,
                            estimated_cardinality: d.total_triples.max(1) as f64,
                        });
                    }
                }
            }
        }
        selection
    }

    /// Plan the requests for this selection. Only requests for all patterns can safely take a
    /// final LIMIT. Others must return the keys needed to join locally.
    pub fn requests(
        &self,
        selection: &[PatternSources],
        caps: &[Capability],
    ) -> Result<Vec<Request>, String> {
        self.requests_beside(None, selection, caps)
    }

    /// The same if the source `own` has the triples with blank nodes of all others.
    pub(crate) fn requests_beside(
        &self,
        own: Option<usize>,
        selection: &[PatternSources],
        caps: &[Capability],
    ) -> Result<Vec<Request>, String> {
        if selection.len() != self.bgp.len()
            || selection
                .iter()
                .enumerate()
                .any(|(i, p)| p.pattern != i || p.candidates.iter().any(|c| c.source >= caps.len()))
        {
            return Err("Selection does not match the patterns and sources".into());
        }
        let mut requests = Vec::new();
        for group in exclusive_groups(selection, &self.bgp) {
            let cap = caps.get(group.source).ok_or("Missing source capability")?;
            if matches!(cap.interface, Interface::BrTpf | Interface::Tpf) {
                for pattern in group.patterns {
                    let leaf = ExclusiveGroup {
                        source: group.source,
                        patterns: vec![pattern],
                    };
                    requests.push(self.exclusive(leaf, own, cap)?);
                }
            } else {
                requests.push(self.exclusive(group, own, cap)?);
            }
        }
        for ps in selection.iter().filter(|p| p.candidates.len() > 1) {
            let own = own.filter(|own| ps.candidates.iter().any(|c| c.source == *own));
            // All sources have to answer with the same variables.
            let all = self.share(ps, own, caps, false)?;
            let same = all.iter().all(|r| r.pushed.sub.project == all[0].pushed.sub.project);
            requests.extend(if same { all } else { self.share(ps, own, caps, true)? });
        }
        Ok(requests)
    }

    fn exclusive(
        &self,
        group: ExclusiveGroup,
        own: Option<usize>,
        cap: &Capability,
    ) -> Result<Request, String> {
        let whole = group.patterns.len() == self.bgp.len();
        let modifiers = whole && !self.local_order && cap.order_limit;
        let output = self.output(&group.patterns, modifiers);
        self.push(group, own, cap, &output, &self.filters, modifiers)
    }

    /// The requests for a pattern that several sources can have triples for. Their solutions
    /// are compared, because a triple of several sources counts once. So they need all
    /// variables of the pattern, except if only different solutions are of interest.
    fn share(
        &self,
        ps: &PatternSources,
        own: Option<usize>,
        caps: &[Capability],
        all: bool,
    ) -> Result<Vec<Request>, String> {
        let pattern = self.bgp.patterns.get(ps.pattern).ok_or("Missing pattern")?;
        let mut requests = Vec::new();
        for candidate in &ps.candidates {
            let group = ExclusiveGroup {
                source: candidate.source,
                patterns: vec![ps.pattern],
            };
            let cap = &caps[candidate.source];
            let fragment = matches!(cap.interface, Interface::BrTpf | Interface::Tpf);
            let vars = self.scope.and(pattern_vars(pattern));
            let plain = self.scope.graph.is_none() && self.scope.from.is_empty();
            requests.push(if fragment || vars.is_empty() && plain {
                let pushed = PushedGroup {
                    sub: lower_leaf(pattern).map_err(|e| e.to_string())?,
                    pushed_filters: vec![],
                    local_filters: (0..self.filters.len()).collect(),
                };
                Request {
                    group,
                    exclusive: false,
                    pushed,
                }
            } else {
                let named = own.is_some_and(|own| own != candidate.source);
                let mut filters = self.filters.clone();
                let source = candidate.source;
                filters.extend(named.then(|| not_blank(pattern, &self.scope, source)).flatten());
                let mut output = self.output(&group.patterns, false);
                if all || !self.distinct {
                    output.extend(vars);
                }
                // The first solutions of each source, after which the first of all are known.
                // With DISTINCT, that takes solutions that differ in the projected variables.
                let shown = |v: &String| self.projection.contains(v);
                let first = self.bgp.len() == 1
                    && !self.local_order
                    && cap.order_limit
                    && self.limit.is_some()
                    && (!self.distinct || output.iter().all(shown));
                let mut request = self.push(group, own, cap, &output, &filters, first)?;
                request.exclusive = false;
                let ours = |i: &usize| *i < self.filters.len();
                request.pushed.pushed_filters.retain(ours);
                request.pushed.local_filters.retain(ours);
                request
            });
        }
        Ok(requests)
    }

    /// The variables that a request for these patterns has to return. A source that also
    /// applies ORDER BY can keep the variables for it.
    fn output(&self, patterns: &[usize], ordered: bool) -> Vec<String> {
        let mut output = self.projection.clone();
        if !ordered {
            output.extend_from_slice(&self.order_vars);
        }
        for (i, tp) in self.bgp.patterns.iter().enumerate() {
            if !patterns.contains(&i) {
                output = self.scope.and(output);
                output.extend(tp.vars().into_iter().map(|v| v.0.clone()));
            }
        }
        output
    }

    fn push(
        &self,
        group: ExclusiveGroup,
        own: Option<usize>,
        cap: &Capability,
        output: &[String],
        filters: &[Filter],
        modifiers: bool,
    ) -> Result<Request, String> {
        let mut scope = self.scope.clone();
        if own == Some(group.source) {
            // It has nothing but the triples of these graphs.
            scope.from.clear();
        }
        let mut pushed = push_group_in(
            &scope,
            &group,
            &self.bgp,
            cap,
            output,
            filters,
            if modifiers { &self.order } else { &[] },
            if modifiers { self.limit } else { None },
        )
        .ok_or("Cannot render this group as a SPARQL request")?;
        let sub = &mut pushed.sub;
        if self.distinct && sub.project.len() < scope.and(group_vars(&group, &self.bgp)).len() {
            sub.sparql = sub.sparql.replacen("SELECT", "SELECT DISTINCT", 1);
        }
        Ok(Request {
            group,
            exclusive: true,
            pushed,
        })
    }
}

/// These conditions as one, which is not nested deeply even if there are many.
pub(crate) fn all_true(mut conditions: Vec<E>) -> Option<E> {
    while conditions.len() > 1 {
        let mut pairs = Vec::with_capacity(conditions.len().div_ceil(2));
        let mut rest = conditions.into_iter();
        while let Some(a) = rest.next() {
            pairs.push(match rest.next() {
                Some(b) => E::And(Box::new(a), Box::new(b)),
                None => a,
            });
        }
        conditions = pairs;
    }
    conditions.pop()
}

/// The filter that leaves out the triples of `source` with a blank node as subject or object, or
/// as the name of their graph.
fn not_blank(pattern: &TriplePattern, scope: &Scope, source: usize) -> Option<Filter> {
    let vars = [&pattern.subject, &pattern.object].into_iter().filter_map(|t| match t {
        Term::Var(v) => Some(v.0.clone()),
        _ => None,
    });
    let vars: Vec<String> = scope.and(vars.collect());
    let mut tests: Vec<String> = vars.iter().map(|v| format!("!isBlank(?{v})")).collect();
    if let (Term::Var(v), true) = (&pattern.object, scope.terms.contains(&source)) {
        tests.push(format!("!isTriple(?{})", v.0));
    }
    let text = tests.join(" && ");
    (!tests.is_empty()).then(|| Filter::new(vars, text, FilterClass::Full))
}

/// The patterns and filters collected from the groups of one query.
struct Group {
    blank_prefix: String,
    blanks: usize,
    bgp: Bgp,
    filters: Vec<Filter>,
    expressions: Vec<E>,
    /// Whether a joined group filters on a variable that it does not bind.
    foreign_filter: bool,
}

impl Group {
    /// Add one group. A filter belongs to its own group: inside a join (`joined`) it must not
    /// read a variable that only another group binds, because it would see that variable
    /// unbound there and bound in the merged pattern.
    fn add(&mut self, pattern: G, joined: bool) -> Result<(), String> {
        match pattern {
            G::Filter { expr, inner } => {
                if matches!(*inner, G::Group { .. }) {
                    return Err(unsupported("HAVING"));
                }
                let (filter, first) = (self.filters.len(), self.bgp.len());
                conjuncts(&expr, &mut self.filters, &mut self.expressions)?;
                let own = filter..self.filters.len();
                self.add(*inner, joined)?;
                let binds = |v: &String| {
                    self.bgp.patterns[first..]
                        .iter()
                        .any(|tp| tp.vars().iter().any(|b| b.0 == *v))
                };
                self.foreign_filter |=
                    joined && !self.filters[own].iter().all(|f| f.vars.iter().all(binds));
                Ok(())
            }
            G::Join { left, right } => {
                self.add(*left, true)?;
                self.add(*right, true)
            }
            G::Bgp { patterns } => self.add_patterns(patterns),
            other => Err(unsupported(operator(&other))),
        }
    }

    fn add_patterns(&mut self, patterns: Vec<spargebra::term::TriplePattern>) -> Result<(), String> {
        // A query blank node is an existential variable shared within this BGP.
        let mut blanks = HashMap::new();
        let mut term = |t: TermPattern| -> Result<Term, String> {
            Ok(match t {
                TermPattern::Variable(v) => Term::Var(Var::new(v.as_str())),
                TermPattern::NamedNode(n) => Term::Iri(n.into_string()),
                TermPattern::Literal(l) => Term::Literal(l.to_string()),
                TermPattern::Triple(_) => return Err(unsupported("triple term")),
                TermPattern::BlankNode(b) => {
                    let v = blanks.entry(b).or_insert_with(|| {
                        let v = Var::new(format!("{}{}", self.blank_prefix, self.blanks));
                        self.blanks += 1;
                        v
                    });
                    Term::Var(v.clone())
                }
            })
        };
        for tp in patterns {
            if matches!(tp.subject, TermPattern::Literal(_)) {
                return Err(unsupported("Literal subject"));
            }
            let predicate = match tp.predicate {
                NamedNodePattern::NamedNode(n) => Term::Iri(n.into_string()),
                NamedNodePattern::Variable(v) => Term::Var(Var::new(v.as_str())),
            };
            self.bgp.patterns.push(TriplePattern::new(
                term(tp.subject)?,
                predicate,
                term(tp.object)?,
            ));
        }
        Ok(())
    }
}

// The parser reverses inverse predicates and folds OFFSET 0 into LIMIT. Check these
// two spellings only after parsing, skipping quoted text, datatype markers and IRIs.
fn check_surface(query: &str) -> Result<(), String> {
    let text = query.as_bytes();
    let mut i = 0;
    let mut after_group = false;
    let mut after_limit = false;
    while let Some(&c) = text.get(i) {
        let rest = &text[i..];
        let boundary = after_group
            && (text[i - 1].is_ascii_whitespace() || matches!(text[i - 1], b'}' | b')'));
        let clause = |name: &[u8]| {
            // An ORDER BY function can start with a prefix such as offset0:.
            rest.split_at_checked(name.len())
                .is_some_and(|(word, tail)| {
                    word.eq_ignore_ascii_case(name)
                        && tail
                            .iter()
                            .take_while(|b| !b.is_ascii_whitespace() && **b != b'#')
                            .all(|&b| b != b':')
                })
        };
        match c {
            b'#' => {
                i += rest
                    .iter()
                    .position(|b| matches!(b, b'\n' | b'\r'))
                    .unwrap_or(rest.len())
            }
            b'{' | b'}' => {
                after_group = c == b'}';
                i += 1;
            }
            b'\\' => i += 2,
            b'\'' | b'"' => {
                let quotes = [c; 3];
                let end = if rest.starts_with(&quotes) {
                    &quotes[..]
                } else {
                    &quotes[..1]
                };
                i += end.len();
                while i < text.len() && !text[i..].starts_with(end) {
                    i += if text[i] == b'\\' { 2 } else { 1 };
                }
                i += end.len();
            }
            b'<' => {
                // A less-than comparison can start with the same character.
                i += 1;
                let end = text[i..]
                    .iter()
                    .position(|&b| b <= b' ' || b"<>\"{}|^`".contains(&b));
                if let Some(n) = end.filter(|n| text[i + n] == b'>') {
                    i += n;
                }
            }
            b'^' if rest.starts_with(b"^^") => i += 2,
            b'^' => return Err(unsupported("Property path")),
            // LIMIT's integer and OFFSET need no intervening whitespace.
            b'l' | b'L' if boundary && clause(b"LIMIT") => {
                after_limit = true;
                i += 5;
            }
            b'o' | b'O' if (boundary || after_limit) && clause(b"OFFSET") => {
                return Err(unsupported("OFFSET"));
            }
            _ => i += 1,
        }
    }
    Ok(())
}

fn unsupported(what: &str) -> String {
    format!("{what} is not supported. Use SELECT with one basic graph pattern, FILTER, ORDER BY and LIMIT.")
}

fn operator(p: &G) -> &'static str {
    match p {
        G::Path { .. } => "Property path",
        G::LeftJoin { .. } => "OPTIONAL",
        G::Lateral { .. } => "LATERAL",
        G::Union { .. } => "UNION",
        G::Graph { .. } => "GRAPH",
        G::Extend { inner, .. } if matches!(inner.as_ref(), G::Group { .. }) => "Aggregate",
        G::Extend { .. } => "BIND or SELECT expression",
        G::Minus { .. } => "MINUS",
        G::Values { .. } => "VALUES",
        G::Project { .. } | G::OrderBy { .. } | G::Slice { .. } => "Subquery",
        G::Distinct { .. } => "DISTINCT",
        G::Reduced { .. } => "REDUCED",
        G::Group { .. } => "GROUP BY or aggregate",
        G::Service { .. } => "SERVICE",
        // `Group::add` takes these apart.
        G::Bgp { .. } | G::Join { .. } | G::Filter { .. } => "This combination of patterns",
    }
}

fn conjuncts(expr: &E, out: &mut Vec<Filter>, parsed: &mut Vec<E>) -> Result<(), String> {
    if let E::And(a, b) = expr {
        conjuncts(a, out, parsed)?;
        return conjuncts(b, out, parsed);
    }
    let mut vars = Vec::new();
    if !expression_vars(expr, &mut vars) {
        return Err(unsupported("FILTER EXISTS"));
    }
    let needs = match expr {
        E::Equal(..) | E::In(..) => FilterClass::Equality,
        _ => FilterClass::Full,
    };
    out.push(Filter::new(vars, filter_text(expr), needs));
    parsed.push(expr.clone());
    Ok(())
}

// Expression's Display omits arithmetic parentheses. Preserve the parsed precedence even
// when arithmetic is nested in a comparison or function argument.
fn filter_text(expr: &E) -> String {
    let render = filter_text;
    let binary = |a: &E, op: &str, b: &E| format!("({} {op} {})", render(a), render(b));
    let list = |args: &[E]| args.iter().map(render).collect::<Vec<_>>().join(", ");
    match expr {
        E::Or(a, b) => binary(a, "||", b),
        E::And(a, b) => binary(a, "&&", b),
        E::Equal(a, b) => binary(a, "=", b),
        E::Greater(a, b) => binary(a, ">", b),
        E::GreaterOrEqual(a, b) => binary(a, ">=", b),
        E::Less(a, b) => binary(a, "<", b),
        E::LessOrEqual(a, b) => binary(a, "<=", b),
        E::Add(a, b) => binary(a, "+", b),
        E::Subtract(a, b) => binary(a, "-", b),
        E::Multiply(a, b) => binary(a, "*", b),
        E::Divide(a, b) => binary(a, "/", b),
        E::Not(e) => format!("!({})", render(e)),
        E::UnaryPlus(e) => format!("+({})", render(e)),
        E::UnaryMinus(e) => format!("-({})", render(e)),
        E::SameTerm(a, b) => format!("sameTerm({}, {})", render(a), render(b)),
        E::In(e, args) => format!("({} IN ({}))", render(e), list(args)),
        E::If(a, b, c) => format!("IF({}, {}, {})", render(a), render(b), render(c)),
        E::Coalesce(args) => format!("COALESCE({})", list(args)),
        E::FunctionCall(f, args) => format!("{f}({})", list(args)),
        E::Bound(_) | E::Literal(_) | E::Variable(_) | E::NamedNode(_) | E::Exists(_) => {
            expr.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_fedplan::SourceId;

    #[test]
    fn unsupported_constructs_are_identified() {
        for (query, name) in [
            ("ASK { ?s ?p ?o }", "ASK"),
            ("INSERT DATA { <urn:s> <urn:p> <urn:o> }", "Update"),
            (r#"SELECT * { "subject" ?p ?o }"#, "Literal subject"),
            ("DESCRIBE ?s WHERE { ?s ?p ?o }", "DESCRIBE"),
            ("CONSTRUCT WHERE { ?s ?p ?o }", "CONSTRUCT"),
            ("SELECT DISTINCT * { ?s ?p ?o }", "DISTINCT"),
            ("SELECT REDUCED * { ?s ?p ?o }", "REDUCED"),
            ("SELECT * FROM <urn:g> { ?s ?p ?o }", "FROM"),
            ("SELECT * { GRAPH ?g { ?s ?p ?o } }", "GRAPH"),
            ("SELECT * { ?s ?p ?o OPTIONAL { ?s ?q ?x } }", "OPTIONAL"),
            ("SELECT * { { ?s ?p ?o } UNION { ?s ?q ?x } }", "UNION"),
            ("SELECT * { ?s ?p ?o MINUS { ?s ?q ?x } }", "MINUS"),
            ("SELECT * { ?s ?p ?o BIND(?o AS ?x) }", "BIND"),
            ("SELECT * { ?s ?p ?o FILTER EXISTS { ?s ?q ?x } }", "EXISTS"),
            (
                "SELECT * { ?s ?p ?o SERVICE <urn:a> { ?s ?q ?x } }",
                "SERVICE",
            ),
            ("SELECT * { ?s ?p ?o VALUES ?s { <urn:a> } }", "VALUES"),
            (
                "SELECT * { ?s ?p ?o FILTER (?o > ?min) } VALUES ?min { 1 }",
                "VALUES",
            ),
            (
                "SELECT ?s { ?s ?p ?o } GROUP BY ?s HAVING (COUNT(*) > 1)",
                "HAVING",
            ),
            ("SELECT * { ?s ^<urn:p> ?o }", "path"),
            ("SELECT * { ?s ?p ?o } LIMIT 3 OFFSET 0", "OFFSET"),
            ("SELECT * { ?s ?p ?o } LIMIT 10OFFSET 0", "OFFSET"),
            ("SELECT * { ?s ?p ?o }LIMIT3offset0", "OFFSET"),
            ("SELECT * { ?s ?p ?o } offset 0 limit 3", "OFFSET"),
            ("SELECT * { ?s ?p ?o } LIMIT 3 OFFSET 0 # see a:b", "OFFSET"),
            ("SELECT * { ?s <urn:p#> ?o } LIMIT 3 OFFSET 0", "OFFSET"),
            (r"PREFIX : <urn:> SELECT * { ?s :o\'clock ?o } LIMIT 3 OFFSET 0", "OFFSET"),
            ("SELECT * { ?s <urn:p>+ ?o }", "path"),
            ("SELECT * { ?s <urn:p>/<urn:q> ?o }", "path"),
            ("SELECT * { ?s ?p ?o } OFFSET 1", "OFFSET"),
            ("SELECT (COUNT(*) AS ?c) WHERE { ?s ?p ?o }", "Aggregate"),
            ("SELECT ?s { ?s ?p ?o } GROUP BY ?s", "GROUP BY"),
            ("SELECT * { SELECT ?s { ?s ?p ?o } }", "Subquery"),
            ("SELECT * WHERE {}", "empty WHERE"),
        ] {
            let error = Select::parse(query).err().unwrap_or_default();
            assert!(
                error.contains("not supported") && error.contains(name),
                "{query}: {error}"
            );
        }
    }

    #[test]
    fn joined_groups_are_one_pattern() {
        let q = Select::parse(
            "SELECT ?a { { ?a <urn:p> _:x FILTER(?a > 1) } { ?a <urn:q> _:y FILTER(?a < 9) } \
             FILTER(?a != 5) }",
        )
        .unwrap();
        assert_eq!(q.bgp.len(), 2);
        let text: Vec<_> = q.filters.iter().map(|f| f.expr.as_str()).collect();
        assert_eq!(text.len(), 3);
        assert!(text[0].contains("!") && text[1].contains('>') && text[2].contains('<'));
        // The two blank nodes are different.
        assert_ne!(q.bgp.patterns[0].object, q.bgp.patterns[1].object);

        // ?b is unbound in the first group, so its filter removes everything.
        let error = Select::parse("SELECT * { { ?a <urn:p> 1 FILTER(?b > 1) } { ?b <urn:q> 2 } }")
            .err()
            .unwrap();
        assert!(error.contains("FILTER on a variable of another group"), "{error}");
    }

    #[test]
    fn syntax_in_terms_and_comments_is_data() {
        let query = r#"PREFIX offset: <https://example.org/#>
            PREFIX offset0: <urn:f:>
            SELECT ?offset { ?offset offset:offset "0"^^<urn:datatype> .
                ?offset <urn:other> """Let's try ^ and OFFSET 0""" .
                FILTER (?offset < 10 && REGEX("^abc", '^a'))
            } ORDER BY ?offset ?limit10offset offset0:val(?offset) LIMIT 3 # OFFSET 0 ^ex:prop"#;
        assert_eq!(Select::parse(query).unwrap().bgp.len(), 2);
    }

    /// The parser refuses such a query first.
    #[test]
    fn a_literal_without_an_end_is_no_clause() {
        assert_eq!(check_surface("SELECT * { ?s ?p 'OFFSET 0"), Ok(()));
    }

    #[test]
    fn connects_blank_nodes_and_keeps_expression_order_local() {
        let q = Select::parse(
            "PREFIX ex: <urn:ex:> SELECT ?__blank0 {
           _:a ex:p ?__blank0 ; ex:q ?y FILTER(?__blank0 = ?y || ?y = 3)
        } ORDER BY STR(?y) LIMIT 2",
        )
        .unwrap();
        assert!(q.bgp.shares_var(0, 1));
        assert_eq!(q.filters.len(), 1);
        let selection = q.select(&[SourceDescriptor::builder(SourceId::new("A")).build()]);
        let requests = q.requests(&selection, &[Capability::endpoint()]).unwrap();
        let request = &requests[0].pushed;
        assert_eq!(request.sub.project, ["__blank0", "y"]);
        assert!(!request.sub.sparql.contains("LIMIT"));
        assert_eq!(request.pushed_filters, [0]);
        assert!(q.requests(&selection, &[]).is_err());
        let options = crate::StreamOptions::default();
        let descriptor = [SourceDescriptor::builder(SourceId::new("A")).build()];
        for (descriptors, caps) in [(&descriptor[..], &[][..]), (&[][..], &[Capability::endpoint()][..])] {
            let source: crate::execute::Source =
                std::sync::Arc::new(crate::LocalSource { id: "A".into() });
            let answers = q.stream(&selection, descriptors, caps, &[source], &options);
            assert!(answers.err().unwrap().contains("one descriptor and one capability"));
        }
    }

    #[test]
    fn preserves_nested_arithmetic_in_pushed_filters() {
        let sparql = "SELECT * { ?x ?y ?z FILTER(ABS((?x + ?y) * ?z) > ?x / (?y - ?z)) }";
        let q = Select::parse(sparql).unwrap();
        let selection = q.select(&[SourceDescriptor::builder(SourceId::new("A")).build()]);
        let requests = q.requests(&selection, &[Capability::endpoint()]).unwrap();
        let parse = |text: &str| SparqlParser::new().parse_query(text).unwrap();
        assert_eq!(parse(sparql), parse(&requests[0].pushed.sub.sparql));
    }

    #[test]
    fn only_deterministic_filters_with_group_variables_travel() {
        let q = Select::parse(
            "SELECT * WHERE {
                ?s <urn:p> ?x . ?s <urn:q> ?y
                FILTER(RAND() > 0.5)
                FILTER(1 = 1)
                FILTER(?x > 2)
                FILTER(?y < 3)
            }",
        )
        .unwrap();
        let sources = [0, 1].map(|pattern| PatternSources {
            pattern,
            candidates: vec![SourceCandidate {
                source: pattern,
                estimated_cardinality: 2.0,
            }],
        });
        let requests = q
            .requests(&sources, &[Capability::endpoint(), Capability::endpoint()])
            .unwrap();
        assert_eq!(requests.len(), 2);
        for (i, r) in requests.iter().enumerate() {
            assert_eq!(r.pushed.pushed_filters, [i + 2]);
            assert!(r.pushed.local_filters.starts_with(&[0, 1]));
            assert!(!r.pushed.sub.sparql.contains("RAND"));
        }
    }

    #[test]
    fn nested_volatile_functions_stay_local_even_with_variables() {
        for call in ["RAND()", "UUID()", "STRUUID()", "BNODE()", "NOW()"] {
            let q = Select::parse(&format!(
                "SELECT * {{ ?s ?p ?x FILTER(STR(?x) != STR({call})) }}"
            ))
            .unwrap();
            let selected = q.select(&[SourceDescriptor::builder(SourceId::new("S")).build()]);
            let requests = q.requests(&selected, &[Capability::endpoint()]).unwrap();
            assert_eq!(requests[0].pushed.local_filters, [0], "{call}");
            assert!(!requests[0].pushed.sub.sparql.contains("FILTER"));
        }
    }

    #[test]
    fn projects_join_keys_and_avoids_partial_limits() {
        let q = Select::parse(
            "SELECT ?name WHERE {
            ?s <urn:name> ?name . ?s <urn:age> ?age
        } ORDER BY ?age LIMIT 2",
        )
        .unwrap();
        let selection: Vec<_> = (0..2)
            .map(|i| PatternSources {
                pattern: i,
                candidates: vec![SourceCandidate {
                    source: i,
                    estimated_cardinality: 1.0,
                }],
            })
            .collect();
        let requests = q
            .requests(
                &selection,
                &[Capability::endpoint(), Capability::endpoint()],
            )
            .unwrap();
        assert_eq!(requests[0].pushed.sub.project, ["s", "name"]);
        assert_eq!(requests[1].pushed.sub.project, ["s", "age"]);
        for r in &requests {
            assert!(!r.pushed.sub.sparql.contains("LIMIT"));
            assert!(!r.pushed.sub.sparql.contains("ORDER BY"));
        }
    }

    /// One pattern that sources 0 and 1 have triples for.
    fn both(can: [Capability; 2], own: Option<usize>, distinct: bool, query: &str) -> Vec<Request> {
        let mut q = Select::parse(query).unwrap();
        q.distinct = distinct;
        let candidates = [0, 1].map(|source| SourceCandidate {
            source,
            estimated_cardinality: 9.0,
        });
        let selection = PatternSources {
            pattern: 0,
            candidates: candidates.into(),
        };
        let requests = q.requests_beside(own, &[selection], &can).unwrap();
        // The caller applies what one of the two did not.
        let applied = requests.iter().all(|r| r.pushed.pushed_filters == [0]);
        assert_eq!(q.residual(&requests).is_none(), applied || q.filters.is_empty());
        assert!(requests.iter().all(|r| !r.exclusive));
        requests
    }

    #[test]
    fn each_source_of_a_pattern_gets_filters_and_limits() {
        let query = "SELECT ?o { ?s <urn:p> ?o FILTER(?o > 1) } ORDER BY ?o LIMIT 2";
        let endpoint = Capability::endpoint;
        let text = |r: &Request| r.pushed.sub.sparql.clone();
        let whole = "SELECT ?s ?o WHERE { ?s <urn:p> ?o FILTER((?o > \"1\"^^\
                     <http://www.w3.org/2001/XMLSchema#integer>)) } ORDER BY ?o LIMIT 2";
        let requests = both([endpoint(), endpoint()], None, false, query);
        assert_eq!([text(&requests[0]), text(&requests[1])], [whole, whole]);

        // Only different values of ?o are of interest.
        for r in both([endpoint(), endpoint()], None, true, query) {
            assert_eq!(text(&r), whole.replace("?s ?o WHERE", "DISTINCT ?o WHERE"));
            assert_eq!(r.pushed.sub.project, ["o"]);
        }

        // The first two solutions with a sort key that is not in the answer could be equal.
        let query = "SELECT ?s { ?s <urn:p> ?o } ORDER BY ?o LIMIT 2";
        for r in both([endpoint(), endpoint()], None, true, query) {
            assert_eq!(text(&r), "SELECT ?s ?o WHERE { ?s <urn:p> ?o }");
        }
    }

    #[test]
    fn a_source_gets_only_what_it_can_evaluate() {
        let query = "SELECT ?s { ?s <urn:p> ?o FILTER(?o > 1) } LIMIT 2";
        let plain = "SELECT ?s ?o WHERE { ?s <urn:p> ?o }";
        let no_filter = Capability {
            pushable_filters: FilterClass::None,
            ..Capability::endpoint()
        };
        let no_limit = Capability {
            order_limit: false,
            ..Capability::endpoint()
        };
        for distinct in [false, true] {
            let requests = both([no_filter.clone(), no_limit.clone()], None, distinct, query);
            assert_eq!(requests[0].pushed.sub.sparql, plain);
            let sparql = &requests[1].pushed.sub.sparql;
            assert!(sparql.contains("FILTER") && !sparql.contains("LIMIT"), "{sparql}");
            // A fragment server returns whole triples, so the other source has to as well.
            let requests = both([Capability::tpf(), no_limit.clone()], None, distinct, query);
            assert_eq!(requests[0].pushed.sub.sparql, plain);
            assert_eq!(requests[1].pushed.sub.project, ["s", "o"]);
        }
        let query = "SELECT ?s { ?s <urn:p> ?o }";
        for r in both([Capability::tpf(), Capability::endpoint()], None, true, query) {
            assert_eq!(r.pushed.sub.project, ["s", "o"]);
        }
    }

    #[test]
    fn triples_with_blank_nodes_do_not_use_up_a_limit() {
        let can = [Capability::endpoint(), Capability::local()];
        let query = "SELECT * { ?s <urn:p> ?o } LIMIT 2";
        let requests = both(can.clone(), Some(1), false, query);
        let sparql = [0, 1].map(|i| requests[i].pushed.sub.sparql.as_str());
        let named = "FILTER(!isBlank(?s) && !isBlank(?o)) } LIMIT 2";
        assert!(sparql[0].ends_with(named), "{sparql:?}");
        // That filter is none of the query.
        assert!(requests[0].pushed.pushed_filters.is_empty());
        assert_eq!(sparql[1], "SELECT ?s ?o WHERE { ?s <urn:p> ?o } LIMIT 2");
        // The source with those triples has none for the pattern.
        let endpoint = Capability::endpoint;
        for r in both([endpoint(), endpoint()], Some(2), false, query) {
            assert_eq!(r.pushed.sub.sparql, sparql[1]);
        }

        let no_filter = Capability {
            pushable_filters: FilterClass::None,
            ..Capability::endpoint()
        };
        let requests = both([no_filter, Capability::local()], Some(1), false, query);
        assert_eq!(requests[0].pushed.sub.sparql, "SELECT ?s ?o WHERE { ?s <urn:p> ?o }");
    }

    #[test]
    fn errors_are_about_the_query() {
        for query in ["", " ", "SELEC * { ?s ?p ?o }"] {
            let error = Select::parse(query).err().unwrap();
            assert!(error.contains("Invalid SPARQL"), "{query}: {error}");
        }
        // As the federation uses it, without the text.
        for (query, fine) in [
            ("SELECT * { ?s ?p ?o } LIMIT 1", true),
            ("SELECT * { ?s ?p ?o } LIMIT 1 OFFSET 1", false),
            ("SELECT * { ?s ?p ?o } OFFSET 1", false),
        ] {
            let Ok(Query::Select { pattern, .. }) = SparqlParser::new().parse_query(query) else {
                panic!("{query}");
            };
            assert_eq!(Select::from_algebra(pattern).is_ok(), fine, "{query}");
        }
    }

    /// The parser doesn't say whether there was an `OFFSET 0`, so the text is read again.
    #[test]
    fn an_offset_after_any_text_is_found() {
        for group in [
            "?s ?p ?o",
            "?s ?p ?o # } ^ OFFSET 0\n",
            "?s ?p ?o # } ^ OFFSET 0\r",
            "?s ?p '} OFFSET 0 ^'",
            "?s ?p \"} OFFSET 0 ^\"",
            "?s ?p 'it\\'s ^', '', \"\"",
            "?s ?p '''it's ''' , \"\"\"a \"^\" \\\"\"\" \"\"\"",
            "?s ?p 'a#b', 'c'",
            "?s <urn:a#b> '^'",
            "?s ?p '1'^^<urn:a#b>",
            "?s ?p ?o FILTER(?s<?o && ?o >'^' || ?s <'#')",
            "?s ?p ?o FILTER(?o <3 ) FILTER(?s < <urn:a#b>)",
            "?limit ?p ?offset",
        ] {
            let query = |end: &str| format!("SELECT * {{ {group} }} {end}");
            for end in ["LIMIT 3", "ORDER BY ?s LIMIT 3", "LIMIT 3 # OFFSET 0"] {
                let limit = Select::parse(&query(end)).map(|q| q.limit);
                assert_eq!(limit, Ok(Some(3)), "{}", query(end));
            }
            for end in ["LIMIT 3 OFFSET 0", "OFFSET 0 LIMIT 3", "LIMIT 3#\noffset 0"] {
                let error = Select::parse(&query(end)).err().unwrap_or_default();
                assert!(error.contains("OFFSET is not supported"), "{}: {error}", query(end));
            }
        }
        // Outside of all these, it is an inverse path.
        for path in ["?s ^<urn:p#q> ?o", "?s ?p '\\'' , '1'^^<urn:q> ; ^<urn:p> ?o"] {
            let error = Select::parse(&format!("SELECT * {{ {path} }}")).err().unwrap_or_default();
            assert!(error.contains("Property path is not supported"), "{path}: {error}");
        }
    }

    #[test]
    fn blank_nodes_get_unused_names() {
        let query = "SELECT * { ?__blank <urn:p> _:a . _:a <urn:p> ?__blank0_ , ?__blank1_0 }";
        let q = Select::parse(query).unwrap();
        let patterns = q.patterns().unwrap();
        assert_eq!(patterns.len(), 3);
        let name = patterns[0].strip_prefix("?__blank <urn:p> ").unwrap();
        assert!(name.starts_with('?') && !query.contains(name), "{name}");
        assert_eq!(patterns[1], format!("{name} <urn:p> ?__blank0_"));
    }

    /// Statistics without predicates can still name classes.
    #[test]
    fn sources_without_predicates_are_kept_once() {
        let q = Select::parse("SELECT * { ?s a <urn:C> . ?s <urn:p> ?o . ?s ?q ?x }").unwrap();
        let descriptor = |id: &str| SourceDescriptor::builder(SourceId::new(id)).total_triples(5);
        let known = sparq_fedplan::PredPartition {
            predicate: "urn:p".into(),
            triples: 2,
            distinct_subjects: 2,
            distinct_objects: 2,
        };
        let descriptors = [
            descriptor("A").class(sparq_fedplan::ClassPartition {
                class: "urn:C".into(),
                entities: 3,
            }).build(),
            descriptor("B").predicate(known).build(),
        ];
        let sources = |p: &PatternSources| {
            let mut sources: Vec<usize> = p.candidates.iter().map(|c| c.source).collect();
            sources.sort();
            sources
        };
        let selection: Vec<_> = q.select(&descriptors).iter().map(sources).collect();
        assert_eq!(selection, [vec![0], vec![0, 1], vec![0, 1]]);
    }

    #[test]
    fn a_selection_must_match_the_query() {
        let q = Select::parse("SELECT * { ?s <urn:p> ?o . ?o <urn:q> ?x }").unwrap();
        let caps = [Capability::endpoint(), Capability::endpoint()];
        let at = |pattern: usize, source: usize| PatternSources {
            pattern,
            candidates: vec![SourceCandidate {
                source,
                estimated_cardinality: 1.0,
            }],
        };
        for (selection, fine) in [
            (vec![at(0, 0), at(1, 1)], true),
            (vec![at(1, 0), at(0, 1)], false),
            (vec![at(0, 0), at(1, 2)], false),
            (vec![at(0, 0)], false),
        ] {
            assert_eq!(q.requests(&selection, &caps).is_ok(), fine, "{selection:?}");
        }
    }

    /// A source that evaluates only `=` and `IN` gets the filters with these.
    #[test]
    fn each_source_gets_the_filters_that_it_evaluates() {
        let q = Select::parse(
            "SELECT * { ?s <urn:p> ?o FILTER(?o = 1) FILTER(?s IN (<urn:a>)) FILTER(?o < 2) }",
        )
        .unwrap();
        let mut cap = Capability::endpoint();
        cap.pushable_filters = FilterClass::Equality;
        let selection = q.select(&[SourceDescriptor::builder(SourceId::new("A")).build()]);
        let requests = q.requests(&selection, &[cap]).unwrap();
        let sparql = &requests[0].pushed.sub.sparql;
        assert!([" = ", " IN "].iter().all(|op| sparql.contains(op)), "{sparql}");
        assert!(!sparql.contains(" < "), "{sparql}");
    }
}

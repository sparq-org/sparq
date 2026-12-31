//! Answer a whole SPARQL query over several sources, as if their data were one graph.
//!
//! ```no_run
//! use sparq_fedclient::{discovery::HttpFetcher, EgressGuard, Endpoint};
//! use sparq_fedclient::{Answer, Federation, Member, PatternProbeConfig};
//! use std::sync::Arc;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let http = HttpFetcher::new();
//! let mut members = Vec::new();
//! for url in ["https://a.example/sparql", "https://b.example/sparql"] {
//!     let source = Endpoint::with_guard_native(url, EgressGuard::deny_private());
//!     members.push(Member::discover(url, Arc::new(source), &http)?);
//! }
//! let federation = Federation::new(&members).probing(&http, PatternProbeConfig::default());
//! let answer = federation.query("SELECT ?s (COUNT(*) AS ?n) { ?s ?p ?o } GROUP BY ?s")?;
//! if let Answer::Solutions(solutions) = answer {
//!     println!("{} solutions", solutions.rows.len());
//! }
//! # Ok(())
//! # }
//! ```
//!
//! A part of the query whose triples all lie at one source goes there as one request. Basic
//! graph patterns over several sources are joined by [`Select::stream`]. `sparq-engine`
//! evaluates everything around them in this process: it reads the solutions of each part as a
//! table, through a `SERVICE` handler that never leaves the process. The solutions found so far
//! restrict what the next part asks for. Filters and limits move into the parts, and each part
//! asks only for the variables that the rest of the query needs.
//!
//! The data is merged as RDF defines it: a triple that several sources have counts once, and
//! two sources never share a blank node. A blank node has a name only inside one answer of a
//! source, so it can appear under several names in the result. If the query has to compare
//! blank nodes of two answers, it starts again: each source first gives all its triples with
//! blank nodes that match a pattern of the query, in one answer. These form one more source in
//! this process.

mod algebra;
mod blanks;
mod paths;
mod rewrite;

use crate::discovery::{discover, Fetcher};
use crate::execute::{ask_each, Answers, Source};
use crate::operators::has_blank;
use crate::select::Select;
use crate::{
    select_sources_with_pattern_probes, BindJoin, Capability, FedError, FederatedSource,
    FilterClass, Interface, LocalSource, PatternProbeConfig, PatternProbeSession, ProbeSource,
    Relation, SourceType, StreamOptions, SubQuery,
};
use algebra::{
    all_of, anchored, certain, exists, expressions, name_shared_blanks, portable, predicates,
    scope, set_time, walk, with_inner, Vars,
};
use blanks::{Blanks, Conflict, Origins};
use oxrdf::{BlankNode, Literal, NamedNode, Term, Triple, Variable};
use rewrite::{filter_inside, limited, mentions, sink_right, Want};
use spargebra::algebra::{Expression as E, Function, GraphPattern as G};
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern};
use spargebra::{Query, SparqlParser};
use sparq_core::dict::Dict;
use sparq_core::Graph;
use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows, PreparedQuery};
use sparq_fedplan::{Bgp, PatternSources, SourceCandidate, SourceDescriptor, SourceId, Var};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// One source, with what is known about it.
pub struct Member {
    /// The address of its SPARQL endpoint, for probes.
    pub url: String,
    /// Answers the requests.
    pub source: Source,
    /// What the source can do.
    pub capability: Capability,
    /// The statistics of the source, if it publishes any.
    pub descriptor: Option<SourceDescriptor>,
}

impl Member {
    /// Read the service description and the statistics of the endpoint at `url`.
    pub fn discover(url: &str, source: Source, fetcher: &dyn Fetcher) -> Result<Member, String> {
        let found = discover(url, fetcher)?;
        Ok(Member {
            url: url.to_owned(),
            source,
            capability: found.capability.into(),
            descriptor: found.descriptor,
        })
    }
}

/// The answer to a query, by its form.
#[derive(Debug, Clone)]
pub enum Answer {
    /// SELECT. Rows are in the order of the query if it has an ORDER BY.
    Solutions(Relation),
    /// ASK
    Boolean(bool),
    /// CONSTRUCT
    Graph(Vec<Triple>),
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum QueryError {
    /// The query is not valid SPARQL.
    Syntax(String),
    /// The query uses this part of SPARQL, which works over a single source only or not at all.
    Unsupported(String),
    /// The query compares blank nodes of two answers of one source, whose names mean nothing
    /// outside an answer. This happens with fragment servers, with endpoints that evaluate no
    /// FILTER, and for blank nodes inside triple terms.
    BlankNode,
    /// A source failed.
    Source(FedError),
    /// The local evaluation failed.
    Engine(String),
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryError::Syntax(e) => write!(f, "Invalid SPARQL: {e}"),
            QueryError::Unsupported(what) => {
                write!(f, "This is not supported over several sources: {what}")
            }
            QueryError::BlankNode => f.write_str(
                "The query compares blank nodes of two answers, whose names mean nothing outside \
                 their answer",
            ),
            QueryError::Source(e) => write!(f, "{e}"),
            QueryError::Engine(e) => write!(f, "Local evaluation failed: {e}"),
        }
    }
}

impl std::error::Error for QueryError {}

impl From<FedError> for QueryError {
    fn from(e: FedError) -> Self {
        match e {
            FedError::BlankNode => QueryError::BlankNode,
            e => QueryError::Source(e),
        }
    }
}

/// Several sources that are queried together.
pub struct Federation<'a> {
    members: &'a [Member],
    prober: Option<(&'a dyn Fetcher, PatternProbeConfig)>,
    options: StreamOptions,
}

impl<'a> Federation<'a> {
    /// Without [`probing`](Self::probing), a member without statistics is asked for everything.
    pub fn new(members: &'a [Member]) -> Self {
        Federation {
            members,
            prober: None,
            options: StreamOptions::default(),
        }
    }

    /// First ask the members without statistics which patterns they have triples for.
    pub fn probing(mut self, fetcher: &'a dyn Fetcher, config: PatternProbeConfig) -> Self {
        self.prober = Some((fetcher, config));
        self
    }

    /// Set the number of requests at once, and the memory for joins.
    pub fn with_options(mut self, options: StreamOptions) -> Self {
        self.options = options;
        self
    }

    /// Answer a SELECT, ASK or CONSTRUCT query. The answer is complete when this returns.
    pub fn query(&self, sparql: &str) -> Result<Answer, QueryError> {
        let mut query = SparqlParser::new()
            .parse_query(sparql)
            .map_err(|e| QueryError::Syntax(e.to_string()))?;
        let (Query::Select {
            pattern, dataset, ..
        }
        | Query::Construct {
            pattern, dataset, ..
        }
        | Query::Ask {
            pattern, dataset, ..
        }
        | Query::Describe {
            pattern, dataset, ..
        }) = &mut query;
        if dataset.is_some() {
            return Err(QueryError::Unsupported("FROM".into()));
        }
        name_shared_blanks(pattern);
        set_time(pattern, &now()?);
        let mut sources = Sources::select(self, pattern);
        let answer = |sources: &Sources| {
            let mut run = Run {
                sources,
                options: &self.options,
                query: &query,
                tables: HashMap::new(),
                made: 0,
                facts: HashSet::new(),
                looked_up: HashMap::new(),
            };
            run.answer()
        };
        let mut result = answer(&sources);
        // The triples with blank nodes can only be compared if they come in one answer.
        for all in [false, true] {
            if !matches!(result, Err(QueryError::BlankNode)) {
                break;
            }
            if sources.fetch_blanks(all, &self.options)? {
                result = answer(&sources);
            }
        }
        result
    }
}

/// The current time as an xsd:dateTime.
fn now() -> Result<Literal, QueryError> {
    let answer = sparq_engine::query(&Graph::new(), "SELECT (NOW() AS ?now) {}");
    match answer.map_err(QueryError::Engine)?.rows.pop().and_then(|mut row| row.pop()?) {
        Some(Term::Literal(now)) => Ok(now),
        _ => Err(QueryError::Engine("no current time".into())),
    }
}

/// The members in the form that the planner uses, and where the triples of each pattern lie.
struct Sources {
    sources: Vec<Source>,
    capabilities: Vec<Capability>,
    descriptors: Vec<SourceDescriptor>,
    /// The patterns of the query by their key, with the sources that can have triples for them.
    patterns: BTreeMap<String, Pattern>,
    fallback: f64,
    own: Option<Own>,
}

struct Pattern {
    pattern: TriplePattern,
    candidates: Vec<SourceCandidate>,
}

/// The last of the sources: the triples with blank nodes of all others, in this process.
struct Own {
    /// The answers that they come from, one for each source.
    answers: BTreeSet<(usize, usize)>,
    /// Whether it has all of them, not only those that match a pattern of the query.
    all: bool,
    triples: Vec<[Term; 3]>,
}

/// A graph in this process as a source.
struct Local {
    id: LocalSource,
    graph: Graph,
}

impl FederatedSource for Local {
    fn source_type(&self) -> SourceType<'_> {
        SourceType::Local(&self.id)
    }

    fn discover(&self) -> Result<(Capability, Option<SourceDescriptor>), FedError> {
        self.id.discover()
    }

    fn execute(&self, sub: &SubQuery) -> Result<String, FedError> {
        sparq_engine::query_json(&self.graph, &sub.sparql).map_err(FedError::Transport)
    }
}

/// Nothing is ever asked through this one.
struct NoProbes;

impl Fetcher for NoProbes {
    fn get(&self, _url: &str, _accept: &str) -> Result<String, String> {
        Err("no probes".into())
    }
}

impl Sources {
    fn select(federation: &Federation<'_>, query: &G) -> Sources {
        let mut patterns = BTreeMap::new();
        walk(query, &mut |g| {
            let triples = match g {
                G::Bgp { patterns } => patterns.clone(),
                G::Path { path, .. } => predicates(path).into_iter().map(algebra::step).collect(),
                _ => vec![],
            };
            for t in triples {
                patterns.insert(key(&plan_terms(&t)), t);
            }
        });
        let members = federation.members;
        // Without predicates, a description proves nothing about a pattern.
        let useful = |d: &&SourceDescriptor| d.predicates().next().is_some();
        let probed: Vec<ProbeSource<'_>> = members
            .iter()
            .map(|m| ProbeSource {
                endpoint: &m.url,
                descriptor: m.descriptor.as_ref().filter(useful),
            })
            .collect();
        let config = PatternProbeConfig::default();
        let (fetcher, config) = federation.prober.unwrap_or((&NoProbes, config));
        let mut session = PatternProbeSession::new(fetcher, config);
        let bgp = Bgp::new(patterns.values().map(|t| normal(plan_terms(t))).collect());
        let found = select_sources_with_pattern_probes(&bgp, &probed, &mut session);
        let unknown = |m: &Member| SourceDescriptor::builder(SourceId::new(&m.url)).build();
        Sources {
            sources: members.iter().map(|m| Arc::clone(&m.source)).collect(),
            capabilities: members.iter().map(|m| m.capability.clone()).collect(),
            descriptors: members
                .iter()
                .map(|m| m.descriptor.clone().unwrap_or_else(|| unknown(m)))
                .collect(),
            patterns: patterns
                .into_iter()
                .zip(found.into_iter().map(|p| p.candidates))
                .map(|((key, pattern), candidates)| {
                    let found = Pattern {
                        pattern,
                        candidates,
                    };
                    (key, found)
                })
                .collect(),
            fallback: session.config().fallback_cardinality,
            own: None,
        }
    }

    /// The sources that can have triples for the pattern.
    fn of(&self, pattern: &sparq_fedplan::TriplePattern) -> Vec<SourceCandidate> {
        let known = self.patterns.get(&key(pattern)).map(|p| p.candidates.clone());
        let mut found = known.unwrap_or_else(|| {
            let all = 0..self.members();
            all.map(|source| SourceCandidate {
                source,
                estimated_cardinality: self.fallback,
            })
            .collect()
        });
        if let Some(own) = &self.own {
            let matches = own.triples.iter().filter(|t| fits(pattern, t)).count();
            if matches > 0 {
                found.push(SourceCandidate {
                    source: self.members(),
                    estimated_cardinality: matches as f64,
                });
            }
        }
        found
    }

    /// The number of sources without `own`.
    fn members(&self) -> usize {
        self.sources.len() - usize::from(self.own.is_some())
    }

    /// Whether the term has the same name in every answer. A blank node has only if it comes
    /// from `own`.
    fn stable(&self, term: &Term) -> bool {
        let mut origins = BTreeSet::new();
        blanks::note(term, &mut origins);
        let own = self.own.as_ref().map(|own| &own.answers);
        !has_blank(term) || own.is_some_and(|a| !origins.is_empty() && origins.is_subset(a))
    }

    /// Read the triples with blank nodes that match a pattern of the query, or `all` of them,
    /// and make them a source. All blank nodes of one source come in one answer, so they can be
    /// compared. Returns whether that is possible.
    fn fetch_blanks(&mut self, all: bool, options: &StreamOptions) -> Result<bool, QueryError> {
        let [s, p, o] = ["s", "p", "o"].map(Variable::new_unchecked);
        if self.own.take().is_some() {
            self.sources.pop();
            self.capabilities.pop();
            self.descriptors.pop();
        }
        let mut requests = Vec::new();
        for source in 0..self.members() {
            let mut patterns = Vec::new();
            if all {
                patterns.push(algebra::step(p.clone().into()));
            } else {
                let here = |f: &&Pattern| f.candidates.iter().any(|c| c.source == source);
                patterns.extend(self.patterns.values().filter(here).map(|f| f.pattern.clone()));
            }
            let parts = patterns.iter().filter_map(|t| blank_triples(t, [&s, &p, &o]));
            let Some(union) = parts.reduce(|left, right| G::Union {
                left: Box::new(left),
                right: Box::new(right),
            }) else {
                continue;
            };
            let can = &self.capabilities[source];
            let query = Query::Select {
                dataset: None,
                pattern: G::Project {
                    inner: Box::new(union),
                    variables: vec![s.clone(), p.clone(), o.clone()],
                },
                base_iri: None,
            };
            let sparql = query.to_string();
            if matches!(can.interface, Interface::BrTpf | Interface::Tpf)
                || can.pushable_filters != FilterClass::Full
                || !unescaped(&sparql)
            {
                return Ok(false);
            }
            let project = [&s, &p, &o].map(|v| v.as_str().to_owned()).into();
            requests.push((source, SubQuery { sparql, project }));
        }
        let mut triples = HashSet::new();
        for some in requests.chunks(options.workers.max(1)) {
            let ask = |(source, sub): &(usize, SubQuery)| {
                let (from, can) = (&self.sources[*source], &self.capabilities[*source]);
                let place = String::new();
                ask_each(None, &[(*source, from, can)], sub.clone(), place, f64::INFINITY, options)
            };
            let answers: Vec<Answers> = some.iter().map(ask).collect();
            for answer in answers {
                for row in collect(answer)?.rows {
                    if let Ok([Some(s), Some(p), Some(o)]) = <[_; 3]>::try_from(row) {
                        triples.insert([s, p, o]);
                    }
                }
            }
        }
        let triples: Vec<[Term; 3]> = triples.into_iter().collect();
        let mut answers = BTreeSet::new();
        triples.iter().flatten().for_each(|t| blanks::note(t, &mut answers));
        let name = "urn:sparq:federation:blank-nodes";
        let descriptor = SourceDescriptor::builder(SourceId::new(name));
        self.descriptors.push(descriptor.total_triples(triples.len() as u64).build());
        self.capabilities.push(Capability::local());
        self.sources.push(Arc::new(Local {
            id: LocalSource { id: name.into() },
            graph: graph_of(&triples),
        }));
        self.own = Some(Own {
            answers,
            all,
            triples,
        });
        Ok(true)
    }

    /// About how many triples match the pattern.
    fn size(&self, pattern: &TriplePattern) -> f64 {
        let candidates = self.of(&plan_terms(pattern));
        candidates.iter().map(|c| c.estimated_cardinality).sum()
    }
}

/// The pattern in the terms of the planner. A triple term counts as a variable, which can only
/// keep more sources.
fn plan_terms(t: &TriplePattern) -> sparq_fedplan::TriplePattern {
    use sparq_fedplan::Term;
    let term = |t: &TermPattern, place: &str| match t {
        TermPattern::NamedNode(n) => Term::Iri(n.as_str().into()),
        TermPattern::Literal(l) => Term::Literal(l.to_string()),
        TermPattern::Variable(v) => Term::Var(Var::new(format!("?{}", v.as_str()))),
        TermPattern::BlankNode(b) => Term::Var(Var::new(format!("_{}", b.as_str()))),
        TermPattern::Triple(_) => Term::Var(Var::new(place)),
    };
    let predicate = match &t.predicate {
        NamedNodePattern::NamedNode(n) => Term::Iri(n.as_str().into()),
        NamedNodePattern::Variable(v) => Term::Var(Var::new(format!("?{}", v.as_str()))),
    };
    sparq_fedplan::TriplePattern::new(term(&t.subject, "s"), predicate, term(&t.object, "o"))
}

/// The pattern with variables numbered in their order, so that equal patterns look equal.
fn normal(t: sparq_fedplan::TriplePattern) -> sparq_fedplan::TriplePattern {
    use sparq_fedplan::Term;
    let mut seen: Vec<Var> = Vec::new();
    let mut number = |t: Term| match t {
        Term::Var(v) => {
            let i = seen.iter().position(|s| *s == v).unwrap_or_else(|| {
                seen.push(v);
                seen.len() - 1
            });
            Term::Var(Var::new(format!("v{i}")))
        }
        t => t,
    };
    let (s, p, o) = (number(t.subject), number(t.predicate), number(t.object));
    sparq_fedplan::TriplePattern::new(s, p, o)
}

fn key(t: &sparq_fedplan::TriplePattern) -> String {
    format!("{:?}", normal(t.clone()))
}

/// Whether the triple matches the pattern.
fn fits(pattern: &sparq_fedplan::TriplePattern, triple: &[Term; 3]) -> bool {
    use sparq_fedplan::Term as T;
    let mut values: HashMap<&Var, &Term> = HashMap::new();
    let places = [&pattern.subject, &pattern.predicate, &pattern.object];
    places.into_iter().zip(triple).all(|(t, value)| match (t, value) {
        (T::Iri(iri), Term::NamedNode(n)) => n.as_str() == iri,
        (T::Literal(l), Term::Literal(value)) => value.to_string() == *l,
        (T::Var(v), value) => *values.entry(v).or_insert(value) == value,
        _ => false,
    })
}

/// The triples with a blank node that match the pattern, as `?s ?p ?o`.
fn blank_triples(t: &TriplePattern, [s, p, o]: [&Variable; 3]) -> Option<G> {
    let node = |t: &TermPattern| match t {
        TermPattern::NamedNode(n) => Some(E::from(n.clone())),
        TermPattern::Literal(l) => Some(E::from(l.clone())),
        TermPattern::Variable(_) | TermPattern::BlankNode(_) | TermPattern::Triple(_) => None,
    };
    let predicate = match &t.predicate {
        NamedNodePattern::NamedNode(n) => Some(E::from(n.clone())),
        NamedNodePattern::Variable(_) => None,
    };
    let (subject, object) = (node(&t.subject), node(&t.object));
    let open = [(&subject, s), (&object, o)].into_iter().filter(|(value, _)| value.is_none());
    let blank = open.map(|(_, v)| E::FunctionCall(Function::IsBlank, vec![v.clone().into()]));
    let expr = blank.reduce(|a, b| E::Or(Box::new(a), Box::new(b)))?;
    let pattern = TriplePattern {
        subject: subject.as_ref().map_or_else(|| s.clone().into(), |_| t.subject.clone()),
        predicate: predicate.as_ref().map_or_else(|| p.clone().into(), |_| t.predicate.clone()),
        object: object.as_ref().map_or_else(|| o.clone().into(), |_| t.object.clone()),
    };
    let matches = G::Filter {
        expr,
        inner: Box::new(G::Bgp {
            patterns: vec![pattern],
        }),
    };
    let given = [(subject, s), (predicate, p), (object, o)].into_iter();
    let given = given.filter_map(|(value, v)| Some((value?, v)));
    Some(given.fold(matches, |inner, (expression, v)| G::Extend {
        inner: Box::new(inner),
        variable: v.clone(),
        expression,
    }))
}

fn graph_of<'a>(triples: impl IntoIterator<Item = &'a [Term; 3]>) -> Graph {
    let mut dict = Dict::new();
    let triples = triples.into_iter();
    let ids = triples.map(|t| [&t[0], &t[1], &t[2]].map(|term| dict.intern(term))).collect();
    Graph::from_parts(dict, ids)
}

/// An endpoint reads `\\u0041` in a string as an escape before it parses the query. Without
/// that, the text means the same there.
fn unescaped(sparql: &str) -> bool {
    !sparql.to_ascii_lowercase().contains("\\u")
}

/// Solutions that the solutions of the next part must agree with. Each row is there once and
/// has no gap, and a blank node only if every answer gives it the same name.
#[derive(Clone)]
struct Keys {
    rows: Relation,
    /// The variables whose values are the subject or object of some triple.
    nodes: Vars,
}

impl Keys {
    /// The columns of `table` that can be used so.
    fn of(sources: &Sources, table: &Relation, nodes: Vars) -> Option<Keys> {
        let usable = |column: &usize| {
            let mut cells = table.rows.iter().map(|row| row[*column].as_ref());
            cells.all(|cell| cell.is_some_and(|term| sources.stable(term)))
        };
        let columns: Vec<usize> = (0..table.vars.len()).filter(usable).collect();
        Keys::take(table, nodes, &columns)
    }

    /// The keys for a part with the variables `vars`.
    fn on<'a>(&self, vars: impl IntoIterator<Item = &'a Variable>) -> Option<Keys> {
        let vars: HashSet<&str> = vars.into_iter().map(Variable::as_str).collect();
        let shared = |i: &usize| vars.contains(self.rows.vars[*i].as_str());
        let columns: Vec<usize> = (0..self.rows.vars.len()).filter(shared).collect();
        Keys::take(&self.rows, self.nodes.clone(), &columns)
    }

    fn take(table: &Relation, mut nodes: Vars, columns: &[usize]) -> Option<Keys> {
        if columns.is_empty() {
            return None;
        }
        let vars: Vec<String> = columns.iter().map(|&i| table.vars[i].clone()).collect();
        nodes.retain(|v| vars.iter().any(|name| name == v.as_str()));
        let row = |row: &Vec<Option<Term>>| columns.iter().map(|&i| row[i].clone()).collect();
        let rows: HashSet<Vec<Option<Term>>> = table.rows.iter().map(row).collect();
        let rows = Relation {
            vars,
            rows: rows.into_iter().collect(),
        };
        Some(Keys { rows, nodes })
    }

    fn columns(&self) -> Vars {
        let vars = self.rows.vars.iter();
        vars.map(Variable::new_unchecked).collect()
    }
}

/// The solutions of one part of the query.
struct Table {
    rows: Arc<Relation>,
    origins: Origins,
}

const TABLE: &str = "urn:sparq:federation:table:";

/// The number of the table that `g` stands for.
fn table_id(g: &G) -> Option<usize> {
    match g {
        G::Service {
            name: NamedNodePattern::NamedNode(name),
            ..
        } => name.as_str().strip_prefix(TABLE)?.parse().ok(),
        _ => None,
    }
}

/// One evaluation of a query.
struct Run<'a> {
    sources: &'a Sources,
    options: &'a StreamOptions,
    query: &'a Query,
    tables: HashMap<usize, Table>,
    made: usize,
    /// The triples that the patterns in EXISTS can match.
    facts: HashSet<[Term; 3]>,
    /// Where the blank nodes of those patterns come from.
    looked_up: HashMap<G, Origins>,
}

impl Run<'_> {
    fn answer(&mut self) -> Result<Answer, QueryError> {
        Ok(match self.query {
            Query::Select { pattern, .. } => Answer::Solutions(self.solve(pattern, None)?),
            Query::Ask { pattern, .. } => {
                let first = G::Slice {
                    inner: Box::new(all_of(pattern.clone())),
                    start: 0,
                    length: Some(1),
                };
                Answer::Boolean(!self.solve(&first, None)?.rows.is_empty())
            }
            Query::Construct {
                template, pattern, ..
            } => {
                let solutions = self.solve(pattern, None)?;
                let query = PreparedQuery::from(Query::Construct {
                    template: template.clone(),
                    dataset: None,
                    pattern: self.table(solutions),
                    base_iri: None,
                });
                let services = self.services();
                let triples = with_local_services(&services, || {
                    sparq_engine::construct_prepared(&Graph::new(), &query)
                });
                Answer::Graph(triples.map_err(QueryError::Engine)?)
            }
            Query::Describe { .. } => return Err(QueryError::Unsupported("DESCRIBE".into())),
        })
    }

    /// The solutions of `g`. With `keys`, those that agree with none of them can be missing,
    /// or can come from fewer solutions than they should.
    fn solve(&mut self, g: &G, keys: Option<&Keys>) -> Result<Relation, QueryError> {
        self.solve_for(&Want::all(g), g, keys)
    }

    /// The same as far as the rest of the query needs it.
    fn solve_for(
        &mut self,
        want: &Want,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        let tree = self.replace(want, g, keys)?;
        self.run(tree)
    }

    /// `g` with a table for each part that the sources answer.
    fn replace(&mut self, want: &Want, g: &G, keys: Option<&Keys>) -> Result<G, QueryError> {
        let keys = keys.and_then(|k| k.on(&scope(g)));
        let want = want.and(keys.iter().flat_map(Keys::columns));
        match self.ask_directly(&want, g, keys.as_ref())? {
            Some(solutions) => Ok(self.table(solutions)),
            None => self.replace_inside(&want, g, keys.as_ref()),
        }
    }

    /// Ask for `g` as a whole: at the one source that has all its triples, or as one basic
    /// graph pattern over several sources.
    fn ask_directly(
        &mut self,
        want: &Want,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<Option<Relation>, QueryError> {
        // A request can use the keys only for variables that are bound in each solution.
        let every = keys.map_or(0, |k| k.rows.vars.len());
        let keys = keys.and_then(|k| k.on(&certain(g, false)));
        let keys = keys.as_ref();
        let sent = keys.map_or(0, |k| k.rows.vars.len());
        if matches!(g, G::Union { .. }) && sent < every {
            return Ok(None);
        }
        // The keys restrict the solutions after a LIMIT, not before it.
        let limited = matches!(g, G::Slice { .. });
        let part = want.of(g);
        if let Some(source) = self.single_source(g) {
            return self.ask(&[source], &part, scope(&part), self.size(g), keys).map(Some);
        }
        let Some(select) = as_select(&part) else {
            return Ok(None);
        };
        let keys = keys.filter(|_| !limited);
        self.stream(&part, &select, keys).map(Some)
    }

    /// The source that has every triple for `g` and can evaluate all of it.
    fn single_source(&self, g: &G) -> Option<usize> {
        if !portable(g) || !anchored(g, &Vars::new()) {
            return None;
        }
        let mut sources = BTreeSet::new();
        let (mut path, mut aggregate, mut order, mut filter) = (false, false, false, false);
        let mut values = false;
        walk(g, &mut |g| {
            let triples = match g {
                G::Bgp { patterns } => patterns.clone(),
                G::Path { path, .. } => predicates(path).into_iter().map(algebra::step).collect(),
                _ => vec![],
            };
            for t in &triples {
                sources.extend(self.sources.of(&plan_terms(t)).iter().map(|c| c.source));
            }
            path |= matches!(g, G::Path { .. });
            aggregate |= matches!(g, G::Group { .. });
            order |= matches!(g, G::OrderBy { .. } | G::Slice { .. });
            filter |= !expressions(g).is_empty();
            values |= matches!(g, G::Values { .. });
        });
        let mut sources = sources.into_iter();
        let (Some(source), None) = (sources.next(), sources.next()) else {
            return None;
        };
        let can = &self.sources.capabilities[source];
        let able = !matches!(can.interface, Interface::BrTpf | Interface::Tpf)
            && (can.property_paths || !path)
            && (can.aggregates || !aggregate)
            && (can.order_limit || !order)
            && (can.pushable_filters == FilterClass::Full || !filter)
            && (can.bind_join == BindJoin::Values || !values);
        (able && unescaped(&g.to_string())).then_some(source)
    }

    /// Ask each of `sources` for the solutions of `g`, of which there are about `size`. A
    /// solution that several sources give counts once.
    fn ask(
        &mut self,
        sources: &[usize],
        g: &G,
        vars: Vec<Variable>,
        size: f64,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        let mut pattern = g.clone();
        // An empty table that marks the place of the keys.
        let mut place = String::new();
        if let Some(keys) = keys {
            let text = g.to_string();
            let mut name = "__keys".to_owned();
            while text.contains(&name) {
                name.push('_');
            }
            let table = G::Values {
                variables: vec![Variable::new_unchecked(name)],
                bindings: vec![],
            };
            place = table.to_string();
            pattern = algebra::restrict(g, &table, &keys.columns());
        }
        let whole = matches!(
            pattern,
            G::Project { .. } | G::Slice { .. } | G::Distinct { .. } | G::Reduced { .. }
        );
        if !whole {
            let variables = vars.clone();
            let inner = Box::new(pattern);
            pattern = G::Project { inner, variables };
        }
        let query = Query::Select {
            dataset: None,
            pattern,
            base_iri: self.query.base_iri().cloned(),
        };
        let sub = SubQuery {
            sparql: query.to_string(),
            project: vars.into_iter().map(Variable::into_string).collect(),
        };
        let all = &self.sources;
        let sources = sources.iter().map(|&i| (i, &all.sources[i], &all.capabilities[i]));
        let answers = ask_each(
            keys.map(|k| k.rows.clone()),
            &sources.collect::<Vec<_>>(),
            sub,
            place,
            size,
            self.options,
        );
        collect(answers)
    }

    /// Ask every member for `pattern`. A solution that several give counts once.
    fn everywhere(&mut self, pattern: &G, keys: &Keys) -> Result<Relation, QueryError> {
        let sources: Vec<usize> = (0..self.sources.members()).collect();
        let fragments = |&i: &usize| {
            let interface = self.sources.capabilities[i].interface;
            matches!(interface, Interface::BrTpf | Interface::Tpf)
        };
        if sources.iter().any(fragments) {
            return Err(QueryError::Unsupported(
                "a path of length zero from given values, over a fragment server".into(),
            ));
        }
        self.ask(&sources, pattern, scope(pattern), f64::INFINITY, Some(keys))
    }

    /// Answer `g`, which has the solutions of `select`, with one request or more for each source.
    fn stream(
        &mut self,
        g: &G,
        select: &Select,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        let patterns = select.bgp.patterns.iter().enumerate();
        let selection: Vec<PatternSources> = patterns
            .map(|(pattern, t)| PatternSources {
                pattern,
                candidates: self.sources.of(t),
            })
            .collect();
        let caps = &self.sources.capabilities;
        let own = self.sources.own.as_ref().map(|_| self.sources.members());
        let requests = select.requests_beside(own, &selection, caps);
        let residual = select.residual(&requests.map_err(QueryError::Unsupported)?);
        let answers = select.stream_from(
            keys.map(|k| k.rows.clone()),
            own,
            &selection,
            &self.sources.descriptors,
            caps,
            &self.sources.sources,
            self.options,
        );
        let mut answers = answers.map_err(QueryError::Unsupported)?;
        let mut modifiers = Vec::new();
        let mut group = g;
        while let G::Slice { inner, .. }
        | G::Project { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner } = group
        {
            modifiers.push(group);
            group = inner;
        }
        let ordered = modifiers.iter().any(|g| matches!(g, G::OrderBy { .. }));
        let solutions = match select.limit {
            Some(n) if !ordered && residual.is_none() => first(&mut answers, n as usize, select)?,
            _ => collect(answers)?,
        };
        // Leave out the variables that stand for blank nodes of the query.
        let solutions = project(solutions, &scope(group));
        if modifiers.is_empty() && residual.is_none() {
            return Ok(solutions);
        }
        let mut tree = self.table(solutions);
        if let Some(expr) = residual {
            let inner = Box::new(tree);
            tree = G::Filter { expr, inner };
        }
        for modifier in modifiers.into_iter().rev() {
            tree = with_inner(modifier, tree);
        }
        self.run(tree)
    }

    /// Evaluate the parts of `g` and leave `g` itself to the engine.
    fn replace_inside(
        &mut self,
        want: &Want,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<G, QueryError> {
        if let G::Filter { expr, inner } = g {
            if let Some(g) = filter_inside(expr, inner) {
                return self.replace(want, &g, keys);
            }
        }
        Ok(match g {
            G::Values { .. } => g.clone(),
            G::Bgp { patterns } if patterns.is_empty() => g.clone(),
            G::Bgp { .. } => return Err(QueryError::Unsupported("a triple term".into())),
            G::Path { .. } => {
                let solutions = self.path(g, keys)?;
                self.table(solutions)
            }
            G::Join { .. } => {
                let solutions = self.join(want, g, keys)?;
                self.table(solutions)
            }
            G::Union { left, right } => G::Union {
                left: Box::new(self.replace(want, left, keys)?),
                right: Box::new(self.replace(want, right, keys)?),
            },
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                let mut want = want.and(expression.iter().flat_map(mentions));
                want.set &= expression.iter().all(algebra::repeatable);
                let solutions = self.solve_for(&want.and(scope(right)), left, keys)?;
                if solutions.rows.is_empty() {
                    return Ok(self.table(solutions));
                }
                let found = Keys::of(self.sources, &solutions, certain(left, true));
                let (right, expression) = sink_right(left, right, expression.as_ref());
                let right = self.replace(&want.and(scope(left)), &right, found.as_ref())?;
                for inner in expression.iter().flat_map(exists) {
                    self.look_up(inner, found.as_ref(), &Vars::new())?;
                }
                G::LeftJoin {
                    left: Box::new(self.table(solutions)),
                    right: Box::new(right),
                    expression,
                }
            }
            G::Minus { left, right } => {
                let solutions = self.solve_for(&want.and(scope(right)), left, keys)?;
                let vars = scope(right);
                let shared = solutions.vars.iter().any(|v| vars.iter().any(|w| w.as_str() == v));
                if solutions.rows.is_empty() || !shared {
                    return Ok(self.table(solutions));
                }
                let found = Keys::of(self.sources, &solutions, certain(left, true));
                let shared = Want {
                    vars: scope(left).into_iter().collect(),
                    set: true,
                };
                let right = Box::new(self.replace(&shared, right, found.as_ref())?);
                let left = Box::new(self.table(solutions));
                G::Minus { left, right }
            }
            G::Slice {
                inner,
                start,
                length,
            } => {
                let end = length.map(|n| n.saturating_add(*start));
                let part = end.map_or_else(|| (**inner).clone(), |end| limited(inner, end));
                let inner = self.replace(&want.inside(g), &part, None)?;
                with_inner(g, inner)
            }
            G::Filter { inner, .. }
            | G::Extend { inner, .. }
            | G::OrderBy { inner, .. }
            | G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Group { inner, .. } => {
                let want = want.inside(g);
                let lookups: Vec<&G> = expressions(g).into_iter().flat_map(exists).collect();
                let inner = if lookups.is_empty() {
                    self.replace(&want, inner, keys)?
                } else {
                    let solutions = self.solve_for(&want, inner, keys)?;
                    let found = Keys::of(self.sources, &solutions, certain(inner, true));
                    for inner in lookups {
                        if !solutions.rows.is_empty() {
                            self.look_up(inner, found.as_ref(), &Vars::new())?;
                        }
                    }
                    self.table(solutions)
                };
                with_inner(g, inner)
            }
            G::Lateral { .. } => return Err(QueryError::Unsupported("LATERAL".into())),
            G::Graph { .. } => return Err(QueryError::Unsupported("GRAPH".into())),
            G::Service { .. } => return Err(QueryError::Unsupported("SERVICE".into())),
        })
    }

    /// Join the parts one after the other, the smallest first. Each asks only for what agrees
    /// with the solutions so far.
    fn join(&mut self, want: &Want, g: &G, keys: Option<&Keys>) -> Result<Relation, QueryError> {
        let mut parts = self.parts(g);
        // A variable without a value must not get one from the keys.
        let keys = keys.and_then(|k| k.on(&certain(g, false)));
        let mut nodes = keys.as_ref().map(|k| k.nodes.clone()).unwrap_or_default();
        let mut solutions = keys.map(|k| k.rows);
        while !parts.is_empty() {
            let connected = |part: &G| {
                solutions.as_ref().is_some_and(|s| {
                    scope(part).iter().any(|v| s.vars.iter().any(|w| w == v.as_str()))
                })
            };
            let costs = parts.iter().map(|part| {
                // Without a known end, a path of length zero has a solution for each node.
                let all = !connected(part) && !anchored(part, &Vars::new());
                let size = if all { f64::INFINITY } else { self.size(part) };
                (!connected(part), size)
            });
            let first = costs
                .enumerate()
                .min_by(|(_, a), (_, b)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
                .map_or(0, |(i, _)| i);
            let part = parts.remove(first);
            let found = solutions.as_ref().and_then(|s| Keys::of(self.sources, s, nodes.clone()));
            let mut want = want.and(parts.iter().flat_map(scope));
            let known = solutions.iter().flat_map(|s| s.vars.iter().map(Variable::new_unchecked));
            let next = self.solve_for(&want.and(known), &part, found.as_ref())?;
            nodes.extend(certain(&part, true));
            let joined = match solutions {
                None => next,
                Some(solutions) => {
                    let tree = G::Join {
                        left: Box::new(self.table(solutions)),
                        right: Box::new(self.table(next)),
                    };
                    // To compare the solutions here could need the names of blank nodes.
                    want.set = false;
                    self.run(want.of(&tree))?
                }
            };
            if joined.rows.is_empty() {
                return Ok(project(joined, &scope(g)));
            }
            solutions = Some(joined);
        }
        solutions.ok_or_else(|| QueryError::Engine("a join without parts".into()))
    }

    /// The parts of a join. Those that one request can cover are together.
    fn parts(&self, g: &G) -> Vec<G> {
        let join = |left: G, right: G| G::Join {
            left: Box::new(left),
            right: Box::new(right),
        };
        let all = algebra::joined(g).into_iter().cloned();
        let (groups, mut parts): (Vec<G>, Vec<G>) = all.partition(|g| as_select(g).is_some());
        match groups.iter().cloned().reduce(join) {
            Some(whole) if as_select(&whole).is_some() => parts.push(whole),
            _ => parts.extend(groups),
        }
        let mut i = 0;
        while i < parts.len() {
            let source = self.single_source(&parts[i]);
            let vars = scope(&parts[i]);
            let same = (i + 1..parts.len()).find(|&j| {
                source.is_some()
                    && self.single_source(&parts[j]) == source
                    && scope(&parts[j]).iter().any(|v| vars.contains(v))
            });
            match same {
                Some(j) => {
                    let other = parts.remove(j);
                    let first = std::mem::take(&mut parts[i]);
                    parts[i] = join(first, other);
                }
                None => i += 1,
            }
        }
        parts
    }

    /// About how many solutions `g` has.
    fn size(&self, g: &G) -> f64 {
        match g {
            G::Bgp { patterns } => {
                let sizes = patterns.iter().map(|t| self.sources.size(t));
                sizes.reduce(f64::min).unwrap_or(1.0)
            }
            G::Path { path, .. } => {
                let steps = predicates(path).into_iter().map(algebra::step);
                steps.map(|t| self.sources.size(&t)).sum()
            }
            G::Values { bindings, .. } => bindings.len() as f64,
            G::Join { left, right } | G::Lateral { left, right } => {
                self.size(left).min(self.size(right))
            }
            G::Union { left, right } => self.size(left) + self.size(right),
            G::LeftJoin { left, .. } | G::Minus { left, .. } => self.size(left),
            G::Slice { inner, length, .. } => {
                let limit = length.map_or(f64::INFINITY, |n| n as f64);
                self.size(inner).min(limit)
            }
            G::Group {
                inner, variables, ..
            } if !variables.is_empty() => self.size(inner),
            G::Group { .. } => 1.0,
            G::Filter { inner, .. }
            | G::Graph { inner, .. }
            | G::Extend { inner, .. }
            | G::OrderBy { inner, .. }
            | G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Service { inner, .. } => self.size(inner),
        }
    }

    /// Collect the triples that the pattern of an EXISTS can match for the solutions in `keys`.
    /// The engine evaluates the EXISTS over these. `bound` are the variables that other patterns
    /// of the EXISTS bind to nodes of these triples.
    fn look_up(&mut self, g: &G, keys: Option<&Keys>, bound: &Vars) -> Result<(), QueryError> {
        let keys = keys.and_then(|k| k.on(&certain(g, false)));
        let keys = keys.as_ref();
        let with = |other: &G| -> Vars { bound.union(&certain(other, true)).cloned().collect() };
        match g {
            G::Bgp { patterns } if !patterns.is_empty() => {
                let triple = |t: &TermPattern| matches!(t, TermPattern::Triple(_));
                if patterns.iter().any(|t| triple(&t.subject) || triple(&t.object)) {
                    return Err(QueryError::Unsupported("a triple term in EXISTS".into()));
                }
                let patterns: Vec<TriplePattern> = patterns.iter().map(without_blanks).collect();
                let bgp = G::Bgp {
                    patterns: patterns.clone(),
                };
                let solutions = self.solve(&bgp, keys)?;
                for row in &solutions.rows {
                    let found = patterns.iter().map(|t| instance(t, &solutions.vars, row));
                    self.facts.extend(found.flatten());
                }
                self.looked_up_from(g, origins(&solutions));
            }
            G::Path { .. } => {
                let mut nodes = BTreeSet::new();
                for triple in self.path_facts(g, keys, bound)? {
                    blanks::note(&triple[0], &mut nodes);
                    blanks::note(&triple[2], &mut nodes);
                    self.facts.insert(triple);
                }
                let ends = scope(g).into_iter().map(|v| (v, nodes.clone()));
                self.looked_up_from(g, ends.collect());
            }
            G::Join { left, right } => {
                self.look_up(left, keys, &with(right))?;
                self.look_up(right, keys, &with(left))?;
            }
            G::LeftJoin { left, right, .. } | G::Minus { left, right } => {
                self.look_up(left, keys, bound)?;
                self.look_up(right, None, &with(left))?;
            }
            G::Slice { inner, .. } | G::Group { inner, .. } => {
                self.look_up(inner, None, &Vars::new())?;
            }
            G::Project { inner, variables } => {
                let kept = bound.iter().filter(|v| variables.contains(v));
                self.look_up(inner, keys, &kept.cloned().collect())?;
            }
            G::Lateral { .. } | G::Graph { .. } | G::Service { .. } => {
                return Err(QueryError::Unsupported(g.to_string()));
            }
            g => {
                for inner in algebra::children(g) {
                    self.look_up(inner, keys, bound)?;
                }
            }
        }
        for inner in expressions(g).into_iter().flat_map(exists) {
            self.look_up(inner, None, &Vars::new())?;
        }
        Ok(())
    }

    fn looked_up_from(&mut self, g: &G, origins: Origins) {
        blanks::merge(self.looked_up.entry(g.clone()).or_default(), origins);
    }

    /// Keep `rows` and return the pattern that reads them.
    fn table(&mut self, rows: Relation) -> G {
        let id = self.made;
        self.made += 1;
        let variables = rows.vars.iter().map(Variable::new_unchecked).collect();
        let table = Table {
            origins: origins(&rows),
            rows: Arc::new(rows),
        };
        self.tables.insert(id, table);
        G::Service {
            name: NamedNode::new_unchecked(format!("{TABLE}{id}")).into(),
            inner: Box::new(G::Values {
                variables,
                bindings: vec![],
            }),
            silent: false,
        }
    }

    /// Hand all tables over to the engine.
    fn services(&mut self) -> LocalServiceRegistry {
        let mut services = LocalServiceRegistry::new();
        for (id, table) in &self.tables {
            let rows = Arc::clone(&table.rows);
            services.register(format!("{TABLE}{id}"), move |_| {
                let vars = rows.vars.iter().map(Variable::new_unchecked).collect();
                Ok(LocalServiceRows::new(vars, rows.rows.clone()))
            });
        }
        services
    }

    /// Evaluate a pattern over tables. This uses the tables up.
    fn run(&mut self, tree: G) -> Result<Relation, QueryError> {
        if let Some(table) = table_id(&tree).and_then(|id| self.tables.remove(&id)) {
            return Ok(Arc::try_unwrap(table.rows).unwrap_or_else(|rows| (*rows).clone()));
        }
        let mut used = Vec::new();
        walk(&tree, &mut |g| used.extend(table_id(g)));
        let blanks = Blanks {
            tables: used
                .iter()
                .filter_map(|id| Some((*id, &self.tables.get(id)?.origins)))
                .collect(),
            patterns: &self.looked_up,
        };
        blanks.check(&tree, &Origins::new()).map_err(|Conflict| QueryError::BlankNode)?;
        let graph = graph_of(&self.facts);
        let pattern = match tree {
            G::Project { .. } | G::Slice { .. } | G::Distinct { .. } | G::Reduced { .. } => tree,
            tree => all_of(tree),
        };
        let query = PreparedQuery::from(Query::Select {
            dataset: None,
            pattern,
            base_iri: self.query.base_iri().cloned(),
        });
        let services = self.services();
        let answer = with_local_services(&services, || {
            sparq_engine::query_prepared(&graph, &query)
        })
        .map_err(QueryError::Engine)?;
        self.tables.retain(|id, _| !used.contains(id));
        Ok(Relation {
            vars: answer.vars.into_iter().map(Variable::into_string).collect(),
            rows: answer.rows,
        })
    }
}

/// `g` as one basic graph pattern with filters, if it is one. The solutions before the first of
/// a LIMIT with OFFSET count too.
fn as_select(g: &G) -> Option<Select> {
    let (mut rest, mut end) = (g, None);
    if let G::Slice {
        inner,
        start,
        length,
    } = g
    {
        (rest, end) = (inner, Some(length.as_ref()?.checked_add(*start)?));
    }
    let mut distinct = false;
    while let G::Distinct { inner } | G::Reduced { inner } = rest {
        (rest, distinct) = (inner, true);
    }
    let mut rest = match rest {
        G::Project { inner, variables } => {
            let (mut inner, mut variables) = (inner, variables.clone());
            while let G::Project {
                inner: next,
                variables: shown,
            } = &**inner
            {
                variables.retain(|v| shown.contains(v));
                inner = next;
            }
            G::Project {
                inner: inner.clone(),
                variables,
            }
        }
        G::Bgp { .. } | G::Join { .. } | G::Filter { .. } => all_of(rest.clone()),
        _ => return None,
    };
    if end.is_some() {
        rest = G::Slice {
            inner: Box::new(rest),
            start: 0,
            length: end,
        };
    }
    let mut select = Select::from_algebra(rest).ok()?;
    select.distinct = distinct;
    Some(select)
}

/// The first `n` solutions, or the first `n` that differ if only those count. Whoever asks the
/// sources then stops.
fn first(answers: &mut Answers, n: usize, select: &Select) -> Result<Relation, QueryError> {
    let shown = |i: &usize| select.projection.contains(&answers.vars[*i]);
    let shown: Vec<usize> = (0..answers.vars.len()).filter(shown).collect();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    while rows.len() < n {
        let Some(solution) = answers.solutions.next() else {
            break;
        };
        let row = solution?.cells;
        let part = || shown.iter().map(|&i| row[i].clone()).collect::<Vec<_>>();
        if !select.distinct || seen.insert(part()) {
            rows.push(row);
        }
    }
    Ok(Relation {
        rows,
        vars: answers.vars.clone(),
    })
}

fn collect(answers: Answers) -> Result<Relation, QueryError> {
    let rows = answers.solutions.map(|s| Ok(s?.cells));
    Ok(Relation {
        rows: rows.collect::<Result<_, FedError>>()?,
        vars: answers.vars,
    })
}

/// The columns of `vars`, as far as there are such.
fn project(from: Relation, vars: &[Variable]) -> Relation {
    let kept = |v: &String| vars.iter().any(|w| w.as_str() == v);
    if from.vars.iter().all(kept) {
        return from;
    }
    let columns: Vec<usize> = (0..from.vars.len()).filter(|&i| kept(&from.vars[i])).collect();
    let row = |row: &Vec<Option<Term>>| columns.iter().map(|&i| row[i].clone()).collect();
    Relation {
        rows: from.rows.iter().map(row).collect(),
        vars: columns.iter().map(|&i| from.vars[i].clone()).collect(),
    }
}

/// Where the blank nodes of each column come from.
fn origins(table: &Relation) -> Origins {
    let mut out = Origins::new();
    for (column, var) in table.vars.iter().enumerate() {
        let mut found = BTreeSet::new();
        for term in table.rows.iter().filter_map(|row| row[column].as_ref()) {
            blanks::note(term, &mut found);
        }
        if !found.is_empty() {
            out.insert(Variable::new_unchecked(var), found);
        }
    }
    out
}

/// The pattern with a variable for each blank node, so that a solution names its triples.
fn without_blanks(t: &TriplePattern) -> TriplePattern {
    let term = |t: &TermPattern| match t {
        TermPattern::BlankNode(b) => hidden(b).into(),
        t => t.clone(),
    };
    TriplePattern {
        subject: term(&t.subject),
        predicate: t.predicate.clone(),
        object: term(&t.object),
    }
}

fn hidden(b: &BlankNode) -> Variable {
    Variable::new_unchecked(format!("__blank_{}", b.as_str()))
}

/// The triple that the pattern matched in this solution.
fn instance(t: &TriplePattern, vars: &[String], row: &[Option<Term>]) -> Option<[Term; 3]> {
    let value = |v: &Variable| {
        let column = vars.iter().position(|name| name == v.as_str())?;
        row[column].clone()
    };
    let term = |t: &TermPattern| match t {
        TermPattern::NamedNode(n) => Some(n.clone().into()),
        TermPattern::Literal(l) => Some(l.clone().into()),
        TermPattern::Variable(v) => value(v),
        TermPattern::BlankNode(_) | TermPattern::Triple(_) => None,
    };
    let predicate = match &t.predicate {
        NamedNodePattern::NamedNode(n) => Some(n.clone().into()),
        NamedNodePattern::Variable(v) => value(v),
    };
    Some([term(&t.subject)?, predicate?, term(&t.object)?])
}

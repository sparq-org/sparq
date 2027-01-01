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
//! source, so it can appear under several names in the solutions of a SELECT. Only one source has
//! a given blank node, so it also has every triple with this node. For solutions that join on a
//! blank node, each source therefore gets everything around that node as one request. The other
//! solutions join on names, which mean the same at all sources.
//!
//! That doesn't work for a property path, a UNION, a DISTINCT over several answers, or a
//! CONSTRUCT that puts such nodes into one graph. If one of these has to compare blank nodes of
//! two answers, the query starts again: each source first gives all its triples with blank nodes
//! that match a pattern of the query, in one answer. These form one more source in this process.
//! Small answers from the first attempt are used again.
//!
//! A pattern with a triple term (`<<( ?s ?p ?o )>>`, `<< ?s ?p ?o >>` or `{| ?p ?o |}`) goes to
//! each source that can have one, as a request of its own. A source whose service description
//! names only versions of SPARQL without triple terms gets no such request.
//!
//! The named graphs of all sources are merged by their names. `GRAPH` goes along with the
//! patterns in it, so one request covers all graphs of a source. Only if the solutions of a
//! graph depend on more than one pattern, such as a path or an aggregate, the graphs are
//! evaluated one after the other. `SERVICE` works for the members of the federation, by their
//! address. A query can't send requests anywhere else.
//!
//! [`Federation::explain`] lists the steps and requests of a query without asking a source.

mod algebra;
mod apart;
mod blanks;
mod explain;
mod graphs;
mod partial;
mod paths;
mod rewrite;

pub use explain::{Action, Explanation, Matches, Operation, QuerySize, Step};
pub use partial::{Outcome, PartialAnswer};

use crate::discovery::{discover, Fetcher};
use crate::execute::{ask_each, Answers, Kept, Source};
use crate::operators::has_blank;
use crate::planner::{render_pattern_clause, render_term};
use crate::pushdown::{Nested, Scope};
use crate::select::Select;
use crate::{
    select_sources_with_pattern_probes, BindJoin, Capability, FedError, FederatedSource,
    FilterClass, Interface, LocalSource, PatternProbeConfig, PatternProbeOutcome,
    PatternProbeSession, ProbeSource,
    Relation, SourceType, StreamOptions, SubQuery,
};
use algebra::{
    all_of, anchored, certain, exists, expressions, has_term, name_shared_blanks, one_term,
    portable, predicates, scope, set_time, split_terms, spread_graphs, walk, with_inner,
    with_parts, Vars,
};
use apart::modifiers;
use blanks::{Blanks, Conflict, Origins};
use graphs::{lift, needs, quads, uses, Place};
use oxrdf::{BlankNode, Literal, NamedNode, Term, Triple, Variable};
use rewrite::{conjuncts, filter, filter_inside, limited, mentions, movable, sink_right, Want};
use spargebra::algebra::{Expression as E, Function, GraphPattern as G, QueryDataset};
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern};
use spargebra::{Query, SparqlParser};
use sparq_core::dict::Dict;
use sparq_core::Graph;
use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows, PreparedQuery};
use sparq_fedplan::{Bgp, PatternSources, SourceCandidate, SourceDescriptor, SourceId, Var};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, PoisonError};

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
    /// CONSTRUCT and DESCRIBE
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
    /// outside an answer. This happens with fragment servers. It also happens with endpoints that
    /// evaluate no FILTER, if they can't join the patterns themselves.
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
    /// The members whose addresses SERVICE uses.
    named: &'a [Member],
    prober: Option<(&'a dyn Fetcher, PatternProbeConfig)>,
    options: StreamOptions,
}

impl<'a> Federation<'a> {
    /// Without [`probing`](Self::probing), a member without statistics is asked for everything.
    pub fn new(members: &'a [Member]) -> Self {
        Federation {
            members,
            named: members,
            prober: None,
            options: StreamOptions::default(),
        }
    }

    /// First ask the members without statistics which patterns they have triples for. For patterns
    /// in a GRAPH, or in a query with FROM, that is each member: statistics are about the default
    /// graph.
    pub fn probing(mut self, fetcher: &'a dyn Fetcher, config: PatternProbeConfig) -> Self {
        self.prober = Some((fetcher, config));
        self
    }

    /// Set the number of requests at once, and the memory for joins.
    pub fn with_options(mut self, options: StreamOptions) -> Self {
        self.options = options;
        self
    }

    /// Answer a query. The answer is complete when this returns.
    pub fn query(&self, sparql: &str) -> Result<Answer, QueryError> {
        let (query, mut sources) = self.prepare(sparql, &now()?)?;
        let answer = |sources: &Sources| {
            let mut run = Run::new(sources, &self.options, &query, Live);
            run.answer()
        };
        let mut result = answer(&sources);
        // The triples with blank nodes can only be compared if they come in one answer.
        for all in [false, true, true] {
            if !matches!(result, Err(QueryError::BlankNode)) {
                break;
            }
            if sources.fetch_blanks(all, &self.options)? {
                result = answer(&sources);
            }
        }
        result
    }

    /// Check the entire query before probes or shortcuts can skip an unsupported branch.
    fn validate(&self, pattern: &G) -> Result<(), QueryError> {
        let mut pending = vec![(pattern, false)];
        while let Some((g, in_exists)) = pending.pop() {
            match g {
                G::Lateral { .. } => return Err(QueryError::Unsupported("LATERAL".into())),
                G::Service { name, .. } => {
                    if in_exists {
                        return Err(QueryError::Unsupported("SERVICE in EXISTS".into()));
                    }
                    service_index(name, self.named.iter().map(|m| m.url.as_str()))?;
                }
                G::Path { subject, object, .. }
                    if matches!(subject, TermPattern::Triple(_))
                        || matches!(object, TermPattern::Triple(_)) =>
                {
                    return Err(QueryError::Unsupported("a triple term in a path".into()));
                }
                _ => {}
            }
            pending.extend(algebra::children(g).into_iter().map(|child| (child, in_exists)));
            pending.extend(expressions(g).into_iter().flat_map(exists).map(|inner| (inner, true)));
        }
        Ok(())
    }

    /// The query as it is evaluated, without its FROM clauses, and where its triples are.
    fn prepare(&self, sparql: &str, now: &Literal) -> Result<(Query, Sources), QueryError> {
        let mut query = parse(sparql)?;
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
        self.validate(pattern)?;
        name_shared_blanks(pattern);
        spread_graphs(pattern);
        set_time(pattern, now);
        let (pattern, dataset) = (pattern.clone(), dataset.take());
        let mut read = vec![&pattern];
        let about = any_triple();
        if matches!(query, Query::Describe { .. }) {
            read.push(&about);
        }
        let sources = Sources::select(self, &read, dataset);
        Ok((query, sources))
    }
}

fn service_index<'a>(
    name: &NamedNodePattern,
    mut urls: impl Iterator<Item = &'a str>,
) -> Result<usize, QueryError> {
    let member = |url| matches!(name, NamedNodePattern::NamedNode(n) if n.as_str() == url);
    urls.position(member)
        .ok_or_else(|| QueryError::Unsupported(format!("SERVICE {name}, which is no member")))
}

fn parse(sparql: &str) -> Result<Query, QueryError> {
    SparqlParser::new().parse_query(sparql).map_err(|e| {
        if !sparql.trim().is_empty() && SparqlParser::new().parse_update(sparql).is_ok() {
            QueryError::Unsupported("SPARQL Update".into())
        } else {
            QueryError::Syntax(e.to_string())
        }
    })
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
    urls: Vec<String>,
    sources: Vec<Source>,
    capabilities: Vec<Capability>,
    descriptors: Vec<SourceDescriptor>,
    /// The patterns of the query by their key, with the sources that can have triples for them.
    patterns: BTreeMap<String, Pattern>,
    fallback: f64,
    /// The sources that can have a triple term for a pattern of the query, or that gave one with
    /// a blank node.
    terms: BTreeSet<usize>,
    /// The second kind of these, as they are found.
    nested: Nested,
    kept: Arc<Kept>,
    /// The graphs in the FROM clauses of the query.
    dataset: Option<QueryDataset>,
    own: Option<Own>,
}

struct Pattern {
    place: Place,
    pattern: TriplePattern,
    candidates: Vec<SourceCandidate>,
}

/// The last of the sources: the triples with blank nodes of all others, in this process. It also
/// has all triples with a triple term of the sources in [`Sources::terms`].
struct Own {
    /// The answers that they come from, one for each source.
    answers: BTreeSet<(usize, usize)>,
    /// Whether it has all of them, not only those that match a pattern of the query.
    all: bool,
    quads: Vec<Quad>,
}

/// A triple and the name of its graph, or `None` for the default graph.
type Quad = ([Term; 3], Option<Term>);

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
    /// Find out where the triples for the patterns of the query are.
    fn select(
        federation: &Federation<'_>,
        query: &[&G],
        dataset: Option<QueryDataset>,
    ) -> Sources {
        let mut patterns = BTreeMap::new();
        let mut placed = BTreeMap::new();
        let mut with_terms = HashSet::new();
        for part in query {
            quads(part, &None, &mut |place, t| {
                with_terms.extend(has_term(t).then(|| key(place, &plan_terms(t))));
                // Statistics are about the default graph of an endpoint.
                let known = place.is_none() && dataset.is_none();
                let into = if known { &mut patterns } else { &mut placed };
                into.insert(key(place, &plan_terms(t)), (place.clone(), t.clone()));
            });
        }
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
        let session = PatternProbeSession::new(fetcher, config);
        // Without probes there is nothing to wait for.
        let workers = federation.prober.map_or(1, |_| federation.options.workers);
        let mut session = session.with_workers(workers);
        let bgp = patterns.values().map(|(_, t)| numbered(&None, plan_terms(t)).1);
        let bgp = Bgp::new(bgp.collect());
        let found = select_sources_with_pattern_probes(&bgp, &probed, &mut session);
        let unknown = |m: &Member| SourceDescriptor::builder(SourceId::new(&m.url)).build();
        let mut sources = Sources {
            urls: federation.named.iter().map(|m| m.url.clone()).collect(),
            sources: members.iter().map(|m| Arc::clone(&m.source)).collect(),
            capabilities: members.iter().map(|m| m.capability.clone()).collect(),
            descriptors: members
                .iter()
                .map(|m| m.descriptor.clone().unwrap_or_else(|| unknown(m)))
                .collect(),
            patterns: BTreeMap::new(),
            fallback: session.config().fallback_cardinality,
            terms: BTreeSet::new(),
            nested: Nested::default(),
            kept: Arc::default(),
            dataset,
            own: None,
        };
        let found = found.into_iter().map(|p| p.candidates);
        let candidates = |(place, t): &(Place, TriplePattern)| sources.all(place, &plan_terms(t));
        let mut candidates: Vec<_> = placed.values().map(candidates).collect();
        let mut probes = Vec::new();
        for ((place, t), candidates) in placed.values().zip(&candidates) {
            let clause = clause(place, plan_terms(t));
            let probe = |c: &SourceCandidate| Some((&*members[c.source].url, clause.clone()?));
            probes.extend(candidates.iter().map(probe));
        }
        let mut outcomes = session.probe_clauses(&sources.from(), &probes).into_iter();
        for candidate in &mut candidates {
            candidate.retain_mut(|c| match outcomes.next() {
                Some(PatternProbeOutcome::Empty) => false,
                Some(PatternProbeOutcome::Cardinality { observed, .. }) => {
                    c.estimated_cardinality = observed as f64;
                    true
                }
                Some(PatternProbeOutcome::Unknown) | None => true,
            });
        }
        let known = patterns.into_iter().zip(found).chain(placed.into_iter().zip(candidates));
        let known = known.map(|((key, (place, pattern)), mut candidates)| {
            for candidate in &mut candidates {
                if candidate.estimated_cardinality == sources.fallback {
                    candidate.estimated_cardinality = sources.guess(&plan_terms(&pattern));
                }
            }
            let found = Pattern {
                place,
                pattern,
                candidates,
            };
            (key, found)
        });
        sources.patterns = known.collect();
        let known = with_terms.iter().filter_map(|key| sources.patterns.get(key));
        let known = known.flat_map(|p| &p.candidates).map(|c| c.source);
        sources.terms = known.filter(|i| sources.capabilities[*i].triple_terms).collect();
        sources
    }

    /// Where the answers go, and what turns up in them.
    fn scope(&self) -> Scope {
        Scope {
            nested: Arc::clone(&self.nested),
            kept: Some(Arc::clone(&self.kept)),
            ..Scope::default()
        }
    }

    /// The members that can have triples in this graph. A fragment server has no named graphs.
    fn having(&self, place: &Place) -> Vec<usize> {
        let named = place.is_some() || self.dataset.is_some();
        let fragments = |i: &usize| {
            let interface = self.capabilities[*i].interface;
            matches!(interface, Interface::BrTpf | Interface::Tpf)
        };
        (0..self.members()).filter(|i| !named || !fragments(i)).collect()
    }

    fn all(&self, place: &Place, pattern: &sparq_fedplan::TriplePattern) -> Vec<SourceCandidate> {
        let sources = self.having(place).into_iter();
        let any = sources.map(|source| SourceCandidate {
            source,
            estimated_cardinality: self.guess(pattern),
        });
        any.collect()
    }

    /// The number of triples for a pattern without statistics: the more it says, the fewer.
    fn guess(&self, pattern: &sparq_fedplan::TriplePattern) -> f64 {
        let given = |t: &sparq_fedplan::Term| !matches!(t, sparq_fedplan::Term::Var(_));
        let subject = if given(&pattern.subject) { 100.0 } else { 1.0 };
        let object = if given(&pattern.object) { 10.0 } else { 1.0 };
        self.fallback / (subject * object)
    }

    /// The sources that can have triples for the pattern in this graph.
    fn of(&self, place: &Place, pattern: &sparq_fedplan::TriplePattern) -> Vec<SourceCandidate> {
        let known = self.patterns.get(&key(place, pattern)).map(|p| p.candidates.clone());
        let mut found = known.unwrap_or_else(|| self.all(place, pattern));
        if let Some(own) = &self.own {
            let matches = own.quads.iter().filter(|q| fits(place, pattern, q)).count();
            if matches > 0 {
                found.push(SourceCandidate {
                    source: self.members(),
                    estimated_cardinality: matches as f64,
                });
            }
        }
        found
    }

    /// The same for a pattern that can have a triple term.
    fn at(&self, place: &Place, pattern: &TriplePattern) -> Vec<SourceCandidate> {
        let mut found = self.of(place, &plan_terms(pattern));
        if has_term(pattern) {
            found.retain(|c| match self.own {
                Some(_) => c.source == self.members(),
                None => self.capabilities[c.source].triple_terms,
            });
        }
        found
    }

    /// The FROM clauses for a request.
    fn from(&self) -> String {
        let Some(dataset) = &self.dataset else {
            return String::new();
        };
        let merged = dataset.default.iter().map(|g| format!("FROM {g} "));
        let named = dataset.named.iter().flatten().map(|g| format!("FROM NAMED {g} "));
        merged.chain(named).collect()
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
    /// compared. Returns whether that is possible and gives more than before.
    fn fetch_blanks(&mut self, all: bool, options: &StreamOptions) -> Result<bool, QueryError> {
        let vars @ [_, p, _, g] = &["s", "p", "o", "g"].map(Variable::new_unchecked);
        let known = self.terms.len();
        self.terms.extend(self.nested.lock().unwrap_or_else(PoisonError::into_inner).iter());
        if self.own.as_ref().is_some_and(|own| own.all) && self.terms.len() == known {
            return Ok(false);
        }
        if self.own.take().is_some() {
            self.sources.pop();
            self.capabilities.pop();
            self.descriptors.pop();
        }
        let mut requests = Vec::new();
        for source in 0..self.members() {
            let mut patterns = Vec::new();
            if all {
                let places = self.patterns.values().map(|f| f.place.is_some());
                for named in places.collect::<BTreeSet<_>>() {
                    let place = named.then(|| g.clone().into());
                    if self.having(&place).contains(&source) {
                        patterns.push((place, algebra::step(p.clone().into())));
                    }
                }
            } else {
                let here = |f: &&Pattern| f.candidates.iter().any(|c| c.source == source);
                let here = self.patterns.values().filter(here);
                patterns.extend(here.map(|f| (f.place.clone(), f.pattern.clone())));
            }
            let terms = self.terms.contains(&source);
            let parts = patterns.iter();
            let parts = parts.filter_map(|(place, t)| blank_triples(place, t, vars, terms));
            let Some(union) = parts.reduce(|left, right| G::Union {
                left: Box::new(left),
                right: Box::new(right),
            }) else {
                continue;
            };
            let can = &self.capabilities[source];
            let named = scope(&union).contains(g);
            let shown = if named { &vars[..] } else { &vars[..3] };
            let query = Query::Select {
                dataset: self.dataset.clone(),
                pattern: G::Project {
                    inner: Box::new(union),
                    variables: shown.to_vec(),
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
            let project = shown.iter().map(|v| v.as_str().to_owned()).collect();
            requests.push((source, SubQuery { sparql, project }));
        }
        let mut quads = HashSet::new();
        for some in requests.chunks(options.workers.max(1)) {
            let ask = |(source, sub): &(usize, SubQuery)| {
                let (from, can) = (&self.sources[*source], &self.capabilities[*source]);
                let place = String::new();
                let source = [(*source, from, can)];
                let (rows, sub) = (f64::INFINITY, sub.clone());
                let scope = self.scope();
                // A blank node must have one name in all of it.
                ask_each(None, &source, None, &scope, sub, place, rows, false, true, options)
            };
            let answers: Vec<Answers> = some.iter().map(ask).collect();
            for answer in answers {
                for row in collect(answer)?.rows {
                    let mut cells = row.into_iter();
                    if let [Some(s), Some(p), Some(o)] = [(); 3].map(|()| cells.next().flatten()) {
                        quads.insert(([s, p, o], cells.next().flatten()));
                    }
                }
            }
        }
        let quads: Vec<Quad> = quads.into_iter().collect();
        let mut answers = BTreeSet::new();
        let terms = quads.iter().flat_map(|(triple, graph)| triple.iter().chain(graph));
        terms.for_each(|t| blanks::note(t, &mut answers));
        let name = "urn:sparq:federation:blank-nodes";
        let descriptor = SourceDescriptor::builder(SourceId::new(name));
        self.descriptors.push(descriptor.total_triples(quads.len() as u64).build());
        self.capabilities.push(Capability::local());
        self.sources.push(Arc::new(Local {
            id: LocalSource { id: name.into() },
            graph: graph_of(&quads, &HashSet::new(), None)?,
        }));
        self.own = Some(Own {
            answers,
            all,
            quads,
        });
        Ok(true)
    }

    /// About how many triples match the pattern.
    fn size(&self, place: &Place, pattern: &TriplePattern) -> f64 {
        let candidates = self.at(place, pattern);
        candidates.iter().map(|c| c.estimated_cardinality).sum()
    }
}

/// One solution of `g`, if it has any.
fn one(g: &G) -> G {
    G::Slice {
        inner: Box::new(all_of(g.clone())),
        start: 0,
        length: Some(1),
    }
}

/// `?s ?p ?o`
fn any_triple() -> G {
    let patterns = vec![algebra::step(Variable::new_unchecked("p").into())];
    G::Bgp { patterns }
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

/// The pattern and its graph with variables numbered in their order, so that equal patterns look
/// equal.
fn numbered(
    place: &Place,
    t: sparq_fedplan::TriplePattern,
) -> (Option<sparq_fedplan::Term>, sparq_fedplan::TriplePattern) {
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
    let place = place.as_ref().map(|name| number(name_term(name)));
    (place, sparq_fedplan::TriplePattern::new(s, p, o))
}

/// The pattern in its graph as SPARQL, with numbered variables.
fn clause(place: &Place, t: sparq_fedplan::TriplePattern) -> Option<String> {
    let (name, t) = numbered(place, t);
    let pattern = render_pattern_clause(&t).ok()?;
    match name {
        Some(name) => Some(format!("GRAPH {} {{ {pattern} }}", render_term(&name).ok()?)),
        None => Some(pattern),
    }
}

fn name_term(name: &NamedNodePattern) -> sparq_fedplan::Term {
    use sparq_fedplan::Term;
    match name {
        NamedNodePattern::NamedNode(n) => Term::Iri(n.as_str().into()),
        NamedNodePattern::Variable(v) => Term::Var(Var::new(format!("?{}", v.as_str()))),
    }
}

fn key(place: &Place, t: &sparq_fedplan::TriplePattern) -> String {
    format!("{:?}", numbered(place, t.clone()))
}

/// Whether the triple matches the pattern in this graph.
fn fits(place: &Place, pattern: &sparq_fedplan::TriplePattern, (triple, graph): &Quad) -> bool {
    use sparq_fedplan::Term as T;
    let name = place.as_ref().map(name_term);
    let terms = [&pattern.subject, &pattern.predicate, &pattern.object];
    let mut terms = terms.into_iter().chain(&name).zip(triple.iter().chain(graph));
    let mut values: HashMap<&Var, &Term> = HashMap::new();
    name.is_some() == graph.is_some()
        && terms.all(|(t, value)| match (t, value) {
            (T::Iri(iri), Term::NamedNode(n)) => n.as_str() == iri,
            (T::Literal(l), Term::Literal(value)) => value.to_string() == *l,
            (T::Var(v), value) => *values.entry(v).or_insert(value) == value,
            _ => false,
        })
}

/// The triples with a blank node that match the pattern in this graph, as `?s ?p ?o`, with their
/// graph as `?g`. With `terms`, also those with a triple term.
fn blank_triples(
    place: &Place,
    t: &TriplePattern,
    [s, p, o, g]: &[Variable; 4],
    terms: bool,
) -> Option<G> {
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
    let (graph, any) = match place {
        None => (None, false),
        Some(NamedNodePattern::NamedNode(n)) => (Some(E::from(n.clone())), false),
        Some(NamedNodePattern::Variable(_)) => (None, true),
    };
    let tests = [
        (subject.is_none(), s, Function::IsBlank),
        (object.is_none(), o, Function::IsBlank),
        (any, g, Function::IsBlank),
        (terms && object.is_none(), o, Function::IsTriple),
    ];
    let tests = tests.into_iter().filter(|(open, ..)| *open);
    let tests = tests.map(|(_, v, test)| E::FunctionCall(test, vec![v.clone().into()]));
    let expr = tests.reduce(|a, b| E::Or(Box::new(a), Box::new(b)))?;
    let pattern = TriplePattern {
        subject: subject.as_ref().map_or_else(|| s.clone().into(), |_| t.subject.clone()),
        predicate: predicate.as_ref().map_or_else(|| p.clone().into(), |_| t.predicate.clone()),
        object: object.as_ref().map_or_else(|| o.clone().into(), |_| t.object.clone()),
    };
    let mut inner = Box::new(G::Bgp {
        patterns: vec![pattern],
    });
    if let Some(name) = place {
        let name = if any { g.clone().into() } else { name.clone() };
        inner = Box::new(G::Graph { name, inner });
    }
    let matches = G::Filter { expr, inner };
    let given = [(subject, s), (predicate, p), (object, o), (graph, g)].into_iter();
    let given = given.filter_map(|(value, v)| Some((value?, v)));
    Some(given.fold(matches, |inner, (expression, v)| G::Extend {
        inner: Box::new(inner),
        variable: v.clone(),
        expression,
    }))
}

/// The triples as a dataset with at least these named graphs. The default graph has the triples
/// of the graph `active`.
fn graph_of<'a>(
    quads: impl IntoIterator<Item = &'a Quad>,
    named: &'a HashSet<Term>,
    active: Option<&NamedNode>,
) -> Result<Graph, QueryError> {
    let mut graphs: HashMap<Option<&Term>, Vec<&[Term; 3]>> = HashMap::new();
    graphs.extend(named.iter().map(|name| (Some(name), vec![])));
    for (triple, graph) in quads {
        graphs.entry(graph.as_ref()).or_default().push(triple);
    }
    let build = |triples: Option<&Vec<&[Term; 3]>>| {
        let mut dict = Dict::new();
        let triples = triples.into_iter().flatten();
        let ids = triples.map(|t| [&t[0], &t[1], &t[2]].map(|term| dict.intern(term))).collect();
        Graph::from_parts(dict, ids)
    };
    let active = active.map(|n| Term::from(n.clone()));
    let mut dataset = build(graphs.get(&active.as_ref()));
    for (name, triples) in &graphs {
        if let Some(name) = name {
            let graph = build(Some(triples));
            dataset.add_named((*name).clone(), graph).map_err(QueryError::Engine)?;
        }
    }
    Ok(dataset)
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

    /// The columns without blank nodes.
    fn named(&self) -> Option<Keys> {
        let named = |i: &usize| {
            let mut cells = self.rows.rows.iter().filter_map(|row| row[*i].as_ref());
            !cells.any(has_blank)
        };
        let columns: Vec<usize> = (0..self.rows.vars.len()).filter(named).collect();
        Keys::take(&self.rows, self.nodes.clone(), &columns)
    }

    /// The same for a part in another graph, where these values need not be nodes.
    fn elsewhere(&self) -> Keys {
        Keys {
            rows: self.rows.clone(),
            nodes: Vars::new(),
        }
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

/// Does the work of a [`Run`], or only takes note of it.
trait Work: Sized {
    /// Whether there is no data, so that a request which only some values need counts too.
    const NOTES: bool = false;

    /// Ask each of these sources for the solutions of `query` that agree with `keys`.
    fn ask(run: &mut Run<'_, Self>, ask: Ask<'_>) -> Result<Relation, QueryError>;

    /// Join the patterns of `select`, with one request or more for each source. If the query
    /// needs only some of the solutions, `enough` says how many. Of the variables, `shown` are
    /// needed.
    fn stream(
        run: &mut Run<'_, Self>,
        select: &Select,
        selection: Vec<PatternSources>,
        keys: Option<&Keys>,
        enough: Option<u64>,
        shown: &[Variable],
    ) -> Result<Relation, QueryError>;

    /// Evaluate a pattern over tables.
    fn evaluate(run: &mut Run<'_, Self>, tree: G) -> Result<Relation, QueryError>;

    /// The table `id` has these solutions.
    fn tabled(&mut self, _id: usize, _rows: &Relation) {}

    /// The table `id` is gone, but not these solutions of it.
    fn untabled(&mut self, _id: usize, _rows: &Relation) {}

    /// The steps since `_start` read the triples for an EXISTS.
    fn looked_up(&mut self, _start: usize) {}

    /// These solutions were put together here from those since the step `_start`.
    fn made(&mut self, _start: usize, _how: &dyn Fn() -> String, rows: Relation) -> Relation {
        rows
    }

    /// The number of steps so far.
    fn steps(&self) -> usize {
        0
    }
}

/// What [`Work::ask`] asks for.
struct Ask<'a> {
    sources: &'a [usize],
    query: SubQuery,
    /// The solutions that the answer must agree with. In the query, `place` stands for them.
    keys: Option<&'a Keys>,
    place: String,
    /// The pattern that the query is made of.
    g: &'a G,
    /// About how many solutions there are.
    size: f64,
    /// Whether two sources never have the same solution.
    apart: bool,
}

/// Asks the sources, and leaves the rest to the engine.
struct Live;

impl Work for Live {
    fn ask(run: &mut Run<'_, Self>, ask: Ask<'_>) -> Result<Relation, QueryError> {
        let all = &run.sources;
        let sources = ask.sources.iter().map(|&i| (i, &all.sources[i], &all.capabilities[i]));
        let answers = ask_each(
            ask.keys.map(|k| k.rows.clone()),
            &sources.collect::<Vec<_>>(),
            all.own.as_ref().map(|_| all.members()),
            &all.scope(),
            ask.query,
            ask.place,
            ask.size,
            ask.apart,
            false,
            run.options,
        );
        collect(answers)
    }

    fn stream(
        run: &mut Run<'_, Self>,
        select: &Select,
        selection: Vec<PatternSources>,
        keys: Option<&Keys>,
        enough: Option<u64>,
        shown: &[Variable],
    ) -> Result<Relation, QueryError> {
        let all = &run.sources;
        let answers = select.stream_from(
            keys.map(|k| k.rows.clone()),
            all.own.as_ref().map(|_| all.members()),
            &selection,
            &all.descriptors,
            &all.capabilities,
            &all.sources,
            run.options,
        );
        let mut answers = answers.map_err(QueryError::Unsupported)?;
        let solutions = match enough {
            Some(n) => first(&mut answers, n as usize, select)?,
            None => collect(answers)?,
        };
        Ok(project(solutions, shown))
    }

    fn evaluate(run: &mut Run<'_, Self>, tree: G) -> Result<Relation, QueryError> {
        let mut used = Vec::new();
        walk(&tree, &mut |g| used.extend(table_id(g)));
        let blanks = Blanks {
            tables: used
                .iter()
                .filter_map(|id| Some((*id, &run.tables.get(id)?.origins)))
                .collect(),
            patterns: &run.looked_up,
        };
        blanks.check(&tree, &Origins::new()).map_err(|Conflict| QueryError::BlankNode)?;
        let graph = graph_of(&run.facts, &run.named, run.graph.as_ref())?;
        let pattern = match tree {
            G::Project { .. } | G::Slice { .. } | G::Distinct { .. } | G::Reduced { .. } => tree,
            tree => all_of(tree),
        };
        let query = PreparedQuery::from(Query::Select {
            dataset: None,
            pattern,
            base_iri: run.query.base_iri().cloned(),
        });
        let services = run.services();
        let answer = with_local_services(&services, || {
            sparq_engine::query_prepared(&graph, &query)
        })
        .map_err(QueryError::Engine)?;
        run.tables.retain(|id, _| !used.contains(id));
        Ok(Relation {
            vars: answer.vars.into_iter().map(Variable::into_string).collect(),
            rows: answer.rows,
        })
    }
}

/// One evaluation of a query.
struct Run<'a, W> {
    sources: &'a Sources,
    options: &'a StreamOptions,
    query: &'a Query,
    tables: HashMap<usize, Table>,
    made: usize,
    /// The graph that is evaluated at the moment, if it is not the default graph.
    graph: Option<NamedNode>,
    /// The triples that the patterns in EXISTS can match.
    facts: HashSet<Quad>,
    /// Graphs that exist, for an EXISTS that depends on that.
    named: HashSet<Term>,
    /// Where the blank nodes of those patterns come from.
    looked_up: HashMap<G, Origins>,
    /// How many times the part that is evaluated at the moment is divided by its blank nodes.
    divided: usize,
    work: W,
}

impl Run<'_, Live> {
    fn answer(&mut self) -> Result<Answer, QueryError> {
        Ok(match self.query {
            Query::Select { pattern, .. } => Answer::Solutions(self.solve(pattern, None)?),
            Query::Ask { pattern, .. } => {
                Answer::Boolean(!self.solve(&one(pattern), None)?.rows.is_empty())
            }
            Query::Construct {
                template, pattern, ..
            } => {
                let solutions = self.solve(pattern, None)?;
                let patterns = template.clone();
                // In a graph, two names for one node are two nodes.
                blanks::one_graph(&origins(&solutions), &scope(&G::Bgp { patterns }))
                    .map_err(|Conflict| QueryError::BlankNode)?;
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
            Query::Describe { pattern, .. } => Answer::Graph(self.describe(pattern)?),
        })
    }
}

impl<'a, W: Work> Run<'a, W> {
    fn new(sources: &'a Sources, options: &'a StreamOptions, query: &'a Query, work: W) -> Self {
        Run {
            sources,
            options,
            query,
            tables: HashMap::new(),
            made: 0,
            graph: None,
            facts: HashSet::new(),
            named: HashSet::new(),
            looked_up: HashMap::new(),
            divided: 0,
            work,
        }
    }

    /// All triples about the resources in the solutions, and about the blank nodes that these
    /// triples lead to.
    fn describe(&mut self, pattern: &G) -> Result<Vec<Triple>, QueryError> {
        let mut want = Want::all(pattern);
        want.set = true;
        let found = self.solve_for(&want, pattern, None)?;
        let t = algebra::step(Variable::new_unchecked("p").into());
        let about = all_of(any_triple());
        let mut resources: HashSet<Term> = HashSet::new();
        let mut triples: HashSet<[Term; 3]> = HashSet::new();
        let mut next: Vec<Term> = found.rows.into_iter().flatten().flatten().collect();
        loop {
            next.retain(|term| {
                matches!(term, Term::NamedNode(_) | Term::BlankNode(_))
                    && resources.insert(term.clone())
            });
            if next.is_empty() {
                break;
            }
            if !next.iter().all(|term| self.sources.stable(term)) {
                return Err(QueryError::BlankNode);
            }
            let keys = Keys {
                rows: Relation {
                    vars: vec!["s".into()],
                    rows: next.drain(..).map(|term| vec![Some(term)]).collect(),
                },
                nodes: Vars::new(),
            };
            let found = self.solve(&about, Some(&keys))?;
            for row in &found.rows {
                let Some(triple) = instance(&t, &found.vars, row) else {
                    continue;
                };
                if resources.contains(&triple[0]) {
                    next.extend(Some(&triple[2]).filter(|o| o.is_blank_node()).cloned());
                    triples.insert(triple);
                }
            }
        }
        let mut nodes = BTreeSet::new();
        triples.iter().flatten().for_each(|term| blanks::note(term, &mut nodes));
        let everything = Variable::new_unchecked("o");
        blanks::one_graph(&HashMap::from([(everything.clone(), nodes)]), &[everything])
            .map_err(|Conflict| QueryError::BlankNode)?;
        let triple = |[s, p, o]: [Term; 3]| match (s, p) {
            (Term::NamedNode(s), Term::NamedNode(p)) => Some(Triple::new(s, p, o)),
            (Term::BlankNode(s), Term::NamedNode(p)) => Some(Triple::new(s, p, o)),
            _ => None,
        };
        Ok(triples.into_iter().filter_map(triple).collect())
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
            return self.ask(&[source], &part, self.size(g), keys).map(Some);
        }
        let Some(mut select) = as_select(&part) else {
            return Ok(None);
        };
        let graph = select.scope.graph.take();
        select.scope.graph = graph.or_else(|| self.place());
        select.scope.from = self.sources.from();
        select.scope.terms = self.sources.terms.clone();
        let Scope { nested, kept, .. } = self.sources.scope();
        (select.scope.nested, select.scope.kept) = (nested, kept);
        let keys = keys.filter(|_| !limited);
        match self.stream(&part, &select, keys) {
            Err(QueryError::BlankNode) => {
                let met = select.scope.joined.lock().unwrap_or_else(PoisonError::into_inner);
                let vars: Vec<_> = met.iter().map(Variable::new_unchecked).collect();
                drop(met);
                let solutions = self.apart(&part, &vars, keys)?;
                solutions.ok_or(QueryError::BlankNode).map(Some)
            }
            solutions => solutions.map(Some),
        }
    }

    /// The source that has every triple for `g` and can evaluate all of it.
    fn single_source(&self, g: &G) -> Option<usize> {
        if !anchored(g, &Vars::new()) {
            return None;
        }
        if self.graph.is_some() && needs(g).is_none() {
            return None;
        }
        let mut sources = BTreeSet::new();
        quads(g, &self.place(), &mut |place, t| {
            sources.extend(self.sources.at(place, t).iter().map(|c| c.source));
        });
        let mut sources = sources.into_iter();
        let (Some(source), None) = (sources.next(), sources.next()) else {
            return None;
        };
        self.able(source, g).then_some(source)
    }

    /// Whether the source evaluates everything that is in `g`.
    fn able(&self, source: usize, g: &G) -> bool {
        let (mut path, mut aggregate, mut order, mut filter) = (false, false, false, false);
        let mut values = false;
        walk(g, &mut |g| {
            path |= matches!(g, G::Path { .. });
            aggregate |= matches!(g, G::Group { .. });
            order |= matches!(g, G::OrderBy { .. } | G::Slice { .. });
            filter |= !expressions(g).is_empty();
            values |= matches!(g, G::Values { .. });
        });
        let can = &self.sources.capabilities[source];
        !matches!(can.interface, Interface::BrTpf | Interface::Tpf)
            && (can.property_paths || !path)
            && (can.aggregates || !aggregate)
            && (can.order_limit || !order)
            && (can.pushable_filters == FilterClass::Full || !filter)
            && (can.bind_join == BindJoin::Values || !values)
            && portable(g)
            && unescaped(&g.to_string())
    }

    /// The solutions of a SERVICE. Only a member of the federation is asked, so a query can't
    /// send requests to other places.
    fn service(
        &mut self,
        want: &Want,
        name: &NamedNodePattern,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        let source = service_index(name, self.sources.urls.iter().map(String::as_str))?;
        let interface = self.sources.capabilities[source].interface;
        if matches!(interface, Interface::BrTpf | Interface::Tpf) || !unescaped(&g.to_string()) {
            return Err(QueryError::Unsupported(format!("this SERVICE {name}")));
        }
        // For some endpoints, a value for the end of a path of length zero counts as a node.
        let keys = keys.filter(|_| anchored(g, &Vars::new()));
        let keys = keys.and_then(|k| k.on(&certain(g, false))?.named());
        let part = want.of(g);
        self.send(&[source], &part, None, None, f64::INFINITY, keys.as_ref(), false)
    }

    /// Ask each of `sources` for the solutions of `g`, of which there are about `size`. A
    /// solution that several sources give counts once.
    fn ask(
        &mut self,
        sources: &[usize],
        g: &G,
        size: f64,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        // The source in this process has nothing but the triples of these graphs.
        let own = sources.iter().any(|i| *i == self.sources.members());
        let dataset = self.sources.dataset.clone().filter(|_| !own);
        self.send(sources, g, self.place(), dataset, size, keys, false)
    }

    /// The same if no two sources can give the same solution, because each has a blank node.
    fn ask_apart(
        &mut self,
        sources: &[usize],
        g: &G,
        size: f64,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        let dataset = self.sources.dataset.clone();
        self.send(sources, g, self.place(), dataset, size, keys, true)
    }

    /// The same in this graph of this dataset.
    #[allow(clippy::too_many_arguments)]
    fn send(
        &mut self,
        sources: &[usize],
        g: &G,
        place: Place,
        dataset: Option<QueryDataset>,
        size: f64,
        keys: Option<&Keys>,
        apart: bool,
    ) -> Result<Relation, QueryError> {
        let vars = scope(g);
        let mut pattern = g.clone();
        // An empty table that marks the place of the keys.
        let mut block = String::new();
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
            block = table.to_string();
            pattern = algebra::restrict(g, &table, &keys.columns());
        }
        if let Some(name) = place {
            let inner = Box::new(pattern);
            pattern = G::Graph { name, inner };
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
            dataset,
            pattern,
            base_iri: self.query.base_iri().cloned(),
        };
        let sub = SubQuery {
            sparql: query.to_string(),
            project: vars.into_iter().map(Variable::into_string).collect(),
        };
        let ask = Ask {
            sources,
            query: sub,
            keys,
            place: block,
            g,
            size,
            apart,
        };
        W::ask(self, ask)
    }

    /// The solutions of `g` if it is one pattern with a triple term, with filters around it.
    fn term_pattern(
        &mut self,
        want: &Want,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<Option<Relation>, QueryError> {
        let Some((name, t, filter)) = one_term(g) else {
            return Ok(None);
        };
        let place = name.cloned().or_else(|| self.place());
        let candidates = self.sources.at(&place, t);
        let sources: Vec<usize> = candidates.iter().map(|c| c.source).collect();
        let caps = || sources.iter().map(|i| &self.sources.capabilities[*i]);
        if caps().any(|c| matches!(c.interface, Interface::BrTpf | Interface::Tpf)) {
            return Err(QueryError::Unsupported("a triple term, over a fragment server".into()));
        }
        if filter && !caps().all(|c| c.pushable_filters == FilterClass::Full) {
            return Ok(None);
        }
        if !unescaped(&g.to_string()) {
            if filter {
                return Ok(None);
            }
            return Err(QueryError::Unsupported("\\u in a triple term".into()));
        }
        // With all variables, a solution stands for one triple of the merged data.
        let part = if want.set || sources.len() == 1 { want.of(g) } else { g.clone() };
        if sources.is_empty() {
            return Ok(Some(Relation {
                vars: scope(&part).into_iter().map(Variable::into_string).collect(),
                rows: vec![],
            }));
        }
        let keys = keys.and_then(|k| k.on(&certain(g, false)));
        let size = candidates.iter().map(|c| c.estimated_cardinality).sum();
        self.ask(&sources, &part, size, keys.as_ref()).map(Some)
    }

    /// Ask every member for `pattern`. A solution that several give counts once.
    fn everywhere(&mut self, pattern: &G, keys: &Keys) -> Result<Relation, QueryError> {
        let sources = self.sources.having(&self.place());
        let fragments = |&i: &usize| {
            let interface = self.sources.capabilities[i].interface;
            matches!(interface, Interface::BrTpf | Interface::Tpf)
        };
        if sources.iter().any(fragments) {
            return Err(QueryError::Unsupported(
                "a path of length zero from given values, over a fragment server".into(),
            ));
        }
        self.ask(&sources, pattern, f64::INFINITY, Some(keys))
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
                candidates: self.sources.of(&select.scope.graph, t),
            })
            .collect();
        let caps = &self.sources.capabilities;
        let own = self.sources.own.as_ref().map(|_| self.sources.members());
        let requests = select.requests_beside(own, &selection, caps);
        let residual = select.residual(&requests.map_err(QueryError::Unsupported)?);
        let (modifiers, group) = modifiers(g);
        let ordered = modifiers.iter().any(|g| matches!(g, G::OrderBy { .. }));
        let enough = select.limit.filter(|_| !ordered && residual.is_none());
        // This leaves out the variables that stand for blank nodes of the query.
        let shown = scope(group);
        let solutions = W::stream(self, select, selection, keys, enough, &shown)?;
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
        if let Some(parts) = split_terms(g) {
            return self.replace(want, &parts, keys);
        }
        if let G::Filter { expr, inner } = g {
            let parts = split_terms(inner);
            if let Some(g) = filter_inside(expr, parts.as_ref().unwrap_or(inner)) {
                return self.replace(want, &g, keys);
            }
            if let G::Filter { expr: next, inner } = &**inner {
                let mut both = conjuncts(expr);
                both.extend(conjuncts(next));
                return self.replace_inside(want, &filter((**inner).clone(), both), keys);
            }
        }
        if let Some(solutions) = self.term_pattern(want, g, keys)? {
            return Ok(self.table(solutions));
        }
        Ok(match g {
            G::Values { .. } => g.clone(),
            G::Bgp { patterns } if patterns.is_empty() => g.clone(),
            G::Bgp { .. } => return Err(QueryError::Unsupported(g.to_string())),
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
                let whole = want;
                let mut want = want.and(expression.iter().flat_map(mentions));
                want.set &= expression.iter().all(algebra::repeatable);
                let solutions = self.solve_for(&want.and(scope(right)), left, keys)?;
                if solutions.rows.is_empty() {
                    return Ok(self.table(solutions));
                }
                let met = self.joined_blanks(&solutions, right);
                if let Some(solutions) = self.apart(&whole.of(g), &met, keys)? {
                    return Ok(self.table(solutions));
                }
                let found = Keys::of(self.sources, &solutions, certain(left, true));
                let (right, expression) = sink_right(left, right, expression.as_ref());
                let right = self.replace(&want.and(scope(left)), &right, found.as_ref())?;
                let lookups: Vec<&G> = expression.iter().flat_map(exists).collect();
                self.look_up_all(&lookups, found.as_ref())?;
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
                let met = self.joined_blanks(&solutions, right);
                if let Some(solutions) = self.apart(&want.of(g), &met, keys)? {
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
                let whole = want;
                let want = want.inside(g);
                let lookups: Vec<&G> = expressions(g).into_iter().flat_map(exists).collect();
                let inner = if lookups.is_empty() {
                    self.replace(&want, inner, keys)?
                } else {
                    // The other conditions leave fewer solutions to look up.
                    let mut first = (**inner).clone();
                    if let G::Filter { expr, .. } = g {
                        let tests = conjuncts(expr).into_iter().filter(movable);
                        first = filter(first, tests.collect());
                    }
                    let solutions = self.solve_for(&want, &first, keys)?;
                    if matches!(g, G::Filter { .. }) {
                        let met = lookups.iter().flat_map(|g| self.joined_blanks(&solutions, g));
                        let met: Vec<Variable> = met.collect();
                        if let Some(solutions) = self.apart(&whole.of(g), &met, keys)? {
                            return Ok(self.table(solutions));
                        }
                    }
                    let found = Keys::of(self.sources, &solutions, certain(inner, true));
                    if !solutions.rows.is_empty() {
                        self.look_up_all(&lookups, found.as_ref())?;
                    }
                    self.table(solutions)
                };
                with_inner(g, inner)
            }
            G::Lateral { .. } => return Err(QueryError::Unsupported("LATERAL".into())),
            G::Graph { name, inner } => {
                let solutions = match name {
                    NamedNodePattern::NamedNode(name) => {
                        self.within(name, |run| run.in_graph(want, inner, keys))?
                    }
                    NamedNodePattern::Variable(name) => {
                        self.in_each_graph(want, name, inner, keys)?
                    }
                };
                self.table(solutions)
            }
            G::Service {
                name,
                inner,
                silent,
            } => {
                let solutions = match self.service(want, name, inner, keys) {
                    // One solution without any variable.
                    Err(QueryError::Source(_)) if *silent => Relation {
                        vars: vec![],
                        rows: vec![vec![]],
                    },
                    solutions => solutions?,
                };
                self.table(solutions)
            }
        })
    }

    /// Join the parts one after the other, the smallest first. Each asks only for what agrees
    /// with the solutions so far.
    fn join(&mut self, want: &Want, g: &G, keys: Option<&Keys>) -> Result<Relation, QueryError> {
        let (whole, given) = (want, keys);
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
            if let Some(solutions) = &solutions {
                let met = parts.iter().flat_map(|part| self.joined_blanks(solutions, part));
                let met: Vec<Variable> = met.collect();
                if let Some(solutions) = self.apart(&whole.of(g), &met, given)? {
                    return Ok(solutions);
                }
            }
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

    /// The graph that is evaluated at the moment.
    fn place(&self) -> Place {
        self.graph.clone().map(NamedNodePattern::from)
    }

    /// Call `f` with the graph `name` in place of the present one.
    fn within<T>(&mut self, name: &NamedNode, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.graph.replace(name.clone());
        let result = f(self);
        self.graph = before;
        result
    }

    /// The solutions of `g` in the present graph, which is a named one.
    fn in_graph(
        &mut self,
        want: &Want,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        if needs(g).is_none() && !self.exists()? {
            // Without the graph there is no solution, also of an aggregate.
            return Ok(Relation {
                vars: scope(g).into_iter().map(Variable::into_string).collect(),
                rows: vec![],
            });
        }
        self.solve_for(want, g, keys.map(Keys::elsewhere).as_ref())
    }

    /// Whether the present graph exists: it has a triple, or the query names it in its dataset.
    fn exists(&mut self) -> Result<bool, QueryError> {
        if let (Some(dataset), Some(graph)) = (&self.sources.dataset, &self.graph) {
            return Ok(dataset.named.iter().flatten().any(|name| name == graph));
        }
        Ok(!self.solve(&one(&any_triple()), None)?.rows.is_empty())
    }

    /// The solutions of `GRAPH ?name { g }`, one graph after the other.
    fn in_each_graph(
        &mut self,
        want: &Want,
        name: &Variable,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<Relation, QueryError> {
        let mut vars = scope(g);
        if !vars.contains(name) {
            vars.push(name.clone());
        }
        let vars: Vec<String> = vars.into_iter().map(Variable::into_string).collect();
        let (start, mut rows) = (self.work.steps(), Vec::new());
        for graph in self.graphs(name, g, keys)? {
            let (want, keys) = (want.and([name.clone()]), keys.map(Keys::elsewhere));
            let found = self.within(&graph, |run| run.solve_for(&want, g, keys.as_ref()))?;
            let columns = vars.iter().map(|v| found.vars.iter().position(|w| w == v));
            let columns: Vec<Option<usize>> = columns.collect();
            let at = vars.iter().position(|v| v == name.as_str());
            for row in found.rows {
                let mut row: Vec<_> = columns.iter().map(|i| row[(*i)?].clone()).collect();
                let cell = &mut row[at.unwrap_or_default()];
                // The pattern can bind the variable as well.
                if cell.as_ref().is_none_or(|t| *t == Term::from(graph.clone())) {
                    *cell = Some(graph.clone().into());
                    rows.push(row);
                }
            }
        }
        let how = || format!("The solutions of each graph {name}");
        Ok(self.work.made(start, &how, Relation { vars, rows }))
    }

    /// The names of the graphs that exist and in which `g` can have solutions.
    fn graphs(
        &mut self,
        name: &Variable,
        g: &G,
        keys: Option<&Keys>,
    ) -> Result<BTreeSet<NamedNode>, QueryError> {
        let needed = needs(g);
        if let (None, Some(dataset)) = (&needed, &self.sources.dataset) {
            return Ok(dataset.named.iter().flatten().cloned().collect());
        }
        let mut free = "graph".to_owned();
        while uses(g, &free) {
            free.push('_');
        }
        let free = Variable::new_unchecked(free);
        let parts = needed.unwrap_or_else(|| vec![any_triple()]).into_iter().map(|inner| G::Graph {
            name: free.clone().into(),
            inner: Box::new(inner),
        });
        let union = parts.reduce(|left, right| G::Union {
            left: Box::new(left),
            right: Box::new(right),
        });
        let names = G::Distinct {
            inner: Box::new(G::Project {
                inner: Box::new(union.unwrap_or_default()),
                variables: vec![free.clone()],
            }),
        };
        let mut keys = keys.and_then(|k| k.on([name]));
        if let Some(keys) = &mut keys {
            keys.rows.vars = vec![free.into_string()];
        }
        let found = self.solve(&names, keys.as_ref())?;
        let found = found.rows.into_iter().flatten().flatten();
        found
            .map(|t| match t {
                Term::NamedNode(n) => Ok(n),
                // No request can name such a graph.
                _ => Err(QueryError::BlankNode),
            })
            .collect()
    }

    /// About how many solutions `g` has.
    fn size(&self, g: &G) -> f64 {
        self.size_in(&self.place(), g)
    }

    fn size_in(&self, place: &Place, g: &G) -> f64 {
        let size = |g: &G| self.size_in(place, g);
        match g {
            G::Bgp { patterns } => {
                let sizes = patterns.iter().map(|t| self.sources.size(place, t));
                sizes.reduce(f64::min).unwrap_or(1.0)
            }
            G::Path { path, .. } => {
                let steps = predicates(path).into_iter().map(algebra::step);
                steps.map(|t| self.sources.size(place, &t)).sum()
            }
            G::Graph { name, inner } => self.size_in(&Some(name.clone()), inner),
            G::Values { bindings, .. } => bindings.len() as f64,
            G::Join { left, right } | G::Lateral { left, right } => {
                size(left).min(size(right))
            }
            G::Union { left, right } => size(left) + size(right),
            G::LeftJoin { left, .. } | G::Minus { left, .. } => size(left),
            G::Slice { inner, length, .. } => {
                let limit = length.map_or(f64::INFINITY, |n| n as f64);
                size(inner).min(limit)
            }
            G::Group {
                inner, variables, ..
            } if !variables.is_empty() => size(inner),
            G::Group { .. } => 1.0,
            G::Filter { inner, .. }
            | G::Extend { inner, .. }
            | G::OrderBy { inner, .. }
            | G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Service { inner, .. } => size(inner),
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
            G::Bgp { patterns } => {
                let patterns: Vec<TriplePattern> = patterns.iter().map(without_blanks).collect();
                let bgp = G::Bgp {
                    patterns: patterns.clone(),
                };
                let solutions = self.solve(&bgp, keys)?;
                let graph = self.graph.clone().map(Term::from);
                for row in &solutions.rows {
                    let found = patterns.iter().map(|t| instance(t, &solutions.vars, row));
                    self.facts.extend(found.flatten().map(|t| (t, graph.clone())));
                }
                self.looked_up_from(g, origins(&solutions));
            }
            G::Graph { name, inner } => {
                let (graphs, exist) = match name {
                    NamedNodePattern::Variable(name) => (self.graphs(name, inner, keys)?, true),
                    NamedNodePattern::NamedNode(name) => {
                        let exists = needs(inner).is_none() && self.within(name, Run::exists)?;
                        if needs(inner).is_none() && !exists {
                            return Ok(());
                        }
                        (BTreeSet::from([name.clone()]), exists)
                    }
                };
                let keys = keys.map(Keys::elsewhere);
                for graph in graphs {
                    // Another part of the pattern can ask for the graph itself.
                    if exist {
                        self.named.insert(graph.clone().into());
                    }
                    let nodes = Vars::new();
                    self.within(&graph, |run| run.look_up(inner, keys.as_ref(), &nodes))?;
                }
                return Ok(());
            }
            G::Path { .. } => {
                let mut nodes = BTreeSet::new();
                for triple in self.path_facts(g, keys, bound)? {
                    blanks::note(&triple[0], &mut nodes);
                    blanks::note(&triple[2], &mut nodes);
                    self.facts.insert((triple, self.graph.clone().map(Term::from)));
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
            G::Lateral { .. } | G::Service { .. } => {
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

    /// The same for each of `lookups`, which are all patterns of EXISTS in one place.
    fn look_up_all(&mut self, lookups: &[&G], keys: Option<&Keys>) -> Result<(), QueryError> {
        let start = self.work.steps();
        for inner in lookups {
            self.look_up(inner, keys, &Vars::new())?;
        }
        self.work.looked_up(start);
        Ok(())
    }

    fn looked_up_from(&mut self, g: &G, origins: Origins) {
        blanks::merge(self.looked_up.entry(g.clone()).or_default(), origins);
    }

    /// Keep `rows` and return the pattern that reads them.
    fn table(&mut self, rows: Relation) -> G {
        let id = self.made;
        self.made += 1;
        self.work.tabled(id, &rows);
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
        if let Some((id, table)) = table_id(&tree).and_then(|id| self.tables.remove_entry(&id)) {
            self.work.untabled(id, &table.rows);
            return Ok(Arc::try_unwrap(table.rows).unwrap_or_else(|rows| (*rows).clone()));
        }
        W::evaluate(self, tree)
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
        G::Bgp { .. } | G::Join { .. } | G::Filter { .. } | G::Graph { .. } => {
            all_of(rest.clone())
        }
        _ => return None,
    };
    if end.is_some() {
        rest = G::Slice {
            inner: Box::new(rest),
            start: 0,
            length: end,
        };
    }
    let (rest, graph) = lift(rest);
    let mut select = Select::from_algebra(rest).ok()?;
    select.distinct = distinct;
    select.scope.graph = graph;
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
    let term = |t: &TermPattern| {
        with_parts(t, &|t| match t {
            TermPattern::BlankNode(b) => Some(hidden(b).into()),
            _ => None,
        })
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
        TermPattern::BlankNode(_) => None,
        TermPattern::Triple(t) => {
            let [subject, predicate, object] = instance(t, vars, row)?;
            Some(Term::from(Triple {
                subject: subject.try_into().ok()?,
                predicate: predicate.try_into().ok()?,
                object,
            }))
        }
    };
    let predicate = match &t.predicate {
        NamedNodePattern::NamedNode(n) => Some(n.clone().into()),
        NamedNodePattern::Variable(v) => value(v),
    };
    Some([term(&t.subject)?, predicate?, term(&t.object)?])
}

#[cfg(test)]
mod tests {
    use super::algebra::tests::{pattern, vars};
    use super::*;

    fn iri(name: &str) -> Term {
        NamedNode::new_unchecked(format!("urn:{name}")).into()
    }

    fn triple(text: &str) -> TriplePattern {
        match pattern(text) {
            G::Bgp { patterns } if patterns.len() == 1 => patterns[0].clone(),
            g => panic!("{g}"),
        }
    }

    #[test]
    fn why_a_query_is_refused() {
        for (text, update) in [
            ("", false),
            (" ", false),
            ("SELEC * {}", false),
            ("INSERT DATA { <urn:a> <urn:b> <urn:c> }", true),
        ] {
            let found = matches!(parse(text), Err(QueryError::Unsupported(_)));
            assert!(parse(text).is_err() && found == update, "{text}");
        }
    }

    /// Patterns that differ only in the names of their variables have the same key.
    #[test]
    fn variables_have_numbers() {
        for (text, name, expected) in [
            ("?x :p ?y", None, "?v0 <urn:p> ?v1"),
            ("?x :p ?x", None, "?v0 <urn:p> ?v0"),
            ("?x ?y ?x", None, "?v0 ?v1 ?v0"),
            ("?x :p ?y", Some("y"), "GRAPH ?v1 { ?v0 <urn:p> ?v1 }"),
            ("?x :p ?y", Some("g"), "GRAPH ?v2 { ?v0 <urn:p> ?v1 }"),
        ] {
            let place = name.map(|name| Variable::new_unchecked(name).into());
            let found = clause(&place, plan_terms(&triple(text)));
            assert_eq!(found.as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn triples_that_match_a_pattern() {
        let [a, b, p, g] = ["a", "b", "p", "g"].map(iri);
        let one = Term::from(Literal::from("1"));
        let default = |o: &Term| ([a.clone(), p.clone(), o.clone()], None);
        let named = |o: &Term| ([a.clone(), p.clone(), o.clone()], Some(g.clone()));
        for (text, name, quad, expected) in [
            ("?s :p ?o", None, default(&b), true),
            (":a :p :b", None, default(&b), true),
            (":b :p :b", None, default(&b), false),
            ("?s :q ?o", None, default(&b), false),
            ("?s :p '1'", None, default(&one), true),
            ("?s :p '2'", None, default(&one), false),
            ("?s :p :b", None, default(&one), false),
            ("?s :p ?s", None, default(&b), false),
            ("?s :p ?s", None, default(&a), true),
            ("?s :p ?o", None, named(&b), false),
            ("?s :p ?o", Some("?g"), default(&b), false),
            ("?s :p ?o", Some("?g"), named(&b), true),
            ("?s :p ?g", Some("?g"), named(&b), false),
            ("?s :p ?g", Some("?g"), named(&g), true),
            ("?s :p ?o", Some("urn:g"), named(&b), true),
            ("?s :p ?o", Some("urn:h"), named(&b), false),
        ] {
            let place = name.map(|name| match name.strip_prefix('?') {
                Some(v) => Variable::new_unchecked(v).into(),
                None => NamedNode::new_unchecked(name).into(),
            });
            let found = fits(&place, &plan_terms(&triple(text)), &quad);
            assert_eq!(found, expected, "{text} in {name:?}: {quad:?}");
        }
    }

    #[test]
    fn escapes_that_change_a_query() {
        assert!(unescaped("SELECT * { ?s ?p \"a\\nb\" }"));
        assert!(!unescaped("SELECT * { ?s ?p \"\\\\u0041\" }"));
        assert!(!unescaped("SELECT * { ?s ?p \"\\\\U00000041\" }"));
    }

    #[test]
    fn keys_for_a_part() {
        let blank = Term::from(BlankNode::new_unchecked("a0s0_b"));
        let table = Relation {
            vars: ["a", "b", "c"].map(String::from).to_vec(),
            rows: vec![
                vec![Some(iri("a")), Some(blank), Some(iri("c"))],
                vec![Some(iri("a")), Some(iri("b")), Some(iri("c"))],
            ],
        };
        let keys = Keys::take(&table, vars("a b x"), &[0, 1]).unwrap();
        assert_eq!((keys.columns(), &keys.nodes), (vars("a b"), &vars("a b")));
        assert_eq!(keys.rows.rows.len(), 2);
        let named = keys.named().unwrap();
        assert_eq!((named.columns(), &named.nodes), (vars("a"), &vars("a")));
        assert_eq!(named.rows.rows, [[Some(iri("a"))]]);
        assert!(keys.on(&vars("c")).is_none());
        assert!(keys.on(&vars("b")).unwrap().named().is_none());
    }

    /// The source in this process, with three triples of `:p`, one of them a loop, and one of
    /// `:q`. All others are without triples.
    fn sources() -> Sources {
        let options = StreamOptions::default();
        let now = Literal::from("now");
        let (_, mut sources) = Federation::new(&[]).prepare("ASK {}", &now).unwrap();
        assert!(sources.fetch_blanks(true, &options).unwrap());
        let own = sources.own.as_mut().unwrap();
        own.answers = BTreeSet::from([(4, 0), (5, 1)]);
        own.quads = [("a", "p", "a"), ("a", "p", "b"), ("b", "p", "b"), ("a", "q", "b")]
            .map(|(s, p, o)| ([iri(s), iri(p), iri(o)], None))
            .to_vec();
        sources
    }

    #[test]
    fn names_that_every_answer_gives() {
        let sources = sources();
        for (term, expected) in [
            (iri("a"), true),
            (BlankNode::new_unchecked("a4s0_x").into(), true),
            (BlankNode::new_unchecked("a5s1_x").into(), true),
            (BlankNode::new_unchecked("a6s1_x").into(), false),
            (BlankNode::new_unchecked("x").into(), false),
        ] {
            assert_eq!(sources.stable(&term), expected, "{term}");
        }
    }

    #[test]
    fn sizes_of_patterns() {
        let sources = sources();
        let options = StreamOptions::default();
        let query = parse("ASK {}").unwrap();
        let run = Run::new(&sources, &options, &query, Live);
        for (text, expected) in [
            ("?s :p ?o", 3.0),
            ("?s :p :b", 2.0),
            ("?s :p ?o . ?o :q ?x", 1.0),
            ("?s (:p|:q)+ ?o", 4.0),
            ("{ ?s :p ?o } UNION { ?s :p :b }", 5.0),
            ("?s :p ?o OPTIONAL { ?s :q ?x }", 3.0),
            ("{ SELECT ?s { ?s :p ?o } LIMIT 2 }", 2.0),
            ("{ SELECT ?s (COUNT(*) AS ?n) { ?s :p ?o } GROUP BY ?s }", 3.0),
            ("{ SELECT (COUNT(*) AS ?n) { ?s :p ?o } }", 1.0),
            ("VALUES ?s { 1 2 }", 2.0),
        ] {
            assert_eq!(run.size(&pattern(text)), expected, "{text}");
        }
        assert!(sources.of(&None, &plan_terms(&triple("?s :r ?o"))).is_empty());
        let guess = |text: &str| sources.guess(&plan_terms(&triple(text)));
        assert_eq!(guess("?s :p ?o"), sources.fallback);
        assert_eq!(guess(":a :p ?o"), sources.fallback / 100.0);
        assert_eq!(guess(":a :p :b"), sources.fallback / 1000.0);
    }
}

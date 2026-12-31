//! Answers without the sources that fail, and a report on those.

use super::algebra::{certain, exists, reads, scope, Vars};
use super::{Answer, Federation, Member, QueryError};
use crate::discovery::Fetcher;
use crate::execute::Source;
use crate::source::Read;
use crate::{Capability, FedError, FederatedSource, Relation, SourceType, SubQuery};
use spargebra::algebra::{Expression as E, GraphPattern as G};
use spargebra::{Query, SparqlParser};
use sparq_core::percent;
use sparq_fedplan::SourceDescriptor;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// What [`Federation::query_partial`] found.
#[derive(Debug, Clone)]
pub struct PartialAnswer {
    /// The answer from the data that arrived. Each solution, triple or `true` in it also holds
    /// with the missing data. A variable that OPTIONAL left without a value can have one there.
    ///
    /// `None` if data is missing and could change more than that. This is so for aggregates,
    /// MINUS, NOT EXISTS, ORDER BY with LIMIT, expressions over a variable of an OPTIONAL, and
    /// an ASK that found nothing.
    pub answer: Option<Answer>,
    /// What came from each member, in their order.
    pub outcomes: Vec<Outcome>,
}

impl PartialAnswer {
    /// Whether no data is missing. The answer is then that of [`Federation::query`].
    pub fn is_complete(&self) -> bool {
        !self.outcomes.iter().any(Outcome::is_gap)
    }
}

/// What came from one source.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// All that it was asked for.
    Answered,
    /// Nothing from it was needed. Its statistics exclude it, the other sources left nothing to
    /// ask, or they gave enough solutions for a LIMIT.
    NotNeeded,
    /// This request failed. The source was asked for nothing after that.
    Failed(FedError),
    /// It did not answer in time.
    Late,
}

impl Outcome {
    fn is_gap(&self) -> bool {
        matches!(self, Outcome::Failed(_) | Outcome::Late)
    }
}

impl Federation<'_> {
    /// Like [`query`](Self::query), but a source that fails counts as empty from then on, and the
    /// result says so. If the federation is [`probing`](Self::probing), the probes go through
    /// [`Member::source`].
    ///
    /// No request starts after the `deadline`. Each can take half of the time that is left, so
    /// that a source that hangs leaves time for the others and for the requests that follow.
    /// Nothing waits for a request after that. It goes on in the background until its own timeout.
    ///
    /// ```no_run
    /// # fn f(federation: &sparq_fedclient::Federation<'_>) -> Result<(), sparq_fedclient::QueryError> {
    /// use sparq_fedclient::Outcome;
    /// let time = std::time::Duration::from_secs(5);
    /// let found = federation.query_partial("SELECT * { ?s ?p ?o }", Some(time))?;
    /// let missing = found.outcomes.iter().filter(|o| matches!(o, Outcome::Failed(_) | Outcome::Late));
    /// println!("{} sources are missing", missing.count());
    /// # Ok(())
    /// # }
    /// ```
    pub fn query_partial(
        &self,
        sparql: &str,
        deadline: Option<Duration>,
    ) -> Result<PartialAnswer, QueryError> {
        let until = deadline.and_then(|time| Instant::now().checked_add(time));
        let watch = |member: &Member| {
            Arc::new(Watched {
                source: Arc::clone(&member.source),
                until,
                outcome: Mutex::new(Outcome::NotNeeded),
            })
        };
        let watched = Watching(self.members.iter().map(watch).collect());
        let members: Vec<Member> = (self.members.iter().zip(&watched.0).enumerate())
            .map(|(i, (member, watched))| Member {
                url: i.to_string(),
                source: Arc::clone(watched) as Source,
                capability: member.capability.clone(),
                descriptor: member.descriptor.clone(),
            })
            .collect();
        let federation = Federation {
            members: &members,
            named: self.named,
            prober: self
                .prober
                .map(|(_, config)| (&watched as &dyn Fetcher, config)),
            options: self.options.clone(),
        };
        let answer = federation.query(sparql)?;
        let outcomes = watched.0.iter().map(|w| w.outcome().clone()).collect();
        let mut found = PartialAnswer {
            answer: None,
            outcomes,
        };
        if found.is_complete()
            || !matches!(answer, Answer::Boolean(false)) && more_data_only_adds(sparql)
        {
            found.answer = Some(answer);
        }
        Ok(found)
    }
}

/// A source whose failures are kept and look like empty answers.
struct Watched {
    source: Source,
    until: Option<Instant>,
    outcome: Mutex<Outcome>,
}

impl Watched {
    fn outcome(&self) -> MutexGuard<'_, Outcome> {
        self.outcome.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The result of `read`, unless this or an earlier request failed.
    fn attempt<T: Send + 'static>(
        &self,
        read: Box<dyn FnOnce() -> Result<T, FedError> + Send>,
    ) -> Option<T> {
        if self.outcome().is_gap() {
            return None;
        }
        let result = match self.until {
            None => Some(read()),
            Some(until) => before(until, read),
        };
        let mut outcome = self.outcome();
        let (now, answer) = match result {
            Some(Ok(answer)) => (Outcome::Answered, Some(answer)),
            Some(Err(e)) => (Outcome::Failed(e), None),
            None => (Outcome::Late, None),
        };
        if !outcome.is_gap() {
            *outcome = now;
        }
        answer
    }
}

/// The result of `read` if it comes before half of the time is over that is left.
fn before<T: Send + 'static>(
    until: Instant,
    read: impl FnOnce() -> Result<T, FedError> + Send + 'static,
) -> Option<Result<T, FedError>> {
    let time = until.checked_duration_since(Instant::now())? / 2;
    let (sender, result) = mpsc::channel();
    thread::spawn(move || sender.send(read()));
    match result.recv_timeout(time) {
        Ok(result) => Some(result),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => {
            Some(Err(FedError::Transport("the request panicked".into())))
        }
    }
}

impl FederatedSource for Watched {
    fn source_type(&self) -> SourceType<'_> {
        self.source.source_type()
    }

    fn discover(&self) -> Result<(Capability, Option<SourceDescriptor>), FedError> {
        self.source.discover()
    }

    fn execute(&self, sub: &SubQuery) -> Result<String, FedError> {
        self.source.execute(sub)
    }

    fn request(&self, read: Read) -> Result<Relation, FedError> {
        Ok(self.attempt(read).unwrap_or_default())
    }
}

/// The members by their number, which is also their address for probes.
struct Watching(Vec<Arc<Watched>>);

impl Fetcher for Watching {
    fn get(&self, url: &str, _accept: &str) -> Result<String, String> {
        let probe = url.split_once("?query=").and_then(|(member, query)| {
            let member = self.0.get(member.parse::<usize>().ok()?)?;
            Some((member, SubQuery::new(percent::decode(query, false))))
        });
        let (member, sub) = probe.ok_or("no such member")?;
        if !matches!(member.source_type(), SourceType::Endpoint(_)) {
            return Err("only endpoints answer probes".into());
        }
        let source = Arc::clone(&member.source);
        let answer = member.attempt(Box::new(move || source.execute(&sub)));
        answer.ok_or_else(|| "failed".into())
    }
}

/// Whether each solution, triple or `true` that a query gives also holds with more data, apart
/// from variables that OPTIONAL leaves without a value and that could then have one. `false` if
/// this is unknown or the query is invalid.
pub fn more_data_only_adds(sparql: &str) -> bool {
    match SparqlParser::new().parse_query(sparql) {
        Ok(
            Query::Select { pattern, .. }
            | Query::Construct { pattern, .. }
            | Query::Ask { pattern, .. }
            | Query::Describe { pattern, .. },
        ) => open(&pattern).is_some(),
        Err(_) => false,
    }
}

/// The variables that can be without a value in a solution of `g` only because data is
/// missing. `None` if missing data can also give a solution that is wrong.
fn open(g: &G) -> Option<Vars> {
    let vars = |g: &G| scope(g).into_iter().collect::<Vars>();
    Some(match g {
        // The answer to a SERVICE comes from one source, whole or not at all.
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } | G::Service { .. } => Vars::new(),
        G::Union { left, right } => &open(left)? | &open(right)?,
        G::Join { left, right } | G::LeftJoin { left, right, .. } => {
            let (mut all, in_right) = (open(left)?, open(right)?);
            // Such a variable joins with everything, but its value would not.
            if !all.is_disjoint(&vars(right)) || !in_right.is_disjoint(&vars(left)) {
                return None;
            }
            all.extend(in_right);
            if let G::LeftJoin { expression, .. } = g {
                if !expression.iter().all(|e| stays(e, &all)) {
                    return None;
                }
                all.extend(&vars(right) - &certain(left, false));
            }
            all
        }
        G::Filter { expr, inner } => open(inner).filter(|open| stays(expr, open))?,
        G::Extend {
            inner, expression, ..
        } => open(inner).filter(|open| fixed(expression, open))?,
        G::Project { inner, variables } => {
            let mut all = open(inner)?;
            all.retain(|v| variables.contains(v));
            all
        }
        G::Slice { inner, .. } if ordered(inner) => return None,
        G::Slice { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Graph { inner, .. } => open(inner)?,
        G::Group { .. } | G::Minus { .. } | G::Lateral { .. } => return None,
    })
}

/// Whether `e` stays true with more data, if the variables in `open` can get a value.
fn stays(e: &E, open: &Vars) -> bool {
    match e {
        E::And(a, b) | E::Or(a, b) => stays(a, open) && stays(b, open),
        E::Exists(g) => open.is_empty() && self::open(g).is_some(),
        e => fixed(e, open),
    }
}

/// Whether more data can't change the value of `e`.
fn fixed(e: &E, open: &Vars) -> bool {
    exists(e).is_empty() && reads(e).is_disjoint(open)
}

/// Whether the order of the solutions of `g` is defined.
fn ordered(g: &G) -> bool {
    match g {
        G::OrderBy { .. } => true,
        G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. } => ordered(inner),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The open variables, or "-" if missing data can make a solution wrong.
    fn open_in(pattern: &str) -> String {
        let query = format!("PREFIX : <urn:> SELECT * {{ {pattern} }}");
        let Ok(Query::Select { pattern, .. }) = SparqlParser::new().parse_query(&query) else {
            panic!("{query}");
        };
        match open(&pattern) {
            Some(vars) => vars
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            None => "-".into(),
        }
    }

    #[test]
    fn what_missing_data_can_change() {
        for (pattern, want) in [
            ("?a :p ?b . ?b :q+ ?c FILTER(?a != ?c)", ""),
            ("{ ?a :p ?b } UNION { ?a :q ?c } FILTER(BOUND(?c))", ""),
            ("?a :p ?b OPTIONAL { ?a :q ?c }", "c"),
            (
                "?a :p ?b OPTIONAL { ?a :q ?c } OPTIONAL { ?a :r ?d }",
                "c d",
            ),
            (
                "?a :p ?b OPTIONAL { ?a :q ?c OPTIONAL { ?c :r ?d } }",
                "c d",
            ),
            ("{ ?a :p ?b } UNION { ?c :p ?b } OPTIONAL { ?b :q ?c }", "c"),
            ("{ ?a :p ?b } UNION { ?a :p ?b OPTIONAL { ?b :q ?c } }", "c"),
            (
                "{ ?a :p ?b OPTIONAL { ?a :q ?c } } UNION { ?a :r ?b OPTIONAL { ?a :s ?c } }",
                "c",
            ),
            // The missing value could differ from that in the other pattern.
            ("?a :p ?b OPTIONAL { ?a :q ?c } ?a :r ?c", "-"),
            ("?a :r ?b { ?a :p ?b OPTIONAL { ?a :q ?c } } ?c :r ?b", "-"),
            ("?a :r ?c OPTIONAL { ?a :p ?b OPTIONAL { ?a :q ?c } }", "-"),
            ("?a :p ?b OPTIONAL { ?a :q ?c } OPTIONAL { ?a :r ?c }", "-"),
            ("?a :p ?b OPTIONAL { ?a :q ?c } FILTER(!BOUND(?c))", "-"),
            ("?a :p ?b OPTIONAL { ?a :q ?c } FILTER(?a != ?b)", "c"),
            (
                "?a :p ?b OPTIONAL { ?a :q ?c } BIND(COALESCE(?c, 0) AS ?d)",
                "-",
            ),
            ("?a :p ?b OPTIONAL { ?a :q ?c } BIND(STR(?b) AS ?d)", "c"),
            (
                "?a :p ?b OPTIONAL { ?a :q ?c } OPTIONAL { ?a :r ?d FILTER(!BOUND(?c)) }",
                "-",
            ),
            ("?a :p ?b OPTIONAL { ?a :q ?c FILTER(?b > ?c) }", "c"),
            (
                "{ SELECT ?a { ?a :p ?b OPTIONAL { ?a :q ?c } } } ?a :q ?c",
                "",
            ),
            ("?a :p ?b FILTER EXISTS { ?a :q ?c }", ""),
            ("?a :p ?b FILTER(?b > 1 || EXISTS { ?a :q ?c })", ""),
            (
                "?a :p ?b FILTER(?b > 1 && EXISTS { ?a :q ?c MINUS { ?c :r ?a } })",
                "-",
            ),
            ("?a :p ?b FILTER NOT EXISTS { ?a :q ?c }", "-"),
            (
                "?a :p ?b OPTIONAL { ?a :q ?c } FILTER EXISTS { ?c :r ?d }",
                "-",
            ),
            ("?a :p ?b BIND(EXISTS { ?a :q ?c } AS ?d)", "-"),
            ("?a :p ?b MINUS { ?a :q ?c }", "-"),
            ("{ SELECT (COUNT(*) AS ?n) { ?a :p ?b } }", "-"),
            ("{ SELECT ?a { ?a :p ?b } ORDER BY ?b LIMIT 3 }", "-"),
            (
                "{ SELECT DISTINCT ?a { ?a :p ?b } ORDER BY ?b OFFSET 3 }",
                "-",
            ),
            ("{ SELECT ?a { ?a :p ?b } LIMIT 3 }", ""),
            ("{ SELECT ?a { ?a :p ?b } ORDER BY ?b }", ""),
            ("VALUES ?a { :a UNDEF } ?a :p ?b", ""),
            ("GRAPH ?g { ?a :p ?b OPTIONAL { ?a :q ?c } }", "c"),
            ("?a :p ?b SERVICE :s { ?a :q ?c MINUS { ?c :r ?a } }", ""),
            ("?a :p ?b OPTIONAL { SERVICE :s { ?a :q ?c } }", "c"),
        ] {
            assert_eq!(open_in(pattern), want, "{pattern}");
        }
    }
}

//! A local copy of what one reader may read in many Solid pods.
//!
//! [`Mirror::load`] copies the reader's view of each pod with one query. After that, SPARQL and
//! every other tool for one graph work on [`Mirror::graph`], and the pods see nothing of the
//! question. Rights can end, so [`Mirror::query`] asks the pods again for the resources behind an
//! answer before it returns it. [`Mirror::search`] does the same for a search by words, and
//! [`Mirror::nearest`] for one by meaning. With a [`Schema`], queries also find what follows from
//! statements about classes and properties, such as that each student is a person.
//!
//! ```no_run
//! use sparq_fedclient::{EgressGuard, SignedHttp, Storage};
//! use sparq_pod_mirror::Mirror;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let (alice_token, bob_token) = ("a", "b");
//! let http = SignedHttp::from_guard(&EgressGuard::deny_private())
//!     .with_storage(Storage::new("https://alice.example/")?.bearer(alice_token))
//!     .with_storage(Storage::new("https://bob.example/")?.bearer(bob_token));
//! let mut mirror = Mirror::new(&http);
//! mirror.load(&[
//!     ("https://alice.example/", "https://alice.example/sparql"),
//!     ("https://bob.example/", "https://bob.example/sparql"),
//! ]);
//! let answer = mirror.query("SELECT ?note { ?note <https://schema.org/text> ?text }")?;
//! for row in answer.found.iter().flat_map(|found| &found.rows) {
//!     println!("{:?} from {:?}", row.values, row.sources);
//! }
//! for (pod, why) in &answer.missing {
//!     println!("{pod} is missing: {why}");
//! }
//! # Ok(())
//! # }
//! ```
//!
//! The design is in `research/search-across-solid-pods.md`, section 4.

#![forbid(unsafe_code)]

mod schema;
mod search;
mod view;

pub use schema::{Axiom, Rewritten, Schema};
pub use search::{Found, Passage};
pub use sparq_fedclient::{Cited, CitedRow};

use oxrdf::vocab::rdf;
use oxrdf::{NamedNode, Term};
use sparq_core::dict::Id;
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_fedclient::{cite_with_budget, more_data_only_adds, SignedHttp, Transport};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use view::{relabel, Triple, View};

/// A copy of the reader's views of many pods. See the [crate documentation](self).
pub struct Mirror {
    transport: Arc<dyn Transport>,
    workers: usize,
    max_rows: Option<usize>,
    pods: Vec<Pod>,
    graph: Graph,
    /// The number of resources that have a triple of the default graph.
    holders: HashMap<[Id; 3], usize>,
    indexes: search::Indexes,
    beliefs: Option<Beliefs>,
    /// How many resources were stored, to keep the blank nodes of each apart.
    stored: usize,
    revision: u64,
}

/// What follows from what.
struct Beliefs {
    given: Schema,
    /// With what the resources say about their own terms.
    all: Schema,
}

struct Pod {
    /// With a slash at the end.
    storage: String,
    endpoint: String,
    /// The resources, each with the number that its blank nodes have, or why there are none.
    view: Result<BTreeMap<NamedNode, usize>, String>,
}

/// What [`Mirror::query`] found.
#[derive(Debug, Clone)]
pub struct Answer {
    /// Each solution with the resources that it comes from. All of them could be read during the
    /// call.
    ///
    /// `None` if pods are missing and their data could do more than add solutions. This is so
    /// for the same queries as with
    /// [`Federation::query_partial`](sparq_fedclient::Federation::query_partial).
    pub found: Option<Cited>,
    /// The statements about classes and properties that a solution could be based on, if there is
    /// a [schema](Mirror::with_schema).
    pub axioms: Vec<Axiom>,
    /// The storage of each pod that is not in the mirror, and why.
    pub missing: Vec<(String, String)>,
}

/// The resources that changed, with their triples if they are still there.
type Changes = BTreeMap<NamedNode, Option<HashSet<Triple>>>;

impl Mirror {
    /// An empty mirror that reads the pods through `http`, without the default graphs of its
    /// storages, because the mirror needs the names of the resources.
    pub fn new(http: &SignedHttp) -> Mirror {
        Mirror::with_transport(Arc::new(http.without_default_graphs()))
    }

    /// The same for another transport. It must not ask for a default graph.
    pub fn with_transport(transport: Arc<dyn Transport>) -> Mirror {
        Mirror {
            transport,
            workers: 32,
            max_rows: None,
            pods: Vec::new(),
            graph: Graph::new(),
            holders: HashMap::new(),
            indexes: search::Indexes::default(),
            beliefs: None,
            stored: 0,
            revision: 0,
        }
    }

    /// Sets how many requests can run at the same time. The default is 32.
    pub fn with_workers(mut self, workers: usize) -> Mirror {
        self.workers = workers;
        self
    }

    /// Leaves a pod out if the reader's view has more than `max` triples. A resource without
    /// triples counts as one. Such a pod can be asked with `sparq-fedclient` instead. For about
    /// 100 pods, 10,000 is a good limit (section 9.1 of the design). By default there is none.
    pub fn with_max_triples(mut self, max: usize) -> Mirror {
        self.max_rows = Some(max);
        self
    }

    /// Makes the answers of [`query`](Self::query) take into account what follows from `schema`.
    ///
    /// What a resource in the mirror says about its own terms is added, as with
    /// [`Schema::resource`]. If an answer uses it, the resource is read again like those of the
    /// solutions.
    pub fn with_schema(mut self, schema: Schema) -> Mirror {
        let all = Schema::default();
        self.beliefs = Some(Beliefs { given: schema, all });
        self.learn();
        self
    }

    /// The [given schema](Self::with_schema) with what the resources say about their own terms.
    pub fn schema(&self) -> Option<&Schema> {
        self.beliefs.as_ref().map(|beliefs| &beliefs.all)
    }

    /// Whether the data has a thing with this class, or a triple with this property. A statement
    /// about the name alone doesn't count.
    pub fn uses(&self, name: &NamedNode) -> bool {
        let term = Term::from(name.clone());
        let a = rdf::TYPE.into_owned();
        let patterns = [
            self.graph.pattern(None, Some(name), None),
            self.graph.pattern(None, Some(&a), Some(&term)),
        ];
        let mut patterns = patterns.iter().flatten();
        patterns.any(|pattern| self.graph.store().estimate(pattern) > 0)
    }

    fn learn(&mut self) {
        let Some(beliefs) = &mut self.beliefs else {
            return;
        };
        beliefs.all = beliefs.given.clone();
        for (name, graph) in self.graph.named() {
            if let Term::NamedNode(name) = name {
                beliefs.all.resource(name, graph);
            }
        }
    }

    /// Copies pods, or copies them again. Each is given by the URL of its storage, which all its
    /// resources start with, and that of its SPARQL endpoint. The endpoint has to apply the
    /// reader's rights at the time of the request and to have each resource as a named graph.
    ///
    /// A pod that fails is in [`missing`](Self::missing) until it is loaded again. Nothing of it
    /// stays here.
    pub fn load(&mut self, pods: &[(&str, &str)]) {
        let mut query = "SELECT ?g ?s ?p ?o { GRAPH ?g { OPTIONAL { ?s ?p ?o } } }".to_owned();
        if let Some(max) = self.max_rows {
            query += &format!(" LIMIT {}", max.saturating_add(1));
        }
        let mut requests = BTreeMap::new();
        for (storage, endpoint) in pods {
            let storage = format!("{}/", storage.trim_end_matches('/'));
            let known = self.pods.iter().position(|pod| pod.storage == storage);
            let pod = known.unwrap_or_else(|| {
                self.pods.push(Pod {
                    storage,
                    endpoint: String::new(),
                    view: Ok(BTreeMap::new()),
                });
                self.pods.len() - 1
            });
            self.pods[pod].endpoint = (*endpoint).to_owned();
            requests.insert(pod, query.clone());
        }
        let mut changes = Changes::new();
        for (pod, mut answer) in self.ask(&requests) {
            if let (Ok(view), Some(max)) = (&answer, self.max_rows) {
                if view.rows > max {
                    answer = Err(format!("the view has more than {max} triples"));
                }
            }
            self.replace(pod, None, answer, &mut changes);
        }
        self.apply(changes);
        self.graph.compact().expect(IN_MEMORY);
    }

    /// Removes a pod and all that came from it.
    pub fn forget(&mut self, storage: &str) {
        let storage = format!("{}/", storage.trim_end_matches('/'));
        if let Some(pod) = self.pods.iter().position(|pod| pod.storage == storage) {
            let mut changes = Changes::new();
            self.replace(pod, None, Err(String::new()), &mut changes);
            self.apply(changes);
            self.pods.remove(pod);
        }
    }

    /// The copy: one named graph for each resource, and the union of all as the default graph.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Changes when [`graph`](Self::graph) changes. An index over the graph is out of date then.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The storage of each pod that failed, and why.
    pub fn missing(&self) -> Vec<(String, String)> {
        let failed = |pod: &Pod| Some((pod.storage.clone(), pod.view.as_ref().err()?.clone()));
        self.pods.iter().filter_map(failed).collect()
    }

    /// The storage of each pod that was loaded, also of those that failed.
    pub fn storages(&self) -> impl Iterator<Item = &str> {
        self.pods.iter().map(|pod| &pod.storage[..])
    }

    /// Each resource, behind the storage of its pod.
    pub fn resources(&self) -> impl Iterator<Item = (&str, &NamedNode)> {
        self.pods.iter().flat_map(|pod| {
            let names = pod.view.iter().flat_map(|view| view.keys());
            names.map(|name| (&pod.storage[..], name))
        })
    }

    /// The storage of the pod that `resource` was copied from.
    pub fn storage_of(&self, resource: &NamedNode) -> Option<&str> {
        self.pod_of(resource).map(|pod| &self.pods[pod].storage[..])
    }

    fn pod_of(&self, resource: &NamedNode) -> Option<usize> {
        let has = |pod: &Pod| {
            pod.view
                .as_ref()
                .is_ok_and(|view| view.contains_key(resource))
        };
        self.pods.iter().position(has)
    }

    /// Asks the pods for `resources` again and keeps what they say now. A resource that the
    /// reader can't read any more goes. So does everything of a pod that doesn't answer.
    /// Resources that are not here stay away.
    ///
    /// Each pod gets one request, and only the names of its own resources.
    pub fn refresh(&mut self, resources: &BTreeSet<NamedNode>) {
        let mut asked: BTreeMap<usize, BTreeSet<&NamedNode>> = BTreeMap::new();
        for resource in resources {
            if let Some(pod) = self.pod_of(resource) {
                asked.entry(pod).or_default().insert(resource);
            }
        }
        let query = |names: &BTreeSet<&NamedNode>| {
            let names: Vec<_> = names.iter().map(|name| name.to_string()).collect();
            format!(
                "SELECT ?g ?s ?p ?o {{ VALUES ?g {{ {} }} GRAPH ?g {{ OPTIONAL {{ ?s ?p ?o }} }} }}",
                names.join(" ")
            )
        };
        let requests = asked
            .iter()
            .map(|(pod, names)| (*pod, query(names)))
            .collect();
        let mut changes = Changes::new();
        for (pod, answer) in self.ask(&requests) {
            self.replace(pod, Some(&asked[&pod]), answer, &mut changes);
        }
        self.apply(changes);
    }

    /// The result of `read`, once all resources that it is based on were read again.
    ///
    /// `read` gets the graph and returns its result with the names of these resources. If one
    /// of them wasn't refreshed in this call yet, [`refresh`](Self::refresh) does so and `read`
    /// runs again. So `read` can be any search, also with an index of its own. It is an error if
    /// it names a resource that is not in the graph, for example because the index is out of
    /// date.
    pub fn confirm<T>(
        &mut self,
        mut read: impl FnMut(&Graph) -> Result<(T, BTreeSet<NamedNode>), String>,
    ) -> Result<T, String> {
        self.confirm_here(|mirror| read(&mirror.graph))
    }

    fn confirm_here<T>(
        &mut self,
        mut read: impl FnMut(&mut Mirror) -> Result<(T, BTreeSet<NamedNode>), String>,
    ) -> Result<T, String> {
        let mut fresh = BTreeSet::new();
        loop {
            let (result, sources) = read(self)?;
            if let Some(gone) = sources.iter().find(|s| self.pod_of(s).is_none()) {
                return Err(format!("{gone} is not in the mirror"));
            }
            let old: BTreeSet<_> = sources.difference(&fresh).cloned().collect();
            if old.is_empty() {
                return Ok(result);
            }
            self.refresh(&old);
            fresh.extend(old);
        }
    }

    /// Answers a SELECT or ASK query from the copy, with [`confirm`](Self::confirm). The default
    /// graph has the data of all resources, and `GRAPH` looks into a single one.
    ///
    /// A resource that is new, or that changed and wasn't part of the answer, is unknown until
    /// the pod is [loaded](Self::load) again.
    pub fn query(&mut self, sparql: &str) -> Result<Answer, String> {
        self.query_with_budget(sparql, &QueryBudget::unlimited())
    }

    /// [`query`](Self::query) with limits, for queries that someone else wrote. They count as in
    /// [`cite_with_budget`], and the requests to the pods have only their own time limit.
    pub fn query_with_budget(
        &mut self,
        sparql: &str,
        budget: &QueryBudget,
    ) -> Result<Answer, String> {
        let (found, axioms) = self.confirm_here(|mirror| {
            let (query, axioms) = match mirror.schema() {
                Some(schema) => {
                    let rewritten = schema.rewrite(sparql, |name| mirror.uses(name))?;
                    (rewritten.query, rewritten.axioms)
                }
                None => (sparql.to_owned(), Vec::new()),
            };
            let found = cite_with_budget(&mirror.graph, &query, budget);
            let found = found.map_err(|e| e.to_string())?;
            let sources = found.rows.iter().flat_map(|row| &row.sources);
            // Other sources of the schema are not in a pod.
            let own = axioms.iter().map(|axiom| &axiom.source);
            let own = own.filter(|source| mirror.pod_of(source).is_some());
            let sources = sources.chain(own).cloned().collect();
            Ok(((found, axioms), sources))
        })?;
        let missing = self.missing();
        // An ASK that found nothing has no variables and no rows.
        let is_false = found.vars.is_empty() && found.rows.is_empty();
        let sure = missing.is_empty() || !is_false && more_data_only_adds(sparql);
        Ok(Answer {
            found: sure.then_some(found),
            axioms,
            missing,
        })
    }

    /// The answer of each pod to its query.
    fn ask(&self, requests: &BTreeMap<usize, String>) -> BTreeMap<usize, Result<View, String>> {
        let waiting = Mutex::new(requests.iter());
        let answers = Mutex::new(BTreeMap::new());
        let work = || loop {
            let next = waiting.lock().expect(NO_PANIC).next();
            let Some((&pod, query)) = next else {
                return;
            };
            let Pod {
                storage, endpoint, ..
            } = &self.pods[pod];
            let answer = self.transport.fetch(endpoint, query);
            let answer = answer.and_then(|body| View::parse(&body, storage));
            answers.lock().expect(NO_PANIC).insert(pod, answer);
        };
        let workers = self.workers.min(requests.len());
        if workers <= 1 {
            work();
        } else {
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(work);
                }
            });
        }
        answers.into_inner().expect(NO_PANIC)
    }

    /// Notes what `answer` changes in the resources `asked` of a pod, or in all of them.
    fn replace(
        &mut self,
        pod: usize,
        asked: Option<&BTreeSet<&NamedNode>>,
        answer: Result<View, String>,
        changes: &mut Changes,
    ) {
        let answer = answer.and_then(|view| {
            for name in view.resources.keys() {
                if asked.is_some_and(|asked| !asked.contains(name)) {
                    return Err(format!("the pod was not asked for {name}"));
                }
                if self.pod_of(name).is_some_and(|other| other != pod) {
                    return Err(format!("another pod has {name} too"));
                }
            }
            Ok(view)
        });
        let old = std::mem::replace(&mut self.pods[pod].view, Err(String::new()));
        let mut old = old.unwrap_or_default();
        let new = match answer {
            Ok(view) => view.resources,
            Err(why) => {
                changes.extend(old.into_keys().map(|name| (name, None)));
                self.pods[pod].view = Err(why);
                return;
            }
        };
        let gone: Vec<_> = (old.keys())
            .filter(|name| {
                asked.is_none_or(|asked| asked.contains(name)) && !new.contains_key(name)
            })
            .cloned()
            .collect();
        for name in gone {
            old.remove(&name);
            changes.insert(name, None);
        }
        for (name, triples) in new {
            if let Some(&number) = old.get(&name) {
                let same = relabel(&triples, number);
                if self.triples_of(&name) == same {
                    continue;
                }
            }
            self.stored += 1;
            changes.insert(name.clone(), Some(relabel(&triples, self.stored)));
            old.insert(name, self.stored);
        }
        self.pods[pod].view = Ok(old);
    }

    /// The triples of a resource, empty if it is not here.
    fn triples_of(&self, resource: &NamedNode) -> HashSet<Triple> {
        let graph = self.graph.named_graph(&resource.clone().into());
        let triples = graph.into_iter().flat_map(|graph| {
            let term = |id| graph.dict().term(id);
            graph.iter_ids().map(move |triple| triple.map(term))
        });
        triples.collect()
    }

    /// Changes the named graphs, and the default graph by the difference.
    fn apply(&mut self, changes: Changes) {
        if changes.is_empty() {
            return;
        }
        self.revision += 1;
        let mut difference: HashMap<Triple, isize> = HashMap::new();
        for (name, new) in &changes {
            let old = self.triples_of(name);
            self.indexes.change(name, &old, new.as_ref());
            for triple in old {
                *difference.entry(triple).or_default() -= 1;
            }
            for triple in new.iter().flatten() {
                *difference.entry(triple.clone()).or_default() += 1;
            }
        }
        let holders = |mirror: &Mirror, triple: &Triple| {
            let [s, p, o] = triple.each_ref().map(|term| mirror.graph.id_of(term));
            let ids = [s?, p?, o?];
            Some((ids, mirror.holders.get(&ids).copied().unwrap_or(0)))
        };
        let (mut inserts, mut deletes) = (Vec::new(), Vec::new());
        difference.retain(|_, by| *by != 0);
        for (triple, by) in &difference {
            let before = holders(self, triple).map_or(0, |(_, count)| count);
            match (before, before.saturating_add_signed(*by)) {
                (0, _) => inserts.push(triple.clone()),
                (_, 0) => deletes.push(triple.clone()),
                _ => {}
            }
        }
        self.graph.apply_delta(&inserts, &deletes).expect(IN_MEMORY);
        for (triple, by) in &difference {
            let (ids, before) = holders(self, triple).expect("the graph knows the terms now");
            match before.saturating_add_signed(*by) {
                0 => self.holders.remove(&ids),
                count => self.holders.insert(ids, count),
            };
        }

        self.graph
            .retain_named(
                |name, _| !matches!(name, Term::NamedNode(name) if changes.contains_key(name)),
            )
            .expect(IN_MEMORY);
        let new = changes.into_iter().filter_map(|(name, triples)| {
            let triples: Vec<_> = triples?.into_iter().collect();
            let mut graph = Graph::new();
            graph.apply_delta(&triples, &[]).expect(IN_MEMORY);
            graph.compact().expect(IN_MEMORY);
            Some((name.into(), graph))
        });
        let new: Vec<_> = new.collect();
        self.graph.extend_named(new).expect(IN_MEMORY);
        self.learn();
    }
}

const IN_MEMORY: &str = "a graph in memory takes every change";
const NO_PANIC: &str = "no other request panicked";

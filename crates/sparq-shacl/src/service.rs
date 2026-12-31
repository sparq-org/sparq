//! (sq-lsp7k.2.3) Validation inside a query: `SERVICE <urn:sparq:shacl:validate>`
//! returns one row per validation result, so results join, filter and aggregate
//! like any other solutions.
//!
//! ```sparql
//! PREFIX sh: <http://www.w3.org/ns/shacl#>
//! SELECT ?severity (COUNT(?v) AS ?n) WHERE {
//!   SERVICE <urn:sparq:shacl:validate> { ?v sh:resultSeverity ?severity }
//! } GROUP BY ?severity
//! ```
//!
//! # The group
//!
//! The group is a flat list of triple patterns about one validation result, in the
//! SHACL results vocabulary: `sh:focusNode`, `sh:resultPath`, `sh:value`,
//! `sh:resultMessage`, `sh:resultSeverity`, `sh:sourceShape`, `sh:sourceConstraint`,
//! `sh:sourceConstraintComponent` and `rdf:type sh:ValidationResult`. Anything else
//! (another predicate, a second subject, `OPTIONAL`, `FILTER`, a path) is an error.
//! Write those around the `SERVICE`.
//!
//! * A variable used once is an output. If the result has no such value (a node
//!   shape has no `sh:resultPath`, `sh:minCount` has no `sh:value`), the row stays
//!   and the variable is unbound. The group accepts no `OPTIONAL`, so dropping the
//!   row, as a basic graph pattern would, would hide violations.
//! * A constant, a blank node or a variable used twice is a test. A result without
//!   such a value fails it: `sh:value []` keeps the results that have a value.
//! * `sh:resultMessage` gives one row per message. Use `COUNT(DISTINCT ?v)` to count
//!   results in a group that asks for messages.
//! * The subject is a blank node that identifies the result in the whole query, so
//!   two groups with the same shapes join on it.
//! * A path that is not a single predicate is a blank node, as in a report. With
//!   shapes from the dataset it is the `sh:path` node of that graph.
//!
//! An unbound variable is compatible with every value of an outer join. Test
//! `BOUND(?value)`, or add `sh:value []`, before joining on a value or path.
//!
//! # Shapes and data
//!
//! `?v sh:shapesGraph <g>` validates against the named graph `<g>` of the dataset.
//! Without it, the shapes given to [`ValidateService::with_shapes`] apply. The data
//! is always the default graph of the [`Graph`] the service was created with.
//!
//! **The service does not know what the query may read.** A dataset view, a `FROM`
//! clause and an enclosing `GRAPH` do not restrict it. Create it only from a graph
//! whose every part the author of the query may read.
//!
//! Shapes that cannot be evaluated in full are an error, as rows cannot carry a
//! diagnostic and an empty answer must mean that the data conforms.

use crate::model::{sh, ShapesModel};
use crate::report::ValidationResult;
use crate::view::{dedup, GraphView, RDF_TYPE};
use crate::Path;
use oxrdf::{BlankNode, NamedNode, Term, Variable};
use rustc_hash::FxHashMap;
use sparq_core::Graph;
use sparq_engine::{
    LocalServiceRegistry, LocalServiceRequest, LocalServiceRows, LocalServiceSlot, QueryBudget,
};
use std::sync::{Arc, Mutex, PoisonError};

/// The `SERVICE` IRI that [`ValidateService::register`] uses.
pub const VALIDATE_SERVICE: &str = "urn:sparq:shacl:validate";

/// Answers `SERVICE <urn:sparq:shacl:validate>` over one data graph. See the
/// [module documentation](self) for the patterns it accepts.
///
/// Create one per query: it validates once per shapes graph and keeps the results,
/// and its budget is the budget of that query.
///
/// ```
/// use sparq_shacl::service::ValidateService;
/// use sparq_engine::{query, with_local_services, LocalServiceRegistry};
/// use std::sync::Arc;
///
/// let data = Arc::new(sparq_core::Graph::load_str(
///     r#"<urn:a> a <urn:Person> . <urn:b> a <urn:Person> ; <urn:name> "B" ."#, "turtle")?);
/// let shapes = sparq_core::Graph::load_str(
///     "@prefix sh: <http://www.w3.org/ns/shacl#> .
///      <urn:S> sh:targetClass <urn:Person> ; sh:property [ sh:path <urn:name> ; sh:minCount 1 ] .",
///     "turtle")?;
/// let mut services = LocalServiceRegistry::new();
/// ValidateService::new(data.clone()).with_shapes(Arc::new(shapes)).register(&mut services);
/// let rows = with_local_services(&services, || query(&data,
///     "PREFIX sh: <http://www.w3.org/ns/shacl#>
///      SELECT ?focus WHERE { SERVICE <urn:sparq:shacl:validate> { [] sh:focusNode ?focus } }"))?;
/// assert_eq!(rows.rows.len(), 1);
/// # Ok::<(), String>(())
/// ```
pub struct ValidateService {
    data: Arc<Graph>,
    shapes: Option<Arc<Graph>>,
    budget: QueryBudget,
    sub_class_of_in_shapes_graph: bool,
    #[cfg(feature = "shacl-af")]
    domain: crate::FactDomain,
    /// One entry per shapes graph used. `None` stands for `shapes`.
    results: Mutex<FxHashMap<Option<NamedNode>, Validated>>,
    #[cfg(test)]
    runs: Arc<std::sync::atomic::AtomicUsize>,
}

type Validated = Result<Arc<Vec<Row>>, String>;

impl ValidateService {
    /// Validates the default graph of `data`, normally the graph that is queried.
    pub fn new(data: Arc<Graph>) -> Self {
        ValidateService {
            data,
            shapes: None,
            budget: QueryBudget::unlimited(),
            sub_class_of_in_shapes_graph: false,
            #[cfg(feature = "shacl-af")]
            domain: crate::FactDomain::Asserted,
            results: Mutex::default(),
            #[cfg(test)]
            runs: Arc::default(),
        }
    }

    /// The shapes for a group that names no `sh:shapesGraph`.
    #[must_use]
    pub fn with_shapes(mut self, shapes: Arc<Graph>) -> Self {
        self.shapes = Some(shapes);
        self
    }

    /// Stops validation at the deadline or cancellation of `budget`, normally the
    /// budget of the query. Its row cap also bounds the number of results, including
    /// those of nested checks that no report shows, and its row and byte caps apply to
    /// each SPARQL query that a shape runs.
    ///
    /// The engine does not pass its own budget to a service, so without this call
    /// validation runs to the end. Limits are checked for each focus node, shape
    /// and constraint.
    #[must_use]
    pub fn with_budget(mut self, budget: QueryBudget) -> Self {
        // The caller's query dialect does not apply to the shapes' queries.
        self.budget = QueryBudget {
            #[cfg(not(target_arch = "wasm32"))]
            deadline: budget.deadline,
            max_rows: budget.max_rows,
            max_bytes: budget.max_bytes,
            cancel: budget.cancel,
            ..QueryBudget::unlimited()
        };
        self
    }

    /// As [`ShapesModel::with_sub_class_of_in_shapes_graph`].
    #[must_use]
    pub fn with_sub_class_of_in_shapes_graph(mut self, on: bool) -> Self {
        self.sub_class_of_in_shapes_graph = on;
        self
    }

    /// Selects whether validation sees the triples that the shapes' rules infer.
    #[cfg(feature = "shacl-af")]
    #[must_use]
    pub fn with_domain(mut self, domain: crate::FactDomain) -> Self {
        self.domain = domain;
        self
    }

    /// Registers the service under [`VALIDATE_SERVICE`].
    pub fn register(self, registry: &mut LocalServiceRegistry) {
        registry.register(VALIDATE_SERVICE, move |request| self.answer(request));
    }

    fn answer(&self, request: &LocalServiceRequest<'_>) -> Result<LocalServiceRows, String> {
        let group = Group::parse(request)?;
        let results = self.validated(group.shapes.as_ref())?;
        let vars = request.vars().to_vec();
        let mut rows = Vec::new();
        let mut row = vec![None; group.columns];
        crate::with_query_budget(self.budget.clone(), |_| {
            let limits = crate::limits::Limits::current();
            for (i, result) in results.iter().enumerate() {
                if i % 1024 == 0 && limits.stopped(rows.len()) {
                    break;
                }
                result.expand(&group.patterns, &mut row, vars.len(), &mut rows);
            }
            limits.stopped(rows.len());
        })?;
        Ok(LocalServiceRows::new(vars, rows))
    }

    /// Holds the lock while it validates, so concurrent calls validate once.
    fn validated(&self, named: Option<&NamedNode>) -> Validated {
        let key = named.cloned();
        let mut results = self.results.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(done) = results.get(&key) {
            return done.clone();
        }
        #[cfg(test)]
        self.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let done = self.validate(named).map(Arc::new);
        results.insert(key, done.clone());
        done
    }

    fn validate(&self, named: Option<&NamedNode>) -> Result<Vec<Row>, String> {
        let shapes = match named {
            Some(name) => self
                .data
                .named_graph(&name.clone().into())
                .ok_or_else(|| format!("the dataset has no shapes graph {name}"))?,
            None => self.shapes.as_deref().ok_or(
                "no shapes: name a graph of the dataset with `?v sh:shapesGraph <graph>`, \
                 or register the service with shapes",
            )?,
        };
        let report = crate::with_query_budget(self.budget.clone(), |_| {
            detached(|| {
                let model = ShapesModel::parse(shapes)
                    .with_sub_class_of_in_shapes_graph(self.sub_class_of_in_shapes_graph);
                #[cfg(feature = "shacl-af")]
                if self.domain == crate::FactDomain::AssertedPlusInferred {
                    let inference =
                        crate::rules::apply_rules_with_model(&self.data, shapes, &model);
                    if inference.capped {
                        return Err("the shapes' rules did not reach a fixpoint".to_string());
                    }
                    let data = crate::rules::expand_graph(&self.data, &inference.triples);
                    return crate::validate_strict_with_model(&data, &model)
                        .map_err(|e| e.to_string());
                }
                crate::validate_strict_with_model(&self.data, &model).map_err(|e| e.to_string())
            })
        })???;
        if let Some(skipped) = report.diagnostics.first() {
            return Err(format!(
                "a constraint of shape {} cannot be evaluated: {}",
                skipped.source_shape, skipped.message
            ));
        }
        let view = GraphView::new(shapes);
        let token = BlankNode::default();
        Ok(report
            .results
            .into_iter()
            .enumerate()
            .map(|(i, r)| Row::new(r, i, token.as_str(), &view, named.is_none()))
            .collect())
    }
}

/// Runs a validation on a thread pool of its own. The caller holds the results lock,
/// and other workers of the shared pool can wait for it, so a shape's query that
/// needs those workers would never end. The new thread also has no registered
/// services, so shapes cannot call back into this one.
#[cfg(not(target_arch = "wasm32"))]
fn detached<T: Send>(f: impl FnOnce() -> T + Send) -> Result<T, String> {
    // Nested shapes recurse. Allow the depth that a main thread allows.
    let pool = rayon::ThreadPoolBuilder::new()
        .stack_size(8 << 20)
        .build()
        .map_err(|e| e.to_string())?;
    let limits = crate::limits::Limits::current();
    Ok(
        std::thread::scope(|s| s.spawn(|| pool.install(|| limits.scope(f))).join())
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
    )
}

#[cfg(target_arch = "wasm32")]
fn detached<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    Ok(sparq_engine::with_local_services(
        &LocalServiceRegistry::new(),
        f,
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Property {
    Result,
    Type,
    Focus,
    Path,
    Value,
    Message,
    Severity,
    Shape,
    Constraint,
    Component,
}

impl Property {
    fn parse(predicate: &LocalServiceSlot) -> Result<Self, String> {
        use Property::*;
        let iri = match predicate {
            LocalServiceSlot::Term(Term::NamedNode(p)) => p,
            other => {
                return Err(unsupported(&format!(
                    "the predicate {} is not an IRI",
                    show(other)
                )))
            }
        };
        Ok(match iri.as_str().strip_prefix(crate::model::SH) {
            Some("focusNode") => Focus,
            Some("resultPath") => Path,
            Some("value") => Value,
            Some("resultMessage") => Message,
            Some("resultSeverity") => Severity,
            Some("sourceShape") => Shape,
            Some("sourceConstraint") => Constraint,
            Some("sourceConstraintComponent") => Component,
            None if iri.as_str() == RDF_TYPE => Type,
            _ => {
                return Err(unsupported(&format!(
                    "the predicate {iri} is not supported"
                )))
            }
        })
    }
}

fn unsupported(why: &str) -> String {
    format!(
        "SERVICE <{VALIDATE_SERVICE}>: {why}. The group is a flat list of triple patterns \
         about one validation result, with the predicates sh:focusNode, sh:resultPath, \
         sh:value, sh:resultMessage, sh:resultSeverity, sh:sourceShape, sh:sourceConstraint, \
         sh:sourceConstraintComponent, rdf:type and sh:shapesGraph. Write OPTIONAL, FILTER \
         and other patterns outside the SERVICE"
    )
}

fn show(slot: &LocalServiceSlot) -> String {
    match slot {
        LocalServiceSlot::Term(t) => t.to_string(),
        LocalServiceSlot::Var(v) => v.to_string(),
    }
}

/// What a pattern asks of its object.
#[derive(Clone, PartialEq, Eq)]
enum Object {
    Equals(Term),
    Column { index: usize, required: bool },
}

struct Group {
    patterns: Vec<(Property, Object)>,
    /// The request's variables, then the blank nodes of the group.
    columns: usize,
    shapes: Option<NamedNode>,
}

impl Group {
    fn parse(request: &LocalServiceRequest<'_>) -> Result<Self, String> {
        let Some(first) = request.patterns().first() else {
            return Err(unsupported(
                "the group is empty, or is not a flat list of triple patterns",
            ));
        };
        let subject = &first.subject;
        if matches!(subject, LocalServiceSlot::Term(t) if !t.is_blank_node()) {
            return Err(unsupported(&format!(
                "the subject {} is not a variable or blank node",
                show(subject)
            )));
        }
        let mut columns = Columns(request.vars(), Vec::new());
        let mut patterns = vec![(Property::Result, columns.object(subject))];
        let mut shapes = None;
        for p in request.patterns() {
            if p.subject != *subject {
                return Err(unsupported(&format!(
                    "the subjects {} and {} differ (use one SERVICE for each result)",
                    show(subject),
                    show(&p.subject)
                )));
            }
            if matches!(&p.predicate, LocalServiceSlot::Term(Term::NamedNode(n)) if n.as_str() == sh("shapesGraph"))
            {
                let LocalServiceSlot::Term(Term::NamedNode(graph)) = &p.object else {
                    return Err(unsupported(&format!(
                        "sh:shapesGraph needs the IRI of a graph, not {}",
                        show(&p.object)
                    )));
                };
                if shapes.replace(graph.clone()).is_some_and(|g| g != *graph) {
                    return Err(unsupported("the group names two shapes graphs"));
                }
                continue;
            }
            let pattern = (Property::parse(&p.predicate)?, columns.object(&p.object));
            if !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
        // A repeated variable is a join, so every occurrence needs a value.
        let mut uses = vec![0; columns.len()];
        for (_, object) in &patterns {
            if let Object::Column { index, .. } = object {
                uses[*index] += 1;
            }
        }
        for (_, object) in &mut patterns {
            if let Object::Column { index, required } = object {
                *required |= uses[*index] > 1;
            }
        }
        patterns.sort_by_key(|(_, object)| !matches!(object, Object::Equals(_)));
        Ok(Group {
            patterns,
            columns: columns.len(),
            shapes,
        })
    }
}

struct Columns<'a>(&'a [Variable], Vec<BlankNode>);

impl Columns<'_> {
    fn len(&self) -> usize {
        self.0.len() + self.1.len()
    }

    fn object(&mut self, slot: &LocalServiceSlot) -> Object {
        match slot {
            LocalServiceSlot::Var(v) => Object::Column {
                index: self
                    .0
                    .iter()
                    .position(|x| x == v)
                    .expect("in-scope variable"),
                required: false,
            },
            LocalServiceSlot::Term(Term::BlankNode(b)) => {
                let index = self.1.iter().position(|x| x == b).unwrap_or_else(|| {
                    self.1.push(b.clone());
                    self.1.len() - 1
                });
                Object::Column {
                    index: self.0.len() + index,
                    required: true,
                }
            }
            LocalServiceSlot::Term(t) => Object::Equals(t.clone()),
        }
    }
}

/// One validation result as the terms its report node has.
struct Row {
    node: Term,
    class: Term,
    focus: Term,
    path: Option<Term>,
    value: Option<Term>,
    messages: Vec<Term>,
    severity: Term,
    shape: Term,
    constraint: Option<Term>,
    component: Term,
}

impl Row {
    fn new(
        r: ValidationResult,
        index: usize,
        token: &str,
        shapes: &GraphView,
        separate: bool,
    ) -> Self {
        let blank = |label: String| Term::from(BlankNode::new_unchecked(label));
        let iri = |iri: String| Term::from(NamedNode::new_unchecked(iri));
        // A label in a separate shapes document can also occur in the data, where it
        // is another node.
        let scoped = |t: Term| match t {
            Term::BlankNode(b) if separate => blank(format!("{token}s{}", b.as_str())),
            t => t,
        };
        let messages = dedup(r.effective_messages());
        let path = r.path.map(|path| match path {
            Path::Predicate(p) => iri(p),
            _ => shapes
                .object(&r.source_shape, &sh("path"))
                .filter(Term::is_blank_node)
                .map_or_else(|| blank(format!("{token}p{index}")), scoped),
        });
        Row {
            node: blank(format!("{token}v{index}")),
            class: iri(sh("ValidationResult")),
            focus: r.focus_node,
            path,
            value: r.value,
            messages,
            severity: iri(r.severity),
            shape: scoped(r.source_shape),
            constraint: r.source_constraint.map(scoped),
            component: iri(r.source_component),
        }
    }

    fn cells(&self, property: Property) -> &[Term] {
        use std::slice::from_ref;
        match property {
            Property::Result => from_ref(&self.node),
            Property::Type => from_ref(&self.class),
            Property::Focus => from_ref(&self.focus),
            Property::Path => self.path.as_slice(),
            Property::Value => self.value.as_slice(),
            Property::Message => &self.messages,
            Property::Severity => from_ref(&self.severity),
            Property::Shape => from_ref(&self.shape),
            Property::Constraint => self.constraint.as_slice(),
            Property::Component => from_ref(&self.component),
        }
    }

    /// Appends one row, cut to `width`, for each way `patterns` match this result.
    fn expand(
        &self,
        patterns: &[(Property, Object)],
        row: &mut Vec<Option<Term>>,
        width: usize,
        out: &mut Vec<Vec<Option<Term>>>,
    ) {
        let Some(((property, object), rest)) = patterns.split_first() else {
            out.push(row[..width].to_vec());
            return;
        };
        let cells = self.cells(*property);
        match object {
            Object::Equals(term) => {
                if cells.contains(term) {
                    self.expand(rest, row, width, out);
                }
            }
            Object::Column { required, .. } if cells.is_empty() => {
                if !required {
                    self.expand(rest, row, width, out);
                }
            }
            Object::Column { index, .. } => {
                for cell in cells {
                    match &row[*index] {
                        Some(bound) if bound != cell => {}
                        Some(_) => self.expand(rest, row, width, out),
                        None => {
                            row[*index] = Some(cell.clone());
                            self.expand(rest, row, width, out);
                            row[*index] = None;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_engine::{query, with_local_services};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    /// Every engine worker waits for the results while the shapes' own queries need
    /// workers.
    #[test]
    fn concurrent_calls_validate_once_and_do_not_deadlock() {
        let text: String = (0..52_000)
            .map(|i| format!("<urn:n{i}> <urn:p> {i} .\n"))
            .collect();
        let data = Arc::new(Graph::load_str(&text, "turtle").unwrap());
        let constraint = r#"sh:sparql [ sh:select "SELECT $this { ?s <urn:p> ?x
            BIND(CONCAT(STR(?x), STR(?s)) AS ?y) FILTER(CONTAINS(?y, '51999')) }" ]"#
            .replace("\n", " ");
        let shapes = Graph::load_str(
            &format!(
                "@prefix sh: <http://www.w3.org/ns/shacl#> .
                <urn:S> sh:targetNode <urn:n1> ; {constraint} ; {constraint} ; {constraint} ."
            ),
            "turtle",
        )
        .unwrap();
        let service = ValidateService::new(data.clone()).with_shapes(Arc::new(shapes));
        let runs = service.runs.clone();
        let mut services = LocalServiceRegistry::new();
        service.register(&mut services);
        let (done, finished) = std::sync::mpsc::channel();
        let started = runs.clone();
        std::thread::spawn(move || {
            let rows = || {
                with_local_services(&services, || {
                    query(
                        &data,
                        "PREFIX sh: <http://www.w3.org/ns/shacl#> SELECT ?f {
                        SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f } }",
                    )
                })
                .unwrap()
                .rows
                .len()
            };
            let mut all = std::thread::scope(|s| {
                let first = s.spawn(rows);
                while started.load(Ordering::Relaxed) == 0 {
                    std::thread::yield_now();
                }
                let mut all = rayon::broadcast(|_| rows());
                all.push(first.join().unwrap());
                all
            });
            all.dedup();
            done.send(all).unwrap();
        });
        let all = finished.recv_timeout(Duration::from_secs(120));
        assert_eq!(all.expect("the calls deadlocked"), [3]);
        assert_eq!(runs.load(Ordering::Relaxed), 1);
    }
}

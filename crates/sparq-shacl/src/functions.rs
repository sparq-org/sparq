//! Query-local SHACL function definitions and processing failures.
use crate::limits::Limits;
use crate::model::sh;
use crate::parameters::is_optional;
use crate::report::SeverityPolicy;
use crate::view::GraphView;
use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::{FunctionRegistry, PreparedQuery, QueryResult};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

pub(crate) const BLANK: &str = "urn:sparq:shacl:prebound-blank";
const SHNEX: &str = "http://www.w3.org/ns/shacl-node-expr#";

struct Context {
    source: Arc<Graph>,
    sub_class_of_in_shapes_graph: bool,
    severity: SeverityPolicy,
    limits: Limits,
    graph_name: Term,
    messages: rustc_hash::FxHashMap<Term, Vec<Term>>,
    data: Option<Arc<Graph>>,
    dataset: std::sync::OnceLock<Arc<Graph>>,
    registry: std::sync::OnceLock<FunctionRegistry>,
    failures: std::sync::Mutex<Vec<Term>>,
    model: std::sync::OnceLock<Arc<crate::ShapesModel>>,
    #[cfg(feature = "shacl-af")]
    derived: crate::derived::Memo,
}
thread_local! {
    static BINDING_TOKEN: String = oxrdf::BlankNode::default().as_str().to_string();
    static FUNCTION_DEPTH: Cell<usize> = const { Cell::new(0) };
    static CONTEXT: RefCell<Vec<Arc<Context>>> = const { RefCell::new(Vec::new()) };
    static FAILURE_SCOPES: RefCell<Vec<Vec<Term>>> = const { RefCell::new(Vec::new()) };
    #[cfg(test)]
    static BUILD_COUNTS: Cell<[u64; 4]> = const { Cell::new([0; 4]) };
}

// Counts the registry, shapes dataset, caller-data forks and cached-data forks.
#[cfg(test)]
fn bump_build(index: usize) {
    BUILD_COUNTS.with(|c| {
        let mut counts = c.get();
        counts[index] += 1;
        c.set(counts);
    });
}

#[cfg(test)]
fn build_counts() -> [u64; 4] {
    BUILD_COUNTS.with(Cell::get)
}

fn fork_data(data: &Graph) -> Graph {
    #[cfg(test)]
    bump_build(2);
    data.fork()
}

fn with_context<T>(context: &Arc<Context>, f: impl FnOnce() -> T) -> T {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            CONTEXT.with(|c| {
                c.borrow_mut().pop();
            });
        }
    }
    CONTEXT.with(|c| c.borrow_mut().push(context.clone()));
    let _guard = Guard;
    context.limits.scope(f)
}

/// The limits of the enclosing validation, also on an engine worker thread.
pub(crate) fn limits() -> Limits {
    Limits::current()
}

pub(crate) fn with_validation<T>(
    data: &Graph,
    shapes: &crate::ShapesModel,
    severity: SeverityPolicy,
    f: impl FnOnce() -> T,
) -> (T, Vec<Term>) {
    let source = Arc::new(shapes.source.fork());
    let functions = GraphView::new(&source)
        .instances_of(&NamedNode::new_unchecked(sh("ListParameterExpressionFunction")).into());
    let mut messages: rustc_hash::FxHashMap<Term, Vec<Term>> = Default::default();
    for [node, _, message] in GraphView::new(&source).triples(None, Some(&sh("message")), None) {
        messages.entry(node).or_default().push(message);
    }
    let context = Arc::new(Context {
        source,
        sub_class_of_in_shapes_graph: shapes.sub_class_of_in_shapes_graph,
        severity,
        limits: limits(),
        messages,
        graph_name: oxrdf::BlankNode::default().into(),
        data: (!functions.is_empty()).then(|| Arc::new(fork_data(data))),
        dataset: std::sync::OnceLock::new(),
        registry: std::sync::OnceLock::new(),
        failures: std::sync::Mutex::new(Vec::new()),
        model: std::sync::OnceLock::new(),
        #[cfg(feature = "shacl-af")]
        derived: Default::default(),
    });
    let registry = build_registry(Some(&context), functions);
    context.registry.set(registry).ok().unwrap();
    let result = with_context(&context, || {
        sparq_engine::with_functions(context.registry.get().unwrap(), f)
    });
    let failures = std::mem::take(&mut *context.failures.lock().unwrap());
    (result, failures)
}

pub(crate) fn record_failure(node: &Term) {
    let captured = FAILURE_SCOPES.with(|scopes| {
        if let Some(failures) = scopes.borrow_mut().last_mut() {
            failures.push(node.clone());
            true
        } else {
            false
        }
    });
    if !captured {
        CONTEXT.with(|c| {
            if let Some(ctx) = c.borrow().last() {
                ctx.failures.lock().unwrap().push(node.clone());
            }
        });
    }
}

// Count only failures visible to this evaluator. Nested expression scopes may
// consume their failures before returning to the enclosing validation.
pub(crate) fn failure_count() -> usize {
    FAILURE_SCOPES
        .with(|scopes| scopes.borrow().last().map(Vec::len))
        .unwrap_or_else(|| {
            CONTEXT.with(|contexts| {
                contexts
                    .borrow()
                    .last()
                    .map_or(0, |ctx| ctx.failures.lock().unwrap().len())
            })
        })
}

pub(crate) fn capture_failures<T>(f: impl FnOnce() -> T) -> (T, Vec<Term>) {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            FAILURE_SCOPES.with(|scopes| {
                scopes.borrow_mut().pop();
            });
        }
    }
    FAILURE_SCOPES.with(|scopes| scopes.borrow_mut().push(Vec::new()));
    let _guard = Guard;
    let result = f();
    let failures =
        FAILURE_SCOPES.with(|scopes| std::mem::take(scopes.borrow_mut().last_mut().unwrap()));
    (result, failures)
}

/// Why a computation fails that needs one of the recorded failures.
pub(crate) const FAILED: &str = "Shape validation failed";

pub(crate) fn check_failures<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    let (result, failures) = capture_failures(f);
    if failures.is_empty() {
        Ok(result)
    } else {
        Err(FAILED.into())
    }
}

pub(crate) fn messages(node: &Term) -> Vec<Term> {
    CONTEXT.with(|c| {
        c.borrow()
            .last()
            .and_then(|ctx| ctx.messages.get(node).cloned())
            .unwrap_or_default()
    })
}

/// Passes what the enclosing validation has derived so far.
#[cfg(feature = "shacl-af")]
pub(crate) fn with_derived<T>(f: impl FnOnce(&crate::derived::Memo) -> T) -> Option<T> {
    let context = CONTEXT.with(|c| c.borrow().last().cloned());
    context.map(|ctx| f(&ctx.derived))
}

pub(crate) fn shapes_graph() -> Option<Term> {
    CONTEXT.with(|c| c.borrow().last().map(|ctx| ctx.graph_name.clone()))
}

fn with_dataset<T>(data: &Graph, shapes_graph: bool, f: impl FnOnce(&Graph) -> T) -> T {
    if !shapes_graph && CONTEXT.with(|c| !c.borrow().is_empty()) {
        return f(data);
    }
    let context = CONTEXT.with(|c| c.borrow().last().cloned());
    if let Some(ctx) = context {
        if shapes_graph {
            let dataset = ctx.dataset.get_or_init(|| {
                #[cfg(test)]
                bump_build(1);
                let mut dataset = if let Some(snapshot) = &ctx.data {
                    #[cfg(test)]
                    bump_build(3);
                    snapshot.fork()
                } else {
                    fork_data(data)
                };
                dataset
                    .add_named(ctx.graph_name.clone(), ctx.source.fork())
                    .expect("fresh shapes graph name");
                Arc::new(dataset)
            });
            f(dataset)
        } else {
            f(data)
        }
    } else {
        // Internal pre-binding unit tests also run outside a validation context.
        sparq_engine::with_functions(&build_registry(None, Vec::new()), || f(data))
    }
}

pub(crate) fn query(
    data: &Graph,
    query: &PreparedQuery,
    shapes_graph: bool,
) -> Result<QueryResult, String> {
    with_dataset(data, shapes_graph, |data| limits().query(data, query))
}

pub(crate) fn ask(data: &Graph, query: &PreparedQuery, shapes_graph: bool) -> Result<bool, String> {
    with_dataset(data, shapes_graph, |data| limits().ask(data, query))
}

#[cfg(feature = "sparql-rl")]
pub(crate) fn with_rule_bindings<T>(f: impl FnOnce() -> T) -> T {
    sparq_engine::with_functions(&build_registry(None, Vec::new()), f)
}

pub(crate) fn binding_token() -> String {
    BINDING_TOKEN.with(Clone::clone)
}

fn build_registry(context: Option<&Arc<Context>>, functions: Vec<Term>) -> FunctionRegistry {
    #[cfg(test)]
    bump_build(0);
    let mut registry = FunctionRegistry::new();
    let token = binding_token();
    registry.register(BLANK, move |args| match args {
        [Term::Literal(l), Term::Literal(key)] if key.value() == token => {
            oxrdf::BlankNode::new(l.value())
                .map(Term::BlankNode)
                .map_err(|e| e.to_string())
        }
        _ => Err("Invalid pre-bound blank node".into()),
    });
    if let Some(context) = context {
        for function in functions {
            let Term::NamedNode(iri) = &function else {
                continue;
            };
            // The engine resolves its built-ins before consulting this registry.
            if iri.as_str() == BLANK {
                continue;
            }
            let parsed_body = std::sync::OnceLock::new();
            let context = Arc::downgrade(context);
            registry.register(iri.as_str().to_string(), move |args| {
                struct DepthGuard;
                impl Drop for DepthGuard {
                    fn drop(&mut self) {
                        FUNCTION_DEPTH.with(|d| d.set(d.get() - 1));
                    }
                }
                if FUNCTION_DEPTH.with(|d| d.get() >= 8) {
                    return Err("Recursive custom function".into());
                }
                FUNCTION_DEPTH.with(|d| d.set(d.get() + 1));
                let _guard = DepthGuard;
                if args.iter().any(|a| matches!(a, Term::BlankNode(_))) {
                    return Err("Blank nodes are not constant node expressions".into());
                }
                let context = context.upgrade().ok_or("Function outside validation")?;
                let shapes = GraphView::new(&context.source);
                let parameters = shapes.objects(&function, &sh("parameter"));
                for p in parameters {
                    let index = shapes.object(&p, &sh("path")).and_then(|t| match t {
                        Term::NamedNode(n) => n.as_str().strip_prefix(&format!("{SHNEX}arg")).and_then(|s| s.parse::<usize>().ok()),
                        _ => None,
                    });
                    if !is_optional(&shapes, &p) && index.is_some_and(|i| i >= args.len()) {
                        return Err("Missing mandatory function argument".into());
                    }
                }
                let body = shapes.object(&function, &sh("bodyExpression")).ok_or("Missing function body")?;
                let result = with_context(&context, || {
                    let model = context.model.get_or_init(|| {
                        let model = crate::ShapesModel::parse_as(&context.source, context.severity);
                        let more_classes = context.sub_class_of_in_shapes_graph;
                        Arc::new(model.with_sub_class_of_in_shapes_graph(more_classes))
                    });
                    let parsed = parsed_body.get_or_init(|| crate::node_expr::parse_node_expr(&shapes, model, &body));
                    crate::node_expr::eval_function_body(
                        model,
                        context.data.as_ref().unwrap(),
                        parsed.as_ref().ok_or("Invalid function body")?,
                        &function,
                        args,
                        context.severity,
                    )
                })?;
                match result.as_slice() {
                    [one] => Ok(one.clone()),
                    _ => Err("A custom SPARQL function must return exactly one node".into()),
                }
            });
        }
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ShapesModel;

    #[cfg(feature = "query-budget")]
    #[test]
    fn worker_function_query_stops_the_callers_validation() {
        let data = Graph::load_str("<urn:a> <urn:p> 1, 2 .", "turtle").unwrap();
        let shapes = Graph::load_str(
            r#"@prefix sh: <http://www.w3.org/ns/shacl#> .
               <urn:read> a sh:ListParameterExpressionFunction ;
                 sh:bodyExpression [ sh:select "SELECT ?x { ?s ?p ?x }" ] ."#,
            "turtle",
        )
        .unwrap();
        let budget = sparq_engine::QueryBudget {
            max_rows: Some(1),
            ..Default::default()
        };
        let model = ShapesModel::parse(&shapes);
        let result = crate::with_query_budget(budget, |_| {
            with_validation(&data, &model, SeverityPolicy::Shacl12, || {
                // Dispatch the registered function on a fresh thread, independent
                // of how many workers the engine chooses for a small query.
                let registry = CONTEXT
                    .with_borrow(|stack| stack.last().unwrap().registry.get().unwrap().clone());
                std::thread::scope(|s| {
                    s.spawn(|| {
                        let _ = sparq_engine::query_with_functions(
                            &data,
                            "SELECT (<urn:read>() AS ?x) WHERE {}",
                            &registry,
                        )
                        .unwrap();
                    });
                });
            });
        });
        assert_eq!(result.unwrap_err(), "query budget exceeded (max-rows)");
    }

    #[test]
    fn a_context_ends_with_its_validation() {
        let data = Graph::new();
        let inside = || shapes_graph().is_some();
        assert!(!inside());
        let model = ShapesModel::parse(&data);
        let ((), _) = with_validation(&data, &model, SeverityPolicy::Shacl12, || {
            let outer = shapes_graph();
            assert!(outer.is_some());
            let (inner, _) = with_validation(&data, &model, SeverityPolicy::Shacl12, shapes_graph);
            assert_ne!(inner, outer);
            assert_eq!(shapes_graph(), outer);
        });
        assert!(!inside());
    }

    /// The function that binds blank nodes takes a key, which a query can't know.
    #[test]
    fn the_key_for_blank_nodes_is_different_on_every_thread() {
        let here = binding_token();
        assert_eq!(here, binding_token());
        let there = std::thread::spawn(binding_token).join().unwrap();
        assert_ne!(here, there);
        assert!(here.len() > 8 && there.len() > 8);
    }

    #[test]
    #[cfg(feature = "shacl-af")]
    fn legacy_rules_build_one_function_context_per_pass() {
        let targets = (0..40)
            .map(|i| format!("<urn:n{i}>"))
            .collect::<Vec<_>>()
            .join(", ");
        let shapes = Graph::load_str(&format!(r#"
            @prefix sh: <http://www.w3.org/ns/shacl#> .
            @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
            <urn:echo> a sh:ListParameterExpressionFunction; sh:bodyExpression [shnex:arg 0] .
            <urn:S> sh:targetNode {targets}; sh:rule [a sh:TripleRule; sh:subject sh:this;
                sh:predicate <urn:result>; sh:object [sh:select "SELECT (<urn:echo>(7) AS ?v) WHERE {{}}"]] .
        "#), "turtle").unwrap();
        let before = build_counts();
        let inference = crate::apply_rules(&Graph::new(), &shapes);
        assert_eq!(inference.triples.len(), 40);
        assert_eq!(inference.iterations, 2);
        let after = build_counts();
        assert_eq!(
            std::array::from_fn::<_, 4, _>(|i| after[i] - before[i]),
            [2, 0, 2, 0]
        );
    }

    #[test]
    fn nested_expression_failures_can_be_handled_without_changing_validation_failures() {
        let data = Graph::new();
        let node = NamedNode::new_unchecked("urn:failure").into();
        let model = ShapesModel::parse(&data);
        let (_, failures) = with_validation(&data, &model, SeverityPolicy::Shacl12, || {
            record_failure(&node);
            assert_eq!(check_failures(|| 7).unwrap(), 7);
            assert!(check_failures(|| record_failure(&node)).is_err());
            assert_eq!(
                check_failures(|| {
                    assert!(check_failures(|| record_failure(&node)).is_err());
                    42
                })
                .unwrap(),
                42
            );
        });
        assert_eq!(failures, vec![node]);
    }

    #[test]
    fn validation_builds_once_for_many_per_focus_queries() {
        let mut data = String::new();
        for i in 0..48 {
            data.push_str(&format!("<urn:n{i}> <urn:p> {i} .\n"));
        }
        // Keep the caller's graph flat: freezing it would conceal repeated copies.
        let data = Graph::load_str(&data, "turtle").unwrap();
        for (body, functions, expected) in [
            ("$this <urn:p> ?v", "", [1, 0, 0, 0]),
            ("GRAPH $shapesGraph { ?s ?p ?o }", "", [1, 1, 1, 0]),
            ("FILTER(<urn:identity>(1) = 1)",
             "<urn:identity> a sh:ListParameterExpressionFunction; sh:bodyExpression [shnex:arg 0] .", [1, 0, 1, 0]),
            ("GRAPH $shapesGraph { ?s ?p ?o } FILTER(<urn:identity>(1) = 1)",
             "<urn:identity> a sh:ListParameterExpressionFunction; sh:bodyExpression [shnex:arg 0] .", [1, 1, 1, 1]),
            ("FILTER(<urn:nested>(1) = 1)",
             "<urn:nested> a sh:ListParameterExpressionFunction; sh:bodyExpression [sh:select \"SELECT ?arg0 WHERE {}\"] .", [1, 0, 1, 0]),
        ] {
            let shapes = Graph::load_str(&format!(r#"
                @prefix sh: <http://www.w3.org/ns/shacl#> .
                @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
                <urn:S> sh:targetSubjectsOf <urn:p>; sh:sparql [sh:select """
                    SELECT $this WHERE {{ {body} }} LIMIT 1
                """] . {functions}
            "#), "turtle").unwrap();
            let model = crate::ShapesModel::parse(&shapes);
            for _ in 0..2 {
                let before = build_counts();
                let queries = crate::sparql::exec_count();
                let report = crate::validate_with_model(&data, &model);
                assert_eq!(report.results.len(), 48, "{body}");
                assert_eq!(crate::sparql::exec_count() - queries, 48, "per-focus path must run");
                let after = build_counts();
                let delta: [u64; 4] = std::array::from_fn(|i| after[i] - before[i]);
                assert_eq!(delta, expected, "{body}");
            }
        }
    }
    #[test]
    fn component_validators_reuse_the_validation_registry() {
        let mut text = String::new();
        for i in 0..48 {
            text.push_str(&format!("<urn:n{i}> <urn:p> {i} .\n"));
        }
        let data = Graph::load_str(&text, "turtle").unwrap();
        for validator in [
            "sh:select \"SELECT $this WHERE {FILTER(<urn:identity>(1) = 1)}\"",
            "sh:ask \"ASK {FILTER(<urn:identity>(1) != 1)}\"",
        ] {
            let shapes = Graph::load_str(&format!(r#"
                @prefix sh: <http://www.w3.org/ns/shacl#> .
                @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
                <urn:identity> a sh:ListParameterExpressionFunction; sh:bodyExpression [shnex:arg 0] .
                <urn:C> a sh:ConstraintComponent; sh:parameter [sh:path <urn:parameter>];
                    sh:validator [{validator}] .
                <urn:S> sh:targetSubjectsOf <urn:p>; <urn:parameter> true .
            "#), "turtle").unwrap();
            let before = build_counts();
            let report = crate::validate(&data, &shapes);
            assert_eq!(report.results.len(), 48, "{validator}");
            let after = build_counts();
            assert_eq!(
                std::array::from_fn::<_, 4, _>(|i| after[i] - before[i]),
                [1, 0, 1, 0]
            );
        }
    }
}

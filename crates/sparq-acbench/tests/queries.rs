//! The queries of the generators against an independent SPARQL engine.
//!
//! Each fixture says which rows its query has for one agent under one access model. Here
//! Oxigraph answers the query over the generated data, without the graphs that the oracle
//! denies to the agent, and both must have the same rows.

use std::collections::BTreeSet;

use oxigraph::io::RdfFormat;
use oxigraph::model::{NamedNode, Quad};
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use sparq_acbench::{
    consortium, financial, oracle_acp, oracle_odrl, oracle_wac, personal, project_mgmt, AcModel,
    AccessMode, ConstraintComplexity, Decision, GenParams, GroupMemberships, IntentRow, QueryClass,
    QueryFixture, Request,
};

/// What the queries of one use case are about.
struct Corpus {
    name: &'static str,
    data: Vec<String>,
    intents: Vec<IntentRow>,
    groups: GroupMemberships,
    queries: Vec<QueryFixture>,
}

/// All four use cases with these parameters.
fn corpora(params: &GenParams) -> Vec<Corpus> {
    macro_rules! corpus {
        ($module:ident) => {{
            let ds = $module::generate(params);
            Corpus {
                name: stringify!($module),
                data: ds.data_nquads,
                intents: ds.intents,
                groups: ds.group_memberships,
                queries: ds.queries,
            }
        }};
    }
    vec![
        corpus!(personal),
        corpus!(project_mgmt),
        corpus!(financial),
        corpus!(consortium),
    ]
}

/// Parameters that lead to different answers.
fn parameter_sets() -> Vec<GenParams> {
    let smoke = GenParams::smoke();
    let mut larger = GenParams::smoke();
    larger.sf = 2;
    larger.seed = 7;
    larger.container_depth = 1;
    let mut constrained = GenParams::smoke();
    constrained.seed = 1337;
    constrained.constraint_complexity = ConstraintComplexity::Compound;
    let mut unconstrained = GenParams::smoke();
    unconstrained.policies_per_resource = 3;
    unconstrained.constraint_complexity = ConstraintComplexity::None;
    vec![smoke, larger, constrained, unconstrained]
}

impl Corpus {
    /// The oracle's word on whether the agent of `query` may read `resource`.
    fn may_read(&self, query: &QueryFixture, resource: &str) -> bool {
        let request = Request {
            agent: query.agent.clone(),
            client: None,
            resource: resource.to_owned(),
            mode: AccessMode::read_only(),
        };
        let oracle = match query.model {
            AcModel::Wac => oracle_wac,
            AcModel::Acp => oracle_acp,
            AcModel::Odrl => oracle_odrl,
        };
        oracle(&request, &self.intents, &self.groups) == Decision::Allow
    }

    /// The rows that Oxigraph has for `query` over the graphs that `readable` accepts.
    fn rows(&self, query: &QueryFixture, readable: impl Fn(&str) -> bool) -> Vec<String> {
        let store = Store::new().unwrap();
        store
            .load_from_reader(RdfFormat::NQuads, self.data.join("\n").as_bytes())
            .unwrap();
        for graph in store.named_graphs().map(Result::unwrap).collect::<Vec<_>>() {
            let name = NamedNode::new(graph.to_string().trim_matches(['<', '>'])).unwrap();
            if !readable(name.as_str()) {
                store.remove_named_graph(&name).unwrap();
            }
        }
        let mut prepared = SparqlEvaluator::new().parse_query(&query.sparql).unwrap();
        prepared.dataset_mut().set_default_graph_as_union();
        let QueryResults::Solutions(solutions) = prepared.on_store(&store).execute().unwrap()
        else {
            panic!("{} is not a SELECT query", query.sparql);
        };
        let mut rows: Vec<String> = solutions
            .map(|solution| {
                let values: Vec<String> = solution
                    .unwrap()
                    .values()
                    .iter()
                    .map(|value| value.as_ref().expect("no variable is unbound").to_string())
                    .collect();
                values.join(" ")
            })
            .collect();
        rows.sort();
        rows
    }
}

#[test]
fn an_independent_engine_finds_the_rows_that_each_fixture_expects() {
    for params in parameter_sets() {
        for corpus in corpora(&params) {
            for query in &corpus.queries {
                let rows = corpus.rows(query, |graph| corpus.may_read(query, graph));
                assert_eq!(
                    rows, query.expected_rows,
                    "{} for {:?}, seed {}: {}",
                    corpus.name, query.model, params.seed, query.sparql
                );
            }
        }
    }
}

/// Every use case asks each class of query under each model.
#[test]
fn every_use_case_has_four_queries_for_each_model() {
    for params in parameter_sets() {
        for corpus in corpora(&params) {
            for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
                let classes: Vec<&QueryClass> = corpus
                    .queries
                    .iter()
                    .filter(|query| query.model == model)
                    .map(|query| &query.class)
                    .collect();
                assert_eq!(
                    classes,
                    [
                        &QueryClass::Point,
                        &QueryClass::Scan,
                        &QueryClass::Join,
                        &QueryClass::Aggregate
                    ],
                    "{} for {model:?}",
                    corpus.name
                );
            }
        }
    }
}

/// An engine that ignores the policies must not pass: in every use case, access control takes
/// rows away from a scan, a join and a count. Nor must one that denies everything.
#[test]
fn access_control_changes_the_answers() {
    for corpus in corpora(&GenParams::smoke()) {
        for class in [QueryClass::Scan, QueryClass::Join, QueryClass::Aggregate] {
            let of_class = || corpus.queries.iter().filter(|query| query.class == class);
            assert!(
                of_class().any(|query| corpus.rows(query, |_| true) != query.expected_rows),
                "{}: {class:?} has the same rows without access control",
                corpus.name
            );
            assert!(
                of_class().any(|query| corpus.rows(query, |_| false) != query.expected_rows),
                "{}: {class:?} has no rows for anybody",
                corpus.name
            );
        }
    }
}

/// In every use case there are parameters under which the models don't count the same.
#[test]
fn the_models_disagree_on_a_count() {
    let mut disagree = BTreeSet::new();
    for params in parameter_sets() {
        for corpus in corpora(&params) {
            let counts: BTreeSet<&Vec<String>> = corpus
                .queries
                .iter()
                .filter(|query| query.class == QueryClass::Aggregate)
                .map(|query| &query.expected_rows)
                .collect();
            if counts.len() > 1 {
                disagree.insert(corpus.name);
            }
        }
    }
    assert_eq!(disagree.len(), 4, "only {disagree:?}");
}

/// Who may read a resource decides who sees the statements about it, so each of them is in
/// the graph of its subject.
#[test]
fn every_statement_is_in_the_graph_of_its_subject() {
    for corpus in corpora(&GenParams::smoke()) {
        let quads: Vec<Quad> = oxigraph::io::RdfParser::from_format(RdfFormat::NQuads)
            .for_slice(corpus.data.join("\n").as_bytes())
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(quads.len(), corpus.data.len(), "{}", corpus.name);
        for quad in quads {
            assert_eq!(quad.subject.to_string(), quad.graph_name.to_string());
        }
    }
}

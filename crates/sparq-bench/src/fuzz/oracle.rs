//! Reference engines expose only neutral, fully materialized answers.

use oxigraph::io::{RdfFormat, RdfParser};
use oxigraph::sparql::{QueryEvaluationError, QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use sparq_difftest::answer::{Answer, Table};

use super::Case;
use crate::neutral::{neutral_solution, neutral_triple};

pub(super) trait Oracle {
    fn name(&self) -> &'static str;
    fn eval_case(&mut self, case: &Case) -> Evaluation;
    #[cfg(test)]
    fn eval(&mut self, data: &str, query: &str) -> Evaluation {
        self.eval_case(&Case {
            data: data.into(),
            query: query.into(),
            oxigraph: None,
            jena: None,
            named: None,
        })
    }
    fn exhausted(&self) -> bool {
        false
    }
}

pub(super) type Evaluation = Result<Answer, OracleError>;

#[derive(Debug)]
pub(super) enum OracleError {
    Unsupported(String),
    Failed(String),
}

impl OracleError {
    pub(super) fn failed(error: impl std::fmt::Display) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<QueryEvaluationError> for OracleError {
    fn from(error: QueryEvaluationError) -> Self {
        match error {
            QueryEvaluationError::UnsupportedCustomFunction(_)
            | QueryEvaluationError::UnsupportedCustomFunctionArity { .. }
            | QueryEvaluationError::UnsupportedService(_) => Self::Unsupported(error.to_string()),
            _ => Self::failed(error),
        }
    }
}

pub(super) struct Oxigraph;

impl Oracle for Oxigraph {
    fn name(&self) -> &'static str {
        "oxigraph"
    }

    fn eval_case(&mut self, case: &Case) -> Evaluation {
        let store = Self::store(&case.data, case.named).map_err(OracleError::Failed)?;
        Self::query(&store, case.oxi_query())
    }
}

impl Oxigraph {
    pub(super) fn store(data: &str, named: Option<&str>) -> Result<Store, String> {
        let mut parser = RdfParser::from_format(RdfFormat::Turtle);
        if let Some(iri) = named {
            parser =
                parser.with_default_graph(oxrdf::NamedNode::new(iri).map_err(|e| e.to_string())?);
        }
        let store = Store::new().map_err(|e| e.to_string())?;
        store
            .load_from_reader(parser, data.as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(store)
    }

    // Replay also records raw terms, before neutralisation.
    pub(super) fn execute<'a>(
        store: &'a Store,
        query: &str,
    ) -> Result<QueryResults<'a>, OracleError> {
        let prepared = SparqlEvaluator::new()
            .parse_query(query)
            .map_err(|e| OracleError::Unsupported(e.to_string()))?;
        Ok(prepared.on_store(store).execute()?)
    }

    pub(super) fn query(store: &Store, query: &str) -> Evaluation {
        Ok(match Self::execute(store, query)? {
            QueryResults::Solutions(solutions) => {
                let vars = solutions
                    .variables()
                    .iter()
                    .map(|v| v.as_str().into())
                    .collect();
                let mut rows = Vec::new();
                for row in solutions {
                    rows.push(neutral_solution(row?.iter().map(|(v, t)| (v.as_str(), t))));
                }
                Answer::Solutions(Table { vars, rows })
            }
            QueryResults::Boolean(b) => Answer::Boolean(b),
            QueryResults::Graph(triples) => {
                let mut graph = Vec::new();
                for t in triples {
                    graph.push(neutral_triple(&t?));
                }
                Answer::Graph(graph)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oxigraph_uses_the_requested_query_and_named_graph() {
        let case = Case {
            data: crate::fuzz::generate(0, "bgp").data,
            query: "ASK { ?s ?p ?o }".into(),
            jena: None,
            oxigraph: Some(
                "ASK { GRAPH <urn:paths> { ?s ?p ?o } FILTER NOT EXISTS { ?s ?p ?o } }".into(),
            ),
            named: Some("urn:paths"),
        };
        assert!(matches!(
            Oxigraph.eval_case(&case),
            Ok(Answer::Boolean(true))
        ));
    }

    #[test]
    fn oxigraph_distinguishes_query_rejection_from_load_failure() {
        let mut oracle = Oxigraph;
        assert!(matches!(
            oracle.eval("", "SELECT {"),
            Err(OracleError::Unsupported(_))
        ));
        assert!(matches!(
            oracle.eval("bad turtle", "ASK {}"),
            Err(OracleError::Failed(_))
        ));
        let answer = oracle
            .eval("", "SELECT ?x WHERE { OPTIONAL { ?x ?p ?o } }")
            .unwrap();
        let Answer::Solutions(t) = answer else {
            panic!("expected a table")
        };
        assert_eq!(t.vars, ["x"]);
        assert_eq!(t.rows.len(), 1);
        assert!(t.rows[0].is_empty());
    }
}

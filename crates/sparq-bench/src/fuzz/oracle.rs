//! Reference engines expose only neutral, fully materialized answers.

use oxigraph::sparql::{QueryEvaluationError, QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use sparq_difftest::answer::{Answer, Table};

use crate::neutral::{neutral_solution, neutral_triple};

pub(super) trait Oracle {
    fn name(&self) -> &'static str;
    fn eval(&mut self, data: &str, query: &str) -> Evaluation;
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

    fn eval(&mut self, data: &str, query: &str) -> Evaluation {
        let store = Store::new().map_err(OracleError::failed)?;
        store
            .load_from_reader(oxigraph::io::RdfFormat::TriG, data.as_bytes())
            .map_err(OracleError::failed)?;
        Self::query(&store, query)
    }
}

impl Oxigraph {
    // Replay also records raw terms, before neutralisation.
    pub(super) fn execute<'a>(
        store: &'a Store,
        query: &str,
    ) -> Result<QueryResults<'a>, OracleError> {
        // The optimizer of Oxigraph 0.5 gives wrong answers for some nested patterns. Without
        // it, a join compares all pairs of rows, which takes too long for the data of `large`.
        let mut evaluator = SparqlEvaluator::new();
        if store.iter().nth(1200).is_none() {
            evaluator = evaluator.without_optimizations();
        }
        let prepared = evaluator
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

    /// Its optimizer moves the first test into the subquery and gives no row for the second query.
    /// The third reads a named graph.
    #[test]
    fn oxigraph_runs_queries_as_they_are_written() {
        let data = "@prefix ex: <http://ex/> . ex:n1 ex:age 1 . GRAPH ex:g { ex:n1 ex:age 2 }";
        for (query, rows) in [
            (
                "SELECT * { { SELECT ?x { ?x <http://ex/age> ?a } } FILTER(?a > 0) }",
                0,
            ),
            (
                "SELECT (COUNT(*) AS ?n) { ?x <http://ex/age> ?a FILTER(!bound(?a)) }",
                1,
            ),
            ("SELECT * { GRAPH ?g { ?x <http://ex/age> 2 } }", 1),
        ] {
            let Ok(Answer::Solutions(table)) = Oxigraph.eval(data, query) else {
                panic!("{query}");
            };
            assert_eq!(table.rows.len(), rows, "{query}");
        }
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

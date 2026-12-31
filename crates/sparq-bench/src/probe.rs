//! One query through both engines, compared by value: `sparq-bench diff`, and the check that
//! goes with the timings of the default command.

use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use sparq_core::Graph;
use sparq_difftest::answer::{Answer, Compared, Table};
use spargebra::algebra::{Expression, GraphPattern, OrderExpression};
use spargebra::{Query, SparqlParser};

use crate::neutral::{neutral_solution, neutral_triple};

/// `sparq-bench diff <data.ttl> <query>`: what both engines answer, and whether they agree.
pub(crate) fn diff(data: &str, query: &str) -> Result<(String, bool), String> {
    let g = Graph::load_str(data, "turtle").map_err(|e| format!("sparq cannot load it: {e}"))?;
    let store = Store::new().map_err(|e| e.to_string())?;
    store
        .load_from_reader(oxigraph::io::RdfFormat::Turtle, data.as_bytes())
        .map_err(|e| format!("oxigraph cannot load it: {e}"))?;
    let (sparq, oxi) = (sparq_answer(&g, query), oxigraph_answer(&store, query));
    let mut line = format!("sparq={}", shown(&sparq));
    let mut verdict = agree(query, &sparq, &oxi);
    if let Ok(Answer::Solutions(table)) = &sparq {
        let count = sparq_engine::count(&g, query);
        line += &match &count {
            Ok(n) => format!(" sparq_count={n}"),
            Err(e) => format!(" sparq_count=ERROR({e})"),
        };
        if count != Ok(table.rows.len()) {
            verdict = verdict.and(Err("sparq counts other rows than it returns".into()));
        }
    }
    line += &format!(" oxi={} match={}", shown(&oxi), verdict.is_ok());
    Ok(match verdict {
        Ok(None) => (line, true),
        Ok(Some(note)) => (format!("{line} ({note})"), true),
        Err(why) => (format!("{line}\n{why}"), false),
    })
}

/// Whether both engines give the same answer, with a note if that says little.
pub(crate) fn compare(g: &Graph, store: &Store, query: &str) -> Result<Option<String>, String> {
    agree(
        query,
        &sparq_answer(g, query),
        &oxigraph_answer(store, query),
    )
}

fn agree(
    query: &str,
    sparq: &Result<Answer, String>,
    oxi: &Result<Answer, String>,
) -> Result<Option<String>, String> {
    match (sparq, oxi) {
        (Ok(a), Ok(b)) => {
            let (order, window) = order_and_window(query);
            Ok(match a.compare(b, &order, window)? {
                Compared::SkippedRowChoice => Some(
                    "LIMIT leaves the choice of rows open: only their number is compared".into(),
                ),
                Compared::TriageIso(why) => Some(format!("blank nodes not compared: {why}")),
                _ => None,
            })
        }
        (Err(_), Err(_)) => Ok(Some("both refuse the query".into())),
        _ => Err("only one engine answers".into()),
    }
}

/// The number of rows or triples, or the boolean.
fn shown(answer: &Result<Answer, String>) -> String {
    match answer {
        Ok(Answer::Solutions(table)) => table.rows.len().to_string(),
        Ok(Answer::Boolean(b)) => b.to_string(),
        Ok(Answer::Graph(triples)) => triples.len().to_string(),
        Err(e) => format!("ERROR({e})"),
    }
}

fn sparq_answer(g: &Graph, query: &str) -> Result<Answer, String> {
    Ok(match parse(query)? {
        Query::Ask { .. } => Answer::Boolean(sparq_engine::ask(g, query)?),
        Query::Select { .. } => {
            let result = sparq_engine::query(g, query)?;
            let row = |row: &Vec<Option<oxrdf::Term>>| {
                let bound = result.vars.iter().zip(row);
                neutral_solution(bound.filter_map(|(v, t)| Some((v.as_str(), t.as_ref()?))))
            };
            Answer::Solutions(Table {
                vars: result.vars.iter().map(|v| v.as_str().into()).collect(),
                rows: result.rows.iter().map(row).collect(),
            })
        }
        _ => {
            let triples = sparq_engine::construct_or_describe(g, query)?;
            Answer::Graph(triples.iter().map(neutral_triple).collect())
        }
    })
}

fn oxigraph_answer(store: &Store, query: &str) -> Result<Answer, String> {
    let query = SparqlEvaluator::new()
        .parse_query(query)
        .map_err(|e| e.to_string())?;
    let failed = |e: oxigraph::sparql::QueryEvaluationError| e.to_string();
    Ok(match query.on_store(store).execute().map_err(failed)? {
        QueryResults::Solutions(solutions) => {
            let vars = solutions
                .variables()
                .iter()
                .map(|v| v.as_str().into())
                .collect();
            let row = |row: oxigraph::sparql::QuerySolution| {
                neutral_solution(row.iter().map(|(v, t)| (v.as_str(), t)))
            };
            let rows = solutions
                .map(|r| r.map(row))
                .collect::<Result<_, _>>()
                .map_err(failed)?;
            Answer::Solutions(Table { vars, rows })
        }
        QueryResults::Boolean(b) => Answer::Boolean(b),
        QueryResults::Graph(triples) => Answer::Graph(
            triples
                .map(|t| t.map(|t| neutral_triple(&t)))
                .collect::<Result<_, _>>()
                .map_err(failed)?,
        ),
    })
}

fn parse(query: &str) -> Result<Query, String> {
    SparqlParser::new()
        .parse_query(query)
        .map_err(|e| e.to_string())
}

/// The variables that the rows are ordered by (none if it is not a plain list of variables), and
/// whether LIMIT or OFFSET picks among the rows.
fn order_and_window(query: &str) -> (Vec<String>, bool) {
    let Ok(parsed) = parse(query) else {
        return (Vec::new(), false);
    };
    let window = parsed.to_sse().contains("(slice ");
    let Query::Select { mut pattern, .. } = parsed else {
        return (Vec::new(), window);
    };
    let order = loop {
        pattern = match pattern {
            GraphPattern::Slice { inner, .. }
            | GraphPattern::Project { inner, .. }
            | GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner } => *inner,
            GraphPattern::OrderBy { expression, .. } => break expression,
            _ => break Vec::new(),
        }
    };
    let variable = |key: &OrderExpression| match key {
        OrderExpression::Asc(Expression::Variable(v))
        | OrderExpression::Desc(Expression::Variable(v)) => Some(v.as_str().to_string()),
        _ => None,
    };
    let keys: Option<Vec<_>> = order.iter().map(variable).collect();
    (keys.unwrap_or_default(), window)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = r#"@prefix ex: <http://ex/> .
        ex:a ex:v 1 . ex:b ex:v 2 . ex:c ex:knows [ ex:v 3 ] ."#;

    fn answers(query: &str) -> [Result<Answer, String>; 2] {
        let g = Graph::load_str(DATA, "turtle").unwrap();
        let store = Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, DATA.as_bytes())
            .unwrap();
        [sparq_answer(&g, query), oxigraph_answer(&store, query)]
    }

    /// Every form of a query has its own comparison, and each notices another answer.
    #[test]
    fn an_answer_to_another_question_is_a_mismatch() {
        let forms = [
            ["ASK { ?s ?p 1 }", "ASK { ?s ?p 9 }"],
            [
                "SELECT ?s { ?s <http://ex/v> 1 }",
                "SELECT ?s { ?s <http://ex/v> 2 }",
            ],
            [
                "SELECT ?v { ?s <http://ex/v> ?v } ORDER BY ?v",
                "SELECT ?v { ?s <http://ex/v> ?v } ORDER BY DESC(?v)",
            ],
            [
                "CONSTRUCT { ?s <http://ex/w> 1 } WHERE { ?s <http://ex/v> 1 }",
                "CONSTRUCT { ?s <http://ex/w> 2 } WHERE { ?s <http://ex/v> 1 }",
            ],
            ["DESCRIBE <http://ex/a>", "DESCRIBE <http://ex/b>"],
        ];
        for [query, other] in forms {
            let [sparq, oxi] = answers(query);
            assert_eq!(agree(query, &sparq, &oxi), Ok(None), "{query}");
            let [_, oxi] = answers(other);
            agree(query, &sparq, &oxi).expect_err(query);
        }
    }

    #[test]
    fn an_error_of_one_engine_is_a_mismatch() {
        let query = "SELECT * { ?s ?p ?o }";
        let [sparq, oxi] = answers(query);
        let refused = Err("no".to_string());
        assert!(agree(query, &sparq, &refused).is_err());
        assert!(agree(query, &refused, &oxi).is_err());
        assert!(agree(query, &refused, &refused).unwrap().is_some());
    }

    #[test]
    fn a_limit_without_a_total_order_compares_only_the_number_of_rows() {
        let query = "SELECT ?s { ?s <http://ex/v> ?v } LIMIT 1";
        let [sparq, _] = answers(query);
        let one = answers("SELECT ?s { ?s <http://ex/v> 1 }");
        let two = answers("SELECT ?s { ?s <http://ex/v> 2 }");
        let both = answers("SELECT ?s { ?s <http://ex/v> 1, 2 }");
        for [_, oxi] in [one, two] {
            assert!(agree(query, &sparq, &oxi).unwrap().is_some());
        }
        agree(query, &sparq, &both[1]).expect_err("no row");

        let ordered = "SELECT ?v { ?s <http://ex/v> ?v } ORDER BY ?v LIMIT 1";
        let [sparq, _] = answers(ordered);
        let [_, last] = answers("SELECT ?v { ?s <http://ex/v> ?v } ORDER BY DESC(?v) LIMIT 1");
        agree(ordered, &sparq, &last).expect_err("the order decides which row it is");
    }

    #[test]
    fn the_report_names_both_answers() {
        let (line, same) = diff(DATA, "PREFIX : <http://ex/> ask { :a :v 9 }").unwrap();
        assert_eq!(
            (line.as_str(), same),
            ("sparq=false oxi=false match=true", true)
        );
        let (line, same) = diff(DATA, "SELECT * { ?s ?p ?o }").unwrap();
        assert_eq!(
            (line.as_str(), same),
            ("sparq=4 sparq_count=4 oxi=4 match=true", true)
        );
        assert!(diff("no turtle", "ASK {}").is_err());
    }
}

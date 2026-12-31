//! The reference for the updates: Oxigraph without its optimizer, which gives wrong answers for
//! some nested patterns.

use std::collections::HashMap;

use oxigraph::model::{BlankNode, GraphName, NamedNode, NamedOrBlankNode, Quad, Term, Variable};
use oxigraph::sparql::{QueryResults, QuerySolution, SparqlEvaluator};
use oxigraph::store::Store;

use crate::fuzz::updates::{DeleteInsert, Statement};

pub(super) fn update(store: &Store, update: &str) -> Result<(), String> {
    let prepared = SparqlEvaluator::new()
        .without_optimizations()
        .parse_update(update)
        .map_err(|e| e.to_string())?;
    prepared
        .on_store(store)
        .execute()
        .map_err(|e| e.to_string())
}

/// Finds the solutions of the `WHERE` first, then removes all statements and adds all.
pub(super) fn apply(store: &Store, parts: &DeleteInsert) -> Result<(), String> {
    let dataset = match (&parts.with, parts.dataset.as_str()) {
        // `USING` replaces the graph of `WITH`, and `WITH` leaves the named graphs as they are.
        (Some(with), "") => {
            let mut clauses = format!("FROM {with} ");
            for name in store.named_graphs() {
                let name = name.map_err(|e| e.to_string())?;
                clauses.push_str(&format!("FROM NAMED {name} "));
            }
            clauses
        }
        (_, dataset) => dataset.to_string(),
    };
    let query = format!(
        "PREFIX ex: <http://ex/> SELECT * {dataset}WHERE {}",
        parts.body
    );
    let prepared = SparqlEvaluator::new()
        .without_optimizations()
        .parse_query(&query)
        .map_err(|e| e.to_string())?;
    let QueryResults::Solutions(solutions) = prepared
        .on_store(store)
        .execute()
        .map_err(|e| e.to_string())?
    else {
        return Err("no solutions".into());
    };
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    for solution in solutions {
        let solution = solution.map_err(|e| e.to_string())?;
        let mut blank = HashMap::new();
        for (template, quads) in [(&parts.delete, &mut removed), (&parts.insert, &mut added)] {
            for statement in template {
                quads.extend(fill(statement, &parts.with, &solution, &mut blank)?);
            }
        }
    }
    let mut transaction = store.start_transaction().map_err(|e| e.to_string())?;
    removed.iter().for_each(|quad| transaction.remove(quad));
    added.iter().for_each(|quad| transaction.insert(quad));
    transaction.commit().map_err(|e| e.to_string())
}

/// `Ok(None)` if a variable is unbound or a term may not stand at its place.
fn fill(
    statement: &Statement,
    with: &Option<String>,
    solution: &QuerySolution,
    blank: &mut HashMap<String, BlankNode>,
) -> Result<Option<Quad>, String> {
    let mut term = |text: &str| -> Result<Option<Term>, String> {
        if let Some(name) = text.strip_prefix('?') {
            let variable = Variable::new(name).map_err(|e| e.to_string())?;
            return Ok(solution.get(&variable).cloned());
        }
        if let Some(label) = text.strip_prefix("_:") {
            let node = blank.entry(label.to_string()).or_default();
            return Ok(Some(node.clone().into()));
        }
        let constant = match text {
            "a" => "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>".to_string(),
            _ => match text.strip_prefix("ex:") {
                Some(name) => format!("<http://ex/{name}>"),
                None => format!("\"{text}\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
            },
        };
        constant.parse().map(Some).map_err(|e| format!("{e}"))
    };
    let [subject, predicate, object] = &statement.triple;
    let (subject, predicate, object) = (term(subject)?, term(predicate)?, term(object)?);
    let graph = match statement.graph.as_ref().or(with.as_ref()) {
        Some(name) => term(name)?.map(|t| match t {
            Term::NamedNode(name) => Some(GraphName::from(name)),
            _ => None,
        }),
        None => Some(Some(GraphName::DefaultGraph)),
    };
    let subject: Option<NamedOrBlankNode> = match subject {
        Some(Term::NamedNode(node)) => Some(node.into()),
        Some(Term::BlankNode(node)) => Some(node.into()),
        _ => None,
    };
    let predicate: Option<NamedNode> = match predicate {
        Some(Term::NamedNode(node)) => Some(node),
        _ => None,
    };
    Ok((|| {
        Some(Quad::new(subject?, predicate?, object?, graph.flatten()?))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::updates::sequence;

    fn lines(store: &Store) -> Vec<String> {
        let mut lines: Vec<_> = store.iter().map(|q| q.unwrap().to_string()).collect();
        lines.sort();
        lines
    }

    /// With one template the order of the solutions makes no difference, so Oxigraph's own
    /// answer shows that this module fills templates in as it should.
    #[test]
    fn one_template_gives_the_answer_of_oxigraph() {
        let mut compared = 0;
        for updates in (0..3_000).filter_map(sequence) {
            let (own, oxigraph) = (Store::new().unwrap(), Store::new().unwrap());
            for update_ in updates {
                let text = &update_.text;
                let one = update_
                    .parts
                    .filter(|p| !p.has_both() && !text.contains("_:b"));
                update(&oxigraph, text).unwrap();
                match one {
                    Some(parts) => {
                        compared += 1;
                        apply(&own, &parts).unwrap();
                        assert_eq!(lines(&own), lines(&oxigraph), "{text}");
                    }
                    None => {
                        own.clear().unwrap();
                        own.extend(oxigraph.iter().map(Result::unwrap)).unwrap();
                    }
                }
            }
        }
        assert!(compared > 1_000, "{compared}");
    }

    #[test]
    fn all_deletes_come_before_the_inserts() {
        let store = Store::new().unwrap();
        let data = "PREFIX ex: <http://ex/> INSERT DATA { ex:a ex:p ex:b . ex:b ex:p ex:c }";
        update(&store, data).unwrap();
        let statement = |s: &str, o: &str| Statement {
            triple: [s.into(), "ex:p".into(), o.into()],
            graph: None,
        };
        let parts = DeleteInsert {
            with: None,
            delete: vec![statement("?x", "?y")],
            insert: vec![statement("?y", "?x"), statement("ex:b", "ex:c")],
            dataset: String::new(),
            body: "{ ?x ex:p ?y }".into(),
        };
        apply(&store, &parts).unwrap();
        let expected = ["a", "c"].map(|o| format!("<http://ex/b> <http://ex/p> <http://ex/{o}>"));
        assert_eq!(
            lines(&store),
            [
                &expected[..],
                &["<http://ex/c> <http://ex/p> <http://ex/b>".into()]
            ]
            .concat()
        );
    }
}

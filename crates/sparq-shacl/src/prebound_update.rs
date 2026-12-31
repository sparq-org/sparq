//! Evaluates one SPARQL `DELETE`/`INSERT … WHERE` with pre-bound variables, such
//! as a DASH suggestion's `sh:update`, without changing the data graph.

use crate::model::{collect_prefixes_from, sh, ShapesModel};
use crate::report::SeverityPolicy;
use crate::sparql::{
    check_pre_binding, inject_values, pre_bind_values, reads_local_graphs, Binding,
};
use crate::view::GraphView;
use oxrdf::Term;
use spargebra::term::GraphNamePattern;
use spargebra::GraphUpdateOperation;
use sparq_core::Graph;
use sparq_engine::{QueryBudget, UpdateEffect};

/// The default-graph triples an update would remove and add.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateChanges {
    pub removed: Vec<[Term; 3]>,
    pub added: Vec<[Term; 3]>,
}

/// Computes what the update text `text` would do to the default graph of `data`,
/// with every variable named in `bindings` pre-bound (the SHACL pre-binding rules: no
/// `MINUS`, `SERVICE`, or re-binding of a pre-bound name). `data` is not changed.
///
/// `text` may come from an untrusted shapes graph, so the accepted form is an
/// allowlist: exactly one `DELETE`/`INSERT … WHERE` operation that reads and
/// writes the default graph only. `LOAD`, `CLEAR`, `DROP`, `CREATE`, `SERVICE`,
/// `GRAPH` and `USING` are refused before anything is evaluated. `budget` bounds
/// the evaluation. A `VERSION` announcement selects its rules, and one that contradicts a
/// rule set in `budget` is an error. The result holds resolved triples, so a volatile function
/// such as `RAND()` cannot make a later application differ from this preview.
///
/// Prefixes are the `sh:prefixes` of `node` in the model's shapes graph.
///
/// # Errors
/// Returns the reason when the text is refused, does not parse, or exceeds the
/// budget.
pub fn prebound_update_changes(
    data: &Graph,
    model: &ShapesModel,
    node: &Term,
    text: &str,
    bindings: &[(&str, &Term)],
    budget: &QueryBudget,
) -> Result<UpdateChanges, String> {
    let shapes = GraphView::new(&model.source);
    let prefixes = collect_prefixes_from(&shapes, &shapes.objects(node, &sh("prefixes")));
    let (mut update, budget) = sparq_engine::parse_update(&format!("{prefixes}\n{text}"), budget)?;
    let [GraphUpdateOperation::DeleteInsert {
        delete,
        insert,
        using: None,
        pattern,
    }] = update.operations.as_mut_slice()
    else {
        return Err("The update must be exactly one DELETE/INSERT … WHERE operation".into());
    };
    let default_only = delete
        .iter()
        .map(|quad| &quad.graph_name)
        .chain(insert.iter().map(|quad| &quad.graph_name))
        .all(|name| *name == GraphNamePattern::DefaultGraph);
    if !default_only || !reads_local_graphs(pattern, true) {
        return Err("The update may only read and write the default graph".into());
    }
    let names: Vec<&str> = bindings.iter().map(|(name, _)| *name).collect();
    check_pre_binding(pattern, &names).map_err(|violation| violation.message())?;
    let bindings: &[Binding] = bindings;
    let values = pre_bind_values(bindings).ok_or("A pre-bound value has no SPARQL form")?;
    **pattern = inject_values(pattern, values, names.into_iter());

    let preview = |effective: &QueryBudget| {
        crate::functions::with_validation(data, &model.source, SeverityPolicy::Shacl12, || {
            sparq_engine::where_update_effects(data, &update, None, effective)
        })
        .0
    };
    #[cfg(feature = "query-budget")]
    let effects = crate::limits::with_budget(budget, preview)?;
    #[cfg(not(feature = "query-budget"))]
    let effects = preview(&budget)?;
    let effects = effects.ok_or("The update has no resolvable changes")?;
    let mut changes = UpdateChanges::default();
    for effect in effects {
        match effect {
            UpdateEffect::Delta {
                slot: None,
                inserts,
                deletes,
            } => {
                changes.removed.extend(deletes);
                changes.added.extend(inserts);
            }
            _ => return Err("The update may only write the default graph".into()),
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{BlankNode, Literal, NamedNode};

    fn model() -> ShapesModel {
        let shapes = Graph::load_str(
            r#"@prefix sh: <http://www.w3.org/ns/shacl#> .
               <urn:gen> sh:prefixes <urn:decl> .
               <urn:decl> sh:declare [ sh:prefix "ex" ; sh:namespace "urn:ex:" ] ."#,
            "turtle",
        )
        .unwrap();
        ShapesModel::parse(&shapes)
    }

    fn run(data: &str, text: &str, bindings: &[(&str, &Term)]) -> Result<UpdateChanges, String> {
        let data = Graph::load_dataset(data, "trig").unwrap();
        let budget = QueryBudget {
            max_rows: Some(1000),
            max_bytes: Some(1 << 20),
            ..QueryBudget::default()
        };
        let node = NamedNode::new_unchecked("urn:gen").into();
        prebound_update_changes(&data, &model(), &node, text, bindings, &budget)
    }

    fn iri(value: &str) -> Term {
        NamedNode::new_unchecked(value).into()
    }

    #[test]
    fn bindings_reach_templates_filters_and_binds() {
        let (focus, value) = (
            iri("urn:ex:a"),
            Literal::new_simple_literal("abcdef").into(),
        );
        let max = Literal::from(3).into();
        let changes = run(
            r#"<urn:ex:a> <urn:ex:p> "abcdef" . <urn:ex:b> <urn:ex:p> "abcdef" ."#,
            "DELETE { $focusNode ex:p $value } INSERT { $focusNode ex:p ?new }
             WHERE { FILTER(STRLEN($value) > $max) BIND(SUBSTR($value, 1, $max) AS ?new) }",
            &[("focusNode", &focus), ("value", &value), ("max", &max)],
        )
        .unwrap();
        assert_eq!(changes.removed, [[focus.clone(), iri("urn:ex:p"), value]]);
        assert_eq!(
            changes.added,
            [[
                focus,
                iri("urn:ex:p"),
                Literal::new_simple_literal("abc").into()
            ]]
        );
    }

    #[test]
    fn a_blank_focus_node_keeps_its_identity() {
        let focus = BlankNode::new_unchecked("x").into();
        let changes = run(
            r#"_:x <urn:ex:p> 1 . _:y <urn:ex:p> 1 ."#,
            "DELETE { $focusNode ex:p ?v } WHERE { $focusNode ex:p ?v }",
            &[("focusNode", &focus)],
        )
        .unwrap();
        assert_eq!(changes.removed.len(), 1);
        assert_eq!(changes.removed[0][0], focus);
    }

    #[test]
    fn anything_beyond_one_default_graph_update_is_refused() {
        for text in [
            "LOAD <http://example.org/x>",
            "CLEAR ALL",
            "DROP GRAPH <urn:g>",
            "CREATE GRAPH <urn:g>",
            "INSERT DATA { ex:a ex:p 1 }",
            "INSERT { ex:a ex:p 1 } WHERE {} ; DROP ALL",
            "INSERT { GRAPH <urn:g> { ex:a ex:p 1 } } WHERE {}",
            "DELETE { GRAPH ?g { ?s ?p ?o } } WHERE { ?s ?p ?o BIND(<urn:g> AS ?g) }",
            "INSERT { ex:a ex:p ?o } WHERE { GRAPH <urn:g> { ?s ?p ?o } }",
            "INSERT { ex:a ex:p ?o } USING <urn:g> WHERE { ?s ?p ?o }",
            "WITH <urn:g> INSERT { ex:a ex:p 1 } WHERE {}",
            "INSERT { ex:a ex:p ?o } WHERE { SERVICE <http://example.org/> { ?s ?p ?o } }",
            "INSERT { ex:a ex:p 1 } WHERE { FILTER EXISTS { SERVICE <http://e.org/> { ?s ?p ?o } } }",
            "INSERT { ex:a ex:p 1 } WHERE { { SELECT ?o { GRAPH ?g { ?s ?p ?o } } } }",
            "INSERT { ex:a ex:p $value } WHERE { BIND(1 AS ?value) }",
            "not an update",
        ] {
            let focus = iri("urn:ex:a");
            let result = run(
                "<urn:ex:a> <urn:ex:p> 1 . <urn:g> { <urn:ex:a> <urn:ex:p> 2 }",
                text,
                &[("value", &focus)],
            );
            assert!(result.is_err(), "{text} gave {result:?}");
        }
    }

    /// The announcement selects the rules, and a budget that asks for others is an error.
    #[test]
    fn follows_the_version_of_the_text() {
        use sparq_engine::EbvSemantics::{Draft20260912, Rec2013};
        let data = Graph::load_str("<urn:s> <urn:p> 1 .", "turtle").unwrap();
        let node = iri("urn:gen");
        // A malformed number is false by the older rules, and an error by the draft.
        let insert = "INSERT { ?s <urn:q> 1 } WHERE { ?s <urn:p> ?o \
                      FILTER(!'x'^^<http://www.w3.org/2001/XMLSchema#integer>) }";
        for (version, ebv_semantics, added) in [
            ("", None, Some(1)),
            ("", Some(Draft20260912), Some(0)),
            ("VERSION '1.1'", Some(Rec2013), Some(1)),
            ("VERSION '1.1'", Some(Draft20260912), None),
            ("VERSION '1.2'", None, Some(0)),
            ("VERSION '1.2'", Some(Rec2013), None),
        ] {
            let budget = QueryBudget { ebv_semantics, ..QueryBudget::default() };
            let text = format!("{version} {insert}");
            let found = prebound_update_changes(&data, &model(), &node, &text, &[], &budget);
            let found = found.map(|changes| changes.added.len());
            assert_eq!(found.clone().ok(), added, "{version} {ebv_semantics:?} {found:?}");
        }
    }

    #[test]
    fn work_is_bounded() {
        let rows: String = (0..200).map(|i| format!("<urn:s> <urn:p> {i} .")).collect();
        let cross = "INSERT { ex:a ex:p ?x } WHERE { ?a ?b ?x . ?c ?d ?y . ?e ?f ?z }";
        assert_eq!(
            run(&rows, cross, &[]).unwrap_err(),
            "query budget exceeded (max-rows)"
        );
        #[cfg(feature = "query-budget")]
        {
            for max_rows in [None, Some(1000)] {
                let budget = QueryBudget {
                    max_rows,
                    ..QueryBudget::default()
                };
                let result = crate::with_query_budget(budget, |_| {
                    assert_eq!(
                        run(&rows, cross, &[]).unwrap_err(),
                        "query budget exceeded (max-rows)"
                    );
                });
                if max_rows.is_some() {
                    assert_eq!(result.unwrap_err(), "query budget exceeded (max-rows)");
                } else {
                    result.unwrap();
                }
            }
        }

        // Doubling one string per BIND must trip the byte limit, not memory.
        let mut binds = String::from("BIND(\"0123456789\" AS ?v0) ");
        for i in 0..48 {
            binds += &format!("BIND(CONCAT(?v{i}, ?v{i}) AS ?v{}) ", i + 1);
        }
        let doubling = format!("INSERT {{ ex:a ex:p ?v48 }} WHERE {{ {binds} }}");
        assert_eq!(
            run(&rows, &doubling, &[]).unwrap_err(),
            "query budget exceeded (max-bytes)"
        );
    }
}

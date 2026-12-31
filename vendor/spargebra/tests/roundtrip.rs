//! Check operator order, projection lists (including empty ones), expressions
//! and datasets using structural equality, independently of the printer.
use spargebra::{Query, SparqlParser, Update};

#[expect(clippy::panic, reason = "include the failing query and its rendering")]
fn query(text: &str) -> String {
    let original = text
        .parse::<Query>()
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    let printed = original.to_string();
    let parsed = printed
        .parse::<Query>()
        .unwrap_or_else(|e| panic!("{text}\n{printed}: {e}"));
    assert_eq!(parsed, original, "{text}\n{printed}");
    printed
}

#[expect(clippy::panic, reason = "include the failing update and its rendering")]
fn update(text: &str) {
    let original = text
        .parse::<Update>()
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    let printed = original.to_string();
    let parsed = printed
        .parse::<Update>()
        .unwrap_or_else(|e| panic!("{text}\n{printed}: {e}"));
    assert_eq!(parsed, original, "{text}\n{printed}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_limits() {
        let printed =
            query("SELECT ?x { { SELECT ?x { GRAPH ?g { ?x ?p ?y } } LIMIT 5 } } LIMIT 1");
        assert_eq!(
            printed,
            "SELECT ?x WHERE { { SELECT ?x WHERE { GRAPH ?g { ?x ?p ?y . } } LIMIT 5 } } LIMIT 1"
        );
    }

    #[test]
    fn nested_modifiers() {
        // Each column is a complete legal SELECT level. Cross the levels,
        // including identical modifiers, and use different values on each.
        fn levels(input: &str, var: &str, n: usize) -> Vec<String> {
            let body = format!("WHERE {{ {input} }}");
            vec![
                format!("SELECT ?x {body}"),
                format!("SELECT DISTINCT ?x {body} LIMIT {n}"),
                format!("SELECT REDUCED ?x {body} OFFSET {n}"),
                format!("SELECT ?x {body} OFFSET 0"),
                format!("SELECT ?x {body} ORDER BY DESC(?x) LIMIT {n} OFFSET {n}"),
                format!("SELECT DISTINCT ?x (?x + {n} AS ?{var}) {body} ORDER BY ?{var}"),
                format!("SELECT ?x {body} GROUP BY ?x HAVING (BOUND(?x))"),
                format!("SELECT ?x {body} HAVING (?x > {n}) VALUES ?v {{ {n} }}"),
                format!(
                    "SELECT REDUCED ?x (STR(?x) AS ?{var}) {body} GROUP BY ?x \
                    HAVING (BOUND(?x)) ORDER BY ?{var} OFFSET {n} LIMIT {n} VALUES ?v {{ {n} UNDEF }}"
                ),
            ]
        }
        for inner in levels("GRAPH ?g { ?x ?p ?y }", "inner", 5) {
            for outer in levels(&format!("{{ {inner} }}"), "outer", 1) {
                query(&outer);
                for form in [
                    "ASK",
                    "CONSTRUCT { ?x <urn:p> ?x }",
                    "DESCRIBE *",
                    "DESCRIBE ?x",
                ] {
                    query(&format!(
                        "{form} FROM NAMED <urn:g> WHERE {{ {{ {outer} }} }} \
                        ORDER BY ?x LIMIT 2 OFFSET 3 VALUES ?x {{ 7 }}"
                    ));
                }
                update(&format!(
                    "DELETE {{ ?x <urn:p> ?x }} INSERT {{ ?x <urn:q> ?x }}
                    USING NAMED <urn:g> WHERE {{ {{ {outer} }} }}"
                ));
            }
        }
    }

    #[test]
    fn empty_projections_and_zero_offset() {
        for text in [
            "SELECT * WHERE { SELECT * WHERE {} }",
            "SELECT * WHERE { SELECT ?x WHERE {} LIMIT 0 } OFFSET 0",
            "SELECT REDUCED * { SELECT DISTINCT * {} LIMIT 5 } LIMIT 0",
            "SELECT * {} OFFSET 0",
        ] {
            query(text);
        }
    }

    #[test]
    fn implicit_projection() {
        for text in [
            "ASK {}",
            "ASK FROM <urn:g> { ?s ?p ?o } HAVING (BOUND(?s)) LIMIT 0",
            "CONSTRUCT WHERE { ?s ?p ?o } ORDER BY ?o OFFSET 0",
            "DESCRIBE * { ?s ?p ?o }",
            "DESCRIBE ?s ?o { ?s ?p ?o } ORDER BY ?p",
            "DESCRIBE <urn:a> ?x <urn:b> { ?x ?y ?z FILTER(BOUND(?x)) }",
            "DESCRIBE ?s WHERE { ?s ?p ?o } GROUP BY ?s HAVING (BOUND(?s))",
        ] {
            query(text);
        }
    }

    #[test]
    fn update_where_and_datasets() {
        for text in [
            "DELETE WHERE { ?s ?p ?o }",
            "INSERT {} WHERE {}",
            "DELETE {} INSERT {} WHERE { VALUES ?v { 1 } }",
            "WITH <urn:g> DELETE { ?s ?p ?o } WHERE { GRAPH ?g { ?s ?p ?o } }",
            "INSERT { ?s ?p ?o } USING <urn:g> WHERE { ?s ?p ?o }",
            "ADD DEFAULT TO <urn:a>; COPY <urn:a> TO <urn:b>; MOVE <urn:a> TO DEFAULT",
            "INSERT { ?s ?p ?o } WHERE { SELECT * { ?s ?p ?o } LIMIT 1 }",
            "INSERT { ?s <urn:q> ?y } WHERE { { ?s <urn:p> ?o FILTER(!BOUND(?y)) } BIND(1 AS ?y) }",
            "INSERT { ?s <urn:q> ?y } WHERE { { ?s <urn:p> ?o FILTER(!BOUND(?y)) } { VALUES ?y { 1 } } }",
            "INSERT { ?s <urn:q> ?y } WHERE { { ?s <urn:p> ?o FILTER(!BOUND(?y)) } OPTIONAL { VALUES ?y { 1 } } }",
            "INSERT { ?s <urn:q> 1 } WHERE { SELECT ?s WHERE { SELECT ?s ?p WHERE { ?s ?p ?o } LIMIT 5 } LIMIT 2 }",
            "WITH <urn:g> INSERT { ?s <urn:q> ?v } WHERE { GRAPH <urn:h> { ?s <urn:p> ?v } }",
        ] {
            update(text);
        }
    }

    #[test]
    fn bind_and_select_follow_extension_order() {
        for text in [
            "SELECT ?b ?a { BIND(1 AS ?a) BIND(2 AS ?b) }",
            "SELECT ?b ?a { BIND(1 AS ?a) BIND(?a + 1 AS ?b) }",
            "SELECT (?x AS ?a) (?a + 1 AS ?b) { ?x ?p ?y } GROUP BY ?x",
            "SELECT ?x ?b { BIND(?x AS ?a) BIND(?a AS ?b) }",
            "SELECT ?k WHERE { ?x ?p ?o } GROUP BY (STR(?o) AS ?k)",
            "SELECT ?k WHERE { ?x ?p ?o } GROUP BY (?x AS ?k)",
            "SELECT ?k WHERE { ?x ?p ?o } GROUP BY (STR(?x) AS ?k) ?k",
            "SELECT ?k WHERE { ?x ?p ?o } GROUP BY (STR(?x) AS ?k) ?p ?k (STR(?k) AS ?l) ?k",
            "SELECT ?k WHERE { ?x ?p ?o } GROUP BY ?x (?x AS ?k) (STR(?k) AS ?l) (?l AS ?m)",
            "SELECT ?k WHERE { ?x ?p ?o } GROUP BY (?x AS ?k) ?k (?k AS ?l)",
            "SELECT ?l WHERE { ?x ?p ?o } GROUP BY (?x AS ?k) (?o AS ?l) HAVING(?k = ?l)",
            "SELECT ?x WHERE { ?x ?p ?o } GROUP BY (STR(?o) AS ?k) ?x (STR(?x) AS ?z)",
        ] {
            query(text);
        }
        // The parser names aggregates at random, so compare their order in the text.
        let text = "SELECT ?k WHERE { ?x ?p ?o . } GROUP BY ?k HAVING ((COUNT(?x) > SUM(?o)))";
        let printed = text.parse::<Query>().unwrap().to_string();
        assert!(printed.ends_with(&text[24..]), "{printed}");
    }

    #[test]
    fn operand_scope() {
        for body in [
            "{ ?x ?p ?y FILTER(?y) } ?s ?p ?o",
            "{ SELECT ?s { ?s ?p ?o } LIMIT 1 } UNION { ?x ?p ?o }",
            "{ ?x ?p ?y FILTER(?y) } SERVICE ?s { ?s ?p ?o }",
            "{ ?x ?p ?y FILTER(?y) } OPTIONAL { ?s ?p ?o }",
            "{ ?x ?p ?y FILTER(?y) } MINUS { ?s ?p ?o }",
            "{ ?x ?p ?y FILTER(?y) } BIND(?y AS ?z)",
            "{ ?x ?p ?y FILTER(?y) } FILTER(BOUND(?x))",
            "{{ ?x ?p ?y FILTER(?y) }} ?s ?p ?o",
            "OPTIONAL { { ?x ?p ?y FILTER(?y) } FILTER(?x) }",
            "OPTIONAL { { { ?x ?p ?y FILTER(?y) } } FILTER(?x) }",
            "VALUES ?x { 1 } { VALUES ?y { 2 } VALUES ?z { 3 } }",
            "SERVICE SILENT ?endpoint { SELECT ?s { ?s ?p ?o } LIMIT 5 }",
            "FILTER NOT EXISTS { ?s ?p ?o OPTIONAL { ?x ?p ?o FILTER(?x) } }",
            "VALUES ?x { 1 } { ?s ?p ?o } { ?t ?p ?o }",
            "?x <urn:p>* ?y . ?a ?p ?b . { ?s ?p ?o }",
            "?a ?p ?b { ?x <urn:p>* ?y . ?s ?p ?o }",
            "FILTER EXISTS { { SELECT ?x { SELECT ?x {} LIMIT 5 } LIMIT 1 } }",
        ] {
            query(&format!("SELECT * WHERE {{ {body} }}"));
        }
    }

    #[test]
    fn expression_precedence() {
        for expr in [
            "(?x + ?y) * ?z",
            "?x - (?y - ?z)",
            "?x + (?y + ?z)",
            "?x / (?y * ?z)",
            "?x * (?y / ?z)",
            "-(?x + ?y)",
            "+(-?x)",
            "!(-?x)",
            "!(!?x)",
            "! (?x * ?y)",
            "sameTerm(?x, ?y) || (?x >= ?y && ?z <= ?x)",
            "?x IN (?y, 1, ?z - 1)",
            "(?x IN (?y, 1)) + (?x NOT IN (?z, 2))",
            "(?x != ?y) * (?x / ?y)",
            "COALESCE(?x, (?y + ?z) / ?w, 0)",
            "IF((?x + 1) * 2 > 3, ?y / (?x - 1), ?x - (?y + 3))",
        ] {
            query(&format!("SELECT ({expr} AS ?v) WHERE {{ ?x ?y ?z }}"));
        }
    }

    #[test]
    fn shared_blank_node_stays_in_one_group() {
        // A new pair of braces would start a new blank node scope. FILTER
        // separates triples blocks even though the algebra moves it out.
        for body in [
            "_:x ?p ?o BIND(?o AS ?a) _:y ?p ?b . _:y <urn:p>* ?o",
            "_:x ?p ?o VALUES ?y { 1 } _:z ?p ?b . _:z <urn:p>* ?o",
            "_:x <urn:p>+ ?o . ?a ?p ?o FILTER(?o) _:x ?p ?b",
            "_:x <urn:p>+ ?o FILTER(?o) _:x ?p ?b . _:x <urn:p>* ?o FILTER(?a) _:x ?x ?y",
            "OPTIONAL { _:x <urn:p>+ ?o FILTER(?o) _:x ?p ?b . _:x <urn:p>* ?o }",
        ] {
            query(&format!("SELECT * {{ {body} }}"));
        }
    }

    #[test]
    fn a_scarce_filter_separates_the_blocks_that_share_a_label() {
        // Three or more triples blocks in a row and fewer FILTERs than
        // boundaries. The other boundaries need braces or an empty group.
        let shared = "_:x ?p ?o . _:x <urn:p>* ?o FILTER(?o) _:x ?q ?c . _:x <urn:q>* ?c";
        for body in [
            format!("{{ ?a ?p ?b }} {shared}"),
            format!("{{ ?a ?p ?b }} {{ ?a <urn:p>* ?b }} {shared}"),
            format!("{shared} {{ ?a ?p ?b }}"),
            format!("{{ ?a ?p ?b }} {shared} {{ ?a <urn:p>* ?b }}"),
            format!("{{ ?a ?p ?b }} {shared} FILTER(?c) _:x <urn:r>+ ?d"),
            format!("OPTIONAL {{ {{ ?a ?p ?b }} {shared} }}"),
        ] {
            query(&format!("SELECT * {{ {body} }}"));
            update(&format!("DELETE {{ ?a ?p ?b }} WHERE {{ {body} }}"));
        }
    }

    #[test]
    fn long_triples_blocks() {
        // Long runs of paths in a single triples block are balanced by the
        // parser. The same paths in separate groups can be left associative.
        for count in [64, 65, 128, 257] {
            for block in ["_:s <urn:p>* ?o . ", "{ ?s <urn:p>* ?o } "] {
                query(&format!("SELECT * {{ {} }}", block.repeat(count)));
            }
        }
    }

    #[test]
    fn long_filter_lists_keep_the_blank_node_in_scope() {
        // The parser pairs long FILTER lists by rounds. All of the
        // original boundaries can be needed to separate triples blocks.
        for count in [65, 66, 100, 129] {
            let body = vec!["_:x <urn:p>* ?o . _:x ?p ?o"; count].join(" FILTER(?o) ");
            query(&format!("SELECT * {{ {body} }}"));
        }
    }

    #[test]
    fn long_associative_chains_keep_their_shape() {
        // Parentheses distinguish two left-associated runs from a single
        // longer run, which would be balanced by the parser.
        for op in [" && ", " || "] {
            let run = ["?x"; 63].join(op);
            query(&format!("SELECT (({run}){op}{run} AS ?y) {{}}"));
        }
        for op in ["|", "/"] {
            let run = ["<urn:p>"; 63].join(op);
            query(&format!("ASK {{ ?s (({run}){op}{run})+ ?o }}"));
        }
    }

    // Debug PEG frames need extra space (see size_limits.rs). Exercise
    // both parser and printer on an ordinary 2 MiB stack in release builds.
    fn query_thread() -> std::thread::Builder {
        std::thread::Builder::new().stack_size(if cfg!(debug_assertions) {
            64 << 20
        } else {
            2 << 20
        })
    }

    #[test]
    fn deep_subselects_use_the_enclosing_braces() {
        query_thread()
            .spawn(|| {
                query(&format!(
                    "{}?s ?p ?o{}",
                    "SELECT * { ".repeat(128),
                    " }".repeat(128)
                ));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn redundant_delimiters_do_not_exhaust_the_nesting_limit() {
        query_thread()
            .spawn(|| {
                let graphs = |n, body: &str| {
                    format!(
                        "ASK {{ {}{body}{} }}",
                        "GRAPH ?g { ".repeat(n),
                        " }".repeat(n)
                    )
                };
                for body in [
                    "?s <urn:p>* ?o",
                    "FILTER(?a = ?b)",
                    "FILTER EXISTS { ?s ?p ?o }",
                    "FILTER(?a = 1 && ?b = 2)",
                    "?s ?p ?o BIND(?a = ?b AS ?x)",
                ] {
                    query(&graphs(126, body));
                }
                query(&graphs(120, &["{ ?s ?p ?o }"; 20].join(" UNION ")));
                query(&graphs(124, "?s ((^<urn:p>+|<urn:q>?)/<urn:r>*)+ ?o"));
                for expr in ["?v + ?w < ?n", "?x = ?y && ?x != ?z", "?x NOT IN ()"] {
                    query(&format!(
                        "SELECT ({}{expr}{} AS ?x) {{}}",
                        "STR(".repeat(128),
                        ")".repeat(128)
                    ));
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn deep_and_wide_groups_keep_their_spelling() {
        query_thread()
            .spawn(|| {
                let level = format!("{}MINUS {{", "GRAPH ?g{}".repeat(240));
                let text = format!(
                    "SELECT (SUM(?s) AS ?q) {{ {}{} }}",
                    level.repeat(120),
                    "}".repeat(120)
                );
                let printed = text.parse::<Query>().unwrap().to_string();
                let level = format!("{}MINUS {{ ", "GRAPH ?g {  } ".repeat(240));
                let expected = format!(
                    "SELECT (SUM(?s) AS ?q) WHERE {{ {}{}",
                    level.repeat(120),
                    " }".repeat(121)
                );
                assert_eq!(printed, expected);

                // Exercise the independent limit on operator depth, too.
                query(&format!("SELECT ({}?s AS ?x) {{}}", "?s + ".repeat(509)));
                query(&format!(
                    "SELECT ?s {{ ?s ?p ?o {} }}",
                    "OPTIONAL {} ".repeat(510)
                ));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[cfg(feature = "sparq-deterministic-paths")]
    #[test]
    fn path_middle_keeps_its_identity() {
        use spargebra::algebra::GraphPattern as G;
        use spargebra::term::{BlankNode, TermPattern};

        // The internal path marker is illegal in a source blank node label.
        // Remove only that marker, at both ends of the same intermediate.
        let mut original = "SELECT * { ?x <urn:p>/<urn:q> ?y }"
            .parse::<Query>()
            .unwrap();
        let printed = original.to_string();
        let Query::Select {
            pattern: G::Project { inner, .. },
            ..
        } = &mut original
        else {
            unreachable!()
        };
        let G::Bgp { patterns } = inner.as_mut() else {
            unreachable!()
        };
        assert_eq!(patterns.len(), 2);
        assert_eq!(patterns[0].object, patterns[1].subject);
        let TermPattern::BlankNode(id) = &patterns[0].object else {
            unreachable!()
        };
        let label = id.as_str().strip_prefix("#sparq-path#").unwrap();
        let term = TermPattern::BlankNode(BlankNode::new(label).unwrap());
        patterns[0].object = term.clone();
        patterns[1].subject = term;
        assert_eq!(printed.parse::<Query>().unwrap(), original, "{printed}");
    }

    #[cfg(feature = "standard-unicode-escaping")]
    #[test]
    fn literal_escape_is_not_a_codepoint() {
        assert_eq!(
            query(r#"SELECT ("\\unknown" AS ?x) {}"#),
            r#"SELECT ("\\unknown" AS ?x) WHERE {  }"#
        );
        // With the Unicode pre-pass enabled, an escaped backslash
        // immediately followed by 'u0041' would change the literal.
        let literal = r#""\\\u00750041\\\u005500000042""#;
        query(&format!(
            "SELECT (STR({literal}) AS ?x) {{ ?s ?p {literal} }}"
        ));
        query(&format!("ASK {{ VALUES ?x {{ {literal} }} }}"));
        update(&format!("INSERT DATA {{ <urn:s> <urn:p> {literal} }}"));
        update(&format!("DELETE DATA {{ <urn:s> <urn:p> {literal} }}"));
        #[cfg(feature = "sparql-12")]
        update(&format!(
            "INSERT DATA {{ <urn:s> <urn:p> <<( <urn:x> <urn:y> {literal} )>> }}"
        ));
        update(&format!(
            "DELETE {{ ?s ?p {literal} }} WHERE {{ ?s ?p ?o }}"
        ));
    }

    #[cfg(feature = "sep-0006")]
    #[test]
    fn lateral_scope() {
        query("SELECT * { { ?s ?p ?o FILTER(?o) } LATERAL { SELECT ?t { ?s ?q ?t } LIMIT 2 } }");
        query("SELECT * { ?s ?p ?o { ?a ?b ?c LATERAL { ?a ?p ?v } } }");
    }

    #[test]
    fn caller_built_modifiers() {
        use spargebra::algebra::{Expression, GraphPattern as G, OrderExpression};
        use spargebra::term::Variable;

        // SPARQL requires a projection for each subselect. The extra
        // SELECT * does not hide variables or change multiplicity.
        let base = G::default();
        let x = Variable::new("x").unwrap();
        let order = |inner| G::OrderBy {
            inner: Box::new(inner),
            expression: vec![OrderExpression::Asc(Expression::Variable(x.clone()))],
        };
        for (pattern, expected) in [
            (
                G::Reduced {
                    inner: Box::new(G::Distinct {
                        inner: Box::new(base.clone()),
                    }),
                },
                "SELECT REDUCED * { SELECT DISTINCT * {} }",
            ),
            (
                G::Slice {
                    inner: Box::new(G::Slice {
                        inner: Box::new(base.clone()),
                        start: 4,
                        length: Some(5),
                    }),
                    start: 2,
                    length: Some(1),
                },
                "SELECT * { SELECT * {} LIMIT 5 OFFSET 4 } LIMIT 1 OFFSET 2",
            ),
            (
                order(order(base)),
                "SELECT * { SELECT * {} ORDER BY ?x } ORDER BY ?x",
            ),
        ] {
            let q = Query::Select {
                dataset: None,
                pattern,
                base_iri: None,
            };
            assert_eq!(
                q.to_string().parse::<Query>().unwrap(),
                expected.parse::<Query>().unwrap()
            );
        }
    }

    #[test]
    fn caller_built_groups_cannot_disappear_with_their_last_column() {
        use spargebra::algebra::{AggregateExpression, GraphPattern as G};
        use spargebra::term::Variable;

        let x = Variable::new("x").unwrap();
        let n = Variable::new("n").unwrap();
        let group = G::Group {
            inner: Box::new(G::default()),
            variables: Vec::new(),
            aggregates: vec![(
                n.clone(),
                AggregateExpression::CountSolutions { distinct: false },
            )],
        };
        // A caller can project an aggregate directly. SPARQL requires
        // an explicit alias which introduces an extra Extend on reparse.
        let direct = Query::Select {
            dataset: None,
            pattern: G::Project {
                inner: Box::new(group.clone()),
                variables: vec![n.clone()],
            },
            base_iri: None,
        };
        let text = direct.to_string();
        assert_eq!(text, "SELECT (COUNT(*) AS ?n) WHERE {  }");
        text.parse::<Query>().unwrap();

        let q = Query::Select {
            dataset: None,
            pattern: G::Project {
                inner: Box::new(group),
                variables: vec![x.clone()],
            },
            base_iri: None,
        };
        // A projection may hide the only aggregate. An extra subselect
        // must still perform the global grouping before projecting ?x.
        let printed = q.to_string();
        // COUNT receives a fresh internal variable on each parse. The
        // complete rendering pins both its binding site and its alias.
        assert_eq!(
            printed,
            "SELECT ?x WHERE {SELECT (COUNT(*) AS ?n) WHERE {  }}"
        );
        let reparsed = printed.parse::<Query>().unwrap();
        assert!(
            matches!(&reparsed, Query::Select { pattern: G::Project { variables, .. }, .. }
            if variables == std::slice::from_ref(&x))
        );

        let q = Query::Select {
            dataset: None,
            pattern: G::Project {
                inner: Box::new(G::Group {
                    inner: Box::new(G::default()),
                    variables: vec![n],
                    aggregates: vec![],
                }),
                variables: vec![x],
            },
            base_iri: None,
        };
        let expected = "SELECT ?x WHERE { SELECT ?n WHERE {} GROUP BY ?n }";
        assert_eq!(
            q.to_string().parse::<Query>().unwrap(),
            expected.parse::<Query>().unwrap()
        );
    }

    #[test]
    fn caller_built_empty_group_and_optional_filter() {
        use spargebra::algebra::{Expression, GraphPattern as G};
        use spargebra::term::Variable;

        // A global group with no keys and no aggregates still gives one
        // empty solution. SPARQL has no GROUP BY with an empty key list.
        let group = G::Group {
            inner: Box::new(G::Values {
                variables: vec![],
                bindings: vec![],
            }),
            variables: vec![],
            aggregates: vec![],
        };
        assert_eq!(group.to_string(), "{SELECT * WHERE { }}");

        // The extra group keeps FILTER inside the optional pattern. The
        // parser retains a join with the empty BGP to mark this boundary.
        let pattern = G::LeftJoin {
            left: Box::new(G::default()),
            right: Box::new(G::Filter {
                inner: Box::new(G::default()),
                expr: Expression::Bound(Variable::new("x").unwrap()),
            }),
            expression: None,
        };
        let printed = format!("ASK {{ {pattern} }}");
        let expected = "ASK { OPTIONAL { { FILTER(BOUND(?x)) } } }";
        assert_eq!(
            printed.parse::<Query>().unwrap(),
            expected.parse::<Query>().unwrap()
        );
    }

    #[test]
    fn caller_built_unbound_expression_stays_outside_group() {
        use spargebra::algebra::{Expression, GraphPattern as G};
        use spargebra::term::Variable;
        let x = Variable::new("x").unwrap();
        let mut q = Query::Select {
            dataset: None,
            pattern: G::Project {
                inner: Box::new(G::Extend {
                    inner: Box::new(G::Group {
                        inner: Box::new(G::default()),
                        variables: vec![Variable::new("key").unwrap()],
                        aggregates: vec![],
                    }),
                    variable: x.clone(),
                    expression: Expression::Variable(Variable::new("missing").unwrap()),
                }),
                variables: vec![x],
            },
            base_iri: None,
        };
        // Unbound expressions are allowed above a subquery, but the parser
        // rejects them in a projection on the GROUP BY itself.
        let expected = "SELECT (?missing AS ?x) WHERE { SELECT ?key WHERE {} GROUP BY ?key }";
        assert_eq!(
            q.to_string().parse::<Query>().unwrap(),
            expected.parse::<Query>().unwrap()
        );
        // A repeated key is one column of that subquery.
        let Query::Select { pattern, .. } = &mut q else {
            unreachable!()
        };
        let G::Project { inner, .. } = pattern else {
            unreachable!()
        };
        let G::Extend { inner, .. } = inner.as_mut() else {
            unreachable!()
        };
        let G::Group { variables, .. } = inner.as_mut() else {
            unreachable!()
        };
        variables.push(Variable::new("key").unwrap());
        let expected = expected.replace("BY ?key", "BY ?key ?key");
        assert_eq!(
            q.to_string().parse::<Query>().unwrap(),
            expected.parse::<Query>().unwrap()
        );
    }

    #[test]
    fn a_group_key_adds_no_nesting() {
        let open = "GRAPH ?g { ".repeat(127);
        let close = " }".repeat(127);
        query(&format!(
            "SELECT ?k {{ {open}?x ?p ?o{close} FILTER(?x) }} GROUP BY (?x AS ?k)"
        ));
    }

    #[test]
    fn a_narrower_projection_under_ask_is_a_subquery() {
        // The algebra has no marker distinguishing the implicit SELECT * of
        // ASK from a caller-supplied subquery. Retain every non-star list.
        for suffix in ["", " ORDER BY DESC(?o) LIMIT 1 OFFSET 2"] {
            let select = format!("SELECT ?s {{ ?s ?p ?o }}{suffix}");
            let Query::Select { pattern, .. } = select.parse::<Query>().unwrap() else {
                unreachable!()
            };
            // A subquery's order is lost when it becomes a multiset. A
            // caller-supplied slice must stay inside, with the ordering.
            for (keyword, q) in [
                (
                    "ASK",
                    Query::Ask {
                        dataset: None,
                        pattern: pattern.clone(),
                        base_iri: None,
                    },
                ),
                (
                    "CONSTRUCT {}",
                    Query::Construct {
                        template: Vec::new(),
                        dataset: None,
                        pattern: pattern.clone(),
                        base_iri: None,
                    },
                ),
            ] {
                let expected = format!("{keyword} WHERE {{ {select} }}");
                assert_eq!(
                    q.to_string().parse::<Query>().unwrap(),
                    expected.parse::<Query>().unwrap(),
                    "{q}"
                );
            }
            update(&format!("DELETE {{ ?s ?p ?o }} WHERE {{ {select} }}"));
        }
    }

    #[test]
    fn empty_dataset_has_no_from_clause() {
        use spargebra::algebra::QueryDataset;

        // No SPARQL syntax distinguishes an explicitly empty dataset from
        // absence of any FROM / FROM NAMED clause. This shape is only built
        // by callers. A nonempty default list *can* encode no named graphs.
        let mut q = "SELECT * {}".parse::<Query>().unwrap();
        if let Query::Select { dataset, .. } = &mut q {
            *dataset = Some(QueryDataset {
                default: Vec::new(),
                named: Some(Vec::new()),
            });
        }
        assert_eq!(
            q.to_string().parse::<Query>().unwrap(),
            "SELECT * {}".parse::<Query>().unwrap()
        );
        query("SELECT * FROM <urn:g> {}");
    }

    #[test]
    fn unchanged_spelling() {
        assert_eq!(
            query("SELECT ?x { SELECT ?x { ?x ?y ?z } ORDER BY ?z }"),
            "SELECT ?x WHERE { { SELECT ?x WHERE { ?x ?y ?z . } ORDER BY ASC(?z) } }"
        );
        assert_eq!(
            query("SELECT ?x { GRAPH ?g { SELECT ?x { ?x ?y ?z } LIMIT 1 } }"),
            "SELECT ?x WHERE { GRAPH ?g { { SELECT ?x WHERE { ?x ?y ?z . } LIMIT 1 } } }"
        );
        assert_eq!(
            query("SELECT DISTINCT ?x (STR(?y) AS ?s) { ?x ?p ?y } ORDER BY ?s LIMIT 5"),
            "SELECT DISTINCT ?x (STR(?y) AS ?s) WHERE { ?x ?p ?y . } ORDER BY ASC(?s) LIMIT 5"
        );
        assert_eq!(
            query("SELECT (?a AS ?x) (?x AS ?y) WHERE {}"),
            "SELECT ?x (?x AS ?y) WHERE {  BIND(?a AS ?x) }"
        );
        assert_eq!(
            query("SELECT (?x + ?y * ?z AS ?v) WHERE {}"),
            "SELECT (?x + ?y * ?z AS ?v) WHERE {  }"
        );
    }

    #[test]
    fn preserved_path_sequences() {
        let parser = SparqlParser::new().with_preserved_path_sequences();
        let original = parser
            .clone()
            .parse_query("ASK { SELECT ?x { ?x (<urn:p>/^<urn:q>)+ ?y } LIMIT 5 } LIMIT 1")
            .unwrap();
        let printed = original.to_string();
        assert_eq!(parser.parse_query(&printed).unwrap(), original, "{printed}");
    }
}

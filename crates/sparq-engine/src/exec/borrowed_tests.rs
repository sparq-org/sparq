use super::compiled_expr_tests::take_column_visits;
use super::*;
use crate::{BudgetExceeded, QueryBudget, QueryFailure};
use spargebra::algebra::OrderExpression;

const POOL: &str = r#"
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    <urn:p> <urn:q> "", "a", "abc", "ABC", "bcd", "Straße", "STRASSE", "éa", "İx", "a.c", "http://ex.org/a#b", "en",
    "abc"@en, "abc"@en-GB, "abc"@fr, ""@en, "abc"@en--ltr, "abc"@en--rtl, "bc"@en, "bc"@en--ltr,
    "abc"^^<urn:dt>, 1, 0, 70000000000, 1.5, 1e0, "x"^^xsd:integer, "1"^^xsd:byte, true, "maybe"^^xsd:boolean,
    "2020-01-01"^^xsd:date, "2020-01-01T00:00:00Z"^^xsd:dateTime, "bad"^^xsd:date,
    "+3"^^xsd:integer, "0042"^^xsd:decimal, "-0.0"^^xsd:double, "NaN"^^xsd:float, "INF"^^xsd:double, "300"^^xsd:byte,
    340282366920938463463374607431768211456, 99999999999999999999, 0.1000000000000000000000000000000000000000001, -7, -9223372036854775808,
    "2020-01-01T00:00:00Z"^^xsd:dateTimeStamp, "a𝄞bc", "a\nbc", "42", "4.5", " 7 ",
    <http://ex.org/a#b>, <http://ex.org/>, <urn:a>, <abc:>, _:b, <<( <urn:a> <urn:b> "abc" )>>,
    <<( <urn:a> <urn:b> 1 )>>, <<( <urn:a> <urn:b> 1.0 )>> .
"#;

const UPPERCASE_BEFORE: &str = r#"UCASE(STRBEFORE(UCASE(?x), "B")) = "A""#;

/// Expressions over `?x`, or over `?x` and `?y`.
const EXPRESSIONS: &[&str] = &[
    r#"CONTAINS(?x, "bc")"#,
    r#"CONTAINS(?x, "bc"@en)"#,
    r#"CONTAINS(LCASE(STR(?x)), "bc")"#,
    r#"CONTAINS(UCASE(?x), ?y)"#,
    r#"CONTAINS(?x, ?y)"#,
    r#"STRSTARTS(?x, "a")"#,
    r#"STRSTARTS(STR(?x), "http://ex")"#,
    r#"STRSTARTS(?x, SUBSTR(?y, 1, 1))"#,
    r#"STRENDS(?x, ?y)"#,
    r##"STRENDS(STR(?x), "#b")"##,
    r#"STR(?absent)"#,
    r#"isLiteral(?absent)"#,
    r#"STRLEN(?x)"#,
    r#"STRLEN(STR(?x)) > 3"#,
    r#"STR(?x)"#,
    r#"LCASE(?x)"#,
    r#"UCASE(?x)"#,
    r#"LANG(?x)"#,
    r#"DATATYPE(?x)"#,
    r#"SUBSTR(?x, 2)"#,
    r#"SUBSTR(?x, 0, 2)"#,
    r#"SUBSTR(?x, -1, 3)"#,
    r#"SUBSTR(?x, 2, 0)"#,
    r#"SUBSTR(?x, 2, -1)"#,
    r#"SUBSTR(?x, 40, 2)"#,
    r#"SUBSTR(?x, 9223372036854775807, 9223372036854775807)"#,
    r#"SUBSTR(?x, 9223372036854775808, 2)"#,
    r#"SUBSTR(?x, 1.0, 2)"#,
    r#"SUBSTR(?x, STRLEN(?x))"#,
    r#"SUBSTR(?x, 1, ?y)"#,
    r#"SUBSTR(?x, 1, 2.0)"#,
    r#"SUBSTR(LCASE(?x), 2, 1)"#,
    r#"STRBEFORE(?x, "b")"#,
    r#"STRBEFORE(?x, "bc"@en)"#,
    r#"STRBEFORE(?x, "")"#,
    r#"STRAFTER(?x, "a")"#,
    r#"STRAFTER(?x, "")"#,
    r#"STRBEFORE(?x, ?y)"#,
    r#"STRAFTER(?x, ?y)"#,
    r#"STRAFTER(LCASE(?x), "b")"#,
    r##"STRAFTER(STR(?x), "#")"##,
    r#"STRBEFORE(UCASE(SUBSTR(?x, 1)), "C")"#,
    r#"STRBEFORE(?x, "b") = "a""#,
    r#"STRAFTER(?x, "a") < "bd""#,
    r#"STRBEFORE(?x, "b") IN ("a")"#,
    UPPERCASE_BEFORE,
    r#"LANG(?x) = "en""#,
    r#"LANG(?x) != "" "#,
    r#"LANG(?x) = LANG(?y)"#,
    r#"LANG(?x) IN ("fr", "en")"#,
    r#"LANGMATCHES(LANG(?x), "EN")"#,
    r#"LANGMATCHES(LANG(?x), "*")"#,
    r#"LANGMATCHES(LANG(?x), "")"#,
    r#"LANGMATCHES(LANG(?x), "en-g")"#,
    r#"LANGMATCHES(?x, ?y)"#,
    r#"DATATYPE(?x) = <http://www.w3.org/2001/XMLSchema#integer>"#,
    r#"<http://www.w3.org/2001/XMLSchema#string> = DATATYPE(?x)"#,
    r#"DATATYPE(?x) = <urn:absent>"#,
    r#"DATATYPE(?x) = ?y"#,
    r#"STR(?x) = "abc""#,
    r#"STR(?x) = ?y"#,
    r#"STR(?x) = 1"#,
    r#"LCASE(?x) < "abd""#,
    r#"SUBSTR(?x, 1, 2) >= SUBSTR(?y, 1, 2)"#,
    r#"?x IN ("a", "abc", 1)"#,
    r#"?x IN ("a", "abc")"#,
    r#"LCASE(?x) IN ("a", ?y, STR(?y))"#,
    r#"STR(?x) IN (<urn:a>, "urn:a")"#,
    r#"?x IN (<urn:a>, <http://ex.org/>)"#,
    r#"?x NOT IN (?y, "a")"#,
    r#"?x IN (1, "abc")"#,
    r#"?x IN ()"#,
    r#"isIRI(?x)"#,
    r#"isBlank(?x)"#,
    r#"isLiteral(?x)"#,
    r#"isNumeric(?x)"#,
    r#"isIRI(STR(?x))"#,
    r#"!isLiteral(?x) || STRLEN(?x) = 3"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "^a.c$")"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "B", "i")"#,
    #[cfg(feature = "regex")]
    r#"REGEX(STR(?x), "B", "bad flags")"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "(")"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, 1)"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, ?y)"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "B", ?y)"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "^a.bc$", "s")"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "^bc$", "m")"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "a b c", "x")"#,
    #[cfg(feature = "regex")]
    r#"REGEX(?x, "a.c", "q")"#,
    r#"UCASE(?x) = UCASE(?y)"#,
    r#"UCASE(?x) IN ("ABC", "BCD")"#,
    r#"STRBEFORE(?x, "zz") = """#,
    r#"?x"#,
];

/// Expressions that compare a node with any term.
const NODES: &[&str] = &[
    "?x = ?y",
    "?x != ?y",
    "?x = <urn:a>",
    "<http://ex.org/> != ?x",
    "<urn:absent> = ?x",
    "sameTerm(?x, ?y)",
    "!sameTerm(<urn:a>, ?x)",
    "?x IN (<urn:a>, ?y)",
    "?x NOT IN (<urn:absent>, <urn:a>)",
    "?x != ?y && ?x != <urn:a> || sameTerm(?y, <urn:a>)",
];

/// Expressions that read a term's number.
const NUMERIC: &[&str] = &[
    "?x + 1",
    "?x - ?y",
    "?x * 2.5",
    "?x / ?y",
    "7 / ?x",
    "1e0 * ?x",
    "-?x",
    "-(-?x)",
    "+?x",
    "?x * \"2\"",
    "?x + true",
    "ABS(?x)",
    "CEIL(?x)",
    "FLOOR(?x / 10) * 10",
    "ROUND(?x)",
    "FLOOR(7.5)",
    "<http://www.w3.org/2001/XMLSchema#integer>(?x)",
    "<http://www.w3.org/2001/XMLSchema#decimal>(?x)",
    "<http://www.w3.org/2001/XMLSchema#double>(?x)",
    "<http://www.w3.org/2001/XMLSchema#float>(?x)",
    "<http://www.w3.org/2001/XMLSchema#string>(?x)",
    "<http://www.w3.org/2001/XMLSchema#boolean>(?x)",
    "<http://www.w3.org/2001/XMLSchema#date>(?x)",
    "<http://www.w3.org/2001/XMLSchema#dateTime>(?x)",
    "<http://www.w3.org/2001/XMLSchema#integer>(1.5)",
];

fn extension(query: &str) -> (Expression, Variable) {
    let query = spargebra::SparqlParser::new().parse_query(query).unwrap();
    let spargebra::Query::Select {
        pattern: GraphPattern::Project { inner, .. },
        ..
    } = query
    else {
        panic!("{query}")
    };
    let GraphPattern::Extend {
        expression,
        variable,
        ..
    } = *inner
    else {
        panic!("{inner}")
    };
    (expression, variable)
}

fn expression(text: &str) -> Expression {
    extension(&format!("SELECT * {{ ?x ?p ?y BIND({text} AS ?out) }}")).0
}

fn graph() -> Graph {
    Graph::load_str(POOL, "turtle").unwrap()
}

fn pairs(ids: &[Id]) -> Bindings {
    let vars = ["x", "y"].map(Variable::new_unchecked).to_vec();
    let rows = ids
        .iter()
        .flat_map(|&x| ids.iter().map(move |&y| Row::from_slice(&[x, y])))
        .collect();
    Bindings::unsorted(vars, rows)
}

#[test]
fn stored_terms_give_the_general_answer() {
    let graph = graph();
    let mut local = LocalVocab::for_dataset(&graph);
    let mut ids: Vec<Id> = graph.iter_ids().map(|t| t[2]).collect();
    ids.push(NO_ID);
    for term in [
        Literal::new_simple_literal("computed abc").into(),
        Literal::new_simple_literal("abc").into(),
        Literal::new_language_tagged_literal_unchecked("computed bc", "en").into(),
        Term::from(oxrdf::NamedNode::new_unchecked("urn:computed")),
        Literal::new_typed_literal("2.50", xsd::DECIMAL).into(),
        Literal::new_typed_literal("2021-02-03", xsd::DATE).into(),
        Literal::new_directional_language_tagged_literal_unchecked("abc", "ar", oxrdf::BaseDirection::Rtl).into(),
        oxrdf::BlankNode::new_unchecked("computed").into(),
        Term::Triple(Box::new(oxrdf::Triple::new(
            oxrdf::NamedNode::new_unchecked("urn:computed"),
            oxrdf::NamedNode::new_unchecked("urn:computed"),
            Literal::new_simple_literal("abc"),
        ))),
    ] {
        ids.push(local.intern(term));
    }
    let b = pairs(&ids);
    let out = Variable::new_unchecked("out");
    for text in EXPRESSIONS.iter().chain(NODES).chain(NUMERIC) {
        let e = expression(text);
        let compiled = compile_expr(&e, &b, &local);
        #[cfg(feature = "scalar-program")]
        let scalar = scalar_program::compile(&graph, &compiled, b.rows.len());
        #[cfg(feature = "scalar-program")]
        if *text == "UCASE(?x)" {
            assert!(matches!(scalar, scalar_program::Scalar::Flat(_)));
        }
        let mut want = Vec::new();
        for row in &b.rows {
            let general = eval_expr(&graph, &local, &b, row, &e).unwrap();
            let quick = eval_compiled(&graph, &local, &b, row, &compiled).unwrap();
            assert_eq!(
                format!("{quick:?}"),
                format!("{general:?}"),
                "{text} on {row:?}"
            );
            #[cfg(feature = "scalar-program")]
            {
                let flat = eval_scalar(&graph, &local, &b, row, &scalar).unwrap();
                assert_eq!(
                    format!("{flat:?}"),
                    format!("{general:?}"),
                    "scalar {text} on {row:?}"
                );
            }
            want.push(value_as_term(&general));
        }
        let mut vocab = LocalVocab::for_dataset(&graph);
        ids.iter().filter(|&&id| is_local(id)).for_each(|&id| {
            assert_eq!(vocab.intern(local.term(id).clone()), id);
        });
        let bound = extend_bindings(&graph, &mut vocab, pairs(&ids), &out, &e).unwrap();
        assert_eq!(bound.rows.len(), want.len());
        for (row, want) in bound.rows.iter().zip(want) {
            assert_eq!(term_of(&graph, &vocab, row[2]), want, "{text} on {row:?}");
            // One term has one id, wherever it was first seen.
            assert_eq!(
                want.as_ref().and_then(|t| graph.id_of(t)).unwrap_or(row[2]),
                row[2],
                "{text}"
            );
        }
    }
}

#[test]
fn nodes_are_compared_without_building_terms() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let is_node = |&id: &Id| !matches!(graph.dict().term_parts(id), dict::TermParts::Lit { .. });
    let stored = graph.iter_ids().map(|t| t[2]);
    let stored: Vec<Id> = stored.filter(|&id| !dict::is_inline(id)).collect();
    let nodes: Vec<Id> = stored.iter().copied().filter(is_node).collect();
    let triple = |id: Id| matches!(graph.dict().term_parts(id), dict::TermParts::Triple(_));
    let visits = |e: &str, x: Id, y: Id| {
        let b = pairs(&[x, y]);
        let compiled = compile_expr(&expression(e), &b, &local);
        take_column_visits();
        eval_compiled(&graph, &local, &b, &[x, y], &compiled).unwrap();
        #[cfg(feature = "scalar-program")]
        {
            let scalar = scalar_program::compile(&graph, &compiled, 2);
            // A list with a variable is the one that still loads its operands here.
            assert_eq!(scalar.reads_no_column(), e != "?x IN (<urn:a>, ?y)", "{e}");
            eval_scalar(&graph, &local, &b, &[x, y], &scalar).unwrap();
        }
        take_column_visits()
    };
    for &e in NODES {
        for &x in nodes.iter().filter(|&&x| !triple(x)) {
            for &y in &stored {
                assert_eq!(visits(e, x, y), 0, "{e}");
            }
        }
    }
    // Two triple terms with different objects can be equal.
    let triples: Vec<Id> = nodes.iter().copied().filter(|&id| triple(id)).collect();
    assert!(visits("?x = ?y", triples[0], triples[1]) > 0);
}

#[test]
fn covered_calls_build_no_terms() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let string = |s: &str| graph.id_of(&Literal::new_simple_literal(s).into()).unwrap();
    let b = pairs(&[string("abc"), string("bcd"), string("Straße")]);
    let mut general = Vec::new();
    for &text in EXPRESSIONS {
        let compiled = compile_expr(&expression(text), &b, &local);
        take_column_visits();
        for row in &b.rows {
            eval_compiled(&graph, &local, &b, row, &compiled).unwrap();
        }
        if take_column_visits() > 0 {
            general.push(text);
        }
    }
    // An integer has a text, a language and a datatype too.
    let compiled = compile_expr(
        &expression(r#"CONCAT(STR(?x), LANG(?x)) = STR(DATATYPE(?x))"#),
        &b,
        &local,
    );
    take_column_visits();
    eval_compiled(
        &graph,
        &local,
        &b,
        &[dict::INLINE_BASE + 7, NO_ID],
        &compiled,
    )
    .unwrap();
    assert_eq!(take_column_visits(), 0);
    for &text in NUMERIC {
        let compiled = compile_expr(&expression(text), &b, &local);
        let cast = matches!(&compiled, CompiledExpr::FunctionCall(spargebra::algebra::Function::Custom(_), args)
            if matches!(args.as_slice(), [CompiledExpr::Var(_)]));
        for id in [
            dict::INLINE_BASE + 7,
            graph
                .id_of(&Literal::new_typed_literal("1.5", xsd::DECIMAL).into())
                .unwrap(),
        ] {
            take_column_visits();
            eval_compiled(&graph, &local, &b, &[id, id], &compiled).unwrap();
            let general = text == "+?x" || (cast && !dict::is_inline(id));
            assert_eq!(take_column_visits(), usize::from(general), "{text} on {id}");
        }
    }
    let expected = [
        r#"CONTAINS(?x, "bc"@en)"#,
        r#"SUBSTR(?x, 9223372036854775808, 2)"#,
        r#"SUBSTR(?x, 1.0, 2)"#,
        r#"SUBSTR(?x, STRLEN(?x))"#,
        r#"SUBSTR(?x, 1, ?y)"#,
        r#"SUBSTR(?x, 1, 2.0)"#,
        r#"STRBEFORE(?x, "bc"@en)"#,
        r#"DATATYPE(?x) = ?y"#,
        r#"?x IN ("a", "abc", 1)"#,
        r#"?x IN (1, "abc")"#,
        r#"?x IN ()"#,
        // Invalid flags decline after reading STR. Its fallback now builds the term.
        #[cfg(feature = "regex")]
        r#"REGEX(STR(?x), "B", "bad flags")"#,
        #[cfg(feature = "regex")]
        r#"REGEX(?x, "(")"#,
        #[cfg(feature = "regex")]
        r#"REGEX(?x, ?y)"#,
        #[cfg(feature = "regex")]
        r#"REGEX(?x, "B", ?y)"#,
        r#"?x"#,
    ];
    assert_eq!(general, expected);
}

thread_local! {
    pub(super) static NUMBER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static FLOAT_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CAST_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn casts_check_for_an_inline_integer_before_looking_up_the_name() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let ids: Vec<_> = graph.iter_ids().map(|t| t[2]).collect();
    let b = pairs(&ids);
    for target in ["integer", "date"] {
        let e = expression(&format!("<http://www.w3.org/2001/XMLSchema#{target}>(?x)"));
        let compiled = compile_expr(&e, &b, &local);
        for &id in &ids {
            let row = [id, NO_ID];
            let want = eval_expr(&graph, &local, &b, &row, &e).unwrap();
            CAST_LOOKUPS.set(0);
            take_column_visits();
            let got = eval_compiled(&graph, &local, &b, &row, &compiled).unwrap();
            assert_eq!(format!("{got:?}"), format!("{want:?}"), "{target} on {id}");
            assert_eq!(
                take_column_visits(),
                usize::from(!dict::is_inline(id)),
                "{target} on {id}"
            );
            if !dict::is_inline(id) {
                assert_eq!(CAST_LOOKUPS.get(), 1, "{target} on {id}");
            }
        }
    }
}

#[test]
fn long_chains_walk_the_text_once_even_on_failure() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let abc = graph
        .id_of(&Literal::new_simple_literal("abc").into())
        .unwrap();
    let b = pairs(&[abc, dict::INLINE_BASE + 1]);
    for depth in [20, 40] {
        let chain = format!("{}?x{}", "LCASE(".repeat(depth), ")".repeat(depth));
        let compiled = compile_expr(&expression(&chain), &b, &local);
        for row in &b.rows {
            borrowed::READS.set(0);
            take_column_visits();
            let got = eval_compiled(&graph, &local, &b, row, &compiled).unwrap();
            if row[0] == abc {
                assert_eq!(
                    value_as_term(&got),
                    Some(Literal::new_simple_literal("abc").into())
                );
                assert_eq!(take_column_visits(), 0);
            } else {
                assert!(matches!(got, Value::Error));
                assert_eq!(take_column_visits(), 1);
            }
            assert_eq!(borrowed::READS.get(), depth, "{depth}");
        }
    }
}

#[test]
fn a_failed_walk_stops_at_the_next_unrelated_expression() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let abc = graph
        .id_of(&Literal::new_simple_literal("abc").into())
        .unwrap();
    let number = dict::INLINE_BASE + 1;
    let b = pairs(&[abc, number]);
    for (source, x, reads, visits) in [
        ("LCASE(UCASE(?x))", number, 2, 1),
        ("UCASE(LCASE(?x))", number, 2, 1),
        ("SUBSTR(LCASE(?x), 1)", number, 2, 1),
        ("STRBEFORE(LCASE(?x), 'a')", number, 3, 1),
        ("STRAFTER(LCASE(?x), 'a')", number, 3, 1),
        ("CONTAINS(LCASE(?x), 'a')", number, 3, 1),
        ("STRSTARTS(LCASE(?x), 'a')", number, 3, 1),
        ("STRENDS(LCASE(?x), 'a')", number, 3, 1),
        ("LANGMATCHES(LCASE(?x), 'en')", number, 3, 1),
        #[cfg(feature = "regex")]
        ("REGEX(LCASE(?x), 'a')", number, 2, 1),
        ("STRLEN(LCASE(?x))", number, 2, 1),
        // The second argument can cause a decline before the first is read.
        ("CONTAINS(LCASE(?x), ?y)", abc, 1, 2),
        // The inner calls below a different expression can borrow again.
        ("LCASE(CONCAT(UCASE(?x), ''))", abc, 2, 0),
        ("LCASE(IF(true, UCASE(?x), ''))", abc, 2, 0),
        ("LCASE(STRLEN(?x) + 1)", abc, 2, 0),
        // Comparisons only skip the left call when it was actually tried.
        ("UCASE(LCASE(?x)) = 'a'", number, 4, 1),
        ("UCASE(LCASE(?x)) < 'a'", number, 4, 1),
        // A failed string check leaves the left eligible and the right integer stays inline.
        ("UCASE(?x) = ?y", abc, 2, 0),
        ("UCASE(?x) < ?y", abc, 2, 0),
    ] {
        let row = [x, number];
        let e = expression(source);
        let compiled = compile_expr(&e, &b, &local);
        let want = eval_expr(&graph, &local, &b, &row, &e).unwrap();
        borrowed::READS.set(0);
        take_column_visits();
        let got = eval_compiled(&graph, &local, &b, &row, &compiled).unwrap();
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{source}");
        assert_eq!(borrowed::READS.get(), reads, "{source}");
        assert_eq!(take_column_visits(), visits, "{source}");
    }
}

#[test]
fn a_failed_list_operand_declines_before_reading_items() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let b = pairs(&[dict::INLINE_BASE + 1]);
    let row = &b.rows[0];
    let e = expression("LCASE(LCASE(?x)) IN ('a', 'b')");
    let compiled = compile_expr(&e, &b, &local);
    let CompiledExpr::In(a, list) = &compiled else {
        panic!()
    };
    borrowed::READS.set(0);
    assert_eq!(borrowed::any_equal(&graph, row, a, list), None);
    assert_eq!(borrowed::READS.get(), 3);
    assert!(matches!(
        eval_compiled(&graph, &local, &b, row, &compiled),
        Ok(Value::Error)
    ));
}

/// The text looked for in a list is made once.
#[test]
fn a_list_reads_its_operand_once() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let b = pairs(&[graph
        .id_of(&Literal::new_simple_literal("ABC").into())
        .unwrap()]);
    let list: Vec<String> = (0..50).map(|i| format!("\"{i}\"")).collect();
    let compiled = compile_expr(
        &expression(&format!("LCASE(LCASE(?x)) IN ({})", list.join(", "))),
        &b,
        &local,
    );
    borrowed::READS.set(0);
    assert!(matches!(
        eval_compiled(&graph, &local, &b, &b.rows[0], &compiled),
        Ok(Value::Bool(false))
    ));
    assert_eq!(borrowed::READS.get(), 3 + list.len());
}

#[test]
fn evaluation_limits_keep_the_general_path() {
    let graph = Graph::load_str(
        r#"<urn:s> <urn:p> "90000-01-01"^^<http://www.w3.org/2001/XMLSchema#date>, "abc" ."#,
        "turtle",
    )
    .unwrap();
    let local = LocalVocab::for_dataset(&graph);
    let b = pairs(&graph.iter_ids().map(|t| t[2]).collect::<Vec<_>>());
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    budget::with_budget(&strict, || {
        let e = compile_expr(&expression("STR(?x)"), &b, &local);
        for row in &b.rows {
            assert!(borrowed::resolve(&graph, &local, row, &e).is_none());
            take_column_visits();
            eval_compiled(&graph, &local, &b, row, &e).unwrap();
            assert_eq!(take_column_visits(), 1);
        }
    });
    let limits = QueryBudget {
        temporal_year_range: Some((-9999, 9999)),
        ..Default::default()
    };
    for text in [
        r#"STR(?x) = "abc""#,
        "isLiteral(?x)",
        "LANG(?x)",
        "DATATYPE(?x)",
        "STRLEN(STR(?x))",
        r#"?x IN ("abc")"#,
        "?x = <urn:p>",
        "sameTerm(<urn:p>, ?x)",
    ] {
        let e = expression(text);
        let compiled = compile_expr(&e, &b, &local);
        let run = |general: bool| {
            let results = b.rows.iter().map(|row| {
                budget::with_query_budget(&limits, Default::default(), false, || {
                    let value = if general {
                        eval_expr(&graph, &local, &b, row, &e)
                    } else {
                        eval_compiled(&graph, &local, &b, row, &compiled)
                    };
                    format!("{value:?}")
                })
            });
            results.collect::<Vec<_>>()
        };
        let want = run(true);
        assert!(want.iter().any(|v| v.starts_with("Err")), "{text} {want:?}");
        assert_eq!(run(false), want, "{text}");
    }
}

/// Compare the same column layout and input order in both loops. A private
/// pool lets the bypass cover every worker without affecting other tests.
/// The parallel size reads the same four rows again and again, so without
/// `SPARQ_FULL_DIFFERENTIALS` it runs a sample of the expressions.
#[test]
fn filter_bind_select_and_order_match_with_borrowing_disabled() {
    let graph = graph();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let abc = graph
        .id_of(&Literal::new_simple_literal("abc").into())
        .unwrap();
    let text = graph
        .id_of(&Literal::new_simple_literal("Straße").into())
        .unwrap();
    let b = pairs(&[abc, text, dict::INLINE_BASE + 1, NO_ID]);
    #[cfg(feature = "parallel")]
    let sizes = [b.rows.len(), PAR_THRESHOLD + 1];
    #[cfg(not(feature = "parallel"))]
    let sizes = [b.rows.len()];
    for n in sizes {
        let input = || {
            Bindings::unsorted(
                b.vars.clone(),
                b.rows.iter().cycle().take(n).cloned().collect(),
            )
        };
        for (i, &source) in EXPRESSIONS.iter().chain(NUMERIC).enumerate() {
            let sampled = i % 8 == 0 || source == "LANG(?x)";
            if n > b.rows.len() && !sampled && !super::full_differential_grid() {
                continue;
            }
            // SELECT expressions and BIND lower to the same Extend operator.
            let e = expression(source);
            let (expression, variable) =
                extension(&format!("SELECT ({source} AS ?out) WHERE {{ ?x ?p ?y }}"));
            assert_eq!(e, expression);
            let run = |disabled| {
                pool.broadcast(|_| {
                    borrowed::DISABLED.set(disabled);
                    borrowed::READS.set(0);
                });
                let mut local = LocalVocab::for_dataset(&graph);
                let bound = pool.install(|| {
                    extend_bindings(&graph, &mut local, input(), &variable, &expression).unwrap()
                });
                if source == "LANG(?x)" {
                    // Only the BIND resolver reads LANG itself as a text expression.
                    let reads: usize = pool.broadcast(|_| borrowed::READS.get()).iter().sum();
                    assert_eq!(reads, if disabled { 0 } else { n });
                }
                pool.install(|| {
                    let mut filtered = input();
                    apply_filter_scalar(&graph, &local, &mut filtered, &e).unwrap();
                    let mut ordered = input();
                    order_bindings(
                        &graph,
                        &local,
                        &mut ordered,
                        &[OrderExpression::Desc(e.clone())],
                        Some(10),
                    )
                    .unwrap();
                    (
                        bound.rows,
                        local.terms,
                        local.ids,
                        filtered.rows,
                        ordered.rows,
                    )
                })
            };
            let reference = run(true);
            let actual = run(false);
            assert!(actual == reference, "{source} on {n} rows");
        }
    }
}

#[test]
fn in_declines_before_an_uncertain_hit_and_evaluates_an_empty_list_operand() {
    let graph = graph();
    let local = LocalVocab::for_dataset(&graph);
    let b = pairs(&[graph
        .id_of(&Literal::new_simple_literal("abc").into())
        .unwrap()]);
    for (items, quick) in [(r#""abc", 1"#, Some(true)), (r#"1, "abc""#, None)] {
        let e = expression(&format!("?x IN ({items})"));
        let compiled = compile_expr(&e, &b, &local);
        let CompiledExpr::In(a, list) = &compiled else {
            panic!()
        };
        assert_eq!(borrowed::any_equal(&graph, &b.rows[0], a, list), quick);
        assert!(matches!(
            eval_compiled(&graph, &local, &b, &b.rows[0], &compiled),
            Ok(Value::Bool(true))
        ));
    }
    let e = expression("<urn:missing>(?x) IN ()");
    let want = eval_expr(&graph, &local, &b, &b.rows[0], &e).unwrap_err();
    let compiled = compile_expr(&e, &b, &local);
    assert_eq!(
        eval_compiled(&graph, &local, &b, &b.rows[0], &compiled).unwrap_err(),
        want
    );
}

#[test]
fn numeric_capacity_preserves_operand_validation_order() {
    use crate::EvaluationCapacity::{NumericRepresentation, TemporalYear};
    let graph = Graph::load_str(
        r#"@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
           <urn:s> <urn:p> 340282366920938463463374607431768211456, "90000-01-01"^^xsd:date ."#,
        "turtle",
    )
    .unwrap();
    let local = LocalVocab::for_dataset(&graph);
    let b = pairs(&graph.iter_ids().map(|t| t[2]).collect::<Vec<_>>());
    let limits = QueryBudget {
        strict_numeric_capacity: true,
        temporal_year_range: Some((-9999, 9999)),
        ..Default::default()
    };
    let row = b
        .rows
        .iter()
        .find(|r| {
            let dict::TermParts::Lit { datatype, .. } = graph.dict().term_parts(r[0]) else {
                return false;
            };
            datatype == xsd::INTEGER.as_str() && r[0] != r[1]
        })
        .unwrap();
    for (source, cause) in [
        ("?x + ?y", TemporalYear),
        ("?x + 1", NumericRepresentation),
        ("-?x", NumericRepresentation),
        ("ABS(?x)", NumericRepresentation),
    ] {
        let e = expression(source);
        let compiled = compile_expr(&e, &b, &local);
        for general in [true, false] {
            budget::with_budget(&limits, || {
                if general {
                    let _ = eval_expr(&graph, &local, &b, row, &e);
                } else {
                    let _ = eval_compiled(&graph, &local, &b, row, &compiled);
                }
                assert_eq!(
                    budget::failure(),
                    Some(QueryFailure::Capacity(cause)),
                    "{source}"
                );
            });
        }
    }
}

#[test]
fn computed_terms_are_charged_once_at_interning() {
    let graph = Graph::load_str(r#"<urn:s> <urn:p> "ßb", "abc", "ABC" ."#, "turtle").unwrap();
    let input = |s: &str| graph.id_of(&Literal::new_simple_literal(s).into()).unwrap();
    let ids = [input("ßb"), input("abc")];
    let result = Term::from(Literal::new_simple_literal("SSB"));
    let cost = 2 * local_term_bytes(&result);
    let e = expression("UCASE(?x)");
    let out = Variable::new_unchecked("out");
    for disabled in [true, false] {
        borrowed::DISABLED.set(disabled);
        borrowed::READS.set(0);
        for cap in [cost - 1, cost] {
            let budget = QueryBudget {
                max_bytes: Some(cap),
                ..Default::default()
            };
            budget::with_budget(&budget, || {
                let mut local = LocalVocab::for_dataset(&graph);
                let b = pairs(&ids);
                let tree = compile_expr(&e, &b, &local);
                let resolved = borrowed::resolve(&graph, &local, &b.rows[0], &tree);
                assert_eq!(resolved, (!disabled).then(|| Err(result.clone())));
                assert_eq!(budget::failure(), None);
                let bound = extend_bindings(&graph, &mut local, b, &out, &e).unwrap();
                assert_eq!(
                    budget::failure(),
                    (cap < cost).then_some(QueryFailure::Budget(BudgetExceeded::Bytes))
                );
                assert_eq!(local.terms, std::slice::from_ref(&result));
                // A query that has failed does not start another loop.
                let again = extend_bindings(&graph, &mut local, pairs(&ids), &out, &e);
                assert_eq!(again.ok().map(|b| b.rows), (cap >= cost).then_some(bound.rows));
                assert_eq!(local.terms.len(), 1);
                assert_eq!(
                    budget::failure(),
                    (cap < cost).then_some(QueryFailure::Budget(BudgetExceeded::Bytes))
                );
            });
        }
        assert_eq!(borrowed::READS.get() == 0, disabled);
    }
}

#[test]
fn query_limits_match_with_and_without_borrowing() {
    use std::sync::{atomic::AtomicBool, Arc};
    let graph = Graph::load_str(
        r#"<urn:a> <urn:p> "ßb" . <urn:b> <urn:p> "abc" ."#,
        "turtle",
    )
    .unwrap();
    let query = crate::PreparedQuery::parse(
        r#"SELECT (UCASE(?x) AS ?upper) ?part WHERE {
            ?s <urn:p> ?x FILTER(STRLEN(?x) > 0) BIND(SUBSTR(?x, 2) AS ?part)
        } ORDER BY LCASE(?x)"#,
    )
    .unwrap();
    let run = |budget: &QueryBudget, disabled| {
        borrowed::DISABLED.set(disabled);
        borrowed::READS.set(0);
        let result =
            crate::query_prepared_with_budget_detailed(&graph, &query, budget).map(|r| r.rows);
        if result.is_ok() {
            assert_eq!(borrowed::READS.get() == 0, disabled);
        }
        result
    };
    let ok = QueryBudget {
        max_rows: Some(2),
        max_bytes: Some(4096),
        ..Default::default()
    };
    let want = run(&ok, true).unwrap();
    assert_eq!(want.len(), 2);
    assert_eq!(run(&ok, false).unwrap(), want);
    for (budget, reason) in [
        (
            QueryBudget {
                max_rows: Some(1),
                ..Default::default()
            },
            BudgetExceeded::Rows,
        ),
        (
            QueryBudget {
                max_bytes: Some(64),
                ..Default::default()
            },
            BudgetExceeded::Bytes,
        ),
        (
            QueryBudget {
                deadline: Some(std::time::Instant::now()),
                ..Default::default()
            },
            BudgetExceeded::Deadline,
        ),
        (
            QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true))),
            BudgetExceeded::Cancelled,
        ),
    ] {
        assert_eq!(run(&budget, true), Err(QueryFailure::Budget(reason)));
        assert_eq!(run(&budget, false), Err(QueryFailure::Budget(reason)));
    }
}

#[test]
fn dictionary_reads_cover_compressed_and_pending_terms() {
    let mut graph = Graph::load_str_compressed(r#"<urn:s> <urn:p> "Stored" ."#, "turtle").unwrap();
    crate::update_in_place(&mut graph, r#"INSERT DATA { <urn:s> <urn:p> "Pending" }"#).unwrap();
    assert!(graph.store().is_compressed());
    assert_eq!(graph.store().overlay_len(), 1);
    let local = LocalVocab::for_dataset(&graph);
    let ids: Vec<_> = graph.iter_ids().map(|t| t[2]).collect();
    assert_eq!(ids.len(), 2);
    let b = pairs(&ids);
    for source in [
        "LCASE(?x)",
        "STRLEN(?x)",
        "STRBEFORE(?x, 'e')",
        "STRENDS(?x, ?y)",
    ] {
        let e = expression(source);
        let compiled = compile_expr(&e, &b, &local);
        for row in &b.rows {
            take_column_visits();
            let value = eval_compiled(&graph, &local, &b, row, &compiled).unwrap();
            assert_eq!(take_column_visits(), 0, "{source} {row:?}");
            let general = eval_expr(&graph, &local, &b, row, &e).unwrap();
            assert_eq!(
                value_as_term(&value),
                value_as_term(&general),
                "{source} {row:?}"
            );
        }
    }
}

/// A dictionary can record `rdf:langString` for a tag with a direction. Both evaluators then
/// follow the tag, like the term that the dictionary builds.
#[test]
fn the_language_slot_decides_the_datatype() {
    let mut dict = dict::Dict::new();
    let iri = dict.intern_iri("urn:s");
    let slots = ["en--ltr", "en", "en--up", "en--xyz"];
    let ids = slots
        .map(|slot| dict.intern_lit("abc", oxrdf::vocab::rdf::LANG_STRING.as_str(), Some(slot)));
    let graph = Graph::from_parts(dict, ids.iter().map(|&id| [iri, iri, id]).collect());
    let local = LocalVocab::for_dataset(&graph);
    let b = pairs(&ids);
    for (text, want) in [
        ("DATATYPE(?x)", None),
        (
            "DATATYPE(?x) = <http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString>",
            Some([true, false, false, false]),
        ),
        (
            "DATATYPE(?x) = <http://www.w3.org/1999/02/22-rdf-syntax-ns#langString>",
            Some([false, true, true, true]),
        ),
        ("UCASE(?x)", None),
        ("CONTAINS(?x, LCASE(?x))", Some([true; 4])),
    ] {
        let e = expression(text);
        let compiled = compile_expr(&e, &b, &local);
        for (i, &id) in ids.iter().enumerate() {
            let row = [id, id];
            let quick = eval_compiled(&graph, &local, &b, &row, &compiled).unwrap();
            let general = eval_expr(&graph, &local, &b, &row, &e).unwrap();
            assert_eq!(format!("{quick:?}"), format!("{general:?}"), "{text} {i}");
            if let Some(want) = want {
                assert_eq!(value_as_term(&quick), value_as_term(&Value::Bool(want[i])), "{text} {i}");
            } else if text == "UCASE(?x)" {
                assert_eq!(str_lit(&quick), Some(("ABC".into(), Some(slots[i].into()))));
            }
        }
    }
}

/// A plain comparison leaves case conversion of tagged text to the typed evaluator.
/// Finding a match may require the inner conversion. BIND makes the tagged result once.
#[test]
fn tagged_strings_are_read_once() {
    let graph = Graph::load_str(r#"<urn:s> <urn:p> "abc"@en, "ABC"@en ."#, "turtle").unwrap();
    let mut local = LocalVocab::for_dataset(&graph);
    let abc = Literal::new_language_tagged_literal_unchecked("abc", "en");
    let b = pairs(&[graph.id_of(&abc.into()).unwrap()]);
    let row = &b.rows[0];
    for (source, changes, expected) in [
        (r#"UCASE(?x) = "ABC""#, 0, None),
        (r#"UCASE(?x) < "B""#, 0, None),
        (r#"UCASE(?x) IN ("ABC")"#, 0, None),
        (UPPERCASE_BEFORE, 1, None),
        (r#"UCASE(STRAFTER(UCASE(?x), "A")) = "BC""#, 1, None),
        (r#"UCASE(STRAFTER(UCASE(?x), "Z")) = """#, 2, Some(true)),
    ] {
        let compiled = compile_expr(&expression(source), &b, &local);
        borrowed::CASE_CHANGES.set(0);
        let quick = match &compiled {
            CompiledExpr::Equal(a, c) => borrowed::equal(&graph, row, a, c).ok(),
            CompiledExpr::Less(a, c) => borrowed::strings(&graph, row, a, c)
                .ok()
                .map(|(x, y)| x < y),
            CompiledExpr::In(a, list) => borrowed::any_equal(&graph, row, a, list),
            _ => panic!("{source}"),
        };
        assert_eq!(quick, expected, "{source}");
        assert_eq!(borrowed::CASE_CHANGES.get(), changes, "{source}");
    }
    let compiled = compile_expr(&expression("UCASE(?x)"), &b, &local);
    borrowed::CASE_CHANGES.set(0);
    let id = borrowed::resolve(&graph, &local, row, &compiled)
        .expect("covered")
        .expect("stored");
    assert_eq!(borrowed::CASE_CHANGES.get(), 1);
    assert_eq!(term_of(&graph, &local, id), Some(Literal::new_language_tagged_literal_unchecked("ABC", "en").into()));
    let compiled = compile_expr(&expression("SUBSTR(?x, 2)"), &b, &local);
    let term = borrowed::resolve(&graph, &local, row, &compiled)
        .expect("covered")
        .expect_err("new");
    assert_eq!(term, Literal::new_language_tagged_literal_unchecked("bc", "en").into());
    let id = local.intern(term);
    assert_eq!(borrowed::resolve(&graph, &local, row, &compiled), Some(Ok(id)));
}

/// The compressed form of a graph holds the same terms.
#[test]
fn compressed_graphs_give_the_general_answer() {
    let graph = Graph::load_str_compressed(POOL, "turtle").unwrap();
    assert!(graph.store().is_compressed());
    let local = LocalVocab::for_dataset(&graph);
    let ids: Vec<Id> = graph.iter_ids().map(|t| t[2]).collect();
    let b = pairs(&ids);
    for text in EXPRESSIONS.iter().chain(NODES).chain(NUMERIC) {
        let e = expression(text);
        let compiled = compile_expr(&e, &b, &local);
        for (i, &x) in ids.iter().enumerate() {
            let row = [x, ids[(i + 1) % ids.len()]];
            let quick = eval_compiled(&graph, &local, &b, &row, &compiled).unwrap();
            let general = eval_expr(&graph, &local, &b, &row, &e).unwrap();
            assert_eq!(format!("{quick:?}"), format!("{general:?}"), "{text} on {row:?}");
        }
    }
}

#[test]
fn numeric_comparisons_borrow_valid_operands_and_preserve_errors() {
    let ttl = format!(
        r#"{POOL}
        <urn:s> <urn:p> 9007199254740992, 9007199254740993, 0.1, 0.10000000000000000000000000000000001,
            "0.1"^^xsd:float, "16777217"^^xsd:float, "bad"^^xsd:double, "-1"^^xsd:unsignedInt,
            " 7 "^^xsd:integer, "+007"^^xsd:short, "123.45"^^xsd:integer, "0"^^xsd:positiveInteger,
            "NaN"^^xsd:double, "-INF"^^xsd:float, 0e0, -0e0 ."#
    );
    let graph = Graph::load_str_compressed(&ttl, "turtle").unwrap();
    let mut local = LocalVocab::for_dataset(&graph);
    let mut ids: Vec<_> = graph.iter_ids().map(|t| t[2]).collect();
    let computed = local.intern(Literal::new_typed_literal("9.90", xsd::DECIMAL).into());
    let iri = local.intern(oxrdf::NamedNode::new_unchecked("urn:local").into());
    ids.extend([NO_ID, computed, iri]);
    let mut seed = 173_u64;
    let mut pick = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        ids[((seed >> 32) as usize) % ids.len()]
    };
    let vars = ["x", "y"].map(Variable::new_unchecked).to_vec();
    let rows = (0..2048)
        .map(|_| Row::from_slice(&[pick(), pick()]))
        .collect();
    let b = Bindings::unsorted(vars, rows);
    for source in [
        "?x = ?y",
        "?x < ?y",
        "?x != ?x",
        "?x + 1 <= ?y",
        "?x / ?y > ?x",
        "?x * 1.0 = ?y",
        "-?x >= ?y",
        "+?x = ?y",
        "?x - ?y",
        "?x + ?y",
        "?x * ?y",
        "?x / ?y",
        "ABS(?x) = ?y",
        "?x * 2 = 14",
        "?x + 1 > 0",
        "0.1 <= ?x",
        "?x = 9007199254740993",
        "1 / ?x",
    ] {
        let expr = expression(source);
        let compiled = compile_expr(&expr, &b, &local);
        for row in &b.rows {
            let want = eval_expr(&graph, &local, &b, row, &expr);
            let got = eval_compiled(&graph, &local, &b, row, &compiled);
            assert_eq!(
                format!("{got:?}"),
                format!("{want:?}"),
                "{source} on {row:?}"
            );
        }
    }

    let id = |value, dt| {
        graph
            .id_of(&Literal::new_typed_literal(value, dt).into())
            .unwrap()
    };
    let large = id("9007199254740993", xsd::INTEGER);
    let huge = id("340282366920938463463374607431768211456", xsd::INTEGER);
    let float = id("0.1", xsd::FLOAT);
    let decimal = id("0.1", xsd::DECIMAL);
    let nan = id("NaN", xsd::DOUBLE);
    for (source, row, expected) in [
        ("?x < ?y", [large, huge], true),
        ("?x = ?y", [huge, large], false),
        ("?x = ?y", [float, decimal], true),
        ("?x > ?y", [decimal, float], false),
        ("?x = ?y", [nan, nan], false),
        ("?x <= ?y", [nan, large], false),
        ("?x = ABS(?y)", [decimal, decimal], true),
        ("?x / 2 < ?y", [float, decimal], true),
    ] {
        let e = compile_expr(&expression(source), &b, &local);
        take_column_visits();
        let value = eval_compiled(&graph, &local, &b, &row, &e).unwrap();
        assert!(
            matches!(value, Value::Bool(v) if v == expected),
            "{source} {value:?}"
        );
        assert_eq!(take_column_visits(), 0, "{source} on {row:?}");
    }
    let var = CompiledExpr::Var(Some(0));
    let negative = CompiledExpr::UnaryMinus(Box::new(var.clone()));
    assert!(eval_compiled_exact_lexical(&graph, &local, &[iri], &var).is_none());
    let signed = eval_compiled_exact_lexical(&graph, &local, &[large], &negative);
    assert_eq!(signed.as_deref(), Some("-9007199254740993"));
    for id in [large, computed, id("+007", xsd::SHORT)] {
        let digits = eval_compiled_exact_lexical(&graph, &local, &[id], &var);
        assert!(matches!(digits, Some(std::borrow::Cow::Borrowed(_))));
    }
}

/// A float and a double use their cached values at their own precision. Integers and decimals
/// still need the original type and digits. The same rules apply to newly inserted terms.
#[test]
fn numeric_operands_use_the_stored_type_and_cache() {
    let mut graph = Graph::load_str_compressed(
        r#"@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
           <urn:s> <urn:p> "16777217"^^xsd:float, "-0.0"^^xsd:double, "NaN"^^xsd:float,
               "256"^^xsd:unsignedByte, "-7"^^xsd:short, <urn:iri>, _:b ."#,
        "turtle",
    )
    .unwrap();
    crate::update_in_place(
        &mut graph,
        "INSERT DATA { <urn:s> <urn:p> 1.25e0, 1.25, 7 }",
    )
    .unwrap();
    assert_eq!(graph.store().overlay_len(), 3);
    let local = LocalVocab::for_dataset(&graph);
    let b = pairs(&[NO_ID]);
    let expr = expression("?x * 1");
    let compiled = compile_expr(&expr, &b, &local);
    for (lexical, datatype, reads, hits) in [
        ("16777217", xsd::FLOAT, 1, 1),
        ("-0.0", xsd::DOUBLE, 1, 1),
        ("1.25e0", xsd::DOUBLE, 1, 1),
        ("NaN", xsd::FLOAT, 1, 0),
        ("256", xsd::UNSIGNED_BYTE, 1, 0),
        ("-7", xsd::SHORT, 1, 0),
        ("1.25", xsd::DECIMAL, 1, 0),
        ("7", xsd::INTEGER, 0, 0),
    ] {
        let id = graph
            .id_of(&Literal::new_typed_literal(lexical, datatype).into())
            .unwrap();
        let row = [id, NO_ID];
        let want = eval_expr(&graph, &local, &b, &row, &expr).unwrap();
        NUMBER_READS.set(0);
        FLOAT_HITS.set(0);
        take_column_visits();
        let got = eval_compiled(&graph, &local, &b, &row, &compiled).unwrap();
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{lexical}");
        assert_eq!(
            (NUMBER_READS.take(), FLOAT_HITS.take()),
            (reads, hits),
            "{lexical}"
        );
        assert_eq!(take_column_visits(), 0, "{lexical}");
    }

    // A failed plain string check already knows that a nonliteral is not a numeric operand.
    let iris: Vec<_> = graph
        .iter_ids()
        .map(|t| t[2])
        .filter(|&id| !dict::is_literal_id(graph.dict(), id))
        .collect();
    assert_eq!(iris.len(), 2);
    for source in ["?x = ?y", "?x < ?y", "?x = <urn:iri>", "<urn:iri> = ?x"] {
        let e = expression(source);
        let compiled = compile_expr(&e, &b, &local);
        for row in [[iris[0], iris[1]], [iris[1], iris[0]]] {
            let want = eval_expr(&graph, &local, &b, &row, &e).unwrap();
            NUMBER_READS.set(0);
            let got = eval_compiled(&graph, &local, &b, &row, &compiled).unwrap();
            assert_eq!(format!("{got:?}"), format!("{want:?}"));
            assert_eq!(NUMBER_READS.take(), 0, "{source} on {row:?}");
        }
    }
}

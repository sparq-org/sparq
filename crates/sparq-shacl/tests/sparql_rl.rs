#![cfg(feature = "sparql-rl")]

use sparq_shacl::sparql_rl::{parse, Element, ErrorKind, Statement};

const BASE: &str = "http://example.org/rules/";

#[test]
fn preserves_directive_scope_and_ordered_rule_elements() {
    let source = r#"BASE <../>
PREFIX ex: <vocab/>
VERSION '1.2'
IMPORTS <library.srl>
DATA { ex:a ex:p 1 }
RULE ex:rule { ?s ex:count ?n } WHERE GROUND {
    ?s ex:p ?o .
    FILTER(?o > 0)
    SET($x := ?o + 1)
    NOT GROUND { ?s ex:excluded true FILTER(isIRI(?s)) }
    GROUP BY ?s { ?s ex:p ?v SET(?w := ?v * 2) }
        [ ?n := COUNT(DISTINCT ?v), $m := SUM(?w) ]
}
PREFIX ex: <other/>
RULE {} WHERE {}
"#;
    let doc = parse(source, BASE).unwrap();
    assert_eq!(doc.statements.len(), 8);
    assert_eq!(doc.statements[0], Statement::Base("<../>"));
    assert_eq!(
        doc.statements[1],
        Statement::Prefix {
            prefix: "ex:",
            iri: "<vocab/>"
        }
    );
    assert_eq!(doc.statements[2], Statement::Version("'1.2'"));
    assert_eq!(doc.statements[3], Statement::Imports("<library.srl>"));
    assert_eq!(doc.statements[4], Statement::Data("{ ex:a ex:p 1 }"));
    let Statement::Rule(rule) = &doc.statements[5] else {
        panic!("rule")
    };
    assert_eq!(rule.name, Some("ex:rule"));
    assert_eq!(rule.head, "{ ?s ex:count ?n }");
    assert!(rule.base_only);
    assert_eq!(rule.body.len(), 5);
    assert_eq!(rule.body[0], Element::Triples("?s ex:p ?o ."));
    assert_eq!(rule.body[1], Element::Filter("(?o > 0)"));
    assert_eq!(
        rule.body[2],
        Element::Assignment {
            variable: "$x",
            expression: "?o + 1"
        }
    );
    let Element::Negation { base_only, body } = &rule.body[3] else {
        panic!("negation")
    };
    assert!(base_only);
    assert_eq!(body.len(), 2);
    let Element::Group {
        keys,
        body,
        assignments,
    } = &rule.body[4]
    else {
        panic!("group")
    };
    assert_eq!(keys, &["?s"]);
    assert_eq!(body.len(), 2);
    assert_eq!(assignments[0].variable, "?n");
    assert_eq!(assignments[0].function, "COUNT(DISTINCT ?v)");
    assert_eq!(assignments[1].variable, "$m");
    assert_eq!(assignments[1].function, "SUM(?w)");
    assert_eq!(
        doc.statements[6],
        Statement::Prefix {
            prefix: "ex:",
            iri: "<other/>"
        }
    );
}

#[test]
fn lexical_boundaries_escapes_and_comments() {
    for source in [
        "# comment at EOF",
        "bAsE <http://example/> pReFiX : <v/> rUlE {} wHeRe { ?é :p-1 'x#y'@EN--rtl }",
        r#"PREFIX : <http://example/> DATA { :a :p '''long ' " # text''' ; :q "\u0041\\uD800" }"#,
        "PREFIX : <http://example/> DATA { :a :p 1.0e+2, -.5, +3, true, FALSE }",
        "PREFIX : <http://example/> RULE {} WHERE { ?s :p ?x FILTER(?x+1*2 < 10 && ?x NOT IN (2,3)) }",
        "PREFIX : <http://example/> DATA { :a\\~b :p%20x :o. }",
        "PREFIX : <http://example/> RULE { :a :p <<( :a :p <<( :b :p :c )>> )>> } WHERE {}",
        "PREFIX : <http://example/> RULE {} WHERE { ?s ^(:p/^:q) ?o }",
        "PREFIX : <http://example/> RULE {} WHERE { SET(?t := <<( ?s :p <<( ?a :q ?b )>> )>>) }",
        "PREFIX : <http://example/> DATA { << :a :p :b ~:r >> :q [ :p (1 2) ] }",
    ] { assert!(parse(source, BASE).is_ok(), "{source}: {:?}", parse(source, BASE)); }
    for source in [
        "RULE {} WHERE {} garbage",
        "RULE {} WHERE { :s :p :o } PREFIX : <http://example/>",
        "PREFIX : <http://example/> DATA { :a :p 1. . }",
        "PREFIX : <http://example/> DATA { :a :p _:b. ; :q 2 }",
        "PREFIX : <http://example/> DATA { :a :p 'a'@en--LTR }",
        "PREFIX : <http://example/> DATA { :a :p 'a'@en--sideways }",
        r"DATA { <urn:a> <urn:p> '\uD800' }",
        r"DATA { <urn:a> <urn:p> '\U00110000' }",
        r"DATA { <urn:a> <urn:p> '\q' }",
        r"DATA { <urn:\uDFFF> <urn:p> 1 }",
        "DATA { <urn:a> <urn:p> 'unterminated }",
        "DATA { <space iri> <urn:p> 1 }",
        "DATA { <urn:a> <urn:p> 1 }\u{a0}",
    ] {
        assert_eq!(
            parse(source, BASE).unwrap_err().kind,
            ErrorKind::Syntax,
            "{source}"
        );
    }
}

#[test]
fn grammar_modes_exclude_broader_sparql_and_data_variables() {
    for body in [
        "OPTIONAL { ?s ?p ?o }",
        "{ ?s ?p ?o } UNION { ?s ?p ?o }",
        "BIND(1 AS ?v)",
        "VALUES ?v { 1 }",
        "SERVICE <urn:remote> { ?s ?p ?o }",
        "?s <urn:p>* ?o",
        "?s <urn:p>+ ?o",
        "?s <urn:p>|<urn:q> ?o",
        "FILTER(BOUND(?v))",
        "SET(?v := RAND())",
        "FILTER(COUNT(?x)>1)",
        "NOT { NOT {} }",
        "NOT DATA {}",
        "NOT { SET(?v := 1) }",
        "NOT { GROUP {} [] }",
        "GROUP { NOT {} } []",
        "GROUP { GROUP {} [] } []",
        "GROUP BY {} []",
        "GROUP {} [?n := SUM(DISTINCT ?v)]",
        "GROUP {} [?n := MIN(*)]",
        "GROUP {} [?n := COUNT(?v+1)]",
        "GROUP {} [?n := COUNT(*),]",
        "GROUP {} [?n := AVG(?v)]",
        "FILTER STR()",
        "FILTER STR(1,2)",
        "SET(?x := (1<2<3))",
        "SET(?x := <<( <<( ?s <urn:p> ?o )>> <urn:p> ?o )>>)",
    ] {
        let source = format!("RULE {{}} WHERE {{ {body} }}");
        assert_eq!(
            parse(&source, BASE).unwrap_err().kind,
            ErrorKind::Syntax,
            "{source}"
        );
    }
    for data in [
        "?s <urn:p> 1",
        "<urn:s> ?p 1",
        "<urn:s> <urn:p> ?o",
        "<urn:s> <urn:p> <<( ?s <urn:p> 1 )>>",
        "<urn:s> <urn:p> 1 ~?r",
    ] {
        assert!(
            parse(&format!("DATA {{ {data} }}"), BASE).is_err(),
            "{data}"
        );
    }
    assert!(parse("RULE { <urn:s> <urn:p>/<urn:q> ?o } WHERE {}", BASE).is_err());
    assert!(parse("RULE {} WHERE DATA {}", BASE).is_err());
    // Syntax succeeds even when later stages must reject the rule.
    assert!(parse(
        "RULE { ?unbound <urn:p> 1 } WHERE { SET(?x := ?missing) SET(?x := 2) }",
        BASE
    )
    .is_ok());
    assert!(parse(
        "RULE { ?s <urn:p> 1 } WHERE { ?s <urn:q> 1 NOT { ?s <urn:p> 1 } }",
        BASE
    )
    .is_ok());
}

#[test]
fn builtin_arity_and_aggregate_grammar() {
    for expr in [
        "NOW()",
        "UUID()",
        "STRUUID()",
        "BNODE()",
        "BNODE('x')",
        "CONCAT()",
        "CONCAT('a','b')",
        "SUBSTR('abc',1)",
        "REGEX('x','x','i')",
        "REPLACE('a','a','b','i')",
        "IF(true,1,2)",
        "STRLANGDIR('x','en','ltr')",
        "TRIPLE(<urn:s>,<urn:p>,1)",
        "<urn:custom>()",
    ] {
        assert!(
            parse(&format!("RULE {{}} WHERE {{ SET(?v := {expr}) }}"), BASE).is_ok(),
            "{expr}"
        );
    }
    assert!(parse("RULE {} WHERE { GROUP {} [?a := COUNT(DISTINCT *), ?b := MIN(?x), ?c := MAX(?x)] GROUP BY ?x {} [] }", BASE).is_ok());
}

#[test]
fn errors_have_original_positions_and_limits_are_distinct() {
    let error = parse("# é\r\nRULE {}\rWHERE {\n  @\n}", BASE).unwrap_err();
    assert_eq!((error.line, error.column, error.offset), (4, 3, 24));
    assert_eq!(error.kind, ErrorKind::Syntax);
    assert!(parse("", "relative").is_err());
    let deep = format!(
        "RULE {{}} WHERE {{ FILTER({}1{}) }}",
        "(".repeat(100),
        ")".repeat(100)
    );
    assert_eq!(parse(&deep, BASE).unwrap_err().kind, ErrorKind::Limit);
    let long = " ".repeat(1_048_577);
    assert_eq!(parse(&long, BASE).unwrap_err().kind, ErrorKind::Limit);
    assert!(parse(&" ".repeat(1_048_576), BASE).is_ok());
    let flat = "RULE {} WHERE {}\n".repeat(2000);
    assert_eq!(parse(&flat, BASE).unwrap().statements.len(), 2000);
}

// A test-only concrete-syntax writer: no serialization API is added in this round.
fn write_body(elements: &[Element<'_>]) -> String {
    elements
        .iter()
        .map(|element| match element {
            Element::Triples(text) => text.to_string(),
            Element::Filter(text) => format!("FILTER {text}"),
            Element::Assignment {
                variable,
                expression,
            } => format!("SET({variable} := {expression})"),
            Element::Negation { base_only, body } => format!(
                "NOT {}{{ {} }}",
                if *base_only { "GROUND " } else { "" },
                write_body(body)
            ),
            Element::Group {
                keys,
                body,
                assignments,
            } => format!(
                "GROUP {}{{ {} }} [{}]",
                if keys.is_empty() {
                    String::new()
                } else {
                    format!("BY {} ", keys.join(" "))
                },
                write_body(body),
                assignments
                    .iter()
                    .map(|a| format!("{} := {}", a.variable, a.function))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn write_document(document: &sparq_shacl::sparql_rl::Document<'_>) -> String {
    document
        .statements
        .iter()
        .map(|statement| match statement {
            Statement::Base(iri) => format!("BASE {iri}"),
            Statement::Prefix { prefix, iri } => format!("PREFIX {prefix} {iri}"),
            Statement::Version(version) => format!("VERSION {version}"),
            Statement::Imports(iri) => format!("IMPORTS {iri}"),
            Statement::Data(text) => format!("DATA {text}"),
            Statement::Rule(rule) => format!(
                "RULE {}{} WHERE {}{{ {} }}",
                rule.name.map_or(String::new(), |name| format!("{name} ")),
                rule.head,
                if rule.base_only { "GROUND " } else { "" },
                write_body(&rule.body)
            ),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn generated_documents_reparse_with_the_same_tree_and_canonical_spelling() {
    for i in 0..64 {
        let text = format!("BASE <../{i}/> PREFIX : <v/> VERSION '1.2' IMPORTS <lib.srl> DATA {{ :s :p {i} }} RULE :r {{ ?s :q ?n }} WHERE {}{{ ?s :p ?v . FILTER(?v >= {i}) SET(?z := ?v+1) NOT {}{{ ?s :blocked true }} GROUP {}{{ ?s :p ?x SET(?y := ?x*2) }} [?n := COUNT(DISTINCT *), ?m := SUM(?y)] }}",
            if i & 1 != 0 { "GROUND " } else { "" },
            if i & 2 != 0 { "GROUND " } else { "" },
            if i & 4 != 0 { "BY ?s " } else { "" });
        let first = parse(&text, BASE).unwrap();
        let canonical = write_document(&first);
        let second = parse(&canonical, BASE).unwrap();
        assert_eq!(first, second);
        assert_eq!(write_document(&second), canonical);
    }
}

#[test]
fn generated_token_noise_and_all_truncations_return_without_panicking() {
    let example = "PREFIX : <http://example/> RULE { ?s :q ?n } WHERE { ?s :p ?v GROUP BY ?s { ?s :p ?o } [?n := COUNT(*)] }";
    for end in 0..=example.len() {
        let _ = parse(&example[..end], BASE);
    }
    let alphabet: Vec<_> = "{}[]()<>~|#\\\"'?$:+-*/@_%é中\n\r\t0129az"
        .chars()
        .collect();
    let mut state = 0x83f1_a295_u32;
    for _ in 0..1024 {
        let mut text = String::new();
        for _ in 0..128 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            text.push(alphabet[state as usize % alphabet.len()]);
        }
        let _ = parse(&text, BASE);
    }
}

/// Each IRI and each expression is parsed with all declarations, so a long declaration
/// before many of them is refused.
#[test]
fn a_long_declaration_is_not_read_for_every_part() {
    use sparq_shacl::sparql_rl::{check_well_formed, RuleErrorKind};
    let long = format!("BASE <http://example/{}/>", "x".repeat(500_000));
    let iris: String = (0..34_000).map(|i| format!("<{i}> <p> 1 . ")).collect();
    let refused = parse(&format!("{long} DATA {{ {iris} }}"), BASE).map(drop);
    assert_eq!(refused.unwrap_err().kind, ErrorKind::Limit);
    parse(&format!("BASE <http://example/> DATA {{ {iris} }}"), BASE).unwrap();

    let filters = "FILTER(?v > 1) ".repeat(20_000);
    let rule = |base: &str| {
        let text = format!("{base} RULE {{ ?s ?p 1 }} WHERE {{ ?s ?p ?v {filters} }}");
        check_well_formed(&text, BASE).map_err(|e| e.kind)
    };
    assert_eq!(rule(&long), Err(RuleErrorKind::Limit));
    assert_eq!(rule("BASE <http://example/>"), Ok(()));

    // Few expressions with many IRIs that repeat the declaration.
    let part = format!("FILTER(?v IN ({}<>)) ", "<>, ".repeat(149)).repeat(300);
    for (declaration, part) in [("BASE <IRI>", part.clone()), ("PREFIX p: <IRI>", part.replace("<>", "p:"))] {
        let rule = |length: usize| {
            let iri = format!("http://example/{}/", "x".repeat(length));
            let declaration = declaration.replace("IRI", &iri);
            let text = format!("{declaration} RULE {{ ?s ?p 1 }} WHERE {{ ?s ?p ?v {part} }}");
            check_well_formed(&text, BASE).map_err(|e| e.kind)
        };
        assert_eq!(rule(100_000), Err(RuleErrorKind::Limit));
        assert_eq!(rule(100), Ok(()));
    }
}

#[track_caller]
fn accepts(source: &str) {
    let source = format!("PREFIX : <http://example/> {source}");
    parse(&source, BASE).unwrap_or_else(|e| panic!("{source}: {e}"));
}
#[track_caller]
fn refuses(source: &str) {
    let source = format!("PREFIX : <http://example/> {source}");
    let error = parse(&source, BASE).expect_err(&source);
    assert_eq!(error.kind, ErrorKind::Syntax, "{source}");
}

/// Lists, property lists and reified triples can stand without a predicate.
#[test]
fn only_a_subject_that_says_something_needs_no_predicate() {
    for subject in ["[ :p 1 ]", "(1 2)", "<<:a :p :b>>", "<<:a :p :b ~:r>>"] {
        for rest in [".", ":q 1 .", ". :a :p 1 ."] {
            accepts(&format!("DATA {{ {subject} {rest} }}"));
            accepts(&format!(
                "RULE {{ {subject} {rest} }} WHERE {{ {subject} {rest} }}"
            ));
        }
    }
    for subject in ["[]", "()", ":a", "_:b", "<<(:a :p :b)>>"] {
        refuses(&format!("DATA {{ {subject} . }}"));
        refuses(&format!("RULE {{ {subject} . }} WHERE {{}}"));
        refuses(&format!("RULE {{}} WHERE {{ {subject} . }}"));
        accepts(&format!("RULE {{}} WHERE {{ {subject} :p 1 }}"));
    }
}

#[test]
fn a_pattern_starts_with_any_term_and_a_list_of_predicates_can_end_early() {
    for subject in [
        ":a",
        "_:b",
        "?s",
        "1",
        "'a'",
        "'''a'''",
        "true",
        "false",
        "()",
        "(1)",
        "[]",
        "[ :p 1 ]",
        "<<:a :p 1>>",
        "<<(:a :p 1)>>",
    ] {
        accepts(&format!("RULE {{}} WHERE {{ {subject} ^:p ?x }}"));
        accepts(&format!("RULE {{}} WHERE {{ ?x :p 1 . {subject} ^:p ?x }}"));
    }
    for end in [
        "",
        ";",
        ";;",
        "; .",
        "; :q 2",
        ";; a :c ;",
        ", 2",
        ", 2 ; .",
    ] {
        accepts(&format!("DATA {{ :a :p 1 {end} }}"));
        accepts(&format!(
            "RULE {{ :a :p 1 {end} }} WHERE {{ :a :p 1 {end} }}"
        ));
    }
}

#[test]
fn reifiers_and_annotations_follow_an_object() {
    for reifier in [
        "~",
        "~ :r",
        "~ _:r",
        "~ []",
        "~ :r {| :q 1 |}",
        "{| :q 1 |}",
        "~ ~ :r",
    ] {
        accepts(&format!("DATA {{ :a :p 1 {reifier} . :b :p 1 }}"));
        accepts(&format!("DATA {{ :a :p 1 {reifier}, 2 ; :q 3 }}"));
        accepts(&format!(
            "RULE {{ :a :p 1 {reifier} }} WHERE {{ :a :p 1 {reifier} ; :q 3 }}"
        ));
    }
    accepts("RULE { ?a :p 1 ~ ?r ; :q 1 } WHERE { ?a :p 1 ~ ?r ; :q 1 }");
    refuses("DATA { :a :p 1 ~ ?r }");
    refuses("DATA { :a :p 1 ~ 1 }");
    for reifier in ["", "~", "~ :r", "~ _:r", "~ []"] {
        accepts(&format!("DATA {{ <<:a :p 1 {reifier}>> :q 1 }}"));
        accepts(&format!("RULE {{}} WHERE {{ <<:a :p 1 {reifier}>> :q 1 }}"));
    }
    accepts("RULE { <<:a :p 1 ~ ?r>> :q 1 } WHERE { <<:a :p 1 ~ ?r>> :q 1 }");
    refuses("DATA { <<:a :p 1 ~ ?r>> :q 1 }");
    refuses("DATA { <<:a :p 1 ~ 'r'>> :q 1 }");
}

#[test]
fn a_triple_term_takes_no_paths_lists_or_reified_triples() {
    for inner in [
        ":a :p ()",
        ":a :p (1)",
        ":a :p [ :q 1 ]",
        "() :p 1",
        "(1) :p 1",
        "[ :q 1 ] :p 1",
        ":a :p <<:a :p 1>>",
        "<<:a :p 1>> :p 1",
        ":a :p/:q 1",
        ":a ^:p 1",
        ":a (:p) 1",
    ] {
        refuses(&format!("DATA {{ :s :o <<({inner})>> }}"));
        refuses(&format!("RULE {{}} WHERE {{ :s :o <<({inner})>> }}"));
    }
    for inner in [
        "[] :p []",
        ":a a '''b'''",
        ":a :p <<(:a :p 1)>>",
        ":a :p true",
    ] {
        accepts(&format!("DATA {{ :s :o <<({inner})>> }}"));
        accepts(&format!("RULE {{}} WHERE {{ :s :o <<({inner})>> }}"));
    }
    accepts("DATA { << <<:a :p 1>> :q <<:b :p 1>> >> :r 1 }");
    accepts("RULE {} WHERE { :s :o <<(?a ?b ?c)>> }");
    refuses("DATA { :s :o <<(:a ?b 1)>> }");
    refuses("RULE {} WHERE { << :a :p/:q 1 >> :r 1 }");
}

#[test]
fn expressions_follow_the_operators_of_sparql() {
    for expression in [
        "?a || ?b",
        "?a || ?b && ?c || ?d",
        "+?a",
        "-?a",
        "!?a",
        "- ?a",
        "!(?a || ?b)",
        "?a + -?b",
        "?a - !?b",
        "?a * -?b",
        "?a +1*2",
        "?a -1 +2",
        "?a IN ()",
        "?a NOT IN (1)",
        "(?a IN (1)) IN (2)",
        "?a + 1 IN (1) || ?b",
        "<<(:a :p 'x')>>",
        "<<(:a :p '''x''')>>",
        "<<(:a :p true)>>",
        "<<(:a :p false)>>",
        "<<(:a :p 1)>>",
        "<<(?a ?b ?c)>>",
        "<<(:a :p 'x'@en)>>",
        "<<(:a a <<(:a :p :b)>>)>>",
        ":f(1, 2)",
        ":f",
    ] {
        accepts(&format!("RULE {{}} WHERE {{ SET(?v := {expression}) }}"));
    }
    for expression in [
        "?a ||",
        "|| ?a",
        "?a ?b",
        "?a 1",
        "?a + + + ?b",
        "!+?a",
        "+-?a",
        "?a IN (1) IN (2)",
        "?a IN (1) = ?b",
        "?a = 1 IN (1)",
        "?a NOT (1)",
        "<<(:a :p _:b)>>",
        "<<(:a :p 1>>",
        "(1, 2)",
    ] {
        refuses(&format!("RULE {{}} WHERE {{ SET(?v := {expression}) }}"));
    }
}

#[test]
fn a_builtin_function_takes_as_many_arguments_as_sparql_says() {
    for (names, least, most) in [
        ("NOW UUID STRUUID", 0, 0),
        ("BNODE", 0, 1),
        (
            "STR LANG LANGDIR DATATYPE IRI URI ABS CEIL FLOOR ROUND STRLEN UCASE LCASE \
             ENCODE_FOR_URI YEAR MONTH DAY HOURS MINUTES SECONDS TIMEZONE TZ isIRI isURI isBLANK \
             isLITERAL isNUMERIC hasLANG hasLANGDIR isTRIPLE SUBJECT PREDICATE OBJECT",
            1,
            1,
        ),
        (
            "LANGMATCHES CONTAINS STRSTARTS STRENDS STRBEFORE STRAFTER STRLANG STRDT sameTerm",
            2,
            2,
        ),
        ("SUBSTR REGEX", 2, 3),
        ("IF STRLANGDIR TRIPLE", 3, 3),
        ("REPLACE", 3, 4),
        ("CONCAT", 0, 5),
    ] {
        for name in names.split_whitespace() {
            for count in 0..=5 {
                let call = format!("{name}({})", vec!["?a"; count].join(", "));
                let rule = format!("RULE {{}} WHERE {{ SET(?v := {call}) }}");
                if (least..=most).contains(&count) {
                    accepts(&rule);
                } else {
                    refuses(&rule);
                }
            }
        }
    }
}

#[test]
fn an_error_names_its_line_and_column() {
    let error = parse("RULE {}\n  WHERE { ?s ?p }", BASE).unwrap_err();
    let text = error.to_string();
    assert!(text.starts_with("2:17: "), "{text}");
    assert!(text.ends_with(&error.message), "{text}");
    // The position of a wrong escape is that of its backslash.
    let source = "DATA { <urn:a> <urn:p> 'abc\\uD800' }";
    let error = parse(source, BASE).unwrap_err();
    assert_eq!(error.offset, source.find('\\').unwrap());
}

/// What a declaration costs grows with its length, not with a multiple of it.
#[test]
fn many_long_prefix_names_can_be_declared() {
    let name = "x".repeat(100);
    let declarations: String = (0..1_200)
        .map(|i| format!("PREFIX {name}{i}: <v{i}/>\n"))
        .collect();
    let document = parse(&declarations, BASE).unwrap();
    assert_eq!(document.statements.len(), 1_200);
}

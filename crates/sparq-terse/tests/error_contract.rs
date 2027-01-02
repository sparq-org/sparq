// sq-bif.33 — pin the public loud-failure and pass-through contracts.

use sparq_terse::{terse_to_sparql, TerseError, LEGEND_VERSION};

#[test]
fn unknown_keyword_exposes_versioned_suggestions() {
    let query = "SELECT ?f WHERE { ?f K:derived ?s }";
    let error = terse_to_sparql(query).expect_err("an unknown keyword must fail loudly");

    match error {
        TerseError::UnknownKeyword {
            keyword,
            legend_version,
            suggestions,
        } => {
            assert_eq!(keyword, "derived");
            assert_eq!(legend_version, LEGEND_VERSION);
            assert!(
                suggestions.contains(&"derivedFrom".to_string()),
                "expected derivedFrom among {suggestions:?}"
            );
        }
        other => panic!("expected UnknownKeyword, got {other:?}"),
    }
}

#[test]
fn real_prefix_k_collides_with_keyword_sigil() {
    let query = "PREFIX K: <http://ex/> SELECT ?s WHERE { ?s K:type ?o }";
    let error = terse_to_sparql(query).expect_err("PREFIX K: must collide with the K: sigil");

    match error {
        TerseError::KeywordPrefixCollision { keyword } => assert_eq!(keyword, "type"),
        other => panic!("expected KeywordPrefixCollision, got {other:?}"),
    }
}

#[test]
fn keyword_text_inside_literal_is_data() {
    let query = "SELECT ?s WHERE { ?s <http://ex/p> \"K:label\" }";
    let expansion = terse_to_sparql(query).expect("K: text inside a literal is data");

    assert_eq!(expansion.canonical_sparql, query);
    assert!(expansion.keywords.is_empty());
}

#[test]
fn vector_phrase_requires_opt_in_feature() {
    let query = "SELECT ?f WHERE { ?f <http://ex/about> V(\"cardinality estimation\") }";
    let error = terse_to_sparql(query).expect_err("V() requires the opt-in vectors surface");

    match error {
        TerseError::FeatureRequired { phrase, .. } => {
            assert_eq!(phrase, "cardinality estimation");
        }
        other => panic!("expected FeatureRequired, got {other:?}"),
    }
}

#[test]
fn canonical_sparql_passes_through_byte_identically() {
    let query = "SELECT ?s WHERE { ?s <http://ex/p> ?o }";
    let expansion = terse_to_sparql(query).expect("canonical SPARQL must pass through");

    assert_eq!(expansion.canonical_sparql, query);
    assert!(expansion.resolutions.is_empty());
    assert!(expansion.warnings.is_empty());
}

#[test]
fn comparison_does_not_hide_a_keyword() {
    let q = "ASK { FILTER(?n < 3) ?s K:about ?o }";
    assert_eq!(
        terse_to_sparql(q).unwrap().canonical_sparql,
        "ASK { FILTER(?n < 3) ?s <https://sparq.dev/ns/pkg#about> ?o }"
    );
}

#[test]
fn comparison_does_not_hide_a_phrase() {
    let q = "ASK { FILTER(?n<=3) ?s ?p V('cats') }";
    assert!(matches!(
        terse_to_sparql(q),
        Err(TerseError::FeatureRequired { phrase, .. }) if phrase == "cats"
    ));
}

#[test]
fn comparison_does_not_expose_literal_contents() {
    let q = r#"ASK { FILTER(?n<3) ?s ?p "> K:type" }"#;
    assert_eq!(terse_to_sparql(q).unwrap().canonical_sparql, q);
}

#[test]
fn comment_can_end_at_carriage_return() {
    let q = "# K:ignore\rASK { ?s K:about ?o }";
    assert_eq!(
        terse_to_sparql(q).unwrap().canonical_sparql,
        "# K:ignore\rASK { ?s <https://sparq.dev/ns/pkg#about> ?o }"
    );
}

#[test]
fn comment_between_prefix_and_label_still_collides() {
    let q = "pReFiX # namespace\n K: <urn:real:> ASK { ?s K:type ?o }";
    spargebra::SparqlParser::new().parse_query(q).unwrap();
    assert!(matches!(
        terse_to_sparql(q),
        Err(TerseError::KeywordPrefixCollision { keyword }) if keyword == "type"
    ));
}

#[test]
fn punctuation_inside_prefixed_names_is_not_a_boundary() {
    for q in [
        "PREFIX ex: <urn:ex:> ASK { ?s ?p ex:a-K:type }",
        "PREFIX ex: <urn:ex:> ASK { ?s ?p ex:a.K:type }",
        "PREFIX x-K: <urn:ex:> ASK { ?s ?p x-K:type }",
        "PREFIX ex: <urn:ex:> ASK { FILTER(ex:a-V('data')) }",
    ] {
        spargebra::SparqlParser::new().parse_query(q).unwrap();
        assert_eq!(terse_to_sparql(q).unwrap().canonical_sparql, q);
    }
}

#[test]
fn escaped_name_punctuation_does_not_hide_a_keyword() {
    for name in [r"ex:a\#b", r"ex:a\'b"] {
        let q = format!("PREFIX ex: <urn:ex:> ASK {{ {name} K:about ?o }}");
        assert_eq!(
            terse_to_sparql(&q).unwrap().canonical_sparql,
            q.replace("K:about", "<https://sparq.dev/ns/pkg#about>")
        );
    }
}

#[test]
fn keyword_is_not_a_prefix_of_a_longer_local_name() {
    let q = "PREFIX : <urn:ex:> ASK { ?s K:type:more }";
    assert!(matches!(
        terse_to_sparql(q),
        Err(TerseError::UnknownKeyword { keyword, .. }) if keyword == "type:more"
    ));
}

#[test]
fn phrase_decodes_string_escapes() {
    let q = r#"ASK { ?s ?p V("caf\u00E9\U0001F30D\b\f\n\t\r\\") }"#;
    assert!(matches!(
        terse_to_sparql(q),
        Err(TerseError::FeatureRequired { phrase, .. }) if phrase == "café🌍\u{8}\u{c}\n\t\r\\"
    ));
}

#[test]
fn malformed_phrase_is_not_resolved() {
    for phrase in ["bad\rline", r"bad\q", r"\uD800", r"\U0000"] {
        let q = format!("ASK {{ ?s ?p V('{phrase}') }}");
        assert!(matches!(
            terse_to_sparql(&q),
            Err(TerseError::CanaryFailed { .. })
        ));
    }
}

#[test]
fn comments_can_separate_phrase_tokens() {
    let q = "ASK { ?s ?p V # phrase\n( 'cats' # end\r) }";
    assert!(matches!(
        terse_to_sparql(q),
        Err(TerseError::FeatureRequired { phrase, .. }) if phrase == "cats"
    ));
}

#[test]
fn dot_after_number_starts_a_new_triple() {
    let q = "ASK { ?s ?p 1.K:Finding ?p ?o }";
    assert_eq!(
        terse_to_sparql(q).unwrap().canonical_sparql,
        "ASK { ?s ?p 1.<https://sparq.dev/ns/pkg#Finding> ?p ?o }"
    );
}

#[test]
fn ambiguous_phrase_lists_both_scores_in_order() {
    let error = TerseError::Unresolved {
        phrase: "Mercury".into(),
        why: "ambiguous".into(),
        candidates: vec![("urn:planet".into(), 0.9), ("urn:element".into(), 0.875)],
    };
    assert_eq!(
        error.to_string(),
        r#"V("Mercury") not bound (ambiguous); candidates: [urn:planet (0.900), urn:element (0.875)]"#
    );
}

#[test]
fn keyword_hint_ranks_and_separates_related_names() {
    let err = terse_to_sparql("ASK { ?s K:LAB ?o }").unwrap_err();
    assert!(matches!(
        &err,
        TerseError::UnknownKeyword { suggestions, .. }
            if suggestions == &["label", "altLabel", "prefLabel"]
    ));
    assert!(err
        .to_string()
        .ends_with("did you mean K:label, K:altLabel, K:prefLabel?"));

    let err = terse_to_sparql("ASK { ?s K:zzzzz ?o }").unwrap_err();
    assert!(err.to_string().contains("unknown keyword K:zzzzz"));
    assert!(!err.to_string().contains("did you mean"));
}

#[test]
fn derived_from_expands_as_in_the_http_example() {
    let exp = terse_to_sparql("SELECT ?s WHERE { ?s K:derivedFrom ?o }").unwrap();
    assert_eq!(
        exp.canonical_sparql,
        "SELECT ?s WHERE { ?s <http://www.w3.org/ns/prov#wasDerivedFrom> ?o }"
    );
    assert_eq!(exp.keywords.len(), 1);
    assert_eq!(exp.keywords[0].keyword, "derivedFrom");
    assert_eq!(
        exp.keywords[0].iri,
        "http://www.w3.org/ns/prov#wasDerivedFrom"
    );
    assert_eq!(exp.keywords[0].legend_version, "pkg-keywords/v1");
    assert!(exp.resolutions.is_empty());
    assert!(exp.warnings.is_empty());
}

#[test]
fn iri_fragment_marker_does_not_start_a_comment() {
    let q = "ASK { <https://example.org/#> K:about ?o }";
    assert_eq!(
        terse_to_sparql(q).unwrap().canonical_sparql,
        "ASK { <https://example.org/#> <https://sparq.dev/ns/pkg#about> ?o }"
    );
}

#[test]
fn underscore_starts_a_keyword_but_a_digit_does_not() {
    assert!(matches!(
        terse_to_sparql("ASK { ?s K:_unknown ?o }"),
        Err(TerseError::UnknownKeyword { keyword, .. }) if keyword == "_unknown"
    ));
    let q = "PREFIX K: <urn:ex:> ASK { ?s K:42 ?o }";
    assert_eq!(terse_to_sparql(q).unwrap().canonical_sparql, q);
}

#[test]
fn quoted_text_is_data_and_scanning_resumes_after_it() {
    for literal in [
        r#""""column "x" K:unknown end""""#,
        r#""""a " K:unknown
        and "" K:unknown end""""#,
        r"'''a '' K:unknown
        and ' V('data') end'''",
        r#""""escaped \""" K:unknown end""""#,
        r#""escaped \" K:unknown end""#,
        r#""a""#,
        "''",
    ] {
        let q = format!(
            "ASK {{ <https://example.org/subject> <https://example.org/predicate> {literal} . ?s K:about ?o }}"
        );
        let exp = terse_to_sparql(&q).unwrap();
        assert_eq!(
            exp.canonical_sparql,
            q.replace("K:about", "<https://sparq.dev/ns/pkg#about>"),
            "{literal}"
        );
        assert_eq!(exp.keywords.len(), 1);
    }
}

#[test]
fn incomplete_quoted_input_reaches_the_parser_unchanged() {
    for suffix in ["''", "'text", "'''text", "'''text''", "'text\\"] {
        let q = format!("ASK {{ ?s ?p {suffix}");
        assert!(matches!(
            terse_to_sparql(&q),
            Err(TerseError::CanaryFailed { sparql, .. }) if sparql == q
        ));
    }
}

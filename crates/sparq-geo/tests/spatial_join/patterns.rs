use super::*;

// The pattern comes from the graph, so its size is only checked at evaluation.
// Keep the query text short and exercise both overlapping and disjoint boxes.
fn compare_pattern(body: &str, len: usize, overlap: bool, rows: Option<usize>) {
    let pattern = "x".repeat(len);
    let right = if overlap { "POINT(0 0)" } else { "POINT(8 8)" };
    let data = format!(
        r#"@prefix geo: <http://www.opengis.net/ont/geosparql#> .
           <urn:l> <urn:left> "POINT(0 0)"^^geo:wktLiteral ;
               geo:asWKT "POINT(0 0)"^^geo:wktLiteral ; <urn:v> "{pattern}" .
           <urn:r> <urn:right> "{right}"^^geo:wktLiteral ; geo:asWKT "{right}"^^geo:wktLiteral ."#
    );
    let g = Graph::load_str(&data, "turtle").unwrap();
    let index = Observed::on(&g);
    let q = format!("{PREFIX} SELECT * WHERE {{ {PATTERNS} ?l <urn:v> ?n . {body} }}");
    with_functions(&geof_registry(), || {
        let ordinary = bag(query(&g, &q));
        match rows {
            Some(n) => assert_eq!(ordinary.as_ref().unwrap().values().sum::<usize>(), n, "{q}"),
            None => assert!(ordinary.as_ref().unwrap_err().contains("max-bytes"), "{q}"),
        }
        let indexed = with_spatial_index(index.clone(), || bag(query(&g, &q)));
        assert_eq!(indexed, ordinary, "{q}");
        assert!(index.batches().is_empty(), "{q}");
        let plan = with_spatial_index(index, || sparq_engine::explain(&g, &q)).unwrap();
        assert!(!plan.contains("component spatial join"), "{plan}");
    });
}

const OVER_PATTERN_LIMIT: usize = (16 << 10) + 1;

#[test]
fn disjoint_boxes_cannot_hide_a_pattern_error_in_bind() {
    for call in ["REGEX('x', ?n)", "REPLACE('x', ?n, 'y')"] {
        let body = format!("BIND({call} AS ?m) FILTER({INTERSECTS})");
        compare_pattern(&body, OVER_PATTERN_LIMIT, false, None);
    }
}

#[test]
fn a_pattern_in_a_residual_filter_must_still_run() {
    let body = format!("BIND(?n AS ?m) FILTER(REGEX('x', ?m) && {INTERSECTS})");
    compare_pattern(&body, OVER_PATTERN_LIMIT, false, None);
}

#[test]
fn a_pattern_across_components_must_still_run() {
    for extra in ["", " && geof:maxX(?a) < 2"] {
        let body = format!("FILTER(REGEX(STR(?r), ?n) && {INTERSECTS}{extra})");
        compare_pattern(&body, OVER_PATTERN_LIMIT, false, None);
    }
}

#[test]
fn a_false_binding_keeps_the_pattern_short_circuited() {
    let body = format!("BIND(false AS ?m) FILTER(?m && REGEX('x', ?n) && {INTERSECTS})");
    compare_pattern(&body, OVER_PATTERN_LIMIT, true, Some(0));
}

#[test]
fn computed_patterns_preserve_hits_misses_and_errors() {
    let body = format!("BIND(REGEX('x', ?n) AS ?m) FILTER({INTERSECTS})");
    compare_pattern(&body, 1, false, Some(0));
    compare_pattern(&body, 1, true, Some(1));
    compare_pattern(&body, OVER_PATTERN_LIMIT, true, None);
}

#[test]
fn literal_regex_keeps_the_spatial_join() {
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(0 0)", true)]);
    let index = Observed::on(&g);
    let q = select(&format!("REGEX(STR(?r), 'right') && {INTERSECTS}"));
    assert_eq!(compare(&g, &index, &q, true).len(), 1);
}

#[test]
fn replacement_and_unknown_geof_functions_are_not_assumed_skippable() {
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(8 8)", true)]);
    let index = Observed::on(&g);
    for name in ["envelope", "other"] {
        let mut registry = geof_registry();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        registry.register(format!("{}{name}", vocab::GEOF_NS), move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(Term::Literal(Literal::new_simple_literal("value")))
        });
        let q = format!(
            "{PREFIX} SELECT * WHERE {{ {PATTERNS} BIND(geof:{name}(?a) AS ?v) FILTER({INTERSECTS}) }}"
        );
        with_functions(&registry, || {
            let rows = with_spatial_index(index.clone(), || query(&g, &q)).unwrap();
            assert!(rows.rows.is_empty());
            assert_eq!(calls.load(Ordering::Relaxed), 1, "{name}");
            assert!(index.batches().is_empty());
        });
    }
}

#[test]
fn the_road_segments_shape_still_uses_the_index() {
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(0 0)", true)]);
    let index = Observed::on(&g);
    let q = format!(
        r#"{PREFIX} SELECT * WHERE {{ {PATTERNS}
            FILTER({INTERSECTS})
            FILTER(geof:sfIntersects(?a, "POINT(0 0)"^^geo:wktLiteral))
            BIND(geof:difference(?a, ?b) AS ?diff) }}"#
    );
    assert_eq!(compare(&g, &index, &q, true).len(), 1);
}

#[test]
fn a_registered_function_can_exceed_the_byte_budget() {
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(8 8)", true)]);
    let index = Observed::on(&g);
    let budget = QueryBudget {
        max_bytes: Some(1024),
        ..QueryBudget::unlimited()
    };
    let mut registry = geof_registry();
    registry.register(format!("{}large", vocab::GEOF_NS), |_| {
        Ok(Term::Literal(Literal::new_simple_literal("x".repeat(1025))))
    });
    let q = select(&format!("STRLEN(geof:large(?a)) > 1 && {INTERSECTS}"));
    with_functions(&registry, || {
        let run = || bag(query_with_budget(&g, &q, &budget));
        let expected = run().unwrap_err();
        assert!(expected.contains("max-bytes"), "{expected}");
        assert_eq!(with_spatial_index(index.clone(), run), Err(expected));
        assert!(index.batches().is_empty());
    });
}

#[test]
fn a_binding_can_exhaust_the_vocabulary_even_if_one_term_fits() {
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(8 8)", true)]);
    let index = Observed::on(&g);
    let budget = QueryBudget {
        max_bytes: Some(1024),
        ..QueryBudget::unlimited()
    };
    // Interning retains two copies, each charged for the bytes beyond 128.
    let text = "x".repeat(800);
    let q = format!(
        "{PREFIX} SELECT * WHERE {{ {PATTERNS} BIND(STRLANG('{text}', 'en') AS ?m) FILTER({INTERSECTS}) }}"
    );
    with_functions(&geof_registry(), || {
        let run = || bag(query_with_budget(&g, &q, &budget));
        let expected = run().unwrap_err();
        assert!(expected.contains("max-bytes"), "{expected}");
        assert_eq!(with_spatial_index(index.clone(), run), Err(expected));
        assert!(index.batches().is_empty());
    });
}

#[test]
fn disjoint_boxes_do_not_hide_a_string_that_exceeds_the_byte_budget() {
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(8 8)", true)]);
    let index = Observed::on(&g);
    let budget = QueryBudget {
        max_bytes: Some(1024),
        ..QueryBudget::unlimited()
    };
    let text = "x".repeat(600);
    for call in [
        format!("REPLACE('{text}', 'x', 'xx')"),
        format!("CONCAT('{text}', '{text}')"),
        // The input fits in 1024 bytes. Each conversion expands past it.
        format!("UCASE('{}')", "ΐ".repeat(200)),
        format!("LCASE('{}')", "İ".repeat(400)),
        format!("ENCODE_FOR_URI('{}')", " ".repeat(400)),
    ] {
        let q = format!(
            "{PREFIX} SELECT * WHERE {{ {PATTERNS} BIND({call} AS ?m) FILTER({INTERSECTS}) }}"
        );
        // Independently of explicit budgets, these operations can exceed
        // the default per-string bound. Check planning with no byte budget.
        assert!(compare(&g, &index, &q, false).is_empty());
        with_functions(&geof_registry(), || {
            let run = || bag(query_with_budget(&g, &q, &budget));
            let expected = run().unwrap_err();
            assert!(expected.contains("max-bytes"), "{expected}");
            assert_eq!(with_spatial_index(index.clone(), run), Err(expected));
        });
    }
}

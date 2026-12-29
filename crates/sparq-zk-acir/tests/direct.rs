mod fixture;
use fixture::{catalogue, Fixture, SALT};
use sparq_query_protocol::*;
use sparq_zk_acir::{compiler, emit};
use sparq_zk_query::{
    answer::Answer,
    credential::SuiteEncoder,
    driver::{BackendWitness, Compiler},
    interp::ResultValue,
    plan::Operator,
    request::{IssuerPolicy, Request, PROFILE, SUITE},
    Error,
};
use std::{path::Path, sync::Mutex};

#[test]
fn witness_is_independent_of_program_and_checks_three_controls() {
    for name in ["authenticated-smoke", "bgp", "integer-range", "date-range"] {
        let f = Fixture::new(&catalogue(name)).unwrap();
        let compiled = emit(&f.plan, None).unwrap();
        let solved = emit(&f.plan, Some(f.input())).unwrap();
        assert_eq!(compiled.artifact, solved.artifact);
        assert!(compiled.witness.is_none() && solved.witness.is_some());
        assert!(!compiled.opcodes.contains_key("BrilligCall"));
        f.controls();
    }
}

#[test]
fn construct_remains_outside_the_direct_backend() {
    let mut example = catalogue("bgp");
    example["query"] = "CONSTRUCT WHERE { ?s ?p ?o }".into();
    let plan = fixture::plan(&example).unwrap();
    assert!(matches!(emit(&plan, None), Err(Error::Unsupported(name)) if name == "CONSTRUCT"));
}

#[test]
fn same_shape_uses_same_bytecode_across_query_constants() {
    let mut x = catalogue("bgp");
    let a = Fixture::new(&x).unwrap();
    x["query"] = "SELECT ?s ?x WHERE {?s <urn:other> ?x}".into();
    let b = Fixture::new(&x).unwrap();
    assert_eq!(a.plan.canonical_bytes(), b.plan.canonical_bytes());
    assert_ne!(a.public, b.public);
    assert_eq!(
        emit(&a.plan, Some(a.input())).unwrap().artifact,
        emit(&b.plan, Some(b.input())).unwrap().artifact
    );
}

#[test]
fn noir_scalar_calls_remain_outside_the_direct_backend() {
    let mut example = catalogue("bgp");
    example["query"] = "ASK { ?s <urn:p> ?x FILTER(isNumeric(?x)) }".into();
    let plan = fixture::plan(&example).unwrap();
    assert!(
        matches!(emit(&plan, None), Err(Error::Unsupported(name)) if name == "ACIR scalar call")
    );
}

#[test]
fn refuses_unsupported_path_before_proving() {
    let mut x = catalogue("bgp");
    x["query"] = "SELECT ?x WHERE { <urn:s> <urn:p>+ ?x }".into();
    let p = fixture::plan(&x).unwrap();
    assert!(matches!(emit(&p, None), Err(Error::Unsupported(_))));
}

fn with_object(query: &str, object: &str) -> Fixture {
    let mut x = catalogue("bgp");
    x["query"] = query.into();
    x["sources"] = serde_json::json!([format!("<urn:s> <urn:p> {object} .")]);
    Fixture::new(&x).unwrap()
}

fn typed(lex: &str, ty: &str) -> String {
    format!(r#""{lex}"^^<http://www.w3.org/2001/XMLSchema#{ty}>"#)
}

fn literal_filter_cases() -> impl Iterator<Item = (Fixture, bool)> {
    [
        ("?x != 1", true),
        ("?x NOT IN (2)", true),
        ("!(?x = 'a')", true),
        ("!(?x IN (1, 'a'))", true),
        ("!(?x = 1 && ?x = 'a')", true),
        ("?x = 'a'@en", true),
        ("?x = 'a'@fr", false),
        ("?x != 'a'^^<urn:opaque>", false),
        ("'a'^^<urn:opaque> = 'a'^^<urn:opaque>", true),
        ("'1' != 1", true),
        ("1 = 1.0", true),
        ("!('x'^^<http://www.w3.org/2001/XMLSchema#date> = 1)", false),
        (
            "1 NOT IN ('x'^^<http://www.w3.org/2001/XMLSchema#date>)",
            false,
        ),
    ]
    .into_iter()
    .map(|(expr, expected)| {
        let query = format!("ASK {{ VALUES ?x {{ 'a'@en }} FILTER({expr}) }}");
        (with_object(&query, "<urn:o>"), expected)
    })
}

#[test]
fn literal_filter_equality_matches_the_method() {
    for (f, expected) in literal_filter_cases() {
        assert_eq!(f.trace.result, ResultValue::Ask(expected));
        let solved = emit(&f.plan, Some(f.input())).unwrap();
        assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn literal_filter_equality_matches_generated_noir() {
    // Each case compiles its own program in its own directory.
    let cases = Mutex::new(literal_filter_cases());
    let next = || cases.lock().unwrap().next();
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().unwrap().get() {
            scope.spawn(|| {
                while let Some((f, expected)) = next() {
                    assert_eq!(f.trace.result, ResultValue::Ask(expected));
                    compare_with_noir(&[(f, None)]);
                }
            });
        }
    });
}

#[test]
fn mixed_temporal_ordering_in_a_filter_is_an_expression_error() {
    let date = typed("1970-01-01", "date");
    let time = typed("1970-01-01T00:00:00Z", "dateTime");
    for (object, constant) in [(&date, &time), (&time, &date)] {
        for (condition, expected) in [
            (format!("?x < {constant}"), false),
            (format!("!(?x < {constant})"), false),
            (format!("?x < {constant} || ?x = ?x"), true),
        ] {
            let query = format!("ASK {{ ?s <urn:p> ?x FILTER({condition}) }}");
            let f = with_object(&query, object);
            assert_eq!(f.trace.result, ResultValue::Ask(expected), "{query}");
            let solved = emit(&f.plan, Some(f.input())).unwrap();
            assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
        }
    }
}

#[test]
fn released_distinct_covers_each_binding_in_both_directions() {
    let mut f = with_object("SELECT DISTINCT ?x { VALUES ?x { 1 1 2 } }", "<urn:o>");
    let result = f.plan.result_node() as usize;
    assert!(f.plan.released_set());
    let rows = &f.trace.tables[result].rows;
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|r| r[0].key_class == 0 && r[0].key == [0; 32]));
    f.noir_toml().unwrap();
    let solved = emit(&f.plan, Some(f.input())).unwrap();
    assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
    f.controls();

    // Match the statement to the altered terminal table. The set relation
    // itself must reject missing rows, extra rows and padding as evidence.
    let original = rows.clone();
    for missing in [true, false] {
        let mut altered = original.clone();
        if missing {
            altered.pop();
        } else {
            altered.insert(0, vec![Default::default()]);
        }
        f.trace.tables[result].rows.clone_from(&altered);
        let ResultValue::Select { rows, .. } = &mut f.trace.result else {
            unreachable!()
        };
        *rows = altered;
        f.reconstruct().unwrap();
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Invalid("ACIR constraint in operator".into()))
        );
    }
}

#[test]
fn private_distinct_retains_keys_for_the_filter_before_release() {
    let f = with_object(
        "SELECT DISTINCT ?x WHERE { { SELECT DISTINCT ?x WHERE { VALUES ?x { 1 1 2 } } } FILTER(?x > 1) }",
        "<urn:o>",
    );
    let sets: Vec<_> = f
        .plan
        .nodes()
        .iter()
        .zip(&f.trace.tables)
        .filter(|(n, _)| matches!(n.operator, Operator::Distinct(_)))
        .map(|(_, t)| &t.rows)
        .collect();
    assert_eq!(sets.len(), 2);
    assert_eq!(sets[0].len(), 2);
    assert!(sets[0].iter().all(|row| row[0].key_class != 0));
    assert_eq!(sets[1].len(), 1);
    assert_eq!(sets[1][0][0].key_class, 0);
    f.noir_toml().unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
}

fn released_ages() -> Answer {
    let row = |age: i32| {
        let age_term = Some(oxrdf::Literal::from(age).into());
        vec![
            age_term.clone(),
            Some(oxrdf::Literal::from(age >= 18).into()),
            age_term,
            Some(oxrdf::Literal::from(true).into()),
        ]
    };
    Answer::Select {
        variables: ["age", "adult", "copy", "yes"].map(String::from).to_vec(),
        rows: vec![row(19), row(17)],
    }
}

#[test]
fn projected_bindings_use_only_the_proved_columns_in_the_statement() {
    let f = Fixture::new(&catalogue("released-bindings")).unwrap();
    assert_eq!(f.plan.result_schema().variables.len(), 1);
    let result = f.trace.witness_result(&f.plan).unwrap();
    assert_eq!(released_ages().encode_for_plan(&f.plan).unwrap(), result);
    let ages = [17, 19].map(|n| oxrdf::Literal::from(n).into());
    let answer = Answer::release(&f.trace.result, &f.plan, &ages, &SuiteEncoder).unwrap();
    assert_eq!(answer, released_ages());
    f.noir_toml().unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
}

#[test]
fn campaign_checks_released_columns_and_their_statement() {
    let mut f = Fixture::new(&catalogue("released-bindings")).unwrap();
    f.check_release(&[]).unwrap();
    let original = f.public.clone();
    let ResultValue::Select { variables, rows } = &mut f.trace.result else {
        unreachable!()
    };
    assert_eq!(variables[1], "adult");
    assert_ne!(rows[0][1], rows[1][1]);
    rows[0][1] = rows[1][1];
    f.reconstruct().unwrap();
    assert_eq!(f.public, original);
    assert_eq!(
        f.check_release(&[]),
        Err(Error::Invalid("released expression".into()))
    );

    let mut f = Fixture::new(&catalogue("authenticated-smoke")).unwrap();
    f.trace = f.altered_result();
    assert_eq!(
        f.check_release(&[]),
        Err(Error::Invalid("released statement mismatch".into()))
    );
}

#[test]
fn result_controls_change_only_the_answer_including_empty_selects() {
    for query in [
        "SELECT ?x { VALUES ?x { 1 2 } }",
        "SELECT ?x { ?s <urn:absent> ?x }",
        "SELECT DISTINCT (true AS ?ok) WHERE {}",
    ] {
        let f = with_object(query, "<urn:o>");
        let altered = f.altered_result();
        assert_eq!(altered.tables, f.trace.tables);
        let honest = f.noir_toml().unwrap();
        let changed = f.noir_trace(&altered).unwrap();
        let mut fields: Vec<_> = honest
            .lines()
            .zip(changed.lines())
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a.split_once(" = ").unwrap().0)
            .collect();
        fields.sort_unstable();
        assert_eq!(fields, ["result"]);
        emit(&f.plan, Some(f.input())).unwrap();
        f.controls();
    }
}

#[test]
fn credential_admission_names_unsupported_keys_even_without_a_scan() {
    for (lex, ty, error) in [
        (
            "abc",
            "integer",
            Error::Unsupported("ACIR ill-typed literal".into()),
        ),
        (
            "0.0000000000000000001",
            "decimal",
            Error::Capacity("ACIR literal key range".into()),
        ),
        (
            "2026-01-01T00:00:00",
            "dateTime",
            Error::Unsupported("ACIR local dateTime".into()),
        ),
    ] {
        let f = with_object("ASK {}", &typed(lex, ty));
        assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(error), "{ty}");
    }
}

#[test]
fn decimal_admission_counts_trailing_zeros_only_on_value_reads() {
    let query = "ASK { ?s <urn:p> ?x FILTER(?x > 0) }";
    let decimal = |n| typed(&format!("1.5{}", "0".repeat(n)), "decimal");
    let f = with_object(query, &decimal(17));
    emit(&f.plan, Some(f.input())).unwrap();
    let f = with_object("ASK { ?s <urn:p> ?x }", &decimal(18));
    emit(&f.plan, Some(f.input())).unwrap();
    let f = with_object(query, &decimal(18));
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Capacity("ACIR decimal fractional digits".into()))
    );
}

#[test]
fn value_reads_name_out_of_profile_numeric_and_temporal_spellings() {
    for (lex, ty, error) in [
        (
            "000000000000000000000000000000001",
            "integer",
            Error::Capacity("ACIR numeric lexical bytes".into()),
        ),
        (
            "2026-01-01T00:00:00.100Z",
            "dateTime",
            Error::Unsupported("ACIR dateTime outside whole-second UTC form".into()),
        ),
    ] {
        let f = with_object("ASK { ?s <urn:p> ?x FILTER(?x = ?x) }", &typed(lex, ty));
        assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(error), "{ty}");
    }
}

#[test]
fn numeric_aggregates_name_a_bound_nonnumeric_operand() {
    let f = with_object("SELECT (SUM(?x) AS ?v) WHERE { ?s <urn:p> ?x }", r#""abc""#);
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Unsupported(
            "ACIR nonnumeric aggregate operand".into()
        ))
    );
    // The shared planner refuses an extremum over graph labels.
    for op in ["MIN", "MAX"] {
        let mut x = catalogue("bgp");
        x["query"] =
            format!("ASK {{ SELECT ({op}(?g) AS ?v) WHERE {{ GRAPH ?g {{ ?s <urn:p> ?x }} }} }}")
                .into();
        assert!(matches!(
            fixture::plan(&x),
            Err(Error::Unsupported(reason)) if reason == "graph name as lexical operand"
        ));
    }
}

#[test]
fn numeric_extrema_refuse_both_signs_at_the_first_integer_over_capacity() {
    let largest = ((1u128 << 112) - 1) / 1_000_000_000_000_000_000;
    for op in ["MIN", "MAX"] {
        for sign in ["", "-"] {
            let fixture = |n| {
                with_object(
                    &format!("SELECT ({op}(?n) AS ?v) WHERE {{ VALUES ?n {{ {sign}{n} }} }}"),
                    "<urn:o>",
                )
            };
            let f = fixture(largest);
            emit(&f.plan, Some(f.input())).unwrap();
            let f = fixture(largest + 1);
            assert_eq!(
                emit(&f.plan, Some(f.input())).err(),
                Some(Error::Capacity("ACIR numeric magnitude".into())),
                "{op} {sign}"
            );
        }
    }
}

#[test]
fn extrema_settle_ties_and_unbound_operands_as_the_method() {
    for (operation, values, bound) in [
        ("MIN", "2 UNDEF 1", false),
        ("MAX", "2 UNDEF 1", true),
        ("MIN", "UNDEF UNDEF", false),
        ("MAX", "UNDEF UNDEF", false),
        ("MIN", "1 1.0 01 2", true),
        ("MAX", "1 1.0 01 0", true),
    ] {
        let query = format!("SELECT ({operation}(?n) AS ?v) WHERE {{ VALUES ?n {{ {values} }} }}");
        let f = with_object(&query, "<urn:o>");
        let ResultValue::Select { rows, .. } = &f.trace.result else {
            panic!("SELECT")
        };
        assert_eq!(rows[0][0].bound, bound, "{query}");
        emit(&f.plan, Some(f.input())).unwrap_or_else(|e| panic!("{query}: {e}"));
    }
}

fn graph_case(form: &str) -> Fixture {
    with_object(
        &format!("{form} {{ GRAPH ?g {{ ?s <urn:p> ?x }} }}"),
        "<urn:o>",
    )
}

#[test]
fn only_releasing_the_credential_graph_label_is_unsupported() {
    let select = graph_case("SELECT ?g WHERE");
    assert_eq!(
        emit(&select.plan, Some(select.input())).err(),
        Some(Error::Unsupported(
            "ACIR credential graph label release".into()
        ))
    );
    for form in ["ASK", "SELECT ?x WHERE"] {
        let f = graph_case(form);
        emit(&f.plan, Some(f.input())).unwrap();
    }
    let empty = with_object(
        "SELECT ?g WHERE { GRAPH ?g { ?s <urn:absent> ?x } }",
        "<urn:o>",
    );
    assert_eq!(select.plan.hash(), empty.plan.hash());
    assert_eq!(
        emit(&select.plan, None).unwrap().artifact,
        emit(&empty.plan, Some(empty.input())).unwrap().artifact
    );
}

#[test]
fn only_live_graph_labels_and_enabled_comparison_literals_are_excluded() {
    for query in [
        "SELECT (SAMPLE(?g) AS ?v) WHERE { GRAPH ?g { ?s <urn:p> ?x } }",
        r#"ASK { ?s <urn:p> ?x FILTER(?x = "2025-06-01T00:00:00"^^<http://www.w3.org/2001/XMLSchema#dateTime>) }"#,
    ] {
        let f = with_object(query, "<urn:o>");
        f.noir_toml().unwrap();
        let reason = if query.starts_with("ASK") {
            "ACIR comparison literal class"
        } else {
            "ACIR credential graph label release"
        };
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Unsupported(reason.into()))
        );
        let empty = with_object(&query.replace("urn:p", "urn:absent"), "<urn:o>");
        assert_eq!(empty.plan.hash(), f.plan.hash());
        emit(&empty.plan, Some(empty.input())).unwrap();
    }
}

#[test]
fn filter_admission_distinguishes_boolean_and_ordering_profiles() {
    // The truth value of a term is a computed column, which only Noir supports.
    let f = with_object("ASK { ?s <urn:p> ?x FILTER(?x) }", r#""abc""#);
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Unsupported("ACIR closed operator".into()))
    );
    // Equality uses identity, even when only a prefix fits in the string key.
    let long = format!(r#""{}""#, "a".repeat(31));
    let f = with_object(r#"ASK { ?s <urn:p> ?x FILTER(?x = "a") }"#, &long);
    emit(&f.plan, Some(f.input())).unwrap();
    // Unlike string/string ordering, this pair passes the shared interpreter.
    let f = with_object("ASK { ?s <urn:p> ?x FILTER(?x < 1) }", &long);
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Unsupported(
            "ACIR ordering with a string prefix key".into()
        ))
    );
}

fn rejects_word(f: &Fixture, word: usize, value: u8, section: &str) {
    let mut public = f.public.clone();
    public[word * 32 + 31] = value;
    let input = BackendWitness {
        public: &public,
        ..f.input()
    };
    assert_eq!(
        emit(&f.plan, Some(input)).err(),
        Some(Error::Invalid(format!("ACIR constraint in {section}"))),
        "word {word} = {value}"
    );
}

#[test]
fn altered_public_limits_and_padding_are_checked() {
    let mut f = Fixture::new(&catalogue("authenticated-smoke")).unwrap();
    assert!(f.plan.parameters().is_empty());
    f.credentials.clear();
    let digest = sparq_zk_query::credential::dataset_commitment(&[], SALT).unwrap();
    for (i, byte) in digest.into_iter().enumerate() {
        f.public[(32 + i) * 32 + 31] = byte;
    }
    emit(&f.plan, Some(f.input())).unwrap();
    for bound in [0, 2] {
        rejects_word(&f, 65, bound, "statement");
    }
    // The two empty parameter arrays occupy one cell and one index in the ABI.
    for word in 68..77 {
        rejects_word(&f, word, 1, "parameters");
    }
    let two = Fixture::new(&catalogue("join-two-credentials")).unwrap();
    assert_eq!(two.credentials.len(), 2);
    rejects_word(&two, 65, 1, "statement");
}

#[test]
fn altered_constant_requires_a_valid_term_kind_even_when_the_scan_is_empty() {
    let f = with_object("ASK { ?s <urn:absent> ?x }", r#""abc""#);
    emit(&f.plan, Some(f.input())).unwrap();
    for kind in [0, 4] {
        rejects_word(&f, 69, kind, "parameters");
    }
}

#[test]
fn aggregate_output_and_its_spelling_are_bound() {
    let mut x = catalogue("bgp");
    x["query"] =
        "SELECT (SUM(?x) AS ?v) (MIN(?x) AS ?m) (COUNT(DISTINCT ?s) AS ?n) WHERE { ?s <urn:p> ?x }"
            .into();
    x["sources"]=serde_json::json!(["<urn:s> <urn:p> \"-1.25\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n<urn:t> <urn:p> \"2.50\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."]);
    let f = Fixture::new(&x).unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    f.controls();
}

fn envelope_case() -> serde_json::Value {
    let mut x = catalogue("target-insurance-1a");
    x["query"] = "ASK {}".into();
    x["sources"] = serde_json::json!([""]);
    x["created"] = "2026-09-01T00:00:00Z".into();
    x["bounds"] = serde_json::json!({"credentials":1,"quadsPerCredential":16,"rowsPerTable":1});
    x["credentialQuadBounds"] = serde_json::Value::Null;
    x
}

fn assert_both_refuse(f: &Fixture, error: Error) {
    assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(error.clone()));
    assert_eq!(f.noir_toml().err(), Some(error));
}

#[test]
fn standalone_resource_limits_count_bytes_in_both_positions() {
    use sparq_zk_query::capacity::OpeningProfile::{Extended, LongObjects, Solid};
    for len in [64, 65] {
        let iri = format!("urn:{}é", "a".repeat(len - "urn:é".len()));
        for (s, p) in [(iri.as_str(), "urn:p"), ("urn:s", iri.as_str())] {
            // Prepare the signed trace before selecting the compact profile.
            // Fixture::new would otherwise refuse it before emit runs.
            let mut case = catalogue("bgp");
            case["query"] = "ASK { ?s ?p ?o }".into();
            case["sources"][0] = format!("<{s}> <{p}> <urn:o> .").into();
            case["envelope"] = serde_json::json!({"openingProfile": "extended"});
            let mut f = Fixture::new(&case).unwrap();
            for profile in [Extended, Solid, LongObjects] {
                f.plan = f.plan.with_opening_profile(profile);
                f.reconstruct().unwrap();
                if len == 65 && profile != Extended {
                    assert_both_refuse(&f, Error::Capacity("opening profile lexical bytes".into()));
                } else {
                    f.noir_toml().unwrap();
                    let solved = emit(&f.plan, Some(f.input())).unwrap();
                    assert!(solved.witness.is_some());
                    assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
                }
            }
        }
    }
}

fn empty_presentation() -> Fixture {
    let mut case = catalogue("authenticated-smoke");
    case["envelope"] = serde_json::json!({"holder": true});
    case["roster"] = serde_json::json!({"urn:issuer": 19});
    case["sources"] = serde_json::json!([]);
    Fixture::new(&case).unwrap()
}

#[test]
fn empty_presentation_requires_empty_holder_evidence() {
    let mut f = empty_presentation();
    assert_eq!(f.evidence.holders.len(), 1);
    assert_both_refuse(&f, Error::Invalid("holder evidence coverage".into()));

    f.evidence.holders.clear();
    f.noir_toml().unwrap();
    let solved = emit(&f.plan, Some(f.input())).unwrap();
    assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
}

#[test]
fn evidence_is_bounded_by_presented_credentials_and_holder_capacity() {
    let mut enabled = envelope_case();
    enabled["bounds"]["credentials"] = 2.into();
    let enabled = Fixture::new(&enabled).unwrap();
    let holder = enabled.evidence.holders[0].clone();
    let mut disabled = catalogue("authenticated-smoke");
    // Leave a spare planned slot. It cannot receive credential evidence.
    disabled["bounds"]["credentials"] = 2.into();
    for mut f in [enabled, Fixture::new(&disabled).unwrap()] {
        f.evidence.credentials.resize(1, Default::default());
        f.noir_toml().unwrap();
        emit(&f.plan, Some(f.input())).unwrap();
        let capacity = Error::Capacity("envelope evidence slots".into());
        f.evidence.credentials.push(Default::default());
        assert_both_refuse(&f, capacity.clone());
        f.evidence.credentials.pop();
        let cap = f.plan.capacity().credentials as usize;
        f.evidence.holders.resize(cap, holder.clone());
        f.noir_toml().unwrap();
        let direct_limit = if f.plan.envelope_features().holder {
            Error::Capacity("ACIR shared holder key".into())
        } else {
            Error::Invalid("disabled holder evidence".into())
        };
        assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(direct_limit));
        f.evidence.holders.push(holder.clone());
        assert_both_refuse(&f, capacity);
    }
}

#[test]
fn status_evidence_requires_an_enabled_status_consumer_in_both_backends() {
    let stale = Fixture::new(&envelope_case()).unwrap().evidence.credentials;
    for freshness in [false, true] {
        let mut case = catalogue("authenticated-smoke");
        if freshness {
            case["created"] = "2026-09-01T00:00:00Z".into();
            case["envelope"] = serde_json::json!({"freshness": true});
        }
        let mut f = Fixture::new(&case).unwrap();
        f.evidence.credentials.push(Default::default());
        f.noir_toml().unwrap();
        emit(&f.plan, Some(f.input())).unwrap();
        f.evidence.credentials.clone_from(&stale);
        assert_both_refuse(&f, Error::Invalid("disabled status evidence".into()));
    }
}

fn add_snapshot(f: &mut Fixture) {
    let set = &mut f.policy.accepted_snapshots.as_mut().unwrap().digests;
    set.push([1; 32]);
    let (_, index, path) =
        sparq_zk_query::envelope_policy::canonical_set_membership(set, set[0]).unwrap();
    let status = &mut f.evidence.credentials[0].statuses[0];
    status.accepted_index = index;
    status.accepted_siblings = path;
    f.reconstruct().unwrap();
}

#[test]
fn status_words_must_be_canonical_in_both_backends() {
    use ark_ff::{BigInteger, PrimeField};
    use sparq_zk::Fr;
    let mut f = Fixture::new(&envelope_case()).unwrap();
    add_snapshot(&mut f);
    let canonical = f.evidence.credentials[0].statuses[0].clone();
    f.noir_toml().unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    for i in 0..3 {
        let mut status = canonical.clone();
        let word = match i {
            0 => &mut status.root,
            1 => &mut status.path[0],
            _ => &mut status.accepted_siblings[0],
        };
        let mut alias = Fr::from_be_bytes_mod_order(word).into_bigint();
        assert!(!alias.add_with_carry(&Fr::MODULUS));
        word.copy_from_slice(&alias.to_bytes_be());
        f.evidence.credentials[0].statuses[0] = status;
        assert_both_refuse(&f, Error::Invalid("noncanonical field word".into()));
    }
}

#[test]
fn status_selector_must_name_the_signed_status_property() {
    let mut x = envelope_case();
    x["sources"][0] =
        "<urn:other> <https://www.w3.org/2018/credentials#credentialStatus> <urn:other-entry> ."
            .into();
    let mut f = Fixture::new(&x).unwrap();
    let quads = oxttl::NQuadsParser::new()
        .for_slice(f.credentials[0].credential.document.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let issuer = quads
        .iter()
        .position(|q| q.predicate.as_str().ends_with("#issuer"))
        .unwrap();
    let other = quads
        .iter()
        .position(|q| q.subject.to_string() == "<urn:other>")
        .unwrap();
    let valid = quads
        .iter()
        .position(|q| {
            q.subject == quads[issuer].subject
                && q.predicate.as_str().ends_with("#credentialStatus")
        })
        .unwrap();
    f.evidence.credentials[0].statuses[0].quad_index = valid;
    f.noir_toml().unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    for index in [usize::MAX, quads.len(), issuer, other] {
        f.evidence.credentials[0].statuses[0].quad_index = index;
        assert!(matches!(f.noir_toml(), Err(Error::Invalid(_))));
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Invalid("status evidence row".into()))
        );
    }
}

fn excluded_policies() -> [(Fixture, &'static str); 2] {
    let mut status = Fixture::new(&envelope_case()).unwrap();
    status
        .policy
        .accepted_snapshots
        .as_mut()
        .unwrap()
        .allow_missing = true;
    status.reconstruct().unwrap();

    let mut holder = Fixture::new(&envelope_case()).unwrap();
    holder.policy.holder_binding.as_mut().unwrap().issuers =
        Some(vec![holder.policy.trust_members[0].issuer.clone()]);
    holder.reconstruct().unwrap();
    [
        (status, "ACIR status allowMissing"),
        (holder, "ACIR issuer-scoped holder binding"),
    ]
}

#[test]
fn direct_admission_names_excluded_policies_with_matching_evidence() {
    let usual = Fixture::new(&envelope_case()).unwrap();
    for (f, reason) in excluded_policies() {
        assert_eq!(usual.plan.hash(), f.plan.hash());
        assert_ne!(usual.public, f.public);
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Unsupported(reason.into()))
        );
    }
}

fn validity_case(from: Option<u32>, until: Option<u32>, created: Option<u32>) -> Fixture {
    let mut case = catalogue("authenticated-smoke");
    case["envelope"] = serde_json::json!({"validity": true});
    case["bounds"]["quadsPerCredential"] = 5.into();
    let date = |year| format!("{year}-01-01T00:00:00Z");
    case["created"] = created.map(date).into();
    let mut source = String::new();
    for (name, year) in [("validFrom", from), ("validUntil", until)] {
        if let Some(year) = year {
            let value = typed(&date(year), "dateTime");
            source += &format!("<urn:vc> <https://www.w3.org/2018/credentials#{name}> {value} .\n");
        }
    }
    case["sources"][0] = source.into();
    Fixture::new(&case).unwrap()
}

#[test]
fn validity_profile_refuses_open_intervals_but_preserves_policy_errors() {
    let valid = validity_case(Some(2020), Some(2030), None);
    let program = emit(&valid.plan, None).unwrap();
    assert_eq!(
        program.artifact,
        emit(&valid.plan, Some(valid.input())).unwrap().artifact
    );
    for (f, missing) in [
        (validity_case(Some(2020), None, None), "validUntil"),
        (validity_case(None, Some(2030), None), "validFrom"),
        (validity_case(None, None, Some(2020)), "validFrom"),
    ] {
        assert_eq!(f.plan.hash(), valid.plan.hash());
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Unsupported(format!(
                "ACIR validity requires {missing}"
            )))
        );
    }
    for f in [
        validity_case(Some(2019), Some(2020), None),
        validity_case(None, Some(2020), None),
        validity_case(Some(2030), None, None),
        validity_case(None, None, Some(2030)),
        validity_case(None, None, None),
    ] {
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Invalid("ACIR constraint in validity".into()))
        );
    }
}

#[test]
fn creation_profile_distinguishes_absence_and_signed_literal_types() {
    let mut case = catalogue("authenticated-smoke");
    let absent = Fixture::new(&case).unwrap();
    let compiled = emit(&absent.plan, None).unwrap();
    let timestamp = "2026-09-01T00:00:00Z";
    case["created"] = timestamp.into();
    let timed = Fixture::new(&case).unwrap();
    assert_ne!(absent.public, timed.public);
    for f in [&absent, &timed] {
        assert_eq!(
            emit(&f.plan, Some(f.input())).unwrap().artifact,
            compiled.artifact
        );
    }
    let unsupported = Some(Error::Unsupported(
        "ACIR creation requires xsd:dateTime".into(),
    ));
    for (value, datatype) in [(timestamp, "string"), ("2026-09-01", "date")] {
        case["created"] = value.into();
        case["createdDatatype"] = datatype.into();
        let mut f = Fixture::new(&case).unwrap();
        assert_eq!(f.plan.hash(), absent.plan.hash());
        assert_ne!(f.public, timed.public);
        assert_ne!(f.public, absent.public);
        assert_eq!(emit(&f.plan, Some(f.input())).err(), unsupported);
        f.credentials[0].credential.signature.s += ark_ed_on_bn254::Fr::from(1);
        assert_both_refuse(
            &f,
            Error::Invalid("credential suite signature or opening".into()),
        );
    }

    case["bounds"]["quadsPerCredential"] = 4.into();
    let unknown = Some(Error::Invalid("creation time unavailable".into()));
    for (policy, subject, expected) in [
        ("freshness", "urn:vc", &unknown),
        ("validity", "urn:other", &unknown),
        ("validity", "urn:vc", &unsupported),
    ] {
        case["envelope"] = serde_json::json!({(policy): true});
        case["sources"][0] = format!(
            "<{subject}> <https://www.w3.org/2018/credentials#validFrom> {} .",
            typed(timestamp, "dateTime")
        )
        .into();
        let f = Fixture::new(&case).unwrap();
        assert_eq!(&emit(&f.plan, Some(f.input())).err(), expected);
    }
}

#[test]
fn status_profile_distinguishes_padded_zero_from_invalid_indices() {
    let mut case = envelope_case();
    case["envelope"] = serde_json::json!({"status": true});
    let invalid = Some(Error::Invalid("ACIR constraint in status".into()));
    for (purpose, reason) in [
        ("revocation", "ACIR padded status index"),
        ("suspension", "ACIR suspension status purpose"),
    ] {
        case["statusPurpose"] = purpose.into();
        for index in ["00", "00000000000000000000"] {
            case["statusIndex"] = index.into();
            let mut f = Fixture::new(&case).unwrap();
            assert_eq!(
                emit(&f.plan, Some(f.input())).err(),
                Some(Error::Unsupported(reason.into()))
            );
            f.evidence.credentials[0].statuses[0].root[31] ^= 1;
            assert_eq!(emit(&f.plan, Some(f.input())).err(), invalid);
        }
        case["statusIndex"] = "00".into();
        let mut f = Fixture::new(&case).unwrap();
        f.credentials[0].credential.signature.s += ark_ed_on_bn254::Fr::from(1);
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            Some(Error::Invalid("ACIR constraint in signature".into()))
        );
        for index in ["1", "01", "", "+0", "0 "] {
            case["statusIndex"] = index.into();
            let f = Fixture::new(&case).unwrap();
            assert_eq!(
                emit(&f.plan, Some(f.input())).err(),
                Some(Error::Invalid("ACIR status index".into())),
                "{index:?}"
            );
        }
        case["statusIndex"] = "0".repeat(21).into();
        let over = Fixture::new(&case).unwrap();
        assert_both_refuse(&over, Error::Capacity("envelope lexical bytes".into()));
    }
    case["statusIndex"] = "00".into();
    case["statusPurpose"] = "suspension".into();
    case["sources"][0] =
        r#"<urn:entry> <https://www.w3.org/ns/credentials/status#statusListIndex> "000" ."#.into();
    let duplicate = Fixture::new(&case).unwrap();
    assert_eq!(
        emit(&duplicate.plan, Some(duplicate.input())).err(),
        invalid
    );
}

#[test]
fn status_profile_refuses_only_the_signed_suspension_purpose() {
    let mut case = envelope_case();
    case["envelope"] = serde_json::json!({"status": true});
    case["sources"][0] =
        r#"<urn:other> <https://www.w3.org/ns/credentials/status#statusPurpose> "suspension" ."#
            .into();
    let revocation = Fixture::new(&case).unwrap();
    let compiled = emit(&revocation.plan, None).unwrap();
    let solved = emit(&revocation.plan, Some(revocation.input())).unwrap();
    assert_eq!(compiled.artifact, solved.artifact);

    case["sources"][0] = "".into();
    case["statusPurpose"] = "suspension".into();
    let mut f = Fixture::new(&case).unwrap();
    assert_eq!(f.plan.hash(), revocation.plan.hash());
    let refused = Some(Error::Unsupported("ACIR suspension status purpose".into()));
    assert_eq!(emit(&f.plan, Some(f.input())).err(), refused);

    let mut altered = f.credentials.clone();
    altered[0].credential.signature.s += ark_ed_on_bn254::Fr::from(1);
    let input = BackendWitness {
        credentials: &altered,
        ..f.input()
    };
    assert_eq!(
        emit(&f.plan, Some(input)).err(),
        Some(Error::Invalid("ACIR constraint in signature".into()))
    );

    let invalid = Some(Error::Invalid("ACIR constraint in status".into()));
    f.policy.accepted_snapshots = revocation.policy.accepted_snapshots;
    f.reconstruct().unwrap();
    assert_eq!(emit(&f.plan, Some(f.input())).err(), invalid);

    case["statusPurpose"] = "Suspension".into();
    let unknown = Fixture::new(&case).unwrap();
    assert_eq!(emit(&unknown.plan, Some(unknown.input())).err(), invalid);

    case["statusPurpose"] = "suspension".into();
    for (name, value) in [
        ("statusSize", typed("2", "integer")),
        ("statusListIndex", "\"1\"".into()),
    ] {
        case["sources"][0] =
            format!("<urn:entry> <https://www.w3.org/ns/credentials/status#{name}> {value} .")
                .into();
        let malformed = Fixture::new(&case).unwrap();
        assert_eq!(
            emit(&malformed.plan, Some(malformed.input())).err(),
            invalid
        );
    }
}

#[test]
fn suspension_refusal_requires_valid_status_evidence() {
    let mut case = envelope_case();
    case["statusPurpose"] = "suspension".into();
    let mut f = Fixture::new(&case).unwrap();
    let refused = Some(Error::Unsupported("ACIR suspension status purpose".into()));
    let invalid = Some(Error::Invalid("ACIR constraint in status".into()));
    let original = f.evidence.clone();
    // The snapshot set has depth zero. Unused siblings and index bits must be zero.
    for (index, byte, expected) in [(0, 0, &refused), (1, 0, &invalid), (0, 1, &invalid)] {
        let status = &mut f.evidence.credentials[0].statuses[0];
        status.accepted_index = index;
        status.accepted_siblings = vec![[byte; 32]];
        assert_eq!(&emit(&f.plan, Some(f.input())).err(), expected);
    }
    f.evidence.clone_from(&original);
    f.evidence.credentials[0].statuses[0].path[0][31] ^= 1;
    assert_eq!(emit(&f.plan, Some(f.input())).err(), invalid);
    f.evidence.clone_from(&original);
    f.evidence.credentials[0].statuses[0].root[31] ^= 1;
    assert_eq!(emit(&f.plan, Some(f.input())).err(), invalid);
    f.evidence = original;
    add_snapshot(&mut f);
    f.noir_toml().unwrap();
    assert_eq!(emit(&f.plan, Some(f.input())).err(), refused);
    f.evidence.credentials[0].statuses[0].accepted_siblings[0][31] ^= 1;
    assert_eq!(emit(&f.plan, Some(f.input())).err(), invalid);
}

fn status_size_case(size: Option<(&str, &str)>) -> Fixture {
    let mut case = envelope_case();
    case["envelope"] = serde_json::json!({"status": true});
    if let Some((entry, value)) = size {
        case["sources"][0] =
            format!("<{entry}> <https://www.w3.org/ns/credentials/status#statusSize> {value} .")
                .into();
    }
    Fixture::new(&case).unwrap()
}

#[test]
fn status_profile_distinguishes_explicit_size_from_invalid_size() {
    let omitted = status_size_case(None);
    let compiled = emit(&omitted.plan, None).unwrap();
    let unrelated = status_size_case(Some(("urn:other", &typed("1", "integer"))));
    for f in [omitted, unrelated] {
        assert_eq!(
            compiled.artifact,
            emit(&f.plan, Some(f.input())).unwrap().artifact
        );
    }
    let invalid = Error::Invalid("ACIR constraint in status".into());
    let unsupported = Error::Unsupported("ACIR explicit statusSize".into());
    for (value, expected) in [
        (typed("1", "integer"), unsupported.clone()),
        (typed("01", "integer"), unsupported),
        (typed("2", "integer"), invalid.clone()),
        (typed("1.0", "decimal"), invalid),
    ] {
        let f = status_size_case(Some(("urn:entry", &value)));
        assert_eq!(emit(&f.plan, Some(f.input())).err(), Some(expected));
    }
}

const GRAPH_PAIR: &str =
    "ASK { GRAPH ?g1 { ?s <urn:p> ?x } GRAPH ?g2 { ?t <urn:p> ?y } FILTER(?g1 != ?g2) }";

const CLAIM: &str = "<urn:s> <urn:p> <urn:o> .";
const OTHER: &str = "<urn:s> <urn:p> <urn:other> .";

// Fixture assembles the raw trace and commitment without host admission.
// Each slot has its own signed tree salt, even with identical source quads.
fn graph_claims(sources: &[&str], issuers: &[&str]) -> Fixture {
    Fixture::new(&graph_pair_case(sources, issuers)).unwrap()
}

fn graph_pair_case(sources: &[&str], issuers: &[&str]) -> serde_json::Value {
    let mut x = catalogue("bgp");
    x["bounds"]["credentials"] = 2.into();
    x["query"] = GRAPH_PAIR.into();
    x["sources"] = serde_json::json!(sources);
    x["issuers"] = serde_json::json!(issuers);
    // A verification method belongs to one issuer.
    x["methods"] = issuers.iter().map(|i| format!("{i}#key-1")).collect();
    x
}

// The result digest bytes precede the policy words (CIRC-25 item 7).
fn digest_words(f: &Fixture) -> std::ops::Range<usize> {
    let cap = f.plan.capacity().credentials as usize;
    let policy = f.public.len() / 32 - (17 + cap + 1 + 4 * cap);
    policy - 32..policy
}

fn reissued_pair() -> Fixture {
    let pair = graph_claims(&[CLAIM, CLAIM], &[]);
    let [a, b] = pair.credentials.as_slice() else {
        unreachable!()
    };
    assert_eq!(a.credential.document, b.credential.document);
    assert_ne!(a.credential.salt, b.credential.salt);
    assert_ne!(a.signed_message().unwrap(), b.signed_message().unwrap());
    assert_eq!(pair.trace.result, ResultValue::Ask(true));
    pair
}

// Reconstruct the verifier's public inputs from independently
// verified signatures. The proof must still enforce C5 on their openings.
fn reveal_signatures(f: &mut Fixture) -> sparq_zk_query::statement::RevealedInputs {
    use sparq_zk_query::{
        credential::dataset_commitment,
        envelope_policy,
        issuer_policy::IssuerPolicy,
        statement::{
            public_input_bytes, Layout, RecordIdentifiers, RevealedInputs, RevealedSignature,
            Statement,
        },
    };
    let issuers = IssuerPolicy::Listed;
    // Some controls sign documents that honest collection refuses, so read
    // each verification method straight from the signed configuration.
    let method = |c: &sparq_zk_query::credential::Credential| {
        let config = &c.credential.proof_config;
        let (_, rest) = config.split_once("#verificationMethod> <").unwrap();
        oxrdf::NamedNode::new(rest.split_once('>').unwrap().0).unwrap()
    };
    let signatures = f
        .credentials
        .iter()
        .map(|c| RevealedSignature {
            identifiers: RecordIdentifiers::merkle("schnorr-poseidon2-merkle-2026", method(c)),
            key: c.issuer,
            message: sparq_merkle_suite::poseidon::field_bytes(c.signed_message().unwrap()),
            signature: c.credential.signature,
        })
        .collect::<Vec<_>>();
    let revealed = RevealedInputs::verify(&signatures, &issuers, &f.policy.trust_members).unwrap();
    let statement = Statement {
        request_digest: fixture::DIGEST,
        input_commitment: dataset_commitment(&f.credentials, SALT).unwrap(),
        signature_mode: 0,
        result: f.trace.witness_result(&f.plan).unwrap(),
        result_digest: f.trace.result_digest,
    };
    let envelope = envelope_policy::derive(&f.policy).unwrap().into();
    f.public = public_input_bytes(
        &Layout::new(&f.plan)
            .reconstruct_revealed(&f.plan, &statement, &envelope, &revealed)
            .unwrap(),
    );
    revealed
}

#[test]
fn direct_emission_refuses_rdfc_plans() {
    use sparq_zk_query::capacity::{EcdsaBounds, OpeningProfile};
    let plan = fixture::plan(&catalogue("authenticated-smoke"))
        .unwrap()
        .with_opening_profile(OpeningProfile::EcdsaRdfc2019(EcdsaBounds {
            document_bytes: 512,
            config_bytes: 512,
        }));
    assert_eq!(
        emit(&plan, None).err(),
        Some(Error::Unsupported("ecdsa-rdfc-2019 requires Noir".into()))
    );
}

#[test]
fn signed_credential_subject_must_belong_to_the_root_even_without_a_scan() {
    let mut case = catalogue("authenticated-smoke");
    case["bounds"]["quadsPerCredential"] = 4.into();
    let mut f = Fixture::new(&case).unwrap();
    let original = f.credentials[0].credential.clone();
    let subject = "<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject>";
    assert!(original.document.contains(subject));
    let other = "<urn:other> <https://www.w3.org/2018/credentials#credentialSubject>";
    for (document, section) in [
        (
            format!("{}{subject} <urn:second> .\n", original.document),
            None,
        ),
        (
            original
                .document
                .replace(subject, "<urn:vc> <urn:unrelated>"),
            Some("issuer"),
        ),
        (original.document.replace(subject, other), Some("issuer")),
        (
            format!(
                "{}<urn:other> <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:issuer> .\n",
                original.document
            ),
            Some("term"),
        ),
    ] {
        // Issue each complete document and rebind the commitment. No scan
        // or holder policy can reject a row on the circuit's behalf.
        f.credentials[0].credential = sparq_merkle_suite::poseidon::issue(
            &document,
            &original.proof_config,
            &sparq_zk::sig::SecretKey::from_seed(19),
            original.salt,
        )
        .unwrap();
        assert!(sparq_merkle_suite::poseidon::verify(
            &f.credentials[0].credential,
            &f.credentials[0].issuer
        ));
        assert_eq!(f.credentials[0].trust_member().is_err(), section.is_some());
        f.reconstruct().unwrap();
        let expected = section.map(|name| Error::Invalid(format!("ACIR constraint in {name}")));
        assert_eq!(emit(&f.plan, Some(f.input())).err(), expected);
        reveal_signatures(&mut f);
        assert_eq!(emit(&f.plan, Some(f.input())).err(), expected);
    }
}

#[test]
fn graph_pair_requires_distinct_issuer_or_content() {
    let single = graph_claims(&[CLAIM], &[]);
    assert_eq!(single.trace.result, ResultValue::Ask(false));
    let compiled = emit(&single.plan, None).unwrap();
    assert_eq!(
        compiled.artifact,
        emit(&single.plan, Some(single.input())).unwrap().artifact
    );

    for mut valid in [
        graph_claims(&[CLAIM, OTHER], &[]),
        graph_claims(&[OTHER, CLAIM], &[]),
        graph_claims(&[CLAIM, CLAIM], &["urn:issuer", "urn:other"]),
    ] {
        assert_eq!(valid.trace.result, ResultValue::Ask(true));
        sparq_zk_query::credential::assemble_issuer_dataset(
            &valid.credentials,
            &valid.policy.trust_members,
            fixture::DIGEST,
        )
        .unwrap();
        assert_eq!(
            compiled.artifact,
            emit(&valid.plan, Some(valid.input())).unwrap().artifact
        );
        reveal_signatures(&mut valid);
        assert_eq!(
            compiled.artifact,
            emit(&valid.plan, Some(valid.input())).unwrap().artifact
        );
    }
}

/// Replace public words and return the refusal.
fn altered_words(f: &Fixture, change: impl FnOnce(&mut [[u8; 32]])) -> Option<Error> {
    let (words, _) = f.public.as_chunks::<32>();
    let mut words = words.to_vec();
    change(&mut words);
    let public = words.concat();
    let input = BackendWitness {
        public: &public,
        ..f.input()
    };
    emit(&f.plan, Some(input)).err()
}

fn constraint(refusal: Option<Error>) -> bool {
    matches!(refusal, Some(Error::Invalid(why)) if why.starts_with("ACIR constraint in "))
}

#[test]
fn result_digest_is_public_and_its_words_are_bytes() {
    let mut f = Fixture::new(&catalogue("released-bindings")).unwrap();
    let digest = digest_words(&f);
    let bytes: Vec<u8> = f.public[digest.start * 32..digest.end * 32]
        .chunks(32)
        .map(|w| w[31])
        .collect();
    let answer = f.release(&[]).unwrap();
    assert_eq!(bytes, f.trace.result_digest);
    assert_eq!(
        f.trace.result_digest,
        f.plan
            .commitment_hash()
            .digest(&answer.canonical_result().unwrap())
    );
    // The second column is computed after the proof, so no result row carries
    // it. A statement with another value still differs in the digest bytes.
    let mut changed = answer.clone();
    let Answer::Select { rows, .. } = &mut changed else {
        unreachable!()
    };
    let other = rows[1][1].clone();
    assert_ne!(rows[0][1], other);
    rows[0][1] = other;
    let mut other = f.trace.clone();
    other.result_digest = f
        .plan
        .commitment_hash()
        .digest(&changed.canonical_result().unwrap());
    let honest = f.public.clone();
    f.trace = other;
    f.reconstruct().unwrap();
    assert_eq!(honest[..digest.start * 32], f.public[..digest.start * 32]);
    assert_ne!(honest, f.public);
    // No constraint of this program relates the digest to a table. The digest
    // is a public input, and the verifier derives it from the released answer.
    emit(&f.plan, Some(f.input())).unwrap();
    let refused = Some(Error::Invalid("ACIR constraint in statement".into()));
    for word in digest {
        assert_eq!(
            altered_words(&f, |w| w[word][30] = 1),
            refused,
            "digest word {word}"
        );
    }
}

#[test]
fn every_revealed_block_matches_its_own_opening() {
    // One key signs for two issuers under two verification methods.
    let mut pair = graph_claims(&[CLAIM, OTHER], &["urn:issuer:a", "urn:issuer:b"]);
    assert_eq!(pair.credentials[0].issuer, pair.credentials[1].issuer);
    reveal_signatures(&mut pair);
    emit(&pair.plan, Some(pair.input())).unwrap();
    let cap = pair.plan.capacity().credentials as usize;
    assert_eq!(cap, 2);
    let start = |f: &Fixture| f.public.len() / 32 - 4 * cap;
    let s = start(&pair);
    for (name, block) in [("message", 0), ("method", 2), ("issuer", 3)] {
        let at = s + block * cap;
        assert!(
            constraint(altered_words(&pair, |w| w.swap(at, at + 1))),
            "exchanged {name}"
        );
    }
    assert!(constraint(altered_words(&pair, |w| {
        w.swap(s + 2 * cap, s + 2 * cap + 1);
        w.swap(s + 3 * cap, s + 3 * cap + 1);
    })));
    for word in s..s + 4 * cap {
        assert!(
            constraint(altered_words(&pair, |w| w[word][31] ^= 1)),
            "{word}"
        );
    }

    // Entries from the credential count onward are zero.
    let mut single = graph_claims(&[CLAIM], &["urn:issuer:a"]);
    reveal_signatures(&mut single);
    emit(&single.plan, Some(single.input())).unwrap();
    let s = start(&single);
    for block in 0..4 {
        let slot = s + block * cap;
        assert!(constraint(altered_words(&single, |w| w[slot + 1] = w[slot])));
    }
    assert!(constraint(altered_words(&single, |w| w[s - 1][31] = 0)));
    assert!(constraint(altered_words(&single, |w| w[s - 1][31] = 2)));

    // Hidden mode has only zeros.
    let hidden = graph_claims(&[CLAIM, OTHER], &["urn:issuer:a", "urn:issuer:b"]);
    let s = start(&hidden);
    emit(&hidden.plan, Some(hidden.input())).unwrap();
    for word in s - 1..s + 4 * cap {
        assert_eq!(hidden.public[word * 32..][..32], [0; 32]);
        assert!(
            constraint(altered_words(&hidden, |w| w[word][31] = 1)),
            "{word}"
        );
    }
}

#[test]
fn different_salts_do_not_distinguish_credentials() {
    let mut pair = reissued_pair();
    assert_eq!(
        sparq_zk_query::credential::assemble_issuer_dataset(
            &pair.credentials,
            &pair.policy.trust_members,
            fixture::DIGEST,
        )
        .unwrap_err(),
        Error::DuplicateCredential
    );
    let rejected = Some(Error::Invalid(
        "ACIR constraint in credential distinctness".into(),
    ));
    assert_eq!(emit(&pair.plan, Some(pair.input())).err(), rejected);
    reveal_signatures(&mut pair);
    assert_eq!(emit(&pair.plan, Some(pair.input())).err(), rejected);
    pair.credentials[1] = pair.credentials[0].clone();
    pair.reconstruct().unwrap();
    assert_eq!(emit(&pair.plan, Some(pair.input())).err(), rejected);
}

#[test]
fn poseidon2_commitment_keeps_credential_distinctness() {
    use sparq_zk_query::plan::CommitmentHash;
    let case = |sources: &[&str]| {
        let mut x = graph_pair_case(sources, &[]);
        x["commitmentHash"] = "poseidon2".into();
        let f = Fixture::new(&x).unwrap();
        assert_eq!(f.plan.commitment_hash(), CommitmentHash::Poseidon2);
        f
    };
    let valid = case(&[CLAIM, OTHER]);
    let compiled = emit(&valid.plan, None).unwrap();
    assert_eq!(
        compiled.artifact,
        emit(&valid.plan, Some(valid.input())).unwrap().artifact
    );
    let reissued = case(&[CLAIM, CLAIM]);
    assert_eq!(
        emit(&reissued.plan, Some(reissued.input())).err(),
        Some(Error::Invalid(
            "ACIR constraint in credential distinctness".into()
        ))
    );
}

#[test]
fn credential_content_is_independent_of_slot_capacity() {
    let mut x = catalogue("bgp");
    x["bounds"]["credentials"] = 2.into();
    x["bounds"]["quadsPerCredential"] = 8.into();
    x["credentialQuadBounds"] = serde_json::json!([4, 8]);
    x["query"] = GRAPH_PAIR.into();
    x["sources"] = serde_json::json!([CLAIM, CLAIM]);
    let f = Fixture::new(&x).unwrap();
    assert_eq!(f.plan.credential_quad_capacities(), [4, 8]);
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Invalid(
            "ACIR constraint in credential distinctness".into()
        ))
    );
}

#[test]
#[ignore = "requires pinned nargo and bb"]
fn noir_graph_pair_requires_distinct_issuer_or_content() {
    use sparq_zk_query::witness::{prover_toml_enveloped, EnvelopeInput};
    let root = tempfile::tempdir().unwrap();
    let pair = reissued_pair();
    let prover = noir_prover(&pair, root.path());
    for (label, mut f) in [
        ("content", graph_claims(&[CLAIM, OTHER], &[])),
        (
            "issuer",
            graph_claims(&[CLAIM, CLAIM], &["urn:issuer", "urn:other"]),
        ),
        ("reissued", pair),
    ] {
        for revealed in [false, true] {
            let inputs = revealed.then(|| reveal_signatures(&mut f));
            let witness = prover_toml_enveloped(
                &f.plan,
                &f.credentials,
                &f.trace,
                fixture::DIGEST,
                SALT,
                EnvelopeInput {
                    policy: &f.policy,
                    evidence: &f.evidence,
                    revealed: inputs.as_ref(),
                },
            )
            .unwrap();
            let result = prover.execute(&witness, &format!("{label}_{revealed}"));
            if label == "reissued" {
                let error = result.unwrap_err();
                assert!(
                    error.to_string().contains("duplicate credential content"),
                    "{error}"
                );
            } else {
                result.unwrap();
            }
        }
    }
}

fn noir_prover(f: &Fixture, root: &Path) -> sparq_zk_compose::driver::ProgramProver {
    use sparq_zk_compose::driver::ProgramProver;
    let package = sparq_zk_query::codegen::generate(&f.plan).unwrap();
    for (name, source) in package.files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as symlink;
    symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk"),
        root.join("zk"),
    )
    .unwrap();
    ProgramProver::new(root, &package.name).unwrap()
}

#[test]
#[ignore = "requires pinned nargo and bb"]
fn noir_solves_empty_presentation_only_with_empty_holder_evidence() {
    let root = tempfile::tempdir().unwrap();
    let mut f = empty_presentation();
    assert_both_refuse(&f, Error::Invalid("holder evidence coverage".into()));
    f.evidence.holders.clear();
    noir_prover(&f, root.path())
        .execute(&f.noir_toml().unwrap(), "empty")
        .unwrap();
}

#[test]
#[ignore = "requires pinned nargo and bb"]
fn noir_solves_both_policies_refused_by_direct_admission() {
    compare_with_noir(&excluded_policies().map(|(f, reason)| (f, Some(reason))));
}

#[test]
#[ignore = "requires pinned nargo and bb"]
fn noir_solves_omitted_and_explicit_singleton_status_size() {
    compare_with_noir(&[
        (status_size_case(None), None),
        (
            status_size_case(Some(("urn:entry", &typed("1", "integer")))),
            Some("ACIR explicit statusSize"),
        ),
    ]);
}

#[test]
#[ignore = "requires pinned nargo and bb"]
fn noir_solves_graph_and_validity_cases_across_the_direct_profile_boundary() {
    compare_with_noir(&[(
        graph_case("SELECT ?g WHERE"),
        Some("ACIR credential graph label release"),
    )]);
    compare_with_noir(&[(graph_case("ASK"), None)]);
    compare_with_noir(&[
        (
            validity_case(Some(2020), None, Some(2020)),
            Some("ACIR validity requires validUntil"),
        ),
        (
            validity_case(None, Some(2030), Some(2020)),
            Some("ACIR validity requires validFrom"),
        ),
        (validity_case(Some(2020), Some(2030), Some(2020)), None),
    ]);
}

fn compare_with_noir(fixtures: &[(Fixture, Option<&str>)]) {
    let root = tempfile::tempdir().unwrap();
    let first = &fixtures[0].0;
    let prover = noir_prover(first, root.path());
    for (f, refusal) in fixtures {
        assert_eq!(first.plan.hash(), f.plan.hash());
        prover.execute(&f.noir_toml().unwrap(), "profile").unwrap();
        assert_eq!(
            emit(&f.plan, Some(f.input())).err(),
            refusal.map(|why| Error::Unsupported(why.into()))
        );
    }
}

#[test]
fn holder_status_and_time_are_bound_to_one_credential() {
    let mut x = envelope_case();
    let mut f = Fixture::new(&x).unwrap();
    emit(&f.plan, Some(f.input())).unwrap();
    f.evidence.credentials[0].statuses[0].path[0][31] ^= 1;
    assert!(
        matches!(emit(&f.plan,Some(f.input())),Err(Error::Invalid(ref why)) if why.contains("status"))
    );
    f.evidence.credentials[0].statuses[0].path[0][31] ^= 1;
    f.evidence.credentials[0].statuses[0].root[31] ^= 1;
    assert!(
        matches!(emit(&f.plan,Some(f.input())),Err(Error::Invalid(ref why)) if why.contains("status"))
    );
    f.evidence.credentials[0].statuses[0].root[31] ^= 1;
    f.evidence.holders[0].signature.s += ark_ed_on_bn254::Fr::from(1);
    assert_eq!(
        f.noir_toml().err(),
        Some(Error::Invalid("holder signature".into()))
    );
    assert!(
        matches!(emit(&f.plan,Some(f.input())),Err(Error::Invalid(ref why)) if why.contains("holder signature"))
    );
    f.evidence.holders[0].signature.s -= ark_ed_on_bn254::Fr::from(1);
    f.evidence.credentials[0].statuses[0].path_index = 1;
    assert!(matches!(
        emit(&f.plan, Some(f.input())),
        Err(Error::Unsupported(_))
    ));
    x["created"] = "2025-09-01T00:00:00Z".into();
    let older = Fixture::new(&x).unwrap();
    assert!(
        matches!(emit(&older.plan,Some(older.input())),Err(Error::Invalid(ref why)) if why.contains("validity"))
    );
}

#[derive(Default)]
struct Store(Mutex<Option<Challenge32>>);
impl ChallengeStore for Store {
    fn consume(&self, challenge: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        Ok(if self.0.lock().unwrap().replace(*challenge).is_none() {
            ChallengeOutcome::Fresh
        } else {
            ChallengeOutcome::AlreadyConsumed
        })
    }
}

#[test]
#[ignore = "requires pinned nargo, bb and local CRS"]
fn same_request_workflow_with_separate_keys_and_single_use_challenges() {
    round_trip(
        "authenticated-smoke",
        Answer::Ask(true),
        IssuerPolicy::Listed,
    );
}

#[test]
#[ignore = "requires pinned nargo, bb and local CRS"]
fn both_backends_require_a_decision_on_verified_open_issuers() {
    round_trip("authenticated-smoke", Answer::Ask(true), IssuerPolicy::Open);
}

#[test]
#[ignore = "requires pinned nargo, bb and local CRS"]
fn both_backends_verify_the_expanded_release_before_consuming_the_challenge() {
    round_trip("released-bindings", released_ages(), IssuerPolicy::Listed);
}

#[test]
#[ignore = "requires pinned nargo, bb and local CRS"]
fn both_compilers_refuse_duplicate_credentials_before_proving() {
    let f = reissued_pair();
    let data = &f.credentials;
    let root = tempfile::tempdir().unwrap();
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let crs = "/tmp/sparq_noir_query_crs";
    let now = 1_794_576_000;
    for backend in [
        compiler(root.path(), crs).unwrap(),
        Compiler::new(root.path(), tree).unwrap().with_crs_path(crs),
    ] {
        let mut policy = sparq_zk_query::capacity::BucketPolicy::default();
        policy.allow_plan(&f.plan);
        let backend = backend.with_bucket_policy(policy);
        let prepared = backend.prepare(GRAPH_PAIR, f.plan.bounds()).unwrap();
        let request = live_request(&f, prepared, GRAPH_PAIR, IssuerPolicy::Listed, now);
        assert_eq!(
            backend
                .prove(&request, data, &[], &SuiteEncoder, SALT, || now)
                .err(),
            Some(Error::DuplicateCredential)
        );
        let revealed = request
            .with_signature_mode(sparq_zk_query::request::SignatureMode::Revealed)
            .unwrap();
        assert_eq!(
            backend
                .prove_with_envelope(&revealed, data, &[], SALT, &f.evidence, || now)
                .err(),
            Some(Error::DuplicateCredential)
        );
    }
}

/// The public witness indices of a compiled program, in program order.
fn public_witnesses(artifact: &serde_json::Value) -> Vec<usize> {
    use base64::Engine;
    use std::io::Read;
    struct Reader(std::vec::IntoIter<u8>);
    impl Reader {
        fn number(&mut self, bytes: usize) -> usize {
            (0..bytes).fold(0, |n, _| n << 8 | usize::from(self.0.next().unwrap()))
        }
        fn array(&mut self) -> usize {
            match self.number(1) {
                n @ 0x90..=0x9f => n - 0x90,
                0xdc => self.number(2),
                0xdd => self.number(4),
                n => panic!("MessagePack array {n:x}"),
            }
        }
        fn uint(&mut self) -> usize {
            match self.number(1) {
                n @ 0..=0x7f => n,
                n @ 0xcc..=0xcf => self.number(1 << (n - 0xcc)),
                n => panic!("MessagePack integer {n:x}"),
            }
        }
        /// Read past one value of any type.
        fn skip(&mut self) {
            let tag = self.number(1);
            let (bytes, values) = match tag {
                0..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => (0, 0),
                0x80..=0x8f => (0, 2 * (tag - 0x80)),
                0x90..=0x9f => (0, tag - 0x90),
                0xa0..=0xbf => (tag - 0xa0, 0),
                0xc4..=0xc6 => (self.number(1 << (tag - 0xc4)), 0),
                0xcc..=0xcf => (1 << (tag - 0xcc), 0),
                0xd0..=0xd3 => (1 << (tag - 0xd0), 0),
                0xd9..=0xdb => (self.number(1 << (tag - 0xd9)), 0),
                0xdc | 0xdd => (0, self.number(2 << (tag - 0xdc))),
                0xde | 0xdf => (0, 2 * self.number(2 << (tag - 0xde))),
                _ => panic!("MessagePack value {tag:x}"),
            };
            self.advance(bytes);
            (0..values).for_each(|_| self.skip());
        }
        fn advance(&mut self, bytes: usize) {
            assert_eq!(self.0.by_ref().take(bytes).count(), bytes);
        }
    }
    let encoded = base64::engine::general_purpose::STANDARD
        .decode(artifact["bytecode"].as_str().unwrap())
        .unwrap();
    let mut bytes = vec![];
    flate2::read::GzDecoder::new(&encoded[..])
        .read_to_end(&mut bytes)
        .unwrap();
    let mut r = Reader(bytes.into_iter());
    assert_eq!(r.number(1), 3);
    r.array();
    assert_eq!(r.array(), 1, "one circuit");
    assert_eq!(r.array(), 7, "circuit fields");
    // The name, the last witness index, the opcodes and the private inputs.
    (0..4).for_each(|_| r.skip());
    let public = (0..r.array()).map(|_| r.uint()).collect();
    assert_eq!(r.array(), 0, "return values");
    public
}

/// The witness indices that the program interface gives to its public words.
/// The compiler numbers the flattened parameters from zero in order.
fn interface_witnesses(artifact: &serde_json::Value) -> Vec<usize> {
    fn width(ty: &serde_json::Value) -> usize {
        match ty["kind"].as_str().unwrap() {
            "field" | "integer" | "boolean" => 1,
            "array" => ty["length"].as_u64().unwrap() as usize * width(&ty["type"]),
            "struct" => ty["fields"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| width(&f["type"]))
                .sum(),
            kind => panic!("ABI type {kind}"),
        }
    }
    let mut next = 0;
    let mut public = vec![];
    for parameter in artifact["abi"]["parameters"].as_array().unwrap() {
        let end = next + width(&parameter["type"]);
        if parameter["visibility"] == "public" {
            public.extend(next..end);
        }
        next = end;
    }
    public
}

#[test]
#[ignore = "requires pinned nargo, bb and local CRS"]
fn every_public_word_is_bound_by_the_proof() {
    use sparq_zk_query::statement::{public_input_bytes, Layout, Statement};
    let root = tempfile::tempdir().unwrap();
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let crs = "/tmp/sparq_noir_query_crs";
    let now = 1_794_576_000;
    let x = catalogue("released-bindings");
    let f = Fixture::new(&x).unwrap();
    let query = x["query"].as_str().unwrap();
    let verifier = sparq_zk_compose::driver::CircuitProver::new(root.path()).with_crs_path(crs);
    for (native, backend) in [
        (true, compiler(root.path(), crs).unwrap()),
        (
            false,
            Compiler::new(root.path(), tree).unwrap().with_crs_path(crs),
        ),
    ] {
        let prepared = backend.prepare(query, f.plan.bounds()).unwrap();
        let (artifact, key) = (prepared.artifact.clone(), prepared.verification_key.clone());
        let request = live_request(&f, prepared, query, IssuerPolicy::Listed, now);
        let presentation = backend
            .prove(&request, &f.credentials, &[], &SuiteEncoder, SALT, || now)
            .unwrap();
        // The verifier derives every word from its own request and the answer.
        let statement = Statement::for_answer(
            &f.plan,
            request.digest(),
            presentation.input_commitment,
            presentation.signature_mode,
            &presentation.result,
        )
        .unwrap();
        let words = Layout::new(&f.plan)
            .reconstruct_authenticated_with_envelope(
                &f.plan,
                &statement,
                &request.envelope_inputs().unwrap(),
            )
            .unwrap();
        // The program has one public input for each word, in the same order,
        // also for a word that no constraint reads.
        let expected = if native {
            (0..words.len()).collect()
        } else {
            Layout::new(&f.plan)
                .audit_authenticated_artifact(&artifact)
                .unwrap();
            interface_witnesses(&artifact)
        };
        assert_eq!(expected.len(), words.len());
        assert_eq!(public_witnesses(&artifact), expected);
        let verify = |words: &[[u8; 32]]| {
            verifier
                .verify_with(
                    &presentation.proof,
                    &public_input_bytes(words),
                    &key,
                    root.path(),
                )
                .unwrap()
        };
        assert!(verify(&words));
        assert!(!verify(&words[1..]), "missing first word");
        assert!(!verify(&words[..words.len() - 1]), "missing last word");
        assert!(!verify(&[&words[..], &[[0; 32]]].concat()), "extra word");
        for i in 0..words.len() {
            let mut altered = words.clone();
            altered[i][31] ^= 1;
            assert!(!verify(&altered), "public word {i}");
        }
    }
}

fn live_request(
    f: &Fixture,
    prepared: sparq_zk_query::method::Prepared,
    query: &str,
    issuers: IssuerPolicy,
    now: u64,
) -> Request {
    let select = matches!(f.trace.result, ResultValue::Select { .. });
    let open = issuers == IssuerPolicy::Open;
    let bounds = f.plan.bounds();
    let id = |s: &str| Identifier::new(s).unwrap();
    let audience = id("urn:verifier");
    let stored = StoredRequest::new(StoredRequestSpec {
        requirements: QueryRequirements::new(RequirementsSpec {
            contract: if select {
                ResultContract::SelectSequence
            } else {
                ResultContract::AskBoolean
            },
            mode: EvaluationMode::ExactBounded,
            authority: ScopeAuthority::HolderDeclared,
            anchor: None,
            source_evidence: Some(SourceEvidence::IssuerAuthenticated),
            status: Some(StatusPolicy::NotRequested),
            holder: Some(HolderPolicy::BearerAccepted),
            assembly: DatasetAssembly::UnionDefaultGraph,
            query_profile: QueryProfile {
                dialect: id("urn:sparq:sparql11"),
                fragment: id(PROFILE),
            },
            accepted_suites: vec![id(SUITE)],
            accepted_mappings: vec![id(PROFILE)],
            accepted_linking: vec![id(PROFILE)],
            resources: ResourceBounds::new(bounds.rows_per_table, 1 << 24).unwrap(),
            methods: vec![prepared.descriptor],
        })
        .unwrap(),
        query: query.into(),
        challenge: Challenge32::new([8; 32]).unwrap(),
        audience,
        not_before: now - 1,
        not_after: now + 60,
        form: if select {
            QueryForm::Select
        } else {
            QueryForm::Ask
        },
        base_iri: None,
        describe_policy: None,
    })
    .unwrap();
    let mut policy = f.policy.clone();
    if open {
        policy.trust_members.clear();
    }
    Request::new_authenticated_with_issuer_policy(
        stored,
        bounds,
        prepared.verification_key,
        policy,
        issuers,
        None,
    )
    .unwrap()
}

fn round_trip(name: &str, expected: Answer, issuers: IssuerPolicy) {
    let root = tempfile::tempdir().unwrap();
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let crs = "/tmp/sparq_noir_query_crs";
    let x = catalogue(name);
    let f = Fixture::new(&x).unwrap();
    let select = matches!(expected, Answer::Select { .. });
    let open = issuers == IssuerPolicy::Open;
    let bounds = f.plan.bounds();
    let query = x["query"].as_str().unwrap();
    let now = 1_794_576_000;
    let id = |s: &str| Identifier::new(s).unwrap();
    let audience = id("urn:verifier");
    let mut keys = vec![];
    let stale = Fixture::new(&envelope_case()).unwrap().evidence.credentials;
    for backend in [
        compiler(root.path(), crs).unwrap(),
        Compiler::new(root.path(), tree).unwrap().with_crs_path(crs),
    ] {
        let prepared = backend.prepare(query, bounds).unwrap();
        keys.push(prepared.verification_key.clone());
        let mut request = live_request(&f, prepared, query, issuers.clone(), now);
        if open {
            let content = sparq_zk_query::issuer_policy::disclose_issuers(&f.credentials).unwrap();
            request = request.with_issuer_evidence(&content).unwrap();
        }
        let mut evidence = sparq_zk_query::witness::EnvelopeWitness::default();
        evidence.credentials.resize(2, Default::default());
        assert_eq!(
            backend
                .prove_with_envelope(&request, &f.credentials, &[], SALT, &evidence, || now)
                .err(),
            Some(Error::Capacity("envelope evidence slots".into()))
        );
        // The shared count check runs before private credential processing,
        // independently of either backend's own admission checks.
        let mut malformed = f.credentials.clone();
        malformed[0].credential.document.clear();
        assert_eq!(
            backend
                .prove_with_envelope(&request, &malformed, &[], SALT, &evidence, || now)
                .err(),
            Some(Error::Capacity("envelope evidence slots".into()))
        );
        evidence.credentials.clone_from(&stale);
        assert_eq!(
            backend
                .prove_with_envelope(&request, &malformed, &[], SALT, &evidence, || now)
                .err(),
            Some(Error::Invalid("disabled status evidence".into()))
        );
        evidence.credentials[0].statuses.clear();
        let presentation = backend
            .prove_with_envelope(&request, &f.credentials, &[], SALT, &evidence, || now)
            .unwrap();
        let store = Store::default();
        let verify = |p: &_| backend.verify(&request, p, &SuiteEncoder, &audience, &store, || now);
        let mut bad = presentation.clone();
        bad.proof[0] ^= 1;
        if open {
            assert_eq!(
                verify(&presentation),
                Err(Error::Invalid("open issuer decision required".into()))
            );
            let decide = |p, decision: Option<bool>| {
                backend.verify_with_issuer_decision(
                    &request,
                    p,
                    &audience,
                    &store,
                    || now,
                    |signers| {
                        assert_eq!(signers, [f.credentials[0].trust_member().unwrap()]);
                        decision.expect("issuer decision before proof verification")
                    },
                )
            };
            assert_eq!(
                decide(&bad, None),
                Err(Error::Invalid("query proof".into()))
            );
            assert_eq!(
                decide(&presentation, Some(false)),
                Err(Error::Invalid("open issuer decision rejected".into()))
            );
            assert!(store.0.lock().unwrap().is_none());
            assert_eq!(decide(&presentation, Some(true)).unwrap(), expected);
            assert!(matches!(
                decide(&presentation, Some(true)),
                Err(Error::Protocol(e)) if e.code() == ErrorCode::ChallengeReplayed
            ));
            continue;
        }
        assert!(verify(&bad).is_err());
        assert!(store.0.lock().unwrap().is_none());
        if select {
            let reject = |edit: fn(&mut Vec<Vec<Option<oxrdf::Term>>>), reason: &str| {
                let mut altered = presentation.clone();
                let Answer::Select { rows, .. } = &mut altered.result else {
                    unreachable!()
                };
                edit(rows);
                assert_eq!(verify(&altered), Err(Error::Invalid(reason.into())));
                assert!(store.0.lock().unwrap().is_none());
            };
            reject(|r| r[0][1] = r[1][1].clone(), "released expression");
            reject(|r| r.reverse(), "result order");
            reject(|r| r.push(r[1].clone()), "duplicate released binding");
        }
        assert_eq!(verify(&presentation).unwrap(), expected);
        assert!(verify(&presentation).is_err());
    }
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn changed_salt_and_issuer_root_are_rejected() {
    let f = Fixture::new(&catalogue("authenticated-smoke")).unwrap();
    let changed = BackendWitness {
        salt: [4; 32],
        ..f.input()
    };
    assert!(
        matches!(emit(&f.plan,Some(changed)),Err(Error::Invalid(ref why)) if why.ends_with("commitment"))
    );
    let mut public = f.public.clone();
    // The empty parameter arrays still occupy canonical ABI slots.
    let layout = sparq_zk_query::statement::Layout::new(&f.plan);
    let root = digest_words(&f).end;
    assert_eq!(root, 68 + layout.parameters * 8 + layout.indices + 1 + 32);
    public[root * 32 + 31] ^= 1;
    let changed = BackendWitness {
        public: &public,
        ..f.input()
    };
    assert!(
        matches!(emit(&f.plan,Some(changed)),Err(Error::Invalid(ref why)) if why.ends_with("issuer"))
    );
}

#[test]
fn computed_average_is_released_as_its_canonical_decimal() {
    let f = with_object("SELECT (AVG(?x) AS ?v) { VALUES ?x { 1 4 } }", "<urn:o>");
    emit(&f.plan, Some(f.input())).unwrap();
    let value = oxrdf::Literal::new_typed_literal("2.5", oxrdf::vocab::xsd::DECIMAL).into();
    // The release derives the computed term without a vocabulary entry.
    let answer = Answer::release(&f.trace.result, &f.plan, &[], &SuiteEncoder).unwrap();
    assert_eq!(
        answer,
        Answer::Select {
            variables: vec!["v".into()],
            rows: vec![vec![Some(value)]]
        }
    );
    assert_eq!(
        answer.encode_for_plan(&f.plan).unwrap(),
        f.trace.witness_result(&f.plan).unwrap()
    );
}

#[test]
fn exact_average_and_canonical_sample_match_the_shared_trace() {
    for query in [
        "SELECT (AVG(?x) AS ?a) WHERE { VALUES ?x { 1 4 } }",
        "SELECT (AVG(DISTINCT ?x) AS ?a) WHERE { VALUES ?x { -3 -3 4 } }",
        "SELECT (AVG(?x) AS ?a) WHERE { VALUES ?x { UNDEF } }",
        "SELECT (AVG(?x) AS ?a) WHERE { VALUES ?x { 1 UNDEF } }",
        "SELECT (SAMPLE(?x) AS ?s) WHERE { VALUES (?i ?x) { (1 <urn:a>) (2 <urn:b>) (3 UNDEF) } }",
        "SELECT (SAMPLE(?x) AS ?s) WHERE { VALUES (?i ?x) { (1 <urn:b>) (2 <urn:a>) (3 UNDEF) } }",
    ] {
        let f = with_object(query, "<urn:o>");
        let solved = emit(&f.plan, Some(f.input())).unwrap();
        assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
        assert!(!f.noir_toml().unwrap().is_empty());
        let sample = query.contains("SAMPLE");
        assert_eq!(f.controls(), [if sample { "sample" } else { "avg" }]);
        if sample {
            let (_, altered) = f.altered_outputs().pop().unwrap();
            let other = altered.tables[1].rows[0][0];
            assert!(other.bound && !other.same_term(f.trace.tables[1].rows[0][0]));
            assert!(f.trace.tables[0].rows.iter().any(|r| r.contains(&other)));
        }
    }
    // Noir rounds this quotient. The direct backend proves only exact ones.
    let f = with_object(
        "SELECT (AVG(?x) AS ?a) WHERE { VALUES ?x { 0 0 1 } }",
        "<urn:o>",
    );
    assert_eq!(
        emit(&f.plan, Some(f.input())).err(),
        Some(Error::Capacity("ACIR average precision".into()))
    );
}

#[test]
fn negated_sets_deduplicate_per_direction_and_preserve_union_bags() {
    let mut x = catalogue("bgp");
    x["sources"] = serde_json::json!(["<urn:a> <urn:p> <urn:b> .
        <urn:a> <urn:q> <urn:b> .
        <urn:b> <urn:r> <urn:a> .
        <urn:a> <urn:excluded> <urn:c> ."]);
    x["bounds"]["quadsPerCredential"] = 8.into();
    for (query, endpoints) in [
        (
            "SELECT ?x { <urn:a> !(<urn:excluded>|^<urn:excluded>) ?x }",
            2,
        ),
        ("SELECT ?x { ?x !<urn:excluded> ?x }", 0),
    ] {
        x["query"] = query.into();
        let f = Fixture::new(&x).unwrap();
        let solved = emit(&f.plan, Some(f.input())).unwrap();
        assert_eq!(solved.artifact, emit(&f.plan, None).unwrap().artifact);
        assert_eq!(f.controls(), vec!["negated"; endpoints]);
    }
}

fn poseidon2_case(name: &str) -> (Fixture, Fixture) {
    let mut x = catalogue(name);
    let sha = Fixture::new(&x).unwrap();
    x["commitmentHash"] = "poseidon2".into();
    (sha, Fixture::new(&x).unwrap())
}

#[test]
fn poseidon2_commitment_is_a_separate_configuration() {
    use sparq_zk_query::plan::CommitmentHash;
    for name in ["authenticated-smoke", "join-two-credentials"] {
        let (sha, p2) = poseidon2_case(name);
        assert_eq!(p2.plan.commitment_hash(), CommitmentHash::Poseidon2);
        assert_ne!(sha.plan.hash(), p2.plan.hash());
        // Only the commitment and result digest words differ.
        let digest = digest_words(&sha);
        let words = |f: &Fixture| f.public.chunks(32).map(<[u8]>::to_vec).collect::<Vec<_>>();
        let (a, b) = (words(&sha), words(&p2));
        let differ: Vec<_> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
        assert!(differ
            .iter()
            .all(|&i| (32..64).contains(&i) || digest.contains(&i)));
        assert!(differ.iter().any(|i| digest.contains(i)));
        assert!(differ.len() > 1);
        let program = emit(&p2.plan, Some(p2.input())).unwrap();
        assert_eq!(program.artifact, emit(&p2.plan, None).unwrap().artifact);
        assert!(!program.opcodes.contains_key("Sha256Compression"));
        p2.controls();
        // Each circuit rejects the other configuration's statement.
        for (f, other) in [(&p2, &sha), (&sha, &p2)] {
            let input = BackendWitness {
                public: &other.public,
                ..f.input()
            };
            assert_eq!(
                emit(&f.plan, Some(input)).err(),
                Some(Error::Invalid("ACIR constraint in commitment".into()))
            );
        }
        // A changed salt breaks the Poseidon2 commitment too.
        let input = BackendWitness {
            salt: [4; 32],
            ..p2.input()
        };
        assert_eq!(
            emit(&p2.plan, Some(input)).err(),
            Some(Error::Invalid("ACIR constraint in commitment".into()))
        );
    }
}

#[test]
fn noir_compiler_refuses_the_poseidon2_commitment() {
    use sparq_zk_query::plan::CommitmentHash;
    let root = tempfile::tempdir().unwrap();
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let x = catalogue("authenticated-smoke");
    let noir = Compiler::new(root.path(), tree)
        .unwrap()
        .with_commitment_hash(CommitmentHash::Poseidon2);
    assert_eq!(
        noir.prepare(
            x["query"].as_str().unwrap(),
            fixture::plan(&x).unwrap().bounds()
        )
        .err(),
        Some(Error::Unsupported(
            "Poseidon2 commitment requires direct ACIR".into()
        ))
    );
}

#[test]
#[ignore = "requires pinned bb and local CRS"]
fn poseidon2_commitment_round_trip_through_the_request() {
    use sparq_zk_query::{capacity::BucketPolicy, plan::CommitmentHash};
    let root = tempfile::tempdir().unwrap();
    let x = catalogue("authenticated-smoke");
    let (_, f) = poseidon2_case("authenticated-smoke");
    let query = x["query"].as_str().unwrap();
    let now = 1_794_576_000;
    let mut policy = BucketPolicy::default();
    policy.allow_plan(&f.plan);
    let backend = compiler(root.path(), "/tmp/sparq_noir_query_crs")
        .unwrap()
        .with_commitment_hash(CommitmentHash::Poseidon2)
        .with_bucket_policy(policy);
    let prepared = backend.prepare(query, f.plan.bounds()).unwrap();
    assert_eq!(prepared.plan.hash(), f.plan.hash());
    let request = live_request(&f, prepared, query, IssuerPolicy::Listed, now);
    assert_eq!(request.commitment_hash(), CommitmentHash::Poseidon2);
    assert!(request.canonical_rdf().contains("commitmentHash"));
    let evidence = sparq_zk_query::witness::EnvelopeWitness::default();
    let presentation = backend
        .prove_with_envelope(&request, &f.credentials, &[], SALT, &evidence, || now)
        .unwrap();
    assert_eq!(presentation.input_commitment, f.commitment().unwrap());
    let store = Store::default();
    let audience = Identifier::new("urn:verifier").unwrap();
    let verify = |p: &_| backend.verify(&request, p, &SuiteEncoder, &audience, &store, || now);
    let mut bad = presentation.clone();
    bad.input_commitment = fixture::Fixture::new(&x).unwrap().commitment().unwrap();
    assert!(verify(&bad).is_err());
    assert_eq!(verify(&presentation).unwrap(), Answer::Ask(true));
}

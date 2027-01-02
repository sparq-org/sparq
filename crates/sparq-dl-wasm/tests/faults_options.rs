use sparq_dl_wasm::check_owl_dl_json;

#[test]
fn budget_limits_fit_wasm() {
    for key in ["maxNodes", "maxJustificationChecks"] {
        let check = |n: u64| {
            let opts = format!(r#"{{"budget":{{"{key}":{n}}}}}"#);
            check_owl_dl_json("", None, "turtle", Some(&opts))
        };
        check(4_294_967_295).unwrap();
        assert!(check(4_294_967_296).unwrap_err().contains(key));
    }
}

#[test]
fn ambiguous_options_are_rejected() {
    for opts in [
        r#"{"budget":{"maxSteps":0},"budget":{}}"#,
        r#"{"budget":{"maxNodes":0,"max\u004eodes":1}}"#,
    ] {
        assert!(
            check_owl_dl_json("", None, "turtle", Some(opts)).is_err(),
            "{opts}"
        );
    }
}

#[test]
fn named_modes_require_exact_spellings() {
    for opts in [
        r#"{"inferred":"all","datatypeMap":"owl2"}"#,
        r#"{"inferred":"direct","datatypeMap":"extended"}"#,
    ] {
        check_owl_dl_json("", None, "", Some(opts)).unwrap();
    }
    for opts in [
        r#"{"inferred":"Direct"}"#,
        r#"{"datatypeMap":"owl"}"#,
        r#"{"justifications":"true"}"#,
    ] {
        assert!(
            check_owl_dl_json("", None, "", Some(opts)).is_err(),
            "{opts}"
        );
    }
}

#[test]
fn syntax_errors_identify_the_input_position() {
    let opts = r#"{"inferred":"é",}"#;
    let error = check_owl_dl_json("", None, "", Some(opts)).unwrap_err();
    assert!(error.contains("byte 17"), "{error}");
    assert!(error.contains("member name"), "{error}");
}

#[test]
fn invalid_limits_distinguish_type_from_overflow() {
    for (limit, reason) in [
        ("-1", "non-negative integer"),
        ("0.5", "non-negative integer"),
        ("18446744073709551616", "too large"),
    ] {
        let opts = format!(r#"{{"budget":{{"maxSteps":{limit}}}}}"#);
        let error = check_owl_dl_json("", None, "", Some(&opts)).unwrap_err();
        assert!(
            error.contains("maxSteps") && error.contains(reason),
            "{error}"
        );
    }
}

use sparq_difftest::filter::{
    filter_equality, float_greater_than, name_matches_range, Equality, GreaterThan,
};
use sparq_difftest::term::XSD;
use sparq_difftest::{
    canonical_key, dt_compare, numeric_equal, parse_datetime, parse_duration, parse_numeric,
    solutions_isomorphic, Solution, TemporalOrder, Term,
};

fn lit(local: &str, text: &str) -> Term {
    Term::Literal {
        lexical: text.into(),
        datatype: format!("{XSD}{local}"),
        lang: None,
    }
}

#[test]
fn numeric_syntax_is_xsd() {
    for (local, bad) in [
        ("integer", "+-2"),
        ("integer", "1_0"),
        ("decimal", "++1"),
        ("decimal", ".-5"),
        ("decimal", "1_2.3"),
        ("decimal", "1e0"),
        ("float", "+nan"),
    ] {
        assert!(
            parse_numeric(bad, &format!("{XSD}{local}")).is_none(),
            "{bad}"
        );
    }
    for good in ["+.2", "1.", "-.1", " +000.0\t"] {
        assert!(
            parse_numeric(good, &format!("{XSD}decimal")).is_some(),
            "{good}"
        );
    }
}

#[test]
fn derived_integers_respect_value_ranges() {
    for (kind, good, bad) in [
        ("byte", "-128", "-129"),
        ("short", "32767", "32768"),
        ("int", "-2147483648", "-2147483649"),
        ("long", "9223372036854775807", "9223372036854775808"),
        ("unsignedByte", "255", "256"),
        ("unsignedShort", "65535", "65536"),
        ("unsignedInt", "4294967295", "4294967296"),
        (
            "unsignedLong",
            "18446744073709551615",
            "18446744073709551616",
        ),
        ("negativeInteger", "-1", "0"),
        ("nonNegativeInteger", "-0", "-1"),
        ("positiveInteger", "1", "+0"),
        ("nonPositiveInteger", "0", "1"),
    ] {
        let dt = format!("{XSD}{kind}");
        assert!(parse_numeric(good, &dt).is_some(), "{kind}");
        assert!(parse_numeric(bad, &dt).is_none(), "{kind}");
    }
}

#[test]
fn signed_nan_is_not_a_number_literal() {
    for bad in ["-NaN", "+NaN", "-nan"] {
        assert!(parse_numeric(bad, &format!("{XSD}double")).is_none());
    }
}

#[test]
fn xsd_whitespace_excludes_nonbreaking_spaces() {
    let padded = "\u{a0}1";
    assert_eq!(
        filter_equality(&lit("boolean", padded), &lit("boolean", "true")),
        None
    );
    assert_ne!(
        canonical_key(&lit("boolean", padded)),
        canonical_key(&lit("boolean", "true"))
    );
    assert!(parse_numeric(padded, &format!("{XSD}integer")).is_none());
    assert!(parse_datetime("2000-01-01\u{a0}", &format!("{XSD}date")).is_none());
    assert!(parse_duration("\u{a0}P1Y", &format!("{XSD}duration")).is_none());
}

#[test]
fn decimal_promotion_rounds_once() {
    // Just above the midpoint between 1 and the next double.
    let a = parse_numeric(
        "1.000000000000000111022302462515654042363166809082031251",
        &format!("{XSD}decimal"),
    )
    .unwrap();
    let b = parse_numeric("1.0000000000000002", &format!("{XSD}double")).unwrap();
    assert!(numeric_equal(&a, &b));
    assert!(numeric_equal(&b, &a));
}

#[test]
fn calendar_fields_have_fixed_width() {
    for bad in [
        "1-01-01",
        "02000-01-01",
        "2000-1-01",
        "2000-01-1",
        "2000-01-01-1:00",
        "2000-01-01+01:0",
    ] {
        assert!(
            parse_datetime(bad, &format!("{XSD}date")).is_none(),
            "{bad}"
        );
    }
}

#[test]
fn clock_fields_use_two_digits_and_optional_fraction() {
    assert!(parse_datetime("+2000-01-01T00:00:00Z", &format!("{XSD}dateTime")).is_none());
    for bad in [
        "00:00:00.1_1",
        "1:00:00",
        "00:1:00",
        "00:00:1",
        "00:00:00.",
        "00:00:1e1",
        "00:00:0_1",
        "00:00:00+01:+1",
    ] {
        assert!(
            parse_datetime(&format!("2020-01-01T{bad}"), &format!("{XSD}dateTime")).is_none(),
            "{bad}"
        );
    }
}

#[test]
fn extended_years_keep_midnight_continuous() {
    let dt = |s| parse_datetime(s, &format!("{XSD}dateTime")).unwrap();
    assert_eq!(
        dt_compare(
            &dt("300000000000-12-31T24:00:00Z"),
            &dt("300000000001-01-01T00:00:00Z")
        ),
        TemporalOrder::Equal
    );
}

#[test]
fn invalid_lexicals_cannot_impersonate_canonical_values() {
    let mut collisions = Vec::new();
    for (kind, good, bad) in [
        ("dateTime", "1970-01-01T00:00:00Z", "Z0"),
        ("date", "1970-01-01", "L0"),
        ("duration", "P1Y", "12\u{1f}0"),
        ("decimal", "0.00000001", "1E-8"),
    ] {
        let a = lit(kind, good);
        let b = lit(kind, bad);

        let row = |t| Solution::from([("x".into(), t), ("y".into(), Term::Blank("r".into()))]);
        if canonical_key(&a) == canonical_key(&b)
            || solutions_isomorphic(&[row(a)], &[row(b)]).unwrap()
        {
            collisions.push(kind);
        }
    }
    assert!(collisions.is_empty(), "{collisions:?}");
}

#[test]
fn filters_separate_string_identity_and_numeric_boundaries() {
    assert_eq!(
        filter_equality(&lit("string", "x"), &lit("string", "X")),
        Some(Equality::Value(false))
    );
    let other = lit("custom", "X");
    assert_eq!(filter_equality(&other, &other), Some(Equality::Value(true)));
    assert_eq!(name_matches_range(&lit("string", "nm9"), 9), Some(true));
    assert_eq!(
        float_greater_than(&lit("float", "2.5"), 2),
        Some(GreaterThan::Value(true))
    );
    let two = parse_numeric("2.0", &format!("{XSD}decimal")).unwrap();
    let n = parse_numeric("2", &format!("{XSD}integer")).unwrap();
    assert!(numeric_equal(&two, &n));
}

#[test]
fn mixed_timezones_are_indeterminate_at_both_limits() {
    let dt = |s| parse_datetime(s, &format!("{XSD}dateTime")).unwrap();
    let local = dt("1970-01-01T00:00:00");
    for (stamp, expected) in [
        ("1969-12-31T09:59:59.999Z", TemporalOrder::Less),
        ("1969-12-31T10:00:00Z", TemporalOrder::Indeterminate),
        ("1970-01-01T14:00:00Z", TemporalOrder::Indeterminate),
        ("1970-01-01T14:00:00.001Z", TemporalOrder::Greater),
    ] {
        assert_eq!(dt_compare(&dt(stamp), &local), expected, "{stamp}");
    }
}

#[test]
fn midnight_rollover_crosses_leap_days_and_eras() {
    let dt = |s: &str| parse_datetime(s, &format!("{XSD}dateTime")).unwrap();
    for (a, b) in [
        ("1900-02-28", "1900-03-01"),
        ("2000-02-29", "2000-03-01"),
        ("1999-12-31", "2000-01-01"),
        ("-0001-12-31", "0000-01-01"),
        ("0000-02-29", "0000-03-01"),
        ("-0400-02-29", "-0400-03-01"),
        ("2021-04-30", "2021-05-01"),
        ("2021-01-31", "2021-02-01"),
    ] {
        let late = dt(&format!("{a}T23:45:56.125-00:30"));
        let early = dt(&format!("{b}T00:15:56.125Z"));
        assert_eq!(dt_compare(&late, &early), TemporalOrder::Equal, "{a}");
    }
    assert!(parse_datetime("1900-02-29", &format!("{XSD}date")).is_none());
}

#[test]
fn duration_units_add_on_both_axes() {
    let d = |s| parse_duration(s, &format!("{XSD}duration")).unwrap();
    for (a, b) in [
        ("P1Y2M3DT4H5M6.75S", "P14MT273906.75S"),
        ("-P1Y2M3DT4H5M6.75S", "-P14MT273906.75S"),
        ("PT24H", "P1D"),
    ] {
        assert_eq!(
            sparq_difftest::duration_compare(&d(a), &d(b)),
            TemporalOrder::Equal
        );
    }
    assert_eq!(
        sparq_difftest::duration_compare(&d("-P1M1D"), &d("PT0S")),
        TemporalOrder::Less
    );
    assert_eq!(
        canonical_key(&lit("duration", "P1Y")),
        canonical_key(&lit("duration", "P12M"))
    );
    assert_ne!(
        canonical_key(&lit("duration", "P1Y")),
        canonical_key(&lit("duration", "P13M"))
    );
}

#[test]
fn canonical_instants_use_seconds_from_the_unix_epoch() {
    for (stamp, seconds) in [
        ("1969-12-31T23:59:59.5Z", "-0.5"),
        ("1970-01-01T00:00:00Z", "0"),
        ("1970-01-01T00:30:00-00:30", "3600"),
        ("2000-01-01T00:00:00Z", "946684800"),
        ("0001-01-01T00:00:00Z", "-62135596800"),
    ] {
        let key = canonical_key(&lit("dateTime", stamp));
        assert!(key.ends_with(&format!("Z{seconds}")), "{stamp}: {key}");
    }
}

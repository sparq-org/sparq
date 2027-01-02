//! The values of N3 built-ins, checked against what the numbers and the calendar say and
//! against the answers of the EYE reasoner to the same calls.

use sparq_reason::n3::{reason_n3_terms, Term};

const PREFIXES: &str = "@prefix : <http://ex/> .\n\
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
    @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
    @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
    @prefix time: <http://www.w3.org/2000/10/swap/time#> .\n";

/// What each call binds `?x` to, as `"text"^^datatype`; `-` where it binds nothing.
fn answers<S: AsRef<str>>(calls: &[S]) -> Vec<String> {
    let mut doc = String::from(PREFIXES);
    for (i, call) in calls.iter().enumerate() {
        doc.push_str(&format!("{{ {} ?x }} => {{ :c{i} :is ?x }} .\n", call.as_ref()));
    }
    let closure = reason_n3_terms(&doc, None).expect("the calls are read");
    (0..calls.len())
        .map(|i| {
            let me = Term::Iri(format!("http://ex/c{i}"));
            let mut found = closure.derived.iter().filter(|t| t[0] == me).map(|t| match &t[2] {
                Term::Lit(text, datatype, _) => {
                    format!("{text:?}^^{}", datatype.rsplit('#').next().unwrap_or_default())
                }
                other => format!("{other:?}"),
            });
            let first = found.next().unwrap_or_else(|| "-".into());
            assert_eq!(found.next(), None, "{} has one answer", calls[i].as_ref());
            first
        })
        .collect()
}

fn check(cases: &[(&str, &str)]) {
    let calls: Vec<&str> = cases.iter().map(|c| c.0).collect();
    for ((call, wanted), got) in cases.iter().zip(answers(&calls)) {
        assert_eq!(got, *wanted, "{call}");
    }
}

/// A repeatable stream of numbers.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }

    fn signed(&mut self, up_to: u64) -> i64 {
        self.below(2 * up_to + 1) as i64 - up_to as i64
    }
}

/// `math:integerQuotient` rounds down for every pair of signs, also between decimals and
/// between doubles.
#[test]
fn whole_number_division_rounds_down() {
    check(&[
        ("(7 2) math:integerQuotient", "\"3\"^^integer"),
        ("(-7 2) math:integerQuotient", "\"-4\"^^integer"),
        ("(7 -2) math:integerQuotient", "\"-4\"^^integer"),
        ("(-7 -2) math:integerQuotient", "\"3\"^^integer"),
        ("(-6 -2) math:integerQuotient", "\"3\"^^integer"),
        ("(6 -2) math:integerQuotient", "\"-3\"^^integer"),
        ("(0 -2) math:integerQuotient", "\"0\"^^integer"),
        ("(3.75 -2) math:integerQuotient", "\"-2\"^^integer"),
        ("(-0.5 -1.5) math:integerQuotient", "\"0\"^^integer"),
        ("(-7e0 -2) math:integerQuotient", "\"3.0e0\"^^double"),
        ("(7e0 -2) math:integerQuotient", "\"-4.0e0\"^^double"),
        ("(7 0) math:integerQuotient", "-"),
        // Past what a double holds exactly.
        ("(100000000000000000001 -2) math:integerQuotient", "\"-50000000000000000001\"^^integer"),
    ]);
}

/// The quotient and the remainder give the number back: `a = b * q + r`, where `r` lies
/// between 0 and `b`.
#[test]
fn quotient_and_remainder_belong_together() {
    let mut rng = Rng(7);
    let pairs: Vec<(i64, i64)> = (0..400)
        .map(|_| (rng.signed(60), rng.signed(9)))
        .filter(|(_, b)| *b != 0)
        .collect();
    let calls: Vec<String> = pairs
        .iter()
        .flat_map(|(a, b)| ["integerQuotient", "remainder"].map(|f| format!("({a} {b}) math:{f}")))
        .collect();
    let number = |text: &str| -> i64 {
        let digits = text.strip_prefix('"').and_then(|t| t.strip_suffix("\"^^integer"));
        digits.and_then(|d| d.parse().ok()).unwrap_or_else(|| panic!("{text} is no integer"))
    };
    for ((a, b), two) in pairs.iter().zip(answers(&calls).chunks(2)) {
        let (q, r) = (number(&two[0]), number(&two[1]));
        assert_eq!(b * q + r, *a, "{a} and {b}: {q}, {r}");
        assert!(if *b > 0 { (0..*b).contains(&r) } else { (b + 1..=0).contains(&r) }, "{a} and {b}: {r}");
    }
}

/// No integer or decimal is infinite: 0 has no negative power, and a power that is too large
/// gives no value instead of the text `inf`. A double can be infinite.
#[test]
fn a_power_without_a_finite_value_is_not_written_as_a_decimal() {
    check(&[
        ("(0 -2) math:exponentiation", "-"),
        ("(0.0 -1) math:exponentiation", "-"),
        ("(0 -2.5) math:exponentiation", "-"),
        ("(10 400) math:exponentiation", "-"),
        ("(0.1 -400) math:exponentiation", "-"),
        ("(0e0 -2) math:exponentiation", "\"INF\"^^double"),
        ("(1e1 400) math:exponentiation", "\"INF\"^^double"),
        ("(0 2) math:exponentiation", "\"0\"^^integer"),
        ("(2 -1) math:exponentiation", "\"0.5\"^^decimal"),
        ("1000 math:sinh", "\"INF\"^^double"),
        // An integer that is too large for exact arithmetic is no double.
        ("(0 -1000000000000000000000000000000000000000) math:exponentiation", "-"),
        ("(1000000000000000000000000000000000000000 0) math:quotient", "-"),
        ("(10.5 1000000000000000000000000000000000000000) math:exponentiation", "-"),
        ("(1000000000000000000000000000000000000000 0e0) math:quotient", "\"INF\"^^double"),
        ("(\"1\"^^xsd:double 0) math:quotient", "\"INF\"^^double"),
        ("(\"0\"^^xsd:float 0) math:quotient", "\"NaN\"^^double"),
    ]);
}

/// 0 has no negative power, so that asking for one leaves the run complete; a power that is
/// only too large to be held makes it incomplete, and a negation over it is refused.
#[test]
fn only_a_power_that_exists_makes_the_answer_incomplete() {
    let refused = |power: &str| {
        let doc = format!(
            "{PREFIXES}@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             {{ {power} math:exponentiation ?x }} => {{ :r :is ?x }} .\n\
             {{ ?S log:notIncludes {{ :r :is ?x }} }} => {{ :r :has :none }} .\n"
        );
        reason_n3_terms(&doc, None).is_err()
    };
    assert!(!refused("(0 -2)"));
    assert!(refused("(0.1 -400)"));
}

/// Only the XSD spellings of a double are numbers, also in a plain string.
#[test]
fn a_word_is_not_a_number() {
    for word in ["nan", "inf", "+inf", "-inf", "infinity", "Infinity", "NAN", "0x10", "1_000"] {
        let calls = [
            format!("(\"{word}\" 1) math:sum"),
            format!("\"{word}\"^^xsd:double math:negation"),
            format!("\"{word}\" math:absoluteValue"),
        ];
        assert_eq!(answers(&calls), ["-", "-", "-"], "{word}");
        for test in ["notEqualTo 1", "greaterThan 1", "notGreaterThan 1", "lessThan 1"] {
            let doc = format!("{PREFIXES}{{ \"{word}\" math:{test} }} => {{ :r :is :numeric }} .\n");
            let closure = reason_n3_terms(&doc, None).expect("the rule is read");
            assert_eq!(closure.derived, Vec::<[Term; 3]>::new(), "{word} math:{test}");
        }
    }
    check(&[
        ("(\"INF\" 1) math:sum", "\"INF\"^^double"),
        ("(\"-INF\" 1) math:sum", "\"-INF\"^^double"),
        ("(\"NaN\" 1) math:sum", "\"NaN\"^^double"),
        ("(\" 2.5 \" 1) math:sum", "\"3.5\"^^decimal"),
    ]);
}

/// Halves round up, and a double just below a half or past 2^52 is not moved by an addition
/// that rounds first.
#[test]
fn a_double_is_rounded_from_its_own_value() {
    check(&[
        ("0.49999999999999994e0 math:rounded", "\"0.0e0\"^^double"),
        ("0.5e0 math:rounded", "\"1.0e0\"^^double"),
        ("-0.5e0 math:rounded", "\"0.0e0\"^^double"),
        ("2.5e0 math:rounded", "\"3.0e0\"^^double"),
        ("-2.5e0 math:rounded", "\"-2.0e0\"^^double"),
        ("-2.6e0 math:rounded", "\"-3.0e0\"^^double"),
        ("4503599627370497e0 math:rounded", "\"4.503599627370497e15\"^^double"),
        ("\"-INF\"^^xsd:double math:rounded", "\"-INF\"^^double"),
        // The nearest double is 0.5.
        ("\"0.49999999999999999\"^^xsd:double math:rounded", "\"1.0e0\"^^double"),
    ]);
}

/// The datatype says that a literal is a double or a float, also when its text looks like a
/// decimal or an integer. A float has its own value, which a double can hold.
#[test]
fn the_datatype_makes_a_double() {
    check(&[
        ("(\"0.1\"^^xsd:double \"0.2\"^^xsd:double) math:sum", "\"3.0000000000000004e-1\"^^double"),
        ("(\"0.1\"^^xsd:double 0.2) math:sum", "\"3.0000000000000004e-1\"^^double"),
        ("(\"3\"^^xsd:double 1) math:sum", "\"4.0e0\"^^double"),
        ("(\"3\"^^xsd:double 1) math:max", "\"3.0e0\"^^double"),
        ("(\" 2 \"^^xsd:float 3) math:product", "\"6.0e0\"^^double"),
        ("\"0.1\"^^xsd:float math:absoluteValue", "\"1.0000000149011612e-1\"^^double"),
        // The nearest float is 0.5, the nearest double is not.
        ("\"0.49999999\"^^xsd:float math:rounded", "\"1.0e0\"^^double"),
        ("\"0.49999999\"^^xsd:double math:rounded", "\"0.0e0\"^^double"),
        // `math:remainder` is for integers.
        ("(\"7\"^^xsd:double 2) math:remainder", "-"),
        // A string has no such datatype, and a text keeps the digits that were written.
        ("(\"0.1\" \"0.2\") math:sum", "\"0.3\"^^decimal"),
        ("(\"0.1\"^^xsd:float \"/\" \"3.0\"^^xsd:double) string:concatenation", "\"0.1/3\"^^string"),
        // Past the range of exact arithmetic, a double loses nothing.
        ("\"1000000000000000000000000000000000000000\"^^xsd:double math:negation", "\"-1.0e39\"^^double"),
    ]);
    let backward = |object: &str| {
        let doc = format!("{PREFIXES}{{ ?x math:negation {object} }} => {{ :c :is ?x }} .\n");
        let derived = reason_n3_terms(&doc, None).expect("the call is read").derived;
        derived.iter().map(|t| format!("{:?}", t[2])).collect::<Vec<_>>()
    };
    for object in ["2.5e0", "\"2.5\"^^xsd:double", "\"INF\"^^xsd:double"] {
        let forward = answers(&[format!("{object} math:negation")]);
        let text = forward[0].split('"').nth(1).unwrap();
        let wanted = Term::Lit(text.into(), "http://www.w3.org/2001/XMLSchema#double".into(), None);
        assert_eq!(backward(object), [format!("{wanted:?}")], "{object}");
    }
}

/// A date may have a time zone. It is not part of the day, and `time:timeZone` reads it as
/// it does from a dateTime.
#[test]
fn the_parts_of_a_date_with_a_time_zone() {
    let mut calls = Vec::new();
    let mut wanted = Vec::new();
    for (zone, offset) in [("", "-"), ("Z", "-"), ("+14:00", "\"+14:00\"^^string"), ("-05:30", "\"-05:30\"^^string")] {
        for time in ["", "T23:07:09", "T23:07:09.25"] {
            let datatype = if time.is_empty() { "date" } else { "dateTime" };
            let clock = |n: &str| if time.is_empty() { "-".into() } else { format!("\"{n}\"^^integer") };
            for (part, value) in [
                ("year", "\"2024\"^^integer".to_string()),
                ("month", "\"8\"^^integer".into()),
                ("day", "\"31\"^^integer".into()),
                ("dayOfWeek", "\"6\"^^integer".into()),
                ("hour", clock("23")),
                ("minute", clock("7")),
                ("second", clock("9")),
                ("timeZone", offset.into()),
            ] {
                calls.push(format!("\"2024-08-31{time}{zone}\"^^xsd:{datatype} time:{part}"));
                wanted.push(value);
            }
        }
    }
    for ((call, wanted), got) in calls.iter().zip(wanted).zip(answers(&calls)) {
        assert_eq!(got, wanted, "{call}");
    }
    check(&[
        ("\"-0044-03-15Z\"^^xsd:date time:year", "\"-44\"^^integer"),
        ("\"-0044-03-15+01:00\"^^xsd:date time:day", "\"15\"^^integer"),
        // Neither letters nor an offset that no place has make a time zone.
        ("\"2024-08-31+ab:cd\" time:timeZone", "-"),
        ("\"2024-08-31-05:3x\" time:timeZone", "-"),
        ("\"2024-08-31+14:01\" time:timeZone", "-"),
        ("\"2024-08-31+20:00\" time:timeZone", "-"),
        ("\"2024-08-31+05:60\" time:timeZone", "-"),
        ("\"2024-08-31-13:59\" time:timeZone", "\"-13:59\"^^string"),
        ("\"2024-08-31T23:07:09+ab:cd\" time:second", "-"),
        ("\"2024-08\" time:month", "\"8\"^^integer"),
        ("\"2024-08\" time:day", "-"),
        ("\"2024-08-31+05:30\"^^xsd:date time:inSeconds", "\"1725042600\"^^integer"),
        ("\"2024-08-31T23:07:09-05:30\"^^xsd:dateTime time:inSeconds", "\"1725165429\"^^integer"),
        ("\"2024-08-31T23:07:09\"^^xsd:dateTime time:inSeconds", "\"1725145629\"^^integer"),
    ]);
}

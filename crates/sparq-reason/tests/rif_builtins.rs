//! The built-ins of RIF-DTB with the results that the standard and the XPath functions it
//! adopts give them. The cases are written for this repository.
#![cfg(feature = "rif-builtins")]

use sparq_reason::n3::{reason_n3_terms, reason_n3_terms_with_limits, Term};
use sparq_reason::rif_dtb::{Builtin, Datatype};
use sparq_reason::{ClosureLimits, MaterializedN3Graph, NegationCycles};
use std::collections::BTreeSet;

const PREFIXES: &str = "@prefix : <http://ex/> .\n\
    @prefix xs: <http://www.w3.org/2001/XMLSchema#> .\n\
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
    @prefix func: <http://www.w3.org/2007/rif-builtin-function#> .\n\
    @prefix pred: <http://www.w3.org/2007/rif-builtin-predicate#> .\n";

/// The results of the calls `( arguments ) name ?result`, `None` where there is none.
fn results(calls: &[&str]) -> Vec<Option<Term>> {
    let rules: String = calls
        .iter()
        .enumerate()
        .map(|(i, call)| format!("{{ {call} ?x }} => {{ :c{i} :is ?x }} .\n"))
        .collect();
    let closure = reason_n3_terms(&format!("{PREFIXES}{rules}"), None).expect("closure");
    (0..calls.len())
        .map(|i| {
            let subject = Term::Iri(format!("http://ex/c{i}"));
            closure.derived.iter().find(|t| t[0] == subject).map(|t| t[2].clone())
        })
        .collect()
}

/// Terms as N3 reads them.
fn terms(written: &[&str]) -> Vec<Term> {
    let facts: String = written.iter().enumerate().map(|(i, t)| format!(":t{i} :is {t} .\n")).collect();
    let closure = reason_n3_terms(&format!("{PREFIXES}{facts}"), None).expect("terms");
    (0..written.len())
        .map(|i| {
            let subject = Term::Iri(format!("http://ex/t{i}"));
            closure.facts.iter().find(|t| t[0] == subject).expect("fact")[2].clone()
        })
        .collect()
}

/// Check `(call, result)` pairs, with `-` for a call without a value.
fn check(cases: &[(&str, &str)]) {
    let got = results(&cases.iter().map(|c| c.0).collect::<Vec<_>>());
    let with: Vec<&str> = cases.iter().map(|c| if c.1 == "-" { "\"-\"" } else { c.1 }).collect();
    let mut wrong = Vec::new();
    for ((&(call, want), got), term) in cases.iter().zip(got).zip(terms(&with)) {
        let want_term = (want != "-").then_some(term);
        if got != want_term {
            wrong.push(format!("{call}\n  is {got:?}\n  not {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_name_is_found_again() {
    let mut iris = BTreeSet::new();
    for b in Builtin::all() {
        assert_eq!(Builtin::from_iri(&b.iri()), Some(b), "{b:?}");
        assert!(iris.insert(b.iri()), "{b:?} shares its name");
        assert_eq!(b.is_filter(), b.iri().starts_with("http://www.w3.org/2007/rif-builtin-predicate#"), "{b:?}");
        let (min, max) = b.inputs();
        assert!(b.takes(min) && !max.is_some_and(|m| b.takes(m + 1)), "{b:?}");
        assert_eq!(b.is_variadic(), max.is_none(), "{b:?}");
        assert!(min == 0 || !b.takes(min - 1), "{b:?}");
    }
    for d in Datatype::ALL {
        let pred = "http://www.w3.org/2007/rif-builtin-predicate#is-literal-";
        for iri in [d.iri(), format!("{pred}{}", d.name()), format!("{pred}not-{}", d.name())] {
            assert!(iris.contains(&iri), "{iri}");
        }
    }
    for unknown in [
        "http://www.w3.org/2007/rif-builtin-function#contains",
        "http://www.w3.org/2007/rif-builtin-predicate#numeric-add",
        "http://www.w3.org/2007/rif-builtin-predicate#is-literal-",
        "http://www.w3.org/2007/rif-builtin-predicate#is-literal-not-type",
        "http://www.w3.org/2001/XMLSchema#PlainLiteral",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#integer",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    ] {
        assert_eq!(Builtin::from_iri(unknown), None, "{unknown}");
    }
}

#[test]
fn numbers() {
    check(&[
        ("( 1 2 ) func:numeric-add", "3"),
        ("( 1 2.5 ) func:numeric-add", "3.5"),
        ("( 1.5 2.5 ) func:numeric-add", "4"),
        ("( 1 2.5e0 ) func:numeric-add", "\"3.5E0\"^^xs:double"),
        ("( \"1.5\"^^xs:float 1 ) func:numeric-add", "\"2.5E0\"^^xs:float"),
        ("( 1 \"2\" ) func:numeric-add", "-"),
        ("( 1 :a ) func:numeric-add", "-"),
        ("( 1 \"300\"^^xs:byte ) func:numeric-add", "-"),
        ("( 1 2 ) func:numeric-subtract", "-1"),
        ("( 0.1 0.2 ) func:numeric-multiply", "0.02"),
        ("( 6 3 ) func:numeric-divide", "2"),
        ("( 1 8 ) func:numeric-divide", "0.125"),
        ("( 1 0 ) func:numeric-divide", "-"),
        ("( 1.0e0 0 ) func:numeric-divide", "\"INF\"^^xs:double"),
        ("( 7 2 ) func:numeric-integer-divide", "3"),
        ("( -7 2 ) func:numeric-integer-divide", "-3"),
        ("( -7.5 0.5 ) func:numeric-integer-divide", "-15"),
        ("( 7 0 ) func:numeric-integer-divide", "-"),
        ("( 7.5e0 2 ) func:numeric-integer-divide", "3"),
        ("( 7.5e0 0 ) func:numeric-integer-divide", "-"),
        ("( 5 \"INF\"^^xs:double ) func:numeric-integer-divide", "0"),
        ("( 10 3 ) func:numeric-mod", "1"),
        ("( -7 2 ) func:numeric-mod", "-1"),
        ("( 7 -2 ) func:numeric-integer-mod", "1"),
        ("( 4.5 1.2 ) func:numeric-mod", "0.9"),
        ("( 123.0e0 6.0e0 ) func:numeric-mod", "\"3.0E0\"^^xs:double"),
        ("( 1 0 ) func:numeric-mod", "-"),
        ("( 1 1.0 ) pred:numeric-equal", "true"),
        ("( 1 1.0e0 ) pred:numeric-equal", "true"),
        ("( 1 2 ) pred:numeric-equal", "false"),
        ("( \"a\" \"a\" ) pred:numeric-equal", "-"),
        ("( \"1\" 1 ) pred:numeric-equal", "-"),
        ("( \"NaN\"^^xs:double \"NaN\"^^xs:double ) pred:numeric-equal", "false"),
        ("( \"NaN\"^^xs:double 1 ) pred:numeric-not-equal", "true"),
        ("( \"NaN\"^^xs:double 1 ) pred:numeric-less-than-or-equal", "false"),
        ("( 1 2 ) pred:numeric-less-than", "true"),
        ("( 2 2 ) pred:numeric-less-than", "false"),
        ("( 2 2 ) pred:numeric-less-than-or-equal", "true"),
        ("( 2 2 ) pred:numeric-not-greater-than", "true"),
        ("( 2 1 ) pred:numeric-greater-than", "true"),
        ("( 1 2 ) pred:numeric-greater-than", "false"),
        ("( 2 2 ) pred:numeric-greater-than-or-equal", "true"),
        ("( 1 2 ) pred:numeric-not-less-than", "false"),
        ("( 1 2 ) pred:numeric-not-equal", "true"),
        ("( 1 2 3 ) pred:numeric-equal", "-"),
    ]);
}

#[test]
fn booleans() {
    check(&[
        ("( true ) func:not", "false"),
        ("( \"0\"^^xs:boolean ) func:not", "true"),
        ("( \"true\" ) func:not", "-"),
        ("( true \"1\"^^xs:boolean ) pred:boolean-equal", "true"),
        ("( true false ) pred:boolean-equal", "false"),
        ("( false true ) pred:boolean-less-than", "true"),
        ("( true true ) pred:boolean-less-than", "false"),
        ("( true false ) pred:boolean-greater-than", "true"),
        ("( false true ) pred:boolean-greater-than", "false"),
    ]);
}

#[test]
fn identity_and_iris() {
    check(&[
        ("( 1 2 ) pred:literal-not-identical", "true"),
        ("( 1 1.0 ) pred:literal-not-identical", "false"),
        ("( \"01\"^^xs:byte 1 ) pred:literal-not-identical", "false"),
        // Different primitive datatypes share no value.
        ("( 1 1.0e0 ) pred:literal-not-identical", "true"),
        ("( \"1\" 1 ) pred:literal-not-identical", "true"),
        ("( \"0\"^^xs:double \"-0\"^^xs:double ) pred:literal-not-identical", "true"),
        ("( \"a\"@en \"a\"@EN ) pred:literal-not-identical", "false"),
        ("( \"a\"@en \"a\" ) pred:literal-not-identical", "true"),
        ("( \"a\"^^xs:token \"a\" ) pred:literal-not-identical", "false"),
        ("( \"P1Y\"^^xs:yearMonthDuration \"P12M\"^^xs:yearMonthDuration ) pred:literal-not-identical", "false"),
        ("( \"P0M\"^^xs:yearMonthDuration \"PT0S\"^^xs:dayTimeDuration ) pred:literal-not-identical", "false"),
        // One instant, two values.
        (
            "( \"2020-01-01T12:00:00Z\"^^xs:dateTime \"2020-01-01T13:00:00+01:00\"^^xs:dateTime ) pred:literal-not-identical",
            "true",
        ),
        ("( :a 1 ) pred:literal-not-identical", "false"),
        ("( :a :b ) pred:literal-not-identical", "false"),
        ("( \"x\"^^:unknown 1 ) pred:literal-not-identical", "-"),
        ("( \"P1Y\"^^:unknown \"P1Y\"^^xs:yearMonthDuration ) pred:literal-not-identical", "-"),
        ("( <http://ex/a> \"http://ex/a\" ) pred:iri-string", "true"),
        ("( <http://ex/a> \"http://ex/b\" ) pred:iri-string", "false"),
        ("( \"http://ex/a\" \"http://ex/a\" ) pred:iri-string", "-"),
        ("( <http://ex/a> 1 ) pred:iri-string", "-"),
    ]);
}

#[test]
fn strings() {
    check(&[
        ("( \"a\" \"b\" ) func:compare", "-1"),
        ("( \"b\" \"a\" ) func:compare", "1"),
        ("( \"a\" \"a\" ) func:compare", "0"),
        // By code point: the one outside the first plane comes last.
        ("( \"\\uFFFD\" \"\\U00010000\" ) func:compare", "-1"),
        ("( \"a\" \"b\" \"http://ex/collation\" ) func:compare", "-"),
        ("( \"a\" 1 true 1.50 ) func:concat", "\"a1true1.5\""),
        ("( \"a\" ) func:concat", "-"),
        ("( \"a\"@en \"b\" ) func:concat", "-"),
        ("( \"a\" \"b\" \"c\" \", \" ) func:string-join", "\"a, b, c\""),
        ("( \"a\" \", \" ) func:string-join", "\"a\""),
        ("( \"a\" 1 \", \" ) func:string-join", "-"),
        ("( \"motor car\" 6 ) func:substring", "\" car\""),
        ("( \"metadata\" 4 3 ) func:substring", "\"ada\""),
        ("( \"12345\" 1.5 2.6 ) func:substring", "\"234\""),
        ("( \"12345\" 0 3 ) func:substring", "\"12\""),
        ("( \"12345\" 5 -3 ) func:substring", "\"\""),
        ("( \"12345\" -3 5 ) func:substring", "\"1\""),
        ("( \"12345\" \"NaN\"^^xs:double 3 ) func:substring", "\"\""),
        ("( \"12345\" -42 \"INF\"^^xs:double ) func:substring", "\"12345\""),
        ("( \"12345\" \"-INF\"^^xs:double \"INF\"^^xs:double ) func:substring", "\"\""),
        ("( \"\u{e4}\u{f6}\u{fc}\" 2 1 ) func:substring", "\"\u{f6}\""),
        ("( \"\u{e4}\u{10000}c\" ) func:string-length", "3"),
        ("( \"stra\u{df}e\" ) func:upper-case", "\"STRASSE\""),
        ("( \"ABc!D\" ) func:lower-case", "\"abc!d\""),
        ("( \"a b/\u{e9}~\" ) func:encode-for-uri", "\"a%20b%2F%C3%A9~\""),
        ("( \"http://ex/a b?\u{e9}%20#{x}\" ) func:iri-to-uri", "\"http://ex/a%20b?%C3%A9%20#%7Bx%7D\""),
        ("( \"http://ex/a b?\u{e9}{x}\" ) func:escape-html-uri", "\"http://ex/a b?%C3%A9{x}\""),
        ("( \"tattoo\" \"attoo\" ) func:substring-before", "\"t\""),
        ("( \"tattoo\" \"tatto\" ) func:substring-after", "\"o\""),
        ("( \"tattoo\" \"x\" ) func:substring-before", "\"\""),
        ("( \"tattoo\" \"x\" ) func:substring-after", "\"\""),
        ("( \"tattoo\" \"\" ) func:substring-before", "\"\""),
        ("( \"tattoo\" \"\" ) func:substring-after", "\"tattoo\""),
        ("( \"tattoo\" \"t\" ) pred:contains", "true"),
        ("( \"tattoo\" \"ttt\" ) pred:contains", "false"),
        ("( \"tattoo\" \"\" ) pred:contains", "true"),
        ("( \"tattoo\" \"t\" \"http://ex/collation\" ) pred:contains", "-"),
        ("( \"tattoo\" \"tat\" ) pred:starts-with", "true"),
        ("( \"tattoo\" \"att\" ) pred:starts-with", "false"),
        ("( \"tattoo\" \"too\" ) pred:ends-with", "true"),
        ("( \"tattoo\" \"tat\" ) pred:ends-with", "false"),
        ("( 12 \"1\" ) pred:contains", "-"),
    ]);
}

#[test]
fn regular_expressions() {
    check(&[
        ("( \"abracadabra\" \"bra\" ) pred:matches", "true"),
        ("( \"abracadabra\" \"^a.*a$\" ) pred:matches", "true"),
        ("( \"abracadabra\" \"^bra\" ) pred:matches", "false"),
        ("( \"ABRA\" \"bra\" ) pred:matches", "false"),
        ("( \"ABRA\" \"bra\" \"i\" ) pred:matches", "true"),
        ("( \"a\\nb\" \"a.b\" ) pred:matches", "false"),
        ("( \"a\\nb\" \"a.b\" \"s\" ) pred:matches", "true"),
        ("( \"a\\nb\" \"^b$\" ) pred:matches", "false"),
        ("( \"a\\nb\" \"^b$\" \"m\" ) pred:matches", "true"),
        ("( \"ab\" \"^*a^?b$+\" ) pred:matches", "true"),
        ("( \"ab\" \"a^{1,2}b\" ) pred:matches", "false"),
        ("( \"a\\n\" \"^b\" \"m\" ) pred:matches", "-"),
        ("( \"helloworld\" \"hello world\" \"x\" ) pred:matches", "true"),
        ("( \"a\" \"a\" \"q\" ) pred:matches", "-"),
        ("( \"xyz\" \"[a-z-[aeiou]]{3}\" ) pred:matches", "true"),
        ("( \"xaz\" \"^[a-z-[aeiou]]{3}$\" ) pred:matches", "false"),
        ("( \"a-b\" \"^[a-]+b$\" ) pred:matches", "true"),
        ("( \"a_b:c\" \"^\\\\i\\\\c*$\" ) pred:matches", "true"),
        ("( \"1a\" \"^\\\\i\" ) pred:matches", "false"),
        ("( \"a_b\" \"^\\\\w+$\" ) pred:matches", "false"),
        ("( \"a\u{e9}7\" \"^\\\\w+$\" ) pred:matches", "true"),
        ("( \"\u{a0}\" \"\\\\s\" ) pred:matches", "false"),
        ("( \"AB\" \"^\\\\p{Lu}{2}$\" ) pred:matches", "true"),
        ("( \"ab\" \"\\\\p{Lu}\" \"i\" ) pred:matches", "false"),
        ("( \"ab\" \"[^A]\" \"i\" ) pred:matches", "-"),
        ("( \"a\" \"\\\\p{IsBasicLatin}\" ) pred:matches", "-"),
        ("( \"aa\" \"(a)\\\\1\" ) pred:matches", "-"),
        // Syntax of other dialects.
        ("( \"a\" \"(?i)A\" ) pred:matches", "-"),
        ("( \"a\" \"\\\\ba\" ) pred:matches", "-"),
        ("( \"a\" \"a**\" ) pred:matches", "-"),
        ("( \"a\" \"[\" ) pred:matches", "-"),
        ("( \"a\" \"[[:alpha:]]\" ) pred:matches", "-"),
        ("( \"a&&b\" \"^[a&&b]+$\" ) pred:matches", "true"),
        ("( \"abracadabra\" \"bra\" \"*\" ) func:replace", "\"a*cada*\""),
        ("( \"abracadabra\" \"a.*a\" \"*\" ) func:replace", "\"*\""),
        ("( \"abracadabra\" \"a.*?a\" \"*\" ) func:replace", "\"*c*bra\""),
        ("( \"abracadabra\" \"a(.)\" \"a$1$1\" ) func:replace", "\"abbraccaddabbra\""),
        ("( \"darted\" \"^(.*?)d(.*)$\" \"$1c$2\" ) func:replace", "\"carted\""),
        ("( \"abcd\" \"(ab)|(a)\" \"[1=$1][2=$2]\" ) func:replace", "\"[1=ab][2=]cd\""),
        ("( \"abc\" \"(b)\" \"$12\" ) func:replace", "\"ab2c\""),
        ("( \"abc\" \"(b)\" \"$10\" ) func:replace", "\"ab0c\""),
        ("( \"abc\" \"b\" \"\\\\$\\\\\\\\\" ) func:replace", "\"a$\\\\c\""),
        ("( \"abc\" \"b\" \"$x\" ) func:replace", "-"),
        ("( \"abc\" \"b\" \"\\\\x\" ) func:replace", "-"),
        ("( \"abc\" \"b*\" \"x\" ) func:replace", "-"),
        ("( \"aBc\" \"b\" \"x\" \"i\" ) func:replace", "\"axc\""),
    ]);
}

#[test]
fn casts() {
    check(&[
        ("( \" 42 \" ) xs:integer", "42"),
        ("( \"4.2\" ) xs:integer", "-"),
        ("( 4.9 ) xs:integer", "4"),
        ("( -4.9 ) xs:integer", "-4"),
        ("( 4.9e0 ) xs:integer", "4"),
        ("( \"NaN\"^^xs:double ) xs:integer", "-"),
        ("( true ) xs:integer", "1"),
        ("( 300 ) xs:byte", "-"),
        ("( 100 ) xs:byte", "100"),
        ("( -1 ) xs:nonNegativeInteger", "-"),
        ("( 0 ) xs:positiveInteger", "-"),
        ("( \"1.50\" ) xs:decimal", "1.5"),
        ("( \"1.5e0\" ) xs:decimal", "-"),
        ("( 0.5e0 ) xs:decimal", "0.5"),
        // The double nearest to 4.9 has more digits than a number holds here.
        ("( 4.9e0 ) xs:decimal", "-"),
        ("( \"1.0000000000000000000000000000000000000000000000000000000000000000000\" ) xs:decimal", "1"),
        ("( \".5\" ) xs:decimal", "0.5"),
        ("( \"5.\" ) xs:decimal", "5"),
        ("( \".\" ) xs:decimal", "-"),
        ("( \"100\" ) xs:decimal", "100"),
        ("( \"1e3\" ) xs:double", "\"1.0E3\"^^xs:double"),
        ("( 1 ) xs:double", "\"1.0E0\"^^xs:double"),
        ("( \"0.1\" ) xs:float", "\"1.0E-1\"^^xs:float"),
        ("( \"1\" ) xs:boolean", "true"),
        ("( \"yes\" ) xs:boolean", "-"),
        ("( 0 ) xs:boolean", "false"),
        ("( \"NaN\"^^xs:double ) xs:boolean", "false"),
        ("( 1.50 ) xs:string", "\"1.5\""),
        ("( 2.0 ) xs:string", "\"2\""),
        ("( 1.5e0 ) xs:string", "\"1.5\""),
        ("( 1.0e6 ) xs:string", "\"1.0E6\""),
        ("( 1.5e-7 ) xs:string", "\"1.5E-7\""),
        ("( \"0a\"^^xs:hexBinary ) xs:string", "\"0A\""),
        ("( \"P0Y2M\"^^xs:yearMonthDuration ) xs:string", "\"P2M\""),
        // XPath writes the empty duration as `P0M` or as `PT0S`.
        ("( \"P0M\"^^xs:yearMonthDuration ) xs:string", "-"),
        ("( \"http://ex/\"^^xs:anyURI ) xs:string", "\"http://ex/\""),
        ("( \"a\"@en ) xs:string", "-"),
        ("( :a ) xs:string", "-"),
        ("( \"a\\tb\" ) xs:normalizedString", "\"a b\""),
        ("( \" a  b \" ) xs:token", "\"a b\""),
        ("( \"en-GB\" ) xs:language", "\"en-GB\""),
        ("( \"en_GB\" ) xs:language", "-"),
        ("( \"en-x1\" ) xs:language", "\"en-x1\""),
        ("( \"e1-x\" ) xs:language", "-"),
        ("( \"a:b\" ) xs:Name", "\"a:b\""),
        ("( \"a:b\" ) xs:NCName", "-"),
        ("( \"1a\" ) xs:NMTOKEN", "\"1a\""),
        ("( \"1a\" ) xs:Name", "-"),
        ("( \"0a1B\" ) xs:hexBinary", "\"0A1B\"^^xs:hexBinary"),
        ("( \"AQI=\"^^xs:base64Binary ) xs:hexBinary", "\"0102\"^^xs:hexBinary"),
        ("( \"0102\"^^xs:hexBinary ) xs:base64Binary", "\"AQI=\"^^xs:base64Binary"),
        ("( \"A Q I =\" ) xs:base64Binary", "\"AQI=\"^^xs:base64Binary"),
        ("( \"AQJ=\" ) xs:base64Binary", "-"),
        ("( \"2020-02-30\" ) xs:date", "-"),
        ("( \"2020-02-29+01:00\" ) xs:date", "\"2020-02-29+01:00\"^^xs:date"),
        ("( \"2020-02-29T24:00:00\" ) xs:dateTime", "\"2020-03-01T00:00:00\"^^xs:dateTime"),
        ("( \"2020-02-29T01:02:03.40Z\"^^xs:dateTime ) xs:date", "\"2020-02-29Z\"^^xs:date"),
        ("( \"2020-02-29T01:02:03.40Z\"^^xs:dateTime ) xs:time", "\"01:02:03.4Z\"^^xs:time"),
        ("( \"2020-02-29\"^^xs:date ) xs:dateTime", "\"2020-02-29T00:00:00\"^^xs:dateTime"),
        ("( \"2020-02-29\"^^xs:date ) xs:dateTimeStamp", "-"),
        ("( \"2020-02-29T00:00:00\" ) xs:dateTimeStamp", "-"),
        ("( \"2020-02-29\"^^xs:date ) xs:time", "-"),
        ("( \"P14M\" ) xs:yearMonthDuration", "\"P1Y2M\"^^xs:yearMonthDuration"),
        ("( \"P1D\" ) xs:yearMonthDuration", "-"),
        ("( \"PT36H\" ) xs:dayTimeDuration", "\"P1DT12H\"^^xs:dayTimeDuration"),
        ("( \"P1Y\"^^xs:yearMonthDuration ) xs:dayTimeDuration", "\"PT0S\"^^xs:dayTimeDuration"),
        ("( 1 ) xs:date", "-"),
        ("( \"text\" ) rdf:PlainLiteral", "\"text\""),
        ("( 1 ) rdf:PlainLiteral", "\"1\""),
        ("( \"<a>b</a>\" ) rdf:XMLLiteral", "\"<a>b</a>\"^^rdf:XMLLiteral"),
        ("( \"<a/>\" ) rdf:XMLLiteral", "-"),
        ("( \"<a>b</a>\"^^rdf:XMLLiteral ) xs:string", "\"<a>b</a>\""),
        ("( \"http://ex/a\" ) xs:anyURI", "\"http://ex/a\"^^xs:anyURI"),
        ("( 1 2 ) xs:integer", "-"),
    ]);
}

/// Terms of the RIF-DTB datatypes with another way to write the same value, or without one.
const SAME: &[(&str, &str)] = &[
    (r#""1"^^xs:float"#, r#""1.0"^^xs:float"#),
    (r#""1"^^xs:double"#, r#""0.1E1"^^xs:double"#),
    (r#""a"@en"#, r#""a"@EN"#),
    (r#""a"@en"#, r#""a@en"^^rdf:PlainLiteral"#),
    (r#""a"@en"#, r#""a@EN"^^rdf:PlainLiteral"#),
    (r#""0a"^^xs:hexBinary"#, r#""0A"^^xs:hexBinary"#),
    (r#""AQI="^^xs:base64Binary"#, r#""A Q I ="^^xs:base64Binary"#),
    (r#""2020-01-31T24:00:00"^^xs:dateTime"#, r#""2020-02-01T00:00:00.0"^^xs:dateTime"#),
    (r#""2020-01-31Z"^^xs:date"#, r#""2020-01-31+00:00"^^xs:date"#),
    (r#""01:02:03"^^xs:time"#, r#""01:02:03.00"^^xs:time"#),
    (r#""P1D"^^xs:dayTimeDuration"#, r#""PT24H"^^xs:duration"#),
    (r#""P1YT24H"^^xs:duration"#, r#""P12M1D"^^xs:duration"#),
    ("( 1 ( 2 ) )", "( 1.0 ( \"02\"^^xs:byte ) )"),
];

#[test]
fn identity_is_equality_of_values() {
    // Terms of which no two are one value.
    let different = [
        "0", "1", "0.5", r#""0"^^xs:float"#, r#""-0"^^xs:float"#, r#""1"^^xs:float"#, r#""NaN"^^xs:float"#,
        r#""0"^^xs:double"#, r#""-0"^^xs:double"#, r#""1"^^xs:double"#, r#""NaN"^^xs:double"#, "true", "false",
        r#""a""#, r#""b""#, r#""a"@en"#, r#""b"@en"#, r#""a"@de"#, r#""a"^^xs:anyURI"#, r#""b"^^xs:anyURI"#,
        r#""0A"^^xs:hexBinary"#, r#""0B"^^xs:hexBinary"#, r#""Cg=="^^xs:base64Binary"#, r#""Cw=="^^xs:base64Binary"#,
        r#""2020-01-01T00:00:00"^^xs:dateTime"#, r#""2020-01-01T00:00:00Z"^^xs:dateTime"#,
        r#""2020-01-01T01:00:00+01:00"^^xs:dateTime"#, r#""2020-01-01T00:00:01"^^xs:dateTime"#,
        r#""2020-01-01"^^xs:date"#, r#""2020-01-01Z"^^xs:date"#, r#""00:00:00"^^xs:time"#, r#""00:00:00Z"^^xs:time"#,
        r#""P1Y"^^xs:yearMonthDuration"#, r#""PT1S"^^xs:dayTimeDuration"#, r#""PT2S"^^xs:dayTimeDuration"#,
        r#""P1YT1S"^^xs:duration"#, r#""P1YT2S"^^xs:duration"#, r#""a"^^rdf:XMLLiteral"#, r#""b"^^rdf:XMLLiteral"#,
    ];
    let mut calls = Vec::new();
    for (i, a) in different.iter().enumerate() {
        for (j, b) in different.iter().enumerate() {
            calls.push((format!("( {a} {b} ) pred:literal-not-identical"), if i == j { "false" } else { "true" }));
        }
    }
    for (a, b) in &SAME[..SAME.len() - 1] {
        calls.push((format!("( {a} {b} ) pred:literal-not-identical"), "false"));
    }
    let cases: Vec<(&str, &str)> = calls.iter().map(|(c, r)| (c.as_str(), *r)).collect();
    check(&cases);
}

/// A result that is written down already is compared as a value.
#[test]
fn a_known_result_is_compared_by_value() {
    let get = |a: &str, b: &str| {
        let got = conclusions("", &format!("( ( {a} ) 0 ) func:get {b}"), "true");
        !got.is_empty()
    };
    for (a, b) in SAME {
        assert!(get(a, b) && get(b, a), "{a} {b}");
    }
    for (a, b) in [("1", "2"), ("( 1 2 )", "( 1 )"), ("( 1 2 )", "( 1 3 )"), ("( 1 )", "1"), (":a", ":b"), (":a", "1")] {
        assert!(!get(a, b) && !get(b, a), "{a} {b}");
    }
}

#[test]
fn a_datatype_test_for_each_kind_of_value() {
    // One value of each primitive datatype and the datatypes that have it.
    let values = [
        ("7", "integer decimal nonNegativeInteger positiveInteger long int short byte unsignedLong unsignedInt unsignedShort unsignedByte"),
        (r#""1"^^xs:float"#, "float"),
        (r#""1"^^xs:double"#, "double"),
        ("true", "boolean"),
        (r#""a:b""#, "string normalizedString token Name NMTOKEN PlainLiteral"),
        (r#""ab""#, "string normalizedString token language Name NCName NMTOKEN PlainLiteral"),
        (r#""a b""#, "string normalizedString token PlainLiteral"),
        (r#"" a""#, "string normalizedString PlainLiteral"),
        (r#""a\tb""#, "string PlainLiteral"),
        (r#""""#, "string normalizedString token PlainLiteral"),
        (r#""a!""#, "string normalizedString token PlainLiteral"),
        (r#""a"@en"#, "PlainLiteral"),
        (r#""a"^^xs:anyURI"#, "anyURI"),
        (r#""0A"^^xs:hexBinary"#, "hexBinary"),
        (r#""Cg=="^^xs:base64Binary"#, "base64Binary"),
        (r#""2020-01-01T00:00:00Z"^^xs:dateTime"#, "dateTime dateTimeStamp"),
        (r#""2020-01-01T00:00:00Z"^^xs:dateTimeStamp"#, "dateTime dateTimeStamp"),
        (r#""2020-01-01"^^xs:date"#, "date"),
        (r#""00:00:00"^^xs:time"#, "time"),
        (r#""P1Y"^^xs:yearMonthDuration"#, "yearMonthDuration"),
        (r#""P1D"^^xs:dayTimeDuration"#, "dayTimeDuration"),
        (r#""P1Y1D"^^xs:duration"#, ""),
        (r#""a"^^rdf:XMLLiteral"#, "XMLLiteral"),
    ];
    let mut cases = Vec::new();
    for (value, of) in values {
        let of: Vec<&str> = of.split_whitespace().collect();
        for &d in Datatype::ALL {
            let name = d.iri();
            let name = name.rsplit('#').next().unwrap();
            let is = of.contains(&name);
            cases.push((format!("( {value} ) pred:is-literal-{name}"), is));
            cases.push((format!("( {value} ) pred:is-literal-not-{name}"), !is));
        }
    }
    let cases: Vec<_> = cases.iter().map(|(c, is)| (c.as_str(), if *is { "true" } else { "false" })).collect();
    check(&cases);
}

/// The casts that depend on both datatypes, with a value of each source.
#[test]
fn casts_between_the_primitive_datatypes() {
    let numbers = [
        // Value, then its casts to integer, decimal, float, double and boolean.
        ("0", ["0", "0", "0.0E0", "0.0E0", "false"]),
        ("2.5", ["2", "2.5", "2.5E0", "2.5E0", "true"]),
        (r#""2.5"^^xs:float"#, ["2", "2.5", "2.5E0", "2.5E0", "true"]),
        (r#""-2.5"^^xs:double"#, ["-2", "-2.5", "-2.5E0", "-2.5E0", "true"]),
        (r#""0"^^xs:float"#, ["0", "0", "0.0E0", "0.0E0", "false"]),
        (r#""0"^^xs:double"#, ["0", "0", "0.0E0", "0.0E0", "false"]),
        (r#""NaN"^^xs:float"#, ["-", "-", "NaN", "NaN", "false"]),
        (r#""NaN"^^xs:double"#, ["-", "-", "NaN", "NaN", "false"]),
        (r#""-INF"^^xs:float"#, ["-", "-", "-INF", "-INF", "true"]),
        (r#""INF"^^xs:double"#, ["-", "-", "INF", "INF", "true"]),
        ("true", ["1", "1", "1.0E0", "1.0E0", "true"]),
        ("false", ["0", "0", "0.0E0", "0.0E0", "false"]),
    ];
    let mut cases = Vec::new();
    for (value, to) in numbers {
        for (name, want) in ["integer", "decimal", "float", "double", "boolean"].iter().zip(to) {
            let want = match *name {
                "float" | "double" => format!("\"{want}\"^^xs:{name}"),
                _ => want.to_string(),
            };
            cases.push((format!("( {value} ) xs:{name}"), want));
        }
    }
    for (call, want) in [
        // A double is rounded to the nearest float.
        (r#"( "0.1"^^xs:double ) xs:float"#, r#""1.0E-1"^^xs:float"#),
        (r#"( "0.1"^^xs:float ) xs:double"#, r#""1.0000000149011612E-1"^^xs:double"#),
        (r#"( "1e300"^^xs:double ) xs:float"#, r#""INF"^^xs:float"#),
        (r#"( "300"^^xs:float ) xs:byte"#, "-"),
        (r#"( "1.0E6"^^xs:float ) xs:string"#, r#""1.0E6""#),
        (r#"( "999999"^^xs:float ) xs:string"#, r#""999999""#),
        (r#"( "INF"^^xs:float ) xs:string"#, r#""INF""#),
        (r#"( "-0"^^xs:double ) xs:string"#, r#""-0""#),
        (r#"( "0.000001"^^xs:double ) xs:string"#, r#""0.000001""#),
        (r#"( "0.0000009"^^xs:double ) xs:string"#, r#""9.0E-7""#),
        (r#"( "2020-02-29T10:00:00Z"^^xs:dateTime ) xs:dateTimeStamp"#, r#""2020-02-29T10:00:00Z"^^xs:dateTime"#),
        (r#"( "2020-02-29Z"^^xs:date ) xs:dateTimeStamp"#, r#""2020-02-29T00:00:00Z"^^xs:dateTime"#),
        (r#"( "2020-02-29T10:00:00Z" ) xs:dateTimeStamp"#, r#""2020-02-29T10:00:00Z"^^xs:dateTime"#),
        (r#"( "10:00:00"^^xs:time ) xs:date"#, "-"),
        (r#"( "10:00:00"^^xs:time ) xs:dateTime"#, "-"),
        (r#"( "2020-02-29"^^xs:date ) xs:date"#, r#""2020-02-29"^^xs:date"#),
        (r#"( "09:00:09.5"^^xs:time ) xs:string"#, r#""09:00:09.5""#),
        (r#"( "09:00:10"^^xs:time ) xs:string"#, r#""09:00:10""#),
        (r#"( "P1D"^^xs:dayTimeDuration ) xs:yearMonthDuration"#, r#""PT0S"^^xs:dayTimeDuration"#),
        (r#"( "P1Y1D"^^xs:duration ) xs:yearMonthDuration"#, r#""P1Y"^^xs:yearMonthDuration"#),
        (r#"( "P1Y1D"^^xs:duration ) xs:dayTimeDuration"#, r#""P1D"^^xs:dayTimeDuration"#),
        (r#"( "a\tb\nc\rd  e" ) xs:normalizedString"#, r#""a b c d  e""#),
        // Only a string becomes an XML literal, and an XML literal only a string.
        (r#"( 1 ) rdf:XMLLiteral"#, "-"),
        (r#"( "a"^^rdf:XMLLiteral ) xs:token"#, "-"),
        (r#"( "a"^^rdf:XMLLiteral ) rdf:PlainLiteral"#, "-"),
        (r#"( "a"^^rdf:XMLLiteral ) xs:anyURI"#, "-"),
        (r#"( "a"^^xs:anyURI ) xs:NCName"#, r#""a""#),
        (r#"( "a b"^^xs:anyURI ) xs:NCName"#, "-"),
        (r#"( "A" ) xs:base64Binary"#, "-"),
        (r#"( "AAAAA" ) xs:base64Binary"#, "-"),
        (r#"( "A===" ) xs:base64Binary"#, "-"),
        (r#"( "====" ) xs:base64Binary"#, "-"),
        (r#"( "AA=" ) xs:base64Binary"#, "-"),
        (r#"( "AA==" ) xs:base64Binary"#, r#""AA=="^^xs:base64Binary"#),
        (r#"( "AAAA" ) xs:base64Binary"#, r#""AAAA"^^xs:base64Binary"#),
        (r#"( "AAAAAA==" ) xs:base64Binary"#, r#""AAAAAA=="^^xs:base64Binary"#),
        (r#"( "+/+/" ) xs:base64Binary"#, r#""+/+/"^^xs:base64Binary"#),
        (r#"( "-_-_" ) xs:base64Binary"#, "-"),
        (r#"( "+_+/" ) xs:base64Binary"#, "-"),
        // A list of nothing takes nothing away, whatever the item is.
        (r#"( ( "P999999999999999999999999999999999999999999Y"^^xs:duration ) () ) func:intersect"#, "()"),
        (r#"( () "P999999999999999999999999999999999999999999Y"^^xs:duration ) pred:list-contains"#, "false"),
    ] {
        cases.push((call.to_string(), want.to_string()));
    }
    let cases: Vec<(&str, &str)> = cases.iter().map(|(c, r)| (c.as_str(), r.as_str())).collect();
    check(&cases);
}

/// XML content that is already in the canonical form, that is not, and that sparq leaves open.
#[test]
fn xml_literals_are_canonical() {
    let cast = |s: &&str| format!("( {} ) rdf:XMLLiteral", quoted(s));
    let good = [
        "", "a", "a \" b", "a\tb\nc", "&amp;&lt;&gt;&#xD;", "a&amp;b", "<a></a>", "<a><b>c</b>d</a>",
        "<a></a><b></b>", "<a b=\"c\"></a>", "<a b=\"&amp;&lt;&quot;&#x9;&#xA;&#xD;\"></a>", "<a b=\"c > d\"></a>",
    ];
    let bad = [
        "a > b", "a &gt b", "&", "&#x9;", "&quot;", "a\rb", "\u{1}", "\u{FFFE}", "\u{FFFF}", "<a>", "</a>", "<a></b>", "<a><b></a></b>",
        "<a/>", "<1></1>", "< a></ a>", "<a b=\"\t\"></a>", "<a b=\"\n\"></a>", "<a b=\"<\"></a>", "<a b=\"&gt;\"></a>",
        "<a 1=\"c\"></a>", "<![CDATA[a]]>", "a > b & c", "<a>&nbsp;</a>",
    ];
    // Namespaces, several attributes, comments and instructions.
    let open = [
        "<a:b></a:b>", "<a xmlns=\"c\"></a>", "<a x:b=\"c\"></a>", "<a b=\"c\" d=\"e\"></a>", "<!-- a -->", "<?a b?>",
        "<a b='c'></a>", "<a b=\"c></a>",
    ];
    let calls: Vec<String> = good.iter().chain(&bad).chain(&open).map(cast).collect();
    let got = results(&calls.iter().map(String::as_str).collect::<Vec<_>>());
    for (i, text) in good.iter().chain(&bad).chain(&open).enumerate() {
        let want = (i < good.len())
            .then(|| Term::Lit(text.to_string(), Datatype::XmlLiteral.iri(), None));
        assert_eq!(got[i], want, "{text:?}");
    }
}

#[test]
fn guards() {
    check(&[
        ("( 1 ) pred:is-literal-integer", "true"),
        ("( 1.0 ) pred:is-literal-integer", "true"),
        ("( 1.5 ) pred:is-literal-integer", "false"),
        ("( 1.5 ) pred:is-literal-not-integer", "true"),
        ("( 1 ) pred:is-literal-decimal", "true"),
        ("( 1 ) pred:is-literal-byte", "true"),
        ("( 200 ) pred:is-literal-byte", "false"),
        ("( 200 ) pred:is-literal-unsignedByte", "true"),
        ("( 1.0e0 ) pred:is-literal-double", "true"),
        ("( 1.0e0 ) pred:is-literal-float", "false"),
        ("( 1 ) pred:is-literal-double", "false"),
        ("( \"a b\" ) pred:is-literal-token", "true"),
        ("( \"a  b\" ) pred:is-literal-token", "false"),
        ("( \"a\\tb\" ) pred:is-literal-normalizedString", "false"),
        ("( \"a\"^^xs:token ) pred:is-literal-string", "true"),
        ("( \"a\"@en ) pred:is-literal-string", "false"),
        ("( \"a\"@en ) pred:is-literal-PlainLiteral", "true"),
        ("( \"a\" ) pred:is-literal-PlainLiteral", "true"),
        ("( \"a@\"^^rdf:PlainLiteral ) pred:is-literal-string", "true"),
        ("( \"a@en\"^^rdf:PlainLiteral ) pred:is-literal-not-string", "true"),
        ("( 1 ) pred:is-literal-PlainLiteral", "false"),
        ("( \"2020-01-01T00:00:00Z\"^^xs:dateTime ) pred:is-literal-dateTimeStamp", "true"),
        ("( \"2020-01-01T00:00:00\"^^xs:dateTime ) pred:is-literal-dateTimeStamp", "false"),
        ("( \"2020-01-01T00:00:00\"^^xs:dateTime ) pred:is-literal-dateTime", "true"),
        ("( \"PT0S\"^^xs:dayTimeDuration ) pred:is-literal-yearMonthDuration", "true"),
        ("( \"PT1S\"^^xs:dayTimeDuration ) pred:is-literal-yearMonthDuration", "false"),
        ("( \"<a></a>\"^^rdf:XMLLiteral ) pred:is-literal-XMLLiteral", "true"),
        ("( :a ) pred:is-literal-string", "false"),
        ("( :a ) pred:is-literal-not-string", "false"),
        ("( ( 1 ) ) pred:is-literal-not-string", "false"),
        ("( \"x\"^^:unknown ) pred:is-literal-string", "-"),
        ("( \"x\"^^xs:integer ) pred:is-literal-integer", "-"),
        ("( \"x\"^^xs:integer ) pred:is-literal-not-integer", "-"),
    ]);
}

#[test]
fn dates_and_times() {
    check(&[
        ("( \"1999-05-31T13:20:05.50-05:00\"^^xs:dateTime ) func:year-from-dateTime", "1999"),
        ("( \"1999-05-31T13:20:05.50-05:00\"^^xs:dateTime ) func:month-from-dateTime", "5"),
        ("( \"1999-05-31T13:20:05.50-05:00\"^^xs:dateTime ) func:day-from-dateTime", "31"),
        ("( \"1999-05-31T13:20:05.50-05:00\"^^xs:dateTime ) func:hours-from-dateTime", "13"),
        ("( \"1999-05-31T13:20:05.50-05:00\"^^xs:dateTime ) func:minutes-from-dateTime", "20"),
        ("( \"1999-05-31T13:20:05.50-05:00\"^^xs:dateTime ) func:seconds-from-dateTime", "5.5"),
        ("( \"1999-12-31T24:00:00\"^^xs:dateTime ) func:year-from-dateTime", "2000"),
        ("( \"-0002-06-06T00:00:00\"^^xs:dateTime ) func:year-from-dateTime", "-2"),
        ("( \"1999-05-31\"^^xs:date ) func:year-from-dateTime", "-"),
        ("( \"1999-05-31\"^^xs:date ) func:year-from-date", "1999"),
        ("( \"1999-05-31\"^^xs:date ) func:month-from-date", "5"),
        ("( \"1999-05-31\"^^xs:date ) func:day-from-date", "31"),
        ("( \"13:20:10.5\"^^xs:time ) func:hours-from-time", "13"),
        ("( \"13:20:10.5\"^^xs:time ) func:minutes-from-time", "20"),
        ("( \"13:20:10.5\"^^xs:time ) func:seconds-from-time", "10.5"),
        ("( \"24:00:00\"^^xs:time ) func:hours-from-time", "0"),
        ("( \"1999-05-31T13:20:00-05:00\"^^xs:dateTime ) func:timezone-from-dateTime", "\"-PT5H\"^^xs:dayTimeDuration"),
        ("( \"1999-05-31T13:20:00Z\"^^xs:dateTime ) func:timezone-from-dateTime", "\"PT0S\"^^xs:dayTimeDuration"),
        ("( \"1999-05-31T13:20:00\"^^xs:dateTime ) func:timezone-from-dateTime", "-"),
        ("( \"1999-05-31+05:30\"^^xs:date ) func:timezone-from-date", "\"PT5H30M\"^^xs:dayTimeDuration"),
        ("( \"13:20:00-05:00\"^^xs:time ) func:timezone-from-time", "\"-PT5H\"^^xs:dayTimeDuration"),
        ("( \"P20Y15M\"^^xs:yearMonthDuration ) func:years-from-duration", "21"),
        ("( \"-P20Y18M\"^^xs:yearMonthDuration ) func:months-from-duration", "-6"),
        ("( \"P1D\"^^xs:dayTimeDuration ) func:years-from-duration", "-"),
        ("( \"-P5DT49H\"^^xs:dayTimeDuration ) func:days-from-duration", "-7"),
        ("( \"P3DT34H\"^^xs:dayTimeDuration ) func:hours-from-duration", "10"),
        ("( \"-P5DT12H30M\"^^xs:dayTimeDuration ) func:minutes-from-duration", "-30"),
        ("( \"-PT256S\"^^xs:dayTimeDuration ) func:seconds-from-duration", "-16"),
        ("( \"P3DT10H12.5S\"^^xs:dayTimeDuration ) func:seconds-from-duration", "12.5"),
        ("( \"PT59.5S\"^^xs:dayTimeDuration ) func:minutes-from-duration", "0"),
        ("( \"-PT59.5S\"^^xs:dayTimeDuration ) func:minutes-from-duration", "0"),
        ("( \"-PT59.5S\"^^xs:dayTimeDuration ) func:seconds-from-duration", "-59.5"),
        (
            "( \"2000-10-30T06:12:00-05:00\"^^xs:dateTime \"1999-11-28T09:00:00Z\"^^xs:dateTime ) func:subtract-dateTimes",
            "\"P337DT2H12M\"^^xs:dayTimeDuration",
        ),
        ("( \"2000-10-30T06:12:00\"^^xs:dateTime \"1999-11-28T09:00:00Z\"^^xs:dateTime ) func:subtract-dateTimes", "-"),
        ("( \"2000-10-30Z\"^^xs:date \"1999-11-28Z\"^^xs:date ) func:subtract-dates", "\"P337D\"^^xs:dayTimeDuration"),
        ("( \"2000-10-15-05:00\"^^xs:date \"2000-10-10+02:00\"^^xs:date ) func:subtract-dates", "\"P5DT7H\"^^xs:dayTimeDuration"),
        ("( \"11:00:00-05:00\"^^xs:time \"21:30:00+05:30\"^^xs:time ) func:subtract-times", "\"PT0S\"^^xs:dayTimeDuration"),
        ("( \"17:00:00-06:00\"^^xs:time \"08:00:00+09:00\"^^xs:time ) func:subtract-times", "\"P1D\"^^xs:dayTimeDuration"),
        (
            "( \"2000-01-31T01:02:03\"^^xs:dateTime \"P1M\"^^xs:yearMonthDuration ) func:add-yearMonthDuration-to-dateTime",
            "\"2000-02-29T01:02:03\"^^xs:dateTime",
        ),
        ("( \"2000-12-31Z\"^^xs:date \"P2M\"^^xs:yearMonthDuration ) func:add-yearMonthDuration-to-date", "\"2001-02-28Z\"^^xs:date"),
        (
            "( \"2000-10-30T11:12:00\"^^xs:dateTime \"P3DT1H15M\"^^xs:dayTimeDuration ) func:add-dayTimeDuration-to-dateTime",
            "\"2000-11-02T12:27:00\"^^xs:dateTime",
        ),
        ("( \"2004-10-30Z\"^^xs:date \"P2DT2H30M0S\"^^xs:dayTimeDuration ) func:add-dayTimeDuration-to-date", "\"2004-11-01Z\"^^xs:date"),
        ("( \"11:12:00\"^^xs:time \"P3DT1H15M\"^^xs:dayTimeDuration ) func:add-dayTimeDuration-to-time", "\"12:27:00\"^^xs:time"),
        ("( \"23:12:00+03:00\"^^xs:time \"P1DT3H15M\"^^xs:dayTimeDuration ) func:add-dayTimeDuration-to-time", "\"02:27:00+03:00\"^^xs:time"),
        (
            "( \"2000-10-30T11:12:00\"^^xs:dateTime \"P1Y2M\"^^xs:yearMonthDuration ) func:subtract-yearMonthDuration-from-dateTime",
            "\"1999-08-30T11:12:00\"^^xs:dateTime",
        ),
        ("( \"2000-02-29Z\"^^xs:date \"P1Y\"^^xs:yearMonthDuration ) func:subtract-yearMonthDuration-from-date", "\"1999-02-28Z\"^^xs:date"),
        (
            "( \"2000-10-30T11:12:00\"^^xs:dateTime \"P3DT1H15M\"^^xs:dayTimeDuration ) func:subtract-dayTimeDuration-from-dateTime",
            "\"2000-10-27T09:57:00\"^^xs:dateTime",
        ),
        ("( \"2000-10-30\"^^xs:date \"P3DT1H15M\"^^xs:dayTimeDuration ) func:subtract-dayTimeDuration-from-date", "\"2000-10-26\"^^xs:date"),
        ("( \"11:12:00\"^^xs:time \"P3DT1H15M\"^^xs:dayTimeDuration ) func:subtract-dayTimeDuration-from-time", "\"09:57:00\"^^xs:time"),
        ("( \"2000-10-30\"^^xs:date \"P1M\"^^xs:yearMonthDuration ) func:add-dayTimeDuration-to-date", "-"),
    ]);
}

#[test]
fn durations() {
    check(&[
        (
            "( \"P2Y11M\"^^xs:yearMonthDuration \"P3Y3M\"^^xs:yearMonthDuration ) func:add-yearMonthDurations",
            "\"P6Y2M\"^^xs:yearMonthDuration",
        ),
        (
            "( \"P2Y11M\"^^xs:yearMonthDuration \"P3Y3M\"^^xs:yearMonthDuration ) func:subtract-yearMonthDurations",
            "\"-P4M\"^^xs:yearMonthDuration",
        ),
        ("( \"P2Y11M\"^^xs:yearMonthDuration 2.3 ) func:multiply-yearMonthDuration", "\"P6Y9M\"^^xs:yearMonthDuration"),
        // Halves go up, also below zero.
        ("( \"P1M\"^^xs:yearMonthDuration 2.5 ) func:multiply-yearMonthDuration", "\"P3M\"^^xs:yearMonthDuration"),
        ("( \"P1M\"^^xs:yearMonthDuration -2.5 ) func:multiply-yearMonthDuration", "\"-P2M\"^^xs:yearMonthDuration"),
        ("( \"P1M\"^^xs:yearMonthDuration \"NaN\"^^xs:double ) func:multiply-yearMonthDuration", "-"),
        ("( \"P1M\"^^xs:yearMonthDuration \"INF\"^^xs:double ) func:multiply-yearMonthDuration", "-"),
        // No months and no seconds are one value, which is written in one way.
        ("( \"P1M\"^^xs:yearMonthDuration \"INF\"^^xs:double ) func:divide-yearMonthDuration", "\"PT0S\"^^xs:dayTimeDuration"),
        ("( \"P1M\"^^xs:yearMonthDuration -0.4 ) func:divide-yearMonthDuration", "\"-P2M\"^^xs:yearMonthDuration"),
        ("( \"P2Y11M\"^^xs:yearMonthDuration 1.5 ) func:divide-yearMonthDuration", "\"P1Y11M\"^^xs:yearMonthDuration"),
        ("( \"P2Y11M\"^^xs:yearMonthDuration 0 ) func:divide-yearMonthDuration", "-"),
        (
            "( \"P3Y4M\"^^xs:yearMonthDuration \"-P1Y4M\"^^xs:yearMonthDuration ) func:divide-yearMonthDuration-by-yearMonthDuration",
            "-2.5",
        ),
        (
            "( \"P3Y4M\"^^xs:yearMonthDuration \"P0M\"^^xs:yearMonthDuration ) func:divide-yearMonthDuration-by-yearMonthDuration",
            "-",
        ),
        (
            "( \"P2DT12H5M\"^^xs:dayTimeDuration \"P5DT12H\"^^xs:dayTimeDuration ) func:add-dayTimeDurations",
            "\"P8DT5M\"^^xs:dayTimeDuration",
        ),
        (
            "( \"P2DT12H\"^^xs:dayTimeDuration \"P1DT10H30M\"^^xs:dayTimeDuration ) func:subtract-dayTimeDurations",
            "\"P1DT1H30M\"^^xs:dayTimeDuration",
        ),
        ("( \"PT2H10M\"^^xs:dayTimeDuration 2.1 ) func:multiply-dayTimeDuration", "\"PT4H33M\"^^xs:dayTimeDuration"),
        ("( \"PT1S\"^^xs:dayTimeDuration 0.1e0 ) func:multiply-dayTimeDuration", "\"PT0.1S\"^^xs:dayTimeDuration"),
        ("( \"P1DT2H30M10.5S\"^^xs:dayTimeDuration 1.5 ) func:divide-dayTimeDuration", "\"PT17H40M7S\"^^xs:dayTimeDuration"),
        (
            "( \"P2DT53M11S\"^^xs:dayTimeDuration \"P1DT10H\"^^xs:dayTimeDuration ) func:divide-dayTimeDuration-by-dayTimeDuration",
            "1.437834967320261438",
        ),
        ("( \"P1Y\"^^xs:yearMonthDuration \"P12M\"^^xs:yearMonthDuration ) pred:duration-equal", "true"),
        ("( \"P1Y\"^^xs:yearMonthDuration \"P365D\"^^xs:dayTimeDuration ) pred:duration-equal", "false"),
        ("( \"PT24H\"^^xs:dayTimeDuration \"P1D\"^^xs:dayTimeDuration ) pred:duration-not-equal", "false"),
        ("( \"P1M\"^^xs:yearMonthDuration \"P1Y\"^^xs:yearMonthDuration ) pred:yearMonthDuration-less-than", "true"),
        ("( \"P1M\"^^xs:yearMonthDuration \"P1Y\"^^xs:yearMonthDuration ) pred:yearMonthDuration-greater-than", "false"),
        ("( \"P12M\"^^xs:yearMonthDuration \"P1Y\"^^xs:yearMonthDuration ) pred:yearMonthDuration-less-than-or-equal", "true"),
        ("( \"P11M\"^^xs:yearMonthDuration \"P1Y\"^^xs:yearMonthDuration ) pred:yearMonthDuration-greater-than-or-equal", "false"),
        ("( \"PT1H\"^^xs:dayTimeDuration \"PT61M\"^^xs:dayTimeDuration ) pred:dayTimeDuration-less-than", "true"),
        ("( \"PT1H\"^^xs:dayTimeDuration \"PT61M\"^^xs:dayTimeDuration ) pred:dayTimeDuration-greater-than", "false"),
        ("( \"PT1H\"^^xs:dayTimeDuration \"PT60M\"^^xs:dayTimeDuration ) pred:dayTimeDuration-less-than-or-equal", "true"),
        ("( \"-PT1H\"^^xs:dayTimeDuration \"PT0S\"^^xs:dayTimeDuration ) pred:dayTimeDuration-greater-than-or-equal", "false"),
        ("( \"P1M\"^^xs:yearMonthDuration \"P1D\"^^xs:dayTimeDuration ) pred:dayTimeDuration-less-than", "-"),
        // Not durations: nothing after P or T, and units out of order.
        ("( \"P\" ) xs:dayTimeDuration", "-"),
        ("( \"P1DT\" ) xs:dayTimeDuration", "-"),
        ("( \"PT1M1H\" ) xs:dayTimeDuration", "-"),
        ("( \"PT1.5M\" ) xs:dayTimeDuration", "-"),
        ("( \"P1H\" ) xs:dayTimeDuration", "-"),
        ("( \"P-1D\" ) xs:dayTimeDuration", "-"),
    ]);
}

#[test]
fn comparisons_of_dates_and_times() {
    let at = |s: &str, dt: &str| format!("\"{s}\"^^xs:{dt}");
    let mut cases = Vec::new();
    // Each pair with its order, or `None` when a missing timezone leaves it open.
    let pairs = [
        ("dateTime", "2002-04-02T12:00:00-01:00", "2002-04-02T17:00:00+04:00", Some(0)),
        ("dateTime", "2002-04-02T12:00:00", "2002-04-02T12:00:00.0", Some(0)),
        ("dateTime", "2002-04-02T12:00:00", "2002-04-02T12:00:00.01", Some(-1)),
        ("dateTime", "2002-04-02T12:00:00", "2002-04-02T12:00:00Z", None),
        ("dateTime", "2002-04-02T12:00:00", "2002-04-04T12:00:00Z", Some(-1)),
        ("date", "2004-12-25Z", "2004-12-25+07:00", Some(1)),
        ("date", "2004-12-25-12:00", "2004-12-26+12:00", Some(0)),
        ("date", "2004-12-25", "2004-12-26Z", Some(-1)),
        ("time", "08:00:00+09:00", "17:00:00-06:00", Some(-1)),
        ("time", "24:00:00+01:00", "00:00:00+01:00", Some(0)),
        ("time", "12:00:00", "23:00:00Z", None),
    ];
    for (dt, a, b, by) in pairs {
        for name in ["equal", "not-equal", "less-than", "greater-than", "less-than-or-equal", "greater-than-or-equal"] {
            let holds = |by: i32| match name {
                "equal" => by == 0,
                "not-equal" => by != 0,
                "less-than" => by < 0,
                "greater-than" => by > 0,
                "less-than-or-equal" => by <= 0,
                _ => by >= 0,
            };
            for (a, b, by) in [(a, b, by), (b, a, by.map(|x: i32| -x))] {
                let call = format!("( {} {} ) pred:{dt}-{name}", at(a, dt), at(b, dt));
                cases.push((call, by.map_or("-", |by| if holds(by) { "true" } else { "false" })));
            }
        }
    }
    check(&cases.iter().map(|(c, r)| (c.as_str(), *r)).collect::<Vec<_>>());
}

#[test]
fn text_with_a_language() {
    check(&[
        (r#"( "a@e n"^^rdf:PlainLiteral ) func:lang-from-PlainLiteral"#, "-"),
        (r#"( "a@en-"^^rdf:PlainLiteral ) func:lang-from-PlainLiteral"#, "-"),
        (r#"( "a" "en-" ) func:PlainLiteral-from-string-lang"#, "-"),
        (r#"( "a@b@EN-us"^^rdf:PlainLiteral ) func:lang-from-PlainLiteral"#, r#""en-us""#),
        (r#"( "a@b" "EN-us" ) func:PlainLiteral-from-string-lang"#, r#""a@b"@en-us"#),
        (r#"( "a@"^^rdf:PlainLiteral ) func:lang-from-PlainLiteral"#, r#""""#),
        ("( \"a\" \"EN\" ) func:PlainLiteral-from-string-lang", "\"a\"@en"),
        ("( \"a\" \"\" ) func:PlainLiteral-from-string-lang", "\"a\""),
        ("( \"a\" \"e n\" ) func:PlainLiteral-from-string-lang", "-"),
        ("( \"a\"@en ) func:string-from-PlainLiteral", "\"a\""),
        ("( \"a\" ) func:string-from-PlainLiteral", "\"a\""),
        ("( \"a\"@en-GB ) func:lang-from-PlainLiteral", "\"en-gb\""),
        ("( \"a\" ) func:lang-from-PlainLiteral", "\"\""),
        ("( 1 ) func:lang-from-PlainLiteral", "-"),
        ("( \"a\"@en \"b\"@en ) func:PlainLiteral-compare", "-1"),
        ("( \"a\"@en \"b\" ) func:PlainLiteral-compare", "-"),
        ("( \"hello\"@en ) func:PlainLiteral-length", "5"),
        ("( \"a\"@de-Latn-AT \"de-*-at\" ) pred:matches-language-range", "true"),
        ("( \"a\"@de-Latn-AT \"de-at\" ) pred:matches-language-range", "true"),
        ("( \"a\"@de-AT \"de-DE\" ) pred:matches-language-range", "false"),
        ("( \"a\"@de \"de-DE\" ) pred:matches-language-range", "false"),
        ("( \"a\"@de-x-at \"de-at\" ) pred:matches-language-range", "false"),
        ("( \"a\"@fr \"*\" ) pred:matches-language-range", "true"),
        ("( \"a\" \"*\" ) pred:matches-language-range", "false"),
    ]);
}

#[test]
fn lists() {
    check(&[
        ("( ( 1 2 ) ) pred:is-list", "true"),
        ("( () ) pred:is-list", "true"),
        ("( 1 ) pred:is-list", "false"),
        ("( :a ) pred:is-list", "false"),
        ("( ( 1 2 ( 3 ) ) 2.0 ) pred:list-contains", "true"),
        ("( ( 1 2 ( 3 ) ) ( 3.0 ) ) pred:list-contains", "true"),
        ("( ( 1 2 ( 3 ) ) 3 ) pred:list-contains", "false"),
        ("( ( :a \"x\" ) :b ) pred:list-contains", "false"),
        ("( 1 ( 2 ) :a ) func:make-list", "( 1 ( 2 ) :a )"),
        ("() func:make-list", "()"),
        ("( ( 5 6 7 ) ) func:count", "3"),
        ("( 5 6 7 ) func:count", "-"),
        ("( ( 0 1 2 ) 0 ) func:get", "0"),
        ("( ( 0 1 2 ) -1 ) func:get", "2"),
        ("( ( 0 1 2 ) -3 ) func:get", "0"),
        ("( ( 0 1 2 ) 3 ) func:get", "-"),
        ("( ( 0 1 2 ) -4 ) func:get", "-"),
        ("( ( 0 1 2 ) 1.0 ) func:get", "1"),
        ("( ( 0 1 2 ) 1.5 ) func:get", "-"),
        ("( ( 0 1 2 3 4 ) 1 ) func:sublist", "( 1 2 3 4 )"),
        ("( ( 0 1 2 3 4 ) -2 ) func:sublist", "( 3 4 )"),
        ("( ( 0 1 2 3 4 ) 1 3 ) func:sublist", "( 1 2 )"),
        ("( ( 0 1 2 3 4 ) 1 -1 ) func:sublist", "( 1 2 3 )"),
        ("( ( 0 1 2 3 4 ) 1 99 ) func:sublist", "( 1 2 3 4 )"),
        ("( ( 0 1 2 3 4 ) 2 2 ) func:sublist", "()"),
        ("( ( 0 1 2 3 4 ) 3 1 ) func:sublist", "-"),
        ("( ( 0 1 2 3 4 ) 6 ) func:sublist", "-"),
        ("( ( 1 2 ) 3 ( 4 ) ) func:append", "( 1 2 3 ( 4 ) )"),
        ("( ( 1 2 ) ) func:append", "-"),
        ("( ( 1 2 ) () ( 3 ) ) func:concatenate", "( 1 2 3 )"),
        ("( ( 1 2 ) 3 ) func:concatenate", "-"),
        ("( ( 0 1 2 ) 1 9 ) func:insert-before", "( 0 9 1 2 )"),
        ("( ( 0 1 2 ) -1 9 ) func:insert-before", "( 0 1 9 2 )"),
        ("( ( 0 1 2 ) 3 9 ) func:insert-before", "( 0 1 2 9 )"),
        ("( ( 0 1 2 ) 4 9 ) func:insert-before", "-"),
        ("( ( 0 1 2 ) 1 ) func:remove", "( 0 2 )"),
        ("( ( 0 1 2 ) -1 ) func:remove", "( 0 1 )"),
        ("( ( 0 1 2 ) 3 ) func:remove", "-"),
        ("( ( 0 1 2 ) ) func:reverse", "( 2 1 0 )"),
        ("( ( 2 1 2.0 3 2 ) 2 ) func:index-of", "( 0 2 4 )"),
        ("( ( 1 3 ) 2 ) func:index-of", "()"),
        ("( ( 0 1 1 ) ( 1.0 2 ) ( 0 ) ) func:union", "( 0 1 2 )"),
        ("( ( 3 1 3 ( 1 ) ( 1.0 ) ) ) func:distinct-values", "( 3 1 ( 1 ) )"),
        ("( ( 0 1 2 3 ) ( 3 1 1 ) ) func:intersect", "( 1 3 )"),
        ("( ( 1 2 ) ( 3 ) ) func:intersect", "()"),
        ("( ( { :a :b :c } ) { :a :b :c } ) pred:list-contains", "true"),
        ("( ( { :a :b :c } ) { :a :b :d } ) pred:list-contains", "-"),
        ("( ( { :a :b :c } ) 1 ) pred:list-contains", "-"),
        // Whether both of the first list stay is not agreed on.
        ("( ( 0 1 1 2 3 ) ( 3 1 ) ) func:intersect", "-"),
        ("( ( 0 0 1 ) ( 1 ) ) func:except", "-"),
        ("( ( 0 1 1 2 3 ) ( 3 1 ) ) func:except", "( 0 2 )"),
        ("( () ( 1 ) ) func:except", "()"),
    ]);
}

/// A blank node may stand for any item, so only what holds either way has a value.
#[test]
fn blank_items_leave_calls_open() {
    let of = |src: &str| -> Vec<String> {
        let closure = reason_n3_terms(&format!("{PREFIXES}{src}"), None).expect("closure");
        closure.derived.iter().map(|t| format!("{:?}", t[1])).collect()
    };
    let src = ":l :of ( _:x 1 ) . :x :blank _:x .\n\
        { :l :of ?l . ( ?l 1 ) pred:list-contains true } => { :l :one true } .\n\
        { :l :of ?l . ( ?l 2 ) pred:list-contains ?x } => { :l :two ?x } .\n\
        { :l :of ?l . :x :blank ?b . ( ?l ?b ) pred:list-contains true } => { :l :blank2 true } .\n\
        { :l :of ?l . ( ?l ( 2 ) ) func:except ?x } => { :l :three ?x } .\n\
        { :l :of ?l . ( ?l ) func:distinct-values ?x } => { :l :four ?x } .\n\
        { :l :of ?l . ( ?l ) func:count ?x } => { :l :five ?x } .\n";
    let mut got = of(src);
    got.sort();
    let want: Vec<String> = ["blank2", "five", "one"].iter().map(|n| format!("Iri(\"http://ex/{n}\")")).collect();
    assert_eq!(got, want);
}

/// The two predicates that find an argument, a stored list, and an object that is already
/// known, which is compared as a value.
#[test]
fn calls_in_rules() {
    let src = "@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
        :l rdf:first 1 ; rdf:rest [ rdf:first 2 ; rdf:rest () ] .\n\
        { ( ( 1 :b ) ?x ) pred:list-contains true } => { :r :item ?x } .\n\
        { ( ?x \"http://ex/iri\" ) pred:iri-string true } => { :r :iri ?x } .\n\
        { ( ?x \"no iri\" ) pred:iri-string true } => { :r :bad ?x } .\n\
        { ( :b ?x ) pred:iri-string true } => { :r :text ?x } .\n\
        { ( :l ) func:count ?x } => { :r :stored ?x } .\n\
        { ( 1 1 ) func:numeric-add 2.0 } => { :r :checked true } .\n\
        { ( 1 1 ) func:numeric-add 3 } => { :r :bad true } .\n\
        { ( 1 2 ) pred:numeric-equal true } => { :r :bad true } .\n\
        { ( 1 2 ) pred:numeric-equal false } => { :r :unequal true } .\n\
        { ( ?u 1 ) func:numeric-add ?x } => { :r :bad ?x } .\n\
        { ( ?p 2 ) func:numeric-multiply ?q . :a :v ?p } => { :a :twice ?q } .\n\
        :a :v 21 .\n";
    let closure = reason_n3_terms(&format!("{PREFIXES}{src}"), None).expect("closure");
    let mut got: Vec<(String, Term)> = closure
        .derived
        .iter()
        .map(|t| match &t[1] {
            Term::Iri(p) => (p.rsplit('/').next().unwrap().to_string(), t[2].clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    got.sort_by_key(|(p, o)| (p.clone(), format!("{o:?}")));
    let want = terms(&["true", ":iri", "1", ":b", "2", "\"http://ex/b\"", "42", "true"]);
    let names = ["checked", "iri", "item", "item", "stored", "text", "twice", "unequal"];
    let mut want: Vec<(String, Term)> = names.iter().map(|n| n.to_string()).zip(want).collect();
    want.sort_by_key(|(p, o)| (p.clone(), format!("{o:?}")));
    assert_eq!(got, want);
}

/// What the rule `{ premise } => { :r :is result }` concludes, in both engines.
fn conclusions(data: &str, premise: &str, result: &str) -> BTreeSet<String> {
    let src = format!(
        "{PREFIXES}@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
        {data}\n{{ {premise} }} => {{ :r :is {result} }} .\n"
    );
    let r = Term::Iri("http://ex/r".into());
    let of = |facts: &[[Term; 3]]| -> BTreeSet<String> {
        facts.iter().filter(|t| t[0] == r).map(|t| format!("{:?}", t[2])).collect()
    };
    let naive = of(&reason_n3_terms(&src, None).expect("closure").facts);
    let graph = MaterializedN3Graph::new(&src, &[]).expect("incremental closure");
    assert_eq!(of(&graph.closure()), naive, "the engines disagree: {premise}");
    naive
}

/// Atoms written before those that bind their arguments.
#[test]
fn calls_wait_for_their_arguments() {
    let data = ":s :has ( 1 2 ) ; :name \"http://ex/iri\" ; :other :iri ; :head :l .\n\
        :l rdf:first 1 ; rdf:rest [ rdf:first 2 ; rdf:rest () ] .";
    for (premise, result, want) in [
        ("( ?l ?x ) pred:list-contains true . :s :has ?l .", "?x", &["1", "2"][..]),
        ("( ?x ?t ) pred:iri-string true . :s :name ?t .", "?x", &[":iri"]),
        ("( ?x ?t ) pred:iri-string true . :s :other ?x .", "?t", &["\"http://ex/iri\""]),
        ("( ?x ?t ) pred:iri-string true . :s :name ?t . :s :other ?x .", "true", &["true"]),
        ("( ?n 1 ) func:numeric-add ?x . ( ?l ) func:count ?n . :s :has ?l .", "?x", &["3"]),
        // The item has to be found first, for nothing else binds it.
        ("( ?x 1 ) func:numeric-add 2 . ( ?l ?x ) pred:list-contains true . :s :has ?l .", "?x", &["1"]),
        ("?a func:concat \"ab\" . ( ( \"a\" \"b\" ) ?x ) pred:list-contains true . ( ?x ) func:make-list ?a .", "true", &[]),
        ("( ?x ) pred:is-list ?b . ( ?x ?t ) pred:iri-string true . :s :name ?t .", "?b", &["false"]),
        // A call that builds a list keeps the name of a stored one.
        (":s :head ?l . ( ?l ) func:make-list ?x . ( ?l ) func:count 2 .", "?x", &["( :l )"]),
        ("( ?x ?y ) pred:iri-string true .", "true", &[]),
        ("( ?l 1 ) pred:list-contains true .", "true", &[]),
        ("?a func:numeric-add 2 .", "true", &[]),
    ] {
        let want: BTreeSet<String> = terms(want).iter().map(|t| format!("{t:?}")).collect();
        assert_eq!(conclusions(data, premise, result), want, "{premise}");
    }
}

/// Numbers and moments whose parts do not fit on one scale, and floats of each kind.
#[test]
fn numbers_at_the_edges() {
    check(&[
        ("( 17014118346046923173168730371588410573 17014118346046923173168730371588410572.7 ) pred:numeric-greater-than", "true"),
        ("( 17014118346046923173168730371588410572.7 17014118346046923173168730371588410573 ) pred:numeric-less-than", "true"),
        ("( -17014118346046923173168730371588410573 -17014118346046923173168730371588410572.7 ) pred:numeric-less-than", "true"),
        ("( -17014118346046923173168730371588410572.7 -17014118346046923173168730371588410573 ) pred:numeric-greater-than", "true"),
        ("( 17014118346046923173168730371588410573 -0.0000001 ) pred:numeric-greater-than", "true"),
        ("( -0.0000001 17014118346046923173168730371588410573 ) pred:numeric-less-than", "true"),
        ("( 0 0.00000000000000000000000000000000000000000001 ) pred:numeric-less-than", "true"),
        ("( 0.00000000000000000000000000000000000000000001 0.0 ) pred:numeric-equal", "false"),
        ("( 0 -0.0 ) pred:numeric-equal", "true"),
        ("( ( 0 1 2 ) 0.0 ) func:get", "0"),
        ("( ( 0 1 2 ) 10.5 ) func:get", "-"),
        ("( ( 0 1 2 ) 0.1 ) func:get", "-"),
        ("( \"1.5\"^^xs:float \"0.25\"^^xs:float ) func:numeric-add", "\"1.75E0\"^^xs:float"),
        ("( \"1.5\"^^xs:float \"0.25\"^^xs:float ) func:numeric-subtract", "\"1.25E0\"^^xs:float"),
        ("( \"1.5\"^^xs:float \"0.25\"^^xs:float ) func:numeric-multiply", "\"3.75E-1\"^^xs:float"),
        ("( \"1.5\"^^xs:float \"0.25\"^^xs:float ) func:numeric-divide", "\"6.0E0\"^^xs:float"),
        ("( \"1.5\"^^xs:float \"1.25\"^^xs:float ) func:numeric-mod", "\"2.5E-1\"^^xs:float"),
        ("( \"7.5\"^^xs:float \"0.25\"^^xs:float ) func:numeric-integer-divide", "30"),
        // A third of one is not the same number in both kinds of float.
        ("( \"1\"^^xs:float 3 ) func:numeric-divide", "\"3.3333334E-1\"^^xs:float"),
        ("( \"1\"^^xs:float 3.0e0 ) func:numeric-divide", "\"3.333333333333333E-1\"^^xs:double"),
        ("( 1.0e0 \"3\"^^xs:float ) func:numeric-divide", "\"3.333333333333333E-1\"^^xs:double"),
        ("( 1.5e0 0.25 ) func:numeric-subtract", "\"1.25E0\"^^xs:double"),
        ("( 1.5e0 0.25 ) func:numeric-multiply", "\"3.75E-1\"^^xs:double"),
        ("( 1.5e0 0.25 ) func:numeric-divide", "\"6.0E0\"^^xs:double"),
        ("( 1.5e0 1.25 ) func:numeric-mod", "\"2.5E-1\"^^xs:double"),
    ]);
}

/// Durations, substrings, patterns and replacements where a step more or less shows.
#[test]
fn functions_at_the_edges() {
    let groups = "( \"abcdefghijkl\" \"(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)\" \"$12\" ) func:replace";
    check(&[
        ("( \"P5M\"^^xs:yearMonthDuration -4 ) func:divide-yearMonthDuration", "\"-P1M\"^^xs:yearMonthDuration"),
        ("( \"P5M\"^^xs:yearMonthDuration 1.0e400 ) func:divide-yearMonthDuration", "\"PT0S\"^^xs:dayTimeDuration"),
        ("( \"P5M\"^^xs:yearMonthDuration \"NaN\"^^xs:double ) func:divide-yearMonthDuration", "-"),
        ("( \"P5M\"^^xs:yearMonthDuration \"INF\"^^xs:double ) func:multiply-yearMonthDuration", "-"),
        ("( \"12345\" -9007199254740992 9007199254740995 ) func:substring", "\"12\""),
        ("( \"12345\" 2.0e0 3.0e0 ) func:substring", "\"234\""),
        ("( \"a\" \"[ab]\" \"x\" ) pred:matches", "true"),
        ("( \"a\" \" a \" \"x\" ) pred:matches", "true"),
        ("( \"a\" \"[a b]\" \"x\" ) pred:matches", "-"),
        // There are eleven groups, so this is the first and a 2.
        (groups, "\"a2l\""),
        ("( \"ab\" \"(a)(b)\" \"$3x\" ) func:replace", "\"x\""),
        (&groups.replace("$12", "$11-$1"), "\"k-al\""),
        (&groups.replace("$12", "$10-$115"), "\"j-k5l\""),
        (&groups.replace("$12", "$0-$01-$02"), "\"abcdefghijk-a-bl\""),
    ]);
}

/// A string as N3 writes it.
fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' | '\\' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `pred:matches` for each text, or `None` where the pattern has no answer.
fn matches(pattern: &str, flags: &str, texts: &[&str]) -> Vec<Option<bool>> {
    let (pattern, flags) = (quoted(pattern), quoted(flags));
    let calls: Vec<String> =
        texts.iter().map(|t| format!("( {} {pattern} {flags} ) pred:matches", quoted(t))).collect();
    let truth = |t: Term| matches!(t, Term::Lit(v, _, _) if v == "true");
    results(&calls.iter().map(String::as_str).collect::<Vec<_>>()).into_iter().map(|t| t.map(truth)).collect()
}

/// What stands for one character: the pattern, characters it takes, and others.
#[test]
fn patterns_for_one_character() {
    let mut cases = vec![
        (r"\n", "\n", "n\r"),
        (r"\r", "\r", "r\n"),
        (r"\t", "\t", "t "),
        (r"\s", " \t\n\r", "as\u{a0}"),
        (r"\S", "aS\u{a0}", " \t\n\r"),
        (r"\d", "09\u{663}", "ad\u{b2}"),
        (r"\D", "aD\u{b2}", "09\u{663}"),
        (r"\w", "a9\u{e9}$+", "-_. \n"),
        (r"\W", "-_. \n", "a9\u{e9}$+"),
        (r"\i", "a_:\u{e9}", "1-. "),
        (r"\I", "1-. ", "a_:\u{e9}"),
        (r"\c", "a_:1-.\u{e9}\u{b7}", " /"),
        (r"\C", " /", "a_:1-.\u{e9}\u{b7}"),
        (r"\p{L}", "ap\u{e9}", "1-"),
        (r"\P{L}", "1-", "aP\u{e9}"),
        (r"\p{Nd}", "1", "a\u{b2}"),
        (".", "a. \r", "\n"),
        ("[abc]", "abc", "d-"),
        ("[^abc]", "d-^\n", "abc"),
        ("[a-c]", "abc", "d-"),
        ("[-a]", "-a", "b"),
        ("[a-]", "-a", "b"),
        ("[^-a]", "b^", "-a"),
        ("[a^]", "a^", "b"),
        (r"[\-a]", "-a", "b\\"),
        (r"[a\]]", "a]", "b\\"),
        (r"[\[a]", "a[", "b\\"),
        (r"[\t-\r]", "\t\n\r", " tr"),
        (r"[\s\d]", " 1", "as"),
        (r"[^\s\d]", "as", " 1"),
        (r"[\S]", "a", " "),
        (r"[\D1]", "a1", "2"),
        (r"[\P{L}b]", "1b", "a"),
        (r"[a\w]", "a9", "-"),
        ("[a-z-[aeiou]]", "bz", "ae-"),
        ("[a-z-[b-y]]", "az", "by-"),
        ("[a-z-[^b-y]]", "by", "az-"),
        ("[^a-c-[x]]", "dy", "abcx"),
        ("[a-z-[b-y-[m]]]", "azm", "bn"),
        ("[a-c-[b]]", "ac", "b-"),
        ("[a--[b]]", "a-", "b"),
        (r"[\w-[\d]]", "a", "1-"),
        ("(a|b)", "ab", "c|"),
        ("a|b", "ab", "c|"),
        ("[&~]", "&~", "a"),
        ("[a&&b]", "a&b", "c"),
        ("[a~~b]", "a~b", "c"),
        ("#", "#", "a"),
        (" ", " ", "a"),
    ];
    let special = r"\|.-^?*+{}()[]$";
    let escaped: Vec<(String, String)> = special.chars().map(|c| (format!("\\{c}"), c.to_string())).collect();
    cases.extend(escaped.iter().map(|(p, c)| (p.as_str(), c.as_str(), "a")));
    for (pattern, taken, others) in cases {
        let whole = format!("^({pattern})$");
        for (chars, want) in [(taken, true), (others, false)] {
            let texts: Vec<String> = chars.chars().map(String::from).collect();
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            assert_eq!(matches(&whole, "", &texts), vec![Some(want); texts.len()], "{pattern} on {chars:?}");
        }
    }
}

/// The written forms of dates, times and durations, with the form results have.
#[test]
fn forms_of_dates_times_and_durations() {
    // A datatype, valid forms with that of a result, and invalid forms.
    type Forms<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);
    let cases: &[Forms] = &[
        (
            "time",
            &[
                ("00:00:00", "00:00:00"),
                ("23:59:59.990", "23:59:59.99"),
                ("24:00:00.0", "00:00:00"),
                ("09:05:07Z", "09:05:07Z"),
                ("09:05:10+00:00", "09:05:10Z"),
                ("09:05:09.5-00:30", "09:05:09.5-00:30"),
                ("09:05:09+14:00", "09:05:09+14:00"),
            ],
            &[
                "24:00:01", "24:00:00.1", "24:01:00", "25:00:00", "23:60:00", "23:59:60", "9:00:00", "+9:00:00", "009:00:00",
                "09:00", "09:00:00:00", "09:00:00.", "09:00:00.5x", "09:00:0a", "09:0a:00", "0a:00:00", "09:00:5",
                "09:00:00z", "09:00:00+1:00", "09:00:00+14:01", "09:00:00+01", "", "-09:00:00",
            ],
        ),
        (
            "date",
            &[
                ("2000-02-29", "2000-02-29"),
                ("-0044-03-15Z", "-0044-03-15Z"),
                ("12000-12-31-14:00", "12000-12-31-14:00"),
                ("0000-01-01", "0000-01-01"),
            ],
            &[
                "1999-02-29", "1900-02-29", "2000-13-01", "2000-00-01", "2000-04-31", "2000-01-00", "200-01-01", "02000-01-01",
                "+2000-01-01", "2000-1-01", "2000-01-1", "2000-01", "2000-01-01T00:00:00", "",
            ],
        ),
        (
            "dateTime",
            &[
                ("1999-12-31T24:00:00", "2000-01-01T00:00:00"),
                ("1999-12-31T23:59:59.5Z", "1999-12-31T23:59:59.5Z"),
                ("-0001-01-01T10:00:10+01:30", "-0001-01-01T10:00:10+01:30"),
            ],
            &["1999-12-31", "1999-12-31T", "1999-12-31t00:00:00", "1999-12-31 00:00:00", "1999-12-32T00:00:00", "T00:00:00"],
        ),
        (
            "yearMonthDuration",
            &[("P1Y2M", "P1Y2M"), ("P14M", "P1Y2M"), ("-P0Y11M", "-P11M"), ("P24M", "P2Y")],
            &["P1D", "P1M1Y", "P1Y2M3D", "P1Y1YM", "1Y", "P", "P1", "PY", "P-1Y", "+P1Y", "P1.5Y", "PT1M", "P1YT0S", "p1y", "P1YT"],
        ),
        (
            "dayTimeDuration",
            &[
                ("P1DT2H3M4.50S", "P1DT2H3M4.5S"),
                ("PT0.5S", "PT0.5S"),
                ("-PT36H", "-P1DT12H"),
                ("PT60M", "PT1H"),
                ("PT3661S", "PT1H1M1S"),
                ("P0D", "PT0S"),
                ("PT1M", "PT1M"),
                ("P2D", "P2D"),
            ],
            &[
                "P1M", "P1Y", "P1DT", "PT", "PT1", "PTS", "PT.5S", "PT5.S", "PT1.5.2S", "PT1.5M", "PT1S1M", "PT1M1H", "P1H",
                "T1H", "PT-1S", "--PT1S", "P1D2H", "P1DT1D", "P1DTT1S",
            ],
        ),
    ];
    for (datatype, valid, invalid) in cases {
        let calls: Vec<String> = valid
            .iter()
            .map(|v| v.0)
            .chain(invalid.iter().copied())
            .map(|v| format!("( \"{v}\" ) xs:{datatype}"))
            .collect();
        let got = results(&calls.iter().map(String::as_str).collect::<Vec<_>>());
        for ((call, got), want) in calls.iter().zip(&got).zip(valid.iter().map(|v| Some(v.1)).chain(invalid.iter().map(|_| None))) {
            let written = got.as_ref().map(|t| match t {
                Term::Lit(v, _, None) => v.as_str(),
                other => panic!("{call} is {other:?}"),
            });
            assert_eq!(written, want, "{call}");
        }
    }
}

/// Calls without a result are of two kinds: an error, which a negation takes for "none",
/// and a value this implementation cannot give, which refuses the negation.
#[test]
fn errors_and_open_calls_are_told_apart() {
    let open = |call: &str| {
        let src = format!(
            "{PREFIXES}@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
            {{ ?SCOPE log:notIncludes {{ {call} ?x }} }} => {{ :r :is true }} .\n"
        );
        match reason_n3_terms(&src, None) {
            Ok(c) if !c.derived.is_empty() => false,
            Ok(_) => panic!("{call} has a value"),
            Err(e) => {
                assert!(e.contains("incomplete set"), "{call}: {e}");
                true
            }
        }
    };
    let nines = "9".repeat(39);
    let digits = "9".repeat(30);
    for call in [
        "( \"aa\" \"(a)\\\\1\" ) pred:matches".to_string(),
        "( \"a\" \"\\\\p{IsGreek}\" ) pred:matches".into(),
        "( \"a\" \"[^b]\" \"i\" ) pred:matches".into(),
        "( \"a\" \"[a b]\" \"x\" ) pred:matches".into(),
        "( \"a\" \"a{99999999999}\" ) pred:matches".into(),
        "( \"a\\n\" \"^b\" \"m\" ) pred:matches".into(),
        format!("( \"a\" \"{}a{}\" ) pred:matches", "(".repeat(101), ")".repeat(101)),
        format!("( {nines} 1 ) func:numeric-add"),
        format!("( {digits} {digits} ) func:numeric-multiply"),
        "( \"100000000000000000000-01-01\" ) xs:date".into(),
        "( \"-100000000000000002000-02-29Z\" ) xs:date".into(),
        "( \"100000000000000000000-01-01T00:00:00\" ) xs:dateTime".into(),
        format!("( \"P{nines}9Y\" ) xs:yearMonthDuration"),
        "( ( 0 0 1 ) ( 1 ) ) func:except".into(),
    ] {
        assert!(open(&call), "{call} is an error");
    }
    for call in [
        "( \"a\" \"(a\" ) pred:matches",
        "( \"a\" \"\\\\q\" ) pred:matches",
        "( \"a\" \"a\" \"q\" ) pred:matches",
        "( \"a\" \"[]\" ) pred:matches",
        "( \"aa\" \"a{+2}\" ) pred:matches",
        "( \".\" ) xs:decimal",
        "( \"a\" \"a*\" \"b\" ) func:replace",
        "( 1 0 ) func:numeric-divide",
        "( 1 0 ) func:numeric-mod",
        "( \"100000000000000001900-02-29\" ) xs:date",
        "( \"100000000000000000000-13-01\" ) xs:date",
        "( \"0100000000000000000000-01-01\" ) xs:date",
        "( \"10000000000000000000a-01-01\" ) xs:date",
        "( \"100000000000000000000\" ) xs:date",
        "( \"2000-10-30T06:12:00\"^^xs:dateTime \"1999-11-28T09:00:00Z\"^^xs:dateTime ) func:subtract-dateTimes",
        "( ( 1 2 ) 5 ) func:get",
        "( 1 ) func:count",
    ] {
        assert!(!open(call), "{call} is open");
    }
}

/// Quantifiers, groups and flags: the pattern, its flags, texts it matches, and others.
#[test]
fn patterns_for_whole_texts() {
    for (pattern, flags, yes, no) in [
        ("^a?$", "", &["", "a"][..], &["aa"][..]),
        ("^a*$", "", &["", "aa"], &["b"]),
        ("^a+$", "", &["a", "aa"], &[""]),
        ("^a{2}$", "", &["aa"], &["a", "aaa"]),
        ("^a{2,}$", "", &["aa", "aaa"], &["a"]),
        ("^a{1,2}$", "", &["a", "aa"], &["", "aaa"]),
        ("^a{2,2}$", "", &["aa"], &["a", "aaa"]),
        ("^a??$", "", &["", "a"], &["aa"]),
        ("^a{2}?$", "", &["aa"], &["a", ""]),
        ("^(ab){2}$", "", &["abab"], &["abb"]),
        ("^ab{2}$", "", &["abb"], &["abab"]),
        ("^[ab]{2}$", "", &["ba"], &["a"]),
        (r"^\d{2}$", "", &["12"], &["1"]),
        (r"^\.{2}$", "", &[".."], &["ab"]),
        ("^(a|)b$", "", &["ab", "b"], &["a"]),
        ("^a|b$", "", &["ac", "cb"], &["ca"]),
        ("^()a$", "", &["a"], &["b"]),
        ("a.c", "s", &["a\nc", "abc"], &["ac"]),
        ("^b$", "m", &["a\nb\nc", "b"], &["ab"]),
        ("^B$", "im", &["a\nb\nc", "b"], &["ab"]),
        ("[A-C]", "i", &["b", "B"], &["d"]),
        (r"\n", "i", &["\n"], &["N", "n"]),
        ("a b", "x", &["ab"], &["a b"]),
        ("a\tb\n\rc", "x", &["abc"], &["a"]),
        (r"a\ b", "x", &[], &[]),
        ("#a", "x", &["#a"], &["a"]),
    ] {
        for (texts, want) in [(yes, true), (no, false)] {
            assert_eq!(matches(pattern, flags, texts), vec![Some(want); texts.len()], "{pattern} {flags} {texts:?}");
        }
    }
    let nested = |n: usize| format!("{}a{}", "(".repeat(n), ")".repeat(n));
    let taken = |n: usize| format!("{}b{}", "[a-".repeat(n - 1) + "[", "]".repeat(n));
    assert_eq!(matches(&nested(100), "", &["a", "b"]), [Some(true), Some(false)]);
    assert_eq!(matches(&nested(101), "", &["a"]), [None]);
    assert!(matches(&taken(100), "", &["a"])[0].is_some());
    assert_eq!(matches(&taken(101), "", &["a"]), [None]);
    // Groups and brackets side by side are not nested.
    assert_eq!(matches(&"(a)[a]".repeat(120), "", &["a"]), [Some(false)]);
}

/// Patterns that XPath does not have, or whose meaning differs between its versions.
#[test]
fn patterns_without_an_answer() {
    for pattern in [
        "(", ")", "(a", "a)", "a]", "a}", "{", "a{", "a{2", "a{}", "a{,2}", "a{x}", "a{2,1}", "a{2,x}", "a{-1}", "a{2}{3}",
        "a???", "a+*", "a??+", "?", "*", "+", "(*a)", "(?:a)", "(?i)a", "[]", "[]a]", "[^]", "[a", "[a-", "[a-z", "[z-a]",
        "[a[b]", "[a-[b]", "[a-[b]c]", "[a-b-c]", "[+--]", r"[a-\d]", r"[\d-\s", r"\", r"\q", r"\b", r"\A", r"\x41", r"\-\e", r"[\q]",
        r"\p", r"\p{", r"\p{Xx}", r"\p{}", r"\pL", r"\p{IsGreek}", r"\1", r"(a)\1", "a{99999999999}",
    ] {
        assert_eq!(matches(pattern, "", &["a"]), [None], "{pattern}");
    }
    for (pattern, flags) in [
        ("[^a]", "i"),
        (r"[\d]", "i"),
        ("[a-c-[b]]", "i"),
        ("[a b]", "x"),
        ("a", "g"),
        ("a", "i i"),
        ("a", "I"),
    ] {
        assert_eq!(matches(pattern, flags, &["a"]), [None], "{pattern} {flags}");
    }
}

/// A negation holds where a call is false or an error, but not where its answer is open.
#[test]
fn a_negation_over_an_open_call_concludes_nothing() {
    let data = ":s :blank _:b ; :list ( _:b 1 ) .";
    let negated = |inner: &str| {
        let premise = format!("?SCOPE log:notIncludes {{ {inner} }}");
        !conclusions(data, &premise, "true").is_empty()
    };
    for (inner, holds) in [
        ("( 1 2 ) pred:numeric-equal true", true),
        ("( 1 1 ) pred:numeric-equal true", false),
        ("( 1 \"2\" ) func:numeric-add ?x", true),
        ("( 1 2 ) func:numeric-add 3.0", false),
        ("( 1 2 ) func:numeric-add 4", true),
        // Arguments that nothing binds.
        ("( ?u 1 ) func:numeric-add ?x", false),
        ("?u func:numeric-add ?x", false),
        ("( ?u ?v ) pred:iri-string true", false),
        ("( ?u 1 ) pred:list-contains true", false),
        // The lists and strings with an answer.
        ("( ( 1 2 ) ?x ) pred:list-contains true", false),
        ("( () ?x ) pred:list-contains true", true),
        ("( ?x \"http://ex/iri\" ) pred:iri-string true", false),
        ("( ?x \"no iri\" ) pred:iri-string true", true),
        ("( ?x \"http://ex/iri\"@en ) pred:iri-string true", true),
        // Infinitely many terms are no item of the list, and no name of the string.
        ("( ( 1 2 ) ?x ) pred:list-contains false", false),
        ("( () ?x ) pred:list-contains ?t", false),
        ("( ?x \"no iri\" ) pred:iri-string false", false),
        // `1` is another way to write `true`.
        ("( () ?x ) pred:list-contains \"1\"^^xs:boolean", true),
    ] {
        assert_eq!(negated(inner), holds, "{inner}");
    }
    // A value that exists but cannot be written here is refused, not taken for none.
    let src = format!(
        "{PREFIXES}@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
        {{ ?SCOPE log:notIncludes {{ ( ( 0 1 1 ) ( 1 ) ) func:intersect ?x }} }} => {{ :r :is true }} .\n"
    );
    let refused = reason_n3_terms(&src, None).map(|_| ()).expect_err("an open call under a negation");
    assert!(refused.contains("incomplete set"), "{refused}");
}

/// A list with an unknown item, and strings that are no `xs:string` literals.
#[test]
fn searching_with_half_known_arguments() {
    for (premise, want) in [
        ("( ( 1 ?u ) ?x ) pred:list-contains true .", &[][..]),
        ("( ?x \"http://ex/a\"^^xs:token ) pred:iri-string true .", &[":a"]),
        ("( ?x \"http://ex/a\"@en ) pred:iri-string true .", &[]),
        ("( ?x \"http://ex/a\"^^xs:anyURI ) pred:iri-string true .", &[]),
        ("( ?x 5 ) pred:iri-string true .", &[]),
        ("( ( 1 1 ) ?x ) pred:list-contains \"1\"^^xs:boolean .", &["1"]),
        ("( ( 1 1 ) ?x ) pred:list-contains false .", &[]),
    ] {
        let want: BTreeSet<String> = terms(want).iter().map(|t| format!("{t:?}")).collect();
        assert_eq!(conclusions("", premise, "?x"), want, "{premise}");
    }
}

/// The limits of a closure hold inside a call.
#[test]
fn calls_keep_to_the_limits() {
    let run = |call: &str, limits: ClosureLimits| {
        let src = format!("{PREFIXES}{{ {call} ?x }} => {{ :r :is ?x }} .\n");
        reason_n3_terms_with_limits(&src, None, None, NegationCycles::Reject, limits).map(|c| c.derived.len())
    };
    let bytes = |n: usize| {
        let mut l = ClosureLimits::default();
        l.max_term_bytes = n;
        l
    };
    let long = "a".repeat(600);
    for call in [
        format!("( \"{long}\" \"{long}\" ) func:concat"),
        format!("( ( \"{long}\" ) ( \"{long}\" ) ) func:concatenate"),
        format!("( \"{long}\" \"a\" \"aaa\" ) func:replace"),
        format!("( \"{}\" ) func:encode-for-uri", " ".repeat(600)),
    ] {
        assert_eq!(run(&call, bytes(1 << 20)), Ok(1), "{call}");
        let refused = run(&call, bytes(1_100)).expect_err(&call);
        assert!(refused.contains("max_term_bytes"), "{refused}");
    }
    let gap = "-".repeat(300);
    assert_eq!(run(&format!("( \"a\" \"b\" \"c\" \"{gap}\" ) func:string-join"), bytes(850)), Ok(1));
    let rows = |n: usize| {
        let mut l = ClosureLimits::default();
        l.max_total_join_rows = n;
        l
    };
    let many = format!("( \"{}\" \"a\" \"b\" ) func:replace", "a".repeat(40_000));
    assert_eq!(run(&many, rows(1 << 20)), Ok(1));
    let refused = run(&many, rows(100)).expect_err("too many replacements");
    assert!(refused.contains("max_total_join_rows"), "{refused}");
}

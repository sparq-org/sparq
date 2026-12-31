//! The engine's functions, operators and casts against the W3C test suite for XPath
//! and XQuery, see [`sparq_conformance::xpath_suite`].
//!
//! `xpath_suite/differences.txt` lists the tests that the engine answers differently on
//! purpose, with the reasons. Every other test has to pass. A listed test that passes
//! has to leave the list.
//!
//! The suite is fetched by `scripts/fetch-xpath-tests.sh`, not committed. Without it
//! that test is skipped. The other test here checks the runner itself.

use sparq_conformance::xpath_suite::{run, run_file, Outcome};
use std::collections::BTreeSet;
use std::path::Path;

/// Tests that pass. May only rise.
const XPATH_FLOOR: usize = 6089;

/// The lines `file name` of the list.
fn differences() -> BTreeSet<&'static str> {
    include_str!("xpath_suite/differences.txt")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

#[test]
fn functions_and_operators_follow_xpath() {
    let root = Path::new("../../tests/w3c/qt3tests");
    if !root.join("catalog.xml").is_file() {
        eprintln!("SKIP: W3C XPath tests not fetched (run scripts/fetch-xpath-tests.sh)");
        return;
    }
    let mut listed = differences();
    let (mut pass, mut wrong) = (0, Vec::new());
    for case in run(root).expect("the suite runs") {
        let line = format!("{} {}", case.file, case.name);
        match case.outcome {
            Outcome::Pass if listed.contains(line.as_str()) => {
                wrong.push(format!("{line}: passes, take it off the list"));
                pass += 1;
            }
            Outcome::Pass => pass += 1,
            Outcome::Fail { .. } if listed.contains(line.as_str()) => {}
            Outcome::Fail { query, answer } => {
                wrong.push(format!("{line}: {}\n    {query}\n    {answer}", case.xpath));
            }
            Outcome::Untranslated(_) => continue,
        }
        listed.remove(line.as_str());
    }
    wrong.extend(listed.iter().map(|line| format!("{line}: on the list, but not run")));
    println!("XPath: {pass} pass, {} differ on purpose", differences().len());
    assert!(wrong.is_empty(), "{} tests:\n{}", wrong.len(), wrong.join("\n"));
    assert!(pass >= XPATH_FLOOR, "only {pass} tests pass, {XPATH_FLOOR} did before");
}

/// The outcomes of a file with these test cases, each an expression and an assertion.
fn outcomes(cases: &[(&str, &str)]) -> Vec<Outcome> {
    let cases: String = cases
        .iter()
        .map(|(test, result)| {
            format!("<test-case><test>{test}</test><result>{result}</result></test-case>")
        })
        .collect();
    let xml = format!(
        r#"<test-set xmlns="http://www.w3.org/2010/09/qt-fots-catalog">{cases}</test-set>"#
    );
    run_file("own.xml", &xml).unwrap().into_iter().map(|case| case.outcome).collect()
}

#[test]
fn the_runner_tells_right_from_wrong_answers() {
    let right = [
        ("1 + 2 * 3", "<assert-eq>7</assert-eq>"),
        ("(1 + 2) * 3", "<assert-eq>9.00</assert-eq>"),
        ("2 - 3 - 4", "<assert-eq>-5</assert-eq>"),
        ("1 div 0e0", "<assert-string-value>INF</assert-string-value>"),
        ("0e0 div 0e0", "<assert-string-value>NaN</assert-string-value>"),
        ("-0e0", "<assert-string-value>-0</assert-string-value>"),
        ("1 div 0", r#"<error code="FOAR0001"/>"#),
        ("xs:integer('x')", r#"<error code="FORG0001"/>"#),
        ("'x' castable as xs:integer", "<assert-false/>"),
        ("fn:sum((1, 2, 3.5))", "<assert-eq>6.5</assert-eq>"),
        ("max(())", "<assert-empty/>"),
        ("concat('it''s', \" \", 1)", "<assert-string-value>it's 1</assert-string-value>"),
        ("'a&amp;amp;b'", "<assert-string-value>a&amp;b</assert-string-value>"),
        ("(: a comment :) if (1 lt 2) then 'x' else 'y'", "<assert-eq>'x'</assert-eq>"),
        ("xs:float(1)", "<all-of><assert-type>xs:float</assert-type><assert-eq>1</assert-eq></all-of>"),
        ("1", r#"<any-of><assert-eq>2</assert-eq><not><error code="FORG0001"/></not></any-of>"#),
        (
            "xs:date('2024-01-01') lt xs:date('2024-01-02') and not(false())",
            "<assert-true/>",
        ),
    ];
    for (case, outcome) in right.iter().zip(outcomes(&right)) {
        assert_eq!(outcome, Outcome::Pass, "{case:?}");
    }

    let wrong = [
        ("1 + 2", "<assert-eq>4</assert-eq>"),
        ("1 + 2", r#"<error code="FOAR0001"/>"#),
        ("1 + 2", "<assert-empty/>"),
        ("1 + 2", "<assert-type>xs:double</assert-type>"),
        ("1 + 2", "<assert-true/>"),
        ("1 lt 2", "<assert-false/>"),
        ("0e0 * 1", "<assert-string-value>-0</assert-string-value>"),
        ("0.1e0 + 0.2e0", "<assert-eq>0.3e0</assert-eq>"),
        ("concat('a', ' ')", "<assert-string-value>a</assert-string-value>"),
        ("1 div 0", "<assert-eq>1</assert-eq>"),
        ("1 + 1", "<all-of><assert-eq>2</assert-eq><assert-eq>3</assert-eq></all-of>"),
        ("1 + 1", "<any-of><assert-eq>1</assert-eq><assert-eq>3</assert-eq></any-of>"),
        ("1 + 1", "<not><assert-eq>2</assert-eq></not>"),
    ];
    for (case, outcome) in wrong.iter().zip(outcomes(&wrong)) {
        assert!(matches!(outcome, Outcome::Fail { .. }), "{case:?}: {outcome:?}");
    }

    let untranslated = [
        ("1 to 3", "<assert-count>3</assert-count>"),
        ("(1, 2)", "<assert-eq>1</assert-eq>"),
        ("7 mod 2", "<assert-eq>1</assert-eq>"),
        ("reverse('a')", "<assert-eq>'a'</assert-eq>"),
        ("1 +", r#"<error code="XPST0003"/>"#),
        ("xs:byte('128')", r#"<error code="FORG0001"/>"#),
        ("$x", "<assert-eq>1</assert-eq>"),
    ];
    for (case, outcome) in untranslated.iter().zip(outcomes(&untranslated)) {
        assert!(matches!(outcome, Outcome::Untranslated(_)), "{case:?}: {outcome:?}");
    }
}

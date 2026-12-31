//! The W3C test suite for XPath and XQuery (QT3, `w3c/qt3tests`) as a test of the
//! engine's functions, operators and casts.
//!
//! SPARQL defines many of its functions by those of XPath: `REGEX` is `fn:matches`,
//! `xsd:string(1.0E7)` is a cast of XPath. The SPARQL tests of the W3C have a few cases
//! for each of them, this suite has hundreds. A test is an expression, such as
//! `xs:date("2008-01-31") lt xs:date("2008-02-01")`, and an assertion about its value.
//! [`run`] writes the expression in SPARQL, asks the engine, and compares. It asks with the
//! literals in the query and with the same terms in the data, and checks that a `FILTER`
//! with the expression agrees with its value.
//!
//! What SPARQL doesn't have is left out: sequences, other functions, XML documents.
//! [`Outcome::Untranslated`] says why. A test whose answer is an error expects that `?r`
//! stays unbound.
//!
//! Source: `scripts/fetch-xpath-tests.sh`, a pinned commit.

mod expected;
mod files;
mod translate;
mod xml;

use expected::Expected;
use oxrdf::{Literal, Term};
use sparq_core::Graph;
use std::path::Path;
use translate::{Constructors, Variables, Written};
use xml::Element;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    /// The query and the engine's answer.
    Fail { query: String, answer: String },
    /// What SPARQL doesn't have, or the suite's runner can't write.
    Untranslated(String),
}

/// One test of the suite.
#[derive(Debug, Clone)]
pub struct Case {
    /// The file, such as `fn/matches.xml`.
    pub file: String,
    pub name: String,
    pub xpath: String,
    pub outcome: Outcome,
}

/// Runs the tests in the clone of `w3c/qt3tests` at `root`.
pub fn run(root: &Path) -> Result<Vec<Case>, String> {
    let mut out = Vec::new();
    for file in files::FILES {
        let path = root.join(file);
        let xml = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        out.extend(run_file(file, &xml)?);
    }
    Ok(out)
}

/// Runs the tests of one file, a `test-set` element with this text.
pub fn run_file(file: &str, xml: &str) -> Result<Vec<Case>, String> {
    let set = xml::parse(xml).map_err(|e| format!("{file}: {e}"))?;
    let case = |test: &Element| {
        let xpath = test.named("test").next().map(|t| t.text.trim()).unwrap_or_default();
        Case {
            file: file.to_owned(),
            name: test.attribute("name").unwrap_or_default().to_owned(),
            xpath: xpath.to_owned(),
            outcome: match translated(&set, test, xpath) {
                Ok(translated) => check(&translated),
                Err(reason) => Outcome::Untranslated(reason),
            },
        }
    };
    Ok(set.named("test-case").map(case).collect())
}

struct Translated {
    /// The test with constructors as casts, and as literals where that differs. Both with
    /// the literals in the query, and with some or all in the data.
    queries: Vec<Written>,
    expected: Expected,
}

const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// The value of `?r` in the first answer.
fn ask(graph: &Graph, query: &str) -> Result<Option<Term>, String> {
    let result = sparq_engine::query(graph, &format!("{XSD}{query}")).map_err(|e| e.to_string())?;
    Ok(result.rows.into_iter().next().and_then(|row| row.into_iter().next().flatten()))
}

fn check(test: &Translated) -> Outcome {
    for query in &test.queries {
        if let Err((query, answer)) = check_query(query, &test.expected) {
            return Outcome::Fail { query, answer };
        }
    }
    Outcome::Pass
}

/// The query that has another answer than expected, with that answer.
fn check_query(query: &Written, expected: &Expected) -> Result<(), (String, String)> {
    let wrong = |text: &str, answer: String| {
        let data = if query.data.is_empty() { "" } else { "\n    " };
        (format!("{text}{data}{}", query.data.trim_end()), answer)
    };
    let graph = Graph::load_str(&format!("{XSD}{}", query.data), "turtle")
        .map_err(|e| wrong(&query.value, e))?;
    let empty = Graph::default();
    let constant = |q: &str| ask(&empty, q).ok().flatten();
    let shown = |t: &Option<Term>| t.as_ref().map_or("unbound".into(), Term::to_string);
    let value = ask(&graph, &query.value).map_err(|e| wrong(&query.value, e))?;
    if !expected.accepts(value.as_ref(), &constant) {
        return Err(wrong(&query.value, shown(&value)));
    }
    let is = value.and_then(|v| constant(&format!("SELECT (IF({v}, true, false) AS ?r) {{}}")));
    let is = is.map(|b| b == Literal::from(true).into());
    for (filter, wanted) in query.filters.iter().flatten().zip([true, false]) {
        let kept = ask(&graph, filter).map_err(|e| wrong(filter, e))?;
        if kept.is_some() != (is == Some(wanted)) {
            return Err(wrong(filter, shown(&kept)));
        }
    }
    Ok(())
}

fn translated(set: &Element, test: &Element, xpath: &str) -> Result<Translated, String> {
    let specification = dependencies(set, test)?;
    // A test for both languages has no `&`, which only XQuery resolves.
    let entities = !specification.contains("XP");
    let xpath = without_declarations(xpath);
    if xpath.is_empty() {
        return Err("a file with the expression".into());
    }
    let variables = variables(set, test);
    let result = test.named("result").next().and_then(|r| r.children.first());
    let expected = expected::read(result.ok_or("no result")?, &variables)?;
    let mut queries: Vec<Written> = Vec::new();
    for constructors in [Constructors::Casts, Constructors::Literals] {
        let query = translate::query(xpath, &variables, entities, constructors)?;
        // SPARQL returns a term as it stands, `"abc"^^xsd:date` too.
        if query.term && expected.allows_nothing() {
            continue;
        }
        // Which literals stand in the data: none, all, the first, all others.
        for stored in [0..0, 0..usize::MAX, 0..1, 1..usize::MAX] {
            let written = query.written(stored);
            if !queries.contains(&written) {
                queries.push(written);
            }
        }
    }
    if queries.is_empty() {
        return Err("an error that SPARQL only finds in an operation".into());
    }
    Ok(Translated { queries, expected })
}

/// The languages that the test is for, or what it needs and SPARQL doesn't have.
fn dependencies(set: &Element, test: &Element) -> Result<String, String> {
    let mut specification = String::new();
    for d in set.named("dependency").chain(test.named("dependency")) {
        let value = d.attribute("value").unwrap_or_default();
        let satisfied = d.attribute("satisfied") != Some("false");
        match d.attribute("type").unwrap_or_default() {
            "spec" => value.clone_into(&mut specification),
            // The engine reads literals as XSD 1.1 defines them.
            "xsd-version" if (value == "1.1") == satisfied => {}
            "feature" if value == "higherOrderFunctions" => {}
            "xml-version" | "unicode-version" | "language" | "default-language" | "limits" => {}
            kind => return Err(format!("{kind} {value}")),
        }
    }
    Ok(specification)
}

/// The expression after `declare variable $x external;`.
fn without_declarations(mut xpath: &str) -> &str {
    while xpath.starts_with("declare variable") {
        match xpath.split_once("external;") {
            Some((_, rest)) => xpath = rest.trim_start(),
            None => break,
        }
    }
    xpath
}

/// The external variables of the test's environment, as far as SPARQL can write them.
fn variables(set: &Element, test: &Element) -> Variables {
    let mut out = Variables::new();
    for used in test.named("environment") {
        let environment = match used.attribute("ref") {
            Some(name) => {
                match set.named("environment").find(|e| e.attribute("name") == Some(name)) {
                    Some(environment) => environment,
                    None => continue,
                }
            }
            None => used,
        };
        for param in environment.named("param") {
            if let (Some(name), Some(select)) = (param.attribute("name"), param.attribute("select")) {
                let value =
                    translate::expression(select, &Variables::new(), false, Constructors::Casts);
                if let Ok(value) = value {
                    out.push((name.to_owned(), value));
                }
            }
        }
    }
    out
}

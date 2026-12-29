//! Compares a validation report with the one a manifest entry expects.
//!
//! `sh:conforms` must match, and the results must correspond one to one. A pair
//! corresponds when every property the expected result states agrees. A result path
//! or value the expected result leaves out must also be absent from the actual one.
//! Blank nodes match any blank node, having no identity across graphs.

use super::manifest::{Entry, MF, SH};
use super::Outcome;
use oxrdf::Term;
use sparq_shacl::view::GraphView;
use sparq_shacl::{Path, ValidationReport, ValidationResult};

/// `compare_source_constraint` is each suite's choice, because only `sh:sparql`
/// results carry an `sh:sourceConstraint`.
pub fn compare_report(
    entry: &Entry,
    report: &ValidationReport,
    compare_source_constraint: bool,
) -> Result<Outcome, String> {
    let view = entry.view;
    let node = entry.object(MF, "result")?;
    let conforms = matches!(
        view.object(&node, &format!("{SH}conforms")),
        Some(Term::Literal(l)) if l.value() == "true"
    );
    let got = summarize(&report.results);
    if conforms != report.conforms {
        return Ok(Outcome::Fail(format!(
            "conforms: expected {conforms}, got {} ({} results: {got})",
            report.conforms,
            report.results.len(),
        )));
    }
    let expected: Vec<Expected> = view
        .objects(&node, &format!("{SH}result"))
        .iter()
        .map(|r| Expected::parse(view, r, compare_source_constraint))
        .collect::<Result<_, _>>()?;
    if expected.len() != report.results.len() {
        return Ok(Outcome::Fail(format!(
            "result count: expected {}, got {}: {got}",
            expected.len(),
            report.results.len(),
        )));
    }
    let mut used = vec![false; expected.len()];
    Ok(if corresponds(&expected, &report.results, &mut used) {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("results do not correspond: got {got}"))
    })
}

fn summarize(results: &[ValidationResult]) -> String {
    let or_dash = |s: Option<String>| s.unwrap_or_else(|| "-".into());
    results
        .iter()
        .map(|r| {
            format!(
                "[focus {} comp {} value {} path {}]",
                r.focus_node,
                r.source_component.rsplit('#').next().unwrap_or(""),
                or_dash(r.value.as_ref().map(Term::to_string)),
                or_dash(r.path.as_ref().map(Path::to_turtle)),
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

struct Expected {
    focus: Option<Term>,
    path: Option<Path>,
    value: Option<Term>,
    severity: Option<String>,
    component: Option<String>,
    source_shape: Option<Term>,
    source_constraint: Option<Term>,
    messages: Vec<Term>,
}

impl Expected {
    fn parse(view: &GraphView, node: &Term, source_constraint: bool) -> Result<Self, String> {
        let object = |local: &str| view.object(node, &format!("{SH}{local}"));
        let named = |local: &str| match object(local) {
            Some(Term::NamedNode(n)) => Some(n.into_string()),
            _ => None,
        };
        Ok(Expected {
            focus: object("focusNode"),
            path: object("resultPath")
                .map(|t| Path::parse(view, &t).map_err(|e| format!("expected path: {e}")))
                .transpose()?,
            value: object("value"),
            severity: named("resultSeverity"),
            component: named("sourceConstraintComponent"),
            source_shape: object("sourceShape"),
            source_constraint: object("sourceConstraint").filter(|_| source_constraint),
            messages: view.objects(node, &format!("{SH}resultMessage")),
        })
    }

    fn matches(&self, actual: &ValidationResult) -> bool {
        let term = |expected: &Option<Term>, actual: Option<&Term>| {
            expected
                .as_ref()
                .is_none_or(|e| actual.is_some_and(|a| term_matches(e, a)))
        };
        let messages = actual.effective_messages();
        self.path == actual.path
            && self.value.is_some() == actual.value.is_some()
            && term(&self.value, actual.value.as_ref())
            && term(&self.focus, Some(&actual.focus_node))
            && term(&self.source_shape, Some(&actual.source_shape))
            && term(&self.source_constraint, actual.source_constraint.as_ref())
            && self.severity.as_ref().is_none_or(|s| *s == actual.severity)
            && self
                .component
                .as_ref()
                .is_none_or(|c| *c == actual.source_component)
            && self.messages.iter().all(|m| messages.contains(m))
    }
}

fn term_matches(expected: &Term, actual: &Term) -> bool {
    matches!((expected, actual), (Term::BlankNode(_), Term::BlankNode(_))) || expected == actual
}

/// Backtracks for a perfect matching. The two sides have equal lengths.
fn corresponds(expected: &[Expected], actual: &[ValidationResult], used: &mut [bool]) -> bool {
    let Some((first, rest)) = expected.split_first() else {
        return true;
    };
    for (i, candidate) in actual.iter().enumerate() {
        if !used[i] && first.matches(candidate) {
            used[i] = true;
            if corresponds(rest, actual, used) {
                return true;
            }
            used[i] = false;
        }
    }
    false
}

//! Tables of operations and values, and the test functions they become.
//!
//! A [`Section`] is one test function: every operation on every row. What an operation returns
//! is its kind `K`, which reads the engine's answer and says what the circuit has to return.

use super::{oracle_term, Counts, Faults, XSD};
use sparq_core::Graph;
use std::fmt::Write as FmtWrite;

/// A value that both sides can write.
pub(super) trait Operand: Copy {
    fn sparql(self) -> String;
    /// The Noir expression that makes the value from inputs of the circuit.
    fn noir(self) -> String;
    /// The number of bytes of a string with its padding, and without.
    fn lengths(self) -> (usize, usize) {
        (0, 0)
    }
}

/// One assertion about an answer. `read` is Noir and has `{}` where the answer goes.
#[derive(Debug, PartialEq)]
pub(super) struct Check {
    pub(super) read: String,
    pub(super) right: String,
    pub(super) wrong: String,
}

impl Check {
    pub(super) fn integer(read: &str, right: i128) -> Self {
        Check { read: read.into(), right: right.to_string(), wrong: (right ^ 1).to_string() }
    }

    pub(super) fn boolean(read: &str, right: bool) -> Self {
        Check { read: read.into(), right: right.to_string(), wrong: (!right).to_string() }
    }
}

pub(super) trait Kind<V>: Copy {
    /// Asks the engine for the answer to `expr`.
    fn checks(self, g: &Graph, expr: &str, row: (V, V)) -> Vec<Check>;
}

/// A function of `noir_XPath` and the SPARQL expression for it, over `{a}` and `{b}`. In the
/// Noir call `{N}` and `{M}` are the padded lengths of two strings, `{la}` and `{lb}` the real
/// ones.
pub(super) struct Operation<K> {
    pub(super) noir: &'static str,
    pub(super) sparql: &'static str,
    pub(super) kind: K,
}

pub(super) const fn op<K: Copy>(noir: &'static str, sparql: &'static str, kind: K) -> Operation<K> {
    Operation { noir, sparql, kind }
}

/// One generated test function: every operation on every row.
pub(super) struct Section<V: 'static, K: 'static> {
    /// Names the test function and its variables.
    pub(super) name: &'static str,
    pub(super) title: &'static str,
    pub(super) operations: &'static [Operation<K>],
    pub(super) rows: &'static [(V, V)],
    /// Every row in the other order too.
    pub(super) both: bool,
}

/// What `noir_XPath` answers wrongly, with its answer. If it agrees some day, the test
/// `known_differences` fails: then the row belongs into its [`Section`].
pub(super) struct Difference<V: 'static, K> {
    pub(super) reason: &'static str,
    pub(super) operation: Operation<K>,
    pub(super) row: (V, V),
    /// The answer of the circuit, one for each [`Check`].
    pub(super) noir: &'static [&'static str],
}

fn place(template: &str, a: &str, b: &str) -> String {
    template.replace("{a}", a).replace("{b}", b)
}

/// The engine's answer in text for a comment, and as assertions.
fn answer<V: Operand, K: Kind<V>>(g: &Graph, operation: &Operation<K>, (a, b): (V, V)) -> (String, Vec<Check>) {
    let expr = place(operation.sparql, &a.sparql(), &b.sparql());
    let shown = oracle_term(g, &expr).map_or("error".into(), |term| {
        term.replace(&format!("^^<{XSD}"), "^^xsd:").replace('>', "")
    });
    let checks = operation.kind.checks(g, &expr, (a, b));
    (format!("{expr} -> {shown}"), checks)
}

/// Writes a call on one row and the assertions about its answer. `n` makes its names unique.
fn call<V: Operand>(
    (out, c, f): (&mut String, &mut Counts, &mut Faults),
    (test_fn, name, n): (&str, &str, usize),
    noir: &str,
    (a, b): ((&str, V), (&str, V)),
    checks: &[Check],
) {
    let result = format!("{name}_{n}");
    let ((n_padded, n_real), (m_padded, m_real)) = (a.1.lengths(), b.1.lengths());
    let noir = place(noir, a.0, b.0)
        .replace("{N}", &n_padded.to_string())
        .replace("{M}", &m_padded.to_string())
        .replace("{la}", &super::input(n_real))
        .replace("{lb}", &super::input(m_real));
    writeln!(out, "    let {result} = {noir};").unwrap();
    for Check { read, right, wrong } in checks {
        let read = read.replace("{}", &result);
        let line = format!("    assert({read} == {right});");
        f.offer(test_fn, &line, format!("    assert({read} == {wrong});"));
        writeln!(out, "{line}").unwrap();
        c.assertions += 1;
    }
}

pub(super) fn sections<V: Operand, K: Kind<V>>(
    (out, g, c, f): (&mut String, &Graph, &mut Counts, &mut Faults),
    sections: &[Section<V, K>],
) {
    for section in sections {
        let test_fn = format!("differential_oracle_{}", section.name);
        writeln!(out, "/// {}", section.title).unwrap();
        writeln!(out, "#[test]").unwrap();
        writeln!(out, "fn {test_fn}() {{").unwrap();
        let second = section.both || section.operations.iter().any(|operation| operation.noir.contains("{b}"));
        let mut n = 0;
        for (row, &(a, b)) in section.rows.iter().enumerate() {
            let names = (format!("a{row}"), format!("b{row}"));
            writeln!(out, "    let {} = {};", names.0, a.noir()).unwrap();
            if second {
                writeln!(out, "    let {} = {};", names.1, b.noir()).unwrap();
            }
            let orders = [((names.0.as_str(), a), (names.1.as_str(), b)), ((names.1.as_str(), b), (names.0.as_str(), a))];
            for (x, y) in orders.into_iter().take(1 + usize::from(section.both)) {
                for operation in section.operations {
                    let (shown, checks) = answer(g, operation, (x.1, y.1));
                    writeln!(out, "    // {shown}").unwrap();
                    let at = (test_fn.as_str(), section.name, n);
                    call((&mut *out, &mut *c, &mut *f), at, operation.noir, (x, y), &checks);
                    n += 1;
                }
            }
        }
        writeln!(out, "}}\n").unwrap();
    }
}

pub(super) const KNOWN_DIFFERENCES: &str = "known_differences";

/// Writes `differences` into the test function `known_differences`. `prefix` keeps the names of
/// two lists apart.
pub(super) fn differences<V: Operand, K: Kind<V>>(
    (out, g, c, f): (&mut String, &Graph, &mut Counts, &mut Faults),
    prefix: &str,
    differences: &[Difference<V, K>],
) {
    for (n, difference) in differences.iter().enumerate() {
        let (a, b) = difference.row;
        let (shown, mut checks) = answer(g, &difference.operation, difference.row);
        assert_eq!(checks.len(), difference.noir.len(), "{shown}: one answer for each assertion");
        let right = checks.iter().map(|check| check.right.clone()).collect::<Vec<_>>();
        assert_ne!(right, difference.noir, "{shown}: no difference");
        for (check, noir) in checks.iter_mut().zip(difference.noir) {
            if check.right != *noir {
                // The engine's answer is the wrong one here.
                check.wrong = std::mem::replace(&mut check.right, (*noir).to_string());
            }
        }
        writeln!(out, "    // {}\n    // {shown}", difference.reason).unwrap();
        let names = (format!("{prefix}_a{n}"), format!("{prefix}_b{n}"));
        writeln!(out, "    let {} = {};", names.0, a.noir()).unwrap();
        if difference.operation.noir.contains("{b}") {
            writeln!(out, "    let {} = {};", names.1, b.noir()).unwrap();
        }
        let at = (KNOWN_DIFFERENCES, prefix, n);
        let operands = ((names.0.as_str(), a), (names.1.as_str(), b));
        call((&mut *out, &mut *c, &mut *f), at, difference.operation.noir, operands, &checks);
    }
}

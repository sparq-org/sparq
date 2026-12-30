//! Live programs for comparisons, truth values, and numbers and instants
//! outside a range. Each program accepts the honest witness and refuses the
//! answer of a different reading.
#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use fixture_support::{assert_execution_refused, dataset, Workspace};
use oxrdf::{Literal, NamedNode, Term};
use sparq_zk_compose::driver::{DriverError, ProgramProver};
use sparq_zk_query::{
    capacity::Bounds,
    codegen::generate_suite_fixture,
    credential::{Credential, SuiteEncoder},
    interp::{evaluate, Cell, EncodeTerm, ResultValue, Trace},
    lower::lower,
    plan::{Plan, Var},
    witness::prover_toml_suite_fixture,
};

const MAX: &str = "170141183460469231731687303715884105727";
const FAR: &str = "999999999999-01-01";

struct Program {
    query: String,
    plan: Plan,
    prover: ProgramProver,
    _workspace: Workspace,
}

fn typed(value: &str, datatype: &str) -> Term {
    let datatype = NamedNode::new_unchecked(format!("http://www.w3.org/2001/XMLSchema#{datatype}"));
    Literal::new_typed_literal(value, datatype).into()
}

fn data(objects: &[&Term]) -> String {
    let triple = |(i, o)| format!("<urn:s{i}> <urn:p> {o} .\n");
    objects.iter().enumerate().map(triple).collect()
}

/// A released row has no comparison keys.
fn released(mut cell: Cell) -> Cell {
    cell.key_class = 0;
    cell.key = [0; 32];
    cell
}

/// Replace every occurrence of one cell in the tables and in the answer.
fn replace(trace: &mut Trace, from: Cell, to: Cell) {
    let ResultValue::Select { rows, .. } = &mut trace.result else {
        panic!("SELECT program")
    };
    let tables = trace.tables.iter_mut().map(|t| (&mut t.rows, to));
    let mut found = false;
    for (rows, to) in tables.chain([(rows, released(to))]) {
        for cell in rows.iter_mut().flat_map(|row| row.iter_mut()) {
            if cell.bound && cell.same_term(from) {
                *cell = to;
                found = true;
            }
        }
    }
    assert!(found, "the trace has no such term");
}

impl Program {
    fn new(query: &str) -> Self {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 2,
            rows_per_table: 2,
        };
        let plan = lower(query, bounds).unwrap();
        let package = generate_suite_fixture(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        Self {
            query: query.into(),
            plan,
            prover,
            _workspace: workspace,
        }
    }

    fn trace(&self, objects: &[&Term]) -> (Credential, Trace) {
        let rdf = data(objects);
        let credential = authenticated::sign(&rdf, 0);
        let mut trace = evaluate(&self.plan, &[credential.cells(0).unwrap()], &SuiteEncoder)
            .unwrap_or_else(|e| panic!("{}: {e}\n{rdf}", self.query));
        let terms = dataset(&rdf).1;
        trace.release(&self.plan, &terms, &SuiteEncoder).unwrap();
        (credential, trace)
    }

    fn input(&self, credential: &Credential, trace: &Trace) -> String {
        prover_toml_suite_fixture(
            &self.plan,
            std::slice::from_ref(credential),
            trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap()
    }

    /// The honest witness is accepted. The same witness with another value
    /// in place of a computed one is refused.
    fn exact(&self, objects: &[&Term], value: &Term, other: &Term) {
        let (credential, mut trace) = self.trace(objects);
        self.prover
            .execute(&self.input(&credential, &trace), "honest")
            .unwrap_or_else(|e| panic!("{}: {e}", self.query));
        let cell = |term| SuiteEncoder.encode(term).unwrap();
        replace(&mut trace, cell(value), cell(other));
        let altered = self.input(&credential, &trace);
        let error = self.prover.execute(&altered, "altered").unwrap_err();
        assert!(
            matches!(&error, DriverError::Tool { tool, stderr }
                if tool == "nargo execute" && !stderr.is_empty()),
            "{error}"
        );
    }

    /// The BIND of `?r` gives a boolean or, for an error, no value. Neither of
    /// the two other results is accepted. A query must not select the operands
    /// too, since the verifier then evaluates the BIND itself.
    fn reads(&self, objects: &[&Term], expected: Option<bool>) {
        let (credential, trace) = self.trace(objects);
        let cell = |value: Option<bool>| {
            let term = |v: bool| SuiteEncoder.encode(&Literal::from(v).into()).unwrap();
            value.map_or(Cell::default(), term)
        };
        for result in [expected, None, Some(true), Some(false)] {
            let mut trace = trace.clone();
            let mut found = false;
            let nodes = self.plan.nodes().iter().map(|n| &n.output.variables);
            let names = self.plan.variable_names();
            let column = |v: &[Var]| v.iter().position(|&v| names[v as usize] == "r");
            let tables = trace.tables.iter_mut().zip(nodes);
            let tables = tables.map(|(t, v)| (&mut t.rows, column(v), cell(result)));
            let ResultValue::Select { variables, rows } = &mut trace.result else {
                panic!("SELECT program")
            };
            let answer = variables.iter().position(|v| v == "r");
            let answer = [(rows, answer, released(cell(result)))];
            for (rows, column, value) in tables.chain(answer) {
                let Some(column) = column else { continue };
                for row in rows {
                    let same = row[column].same_term(cell(expected));
                    assert!(same, "{} {objects:?} {expected:?}", self.query);
                    row[column] = value;
                    found = true;
                }
            }
            assert!(found, "no result");
            let input = self.input(&credential, &trace);
            let run = self.prover.execute(&input, "result");
            assert_eq!(
                run.is_ok(),
                result == expected,
                "{} {objects:?} {result:?}: {:?}",
                self.query,
                run.err()
            );
        }
    }

    /// The honest witness is accepted. The rows that the query gives the other
    /// objects are refused with the actual ones in their place.
    fn separates(&self, actual: &[&Term], other: &[&Term]) {
        let (credential, honest) = self.trace(actual);
        self.prover
            .execute(&self.input(&credential, &honest), "honest")
            .unwrap_or_else(|e| panic!("{} {actual:?}: {e}", self.query));
        let (_, mut trace) = self.trace(other);
        for (from, to) in other.iter().zip(actual).filter(|(a, b)| a != b) {
            let cell = |term| SuiteEncoder.encode(term).unwrap();
            replace(&mut trace, cell(from), cell(to));
        }
        assert_ne!(trace.result, honest.result, "{}", self.query);
        let altered = self.input(&credential, &trace);
        assert_execution_refused(&self.prover, &altered, "altered", "");
    }

    /// A witness cannot answer as if an unsupported value were malformed.
    fn refuses(&self, valid: &Term, malformed: &Term, other: &[&Term], diagnostic: &str) {
        let objects = |first| [&[first], other].concat();
        let (_, mut trace) = self.trace(&objects(malformed));
        let rdf = data(&objects(valid));
        let credential = authenticated::sign(&rdf, 0);
        let cells = credential.cells(0).unwrap();
        assert!(matches!(
            evaluate(&self.plan, std::slice::from_ref(&cells), &SuiteEncoder),
            Err(sparq_zk_query::Error::Capacity(_) | sparq_zk_query::Error::Unsupported(_))
        ));
        let cell = |term| SuiteEncoder.encode(term).unwrap();
        let actual = cells
            .quads
            .iter()
            .flatten()
            .find(|c| c.same_term(cell(valid)))
            .unwrap();
        replace(&mut trace, cell(malformed), *actual);
        let input = self.input(&credential, &trace);
        assert_execution_refused(&self.prover, &input, "forged", diagnostic);
    }
}

fn text(value: &str) -> Term {
    Literal::new_simple_literal(value).into()
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn different_kinds_of_values_differ() {
    let Some(gate) = support::gate("different_kinds_of_values_differ", &["nargo", "bb"]) else {
        return;
    };
    let program = Program::new("SELECT ?r { ?s <urn:p> ?x BIND(?x != \"abc\" AS ?r) }");
    program.reads(&[&typed("1", "integer")], Some(true));
    program.reads(&[&text("abc")], Some(false));
    // A literal without a value differs only from itself.
    program.reads(&[&typed("x", "integer")], None);
    // No credential of this suite holds such a string, but a query can.
    let program = Program::new(
        r#"SELECT ?r { ?s <urn:p> ?x VALUES ?y { "ab\uFFFE" } BIND(?y != "abc" AS ?r) }"#,
    );
    program.reads(&[&text("a")], None);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn a_missing_timezone_is_utc() {
    let Some(gate) = support::gate("a_missing_timezone_is_utc", &["nargo", "bb"]) else {
        return;
    };
    let program = Program::new(
        "SELECT ?r { ?s <urn:p> ?x BIND(?x >= \"2024-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> AS ?r) }",
    );
    program.reads(&[&typed("2024-01-01T00:00:00", "dateTime")], Some(true));
    program.reads(&[&typed("2023-12-31T23:59:59", "dateTime")], Some(false));
    program.reads(&[&typed("2024-01-01", "date")], None);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn columns_compare_by_the_operator_table() {
    let Some(gate) = support::gate("columns_compare_by_the_operator_table", &["nargo", "bb"])
    else {
        return;
    };
    let program =
        Program::new("SELECT ?r { <urn:s0> <urn:p> ?x . <urn:s1> <urn:p> ?y BIND(?x < ?y AS ?r) }");
    program.reads(
        &[
            &typed("2024-01-01T00:00:00", "dateTime"),
            &typed("2024-01-01T00:00:00.0001Z", "dateTime"),
        ],
        Some(true),
    );
    program.reads(&[&text("b"), &text("a")], Some(false));
    program.reads(&[&typed("1", "integer"), &text("a")], None);
    for query in [
        r#"SELECT ?r { ?s <urn:p> ?x VALUES ?y { "b\u0000" } BIND(?x < ?y AS ?r) }"#,
        r#"SELECT ?r { ?s <urn:p> ?x BIND(?x < "b\u0000" AS ?r) }"#,
    ] {
        Program::new(query).reads(&[&text("a")], None);
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn an_optional_condition_compares_by_the_operator_table() {
    let Some(gate) = support::gate(
        "an_optional_condition_compares_by_the_operator_table",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let program = Program::new(
        "SELECT ?x ?y { <urn:s0> <urn:p> ?x OPTIONAL { <urn:s1> <urn:p> ?y FILTER(?x != \"b\") } }",
    );
    let y = text("y");
    program.separates(&[&typed("1", "integer"), &y], &[&typed("x", "integer"), &y]);
    // The left side of the OPTIONAL holds a string without a value.
    let query = |x: &str| {
        Program::new(&format!(
            "SELECT ?x ?y {{ VALUES ?x {{ \"{x}\" }} OPTIONAL {{ ?s <urn:p> ?y FILTER(?x != \"b\") }} }}"
        ))
    };
    let cases = [("a", "a", true), (r"a\uFFFE", "a\u{fffe}", false)].map(|(name, x, kept)| {
        let program = query(name);
        let (credential, trace) = program.trace(&[&y]);
        let ResultValue::Select { rows, .. } = &trace.result else {
            panic!("SELECT program")
        };
        assert_eq!((rows.len(), rows[0][1].bound), (1, kept), "{name}");
        let input = program.input(&credential, &trace);
        program.prover.execute(&input, "honest").unwrap();
        (
            program,
            credential,
            trace,
            SuiteEncoder.encode(&text(x)).unwrap(),
        )
    });
    // Neither program accepts the row of the other one.
    for (own, other) in [(0, 1), (1, 0)] {
        let (program, credential, _, x) = &cases[own];
        let (_, _, trace, from) = &cases[other];
        let mut trace = trace.clone();
        replace(&mut trace, *from, *x);
        let altered = program.input(credential, &trace);
        assert_execution_refused(&program.prover, &altered, "altered", "");
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn only_some_literals_have_a_truth_value() {
    let Some(gate) = support::gate("only_some_literals_have_a_truth_value", &["nargo", "bb"])
    else {
        return;
    };
    let program = Program::new("SELECT ?r { ?s <urn:p> ?x BIND(!(?x && true) AS ?r) }");
    program.reads(&[&text("a")], Some(false));
    program.reads(&[&typed("x", "boolean")], None);
    let small = typed("0.0000000000000000001", "decimal");
    program.reads(&[&small], Some(false));
    let program = Program::new(
        r#"SELECT ?r { ?s <urn:p> ?x VALUES ?y { "\uFFFF" } BIND(!(?y && true) AS ?r) }"#,
    );
    program.reads(&[&text("a")], None);
    // The condition of OPTIONAL reads the comparison key alone.
    let program = Program::new(
        "SELECT ?x ?y { <urn:s0> <urn:p> ?x OPTIONAL { <urn:s1> <urn:p> ?y FILTER(?x) } }",
    );
    program.refuses(
        &small,
        &typed("0.000000000000000000x", "decimal"),
        &[&text("y")],
        "effective Boolean value without a key",
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn integer_arithmetic_is_exact_or_refused() {
    let Some(gate) = support::gate("integer_arithmetic_is_exact_or_refused", &["nargo", "bb"])
    else {
        return;
    };
    let program =
        Program::new("SELECT ?x ?r { ?s <urn:p> ?x BIND(?x + 9223372036854775807 AS ?r) }");
    program.exact(
        &[&typed("5", "integer")],
        &typed("9223372036854775812", "integer"),
        &typed("9.223372036854776E18", "double"),
    );
    program.refuses(
        &typed(MAX, "integer"),
        &typed(&MAX.replace('7', "x"), "integer"),
        &[],
        "exact number range",
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn integer_totals_are_exact_or_refused() {
    let Some(gate) = support::gate("integer_totals_are_exact_or_refused", &["nargo", "bb"]) else {
        return;
    };
    let program = Program::new("SELECT (SUM(?x) AS ?t) { ?s <urn:p> ?x }");
    let near = typed("9223372036854775807", "integer");
    program.exact(
        &[&near, &near],
        &typed("18446744073709551614", "integer"),
        &typed("1.8446744073709552E19", "double"),
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn casts_to_integer_are_exact_or_refused() {
    let Some(gate) = support::gate("casts_to_integer_are_exact_or_refused", &["nargo", "bb"])
    else {
        return;
    };
    let program = Program::new(
        "SELECT ?x ?r { ?s <urn:p> ?x BIND(<http://www.w3.org/2001/XMLSchema#integer>(?x) AS ?r) }",
    );
    program.exact(
        &[&typed("1E19", "double")],
        &typed("10000000000000000000", "integer"),
        &typed("9223372036854775807", "integer"),
    );
    program.refuses(
        &typed("1E39", "double"),
        &typed("1x39", "double"),
        &[],
        "exact number range",
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn a_date_outside_the_timeline_cannot_fail_a_comparison() {
    let Some(gate) = support::gate(
        "a_date_outside_the_timeline_cannot_fail_a_comparison",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let program = Program::new(
        "SELECT ?r { ?s <urn:p> ?x BIND(?x > \"2024-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> AS ?r) }",
    );
    program.exact(
        &[&typed("123456-01-01", "date")],
        &typed("true", "boolean"),
        &typed("false", "boolean"),
    );
    program.refuses(
        &typed(FAR, "date"),
        &typed(&FAR.replace("01-01", "13-01"), "date"),
        &[],
        "calendar range",
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn a_date_outside_the_timeline_has_no_position() {
    let Some(gate) = support::gate(
        "a_date_outside_the_timeline_has_no_position",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let program = Program::new("SELECT ?x { ?s <urn:p> ?x } ORDER BY ?x LIMIT 1");
    let near = typed("2024-01-01", "date");
    let (credential, trace) = program.trace(&[&typed("-0044-03-15", "date"), &near]);
    program
        .prover
        .execute(&program.input(&credential, &trace), "honest")
        .unwrap();
    // No witness exists for such a date. A core test covers the circuit's rule.
    let far = authenticated::sign(&data(&[&typed(FAR, "date"), &near]), 0);
    let far = evaluate(&program.plan, &[far.cells(0).unwrap()], &SuiteEncoder);
    assert!(matches!(far, Err(sparq_zk_query::Error::Capacity(_))));
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn quotients_are_canonical_or_refused() {
    let Some(gate) = support::gate("quotients_are_canonical_or_refused", &["nargo", "bb"]) else {
        return;
    };
    let program = Program::new("SELECT ?r { ?s <urn:p> ?x BIND(?x / 3 AS ?r) }");
    for (value, datatype, result, other) in [
        ("6", "integer", "2.0", "2"),
        (
            "-10",
            "integer",
            "-3.333333333333333333",
            "-3.333333333333333334",
        ),
        ("3e3", "double", "1.0E3", "1000"),
    ] {
        let of = if datatype == "integer" {
            "decimal"
        } else {
            datatype
        };
        program.exact(
            &[&typed(value, datatype)],
            &typed(result, of),
            &typed(other, of),
        );
    }
    // The quotient has 18 fractional digits.
    let large = "1000000000000000000000";
    program.refuses(
        &typed(large, "integer"),
        &typed(&large.replace('1', "x"), "integer"),
        &[],
        "exact number range",
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn casts_read_the_exact_value_of_their_sources() {
    let Some(gate) = support::gate(
        "casts_read_the_exact_value_of_their_sources",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let cast = |name| format!("BIND(<http://www.w3.org/2001/XMLSchema#{name}>(?x) AS ?{name})");
    let program = Program::new(&format!(
        "SELECT ?decimal ?float ?string {{ ?s <urn:p> ?x {} {} {} }}",
        cast("decimal"),
        cast("float"),
        cast("string")
    ));
    let float = typed("1.1", "float");
    program.exact(
        &[&float],
        &typed("1.10000002384185791", "decimal"),
        &typed("1.1", "decimal"),
    );
    // A tie between two floats goes to the even one.
    let tie = typed("1.000000059604644775390625", "double");
    program.exact(
        &[&tie],
        &typed("1.0E0", "float"),
        &typed("1.0000001E0", "float"),
    );
    program.exact(
        &[&typed("1e6", "double")],
        &Literal::new_simple_literal("1.0E6").into(),
        &Literal::new_simple_literal("1000000").into(),
    );
    // A date and an invalid number have no cast.
    let string: Term = Literal::new_simple_literal("5").into();
    program.separates(&[&typed("2024-02-28", "date")], &[&string]);
    program.separates(&[&typed(" 5", "integer")], &[&typed("5", "integer")]);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn calendar_functions_read_a_date_time() {
    let Some(gate) = support::gate("calendar_functions_read_a_date_time", &["nargo", "bb"]) else {
        return;
    };
    let program =
        Program::new("SELECT ?d ?s { ?a <urn:p> ?x BIND(DAY(?x) AS ?d) BIND(SECONDS(?x) AS ?s) }");
    let midnight = typed("2024-02-28T24:00:00Z", "dateTime");
    program.exact(
        &[&midnight],
        &typed("29", "integer"),
        &typed("28", "integer"),
    );
    program.exact(
        &[&midnight],
        &typed("0.0", "decimal"),
        &typed("0", "decimal"),
    );
    // 24:00:00.1 is not a time.
    program.separates(
        &[&typed("2024-02-28T24:00:00.1Z", "dateTime")],
        &[&typed("2024-02-28T00:00:00.1Z", "dateTime")],
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn string_functions_have_the_errors_of_sparql() {
    let Some(gate) = support::gate(
        "string_functions_have_the_errors_of_sparql",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // A datatype of language-tagged strings, and a pattern that matches the
    // empty string.
    for call in [
        "STRDT(?x, <http://www.w3.org/1999/02/22-rdf-syntax-ns#langString>)",
        "REPLACE(?x, \"z*\", \"-\")",
    ] {
        let program = Program::new(&format!(
            "SELECT ?r {{ ?s <urn:p> ?x BIND({call} AS ?e) BIND(BOUND(?e) AS ?r) }}"
        ));
        program.reads(&[&Literal::new_simple_literal("a").into()], Some(false));
    }
    // A string has a length even when XSD does not allow its characters.
    let program = Program::new(
        r#"SELECT ?n { ?s <urn:p> ?x VALUES ?y { "a\uFFFE" } BIND(STRLEN(?y) AS ?n) }"#,
    );
    program.exact(
        &[&text("a")],
        &typed("2", "integer"),
        &typed("1", "integer"),
    );
    support::complete(gate);
}

/// Every length that a mapping can have, the two forms of a final sigma, and
/// the only format characters above the second plane.
#[test]
#[ignore = "requires the pinned native query toolchain"]
fn case_functions_map_every_kind_of_character() {
    let Some(gate) = support::gate(
        "case_functions_map_every_kind_of_character",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let program =
        Program::new("SELECT ?l ?u { ?a <urn:p> ?x BIND(LCASE(?x) AS ?l) BIND(UCASE(?x) AS ?u) }");
    let texts = [
        "ΑΣ ΑΣΑ Σ ΑΣ\u{301}.Α ΑΣ".to_owned(),
        "Straße ŉ ΐ İ ǅ ﬃ 𐐀𐐨 aB".to_owned(),
        "A\u{e0001}Σ B\u{e0100}Σ\u{e0020}c 𠀀Σ \u{10fffd}".to_owned(),
        String::new(),
        // The longest result.
        "ΐ".repeat(32),
        "Ⱥ".repeat(32),
    ];
    for pair in texts.chunks(2) {
        let objects = [text(&pair[0]), text(&pair[1])];
        let (credential, trace) = program.trace(&[&objects[0], &objects[1]]);
        let ResultValue::Select { rows, .. } = &trace.result else {
            panic!("SELECT program")
        };
        for text in pair {
            let cell = |s: String| SuiteEncoder.encode(&Literal::from(s).into()).unwrap();
            let expected = [cell(text.to_lowercase()), cell(text.to_uppercase())];
            let row = |row: &Vec<Cell>| row.iter().zip(expected).all(|(a, b)| a.same_term(b));
            assert!(rows.iter().any(row), "{text}");
        }
        program
            .prover
            .execute(&program.input(&credential, &trace), "honest")
            .unwrap_or_else(|e| panic!("{pair:?}: {e}"));
    }
    program.exact(&[&text("aΣ")], &text("aς"), &text("aσ"));
    program.exact(&[&text("ßa")], &text("SSA"), &text("SA"));
    support::complete(gate);
}

/// A group with a member that is no string has no concatenation. The holder
/// cannot reach that answer by a false claim of the datatype of a string.
#[test]
#[ignore = "requires the pinned native query toolchain"]
fn a_string_member_cannot_be_claimed_to_be_no_string() {
    let Some(gate) = support::gate(
        "a_string_member_cannot_be_claimed_to_be_no_string",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let program = Program::new("SELECT (GROUP_CONCAT(?x) AS ?r) { ?s <urn:p> ?x }");
    // The members of each group keep the order of their lexical forms.
    let french = Literal::new_language_tagged_literal("b", "fr").unwrap();
    program.exact(&[&french.into(), &text("a")], &text("a b"), &text("b a"));
    for (a, b) in [("2", "10"), ("b", "10"), ("", "10")] {
        program.reads(&[&text(a), &typed(b, "integer")], None);
    }
    program.reads(
        &[&text("a"), &NamedNode::new_unchecked("urn:a").into()],
        None,
    );

    let objects = [text("a"), text("b")];
    let (credential, mut trace) = program.trace(&objects.each_ref());
    let mut input = program.input(&credential, &trace);
    program.prover.execute(&input, "honest").unwrap();
    let joined = SuiteEncoder.encode(&text("a b")).unwrap();
    replace(&mut trace, joined, Cell::default());
    for object in &objects {
        let from = SuiteEncoder.encode(object).unwrap();
        let mut to = trace
            .tables
            .iter()
            .flat_map(|t| t.rows.iter().flatten())
            .find(|c| c.bound && c.same_term(from))
            .copied()
            .unwrap();
        let claimed = |word: [u8; 32]| {
            let digits: String = word.iter().map(|b| format!("{b:02x}")).collect();
            format!("0x{digits}")
        };
        let honest = claimed(to.dt);
        to.dt = [0; 32];
        to.dt[31] = 99;
        for cell in trace
            .tables
            .iter_mut()
            .flat_map(|t| t.rows.iter_mut().flatten())
        {
            if cell.bound && cell.same_term(from) {
                *cell = to;
            }
        }
        input = program.input(&credential, &trace);
        let digest = format!("datatype = \"{honest}\"");
        assert!(input.contains(&digest), "{input}");
        input = input.replace(&digest, &format!("datatype = \"{}\"", claimed(to.dt)));
    }
    assert_execution_refused(
        &program.prover,
        &input,
        "claimed",
        "lexical opening differs from input cell",
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn xpath_patterns_in_a_generated_program() {
    let Some(gate) = support::gate("xpath_patterns_in_a_generated_program", &["nargo", "bb"])
    else {
        return;
    };
    let program = Program::new(
        r#"SELECT ?letters ?empty ?escaped {
            ?s <urn:p> ?x
            BIND(REGEX(?x, "^[A-Za-z-[eo]]+$", "m") AS ?letters)
            BIND(REGEX(?x, "^$", "m") AS ?empty)
            BIND(REPLACE(?x, "\\+", "\\\\") AS ?escaped)
        }"#,
    );
    // A final LF does not start a line. A second consecutive LF ends an
    // empty one. Only the second input contains an excluded letter.
    for (input, letters, empty, escaped) in [
        ("HLL\nC++\n", true, false, "HLL\nC\\\\\n"),
        ("HeLLo\n\nC++\n", false, true, "HeLLo\n\nC\\\\\n"),
    ] {
        let (credential, trace) = program.trace(&[&text(input)]);
        let expected = sparq_zk_query::answer::Answer::Select {
            variables: vec!["letters".into(), "empty".into(), "escaped".into()],
            rows: vec![vec![
                Some(Literal::from(letters).into()),
                Some(Literal::from(empty).into()),
                Some(text(escaped)),
            ]],
        };
        assert_eq!(trace.result, expected.encode(&SuiteEncoder).unwrap());
        program
            .prover
            .execute(&program.input(&credential, &trace), "xpath")
            .unwrap();
    }
    support::complete(gate);
}

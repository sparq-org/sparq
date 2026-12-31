use sparq_difftest::term::{XSD_BOOLEAN, XSD_STRING};
use sparq_difftest::{QueryResults, Solution, Term};
use sparq_metamorph::{
    check_differential, check_differential_ordered, check_norec, check_tlp_aggregate,
    EngineFailure, FailureKind, OracleKind, PartitionedAggregate, SparqlEngine, Verdict,
};
use std::cell::RefCell;
use std::collections::VecDeque;

struct Replies(RefCell<VecDeque<QueryResults>>);

impl SparqlEngine for Replies {
    fn name(&self) -> &str {
        "fixture"
    }

    fn select(&self, _: &str) -> Result<QueryResults, EngineFailure> {
        Ok(self.0.borrow_mut().pop_front().unwrap())
    }
}

fn replies(results: impl IntoIterator<Item = QueryResults>) -> Replies {
    Replies(RefCell::new(results.into_iter().collect()))
}

fn table(vars: &[&str], solutions: Vec<Solution>) -> QueryResults {
    QueryResults::Solutions {
        vars: vars.iter().map(|v| v.to_string()).collect(),
        solutions,
    }
}

fn cell(name: &str, lexical: &str, datatype: &str) -> Solution {
    Solution::from([(
        name.to_string(),
        Term::Literal {
            lexical: lexical.into(),
            datatype: datatype.into(),
            lang: None,
        },
    )])
}

#[test]
fn empty_tables_still_have_projected_variables() {
    let empty = |vars: &[&str]| replies([table(vars, vec![])]);
    let a = || empty(&["s", "o"]);
    let b = || empty(&["o", "s"]);
    let c = || empty(&["s"]);
    let query = "SELECT * WHERE { ?s <urn:p> ?o }";
    assert!(check_differential(&[&a(), &b()], query).is_pass());
    assert!(check_differential(&[&a(), &b(), &c()], query).is_violation());
    let ordered = format!("{query} ORDER BY ?s");
    assert!(check_differential_ordered(&[&a(), &b()], &ordered, &["s"]).is_pass());
    assert!(check_differential_ordered(&[&a(), &c()], &ordered, &["s"]).is_violation());
}

#[test]
fn a_late_shape_error_takes_precedence_over_disagreement() {
    let yes = replies([QueryResults::Boolean(true)]);
    let no = replies([QueryResults::Boolean(false)]);
    let invalid = replies([table(&[], vec![])]);
    let verdict = check_differential(&[&yes, &no, &invalid], "ASK {}");
    assert!(matches!(verdict, Verdict::EngineFailure(f) if f.kind == FailureKind::InvalidResults));
}

#[test]
fn norec_counts_xml_whitespace_around_true_flags() {
    let flags = vec![
        cell("norecFlag", " 1\t", XSD_BOOLEAN),
        cell("norecFlag", "\rtrue\n", XSD_BOOLEAN),
        cell("norecFlag", "false", XSD_BOOLEAN),
        cell("norecFlag", "true", XSD_STRING),
        Solution::new(),
    ];
    let engine = replies([
        table(&[], vec![Solution::new(), Solution::new()]),
        table(&["norecFlag"], flags),
    ]);
    assert!(check_norec(&engine, "?s ?p ?o", "?o").is_pass());
}

fn aggregate(values: [Option<&str>; 4], agg: PartitionedAggregate) -> Verdict {
    let engine = replies(values.map(|v| {
        let row = v.map(|n| cell("tlpAgg", n, "http://www.w3.org/2001/XMLSchema#integer"));
        table(&["tlpAgg"], vec![row.unwrap_or_default()])
    }));
    check_tlp_aggregate(&engine, "?s ?p ?o", "?o", &agg)
}

#[test]
fn count_star_cannot_be_unbound_even_if_the_partition_agrees() {
    let verdict = aggregate([None; 4], PartitionedAggregate::CountStar);
    assert!(matches!(verdict, Verdict::Violation(v) if v.oracle == OracleKind::TlpAggregate));
}

#[test]
fn negative_counts_cannot_cancel_out() {
    let values = [Some("0"), Some("-1"), Some("1"), Some("0")];
    for count in [
        PartitionedAggregate::CountStar,
        PartitionedAggregate::Count("?o".into()),
    ] {
        assert!(aggregate(values, count).is_violation());
    }
    assert!(aggregate(values, PartitionedAggregate::SumInteger("?o".into())).is_pass());
}

#[test]
fn aggregate_cells_reject_non_xml_whitespace() {
    let values = [Some("\u{a0}2"), Some("1"), Some("1"), Some("0")];
    assert!(matches!(
        aggregate(values, PartitionedAggregate::CountStar),
        Verdict::EngineFailure(f) if f.kind == FailureKind::Harness
    ));
}

#[test]
fn aggregate_details_identify_each_value_and_the_error_branch() {
    let verdict = aggregate(
        [None, Some("2"), Some("-3"), None],
        PartitionedAggregate::SumInteger("?o".into()),
    );
    let Verdict::Pass { detail } = verdict else {
        panic!("{verdict:?}")
    };
    assert!(
        detail.contains("base=unbound true=2 false=-3 error=unbound"),
        "{detail}"
    );
}

#[test]
fn an_integer_spelling_does_not_make_a_decimal_sum_an_integer() {
    let engine = replies((0..4).map(|_| {
        let row = cell("tlpAgg", "0", "http://www.w3.org/2001/XMLSchema#decimal");
        table(&["tlpAgg"], vec![row])
    }));
    let verdict = check_tlp_aggregate(
        &engine,
        "?s ?p ?o",
        "true",
        &PartitionedAggregate::SumInteger("?o".into()),
    );
    assert!(matches!(verdict, Verdict::EngineFailure(f) if f.kind == FailureKind::Harness));
}

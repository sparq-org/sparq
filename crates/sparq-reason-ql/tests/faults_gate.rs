use spargebra::algebra::{GraphPattern, PropertyPathExpression as Path};
use spargebra::term::{NamedNode, Variable};
use spargebra::{Query, SparqlParser};
use sparq_reason_ql::{as_ucq, CqError};

fn parse(src: &str) -> Query {
    SparqlParser::new().parse_query(src).unwrap()
}

#[test]
fn rejected_shapes_explain_the_error() {
    for (src, reason) in [
        ("SELECT ?x { ?s a <urn:C> }", "?x"),
        (
            "SELECT ?x { ?x a <urn:C> . <urn:C> a <http://www.w3.org/2002/07/owl#Thing> }",
            "owl:Thing",
        ),
        ("SELECT ?x { SELECT ?y { ?x <urn:p> ?y } }", "sub-SELECT"),
        (
            "SELECT ?x { ?x <urn:p> <<( <urn:a> <urn:b> <urn:c> )>> }",
            "triple",
        ),
        (
            "SELECT ?x { { ?s a <urn:C> FILTER(bound(?x)) } ?x a <urn:D> }",
            "binding scope",
        ),
    ] {
        let err = as_ucq(&parse(src)).unwrap_err();
        assert!(err.to_string().contains(reason), "{src}: {err}");
    }
}

#[test]
fn reduced_accepts_a_column_bound_only_by_values() {
    let q = parse("SELECT REDUCED ?v { ?x a <urn:C> VALUES ?v { 42 } }");
    let u = as_ucq(&q).unwrap();
    assert!(u.distinct);
    assert_eq!(u.branches[0].values_blocks[0].variables, u.distinguished);
}

fn alternatives(n: usize) -> Path {
    if n == 1 {
        return Path::NamedNode(NamedNode::new("urn:p").unwrap());
    }
    Path::Alternative(
        Box::new(alternatives(n / 2)),
        Box::new(alternatives(n - n / 2)),
    )
}

fn path(p: Path) -> GraphPattern {
    GraphPattern::Path {
        subject: Variable::new("s").unwrap().into(),
        path: p,
        object: Variable::new("o").unwrap().into(),
    }
}

#[test]
fn branch_limit_applies_to_both_sums_and_products() {
    for n in [16, 17] {
        let arm = || Box::new(path(alternatives(16)));
        let other = || Box::new(path(alternatives(n)));
        for pattern in [
            path(alternatives(16 * n)),
            path(Path::Sequence(
                Box::new(alternatives(16)),
                Box::new(alternatives(n)),
            )),
            GraphPattern::Join {
                left: arm(),
                right: other(),
            },
            GraphPattern::Union {
                left: arm(),
                right: Box::new(path(alternatives(16 * n - 16))),
            },
        ] {
            let q = Query::Ask {
                pattern,
                dataset: None,
                base_iri: None,
            };
            if n == 16 {
                assert_eq!(as_ucq(&q).unwrap().branches.len(), 256);
            } else {
                assert!(matches!(as_ucq(&q), Err(CqError::OutOfScope(s)) if s.contains("256")));
            }
        }
    }
}

#[test]
fn sequence_intermediates_cannot_capture_an_answer_column() {
    let q = parse("SELECT ?__ql_seq_0 { ?__ql_seq_0 (<urn:p>/<urn:q>)|<urn:r> ?end }");
    let u = as_ucq(&q).unwrap();
    let chain = u.branches.iter().find(|b| b.atoms.len() == 2).unwrap();
    assert_eq!(chain.atoms[0].object, chain.atoms[1].subject);
    assert_ne!(chain.atoms[0].subject, chain.atoms[0].object);
}

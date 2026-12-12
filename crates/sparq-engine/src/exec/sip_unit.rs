//! Direct unit tests for the SIP helpers (`certain_vars` / `subst_pattern`),
//! complementing the end-to-end `tests/sip_join.rs`. (sq-7d3dj.30.3)
use super::*;
use oxrdf::{NamedNode, Variable};

fn var(s: &str) -> Variable {
    Variable::new(s).unwrap()
}
fn nn(s: &str) -> NamedNode {
    NamedNode::new(s).unwrap()
}
fn tp(s: &str, p: &str, o: &str) -> TriplePattern {
    TriplePattern {
        subject: TermPattern::Variable(var(s)),
        predicate: NamedNodePattern::NamedNode(nn(p)),
        object: TermPattern::Variable(var(o)),
    }
}

#[test]
fn certain_vars_union_is_branch_intersection() {
    // left binds {x, y}; right binds {x, z}; only x is certain in the UNION.
    let left = GraphPattern::Bgp { patterns: vec![tp("x", "http://e/p", "y")] };
    let right = GraphPattern::Bgp { patterns: vec![tp("x", "http://e/q", "z")] };
    let u = GraphPattern::Union { left: Box::new(left), right: Box::new(right) };
    let mut out = FxHashSet::default();
    certain_vars(&u, &mut out);
    assert!(out.contains(&var("x")), "x certain (bound in both branches)");
    assert!(!out.contains(&var("y")), "y bound in only one branch");
    assert!(!out.contains(&var("z")), "z bound in only one branch");
}

#[test]
fn certain_vars_leftjoin_excludes_optional_side() {
    let left = GraphPattern::Bgp { patterns: vec![tp("x", "http://e/p", "y")] };
    let right = GraphPattern::Bgp { patterns: vec![tp("x", "http://e/q", "opt")] };
    let lj = GraphPattern::LeftJoin {
        left: Box::new(left),
        right: Box::new(right),
        expression: None,
    };
    let mut out = FxHashSet::default();
    certain_vars(&lj, &mut out);
    assert!(out.contains(&var("x")) && out.contains(&var("y")));
    assert!(!out.contains(&var("opt")), "an OPTIONAL-right var is never certain");
}

#[test]
fn subst_pattern_replaces_variable_in_bgp_and_filter() {
    let inner = GraphPattern::Bgp { patterns: vec![tp("doc", "http://e/creator", "prin")] };
    let filt = GraphPattern::Filter {
        expr: Expression::Not(Box::new(Expression::Equal(
            Box::new(Expression::Variable(var("a"))),
            Box::new(Expression::Variable(var("prin"))),
        ))),
        inner: Box::new(inner),
    };
    let mut sub = FxHashMap::default();
    sub.insert(var("prin"), nn("http://e/paul"));
    let out = subst_pattern(&filt, &sub).expect("substitution should succeed");
    // The substituted variable must be fully gone (pattern positions AND filter).
    let dbg = format!("{:?}", out);
    assert!(dbg.contains("paul"), "result must carry the substituted IRI");
    assert!(!dbg.contains("prin"), "substituted variable ?prin must be gone: {}", dbg);
    assert!(dbg.contains("\"a\""), "the untouched ?a must remain");
}

#[test]
fn subst_pattern_bails_on_bound_of_substituted_var() {
    let inner = GraphPattern::Bgp { patterns: vec![tp("x", "http://e/p", "y")] };
    let filt = GraphPattern::Filter { expr: Expression::Bound(var("x")), inner: Box::new(inner) };
    let mut sub = FxHashMap::default();
    sub.insert(var("x"), nn("http://e/c"));
    assert!(
        subst_pattern(&filt, &sub).is_none(),
        "BOUND(?x) on a substituted variable must force the cold fallback"
    );
}

#[test]
fn capacity_checks_allow_local_filtering_but_prevent_seeding_a_filtered_branch() {
    let graph = Graph::load_str("<urn:a> <urn:p> 1, 3 .", "turtle").unwrap();
    let scan = |subject| GraphPattern::Bgp {
        patterns: vec![tp(subject, "urn:p", "n")],
    };
    let plain = scan("s");
    let expr = Expression::Less(
        Box::new(Expression::Variable(var("n"))),
        Box::new(Expression::Literal(Literal::from(2))),
    );
    let union = GraphPattern::Union {
        left: Box::new(plain.clone()),
        right: Box::new(GraphPattern::Filter {
            expr: expr.clone(),
            inner: Box::new(plain.clone()),
        }),
    };
    let limit = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    assert!(!requires_capacity_check(&union));
    budget::with_budget(&limit, || {
        assert!(!requires_capacity_check(&plain));
        assert!(requires_capacity_check(&union));
        let local = LocalVocab::for_dataset(&graph);
        let run =
            |p: &GraphPattern| try_checked_filter_scan(&graph, &local, p, &expr, None).unwrap();
        let filtered = run(&plain).unwrap();
        assert_eq!(filtered.vars, [var("s"), var("n")]);
        assert_eq!(filtered.rows.len(), 1);
        assert!(
            run(&scan("n")).is_none(),
            "repeated variable needs unification"
        );
        let join = |right| GraphPattern::Join {
            left: Box::new(plain.clone()),
            right: Box::new(right),
        };
        let arm = GraphPattern::Bgp {
            patterns: vec![tp("s", "urn:p", "other")],
        };
        assert_eq!(run(&join(arm)).unwrap().rows.len(), 2);
        assert!(run(&join(plain.clone())).is_none(), "two shared keys");
        assert!(run(&join(union.clone())).is_none(), "nested checked group");
    });
}

#[test]
fn capacity_checks_allow_iri_path_seeds_and_keep_literal_endpoints_checked() {
    let path = |object| GraphPattern::Path {
        subject: TermPattern::Variable(var("s")),
        path: PropertyPathExpression::OneOrMore(Box::new(PropertyPathExpression::NamedNode(nn(
            "urn:p",
        )))),
        object,
    };
    let budget = crate::QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..Default::default()
    };
    budget::with_budget(&budget, || {
        assert!(!requires_capacity_check(&path(TermPattern::Variable(var(
            "o"
        )))));
        assert!(!requires_capacity_check(&path(TermPattern::NamedNode(nn(
            "urn:o"
        )))));
        assert!(requires_capacity_check(&path(TermPattern::Literal(
            Literal::from(1)
        ))));
    });
}

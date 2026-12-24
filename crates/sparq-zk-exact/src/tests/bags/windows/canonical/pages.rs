//! Which cuts of a private page are admitted, and what they answer.
use super::*;

const FIXED: Option<&str> = Some("private slice ORDER BY key variation not established");
const UNORDERED: Option<&str> = Some("unordered slice may distinguish private members");

// Review finding, name, query and refusal. Every row runs with LIMIT and
// with OFFSET.
type Case = (
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
);
const PAGES: &[Case] = &[
    (
        "R-f4 #1",
        "bound-lookup",
        "SELECT ?s { ?s :p ?x FILTER(IF(BOUND(?s), EXISTS { <urn:b> :p 7 }, ?x=7) && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "R-f4 #1",
        "bound-lookup-reversed",
        "SELECT ?s { ?s :p ?x FILTER(IF(BOUND(?s), EXISTS { <urn:b> :p 7 }, ?x=7) && ?x IN
         (7,6,5,4,3)) } ORDER BY ?x",
        None,
    ),
    (
        "H23-1",
        "bound-variable",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(IF(BOUND(?s), ?b,
         ?x=7) && ?x IN (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "H23-1",
        "bound-variable-reversed",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(IF(BOUND(?s), ?b,
         ?x=7) && ?x IN (7,6,5,4,3)) } ORDER BY ?x",
        None,
    ),
    (
        "R-f4 #4",
        "skipped-copy",
        "SELECT ?s { ?s :p ?x BIND(IF(EXISTS { ?s :p 2 },3,4) AS ?k) FILTER(?x IN (6,7)) }
         ORDER BY (IF(BOUND(?s), ?x, ?k))",
        None,
    ),
    (
        "R-f4 #5",
        "fraction",
        "SELECT ?s { ?s :p ?x FILTER(?x>5) } ORDER BY (?x<6)",
        None,
    ),
    (
        "R-f4 #5",
        "fraction-guard",
        "SELECT ?s { ?s :p ?x FILTER(?x>5) } ORDER BY (IF(BOUND(?s),?x<6,?x IN (7,8,9)))",
        None,
    ),
    (
        "H22-2",
        "absolute",
        "SELECT ?s { ?s :p ?x FILTER(ABS(?x)>99 && ABS(?x)!=10 && ABS(?x)!=20 && ABS(?x)!=30) }
         ORDER BY (IF(BOUND(?s),?x,IF(?x=100,101,3)))",
        None,
    ),
    (
        "H23-2",
        "round",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x)>99) } ORDER BY
         (IF(BOUND(?s),?x,IF(?x=100,101,3)))",
        None,
    ),
    (
        "H24-1",
        "two-exclusions",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:z> :p 100 } AS ?b) BIND(EXISTS { <urn:z> :p
         101 } AS ?c) FILTER(!?b && !?c && ROUND(?x)>99) } ORDER BY ?x",
        None,
    ),
    (
        "H24-3",
        "late-fallback",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x)>99) } ORDER BY
         (IF(BOUND(?s),?x,IF(?x=3,100,101)))",
        None,
    ),
    (
        "R-27 #5",
        "projected",
        "SELECT ?s { { SELECT ?s ?x ?b { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) } }
         FILTER(?b && ?x IN (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "contradictory",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b && !?b && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "R-3e #1",
        "optional-row",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } FILTER(IF(BOUND(?x), EXISTS {
         <urn:a> :q ?x }, false) && ?x >= 11 && (EXISTS { <urn:a> :p ?x } || ?x = 11)) } ORDER
         BY ?x",
        None,
    ),
    (
        "R-3e #2",
        "excluded-subject",
        "SELECT ?x { ?s :p ?x FILTER(?s NOT IN (<urn:a>, <urn:b>) && IF(BOUND(?s), NOT EXISTS {
         <urn:c> :p 10 }, false)) } ORDER BY ?x",
        None,
    ),
    (
        "R-3e #3",
        "round-small",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x) > 9) } ORDER BY (IF(BOUND(?s), ?x,
         IF(?x=10,11,10)))",
        None,
    ),
    (
        "R-3e #4",
        "bound-false-arm",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?ok)
         FILTER(IF(BOUND(?s),?ok,false) && ?x IN (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "R-27 #1",
        "ground",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b && EXISTS { <urn:b>
         :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "R-27 #2",
        "live-first",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x
         IN (0,3,4,5,6)) } ORDER BY (IF(BOUND(?s),?x,8))",
        None,
    ),
    (
        "R-27 #2",
        "live-only",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x
         IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "H24-2, R-27 #3",
        "mixed",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS
         ?b) FILTER(?b && ?x>=11 && (EXISTS { <urn:a> :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "R-27 #4",
        "excluded-copy",
        "SELECT ?s { ?s :p 1 BIND(EXISTS { <urn:z> :p 2 } AS ?b) FILTER(!?b && ?s != <urn:a>) }
         ORDER BY ?s",
        None,
    ),
    (
        "R-27 #5",
        "plain",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "H24-4, R-27 #5",
        "equality",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b=true && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "H24-4, R-27 #5",
        "singleton",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b IN (true) && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "H24-4, R-27 #5",
        "fallback",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(COALESCE(?b) && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "H25-3",
        "ground-equal",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b=true && EXISTS {
         <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "H25-3",
        "ground-list",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b IN (true) && EXISTS
         { <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "H25-3",
        "ground-coalesce",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(COALESCE(?b) && EXISTS
         { <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "H25-1",
        "excluded-object",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } &&
         NOT EXISTS { <urn:z> :p 8 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "H25-2",
        "fallback-before-exclusions",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x)>99 && NOT EXISTS {<urn:z> :p 2} && NOT EXISTS
         {<urn:z> :p 3} && NOT EXISTS {<urn:z> :p 4}) } ORDER BY
         (IF(BOUND(?s),?x,IF(?x=100,101,3)))",
        None,
    ),
    (
        "H25-4",
        "two-required",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS
         ?b) BIND(EXISTS { <urn:a> :amount ?x } AS ?c) FILTER(?b && ?c && ?x>=11 && (EXISTS {
         <urn:a> :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "fourteen-values",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 13 14 } BIND(EXISTS { <urn:a> :q ?x
         } AS ?b) FILTER(?b && ?x>=13 && (EXISTS { <urn:a> :category ?x } || ?x>0)) } ORDER BY
         ?x",
        None,
    ),
    (
        "none",
        "ground-with-mask",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b && ?x != 6 &&
         EXISTS { <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "equal-ranks",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 0 } AS ?b) FILTER(?b && EXISTS { <urn:b>
         :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "R-f4 #2",
        "dead-type",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x
         }) } ORDER BY (IF(BOUND(?x), ?x, IF(EXISTS { ?d a ?v }, 3, 4)))",
        None,
    ),
    (
        "R-f4 #2",
        "required-type",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x }
         && EXISTS { ?d a ?v }) } ORDER BY ?x",
        None,
    ),
    (
        "R-3e #5",
        "integer-subject",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x }
         && NOT EXISTS { ?x <https://www.w3.org/2018/credentials#validFrom> ?v }) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "free-subject",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x }
         && EXISTS { ?d <https://www.w3.org/2018/credentials#validFrom> ?v }) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "mixed-subjects",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && (?x=0
         || ROUND(?x)>9) && NOT EXISTS { <urn:b> :p 10 }) } ORDER BY (ROUND(?x))",
        None,
    ),
    (
        "none",
        "neighbors-between-subjects",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,3,4,5,6,7,8) && (?x=0 || ?x>6)) } ORDER BY (IF(BOUND(?s),?x,IF(?x=7,8,7)))",
        None,
    ),
    (
        "none",
        "primary-tie",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p 0 } && EXISTS { <urn:b> :p 0 } && NOT
         EXISTS { <urn:b> :p 3 } && IF(BOUND(?s), EXISTS { ?s :q ?x }, ?x=2)) } ORDER BY ?x ?s",
        None,
    ),
    (
        "none",
        "subject-first",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p 0 } && EXISTS { <urn:b> :p 0 } && NOT
         EXISTS { <urn:b> :p 3 } && IF(BOUND(?s), EXISTS { ?s :q ?x }, ?x=2)) } ORDER BY ?s ?x",
        None,
    ),
    (
        "none",
        "primary-only",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p 0 } && EXISTS { <urn:b> :p 0 } && NOT
         EXISTS { <urn:b> :p 3 } && IF(BOUND(?s), EXISTS { ?s :q ?x }, ?x=2)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "iri-fallback",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && NOT EXISTS { <urn:z> :p 2 } && IF(BOUND(?s),
         ?s NOT IN (<urn:c>,<urn:d>,<urn:e>), ?s=<urn:f>) && NOT EXISTS { <urn:f> :p 1 }) } ORDER
         BY ?s",
        None,
    ),
    (
        "none",
        "iri-no-fallback",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && NOT EXISTS { <urn:z> :p 2 } && IF(BOUND(?s),
         ?s NOT IN (<urn:c>,<urn:d>,<urn:e>), false) && NOT EXISTS { <urn:f> :p 1 }) } ORDER BY ?s",
        None,
    ),
    (
        "none",
        "constant-lookup",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 13 14 } FILTER(?x>=13 && EXISTS {
         <urn:a> :q 1 }) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "substituted-lookup",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS ?b)
         BIND(EXISTS { ?s :q ?x } AS ?c) FILTER(?b=true && ?c=true && ?x>=11 && (EXISTS { <urn:a>
         :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "different-lookup",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS ?b)
         BIND(EXISTS { <urn:b> :q ?x } AS ?c) FILTER(?b=true && ?c=true && ?x>=11 && (EXISTS {
         <urn:a> :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "object-last",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,2,3,4,5) && IF(?s=<urn:a>,?x=5,?x=0) && EXISTS { ?s :q ?x }) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "object-early",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,5,4,3,2) && IF(?s=<urn:a>,?x=5,?x=0) && EXISTS { ?s :q ?x }) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "correlated-tie",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 0 } && EXISTS { ?s :q ?x }) } ORDER BY ?x ?s",
        None,
    ),
    (
        "none",
        "correlated-subject",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 0 } && EXISTS { ?s :q ?x }) } ORDER BY ?s ?x",
        None,
    ),
    (
        "none",
        "correlated-fixed",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 0 } && EXISTS { ?s :q ?x }) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "forbidden-first",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && NOT EXISTS { <urn:z> :p 1 } && IF(BOUND(?s),
         ?s NOT IN (<urn:c>,<urn:d>,<urn:e>), ?s=<urn:f>)) } ORDER BY ?s",
        None,
    ),
    (
        "none",
        "forbidden-last",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && IF(BOUND(?s), ?s NOT IN
         (<urn:c>,<urn:d>,<urn:e>), ?s=<urn:f>) && NOT EXISTS { <urn:z> :p 1 }) } ORDER BY ?s",
        None,
    ),
    (
        "none",
        "empty-alternative",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 } FILTER(?x>=16 &&
         EXISTS { <urn:a> :q 1 } && (EXISTS { ?x :q 1 } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "empty-alternative-early",
        "SELECT ?x { VALUES ?x { 16 17 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 } FILTER(?x>=16 &&
         EXISTS { <urn:a> :q 1 } && (EXISTS { ?x :q 1 } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "none",
        "correlated-ten",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 10 } && EXISTS { ?s :q ?x }) } ORDER BY ?s",
        None,
    ),
    (
        "none",
        "tie-before-grid",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,2,3,4,5) && IF(BOUND(?s),?x<=0,?x=2) && EXISTS { ?s :q ?x }) } ORDER BY ?x ?s",
        None,
    ),
    (
        "none",
        "no-order",
        "SELECT ?s { ?s :p ?x }",
        UNORDERED,
    ),
    (
        "none",
        "constant",
        "SELECT ?s { ?s :p ?x } ORDER BY (1)",
        FIXED,
    ),
    (
        "none",
        "constant-expression",
        "SELECT ?s { ?s :p ?x } ORDER BY (1+1) (STRLEN('a')) DESC(<urn:a>)",
        FIXED,
    ),
    (
        "none",
        "constant-copy",
        "SELECT ?s { ?s :p ?x BIND(1 AS ?c) BIND(?c AS ?k) } ORDER BY ?k",
        FIXED,
    ),
    (
        "none",
        "constant-projection",
        "SELECT ?s { { SELECT ?s (1 AS ?k) { ?s :p ?x } } } ORDER BY ?k",
        FIXED,
    ),
    (
        "none",
        "dead-arm",
        "SELECT ?s { ?s :p ?x } ORDER BY (IF(true,1,?x)) (COALESCE(2,?x))",
        FIXED,
    ),
    (
        "none",
        "zero-product",
        "SELECT ?s { ?s :p ?x } ORDER BY (?x*0)",
        FIXED,
    ),
    (
        "none",
        "pinned-equal",
        "SELECT ?s { ?s :p ?x FILTER(?x=5) } ORDER BY ?x",
        FIXED,
    ),
    (
        "none",
        "pinned-term",
        "SELECT ?x { ?s :p ?x FILTER(sameTerm(?s,<urn:a>)) } ORDER BY ?s",
        FIXED,
    ),
    (
        "none",
        "pinned-list",
        "SELECT ?s { ?s :p ?x FILTER(?x IN (5,5.0)) } ORDER BY (?x+1)",
        FIXED,
    ),
    (
        "none",
        "pinned-bounds",
        "SELECT ?s { ?s :p ?x FILTER(?x>=5 && ?x<=5) } ORDER BY ?x",
        FIXED,
    ),
    (
        "none",
        "pinned-copy",
        "SELECT ?s { ?s :p ?x BIND(?x AS ?k) FILTER(?x=5) } ORDER BY ?k",
        FIXED,
    ),
    (
        "none",
        "pinned-test",
        "SELECT ?s { ?s :p ?x BIND(?x=5 AS ?k) FILTER(?k) } ORDER BY ?k",
        FIXED,
    ),
    (
        "none",
        "ground-lookup",
        "SELECT ?s { ?s :p ?x } ORDER BY (EXISTS { ?t :q 1 })",
        FIXED,
    ),
    (
        "none",
        "ground-lookup-copy",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :q ?y } AS ?k) } ORDER BY ?k",
        FIXED,
    ),
    (
        "none",
        "unbound",
        "SELECT ?s { ?s :p ?x } ORDER BY ?missing",
        FIXED,
    ),
    (
        "none",
        "hidden",
        "SELECT ?s { { SELECT ?s { ?s :p ?x } } } ORDER BY ?x",
        FIXED,
    ),
    (
        "none",
        "undef-column",
        "SELECT ?s { VALUES (?s ?x) { (<urn:a> UNDEF) (<urn:b> UNDEF) } FILTER EXISTS { ?s :p ?y } } ORDER BY ?x",
        FIXED,
    ),
    (
        "none",
        "same-column",
        "SELECT ?s { VALUES (?s ?x) { (<urn:a> 1) (<urn:b> 1.0) } FILTER EXISTS { ?s :p ?y } } ORDER BY ?x",
        FIXED,
    ),
    (
        "none",
        "joined-constant",
        r#"SELECT ?k { ?s :p ?x . ?s :q ?y BIND("a" AS ?k) } ORDER BY ?k"#,
        FIXED,
    ),
    (
        "none",
        "fixed-union",
        r#"SELECT ?k { { ?s :p ?x BIND("a" AS ?k) } UNION { ?s :q ?x BIND("a" AS ?k) } } ORDER BY ?k"#,
        FIXED,
    ),
    (
        "none",
        "one-group",
        r#"SELECT ?k { { SELECT (COUNT(*) AS ?n) { ?t :q ?y } } ?s :p ?x BIND("a" AS ?k) } ORDER BY ?n ?k"#,
        FIXED,
    ),
];

// Admission reads the query alone. The schema preview, the setup decoder
// and every request policy must reach the same decision.
#[test]
fn ordered_page_admission_follows_the_key_operands() {
    let mut failures = Vec::new();
    for &(source, name, query, expected) in PAGES {
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let plain = numeric_request(&format!("{query} {cut}"), 1);
            let mut timed = plain.clone();
            timed.checks.validity_time = Some(1_767_225_600_000);
            timed.checks.earliest_created = Some(1_767_225_600_001);
            let mut bound = plain.clone();
            bound.checks.status = Some(StatusPolicy {
                accepted: vec![checks::snapshot().digest()],
                allow_missing: false,
            });
            bound.checks.holder_binding = Some(vec![]);
            for r in [&plain, &timed, &bound] {
                let actual = r.explain().first_failure;
                if actual.as_deref() != expected {
                    failures.push(format!(
                        "{source} {name} {cut}: {actual:?}, expected {expected:?}"
                    ));
                }
            }
            let preview = Plan::with_schema(&plain.query, 1, 64, columns::NUMERIC_SCHEMA);
            assert_eq!(preview.is_ok(), expected.is_none(), "{name}");
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn ordered_page_lookup_pairs_use_one_document() {
    let both = issue(1, &[("a", "6", "integer"), ("b", "0", "integer")]);
    let only_a = issue(2, &[("a", "6", "integer")]);
    let only_b = issue(3, &[("b", "0", "integer")]);
    let absent = issue(4, &[("b", "1", "integer"), ("z", "1", "integer")]);
    let present = issue(5, &[("b", "1", "integer"), ("z", "2", "integer")]);
    let rounded = issue(6, &[("a", "100", "integer"), ("b", "101", "integer")]);
    let mut facts = String::new();
    for page in ["q", "amount"] {
        for n in [11, 12] {
            facts.push_str(&format!(
                "<urn:a> <urn:payments:{page}> {} .\n",
                oxrdf::Literal::from(n)
            ));
        }
    }
    let joined = numeric_facts(&facts);
    let just_q = issue_page("q", 7, &[("a", "11", "integer"), ("a", "12", "integer")]);
    let mixed = issue(8, &[("a", "10", "integer"), ("b", "0", "integer")]);
    let neighbors = issue(9, &[("a", "7", "integer"), ("b", "0", "integer")]);
    let just_ten = issue(10, &[("a", "10", "integer")]);
    let iris = issue(11, &[("b", "1", "integer"), ("z", "1", "integer")]);
    let tied = numeric_facts(
        "<urn:a> <urn:payments:p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
         <urn:b> <urn:payments:p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
         <urn:a> <urn:payments:q> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
         <urn:b> <urn:payments:q> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    );
    let one = issue_page("q", 12, &[("a", "1", "integer")]);
    let paired = |a: i32, b: i32| {
        let mut facts = String::new();
        for (subject, value) in [("a", a), ("b", b)] {
            for page in ["p", "q"] {
                facts.push_str(&format!(
                    "<urn:{subject}> <urn:payments:{page}> {} .\n",
                    oxrdf::Literal::from(value)
                ));
            }
        }
        numeric_facts(&facts)
    };
    let restricted = paired(5, 0);
    let tens = paired(10, 10);
    let allowed = issue(13, &[("b", "1", "integer"), ("f", "1", "integer")]);
    for (cut, first, second, last, n) in [
        ("LIMIT 1", "urn:b", "urn:a", "urn:b", 11),
        ("OFFSET 1", "urn:a", "urn:b", "urn:z", 12),
    ] {
        let request = |name| {
            let (_, _, query, _) = PAGES.iter().find(|c| c.1 == name).unwrap();
            numeric_request(&format!("{query} {cut}"), 1)
        };
        let iri = |s| [Some(Term::from(oxrdf::NamedNode::new(s).unwrap()))];
        for name in [
            "ground",
            "ground-equal",
            "live-only",
            "live-first",
            "excluded-object",
        ] {
            checked_ordered_rows(&request(name), &both, &iri(first));
        }
        for missing in [&only_a, &only_b] {
            checked_ordered_rows(&request("ground"), missing, &[]);
        }
        checked_ordered_rows(&request("excluded-copy"), &absent, &iri(last));
        checked_ordered_rows(&request("excluded-copy"), &present, &[]);
        checked_ordered_rows(
            &request("fallback-before-exclusions"),
            &rounded,
            &iri(second),
        );
        let r = request("two-required");
        checked_ordered_rows(&r, &joined, &[Some(Term::from(oxrdf::Literal::from(n)))]);
        checked_ordered_rows(&r, &just_q, &[]);
        let mixed_request = request("mixed-subjects");
        checked_ordered_rows(&mixed_request, &mixed, &iri(first));
        for missing in [&just_ten, &only_b] {
            checked_ordered_rows(&mixed_request, missing, &[]);
        }
        checked_ordered_rows(
            &request("neighbors-between-subjects"),
            &neighbors,
            &iri(first),
        );
        for name in ["primary-tie", "subject-first"] {
            checked_ordered_rows(&request(name), &tied, &iri(second));
        }
        for name in ["iri-fallback", "iri-no-fallback"] {
            checked_ordered_rows(&request(name), &iris, &iri(last));
        }
        let number = |value: i32| [Some(Term::from(oxrdf::Literal::from(value)))];
        checked_ordered_rows(&request("constant-lookup"), &one, &number(n + 2));
        checked_ordered_rows(&request("constant-lookup"), &just_q, &[]);
        checked_ordered_rows(&request("substituted-lookup"), &just_q, &number(n));
        for name in ["object-last", "object-early"] {
            checked_ordered_rows(&request(name), &restricted, &iri(first));
            checked_ordered_rows(&request(name), &both, &[]);
        }
        for name in ["correlated-tie", "correlated-subject", "tie-before-grid"] {
            checked_ordered_rows(&request(name), &tied, &iri(second));
        }
        checked_ordered_rows(&request("correlated-ten"), &tens, &iri(second));
        for name in ["forbidden-first", "forbidden-last"] {
            let expected = if cut == "LIMIT 1" { "urn:b" } else { "urn:f" };
            checked_ordered_rows(&request(name), &allowed, &iri(expected));
            checked_ordered_rows(&request(name), &iris, &[]);
        }
        for name in ["empty-alternative", "empty-alternative-early"] {
            checked_ordered_rows(&request(name), &one, &number(n + 5));
            checked_ordered_rows(&request(name), &just_q, &[]);
        }
    }
}

// Each class of operator that can supply a key. The released column is
// its own last key, so ties cannot be told apart. The expected column is
// the whole ordered answer. Cut it at every position.
#[test]
fn every_operator_can_supply_a_page_key() {
    let mut facts = String::new();
    for (s, p, x) in [
        ("a", "p", "1"),
        ("b", "p", "3"),
        ("a", "q", "4"),
        ("c", "q", "2"),
        ("a", "amount", "5"),
        ("a", "amount", "6"),
        ("b", "category", "8"),
    ] {
        facts += &format!(
            "<urn:{s}> <urn:payments:{p}> \"{x}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
        );
    }
    facts += "<urn:a> <urn:payments:next> <urn:b> .\n<urn:b> <urn:payments:next> <urn:c> .\n";
    let doc = numeric_facts(&facts);
    let either = |n: usize| {
        let tests: Vec<_> = (0..n)
            .map(|i| format!("(?x+{i}=29 && ?s!=<urn:z{i}>)"))
            .collect();
        tests.join(" || ")
    };
    let large = format!("?s :amount ?x FILTER({} || ?x=5)", either(24));
    let crowded = format!(
        "?s :p ?x FILTER(?x<2 || ({}))",
        (0..24)
            .map(|i| format!("EXISTS {{ ?s :category {i} }}"))
            .collect::<Vec<_>>()
            .join(" || ")
    );
    for (class, body, test, key, expected) in [
        ("join", "?s :p ?x . ?s :q ?y", "?y>2", "?x", "Y"),
        ("product", "?s :p ?x . ?t :q ?y", "?x>1", "DESC(?y)", "NYNY"),
        (
            "values join",
            "VALUES (?s ?k) { (<urn:a> 2) (<urn:b> 1) } ?s :p ?x",
            "?x>1",
            "?k",
            "YN",
        ),
        (
            "union",
            "{ ?s :p ?x } UNION { ?s :q ?x }",
            "?x>2",
            "DESC(?x)",
            "YYNN",
        ),
        (
            "split union",
            "{ ?s :p ?x } UNION { ?s :q ?y }",
            "BOUND(?y)",
            "?x",
            "YYNN",
        ),
        (
            "constant union",
            "{ ?s :p ?x } UNION { VALUES ?x { 2 0 } }",
            "BOUND(?s)",
            "?x",
            "NYNY",
        ),
        (
            "optional",
            "?s :p ?x OPTIONAL { ?s :q ?y }",
            "BOUND(?y)",
            "DESC(?y)",
            "YN",
        ),
        (
            "optional filter",
            "?s :p ?x OPTIONAL { ?s :q ?y FILTER(?y>?x) }",
            "?x>1",
            "?y",
            "YN",
        ),
        ("minus", "?s :p ?x MINUS { ?s :q ?y }", "?x>1", "?x", "Y"),
        (
            "group key",
            "{ SELECT ?s { { ?s :amount ?v } UNION { ?s :p ?v } } GROUP BY ?s }",
            "?s=<urn:b>",
            "(?s=<urn:a>)",
            "YN",
        ),
        (
            "maximum",
            "{ SELECT ?s (MAX(?v) AS ?x) { ?s :p ?v } GROUP BY ?s }",
            "?x>2",
            "DESC(?x)",
            "YN",
        ),
        (
            "count",
            "{ SELECT ?s (COUNT(*) AS ?n) { { ?s :amount ?v } UNION { ?s :p ?v } } GROUP BY ?s }",
            "?n>1",
            "?n",
            "NY",
        ),
        (
            "distinct",
            "{ SELECT DISTINCT ?s { { ?s :amount ?v } UNION { ?s :p ?v } } }",
            "?s=<urn:b>",
            "(?s=<urn:a>)",
            "YN",
        ),
        (
            "closure",
            "<urn:a> :next+ ?z",
            "?z=<urn:b>",
            "(?z=<urn:c>)",
            "YN",
        ),
        (
            "reflexive closure",
            "<urn:a> :next* ?z",
            "?z=<urn:b>",
            "(?z=<urn:c>)",
            "NYN",
        ),
        ("sequence", "?s :next/:p ?x", "?x>1", "?x", "Y"),
        ("alternative", "?s (:p|:q) ?x", "?x>2", "?x", "NNYY"),
        ("graph", "GRAPH ?g { ?s :p ?x }", "?x>1", "DESC(?x)", "YN"),
        (
            "graph join",
            "GRAPH ?g { ?s :p ?x . ?t :q ?y }",
            "?x>1",
            "DESC(?y)",
            "NYNY",
        ),
        (
            "page",
            "{ SELECT ?s ?x { ?s :p ?x } ORDER BY DESC(?x) LIMIT 2 }",
            "?x>1",
            "?x",
            "NY",
        ),
        ("many alternatives", &large, "?x>5", "DESC(?x)", "YN"),
        ("many lookups", &crowded, "?x>1", "?x", "NY"),
    ] {
        let label = |c| Some(Term::from(oxrdf::Literal::new_simple_literal(c)));
        let expected: Vec<_> = expected
            .chars()
            .map(|c| label(if c == 'Y' { "Y" } else { "N" }))
            .collect();
        for (cut, range) in [
            ("LIMIT 1", 0..1),
            ("OFFSET 1", 1..expected.len()),
            ("LIMIT 1 OFFSET 1", 1..2),
        ] {
            let q = format!(
                r#"SELECT (IF({test},"Y","N") AS ?out) {{ {body} }} ORDER BY {key} ?out {cut}"#
            );
            let r = numeric_request(&q, 1);
            assert_eq!(r.explain().first_failure, None, "{class}: {q}");
            let rows = &expected[range.start.min(expected.len())..range.end.min(expected.len())];
            checked_ordered_rows(&r, &doc, rows);
        }
    }
}

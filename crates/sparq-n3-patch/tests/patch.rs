//! What a patch document means, rule by rule (<https://solidproject.org/TR/protocol#n3-patch>).

use std::collections::HashSet;

use oxrdf::Triple;
use sparq_n3_patch::{
    parse, Changes, Conflict, GraphView, N3Patch, PatTerm, PatTriple, PatchError, ResolveError,
    TriplePattern,
};

const BASE: &str = "https://pod.example/d";

/// A patch document with `description` after the prefixes.
fn document(description: &str) -> String {
    format!("@prefix solid: <http://www.w3.org/ns/solid/terms#>. @prefix : <#>. {description}")
}

fn read(description: &str) -> Result<N3Patch, PatchError> {
    parse(document(description).as_bytes(), Some(BASE))
}

fn triples(turtle: &str) -> Vec<Triple> {
    oxttl::TurtleParser::new()
        .with_base_iri(BASE)
        .unwrap()
        .for_slice(format!("@prefix : <#>. {turtle}").as_bytes())
        .collect::<Result<_, _>>()
        .unwrap()
}

fn resolve(
    properties: &str,
    graph: &str,
) -> Result<Changes, ResolveError<std::convert::Infallible>> {
    let graph = triples(graph);
    read(&format!("_:p a solid:InsertDeletePatch; {properties}."))
        .unwrap()
        .resolve(&graph.iter().collect::<HashSet<_>>(), usize::MAX)
}

fn conflict(properties: &str, graph: &str) -> Conflict {
    match resolve(properties, graph) {
        Err(ResolveError::Conflict(c)) => c,
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[test]
fn the_one_mapping_fills_both_templates() {
    let changes = resolve(
        "solid:where { ?p :family 'Garcia'. ?p :given ?old };
         solid:deletes { ?p :given ?old }; solid:inserts { ?p :given 'Alex' }",
        ":a :family 'Garcia'; :given 'Claudia'. :b :family 'Smith'; :given 'Claudia'.",
    )
    .unwrap();
    assert_eq!(changes.deletes, triples(":a :given 'Claudia'."));
    assert_eq!(changes.inserts, triples(":a :given 'Alex'."));
}

#[test]
fn every_static_rule_refuses_the_document() {
    let ok = "solid:inserts { :a :b :c }";
    for (what, description) in [
        ("untyped", format!("_:p {ok}.")),
        (
            "typed solid:Patch only",
            format!("_:p a solid:Patch; {ok}."),
        ),
        ("no patch", ":a :b :c.".into()),
        (
            "two patches",
            format!("_:p a solid:InsertDeletePatch; {ok}. _:q a solid:InsertDeletePatch; {ok}."),
        ),
        (
            "two resources share the work",
            format!("_:p a solid:InsertDeletePatch; {ok}. _:q solid:deletes {{ :a :b :d }}."),
        ),
        (
            "a second resource of type solid:Patch",
            format!("_:p a solid:InsertDeletePatch; {ok}. _:q a solid:Patch."),
        ),
        (
            "repeated inserts",
            format!("_:p a solid:InsertDeletePatch; {ok}; {ok}."),
        ),
        (
            "repeated deletes",
            "_:p a solid:InsertDeletePatch; solid:deletes { :a :b :c }, { :a :b :d }.".into(),
        ),
        (
            "repeated where",
            format!(
                "_:p a solid:InsertDeletePatch; {ok}; solid:where {{ :a :b ?x }}, {{ :a :c ?x }}."
            ),
        ),
        ("nothing to do", "_:p a solid:InsertDeletePatch.".into()),
        (
            "only a where",
            "_:p a solid:InsertDeletePatch; solid:where { :a :b :c }.".into(),
        ),
        (
            "empty formulas",
            "_:p a solid:InsertDeletePatch; solid:inserts {}; solid:deletes {}.".into(),
        ),
        (
            "inserts is an IRI",
            "_:p a solid:InsertDeletePatch; solid:inserts :f.".into(),
        ),
        (
            "where is a literal",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where 'x'."),
        ),
        (
            "where is an IRI",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where :f."),
        ),
        (
            "literal patch resource",
            format!("'p' a solid:InsertDeletePatch; {ok}."),
        ),
        (
            "variable predicate in the description",
            format!("_:p a solid:InsertDeletePatch; {ok}; ?x :y."),
        ),
        (
            "blank node to insert",
            "_:p a solid:InsertDeletePatch; solid:inserts { :a :b _:c }.".into(),
        ),
        (
            "blank node to delete",
            "_:p a solid:InsertDeletePatch; solid:deletes { [] :b :c }.".into(),
        ),
        (
            "nested formula to insert",
            "_:p a solid:InsertDeletePatch; solid:inserts { :a :b { :c :d :e } }.".into(),
        ),
        (
            "nested formula in where",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where {{ :a :b {{ :c :d :e }} }}."),
        ),
        (
            "literal subject",
            "_:p a solid:InsertDeletePatch; solid:inserts { 'a' :b :c }.".into(),
        ),
        (
            "literal predicate",
            "_:p a solid:InsertDeletePatch; solid:inserts { :a 'b' :c }.".into(),
        ),
        (
            "blank predicate in where",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where {{ :a _:b :c }}."),
        ),
    ] {
        match read(&description) {
            Err(PatchError::Invalid(_)) => {}
            other => panic!("{what}: {other:?}"),
        }
    }
    for (what, description) in [
        ("without a where", "solid:inserts { ?x :b :c }"),
        (
            "with a where",
            "solid:inserts { :a :b ?x }; solid:where { :a :b ?y }",
        ),
        (
            "a where blank node of that name",
            "solid:inserts { :a :b ?x }; solid:where { :a :b _:x }",
        ),
    ] {
        assert_eq!(
            read(&format!("_:p a solid:InsertDeletePatch; {description}.")).unwrap_err(),
            PatchError::UnboundVariable("x".into()),
            "{what}"
        );
    }
    for not_n3 in [
        "this is { not n3",
        "_:p a solid:InsertDeletePatch; solid:inserts { :a :b <<( :c :d :e )>> }.",
    ] {
        assert!(matches!(read(not_n3), Err(PatchError::Syntax(_))));
    }
    assert!(matches!(
        parse(b"<a> <b> <c>.", None),
        Err(PatchError::Syntax(_))
    ));
    assert!(matches!(
        parse(b"", Some("no base")),
        Err(PatchError::BaseIri(_))
    ));
}

#[test]
fn what_else_the_document_says_is_ignored() {
    let patch = read(
        "_:p a solid:InsertDeletePatch, solid:Patch, :Other; :note 'x'; solid:inserts { :a :b :c }.
         :doc :about _:p.",
    )
    .unwrap();
    assert_eq!(patch.inserts.len(), 1);
}

#[test]
fn no_mapping_and_several_are_conflicts() {
    let rename = "solid:where { ?x :name ?n }; solid:deletes { ?x :name ?n }";
    assert_eq!(conflict(rename, ""), Conflict::NoSolution);
    assert_eq!(conflict(rename, ":a :age 1."), Conflict::NoSolution);
    assert_eq!(
        conflict(rename, ":a :name 'A'. :b :name 'B'."),
        Conflict::MultipleSolutions
    );
    // The mappings differ only in a term the templates do not use, or in a blank node of the where.
    for open in ["?x", "_:x"] {
        let unused = format!("solid:where {{ {open} :name 'A' }}; solid:inserts {{ :c :d :e }}");
        assert_eq!(
            conflict(&unused, ":a :name 'A'. :b :name 'A'."),
            Conflict::MultipleSolutions
        );
        assert!(resolve(&unused, ":a :name 'A'.").is_ok());
    }
}

#[test]
fn a_ground_where_is_a_guard() {
    let guarded = "solid:where { :a :is :open }; solid:inserts { :a :b :c }";
    assert_eq!(resolve(guarded, ":a :is :open.").unwrap().inserts.len(), 1);
    assert_eq!(conflict(guarded, ":a :is :shut."), Conflict::NoSolution);
}

#[test]
fn a_delete_must_be_there() {
    assert_eq!(
        conflict("solid:deletes { :a :b :c }", ":a :b :d."),
        Conflict::MissingDelete
    );
    assert_eq!(
        conflict("solid:deletes { :a :b :c, :d }", ":a :b :c."),
        Conflict::MissingDelete
    );
    // Also when an insert would add it: the deletes come first.
    assert_eq!(
        conflict("solid:deletes { :a :b :c }; solid:inserts { :a :b :c }", ""),
        Conflict::MissingDelete
    );
    // The lexical form counts.
    assert_eq!(
        conflict("solid:deletes { :a :b 01 }", ":a :b 1."),
        Conflict::MissingDelete
    );
}

#[test]
fn a_blank_node_in_where_is_any_term_and_joins_on_its_label() {
    let changes = resolve(
        "solid:where { _:x :knows :b. _:x :name ?n }; solid:inserts { :out :name ?n }",
        ":a :knows :b; :name 'A'. :c :name 'C'.",
    )
    .unwrap();
    assert_eq!(changes.inserts, triples(":out :name 'A'."));
    // `_:x` and `?x` are two unknowns.
    let changes = resolve(
        "solid:where { ?x :knows _:x. _:x :name ?n }; solid:inserts { ?x :met ?n }",
        ":a :knows :b. :b :name 'B'.",
    )
    .unwrap();
    assert_eq!(changes.inserts, triples(":a :met 'B'."));
}

#[test]
fn a_variable_can_reach_a_blank_node_of_the_graph() {
    let graph = triples(":a :address [ :city 'Ghent' ].");
    let changes = read(
        "_:p a solid:InsertDeletePatch; solid:where { :a :address ?x. ?x :city ?c };
         solid:deletes { ?x :city ?c }; solid:inserts { ?x :city 'Leuven' }.",
    )
    .unwrap()
    .resolve(&graph.iter().collect::<HashSet<_>>(), usize::MAX)
    .unwrap();
    let city = graph
        .iter()
        .find(|t| t.predicate.as_str().ends_with("city"))
        .unwrap();
    assert_eq!(changes.deletes, std::slice::from_ref(city));
    assert_eq!(changes.inserts[0].subject, city.subject);
}

#[test]
fn one_variable_is_one_term() {
    let twice = "solid:where { ?x ?p ?x }; solid:inserts { :found ?p ?x }";
    assert_eq!(
        resolve(twice, ":a :b :c. :d :e :d.").unwrap().inserts,
        triples(":found :e :d.")
    );
    assert_eq!(conflict(twice, ":a :b :c."), Conflict::NoSolution);
}

#[test]
fn a_mapping_that_makes_no_triple_is_refused() {
    let turned = "solid:where { :a :name ?n }; solid:inserts { ?n :of :a }";
    assert!(matches!(
        resolve(turned, ":a :name 'A'."),
        Err(ResolveError::Invalid(_))
    ));
    assert!(resolve(turned, ":a :name :n.").is_ok());
    let predicate = "solid:where { :a :name ?n }; solid:inserts { :a ?n :b }";
    assert!(matches!(
        resolve(predicate, ":a :name 'A'."),
        Err(ResolveError::Invalid(_))
    ));
    // A quoted triple is a term of an RDF 1.2 graph, but no subject.
    assert!(matches!(
        resolve(turned, ":a :name <<( :x :y :z )>>."),
        Err(ResolveError::Invalid(_))
    ));
}

#[test]
fn a_hand_made_patch_may_not_leave_a_variable_open() {
    let patch = N3Patch {
        inserts: vec![PatTriple {
            subject: PatTerm::Var(oxrdf::Variable::new("x").unwrap()),
            predicate: PatTerm::WhereBlank("y".into()),
            object: PatTerm::WhereBlank("z".into()),
        }],
        ..N3Patch::default()
    };
    assert!(matches!(
        patch.resolve(&HashSet::<&Triple>::new(), usize::MAX),
        Err(ResolveError::Invalid(_))
    ));
}

/// Counts the reads of a graph and fails after `limit` of them.
struct Limited<'g> {
    graph: HashSet<&'g Triple>,
    reads: std::cell::Cell<usize>,
    limit: usize,
}

impl GraphView for Limited<'_> {
    type Error = &'static str;

    fn matches(
        &self,
        pattern: TriplePattern,
    ) -> impl Iterator<Item = Result<Option<Triple>, &'static str>> + '_ {
        // As an index: it looks only at what fits.
        let fitting = self.graph.matches(pattern).filter(|t| *t != Ok(None));
        fitting.map(|t| {
            self.reads.set(self.reads.get() + 1);
            match self.reads.get() > self.limit {
                true => Err("limit"),
                false => t.map_err(|never| match never {}),
            }
        })
    }

    fn estimate(&self, pattern: &TriplePattern) -> usize {
        self.graph
            .matches(pattern.clone())
            .filter(|t| *t != Ok(None))
            .count()
    }
}

fn reads(
    patch: &N3Patch,
    graph: &[Triple],
    limit: usize,
) -> (Result<Changes, ResolveError<&'static str>>, usize) {
    let view = Limited {
        graph: graph.iter().collect(),
        reads: 0.into(),
        limit,
    };
    let result = patch.resolve(&view, usize::MAX);
    (result, view.reads.get())
}

#[test]
fn a_view_can_stop_the_search() {
    let graph = triples(":a :b 1, 2, 3.");
    let patch = read(
        "_:p a solid:InsertDeletePatch; solid:where { :a :b ?x. :a :b ?y }; solid:inserts { :a :c ?x }.",
    )
    .unwrap();
    assert_eq!(
        reads(&patch, &graph, 1).0,
        Err(ResolveError::Graph("limit"))
    );
}

/// Ten conditions over ten triples that never close: ten to the ninth candidates.
#[test]
fn the_caller_limits_the_work() {
    let graph = triples(":a :b 0, 1, 2, 3, 4, 5, 6, 7, 8, 9.");
    let graph: HashSet<_> = graph.iter().collect();
    let open: String = (0..9).map(|i| format!(":a :b ?x{i}. ")).collect();
    let endless = read(&format!(
        "_:p a solid:InsertDeletePatch; solid:where {{ {open} ?x0 :b ?x8 }}; solid:inserts {{ :a :c ?x0 }}."
    ))
    .unwrap();
    assert_eq!(
        endless.resolve(&graph, 100_000),
        Err(ResolveError::TooMuchWork)
    );

    let one = |more: &str| {
        read(&format!(
            "_:p a solid:InsertDeletePatch; solid:deletes {{ :a :b 0 }}; solid:inserts {{ :a :b 10 }}{more}."
        ))
        .unwrap()
    };
    let guarded = one("; solid:where { :a :b 1 }");
    assert_eq!(guarded.resolve(&graph, 1), Err(ResolveError::TooMuchWork));
    assert!(guarded.resolve(&graph, 20).is_ok());
    // Without a where there is no search to limit.
    assert!(one("").resolve(&graph, 0).is_ok());
}

/// A long term is more work each time it is copied.
#[test]
fn long_terms_count_for_more() {
    let graph = triples(&format!(":a :b '{}'.", "x".repeat(100_000)));
    let graph: HashSet<_> = graph.iter().collect();
    let copies = |n: usize| {
        let inserts: String = (0..n).map(|i| format!(":a :c{i} ?x. ")).collect();
        read(&format!(
            "_:p a solid:InsertDeletePatch; solid:where {{ :a :b ?x }}; solid:inserts {{ {inserts} }}."
        ))
        .unwrap()
        .resolve(&graph, 10_000)
    };
    assert!(copies(1).is_ok());
    assert_eq!(copies(100), Err(ResolveError::TooMuchWork));
}

/// The search starts from the narrowest condition and stops at the second mapping.
#[test]
fn the_search_reads_little() {
    let people: String = (0..500)
        .map(|i| format!(":p{i} a :Person; :id {i}. "))
        .collect();
    let graph = triples(&people);
    let one = read(
        "_:p a solid:InsertDeletePatch; solid:where { ?x a :Person. ?x :id ?i. ?x :id 7 };
         solid:inserts { ?x :seen true }.",
    )
    .unwrap();
    let (changes, count) = reads(&one, &graph, usize::MAX);
    assert_eq!(changes.unwrap().inserts, triples(":p7 :seen true."));
    assert!(count <= 4, "{count} reads");
    let many = read(
        "_:p a solid:InsertDeletePatch; solid:where { ?x a :Person. ?y a :Person. ?z a :Person };
         solid:inserts { :a :b :c }.",
    )
    .unwrap();
    let (changes, count) = reads(&many, &graph, usize::MAX);
    assert_eq!(
        changes,
        Err(ResolveError::Conflict(Conflict::MultipleSolutions))
    );
    assert!(count <= 5, "{count} reads");
}

#[test]
fn a_where_may_have_very_many_conditions() {
    let patch = read(&format!(
        "_:p a solid:InsertDeletePatch; solid:where {{ {} }}; solid:inserts {{ :a :b :d }}.",
        ":a :b :c. ".repeat(20_000)
    ))
    .unwrap();
    let graph = triples(":a :b :c.");
    let changes = patch.resolve(&graph.iter().collect::<HashSet<_>>(), usize::MAX);
    assert_eq!(changes.unwrap().inserts, triples(":a :b :d."));
}

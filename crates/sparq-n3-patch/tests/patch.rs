//! What a patch document means, rule by rule (<https://solidproject.org/TR/protocol#n3-patch>).

use oxrdf::{Term, Triple};
use sparq_n3_patch::{
    parse, Changes, Conflict, GraphView, Limits, N3Patch, PatTerm, PatTriple, PatchError,
    ResolveError, Triples,
};

const BASE: &str = "https://pod.example/d";

const UNLIMITED: Limits = Limits {
    steps: usize::MAX,
    copied_text: usize::MAX,
};

fn steps(steps: usize) -> Limits {
    Limits { steps, ..UNLIMITED }
}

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
        .resolve(&Triples::new(&graph), UNLIMITED)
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
            "where is a described blank node",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where [ :a :b ]."),
        ),
        (
            "where is a list",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where ( :a :b )."),
        ),
        (
            "where is an empty list",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where ()."),
        ),
        (
            "where is a labelled blank node",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where _:w."),
        ),
        (
            "where is a blank node whose label is a large number",
            format!(
                "_:p a solid:InsertDeletePatch; {ok}; solid:where _:a1b2c3d4e5f60718293a4b5c6d7e8f90."
            ),
        ),
        (
            "where is a path",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where :a!:b."),
        ),
        (
            "where is a longer path",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where :a!:b^:c."),
        ),
        (
            "where is a blank node with a label that is a number",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where _:f."),
        ),
        (
            "where is a labelled blank node, described",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:where _:w. _:w :a :b."),
        ),
        (
            "deletes is a described blank node",
            format!("_:p a solid:InsertDeletePatch; {ok}; solid:deletes [ :a :b ]."),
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
    .resolve(&Triples::new(&graph), UNLIMITED)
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
        patch.resolve(&Triples::new(&[]), UNLIMITED),
        Err(ResolveError::Invalid(_))
    ));
}

/// Counts the reads of a graph and fails after `limit` of them.
struct Limited<'g> {
    graph: Triples<'g>,
    reads: std::cell::Cell<usize>,
    limit: usize,
}

impl GraphView for Limited<'_> {
    type Id = usize;
    type Error = &'static str;

    fn id(&self, term: &Term) -> Option<usize> {
        self.graph.id(term)
    }

    fn term(&self, id: usize) -> Term {
        self.graph.term(id)
    }

    fn matches(
        &self,
        pattern: [Option<usize>; 3],
    ) -> impl Iterator<Item = Result<[usize; 3], &'static str>> + '_ {
        self.graph.matches(pattern).map(|t| {
            self.reads.set(self.reads.get() + 1);
            match self.reads.get() > self.limit {
                true => Err("limit"),
                false => t.map_err(|never| match never {}),
            }
        })
    }

    fn estimate(&self, pattern: [Option<usize>; 3]) -> usize {
        self.graph.estimate(pattern)
    }
}

fn reads(
    patch: &N3Patch,
    graph: &[Triple],
    limit: usize,
) -> (Result<Changes, ResolveError<&'static str>>, usize) {
    let view = Limited {
        graph: Triples::new(graph),
        reads: 0.into(),
        limit,
    };
    let result = patch.resolve(&view, UNLIMITED);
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

/// Nine conditions over a cycle of ten, whose ends never meet in one triple.
#[test]
fn the_caller_limits_the_work() {
    let numbers = triples(":a :b 0, 1, 2, 3, 4, 5, 6, 7, 8, 9.");
    let clique: String = (0..100)
        .map(|i| format!(":n{} :to :n{}. ", i / 10, i % 10))
        .collect();
    let clique = triples(&format!("{clique} :a :end :a."));
    let path: String = (0..9).map(|i| format!("?x{i} :to ?x{}. ", i + 1)).collect();
    let endless = read(&format!(
        "_:p a solid:InsertDeletePatch; solid:where {{ {path} ?x9 :end ?x0 }}; solid:inserts {{ :a :c ?x0 }}."
    ))
    .unwrap();
    // The rarest condition is first, so this one is over at once.
    let ended = endless.resolve(&Triples::new(&clique), steps(10));
    assert_eq!(ended, Err(ResolveError::Conflict(Conflict::NoSolution)));
    let ends: String = (0..200)
        .map(|i| format!(":n{} :end :z{i}. ", i % 10))
        .collect();
    let ends = [clique, triples(&ends)].concat();
    assert!(matches!(
        endless.resolve(&Triples::new(&ends), steps(100_000)),
        Err(ResolveError::Limit(_))
    ));

    let one = |more: &str| {
        read(&format!(
            "_:p a solid:InsertDeletePatch; solid:deletes {{ :a :b 0 }}; solid:inserts {{ :a :b 10 }}{more}."
        ))
        .unwrap()
    };
    let numbers = Triples::new(&numbers);
    let guarded = one("; solid:where { :a :b 1 }");
    let refused = guarded.resolve(&numbers, steps(1));
    assert!(matches!(refused, Err(ResolveError::Limit(_))));
    assert!(guarded.resolve(&numbers, steps(3)).is_ok());
    // Without a where there is no search to limit.
    assert!(one("").resolve(&numbers, steps(0)).is_ok());
}

/// A part with two mappings decides the answer, whatever the part whose search is cut off has.
#[test]
fn several_mappings_of_one_part_are_enough() {
    let graph = triples(":a :b 1, 2. :a :c 1, 2, 3, 4. :z :d 5.");
    let patch = read(
        "_:p a solid:InsertDeletePatch;
         solid:where { :a :b ?x. ?y :c ?i. ?z :d ?i }; solid:inserts { :a :e 1 }.",
    )
    .unwrap();
    let conflict = |limits| match patch.resolve(&Triples::new(&graph), limits) {
        Err(ResolveError::Conflict(c)) => c,
        other => panic!("expected a conflict, got {other:?}"),
    };
    assert_eq!(conflict(steps(3)), Conflict::MultipleSolutions);
    assert_eq!(conflict(UNLIMITED), Conflict::NoSolution);
}

/// The caller limits the text that variables copy, and only that.
#[test]
fn the_caller_limits_the_copied_text() {
    let long = "x".repeat(100_000);
    let graph = triples(&format!(":a :b '{long}'."));
    let copies = |n: usize| {
        let inserts: String = (0..n).map(|i| format!(":a :c{i} ?x. ")).collect();
        let limits = Limits {
            copied_text: 1_000_000,
            ..UNLIMITED
        };
        read(&format!(
            "_:p a solid:InsertDeletePatch; solid:where {{ :a :b ?x }}; solid:inserts {{ {inserts} }}."
        ))
        .unwrap()
        .resolve(&Triples::new(&graph), limits)
    };
    assert!(copies(9).is_ok());
    assert!(matches!(copies(10), Err(ResolveError::Limit(_))));
    let spelled_out = read(&format!(
        "_:p a solid:InsertDeletePatch; solid:inserts {{ :a :c '{long}' }}."
    ));
    let none = Limits {
        steps: 0,
        copied_text: 0,
    };
    let changes = spelled_out.unwrap().resolve(&Triples::new(&graph), none);
    assert_eq!(changes.unwrap().inserts.len(), 1);
}

/// A document is refused for what its terms expand to and how deep they nest, not only its size.
#[test]
fn a_document_that_expands_or_nests_too_far_is_refused() {
    let deep = format!(
        "_:p a solid:InsertDeletePatch; solid:where {{ :a :b {}:c{} }}; solid:inserts {{ :a :b :c }}.",
        "<<( :a :b ".repeat(20_000),
        " )>>".repeat(20_000)
    );
    let wide = format!(
        "@prefix l: <http://h/{}/>. _:p a solid:InsertDeletePatch; solid:inserts {{ {} }}.",
        "a".repeat(100_000),
        (0..2_000)
            .map(|i| format!("l:s{i} l:p l:o. "))
            .collect::<String>()
    );
    for description in [deep, wide] {
        assert!(matches!(read(&description), Err(PatchError::Syntax(_))));
    }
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
    assert!(count <= 6, "{count} reads");
}

#[test]
fn a_where_may_have_very_many_conditions() {
    let patch = read(&format!(
        "_:p a solid:InsertDeletePatch; solid:where {{ {} }}; solid:inserts {{ :a :b :d }}.",
        ":a :b :c. ".repeat(20_000)
    ))
    .unwrap();
    let graph = triples(":a :b :c.");
    let changes = patch.resolve(&Triples::new(&graph), UNLIMITED);
    assert_eq!(changes.unwrap().inserts, triples(":a :b :d."));
}

#[test]
fn a_formula_cannot_be_the_patch_resource() {
    let result = read("{ :a :b :c } a solid:InsertDeletePatch; solid:inserts { :a :b :d }.");
    assert!(matches!(result, Err(PatchError::Invalid(_))), "{result:?}");
}

#[test]
fn unrelated_types_do_not_describe_a_second_patch() {
    let patch =
        read(":doc a :Report. <#edit> a solid:InsertDeletePatch; solid:inserts { :a :b :c }.")
            .unwrap();
    let changes = patch.resolve(&Triples::new(&[]), UNLIMITED).unwrap();
    assert_eq!(changes.inserts, triples(":a :b :c."));
}

#[test]
fn errors_identify_the_variable_or_missing_delete() {
    let error = read("_:p a solid:InsertDeletePatch; solid:inserts { :a :b ?age }.").unwrap_err();
    let message = error.to_string();
    assert!(message.contains("?age") && message.contains("solid:where"));
    let missing = conflict("solid:deletes { :a :b :c }", "").to_string();
    assert!(missing.contains("solid:deletes") && missing.contains("not present"));
}

#[test]
fn a_custom_view_checks_the_whole_delete_and_propagates_errors() {
    let graph = triples(":a :p :x. :b :p :y.");
    let present = read("_:p a solid:InsertDeletePatch; solid:deletes { :a :p :x }.").unwrap();
    let absent = read("_:p a solid:InsertDeletePatch; solid:deletes { :a :p :y }.").unwrap();

    assert_eq!(
        reads(&present, &graph, 1).0.unwrap().deletes,
        triples(":a :p :x.")
    );
    assert_eq!(
        reads(&absent, &graph, 1).0,
        Err(ResolveError::Conflict(Conflict::MissingDelete))
    );
    assert_eq!(
        reads(&present, &graph, 0).0,
        Err(ResolveError::Graph("limit"))
    );
}

#[test]
fn the_copy_limit_counts_the_whole_term_in_both_templates() {
    let patch = read(
        "_:p a solid:InsertDeletePatch; solid:where { :a :p ?v };
         solid:deletes { :a :p ?v }; solid:inserts { :a :q ?v }.",
    )
    .unwrap();
    for (term, bytes) in [
        // Three five-byte IRIs per copy.
        ("<<( <urn:s> <urn:p> <urn:o> )>>", 30),
        // Each copy includes the rdf:langString IRI, the UTF-8 value and the language tag.
        ("'é'@fr", 114),
    ] {
        let graph = triples(&format!(":a :p {term}."));
        let view = Triples::new(&graph);
        let copy = |copied_text| {
            patch.resolve(
                &view,
                Limits {
                    copied_text,
                    ..UNLIMITED
                },
            )
        };
        assert!(
            matches!(copy(bytes - 1), Err(ResolveError::Limit(_))),
            "{term}"
        );
        let changes = copy(bytes).unwrap();
        assert_eq!(changes.deletes, graph);
        assert_eq!(changes.inserts, triples(&format!(":a :q {term}.")));
    }
}

#[test]
fn a_bound_condition_can_rule_out_a_join_within_the_step_limit() {
    let patch = read(
        "_:p a solid:InsertDeletePatch;
         solid:where { ?x :id 1; :likes ?y; :status :open };
         solid:inserts { ?x :chose ?y }.",
    )
    .unwrap();
    let graph = triples(":a :id 1; :likes :b, :c. :b :status :open. :c :status :open.");
    // After finding :a, the status check rules it out without reading its likes.
    assert_eq!(
        patch.resolve(&Triples::new(&graph), steps(3)),
        Err(ResolveError::Conflict(Conflict::NoSolution))
    );
}

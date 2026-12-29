//! Patches with the one outcome every server that takes them must give: the shared half of the
//! differential test. `sparq-server/tests/gsp_patch.rs` and `sparq-lws-core/tests/suite/ldp_http.rs`
//! include this file and send each case over HTTP, so the two agree with it and with each other.

use oxrdf::graph::CanonicalizationAlgorithm;
use oxrdf::Graph;

/// Where each case's graph lives, and so the base of its patch.
pub const TARGET: &str = "https://pod.example/alice/data";

const PREFIXES: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#>. @prefix : <#>.";
const STORED_PREFIX: &str = "@prefix : <https://pod.example/alice/data#>.";

pub struct Case {
    pub name: &'static str,
    before: &'static str,
    patch: &'static str,
    pub status: u16,
    /// The graph afterwards; `None` for "as it was".
    after: Option<&'static str>,
}

impl Case {
    /// The Turtle to store first.
    pub fn stored(&self) -> String {
        format!("{STORED_PREFIX} {}", self.before)
    }

    /// The `text/n3` body to send.
    pub fn body(&self) -> String {
        format!("{PREFIXES} {}", self.patch)
    }

    /// Checks what a server answered and the Turtle (or N-Triples) it serves afterwards.
    pub fn check(&self, status: u16, served: &str) {
        assert_eq!(status, self.status, "{}: status", self.name);
        let expected = format!("{STORED_PREFIX} {}", self.after.unwrap_or(self.before));
        assert_eq!(graph(served), graph(&expected), "{}: graph", self.name);
    }
}

/// The parsed graph, blank node labels aside.
fn graph(turtle: &str) -> Graph {
    let mut graph: Graph = oxttl::TurtleParser::new()
        .with_base_iri(TARGET)
        .unwrap()
        .for_slice(turtle.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap();
    graph.canonicalize(CanonicalizationAlgorithm::Unstable);
    graph
}

/// A stored document and a patch whose `solid:where` takes more work than a server may do, which is
/// a `422`: a cycle of odd length, in a graph with two sides. There is none, and finding that out
/// takes a search of every path.
pub fn too_much_work() -> (String, String) {
    let stored: String = (0..40 * 40)
        .map(|i| (i / 40, i % 40))
        .map(|(a, b)| format!(":a{a} :to :b{b}. :b{b} :to :a{a}. "))
        .collect();
    let cycle: String = (0..9)
        .map(|i| format!("?x{i} :to ?x{}. ", (i + 1) % 9))
        .collect();
    let patch = format!(
        "_:p a solid:InsertDeletePatch; solid:where {{ {cycle} }}; solid:inserts {{ :a :c 1 }}."
    );
    (
        format!("{STORED_PREFIX} {stored}"),
        format!("{PREFIXES} {patch}"),
    )
}

const fn applied(
    name: &'static str,
    before: &'static str,
    patch: &'static str,
    after: &'static str,
) -> Case {
    Case {
        name,
        before,
        patch,
        status: 204,
        after: Some(after),
    }
}

const fn refused(
    name: &'static str,
    status: u16,
    before: &'static str,
    patch: &'static str,
) -> Case {
    Case {
        name,
        before,
        patch,
        status,
        after: None,
    }
}

const PEOPLE: &str = ":a :name 'Ann'; :age 30. :b :name 'Bob'; :age 30.";

pub const CASES: &[Case] = &[
    applied(
        "insert",
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:inserts { :a :nick 'A' }.",
        ":a :name 'Ann'; :age 30; :nick 'A'. :b :name 'Bob'; :age 30.",
    ),
    applied(
        "insert of a triple that is there",
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:inserts { :a :age 30 }.",
        PEOPLE,
    ),
    applied(
        "delete",
        PEOPLE,
        "<> a solid:InsertDeletePatch; solid:deletes { :b :name 'Bob'; :age 30 }.",
        ":a :name 'Ann'; :age 30.",
    ),
    applied(
        "delete and insert of one triple",
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:deletes { :a :age 30 }; solid:inserts { :a :age 30 }.",
        PEOPLE,
    ),
    applied(
        "one solution",
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { ?x :name 'Ann'; :age ?old };
         solid:deletes { ?x :age ?old }; solid:inserts { ?x :age 31 }.",
        ":a :name 'Ann'; :age 31. :b :name 'Bob'; :age 30.",
    ),
    applied(
        "a ground condition that holds",
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { :a :age 30 }; solid:inserts { :a :ok true }.",
        ":a :name 'Ann'; :age 30; :ok true. :b :name 'Bob'; :age 30.",
    ),
    applied(
        "an empty where",
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where {}; solid:deletes { :a :age 30 }.",
        ":a :name 'Ann'. :b :name 'Bob'; :age 30.",
    ),
    applied(
        "a blank node of the graph, reached by a variable",
        ":a :address [ :city 'Ghent' ].",
        "_:p a solid:InsertDeletePatch; solid:where { :a :address ?x. ?x :city ?c };
         solid:deletes { ?x :city ?c }; solid:inserts { ?x :city 'Leuven' }.",
        ":a :address [ :city 'Leuven' ].",
    ),
    applied(
        "a blank node in where",
        ":a :knows :b. :b :name 'Bob'.",
        "_:p a solid:InsertDeletePatch; solid:where { :a :knows _:x. _:x :name ?n };
         solid:inserts { :a :friend ?n }.",
        ":a :knows :b; :friend 'Bob'. :b :name 'Bob'.",
    ),
    applied(
        "tagged and typed literals",
        ":a :label 'hallo'@nl; :size '1.50'^^<http://www.w3.org/2001/XMLSchema#decimal>.",
        "_:p a solid:InsertDeletePatch; solid:deletes { :a :label 'hallo'@nl; :size 1.50 };
         solid:inserts { :a :label 'hello \"you\"\\n'@en }.",
        ":a :label 'hello \"you\"\\n'@en.",
    ),
    refused(
        "no solution",
        409,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { ?x :name 'Cy' }; solid:inserts { ?x :age 1 }.",
    ),
    refused(
        "no solution on an empty graph",
        409,
        "",
        "_:p a solid:InsertDeletePatch; solid:where { ?x :name ?y }; solid:inserts { ?x :age 1 }.",
    ),
    refused(
        "several solutions",
        409,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { ?x :age 30 }; solid:deletes { ?x :age 30 }.",
    ),
    refused(
        "several solutions by a variable that is not used",
        409,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { :a :age ?n. ?x :age ?n };
         solid:inserts { :a :nick 'A' }.",
    ),
    refused(
        "a missing delete",
        409,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:deletes { :a :age 31 }; solid:inserts { :a :age 32 }.",
    ),
    refused(
        "one of two deletes missing",
        409,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:deletes { :a :age 30. :a :age 31 }.",
    ),
    refused(
        "a missing delete of a solution",
        409,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { ?x :name 'Ann' }; solid:deletes { ?x :nick 'A' }.",
    ),
    refused(
        "a literal subject from a solution",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { :a :name ?n }; solid:inserts { ?n :of :a }.",
    ),
    refused(
        "a blank node to insert",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:inserts { :a :address [ :city 'Ghent' ] }.",
    ),
    refused(
        "a blank node to delete",
        422,
        ":a :address [ :city 'Ghent' ].",
        "_:p a solid:InsertDeletePatch; solid:deletes { _:x :city 'Ghent' }.",
    ),
    refused(
        "a blank node shared by where and inserts",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { _:x :name 'Ann' }; solid:inserts { _:x :age 1 }.",
    ),
    refused(
        "a variable that where does not have",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where { ?x :name 'Ann' }; solid:inserts { ?y :age 1 }.",
    ),
    refused("not N3", 422, PEOPLE, "_:p a solid:InsertDeletePatch; solid:inserts { :a "),
    refused("an empty document", 422, PEOPLE, ""),
    refused("no patch", 422, PEOPLE, ":a :age 31."),
    refused(
        "an untyped patch",
        422,
        PEOPLE,
        "_:p solid:inserts { :a :nick 'A' }.",
    ),
    refused(
        "two patches",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:inserts { :a :nick 'A' }.
         _:q a solid:InsertDeletePatch; solid:inserts { :b :nick 'B' }.",
    ),
    refused(
        "a repeated property",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:inserts { :a :nick 'A' }, { :b :nick 'B' }.",
    ),
    refused(
        "a nested formula",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:inserts { :a :says { :b :nick 'B' } }.",
    ),
    refused(
        "a where that is not a formula",
        422,
        PEOPLE,
        "_:p a solid:InsertDeletePatch; solid:where [ :name 'Cy' ]; solid:deletes { :a :age 30 }.",
    ),
    refused("nothing to do", 422, PEOPLE, "_:p a solid:InsertDeletePatch."),
];

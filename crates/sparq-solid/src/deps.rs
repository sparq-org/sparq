//! Which reasoning-input documents each access-control document's grants can depend on, and
//! the reverse (issue #5312; `research/solid-pod-scoped-materializer-design.md` §5.2).
//!
//! The reasoner reads the control documents of one system plus, for WAC, the group documents
//! an `acl:agentGroup` names. The loader keeps a document's triple only when it describes one
//! of the document's own nodes (`loader::admits`): a blank node, which it skolemizes per
//! document, or an IRI whose fragment-stripped document is the document itself. Two documents'
//! facts therefore meet only where one names a node of the other, so a document depends on
//! the document of every IRI it names, in any position. [`ControlDeps::build`] follows those
//! references to a fixpoint. A reference counts whether or not its document exists: an ACP
//! reference to a document the loader does not read withholds the referrer, and a WAC group
//! document grants once it is created, so creating either must reach the referrer through
//! [`ControlDeps::reverse`].
//!
//! Outside the index, by construction:
//! - the container hierarchy (WAC inheritance, ACP member access controls, withheld
//!   subtrees, the resource enumeration) never leaves an origin: each walks
//!   [`parent_iris`](crate::loader::parent_iris), which stops at the authority root. So
//!   [`ControlDeps::closure`] takes every control document at the origin, and every one that
//!   governs a resource there (a resource with no path, `https://a.ex`, has its control
//!   document `https://a.ex.acl` at another origin);
//! - the trusted creator/owner and credential channels, which are not document content;
//! - the global residue, which a scoped materializer carries outside every origin's slice
//!   (design record §3.2, §4): the candidate seeds (`solidx:isCandAgent`, `isCandClient`,
//!   `isCandIssuer`) that every policy adds to and every lattice-top matcher reads, with the
//!   matcher accept-set facts they widen in the view (decision-inert by the record's §2.3),
//!   and the WAC `auth:acceptedAcl` marks the loader puts on every resource with an accepted
//!   ACL once any ACL is rejected (a resource's walk to its governing ACL stays in its origin,
//!   and only that origin's ACLs mark it rejected);
//! - `solidx:isWebId` markers: the loader marks an agent wherever a document names it, and
//!   every rule that reads a marker binds the agent from a fact whose own source marks it, so
//!   a marker another document also produces changes nothing
//!   (`every_web_id_marker_a_rule_reads_comes_with_its_binding`).
//!
//! The tests' `check_closures` checks the whole claim on a WAC and an ACP pod.

use crate::loader::{
    control_target, graph_iri, graph_triples, group_doc_of, iri_origin, reads_as_control,
    referenced_group_docs, System, ACL_SUFFIX, ACR_SUFFIX,
};
use oxrdf::Term;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::Graph;

/// The dependency graph between the reasoning-input documents of one access-control system.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ControlDeps {
    /// Stored control document → every other document its grants can depend on, stored or not.
    pub forward: FxHashMap<String, FxHashSet<String>>,
    /// Document → every stored control document that depends on it.
    pub reverse: FxHashMap<String, FxHashSet<String>>,
}

impl ControlDeps {
    /// The dependencies among `graph`'s reasoning-input documents for `system`.
    pub(crate) fn build(graph: &Graph, system: System) -> Self {
        let suffix = if system == System::Wac {
            ACL_SUFFIX
        } else {
            ACR_SUFFIX
        };
        // Every group document a control document names, stored or not (an over-approximation:
        // the loader reads only those an accepted ACL names).
        let groups = if system == System::Wac {
            referenced_group_docs(graph)
        } else {
            FxHashSet::default()
        };
        // A document a write to it alone can make the reasoner read.
        let input = |iri: &str| reads_as_control(iri, suffix) || groups.contains(iri);
        // Each stored input document → the other input documents it names.
        let mut refs: FxHashMap<String, FxHashSet<String>> = FxHashMap::default();
        for (name, sub) in graph.named() {
            let Some(iri) = graph_iri(name).filter(|iri| input(iri)) else {
                continue;
            };
            let named = refs.entry(iri.to_owned()).or_default();
            for t in graph_triples(sub) {
                for x in &t {
                    named_documents(x, &mut |doc| {
                        if doc != iri && input(doc) && !named.contains(doc) {
                            named.insert(doc.to_owned());
                        }
                    });
                }
            }
        }

        let mut deps = ControlDeps::default();
        for control in refs.keys().filter(|d| reads_as_control(d, suffix)) {
            let mut seen: FxHashSet<&str> = FxHashSet::default();
            let mut todo = vec![control.as_str()];
            while let Some(d) = todo.pop() {
                for n in refs.get(d).into_iter().flatten() {
                    if n != control && seen.insert(n) {
                        todo.push(n);
                    }
                }
            }
            for d in &seen {
                deps.reverse
                    .entry((*d).to_owned())
                    .or_default()
                    .insert(control.clone());
            }
            deps.forward.insert(
                control.clone(),
                seen.into_iter().map(str::to_owned).collect(),
            );
        }
        deps
    }

    /// `closure(O)` of the design record: the documents `origin`'s slice of the auth view can
    /// depend on, being every stored control document at `origin` or governing a resource at
    /// `origin`, and everything each depends on. A write to a document also changes its own
    /// origin's slice, in here or not.
    pub(crate) fn closure(&self, origin: &str) -> FxHashSet<&str> {
        self.forward
            .iter()
            .filter(|(d, _)| iri_origin(d) == origin || iri_origin(control_target(d)) == origin)
            .flat_map(|(d, on)| std::iter::once(d).chain(on))
            .map(String::as_str)
            .collect()
    }
}

/// Call `f` with the document of every IRI in `t`: itself, a literal's datatype, or one inside
/// a triple term.
fn named_documents(t: &Term, f: &mut impl FnMut(&str)) {
    match t {
        Term::NamedNode(n) => f(group_doc_of(n.as_str())),
        Term::BlankNode(_) => {}
        Term::Literal(l) => f(group_doc_of(l.datatype().as_str())),
        Term::Triple(tt) => {
            named_documents(&tt.subject.clone().into(), f);
            f(group_doc_of(tt.predicate.as_str()));
            named_documents(&tt.object, f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::NamedNode;
    use std::collections::BTreeSet;

    fn deps(nq: &str, system: System) -> ControlDeps {
        ControlDeps::build(&Graph::load_dataset(nq, "nquads").expect("loads"), system)
    }

    fn set(xs: &[&str]) -> FxHashSet<String> {
        xs.iter().map(|x| (*x).to_owned()).collect()
    }

    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const VCARD: &str = "http://www.w3.org/2006/vcard/ns#";
    const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

    #[test]
    fn a_pod_that_references_nothing_depends_on_nothing() {
        let d = deps(&crate::wac_fixture(), System::Wac);
        assert!(!d.forward.is_empty());
        for (acl, on) in &d.forward {
            assert!(on.iter().all(|x| !x.ends_with(".acl")), "{acl} -> {on:?}");
        }
    }

    #[test]
    fn a_group_document_is_a_dependency_and_its_readers_are_reverse_edges() {
        let nq = format!(
            "<https://a.ex/.acl#r> <{ACL}agentGroup> <https://g.ex/team#t> <https://a.ex/.acl> .\n\
             <https://b.ex/.acl#r> <{ACL}agentGroup> <https://g.ex/team#t> <https://b.ex/.acl> .\n\
             <https://c.ex/.acl#r> <{ACL}agent> <https://c.ex/me> <https://c.ex/.acl> .\n\
             <https://g.ex/team#t> <{VCARD}hasMember> <https://m.ex/me> <https://g.ex/team> .\n"
        );
        let d = deps(&nq, System::Wac);
        assert_eq!(d.forward["https://a.ex/.acl"], set(&["https://g.ex/team"]));
        assert_eq!(d.forward["https://c.ex/.acl"], set(&[]));
        assert_eq!(
            d.reverse["https://g.ex/team"],
            set(&["https://a.ex/.acl", "https://b.ex/.acl"])
        );
    }

    #[test]
    fn acp_indirection_follows_policies_and_matchers_across_documents() {
        let nq = format!(
            "<https://b.ex/.acr> <{ACP}accessControl> <https://b.ex/.acr#c> <https://b.ex/.acr> .\n\
             <https://b.ex/.acr#c> <{ACP}apply> <https://a.ex/.acr#pol> <https://b.ex/.acr> .\n\
             <https://a.ex/.acr#pol> <{ACP}allOf> <https://m.ex/.acr#m> <https://a.ex/.acr> .\n\
             <https://m.ex/.acr#m> <{ACP}agent> <https://alice.ex/me> <https://m.ex/.acr> .\n\
             <https://z.ex/.acr#other> <{ACP}agent> <https://alice.ex/me> <https://z.ex/.acr> .\n"
        );
        let d = deps(&nq, System::Acp);
        assert_eq!(
            d.forward["https://b.ex/.acr"],
            set(&["https://a.ex/.acr", "https://m.ex/.acr"])
        );
        assert_eq!(d.forward["https://a.ex/.acr"], set(&["https://m.ex/.acr"]));
        assert_eq!(
            d.forward["https://z.ex/.acr"],
            set(&[]),
            "naming the same agent links nothing"
        );
        assert_eq!(
            d.reverse["https://m.ex/.acr"],
            set(&["https://a.ex/.acr", "https://b.ex/.acr"])
        );
        let closure: BTreeSet<&str> = d.closure("https://b.ex").into_iter().collect();
        assert_eq!(
            closure,
            BTreeSet::from([
                "https://a.ex/.acr",
                "https://b.ex/.acr",
                "https://m.ex/.acr"
            ])
        );
    }

    /// The loader withholds an ACR that references a document it does not read, and reads a
    /// group document as soon as it exists, so creating the document changes the referrer.
    #[test]
    fn a_referenced_document_that_is_not_stored_yet_is_a_dependency() {
        let acp = format!(
            "<https://c.ex/.acr#c> <{ACP}apply> <https://x.ex/.acr#pol> <https://c.ex/.acr> .\n\
             <https://c.ex/.acr#c> <{ACP}apply> <https://x.ex/policies#pol> <https://c.ex/.acr> .\n"
        );
        let d = deps(&acp, System::Acp);
        assert_eq!(d.forward["https://c.ex/.acr"], set(&["https://x.ex/.acr"]));
        assert_eq!(d.reverse["https://x.ex/.acr"], set(&["https://c.ex/.acr"]));
        let wac = format!(
            "<https://c.ex/.acl#r> <{ACL}agentGroup> <https://h.ex/team#t> <https://c.ex/.acl> .\n"
        );
        let d = deps(&wac, System::Wac);
        assert_eq!(d.forward["https://c.ex/.acl"], set(&["https://h.ex/team"]));
        assert_eq!(d.reverse["https://h.ex/team"], set(&["https://c.ex/.acl"]));
    }

    #[test]
    fn the_other_systems_documents_are_not_inputs() {
        let nq = format!(
            "<https://a.ex/.acl#r> <{ACL}agent> <https://p.ex/.acr#pol> <https://a.ex/.acl> .\n\
             <https://p.ex/.acr#pol> <{ACP}allow> <{ACL}Read> <https://p.ex/.acr> .\n"
        );
        let wac = deps(&nq, System::Wac);
        assert_eq!(wac.forward["https://a.ex/.acl"], set(&[]));
        assert!(!wac.forward.contains_key("https://p.ex/.acr"));
    }

    /// Documents that name each other, or themselves, each depend on the others and never on
    /// themselves, and the build terminates.
    #[test]
    fn a_reference_cycle_terminates_and_excludes_each_document_from_its_own_set() {
        let nq = format!(
            "<https://a.ex/.acr#c> <{ACP}apply> <https://b.ex/.acr#p> <https://a.ex/.acr> .\n\
             <https://a.ex/.acr#c> <{ACP}apply> <https://a.ex/.acr#p> <https://a.ex/.acr> .\n\
             <https://b.ex/.acr#c> <{ACP}apply> <https://c.ex/.acr#p> <https://b.ex/.acr> .\n\
             <https://c.ex/.acr#c> <{ACP}apply> <https://a.ex/.acr#p> <https://c.ex/.acr> .\n"
        );
        let d = deps(&nq, System::Acp);
        let (a, b, c) = (
            "https://a.ex/.acr",
            "https://b.ex/.acr",
            "https://c.ex/.acr",
        );
        for (doc, others) in [(a, [b, c]), (b, [a, c]), (c, [a, b])] {
            assert_eq!(d.forward[doc], set(&others), "{doc}");
            assert_eq!(d.reverse[doc], set(&others), "{doc}");
        }
    }

    /// A control document whose resource has no path sits at another origin than the resource,
    /// and the resource's origin's closure takes it.
    #[test]
    fn the_closure_takes_the_control_document_of_a_resource_with_no_path() {
        let nq = format!(
            "<https://q.ex.acr#c> <{ACP}apply> <https://p.ex/.acr#p> <https://q.ex.acr> .\n"
        );
        let d = deps(&nq, System::Acp);
        let closure: BTreeSet<&str> = d.closure("https://q.ex").into_iter().collect();
        assert_eq!(
            closure,
            BTreeSet::from(["https://p.ex/.acr", "https://q.ex.acr"])
        );
        assert!(d.closure("https://q.ex.acr").contains("https://q.ex.acr"));
    }

    const ALICE: &str = "https://alice.ex/me";
    const MALLORY: &str = "https://mallory.ex/me";

    /// A pod spread over several origins: N-Quads lines.
    fn wac_pod() -> String {
        let auth = |doc: &str, id: &str, who: &str, root: &str, modes: &[&str]| {
            let n = format!("<{doc}#{id}>");
            let mut s = format!(
                "{n} <{RDF_TYPE}> <{ACL}Authorization> <{doc}> .\n\
                 {n} {who} <{doc}> .\n\
                 {n} <{ACL}accessTo> <{root}> <{doc}> .\n\
                 {n} <{ACL}default> <{root}> <{doc}> .\n"
            );
            for m in modes {
                s += &format!("{n} <{ACL}mode> <{ACL}{m}> <{doc}> .\n");
            }
            s
        };
        let group = |g: &str| format!("<{ACL}agentGroup> <{g}>");
        let agent = |a: &str| format!("<{ACL}agent> <{a}>");
        [
            auth("https://a.ex/.acl", "team", &group("https://g.ex/team#t"), "https://a.ex/", &["Read"]),
            auth("https://a.ex/.acl", "own", &agent(ALICE), "https://a.ex/", &["Control"]),
            auth("https://b.ex/.acl", "r", &agent(ALICE), "https://b.ex/", &["Read"]),
            auth("https://g.ex/.acl", "o", &agent("https://carol.ex/me"), "https://g.ex/", &["Read"]),
            auth("https://c.ex/.acl", "r", &group("https://h.ex/team#t"), "https://c.ex/", &["Read"]),
            // A resource with no path, governed from another origin's name.
            auth("https://q.ex.acl", "r", &agent(ALICE), "https://q.ex", &["Read"]),
            format!("<https://g.ex/team#t> <{VCARD}hasMember> <https://bob.ex/me> <https://g.ex/team> .\n"),
            resources(&["https://a.ex/doc", "https://b.ex/doc", "https://c.ex/doc", "https://q.ex"]),
        ]
        .concat()
    }

    fn acp_pod() -> String {
        let q = |s: &str, p: &str, o: &str, doc: &str| format!("<{s}> <{p}> <{o}> <{doc}> .\n");
        let mut nq = String::new();
        // a: applies p's policies, one of them resource-scoped (CreatorAgent), to its resources.
        let a = "https://a.ex/.acr";
        nq += &q(a, &format!("{ACP}accessControl"), &format!("{a}#c"), a);
        nq += &q(
            a,
            &format!("{ACP}memberAccessControl"),
            &format!("{a}#c"),
            a,
        );
        nq += &q(
            &format!("{a}#c"),
            &format!("{ACP}apply"),
            "https://p.ex/.acr#pol",
            a,
        );
        nq += &q(
            &format!("{a}#c"),
            &format!("{ACP}apply"),
            "https://p.ex/.acr#cpol",
            a,
        );
        // p: the shared policies, and its own control applying the resource-scoped one.
        let p = "https://p.ex/.acr";
        nq += &q(p, &format!("{ACP}accessControl"), &format!("{p}#c"), p);
        nq += &q(
            p,
            &format!("{ACP}memberAccessControl"),
            &format!("{p}#c"),
            p,
        );
        nq += &q(
            &format!("{p}#c"),
            &format!("{ACP}apply"),
            &format!("{p}#cpol"),
            p,
        );
        nq += &q(
            &format!("{p}#pol"),
            &format!("{ACP}allow"),
            &format!("{ACL}Read"),
            p,
        );
        nq += &q(
            &format!("{p}#pol"),
            &format!("{ACP}allOf"),
            "https://m.ex/.acr#m",
            p,
        );
        nq += &q(
            &format!("{p}#cpol"),
            &format!("{ACP}allow"),
            &format!("{ACL}Write"),
            p,
        );
        nq += &q(
            &format!("{p}#cpol"),
            &format!("{ACP}allOf"),
            &format!("{p}#cm"),
            p,
        );
        nq += &q(
            &format!("{p}#cpol"),
            &format!("{ACP}noneOf"),
            &format!("{p}#ex"),
            p,
        );
        nq += &q(
            &format!("{p}#cm"),
            &format!("{ACP}agent"),
            &format!("{ACP}CreatorAgent"),
            p,
        );
        nq += &q(
            &format!("{p}#ex"),
            &format!("{ACP}agent"),
            "https://eve.ex/me",
            p,
        );
        // m: the matcher p uses, and its own authenticated-with-exception policy.
        let m = "https://m.ex/.acr";
        nq += &q(&format!("{m}#m"), &format!("{ACP}agent"), ALICE, m);
        nq += &q(m, &format!("{ACP}accessControl"), &format!("{m}#c"), m);
        nq += &q(
            &format!("{m}#c"),
            &format!("{ACP}apply"),
            &format!("{m}#pol"),
            m,
        );
        nq += &q(
            &format!("{m}#pol"),
            &format!("{ACP}allow"),
            &format!("{ACL}Read"),
            m,
        );
        nq += &q(
            &format!("{m}#pol"),
            &format!("{ACP}allOf"),
            &format!("{m}#any"),
            m,
        );
        nq += &q(
            &format!("{m}#pol"),
            &format!("{ACP}noneOf"),
            &format!("{m}#no"),
            m,
        );
        nq += &q(
            &format!("{m}#any"),
            &format!("{ACP}agent"),
            &format!("{ACP}AuthenticatedAgent"),
            m,
        );
        nq += &q(
            &format!("{m}#no"),
            &format!("{ACP}agent"),
            "https://bob.ex/me",
            m,
        );
        // b: names the same agent as m and a concrete client (a candidate seed).
        let b = "https://b.ex/.acr";
        nq += &q(b, &format!("{ACP}accessControl"), &format!("{b}#c"), b);
        nq += &q(
            &format!("{b}#c"),
            &format!("{ACP}apply"),
            &format!("{b}#pol"),
            b,
        );
        nq += &q(
            &format!("{b}#pol"),
            &format!("{ACP}allow"),
            &format!("{ACL}Read"),
            b,
        );
        nq += &q(
            &format!("{b}#pol"),
            &format!("{ACP}allOf"),
            &format!("{b}#m"),
            b,
        );
        nq += &q(&format!("{b}#m"), &format!("{ACP}agent"), ALICE, b);
        nq += &q(
            &format!("{b}#m"),
            &format!("{ACP}client"),
            "https://app.ex/id",
            b,
        );
        // c: applies a policy in a document not stored yet.
        let c = "https://c.ex/.acr";
        nq += &q(c, &format!("{ACP}accessControl"), &format!("{c}#c"), c);
        nq += &q(
            &format!("{c}#c"),
            &format!("{ACP}apply"),
            "https://x.ex/.acr#pol",
            c,
        );
        // Control documents that apply p's policy: one above every authority root, one over an
        // opaque name with a slash, and the own document of a resource below that name.
        for d in ["https:/.acr", "urn:x/.acr"] {
            nq += &q(d, &format!("{ACP}accessControl"), &format!("{d}#c"), d);
            nq += &q(
                &format!("{d}#c"),
                &format!("{ACP}apply"),
                "https://p.ex/.acr#pol",
                d,
            );
        }
        // An own policy for a resource with no path, and for one under the opaque name.
        for d in ["https://q.ex?v.acr", "urn:x/y.acr"] {
            nq += &q(d, &format!("{ACP}accessControl"), &format!("{d}#c"), d);
            nq += &q(
                &format!("{d}#c"),
                &format!("{ACP}apply"),
                &format!("{d}#pol"),
                d,
            );
            nq += &q(
                &format!("{d}#pol"),
                &format!("{ACP}allow"),
                &format!("{ACL}Read"),
                d,
            );
            nq += &q(
                &format!("{d}#pol"),
                &format!("{ACP}allOf"),
                &format!("{d}#m"),
                d,
            );
            nq += &q(&format!("{d}#m"), &format!("{ACP}agent"), ALICE, d);
        }
        nq + &resources(&[
            "https://a.ex/doc",
            "https://p.ex/doc",
            "https://m.ex/doc",
            "https://b.ex/doc",
            "https://c.ex/doc",
            "https://q.ex?v",
            "urn:x/y",
        ])
    }

    fn resources(iris: &[&str]) -> String {
        iris.iter()
            .map(|r| format!("<{r}> <https://ex.ex/p> \"x\" <{r}> .\n"))
            .collect()
    }

    fn provenance() -> crate::AccessProvenance {
        let mut p = crate::AccessProvenance::new();
        for (r, c) in [
            ("https://a.ex/doc", "https://wa.ex/me"),
            ("https://p.ex/doc", "https://wp.ex/me"),
            ("https://b.ex/doc", "https://wb.ex/me"),
        ] {
            p.set_creator(r, c);
        }
        p
    }

    /// Each origin's slice of the auth view (§5.4 of the design record), without the global
    /// residue: a conditional grant goes with its `auth:graph`, any other fact with the
    /// resource it grants or marks.
    fn slices(nq: &str, system: System) -> FxHashMap<String, BTreeSet<String>> {
        let mut graph = Graph::load_dataset(nq, "nquads").expect("loads");
        match system {
            System::Wac => crate::materialize_wac(&mut graph),
            System::Acp => crate::materialize_acp_with(&mut graph, &provenance()),
        }
        .expect("materializes");
        let name = Term::NamedNode(NamedNode::new_unchecked(crate::AUTH_GRAPH));
        let view = graph_triples(graph.named_graph(&name).expect("an auth view"));
        let iri = |t: &Term| match t {
            Term::NamedNode(n) => Some(n.as_str().to_owned()),
            _ => None,
        };
        let graph_p = format!("{}graph", crate::AUTH_NS);
        let grant_graph: FxHashMap<Term, String> = view
            .iter()
            .filter(|t| matches!(&t[1], Term::NamedNode(p) if p.as_str() == graph_p))
            .filter_map(|t| Some((t[0].clone(), iri(&t[2])?)))
            .collect();
        let mut out: FxHashMap<String, BTreeSet<String>> = FxHashMap::default();
        for t in &view {
            let Term::NamedNode(p) = &t[1] else { continue };
            if p.as_str() == crate::authindex::ACCEPTED_ACL
                || crate::materialize::MATCHER_FACTS.contains(&p.as_str())
            {
                continue;
            }
            let at = grant_graph
                .get(&t[0])
                .cloned()
                .or_else(|| iri(&t[2]))
                .or_else(|| iri(&t[0]))
                .expect("an IRI");
            out.entry(iri_origin(&at).to_owned())
                .or_default()
                .insert(format!("{} {} {}", t[0], t[1], t[2]));
        }
        out
    }

    /// The design record's acceptance property (§7, §8 P4): changing a document leaves every
    /// origin's slice of the auth view as it was, residue aside, unless the document is at that
    /// origin or in its closure. Each input document of the pod, stored or only referenced, is
    /// removed, made inadmissible, and given grant-relevant statements about each of its nodes.
    fn check_closures(nq: &str, system: System) {
        let graph = Graph::load_dataset(nq, "nquads").expect("loads");
        let index = ControlDeps::build(&graph, system);
        let suffix = if system == System::Wac {
            ACL_SUFFIX
        } else {
            ACR_SUFFIX
        };
        let groups = referenced_group_docs(&graph);
        let input =
            |d: &str| reads_as_control(d, suffix) || (system == System::Wac && groups.contains(d));
        // Every IRI of the pod, by its document.
        let mut nodes: FxHashMap<String, BTreeSet<String>> = FxHashMap::default();
        for (name, sub) in graph.named() {
            let g = graph_iri(name).expect("named");
            nodes.entry(g.to_owned()).or_default().insert(g.to_owned());
            for t in graph_triples(sub) {
                for x in t.iter().filter_map(|x| match x {
                    Term::NamedNode(n) => Some(n.as_str()),
                    _ => None,
                }) {
                    nodes
                        .entry(group_doc_of(x).to_owned())
                        .or_default()
                        .insert(x.to_owned());
                }
            }
        }
        let before = slices(nq, system);
        let (mut cross, mut outside) = (0, 0);
        for (doc, doc_nodes) in nodes.iter().filter(|(d, _)| input(d)) {
            let quad = |s: &str, p: &str, o: &str| format!("<{s}> <{p}> <{o}> <{doc}> .\n");
            let kept: String = nq
                .lines()
                .filter(|l| !l.ends_with(&format!("<{doc}> .")))
                .map(|l| format!("{l}\n"))
                .collect();
            let mut variants = vec![
                kept,
                format!(
                    "{nq}{}",
                    quad(
                        "https://elsewhere.ex/x",
                        &format!("{ACL}mode"),
                        &format!("{ACL}Read")
                    )
                ),
            ];
            for n in doc_nodes {
                variants.push(format!(
                    "{nq}{}{}{}",
                    quad(n, &format!("{ACL}agent"), MALLORY),
                    quad(n, &format!("{VCARD}hasMember"), MALLORY),
                    quad(n, &format!("{ACP}agent"), MALLORY),
                ));
                variants.push(format!(
                    "{nq}{}{}",
                    quad(n, &format!("{ACP}allow"), &format!("{ACL}Write")),
                    quad(n, &format!("{ACP}deny"), &format!("{ACL}Read")),
                ));
            }
            for variant in &variants {
                let after = slices(variant, system);
                for origin in before.keys().chain(after.keys()) {
                    if origin == iri_origin(doc) {
                        continue;
                    }
                    let closure = index.closure(origin);
                    let in_closure = closure.contains(doc.as_str());
                    if before.get(origin) != after.get(origin) {
                        assert!(
                            in_closure,
                            "{system:?}: changing <{doc}> changed {origin}'s slice, outside its \
                             closure {closure:?}"
                        );
                        cross += 1;
                    } else if !in_closure {
                        outside += 1;
                    }
                }
            }
        }
        assert!(
            cross > 0,
            "{system:?}: no cross-origin dependency exercised"
        );
        assert!(
            outside > 0,
            "{system:?}: no document outside a closure exercised"
        );
    }

    #[test]
    fn no_wac_slice_depends_on_a_document_outside_its_closure() {
        check_closures(&wac_pod(), System::Wac);
    }

    #[test]
    fn no_acp_slice_depends_on_a_document_outside_its_closure() {
        check_closures(&acp_pod(), System::Acp);
    }

    /// Every rule that reads `?a solidx:isWebId true` binds `?a` in the same premise from a
    /// fact whose source the loader marks too: a document's `acl:agent`, `acp:agent` or
    /// `vcard:hasMember` value, a trusted `solidx:holdsVc` holder, a trusted creator or owner
    /// (`?r ?kind ?a` with `?kind` from `solidx:provMatcher`), or a `solidx:agentValP` /
    /// `solidx:candAgent` value, which every rule concluding one binds the same way. No rule
    /// reads a marker under negation. So a marker that another document also produces is
    /// redundant, and the index need not follow it.
    #[test]
    fn every_web_id_marker_a_rule_reads_comes_with_its_binding() {
        use sparq_reason::n3::Term as N3;
        let iri = |s: String| N3::Iri(s);
        let solidx = |l: &str| iri(format!("{}{l}", crate::SOLIDX_NS));
        let is_web_id = solidx("isWebId");
        let marked = [
            iri(format!("{ACL}agent")),
            iri(format!("{ACP}agent")),
            iri(format!("{VCARD}hasMember")),
        ];
        let carried = [solidx("agentValP"), solidx("candAgent")];
        let binds = |premise: &[[N3; 3]], v: &N3| {
            premise.iter().any(|[s, p, o]| {
                (o == v && (marked.contains(p) || carried.contains(p)))
                    || (s == v && *p == solidx("holdsVc"))
                    || (o == v
                        && matches!(p, N3::Var(_))
                        && premise
                            .iter()
                            .any(|[_, q, k]| k == p && *q == solidx("provMatcher")))
            })
        };
        fn nested(ts: &[[N3; 3]], out: &mut Vec<[N3; 3]>) {
            for t in ts {
                for x in t {
                    if let N3::Formula(inner) = x {
                        out.extend(inner.iter().cloned());
                        nested(inner, out);
                    }
                }
            }
        }
        let (mut reads, mut carries) = (0, 0);
        for text in crate::materialize::RULE_SOURCES {
            let parsed = sparq_reason::n3::parser::parse(text).expect("rules parse");
            assert!(
                parsed.backward_rules.is_empty(),
                "backward rules are not scanned"
            );
            for rule in &parsed.rules {
                let mut inner = Vec::new();
                nested(&rule.premise, &mut inner);
                assert!(
                    inner.iter().all(|[_, p, _]| *p != is_web_id),
                    "a rule reads a WebID marker inside a formula"
                );
                for [s, p, _] in &rule.premise {
                    if *p == is_web_id {
                        reads += 1;
                        assert!(binds(&rule.premise, s), "unbound marker read: {s:?}");
                    }
                }
                for [_, p, o] in &rule.conclusion {
                    if carried.contains(p) && matches!(o, N3::Var(_)) {
                        carries += 1;
                        assert!(binds(&rule.premise, o), "unbound {p:?} value: {o:?}");
                    }
                }
            }
        }
        assert!(
            reads > 3 && carries > 1,
            "scanned {reads} reads, {carries} carriers"
        );
    }
}

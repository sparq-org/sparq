//! Which reasoning-input documents each access-control document's grants can depend on, and
//! the reverse (issue #5312; `research/solid-pod-scoped-materializer-design.md` §5.2).
//!
//! The reasoner reads the control documents of one system plus, for WAC, the group documents
//! an `acl:agentGroup` names. The loader keeps a document's triple only when it describes one
//! of the document's own nodes (`loader::admits`): a blank node, which it skolemizes per
//! document, or an IRI whose fragment-stripped document is the document itself. Two documents'
//! facts therefore meet only where one names a node of the other, so a control document depends
//! on every control document it names, in any position, and on the group documents its
//! `acl:agentGroup` values name, followed to a fixpoint. A group document contributes only the
//! members of its own groups, so nothing it names is followed. A reference counts whether or
//! not its document exists: an ACP reference to a document the loader does not read withholds
//! the referrer, and a WAC group document grants once it is created, so creating either must
//! reach the referrer through [`ControlDeps::dependents`].
//!
//! Outside the index, by construction:
//! - the container hierarchy (WAC inheritance, ACP member access controls, withheld
//!   subtrees, the resource enumeration) never leaves an origin: each walks
//!   [`parent_iris`](crate::loader::parent_iris), which stops at the authority root. So
//!   [`ControlDeps::closure`] takes every control document at the origin, and every one that
//!   governs a resource there (a resource with no path, `https://a.ex`, has its control
//!   document `https://a.ex.acl` at another origin);
//! - the trusted creator/owner and credential channels, and the bridged ODRL and trust grants
//!   installed on top of the view, none of which is document content;
//! - the global residue, which the scoped materializer ([`crate::scoped`]) carries outside
//!   every origin's slice (design record §3.2, §4): the candidate seeds
//!   (`solidx:isCandAgent`, `isCandClient`, `isCandIssuer`) that every policy adds to and
//!   every lattice-top matcher reads, with the matcher accept-set facts they widen in the
//!   view (decision-inert by the record's §2.3),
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
    self, control_target, graph_iri, graph_triples, group_doc_of, iri_origin, reads_as_control,
    System,
};
use oxrdf::Term;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::Graph;

/// What the index keeps of one stored access-control document.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ControlDoc {
    /// The other reasoning-input documents it names directly, stored or not: control
    /// documents of the index's system and, for WAC, the group documents of its
    /// `acl:agentGroup` values. Empty for a document the system does not read.
    refs: FxHashSet<String>,
    /// The documents its `acl:agentGroup` values name, whatever the system (see
    /// [`loader::referenced_group_docs`]).
    groups: FxHashSet<String>,
    /// The loader reads it and rejects it for a triple of its own.
    inadmissible: bool,
    /// It names `acp:CreatorAgent` or `acp:OwnerAgent` in an `.acr`.
    provenance: bool,
}

impl ControlDoc {
    /// The entry of the access-control document `iri` with content `triples`.
    pub(crate) fn read(iri: &str, triples: &[[Term; 3]], system: System) -> Self {
        let groups: FxHashSet<String> = loader::group_docs_in(triples).map(str::to_owned).collect();
        let mut refs = FxHashSet::default();
        let read = reads_as_control(iri, system.suffix());
        if read {
            for x in triples.iter().flatten() {
                named_documents(x, &mut |doc| {
                    if doc != iri && reads_as_control(doc, system.suffix()) && !refs.contains(doc) {
                        refs.insert(doc.to_owned());
                    }
                });
            }
            if system == System::Wac {
                refs.extend(groups.iter().filter(|g| *g != iri).cloned());
            }
        }
        ControlDoc {
            refs,
            groups,
            inadmissible: read && triples.iter().any(|t| !loader::admits(t, iri)),
            provenance: loader::names_provenance(iri, triples),
        }
    }
}

/// The entries a write changes, by document: `None` for one it removed.
pub(crate) type Changed = FxHashMap<String, Option<ControlDoc>>;

/// The references between the stored access-control documents, as one access-control system
/// reads them. Kept up to date one document at a time ([`ControlDeps::apply`]), so a write
/// costs the documents it changes; what a document depends on is walked on demand.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ControlDeps {
    system: System,
    /// Every stored access-control document, of either system, outside the reserved space.
    docs: FxHashMap<String, ControlDoc>,
    /// Document, stored or not → the stored documents that name it directly.
    referrers: FxHashMap<String, FxHashSet<String>>,
}

impl ControlDeps {
    /// The references among `graph`'s access-control documents, as `system` reads them.
    pub(crate) fn build(graph: &Graph, system: System) -> Self {
        let mut deps = ControlDeps {
            system,
            docs: FxHashMap::default(),
            referrers: FxHashMap::default(),
        };
        for (name, sub) in graph.named() {
            if let Some(iri) = graph_iri(name).filter(|iri| is_indexed(iri)) {
                deps.set(
                    iri,
                    Some(ControlDoc::read(iri, &graph_triples(sub), system)),
                );
            }
        }
        deps
    }

    /// The system whose view the index describes.
    pub(crate) fn system(&self) -> System {
        self.system
    }

    /// Install the entries of `changed`.
    pub(crate) fn apply(&mut self, changed: Changed) {
        for (doc, entry) in changed {
            self.set(&doc, entry);
        }
    }

    fn set(&mut self, doc: &str, entry: Option<ControlDoc>) {
        for r in self.docs.remove(doc).into_iter().flat_map(|old| old.refs) {
            if let Some(from) = self.referrers.get_mut(&r) {
                from.remove(doc);
                if from.is_empty() {
                    self.referrers.remove(&r);
                }
            }
        }
        if let Some(entry) = entry {
            for r in &entry.refs {
                self.referrers
                    .entry(r.clone())
                    .or_default()
                    .insert(doc.to_owned());
            }
            self.docs.insert(doc.to_owned(), entry);
        }
    }

    /// The entry of `doc` once `changed` is applied.
    fn entry<'a>(&'a self, changed: &'a Changed, doc: &str) -> Option<&'a ControlDoc> {
        match changed.get(doc) {
            Some(entry) => entry.as_ref(),
            None => self.docs.get(doc),
        }
    }

    /// The stored control documents whose grants can depend on `doc`, itself apart, in the
    /// state before `changed`, the state after it, or both. A write needs both: one that
    /// drops a reference is seen only before it, one that adds a reference only after it.
    pub(crate) fn dependents<'a>(
        &'a self,
        changed: &'a Changed,
        doc: &'a str,
    ) -> FxHashSet<&'a str> {
        let added = |d: &str| -> Vec<&'a str> {
            changed
                .iter()
                .filter(|(_, e)| e.as_ref().is_some_and(|e| e.refs.contains(d)))
                .map(|(from, _)| from.as_str())
                .collect()
        };
        reachable(doc, |d| {
            let stored = self.referrers.get(d).into_iter().flatten();
            stored.map(String::as_str).chain(added(d)).collect()
        })
    }

    /// `closure(O)` of the design record: the documents `origin`'s slice of the auth view can
    /// depend on once `changed` is applied, being every stored control document at `origin` or
    /// governing a resource at `origin`, and everything each depends on, stored or not.
    ///
    /// It answers which documents to read for `origin`, not which origins a write changes: a
    /// write to a control document changes its own origin's slice and its governed resource's
    /// origin's ([`own_origins`]), whether or not an index built before it lists the document,
    /// and those of its [`ControlDeps::dependents`].
    pub(crate) fn closure<'a>(&'a self, changed: &'a Changed, origin: &str) -> FxHashSet<&'a str> {
        let mut out = FxHashSet::default();
        let stored = self.docs.keys().filter(|d| !changed.contains_key(*d));
        let written = changed.iter().filter(|(_, e)| e.is_some()).map(|(d, _)| d);
        for d in stored.chain(written).map(String::as_str) {
            if reads_as_control(d, self.system.suffix()) && own_origins(d).contains(&origin) {
                out.insert(d);
                out.extend(self.depends_on(changed, d));
            }
        }
        out
    }

    /// Every other document the grants of `doc` can depend on, stored or not, once `changed`
    /// is applied.
    fn depends_on<'a>(&'a self, changed: &'a Changed, doc: &'a str) -> FxHashSet<&'a str> {
        reachable(doc, |d| {
            let refs = self.entry(changed, d).into_iter().flat_map(|e| &e.refs);
            refs.map(String::as_str).collect()
        })
    }

    /// Whether the loader rejects some stored control document for a triple of its own, once
    /// `changed` is applied.
    pub(crate) fn any_inadmissible(&self, changed: &Changed) -> bool {
        self.any(changed, |e| e.inadmissible)
    }

    /// Whether some stored `.acr` names a creator or owner agent.
    pub(crate) fn any_provenance(&self) -> bool {
        self.any(&Changed::default(), |e| e.provenance)
    }

    fn any(&self, changed: &Changed, holds: impl Fn(&ControlDoc) -> bool) -> bool {
        let kept = self.docs.iter().filter(|(d, _)| !changed.contains_key(*d));
        kept.map(|(_, e)| e)
            .chain(changed.values().flatten())
            .any(holds)
    }

    /// Whether some stored control document names `doc`.
    pub(crate) fn is_named(&self, doc: &str) -> bool {
        self.referrers.contains_key(doc)
    }

    /// Whether installing `changed` changes the group documents some document names.
    pub(crate) fn changes_groups(&self, changed: &Changed) -> bool {
        fn groups(e: Option<&ControlDoc>) -> Option<&FxHashSet<String>> {
            e.map(|e| &e.groups).filter(|g| !g.is_empty())
        }
        changed
            .iter()
            .any(|(doc, new)| groups(self.docs.get(doc)) != groups(new.as_ref()))
    }

    /// The group documents the stored access-control documents name
    /// ([`loader::referenced_group_docs`]).
    pub(crate) fn group_docs(&self) -> FxHashSet<String> {
        self.docs
            .values()
            .flat_map(|e| &e.groups)
            .cloned()
            .collect()
    }
}

/// Whether the index keeps an entry for the stored graph `iri`.
pub(crate) fn is_indexed(iri: &str) -> bool {
    loader::is_control_graph(iri) && !iri.starts_with(loader::RESERVED_PREFIX)
}

/// The origins whose slices a write to the control document `doc` changes by itself: its own
/// and its governed resource's. They differ for a resource with no path (`https://a.ex`,
/// governed by `https://a.ex.acl`).
pub(crate) fn own_origins(doc: &str) -> [&str; 2] {
    [iri_origin(doc), iri_origin(control_target(doc))]
}

/// Everything reached from `start` by one or more `next` steps, except `start` itself.
fn reachable<'a>(start: &'a str, next: impl Fn(&'a str) -> Vec<&'a str>) -> FxHashSet<&'a str> {
    let mut seen: FxHashSet<&str> = FxHashSet::default();
    let mut todo = vec![start];
    while let Some(d) = todo.pop() {
        for n in next(d) {
            if n != start && seen.insert(n) {
                todo.push(n);
            }
        }
    }
    seen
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
    use crate::loader::referenced_group_docs;
    use oxrdf::NamedNode;
    use std::collections::BTreeSet;

    fn deps(nq: &str, system: System) -> ControlDeps {
        ControlDeps::build(&Graph::load_dataset(nq, "nquads").expect("loads"), system)
    }

    /// What `doc` depends on, and what depends on it, as stored.
    fn on(d: &ControlDeps, doc: &str) -> BTreeSet<String> {
        let none = Changed::default();
        d.depends_on(&none, doc)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn by(d: &ControlDeps, doc: &str) -> BTreeSet<String> {
        let none = Changed::default();
        d.dependents(&none, doc)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn closure(d: &ControlDeps, origin: &str) -> BTreeSet<String> {
        let none = Changed::default();
        d.closure(&none, origin)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn set(xs: &[&str]) -> BTreeSet<String> {
        xs.iter().map(|x| (*x).to_owned()).collect()
    }

    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const VCARD: &str = "http://www.w3.org/2006/vcard/ns#";
    const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

    #[test]
    fn a_pod_that_references_nothing_depends_on_nothing() {
        let d = deps(&crate::wac_fixture(), System::Wac);
        assert!(!d.docs.is_empty());
        for acl in d.docs.keys() {
            let on = on(&d, acl);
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
        assert_eq!(on(&d, "https://a.ex/.acl"), set(&["https://g.ex/team"]));
        assert_eq!(on(&d, "https://c.ex/.acl"), set(&[]));
        assert_eq!(
            by(&d, "https://g.ex/team"),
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
            on(&d, "https://b.ex/.acr"),
            set(&["https://a.ex/.acr", "https://m.ex/.acr"])
        );
        assert_eq!(on(&d, "https://a.ex/.acr"), set(&["https://m.ex/.acr"]));
        assert_eq!(
            on(&d, "https://z.ex/.acr"),
            set(&[]),
            "naming the same agent links nothing"
        );
        assert_eq!(
            by(&d, "https://m.ex/.acr"),
            set(&["https://a.ex/.acr", "https://b.ex/.acr"])
        );
        assert_eq!(
            closure(&d, "https://b.ex"),
            set(&[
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
        assert_eq!(on(&d, "https://c.ex/.acr"), set(&["https://x.ex/.acr"]));
        assert_eq!(by(&d, "https://x.ex/.acr"), set(&["https://c.ex/.acr"]));
        let wac = format!(
            "<https://c.ex/.acl#r> <{ACL}agentGroup> <https://h.ex/team#t> <https://c.ex/.acl> .\n"
        );
        let d = deps(&wac, System::Wac);
        assert_eq!(on(&d, "https://c.ex/.acl"), set(&["https://h.ex/team"]));
        assert_eq!(by(&d, "https://h.ex/team"), set(&["https://c.ex/.acl"]));
    }

    #[test]
    fn the_other_systems_documents_are_not_inputs() {
        let nq = format!(
            "<https://a.ex/.acl#r> <{ACL}agent> <https://p.ex/.acr#pol> <https://a.ex/.acl> .\n\
             <https://p.ex/.acr#pol> <{ACP}allow> <{ACL}Read> <https://p.ex/.acr> .\n"
        );
        let wac = deps(&nq, System::Wac);
        assert_eq!(on(&wac, "https://a.ex/.acl"), set(&[]));
        assert_eq!(closure(&wac, "https://p.ex"), set(&[]));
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
            assert_eq!(on(&d, doc), set(&others), "{doc}");
            assert_eq!(by(&d, doc), set(&others), "{doc}");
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
        assert_eq!(
            closure(&d, "https://q.ex"),
            set(&["https://p.ex/.acr", "https://q.ex.acr"])
        );
        assert!(closure(&d, "https://q.ex.acr").contains("https://q.ex.acr"));
        assert_eq!(
            own_origins("https://q.ex.acr"),
            ["https://q.ex.acr", "https://q.ex"]
        );
    }

    /// Applying a write's entries leaves the index a build from the written store makes, and
    /// before that a query sees the references of both states.
    #[test]
    fn an_applied_write_equals_a_rebuild_and_a_pending_one_shows_both_states() {
        let line = |doc: &str, to: &str| format!("<{doc}#c> <{ACP}apply> <{to}#p> <{doc}> .\n");
        let (a, b, c, d) = (
            "https://a.ex/.acr",
            "https://b.ex/.acr",
            "https://c.ex/.acr",
            "https://d.ex/.acr",
        );
        let before = [line(a, b), line(b, c), line(d, d)].concat();
        let writes = [
            // a's reference moves from b to d.
            (a, [line(a, d), line(b, c), line(d, d)].concat()),
            // b is removed.
            (b, [line(a, b), line(d, d)].concat()),
            // c is created, naming d.
            (c, [&before, line(c, d).as_str()].concat()),
        ];
        for (doc, after) in writes {
            let mut index = deps(&before, System::Acp);
            let graph = Graph::load_dataset(&after, "nquads").expect("loads");
            let changed = write(&graph, doc, System::Acp);
            if doc == a {
                assert!(index.dependents(&changed, b).contains(a), "dropped by it");
                assert!(index.dependents(&changed, d).contains(a), "added by it");
            }
            index.apply(changed);
            assert_eq!(index, deps(&after, System::Acp), "{doc}");
        }
    }

    /// The change of `doc` to what `graph` holds.
    fn write(graph: &Graph, doc: &str, system: System) -> Changed {
        let name = Term::NamedNode(NamedNode::new_unchecked(doc));
        let read = |g| ControlDoc::read(doc, &graph_triples(g), system);
        Changed::from_iter([(doc.to_owned(), graph.named_graph(&name).map(read))])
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
            resources(&["https://a.ex/doc", "https://b.ex/doc", "https://c.ex/doc", "https://q.ex", "https://d.ex"]),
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
            "https://d.ex",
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
    /// origin or in its closure, and changes no slice but those of [`own_origins`] of the
    /// document and of its dependents, and of a resource that ends with it. Each input document of the pod, stored or only
    /// referenced, is removed, made inadmissible, and given grant-relevant statements about
    /// each of its nodes; and the resource with no path that has no control document gets one,
    /// admissible or not.
    fn check_closures(nq: &str, system: System) {
        let graph = Graph::load_dataset(nq, "nquads").expect("loads");
        let index = ControlDeps::build(&graph, system);
        let suffix = system.suffix();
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
        let unwritten = format!("https://d.ex{suffix}");
        let own = ["#r", "#c", "#p", "#m", ""].map(|f| format!("{unwritten}{f}"));
        nodes.insert(unwritten.clone(), BTreeSet::from(own));
        let before = slices(nq, system);
        let (mut cross, mut outside, mut created) = (0, 0, 0);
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
            if *doc == unwritten {
                let [r, c, p, m, d] = ["#r", "#c", "#p", "#m", ""].map(|f| format!("{doc}{f}"));
                let created = [
                    quad(&r, RDF_TYPE, &format!("{ACL}Authorization")),
                    quad(&r, &format!("{ACL}agent"), ALICE),
                    quad(&r, &format!("{ACL}accessTo"), "https://d.ex"),
                    quad(&r, &format!("{ACL}mode"), &format!("{ACL}Control")),
                    quad(&d, &format!("{ACP}accessControl"), &c),
                    quad(&c, &format!("{ACP}apply"), &p),
                    quad(&p, &format!("{ACP}allow"), &format!("{ACL}Read")),
                    quad(&p, &format!("{ACP}allOf"), &m),
                    quad(&m, &format!("{ACP}agent"), ALICE),
                ];
                variants.push(format!("{nq}{}", created.concat()));
            }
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
            let name = Term::NamedNode(NamedNode::new_unchecked(doc.as_str()));
            let stored = |g: &Graph| g.named_graph_index(&name).is_some();
            let held = stored(&graph);
            for variant in &variants {
                let after = slices(variant, system);
                let graph = Graph::load_dataset(variant, "nquads").expect("loads");
                let (none, changed) = (Changed::default(), write(&graph, doc, system));
                let mut reached = FxHashSet::default();
                if reads_as_control(doc, suffix) {
                    reached.extend(own_origins(doc));
                } else if stored(&graph) != held {
                    // A group document is a resource too.
                    reached.insert(iri_origin(doc));
                }
                for d in index.dependents(&changed, doc) {
                    reached.extend(own_origins(d));
                }
                created += usize::from(*doc == unwritten && before != after);
                for origin in before.keys().chain(after.keys()) {
                    assert!(
                        before.get(origin) == after.get(origin)
                            || reached.contains(origin.as_str()),
                        "{system:?}: changing <{doc}> changed {origin}'s slice, not among the \
                         origins it reaches {reached:?}"
                    );
                    if origin == iri_origin(doc) {
                        continue;
                    }
                    let mut closure = index.closure(&none, origin);
                    closure.extend(index.closure(&changed, origin));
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
            created > 1,
            "{system:?}: creating a control document changed nothing"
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

//! The property the scoped materializer rests on
//! (`research/solid-pod-scoped-materializer-design.md` §7): after every write of a random
//! sequence, the store holds exactly what a from-scratch materialization of its dataset
//! gives, in the installed triples, the indexes and the trusted context.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const CREDENTIAL: &str = "https://vc.ex/member";
/// Pods, each at its own origin.
const PODS: usize = 14;

/// xorshift64*: the sequences are fixed by their seeds.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T: ?Sized>(&mut self, xs: &[&'a T]) -> &'a T {
        xs[self.below(xs.len())]
    }
}

fn agent(n: usize) -> String {
    format!("https://agent{n}.ex/me")
}

/// The resources of pod `p`: a root, a container, a document in each, and (its own origin's
/// name being the resource) one with no path. One pod's names have no authority.
fn resource(p: usize, r: usize) -> String {
    if p == PODS {
        return ["urn:o:a", "urn:o:b"][r % 2].to_owned();
    }
    let tail = ["/", "/c/", "/c/d", "/e", ""][r % 5];
    format!("https://pod{p}.ex{tail}")
}

fn a_resource(rng: &mut Rng) -> String {
    let p = if rng.one_in(40) {
        PODS
    } else {
        rng.below(PODS)
    };
    resource(p, rng.below(5))
}

/// The group documents: `team{p}` used by pod `p` alone (at its origin, or another, or an
/// access-control document's name), `shared` by any.
fn group(rng: &mut Rng, p: usize) -> String {
    match rng.below(10) {
        0 | 9 => "https://groups.ex/shared".to_owned(),
        1..=3 => format!("https://groups.ex/team{p}"),
        4 | 5 => format!("https://pod{p}.ex/team"),
        6 => format!("https://groups.ex/g{p}.acl"),
        _ => format!("https://hosts{}.ex/team{p}", p % 3),
    }
}

/// The pod of a resource made by [`resource`].
fn pod_of(iri: &str) -> usize {
    let digits: String = iri
        .trim_start_matches("https://pod")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().unwrap_or(PODS)
}

/// A random `.acl` for `target`, as Turtle.
fn acl_document(rng: &mut Rng, target: &str) -> String {
    let doc = format!("{target}.acl");
    let mut out = String::new();
    for i in 0..rng.below(4) {
        out += &format!("<{doc}#r{i}> a <{ACL}Authorization> .\n");
        for scope in ["accessTo", "default"] {
            if !rng.one_in(4) {
                out += &format!("<{doc}#r{i}> <{ACL}{scope}> <{target}> .\n");
            }
        }
        for mode in ["Read", "Write", "Append", "Control"] {
            if rng.one_in(2) {
                out += &format!("<{doc}#r{i}> <{ACL}mode> <{ACL}{mode}> .\n");
            }
        }
        out += &match rng.below(6) {
            0 => format!("<{doc}#r{i}> <{ACL}agentClass> <http://xmlns.com/foaf/0.1/Agent> .\n"),
            1 => format!("<{doc}#r{i}> <{ACL}agentClass> <{ACL}AuthenticatedAgent> .\n"),
            2 | 3 => format!(
                "<{doc}#r{i}> <{ACL}agentGroup> <{}#t> .\n",
                group(rng, pod_of(target))
            ),
            _ => format!("<{doc}#r{i}> <{ACL}agent> <{}> .\n", agent(rng.below(6))),
        };
        if rng.one_in(5) {
            out += &format!(
                "<{doc}#r{i}> <{ACL}origin> <https://app{}.ex> .\n",
                rng.below(2)
            );
        }
    }
    out
}

/// A matcher's attributes, as a Turtle predicate-object list.
fn matcher(rng: &mut Rng) -> String {
    let mut out = Vec::new();
    for _ in 0..=rng.below(2) {
        let agent = match rng.below(12) {
            0 => format!("{ACP}PublicAgent"),
            1 => format!("{ACP}AuthenticatedAgent"),
            2 | 3 => format!("{ACP}CreatorAgent"),
            4 => format!("{ACP}OwnerAgent"),
            _ => agent(rng.below(6)),
        };
        out.push(format!("<{ACP}agent> <{agent}>"));
    }
    if rng.one_in(4) {
        out.push(format!("<{ACP}client> <https://app{}.ex>", rng.below(3)));
    }
    if rng.one_in(6) {
        out.push(format!("<{ACP}client> <{ACP}PublicClient>"));
    }
    if rng.one_in(6) {
        out.push(format!("<{ACP}issuer> <https://idp{}.ex>", rng.below(2)));
    }
    if rng.one_in(6) {
        out.push(format!("<{ACP}vc> <{CREDENTIAL}{}>", rng.below(2)));
        if rng.one_in(2) {
            out.remove(0);
        }
    }
    out.join(" ; ")
}

/// A random `.acr` for `target`, as Turtle. Its policies may be another document's, and its
/// policies' matchers blank nodes or another document's.
fn acr_document(rng: &mut Rng, target: &str) -> String {
    let doc = format!("{target}.acr");
    let mut out = String::new();
    for i in 0..rng.below(3) {
        let access = rng.pick(&["accessControl", "memberAccessControl"]);
        let policy = match rng.below(10) {
            // One pod's own library, and one every pod may use.
            0 | 1 => format!(
                "https://pod{}.ex/lib.acr#p{}",
                pod_of(target) % 5,
                rng.below(2)
            ),
            2 => "https://library.ex/.acr#p0".to_owned(),
            _ => format!("{doc}#p{i}"),
        };
        out += &format!(
            "<{doc}> <{ACP}{access}> <{doc}#c{i}> .\n<{doc}#c{i}> <{ACP}apply> <{policy}> .\n"
        );
        out += &policy_statements(rng, &doc, i);
    }
    out
}

fn policy_statements(rng: &mut Rng, doc: &str, i: usize) -> String {
    let mut out = String::new();
    let effect = if rng.one_in(4) { "deny" } else { "allow" };
    for mode in ["Read", "Write", "Control"] {
        if rng.one_in(2) {
            out += &format!("<{doc}#p{i}> <{ACP}{effect}> <{ACL}{mode}> .\n");
        }
    }
    for (kind, odds) in [("allOf", 2), ("anyOf", 3), ("noneOf", 4)] {
        if !rng.one_in(odds) {
            continue;
        }
        out += &match rng.below(14) {
            0 => format!(
                "<{doc}#p{i}> <{ACP}{kind}> <https://library.ex/.acr#m{}> .\n",
                rng.below(2)
            ),
            1..=6 => format!("<{doc}#p{i}> <{ACP}{kind}> [ {} ] .\n", matcher(rng)),
            _ => format!(
                "<{doc}#p{i}> <{ACP}{kind}> <{doc}#m{i}{kind}> . <{doc}#m{i}{kind}> {} .\n",
                matcher(rng)
            ),
        };
    }
    out
}

/// The policies and matchers other documents use.
fn library(rng: &mut Rng, doc: &str) -> String {
    let mut out = String::new();
    for i in 0..2 {
        out += &format!("<{doc}#m{i}> {} .\n", matcher(rng));
        out += &format!("<{doc}#p{i}> <{ACP}allow> <{ACL}Read> ; <{ACP}allOf> <{doc}#m{i}> .\n");
        if rng.one_in(3) {
            out += &format!("<{doc}#p{i}> <{ACP}noneOf> <{doc}#m{}> .\n", 1 - i);
        }
    }
    out
}

fn triples(graph: &Graph, name: &str) -> BTreeSet<String> {
    let name = Term::NamedNode(NamedNode::new_unchecked(name));
    let sub = graph.named_graph(&name);
    sub.into_iter()
        .flat_map(loader::graph_triples)
        .map(|[s, p, o]| format!("{s} {p} {o}"))
        .collect()
}

/// The store under test.
struct Run {
    store: PodStore,
    acp: bool,
    /// Rebuilds by how they ran.
    ran: BTreeMap<String, usize>,
}

impl Run {
    fn new(rng: &mut Rng, acp: bool) -> Self {
        let mut nq = String::new();
        let mut provenance = AccessProvenance::new();
        for p in 0..=PODS {
            for r in 0..5 {
                let r = resource(p, r);
                if !rng.one_in(4) {
                    nq += &format!("<{r}> <https://ex.dev/p> \"x\" <{r}> .\n");
                }
                if rng.one_in(2) {
                    provenance.set_creator(r.as_str(), agent(rng.below(8)));
                }
                if rng.one_in(4) {
                    provenance.set_owner(r.as_str(), agent(rng.below(8)));
                }
            }
        }
        let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("loads"));
        store.set_auth_budget(default_auth_budget().without_deadline());
        if acp {
            let mut credentials = VerifiedCredentials::new();
            for n in [1, 6, 7] {
                credentials.hold(agent(n), format!("{CREDENTIAL}{}", n % 2));
            }
            store.materialize_acp_with_credentials(&provenance, &credentials)
        } else {
            store.materialize_wac()
        }
        .expect("materializes");
        let mut run = Run {
            store,
            acp,
            ran: BTreeMap::new(),
        };
        if acp {
            for lib in std::iter::once("https://library.ex/".to_owned())
                .chain((0..5).map(|p| format!("https://pod{p}.ex/lib")))
            {
                run.put(rng, &lib);
            }
        }
        for p in 0..PODS {
            let target = resource(p, 0);
            run.put(rng, &target);
        }
        run
    }

    fn suffix(&self) -> &'static str {
        if self.acp {
            ".acr"
        } else {
            ".acl"
        }
    }

    fn put(&mut self, rng: &mut Rng, target: &str) {
        let (doc, content) = if self.acp {
            let lib = target.ends_with("/lib") || target == "https://library.ex/";
            let doc = format!("{target}.acr");
            let content = if lib {
                library(rng, &doc)
            } else {
                acr_document(rng, target)
            };
            (doc, content)
        } else {
            (format!("{target}.acl"), acl_document(rng, target))
        };
        let put = if self.acp {
            self.store.put_acl_acp(&doc, &content, "turtle")
        } else {
            self.store.put_acl(&doc, &content, "turtle")
        };
        // An ACR using a node no stored document defines is refused, before anything changes.
        match put {
            Ok(_) => self.rebuilt(&format!("put {doc}\n{content}")),
            Err(e) => assert!(self.acp && e.contains("denied"), "{e}"),
        }
    }

    fn delete(&mut self, doc: &str) {
        if self.acp {
            self.store.delete_acl_acp(doc)
        } else {
            self.store.delete_acl(doc)
        }
        .expect("deletes");
        self.rebuilt(&format!("delete {doc}"));
    }

    /// Commit `effects` as an authorized update does: rules are tried on a fork first.
    fn update(&mut self, effects: &[sparq_engine::UpdateEffect], rules: bool) {
        let store = &mut self.store;
        let staged = store.staged_provenance(effects).expect("stages");
        if rules {
            let mut fork = store.graph.fork();
            sparq_engine::apply_effects_checked(&mut fork, effects).expect("applies to a fork");
            store
                .try_rules(&mut fork, effects, staged.as_ref(), self.acp)
                .expect("the rules materialize");
        }
        let rebuild = rules || store.provenance_rebuilds(&staged);
        store
            .commit_update(effects, staged, self.acp, rebuild)
            .expect("commits");
        if rebuild {
            self.rebuilt(&format!("update {effects:?}"));
        }
    }

    fn insert(&mut self, doc: &str, nt: &str, rules: bool) {
        let sparql = format!("INSERT DATA {{ GRAPH <{doc}> {{ {nt} }} }}");
        self.data(&sparql, rules);
    }

    fn data(&mut self, sparql: &str, rules: bool) {
        let effects = sparq_engine::data_update_effects(sparql, &QueryBudget::default());
        self.update(&effects.expect("parses").expect("data only"), rules);
    }

    fn drop_graph(&mut self, doc: &str, rules: bool) {
        let target = spargebra::algebra::GraphTarget::NamedNode(NamedNode::new_unchecked(doc));
        self.update(&[sparq_engine::UpdateEffect::Drop(target)], rules);
    }

    /// Count how the last rebuild ran, and compare the store with a from-scratch one.
    fn rebuilt(&mut self, what: &str) {
        let stats = self.store.last_rebuild().expect("a rebuild");
        let how = match (stats.scoped_origins, stats.fallback) {
            (Some(0 | 1), None) => "scoped".to_owned(),
            (Some(_), None) => "scoped, several origins".to_owned(),
            (None, Some(why)) => format!("{why:?}"),
            other => panic!("a rebuild after a write is one or the other: {other:?}"),
        };
        *self.ran.entry(how.clone()).or_default() += 1;
        assert_equals_fresh(&self.store, self.acp, &format!("{how}, after {what}"));
    }
}

/// Everything the store derives from its dataset and trusted context, against a from-scratch
/// run on a copy of both.
fn assert_equals_fresh(store: &PodStore, acp: bool, what: &str) {
    let mut fresh = store.graph.fork();
    let (provenance, credentials) = &store.acp_context;
    let (limits, budget) = (store.auth_limits, store.auth_budget);
    if acp {
        materialize::materialize_acp_limited(&mut fresh, provenance, credentials, limits, budget)
    } else {
        materialize::materialize_wac_limited(&mut fresh, limits, budget)
    }
    .expect("materializes from scratch");
    let mut view = triples(&fresh, AUTH_GRAPH);
    // The bridged grants are mirrored in their own graph, next to records of the rules they
    // came from, and replayed over the static view.
    let bridged = triples(&store.graph, AUTH_BRIDGED_GRAPH).into_iter();
    view.extend(bridged.filter(|t| !t.contains("<urn:sparq:odrl-origin?")));
    let installed = triples(&store.graph, AUTH_GRAPH);
    let (missing, extra): (Vec<_>, Vec<_>) = (
        view.difference(&installed).collect(),
        installed.difference(&view).collect(),
    );
    assert!(
        missing.is_empty() && extra.is_empty(),
        "the view differs ({what})\nmissing {missing:#?}\nextra {extra:#?}"
    );
    assert_eq!(
        store.auth.canonical(),
        AuthIndex::from_graph(&store.graph).canonical(),
        "the index differs ({what})"
    );
    assert_eq!(
        *store.group_docs(),
        loader::referenced_group_docs(&store.graph),
        "the group documents differ ({what})"
    );
    let accepted = if acp {
        FxHashSet::default()
    } else {
        loader::accepted_group_docs(&store.graph)
    };
    assert_eq!(
        *store.input_group_docs(),
        accepted,
        "the group documents read differ ({what})"
    );
    let controlled = loader::controlled_resources(&store.graph);
    assert_eq!(
        store
            .acr_controlled
            .iter()
            .map(String::as_str)
            .collect::<FxHashSet<_>>(),
        controlled,
        "the controlled resources differ ({what})"
    );
    let resources = loader::ResourceGraphs::of(&store.graph);
    for (r, _, _) in provenance.iter() {
        assert!(
            resources.holds(r) || controlled.contains(r),
            "kept facts of {r} ({what})"
        );
    }
    if acp {
        assert_eq!(
            store.acp_uses_provenance,
            loader::control_documents_name_provenance(&store.graph),
            "{what}"
        );
    }
    let acls = decide::AclIndex::build(&store.graph, store.auth_budget);
    for p in 0..=PODS {
        for r in 0..5 {
            let r = resource(p, r);
            assert_eq!(
                store.acl_index().resolve_acl(&r),
                acls.resolve_acl(&r),
                "the ACL of {r} differs ({what})"
            );
        }
    }
    let auth = AuthIndex::from_graph(&store.graph);
    let (a, b) = (agent(1), agent(4));
    for (agent, client, issuer) in [
        (None, None, None),
        (Some(a.as_str()), None, None),
        (
            Some(a.as_str()),
            Some("https://app1.ex"),
            Some("https://idp0.ex"),
        ),
        (Some(b.as_str()), Some("https://app0.ex"), None),
    ] {
        let s = Session {
            agent,
            client,
            issuer,
            now: None,
        };
        // Attached policies decide on top of the view.
        let modes = [Mode::Read, Mode::Write, Mode::Control];
        for mode in modes.into_iter().filter(|_| !store.odrl_attached()) {
            assert_eq!(
                *store.accessible(&s, mode),
                auth.accessible(&s, mode),
                "a cached session differs ({what})"
            );
        }
    }
    if let Some(retained) = &store.scoped {
        retained.assert_describes(&store.graph, (provenance, credentials), what);
    }
}

/// One random write.
fn step(run: &mut Run, rng: &mut Rng) {
    let target = a_resource(rng);
    let p = pod_of(&target);
    let doc = format!("{target}{}", run.suffix());
    match rng.below(20) {
        // (1), (4), (6): a document replaced or removed, wherever it stands in the store.
        0..=6 => run.put(rng, &target),
        7..=9 => run.delete(&doc),
        // (3), (5): the documents other pods' policies are in.
        10 if run.acp => {
            let lib = [
                "https://library.ex/".to_owned(),
                format!("https://pod{}.ex/lib", p % 5),
            ];
            let lib = &lib[rng.below(2)];
            run.put(rng, lib);
        }
        // (2): a group document, by any of its names.
        10..=12 if !run.acp => {
            let group = group(rng, p);
            let member = format!(
                "<{group}#t> <http://www.w3.org/2006/vcard/ns#hasMember> <{}>",
                agent(rng.below(6))
            );
            match rng.below(4) {
                0 => run.drop_graph(&group, true),
                1 => run.data(
                    &format!("DELETE DATA {{ GRAPH <{group}> {{ {member} }} }}"),
                    true,
                ),
                _ => run.insert(&group, &member, true),
            }
        }
        // (7), and a rejected document: a statement about a node of another one, or a name no
        // document may use, reaches the store through no checked entry point.
        13 => {
            let other = format!("{}{}", a_resource(rng), run.suffix());
            let statement = match rng.below(3) {
                0 => format!("<{other}#r0> <{ACL}agent> <https://mallory.ex/me>"),
                1 => format!("<{other}#p0> <{ACP}allow> <{ACL}Write>"),
                _ => format!("<{doc}#r0> <{ACL}agent> <urn:sparq:x>"),
            };
            run.insert(&doc, &statement, true);
        }
        // A document another uses comes to state something of its matcher or policy that the
        // rules do not read, or stops stating it: the documents using that node are withheld
        // or return, wherever they are.
        14 if run.acp => {
            let lib = [
                "https://library.ex/.acr".to_owned(),
                format!("https://pod{}.ex/lib.acr", p % 5),
                doc.clone(),
            ];
            let lib = &lib[rng.below(3)];
            let n = rng.below(2);
            let statement = match rng.below(4) {
                0 => format!("<{lib}#p{n}> <{ACP}deny> <{ACL}Append>"),
                1 => format!("<{lib}> <{ACP}access> <https://library.ex/.acr#p{n}>"),
                _ => format!("<{lib}#m{n}> <https://ex.dev/hours> \"9-17\""),
            };
            if rng.one_in(3) {
                let delete = format!("DELETE DATA {{ GRAPH <{lib}> {{ {statement} }} }}");
                run.data(&delete, true);
            } else {
                run.insert(lib, &statement, true);
            }
        }
        // Resources begin and end, alone or with a rule change in the same update.
        14..=16 => run.insert(
            &target,
            &format!("<{target}> <https://ex.dev/p> \"y\""),
            false,
        ),
        17 | 18 => run.drop_graph(&target, false),
        _ => {
            let elsewhere = a_resource(rng);
            let drop = |n: &str| {
                let n = NamedNode::new_unchecked(n);
                sparq_engine::UpdateEffect::Drop(spargebra::algebra::GraphTarget::NamedNode(n))
            };
            let create = sparq_engine::UpdateEffect::Create(node(&elsewhere));
            run.update(&[drop(&doc), drop(&elsewhere), create], true);
        }
    }
}

fn node(iri: &str) -> Term {
    Term::NamedNode(NamedNode::new_unchecked(iri))
}

/// Run the sequences of `seeds`, and check that they rebuilt both ways, by every reason in
/// `reasons`.
fn sequences(acp: bool, seeds: &[u64], steps: usize, reasons: &[&str]) {
    let mut ran: BTreeMap<String, usize> = BTreeMap::new();
    for &seed in seeds {
        let mut rng = Rng::new(seed);
        let mut run = Run::new(&mut rng, acp);
        for _ in 0..steps {
            step(&mut run, &mut rng);
        }
        for (how, n) in run.ran {
            *ran.entry(how).or_default() += n;
        }
    }
    println!("{ran:?}");
    let total: usize = ran.values().sum();
    assert!(ran["scoped"] * 4 > total, "mostly full runs: {ran:?}");
    let always = ["NoRetainedState", "ManyOrigins", "scoped, several origins"];
    for why in reasons.iter().chain(&always) {
        assert!(ran.contains_key(*why), "no run fell back on {why}: {ran:?}");
    }
}

#[test]
fn every_wac_write_leaves_what_a_fresh_materialization_gives() {
    let reasons = ["SharedDocument", "OpaqueOrigin", "RejectionMarks"];
    sequences(false, &[0, 1, 2, 3], 60, &reasons);
}

/// Without `SPARQ_FULL_DIFFERENTIALS`, which the suites after a merge set, half of the sequences
/// run. They meet the same reasons.
#[test]
fn every_acp_write_leaves_what_a_fresh_materialization_gives() {
    let reasons = ["SharedDocument", "OpaqueOrigin", "SharedMatcher"];
    let full = std::env::var_os("SPARQ_FULL_DIFFERENTIALS").is_some_and(|v| !v.is_empty());
    let seeds: &[u64] = if full { &[0, 1, 2, 3] } else { &[0, 2] };
    sequences(true, seeds, 60, &reasons);
}

/// `pods` pods of one document, each granting an agent of its own through a root document,
/// materialized and then written once, so the next write starts from retained state.
fn ready(acp: bool, pods: usize, extra: &str) -> PodStore {
    let mut nq = extra.to_owned();
    for p in 0..pods {
        nq += &format!("<https://pod{p}.ex/e> <https://ex.dev/p> \"x\" <https://pod{p}.ex/e> .\n");
    }
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("loads"));
    store.set_auth_budget(default_auth_budget().without_deadline());
    if acp {
        store.materialize_acp()
    } else {
        store.materialize_wac()
    }
    .expect("materializes");
    for p in 0..pods {
        put(&mut store, acp, p, &agent(p), "Read").expect("puts");
    }
    store
}

/// Replace pod `p`'s root document by one granting `agent` `mode`.
fn put(store: &mut PodStore, acp: bool, p: usize, agent: &str, mode: &str) -> Result<(), String> {
    let root = format!("https://pod{p}.ex/");
    let put = if acp {
        let doc = format!("{root}.acr");
        let content = format!(
            "<{doc}> <{ACP}memberAccessControl> [ <{ACP}apply> [ <{ACP}allow> <{ACL}{mode}> ;\n\
               <{ACP}anyOf> [ <{ACP}agent> <{agent}> ] ] ] ."
        );
        store.put_acl_acp(&doc, &content, "turtle")
    } else {
        let content = format!(
            "<#r> a <{ACL}Authorization> ; <{ACL}default> <{root}> ;\n\
               <{ACL}agent> <{agent}> ; <{ACL}mode> <{ACL}{mode}> ."
        );
        store.put_acl(&format!("{root}.acl"), &content, "turtle")
    };
    put.map(drop)
}

fn how(store: &PodStore) -> (Option<usize>, Option<ScopeFallback>) {
    let stats = store.last_rebuild().expect("a rebuild");
    (stats.scoped_origins, stats.fallback)
}

/// Commit an update of the rules without the checks an authorized one passes.
fn change_rules(store: &mut PodStore, acp: bool, sparql: &str) {
    let effects = sparq_engine::data_update_effects(sparql, &QueryBudget::default());
    let effects = effects.expect("parses").expect("data only");
    let mut fork = store.graph.fork();
    sparq_engine::apply_effects_checked(&mut fork, &effects).expect("applies");
    store
        .try_rules(&mut fork, &effects, None, acp)
        .expect("materializes");
    store
        .commit_update(&effects, None, acp, true)
        .expect("commits");
    assert_equals_fresh(store, acp, sparql);
}

#[test]
fn only_the_first_write_and_one_without_retained_state_derive_the_whole_view() {
    for acp in [false, true] {
        let mut store = ready(acp, 5, "");
        let stats = store.last_rebuild().expect("a rebuild");
        assert_eq!((stats.scoped_rebuilds, stats.fallback_rebuilds), (4, 1));
        assert_eq!(how(&store), (Some(1), None));
        // The caller's own materialization is neither, and drops the state.
        if acp {
            store.materialize_acp()
        } else {
            store.materialize_wac()
        }
        .expect("materializes");
        assert_eq!(how(&store), (None, None));
        let next = |store: &mut PodStore, n: usize| {
            put(store, acp, 1, &agent(n), "Write").expect("puts");
            assert_equals_fresh(store, acp, "a write");
            how(store)
        };
        let full = (None, Some(ScopeFallback::NoRetainedState));
        assert_eq!(next(&mut store, 2), full);
        assert_eq!(next(&mut store, 3), (Some(1), None));
        // An edit the store is not told of, under rules or resources of any pod.
        let edited = store.graph_unchecked_mut();
        edited
            .remove_named(&node("https://pod3.ex/e"))
            .expect("removes");
        assert_eq!(next(&mut store, 4), full);
        store.set_auth_budget(default_auth_budget().without_deadline());
        assert_eq!(next(&mut store, 5), full);
        store.set_auth_limits(default_auth_limits());
        assert_eq!(next(&mut store, 6), full);
        assert_eq!(next(&mut store, 7), (Some(1), None));
        let stats = store.last_rebuild().expect("a rebuild");
        assert_eq!((stats.scoped_rebuilds, stats.fallback_rebuilds), (6, 5));
    }
}

/// The control document of a resource with no path has another origin than the resource, and
/// no other document need name it: creating, changing and removing one reaches both.
#[test]
fn a_control_document_of_a_resource_with_no_path_reaches_the_resource() {
    let resource = "https://bare.ex";
    for acp in [false, true] {
        let suffix = if acp { ".acr" } else { ".acl" };
        let extra = format!(
            "<{resource}> <https://ex.dev/p> \"x\" <{resource}> .\n\
             <https://bad.ex/.acl#r> <{ACL}agent> <urn:sparq:x> <https://bad.ex/.acl> .\n\
             <https://bad.ex/.acr#r> <{ACP}agent> <urn:sparq:x> <https://bad.ex/.acr> .\n"
        );
        let mut store = ready(acp, 9, &extra);
        let doc = format!("{resource}{suffix}");
        assert!(!store.auth.is_withheld(resource));
        // Created, and refused by the loader: the resource is withheld.
        let bad = format!("GRAPH <{doc}> {{ <{doc}#r> <{ACL}agent> <urn:sparq:x> }}");
        change_rules(&mut store, acp, &format!("INSERT DATA {{ {bad} }}"));
        assert_eq!(how(&store), (Some(2), None), "acp: {acp}");
        assert!(store.auth.is_withheld(resource), "acp: {acp}");
        change_rules(&mut store, acp, &format!("DELETE DATA {{ {bad} }}"));
        assert_eq!(how(&store), (Some(2), None), "acp: {acp}");
        assert!(!store.auth.is_withheld(resource), "acp: {acp}");
        // Created again, granting.
        let alice = agent(1);
        let deleted = if acp {
            store.delete_acl_acp(&doc)
        } else {
            store.delete_acl(&doc)
        };
        deleted.expect("deletes");
        let content = format!(
            "<#r> a <{ACL}Authorization> ; <{ACL}accessTo> <{resource}> ;\n\
               <{ACL}agent> <{alice}> ; <{ACL}mode> <{ACL}Read>, <{ACL}Control> .\n\
             <{doc}> <{ACP}accessControl> [ <{ACP}apply> [ <{ACP}allow> <{ACL}Read> ;\n\
               <{ACP}anyOf> [ <{ACP}agent> <{alice}> ] ] ] ."
        );
        if acp {
            store.put_acl_acp(&doc, &content, "turtle")
        } else {
            store.put_acl(&doc, &content, "turtle")
        }
        .expect("puts");
        assert_eq!(how(&store), (Some(2), None), "acp: {acp}");
        assert_equals_fresh(&store, acp, "a grant on a resource with no path");
        let session = Session {
            agent: Some(&alice),
            ..Session::default()
        };
        let read = store.accessible(&session, Mode::Read);
        assert!(read.iter().any(|g| g.as_str() == resource), "acp: {acp}");
    }
}

/// The same for a name with no authority, whose write runs in full.
#[test]
fn a_control_document_of_an_opaque_name_runs_in_full() {
    for acp in [false, true] {
        let suffix = if acp { ".acr" } else { ".acl" };
        let extra = "<urn:o:a> <https://ex.dev/p> \"x\" <urn:o:a> .\n\
             <https://bad.ex/.acl#r> <https://ex.dev/p> <urn:sparq:x> <https://bad.ex/.acl> .\n";
        let mut store = ready(acp, 9, extra);
        let doc = format!("urn:o:a{suffix}");
        let bad = format!("GRAPH <{doc}> {{ <{doc}#r> <{ACL}agent> <urn:sparq:x> }}");
        change_rules(&mut store, acp, &format!("INSERT DATA {{ {bad} }}"));
        assert_eq!(how(&store), (None, Some(ScopeFallback::OpaqueOrigin)));
        assert!(store.auth.is_withheld("urn:o:a"), "acp: {acp}");
    }
}

/// A write that would take the whole store over its budget is refused as a full run refuses
/// it, with the store as it was, and a scoped rebuild follows again only after a full one.
#[test]
fn a_write_past_the_budget_of_the_whole_store_is_refused_with_nothing_changed() {
    for acp in [false, true] {
        let mut store = ready(acp, 6, "");
        // The least budget the store as it stands materializes under.
        let mut budget = store.auth_budget;
        budget.max_input_facts = (1..)
            .find(|n| {
                let mut fork = store.graph.fork();
                budget.max_input_facts = *n;
                let limits = store.auth_limits;
                if acp {
                    let (provenance, credentials) = &store.acp_context;
                    let fork = &mut fork;
                    materialize::materialize_acp_limited(
                        fork,
                        provenance,
                        credentials,
                        limits,
                        budget,
                    )
                } else {
                    materialize::materialize_wac_limited(&mut fork, limits, budget)
                }
                .is_ok()
            })
            .expect("some budget is enough");
        store.set_auth_budget(budget);
        let content = |store: &PodStore| {
            let names = store.graph.named().iter().map(|(n, _)| n.to_string());
            let names: Vec<String> = names.collect();
            names
                .into_iter()
                .map(|n| triples(&store.graph, n.trim_matches(['<', '>'])))
                .collect::<BTreeSet<_>>()
        };
        // At the budget, a write that adds nothing to the whole passes, though in full.
        put(&mut store, acp, 0, &agent(8), "Read").expect("the same number of facts");
        put(&mut store, acp, 0, &agent(9), "Read").expect("the same number of facts");
        assert_eq!(how(&store), (None, Some(ScopeFallback::Allowance)));
        let (graphs, index) = (content(&store), store.auth.canonical());
        let doc = format!("https://pod1.ex/c/{}", if acp { ".acr" } else { ".acl" });
        let text = format!("<{doc}#r> a <{ACL}Authorization> .");
        let refused = if acp {
            store.put_acl_acp(&doc, &text, "turtle")
        } else {
            store.put_acl(&doc, &text, "turtle")
        };
        let refused = refused.expect_err("over the budget of the whole store");
        assert_eq!(
            auth_allowance_refusal(&refused),
            Some(AuthAllowance::InputFacts)
        );
        assert_eq!(content(&store), graphs, "acp: {acp}");
        assert_eq!(store.auth.canonical(), index, "acp: {acp}");
        assert_equals_fresh(&store, acp, "a refused write");
        store.set_auth_budget(default_auth_budget().without_deadline());
        put(&mut store, acp, 2, &agent(3), "Write").expect("puts");
        put(&mut store, acp, 3, &agent(4), "Write").expect("puts");
        assert_eq!(how(&store), (Some(1), None), "acp: {acp}");
        assert_equals_fresh(&store, acp, "a write after a refused one");
    }
}

/// The recorded creator of a resource is an input of its origin's slice, and goes with the
/// resource and its own `.acr`.
#[test]
fn a_scoped_rebuild_follows_the_recorded_creators() {
    let mut store = ready(true, 6, "");
    let root = "https://pod0.ex/.acr";
    let content = format!(
        "<{root}> <{ACP}memberAccessControl> [ <{ACP}apply> [ <{ACP}allow> <{ACL}Read> ;\n\
           <{ACP}anyOf> [ <{ACP}agent> <{ACP}CreatorAgent> ] ] ] ."
    );
    store.put_acl_acp(root, &content, "turtle").expect("puts");
    let (resource, creator) = ("https://pod0.ex/e", agent(2));
    let reads = |store: &PodStore| {
        let session = Session {
            agent: Some(&creator),
            ..Session::default()
        };
        store.decide(&session, resource, Mode::Read).allow
    };
    assert!(!reads(&store));

    // A creator recorded with a commit that changes nothing else.
    let mut staged = store.acp_context.0.clone();
    staged.set_creator(resource, creator.as_str());
    store
        .commit_update(&[], Some(staged), true, true)
        .expect("commits");
    assert_eq!(how(&store), (Some(1), None));
    assert_equals_fresh(&store, true, "a recorded creator");
    assert!(reads(&store));

    // With an `.acr` of its own its facts outlive it, and go when that does.
    let own = format!("{resource}.acr");
    let none = format!("<{own}> <{ACP}accessControl> [ ] .");
    store.put_acl_acp(&own, &none, "turtle").expect("puts");
    let target = spargebra::algebra::GraphTarget::NamedNode(NamedNode::new_unchecked(resource));
    let effects = [sparq_engine::UpdateEffect::Drop(target)];
    let staged = store.staged_provenance(&effects).expect("stages");
    let rebuild = store.provenance_rebuilds(&staged);
    store
        .commit_update(&effects, staged, true, rebuild)
        .expect("commits");
    assert!(store.acp_context.0.creator(resource).is_some());
    store.delete_acl_acp(&own).expect("deletes");
    assert_eq!(how(&store), (Some(1), None));
    assert!(store.acp_context.0.creator(resource).is_none());
    assert_equals_fresh(&store, true, "facts of a resource that is gone");
}

/// A WAC view reads no `.acr`, so writing one derives no origin again; the facts of the resource
/// it governs go all the same.
#[test]
fn a_wac_view_forgets_the_facts_that_go_with_an_acr() {
    let mut store = ready(false, 6, "");
    let (resource, creator) = ("https://pod0.ex/e", agent(2));
    let own = format!("{resource}.acr");
    let control = format!("<{own}> <{ACP}accessControl> [ ] .");
    store.put_acl(&own, &control, "turtle").expect("puts");
    let mut staged = store.acp_context.0.clone();
    staged.set_creator(resource, creator.as_str());
    store
        .commit_update(&[], Some(staged), false, true)
        .expect("commits");
    let target = spargebra::algebra::GraphTarget::NamedNode(NamedNode::new_unchecked(resource));
    let effects = [sparq_engine::UpdateEffect::Drop(target)];
    let staged = store.staged_provenance(&effects).expect("stages");
    let rebuild = store.provenance_rebuilds(&staged);
    store
        .commit_update(&effects, staged, false, rebuild)
        .expect("commits");
    assert!(store.acp_context.0.creator(resource).is_some());

    // A rebuild for another document clears the origins the drop left to be derived.
    let other = "https://pod1.ex/";
    let owner = format!(
        "<#o> a <{ACL}Authorization> ; <{ACL}default> <{other}> ;\n\
           <{ACL}agent> <{creator}> ; <{ACL}mode> <{ACL}Read> ."
    );
    store.put_acl(&format!("{other}.acl"), &owner, "turtle").expect("puts");
    assert!(store.acp_context.0.creator(resource).is_some());

    store.delete_acl(&own).expect("deletes");
    assert_eq!(how(&store), (Some(0), None));
    assert!(store.acp_context.0.creator(resource).is_none());
    assert_equals_fresh(&store, false, "facts of a resource that is gone");
}

/// The check behind the token a rebuild takes may have been made for the other model: the
/// rebuild makes it again, and replaces nothing.
#[test]
fn a_rebuild_for_the_model_not_in_force_is_refused() {
    let mut store = ready(false, 6, "");
    put(&mut store, false, 0, &agent(3), "Read").expect("puts");
    let index = store.auth.canonical();
    let checked = store.matching_model(false).expect("WAC is in force");
    let refused = store.rebuild_checked(true, ReindexScope::Full, checked);
    refused.expect_err("the view in force is WAC");
    assert_eq!(store.auth.canonical(), index);
    put(&mut store, false, 0, &agent(4), "Read").expect("puts");
    assert_eq!(how(&store), (Some(1), None));
    assert_equals_fresh(&store, false, "a write after a refused rebuild");
}

/// The candidates every pod adds are joined with the matchers of every other pod that accept
/// a whole class: the estimate of a full run's charge must grow with both.
#[test]
fn the_estimated_charge_covers_candidates_joined_across_pods() {
    let mut store = ready(true, 6, "");
    for round in 0..2 {
        for p in 0..6 {
            let doc = format!("https://pod{p}.ex/.acr");
            let agents: String = (0..6 * (round + 1))
                .map(|a| format!("<{ACP}agent> <https://agent{p}-{a}.ex/me> ; "))
                .collect();
            let content = format!(
                "<{doc}> <{ACP}memberAccessControl> [ <{ACP}apply> [ <{ACP}allow> <{ACL}Read> ;\n\
                   <{ACP}anyOf> [ {agents} <{ACP}client> <https://app{p}-{round}.ex> ] ,\n\
                     [ <{ACP}agent> <{ACP}AuthenticatedAgent> ] ] ] ."
            );
            store.put_acl_acp(&doc, &content, "turtle").expect("puts");
            assert_eq!(how(&store), (Some(1), None));
            assert_equals_fresh(&store, true, "many candidates");
        }
    }
}

/// An exception matcher that accepts everyone authenticated lists the candidates of the whole
/// store, so a write that adds one elsewhere is not confined to its own origin.
#[test]
fn a_new_candidate_reaches_an_exception_matcher_of_another_origin() {
    let mut store = ready(true, 8, "");
    let doc = "https://pod0.ex/.acr";
    let content = format!(
        "<{doc}> <{ACP}memberAccessControl> [ <{ACP}apply> [ <{ACP}allow> <{ACL}Read> ;\n\
           <{ACP}anyOf> [ <{ACP}agent> <{ACP}PublicAgent> ] ;\n\
           <{ACP}noneOf> [ <{ACP}agent> <{ACP}AuthenticatedAgent> ] ] ] ."
    );
    store.put_acl_acp(doc, &content, "turtle").expect("puts");
    assert_eq!(how(&store), (Some(1), None), "its own slice is widened");
    assert_equals_fresh(&store, true, "an exception for everyone authenticated");
    put(&mut store, true, 1, "https://new.ex/me", "Read").expect("puts");
    assert_eq!(how(&store), (None, Some(ScopeFallback::SharedMatcher)));
    assert_equals_fresh(&store, true, "a new candidate");
    // One that is a candidate already changes nothing elsewhere.
    put(&mut store, true, 2, "https://new.ex/me", "Read").expect("puts");
    let (scoped, why) = how(&store);
    assert_eq!(
        (scoped, why),
        (None, Some(ScopeFallback::SharedMatcher)),
        "it drops agent2"
    );
    put(&mut store, true, 2, "https://new.ex/me", "Write").expect("puts");
    assert_eq!(how(&store), (Some(1), None));
    assert_equals_fresh(&store, true, "a known candidate");
}

/// Two origins use the same policy, so the view holds the facts of its exception matcher
/// once: the origin that stops using it must not take them from the other.
#[test]
fn an_exception_matcher_two_origins_use_outlives_the_one_that_drops_it() {
    let mut store = ready(true, 6, "");
    let lib = "https://library.ex/.acr";
    let library = format!(
        "<{lib}#p> <{ACP}allow> <{ACL}Read> ; <{ACP}anyOf> <{lib}#any> ; <{ACP}noneOf> <{lib}#x> .\n\
         <{lib}#any> <{ACP}agent> <{ACP}PublicAgent> . <{lib}#x> <{ACP}agent> <{}> .",
        agent(3)
    );
    store.put_acl_acp(lib, &library, "turtle").expect("puts");
    for p in 0..2 {
        let doc = format!("https://pod{p}.ex/.acr");
        let uses = format!("<{doc}> <{ACP}memberAccessControl> [ <{ACP}apply> <{lib}#p> ] .");
        store.put_acl_acp(&doc, &uses, "turtle").expect("puts");
        assert_equals_fresh(&store, true, "a use of the library");
    }
    let agent = agent(3);
    let excepted = Session {
        agent: Some(&agent),
        ..Session::default()
    };
    let readable = |store: &PodStore| store.accessible(&excepted, Mode::Read).len();
    assert_eq!(readable(&store), 1, "its own pod only");
    // The same candidates before and after, so nothing else calls for a full run.
    let doc = "https://pod0.ex/.acr";
    let none = format!("<{doc}> <{ACP}memberAccessControl> [ ] .");
    store.put_acl_acp(doc, &none, "turtle").expect("puts");
    assert_eq!(how(&store), (None, Some(ScopeFallback::SharedMatcher)));
    assert_equals_fresh(&store, true, "one use fewer");
    assert_eq!(readable(&store), 1, "still excepted");
}

/// A document that comes to state a condition the rules do not read on its own matcher
/// withholds the pod of another origin that uses the matcher, and returns it when the
/// statement goes; a deny on a policy used through `acp:access` does the same.
#[test]
fn an_unread_statement_in_another_document_withholds_the_pod_that_uses_its_node() {
    for (uses, statement) in [
        (
            "<{doc}> <{ACP}memberAccessControl> [ <{ACP}apply> [ <{ACP}allow> <{ACL}Read> ;\n\
             <{ACP}anyOf> <{lib}#m> ] ] .",
            "<{lib}#m> <https://ex.dev/hours> \"9-17\"",
        ),
        (
            "<{doc}> <{ACP}memberAccessControl> [ <{ACP}apply> [ <{ACP}allow> <{ACL}Read> ;\n\
             <{ACP}anyOf> [ <{ACP}agent> <https://agent0.ex/me> ] ] ] ; <{ACP}access> <{lib}#p> .",
            "<{lib}#p> <{ACP}deny> <{ACL}Read>",
        ),
    ] {
        let (doc, lib) = ("https://pod0.ex/.acr", "https://library.ex/.acr");
        let fill = |text: &str| {
            text.replace("{doc}", doc)
                .replace("{lib}", lib)
                .replace("{ACP}", ACP)
                .replace("{ACL}", ACL)
        };
        let mut store = ready(true, 9, "");
        let library = fill("<{lib}#m> <{ACP}agent> <https://agent0.ex/me> . <{lib}#p> a <{ACP}Policy> .");
        store.put_acl_acp(lib, &library, "turtle").expect("puts");
        store.put_acl_acp(doc, &fill(uses), "turtle").expect("puts");
        let agent = agent(0);
        let session = Session {
            agent: Some(&agent),
            ..Session::default()
        };
        let mut readable = |sparql: Option<&str>| {
            if let Some(change) = sparql {
                let data = format!("{change} DATA {{ GRAPH <{lib}> {{ {} }} }}", fill(statement));
                change_rules(&mut store, true, &data);
                assert_eq!(how(&store).1, None, "{change} runs scoped");
            }
            assert_equals_fresh(&store, true, statement);
            let reads = store.accessible(&session, Mode::Read).len();
            (reads, store.auth.is_withheld("https://pod0.ex/e"))
        };
        assert_eq!(readable(None), (1, false));
        assert_eq!(readable(Some("INSERT")), (0, true), "{statement}");
        assert_eq!(readable(Some("DELETE")), (1, false), "{statement}");
    }
}

#[cfg(feature = "odrl-bridge")]
mod bridged {
    use super::*;
    use sparq_policy::{parse_policy_str, Request, ValidatedPolicy};

    fn policy(rule: &str, resource: &str, assignee: &str) -> ValidatedPolicy {
        parse_policy_str(
            &format!(
                "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .\n\
                 <urn:pol/p> a odrl:Set ; odrl:{rule} [ odrl:action odrl:read ; \
                 odrl:target <{resource}> ; odrl:assignee <{assignee}> ] ."
            ),
            "turtle",
        )
        .expect("parses")
    }

    /// Bridge a random permission or prohibition over the installed view.
    fn grant(run: &mut Run, rng: &mut Rng) {
        let (resource, who) = (a_resource(rng), agent(rng.below(8)));
        let request = Request::new("http://www.w3.org/ns/odrl/2/read")
            .on(&resource)
            .by(&who);
        let granted = if rng.one_in(3) {
            let policy = policy("prohibition", &resource, &who);
            run.store.materialize_odrl_prohibition(&policy, &request)
        } else {
            let policy = policy("permission", &resource, &who);
            run.store.materialize_odrl_permission(&policy, &request)
        };
        granted.expect("bridges");
    }

    fn sequence(acp: bool) {
        let mut grants = 0;
        for seed in 20..23 {
            let mut rng = Rng::new(seed);
            let mut run = Run::new(&mut rng, acp);
            for n in 0..40 {
                if n % 10 == 5 {
                    grant(&mut run, &mut rng);
                }
                step(&mut run, &mut rng);
                grants += triples(&run.store.graph, AUTH_BRIDGED_GRAPH).len();
            }
            assert!(run.ran["scoped"] > 10, "{:?}", run.ran);
        }
        assert!(grants > 0, "nothing was bridged");
    }

    #[test]
    fn a_scoped_wac_rebuild_keeps_the_bridged_grants() {
        sequence(false);
    }

    #[test]
    fn a_scoped_acp_rebuild_keeps_the_bridged_grants() {
        sequence(true);
    }

    /// The bridged grant is no part of the static view, which a scoped rebuild must neither
    /// drop with the slice it replaces nor take into the baseline of the next refresh.
    #[test]
    fn a_bridged_grant_outlives_scoped_rebuilds_until_it_is_withdrawn() {
        for acp in [false, true] {
            let mut store = ready(acp, 5, "");
            let (resource, who) = ("https://pod0.ex/e", agent(0));
            let session = Session {
                agent: Some(&who),
                ..Session::default()
            };
            let request = Request::new("http://www.w3.org/ns/odrl/2/read")
                .on(resource)
                .by(&who);
            store
                .materialize_odrl_permission(&policy("permission", resource, &who), &request)
                .expect("bridges");
            // The static grant to the same agent goes.
            for (n, mode) in [(5, "Read"), (6, "Write")] {
                put(&mut store, acp, 0, &agent(n), mode).expect("puts");
                assert_eq!(how(&store), (Some(1), None));
                assert_equals_fresh(&store, acp, "a write below a bridged grant");
                assert!(store.decide(&session, resource, Mode::Read).allow);
            }
            let other = policy("permission", resource, &agent(8));
            store
                .refresh_odrl_grant(&other, &request, crate::odrl_bridge::BridgeKind::Permission)
                .expect("withdraws");
            assert!(!store.decide(&session, resource, Mode::Read).allow);
            assert_equals_fresh(&store, acp, "a withdrawn grant");
        }
    }

    /// The mark a new, refused document of a resource with no path puts on it at another
    /// origin withholds the bridged grant too.
    #[test]
    fn a_refused_document_withholds_a_bridged_grant_on_a_resource_with_no_path() {
        let (resource, who) = ("https://bare.ex", agent(8));
        for acp in [false, true] {
            let extra = format!("<{resource}> <https://ex.dev/p> \"x\" <{resource}> .\n");
            // A store with a refused document already, so WAC has its marks.
            let bad = |r: &str| {
                let doc = format!("{r}{}", if acp { ".acr" } else { ".acl" });
                format!(
                    "INSERT DATA {{ GRAPH <{doc}> {{ <{doc}#r> <{ACL}agent> <urn:sparq:x> }} }}"
                )
            };
            let mut store = ready(acp, 9, &extra);
            change_rules(&mut store, acp, &bad("https://pod8.ex/e"));
            put(&mut store, acp, 0, &agent(1), "Read").expect("puts");
            let request = Request::new("http://www.w3.org/ns/odrl/2/read")
                .on(resource)
                .by(&who);
            store
                .materialize_odrl_permission(&policy("permission", resource, &who), &request)
                .expect("bridges");
            let session = Session {
                agent: Some(&who),
                ..Session::default()
            };
            let readable = |store: &PodStore| {
                let graphs = store.accessible(&session, Mode::Read);
                graphs.iter().any(|g| g.as_str() == resource)
            };
            assert!(readable(&store), "acp: {acp}");
            let effects = sparq_engine::data_update_effects(&bad(resource), &Default::default());
            store
                .commit_update(&effects.unwrap().unwrap(), None, acp, true)
                .expect("commits");
            assert_eq!(how(&store), (Some(2), None), "acp: {acp}");
            assert!(!readable(&store), "acp: {acp}");
            assert!(!store.decide(&session, resource, Mode::Read).allow);
        }
    }

    /// Policies attached and detached between the writes: every decision is the one of a store
    /// materialized from scratch with the same policies attached.
    fn attached(acp: bool) {
        let mut allowed = 0;
        for seed in 30..32 {
            let mut rng = Rng::new(seed);
            let mut run = Run::new(&mut rng, acp);
            let mut policies: Vec<ValidatedPolicy> = Vec::new();
            for n in 0..40 {
                if n % 12 == 11 {
                    run.store.detach_odrl_policies();
                    policies.clear();
                } else if n % 3 == 0 {
                    let kind = rng.pick(&["permission", "permission", "prohibition"]);
                    let new = policy(kind, &a_resource(&mut rng), &agent(rng.below(3)));
                    run.store.attach_odrl_policy(new.clone()).expect("attaches");
                    policies.push(new);
                }
                let rebuilds = run.ran.values().sum::<usize>();
                step(&mut run, &mut rng);
                if run.ran.values().sum::<usize>() == rebuilds {
                    continue;
                }
                let mut fresh = PodStore::new(run.store.graph.fork());
                fresh.set_auth_budget(run.store.auth_budget);
                let (provenance, credentials) = &run.store.acp_context;
                if acp {
                    fresh.materialize_acp_with_credentials(provenance, credentials)
                } else {
                    fresh.materialize_wac()
                }
                .expect("materializes");
                for policy in &policies {
                    fresh.attach_odrl_policy(policy.clone()).expect("attaches");
                }
                for who in 0..3 {
                    let who = agent(who);
                    let session = Session {
                        agent: Some(&who),
                        ..Session::default()
                    };
                    for mode in [Mode::Read, Mode::Write] {
                        assert_eq!(
                            *run.store.accessible(&session, mode),
                            *fresh.accessible(&session, mode),
                            "{who} {mode:?}, step {n} of {seed}"
                        );
                    }
                    for r in (0..=PODS).flat_map(|p| (0..5).map(move |r| resource(p, r))) {
                        for mode in [Mode::Read, Mode::Write] {
                            let ours = run.store.decide(&session, &r, mode);
                            let theirs = fresh.decide(&session, &r, mode);
                            assert_eq!(ours, theirs, "{who} {mode:?} {r}, step {n} of {seed}");
                            allowed += usize::from(ours.allow);
                        }
                    }
                }
            }
            assert!(run.ran["scoped"] > 10, "{:?}", run.ran);
        }
        assert!(allowed > 0, "nothing was allowed");
    }

    #[test]
    fn attached_policies_decide_as_over_a_fresh_wac_view() {
        attached(false);
    }

    #[test]
    fn attached_policies_decide_as_over_a_fresh_acp_view() {
        attached(true);
    }

    /// A refresh starts from the static view of the last rebuild, a scoped one included.
    #[test]
    fn a_refresh_after_a_scoped_rebuild_starts_from_its_view() {
        for acp in [false, true] {
            let mut store = ready(acp, 5, "");
            put(&mut store, acp, 0, &agent(7), "Read").expect("puts");
            assert_eq!(how(&store), (Some(1), None));
            let view = triples(&store.graph, AUTH_GRAPH);
            store.refresh_odrl_grants().expect("refreshes");
            assert_eq!(triples(&store.graph, AUTH_GRAPH), view);
            put(&mut store, acp, 1, &agent(7), "Read").expect("puts");
            assert_equals_fresh(&store, acp, "a write after a refresh");
        }
    }
}

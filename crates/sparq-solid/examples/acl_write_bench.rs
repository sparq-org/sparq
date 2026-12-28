//! Cost of an access-control write and where it goes (the write-path profile of
//! `research/solid-pod-scoped-materializer-design.md` §5.1). Run:
//!     cargo run -p sparq-solid --example acl_write_bench --release -- [pods] [docs] [runs] [case]
//!
//! Builds `pods` pods of `docs` documents each, every pod governed by its own root control
//! document, then reports the median and spread of one write and of the four phases of the
//! rebuild it ran, from `PodStore::last_rebuild`: assembling the reasoning input, the
//! reasoning fixpoint, installing the view, and bringing the index in line. Every write
//! changes the view. The cases:
//!
//! - `wac` (the default), `acp`: `put_acl` of one pod's root document, which the store
//!   answers by deriving that origin alone;
//! - `wac-shared`: `put_acl` of a group document two pods use, which runs in full
//!   (`ScopeFallback::SharedDocument`), found before anything is derived;
//! - `acp-matcher`: a write that adds and drops a candidate agent while another pod's
//!   exception matcher accepts everyone authenticated, which runs in full
//!   (`ScopeFallback::SharedMatcher`), found only after the origin is derived.

use sparq_core::Graph;
use sparq_solid::{default_auth_budget, default_auth_limits, PodStore};
#[path = "support/mod.rs"]
mod support;
use support::{report, time};

const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const TITLE: &str = "https://ex.dev/ns#title";
/// Named as a control document so that `put_acl` writes it.
const GROUP: &str = "https://groups.ex/team.acl";

fn root_acl(p: usize, subject: &str, mode: &str) -> String {
    format!(
        "<#owner> a <{ACL}Authorization> ; <{ACL}accessTo> </> ; <{ACL}default> </> ;\n\
           <{ACL}agent> <https://owner{p}.ex/card#me> ;\n\
           <{ACL}mode> <{ACL}Read>, <{ACL}Write>, <{ACL}Control> .\n\
         <#other> a <{ACL}Authorization> ; <{ACL}default> </> ;\n\
           {subject} ; <{ACL}mode> <{ACL}{mode}> ."
    )
}

fn root_acr(p: usize, agent: &str, except: &str, mode: &str) -> String {
    format!(
        "<> <{ACP}accessControl> <#c> ; <{ACP}memberAccessControl> <#c> .\n\
         <#c> <{ACP}apply> <#owner>, <#other> .\n\
         <#owner> <{ACP}allow> <{ACL}Read>, <{ACL}Write>, <{ACL}Control> ; <{ACP}anyOf> <#o> .\n\
         <#o> <{ACP}agent> <https://owner{p}.ex/card#me> .\n\
         <#other> <{ACP}allow> <{ACL}{mode}> ; <{ACP}anyOf> <#a> ; <{ACP}noneOf> <#x> .\n\
         <#a> <{ACP}agent> <{agent}> .\n\
         <#x> <{ACP}agent> <{except}> ."
    )
}

fn dataset(pods: usize, docs: usize) -> String {
    let mut nq = String::new();
    for p in 0..pods {
        for d in 0..docs {
            let doc = format!("https://p{p}.ex/notes/d{d}");
            nq.push_str(&format!("<{doc}#it> <{TITLE}> \"doc {d}\" <{doc}> .\n"));
        }
    }
    nq
}

/// Lift the store's count and size caps and its deadline: they guard a server against
/// hostile input, and at their defaults they refuse this harness's own stores at a few
/// hundred pods, which is the range the profile has to cover. The per-document and
/// per-IRI caps stay, as no input here comes near them.
fn lift_auth_caps(store: &mut PodStore) {
    let mut budget = default_auth_budget();
    budget.max_input_bytes = usize::MAX;
    budget.max_generated_bytes = usize::MAX;
    budget.max_input_facts = usize::MAX;
    budget.max_decision_join_rows = usize::MAX;
    budget.max_decision_facts = usize::MAX;
    budget.max_materialize_time = None;
    store.set_auth_budget(budget);
    let mut limits = default_auth_limits();
    limits.max_join_rows = usize::MAX;
    limits.max_total_join_rows = usize::MAX;
    limits.max_facts = usize::MAX;
    store.set_auth_limits(limits);
}

/// The control document `case` writes in run `i`, or, for `None`, the root document of pod `p`
/// it starts from.
fn document(case: &str, p: usize, i: Option<usize>) -> (String, String) {
    let mode = if i.unwrap_or(0).is_multiple_of(2) {
        "Read"
    } else {
        "Write"
    };
    if let ("wac-shared", Some(i)) = (case, i) {
        let member = format!("<https://member{}.ex/card#me>", i % 2);
        let group = format!("<#t> <http://www.w3.org/2006/vcard/ns#hasMember> {member} .");
        return (GROUP.to_owned(), group);
    }
    if case.starts_with("acp") {
        let agent = match i {
            Some(i) if case == "acp-matcher" => format!("https://new{i}.ex/card#me"),
            _ => "https://guest.ex/card#me".to_owned(),
        };
        let except = if case == "acp-matcher" && p == 1 {
            format!("{ACP}AuthenticatedAgent")
        } else {
            "https://blocked.ex/card#me".to_owned()
        };
        let content = root_acr(p, &agent, &except, mode);
        return (format!("https://p{p}.ex/.acr"), content);
    }
    let subject = if case == "wac-shared" && p < 2 {
        format!("<{ACL}agentGroup> <{GROUP}#t>")
    } else {
        format!("<{ACL}agent> <https://guest.ex/card#me>")
    };
    (format!("https://p{p}.ex/.acl"), root_acl(p, &subject, mode))
}

fn main() {
    let arg = |i: usize, default: usize| {
        std::env::args()
            .nth(i)
            .and_then(|a| a.parse().ok())
            .unwrap_or(default)
    };
    let (pods, docs, runs) = (arg(1, 200), arg(2, 20), arg(3, 30));
    let case = std::env::args().nth(4).unwrap_or_else(|| "wac".to_owned());
    assert!(
        ["wac", "acp", "wac-shared", "acp-matcher"].contains(&case.as_str()),
        "unknown case {case}"
    );
    let acp = case.starts_with("acp");
    let mut graph = Graph::load_dataset(&dataset(pods, docs), "nquads").expect("dataset loads");
    for p in 0..pods {
        let (doc, content) = document(&case, p, None);
        let sub = Graph::load_str_with_base(&content, "turtle", &doc).expect("parses");
        let name = oxrdf::NamedNode::new_unchecked(doc).into();
        graph.add_named(name, sub).expect("adds");
    }
    let mut store = PodStore::new(graph);
    lift_auth_caps(&mut store);
    if acp {
        store.materialize_acp()
    } else {
        store.materialize_wac()
    }
    .expect("materializes");
    println!("{case}: {pods} pods x {docs} documents, {runs} runs");

    let mut write = |i: usize| {
        let (doc, content) = document(&case, 0, Some(i));
        let millis = time(|| {
            if acp {
                store.put_acl_acp(&doc, &content, "turtle")
            } else {
                store.put_acl(&doc, &content, "turtle")
            }
            .expect("put_acl");
        });
        (millis, store.last_rebuild().expect("rebuilt").clone())
    };
    let (first, _) = write(1);
    report("the first write", vec![first]);
    let (mut put, mut assemble, mut reason, mut install, mut index) =
        (vec![], vec![], vec![], vec![], vec![]);
    let mut fallbacks = 0;
    for i in 2..runs + 2 {
        let (millis, s) = write(i);
        put.push(millis);
        assemble.push(s.assemble_millis);
        reason.push(s.reason_millis);
        install.push(s.install_millis);
        index.push(s.index_millis);
        fallbacks += usize::from(s.fallback.is_some());
    }
    println!("{fallbacks} of {runs} further writes ran in full");
    report("put_acl", put);
    report("  assemble", assemble);
    report("  reason", reason);
    report("  install view", install);
    report("  index", index);
}

//! The ACP view evaluates only matchers whose terms are all supported.
//!
//! A matcher attribute, a named individual or a mode the rules do not read could narrow an
//! allow, or be what a deny or an exception needs. An `.acr` that states one is withheld, as
//! any inadmissible one is, with every `.acr` that uses its nodes. A statement in another
//! vocabulary counts only on a matcher; anywhere else it is metadata. Each case is decided by
//! the engine and by the independent reference evaluator, which must agree.

mod reference;

use reference::{RefDecision, RefMode};
use sparq_core::Graph;
use sparq_solid::{Mode, PodStore, Session};

const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const R: &str = "https://pod.ex/docs/r";
const ACR: &str = "https://pod.ex/docs/r.acr";
/// A resource with an ordinary `.acr`, in the same pod.
const OTHER: &str = "https://pod.ex/other";
const OTHER_ACR: &str = "https://pod.ex/other.acr";
const SHARED: &str = "https://pod.ex/shared.acr";
const ALICE: &str = "https://alice.ex/card#me";
const BOB: &str = "https://bob.ex/card#me";
const APP: &str = "https://app.ex/id";
const IDP: &str = "https://idp.ex/";

/// One n-quad line per non-empty line of `body`, in graph `doc`, with `acp:`, `acl:`,
/// `rdfs:` and `a` expanded and `#x` read as a node of `doc`.
fn doc(doc: &str, body: &str) -> String {
    body.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let terms: Vec<String> = l
                .splitn(3, ' ')
                .map(|t| match t.split_once(':') {
                    _ if t == "a" => format!("<{RDF_TYPE}>"),
                    _ if t.starts_with('"') || t.starts_with('_') => t.to_owned(),
                    _ if t.starts_with('#') => format!("<{doc}{t}>"),
                    Some(("acp", n)) => format!("<{ACP}{n}>"),
                    Some(("acl", n)) => format!("<{ACL}{n}>"),
                    Some(("rdfs", n)) => format!("<{RDFS}{n}>"),
                    _ => format!("<{t}>"),
                })
                .collect();
            format!("{} <{doc}> .\n", terms.join(" "))
        })
        .collect()
}

/// `R` with an allow of Read to everyone plus `extra`, and `OTHER` readable by everyone.
fn pod(extra: &str) -> String {
    let base = |acr: &str| {
        format!(
            "{acr} acp:accessControl #c
             #c acp:apply #allow
             #allow acp:allow acl:Read
             #allow acp:anyOf #anyone
             #anyone acp:agent acp:PublicAgent"
        )
    };
    [R, OTHER]
        .iter()
        .map(|r| format!("<{r}#it> <https://ex.dev/ns#k> \"v\" <{r}> .\n"))
        .collect::<String>()
        + &doc(
            ACR,
            &format!("{ACR} acp:resource {R}\n{}\n{extra}", base(ACR)),
        )
        + &doc(
            OTHER_ACR,
            &format!("{OTHER_ACR} acp:resource {OTHER}\n{}", base(OTHER_ACR)),
        )
}

/// A deny of Read when `#x` is satisfied, on top of the public allow.
const DENY: &str = "#c acp:apply #deny
     #deny acp:deny acl:Read
     #deny acp:allOf #x";
/// The public allow, except when `#x` is satisfied.
const EXCEPT: &str = "#allow acp:noneOf #x";
/// A second condition of the public allow.
const ALSO: &str = "#allow acp:allOf #x";

fn store(nq: &str) -> PodStore {
    let mut store = PodStore::new(Graph::load_dataset(nq, "nquads").expect("fixture loads"));
    store.materialize_acp().expect("acp materializes");
    store
}

fn alice() -> Session<'static> {
    Session {
        agent: Some(ALICE),
        client: Some(APP),
        issuer: Some(IDP),
        ..Session::default()
    }
}

/// Whether a session with an agent, a client and an issuer reads `r`, by the engine, and by
/// the reference evaluator, which must agree.
fn reads(nq: &str, r: &str) -> bool {
    let engine = store(nq).decide(&alice(), r, Mode::Read).allow;
    let request = reference::acp::Request {
        agent: Some(ALICE),
        client: Some(APP),
        mode: RefMode::Read,
        resource: r,
    };
    let reference = reference::acp::decide(nq, &request).expect("reference parses");
    assert_eq!(
        engine,
        reference == RefDecision::Allow,
        "{r}: engine and reference\n{nq}"
    );
    engine
}

/// Every attribute value the rules do not implement.
const UNSUPPORTED_VALUES: [&str; 13] = [
    "acp:agent acp:PublicClient",
    "acp:agent acp:SomeAgent",
    "acp:agent acl:AuthenticatedAgent",
    "acp:agent http://xmlns.com/foaf/0.1/Agent",
    "acp:agent \"https://alice.ex/card#me\"",
    "acp:client acp:AuthenticatedClient",
    "acp:client acp:PublicAgent",
    "acp:client acl:AuthenticatedAgent",
    "acp:issuer acp:AuthenticatedIssuer",
    "acp:issuer acp:AlwaysSatisfiedRestriction",
    "acp:issuer acp:PublicAgent",
    "acp:vc acp:SomeCredential",
    "acp:agent acp:AlwaysSatisfiedRestriction",
];

/// Every kind of statement that makes a matcher depend on something the rules do not read.
const UNSUPPORTED_CONDITIONS: [&str; 7] = [
    "acp:target https://pod.ex/docs/r",
    "acp:creator https://alice.ex/card#me",
    "acp:owner https://alice.ex/card#me",
    "acp:group https://pod.ex/team",
    "https://ex.dev/ns#tag https://ex.dev/ns#Music",
    "https://ex.dev/ns#until \"2026-01-01\"",
    "#tag \"music\"",
];

#[test]
fn an_unsupported_value_never_loses_a_deny_or_an_exception() {
    assert!(reads(&pod(""), R), "the public allow alone grants");
    for value in UNSUPPORTED_VALUES {
        for role in [DENY, EXCEPT, ALSO] {
            let nq = pod(&format!("{role}\n#x {value}"));
            assert!(!reads(&nq, R), "{value} in\n{role}");
            assert!(reads(&nq, OTHER), "{value}: another document is unaffected");
        }
    }
}

#[test]
fn an_unsupported_condition_never_widens_a_policy() {
    for condition in UNSUPPORTED_CONDITIONS {
        // Alone, and beside a supported attribute that matches (an allow) or does not (a deny).
        for (role, attribute) in [
            (DENY, ""),
            (EXCEPT, ""),
            (ALSO, "#x acp:agent acp:PublicAgent"),
            (DENY, "#x acp:agent acp:PublicAgent"),
        ] {
            let nq = pod(&format!("{role}\n{attribute}\n#x {condition}"));
            assert!(!reads(&nq, R), "{condition} with {attribute:?} in\n{role}");
            assert!(reads(&nq, OTHER));
        }
    }
    // The document's own definitions of an attribute, and of an always-satisfied value.
    for definition in [
        "#tag rdfs:subPropertyOf acp:attribute",
        "#all a acp:AlwaysSatisfiedRestriction",
    ] {
        assert!(!reads(&pod(definition), R), "{definition}");
    }
    // A mode the view does not decide, in a namespace whose modes it does.
    for mode in ["acp:Read", "acl:Access", "\"Read\""] {
        let nq = pod(&format!(
            "#c acp:apply #d\n#d acp:deny {mode}\n#d acp:anyOf #anyone"
        ));
        assert!(!reads(&nq, R), "deny {mode}");
    }
}

/// An access control, a policy, a matcher or a resource named by a literal, such as an IRI in
/// quotes, is no node the rules could follow: the deny or the exception behind it would be lost.
#[test]
fn a_node_named_by_a_literal_withholds_the_document() {
    let alice = format!("#x acp:agent {ALICE}");
    // The deny that alice meets, once its document is read whole.
    let deny = "#c acp:apply #deny\n#deny acp:deny acl:Read";
    for (beside, subject, property, node) in [
        ("", "#allow", "noneOf", "#x"),
        (deny, "#deny", "anyOf", "#x"),
        (deny, "#deny", "allOf", "#x"),
        ("", "#c", "apply", "#deny"),
        ("", ACR, "accessControl", "#c"),
        // A control of its own: the reference gives each one scope.
        ("#m acp:apply #allow", ACR, "memberAccessControl", "#m"),
        ("", ACR, "access", "#allow"),
        ("", ACR, "resource", R),
    ] {
        let iri = match node.starts_with('#') {
            true => format!("{ACR}{node}"),
            false => node.to_owned(),
        };
        let bob_and_alice_read = |object: &str| {
            let nq = pod(&format!(
                "{beside}\n{subject} acp:{property} {object}\n{alice}"
            ));
            let s = store(&nq);
            assert!(reads(&nq, OTHER));
            let bob = Session {
                agent: Some(BOB),
                ..Session::default()
            };
            (s.decide(&bob, R, Mode::Read).allow, reads(&nq, R))
        };
        // Refused as a whole, so that bob, whom nothing excludes, has no access either.
        let literal = bob_and_alice_read(&format!("\"{iri}\""));
        assert_eq!(literal, (false, false), "acp:{property}");
        // Only for the literal: the same document with the node itself is read.
        assert!(bob_and_alice_read(node).0, "acp:{property} {node}");
    }
    // Written as an IRI, the same links are read: this exception is alice.
    assert!(!reads(&pod(&format!("{EXCEPT}\n{alice}")), R));
    assert!(reads(&pod(&format!("{EXCEPT}\n#x acp:agent {BOB}")), R));
}

/// `acp:PublicIssuer` matches every context (ACP §4.4), as `acp:PublicClient` does.
#[test]
fn the_public_issuer_matches_every_context() {
    for public in ["acp:issuer acp:PublicIssuer", "acp:client acp:PublicClient"] {
        for (role, allowed) in [(DENY, false), (EXCEPT, false), (ALSO, true)] {
            let s = store(&pod(&format!("{role}\n#x {public}")));
            for session in [alice(), Session::default()] {
                let read = s.decide(&session, R, Mode::Read).allow;
                assert_eq!(read, allowed, "{public} for {session:?} in\n{role}");
            }
        }
    }
    // Beside a concrete issuer it still matches every context, and beside an agent the
    // agent still decides.
    let s = store(&pod(&format!(
        "{EXCEPT}\n#x acp:issuer acp:PublicIssuer\n#x acp:issuer https://no.ex/\n#x acp:agent {BOB}"
    )));
    assert!(s.decide(&alice(), R, Mode::Read).allow);
    let bob = Session {
        agent: Some(BOB),
        ..Session::default()
    };
    assert!(
        !s.decide(&bob, R, Mode::Read).allow,
        "the exception is bob, by any issuer"
    );
}

/// The statements servers write, typed and annotated, decide as before.
#[test]
fn typed_and_annotated_documents_are_evaluated() {
    let nq = pod(&format!(
        "{ACR} a acp:AccessControlResource
         {ACR} acp:memberAccessControl #m
         #m a acp:AccessControl
         #m acp:apply #allow
         {ACR} http://purl.org/dc/terms/modified \"2026-01-01\"
         #c a acp:AccessControl
         #allow a acp:Policy
         #allow rdfs:label \"public read\"
         #allow acp:allow https://ex.dev/ns#Print
         #anyone a acp:Matcher
         #anyone a https://ex.dev/ns#Everyone
         #anyone rdfs:comment \"everyone\"
         #anyone rdfs:seeAlso https://ex.dev/about
         #anyone http://purl.org/dc/terms/creator {BOB}
         #anyone http://purl.org/dc/elements/1.1/title \"everyone\"
         #anyone http://www.w3.org/2004/02/skos/core#prefLabel \"everyone\"
         #anyone http://www.w3.org/ns/prov#wasAttributedTo {BOB}
         #allow acp:noneOf #x
         #x acp:agent {BOB}
         #x acp:client https://other.ex/id
         #x acp:issuer https://other-idp.ex/
         #x acp:vc https://ex.dev/ns#Member"
    ));
    assert!(reads(&nq, R));
}

/// Metadata in any vocabulary on the document, an access control, a policy, or a node the
/// document does not use as a matcher changes nothing.
#[test]
fn metadata_off_the_matchers_is_ignored() {
    let shared = doc(SHARED, "#note https://ex.dev/ns#managedBy \"app\"");
    let nq = shared
        + &pod(&format!(
            "{ACR} https://ex.dev/ns#managedBy \"app\"
             #c https://ex.dev/ns#order \"1\"
             #allow https://ex.dev/ns#template https://ex.dev/templates#public
             #allow acp:noneOf #x
             #note https://ex.dev/ns#text \"reviewed\"
             #x acp:agent {BOB}"
        ));
    assert!(reads(&nq, R));
}

/// Every way a document shows that a node is a matcher makes a statement in another
/// vocabulary about it a condition, whether or not the policy using it is applied.
#[test]
fn a_node_is_a_matcher_by_use_attribute_or_type() {
    for shown in [
        "#other acp:allOf #n",
        "#other acp:anyOf #n",
        "#other acp:noneOf #n",
        "#n a acp:Matcher",
        "#n acp:agent https://bob.ex/card#me",
        "#n acp:client https://app.ex/id",
        "#n acp:issuer https://idp.ex/",
        "#n acp:vc https://ex.dev/ns#Member",
    ] {
        assert!(reads(&pod(shown), R), "{shown}");
        let nq = pod(&format!("{shown}\n#n https://ex.dev/ns#tag \"x\""));
        assert!(!reads(&nq, R), "{shown}");
    }
    // A blank matcher is its own document's: the same label elsewhere is another node.
    // (The reference evaluator's parser reads no blank nodes.)
    let blank = pod("#allow acp:noneOf _:m\n_:m acp:agent https://bob.ex/card#me");
    let tag = "_:m https://ex.dev/ns#tag \"x\"";
    for (nq, allowed) in [
        (blank.clone(), true),
        (blank.clone() + &doc(SHARED, tag), true),
        (blank + &doc(ACR, tag), false),
    ] {
        assert_eq!(
            store(&nq).decide(&alice(), R, Mode::Read).allow,
            allowed,
            "{nq}"
        );
    }
}

/// `acp:access` states a policy for the `.acr` itself, as some client libraries write it. An
/// allow there grants nothing and changes nothing; a deny, which would be lost, withholds.
#[test]
fn a_policy_of_the_acr_itself_may_allow_but_not_deny() {
    let own = |policy: &str| {
        pod(&format!(
            "#own acp:allOf #alice
             #alice acp:agent {ALICE}
             #c acp:access {policy}"
        ))
    };
    let allows = "\n#own acp:allow acl:Read\n#own acp:allow acl:Write";
    let denies = "\n#own acp:deny acl:Write";
    let shared = |body: &str| {
        doc(
            SHARED,
            &format!("#own acp:allOf #m\n#m acp:agent {ALICE}{body}"),
        )
    };
    let far = own(&format!("{SHARED}#own"));
    for (nq, evaluated) in [
        (own("#own") + &doc(ACR, allows), true),
        (own("#own") + &doc(ACR, denies), false),
        (far.clone() + &shared(allows), true),
        (far.clone() + &shared(denies), false),
    ] {
        assert_eq!(reads(&nq, R), evaluated, "{nq}");
        assert!(reads(&nq, OTHER));
        // It gives no access to the resource, and none to the `.acr`.
        let s = store(&nq);
        assert!(!s.decide(&alice(), R, Mode::Write).allow);
        assert!(!s.decide(&alice(), R, Mode::Control).allow);
    }

    // A policy no loaded document defines may deny. (The reference evaluator does not model
    // documents left out.)
    assert!(!store(&far).decide(&alice(), R, Mode::Read).allow);

    // A write is judged by the document it leaves, whichever half it adds.
    let content = |deny: &str, access: &str| {
        format!(
            "<{SHARED}#p> <{ACP}allow> <{ACL}Read> .
             {deny} {access}"
        )
    };
    let deny = format!("<{SHARED}#p> <{ACP}deny> <{ACL}Write> .");
    let access = format!("<{SHARED}#c> <{ACP}access> <{SHARED}#p> .");
    let mut s = store(&pod(""));
    for (d, a, accepted) in [
        (deny.as_str(), access.as_str(), false),
        ("", &access, true),
        (&deny, "", true),
    ] {
        let written = s.put_acl_acp(SHARED, &content(d, a), "turtle");
        assert_eq!(written.is_ok(), accepted, "{d} {a}: {written:?}");
        assert!(s.decide(&alice(), R, Mode::Read).allow);
    }
}

/// A condition on a node another document uses as a matcher withholds that document, and is
/// refused where the written one depends on it in turn, by update as by replacement.
#[test]
fn a_condition_that_closes_the_written_document_through_another_is_refused() {
    const ADMIN: &str = "https://admin.ex/card#me";
    let admin = Session {
        agent: Some(ADMIN),
        ..Session::default()
    };
    let tag = "https://ex.dev/ns#tag";
    let own = |acr: &str| {
        doc(
            &format!("{acr}.acr"),
            &format!(
                "{acr}.acr acp:accessControl #c
                 #c acp:apply #own
                 #own acp:allow acl:Write
                 #own acp:allOf #admin
                 #admin acp:agent {ADMIN}"
            ),
        )
    };
    let open = |s: &PodStore| s.decide(&alice(), R, Mode::Read).allow;
    // ACR uses #n of SHARED as an exception; SHARED, in the cycle, applies a policy of ACR.
    // The same where ACR states #n as a policy of its own, and the write adds a deny.
    let edge = format!("<{SHARED}#c> <{ACP}apply> <{ACR}#allow> .");
    for (use_of_n, condition) in [
        ("#allow acp:noneOf", format!("<{SHARED}#n> <{tag}> 1")),
        (
            "#c acp:access",
            format!("<{SHARED}#n> <{ACP}deny> <{ACL}Write>"),
        ),
    ] {
        let insert = format!("INSERT DATA {{ GRAPH <{SHARED}> {{ {condition} }} }}");
        let uses = pod(&format!("{use_of_n} {SHARED}#n")) + &own(SHARED);
        let cycle = uses.clone() + &doc(SHARED, &format!("#c acp:apply {ACR}#allow"));

        let mut s = store(&cycle);
        assert!(open(&s));
        s.update_as_acp(&admin, &insert).expect_err("the update");
        s.put_acl_acp(SHARED, &format!("{edge} {condition} ."), "turtle")
            .expect_err("the replacement");
        assert!(open(&s), "nothing changed");
        // Without the way back the written document stays open, and only its user is withheld.
        let mut s = store(&(uses + &doc(SHARED, "#c a acp:AccessControl")));
        s.update_as_acp(&admin, &insert).expect("accepted");
        assert!(!open(&s));
    }
}

/// Withholding reaches every document that uses the matcher, whichever document defines it.
#[test]
fn a_matcher_of_another_document_withholds_its_users() {
    let shared = |body: &str| doc(SHARED, body);
    let policy = format!("#c acp:apply {SHARED}#deny");
    let matcher =
        format!("#c acp:apply #deny\n#deny acp:deny acl:Read\n#deny acp:allOf {SHARED}#x");
    let deny = "#deny acp:deny acl:Read\n#deny acp:allOf #x\n";
    for (role, defines) in [(&policy, deny), (&matcher, "")] {
        let known = pod(role) + &shared(&format!("{defines}#x acp:agent {BOB}"));
        assert!(
            reads(&known, R),
            "a supported matcher that is not satisfied"
        );
        for term in [
            "acp:client acp:AuthenticatedClient",
            "https://ex.dev/ns#tag \"x\"",
        ] {
            let nq = pod(role) + &shared(&format!("{defines}#x {term}"));
            assert!(!reads(&nq, R), "{term} through\n{role}");
            assert!(reads(&nq, OTHER));
        }
    }
}

/// A write that would add an unsupported term to an access-control resource is refused, so a
/// writer cannot withhold their own resource; one that removes it is accepted and restores
/// the resource and those that use the document.
#[test]
fn writes_are_checked_and_a_repair_restores_the_users() {
    let bad = format!("<{SHARED}#x> <{ACP}client> <{ACP}AuthenticatedClient> .\n");
    let good = format!("<{SHARED}#x> <{ACP}client> <https://other.ex/id> .\n");
    let matcher =
        format!("#c acp:apply #deny\n#deny acp:deny acl:Read\n#deny acp:allOf {SHARED}#x");
    let mut s = store(&(pod(&matcher) + &doc(SHARED, "#x acp:client acp:AuthenticatedClient")));
    assert!(!s.decide(&alice(), R, Mode::Read).allow);
    s.put_acl_acp(SHARED, &good, "ntriples")
        .expect("the repair is accepted");
    assert!(
        s.decide(&alice(), R, Mode::Read).allow,
        "the user of the repaired document"
    );
    let refused = s
        .put_acl_acp(SHARED, &bad, "ntriples")
        .expect_err("an unsupported term");
    assert!(refused.contains("nothing was changed"), "{refused}");
    assert!(
        s.decide(&alice(), R, Mode::Read).allow,
        "and nothing changed"
    );
}

/// A write is judged by the document it leaves: a matcher and a condition the rules do not
/// read are refused together, whichever of the two the write adds.
#[test]
fn a_write_may_not_leave_a_matcher_with_an_unread_condition() {
    const ADMIN: &str = "https://admin.ex/card#me";
    const UNREAD: &str = "https://pod.ex/unread.acr";
    let admin = Session {
        agent: Some(ADMIN),
        ..Session::default()
    };
    let tag = "https://ex.dev/ns#tag";
    let base = pod(&format!(
        "#tagged {tag} \"x\"
         #plain acp:agent {BOB}"
    )) + &doc(SHARED, &format!("#far {tag} \"x\"\n#near acp:agent {BOB}"))
        + &doc(
            UNREAD,
            &format!("#p acp:allOf #m\n#m acp:agent {BOB}\n#m {tag} \"x\""),
        )
        // An access-control resource is written under its own.
        + &doc(
            &format!("{ACR}.acr"),
            &format!(
                "{ACR}.acr acp:accessControl #c
                 #c acp:apply #own
                 #own acp:allow acl:Write
                 #own acp:allOf #admin
                 #admin acp:agent {ADMIN}"
            ),
        );
    let insert = |body: &str| format!("INSERT DATA {{ GRAPH <{ACR}> {{ {body} }} }}");
    for refused in [
        format!("<{ACR}#plain> <{tag}> 1"),
        format!("<{ACR}#tagged> <{ACP}agent> <{BOB}>"),
        format!("<{ACR}#tagged> a <{ACP}Matcher>"),
        format!("<{ACR}#allow> <{ACP}noneOf> <{ACR}#tagged>"),
        format!("<{ACR}#new> <{tag}> 1 ; <{ACP}agent> <{BOB}>"),
        format!("<{ACR}#allow> <{ACP}noneOf> <{SHARED}#far>"),
        format!("<{ACR}#c> <{ACP}apply> <{UNREAD}#p>"),
    ] {
        let mut s = store(&base);
        let e = s
            .update_as_acp(&admin, &insert(&refused))
            .expect_err(&refused);
        assert!(e.contains("nothing was changed"), "{e}");
        assert!(s.decide(&alice(), R, Mode::Read).allow, "{refused}");
    }
    let mut s = store(&base);
    for accepted in [
        insert(&format!("<{ACR}#allow> <{tag}> 1")),
        insert(&format!("<{ACR}#allow> <{ACP}noneOf> <{SHARED}#near>")),
        // The condition goes in the write that makes its node a matcher.
        format!(
            "DELETE DATA {{ GRAPH <{ACR}> {{ <{ACR}#tagged> <{tag}> \"x\" }} }} ;
             INSERT DATA {{ GRAPH <{ACR}> {{ <{ACR}#tagged> <{ACP}agent> <{BOB}> }} }}"
        ),
    ] {
        s.update_as_acp(&admin, &accepted).expect(&accepted);
        assert!(s.decide(&alice(), R, Mode::Read).allow, "{accepted}");
    }
    // The same for a replaced document, judged by its new content alone.
    let body =
        |n: &str| format!("<{SHARED}#near> <{ACP}agent> <{BOB}> .\n<{SHARED}#{n}> <{tag}> 1 .");
    s.put_acl_acp(SHARED, &body("near"), "turtle")
        .expect_err("a condition on a matcher");
    s.put_acl_acp(SHARED, &body("note"), "turtle")
        .expect("metadata");
    assert!(s.decide(&alice(), R, Mode::Read).allow);
}

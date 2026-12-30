//! A policy with an incomplete rule, or with a statement its parsed rules could not hold, is
//! refused as a whole. Each refusal has a neighbour that is still accepted.
use sparq_policy::{evaluate, parse_policy_str, Request};

const RDF: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#";

fn parse(body: &str) -> Result<sparq_policy::ValidatedPolicy, String> {
    let rdf = format!("@prefix o: <http://www.w3.org/ns/odrl/2/> . @prefix : <urn:> . {body}");
    parse_policy_str(&rdf, "turtle")
}

#[track_caller]
fn refused(body: &str, why: &str) {
    let err = parse(body).expect_err(body);
    assert!(err.contains(why), "{body}: {err}");
}

fn allows(body: &str, action: &str, target: &str, party: &str) -> bool {
    let request = Request::new(format!("http://www.w3.org/ns/odrl/2/{action}"))
        .on(target)
        .by(party);
    evaluate(&parse(body).expect(body), &request).allow
}

#[test]
fn a_rule_needs_its_own_action() {
    for kind in ["permission", "prohibition"] {
        refused(&format!(":p o:{kind} [ o:target :x ] ."), "no odrl:action");
        refused(
            &format!(":p o:{kind} [ o:target :x ; :action o:read ] ."),
            "no odrl:action",
        );
        refused(&format!(":p o:{kind} :r ."), "no odrl:action");
        assert!(parse(&format!(":p o:{kind} [ o:action o:read ] .")).is_ok());
    }
    // A rule that states its class and nothing else is the test suite's "any request".
    let any = ":p o:permission :r . :r a o:Permission .";
    assert!(allows(any, "read", "urn:x", "urn:a"));
    assert!(!allows(
        ":p o:prohibition :r . :r a o:Prohibition .",
        "read",
        "urn:x",
        "urn:a"
    ));
    for more in [":r o:target :x .", ":r :action o:read .", ":r a o:Duty ."] {
        refused(&format!("{any} {more}"), "no odrl:action");
    }
    refused(
        ":p o:permission :r . :r a o:Prohibition .",
        "no odrl:action",
    );
    // It would not cover the sale that the permission grants.
    refused(
        ":p o:permission [ o:action o:sell ] ; o:prohibition :r . :r a o:Prohibition .",
        "no odrl:action",
    );
    let duty = ":p o:obligation [ o:action o:inform ; o:target :x ] .";
    assert!(parse(&format!("{any} {duty}")).is_ok());
    // One complete rule does not cover for another.
    refused(
        ":p o:permission [ o:action o:read ] , [ o:target :x ] .",
        "no odrl:action",
    );
}

#[test]
fn a_rule_that_no_policy_has_is_not_ignored() {
    let policy = ":p o:permission [ o:action o:read ] .";
    for rule in [
        ":q o:prohibtion [ o:action o:read ; o:target :x ] .",
        ":r a o:Prohibition ; o:action o:read ; o:target :x .",
        ":r a o:Prohibition .",
        ":r a o:Permission ; o:target :x .",
        ":r o:action o:read .",
        ":r o:target :x .",
        "[] o:assignee :a .",
        ":r o:constraint [ o:leftOperand o:purpose ; o:operator o:eq ; o:rightOperand :v ] .",
        ":r o:duty [ o:action o:inform ] .",
        ":q o:prohibtion [ o:target :x ; o:assignee :a ] .",
    ] {
        for policy in [policy, ":p o:permission :r1 . :r1 a o:Permission ."] {
            refused(&format!("{policy} {rule}"), "is written as a rule");
        }
    }
    // What somebody has to do is no rule about access.
    for duty in [
        ":p o:obligation [ o:action o:inform ; o:consequence [ o:action o:pay ] ] .",
        ":p o:prohibition [ o:action o:sell ; o:remedy [ o:action o:delete ] ] .",
        ":p o:permission [ o:action o:sell ; o:duty [ o:action o:pay ; o:failure [ o:action o:inform ] ] ] .",
    ] {
        assert!(parse(&format!("{policy} {duty}")).is_ok(), "{duty}");
    }
}

#[test]
fn a_rule_is_linked_as_what_its_class_says() {
    let body = "o:action o:read ; o:target :x";
    for (class, linked) in [
        ("Prohibition", format!("o:permission [ a o:Prohibition ; {body} ]")),
        ("Prohibition", format!("o:permission [ a o:Permission , o:Prohibition ; {body} ]")),
        ("Prohibition", format!("o:obligation [ a o:Prohibition ; {body} ]")),
        ("Prohibition", format!("o:prohibition [ {body} ; o:remedy [ a o:Prohibition ; {body} ] ]")),
        ("Permission", format!("o:prohibition [ a o:Permission ; {body} ]")),
        ("Permission", format!("o:obligation [ a o:Permission ; {body} ]")),
    ] {
        refused(
            &format!(":p o:permission [ o:action o:write ] ; {linked} ."),
            &format!("has the class odrl:{class}, but is linked as something else"),
        );
    }
    for kind in ["permission", "prohibition"] {
        refused(
            &format!(":p o:{kind} [ a o:Duty ; {body} ] ."),
            "has the class odrl:Duty, but is linked as a permission or prohibition",
        );
    }
    assert!(parse(&format!(
        ":p o:permission [ a o:Permission ; o:action o:use ; o:duty [ a o:Duty ; o:action o:pay ] ] ;
            o:prohibition [ a o:Prohibition ; {body} ] ."
    ))
    .is_ok());
}

#[test]
fn a_group_that_odrl_defines_is_a_party_collection() {
    let of = |assignee: &str| {
        let body = format!(":p o:prohibition [ o:action o:read ; o:assignee {assignee} ] .");
        parse(&body).expect(&body).party_collections.clone()
    };
    for group in ["AllAuthenticated", "AllConnections"] {
        let iri = format!("http://www.w3.org/ns/odrl/2/{group}");
        assert_eq!(Vec::from_iter(of(&format!("o:{group}"))), [iri]);
    }
    assert!(of(":a").is_empty() && of("o:All").is_empty());
    // Whoever asks may be in the group, unless the request states memberships.
    let known = parse(
        ":p o:permission [ o:action o:read ] ; o:prohibition [ o:action o:read ; o:assignee o:AllConnections ] .",
    )
    .expect("parses");
    let read = Request::new("http://www.w3.org/ns/odrl/2/read").on("urn:x").by("urn:a");
    assert!(!evaluate(&known, &read).allow);
    let outside = read.with_party_membership("urn:a", "urn:team");
    assert!(evaluate(&known, &outside).allow);
    // A prohibition for all of them needs no evidence, not even a party.
    let all = parse(
        ":p o:permission [ o:action o:read ] ; o:prohibition [ o:action o:read ; o:target :x ; o:assignee o:All ] .",
    )
    .expect("parses");
    let read = |target: &str| Request::new("http://www.w3.org/ns/odrl/2/read").on(target);
    for request in [read("urn:x"), read("urn:x").by("urn:a")] {
        assert!(!evaluate(&all, &request).allow);
    }
    assert!(evaluate(&all, &read("urn:y").by("urn:a")).allow);
}

#[test]
fn a_constraint_is_read_whole_or_refused() {
    let is = |v: &str| format!("o:leftOperand o:purpose ; o:operator o:eq ; o:rightOperand :{v}");
    let (v, w) = (is("v"), is("w"));
    let undefined = "does not define for it";
    let one = "of which one would be read";
    let sequence = format!("{v} ; o:andSequence ( [ {w} ] )");
    let mut cases = vec![
        (format!("{w} ; o:or [ {v} ]"), one),
        (format!("o:or [ {v} ] ; o:and [ {w} ]"), one),
        (format!("o:or [ {v} ] ; o:andSequence ( [ {w} ] )"), one),
        (format!("o:operator o:eq ; o:xone [ {v} ]"), one),
        (format!("{v} ; o:rightOperandReference :w"), one),
        (format!("o:or [ {v} ] ; o:unit :u"), one),
        (format!("o:and [ {v} ] ; o:status :s"), one),
        (format!("o:xone [ {v} ] ; o:dataType :t"), one),
        (format!("{v} ; {RDF}first> [ {w} ] ; {RDF}rest> ()"), one),
        (sequence, one),
        (format!("o:and [ {v} ] ; o:andd [ {w} ]"), undefined),
    ];
    for property in ["unti", "refinement", "constraint", "target", "assignee"] {
        cases.push((format!("{v} ; o:{property} :y"), undefined));
    }
    for (constraint, why) in cases {
        // On the rule, as an operand, in a list, and further down.
        for nested in [
            format!("[ {constraint} ]"),
            format!("[ o:and [ {constraint} ] ]"),
            format!("[ o:or ( [ {v} ] [ {constraint} ] ) ]"),
            format!("[ o:and [ o:xone ( [ {constraint} ] ) ] ]"),
        ] {
            for kind in ["permission", "prohibition"] {
                refused(
                    &format!(":p o:{kind} [ o:action o:read ; o:constraint {nested} ] ."),
                    why,
                );
            }
        }
    }
    for whole in [
        format!("{v} ; o:status :s ; o:dataType :t ; o:uid :c ; :note :n ; a o:Constraint"),
        "o:leftOperand o:purpose ; o:operator o:eq ; o:rightOperandReference :v".into(),
        format!("o:and [ {v} ] , [ o:or ( [ {v} ] [ {w} ] ) ] ; a o:LogicalConstraint"),
    ] {
        let body = format!(":p o:permission [ o:action o:read ; o:constraint [ {whole} ] ] .");
        assert!(parse(&body).is_ok(), "{whole}");
    }
    // A constraint that no rule has limits nothing.
    assert!(parse(&format!(
        ":p o:permission [ o:action o:read ] . :c {v} ; o:or [ {w} ] ."
    ))
    .is_ok());
}

#[test]
fn a_duty_says_what_has_to_be_done() {
    let duty = |duty: &str| format!(":p o:permission [ o:action o:read ; o:duty [ {duty} ] ] .");
    assert!(parse(&duty(
        "o:action o:inform ; o:informedParty :a ; o:target :x"
    ))
    .is_ok());
    // Without an action it takes a discharged `use`, which is no less.
    assert!(!allows(&duty("o:target :x"), "read", "urn:x", "urn:a"));
    refused(&duty("o:action o:inform , o:delete"), "has several");
    for property in ["constrant", "duty", "remedy"] {
        refused(
            &duty(&format!(
                "o:action o:inform ; o:{property} [ o:action o:use ]"
            )),
            "does not define for it",
        );
    }
}

#[test]
fn a_rule_property_that_odrl_does_not_define_is_not_ignored() {
    for kind in ["permission", "prohibition"] {
        let other = if kind == "permission" {
            "remedy"
        } else {
            "duty"
        };
        for property in [
            "asignee",
            "targets",
            "refinement",
            "obligation",
            "Constraint",
            "consequence",
            other,
        ] {
            refused(
                &format!(":p o:{kind} [ o:action o:read ; o:{property} :v ] ."),
                "does not define for it",
            );
        }
        // ODRL's descriptive properties and other vocabularies are fine.
        assert!(parse(&format!(
            ":p o:{kind} [ o:action o:read ; o:uid :r ; o:informedParty :a ; o:payeeParty :b ; o:output :y ; :note :n ] ."
        ))
        .is_ok());
    }
}

#[test]
fn a_policy_property_that_odrl_does_not_define_is_not_ignored() {
    let rule = "o:permission [ o:action o:read ]";
    for property in [
        "prohibtion",
        "asignee",
        "Constraint",
        "inheritsFrom",
        "duty",
        "remedy",
        "consequence",
        "refinement",
    ] {
        refused(
            &format!(":p {rule} ; o:{property} :v ."),
            "does not define for it",
        );
        // Nor on a policy that only its class, or its parent, tells.
        for policy in [":q a o:Agreement", ":q o:inheritFrom :p"] {
            refused(
                &format!(":p {rule} . {policy} ; o:{property} :v ."),
                "does not define for it",
            );
        }
    }
    assert!(parse(&format!(
        ":p a o:Offer ; {rule} ; o:uid :p ; o:profile :f ; o:assigner :a ; o:conflict o:prohibit ;
            o:obligation [ o:action o:inform ] ; :note :n ."
    ))
    .is_ok());
}

#[test]
fn a_prohibition_has_to_be_able_to_match() {
    let policy = |rule: &str, more: &str| {
        format!(":p o:permission [ o:action o:use ] ; o:prohibition [ {rule} ] . {more}")
    };
    for (rule, more) in [
        ("o:action o:raed", ""),
        ("o:action \"read\"", ""),
        (
            "o:action :a",
            ":a <http://www.w3.org/1999/02/22-rdf-syntax-ns#value> o:read .",
        ),
        ("o:action o:read ; o:target ()", ""),
        ("o:action o:read ; o:target \"x\"", ""),
        ("o:action o:read ; o:assignee \"a\"", ""),
        (
            "o:action o:read ; o:target \"urn:x\"^^<http://www.w3.org/2001/XMLSchema#anyURI>",
            "",
        ),
        ("o:action o:read ; o:target :t", ":t a o:Asset ; o:uid :x ."),
        ("o:action o:read ; o:target :t", ":t o:uid \"urn:x\" , \"urn:t\" ."),
        ("o:action o:read ; o:target o:All", ""),
        (
            "o:action o:read ; o:target :c",
            ":c a o:AssetCollection ; o:source :x .",
        ),
        (
            "o:action o:read ; o:assignee :c",
            ":c a o:PartyCollection ; o:source :x .",
        ),
    ] {
        refused(&policy(rule, more), "no request can match");
    }
    for (rule, more) in [
        ("o:action o:write", ""),
        ("o:action :custom ; o:target :x", ""),
        ("o:action o:read ; o:target :x", ":x a o:Asset ; o:uid :x ."),
        ("o:action o:read ; o:target :x", ":x o:uid \"urn:x\" ."),
        (
            "o:action o:read ; o:target :c",
            ":c a o:AssetCollection . :x o:partOf :c .",
        ),
        (
            "o:action o:read ; o:target :c",
            ":c a o:AssetCollection ; o:source :s . :x o:partOf :c .",
        ),
        // Whoever evaluates it may know the members.
        (
            "o:action o:read ; o:assignee :c",
            ":c a o:PartyCollection .",
        ),
        ("o:action o:read ; o:assignee o:All", ""),
    ] {
        assert!(parse(&policy(rule, more)).is_ok(), "{rule}");
    }
}

#[test]
fn a_prohibition_states_one_value_for_each_property() {
    for values in [
        "o:action o:read , o:sell ; o:target :x",
        "o:action o:read ; o:target :x , :y",
        "o:action o:read ; o:assignee :a , :b",
    ] {
        refused(&format!(":p o:prohibition [ {values} ] ."), "has several");
        // The first value of a permission grants less than written, never more.
        assert!(parse(&format!(":p o:permission [ {values} ] .")).is_ok());
    }
    let split = ":p o:permission [ o:action o:read ] ;
        o:prohibition [ o:action o:read ; o:target :x ] , [ o:action o:read ; o:target :y ] .";
    assert!(!allows(split, "read", "urn:x", "urn:a"));
    assert!(!allows(split, "read", "urn:y", "urn:a"));
    assert!(allows(split, "read", "urn:z", "urn:a"));
}

#[test]
fn a_policy_level_property_must_be_repeated_by_every_rule() {
    let why = "is stated for all of";
    // (stated for the policy, a rule without it, a rule that repeats it)
    for (shared, bare, own) in [
        (
            "o:target :x",
            "o:action o:read",
            "o:action o:read ; o:target :x",
        ),
        (
            "o:assignee :a",
            "o:action o:read",
            "o:action o:read ; o:assignee :a",
        ),
    ] {
        for kind in ["permission", "prohibition"] {
            refused(&format!(":p {shared} ; o:{kind} [ {bare} ] ."), why);
            refused(
                &format!(":p {shared} ; o:{kind} [ {own} ] , [ {bare} ] ."),
                why,
            );
            assert!(parse(&format!(":p {shared} ; o:{kind} [ {own} ] .")).is_ok());
            // A parent's rules do not repeat it.
            refused(
                &format!(":p {shared} ; o:inheritFrom :q . :q o:{kind} [ {own} ] ."),
                "inherits rules and states",
            );
        }
    }
    // A prohibition has to state that same value, and no other of them is left. A permission
    // that has its own is not widened.
    for more in ["o:target :x", "o:target :x , :y"] {
        let rule = "[ o:action o:read ; o:target :y ]";
        refused(&format!(":p {more} ; o:prohibition {rule} ."), why);
        assert!(!allows(
            &format!(":p {more} ; o:permission {rule} ."),
            "read",
            "urn:x",
            "urn:a"
        ));
    }
    refused(
        ":p o:action o:sell ; o:prohibition [ o:action o:use ] .",
        why,
    );
    let each = ":x o:hasPolicy :p . :y o:hasPolicy :p .
        :p o:permission [ o:action o:read ; o:target :x ] , [ o:action o:read ; o:target :y ] .";
    assert!(allows(each, "read", "urn:x", "urn:a"));
    assert!(!allows(each, "read", "urn:z", "urn:a"));
    // Pointing at one rule instead of the policy.
    refused(
        ":a o:assigneeOf :r . :p o:permission :r . :r o:action o:read .",
        why,
    );
    // The same statements made from the asset's or the party's side.
    refused(
        ":x o:hasPolicy :p . :p o:permission [ o:action o:read ] .",
        why,
    );
    refused(
        ":a o:assigneeOf :p . :p o:permission [ o:action o:read ] .",
        why,
    );
    let own = ":x o:hasPolicy :p . :p o:permission [ o:action o:read ; o:target :x ] .";
    assert!(allows(own, "read", "urn:x", "urn:a"));
    assert!(!allows(own, "read", "urn:y", "urn:a"));
    // An asset or party statement about something else is no policy-level property.
    assert!(parse(":x o:hasPolicy :other . :p o:permission [ o:action o:read ] .").is_ok());
}

#[test]
fn a_constraint_on_the_policy_is_not_dropped() {
    let c = "[ o:leftOperand o:purpose ; o:operator o:eq ; o:rightOperand :v ]";
    refused(
        &format!(":p o:constraint {c} ; o:permission [ o:action o:read ] ."),
        "odrl:constraint itself",
    );
    refused(
        &format!(":p o:constraint {c} ; o:inheritFrom :q . :q o:permission [ o:action o:read ] ."),
        "odrl:constraint itself",
    );
    assert!(parse(&format!(
        ":p o:permission [ o:action o:read ; o:constraint {c} ] ."
    ))
    .is_ok());
}

#[test]
fn an_inherited_policy_has_to_be_in_the_document() {
    let child = ":p o:inheritFrom :parent ; o:permission [ o:action o:read ] .";
    refused(child, "inherits from");
    refused(&format!("{child} :parent a o:Set ."), "inherits from");
    assert!(parse(&format!(
        "{child} :parent o:obligation [ o:action o:inform ] ."
    ))
    .is_ok());
    // A policy that only inherits is there if its parent is.
    let middle = format!("{child} :parent o:inheritFrom :top .");
    refused(&middle, "inherits from");
    let top = ":top o:prohibition [ o:action o:read ; o:target :x ] .";
    assert!(!allows(
        &format!("{middle} {top}"),
        "read",
        "urn:x",
        "urn:a"
    ));
    // Its rules apply once they are there.
    let both = format!("{child} :parent o:prohibition [ o:action o:read ; o:target :x ] .");
    assert!(!allows(&both, "read", "urn:x", "urn:a"));
    assert!(allows(&both, "read", "urn:y", "urn:a"));
}

/// The members of a collection are read once, not for every prohibition on it.
#[test]
fn many_prohibitions_on_one_collection_stay_within_the_budget() {
    let mut body = String::from(":c a o:AssetCollection ; o:source :s . ");
    for n in 0..300 {
        body += &format!(":p o:prohibition [ o:action o:read ; o:target :c ; o:assignee :a{n} ] . ");
    }
    for n in 0..3000 {
        body += &format!(":x{n} o:partOf :c . ");
    }
    assert_eq!(parse(&body).expect("within the budget").prohibitions.len(), 300);
}

/// ODRL's own groups have members no document lists. A recipient constraint that names one is as
/// unknown as with a declared collection, inside a compound and in a list too. One that names
/// `odrl:All`, which is everyone, stays unknown when the request states other memberships.
#[test]
fn a_recipient_constraint_may_name_a_group_that_odrl_defines() {
    let atom = |operator: &str, bound: &str| {
        format!(
            "[ o:leftOperand o:recipient ; o:operator o:{operator} ;
               o:rightOperand {bound} ]"
        )
    };
    let read = || Request::new("http://www.w3.org/ns/odrl/2/read").on("urn:x").by("urn:bob");
    let outsider = read().with_party_memberships(<[(&str, &str); 0]>::default());
    let other = read().with_party_membership("urn:bob", "urn:other");
    let policies = |constraint: &str| {
        [
            "",
            "o:permission [ o:action o:read ] ;",
        ]
        .map(|permitted| {
            let kind = if permitted.is_empty() { "permission" } else { "prohibition" };
            let body = format!(
                ":p a o:Set ; {permitted} o:{kind} [ o:action o:read ; o:constraint {constraint} ] ."
            );
            parse(&body).expect(&body)
        })
    };
    for group in ["AllAuthenticated", "AllConnections", "Group", "All"] {
        let iri = format!("http://www.w3.org/ns/odrl/2/{group}");
        for (operator, bound) in [
            ("eq", format!("o:{group}")),
            ("isA", format!("o:{group}")),
            ("neq", format!("o:{group}")),
            ("isPartOf", format!(":carol , o:{group}")),
            ("isAnyOf", format!("( :carol o:{group} )")),
            ("isNoneOf", format!("( o:{group} :carol )")),
        ] {
            let atom = atom(operator, &bound);
            for constraint in [
                atom.clone(),
                format!("[ o:and {atom} ]"),
                format!("[ o:or {atom} ]"),
                format!("[ o:xone [ o:and {atom} ] ]"),
            ] {
                let context = format!("{operator} {group}: {constraint}");
                let [permission, prohibition] = policies(&constraint);
                for p in [&permission, &prohibition] {
                    assert!(p.party_collections.contains(&iri), "{context}");
                    assert!(!evaluate(p, &read()).allow, "{context}");
                    if group == "All" {
                        assert!(!evaluate(p, &outsider).allow, "{context}");
                        assert!(!evaluate(p, &other).allow, "{context}");
                    } else {
                        let member = read().with_party_membership("urn:bob", &iri);
                        assert_ne!(
                            evaluate(p, &member).allow,
                            evaluate(p, &outsider).allow,
                            "{context}: membership decides"
                        );
                    }
                }
            }
        }
    }
    // A party the constraint names beside the group needs no membership.
    let [permission, _] = policies(&atom("isAnyOf", ":bob , o:All"));
    assert!(evaluate(&permission, &read()).allow);
    // Only recipients are parties.
    let [permission, _] = policies(
        "[ o:leftOperand o:purpose ; o:operator o:eq ; o:rightOperand o:Group ]",
    );
    assert!(permission.party_collections.is_empty());
}

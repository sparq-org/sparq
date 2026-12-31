//! The compiled policies and the expected decisions must say the same.
//!
//! A benchmark that hands the engine one policy and judges it by another reports faults
//! that are not there, or misses real ones. These tests read the compiled triples with a
//! small evaluator for each model (WAC, ACP, ODRL), written from the specifications and
//! sharing no code with the compilers or the oracle, and compare every answer with the
//! oracle: for pairs of intents on one resource, and for all that the four generators make.

use std::collections::{BTreeMap, BTreeSet};

use sparq_acbench::project_mgmt::ChurnStep;
use sparq_acbench::{
    compile_acp, compile_odrl, compile_wac, consortium, financial, oracle_acp, oracle_odrl,
    oracle_wac, personal, project_mgmt, AcModel, AccessMode, Audience, CompiledPolicy, Condition,
    ConstraintComplexity, Decision, Effect, GenParams, GroupMemberships, IntentRow, Request, Scope,
    BENCH_EVAL_INSTANT as NOW, BENCH_GRANTED_PURPOSE as PURPOSE,
};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const ODRL: &str = "http://www.w3.org/ns/odrl/2/";
const FOAF_AGENT: &str = "http://xmlns.com/foaf/0.1/Agent";

// ── Reading the compiled triples ─────────────────────────────────────────────────────

/// Subject to predicate to objects. An IRI is stored without its brackets, a literal as
/// its lexical value.
#[derive(Default)]
struct Triples(BTreeMap<String, BTreeMap<String, BTreeSet<String>>>);

impl Triples {
    fn read<'a>(lines: impl IntoIterator<Item = &'a String>) -> Self {
        let mut out = Self::default();
        for line in lines {
            let body = line.strip_suffix(" .").expect("a triple ends with a dot");
            let mut terms = body.splitn(3, ' ');
            let mut iri = || {
                let term = terms.next().expect("three terms");
                term.strip_prefix('<')
                    .and_then(|t| t.strip_suffix('>'))
                    .expect("an IRI")
                    .to_owned()
            };
            let (subject, predicate) = (iri(), iri());
            let object = terms.next().expect("three terms");
            let object = object
                .strip_prefix('<')
                .and_then(|t| t.strip_suffix('>'))
                .map_or_else(
                    || object[1..].split('"').next().expect("a literal").to_owned(),
                    str::to_owned,
                );
            out.0
                .entry(subject)
                .or_default()
                .entry(predicate)
                .or_default()
                .insert(object);
        }
        out
    }

    fn objects(&self, subject: &str, ns: &str, name: &str) -> impl Iterator<Item = &str> {
        self.0
            .get(subject)
            .and_then(|p| p.get(&format!("{ns}{name}")))
            .into_iter()
            .flatten()
            .map(String::as_str)
    }

    fn has(&self, subject: &str, ns: &str, name: &str, object: &str) -> bool {
        self.objects(subject, ns, name).any(|o| o == object)
    }

    fn of_type(&self, class: &str) -> impl Iterator<Item = &str> {
        let class = class.to_owned();
        self.0
            .iter()
            .filter(move |(_, p)| p.get(RDF_TYPE).is_some_and(|t| t.contains(&class)))
            .map(|(s, _)| s.as_str())
    }
}

fn mode_names(mode: &AccessMode) -> Vec<&'static str> {
    [
        (mode.read, "Read"),
        (mode.write, "Write"),
        (mode.control, "Control"),
    ]
    .into_iter()
    .filter_map(|(wanted, name)| wanted.then_some(name))
    .collect()
}

/// The containers above `iri`, the nearest first.
fn containers_above(iri: &str) -> Vec<&str> {
    let root = iri.find("://").expect("an absolute IRI") + 3;
    let trimmed = iri.strip_suffix('/').unwrap_or(iri);
    trimmed[root..]
        .match_indices('/')
        .rev()
        .map(|(at, _)| &iri[..=root + at])
        .collect()
}

// ── WAC ──────────────────────────────────────────────────────────────────────────────

/// Web Access Control: the nearest ACL document decides alone. In it an authorization
/// applies with `acl:accessTo` to the resource itself, or, inherited, with `acl:default`.
fn wac(policy: &Triples, groups: &GroupMemberships, request: &Request) -> bool {
    let document = |auth: &str| auth.split('#').next().expect("a document").to_owned();
    let documents: BTreeSet<String> = policy
        .of_type(&format!("{ACL}Authorization"))
        .map(document)
        .collect();
    let own = [request.resource.as_str()];
    let Some(governed) = own
        .into_iter()
        .chain(containers_above(&request.resource))
        .find(|r| documents.contains(&format!("{r}.acl")))
    else {
        return false;
    };
    let link = if governed == request.resource {
        "accessTo"
    } else {
        "default"
    };
    let applies: Vec<&str> = policy
        .of_type(&format!("{ACL}Authorization"))
        .filter(|auth| document(auth) == format!("{governed}.acl"))
        .filter(|auth| policy.has(auth, ACL, link, governed))
        .filter(|auth| {
            let mut origins = policy.objects(auth, ACL, "origin").peekable();
            origins.peek().is_none() || origins.any(|o| request.client.as_deref() == Some(o))
        })
        .filter(|auth| {
            policy.has(auth, ACL, "agent", &request.agent)
                || policy.has(auth, ACL, "agentClass", FOAF_AGENT)
                || (!request.agent.is_empty()
                    && policy.has(auth, ACL, "agentClass", &format!("{ACL}AuthenticatedAgent")))
                || policy
                    .objects(auth, ACL, "agentGroup")
                    .any(|g| groups.get(g).is_some_and(|m| m.contains(&request.agent)))
        })
        .collect();
    mode_names(&request.mode).into_iter().all(|m| {
        applies
            .iter()
            .any(|auth| policy.has(auth, ACL, "mode", &format!("{ACL}{m}")))
    })
}

// ── ACP ──────────────────────────────────────────────────────────────────────────────

/// Access Control Policy: the access controls of the resource and the member access
/// controls of every container above it apply together, and a deny wins over an allow.
fn acp(policy: &Triples, request: &Request) -> bool {
    let matches = |matcher: &str| {
        let agents: Vec<&str> = policy.objects(matcher, ACP, "agent").collect();
        let clients: Vec<&str> = policy.objects(matcher, ACP, "client").collect();
        let agent = agents.iter().any(|a| {
            *a == request.agent
                || *a == format!("{ACP}PublicAgent")
                || (*a == format!("{ACP}AuthenticatedAgent") && !request.agent.is_empty())
        });
        let client = clients.iter().any(|c| request.client.as_deref() == Some(c));
        (!agents.is_empty() || !clients.is_empty())
            && (agents.is_empty() || agent)
            && (clients.is_empty() || client)
    };
    let own = policy.objects(&format!("{}.acr", request.resource), ACP, "accessControl");
    let mut controls: BTreeSet<String> = own.map(str::to_owned).collect();
    for container in containers_above(&request.resource) {
        let acr = format!("{container}.acr");
        controls.extend(
            policy
                .objects(&acr, ACP, "memberAccessControl")
                .map(str::to_owned),
        );
    }
    let satisfied: Vec<&str> = controls
        .iter()
        .flat_map(|c| policy.objects(c, ACP, "apply"))
        .filter(|p| policy.objects(p, ACP, "anyOf").any(matches))
        .filter(|p| !policy.objects(p, ACP, "noneOf").any(matches))
        .collect();
    let says = |effect: &str, mode: &str| {
        satisfied
            .iter()
            .any(|p| policy.has(p, ACP, effect, &format!("{ACL}{mode}")))
    };
    mode_names(&request.mode)
        .into_iter()
        .all(|m| says("allow", m) && !says("deny", m))
}

// ── ODRL ─────────────────────────────────────────────────────────────────────────────

/// ODRL as the benchmark reads it: a permission counts when its target, assignee, actions
/// and all constraints fit. `containers` are the targets that stand for all below them.
fn odrl(
    policy: &Triples,
    containers: &BTreeSet<&str>,
    groups: &GroupMemberships,
    request: &Request,
) -> bool {
    let set = format!("{ODRL}Set");
    let holds = |constraint: &str| {
        let one = |name| {
            let mut values = policy.objects(constraint, ODRL, name);
            let value = values.next().expect("a constraint has this value");
            assert!(
                name == "rightOperand" || values.next().is_none(),
                "{constraint}: two {name}"
            );
            value.strip_prefix(ODRL).unwrap_or(value)
        };
        let right: Vec<&str> = policy.objects(constraint, ODRL, "rightOperand").collect();
        match (one("leftOperand"), one("operator")) {
            ("dateTime", "gteq") => right.iter().all(|r| NOW >= *r),
            ("dateTime", "lt") => right.iter().all(|r| NOW < *r),
            ("purpose", "eq") => right == [PURPOSE],
            ("count", "lteq") => right
                .iter()
                .all(|r| 1 <= r.parse::<u32>().expect("a count")),
            ("systemDevice", "eq") => right.iter().all(|r| request.client.as_deref() == Some(r)),
            ("recipient", "isNoneOf") => !right.contains(&request.agent.as_str()),
            other => panic!("unknown constraint {other:?}"),
        }
    };
    let permits = |rule: &str| {
        let target = policy.objects(rule, ODRL, "target").any(|t| {
            t == request.resource || (containers.contains(t) && request.resource.starts_with(t))
        });
        let mut assignees = policy.objects(rule, ODRL, "assignee").peekable();
        let assignee = assignees.peek().is_none()
            || assignees.any(|a| {
                a == request.agent
                    || a == format!("{ODRL}All")
                    || (a == format!("{ODRL}AllAuthenticated") && !request.agent.is_empty())
                    || policy
                        .objects(a, ODRL, "source")
                        .any(|g| groups.get(g).is_some_and(|m| m.contains(&request.agent)))
            });
        let actions = mode_names(&request.mode).into_iter().all(|m| {
            policy.has(
                rule,
                ODRL,
                "action",
                &format!("https://sparq.dev/vocab/acl#{m}"),
            )
        });
        target && assignee && actions && policy.objects(rule, ODRL, "constraint").all(holds)
    };
    let mut rules = policy
        .of_type(&set)
        .flat_map(|p| policy.objects(p, ODRL, "permission"));
    rules.any(permits)
}

// ── The comparison ───────────────────────────────────────────────────────────────────

struct Compiled {
    intents: Vec<IntentRow>,
    groups: GroupMemberships,
    wac: Vec<CompiledPolicy>,
    acp: Vec<CompiledPolicy>,
    odrl: Vec<CompiledPolicy>,
}

impl Compiled {
    fn from_intents(intents: &[IntentRow], groups: &GroupMemberships) -> Self {
        Self {
            intents: intents.to_vec(),
            groups: groups.clone(),
            wac: intents.iter().map(compile_wac).collect(),
            acp: intents.iter().map(|row| compile_acp(row, groups)).collect(),
            odrl: intents.iter().map(compile_odrl).collect(),
        }
    }

    fn subtrees(&self) -> BTreeSet<&str> {
        let subtrees = self
            .intents
            .iter()
            .filter(|row| row.scope == Scope::Subtree);
        subtrees.map(|row| row.resource_uri.as_str()).collect()
    }

    /// Applies the writes one after the other, and compares what the policies then say with
    /// the decisions that the generator expects after each.
    fn assert_churn(&self, steps: &[ChurnStep]) {
        let policies = [&self.wac, &self.acp, &self.odrl];
        let mut lines: BTreeSet<String> = policies
            .into_iter()
            .flatten()
            .flat_map(|p| p.nquads.clone())
            .collect();
        assert!(!steps.is_empty());
        for step in steps {
            for line in &step.delta_remove {
                assert!(
                    lines.remove(line),
                    "{}: not there to remove: {line}",
                    step.description
                );
            }
            lines.extend(step.delta_add.iter().cloned());
            let policy = Triples::read(&lines);
            for expected in &step.expected_deltas {
                let request = &expected.request;
                let allowed = match expected.model {
                    AcModel::Wac => wac(&policy, &self.groups, request),
                    AcModel::Acp => acp(&policy, request),
                    AcModel::Odrl => odrl(&policy, &self.subtrees(), &self.groups, request),
                };
                let wanted = expected.decision == Decision::Allow;
                assert_eq!(allowed, wanted, "{}: {expected:?}", step.description);
            }
        }
    }

    /// Every request that differs between the compiled policies and the oracle.
    fn differences(&self, requests: &[Request]) -> Vec<String> {
        let policies = [&self.wac, &self.acp, &self.odrl]
            .map(|policies| Triples::read(policies.iter().flat_map(|p| &p.nquads)));
        let subtrees = self.subtrees();
        let mut out = Vec::new();
        for request in requests {
            let compiled = [
                (AcModel::Wac, wac(&policies[0], &self.groups, request)),
                (AcModel::Acp, acp(&policies[1], request)),
                (
                    AcModel::Odrl,
                    odrl(&policies[2], &subtrees, &self.groups, request),
                ),
            ];
            for (model, allowed) in compiled {
                let expected = oracle(&model, request, &self.intents, &self.groups);
                if allowed != (expected == Decision::Allow) {
                    out.push(format!(
                        "{model:?}: compiled allows: {allowed}, for {request:?}"
                    ));
                }
            }
        }
        out
    }

    /// Everyone and everything that the intents name, an outsider, and nobody.
    fn requests(&self) -> Vec<Request> {
        let mut agents = BTreeSet::from([String::new(), "https://other.example/me".to_owned()]);
        let mut clients = BTreeSet::from([None]);
        let mut resources = BTreeSet::new();
        for row in &self.intents {
            match &row.audience {
                Audience::Agent(a) => drop(agents.insert(a.clone())),
                Audience::Group(g) => {
                    agents.insert(g.clone());
                    agents.extend(self.groups.get(g).into_iter().flatten().cloned());
                }
                Audience::ClientRestricted { agent, client } => {
                    agents.insert(agent.clone());
                    clients.insert(Some(client.clone()));
                    clients.insert(Some("https://other.example/app".to_owned()));
                }
                Audience::AllExcept(excluded) => agents.extend(excluded.iter().cloned()),
                Audience::Owner => drop(agents.insert(format!("{}#owner", row.resource_uri))),
                Audience::Public | Audience::Authenticated => {}
            }
            resources.insert(row.resource_uri.clone());
            if row.scope == Scope::Subtree {
                resources.insert(format!("{}new/document", row.resource_uri));
            }
        }
        let modes = [
            AccessMode::read_only(),
            AccessMode {
                read: false,
                write: true,
                control: false,
            },
            AccessMode {
                read: false,
                write: false,
                control: true,
            },
        ];
        let mut out = Vec::new();
        for (agent, resource) in agents
            .iter()
            .flat_map(|a| resources.iter().map(move |r| (a, r)))
        {
            for (client, mode) in clients
                .iter()
                .flat_map(|c| modes.iter().map(move |m| (c, m)))
            {
                out.push(Request {
                    agent: agent.clone(),
                    client: client.clone(),
                    resource: resource.clone(),
                    mode: mode.clone(),
                });
            }
        }
        out
    }

    fn assert_agreement(&self, what: &str) {
        let requests = self.requests();
        let differences = self.differences(&requests);
        assert!(
            differences.is_empty(),
            "{what}: {} of {} answers differ, such as {:#?}",
            differences.len(),
            requests.len() * 3,
            &differences[..differences.len().min(5)]
        );
    }
}

fn oracle(
    model: &AcModel,
    request: &Request,
    intents: &[IntentRow],
    groups: &GroupMemberships,
) -> Decision {
    match model {
        AcModel::Wac => oracle_wac(request, intents, groups),
        AcModel::Acp => oracle_acp(request, intents, groups),
        AcModel::Odrl => oracle_odrl(request, intents, groups),
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────────────

const CONTAINER: &str = "https://pod.example/c/";

fn row(audience: Audience, scope: Scope, effect: Effect, condition: Condition) -> IntentRow {
    let mode = AccessMode::read_only();
    IntentRow {
        audience,
        scope,
        mode,
        condition,
        effect,
        resource_uri: CONTAINER.to_owned(),
    }
}

/// One row for each audience, scope, effect and kind of condition.
fn every_kind_of_row() -> Vec<IntentRow> {
    let agent = |name: &str| format!("https://people.example/{name}");
    let audiences = [
        Audience::Owner,
        Audience::Agent(agent("ann")),
        Audience::Group(agent("team")),
        Audience::Group(agent("guests")),
        Audience::Public,
        Audience::Authenticated,
        Audience::ClientRestricted {
            agent: agent("ann"),
            client: agent("app"),
        },
        Audience::AllExcept(vec![agent("ann"), agent("bob")]),
        Audience::AllExcept(vec![]),
    ];
    let window = |start: &str, end: &str| Condition::Temporal {
        start: format!("{start}-01-01T00:00:00Z"),
        end: format!("{end}-01-01T00:00:00Z"),
    };
    let both = |a: Condition, b: Condition| Condition::And(Box::new(a), Box::new(b));
    let granted = || Condition::Purpose(PURPOSE.to_owned());
    let conditions = [
        window("2025", "2028"),
        window("2020", "2022"),
        granted(),
        Condition::Purpose(agent("other-purpose")),
        Condition::Count(3),
        Condition::Count(0),
        both(window("2025", "2028"), granted()),
        both(window("2025", "2028"), window("2020", "2022")),
        both(granted(), Condition::Purpose(agent("other-purpose"))),
    ];
    let mut rows = Vec::new();
    for audience in &audiences {
        for scope in [Scope::Resource, Scope::Subtree] {
            for effect in [Effect::Allow, Effect::Deny] {
                rows.push(row(
                    audience.clone(),
                    scope.clone(),
                    effect,
                    Condition::None,
                ));
            }
        }
    }
    let ann = Audience::Agent(agent("ann"));
    rows.extend(conditions.map(|c| row(ann.clone(), Scope::Subtree, Effect::Allow, c)));
    rows
}

fn team_and_guests() -> GroupMemberships {
    let agent = |name: &str| format!("https://people.example/{name}");
    BTreeMap::from([
        (agent("team"), BTreeSet::from([agent("bob"), agent("cleo")])),
        (agent("guests"), BTreeSet::from([agent("dan")])),
    ])
}

#[test]
fn one_intent_says_the_same_in_policy_and_oracle() {
    for row in every_kind_of_row() {
        let compiled = Compiled::from_intents(std::slice::from_ref(&row), &team_and_guests());
        compiled.assert_agreement(&format!("{row:?}"));
    }
}

/// Two intents on one resource stay two: neither gets the modes, the agents or the
/// conditions of the other.
#[test]
fn two_intents_on_one_resource_stay_apart() {
    let rows = every_kind_of_row();
    for first in &rows {
        for second in &rows {
            let mut second = second.clone();
            second.mode = AccessMode {
                read: false,
                write: true,
                control: true,
            };
            // ODRL has no other way to say that a target stands for what is below it.
            if first.scope != second.scope {
                continue;
            }
            let intents = [first.clone(), second];
            let compiled = Compiled::from_intents(&intents, &team_and_guests());
            compiled.assert_agreement(&format!("{intents:?}"));
        }
    }
}

/// All that the generators make. Only `financial` uses the kinds of constraint.
#[test]
fn generated_policies_say_what_the_oracle_expects() {
    let mut params = GenParams::smoke();
    params.policies_per_resource = 3;
    for (name, compiled) in generated(&params) {
        compiled.assert_agreement(name);
    }
    for complexity in [
        ConstraintComplexity::Temporal,
        ConstraintComplexity::PurposeOrCount,
        ConstraintComplexity::Compound,
    ] {
        params.constraint_complexity = complexity.clone();
        let [_, _, (name, compiled), _] = generated(&params);
        compiled.assert_agreement(&format!("{name} with {complexity:?}"));
    }
}

/// A write changes the policies in just the way that the generator expects.
#[test]
fn policies_after_a_write_say_what_the_generator_expects() {
    let params = GenParams::smoke();
    let [_, (_, u2), _, (_, u4)] = generated(&params);
    u2.assert_churn(&project_mgmt::generate(&params).churn_steps);
    u4.assert_churn(&consortium::generate(&params).embargo_flips);
}

fn generated(params: &GenParams) -> [(&'static str, Compiled); 4] {
    let u1 = personal::generate(params);
    let u2 = project_mgmt::generate(params);
    let u3 = financial::generate(params);
    let u4 = consortium::generate(params);
    [
        (
            "personal",
            Compiled {
                intents: u1.intents,
                groups: u1.group_memberships,
                wac: u1.wac_policy,
                acp: u1.acp_policy,
                odrl: u1.odrl_policy,
            },
        ),
        (
            "project_mgmt",
            Compiled {
                intents: u2.intents,
                groups: u2.group_memberships,
                wac: u2.wac_policy,
                acp: u2.acp_policy,
                odrl: u2.odrl_policy,
            },
        ),
        (
            "financial",
            Compiled {
                intents: u3.intents,
                groups: u3.group_memberships,
                wac: u3.wac_policy,
                acp: u3.acp_policy,
                odrl: u3.odrl_policy,
            },
        ),
        (
            "consortium",
            Compiled {
                intents: u4.intents,
                groups: u4.group_memberships,
                wac: u4.wac_policy,
                acp: u4.acp_policy,
                odrl: u4.odrl_policy,
            },
        ),
    ]
}

/// Rows of one resource that differ only in their condition are different rules.
#[test]
fn each_condition_has_a_rule_of_its_own() {
    let time = |end: &str| Condition::Temporal {
        start: "2020-01-01T00:00:00Z".into(),
        end: end.into(),
    };
    let purpose = |name: &str| Condition::Purpose(format!("urn:{name}"));
    let and = |a, b| Condition::And(Box::new(a), Box::new(b));
    let conditions = [
        Condition::None,
        time("2021-01-01T00:00:00Z"),
        time("2022-01-01T00:00:00Z"),
        purpose("a"),
        purpose("b"),
        Condition::Count(1),
        Condition::Count(2),
        and(purpose("a"), Condition::Count(1)),
        and(purpose("a"), Condition::Count(2)),
        and(purpose("b"), Condition::Count(1)),
    ];
    // Also many that look alike.
    let conditions: Vec<Condition> = conditions
        .into_iter()
        .chain((3..1000).map(Condition::Count))
        .collect();
    let mut subjects = BTreeSet::new();
    for condition in &conditions {
        let row = IntentRow {
            audience: Audience::Public,
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: condition.clone(),
            effect: Effect::Allow,
            resource_uri: "https://pod.example/r".into(),
        };
        let nquads = compile_odrl(&row).nquads;
        let policy = nquads
            .iter()
            .find(|line| line.contains("22-rdf-syntax-ns#type"))
            .unwrap();
        subjects.insert(policy.split(' ').next().unwrap().to_owned());
    }
    assert_eq!(subjects.len(), conditions.len());
}

//! What `sparq-fedclient` guarantees over private pods: properties A to D in section 3 of
//! `research/search-across-solid-pods.md`.

use sparq_fedclient::{
    parse_srj, solutions_equal, Answer, BindJoin, Capability, Federation, Member, Outcome,
    PatternProbeConfig, QueryError, Relation, SignedHttp, Transport,
};
use sparq_pod_testbed::{person, Fault, Testbed, World};
use std::sync::Arc;
use std::time::Duration;

const STRANGER: &str = "https://people.example/stranger#me";

fn members(pods: &Testbed, http: &SignedHttp, bind_join: BindJoin) -> Vec<Member> {
    let endpoints = pods.endpoints().into_iter();
    endpoints
        .map(|url| Member {
            source: Arc::new(http.endpoint(url.as_str())),
            url,
            capability: Capability {
                bind_join,
                ..Capability::endpoint()
            },
            descriptor: None,
        })
        .collect()
}

fn solutions(answer: Answer) -> Relation {
    match answer {
        Answer::Solutions(solutions) => solutions,
        answer => panic!("no solutions: {answer:?}"),
    }
}

fn ask(
    pods: &Testbed,
    http: &SignedHttp,
    bind_join: BindJoin,
    query: &str,
) -> Result<Relation, QueryError> {
    let members = members(pods, http, bind_join);
    let federation = Federation::new(&members).probing(http, PatternProbeConfig::default());
    federation.query(query).map(solutions)
}

fn assert_same(context: &str, got: &Relation, want: &Relation) {
    assert!(
        solutions_equal(&got.vars, &got.rows, &want.vars, &want.rows),
        "{context}: {:?} instead of {:?}",
        got.rows,
        want.rows
    );
}

/// Property B: exact where a query decides. `empty` names the questions without an answer for
/// `reader`, so that the others can't pass without one.
fn assert_exact(reader: &str, empty: &[&str]) {
    let pods = Testbed::start(World::generate(1, 100));
    let view = pods.world().view(reader);
    let http = pods.client(reader);
    for question in pods.world().questions() {
        let want = sparq_engine::query_json(&view, &question.sparql).unwrap();
        let want = parse_srj(&want).unwrap();
        assert_eq!(want.rows.is_empty(), empty.contains(&question.name));
        let got = ask(&pods, &http, BindJoin::Values, &question.sparql).unwrap();
        assert_same(question.name, &got, &want);
    }
}

#[test]
fn a_contact_of_everybody_gets_exact_answers() {
    assert_exact(&person(0), &["not allowed"]);
}

#[test]
fn a_person_with_few_contacts_gets_exact_answers() {
    // The host of the event is no contact. The salary is that of the reader.
    assert_exact(&person(1), &["two pods", "who has not", "optional part"]);
}

#[test]
fn a_stranger_gets_exact_answers() {
    let empty: Vec<_> = World::generate(1, 100)
        .questions()
        .iter()
        .map(|q| q.name)
        .collect();
    assert_exact(STRANGER, &empty[1..]);
    assert_eq!(empty[0], "one pod", "a profile is public");
}

/// Property A: nothing beyond the view.
#[test]
fn unreadable_documents_change_no_byte_of_an_answer() {
    let mut pods = Testbed::start(World::generate(2, 12));
    let mut queries = vec![
        "SELECT * { ?s ?p ?o }".to_owned(),
        "SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o } }".to_owned(),
        "SELECT ?g { GRAPH ?g {} }".to_owned(),
    ];
    queries.extend(pods.world().questions().into_iter().map(|q| q.sparql));
    let answers = |pods: &Testbed| {
        let mut answers = Vec::new();
        for reader in [person(0), STRANGER.to_owned()] {
            let http = pods.client(&reader);
            for endpoint in pods.endpoints() {
                for query in &queries {
                    answers.push(http.fetch(&endpoint, query));
                }
            }
        }
        answers
    };
    let before = answers(&pods);
    assert!(before
        .iter()
        .any(|answer| answer.as_ref().unwrap().contains("foaf")));

    // A copy of all that anybody wrote, and new values for each predicate.
    let all: String = (pods.world().pods.iter())
        .flat_map(|pod| &pod.documents)
        .map(|document| document.triples.as_str())
        .collect();
    let new = all.replace(".example/", ".example/new-");
    // Pod 0 is the reader's own.
    for pod in 1..12 {
        pods.add_unreadable(pod, "hidden", &(all.clone() + &new));
    }
    for (i, (after, before)) in answers(&pods).iter().zip(&before).enumerate() {
        assert!(after == before, "answer {i} is another one");
    }
    let owner = pods.client(&person(3));
    let seen = owner.fetch(&pods.endpoint(3), &queries[0]).unwrap();
    assert!(seen.contains("/new-"), "the documents are there");
}

/// Property C: a pod that doesn't answer makes an error that names it, never a shorter answer.
#[test]
fn a_pod_that_fails_is_an_error() {
    let pods = Testbed::start(World::generate(3, 12));
    let http = pods.client(&person(0)).with_timeout(Duration::from_secs(1));
    let count = &pods.world().questions()[2];
    assert_eq!(count.name, "count over all pods");
    let ask = || ask(&pods, &http, BindJoin::Values, &count.sparql);
    ask().unwrap();
    for (pod, fault) in [
        Fault::Status(401),
        Fault::Status(403),
        Fault::Status(503),
        Fault::CutOff,
        Fault::Late(Duration::from_secs(3)),
    ]
    .into_iter()
    .enumerate()
    {
        pods.set_fault(pod, Some(fault));
        let error = ask().map(|answer| answer.rows).unwrap_err().to_string();
        assert!(error.contains(&pods.endpoint(pod)), "{fault:?}: {error}");
        pods.set_fault(pod, None);
    }
    ask().unwrap();
}

/// Property C with [`Federation::query_partial`]: the report names every pod that failed, and
/// the answer has nothing that the full one lacks.
#[test]
fn every_pod_that_fails_is_in_the_report() {
    let pods = Testbed::start(World::generate(3, 30));
    let http = pods.client(&person(0));
    let view = pods.world().view(&person(0));
    let members = members(&pods, &http, BindJoin::Values);
    let config = PatternProbeConfig {
        max_probes: 1000,
        ..PatternProbeConfig::default()
    };
    let federation = Federation::new(&members).probing(&http, config);
    let faults = [
        Fault::Status(401),
        Fault::Status(403),
        Fault::Status(503),
        Fault::CutOff,
    ];
    for (i, fault) in faults.into_iter().enumerate() {
        pods.set_fault(20 + i, Some(fault));
    }
    let (mut refused, mut shorter) = (Vec::new(), Vec::new());
    for question in pods.world().questions() {
        let context = question.name;
        let got = federation.query_partial(&question.sparql, None).unwrap();
        for (pod, outcome) in got.outcomes.iter().enumerate() {
            let failed = matches!(outcome, Outcome::Failed(_));
            assert_eq!(failed, (20..24).contains(&pod), "{context}, pod {pod}");
        }
        let Some(answer) = got.answer else {
            refused.push(context);
            continue;
        };
        let want = sparq_engine::query_json(&view, &question.sparql).unwrap();
        let (got, want) = (solutions(answer), parse_srj(&want).unwrap());
        assert_eq!(got.vars, want.vars, "{context}");
        for row in &got.rows {
            // An optional part can be at a pod that failed.
            let has = |full: &Vec<_>| row.iter().zip(full).all(|(a, b)| a.is_none() || a == b);
            assert!(want.rows.iter().any(has), "{context}: {row:?}");
        }
        if got.rows.len() < want.rows.len() {
            assert!(!got.rows.is_empty(), "{context}");
            shorter.push(context);
        }
    }
    assert_eq!(refused, ["count over all pods", "who has not"]);
    assert_eq!(shorter, ["pods that disagree", "words"]);

    // A pod that hangs leaves time for the others.
    pods.set_fault(19, Some(Fault::Late(Duration::from_secs(60))));
    let profile = &pods.world().questions()[0];
    let time = Duration::from_secs(10);
    let got = federation
        .query_partial(&profile.sparql, Some(time))
        .unwrap();
    let late = |outcome: &Outcome| *outcome == Outcome::Late;
    assert_eq!(got.outcomes.iter().position(late), Some(19));
    assert_eq!(got.outcomes.iter().rposition(late), Some(19));
}

/// Property D: a bind join sends values of one pod to the others. Without bind joins a pod
/// learns the question and nothing else.
#[test]
fn values_of_a_pod_reach_the_others_only_by_bind_joins() {
    let pods = Testbed::start(World::generate(1, 12));
    let http = pods.client(&person(0));
    let mut disclosed = 0;
    for question in pods.world().questions() {
        let context = question.name;
        pods.take_exchanges();
        let bound = ask(&pods, &http, BindJoin::Values, &question.sparql).unwrap();
        disclosed += pods
            .disclosed(&question.sparql, &pods.take_exchanges())
            .len();
        let local = ask(&pods, &http, BindJoin::None, &question.sparql).unwrap();
        let exchanges = pods.take_exchanges();
        assert!(exchanges.iter().all(|pod| !pod.is_empty()), "{context}");
        let terms = pods.disclosed(&question.sparql, &exchanges);
        assert!(terms.is_empty(), "{context}: {terms:?}");
        assert_same(context, &local, &bound);
    }
    assert!(disclosed > 0);
}

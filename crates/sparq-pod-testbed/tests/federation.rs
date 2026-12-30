//! What `sparq-fedclient` guarantees over private pods: properties A to D in section 3 of
//! `research/search-across-solid-pods.md`.

#[path = "../../sparq-fedclient/examples/federate/answer.rs"]
mod answer;

use answer::{answer, Member};
use sparq_fedclient::{
    parse_srj, solutions_equal, BindJoin, Capability, FederatedSource, Relation, SignedHttp,
    Transport,
};
use sparq_pod_testbed::{person, Fault, Testbed, World};
use std::sync::Arc;
use std::time::Duration;

const STRANGER: &str = "https://people.example/stranger#me";

fn ask(
    pods: &Testbed,
    http: &SignedHttp,
    bind_join: BindJoin,
    query: &str,
) -> Result<Relation, String> {
    let endpoints = pods.endpoints().into_iter();
    let members: Vec<_> = endpoints
        .map(|url| Member {
            source: Arc::new(http.endpoint(url.as_str())) as Arc<dyn FederatedSource + Send + Sync>,
            url,
            capability: Capability {
                bind_join,
                ..Capability::endpoint()
            },
            descriptor: None,
        })
        .collect();
    let answer = answer(query, &members, http)?;
    parse_srj(&answer).map_err(|e| e.to_string())
}

fn assert_same(context: &str, got: &Relation, want: &Relation) {
    assert!(
        solutions_equal(&got.vars, &got.rows, &want.vars, &want.rows),
        "{context}: {:?} instead of {:?}",
        got.rows,
        want.rows
    );
}

/// Property B: exact where a query decides.
#[test]
fn the_answers_are_those_of_the_merged_readable_documents() {
    let pods = Testbed::start(World::generate(1, 100));
    for reader in [person(0), person(1), STRANGER.to_owned()] {
        let view = pods.world().view(&reader);
        let http = pods.client(&reader);
        for question in pods.world().questions() {
            let want = sparq_engine::query_json(&view, &question.sparql).unwrap();
            let want = parse_srj(&want).unwrap();
            let got = ask(&pods, &http, BindJoin::Values, &question.sparql).unwrap();
            assert_same(&format!("{} for {reader}", question.name), &got, &want);
            // Person 0 is a contact of everybody. The salary is that of person 1.
            let salary = question.name == "not allowed";
            if reader == person(0) || reader == person(1) && salary {
                assert_eq!(want.rows.is_empty(), reader == person(0) && salary);
            }
        }
    }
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
    assert!(before.iter().any(|answer| answer.as_ref().unwrap().contains("foaf")));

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
    assert_eq!(answers(&pods), before);
    let owner = pods.client(&person(3));
    let seen = owner.fetch(&pods.endpoint(3), &queries[0]).unwrap();
    assert!(seen.contains("/new-"), "the documents are there");
}

/// Property C, as far as there is no coverage report: a pod that doesn't answer makes an
/// error that names it, never a shorter answer.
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
        let error = ask().map(|answer| answer.rows).unwrap_err();
        assert!(error.contains(&pods.endpoint(pod)), "{fault:?}: {error}");
        pods.set_fault(pod, None);
    }
    ask().unwrap();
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

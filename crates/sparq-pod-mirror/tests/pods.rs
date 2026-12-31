//! What the mirror guarantees over private pods: properties A to E in section 3 of
//! `research/search-across-solid-pods.md`.

use oxrdf::NamedNode;
use sparq_fedclient::{parse_srj, solutions_equal, Relation};
use sparq_pod_mirror::Mirror;
use sparq_pod_testbed::{name, person, Exchange, Fault, Readers, Testbed, World};
use std::collections::BTreeSet;
use std::time::Duration;

const STRANGER: &str = "https://people.example/stranger#me";

fn load(pods: &Testbed, reader: &str) -> Mirror {
    let mut mirror = Mirror::new(&pods.client(reader));
    load_again(&mut mirror, pods);
    mirror
}

fn load_again(mirror: &mut Mirror, pods: &Testbed) {
    let addresses: Vec<_> = (0..pods.world().pods.len())
        .map(|pod| (pods.storage(pod), pods.endpoint(pod)))
        .collect();
    let addresses: Vec<_> = addresses.iter().map(|(s, e)| (&s[..], &e[..])).collect();
    mirror.load(&addresses);
}

/// The correct answer.
fn reference(pods: &Testbed, reader: &str, query: &str) -> Relation {
    let view = pods.world().view(reader);
    parse_srj(&sparq_engine::query_json(&view, query).unwrap()).unwrap()
}

/// Asks the mirror, compares with the reference, and returns the names of the documents that
/// each solution comes from.
fn ask(mirror: &mut Mirror, pods: &Testbed, reader: &str, query: &str) -> Vec<BTreeSet<String>> {
    let answer = mirror.query(query).unwrap();
    assert_eq!(answer.missing, []);
    let found = answer.found.unwrap();
    let want = reference(pods, reader, query);
    let rows: Vec<_> = found.rows.iter().map(|row| row.values.clone()).collect();
    assert!(
        solutions_equal(&found.vars, &rows, &want.vars, &want.rows),
        "{query}: {rows:?} instead of {:?}",
        want.rows
    );
    let readable = |source: &NamedNode| {
        let storage = mirror.storage_of(source).expect("a source in the mirror");
        let pod = (0..pods.world().pods.len())
            .find(|&pod| pods.storage(pod) == storage)
            .unwrap();
        let name = &source.as_str()[storage.len()..];
        let documents = &pods.world().pods[pod].documents;
        let document = documents.iter().find(|d| d.name == name).unwrap();
        assert!(pods.world().may_read(reader, pod, document), "{source}");
        format!("{pod}/{name}")
    };
    let sources = |row: &sparq_fedclient::CitedRow| row.sources.iter().map(readable).collect();
    found.rows.iter().map(sources).collect()
}

/// Property B: the answers are those of the reference.
#[test]
fn answers_are_exact_for_each_reader() {
    let pods = Testbed::start(World::generate(1, 100));
    for reader in [person(0), person(1), STRANGER.to_owned()] {
        let mut mirror = load(&pods, &reader);
        assert_eq!(mirror.graph().len(), pods.world().view(&reader).len());
        pods.take_exchanges();
        for question in pods.world().questions() {
            let sources = ask(&mut mirror, &pods, &reader, &question.sparql);
            assert!(sources.iter().all(|sources| !sources.is_empty()));
            let exchanges = pods.take_exchanges();
            assert!(
                exchanges.iter().all(|e| e.len() <= 1),
                "one request per pod"
            );
            assert_disclosed_nothing(&pods, &exchanges);
        }
    }
}

/// Property D: a pod gets the names of its own resources and nothing else.
fn assert_disclosed_nothing(pods: &Testbed, exchanges: &[Vec<Exchange>]) {
    for (pod, exchanges) in exchanges.iter().enumerate() {
        let own = format!("<{}", pods.storage(pod));
        for exchange in exchanges {
            let names = exchange.request.matches('<').count();
            assert_eq!(names, exchange.request.matches(&own).count());
            assert!(!exchange.request.contains('"'), "{}", exchange.request);
        }
    }
}

/// Property A: nothing beyond the view.
#[test]
fn unreadable_documents_change_nothing() {
    let mut pods = Testbed::start(World::generate(2, 12));
    let mut mirror = load(&pods, &person(1));
    let (revision, size) = (mirror.revision(), mirror.graph().len());
    let all: String = (pods.world().pods.iter())
        .flat_map(|pod| &pod.documents)
        .map(|document| document.triples.as_str())
        .collect();
    for pod in (0..12).filter(|&pod| pod != 1) {
        pods.add_unreadable(pod, "hidden", &all);
    }
    load_again(&mut mirror, &pods);
    assert_eq!((mirror.revision(), mirror.graph().len()), (revision, size));
}

/// Property E: a cited resource could be read when the answer was given.
#[test]
fn an_answer_forgets_what_the_reader_may_not_read_any_more() {
    let mut pods = Testbed::start(World::generate(1, 12));
    let reader = person(0);
    let mut mirror = load(&pods, &reader);
    let notes = "SELECT ?n ?t { ?n <https://schema.org/text> ?t }";
    let before = ask(&mut mirror, &pods, &reader, notes);
    assert!(before.contains(&["3/note-0".to_owned()].into()));

    // The right ends for one, another is deleted, and a third one changes.
    pods.set_readers(3, "note-0", Readers::Nobody);
    pods.delete(4, "note-0");
    let text = "<urn:n> <https://schema.org/text> \"new\" .\n<urn:n> <urn:in> _:m .\n";
    pods.write(5, "note-0", text);
    pods.take_exchanges();
    let after = ask(&mut mirror, &pods, &reader, notes);
    assert_eq!(after.len(), before.len() - 2);
    for gone in ["3/note-0", "4/note-0"] {
        assert!(!after.contains(&[gone.to_owned()].into()));
        let (pod, document) = gone.split_once('/').unwrap();
        let resource = pods.storage(pod.parse().unwrap()) + document;
        let resource = NamedNode::new(resource).unwrap();
        assert_eq!(mirror.storage_of(&resource), None);
        assert!(mirror.graph().named_graph(&resource.into()).is_none());
    }
    // Only the pods behind the answer were asked, once each.
    let asked: Vec<_> = pods.take_exchanges().iter().map(Vec::len).collect();
    let cited = |pod: usize| {
        let pod = format!("{pod}/");
        before
            .iter()
            .flatten()
            .any(|source| source.starts_with(&pod))
    };
    assert_eq!(
        asked,
        (0..12).map(|pod| cited(pod).into()).collect::<Vec<usize>>()
    );

    // A right that comes back is there after the next load.
    pods.set_readers(3, "note-0", Readers::Contacts);
    assert_eq!(
        mirror.query(notes).unwrap().found.unwrap().rows.len(),
        after.len()
    );
    load_again(&mut mirror, &pods);
    assert_eq!(
        ask(&mut mirror, &pods, &reader, notes).len(),
        after.len() + 1
    );
}

/// Property C: each pod that fails is in the report, and no answer hides it.
#[test]
fn a_pod_that_fails_is_missing() {
    let pods = Testbed::start(World::generate(1, 12));
    let reader = person(0);
    let of_pod_3 = format!(
        "SELECT ?n {{ <{}> <http://xmlns.com/foaf/0.1/name> ?n }}",
        person(3)
    );
    let count = "SELECT (COUNT(*) AS ?n) { ?note <https://schema.org/text> ?t }";
    for fault in [
        Fault::Status(503),
        Fault::Status(401),
        Fault::CutOff,
        Fault::Late(Duration::from_secs(60)),
    ] {
        let http = pods.client(&reader).with_timeout(Duration::from_secs(3));
        let mut mirror = Mirror::new(&http);
        load_again(&mut mirror, &pods);
        let whole = mirror.graph().len();
        assert_eq!(ask(&mut mirror, &pods, &reader, count).len(), 1);

        pods.set_fault(3, Some(fault));
        // Others also know the name.
        let answer = mirror.query(&of_pod_3).unwrap();
        let [(pod, why)] = &answer.missing[..] else {
            panic!("{fault:?}: {:?}", answer.missing);
        };
        assert_eq!(*pod, pods.storage(3));
        assert!(!why.is_empty());
        let found = answer.found.expect("more data only adds");
        assert_eq!(
            found.rows[0].values[0].as_ref().unwrap().to_string(),
            format!("\"{}\"", name(3))
        );
        assert!(found.rows[0]
            .sources
            .iter()
            .all(|s| !s.as_str().starts_with(pod)));
        assert!(mirror.graph().len() < whole);
        assert!(mirror.query(count).unwrap().found.is_none(), "{fault:?}");
        // An empty list says that nothing was found, but "no" says that there is nothing.
        let mut found = |query| mirror.query(query).unwrap().found.map(|f| f.rows.len());
        assert_eq!(found("SELECT ?s { ?s <urn:none> ?o }"), Some(0));
        assert_eq!(found("ASK { ?s <urn:none> ?o }"), None);
        assert_eq!(found("ASK { ?s ?p ?o }"), Some(1));

        load_again(&mut mirror, &pods);
        assert_eq!(mirror.missing().len(), 1);
        pods.set_fault(3, None);
        load_again(&mut mirror, &pods);
        assert_eq!((mirror.missing().len(), mirror.graph().len()), (0, whole));
        ask(&mut mirror, &pods, &reader, count);
    }
}

//! What the mirror guarantees over private pods: properties A to E in section 3 of
//! `research/search-across-solid-pods.md`.

use oxrdf::NamedNode;
use sparq_fedclient::{parse_srj, solutions_equal, Relation};
use sparq_pod_mirror::{Mirror, Passage};
use sparq_pod_testbed::{name, person, Exchange, Fault, Readers, Testbed, World};
use sparq_text::{Collection, Ranked};
use sparq_vectors::{Embedder, HashEmbedder};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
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

/// Searches in the mirror, and compares with one index over all texts that the reader may read.
fn search(mirror: &mut Mirror, pods: &Testbed, reader: &str, words: &str) -> Vec<Passage> {
    let mut texts: BTreeMap<Passage, Vec<&str>> = BTreeMap::new();
    for (i, pod) in pods.world().pods.iter().enumerate() {
        let readable = |document: &&_| pods.world().may_read(reader, i, document);
        for document in pod.documents.iter().filter(readable) {
            for line in document.triples.lines() {
                let Some((start, text)) = line.trim_end_matches("\" .").split_once('"') else {
                    continue;
                };
                if !text.contains('"') {
                    let subject = &start[1..start.find('>').unwrap()];
                    let resource = pods.storage(i) + &document.name;
                    let passage = Passage {
                        resource: NamedNode::new(resource).unwrap(),
                        subject: NamedNode::new(subject).unwrap(),
                    };
                    texts.entry(passage).or_default().push(text);
                }
            }
        }
    }
    let mut all = Collection::new();
    for (passage, texts) in texts {
        all.insert(passage, texts);
    }
    let counts = all.count(words);
    let want = |hits: Vec<Ranked<Passage>>| -> Vec<_> {
        hits.into_iter().map(|hit| (hit.key, hit.score)).collect()
    };
    let found = mirror.search(words, 10);
    assert_eq!(
        found.hits,
        want(all.search(&counts, 10).unwrap()),
        "{words}"
    );
    assert_eq!(found.missing, []);
    let any = mirror.search_any(words, 10);
    assert_eq!(
        any.hits,
        want(all.search_any(&counts, 10).unwrap()),
        "{words}"
    );
    found.hits.into_iter().map(|(passage, _)| passage).collect()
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

/// Properties B and D for a search by words: hits and scores are those of one index over the view.
#[test]
fn search_is_exact_for_each_reader() {
    let pods = Testbed::start(World::generate(1, 100));
    for (reader, own_secret) in [(person(0), 1), (person(1), 1), (STRANGER.to_owned(), 0)] {
        let mut mirror = load(&pods, &reader);
        pods.take_exchanges();
        for words in [
            "sourdough",
            "endgame pawns",
            "the rope*",
            &name(7),
            "nowhere",
        ] {
            search(&mut mirror, &pods, &reader, words);
            let exchanges = pods.take_exchanges();
            // One for each of the two searches.
            assert!(exchanges.iter().all(|e| e.len() <= 2), "{words}");
            assert_disclosed_nothing(&pods, &exchanges);
        }
        let secrets = search(&mut mirror, &pods, &reader, "secret salary");
        assert_eq!(secrets.len(), own_secret);
        pods.take_exchanges();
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
    let words = "sourdough rope chess";
    let hits = mirror.search_any(words, 50).hits;
    assert!(hits.len() > 1);
    let all: String = (pods.world().pods.iter())
        .flat_map(|pod| &pod.documents)
        .map(|document| document.triples.as_str())
        .collect();
    for pod in (0..12).filter(|&pod| pod != 1) {
        pods.add_unreadable(pod, "hidden", &all);
    }
    load_again(&mut mirror, &pods);
    assert_eq!((mirror.revision(), mirror.graph().len()), (revision, size));
    let mut mirror = load(&pods, &person(1));
    assert_eq!(mirror.search_any(words, 50).hits, hits);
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

/// Property E for a search by words. The scores of the others are then as if it had never been
/// there.
#[test]
fn a_search_forgets_what_the_reader_may_not_read_any_more() {
    let mut pods = Testbed::start(World::generate(1, 30));
    let reader = person(0);
    let mut mirror = load(&pods, &reader);
    let words = "the";
    let before = search(&mut mirror, &pods, &reader, words);
    let place = |passage: &Passage| {
        let (storage, name) = passage.resource.as_str().rsplit_once('/').unwrap();
        let pod = (0..30).find(|&pod| pods.storage(pod).trim_end_matches('/') == storage);
        (pod.unwrap(), name.to_owned())
    };
    let [closed, deleted, changed] = [0, 1, 2].map(|hit| place(&before[hit]));
    pods.set_readers(closed.0, &closed.1, Readers::Nobody);
    pods.delete(deleted.0, &deleted.1);
    let text = "<urn:n> <https://schema.org/text> \"The the the\" .\n";
    pods.write(changed.0, &changed.1, text);
    let after = search(&mut mirror, &pods, &reader, words);
    assert_eq!(after[0].subject.as_str(), "urn:n");
    for gone in &before[..2] {
        assert!(!after.contains(gone));
        assert_eq!(mirror.storage_of(&gone.resource), None);
    }
}

/// Notes the texts that it embeds.
struct Noted(Arc<Mutex<Vec<String>>>);

impl Embedder for Noted {
    fn dim(&self) -> usize {
        256
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let mut noted = self.0.lock().unwrap();
        noted.extend(texts.iter().map(|text| (*text).to_owned()));
        HashEmbedder::new(256).embed(texts)
    }
}

/// Properties A, D and E for a search by meaning.
#[test]
fn vectors_follow_the_view() {
    let mut pods = Testbed::start(World::generate(1, 30));
    let texts = Arc::new(Mutex::new(Vec::new()));
    let taken = || std::mem::take(&mut *texts.lock().unwrap());
    let mut mirror = load(&pods, &person(1)).with_embedder(Noted(texts.clone()));
    pods.take_exchanges();
    let question = "The coast road has a new cycle path.";
    let before = mirror.nearest(question, 3).unwrap();
    assert_disclosed_nothing(&pods, &pods.take_exchanges());
    assert_eq!(before.missing, []);
    let (first, score) = &before.hits[0];
    assert!((score - 1.0).abs() < 1e-5, "{score}");
    // Each text once, however many pods have it, and none that the reader may not read.
    let embedded = taken();
    let (asked, embedded) = embedded.split_first().unwrap();
    assert_eq!(asked, question);
    let different: BTreeSet<_> = embedded.iter().collect();
    assert_eq!(different.len(), embedded.len());
    assert!(embedded.contains(&"Secret 1: sourdough, chess and the salary.".to_owned()));
    let secrets = embedded.iter().filter(|text| text.contains("Secret"));
    assert_eq!(secrets.count(), 1);

    // The best passage disappears. Only the question and a changed text are embedded again.
    let (storage, name) = first.resource.as_str().rsplit_once('/').unwrap();
    let pod = (0..30).find(|&pod| pods.storage(pod).trim_end_matches('/') == storage);
    pods.set_readers(pod.unwrap(), name, Readers::Nobody);
    let text = "<urn:n> <https://schema.org/text> \"a new text\" .\n";
    pods.write(1, "note-0", text);
    load_again(&mut mirror, &pods);
    let after = mirror.nearest(question, 3).unwrap();
    assert!(after.hits.iter().all(|(passage, _)| passage != first));
    let mut embedded = taken();
    embedded.sort();
    assert_eq!(embedded, [question, "a new text"]);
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

//! The generated people, their documents, and who may read what.

use sparq_core::Graph;
use std::collections::BTreeSet;
use std::fmt::Write;

const FIRST: [&str; 20] = [
    "Ana", "Ben", "Chloe", "Dario", "Emma", "Farid", "Greta", "Hugo", "Irma", "Jonas", "Kira",
    "Liam", "Mina", "Noor", "Oscar", "Petra", "Quinn", "Rosa", "Sven", "Tara",
];
const LAST: [&str; 5] = ["Costa", "Meyer", "Novak", "Okoro", "Rossi"];
const CITIES: [&str; 6] = ["Lisbon", "Porto", "Ghent", "Leeds", "Turin", "Graz"];
/// A topic, with sentences for notes.
const TOPICS: [(&str, [&str; 2]); 6] = [
    (
        "baking",
        [
            "The sourdough starter needs flour every second day.",
            "Bake the rye loaf for fifty minutes.",
        ],
    ),
    (
        "chess",
        [
            "We lost the endgame with one rook against two pawns.",
            "The club meets on Tuesday and brings its own boards.",
        ],
    ),
    (
        "climbing",
        [
            "The north wall is closed until the bolts are replaced.",
            "New rope, sixty metres, still unused.",
        ],
    ),
    (
        "gardening",
        [
            "Plant the tomatoes after the last frost.",
            "The compost is ready for the raised beds.",
        ],
    ),
    (
        "choir",
        [
            "Two tenors are missing for the spring concert.",
            "Rehearsal moved to the small hall.",
        ],
    ),
    (
        "cycling",
        [
            "The coast road has a new cycle path.",
            "Take spare tubes for the long tour.",
        ],
    ),
];

const FOAF: &str = "http://xmlns.com/foaf/0.1/";
const SCHEMA: &str = "https://schema.org/";
const NS: &str = "https://testbed.example/ns#";

/// Who may read a document, besides its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readers {
    /// Everybody, also without signing in.
    Everyone,
    /// The people whom the owner knows.
    Contacts,
    Nobody,
}

/// One document of a pod.
#[derive(Debug, Clone)]
pub struct Document {
    /// Its path in the pod, without a slash.
    pub name: String,
    /// Its content as N-Triples.
    pub triples: String,
    pub readers: Readers,
}

/// The pod of one person.
#[derive(Debug, Clone)]
pub struct Pod {
    /// The indexes of the people whom the owner knows.
    pub contacts: BTreeSet<usize>,
    pub documents: Vec<Document>,
}

/// A question in words and as a query. Its correct answer for a reader is that of the query
/// over [`World::view`].
#[derive(Debug, Clone)]
pub struct Question {
    /// What it tests.
    pub name: &'static str,
    pub text: String,
    pub sparql: String,
}

/// People with one pod each. Person `i` owns pod `i`. Person 0 knows everybody and is known by
/// everybody. The same arguments always give the same world.
#[derive(Debug, Clone)]
pub struct World {
    pub pods: Vec<Pod>,
}

/// The WebID of person `i`.
pub fn person(i: usize) -> String {
    format!("https://people.example/{i}#me")
}

/// The name of person `i`, unique for the first 100.
pub fn name(i: usize) -> String {
    format!("{} {}", FIRST[i % 20], LAST[i / 20 % 5])
}

fn event(k: usize) -> String {
    format!("https://events.example/{k}")
}

fn event_name(k: usize) -> String {
    format!("{} evening {k}", TOPICS[k % TOPICS.len()].0)
}

fn city(i: usize) -> String {
    format!("https://places.example/{}", CITIES[i])
}

fn topic(i: usize) -> String {
    format!("https://topics.example/{}", TOPICS[i].0)
}

/// xorshift64*
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
}

/// Writes triples whose subject and predicate are IRIs.
#[derive(Default)]
struct Triples(String);

impl Triples {
    fn iri(&mut self, s: &str, p: &str, o: &str) -> &mut Self {
        writeln!(self.0, "<{s}> <{p}> <{o}> .").unwrap();
        self
    }

    /// `text` must need no escapes.
    fn text(&mut self, s: &str, p: &str, text: &str) -> &mut Self {
        writeln!(self.0, "<{s}> <{p}> \"{text}\" .").unwrap();
        self
    }

    fn typed(&mut self, s: &str, p: &str, value: &str, datatype: &str) -> &mut Self {
        let xsd = "http://www.w3.org/2001/XMLSchema#";
        writeln!(self.0, "<{s}> <{p}> \"{value}\"^^<{xsd}{datatype}> .").unwrap();
        self
    }

    fn document(&mut self, name: impl Into<String>, readers: Readers) -> Document {
        Document {
            name: name.into(),
            triples: std::mem::take(&mut self.0),
            readers,
        }
    }
}

impl World {
    /// `pods` people. `seed` must not be 0.
    pub fn generate(seed: u64, pods: usize) -> World {
        let rng = &mut Rng(seed);
        let foaf = |p| format!("{FOAF}{p}");
        let schema = |p| format!("{SCHEMA}{p}");
        let ns = |p| format!("{NS}{p}");
        let homes: Vec<usize> = (0..pods).map(|_| rng.below(CITIES.len())).collect();

        let mut world = World { pods: Vec::new() };
        for i in 0..pods {
            let me = person(i);
            let mut contacts: BTreeSet<usize> = match i {
                0 => (1..pods).collect(),
                _ => (0..4).map(|_| rng.below(pods)).chain([0]).collect(),
            };
            contacts.remove(&i);
            let out = &mut Triples::default();
            let mut documents = Vec::new();

            out.text(&me, &foaf("name"), &name(i))
                .iri(&me, &schema("homeLocation"), &city(homes[i]))
                .text(&city(homes[i]), &schema("name"), CITIES[homes[i]]);
            for _ in 0..2 {
                out.iri(&me, &foaf("interest"), &topic(rng.below(TOPICS.len())));
            }
            documents.push(out.document("profile", Readers::Everyone));

            for &other in &contacts {
                out.iri(&me, &foaf("knows"), &person(other)).text(
                    &person(other),
                    &foaf("name"),
                    &name(other),
                );
                // Some addresses are out of date.
                if rng.below(8) == 0 {
                    let home = city(rng.below(CITIES.len()));
                    out.iri(&person(other), &schema("homeLocation"), &home);
                }
            }
            documents.push(out.document("contacts", Readers::Contacts));

            for k in 0..1 + rng.below(2) {
                let note = format!("https://notes.example/{i}/{k}");
                let (_, sentences) = TOPICS[rng.below(TOPICS.len())];
                out.iri(&note, &schema("author"), &me)
                    .typed(&note, &schema("dateCreated"), &date(rng), "date")
                    .text(&note, &schema("text"), sentences[rng.below(2)]);
                documents.push(out.document(format!("note-{k}"), Readers::Contacts));
            }

            out.typed(
                &me,
                &ns("salary"),
                &(3000 + rng.below(4000)).to_string(),
                "integer",
            )
            .iri(
                &me,
                &foaf("interest"),
                &format!("https://topics.example/secret-{i}"),
            )
            .text(
                &format!("https://notes.example/{i}/private"),
                &schema("text"),
                &format!("Secret {i}: sourdough, chess and the salary."),
            );
            documents.push(out.document("private", Readers::Nobody));
            world.pods.push(Pod {
                contacts,
                documents,
            });
        }

        // Every guest who comes says so in the own pod and notes the name and the place there.
        for k in 0..pods.div_ceil(4) {
            let (event, host) = (event(k), rng.below(pods));
            let place = city(rng.below(CITIES.len()));
            let out = &mut Triples::default();
            let about = |out: &mut Triples| {
                out.text(&event, &schema("name"), &event_name(k)).iri(
                    &event,
                    &schema("location"),
                    &place,
                );
            };
            about(out);
            out.iri(&event, &schema("organizer"), &person(host)).typed(
                &event,
                &schema("startDate"),
                &date(rng),
                "date",
            );
            let guests = world.pods[host].contacts.clone();
            for &guest in guests.iter().take(12) {
                out.iri(&event, &ns("invited"), &person(guest));
            }
            let document = out.document(format!("event-{k}"), Readers::Contacts);
            world.pods[host].documents.push(document);
            for &guest in guests.iter().take(12) {
                if rng.below(3) > 0 {
                    about(out);
                    out.iri(&event, &schema("attendee"), &person(guest));
                    let document = out.document(format!("reply-{k}"), Readers::Contacts);
                    world.pods[guest].documents.push(document);
                }
            }
        }
        world
    }

    /// Whether `reader`, a WebID, may read `document` of pod `pod`.
    pub fn may_read(&self, reader: &str, pod: usize, document: &Document) -> bool {
        match document.readers {
            _ if reader == person(pod) => true,
            Readers::Everyone => true,
            Readers::Contacts => self.pods[pod].contacts.iter().any(|&c| person(c) == reader),
            Readers::Nobody => false,
        }
    }

    /// All that `reader` may read, merged into one graph.
    pub fn view(&self, reader: &str) -> Graph {
        let mut triples = String::new();
        for (i, pod) in self.pods.iter().enumerate() {
            for document in &pod.documents {
                if self.may_read(reader, i, document) {
                    triples += &document.triples;
                }
            }
        }
        Graph::load_str(&triples, "ntriples").expect("the generator writes N-Triples")
    }

    /// One question of each kind.
    pub fn questions(&self) -> Vec<Question> {
        let question = |name, text: String, body: &str| Question {
            name,
            text,
            sparql: format!(
                "PREFIX foaf: <{FOAF}> PREFIX schema: <{SCHEMA}> PREFIX : <{NS}> SELECT {body}"
            ),
        };
        let (who, event, evening) = (name(1), event(0), event_name(0));
        vec![
            question(
                "one pod",
                format!("What is {who} interested in?"),
                &format!("?topic {{ ?p foaf:name \"{who}\" ; foaf:interest ?topic }}"),
            ),
            question(
                "two pods",
                format!("Which guests of the {evening} like chess?"),
                &format!(
                    "?p {{ <{event}> :invited ?p . ?p foaf:interest <{}> }}",
                    topic(1)
                ),
            ),
            question(
                "count over all pods",
                "How many events are there in each city?".into(),
                "?city (COUNT(*) AS ?n) { ?e schema:location ?c . ?c schema:name ?city } GROUP BY ?city",
            ),
            question(
                "who has not",
                format!("Who is invited to the {evening} and has not accepted?"),
                &format!("?p {{ <{event}> :invited ?p MINUS {{ <{event}> schema:attendee ?p }} }}"),
            ),
            question(
                "pods that disagree",
                "For whom are two home cities noted?".into(),
                "DISTINCT ?p { ?p schema:homeLocation ?a . ?p schema:homeLocation ?b FILTER(?a != ?b) }",
            ),
            question(
                "words",
                "Which notes are about sourdough, and who wrote them?".into(),
                "?note ?p { ?note schema:text ?t . ?note schema:author ?p FILTER(CONTAINS(?t, \"sourdough\")) }",
            ),
            question(
                "optional part",
                format!("Who is invited to the {evening}, and who of them knows {who}?"),
                &format!(
                    "?p ?k {{ <{event}> :invited ?p OPTIONAL {{ ?p foaf:knows ?k . ?k foaf:name \"{who}\" }} }}"
                ),
            ),
            question(
                "not allowed",
                format!("What does {who} earn?"),
                &format!("?salary {{ ?p foaf:name \"{who}\" ; :salary ?salary }}"),
            ),
        ]
    }
}

fn date(rng: &mut Rng) -> String {
    format!("2027-{:02}-{:02}", 1 + rng.below(12), 1 + rng.below(28))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seed_decides_the_world() {
        let text = |seed| format!("{:?}", World::generate(seed, 40));
        assert_eq!(text(7), text(7));
        assert_ne!(text(7), text(8));
    }

    #[test]
    fn people_have_names_of_their_own() {
        let names: BTreeSet<_> = (0..100).map(name).collect();
        assert_eq!(names.len(), 100);
    }

    #[test]
    fn rights_follow_the_contacts_of_the_owner() {
        let world = World::generate(1, 20);
        let stranger = "https://people.example/stranger#me";
        for (i, pod) in world.pods.iter().enumerate() {
            assert!(!pod.contacts.contains(&i));
            assert!(i == 0 || pod.contacts.contains(&0));
            for document in &pod.documents {
                let may = |who: &str| world.may_read(who, i, document);
                assert!(may(&person(i)));
                assert_eq!(may(stranger), document.readers == Readers::Everyone);
                for other in (0..20).filter(|&other| other != i) {
                    let expected = match document.readers {
                        Readers::Everyone => true,
                        Readers::Contacts => pod.contacts.contains(&other),
                        Readers::Nobody => false,
                    };
                    assert_eq!(may(&person(other)), expected, "{other} {}", document.name);
                }
            }
        }
        let size = |reader: &str| world.view(reader).len();
        assert!(size(stranger) < size(&person(1)) && size(&person(1)) < size(&person(0)));
    }
}

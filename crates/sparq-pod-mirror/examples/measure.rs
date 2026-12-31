//! Measures the choices of `research/search-across-solid-pods.md` on generated pods.
//!
//! ```sh
//! # Copy the pods, or ask them each time? 100 pods with more and more notes in each.
//! cargo run --release -p sparq-pod-mirror --example measure -- pods 100 0,100,600
//! # How long does the exact search by meaning take? Vectors with 384 and 1024 numbers.
//! cargo run --release -p sparq-pod-mirror --example measure -- vectors 384,1024 10000,100000
//! ```
//!
//! Each prints Markdown tables. The requests and bytes are the same on every machine, except that
//! the port numbers in the names have different lengths. The times are not. The pods run in this
//! process too, so the time without a delay is mostly theirs. With a delay before each answer it
//! shows how often the client waits.

use sparq_fedclient::{
    Answer, BindJoin, Capability, Federation, Member, SignedHttp, StreamOptions, Transport,
};
use sparq_pod_mirror::Mirror;
use sparq_pod_testbed::{person, Document, Fault, Readers, Testbed, World};
use sparq_vectors::{
    EmbeddingMetric, EmbeddingProvenance, Normalization, QueryVector, VectorCollection,
};
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_millis(100);
/// As many as the pods in the plan, so that no request waits for another.
const WORKERS: usize = 100;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let list = |text: &str| -> Vec<usize> {
        let numbers = text.split(',').map(|n| n.parse().expect("a number"));
        numbers.collect()
    };
    match args[..] {
        ["pods", count, notes] => {
            for notes in list(notes) {
                pods(list(count)[0], notes);
            }
        }
        ["vectors", dims, counts] => vectors(&list(dims), &list(counts)),
        _ => panic!("the arguments are `pods COUNT NOTES,…` or `vectors NUMBERS,… COUNT,…`"),
    }
}

/// xorshift64*
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11
    }
}

/// More notes for each pod, five in a document. One of 100 has the word that a question looks for.
fn add_notes(world: &mut World, notes: usize) {
    const WORDS: [&str; 24] = [
        "morning", "train", "letter", "garden", "blue", "meeting", "river", "seven", "answer",
        "window", "music", "after", "small", "winter", "paper", "under", "bread", "island",
        "question", "slow", "harbour", "between", "lamp", "story",
    ];
    let rng = &mut Rng(1);
    for (i, pod) in world.pods.iter_mut().enumerate() {
        for first in (0..notes).step_by(5) {
            let mut triples = String::new();
            for k in first..notes.min(first + 5) {
                let mut text = if rng.next().is_multiple_of(100) {
                    "sourdough"
                } else {
                    "note"
                }
                .to_owned();
                for _ in 0..12 {
                    text += " ";
                    text += WORDS[rng.next() as usize % WORDS.len()];
                }
                let note = format!("<https://notes.example/{i}/more/{k}>");
                let (me, day) = (person(i), 1 + rng.next() % 28);
                write!(
                    triples,
                    "{note} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://schema.org/Message> .\n\
                     {note} <https://schema.org/author> <{me}> .\n\
                     {note} <https://schema.org/dateCreated> \"2027-01-{day:02}\"^^<http://www.w3.org/2001/XMLSchema#date> .\n\
                     {note} <https://schema.org/text> \"{text}\" .\n"
                )
                .expect("a string takes everything");
            }
            pod.documents.push(Document {
                name: format!("more-{first}"),
                triples,
                // The reader owns pod 0, and a list of 100 people for so many documents is more
                // than a pod accepts.
                readers: match i {
                    0 => Readers::Nobody,
                    _ => Readers::Contacts,
                },
            });
        }
    }
}

/// What a step costs.
struct Cost {
    requests: usize,
    bytes: usize,
    /// Without a delay, and with one before each answer of a pod.
    time: [Duration; 2],
}

impl Cost {
    /// `run` twice. It has to send the same requests each time.
    fn of<T>(testbed: &Testbed, pods: usize, mut run: impl FnMut() -> T) -> (Cost, T) {
        let mut timed = |fault| {
            (0..pods).for_each(|pod| testbed.set_fault(pod, fault));
            testbed.take_exchanges();
            let start = Instant::now();
            let result = run();
            (start.elapsed(), result)
        };
        let (late, _) = timed(Some(Fault::Late(DELAY)));
        let (fast, result) = timed(None);
        let exchanges: Vec<_> = testbed.take_exchanges().into_iter().flatten().collect();
        let bytes = exchanges.iter().map(|e| e.request.len() + e.answer.len());
        let cost = Cost {
            requests: exchanges.len(),
            bytes: bytes.sum(),
            time: [fast, late],
        };
        (cost, result)
    }

    fn row(&self, name: &str, solutions: usize) {
        let [fast, late] = self.time.map(|time| time.as_secs_f64() * 1000.0);
        let kb = self.bytes as f64 / 1000.0;
        let requests = self.requests;
        println!("| {name} | {requests} | {kb:.0} | {fast:.0} | {late:.0} | {solutions} |");
    }
}

fn pods(count: usize, notes: usize) {
    let mut world = World::generate(1, count);
    add_notes(&mut world, notes);
    let reader = person(0);
    let testbed = Testbed::start(world);
    let http = testbed.client(&reader);
    let urls: Vec<_> = (0..count)
        .map(|i| (testbed.storage(i), testbed.endpoint(i)))
        .collect();
    let urls: Vec<_> = urls.iter().map(|(s, e)| (&s[..], &e[..])).collect();

    let (load, mut mirror) = Cost::of(&testbed, count, || {
        let mut mirror = Mirror::new(&http).with_workers(WORKERS);
        mirror.load(&urls);
        assert_eq!(mirror.missing(), []);
        mirror
    });
    let triples: usize = mirror.graph().named().iter().map(|(_, g)| g.len()).sum();
    println!("\n{count} pods, {} triples in each view\n", triples / count);
    println!("| step | requests | kB | ms | ms with delay | solutions |");
    println!("| --- | --- | --- | --- | --- | --- |");
    load.row("copy", triples);
    client_alone(&testbed, &http, &urls);

    let questions = testbed.world().questions();
    let mut solutions = Vec::new();
    for question in &questions {
        let ask = || mirror.query(&question.sparql).expect("an answer");
        let (cost, answer) = Cost::of(&testbed, count, ask);
        assert_eq!(answer.missing, []);
        let rows = answer.found.expect("no pod is missing").rows.len();
        cost.row(&format!("{}: copy", question.name), rows);
        solutions.push(rows);
    }
    let options = StreamOptions {
        workers: WORKERS,
        ..StreamOptions::default()
    };
    for (question, rows) in questions.iter().zip(solutions) {
        for (how, bind_join) in [
            ("ask", BindJoin::None),
            ("ask, sending values", BindJoin::Values),
        ] {
            let (cost, answer) = Cost::of(&testbed, count, || {
                // A new client each time, because its tokens end after five minutes.
                let members = members(&testbed, &testbed.client(&reader), bind_join);
                // Without probes: with pods as small as these, they cost more than they save.
                let federation = Federation::new(&members).with_options(options.clone());
                federation.query(&question.sparql)
            });
            let name = format!("{}: {how}", question.name);
            match answer {
                Ok(Answer::Solutions(found)) => {
                    assert_eq!(found.rows.len(), rows, "{name}");
                    cost.row(&name, rows);
                }
                // With many hits in large pods it can take longer than five minutes.
                answer => println!("| {name} | | | | | {answer:?} |"),
            }
        }
    }
}

/// What the copy costs here, when the answers of the pods are there already.
fn client_alone(testbed: &Testbed, http: &SignedHttp, urls: &[(&str, &str)]) {
    testbed.take_exchanges();
    Mirror::new(http).load(urls);
    let answers = testbed.take_exchanges().into_iter().map(|mut pod| {
        let answer = pod.remove(0).answer.to_vec();
        String::from_utf8(answer).expect("JSON is UTF-8")
    });
    let endpoints = urls.iter().map(|(_, endpoint)| (*endpoint).to_owned());
    let mut mirror = Mirror::with_transport(Arc::new(Replay(endpoints.zip(answers).collect())));
    let start = Instant::now();
    mirror.load(urls);
    let time = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(mirror.missing(), []);
    let graph = mirror.graph();
    let named = graph.named().iter().map(|(_, g)| g.heap_bytes());
    let mb = (graph.heap_bytes() + named.sum::<usize>()) as f64 / 1e6;
    println!("| copy, the client's part ({mb:.1} MB of memory) | 0 | 0 | {time:.0} | | |");
}

/// The answer of each endpoint.
struct Replay(HashMap<String, String>);

impl Transport for Replay {
    fn fetch(&self, endpoint: &str, _: &str) -> Result<String, String> {
        Ok(self.0[endpoint].clone())
    }
}

fn members(testbed: &Testbed, http: &SignedHttp, bind_join: BindJoin) -> Vec<Member> {
    let member = |url: String| Member {
        source: Arc::new(http.endpoint(url.as_str())),
        url,
        capability: Capability {
            bind_join,
            ..Capability::endpoint()
        },
        descriptor: None,
    };
    testbed.endpoints().into_iter().map(member).collect()
}

fn vectors(dims: &[usize], counts: &[usize]) {
    println!("| numbers in a vector | vectors | ms |\n| --- | --- | --- |");
    let made = EmbeddingProvenance::new("random", EmbeddingMetric::Cosine, Normalization::None);
    for &dim in dims {
        let rng = &mut Rng(1);
        let mut vector = || -> Vec<f32> {
            (0..dim)
                .map(|_| rng.next() as f32 / (1u64 << 52) as f32 - 1.0)
                .collect()
        };
        let mut all = VectorCollection::new(made.clone(), dim).expect("the metric is the cosine");
        for &count in counts {
            for key in all.len()..count {
                let key = format!("https://alice.example/notes/{key}");
                all.insert(key, vector())
                    .expect("a vector with a direction");
            }
            let mut times: Vec<_> = (0..11)
                .map(|_| {
                    let query = QueryVector {
                        provenance: made.clone(),
                        vector: vector(),
                    };
                    let start = Instant::now();
                    let found = all.nearest(&query, 100).expect("the same kind of vector");
                    assert_eq!(found.hits.len(), count.min(100));
                    start.elapsed()
                })
                .collect();
            times.sort_unstable();
            println!(
                "| {dim} | {count} | {:.1} |",
                times[5].as_secs_f64() * 1000.0
            );
        }
    }
}

//! The mirror over pods that change, fail or lie, all in memory.

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_fedclient::Transport;
use sparq_pod_mirror::{Mirror, Passage};
use sparq_text::Collection;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

/// The documents of each pod with their triples, by their URL.
type Pods = Vec<BTreeMap<String, BTreeSet<String>>>;

/// Answers for pods whose endpoint is their number. A pod with a `!` in its text fails.
struct Memory(Mutex<Pods>);

impl Transport for Memory {
    fn fetch(&self, endpoint: &str, query: &str) -> Result<String, String> {
        let pods = self.0.lock().unwrap();
        let documents = &pods[endpoint.parse::<usize>().unwrap()];
        if documents.contains_key("!") {
            return Err("down".into());
        }
        let mut data = Graph::new();
        for (name, triples) in documents {
            let text: String = triples.iter().map(|t| format!("{t} .\n")).collect();
            let name = Term::NamedNode(NamedNode::new(name).unwrap());
            data.set_named(name, Graph::load_str(&text, "ntriples").unwrap())
                .unwrap();
        }
        sparq_engine::query_json(&data, query)
    }
}

/// The triples of `graph` without the names of blank nodes, sorted.
fn lines(graph: &Graph) -> Vec<String> {
    let term = |id| match graph.dict().term(id) {
        Term::BlankNode(_) => "_:".to_owned(),
        term => term.to_string(),
    };
    let mut lines: Vec<_> = graph
        .iter_ids()
        .map(|triple| triple.map(term).join(" "))
        .collect();
    lines.sort();
    lines
}

/// Checks that `mirror` has exactly the documents `want`.
fn assert_same(mirror: &Mirror, want: &BTreeMap<String, BTreeSet<String>>, context: &str) {
    let strip = |t: &String| match t.contains("_:") {
        true => t.replace("_:a", "_:").replace("_:b", "_:"),
        false => t.clone(),
    };
    let mut all = Vec::new();
    let mut shared = BTreeSet::new();
    let named: BTreeMap<_, _> = (mirror.graph().named().iter())
        .map(|(name, graph)| (name.to_string(), lines(graph)))
        .collect();
    assert_eq!(named.len(), want.len(), "{context}");
    for (name, triples) in want {
        let mut lines: Vec<_> = triples.iter().map(strip).collect();
        lines.sort();
        assert_eq!(named[&format!("<{name}>")], lines, "{context}: {name}");
        // Two documents never share a blank node.
        let (blank, other): (Vec<_>, Vec<_>) = lines.into_iter().partition(|t| t.contains("_:"));
        all.extend(blank);
        shared.extend(other);
        assert!(mirror
            .storage_of(&NamedNode::new(name).unwrap())
            .is_some_and(|storage| name.starts_with(storage)));
    }
    all.extend(shared);
    all.sort();
    assert_eq!(lines(mirror.graph()), all, "{context}");
    let blanks = mirror.graph().iter_ids().flatten();
    let blanks: HashSet<_> = blanks
        .map(|id| mirror.graph().dict().term(id))
        .filter(|term| matches!(term, Term::BlankNode(_)))
        .collect();
    let of = |triples: &BTreeSet<String>| {
        let has = |blank: &str| usize::from(triples.iter().any(|t| t.contains(blank)));
        has("_:a") + has("_:b")
    };
    assert_eq!(
        blanks.len(),
        want.values().map(of).sum::<usize>(),
        "{context}"
    );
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

    fn triple(&mut self) -> String {
        let nodes = ["<urn:x>", "<urn:y>", "_:a", "_:b"];
        let objects = [
            "<urn:x>",
            "_:a",
            "_:b",
            "\"dog\"",
            "\"a cat and a dog\"@en",
            "\"cat\"^^<urn:no-text>",
        ];
        let predicate = ["<urn:p>", "<urn:q>"][self.below(2)];
        format!(
            "{} {predicate} {}",
            nodes[self.below(4)],
            objects[self.below(6)]
        )
    }
}

/// The texts of all documents by their passage.
fn collection(documents: &BTreeMap<String, BTreeSet<String>>) -> Collection<Passage> {
    let mut texts: BTreeMap<Passage, Vec<&str>> = BTreeMap::new();
    for (resource, triples) in documents {
        let triples: Vec<(&str, &str)> = triples
            .iter()
            .map(|t| {
                let (s, po) = t.split_once(' ').unwrap();
                (s, po.split_once(' ').unwrap().1)
            })
            .collect();
        // How far each blank node is from an IRI, and from which.
        let mut near: BTreeMap<&str, (usize, &str)> = BTreeMap::new();
        for distance in 1..4 {
            for &(s, o) in triples.iter().filter(|(_, o)| o.starts_with("_:")) {
                let owner = match near.get(s) {
                    _ if !s.starts_with("_:") => Some((1, s)),
                    Some((d, owner)) if *d + 1 == distance => Some((distance, *owner)),
                    _ => None,
                };
                if let Some(owner) = owner {
                    let known = near.entry(o).or_insert(owner);
                    *known = (*known).min(owner);
                }
            }
        }
        for (s, o) in triples {
            let Some((text, _)) = o.strip_prefix('"').and_then(|o| o.rsplit_once('"')) else {
                continue;
            };
            let whole = format!("<{resource}>");
            let subject = match near.get(s) {
                Some((_, owner)) => owner,
                None if s.starts_with("_:") => &whole[..],
                None => s,
            };
            let passage = Passage {
                resource: NamedNode::new(resource).unwrap(),
                subject: NamedNode::new(&subject[1..subject.len() - 1]).unwrap(),
            };
            if !o.ends_with('>') {
                texts.entry(passage).or_default().push(text);
            }
        }
    }
    let mut collection = Collection::new();
    for (passage, texts) in texts {
        collection.insert(passage, texts);
    }
    collection
}

fn storage(pod: usize) -> String {
    format!("https://p{pod}.example/")
}

#[test]
fn the_mirror_has_what_the_pods_said_last() {
    let lose = |pod: usize, want: &mut BTreeMap<String, _>, missing: &mut BTreeSet<_>| {
        want.retain(|name, _| !name.starts_with(&storage(pod)));
        missing.insert(storage(pod));
    };
    let (mut unchanged, mut found_some) = (0, 0);
    for seed in 1..=60 {
        let mut rng = Rng(seed);
        let memory = Arc::new(Memory(Mutex::new(vec![BTreeMap::new(); 4])));
        let mut mirror = Mirror::with_transport(memory.clone()).with_workers(seed as usize % 4);
        // What the mirror should have now, and the pods that are missing.
        let mut want: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut missing: BTreeSet<String> = BTreeSet::new();
        for step in 0..40 {
            let mut pods = memory.0.lock().unwrap();
            for _ in 0..rng.below(4) {
                let pod = rng.below(4);
                let name = format!("{}{}", storage(pod), rng.below(4));
                match rng.below(9) {
                    0 | 1 => drop(pods[pod].remove(&name)),
                    2 => drop(pods[pod].insert(name, BTreeSet::new())),
                    3 => {
                        if pods[pod].remove("!").is_none() {
                            pods[pod].insert("!".into(), BTreeSet::new());
                        }
                    }
                    _ => {
                        pods[pod].entry(name).or_default().insert(rng.triple());
                    }
                }
            }
            let now = pods.clone();
            drop(pods);

            // What a refresh of these documents changes.
            let reread = |names: &BTreeSet<String>,
                          want: &mut BTreeMap<String, BTreeSet<String>>,
                          missing: &mut BTreeSet<String>| {
                for (pod, documents) in now.iter().enumerate() {
                    let held: Vec<_> = (names.iter())
                        .filter(|name| name.starts_with(&storage(pod)) && want.contains_key(*name))
                        .cloned()
                        .collect();
                    if !held.is_empty() && documents.contains_key("!") {
                        lose(pod, want, missing);
                    } else {
                        for name in held {
                            match documents.get(&name) {
                                Some(triples) => want.insert(name, triples.clone()),
                                None => want.remove(&name),
                            };
                        }
                    }
                }
            };

            let revision = mirror.revision();
            let before = want.clone();
            let kind = rng.below(6);
            if kind < 2 {
                let chosen: Vec<_> = (0..4).filter(|_| rng.below(2) == 0).collect();
                let addresses: Vec<_> = chosen
                    .iter()
                    .map(|pod| (storage(*pod), pod.to_string()))
                    .collect();
                let addresses: Vec<_> = addresses.iter().map(|(s, e)| (&s[..], &e[..])).collect();
                mirror.load(&addresses);
                for pod in chosen {
                    lose(pod, &mut want, &mut missing);
                    if !now[pod].contains_key("!") {
                        missing.remove(&storage(pod));
                        want.extend(now[pod].clone());
                    }
                }
            } else if kind == 2 && step > 20 {
                let pod = rng.below(4);
                mirror.forget(storage(pod).trim_end_matches('/'));
                lose(pod, &mut want, &mut missing);
                missing.remove(&storage(pod));
            } else if kind == 3 {
                let limit = 1 + rng.below(4);
                let words = ["dog", "cat dog", "ca* and", "bird"][rng.below(4)];
                let any = rng.below(2) == 0;
                let found = match any {
                    true => mirror.search_any(words, limit),
                    false => mirror.search(words, limit),
                };
                let mut fresh = BTreeSet::new();
                loop {
                    let texts = collection(&want);
                    let counts = texts.count(words);
                    let hits = match any {
                        true => texts.search_any(&counts, limit).unwrap(),
                        false => texts.search(&counts, limit).unwrap(),
                    };
                    let cited = hits.iter().map(|hit| hit.key.resource.as_str().to_owned());
                    let old: BTreeSet<_> = cited.filter(|name| !fresh.contains(name)).collect();
                    if old.is_empty() {
                        assert_eq!(found.hits, hits, "seed {seed}, step {step}: {words}");
                        found_some += usize::from(!hits.is_empty());
                        break;
                    }
                    reread(&old, &mut want, &mut missing);
                    fresh.extend(old);
                }
                assert_eq!(found.missing, mirror.missing());
            } else {
                let names: BTreeSet<_> = (0..rng.below(6))
                    .map(|_| format!("{}{}", storage(rng.below(4)), rng.below(4)))
                    .collect();
                let resources = names.iter().map(|name| NamedNode::new(name).unwrap());
                mirror.refresh(&resources.collect());
                reread(&names, &mut want, &mut missing);
            }
            let context = format!("seed {seed}, step {step}");
            assert_same(&mirror, &want, &context);
            let failed: BTreeSet<_> = mirror.missing().into_iter().map(|(pod, _)| pod).collect();
            assert_eq!(failed, missing, "{context}");
            let same = want == before;
            assert_eq!(mirror.revision() == revision, same, "{context}");
            unchanged += usize::from(same && kind < 2 && !want.is_empty());
        }
    }
    assert!(
        unchanged > 20 && found_some > 50,
        "{unchanged} {found_some}"
    );
}

/// Always gives the same answer, except for the endpoint "good".
struct Fixed(String);

impl Transport for Fixed {
    fn fetch(&self, endpoint: &str, _query: &str) -> Result<String, String> {
        Ok(match endpoint {
            "good" => results(&[
                r#""g":URI(https://good.example/1),"s":URI(urn:s),"p":URI(urn:p),"o":URI(urn:o)"#,
            ]),
            _ => self.0.clone(),
        })
    }
}

/// A SELECT result, with `URI(x)` for an IRI.
fn results(rows: &[&str]) -> String {
    let rows: Vec<_> = rows.iter().map(|row| format!("{{{row}}}")).collect();
    let body = format!(
        r#"{{"head":{{"vars":["g","s","p","o"]}},"results":{{"bindings":[{}]}}}}"#,
        rows.join(",")
    );
    body.replace("URI(", r#"{"type":"uri","value":""#)
        .replace(')', r#""}"#)
}

#[test]
fn a_pod_speaks_for_its_own_resources_only() {
    let triple = r#","s":URI(urn:s),"p":URI(urn:p),"o":URI(urn:o)"#;
    let named = |name: &str| results(&[&format!(r#""g":URI({name}){triple}"#)]);
    let own = "https://pods.example/bob/";
    for (body, why) in [
        (named("https://pods.example/bob/a/b?c=/../#d"), None),
        (named("https://pods.example/bob/...."), None),
        (named("https://pods.example/bob"), Some("not a resource")),
        (
            named("https://pods.example/bobby/a"),
            Some("not a resource"),
        ),
        (
            named("https://pods.example/alice/a"),
            Some("not a resource"),
        ),
        (named("https://good.example/1"), Some("not a resource")),
        (
            named("https://pods.example/bob/../alice/a"),
            Some("not a resource"),
        ),
        (
            named("https://pods.example/bob/%2E%2e/alice/a"),
            Some("not a resource"),
        ),
        (
            named("https://pods.example/bob/a%5C..%5C..%5Calice"),
            Some("not a resource"),
        ),
        (
            // Else it could change the next query.
            named("https://pods.example/bob/a> <urn:x"),
            Some("bad IRI"),
        ),
        (
            results(&[r#""g":{"type":"bnode","value":"b"}"#]),
            Some("not a resource"),
        ),
        (results(&[&triple[1..]]), Some("no graph")),
        (
            results(&[r#""g":URI(https://pods.example/bob/a),"s":URI(urn:s)"#]),
            Some("no triple"),
        ),
        (
            results(&[
                r#""g":URI(https://pods.example/bob/a),"s":{"type":"literal","value":"1"},"p":URI(urn:p),"o":URI(urn:o)"#,
            ]),
            Some("no triple"),
        ),
        (
            results(&[
                r#""g":URI(https://pods.example/bob/a),"s":URI(urn:s),"p":{"type":"bnode","value":"p"},"o":URI(urn:o)"#,
            ]),
            Some("no triple"),
        ),
        (
            r#"{"head":{"vars":["g"]},"results":{"bindings":[]}}"#.into(),
            Some("no variable ?s"),
        ),
        ("<html>".into(), Some("")),
    ] {
        let mut mirror = Mirror::with_transport(Arc::new(Fixed(body.clone())));
        mirror.load(&[("https://good.example", "good"), (own, "other")]);
        match why {
            None => {
                assert_eq!(mirror.missing(), [], "{body}");
                assert_eq!(mirror.graph().named().len(), 2);
            }
            Some(why) => {
                let missing = mirror.missing();
                assert_eq!(missing.len(), 1, "{body}");
                assert_eq!(missing[0].0, own);
                assert!(missing[0].1.contains(why), "{body}: {}", missing[0].1);
                assert_eq!(mirror.graph().named().len(), 1);
            }
        }
        // The pod that works is not affected.
        assert_eq!(mirror.graph().len(), 1);
    }
}

#[test]
fn two_pods_cannot_have_the_same_resource() {
    let mut mirror = Mirror::with_transport(Arc::new(Fixed(results(&[
        r#""g":URI(https://good.example/1)"#,
    ]))));
    mirror.load(&[("https://good.example/", "good"), ("https:/", "other")]);
    let missing = mirror.missing();
    assert_eq!(missing[0].0, "https:/");
    assert!(missing[0]
        .1
        .contains("another pod has <https://good.example/1>"));
    assert_eq!(mirror.graph().len(), 1);
}

#[test]
fn a_refresh_takes_nothing_that_it_did_not_ask_for() {
    let two = results(&[
        r#""g":URI(https://a.example/1)"#,
        r#""g":URI(https://a.example/2)"#,
    ]);
    let mut mirror = Mirror::with_transport(Arc::new(Fixed(two)));
    mirror.load(&[("https://a.example/", "other")]);
    assert_eq!(
        (mirror.missing().len(), mirror.graph().named().len()),
        (0, 2)
    );
    let one = NamedNode::new("https://a.example/1").unwrap();
    mirror.refresh(&[one].into());
    assert!(mirror.missing()[0]
        .1
        .contains("was not asked for <https://a.example/2>"));
    assert_eq!(mirror.graph().named().len(), 0);
}

#[test]
fn a_large_pod_is_left_out() {
    let triples = (0..3).map(|i| format!("<urn:s> <urn:p> \"{i}\"")).collect();
    let empty = (format!("{}b", storage(0)), BTreeSet::new());
    let documents = BTreeMap::from([(format!("{}a", storage(0)), triples), empty]);
    let memory = Arc::new(Memory(Mutex::new(vec![documents])));
    for (max, fits) in [(0, false), (3, false), (4, true), (usize::MAX, true)] {
        let mut mirror = Mirror::with_transport(memory.clone()).with_max_triples(max);
        mirror.load(&[(&storage(0), "0")]);
        assert_eq!(mirror.graph().len(), if fits { 3 } else { 0 });
        assert_eq!(mirror.missing().is_empty(), fits);
        assert!(fits || mirror.missing()[0].1.contains(&format!("more than {max}")));
    }
}

#[test]
fn an_index_that_is_out_of_date_is_an_error() {
    let document =
        |text: &str| BTreeMap::from([(format!("{}a", storage(0)), [text.into()].into())]);
    let memory = Arc::new(Memory(Mutex::new(vec![document("<urn:s> <urn:p> \"1\"")])));
    let mut mirror = Mirror::with_transport(memory.clone());
    mirror.load(&[(&storage(0), "0")]);
    let cited = NamedNode::new(format!("{}a", storage(0))).unwrap();
    // This index has the resource for ever.
    let mut runs = Vec::new();
    let mut search = |graph: &Graph| {
        runs.push(graph.len());
        Ok((graph.len(), BTreeSet::from([cited.clone()])))
    };
    assert_eq!(mirror.confirm(&mut search), Ok(1));
    memory.0.lock().unwrap()[0].clear();
    let error = mirror.confirm(&mut search).unwrap_err();
    assert_eq!(error, format!("{cited} is not in the mirror"));
    assert_eq!(runs, [1, 1, 1, 0]);

    let failed = mirror.confirm(|_| Err::<((), _), _>("no index".into()));
    assert_eq!(failed, Err("no index".to_owned()));
    assert!(mirror.query("SELECT").is_err());
    let service = "SELECT * { SERVICE <https://a.example/> { ?s ?p ?o } }";
    assert!(mirror.query(service).unwrap_err().contains("SERVICE"));
}

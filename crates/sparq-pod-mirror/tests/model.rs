//! The mirror over pods that change, fail or lie, all in memory.

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_fedclient::Transport;
use sparq_pod_mirror::{Mirror, Passage};
use sparq_text::Collection;
use sparq_vectors::{cosine, Embedder, HashEmbedder};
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
    let resources = mirror.resources().map(|(storage, name)| {
        assert_eq!(mirror.storage_of(name), Some(storage));
        name.as_str()
    });
    let resources: BTreeSet<_> = resources.collect();
    assert!(resources.into_iter().eq(want.keys()), "{context}");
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

/// The texts of all documents by their passage, in alphabetical order.
fn passages(documents: &BTreeMap<String, BTreeSet<String>>) -> BTreeMap<Passage, Vec<&str>> {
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
    texts.values_mut().for_each(|texts| texts.sort_unstable());
    texts
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum By {
    AllWords,
    AnyWord,
    Meaning,
    /// The two before, or only the first of them.
    Both(bool),
}

/// The best passages, from new indexes.
fn best(
    texts: BTreeMap<Passage, Vec<&str>>,
    words: &str,
    by: By,
    limit: usize,
) -> Vec<(Passage, f32)> {
    if let By::Both(embeds) = by {
        let kinds = [By::AnyWord, By::Meaning].into_iter();
        let mut fused: Vec<(Passage, f64)> = Vec::new();
        for by in kinds.take(1 + usize::from(embeds)) {
            for (i, (passage, _)) in best(texts.clone(), words, by, 100).into_iter().enumerate() {
                let score = 1.0 / (61.0 + i as f64);
                match fused.iter_mut().find(|(p, _)| *p == passage) {
                    Some((_, known)) => *known += score,
                    None => fused.push((passage, score)),
                }
            }
        }
        fused.sort_by(|a, b| b.1.total_cmp(&a.1));
        fused.truncate(limit);
        return fused.into_iter().map(|(p, s)| (p, s as f32)).collect();
    }
    if by == By::Meaning {
        let vector = |text: &str| embedder().embed(&[text]).unwrap().remove(0);
        let score = |texts: Vec<&str>| cosine(&vector(words), &vector(&texts.join("\n")));
        let mut hits: Vec<_> = texts.into_iter().map(|(p, t)| (p, score(t))).collect();
        hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        hits.truncate(limit);
        return hits;
    }
    let mut all = Collection::new();
    for (passage, texts) in texts {
        all.insert(passage, texts);
    }
    let counts = all.count(words);
    let hits = match by {
        By::AllWords => all.search(&counts, limit),
        _ => all.search_any(&counts, limit),
    };
    let hits = hits.unwrap().into_iter();
    hits.map(|hit| (hit.key, hit.score)).collect()
}

fn embedder() -> HashEmbedder {
    HashEmbedder::new(16)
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
        let mut embeds = seed % 2 == 0;
        if embeds {
            mirror = mirror.with_embedder(embedder());
        }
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
                let by = [By::AllWords, By::AnyWord, By::Meaning, By::Both(embeds)][rng.below(4)];
                assert_eq!(mirror.has_embedder(), embeds);
                let found = match by {
                    By::AllWords => mirror.search(words, limit),
                    By::AnyWord => mirror.search_any(words, limit),
                    By::Both(_) => mirror.find(words, limit).unwrap(),
                    By::Meaning => {
                        if !embeds {
                            assert!(mirror.nearest(words, limit).is_err());
                            mirror = mirror.with_embedder(embedder());
                            embeds = true;
                        }
                        mirror.nearest(words, limit).unwrap()
                    }
                };
                let mut fresh = BTreeSet::new();
                loop {
                    let hits = best(passages(&want), words, by, limit);
                    let cited = hits.iter().map(|(p, _)| p.resource.as_str().to_owned());
                    let old: BTreeSet<_> = cited.filter(|name| !fresh.contains(name)).collect();
                    if old.is_empty() {
                        assert_eq!(found.hits, hits, "seed {seed}, step {step}: {words} {by:?}");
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
            let mut storages: Vec<_> = mirror.storages().collect();
            storages.sort_unstable();
            storages.dedup();
            assert_eq!(storages.len(), mirror.storages().count(), "{context}");
            let known = |pod: &str| storages.contains(&pod);
            assert!(mirror.resources().all(|(pod, _)| known(pod)), "{context}");
            assert!(missing.iter().all(|pod| known(pod)), "{context}");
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

/// The blank nodes of a resource stay together, also inside triple terms, and apart from those of
/// others.
#[test]
fn blank_nodes_belong_to_one_resource() {
    let triples: BTreeSet<_> = [
        "_:a <urn:says> <<( _:a <urn:likes> <<( _:b <urn:has> _:c )>> )>>",
        "_:b <urn:name> \"b\"",
        "_:c <urn:name> \"c\"",
    ]
    .map(str::to_owned)
    .into();
    let name = |i| format!("{}{i}", storage(0));
    let documents = BTreeMap::from([(name(1), triples.clone()), (name(2), triples)]);
    let mut mirror = Mirror::with_transport(Arc::new(Memory(Mutex::new(vec![documents]))));
    mirror.load(&[(&storage(0), "0")]);
    assert_eq!((mirror.missing(), mirror.graph().len()), (vec![], 6));
    let query = "SELECT ?a { ?a <urn:says> <<( ?a <urn:likes> <<( ?b <urn:has> ?c )>> )>> . \
                 ?b <urn:name> ?n . ?c <urn:name> ?m }";
    let found = mirror.query(query).unwrap().found.unwrap();
    assert_eq!(found.rows.len(), 2);
    assert!(found.rows.iter().all(|row| row.sources.len() == 1));
}

/// The subject that the text of a blank node counts for, and all that the resource says about it.
#[test]
fn a_text_belongs_to_the_nearest_iri() {
    let triples = [
        "<urn:far> <urn:p> _:a",
        "_:a <urn:p> _:b",
        "_:b <urn:p> _:c",
        "<urn:near> <urn:p> _:b",
        "<urn:nearer> <urn:p> _:b",
        "_:a <urn:p> \"one\"",
        "_:c <urn:p> \"three\"",
        "_:alone <urn:p> \"none\"",
        "<urn:near> <urn:p> <<( <urn:x> <urn:p> \"quoted\" )>>",
        "<urn:near> <urn:a> <urn:x>",
        "<urn:x> <urn:p> \"1\"^^<urn:int>",
        "_:c <urn:p> \"3\"^^<urn:int>",
        "_:b <urn:p> \"3\"^^<urn:int>",
    ];
    let name = format!("{}a", storage(0));
    let documents = BTreeMap::from([(name.clone(), triples.map(str::to_owned).into())]);
    let mut mirror = Mirror::with_transport(Arc::new(Memory(Mutex::new(vec![documents]))));
    mirror.load(&[(&storage(0), "0")]);
    let near = "a <urn:x>, p \"3\"^^<urn:int>, p \"three\", \
                p <<( <urn:x> <urn:p> \"quoted\" )>>";
    for (word, subject, about) in [
        ("one", "urn:far", "p \"one\""),
        ("three", "urn:near", near),
        ("none", &name[..], "p \"none\""),
        ("quoted", "urn:near", near),
    ] {
        let hits = mirror.search(word, 10).hits;
        let subjects: Vec<_> = hits.iter().map(|(p, _)| p.subject.as_str()).collect();
        assert_eq!(subjects, [subject], "{word}");
        let said = mirror.about(&hits[0].0).into_iter();
        let said = said.map(|(p, value)| format!("{} {value}", &p.as_str()[4..]));
        assert_eq!(said.collect::<Vec<_>>().join(", "), about, "{word}");
    }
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
    let few = QueryBudget {
        max_rows: Some(1),
        ..QueryBudget::unlimited()
    };
    let two = "SELECT ?x { VALUES ?x { 1 2 } }";
    assert_eq!(mirror.query(two).unwrap().found.unwrap().rows.len(), 2);
    assert!(mirror.query_with_budget(two, &few).is_err());
    let service = "SELECT * { SERVICE <https://a.example/> { ?s ?p ?o } }";
    assert!(mirror.query(service).unwrap_err().contains("SERVICE"));
}

/// Gives so many vectors of this length, whatever the texts are.
struct Wrong(usize, usize);

impl Embedder for Wrong {
    fn dim(&self) -> usize {
        2
    }

    fn embed(&self, _: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        Ok(vec![vec![1.0; self.1]; self.0])
    }
}

#[test]
fn a_wrong_embedder_is_an_error() {
    let mirror = || Mirror::with_transport(Arc::new(Fixed(String::new())));
    assert!(mirror().nearest("a", 1).is_err());
    assert!(mirror().find("a", 1).is_ok());
    for (count, length, right) in [(1, 2, true), (0, 2, false), (2, 2, false), (1, 3, false)] {
        let mut mirror = mirror().with_embedder(Wrong(count, length));
        let found = mirror.nearest("a", 1);
        assert_eq!(found.is_ok(), right, "{count} {length}");
        assert_eq!(mirror.find("a", 1).is_ok(), right, "{count} {length}");
    }
}

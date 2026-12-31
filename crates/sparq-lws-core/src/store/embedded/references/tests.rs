use super::super::journal_tests::{meta, with_unrelated_graphs, Directory};
use super::super::*;
use super::*;
use crate::store::history::{TrashFields, VersionFields};
use crate::store::{CompositeStore, InMemoryBlobStore, Store};
use bytes::Bytes;
use oxrdf::NamedNode;

const ROOT: &str = "https://pod.example/";
const DOCS: [&str; 3] = [
    "https://pod.example/a",
    "https://pod.example/b",
    "https://pod.example/c",
];
/// Several records share each key, as a retained version, a trashed record or a hold shares the
/// key of the resource it was taken from.
const KEYS: [&str; 4] = ["k0", "k1", "k2", "k3"];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }

    fn of<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// The search the index replaces: the graphs naming `key`, asked of every named graph.
fn searched(graph: &Graph, key: &str) -> HashSet<Term> {
    let q = sparql::select_blob_referencing_graphs(&[key.to_owned()]);
    let found: HashSet<Term> = sparq_engine::query(graph, &q)
        .unwrap()
        .rows
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    let named = sparq_engine::ask(graph, &sparql::ask_blob_referenced(key)).unwrap();
    assert_eq!(named, !found.is_empty());
    found
}

/// Two slots of one name, which only a loaded dataset can hold, each naming other bytes.
fn dataset() -> Graph {
    let record = |key: &str| {
        let triple = format!(
            "<{}> <{}> \"{key}\" .",
            sparql::s_record(),
            sparql::p_blob_key()
        );
        Graph::load_str(&triple, "ntriples").unwrap()
    };
    let mut graph = Graph::load_str("", "ntriples").unwrap();
    for key in ["k0", "k1"] {
        let name = NamedNode::new_unchecked(DOCS[2]).into();
        graph.add_named(name, record(key)).unwrap();
    }
    graph
}

/// One random step. A refused step (an absent source, a taken target) is part of the history.
async fn step(c: &EmbeddedSparqClient, rng: &mut Rng, i: usize) {
    let (doc, key) = (rng.of(&DOCS), rng.of(&KEYS));
    let trash = format!("urn:x-sparq-lws:trash/{}", rng.below(3));
    let hold = format!("urn:x-sparq-lws:held/x/{}", rng.below(3));
    let raw = |update: String| c.dispatch(move |graph| commit(graph, &update, "raw"));
    let pbk = sparql::p_blob_key();
    match rng.below(16) {
        0 | 1 => c.put_meta(doc, meta(key)).await.unwrap(),
        2 => drop(c.replace_child(ROOT, doc, meta(key)).await),
        3 | 4 => {
            let fields = VersionFields {
                original: doc.to_owned(),
                max_versions: 2,
            };
            let member = format!("{}{i}", crate::store::history::version_dir(doc));
            drop(
                c.replace_meta_retaining(doc, meta(key), &member, fields)
                    .await,
            );
        }
        5 => drop(c.delete_resource(doc, Some(ROOT)).await),
        6 | 7 => {
            let fields = TrashFields {
                original: doc.to_owned(),
                trashed_at: std::time::UNIX_EPOCH,
                deleted_by: None,
                deleter_could_read: true,
                rules: None,
            };
            drop(c.move_to_trash(doc, Some(ROOT), &trash, fields).await);
        }
        8 => drop(c.restore_from_trash(&trash, doc, ROOT).await),
        9 => c.put_meta(&hold, meta(key)).await.unwrap(),
        10 => c.delete_meta(&hold).await.unwrap(),
        11 => {
            let k = key.to_owned();
            let referenced = c.dispatch(move |g| Ok(!searched(g, &k).is_empty()));
            let referenced = referenced.await.unwrap();
            assert_eq!(c.begin_reclaim(key).await.unwrap(), !referenced, "{key}");
            c.end_reclaim(key).await.unwrap();
        }
        // A commit that is refused leaves the graph, and so the answer, as they were.
        12 => {
            c.dispatch(|graph| {
                graph.apply_failure = Some(sparq_engine::ApplyError {
                    applied: false,
                    message: "refused".into(),
                });
                Ok(())
            })
            .await
            .unwrap();
            c.put_meta(doc, meta(key)).await.unwrap_err();
        }
        // Any subject counts, and only a plain string in a named graph.
        13 => raw(format!(
            "INSERT DATA {{ GRAPH <{doc}> {{ <urn:other> <{pbk}> \"{key}\" , \"k9\"@en , 7 }} \
             <urn:other> <{pbk}> \"{key}\" }}"
        ))
        .await
        .unwrap(),
        14 => raw(format!("MOVE SILENT <{doc}> TO <{}>", rng.of(&DOCS)))
            .await
            .unwrap(),
        // The graphs are known only from the effects.
        _ if rng.below(4) == 0 => raw(format!(
            "DELETE WHERE {{ GRAPH ?g {{ ?s <{pbk}> \"{key}\" }} }}"
        ))
        .await
        .unwrap(),
        // Every graph changes, so the index is read again.
        _ if rng.below(4) == 0 => raw("CLEAR NAMED".into()).await.unwrap(),
        _ => raw(format!("CLEAR SILENT GRAPH <{doc}>")).await.unwrap(),
    }
}

#[tokio::test]
async fn the_index_answers_as_a_search_of_every_graph_does() {
    let (mut named, mut absent) = (0, 0);
    for seed in 1..=12u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let dir = seed.is_multiple_of(2).then(|| Directory::saved(&dataset()));
        let mut c = match &dir {
            Some(dir) => dir.open(),
            None => EmbeddedSparqClient::over(dataset()).unwrap(),
        };
        c.put_meta(ROOT, meta("root")).await.unwrap();
        for i in 0..120 {
            match &dir {
                Some(dir) if i % 40 == 39 => {
                    drop(c);
                    c = dir.open();
                }
                Some(_) if i % 40 == 19 => c.compact().await.unwrap(),
                _ => step(&c, &mut rng, i).await,
            }
            let (n, a) = c
                .dispatch(move |graph| {
                    let (mut named, mut absent) = (0, 0);
                    for key in KEYS.into_iter().chain(["root", "k9", "7", "never"]) {
                        let graphs = graph.blob_references.graphs(&graph.graph, key).unwrap();
                        let indexed: HashSet<Term> = graphs.cloned().collect();
                        let searched = searched(&graph.graph, key);
                        assert_eq!(indexed, searched, "seed {seed}, step {i}, {key}");
                        named += usize::from(!searched.is_empty());
                        absent += usize::from(searched.is_empty());
                    }
                    Ok((named, absent))
                })
                .await
                .unwrap();
            named += n;
            absent += a;
        }
    }
    assert!(named > 500 && absent > 500, "{named} named, {absent} not");
}

/// The reading for references, and the graphs forked to evaluate writes, since last asked.
async fn counted(client: &EmbeddedSparqClient) -> (Read, usize) {
    let taken = client.dispatch(|_| {
        let forks = NAMED_GRAPH_FORKS.with(|count| count.replace(0));
        Ok((READ.with(|read| read.take()), forks))
    });
    taken.await.unwrap()
}

/// Counts work, not time: the graphs read for references and the graphs forked by ordinary
/// writes are the same in a small store and a large one.
#[tokio::test]
async fn overwrites_and_deletes_do_the_same_index_work_in_any_store() {
    for durable in [false, true] {
        let mut work = Vec::new();
        for size in [64, 512] {
            let dir = with_unrelated_graphs(size);
            let client = if durable {
                dir.open()
            } else {
                EmbeddedSparqClient::over(Graph::open(&dir.0).unwrap().fork()).unwrap()
            };
            let store = CompositeStore::new(client.clone(), InMemoryBlobStore::new());
            let write = |body: &'static str| {
                store.write(DOCS[0], Bytes::from_static(body.as_bytes()), "text/plain")
            };
            store
                .write(ROOT, Bytes::new(), "text/turtle")
                .await
                .unwrap();
            write("first").await.unwrap();
            counted(&client).await;
            // The first question reads the store, once.
            write("second").await.unwrap();
            let (read, _) = counted(&client).await;
            assert!(read.graphs >= size, "{read:?} in a store of {size}");
            write("third").await.unwrap();
            let overwrite = counted(&client).await;
            assert!(overwrite.0.graphs > 0, "an overwrite is followed");
            store.delete(DOCS[0], Some(ROOT)).await.unwrap();
            let delete = counted(&client).await;
            let child = Bytes::from_static(b"<urn:s> <urn:p> 1 .");
            store
                .create_in_container(ROOT, DOCS[2], child, "text/turtle")
                .await
                .unwrap();
            let create = counted(&client).await;
            let line = Bytes::from_static(b"<urn:s> <urn:p> <urn:o> .\n");
            store.append(DOCS[2], line).await.unwrap();
            let append = counted(&client).await;
            // Replacing the document also reclaims what was appended to it.
            store
                .write(DOCS[2], Bytes::from_static(b""), "text/turtle")
                .await
                .unwrap();
            let replace = counted(&client).await;
            let work_here = [overwrite, delete, create, append, replace];
            for (reads, forks) in work_here {
                assert!(reads.graphs < 32 && forks < 32, "{work_here:?}");
            }
            work.push(work_here);

            // Nor is each graph asked some other way: only a search could find a record that
            // was written past the commit helper.
            if !durable {
                let hidden = sparql::update_put_meta(DOCS[1], "x", "hidden", "\"h\"", None);
                let hidden = hidden.unwrap();
                client
                    .dispatch(move |graph| {
                        sparq_engine::update_in_place(&mut graph.graph, &hidden).unwrap();
                        assert!(!searched(&graph.graph, "hidden").is_empty());
                        Ok(())
                    })
                    .await
                    .unwrap();
                assert!(client.begin_reclaim("hidden").await.unwrap());
            }
        }
        assert_eq!(work[0], work[1], "durable: {durable}");
    }
}

/// Nor does that work depend on the size of a graph a write changes: a container with many
/// members, or the list of the keys being reclaimed.
#[tokio::test]
async fn a_large_changed_graph_is_neither_read_nor_copied_for_references() {
    let mut work = Vec::new();
    for size in [8, 512] {
        let dir = Directory::empty();
        let client = dir.open();
        client.put_meta(ROOT, meta("root")).await.unwrap();
        // The first question builds the index.
        assert!(client.begin_reclaim("reclaimed").await.unwrap());
        let mut grow = String::new();
        for i in 0..size {
            let (root, reclaiming) = (sparql::iri(ROOT).unwrap(), sparql::RECLAIMING);
            grow.push_str(&format!(
                "GRAPH {root} {{ {root} <{}> <{ROOT}member/{i}> }} \
                 GRAPH <{reclaiming}> {{ <{reclaiming}> <{}> \"k{i}\" }} ",
                sparql::LDP_CONTAINS,
                sparql::p_reclaiming(),
            ));
        }
        let held = client.dispatch(move |graph| {
            commit(graph, &format!("INSERT DATA {{ {grow} }}"), "grow")?;
            Ok([ROOT, sparql::RECLAIMING].map(|name| {
                let name = NamedNode::new_unchecked(name).into();
                graph.named_graph(&name).unwrap().len()
            }))
        });
        assert!(held.await.unwrap().iter().all(|held| *held > size));
        counted(&client).await;

        client.create_child(ROOT, DOCS[0], meta("a")).await.unwrap();
        let create = counted(&client).await;
        assert_eq!(create.0.graphs, 1, "only the new record names bytes");
        client.end_reclaim("reclaimed").await.unwrap();
        let end_reclaim = counted(&client).await;
        assert_eq!(end_reclaim.0, Read::default());
        work.push([create, end_reclaim]);

        // The container's own bytes are found, before and after, without a copy of it.
        client.replace_meta(ROOT, meta("root2")).await.unwrap();
        let (own, _) = counted(&client).await;
        assert_eq!((own.graphs, own.copies), (2, 0));
        assert!(client.begin_reclaim("root").await.unwrap());
        assert!(!client.begin_reclaim("root2").await.unwrap());
    }
    assert_eq!(work[0], work[1]);
}

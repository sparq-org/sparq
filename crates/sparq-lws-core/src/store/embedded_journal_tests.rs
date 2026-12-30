use super::*;
use crate::store::{
    BackendCounters, BlobStore, CompositeStore, CountingSparqClient, InMemoryBlobStore,
    InMemorySparqClient, Store,
};

const PARENT: &str = "https://pod.example/c/";
const CHILD: &str = "https://pod.example/c/item";

pub(super) fn meta(key: &str) -> ResourceMeta {
    ResourceMeta {
        content_type: "text/plain".into(),
        blob_key: key.into(),
        etag: format!("\"{key}\""),
        last_modified: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(123)),
        append_seq: 0,
    }
}

pub(super) struct Directory(pub(super) std::path::PathBuf);

impl Directory {
    pub(super) fn empty() -> Self {
        Self::saved(&Graph::load_str("", "ntriples").unwrap())
    }

    pub(super) fn saved(graph: &Graph) -> Self {
        let dir = Self(std::env::temp_dir().join(format!(
            "lws-journal-{}-{}",
            std::process::id(),
            next_nonce()
        )));
        graph.save(&dir.0).unwrap();
        dir
    }

    pub(super) fn open(&self) -> EmbeddedSparqClient {
        EmbeddedSparqClient::open(&self.0)
            .unwrap_or_else(|error| panic!("graph reopen({}) failed: {error}", self.0.display()))
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Empty stores, each reopened many times. An open replays every record written so far,
/// so one store for all the iterations would spend nearly all the time there.
fn stores_to_reopen() -> Vec<Directory> {
    (0..25).map(|_| Directory::empty()).collect()
}

async fn drop_then_reopen_loop(dirs: Vec<Directory>) {
    for i in 0..500 {
        let dir = &dirs[i % dirs.len()];
        let open = |phase| {
            EmbeddedSparqClient::open(&dir.0).unwrap_or_else(|error| {
                panic!("iteration {i}, {phase}({}) failed: {error}", dir.0.display())
            })
        };
        let c = open("open before write");
        c.put_meta(CHILD, meta(&format!("record-{i}")))
            .await
            .unwrap();
        assert_eq!(Arc::strong_count(&c.actor), 1);
        let actor = Arc::downgrade(&c.actor);
        drop(c);
        assert!(
            actor.upgrade().is_none(),
            "the actor must not outlive its last client"
        );
        let reopened = open("reopen after drop");
        assert_eq!(
            reopened.get_meta(CHILD).await.unwrap(),
            meta(&format!("record-{i}"))
        );
    }
}

#[tokio::test]
async fn drop_then_reopen_without_child_processes() {
    drop_then_reopen_loop(stores_to_reopen()).await;
}

#[cfg(unix)]
#[tokio::test]
async fn drop_then_reopen_while_spawning_child_processes() {
    // Keep the fork stress in its own process: it must not inject inherited lock handles
    // into unrelated tests of Graph's intentionally immediate lock-refusal contract.
    const STRESS_CHILD: &str = "SPARQ_REOPEN_STRESS_CHILD";
    if std::env::var_os(STRESS_CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "store::embedded::journal_tests::drop_then_reopen_while_spawning_child_processes",
                "--nocapture",
            ])
            .env(STRESS_CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    // Finish creating the empty stores before any fork can inherit their saves' locks.
    let dirs = stores_to_reopen();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = stop.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
    let child_thread = std::thread::spawn(move || {
        let mut spawned = 0;
        while !stopped.load(Ordering::Relaxed) {
            assert!(std::process::Command::new("true")
                .status()
                .unwrap()
                .success());
            spawned += 1;
            if spawned == 1 {
                ready_tx.send(()).unwrap();
            }
        }
        spawned
    });
    // Establish that child spawning has started before the first directory open.
    ready_rx.recv().unwrap();
    let result = tokio::spawn(drop_then_reopen_loop(dirs)).await;
    stop.store(true, Ordering::Relaxed);
    assert!(child_thread.join().unwrap() > 0);
    result.unwrap();
}

#[tokio::test]
async fn directory_open_refuses_both_live_lock_files_and_reopens_after_drop() {
    use sparq_core::dir_lock::{DirLock, LockLocation};

    for inside in [false, true] {
        let dir = Directory::empty();
        // The sibling of the dummy path `sparq` is the store's inside `sparq.lock`.
        let target = if inside {
            dir.0.join("sparq")
        } else {
            dir.0.clone()
        };
        let held = DirLock::acquire(LockLocation::sibling_of(&target).unwrap()).unwrap();
        let error = EmbeddedSparqClient::open(&dir.0)
            .err()
            .expect("a live lock holder must be refused");
        assert!(
            matches!(error, SparqError::Backend(ref message) if message.contains("is locked:")),
            "{error}"
        );
        drop(held);
        let c = dir.open();
        c.put_meta(CHILD, meta("after-contention")).await.unwrap();
        drop(c);
        assert_eq!(
            dir.open().get_meta(CHILD).await.unwrap(),
            meta("after-contention")
        );
    }
}

const HOLDER_DIRECTORY: &str = "SPARQ_REOPEN_HOLDER_DIRECTORY";

#[test]
fn embedded_lock_holder_process() {
    use std::io::{Read, Write};

    let Some(dir) = std::env::var_os(HOLDER_DIRECTORY) else {
        return;
    };
    let _held = Graph::open(std::path::Path::new(&dir)).unwrap();
    println!("store lock ready");
    std::io::stdout().flush().unwrap();
    let mut release = [0];
    // EOF also releases the holder if the parent test panics or is terminated.
    let _ = std::io::stdin().read(&mut release).unwrap();
}

#[test]
fn a_live_process_holder_is_refused() {
    use std::io::{BufRead, Write};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    struct Holder(Child);
    impl Drop for Holder {
        fn drop(&mut self) {
            if let Some(mut stdin) = self.0.stdin.take() {
                let _ = stdin.write_all(b"x");
            }
            self.0.wait().unwrap();
        }
    }

    let dir = Directory::empty();
    let mut holder = Holder(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "store::embedded::journal_tests::embedded_lock_holder_process",
                "--nocapture",
            ])
            .env(HOLDER_DIRECTORY, &dir.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdout = std::io::BufReader::new(holder.0.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(
            stdout.read_line(&mut line).unwrap(),
            0,
            "holder exited before locking"
        );
        if line.trim() == "store lock ready" {
            break;
        }
    }
    let started = Instant::now();
    let error = EmbeddedSparqClient::open(&dir.0)
        .err()
        .expect("a live holder must be refused");
    assert!(
        matches!(error, SparqError::Backend(ref message) if message.contains("is locked:")),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "open must return while the holder is still alive"
    );
    assert!(
        holder.0.try_wait().unwrap().is_none(),
        "the holder must still be alive"
    );
    drop(holder);
    drop(dir.open());
}

#[test]
fn every_embedded_update_uses_the_commit_helper() {
    let source = include_str!("embedded.rs");
    let calls: Vec<_> = source
        .lines()
        .filter(|line| line.contains("sparq_engine::update_in_place"))
        .collect();
    assert_eq!(calls.len(), 1, "only the commit helper may execute updates");
    assert!(calls[0].contains("sparq_engine::update_in_place_algebra_capturing("));
    let helper = source
        .split("fn commit(")
        .nth(1)
        .unwrap()
        .split("#[path")
        .next()
        .unwrap();
    assert!(calls.iter().all(|call| helper.contains(call.trim())));
}

#[tokio::test]
async fn save_compacts_the_open_directory_and_aliases_without_losing_later_writes() {
    let spellings = [
        "direct",
        "dot",
        "missing-parent",
        #[cfg(unix)]
        "symlink",
    ];
    for spelling in spellings {
        let dir = Directory::empty();
        let c = dir.open();
        c.put_meta(PARENT, meta("parent")).await.unwrap();
        c.create_child(PARENT, CHILD, meta("before")).await.unwrap();
        #[cfg(unix)]
        let alias = Directory(dir.0.with_extension("alias"));
        let destination = match spelling {
            "direct" => dir.0.clone(),
            "dot" => dir.0.join("."),
            "missing-parent" => {
                assert!(!dir.0.join("new").exists());
                dir.0.join("new/..")
            }
            #[cfg(unix)]
            "symlink" => {
                std::os::unix::fs::symlink(&dir.0, &alias.0).unwrap();
                alias.0.clone()
            }
            _ => unreachable!(),
        };
        c.save(&destination).await.expect(spelling);
        assert!(!dir.0.join("new").exists());
        assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("before"));
        assert_eq!(c.list_children(PARENT).await.unwrap(), [CHILD]);
        // Compaction folds each named graph's overlay into its base and reopens its log.
        c.dispatch(|graph| {
            assert!(graph.is_directory_backed());
            assert!(graph.named().iter().all(|(_, sub)| sub.is_directory_backed()));
            assert_eq!(graph.pending_delta_len(), 0);
            Ok(())
        })
        .await
        .unwrap();

        let snapshot = Directory(dir.0.with_extension("snapshot"));
        c.save(&snapshot.0).await.unwrap();
        c.put_meta(CHILD, meta("after")).await.unwrap();
        let later = "https://pod.example/c/later";
        c.create_child(PARENT, later, meta("later")).await.unwrap();
        drop(c);
        let reopened = dir.open();
        assert_eq!(reopened.get_meta(PARENT).await.unwrap(), meta("parent"));
        assert_eq!(reopened.get_meta(CHILD).await.unwrap(), meta("after"));
        assert_eq!(reopened.get_meta(later).await.unwrap(), meta("later"));
        let mut children = reopened.list_children(PARENT).await.unwrap();
        children.sort();
        assert_eq!(children, [CHILD, later]);

        let independent = snapshot.open();
        assert_eq!(independent.get_meta(CHILD).await.unwrap(), meta("before"));
        assert!(!independent.exists(later).await.unwrap());
        assert_eq!(independent.list_children(PARENT).await.unwrap(), [CHILD]);
        independent.put_meta(CHILD, meta("snapshot-only")).await.unwrap();
        assert_eq!(reopened.get_meta(CHILD).await.unwrap(), meta("after"));
    }
}

// Match the M5 upgrade case: the store has an inside lock but cannot create an outside lock.
#[cfg(unix)]
#[tokio::test]
async fn refused_inside_only_compaction_keeps_reads_and_writes_available() {
    use std::os::unix::fs::PermissionsExt;

    struct RestorePermissions(std::path::PathBuf, std::fs::Permissions);
    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            std::fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }

    let parent = Directory(std::env::temp_dir().join(format!(
        "lws-inside-only-{}-{}",
        std::process::id(),
        next_nonce()
    )));
    std::fs::create_dir(&parent.0).unwrap();
    let dir = Directory(parent.0.join("store"));
    Graph::load_str("", "ntriples").unwrap().save(&dir.0).unwrap();
    // A pending default-graph delta requires the root directory swap, which needs the
    // outside lock. Named-only compaction can finish without renaming the root.
    let mut seed = Graph::open(&dir.0).unwrap();
    let triple = ["urn:m5:s", "urn:m5:p", "urn:m5:o"]
        .map(|iri| oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked(iri)));
    seed.apply_delta(&[triple], &[]).unwrap();
    drop(seed);
    std::fs::remove_file(parent.0.join("store.lock")).unwrap();
    let permissions = RestorePermissions(
        parent.0.clone(),
        std::fs::metadata(&parent.0).unwrap().permissions(),
    );
    std::fs::set_permissions(&parent.0, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(parent.0.join("probe"), b"").is_ok() {
        std::fs::remove_file(parent.0.join("probe")).unwrap();
        eprintln!("skipped: parent permissions are not enforced");
        return;
    }

    let c = dir.open();
    assert!(dir.0.join("sparq.lock").is_file());
    assert!(!parent.0.join("store.lock").exists());
    c.put_meta(PARENT, meta("before")).await.unwrap();
    for _ in 0..2 {
        let error = c.save(&dir.0.join("new/..")).await.unwrap_err();
        assert!(
            matches!(error, SparqError::Backend(ref message)
                if message.contains(&parent.0.display().to_string())),
            "{error}"
        );
        assert!(!dir.0.join("new").exists());
    }
    assert_eq!(c.get_meta(PARENT).await.unwrap(), meta("before"));
    c.create_child(PARENT, CHILD, meta("after")).await.unwrap();
    drop(c);
    let read_only = Graph::open_read_only(&dir.0).unwrap();
    assert!(sparq_engine::ask(&read_only, "ASK { <urn:m5:s> <urn:m5:p> <urn:m5:o> }").unwrap());
    drop(read_only);
    let reopened = dir.open();
    assert_eq!(reopened.get_meta(PARENT).await.unwrap(), meta("before"));
    assert_eq!(reopened.get_meta(CHILD).await.unwrap(), meta("after"));
    assert_eq!(reopened.list_children(PARENT).await.unwrap(), [CHILD]);
    reopened
        .dispatch(|g| {
            assert!(sparq_engine::ask(g, "ASK { <urn:m5:s> <urn:m5:p> <urn:m5:o> }").unwrap());
            Ok(())
        })
        .await
        .unwrap();
    assert!(!parent.0.join("store.lock").exists());
    drop(reopened);
    drop(permissions);
}

#[tokio::test]
async fn acknowledged_writes_survive_repeated_recovery() {
    let dir = Directory::empty();
    for batch in 0..3 {
        let c = dir.open();
        for i in batch * 12..(batch + 1) * 12 {
            c.put_meta(
                &format!("https://pod.example/r{i}"),
                meta(&format!("key{i}")),
            )
            .await
            .unwrap();
        }
        drop(c);
        let c = dir.open();
        for i in 0..(batch + 1) * 12 {
            assert_eq!(
                c.get_meta(&format!("https://pod.example/r{i}"))
                    .await
                    .unwrap(),
                meta(&format!("key{i}")),
                "every acknowledged write remains after recovery"
            );
        }
    }
}

/// Named graphs of the reopened store that have opened their slot so far.
async fn opened_slots(c: &EmbeddedSparqClient) -> (usize, usize) {
    c.dispatch(|g| {
        let named = g.graph.named();
        Ok((
            named.iter().filter(|(_, sub)| sub.is_open()).count(),
            named.len(),
        ))
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_reopen_opens_only_the_named_graphs_it_serves() {
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(PARENT, meta("parent")).await.unwrap();
    let items: Vec<String> = (0..48).map(|i| format!("{PARENT}item-{i}")).collect();
    for (i, item) in items.iter().enumerate() {
        c.create_child(PARENT, item, meta(&format!("item-{i}")))
            .await
            .unwrap();
    }
    drop(c);

    let c = dir.open();
    let (opened, total) = opened_slots(&c).await;
    assert!(total > items.len(), "each resource has its own named graph");
    assert_eq!(opened, 0, "the reopen opens no named graph");
    assert_eq!(c.get_meta(&items[7]).await.unwrap(), meta("item-7"));
    let (one_read, _) = opened_slots(&c).await;
    assert!(
        (1..=2).contains(&one_read),
        "one read opens only the graphs it reads: {one_read} of {total}"
    );
    for (i, item) in items.iter().enumerate() {
        assert_eq!(c.get_meta(item).await.unwrap(), meta(&format!("item-{i}")));
    }
    let mut children = c.list_children(PARENT).await.unwrap();
    children.sort();
    let mut expected = items.clone();
    expected.sort();
    assert_eq!(children, expected);
}

#[tokio::test]
async fn every_index_mutator_survives_a_reopen() {
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(PARENT, meta("parent")).await.unwrap();
    let replaced = "https://pod.example/replaced";
    c.put_meta(replaced, meta("old")).await.unwrap();
    assert_eq!(
        c.replace_meta(replaced, meta("new")).await.unwrap(),
        Some(meta("old"))
    );
    c.create_child(PARENT, CHILD, meta("child")).await.unwrap();
    c.remove_child(PARENT, CHILD).await.unwrap();
    let ordinary = "https://pod.example/c/ordinary";
    c.create_child(PARENT, ordinary, meta("ordinary"))
        .await
        .unwrap();
    assert_eq!(
        c.delete_resource(ordinary, Some(PARENT)).await.unwrap(),
        Some("ordinary".into())
    );
    let removed = "https://pod.example/removed";
    c.put_meta(removed, meta("removed")).await.unwrap();
    c.delete_meta(removed).await.unwrap();
    let empty = "https://pod.example/c/empty/";
    c.create_child(PARENT, empty, meta("empty")).await.unwrap();
    assert_eq!(
        c.delete_meta_if_empty(empty, Some(PARENT)).await.unwrap(),
        DeleteOutcome::Deleted
    );
    assert!(c.begin_reclaim("garbage").await.unwrap());
    assert!(c.begin_reclaim("finished").await.unwrap());
    c.end_reclaim("finished").await.unwrap();
    assert!(!c.begin_reclaim("child").await.unwrap());
    let marker = "https://pod.example/.lws/subscriptions/#high-water";
    assert_eq!(c.raise_marker(marker, 42).await.unwrap(), 42);
    assert_eq!(c.raise_marker(marker, 10).await.unwrap(), 42);
    drop(c);

    for _ in 0..2 {
        let c = dir.open();
        assert_eq!(c.get_meta(PARENT).await.unwrap(), meta("parent"));
        assert_eq!(c.get_meta(replaced).await.unwrap(), meta("new"));
        assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("child"));
        assert!(!c.exists(removed).await.unwrap());
        assert!(!c.exists(empty).await.unwrap());
        assert!(!c.exists(ordinary).await.unwrap());
        assert!(c.list_children(PARENT).await.unwrap().is_empty());
        assert_eq!(c.reclaiming().await.unwrap(), ["garbage"]);
        assert_eq!(c.get_meta(marker).await.unwrap().etag, "42");
    }
    let c = dir.open();
    c.end_reclaim("garbage").await.unwrap();
    c.put_meta(CHILD, meta("after-recovery")).await.unwrap();
    c.raise_marker(marker, 84).await.unwrap();
    drop(c);
    let c = dir.open();
    assert!(c.reclaiming().await.unwrap().is_empty());
    assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("after-recovery"));
    assert_eq!(c.get_meta(marker).await.unwrap().etag, "84");
}

/// Reproduce the crash boundary through the public journal API: no core fault hook exists.
/// Diffing the captured dataset also expands DROP without depending on private engine helpers.
async fn leave_frame(c: &EmbeddedSparqClient, update: String, partial: bool) {
    c.dispatch(move |g| {
        fn quads(g: &Graph) -> std::collections::HashSet<(Option<oxrdf::Term>, [oxrdf::Term; 3])> {
            let mut quads = std::collections::HashSet::new();
            for (slot, graph) in std::iter::once((None, g))
                .chain(g.named().iter().map(|(name, sub)| (Some(name.clone()), &**sub)))
            {
                for ids in graph.iter_ids() {
                    quads.insert((slot.clone(), ids.map(|id| graph.dict().term(id))));
                }
            }
            quads
        }
        let before = quads(&g.graph);
        let mut working = g.graph.fork();
        let effects = sparq_engine::update_in_place_capturing(
            &mut working,
            &update,
            &sparq_engine::QueryBudget::unlimited(),
        )
        .unwrap();
        assert!(!effects.is_empty());
        let after = quads(&working);
        drop(working);
        let records: Vec<_> = before
            .difference(&after)
            .map(|(slot, t)| (false, slot.clone(), t.clone()))
            .chain(
                after
                    .difference(&before)
                    .map(|(slot, t)| (true, slot.clone(), t.clone())),
            )
            .collect();
        assert!(
            records
                .iter()
                .map(|r| &r.1)
                .collect::<std::collections::HashSet<_>>()
                .len()
                >= 2
        );
        g.graph.commit_txn(&records).unwrap();
        if partial {
            let (insert, slot, triple) = records
                .iter()
                .find(|r| matches!(&r.1, Some(oxrdf::Term::NamedNode(n)) if n.as_str() == PARENT))
                .unwrap();
            let i = g.graph.named().iter()
                .position(|(name, _)| Some(name) == slot.as_ref())
                .unwrap();
            let (ins, del) = if *insert {
                (std::slice::from_ref(triple), &[][..])
            } else {
                (&[][..], std::slice::from_ref(triple))
            };
            g.graph
                .apply_delta_to_named(i, ins, del)
                .unwrap();
        }
        g.graph.poison_txn();
        g.stopped = true;
        Ok(())
    })
    .await
    .expect_err("a stopped actor cannot acknowledge the crash fixture job");
}

#[tokio::test]
async fn create_and_delete_replay_as_whole_multi_graph_transactions() {
    for creating in [true, false] {
        for partial in [false, true] {
            let dir = Directory::empty();
            let c = dir.open();
            c.put_meta(PARENT, meta("parent")).await.unwrap();
            let update = if creating {
                sparql::update_create_child(
                    PARENT,
                    CHILD,
                    "text/plain",
                    "created",
                    "tag",
                    None,
                    "nonce",
                )
                .unwrap()
            } else {
                c.create_child(PARENT, CHILD, meta("deleted"))
                    .await
                    .unwrap();
                sparql::update_delete_resource_with_parent(CHILD, Some(PARENT)).unwrap()
            };
            leave_frame(&c, update, partial).await;
            drop(c);
            assert!(std::fs::metadata(dir.0.join("txn.log")).unwrap().len() > 0);
            for _ in 0..2 {
                let c = dir.open();
                assert_eq!(c.exists(CHILD).await.unwrap(), creating);
                assert_eq!(
                    c.list_children(PARENT).await.unwrap(),
                    if creating {
                        vec![CHILD.to_string()]
                    } else {
                        vec![]
                    }
                );
                if creating {
                    assert_eq!(c.get_meta(CHILD).await.unwrap().blob_key, "created");
                }
            }
            let c = dir.open();
            c.create_child(PARENT, CHILD, meta("next")).await.unwrap();
            drop(c);
            let c = dir.open();
            assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("next"));
            assert_eq!(c.list_children(PARENT).await.unwrap(), [CHILD]);
        }
    }
}

#[tokio::test]
async fn an_uncommitted_multi_graph_frame_applies_nothing() {
    for creating in [true, false] {
        let dir = Directory::empty();
        let c = dir.open();
        c.put_meta(PARENT, meta("parent")).await.unwrap();
        let update = if creating {
            sparql::update_create_child(PARENT, CHILD, "text/plain", "new", "tag", None, "nonce")
                .unwrap()
        } else {
            c.create_child(PARENT, CHILD, meta("old")).await.unwrap();
            sparql::update_delete_resource_with_parent(CHILD, Some(PARENT)).unwrap()
        };
        leave_frame(&c, update, false).await;
        drop(c);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(dir.0.join("txn.log"))
            .unwrap();
        file.set_len(file.metadata().unwrap().len() - 1).unwrap();
        file.sync_all().unwrap();
        drop(file);
        for _ in 0..2 {
            let c = dir.open();
            assert_eq!(c.exists(CHILD).await.unwrap(), !creating);
            assert_eq!(
                c.list_children(PARENT).await.unwrap(),
                if creating {
                    vec![]
                } else {
                    vec![CHILD.to_string()]
                }
            );
        }
    }
}

#[tokio::test]
async fn refused_commit_leaves_state_unchanged_and_actor_usable() {
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(CHILD, meta("before")).await.unwrap();
    c.dispatch(|g| {
        g.apply_failure = Some(sparq_engine::ApplyError {
            applied: false,
            message: "refused".into(),
        });
        Ok(())
    })
    .await
    .unwrap();
    assert!(matches!(
        c.put_meta(CHILD, meta("refused")).await,
        Err(SparqError::Backend(_))
    ));
    assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("before"));
    c.put_meta(CHILD, meta("after")).await.unwrap();
    drop(c);
    assert_eq!(dir.open().get_meta(CHILD).await.unwrap(), meta("after"));
}

#[tokio::test]
async fn indeterminate_commit_stops_reads_writes_and_snapshots() {
    let dir = Directory::empty();
    let c = dir.open();
    c.dispatch(|g| {
        g.apply_failure = Some(sparq_engine::ApplyError {
            applied: true,
            message: "injected".into(),
        });
        Ok(())
    })
    .await
    .unwrap();
    let error = c.put_meta(CHILD, meta("uncertain")).await.unwrap_err();
    assert!(
        matches!(error, SparqError::Backend(ref e) if e.contains("indeterminate") && e.contains("restart to recover"))
    );
    for _ in 0..3 {
        let errors = [
            c.clone().get_meta(CHILD).await.unwrap_err(),
            c.put_meta(CHILD, meta("later")).await.unwrap_err(),
            c.exists(CHILD).await.unwrap_err(),
            c.save(&dir.0).await.unwrap_err(),
        ];
        for error in errors {
            assert!(
                matches!(error, SparqError::Backend(ref e) if e.contains("restart to recover"))
            );
        }
    }
    drop(c);
    assert!(!dir.open().exists(CHILD).await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn concurrent_calls_during_actor_shutdown_all_resolve() {
    use std::time::Duration;
    use tokio::time::timeout;

    let dir = Directory::empty();
    for round in 0..200 {
        let c = dir.open();
        let start = Arc::new(tokio::sync::Notify::new());
        let ready = Arc::new(tokio::sync::Barrier::new(65));
        let mut callers = tokio::task::JoinSet::new();
        for _ in 0..64 {
            let c = c.clone();
            let start = Arc::clone(&start);
            let ready = Arc::clone(&ready);
            callers.spawn(async move {
                // Register before the stop job wakes every contender at once.
                let notified = start.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                ready.wait().await;
                notified.await;
                timeout(Duration::from_secs(5), async {
                    for _ in 0..8 {
                        let error = c.exists(CHILD).await.unwrap_err();
                        assert!(matches!(error, SparqError::Backend(ref e) if e == ACTOR_STOPPED));
                    }
                })
                .await
                .expect("a shutdown caller did not receive ACTOR_STOPPED");
            });
        }
        ready.wait().await;
        let error = timeout(
            Duration::from_secs(5),
            c.dispatch(move |g| {
                g.apply_failure = Some(sparq_engine::ApplyError {
                    applied: true,
                    message: "injected shutdown".into(),
                });
                let result = commit(g, "INSERT DATA { <urn:s> <urn:p> <urn:o> }", "shutdown");
                // Release callers after stopped is set, racing the reply and receiver shutdown.
                start.notify_waiters();
                result
            }),
        )
        .await
        .expect("stop reply timed out")
        .unwrap_err();
        assert!(matches!(error, SparqError::Backend(ref e) if e.contains("indeterminate")));
        while let Some(result) = callers.join_next().await {
            result.unwrap_or_else(|error| panic!("shutdown round {round}: {error}"));
        }
        // The last-client drop joins the actor; it must not wait for an unserved job.
        // A separate thread lets the timeout fail without blocking runtime shutdown.
        let (joined_tx, joined_rx) = oneshot::channel();
        std::thread::spawn(move || {
            drop(c);
            let _ = joined_tx.send(());
        });
        timeout(Duration::from_secs(5), joined_rx)
            .await
            .expect("actor join timed out")
            .unwrap();
    }
}

#[tokio::test]
async fn materialization_failure_stops_the_actor_and_reopens_the_committed_frame() {
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(PARENT, meta("parent")).await.unwrap();
    // Refuse manifest publication after the transaction frame is committed.
    let blocker = dir.0.join("named.bin.tmp");
    std::fs::create_dir(&blocker).unwrap();
    let error = c.create_child(PARENT, CHILD, meta("committed")).await;
    assert!(matches!(
        error,
        Err(SparqError::Backend(ref e))
            if e.contains("indeterminate") && e.contains("restart to recover")
    ));
    assert!(std::fs::metadata(dir.0.join("txn.log")).unwrap().len() > 0);
    for error in [
        c.exists(CHILD).await.unwrap_err(),
        c.put_meta(CHILD, meta("later")).await.unwrap_err(),
        c.save(&dir.0).await.unwrap_err(),
    ] {
        assert!(matches!(error, SparqError::Backend(ref e) if e.contains("restart to recover")));
    }
    drop(c);
    std::fs::remove_dir(blocker).unwrap();
    for _ in 0..2 {
        let c = dir.open();
        assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("committed"));
        assert_eq!(c.list_children(PARENT).await.unwrap(), [CHILD]);
    }
}

#[tokio::test]
async fn journal_cannot_repair_an_incomplete_named_snapshot() {
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(PARENT, meta("parent")).await.unwrap();
    c.dispatch(|graph| {
        graph
            .ensure_named(&oxrdf::NamedNode::new(CHILD).unwrap().into())
            .unwrap();
        Ok(())
    })
    .await
    .unwrap();
    let update = sparql::update_create_child(
        PARENT,
        CHILD,
        "text/plain",
        "replayed",
        "tag",
        None,
        "nonce",
    )
    .unwrap();
    leave_frame(&c, update, false).await;
    drop(c);
    // Model a published manifest whose new snapshot was not fully persisted. Core
    // opens every named snapshot before replaying the parent's transaction journal.
    // This is a filesystem-state simulation, not an injected power loss.
    let snapshot = dir.0.join("named/1/dict-meta.bin");
    let saved = std::fs::read(&snapshot).unwrap();
    std::fs::remove_file(&snapshot).unwrap();
    let error = Graph::open(&dir.0)
        .err()
        .expect("incomplete named snapshot is refused");
    assert_ne!(error.kind(), std::io::ErrorKind::WouldBlock, "{error}");
    assert!(matches!(
        EmbeddedSparqClient::open(&dir.0),
        Err(SparqError::Backend(_))
    ));
    assert!(std::fs::metadata(dir.0.join("txn.log")).unwrap().len() > 0);
    // Repairing that base snapshot lets the untouched frame recover both graphs.
    std::fs::write(snapshot, saved).unwrap();
    let c = dir.open();
    assert_eq!(c.get_meta(CHILD).await.unwrap().blob_key, "replayed");
    assert_eq!(c.list_children(PARENT).await.unwrap(), [CHILD]);
}

#[tokio::test]
async fn a_whole_job_is_captured_before_committing() {
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(CHILD, meta("before")).await.unwrap();
    let valid = sparql::update_put_meta(CHILD, "text/plain", "after", "tag", None).unwrap();
    let invalid = format!("{valid}; INSERT DATA {{ invalid }}");
    assert!(c
        .dispatch(move |g| commit(g, &invalid, "invalid batch"))
        .await
        .is_err());
    assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("before"));
    drop(c);
    assert_eq!(dir.open().get_meta(CHILD).await.unwrap(), meta("before"));
}

#[tokio::test]
async fn holds_intents_and_high_water_survive_recovery_and_further_writes() {
    let dir = Directory::empty();
    let store = CompositeStore::new(dir.open(), InMemoryBlobStore::new());
    store
        .write(PARENT, bytes::Bytes::new(), "text/turtle")
        .await
        .unwrap();
    store
        .create_in_container(
            PARENT,
            CHILD,
            bytes::Bytes::from_static(b"held"),
            "text/plain",
        )
        .await
        .unwrap();
    let held = store.hold(CHILD, "urn:holder").await.unwrap().unwrap();
    let mut current = store
        .write(CHILD, bytes::Bytes::from_static(b"current"), "text/plain")
        .await
        .unwrap();
    let intents = "urn:x-sparq-lws:intents:test/";
    let intent = "urn:x-sparq-lws:intents:test/change";
    store
        .write(intents, bytes::Bytes::new(), "text/turtle")
        .await
        .unwrap();
    let mut intent_meta = store
        .create_in_container(
            intents,
            intent,
            bytes::Bytes::from_static(b"{\"undo\":[]}"),
            "application/json",
        )
        .await
        .unwrap();
    // The RDF timestamp contract intentionally stores whole seconds.
    for expected in [&mut current, &mut intent_meta] {
        expected.last_modified = expected.last_modified.and_then(|time| {
            timestamp::to_xsd_datetime(time).and_then(|value| timestamp::from_xsd_datetime(&value))
        });
    }
    let marker = "https://pod.example/.lws/subscriptions/#high-water";
    store.raise_marker(marker, 42).await.unwrap();
    let blob = std::sync::Arc::try_unwrap(store.blob)
        .ok()
        .expect("sole blob handle");
    drop(store.sparq);
    let store = CompositeStore::new(dir.open(), blob);
    assert_eq!(store.meta(CHILD).await.unwrap(), Some(current));
    assert_eq!(store.meta(intent).await.unwrap(), Some(intent_meta));
    assert_eq!(store.list_children(intents).await.unwrap().len(), 1);
    let holds = store.holds().await.unwrap();
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].0, "urn:holder");
    assert_eq!(holds[0].1.blob_key, held.blob_key);
    assert_eq!(
        store.read_marker(marker).await.unwrap().as_deref(),
        Some("42")
    );
    store.release(&held, "urn:holder").await.unwrap();
    store.delete(intent, Some(intents)).await.unwrap();
    store.raise_marker(marker, 84).await.unwrap();
    let blob = std::sync::Arc::try_unwrap(store.blob)
        .ok()
        .expect("sole blob handle");
    drop(store.sparq);
    let store = CompositeStore::new(dir.open(), blob);
    assert!(store.holds().await.unwrap().is_empty());
    assert!(!store.exists(intent).await.unwrap());
    assert!(store.list_children(intents).await.unwrap().is_empty());
    assert_eq!(
        store.read_marker(marker).await.unwrap().as_deref(),
        Some("84")
    );
    assert_eq!(
        store.read(CHILD).await.unwrap().body,
        bytes::Bytes::from_static(b"current")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_delete_returns_exactly_the_removed_key_under_concurrent_overwrite() {
    let dir = Directory::empty();
    let embedded = dir.open();
    for client in [
        Arc::new(embedded.clone()) as Arc<dyn SparqClient>,
        Arc::new(InMemorySparqClient::new()) as Arc<dyn SparqClient>,
    ] {
        client.put_meta(PARENT, meta("parent")).await.unwrap();
        for _ in 0..24 {
            client
                .create_child(PARENT, CHILD, meta("old"))
                .await
                .unwrap();
            let writer = client.clone();
            let deleter = client.clone();
            let write = tokio::spawn(async move {
                writer
                    .create_child(PARENT, CHILD, meta("new"))
                    .await
                    .unwrap();
            });
            let delete =
                tokio::spawn(
                    async move { deleter.delete_resource(CHILD, Some(PARENT)).await.unwrap() },
                );
            write.await.unwrap();
            let key = delete.await.unwrap().unwrap();
            match key.as_str() {
                "old" => {
                    assert_eq!(client.get_meta(CHILD).await.unwrap(), meta("new"));
                    assert_eq!(client.list_children(PARENT).await.unwrap(), [CHILD]);
                }
                "new" => {
                    assert!(!client.exists(CHILD).await.unwrap());
                    assert!(client.list_children(PARENT).await.unwrap().is_empty());
                }
                _ => panic!("delete returned a key it did not remove: {key}"),
            }
        }
        client.delete_resource(CHILD, Some(PARENT)).await.unwrap();
        assert_eq!(
            client.delete_resource(CHILD, Some(PARENT)).await.unwrap(),
            None
        );
        client
            .create_child(PARENT, CHILD, meta("parentless"))
            .await
            .unwrap();
        assert_eq!(
            client.delete_resource(CHILD, None).await.unwrap(),
            Some("parentless".into())
        );
        // An absent record still allows a stale edge to be detached.
        assert_eq!(
            client.delete_resource(CHILD, Some(PARENT)).await.unwrap(),
            None
        );
        assert!(client.list_children(PARENT).await.unwrap().is_empty());
    }
    drop(embedded);
    assert!(!dir.open().exists(CHILD).await.unwrap());
    assert!(dir.open().list_children(PARENT).await.unwrap().is_empty());
}

#[tokio::test]
async fn composite_delete_delegates_one_atomic_index_job_and_reclaims_its_key() {
    let c = EmbeddedSparqClient::in_memory().unwrap();
    let counted = CountingSparqClient::new(c.clone(), BackendCounters::new());
    let store = CompositeStore::new(counted, InMemoryBlobStore::new());
    store
        .write(PARENT, bytes::Bytes::new(), "text/turtle")
        .await
        .unwrap();
    let removed = store
        .create_in_container(
            PARENT,
            CHILD,
            bytes::Bytes::from_static(b"removed"),
            "text/plain",
        )
        .await
        .unwrap();
    let unrelated = store
        .write(
            "https://pod.example/other",
            bytes::Bytes::from_static(b"other"),
            "text/plain",
        )
        .await
        .unwrap();
    let before = c.engine_round_trips();
    store.delete(CHILD, Some(PARENT)).await.unwrap();
    // One delete job, one reclaim admission, one reclaim completion. The wrapper must
    // forward the atomic override instead of invoking its default's three separate jobs.
    assert_eq!(c.engine_round_trips() - before, 3);
    assert!(!store.blob.exists(&removed.blob_key).await.unwrap());
    assert!(store.blob.exists(&unrelated.blob_key).await.unwrap());
    assert!(!c.exists(CHILD).await.unwrap());
    assert!(c.list_children(PARENT).await.unwrap().is_empty());
}

#[tokio::test]
async fn failed_saves_remove_only_empty_directories_they_created() {
    let dir = Directory::empty();
    let c = dir.open();
    let destination = dir.0.join("new/deep");
    assert!(c.save(&destination).await.is_err());
    assert!(!dir.0.join("new").exists());
    std::fs::create_dir(dir.0.join("kept")).unwrap();
    assert!(c.save(&dir.0.join("kept/new/deep")).await.is_err());
    assert!(dir.0.join("kept").is_dir());
    assert!(!dir.0.join("kept/new").exists());
    let blocker = dir.0.join("file");
    std::fs::write(&blocker, b"existing").unwrap();
    assert!(c.save(&dir.0.join("new/../file/deep")).await.is_err());
    assert!(!dir.0.join("new").exists());
    assert_eq!(std::fs::read(blocker).unwrap(), b"existing");
}

#[test]
fn directory_setup_reports_file_destinations_and_cleans_created_directories() {
    let dir = Directory::empty();
    let file = dir.0.join("destination");
    std::fs::write(&file, b"existing").unwrap();
    {
        let mut created = SaveDirectories::default();
        assert!(created.create(&file).is_err());
        assert!(created.create(&file.join("child")).is_err());
        let nested = dir.0.join("new/deep");
        created.create(&nested).unwrap();
        assert!(nested.is_dir());
    }
    assert!(!dir.0.join("new").exists());
    assert_eq!(std::fs::read(&file).unwrap(), b"existing");
}

#[test]
fn final_client_drop_finishes_and_releases_the_directory() {
    let dir = Directory::empty();
    let client = dir.open();
    let (closed, ready) = std::sync::mpsc::channel();
    let dropping = std::thread::spawn(move || {
        drop(client);
        let _ = closed.send(());
    });
    ready
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("final client dropped");
    dropping.join().unwrap();
    let reopened = dir.open();
    drop(reopened);
}

fn dataset_terms(graph: &Graph) -> Vec<(Option<oxrdf::Term>, Vec<[oxrdf::Term; 3]>)> {
    fn triples(graph: &Graph) -> Vec<[oxrdf::Term; 3]> {
        let mut rows: Vec<_> = graph
            .iter_ids()
            .map(|row| row.map(|id| graph.dict().term(id)))
            .collect();
        rows.sort_by_cached_key(|row| format!("{row:?}"));
        rows
    }
    let mut rows = vec![(None, triples(graph))];
    rows.extend(
        graph
            .named()
            .iter()
            .map(|(name, graph)| (Some(name.clone()), triples(graph))),
    );
    rows.sort_by_cached_key(|(name, _)| format!("{name:?}"));
    rows
}

#[test]
fn lws_builder_effects_match_full_forks() {
    let parent = sparql::update_put_meta(PARENT, "text/turtle", "parent", "parent", None).unwrap();
    let child = sparql::update_put_meta(CHILD, "text/plain", "child", "child", None).unwrap();
    let body = sparql::insert_body_data(
        CHILD,
        &[(
            "urn:s".into(),
            "urn:p".into(),
            sparql::BodyObject::Iri("urn:o".into()),
        )],
    )
    .unwrap();
    let corpus = [
        parent.clone(),
        child.clone(),
        body,
        sparql::update_put_meta(
            CHILD,
            "text/plain",
            "new",
            "new",
            Some("2026-01-01T00:00:00Z"),
        )
        .unwrap(),
        sparql::update_create_child(PARENT, CHILD, "text/plain", "new", "new", None, "create")
            .unwrap(),
        sparql::update_create_child_fenced(
            PARENT,
            CHILD,
            "text/plain",
            "new",
            "new",
            None,
            "create",
            0,
        )
        .unwrap(),
        sparql::update_delete_container_if_empty(PARENT, None, "delete").unwrap(),
        sparql::update_delete_container_if_empty_fenced(CHILD, Some(PARENT), "delete", 0).unwrap(),
        sparql::update_put_meta_fenced(CHILD, "text/plain", "new", "new", None, "put", 0).unwrap(),
        sparql::update_delete_resource_fenced(CHILD, "delete", 0).unwrap(),
        sparql::update_delete_resource_with_parent_fenced(CHILD, Some(PARENT), "delete", 0)
            .unwrap(),
        sparql::update_remove_child_fenced(PARENT, CHILD, "detach", 0).unwrap(),
        sparql::update_begin_epoch(1, "start"),
        sparql::update_fence("create"),
        sparql::update_remove_child(PARENT, CHILD).unwrap(),
        sparql::update_delete_resource(CHILD).unwrap(),
        sparql::update_end_reclaim("unreferenced"),
    ];
    for populated in [false, true] {
        let mut base = Graph::load_str("", "ntriples").unwrap();
        if populated {
            sparq_engine::update_in_place(&mut base, &format!("{parent}; {child}")).unwrap();
        }
        for update in &corpus {
            let algebra = sparq_engine::parse_update_rec2013(update).unwrap();
            let names = sparq_engine::update_graph_scope(&algebra).expect("concrete LWS builder");
            let mut scoped = base.fork_scoped(&names);
            let mut full = base.fork();
            let budget = sparq_engine::QueryBudget::unlimited();
            let a = sparq_engine::update_in_place_algebra_capturing(
                &mut scoped,
                &algebra,
                None,
                None,
                &budget,
            )
            .unwrap();
            let b = sparq_engine::update_in_place_algebra_capturing(
                &mut full, &algebra, None, None, &budget,
            )
            .unwrap();
            assert_eq!(a, b, "{update}");
            let mut replay = base.fork();
            sparq_engine::apply_effects(&mut replay, &a).unwrap();
            assert_eq!(dataset_terms(&replay), dataset_terms(&full), "{update}");
        }
    }
    // Reclaim admission examines references in every named graph.
    let reclaim = sparq_engine::parse_update_rec2013(&sparql::update_begin_reclaim("key")).unwrap();
    assert_eq!(sparq_engine::update_graph_scope(&reclaim), None);
}

#[tokio::test]
async fn durable_child_creation_does_not_fork_the_container() {
    let dir = Directory::empty();
    let client = dir.open();
    client.put_meta(PARENT, meta("container")).await.unwrap();
    let sibling = "https://pod.example/c/sibling";
    client.create_child(PARENT, sibling, meta("sibling")).await.unwrap();
    client
        .dispatch(|_| {
            NAMED_GRAPH_FORKS.with(|count| count.set(0));
            Ok(())
        })
        .await
        .unwrap();
    client.create_child(PARENT, CHILD, meta("child")).await.unwrap();
    client
        .dispatch(|_| {
            assert_eq!(NAMED_GRAPH_FORKS.with(|count| count.replace(0)), 0);
            Ok(())
        })
        .await
        .unwrap();
    drop(client);
    let reopened = dir.open();
    assert_eq!(reopened.get_meta(CHILD).await.unwrap(), meta("child"));
    assert_eq!(reopened.get_meta(sibling).await.unwrap(), meta("sibling"));
    let mut children = reopened.list_children(PARENT).await.unwrap();
    children.sort_unstable();
    assert_eq!(children, [CHILD, sibling]);
}

#[tokio::test]
async fn durable_single_resource_commit_forks_only_named_slots() {
    let dir = Directory(std::env::temp_dir().join(format!(
        "lws-scoped-fork-{}-{}",
        std::process::id(),
        next_nonce(),
    )));
    let mut data = String::new();
    for i in 0..100 {
        data.push_str(&format!(
            "<urn:s> <urn:p> \"{i}\" <https://pod.example/r{i}> .\n"
        ));
    }
    Graph::load_dataset(&data, "nquads")
        .unwrap()
        .save(&dir.0)
        .unwrap();
    let client = dir.open();
    client
        .dispatch(|_| {
            NAMED_GRAPH_FORKS.with(|count| count.set(0));
            Ok(())
        })
        .await
        .unwrap();
    client
        .put_meta("https://pod.example/r99", meta("after"))
        .await
        .unwrap();
    client
        .dispatch(|graph| {
            assert_eq!(NAMED_GRAPH_FORKS.with(|count| count.replace(0)), 1);
            assert_eq!(graph.named().len(), 100);
            assert_eq!(
                graph
                    .named_graph(
                        &oxrdf::NamedNode::new("https://pod.example/r0")
                            .unwrap()
                            .into()
                    )
                    .unwrap()
                    .len(),
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    // An enumeration operation takes the full-fork branch on the same durable path.
    client
        .dispatch(|graph| {
            commit(graph, "CLEAR NAMED", "scoped fallback")?;
            assert_eq!(NAMED_GRAPH_FORKS.with(|count| count.replace(0)), 100);
            assert!(graph.named().iter().all(|(_, graph)| graph.is_empty()));
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn resource_removal_preserves_unrelated_graph_files() {
    // Each entry point removes the same record; none needs to republish another graph's files.
    for operation in ["metadata", "resource", "member"] {
        let dir = Directory::empty();
        let c = dir.open();
        c.put_meta(PARENT, meta("parent")).await.unwrap();
        c.create_child(PARENT, CHILD, meta("child")).await.unwrap();
        c.actor.call(|graph| commit(graph,
            &format!("INSERT DATA {{ GRAPH <{CHILD}> {{ <urn:subject> <urn:predicate> <urn:object> }} }}"),
            "seed resource statements")).await.unwrap();
        let sibling = "https://pod.example/unrelated";
        c.put_meta(sibling, meta("sibling")).await.unwrap();
        let slot = c
            .actor
            .call(move |graph| {
                Ok(graph
                    .named()
                    .iter()
                    .position(|(name, _)| {
                        name == &oxrdf::Term::NamedNode(oxrdf::NamedNode::new(sibling).unwrap())
                    })
                    .unwrap())
            })
            .await
            .unwrap();
        let files = dir.0.join("named").join(slot.to_string());
        let snapshot = || -> Option<std::collections::BTreeMap<String, Vec<u8>>> {
            std::fs::read_dir(&files)
                .ok()?
                .map(|entry| {
                    let entry = entry.ok()?;
                    Some((
                        entry.file_name().to_str()?.to_string(),
                        std::fs::read(entry.path()).ok()?,
                    ))
                })
                .collect()
        };
        let before = snapshot().expect("unrelated graph's files");
        assert!(before.get("wal.log").is_some_and(|bytes| !bytes.is_empty()));
        match operation {
            "metadata" => c.delete_meta(CHILD).await.unwrap(),
            "resource" => {
                assert_eq!(
                    c.delete_resource(CHILD, None).await.unwrap(),
                    Some("child".into())
                );
            }
            "member" => {
                assert_eq!(
                    c.delete_resource(CHILD, Some(PARENT)).await.unwrap(),
                    Some("child".into())
                );
            }
            _ => unreachable!(),
        }
        assert_eq!(
            snapshot(),
            Some(before),
            "unrelated graph changed after {operation}"
        );
        assert!(!c.exists(CHILD).await.unwrap());
        assert!(
            c.actor
                .call(|graph| Ok(graph
                    .named_graph(&oxrdf::Term::NamedNode(
                        oxrdf::NamedNode::new(CHILD).unwrap()
                    ))
                    .is_none()))
                .await
                .unwrap(),
            "removed resource's named-graph slot remains after {operation}"
        );
        assert_eq!(c.get_meta(sibling).await.unwrap(), meta("sibling"));
        drop(c);
        let c = dir.open();
        assert!(
            !c.exists(CHILD).await.unwrap(),
            "removed record stays absent after {operation}"
        );
        assert!(
            c.actor
                .call(|graph| Ok(graph
                    .named_graph(&oxrdf::Term::NamedNode(
                        oxrdf::NamedNode::new(CHILD).unwrap()
                    ))
                    .is_none()))
                .await
                .unwrap(),
            "removed resource's named-graph slot returns after reopening {operation}"
        );
        assert_eq!(c.get_meta(sibling).await.unwrap(), meta("sibling"));
        if operation == "member" {
            assert!(c.list_children(PARENT).await.unwrap().is_empty());
        }
        c.create_child(PARENT, CHILD, meta("recreated"))
            .await
            .unwrap();
        assert_eq!(c.get_meta(CHILD).await.unwrap(), meta("recreated"));
    }
}

// The global listing queries the RDF records independently of the actor's name index.
async fn assert_version_index(c: &EmbeddedSparqClient) {
    let indexed = c
        .actor
        .call(|g| Ok(g.version_members.clone()))
        .await
        .unwrap();
    let all = c.versions(None).await.unwrap();
    assert_eq!(indexed, all.into_iter().map(|entry| entry.member).collect());
}

// A saved dataset can contain multiple graph slots for one member IRI.
fn duplicate_version_snapshot() -> (Directory, String) {
    let member = format!("{}shared", crate::store::history::version_dir(CHILD));
    let name = oxrdf::NamedNode::new(&member).unwrap();
    let mut snapshot = Graph::new();
    for order in 1..=2 {
        let record = format!(
            r#"@prefix pss: <urn:pss:index#> .
               pss:record pss:original "{CHILD}" ; pss:commitOrder "{order}" ;
                   pss:contentType "text/plain" ; pss:blobKey "key-{order}" ; pss:etag "tag-{order}" ."#
        );
        let graph = Graph::load_str(&record, "turtle").unwrap();
        snapshot.add_named(name.clone().into(), graph).unwrap();
    }
    (Directory::saved(&snapshot), member)
}

#[tokio::test]
async fn subtree_move_refuses_to_coalesce_duplicate_version_records() {
    use crate::store::history::{Subtree, SubtreeOp, TrashFields};

    const ROOT: &str = "https://pod.example/";
    let (dir, _) = duplicate_version_snapshot();
    let store = CompositeStore::new(dir.open(), InMemoryBlobStore::new());
    let c = &store.sparq;
    c.put_meta(ROOT, meta("root")).await.unwrap();
    c.create_child(ROOT, PARENT, meta("parent")).await.unwrap();
    c.create_child(PARENT, CHILD, meta("live")).await.unwrap();
    let before = c.versions(Some(CHILD)).await.unwrap();
    assert_eq!(before.len(), 2);
    let tree = Subtree::capture(
        &store,
        ROOT,
        &[CHILD.into(), PARENT.into()],
        TrashFields {
            original: PARENT.into(),
            trashed_at: std::time::UNIX_EPOCH,
            deleted_by: None,
            deleter_could_read: false,
            rules: None,
        },
    )
    .await
    .unwrap();

    // Two graph slots cannot both move into the same destination record.
    let result = c.change_subtree(&tree, SubtreeOp::Trash).await;
    assert!(
        matches!(result, Err(SparqError::Backend(ref reason)) if reason.starts_with("Conflict:")),
        "{result:?}"
    );
    assert_eq!(c.list_children(ROOT).await.unwrap(), [PARENT]);
    assert_eq!(c.list_children(PARENT).await.unwrap(), [CHILD]);
    assert!(c.trash_entries().await.unwrap().is_empty());
    assert_eq!(c.versions(None).await.unwrap(), before);
    assert_version_index(c).await;
}

#[tokio::test]
async fn pruning_duplicate_version_keeps_survivor_until_permanent_delete() {
    use crate::store::history::{version_dir, VersionFields};

    let (dir, _) = duplicate_version_snapshot();
    let c = dir.open();
    c.put_meta(CHILD, meta("key-3")).await.unwrap();
    let pruned = c
        .replace_meta_retaining(
            CHILD,
            meta("live"),
            &format!("{}new", version_dir(CHILD)),
            VersionFields {
                original: CHILD.into(),
                max_versions: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(pruned, ["key-1"]);
    let entries = c.versions(Some(CHILD)).await.unwrap();
    assert_eq!(entries.iter().map(|e| e.order).collect::<Vec<_>>(), [2, 3]);
    assert_eq!(entries, c.versions(None).await.unwrap());

    let retired = c.delete_resource_retiring(CHILD, None).await.unwrap();
    assert_eq!(retired.live_key.as_deref(), Some("live"));
    assert_eq!(retired.version_keys, ["key-2", "key-3"]);
    assert!(c.versions(None).await.unwrap().is_empty());
    assert_version_index(&c).await;
    drop(c);

    let reopened = dir.open();
    assert!(!reopened.exists(CHILD).await.unwrap());
    assert!(reopened.versions(Some(CHILD)).await.unwrap().is_empty());
    assert!(reopened.versions(None).await.unwrap().is_empty());
}

#[tokio::test]
async fn dropping_duplicate_version_directly_refreshes_the_member_name() {
    for expiry in [true, false] {
        let (dir, member) = duplicate_version_snapshot();
        let c = dir.open();
        if expiry {
            c.delete_meta(&member).await.unwrap();
        } else {
            let retired = c.delete_resource_retiring(&member, None).await.unwrap();
            assert_eq!(retired.live_key.as_deref(), Some("key-1"));
        }
        let entries = c.versions(Some(CHILD)).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].meta.blob_key, "key-2");
        assert_eq!(entries, c.versions(None).await.unwrap());

        let last = c.delete_resource_retiring(&member, None).await.unwrap();
        assert_eq!(last.live_key.as_deref(), Some("key-2"));
        assert!(c.versions(None).await.unwrap().is_empty());
        assert_version_index(&c).await;
    }
}

#[tokio::test]
async fn versioned_put_queries_only_the_target_container() {
    use crate::store::history::{version_dir, VersionFields};

    async fn put(c: &EmbeddedSparqClient, iri: &str, state: usize) -> Vec<String> {
        c.replace_meta_retaining(
            iri,
            meta(&format!("{iri}-{state}")),
            &format!("{}{}", version_dir(iri), 10 - state),
            VersionFields {
                original: iri.into(),
                max_versions: 2,
            },
        )
        .await
        .unwrap()
    }
    async fn assert_selection(c: &EmbeddedSparqClient, members: usize) {
        use history_ops::{CANDIDATE_NAMES, RECORD_GRAPHS};

        let (names, graphs) = c
            .actor
            .call(|_| Ok((CANDIDATE_NAMES.take(), RECORD_GRAPHS.take())))
            .await
            .unwrap();
        assert_eq!(graphs, members);
        assert!(
            (members..=members + 1).contains(&names),
            "examined {names} names for a directory of size {members}"
        );
    }

    let dir = Directory::empty();
    let c = dir.open();
    for i in 0..12 {
        let iri = format!("{CHILD}-{i}");
        for state in 0..3 {
            put(&c, &iri, state).await;
        }
    }
    put(&c, CHILD, 0).await;
    put(&c, CHILD, 1).await;
    drop(c);

    // Include records loaded from the journal and newly inserted and pruned members.
    let c = dir.open();
    assert!(put(&c, CHILD, 2).await.is_empty());
    assert_selection(&c, 1).await;
    for state in 3..=5 {
        assert_eq!(
            put(&c, CHILD, state).await,
            [format!("{CHILD}-{}", state - 3)]
        );
        assert_selection(&c, 2).await;
    }
    let entries = c.versions(Some(CHILD)).await.unwrap();
    assert_selection(&c, 2).await;
    assert_eq!(entries.iter().map(|e| e.order).collect::<Vec<_>>(), [4, 5]);
    assert!(c.versions(Some(PARENT)).await.unwrap().is_empty());
    assert_selection(&c, 0).await;
    let retired = c.delete_resource_retiring(CHILD, None).await.unwrap();
    assert_selection(&c, 2).await;
    assert_eq!(
        retired.version_keys,
        [format!("{CHILD}-3"), format!("{CHILD}-4")]
    );
    let unrelated = c.versions(None).await.unwrap();
    assert_eq!(unrelated.len(), 24);
    assert_version_index(&c).await;
    // Expiry drops individual members through delete_meta.
    c.delete_meta(&unrelated[0].member).await.unwrap();
    assert_version_index(&c).await;
}

#[tokio::test]
async fn history_primitives_recover_whole_transactions() {
    use crate::store::history::{version_dir, TrashFields, VersionFields, TRASH};
    for operation in ["replace", "trash", "restore", "restore-minted"] {
        for failure in [None, Some(false), Some(true)] {
            let dir = Directory::empty();
            let c = dir.open();
            let blob = InMemoryBlobStore::new();
            for key in ["parent", "older", "before", "after"] {
                blob.put(key, bytes::Bytes::copy_from_slice(key.as_bytes()))
                    .await
                    .unwrap();
            }
            c.put_meta(PARENT, meta("parent")).await.unwrap();
            c.create_child(
                PARENT,
                CHILD,
                meta(if operation == "replace" {
                    "before"
                } else {
                    "older"
                }),
            )
            .await
            .unwrap();
            let member = format!("{TRASH}0123456789abcdef0123456789abcdef");
            let fields = TrashFields {
                original: CHILD.into(),
                trashed_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(456),
                deleted_by: Some("https://alice.example/#me".into()),
                deleter_could_read: true,
                rules: None,
            };
            let version_member = format!("{}retained", version_dir(CHILD));
            if operation != "replace" {
                c.replace_meta_retaining(
                    CHILD,
                    meta("before"),
                    &version_member,
                    VersionFields {
                        original: CHILD.into(),
                        max_versions: 20,
                    },
                )
                .await
                .unwrap();
            }
            let target = if operation == "restore-minted" {
                format!("{PARENT}minted")
            } else {
                CHILD.to_string()
            };
            if operation.starts_with("restore") {
                c.move_to_trash(CHILD, Some(PARENT), &member, fields.clone())
                    .await
                    .unwrap();
            }
            if let Some(applied) = failure {
                c.dispatch(move |g| {
                    g.apply_failure = Some(sparq_engine::ApplyError {
                        applied,
                        message: "injected history commit interruption".into(),
                    });
                    Ok(())
                })
                .await
                .unwrap();
            }
            let result = match operation {
                "replace" => c
                    .replace_meta_retaining(
                        CHILD,
                        meta("after"),
                        &format!("{}0123456789abcdef0123456789abcdef", version_dir(CHILD)),
                        VersionFields {
                            original: CHILD.into(),
                            max_versions: 20,
                        },
                    )
                    .await
                    .map(|_| ()),
                "trash" => c.move_to_trash(CHILD, Some(PARENT), &member, fields).await,
                "restore" | "restore-minted" => {
                    c.restore_from_trash(&member, &target, PARENT).await
                }
                _ => unreachable!(),
            };
            assert_eq!(result.is_ok(), failure.is_none());
            if failure != Some(true) {
                // A rejected commit leaves the actor usable. Check before reopening
                // so a rebuild cannot hide an uncommitted change to the index.
                assert_version_index(&c).await;
            }
            drop(c);
            let recovered = dir.open();
            let restored_target = if operation.starts_with("restore") {
                &target
            } else {
                CHILD
            };
            let live = recovered.exists(restored_target).await.unwrap();
            let trash = recovered.trash_entries().await.unwrap();
            assert_eq!(
                usize::from(live) + trash.len(),
                1,
                "{operation}: a record exists in exactly one place"
            );
            for key in recovered.referenced_blob_keys().await.unwrap() {
                assert!(
                    blob.exists(&key).await.unwrap(),
                    "{operation}: named bytes must be present"
                );
            }
            if operation == "replace" {
                assert_eq!(
                    recovered.versions(Some(CHILD)).await.unwrap().len(),
                    usize::from(failure.is_none())
                );
                assert_eq!(
                    recovered.get_meta(CHILD).await.unwrap().blob_key,
                    if failure.is_none() { "after" } else { "before" }
                );
            } else {
                let expected_live = operation.starts_with("restore") == failure.is_none();
                assert_eq!(live, expected_live);
                let owner = if live { restored_target } else { &member };
                let entries = recovered.versions(Some(owner)).await.unwrap();
                assert_eq!(entries.len(), 1);
                assert!(entries[0].member.starts_with(&version_dir(owner)));
                assert_eq!(entries[0].meta.blob_key, "older");
                assert_eq!(recovered.versions(None).await.unwrap(), entries);
                assert_eq!(
                    recovered
                        .version_entry(&version_member)
                        .await
                        .unwrap()
                        .is_some(),
                    owner == CHILD
                );
                assert_eq!(
                    recovered
                        .list_children(PARENT)
                        .await
                        .unwrap()
                        .contains(&restored_target.to_string()),
                    expected_live
                );
            }
        }
    }
}

fn group_update(key: &str) -> String {
    let meta = meta(key);
    let modified = meta.last_modified.and_then(timestamp::to_xsd_datetime);
    sparql::update_put_meta(
        CHILD,
        &meta.content_type,
        &meta.blob_key,
        &meta.etag,
        modified.as_deref(),
    )
    .unwrap()
}

fn group_block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn queued_write_and_read_replies_wait_for_the_whole_group() {
    let dir = Directory::empty();
    let graph = Graph::open(&dir.0).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let computed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let replied = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for i in 0..9 {
        let computed = computed.clone();
        let replied = replied.clone();
        let journal = dir.0.join("txn.log");
        tx.send(Job {
            barrier: false,
            run: Run::closure(move |graph| {
                assert_eq!(
                    replied.load(Ordering::SeqCst),
                    0,
                    "a reply escaped before the group completed"
                );
                if i == 4 {
                    assert!(sparq_engine::ask(
                        graph,
                        "ASK { GRAPH <https://pod.example/c/item> { ?s ?p ?o } }"
                    )
                    .unwrap());
                } else {
                    let update = group_update(&format!("group-{i}"));
                    commit(graph, &update, "group-test").unwrap();
                }
                computed.fetch_add(1, Ordering::SeqCst);
                Box::new(move |error| {
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(computed.load(Ordering::SeqCst), 9);
                    assert!(
                        std::fs::metadata(&journal).unwrap().len() > 0,
                        "reply preceded the journal barrier"
                    );
                    assert_eq!(replied.fetch_add(1, Ordering::SeqCst), i);
                })
            }),
        })
        .ok()
        .unwrap();
    }
    drop(tx);
    actor_loop(graph, rx, &Default::default());
    assert_eq!(replied.load(Ordering::SeqCst), 9);
    group_block_on(async {
        assert_eq!(dir.open().get_meta(CHILD).await.unwrap(), meta("group-8"));
    });
}

#[test]
fn failed_group_errors_every_reply_and_stops_before_the_next_job() {
    let dir = Directory::empty();
    group_block_on(async {
        let client = dir.open();
        client
            .put_meta(CHILD, meta("durable-before"))
            .await
            .unwrap();
    });
    let graph = Graph::open(&dir.0).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let errors = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for i in 0..8 {
        let errors = errors.clone();
        tx.send(Job {
            barrier: false,
            run: Run::closure(move |graph| {
                if i == 4 {
                    assert!(sparq_engine::ask(
                        graph,
                        "ASK { GRAPH <https://pod.example/c/item> { ?s ?p ?o } }"
                    )
                    .unwrap());
                } else {
                    let update = group_update(&format!("uncommitted-{i}"));
                    commit(graph, &update, "group-test").unwrap();
                }
                if i == 7 {
                    // Refuse the real commit_group before it writes its buffered frames.
                    graph.poison_txn();
                }
                Box::new(move |error| {
                    assert!(matches!(error, Some(SparqError::Backend(_))));
                    assert_eq!(errors.fetch_add(1, Ordering::SeqCst), i);
                })
            }),
        })
        .ok()
        .unwrap();
    }
    tx.send(Job {
        barrier: true,
        run: Run::closure(|_| panic!("actor served a later job after failed group commit")),
    })
    .ok()
    .unwrap();
    actor_loop(graph, rx, &Default::default());
    assert_eq!(errors.load(Ordering::SeqCst), 8);
    assert!(tx.is_closed());
    group_block_on(async {
        assert_eq!(
            dir.open().get_meta(CHILD).await.unwrap(),
            meta("durable-before")
        );
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_concurrent_children_equal_the_acknowledged_listing() {
    let dir = Directory::empty();
    let client = dir.open();
    client.put_meta(PARENT, meta("parent")).await.unwrap();
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..128 {
        let client = client.clone();
        tasks.spawn(async move {
            let child = format!("{PARENT}child-{i}");
            client
                .create_child(PARENT, &child, meta(&format!("child-{i}")))
                .await
                .unwrap();
            child
        });
    }
    let mut acknowledged = std::collections::BTreeSet::new();
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while let Some(result) = tasks.join_next().await {
            assert!(acknowledged.insert(result.unwrap()));
        }
    })
    .await
    .expect("every writer receives a definite response");
    assert_eq!(acknowledged.len(), 128);
    assert_eq!(
        client
            .list_children(PARENT)
            .await
            .unwrap()
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        acknowledged
    );
    drop(client);
    let reopened = dir.open();
    assert_eq!(
        reopened
            .list_children(PARENT)
            .await
            .unwrap()
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        acknowledged
    );
    for child in acknowledged {
        let key = child.strip_prefix(PARENT).unwrap();
        assert_eq!(reopened.get_meta(&child).await.unwrap(), meta(key));
    }
}

#[test]
fn busy_queue_releases_each_bounded_group_without_waiting_for_arrivals() {
    let (tx, rx) = mpsc::unbounded_channel();
    let computed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let replied = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for i in 0..130 {
        let computed = computed.clone();
        let replied = replied.clone();
        tx.send(Job {
            barrier: false,
            run: Run::closure(move |_| {
                computed.fetch_add(1, Ordering::SeqCst);
                Box::new(move |error| {
                    assert!(error.is_none());
                    let end = (16 * (i / 16 + 1)).min(130);
                    assert_eq!(computed.load(Ordering::SeqCst), end);
                    replied.fetch_add(1, Ordering::SeqCst);
                })
            }),
        })
        .ok()
        .unwrap();
    }
    drop(tx);
    actor_loop(Graph::new(), rx, &Default::default());
    assert_eq!(replied.load(Ordering::SeqCst), 130);
}

#[tokio::test]
async fn queued_compaction_is_a_barrier_between_write_groups() {
    async fn queue<F: std::future::Future>(mut future: std::pin::Pin<&mut F>) {
        std::future::poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }

    let dir = Directory::empty();
    let client = dir.open();
    let (started, ready) = oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    client
        .actor
        .tx
        .send(Job {
            barrier: true,
            run: Run::closure(move |_| {
                started.send(()).unwrap();
                wait.recv().unwrap();
                Box::new(|_| {})
            }),
        })
        .ok()
        .unwrap();
    ready.await.unwrap();
    let mut first = Box::pin(client.put_meta(CHILD, meta("first")));
    let mut second = Box::pin(client.put_meta(CHILD, meta("second")));
    let mut compact = Box::pin(client.compact());
    let mut third = Box::pin(client.put_meta(CHILD, meta("third")));
    let mut fold = Box::pin(client.compact_graph(0));
    let mut last = Box::pin(client.put_meta(CHILD, meta("last")));
    queue(first.as_mut()).await;
    queue(second.as_mut()).await;
    queue(compact.as_mut()).await;
    queue(third.as_mut()).await;
    queue(fold.as_mut()).await;
    queue(last.as_mut()).await;
    release.send(()).unwrap();
    let (first, second, compact) = tokio::join!(first, second, compact);
    first.unwrap();
    second.unwrap();
    compact.unwrap();
    let (third, fold, last) = tokio::join!(third, fold, last);
    third.unwrap();
    assert!(fold.unwrap(), "the fold ran before the write queued ahead of it");
    last.unwrap();
    drop(client);
    assert_eq!(dir.open().get_meta(CHILD).await.unwrap(), meta("last"));
}

#[test]
fn panic_mid_group_fails_all_requests_and_discards_staged_writes() {
    let dir = Directory::empty();
    group_block_on(async {
        dir.open()
            .put_meta(CHILD, meta("durable-before-panic"))
            .await
            .unwrap();
    });
    let graph = Graph::open(&dir.0).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let errors = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut receivers = Vec::new();
    for i in 0..9 {
        let (reply_tx, reply_rx) = oneshot::channel();
        receivers.push(reply_rx);
        let errors = errors.clone();
        tx.send(Job {
            barrier: false,
            run: Run::closure(move |graph| {
                assert!(i <= 4, "a job ran after the panic");
                if i == 4 {
                    panic!("deliberate mid-group panic");
                }
                commit(graph, &group_update(&format!("staged-{i}")), "panic-test").unwrap();
                Box::new(move |error| {
                    assert_eq!(errors.fetch_add(1, Ordering::SeqCst), i);
                    let _ = reply_tx.send(error);
                })
            }),
        })
        .ok()
        .unwrap();
    }
    actor_loop(graph, rx, &Default::default());
    assert!(tx.is_closed());
    assert_eq!(errors.load(Ordering::SeqCst), 4);
    group_block_on(async {
        for (i, receiver) in receivers.into_iter().enumerate() {
            if i < 4 {
                assert!(matches!(receiver.await, Ok(Some(SparqError::Backend(_)))));
            } else {
                assert!(receiver.await.is_err(), "an uncompleted job replied");
            }
        }
        assert_eq!(
            dir.open().get_meta(CHILD).await.unwrap(),
            meta("durable-before-panic")
        );
    });
}

#[test]
fn lone_job_replies_without_waiting_for_another_arrival() {
    let (tx, rx) = mpsc::unbounded_channel();
    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    tx.send(Job {
        barrier: false,
        run: Run::closure(move |_| Box::new(move |error| reply_tx.send(error).unwrap())),
    })
    .ok()
    .unwrap();
    let actor = std::thread::spawn(move || actor_loop(Graph::new(), rx, &Default::default()));
    let result = reply_rx.recv_timeout(std::time::Duration::from_secs(10));
    drop(tx);
    actor.join().unwrap();
    assert!(result.unwrap().is_none());
}

#[tokio::test]
async fn public_write_and_read_results_wait_for_group_commit() {
    async fn pending<F: std::future::Future>(mut future: std::pin::Pin<&mut F>) {
        std::future::poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }

    for fail in [false, true] {
        let dir = Directory::empty();
        let client = dir.open();
        client.put_meta(CHILD, meta("durable-before-public")).await.unwrap();
        let (started, ready) = oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        client
            .actor
            .tx
            .send(Job {
                barrier: true,
                run: Run::closure(move |_| {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    Box::new(|_| {})
                }),
            })
            .ok()
            .unwrap();
        ready.await.unwrap();
        let mut first = Box::pin(client.put_meta(CHILD, meta("first-public")));
        let mut read = Box::pin(client.get_meta(CHILD));
        let mut last = Box::pin(client.put_meta(CHILD, meta("last-public")));
        pending(first.as_mut()).await;
        pending(read.as_mut()).await;
        pending(last.as_mut()).await;
        let (computed, reached) = oneshot::channel();
        let (commit_group, before_commit) = std::sync::mpsc::channel();
        client
            .actor
            .tx
            .send(Job {
                barrier: false,
                run: Run::closure(move |graph| {
                    computed.send(()).unwrap();
                    before_commit.recv().unwrap();
                    if fail {
                        graph.poison_txn();
                    }
                    Box::new(|_| {})
                }),
            })
            .ok()
            .unwrap();
        release.send(()).unwrap();
        reached.await.unwrap();
        pending(first.as_mut()).await;
        pending(read.as_mut()).await;
        pending(last.as_mut()).await;
        commit_group.send(()).unwrap();
        let (first, read, last) = tokio::join!(first, read, last);
        if fail {
            assert!(matches!(first, Err(SparqError::Backend(_))));
            assert!(matches!(read, Err(SparqError::Backend(_))));
            assert!(matches!(last, Err(SparqError::Backend(_))));
            assert!(client.get_meta(CHILD).await.is_err());
        } else {
            first.unwrap();
            assert_eq!(read.unwrap(), meta("first-public"));
            last.unwrap();
        }
        drop(client);
        let key = if fail { "durable-before-public" } else { "last-public" };
        assert_eq!(dir.open().get_meta(CHILD).await.unwrap(), meta(key));
    }
}

#[tokio::test]
async fn subtree_commit_and_refusal_survive_reopen_with_metadata_and_versions() {
    use crate::lws::meta_key;
    use crate::store::history::{HistoryConfig, Subtree, SubtreeOp, TrashFields};
    use bytes::Bytes;
    const ROOT: &str = "https://pod.example/";
    let dir = Directory::empty();
    let open = |blob| {
        CompositeStore::new(dir.open(), blob)
            .with_history(HistoryConfig {
                versions: true,
                trash: true,
                ..Default::default()
            })
            .unwrap()
    };
    let mut store = open(InMemoryBlobStore::new());
    store
        .write(ROOT, Bytes::new(), "text/turtle")
        .await
        .unwrap();
    store
        .create_in_container(ROOT, PARENT, Bytes::new(), "application/lws+json")
        .await
        .unwrap();
    store
        .create_in_container(PARENT, CHILD, Bytes::from_static(b"first"), "text/plain")
        .await
        .unwrap();
    for body in ["middle", "last"] {
        store
            .write(CHILD, Bytes::from_static(body.as_bytes()), "text/plain")
            .await
            .unwrap();
    }
    let original_date = std::time::UNIX_EPOCH + std::time::Duration::from_secs(123);
    for name in [PARENT, CHILD] {
        let mut record = store.sparq.get_meta(name).await.unwrap();
        record.last_modified = Some(original_date);
        store.sparq.put_meta(name, record).await.unwrap();
        store
            .write(
                &meta_key(name),
                Bytes::copy_from_slice(name.as_bytes()),
                "application/json",
            )
            .await
            .unwrap();
    }
    let original = store.versions(Some(CHILD)).await.unwrap();
    assert_eq!(original.len(), 2);
    let keys = store.sparq.referenced_blob_keys().await.unwrap();
    for op in [
        SubtreeOp::Trash,
        SubtreeOp::Restore,
        SubtreeOp::Trash,
        SubtreeOp::Purge,
    ] {
        for fail in [true, false] {
            let tree = if op == SubtreeOp::Trash {
                Subtree::capture(
                    &store,
                    ROOT,
                    &[CHILD.into(), PARENT.into()],
                    TrashFields {
                        original: PARENT.into(),
                        trashed_at: std::time::UNIX_EPOCH,
                        deleted_by: None,
                        deleter_could_read: false,
                        rules: None,
                    },
                )
                .await
                .unwrap()
            } else {
                Subtree::retained(&store, store.trash_entries().await.unwrap().remove(0))
                    .await
                    .unwrap()
            };
            if fail {
                store
                    .sparq
                    .dispatch(|graph| {
                        graph.apply_failure = Some(sparq_engine::ApplyError {
                            applied: false,
                            message: "refuse the subtree transaction".into(),
                        });
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
            let parent_before = store.meta(ROOT).await.unwrap();
            let before = store.sparq.engine_round_trips();
            if op == SubtreeOp::Purge && !fail {
                // Stop at commit, before the caller can start any blob deletion.
                store.sparq.change_subtree(&tree, op).await.unwrap();
            } else {
                let result = store.change_subtree(&tree, op).await;
                assert_eq!(result.is_err(), fail, "{op:?}: {result:?}");
            }
            assert_eq!(store.sparq.engine_round_trips() - before, 1);
            // Reopening rebuilds the name index and would mask a stale move or drop.
            assert_version_index(&store.sparq).await;
            let CompositeStore { sparq, blob, .. } = store;
            drop(sparq);
            store = open(Arc::try_unwrap(blob).ok().unwrap());
            let listing = store.sparq.list_children(ROOT).await.unwrap();
            if fail || op == SubtreeOp::Purge {
                assert_eq!(store.meta(ROOT).await.unwrap(), parent_before);
            }
            let entries = store.trash_entries().await.unwrap();
            if op == SubtreeOp::Purge && !fail {
                assert!(entries.is_empty() && listing.is_empty());
                assert!(store.versions(None).await.unwrap().is_empty());
                let live = store.sparq.referenced_blob_keys().await.unwrap();
                assert_eq!(live.len(), 1);
                let pending = store.sparq.reclaiming().await.unwrap();
                assert_eq!(
                    pending.into_iter().collect::<std::collections::HashSet<_>>(),
                    keys.difference(&live).cloned().collect()
                );
                store.finish_reclaims().await.unwrap();
                assert!(store.sparq.reclaiming().await.unwrap().is_empty());
                assert_eq!(store.blob.usage().unwrap().resource_count, 1);
                continue;
            }
            assert!(store.sparq.reclaiming().await.unwrap().is_empty());
            assert_eq!(store.sparq.referenced_blob_keys().await.unwrap(), keys);
            let live = (op == SubtreeOp::Trash && fail) || (op == SubtreeOp::Restore && !fail);
            let private = format!("{}item", tree.member());
            let (parent, child) = if live {
                assert_eq!(listing, [PARENT]);
                assert!(entries.is_empty());
                assert_eq!(store.versions(None).await.unwrap(), original);
                (PARENT, CHILD)
            } else {
                assert!(listing.is_empty());
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].member, tree.member());
                assert!(store.versions(Some(CHILD)).await.unwrap().is_empty());
                (tree.member(), private.as_str())
            };
            assert_eq!(store.sparq.list_children(parent).await.unwrap(), [child]);
            if op == SubtreeOp::Restore {
                let committed = store
                    .sparq
                    .get_meta(ROOT)
                    .await
                    .unwrap()
                    .last_modified
                    .unwrap();
                assert!(committed > original_date);
                for name in [parent, child] {
                    let date = store.sparq.get_meta(name).await.unwrap().last_modified;
                    assert_eq!(date, Some(if fail { original_date } else { committed }));
                }
            }
            assert_eq!(store.read(child).await.unwrap().body, "last");
            assert_eq!(store.read(&meta_key(child)).await.unwrap().body, CHILD);
            assert_eq!(store.read(&meta_key(parent)).await.unwrap().body, PARENT);
            for key in if live {
                [tree.member(), private.as_str()]
            } else {
                [PARENT, CHILD]
            } {
                assert!(!store.exists(key).await.unwrap());
                assert!(!store.exists(&meta_key(key)).await.unwrap());
                assert!(store.sparq.list_children(key).await.unwrap().is_empty());
            }
            let versions = store.versions(Some(child)).await.unwrap();
            assert_eq!(versions.len(), 2);
            assert_eq!(store.versions(None).await.unwrap(), versions);
            for (v, body) in versions.iter().zip(["first", "middle"]) {
                assert_eq!(v.original, child);
                assert_eq!(store.read(&v.member).await.unwrap().body, body);
            }
        }
    }
}

#[tokio::test]
async fn subtree_parent_date_survives_reopen_at_full_quota() {
    use crate::lws::{self, test_store, Agent, LwsConfig, LwsState, LWS_JSON};
    use crate::store::{history::HistoryConfig, InMemoryStoreLimits};
    use axum::http::{header, Method, StatusCode};
    use bytes::Bytes;

    let dir = Directory::empty();
    let mut cfg = LwsConfig::new("https://pod.example");
    cfg.open = true;
    let open = |blob| {
        CompositeStore::new(dir.open(), blob)
            .with_history(HistoryConfig {
                trash: true,
                ..Default::default()
            })
            .unwrap()
    };
    // The original sidecar fills the byte quota. The ordinary listing
    // touch cannot allocate a new blob to replace it.
    let sidecar = lws::ResourceMeta {
        modified_ms: Some(1),
        ..Default::default()
    };
    let limit = lws::encode_meta(&sidecar).unwrap().len();
    let mut store = open(InMemoryBlobStore::with_limits(InMemoryStoreLimits::new(
        limit, 32,
    )));
    let mut st = LwsState::new(store.clone(), cfg.clone()).await.unwrap();
    let tree = format!("{PARENT}tree/");
    store
        .create_in_container(&cfg.storage(), PARENT, Bytes::new(), LWS_JSON)
        .await
        .unwrap();
    store
        .create_in_container(PARENT, &tree, Bytes::new(), LWS_JSON)
        .await
        .unwrap();
    st.put_resource_meta(PARENT, &sidecar).await.unwrap();
    assert_eq!(store.blob.usage().unwrap().total_bytes, limit);

    for trash in [true, false] {
        let before = test_store::call(&st, "GET", "/c/", None, "").await;
        let date = before.headers()[header::LAST_MODIFIED].to_str().unwrap();
        let get = test_store::request(Method::GET, "/c/", &[("if-modified-since", date)], "");
        let agent = Agent::anonymous();
        assert_eq!(
            lws::resources::handle(&st, &get, &agent).await.status(),
            StatusCode::NOT_MODIFIED
        );
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        if trash {
            let delete =
                test_store::request(Method::DELETE, "/c/tree/", &[("depth", "infinity")], "");
            assert_eq!(
                lws::resources::handle(&st, &delete, &agent).await.status(),
                StatusCode::NO_CONTENT
            );
        } else {
            let entries =
                test_store::body_json(test_store::call(&st, "GET", "/.lws/trash/", None, "").await)
                    .await;
            let restore = serde_json::json!({"restore": entries["items"][0]["id"]}).to_string();
            assert_eq!(
                test_store::call(&st, "POST", "/.lws/trash/", None, &restore)
                    .await
                    .status(),
                StatusCode::CREATED
            );
        }
        assert_eq!(st.resource_meta(PARENT).await.unwrap().modified_ms, Some(1));
        assert_eq!(
            lws::resources::handle(&st, &get, &agent).await.status(),
            StatusCode::OK
        );
        drop(st);
        store.lifecycle().wait_for_release("subtree reopen").await;
        let CompositeStore { sparq, blob, .. } = store;
        drop(sparq);
        store = open(Arc::try_unwrap(blob).ok().unwrap());
        st = LwsState::new(store.clone(), cfg.clone()).await.unwrap();
        let response = lws::resources::handle(&st, &get, &agent).await;
        assert_eq!(response.status(), StatusCode::OK, "trash = {trash}");
        assert_ne!(response.headers()[header::LAST_MODIFIED], date);
        assert_eq!(
            test_store::body_json(response).await["totalItems"],
            usize::from(!trash)
        );
    }
}

/// A saved store with `count` unrelated resource graphs, each naming its own bytes.
pub(super) fn with_unrelated_graphs(count: usize) -> Directory {
    let mut data = String::new();
    for i in 0..count {
        data.push_str(&format!(
            "<{}> <{}> \"unrelated-{i}\" <https://pod.example/other/r{i}> .\n",
            sparql::s_record(),
            sparql::p_blob_key(),
        ));
    }
    Directory::saved(&Graph::load_dataset(&data, "nquads").unwrap())
}

/// The name lookups (`sparq_core::take_named_lookups`) and named-graph forks of one job.
#[cfg(debug_assertions)]
async fn lookups_and_forks<F>(client: &EmbeddedSparqClient, job: F) -> (usize, usize)
where
    F: std::future::Future<Output = ()>,
{
    client
        .dispatch(|_| {
            sparq_core::take_named_lookups();
            NAMED_GRAPH_FORKS.with(|count| count.set(0));
            Ok(())
        })
        .await
        .unwrap();
    job.await;
    client
        .dispatch(|_| {
            Ok((
                sparq_core::take_named_lookups(),
                NAMED_GRAPH_FORKS.with(|count| count.replace(0)),
            ))
        })
        .await
        .unwrap()
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn durable_single_resource_commits_look_up_only_the_graphs_they_name() {
    let mut work = Vec::new();
    for size in [64, 256] {
        let dir = with_unrelated_graphs(size);
        let client = dir.open();
        let existing = format!("https://pod.example/other/r{}", size / 2);
        let fresh = "https://pod.example/other/fresh";
        let update = lookups_and_forks(&client, async {
            client.put_meta(&existing, meta("updated")).await.unwrap();
        })
        .await;
        let create = lookups_and_forks(&client, async {
            client.put_meta(fresh, meta("created")).await.unwrap();
        })
        .await;
        let delete = lookups_and_forks(&client, async {
            client.delete_meta(&existing).await.unwrap();
        })
        .await;
        assert!(update.0 > 0, "the update resolves its graph by name");
        for (lookups, forks) in [update, create, delete] {
            assert!(lookups <= 32, "{lookups} name lookups in a store of {size}");
            assert!(forks <= 1, "{forks} graphs forked in a store of {size}");
        }
        work.push([update, create, delete].map(|(_, forks)| forks));
        drop(client);
        let reopened = dir.open();
        assert_eq!(reopened.get_meta(fresh).await.unwrap(), meta("created"));
        assert!(matches!(
            reopened.get_meta(&existing).await,
            Err(SparqError::NotFound)
        ));
    }
    assert_eq!(work[0], work[1], "forks do not depend on the store size");
}

#[tokio::test]
async fn a_durable_purge_forks_only_its_graphs_and_keeps_referenced_bytes() {
    use crate::store::history::{HistoryConfig, Subtree, SubtreeOp, TrashFields};
    use bytes::Bytes;
    const ROOT: &str = "https://pod.example/";
    const HOLD: &str = "urn:x-sparq-lws:held/purge/hold";
    const SHADOWED: &str = "urn:x-sparq-lws:held/purge/shadowed";
    let open = |dir: &Directory, blob| {
        CompositeStore::new(dir.open(), blob)
            .with_history(HistoryConfig {
                versions: true,
                trash: true,
                ..Default::default()
            })
            .unwrap()
    };
    let mut forks = Vec::new();
    for size in [64, 128] {
        let dir = with_unrelated_graphs(size);
        let store = open(&dir, InMemoryBlobStore::new());
        store
            .write(ROOT, Bytes::new(), "text/turtle")
            .await
            .unwrap();
        store
            .create_in_container(ROOT, PARENT, Bytes::new(), "application/lws+json")
            .await
            .unwrap();
        store
            .create_in_container(PARENT, CHILD, Bytes::from_static(b"first"), "text/plain")
            .await
            .unwrap();
        for body in ["middle", "last"] {
            store
                .write(CHILD, Bytes::from_static(body.as_bytes()), "text/plain")
                .await
                .unwrap();
        }
        let versions = store.versions(Some(CHILD)).await.unwrap();
        let held = [0, 1].map(|i| versions[i].meta.blob_key.clone());
        // One hold names the first version's bytes; the other graph is named twice and only its
        // second slot names the second version's bytes. Neither may be reclaimed.
        let hold = sparql::update_put_meta(HOLD, "text/plain", &held[0], "\"h\"", None).unwrap();
        let shadow =
            sparql::update_put_meta(SHADOWED, "text/plain", "unrelated", "\"s\"", None).unwrap();
        store
            .sparq
            .dispatch(move |graph| {
                commit(graph, &hold, "hold")?;
                commit(graph, &shadow, "shadow")
            })
            .await
            .unwrap();
        let trashed = Subtree::capture(
            &store,
            ROOT,
            &[CHILD.into(), PARENT.into()],
            TrashFields {
                original: PARENT.into(),
                trashed_at: std::time::UNIX_EPOCH,
                deleted_by: None,
                deleter_could_read: false,
                rules: None,
            },
        )
        .await
        .unwrap();
        store
            .change_subtree(&trashed, SubtreeOp::Trash)
            .await
            .unwrap();
        let CompositeStore { sparq, blob, .. } = store;
        drop(sparq);
        let mut dataset = Graph::open(&dir.0).unwrap().fork();
        let second = format!(
            "<{}> <{}> {} .",
            sparql::s_record(),
            sparql::p_blob_key(),
            sparql::literal(&held[1])
        );
        dataset
            .add_named(
                oxrdf::NamedNode::new(SHADOWED).unwrap().into(),
                Graph::load_str(&second, "ntriples").unwrap(),
            )
            .unwrap();
        let dir = Directory::saved(&dataset);
        drop(dataset);
        let store = open(&dir, Arc::try_unwrap(blob).ok().unwrap());
        let keys = store.sparq.referenced_blob_keys().await.unwrap();
        assert!(held.iter().all(|key| keys.contains(key)));
        let tree = Subtree::retained(&store, store.trash_entries().await.unwrap().remove(0))
            .await
            .unwrap();
        store
            .sparq
            .dispatch(|_| {
                NAMED_GRAPH_FORKS.with(|count| count.set(0));
                Ok(())
            })
            .await
            .unwrap();
        // Stop at commit, before the caller starts any blob deletion.
        let retired = store
            .sparq
            .change_subtree(&tree, SubtreeOp::Purge)
            .await
            .unwrap();
        forks.push(
            store
                .sparq
                .dispatch(|_| Ok(NAMED_GRAPH_FORKS.with(|count| count.replace(0))))
                .await
                .unwrap(),
        );
        assert!(
            held.iter().all(|key| retired.contains(key)),
            "the purge retires held bytes too"
        );
        let CompositeStore { sparq, .. } = store;
        drop(sparq);
        let reopened = dir.open();
        let live = reopened.referenced_blob_keys().await.unwrap();
        assert!(held.iter().all(|key| live.contains(key)));
        let pending: std::collections::HashSet<_> =
            reopened.reclaiming().await.unwrap().into_iter().collect();
        assert!(!pending.is_empty());
        assert_eq!(pending, keys.difference(&live).cloned().collect());
    }
    assert!(forks[0] > 0 && forks[0] < 64, "{forks:?}");
    assert_eq!(forks[0], forks[1], "a purge forks only the graphs it names");
}

/// The slot directory of `name` in the store at `dir`, moved out of reach until dropped.
struct Unreachable {
    slot: std::path::PathBuf,
    aside: std::path::PathBuf,
}

impl Unreachable {
    fn new(dir: &Directory, name: &str) -> Self {
        let name = oxrdf::Term::from(oxrdf::NamedNode::new(name).unwrap());
        // No graph was dropped, so a graph's position is its slot.
        let graph = Graph::open(&dir.0).unwrap();
        Self::at(dir, graph.named_graph_index(&name).unwrap())
    }

    fn at(dir: &Directory, slot: usize) -> Self {
        let slot = dir.0.join("named").join(slot.to_string());
        Self {
            aside: dir.0.join("aside"),
            slot,
        }
    }

    fn take_away(&self) {
        std::fs::rename(&self.slot, &self.aside).unwrap();
    }

    fn put_back(&self) {
        std::fs::rename(&self.aside, &self.slot).unwrap();
    }
}

#[tokio::test]
async fn history_fails_only_the_read_when_a_repeated_names_second_slot_is_unavailable() {
    let (dir, _) = duplicate_version_snapshot();
    let c = dir.open();
    let files = Unreachable::at(&dir, 1);
    files.take_away();
    let error = c.versions(Some(CHILD)).await.unwrap_err();
    assert!(
        matches!(error, SparqError::Backend(ref e) if e.contains("could not be opened")),
        "{error:?}"
    );
    assert!(!c.lifecycle().has_stopped());
    files.put_back();
    let versions = c.versions(Some(CHILD)).await.unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions, c.versions(None).await.unwrap());
}

#[tokio::test]
async fn hold_and_purge_propagate_an_unopenable_reference_graph() {
    use crate::store::history::{Subtree, SubtreeOp, TrashFields};

    const ROOT: &str = "https://pod.example/";
    const HOLD: &str = "urn:x-sparq-lws:held/old/";
    const RECORD: &str = "urn:x-sparq-lws:held/old/holder";
    const OTHER: &str = "https://pod.example/other";
    let dir = Directory::empty();
    let tree = {
        let store = CompositeStore::new(dir.open(), InMemoryBlobStore::new());
        let c = &store.sparq;
        c.put_meta(ROOT, meta("root")).await.unwrap();
        c.create_child(ROOT, PARENT, meta("parent")).await.unwrap();
        c.create_child(PARENT, CHILD, meta("child")).await.unwrap();
        let tree = Subtree::capture(
            &store,
            ROOT,
            &[CHILD.into(), PARENT.into()],
            TrashFields {
                original: PARENT.into(),
                trashed_at: std::time::UNIX_EPOCH,
                deleted_by: None,
                deleter_could_read: false,
                rules: None,
            },
        )
        .await
        .unwrap();
        c.change_subtree(&tree, SubtreeOp::Trash).await.unwrap();
        // The held URL has moved, so a hold must search all references.
        c.put_meta(
            HOLD,
            ResourceMeta {
                etag: CHILD.into(),
                ..meta("")
            },
        )
        .await
        .unwrap();
        c.put_meta(OTHER, meta("other")).await.unwrap();
        c.compact().await.unwrap();
        Subtree::retained(&store, c.trash_entries().await.unwrap().remove(0))
            .await
            .unwrap()
    };
    let files = Unreachable::new(&dir, OTHER);
    let c = dir.open();
    files.take_away();
    let hold = c.create_child(HOLD, RECORD, meta("child")).await.unwrap_err();
    let purge = c.change_subtree(&tree, SubtreeOp::Purge).await.unwrap_err();
    let missing_graph = |error: &SparqError, context: &str| {
        matches!(error, SparqError::Backend(e) if e.contains(context) && e.contains("could not be opened"))
    };
    assert!(
        missing_graph(&hold, "blob_referenced") && missing_graph(&purge, "subtree/scope"),
        "hold {hold:?}, purge {purge:?}"
    );
    assert!(matches!(
        c.get_meta(RECORD).await,
        Err(SparqError::NotFound)
    ));
    assert_eq!(c.trash_entries().await.unwrap(), std::slice::from_ref(&tree.entry));
    assert!(c.reclaiming().await.unwrap().is_empty());
    files.put_back();
    c.create_child(HOLD, RECORD, meta("child")).await.unwrap();
    c.change_subtree(&tree, SubtreeOp::Purge).await.unwrap();
    assert_eq!(c.get_meta(RECORD).await.unwrap(), meta("child"));
    assert!(c.trash_entries().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_graph_that_cannot_be_opened_fails_only_the_requests_that_need_it() {
    const OTHER: &str = "https://pod.example/c/other";
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(PARENT, meta("parent")).await.unwrap();
    c.create_child(PARENT, CHILD, meta("child")).await.unwrap();
    c.create_child(PARENT, OTHER, meta("other")).await.unwrap();
    drop(c);

    for (lost, container) in [(CHILD, false), (PARENT, true)] {
        let files = Unreachable::new(&dir, lost);
        let c = dir.open();
        files.take_away();
        let mut errors = vec![
            c.get_meta(lost).await.unwrap_err(),
            c.put_meta(lost, meta("refused")).await.unwrap_err(),
            c.read_plan(lost, &[]).await.map(drop).unwrap_err(),
            // A reclaim must know that no record names the bytes, so it needs every graph.
            c.begin_reclaim("gone").await.map(drop).unwrap_err(),
            c.begin_reclaim_with_appends("gone")
                .await
                .map(drop)
                .unwrap_err(),
        ];
        if container {
            errors.push(c.list_children(PARENT).await.unwrap_err());
            errors.push(c.list_children_within(PARENT, 1 << 20).await.unwrap_err());
            errors.push(
                c.create_child(PARENT, "https://pod.example/c/new", meta("new"))
                    .await
                    .map(drop)
                    .unwrap_err(),
            );
        }
        for error in errors {
            assert!(
                matches!(error, SparqError::Backend(ref e) if e.contains("could not be opened")),
                "{error:?}"
            );
        }
        // The actor goes on serving everything else, and the instance stays ready.
        assert_eq!(c.get_meta(OTHER).await.unwrap(), meta("other"));
        c.put_meta(OTHER, meta("other")).await.unwrap();
        assert!(!c.lifecycle().has_stopped());
        // Once its files are readable again, so is the resource, without a restart.
        files.put_back();
        let expected = if container { "parent" } else { "child" };
        assert_eq!(c.get_meta(lost).await.unwrap(), meta(expected));
        c.put_meta(lost, meta(expected)).await.unwrap();
        assert!(c.begin_reclaim("gone").await.unwrap());
        c.end_reclaim("gone").await.unwrap();
        drop(c);
    }
    let c = dir.open();
    let mut children = c.list_children(PARENT).await.unwrap();
    children.sort();
    assert_eq!(children, [CHILD, OTHER]);
}

/// A compaction closes the slots again while the reference index stays built. The index then
/// cannot be kept right for a change to a graph it cannot read, so it is discarded.
#[tokio::test]
async fn the_reference_index_is_discarded_when_a_changed_graph_cannot_be_opened() {
    let dir = Directory::empty();
    let c = dir.open();
    c.put_meta(PARENT, meta("parent")).await.unwrap();
    c.create_child(PARENT, CHILD, meta("child")).await.unwrap();
    assert!(!c.begin_reclaim(&meta("child").blob_key).await.unwrap());
    c.compact().await.unwrap();
    let child = oxrdf::NamedNode::new_unchecked(CHILD);
    let name = child.clone().into();
    let slot = c
        .dispatch(move |graph| Ok(graph.named_graph_index(&name).unwrap()))
        .await
        .unwrap();
    let files = Unreachable::at(&dir, slot);
    files.take_away();
    let effects = [sparq_engine::UpdateEffect::Drop(
        spargebra::algebra::GraphTarget::NamedNode(child),
    )];
    let changed = c
        .dispatch(move |graph| Ok(graph.blob_references.before(&graph.graph, &effects)))
        .await
        .unwrap();
    assert_eq!(changed, None);
    c.begin_reclaim(&meta("child").blob_key).await.unwrap_err();
    c.dispatch(move |graph| commit(graph, &format!("DROP SILENT GRAPH <{CHILD}>"), "drop"))
        .await
        .unwrap_err();
    assert_eq!(c.get_meta(PARENT).await.unwrap(), meta("parent"));
    files.put_back();
    assert!(!c.begin_reclaim(&meta("child").blob_key).await.unwrap());
    assert!(!c.begin_reclaim(&meta("parent").blob_key).await.unwrap());
}

#[tokio::test]
async fn readiness_fails_once_the_graph_actor_has_stopped() {
    let c = EmbeddedSparqClient::in_memory().unwrap();
    assert_readiness_fails_after(&c, async {
        let error = c
            .dispatch(|_| -> Result<(), SparqError> { panic!("a job panicked") })
            .await
            .unwrap_err();
        assert!(matches!(error, SparqError::Backend(ref e) if e == ACTOR_STOPPED));
    })
    .await;
}

/// A failed directory swap in `save` or `compact` freezes the graph. The actor still answers,
/// but every request then fails until a restart, so the instance is not ready.
#[tokio::test]
async fn readiness_fails_once_the_graph_is_frozen() {
    let c = EmbeddedSparqClient::in_memory().unwrap();
    assert_readiness_fails_after(&c, async {
        c.actor
            .call_barrier(|graph| {
                graph.freeze_for_test("injected swap failure");
                Ok(())
            })
            .await
            .unwrap();
    })
    .await;
    let error = c.get_meta(CHILD).await.unwrap_err();
    assert!(matches!(error, SparqError::Backend(ref e) if e.contains("frozen")));

    let mut frozen = Graph::new();
    frozen.freeze_for_test("frozen before it was served");
    let c = EmbeddedSparqClient::over(frozen).unwrap();
    assert!(c.get_meta(CHILD).await.is_err());
    assert!(c.lifecycle().has_stopped());
}

/// Both probe routes over `c` answer ready, and not ready once `failure` has run.
async fn assert_readiness_fails_after(
    c: &EmbeddedSparqClient,
    failure: impl std::future::Future<Output = ()>,
) {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let store = CompositeStore::new(c.clone(), InMemoryBlobStore::new());
    let lifecycle = Store::lifecycle(&store);
    let mut cfg = crate::lws::LwsConfig::new("http://h");
    cfg.open = true;
    let lws = crate::lws::router(store, cfg).await.unwrap();
    let layered = crate::app::with_overload_layers_over_store(
        lws.clone(),
        crate::app::OverloadConfig::new(8, None),
        Default::default(),
        lifecycle,
    );
    let probe = |app: &axum::Router, path: &'static str| {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        let answer = app.clone().oneshot(request);
        async { answer.await.unwrap().status() }
    };
    for app in [&lws, &layered] {
        assert_eq!(probe(app, "/readyz").await, StatusCode::OK);
    }
    failure.await;
    for app in [&lws, &layered] {
        assert_eq!(probe(app, "/readyz").await, StatusCode::SERVICE_UNAVAILABLE);
        // The process is up: it is not for the liveness probe to say it cannot serve.
        assert_eq!(probe(app, "/livez").await, StatusCode::OK);
    }
}

/// A document and its rules go, move and come back in one journal commit: refused or interrupted,
/// a reopened index has both in one place or both in the other.
#[tokio::test]
async fn rules_commit_with_their_document() {
    use crate::store::history::{TrashFields, TRASH};
    let rules = format!("{CHILD}.acl");
    let member = format!("{TRASH}0123456789abcdef0123456789abcdef");
    let kept = format!("{member}.acl");
    for operation in ["delete", "trash", "restore", "purge"] {
        for failure in [None, Some(false), Some(true)] {
            let dir = Directory::empty();
            let c = dir.open();
            c.put_meta(PARENT, meta("parent")).await.unwrap();
            c.create_child(PARENT, CHILD, meta("body")).await.unwrap();
            c.put_meta(&rules, meta("rules")).await.unwrap();
            let fields = TrashFields {
                original: CHILD.into(),
                trashed_at: std::time::UNIX_EPOCH,
                deleted_by: None,
                deleter_could_read: true,
                rules: Some(rules.clone()),
            };
            let mut before = vec![CHILD.to_string(), rules.clone()];
            if matches!(operation, "restore" | "purge") {
                c.move_to_trash(CHILD, Some(PARENT), &member, fields.clone())
                    .await
                    .unwrap();
                before = vec![member.clone(), kept.clone()];
            }
            c.dispatch(move |g| {
                COMMITS.with(|count| count.set(0));
                g.apply_failure = failure.map(|applied| sparq_engine::ApplyError {
                    applied,
                    message: "injected".into(),
                });
                Ok(())
            })
            .await
            .unwrap();
            let result = match operation {
                "delete" => c
                    .delete_with_rules(CHILD, Some(PARENT), &rules)
                    .await
                    .map(|r| {
                        assert_eq!(
                            r,
                            (DeleteOutcome::Deleted, vec!["body".into(), "rules".into()])
                        )
                    }),
                "trash" => c.move_to_trash(CHILD, Some(PARENT), &member, fields).await,
                "restore" => c.restore_from_trash(&member, CHILD, PARENT).await,
                _ => c.delete_with_rules(&member, None, &kept).await.map(|_| ()),
            };
            assert_eq!(result.is_ok(), failure.is_none(), "{operation}: {result:?}");
            if failure.is_none() {
                let commits = c.dispatch(|_| Ok(COMMITS.with(|count| count.get())));
                assert_eq!(commits.await.unwrap(), 1, "{operation}");
            }
            drop(c);
            let c = dir.open();
            let mut there = Vec::new();
            for iri in [CHILD, &rules, &member, &kept] {
                if c.exists(iri).await.unwrap() {
                    there.push(iri.to_string());
                }
            }
            let after: Vec<String> = match (operation, failure) {
                (_, Some(_)) => before,
                ("trash", _) => vec![member.clone(), kept.clone()],
                ("restore", _) => vec![CHILD.into(), rules.clone()],
                _ => Vec::new(),
            };
            assert_eq!(there, after, "{operation} {failure:?}");
            let contained = c.list_children(PARENT).await.unwrap() == [CHILD];
            assert_eq!(
                contained,
                there.iter().any(|iri| iri == CHILD),
                "{operation}"
            );
        }
    }
}

#[tokio::test]
async fn delete_with_rules_changes_nothing_when_absent_or_not_empty() {
    let dir = Directory::empty();
    let c = dir.open();
    let rules = format!("{PARENT}.acl");
    c.put_meta(&rules, meta("rules")).await.unwrap();
    let delete = || c.delete_with_rules(PARENT, None, &rules);
    assert_eq!(delete().await.unwrap(), (DeleteOutcome::NotFound, vec![]));
    c.put_meta(PARENT, meta("parent")).await.unwrap();
    c.create_child(PARENT, CHILD, meta("body")).await.unwrap();
    assert_eq!(delete().await.unwrap(), (DeleteOutcome::NotEmpty, vec![]));
    assert!(c.exists(&rules).await.unwrap() && c.exists(PARENT).await.unwrap());
    c.delete_resource(CHILD, Some(PARENT)).await.unwrap();
    assert_eq!(delete().await.unwrap().0, DeleteOutcome::Deleted);
    assert!(!c.exists(&rules).await.unwrap() && !c.exists(PARENT).await.unwrap());
}

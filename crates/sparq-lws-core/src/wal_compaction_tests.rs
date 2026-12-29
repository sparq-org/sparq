//! A serving index folds the logs of its graphs one at a time, and goes on serving.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bytes::Bytes;
use sparq_core::Graph;
use sparq_lws_core::drain::Drain;
use sparq_lws_core::error::ServerError;
use sparq_lws_core::store::{CompositeStore, Store};

use super::super::tests::embedded::{boot, logs, run_alone, ALONE, CHILD, FORMAT};
use super::super::tests::{config, Directory};
use super::super::{StorageShutdown, ENV_DATA_DIR, ENV_WAL_BYTES};
use super::*;

fn iri(value: impl std::fmt::Display) -> oxrdf::Term {
    oxrdf::NamedNode::new(format!("urn:{value}"))
        .unwrap()
        .into()
}

/// Logs a triple of `bytes` bytes in each graph with a size above zero; graph `i` has slot `i`.
fn write_logs(graph: &mut Graph, sizes: &[usize]) {
    for (i, &bytes) in sizes.iter().enumerate() {
        let at = graph.ensure_named(&iri(i)).unwrap();
        if bytes > 0 {
            let value = oxrdf::Literal::new_simple_literal("x".repeat(bytes));
            graph
                .apply_delta_to_named(at, &[[iri("s"), iri("p"), value.into()]], &[])
                .unwrap();
        }
    }
}

/// A data directory with an index of [`write_logs`].
fn data_dir(sizes: &[usize]) -> Directory {
    let dir = Directory::new();
    fs::write(dir.0.join("format.json"), FORMAT).unwrap();
    let mut graph = Graph::open_or_create(&index(&dir), &Graph::new()).unwrap();
    write_logs(&mut graph, sizes);
    graph.close().unwrap();
    dir
}

fn index(dir: &Directory) -> PathBuf {
    dir.0.join("index")
}

fn log(dir: &Directory, slot: usize) -> u64 {
    fs::metadata(index(dir).join(format!("named/{slot}/wal.log"))).map_or(0, |log| log.len())
}

/// How many of the graphs in the first `count` slots have a log.
fn logged(dir: &Directory, count: usize) -> usize {
    (0..count).filter(|&slot| log(dir, slot) > 0).count()
}

fn pending(dir: &Directory) -> u64 {
    let logs = logs(&index(dir)).into_iter();
    logs.map(|log| fs::metadata(log).unwrap().len()).sum()
}

/// The index can be opened, and holds what [`write_logs`] wrote.
fn assert_contents(dir: &Directory, sizes: &[usize]) {
    let graph = Graph::open(&index(dir)).unwrap();
    for (i, &bytes) in sizes.iter().enumerate() {
        let graph = graph.try_named_graph(&iri(i)).unwrap().unwrap();
        assert_eq!(graph.len(), usize::from(bytes > 0), "graph {i}");
    }
}

#[test]
fn logs_are_folded_from_256_mib_unless_the_operator_says_otherwise() {
    let threshold = |values: &[(&str, &str)]| config(values).map(|config| config.wal_bytes);
    assert_eq!(threshold(&[]).unwrap(), Some(256 * 1024 * 1024));
    assert_eq!(threshold(&[(ENV_WAL_BYTES, "0")]).unwrap(), None);
    assert_eq!(threshold(&[(ENV_WAL_BYTES, " 5000 ")]).unwrap(), Some(5000));
    for invalid in ["", "1.5", "-1", "256MiB", "18446744073709551616"] {
        let refused = threshold(&[(ENV_WAL_BYTES, invalid)]).unwrap_err();
        assert!(refused.to_string().contains(ENV_WAL_BYTES), "{refused}");
    }
}

#[test]
fn only_logs_worth_a_fold_count_and_the_largest_comes_first() {
    let dir = Directory::new();
    let log = |graph: &str, bytes: usize| {
        let graph = dir.0.join(graph);
        fs::create_dir_all(&graph).unwrap();
        fs::write(graph.join("wal.log"), vec![0; bytes]).unwrap();
    };
    assert_eq!(Logs::read(&dir.0).unwrap(), Logs::default());
    log("", 4095);
    log("named/0", 4095);
    log("named/1", 4096);
    log("named/12", 9000);
    log("named/7", 5000);
    // Not slots: a swap's staging, and what else may be there.
    log("named/7.compact-new", 9000);
    log("named/other", 9000);
    fs::write(dir.0.join("named/7.compact-old.lock"), b"").unwrap();
    fs::create_dir(dir.0.join("named/8")).unwrap();
    let mut expected = Logs {
        root: 0,
        named: vec![(9000, 12), (5000, 7), (4096, 1)],
    };
    assert_eq!(Logs::read(&dir.0).unwrap(), expected);
    assert_eq!(expected.total(), 18_096);
    log("", 4096);
    expected.root = 4096;
    assert_eq!(Logs::read(&dir.0).unwrap(), expected);
    assert_eq!(expected.total(), 22_192);
}

#[test]
fn what_vanishes_during_a_walk_counts_as_nothing() {
    let dir = Directory::new();
    let gone = dir.0.join("gone");
    assert_eq!(Logs::read(&gone).unwrap(), Logs::default());
    assert_eq!(tree_bytes(&gone).unwrap(), 0);
    // Another error still ends the walk.
    let file = dir.0.join("file");
    fs::write(&file, b"x").unwrap();
    assert!(Logs::read(&file).is_err());
    assert!(tree_bytes(&file).is_err());
    // Graph directories come and go while the walk runs.
    let named = dir.0.join("index/named");
    fs::create_dir_all(named.join("40")).unwrap();
    fs::write(named.join("40/wal.log"), [0; 5000]).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                for i in 0..32 {
                    fs::create_dir(named.join(i.to_string())).unwrap();
                    fs::write(named.join(format!("{i}/wal.log")), b"x").unwrap();
                }
                for i in 0..32 {
                    fs::remove_dir_all(named.join(i.to_string())).unwrap();
                }
            }
        });
        let index = dir.0.join("index");
        let walks: Vec<_> = (0..500)
            .map(|_| (Logs::read(&index), tree_bytes(&index)))
            .collect();
        done.store(true, Ordering::SeqCst);
        for (logs, bytes) in walks {
            assert_eq!(logs.unwrap().named, [(5000, 40)]);
            assert!(bytes.unwrap() >= 5000);
        }
    });
}

/// Folds `sizes`, a log per slot, in a round where `result` decides about each slot. Returns
/// the slots in the order they were asked for.
async fn round(
    root: u64,
    sizes: &[u64],
    threshold: u64,
    result: impl Fn(u32) -> Result<bool, Kept>,
) -> (Vec<u32>, Round) {
    let mut named: Vec<_> = sizes.iter().copied().zip(0..).collect();
    named.sort_unstable_by(|a, b| b.cmp(a));
    let asked = RefCell::new(Vec::new());
    let round = Round::run(&Logs { root, named }, threshold, |slot| {
        asked.borrow_mut().push(slot);
        std::future::ready(result(slot))
    })
    .await;
    (asked.into_inner(), round)
}

fn kept(reason: &str) -> Result<bool, Kept> {
    Err(Kept {
        reason: reason.into(),
        stopped: reason == "stopped",
    })
}

#[tokio::test(start_paused = true)]
async fn a_round_folds_the_largest_logs_until_under_half_the_threshold_is_left() {
    let sizes = [10, 50, 5, 30, 20];
    for (root, threshold, expected) in [
        (0, 115, &[1, 3][..]),    // 35 left
        (0, 70, &[1, 3, 4]),      // 35 is half of it, not under: 15 left
        (0, 1, &[1, 3, 4, 0, 2]), // nothing left
        (40, 115, &[1, 3, 4]),    // the default graph's log stays, and counts
        (60, 115, &[1, 3, 4, 0, 2]),
    ] {
        let (asked, done) = round(root, &sizes, threshold, |_| Ok(true)).await;
        assert_eq!(asked, expected, "{root} and {threshold}");
        assert_eq!(done.folded, expected.len());
        assert_eq!(done.outcome(None), Ok(()));
    }
    // A graph dropped since the walk has no log left either.
    let (asked, done) = round(0, &sizes, 115, |slot| Ok(slot != 1)).await;
    assert_eq!((asked, done.folded), (vec![1, 3], 1));
}

#[tokio::test(start_paused = true)]
async fn a_graph_that_keeps_its_log_does_not_hold_up_the_others() {
    let sizes = [10, 50, 5, 30, 20];
    // The 50 bytes stay, so more of the others go.
    let result = |slot| match slot {
        1 => kept("no"),
        _ => Ok(true),
    };
    let (asked, done) = round(0, &sizes, 115, result).await;
    assert_eq!((asked, done.folded), (vec![1, 3, 4, 0], 3));
    let warning = done.outcome(None).unwrap_err();
    assert_eq!(
        warning,
        "incomplete: 1 graph(s) kept their logs: named/1: no"
    );
    // Each is named once, and not all of them.
    let (asked, done) = round(0, &sizes, 115, |_| kept("no")).await;
    assert_eq!((asked, done.folded), (vec![1, 3, 4, 0, 2], 0));
    let warning = done.outcome(Some(7)).unwrap_err();
    assert!(
        warning.contains(
            "5 graph(s) kept their logs: named/1: no; named/3: no; named/4: no; and 2 more"
        ),
        "{warning}"
    );
    assert!(
        warning.contains("the default graph's log of 7 bytes"),
        "{warning}"
    );
    // Once the index serves nothing more there is no point in going on.
    let (asked, done) = round(0, &sizes, 115, |_| kept("stopped")).await;
    assert_eq!(asked, [1]);
    assert!(done.outcome(None).unwrap_err().contains("stopped"));
}

#[tokio::test(start_paused = true)]
async fn the_index_is_left_to_requests_four_times_as_long_as_each_fold_took() {
    let took = [10, 100, 1, 1000];
    let logs = Logs {
        root: 0,
        named: (0..4).map(|slot| (1, slot)).collect(),
    };
    let begun = Instant::now();
    let starts = RefCell::new(Vec::new());
    let done = Round::run(&logs, 1, |slot| {
        starts.borrow_mut().push(begun.elapsed().as_millis());
        async move {
            tokio::time::sleep(Duration::from_millis(took[slot as usize])).await;
            match slot {
                1 => kept("a failed fold kept requests waiting too"),
                _ => Ok(true),
            }
        }
    })
    .await;
    assert_eq!(done.folded, 3);
    assert_eq!(starts.into_inner(), [0, 50, 550, 555]);
    assert_eq!(
        begun.elapsed().as_millis(),
        1555,
        "no pause after the last one"
    );
}

#[tokio::test(start_paused = true)]
async fn checks_back_off_after_failures_in_a_row_and_recover() {
    let started = Instant::now();
    let mut checks = Vec::new();
    let checking = repeat(|| {
        checks.push(started.elapsed().as_secs() / 60);
        // Fail seven times, succeed, then fail once more.
        let outcome = match checks.len() {
            8 => Ok(()),
            _ => Err("failed: injected".to_owned()),
        };
        std::future::ready(outcome)
    });
    let _ = tokio::time::timeout(Duration::from_secs(245 * 60), checking).await;
    assert_eq!(
        checks,
        [1, 3, 7, 15, 31, 63, 123, 183, 184, 186, 190, 198, 214]
    );
}

#[tokio::test]
async fn a_check_folds_the_largest_logs_of_the_index() {
    let sizes = [20_000, 60_000, 40_000, 100, 8_000];
    let dir = data_dir(&sizes);
    let (client, _blobs) = boot(&dir.config()).await.unwrap();
    let total = Logs::read(&index(&dir)).unwrap().total();
    assert!(total > 128_000);
    let trips = client.engine_round_trips();
    check(&client, &index(&dir), total + 1, |_| Some(0))
        .await
        .unwrap();
    assert_eq!(logged(&dir, 5), 5, "under the threshold");
    check(&client, &index(&dir), total, available)
        .await
        .unwrap();
    let left: Vec<_> = (0..5).filter(|&slot| log(&dir, slot) > 0).collect();
    assert_eq!(left, [0, 3, 4]);
    check(&client, &index(&dir), 1, available).await.unwrap();
    assert!(
        log(&dir, 3) > 0 && logged(&dir, 5) == 1,
        "a small log stays"
    );
    assert_eq!(
        client.engine_round_trips(),
        trips,
        "maintenance is not a request"
    );
    drop((client, _blobs));
    assert_contents(&dir, &sizes);
}

/// The default graph's log can only be folded with the whole index.
#[tokio::test]
async fn the_default_graphs_log_waits_for_the_shutdown() {
    let dir = data_dir(&[8_000, 8_000]);
    let mut graph = Graph::open(&index(&dir)).unwrap();
    let value = oxrdf::Literal::new_simple_literal("x".repeat(9_000));
    graph
        .apply_delta(&[[iri("s"), iri("p"), value.into()]], &[])
        .unwrap();
    graph.close().unwrap();
    let root = fs::metadata(index(&dir).join("wal.log")).unwrap().len();
    let (client, _blobs) = boot(&dir.config()).await.unwrap();
    // It counts, but is no reason to warn while the others can make up for it.
    check(&client, &index(&dir), root + 10_000, available)
        .await
        .unwrap();
    assert!(logged(&dir, 2) < 2);
    let warning = check(&client, &index(&dir), root, available)
        .await
        .unwrap_err();
    assert!(
        warning.contains(&format!("log of {root} bytes")),
        "{warning}"
    );
    assert_eq!(logged(&dir, 2), 0);
    assert_eq!(
        fs::metadata(index(&dir).join("wal.log")).unwrap().len(),
        root
    );
}

#[tokio::test]
async fn requests_are_answered_between_the_folds_of_a_round() {
    const GRAPHS: usize = 24;
    let dir = data_dir(&[8_000; GRAPHS]);
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    let store = CompositeStore::new(client.clone(), blobs);
    let index = index(&dir);
    let ended = AtomicBool::new(false);
    let folding = async {
        check(&client, &index, 1, available).await.unwrap();
        ended.store(true, Ordering::SeqCst);
    };
    let requests = async {
        let mut during = 0;
        for i in 0.. {
            let body = format!("body {i}");
            store
                .write(CHILD, Bytes::from(body.clone()), "text/plain")
                .await
                .unwrap();
            assert_eq!(store.read(CHILD).await.unwrap().body, body);
            if ended.load(Ordering::SeqCst) {
                break;
            }
            // Between the first fold and the last.
            during += usize::from((1..GRAPHS).contains(&logged(&dir, GRAPHS)));
        }
        during
    };
    let ((), during) = tokio::join!(folding, requests);
    assert_eq!(logged(&dir, GRAPHS), 0);
    assert!(during > 0, "every request waited for the whole round");
}

#[tokio::test]
async fn a_graph_without_room_for_its_copy_keeps_its_log() {
    static FREE: AtomicU64 = AtomicU64::new(0);
    let free = |_: &Path| Some(FREE.load(Ordering::SeqCst));
    let sizes = [8_000, 300_000, 8_000];
    let dir = data_dir(&sizes);
    let index = index(&dir);
    let (client, _blobs) = boot(&dir.config()).await.unwrap();
    assert!(available(&index).is_some_and(|free| free > 0));
    let size = tree_bytes(&index.join("named/1")).unwrap();
    assert!(size >= 300_000);
    let needed = size + size / 4 + 64 * 1024 * 1024;
    FREE.store(needed - 1, Ordering::SeqCst);
    let warning = check(&client, &index, 1, free).await.unwrap_err();
    assert!(
        warning.contains(&format!("named/1: its copy needs {needed} bytes")),
        "{warning}"
    );
    assert_eq!(
        (logged(&dir, 3), log(&dir, 1) > 0),
        (1, true),
        "the others were folded"
    );
    FREE.store(needed, Ordering::SeqCst);
    check(&client, &index, 1, free).await.unwrap();
    assert_eq!(logged(&dir, 3), 0);
    drop((client, _blobs));
    // Where the platform cannot say what is free, a fold is tried.
    write_logs(&mut Graph::open(&index).unwrap(), &[9_000]);
    let (client, _blobs) = boot(&dir.config()).await.unwrap();
    check(&client, &index, 1, |_| None).await.unwrap();
    assert_eq!(logged(&dir, 3), 0);
}

#[tokio::test]
async fn a_graph_that_cannot_be_folded_keeps_its_log_and_goes_on() {
    let sizes = [8_000, 9_000, 8_000];
    let dir = data_dir(&sizes);
    let index = index(&dir);
    // Something the store did not make is in the way of the swap.
    let foreign = index.join("named/1.compact-new");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("keep"), b"me").unwrap();
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    let warning = check(&client, &index, 1, available).await.unwrap_err();
    assert!(
        warning.contains("1 graph(s) kept their logs: named/1: "),
        "{warning}"
    );
    assert_eq!(
        (logged(&dir, 3), log(&dir, 1) > 0),
        (1, true),
        "the others were folded"
    );
    assert_eq!(fs::read(foreign.join("keep")).unwrap(), b"me");
    let store = CompositeStore::new(client.clone(), blobs);
    store
        .write(CHILD, Bytes::from_static(b"body"), "text/plain")
        .await
        .unwrap();
    fs::remove_dir_all(&foreign).unwrap();
    check(&client, &index, 1, available).await.unwrap();
    assert_eq!(logged(&dir, 3), 0);
    drop((store, client));
    assert_contents(&dir, &sizes);
}

#[tokio::test]
async fn a_frozen_index_ends_the_round() {
    let dir = data_dir(&[8_000; 3]);
    let mut graph = Graph::open(&index(&dir)).unwrap();
    graph.freeze_for_test("frozen for this test");
    let client = EmbeddedSparqClient::over(graph).unwrap();
    let warning = check(&client, &index(&dir), 1, available)
        .await
        .unwrap_err();
    assert!(warning.contains("1 graph(s) kept their logs"), "{warning}");
    assert!(warning.contains("frozen for this test"), "{warning}");
    assert_eq!(logged(&dir, 3), 3);
}

/// Run in a second process under a file size limit, so that the copy a fold writes fails
/// part-way with a real I/O error.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_fold_frees_its_copy_and_the_server_keeps_working() {
    const NAME: &str = "a_failed_fold_frees_its_copy_and_the_server_keeps_working";
    if let Some(data) = std::env::var_os(ALONE).map(PathBuf::from) {
        let index = data.join("index");
        let cfg = config(&[(ENV_DATA_DIR, data.to_str().unwrap())]).unwrap();
        let (client, blobs) = boot(&cfg).await.unwrap();
        let store = CompositeStore::new(client.clone(), blobs);
        for body in ["first", "second"] {
            store
                .write(CHILD, Bytes::from_static(body.as_bytes()), "text/plain")
                .await
                .unwrap();
            let failed = check(&client, &index, 1, available).await.unwrap_err();
            assert!(
                failed.contains("1 graph(s) kept their logs: named/0: "),
                "{failed}"
            );
            assert!(!index.join("named/0.compact-new").exists());
            assert_eq!(store.read(CHILD).await.unwrap().body, body);
        }
        return;
    }
    let dir = Directory::new();
    fs::write(dir.0.join("format.json"), FORMAT).unwrap();
    let triples: String = (0..20_000)
        .map(|i| format!("<urn:subject:{i:040}> <urn:p> <urn:object:{i:040}> <urn:0> .\n"))
        .collect();
    Graph::load_dataset(&triples, "nquads")
        .unwrap()
        .save(&index(&dir))
        .unwrap();
    write_logs(&mut Graph::open(&index(&dir)).unwrap(), &[9_000, 8_000]);
    let mut command = std::process::Command::new("sh");
    command
        .args(["-c", "trap '' XFSZ; ulimit -f 256 && exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap());
    run_alone(command, module_path!(), NAME, &dir.0);
    assert_eq!(
        (logged(&dir, 2), log(&dir, 0) > 0),
        (1, true),
        "the other was folded"
    );
    // Without the limit the same graph is folded and holds everything.
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    check(&client, &index(&dir), 1, available).await.unwrap();
    assert_eq!(logged(&dir, 2), 0);
    let store = CompositeStore::new(client, blobs);
    assert_eq!(store.read(CHILD).await.unwrap().body, "second");
    drop(store);
    let graph = Graph::open(&index(&dir)).unwrap();
    assert_eq!(
        graph.try_named_graph(&iri(0)).unwrap().unwrap().len(),
        20_001
    );
}

/// The slots were read before the round. By the time a graph's turn comes it may have been
/// written, deleted, or deleted and made anew.
#[tokio::test]
async fn a_graph_changed_after_the_walk_keeps_its_latest_state() {
    let dir = Directory::new();
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    let store = CompositeStore::new(client.clone(), blobs);
    let resources = ["written", "deleted", "renewed"].map(|name| format!("{CHILD}/{name}"));
    let [written, deleted, renewed] = &resources;
    let write = |iri: String, body: &'static str| {
        let store = &store;
        async move {
            store
                .write(&iri, Bytes::from_static(body.as_bytes()), "text/plain")
                .await
                .unwrap()
        }
    };
    for iri in &resources {
        for _ in 0..12 {
            write(iri.clone(), "old").await;
        }
    }
    let logs = Logs::read(&index(&dir)).unwrap();
    assert!(logs.named.len() >= 3, "{logs:?}");
    let changed = AtomicBool::new(false);
    let round = Round::run(&logs, 1, |slot| {
        let first = !changed.swap(true, Ordering::SeqCst);
        let (client, store, write) = (&client, &store, &write);
        async move {
            if first {
                write(written.clone(), "new").await;
                store.delete(deleted, None).await.unwrap();
                store.delete(renewed, None).await.unwrap();
                write(renewed.clone(), "again").await;
            }
            client.compact_graph(slot).await.map_err(|error| Kept {
                reason: error.to_string(),
                stopped: true,
            })
        }
    })
    .await;
    assert_eq!(round.outcome(None), Ok(()));
    drop((store, client));
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    let store = CompositeStore::new(client, blobs);
    assert_eq!(store.read(written).await.unwrap().body, "new");
    assert!(matches!(
        store.read(deleted).await,
        Err(ServerError::NotFound)
    ));
    assert_eq!(store.read(renewed).await.unwrap().body, "again");
}

/// Serves the index of `dir` from `threshold` on: once `serving` ends, it shuts down.
async fn serve(
    dir: &Path,
    threshold: &str,
    client: &EmbeddedSparqClient,
    serving: impl Future<Output = ()>,
) {
    let cfg = config(&[
        (ENV_DATA_DIR, dir.to_str().unwrap()),
        (ENV_WAL_BYTES, threshold),
    ])
    .unwrap();
    let mut shutdown = StorageShutdown::default();
    shutdown.retain(&cfg, client);
    let serving = async {
        serving.await;
        Ok(())
    };
    shutdown
        .run(&Drain::new(None).unwrap(), serving, std::future::pending())
        .await
        .unwrap();
}

/// Lets the clock reach the first check, then run in real time again.
async fn reach_the_first_check() {
    tokio::task::yield_now().await;
    tokio::time::advance(CHECK_INTERVAL + Duration::from_secs(1)).await;
    tokio::time::resume();
}

/// Waits until `done`, asked for up to 20 seconds.
async fn wait_until(done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
}

/// How often `log` says that a round started, that one is complete, and that one went wrong.
fn round_lines(log: &str) -> [usize; 3] {
    [
        "WAL compaction started: ",
        "WAL compaction complete: ",
        "WARNING: WAL compaction",
    ]
    .map(|line| log.matches(line).count())
}

#[tokio::test]
async fn a_running_server_folds_its_logs_and_says_so_in_two_lines() {
    const NAME: &str = "a_running_server_folds_its_logs_and_says_so_in_two_lines";
    let sizes = [8_000; 5];
    let Some(data) = std::env::var_os(ALONE).map(PathBuf::from) else {
        let dir = data_dir(&sizes);
        let total = Logs::read(&index(&dir)).unwrap().total();
        let command = std::process::Command::new(std::env::current_exe().unwrap());
        let log = run_alone(command, module_path!(), NAME, &dir.0);
        assert_eq!(round_lines(&log), [1, 1, 0], "{log}");
        assert!(
            log.contains(&format!("started: 5 graph(s), {total} bytes of logs")),
            "{log}"
        );
        assert!(log.contains("complete: folded 3 graph(s) in "), "{log}");
        assert_contents(&dir, &sizes);
        return;
    };
    let dir = std::mem::ManuallyDrop::new(Directory(data));
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    let store = CompositeStore::new(client.clone(), blobs);
    let threshold = Logs::read(&index(&dir)).unwrap().total().to_string();
    tokio::time::pause();
    serve(&dir.0, &threshold, &client, async {
        reach_the_first_check().await;
        wait_until(|| logged(&dir, 5) == 2).await;
        store
            .write(CHILD, Bytes::from_static(b"after"), "text/plain")
            .await
            .unwrap();
        // The round ends at once here, having nothing more to fold.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(logged(&dir, 5), 2);
    })
    .await;
    assert_eq!(pending(&dir), 0, "the shutdown folds the rest");
    drop((store, client));
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    let store = CompositeStore::new(client, blobs);
    assert_eq!(store.read(CHILD).await.unwrap().body, "after");
}

#[tokio::test]
async fn a_drain_ends_the_round_and_the_shutdown_empties_every_log() {
    const NAME: &str = "a_drain_ends_the_round_and_the_shutdown_empties_every_log";
    let sizes = [8_000; 100];
    let Some(data) = std::env::var_os(ALONE).map(PathBuf::from) else {
        let dir = data_dir(&sizes);
        let command = std::process::Command::new(std::env::current_exe().unwrap());
        let log = run_alone(command, module_path!(), NAME, &dir.0);
        assert_eq!(round_lines(&log), [1, 0, 0], "{log}");
        assert_contents(&dir, &sizes);
        return;
    };
    let dir = std::mem::ManuallyDrop::new(Directory(data));
    let (client, _blobs) = boot(&dir.config()).await.unwrap();
    tokio::time::pause();
    serve(&dir.0, "1", &client, async {
        reach_the_first_check().await;
        wait_until(|| logged(&dir, 100) < 100).await;
        assert!(logged(&dir, 100) > 0, "the round is over already");
    })
    .await;
    assert_eq!(pending(&dir), 0);
}

#[tokio::test]
async fn a_threshold_of_zero_leaves_every_log_to_the_shutdown() {
    let sizes = [8_000; 3];
    let dir = data_dir(&sizes);
    let (client, blobs) = boot(&dir.config()).await.unwrap();
    let store = CompositeStore::new(client.clone(), blobs);
    let before = pending(&dir);
    tokio::time::pause();
    serve(&dir.0, "0", &client, async {
        tokio::time::sleep(CHECK_INTERVAL * 5).await;
        tokio::time::resume();
        // A fold already begun would end before this read.
        assert!(matches!(
            store.read(CHILD).await,
            Err(ServerError::NotFound)
        ));
        assert_eq!(pending(&dir), before);
    })
    .await;
    assert_eq!(pending(&dir), 0);
    drop((store, client));
    assert_contents(&dir, &sizes);
}

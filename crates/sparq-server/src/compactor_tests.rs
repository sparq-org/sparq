use std::path::Path;
use std::sync::atomic::AtomicUsize;

use sparq_core::Graph;

use super::*;
use crate::http::{AppState, ServerConfig};

/// A directory of its own for each test, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sparq-compactor-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn store(&self) -> PathBuf {
        self.0.join("store")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server that never serves a store from its files.
fn server(dir: &Path, compact_bytes: u64) -> AppState {
    server_in_files(dir, compact_bytes, u64::MAX)
}

fn server_in_files(dir: &Path, compact_bytes: u64, in_files: u64) -> AppState {
    let config = ServerConfig {
        persist_dir: Some(dir.to_owned()),
        persist_compact_bytes: compact_bytes,
        persist_in_files_bytes: in_files,
        ..ServerConfig::default()
    };
    // The last server may be writing a base, which holds locks until it is done.
    let started = Instant::now();
    loop {
        match AppState::try_with_config(Graph::load_str("", "turtle").unwrap(), config.clone()) {
            Ok(state) => return state,
            Err(e) => assert!(started.elapsed() < Duration::from_secs(60), "{e}"),
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Adds triple `n`, every third one to a named graph.
fn insert(state: &AppState, n: usize) {
    state.apply_update(&format!("INSERT DATA {{ {} }}", data(n))).unwrap();
}

fn data(n: usize) -> String {
    let triple = format!("<http://e/s{n}> <http://e/p> \"value {n}\"");
    if n.is_multiple_of(3) { format!("GRAPH <http://e/g{}> {{ {triple} }}", n % 5) } else { triple }
}

/// The values that the server has, sorted.
fn values(state: &AppState) -> Vec<String> {
    let q = "SELECT ?o { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }";
    let rows = sparq_engine::query(state.current().snapshot(), q).unwrap().rows;
    let mut values: Vec<_> = rows.iter().map(|row| format!("{:?}", row[0])).collect();
    values.sort();
    values
}

fn size(dir: &Path) -> Option<StoreSize> {
    // For a moment, a compaction leaves no directory.
    StoreSize::of(dir).ok()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(60), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(not(windows))]
#[test]
fn the_server_compacts_while_it_takes_updates() {
    let scratch = Scratch::new("updates");
    let dir = scratch.store();
    let state = server(&dir, 1);
    let (mut last, mut compactions) = (0, 0);
    let started = Instant::now();
    for n in 0.. {
        assert!(started.elapsed() < Duration::from_secs(60), "{compactions} compactions");
        insert(&state, n);
        if n % 7 == 3 {
            state.apply_update(&format!("DELETE DATA {{ {} }}", data(n / 2))).unwrap();
        }
        let logs = size(&dir).map_or(last, |size| size.logs);
        compactions += usize::from(logs < last);
        last = logs;
        if compactions == 5 {
            break;
        }
    }
    let expected = values(&state);
    assert!(expected.len() > 5);
    drop(state);
    assert_eq!(values(&server(&dir, 0)), expected);
}

#[cfg(not(windows))]
#[test]
fn the_last_commit_is_compacted_too() {
    let scratch = Scratch::new("idle");
    let dir = scratch.store();
    // Long enough for a quarter of the base.
    let insert = |state: &AppState, c: &str| {
        let value = c.repeat(50_000);
        state.apply_update(&format!("INSERT DATA {{ <http://e/s> <http://e/p> \"{value}\" }}")).unwrap();
    };
    let compacted = || size(&dir).is_some_and(|size| size.logs == 0);
    let state = server(&dir, 1);
    insert(&state, "a");
    insert(&state, "b");
    // No commit follows that could put the new base in place.
    until("an empty log", compacted);
    let expected = values(&state);
    assert_eq!(expected.len(), 2);
    drop(state);

    // Also what a server without compactions left behind.
    let state = server(&dir, 0);
    insert(&state, "c");
    std::thread::sleep(INTERVAL * 10);
    assert!(size(&dir).unwrap().logs > 50_000, "0 leaves the logs alone");
    drop(state);
    let state = server(&dir, 1);
    until("an empty log", compacted);
    assert_eq!(values(&state).len(), 3);
}

#[cfg(not(windows))]
#[test]
fn a_vacuum_waits_for_its_turn() {
    let scratch = Scratch::new("vacuum");
    let dir = scratch.store();
    let state = server(&dir, 1);
    for n in 0..60 {
        insert(&state, n);
        if n % 4 == 0 {
            state.compact().unwrap();
        }
    }
    let secret = b"value 7";
    let on_disk = |dir: &Path| {
        let mut dirs = vec![dir.to_owned()];
        let mut found = false;
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if entry.is_dir() {
                    dirs.push(entry);
                } else {
                    let bytes = std::fs::read(entry).unwrap();
                    found |= bytes.windows(secret.len()).any(|w| w == secret);
                }
            }
        }
        found
    };
    state.apply_update("DELETE WHERE { ?s ?p \"value 7\" }").unwrap();
    state.compact().unwrap();
    assert!(!on_disk(&dir), "a compaction from before the vacuum brought the value back");
    assert_eq!(values(&state).len(), 59);
}

#[cfg(all(feature = "backup", not(windows)))]
#[test]
fn a_restore_waits_for_its_turn() {
    for in_files in [0, u64::MAX] {
        let scratch = Scratch::new("restore");
        let dir = scratch.store();
        let state = server_in_files(&dir, 1, in_files);
        insert(&state, 0);
        let mut artifact = Vec::new();
        state.export_backup(&mut artifact).unwrap();
        let expected = values(&state);
        for n in 1..40 {
            insert(&state, n);
            if n % 4 == 0 {
                state.restore_from(&artifact[..], true).unwrap();
                assert_eq!(values(&state), expected);
            }
        }
        state.restore_from(&artifact[..], true).unwrap();
        drop(state);
        assert_eq!(values(&server(&dir, 0)), expected);
    }
}

/// The size of the restored store counts, not that of the one before.
#[cfg(all(feature = "backup", not(windows)))]
#[test]
fn a_restored_store_can_be_large_enough_for_its_files() {
    let scratch = Scratch::new("restored");
    let dir = scratch.store();
    let large = AppState::new(Graph::new());
    let long = "x".repeat(300_000);
    large.apply_update(&format!("INSERT DATA {{ <http://e/s> <http://e/p> \"{long}\" }}")).unwrap();
    let mut artifact = Vec::new();
    large.export_backup(&mut artifact).unwrap();
    let state = server_in_files(&dir, LONG, 300_000);
    let inserts = |from: usize| {
        for n in from..from + 2 * MAX_PENDING {
            insert(&state, n);
        }
        std::thread::sleep(INTERVAL * 10);
        insert(&state, from);
        pending(&state)
    };
    assert!(inserts(0) > MAX_PENDING);
    state.restore_from(&artifact[..], true).unwrap();
    inserts(0);
    until("a compaction", || inserts(1000) < 4 * MAX_PENDING);
}

/// The names of the graphs that the server has, also of empty ones, sorted.
fn graphs(state: &AppState) -> Vec<String> {
    let pin = state.current();
    let mut names: Vec<_> = pin.snapshot().named().iter().map(|(name, _)| name.to_string()).collect();
    names.sort();
    names
}

/// The changes that the served graph holds in memory.
fn pending(state: &AppState) -> usize {
    state.current().snapshot().pending_delta_len()
}

/// Longer than any log here, so that only the changes in memory lead to a compaction.
#[cfg(not(windows))]
const LONG: u64 = 1 << 40;

#[cfg(not(windows))]
#[test]
fn a_large_store_is_served_from_its_files() {
    let scratch = Scratch::new("files");
    let dir = scratch.store();
    let state = server_in_files(&dir, LONG, 0);
    let all_in_memory = AppState::new(Graph::new());
    let mut moves = 0;
    let started = Instant::now();
    for n in 0.. {
        assert!(started.elapsed() < Duration::from_secs(60), "{moves} moves");
        let before = pending(&state);
        let update = match n % 10 {
            7 => format!("CREATE SILENT GRAPH <http://e/empty{}>", n % 3),
            8 => format!("DELETE DATA {{ {} }}", data(n / 2)),
            9 => format!("DROP SILENT GRAPH <http://e/g{}>", n % 5),
            _ => format!("INSERT DATA {{ {} . {} }}", data(n), data(n + 1000)),
        };
        state.apply_update(&update).unwrap();
        all_in_memory.apply_update(&update).unwrap();
        // Its files have the changes now, and the changes of this update alone are left, or
        // also those that came while the files were written.
        if pending(&state) < before && n % 10 < 7 {
            moves += 1;
            assert_eq!(values(&state), values(&all_in_memory), "after {n} updates");
            assert_eq!(graphs(&state), graphs(&all_in_memory), "after {n} updates");
        }
        if moves == 4 {
            break;
        }
    }
    let expected = values(&all_in_memory);
    drop(state);
    assert_eq!(values(&server_in_files(&dir, 0, 0)), expected);
}

#[cfg(not(windows))]
#[test]
fn a_small_store_moves_to_its_files_when_it_has_grown() {
    let scratch = Scratch::new("grown");
    let dir = scratch.store();
    // The first log of this length is compacted, and leaves a store that is large enough.
    let state = server_in_files(&dir, 200_000, 300_000);
    for n in 0..200 {
        insert(&state, n);
    }
    std::thread::sleep(INTERVAL * 10);
    assert!(pending(&state) > 200, "too small for its files, and nothing to compact yet");
    let long = "x".repeat(300_000);
    state.apply_update(&format!("INSERT DATA {{ <http://e/s> <http://e/p> \"{long}\" }}")).unwrap();
    until("an empty log", || size(&dir).is_some_and(|size| size.logs == 0));
    insert(&state, 200);
    assert!(pending(&state) < 10, "{}", pending(&state));
    // From now on many changes in memory are enough.
    let before = values(&state).len();
    for n in 201..=600 {
        insert(&state, n);
    }
    until("a compaction", || {
        state.apply_update("INSERT DATA { <http://e/s> <http://e/p> 1 }").unwrap();
        pending(&state) < MAX_PENDING
    });
    assert_eq!(values(&state).len(), before + 401);
}

/// A vacuum gives the files new contents, so the server must not go on to read the old ones.
#[cfg(not(windows))]
#[test]
fn after_a_vacuum_the_new_files_are_served() {
    for in_files in [0, u64::MAX] {
        let scratch = Scratch::new("vacuumed");
        let dir = scratch.store();
        let state = server_in_files(&dir, LONG, in_files);
        for n in 0..20 {
            insert(&state, n);
        }
        state.compact().unwrap();
        assert!(pending(&state) > 20);
        insert(&state, 20);
        assert_eq!(pending(&state) < 10, in_files == 0);
        assert_eq!(values(&state).len(), 21);
    }
}

/// Five rows get new values all the time. The terms of the old ones go, but for a store that may
/// be too large for memory.
#[cfg(not(windows))]
#[test]
fn a_compaction_leaves_old_values_out() {
    for (in_files, terms) in [(u64::MAX, 11..=22), (0, 36..=36)] {
        let scratch = Scratch::new("old-values");
        let dir = scratch.store();
        let state = server_in_files(&dir, 1, in_files);
        for n in 0..6 {
            // Long enough for a quarter of the base.
            let value = n.to_string().repeat(4_000);
            let rows: Vec<_> = (0..5)
                .map(|row| format!("<http://e/s{row}> <http://e/p> \"{row}-{value}\""))
                .collect();
            let update = format!(
                "DELETE WHERE {{ ?s <http://e/p> ?o }}; INSERT DATA {{ {} }}",
                rows.join(" . ")
            );
            state.apply_update(&update).unwrap();
            until("an empty log", || {
                size(&dir).is_some_and(|size| size.logs == 0)
            });
        }
        let expected = values(&state);
        assert_eq!(expected.len(), 5);
        drop(state);
        assert_eq!(values(&server(&dir, 0)), expected);
        let stored = Graph::open(&dir).unwrap().stored_terms();
        assert!(
            terms.contains(&stored),
            "{stored} terms, in files from {in_files} bytes"
        );
    }
}

/// The same for the data in memory, which is folded when an update changes this much.
#[test]
fn old_values_leave_the_memory() {
    let state = AppState::new(Graph::new());
    for n in 0..5 {
        let rows: Vec<_> = (0..6_000)
            .map(|row| format!("<http://e/s{row}> <http://e/p> \"{row}-{n}\""))
            .collect();
        let update = format!(
            "DELETE WHERE {{ ?s <http://e/p> ?o }}; INSERT DATA {{ {} }}",
            rows.join(" . ")
        );
        state.apply_update(&update).unwrap();
    }
    assert_eq!(values(&state).len(), 6_000);
    // 6,000 subjects, the predicate, and the values of at most three updates.
    let terms = state.current().snapshot().stored_terms();
    assert!(terms <= 24_001, "{terms}");
}

/// Without compactions the changes could only stay in memory, so they are folded there.
#[test]
fn without_compactions_no_store_stays_in_its_files() {
    let scratch = Scratch::new("never");
    let dir = scratch.store();
    let state = server_in_files(&dir, 0, 0);
    for n in 0..10 {
        let data: Vec<_> = (n * 1000..(n + 1) * 1000).map(data).collect();
        state.apply_update(&format!("INSERT DATA {{ {} }}", data.join(" . "))).unwrap();
    }
    assert!(pending(&state) < 16_384, "{}", pending(&state));
    assert_eq!(values(&state).len(), 10_000);
}

/// A new base that can't be put in place leaves everything as it was.
#[test]
fn a_failed_swap_leaves_the_server_as_it_was() {
    struct Fails(Arc<StoreTasks>, Mutex<Graph>);
    impl Maintain for Fails {
        fn run_maintenance(&self) -> Result<(), String> {
            match self.0.take() {
                StoreTask::Begin => self.0.begun(lock(&self.1).begin_compaction().unwrap()),
                _ => {
                    assert!(self.0.in_files());
                    return Err("no".to_owned());
                }
            }
            Ok(())
        }
    }
    let scratch = Scratch::new("swap");
    let mut graph = Graph::open_or_create(&scratch.store(), &Graph::new()).unwrap();
    sparq_engine::update_in_place(&mut graph, "INSERT DATA { <http://e/s> <http://e/p> 1 }").unwrap();
    let tasks = Arc::<StoreTasks>::default();
    let writer = Arc::new(Fails(Arc::clone(&tasks), Mutex::new(graph)));
    assert_eq!(compact(&Arc::downgrade(&writer), &tasks, 0), Err("no".to_owned()));
    assert!(!tasks.in_files());
}

#[test]
fn short_logs_and_full_volumes_wait() {
    let size = |logs, base, free| StoreSize { logs, base, free };
    let due = |size: &StoreSize, bytes| due(size, bytes, MAX_PENDING - 1);
    assert_eq!(due(&size(99, 0, None), 100), Ok(false));
    assert_eq!(due(&size(100, 0, None), 100), Ok(true));
    assert_eq!(due(&size(100, 400, None), 100), Ok(true));
    assert_eq!(due(&size(100, 404, None), 100), Ok(false), "less than a quarter of the base");
    assert_eq!(due(&size(100, 300, Some(500)), 100), Ok(true));
    assert!(due(&size(100, 300, Some(499)), 100).unwrap_err().contains("499"));
    assert_eq!(due(&size(99, 300, Some(0)), 100), Ok(false), "nothing to complain about yet");
    assert_eq!(super::due(&size(1, 300, None), 100, MAX_PENDING), Ok(true));
    assert!(super::due(&size(1, 300, Some(0)), 100, MAX_PENDING).is_err());
}

/// A writer that refuses everything.
struct Refuses(Arc<StoreTasks>, AtomicUsize);

impl Maintain for Refuses {
    fn run_maintenance(&self) -> Result<(), String> {
        assert!(matches!(self.0.take(), StoreTask::Begin));
        self.1.fetch_add(1, Ordering::Relaxed);
        Err("no".to_owned())
    }
}

#[test]
fn a_failure_is_tried_again_after_a_pause() {
    let scratch = Scratch::new("failure");
    std::fs::create_dir(scratch.store()).unwrap();
    std::fs::write(scratch.store().join("wal.log"), "changes").unwrap();
    let tasks = Arc::<StoreTasks>::default();
    let writer = Arc::new(Refuses(Arc::clone(&tasks), AtomicUsize::new(0)));
    let started = Instant::now();
    let compactor =
        Compactor::spawn(scratch.store(), 1, 0, Arc::downgrade(&writer), Arc::clone(&tasks)).unwrap();
    let tries = || writer.1.load(Ordering::Relaxed);
    until("the first try", || tries() == 1);
    until("the second try", || tries() == 2);
    assert!(started.elapsed() >= INTERVAL * PAUSE);
    drop(compactor);
    until("the end of the thread", || Arc::strong_count(&tasks) == 2);
}

#[test]
fn it_looks_only_after_commits() {
    let scratch = Scratch::new("quiet");
    std::fs::create_dir(scratch.store()).unwrap();
    let log = scratch.store().join("wal.log");
    std::fs::write(&log, "").unwrap();
    let tasks = Arc::<StoreTasks>::default();
    let writer = Arc::new(Refuses(Arc::clone(&tasks), AtomicUsize::new(0)));
    let _compactor =
        Compactor::spawn(scratch.store(), 1, 0, Arc::downgrade(&writer), Arc::clone(&tasks)).unwrap();
    until("the first look", || !tasks.changed.load(Ordering::Relaxed));
    std::fs::write(&log, "changes").unwrap();
    std::thread::sleep(INTERVAL * 10);
    assert_eq!(writer.1.load(Ordering::Relaxed), 0);
    tasks.changed.store(true, Ordering::Relaxed);
    until("the second look", || writer.1.load(Ordering::Relaxed) == 1);
}

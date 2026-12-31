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

fn server(dir: &Path, compact_bytes: u64) -> AppState {
    let config = ServerConfig {
        persist_dir: Some(dir.to_owned()),
        persist_compact_bytes: compact_bytes,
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
    let scratch = Scratch::new("restore");
    let dir = scratch.store();
    let state = server(&dir, 1);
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

#[test]
fn short_logs_and_full_volumes_wait() {
    let size = |logs, base, free| StoreSize { logs, base, free };
    assert_eq!(due(&size(99, 0, None), 100), Ok(false));
    assert_eq!(due(&size(100, 0, None), 100), Ok(true));
    assert_eq!(due(&size(100, 400, None), 100), Ok(true));
    assert_eq!(due(&size(100, 404, None), 100), Ok(false), "less than a quarter of the base");
    assert_eq!(due(&size(100, 300, Some(500)), 100), Ok(true));
    assert!(due(&size(100, 300, Some(499)), 100).unwrap_err().contains("499"));
    assert_eq!(due(&size(99, 300, Some(0)), 100), Ok(false), "nothing to complain about yet");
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
        Compactor::spawn(scratch.store(), 1, Arc::downgrade(&writer), Arc::clone(&tasks)).unwrap();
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
        Compactor::spawn(scratch.store(), 1, Arc::downgrade(&writer), Arc::clone(&tasks)).unwrap();
    until("the first look", || !tasks.changed.load(Ordering::Relaxed));
    std::fs::write(&log, "changes").unwrap();
    std::thread::sleep(INTERVAL * 10);
    assert_eq!(writer.1.load(Ordering::Relaxed), 0);
    tasks.changed.store(true, Ordering::Relaxed);
    until("the second look", || writer.1.load(Ordering::Relaxed) == 1);
}

//! Failure and crash tests of the directory swaps, the staging records and the store lock,
//! driven by the test-only fault hook ([`crate::fault`]): each makes one chosen storage step
//! fail (or the process "crash" there) and checks what the graph and the directory are left
//! as, and that the next open gets everything back.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
#[cfg(not(windows))]
use std::time::Duration;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sparq-swap-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn iri(s: &str) -> Term {
    Term::NamedNode(NamedNode::new_unchecked(format!("http://ex/{s}")))
}

fn triple(s: &str) -> [Term; 3] {
    [iri(s), iri("p"), iri("o")]
}

fn has(g: &Graph, s: &str) -> bool {
    let ids: Option<Vec<_>> = triple(s).iter().map(|t| g.id_of(t)).collect();
    ids.is_some_and(|ids| g.iter_ids().any(|t| t[..] == ids[..]))
}

fn sub<'a>(g: &'a Graph, name: &str) -> &'a Graph {
    g.named_graph(&iri(name))
        .unwrap_or_else(|| panic!("no named graph {name}"))
}

/// A dataset (default `a`, `g0` holding `b`, `g1` holding `c`) saved at `dir`, opened, with
/// `b2` written to `g0` through its log (not yet in any base).
fn open_with_logged_update(dir: &Path) -> Graph {
    let nq = "<http://ex/a> <http://ex/p> <http://ex/o> .\n\
              <http://ex/b> <http://ex/p> <http://ex/o> <http://ex/g0> .\n\
              <http://ex/c> <http://ex/p> <http://ex/o> <http://ex/g1> .\n";
    Graph::load_dataset(nq, "nquads")
        .unwrap()
        .save(dir)
        .unwrap();
    let mut g = Graph::open(dir).unwrap();
    g.apply_delta_nquads(
        "<http://ex/b2> <http://ex/p> <http://ex/o> <http://ex/g0> .",
        "",
    )
    .unwrap();
    g.apply_delta(&[triple("a2")], &[]).unwrap();
    g
}

/// The whole dataset is there, writable, after a reopen.
fn assert_intact(dir: &Path) {
    let mut g = Graph::open(dir).unwrap_or_else(|e| panic!("reopen {}: {e}", dir.display()));
    assert!(has(&g, "a") && has(&g, "a2"), "default graph lost");
    assert!(
        has(sub(&g, "g0"), "b") && has(sub(&g, "g0"), "b2"),
        "g0 lost"
    );
    assert!(has(sub(&g, "g1"), "c"), "g1 lost");
    g.apply_delta(&[triple("after")], &[])
        .expect("writable after reopen");
}

fn would_block(dir: &Path) -> bool {
    matches!(Graph::open(dir), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

/// The removal of the tree the next swap replaces stops at the first step matching `pred`, as if
/// the process died there. Returns whether it did (once the removal has ended).
fn crash_removal_at(
    mut pred: impl FnMut(&str, &Path) -> bool + Send + 'static,
) -> impl Fn() -> bool {
    let crashed = Arc::new(AtomicBool::new(false));
    let hit = crashed.clone();
    fault::for_removal(move || {
        fault::crash_at(move |step, p| {
            let here = pred(step, p);
            hit.fetch_or(here, Ordering::SeqCst);
            here
        })
    });
    move || {
        fault::disarm(); // where the removal runs on this thread
        crashed.load(Ordering::SeqCst)
    }
}

fn is(path: &Path) -> impl Fn(&Path) -> bool + 'static {
    let path = dir_lock::resolve_dir(path).unwrap();
    move |p: &Path| dir_lock::resolve_dir(p).is_ok_and(|resolved| resolved == path)
}

/// H1: a named graph's swap fails after its first rename (marking the old half keeps
/// failing, so even the recovery that follows cannot finish): the named graph is frozen, the
/// root is frozen with it, and a named-graph drop is refused, so nothing re-saves the frozen
/// graph's empty view. The reopen completes the swap.
#[test]
fn a_frozen_named_graph_freezes_the_root_and_a_drop_is_refused() {
    let root = scratch("named-freeze");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let old = is(&staging_path(&dir.join("named").join("0"), "compact-old"));
    fault::fail_every(move |step, p| step == "mark" && old(p));
    assert!(g.named[0].1.compact().is_err());
    assert!(fault::disarm() > 0, "the step never failed");
    assert!(sub(&g, "g0").is_frozen(), "the named graph was not frozen");
    assert!(g.is_frozen(), "the root went on writing");
    assert!(
        g.drop_named_durable(&iri("g1")).is_err(),
        "a drop was accepted"
    );
    assert!(g.drop_all_named_durable().is_err());
    drop(g);
    assert_intact(&dir);
    std::fs::remove_dir_all(&root).ok();
}

/// H1 (and M1): a named graph's swap fails at its second rename and rolls back: the new half
/// keeps its record, so the named graph re-opens writable at once (no freeze), and a drop of
/// another named graph keeps its logged update.
#[test]
fn a_rolled_back_named_swap_keeps_the_graph_writable() {
    let root = scratch("named-rollback");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let new = is(&staging_path(&dir.join("named").join("0"), "compact-new"));
    fault::fail_when(move |step, p| step == "rename" && new(p));
    assert!(g.named[0].1.compact().is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(
        !g.is_frozen() && !sub(&g, "g0").is_frozen(),
        "frozen after a rollback"
    );
    assert!(has(sub(&g, "g0"), "b2"));
    assert!(g.drop_named_durable(&iri("g1")).unwrap());
    drop(g);
    let g = Graph::open(&dir).unwrap();
    assert!(
        has(sub(&g, "g0"), "b") && has(sub(&g, "g0"), "b2"),
        "g0 lost its data"
    );
    assert!(g.named_graph(&iri("g1")).is_none());
    drop(g);
    std::fs::remove_dir_all(&root).ok();
}

/// H1: any named graph refusing writes refuses a drop or clear of the named graphs.
#[test]
fn a_drop_is_refused_while_a_named_graph_refuses_writes() {
    let root = scratch("named-detached");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    g.named[0].1.detach("test");
    assert!(g.drop_named_durable(&iri("g1")).is_err());
    assert!(g.drop_all_named_durable().is_err());
    assert!(g.clear_named_durable(&iri("g1")).is_err());
    drop(g);
    std::fs::remove_dir_all(&root).ok();
}

/// M1: a root swap whose second rename fails rolls back with the new half's record restored:
/// the graph goes on writing to the old store, no staging is left, and it reopens.
#[test]
fn a_failed_second_rename_rolls_back_and_keeps_writing() {
    let root = scratch("second-rename");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let new = is(&staging_path(&dir, "compact-new"));
    fault::fail_when(move |step, p| step == "rename" && new(p));
    assert!(g.compact().is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(!g.is_frozen(), "frozen after a rollback");
    g.apply_delta(&[triple("x")], &[]).unwrap();
    assert!(
        !staging_path(&dir, "compact-new").exists() && !staging_path(&dir, "compact-old").exists()
    );
    drop(g);
    assert_intact(&dir);
    assert!(has(&Graph::open(&dir).unwrap(), "x"));
    std::fs::remove_dir_all(&root).ok();
}

/// A new base with a named graph that cannot open fails the swap before the old base is
/// touched, for a compaction, a vacuum and a restore: the graph goes on writing to the old
/// store, no staging is left, and nothing is lost.
#[test]
fn a_new_base_with_an_unopenable_named_graph_never_replaces_the_old_one() {
    type Rewrite = fn(&mut Graph) -> Result<(), String>;
    let rewrites: [(&str, Rewrite); 3] = [
        ("compact", Graph::compact),
        ("vacuum", Graph::vacuum),
        ("restore", |g| {
            let mut fresh = Graph::new();
            fresh.add_named(iri("g9"), Graph::new())?;
            fresh.add_named(iri("g8"), Graph::new())?;
            g.restore_in_place(fresh).map_err(|e| e.to_string())
        }),
    ];
    for (what, rewrite) in rewrites {
        let root = scratch(&format!("bad-child-{what}"));
        let dir = root.join("g");
        let mut g = open_with_logged_update(&dir);
        let bad = staging_path(&dir, "compact-new").join("named").join("1");
        fault::fail_every(move |step, p| step == "open-slot" && p == bad);
        let err = rewrite(&mut g).expect_err(what);
        assert_eq!(fault::disarm(), 1, "{what}: {err}");
        assert!(err.contains("open-slot"), "{what}: {err}");
        assert!(!g.is_frozen(), "{what} froze the graph");
        assert!(has(&g, "a2") && has(sub(&g, "g0"), "b2") && has(sub(&g, "g1"), "c"));
        g.apply_delta(&[triple("x")], &[]).unwrap();
        assert!(!staging_path(&dir, "compact-new").exists());
        assert!(!staging_path(&dir, "compact-old").exists());
        drop(g);
        assert_intact(&dir);
        // The same rewrite goes through once the image is sound.
        rewrite(&mut Graph::open(&dir).unwrap()).unwrap();
        std::fs::remove_dir_all(&root).ok();
    }
}

/// M1: the second rename fails and the process dies at each step of the rollback after it:
/// a half always carries a record (or the store a leftover record), so every reopen recovers.
#[test]
fn a_crash_at_any_step_of_a_rollback_is_recovered() {
    for after in 0..8 {
        let root = scratch(&format!("rollback-crash-{after}"));
        let dir = root.join("g");
        let mut g = open_with_logged_update(&dir);
        let new = is(&staging_path(&dir, "compact-new"));
        fault::fail_then_crash(after, move |step, p| step == "rename" && new(p));
        assert!(g.compact().is_err());
        fault::disarm();
        drop(g);
        assert_intact(&dir);
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| !n.ends_with(".lock"))
            .collect();
        assert_eq!(names, ["g"], "after {after}: left {names:?}");
        assert!(
            !dir.join(STAGING_MARKER).exists(),
            "after {after}: record left in the store"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}

/// M1: recovering a lone old half (the store missing) renames it back before removing its
/// record, so a crash at either step leaves something the next open recovers; the same for the
/// `named/` sub-tree of a drop.
#[test]
fn a_crash_while_recovery_rolls_back_is_recovered() {
    for (step, kind) in [
        ("rename", "compact"),
        ("clear", "compact"),
        ("rename", "drop"),
        ("clear", "drop"),
    ] {
        let root = scratch(&format!("recovery-crash-{step}-{kind}"));
        let dir = root.join("g");
        drop(open_with_logged_update(&dir));
        let id = read_marker(&dir).unwrap().unwrap().id.unwrap();
        let (live, old, record) = if kind == "compact" {
            (
                dir.clone(),
                staging_path(&dir, "compact-old"),
                "compact-old",
            )
        } else {
            let named = dir.join("named");
            (named.clone(), staging_path(&named, "drop-old"), "drop-old")
        };
        std::fs::rename(&live, &old).unwrap();
        mark_staging(&old, record, &id).unwrap();
        let target = if step == "rename" {
            old.clone()
        } else {
            live.clone()
        };
        let step_name = step;
        fault::crash_at(move |s, p| s == step_name && p == target);
        assert!(
            Graph::open(&dir).is_err(),
            "{step} {kind}: the crash did not happen"
        );
        assert!(fault::disarm() > 0);
        assert_intact(&dir);
        assert!(
            !live.join(STAGING_MARKER).exists(),
            "{step} {kind}: record left behind"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}

/// M1: removing a staging directory keeps its record to the end, so a crash part-way through
/// leaves a directory that still says whose it is, removed by the next open.
#[test]
fn a_crash_while_staging_is_removed_keeps_its_record() {
    for nth in 0..3 {
        let root = scratch(&format!("removal-crash-{nth}"));
        let dir = root.join("g");
        let mut g = open_with_logged_update(&dir);
        let old = staging_path(&dir, "compact-old");
        let in_old = old.clone();
        let mut seen = 0;
        let crashed = crash_removal_at(move |step, p| {
            let hit = step == "remove-entry" && p.parent() == Some(in_old.as_path());
            if hit {
                seen += 1;
            }
            hit && seen > nth
        });
        g.compact().unwrap();
        g.tree.removal.wait();
        assert!(crashed(), "the removal never reached entry {nth}");
        assert!(
            old.join(STAGING_MARKER).exists(),
            "a part-removed half lost its record"
        );
        drop(g);
        assert_intact(&dir);
        assert!(!old.exists(), "the leftover half was not removed");
        std::fs::remove_dir_all(&root).ok();
    }
}

/// M1: a crash while a staging directory is being made leaves only its scratch (with at most a
/// record), never an unrecorded staging directory: the store reopens and compacts again.
#[test]
fn a_crash_before_the_staging_record_exists_is_harmless() {
    let root = scratch("create-crash");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    fault::crash_at(|step, _| step == "mark");
    assert!(g.compact().is_err());
    assert!(fault::disarm() > 0);
    drop(g);
    assert!(
        !staging_path(&dir, "compact-new").exists(),
        "an unrecorded staging directory"
    );
    assert_intact(&dir);
    let mut g = Graph::open(&dir).unwrap();
    g.apply_delta(&[triple("y")], &[]).unwrap();
    g.compact().expect("a compaction after the crash");
    assert!(!staging_scratch(&staging_path(&dir, "compact-new")).exists());
    drop(g);
    std::fs::remove_dir_all(&root).ok();
}

/// M2: marking the old half fails right after the first rename: the swap is recovered at once
/// under the lock (completing it), so the compaction succeeds and the graph stays writable.
#[test]
fn a_swap_failing_after_its_first_rename_is_completed_at_once() {
    let root = scratch("complete-at-once");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let old = is(&staging_path(&dir, "compact-old"));
    fault::fail_when(move |step, p| step == "mark" && old(p));
    g.compact().expect("the recovered swap counts as done");
    assert_eq!(fault::disarm(), 1);
    let inside = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(dir_lock::INSIDE_LOCK))
        .unwrap();
    assert!(matches!(
        fs4::FileExt::try_lock(&inside),
        Err(fs4::TryLockError::WouldBlock)
    ));
    drop(inside);
    assert!(!g.is_frozen());
    assert!(has(&g, "a2") && has(sub(&g, "g0"), "b2"));
    g.apply_delta(&[triple("z")], &[]).unwrap();
    assert!(would_block(&dir), "the lock was lost");
    assert!(
        !staging_path(&dir, "compact-old").exists() && !staging_path(&dir, "compact-new").exists()
    );
    drop(g);
    assert_intact(&dir);
    assert!(has(&Graph::open(&dir).unwrap(), "z"));
    std::fs::remove_dir_all(&root).ok();
}

/// M2, L6: a swap that fails and cannot be recovered at once freezes the graph: it refuses every
/// write (named graphs included), holds the lock, reports itself frozen, and reads what a reopen
/// would (its logs replayed in memory), until it is dropped and the directory re-opened.
#[test]
fn a_swap_failing_after_its_renames_detaches_the_graph() {
    let root = scratch("freeze");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let new = staging_path(&dir, "compact-new");
    let live = dir.clone();
    // The second rename fails, and so does every removal of the record the rollback leaves in
    // the store: the rollback cannot finish, nor can the recovery after it.
    fault::fail_every(move |step, p| {
        (step == "rename" && p == new) || (step == "clear" && p == live)
    });
    assert!(g.compact().is_err());
    assert!(fault::disarm() > 1);
    assert!(g.is_frozen());
    let t = triple("x");
    assert!(
        g.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
        "a write was accepted"
    );
    assert!(
        has(&g, "a2") && has(sub(&g, "g0"), "b2"),
        "the frozen view lost the logged updates"
    );
    assert!(
        !g.named.is_empty(),
        "the frozen graph has no named graphs to check"
    );
    for (_, sub) in &mut g.named {
        assert!(sub.is_frozen());
        assert!(
            sub.apply_delta(std::slice::from_ref(&t), &[]).is_err(),
            "named too"
        );
    }
    assert!(
        would_block(&dir),
        "the frozen graph lost the directory's lock"
    );
    assert!(g
        .apply_delta_nquads(
            "<http://ex/x> <http://ex/p> <http://ex/o> <http://ex/g9> .",
            ""
        )
        .is_err());
    assert!(g.ensure_named(&iri("g9")).is_err());
    assert!(g.commit_txn(&[(true, None, t.clone())]).is_err());
    assert!(g.compact().is_err() && g.vacuum().is_err());
    assert!(g.restore_in_place(Graph::new()).is_err());
    drop(g);
    assert_intact(&dir);
    Graph::open(&dir).unwrap().compact().unwrap();
    let read_only = Graph::open_read_only(&dir).unwrap();
    assert!(!read_only.is_frozen() && read_only.check_writable().is_err());
    drop(read_only);
    std::fs::remove_dir_all(&root).ok();
}

/// L5: a panic part-way through a swap leaves the graph holding the lock and refusing writes,
/// never an unlocked writable graph.
#[test]
fn a_panic_during_a_swap_leaves_the_graph_locked_and_read_only() {
    let root = scratch("panic");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let live = is(&dir);
    fault::panic_at(move |step, p| step == "rename" && live(p));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| g.compact()));
    fault::disarm();
    assert!(r.is_err(), "no panic");
    assert!(g.check_writable().is_err(), "writable after a panic");
    assert!(would_block(&dir), "unlocked after a panic");
    drop(g);
    assert_intact(&dir);
    std::fs::remove_dir_all(&root).ok();
}

/// L6: a restore in place whose first rename fails leaves the graph writing to the old store.
#[test]
fn a_restore_failing_at_its_first_rename_keeps_logging() {
    let root = scratch("restore-publish");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let live = is(&dir);
    fault::fail_when(move |step, p| step == "rename" && live(p));
    let fresh =
        Graph::load_str("<http://ex/new> <http://ex/p> <http://ex/o> .", "ntriples").unwrap();
    assert!(g.restore_in_place(fresh).is_err());
    assert_eq!(fault::disarm(), 1);
    g.apply_delta(&[triple("kept")], &[]).unwrap();
    drop(g);
    let g = Graph::open(&dir).unwrap();
    assert!(has(&g, "kept") && has(&g, "a2") && !has(&g, "new"));
    drop(g);
    std::fs::remove_dir_all(&root).ok();
}

/// A failed slot cleanup freezes writes and preserves the committed named set on reopen.
#[test]
fn a_failed_drop_cleanup_preserves_the_survivors() {
    let root = scratch("drop-cleanup");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let slot = is(&dir.join("named/1"));
    fault::fail_when(move |step, p| step == "remove-tree" && slot(p));
    assert!(g.drop_named_durable(&iri("g1")).is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(g.is_frozen());
    assert!(g.apply_delta(&[triple("refused")], &[]).is_err());
    assert!(has(sub(&g, "g0"), "b2"));
    drop(g);
    let mut g = Graph::open(&dir).unwrap();
    assert!(has(&g, "a2") && has(sub(&g, "g0"), "b2"));
    assert!(g.named_graph(&iri("g1")).is_none());
    // The slot's residue stays until a compaction.
    assert!(dir.join("named/1").exists());
    g.compact().unwrap();
    assert!(!dir.join("named/1").exists());
    assert!(has(&g, "a2") && has(sub(&g, "g0"), "b2"));
    drop(g);
    std::fs::remove_dir_all(root).unwrap();
}

/// L1: two handles on one log append after each other, never over each other.
#[test]
fn two_handles_on_a_log_both_append() {
    let root = scratch("two-handles");
    let mut first = Wal::open(&root).unwrap();
    let mut second = Wal::open(&root).unwrap();
    first.append_batch(&[triple("one")], &[]).unwrap();
    second.append_batch(&[triple("two")], &[]).unwrap();
    first.append_batch(&[triple("three")], &[]).unwrap();
    let ops: Vec<_> = Wal::replay(&root)
        .unwrap()
        .into_iter()
        .map(|(_, t)| t[0].clone())
        .collect();
    assert_eq!(ops, [iri("one"), iri("two"), iri("three")]);
    std::fs::remove_dir_all(&root).ok();
}

/// L4: a staging path's lock is named for the path itself, never for where a symbolic link
/// planted there leads.
#[cfg(unix)]
#[test]
fn a_staging_lock_never_follows_a_link() {
    let root = scratch("staging-link");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("target")).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("target"), staging_path(&dir, "compact-new"))
        .unwrap();
    assert!(g.compact().is_err(), "swapped through a link");
    assert!(
        !elsewhere.join("target.lock").exists(),
        "a lock was made where the link leads"
    );
    assert!(root.join("g.compact-new.lock").exists());
    drop(g);
    std::fs::remove_dir_all(&root).ok();
}

/// The two-lock design: a holder that cannot take the outside lock (it takes the inside lock
/// alone) never gets the store while a swap runs, at any step: the swapper holds the old
/// directory's inside lock until the old directory is gone, and the new one's before it is
/// put in place.
#[cfg(not(windows))]
#[test]
fn an_inside_only_opener_never_gets_a_store_mid_swap() {
    let root = scratch("inside-race");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let at = dir.clone();
    let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = got.clone();
    fault::observe(move |step, path| {
        if let Ok(Some(_held)) = dir_lock::lock_inside(&at, false) {
            seen.borrow_mut().push(format!("{step} {}", path.display()));
        }
    });
    g.compact().unwrap();
    fault::disarm();
    assert!(
        got.borrow().is_empty(),
        "an inside-only opener got the store at {:?}",
        got.borrow()
    );
    assert!(
        dir_lock::lock_inside(&dir, false).is_err(),
        "the swapped graph lost its inside lock"
    );
    drop(g);
    assert_intact(&dir);
    std::fs::remove_dir_all(&root).ok();
}

/// Fault targets compare resolved paths, including missing staging paths under an alias.
#[test]
fn fault_targets_match_resolved_paths_before_and_after_creation() {
    let root = scratch("fault-path");
    let alias = root.join(".").join("store.compact-old");
    let target = is(&alias);
    let actual = root.join("store.compact-old");
    assert!(target(&actual));
    std::fs::create_dir(&actual).unwrap();
    assert!(target(&actual.canonicalize().unwrap()));
    #[cfg(unix)]
    {
        let link = root.join("alias");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(target(&link.join("store.compact-old")));
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// Cleanup remains recoverable after the last record has gone and before its directory goes.
#[test]
fn a_crash_after_removing_the_last_staging_record_is_recovered() {
    for kind in ["compact-old", "drop-old"] {
        for step_name in ["rename", "remove-record", "remove-dir"] {
            let root = scratch(&format!("last-record-{kind}-{step_name}"));
            let dir = root.join("g");
            let mut g = open_with_logged_update(&dir);
            let target = if kind == "compact-old" {
                staging_path(&dir, kind)
            } else {
                staging_path(&dir.join("named"), kind)
            };
            if kind == "drop-old" {
                std::fs::create_dir(&target).unwrap();
                for (i, (_, child)) in g.named.iter().enumerate() {
                    child
                        .save_unlocked(&target.join(i.to_string()), Role::Child)
                        .unwrap();
                }
                let id = read_marker(&dir).unwrap().unwrap().id.unwrap();
                mark_staging(&target, "drop-old", &id).unwrap();
            }
            let at = is(&target);
            let here = move |step: &str, p: &Path| step == step_name && at(p);
            let reached = if kind == "compact-old" {
                let crashed = crash_removal_at(here);
                g.compact().unwrap();
                g.tree.removal.wait();
                crashed()
            } else {
                fault::crash_at(here);
                let _ = recover_named_drop(&dir);
                fault::disarm() > 0
            };
            assert!(reached, "cleanup did not reach {kind} {step_name}");
            drop(g);
            let reopened = Graph::open(&dir).unwrap();
            assert!(has(&reopened, "a2"));
            assert!(has(sub(&reopened, "g0"), "b2"));
            assert!(!target.exists());
            drop(reopened);
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

/// A refused manifest publication keeps the previous named set.
#[test]
fn a_named_drop_recovers_the_manifest_matching_its_survivors() {
    let root = scratch("drop-manifest");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let manifest_tmp = is(&dir.join("named.bin.tmp"));
    fault::crash_at(move |step, p| step == "rename" && manifest_tmp(p));
    assert!(g.drop_named_durable(&iri("g0")).is_err());
    assert!(fault::disarm() > 0);
    drop(g);
    let g = Graph::open(&dir).expect("recover matching graph names and directories");
    assert!(has(sub(&g, "g0"), "b2"));
    assert!(has(sub(&g, "g1"), "c"));
    assert_eq!(g.named().len(), 2);
    drop(g);
    std::fs::remove_dir_all(root).unwrap();
}

/// Frozen reads include committed frames from the root and each named graph, without
/// truncating or appending to the files needed by the next writable open.
#[test]
fn a_frozen_view_replays_root_and_named_transaction_logs_without_writing() {
    let root = scratch("frozen-transactions");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    // Construct a legacy recovery image, without starting a live materialization
    // (which now refuses base rewrites until it is finished).
    g.txn
        .as_mut()
        .unwrap()
        .append(&[
            TxnOp::Insert {
                slot: None,
                triple: triple("root-txn"),
            },
            TxnOp::Insert {
                slot: Some(iri("g9")),
                triple: triple("new-named-txn"),
            },
        ])
        .unwrap();
    g.named[0]
        .1
        .txn
        .as_mut()
        .unwrap()
        .append(&[TxnOp::Insert {
            slot: None,
            triple: triple("child-txn"),
        }])
        .unwrap();
    let paths = [
        dir.join("txn.log"),
        dir.join("named/0/txn.log"),
        dir.join("wal.log"),
    ];
    let before: Vec<_> = paths.iter().map(|p| std::fs::read(p).unwrap()).collect();
    let new = is(&staging_path(&dir, "compact-new"));
    let live = is(&dir);
    fault::fail_every(move |step, p| (step == "rename" && new(p)) || (step == "clear" && live(p)));
    assert!(g
        .publish_staged_base_or_freeze(|graph, target, role| graph.save_unlocked(target, role))
        .is_err());
    assert!(fault::disarm() > 1);
    assert!(g.is_frozen());
    assert!(has(&g, "root-txn"));
    assert!(has(sub(&g, "g0"), "child-txn"));
    assert!(has(sub(&g, "g9"), "new-named-txn"));
    assert!(g
        .named()
        .iter()
        .all(|(_, sub)| sub.is_frozen() && sub.check_writable().is_err()));
    let after: Vec<_> = paths.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert_eq!(before, after, "frozen replay changed a log");
    drop(g);
    let g = Graph::open(&dir).unwrap();
    assert!(has(&g, "root-txn") && has(sub(&g, "g0"), "child-txn"));
    assert!(has(sub(&g, "g9"), "new-named-txn"));
    drop(g);
    std::fs::remove_dir_all(root).unwrap();
}

/// A named swap that unwinds still makes its root report frozen and refuse further writes.
#[test]
fn a_panicking_named_swap_freezes_the_root_and_keeps_its_data() {
    let root = scratch("named-panic");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let live = is(&dir.join("named/0"));
    fault::panic_at(move |step, p| step == "rename" && live(p));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| g.named[0].1.compact()));
    assert!(fault::disarm() > 0);
    assert!(result.is_err());
    assert!(g.is_frozen() && g.check_writable().is_err());
    assert!(g.apply_delta(&[triple("refused")], &[]).is_err());
    assert!(g
        .apply_delta_to_named(1, &[triple("refused")], &[])
        .is_err());
    assert!(g.drop_named_durable(&iri("g1")).is_err());
    assert!(g.drop_all_named_durable().is_err());
    assert!(would_block(&dir));
    drop(g);
    assert_intact(&dir);
    std::fs::remove_dir_all(root).unwrap();
}

/// A staging refusal preserves each overlay until its base has been published.
#[test]
fn retrying_a_named_compaction_after_staging_failure_keeps_logged_updates() {
    let root = scratch("named-staging-retry");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    g.compact().unwrap();
    g.apply_delta_to_named(0, &[triple("b3")], &[]).unwrap();
    let new = is(&staging_path(&dir, "compact-new"));
    fault::fail_when(move |step, p| step == "create" && new(p));
    assert!(g.compact().is_err());
    assert_eq!(fault::disarm(), 1);
    assert!(!g.is_frozen() && !sub(&g, "g0").is_frozen());
    g.compact().unwrap();
    drop(g);
    assert_intact(&dir);
    assert!(has(sub(&Graph::open(&dir).unwrap(), "g0"), "b3"));
    std::fs::remove_dir_all(root).unwrap();
}

/// Read-only replay combines per-graph logs and committed transaction frames in memory.
#[test]
fn read_only_replays_pending_logs_without_changing_their_bytes() {
    let root = scratch("read-only-logs");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    g.txn
        .as_mut()
        .unwrap()
        .append(&[
            TxnOp::Insert {
                slot: None,
                triple: triple("transaction"),
            },
            TxnOp::Delete {
                slot: Some(iri("g0")),
                triple: triple("b"),
            },
            TxnOp::Insert {
                slot: Some(iri("g0")),
                triple: triple("transaction-named"),
            },
            TxnOp::Insert {
                slot: Some(iri("fresh")),
                triple: triple("fresh"),
            },
        ])
        .unwrap();
    drop(g);
    let logs: Vec<_> = [
        dir.join("wal.log"),
        dir.join("txn.log"),
        dir.join("named/0/wal.log"),
    ]
    .into_iter()
    .map(|path| {
        let bytes = std::fs::read(&path).unwrap();
        (path, bytes)
    })
    .collect();
    for _ in 0..2 {
        let g = Graph::open_read_only(&dir).unwrap();
        assert!(has(&g, "a2") && has(&g, "transaction"));
        assert!(has(sub(&g, "g0"), "b2") && has(sub(&g, "g0"), "transaction-named"));
        assert!(!has(sub(&g, "g0"), "b"));
        assert!(has(sub(&g, "fresh"), "fresh"));
        assert!(g.check_writable().is_err());
        assert!(g
            .named()
            .iter()
            .all(|(_, sub)| sub.check_writable().is_err()));
        for (path, bytes) in &logs {
            assert_eq!(&std::fs::read(path).unwrap(), bytes);
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// Repeated root staging refusals leave both the base and logged deltas recoverable.
#[test]
fn refused_root_swap_twice_preserves_all_data_on_reopen() {
    let root = scratch("root-staging-twice");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let new = is(&staging_path(&dir, "compact-new"));
    fault::fail_every(move |step, p| step == "create" && new(p));
    for _ in 0..2 {
        assert!(g.compact().is_err());
        assert!(!g.is_frozen());
        assert!(has(&g, "a") && has(&g, "a2"));
        assert!(has(sub(&g, "g0"), "b2"));
    }
    assert_eq!(fault::disarm(), 2, "both root staging attempts must fail");
    g.apply_delta(&[triple("after-refusals")], &[]).unwrap();
    drop(g);
    assert_intact(&dir);
    assert!(has(&Graph::open(&dir).unwrap(), "after-refusals"));
    std::fs::remove_dir_all(root).unwrap();
}

/// A compaction or restore that fails part-way through writing its copy gives the space back
/// at once, and the graph keeps writing to the store it has.
#[test]
fn a_failed_staging_removes_its_partial_copy_and_keeps_the_store_writable() {
    let root = scratch("partial-copy");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let new = staging_path(&dir_lock::resolve_dir(&dir).unwrap(), "compact-new");
    for restore in [false, true] {
        // The base files are written by the time the copy publishes its graph list.
        let (list, base) = (new.join("named.bin.tmp"), new.join("dict-terms.bin"));
        fault::fail_when(move |step, p| {
            let hit = step == "rename" && p == list;
            assert!(!hit || base.exists(), "the injected failure left no partial copy");
            hit
        });
        if restore {
            let fresh = Graph::load_dataset(
                "<http://ex/a> <http://ex/p> <http://ex/o> <http://ex/g0> .",
                "nquads",
            )
            .unwrap();
            assert!(g.restore_in_place(fresh).is_err());
        } else {
            assert!(g.compact().is_err());
        }
        assert_eq!(fault::disarm(), 1);
        let left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.to_string_lossy().contains("compact-"))
            .filter(|n| root.join(n).is_dir())
            .collect();
        assert!(left.is_empty(), "left {left:?}");
        assert!(!g.is_frozen());
        g.apply_delta(&[triple("next")], &[]).unwrap();
        assert!(has(&g, "next") && has(&g, "a2"));
    }
    g.compact().unwrap();
    drop(g);
    assert_intact(&dir);
    std::fs::remove_dir_all(root).unwrap();
}

/// Asks for one barrier of a staged base ([`staged_sync`]) until dropped.
pub(super) struct Barrier;

impl Barrier {
    /// Both barriers where the platform has them: one `syncfs`, and file by file.
    const ALL: &[bool] = if cfg!(target_os = "linux") {
        &[true, false]
    } else {
        &[false]
    };

    pub(super) fn force(whole_filesystem: bool) -> Self {
        staged_sync::FORCED.set(Some(whole_filesystem));
        Self
    }
}

impl Drop for Barrier {
    fn drop(&mut self) {
        staged_sync::FORCED.set(None);
    }
}

/// Whether the platform syncs directories (`fsync_dir`): Windows writes the renames through.
pub(super) const SYNCS_DIRS: bool = !cfg!(windows);

/// How many syncs a compaction of `graphs` small named graphs makes with one of them changed.
fn compaction_syncs(graphs: usize) -> usize {
    // Two tests count the same number of graphs, and may run at once.
    let whole = staged_sync::FORCED.get() == Some(true);
    let root = scratch(&format!("sync-count-{graphs}-{whole}"));
    let dir = root.join("g");
    let nq: String = (0..graphs)
        .map(|i| format!("<http://ex/s> <http://ex/p> <http://ex/o> <http://ex/g{i}> .\n"))
        .collect();
    Graph::load_dataset(&nq, "nquads")
        .unwrap()
        .save(&dir)
        .unwrap();
    let mut g = Graph::open(&dir).unwrap();
    g.compact().unwrap();
    g.apply_delta_to_named(0, &[triple("changed")], &[])
        .unwrap();
    g.tree.removal.wait(); // else the walk meets the tree that the first compaction replaced
    crash::start(&root);
    g.compact().unwrap();
    let syncs = crash::syncs();
    crash::stop();
    drop(g);
    let g = Graph::open(&dir).unwrap();
    assert_eq!(g.named.len(), graphs);
    assert!(has(sub(&g, "g0"), "changed"));
    drop(g);
    std::fs::remove_dir_all(&root).ok();
    syncs
}

#[cfg(target_os = "linux")]
#[test]
fn one_filesystem_sync_covers_any_number_of_named_graphs() {
    let _barrier = Barrier::force(true);
    assert_eq!(compaction_syncs(2), compaction_syncs(40));
}

/// Without a filesystem-wide barrier, each packed graph costs one sync each of its base and its
/// marker, and of its directory where the platform syncs those.
#[test]
fn the_file_by_file_barrier_costs_each_graph_its_own_syncs() {
    let _barrier = Barrier::force(false);
    let each = if SYNCS_DIRS { 3 } else { 2 };
    assert_eq!(compaction_syncs(12) - compaction_syncs(2), 10 * each);
}

/// Either barrier syncs each staged file and directory exactly once, the staging directory
/// itself included, and `syncfs` runs once.
#[test]
fn a_barrier_syncs_nothing_twice() {
    for &whole in Barrier::ALL {
        let root = scratch(&format!("staged-once-{whole}"));
        let dir = root.join("g");
        let mut g = open_with_logged_update(&dir);
        let _barrier = Barrier::force(whole);
        let staged = staging_path(&dir, "compact-new");
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (log, live) = (seen.clone(), dir.clone());
        let mut publishing = false;
        fault::observe(move |step, path| {
            publishing |= step == "rename" && path == live;
            let synced = matches!(step, "file-synced" | "dir-synced" | "filesystem-synced");
            // The staging record is synced as the directory is made.
            if !publishing && synced && path.starts_with(&staged) && !path.ends_with(STAGING_MARKER)
            {
                log.borrow_mut().push((step.to_owned(), path.to_owned()));
            }
        });
        g.compact().unwrap();
        fault::disarm();
        let mut seen = seen.take();
        let steps = seen.len();
        assert!(steps > 0);
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), steps, "synced twice");
        drop(g);
        std::fs::remove_dir_all(&root).ok();
    }
}

/// Every file and directory in `dir`, itself included; `true` for a directory.
fn tree(dir: &Path) -> Vec<(bool, PathBuf)> {
    let mut paths = vec![(true, dir.to_path_buf())];
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            paths.extend(tree(&entry.path()));
        } else {
            paths.push((false, entry.path()));
        }
    }
    paths
}

/// Everything in the staged base is synced before the first publishing rename, and each
/// directory after the last name put in the staging.
#[test]
fn a_staged_base_is_durable_before_the_first_rename() {
    for &whole in Barrier::ALL {
        let root = scratch(&format!("staged-order-{whole}"));
        let dir = root.join("g");
        let mut g = open_with_logged_update(&dir);
        let staged = staging_path(&dir, "compact-new");
        let _barrier = Barrier::force(whole);
        let checked = std::rc::Rc::new(std::cell::Cell::new(false));
        let (done, live) = (checked.clone(), dir.clone());
        let mut seen: Vec<(String, PathBuf)> = Vec::new();
        fault::observe(move |step, path| {
            if step == "rename" && path == live {
                let named = seen
                    .iter()
                    .rposition(|(s, p)| s == "rename" && p.starts_with(&staged))
                    .unwrap();
                assert_eq!(
                    seen[named..].iter().any(|(s, _)| s == "filesystem-synced"),
                    whole
                );
                for (is_dir, path) in tree(&staged) {
                    if is_dir && !SYNCS_DIRS {
                        continue;
                    }
                    // The record is synced before the staging directory gets its name, and
                    // the lock file has no contents.
                    if path.ends_with(STAGING_MARKER) || path.ends_with(dir_lock::INSIDE_LOCK) {
                        continue;
                    }
                    let step = if is_dir { "dir-synced" } else { "file-synced" };
                    let synced = seen
                        .iter()
                        .rposition(|(s, p)| s == step && *p == path)
                        .unwrap_or_else(|| panic!("{} was not synced", path.display()));
                    assert!(
                        synced > named || !(is_dir || whole),
                        "{} was synced too early",
                        path.display()
                    );
                    // The barrier reports no failure to allocate a file's blocks: that is
                    // asked for through the descriptor that wrote it.
                    let started = seen[..synced]
                        .iter()
                        .any(|(s, p)| s == "writeback-started" && *p == path);
                    assert_eq!(started, whole && !is_dir, "{}", path.display());
                }
                done.set(true);
            }
            seen.push((step.to_owned(), path.to_owned()));
        });
        g.compact().unwrap();
        fault::disarm();
        assert!(checked.get());
        drop(g);
        assert_intact(&dir);
        std::fs::remove_dir_all(&root).ok();
    }
}

/// The process dies while the staged base is synced, right after (before the first rename),
/// between the renames and after them: the next open finds the whole old dataset up to the
/// first rename and the whole new one from there on.
#[test]
fn a_crash_around_the_staged_barrier_leaves_the_old_or_the_new_base() {
    for &whole in Barrier::ALL {
        for (at, is_new) in [
            ("child-synced", false),
            ("root-synced", false),
            ("first-rename", false),
            ("second-rename", true),
        ] {
            let root = scratch(&format!("staged-crash-{whole}-{at}"));
            let dir = root.join("g");
            let mut g = open_with_logged_update(&dir);
            let nq = "<http://ex/n> <http://ex/p> <http://ex/o> .\n\
                      <http://ex/m> <http://ex/p> <http://ex/o> <http://ex/fresh> .\n";
            let fresh = Graph::load_dataset(nq, "nquads").unwrap();
            let _barrier = Barrier::force(whole);
            let new_dir = staging_path(&dir, "compact-new");
            let child = new_dir.join("named").join("0");
            let (step, path) = match at {
                "child-synced" if SYNCS_DIRS => ("dir-synced", child),
                "root-synced" if SYNCS_DIRS => ("dir-synced", new_dir),
                "child-synced" => ("file-synced", child.join(STORE_MARKER)),
                "root-synced" => ("file-synced", new_dir.join("dict-meta.bin")),
                "first-rename" => ("rename", dir.clone()),
                _ => ("rename", new_dir),
            };
            fault::crash_at(move |s, p| s == step && p == path);
            assert!(g.restore_in_place(fresh).is_err(), "{at}");
            assert!(fault::disarm() > 0, "{at} never ran");
            drop(g);
            if is_new {
                let g = Graph::open(&dir).unwrap();
                assert!(has(&g, "n") && has(sub(&g, "fresh"), "m"), "{at}");
                assert!(!has(&g, "a") && g.named.len() == 1, "{at}");
            } else {
                assert_intact(&dir);
            }
            assert!(
                !staging_path(&dir, "compact-new").exists()
                    && !staging_path(&dir, "compact-old").exists(),
                "{at}"
            );
            std::fs::remove_dir_all(&root).ok();
        }
    }
}

/// A failed sync of a staged file, or of a directory by the barrier, refuses the compaction and
/// leaves the graph as it was; the syncs of what is written next are not postponed.
#[test]
fn a_failed_staged_sync_keeps_the_old_base_and_ends_the_postponement() {
    for &whole in Barrier::ALL {
        for of_file in [true, false] {
            if !of_file && !SYNCS_DIRS {
                continue;
            }
            let root = scratch(&format!("staged-fail-{whole}-{of_file}"));
            let dir = root.join("g");
            let mut g = open_with_logged_update(&dir);
            let new_dir = staging_path(&dir, "compact-new");
            let barrier = Barrier::force(whole);
            let child = new_dir.join("named").join("1");
            let (at, path) = match (of_file, whole) {
                (true, true) => ("writeback-started", child.join(STORE_MARKER)),
                (true, false) => ("file-synced", child.join(STORE_MARKER)),
                (false, _) => ("dir-synced", child),
            };
            fault::fail_when(move |step, p| step == at && p == path);
            assert!(g.compact().is_err());
            assert_eq!(fault::disarm(), 1);
            assert!(!g.is_frozen());
            assert!(!staged_sync::covers_dir(&new_dir));
            drop(barrier);
            g.compact().unwrap();
            drop(g);
            assert_intact(&dir);
            std::fs::remove_dir_all(&root).ok();
        }
    }
}

/// What is in `root` besides lock files: a store whose swaps are cleaned up is there alone.
fn entries(root: &Path) -> Vec<String> {
    std::fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.ends_with(".lock"))
        .collect()
}

/// The process dies at any step of the removal of the replaced tree: the store has the new base,
/// and the next open, or the next swap of the graph if only the removal failed, clears the rest.
#[test]
fn a_crash_at_any_step_of_a_removal_is_cleared_by_the_next_open_or_swap() {
    for reopen in [true, false] {
        let (mut nth, mut left) = (0, 0);
        loop {
            let root = scratch(&format!("removal-step-{reopen}-{nth}"));
            let dir = root.join("g");
            // `save` writes whole bases, so the replaced tree has named stores of many files.
            let mut g = open_with_logged_update(&dir);
            let steps = AtomicUsize::new(0);
            let crashed = crash_removal_at(move |_, _| steps.fetch_add(1, Ordering::SeqCst) == nth);
            g.compact().unwrap();
            g.tree.removal.wait();
            if !crashed() {
                assert!(left > 20, "only {left} of {nth} steps left anything");
                assert_eq!(entries(&root), ["g"]);
                drop(g);
                std::fs::remove_dir_all(&root).ok();
                break;
            }
            left += entries(&root).len() - 1;
            if !reopen {
                g.apply_delta(&[triple("again")], &[]).unwrap();
                g.compact()
                    .unwrap_or_else(|e| panic!("the swap after step {nth}: {e}"));
            }
            drop(g);
            assert_intact(&dir);
            assert_eq!(entries(&root), ["g"], "left after step {nth}");
            std::fs::remove_dir_all(&root).ok();
            nth += 1;
        }
    }
}

/// A named store in a tree being removed keeps its marker until its other files are gone, in
/// whatever order the filesystem lists them: without it, what a crash leaves is taken for
/// someone else's store, and the open that should clear it is refused.
#[test]
fn a_removal_takes_the_marker_of_each_store_last() {
    let root = scratch("removal-order");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let (tx, rx) = mpsc::channel();
    fault::for_removal(move || {
        fault::observe(move |step, p| {
            if step == "remove-entry" {
                tx.send(p.to_path_buf()).unwrap();
            }
        })
    });
    g.compact().unwrap();
    g.tree.removal.wait();
    fault::disarm();
    let removed: Vec<_> = rx.try_iter().collect();
    for slot in ["0", "1"] {
        let store = staging_path(&dir, "compact-old").join("named").join(slot);
        let files: Vec<_> = removed
            .iter()
            .filter(|p| p.parent() == Some(store.as_path()))
            .collect();
        assert!(files.contains(&&store.join("dict-meta.bin")));
        assert_eq!(files.last(), Some(&&store.join(STORE_MARKER)));
    }
    drop(g);
    std::fs::remove_dir_all(&root).ok();
}

/// Holds the removal of the tree the next swap replaces until the returned channel is sent to
/// (or dropped, or a test that waits for the wrong thing has waited long enough to fail).
#[cfg(not(windows))]
fn hold_removal() -> mpsc::Sender<()> {
    let (release, held) = mpsc::channel::<()>();
    fault::for_removal(move || {
        held.recv_timeout(Duration::from_secs(10)).ok();
    });
    release
}

/// Runs `wait` while a removal is held, and after a moment checks `meanwhile` and lets the
/// removal go: `wait` must not have returned before.
#[cfg(not(windows))]
fn returns_only_after<T>(
    release: mpsc::Sender<()>,
    meanwhile: impl FnOnce() + Send,
    wait: impl FnOnce() -> T,
) -> T {
    let released = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            meanwhile();
            released.store(true, Ordering::SeqCst);
            release.send(()).ok();
        });
        let result = wait();
        assert!(released.load(Ordering::SeqCst), "did not wait");
        result
    })
}

/// A swap returns before the tree it replaced is gone, and the graph reads and writes meanwhile;
/// the next swap waits for the removal.
#[cfg(not(windows))]
#[test]
fn a_swap_leaves_the_removal_to_run_and_the_next_swap_waits_for_it() {
    let root = scratch("removal-behind");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let old = staging_path(&dir, "compact-old");
    let release = hold_removal();
    g.compact().unwrap();
    assert!(old.exists(), "the swap waited for the removal");
    assert!(has(&g, "a2") && has(sub(&g, "g0"), "b2"));
    g.apply_delta(&[triple("during")], &[]).unwrap();
    std::fs::write(old.join("held"), "").unwrap();
    let untouched = || assert!(old.join("held").exists(), "the next swap did not wait");
    returns_only_after(release, untouched, || g.compact()).unwrap();
    g.apply_delta(&[triple("last")], &[]).unwrap();
    drop(g);
    assert_eq!(entries(&root), ["g"]);
    assert_intact(&dir);
    let g = Graph::open(&dir).unwrap();
    assert!(has(&g, "during") && has(&g, "last"));
    drop(g);
    std::fs::remove_dir_all(&root).unwrap();
}

/// Dropping the graph waits for the removal, also while a fork keeps the store's files mapped;
/// until then nobody else gets the store.
#[cfg(not(windows))]
#[test]
fn dropping_the_graph_waits_for_the_removal_under_the_lock() {
    for forked in [false, true] {
        let root = scratch(&format!("removal-drop-{forked}"));
        let dir = root.join("g");
        let mut g = open_with_logged_update(&dir);
        let before = forked.then(|| g.fork());
        let release = hold_removal();
        g.compact().unwrap();
        let after = forked.then(|| g.fork());
        let dropping = std::thread::spawn(move || drop(g));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!dropping.is_finished(), "did not wait");
        assert!(would_block(&dir), "the store was let go during the removal");
        release.send(()).unwrap();
        dropping.join().unwrap();
        assert_eq!(entries(&root), ["g"]);
        for view in [before, after].into_iter().flatten() {
            assert!(has(&view, "a2") && has(sub(&view, "g0"), "b2"));
        }
        assert_intact(&dir);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

/// The removal itself holds the store's lock to its end, whatever else still does.
#[cfg(not(windows))]
#[test]
fn a_removal_holds_the_lock_without_the_graph() {
    let root = scratch("removal-lock");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let (release, held) = mpsc::channel::<()>();
    let (begin, begun) = mpsc::channel::<()>();
    fault::for_removal(move || {
        let mut first = Some((begin, held));
        fault::observe(move |step, _| {
            if let Some((begin, held)) = first.take_if(|_| step == "remove-entry") {
                begin.send(()).ok();
                held.recv_timeout(Duration::from_secs(10)).ok();
            }
        });
    });
    g.compact().unwrap();
    let tree = Arc::clone(&g.tree);
    drop(g);
    begun.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(would_block(&dir), "the store was let go during the removal");
    release.send(()).unwrap();
    tree.removal.wait();
    assert_intact(&dir);
    drop(tree);
    std::fs::remove_dir_all(&root).unwrap();
}

/// The replaced tree holds what a vacuum erases: the vacuum returns once it is gone.
#[cfg(not(windows))]
#[test]
fn a_vacuum_waits_for_the_removal() {
    let root = scratch("removal-vacuum");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    returns_only_after(hold_removal(), || (), || g.vacuum()).unwrap();
    assert_eq!(entries(&root), ["g"]);
    drop(g);
    std::fs::remove_dir_all(&root).unwrap();
}

/// A named graph's own swap leaves nothing being removed inside the root, whose next swap walks
/// it.
#[cfg(not(windows))]
#[test]
fn a_named_swap_removes_its_old_tree_before_it_returns() {
    let root = scratch("removal-named");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    returns_only_after(hold_removal(), || (), || g.named[0].1.compact()).unwrap();
    assert!(!staging_path(&dir.join("named").join("0"), "compact-old").exists());
    drop(g);
    assert_intact(&dir);
    std::fs::remove_dir_all(&root).unwrap();
}

/// A swap puts the new base in place with the group and permissions of the directory it
/// replaces.
#[cfg(unix)]
#[test]
fn a_swap_keeps_the_directorys_permissions() {
    use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
    let root = scratch("mode");
    let dir = root.join("g");
    let mut g = open_with_logged_update(&dir);
    let mode = || dir.metadata().unwrap().mode() & 0o7777;
    // Another group where the test may give one (as root); its own otherwise.
    let _ = chown(&dir, None, Some(12345));
    let group = dir.metadata().unwrap().gid();
    for expected in [0o700, 0o770] {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(expected)).unwrap();
        g.compact().unwrap();
        assert_eq!(mode(), expected, "compact: {:o}", mode());
        let fresh = g.fork();
        g.restore_in_place(fresh).unwrap();
        assert_eq!(mode(), expected, "restore: {:o}", mode());
        assert_eq!(dir.metadata().unwrap().gid(), group);
    }
    drop(g);
    assert_intact(&dir);
    std::fs::remove_dir_all(&root).ok();
}

/// A group that could not be given the directory gets what everyone else has: no more, and no
/// less.
#[cfg(unix)]
#[test]
fn another_group_gets_no_more_than_everyone_had() {
    for (mode, expected) in [
        (0o700, 0o700),
        (0o750, 0o700),
        (0o755, 0o755),
        (0o775, 0o755),
        (0o2771, 0o711),
        (0o705, 0o700),
        (0o1777, 0o1777),
    ] {
        let got = mode_for_another_group(mode);
        assert_eq!(got, expected, "{mode:o} became {got:o}");
    }
}

/// The same, on a directory: `/` belongs to a group an ordinary user is not in. As root, which
/// may give any group, only the ordinary case is checked.
#[cfg(unix)]
#[test]
fn a_refused_group_leaves_the_directory_as_open_as_to_everyone() {
    use std::os::unix::fs::MetadataExt;
    let root = scratch("refused-group");
    let (new, like) = (root.join("new"), Path::new("/").metadata().unwrap());
    create_dir_like(&new, Path::new("/")).unwrap();
    let got = new.metadata().unwrap();
    let mut expected = (like.mode() & 0o7777) | 0o700;
    if got.gid() != like.gid() {
        expected = mode_for_another_group(expected);
    }
    assert_eq!(got.mode() & 0o7777, expected, "{:o}", got.mode());
    std::fs::remove_dir_all(&root).ok();
}

/// A mode that is right already is not set again (a mount with one fixed mode refuses that):
/// setting it would move the change time.
#[cfg(unix)]
#[test]
fn a_mode_that_is_right_is_not_set_again() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = scratch("same-mode");
    std::fs::set_permissions(&root, PermissionsExt::from_mode(0o750)).unwrap();
    let dir = std::fs::File::open(&root).unwrap();
    let changed = || {
        let meta = dir.metadata().unwrap();
        (meta.ctime(), meta.ctime_nsec())
    };
    let before = changed();
    std::thread::sleep(std::time::Duration::from_millis(50));
    take_group_and_mode(&dir, &root.metadata().unwrap()).unwrap();
    assert_eq!(changed(), before, "the mode was set again");
    std::fs::remove_dir_all(&root).ok();
}

/// The new base's directory is its owner's alone from the start, and a link put in its place
/// before it takes the old one's permissions refuses the swap: the link's target keeps its own.
#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_new_directory_is_not_followed() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = scratch("adopt-link");
    let (dir, target) = (root.join("g"), root.join("target"));
    let mut g = open_with_logged_update(&dir);
    std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, PermissionsExt::from_mode(0o700)).unwrap();
    let link = staging_scratch(&staging_path(&dir, "compact-new"));
    let made = std::rc::Rc::new(std::cell::Cell::new(None));
    let (seen, at, link_to) = (made.clone(), is(&link), target.clone());
    fault::observe(move |step, path| {
        if step == "adopt" && at(path) {
            seen.set(Some(path.metadata().unwrap().mode() & 0o7777));
            std::fs::remove_dir(path).unwrap();
            std::os::unix::fs::symlink(&link_to, path).unwrap();
        }
    });
    let swapped = g.compact();
    fault::disarm();
    assert_eq!(made.get(), Some(0o700), "the mode it was made with");
    assert!(swapped.is_err(), "the link was followed");
    assert_eq!(target.metadata().unwrap().mode() & 0o7777, 0o700);
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    drop(g);
    // Never made by the store, so it is left for its operator to remove.
    std::fs::remove_file(&link).unwrap();
    assert_intact(&dir);
    std::fs::remove_dir_all(&root).ok();
}

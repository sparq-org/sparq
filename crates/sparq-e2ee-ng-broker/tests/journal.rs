//! What a broker with a journal still knows after a restart.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig};
use std::fs;
use std::path::Path;

fn open(path: &Path) -> World {
    World::with(Broker::open(BrokerConfig::default(), path).unwrap())
}

fn refusal(path: &Path) -> String {
    Broker::open(BrokerConfig::default(), path)
        .unwrap_err()
        .to_string()
}

/// Everything a reader and the admin can see of a topic.
fn view(w: &World, r: &Repo) -> impl PartialEq + std::fmt::Debug {
    let mut p = w.reader(r);
    let page = p.page(r, None);
    let status = p.call(r.status()).unwrap();
    let blocks = p.fetch(r, &page.block_ids);
    (page.events, page.block_ids, page.retired_by, status, blocks)
}

#[test]
fn a_restart_changes_nothing_but_the_cursors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let w = open(&path);
    let (r, s) = (Repo::new(), Repo::new());
    let mut p = w.publisher(&r);
    let root = r.block(b"a");
    p.publish(&r, &root);
    p.ok(r.pin(true));
    let (next, advance) = r.next_epoch(false);
    p.ok(Request::EpochAdvance(advance));
    let mut q = w.publisher(&next);
    q.publish(&next, &next.block(b"b"));
    q.call(next.put(&[next.block(b"unannounced")])).unwrap();
    let cursor = q.publish(&next, &next.block(b"c"));
    w.publisher(&s).publish(&s, &s.block(b"d"));
    let before = [&r, &next, &s].map(|t| view(&w, t));
    drop((p, q, w));

    // The first start writes the journal anew, and the second one reads that.
    assert_eq!([&r, &next, &s].map(|t| view(&open(&path), t)), before);
    let w = open(&path);
    assert_eq!([&r, &next, &s].map(|t| view(&w, t)), before);
    let mut q = w.reader(&next);
    let page = q.page(&next, Some(cursor));
    assert_eq!(
        page.events.len(),
        2,
        "an old cursor starts from the beginning"
    );
    // The topic still belongs to its admin, and the old one is still retired.
    let mallory = Repo {
        topic: s.topic,
        epoch: s.epoch,
        ..Repo::new()
    };
    let refused = w.peer().open(mallory.grant(), &mallory.publisher);
    assert_eq!(refused, Err(ErrorCode::NotAdmitted));
    let refused = w.publisher(&r).call(r.put(&[r.block(b"z")]));
    assert_eq!(refused, Err(ErrorCode::Retired));
}

#[test]
fn a_torn_last_record_is_dropped_and_appending_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let r = Repo::new();
    let w = open(&path);
    let mut p = w.publisher(&r);
    let a = r.block(b"a");
    p.publish(&r, &a);
    let whole = fs::read(&path).unwrap().len();
    p.call(r.put(&[r.block(b"b"), r.block(b"c")])).unwrap();
    drop((p, w));
    let full = fs::read(&path).unwrap();
    for cut in (whole..full.len())
        .step_by(97)
        .chain([whole + 1, whole + 47, full.len() - 1])
    {
        fs::write(&path, &full[..cut]).unwrap();
        let w = open(&path);
        assert_eq!(
            w.broker.lock().unwrap().dropped_on_open(),
            (cut - whole) as u64
        );
        let mut p = w.publisher(&r);
        assert_eq!(
            p.page(&r, None).block_ids,
            [a.id()],
            "cut at {cut}: both or neither"
        );
        let d = r.block(b"d");
        p.publish(&r, &d);
        drop((p, w));
        let w = open(&path);
        assert_eq!(w.reader(&r).page(&r, None).block_ids, [a.id(), d.id()]);
    }
    // The last record is complete but was not all written.
    let mut torn = full.clone();
    *torn.last_mut().unwrap() ^= 1;
    fs::write(&path, &torn).unwrap();
    assert_eq!(open(&path).reader(&r).page(&r, None).block_ids, [a.id()]);
}

#[test]
fn an_empty_file_is_a_new_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    fs::write(&path, b"").unwrap();
    drop(open(&path));
    drop(open(&path));
}

/// Cutting at damage in the middle would silently lose acknowledged uploads.
#[test]
fn damage_before_the_last_record_refuses_to_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let r = Repo::new();
    let w = open(&path);
    let mut p = w.publisher(&r);
    let start = fs::read(&path).unwrap().len();
    p.publish(&r, &r.block(b"a"));
    drop((p, w));
    let full = fs::read(&path).unwrap();
    for at in [start, start + 7, start + 10, start + 20, start + 60] {
        let mut bad = full.clone();
        bad[at] ^= 1;
        fs::write(&path, &bad).unwrap();
        assert!(refusal(&path).contains("damaged"), "byte {at}");
        assert_eq!(fs::read(&path).unwrap(), bad, "left for inspection");
    }
    fs::write(&path, b"something else entirely").unwrap();
    assert!(refusal(&path).contains("not a broker journal"));
}

/// Whole records that do not follow from those before them are damage, too.
#[test]
fn a_journal_with_a_repeated_record_refuses_to_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let r = Repo::new();
    let length = || fs::metadata(&path).unwrap().len() as usize;
    let w = open(&path);
    let mut p = w.publisher(&r);
    let root = r.block(b"a");
    let mut ends = vec![length()];
    p.call(r.put(std::slice::from_ref(&root))).unwrap();
    ends.push(length());
    p.call(Request::PublishEvent(r.announce(&root))).unwrap();
    ends.push(length());
    drop((p, w));
    let full = fs::read(&path).unwrap();
    for record in ends.windows(2) {
        let again = [&full[..], &full[record[0]..record[1]]].concat();
        fs::write(&path, &again).unwrap();
        assert!(refusal(&path).contains("damaged"), "{record:?}");
    }
    fs::write(&path, &full).unwrap();
    open(&path);
}

#[test]
fn a_journal_has_one_user() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let w = open(&path);
    assert!(refusal(&path).contains("in use"));
    drop(w);
    open(&path);
}

#[test]
fn limits_apply_to_uploads_not_to_what_is_already_stored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let r = Repo::new();
    let a = r.block(b"a");
    open(&path).publisher(&r).publish(&r, &a);
    let cfg = BrokerConfig {
        max_topic_bytes: 1,
        max_total_bytes: 1,
        ..Default::default()
    };
    let w = World::with(Broker::open(cfg, &path).unwrap());
    let mut p = w.publisher(&r);
    assert_eq!(p.fetch(&r, &[a.id()]), std::slice::from_ref(&a));
    assert_eq!(
        p.call(r.put(&[r.block(b"b")])),
        Err(ErrorCode::QuotaExceeded)
    );
    let (stored, duplicate) = (0, 1);
    let again = p.call(r.put(std::slice::from_ref(&a)));
    assert_eq!(again, Ok(Response::Stored { stored, duplicate }));
}

/// Also if the journal is too small to be written again for it.
#[test]
fn what_expired_does_not_come_back_with_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let w = open(&path);
    let r = Repo::new();
    w.publisher(&r).publish(&r, &r.block(b"a"));
    let before = fs::metadata(&path).unwrap().len();
    w.wait(BrokerConfig::default().unpinned_ttl_secs);
    let report = w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
    assert_eq!(report.blocks, 1);
    assert!(fs::metadata(&path).unwrap().len() > before);
    drop(w);
    assert_eq!(open(&path).peer().call(r.open()), Err(ErrorCode::NotFound));
}

#[test]
fn expired_blocks_leave_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let w = open(&path);
    let (r, kept) = (Repo::new(), Repo::new());
    let mut p = w.publisher(&r);
    for i in 0..40 {
        p.publish(&r, &r.block(&vec![i; 50_000]));
    }
    let mut q = w.publisher(&kept);
    q.publish(&kept, &kept.block(b"k"));
    q.ok(kept.pin(true));
    let before = view(&w, &kept);
    let large = fs::metadata(&path).unwrap().len();
    w.wait(BrokerConfig::default().unpinned_ttl_secs);
    w.broker.lock().unwrap().collect_garbage(w.now()).unwrap();
    let small = fs::metadata(&path).unwrap().len();
    assert!(small * 100 < large, "{small} of {large}");
    // The file in place now is the one that is appended to.
    let more = kept.block(b"more");
    q.publish(&kept, &more);
    drop((p, q, w));
    let w = open(&path);
    assert_eq!(w.peer().call(r.open()), Err(ErrorCode::NotFound));
    let ids = w.reader(&kept).page(&kept, None).block_ids;
    assert_eq!(ids.len(), 2);
    assert_ne!(view(&w, &kept), before);
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_the_journal() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let _w = open(&path);
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_journal_that_cannot_be_created_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing").join("j");
    assert!(Broker::open(BrokerConfig::default(), &path).is_err());
}

/// Or it would be taken for a new journal, and replaced.
#[cfg(unix)]
#[test]
fn what_cannot_be_read_is_left_alone() {
    use std::os::unix::{fs::FileTypeExt, net::UnixListener};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let _socket = UnixListener::bind(&path).unwrap();
    refusal(&path);
    assert!(fs::metadata(&path).unwrap().file_type().is_socket());
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_names_the_same_journal() {
    let dir = tempfile::tempdir().unwrap();
    let (path, link) = (dir.path().join("j"), dir.path().join("link"));
    let w = open(&path);
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(refusal(&link).contains("in use"));
    drop(w);
    let r = Repo::new();
    open(&link).publisher(&r).publish(&r, &r.block(b"a"));
    assert_eq!(open(&path).reader(&r).page(&r, None).events.len(), 1);
}

#[test]
fn a_block_over_a_lowered_limit_refuses_to_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let r = Repo::new();
    let block = r.block(&[1; 5000]);
    open(&path).publisher(&r).publish(&r, &block);
    let mut cfg = BrokerConfig::default();
    cfg.limits.max_block_bytes = block.bytes().len() as u64 - 1;
    let error = Broker::open(cfg.clone(), &path).unwrap_err().to_string();
    assert!(error.contains("over the block limit"), "{error}");
    cfg.limits.max_block_bytes += 1;
    Broker::open(cfg, &path).unwrap();
}

#[test]
fn a_topic_that_was_unpinned_still_has_its_admin_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j");
    let r = Repo::new();
    let w = open(&path);
    let mut p = w.publisher(&r);
    for pinned in [true, false, true, false] {
        p.ok(r.pin(pinned));
    }
    drop((p, w));
    // Twice: the second start reads what the first one wrote.
    drop(open(&path));
    let w = open(&path);
    w.broker.lock().unwrap().collect_garbage(u64::MAX).unwrap();
    // A reader cannot create it, so this is the topic itself.
    let status = w.reader(&r).call(r.status());
    let empty = Response::PinStatus {
        pinned: false,
        blocks: 0,
        bytes: 0,
    };
    assert_eq!(status, Ok(empty));
    let mallory = Repo {
        topic: r.topic,
        epoch: r.epoch,
        ..Repo::new()
    };
    let refused = w.peer().open(mallory.grant(), &mallory.publisher);
    assert_eq!(refused, Err(ErrorCode::NotAdmitted));
}

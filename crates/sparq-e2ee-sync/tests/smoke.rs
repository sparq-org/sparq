mod common;
use common::*;
use sparq_e2ee_sync::MemoryStore;

#[test]
fn two_members_end_up_with_the_same_results() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.founder();
    let mut b = world.open(MemoryStore::default(), 1);
    insert(&mut a, 1, 1);
    let report = sync(&mut a, &broker);
    assert!(report.complete, "{report:?}");
    assert_eq!(report.published.len(), 2);
    let report = sync(&mut b, &broker);
    assert_eq!(report.accepted.len(), 2);
    assert_eq!(rows(&a), rows(&b));
    b.edit([quad(2, 2)], [quad(1, 1)]).unwrap();
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    assert_eq!(rows(&a), rows(&b));
    assert_eq!(rows(&a).len(), 1);
    assert_eq!(a.frontier(), b.frontier());
}

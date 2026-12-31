//! Members converge, whatever the links and the broker's memory do.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::BrokerTransport;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig};
use sparq_e2ee_sync::{
    Client, Connection, ConnectionLimits, Error, MemoryStore, Settings, SKOLEM_BASE,
};
use std::io;
use std::sync::{Arc, Mutex};

#[test]
fn members_get_the_same_results_with_the_same_label() {
    let world = World::new(2);
    let broker = broker();
    let (mut a, mut b) = (world.client(0), world.client(1));
    insert(&mut a, 1, 1);
    let report = sync(&mut a, &broker);
    assert!(report.complete, "{report:?}");
    assert_eq!(report.published.len(), 1);
    assert_eq!(sync(&mut b, &broker).accepted.len(), 1);
    assert_eq!(rows(&a), rows(&b));

    b.edit([quad(2, 2)], [quad(1, 1)]).unwrap();
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    assert_eq!(rows(&a), rows(&b));
    assert_eq!(rows(&a).len(), 1);
    let answer = a.query("ASK { ?s ?p 2 }", &unlimited()).unwrap();
    assert_eq!(Some(&answer.at), b.frontier());
    assert!(answer.gaps.is_empty());
}

#[test]
fn updates_run_once_and_blank_nodes_become_the_same_iris_everywhere() {
    let world = World::new(2);
    let broker = broker();
    let (mut a, mut b) = (world.client(0), world.client(1));
    let request = "INSERT DATA { _:x <urn:p> 1 . _:y <urn:p> 2 }";
    a.update(request, &unlimited()).unwrap().unwrap();
    a.update(
        "INSERT { ?s <urn:r> ?r } WHERE { ?s <urn:p> 1 . BIND(RAND() AS ?r) }",
        &unlimited(),
    )
    .unwrap()
    .unwrap();
    assert!(a
        .update("DELETE WHERE { <urn:none> ?p ?o }", &unlimited())
        .unwrap()
        .is_none());
    assert!(matches!(
        a.update("CLEAR ALL", &unlimited()),
        Err(Error::Update(_))
    ));
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    assert_eq!(rows(&a), rows(&b));
    assert_eq!(rows(&a).len(), 3);
    assert!(rows(&a).iter().all(|row| row.contains(SKOLEM_BASE)));

    // An IRI that stood for a blank node can be named again after its deletion.
    let query = "SELECT ?s WHERE { ?s <urn:p> 2 }";
    let node = b.query(query, &unlimited()).unwrap().result.rows[0][0]
        .clone()
        .unwrap();
    b.update("DELETE WHERE { ?s <urn:p> 2 }", &unlimited())
        .unwrap()
        .unwrap();
    b.update(&format!("INSERT DATA {{ {node} <urn:p> 3 }}"), &unlimited())
        .unwrap()
        .unwrap();
    let made_up = format!("INSERT DATA {{ <{SKOLEM_BASE}x> <urn:p> 3 }}");
    assert!(matches!(
        b.update(&made_up, &unlimited()),
        Err(Error::Update(_))
    ));
}

/// A connection that ends after some frames.
struct Ends<T>(T, usize);

impl<T: BrokerTransport> BrokerTransport for Ends<T> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.1 = self.1.checked_sub(1).ok_or(io::ErrorKind::BrokenPipe)?;
        self.0.send(frame)
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.0.recv()
    }
}

#[test]
fn what_came_before_an_error_is_in_the_next_report() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    let news = [1, 2, 3].map(|i| insert(&mut a, i, i));
    sync(&mut a, &broker);
    let mut early = 0;
    for frames in 1.. {
        let mut b = world.client(1);
        let limits = ConnectionLimits::default();
        let first = Connection::open(Ends(link(&broker), frames), limits)
            .and_then(|mut connection| b.sync(&mut connection, NOW));
        if let Ok(report) = first {
            assert_eq!(report.accepted, news.into());
            break;
        }
        early += usize::from(b.frontier().is_some_and(|label| !label.frontier.is_empty()));
        assert_eq!(sync(&mut b, &broker).accepted, news.into());
        assert_eq!(sync(&mut b, &broker).accepted, [].into());
    }
    assert!(early > 0);
}

#[test]
fn two_first_commits_both_count() {
    let world = World::new(3);
    let broker = broker();
    let (mut a, mut b, mut c) = (world.client(0), world.client(1), world.client(2));
    let first = [insert(&mut a, 1, 1), insert(&mut b, 2, 2)];
    assert_ne!(a.frontier(), b.frontier());
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    let report = sync(&mut c, &broker);
    assert_eq!(report.accepted, first.into());
    for client in [&a, &b, &c] {
        assert_eq!(rows(client).len(), 2);
        assert_eq!(rows(client), rows(&c));
        assert_eq!(client.frontier(), c.frontier());
        assert_eq!(client.frontier().unwrap().frontier.len(), 2);
    }
    // The next commit joins them.
    insert(&mut c, 3, 3);
    assert_eq!(c.frontier().unwrap().frontier.len(), 1);
    sync(&mut c, &broker);
    sync(&mut a, &broker);
    assert_eq!(rows(&a), rows(&c));
}

/// Members edit, sync over bad links and are reopened, in an order that the seed
/// decides, while the broker restarts from its journal or from nothing.
fn converge(seed: u64, journal: bool) {
    let mut rng = Rng::new(seed);
    let dir = tempfile::tempdir().unwrap();
    let start = || -> SharedBroker {
        let config = BrokerConfig::default();
        let broker = if journal {
            Broker::open(config, &dir.path().join("journal")).unwrap()
        } else {
            Broker::new(config).unwrap()
        };
        Arc::new(Mutex::new(broker))
    };
    let world = World::new(3);
    let mut broker = start();
    let disks: Vec<Disk> = (0..3).map(|_| Disk::default()).collect();
    let mut clients: Vec<_> = (0..3).map(|m| world.open(disks[m].clone(), m)).collect();
    for _ in 0..40 {
        let who = rng.below(3) as usize;
        match rng.below(10) {
            0..=4 => {
                let mut any = || quad(rng.below(5), rng.below(5));
                clients[who].edit([any()], [any()]).unwrap();
            }
            5..=7 => {
                sync_unreliably(&mut clients[who], &broker, &mut rng);
            }
            8 => clients[who] = world.open(disks[who].clone(), who),
            _ => {
                drop(broker);
                broker = start();
            }
        }
    }
    for _ in 0..2 {
        for client in &mut clients {
            sync_unreliably(client, &broker, &mut rng);
        }
    }
    for client in &clients {
        assert_eq!(rows(client), rows(&clients[0]), "seed {seed}");
        assert_eq!(client.frontier(), clients[0].frontier(), "seed {seed}");
        assert!(
            client.gaps().is_empty() && client.unpublished().is_empty(),
            "seed {seed}"
        );
        assert_eq!(client.lost_writes().unwrap(), vec![], "seed {seed}");
    }
}

#[test]
fn members_converge_over_unreliable_links_and_broker_restarts() {
    for seed in 1..=6 {
        converge(seed, true);
    }
}

#[test]
fn members_restore_a_broker_that_lost_everything() {
    for seed in 101..=106 {
        converge(seed, false);
    }
}

#[test]
fn a_new_member_replays_all_epochs() {
    let mut world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 0, 0);
    for epoch in 1..=3 {
        sync(&mut a, &broker);
        let keys = world.add_epoch(epoch);
        world
            .begin(&mut a, keys, &[0, 1], HistoryPolicy::ForwardOnly)
            .unwrap();
        insert(&mut a, epoch, 0);
    }
    sync(&mut a, &broker);
    let access: Vec<_> = (0..4).map(|keys| world.publisher(keys, 1)).collect();
    let store = MemoryStore::default();
    let mut b = Client::open(store, world.branch(), &access, Settings::default()).unwrap();
    let report = sync(&mut b, &broker);
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&b), rows(&a));
    assert_eq!(rows(&b).len(), 4);
    assert_eq!(b.frontier(), a.frontier());
}

/// The engine contacts other servers for `SERVICE` if some crate in the build turns that
/// on, and would send them rows. So no request with one gets that far.
#[test]
fn a_request_that_would_leave_the_machine_is_refused() {
    let world = World::new(1);
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    let service = "SERVICE SILENT <http://127.0.0.1:1/> { ?s ?p ?o }";
    for pattern in [
        service.to_owned(),
        format!("?s ?p ?o {{ SELECT ?s {{ {service} }} }}"),
        format!("GRAPH ?g {{ {{ ?s ?p ?o }} UNION {{ {service} }} }}"),
        format!("?s ?p ?o FILTER(1 = 2 || NOT EXISTS {{ {service} }})"),
        format!("?s ?p ?o OPTIONAL {{ ?o ?p ?x FILTER EXISTS {{ {service} }} }}"),
        format!("?s ?p ?o MINUS {{ {service} }}"),
        format!("?s ?p ?o BIND(IF(EXISTS {{ {service} }}, 1, 2) AS ?x)"),
    ] {
        for query in ["SELECT * WHERE", "ASK"] {
            let e = a.query(&format!("{query} {{ {pattern} }}"), &unlimited());
            assert!(e.unwrap_err().to_string().contains("SERVICE"), "{pattern}");
        }
        let request = format!(
            "INSERT DATA {{ <urn:a> <urn:b> 1 }} ; DELETE {{ ?s ?p ?o }} WHERE {{ {pattern} }}"
        );
        let e = a.update(&request, &unlimited()).unwrap_err();
        assert!(e.to_string().contains("SERVICE"), "{request}: {e}");
    }
    let order = format!("SELECT ?s {{ ?s ?p ?o }} GROUP BY ?s ORDER BY (EXISTS {{ {service} }})");
    let e = a.query(&order, &unlimited()).unwrap_err();
    assert!(e.to_string().contains("SERVICE"), "{e}");
    let e = a.update("LOAD SILENT <http://127.0.0.1:1/>", &unlimited());
    assert!(e.unwrap_err().to_string().contains("LOAD"));

    // The word alone is no reason.
    let query = "SELECT ?SERVICE { ?SERVICE ?p ?o FILTER(?o != 'SERVICE <x> { }') } # SERVICE";
    assert_eq!(a.query(query, &unlimited()).unwrap().result.rows.len(), 1);
    assert_eq!(rows(&a).len(), 1);
}

use super::*;
use crate::store::{
    history::{self, VersionFields},
    CompositeStore, InMemoryBlobStore, ResourceMeta, SparqClient,
};
use std::path::PathBuf;

const ORIGINAL: &str = "https://pod.example/item";
const COLD: &str = "https://pod.example/unrelated";

fn meta(key: &str) -> ResourceMeta {
    ResourceMeta {
        content_type: "text/plain".into(),
        blob_key: sparq_lws_blob_key::format([key.as_bytes()[0]; 16], false, false),
        etag: format!("\"{key}\""),
        append_seq: 0,
        last_modified: None,
    }
}

async fn unopened(index: &EmbeddedSparqClient) -> bool {
    index
        .actor
        .call(|graph| {
            let name = oxrdf::Term::NamedNode(oxrdf::NamedNode::new(COLD).unwrap());
            let i = graph
                .named_graph_index(&name)
                .expect("unrelated slot was removed");
            Ok(!graph.named()[i].1.is_open())
        })
        .await
        .unwrap()
}

async fn check_members(index: &EmbeddedSparqClient) {
    let (maintained, scanned) = index
        .actor
        .call(|g| Ok((g.version_members.clone(), super::super::version_names(g))))
        .await
        .unwrap();
    assert_eq!(maintained, scanned);
}

/// A replica that starts from the snapshot `image`.
fn replica(
    image: &Path,
    data: &Path,
) -> (
    LdpState<CompositeStore<EmbeddedSparqClient, InMemoryBlobStore>>,
    EmbeddedSparqClient,
    ReplicaAccess,
) {
    let graph = Graph::bootstrap_replica(&image.join("index"), &data.join("index")).unwrap();
    let index = EmbeddedSparqClient::over(graph).unwrap();
    let store = CompositeStore::new(index.clone(), InMemoryBlobStore::new());
    let mut state = LdpState::new(store, "https://pod.example");
    let drain = Drain::new(None).unwrap();
    drain.ready(|| None);
    state.drain = Some(drain);
    #[cfg(feature = "sparql-endpoint")]
    {
        assert!(ReplicaAccess::for_server(&state).is_err());
        state
            .set_sparql_limits(crate::SparqlLimits::replica())
            .unwrap();
    }
    let access = ReplicaAccess::for_server(&state).unwrap().unwrap();
    (state, index, access)
}

fn writer(data: &Path) -> EmbeddedSparqClient {
    std::fs::write(data.join("format.json"), "{}").unwrap();
    EmbeddedSparqClient::open_shipping_writer(data, Default::default()).unwrap()
}

async fn image(writer: &EmbeddedSparqClient) -> PathBuf {
    let id = writer.snapshot().await.unwrap();
    writer.shipping_image(&id).unwrap().unwrap().0
}

/// Everything kept beside the graph follows a newer snapshot, and nothing else is accepted.
#[tokio::test]
async fn a_newer_snapshot_replaces_what_the_actor_remembers() {
    let data = tempfile::tempdir().unwrap();
    let writer = writer(data.path());
    let version = |name: &str| format!("{}{name}", history::version_dir(ORIGINAL));
    let retain = |name: &'static str| {
        let (writer, member) = (writer.clone(), version(name));
        async move {
            let fields = VersionFields {
                original: ORIGINAL.to_string(),
                max_versions: 5,
            };
            writer
                .replace_meta_retaining(ORIGINAL, meta(name), &member, fields)
                .await
                .unwrap();
        }
    };
    writer.put_meta(ORIGINAL, meta("original")).await.unwrap();
    writer.put_meta(COLD, meta("cold")).await.unwrap();
    retain("first").await;
    let old = image(&writer).await;
    let copy = tempfile::tempdir().unwrap();
    let (_state, index, access) = replica(&old, copy.path());
    // The references are derived on demand, so ask for them before the change too.
    let cold = || async {
        let key = meta("cold").blob_key;
        let asked = index.actor.call(move |graph| graph.blob_referenced(&key));
        asked.await.unwrap()
    };
    assert!(cold().await);

    writer.delete_meta(&version("first")).await.unwrap();
    writer.delete_meta(COLD).await.unwrap();
    retain("second").await;
    let new = image(&writer).await;
    let history = access.advance(&index, new.clone()).await.unwrap();
    let head = writer.ship_reader().unwrap().head().unwrap();
    assert_eq!(history, head.history);
    check_members(&index).await;
    let members: Vec<_> = index
        .versions(Some(ORIGINAL))
        .await
        .unwrap()
        .into_iter()
        .map(|v| v.member)
        .collect();
    assert_eq!(members, [version("second")]);
    assert!(!cold().await);
    assert!(index.get_meta(COLD).await.is_err());

    // An older snapshot lacks commits of this replica, and another client is not its index.
    assert!(access.advance(&index, old).await.is_err());
    assert!(access.advance(&writer, new).await.is_err());
    assert_eq!(index.replica_history().await.unwrap(), history);
    check_members(&index).await;
}

#[tokio::test]
async fn apply_updates_version_members_without_opening_other_named_slots() {
    let data = tempfile::tempdir().unwrap();
    let writer = writer(data.path());
    writer.put_meta(COLD, meta("cold")).await.unwrap();
    writer.put_meta(ORIGINAL, meta("original")).await.unwrap();
    assert!(writer.replica_history().await.is_err());
    let copy = tempfile::tempdir().unwrap();
    let (state, index, access) = replica(&image(&writer).await, copy.path());
    let drain = state.drain.clone().unwrap();
    assert!(unopened(&index).await);

    let feed = writer.ship_reader().unwrap();
    let mut position = index.replica_history().await.unwrap().position();
    let scans = || {
        index
            .actor
            .call(|_| Ok(super::super::VERSION_SCANS.with(|n| n.get())))
    };
    let before = scans().await.unwrap();
    let mut ordinary = meta("ordinary");
    ordinary.etag = format!("\"text mentioning {}not-a-slot\"", history::VERSIONS);
    writer.put_meta(ORIGINAL, ordinary).await.unwrap();
    let entries = feed.read_after(position, 1 << 20).unwrap();
    position = access.apply(&index, entries).await.unwrap().position();
    assert_eq!(
        scans().await.unwrap(),
        before,
        "ordinary apply scanned all names"
    );

    for next in ["first", "second", "third"] {
        // Mix an unrelated write with the version change in one feed batch.
        writer
            .put_meta("https://pod.example/other", meta(next))
            .await
            .unwrap();
        let member = format!("{}{next}", history::version_dir(ORIGINAL));
        writer
            .replace_meta_retaining(
                ORIGINAL,
                meta(next),
                &member,
                VersionFields {
                    original: ORIGINAL.to_string(),
                    max_versions: 1,
                },
            )
            .await
            .unwrap();
        let entries = feed.read_after(position, 1 << 20).unwrap();
        assert!(access.apply(&writer, entries.clone()).await.is_err());
        position = access.apply(&index, entries).await.unwrap().position();
        assert_eq!(position, feed.head().unwrap().history.position());
        check_members(&index).await;
        assert!(unopened(&index).await);
        let versions = index.versions(Some(ORIGINAL)).await.unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].member, member);
        let names = index
            .actor
            .call(|graph| Ok(graph.version_members.clone()))
            .await
            .unwrap();
        assert_eq!(names, [member.clone()].into_iter().collect());
        if next == "second" {
            // Apply a standalone drop, then leave a live member for restart.
            writer.delete_meta(&member).await.unwrap();
            let entries = feed.read_after(position, 1 << 20).unwrap();
            position = access.apply(&index, entries).await.unwrap().position();
            check_members(&index).await;
            assert!(index.versions(Some(ORIGINAL)).await.unwrap().is_empty());
        }
    }
    assert!(unopened(&index).await);
    assert_eq!(index.get_meta(COLD).await.unwrap(), meta("cold"));
    assert!(!unopened(&index).await);
    let lifecycle = index.lifecycle();
    let lease = lifecycle.acquire().unwrap();
    assert!(index.begin_epoch(&lease).await.is_err());
    assert!(index.reset_marker(ORIGINAL, 0, &lease).await.is_err());

    writer
        .put_meta(ORIGINAL, meta("after-drain"))
        .await
        .unwrap();
    drain.begin(false);
    assert!(access
        .apply(&index, feed.read_after(position, 1 << 20).unwrap())
        .await
        .is_err());
    assert_eq!(index.replica_history().await.unwrap().position(), position);

    #[cfg(feature = "odrl-authz")]
    let state = {
        use crate::authz::odrl::{OdrlGate, OdrlVerdict};
        struct Permit;
        impl OdrlGate for Permit {
            fn decide_read(&self, _: &str, _: Option<&str>) -> OdrlVerdict {
                OdrlVerdict::Permit
            }
        }
        let mut state = state;
        state.set_odrl_gate(Arc::new(Permit));
        assert!(ReplicaAccess::for_server(&state).is_err());
        state
    };

    drop(state);
    drop(access);
    drop(index);
    let reopened = EmbeddedSparqClient::open_replica(copy.path()).unwrap();
    assert_eq!(
        reopened.replica_history().await.unwrap().position(),
        position
    );
    check_members(&reopened).await;
    assert_eq!(
        reopened.versions(Some(ORIGINAL)).await.unwrap(),
        writer.versions(None).await.unwrap()
    );
}

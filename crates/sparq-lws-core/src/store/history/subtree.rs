//! One private container per recursive delete. Only its root has trash fields.
//! Relative names preserve containment and keep each version directory independent.
use super::{mint, trash_eligible, version_dir, TrashEntry, TrashFields, VersionEntry, TRASH};
use crate::error::{ServerError, ServerResult};
use crate::lws::{meta_key, names_record, resources::parent_of};
use crate::store::{ResourceMeta, SparqError, Store};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtreeOp {
    Trash,
    Restore,
    Purge,
}

/// The exact records the caller locked and authorized, in descendant-first order.
/// The index compares them and their edges again before changing anything.
#[derive(Clone, Debug)]
pub struct Subtree {
    pub(crate) entry: TrashEntry,
    pub(crate) parent: String,
    pub(crate) nodes: Vec<Node>,
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub live: String,
    pub private: String,
    pub parent: String,
    pub meta: ResourceMeta,
    pub sidecar: Option<ResourceMeta>,
}

impl Subtree {
    /// Capture the locked live members, including the root last. The caller must
    /// authorize the whole set before submitting it to the index.
    pub async fn capture<S: Store>(
        store: &S,
        parent: &str,
        iris: &[String],
        mut fields: TrashFields,
    ) -> ServerResult<Self> {
        // Compare the same timestamp even if this capture is reused after
        // the embedded index has serialized it with whole-second precision.
        let elapsed = fields
            .trashed_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| ServerError::BadRequest("invalid trash date".into()))?;
        fields.trashed_at =
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(elapsed.as_secs());
        let member = format!("{}/", mint(TRASH).map_err(crate::store::map_sparq)?);
        Self::load(store, parent, iris, member, fields, true).await
    }

    /// Load the complete private tree, for restore or purge.
    pub async fn retained<S: Store>(store: &S, entry: TrashEntry) -> ServerResult<Self> {
        let root = &entry.fields.original;
        let parent = root
            .trim_end_matches('/')
            .rfind('/')
            .map(|i| &root[..=i])
            .ok_or(ServerError::NotFound)?;
        let mut stack = vec![entry.member.clone()];
        let mut iris = Vec::new();
        while let Some(node) = stack.pop() {
            let suffix = node
                .strip_prefix(&entry.member)
                .ok_or(ServerError::NotFound)?;
            iris.push(format!("{root}{suffix}"));
            if node.ends_with('/') {
                for child in store.list_children(&node).await? {
                    let child = child.as_str();
                    if names_record(child) {
                        continue;
                    }
                    if parent_of(child, &node).as_deref() != Some(&node) {
                        return Err(ServerError::Conflict("invalid trash containment".into()));
                    }
                    stack.push(child.to_string());
                }
            }
        }
        iris.reverse();
        Self::load(
            store,
            parent,
            &iris,
            entry.member,
            entry.fields.clone(),
            false,
        )
        .await
    }

    async fn load<S: Store>(
        store: &S,
        parent: &str,
        iris: &[String],
        member: String,
        fields: TrashFields,
        live: bool,
    ) -> ServerResult<Self> {
        let root = &fields.original;
        let invalid = || ServerError::Conflict("invalid trash subtree".into());
        if !root.ends_with('/')
            || !member.ends_with('/')
            || !member.starts_with(TRASH)
            || iris.last() != Some(root)
            || parent_of(root, parent).as_deref() != Some(parent)
        {
            return Err(invalid());
        }
        let mut nodes = Vec::with_capacity(iris.len());
        let mut seen = HashSet::new();
        for iri in iris {
            let suffix = iri.strip_prefix(root).ok_or_else(invalid)?;
            let container = parent_of(iri, parent).ok_or_else(invalid)?;
            if !seen.insert(iri)
                || names_record(iri)
                || !trash_eligible(iri)
                || crate::store::in_service_pool(iri)
            {
                return Err(invalid());
            }
            let private = format!("{member}{suffix}");
            let source = if live { iri } else { &private };
            nodes.push(Node {
                live: iri.clone(),
                parent: container,
                meta: store.meta(source).await?.ok_or(ServerError::NotFound)?,
                sidecar: store.meta(&meta_key(source)).await?,
                private,
            });
        }
        let meta = nodes.last().ok_or_else(invalid)?.meta.clone();
        Ok(Self {
            entry: TrashEntry {
                member,
                meta,
                fields,
            },
            parent: parent.into(),
            nodes,
        })
    }

    /// The private trash member shared by all descendants.
    pub fn member(&self) -> &str {
        &self.entry.member
    }

    /// Check the exact read set and construct all record, history and edge
    /// changes under the same lock or actor job as their publication.
    pub(crate) fn plan<'a>(
        &self,
        op: SubtreeOp,
        stored: Option<&TrashEntry>,
        mut meta: impl FnMut(&str) -> Result<Option<ResourceMeta>, SparqError>,
        mut children: impl FnMut(&str) -> Result<Vec<String>, SparqError>,
        versions: impl Iterator<Item = &'a VersionEntry>,
    ) -> Result<Plan, SparqError> {
        let conflict = || SparqError::Backend("Conflict: trash subtree changed".into());
        let trash = op == SubtreeOp::Trash;
        let purge = op == SubtreeOp::Purge;
        if !trash && stored != Some(&self.entry) {
            return Err(SparqError::NotFound);
        }
        let root = &self.entry.fields.original;
        let mut plan = Plan::default();
        let changed_at = crate::clock::now();
        if !purge {
            let mut parent = meta(&self.parent)?.ok_or_else(conflict)?;
            if children(&self.parent)?.contains(root) != trash {
                return Err(conflict());
            }
            // The listing changed even if the process stops before the LWS
            // sidecar touch, or quota leaves no space for that write.
            parent.last_modified = Some(changed_at);
            plan.parent = Some(parent);
        }
        let mut expected = HashMap::<&str, HashSet<&str>>::new();
        let mut dirs = HashMap::new();
        let mut destinations = HashSet::new();
        for node in &self.nodes {
            let (from, to) = if trash {
                (&node.live, &node.private)
            } else {
                (&node.private, &node.live)
            };
            if meta(from)?.as_ref() != Some(&node.meta) || meta(&meta_key(from))? != node.sidecar {
                return Err(conflict());
            }
            if !purge {
                let alternate = to
                    .strip_suffix('/')
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{to}/"));
                if meta(to)?.is_some()
                    || meta(&meta_key(to))?.is_some()
                    || meta(&alternate)?.is_some()
                    || !children(to)?.is_empty()
                {
                    return Err(conflict());
                }
            }
            let mut record = node.meta.clone();
            if op == SubtreeOp::Restore {
                // Each URL becomes live again and may have served other content
                // in the meantime. Keep the content tag and retained dates.
                record.last_modified = Some(changed_at);
            }
            plan.records.push((from.clone(), to.clone(), record));
            if let Some(sidecar) = &node.sidecar {
                plan.records
                    .push((meta_key(from), meta_key(to), sidecar.clone()));
            }
            dirs.insert(version_dir(from), to);
            if !purge {
                destinations.insert(version_dir(to));
            }
            if node.live != *root {
                expected.entry(&node.parent).or_default().insert(&node.live);
                let parent = if trash {
                    format!(
                        "{}{}",
                        self.member(),
                        node.parent.strip_prefix(root).ok_or_else(conflict)?
                    )
                } else {
                    node.parent.clone()
                };
                plan.edges.push((parent, to.clone()));
            }
        }
        let sidecars: HashSet<_> = self
            .nodes
            .iter()
            .map(|node| meta_key(if trash { &node.live } else { &node.private }))
            .collect();
        for node in &self.nodes {
            let mut wanted = expected.remove(node.live.as_str()).unwrap_or_default();
            let source = if trash { &node.live } else { &node.private };
            for child in children(source)? {
                // Old indexes can list linksets as members. Attached records
                // already travel with their resource. Preserve a standalone
                // record on its legacy edge without exposing it as a resource.
                if names_record(&child) {
                    if !sidecars.contains(&child) {
                        let suffix = child.strip_prefix(source).ok_or_else(conflict)?;
                        if suffix.contains('/') {
                            return Err(conflict());
                        }
                        if let Some(record) = meta(&child)? {
                            let parent = if trash { &node.private } else { &node.live };
                            let target = format!("{parent}{suffix}");
                            if !purge && meta(&target)?.is_some() {
                                return Err(conflict());
                            }
                            plan.edges.push((parent.clone(), target.clone()));
                            plan.records.push((child, target, record));
                        }
                    }
                    continue;
                }
                let live = if trash {
                    child
                } else {
                    format!(
                        "{root}{}",
                        child.strip_prefix(self.member()).ok_or_else(conflict)?
                    )
                };
                if !wanted.remove(live.as_str()) {
                    return Err(conflict());
                }
            }
            if !wanted.is_empty() {
                return Err(conflict());
            }
        }
        if !expected.is_empty() {
            return Err(conflict());
        }
        // Match by directory, as for a single-resource move. Never merge
        // history belonging to a different lifetime.
        for entry in versions {
            let Some(slash) = entry.member.rfind('/') else {
                continue;
            };
            let dir = &entry.member[..=slash];
            if destinations.contains(dir) {
                return Err(conflict());
            }
            if let Some(to) = dirs.get(dir) {
                plan.versions.push((entry.clone(), (*to).clone()));
            }
        }
        Ok(plan)
    }
}

#[derive(Default)]
pub(crate) struct Plan {
    pub parent: Option<ResourceMeta>,
    pub records: Vec<(String, String, ResourceMeta)>,
    pub versions: Vec<(VersionEntry, String)>,
    pub edges: Vec<(String, String)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        history::HistoryConfig, BlobStore, CompositeStore, InMemoryBlobStore, InMemorySparqClient,
        InMemoryStoreLimits, SparqClient,
    };
    use bytes::Bytes;
    use std::time::{Duration, UNIX_EPOCH};

    const ROOT: &str = "https://pod.example/";
    const DIR: &str = "https://pod.example/dir/";
    const FILE: &str = "https://pod.example/dir/file";

    async fn capture<S: Store>(store: &S) -> Subtree {
        Subtree::capture(
            store,
            ROOT,
            &[FILE.into(), DIR.into()],
            TrashFields {
                original: DIR.into(),
                trashed_at: UNIX_EPOCH + Duration::from_millis(123),
                deleted_by: None,
                deleter_could_read: false,
                rules: None,
            },
        )
        .await
        .unwrap()
    }

    async fn fixture<S: SparqClient>(
        index: S,
        blob: InMemoryBlobStore,
    ) -> CompositeStore<S, InMemoryBlobStore> {
        let store = CompositeStore::new(index, blob)
            .with_history(HistoryConfig {
                trash: true,
                versions: true,
                ..Default::default()
            })
            .unwrap();
        store
            .write(ROOT, Bytes::new(), "text/turtle")
            .await
            .unwrap();
        store
            .create_in_container(ROOT, DIR, Bytes::new(), "application/lws+json")
            .await
            .unwrap();
        store
            .create_in_container(DIR, FILE, Bytes::from_static(b"one"), "text/plain")
            .await
            .unwrap();
        store
            .write(FILE, Bytes::from_static(b"two"), "text/plain")
            .await
            .unwrap();
        for key in [DIR, FILE] {
            store
                .write(
                    &meta_key(key),
                    Bytes::from_static(b"{}"),
                    "application/json",
                )
                .await
                .unwrap();
        }
        store
    }

    async fn quota<S: SparqClient>(index: S) {
        let limits = InMemoryStoreLimits::new(10, 6);
        let store = fixture(index, InMemoryBlobStore::with_limits(limits)).await;
        let usage = store.blob.usage().unwrap();
        assert_eq!((usage.resource_count, usage.total_bytes), (6, 10));
        let keys = store.sparq.referenced_blob_keys().await.unwrap();
        let before = store.versions(Some(FILE)).await.unwrap();
        let mut undated = store.sparq.get_meta(ROOT).await.unwrap();
        undated.last_modified = None;
        for expire in [false, true] {
            let tree = capture(&store).await;
            store.sparq.put_meta(ROOT, undated.clone()).await.unwrap();
            store.change_subtree(&tree, SubtreeOp::Trash).await.unwrap();
            assert!(store
                .sparq
                .get_meta(ROOT)
                .await
                .unwrap()
                .last_modified
                .is_some());
            assert_eq!(store.sparq.referenced_blob_keys().await.unwrap(), keys);
            assert_eq!(store.blob.usage().unwrap(), usage);
            assert!(store.versions(Some(FILE)).await.unwrap().is_empty());
            assert!(store.meta(&meta_key(FILE)).await.unwrap().is_none());
            let held = format!("{}file", tree.member());
            assert!(matches!(
                store.purge_trash(&held).await,
                Err(ServerError::NotFound)
            ));
            let retained = store.versions(Some(&held)).await.unwrap();
            assert_eq!(retained.len(), 1);
            assert_eq!(retained[0].meta, before[0].meta);
            assert_eq!(store.read(&held).await.unwrap().body, "two");
            assert_eq!(store.read(&meta_key(&held)).await.unwrap().body, "{}");
            assert!(matches!(
                store
                    .write(FILE, Bytes::from_static(b"x"), "text/plain")
                    .await,
                Err(ServerError::InsufficientStorage)
            ));
            if expire {
                let now = UNIX_EPOCH + Duration::from_secs(31 * 86400);
                assert_eq!(store.sweep_history(now, 1).await.unwrap(), 1);
            } else {
                store.sparq.put_meta(ROOT, undated.clone()).await.unwrap();
                store
                    .change_subtree(&tree, SubtreeOp::Restore)
                    .await
                    .unwrap();
                assert!(store
                    .sparq
                    .get_meta(ROOT)
                    .await
                    .unwrap()
                    .last_modified
                    .is_some());
                assert_eq!(store.versions(Some(FILE)).await.unwrap(), before);
                assert_eq!(store.blob.usage().unwrap(), usage);
                assert_eq!(store.sparq.referenced_blob_keys().await.unwrap(), keys);
            }
        }
        assert!(store.versions(None).await.unwrap().is_empty());
        assert!(store.trash_entries().await.unwrap().is_empty());
        assert_eq!(store.blob.usage().unwrap().resource_count, 1);
        assert_eq!(store.blob.usage().unwrap().total_bytes, 0);
        for key in keys {
            assert_eq!(
                store.blob.exists(&key).await.unwrap(),
                key == store.meta(ROOT).await.unwrap().unwrap().blob_key
            );
        }
    }

    #[tokio::test]
    async fn quota_memory() {
        quota(InMemorySparqClient::with_limits(InMemoryStoreLimits::new(
            10, 6,
        )))
        .await;
    }

    #[cfg(feature = "embedded-sparq")]
    #[tokio::test]
    async fn quota_embedded() {
        quota(crate::store::EmbeddedSparqClient::in_memory().unwrap()).await;
    }

    async fn purge_with_hold<S: SparqClient>(index: S) {
        let store = fixture(index, InMemoryBlobStore::new()).await;
        let held = store.hold(FILE, "reader").await.unwrap().unwrap();
        let tree = capture(&store).await;
        store.change_subtree(&tree, SubtreeOp::Trash).await.unwrap();
        let retired = store
            .sparq
            .change_subtree(&tree, SubtreeOp::Purge)
            .await
            .unwrap();
        assert!(retired.contains(&held.blob_key));
        let pending = store.sparq.reclaiming().await.unwrap();
        assert_eq!(pending.len(), 4, "folder, both sidecars and old version");
        assert!(!pending.contains(&held.blob_key));
        store.finish_reclaims().await.unwrap();
        assert_eq!(store.blob.get(&held.blob_key).await.unwrap(), "two");
        store.release(&held, "reader").await.unwrap();
        assert!(!store.blob.exists(&held.blob_key).await.unwrap());
    }

    #[tokio::test]
    async fn subtree_purge_recovery_preserves_held_bytes() {
        purge_with_hold(InMemorySparqClient::new()).await;
        #[cfg(feature = "embedded-sparq")]
        purge_with_hold(crate::store::EmbeddedSparqClient::in_memory().unwrap()).await;
    }

    async fn conflicts<S: SparqClient>(index: S) {
        let store = fixture(index, InMemoryBlobStore::new()).await;
        for changed in [FILE, &meta_key(DIR)] {
            let stale = capture(&store).await;
            store
                .write(changed, Bytes::from_static(b"new"), "text/plain")
                .await
                .unwrap();
            let keys = store.sparq.referenced_blob_keys().await.unwrap();
            let history = store.versions(Some(FILE)).await.unwrap();
            assert!(matches!(
                store.change_subtree(&stale, SubtreeOp::Trash).await,
                Err(ServerError::Conflict(_))
            ));
            assert!(store.trash_entries().await.unwrap().is_empty());
            assert_eq!(store.read(changed).await.unwrap().body, "new");
            assert_eq!(store.versions(Some(FILE)).await.unwrap(), history);
            assert_eq!(store.sparq.referenced_blob_keys().await.unwrap(), keys);
            assert_eq!(store.sparq.list_children(ROOT).await.unwrap(), [DIR]);
        }
        let stale = capture(&store).await;
        let late = format!("{DIR}late");
        store
            .create_in_container(DIR, &late, Bytes::new(), "text/plain")
            .await
            .unwrap();
        assert!(matches!(
            store.change_subtree(&stale, SubtreeOp::Trash).await,
            Err(ServerError::Conflict(_))
        ));
        assert!(store.exists(&late).await.unwrap());
        store.delete(&late, Some(DIR)).await.unwrap();
        let legacy = format!("{DIR}orphan.meta");
        store
            .create_in_container(DIR, &legacy, Bytes::from_static(b"{}"), "application/json")
            .await
            .unwrap();
        let tree = capture(&store).await;
        store.change_subtree(&tree, SubtreeOp::Trash).await.unwrap();
        assert!(!store.exists(&legacy).await.unwrap());
        let private_legacy = format!("{}orphan.meta", tree.member());
        assert_eq!(store.read(&private_legacy).await.unwrap().body, "{}");
        // Reusing a descendant or its metadata must cause the whole restore to fail.
        for key in [FILE, &meta_key(FILE)] {
            store
                .write(key, Bytes::from_static(b"unrelated"), "text/plain")
                .await
                .unwrap();
            let private = store.versions(None).await.unwrap();
            assert!(matches!(
                store.restore_trash(tree.member(), DIR, ROOT).await,
                Err(ServerError::Conflict(_))
            ));
            assert_eq!(store.versions(None).await.unwrap(), private);
            assert_eq!(store.read(key).await.unwrap().body, "unrelated");
            assert!(!store.exists(DIR).await.unwrap());
            assert!(store.sparq.list_children(ROOT).await.unwrap().is_empty());
            assert_eq!(store.trash_entries().await.unwrap().len(), 1);
            store.delete(key, None).await.unwrap();
        }
        store
            .write(FILE, Bytes::from_static(b"a"), "text/plain")
            .await
            .unwrap();
        store
            .write(FILE, Bytes::from_static(b"b"), "text/plain")
            .await
            .unwrap();
        let unrelated = store.versions(Some(FILE)).await.unwrap();
        // A missing live record alone does not make this version directory free.
        let current = store.sparq.get_meta(FILE).await.unwrap();
        store.sparq.delete_meta(FILE).await.unwrap();
        let before = store.versions(None).await.unwrap();
        assert!(matches!(
            store.change_subtree(&tree, SubtreeOp::Restore).await,
            Err(ServerError::Conflict(_))
        ));
        assert_eq!(store.versions(None).await.unwrap(), before);
        assert!(!store.exists(DIR).await.unwrap());
        store.sparq.put_meta(FILE, current).await.unwrap();
        store.purge_trash(tree.member()).await.unwrap();
        assert!(!store.exists(&private_legacy).await.unwrap());
        assert_eq!(store.versions(None).await.unwrap(), unrelated);
        assert_eq!(store.read(FILE).await.unwrap().body, "b");
        assert_eq!(store.read(&unrelated[0].member).await.unwrap().body, "a");
    }

    #[tokio::test]
    async fn stale_subtree_memory() {
        conflicts(InMemorySparqClient::new()).await;
    }

    #[cfg(feature = "embedded-sparq")]
    #[tokio::test]
    async fn stale_subtree_embedded() {
        conflicts(crate::store::EmbeddedSparqClient::in_memory().unwrap()).await;
    }
}

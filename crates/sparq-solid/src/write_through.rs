//! issue #992 FR-3 (sq-snopa.5) — the AUTHORITATIVE ACL write-through.
//!
//! A Solid LDP server treats a `PUT`/`DELETE` to a `.acl`/`.acr` document as a change to
//! the access-control rules: the new rule text becomes the storage of record, and the
//! materialized authorization view (`<urn:sparq:auth>`) must be rebuilt so the change
//! takes effect immediately. This module is the storage-layer primitive for that:
//! [`crate::PodStore::put_acl`] / [`crate::PodStore::delete_acl`] update the access-control
//! GRAPH and re-materialize the auth view as ONE fail-closed, ATOMIC unit — keeping SPARQ
//! the source of truth (the auth view is always a pure function of the current `.acl`/`.acr`
//! graphs, never a stale snapshot).
//!
//! # Where this sits relative to [`crate::PodStore::update_as`]
//!
//! [`crate::PodStore::update_as`] is the SESSION-authorized write path: it checks the
//! actor's `acl:Control` (via the same auth view) before applying a SPARQL Update that
//! happens to touch an `.acl`/`.acr` graph, then re-materializes. `put_acl`/`delete_acl`
//! are the lower-level STORAGE primitive the server calls AFTER it has authorized the
//! request through its own pipeline (e.g. [`crate::PodStore::decide`] with
//! [`crate::Mode::Control`]): they take the new document content directly and replace the
//! whole control graph, rather than expressing the edit as a SPARQL `DELETE/INSERT`. They
//! perform NO session authorization themselves — authorization is the caller's job and
//! `update_as` remains the session-checked path. Use `put_acl`/`delete_acl` when the server
//! has the new `.acl` body in hand (the LDP `PUT` shape) and wants an authoritative,
//! atomic replace + re-materialize.
//!
//! # Atomicity (all-or-nothing)
//!
//! The two steps — swap the control graph, rebuild the auth view — succeed together or
//! leave the store byte-for-byte as it was:
//!
//! 1. parse, then use one admission ledger for stored terms, parsed rows and ACP
//!    dependencies before anything is mutated;
//! 2. the prior control-graph slot is captured, then the new content is swapped in (or the
//!    slot removed, for `delete_acl`);
//! 3. the auth view is re-materialized. On success the store reflects the new rules.
//! 4. **on any re-materialization error** the captured prior slot is RESTORED and the auth view rebuilt from it, so
//!    the call leaves the store exactly as it found it and returns `Err` — never a control
//!    graph updated without its matching auth view, and never a partial write.
//!
//! # Fail-closed
//!
//! Every error path leaves the PRIOR (already-validated) authorization in force, never a
//! wider one: a rejected content parse, a document stating a triple it may not (one about a
//! node outside it, a minted name, a reserved principal or view vocabulary, or, under ACP,
//! one that uses a node of an access-control resource the loader rejects), or a non-control
//! target IRI all return `Err` with the previous auth view intact. A successful `delete_acl`
//! REMOVES grants (it can only narrow access — the deleted rules no longer grant anything),
//! and a successful `put_acl` replaces the old rules wholesale with the new ones.

use crate::loader::{ACL_SUFFIX, ACR_SUFFIX};
use crate::PodStore;
use oxrdf::{NamedNode, Term};
use sparq_core::Graph;

/// What a successful [`crate::PodStore::put_acl`] / [`crate::PodStore::delete_acl`] did, for
/// the server's audit log / response. The auth view has already been re-materialized when
/// this is returned. sq-snopa.5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclWriteOutcome {
    /// The control-document IRI that was written (`put_acl`) or removed (`delete_acl`).
    pub acl: NamedNode,
    /// Whether a control graph of that IRI already existed before the call (a `PUT` that
    /// CREATED a new `.acl` vs one that REPLACED an existing one; a `delete_acl` of an
    /// absent graph is a no-op success with `existed == false`).
    pub existed: bool,
    /// Triples in the control graph AFTER the write (0 for `delete_acl`).
    pub triples: usize,
}

/// Whether `iri` is an access-control document (`.acl`/`.acr`) by naming convention — the
/// only graphs `put_acl`/`delete_acl` accept (writing a content graph is the data path,
/// not the access-control path).
fn is_control_graph(iri: &str) -> bool {
    iri.ends_with(ACL_SUFFIX) || iri.ends_with(ACR_SUFFIX)
}

/// The number of triples a sub-graph currently holds.
fn graph_len(g: &Graph) -> usize {
    let pat: sparq_core::store::Pattern = [None, None, None];
    g.store().scan(&pat).rows.len()
}

impl PodStore {
    /// issue #992 FR-3 (sq-snopa.5) — authoritatively write an access-control
    /// document and re-materialize the auth view, ATOMICALLY (WAC pods).
    ///
    /// Replaces the `<acl_iri>` control graph with the parsed `content` and rebuilds
    /// `<urn:sparq:auth>` from the updated `.acl` graphs in ONE fail-closed unit — the LDP
    /// `PUT /resource.acl` storage primitive. `acl_iri` MUST be an `.acl`/`.acr` document
    /// IRI (writing a content graph is the data path — [`PodStore::update_as`] — not this
    /// one). `content` is parsed in `format` (`"turtle"`, `"ntriples"`, …) as the FULL new
    /// body of the document: the old rules are replaced wholesale, exactly as an LDP `PUT`
    /// replaces a resource.
    ///
    /// This is the AUTHORITATIVE write-through: the auth view becomes a pure function of the
    /// new `.acl` content, so SPARQ stays the source of truth — no stale grant survives a
    /// rule change. It performs NO session authorization (the server authorizes the request
    /// through its own pipeline, e.g. [`PodStore::decide`] with [`Mode::Control`](crate::Mode);
    /// the session-checked write path is [`PodStore::update_as`]).
    ///
    /// # Atomicity & fail-closed
    ///
    /// All-or-nothing: the content is parsed FIRST (a malformed document, or one stating a
    /// triple it may not, is rejected before anything mutates), then the graph is swapped and
    /// the view rebuilt. If re-materialization fails the PRIOR control graph + auth view are
    /// RESTORED and `Err` is returned — the store is left
    /// exactly as it was, and the previous (already-validated) authorization stays in force.
    ///
    /// For an **ACP** pod (`.acr` documents, three-stratum view) use
    /// [`PodStore::put_acl_acp`] so the re-materialization runs the ACP rules.
    ///
    /// # Errors
    ///
    /// `Err` if `acl_iri` is not an `.acl`/`.acr` document IRI, if `content` does not parse
    /// in `format` or states a triple the document may not, if admission exceeds the store's
    /// [`crate::AuthBudget`] (nothing is changed), or if re-materializing the resulting view
    /// fails (the store is rolled back to its prior state first).
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{Mode, PodStore, Session};
    ///
    /// // Start with an empty pod (no ACL anywhere) — every session fails closed.
    /// let nquads = "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> \"hi\" <https://pod.ex/notes/n1> .\n";
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// store.materialize_wac()?;
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// assert_eq!(store.accessible(&alice, Mode::Read).len(), 0); // no grant yet
    ///
    /// // PUT a root .acl granting alice Read by default — and re-materialize atomically.
    /// let acl = r#"
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> .
    /// "#;
    /// let out = store.put_acl("https://pod.ex/.acl", acl, "ntriples")?;
    /// assert!(!out.existed); // created
    /// // the change took effect immediately — no separate materialize_wac() call.
    /// assert_eq!(store.accessible(&alice, Mode::Read).len(), 2); // n1 + notes/ container
    /// # Ok::<(), String>(())
    /// ```
    pub fn put_acl(
        &mut self,
        acl_iri: &str,
        content: &str,
        format: &str,
    ) -> Result<AclWriteOutcome, String> {
        self.put_acl_inner(acl_iri, content, format, false)
    }

    /// [`PodStore::put_acl`] for **ACP** pods: identical atomic replace + re-materialize, but
    /// the view is rebuilt by the ACP rules ([`PodStore::materialize_acp`]) over the `.acr`
    /// graphs instead of the WAC ones. sq-snopa.5.
    pub fn put_acl_acp(
        &mut self,
        acl_iri: &str,
        content: &str,
        format: &str,
    ) -> Result<AclWriteOutcome, String> {
        self.put_acl_inner(acl_iri, content, format, true)
    }

    /// issue #992 FR-3 (sq-snopa.5) — authoritatively REMOVE an access-control
    /// document and re-materialize the auth view, ATOMICALLY (WAC pods).
    ///
    /// Removes the `<acl_iri>` control graph entirely and rebuilds `<urn:sparq:auth>` from the
    /// remaining `.acl` graphs — the LDP `DELETE /resource.acl` storage primitive. Deleting an
    /// ACL can only NARROW access: the removed rules no longer grant anything, so a resource
    /// that relied on this ACL falls back to its nearest ancestor container's ACL (or becomes
    /// un-protected, and every session fails closed on it). `acl_iri` MUST be an `.acl`/`.acr`
    /// document IRI. Deleting an ACL that does not exist is a no-op success
    /// (`existed == false`), still re-materializing so the caller need not branch.
    ///
    /// Like [`PodStore::put_acl`] this is the AUTHORITATIVE write-through (the auth view stays
    /// a pure function of the present `.acl` graphs) and performs NO session authorization. For
    /// an **ACP** pod use [`PodStore::delete_acl_acp`].
    ///
    /// # Atomicity & fail-closed
    ///
    /// All-or-nothing, exactly as [`PodStore::put_acl`]: the prior slot is captured, removed,
    /// then the view is rebuilt; on a re-materialization error the slot is restored and the
    /// prior auth view rebuilt, leaving the store untouched and returning `Err`. (Removing an
    /// ACL can only narrow grants, so a re-materialization error here is unusual — but the
    /// rollback keeps the contract uniform with `put_acl`.)
    ///
    /// # Errors
    ///
    /// `Err` if `acl_iri` is not an `.acl`/`.acr` document IRI, or if re-materializing after
    /// the removal fails (the store is rolled back first).
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{Mode, PodStore, Session};
    ///
    /// let nquads = r#"
    /// <https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hi" <https://pod.ex/notes/n1> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
    /// "#;
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// store.materialize_wac()?;
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// assert_eq!(store.accessible(&alice, Mode::Read).len(), 2); // granted by the root .acl
    ///
    /// // DELETE the root .acl — alice's grant disappears, the view is rebuilt atomically.
    /// let out = store.delete_acl("https://pod.ex/.acl")?;
    /// assert!(out.existed);
    /// assert_eq!(store.accessible(&alice, Mode::Read).len(), 0); // un-protected ⇒ fail closed
    /// # Ok::<(), String>(())
    /// ```
    pub fn delete_acl(&mut self, acl_iri: &str) -> Result<AclWriteOutcome, String> {
        self.delete_acl_inner(acl_iri, false)
    }

    /// [`PodStore::delete_acl`] for **ACP** pods: identical atomic removal + re-materialize,
    /// rebuilding the view with the ACP rules. sq-snopa.5.
    pub fn delete_acl_acp(&mut self, acl_iri: &str) -> Result<AclWriteOutcome, String> {
        self.delete_acl_inner(acl_iri, true)
    }

    /// Shared `put_acl` body — parse, swap, re-materialize, rollback-on-error.
    fn put_acl_inner(
        &mut self,
        acl_iri: &str,
        content: &str,
        format: &str,
        acp: bool,
    ) -> Result<AclWriteOutcome, String> {
        if !is_control_graph(acl_iri) {
            return Err(format!(
                "put_acl denied: <{}> is not an access-control document (must end in \
                 `{}` or `{}`) — write content graphs through `update_as`",
                acl_iri, ACL_SUFFIX, ACR_SUFFIX
            ));
        }
        // Before the slot is touched: this call installs a view of the model it names, so a
        // store whose view was built under the other one is left alone (see
        // `PodStore::matching_model`).
        let checked = self
            .matching_model(acp)
            .map_err(|e| format!("put_acl denied: {}", e))?;
        let name = NamedNode::new(acl_iri)
            .map_err(|e| format!("put_acl denied: malformed ACL IRI <{}>: {}", acl_iri, e))?;
        let mut admission = crate::budget::AuthLedger::new(self.auth_budget);
        let admission_refusal = |e| {
            format!("put_acl denied: {}", crate::loader::write_admission_refusal(e))
        };
        // PARSE FIRST — a malformed document is rejected before anything mutates.
        let new_graph = Graph::load_str_with_base(content, format, acl_iri).map_err(|e| {
            format!(
                "put_acl denied: ACL content for <{}> did not parse as {}: {}",
                acl_iri, format, e
            )
        })?;
        let suffix = if acp { ACR_SUFFIX } else { ACL_SUFFIX };
        let content = if crate::loader::reads_as_control(acl_iri, suffix) {
            crate::loader::write_triples_metered(&new_graph, acl_iri, &mut admission)
                .map_err(admission_refusal)?
        } else {
            Vec::new()
        };
        crate::loader::ControlWrites::replacing(&self.graph, acp, acl_iri, &content)
            .check(acl_iri, content.iter(), &mut admission)
            .map_err(admission_refusal)?;
        admission.checkpoint().map_err(admission_refusal)?;
        let new_len = graph_len(&new_graph);

        // Capture the prior slot (for rollback) and swap the new content in.
        let term = Term::NamedNode(name.clone());
        self.graph
            .check_writable()
            .map_err(|e| format!("put_acl denied: {e}"))?;
        let prior = self
            .take_named_slot(&term)
            .map_err(|e| format!("put_acl denied: {e}"))?;
        let existed = prior.is_some();
        self.graph
            .add_named(term.clone(), new_graph)
            .map_err(|e| format!("put_acl denied: {e}"))?;
        if let (false, Some(governed)) = (existed, acl_iri.strip_suffix(crate::loader::ACR_SUFFIX)) {
            // A new `.acr` keeps no facts of a resource that does not exist, whatever an
            // earlier install saw (a rebuild after a failure resets this from the graph).
            self.acr_controlled.remove(governed);
        }

        // Re-materialize; roll back to the prior content on any error. sq-b7k7u
        // (issue #1571): a scoped rebuild (#5579) invalidates the session cache at the
        // origins it derived again; when the whole view is, `reindex_with` diffs old vs new
        // AuthIndex per-origin and invalidates exactly the origins whose buckets changed.
        // Every other pod's cached view stays warm if its grants are unaffected.
        // The rollback path stays a full clear (conservative).
        let scope = crate::ReindexScope::Origin;
        if let Err(e) = self.rebuild_checked(acp, scope, checked) {
            let e = crate::loader::write_admission_refusal(e);
            return Err(self.restore_named_slot(&term, prior, acp, e));
        }
        Ok(AclWriteOutcome {
            acl: name,
            existed,
            triples: new_len,
        })
    }

    /// Shared `delete_acl` body — capture, remove, re-materialize, rollback-on-error.
    fn delete_acl_inner(&mut self, acl_iri: &str, acp: bool) -> Result<AclWriteOutcome, String> {
        if !is_control_graph(acl_iri) {
            return Err(format!(
                "delete_acl denied: <{}> is not an access-control document (must end in \
                 `{}` or `{}`)",
                acl_iri, ACL_SUFFIX, ACR_SUFFIX
            ));
        }
        // Before the slot is touched, as in `put_acl_inner`.
        let checked = self
            .matching_model(acp)
            .map_err(|e| format!("delete_acl denied: {}", e))?;
        let name = NamedNode::new(acl_iri)
            .map_err(|e| format!("delete_acl denied: malformed ACL IRI <{}>: {}", acl_iri, e))?;
        let term = Term::NamedNode(name.clone());
        let prior = self
            .take_named_slot(&term)
            .map_err(|e| format!("delete_acl denied: {e}"))?;
        let existed = prior.is_some();

        // sq-b7k7u: use diff-based invalidation — reindex_with diffs old vs new
        // AuthIndex per-origin and invalidates exactly the origins whose buckets changed.
        let scope = crate::ReindexScope::Origin;
        if let Err(e) = self.rebuild_checked(acp, scope, checked) {
            let e = crate::loader::write_admission_refusal(e);
            return Err(self.restore_named_slot(&term, prior, acp, e));
        }
        Ok(AclWriteOutcome {
            acl: name,
            existed,
            triples: 0,
        })
    }

    /// Remove and return the sub-graph currently stored under `name`, if any (so it can be
    /// swapped or restored). The reserved auth view is never a target here — these methods
    /// reject non-control IRIs up front.
    /// `Err`, changing nothing, when the document is a named graph of a directory-backed
    /// dataset's store, or one follows it (those are never taken out or moved).
    fn take_named_slot(&mut self, name: &Term) -> Result<Option<Graph>, String> {
        if let (Some(retained), Term::NamedNode(n)) = (&mut self.scoped, name) {
            retained.touched.document(n.as_str());
        }
        self.graph.remove_named(name)
    }

    /// Restore a captured prior slot after a failed re-materialization (`failed`), then
    /// rebuild the auth view from the restored content; the error to return. Recovery omits
    /// the elapsed-time deadline and preserves all count and size caps. If restoring the
    /// document or rebuilding its view fails, the view is dropped: every request is denied
    /// until a re-materialization succeeds, and the error says so.
    fn restore_named_slot(
        &mut self,
        name: &Term,
        prior: Option<Graph>,
        acp: bool,
        failed: String,
    ) -> String {
        // Drop whatever is currently in the slot (the new content that failed) and put the
        // prior content back.
        let _ = self.take_named_slot(name);
        if let Some(g) = prior {
            if let Err(e) = self.graph.add_named(name.clone(), g) {
                self.drop_auth_view();
                return format!(
                    "{failed}; putting the prior document back failed too ({e}); every request \
                     is denied until it is re-materialized"
                );
            }
        }
        let rebuilt = crate::budget::untimed_rebuild(self, |store| store.rematerialize(acp));
        match rebuilt {
            Ok(()) => failed,
            Err(e) => {
                self.drop_auth_view();
                format!(
                    "{failed}; rebuilding the authorization view from the prior rules failed \
                     too ({e}); every request is denied until it is re-materialized"
                )
            }
        }
    }

    /// Re-materialize the WAC or ACP view with a FULL session-cache clear (the rollback
    /// path uses this — conservative is correct when restoring prior rules).
    /// The rollback path takes its own token: the restore put the prior rules back, and the
    /// view in force was built under the model this entry point names, so the check passes —
    /// but it is taken here rather than carried in, so no token outlives the one install it
    /// was taken for.
    fn rematerialize(&mut self, acp: bool) -> Result<(), String> {
        let checked = self.matching_model(acp)?;
        self.install_model(acp, checked).map(|_| ())
    }

    /// [`PodStore::rebuild_after_write`] for the view the check behind `_checked` was made
    /// for. A rebuild over the whole store invalidates the session cache at `scope`:
    /// `put_acl`/`delete_acl` pass [`crate::ReindexScope::Origin`], which is **diff-based**:
    /// `reindex_with` diffs the old vs new `AuthIndex` per-origin and invalidates exactly the
    /// origins whose buckets changed — NOT merely the written ACL's own origin (a write at
    /// origin A can affect origin B's grants; the diff catches every such case). ACP
    /// re-materializes under the store's trusted context (the provenance and credentials of
    /// the last ACP materialization), like [`PodStore::materialize_acp`].
    pub(crate) fn rebuild_checked(
        &mut self,
        acp: bool,
        scope: crate::ReindexScope,
        _checked: crate::ModelChecked,
    ) -> Result<(), String> {
        // As in `PodStore::install_model`: the token says a check ran, not which model it ran
        // for, and this is the last step before the view is replaced — so the check is re-run
        // against the `acp` being installed, and a mismatch replaces nothing.
        self.matching_model(acp)?;
        self.rebuild_after_write(acp, scope).map(drop)
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use crate::default_auth_budget;
    #[cfg(not(target_arch = "wasm32"))]
    use crate::{auth_allowance_refusal, AuthAllowance, Mode, Session};

    #[cfg(not(target_arch = "wasm32"))]
    fn snapshot(
        graph: &Graph,
    ) -> (
        String,
        std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
    ) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sparq-write-admission-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).unwrap();
        let mut bytes = std::collections::BTreeMap::new();
        graph.save(&dir).unwrap();
        fn collect(
            root: &std::path::Path,
            dir: &std::path::Path,
            bytes: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
        ) {
            for file in std::fs::read_dir(dir).unwrap() {
                let path = file.unwrap().path();
                if path.is_dir() {
                    collect(root, &path, bytes);
                } else if path.file_name().unwrap() != "sparq-store" {
                    // Saving a copy mints fresh store identities. Compare every payload
                    // byte, excluding only these newly generated identity markers.
                    bytes.insert(
                        path.strip_prefix(root).unwrap().to_owned(),
                        std::fs::read(&path).unwrap(),
                    );
                }
            }
        }
        collect(&dir, &dir, &mut bytes);
        std::fs::remove_dir_all(&dir).unwrap();
        fn one(graph: &Graph) -> String {
            let scan = graph.store().scan(&[None, None, None]);
            let rows: Vec<_> = scan.rows.iter().map(|r| scan.to_spo(r)).collect();
            format!(
                "{:?}/{rows:?}",
                graph
                    .dict()
                    .iter()
                    .map(|(id, _)| (id, graph.dict().term(id)))
                    .collect::<Vec<_>>()
            )
        }
        let mut out = one(graph);
        for (name, sub) in graph.named() {
            out += &format!("/{name}/{}", one(sub));
        }
        (out, bytes)
    }

    fn document(acp: bool) -> String {
        if acp {
            "@prefix acp: <http://www.w3.org/ns/solid/acp#> .
             @prefix acl: <http://www.w3.org/ns/auth/acl#> .
             <https://pod.ex/.acr> acp:memberAccessControl <https://pod.ex/.acr#c> .
             <https://pod.ex/.acr#c> acp:apply <https://pod.ex/.acr#p> .
             <https://pod.ex/.acr#p> acp:allow acl:Read; acp:allOf <https://pod.ex/.acr#m> .
             <https://pod.ex/.acr#m> acp:agent <https://alice.ex/me> ."
                .into()
        } else {
            "@prefix acl: <http://www.w3.org/ns/auth/acl#> .
             <https://pod.ex/.acl#a> a acl:Authorization; acl:default <https://pod.ex/>;
                 acl:agent <https://alice.ex/me>; acl:mode acl:Read ."
                .into()
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn refused_put_preserves_dictionary_slots_view_and_acr_controlled() {
        refused_put_cases(None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn put_term_admission_precedes_mutation() {
        refused_put_cases(Some("term"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn put_fact_admission_precedes_mutation() {
        refused_put_cases(Some("facts"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn put_document_total_admission_precedes_mutation() {
        refused_put_cases(Some("document"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn put_dependency_admission_precedes_mutation() {
        refused_put_cases(Some("dependency"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn refused_put_cases(only: Option<&str>) {
        for acp in [false, true] {
            for missing in [false, true] {
                for cap in [
                    "document",
                    "facts",
                    "term",
                    "dependency",
                    "duplicate-dependencies",
                    "dependency-term",
                    "dependency-facts",
                ] {
                    if only.is_some_and(|wanted| wanted != cap)
                        || (cap.contains("dependenc") && !acp)
                    {
                        continue;
                    }
                    let mut store = crate::PodStore::new(
                        Graph::load_dataset(
                            "<https://pod.ex/d#s> <urn:p> <urn:o> <https://pod.ex/d> .",
                            "nquads",
                        )
                        .unwrap(),
                    );
                    let root = if acp {
                        "https://pod.ex/.acr"
                    } else {
                        "https://pod.ex/.acl"
                    };
                    let body = document(acp);
                    if acp {
                        store.materialize_acp().unwrap();
                        store.put_acl_acp(root, &body, "turtle").unwrap();
                    } else {
                        store.materialize_wac().unwrap();
                        store.put_acl(root, &body, "turtle").unwrap();
                    }
                    let doc = if missing {
                        if acp {
                            "https://pod.ex/new.acr"
                        } else {
                            "https://pod.ex/new.acl"
                        }
                    } else {
                        root
                    };
                    let mut replacement = format!("<{doc}#p> <urn:pad> \"{}\" .", "x".repeat(256));
                    if cap.contains("dependenc") {
                        replacement = format!("<{doc}#p> <http://www.w3.org/ns/solid/acp#apply> <https://pod.ex/policy.acr#p> .");
                        let large = "x".repeat(512);
                        let policy = Graph::load_str(
                            &format!("<https://pod.ex/policy.acr#p> <urn:pad> \"{large}\" ."),
                            "ntriples",
                        )
                        .unwrap();
                        store
                            .graph_unchecked_mut()
                            .add_named(
                                NamedNode::new("https://pod.ex/policy.acr").unwrap().into(),
                                policy,
                            )
                            .unwrap();
                        if cap == "duplicate-dependencies" {
                            let duplicate = Graph::load_str(
                                &format!(
                                    "<https://pod.ex/policy.acr#p> <urn:pad> \"{}\" .",
                                    "y".repeat(512)
                                ),
                                "ntriples",
                            )
                            .unwrap();
                            store
                                .graph_unchecked_mut()
                                .add_named(
                                    NamedNode::new("https://pod.ex/policy.acr").unwrap().into(),
                                    duplicate,
                                )
                                .unwrap();
                        }
                        store.materialize_acp().unwrap();
                    }
                    // A newly inserted ACR would clear this tracked resource. Refusal must
                    // preserve it, including when the target slot did not previously exist.
                    store.acr_controlled.insert("https://pod.ex/new".into());
                    let before = snapshot(store.graph());
                    let controlled = store.acr_controlled.clone();
                    let session = Session {
                        agent: Some("https://alice.ex/me"),
                        ..Session::default()
                    };
                    assert!(store.decide(&session, "https://pod.ex/d", Mode::Read).allow);
                    let decisions: Vec<_> = [Mode::Read, Mode::Write, Mode::Append, Mode::Control]
                        .map(|m| store.decide(&session, "https://pod.ex/d", m))
                        .into();
                    let mut budget = default_auth_budget();
                    let expected = match cap {
                        "document" => {
                            let parsed = Graph::load_str(&replacement, "ntriples").unwrap();
                            let scan = parsed.store().scan(&[None, None, None]);
                            let mut size = sparq_core::meter::Ledger::new(
                                sparq_core::meter::Limits::default(),
                            );
                            for row in scan.rows.iter() {
                                for id in scan.to_spo(row) {
                                    size.stored_term(parsed.dict(), id).unwrap();
                                }
                            }
                            budget.max_document_bytes =
                                size.spent(sparq_core::meter::Dim::Bytes) - 1;
                            assert!(
                                budget.max_document_bytes
                                    > scan.rows.len() * 3 * sparq_core::meter::TERM_NODE_BYTES
                            );
                            AuthAllowance::InputBytes
                        }
                        "facts" => {
                            budget.max_input_facts = 0;
                            AuthAllowance::InputFacts
                        }
                        "term" => {
                            budget.max_input_term_bytes = 128;
                            AuthAllowance::InputTermBytes
                        }
                        "dependency" => {
                            budget.max_input_bytes = 512;
                            AuthAllowance::InputBytes
                        }
                        "duplicate-dependencies" => {
                            budget.max_input_bytes = 1280;
                            AuthAllowance::InputBytes
                        }
                        "dependency-term" => {
                            budget.max_input_term_bytes = 256;
                            AuthAllowance::InputTermBytes
                        }
                        "dependency-facts" => {
                            budget.max_input_facts = 1;
                            AuthAllowance::InputFacts
                        }
                        _ => unreachable!(),
                    };
                    store.set_auth_budget(budget);
                    let error = if acp {
                        store.put_acl_acp(doc, &replacement, "ntriples")
                    } else {
                        store.put_acl(doc, &replacement, "ntriples")
                    }
                    .unwrap_err();
                    assert_eq!(
                        auth_allowance_refusal(&error),
                        Some(expected),
                        "{cap}: {error}"
                    );
                    assert!(error.contains("write refused"), "{cap}: {error}");
                    assert!(
                        error.contains("previous authorization view is still in force"),
                        "{cap}: {error}"
                    );
                    assert!(!error.contains("view is not built"), "{cap}: {error}");
                    if cap.contains("dependenc") {
                        assert!(
                            !error.contains("policy.acr"),
                            "dependency admission disclosed another document: {error}"
                        );
                        if cap == "dependency-term" {
                            let private_size = 512
                                + sparq_core::meter::TERM_NODE_BYTES
                                + oxrdf::vocab::xsd::STRING.as_str().len();
                            assert!(
                                !error.contains(&private_size.to_string()),
                                "dependency admission disclosed a stored term size: {error}"
                            );
                        }
                    }
                    assert_eq!(
                        snapshot(store.graph()),
                        before,
                        "{cap}: stored bytes or slots changed"
                    );
                    assert_eq!(
                        store.acr_controlled, controlled,
                        "{cap}: ACR tracking changed"
                    );
                    let after: Vec<_> = [Mode::Read, Mode::Write, Mode::Append, Mode::Control]
                        .map(|m| store.decide(&session, "https://pod.ex/d", m))
                        .into();
                    assert_eq!(
                        format!("{after:?}"),
                        format!("{decisions:?}"),
                        "{cap}: view changed"
                    );
                }
            }
        }
    }

    #[test]
    fn deleting_the_last_control_document_accepts_zero_document_and_term_caps() {
        for acp in [false, true] {
            let mut store = crate::PodStore::new(Graph::new());
            let doc = if acp {
                "https://pod.ex/.acr"
            } else {
                "https://pod.ex/.acl"
            };
            if acp {
                store.materialize_acp().unwrap();
                store.put_acl_acp(doc, &document(acp), "turtle").unwrap();
            } else {
                store.materialize_wac().unwrap();
                store.put_acl(doc, &document(acp), "turtle").unwrap();
            }
            let mut budget = default_auth_budget();
            budget.max_document_bytes = 0;
            budget.max_input_term_bytes = 0;
            budget.max_input_facts = 0;
            budget.max_input_bytes = 0;
            store.set_auth_budget(budget);
            let result = if acp {
                store.delete_acl_acp(doc)
            } else {
                store.delete_acl(doc)
            };
            assert!(result.unwrap().existed);
            assert!(store
                .graph()
                .named()
                .iter()
                .all(|(n, _)| n.to_string() != format!("<{doc}>")));
        }
    }
}

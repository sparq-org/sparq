//! Trust-graph admission → `<urn:sparq:auth>` wiring (the `trust-graph` feature).
//!
//! This is the ONE edge `sparq-solid` gains when the default-OFF `trust-graph`
//! feature is enabled (design `research/solid-trust-graph-authz-design.md` §6.0; epic
//! `sq-pfae`, issue #940). With the feature OFF this module is not compiled at all, so
//! `sparq-solid` behaves **byte-identically** to WAC/ACP today — the strict-additivity
//! property (G6, §2.2).
//!
//! With the feature on, [`PodStore::admit_trust_credential_and_materialize`] runs the
//! `sparq-trust` admission gate over a presented credential, derives the `auth:*`
//! grants by merging the admitted (issuer-tagged) facts with the controller-authored
//! `.acr` ABAC rule via the shipped N3 reasoner, and installs those grants into
//! `<urn:sparq:auth>` **on top of** the unchanged WAC/ACP view — exactly the
//! ODRL-bridge grant-injection precedent. Everything downstream (the session-scoped
//! `∪ allow ∖ ∪ deny` enforcement, the query rewrite) is the existing shipped code.
//!
//! ## Two install paths — the `sq-xc4y` static / dynamic split (read first)
//!
//! Admission has a session-INDEPENDENT (STATIC) class and a per-request (DYNAMIC)
//! class. There are TWO install methods, and choosing the wrong one is a soundness bug:
//!
//! - [`PodStore::admit_trust_credential_static`] is the **materialise-time** path. It
//!   runs ONLY the static class (`sparq_trust::admit_static`) and installs each derived
//!   grant as a **conditional grant** (`auth:ConditionalGrant`) whose holder
//!   (`auth:agent`) and freshness (`auth:notAfter`) are re-checked **per request** by
//!   the shipped sq-0q7n `AuthIndex::cond_applies` path. This composes with the
//!   materialise-once epoch cache: the static decision is frozen, the DYNAMIC
//!   holder/freshness verdict is NOT — a stale or wrong-holder credential is denied at
//!   query time without a re-materialise. **Use this for the materialise-once view.**
//! - [`PodStore::admit_trust_credential_and_materialize`] (and `_with_rule`) is the
//!   **single-request snapshot** path. It runs the COMBINED gate against one live
//!   `Session` and installs an UNCONDITIONAL grant valid for *that* request only.
//!   Calling it once freezes a per-request decision into the view — so it MUST be
//!   re-run per request, or used only for an ephemeral, request-scoped view. **Do NOT
//!   use it to populate a long-lived materialise-once view.**
//!
//! ## Where the rules come from, and what is remembered
//!
//! [`PodStore::admit_trust_credential`] takes no rules: it derives the effective (narrowed)
//! ones for the target from the store's own [`TrustStore`]. `admit_trust_credential_static`
//! takes an explicit rule list and runs the same path. Both remember each verdict that
//! installed a grant, keyed by `(auth-view epoch, `[`AdmissionCacheKey`]`)`, so presenting the
//! same credential again neither re-runs the gate nor rebuilds the authorization index.
//!
//! The key only selects a candidate. A verdict is reused only when every input it was
//! derived from (credential, effective rules, target, ABAC rule) is unchanged, and only
//! while its grants are still in the view. It is retracted, together with those grants,
//! when a trust document covering its target changes ([`PodStore::put_trust_document`],
//! [`PodStore::revoke_trust_document`]), when the policy is replaced
//! ([`PodStore::set_trust_store`]), when its credential is presented as revoked or
//! withdrawn ([`PodStore::revoke_trust_credential`]), and when it has lapsed. A static
//! re-materialization or an ODRL refresh rebuilds the view without trust grants; the
//! credential must then be presented again. Refusals are not remembered.
//!
//! ## Honest scope (load-bearing — RESEARCH, NOT a security guarantee)
//!
//! The gate verifies a CHECKED issuer signature, but it does **NOT** deliver privacy,
//! unlinkability, or anonymity: the credential is admitted in the clear and the holder
//! binding authenticates the WebID in the clear (the non-anonymous degraded path,
//! `sq-wvne` / `sq-xc4y`). The ZK estate it composes with is externally **UNAUDITED**
//! (`sq-qhy4`). Full scope: the `sparq-trust` crate docs + README.
//!
//! sq-pfae PoC. 🤖 SPARQ agent — trust-graph authorisation PoC.

use crate::authindex::{ANY_CLIENT, ANY_ISSUER};
use crate::{PodStore, AUTH_GRAPH, AUTH_NS};
use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_core::Graph;
use sparq_engine::FxHashSet;
use sparq_trust::admit::{
    admit, admit_static, AdmittedFact, PresentedCredential, Session as TrustSession,
};
use sparq_trust::policy::TrustRule;
use sparq_trust::store::{AdmissionCacheKey, PolicyVersion, TrustDocument, TrustLayer, TrustStore};
use sparq_trust::wire::{derive_conditional_grants, derive_grants, ConditionalGrant};
use sparq_zk::field::Fr;

/// What the trust-graph admission pass decided and installed.
#[derive(Debug, Clone, Default)]
pub struct TrustAdmissionOutcome {
    /// The issuer-tagged facts that passed the admission gate (possibly empty —
    /// default-deny). Each is marked `trust:admitted` in the design's terms.
    pub admitted: Vec<AdmittedFact>,
    /// The `auth:*` grant triples derived by merging the admitted facts with the
    /// `.acr` ABAC rule and installed into `<urn:sparq:auth>` (possibly empty).
    pub installed_grants: Vec<Triple>,
}

/// What the **static** (materialise-time) trust-graph admission pass decided and
/// installed (the `sq-xc4y` static/dynamic split — see
/// [`PodStore::admit_trust_credential_static`]).
#[derive(Debug, Clone, Default)]
pub struct TrustStaticOutcome {
    /// The conditional grants derived from the statically-admitted facts. Each carries
    /// the bound holder + the freshness deadline as DYNAMIC conditions re-checked per
    /// request (NOT a frozen unconditional allow).
    pub conditional_grants: Vec<ConditionalGrant>,
    /// The number of distinct `auth:ConditionalGrant` nodes this admission has in
    /// `<urn:sparq:auth>`, whether it installed them now or found them installed.
    pub installed_count: usize,
    /// Whether a remembered verdict answered: the admission gate did not run and the view
    /// did not change.
    pub cached: bool,
}

/// A verdict that installed grants, with every input it was derived from.
#[derive(Debug)]
struct TrustVerdict {
    /// Selects candidates; the other fields decide whether one is reused.
    key: AdmissionCacheKey,
    /// The commitment to the credential's graph, which a revocation matches on.
    evidence: Fr,
    credential: PresentedCredential,
    /// The rules in force when it was derived.
    rules: Vec<TrustRule>,
    /// Whether `rules` came from the store's policy, so a policy change can retract it.
    from_store: bool,
    target: NamedNode,
    abac_rule_n3: String,
    grants: Vec<ConditionalGrant>,
    /// The IRIs of the conditional-grant nodes it has in the view.
    heads: Vec<String>,
}

impl TrustVerdict {
    /// Whether every grant has passed its freshness deadline at `now`.
    fn lapsed(&self, now: i64) -> bool {
        self.grants.iter().all(|g| g.not_after_unix_secs < now)
    }
}

/// The trust policy a [`PodStore`] admits credentials under and the verdicts it has
/// installed.
#[derive(Debug, Default)]
pub(crate) struct TrustState {
    policy: TrustStore,
    /// The auth-view epoch at which every verdict was last known to be in the view.
    epoch: u64,
    verdicts: Vec<TrustVerdict>,
}

impl PodStore {
    /// Run the trust-graph admission gate over a presented `credential`, merge the
    /// admitted facts with the controller-authored `.acr` `abac_rule_n3` via the
    /// shipped N3 reasoner, and install the derived `auth:*` grants into
    /// `<urn:sparq:auth>` on top of the current (WAC/ACP) view, then reindex so the
    /// grant takes effect on the next [`PodStore::accessible`] / [`PodStore::query_as`].
    ///
    /// Call a static `materialize_*` FIRST if you also want the WAC/ACP grants present;
    /// this adds to whatever auth view currently exists. The grants are **appended** —
    /// a trust-graph grant can never drop a WAC/ACP grant (it only unions allows).
    ///
    /// `rules` is the parsed, **Control-gated** trust policy (see
    /// [`sparq_trust::parse_policy`]); `session` is the **per-request** requester
    /// context (agent + `now`); `target` is the requested resource (the `trust:scope`
    /// check). This is a **per-request** decision and MUST be re-run per request for a
    /// credential-gated resource (`sq-xc4y`) — it is NOT a materialise-once operation.
    ///
    /// # Honest scope
    ///
    /// RESEARCH prototype, NOT a security guarantee. No privacy / unlinkability /
    /// anonymity; the holder binding is clear-WebID (`sq-wvne`); the ZK estate is
    /// externally unaudited (`sq-qhy4`). See the module + `sparq-trust` docs.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a view write fails or the N3 merge of the admitted facts with
    /// the ABAC rule fails to reason (a malformed rule). Admission itself never errors: a credential
    /// that fails any gate simply admits nothing (fail-closed, empty outcome).
    pub fn admit_trust_credential_and_materialize(
        &mut self,
        credential: &PresentedCredential,
        rules: &[TrustRule],
        session: &TrustSession,
        target: &NamedNode,
    ) -> Result<TrustAdmissionOutcome, String> {
        let rule = abac_rule_n3_for(self);
        self.admit_trust_credential_with_rule(credential, rules, session, target, rule)
    }

    /// As [`PodStore::admit_trust_credential_and_materialize`] but with an explicit
    /// `abac_rule_n3` (the controller-authored `.acr` ABAC rule, e.g.
    /// `{ ?x schema:age ?y . ?y math:greaterThan 18 } => { ?x auth:read <r> }`),
    /// rather than reading it from the store. This is the v1 PoC entry point: the rule
    /// is the trusted root carried in the Control-gated `.acr` channel. The credential was
    /// admitted for `target`, so of the access the rule derives only that on `target`, named
    /// by exactly this IRI, is installed. An `auth:deny*` holds on any resource.
    ///
    /// **Snapshot path (`sq-xc4y`).** Like `admit_trust_credential_and_materialize`,
    /// this installs an UNCONDITIONAL grant valid for the supplied `session` only. To
    /// populate a long-lived materialise-once view, use
    /// [`PodStore::admit_trust_credential_static`] instead.
    ///
    /// # Errors
    ///
    /// Returns an error if reasoning fails, if the rule derives an `auth:` property other than the
    /// four modes and the four denies, or if the authorization view cannot be written.
    pub fn admit_trust_credential_with_rule(
        &mut self,
        credential: &PresentedCredential,
        rules: &[TrustRule],
        session: &TrustSession,
        target: &NamedNode,
        abac_rule_n3: &str,
    ) -> Result<TrustAdmissionOutcome, String> {
        let admitted = admit(credential, rules, session, target);
        let mut grants = derive_grants(&admitted, abac_rule_n3)?;
        // Dropping these unsaid could drop a restriction.
        if let Some(g) = grants.iter().find(|g| {
            !is_deny(&g.predicate) && mode_iri_for_auth_pred(g.predicate.as_str()).is_none()
        }) {
            return Err(format!(
                "the rule derives {}, which admission does not install",
                g.predicate
            ));
        }
        grants.retain(|g| is_iri(&g.object, target) || is_deny(&g.predicate));
        // A dropped view is not rebuilt by trust grants (see `PodStore::grant_view`).
        match self.grant_view() {
            Some(view) if !grants.is_empty() => {
                let result = install_auth_grants(view, &grants);
                self.grant_write_result(result)?;
                self.reindex_with(crate::ReindexScope::Full);
            }
            Some(_) => {}
            None => grants.clear(),
        }
        Ok(TrustAdmissionOutcome {
            admitted,
            installed_grants: grants,
        })
    }

    /// Run the **STATIC** trust-graph admission pass (the materialise-time half of the
    /// `sq-xc4y` split) over a presented `credential`, derive the `auth:*` grants by
    /// merging the statically-admitted facts with the controller-authored `.acr`
    /// `abac_rule_n3`, and install each as a **conditional grant**
    /// (`auth:ConditionalGrant`) into `<urn:sparq:auth>`.
    ///
    /// Unlike [`PodStore::admit_trust_credential_with_rule`], this takes **no
    /// `Session`**: it decides only the session-INDEPENDENT class (signature,
    /// statement-type scope, reserved-predicate guard, `trust:scope`) and DEFERS the
    /// per-request holder binding + freshness to the installed conditional grant. The
    /// grant's `auth:agent` is the credential subject (re-checked against
    /// `Session.agent` per request) and its `auth:notAfter` is `issued_at + freshWithin`
    /// rendered as an `xsd:dateTime` (re-checked against `Session.now` per request) — the
    /// shipped sq-0q7n path. So a request as the wrong holder, or after the credential
    /// lapses, or before it was issued (`auth:notBefore` is `issued_at`), is denied at
    /// **query time** without a re-materialise, and the dynamic
    /// decision is **never frozen** into the materialise-once view. This is the install
    /// path to use for a long-lived view.
    ///
    /// The grants are **appended** on top of the current (WAC/ACP) view — a trust-graph
    /// grant can never drop a WAC/ACP grant. The credential was admitted for `target`, so a
    /// grant the rule derives on another resource is not installed.
    ///
    /// # Honest scope
    ///
    /// RESEARCH prototype, NOT a security guarantee. No privacy / unlinkability /
    /// anonymity; the holder binding is clear-WebID (`sq-wvne`); the ZK estate is
    /// externally unaudited (`sq-qhy4`). See the module + `sparq-trust` docs.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a view write fails, or the N3 merge of the statically-admitted facts with
    /// `abac_rule_n3` fails to reason (a malformed rule). Admission itself never errors:
    /// a credential that fails any static gate simply admits nothing (fail-closed).
    pub fn admit_trust_credential_static(
        &mut self,
        credential: &PresentedCredential,
        rules: &[TrustRule],
        target: &NamedNode,
        abac_rule_n3: &str,
    ) -> Result<TrustStaticOutcome, String> {
        self.admit_static_verdict(credential, rules.to_vec(), None, target, abac_rule_n3)
    }

    /// Admit a presented `credential` for `target` under the store's own trust policy: the
    /// effective rules are the server-wide document narrowed by every per-`.acr` document
    /// covering `target` ([`TrustStore::effective_rules_at`]), so a caller cannot admit under
    /// rules the policy does not hold. With no server-wide document nothing is admitted.
    ///
    /// The derived grants are installed as [`PodStore::admit_trust_credential_static`]
    /// installs them, holder and freshness re-checked per request, and are limited to
    /// `target`. Presenting the same credential again
    /// answers from the remembered verdict ([`TrustStaticOutcome::cached`]) until something
    /// it rests on changes; see the module docs for what retracts one. The store does not
    /// hold `abac_rule_n3`, so presenting the credential under another rule text is a second
    /// admission beside the first. After tightening a rule, retract what it admitted with
    /// [`PodStore::revoke_trust_credential`] or a static re-materialization.
    ///
    /// `now_unix_secs` is the trusted current time. It decides which certification windows
    /// are open, and only a grant in its validity period at that time is installed.
    ///
    /// # Errors
    ///
    /// As [`PodStore::admit_trust_credential_static`].
    pub fn admit_trust_credential(
        &mut self,
        credential: &PresentedCredential,
        target: &NamedNode,
        abac_rule_n3: &str,
        now_unix_secs: i64,
    ) -> Result<TrustStaticOutcome, String> {
        let rules = self.trust.policy.effective_rules_at(target, now_unix_secs);
        self.admit_static_verdict(credential, rules, Some(now_unix_secs), target, abac_rule_n3)
    }

    /// The trust policy [`PodStore::admit_trust_credential`] admits under.
    pub fn trust_store(&self) -> &TrustStore {
        &self.trust.policy
    }

    /// Replace the whole trust policy, retracting every grant admitted under the previous
    /// one. Returns the number of verdicts retracted.
    ///
    /// # Errors
    ///
    /// Returns an error if the authorization view cannot be written; the view is then
    /// dropped, so every request is denied until it is re-materialized.
    pub fn set_trust_store(&mut self, policy: TrustStore) -> Result<usize, String> {
        self.trust.policy = policy;
        self.change_trust_grants(|v| v.from_store, None)
    }

    /// Install or update one trust document, retracting every grant admitted for a target
    /// it covers. Returns the number of verdicts retracted.
    ///
    /// # Errors
    ///
    /// Returns an error, changing nothing, if the document's version is not newer than the
    /// one stored at its layer. A failed view write is reported as
    /// [`PodStore::set_trust_store`] reports it.
    pub fn put_trust_document(&mut self, document: TrustDocument) -> Result<usize, String> {
        self.trust.policy.put(document).map_err(|e| e.to_string())?;
        self.retract_superseded_trust_grants()
    }

    /// Remove the trust document at `layer`, retracting every grant admitted for a target
    /// it covered. Returns the number of verdicts retracted.
    ///
    /// # Errors
    ///
    /// As [`PodStore::set_trust_store`].
    pub fn revoke_trust_document(&mut self, layer: &TrustLayer) -> Result<usize, String> {
        self.trust.policy.revoke(layer);
        self.retract_superseded_trust_grants()
    }

    /// Retract every grant a presentation of `credential` installed, for any target and
    /// under any rules: the entry point for a status check that finds it revoked. The match
    /// is on the credential's committed graph, so neither its asserted issuance time nor
    /// the encoding of its signature matters. Presenting a credential with
    /// [`PresentedCredential::revoked`] set does the same. Returns the number of verdicts
    /// retracted.
    ///
    /// Grants from [`PodStore::admit_trust_credential_with_rule`] are per-request snapshots
    /// and are not tracked.
    ///
    /// # Errors
    ///
    /// As [`PodStore::set_trust_store`].
    pub fn revoke_trust_credential(&mut self, credential: &PresentedCredential) -> Result<usize, String> {
        match evidence_commitment(credential) {
            Some(evidence) => self.change_trust_grants(|v| v.evidence == evidence, None),
            None => Ok(0), // never admitted
        }
    }

    /// Retract the verdicts whose target is under a different policy version than the one
    /// they were derived from.
    fn retract_superseded_trust_grants(&mut self) -> Result<usize, String> {
        let policy = std::mem::take(&mut self.trust.policy);
        let retracted = self.change_trust_grants(
            |v| v.from_store && policy.policy_version(&v.target) != v.key.policy_version,
            None,
        );
        self.trust.policy = policy;
        retracted
    }

    /// The one static admission path. `now` is `Some` when `rules` were derived from the
    /// store's policy.
    fn admit_static_verdict(
        &mut self,
        credential: &PresentedCredential,
        rules: Vec<TrustRule>,
        now: Option<i64>,
        target: &NamedNode,
        abac_rule_n3: &str,
    ) -> Result<TrustStaticOutcome, String> {
        if credential.revoked {
            self.revoke_trust_credential(credential)?;
            return Ok(TrustStaticOutcome::default());
        }
        let Some(key) = self.admission_key(credential, target, now.is_some()) else {
            return Ok(TrustStaticOutcome::default()); // no claim is bound to a holder
        };
        self.forget_dropped_trust_verdicts();
        // The same admission, but for the credential.
        let same_request = |v: &TrustVerdict| {
            v.from_store == now.is_some()
                && v.target == *target
                && v.abac_rule_n3 == abac_rule_n3
        };
        // Two explicit rule lists are two admissions; a policy has one at a time.
        let same_rules = |v: &TrustVerdict| v.from_store || v.rules == rules;
        let lapsed = |v: &TrustVerdict| now.is_some_and(|now| v.lapsed(now));
        if self.may_install_grants() {
            let known = self
                .trust
                .verdicts
                .iter()
                .find(|v| {
                    v.key == key
                        && same_request(v)
                        && v.credential == *credential
                        && v.rules == rules
                        && !lapsed(v)
                });
            if let Some(v) = known {
                return Ok(TrustStaticOutcome {
                    conditional_grants: v.grants.clone(),
                    installed_count: v.heads.len(),
                    cached: true,
                });
            }
        }
        let mut grants =
            derive_conditional_grants(&admit_static(credential, &rules, target), abac_rule_n3)?;
        grants.retain(|g| is_iri(&g.grant.object, target));
        let issued_at = credential.issued_at_unix_secs;
        if let Some(now) = now {
            // Only grants that are in their validity period at `now`.
            grants.retain(|g| issued_at <= now && g.not_after_unix_secs >= now);
        }
        let mut heads: Vec<String> = grants.iter().filter_map(|g| grant_iri(target, g, issued_at)).collect();
        heads.sort_unstable();
        heads.dedup();
        let installed_count = if self.may_install_grants() { heads.len() } else { 0 };
        let verdict = match evidence_commitment(credential) {
            Some(evidence) if installed_count > 0 => Some(TrustVerdict {
                key,
                evidence,
                credential: credential.clone(),
                rules: rules.clone(),
                from_store: now.is_some(),
                target: target.clone(),
                abac_rule_n3: abac_rule_n3.to_owned(),
                grants: grants.clone(),
                heads,
            }),
            _ => None,
        };
        // What this admission supersedes. A refusal supersedes only the verdict on the very
        // same credential: one that copies another's claims without its signature must not
        // retract that other's grant. An admitted credential is signed, so it also replaces
        // a verdict on a re-encoding of itself, and the ledger holds one per credential.
        // The same holds for explicit rules parsed afresh: their blank nodes are renamed, so
        // the lists differ, but the verdict is the one that has the same grants.
        let admitted = verdict
            .as_ref()
            .map(|v| (v.evidence, v.credential.issued_at_unix_secs, v.heads.clone()));
        let superseded = |v: &TrustVerdict| {
            let replaced = admitted.as_ref().is_some_and(|(evidence, issued_at, heads)| {
                *evidence == v.evidence
                    && *issued_at == v.credential.issued_at_unix_secs
                    && (same_rules(v) || *heads == v.heads)
            });
            same_request(v) && (replaced || (v.credential == *credential && same_rules(v)))
        };
        self.change_trust_grants(|v| lapsed(v) || superseded(v), verdict)?;
        Ok(TrustStaticOutcome { conditional_grants: grants, installed_count, cached: false })
    }

    /// The cache key of admitting `credential` for `target`, or `None` when no claim has an
    /// IRI subject to bind a grant to. The holder is the least of those subjects, so it does
    /// not depend on the order the claims were listed in.
    fn admission_key(
        &self,
        credential: &PresentedCredential,
        target: &NamedNode,
        from_store: bool,
    ) -> Option<AdmissionCacheKey> {
        let holder = credential
            .graph
            .iter()
            .filter_map(|t| match &t.subject {
                NamedOrBlankNode::NamedNode(n) => Some(n),
                NamedOrBlankNode::BlankNode(_) => None,
            })
            .min_by_key(|n| n.as_str())?;
        let mut key = self.trust.policy.admission_cache_key(credential, holder, target);
        if !from_store {
            key.policy_version = PolicyVersion(0); // an explicit rule list has no version
        }
        Some(key)
    }

    /// Forget the verdicts whose grants are no longer in the view. Every rebuild of the
    /// view bumps the epoch, so this looks only when something else has changed it.
    fn forget_dropped_trust_verdicts(&mut self) {
        if self.trust.epoch == self.epoch {
            return;
        }
        let present: FxHashSet<String> = match self.graph.named_graph(&auth_graph_name()) {
            Some(view) if !self.trust.verdicts.is_empty() => crate::loader::graph_triples(view)
                .into_iter()
                .filter_map(|[s, _, _]| match s {
                    Term::NamedNode(n) => Some(n.into_string()),
                    _ => None,
                })
                .collect(),
            _ => FxHashSet::default(),
        };
        self.trust.verdicts.retain(|v| v.heads.iter().any(|h| present.contains(h)));
        self.trust.epoch = self.epoch;
    }

    /// Remove the verdicts `gone` selects, add `new`, and bring the view in line: a grant
    /// leaves it only when no remaining verdict rests on it. Returns the number removed.
    fn change_trust_grants(
        &mut self,
        gone: impl Fn(&TrustVerdict) -> bool,
        new: Option<TrustVerdict>,
    ) -> Result<usize, String> {
        self.forget_dropped_trust_verdicts();
        let (gone, mut kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.trust.verdicts).into_iter().partition(gone);
        let added: Vec<[Term; 3]> = new
            .iter()
            .flat_map(|v| {
                let issued_at = v.credential.issued_at_unix_secs;
                v.grants.iter().filter_map(move |g| conditional_grant_head(&v.target, g, issued_at))
            })
            .flatten()
            .collect();
        kept.extend(new);
        let held: FxHashSet<&String> = kept.iter().flat_map(|v| &v.heads).collect();
        let stale: FxHashSet<String> = gone
            .iter()
            .flat_map(|v| &v.heads)
            .filter(|h| !held.contains(h))
            .cloned()
            .collect();
        self.trust.verdicts = kept;
        if added.is_empty() && stale.is_empty() {
            return Ok(gone.len());
        }
        // An empty view means "materialized, nothing granted" once a static materialization
        // has produced one, and must not be left behind otherwise.
        let keep_empty = self.installed_acp.is_some();
        if let Some(view) = self.grant_view() {
            let result = rewrite_auth_view(view, &stale, added, keep_empty);
            self.grant_write_result(result)?;
            self.reindex_with(crate::ReindexScope::Full);
            self.trust.epoch = self.epoch;
        }
        Ok(gone.len())
    }
}

fn is_iri(term: &Term, iri: &NamedNode) -> bool {
    matches!(term, Term::NamedNode(n) if n == iri)
}

fn is_deny(predicate: &NamedNode) -> bool {
    predicate
        .as_str()
        .strip_prefix(AUTH_NS)
        .is_some_and(|p| matches!(p, "denyRead" | "denyWrite" | "denyAppend" | "denyControl"))
}

/// v1 PoC: there is no in-store ABAC-rule discovery yet (that is P4 — trust-document
/// storage). The default rule-less merge derives nothing; callers pass the `.acr`
/// rule explicitly via [`PodStore::admit_trust_credential_with_rule`]. Kept as a seam
/// so a future P4 can resolve the rule from the `.acr` graph.
fn abac_rule_n3_for(_store: &PodStore) -> &'static str {
    ""
}

/// The commitment identifying a credential's claims, or `None` for a graph that has none
/// (which the gate never admits).
fn evidence_commitment(credential: &PresentedCredential) -> Option<Fr> {
    let salt = sparq_zk::encode::salt_from_bytes(&credential.salt);
    sparq_zk::commit::commit_triples(&credential.graph, salt).ok().map(|c| c.commitment)
}

fn auth_graph_name() -> Term {
    Term::NamedNode(NamedNode::new_unchecked(AUTH_GRAPH))
}

/// Append `auth:*` grant triples into `<urn:sparq:auth>` (creating it if absent),
/// de-duplicated — the same install discipline the ODRL bridge uses, kept local to
/// the `trust-graph` feature so it composes with the unchanged materialiser without
/// touching the ODRL path.
fn install_auth_grants(graph: &mut Graph, grants: &[Triple]) -> Result<(), String> {
    let added = grants
        .iter()
        .map(|t| {
            let subject = match &t.subject {
                NamedOrBlankNode::NamedNode(n) => Term::NamedNode(n.clone()),
                NamedOrBlankNode::BlankNode(b) => Term::BlankNode(b.clone()),
            };
            [subject, Term::NamedNode(t.predicate.clone()), t.object.clone()]
        })
        .collect();
    rewrite_auth_view(graph, &FxHashSet::default(), added, true)
}

/// Rewrite `<urn:sparq:auth>` without the triples about a `stale` conditional grant and
/// with `added`, de-duplicated. A result with no triples is installed as an empty view only
/// when `keep_empty`, and otherwise removes it.
fn rewrite_auth_view(
    graph: &mut Graph,
    stale: &FxHashSet<String>,
    added: Vec<[Term; 3]>,
    keep_empty: bool,
) -> Result<(), String> {
    let g_name = auth_graph_name();
    let mut terms: Vec<[Term; 3]> = match graph.named_graph(&g_name) {
        Some(view) => crate::loader::graph_triples(view),
        None => Vec::new(),
    };
    terms.retain(|[s, _, _]| !matches!(s, Term::NamedNode(n) if stale.contains(n.as_str())));
    for t in added {
        if !terms.contains(&t) {
            terms.push(t);
        }
    }
    if terms.is_empty() && !keep_empty {
        return crate::loader::drop_named_view(graph, &g_name);
    }
    let mut dict = sparq_core::dict::Dict::new();
    let ids: Vec<[sparq_core::dict::Id; 3]> = terms
        .iter()
        .map(|t| [dict.intern(&t[0]), dict.intern(&t[1]), dict.intern(&t[2])])
        .collect();
    crate::loader::install_named_view(graph, g_name, Graph::from_parts(dict, ids))
}

/// The triples of one `auth:ConditionalGrant` for a derived trust-graph grant, with its DYNAMIC
/// conditions (holder + freshness) carried as data the shipped sq-0q7n
/// `AuthIndex::cond_applies` path re-checks **per request** — the materialise-time half
/// of the `sq-xc4y` split. The head is the SAME shape the ODRL bridge emits
/// (`conditional_grants`), so it is honoured by the unchanged session-scoped
/// evaluator:
///
/// - `auth:effect auth:Allow` — a conditional allow;
/// - `auth:agent <holder>` — the bound holder, re-checked against `Session.agent`
///   per request (the deferred DYNAMIC holder binding; a different requester never
///   matches);
/// - `auth:client auth:AnyClient` / `auth:issuer auth:AnyIssuer` — a trust-graph grant
///   carries no client/issuer constraint (it spans those dimensions' tops, stated
///   explicitly so the fail-closed head convention applies);
/// - `auth:mode <acl#…>` + `auth:graph <target>` — the access this grant confers;
/// - `auth:notAfter "<issued_at+freshWithin>"^^xsd:dateTime` — the freshness deadline,
///   re-checked against `Session.now` per request (the deferred DYNAMIC freshness check;
///   a lapsed credential denies *that request* without a re-materialise);
/// - `auth:notBefore "<issued_at>"^^xsd:dateTime` — its start, so a grant is never in
///   force for longer than `freshWithin`, whatever issue time is stated.
///
/// `None` for a derived predicate that is not one of the four access modes.
fn conditional_grant_head(target: &NamedNode, cg: &ConditionalGrant, issued_at: i64) -> Option<Vec<[Term; 3]>> {
    let mode_iri = mode_iri_for_auth_pred(cg.grant.predicate.as_str())?;
    let not_before = unix_to_xsd_datetime(issued_at);
    let not_after = unix_to_xsd_datetime(cg.not_after_unix_secs);
    let grant_iri = grant_iri(target, cg, issued_at)?;
    let g = Term::NamedNode(NamedNode::new_unchecked(&grant_iri));
    let xsd_datetime = NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#dateTime");
    Some(vec![
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
            )),
            Term::NamedNode(NamedNode::new_unchecked(format!(
                "{AUTH_NS}ConditionalGrant"
            ))),
        ],
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}effect"))),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}Allow"))),
        ],
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}agent"))),
            Term::NamedNode(cg.holder.clone()),
        ],
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}client"))),
            Term::NamedNode(NamedNode::new_unchecked(ANY_CLIENT)),
        ],
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}issuer"))),
            Term::NamedNode(NamedNode::new_unchecked(ANY_ISSUER)),
        ],
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}mode"))),
            Term::NamedNode(NamedNode::new_unchecked(mode_iri)),
        ],
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}graph"))),
            Term::NamedNode(target.clone()),
        ],
        [
            g.clone(),
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}notBefore"))),
            Term::Literal(Literal::new_typed_literal(not_before, xsd_datetime.clone())),
        ],
        [
            g,
            Term::NamedNode(NamedNode::new_unchecked(format!("{AUTH_NS}notAfter"))),
            Term::Literal(Literal::new_typed_literal(not_after, xsd_datetime)),
        ],
    ])
}

/// The IRI of the conditional grant for `cg` on `target`, deterministic in everything the
/// grant says (holder, mode, graph, period): re-running an admission is idempotent, and a
/// different period does not overwrite an earlier one.
fn grant_iri(target: &NamedNode, cg: &ConditionalGrant, issued_at: i64) -> Option<String> {
    let mode_iri = mode_iri_for_auth_pred(cg.grant.predicate.as_str())?;
    Some(format!(
        "urn:sparq:trust-cond?agent={}&mode={}&graph={}&notBefore={}&notAfter={}",
        sparq_reason::n3::encode_for_uri(cg.holder.as_str()),
        sparq_reason::n3::encode_for_uri(mode_iri),
        sparq_reason::n3::encode_for_uri(target.as_str()),
        sparq_reason::n3::encode_for_uri(&unix_to_xsd_datetime(issued_at)),
        sparq_reason::n3::encode_for_uri(&unix_to_xsd_datetime(cg.not_after_unix_secs)),
    ))
}

/// Map a derived `auth:read|write|append|control` predicate IRI to its `acl:` mode IRI
/// (the `auth:mode` object on a conditional grant). Returns `None` for any non-mode
/// `auth:` predicate (fail-closed: nothing installed).
fn mode_iri_for_auth_pred(pred: &str) -> Option<&'static str> {
    match pred.strip_prefix(AUTH_NS)? {
        "read" => Some("http://www.w3.org/ns/auth/acl#Read"),
        "write" => Some("http://www.w3.org/ns/auth/acl#Write"),
        "append" => Some("http://www.w3.org/ns/auth/acl#Append"),
        "control" => Some("http://www.w3.org/ns/auth/acl#Control"),
        _ => None,
    }
}

use sparq_core::civil::format_utc as unix_to_xsd_datetime;

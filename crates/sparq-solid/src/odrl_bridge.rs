//! sq-h3uk — bridge the `sparq-policy` ODRL evaluator into the
//! `<urn:sparq:auth>` AUTH_GRAPH so the existing graph-level WAC/ACP enforcement
//! applies a matched ODRL [`Permission`](sparq_policy::Rule).
//!
//! # What this is (and is NOT)
//!
//! This is the **single-node** bridge of epic sq-3183 — a research-track surface,
//! NOT a production cutover and NOT the federated/ZK-disclosure path (that one is
//! gated on ZK soundness remediation). It composes two opt-in crates:
//!
//! - `sparq-policy` answers a usage-control question — *may this party USE this
//!   asset, for purpose P, until time T, with obligation O discharged?* — and
//!   returns a fail-closed [`Decision`](sparq_policy::Decision).
//! - `sparq-solid` enforces graph-level access: a principal × [`Mode`] → graph set
//!   is read out of the `<urn:sparq:auth>` view (see [`crate::AuthIndex`]).
//!
//! The bridge **materializes** a definite ODRL Permit as the very same
//! `principal auth:<mode> graphName` triples the existing enforcement already
//! understands, appending them into the AUTH_GRAPH. Net effect: an ODRL
//! `Permission` (action + constraints satisfied + duties discharged) becomes a
//! concrete WAC/ACP grant honoured by the current enforcement — **no new
//! enforcement engine**, the existing one is reused unchanged.
//!
//! # Fail-closed
//!
//! Every allow this module writes comes from sparq-policy's one decision point: a
//! one-shot, counted or N3-derived allow only from the [`Permit`] that
//! [`sparq_policy::decide`] issues (the N3 reasoner's derived grant is kept only when it
//! is exactly the permit's). It has no public constructor, and the triple carries
//! exactly its party, mapped action and target. The requested ODRL action must map to a
//! concrete WAC/ACP [`Mode`]; the party must be one agent (not `auth:Public`,
//! `auth:Authenticated` or a reserved encoding) and the recipient the decision checked,
//! if any; and the permit must depend on nothing that can change ([`Permit::lasting`]:
//! an unconstrained grant to the named party, in a policy with no prohibitions), since
//! the stored triple is never re-checked. A Deny, an ambiguous evaluation, an unmapped action, or a missing
//! party/target materializes **nothing** — access is never widened on ambiguity.
//!
//! # Action → Mode mapping
//!
//! The ODRL request's `action` IRI is mapped to a WAC/ACP [`Mode`] by
//! [`action_to_mode`]. The mapping is deliberately conservative (a permit only ever
//! grants the *narrowest* mode the action denotes):
//!
//! | ODRL action (`odrl:`)                                   | WAC/ACP [`Mode`] |
//! |---------------------------------------------------------|------------------|
//! | `read`, `display`, `present`, `print`, `play`           | [`Mode::Read`]   |
//! | `append`                                                | [`Mode::Append`] |
//! | `modify`, `delete`, `write`                             | [`Mode::Write`]  |
//! | anything else (incl. the `odrl:use` umbrella)           | **unmapped → no grant** |
//!
//! The `odrl:use` umbrella is intentionally **not** mapped to a write/control mode:
//! `use` subsumes its sub-actions in the ODRL hierarchy (`read`/`write`/`modify`/… —
//! everything except the disjoint `transfer` ownership subtree, sq-euhr3),
//! so materializing it as a single WAC mode would have to pick the widest, violating
//! fail-closed. A caller that wants `use → Read` should request `odrl:read` explicitly
//! (a `use` permission in the policy still *grants* a `read` request — `odrl:use`
//! permits its sub-actions in the evaluator — so the bridge maps the **request**
//! action, which is concrete).
//!
//! ## SPARQL-query profile decision — sq-lrtc3.2
//!
//! A SPARQL query is represented by the standard `odrl:read` action; sparq does
//! **not** mint a profile-specific query action IRI. Query execution observes graph
//! content and therefore fits the existing `read` action and [`Mode::Read`] exactly,
//! while a new action would require every policy producer and ODRL processor to learn
//! sparq-specific vocabulary without providing a narrower enforcement mode.
//!
//! This contract does not map `odrl:use` transitively. The ODRL evaluator may use the
//! action hierarchy to decide that a `use` permission covers a concrete `read`
//! request, but materialization maps the **request action**, never the permission's
//! ancestor action. A request presented merely as `odrl:use` remains unmapped because
//! that umbrella also covers mutation actions; treating it as query/read would silently
//! narrow an ambiguous request and could grant the wrong capability. Callers must
//! present SPARQL query requests as `odrl:read`.
//!
//! # Prohibitions → `auth:deny<Mode>` (deny-overrides) — sq-w693
//!
//! A matched ODRL **Prohibition** is the dual of a Permit: it carves an action out
//! of access. [`materialize_prohibition`] materializes it as the explicit
//! `principal auth:deny<Mode> target` triple the enforcement already understands —
//! `auth:denyRead`/`denyWrite`/`denyAppend`/`denyControl`, via the SAME
//! [`action_to_mode`] mapping (the request's concrete action → the narrowest denied
//! mode). The existing session layer ([`crate::AuthIndex::accessible`]) computes
//! `∪ allow ∖ ∪ deny`, so a materialized deny **takes precedence over any allow
//! grant** for the same principal+target+mode — *deny-overrides*, the same conflict
//! resolution the ODRL evaluator applies (a matching prohibition overrides any
//! permission). No new enforcement engine: the deny path already existed
//! ([`Mode::from_pred`](crate::Mode) parses `deny*`); the bridge only emits the triples.
//!
//! A prohibition materializes a deny **only** when [`sparq_policy::matched_prohibition`]
//! reports it carves THIS request out (action permits + target/assignee agree +
//! constraints satisfied) AND the request action [`action_to_mode`]-maps AND the
//! request names a target graph IRI. A prohibition matched by an anonymous request
//! denies every session on the target, since there is no party to scope it to. An
//! un-matched / unmapped / targetless prohibition materializes **nothing**; a deny is
//! never silently dropped to widen access.
//!
//! [`materialize_policy`] composes the two: it materializes every applicable Permit
//! grant AND every matched-Prohibition deny for the request, so a policy carrying both
//! a permission and a prohibition on the same principal+target+mode emits both triples,
//! and the deny **wins** at enforcement time.
//!
//! # Deny RETRACTION on prohibition withdrawal — sq-2pcf
//!
//! The sq-dpk4 [`BridgeLedger`] replays each tracked materialization on
//! [`refresh`](BridgeLedger::refresh), dropping the ones that no longer hold. For an
//! *allow* grant the rule is simple: re-evaluate, and a non-Permit (withdrawn / lapsed
//! / now-Denied / **ambiguous**) emits nothing → the grant is dropped → access is GONE.
//! Dropping on ambiguity is the right (fail-closed) call for an allow.
//!
//! A materialized **deny** is the mirror image, and so its retraction rule must be the
//! mirror image too. A deny should be RETRACTED — restoring access — only when the
//! underlying ODRL Prohibition is genuinely **withdrawn or lapses**. If we reused the
//! allow rule (drop the deny whenever the prohibition no longer matches), an *ambiguous*
//! re-evaluation — a prohibition that still structurally names the request but carries a
//! constraint the refresh request supplies no evidence for — would silently retract the
//! deny and **restore access on missing evidence: fail-OPEN**. That is exactly the trap
//! this bead closes.
//!
//! So deny retraction consults [`sparq_policy::prohibition_status`], a three-valued
//! refinement of [`matched_prohibition`]:
//!
//! | [`ProhibitionStatus`]                       | meaning                                                     | deny action        |
//! |---------------------------------------------|-------------------------------------------------------------|--------------------|
//! | [`Applies`](ProhibitionStatus::Applies)     | a prohibition still carves the request out                  | **keep** (re-emit) |
//! | [`Ambiguous`](ProhibitionStatus::Ambiguous) | still structurally names it, but a constraint is unprovable | **keep** (re-emit) |
//! | [`Withdrawn`](ProhibitionStatus::Withdrawn) | no prohibition names it, or every one is *definitely* false | **retract** (drop) |
//!
//! "Definitely false" means the refresh request DID supply evidence for the dimension
//! and the comparison failed (e.g. a `dateTime < 2026-01-01` window with an actual time
//! of `2026-06-01` — the window has provably lapsed). Only then is the carve-out known
//! to be gone. A retracted deny composes with deny-overrides as expected: it may
//! re-expose an allow grant for the same principal+target+mode — correct, *because the
//! prohibition is genuinely gone*. Static (non-bridged) `auth:deny*` rules are never in
//! the ledger and so are never re-evaluated or retracted by this path.

use crate::authindex::{Mode, PUBLIC};
use crate::{AUTH_BRIDGED_GRAPH, AUTH_GRAPH, AUTH_NS, SOLIDX_NS};
use oxrdf::{Literal, NamedNode, Term};
use sparq_core::dict::{is_inline, Dict, Id, TermParts};
use sparq_core::meter::{Dim, TermRef};
use sparq_core::Graph;
use sparq_policy::{
    conflict_admissibility, evaluate, matched_prohibition, parse_policy_metered,
    prohibition_status, Permit, ProhibitionStatus, Request, Rule, ValidatedPolicy,
};
use sparq_reason::n3::compiled::{
    compile, compile_with_cycles, CompiledRuleSet,
};
use sparq_reason::{ClosureLimits, NegationCycles};
use std::sync::OnceLock;

/// Stratum A0 — the operand/combinator-arity guard whose `odrlx:shape
/// odrlx:Ambiguous` marks stratum A's and C's satisfaction rules negate. See
/// `rules/odrl-a0.n3` for why the satisfaction rules cannot be sound without it.
const ODRL_A0: &str = include_str!("../rules/odrl-a0.n3");
const ODRL_A: &str = include_str!("../rules/odrl-a.n3");
const ODRL_B: &str = include_str!("../rules/odrl-b.n3");
const ODRL_C: &str = include_str!("../rules/odrl-c.n3");
const ODRL_D: &str = include_str!("../rules/odrl-d.n3");

/// The five ODRL strata (`rules/odrl-{a0,a,b,c,d}.n3`, in evaluation order) lowered to
/// the id-level compiled IR, once per process — the same `OnceLock` shape
/// `crate::materialize`'s `wac_rules`/`acp_rules` use after sq-zgbso.4.
///
/// sq-zgbso.5: compilation is deterministic over `const` rule text, so the
/// result is cached verbatim — including a failure, which is returned as an ordinary
/// `Err` (a rule leaving the compiled subset must surface as a materialize error and a
/// refusal, never a panic and never a silently empty auth view).
fn odrl_rules() -> Result<&'static [CompiledRuleSet; 5], String> {
    static RULES: OnceLock<Result<[CompiledRuleSet; 5], String>> = OnceLock::new();
    RULES
        .get_or_init(|| {
            // odrl-b/c/d.n3 conclude a variable predicate next to store-scoped negation, so
            // they cannot be stratified yet: keep single-pass semantics by explicit opt-in.
            // Follow-up: rewrite them with one concrete conclusion per mode and drop the
            // opt-in.
            let legacy = |src| compile_with_cycles(src, NegationCycles::SinglePass);
            Ok([
                compile(ODRL_A0)?,
                compile(ODRL_A)?,
                legacy(ODRL_B)?,
                legacy(ODRL_C)?,
                legacy(ODRL_D)?,
            ])
        })
        .as_ref()
        .map_err(|e| format!("ODRL rules: {}", e))
}

/// The ODRL namespace prefix (`odrl:`), re-exported for caller convenience.
pub const ODRL_NS: &str = sparq_policy::ODRL_NS;

/// Map an ODRL **request action** IRI to the WAC/ACP [`Mode`] it materializes as,
/// or `None` if the action has no faithful single-mode mapping (fail-closed: an
/// unmapped action never materializes a grant).
///
/// See the [module docs](self#action--mode-mapping) for the full table and the
/// rationale for leaving the `odrl:use` umbrella unmapped.
///
/// # Examples
///
/// ```
/// # use sparq_solid::odrl_bridge::action_to_mode;
/// # use sparq_solid::Mode;
/// assert_eq!(action_to_mode("http://www.w3.org/ns/odrl/2/read"), Some(Mode::Read));
/// assert_eq!(action_to_mode("http://www.w3.org/ns/odrl/2/modify"), Some(Mode::Write));
/// assert_eq!(action_to_mode("http://www.w3.org/ns/odrl/2/append"), Some(Mode::Append));
/// // the umbrella action and unknown actions are unmapped (no grant)
/// assert_eq!(action_to_mode("http://www.w3.org/ns/odrl/2/use"), None);
/// ```
pub fn action_to_mode(action_iri: &str) -> Option<Mode> {
    let local = action_iri.strip_prefix(ODRL_NS)?;
    Some(match local {
        // Read-family: observe/render the resource's content.
        "read" | "display" | "present" | "print" | "play" => Mode::Read,
        // Append: add without removing (the strictly weaker write).
        "append" => Mode::Append,
        // Write-family: mutate/replace/remove the resource's content.
        "modify" | "delete" | "write" => Mode::Write,
        // `use` (umbrella) and everything else: no faithful single-mode mapping.
        _ => return None,
    })
}

/// The `auth:` view predicate a [`Mode`] grant is materialized under — the SAME
/// predicate the WAC/ACP rules emit and [`crate::AuthIndex`] reads
/// (`auth:read|write|append|control`).
fn mode_predicate(mode: Mode) -> &'static str {
    match mode {
        Mode::Read => "read",
        Mode::Write => "write",
        Mode::Append => "append",
        Mode::Control => "control",
    }
}

/// The `auth:deny<Mode>` view predicate a [`Mode`] DENY is materialized under — the
/// SAME predicate [`crate::AuthIndex`] parses into its deny map
/// (`auth:denyRead|denyWrite|denyAppend|denyControl`), so a materialized deny is
/// subtracted from the allow set by the existing `∪ allow ∖ ∪ deny` enforcement.
/// sq-w693.
fn deny_predicate(mode: Mode) -> &'static str {
    match mode {
        Mode::Read => "denyRead",
        Mode::Write => "denyWrite",
        Mode::Append => "denyAppend",
        Mode::Control => "denyControl",
    }
}

/// What the bridge decided and (on a Permit / matched Prohibition) materialized.
///
/// [`materialize_permission`] sets the `granted` / `grant_triple` fields;
/// [`materialize_prohibition`] sets the `prohibited` / `deny_triple` fields
/// (sq-w693); [`materialize_policy`] may set both at once (a policy with a
/// permission AND a prohibition for the request — the deny wins at enforcement time).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BridgeOutcome {
    /// Whether a definite Permit produced an allow grant.
    /// `false` ⇒ no allow triple was written to the AUTH_GRAPH (fail-closed).
    pub granted: bool,
    /// Whether a matched Prohibition produced a DENY. `false` ⇒ no `auth:deny*`
    /// triple was written (fail-closed). sq-w693.
    pub prohibited: bool,
    /// On a grant: the WAC/ACP mode the matched ODRL action mapped to. On a deny:
    /// the mode the prohibited action mapped to (`deny_triple`'s mode).
    pub mode: Option<Mode>,
    /// On a grant: the materialized `principal auth:<mode> graph` triple, as
    /// `(principal_iri, mode_predicate_iri, graph_iri)`, for audit/justification.
    pub grant_triple: Option<(String, String, String)>,
    /// On a deny: the materialized `principal auth:deny<Mode> graph` triple, as
    /// `(principal_iri, deny_predicate_iri, graph_iri)`. sq-w693.
    pub deny_triple: Option<(String, String, String)>,
    /// Whether the whole policy was **REFUSED** as unimplementable — the bridge cannot
    /// faithfully honour its declared `odrl:conflict` strategy, so it materialised
    /// NOTHING (no grant, no deny). Distinct from a plain deny (`granted == false`): a
    /// refusal is a loud, fail-closed rejection of the policy itself, not a rule that
    /// simply did not match. The reason is in [`reasons`](BridgeOutcome::reasons). See
    /// [`sparq_policy::conflict_admissibility`]. sq-ihqbl.
    pub refused: bool,
    /// Human-readable reason a grant/deny was NOT materialized (the ODRL decision's
    /// caveats, an unmapped action, a missing party/target, or a policy-level refusal).
    /// Empty on success.
    pub reasons: Vec<String>,
    /// On a STATEFUL `odrl:count` grant (sq-58mh, via
    /// [`crate::PodStore::materialize_odrl_permission_counted`]): the new consumed count
    /// (`1..=limit`) after this exercise atomically consumed one unit of budget. `None`
    /// for an uncounted permission, any non-counted bridge path, or a deny.
    #[cfg_attr(not(feature = "count-enforcement"), allow(rustdoc::broken_intra_doc_links))]
    pub consumed: Option<u64>,
    /// The exact auth-view triples this call materialized (allow grant, deny, and/or
    /// the conditional-grant head triples), for the bridge ledger to track so a later
    /// refresh can retract precisely these. Empty when nothing was materialized.
    /// sq-dpk4.
    pub(crate) emitted: Vec<[Term; 3]>,
}

impl BridgeOutcome {
    fn denied(reasons: Vec<String>) -> BridgeOutcome {
        BridgeOutcome { reasons, ..BridgeOutcome::default() }
    }

    /// A loud, fail-closed **refusal**: the policy's `odrl:conflict` strategy is one the
    /// bridge cannot faithfully honour, so nothing is materialised. sq-ihqbl.
    fn refused(reason: String) -> BridgeOutcome {
        BridgeOutcome { refused: true, reasons: vec![reason], ..BridgeOutcome::default() }
    }
}

/// Refuse (fail-closed) to materialise `policy` when its declared `odrl:conflict`
/// conflict-resolution strategy is one the bridge cannot faithfully honour — the guard
/// every materialise entry point runs FIRST. Returns `Some(refusal outcome)` to
/// short-circuit (materialising nothing), or `None` when the strategy is admissible
/// (deny-overrides — the one strategy the bridge implements). sq-ihqbl.
///
/// Silently coercing an unimplementable strategy (e.g. `odrl:perm`) into the bridge's
/// deny-overrides would mis-apply the policy author's intent — an authorization-
/// correctness hazard — so the bridge refuses loudly instead. See
/// [`sparq_policy::conflict_admissibility`] for the exact admissibility rules.
fn refuse_unimplementable_conflict(policy: &ValidatedPolicy) -> Option<BridgeOutcome> {
    conflict_admissibility(policy)
        .err()
        .map(|reason| BridgeOutcome::refused(format!("REFUSED (odrl:conflict): {}", reason)))
}

/// Evaluate `policy` against `request` and, **iff** the result is a definite Permit
/// for a mappable action with a concrete party + target, materialize the equivalent
/// `principal auth:<mode> graph` grant into the dataset's `<urn:sparq:auth>` view —
/// the triple the existing WAC/ACP enforcement ([`crate::AuthIndex`],
/// [`crate::PodStore::accessible`]) already honours.
///
/// The grant is **appended** to the current auth view: any WAC/ACP grants already
/// materialized there are preserved (this widens nothing they denied — it only adds
/// an allow triple, which the `∪ allow ∖ ∪ deny` semantics still subtract any
/// matching deny from). If no `<urn:sparq:auth>` graph exists yet, one is created
/// holding just the bridged grant.
///
/// # Fail-closed
///
/// Returns a [`BridgeOutcome`] with `granted == false` and writes **nothing** when:
/// the ODRL [`Decision`](sparq_policy::Decision) is a Deny (or any caveat blocked the
/// permission); the requested action does not [`action_to_mode`]-map; or the request
/// omits the party (assignee/WebID) or the target graph IRI. The grant principal is
/// the request's `party` (a concrete WebID) — an anonymous/partyless request never
/// materializes a grant, since a partyless grant would widen access to everyone.
///
/// # Note (PodStore observation)
///
/// Like [`crate::materialize_wac`], a direct call on a [`crate::PodStore`]'s `graph`
/// field does NOT rebuild its session index/cache. Use
/// [`crate::PodStore::materialize_odrl_permission`], which reindexes afterward.
///
/// # Examples
///
/// ```
/// use oxrdf::Term;
/// use sparq_solid::odrl_bridge::materialize_permission;
/// use sparq_policy::{parse_policy_str, Request};
///
/// // alice MAY read the target graph (a bare matching permission).
/// let pol = parse_policy_str(r#"
/// @prefix odrl: <http://www.w3.org/ns/odrl/2/> .
/// <urn:pol/1> a odrl:Set ; odrl:permission [
///     odrl:action odrl:read ;
///     odrl:target <https://pod.ex/notes/n1> ;
///     odrl:assignee <https://alice.ex/card#me> ] .
/// "#, "turtle")?;
///
/// let mut graph = sparq_core::Graph::load_dataset(
///     "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#t> \"x\" <https://pod.ex/notes/n1> .",
///     "nquads")?;
/// let req = Request::new("http://www.w3.org/ns/odrl/2/read")
///     .on("https://pod.ex/notes/n1")
///     .by("https://alice.ex/card#me");
///
/// let out = materialize_permission(&mut graph, &pol, &req)?;
/// assert!(out.granted);
/// // a concrete WAC/ACP grant now lives in the auth view
/// assert!(graph.named().iter().any(|(name, _)| matches!(
///     name, Term::NamedNode(n) if n.as_str() == sparq_solid::AUTH_GRAPH)));
/// # Ok::<(), String>(())
/// ```
///
/// # Errors
///
/// Returns a storage error if the authorization view cannot be written.
pub fn materialize_permission(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    request: &Request,
) -> Result<BridgeOutcome, String> {
    // 0. Refuse (fail-closed) an unimplementable odrl:conflict strategy BEFORE evaluating —
    //    a policy the bridge cannot faithfully honour materialises nothing. sq-ihqbl.
    if let Some(refusal) = refuse_unimplementable_conflict(policy) {
        return Ok(refusal);
    }
    // 1. ODRL evaluation — the single source of the allow/deny decision. A grant is
    //    emitted only from the decision's Permit.
    let decision = evaluate(policy, request);
    match &decision.permit {
        Some(permit) => emit_allow(graph, policy, permit),
        // Deny / ambiguous → materialize NOTHING (fail-closed).
        None => Ok(BridgeOutcome::denied(decision.unmet_constraints)),
    }
}

/// Materialize the one-shot allow `party auth:<mode> target` a [`Permit`] covers. The
/// triple comes from the permit, so no allow reaches the auth view without a granting
/// [`sparq_policy::decide`]. An unmapped action (incl. the `use` umbrella), or a permit
/// with no concrete party or target, emits nothing: such a grant would widen access.
fn emit_allow(graph: &mut Graph, policy: &ValidatedPolicy, permit: &Permit) -> Result<BridgeOutcome, String> {
    let (mode, party, target) = match allow_binding(permit) {
        Ok(binding) => binding,
        Err(why) => return Ok(BridgeOutcome::denied(why)),
    };
    let pred = format!("{AUTH_NS}{}", mode_predicate(mode));
    let triple = triple_of(party, &pred, target);
    let origin = rule_origin(&triple, policy, &[permit.rule()]);
    append_bridged_triples(graph, std::slice::from_ref(&triple), &origin)?;
    Ok(BridgeOutcome {
        granted: true,
        mode: Some(mode),
        grant_triple: Some((party.to_owned(), pred, target.to_owned())),
        emitted: vec![triple],
        ..BridgeOutcome::default()
    })
}

/// The `(mode, party, target)` a stored allow for `permit` binds, or the reasons
/// `permit` cannot be stored. [`emit_allow`] writes nothing else, and a caller that
/// must spend something before writing (a usage unit) checks this first.
fn allow_binding(permit: &Permit) -> Result<(Mode, &str, &str), Vec<String>> {
    let Some(mode) = action_to_mode(permit.action()) else {
        return Err(vec![format!(
            "ODRL action <{}> has no WAC/ACP mode mapping; no grant materialized",
            permit.action()
        )]);
    };
    let Some(party) = permit.party() else {
        return Err(vec![
            "ODRL Permit has no concrete party (assignee/WebID); no grant materialized".to_owned(),
        ]);
    };
    // The triple binds one party, so the party must be one agent: not a principal the
    // auth view matches for many sessions (auth:Public, auth:Authenticated) and not a
    // reserved session encoding.
    if party.starts_with(crate::AUTH_NS) || !recipient_principal_allowed(party) {
        return Err(vec![format!(
            "ODRL Permit party <{party}> is not a single agent; no grant materialized"
        )]);
    }
    // The triple grants the party, so the decision must have been about the party
    // receiving the data.
    if permit.recipient().is_some_and(|r| r != party) {
        return Err(vec![format!(
            "ODRL Permit was decided for recipient <{}>, not the party <{party}>; no grant \
             materialized",
            permit.recipient().unwrap_or_default()
        )]);
    }
    // The triple is never re-checked against the clock.
    if !permit.lasting() {
        return Err(vec![format!(
            "permission {} holds now but may not later (a constraint that can change while \
             the grant stands, or a prohibition that can still start applying); a stored \
             grant would outlive it",
            permit.rule()
        )]);
    }
    let Some(target) = permit.target() else {
        return Err(vec![
            "ODRL Permit has no concrete target graph IRI; no grant materialized".to_owned(),
        ]);
    };
    Ok((mode, party, target))
}

/// Evaluate `policy`'s **prohibitions** against `request` and, **iff** a prohibition
/// matches (carves the request out — action permits + target/assignee agree +
/// constraints satisfied) for a mappable action with a concrete party + target,
/// materialize the equivalent `principal auth:deny<Mode> graph` DENY triple into the
/// dataset's `<urn:sparq:auth>` view. sq-w693.
///
/// The deny is **appended** to the current auth view (any grants/denies already there
/// are preserved). Because the session layer computes `∪ allow ∖ ∪ deny`
/// ([`crate::AuthIndex::accessible`]), this materialized deny **takes precedence over
/// any allow grant** for the same principal+target+mode — *deny-overrides*. The deny
/// path is honoured by the EXISTING enforcement unchanged ([`crate::Mode`]'s
/// `from_pred` already parses `auth:deny*`); this function only emits the triple.
///
/// Whether a prohibition carves THIS request out is decided by
/// [`sparq_policy::matched_prohibition`] — the same match test the ODRL evaluator
/// applies in its conflict step — NOT by `evaluate(...).allow == false`, which would
/// conflate a carve-out with a plain no-matching-permission deny.
///
/// # Fail-closed
///
/// Returns a [`BridgeOutcome`] with `prohibited == false` and writes **nothing** when:
/// no prohibition matches the request; the requested action does not [`action_to_mode`]
/// -map; or the request omits the party (assignee/WebID) or the target graph IRI.
/// A deny is never widened on ambiguity, and an unmappable carve-out is reported (not
/// silently dropped — dropping a deny would widen access).
///
/// # Examples
///
/// ```
/// use oxrdf::Term;
/// use sparq_solid::odrl_bridge::materialize_prohibition;
/// use sparq_solid::Mode;
/// use sparq_policy::{parse_policy_str, Request};
///
/// // alice is PROHIBITED from writing the target graph.
/// let pol = parse_policy_str(r#"
/// @prefix odrl: <http://www.w3.org/ns/odrl/2/> .
/// <urn:pol/1> a odrl:Set ; odrl:prohibition [
///     odrl:action odrl:modify ;
///     odrl:target <https://pod.ex/notes/n1> ;
///     odrl:assignee <https://alice.ex/card#me> ] .
/// "#, "turtle")?;
///
/// let mut graph = sparq_core::Graph::load_dataset(
///     "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#t> \"x\" <https://pod.ex/notes/n1> .",
///     "nquads")?;
/// let req = Request::new("http://www.w3.org/ns/odrl/2/modify")
///     .on("https://pod.ex/notes/n1")
///     .by("https://alice.ex/card#me");
///
/// let out = materialize_prohibition(&mut graph, &pol, &req)?;
/// assert!(out.prohibited);
/// assert_eq!(out.mode, Some(Mode::Write));
/// // an explicit auth:denyWrite triple now lives in the auth view
/// assert!(graph.named().iter().any(|(name, _)| matches!(
///     name, Term::NamedNode(n) if n.as_str() == sparq_solid::AUTH_GRAPH)));
/// # Ok::<(), String>(())
/// ```
///
/// # Errors
///
/// Returns a storage error if the authorization view cannot be written.
pub fn materialize_prohibition(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    request: &Request,
) -> Result<BridgeOutcome, String> {
    // 0. Refuse (fail-closed) an unimplementable odrl:conflict strategy first — under an
    //    unimplementable strategy we trust NONE of the policy's rules, not even a deny
    //    (e.g. `odrl:perm` means the PERMISSION should win). sq-ihqbl.
    if let Some(refusal) = refuse_unimplementable_conflict(policy) {
        return Ok(refusal);
    }
    // 1. Does a prohibition CARVE THIS REQUEST OUT? (Same match test the evaluator's
    //    conflict step uses — not `!decision.allow`, which over-fires on a plain
    //    no-permission deny.)
    let Some(rule) = matched_prohibition(policy, request) else {
        return Ok(BridgeOutcome::denied(vec![
            "no ODRL prohibition matches the request; no deny materialized".to_owned(),
        ]));
    };

    // 2. Action → Mode. An unmapped action (incl. the `use` umbrella) → no deny.
    //    Fail-closed: we do NOT widen the deny to a default mode, but we also must
    //    not silently drop it — the carve-out is reported in `reasons`.
    let Some(mode) = action_to_mode(&request.action) else {
        return Ok(BridgeOutcome::denied(vec![format!(
            "ODRL prohibition matched but action <{}> has no WAC/ACP mode mapping; \
             no deny materialized",
            request.action
        )]));
    };

    // 3. A target graph is required: a targetless deny would be ambiguous.
    let Some(target) = request.target.as_deref() else {
        return Ok(BridgeOutcome::denied(vec![
            "ODRL prohibition has no concrete target graph IRI; no deny materialized".to_owned(),
        ]));
    };
    freeze_deny(graph, policy, &[&rule.id], request.party.as_deref(), mode, target)
}

/// Store the one-shot deny for `party` on `target` in `mode`: `party auth:deny<Mode>
/// target`. An anonymous request (`None`) has no party to freeze the deny to, and a
/// session carries nothing else that tells anonymous callers apart, so its deny is an
/// unconditional deny for every session.
fn freeze_deny(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    rules: &[&str],
    party: Option<&str>,
    mode: Mode,
    target: &str,
) -> Result<BridgeOutcome, String> {
    let Some(party) = party else {
        let (head, emitted) = append_public_deny(graph, policy, rules, mode, target)?;
        return Ok(BridgeOutcome {
            prohibited: true,
            mode: Some(mode),
            deny_triple: Some(head),
            emitted,
            ..BridgeOutcome::default()
        });
    };
    let (pred, triple) = append_deny(graph, policy, rules, party, mode, target)?;
    Ok(BridgeOutcome {
        prohibited: true,
        mode: Some(mode),
        deny_triple: Some((party.to_owned(), pred, target.to_owned())),
        emitted: vec![triple],
        ..BridgeOutcome::default()
    })
}

/// [`materialize_policy`] for every request in `requests`, appending everything they
/// emit to `graph` in one rebuild of each auth graph instead of one per request. Each
/// request is evaluated against a scratch graph: the bridge only appends, so the triples
/// and outcomes are the ones the per-request calls would produce. Outcomes are parallel
/// to `requests`.
pub(crate) fn materialize_policy_for_each(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    requests: &[Request],
) -> Result<Vec<BridgeOutcome>, String> {
    let mut emitted: Vec<[Term; 3]> = Vec::new();
    let mut origins: Vec<[Term; 3]> = Vec::new();
    let outcomes = requests
        .iter()
        .map(|request| {
            let mut scratch = Graph::default();
            let outcome = materialize_policy(&mut scratch, policy, request)?;
            emitted.extend(outcome.emitted.iter().cloned());
            origins.extend(
                named_graph_triples(&scratch, AUTH_BRIDGED_GRAPH).into_iter().filter(is_rule_origin),
            );
            Ok(outcome)
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !emitted.is_empty() {
        append_bridged_triples(graph, &emitted, &origins)?;
    }
    Ok(outcomes)
}

/// Materialize **both** sides of `policy` for `request`: the Permit allow grant (via
/// [`materialize_permission`]) AND the matched-Prohibition deny (via
/// [`materialize_prohibition`]), composing them into one [`BridgeOutcome`].
/// sq-w693.
///
/// A policy carrying both a permission and a prohibition for the same
/// principal+target+mode materializes **both** triples. The deny **wins** at
/// enforcement time — the session layer subtracts `∪ deny` from `∪ allow`
/// ([`crate::AuthIndex::accessible`]), so *deny-overrides* falls out of the existing
/// enforcement without any conflict logic here. Each side is independently
/// fail-closed: a side that does not produce a definite, mappable, concrete result
/// materializes nothing for that side.
///
/// The returned outcome carries `granted`/`grant_triple` from the Permit side and
/// `prohibited`/`deny_triple` from the Prohibition side; `mode` reflects the deny
/// mode when a deny was materialized (the operative decision under deny-overrides),
/// else the grant mode; `reasons` aggregates the caveats of whichever side(s) did not
/// materialize.
///
/// # Errors
///
/// Returns a storage error if the authorization view cannot be written.
pub fn materialize_policy(graph: &mut Graph, policy: &ValidatedPolicy, request: &Request) -> Result<BridgeOutcome, String> {
    // Fail-closed FIRST on an unimplementable odrl:conflict strategy — materialise
    // nothing (neither side), rather than silently apply deny-overrides. sq-ihqbl.
    if let Some(refusal) = refuse_unimplementable_conflict(policy) {
        return Ok(refusal);
    }
    let allow = materialize_permission(graph, policy, request)?;
    let deny = materialize_prohibition(graph, policy, request)?;

    let mut reasons = allow.reasons;
    reasons.extend(deny.reasons);
    let mut emitted = allow.emitted;
    emitted.extend(deny.emitted);
    Ok(BridgeOutcome {
        granted: allow.granted,
        prohibited: deny.prohibited,
        // A refusal on either side (defence-in-depth; the top gate already short-circuits).
        refused: allow.refused || deny.refused,
        // Under deny-overrides the deny is the operative decision when present.
        mode: deny.mode.or(allow.mode),
        grant_triple: allow.grant_triple,
        deny_triple: deny.deny_triple,
        reasons,
        // The policy path is not the stateful-count path; no unit is consumed here.
        consumed: None,
        emitted,
    })
}

/// Append a single `subject predicate object` triple to the `<urn:sparq:auth>`
/// named graph, preserving the triples already there (the WAC/ACP grants), and
/// **mirror it into the bridged-provenance graph** ([`AUTH_BRIDGED_GRAPH`]) so the
/// triple is structurally marked as bridged (vs static) — see [`mirror_bridged`].
/// Returns the emitted triple so the caller can record it in its bridge ledger
/// (sq-dpk4). Idempotent: an identical grant is not duplicated.
fn append_deny(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    rules: &[&str],
    party: &str,
    mode: Mode,
    target: &str,
) -> Result<(String, [Term; 3]), String> {
    let pred = format!("{AUTH_NS}{}", deny_predicate(mode));
    let triple = triple_of(party, &pred, target);
    let origin = rule_origin(&triple, policy, rules);
    append_bridged_triples(graph, std::slice::from_ref(&triple), &origin)?;
    Ok((pred, triple))
}

fn triple_of(subject: &str, predicate: &str, object: &str) -> [Term; 3] {
    [
        Term::NamedNode(NamedNode::new_unchecked(subject)),
        Term::NamedNode(NamedNode::new_unchecked(predicate)),
        Term::NamedNode(NamedNode::new_unchecked(object)),
    ]
}

/// Append `new_triples` to BOTH the `<urn:sparq:auth>` enforcement view and the
/// `<urn:sparq:auth-bridged>` provenance graph, preserving existing triples in each
/// and skipping duplicates (idempotent). Mirroring into the provenance graph is what
/// lets a later refresh/static-re-materialization tell bridged triples apart from
/// static WAC/ACP grants without ever inspecting predicate shape. sq-dpk4.
///
/// `origins` ([`rule_origin`]) go to the provenance graph only, so enforcement never
/// reads them. Each replaces the record its subject held before.
fn append_bridged_triples(
    graph: &mut Graph,
    new_triples: &[[Term; 3]],
    origins: &[[Term; 3]],
) -> Result<(), String> {
    extend_named_graph(graph, AUTH_GRAPH, new_triples, &[])?;
    extend_named_graph(graph, AUTH_BRIDGED_GRAPH, new_triples, origins)
}

/// Prefix of the reserved IRIs that name a [`rule_origin`] record.
const ORIGIN_PREFIX: &str = "urn:sparq:odrl-origin?";

fn is_rule_origin(triple: &[Term; 3]) -> bool {
    matches!(&triple[0], Term::NamedNode(n) if n.as_str().starts_with(ORIGIN_PREFIX))
}

/// The record of which `rules` of `policy` produced the bridged `statement`:
///
/// ```text
/// <urn:sparq:odrl-origin?…> rdf:subject S ; rdf:predicate P ; rdf:object O ;
///     auth:odrlRule RULE ; auth:odrlPolicy POLICY .
/// ```
///
/// There is one record per statement and policy, so storing the same decision again
/// replaces its record rather than adding to it, even when the policy was parsed afresh
/// and its blank nodes were renamed. The subject is in the reserved `urn:sparq:` space.
/// The policy author chooses only the objects.
///
/// A rule or policy with no IRI is a blank node, whose label means nothing outside the
/// parse it came from. Its id is written as a string (what [`Permit::rule`] returns), so
/// it can still be matched in process. Policies with no IRI share one record.
fn rule_origin(statement: &[Term; 3], policy: &ValidatedPolicy, rules: &[&str]) -> Vec<[Term; 3]> {
    let reference = |id: &str| match NamedNode::new(id) {
        Ok(iri) => Term::NamedNode(iri),
        Err(_) => Term::Literal(Literal::new_simple_literal(id)),
    };
    let policy_ref = policy.iri.as_deref().map(reference);
    let key = |term: &Term| match term {
        Term::NamedNode(n) => sparq_reason::n3::encode_for_uri(n.as_str()),
        _ => String::new(),
    };
    let [s, p, o] = statement;
    let node = Term::NamedNode(NamedNode::new_unchecked(format!(
        "{ORIGIN_PREFIX}policy={}&subject={}&predicate={}&object={}",
        policy_ref.as_ref().map(key).unwrap_or_default(),
        key(s),
        key(p),
        key(o),
    )));
    let fact = |predicate: String, object: Term| {
        [node.clone(), Term::NamedNode(NamedNode::new_unchecked(predicate)), object]
    };
    let mut out = vec![
        fact(format!("{RDF_NS}subject"), s.clone()),
        fact(format!("{RDF_NS}predicate"), p.clone()),
        fact(format!("{RDF_NS}object"), o.clone()),
    ];
    out.extend(policy_ref.map(|iri| fact(format!("{AUTH_NS}odrlPolicy"), iri)));
    out.extend(rules.iter().map(|rule| fact(format!("{AUTH_NS}odrlRule"), reference(rule))));
    out
}

/// Re-intern `name`'s existing triples plus `additions` (deduplicated) into a fresh
/// sub-graph dictionary and swap it in (matches `install_auth_view`'s rebuild shape).
/// Every triple about a subject of `records` is replaced by `records` itself.
fn extend_named_graph(
    graph: &mut Graph,
    name: &str,
    additions: &[[Term; 3]],
    records: &[[Term; 3]],
) -> Result<(), String> {
    let g_name = Term::NamedNode(NamedNode::new_unchecked(name));
    let mut terms: Vec<[Term; 3]> = match graph.named_graph(&g_name) {
        Some(sub) => crate::loader::graph_triples(sub),
        None => Vec::new(),
    };
    if !records.is_empty() {
        let replaced: rustc_hash::FxHashSet<&Term> = records.iter().map(|t| &t[0]).collect();
        terms.retain(|t| !replaced.contains(&t[0]));
        let mut seen: rustc_hash::FxHashSet<&[Term; 3]> = rustc_hash::FxHashSet::default();
        terms.extend(records.iter().filter(|t| seen.insert(t)).cloned());
    }
    // A one-shot materialization adds a triple or two: a linear scan beats hashing the
    // whole view. A batch hashes it once instead of scanning it per addition.
    if additions.len() <= 8 {
        for t in additions {
            if !terms.contains(t) {
                terms.push(t.clone());
            }
        }
    } else {
        let mut seen: rustc_hash::FxHashSet<[Term; 3]> = terms.iter().cloned().collect();
        for t in additions {
            if seen.insert(t.clone()) {
                terms.push(t.clone());
            }
        }
    }
    install_triples(graph, name, terms)
}

/// Reset the `<urn:sparq:auth>` enforcement view to exactly `terms`, PRESERVING the
/// named graph's presence when `terms` is empty, the view already exists, AND
/// `preserve_empty_marker` says a static materialization actually produced it. The
/// view's PRESENCE is the "materialized" marker: `AclIndex::build` reports a retryable
/// [`crate::AclStatus::Unloaded`] (a 503 at the server) when it is absent, and the
/// static materializer deliberately installs an EMPTY view for a closure that grants
/// nothing — a definitive "materialized, no grants" deny (403). Routing this reset
/// through the plain [`install_triples`] (which drops an empty graph) silently turned
/// that definitive deny into a retryable `Unloaded` on every post-materialize ledger
/// reconcile (sq-37f1a). The converse must not happen either — the reset must not
/// INVENT the marker: a bridged grant creates the view without any static
/// materialization, so the graph's current presence alone cannot distinguish
/// "statically materialized, no grants" from "bridged-only, all grants retracted".
/// `preserve_empty_marker` (whether a static baseline was ever captured —
/// `BridgeLedger::static_baseline.is_some()`) carries that distinction: when `false`,
/// an empty reset REMOVES the view and the store returns to `Unloaded`.
fn reset_auth_view(graph: &mut Graph, terms: Vec<[Term; 3]>, preserve_empty_marker: bool) -> Result<(), String> {
    if terms.is_empty() && preserve_empty_marker {
        let g_name = Term::NamedNode(NamedNode::new_unchecked(AUTH_GRAPH));
        if graph.named_graph_index(&g_name).is_some() {
            crate::loader::install_named_view(graph, g_name, Graph::new())?;
        }
        return Ok(());
    }
    install_triples(graph, AUTH_GRAPH, terms)
}

/// Replace `name`'s sub-graph with exactly `terms` (re-interned into a fresh dict).
/// When `terms` is empty the named graph is removed entirely (fail-closed: no empty
/// shell left behind that a reader could otherwise treat as an existing-but-empty view).
/// NOT for the `<urn:sparq:auth>` view's baseline reset — that must keep an existing
/// empty view present (see [`reset_auth_view`]).
fn install_triples(graph: &mut Graph, name: &str, terms: Vec<[Term; 3]>) -> Result<(), String> {
    let g_name = Term::NamedNode(NamedNode::new_unchecked(name));
    if terms.is_empty() {
        return crate::loader::drop_named_view(graph, &g_name);
    }
    let mut dict = Dict::new();
    let ids: Vec<[sparq_core::dict::Id; 3]> = terms
        .iter()
        .map(|t| [dict.intern(&t[0]), dict.intern(&t[1]), dict.intern(&t[2])])
        .collect();
    let sub = Graph::from_parts(dict, ids);
    crate::loader::install_named_view(graph, g_name, sub)
}

/// The triples currently in a named graph (empty if absent).
fn named_graph_triples(graph: &Graph, name: &str) -> Vec<[Term; 3]> {
    let g_name = Term::NamedNode(NamedNode::new_unchecked(name));
    match graph.named_graph(&g_name) {
        Some(sub) => crate::loader::graph_triples(sub),
        None => Vec::new(),
    }
}

// ============================================================================
// sq-hiz4 — persist a FAITHFULLY-mappable ODRL constraint as an ACP
// re-checked condition (`auth:ConditionalGrant`) instead of freezing it into a
// one-shot materialization-time allow.
// ============================================================================

/// The `acl:` mode IRI a [`Mode`] is written as on a conditional grant's
/// `auth:mode` (the form [`crate::AuthIndex`] reads via `from_mode_iri`).
fn mode_iri(mode: Mode) -> &'static str {
    match mode {
        Mode::Read => "http://www.w3.org/ns/auth/acl#Read",
        Mode::Write => "http://www.w3.org/ns/auth/acl#Write",
        Mode::Append => "http://www.w3.org/ns/auth/acl#Append",
        Mode::Control => "http://www.w3.org/ns/auth/acl#Control",
    }
}


/// A faithfully-mappable `odrl:dateTime` validity window persisted onto an
/// `auth:ConditionalGrant` as live-clock bounds. sq-0q7n.
///
/// Both bounds are `xsd:dateTime` lexical strings (the constraint's right-operand,
/// verbatim) and **inclusive**, matching [`crate::AuthIndex`]'s `window_admits`:
/// `not_before` = the grant is inactive until this instant; `not_after` = inactive
/// after it. The session layer re-checks `Session::now` against the window per request,
/// so a lapsed window denies *this request* without waiting for a ledger refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TimeWindow {
    /// Lower bound (`odrl:dateTime gteq T` → "from T", inclusive). `None` = unbounded.
    not_before: Option<String>,
    /// Upper bound (`odrl:dateTime lteq T` → "until T", inclusive). `None` = unbounded.
    not_after: Option<String>,
}

/// Whether a recipient principal IRI is safe to write as an `auth:agent` head: it
/// must NOT smuggle the reserved pair encoding (`urn:sparq:` / `&client=`), or a
/// crafted recipient could impersonate a minted pair principal (defense in depth,
/// mirrors [`crate::loader::session_value_allowed`]). The session-layer check
/// already rejects such SESSIONS; this also keeps them out of the GRANT head.
fn recipient_principal_allowed(p: &str) -> bool {
    crate::loader::session_value_allowed(p)
}

/// Materialize `policy`'s decision for `request` as a stored allow. This is the same
/// one-shot grant as [`materialize_permission`]: one `party auth:<mode> target` triple
/// from the [`Permit`] that [`sparq_policy::decide`] issued for this exact request.
///
/// Only a [lasting permit](Permit::lasting) produces a stored grant. Use
/// [`crate::PodStore::attach_odrl_policy`] for recipient sets, time windows and
/// policies with prohibitions that need evaluation on each request.
///
/// The free-function form does not reindex a [`crate::PodStore`]; use
/// [`crate::PodStore::materialize_odrl_permission_conditional`].
///
/// # Errors
///
/// Returns a storage error if the authorization view cannot be written.
pub fn materialize_permission_conditional(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    request: &Request,
) -> Result<BridgeOutcome, String> {
    materialize_permission(graph, policy, request)
}

/// Materialize `policy`'s **prohibitions** on `request`'s action and target as stored
/// **unconditional denies** (`auth:ConditionalGrant` with `auth:effect auth:Deny` on
/// `auth:Public`), the dual of [`materialize_permission_conditional`].
///
/// Every prohibition whose action covers the request's action and whose target covers
/// the request's target (the asset itself, an asset collection the request's
/// `odrl:partOf` evidence puts it in, or no target) denies that target and mode for every
/// agent and for anonymous sessions. Its assignee and constraints are not re-checked per
/// session, so the stored deny does not depend on who triggered materialization and
/// covers every session `decide` would deny. The cost is an over-deny: a prohibition
/// scoped to one party also denies every other party on that asset. Use
/// [`crate::PodStore::attach_odrl_policy`] to check the party on each request.
///
/// The one-shot [`materialize_prohibition`] deny for this request is stored as well. A
/// deny composes through the same `∪ allow ∖ ∪ deny` enforcement
/// ([`crate::AuthIndex::accessible`]), so it beats any allow. An unmapped action or a
/// missing target materializes nothing.
///
/// Returns a [`BridgeOutcome`]; on a deny `prohibited == true`, `deny_triple` reports
/// the `(agent, auth:effect, graph)` anchor of the first emitted deny head and `mode`
/// the mapped mode. The free-function form does not reindex a [`crate::PodStore`]; go
/// through a `materialize_*` method for that.
///
/// # Errors
///
/// Returns a storage error if the authorization view cannot be written.
pub fn materialize_prohibition_conditional(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    request: &Request,
) -> Result<BridgeOutcome, String> {
    // 0. Refuse (fail-closed) an unimplementable odrl:conflict strategy first. sq-ihqbl.
    if let Some(refusal) = refuse_unimplementable_conflict(policy) {
        return Ok(refusal);
    }
    // 1. Action → Mode (shared with the one-shot path). Unmapped → no deny.
    let Some(mode) = action_to_mode(&request.action) else {
        return Ok(BridgeOutcome::denied(vec![format!(
            "ODRL action <{}> has no WAC/ACP mode mapping; no deny materialized",
            request.action
        )]));
    };
    let Some(target) = request.target.as_deref() else {
        return Ok(BridgeOutcome::denied(vec![
            "ODRL prohibition has no concrete target graph IRI; no deny materialized".to_owned(),
        ]));
    };

    // 2. The reference deny for THIS request (True or Unknown), kept alongside the heads
    //    below. The heads already cover every session; this adds the requester's own
    //    frozen deny, which also honours request context a session cannot carry.
    let reference = materialize_prohibition(graph, policy, request)?;

    // 3. One unconditional deny if any prohibition covers this action and target, for
    //    every agent and anonymous, whoever asked and whatever its conditions. Its origin
    //    names every such prohibition: the deny stands until all of them are withdrawn.
    let covering: Vec<&str> = policy
        .prohibitions
        .iter()
        .filter(|rule| rule_action_target_match(rule, request, mode, target))
        .map(|rule| rule.id.as_str())
        .collect();
    if !covering.is_empty() {
        let (first, mut emitted) = append_public_deny(graph, policy, &covering, mode, target)?;
        emitted.extend(reference.emitted);
        return Ok(BridgeOutcome {
            prohibited: true,
            mode: Some(mode),
            deny_triple: Some(first),
            emitted,
            ..BridgeOutcome::default()
        });
    }

    // 4. No prohibition names this action and target: the reference outcome stands.
    Ok(reference)
}

/// Does the rule's action permit the request's action, and does its target cover the
/// request's target the way `decide` reads it (the asset itself, or a collection the
/// request's evidence puts it in)?
fn rule_action_target_match(rule: &Rule, request: &Request, _mode: Mode, target: &str) -> bool {
    let req_action = sparq_policy::Action(request.action.clone());
    if !rule.action.permits(&req_action) {
        return false;
    }
    match &rule.target {
        Some(t) => t == target || request.asset_matches(t),
        None => true,
    }
}

/// The deontic force of a materialized `auth:ConditionalGrant` — selects the
/// `auth:effect` object emitted by [`conditional_grants`]. sq-4r70.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrantEffect {
    /// A conditional **deny** (`auth:effect auth:Deny`) — the dual: the matched
    /// session is denied, and the deny overrides any allow for the same
    /// principal+target+mode (the session layer subtracts `∪ deny` from `∪ allow`).
    Deny,
}

impl GrantEffect {
    /// The `auth:`-local effect object (`Allow` / `Deny`) and the grant-IRI key.
    fn iri_local(self) -> &'static str {
        match self {
            GrantEffect::Deny => "Deny",
        }
    }
}

type GrantEmission = ((String, String, String), Vec<[Term; 3]>);

/// Append an unconditional deny of `mode` on `target` for every session, anonymous
/// included, on behalf of `policy`'s `rules`.
fn append_public_deny(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    rules: &[&str],
    mode: Mode,
    target: &str,
) -> Result<GrantEmission, String> {
    let (first, emitted) = conditional_grants(
        &[PUBLIC.to_owned()],
        &[],
        &TimeWindow::default(),
        mode,
        target,
        GrantEffect::Deny,
    );
    // The origin of a conditional head is stated of its effect triple.
    let effect = format!("{AUTH_NS}effect");
    let origins: Vec<[Term; 3]> = emitted
        .iter()
        .filter(|t| matches!(&t[1], Term::NamedNode(p) if p.as_str() == effect))
        .flat_map(|t| rule_origin(t, policy, rules))
        .collect();
    append_bridged_triples(graph, &emitted, &origins)?;
    Ok((first, emitted))
}

/// The `auth:ConditionalGrant` triples (allow OR deny — see `effect`) for each agent
/// head. Returns the `(agent, auth:effect, graph)` audit anchor
/// of the first grant AND the full set of emitted head triples (for the bridge ledger).
/// sq-dpk4 / sq-4r70.
///
/// `excepts` are the principals carved OUT (the `recipient neq X` / "everyone-except"
/// shape — sq-5037). Each becomes an ACP `noneOf` exception: the grant gets
/// an `auth:exceptMatcher <m>` and the matcher `<m>` is materialized with the accept-set
/// facts the session layer reads (`solidx:acceptsAgentP <X>` + `solidx:acceptsClientP
/// auth:AnyClient`). [`crate::AuthIndex::cond_applies`] then suppresses the grant for any
/// session the matcher accepts — i.e. for `X` under any client — so `X` is denied while
/// every other session keeps the grant. This is EXACTLY the shape the WAC/ACP `noneOf`
/// rules (`rules/acp-c.n3`) emit, re-checked by the same code path.
///
/// `effect` selects the deontic force (sq-4r70): [`GrantEffect::Allow`]
/// emits `auth:effect auth:Allow` (the conditional grant); [`GrantEffect::Deny`] emits
/// `auth:effect auth:Deny` (the conditional deny — the dual). A conditional deny is
/// honoured by the SAME [`crate::AuthIndex::accessible`] path: a matching deny condition
/// adds the graph to the `denied` set, which is subtracted from `allowed`
/// (deny-overrides). The deny's grant IRI carries an `&effect=deny` key so it never
/// collides with an allow grant for the same `(agent, mode, graph, excepts)`.
fn conditional_grants(
    agents: &[String],
    excepts: &[String],
    window: &TimeWindow,
    mode: Mode,
    target: &str,
    effect: GrantEffect,
) -> GrantEmission {
    let mut emitted: Vec<[Term; 3]> = Vec::new();

    let type_p = NamedNode::new_unchecked(RDF_TYPE);
    let cond_class = NamedNode::new_unchecked(format!("{AUTH_NS}ConditionalGrant"));
    let effect_p = NamedNode::new_unchecked(format!("{AUTH_NS}effect"));
    let effect_o = NamedNode::new_unchecked(format!("{AUTH_NS}{}", effect.iri_local()));
    let agent_p = NamedNode::new_unchecked(format!("{AUTH_NS}agent"));
    let client_p = NamedNode::new_unchecked(format!("{AUTH_NS}client"));
    let any_client = NamedNode::new_unchecked(crate::authindex::ANY_CLIENT);
    // sq-3jtd.6: a bridged grant carries no issuer constraint, so it spans the
    // issuer-dimension top — exactly as it spans the client top. The head MUST state this
    // explicitly: the session layer treats a conditional grant whose `auth:issuer` head is
    // absent as fail-closed (it never applies), matching the `auth:client` convention.
    let issuer_p = NamedNode::new_unchecked(format!("{AUTH_NS}issuer"));
    let any_issuer = NamedNode::new_unchecked(crate::authindex::ANY_ISSUER);
    let mode_p = NamedNode::new_unchecked(format!("{AUTH_NS}mode"));
    let mode_o = NamedNode::new_unchecked(mode_iri(mode));
    let graph_p = NamedNode::new_unchecked(format!("{AUTH_NS}graph"));
    let graph_o = NamedNode::new_unchecked(target);
    let except_p = NamedNode::new_unchecked(format!("{AUTH_NS}exceptMatcher"));
    let accepts_agent_p = NamedNode::new_unchecked(format!("{SOLIDX_NS}acceptsAgentP"));
    let accepts_client_p = NamedNode::new_unchecked(format!("{SOLIDX_NS}acceptsClientP"));
    let accepts_issuer_p = NamedNode::new_unchecked(format!("{SOLIDX_NS}acceptsIssuerP"));
    // sq-0q7n: the live-clock window predicates + the xsd:dateTime datatype the
    // bounds are typed with (so they round-trip as the same literal the evaluator parses).
    let not_before_p = NamedNode::new_unchecked(format!("{AUTH_NS}notBefore"));
    let not_after_p = NamedNode::new_unchecked(format!("{AUTH_NS}notAfter"));
    let xsd_datetime = NamedNode::new_unchecked(XSD_DATETIME);

    // One deterministic exception matcher per carved-out principal, shared across the
    // grant heads (its accept-set is the same regardless of which positive head it
    // attaches to). Each accepts (agent = X, client = any, issuer = any) → suppresses the
    // grant for X. sq-3jtd.6: the issuer accept (auth:AnyIssuer) makes the
    // carve-out span the issuer dimension too — without it the three-dimensional
    // matcher_accepts would never fire (it requires all three dimensions to accept).
    let except_matchers: Vec<(String, [Term; 3])> = excepts
        .iter()
        .map(|x| {
            let m = format!("urn:sparq:odrl-except?agent={}", sparq_reason::n3::encode_for_uri(x));
            (
                m,
                [
                    Term::NamedNode(NamedNode::new_unchecked(x)),
                    Term::NamedNode(any_client.clone()),
                    Term::NamedNode(any_issuer.clone()),
                ],
            )
        })
        .collect();

    let mut first: Option<(String, String, String)> = None;
    for agent in agents {
        // A deterministic grant IRI keyed on (agent, mode, graph, excepts) so re-
        // materializing the same condition is idempotent (no duplicate heads) and an
        // exception-bearing grant never collides with an unconditional one.
        let except_key = except_matchers
            .iter()
            .map(|(m, _)| sparq_reason::n3::encode_for_uri(m))
            .collect::<Vec<_>>()
            .join(",");
        // sq-0q7n: the window is part of the grant identity — two grants for
        // the same (agent, mode, graph, excepts, effect) but DIFFERENT windows must not
        // collide on the same IRI (one would silently overwrite the other's bounds).
        let grant_iri = format!(
            "urn:sparq:odrl-cond?agent={}&mode={}&graph={}&except={}&effect={}&notBefore={}&notAfter={}",
            sparq_reason::n3::encode_for_uri(agent),
            sparq_reason::n3::encode_for_uri(mode_iri(mode)),
            sparq_reason::n3::encode_for_uri(target),
            except_key,
            effect.iri_local(),
            sparq_reason::n3::encode_for_uri(window.not_before.as_deref().unwrap_or("")),
            sparq_reason::n3::encode_for_uri(window.not_after.as_deref().unwrap_or("")),
        );
        let g = Term::NamedNode(NamedNode::new_unchecked(&grant_iri));
        let agent_o = Term::NamedNode(NamedNode::new_unchecked(agent));
        let mut head = vec![
            [g.clone(), Term::NamedNode(type_p.clone()), Term::NamedNode(cond_class.clone())],
            [g.clone(), Term::NamedNode(effect_p.clone()), Term::NamedNode(effect_o.clone())],
            [g.clone(), Term::NamedNode(agent_p.clone()), agent_o],
            [g.clone(), Term::NamedNode(client_p.clone()), Term::NamedNode(any_client.clone())],
            [g.clone(), Term::NamedNode(issuer_p.clone()), Term::NamedNode(any_issuer.clone())],
            [g.clone(), Term::NamedNode(mode_p.clone()), Term::NamedNode(mode_o.clone())],
            [g.clone(), Term::NamedNode(graph_p.clone()), Term::NamedNode(graph_o.clone())],
        ];
        // sq-0q7n: the live-clock window bounds (xsd:dateTime literals),
        // re-checked against `Session::now` by `crate::AuthIndex::cond_applies`.
        if let Some(nb) = &window.not_before {
            head.push([
                g.clone(),
                Term::NamedNode(not_before_p.clone()),
                Term::Literal(Literal::new_typed_literal(nb.as_str(), xsd_datetime.clone())),
            ]);
        }
        if let Some(na) = &window.not_after {
            head.push([
                g.clone(),
                Term::NamedNode(not_after_p.clone()),
                Term::Literal(Literal::new_typed_literal(na.as_str(), xsd_datetime.clone())),
            ]);
        }
        // Wire each exception matcher onto the grant + materialize its accept-set facts.
        for (m, [agent_accept, client_accept, issuer_accept]) in &except_matchers {
            let m_node = Term::NamedNode(NamedNode::new_unchecked(m));
            head.push([g.clone(), Term::NamedNode(except_p.clone()), m_node.clone()]);
            head.push([m_node.clone(), Term::NamedNode(accepts_agent_p.clone()), agent_accept.clone()]);
            head.push([m_node.clone(), Term::NamedNode(accepts_client_p.clone()), client_accept.clone()]);
            head.push([m_node, Term::NamedNode(accepts_issuer_p.clone()), issuer_accept.clone()]);
        }
        for t in head {
            if !emitted.contains(&t) {
                emitted.push(t);
            }
        }
        if first.is_none() {
            first = Some((
                agent.clone(),
                format!("{AUTH_NS}effect"),
                target.to_owned(),
            ));
        }
    }

    (first.expect("at least one agent head emitted"), emitted)
}

/// `rdf:type` IRI, for the conditional-grant class triple.
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// The RDF namespace, for the reification terms of a [`rule_origin`].
const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// `xsd:dateTime` datatype IRI, for the live-clock window bound literals.
/// sq-0q7n.
const XSD_DATETIME: &str = "http://www.w3.org/2001/XMLSchema#dateTime";

// ============================================================================
// sq-dpk4 — refresh / revocation of bridged ODRL grants.
//
// THE GAP this closes: the materialize_* functions above only ever APPEND. When the
// underlying ODRL policy changes — a permission withdrawn, a time window lapsed, a
// re-evaluation that now Denies — the previously-materialized grant stays in the auth
// view, so access that should be GONE persists. And a wholesale static WAC/ACP
// re-materialization (`install_auth_view`) rebuilds `<urn:sparq:auth>` and would drop
// every bridged grant. Both are reconciled by tracking each bridged materialization in
// a ledger and REPLAYING the ledger over a captured static baseline on demand.
//
// FAIL-CLOSED: refresh rebuilds the auth view as `static_baseline ∪ replay(ledger)`.
// An entry whose ODRL re-evaluation no longer yields a grant emits NOTHING on replay,
// so it is dropped — a withdrawn / lapsed / now-Denied grant LOSES access. The static
// baseline is captured independently (the exact `install_auth_view` output), so a
// static grant is never inspected, re-evaluated, or dropped by this path.
// ============================================================================

/// Which bridge entry point produced a tracked grant — replayed verbatim on refresh so
/// the SAME fail-closed evaluation re-runs (a withdrawn/lapsed/now-Denied policy emits
/// nothing → the entry is retracted). sq-dpk4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BridgeKind {
    /// [`materialize_permission`] — a definite-Permit allow grant.
    Permission,
    /// [`materialize_prohibition`] — a matched-Prohibition deny.
    Prohibition,
    /// [`materialize_policy`] — both sides of a policy at once.
    Policy,
    /// [`materialize_permission_conditional`] — a re-checked conditional grant (or its
    /// one-shot fallback).
    PermissionConditional,
    /// [`materialize_prohibition_conditional`] — a re-checked conditional deny (or its
    /// one-shot fallback). sq-4r70.
    ProhibitionConditional,
    /// A STATEFUL `odrl:count` allow grant (via
    /// [`crate::PodStore::materialize_odrl_permission_counted`]). The count was consumed
    /// atomically at exercise; on refresh the grant is re-checked (read-only — never
    /// consumes again) against the usage state and RETRACTED once the budget is
    /// exhausted, so the bridged grant self-retracts on exhaustion. Only ever recorded
    /// under the `count-enforcement` feature. sq-58mh.
    #[cfg(feature = "count-enforcement")]
    PermissionCounted,
}

/// One tracked bridged materialization: the originating ODRL `(policy, request, kind)`
/// plus the auth triples it last emitted. The provenance that distinguishes a bridged
/// grant from a static WAC/ACP one (those are never in the ledger), and the unit of
/// retraction on refresh. sq-dpk4.
#[derive(Debug, Clone)]
pub struct BridgeEntry {
    /// The ODRL policy this grant was bridged from.
    pub policy: ValidatedPolicy,
    /// The request `(action, target, party, context, duties)` it was evaluated against.
    pub request: Request,
    /// Which bridge entry point produced it (replayed verbatim).
    pub kind: BridgeKind,
}

/// The ordered set of bridged materializations a [`crate::PodStore`] is tracking, plus
/// the static-baseline auth view captured at the last static (WAC/ACP) materialization.
///
/// # The model (sq-dpk4)
///
/// - Each successful bridge call records a [`BridgeEntry`] (the `(policy, request, kind)`).
/// - [`BridgeLedger::capture_static_baseline`] snapshots the EXACT `<urn:sparq:auth>`
///   triples produced by a static WAC/ACP materialization — the grants the refresh must
///   never touch. Capturing the install output directly (not by subtracting provenance)
///   means a static grant byte-identical to a bridged one still survives a refresh.
/// - [`BridgeLedger::refresh`] rebuilds the auth view as `static_baseline ∪
///   replay(valid entries)`: it resets `<urn:sparq:auth>` to the baseline, clears the
///   provenance graph, replays every entry, and DROPS the entries that re-evaluate to
///   nothing (withdrawn permission / lapsed window / now-Deny / now-matching prohibition).
///
/// Fail-closed throughout: a retracted entry loses access immediately, and on any
/// ambiguity the re-evaluation denies (the underlying evaluator is fail-closed), so the
/// entry is dropped rather than left stale.
#[derive(Debug, Clone, Default)]
pub struct BridgeLedger {
    entries: Vec<BridgeEntry>,
    /// The static (WAC/ACP) `<urn:sparq:auth>` triples to rebuild from on refresh.
    /// `None` until the first static materialization is captured (a store that only
    /// ever bridged grants has an empty static baseline — refresh starts from nothing).
    static_baseline: Option<Vec<[Term; 3]>>,
    /// The injected usage-counter store backing every [`BridgeKind::PermissionCounted`]
    /// entry's stateful `odrl:count` budget. Set on the first counted bridge call and
    /// re-used by [`refresh`](BridgeLedger::refresh) to re-check (read-only) whether a
    /// counted grant's budget is still available — so an exhausted grant is retracted.
    /// `None` ⇒ no counted grant was ever bridged. sq-58mh.
    #[cfg(feature = "count-enforcement")]
    count_store: Option<count::CounterHandle>,
}

impl BridgeLedger {
    /// A fresh, empty ledger.
    pub fn new() -> BridgeLedger {
        BridgeLedger::default()
    }

    /// The tracked bridged entries (for inspection/audit).
    pub fn entries(&self) -> &[BridgeEntry] {
        &self.entries
    }

    /// Record a successful bridge of `kind` for `(policy, request)`. Call this only when
    /// the corresponding `materialize_*` returned a materialized outcome (`granted` /
    /// `prohibited`). A no-op materialization is NOT tracked (nothing to retract).
    ///
    /// Entries are kept per `(kind, action, target, party)` slot **and policy**, so
    /// materializations for different actions, or from different policies, never displace
    /// each other. Recording the same policy again (the same IRI, or the same content)
    /// for a slot replaces its entry, except that a tracked deny is kept where the new
    /// request states other evidence ([`Request::states_same_evidence`]) or the new
    /// version has no prohibition: only [`BridgeLedger::update`] withdraws a deny. A
    /// policy without an IRI is recognised by its content alone, blank node ids included,
    /// so one parsed anew each time adds an entry each time.
    pub fn record(&mut self, policy: &ValidatedPolicy, request: &Request, kind: BridgeKind) {
        self.record_each(policy, [request], kind);
    }

    /// [`BridgeLedger::record`] for each of `requests`, in one pass over the entries.
    pub(crate) fn record_each<'r>(
        &mut self,
        policy: &ValidatedPolicy,
        requests: impl IntoIterator<Item = &'r Request>,
        kind: BridgeKind,
    ) {
        let mut fresh: Vec<&Request> = Vec::new();
        let mut by_slot: rustc_hash::FxHashMap<Slot, Vec<usize>> = Default::default();
        for request in requests {
            let at = by_slot.entry(slot(kind, request)).or_default();
            match at.iter().find(|&&i| fresh[i].states_same_evidence(request)) {
                Some(&i) => fresh[i] = request,
                None => {
                    at.push(fresh.len());
                    fresh.push(request);
                }
            }
        }
        // Where both versions prohibit, both materialized a deny for the slot, and the two
        // cover the same sessions: replacing the entry changes no refreshed decision.
        self.entries.retain(|e| {
            let Some(at) = by_slot.get(&slot(e.kind, &e.request)) else { return true };
            let replaced = same_policy(&e.policy, policy)
                && (!may_deny(&e.policy)
                    || (may_deny(policy)
                        && at.iter().any(|&i| fresh[i].states_same_evidence(&e.request))));
            !replaced
        });
        self.entries.extend(fresh.into_iter().map(|request| BridgeEntry {
            policy: policy.clone(),
            request: request.clone(),
            kind,
        }));
    }

    /// Track what `policy` decides for `requests` while the store has no view to write to:
    /// the next static materialization replays the ledger. A deny is recorded; for any other
    /// request the policy only ends allows ([`BridgeLedger::revise_allows`]), and an allow
    /// it gives must be materialized again.
    pub(crate) fn record_unwritten<'r>(
        &mut self,
        policy: &ValidatedPolicy,
        requests: impl IntoIterator<Item = &'r Request>,
        kind: BridgeKind,
    ) {
        let (denied, rest): (Vec<_>, Vec<_>) =
            requests.into_iter().partition(|r| denies(policy, r, kind));
        self.record_each(policy, denied, kind);
        self.revise_allows(policy, rest, kind);
    }

    /// `policy` was evaluated for `requests` and materialized nothing. Where an earlier
    /// version of it (the same IRI) is tracked as an allow in one of their slots, track
    /// the new version instead, so the next [`BridgeLedger::refresh`] ends an allow it no
    /// longer grants. The tracked request is kept: another request's context says nothing
    /// about it. A version with prohibitions stores no allow ([`may_deny`]), so it ends the
    /// tracked ones instead: evaluated for their requests, it could deny what no call asked
    /// it to. A tracked prohibition is left alone, as in [`BridgeLedger::record`].
    pub(crate) fn revise_allows<'r>(
        &mut self,
        policy: &ValidatedPolicy,
        requests: impl IntoIterator<Item = &'r Request>,
        kind: BridgeKind,
    ) {
        if self.entries.is_empty() || policy.iri.is_none() {
            return;
        }
        let slots: rustc_hash::FxHashSet<Slot> =
            requests.into_iter().map(|r| slot(kind, r)).collect();
        self.entries.retain_mut(|e| {
            let revised = same_iri(&e.policy, policy)
                && !may_deny(&e.policy)
                && slots.contains(&slot(e.kind, &e.request));
            if revised && !may_deny(policy) {
                e.policy = policy.clone();
            }
            !revised || !may_deny(policy)
        });
    }

    /// Replace the tracked `(policy, request)` in the slot `(kind, request.action,
    /// request.target, request.party)` with the supplied (updated) ones, so the
    /// next [`BridgeLedger::refresh`] re-evaluates against the NEW policy / request
    /// context (a withdrawn permission, a lapsed window, a now-Deny). Returns `true` if a
    /// tracked entry matched. A no-match returns `false` and changes nothing. sq-dpk4.
    ///
    /// The entries replaced are those of `policy` itself: the ones tracked with its IRI,
    /// or with the same content. If there are none, `policy` replaces the slot's allows
    /// (which can only lose access), but never a prohibition some other policy still
    /// states. A policy without an IRI replaces a prohibition without one only when the
    /// slot holds no other policy; otherwise nothing says which of them it updates.
    ///
    /// A tracked deny ends only when the update shows that its prohibition is gone:
    /// - a `policy` the bridge refuses ([`conflict_admissibility`]) decides nothing, so the
    ///   deny stays as tracked, while an allow it replaces is retracted;
    /// - evidence that the tracked request stated and `request` leaves out
    ///   ([`Request::with_unstated_evidence`]) is still counted where the deny rests on it.
    pub fn update(&mut self, policy: &ValidatedPolicy, request: &Request, kind: BridgeKind) -> bool {
        let wanted = slot(kind, request);
        let mut tracked: Vec<&mut BridgeEntry> =
            self.entries.iter_mut().filter(|e| slot(e.kind, &e.request) == wanted).collect();
        if tracked.iter().any(|e| same_policy(&e.policy, policy)) {
            tracked.retain(|e| same_policy(&e.policy, policy));
        } else if policy.iri.is_some()
            || tracked.iter().any(|e| e.policy.iri.is_some() || e.policy != tracked[0].policy)
        {
            tracked.retain(|e| !may_deny(&e.policy));
        }
        let refused = conflict_admissibility(policy).is_err();
        for e in &mut tracked {
            if may_deny(&e.policy) {
                if refused {
                    continue;
                }
                let filled = request.clone().with_unstated_evidence(&e.request);
                e.request = if denies(policy, &filled, kind) { filled } else { request.clone() };
            } else {
                e.request = request.clone();
            }
            e.policy = policy.clone();
        }
        !tracked.is_empty()
    }

    /// Snapshot the current `<urn:sparq:auth>` triples as the static baseline — the
    /// grants a refresh rebuilds from and never re-evaluates. Call this right after a
    /// static WAC/ACP materialization (which produced the view) and BEFORE replaying any
    /// bridged grant on top.
    pub fn capture_static_baseline(&mut self, graph: &Graph) {
        self.static_baseline = Some(named_graph_triples(graph, AUTH_GRAPH));
    }

    /// Re-evaluate every tracked bridged grant against its (possibly changed) ODRL
    /// policy and rebuild the auth view as `static_baseline ∪ replay(still-valid
    /// entries)`, retracting the grants that no longer hold. sq-dpk4.
    ///
    /// Returns the number of entries RETRACTED (re-evaluated to nothing). The caller
    /// ([`crate::PodStore::refresh_odrl_grants`]) reindexes afterward so the change
    /// takes effect on the next `accessible`/`query_as`.
    ///
    /// # Fail-closed
    ///
    /// - The view is first reset to the static baseline (or REMOVED if none was ever
    ///   captured — a bridged-only store returns to the retryable, view-absent
    ///   [`crate::AclStatus::Unloaded`] state when every entry retracts) and the
    ///   provenance graph cleared, so NO stale bridged triple can survive unless an
    ///   entry re-emits it.
    /// - Each entry is replayed through its original `materialize_*` function, which
    ///   re-runs the fail-closed ODRL evaluation: a withdrawn permission, a lapsed time
    ///   window, a now-matching prohibition, or any ambiguous re-eval emits nothing, and
    ///   the entry is dropped.
    /// - A static grant is never in `entries`, never re-evaluated, and always present in
    ///   the baseline — refresh cannot widen or drop it.
    ///
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn refresh(&mut self, graph: &mut Graph) -> Result<usize, String> {
        // 1. Reset the enforcement view to the captured static baseline, and clear ALL
        //    bridged provenance — nothing bridged survives unless an entry re-emits it.
        //    `None` vs `Some(empty)` matters: only a CAPTURED (static) baseline may keep
        //    an empty view present as the "materialized" marker — a bridged-only store
        //    (baseline never captured) whose entries all retract must return to the
        //    view-absent `Unloaded` state, not fake a definitive empty-view deny.
        let preserve_empty_marker = self.static_baseline.is_some();
        let baseline = self.static_baseline.clone().unwrap_or_default();
        reset_auth_view(graph, baseline, preserve_empty_marker)?;
        install_triples(graph, AUTH_BRIDGED_GRAPH, Vec::new())?;

        // 2. Replay each entry; keep only those that still materialize something. A
        //    counted entry (sq-58mh) is re-checked against the usage store
        //    (read-only) — exhausted ⇒ emits nothing ⇒ retracted (self-retract on
        //    exhaustion).
        #[cfg(feature = "count-enforcement")]
        let count_store = self.count_store.clone();
        let before = self.entries.len();
        let mut keep = Vec::with_capacity(before);
        for entry in &self.entries {
            #[cfg(feature = "count-enforcement")]
            let out = replay(graph, entry, count_store.as_ref())?;
            #[cfg(not(feature = "count-enforcement"))]
            let out = replay(graph, entry)?;
            keep.push(!out.emitted.is_empty());
        }
        let mut keep = keep.into_iter();
        self.entries.retain(|_| keep.next().unwrap_or(false));
        Ok(before - self.entries.len())
    }

    /// Remember the usage-counter `store` backing this ledger's counted grants, so a
    /// later [`refresh`](BridgeLedger::refresh) can re-check (read-only) whether each
    /// [`BridgeKind::PermissionCounted`] entry's budget is still available. Idempotent;
    /// the latest store wins (a caller injecting a different store re-points refresh at
    /// it). sq-58mh.
    #[cfg(feature = "count-enforcement")]
    pub(crate) fn set_count_store(&mut self, store: &count::CounterHandle) {
        self.count_store = Some(store.clone());
    }
}

/// What a tracked materialization decides: `(kind, action, target, party)`.
type Slot<'a> = (BridgeKind, &'a str, Option<&'a str>, Option<&'a str>);

fn slot(kind: BridgeKind, request: &Request) -> Slot<'_> {
    (kind, &request.action, request.target.as_deref(), request.party.as_deref())
}

/// Whether `a` and `b` are versions of one policy. A policy without an IRI is no version
/// of any other.
fn same_iri(a: &ValidatedPolicy, b: &ValidatedPolicy) -> bool {
    a.iri.is_some() && a.iri == b.iri
}

/// Whether an entry for `a` is one for `b`: versions of one policy, or the same content.
fn same_policy(a: &ValidatedPolicy, b: &ValidatedPolicy) -> bool {
    same_iri(a, b) || a == b
}

/// Whether a refresh of `(policy, request, kind)` gives a deny.
fn denies(policy: &ValidatedPolicy, request: &Request, kind: BridgeKind) -> bool {
    let graph = &mut Graph::default();
    match kind {
        BridgeKind::Prohibition => refresh_prohibition(graph, policy, request),
        BridgeKind::Policy => refresh_policy(graph, policy, request),
        BridgeKind::ProhibitionConditional => {
            refresh_prohibition_conditional(graph, policy, request)
        }
        // The allow-only kinds.
        _ => return false,
    }
    .is_ok_and(|out| out.prohibited)
}

/// Whether an entry for `policy` can stand for a deny. A policy with prohibitions never
/// stores an allow ([`Permit::lasting`]), so an entry stands for one or the other.
fn may_deny(policy: &ValidatedPolicy) -> bool {
    !policy.prohibitions.is_empty()
}

/// Re-run a tracked entry's original bridge function against the current graph,
/// re-evaluating its ODRL policy and re-emitting iff it still holds. sq-dpk4.
///
/// # Deny retraction is asymmetric to grant retraction — sq-2pcf
///
/// A grant replays straight through its `materialize_*`: any non-Permit (withdrawn /
/// lapsed / now-Denied / ambiguous) emits nothing → the grant is dropped → access is
/// GONE. That is fail-closed for an *allow*.
///
/// A **deny** must NOT use the same rule. [`materialize_prohibition`] re-emits only
/// when [`matched_prohibition`] currently matches; on *any* non-match it emits nothing,
/// so the deny would be retracted — restoring access. But `matched_prohibition` returns
/// no-match both when the prohibition is genuinely withdrawn AND when it is merely
/// *unprovable* (a constraint with no evidence in the refresh request). Retracting in
/// the unprovable case is fail-OPEN. So for the deny side we consult
/// [`prohibition_status`] and re-emit the deny on [`ProhibitionStatus::Ambiguous`] just
/// as on [`ProhibitionStatus::Applies`]; the deny is retracted ONLY on a definite
/// [`ProhibitionStatus::Withdrawn`].
#[cfg(not(feature = "count-enforcement"))]
fn replay(graph: &mut Graph, entry: &BridgeEntry) -> Result<BridgeOutcome, String> {
    match entry.kind {
        BridgeKind::Permission => materialize_permission(graph, &entry.policy, &entry.request),
        BridgeKind::Prohibition => refresh_prohibition(graph, &entry.policy, &entry.request),
        BridgeKind::Policy => refresh_policy(graph, &entry.policy, &entry.request),
        BridgeKind::PermissionConditional => {
            materialize_permission_conditional(graph, &entry.policy, &entry.request)
        }
        BridgeKind::ProhibitionConditional => {
            refresh_prohibition_conditional(graph, &entry.policy, &entry.request)
        }
    }
}

/// Re-run a tracked entry's original bridge function against the current graph. The
/// `count_store` variant (sq-58mh): a [`BridgeKind::PermissionCounted`] entry
/// is re-checked (read-only) against the usage store via
/// [`count::refresh_permission_counted`] — exhausted ⇒ emits nothing ⇒ retracted; every
/// other kind ignores the store.
#[cfg(feature = "count-enforcement")]
fn replay(
    graph: &mut Graph,
    entry: &BridgeEntry,
    count_store: Option<&count::CounterHandle>,
) -> Result<BridgeOutcome, String> {
    match entry.kind {
        BridgeKind::Permission => materialize_permission(graph, &entry.policy, &entry.request),
        BridgeKind::Prohibition => refresh_prohibition(graph, &entry.policy, &entry.request),
        BridgeKind::Policy => refresh_policy(graph, &entry.policy, &entry.request),
        BridgeKind::PermissionConditional => {
            materialize_permission_conditional(graph, &entry.policy, &entry.request)
        }
        BridgeKind::ProhibitionConditional => {
            refresh_prohibition_conditional(graph, &entry.policy, &entry.request)
        }
        BridgeKind::PermissionCounted => {
            count::refresh_permission_counted(graph, &entry.policy, &entry.request, count_store)
        }
    }
}

/// Re-evaluate a tracked **conditional deny** ([`materialize_prohibition_conditional`])
/// on refresh. sq-4r70.
///
/// Its heads do not depend on the tracked request beyond its action and target, and the
/// reference deny it adds already keeps a prohibition in force on Unknown, so refresh
/// simply re-runs it: a prohibition still naming the action and target re-emits its
/// heads, and one withdrawn entirely emits nothing, so its deny is retracted.
fn refresh_prohibition_conditional(
    graph: &mut Graph,
    policy: &ValidatedPolicy,
    request: &Request,
) -> Result<BridgeOutcome, String> {
    materialize_prohibition_conditional(graph, policy, request)
}

/// Re-evaluate a tracked **Prohibition** deny on refresh with the fail-closed
/// deny-retraction rule (sq-2pcf): re-emit the `auth:deny*` triple unless the
/// prohibition is *definitely* withdrawn. sq-2pcf.
///
/// - [`ProhibitionStatus::Applies`] — a prohibition still carves the request out:
///   re-emit (identical to [`materialize_prohibition`]).
/// - [`ProhibitionStatus::Ambiguous`] — a prohibition still structurally names the
///   request but a constraint is unprovable for lack of evidence: **re-emit anyway**
///   (KEEP the deny — never restore access on an unprovable carve-out).
/// - [`ProhibitionStatus::Withdrawn`] — no prohibition names the request, or every one
///   that does is *definitely* false given the evidence: emit nothing → the deny is
///   retracted and access is restored (subject to deny-overrides composition).
///
/// A policy the bridge refuses ([`refuse_unimplementable_conflict`]) emits nothing here, as
/// when it is materialized; [`BridgeLedger::update`] keeps the deny it was to replace.
fn refresh_prohibition(graph: &mut Graph, policy: &ValidatedPolicy, request: &Request) -> Result<BridgeOutcome, String> {
    if let Some(refused) = refuse_unimplementable_conflict(policy) {
        return Ok(refused);
    }
    match prohibition_status(policy, request) {
        // Genuinely gone → behave exactly like the materialize path (which now also
        // finds no match), emitting nothing so the deny is dropped.
        ProhibitionStatus::Withdrawn => materialize_prohibition(graph, policy, request),
        // Still applies → re-emit through the normal match path.
        ProhibitionStatus::Applies => materialize_prohibition(graph, policy, request),
        // Unprovable → KEEP the deny by re-emitting it directly (fail-closed).
        ProhibitionStatus::Ambiguous => reemit_deny(graph, policy, request),
    }
}

/// Re-evaluate a tracked **Policy** (both sides) on refresh: the allow side keeps the
/// fail-closed grant semantics ([`materialize_permission`]); the deny side uses the
/// fail-closed deny-retraction rule ([`refresh_prohibition`]). Composed exactly as
/// [`materialize_policy`] so deny-overrides still holds. sq-2pcf.
fn refresh_policy(graph: &mut Graph, policy: &ValidatedPolicy, request: &Request) -> Result<BridgeOutcome, String> {
    let allow = materialize_permission(graph, policy, request)?;
    let deny = refresh_prohibition(graph, policy, request)?;

    let mut reasons = allow.reasons;
    reasons.extend(deny.reasons);
    let mut emitted = allow.emitted;
    emitted.extend(deny.emitted);
    Ok(BridgeOutcome {
        granted: allow.granted,
        prohibited: deny.prohibited,
        refused: allow.refused || deny.refused,
        mode: deny.mode.or(allow.mode),
        grant_triple: allow.grant_triple,
        deny_triple: deny.deny_triple,
        reasons,
        // The policy-refresh path is not the stateful-count path; no unit consumed.
        consumed: None,
        emitted,
    })
}

/// Re-emit the `principal auth:deny<Mode> target` deny for `request` WITHOUT consulting
/// the prohibition match — used by [`refresh_prohibition`] on an *ambiguous* re-eval to
/// KEEP a deny we cannot prove is gone (fail-closed). The deny triple is fully
/// determined by the request (party + action→mode + target), the same one
/// [`materialize_prohibition`] would emit when the prohibition matched. sq-2pcf.
///
/// If the request lacks a mappable action or a target the deny cannot be
/// reconstructed; that emits nothing (and so retracts) — but such an entry could never
/// have been materialized in the first place (those are the exact fail-closed gates in
/// [`materialize_prohibition`]), so this branch is unreachable for a tracked deny.
fn reemit_deny(graph: &mut Graph, policy: &ValidatedPolicy, request: &Request) -> Result<BridgeOutcome, String> {
    let Some(mode) = action_to_mode(&request.action) else {
        return Ok(BridgeOutcome::denied(vec![
            "ambiguous prohibition re-eval but action no longer maps; deny not re-emitted"
                .to_owned(),
        ]));
    };
    let Some(target) = request.target.as_deref() else {
        return Ok(BridgeOutcome::denied(vec![
            "ambiguous prohibition re-eval but request lost its target; deny not re-emitted"
                .to_owned(),
        ]));
    };
    // An ambiguous status means some prohibition still names the request, and
    // `matched_prohibition` finds the same one.
    let rule = matched_prohibition(policy, request).map(|rule| rule.id.as_str());
    freeze_deny(graph, policy, rule.as_slice(), request.party.as_deref(), mode, target)
}

// ============================================================================
// sq-58mh — STATEFUL `odrl:count` enforcement wired THROUGH the bridge so a
// bridged grant SELF-RETRACTS on exhaustion (the sq-zi5w follow-up).
//
// ACP is stateless: there is no per-session usage counter to decrement, so the count
// limit cannot be a re-checked ACP *condition* the way `recipient`/`dateTime` are (a
// `ConditionalGrant` re-checks a STATELESS dimension of the session — agent / clock).
// A usage count lives OUTSIDE any one session. So count is wired through the EXISTING
// refresh/retraction ledger (sq-dpk4) instead:
//
//   - At EXERCISE, `materialize_permission_counted` calls sparq-policy's atomic
//     `evaluate_and_exercise`, which runs the real base decision AND consumes exactly
//     one unit of `odrl:count` budget on a grant. On a grant the equivalent one-shot
//     `principal auth:<mode> graph` allow is materialized (the same triple the existing
//     enforcement honours). On a base deny / exhausted / store-unavailable: NOTHING
//     (fail-closed — a denied request never burns budget).
//   - On REFRESH the tracked counted entry is re-checked READ-ONLY against the usage
//     store (`refresh_permission_counted` → `count::count_status`, which never consumes):
//     while budget remains the grant is re-emitted; once the budget is exhausted (or the
//     store is unavailable, or the base permission was withdrawn / now-prohibited) it
//     emits nothing → the grant is RETRACTED → access is GONE through the real
//     enforcement path. That is the "self-retracts on exhaustion" the bead asks for.
//
// FAIL-CLOSED throughout: an exhausted / unprovable / store-missing re-check retracts
// (never re-grants beyond a budget we cannot account for); refresh NEVER consumes a unit
// (so re-checking is idempotent and a refresh can never itself exhaust a budget).
// ============================================================================
#[cfg(feature = "count-enforcement")]
pub(crate) mod count {
    use super::{allow_binding, emit_allow, refuse_unimplementable_conflict, BridgeOutcome};
    use sparq_core::Graph;
    use sparq_policy::{
        base_decision, count_status, evaluate_and_exercise, CountStatus, Request,
        UsageCounterStore, ValidatedPolicy,
    };
    use std::sync::Arc;

    /// A cloneable, `Debug`-able handle to the injected usage-counter store, so the
    /// [`super::BridgeLedger`] (which derives `Debug`/`Clone`/`Default`) can hold one.
    /// sq-58mh.
    #[derive(Clone)]
    pub(crate) struct CounterHandle(pub(crate) Arc<dyn UsageCounterStore + Send + Sync>);

    impl std::fmt::Debug for CounterHandle {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            // The store interior is opaque (a trait object); name the handle only.
            f.write_str("CounterHandle(<UsageCounterStore>)")
        }
    }

    /// Evaluate `policy` against `request` and, on a grant, **atomically consume** one
    /// unit of any applicable `odrl:count` budget from `store`, materializing the
    /// equivalent `principal auth:<mode> graph` allow into the `<urn:sparq:auth>` view.
    /// sq-58mh.
    ///
    /// This is the stateful-count entry point of the bridge: it routes the allow/deny
    /// decision through sparq-policy's [`evaluate_and_exercise`] (which runs the REAL
    /// base [`evaluate`] decision and consumes exactly one count unit on a grant), so the
    /// first *N* exercises of an "at most *N*" permission materialize a grant and the
    /// *(N+1)*th denies — and a denied / exhausted / store-unavailable exercise burns no
    /// budget and materializes NOTHING (fail-closed).
    ///
    /// The grant is materialized **only** when the exercise was granted AND the request
    /// action [`action_to_mode`]-maps AND the request names a concrete party + target —
    /// the SAME fail-closed gates as [`super::materialize_permission`]. The returned
    /// [`BridgeOutcome`] carries `consumed = Some(n)` on a count-constrained grant
    /// (`None` for an uncounted permission or a deny).
    pub(crate) fn materialize_permission_counted(
        graph: &mut Graph,
        policy: &ValidatedPolicy,
        request: &Request,
        store: &dyn UsageCounterStore,
    ) -> Result<BridgeOutcome, String> {
        // 0. Refuse (fail-closed) an unimplementable odrl:conflict strategy BEFORE the
        //    atomic exercise — a refused policy must consume no budget. sq-ihqbl.
        if let Some(refusal) = refuse_unimplementable_conflict(policy) {
            return Ok(refusal);
        }
        // 1. The atomic, count-aware decision — the single source of allow/deny AND the
        //    one place a unit is consumed. A base deny / exhausted / store-unavailable
        //    returns allow == false and consumes nothing.
        //    A grant the bridge could not store must not spend a unit, so the same base
        //    decision is checked for storability first, without consuming.
        //    A count-limited grant is never lasting, so it is refused here: counted
        //    access goes through `evaluate_and_exercise` per request, never a stored allow.
        if let Ok(base) = base_decision(policy, request) {
            if let Some(permit) = &base.permit {
                if let Err(why) = allow_binding(permit) {
                    return Ok(BridgeOutcome::denied(why));
                }
            }
        }
        let exercise = evaluate_and_exercise(policy, request, store);
        let Some(permit) = &exercise.permit else {
            return Ok(BridgeOutcome::denied(exercise.reasons));
        };

        // 2. Materialize the permit's one-shot allow (the count was consumed in step 1,
        //    and is re-checked read-only on refresh).
        Ok(BridgeOutcome { consumed: exercise.consumed, ..emit_allow(graph, policy, permit)? })
    }

    /// Re-check a tracked counted grant on refresh and re-emit it **iff** it still holds —
    /// WITHOUT consuming a unit (refresh is read-only; a refresh must never itself burn
    /// budget). sq-58mh.
    ///
    /// Fail-closed: the grant is re-emitted only when (a) a counter store is available,
    /// (b) the base permission STILL grants (re-evaluated with the `odrl:count`
    /// constraints stripped — the same shape [`evaluate_and_exercise`] uses for its base
    /// decision — so a withdrawn permission / now-matching prohibition denies and the
    /// grant is retracted), and (c) the granting rule's count budget is **not** exhausted
    /// ([`CountStatus::Satisfied`]/[`NotConstrained`](CountStatus::NotConstrained)).
    /// An exhausted ([`CountStatus::DefinitelyUnsatisfied`]), unprovable
    /// ([`CountStatus::Unprovable`] — store outage / malformed limit), or store-missing
    /// re-check emits NOTHING → the grant is retracted → access is GONE. This is what
    /// makes a bridged grant self-retract on exhaustion.
    pub(crate) fn refresh_permission_counted(
        graph: &mut Graph,
        policy: &ValidatedPolicy,
        request: &Request,
        store: Option<&CounterHandle>,
    ) -> Result<BridgeOutcome, String> {
        // No store ⇒ a counted entry cannot be accounted for → fail-closed retract.
        let Some(handle) = store else {
            return Ok(BridgeOutcome::denied(vec![
                "counted grant has no usage-counter store on refresh; retracted (fail-closed)"
                    .to_owned(),
            ]));
        };
        let store: &dyn UsageCounterStore = handle.0.as_ref();

        // (b) Does the BASE permission still grant? Re-evaluate with `odrl:count`
        //     stripped from the permissions (the stateless evaluator would otherwise deny
        //     for a missing count value) — exactly the base shape `evaluate_and_exercise`
        //     uses. A withdrawn permission / now-matching prohibition denies here →
        //     retract. NOTE: this never consumes; consumption only happens at exercise.
        let decision = match base_decision(policy, request) {
            Ok(d) => d,
            Err(why) => return Ok(BridgeOutcome::denied(vec![why])),
        };
        if !decision.allow {
            return Ok(BridgeOutcome::denied(decision.unmet_constraints));
        }

        // Locate the granting rule in the ORIGINAL policy (which still carries the count
        // constraint) so `count_status` can read its effective limit.
        let Some(rule) = decision
            .matched_rules
            .first()
            .and_then(|id| policy.permissions.iter().find(|r| &r.id == id))
        else {
            // A base grant with no identifiable rule (should not happen for a permission):
            // its permit is not lasting, so nothing is stored.
            return match &decision.permit {
                Some(permit) => emit_allow(graph, policy, permit),
                None => Ok(BridgeOutcome::denied(decision.unmet_constraints)),
            };
        };

        // (c) Read-only count check — NEVER consumes a unit on refresh.
        match count_status(rule, request, store) {
            // Budget remains, or the rule has no count limit → re-emit the allow grant.
            CountStatus::Satisfied { .. } | CountStatus::NotConstrained => match &decision.permit {
                Some(permit) => emit_allow(graph, policy, permit),
                None => Ok(BridgeOutcome::denied(decision.unmet_constraints.clone())),
            },
            // Exhausted, or unprovable (store outage / malformed) → retract (fail-closed).
            CountStatus::DefinitelyUnsatisfied { consumed, limit } => Ok(BridgeOutcome::denied(vec![
                format!(
                    "permission {} count budget exhausted ({consumed} >= {limit}); grant retracted",
                    rule.id
                ),
            ])),
            CountStatus::Unprovable => Ok(BridgeOutcome::denied(vec![format!(
                "permission {} count state unprovable on refresh; grant retracted (fail-closed)",
                rule.id
            )])),
        }
    }
}

// ============================================================================
// sq-zgbso.2 — N3-stratum ODRL bridge.
// Runs the stateless ODRL core as five stratified rule evaluations
// (rules/odrl-{a0,a,b,c,d}.n3), mirroring the WAC/ACP stratification pattern —
// on the id-level COMPILED evaluator since sq-zgbso.5, as WAC/ACP are since
// sq-zgbso.4.
// Decision-equivalent to the one-shot Rust bridge for the supported constraint
// types (dateTime lteq/gteq over the canonical UTC lexical subset, recipient
// eq/neq, odrl:or, odrl:and) — on permissions AND prohibitions.
// ============================================================================

/// Materialize an ODRL policy's auth-view triples via five stratified N3 rule
/// strata (`rules/odrl-{a0,a,b,c,d}.n3`), installing the result into the dataset's
/// `<urn:sparq:auth>` and `<urn:sparq:auth-bridged>` views exactly as the
/// one-shot Rust bridge does.
///
/// # Relationship to the Rust reference path (the honest claim)
///
/// The N3 path is **never more permissive** than [`materialize_policy`]: for every
/// policy and request, either this call returns `Err` (refusing the policy as a whole,
/// materializing nothing — the caller must fail closed), or every allow triple it emits
/// is also emitted by the Rust path AND every deny triple the Rust path emits is also
/// emitted here. `tests/odrl_n3_differential.rs` checks that property over a generated
/// policy corpus, not a hand-picked sample.
///
/// Within the **supported stateless scope** the two paths are decision-EQUIVALENT
/// (same auth-triple set, checked case-by-case against an independently-stated
/// expectation): permissions AND prohibitions over `odrl:dateTime` lteq/gteq windows
/// (canonical UTC lexical forms only, see below) and `odrl:recipient` eq/neq, combined
/// by at most one `odrl:or`/`odrl:and` logical constraint per rule, each constraint node
/// carrying exactly ONE operand tuple, under an admissible `odrl:conflict` strategy.
/// Everything outside that scope is refused or denied, never granted:
///
/// - an unsupported construct on a *permission* produces NO grant (fail-closed);
/// - an unsupported construct on a *prohibition* — which the Rust evaluator might
///   satisfy, so silently ignoring it would drop a deny and WIDEN access — makes the
///   whole call refuse with `Err`;
/// - an `odrl:conflict` strategy the bridge cannot honour (`odrl:perm`, an unknown
///   strategy IRI, or `odrl:invalid` with a detected conflict) makes the whole call
///   refuse with `Err`, via the SAME [`sparq_policy::conflict_admissibility`] verdict
///   the Rust path's refusal uses.
/// - a constraint node carrying more than one operand triple per position, or more than
///   one logical combinator, makes the whole call refuse with `Err`. Satisfaction is
///   keyed on the constraint NODE, so such a node would otherwise be decided from a
///   single cross-product combination — "some operand satisfied" where "every operand
///   satisfied" is required.
///
/// # Injection safety
///
/// `policy_ttl` is parsed **strictly as Turtle** first (N3 implication rules
/// `=>`, formulae and every other Turtle-extension construct are syntax errors),
/// then validated as ground policy facts. The loaded dictionary and triple ids
/// enter the compiled reasoner directly; neither policy nor request facts are
/// parsed as N3 text. The strata are compiled separately from `const` rule text.
/// Request IRIs are validated with [`oxrdf::NamedNodeRef::new`], and request time retains
/// the canonical UTC guard below. Policy data cannot introduce reasoner rules.
///
/// Parsing alone does NOT make caller facts trusted: strict Turtle can still
/// *assert* engine-owned ground facts — an `auth:*` grant triple, an internal
/// `odrlx:` derivation (`atomicSat`/`prohibMatches`/`mode`/…), a `string:`/
/// `log:` builtin fact, facts about the reserved `<urn:odrl-req>` request
/// subject, or a fresh `a odrl:Request`-typed subject the grant rules would
/// bind `?req` to — which the strata would forward into the closure as if the
/// engine had derived them. So the parsed policy is additionally
/// vocabulary-checked: any triple whose subject/predicate/object is a
/// reserved/engine-owned IRI term is an `Err` and nothing is materialized
/// (see the crate-internal `validate_policy_for_n3`).
///
/// # Canonical dateTime subset
///
/// The strata compare `xsd:dateTime` values lexically (`string:notGreaterThan`),
/// which equals XSD dateTime VALUE order only on the canonical UTC form
/// `YYYY-MM-DDTHH:MM:SSZ` (fixed length, `Z` only, no fractional seconds,
/// hour ≤ 23). Every `xsd:dateTime` literal in the policy and the request time
/// is validated against that subset (and against the Rust evaluator's own
/// parser, so both paths denote the same instants); offsets, fractional
/// seconds, and other equivalent-but-different lexical forms are rejected with
/// `Err` before reasoning rather than mis-ordered.
///
/// # Errors
///
/// Returns `Err` — materializing NOTHING — when `policy_ttl` is not strict
/// Turtle, does not parse as an ODRL policy for the Rust reference evaluator, declares
/// an `odrl:conflict` strategy the bridge cannot honour, a policy triple mentions a
/// reserved/engine-owned IRI term (the
/// `https://sparq.dev/ns/` vocabulary, the reasoner's `swap` builtin
/// namespaces, `<urn:odrl-req>`, or the `odrl:Request` class), an
/// `xsd:dateTime` lexical form is outside the canonical UTC subset,
/// a constraint node is ambiguous (several operand triples in one position, or several
/// logical combinators), a prohibition is outside the supported stateless scope, a rule
/// carries more than one logical constraint, a request field is not a valid IRI, the
/// reasoner rejects the assembled fact source, or a rule file falls outside the compiled
/// evaluator's N3 subset (a build-time property of the `const` `rules/odrl-*.n3`, so in
/// practice that last one cannot fire at runtime — but it is reported as an error rather
/// than a panic, and nothing is materialized).
///
/// Runs under [`crate::default_auth_budget`]; [`materialize_odrl_n3_with_budget`] is the
/// twin that takes the budget its closures are charged against.
pub fn materialize_odrl_n3(
    graph: &mut Graph,
    policy_ttl: &str,
    request: &Request,
) -> Result<BridgeOutcome, String> {
    #[cfg(test)]
    let before = bridge_golden::graph_snapshot(graph);
    let result =
        materialize_odrl_n3_with_budget(graph, policy_ttl, request, crate::default_auth_budget());
    #[cfg(test)]
    bridge_golden::check(policy_ttl, request, before, graph, &result);
    result
}

/// [`materialize_odrl_n3`] under the whole-decision budget `budget` rather than
/// [`crate::default_auth_budget`].
///
/// This lane runs FIVE closures, and `ClosureLimits` bounds one; the aggregate of the five
/// is bounded by `budget`'s `max_decision_join_rows` / `max_decision_facts`
/// ([`crate::AuthBudget`]). Pass what the store this policy is bridged for was configured
/// with ([`crate::PodStore::auth_budget`]), so a lowered budget is honoured on this lane as
/// it is on the WAC and ACP ones; `materialize_odrl_n3` uses the default.
///
/// Policy source bytes are charged before Turtle parsing. Policy extraction uses
/// its own graph-sized ledger, matching the ordinary policy parser. Policy terms
/// and quads do not consume the bridge's input counters; its closure work remains bounded.
/// Use [`crate::PodStore::materialize_odrl_n3`] to apply a store's closure limits too.
///
/// # Errors
///
/// As [`materialize_odrl_n3`], plus a refusal when policy source exceeds
/// `max_input_bytes`, request facts or lexical bytes exceed the input allowance,
/// or the closures' aggregate work exceeds `budget`.
/// Admission and closure refusals leave `graph` unchanged.
pub fn materialize_odrl_n3_with_budget(
    graph: &mut Graph,
    policy_ttl: &str,
    request: &Request,
    budget: crate::AuthBudget,
) -> Result<BridgeOutcome, String> {
    materialize_odrl_n3_limited(
        graph,
        policy_ttl,
        request,
        budget,
        crate::materialize::default_auth_limits(),
    )
    .map(|(outcome, _)| outcome)
    .map_err(N3BridgeError::message)
}

impl crate::PodStore {
    /// Bridge an ODRL policy under this store's input, decision and closure limits.
    /// Refresh the store's authorization index after a successful materialization.
    /// # Errors
    /// As [`materialize_odrl_n3_with_budget`]. A refusal leaves the graph unchanged.
    pub fn materialize_odrl_n3(
        &mut self,
        policy_ttl: &str,
        request: &Request,
    ) -> Result<BridgeOutcome, String> {
        let budget = self.auth_budget;
        let limits = self.auth_limits;
        let Some(view) = self.grant_view() else {
            let scratch = &mut Graph::default();
            let (_, policy) =
                materialize_odrl_n3_limited(scratch, policy_ttl, request, budget, limits)
                    .map_err(N3BridgeError::message)?;
            self.bridge_ledger.record_unwritten(&policy, [request], BridgeKind::Policy);
            return Ok(BridgeOutcome::default());
        };
        let result = materialize_odrl_n3_limited(view, policy_ttl, request, budget, limits);
        let (outcome, policy) = match result {
            Ok(result) => result,
            Err(N3BridgeError::Prepare(error)) => return Err(error),
            Err(N3BridgeError::Write(error)) => {
                let failed = self.grant_write_result(Err(error));
                // The view is dropped now, so this only tracks what the policy decides.
                self.materialize_odrl_n3(policy_ttl, request)?;
                return failed;
            }
        };
        self.track_bridged(&outcome, &policy, request, BridgeKind::Policy);
        Ok(outcome)
    }
}

#[cfg(test)]
std::thread_local! {
    static SOURCE_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn load_policy_metered(
    source: &str,
    ledger: &mut crate::budget::AuthLedger,
) -> Result<Graph, String> {
    ledger.core().close_document();
    ledger
        .core()
        .charge(Dim::SourceBytes, source.len())
        .map_err(|e| ledger.refusal(e, Dim::SourceBytes, "ODRL policy"))?;
    #[cfg(test)]
    SOURCE_PARSES.with(|count| count.set(count.get() + 1));
    let (dict, triples) = Graph::parse_to_triples(source, "turtle").map_err(|e| {
        format!(
            "policy is not strict Turtle (N3/Turtle-extension constructs are rejected): {}",
            e
        )
    })?;
    Ok(Graph::from_parts(dict, triples))
}

enum N3BridgeError {
    Prepare(String),
    Write(String),
}

impl N3BridgeError {
    fn message(self) -> String {
        match self {
            Self::Prepare(error) | Self::Write(error) => error,
        }
    }
}

impl From<String> for N3BridgeError {
    fn from(error: String) -> Self {
        Self::Prepare(error)
    }
}

fn materialize_odrl_n3_limited(
    graph: &mut Graph,
    policy_ttl: &str,
    request: &Request,
    budget: crate::AuthBudget,
    limits: ClosureLimits,
) -> Result<(BridgeOutcome, ValidatedPolicy), N3BridgeError> {
    let mut ledger = crate::budget::AuthLedger::new(budget);
    let mut core_limits = *ledger.core().limits();
    core_limits.source_bytes = budget.max_input_bytes;
    *ledger.core() = sparq_core::meter::Ledger::new(core_limits);
    ledger.checkpoint()?;
    // The source charge precedes the only Turtle parser invocation.
    let policy_graph = load_policy_metered(policy_ttl, &mut ledger)?;
    ledger.checkpoint()?;
    // The source was admitted before parsing. Reuse its ids for validation.
    let mut policy_triples = Vec::new();
    let scan = policy_graph.store().scan(&[None, None, None]);
    ledger.reserve(&mut policy_triples, scan.rows.len(), Dim::Nodes)?;
    for row in scan.rows.iter() {
        policy_triples.push(scan.to_spo(row).map(|id| policy_graph.dict().term(id)));
    }
    drop(scan);
    ledger.checkpoint()?;

    // 0a. Run the SAME `odrl:conflict` admissibility guard every Rust
    //     materialise entry point runs, FIRST. This call previously skipped it entirely,
    //     so a policy declaring `odrl:conflict odrl:perm` (permissions override
    //     prohibitions — unrepresentable by the bridge's `∪ allow ∖ ∪ deny`) or an
    //     unrecognised strategy IRI yielded Rust `refused=true` but an N3-materialised
    //     grant: a fail-OPEN. Sharing `sparq_policy::conflict_admissibility` (rather than
    //     re-deriving a coarser rule here) is what makes the two paths refuse exactly the
    //     same policies — including the CONDITIONAL `odrl:invalid` case, which is
    //     admissible only when no permission/prohibition conflict is detected.
    //
    //     The loaded graph is parsed into the `sparq_policy` model for this: a policy the
    //     Rust evaluator cannot even parse is refused here too (strictly more restrictive
    //     than materialising from a shape only one path understands).
    let policy_limits = sparq_policy::default_policy_limits_for(&policy_graph, None);
    let mut policy_ledger = sparq_core::meter::Ledger::new(policy_limits);
    policy_ledger
        .charge(Dim::QueryRows, policy_graph.len())
        .expect("sizing scan fits the graph-sized policy allowance");
    let parsed_policy = parse_policy_metered(&policy_graph, &mut policy_ledger).map_err(|e| {
        format!(
            "policy does not parse as an ODRL policy for the Rust reference evaluator \
             ({}); the N3 path refuses what the reference path cannot read (fail-closed)",
            e
        )
    })?;
    if let Some(refusal) = refuse_unimplementable_conflict(&parsed_policy) {
        return Err(refusal.reasons.join("; ").into());
    }

    validate_policy_for_n3(&policy_triples)?;
    ledger.checkpoint()?;
    validate_request(request)?;

    // sq-zgbso.5 — the five strata, in evaluation order:
    //   A0: the operand/combinator-arity guard (odrlx:shape odrlx:Ambiguous) the
    //       stratum A/C satisfaction rules negate
    //   A:  action facts + atomicSat + lcSat(or)
    //   B:  andSubUnsat + anyRuleConstrUnsat + unconstrained prohibMatches/denies
    //   C:  lcSat(and) + CONSTRAINED prohibMatches/denies
    //   D:  permission grants (NAF over the now-complete prohibMatches)
    //
    // They now chain entirely at the id level, in ONE dictionary, over the compiled IR
    // (`odrl_rules()`) — each stratum's closure IS the next one's fact set, so a negated
    // predicate is still complete before the stratum that negates it runs (design doc
    // §3.5) and the four intermediate closure → N3 text → re-parse round trips are gone.
    // The stratification, the rule text, and the fact set entering stratum A0 are all
    // unchanged: this is a behaviour-identical switch of the evaluation seam, and
    // `tests/odrl_n3_differential.rs` is the oracle that says so.
    let rules = odrl_rules()?;
    drop(policy_triples);
    let mut closure = Vec::new();
    let scan = policy_graph.store().scan(&[None, None, None]);
    // The former reader completed syntax validation before interning any fact.
    for row in scan.rows.iter() {
        for id in scan.to_spo(row) {
            validate_legacy_input_syntax(policy_graph.dict(), id)?;
        }
    }
    for row in scan.rows.iter() {
        let triple = scan.to_spo(row);
        for id in triple {
            validate_legacy_input_term(policy_graph.dict(), id)?;
        }
        ledger.reserve(&mut closure, 1, Dim::Nodes)?;
        closure.push(triple);
    }
    drop(scan);
    let mut dict = policy_graph.into_dict();
    intern_request(&mut dict, &mut closure, request, &mut ledger)?;
    // Under the authorization reasoning allowance, as the WAC/ACP strata are: these strata
    // derive `auth:*` grants and denies too, and nothing is written to `graph` until every
    // one of them has returned, so a refusal leaves the view in force untouched.
    //
    // The allowance applies per CLOSURE, and this path runs FIVE of them, so the five
    // charges go into one whole-decision ledger that bounds their aggregate
    // (`crate::AuthBudget`); otherwise this lane could spend five times the allowance a
    // single-stratum WAC view can.
    for stratum in rules {
        closure = crate::materialize::auth_eval(
            &mut dict,
            &closure,
            stratum,
            limits,
            &mut ledger,
        )?;
    }

    // Extract auth:* triples from the final closure. A derived deny is kept (fail-closed);
    // a derived grant is emitted only through the Permit `decide` issues for the same
    // request, and only when it is exactly the grant that permit covers. The reasoner
    // never grants on its own: where it derives a grant `decide` does not (a prohibition
    // it reads as not applying for lack of evidence, a constrained duty), nothing is
    // granted. Denies are the union of what the rules derive and the
    // reference prohibition match.
    let decision = evaluate(&parsed_policy, request);
    let permitted = decision.permit.as_ref().and_then(|permit| {
        let mode = action_to_mode(permit.action())?;
        let triple = (
            permit.party()?.to_owned(),
            format!("{AUTH_NS}{}", mode_predicate(mode)),
            permit.target()?.to_owned(),
        );
        Some((permit, triple))
    });
    let mut deny_triples: Vec<[Term; 3]> = Vec::new();
    let mut deny_triple: Option<(String, String, String)> = None;
    let mut derived_grant = false;
    let mut withheld: Vec<String> = Vec::new();

    for t in &closure {
        let Term::NamedNode(p) = dict.term(t[1]) else { continue };
        let p_str = p.as_str();
        if !p_str.starts_with(AUTH_NS) {
            continue;
        }
        let Term::NamedNode(s) = dict.term(t[0]) else { continue };
        let Term::NamedNode(o) = dict.term(t[2]) else { continue };
        let found = (s.as_str().to_owned(), p_str.to_owned(), o.as_str().to_owned());
        let local = p_str.strip_prefix(AUTH_NS).unwrap_or("");
        if local.starts_with("deny") {
            deny_triples.push(triple_of(&found.0, &found.1, &found.2));
            deny_triple = Some(found);
        } else if permitted.as_ref().is_some_and(|(_, want)| *want == found) {
            derived_grant = true;
        } else {
            withheld.push(format!(
                "N3 derived <{}> <{}> <{}>, which the reference decision does not permit; \
                 not materialized (fail-closed)",
                found.0, found.1, found.2
            ));
        }
    }

    ledger.checkpoint()?;
    if !deny_triples.is_empty() {
        append_bridged_triples(graph, &deny_triples, &[]).map_err(N3BridgeError::Write)?;
    }
    // The rules read a prohibition whose constraint has no evidence (no clock, no
    // purpose) as not applying, so they derive no deny for it. The reference path keeps
    // such a prohibition in force; materialize its deny too, so an existing grant for
    // the same party is carved out here exactly as on the Rust path.
    let reference =
        materialize_prohibition(graph, &parsed_policy, request).map_err(N3BridgeError::Write)?;
    if let Some(found) = reference.deny_triple {
        let t = triple_of(&found.0, &found.1, &found.2);
        if !deny_triples.contains(&t) {
            deny_triples.push(t);
        }
        deny_triple = Some(found);
    }
    let mut out = match permitted {
        Some((permit, _)) if derived_grant => {
            emit_allow(graph, &parsed_policy, permit).map_err(N3BridgeError::Write)?
        }
        _ => BridgeOutcome::default(),
    };
    out.prohibited = deny_triple.is_some();
    out.deny_triple = deny_triple;
    out.emitted.extend(deny_triples);
    out.reasons.extend(withheld);
    Ok((out, parsed_policy))
}

/// The `xsd:dateTime` datatype IRI (canonical-subset validation on the N3 path).
const XSD_DATETIME_IRI: &str = "http://www.w3.org/2001/XMLSchema#dateTime";

/// Whether `s` is in the canonical UTC `xsd:dateTime` lexical subset
/// `YYYY-MM-DDTHH:MM:SSZ` on which LEXICAL order equals XSD dateTime VALUE order:
/// fixed length, `Z` offset only, no fractional seconds, hour ≤ 23 (XSD's
/// `24:00:00` denotes the next day's midnight and would break lexicographic
/// monotonicity). Additionally the Rust evaluator's own parser must accept it
/// (`cmp_datetime` self-compare), so a calendar-invalid form the two paths could
/// disagree on is rejected too.
fn canonical_utc_datetime(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return false;
    }
    const DIGITS: [usize; 14] = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18];
    if DIGITS.iter().any(|&i| !b[i].is_ascii_digit()) {
        return false;
    }
    let field = |i: usize, j: usize| -> u32 { s[i..j].parse().unwrap_or(u32::MAX) };
    (1..=12).contains(&field(5, 7))
        && (1..=31).contains(&field(8, 10))
        && field(11, 13) <= 23
        && field(14, 16) <= 59
        && field(17, 19) <= 59
        && sparq_policy::cmp_datetime(s, s) == Some(std::cmp::Ordering::Equal)
}

/// Whether `t` is the named node `iri`.
fn is_named(t: &Term, iri: &str) -> bool {
    matches!(t, Term::NamedNode(n) if n.as_str() == iri)
}

/// The objects of every `subject predicate ?o` triple in `triples`.
fn objects_of<'a>(
    triples: &'a [[Term; 3]],
    subject: &'a Term,
    predicate: &'a str,
) -> impl Iterator<Item = &'a Term> + 'a {
    triples.iter().filter(move |t| &t[0] == subject && is_named(&t[1], predicate)).map(|t| &t[2])
}

/// Engine-owned IRI prefixes/terms a caller-supplied policy may never mention as
/// an actual RDF term (any position). The policy is UNTRUSTED data, but the N3
/// strata forward every input fact into the closure, and closure extraction /
/// rule bodies trust these vocabularies as engine-derived — so a caller
/// asserting them would cross the trust boundary (inject an `auth:*` grant,
/// fake an `odrlx:` derivation like `atomicSat`/`prohibMatches`/`mode`, assert
/// a `string:`/`log:` builtin result, or steer the rules with facts about the
/// reserved request subject). `https://sparq.dev/ns/` covers ALL sparq-internal
/// vocabularies at once (`auth#`, `odrlx#`, `solidx#`, `odrl-spike#`, and any
/// future one) rather than enumerating them.
const RESERVED_IRI_PREFIXES: [&str; 2] =
    ["https://sparq.dev/ns/", "http://www.w3.org/2000/10/swap/"];

/// The reserved request subject IRI `intern_request` emits — the ONLY
/// legitimate source of request facts on the N3 path.
const REQUEST_IRI: &str = "urn:odrl-req";

/// Fail-closed input validation for the N3 path, over the PARSED policy terms:
///
/// 0. no triple may mention a reserved/engine-owned IRI term in ANY position —
///    a prefix of [`RESERVED_IRI_PREFIXES`], the reserved [`REQUEST_IRI`]
///    request subject, or the `odrl:Request` class (the grant/deny rules bind
///    `?req` to ANY `a odrl:Request`-typed node, so a caller-minted request
///    would be matched exactly like the real one). Parsing/escaping stops
///    source-syntax injection but does not make untrusted RDF facts trusted;
///    this rule is what keeps caller assertions out of the engine-owned fact
///    space (see the docs on [`RESERVED_IRI_PREFIXES`]);
/// 1. every `xsd:dateTime` literal must be in the canonical UTC lexical subset
///    ([`canonical_utc_datetime`]) — the strata compare dateTimes lexically,
///    which is value-correct only there;
/// 2. no rule (permission or prohibition) may carry more than one logical
///    constraint — the strata satisfy a rule on ANY satisfied LC while the Rust
///    evaluator requires ALL, so a second LC could widen; likewise no
///    `odrl:duty`/`odrl:obligation` anywhere — the strata do not check duty
///    discharge, so granting a duty-carrying permission would widen;
/// 3. no constraint node (a rule's own, or a member of its logical constraint) may
///    be AMBIGUOUS — several distinct `odrl:leftOperand`/`odrl:operator`/right-operand
///    objects, or several distinct logical combinators, on one node
///    (`unambiguous_operands`). This is the driver half of the stratum-A0 fail-OPEN
///    fix and applies to BOTH rule kinds.;
/// 4. no rule (permission or prohibition) may carry MORE THAN ONE distinct
///    `odrl:action`/`odrl:target`/`odrl:assignee` object — the strata bind each
///    attribute as a triple pattern and so match a request that agrees with ANY
///    asserted value, whereas the Rust reference evaluator selects exactly ONE
///    (the first) per attribute (`first_str`). A second action/target/assignee
///    could therefore make an N3 grant fire (or a prohibition match) for a value
///    the Rust path never selected — widening. Refuse rather than decide the
///    rule from a subset of its attribute values (the rule-attribute analogue of
///    the constraint-node `unambiguous_operands` guard).;
/// 5. every PROHIBITION must name `odrl:action`/`odrl:target`/`odrl:assignee`
///    (the strata match prohibitions structurally on all three; the Rust
///    evaluator treats a missing attribute as matching ANY request) and every
///    prohibition constraint — atomic, or each `odrl:or`/`odrl:and` member —
///    must be inside the supported stateless scope; `odrl:xone` on a
///    prohibition is refused, as is a prohibition on the `odrl:use` umbrella
///    action (the strata match actions by exact IRI while the Rust evaluator's
///    use-umbrella denies any non-transfer action). The Rust evaluator can
///    satisfy out-of-scope
///    prohibition constructs (purpose, count, isPartOf, …), so an N3 stratum
///    that cannot see them satisfied would silently drop the deny and WIDEN
///    access. (On a PERMISSION an out-of-scope construct merely never grants —
///    already fail-closed — so permissions are not scope-guarded.)
fn validate_policy_for_n3(triples: &[[Term; 3]]) -> Result<(), String> {
    let request_class = format!("{}Request", ODRL_NS);
    for t in triples {
        for term in t {
            let Term::NamedNode(n) = term else { continue };
            let iri = n.as_str();
            if RESERVED_IRI_PREFIXES.iter().any(|p| iri.starts_with(p))
                || iri == REQUEST_IRI
                || iri == request_class
            {
                return Err(format!(
                    "policy mentions the reserved/engine-owned term <{}>: a \
                     caller-supplied policy is untrusted data and may not assert \
                     auth-view grants, internal odrlx: derivations, reasoner \
                     builtin facts, facts about the reserved request subject, or \
                     request-typed subjects — refusing (fail-closed)",
                    iri
                ));
            }
        }
    }
    for t in triples {
        if let Term::Literal(l) = &t[2] {
            if l.datatype().as_str() == XSD_DATETIME_IRI && !canonical_utc_datetime(l.value()) {
                return Err(format!(
                    "xsd:dateTime literal {:?} is outside the canonical UTC subset \
                     YYYY-MM-DDTHH:MM:SSZ the N3 strata compare correctly; refusing \
                     (fail-closed) rather than mis-order it lexically",
                    l.value()
                ));
            }
        }
    }
    for duty_local in ["duty", "obligation"] {
        let duty_p = format!("{}{}", ODRL_NS, duty_local);
        if triples.iter().any(|t| is_named(&t[1], &duty_p)) {
            return Err(format!(
                "odrl:{} is outside the N3 strata's scope (they do not check duty \
                 discharge; the Rust evaluator requires it for a Permit) — granting \
                 regardless would widen access; refusing (fail-closed)",
                duty_local
            ));
        }
    }
    let permission = format!("{}permission", ODRL_NS);
    let prohibition = format!("{}prohibition", ODRL_NS);
    let constraint = format!("{}constraint", ODRL_NS);
    let or_p = format!("{}or", ODRL_NS);
    let and_p = format!("{}and", ODRL_NS);
    let xone_p = format!("{}xone", ODRL_NS);
    for t in triples {
        let is_prohib = is_named(&t[1], &prohibition);
        if !is_prohib && !is_named(&t[1], &permission) {
            continue;
        }
        let rule = &t[2];
        // Reject a MULTI-VALUED rule attribute on EITHER rule kind. The N3
        // strata bind odrl:action/target/assignee as triple patterns, so a rule asserting
        // several distinct values matches a request agreeing with ANY of them, while the
        // Rust reference evaluator selects exactly ONE (`first_str`). A second value could
        // fire an N3 grant (or a prohibition match) the Rust path never selects — widening.
        // Refuse the whole call (fail-closed) rather than decide the rule from a subset of
        // its attribute values — the rule-attribute analogue of `unambiguous_operands`.
        for attr in ["action", "target", "assignee"] {
            let pred = format!("{}{}", ODRL_NS, attr);
            if distinct_objects(triples, rule, std::slice::from_ref(&pred)).len() > 1 {
                return Err(format!(
                    "rule with more than one distinct odrl:{} object is outside the N3 \
                     strata's scope (they bind the attribute as a triple pattern and match \
                     ANY asserted value, while the Rust evaluator selects exactly one) — a \
                     second value could widen an N3 grant or prohibition match; refusing \
                     (fail-closed)",
                    attr
                ));
            }
        }
        if is_prohib {
            for attr in ["action", "target", "assignee"] {
                let pred = format!("{}{}", ODRL_NS, attr);
                if objects_of(triples, rule, &pred).next().is_none() {
                    return Err(format!(
                        "prohibition without odrl:{} is outside the N3 strata's scope \
                         (they match prohibitions structurally on action/target/assignee, \
                         while the Rust evaluator treats the missing attribute as matching \
                         ANY request) — silently ignoring it would widen access; refusing \
                         (fail-closed)",
                        attr
                    ));
                }
            }
            let action_p = format!("{}action", ODRL_NS);
            let use_iri = format!("{}use", ODRL_NS);
            if objects_of(triples, rule, &action_p).any(|a| is_named(a, &use_iri)) {
                return Err(
                    "prohibition with the odrl:use umbrella action is outside the N3 \
                     strata's scope (they match actions by exact IRI; the Rust \
                     evaluator's use-umbrella denies any non-transfer action) — \
                     silently ignoring it would widen access; refusing (fail-closed)"
                        .to_owned(),
                );
            }
        }
        let mut lc_count = 0usize;
        for c in objects_of(triples, rule, &constraint) {
            let xone_subs: Vec<&Term> = objects_of(triples, c, &xone_p).collect();
            let has_xone = !xone_subs.is_empty();
            let subs: Vec<&Term> =
                objects_of(triples, c, &or_p).chain(objects_of(triples, c, &and_p)).collect();
            if has_xone || !subs.is_empty() {
                lc_count += 1;
                if lc_count > 1 {
                    return Err(
                        "rule with more than one logical constraint is outside the N3 \
                         strata's scope (they satisfy a rule on ANY satisfied logical \
                         constraint; the Rust evaluator requires ALL) — refusing \
                         (fail-closed)"
                            .to_owned(),
                    );
                }
            }
            // Operand-ARITY guard on BOTH rule kinds — the driver half of the
            // stratum-A0 fix. The strata key satisfaction on the constraint NODE, so a
            // node carrying several operand triples (or several combinators) is decided
            // from ONE cross-product combination. Refuse the whole call rather than
            // evaluate a subset of the operands.
            unambiguous_operands(triples, c)?;
            for sub in subs.iter().chain(xone_subs.iter()) {
                unambiguous_operands(triples, sub)?;
            }
            if !is_prohib {
                continue;
            }
            if has_xone {
                return Err(
                    "odrl:xone on a prohibition is outside the N3 strata's scope; the Rust \
                     evaluator may satisfy it, so silently ignoring it would drop the deny \
                     and widen access — refusing (fail-closed)"
                        .to_owned(),
                );
            }
            if subs.is_empty() {
                prohibition_atomic_supported(triples, c)?;
            } else {
                for sub in subs {
                    prohibition_atomic_supported(triples, sub)?;
                }
            }
        }
    }
    Ok(())
}

/// The DISTINCT objects `c` carries across `predicates`, in `triples` order.
fn distinct_objects<'a>(
    triples: &'a [[Term; 3]],
    c: &'a Term,
    predicates: &'a [String],
) -> Vec<&'a Term> {
    let mut seen: Vec<&'a Term> = Vec::new();
    for p in predicates {
        for o in objects_of(triples, c, p) {
            if !seen.contains(&o) {
                seen.push(o);
            }
        }
    }
    seen
}

/// Refuse (fail-closed) a constraint node whose operand or combinator positions are
/// AMBIGUOUS: more than one distinct `odrl:leftOperand`, `odrl:operator`, or
/// right-operand object (`odrl:rightOperand`/`odrl:rightOperandReference`), or more
/// than one distinct logical combinator (`odrl:and`/`odrl:or`/`odrl:xone`) on the same
/// node. — the driver half of the stratum-A0 fail-OPEN fix.
///
/// RDF puts no cardinality bound on a node's properties, and the strata key
/// satisfaction on the constraint NODE rather than on an individual operand triple. A
/// node with several operand triples is therefore matched as the CROSS PRODUCT of those
/// objects, and ANY ONE satisfiable combination marks the whole node satisfied — "some
/// operand is satisfied" where "every operand is satisfied" is required. Measured
/// consequence before this guard: a permission constrained by `recipient eq alice` AND
/// `dateTime lteq 2000-01-01` on one node GRANTED long after expiry, while the Rust
/// reference evaluator folded the ambiguous node into an unsatisfiable guard and denied.
///
/// `rules/odrl-a0.n3` suppresses satisfaction for these nodes inside the rules, which
/// closes the grant direction. It cannot close the DENY direction: suppressing an
/// ambiguous prohibition's satisfaction would drop its deny and widen access. So the
/// driver refuses the whole call — the only disposition that is fail-closed on both
/// sides. Both layers are load-bearing; neither subsumes the other.
fn unambiguous_operands(triples: &[[Term; 3]], c: &Term) -> Result<(), String> {
    let positions: [(&str, Vec<String>); 4] = [
        ("odrl:leftOperand", vec![format!("{}leftOperand", ODRL_NS)]),
        ("odrl:operator", vec![format!("{}operator", ODRL_NS)]),
        (
            "right-operand",
            vec![
                format!("{}rightOperand", ODRL_NS),
                format!("{}rightOperandReference", ODRL_NS),
            ],
        ),
        (
            "logical combinator",
            vec![
                format!("{}and", ODRL_NS),
                format!("{}or", ODRL_NS),
                format!("{}xone", ODRL_NS),
            ],
        ),
    ];
    for (label, predicates) in &positions {
        // A combinator legitimately takes SEVERAL operand objects (`odrl:and c1, c2`),
        // so what is ambiguous there is several distinct combinator PREDICATES, not
        // several objects of one.
        let ambiguous = if *label == "logical combinator" {
            predicates.iter().filter(|p| objects_of(triples, c, p).next().is_some()).count() > 1
        } else {
            distinct_objects(triples, c, predicates).len() > 1
        };
        if ambiguous {
            return Err(format!(
                "constraint node {} is AMBIGUOUS in its {} position (several distinct \
                 values on one node). The N3 strata key satisfaction on the constraint \
                 NODE, so such a node is matched as the cross product of its operands and \
                 is marked satisfied as soon as ANY ONE combination holds — while the Rust \
                 reference evaluator folds it into an unsatisfiable guard. Refusing \
                 (fail-closed) rather than deciding the node from a subset of its operands",
                c, label
            ));
        }
    }
    Ok(())
}

/// Whether one PROHIBITION atomic constraint is inside the stateless scope the N3
/// strata decide: `odrl:dateTime` under `lteq`/`gteq`, or `odrl:recipient` under
/// `eq`/`neq`. Anything else is refused — the Rust evaluator may satisfy it, and
/// a satisfied prohibition constraint the N3 side cannot see would silently drop
/// its deny (widening access).
///
/// This used to read only `.next()` of `odrl:leftOperand`/`odrl:operator` and
/// was therefore structurally BLIND to any further operand on the node: a constraint
/// carrying `recipient eq …` (in scope) *and* `purpose eq …` (out of scope) was waved
/// through on its first pair alone. It now inspects EVERY operand object and declines
/// unless the node carries exactly ONE complete, in-scope operand tuple — a constraint
/// whose operands it cannot fully evaluate is refused, never evaluated in part. The
/// exactly-one requirement is deliberately re-checked here rather than delegated to
/// [`unambiguous_operands`], so this predicate is sound on its own terms regardless of
/// the order the validator's guards run in.
fn prohibition_atomic_supported(triples: &[[Term; 3]], c: &Term) -> Result<(), String> {
    let left_preds = [format!("{}leftOperand", ODRL_NS)];
    let op_preds = [format!("{}operator", ODRL_NS)];
    let right_preds =
        [format!("{}rightOperand", ODRL_NS), format!("{}rightOperandReference", ODRL_NS)];
    let lefts = distinct_objects(triples, c, &left_preds);
    let ops = distinct_objects(triples, c, &op_preds);
    let rights = distinct_objects(triples, c, &right_preds);
    let single_tuple = lefts.len() == 1 && ops.len() == 1 && rights.len() == 1;
    let supported = single_tuple
        && ((is_named(lefts[0], &format!("{}dateTime", ODRL_NS))
            && (is_named(ops[0], &format!("{}lteq", ODRL_NS))
                || is_named(ops[0], &format!("{}gteq", ODRL_NS))))
            || (is_named(lefts[0], &format!("{}recipient", ODRL_NS))
                && (is_named(ops[0], &format!("{}eq", ODRL_NS))
                    || is_named(ops[0], &format!("{}neq", ODRL_NS)))));
    if supported {
        Ok(())
    } else {
        Err(format!(
            "prohibition constraint {} is outside the supported stateless scope \
             (exactly one operand tuple: dateTime lteq/gteq, or recipient eq/neq; \
             found {} leftOperand / {} operator / {} rightOperand objects): the Rust \
             evaluator may satisfy it, so silently ignoring it — or deciding it from a \
             subset of its operands — would drop the deny and widen access; refusing \
             (fail-closed)",
            c,
            lefts.len(),
            ops.len(),
            rights.len()
        ))
    }
}

const RDF_NIL_IRI: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";

fn validate_legacy_input_syntax(dict: &Dict, mut id: Id) -> Result<(), String> {
    loop {
        if is_inline(id) {
            return Ok(());
        }
        match dict.term_parts(id) {
            TermParts::Lit {
                lang: Some(lang), ..
            } if lang.contains("--") => {
                return Err(format!("invalid language tag '@{lang}'"));
            }
            TermParts::Triple([_, _, object]) => id = object,
            _ => return Ok(()),
        }
    }
}

// The former N3 fact reader interpreted rdf:nil as an unrepresentable first-class
// empty list. Keep that refusal, including inside triple terms, without text parsing.
fn validate_legacy_input_term(dict: &Dict, id: Id) -> Result<(), String> {
    let nil = |id| {
        !is_inline(id)
            && matches!(dict.term_parts(id),
        TermParts::Iri { prefix, suffix } if RDF_NIL_IRI.strip_prefix(prefix) == Some(suffix))
    };
    let mut current = id;
    let mut nested = false;
    loop {
        if is_inline(current) {
            return Ok(());
        }
        if nil(current) {
            return Err(if nested {
                "intern_facts: term ( ) inside a quoted triple has no dictionary representation"
            } else {
                "intern_facts: term ( ) has no dictionary representation"
            }
            .into());
        }
        match dict.term_parts(current) {
            TermParts::Triple([s, p, o]) => {
                if nil(s) {
                    return Err("intern_facts: quoted-triple subject ( ) is not an IRI or blank node (RDF 1.2 triple terms admit no other subject kind)".into());
                }
                if nil(p) {
                    return Err("intern_facts: quoted-triple predicate ( ) is not an IRI (RDF 1.2 triple terms admit no other predicate kind)".into());
                }
                current = o;
                nested = true;
            }
            _ => return Ok(()),
        }
    }
}

// Validate in the same action / target / party / time order as the former serializer.
fn request_iri<'a>(value: &'a str, what: &str) -> Result<oxrdf::NamedNodeRef<'a>, String> {
    oxrdf::NamedNodeRef::new(value).map_err(|e| {
        format!(
            "request {} {:?} is not a valid IRI ({}); refusing to serialize it \
             into N3 (fail-closed)",
            what, value, e
        )
    })
}

fn validate_request(req: &Request) -> Result<(), String> {
    request_iri(&req.action, "action")?;
    if let Some(target) = &req.target {
        request_iri(target, "target")?;
    }
    if let Some(party) = &req.party {
        request_iri(party, "party")?;
    }
    if let Some(v) = req.request_time() {
        let s = v.as_str();
        if !canonical_utc_datetime(s) {
            return Err(format!(
                "request time {:?} is outside the canonical UTC subset \
                 YYYY-MM-DDTHH:MM:SSZ the N3 strata compare correctly; refusing \
                 (fail-closed)",
                s
            ));
        }
    }
    Ok(())
}

fn intern_request(
    dict: &mut Dict,
    facts: &mut Vec<[Id; 3]>,
    req: &Request,
    ledger: &mut crate::budget::AuthLedger,
) -> Result<(), String> {
    let mut push = |predicate: &str, value: &str, datatype: Option<&str>| {
        if datatype.is_none() && value == RDF_NIL_IRI {
            return Err("intern_facts: term ( ) has no dictionary representation".into());
        }
        let object = match datatype {
            Some(datatype) => TermRef::Literal {
                value,
                datatype,
                lang: None,
            },
            None => TermRef::Iri(value),
        };
        for term in [TermRef::Iri(REQUEST_IRI), TermRef::Iri(predicate), object] {
            let bytes = match term {
                TermRef::Iri(value) => value.len(),
                TermRef::Literal {
                    value, datatype, ..
                } => value.len().saturating_add(datatype.len()),
                _ => unreachable!("request facts contain only IRIs and dateTime literals"),
            };
            ledger
                .core()
                .charge(Dim::Bytes, bytes)
                .map_err(|e| ledger.refusal(e, Dim::Bytes, "ODRL request"))?;
        }
        ledger.reserve(facts, 1, Dim::Facts)?;
        let object = match datatype {
            Some(datatype) => dict.intern_lit(value, datatype, None),
            None => dict.intern_iri(value),
        };
        facts.push([
            dict.intern_iri(REQUEST_IRI),
            dict.intern_iri(predicate),
            object,
        ]);
        Ok::<(), String>(())
    };
    push(
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
        "http://www.w3.org/ns/odrl/2/Request",
        None,
    )?;
    for (predicate, value) in [
        (
            "http://www.w3.org/ns/odrl/2/action",
            Some(req.action.as_str()),
        ),
        ("http://www.w3.org/ns/odrl/2/target", req.target.as_deref()),
        ("http://www.w3.org/ns/odrl/2/assignee", req.party.as_deref()),
    ] {
        if let Some(value) = value {
            push(predicate, value, None)?;
        }
    }
    if let Some(value) = req.request_time() {
        push(
            "http://www.w3.org/ns/odrl/2/dateTime",
            value.as_str(),
            Some(XSD_DATETIME_IRI),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const METERED_POLICY: &str = "@prefix o: <http://www.w3.org/ns/odrl/2/> . <urn:p> o:permission <urn:r> . <urn:r> o:action o:read; o:target <urn:t>; o:assignee <urn:alice> .";

    fn metered_request() -> Request {
        Request::new(format!("{ODRL_NS}read"))
            .on("urn:t")
            .by("urn:alice")
    }

    #[test]
    fn bridge_source_cap_precedes_the_only_turtle_parse() {
        let mut graph = Graph::load_str("<urn:old> <urn:p> <urn:o> .", "turtle").unwrap();
        let before = bridge_golden::graph_snapshot(&graph);
        let mut budget = crate::default_auth_budget();
        budget.max_input_bytes = 8;
        // Invalid Turtle makes post-parse charging observably the wrong refusal.
        SOURCE_PARSES.with(|count| count.set(0));
        let err = materialize_odrl_n3_with_budget(
            &mut graph,
            "this source is invalid Turtle and past the cap",
            &metered_request(),
            budget,
        )
        .unwrap_err();
        assert_eq!(
            crate::auth_allowance_refusal(&err),
            Some(crate::AuthAllowance::InputBytes),
            "{err}"
        );
        assert!(err.contains("the ODRL policy source"), "{err}");
        assert!(!err.contains("access-control document"), "{err}");
        SOURCE_PARSES.with(|count| assert_eq!(count.get(), 0, "refused source was parsed"));
        assert_eq!(bridge_golden::graph_snapshot(&graph), before);
    }

    #[test]
    fn source_bytes_do_not_consume_the_independent_term_byte_allowance() {
        let mut budget = crate::default_auth_budget();
        budget.max_input_bytes = 16 * 1024;
        let mut source = METERED_POLICY.to_owned();
        source.push_str("\n#");
        source.extend(std::iter::repeat_n(
            'x',
            budget.max_input_bytes - source.len(),
        ));
        assert_eq!(source.len(), budget.max_input_bytes);
        let result =
            materialize_odrl_n3_with_budget(&mut Graph::new(), &source, &metered_request(), budget);
        assert!(
            result.as_ref().is_ok_and(|out| out.granted),
            "source text consumed the term-byte allowance: {result:?}"
        );
    }

    #[test]
    fn policy_source_does_not_consume_term_or_fact_counters() {
        let source = "<urn:s> <urn:p> \"value\" . <urn:s> <urn:p> \"value\" .";
        let mut ledger = crate::budget::AuthLedger::new(crate::default_auth_budget());
        let graph = load_policy_metered(source, &mut ledger).unwrap();
        assert_eq!(graph.len(), 1);
        assert_eq!(ledger.core().spent(Dim::Facts), 0);
        assert_eq!(ledger.core().spent(Dim::Bytes), 0);
        assert_eq!(ledger.core().spent(Dim::SourceBytes), source.len());
    }

    #[test]
    fn policy_extraction_has_an_independent_input_allowance() {
        let source = format!(
            r#"{METERED_POLICY}
            <urn:r> <{ODRL_NS}constraint> [
                <{ODRL_NS}leftOperand> <{ODRL_NS}dateTime>;
                <{ODRL_NS}operator> <{ODRL_NS}lteq>;
                <{ODRL_NS}rightOperand> "2026-12-31T00:00:00Z"^^<{XSD_DATETIME_IRI}>
            ] . <urn:unused> <urn:p> {} ."#,
            "\"value\", ".repeat(1000) + "\"last\""
        );
        let request = metered_request().with(
            format!("{ODRL_NS}dateTime"),
            sparq_policy::Value::DateTime("2026-01-01T00:00:00Z".into()),
        );
        let mut budget = crate::default_auth_budget();
        budget.max_input_bytes = source.len();
        budget.max_input_facts = 5; // Request type, action, target, party and time.
        budget.max_document_bytes = 0;
        budget.max_input_term_bytes = 0;
        let mut graph = Graph::new();
        let result = materialize_odrl_n3_with_budget(&mut graph, &source, &request, budget).unwrap();
        let mut expected_graph = Graph::new();
        let expected = materialize_odrl_n3_with_budget(
            &mut expected_graph,
            &source,
            &request,
            crate::default_auth_budget(),
        )
        .unwrap();
        let parsed = sparq_policy::parse_policy_str(&source, "turtle").unwrap();
        assert!(sparq_policy::evaluate(&parsed, &request).allow);
        assert_eq!(format!("{result:?}"), format!("{expected:?}"));
        assert_eq!(
            bridge_golden::graph_snapshot(&graph),
            bridge_golden::graph_snapshot(&expected_graph)
        );
    }

    #[test]
    fn many_literal_policy_keeps_main_outcome() {
        let source = bridge_golden::many_literal_policy_source();
        let result = materialize_odrl_n3_with_budget(
            &mut Graph::new(),
            &source,
            &metered_request(),
            crate::default_auth_budget(),
        );
        assert!(result.as_ref().is_ok_and(|out| out.granted), "{result:?}");
    }

    #[test]
    fn policy_source_boundary_keeps_main_outcome_without_document_or_term_caps() {
        let mut source = bridge_golden::boundary_policy_source();
        let budget = crate::default_auth_budget();
        assert_eq!(source.len(), budget.max_input_bytes - 1);
        let mut graph = Graph::new();
        let result =
            materialize_odrl_n3_with_budget(&mut graph, &source, &metered_request(), budget);
        assert!(result.as_ref().is_ok_and(|out| out.granted), "{result:?}");
        let expected = materialize_odrl_n3_with_budget(
            &mut Graph::new(),
            METERED_POLICY,
            &metered_request(),
            budget,
        )
        .unwrap();
        assert_eq!(format!("{:?}", result.unwrap()), format!("{expected:?}"));
        let before = bridge_golden::graph_snapshot(&graph);
        source.push_str("  ");
        assert_eq!(source.len(), budget.max_input_bytes + 1);
        SOURCE_PARSES.with(|count| count.set(0));
        let error =
            materialize_odrl_n3_with_budget(&mut graph, &source, &metered_request(), budget)
                .unwrap_err();
        assert_eq!(
            crate::auth_allowance_refusal(&error),
            Some(crate::AuthAllowance::InputBytes)
        );
        SOURCE_PARSES.with(|count| assert_eq!(count.get(), 0));
        assert_eq!(bridge_golden::graph_snapshot(&graph), before);

        let mut budget = budget;
        budget.max_document_bytes = 0;
        budget.max_input_term_bytes = 0;
        let long_party = format!("urn:{}", "a".repeat(5000));
        let source = METERED_POLICY.replace("urn:alice", &long_party);
        let result = materialize_odrl_n3_with_budget(
            &mut Graph::new(),
            &source,
            &metered_request().by(long_party),
            budget,
        );
        assert!(result.as_ref().is_ok_and(|out| out.granted), "{result:?}");
    }

    #[test]
    fn bridge_policy_source_is_parsed_once() {
        SOURCE_PARSES.with(|count| count.set(0));
        let out = materialize_odrl_n3_with_budget(
            &mut Graph::new(),
            METERED_POLICY,
            &metered_request(),
            crate::default_auth_budget(),
        )
        .unwrap();
        assert!(out.granted);
        SOURCE_PARSES.with(|count| assert_eq!(count.get(), 1));
    }

    #[test]
    fn store_odrl_lane_honours_lowered_closure_limits() {
        let mut store = crate::PodStore::new(Graph::new());
        assert!(
            store
                .materialize_odrl_n3(METERED_POLICY, &metered_request())
                .unwrap()
                .granted
        );
        let before = bridge_golden::graph_snapshot(store.graph());
        let mut limits = store.auth_limits();
        limits.max_total_join_rows = 1;
        store.set_auth_limits(limits);
        let result = store.materialize_odrl_n3(METERED_POLICY, &metered_request());
        assert!(result.is_err(), "lowered store limits were ignored");
        let err = result.unwrap_err();
        assert_eq!(
            crate::auth_allowance_refusal(&err),
            Some(crate::AuthAllowance::TotalJoinRows),
            "{err}"
        );
        assert!(err.contains("max_total_join_rows"), "{err}");
        assert_eq!(bridge_golden::graph_snapshot(store.graph()), before);
    }

    #[test]
    fn request_facts_are_charged_before_dictionary_or_row_growth() {
        for (byte_cap, fact_cap, kind) in [
            (usize::MAX, 0, crate::AuthAllowance::InputFacts),
            (1, usize::MAX, crate::AuthAllowance::InputBytes),
        ] {
            let mut budget = crate::default_auth_budget();
            budget.max_input_bytes = byte_cap;
            budget.max_input_facts = fact_cap;
            let mut ledger = crate::budget::AuthLedger::new(budget);
            let mut dict = Dict::new();
            let mut facts = Vec::new();
            let result = intern_request(&mut dict, &mut facts, &metered_request(), &mut ledger);
            assert!(result.is_err());
            assert_eq!(
                crate::auth_allowance_refusal(&result.unwrap_err()),
                Some(kind)
            );
            assert!(facts.is_empty());
            assert_eq!(dict.len(), 0, "the refused row must precede interning");
        }
    }

    #[test]
    fn direct_input_interning_preserves_legacy_literal_terms() {
        let source = r#"@prefix x: <http://www.w3.org/2001/XMLSchema#> .
            <urn:s> <urn:p> "07"^^x:integer, "+0.50"^^x:decimal,
                "0"^^x:boolean, "1e0"^^x:double, "hello"@EN,
                "quote\"slash\\line\n", "2026-01-01T00:00:00Z"^^x:dateTime ."#;
        let graph = Graph::load_str(source, "turtle").unwrap();
        let triples = crate::loader::graph_triples(&graph);
        let text: String = triples
            .iter()
            .map(|t| format!("{} {} {} .\n", t[0], t[1], t[2]))
            .collect();
        let mut old_dict = Dict::new();
        let old = sparq_reason::n3::compiled::intern_facts(&mut old_dict, &text).unwrap();
        let scan = graph.store().scan(&[None, None, None]);
        let new = scan.rows.iter().map(|row| scan.to_spo(row)).collect();
        drop(scan);
        let new_dict = graph.into_dict();
        let terms = |dict: &Dict, facts: Vec<[Id; 3]>| {
            facts
                .into_iter()
                .map(|t| t.map(|id| dict.term(id).to_string()))
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(terms(&old_dict, old), terms(&new_dict, new));
    }

    #[test]
    fn empty_view_removal_clears_all_in_memory_slots() {
        let mut graph = Graph::new();
        let name = Term::NamedNode(NamedNode::new_unchecked(AUTH_GRAPH));
        graph.add_named(name.clone(), Graph::new()).unwrap();
        graph.add_named(name.clone(), Graph::new()).unwrap();
        install_triples(&mut graph, AUTH_GRAPH, Vec::new()).unwrap();
        assert!(graph.named_graph(&name).is_none());
        assert!(graph.named().is_empty());
    }
}

#[cfg(test)]
#[path = "../tests/support/odrl_bridge_golden.rs"]
mod bridge_golden;

//! sq-pbz04.5.5 (epic sq-pbz04.5) — the **W3C RIF Working Group test-suite
//! conformance arm**, Core dialect, driven end-to-end through the REAL path:
//! RIF/XML `import` → `validate` → `Document::entails`. Wired as a
//! crate-local `cargo test` + a pinned pass-count FLOOR that may only RISE
//! (registered in the central `scoreboard::SUITES` and guarded by
//! `tests/scoreboard_floors.rs`), mirroring the sibling `d-entail` lane in this crate.
//!
//! ## What this is (and what it is NOT)
//!
//! DISTINCT from the self-asserting `rif_core_suite.rs` **expressivity ratchet** (a
//! sparq-EXTENSION-labelled battery of hand-written axes over the `rif::Document`
//! model): THIS lane runs the ACTUAL **W3C RIF WG test cases** (the `Core_v1.22`
//! archive from `www.w3.org/2005/rules/test/repository/`), so it is tallied as a
//! STANDARDS-suite lane (`family = "W3C RIF"`) with an HONEST denominator — the
//! printed per-category **skip taxonomy IS the denominator's honesty**.
//!
//! We still do NOT claim the SPARQL **RIF entailment regime** (`sparql11/entailment`
//! `rif01..rif06` — a strictly larger integration through the SPARQL protocol with
//! externally-referenced rule documents); that stays a tracked, named out-of-scope
//! item exactly as `rif_core_suite.rs` frames it.
//!
//! ## Categories + the ONE subtle oracle rule (NET vacuity)
//!
//! The W3C manifest tags each test by TYPE (the archive encodes it by directory):
//! `PositiveEntailmentTest`, `NegativeEntailmentTest`, `PositiveSyntaxTest`,
//! `NegativeSyntaxTest`, `ImportRejectionTest`. The oracle:
//!
//! * **PositiveEntailmentTest** — PASS iff the premise imports+validates+closes AND
//!   it entails the conclusion. An un-importable premise is a
//!   named SKIP, never a fail (the importer's scope gap is not a wrong answer).
//! * **NegativeEntailmentTest** — the load-bearing rule: PASS **only** when the
//!   premise imported, validated AND closed successfully AND the (non-)conclusion is
//!   **not** entailed. A premise that failed to import (unsupported construct) is a
//!   **SKIP, NEVER a pass** — otherwise every unsupported feature would launder into
//!   a vacuous "not entailed". This is the NET vacuity rule; it is enforced here and
//!   directly TESTED (`net_vacuity_unimportable_premise_is_skip_not_pass`).
//! * **PositiveSyntaxTest** — the input SHOULD import; PASS iff it imports. An input
//!   using a construct outside the importer's supported subset is a SKIP (the
//!   importer under-accepts on that construct — a completeness gap, not a wrong
//!   answer), never a fail.
//! * **NegativeSyntaxTest / ImportRejectionTest** — the input SHOULD be rejected;
//!   PASS iff the importer rejects it FOR A REASON WITHIN THE SUPPORTED SUBSET (a
//!   genuine RIF-Core violation the importer models — e.g. an unsafe/non-range-
//!   restricted rule, an imported graph with a literal that RIF reserves). A rejection merely because the construct
//!   is unsupported is a SKIP, not a pass — the same vacuity guard as NET, applied to
//!   the syntax polarity: an unsupported-construct rejection must not launder into a
//!   spurious "correctly rejected".
//!
//! ### Named skip taxonomy (printed per run — incompleteness stays legible)
//!
//! `skip:non-core`, `skip:imports`, `skip:profile`, `skip:unsupported-builtin`,
//! `skip:condition-shape`, `skip:undecided`. Every import failure maps to exactly one,
//! derived from the `ImportError` variant, so the denominator's honesty is visible each run.
//!
//! ## Conclusion matching
//!
//! A conclusion file holds one condition: an atom, or an `<And>`, `<Or>` or `<Exists>`.
//! `rif::Document::entails` decides it, so literals match by value and variables of the
//! conclusion by any value. Where it has no answer (`None`), the case is
//! `skip:undecided` in either polarity, never a guessed pass.
//!
//! ## The HONEST current floor
//!
//! `RIF_WG_CORE_FLOOR` is the ACTUAL MEASURED pass count of the arm against the pinned
//! `Core_v1.22` archive, not an aspirational target. It is a MEASURED **5** — the arm
//! run against the FETCHED archive reports `TOTAL rif-wg-core 5 0 41` (5 pass, 0 fail,
//! 41 skip of 46: 18 `skip:condition-shape`, 19 `skip:imports`, 4
//! `skip:unsupported-builtin`). The 5 non-vacuous passes are:
//!
//! * **Positive Entailment** (3) — `Frames`, `Frame_slots_are_independent`,
//!   `Positional_Arguments`. Binary/unary positional atoms import (sq-n7y15) and
//!   multi-slot frames import (sq-jsgyn), so these premises now reach the closure and
//!   their ground conclusions are genuinely checked.
//! * **Positive Syntax** (1) — `Core_Safeness_2`. Inputs using constructs beyond
//!   arity-1/arity-2 positional atoms and multi-slot frames (arity-3+ atoms, local
//!   constants) still do not import and remain SKIPs.
//! * **Negative Syntax** (1) — `Core_NonSafeness`: its positional atoms import, and the
//!   range-restriction checker correctly detects the targeted violation
//!   (`UnboundHeadVar`/`UnboundBuiltinInput`) rather than vacuously rejecting via
//!   `UnrecognizedElement`. `ImportRejection` tests remain SKIPs (blanket
//!   import-refusal).
//!
//! sq-n7y15: floor raised 0 → 3. sq-jsgyn: multi-slot frame
//! import added, leaving the floor RISE-READY pending a re-run against the fetched
//! archive. #3469: that re-run was performed — floor raised 3 → the
//! MEASURED 5. Since then positional atoms of any arity, local constants, function calls
//! inside terms and conclusions with `<Or>` or `<Exists>` are read, so the next measured
//! run raises it. The files that a case imports are read from its directory, rules as well
//! as RDF graphs; graphs under datatypes (D) or OWL are what is left. The
//! honest denominator with a legible skip taxonomy is more informative than an inflated
//! count from vacuous rejections.
//!
//! ## Feature gating (both states) + fixtures
//!
//! The whole lane is behind this crate's opt-in `rif-wg-core` feature (forwards to
//! `sparq-reason/rif-xml`, i.e. the RIF/XML importer + `rif-core` model). With the feature OFF this
//! file compiles to a single self-SKIP `#[test]` — no RIF/XML importer links, the
//! lean-core posture, so the default + `--workspace` builds are byte-for-byte
//! unchanged. The `Core_v1.22` archive is FETCHED (not vendored — no redistribution
//! license; see `scripts/fetch-inference-suites.sh`) into the gitignored
//! `tests/w3c/rif-core/`; when absent the runner SKIPS so a fresh offline checkout
//! stays green. `RIF_WG_CORE_FLOOR` is read TEXTUALLY by `tests/scoreboard_floors.rs`,
//! so the central scoreboard's mirrored value can never silently drift.

// When the lane feature is OFF the runner is a single self-SKIP test so the
// default + `--workspace` builds neither link the RIF/XML importer nor go red on a
// fresh checkout. (cfg gate, not a runtime branch — zero RIF code compiles in the
// default state, the lean-core invariant.)
#[cfg(not(feature = "rif-wg-core"))]
#[test]
fn rif_wg_core_suite_skipped_without_feature() {
    eprintln!(
        "SKIP: the W3C RIF WG Core conformance lane is OFF — build with \
         `--features rif-wg-core` (and run scripts/fetch-inference-suites.sh) to run it."
    );
}

#[cfg(feature = "rif-wg-core")]
mod gated {
    use sparq_reason::rif::{Combination, GraphError};
    use sparq_reason::rif_xml::{self, ImportError};
    use std::path::PathBuf;

    /// The W3C RIF WG Core pass FLOOR (the RATCHET). The ACTUAL MEASURED pass count at
    /// the pinned `Core_v1.22` archive — NOT an aspirational target. MIRRORED in the
    /// central scoreboard (`scoreboard::SUITES`) and read TEXTUALLY by the guard test
    /// `tests/scoreboard_floors.rs`. It may only RISE — never lower it (raise as the
    /// RIF/XML importer's Core coverage grows and real W3C tests graduate from SKIP to
    /// PASS). A STANDARDS-suite result (family "W3C RIF"), NOT a self-asserting
    /// expressivity ratchet. sq-pbz04.5.5
    // sq-n7y15: raised from 0 to 3 by positional-Atom import.
    // sq-jsgyn: multi-slot frame import added, leaving the floor rise-ready
    // pending a re-measure against the (non-vendored) fetched archive.
    // #3469: re-measured. With the archive fetched via
    // scripts/fetch-inference-suites.sh and the lane run with `--features rif-wg-core`,
    // BOTH this lane and bench/rif/run.sh report 5 passes, 0 fails, 41 skips of 46 —
    // so the floor rises 3 -> the MEASURED 5. The 5 are PositiveEntailment {Frames,
    // Frame_slots_are_independent, Positional_Arguments}, PositiveSyntax Core_Safeness_2
    // and NegativeSyntax Core_NonSafeness. Rise-only: update only to a measured result.
    pub const RIF_WG_CORE_FLOOR: usize = 5;

    /// The pinned archive version (mirrors `scripts/fetch-inference-suites.sh`).
    const CORE_VERSION: &str = "Core_v1.22";

    // ----------------------------------------------------------------- fixtures

    fn rif_core_root() -> PathBuf {
        // CARGO_MANIFEST_DIR is crates/sparq-conformance; the archive is extracted at
        // the workspace-root `tests/w3c/rif-core/Core_v1.22/Approved/…` by
        // scripts/fetch-inference-suites.sh.
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/w3c/rif-core")
            .join(CORE_VERSION)
            .join("Approved")
    }

    // ---------------------------------------------------------------- oracle types

    /// The W3C RIF test-case types (the archive encodes each by directory name).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum TestKind {
        PositiveEntailment,
        NegativeEntailment,
        PositiveSyntax,
        NegativeSyntax,
        ImportRejection,
    }

    impl TestKind {
        fn dir(self) -> &'static str {
            match self {
                TestKind::PositiveEntailment => "PositiveEntailmentTest",
                TestKind::NegativeEntailment => "NegativeEntailmentTest",
                TestKind::PositiveSyntax => "PositiveSyntaxTest",
                TestKind::NegativeSyntax => "NegativeSyntaxTest",
                TestKind::ImportRejection => "ImportRejectionTest",
            }
        }
        const ALL: &'static [TestKind] = &[
            TestKind::PositiveEntailment,
            TestKind::NegativeEntailment,
            TestKind::PositiveSyntax,
            TestKind::NegativeSyntax,
            TestKind::ImportRejection,
        ];
    }

    /// The per-test verdict. `Skip` carries the NAMED taxonomy bucket; a `Fail` is a
    /// genuine wrong answer within the supported subset (which reds the lane).
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Outcome {
        Pass,
        /// A named skip — the importer under-accepts / under-models this construct, or
        /// the answer is not known. NEVER a pass.
        Skip(&'static str),
        /// A genuine wrong answer on the supported subset (reds the lane).
        Fail(String),
    }

    /// Map an `ImportError` to the named skip taxonomy bucket (the denominator's
    /// honesty). Every un-importable premise/input lands in exactly one bucket, printed
    /// per run.
    ///
    /// Note: `InconsistentImport` is listed here for completeness (it would only reach
    /// this path as a premise failure in a PositiveEntailmentTest or the skip branch of
    /// a NegativeSyntaxTest), but for ImportRejectionTest it is instead handled as a
    /// GENUINE detection in `run_negative_syntax` → `Outcome::Pass`, not a skip.
    fn skip_bucket(e: &ImportError) -> &'static str {
        match e {
            ImportError::ImportDirective { .. } => "skip:imports",
            // sq-wbql1: InconsistentImport is a genuine detection; when it
            // reaches the skip path (e.g. as an un-importable premise in a positive test)
            // it lands in the "skip:imports" bucket — same family as ImportDirective, since
            // both arise from the <Import> directive path.
            ImportError::InconsistentImport { .. } => "skip:imports",
            // An RDF graph that cannot be used: absent, malformed, or with a literal that RIF
            // reserves.
            ImportError::MalformedGraph { .. } | ImportError::Graph { .. } => "skip:imports",
            // An RDF graph under datatypes (D) or OWL, which the importer does not implement.
            ImportError::UnsupportedProfile { .. } => "skip:profile",
            ImportError::NonCoreElement { .. } => "skip:non-core",
            ImportError::UnknownExternal { .. } => "skip:unsupported-builtin",
            // A named-arg uniterm, an unrecognized element, or a validation failure
            // that is NOT a modelled Core violation are all "the condition/rule shape is
            // outside what the importer models" — the condition-shape bucket.
            ImportError::NamedArgUniterm { .. }
            | ImportError::UnrecognizedElement { .. }
            | ImportError::MalformedXml(_)
            | ImportError::UndeclaredVariable { .. }
            | ImportError::TwoContexts { .. }
            | ImportError::ValidationFailed(_) => "skip:condition-shape",
        }
    }

    // ------------------------------------------------------- entity pre-resolution

    /// Resolve the DTD **internal-subset** `<!ENTITY name "value">` declarations that
    /// every W3C RIF/XML test file uses (`&rif;`, `&xs;`, `&rdf;`), then strip the
    /// `<!DOCTYPE …>` block. This is a SOUND, self-contained pre-pass — the entities
    /// are declared IN the document's own internal subset (no external DTD, no network),
    /// so substituting them is a faithful part of "reading the W3C RIF/XML file". The
    /// `rif_xml::import` entity resolver only handles the five predefined XML entities
    /// (it fail-closes on any other general entity), so without this pre-pass every
    /// real W3C file would be rejected at the entity step before its structure is ever
    /// seen — masking the true (structural) skip taxonomy. std-only string work.
    fn resolve_internal_entities(src: &str) -> String {
        let mut entities: Vec<(String, String)> = Vec::new();
        for chunk in src.split("<!ENTITY").skip(1) {
            let decl_end = chunk.find('>').unwrap_or(chunk.len());
            let decl = chunk[..decl_end].trim();
            let mut it = decl.splitn(2, char::is_whitespace);
            let name = it.next().unwrap_or("").trim().to_string();
            let value = it
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string();
            if !name.is_empty() {
                entities.push((name, value));
            }
        }
        let mut out = src.to_string();
        // Strip the whole DOCTYPE internal-subset block (or a bare `<!DOCTYPE …>`).
        if let Some(start) = out.find("<!DOCTYPE") {
            if let Some(rel) = out[start..].find("]>") {
                out.replace_range(start..start + rel + 2, "");
            } else if let Some(rel) = out[start..].find('>') {
                out.replace_range(start..start + rel + 1, "");
            }
        }
        for (name, value) in &entities {
            out = out.replace(&format!("&{};", name), value);
        }
        out
    }

    /// Read a `.rif` file and pre-resolve its internal-subset entities. `None` if the
    /// file is absent (some tests have no such document, e.g. a NegativeSyntaxTest has
    /// only an `-input.rif`).
    fn read_rif(dir: &std::path::Path, name: &str) -> Option<String> {
        let raw = std::fs::read_to_string(dir.join(name)).ok()?;
        Some(resolve_internal_entities(&raw))
    }

    /// The `<id>-<suffix>.rif` file name for a test whose directory is `id`.
    fn rif_name(id: &str, suffix: &str) -> String {
        format!("{}-{}.rif", id, suffix)
    }

    // ----------------------------------------------------------- per-test drivers

    /// The document at `location`, from the directory of the test that imports it.
    ///
    /// The archive names the files `<id>-import<NNN>.<extension>`. Most locations end in such a
    /// name, some without the extension. Others are IRIs of their own, such as
    /// `http://example.org/mygraph`: then the file is known only if the test has just one.
    fn imported(dir: &std::path::Path, location: &str) -> Option<Vec<u8>> {
        let wanted = std::path::Path::new(location.rsplit(['/', '#']).next()?);
        let files = std::fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path());
        let imports: Vec<PathBuf> = files
            .filter(|file| {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                name.rsplit_once("-import").is_some_and(|(_, n)| n.starts_with(|c: char| c.is_ascii_digit()))
            })
            .collect();
        let named = |f: &&PathBuf| f.file_name() == Some(wanted.as_os_str()) || f.file_stem() == Some(wanted.as_os_str());
        let file = match imports.as_slice() {
            [only] => only,
            all => all.iter().find(named)?,
        };
        let text = std::fs::read_to_string(file).ok()?;
        Some(resolve_internal_entities(&text).into_bytes())
    }

    /// Import a premise/input document with everything that it imports.
    fn import_from(dir: &std::path::Path, src: &str) -> Result<Combination, ImportError> {
        rif_xml::import_with_closure(src.as_bytes(), |location| imported(dir, location))
    }

    /// Import a premise/input document, returning the validated rules and graphs OR the named
    /// skip bucket for the `ImportError`.
    fn import_or_skip(dir: &std::path::Path, src: &str) -> Result<Combination, &'static str> {
        import_from(dir, src).map_err(|e| skip_bucket(&e))
    }

    /// Drive a (Positive|Negative)EntailmentTest. The NET vacuity rule lives here: a
    /// premise that cannot be read, or a question whose answer is not known, is a SKIP,
    /// never a (vacuous) pass.
    fn run_entailment(kind: TestKind, dir: &std::path::Path, id: &str) -> Outcome {
        let positive = kind == TestKind::PositiveEntailment;
        let asked = if positive { "conclusion" } else { "nonconclusion" };
        let (Some(premise), Some(condition)) =
            (read_rif(dir, &rif_name(id, "premise")), read_rif(dir, &rif_name(id, asked)))
        else {
            return Outcome::Skip("skip:condition-shape");
        };
        let premise = match import_or_skip(dir, &premise) {
            Ok(premise) => premise,
            // NET VACUITY: an un-importable premise NEVER passes, in EITHER polarity.
            Err(bucket) => return Outcome::Skip(bucket),
        };
        let condition = match rif_xml::import_condition(condition.as_bytes()) {
            Ok(condition) => condition,
            Err(e) => return Outcome::Skip(skip_bucket(&e)),
        };
        match premise.entails(&condition) {
            Ok(Some(entailed)) if entailed == positive => Outcome::Pass,
            Ok(Some(true)) => Outcome::Fail(format!("{}: the non-conclusion is entailed", id)),
            Ok(Some(false)) => Outcome::Fail(format!("{}: the conclusion is not entailed", id)),
            Ok(None) => Outcome::Skip("skip:undecided"),
            Err(_) => Outcome::Skip("skip:condition-shape"),
        }
    }

    /// Drive a PositiveSyntaxTest: the input SHOULD import. PASS iff it imports; an
    /// out-of-subset construct is a SKIP (importer completeness gap, not a wrong
    /// answer).
    fn run_positive_syntax(dir: &std::path::Path, id: &str) -> Outcome {
        let src = match read_rif(dir, &rif_name(id, "input")) {
            Some(s) => s,
            None => return Outcome::Skip("skip:condition-shape"),
        };
        match import_or_skip(dir, &src) {
            Ok(_) => Outcome::Pass,
            Err(bucket) => Outcome::Skip(bucket),
        }
    }

    /// Drive a NegativeSyntaxTest / ImportRejectionTest: the input SHOULD be rejected.
    /// PASS iff the importer rejects it because it GENUINELY DETECTED the specific Core
    /// violation the test targets — NOT merely because the input happens to use a
    /// construct the importer does not support (or an import it blanket-refuses). This
    /// is the syntax/import-polarity analogue of the NET vacuity rule.
    ///
    /// The genuinely-modelled, non-vacuous rejections are:
    /// - A `ValidationFailed` carrying a RIF-Core SAFETY / syntactic violation the
    ///   checker DETECTS: `UnboundHeadVar`, `UnboundBodyVar`, `UnboundBuiltinInput`,
    ///   `BadBuiltinArity`, `BuiltinInHead`, `EqualInConclusion`, `PredicateAsTerm`
    ///   (`is_genuine_core_violation`). A
    ///   `NegativeSyntaxTest` (e.g. `Core_NonSafeness`) targets exactly a
    ///   range-restriction violation, so detecting it is a genuine pass.
    /// - An `UndeclaredVariable`: RIF has no formula with a free variable.
    /// - `TwoContexts`: one constant names a predicate and is an individual.
    /// - sq-wbql1: An `InconsistentImport` — the imports-closure
    ///   consistency check detected the specific invalidity the ImportRejectionTest
    ///   targets (a non-Core profile, or combined rules that fail validation). This is
    ///   a NON-VACUOUS detection: the importer examined the import and found it
    ///   incompatible, rather than blanket-refusing any `<Import>`.
    /// - A `GraphError::ReservedDatatype`: an imported RDF graph has a literal of type
    ///   `rif:iri` or `rdf:PlainLiteral`, which RIF-RDF forbids.
    ///
    /// Every OTHER rejection is VACUOUS and is a named SKIP, never a pass:
    ///
    /// * `UnrecognizedElement` / `UnknownExternal` / `NamedArgUniterm` — rejected only
    ///   because the construct (an unsupported builtin, …) is
    ///   outside the importer's supported subset; it would reject a VALID such document
    ///   too, so the rejection does not demonstrate detecting the targeted violation.
    /// * `ImportDirective` (an `ImportRejectionTest`) — the imported document was not found,
    ///   so nothing was checked. → `skip:imports`.
    /// * `UnsupportedProfile` — a graph under datatypes or OWL is refused whether it is valid
    ///   or not. → `skip:profile`.
    /// * `ValidationFailed(DistinctGroundEqual | RelationName | ReservedIri | Nonmonotonic)`
    ///   — these are NOT violation-detections but UNSUPPORTED-CAPABILITY fail-closes: they
    ///   refuse valid RIF-Core documents too (an equality with a literal of an unknown
    ///   datatype, an IRI that the closure keeps for itself). Counting them would launder
    ///   an unsupported-capability rejection, exactly the vacuity this guard forbids
    ///   (sq-pbz04.5.5 review Finding 2). → the named condition-shape skip.
    fn run_negative_syntax(kind: TestKind, dir: &std::path::Path, id: &str) -> Outcome {
        let src = match read_rif(dir, &rif_name(id, "input")) {
            Some(s) => s,
            None => return Outcome::Skip("skip:condition-shape"),
        };
        match import_from(dir, &src) {
            // The importer ACCEPTED an input that SHOULD be rejected → genuine wrong
            // answer on the supported subset (reds the lane).
            Ok(_) => Outcome::Fail(format!("{}: importer ACCEPTED a should-reject input", id)),
            Err(e) => {
                // A genuine (non-vacuous) rejection = either:
                // (a) A ValidationFailed carrying a Core violation the checker DETECTS
                //     (safety / syntactic) — NOT an unsupported-capability fail-close and
                //     NOT an unsupported-construct rejection.
                // (b) sq-wbql1: An InconsistentImport — the imports-closure
                //     consistency check detected the specific invalidity the test targets
                //     (a non-Core profile, or combined rules failing validation). This is a
                //     NON-VACUOUS detection: the importer examined the import content, not
                //     merely blanket-refused any <Import>.
                // Applies to BOTH reject kinds: an ImportRejectionTest whose payload ALSO
                // violates safety would be a genuine detection via (a); one with a non-Core
                // profile is a genuine detection via (b).
                let genuinely_modelled = match &e {
                    ImportError::ValidationFailed(re) => is_genuine_core_violation(re),
                    // sq-wbql1: InconsistentImport is a genuine detection.
                    ImportError::InconsistentImport { .. } => true,
                    ImportError::UndeclaredVariable { .. } | ImportError::TwoContexts { .. } => true,
                    ImportError::Graph { error: GraphError::ReservedDatatype { .. }, .. } => true,
                    _ => false,
                };
                let _ = kind; // both reject kinds share the same non-vacuous criterion
                if genuinely_modelled {
                    Outcome::Pass
                } else {
                    // Rejected only because the construct is unsupported / an import was not
                    // found / a capability is unsupported — VACUOUS. Bucket by
                    // the actual error so the taxonomy stays honest.
                    Outcome::Skip(skip_bucket(&e))
                }
            }
        }
    }

    /// Is `re` a RIF-Core violation the checker GENUINELY DETECTS (a safety /
    /// range-restriction / syntactic-restriction violation) — as opposed to an
    /// UNSUPPORTED-CAPABILITY fail-close (such as `DistinctGroundEqual`) that
    /// rejects a document the checker simply cannot yet handle? Only the former is a
    /// non-vacuous "correctly rejected" for a NegativeSyntax / ImportRejection test.
    /// EXPLICIT (not a catch-all) so a NEW `RifError` variant cannot silently be treated
    /// as a genuine detection. (sq-pbz04.5.5 review Finding 2.)
    fn is_genuine_core_violation(re: &sparq_reason::rif::RifError) -> bool {
        use sparq_reason::rif::RifError::*;
        match re {
            // Genuine detections of a modelled Core violation.
            UnboundHeadVar { .. }
            | UnboundBodyVar { .. }
            | UnboundBuiltinInput { .. }
            | PredicateAsTerm { .. }
            | BadBuiltinArity { .. }
            | BuiltinInHead { .. }
            | EqualInConclusion => true,
            // Unsupported-capability fail-closes — NOT a detection of the targeted
            // violation (they reject VALID Core / are defensive guards). Vacuous → skip.
            DistinctGroundEqual { .. }
            | RelationName { .. }
            | ReservedIri { .. }
            | Nonmonotonic { .. } => false,
        }
    }

    /// Enumerate every `Approved/<TestType>/<id>/` directory for a kind.
    fn tests_of_kind(kind: TestKind) -> Vec<(String, PathBuf)> {
        let base = rif_core_root().join(kind.dir());
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&base) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if let Some(id) = p.file_name().and_then(|s| s.to_str()) {
                        out.push((id.to_string(), p.clone()));
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn run_one(kind: TestKind, dir: &std::path::Path, id: &str) -> Outcome {
        match kind {
            TestKind::PositiveEntailment | TestKind::NegativeEntailment => {
                run_entailment(kind, dir, id)
            }
            TestKind::PositiveSyntax => run_positive_syntax(dir, id),
            TestKind::NegativeSyntax | TestKind::ImportRejection => {
                run_negative_syntax(kind, dir, id)
            }
        }
    }

    // ----------------------------------------------------------------- the lane

    #[test]
    fn rif_wg_core_ratchet() {
        let root = rif_core_root();
        if !root.exists() {
            eprintln!(
                "SKIP: W3C RIF WG Core archive not present under {} — run \
                 scripts/fetch-inference-suites.sh",
                root.display()
            );
            return;
        }

        let mut pass = 0usize;
        let mut fails: Vec<String> = Vec::new();
        // Named skip taxonomy tally (the denominator's honesty).
        let mut skips: std::collections::BTreeMap<&'static str, usize> =
            std::collections::BTreeMap::new();
        let mut total = 0usize;

        for &kind in TestKind::ALL {
            for (id, dir) in tests_of_kind(kind) {
                total += 1;
                match run_one(kind, &dir, &id) {
                    Outcome::Pass => pass += 1,
                    Outcome::Skip(bucket) => *skips.entry(bucket).or_default() += 1,
                    Outcome::Fail(why) => fails.push(why),
                }
            }
        }

        if total == 0 {
            eprintln!(
                "SKIP: W3C RIF WG Core archive present at {} but empty — re-run \
                 scripts/fetch-inference-suites.sh",
                root.display()
            );
            return;
        }

        // The CI ratchet greps this exact `TOTAL rif-wg-core` line (pass count
        // in field $3), mirroring the D-entailment lane's `TOTAL <cat>` shape. Positional
        // `println!` args (not inline `{pass}`) per the CodeQL `rust/unused-variable`
        // false-positive guard in the shared agent contract.
        println!(
            "\nW3C RIF WG Core conformance (pinned {} archive)",
            CORE_VERSION
        );
        let skip_total: usize = skips.values().sum();
        println!(
            "TOTAL rif-wg-core {} {} {} (floor {})",
            pass,
            fails.len(),
            skip_total,
            RIF_WG_CORE_FLOOR
        );
        println!(
            "skip taxonomy (the honest denominator, {} of {} tests):",
            skip_total, total
        );
        for (bucket, n) in &skips {
            println!("  {} {}", n, bucket);
        }
        if !fails.is_empty() {
            println!("RIF WG Core FAILS (genuine wrong answers on the supported subset):");
            for f in &fails {
                println!("  - {}", f);
            }
        }

        assert!(
            fails.is_empty(),
            "RIF WG Core lane has genuine wrong answers on the supported subset: {:?}",
            fails
        );
        // `pass >= RIF_WG_CORE_FLOOR` is the RATCHET check (the floor may only
        // RISE). #3469: with the floor at the MEASURED 5 the comparison is
        // no longer trivially true against the `usize` minimum, so the former
        // `#[allow(clippy::absurd_extreme_comparisons)]` is gone — the check now bites
        // for real.
        assert!(
            pass >= RIF_WG_CORE_FLOOR,
            "RIF WG Core pass count {} regressed below the ratchet floor {}",
            pass,
            RIF_WG_CORE_FLOOR
        );
    }

    // ------------------------------------------------------------- oracle unit tests
    //
    // These pin the load-bearing oracle rules WITHOUT the fetched fixtures (so they run
    // offline, feature-ON), driving the SAME real functions the lane uses.

    /// NET VACUITY (the one subtle oracle rule): an un-importable premise yields a SKIP,
    /// NEVER a pass — otherwise an unsupported construct laundered into a vacuous
    /// "not entailed". This drives the REAL `run_entailment` over a synthetic test
    /// directory whose premise is a genuinely-unsupported RIF/XML construct (an `Import`
    /// directive) and asserts the outcome is a Skip bucket, not Pass.
    #[test]
    fn net_vacuity_unimportable_premise_is_skip_not_pass() {
        let tmp = std::env::temp_dir().join(format!(
            "rif_wg_net_vacuity_{}_{}",
            std::process::id(),
            "neg"
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // A premise the importer genuinely CANNOT import: an Import directive
        // (fail-closed → ImportError::ImportDirective → skip:imports). This is exactly
        // the vacuity trap — with no NET guard the "closure" would be empty and the
        // non-conclusion trivially not-entailed → a FALSE pass.
        let premise = r#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import><location>http://example.org/ext</location></Import></directive>
  <payload><Group></Group></payload>
</Document>"#;
        // A well-formed ground non-conclusion (would be "not entailed" against an empty
        // closure — the vacuous pass we must PREVENT).
        let nonconcl = r#"<Frame xmlns="http://www.w3.org/2007/rif#">
  <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/b</Const></slot>
</Frame>"#;
        std::fs::write(tmp.join(rif_name("neg", "premise")), premise).unwrap();
        std::fs::write(tmp.join(rif_name("neg", "nonconclusion")), nonconcl).unwrap();

        let outcome = run_entailment(TestKind::NegativeEntailment, &tmp, "neg");
        let _ = std::fs::remove_dir_all(&tmp);

        // MUST be a skip (never a pass) — the NET vacuity rule.
        assert!(
            matches!(outcome, Outcome::Skip(_)),
            "NET with an un-importable premise MUST be a SKIP (vacuity rule), got {:?}",
            outcome
        );
        assert_ne!(
            outcome,
            Outcome::Pass,
            "an un-importable NET premise must NEVER be a (vacuous) pass"
        );
    }

    /// Mutation check for the NET vacuity guard: a NET whose premise DOES import but
    /// whose non-conclusion IS entailed must FAIL (a real regression), and one whose
    /// non-conclusion is NOT entailed must PASS — so the guard is non-vacuous (it
    /// distinguishes a genuine not-entailed from a genuine entailed).
    #[test]
    fn net_genuine_entailed_nonconclusion_fails() {
        let tmp = std::env::temp_dir().join(format!("rif_wg_net_genuine_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // An IMPORTABLE premise: a single-slot ground frame fact (in the supported
        // subset), plus a rule deriving a second frame.
        let premise = r#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group>
    <sentence><Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/b</Const></slot>
    </Frame></sentence>
  </Group></payload>
</Document>"#;
        // A non-conclusion that IS in the premise → entailed → a NET here must FAIL.
        let nonconcl = r#"<Frame xmlns="http://www.w3.org/2007/rif#">
  <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/b</Const></slot>
</Frame>"#;
        std::fs::write(tmp.join(rif_name("g", "premise")), premise).unwrap();
        std::fs::write(tmp.join(rif_name("g", "nonconclusion")), nonconcl).unwrap();
        let entailed_outcome = run_entailment(TestKind::NegativeEntailment, &tmp, "g");
        // Same premise, a non-conclusion NOT entailed → PASS.
        let nonconcl_absent = r#"<Frame xmlns="http://www.w3.org/2007/rif#">
  <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/z</Const></slot>
</Frame>"#;
        std::fs::write(tmp.join(rif_name("g", "nonconclusion")), nonconcl_absent).unwrap();
        let absent_outcome = run_entailment(TestKind::NegativeEntailment, &tmp, "g");
        let _ = std::fs::remove_dir_all(&tmp);

        // The guard is NON-VACUOUS: it distinguishes entailed (Fail) from not-entailed (Pass).
        assert!(
            matches!(entailed_outcome, Outcome::Fail(_)),
            "a NET whose non-conclusion IS entailed must FAIL, got {:?}",
            entailed_outcome
        );
        assert_eq!(
            absent_outcome,
            Outcome::Pass,
            "a NET whose non-conclusion is NOT entailed (premise imported+closed) must PASS"
        );
    }

    /// A PositiveEntailmentTest whose premise imports and whose conclusion is entailed
    /// PASSES — the positive end-to-end path over the REAL import→closure→oracle,
    /// including the VALUE-AWARE numeric object comparison (`"2"^^integer` in the closure
    /// satisfies a `"2.0"^^decimal` conclusion object).
    #[test]
    fn positive_entailment_value_aware_numeric_conclusion_passes() {
        let tmp = std::env::temp_dir().join(format!("rif_wg_pe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Premise: a ground frame fact whose object is "2"^^xsd:integer.
        let premise = r#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group>
    <sentence><Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/n</Const><Const type="http://www.w3.org/2001/XMLSchema#integer">2</Const></slot>
    </Frame></sentence>
  </Group></payload>
</Document>"#;
        // Conclusion: a BARE `<Frame>` root (the real W3C conclusion-file shape — NOT a
        // `<Document>`), the SAME frame but object "2.0"^^xsd:decimal — a DIFFERENT
        // lexical form + datatype, value-equal. This exercises `import_condition` (a
        // bare root). A lexical comparator would false-negative; the
        // value-aware numeric compare must PASS.
        let conclusion = r#"<Frame xmlns="http://www.w3.org/2007/rif#">
  <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/n</Const><Const type="http://www.w3.org/2001/XMLSchema#decimal">2.0</Const></slot>
</Frame>"#;
        std::fs::write(tmp.join(rif_name("pe", "premise")), premise).unwrap();
        std::fs::write(tmp.join(rif_name("pe", "conclusion")), conclusion).unwrap();
        let outcome = run_entailment(TestKind::PositiveEntailment, &tmp, "pe");
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(
            outcome,
            Outcome::Pass,
            "a value-equal numeric conclusion (\"2.0\"^^decimal vs derived \"2\"^^integer) must PASS"
        );
    }

    /// The named skip taxonomy maps each `ImportError` variant to its documented bucket
    /// (the printed denominator's honesty). Pins the mapping so a new variant cannot
    /// silently fall into the wrong bucket.
    #[test]
    fn skip_taxonomy_buckets_are_named() {
        use sparq_reason::rif::RifError;
        assert_eq!(
            skip_bucket(&ImportError::ImportDirective {
                location: String::new()
            }),
            "skip:imports"
        );
        // sq-wbql1: InconsistentImport lands in "skip:imports" when it
        // reaches the skip path (e.g. as a premise in a positive test). In a reject-kind
        // test it is a genuine detection → Outcome::Pass, not skip.
        assert_eq!(
            skip_bucket(&ImportError::InconsistentImport {
                location: "http://ex/rules".into(),
                reason: "non-Core profile".into()
            }),
            "skip:imports"
        );
        assert_eq!(
            skip_bucket(&ImportError::UnsupportedProfile { location: "http://ex/graph".into() }),
            "skip:profile"
        );
        let reserved = GraphError::ReservedDatatype { literal: "\"a\"^^rif:iri".into() };
        for unusable in [
            ImportError::Graph { location: "http://ex/graph".into(), error: reserved },
            ImportError::MalformedGraph { location: "http://ex/graph".into(), reason: "y".into() },
        ] {
            assert_eq!(skip_bucket(&unusable), "skip:imports");
        }
        assert_eq!(
            skip_bucket(&ImportError::NonCoreElement {
                element: "x".into(),
                reason: "y".into()
            }),
            "skip:non-core"
        );
        assert_eq!(
            skip_bucket(&ImportError::UnknownExternal { iri: "z".into() }),
            "skip:unsupported-builtin"
        );
        assert_eq!(
            skip_bucket(&ImportError::UnrecognizedElement { tag: "Atom".into() }),
            "skip:condition-shape"
        );
        assert_eq!(
            skip_bucket(&ImportError::MalformedXml("dup slot".into())),
            "skip:condition-shape"
        );
        // A validation failure (a modelled Core violation) buckets as condition-shape
        // when it reaches the skip path (the reject-kind drivers treat it as a modelled
        // pass instead — see run_negative_syntax).
        assert_eq!(
            skip_bucket(&ImportError::ValidationFailed(RifError::UnboundHeadVar {
                var: "x".into()
            })),
            "skip:condition-shape"
        );
    }

    /// The DTD internal-subset entity pre-resolution is LOAD-BEARING: a real W3C RIF/XML
    /// file (with the `<?xml?>` prolog, the `<!DOCTYPE … [ <!ENTITY rif …> … ]>` internal
    /// subset, and `&rif;`/`&xs;` entity references) is un-importable RAW — the importer
    /// fail-closes on the unrecognised `rif` general entity — and importable ONLY after
    /// `resolve_internal_entities`. This drives a full real-file-shaped premise +
    /// conclusion (single-slot frame, in the importer's supported subset) end-to-end and
    /// asserts (a) the raw premise is un-importable, and (b) after resolution the whole
    /// PositiveEntailment PASSES. So the pre-pass is a genuine mechanism, not a no-op.
    #[test]
    fn entity_pre_resolution_is_load_bearing_end_to_end() {
        // Exactly the real-file shape: prolog + DOCTYPE internal subset + &entity; refs.
        let raw_premise = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE Document [
  <!ENTITY rif  "http://www.w3.org/2007/rif#">
  <!ENTITY xs   "http://www.w3.org/2001/XMLSchema#">
]>
<Document xmlns="&rif;">
  <payload><Group>
    <sentence><Frame>
      <object><Const type="&rif;iri">http://example.org/a</Const></object>
      <slot><Const type="&rif;iri">http://example.org/p</Const><Const type="&xs;integer">7</Const></slot>
    </Frame></sentence>
  </Group></payload>
</Document>"#;
        // RAW (un-resolved) must be un-importable — the importer fail-closes on `&rif;`.
        assert!(
            rif_xml::import(raw_premise.as_bytes()).is_err(),
            "a RAW real-file premise with DTD entities must be un-importable (proves the \
             pre-pass is load-bearing)"
        );
        // RESOLVED must import.
        let resolved = resolve_internal_entities(raw_premise);
        assert!(
            rif_xml::import(resolved.as_bytes()).is_ok(),
            "after resolve_internal_entities the same premise must import"
        );

        // End-to-end through the lane driver over a temp test dir.
        let tmp = std::env::temp_dir().join(format!("rif_wg_ent_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let raw_conclusion = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE Document [ <!ENTITY rif "http://www.w3.org/2007/rif#"> <!ENTITY xs "http://www.w3.org/2001/XMLSchema#"> ]>
<Frame xmlns="&rif;">
  <object><Const type="&rif;iri">http://example.org/a</Const></object>
  <slot><Const type="&rif;iri">http://example.org/p</Const><Const type="&xs;integer">7</Const></slot>
</Frame>"#;
        std::fs::write(tmp.join(rif_name("e", "premise")), raw_premise).unwrap();
        std::fs::write(tmp.join(rif_name("e", "conclusion")), raw_conclusion).unwrap();
        let outcome = run_entailment(TestKind::PositiveEntailment, &tmp, "e");
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(
            outcome,
            Outcome::Pass,
            "a real-file-shaped PositiveEntailment (single-slot frame) must PASS end-to-end"
        );
    }

    /// What `run` gives for a directory with these files.
    fn in_directory(files: &[(&str, &str)], run: impl Fn(&std::path::Path) -> Outcome) -> Outcome {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CASES: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rif_wg_case_{}_{}",
            std::process::id(),
            CASES.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let outcome = run(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        outcome
    }

    /// A document with these directives and sentences.
    fn document(directives: &str, sentences: &str) -> String {
        format!(
            "<Document xmlns=\"http://www.w3.org/2007/rif#\">{directives}<payload><Group>{sentences}\
             </Group></payload></Document>"
        )
    }

    /// The verdict on a case with this premise, whose (non-)conclusion is `asked` and that has
    /// these files besides.
    fn verdict_with(kind: TestKind, premise: &str, asked: &str, files: &[(&str, &str)]) -> Outcome {
        let asked = asked.replacen('>', " xmlns=\"http://www.w3.org/2007/rif#\">", 1);
        let mut all =
            vec![("c-premise.rif", premise), ("c-conclusion.rif", &asked), ("c-nonconclusion.rif", &asked)];
        all.extend(files);
        in_directory(&all, |dir| run_entailment(kind, dir, "c"))
    }

    /// The verdict on a case whose premise holds `sentences` and whose (non-)conclusion is
    /// `asked`, through the same files as a real case.
    fn verdict(kind: TestKind, sentences: &str, asked: &str) -> Outcome {
        verdict_with(kind, &document("", sentences), asked, &[])
    }

    /// `<Atom>` for `http://example.org/{name}` with string constants as arguments.
    fn atom(name: &str, args: &[&str]) -> String {
        let args: String = args.iter().map(|a| format!("<Const>{a}</Const>")).collect();
        let args =
            if args.is_empty() { args } else { format!("<args ordered=\"yes\">{args}</args>") };
        format!(
            "<Atom><op><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/{name}\
             </Const></op>{args}</Atom>"
        )
    }

    /// The lane gives each verdict in both polarities: an atom of any arity that the premise
    /// states is entailed, one with another name, another argument or another arity is not.
    #[test]
    fn positional_atoms_of_any_arity_are_decided_in_both_polarities() {
        use TestKind::{NegativeEntailment, PositiveEntailment};
        let args = ["a", "b", "c", "d"];
        for arity in 0..args.len() {
            let stated = atom("p", &args[..arity]);
            let premise = format!("<sentence>{stated}</sentence>");
            assert_eq!(verdict(PositiveEntailment, &premise, &stated), Outcome::Pass, "{arity}");
            assert!(
                matches!(verdict(NegativeEntailment, &premise, &stated), Outcome::Fail(_)),
                "{arity}"
            );
            let mut others = vec![atom("q", &args[..arity]), atom("p", &args[..arity + 1])];
            if arity > 0 {
                others.push(atom("p", &args[1..=arity]));
            }
            for other in others {
                assert_eq!(verdict(NegativeEntailment, &premise, &other), Outcome::Pass, "{other}");
                assert!(
                    matches!(verdict(PositiveEntailment, &premise, &other), Outcome::Fail(_)),
                    "{other}"
                );
            }
        }
    }

    /// Conclusions beyond one ground atom: a list, a disjunction, an existential.
    #[test]
    fn conclusions_with_lists_and_connectives_are_decided() {
        use TestKind::{NegativeEntailment, PositiveEntailment};
        let list = "<List><items ordered=\"yes\"><Const>1</Const><Const>2</Const></items></List>";
        let holds = |list: &str| atom("p", &["x"]).replace("<Const>x</Const>", list);
        let premise = format!("<sentence>{}</sentence>", holds(list));
        let swapped = list.replace("1", "3").replace("2", "1").replace("3", "2");
        let formula = |f: &str| format!("<formula>{f}</formula>");
        let either =
            format!("<Or>{}{}</Or>", formula(&holds(&swapped)), formula(&holds(list)));
        let both = either.replace("Or>", "And>");
        let some = format!(
            "<Exists><declare><Var>v</Var></declare>{}</Exists>",
            formula(&holds("<Var>v</Var>"))
        );
        for entailed in [&holds(list), &either, &some] {
            assert_eq!(verdict(PositiveEntailment, &premise, entailed), Outcome::Pass);
            assert!(matches!(verdict(NegativeEntailment, &premise, entailed), Outcome::Fail(_)));
        }
        for not_entailed in [&holds(&swapped), &both] {
            assert_eq!(verdict(NegativeEntailment, &premise, not_entailed), Outcome::Pass);
            assert!(matches!(verdict(PositiveEntailment, &premise, not_entailed), Outcome::Fail(_)));
        }
    }

    /// RIF leaves the value of `1 div 0` open, so nothing is known about what a rule makes
    /// of it. Neither polarity may count that as a pass, or as a wrong answer.
    #[test]
    fn an_answer_that_is_not_known_is_a_skip_in_both_polarities() {
        let int = "<Const type=\"http://www.w3.org/2001/XMLSchema#integer\">";
        let rule = format!(
            "<sentence><Forall><declare><Var>v</Var></declare><formula><Implies><if><Equal>\
             <left><Var>v</Var></left><right><External><content><Expr><op><Const \
             type=\"http://www.w3.org/2007/rif#iri\">\
             http://www.w3.org/2007/rif-builtin-function#numeric-divide</Const></op>\
             <args ordered=\"yes\">{int}1</Const>{int}0</Const></args></Expr></content>\
             </External></right></Equal></if><then>{}</then></Implies></formula></Forall>\
             </sentence>",
            atom("p", &["a"])
        );
        for kind in [TestKind::PositiveEntailment, TestKind::NegativeEntailment] {
            let outcome = verdict(kind, &rule, &atom("p", &["a"]));
            assert_eq!(outcome, Outcome::Skip("skip:undecided"), "{kind:?}");
        }
    }

    /// [sq-pbz04.5.5 review Finding 2] `is_genuine_core_violation` accepts only the
    /// checker's DETECTED Core violations and rejects the UNSUPPORTED-CAPABILITY
    /// fail-closes (`DistinctGroundEqual`, `Nonmonotonic`), so a reject-kind test rejected
    /// only because a capability is unsupported does NOT launder into a vacuous pass.
    #[test]
    fn genuine_core_violation_excludes_unsupported_capability_failclose() {
        use sparq_reason::rif::RifError;
        // Genuine detections → true.
        assert!(is_genuine_core_violation(&RifError::UnboundHeadVar {
            var: "x".into()
        }));
        assert!(is_genuine_core_violation(&RifError::UnboundBuiltinInput {
            var: "y".into()
        }));
        assert!(is_genuine_core_violation(&RifError::EqualInConclusion));
        assert!(is_genuine_core_violation(&RifError::UnboundBodyVar {
            var: "z".into()
        }));
        // Unsupported-capability fail-closes → false (must NOT count as a genuine reject).
        assert!(!is_genuine_core_violation(&RifError::ReservedIri {
            iri: "urn:sparq:rif:atom".into()
        }));
        assert!(!is_genuine_core_violation(&RifError::DistinctGroundEqual {
            left: "\"1\"^^xsd:integer".into(),
            right: "\"1.0\"^^xsd:decimal".into(),
        }));
        assert!(!is_genuine_core_violation(&RifError::Nonmonotonic {
            what: "Naf".into()
        }));
    }

    // ---- sq-wbql1: imports-closure consistency check unit tests ----

    /// POSITIVE: a CONSISTENT import (valid RIF-Core payload, resolvable, Core-compatible
    /// profile) is ACCEPTED by `import_with_closure`. Drives the REAL path through the
    /// imports-closure check over a self-contained inline fixture pair.
    #[test]
    fn import_with_closure_consistent_import_is_accepted() {
        // Importing document: declares an Import + has its own rule.
        let importing = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import>
    <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/imported</Const></location>
  </Import></directive>
  <payload><Group>
    <sentence><Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/b</Const></slot>
    </Frame></sentence>
  </Group></payload>
</Document>"#;
        // Imported document: a valid single-slot Frame fact.
        let imported = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group>
    <sentence><Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/c</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/d</Const></slot>
    </Frame></sentence>
  </Group></payload>
</Document>"#;
        // The resolver supplies the imported document.
        let result = sparq_reason::rif_xml::import_with_closure(importing, |loc| {
            if loc == "http://example.org/imported" {
                Some(imported.to_vec())
            } else {
                None
            }
        });
        assert!(
            result.is_ok(),
            "a consistent import (valid RIF-Core payload, no profile mismatch) must be ACCEPTED, \
             got: {:?}",
            result.err()
        );
        // The returned Document contains both the importing and imported rules.
        let doc = result.unwrap();
        assert_eq!(
            doc.rules().rules.len(),
            2,
            "combined document must contain both rules (importing + imported)"
        );
    }

    /// NEGATIVE: an import declaring a NON-CORE profile IRI is REJECTED with
    /// `InconsistentImport` — a GENUINE, NON-VACUOUS detection of the specific
    /// invalidity (profile mismatch). Drives `run_negative_syntax` end-to-end over a
    /// temp fixture dir to confirm the lane correctly records it as `Outcome::Pass`.
    #[test]
    fn import_with_closure_non_core_profile_is_rejected_as_inconsistent() {
        // A document importing a BLD-profile document (incompatible with RIF-Core).
        // The <profile> is specified as a child element (the W3C test suite form).
        let importing = b"<Document xmlns=\"http://www.w3.org/2007/rif#\">\
  <directive><Import>\
    <location><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/bld-rules</Const></location>\
    <profile><Const type=\"http://www.w3.org/2007/rif#iri\">http://www.w3.org/2007/rif#BLD</Const></profile>\
  </Import></directive>\
  <payload><Group></Group></payload>\
</Document>";

        // Even with a resolver that COULD supply the document, the profile mismatch
        // is detected FIRST and the import is rejected.
        let result = sparq_reason::rif_xml::import_with_closure(importing, |_loc| {
            Some(b"<Document xmlns=\"http://www.w3.org/2007/rif#\"><payload><Group></Group></payload></Document>".to_vec())
        });
        assert!(
            matches!(result, Err(sparq_reason::rif_xml::ImportError::InconsistentImport { .. })),
            "a non-Core profile import MUST be rejected as InconsistentImport (genuine detection), \
             got: {:?}",
            result
        );

        // The lane counts this as a genuine detection, although the file is there.
        let ok = "<Document xmlns=\"http://www.w3.org/2007/rif#\"/>";
        let files = [("c-input.rif", std::str::from_utf8(importing).unwrap()), ("c-import001.rif", ok)];
        assert_eq!(in_directory(&files, |dir| run_negative_syntax(TestKind::ImportRejection, dir, "c")), Outcome::Pass);
    }

    /// MUTATION check for the imports-closure consistency check (sq-wbql1): verifying
    /// the check is NON-VACUOUS — disabling it makes a non-Core-profile import be
    /// ACCEPTED (which it must NOT be), proving the check is load-bearing.
    ///
    /// Without the `InconsistentImport` check, `import_with_closure` with a BLD-profile
    /// import and a supplying resolver would ACCEPT the document (the resolver returns
    /// bytes, the imported rules parse, combined validation passes). WITH the check it is
    /// REJECTED. This verifies the mutation fails.
    #[test]
    fn imports_closure_profile_check_is_load_bearing_mutation_verify() {
        // A BLD-profile import — with a resolver that CAN supply it. The combined rules
        // are themselves valid RIF-Core (to ensure the only rejection is the profile check).
        let importing_bld = b"<Document xmlns=\"http://www.w3.org/2007/rif#\">\
  <directive><Import>\
    <location><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/bld</Const></location>\
    <profile><Const type=\"http://www.w3.org/2007/rif#iri\">http://www.w3.org/2007/rif#BLD</Const></profile>\
  </Import></directive>\
  <payload><Group></Group></payload>\
</Document>";
        let valid_imported = b"<Document xmlns=\"http://www.w3.org/2007/rif#\">\
  <payload><Group>\
    <sentence><Frame>\
      <object><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/x</Const></object>\
      <slot><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/p</Const><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/y</Const></slot>\
    </Frame></sentence>\
  </Group></payload>\
</Document>";

        // WITH the profile check: MUST be InconsistentImport.
        let result_with_check = sparq_reason::rif_xml::import_with_closure(importing_bld, |_| {
            Some(valid_imported.to_vec())
        });
        assert!(
            matches!(
                result_with_check,
                Err(sparq_reason::rif_xml::ImportError::InconsistentImport { .. })
            ),
            "WITH the profile check, a BLD-profile import MUST be InconsistentImport \
             (mutation: the check is load-bearing). Got: {:?}",
            result_with_check
        );

        // WITHOUT the profile check (use a Core-profile or no-profile import — the one
        // case the check allows): the same resolver + valid imported bytes → ACCEPTED.
        // This proves the check distinguishes Core (ok) from non-Core (rejected).
        let importing_core = b"<Document xmlns=\"http://www.w3.org/2007/rif#\">\
  <directive><Import>\
    <location><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/core</Const></location>\
    <profile><Const type=\"http://www.w3.org/2007/rif#iri\">http://www.w3.org/2007/rif#Core</Const></profile>\
  </Import></directive>\
  <payload><Group></Group></payload>\
</Document>";
        let result_core = sparq_reason::rif_xml::import_with_closure(importing_core, |_| {
            Some(valid_imported.to_vec())
        });
        assert!(
            result_core.is_ok(),
            "a Core-profile import with a valid resolvable payload MUST be ACCEPTED \
             (mutation proof: accepting Core ≠ accepting BLD). Got: {:?}",
            result_core.err()
        );
    }

    /// `<Import>` of `location`, of a graph if there is a profile.
    fn import_of(location: &str, profile: Option<&str>) -> String {
        let profile = profile.map(|p| {
            format!("<profile>http://www.w3.org/2007/rif-import-profile#{p}</profile>")
        });
        format!(
            "<directive><Import><location>{location}</location>{}</Import></directive>",
            profile.unwrap_or_default()
        )
    }

    /// The lane finds the imported files, and imported rules and graphs count for the verdict.
    #[test]
    fn imported_files_count_in_every_kind_of_test() {
        use TestKind::{ImportRejection, NegativeEntailment, PositiveEntailment, PositiveSyntax};
        const PLACE: &str = "http://www.w3.org/2005/rules/test/repository/tc/c/";
        let asked = "<Member><instance><Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/a\
                     </Const></instance><class><Const type=\"http://www.w3.org/2007/rif#iri\">\
                     http://example.org/C</Const></class></Member>";
        let graph = "<http://example.org/a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.org/B> .
            <http://example.org/B> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://example.org/C> .";
        let of = |location: &str, profile: &str| document(&import_of(location, Some(profile)), "");
        let named = format!("{PLACE}c-import001");
        for (location, file) in [
            (named.as_str(), "c-import001.nt"),
            (named.as_str(), "c-import001"),
            (&format!("{named}.nt"), "c-import001.nt"),
            ("http://example.org/mygraph", "c-import001.nt"),
        ] {
            for (profile, entailed) in [("RDFS", true), ("RDF", false), ("Simple", false)] {
                let verdict = |kind| verdict_with(kind, &of(location, profile), asked, &[(file, graph)]);
                assert_eq!(verdict(PositiveEntailment) == Outcome::Pass, entailed, "{location} {profile}");
                assert_eq!(verdict(NegativeEntailment) == Outcome::Pass, !entailed, "{location} {profile}");
            }
        }
        // Two files, and a location that names neither of them.
        let unknown = of("http://example.org/mygraph", "RDFS");
        let two = [("c-import001.nt", graph), ("c-import002.nt", graph)];
        for kind in [PositiveEntailment, NegativeEntailment] {
            assert_eq!(verdict_with(kind, &unknown, asked, &two), Outcome::Skip("skip:imports"));
            assert_eq!(verdict_with(kind, &unknown, asked, &[]), Outcome::Skip("skip:imports"));
            let owl = of(&named, "OWL-Full");
            assert_eq!(verdict_with(kind, &owl, asked, &two), Outcome::Skip("skip:profile"));
        }
        // Rules, with the entities of the files in the archive.
        let sentence = |name, arg: &str| format!("<sentence>{}</sentence>", atom(name, &[arg]));
        let rules = document("", &sentence("p", "1")).replacen(
            "<Document xmlns=\"http://www.w3.org/2007/rif#\">",
            "<!DOCTYPE Document [ <!ENTITY rif \"http://www.w3.org/2007/rif#\"> ]>\n<Document xmlns=\"&rif;\">",
            1,
        );
        let premise = document(&import_of(&named, None), "");
        let files = [("c-import001.rif", rules.as_str())];
        assert_eq!(verdict_with(PositiveEntailment, &premise, &atom("p", &["1"]), &files), Outcome::Pass);
        assert_eq!(verdict_with(NegativeEntailment, &premise, &atom("p", &["2"]), &files), Outcome::Pass);
        // Syntax tests: a graph with a literal that RIF reserves is refused for what it says,
        // one under OWL or one that is missing is not.
        let reserved = "<http://example.org/a> <http://example.org/p> \"http://example.org/b\"^^<http://www.w3.org/2007/rif#iri> .";
        let syntax = |kind, profile, graph: &str| {
            let input = of(&named, profile);
            let mut files = vec![("c-input.rif", input.as_str())];
            if !graph.is_empty() {
                files.push(("c-import001.nt", graph));
            }
            in_directory(&files, |dir| run_one(kind, dir, "c"))
        };
        assert_eq!(syntax(PositiveSyntax, "RDF", graph), Outcome::Pass);
        assert_eq!(syntax(PositiveSyntax, "RDF", reserved), Outcome::Skip("skip:imports"));
        assert_eq!(syntax(ImportRejection, "Simple", reserved), Outcome::Pass);
        assert!(matches!(syntax(ImportRejection, "Simple", graph), Outcome::Fail(_)));
        assert_eq!(syntax(ImportRejection, "Simple", ""), Outcome::Skip("skip:imports"));
        assert_eq!(syntax(ImportRejection, "OWL-Full", graph), Outcome::Skip("skip:profile"));
        // One constant is an individual in one document and a predicate in the other.
        let both = document(&import_of(&named, None), &sentence("q", "1").replace(
            "<Const>1</Const>",
            "<Const type=\"http://www.w3.org/2007/rif#iri\">http://example.org/p</Const>",
        ));
        let files = [("c-input.rif", both.as_str()), ("c-import001.rif", rules.as_str())];
        assert_eq!(in_directory(&files, |dir| run_one(ImportRejection, dir, "c")), Outcome::Pass);
    }
}

//! Notation3 (N3) rule reasoning with forward chaining and goal-directed backward rules.
//!
//! N3 adds rules (`{ premise } => { conclusion }`), variables (`?x` and
//! `@forAll`/`@forSome` quantifiers), first-class lists (`( … )` is a TERM, not
//! rdf:first/rest structure), quoted formulae (`{ … }`; the empty formula `{}`
//! IS the literal `true`) and **builtins** (`math:`, `string:`, `log:`, …) on
//! top of Turtle. The N3 parser accepts `<<( s p o )>>` and `<< s p o >>` as
//! [`Term::Triple`]. Premises bind variables inside nested triple terms, and rule
//! heads can derive them. Dictionary interning requires RDF-compatible components.
//! The engine has a parser (`parser`, with a strict Turtle mode),
//! a term model (`model`), and a semi-naive forward chainer that applies rules
//! to a fixpoint. Premises are reordered so each builtin runs only after the
//! atoms that can produce its inputs (cwm evaluates builtins "when ready").
//!
//! Builtins implemented (validated against the suite and EYE's own cases):
//!   * `math:` comparisons (greaterThan/lessThan/notGreaterThan/notLessThan/
//!     equalTo/notEqualTo, IEEE INF/NaN included) and functional arithmetic
//!     (sum/difference/product/quotient/max/min/exponentiation/negation/
//!     absoluteValue/rounded/floor/ceiling/remainder/integerQuotient/
//!     memberCount) — EXACT over integers/decimals (scaled i128, incl.
//!     decimal^int exponentiation), IEEE with NaN/INF propagation when any
//!     input is a double; `math:remainder` is integer-only with divisor-sign
//!     semantics (cwm). The real-valued family (sin..atanh, degrees/radians,
//!     logarithm, atan2 — `atan(x/y)` exactly like eye.pl) is always
//!     xsd:double, with REVERSE modes (`?y math:sin 0` solves y = asin 0).
//!   * `string:` concatenation (typed literals coerce to canonical value
//!     strings, IRIs to their text, like cwm)/length/containsIgnoringCase/
//!     containsRoughly/startsWith/endsWith/greaterThan/lessThan/notGreaterThan/
//!     notLessThan/equalIgnoringCase/notEqualIgnoringCase/matches/notMatches/
//!     replace/lowerCase/upperCase/scrape/format (%s %d %f %% subset — other
//!     directives fail the premise rather than mis-format), `encodeForUri`
//!     (XPath fn:encode-for-uri, see [`encode_for_uri`]) plus cwm's
//!     `encodeForURI`/`encodeForFragID` quoting pairs;
//!   * `list:` length/first/last/append/remove, the member/in/iterate/memberAt
//!     generators, and virtual `rdf:first`/`rdf:rest` access over list terms.
//!     `( ?x ?y ) list:append ( … )` gives every way to cut the list;
//!   * `time:` year/month/day/hour(s)/minute(s)/second(s)/dayOfWeek/timeZone
//!     and bidirectional inSeconds (epoch, deterministic — no wall-clock);
//!   * `log:` equalTo (which also binds the variables of one side from the
//!     other)/notEqualTo, includes/notIncludes/supports (see below),
//!     conjunction (true = empty formula), conclusion (a formula's own
//!     closure), parsedAsN3, langlit, uri and dtlit (both directions),
//!     collectAllIn (scoped aggregation — findall over a clause's solutions)
//!     and forAllIn (scoped universal quantification), and — ONLY when the
//!     caller supplies a [`Resolver`] — semantics/content.
//!
//! `log:includes` containment is cwm-faithful (`formula_containment`): the
//! scope is the subject formula (the empty formula includes nothing); pattern
//! existentials (blanks, `@forSome`) are wildcards, pattern rule-variables
//! bind, scope-side quantified terms are opaque constants (the
//! quantifiers_limited matrix); virtual list access works inside containment;
//! an UNBOUND/non-formula subject falls back to store-scoped negation as
//! failure (this engine's documented idiom). `log:supports` first closes the
//! scope under its own `=>` rules.
//!
//! `{ … } => false` is an inference fuse, as in EYE: the run fails when the premise holds.
//!
//! Backward rules (`<=`, log:isImpliedBy) are GOAL-DIRECTED, matching EYE:
//! they never fire forward; a forward-rule premise atom resolves against
//! backward conclusions SLD-style (standardized apart, depth-bounded by
//! the backward depth limit in `bounded`), with structural unification through lists and quoted
//! formulae on both sides.
//!
//! A forward premise that declares its own universal, `{ @forAll :x. :x :p :b } => …`,
//! reads `∀x. x :p :b`. No set of instances proves it; a stored `∀z. z :p :b` does. Each
//! premise atom is matched against a stored statement as usual, and the match is kept
//! when `x` met a universal of that statement which no other variable of the atom holds:
//! the statement holds for every value of `z`, so the atom does for every value of `x`,
//! with the other variables fixed. `independent_match` states the conditions and the
//! proof, and `premise_universals_matchable` and `unreachable_by_goals` the placements
//! that are matched this way. Every other placement is refused with an error. The
//! compiled engine's store holds ground ids only, so such an atom matches nothing there,
//! and the incremental engine hands these rules to this one.
//!
//! Conclusion blank nodes are EXISTENTIALS instantiated fresh once per
//! (rule, conclusion-binding) firing — cwm's quant-implies semantics.
//!
//! POLICY — document access: the engine performs NO I/O of its own; reasoning
//! is a pure function of its inputs. `log:semantics`/`log:content` evaluate
//! only when the caller passes a [`Resolver`]
//! ([`reason_n3_terms_with_resolver`]) deciding what an IRI may dereference
//! to (the conformance harness maps the suite's canonical IRIs into its
//! pinned local clone — strictly offline). `time:localTime`/`gmTime` stay
//! out (wall-clock reads), as does `log:rawType` (needs bnode-origin
//! tracking to match EYE) and `math:greaterThanOrEqual`-style names that are
//! not in the SWAP/EYE vocabulary.
//!
//! POLICY — import cycles: N3 is Turing-complete, so a `log:semantics` document
//! whose closure re-imports a document active up the resolution stack — directly
//! (A→A) or indirectly (A→B→A) — can trigger recursive imports. The engine tracks the
//! formulae whose closure is in progress and, on re-entering one already in
//! progress, returns it unclosed. Sibling branches can resolve the same document
//! independently. A cut can cause negation or aggregation to fail (see [`reason_n3`]).

// [FABLE-5] sq-zgbso.3 (epic sq-zgbso, issue #1582): OPT-IN id-level compiled-rule
// evaluation for the scoped access-control N3 subset — see the module's own docs for the
// honest builtin/feature envelope. When the `compiled-rules` feature is off, zero of it
// is compiled (this hook is the module's only footprint in the default build).
#[cfg(feature = "compiled-rules")]
pub mod compiled;
#[cfg(any(feature = "compiled-rules", feature = "datalog", feature = "rif-core"))]
pub(crate) mod kernel;
mod join_order;
#[cfg(feature = "n3-shuttle")]
pub mod generated;
mod model;
pub mod parser;
// [OPUS-5] sq-xqchl.2 (GH #3143) — the crate's single N3 writer (terms, statements, and
// whole rules). Rule serialization is what lets a caller emit EYE's "closure PLUS rules"
// output ([`reason_n3_pass_all`]) even though the chainer itself consumes rules.
pub mod serialize;
// Automatic stratification for store-scoped negation-as-failure (GH #6201, #5756).
pub(crate) mod bounded;
pub(crate) mod strata;
use bounded::{settle, Bounded, Truncation};
pub use bounded::ClosureLimits;
pub use strata::NegationCycles;

pub use model::{Rule, Term};
pub use serialize::{RuleKind, RuleVars};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;

/// A derived log:implies fact and an asserted rule can have identical terms.
/// Keep the source of each match with the edge all the way to the proof tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Evidence {
    Fact([Term; 3]),
    Rule([Term; 3]),
}

impl Evidence {
    pub(crate) fn statement(&self) -> &[Term; 3] {
        match self {
            Self::Fact(row) | Self::Rule(row) => row,
        }
    }
}

// Compare the original statement, including row order, then its source.
impl Ord for Evidence {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        serialize::row_cmp(self.statement(), other.statement())
            .then_with(|| matches!(self, Self::Rule(_)).cmp(&matches!(other, Self::Rule(_))))
    }
}

impl PartialOrd for Evidence {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// One forward-chaining derivation step (conclusion, rule index, premises).
type DerivationStep<Row = [Term; 3]> = (Row, usize, Vec<Evidence>);

// Scans, deltas, postings and bindings all point to the same immutable
// triple. Only the terms participate in set membership and iteration order.
#[derive(Clone)]
pub(crate) struct SharedFact(Rc<StoredFact>);

struct StoredFact {
    terms: [Term; 3],
    slots: [OnceCell<Rc<SharedTerm>>; 3],
}

impl SharedFact {
    fn new(terms: [Term; 3]) -> Self {
        #[cfg(test)]
        tests::FACT_ALLOCATIONS.set(tests::FACT_ALLOCATIONS.get() + 1);
        Self(Rc::new(StoredFact {
            terms,
            slots: Default::default(),
        }))
    }

    fn column(&self, i: usize) -> BoundTerm {
        BoundTerm::Column(self.clone(), i)
    }

    fn shared(&self, i: usize) -> Option<&Rc<SharedTerm>> {
        (!BoundTerm::fits_inline(&self[i])).then(|| self.0.slots[i].get_or_init(Rc::default))
    }

    fn into_terms(self) -> [Term; 3] {
        match Rc::try_unwrap(self.0) {
            Ok(row) => row.terms,
            Err(row) => row.terms.clone(),
        }
    }
}

impl std::ops::Deref for SharedFact {
    type Target = [Term; 3];
    fn deref(&self) -> &Self::Target {
        &self.0.terms
    }
}

impl std::borrow::Borrow<[Term; 3]> for SharedFact {
    fn borrow(&self) -> &[Term; 3] {
        self
    }
}

impl PartialEq for SharedFact {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || self.0.terms == other.0.terms
    }
}
impl Eq for SharedFact {}

impl std::hash::Hash for SharedFact {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.terms.hash(state);
    }
}

impl std::fmt::Debug for SharedFact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.terms.fmt(f)
    }
}

fn own_projection([s, p, o]: [&Term; 3]) -> [Term; 3] {
    [s.clone(), p.clone(), o.clone()]
}

// Preserve the exact Fx hash and insertion history of the global set and
// round deltas. Both determine scan order. Growth can reuse the digest
// without walking the stored terms again.
mod fact_set {
    use super::{own_projection, SharedFact, Term};
    use std::collections::HashSet;
    use std::hash::{BuildHasher, BuildHasherDefault, Hash, Hasher};

    #[derive(Clone, PartialEq, Eq)]
    pub(super) struct HashedFact<R = SharedFact> {
        hash: u64,
        row: R,
    }

    impl<R> HashedFact<R> {
        pub(super) fn row(&self) -> &R {
            &self.row
        }
    }

    impl<R: std::borrow::Borrow<[Term; 3]>> From<R> for HashedFact<R> {
        fn from(row: R) -> Self {
            Self {
                hash: digest(row.borrow()),
                row,
            }
        }
    }

    fn digest(row: &[impl Hash; 3]) -> u64 {
        #[cfg(test)]
        super::tests::FACT_HASHES.set(super::tests::FACT_HASHES.get() + 1);
        rustc_hash::FxBuildHasher.hash_one(row)
    }

    impl<R> Hash for HashedFact<R> {
        fn hash<H: Hasher>(&self, state: &mut H) {
            state.write(&self.hash.to_ne_bytes());
        }
    }

    // A plain array's Hash would feed its terms to Digest. This borrowed
    // view instead supplies the same complete hash as the stored key,
    // without allocating a shared row or tagging every bucket.
    trait Terms {
        fn terms(&self) -> [&Term; 3];
        fn digest(&self) -> u64;
    }

    impl Terms for [Term; 3] {
        fn terms(&self) -> [&Term; 3] {
            self.each_ref()
        }

        fn digest(&self) -> u64 {
            digest(self)
        }
    }

    // Reference and value arrays hash identically. A miss can pass this
    // digest straight to the owned row without hashing its terms again.
    type ProjectedFact<'a> = HashedFact<[&'a Term; 3]>;

    impl<'a> ProjectedFact<'a> {
        pub(super) fn projected(row: [&'a Term; 3]) -> Self {
            Self {
                hash: digest(&row),
                row,
            }
        }
    }

    impl Terms for ProjectedFact<'_> {
        fn terms(&self) -> [&Term; 3] {
            self.row
        }

        fn digest(&self) -> u64 {
            self.hash
        }
    }

    impl<'a> std::borrow::Borrow<dyn Terms + 'a> for HashedFact {
        fn borrow(&self) -> &(dyn Terms + 'a) {
            &*self.row
        }
    }

    impl Hash for dyn Terms + '_ {
        fn hash<H: Hasher>(&self, state: &mut H) {
            state.write(&self.digest().to_ne_bytes());
        }
    }

    impl PartialEq for dyn Terms + '_ {
        fn eq(&self, other: &Self) -> bool {
            self.terms() == other.terms()
        }
    }

    impl Eq for dyn Terms + '_ {}

    // The key and its borrowed view supply the finished digest in a single write.
    #[derive(Default)]
    struct Digest(u64);

    impl Hasher for Digest {
        fn write(&mut self, bytes: &[u8]) {
            self.0 = u64::from_ne_bytes(bytes.try_into().expect("one fact digest"));
        }

        fn finish(&self) -> u64 {
            self.0
        }
    }

    pub(crate) struct FactSet<R = SharedFact>(HashSet<HashedFact<R>, BuildHasherDefault<Digest>>);

    impl<R> Default for FactSet<R> {
        fn default() -> Self {
            Self(HashSet::default())
        }
    }

    impl<'a> FactSet<&'a [Term; 3]> {
        pub(super) fn unique_assertions(rows: &'a [[Term; 3]]) -> Option<(Self, bool)> {
            let mut unique = Self::default();
            let mut atomic = true;
            for row in rows {
                if !unique.insert(row.into()) {
                    return None;
                }
                atomic = atomic && row.iter().all(super::is_atomic);
            }
            Some((unique, atomic))
        }
    }

    impl<R: Eq> FactSet<R> {
        pub(super) fn len(&self) -> usize {
            self.0.len()
        }

        pub(super) fn iter(&self) -> impl ExactSizeIterator<Item = &R> + Clone {
            self.0.iter().map(|f| &f.row)
        }

        pub(super) fn is_empty(&self) -> bool {
            self.0.is_empty()
        }

        pub(super) fn capacity(&self) -> usize {
            self.0.capacity()
        }

        pub(super) fn insert(&mut self, fact: HashedFact<R>) -> bool {
            self.0.insert(fact)
        }
    }

    impl<R: Eq + Clone> FactSet<R> {
        // A duplicate already in the store was filtered before queueing.
        // A duplicate from this round reached insertion, which can grow a
        // full table and change scan order even when no row is added.
        fn duplicate<Q: ?Sized + Hash + Eq>(
            &mut self,
            key: &Q,
            next: Option<&super::RoundDelta<R>>,
        ) -> bool
        where
            HashedFact<R>: std::borrow::Borrow<Q>,
        {
            let Some(existing) = self.0.get(key) else {
                return false;
            };
            if self.len() == self.capacity()
                && next.is_none_or(|delta| {
                    delta.single.as_ref() == Some(existing)
                        || delta.many.0.contains::<HashedFact<R>>(existing)
                })
            {
                self.insert(existing.clone());
            }
            true
        }
    }

    impl<'a> FactSet<[&'a Term; 3]> {
        pub(super) fn project(
            &mut self,
            row: [&'a Term; 3],
            next: &mut super::RoundDelta<[&'a Term; 3]>,
        ) {
            let fact = HashedFact::projected(row);
            if self.len() == self.capacity() && self.duplicate(&fact, Some(next)) {
                return;
            }
            if self.insert(fact.clone()) {
                next.push(fact);
            }
        }
    }

    impl FactSet {
        /// Pass the current delta when the predicate already has rows.
        /// At capacity even the first duplicate can change scan order.
        pub(super) fn insert_projection(
            &mut self,
            row: [&Term; 3],
            probe: bool,
            next: Option<&super::RoundDelta>,
        ) -> Option<HashedFact> {
            let key = ProjectedFact::projected(row);
            if probe || (self.len() == self.capacity() && next.is_some()) {
                #[cfg(test)]
                super::tests::STREAM_PROBES.set(super::tests::STREAM_PROBES.get() + 1);
                if self.duplicate(&key as &dyn Terms, next) {
                    return None;
                }
            }
            #[cfg(test)]
            super::tests::STREAM_COPIES.set(super::tests::STREAM_COPIES.get() + 1);
            let fact = HashedFact {
                hash: key.hash,
                row: SharedFact::new(own_projection(row)),
            };
            self.insert(fact.clone()).then_some(fact)
        }

        pub(crate) fn contains(&self, row: &[Term; 3]) -> bool {
            self.0.contains(row as &dyn Terms)
        }

        /// The stored fact with these terms.
        pub(super) fn get(&self, row: [&Term; 3]) -> Option<&SharedFact> {
            let key = ProjectedFact::projected(row);
            self.0.get(&key as &dyn Terms).map(HashedFact::row)
        }

        pub(super) fn into_rows(self) -> Vec<[Term; 3]> {
            self.0.into_iter().map(|f| f.row.into_terms()).collect()
        }
    }

    #[test]
    fn fact_set_collisions_compare_complete_triples() {
        let row = |o| SharedFact::new([Term::Iri("urn:s".into()), Term::Iri("urn:p".into()), o]);
        let a = row(Term::Iri("urn:o".into()));
        let b = row(Term::Blank("urn:o".into()));
        let mut set = FactSet::default();
        // Force the first insertion into the probe sequence for b.
        let hash = digest(&b);
        let collision = HashedFact {
            hash,
            row: a.clone(),
        };
        assert!(set.insert(collision.clone()));
        assert!(!set.contains(&b));
        let next = super::RoundDelta::default();
        for delta in [None, Some(&next)] {
            let mut projected = FactSet::default();
            assert!(projected.insert(collision.clone()));
            let fresh = projected
                .insert_projection(b.each_ref(), true, delta)
                .unwrap();
            assert_eq!(fresh.row(), &b);
            assert!(projected
                .insert_projection(b.each_ref(), true, delta)
                .is_none());
        }
        assert!(set.insert(HashedFact::from(b.clone())));
        assert!(set.contains(&b));
        assert!(!set.insert(HashedFact { hash, row: a }));
        assert_eq!(set.len(), 2);
    }
}

use fact_set::{FactSet, HashedFact};

/// Facts newly inserted in one round. Keep a lone row inline. On the
/// second insertion replay both rows into the usual set in arrival order
/// so that subsequent joins see exactly the same iteration order.
struct RoundDelta<R = SharedFact> {
    single: Option<HashedFact<R>>,
    many: FactSet<R>,
}

impl<R> Default for RoundDelta<R> {
    fn default() -> Self {
        Self {
            single: None,
            many: FactSet::default(),
        }
    }
}

impl<R: Eq> RoundDelta<R> {
    fn push(&mut self, row: HashedFact<R>) {
        if self.many.is_empty() {
            let Some(first) = self.single.take() else {
                self.single = Some(row);
                return;
            };
            self.many.insert(first);
        }
        self.many.insert(row);
    }

    fn iter(&self) -> impl Iterator<Item = &R> {
        self.single
            .iter()
            .map(HashedFact::row)
            .chain(self.many.iter())
    }

    fn len(&self) -> usize {
        self.many.len() + usize::from(self.single.is_some())
    }
}

/// A delta is scanned in hash-set order, which can differ from the insertion
/// order in the fact index. Group borrowed seeds in that same scan order when
/// several rules would otherwise walk the entire set repeatedly.
struct DeltaSeeds<'a> {
    rows: &'a RoundDelta,
    scans: std::cell::Cell<usize>,
    by_predicate: OnceCell<HashMap<&'a str, Vec<&'a SharedFact>>>,
}

impl<'a> DeltaSeeds<'a> {
    fn new(rows: &'a RoundDelta) -> Self {
        Self {
            rows,
            scans: Default::default(),
            by_predicate: OnceCell::new(),
        }
    }

    /// Only a fixed IRI can exclude rows before binding their subjects.
    /// Metered joins retain a linear scan that can stop at the first refusal.
    fn visit(
        &self,
        predicate: &Term,
        allow_index: impl FnOnce() -> bool,
        mut visit: impl FnMut(&SharedFact) -> bool,
    ) -> bool {
        let Term::Iri(iri) = predicate else {
            return self.rows.iter().all(visit);
        };
        // Count actual seed scans, since a rule can decline before either probe.
        // Budget one hash word per delta row for each key. Skip longer IRIs
        // when building the index too, since only scans can probe them.
        let rows = self.rows.len();
        let fits_index = |iri: &str| iri.len() <= rows.saturating_mul(8);
        if rows < 32 || self.scans.get() < 4 || !fits_index(iri) || !allow_index() {
            self.scans.set(self.scans.get() + 1);
            return self.rows.iter().all(|row| {
                #[cfg(test)]
                tests::DELTA_SCANNED.set(tests::DELTA_SCANNED.get() + 1);
                &row[1] != predicate || visit(row)
            });
        }
        let index = self.by_predicate.get_or_init(|| {
            let mut groups = HashMap::<&str, Vec<_>>::new();
            for row in self.rows.iter() {
                let Term::Iri(iri) = &row[1] else { continue };
                if fits_index(iri) {
                    groups.entry(iri).or_default().push(row);
                }
            }
            groups
        });
        #[cfg(test)]
        tests::DELTA_LOOKUPS.set(tests::DELTA_LOOKUPS.get() + 1);
        index
            .get(iri.as_str())
            .is_none_or(|rows| rows.iter().copied().all(visit))
    }
}

/// Allocate a list only when a second row shares this endpoint.
enum Matches<T> {
    One(T),
    Many(Vec<T>),
}

impl<T: Copy> Matches<T> {
    /// Returns how many rows now share this endpoint.
    fn record<K: Eq + std::hash::Hash>(index: &mut HashMap<K, Self>, key: K, pos: T) -> usize {
        index
            .entry(key)
            .and_modify(|hits| hits.push(pos))
            .or_insert(Self::One(pos))
            .as_slice()
            .len()
    }

    fn push(&mut self, pos: T) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, pos]),
            Self::Many(positions) => positions.push(pos),
        }
    }

    fn as_slice(&self) -> &[T] {
        match self {
            Self::One(pos) => std::slice::from_ref(pos),
            Self::Many(positions) => positions,
        }
    }
}

type Positions = Matches<usize>;

/// Predicate rows, postings and bindings share the same immutable long terms.
/// Compute a fingerprint on the first posting lookup and share it with all
/// copies. Each map still hashes its keys independently and compares full terms.
#[derive(Clone, Debug)]
enum BoundTerm {
    Column(SharedFact, usize),
    Inline(Term),
    Shared(Rc<SharedTerm>),
}

/// A stored compound owns the cells for its members, by position. Indexing the
/// compound can fill a member's hash without copying its value. Destructuring
/// can bind the same member without hashing it. Both operations are lazy.
#[derive(Debug, Default)]
struct SharedTerm {
    value: OnceCell<Term>,
    hash: OnceCell<u64>,
    parts: OnceCell<Box<[OnceCell<Rc<SharedTerm>>]>>,
    /// A term-depth allowance that the value is known to be within.
    fits: std::cell::Cell<Option<usize>>,
}

impl SharedTerm {
    fn part(&self, members: &[Term], i: usize) -> Option<&Rc<Self>> {
        if BoundTerm::fits_inline(&members[i]) {
            return None;
        }
        let parts = self
            .parts
            .get_or_init(|| members.iter().map(|_| OnceCell::new()).collect());
        Some(parts[i].get_or_init(Rc::default))
    }

    fn cached_hash(&self, value: &Term) -> u64 {
        *self.hash.get_or_init(|| {
            BoundTerm::hash_parts(value, |members, i| match self.part(members, i) {
                Some(part) => part.cached_hash(&members[i]),
                None => BoundTerm::fingerprint(&members[i]),
            })
        })
    }
}

/// The longest text of a leaf that a binding copies: the size of a term on a 64-bit machine.
/// The rules for paths and joins decline longer leaves, so everyday IRIs have to fit on 32 bits
/// (WebAssembly) too, where a term is half as large.
const INLINE_TEXT_BYTES: usize = 72;

impl BoundTerm {
    #[inline]
    fn fits_inline(term: &Term) -> bool {
        // Share compounds without traversing them to estimate their size.
        match term {
            Term::Iri(s) | Term::Blank(s) | Term::Var(s) => s.len() <= INLINE_TEXT_BYTES,
            Term::Lit(..) => {
                bounded::term_bytes(term) <= bounded::TERM_NODE_BYTES + INLINE_TEXT_BYTES
            }
            _ => false,
        }
    }

    #[inline]
    fn new(term: Term) -> Self {
        if Self::fits_inline(&term) {
            Self::Inline(term)
        } else {
            Self::Shared(Rc::new(SharedTerm {
                value: OnceCell::from(term),
                ..Default::default()
            }))
        }
    }

    /// Hash lists and triple terms from their ordered component hashes. This
    /// lets a substituted probe reuse the fixed parts of its pattern while
    /// producing the same key as the stored term, including nested compounds.
    fn hash_parts(term: &Term, mut part: impl FnMut(&[Term], usize) -> u64) -> u64 {
        use std::hash::{BuildHasher, Hash, Hasher, RandomState};
        static SEED: std::sync::LazyLock<RandomState> = std::sync::LazyLock::new(RandomState::new);

        let members: &[Term] = match term {
            Term::List(ms) => ms,
            Term::Triple(tr) => &tr[..],
            _ => {
                #[cfg(test)]
                if !Self::fits_inline(term) {
                    tests::SHARED_HASHES.with(|count| count.set(count.get() + 1));
                }
                return SEED.hash_one(term);
            }
        };
        let mut state = SEED.build_hasher();
        std::mem::discriminant(term).hash(&mut state);
        state.write_usize(members.len());
        for i in 0..members.len() {
            state.write_u64(part(members, i));
        }
        state.finish()
    }

    fn fingerprint(term: &Term) -> u64 {
        Self::hash_parts(term, |ms, i| Self::fingerprint(&ms[i]))
    }

    fn cached_hash(&self) -> u64 {
        match self.shared() {
            Some(v) => v.cached_hash(self.term()),
            None => Self::fingerprint(self.term()),
        }
    }

    /// Fixed subterms occur in the same order in every binding of this
    /// operand. Cache them by position, independent of the number of rows.
    /// Only ground probes reach this point, so each variable has a binding.
    fn probe_hash(t: &Term, b: &Binding, fixed: &mut Vec<u64>, pos: &mut usize) -> u64 {
        if let Term::Var(v) = t {
            return b.map[v.as_str()].cached_hash();
        }
        if t.is_ground() {
            let i = *pos;
            *pos += 1;
            if i == fixed.len() {
                fixed.push(Self::fingerprint(t));
            }
            return fixed[i];
        }
        Self::hash_parts(t, |ms, i| Self::probe_hash(&ms[i], b, fixed, pos))
    }

    fn term(&self) -> &Term {
        match self {
            Self::Column(row, i) => &row[*i],
            Self::Inline(t) => t,
            Self::Shared(slot) => slot.value.get().expect("a bound term has a value"),
        }
    }

    fn shared(&self) -> Option<&Rc<SharedTerm>> {
        match self {
            Self::Column(row, i) => row.shared(*i),
            Self::Shared(v) => Some(v),
            Self::Inline(_) => None,
        }
    }

    /// The cell that remembers the last depth check of this value, or `None` for a
    /// value that is as quick to check again.
    fn fit_cell(&self) -> Option<&std::cell::Cell<Option<usize>>> {
        match self.term() {
            Term::List(ms) if ms.len() > 8 || !ms.iter().all(is_atomic) => {}
            Term::Formula(_) | Term::Triple(_) => {}
            _ => return None,
        }
        self.shared().map(|v| &v.fits)
    }

    /// Whether an earlier check found this value within an allowance of at most `room`.
    fn known_to_fit(&self, room: usize) -> bool {
        self.fit_cell()
            .and_then(std::cell::Cell::get)
            .is_some_and(|known| known <= room)
    }

    fn remember_fit(&self, room: usize) {
        if let Some(cell) = self.fit_cell() {
            cell.set(Some(room));
        }
    }

    /// A variable takes its binding verbatim. Only lists and triple terms
    /// need substitution, which checks the borrowed pattern before copying.
    fn operand<'a>(
        pattern: &Term,
        constant: &'a OnceCell<Self>,
        b: &'a Binding,
        run: &Truncation,
    ) -> Option<std::borrow::Cow<'a, Self>> {
        use std::borrow::Cow;
        if matches!(pattern, Term::List(_) | Term::Triple(_)) {
            return bounded::substitute(pattern, b, run).map(|t| Cow::Owned(Self::new(t)));
        }
        if let Term::Var(v) = pattern {
            if let Some(value) = b.map.get(v.as_str()) {
                return Some(Cow::Borrowed(value));
            }
        }
        Some(Cow::Borrowed(
            constant.get_or_init(|| Self::new(pattern.clone())),
        ))
    }
}

impl Eq for BoundTerm {}

impl PartialEq for BoundTerm {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (self.term(), other.term());
        std::ptr::eq(a, b) || a == b
    }
}

impl std::hash::Hash for BoundTerm {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self.shared() {
            Some(slot) => state.write_u64(slot.cached_hash(self.term())),
            None => self.term().hash(state),
        }
    }
}

type PostingIndex = HashMap<BoundTerm, Positions>;

/// Positions in one predicate's append-only row vector, in insertion order.
/// A rule may only probe one end of a relation, or just scan the predicate.
/// Build the requested direction on its first probe and maintain it thereafter.
#[derive(Default)]
struct Postings<const COLUMN: usize> {
    positions: OnceCell<PostingIndex>,
    /// The most rows that share one endpoint.
    longest: std::cell::Cell<usize>,
}

#[expect(
    clippy::mutable_key_type,
    reason = "the cached fingerprint is a pure function of the immutable term and never affects equality"
)]
impl<const COLUMN: usize> Postings<COLUMN> {
    fn record(
        index: &mut PostingIndex,
        longest: &std::cell::Cell<usize>,
        row: &SharedFact,
        pos: usize,
    ) {
        let shared = Positions::record(index, row.column(COLUMN), pos);
        longest.set(longest.get().max(shared));
    }

    fn longest(&self, rows: &[SharedFact]) -> usize {
        self.index(rows);
        self.longest.get()
    }

    /// [`Self::places`], or `None` when it takes an index over more than `indexed` rows that
    /// is not built yet.
    fn places_within(
        &self,
        rows: &[SharedFact],
        key: &BoundTerm,
        indexed: usize,
    ) -> Option<&[usize]> {
        (self.positions.get().is_some() || rows.len() <= indexed).then(|| self.places(rows, key))
    }

    fn append(&mut self, row: &SharedFact, pos: usize) {
        if let Some(index) = self.positions.get_mut() {
            #[cfg(test)]
            if COLUMN == 2 {
                tests::OBJECT_UPDATES.set(tests::OBJECT_UPDATES.get() + 1);
            }
            Self::record(index, &self.longest, row, pos);
        }
    }

    fn index(&self, rows: &[SharedFact]) -> &PostingIndex {
        self.positions.get_or_init(|| {
            let mut index = HashMap::new();
            // Avoid repeatedly hashing earlier keys on near-unique columns.
            // Reserve for all rows only after a distinct prefix, bounding the
            // estimate even if the remaining rows all share an endpoint.
            let sample = rows.len() / 8;
            for (pos, row) in rows.iter().enumerate() {
                if pos == sample && index.len() == sample {
                    index.reserve(rows.len() - pos);
                }
                Self::record(&mut index, &self.longest, row, pos);
            }
            index
        })
    }

    /// The positions of the rows with `key` at this end.
    fn places(&self, rows: &[SharedFact], key: &BoundTerm) -> &[usize] {
        self.index(rows)
            .get(key)
            .map(Positions::as_slice)
            .unwrap_or_default()
    }

    fn matching<'a>(
        &'a self,
        rows: &'a [SharedFact],
        key: &BoundTerm,
    ) -> impl ExactSizeIterator<Item = &'a SharedFact> {
        self.places(rows, key).iter().map(|&i| &rows[i])
    }
}

#[derive(Default)]
struct PredicateFacts {
    rows: Vec<SharedFact>,
    subjects: Postings<0>,
    objects: Postings<2>,
    // Variables and compounds need the general unifier. A later round can
    // introduce one even if every asserted fact was atomic.
    has_non_atomic_terms: bool,
}

impl PredicateFacts {
    fn append(&mut self, row: SharedFact) {
        self.has_non_atomic_terms |= !is_atomic(&row[0]) || !is_atomic(&row[2]);
        self.subjects.append(&row, self.rows.len());
        self.objects.append(&row, self.rows.len());
        self.rows.push(row);
    }
}

#[cfg(not(test))]
type PredicateMap = FxHashMap<Term, PredicateFacts>;
#[cfg(test)]
type PredicateMap = HashMap<Term, PredicateFacts, tests::CountPredicateHashes>;

/// Each predicate's rows are append-only, so positions remain valid across rounds.
#[derive(Default)]
struct FactIndex {
    all: FactSet,
    p: PredicateMap,
}

fn is_atomic(t: &Term) -> bool {
    matches!(t, Term::Iri(_) | Term::Blank(_) | Term::Lit(..))
}

fn small_atom(t: &Term) -> bool {
    is_atomic(t) && BoundTerm::fits_inline(t)
}

/// Up to this many facts of one subject are compared one by one with a known object.
const MANY_FACTS: usize = 8;

impl FactIndex {
    // The index flag covers only the endpoints. Check the predicate too.
    fn all_atomic(&self) -> bool {
        self.p
            .iter()
            .all(|(p, rows)| is_atomic(p) && !rows.has_non_atomic_terms)
    }

    fn from_iter(facts: impl IntoIterator<Item = [Term; 3]>) -> FactIndex {
        #[cfg(test)]
        tests::INDEX_BUILDS.set(tests::INDEX_BUILDS.get() + 1);
        let mut ix = FactIndex::default();
        for f in facts {
            ix.insert(SharedFact::new(f));
        }
        ix
    }
    fn contains(&self, t: &[Term; 3]) -> bool {
        self.all.contains(t)
    }
    fn iter(&self) -> impl ExactSizeIterator<Item = &[Term; 3]> + Clone {
        self.all.iter().map(|row| &**row)
    }
    fn into_rows(self) -> Vec<[Term; 3]> {
        // Release the predicate references first so term-level callers can
        // take ownership of each row without copying its strings or subterms.
        drop(self.p);
        self.all.into_rows()
    }
    fn insert(&mut self, fact: impl Into<HashedFact>) -> bool {
        let fact = fact.into();
        let t = fact.row().clone();
        // Insert directly, including duplicates at capacity. A prior membership
        // check can skip growth and change the scan order seen by log:collectAllIn.
        if !self.all.insert(fact) {
            return false;
        }
        let pred = match self.p.get_mut(&t[1]) {
            Some(pred) => pred,
            None => self.p.entry(t[1].clone()).or_default(),
        };
        pred.append(t);
        true
    }

    /// Let a premise atom that names its predicate match `rule`, a statement such as
    /// `{ … } => false`, as EYE does. It is no fact: a variable predicate doesn't find it,
    /// and the closure doesn't list it.
    fn assert_rule(&mut self, rule: [Term; 3]) {
        if !self.states_rule(&rule) {
            self.p.entry(rule[1].clone()).or_default().append(SharedFact::new(rule));
        }
    }

    fn states_rule(&self, rule: &[Term; 3]) -> bool {
        self.p.get(&rule[1]).is_some_and(|pred| pred.rows.iter().any(|row| **row == *rule))
    }

    /// Preserve candidate order and stop as soon as the join runs out of work allowance.
    fn visit_candidates<'a>(
        &'a self,
        s: &BoundTerm,
        p: &Term,
        o: &BoundTerm,
        prepare: impl FnOnce(usize, &BoundTerm),
        mut visit: impl FnMut(&'a SharedFact) -> bool,
    ) -> bool {
        self.visit_places(s, p, o, prepare, |_, fact| visit(fact))
    }

    /// Like [`Self::visit_candidates`], and `visit` also gets the position of each fact among
    /// the rows of its predicate, or 0 where at most one fact can match.
    fn visit_places<'a>(
        &'a self,
        s: &BoundTerm,
        p: &Term,
        o: &BoundTerm,
        prepare: impl FnOnce(usize, &BoundTerm),
        mut visit: impl FnMut(usize, &'a SharedFact) -> bool,
    ) -> bool {
        if !p.is_ground() {
            return self.all.iter().all(|fact| visit(0, fact));
        }
        let Some(pred) = self.p.get(p) else {
            return true;
        };
        let rows = &pred.rows;
        let mut at = |places: &[usize]| places.iter().all(|&i| visit(i, &rows[i]));
        if s.term().is_ground() {
            prepare(0, s);
            let places = pred.subjects.places(rows, s);
            // With a known object too at most one of them matches.
            if places.len() > MANY_FACTS && small_atom(s.term()) && small_atom(o.term()) {
                let fact = self.all.get([s.term(), p, o.term()]);
                return fact.is_none_or(|fact| visit(0, fact));
            }
            at(places)
        } else if o.term().is_ground() {
            prepare(2, o);
            at(pred.objects.places(rows, o))
        } else {
            rows.iter().enumerate().all(|(i, fact)| visit(i, fact))
        }
    }

    /// Whether matching `atom` for `rows` bindings like `b` may try `many` facts or more, as
    /// far as the lengths of the posting lists tell.
    fn may_try(&self, atom: &[Term; 3], b: &Binding, rows: usize, many: usize) -> bool {
        let Some(pred) = self.p.get(&atom[1]) else {
            return false;
        };
        let enough = |tried: usize| tried >= 8 && tried.saturating_mul(rows) >= many;
        let known = |t: &Term| match t {
            Term::Var(v) => b.get(v).is_some(),
            _ => true,
        };
        enough(pred.rows.len())
            && if known(&atom[0]) {
                enough(pred.subjects.longest(&pred.rows))
            } else {
                !known(&atom[2]) || enough(pred.objects.longest(&pred.rows))
            }
    }
}

const MATH: &str = "http://www.w3.org/2000/10/swap/math#";
const LOG: &str = "http://www.w3.org/2000/10/swap/log#";
const STRING: &str = "http://www.w3.org/2000/10/swap/string#";
const LIST: &str = "http://www.w3.org/2000/10/swap/list#";
const TIME: &str = "http://www.w3.org/2000/10/swap/time#";

/// An OPT-IN document accessor for `log:semantics` / `log:content`: maps an
/// IRI to that document's source text. The engine itself never touches the
/// filesystem or network — reasoning stays a pure function of its inputs
/// unless the caller supplies one of these.
pub type Resolver = dyn Fn(&str) -> Option<String>;

/// Keys of the quoted formulae whose closure is currently in progress up the call stack —
/// the import-cycle guard. `log:semantics` parses a resolved document into a quoted formula
/// which `log:supports` / `log:conclusion` then close (`formula_closure` → a NESTED
/// [`run_closure`]). Since N3 is Turing-complete, a document that imports itself (A→A),
/// imports a document that imports it (A→B→A), or is re-used across a diamond can otherwise
/// drive that `formula_closure` recursion forever with a LIVE resolver. We mark a formula's
/// content key on entry to its closure and remove it on exit (depth-first), so re-entering
/// the SAME closure that is already in progress is detected and broken, while sibling re-use
/// across a diamond (the marks are already popped) still succeeds. Shared (`Rc`) so the SAME
/// set is threaded into every nested closure of one top-level run, not reset per level.
/// Keying on formula CONTENT (not the document IRI) means the guard needs no extra plumbing
/// through the lazy `log:semantics` → `log:supports` evaluation hand-off, and is exact for
/// the recursion that actually loops (a formula closing itself, transitively).
///
/// The same shared state carries the runtime-document table, so every nested closure
/// draws runtime-parse blank labels from ONE table ([`run_shared::RuntimeDocs`]).
type VisitedDocs = std::rc::Rc<std::cell::RefCell<run_shared::RunShared>>;

pub(crate) use run_shared::RuntimeDocs;


/// The state one top-level run shares with all of its nested closures, and the table of
/// documents parsed at run time, which can outlive a run (a `MaterializedN3Graph` keeps
/// one for its whole life). Private fields and one constructor each: a run cannot hold a
/// table that was not made fresh against its sources.
mod run_shared {
    use super::{
        bounded, document_blank_labels, formula_bytes, fresh_blank_prefix, parser, NodeKey, Term,
        VisitedDocs,
    };
    use rustc_hash::{FxHashMap, FxHashSet};

    pub(super) struct RunShared {
        /// Content keys of the formulas whose closure is in progress (the import-cycle
        /// guard, [`VisitedDocs`]).
        pub(super) docs: FxHashSet<u64>,
        /// Blank labels for documents parsed at run time.
        runtime: RuntimeDocs,
        /// Every backward proof-tree node fingerprint this TOP-LEVEL run has handed out,
        /// by the [`NodeKey`] it was folded from.
        ///
        /// It belongs to the run and not to one `BwCtx` because the names cross `BwCtx`
        /// boundaries: a query's data closure, the query's own premise evaluation and
        /// every nested `log:conclusion` closure put their derived facts — and so the
        /// renamed variables a quoted-formula value carries — into one substitution and
        /// one fact store. A per-context table would leave a collision BETWEEN two
        /// contexts unchecked, which is exactly the case where the two sides can come
        /// from different parties (a query against someone else's data), and where a
        /// 64-bit fold is searchable at about 2^32 work. One table per run is what makes
        /// the fail-closed claim true of the whole run.
        ///
        /// Bounded by [`bounded::proof_nodes`]: entries are constant-size and live as
        /// long as the run, so a run that would name one node too many is refused.
        nodes: FxHashMap<u64, NodeKey>,
        /// Every STRING identity this run has folded to a 64-bit id that a [`NodeKey`] then
        /// carries, by the id: a backward goal's canonical key
        /// ([`super::serialize::goal_key`]) and a nested closure's canonical formula key
        /// ([`super::serialize::formula_canonical_key`]).
        ///
        /// A `NodeKey` is only as exact as its parts, so a part that is itself an
        /// unregistered 64-bit fold is a hole in the fail-closed property: two different
        /// goals that folded alike at one parent and site would give the SAME key, and
        /// merge silently — the lost row and the capture this issue is about, reachable at
        /// about 2^32 work with chosen IRIs. So the fold is handed out through the same
        /// registry discipline as a node's: one id names one string for the whole run, and
        /// a second, different string with that id fails the run.
        ids: FxHashMap<u64, String>,
        /// The salt in the root identity of the closure currently being evaluated: `0` at
        /// the top level, and a nested closure's own formula key while it runs
        /// (`with_formula_closure`), so two SIBLING nested closures at one nesting depth
        /// do not number their rules into the same names.
        scope_salt: u64,
    }

    /// Why [`RunShared::node`] would not hand out a fingerprint.
    pub(super) enum NodeFault {
        /// A DIFFERENT key already folded to this value.
        Collision,
        /// The run has named [`bounded::proof_nodes`] nodes already.
        Full,
    }

    /// The table of documents parsed at run time (`log:parsedAsN3`, `log:semantics`) and
    /// the ONE allocator of their blank labels. Such a document's blanks are its own: they
    /// are standardized apart into `{prefix}{key}_{label}`, `key` the document's
    /// scope key ([`runtime_doc_digest`], a specified hash of its text and base). So a label
    /// depends on the document alone, never on the order a run meets documents in, nor
    /// on the build: the same text under the same base always parses to the same formula
    /// (a materialization and a proof re-derivation agree, and exported proof keys are
    /// stable). Two documents never share a blank: a second document whose key is
    /// already taken is refused, failing the run. No runtime text can spell a label of
    /// the sources the table was made for: `prefix` is the smallest `__rp{k}_` no blank of
    /// any of them starts with, except a source blank spelled exactly as a runtime blank
    /// (`__rp{k}_{key}_<label>`), which names that runtime document's blank whether an
    /// exported closure or a person wrote it; so re-reasoning exported output keeps `k`.
    /// Per document the table keeps a constant-size entry (the full SHA-256 digest, for
    /// the collision refusal, and the label prefix), never the text or base, and it takes
    /// at most [`bounded::runtime_docs`] documents: one more fails the run with a cut. It
    /// finds a known document again by that digest (one SHA-256 per runtime parse).
    /// Cloning shares the table.
    #[derive(Clone)]
    pub(crate) struct RuntimeDocs(std::rc::Rc<std::cell::RefCell<DocTable>>);

    struct DocTable {
        prefix: String,
        /// Each known document's entry, by its full SHA-256 digest.
        by_doc: FxHashMap<[u8; 32], u32>,
        /// Each entry by its 8-byte scope key, for the collision refusal.
        by_key: FxHashMap<u64, u32>,
        /// One constant-size entry per document: its SHA-256 digest and label prefix.
        entries: Vec<DocEntry>,
        /// Documents this table may hold ([`bounded::runtime_docs`]).
        room: usize,
    }

    /// What the table keeps of one document: its full SHA-256 digest (to tell two
    /// documents sharing an 8-byte scope key apart) and its label prefix
    /// `{prefix}{key}_`, whose length is the same for every entry of a table.
    struct DocEntry {
        digest: [u8; 32],
        prefix: String,
    }

    /// Why the table refused a document.
    pub(super) enum Refusal {
        /// Another document has its scope key.
        Collision,
        /// The table is full ([`bounded::runtime_docs`]).
        Full,
    }

    impl RuntimeDocs {
        /// A table for runs over `sources` (every document whose blanks the runs hold: a
        /// query passes its data and its query document, a `MaterializedN3Graph` its
        /// rules document).
        pub(crate) fn for_sources(sources: &[&parser::Parsed]) -> RuntimeDocs {
            let mut labels = FxHashSet::default();
            for p in sources {
                labels.extend(document_blank_labels(p));
            }
            RuntimeDocs::for_labels(&labels)
        }

        /// [`for_sources`](Self::for_sources) given the sources' blank labels
        /// ([`document_blank_labels`]), for a run that has already collected them.
        pub(super) fn for_labels(labels: &FxHashSet<&str>) -> RuntimeDocs {
            // A source label spelled exactly as a runtime blank (`__rp{k}_{key}_<label>`)
            // is one: it was exported from an earlier run (`reason_n3_pass_all` output,
            // a serialized closure) and names that runtime document's blank. It does not
            // push `k` up, so re-reasoning an exported closure keeps the same `k` and the
            // reparsed document's blanks are the exported nodes (a fixed point).
            let other: FxHashSet<&str> =
                labels.iter().copied().filter(|l| !is_runtime_label(l)).collect();
            let prefix = fresh_blank_prefix(&other, "__rp");
            RuntimeDocs::with_room(prefix, bounded::runtime_docs())
        }

        fn with_room(prefix: String, room: usize) -> RuntimeDocs {
            let table = DocTable {
                prefix,
                by_doc: FxHashMap::default(),
                by_key: FxHashMap::default(),
                entries: Vec::new(),
                room,
            };
            RuntimeDocs(std::rc::Rc::new(std::cell::RefCell::new(table)))
        }

        /// The statements of the document parsed from `text` under `base` (by `parse`),
        /// with its blanks standardized apart; `Ok(None)` when `parse` fails or `admit`
        /// refuses the standardized formula's size, `Err` when the table refuses the
        /// document. `admit` gets that size ([`formula_bytes`] of the statements once
        /// every blank label carries its prefix) computed from the parsed statements,
        /// before any label is rewritten and before the table takes the document.
        fn formula(
            &self,
            text: &str,
            base: &str,
            parse: impl FnOnce() -> Option<Vec<[Term; 3]>>,
            admit: impl FnOnce(usize) -> bool,
        ) -> Result<Option<Vec<[Term; 3]>>, Refusal> {
            let Some(mut ts) = parse() else { return Ok(None) };
            // Each blank label grows by the label prefix, the same length for every
            // document of the table.
            // One walk sizes the parsed statements and counts their blank labels.
            let mut blanks = 0usize;
            let parsed = ts.iter().flatten().fold(bounded::TERM_NODE_BYTES, |n, t| {
                n.saturating_add(bounded::term_bytes_with(t, || blanks += 1))
            });
            let grown = blanks.saturating_mul(self.0.borrow().label_prefix_len());
            let bytes = parsed.saturating_add(grown);
            if !admit(bytes) {
                return Ok(None);
            }
            // A document with no blank has nothing to standardize apart (and needs no key).
            if blanks == 0 {
                return Ok(Some(ts));
            }
            let mut t = self.0.borrow_mut();
            let prefix = t.prefix_for(text, base)?;
            // In place: only the blank labels are rewritten, nothing else is copied.
            fn go(t: &mut Term, p: &str) {
                match t {
                    Term::Blank(l) => {
                        let mut scoped = String::with_capacity(p.len() + l.len());
                        scoped.push_str(p);
                        scoped.push_str(l);
                        *l = scoped;
                    }
                    Term::List(ms) => ms.iter_mut().for_each(|m| go(m, p)),
                    Term::Formula(rs) => rs.iter_mut().flatten().for_each(|m| go(m, p)),
                    Term::Triple(tr) => tr.iter_mut().for_each(|m| go(m, p)),
                    _ => {}
                }
            }
            ts.iter_mut().flatten().for_each(|t| go(t, prefix));
            debug_assert_eq!(formula_bytes(ts.iter()), bytes, "the admitted size is the size");
            Ok(Some(ts))
        }
    }

    /// The hex digits of a scope key in a label prefix.
    const KEY_HEX: usize = 16;

    impl DocTable {
        /// The length of every label prefix `{prefix}{key}_` of this table.
        fn label_prefix_len(&self) -> usize {
            self.prefix.len() + KEY_HEX + 1
        }

        /// The label prefix for the blanks of the document parsed from `text` under
        /// `base`; `Err` when another document has its key or the table is full (the
        /// table is then unchanged).
        fn prefix_for(&mut self, text: &str, base: &str) -> Result<&str, Refusal> {
            let digest = runtime_doc_digest(text, base);
            if let Some(&at) = self.by_doc.get(&digest) {
                return Ok(&self.entries[at as usize].prefix);
            }
            let key = scope_key(&digest);
            let at = match self.by_key.get(&key) {
                Some(&at) if self.entries[at as usize].digest == digest => at,
                Some(_) => return Err(Refusal::Collision),
                None => {
                    if self.entries.len() >= self.room {
                        return Err(Refusal::Full);
                    }
                    let mut prefix = String::with_capacity(self.label_prefix_len());
                    prefix.push_str(&self.prefix);
                    sparq_core::hex::encode_into(&digest[..8], false, &mut prefix);
                    prefix.push('_');
                    debug_assert_eq!(prefix.len(), self.label_prefix_len());
                    // An index; `room` keeps the table far below u32::MAX entries.
                    let at = u32::try_from(self.entries.len()).map_err(|_| Refusal::Full)?;
                    self.entries.push(DocEntry { digest, prefix });
                    self.by_key.insert(key, at);
                    at
                }
            };
            self.by_doc.insert(digest, at);
            Ok(&self.entries[at as usize].prefix)
        }

        /// The bytes the table keeps per document: the same for every document,
        /// whatever its text and base.
        #[cfg(test)]
        fn bytes_per_entry(&self) -> Vec<usize> {
            let slot = std::mem::size_of::<([u8; 32], u32)>() + std::mem::size_of::<(u64, u32)>();
            let entry = std::mem::size_of::<DocEntry>() + slot;
            self.entries.iter().map(|e| entry + e.prefix.capacity()).collect()
        }
    }

    /// Whether `label` has the exact shape of a standardized runtime blank:
    /// `__rp{k}_{key}_<label>` with `k` decimal digits and `key` 16 lowercase hex digits
    /// ([`runtime_doc_digest`]).
    pub(super) fn is_runtime_label(label: &str) -> bool {
        let Some(rest) = label.strip_prefix("__rp") else { return false };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Some(rest) = rest[digits..].strip_prefix('_') else { return false };
        let key = rest.as_bytes().get(..16);
        digits > 0
            && key.is_some_and(|k| k.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            && rest.as_bytes().get(16) == Some(&b'_')
    }

    /// The 8-byte scope key of a document: the first 8 bytes of its digest.
    fn scope_key(digest: &[u8; 32]) -> u64 {
        #[cfg(test)]
        if table_tests::SAME_KEY.with(std::cell::Cell::get) {
            return 0;
        }
        u64::from_be_bytes(digest[..8].try_into().expect("8 bytes"))
    }

    /// The SHA-256 digest of a document parsed at run time: SHA-256 over
    /// `"sparq-n3-runtime-doc\0"`, then the UTF-8 `text` and the UTF-8 `base`, each
    /// preceded by its byte length as a big-endian `u64`. Its first 8 bytes, as 16
    /// lowercase hex digits, are the document's scope key in its blank labels. Specified
    /// (not a std hasher), so the key is the same on every build: it reaches exported
    /// labels, proof keys and provenance IRIs.
    fn runtime_doc_digest(text: &str, base: &str) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b"sparq-n3-runtime-doc\0");
        for part in [text, base] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part.as_bytes());
        }
        h.finalize().into()
    }

    /// The scope key of a document parsed at run time ([`runtime_doc_digest`]).
    #[cfg(test)]
    pub(crate) fn runtime_doc_key(text: &str, base: &str) -> String {
        sparq_core::hex::encode(&runtime_doc_digest(text, base)[..8])
    }

    impl RunShared {
        /// The shared state of one top-level run drawing on `runtime`.
        pub(super) fn new(runtime: RuntimeDocs) -> VisitedDocs {
            let shared = RunShared {
                docs: FxHashSet::default(),
                runtime,
                nodes: FxHashMap::default(),
                ids: FxHashMap::default(),
                scope_salt: 0,
            };
            std::rc::Rc::new(std::cell::RefCell::new(shared))
        }

        /// Is the specified application (or any application for `None`) live at `at`?
        /// Registered siblings and completed producers are not live ancestors.
        pub(super) fn live_application(&self, mut at: u64, application: Option<u64>) -> Option<u64> {
            while let Some(key) = self.nodes.get(&at) {
                match *key {
                    NodeKey::Site { parent, site, .. } => {
                        if application.is_none_or(|id| at == id) {
                            return Some(site);
                        }
                        at = parent;
                    }
                    NodeKey::Step { parent, .. } => at = parent,
                    NodeKey::Root { .. } => break,
                }
            }
            None
        }

        /// The fingerprint of the proof-tree node `key` names: its fold
        /// ([`NodeKey::fold`]), registered against `key` so it can never name a second,
        /// different key ([`RunShared::nodes`]).
        ///
        /// `Err(NodeFault::Collision)` when another key already holds that fold, and
        /// `Err(NodeFault::Full)` when the run has named [`bounded::proof_nodes`] nodes.
        /// Both fail the run: handing the fold out anyway would merge two
        /// standardize-apart spaces, and growing the table without an allowance would let
        /// a search of unbounded width keep memory.
        pub(super) fn node(&mut self, key: NodeKey, room: usize) -> Result<u64, NodeFault> {
            self.node_at(key, key.fold(), room)
        }

        /// [`RunShared::node`] with `key`'s fold already computed, for the one caller that
        /// has to check the fold before it uses it and then register it after
        /// ([`super::backward_prove`]): folding the same key three times per candidate site
        /// was pure repeat work. `fold` must be `key.fold()`, which the assert pins.
        pub(super) fn node_at(
            &mut self,
            key: NodeKey,
            fold: u64,
            room: usize,
        ) -> Result<u64, NodeFault> {
            debug_assert_eq!(fold, key.fold(), "node_at was given a fold that is not this key's");
            if let Some(prev) = self.nodes.get(&fold) {
                return if *prev == key { Ok(fold) } else { Err(NodeFault::Collision) };
            }
            if self.registered() >= room {
                return Err(NodeFault::Full);
            }
            self.nodes.insert(fold, key);
            Ok(fold)
        }

        /// Whether `key`'s fold is held by a DIFFERENT key already: what [`RunShared::node`]
        /// would refuse, asked without charging the allowance or inserting anything, so a
        /// caller that uses a fold before it registers it can refuse the collision at the
        /// point of USE ([`super::BwCtx::conflicts`]).
        /// `fold` must be `key.fold()`, which the assert pins.
        pub(super) fn conflicts(&self, key: &NodeKey, fold: u64) -> bool {
            debug_assert_eq!(fold, key.fold(), "conflicts was given a fold that is not this key's");
            self.nodes.get(&fold).is_some_and(|prev| prev != key)
        }

        /// The id of the string identity `canon`, registered against it so it can never
        /// name a second, different string ([`RunShared::ids`]). The same refusals as
        /// [`RunShared::node`], and the same allowance: this is how a goal or a nested
        /// closure's formula enters a [`NodeKey`] EXACTLY rather than as a bare fold.
        ///
        /// `canon` is taken BY VALUE because the table keeps it on the registering call:
        /// borrowing it meant copying the whole canonical key again into the table, once
        /// per distinct goal of the run, and every caller here builds it to hand over.
        pub(super) fn intern(&mut self, canon: String, room: usize) -> Result<u64, NodeFault> {
            let fold = super::serialize::fnv1a64(&canon);
            if let Some(prev) = self.ids.get(&fold) {
                return if *prev == canon { Ok(fold) } else { Err(NodeFault::Collision) };
            }
            if self.registered() >= room {
                return Err(NodeFault::Full);
            }
            self.ids.insert(fold, canon);
            Ok(fold)
        }

        /// Everything this run has registered, nodes and string identities together: what
        /// the allowance counts, since both tables live as long as the run.
        fn registered(&self) -> usize {
            self.nodes.len() + self.ids.len()
        }

        /// How many proof-tree nodes this run has named ([`RunShared::nodes`]).
        #[cfg(test)]
        pub(super) fn node_count(&self) -> usize {
            self.nodes.len()
        }

        /// Everything this run has registered, nodes and string identities together: what
        /// the allowance counts ([`RunShared::registered`]).
        #[cfg(test)]
        pub(super) fn registered_count(&self) -> usize {
            self.registered()
        }

        /// Registers `canon` under `fold`, whatever its own fold is: how a test forces an
        /// id collision, as [`RunShared::force_node_fold`] does for a node.
        #[cfg(test)]
        pub(super) fn force_id_fold(&mut self, fold: u64, canon: &str) {
            self.ids.insert(fold, canon.to_string());
        }

        /// Registers `key` under `fold`, whatever `key`'s own fold is: how a test forces
        /// the collision a 64-bit fold makes possible but a run is very unlikely to meet.
        #[cfg(test)]
        pub(super) fn force_node_fold(&mut self, fold: u64, key: NodeKey) {
            self.nodes.insert(fold, key);
        }

        /// The salt every root identity of the closure now running carries
        /// ([`RunShared::scope_salt`]).
        pub(super) fn scope_salt(&self) -> u64 {
            self.scope_salt
        }

        /// Makes `salt` the scope salt and hands back the one it replaced, for the caller
        /// to put back when its closure ends.
        pub(super) fn swap_scope_salt(&mut self, salt: u64) -> u64 {
            std::mem::replace(&mut self.scope_salt, salt)
        }

        /// The shared state of a top-level run over `sources`, with a table of its own.
        pub(super) fn for_sources(sources: &[&parser::Parsed]) -> VisitedDocs {
            RunShared::new(RuntimeDocs::for_sources(sources))
        }

        /// [`RuntimeDocs::formula`] on the run's table.
        pub(super) fn parsed_formula(
            &self,
            text: &str,
            base: &str,
            parse: impl FnOnce() -> Option<Vec<[Term; 3]>>,
            admit: impl FnOnce(usize) -> bool,
        ) -> Result<Option<Vec<[Term; 3]>>, Refusal> {
            self.runtime.formula(text, base, parse, admit)
        }
    }

    #[cfg(test)]
    mod table_tests {
        use super::{Refusal, RuntimeDocs, Term};

        std::thread_local! {
            /// Gives every document the same scope key, forcing a key collision.
            pub(super) static SAME_KEY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }

        /// Two different documents sharing a scope key are told apart by their full
        /// digest: the second is refused, while the first, met again, keeps its prefix.
        #[test]
        fn a_scope_key_collision_is_refused_and_a_known_document_is_kept() {
            SAME_KEY.with(|c| c.set(true));
            let t = RuntimeDocs::with_room("__rp0_".into(), 10);
            let a = t.formula("a", "", doc, |_| true);
            let b = t.formula("b", "", doc, |_| true);
            let again = t.formula("a", "", doc, |_| true);
            SAME_KEY.with(|c| c.set(false));
            assert!(matches!(b, Err(Refusal::Collision)));
            assert_eq!(a.ok().flatten(), again.ok().flatten());
            assert_eq!(t.0.borrow().entries.len(), 1);
        }


        /// A document of `text` whose one blank is `_:x`.
        fn doc() -> Option<Vec<[Term; 3]>> {
            let iri = |s: &str| Term::Iri(s.to_string());
            Some(vec![[Term::Blank("x".into()), iri("http://ex/p"), iri("http://ex/o")]])
        }

        /// When full the table refuses a new document without taking it, and still
        /// serves the documents it holds.
        #[test]
        fn a_full_table_refuses_without_inserting() {
            let t = RuntimeDocs::with_room("__rp0_".into(), 2);
            let a = t.formula("a", "", doc, |_| true).ok().flatten().expect("a");
            assert!(t.formula("b", "", doc, |_| true).is_ok());
            assert!(matches!(t.formula("c", "", doc, |_| true), Err(Refusal::Full)));
            assert_eq!(t.0.borrow().entries.len(), 2);
            assert_eq!(t.formula("a", "", doc, |_| true).ok().flatten(), Some(a));
            assert!(matches!(t.formula("c", "", doc, |_| true), Err(Refusal::Full)));
        }

        /// `admit` gets the size the formula has once standardized apart, and a refusal
        /// leaves the table without the document (nothing was prefixed).
        #[test]
        fn admit_sees_the_standardized_size_before_the_table_takes_the_document() {
            let t = RuntimeDocs::with_room("__rp0_".into(), 10);
            let mut seen = 0;
            let refused = t.formula("a", "", doc, |n| {
                seen = n;
                false
            });
            assert!(matches!(refused, Ok(None)));
            assert!(t.0.borrow().entries.is_empty());
            let kept = t.formula("a", "", doc, |_| true).ok().flatten().expect("kept");
            assert_eq!(super::formula_bytes(kept.iter()), seen);
            assert_eq!(t.0.borrow().entries.len(), 1);
        }

        /// The table keeps the same number of bytes for a one-byte text as for a
        /// megabyte one (and for a long base).
        #[test]
        fn an_entry_does_not_grow_with_its_document() {
            let t = RuntimeDocs::with_room("__rp0_".into(), 10);
            let big = "y".repeat(1 << 20);
            for (text, base) in [("a", ""), (big.as_str(), ""), ("a", big.as_str())] {
                assert!(t.formula(text, base, doc, |_| true).is_ok());
            }
            let sizes = t.0.borrow().bytes_per_entry();
            assert_eq!(sizes.len(), 3);
            assert!(sizes.iter().all(|&n| n == sizes[0]), "{sizes:?}");
        }
    }
}

/// A stable structural key for a quoted formula, used by the import-cycle guard
/// ([`VisitedDocs`]) to recognise a closure that is already in progress up the stack.
fn formula_key(ts: &[[Term; 3]]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    ts.hash(&mut h);
    h.finish()
}

/// Goal-directed context: the document's backward (`<=`) rules; it also carries the
/// document base, the optional [`Resolver`] for the document-access builtins, and the
/// import-cycle guard ([`VisitedDocs`]). Standardizing a rule application apart (so two
/// applications of one rule do not capture each other's bindings, or merge each other's
/// derived facts) is deliberately not a COUNTER on this context: it is a function of where
/// the application sits in the proof tree and of the goal it is proving ([`BwPath`]). What
/// the context does hold for it is this evaluation's scope number and the fingerprints it
/// has handed out.
struct BwCtx<'a> {
    rules: &'a [Rule],
    /// Asserted forward rules, visible only to quantified implication patterns.
    implications: Vec<[Term; 3]>,
    #[cfg(feature = "explain")]
    record_evidence: bool,
    base: String,
    resolver: Option<&'a Resolver>,
    visited: VisitedDocs,
    /// The run's [`NegationCycles`] policy, inherited by nested `log:conclusion` closures.
    cycles: NegationCycles,
    /// The first error a nested closure met, or the first refusal of [`negation_gate`]; it
    /// fails the enclosing run.
    nested_error: std::cell::RefCell<Option<String>>,
    /// Why a search of this run (or of a nested closure it reached) was cut short, if one
    /// was ([`Truncation`]).
    truncated: Truncation,
    /// The current round's join-work allowance ([`bounded::JoinWork`]): every binding row
    /// a premise of this run produces, and every rule firing, is charged to it.
    work: bounded::JoinWork,
    /// This evaluation's scope number, the innermost chunk of every [`BwPath`] it mints: a
    /// query's premise evaluation, a top-level closure and a nested `log:conclusion` closure
    /// each number their rules from zero, so without it their names would collide.
    scope: u64,
    /// The salt the root identities of THIS evaluation carry, read from the run when the
    /// context was made ([`run_shared::RunShared::scope_salt`]): `0` at the top level, and
    /// the nested document's own formula key inside a `log:conclusion` closure, so two
    /// sibling nested closures at one nesting depth do not share a scope.
    scope_salt: u64,
    /// How many builtin filters met operands that no single answer is right for
    /// ([`Verdict::Undecided`], GH #7733). Such a row is dropped, so the solutions a
    /// negation or aggregation reads may lack it: each compares this count around its
    /// inner search ([`BwCtx::undecided_since`]).
    undecided: std::cell::Cell<u64>,
}

impl BwCtx<'_> {
    /// Whether a builtin filter was left undecided after the count read `before`.
    fn undecided_since(&self, before: u64) -> bool {
        self.undecided.get() != before
    }

    /// Counts a row that was dropped without an answer ([`BwCtx::undecided`]).
    fn left_undecided(&self) {
        self.undecided.set(self.undecided.get() + 1);
    }

    /// The statements `parse` makes of the document parsed at run time from `text` (under
    /// `base`), with its blanks standardized apart through the run's table
    /// ([`run_shared::RunShared::parsed_formula`]). `None` when the text does not parse,
    /// when `admit` refuses the size the standardized formula will have (checked before
    /// any label is rewritten), or when the table refuses the document (the refusal
    /// fails the run).
    fn runtime_formula(
        &self,
        text: &str,
        base: &str,
        parse: impl FnOnce() -> Option<Vec<[Term; 3]>>,
        admit: impl FnOnce(usize) -> bool,
        pending: &bounded::Pending,
    ) -> Option<Vec<[Term; 3]>> {
        let visited = self.visited.clone();
        let made = visited.borrow().parsed_formula(text, base, parse, admit);
        let e = match made {
            Ok(ts) => return ts,
            Err(run_shared::Refusal::Collision) => "n3: two documents parsed at run time share a \
                 blank-node scope key; refused rather than let their blank nodes alias"
                .to_string(),
            Err(run_shared::Refusal::Full) => bounded::runtime_docs_exceeded(pending),
        };
        self.nested_error.borrow_mut().get_or_insert(e);
        None
    }

    /// Use a budgeted or fallible step's result, recording a cut on the run
    /// ([`bounded::settle`]).
    fn settle<T>(&self, b: Bounded<T>) -> T {
        settle(&self.truncated, b)
    }
}

/// The ONE gate every negation and aggregation evaluation of the text engine passes
/// (`log:notIncludes`, `log:collectAllIn`, `log:forAllIn`, any scope), called after its
/// inner search: the set it read is complete only if the run is stratified (checked
/// before any matching by [`strata::stratify`]) and no search was cut short
/// ([`Truncation`]). Otherwise, unless the caller opted in to
/// [`NegationCycles::SinglePass`], the evaluation is refused: the binding is dropped and
/// the run fails with the reason (or, when a limit refused the run, with that refusal,
/// which the run returns anyway). Truncation is sticky and only grows, so a cut search
/// that happened before the negation, or during its inner search, is always seen here;
/// a later cut cannot change a set a stratified negation already read.
fn negation_gate(bw: &BwCtx) -> bool {
    let Some(why) = bw.truncated.get() else {
        return true;
    };
    if bw.cycles == NegationCycles::SinglePass {
        return true;
    }
    // A run refused by its ClosureLimits fails with that refusal, which names the limit.
    if bw.truncated.refusal().is_some() {
        return false;
    }
    bw.nested_error.borrow_mut().get_or_insert_with(|| {
        format!(
            "n3: refused a negation or aggregation (log:notIncludes / log:collectAllIn / \
             log:forAllIn) over an incomplete set: {why}, so missing facts would read as \
             absent. Opt in to NegationCycles::SinglePass to accept the incomplete result."
        )
    });
    false
}

impl<'a> BwCtx<'a> {
    /// A context sharing `visited` with the run it belongs to.
    fn new(rules: &'a [Rule], truncated: Truncation, visited: VisitedDocs) -> BwCtx<'a> {
        let (visited_depth, scope_salt) = {
            let shared = visited.borrow();
            (shared.docs.len() as u64, shared.scope_salt())
        };
        BwCtx {
            rules,
            implications: Vec::new(),
            #[cfg(feature = "explain")]
            record_evidence: false,
            base: String::new(),
            resolver: None,
            visited,
            cycles: NegationCycles::Reject,
            nested_error: std::cell::RefCell::new(None),
            work: bounded::JoinWork::forward(&truncated),
            truncated,
            // Each nesting level of `log:conclusion` closures gets its own even scope
            // number; `query_terms_in` makes a query's evaluation odd (see `BwPath`).
            scope: visited_depth * 2,
            scope_salt,
            undecided: std::cell::Cell::new(0),
        }
    }

    /// The fingerprint of the proof-tree node `key` names, registered for the whole run
    /// ([`run_shared::RunShared::node`]). `None` when a DIFFERENT key already holds that
    /// fold, or when the run has named as many nodes as [`bounded::proof_nodes`] allows:
    /// either way the run fails rather than let two derivations share one
    /// standardize-apart space, or the table grow with the search.
    fn node(&self, key: NodeKey) -> Option<u64> {
        let made = self.visited.borrow_mut().node(key, bounded::proof_nodes(&self.truncated));
        self.registered(made)
    }

    /// The id of the string identity `canon`, interned for the whole run
    /// ([`run_shared::RunShared::intern`]): how a goal and a nested closure's formula enter
    /// a [`NodeKey`] exactly instead of as a bare, unchecked fold. The same refusals as
    /// [`BwCtx::node`].
    fn intern(&self, canon: String) -> Option<u64> {
        let made = self.visited.borrow_mut().intern(canon, bounded::proof_nodes(&self.truncated));
        self.registered(made)
    }

    /// A registration's answer, with either refusal recorded on the run.
    fn registered(&self, made: Result<u64, run_shared::NodeFault>) -> Option<u64> {
        match made {
            Ok(fold) => Some(fold),
            Err(run_shared::NodeFault::Collision) => {
                self.nested_error.borrow_mut().get_or_insert_with(|| {
                    "n3: two backward proof-tree nodes, or two of the identities their \
                     fingerprints are built from, share one 64-bit fold; refused rather \
                     than let their standardized-apart variables alias"
                        .to_string()
                });
                None
            }
            Err(run_shared::NodeFault::Full) => {
                let e = bounded::proof_nodes_exceeded(&self.truncated);
                self.nested_error.borrow_mut().get_or_insert(e);
                None
            }
        }
    }

    /// The root of rule `ri`'s proof trees in this evaluation: the fingerprint of its own
    /// premise evaluation, which carries the evaluation's scope ([`BwCtx::scope`]) and its
    /// salt ([`BwCtx::scope_salt`]), so a query, a top-level closure, a nested
    /// `log:conclusion` closure and a SIBLING nested closure at the same depth cannot name
    /// one node alike.
    fn root_path(&self, ri: usize) -> Option<BwPath> {
        let key = NodeKey::Root { scope: self.scope, salt: self.scope_salt, rule: ri as u64 };
        if self.unnamed() {
            return Some(BwPath::at(key.fold()));
        }
        self.node(key).map(BwPath::at)
    }

    /// Whether this evaluation can mint no proof-node NAME, because it has no `<=` rule for
    /// [`backward_prove`] to apply: its paths are then handed out unregistered
    /// ([`BwCtx::root_path`], [`BwPath::child`]) and the run's node accounting is untouched.
    /// A path is registered so that two keys cannot share one fold and alias their
    /// standardize-apart spaces; with no backward rule no variable is ever renamed after a
    /// fold, so there is no space to alias — while charging those paths to the allowance made
    /// a forward-only run refusable inside its own limits, one root per rule per round
    /// (GH #6844 review round 5). The paths' folds are the same either way, so what a later
    /// round or a sibling evaluation names is unchanged.
    fn unnamed(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether `key`'s fold is already registered to a DIFFERENT key, which fails the run
    /// (the same refusal as [`BwCtx::node`], recorded here): the caller asks BEFORE it uses
    /// the fold, because a fold used to rename variables and only registered afterwards
    /// would, on a collision with an ancestor, be caught by neither — the renamed variables
    /// would be the ancestor's, the caller's inherited bindings would capture them,
    /// unification would fail and the site would be skipped with no error at all
    /// (GH #6844 review round 5).
    fn conflicts(&self, key: NodeKey, fold: u64) -> bool {
        if self.unnamed() || !self.visited.borrow().conflicts(&key, fold) {
            return false;
        }
        self.registered(Err(run_shared::NodeFault::Collision));
        true
    }

    /// [`BwCtx::node`] with `key`'s fold already in hand ([`run_shared::RunShared::node_at`]).
    fn node_at(&self, key: NodeKey, fold: u64) -> Option<u64> {
        let made =
            self.visited.borrow_mut().node_at(key, fold, bounded::proof_nodes(&self.truncated));
        self.registered(made)
    }
}

/// One derivation step: a `conclusion` triple was produced by rule `rule` (its index in the
/// document's rule order) from the ground `premises` (the supporting facts under the binding;
/// premise atoms proven by backward rules are not themselves facts and are not listed).
///
/// `conclusion_key` / `premise_keys` are the same facts' N3 identity keys
/// ([`serialize::statement_keys`]), taken from the N3 TERMS before list expansion and
/// interning — the ids alone cannot recover them (`()` interns as `rdf:nil`, a list as a
/// fresh blank chain, and the dictionary normalizes literal fields). Proof trees built
/// from these steps (`explain::n3_proof_tree`) take their node keys from here, so they
/// agree with `MaterializedN3Graph::why` on every fact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofStep {
    pub conclusion: [Id; 3],
    pub rule: usize,
    pub premises: Vec<[Id; 3]>,
    pub conclusion_key: [String; 3],
    pub premise_keys: Vec<[String; 3]>,
}

/// Parse N3 `src`, run the rule closure, and return the entailed GROUND triples interned into
/// `dict`, including asserted facts. Deduplication precedes interning, so distinct
/// N3 facts can yield identical ID triples. List values share `rdf:first` and
/// `rdf:rest` chains whose triples follow the facts.
///
/// Store-scoped negation-as-failure (`log:notIncludes`, `log:collectAllIn`, `log:forAllIn`
/// over the current store) is STRATIFIED automatically: a rule that negates or aggregates
/// over a predicate the same document derives runs only after every rule deriving it has
/// reached its fixpoint. Anything the analysis cannot pin to one predicate counts as
/// EVERY predicate: a variable conclusion or premise predicate, a clause supplied through
/// a variable, and a nested closure (`log:conclusion`, `log:supports`). List builtins
/// depend on the `rdf:first`/`rdf:rest` triples they walk. A document whose negation
/// sits on a dependency cycle (including one through such an unknown dependency) cannot
/// be stratified and is REJECTED with an error naming the cycle, and so is a nested
/// closure over such a formula; [`reason_n3_with_cycles`] and
/// [`reason_n3_terms_with_cycles`] opt in to failing closed or to the legacy single-pass
/// evaluation instead ([`NegationCycles`]).
/// Dependencies are tracked per predicate, and per class for `rdf:type` with a constant
/// class: negating `?i a :Flagged` from a rule that concludes `?i a :Clean` is two strata,
/// while an `rdf:type` atom with a variable class still overlaps every class.
///
/// A negation or aggregation also refuses to read a store that some search of the run
/// cut short (the backward proof depth limit, the formula containment budget, the data
/// list walk cap, a nested closure left unclosed by the import-cycle guard): the run
/// fails rather than read missing facts as absent. Only
/// [`NegationCycles::SinglePass`] accepts that incomplete result.
///
/// # Errors
///
/// Returns an error for unsupported quantifier placements, parse failures, closure
/// limits, negation cycles, incomplete negation reads or terms without a dictionary
/// representation. Use [`reason_n3_terms`] for universal or formula-valued facts.
///
/// A rule `{ … } => false` says what must not hold. When its premise holds in the closure,
/// the run fails with an error that starts with `n3: inference fuse` and shows the premise
/// with its values. The compiled subset rejects boolean implications at compile time.
/// The text engine ignores rules inside quoted formulae and rules derived by other rules.
pub fn reason_n3(dict: &mut Dict, src: &str) -> Result<Vec<[Id; 3]>, String> {
    reason_n3_in(dict, src, NegationCycles::Reject, &Truncation::top_level())
}

/// As [`reason_n3`], choosing what happens to rules that negate through a dependency
/// cycle ([`NegationCycles`]) instead of rejecting the document. Opting in to
/// [`NegationCycles::SinglePass`] is for rule sets whose caller already guarantees the
/// negated predicates are complete (for example by running the rules as their own
/// explicit stratum); the cycle diagnostic is available from
/// [`reason_n3_terms_with_cycles`].
pub fn reason_n3_with_cycles(
    dict: &mut Dict,
    src: &str,
    cycles: NegationCycles,
) -> Result<Vec<[Id; 3]>, String> {
    reason_n3_in(dict, src, cycles, &Truncation::top_level())
}

/// As [`reason_n3_with_cycles`], under the caller's forward-closure allowance
/// ([`ClosureLimits`]) instead of [`ClosureLimits::default`]. A closure that spends it
/// fails with an error naming the limit.
pub fn reason_n3_with_limits(
    dict: &mut Dict,
    src: &str,
    cycles: NegationCycles,
    limits: ClosureLimits,
) -> Result<Vec<[Id; 3]>, String> {
    reason_n3_in(dict, src, cycles, &Truncation::top_level_with(limits))
}

/// [`reason_n3_with_cycles`] recording into the caller's run record `truncated`.
fn reason_n3_in(
    dict: &mut Dict,
    src: &str,
    cycles: NegationCycles,
    truncated: &Truncation,
) -> Result<Vec<[Id; 3]>, String> {
    // No derivation tracking or proof-step interning for plain materialization.
    Ok(materialize_n3::<NoKeys>(dict, src, cycles, truncated, StepMode::None)?.closure)
}

fn materialize_n3<K: KeyMode>(
    dict: &mut Dict,
    src: &str,
    cycles: NegationCycles,
    truncated: &Truncation,
    mode: StepMode,
) -> Result<N3ProofRun, String> {
    let parsed = bounded::parse_n3(src, "", truncated)?;
    materialize_parsed::<K>(dict, parsed, cycles, truncated, mode)
}

fn materialize_parsed<K: KeyMode>(
    dict: &mut Dict,
    parsed: parser::Parsed,
    cycles: NegationCycles,
    truncated: &Truncation,
    mode: StepMode,
) -> Result<N3ProofRun, String> {
    // The borrowing paths take every statement for a fact.
    let only_facts = !parsed.facts.iter().any(|f| parser::boolean_rule(f).is_some());
    // Borrow only distinct assertions. On a repeat, let the index consume the
    // original sequence and drop duplicates before list expansion and interning.
    if only_facts && parsed.rules.is_empty() && parsed.backward_rules.is_empty() {
        if let Some((unique, atomic)) = FactSet::unique_assertions(&parsed.facts) {
            // Even an empty document runs one closing round. Check the distinct
            // fact count and deadline before writing anything to the dictionary.
            bounded::ClosureRounds::forward(truncated).round(unique.len(), truncated)?;
            return intern_rows::<K>(dict, unique.iter().copied(), || atomic, &[]);
        }
    }
    if !K::COLLECT
        && only_facts
        && mode == StepMode::None
        && !parsed.rules.is_empty()
        && parsed.backward_rules.is_empty()
        && bounded::JoinWork::forward(truncated).is_unbounded()
    {
        let all = if let Some(plan) = PathPlan::detect(&parsed) {
            Some(borrowed_paths(&parsed.facts, plan, truncated)?)
        } else if let Some(rules) = ProjectionRule::program(&parsed) {
            Some(borrowed_projections(&parsed.facts, &rules, truncated)?)
        } else if let Some(rules) = BorrowedRule::program(&parsed) {
            Some(borrowed_program(&parsed.facts, &rules, truncated)?)
        } else {
            None
        };
        if let Some(all) = all {
            return intern_atomic(dict, all.iter().copied());
        }
    }
    let (facts, steps, _) =
        run_closure(parsed, None, None, truncated, mode, cycles, None)?.top_level();
    intern_closure::<K>(dict, &facts, &steps)
}

/// Reuse the chainer's generator-edge plans, including in mixed programs.
#[cfg(feature = "rif-core")]
pub(crate) fn transitive_rule(rule: &Rule) -> bool {
    Composition::recursive(rule).is_some_and(|chain| chain.transitive())
}

/// Use the same fast paths and structural matching as parsed N3.
#[cfg(feature = "rif-core")]
pub(crate) fn structural_closure(
    dict: &mut Dict,
    parsed: parser::Parsed,
    run: &Truncation,
) -> Result<Vec<[Id; 3]>, String> {
    materialize_parsed::<NoKeys>(dict, parsed, NegationCycles::Reject, run, StepMode::None)
        .map(|result| result.closure)
}

// The scheduler scans this map to append new generators. Borrowed
// triples hash like the owned rows, preserving that traversal order.
type GeneratorMarks<R> = FxHashMap<R, bool>;

type BorrowedFact<'a> = [&'a Term; 3];

/// A single stored atom binds two distinct variables. Its conclusion
/// selects endpoints or atomic constants without constructing a binding.
struct ProjectionRule<'a> {
    input: &'a Term,
    output: &'a Term,
    endpoints: [Projection<'a>; 2],
}

impl<'a> ProjectionRule<'a> {
    fn detect(rule: &'a Rule) -> Option<Self> {
        let [[s @ Term::Var(x), input @ Term::Iri(_), o @ Term::Var(y)]] = rule.premise.as_slice()
        else {
            return None;
        };
        let [[a, output @ Term::Iri(_), b]] = rule.conclusion.as_slice() else {
            return None;
        };
        if x == y
            || unbindable_var(x)
            || unbindable_var(y)
            || premise_universal(x)
            || premise_universal(y)
            || !matches!(relation(input), Relation::Stored)
        {
            return None;
        }
        let vars = [s, o];
        Some(Self {
            input,
            output,
            endpoints: [Projection::of(a, &vars)?, Projection::of(b, &vars)?],
        })
    }

    fn program(parsed: &'a parser::Parsed) -> Option<Vec<Self>> {
        // Projection hashes every input predicate each round. For long IRIs
        // let the scheduler compare predicates directly on sparse deltas.
        let rules = parsed
            .rules
            .iter()
            .map(|r| Self::detect(r).filter(|rule| BoundTerm::fits_inline(rule.input)))
            .collect::<Option<_>>()?;
        parsed
            .facts
            .iter()
            .flatten()
            .all(is_atomic)
            .then_some(rules)
    }
}

enum BorrowedRule<'a> {
    Project(ProjectionRule<'a>),
    Path(Composition<'a>),
}

// Leave late starts to the scheduler before scanning all the facts.
fn has_early_start(parsed: &parser::Parsed, starts: impl Fn(&Term) -> bool) -> bool {
    parsed.facts.iter().take(16).any(|[_, p, _]| starts(p))
}

impl<'a> BorrowedRule<'a> {
    fn program(parsed: &'a parser::Parsed) -> Option<Vec<Self>> {
        // Leave single joins and projection-only programs to their
        // dedicated evaluators, including their decline paths.
        if parsed.rules.len() < 2 || !parsed.rules.iter().any(|r| r.premise.len() == 2) {
            return None;
        }
        let mut rules = Vec::new();
        let mut outputs = HashMap::new();
        let mut path_first = false;
        let mut paths = 0;
        for rule in &parsed.rules {
            let (input, output, transitive) = if let Some(projection) = ProjectionRule::detect(rule)
            {
                if !BoundTerm::fits_inline(projection.input) {
                    return None;
                }
                let (input, output) = (projection.input, projection.output);
                rules.push(Self::Project(projection));
                (input, output, false)
            } else {
                // Grouping probes every path each round, even when its fixed
                // edge predicate is absent. Bound that cost on sparse deltas.
                paths += 1;
                if paths > 16 {
                    return None;
                }
                let path = Composition::recursive(rule)?;
                path_first |= path.predicates[0] == path.output;
                rules.push(Self::Path(path));
                (path.output, path.output, path.transitive())
            };
            if !BoundTerm::fits_inline(output) {
                return None;
            }
            // Mixing transitive and ordinary producers of the same
            // predicate requires promotion of new generators.
            let (kind, started) = outputs.entry(output).or_insert((transitive, false));
            if *kind != transitive {
                return None;
            }
            // A path can start from assertions or a projection, in either
            // rule order. A fixed edge alone cannot start a path.
            *started = *started || has_early_start(parsed, |p| p == input);
        }
        // Leave fixed-edge-first scans to the scheduler unless another
        // path needs the shared indexes from its first round.
        if !path_first {
            return None;
        }
        // A path extends through a fixed predicate or through its own
        // asserted generators. Projections may read any growing relation.
        for rule in &rules {
            if let Self::Path(path) = rule {
                if !outputs[path.output].1 {
                    return None;
                }
                for p in path.predicates {
                    if p != path.output && (!BoundTerm::fits_inline(p) || outputs.contains_key(p)) {
                        return None;
                    }
                }
            }
        }
        // Building groups and growing their indexes rehashes terms.
        // Keep large keys on the ordinary posting path.
        parsed
            .facts
            .iter()
            .flatten()
            .all(small_atom)
            .then_some(rules)
    }
}

// Group the first predicate scans in assertion order, then each delta
// in its own hash iteration order.
#[derive(Default)]
struct InputGroups<'a> {
    groups: HashMap<&'a Term, Vec<[&'a Term; 2]>>,
}

impl<'a> InputGroups<'a> {
    fn new(rules: &[ProjectionRule<'a>]) -> Self {
        let mut groups = HashMap::new();
        for rule in rules {
            groups.entry(rule.input).or_insert_with(Vec::new);
        }
        Self { groups }
    }

    fn record(&mut self, [s, p, o]: BorrowedFact<'a>) {
        if let Some(rows) = self.groups.get_mut(p) {
            rows.push([s, o]);
        }
    }

    fn regroup(&mut self, delta: &RoundDelta<BorrowedFact<'a>>) {
        self.groups.values_mut().for_each(Vec::clear);
        for &row in delta.iter() {
            self.record(row);
        }
    }

    fn visit(&self, rules: &[ProjectionRule<'a>], mut emit: impl FnMut(BorrowedFact<'a>)) {
        for rule in rules {
            for row in &self.groups[rule.input] {
                let [s, o] = rule.endpoints.map(|col| col.get(row));
                emit([s, rule.output, o]);
            }
        }
    }
}

fn borrowed_projections<'a>(
    facts: &'a [[Term; 3]],
    rules: &[ProjectionRule<'a>],
    run: &Truncation,
) -> Result<FactSet<BorrowedFact<'a>>, String> {
    let mut inputs = InputGroups::new(rules);
    let all = index_borrowed(facts, |row| inputs.record(row));
    close_borrowed(all, run, |all, delta, next| {
        if delta.len() != 0 {
            inputs.regroup(delta);
        }
        // Freeze the input groups until every rule has fired. A later
        // rule can only use these conclusions in the next round.
        inputs.visit(rules, |row| all.project(row, next));
    })
}

fn borrowed_program<'a>(
    facts: &'a [[Term; 3]],
    rules: &[BorrowedRule<'a>],
    run: &Truncation,
) -> Result<FactSet<BorrowedFact<'a>>, String> {
    let mut inputs = InputGroups::default();
    let mut generators = InputGroups::default();
    for rule in rules {
        match rule {
            BorrowedRule::Project(rule) => {
                inputs.groups.entry(rule.input).or_default();
            }
            BorrowedRule::Path(path) => {
                for p in path.predicates {
                    inputs.groups.entry(p).or_default();
                }
                if path.transitive() {
                    generators.groups.entry(path.output).or_default();
                }
            }
        }
    }
    let all = index_borrowed(facts, |row| inputs.record(row));
    // Transitive seeds and forward edges follow the global scan. Reverse
    // edges and ordinary joins follow the predicate's insertion order.
    if !generators.groups.is_empty() {
        for &row in all.iter() {
            generators.record(row);
        }
    }
    let mut edges = HashMap::<_, PathEdges>::new();
    for rule in rules {
        let BorrowedRule::Path(path) = rule else {
            continue;
        };
        let [incoming, outgoing] = path.index_predicates();
        if let Some(left) = incoming {
            let incoming = &mut edges.entry(left).or_default().incoming;
            if incoming.is_empty() {
                let rows = &inputs.groups[left];
                for &[s, o] in rows {
                    PathEdges::record(incoming, o, s, rows.len());
                }
            }
        }
        if let Some(right) = outgoing {
            let outgoing = &mut edges.entry(right).or_default().outgoing;
            if outgoing.is_empty() {
                let rows = generators
                    .groups
                    .get(right)
                    .unwrap_or(&inputs.groups[right]);
                for &[s, o] in rows {
                    PathEdges::record(outgoing, s, o, rows.len());
                }
            }
        }
    }
    close_borrowed(all, run, |all, delta, next| {
        let first = delta.len() == 0;
        if !first {
            inputs.regroup(delta);
        }
        // Freeze all input groups for a round. Only the change set is
        // regrouped, even when several rules use the same adjacency.
        for rule in rules {
            let mut emit = |row| all.project(row, next);
            match rule {
                BorrowedRule::Project(rule) => inputs.visit(std::slice::from_ref(rule), emit),
                BorrowedRule::Path(path) => {
                    let [left, right] = path.sides();
                    let (rows, forward, backward) = if first && path.transitive() {
                        (&generators.groups[left], true, true)
                    } else if first {
                        (
                            &inputs.groups[path.predicates[0]],
                            !path.reversed,
                            path.reversed,
                        )
                    } else {
                        (
                            &inputs.groups[path.output],
                            left == path.output,
                            left != path.output,
                        )
                    };
                    let index = &edges[if forward { right } else { left }];
                    for &row in rows {
                        index.extend(row, path.output, forward, backward, &mut emit);
                    }
                }
            }
        }
        if first && !generators.groups.is_empty() {
            // No delta can contain a new generator for these predicates.
            for p in generators.groups.keys() {
                edges.get_mut(p).unwrap().incoming = HashMap::new();
            }
            generators = InputGroups::default();
        }
    })
}

/// A single recursive join, optionally fed by projections of fixed
/// predicates. Only its output predicate can grow.
struct PathPlan<'a> {
    chain: Composition<'a>,
    seeds: Vec<ProjectionRule<'a>>,
    // Fire these seeds before the join, then the remaining seeds.
    before: usize,
}

impl<'a> PathPlan<'a> {
    fn detect(parsed: &'a parser::Parsed) -> Option<Self> {
        let before = parsed.rules.iter().position(|r| r.premise.len() == 2)?;
        let rule = &parsed.rules[before];
        let chain = Composition::recursive(rule)?;
        // With fixed edges first, the scheduler can scan them without
        // indexing them unless a later round actually needs that index.
        if chain.predicates[0] != chain.output {
            return None;
        }
        // With more than one seed, growing the input map can repeatedly
        // hash a long predicate even when no fact matches it.
        let multiple_seeds = parsed.rules.len() > 2;
        let mut seeds = Vec::new();
        for (i, other) in parsed.rules.iter().enumerate() {
            if i != before {
                let seed = ProjectionRule::detect(other)?;
                if seed.input == chain.output
                    || seed.output != chain.output
                    || (multiple_seeds && !BoundTerm::fits_inline(seed.input))
                {
                    return None;
                }
                seeds.push(seed);
            }
        }
        // Growing a borrowed map rehashes its keys. Let the scheduler cache
        // long keys instead. Transitive paths index both ends of each edge.
        let [path, edge] = chain.predicates;
        let transitive = path == edge;
        let starts = |p: &Term| p == path || seeds.iter().any(|seed| seed.input == p);
        if !has_early_start(parsed, starts) {
            return None;
        }
        // Projected generators can introduce new keys from either column
        // of a seed fact or from a constant in its rule head.
        if transitive
            && seeds.iter().any(|seed| {
                seed.endpoints
                    .iter()
                    .any(|col| matches!(col, Projection::Constant(t) if !BoundTerm::fits_inline(t)))
            })
        {
            return None;
        }
        let can_borrow = |row @ [s, p, o]: &[Term; 3]| {
            let keys_fit = if transitive {
                // With multiple seeds, decline on the first long endpoint
                // instead of scanning all seed predicates for each such fact.
                (BoundTerm::fits_inline(s) && BoundTerm::fits_inline(o))
                    || (seeds.len() <= 1 && !starts(p))
            } else {
                p != edge || BoundTerm::fits_inline(if chain.reversed { o } else { s })
            };
            keys_fit && row.iter().all(is_atomic)
        };
        parsed.facts.iter().all(can_borrow).then_some(Self {
            chain,
            seeds,
            before,
        })
    }

    fn fire_initial(
        &self,
        initial: &[BorrowedFact<'a>],
        inputs: &InputGroups<'a>,
        edges: &PathEdges<'a>,
        mut emit: impl FnMut(BorrowedFact<'a>, bool),
    ) {
        // Freeze both directions until every rule has read the assertions.
        let transitive = self.chain.transitive();
        let forward = transitive || !self.chain.reversed;
        let backward = transitive || self.chain.reversed;
        inputs.visit(&self.seeds[..self.before], |row| emit(row, true));
        for &[s, _, o] in initial {
            edges.extend([s, o], self.chain.output, forward, backward, |g| {
                emit(g, false)
            });
        }
        inputs.visit(&self.seeds[self.before..], |row| emit(row, true));
    }
}

#[derive(Default)]
struct PathEdges<'a> {
    outgoing: HashMap<&'a Term, Matches<&'a Term>>,
    incoming: HashMap<&'a Term, Matches<&'a Term>>,
}

impl<'a> PathEdges<'a> {
    fn record(
        index: &mut HashMap<&'a Term, Matches<&'a Term>>,
        key: &'a Term,
        value: &'a Term,
        rows: usize,
    ) {
        // A fixed adjacency can have at most one key per input row.
        // Wait for enough distinct keys to justify reserving this bound
        // on a skewed relation or a document with unrelated predicates.
        // Only the match lists have observable order in this index.
        if index.len() == rows / 4 {
            index.reserve(rows - index.len());
        }
        Matches::record(index, key, value);
    }

    fn extend(
        &self,
        [s, o]: [&'a Term; 2],
        pred: &'a Term,
        forward: bool,
        backward: bool,
        mut emit: impl FnMut(BorrowedFact<'a>),
    ) {
        if forward {
            if let Some(ends) = self.outgoing.get(o) {
                for &end in ends.as_slice() {
                    emit([s, pred, end]);
                }
            }
        }
        if backward {
            if let Some(starts) = self.incoming.get(s) {
                for &start in starts.as_slice() {
                    emit([start, pred, o]);
                }
            }
        }
    }
}

/// For a terminal ID result the parsed document outlives every path. Keep
/// references to its endpoints in both sets, avoiding owned intermediate
/// triples and predicate postings for the derived paths.
fn borrowed_paths<'a>(
    facts: &'a [[Term; 3]],
    plan: PathPlan<'a>,
    run: &Truncation,
) -> Result<FactSet<BorrowedFact<'a>>, String> {
    let chain = plan.chain;
    let [pred, edge] = chain.predicates;
    let transitive = pred == edge;
    let forward = transitive || !chain.reversed;
    let mut incoming = HashMap::new();
    let mut outgoing = HashMap::new();
    let mut initial = Vec::new();
    let mut inputs = InputGroups::new(&plan.seeds);
    let all = index_borrowed(facts, |triple @ [s, p, o]| {
        if p == edge {
            if transitive || chain.reversed {
                PathEdges::record(&mut incoming, o, s, facts.len());
            } else {
                PathEdges::record(&mut outgoing, s, o, facts.len());
            }
        } else if p == pred {
            initial.push(triple);
        }
        if !plan.seeds.is_empty() {
            inputs.record(triple);
        }
    });
    if transitive {
        // TransState visits both directions, with generators in global order.
        for &row in all.iter().filter(|row| row[1] == pred) {
            PathEdges::record(&mut outgoing, row[0], row[2], all.len());
            initial.push(row);
        }
    }
    let mut edges = PathEdges { incoming, outgoing };
    let mut start = Some((initial, inputs));
    let mut generators = GeneratorMarks::default();
    close_borrowed(all, run, |all, delta, next| {
        let Some((initial, inputs)) = start.take() else {
            if generators.is_empty() {
                for &[s, _, o] in delta.iter() {
                    edges.extend([s, o], pred, forward, !forward, |g| all.project(g, next));
                }
            } else {
                // A new generator also extends all paths ending at its
                // start. Only the first delta can contain such edges.
                for &row in delta.iter() {
                    let backward = generators.get(&row) == Some(&true);
                    edges.extend([row[0], row[2]], pred, true, backward, |g| {
                        all.project(g, next)
                    });
                }
                edges.incoming = HashMap::new();
                generators = GeneratorMarks::default();
            }
            return;
        };

        // Without transitive seeds, keep tracking out of the join loop.
        if !transitive || inputs.groups.values().all(Vec::is_empty) {
            plan.fire_initial(&initial, &inputs, &edges, |row, _| all.project(row, next));
            if transitive {
                edges.incoming = HashMap::new();
            }
            return;
        }

        let mut added = Vec::new();
        plan.fire_initial(&initial, &inputs, &edges, |row, seed| {
            let len = next.len();
            all.project(row, next);
            let new = len != next.len();
            if new {
                added.push([row[0], row[2]]);
            }
            // Replay all derivations of new rows, including ties between
            // seeds and paths. The scheduler never queues older facts.
            if new || generators.contains_key(&row) {
                *generators.entry(row).or_default() |= seed;
            }
        });

        // The reverse index follows insertion order, but generators
        // extend the forward index in the scheduler's mark scan order.
        for [s, o] in added {
            Matches::record(&mut edges.incoming, o, s);
        }
        for (&[s, _, o], &seed) in &generators {
            if seed {
                Matches::record(&mut edges.outgoing, s, o);
            }
        }
    })
}

/// Replay duplicate assertions too, since they can trigger table growth.
/// Only successful insertions appear in the predicate scans.
fn index_borrowed<'a>(
    facts: &'a [[Term; 3]],
    mut record: impl FnMut(BorrowedFact<'a>),
) -> FactSet<BorrowedFact<'a>> {
    let mut all = FactSet::default();
    for row in facts {
        let row = row.each_ref();
        if all.insert(HashedFact::projected(row)) {
            record(row);
        }
    }
    all
}

fn close_borrowed<'a>(
    mut all: FactSet<BorrowedFact<'a>>,
    run: &Truncation,
    mut fire: impl FnMut(
        &mut FactSet<BorrowedFact<'a>>,
        &RoundDelta<BorrowedFact<'a>>,
        &mut RoundDelta<BorrowedFact<'a>>,
    ),
) -> Result<FactSet<BorrowedFact<'a>>, String> {
    let mut allowance = bounded::ClosureRounds::forward(run);
    let mut delta = RoundDelta::default();
    loop {
        allowance.round(all.len(), run)?;
        let mut next = RoundDelta::default();
        fire(&mut all, &delta, &mut next);
        if next.len() == 0 {
            // The scheduler charges a final debug check after a delta round.
            if cfg!(debug_assertions) && delta.len() != 0 {
                allowance.round(all.len(), run)?;
            }
            return Ok(all);
        }
        delta = next;
    }
}

/// As [`reason_n3`], but also return the derivation (a [`ProofStep`] for each NEWLY-derived
/// triple, in derivation order) — the EYE `--proof` analogue.
pub fn reason_n3_proof(dict: &mut Dict, src: &str) -> Result<(Vec<[Id; 3]>, Vec<ProofStep>), String> {
    let run = materialize_n3::<NoKeys>(
        dict,
        src,
        NegationCycles::Reject,
        &Truncation::top_level(),
        StepMode::Full,
    )?;
    Ok((run.closure, run.steps))
}

/// One [`reason_n3_proof_run`]: the closure as id triples, each closure fact's N3 identity
/// key, and the derivation steps — what `explain::n3_proof_tree` needs to tell apart
/// distinct N3 facts that intern to one id triple.
#[derive(Clone, Debug)]
pub struct N3ProofRun {
    /// The closure as interned triples (as [`reason_n3_proof`] returns it).
    pub closure: Vec<[Id; 3]>,
    /// Parallel to `closure`: each fact's identity key ([`serialize::statement_keys`] of
    /// the N3 statement it was interned from — asserted and derived facts alike; a list
    /// chain's rdf:first/rest rows are keyed as those rows).
    pub closure_keys: Vec<[String; 3]>,
    /// A [`ProofStep`] per newly-derived fact, in derivation order.
    pub steps: Vec<ProofStep>,
}

/// As [`reason_n3_proof`], keeping every closure fact's N3 identity key ([`N3ProofRun`]).
pub fn reason_n3_proof_run(dict: &mut Dict, src: &str) -> Result<N3ProofRun, String> {
    materialize_n3::<CollectKeys>(
        dict,
        src,
        NegationCycles::Reject,
        &Truncation::top_level(),
        StepMode::Full,
    )
}

/// The EYE **`--pass-all`** / **`--pass-all-ground`** output document: the deductive
/// closure (base facts PLUS every entailed fact — what [`reason_n3`] computes) followed by
/// the document's own RULES, echoed back as N3 statements.
///
/// The chainer consumes rules, so `--pass`-style output alone loses them: feed a closure to
/// a second reasoner and it can derive nothing further. This entry point keeps the rules in
/// the document, which is exactly what the two `…_plus_rules` output modes of the eye-js
/// compatibility surface mean (`sq-xqchl.2`, GH #3143).
///
/// `vars` selects how rule variables are rendered — [`RuleVars::N3`] (`?x`, the
/// `--pass-all` form, re-parses as the same rule) or [`RuleVars::VarIris`] (SWAP `var:`
/// IRIs, the `--pass-all-ground` form, no syntactic variables left). Backward (`<=`) rules
/// are echoed too, with their arrow.
///
/// Output shape (**not** byte-compatible with EYE's own writer, which reconstructs
/// `@prefix` declarations and has its own statement order): full `<…>` IRIs, one statement
/// per line. By default, facts sorted by text precede forward rules and then backward
/// rules in source order within each group. `@forAll` scoping can reorder them.
///
/// Re-running this over its own output is a FIXPOINT for a monotone rule set whose
/// conclusions mint no fresh existentials and whose output retains no unbound backward
/// variables: the closure is already saturated and the rules round-trip. There are two
/// exceptions. A blank node in a rule's CONCLUSION mints a fresh `_:__sk…` label per firing,
/// so the document grows on each re-run — the same existential caveat EYE carries. An unbound
/// backward variable is written under a legal, bijective spelling; reading it back makes it
/// an ordinary source variable. Re-deriving its formula adds another distinct variable and
/// fact on each pass, so this output can grow too. The bijection preserves one document's
/// variable sharing; it does not preserve a generated name across separate reasoning runs.
///
/// HONESTY: the mapping onto the two EYE flags is BY CONSTRUCTION — closure + echoed rules,
/// and "ground" read as "no syntactic variable survives IN A RULE" — not a differential
/// against an EYE binary (none runs in this repo's gates). Treat the document as sparq's own
/// `--pass-all` equivalent, not as byte-for-byte EYE output. [`RuleVars::VarIris`] grounds
/// the rules at every depth, quoted `{ … }` formulae included; it does NOT rewrite the
/// closure half, so a document that ASSERTS a formula-valued fact carrying a variable
/// (`:a :p { ?x :q :b }.` — data, not a rule) still echoes that `?x` verbatim.
///
/// # Errors
///
/// A parse or closure error, or a closure fact or rule that has no lossless N3 form under the
/// document-wide variable bijection ([`serialize::NotRepresentable`]): a unit mixing a
/// plain mention of an `@forAll` IRI with its universal (the one document-level declaration
/// would capture it), units whose plain mentions and universals need each other first (a
/// cycle), or a backward-chaining copy of a universal. No fallback spelling is written.
pub fn reason_n3_pass_all(src: &str, vars: RuleVars) -> Result<String, String> {
    let cuts = Truncation::top_level();
    let parsed = bounded::parse_n3(src, "", &cuts)?;
    // Clone the rules BEFORE the closure runs: `run_closure` reorders each premise for
    // builtin readiness, and the echo should reflect the document, not that plan.
    let (rules, backward_rules) = (parsed.rules.clone(), parsed.backward_rules.clone());
    // `{ … } => false` is a statement to the writer, as it is to the parser.
    let booleans: Vec<[Term; 3]> =
        parsed.facts.iter().filter(|f| parser::boolean_rule(f).is_some()).cloned().collect();
    let (facts, _steps, _) = run_closure(
        parsed,
        None,
        None,
        &cuts,
        StepMode::None,
        NegationCycles::Reject,
        None,
    )?
    .top_level();
    // Universals are written as their own IRIs under `@forAll` declarations, so the output
    // re-parses to the very same `__ua.<iri>` terms — the identity a second reasoning pass
    // produces too (GH #5391, GH #6701 review).
    let facts: Vec<&[Term; 3]> = facts.iter().chain(&booleans).collect();
    let echoed: Vec<(&Rule, RuleKind)> = rules
        .iter()
        .map(|r| (r, RuleKind::Forward))
        .chain(backward_rules.iter().map(|r| (r, RuleKind::Backward)))
        .collect();
    // Exact or refused: a closure fact or rule with no lossless N3 form (see
    // `serialize::Unit`) fails the call rather than writing a document that re-reasons
    // differently (GH #6701 review round 7).
    let mut out = String::new();
    serialize::write_document(&facts, &echoed, vars, &cuts, &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// The EYE **`--query`** filter (`eye <data> --query <query.n3>`), at the TERM level: every
/// INSTANTIATED conclusion `Cθ` of the query document's `{ premise } => { conclusion }` rules,
/// for each binding `θ` satisfying the premise over the deductive closure of `data`.
///
/// This is a PROJECTION, not a closure step — a conclusion is emitted for every satisfying
/// binding INCLUDING one whose instantiated conclusion is already a fact of the closure (EYE
/// prints that answer; forward chaining would suppress it as "not new"). The query document's
/// own FACTS are not loaded as data (EYE reads the query file as a query, not as a second data
/// document); its backward (`<=`) rules ARE available to the premise, alongside the data
/// document's.
///
/// The premise is matched by the SAME matcher the forward chainer uses, so the FULL premise
/// language is available: builtins (`math:`/`string:`/`list:`/`log:`/`time:`, including the
/// scoped `log:collectAllIn`/`forAllIn` and negation-as-failure forms), quoted `{ … }`
/// formulae, first-class `( … )` lists and quoted `<< s p o >>` triples all evaluate exactly as
/// they do in a document rule (`sq-xqchl.1`, GH #3144 — the previous compat path translated the
/// premise to a SPARQL BGP, which cannot evaluate any of them and so rejected them).
///
/// Answers come back in rule-then-binding order, DEDUPLICATED. Blank nodes appearing only in a
/// query conclusion are existentials, instantiated fresh once per distinct conclusion-relevant
/// binding — the same quant-implies semantics [`reason_n3`] gives a document rule.
///
/// Store-scoped negation is stratified as in [`reason_n3`], over the rule set the call
/// evaluates: the data document's rules plus the query document's backward rules and
/// forward premises. A negation cycle in it, including one a query-supplied backward rule
/// closes, is an error.
///
/// Errors for unsupported antecedent quantifiers, when either document fails to parse,
/// or when the query document has no forward rule
/// (a fact-only or backward-only query document has nothing to project — fail loudly rather
/// than return an empty answer that reads like "the query matched nothing").
///
/// A premise's own `@forAll` uses the forward firing's independence check and
/// placement limits. Only rules in the data document supply evidence for a
/// quantified implication. A premise that backward rules of either document can prove
/// is unsupported, with the same quantified-antecedent error.
pub fn reason_n3_query_terms(data: &str, query: &str) -> Result<Vec<[Term; 3]>, String> {
    query_terms_in(data, query, Truncation::top_level())
}

/// [`reason_n3_query_terms`] recording into the caller's run record `cuts`.
fn query_terms_in(data: &str, query: &str, cuts: Truncation) -> Result<Vec<[Term; 3]>, String> {
    let data_parsed = bounded::parse_n3(data, "", &cuts)?;
    let query_parsed = bounded::parse_n3(query, "", &cuts)?;
    validate_rule_quantifiers(&query_parsed)?;
    // The query validator covers its own backward rules. The data's resolve a query's
    // goals too (GH #6882).
    if query_parsed.rules.iter().any(|r| {
        premise_universals(&r.premise).is_some()
            && !unreachable_by_goals(&r.premise, &data_parsed.backward_rules)
    }) {
        return Err(QUANTIFIED_ANTECEDENT.into());
    }
    if query_parsed.rules.is_empty() {
        return Err("n3 query filter: the query document contains no `{ … } => { … }` forward \
                    rule; only forward-rule (SELECT/CONSTRUCT-style) query documents project an \
                    answer"
            .to_string());
    }
    // Namespace for query-conclusion existentials: fresh against BOTH documents' blank labels,
    // and (by family) disjoint from the `__sk…` labels `run_closure` mints inside the closure.
    let sk_prefix = {
        let mut seen = document_blank_labels(&data_parsed);
        seen.extend(document_blank_labels(&query_parsed));
        fresh_blank_prefix(&seen, "__qsk")
    };
    // Backward rules reachable from the query premise: the data document's (which the closure
    // itself used) plus the query document's own. `run_closure` reorders backward premises for
    // builtin readiness before building its context, so do the same for this copy.
    let base = data_parsed.base.clone();
    let mut backward: Vec<Rule> =
        data_parsed.backward_rules.iter().chain(&query_parsed.backward_rules).cloned().collect();
    for r in &mut backward {
        r.premise = order_premise(&r.premise);
    }
    // Stratification check over the rule set this call actually evaluates, before any
    // matching: the data document's forward rules, the backward rules of BOTH documents,
    // and the query's forward rules as consumers. A query conclusion is projected, never
    // added to the store, so those rules produce nothing. A negation cycle anywhere in it
    // (e.g. a self-negating backward rule supplied by the query) is an error.
    let forward: Vec<Rule> = data_parsed
        .rules
        .iter()
        .cloned()
        .chain(query_parsed.rules.iter().map(|r| Rule {
            premise: r.premise.clone(),
            conclusion: Vec::new(),
        }))
        .collect();
    strata::stratify(&forward, &backward, NegationCycles::Reject)?;
    // One run: the data closure and the query premises share one cut record.
    let truncated = cuts;
    // ... and one runtime-parse allocator, fresh against both documents: a text the query
    // parses never spells a blank of the data closure.
    let shared = run_shared::RunShared::for_sources(&[&data_parsed, &query_parsed]);
    // Query rules project answers. Only the data document supplies evidence.
    let implications = implication_evidence(&data_parsed.rules, &query_parsed.rules);
    let facts = run_closure(
        data_parsed,
        None,
        Some(shared.clone()),
        &truncated,
        StepMode::None,
        NegationCycles::Reject,
        None,
    )?
    .read_further(&truncated);
    let mut bw = BwCtx::new(&backward, truncated, shared);
    bw.implications = implications;
    bw.base = base;
    // A query's premise evaluation numbers the QUERY's rules, the closure above numbered the
    // data document's, and both ran at nesting depth zero: the odd scope keeps the two sets
    // of names apart ([`BwPath`]).
    bw.scope += 1;

    let mut out: Vec<[Term; 3]> = Vec::new();
    let mut emitted: FxHashSet<[Term; 3]> = FxHashSet::default();
    let mut sk_counter = 0usize;
    let mut scratch = FiringScratch::default();
    for (ri, rule) in query_parsed.rules.iter().enumerate() {
        let mut premise = order_premise(&rule.premise);
        // The data closure is this top-level run's store. Nested closures use their
        // own universal namespace through the same check in the forward loop.
        let universals = split_premise_universals(&mut premise);
        let own = serialize::UNIVERSAL_VAR;
        let (concl_blanks, concl_vars) = conclusion_existentials(&rule.conclusion);
        let Some(root) = bw.root_path(ri) else { break };
        let bindings = match_premise(
            &mut Premise::of_rule(&premise, universals.as_deref(), own, Some(&concl_vars)),
            &facts,
            JoinMode::All,
            &bw,
            root,
        );
        let mut emit = |b: &Binding, sk: Option<&FxHashMap<String, String>>| {
            for c in &rule.conclusion {
                let c = match sk {
                    Some(map) => rename_blanks(c, map),
                    None => c.clone(),
                };
                if let Some(g) = ground_triple(&c, b, &bw.truncated, &Escape::All) {
                    // A conclusion past the term-depth limit is dropped, as a cut.
                    if bw.settle(bounded::generated(&bw.truncated, &g)) && emitted.insert(g.clone())
                    {
                        out.push(g);
                    }
                }
            }
        };
        if concl_blanks.is_empty() {
            for b in &bindings {
                emit(b, None);
            }
            continue;
        }
        // One instantiation per distinct conclusion-relevant binding, numbered in the
        // canonical order of the firings (GH #6749).
        let mut none_fired = FxHashSet::default();
        let firings =
            canonical_new_firings(bindings, &concl_vars, &mut none_fired, false, &mut scratch);
        let base = sk_counter;
        sk_counter += firings.len();
        for (rank, b) in firings {
            let n = base + rank + 1;
            let sk: FxHashMap<String, String> = concl_blanks
                .iter()
                .map(|l| (l.clone(), format!("{}{}_{}_{}", sk_prefix, ri, n, l)))
                .collect();
            emit(&b, Some(&sk));
        }
    }
    if let Some(e) = bw.nested_error.take().or_else(|| bw.truncated.refusal()) {
        return Err(e);
    }
    Ok(out)
}

/// As [`reason_n3_query_terms`], but interned into `dict` — the RDF-shaped answer form
/// [`reason_n3`] returns. First-class `( … )` list values in an answer are expanded into
/// rdf:first/rest blank-node chains (whose structure triples are part of the returned answer),
/// exactly as the closure entry points expand them. A generated chain cell is always a
/// DISTINCT node from any blank the answers already carry — cell labels are minted under a
/// prefix proven fresh against them, so a projected `_:_l1` cannot merge with a list cell.
///
/// # Errors
///
/// In addition to the errors of [`reason_n3_query_terms`], interning fails for terms
/// without a dictionary representation, such as formulas and unbound variables.
pub fn reason_n3_query(dict: &mut Dict, data: &str, query: &str) -> Result<Vec<[Id; 3]>, String> {
    let answers = query_terms_in(data, query, Truncation::top_level())?;
    ListExpander::new(&answers).intern_rows(dict, answers.iter())
}

/// A rule conclusion's EXISTENTIALS (its blank labels — instantiated fresh once per firing) and
/// its CONCLUSION-RELEVANT VARIABLES ([`conclusion_relevant_vars`], the firing key: one
/// instantiation per distinct conclusion-relevant binding, so a rule re-evaluated against the
/// same bindings does not mint endless new blanks).
///
/// Quoted triples are transparent structure — their blanks are conclusion existentials —
/// whereas a quoted `{ … }` formula is an opaque VALUE whose blanks are formula-scoped, so it
/// is not searched for existentials.
fn conclusion_existentials(conclusion: &[[Term; 3]]) -> (Vec<String>, Vec<String>) {
    fn blanks_of(t: &Term, blanks: &mut FxHashSet<String>) {
        match t {
            Term::Blank(l) => {
                blanks.insert(l.clone());
            }
            Term::List(ms) => ms.iter().for_each(|m| blanks_of(m, blanks)),
            Term::Triple(t) => t.iter().for_each(|m| blanks_of(m, blanks)),
            _ => {}
        }
    }
    let mut blanks = FxHashSet::default();
    for row in conclusion {
        for t in row {
            blanks_of(t, &mut blanks);
        }
    }
    (blanks.into_iter().collect(), conclusion_relevant_vars(conclusion))
}

/// Every variable whose binding can change the instantiated conclusion, sorted: exactly the
/// variables [`ground_triple`] substitutes ([`apply_deep`]), at any depth — inside lists,
/// quoted triples AND quoted `{ … }` formulas. This is the one definition of the firing key
/// ([`firing_key`]), so the dedup of firings, their ranking and their tie-break cannot
/// disagree about which bindings instantiate the same conclusion. A variable a binding
/// leaves unbound (a formula's own quantified variable) keys as unbound.
///
/// One key gives one conclusion; the converse does NOT hold. A conclusion of several
/// triples, or a symmetric one such as `{ ?x :r ?y . ?y :r ?x }`, derives one fact under
/// several DISTINCT keys, so the firing key is no guide to how many derivations a FACT has
/// — which proof step a fact records is settled over the whole round instead
/// ([`step_precedes`], GH #6844).
fn conclusion_relevant_vars(conclusion: &[[Term; 3]]) -> Vec<String> {
    fn scan(t: &Term, vars: &mut std::collections::BTreeSet<String>) {
        match t {
            Term::Var(v) => {
                vars.insert(v.clone());
            }
            Term::List(ms) => ms.iter().for_each(|m| scan(m, vars)),
            Term::Triple(t) => t.iter().for_each(|m| scan(m, vars)),
            Term::Formula(rows) => rows.iter().flatten().for_each(|m| scan(m, vars)),
            _ => {}
        }
    }
    let mut vars = std::collections::BTreeSet::new();
    conclusion.iter().flatten().for_each(|t| scan(t, &mut vars));
    vars.into_iter().collect()
}

/// The firing key of binding `b` for a rule whose conclusion-relevant variables are
/// `concl_vars` ([`conclusion_relevant_vars`]), written into `out` (cleared first): one
/// existential instantiation per distinct key. Two bindings with one key instantiate the same
/// conclusion. The buffer is the caller's so that keying a binding whose firing has already
/// minted its existentials — the common case once a rule is saturated — allocates nothing.
fn firing_key(b: &Binding, concl_vars: &[String], out: &mut String) {
    use std::fmt::Write;
    out.clear();
    for v in concl_vars {
        // Infallible: `String`'s `fmt::Write` never errors.
        let _ = write!(out, "{:?};", b.get(v));
    }
}

/// Buffers [`canonical_new_firings`] reuses across a run's rules and rounds (GH #6843): the
/// firing-key buffer, this round's fresh keys, and the permutation that ranks them.
#[derive(Default)]
struct FiringScratch {
    key: String,
    keys: Vec<String>,
    order: Vec<u64>,
}

/// The firings among `bindings` that mint existentials for the first time — one per firing
/// key not yet in `fired`, which this call extends with them — each with its RANK in the
/// canonical order of those keys (sorted; GH #6749), returned in arrival order.
///
/// Skolem labels are numbered by rank. The bindings arrive in the order the fact and delta
/// maps yield their keys, which depends on insertion history and on the hasher's word size
/// (native vs `wasm32`); ranking the round's new firings by key makes the label a function
/// of the firing and the round's contents, which are sets, not of that order. Distinct keys
/// get distinct ranks, so labels stay injective. Only the numbering is canonical: the
/// firings keep their arrival order, so the facts they derive are inserted as before.
///
/// Bindings are deduplicated by key before sorting — `fired` itself is the dedup, so a key
/// seen twice in one round is as settled as one carried over from an earlier round. Of
/// several bindings with one key, the first to arrive is kept; with `tie_break`, the least by
/// its full canonical encoding is kept instead, so the premise instances a firing builds are
/// a function of the round. The key covers every conclusion-relevant variable, so the
/// conclusion they instantiate — and hence the closure — is the same either way.
///
/// `tie_break` alone does NOT make a proof step reproducible: one conclusion can be derived
/// under several distinct keys and by several rules, and the transitivity fast path never
/// reaches this function at all. The step a fact records is chosen over the round's whole
/// derivation list ([`step_precedes`], GH #6844); this tie-break only settles which binding
/// of one key a firing uses.
fn canonical_new_firings(
    bindings: Vec<Binding>,
    concl_vars: &[String],
    fired: &mut FxHashSet<String>,
    tie_break: bool,
    scratch: &mut FiringScratch,
) -> Vec<(usize, Binding)> {
    let full_encoding = |b: &Binding| -> Vec<String> {
        let mut f: Vec<String> = b.iter().map(|(v, t)| format!("{v:?}={t:?};")).collect();
        f.sort_unstable();
        f
    };
    let FiringScratch { key, keys, order } = scratch;
    keys.clear();
    // One entry per fresh key, in the arrival order of the key's first binding; the ranks
    // are filled in below.
    let mut out: Vec<(usize, Binding)> = Vec::new();
    // `tie_break` only, parallel to `out`: the kept binding's full encoding, computed when a
    // second binding with the same key arrives and there is something to compare against.
    let mut full: Vec<Option<Vec<String>>> = Vec::new();
    let mut slot: FxHashMap<String, usize> = FxHashMap::default();
    for b in bindings {
        firing_key(&b, concl_vars, key);
        // A delta seed may have recorded a later atom first. Equal maps
        // still need a canonical witness in premise order.
        #[cfg(feature = "explain")]
        let b = {
            let mut b = b;
            b.support.sort_unstable_by_key(|(at, _)| *at);
            b
        };
        if tie_break {
            if let Some(&i) = slot.get(key.as_str()) {
                let f = full_encoding(&b);
                let kept = full[i].get_or_insert_with(|| full_encoding(&out[i].1));
                let order = f.cmp(kept);
                #[cfg(feature = "explain")]
                let order = order.then_with(|| b.support.cmp(&out[i].1.support));
                if order.is_lt() {
                    full[i] = Some(f);
                    out[i].1 = b;
                }
                continue; // a later binding of a key already kept
            }
        }
        if fired.contains(key.as_str()) {
            continue;
        }
        fired.insert(key.clone());
        if tie_break {
            slot.insert(key.clone(), out.len());
            full.push(None);
        }
        keys.push(key.clone());
        out.push((0, b));
    }
    if out.len() > 1 {
        let index = rank_keys(keys, order);
        for (r, &e) in order.iter().enumerate() {
            out[(e & index) as usize].0 = r;
        }
    }
    out
}

/// Fills `order` with `keys`' indexes in ASCENDING key order, packed into the low bits of a
/// sort word — the permutation that numbers a round's firings (GH #6749). Returns the mask
/// that reads an index back out.
///
/// Equivalent to sorting the indexes by `keys[i]`, and cheaper on the keys this path sees
/// (GH #6843). A round's keys are one conclusion-variable shape filled in, so they usually
/// share a long prefix (`Some(Iri("http://…`) that a comparison sort re-reads on every
/// comparison. This instead strips whatever prefix they do have in common once and sorts
/// plain `u64`s carrying the leading bytes of what is left, which usually decides every key
/// outright:
///
/// - the common prefix is common, so it orders nothing, and dropping it leaves the keys'
///   relative order unchanged;
/// - a key's word is the next bytes zero-padded, big-endian, keeping only the bits above the
///   index; 0 is below every byte and truncating low bits is monotone, so `k < k'` implies
///   `word(k) <= word(k')` — a strictly smaller word is a strictly smaller key, whatever the
///   keys' lengths and whatever bytes (`\0` included) they hold;
/// - so sorting by word and then re-sorting each equal-word run by its whole key is exactly
///   ascending key order. Keys are distinct, so that order is total, and the index in the low
///   bits only separates equal words, never decides a rank.
fn rank_keys(keys: &[String], order: &mut Vec<u64>) -> u64 {
    debug_assert!(keys.len() > 1, "a round with one key needs no ranking");
    let index = u64::MAX >> (keys.len() as u64).leading_zeros(); // >= keys.len() - 1
    let common = keys[1..]
        .iter()
        .fold(keys[0].len(), |p, k| common_prefix(&keys[0].as_bytes()[..p], k.as_bytes()));
    let word = |k: &String| {
        let mut w = [0u8; 8];
        let tail = &k.as_bytes()[common..];
        let n = tail.len().min(8);
        w[..n].copy_from_slice(&tail[..n]);
        u64::from_be_bytes(w) & !index
    };
    order.clear();
    order.extend(keys.iter().enumerate().map(|(i, k)| word(k) | i as u64));
    order.sort_unstable();
    // Re-sort the runs the packed words left tied (for most rounds, there are none).
    let mut i = 0;
    while i < order.len() {
        let w = order[i] & !index;
        let end = i + order[i..].iter().take_while(|e| *e & !index == w).count();
        if end - i > 1 {
            let key = |e: &u64| &keys[(e & index) as usize];
            order[i..end].sort_unstable_by(|a, b| key(a).cmp(key(b)));
        }
        i = end;
    }
    index
}

/// Canonical order of derivations of ONE conclusion (GH #6844). Compare
/// the premise vectors lexicographically, then prefer the lower rule index.
fn step_precedes(a: &DerivationStep<SharedFact>, b: &DerivationStep<SharedFact>) -> bool {
    (&a.2, a.1) < (&b.2, b.1)
}

/// The length of `a` and `b`'s common prefix.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

/// A stratified run's result ([`reason_n3_stratified`]).
pub struct StratifiedN3Closure {
    /// The FINAL stratum's ground closure, interned into the dictionary (the
    /// same form [`reason_n3`] returns).
    pub facts: Vec<[Id; 3]>,
    /// Term-level closure size after each stratum, in stratum order (counted
    /// before rdf:first/rest list expansion and interning) — the per-stratum
    /// stats hook a stratified pipeline records.
    pub strata_facts: Vec<usize>,
    /// Each document's stratification diagnostic under [`NegationCycles::FailClosed`] /
    /// [`NegationCycles::SinglePass`] ([`reason_n3_stratified_with_cycles`]), in stratum
    /// order. A FailClosed skip also makes every later document's negation or
    /// aggregation refuse the carried closure (the run errors).
    pub warnings: Vec<String>,
}

/// Run the rule closure STRATUM BY STRATUM: each `strata[i]` is a complete N3
/// document (facts + rules), and the full term-level closure of the strata
/// before it is carried forward IN MEMORY as additional input facts — no
/// serialize/re-parse round-trip between strata. Formula-valued facts carry over intact
/// but cause an error if the final closure contains them when it is interned.
///
/// Each document is itself stratified automatically (see [`reason_n3`]) and refuses a
/// negation cycle of its own, even when an earlier stratum completes the negated
/// predicate (the per-document analysis cannot know that). Explicit strata are for
/// pipelines that ship their rules as separate documents; a stratum the analysis still
/// refuses needs [`reason_n3_stratified_with_cycles`] with
/// [`NegationCycles::SinglePass`], and then the caller guarantees completeness. The engine's NON-MONOTONIC premise operators (store-scoped
/// `log:notIncludes`, `log:collectAllIn` / `log:forAllIn`) are reliable over
/// predicates FULLY PRESENT before their stratum starts (derived facts are never
/// retracted), which an earlier stratum here guarantees.
///
/// Blank-node scope is PER STRATUM, exactly as if each stratum were its own
/// re-parsed document: carried blank nodes (input blanks and minted rule
/// existentials) are renamed apart at every stratum boundary — co-reference
/// within the carried closure is preserved, and a label reused in a later
/// stratum's source stays a DISTINCT node.
///
/// One stratum is exactly [`reason_n3`]; zero strata yield an empty closure.
pub fn reason_n3_stratified(
    dict: &mut Dict,
    strata: &[&str],
) -> Result<StratifiedN3Closure, String> {
    stratified_in(
        dict,
        strata,
        NegationCycles::Reject,
        Truncation::top_level(),
    )
}

/// As [`reason_n3_stratified`], choosing what happens to rules that negate through a
/// dependency cycle inside one stratum ([`NegationCycles`]). Under
/// [`NegationCycles::FailClosed`] the closure a stratum carries forward lacks what its
/// skipped rules would derive, so it is INCOMPLETE: every negation or aggregation in a
/// later stratum refuses it and the run errors (the skipped facts would read as absent).
/// The diagnostics are in [`StratifiedN3Closure::warnings`].
pub fn reason_n3_stratified_with_cycles(
    dict: &mut Dict,
    strata: &[&str],
    cycles: NegationCycles,
) -> Result<StratifiedN3Closure, String> {
    stratified_in(dict, strata, cycles, Truncation::top_level())
}

/// [`reason_n3_stratified_with_cycles`] recording into the caller's run record
/// `truncated`, which the whole pipeline shares.
fn stratified_in(
    dict: &mut Dict,
    strata: &[&str],
    cycles: NegationCycles,
    truncated: Truncation,
) -> Result<StratifiedN3Closure, String> {
    let mut carried: Vec<[Term; 3]> = Vec::new();
    let mut facts = FactIndex::default();
    let mut strata_facts = Vec::with_capacity(strata.len());
    let mut warnings = Vec::new();
    // One truncation flag for the whole pipeline: a cut search in an earlier stratum
    // leaves the facts it carries forward incomplete, so a later stratum's negation gate
    // must see it.
    for (i, src) in strata.iter().enumerate() {
        let mut parsed = bounded::parse_n3(src, "", &truncated)?;
        if !carried.is_empty() {
            // Rename carried blanks (input blanks and minted `__sk…` rule
            // existentials) apart from this stratum's own labels. The prefix
            // is chosen fresh against every blank label the stratum's source
            // actually uses, so even a literal `_:__st0_b` in the source
            // cannot capture a carried node, and `__st…` never collides with
            // the `__sk…` labels this stratum's closure mints (whose counter
            // restarts). One uniform injective rename preserves co-reference
            // within the carried closure.
            let prefix = fresh_carry_prefix(&parsed);
            for t in &mut carried {
                *t = stratum_blanks(t, &prefix);
            }
        }
        parsed.facts.append(&mut carried);
        // An incomplete closure (rules FailClosed skipped) taints the whole rest of the
        // pipeline: every later document's negation gate reads `truncated`.
        // Each stratum's runtime parses are standardized apart against its own source,
        // which holds the earlier strata's carried (renamed) closure.
        let shared = run_shared::RunShared::for_sources(&[&parsed]);
        let closure = run_closure(
            parsed,
            None,
            Some(shared),
            &truncated,
            StepMode::None,
            cycles,
            None,
        )?;
        warnings.extend(closure.warning.iter().map(|w| format!("stratum {i}: {w}")));
        let f = closure.read_further(&truncated);
        strata_facts.push(f.all.len());
        if i + 1 < strata.len() {
            carried = f.into_rows();
        } else {
            facts = f;
        }
    }
    Ok(StratifiedN3Closure {
        facts: intern_closure::<NoKeys>(dict, &facts, &[])?.closure,
        strata_facts,
        warnings,
    })
}

/// The smallest `__st{k}_` prefix that no blank label anywhere in `parsed`
/// (facts and rule premises/conclusions alike, recursing through lists,
/// formulae, and quoted triples) starts with. Renaming a carried label `l`
/// to `__st{k}_{l}` therefore yields a label proven absent from the
/// stratum's source — and one that can never collide with the `__sk…`
/// labels [`run_closure`] mints for rule existentials.
fn fresh_carry_prefix(parsed: &parser::Parsed) -> String {
    let seen = document_blank_labels(parsed);
    fresh_blank_prefix(&seen, "__st")
}

/// The namespace [`MaterializedN3Graph`](crate::MaterializedN3Graph) gives its caller's
/// blank labels (GH #6775): the smallest `__bs{k}_` prefix no blank label of the rules
/// document starts with. The parser's own labels (`_b<n>` for `[]`, `_:x` as written,
/// `__path<n>`, `__ex_<local>`) are all in `parsed`, so none starts with it, and the
/// `__sk…`/`__st…`/`__rp…` labels the engine mints are other families.
pub(crate) fn fresh_base_blank_prefix(parsed: &parser::Parsed) -> String {
    fresh_blank_prefix(&document_blank_labels(parsed), "__bs")
}

/// Every blank label reachable in `t`, including nested list members, formula
/// rows and quoted-triple components.
fn term_blank_labels<'a>(t: &'a Term, out: &mut FxHashSet<&'a str>) {
    match t {
        Term::Blank(l) => {
            out.insert(l.as_str());
        }
        Term::List(ms) => ms.iter().for_each(|m| term_blank_labels(m, out)),
        Term::Formula(ts) => {
            ts.iter().for_each(|r| r.iter().for_each(|m| term_blank_labels(m, out)));
        }
        Term::Triple(tr) => tr.iter().for_each(|m| term_blank_labels(m, out)),
        _ => {}
    }
}

/// Every blank label in a parsed document, including nested structured terms.
fn document_blank_labels(parsed: &parser::Parsed) -> FxHashSet<&str> {
    let mut seen = FxHashSet::default();
    let rule_terms = parsed
        .rules
        .iter()
        .chain(&parsed.backward_rules)
        .flat_map(|r| r.premise.iter().chain(&r.conclusion));
    for t in parsed.facts.iter().chain(rule_terms) {
        t.iter().for_each(|m| term_blank_labels(m, &mut seen));
    }
    seen
}

/// The smallest numbered `family{k}_` prefix that no existing label starts with.
fn fresh_blank_prefix(seen: &FxHashSet<&str>, family: &str) -> String {
    let mut taken = FxHashSet::default();
    for label in seen {
        let Some(suffix) = label.strip_prefix(family) else {
            continue;
        };
        let Some((digits, _)) = suffix.split_once('_') else {
            continue;
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // not-a-cut: not-evaluation (blank-label numbering; a label past usize is not ours)
        if let Ok(k) = digits.parse::<usize>() {
            taken.insert(k);
        }
    }

    let mut k = 0usize;
    while taken.contains(&k) {
        k += 1;
    }
    format!("{}{}_", family, k)
}

/// `t` with every blank label pushed into the carried namespace `prefix`
/// (recursing into lists, formulae, and quoted triples) — the per-stratum
/// document scope of [`reason_n3_stratified`]. `prefix` comes from
/// [`fresh_carry_prefix`]; prefixing is injective, so co-reference among
/// carried blanks is preserved.
fn stratum_blanks(t: &[Term; 3], prefix: &str) -> [Term; 3] {
    fn go(t: &Term, p: &str) -> Term {
        match t {
            Term::Blank(l) => Term::Blank(format!("{}{}", p, l)),
            Term::List(ms) => Term::List(ms.iter().map(|m| go(m, p)).collect()),
            Term::Formula(ts) => Term::Formula(
                ts.iter().map(|r| [go(&r[0], p), go(&r[1], p), go(&r[2], p)]).collect(),
            ),
            Term::Triple(tr) => {
                Term::Triple(Box::new([go(&tr[0], p), go(&tr[1], p), go(&tr[2], p)]))
            }
            _ => t.clone(),
        }
    }
    [go(&t[0], prefix), go(&t[1], prefix), go(&t[2], prefix)]
}

/// Term-level closure and derivation steps for [`crate::MaterializedN3Graph::why`].
/// Only facts enter the closure.
#[cfg(feature = "explain")]
pub(crate) fn reason_n3_terms_proof(
    src: &str,
    extra: impl IntoIterator<Item = [Term; 3]>,
    cuts: &Truncation,
    runtime: Option<&RuntimeDocs>,
) -> Result<(FactSet, Vec<DerivationStep>), String> {
    let parsed = bounded::parse_n3_rules_with_facts(src, "", extra, cuts)?;
    let closure = run_closure(
        parsed,
        None,
        None,
        cuts,
        StepMode::TermProof,
        NegationCycles::Reject,
        runtime,
    )?;
    let (facts, steps, _) = closure.top_level();
    Ok((facts.all, steps))
}

/// Term-level closure result — what [`reason_n3_terms`] returns. Unlike
/// [`reason_n3`], nothing is interned: facts may contain `{ … }` formula terms
/// (which have no dictionary representation) and survive here untouched.
pub struct N3Closure {
    /// Distinct asserted and derived facts. These may include universals or formulas.
    pub facts: Vec<[Term; 3]>,
    /// Only the newly-derived triples, in derivation order.
    pub derived: Vec<[Term; 3]>,
    /// Forward (`=>`) / backward (`<=`) rule counts of the parsed document.
    pub n_rules: usize,
    pub n_backward_rules: usize,
    /// Non-fatal diagnostics. Today: under [`NegationCycles::FailClosed`] /
    /// [`NegationCycles::SinglePass`] ([`reason_n3_terms_with_cycles`]), the negation
    /// cycle that made some rules unstratifiable. Empty for every stratifiable document
    /// (the default entry points reject an unstratifiable one).
    pub warnings: Vec<String>,
}

/// As [`reason_n3`], but returns the closure at the TERM level (no dictionary)
/// and resolves relative IRIs against `base` when given — the entry point used
/// by the W3C N3 conformance harness (cwm/EYE-style: `--think` then compare).
pub fn reason_n3_terms(src: &str, base: Option<&str>) -> Result<N3Closure, String> {
    reason_n3_terms_in(
        src,
        base,
        None,
        NegationCycles::Reject,
        &Truncation::top_level(),
    )
}

/// As [`reason_n3_terms`], with an optional document [`Resolver`] enabling the
/// `log:semantics` / `log:content` builtins (policy: document access is OFF by
/// default and the engine performs no I/O of its own — the caller decides what
/// an IRI may dereference to, e.g. the conformance harness maps the suite's
/// canonical IRIs to its local clone).
pub fn reason_n3_terms_with_resolver(
    src: &str,
    base: Option<&str>,
    resolver: Option<&Resolver>,
) -> Result<N3Closure, String> {
    reason_n3_terms_in(
        src,
        base,
        resolver,
        NegationCycles::Reject,
        &Truncation::top_level(),
    )
}

/// As [`reason_n3_terms_with_resolver`], choosing what happens to rules that negate
/// through a dependency cycle ([`NegationCycles`]). The default is to reject the
/// document. [`NegationCycles::FailClosed`] skips the affected rules and
/// [`NegationCycles::SinglePass`] (legacy, may fail open) runs them single-pass after the
/// stratifiable rules. Both report the cycle in [`N3Closure::warnings`].
pub fn reason_n3_terms_with_cycles(
    src: &str,
    base: Option<&str>,
    resolver: Option<&Resolver>,
    cycles: NegationCycles,
) -> Result<N3Closure, String> {
    reason_n3_terms_in(src, base, resolver, cycles, &Truncation::top_level())
}

/// As [`reason_n3_terms_with_cycles`], under the caller's forward-closure allowance
/// ([`ClosureLimits`]) instead of [`ClosureLimits::default`]. A closure that spends it
/// fails with an error naming the limit.
pub fn reason_n3_terms_with_limits(
    src: &str,
    base: Option<&str>,
    resolver: Option<&Resolver>,
    cycles: NegationCycles,
    limits: ClosureLimits,
) -> Result<N3Closure, String> {
    reason_n3_terms_in(
        src,
        base,
        resolver,
        cycles,
        &Truncation::top_level_with(limits),
    )
}

/// [`reason_n3_terms_with_cycles`] for a crate-internal caller that already has a run:
/// every cut is recorded on its record `truncated` (e.g. the incremental graph's
/// fallback).
pub(crate) fn reason_n3_terms_in(
    src: &str,
    base: Option<&str>,
    resolver: Option<&Resolver>,
    cycles: NegationCycles,
    truncated: &Truncation,
) -> Result<N3Closure, String> {
    let parsed = bounded::parse_n3(src, base.unwrap_or(""), truncated)?;
    let (n_rules, n_backward_rules) = (parsed.rules.len(), parsed.backward_rules.len());
    // `derived` needs the conclusions in derivation order but never the premises.
    let (facts, steps, warning) = run_closure(
        parsed,
        resolver,
        None,
        truncated,
        StepMode::Conclusions,
        cycles,
        None,
    )?
    .top_level();
    Ok(N3Closure {
        facts: facts.into_rows(),
        derived: steps.into_iter().map(|(g, _, _)| g).collect(),
        n_rules,
        n_backward_rules,
        warnings: warning.into_iter().collect(),
    })
}

/// The term-level closure of the rules document `src` plus `extra` statements handed over
/// AS TERMS ([`bounded::parse_n3_with_extra`]) — the lossless re-reasoning entry point of the
/// incremental N3 fallback. `extra` is classified exactly as statements written at the end
/// of `src` would be (so `log:implies`-family triples still become rules), but no term is
/// serialized, so `@forAll` universals keep their identity.
pub(crate) fn reason_n3_terms_with_facts(
    src: &str,
    extra: impl IntoIterator<Item = [Term; 3]>,
    cycles: NegationCycles,
    truncated: &Truncation,
    runtime: &RuntimeDocs,
) -> Result<N3Closure, String> {
    let parsed = bounded::parse_n3_rules_with_facts(src, "", extra, truncated)?;
    let (n_rules, n_backward_rules) = (parsed.rules.len(), parsed.backward_rules.len());
    let (facts, steps, warning) = run_closure(
        parsed,
        None,
        None,
        truncated,
        StepMode::Conclusions,
        cycles,
        Some(runtime),
    )?
    .top_level();
    Ok(N3Closure {
        facts: facts.into_rows(),
        derived: steps.into_iter().map(|(g, _, _)| g).collect(),
        n_rules,
        n_backward_rules,
        warnings: warning.into_iter().collect(),
    })
}

/// How much derivation history [`run_closure`] records. Premise materialization (the
/// supporting ground facts of each firing) costs an extra instantiation + fact lookup per
/// premise atom per NEW fact, and the conclusions an extra clone — skip whatever the caller
/// will discard.
#[derive(Clone, Copy, PartialEq)]
enum StepMode {
    /// No steps at all (closure-only callers: [`reason_n3`], `formula_closure`).
    None,
    /// `(conclusion, rule, [])` per new fact — derivation order without premises
    /// ([`reason_n3_terms`]'s `derived`).
    Conclusions,
    /// Full [`ProofStep`] data ([`reason_n3_proof`]).
    Full,
    /// Term-level explanations can also name formula-valued rule premises.
    #[cfg(feature = "explain")]
    TermProof,
}

/// One document's closure, as [`run_closure`] hands it to its caller.
struct Closure {
    /// The final fact set. It is a cut when [`NegationCycles::FailClosed`] skipped rules
    /// on a negation cycle: the closure then lacks whatever those rules derive, so a
    /// later reader that negates or aggregates over it would read missing facts as
    /// absent. Whoever reads the closure further (the next document of an explicit
    /// pipeline, a query, a nested closure's consumer) settles it on its own run's
    /// [`Truncation`], which every later [`negation_gate`] checks.
    facts: Bounded<FactIndex>,
    /// The derivation steps `(conclusion, rule index, supporting premises)` in derivation
    /// order (as much of them as the [`StepMode`] asks for).
    steps: Vec<DerivationStep>,
    /// The stratification diagnostic of a negation cycle evaluated under
    /// [`NegationCycles::FailClosed`] or [`NegationCycles::SinglePass`].
    warning: Option<String>,
}

impl Closure {
    /// The closure a TOP-LEVEL entry point returns to its own caller: nothing inside the
    /// engine reads it further, and the facts are exactly what [`NegationCycles::FailClosed`]
    /// promises (the skipped rules derive nothing; [`N3Closure::warnings`] names them).
    fn top_level(self) -> (FactIndex, Vec<DerivationStep>, Option<String>) {
        let returned = std::cell::Cell::new(false);
        (settle(&returned, self.facts), self.steps, self.warning)
    }

    /// The closure read further by the same logical run (the next document of an explicit
    /// pipeline, a query's projection, a nested closure's consumer): an incomplete closure
    /// is recorded on that run's `truncated` flag, which its later negation gates read.
    fn read_further(self, truncated: &Truncation) -> FactIndex {
        settle(truncated, self.facts)
    }
}

/// A property chain `x P y, y Q z => x R z`, in either premise order.
/// The caller has checked that both atoms are ordinary fact joins, with
/// no premise universals or other store reads.
#[derive(Clone, Copy)]
struct Composition<'a> {
    predicates: [&'a Term; 2],
    output: &'a Term,
    reversed: bool,
}

impl<'a> Composition<'a> {
    fn recursive(rule: &'a Rule) -> Option<Self> {
        let chain = Self::detect(rule)?;
        // The chain is flat. Check for premise binders without collecting
        // and deduplicating their names.
        if !chain.predicates.contains(&chain.output)
            || rule.premise.iter().any(|atom| {
                !matches!(relation(&atom[1]), Relation::Stored)
                    || atom.iter().any(|t| mentions_var(t, &premise_universal))
            })
        {
            return None;
        }
        Some(chain)
    }

    fn transitive(&self) -> bool {
        self.predicates[0] == self.predicates[1]
    }

    // Index a side if the opposite side seeds the first round
    // (first premise) or later rounds (the output predicate).
    fn index_predicates(&self) -> [Option<&'a Term>; 2] {
        let [left, right] = self.sides();
        [
            (self.reversed || right == self.output).then_some(left),
            (!self.reversed || left == self.output).then_some(right),
        ]
    }

    fn sides(&self) -> [&'a Term; 2] {
        let [a, b] = self.predicates;
        if self.reversed {
            [b, a]
        } else {
            [a, b]
        }
    }

    fn detect(rule: &'a Rule) -> Option<Self> {
        let [a, b] = rule.premise.as_slice() else {
            return None;
        };
        let [[s, output @ Term::Iri(_), o]] = rule.conclusion.as_slice() else {
            return None;
        };
        let connects = |left: &[Term; 3], right: &[Term; 3]| {
            matches!((left, right), (
                [Term::Var(x), Term::Iri(_), Term::Var(y)],
                [Term::Var(mid), Term::Iri(_), Term::Var(z)]
            ) if y == mid && x != y && y != z && x != z
                && s == &left[0] && o == &right[2]
                && ![x, y, z].iter().any(|v| unbindable_var(v)))
        };
        let reversed = !connects(a, b);
        if reversed && !connects(b, a) {
            return None;
        }
        Some(Self {
            predicates: [&a[1], &b[1]],
            output,
            reversed,
        })
    }

    fn seed_right(&self, position: usize) -> bool {
        self.reversed ^ (position == 1)
    }

    fn project<'t>(&'t self, left: &'t [Term; 3], right: &'t [Term; 3]) -> [&'t Term; 3] {
        [&left[0], self.output, &right[2]]
    }

    /// Follow a lone delta while it has exactly one continuation. The caller
    /// has just this rule and needs no proof. Only its head predicate grows,
    /// so the other relation stays fixed and projected endpoints stay atomic.
    fn advance(
        &self,
        seed: &mut HashedFact,
        facts: &mut FactIndex,
        allowance: &mut bounded::ClosureRounds,
        truncated: &Truncation,
    ) -> Result<(), String> {
        fn only<T>(mut hits: impl ExactSizeIterator<Item = T>) -> Option<T> {
            if hits.len() == 1 {
                hits.next()
            } else {
                None
            }
        }

        let Some(pos) = self.predicates.iter().position(|&p| p == self.output) else {
            return Ok(());
        };
        // Transitive rules have their own evaluator, so the predicates differ.
        let other = self.predicates[1 - pos];
        let [Some(edges), Some(target)] = facts.p.get_disjoint_mut([other, self.output]) else {
            return Ok(());
        };
        if edges.has_non_atomic_terms || target.has_non_atomic_terms {
            return Ok(());
        }
        let seed_right = self.seed_right(pos);
        // A duplicate insert into a full set could reorder the global scan.
        // Resume ordinary scheduling before growth or at a branch.
        while facts.all.len() < facts.all.capacity() {
            let current = seed.row();
            let row = if seed_right {
                only(edges.objects.matching(&edges.rows, &current.column(0)))
                    .map(|left| self.project(left, current))
            } else {
                only(edges.subjects.matching(&edges.rows, &current.column(2)))
                    .map(|right| self.project(current, right))
            };
            let Some(row) = row else {
                break;
            };
            let next = HashedFact::from(SharedFact::new(own_projection(row)));
            if !facts.all.insert(next.clone()) {
                break;
            }
            target.append(next.row().clone());
            *seed = next;
            #[cfg(test)]
            tests::CHAIN_STEPS.set(tests::CHAIN_STEPS.get() + 1);
            // The current round was charged already. Check the next one
            // even when it will resume in the ordinary evaluator.
            allowance.round(facts.all.len(), truncated)?;
        }
        Ok(())
    }

    /// Stream the final rule into a new predicate. For an existing predicate,
    /// the scheduler filters old facts by reference after a bounded prefix.
    fn insert_delta(
        &self,
        facts: &mut FactIndex,
        delta: &DeltaSeeds<'_>,
        next: &mut RoundDelta,
    ) -> bool {
        if facts.p.contains_key(self.output) {
            return false;
        }
        let mut target = PredicateFacts::default();
        // Insert directly until the first duplicate. Then probe before
        // copying endpoints for the rest of this delta.
        let mut probe = false;
        let handled = self.visit(&facts.p, Some(delta), |row, _| {
            if let Some(fact) = facts.all.insert_projection(row, probe, None) {
                target.append(fact.row().clone());
                next.push(fact);
            } else {
                probe = true;
            }
        });
        if !target.rows.is_empty() {
            #[cfg(test)]
            tests::STREAMED_ROWS.set(tests::STREAMED_ROWS.get() + target.rows.len());
            facts.p.insert(self.output.clone(), target);
        }
        handled
    }

    /// Visit the same firings as the general join, in premise order even
    /// when the second atom seeds a delta join. With atomic endpoints the
    /// only unification constraint is equality of the shared middle term.
    /// Decline before emitting anything if either relation needs substitution.
    fn visit(
        &self,
        predicates: &PredicateMap,
        delta: Option<&DeltaSeeds<'_>>,
        mut emit: impl FnMut([&Term; 3], [&[Term; 3]; 2]),
    ) -> bool {
        let [Some(a), Some(b)] = self.predicates.map(|p| predicates.get(p)) else {
            return true;
        };
        if a.has_non_atomic_terms || b.has_non_atomic_terms {
            return false;
        }
        let mut pair = |left: &[Term; 3], right: &[Term; 3]| {
            let g = self.project(left, right);
            let premises = if self.reversed {
                [right, left]
            } else {
                [left, right]
            };
            emit(g, premises);
        };
        // A naive round seeds just the first atom. Delta rounds seed each
        // position in turn, including both occurrences of a shared predicate.
        for (i, other) in [b, a].into_iter().enumerate() {
            let seed_right = self.seed_right(i);
            let mut extend = |seed: &SharedFact| {
                if seed_right {
                    for left in other.objects.matching(&other.rows, &seed.column(0)) {
                        pair(left, seed);
                    }
                } else {
                    for right in other.subjects.matching(&other.rows, &seed.column(2)) {
                        pair(seed, right);
                    }
                }
            };
            if let Some(delta) = delta {
                delta.visit(
                    self.predicates[i],
                    || true,
                    |row| {
                        extend(row);
                        true
                    },
                );
            } else {
                a.rows.iter().for_each(extend);
                break;
            }
        }
        true
    }
}

#[derive(Clone)]
enum DirectJoin<'a> {
    Chain(Composition<'a>),
    Predicate(PredicateJoin<'a>),
}

/// A mapping `?p M ?v` joins a fact `?s ?p ?o` on its predicate, in either
/// premise order. The head projects the fact columns, the mapped value or
/// constants without building a substitution for every pair.
#[derive(Clone)]
struct PredicateJoin<'a> {
    mapping: &'a Term,
    mapping_first: bool,
    head: [Projection<'a>; 3],
}

#[derive(Clone, Copy)]
enum Projection<'a> {
    Column(usize),
    Constant(&'a Term),
}

impl<'a> Projection<'a> {
    fn of(t: &'a Term, vars: &[&Term]) -> Option<Self> {
        match t {
            Term::Iri(_) | Term::Lit(..) => Some(Self::Constant(t)),
            _ => vars.iter().position(|&v| v == t).map(Self::Column),
        }
    }

    fn get(self, row: &[&'a Term]) -> &'a Term {
        match self {
            Self::Column(i) => row[i],
            Self::Constant(t) => t,
        }
    }
}

impl<'a> PredicateJoin<'a> {
    fn detect(rule: &'a Rule) -> Option<Self> {
        let [a, b] = rule.premise.as_slice() else {
            return None;
        };
        let [head] = rule.conclusion.as_slice() else {
            return None;
        };
        let mapping_first = matches!(a[1], Term::Iri(_));
        let (map, fact) = if mapping_first { (a, b) } else { (b, a) };
        let [key, mapping @ Term::Iri(_), value] = map else {
            return None;
        };
        if key != &fact[1] || !matches!(relation(mapping), Relation::Stored) {
            return None;
        }
        // Any further equality constraint needs the general unifier.
        let vars = [&fact[0], key, &fact[2], value];
        for (i, t) in vars.iter().enumerate() {
            if !matches!(t, Term::Var(v) if !unbindable_var(v)) || vars[..i].contains(t) {
                return None;
            }
        }
        let project = |t| Projection::of(t, &vars);
        Some(Self {
            mapping,
            mapping_first,
            head: [project(&head[0])?, project(&head[1])?, project(&head[2])?],
        })
    }

    /// The scheduler matches variable predicates against the full store each
    /// round. Here the fact subject is a distinct, unbound variable, so even
    /// a predicate bound to rdf:first/rest cannot compute over a bound list.
    fn visit(&self, facts: &FactIndex, mut emit: impl FnMut([Term; 3], [&[Term; 3]; 2])) -> bool {
        let Some(maps) = facts.p.get(self.mapping) else {
            return true;
        };
        // Check before emitting. A new mapping can expose an older compound
        // fact, and a new compound fact can join an existing mapping.
        if maps.has_non_atomic_terms
            || maps
                .rows
                .iter()
                .any(|row| facts.p.get(&row[0]).is_some_and(|p| p.has_non_atomic_terms))
        {
            return false;
        }
        #[cfg(test)]
        tests::PREDICATE_JOINS.set(tests::PREDICATE_JOINS.get() + 1);
        let mut pair = |map: &[Term; 3], fact: &[Term; 3]| {
            #[cfg(test)]
            tests::PREDICATE_PAIRS.set(tests::PREDICATE_PAIRS.get() + 1);
            let row = [&fact[0], &fact[1], &fact[2], &map[2]];
            let g = self.head.map(|col| col.get(&row).clone());
            let premises = if self.mapping_first {
                [map, fact]
            } else {
                [fact, map]
            };
            emit(g, premises);
        };
        // Preserve the unifier's scan order for both possible first atoms.
        if self.mapping_first {
            for map in &maps.rows {
                if let Some(target) = facts.p.get(&map[0]) {
                    for fact in &target.rows {
                        pair(map, fact);
                    }
                }
            }
        } else {
            for fact in facts.all.iter() {
                for map in maps.subjects.matching(&maps.rows, &fact.column(1)) {
                    pair(map, fact);
                }
            }
        }
        true
    }
}

/// The semi-naive forward-chaining fixpoint shared by the id-level and
/// term-level entry points ([`Closure`]), over a document whose own universals are its
/// document-level `__ua.` ones ([`run_closure_in`]).
fn run_closure(
    parsed: parser::Parsed,
    resolver: Option<&Resolver>,
    inherit: Option<VisitedDocs>,
    truncated: &Truncation,
    mode: StepMode,
    cycles: NegationCycles,
    runtime: Option<&RuntimeDocs>,
) -> Result<Closure, String> {
    let own = serialize::UNIVERSAL_VAR;
    run_closure_in(parsed, resolver, inherit, truncated, mode, cycles, runtime, own, &Escape::All)
}

/// [`run_closure`] over a document whose own universals are the variables named with the
/// prefix `own_universals`: `__ua.` for a document, `__ul.<k>.` for the statements of a
/// formula closed in the [`formula_closure`] run `k`. Only those can prove a rule
/// premise's own universal ([`independent_match`]).
/// `escape` preserves only the input formula's enclosing live names in a nested run;
/// every run escapes names minted by its own proofs before storing them.
#[allow(clippy::too_many_arguments)]
fn run_closure_in(
    parsed: parser::Parsed,
    resolver: Option<&Resolver>,
    // The import-cycle guard and runtime-parse allocator ([`VisitedDocs`]). `None` for a
    // TOP-LEVEL run (made fresh against `parsed`); a nested run reached through
    // `formula_closure` passes the PARENT's, so a `log:semantics` / `log:content` document
    // IRI active up the stack is still recognised, and a query or a pipeline stratum passes
    // the one its entry point made.
    // `Some` also means a caller reads this closure further (a query, the next document
    // of an explicit pipeline, a nested closure's consumer).
    inherit: Option<VisitedDocs>,
    // The run's cut record ([`Truncation`]): a fresh one only from a top-level entry
    // point; a nested run passes its parent's, so an inner cut reaches the parent.
    truncated: &Truncation,
    mode: StepMode,
    // What to do with rules on a cycle through negation ([`strata::stratify`]).
    cycles: NegationCycles,
    // The runtime-document table a TOP-LEVEL run draws on when its caller keeps one across
    // runs (a `MaterializedN3Graph`); `None` makes one fresh against `parsed`. Ignored
    // with `inherit`, whose run state already carries its table.
    runtime: Option<&RuntimeDocs>,
    // The prefix of this document's own universals.
    own_universals: &str,
    escape: &Escape,
) -> Result<Closure, String> {
    let mut parsed = parsed;
    // A document's `{ … } => false` runs with its rules, after them. One that a nested run
    // closes stays a statement of its formula.
    let n_rules = parsed.rules.len();
    let boolean_rules = if own_universals == serialize::UNIVERSAL_VAR {
        take_boolean_rules(&mut parsed)
    } else {
        Vec::new()
    };
    validate_rule_quantifiers(&parsed)?;
    // [SONNET-4.6] Rule existentials live in a namespace proven fresh against
    // every blank label in the parsed source, preventing a literal `_:__sk…`
    // from being captured by a minted conclusion blank. Labels ingested later
    // through document builtins or nested closure evaluation are outside this
    // initial-source guarantee.
    let labels = document_blank_labels(&parsed);
    let sk_prefix = fresh_blank_prefix(&labels, "__sk");
    // A caller reads this closure further (a query, the next document of an explicit
    // pipeline, a nested closure's consumer).
    let read_further = inherit.is_some();
    let visited = match inherit {
        Some(v) => v,
        None => run_shared::RunShared::new(match runtime {
            Some(r) => r.clone(),
            // One scan of the document's labels serves both namespaces.
            None => RuntimeDocs::for_labels(&labels),
        }),
    };
    let parser::Parsed { facts: facts0, mut rules, mut backward_rules, base } = parsed;
    // A top-level run keeps terms as deep as those it was handed (terms built in code can
    // nest past the parser's limit); rules cannot build deeper ([`bounded::given_terms`]).
    if !read_further {
        let rule_terms = rules
            .iter()
            .chain(&backward_rules)
            .flat_map(|r| r.premise.iter().chain(&r.conclusion).flatten());
        bounded::given_terms(truncated, facts0.iter().flatten().chain(rule_terms));
    }
    // Quote before scheduling or renaming the executable rules. A conclusion's
    // binder stays local in the statement even when firing promotes it.
    let implications = implication_evidence(&rules[..n_rules], &rules);
    if let Some(suffix) = own_universals.strip_prefix(LIFTED_UNIVERSAL) {
        let asserted = format!("{CLOSURE_CONCLUSION_UNIVERSAL}{suffix}");
        for r in &mut rules {
            rename_var_prefix(
                &mut r.conclusion,
                serialize::CONCLUSION_UNIVERSAL,
                &asserted,
            );
        }
    }
    // Premises evaluate left-to-right with no coroutining — reorder each
    // premise so a builtin runs only after the atoms that produce its inputs
    // (cwm evaluates builtins "when ready"; concat.n3 test13f writes the
    // producer AFTER the consumer).
    for r in rules.iter_mut().chain(backward_rules.iter_mut()) {
        r.premise = order_premise(&r.premise);
    }
    // Each rule's own premise universals (GH #6882): `None` for nearly every rule, whose
    // firings are then never inspected.
    let premise_meta: Vec<Option<PremiseUniversals>> =
        rules.iter_mut().map(|r| split_premise_universals(&mut r.premise)).collect();
    // STRATA (GH #6201, #5756): a rule that store-scope negates / aggregates over a
    // predicate this document derives runs in a later stratum than every rule deriving it.
    // A program with no such negation is ONE stratum and takes exactly the single-pass
    // loop below. Rules on a cycle through negation follow `cycles`.
    let strata = strata::stratify(&rules, &backward_rules, cycles)?;
    let mut facts = FactIndex::from_iter(facts0);
    boolean_rules.into_iter().for_each(|rule| facts.assert_rule(rule));
    let mut bw = BwCtx::new(&backward_rules, truncated.clone(), visited);
    bw.implications = implications;
    #[cfg(feature = "explain")]
    {
        bw.record_evidence = mode == StepMode::TermProof;
    }
    let record_premises = !matches!(mode, StepMode::None | StepMode::Conclusions);
    bw.cycles = cycles;
    bw.base = base;
    bw.resolver = resolver;
    // Derivation steps at the term level (interned to ids once at the end).
    let mut steps: Vec<DerivationStep> = Vec::new();

    // Which predicates can a backward rule conclude? A forward rule with a premise atom on
    // such a predicate cannot use the semi-naive delta restriction (a backward proof is not
    // a fact in any delta), so it re-evaluates fully each round — see `needs_full` below.
    let bw_concl_preds: FxHashSet<&str> = backward_rules
        .iter()
        .flat_map(|r| r.conclusion.iter())
        .filter_map(|c| match &c[1] {
            Term::Iri(i) => Some(i.as_str()),
            _ => None,
        })
        .collect();
    let bw_any_var_pred = backward_rules
        .iter()
        .flat_map(|r| r.conclusion.iter())
        .any(|c| matches!(&c[1], Term::Var(_)));

    // SEMI-NAIVE fixpoint: each round, a positive rule only fires on bindings that involve at
    // least one NEWLY-derived fact (the `delta`) — run once per join-atom position, with that
    // atom restricted to `delta` and the rest to all facts. This avoids re-deriving the whole
    // closure every round (the naive blow-up on recursive rule chains). Rules with scoped
    // negation are non-monotonic, and rules whose join atoms may be proven by BACKWARD rules
    // have support outside the fact deltas — both re-evaluate against ALL facts each round
    // (correct; the fixpoint still terminates because conclusions are deduped). So does every
    // rule whose premise reads the store outside its joins, by its relations' [`StoreRead`]
    // declarations ([`reads_store_outside_joins`]): scoped operators, list walks over a
    // stored list, and virtual list matches, none of which a join delta announces.
    // Pure-builtin rules over rule-local values (no join atom, no store read) fire only in
    // the naive rounds.
    let rule_meta: Vec<(Vec<usize>, bool)> = rules
        .iter()
        .map(|r| {
            // The asserted rule set is fixed. Only fact joins can seed a delta.
            let joins: Vec<usize> = r
                .premise
                .iter()
                .enumerate()
                .filter(|(_, p)| is_join_atom(p) && !quantified_implication(p))
                .map(|(i, _)| i)
                .collect();
            let needs_bw = joins.iter().any(|&k| match &r.premise[k][1] {
                Term::Iri(i) => bw_any_var_pred || bw_concl_preds.contains(i.as_str()),
                _ => !backward_rules.is_empty(),
            });
            (joins, needs_bw || reads_store_outside_joins(&r.premise))
        })
        .collect();

    // A rule that is evaluated against all facts gives the same rows again until a fact it
    // reads is new, so a round that added none of those skips it. `None` for a rule that
    // may read any fact, and for a rule that the deltas drive.
    let full_reads: Vec<Option<strata::Reads>> = rules
        .iter()
        .zip(&rule_meta)
        .map(|(r, &(_, needs_full))| {
            needs_full.then(|| strata::Reads::of(&r.premise, &backward_rules)).flatten()
        })
        .collect();

    // Conclusion EXISTENTIALS: blank labels in each rule's conclusion (fresh
    // instance per firing), and the conclusion's variables (the firing key —
    // one instantiation per distinct conclusion-relevant binding, so re-runs
    // of non-monotonic rules do not mint endless new blanks).
    let concl_meta: Vec<(Vec<String>, Vec<String>)> =
        rules.iter().map(|r| conclusion_existentials(&r.conclusion)).collect();
    let mut premises: Vec<_> = rules
        .iter()
        .zip(&premise_meta)
        .zip(&concl_meta)
        .map(|((r, us), (_, concl_vars))| {
            // A recorded proof names the premises, which takes the whole binding, and so does
            // the error of a rule that concludes nothing.
            let read = (!record_premises && !r.conclusion.is_empty()).then_some(&concl_vars[..]);
            Premise::of_rule(&r.premise, us.as_deref(), own_universals, read)
        })
        .collect();
    let mut fired: Vec<FxHashSet<String>> = vec![FxHashSet::default(); rules.len()];
    let mut scratch = FiringScratch::default();
    let mut sk_counter = 0usize;

    // Simple binary joins can project conclusions directly. Keep
    // the general evaluator for backward proof paths and for metered joins,
    // which must charge every intermediate binding before each firing.
    let direct = bw.unnamed() && bw.work.is_unbounded();
    let mut direct_joins = vec![None; rules.len()];

    // TRANSITIVITY fast path: rules of the exact shape `{?x P ?y. ?y P ?z} => {?x P ?z}`
    // (ground predicate, three distinct variables, single conclusion, no existentials, not
    // needs_full). The generic semi-naive join is NONLINEAR for these — a new fact joins the
    // FULL P-relation, so on an N-chain every closure pair is re-derived once per intermediate
    // node, O(N³) bindings. Instead evaluate the LINEAR equivalent `R(x,y), GEN(y,z) ⊢ R(x,z)`
    // where GEN is the set of P-edges NOT derived by the transitive rule itself (input facts +
    // facts from other rules): TC(GEN) = TC(R), and each closure pair is derived once per
    // incoming generator edge — O(N²) total. Delta directions: a new fact extends forward
    // through `gen_out` only; a new GENERATOR edge extends every existing path ending at its
    // start backward through the full `po` index. Facts derived by both a transitive rule and
    // another rule may be marked generator or not — both are sound (GEN ⊆ R) and complete
    // (every fact with no transitive-rule derivation is marked).
    struct TransState {
        pred: Term,                          // the ground predicate P
        gen_out: FxHashMap<Term, Vec<Term>>, // generator edges: subject -> objects
        gen_set: FxHashSet<SharedFact>,      // generator membership
    }

    impl TransState {
        /// Emit endpoints and the middle term in the original firing order,
        /// charging each adjacency before visiting any of its paths.
        fn visit<'a, 'p>(
            &self,
            seeds: impl Iterator<Item = &'a SharedFact>,
            reverse_index: impl Fn(&SharedFact) -> Option<&'p PredicateFacts>,
            bw: &BwCtx<'_>,
            mut emit: impl FnMut([&Term; 3], &Term),
        ) {
            for f in seeds {
                if f[1] != self.pred {
                    continue;
                }
                // Forward: extend each new path through generator edges.
                if let Some(zs) = self.gen_out.get(&f[2]) {
                    if !bw.work.charge(zs.len(), &bw.truncated) {
                        break;
                    }
                    for z in zs {
                        emit([&f[0], &self.pred, z], &f[2]);
                    }
                }
                // Backward: extend all paths ending at a new generator's start.
                if let Some(pred) = reverse_index(f) {
                    let paths = pred.objects.matching(&pred.rows, &f.column(0));
                    if !bw.work.charge(paths.len(), &bw.truncated) {
                        break;
                    }
                    for path in paths {
                        emit([&path[0], &self.pred, &f[2]], &f[0]);
                    }
                }
            }
        }
    }

    let mut trans_states: Vec<TransState> = Vec::new();
    let mut trans_rules: FxHashMap<usize, usize> = FxHashMap::default(); // rule -> state index
    for (ri, rule) in rules.iter().enumerate() {
        let (joins, needs_full) = &rule_meta[ri];
        // A premise universal must reach [`Premise::prune`], which the fast path skips.
        if premise_meta[ri].is_some() || joins.len() != 2 {
            continue;
        }
        if *needs_full {
            if direct {
                direct_joins[ri] = PredicateJoin::detect(rule).map(DirectJoin::Predicate);
            }
            continue;
        }
        let Some(chain) = Composition::detect(rule) else {
            continue;
        };
        if chain.predicates != [chain.output; 2] {
            if direct {
                direct_joins[ri] = Some(DirectJoin::Chain(chain));
            }
            continue;
        }
        let pred = chain.output;
        let si = match trans_states.iter().position(|st| &st.pred == pred) {
            Some(i) => i,
            None => {
                trans_states.push(TransState {
                    pred: pred.clone(),
                    gen_out: FxHashMap::default(),
                    gen_set: FxHashSet::default(),
                });
                trans_states.len() - 1
            }
        };
        trans_rules.insert(ri, si);
    }
    let walk = match direct_joins.as_slice() {
        [Some(DirectJoin::Chain(chain))] if mode == StepMode::None => Some(chain),
        _ => None,
    };
    let stream_transitive = direct && mode == StepMode::None && !read_further && rules.len() == 1;
    // With only transitivity rules the input already contains every
    // generator. Mixed programs must still mark all derivations of a row.
    let track_generators = !trans_states.is_empty() && trans_rules.len() < rules.len();
    // A pure transitive program has no scoped reads. Only downstream
    // readers and debug checks can request a full closing round there.
    let need_gen_set = track_generators || read_further || cfg!(debug_assertions);
    // A lone streaming rule will mutate the global set as it goes. Save
    // its initial scan order here, which can differ from predicate order.
    let mut initial = Vec::new();
    // Seed the generators: every input P-edge.
    for st in trans_states.iter_mut() {
        for f in facts.all.iter() {
            if f[1] == st.pred {
                if stream_transitive {
                    initial.push(f.clone());
                }
                if need_gen_set {
                    st.gen_set.insert(f.clone());
                }
                st.gen_out.entry(f[0].clone()).or_default().push(f[2].clone());
            }
        }
    }

    // Which strata close with a naive round in every build: those whose facts a later
    // negation or aggregation reads, so that the gate's "complete store" premise does not
    // rest on the scheduler's classification. A later rule that reads the store through a
    // scope (`log:notIncludes`, `log:collectAllIn`, `log:forAllIn`, a store-scoped
    // `log:includes`) marks every earlier stratum; a run whose closure a caller reads
    // further (a query, the next document of an explicit pipeline, a nested closure)
    // marks its last stratum. A positive program with no such reader keeps the
    // semi-naive fast path.
    let scoped = |ri: usize| {
        rules[ri]
            .premise
            .iter()
            .any(|p| matches!(relation(&p[1]).store_read(), StoreRead::Scoped))
    };
    let mut close_naively = vec![false; strata.n_strata];
    for ri in (0..rules.len()).filter(|&ri| scoped(ri)) {
        let st = strata.rule_stratum.as_ref().map_or(0, |rs| rs[ri]);
        if st == strata::DROPPED {
            continue;
        }
        for c in close_naively.iter_mut().take(st) {
            *c = true;
        }
    }
    if read_further {
        if let Some(last) = close_naively.last_mut() {
            *last = true;
        }
    }

    // The closure's round and fact allowance (the run's `ClosureLimits`): a rule set that
    // never saturates (GH #6757) stops with a cut and an error instead of running forever.
    // Its term-size allowance is checked where builtins derive terms (GH #6771).
    let mut allowance = bounded::ClosureRounds::forward(truncated);
    for (stratum, &close_naively) in close_naively.iter().enumerate() {
        let mut delta = RoundDelta::default();
        // Queue the same allocation the indexes will keep. Draining the
        // buffer after each round reuses its slots for the next round.
        let mut produced: Vec<DerivationStep<SharedFact>> = Vec::new();
        let mut first_round = true;
        // The current round is the stratum's closing naive round.
        let mut closing_check = false;
        loop {
            bounded::ClosureRounds::round(&mut allowance, facts.all.len(), truncated)?;
            bw.work.round();
            // A nested closure failed, or the negation gate refused, in an earlier round:
            // the run fails with that error at the end anyway, so stop here instead of
            // re-evaluating (a failed nested closure is retried every round, and each
            // retry re-runs every level under it).
            if let Some(e) = bw.nested_error.take() {
                return Err(e);
            }
            // A round with `first_round` set is NAIVE: every rule over the whole fact set.
            let naive_round = first_round;
            if let (false, Some(chain), Some(seed)) = (naive_round, walk, &mut delta.single) {
                chain.advance(seed, &mut facts, &mut allowance, truncated)?;
            }
            // On delta joins, let insertion reject duplicates in a bounded
            // prefix of the queue. Proof selection and mixed transitivity
            // need to know which rows were absent at the start of the round.
            // Stay within the set's spare capacity: even a duplicate insert
            // into a full set can trigger growth and reorder subsequent scans.
            let defer_until = if naive_round || record_premises || track_generators {
                0
            } else {
                delta.len().min(facts.all.capacity() - facts.all.len())
            };
            let delta_seeds = DeltaSeeds::new(&delta);
            let changed = OnceCell::new();
            let unchanged = |ri: usize| {
                // After a cut every negation must reach [`negation_gate`] again.
                !naive_round
                    && truncated.get().is_none()
                    && full_reads[ri].as_ref().is_some_and(|reads| {
                        let facts = || delta.iter().map(|f| &**f);
                        !changed.get_or_init(|| strata::Changed::of(facts())).touches(reads)
                    })
            };
            let mut new_delta = RoundDelta::default();
            for (ri, rule) in rules.iter().enumerate() {
                if strata
                    .rule_stratum
                    .as_ref()
                    .is_some_and(|rs| rs[ri] != stratum)
                {
                    continue;
                }
                if unchanged(ri) {
                    continue;
                }
                let (joins, needs_full) = &rule_meta[ri];
                // The last rule can insert as it goes when no earlier
                // candidate is waiting and no proof or generator needs ties.
                if let Some(DirectJoin::Chain(chain)) = &direct_joins[ri] {
                    if !naive_round
                        && !delta.many.is_empty()
                        && ri + 1 == rules.len()
                        && produced.is_empty()
                        && mode == StepMode::None
                        && !track_generators
                        && chain.insert_delta(&mut facts, &delta_seeds, &mut new_delta)
                    {
                        continue;
                    }
                }
                let mut remaining = if *needs_full {
                    0
                } else {
                    defer_until.saturating_sub(produced.len())
                };
                let mut should_queue = |g: &[Term; 3]| {
                    // Bound the extra live data even on a high fan-out join
                    // that reproduces old facts with large or compound terms.
                    if remaining > 0 {
                        remaining -= 1;
                        if g.iter().all(small_atom) {
                            #[cfg(test)]
                            tests::DEFERRED_PROBES.set(tests::DEFERRED_PROBES.get() + 1);
                            return true;
                        }
                    }
                    !facts.all.contains(g)
                };
                let mut queue = |g, prem| produced.push((SharedFact::new(g), ri, prem));
                if let Some(&si) = trans_rules.get(&ri) {
                    let st = &trans_states[si];
                    if stream_transitive && !closing_check {
                        let Some(pred) = facts.p.get_mut(&st.pred) else {
                            continue;
                        };
                        // Only the initial round has generators. Later rounds
                        // read the previous delta, disjoint from the set we grow.
                        let seeds = std::mem::take(&mut initial);
                        let mut pending = Vec::new();
                        let mut probe = false;
                        st.visit(
                            seeds.iter().chain(delta.iter()),
                            |_| naive_round.then_some(&*pred),
                            &bw,
                            |row, _| {
                                if let Some(fact) =
                                    facts.all.insert_projection(row, probe, Some(&new_delta))
                                {
                                    pending.push(fact.row().clone());
                                    new_delta.push(fact);
                                } else {
                                    probe = true;
                                }
                            },
                        );
                        if naive_round {
                            // No later delta contains a generator. A debug closing
                            // check can rebuild the index from the ordered rows.
                            pred.objects.positions.take();
                        }
                        // Both directions must see the previous round's index.
                        #[cfg(test)]
                        tests::STREAMED_ROWS.set(tests::STREAMED_ROWS.get() + pending.len());
                        for row in pending {
                            pred.append(row);
                        }
                        continue;
                    }
                    let (single, rows) = if naive_round {
                        (None, &facts.all)
                    } else {
                        (delta.single.as_ref().map(HashedFact::row), &delta.many)
                    };
                    // Only a matching generator needs the reverse index. Other
                    // rules can drive many rounds without touching this predicate.
                    let reverse_index = |f: &SharedFact| {
                        let generator = if track_generators || closing_check {
                            st.gen_set.contains(f)
                        } else {
                            naive_round
                        };
                        if generator {
                            facts.p.get(&st.pred)
                        } else {
                            None
                        }
                    };
                    st.visit(
                        single.into_iter().chain(rows.iter()),
                        reverse_index,
                        &bw,
                        |row, mid| {
                            let g = own_projection(row);
                            if should_queue(&g) {
                                let prem = if record_premises {
                                    let [x, p, z] = row;
                                    vec![
                                        Evidence::Fact(own_projection([x, p, mid])),
                                        Evidence::Fact(own_projection([mid, p, z])),
                                    ]
                                } else {
                                    Vec::new()
                                };
                                queue(g, prem);
                            }
                        },
                    );
                    continue;
                }
                if let Some(join) = &direct_joins[ri] {
                    let changes = (!naive_round).then_some(&delta_seeds);
                    let mut emit = |g, pair: [&[Term; 3]; 2]| {
                        if !should_queue(&g) {
                            return;
                        }
                        let prem = if record_premises {
                            pair.map(|row| Evidence::Fact(row.clone())).into()
                        } else {
                            Vec::new()
                        };
                        queue(g, prem);
                    };
                    let handled = match join {
                        DirectJoin::Chain(chain) => chain.visit(&facts.p, changes, |row, pair| {
                            emit(own_projection(row), pair)
                        }),
                        DirectJoin::Predicate(plan) => plan.visit(&facts, emit),
                    };
                    if handled {
                        continue;
                    }
                }
                let bindings: Vec<Binding> = if naive_round || *needs_full || joins.is_empty() {
                    // A naive round, or a rule that reads the store outside its joins
                    // (every round): full evaluation, with no delta seeding. A constant
                    // rule (no join) fires only in naive rounds.
                    if naive_round || *needs_full {
                        match bw.root_path(ri) {
                            Some(root) => {
                                match_premise(&mut premises[ri], &facts, JoinMode::All, &bw, root)
                            }
                            None => Vec::new(),
                        }
                    } else {
                        Vec::new()
                    }
                } else {
                    // Semi-naive: union over delta-at-each-join-position (dedup via facts.insert).
                    let mut bs = Vec::new();
                    for &k in joins {
                        let Some(root) = bw.root_path(ri) else { break };
                        bs.extend(match_premise(
                            &mut premises[ri],
                            &facts,
                            JoinMode::Delta(&delta_seeds, k),
                            &bw,
                            root,
                        ));
                    }
                    bs
                };
                if ri >= n_rules && !bindings.is_empty() {
                    // A run that was cut may have lost what a negation in the premise reads.
                    let refused = bw.nested_error.take().or_else(|| truncated.refusal());
                    return Err(refused.unwrap_or_else(|| inference_fuse(&rule.premise, bindings, truncated)));
                }
                let (concl_blanks, concl_vars) = &concl_meta[ri];
                // The rule's firings, charged before any conclusion is instantiated.
                if !bw.work.charge(bindings.len().saturating_mul(rule.conclusion.len()), truncated) {
                    continue;
                }
                let mut emit = |b: &Binding, sk: Option<&FxHashMap<String, String>>| {
                    for c in &rule.conclusion {
                        let c = match sk {
                            Some(map) => rename_blanks(c, map),
                            None => c.clone(),
                        };
                        if let Some(g) = ground_triple(&c, b, &bw.truncated, escape) {
                            // A conclusion past the term-depth limit is dropped, as a cut.
                            if !facts.contains(&g)
                                && bw.settle(bounded::generated(&bw.truncated, &g))
                            {
                                let prem = if record_premises {
                                    supporting_premises(
                                        rule, b, premise_meta[ri].is_some(), &facts, &bw, escape,
                                    )
                                } else {
                                    Vec::new()
                                };
                                queue(g, prem);
                            }
                        }
                    }
                };
                if concl_blanks.is_empty() {
                    // Which binding of a shared firing key arrives first is not observable
                    // here: the proof step a fact records is chosen over the whole round's
                    // `produced` list below (GH #6844), not per rule.
                    for b in &bindings {
                        emit(b, None);
                    }
                    continue;
                }
                // Fresh conclusion existentials: rename the conclusion's blanks once per
                // distinct (rule, conclusion-binding) firing, numbered in the canonical order
                // of this round's new firings so a label never depends on hash-set traversal
                // order (GH #6749).
                let tie_break = record_premises;
                let firings = canonical_new_firings(
                    bindings,
                    concl_vars,
                    &mut fired[ri],
                    tie_break,
                    &mut scratch,
                );
                let base = sk_counter;
                sk_counter += firings.len();
                for (rank, b) in firings {
                    let n = base + rank + 1;
                    let sk: FxHashMap<String, String> = concl_blanks
                        .iter()
                        .map(|l| (l.clone(), format!("{}{}_{}", sk_prefix, n, l)))
                        .collect();
                    emit(&b, Some(&sk));
                }
            }
            // A transitivity-only program needs the reverse index again
            // only for a full closing scan. Keep it for downstream readers.
            // A debug-only closing check can rebuild it from the ordered rows.
            if naive_round && !track_generators && !close_naively && !produced.is_empty() {
                for st in &trans_states {
                    if let Some(pred) = facts.p.get_mut(&st.pred) {
                        pred.objects.positions.take();
                    }
                }
            }
            // Generator marking for the transitivity fast path: among this round's NEW facts on a
            // transitive predicate, those with at least one NON-transitive-rule derivation are
            // generators (a fact may be produced by several rules in one round — OR the flags).
            #[expect(
                clippy::mutable_key_type,
                reason = "SharedFact hashes and compares only immutable terms"
            )]
            let mut trans_new = GeneratorMarks::default();
            // The proof step a fact records is the derivation at its FIRST entry in
            // `produced` — `facts.insert` below is the dedup — and `produced` is built in the
            // order the delta and fact sets yield their rows. THREE independent
            // producers put several derivations of one conclusion in it: a rule whose
            // conclusion is symmetric or has several triples derives one fact under several
            // DISTINCT firing keys (one key gives one conclusion, but one conclusion can come
            // from many keys); different rules derive the same fact in one round; and the
            // transitivity fast path pushes one entry per intermediate path, over a `gen_out`
            // adjacency whose own order comes from a hash map. So `why()` could name
            // different premises run to run and native vs `wasm32`.
            //
            // Swap each conclusion's CANONICAL derivation into that conclusion's first slot:
            // least premise vector (lexicographic under [`step_precedes`]), then least rule
            // index. A swap only ever exchanges two entries that carry the SAME conclusion,
            // so the multiset of (conclusion, rule) pairs the generator OR below and
            // `facts.insert` see is untouched — it decides which derivation `why()` names and
            // nothing else (GH #6844). Doing it here, once over the round, covers every
            // producer; collapsing one rule's bindings by firing key cannot.
            if record_premises && produced.len() > 1 {
                #[expect(
                    clippy::mutable_key_type,
                    reason = "SharedFact hashes and compares only immutable terms"
                )]
                let mut slot: FxHashMap<SharedFact, usize> = FxHashMap::default();
                for i in 0..produced.len() {
                    let j = *slot.entry(produced[i].0.clone()).or_insert(i);
                    if j != i && step_precedes(&produced[i], &produced[j]) {
                        produced.swap(i, j);
                    }
                }
            }
            for (g, ri, prem) in produced.drain(..) {
                let fact = HashedFact::from(g);
                let is_new = facts.insert(fact.clone());
                let g = fact.row();
                // With generator tracking every producer checked absence
                // against the frozen store, so duplicates are new this round.
                if track_generators && trans_states.iter().any(|st| st.pred == g[1]) {
                    *trans_new.entry(g.clone()).or_default() |= !trans_rules.contains_key(&ri);
                }
                if is_new {
                    if mode != StepMode::None {
                        steps.push(((**g).clone(), ri, prem));
                    }
                    new_delta.push(fact);
                }
            }
            #[cfg(test)]
            tests::GENERATOR_MARKS.set(tests::GENERATOR_MARKS.get() + trans_new.len());
            for (g, non_trans) in trans_new {
                if !non_trans {
                    continue;
                }
                if let Some(st) = trans_states.iter_mut().find(|st| st.pred == g[1]) {
                    if st.gen_set.insert(g.clone()) {
                        st.gen_out
                            .entry(g[0].clone())
                            .or_default()
                            .push(g[2].clone());
                    }
                }
            }
            first_round = false;
            if new_delta.len() == 0 {
                // A stratum that a later negation or aggregation reads closes with a NAIVE
                // round: every rule fully evaluated over the whole fact set, no delta
                // seeding. Anything it derives resumes the loop, so the stratum ends at a
                // true fixpoint whatever the scheduler's classification. Debug builds close
                // EVERY stratum this way and assert the round derives nothing, so a
                // classification gap fails the tests instead of costing a round.
                if (cfg!(debug_assertions) || close_naively) && !naive_round {
                    closing_check = true;
                    first_round = true;
                    continue;
                }
                break;
            }
            debug_assert!(
                !closing_check,
                "n3 semi-naive scheduling gap: a naive round derived {} new fact(s), e.g. {:?}",
                new_delta.len(),
                new_delta.iter().next()
            );
            closing_check = false;
            delta = new_delta;
        }
    }
    if let Some(e) = bw.nested_error.take().or_else(|| truncated.refusal()) {
        return Err(e);
    }
    let skipped = strata
        .rule_stratum
        .as_ref()
        .is_some_and(|rs| rs.contains(&strata::DROPPED));
    let facts = if skipped {
        Bounded::cut(
            facts,
            "NegationCycles::FailClosed skipped rules on a negation cycle in an earlier \
             document, so the closure it carries lacks what they derive",
        )
    } else {
        Bounded::complete(facts)
    };
    Ok(Closure {
        facts,
        steps,
        warning: strata.warning,
    })
}

/// Takes the rules with a boolean side from the facts of a document. Those that conclude
/// `false` can stop the run, so they go to its rules, after the others. The rest do
/// nothing: `{ … } => true` says nothing, and `false => { … }` never applies.
fn take_boolean_rules(parsed: &mut parser::Parsed) -> Vec<[Term; 3]> {
    if !parsed.facts.iter().any(|f| parser::boolean_rule(f).is_some()) {
        return Vec::new();
    }
    let is = |t: &Term, value: &str| matches!(t, Term::Lit(v, ..) if v == value);
    let mut taken = Vec::new();
    for fact in std::mem::take(&mut parsed.facts) {
        match parser::boolean_rule(&fact) {
            None => parsed.facts.push(fact),
            Some([premise, conclusion]) => {
                if is(conclusion, "false") && !is(premise, "false") {
                    parsed.rules.push(parser::refuting_rule(premise));
                }
                taken.push(fact);
            }
        }
    }
    taken
}

/// The error for a rule `{ premise } => false` that applies with these `bindings`. It shows
/// the premise with the values of one of them, the same one in every run.
fn inference_fuse(premise: &[[Term; 3]], bindings: Vec<Binding>, run: &Truncation) -> String {
    /// Characters of the premise that the message shows.
    const SHOWN: usize = 2000;
    let mut vars: Vec<String> = premise.iter().flat_map(variables).collect();
    vars.sort_unstable();
    vars.dedup();
    let first = canonical_new_firings(
        bindings,
        &vars,
        &mut FxHashSet::default(),
        false,
        &mut FiringScratch::default(),
    )
    .into_iter()
    .min_by_key(|(rank, _)| *rank);
    let shown = premise.iter().map(|row| {
        let value = |t: &Term| {
            let bound = first.as_ref().and_then(|(_, b)| bounded::substitute_deep(t, b, run));
            serialize::display_lossy(bound.as_ref().unwrap_or(t))
        };
        row.each_ref().map(value).join(" ")
    });
    let mut shown = shown.collect::<Vec<_>>().join(" . ");
    if let Some((at, _)) = shown.char_indices().nth(SHOWN) {
        shown.truncate(at);
        shown.push('…');
    }
    let shown = if shown.is_empty() { "{}".into() } else { format!("{{ {shown} }}") };
    format!("n3: inference fuse: a rule concludes false, and its premise holds: {shown}")
}

/// Whether [`intern_closure`] builds `N3ProofRun::closure_keys` — a TYPE-level choice, so
/// the plain materialization paths ([`reason_n3`], the stratified closure) do no identity
/// key encoding or allocation for closure rows at all; only [`reason_n3_proof_run`] pays.
trait KeyMode {
    const COLLECT: bool;
}
/// Leave `closure_keys` empty.
enum NoKeys {}
/// Key every closure row.
enum CollectKeys {}
impl KeyMode for NoKeys {
    const COLLECT: bool = false;
}
impl KeyMode for CollectKeys {
    const COLLECT: bool = true;
}

/// Gather IRI slices from scattered fact rows before probing the dictionary.
/// Keep other terms intact for the usual literal and blank node handling.
#[derive(Clone, Copy, PartialEq)]
enum StagedTerm<'a> {
    Iri(&'a str),
    Other(&'a Term),
}

// One slot per hash bucket bounds memory and the cost of a collision.
// The borrowed keys live only as long as this traversal of the closure.
const IRI_SLOTS: usize = 4096;

impl<'a> StagedTerm<'a> {
    fn borrow(t: &'a Term) -> Self {
        match t {
            Term::Iri(i) => Self::Iri(i),
            _ => Self::Other(t),
        }
    }

    fn cached_endpoint(
        self,
        dict: &mut Dict,
        slots: &mut [Option<(&'a str, Id)>],
    ) -> Result<Id, String> {
        use std::hash::BuildHasher;
        let Self::Iri(iri) = self else {
            return self.intern(dict);
        };
        let hash = rustc_hash::FxBuildHasher.hash_one(iri) as usize;
        let slot = &mut slots[hash % IRI_SLOTS];
        if let Some((key, id)) = *slot {
            if key == iri {
                return Ok(id);
            }
        }
        let id = self.intern(dict)?;
        *slot = Some((iri, id));
        Ok(id)
    }

    fn intern(self, dict: &mut Dict) -> Result<Id, String> {
        match self {
            Self::Iri(iri) => {
                #[cfg(test)]
                tests::STAGED_IRIS.set(tests::STAGED_IRIS.get() + 1);
                Ok(dict.intern_iri(iri))
            }
            Self::Other(t) => intern(dict, t),
        }
    }
}

/// Stage dictionary-ready terms without changing the order of the input.
fn intern_staged<'a>(
    dict: &mut Dict,
    mut rows: impl ExactSizeIterator<Item = [StagedTerm<'a>; 3]>,
    structure_len: usize,
) -> Result<Vec<[Id; 3]>, String> {
    // Choose the endpoint lookup once per batch. When the vocabulary
    // keeps growing, the inner loop only needs ordinary dictionary calls.
    fn emit<'a>(
        batch: &[[StagedTerm<'a>; 3]],
        dict: &mut Dict,
        predicates: &mut [Option<(StagedTerm<'a>, Id)>; 2],
        out: &mut Vec<[Id; 3]>,
        mut endpoint: impl FnMut(StagedTerm<'a>, &mut Dict) -> Result<Id, String>,
    ) -> Result<(), String> {
        for &[s, p, o] in batch {
            let subject = endpoint(s, dict)?;
            let predicate = match *predicates {
                [Some((key, id)), _] | [_, Some((key, id))] if key == p => id,
                _ => {
                    let id = p.intern(dict)?;
                    *predicates = [Some((p, id)), predicates[0]];
                    id
                }
            };
            out.push([subject, predicate, endpoint(o, dict)?]);
        }
        Ok(())
    }

    // Dictionary IDs depend on first occurrence in the global fact order.
    // Gather a bounded batch in that order, then intern it left to right.
    // Keep the predicate cache across batch boundaries.
    const SAMPLE: usize = 1024;
    let mut slots = Vec::new();
    let mut predicates = [None; 2];
    let mut out = Vec::with_capacity(rows.len() + structure_len);
    let mut batch = [[StagedTerm::Iri(""); 3]; 32];
    while rows.len() > 0 {
        // A small vocabulary after the initial rows suggests repeated
        // endpoints. Only allocate if enough rows remain to reuse their IDs.
        if out.len() == SAMPLE && rows.len() >= SAMPLE && dict.len() <= SAMPLE {
            slots.resize(IRI_SLOTS, None);
        }
        let n = rows.len().min(batch.len());
        for (slot, row) in batch[..n].iter_mut().zip(&mut rows) {
            *slot = row;
        }
        let batch = &batch[..n];
        if slots.is_empty() {
            emit(batch, dict, &mut predicates, &mut out, StagedTerm::intern)?;
        } else {
            emit(batch, dict, &mut predicates, &mut out, |term, dict| {
                term.cached_endpoint(dict, &mut slots)
            })?;
        }
    }
    Ok(out)
}

/// Intern a term-level closure + derivation into the dictionary ([`reason_n3`] /
/// [`reason_n3_proof`] output form). Errors on formula-valued facts, which have
/// no dictionary representation (use [`reason_n3_terms`] for those documents).
/// `closure_keys` is filled only under [`CollectKeys`]; each [`ProofStep`] always carries
/// its keys (there are no steps without derivation tracking).
fn intern_closure<K: KeyMode>(
    dict: &mut Dict,
    facts: &FactIndex,
    steps: &[DerivationStep],
) -> Result<N3ProofRun, String> {
    intern_rows::<K>(dict, facts.iter(), || facts.all_atomic(), steps)
}

fn intern_atomic<'a>(
    dict: &mut Dict,
    rows: impl ExactSizeIterator<Item = [&'a Term; 3]>,
) -> Result<N3ProofRun, String> {
    Ok(N3ProofRun {
        closure: intern_staged(dict, rows.map(|r| r.map(StagedTerm::borrow)), 0)?,
        closure_keys: Vec::new(),
        steps: Vec::new(),
    })
}

fn intern_rows<'a, K: KeyMode>(
    dict: &mut Dict,
    rows: impl ExactSizeIterator<Item = &'a [Term; 3]> + Clone,
    all_atomic: impl FnOnce() -> bool,
    steps: &'a [DerivationStep],
) -> Result<N3ProofRun, String> {
    // Proof premises can contain lists even when the facts are all atomic.
    let can_stage = !K::COLLECT && steps.is_empty();
    if can_stage && all_atomic() {
        return intern_atomic(dict, rows.map(|r| r.each_ref()));
    }
    // First-class list values have no dictionary representation — expand them
    // into rdf:first/rest blank-node chains (one chain per list VALUE, shared
    // across the facts that mention it).
    // The same expander also expands the proof rows below, so its cell labels must be
    // fresh against THOSE blanks too — seed it from both.
    let step_rows = steps
        .iter()
        .flat_map(|(g, _, prem)| std::iter::once(g).chain(prem.iter().map(Evidence::statement)));
    let exp = ListExpander::new(rows.clone().chain(step_rows));
    // Keys describe the original N3 values, followed by the generated list cells.
    let closure_keys = if K::COLLECT {
        rows.clone()
            .map(serialize::statement_keys)
            .chain(exp.structure().map(|row| serialize::statement_keys(&row)))
            .collect()
    } else {
        Vec::new()
    };
    let out = if can_stage && !exp.lists_in_triples {
        // Discovery already assigned every list a canonical head. Substitute
        // just those heads and keep ordinary terms on the batched path.
        let staged = rows.map(|r| r.each_ref().map(|t| exp.stage(t)));
        let mut out = intern_staged(dict, staged, exp.cell_count * 2)?;
        exp.append_structure(dict, &mut out)?;
        out
    } else {
        exp.intern_rows(dict, rows)?
    };
    // Intern the proof steps (list terms expanded to their chain heads; the
    // chain structure itself is already in the closure rows above).
    let mut proof = Vec::with_capacity(steps.len());
    for (g, ri, prem) in steps {
        let conclusion = exp.intern_row(dict, g)?;
        let rows = prem.iter().map(Evidence::statement);
        let premises = rows
            .clone()
            .map(|p| exp.intern_row(dict, p))
            .collect::<Result<Vec<_>, _>>()?;
        proof.push(ProofStep {
            conclusion,
            rule: *ri,
            premises,
            conclusion_key: serialize::statement_keys(g),
            premise_keys: rows.map(serialize::statement_keys).collect(),
        });
    }
    Ok(N3ProofRun { closure: out, closure_keys, steps: proof })
}

/// Expands first-class `Term::List` values into rdf:first/rest blank-node
/// chains for consumers that need pure RDF triples (the dictionary-interning
/// entry points). One chain per distinct list value; `()` becomes `rdf:nil`.
///
/// Cell labels are minted under a `prefix` proven fresh against every blank
/// label reachable in the rows the expander was built for ([`ListExpander::new`]) —
/// a generated cell can therefore never be the same RDF node as a blank the
/// caller is already carrying (a document blank or a projected query answer
/// literally spelled `_:_l1` would otherwise MERGE with a generated cell and
/// emit a semantically wrong graph).
///
/// Within that prefix the cells are numbered in the canonical order of the list VALUES
/// reachable in those rows ([`ListExpander::new`] assigns their heads up front, in
/// `serialize::term_cmp` order), so a cell label never depends on the order a fact hash set
/// yields the rows (GH #6844).
struct ListExpander<'a> {
    // A list inside a triple term requires rebuilding the enclosing term.
    lists_in_triples: bool,
    heads: FxHashMap<&'a Term, Term>,
    // Nonempty lists in cell numbering order. Borrow their members until
    // the original rows have been interned and the chains can be emitted.
    chains: Vec<&'a [Term]>,
    cell_count: usize,
    prefix: String,
}

impl<'a> ListExpander<'a> {
    /// An expander whose cell labels are fresh against every blank reachable in
    /// `rows` — which must cover EVERY row this expander will be asked to
    /// expand, since the prefix is fixed at construction.
    fn new(rows: impl IntoIterator<Item = &'a [Term; 3]>) -> Self {
        let mut seen = FxHashSet::default();
        let mut lists: Vec<&Term> = Vec::new();
        let mut lists_in_triples = false;
        for r in rows {
            r.iter().for_each(|t| {
                term_blank_labels(t, &mut seen);
                let before = lists.len();
                reachable_lists(t, &mut lists);
                lists_in_triples |= matches!(t, Term::Triple(_)) && lists.len() != before;
            });
        }
        let prefix = fresh_blank_prefix(&seen, "_l");
        // Number the cells in the canonical order of the list VALUES, not in the order the
        // rows happen to arrive: `rows` is usually drained from a fact hash SET, so the
        // arrival order depends on insertion history and on the hasher's word size (native
        // vs `wasm32`), and a cell label is a blank-node identity that shows up in `why()`
        // strings, `term_key`s and `sparq-prov` IRIs. Registering every reachable list up
        // front in one canonical term order makes each cell label a function of the SET of
        // rows (GH #6844). Expanding a row later is then a pure cache hit for its lists, so
        // nothing in `expand` can renumber them.
        lists.sort_by(|a, b| serialize::term_cmp(a, b));
        lists.dedup();
        let mut exp = Self {
            heads: FxHashMap::with_capacity_and_hasher(lists.len(), Default::default()),
            chains: Vec::with_capacity(lists.len()),
            cell_count: 0,
            prefix,
            lists_in_triples,
        };
        for t in lists {
            exp.register(t);
        }
        exp
    }

    // Nonempty lists have heads from discovery. The empty list has no cells.
    fn stage<'t>(&'t self, t: &'t Term) -> StagedTerm<'t> {
        match t {
            Term::List(ms) if ms.is_empty() => StagedTerm::Iri(parser::RDF_NIL),
            Term::List(_) => StagedTerm::Other(&self.heads[t]),
            _ => StagedTerm::borrow(t),
        }
    }

    // A parent may sort before its nested lists. Visit members left to
    // right before assigning the parent's contiguous range of cell labels.
    fn register(&mut self, t: &'a Term) {
        match t {
            Term::Triple(tr) => tr.iter().for_each(|m| self.register(m)),
            Term::List(ms) if !ms.is_empty() && !self.heads.contains_key(t) => {
                ms.iter().for_each(|m| self.register(m));
                self.cell_count += ms.len();
                self.chains.push(ms);
                self.heads
                    .insert(t, Term::Blank(self.label(self.cell_count)));
            }
            _ => {}
        }
    }

    fn label(&self, n: usize) -> String {
        format!("{}{}", self.prefix, n)
    }

    /// Emit each chain tail first. The previous cell is the rest of
    /// the current cell unless this is the start of a new chain.
    fn cells(&self) -> impl Iterator<Item = (usize, bool, &Term)> {
        self.chains
            .iter()
            .flat_map(|ms| ms.iter().rev().enumerate())
            .enumerate()
            .map(|(i, (j, member))| (i + 1, j == 0, member))
    }

    /// Only proof keys need the generated triples as N3 terms.
    fn structure(&self) -> impl Iterator<Item = [Term; 3]> + '_ {
        self.cells().flat_map(|(i, start, member)| {
            let node = Term::Blank(self.label(i));
            let tail = if start {
                Term::Iri(parser::RDF_NIL.into())
            } else {
                Term::Blank(self.label(i - 1))
            };
            [
                [
                    node.clone(),
                    Term::Iri(parser::RDF_FIRST.into()),
                    self.expand(member),
                ],
                [node, Term::Iri(parser::RDF_REST.into()), tail],
            ]
        })
    }

    fn intern_rows(
        &self,
        dict: &mut Dict,
        rows: impl ExactSizeIterator<Item = &'a [Term; 3]>,
    ) -> Result<Vec<[Id; 3]>, String> {
        let mut out = Vec::with_capacity(rows.len() + self.cell_count * 2);
        for row in rows {
            out.push(self.intern_row(dict, row)?);
        }
        self.append_structure(dict, &mut out)?;
        Ok(out)
    }

    fn append_structure(&self, dict: &mut Dict, out: &mut Vec<[Id; 3]>) -> Result<(), String> {
        let (mut first, mut rest, mut nil) = (None, None, None);
        let mut tail = 0;
        for (i, start, member) in self.cells() {
            // Preserve dictionary insertion order, including the prefix
            // committed before an unrepresentable member fails.
            let node = dict.intern_blank(&self.label(i));
            let first = *first.get_or_insert_with(|| dict.intern_iri(parser::RDF_FIRST));
            out.push([node, first, self.intern_term(dict, member)?]);
            let rest = *rest.get_or_insert_with(|| dict.intern_iri(parser::RDF_REST));
            if start {
                tail = *nil.get_or_insert_with(|| dict.intern_iri(parser::RDF_NIL));
            }
            out.push([node, rest, tail]);
            tail = node;
        }
        Ok(())
    }

    fn intern_row(&self, dict: &mut Dict, row: &[Term; 3]) -> Result<[Id; 3], String> {
        let mut id = |t| self.intern_term(dict, t);
        Ok([id(&row[0])?, id(&row[1])?, id(&row[2])?])
    }

    fn intern_term(&self, dict: &mut Dict, t: &Term) -> Result<Id, String> {
        match t {
            Term::List(_) | Term::Triple(_) => intern(dict, &self.expand(t)),
            _ => intern(dict, t),
        }
    }

    fn expand(&self, t: &Term) -> Term {
        // A quoted triple can contain lists in any component. Its chains
        // still belong to the outer graph.
        if let Term::Triple(tr) = t {
            return Term::Triple(Box::new(tr.each_ref().map(|m| self.expand(m))));
        }
        match self.stage(t) {
            StagedTerm::Iri(i) => Term::Iri(i.into()),
            StagedTerm::Other(t) => t.clone(),
        }
    }
}

/// Every list value [`ListExpander::register`] must resolve while expanding `t`,
/// appended to `out`: `t` itself when it is a list, plus the lists reachable through list
/// members and triple-term components. Mirrors `expand`'s own recursion exactly — a list
/// inside a quoted `{ … }` FORMULA is not expanded, so it is not collected either.
fn reachable_lists<'a>(t: &'a Term, out: &mut Vec<&'a Term>) {
    match t {
        Term::Triple(tr) => tr.iter().for_each(|m| reachable_lists(m, out)),
        Term::List(ms) => {
            ms.iter().for_each(|m| reachable_lists(m, out));
            out.push(t);
        }
        _ => {}
    }
}

/// A variable substitution — the `name → term` map a premise evaluation or a backward proof
/// carries — with its KEY made cheap to copy.
///
/// It is still one flat [`HashMap`] keyed by the variable's name under SipHash. What changed
/// is that the name is held as an `Rc<str>` instead of a `String`, so copying a substitution
/// copies the table and bumps one reference count per entry where it used to allocate a
/// fresh name string for each. [`BoundTerm`] also shares long text values across copies.
///
/// Copying is what the engine does most. The backward path copies the inherited
/// substitution once per candidate site and once per solution ([`backward_prove`]), the
/// join path once per candidate fact ([`unify`]), and a formula multiset match once per
/// pairing it tries ([`formula_search`]) — while the number of entries a copy carries grows
/// with the DEPTH of the proof, because a backward step's renamed variables
/// ([`rename_vars`]) stay in the substitution its whole subtree inherits. So the copies were
/// quadratic in the proof depth in ALLOCATION COUNT, not merely in bytes: an entry cost two
/// allocations and two frees per copy, one pair for the name and one for the term, and that
/// allocator traffic dominated a recursive backward proof (GH #7080, GH #7095).
/// A stored column keeps the row alive without a separate allocation for the
/// binding. Other short values stay inline.
///
/// **The hashing is unchanged, deliberately.** A key is hashed as the `str` it holds, since
/// `Rc<str>` both [`Hash`](std::hash::Hash)es and [`Borrow`](std::borrow::Borrow)s as its
/// `str`: a lookup computes the same SipHash over the same name bytes, and the table lands
/// every key in the same bucket a `HashMap<String, Term>` would. These names come from
/// untrusted N3 input and SipHash is what stops a crafted document degrading the map, so the
/// hasher is NOT changed — the saving is in what a COPY costs, not in what a lookup costs,
/// and the count of key hashes a workload performs is the same either way.
///
/// **No output depends on iteration order.** Each table is seeded by its own `RandomState`, so
/// its order was never fixed, before or after this representation. Every reader of a whole
/// binding is order-free: [`canonical_new_firings`]'s proof-mode tie-break sorts the encoding
/// it collects, and [`independent_match`] and the depth check (`bounded::generated`) ask a
/// question of every entry.
#[derive(Clone, Default, Debug, PartialEq)]
pub(crate) struct Binding {
    map: HashMap<Rc<str>, BoundTerm>,
    /// Matches whose original statement order cannot be reconstructed by
    /// substitution. A delta seed may visit its atom out of premise order.
    #[cfg(feature = "explain")]
    support: Vec<(usize, Rc<Evidence>)>,
}

impl Binding {
    /// An empty substitution.
    fn new() -> Self {
        Self::default()
    }

    /// How many variables are bound. [`walk_ref`] reads this as its cycle bound, so it
    /// counts entries exactly as the map it replaced did.
    fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is bound.
    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// What `v` is bound to, or `None` — the same term the map it replaced handed back,
    /// found by the same hash of the same name bytes.
    fn get(&self, v: &str) -> Option<&Term> {
        self.map.get(v).map(BoundTerm::term)
    }

    /// Bind `v` to `t`, replacing any binding it had.
    ///
    /// ONE probe of the table, as [`HashMap::insert`] is: a pre-probe to reuse the key of an
    /// already-bound variable was measured and removed, because it hashed the name a second
    /// time on every insert and inserts are overwhelmingly of names not yet bound — it cost
    /// a forward closure more than the key allocation it occasionally saved.
    ///
    /// `v` is taken as anything a key can be made of, so a caller that had to own the name
    /// before it could reach for `&mut self` — [`unify_walked`], whose name is borrowed out
    /// of this very map until the walk's borrow ends — hands over the key it already made
    /// instead of allocating a second one.
    fn insert(&mut self, v: impl Into<Rc<str>>, t: Term) {
        self.map.insert(v.into(), BoundTerm::new(t));
    }

    /// Drop every binding whose variable `keep` rejects.
    fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.map.retain(|k, _| keep(k));
    }

    /// Every binding, as the name and the term, in the table's (unspecified) order.
    fn iter(&self) -> impl Iterator<Item = (&str, &Term)> {
        self.map.iter().map(|(k, v)| (&**k, v.term()))
    }
}

impl bounded::Subst for Binding {
    fn bound(&self, v: &str) -> Option<&Term> {
        self.get(v)
    }
}

/// Which facts a premise evaluation's join atoms may match, and which atom (if any) is
/// already bound into the seed. The atoms KEEP THEIR ORIGINAL premise indices under every
/// mode, because an atom's index is part of the name its backward proofs standardize apart
/// into ([`BwPath`]): re-indexing the remaining atoms would make a derivation's names depend
/// on whether the round was naive or semi-naive, and the same derivation would then derive
/// two different facts in two rounds.
#[derive(Clone, Copy)]
enum JoinMode<'d> {
    /// Naive: every join atom matches all of `facts`.
    All,
    /// Semi-naive: the join atom at premise index `k` matches only this DELTA set (the
    /// newly-derived facts), so the driver, by running once per join-atom index, considers
    /// only bindings that involve ≥1 new fact.
    Delta(&'d DeltaSeeds<'d>, usize),
    /// The rest of a semi-naive round: premise atom `k` is bound into the seed already and
    /// is skipped, every other atom matches all of `facts`.
    Without(usize),
}

/// Only the immutable parts of each atom survive across seeds and rounds.
/// The original atom index stays stable when a delta seed skips an atom.
struct Premise<'a> {
    atoms: &'a [[Term; 3]],
    probes: Vec<AtomProbes>,
    /// For each atom the end of its run of plain joins ([`join_order`]).
    runs: OnceCell<Vec<usize>>,
    /// For a rule with premise universals (GH #6882).
    quantified: Option<Quantified<'a>>,
}

/// What the rows of a premise with universals are checked against after each atom.
struct Quantified<'a> {
    universals: &'a [AtomUniversals],
    /// The prefix of the run's own universals.
    own: &'a str,
    /// What reads each variable, or `None` to keep every variable of a row.
    read: Option<HashMap<String, Readers>>,
}

/// What reads a variable of a premise.
#[derive(Default)]
struct Readers {
    conclusion: bool,
    /// The last two atoms.
    atoms: [Option<usize>; 2],
}

impl<'a> Premise<'a> {
    fn new(atoms: &'a [[Term; 3]]) -> Self {
        Self {
            atoms,
            probes: Vec::new(),
            runs: OnceCell::new(),
            quantified: None,
        }
    }

    /// `read` names the variables that the caller reads from a row, or `None` for all.
    fn of_rule(
        atoms: &'a [[Term; 3]],
        universals: Option<&'a [AtomUniversals]>,
        own: &'a str,
        read: Option<&'a [String]>,
    ) -> Self {
        // A clause that a variable supplies can read any name of the row.
        let named = |atom| is_join_atom(atom) || quantified_implication(atom);
        let quantified = universals.map(|universals| Quantified {
            universals,
            own,
            read: read.filter(|_| atoms.iter().all(named)).map(|conclusion| {
                let mut readers: HashMap<String, Readers> = HashMap::default();
                for (at, atom) in atoms.iter().enumerate() {
                    for v in variables(atom) {
                        let reader = readers.entry(v).or_default();
                        reader.atoms = [Some(at), reader.atoms[0]];
                    }
                }
                for v in conclusion {
                    if let Some(reader) = readers.get_mut(v) {
                        reader.conclusion = true;
                    }
                }
                readers
            }),
        });
        Self {
            quantified,
            ..Self::new(atoms)
        }
    }

    /// Drop the rows that atom `at` does not prove for all values of its universals
    /// ([`independent_match`]), before the next atom multiplies them. Of the others keep only
    /// the variables that the conclusion or an atom not matched yet reads, once each:
    /// the matches of one atom are then not paired with those of another. Matched are the
    /// atoms up to `last` and the atom `seeded`.
    fn prune(
        &self,
        rows: &mut Vec<Binding>,
        at: usize,
        last: Option<usize>,
        seeded: Option<usize>,
    ) {
        let Some(q) = &self.quantified else { return };
        if let Some(atom) = q.universals.iter().find(|u| u.at == at) {
            rows.retain(|b| independent_match(b, atom, q.own));
        }
        let Some(readers) = &q.read else { return };
        let read = |v: &str| {
            readers.get(v).is_some_and(|r| {
                r.conclusion || r.atoms.iter().any(|&atom| atom > last && atom != seeded)
            })
        };
        for b in rows.iter_mut() {
            b.retain(read);
        }
        if rows.len() < 2 {
            return;
        }
        let names: FxHashSet<Rc<str>> = rows.iter().flat_map(|b| b.map.keys().cloned()).collect();
        let mut seen = FxHashSet::default();
        let first: Vec<bool> = rows
            .iter()
            .map(|b| seen.insert(names.iter().map(|v| b.get(v)).collect::<Vec<_>>()))
            .collect();
        let mut first = first.into_iter();
        rows.retain(|_| first.next().unwrap_or(true));
    }
}

#[derive(Default)]
struct AtomProbes {
    constants: [OnceCell<BoundTerm>; 3],
    fixed: [Vec<u64>; 3],
}

/// All variable bindings under which every premise pattern holds (joining against `facts`,
/// evaluating builtins as filters/computations). N3 collections `( … )` in the premise are
/// rule-local list STRUCTURE (rdf:first/rest over fresh bnodes), not data to match — they are
/// extracted up front and consumed by the functional builtins (e.g. `math:sum`).
fn match_premise(
    premise: &mut Premise<'_>,
    facts: &FactIndex,
    join: JoinMode<'_>,
    bw: &BwCtx,
    path: BwPath,
) -> Vec<Binding> {
    match_premise_admitted(
        premise,
        facts,
        &Binding::new(),
        join,
        bw,
        bounded::backward_depth(),
        path,
    )
}

/// Match `premise` starting from an existing partial binding `seed`. Only an inline
/// clause can reuse its plan. A supplied or renamed clause needs fresh probes.
///
/// An evaluation boundary ([`within_depth`]): a `seed` past the term-depth limit is
/// refused, as a cut, before any atom is evaluated under it.
fn match_premise_seeded(
    premise: &[[Term; 3]],
    written: Option<&mut Premise<'_>>,
    facts: &FactIndex,
    seed: &Binding,
    bw: &BwCtx,
    depth: usize,
    path: BwPath,
) -> Vec<Binding> {
    if !seed.is_empty() && !within_depth(seed, bw) {
        return Vec::new();
    }
    let solve = |plan: &mut Premise<'_>| {
        match_premise_admitted(plan, facts, seed, JoinMode::All, bw, depth, path)
    };
    match written {
        Some(plan) => solve(plan),
        None => solve(&mut Premise::new(premise)),
    }
}

/// [`match_premise_seeded`] for a `seed` already within the term-depth limit.
fn match_premise_admitted(
    plan: &mut Premise<'_>,
    facts: &FactIndex,
    seed: &Binding,
    join: JoinMode<'_>,
    bw: &BwCtx,
    depth: usize,
    path: BwPath,
) -> Vec<Binding> {
    let premise = plan.atoms;
    // Semi-naive: seed from the DELTA atom first (delta is small → most selective), then
    // evaluate the rest against the index. Doing the delta atom first makes it prune early
    // instead of letting a non-delta atom do a full predicate-index scan.
    if let JoinMode::Delta(delta, k) = join {
        let mut seeds = Vec::new();
        let keys = atom_keys(&premise[k]);
        let predicate = &premise[k][1];
        // A predicate absent from the whole store cannot justify building
        // the delta index. Check only after the IRI passes the byte limit.
        let allow_index = || {
            bw.work.is_unbounded()
                && (delta.by_predicate.get().is_some() || facts.p.contains_key(predicate))
        };
        if !delta.visit(predicate, allow_index, |fact| {
            if !bw.truncated.tick(1) {
                return false;
            }
            #[cfg(test)]
            tests::DELTA_CANDIDATES.with(|count| count.set(count.get() + 1));
            join_fact(k, &premise[k], &keys, fact, seed, bw, &mut seeds)
        }) {
            return Vec::new();
        }
        plan.prune(&mut seeds, k, None, Some(k));
        if seeds.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        // Each seed extends the admitted `seed` with parts of stored facts only. The whole
        // premise is passed back, with atom `k` SKIPPED rather than removed, so the other
        // atoms keep their original indices ([`JoinMode`]).
        for s in &seeds {
            out.extend(match_premise_admitted(
                plan,
                facts,
                s,
                JoinMode::Without(k),
                bw,
                depth,
                path,
            ));
        }
        return out;
    }
    // A backward proof and a nested closure count what they try: their goals can repeat
    // and need not produce a row. A forward row was charged when it was made.
    let counted = depth < bounded::backward_depth() || bw.work.is_nested();
    // The atom a semi-naive round already bound into the seed, if any ([`JoinMode`]).
    let skip = match join {
        JoinMode::Without(k) => Some(k),
        JoinMode::All | JoinMode::Delta(..) => None,
    };
    let mut bindings: Vec<Binding> = vec![seed.clone()];
    // The atoms before this one are matched.
    let mut matched_to = 0;
    for (ai, pat) in premise.iter().enumerate() {
        if Some(ai) == skip || ai < matched_to {
            continue;
        }
        if !bw.truncated.atom(pat, &bindings, counted) {
            return Vec::new();
        }
        // log:includes / log:notIncludes / log:supports — does the SCOPE
        // include (or entail, for supports) the object formula?
        //   * subject a `{ … }` formula (even `{}` — the EMPTY formula
        //     includes nothing, cwm builtins.n3): SYNTACTIC containment in
        //     that formula. Scope-side quantified terms (`@forAll` variables,
        //     blank existentials) act as OPAQUE CONSTANTS; the PATTERN's
        //     existentials (blanks, `@forSome`) act as wildcards, and its
        //     rule variables bind — exactly cwm's quantifiers_limited matrix.
        //   * log:supports first closes the scope formula under its own
        //     `=>` rules, then checks containment in the closure.
        //   * subject unbound or non-formula: the scope is the current store
        //     (the engine's scoped-negation-as-failure idiom, kept).
        // `log:includes` may BIND free variables of the object pattern (one
        // binding per match, like EYE); `log:notIncludes` holds iff no match.
        if let Some(op) = scope_op(&pat[1]) {
            let in_backward = path.in_backward(bw);
            let mut written = Premise::new(match &pat[2] {
                Term::Formula(t) => t,
                _ => &[],
            });
            let is_not = matches!(op, ScopeOp::NotIncludes);
            let mut next = Vec::new();
            for b in bindings {
                // A pattern reached through a variable was invisible to
                // [`validate_rule_quantifiers`]. Only inline patterns have a
                // statically known binder scope, so keep this runtime check.
                if quantified_arrival(Some(&pat[2]), &pat[2], &b) {
                    bw.nested_error.borrow_mut().get_or_insert_with(|| QUANTIFIED_ANTECEDENT.into());
                    continue;
                }
                // GH #6943 / ANSWER SAFETY: a pattern that ARRIVED through a variable used
                // to be matched AS STORED inside a backward proof, where any variable left
                // in it made `stored_ground_statements` read it as non-ground and fall back
                // to the EMPTY pattern — which makes `log:includes` hold of everything and
                // `log:notIncludes` of nothing, a wrong answer either way. It is now
                // prepared by [`arrived`]: the names the proof minted are resolved, the
                // formula's own free variables are renamed apart, and the result is matched
                // as the pattern the document configured. An unresolved minted name is
                // kept only if its application is on the live path, so a rule-built
                // pattern shares with its rule but a finished producer's names do not.
                //
                // A chain that LANDS on a formula or literal is prepared. Any other arriving value
                // is no pattern at all and keeps the handling it had before, as does the
                // scope (`pat[0]`), which is searched data and is not required to be ground.
                let mut pfx = BwPrefix::EMPTY;
                let local = if in_backward
                    && matches!(walk_ref(&pat[2], &b), Term::Formula(_) | Term::Lit(..))
                {
                    arrived(Some(&pat[2]), &pat[2], &b, pfx.pattern(path.fold), bw, path)
                } else {
                    Arrived::AsWritten
                };
                let Some(scope_term) = scope_subject(&pat[0], &b, &bw.truncated) else {
                    continue;
                };
                // The pattern: the formula written in place, or (GH #6936), with a FORMULA
                // as the scope, the stored formula a variable is DIRECTLY bound to when it
                // holds no variable at any depth ([`stored_ground_statements`]). It is
                // matched as stored, as if written in place: its blank nodes are its own
                // existentials. Its statements are charged to the round's work allowance
                // first. Any other object (a chained, open or non-formula value, or an
                // unbound variable), and every object with the store as the scope, still
                // matches as the empty pattern: the stratification does not read a
                // pattern given through a variable (GH #6943).
                let formula_scope = match scope_term.as_ref() {
                    Term::Formula(_) => true,
                    Term::Lit(v, _, _) => v == "true",
                    _ => false,
                };
                // The prepared pattern is matched whatever the scope is, because the empty
                // pattern it used to fall back to is wrong against a formula scope and
                // against the store alike. Forward evaluation keeps the GH #6936 rule
                // exactly — the stored formula a variable is DIRECTLY bound to, and only
                // when it holds no variable at any depth — which is what
                // `tests/n3_bound_containment.rs` pins.
                let bound = match (&local, &pat[2]) {
                    (Arrived::Local(Term::Formula(ts)), _) => {
                        let mut ground = true;
                        Some((&ts[..], stored_statements(ts, &mut ground)))
                    }
                    (Arrived::Local(_), _) => None,
                    (Arrived::AsWritten, Term::Var(v)) if formula_scope => {
                        b.get(v).and_then(|val| match val {
                            Term::Formula(ts) => {
                                stored_ground_statements(ts).map(|n| (&ts[..], n))
                            }
                            _ => None,
                        })
                    }
                    _ => None,
                };
                let inner: &[[Term; 3]] = match bound {
                    Some((ts, n)) => {
                        // A spent allowance refuses the run (recorded on it): the premise
                        // evaluation stops here, with no binding.
                        if !bw.work.charge(n, &bw.truncated) {
                            next.clear();
                            break;
                        }
                        ts
                    }
                    None => written.atoms,
                };
                let undecided = bw.undecided.get();
                let matches: Vec<Binding> = match scope_term.as_ref() {
                    // log:supports searches the closure in place: no term is built.
                    Term::Formula(ts) if matches!(op, ScopeOp::Supports) => {
                        with_formula_closure(ts, &pat[0], &b, bw, |scope| {
                            formula_containment(scope, inner, &b, bw)
                        })
                    }
                    Term::Formula(ts) => formula_containment(ts, inner, &b, bw),
                    // `{}` parses as the literal true — the EMPTY formula:
                    // it includes nothing (and notIncludes everything).
                    Term::Lit(v, _, _) if v == "true" => formula_containment(NO_STATEMENTS, inner, &b, bw),
                    // The store as the scope: the clause recurses into premise matching,
                    // holding a unit of the run's stack allowance (`_frames`).
                    _ => match bw.settle(bounded::nested_step(&bw.truncated)) {
                        Some(_frames) => match path.child(bw, ai as u64) {
                            Some(at) => match_premise_seeded(
                                inner,
                                bound.is_none().then_some(&mut written),
                                facts,
                                &b,
                                bw,
                                depth,
                                at,
                            ),
                            None => Vec::new(),
                        },
                        None => Vec::new(),
                    },
                };
                // A containment's existential witnesses (`__w.` bindings of the pattern's
                // blank nodes) stay inside it: each test gets fresh ones. So do the
                // `__bp.` bindings of a prepared pattern's renamed-apart variables
                // ([`BOUND_PATTERN_VAR`]) — those names are minted here, for this one match,
                // and nothing outside this atom can mention them.
                let mut matches = matches;
                for nb in &mut matches {
                    // Inner atom indices belong to the containment clause.
                    #[cfg(feature = "explain")]
                    nb.support.truncate(b.support.len());
                    nb.retain(|k| {
                        !k.starts_with(PATTERN_WILDCARD) && !k.starts_with(BOUND_PATTERN_VAR)
                            && (!in_backward || b.get(k).is_some() || !minted_var(k) || live_var(k, bw, path))
                    });
                }
                // One match settles the clause, whatever another row left undecided.
                if !matches.is_empty() {
                    bw.undecided.set(undecided);
                }
                // Every negation passes the gate, whatever it found.
                if is_not {
                    if negation_gate(bw) && matches.is_empty() && !bw.undecided_since(undecided) {
                        next.push(b);
                    }
                } else {
                    // Each match was charged as it was found: by the containment search
                    // over a formula scope, or by the joins of a store-scoped clause.
                    next.extend(matches.into_iter().filter(|nb| within_depth(nb, bw)));
                }
            }
            bindings = next;
            plan.prune(&mut bindings, ai, Some(ai), skip);
            if bindings.is_empty() {
                break;
            }
            continue;
        }
        // log:collectAllIn / log:forAllIn — scoped aggregation and universal
        // quantification (EYE / N3 builtins spec):
        //   * `( ?template { clause } ?list ) log:collectAllIn ?scope` binds
        //     ?list to the ?template instantiations, one per solution of the
        //     clause in the scope (findall — duplicates kept, in match order;
        //     no solutions ⇒ the empty list).
        //   * `( { clause-a } { clause-b } ) log:forAllIn ?scope` holds iff
        //     EVERY solution of clause-a extends to a solution of clause-b
        //     (vacuously true with none); no clause bindings leak out.
        // The scope follows the log:includes convention: a bound `{ … }`
        // formula is matched syntactically; an unbound or non-formula scope
        // (EYE's idiomatic `?SCOPE` / `_:x`) is the CURRENT STORE, where a
        // clause is full premise evaluation (joins, builtins, backward
        // rules). Both operators are NON-MONOTONIC over a store scope — the
        // solution set can grow as the closure grows, their rules re-evaluate
        // every round (`needs_full`), and derived facts are never retracted —
        // so, exactly like scoped negation, they are only sound over
        // predicates fully present before the stratum starts (`run_closure`
        // stratifies a document automatically; [`reason_n3_stratified`] takes
        // explicit strata). A malformed
        // subject (wrong arity, non-formula clause) FAILS the premise for
        // that binding (fail-closed).
        if let Some(op) = collect_op(&pat[1]) {
            let in_backward = path.in_backward(bw);
            // Shallow substitution keeps inline formulae intact. Keep the two
            // clause positions separate, including when one arrives via a variable.
            let mut written = match &pat[0] {
                Term::List(ms) => [ms.first(), ms.get(1)],
                _ => [None; 2],
            }
            .map(|slot| match slot {
                Some(Term::Formula(ts)) => Some(Premise::new(ts)),
                _ => None,
            });
            let mut next = Vec::new();
            for b in bindings {
                // Solutions of a `{ clause }` value under `seed`, against the
                // applied scope (`None` ⇒ the clause is not a formula).
                let mut solve = |clause: &Term, seed: &Binding, ci: u64| -> Option<Vec<Binding>> {
                    // The clause is matched AS IT STANDS, under `seed`. It is never
                    // pre-substituted: splicing a value in would put a stored formula into
                    // an inline clause position, where the matcher reads a formula as a
                    // structural PATTERN rather than as the opaque term `unify_term`
                    // compares by identity — and
                    // `( { :d :has ?f } { :k0 :ok ?f } ) log:forAllIn` would then hold of two
                    // formulas that are not the same formula. A clause that arrived through
                    // a variable was already prepared by [`arrived`] before it got here, and
                    // the `__bp.` names it carries are bound in `seed` like any other.
                    let atoms: &[[Term; 3]] = match clause {
                        Term::Formula(ts) => ts,
                        // `{}` parses as the literal true: no constraint —
                        // exactly one (empty) solution.
                        Term::Lit(v, _, _) if v == "true" => &[],
                        _ => return None,
                    };
                    Some(match bounded::substitute_deep(&pat[2], seed, &bw.truncated)? {
                        Term::Formula(scope) => formula_containment(&scope, atoms, seed, bw),
                        Term::Lit(v, _, _) if v == "true" => {
                            formula_containment(NO_STATEMENTS, atoms, seed, bw)
                        }
                        // The store as the scope: as for the scoped operators above.
                        _ => match bw.settle(bounded::nested_step(&bw.truncated)) {
                            Some(_frames) => {
                                match path.child(bw, ai as u64).and_then(|at| at.child(bw, ci)) {
                                    Some(at) => match_premise_seeded(
                                        atoms,
                                        written[ci as usize].as_mut(),
                                        facts,
                                        seed,
                                        bw,
                                        depth,
                                        at,
                                    ),
                                    None => Vec::new(),
                                }
                            }
                            None => Vec::new(),
                        },
                    })
                };
                let Some(subj) = bounded::substitute(&pat[0], &b, &bw.truncated) else { continue };
                let Term::List(members) = &subj else { continue };
                // A clause reached through a variable (the subject, or a list member) was
                // not visible to [`validate_rule_quantifiers`]; its bound value is checked
                // here and refused the same way, failing the run. A clause written as a
                // formula was checked there: a value bound into it is an ordinary term,
                // matched by identity.
                if aggregation_clauses(op, &subj).iter().enumerate().any(|(i, c)| {
                    let written = aggregation_clauses(op, &pat[0]).get(i);
                    quantified_arrival(written, c, &b)
                }) {
                    bw.nested_error.borrow_mut().get_or_insert_with(|| QUANTIFIED_ANTECEDENT.into());
                    continue;
                }
                // GH #6943 / ANSWER SAFETY: a CLAUSE or TEMPLATE that ARRIVED through a
                // variable — through its own slot, or because the whole subject list did —
                // is prepared by [`arrived`]: the names the proof minted are resolved, the
                // arriving formula's own free variables are renamed apart, and the result is
                // matched as the clause the document configured. Before this change it was
                // matched with those variables still in it, against a proof that had
                // standardized its own atoms apart, so nothing constrained the match:
                // `forAllIn` held VACUOUSLY and fired a rule that must not fire, and
                // `collectAllIn` collected against a constraint that was not there.
                //
                // ONE prefix serves every slot of this atom evaluation, so a name shared
                // between its arriving values stays shared — `( ?template ?clause ?list )`
                // whose template and clause come from one configured list, and
                // `( ?clause-a ?clause-b )` whose two clauses do — exactly as they shared
                // before this change, through the one flat binding domain.
                //
                // The result list of `( template clause list )` is an OUTPUT, not a clause,
                // and the SCOPE (`pat[2]`) is the data the clause is searched against rather
                // than a pattern that has to match; neither is prepared.
                let mut pfx = BwPrefix::EMPTY;
                let subj = if in_backward {
                    let prefix = pfx.pattern(path.fold);
                    let written = match &pat[0] {
                        Term::List(w) => Some(w),
                        _ => None,
                    };
                    Term::List(
                        members
                            .iter()
                            .enumerate()
                            .map(|(i, m)| {
                                // Slots 0 and 1 are the executable ones under both
                                // operators: template and clause, or clause-a and clause-b.
                                if i >= 2 {
                                    return m.clone();
                                }
                                match arrived(
                                    written.and_then(|w| w.get(i)),
                                    m,
                                    &b,
                                    prefix,
                                    bw,
                                    path,
                                ) {
                                    Arrived::AsWritten => m.clone(),
                                    Arrived::Local(t) => t,
                                }
                            })
                            .collect(),
                    )
                } else {
                    subj
                };
                let Term::List(members) = &subj else { continue };
                let undecided = bw.undecided.get();
                match op {
                    CollectOp::CollectAll => {
                        let [template, clause, list_pat] = &members[..] else { continue };
                        let Some(sols) = solve(clause, &b, 1) else { continue };
                        if !negation_gate(bw) || bw.undecided_since(undecided) {
                            continue;
                        }
                        // One copy of the template per solution, sized before it is built.
                        let bytes = sols
                            .iter()
                            .map(|s| bounded::resolved_bytes(template, s, true))
                            .fold(bounded::TERM_NODE_BYTES, usize::saturating_add);
                        if refused_term(&bw.truncated, &bw.truncated, Derived::Collected, bytes, || bytes) {
                            continue;
                        }
                        let Some(items) = sols
                            .iter()
                            .map(|s| bounded::substitute_deep(template, s, &bw.truncated))
                            .collect::<Option<Vec<Term>>>()
                        else {
                            continue;
                        };
                        let collected = Term::List(items);
                        let collected = if in_backward { restore_pattern_names(collected) } else { collected };
                        let mut nb = b.clone();
                        if unify_term(list_pat, &collected, &mut nb, &bw.truncated) && within_depth(&nb, bw) {
                            next.push(nb);
                        }
                    }
                    CollectOp::ForAll => {
                        let [ca, cb] = &members[..] else { continue };
                        let Some(sols_a) = solve(ca, &b, 0) else { continue };
                        let holds = sols_a.iter().all(|s| {
                            let before = bw.undecided.get();
                            let found = matches!(solve(cb, s, 1), Some(ss) if !ss.is_empty());
                            if found {
                                bw.undecided.set(before);
                            }
                            found
                        });
                        if negation_gate(bw) && holds && !bw.undecided_since(undecided) {
                            next.push(b);
                        }
                    }
                }
            }
            bindings = next;
            plan.prune(&mut bindings, ai, Some(ai), skip);
            if bindings.is_empty() {
                break;
            }
            continue;
        }
        if let Some(gen) = list_generator(&pat[1]) {
            // list:member / list:in / list:iterate / list:memberAt — one binding per member.
            let written = match gen {
                ListGen::Member | ListGen::Iterate => Some((&pat[0], Cow::Borrowed(&pat[2]))),
                ListGen::In => Some((&pat[2], Cow::Borrowed(&pat[0]))),
                ListGen::MemberAt => member_at(&pat[0], &pat[2]),
            };
            let mut next = Vec::new();
            for b in &bindings {
                // `?pair list:memberAt ?value`: the pair is a value of the row.
                let bound = match &written {
                    Some(_) => None,
                    None => bounded::substitute(&pat[0], b, &bw.truncated),
                };
                let from_row = bound.as_ref().and_then(|pair| member_at(pair, &pat[2]));
                let Some((list_pos, var_pos)) = written.as_ref().or(from_row.as_ref()) else { continue };
                let Some(head) = bounded::substitute(list_pos, b, &bw.truncated) else { continue };
                // A first-class `( … )` list value, hand-written rdf:first/rest
                // rule structure, or a data list reached through a bound
                // variable (walked from the fact store).
                let members: Option<Cow<'_, [Term]>> = match &head {
                    Term::List(ms) => Some(Cow::Borrowed(&ms[..])),
                    _ => bw.settle(fact_list(&head, facts, &bw.truncated)).map(Cow::Owned),
                };
                if let Some(members) = members {
                    // Only a bound list supplies stable members. An inline list can
                    // contain variables and iterate constructs a new pair per row.
                    let stored = match (list_pos, &head, gen) {
                        (Term::Var(v), Term::List(_), ListGen::Member | ListGen::In) => {
                            b.map.get(v.as_str()).and_then(BoundTerm::shared)
                        }
                        _ => None,
                    };
                    for (ix, m) in members.iter().enumerate() {
                        // The term this binds, sized from the borrowed member first: the
                        // member, or for list:iterate an (index member) pair.
                        let mut bytes = bounded::resolved_bytes(m, b, false);
                        if let ListGen::Iterate | ListGen::MemberAt = gen {
                            let index = Numeral::count(ix).term_bytes();
                            bytes = bytes.saturating_add(bounded::TERM_NODE_BYTES).saturating_add(index);
                        }
                        if refused_term(&bw.truncated, &bw.truncated, Derived::Generated(gen), bytes, || bytes) {
                            continue;
                        }
                        let Some(mv) = bounded::substitute(m, b, &bw.truncated) else { continue };
                        let target = match gen {
                            ListGen::Member | ListGen::In => mv,
                            // (?index ?value) pairs, 0-based (EYE list:iterate).
                            ListGen::Iterate | ListGen::MemberAt => Term::List(vec![
                                Term::Lit(ix.to_string(), parser::XSD_INTEGER.into(), None),
                                mv,
                            ]),
                        };
                        let mut nb = b.clone();
                        let part = stored
                            .filter(|_| m.is_ground())
                            .and_then(|s| s.part(&members, ix));
                        if unify_value(var_pos, &target, &mut nb, &bw.truncated, part)
                            && within_depth(&nb, bw)
                        {
                            if !bw.work.charge(1, &bw.truncated) {
                                return Vec::new();
                            }
                            next.push(nb);
                        }
                    }
                }
            }
            bindings = next;
        } else if let Some(parts) = append_parts(pat) {
            let mut next = Vec::new();
            for b in bindings {
                if parts.iter().any(|part| EqualitySide::read(part, &b).free) {
                    if !split_list(parts, &pat[2], b, facts, bw, &mut next) {
                        return Vec::new();
                    }
                } else if let Some(nb) = bw.settle(eval_functional(Func::Append, &pat[0], &pat[2], facts, bw, b)) {
                    next.push(nb);
                }
            }
            next.retain(|nb| within_depth(nb, bw));
            bindings = next;
        } else if let Some(f) = functional_builtin(&pat[1]) {
            bindings = bindings
                .into_iter()
                .filter_map(|b| bw.settle(eval_functional(f, &pat[0], &pat[2], facts, bw, b)))
                .filter(|nb| within_depth(nb, bw))
                .collect();
        } else if let Some(op) = binder_builtin(&pat[1]) {
            bindings = bindings
                .into_iter()
                .filter_map(|b| bw.settle(eval_binder(op, &pat[0], &pat[2], b, &bw.truncated)))
                .filter(|nb| within_depth(nb, bw))
                .collect();
        } else if let Some(op) = builtin(&pat[1]) {
            bindings.retain_mut(|b| {
                match bw.settle(eval_builtin(op, &pat[0], &pat[2], b, &bw.truncated)) {
                    Verdict::Holds => within_depth(b, bw),
                    Verdict::Fails => false,
                    Verdict::Undecided => {
                        bw.left_undecided();
                        false
                    }
                }
            });
        } else if quantified_implication(pat) {
            bindings = join_implications(ai, pat, &bindings, bw);
        } else {
            // Join atom: selective FactIndex lookup (no full scan) for each current binding,
            // PLUS goal-directed resolution against the backward (`<=`) rules.
            match join_order::rest_of_run(plan, ai, skip, &bindings, facts, bw, counted) {
                Ok(None) => {}
                Ok(Some((rows, end))) => {
                    bindings = rows;
                    if bindings.is_empty() {
                        break;
                    }
                    matched_to = end;
                    continue;
                }
                Err(join_order::Refused) => return Vec::new(),
            }
            let mut next = Vec::new();
            let keys = atom_keys(pat);
            if plan.probes.len() <= ai {
                plan.probes.resize_with(ai + 1, AtomProbes::default);
            }
            let AtomProbes { constants, fixed } = &mut plan.probes[ai];
            for b in &bindings {
                let run = &bw.truncated;
                let operand = |i: usize| BoundTerm::operand(&pat[i], &constants[i], b, run);
                let (Some(s_a), Some(p_a), Some(o_a)) = (operand(0), operand(1), operand(2)) else {
                    continue;
                };
                let p_a = p_a.term();
                // Virtual rdf:first / rdf:rest over a first-class list value —
                // cwm/EYE expose list structure to matching even though the
                // list is a term, not triples (`?L rdf:first ?X` computes).
                if let (Term::List(ms), Term::Iri(pi)) = (s_a.term(), p_a) {
                    if pi == parser::RDF_FIRST || pi == parser::RDF_REST {
                        if !ms.is_empty() {
                            let mut nb = b.clone();
                            let matched = if pi == parser::RDF_FIRST {
                                let part = s_a.shared().and_then(|s| s.part(ms, 0));
                                unify_value(&pat[2], &ms[0], &mut nb, run, part)
                            } else {
                                // The tail is sized before it is built.
                                bounded::list_tail(ms, run)
                                    .is_some_and(|val| unify_term(&pat[2], &val, &mut nb, run))
                            };
                            if matched && within_depth(&nb, bw) {
                                if !bw.work.charge(1, run) {
                                    return Vec::new();
                                }
                                next.push(nb);
                            }
                        }
                        continue; // a list term is never the subject of stored first/rest triples
                    }
                }
                let prepare = |i: usize, key: &BoundTerm| {
                    if let (Term::List(_) | Term::Triple(_), BoundTerm::Shared(v)) = (&pat[i], key)
                    {
                        v.hash.get_or_init(|| {
                            BoundTerm::probe_hash(&pat[i], b, &mut fixed[i], &mut 0)
                        });
                    }
                };
                if !facts.visit_candidates(&s_a, p_a, &o_a, prepare, |fact| {
                    // Trying a fact copies the binding.
                    let units = 1 + b.len() / 4;
                    if !(if counted { run.search(units) } else { run.tick(units) }) {
                        return false;
                    }
                    #[cfg(test)]
                    tests::JOIN_CANDIDATES.with(|count| count.set(count.get() + 1));
                    join_fact(ai, pat, &keys, fact, b, bw, &mut next)
                }) {
                    return Vec::new();
                }
                if !bw.rules.is_empty() {
                    let could_match =
                        bw.rules.iter().flat_map(|r| &r.conclusion).any(
                            |c| !matches!((p_a, &c[1]), (Term::Iri(a), Term::Iri(b)) if a != b),
                        );
                    let step = bounded::backward_step(&bw.truncated, depth, could_match);
                    // `_frames` holds the step's unit of the run's stack allowance.
                    if let Some((d, _frames)) = bw.settle(step) {
                        // Each proof was charged as [`backward_prove`] built it.
                        let Some(at) = path.child(bw, ai as u64) else { return Vec::new() };
                        next.extend(
                            backward_prove(pat, b, facts, bw, d, at)
                                .into_iter()
                                .filter(|nb| within_depth(nb, bw)),
                        );
                    }
                }
            }
            bindings = next;
        }
        plan.prune(&mut bindings, ai, Some(ai), skip);
        if bindings.is_empty() {
            break;
        }
    }
    bindings
}

/// Whether every value `b` binds is within the term-depth limit
/// ([`bounded::generated`]). A binding an atom built past it is dropped, as a cut: the
/// premise atoms that can build a deeper value than they read (builtins, list
/// generators, virtual list access, scoped operators, backward proofs) filter their
/// bindings through here, so every binding a premise carries forward is within it. The
/// containment search of a formula scope ([`containment_search`]) checks each binding it
/// extends here too, before carrying it to its next statement.
///
/// The invariant: nothing past the limit enters an evaluation. Each recursive evaluation
/// boundary checks what it is handed before it evaluates anything, and refuses it as a
/// cut:
/// - premise evaluation from a seed ([`match_premise_seeded`]): the seed, which covers a
///   backward proof step's substitution, a store-scoped clause's binding and a
///   `log:collectAllIn` / `log:forAllIn` clause's binding;
/// - a backward proof step ([`backward_prove`]): its instantiated goal;
/// - a formula-scope search ([`formula_containment`]): its seed and the scope;
/// - a nested closure ([`formula_closure`], `log:supports` / `log:conclusion`): the
///   statements it would admit as facts and rules.
///
/// A top-level run's own input is admitted by raising the limit to it
/// ([`bounded::given_terms`]); parsed text is within the parser's nesting limit.
///
/// Every row that carries a long list or formula shares it. The first check walks it and
/// the others read the result ([`BoundTerm::known_to_fit`]), so binding each member of a
/// list next to the list itself takes time linear in its length.
fn within_depth(b: &Binding, bw: &BwCtx) -> bool {
    let room = bounded::term_room(&bw.truncated);
    let unknown = || b.map.values().filter(|v| !v.known_to_fit(room));
    let fits = bw.settle(bounded::generated(&bw.truncated, unknown().map(BoundTerm::term)));
    if fits {
        unknown().for_each(|v| v.remember_fit(room));
    }
    fits
}

/// Whether a premise reads the fact store outside its join atoms, from each relation's
/// [`StoreRead`] declaration. Such a rule re-evaluates every round: what it reads can be
/// derived (or, for list terms, exist) without appearing in any round's delta.
fn reads_store_outside_joins(premise: &[[Term; 3]]) -> bool {
    premise.iter().any(reads_outside_joins)
}

/// [`reads_store_outside_joins`] for one premise atom.
pub(crate) fn reads_outside_joins(p: &[Term; 3]) -> bool {
    let not_a_list_term = |t: &Term| !matches!(t, Term::List(_));
    match relation(&p[1]).store_read() {
        StoreRead::Nothing | StoreRead::Joins => false,
        StoreRead::ListCells(Operand::Subject) => not_a_list_term(&p[0]),
        StoreRead::ListCells(Operand::Object) => not_a_list_term(&p[2]),
        StoreRead::MemberListCells | StoreRead::Nested | StoreRead::Scoped => true,
        // A constant subject that is not a list term matches stored triples only.
        StoreRead::VirtualList => matches!(&p[0], Term::Var(_) | Term::Blank(_) | Term::List(_)),
    }
}

/// Stable-reorder a premise so each builtin atom comes after the atoms that
/// can produce its input variables. Join atoms are always "ready" and keep
/// their relative order; a builtin whose inputs are not yet available is
/// deferred. If nothing is ready, a `log:equalTo` or a `list:append` runs that can give
/// its variables their values. If there is none (e.g. the unbound-scope negation idiom) the
/// first remaining atom runs, preserving the legacy order.
fn order_premise(premise: &[[Term; 3]]) -> Vec<[Term; 3]> {
    fn term_vars(t: &Term, out: &mut FxHashSet<String>) {
        match t {
            Term::Var(v) => {
                out.insert(v.clone());
            }
            Term::List(ms) => ms.iter().for_each(|m| term_vars(m, out)),
            Term::Formula(ts) => ts
                .iter()
                .for_each(|r| r.iter().for_each(|m| term_vars(m, out))),
            Term::Triple(tr) => tr.iter().for_each(|m| term_vars(m, out)),
            _ => {}
        }
    }
    let vars_of = |t: &Term| {
        let mut s = FxHashSet::default();
        term_vars(t, &mut s);
        s
    };
    let mut remaining: Vec<usize> = (0..premise.len()).collect();
    let mut produced: FxHashSet<String> = FxHashSet::default();
    let mut out: Vec<[Term; 3]> = Vec::new();
    while !remaining.is_empty() {
        let ready = |i: usize| -> bool {
            let pat = &premise[i];
            if is_join_atom(pat) {
                return true;
            }
            let subj_ready = vars_of(&pat[0]).is_subset(&produced);
            let obj_ready = vars_of(&pat[2]).is_subset(&produced);
            if builtin(&pat[1]).is_some() {
                return subj_ready && obj_ready; // comparison: both are inputs
            }
            if let Some(gen) = list_generator(&pat[1]) {
                return match gen {
                    ListGen::Member | ListGen::Iterate => subj_ready,
                    ListGen::In => obj_ready,
                    // The index may be an output.
                    ListGen::MemberAt => match member_at(&pat[0], &pat[2]) {
                        Some((list, _)) => vars_of(list).is_subset(&produced),
                        None => subj_ready,
                    },
                };
            }
            // functional / binder / scope op: bidirectional ops accept either
            // side; the rest need the subject.
            let bidi = matches!(
                functional_builtin(&pat[1]),
                Some(Func::Dtlit | Func::Negation | Func::InSeconds)
            ) || binder_builtin(&pat[1]).is_some();
            if bidi {
                subj_ready || obj_ready
            } else {
                subj_ready
            }
        };
        // What may also bind a variable from its other side, but only once nothing else can:
        // where another atom gives the variable its value, these stay the filters they were.
        let can_bind = |i: usize| -> bool {
            let pat = &premise[i];
            let known = |t: &Term| vars_of(t).is_subset(&produced);
            match relation(&pat[1]) {
                Relation::Builtin(Builtin::LogEq) => known(&pat[0]) || known(&pat[2]),
                Relation::Func(Func::Append) => known(&pat[2]),
                _ => false,
            }
        };
        let pos = remaining.iter().position(|&i| ready(i));
        let pos = pos.or_else(|| remaining.iter().position(|&i| can_bind(i))).unwrap_or(0);
        let i = remaining.remove(pos);
        for t in &premise[i] {
            term_vars(t, &mut produced); // its outputs are now available
        }
        out.push(premise[i].clone());
    }
    out
}

/// Whether a premise pattern is a JOIN atom (matched against stored facts), by its
/// relation's [`StoreRead`] declaration. A virtual relation is a join unless its subject is
/// written as a list term (then it only computes over that term).
pub(crate) fn is_join_atom(pat: &[Term; 3]) -> bool {
    match relation(&pat[1]).store_read() {
        StoreRead::Joins => true,
        StoreRead::VirtualList => !matches!(&pat[0], Term::List(_)),
        StoreRead::Nothing
        | StoreRead::ListCells(_)
        | StoreRead::MemberListCells
        | StoreRead::Nested
        | StoreRead::Scoped => false,
    }
}

/// Goal-directed (`<=`) resolution of one premise atom: for each backward rule whose
/// conclusion unifies with the goal (under the current binding `b`), prove that rule's
/// premise — recursively allowing joins, builtins, and further backward rules — and project
/// each proof back onto the goal's variables. SLD resolution with standardized-apart rule
/// variables and a depth bound (`depth` counts REMAINING backward applications).
fn backward_prove(
    pat: &[Term; 3],
    b: &Binding,
    facts: &FactIndex,
    bw: &BwCtx,
    depth: usize,
    path: BwPath,
) -> Vec<Binding> {
    let run = &bw.truncated;
    // The cheap gate below over every rule.
    if !run.search(1 + bw.rules.len() / bounded::RULE_ATTEMPT) {
        return Vec::new();
    }
    let (Some(g0), Some(g1), Some(g2)) = (
        bounded::substitute(&pat[0], b, run),
        bounded::substitute(&pat[1], b, run),
        bounded::substitute(&pat[2], b, run),
    ) else {
        return Vec::new();
    };
    let goal = [g0, g1, g2];
    // An evaluation boundary ([`within_depth`]): a goal past the term-depth limit is not
    // resolved. Each rule's substitution is checked where its premise is evaluated
    // ([`match_premise_seeded`]).
    if !bw.settle(bounded::generated(&bw.truncated, &goal)) {
        return Vec::new();
    }
    // The GOAL's own fold, one part of the key naming every node of this goal's resolution
    // ([`NodeKey::Site`]). The goal is part of it because two applications proving
    // DIFFERENT goals must take different names — the renamed variables their conclusions
    // leak into two derived facts would otherwise make those facts one fact and an answer
    // would be lost — and because it is what keeps a later round from resolving a leaked
    // variable at the very node that minted it (a goal carrying one is a different goal).
    // It is INTERNED once, on the first site that gets past the cheap gate below, so a goal
    // no rule can conclude costs nothing and a goal many sites are tried against costs one
    // interning, not one per site. Interned, not merely folded: a key is only as exact as
    // its parts, and a bare fold here would let two different goals that fold alike at one
    // parent and site share a key and merge silently.
    let mut goal_id: Option<u64> = None;
    let mut out = Vec::new();
    // The `(rule, conclusion)` SITE index: a position in the document's rule order, counted
    // over every site whether or not the gate below skips it, so a site's index does not
    // depend on the goal ([`BwPath`]).
    let mut site = 0u64;
    for rule in bw.rules {
        for concl in &rule.conclusion {
            let at = site;
            site += 1;
            // Cheap gate: ground predicates must agree before we rename/unify anything.
            if let (Term::Iri(gp), Term::Iri(cp)) = (&goal[1], &concl[1]) {
                if gp != cp {
                    continue;
                }
            }
            if !run.search_with(|| {
                let terms = bounded::term_units(&goal) + bounded::term_units(concl);
                bounded::RULE_ATTEMPT + terms + b.len() / 4
            }) {
                return Vec::new();
            }
            // Standardize apart: the fingerprint naming this proof-tree node's variables
            // ([`BwPath`]). A fold shared with another KEY fails the run. The goal is
            // folded once, on the first site that gets this far, and the site index is the
            // only part that moves from site to site.
            let id = match goal_id {
                Some(id) => id,
                None => {
                    // Built from the goal with its variables resolved to the END of their
                    // chains ([`bounded::walked_atom`]), not from `goal`: `goal` is
                    // substituted one binding deep, while the `unify_walked` below follows
                    // the whole chain, so two goals this resolution tells apart can
                    // substitute alike and one identity over both would merge them.
                    // `walked_atom_cow`: the walked goal is only READ here, to build its
                    // canonical key, so its terms come back borrowed where the walk left
                    // them as it found them instead of copied.
                    let Some(resolved) = bounded::walked_atom_cow(&goal, b, &bw.truncated) else {
                        // The walker refused the goal for its depth or its size, so the
                        // goal has NO identity and no name can be minted for its proof.
                        // The run fails with that reason: an empty proof here reads as
                        // "not provable" and would drop an answer silently
                        // (GH #6844 review round 5). A size refusal already fails the run
                        // with the limit it names; a depth cut is only a cut, so it is
                        // turned into the failure here.
                        if bw.truncated.refusal().is_none() {
                            let why = bw.truncated.get().unwrap_or("the walk was cut short");
                            bw.nested_error.borrow_mut().get_or_insert_with(|| {
                                format!(
                                    "n3: refused a backward proof: {}, so the goal it is \
                                     resolving has no identity to standardize its \
                                     variables apart by (raise ClosureLimits::\
                                     max_term_bytes, or simplify the terms the rules build)",
                                    why
                                )
                            });
                        }
                        return Vec::new();
                    };
                    let Some(id) = bw.intern(serialize::goal_key_of(&resolved)) else {
                        return Vec::new();
                    };
                    *goal_id.insert(id)
                }
            };
            let key = NodeKey::Site { parent: path.fold, goal: id, site: at };
            // Folded ONCE for this site: the collision check below, the renaming prefix and
            // the registration after unification all read this one value, where each used
            // to fold the key again.
            let fold = key.fold();
            // The fold is COMPUTED here and REGISTERED below, once the conclusion has
            // unified. A site whose conclusion does not unify mints no name that survives
            // (`rc` and `subst` are dropped), so registering it would only charge the run's
            // tables for search it rejected — a document with many `<=` sites per predicate
            // reached the allowance that way (GH #6844 review round 4). What CANNOT wait is
            // the collision check: this fold is about to rename the conclusion's variables,
            // and a fold already held by another key — an ancestor's, say — renames them to
            // names the inherited bindings already hold, so unification fails on the capture
            // and `continue` below would leave the collision unseen and the proof lost with
            // no error (GH #6844 review round 5).
            if bw.conflicts(key, fold) {
                return Vec::new();
            }
            let mut pfx = BwPrefix::EMPTY;
            let n = pfx.render(fold);
            let rc = [rename_vars(&concl[0], n), rename_vars(&concl[1], n), rename_vars(&concl[2], n)];
            let mut subst = b.clone();
            if !(unify_walked(&goal[0], &rc[0], &mut subst)
                && unify_walked(&goal[1], &rc[1], &mut subst)
                && unify_walked(&goal[2], &rc[2], &mut subst))
            {
                continue;
            }
            // Registered now: this node's name is about to go into a proof, so a second,
            // different key on this fold must fail the run ([`BwCtx::node`]).
            if bw.node_at(key, fold).is_none() {
                return Vec::new();
            }
            if !run.search_with(|| rule.premise.iter().map(|t| bounded::term_units(t)).sum()) {
                return Vec::new();
            }
            let prem: Vec<[Term; 3]> = rule
                .premise
                .iter()
                .map(|t| [rename_vars(&t[0], n), rename_vars(&t[1], n), rename_vars(&t[2], n)])
                .collect();
            for sol in match_premise_seeded(
                &prem,
                None,
                facts,
                &subst,
                bw,
                depth,
                BwPath::at(fold),
            ) {
                // Project the proof onto the goal's variables (walk chains like
                // outer-var → renamed-var → ground value).
                let mut nb = b.clone();
                let mut ok = true;
                for g in pat {
                    if let Term::Var(_) = g {
                        // Deep-resolve: walk the chain, then substitute inside
                        // any list structure the value carries.
                        // `walk_ref`, not `walk`: `substitute` reads the resolved term and
                        // builds its own, so cloning it first was a deep copy of whatever
                        // the proof bound — a quoted formula, on the path this rule leaks
                        // its renamed variables through.
                        let Some(val) = bounded::substitute(walk_ref(g, &sol), &sol, &bw.truncated)
                        else {
                            ok = false;
                            break;
                        };
                        // A quoted formula is opaque to that substitution, so a variable
                        // the PROOF produced stays inside one — and `sol`, the only thing
                        // that binds it, is dropped at the end of this loop, which left the
                        // value naming a variable nothing will ever bind (GH #6943 case 1:
                        // `{ ?x :pattern ?f } <= { ( { ?x :p :b } ) list:member ?f }`
                        // proved for `:c` returned `{ ?__bw<n>.x :p :b }` where `?__bw<n>.x`
                        // was bound to `:c`). Those variables are instantiated here, while
                        // `sol` still holds them, and ONLY those ([`Produced`]).
                        let val = match Produced::new(&sol, b, pat).resolve(val, &bw.truncated)
                        {
                            Some(v) => v,
                            None => {
                                ok = false;
                                break;
                            }
                        };
                        if (val.is_ground() || matches!(val, Term::Formula(_)))
                            && !unify_term(g, &val, &mut nb, &bw.truncated)
                        {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    // Each proof is a row of the goal's atom, charged before it is kept.
                    if !bw.work.charge(1, &bw.truncated) {
                        return Vec::new();
                    }
                    out.push(nb);
                }
            }
        }
    }
    out
}

/// `t` with every variable renamed into the standardize-apart space named by `prefix` (a
/// [`BwPath::prefix`]), recursing into quoted formulae.
fn rename_vars(t: &Term, prefix: &str) -> Term {
    map_vars(t, &|v| {
        (!unbindable_var(v)).then(|| prefixed_var(prefix, v))
    })
}

/// Concatenate a generated prefix and a variable name without formatting machinery.
#[inline]
fn prefixed_var(prefix: &str, name: &str) -> String {
    let mut renamed = String::with_capacity(prefix.len() + name.len());
    renamed.push_str(prefix);
    renamed.push_str(name);
    renamed
}

/// Copy a term, rewriting only the variable names selected by `rename`.
fn map_vars(t: &Term, rename: &impl Fn(&str) -> Option<String>) -> Term {
    match t {
        Term::Var(v) => rename(v).map(Term::Var).unwrap_or_else(|| t.clone()),
        Term::Formula(ts) => Term::Formula(
            ts.iter().map(|tr| tr.each_ref().map(|m| map_vars(m, rename))).collect(),
        ),
        Term::List(ms) => Term::List(ms.iter().map(|m| map_vars(m, rename)).collect()),
        Term::Triple(tr) => Term::Triple(Box::new(tr.each_ref().map(|m| map_vars(m, rename)))),
        _ => t.clone(),
    }
}

/// Local pattern names must not become part of an aggregation result's term identity.
fn restore_pattern_names(t: Term) -> Term {
    if !mentions_var(&t, &|v| v.starts_with(BOUND_PATTERN_VAR)) {
        return t;
    }
    map_vars(&t, &|v| {
        let mut original = v;
        while let Some((_, rest)) = original
            .strip_prefix(BOUND_PATTERN_VAR)
            .and_then(|name| name.split_once('.'))
        {
            original = rest;
        }
        (original != v).then(|| original.to_string())
    })
}

/// The part of a finished proof's substitution that the PROOF ITSELF produced, as a
/// [`bounded::Subst`] — the view [`backward_prove`]'s projection instantiates a returned
/// quoted formula through.
///
/// A projected value may carry a quoted formula, and a quoted formula is opaque to
/// substitution, so a variable inside one survives the projection. If that variable is one
/// the proof produced (a conclusion variable the application standardized apart, say), the
/// substitution that binds it is dropped the moment the projection ends: the value then
/// names a variable nothing will ever bind, and whatever reads it later — a consumer, a
/// derived fact's term identity, a `why()` string — reads a name instead of the term the
/// proof actually found. Instantiating it here, before `sol` goes away, is what makes a
/// returned formula carry its producer's bindings (GH #6943).
///
/// Two kinds of name are deliberately NOT instantiated, and they are the whole reason this
/// is a view and not simply `sol`:
/// - a name the CALLER already binds (`caller`). That binding is the caller's own and the
///   caller resolves it where it uses the value; substituting it here would bake one
///   caller's value into a term the caller supplied, changing that term's identity.
/// - a name the GOAL itself writes (`goal`, the goal atom as the caller wrote it).
///   Unifying a goal against a conclusion can bind a goal variable to one of the
///   application's, so such a name IS in `sol` even though it is the caller's to resolve.
///
/// What is left is exactly what this proof bound and nobody above it can see. A quoted
/// formula's own binders (a formula-level `@forAll`, [`quoted_universal`]) are never bound
/// in a substitution at all, so they are untouched without a test for them.
struct Produced<'a> {
    sol: &'a Binding,
    caller: &'a Binding,
    goal: &'a [Term; 3],
}

impl<'a> Produced<'a> {
    fn new(sol: &'a Binding, caller: &'a Binding, goal: &'a [Term; 3]) -> Self {
        Produced { sol, caller, goal }
    }

    /// `val` with every variable this view binds instantiated, inside quoted formulae too
    /// ([`bounded::substitute_resolved`], which checks the resolved term's size and depth
    /// before building it). `None`, with a refusal recorded, past the run's term allowance.
    ///
    /// It takes `val` by value and hands it straight back when nothing in it still needs
    /// instantiating, which is every value of an ordinary proof: the walk that decides
    /// ([`Produced::unresolved`]) reads the borrowed term and allocates nothing, so the
    /// projection pays no copy for the case this does not apply to.
    #[inline]
    fn resolve(&self, val: Term, run: &Truncation) -> Option<Term> {
        // Ordinary scalar answers need no projection walk. Compound answers without
        // minted names likewise cannot contain a binding this view may resolve.
        if matches!(val, Term::Iri(_) | Term::Blank(_) | Term::Lit(..))
            || !mentions_var(&val, &engine_var) || !self.unresolved(&val) {
            return Some(val);
        }
        bounded::substitute_resolved(&val, self, self.sol.len() + 1, run)
    }

    /// Does `t` still hold a variable this view binds?
    ///
    /// `val` has already had ONE level of `sol` substituted into it, so a name this view
    /// binds survives that only in two places, and nothing else reaches this walk — which is
    /// what keeps the projection free for an ordinary proof:
    ///
    /// * inside a quoted FORMULA, which that substitution is opaque to;
    /// * at the tail of an ALIAS CHAIN, formula or not: one hop of `?a → ?b → :c` leaves
    ///   `?b`, which `sol` still binds. In a list or a triple term nothing else resolves it,
    ///   and the projection then declines to bind the goal variable at all, so the derived
    ///   fact is dropped (GH #6943: `{ ( ?x ?y ) :cl ( ?x ) } <= { :seed :value ?y }`, asked
    ///   as `( ?t ?t ) :cl ?cl`, derived nothing where `{ :a :q ?x }` in the same position
    ///   derived `{ :a :q :c }`).
    fn unresolved(&self, t: &Term) -> bool {
        match t {
            Term::Var(v) => bounded::Subst::bound(self, v).is_some(),
            Term::Formula(ts) => ts.iter().flatten().any(|m| self.unresolved(m)),
            Term::List(ms) => ms.iter().any(|m| self.unresolved(m)),
            Term::Triple(tr) => tr.iter().any(|m| self.unresolved(m)),
            _ => false,
        }
    }
}

impl Produced<'_> {
    /// Is `v` a name only the CALLER may resolve — one its binding already values, or one
    /// the goal atom itself writes at any depth?
    ///
    /// The goal is read as it stands, rather than its names collected up front: a goal has
    /// three terms and this is asked only of a variable that reached a quoted formula and
    /// is bound by the proof, so collecting them would be a per-goal allocation on the
    /// proof-search path for a question almost no goal asks ([`mentions_var`] descends into
    /// a quoted formula, which is where a caller's own name sits).
    fn callers(&self, v: &str) -> bool {
        self.caller.get(v).is_some()
            || self.goal.iter().any(|t| mentions_var(t, &|n: &str| n == v))
    }
}

impl bounded::Subst for Produced<'_> {
    fn bound(&self, v: &str) -> Option<&Term> {
        // The chain is followed to its end, not read one hop deep. A variable is routinely
        // bound to ANOTHER variable — head unification aliases a goal's name to an
        // application's, and the premise then binds that one to a value — so a one-hop read
        // returns the alias and the answer carries a variable name where the proof found a
        // term (GH #6943: `{ (?x ?y) :cl { :a :q ?x } } <= { :seed :value ?y }` asked as
        // `( ?t ?t ) :cl ?cl` returned the alias instead of the value). Bounded by the
        // binding's own length, so a cycle ends the walk.
        // Only a name the ENGINE minted is resolved ([`engine_var`]). A variable written in
        // DATA, or by a caller, belongs to the formula it is written in: substituting into it
        // from this proof's binding would rewrite a stored term because some rule in the
        // document happened to spell a variable the same way.
        if !engine_var(v) {
            return None;
        }
        let mut name = v;
        for _ in 0..self.sol.len() + 1 {
            // The binding lookup comes FIRST. A name this proof has no value for resolves to
            // nothing whichever test runs first, and [`Produced::callers`] scans the goal
            // atom (descending into quoted formulae) to answer, so asking it about such a
            // name was the walk's whole cost on a value that needed no instantiating.
            let val = self.sol.get(name)?;
            if self.callers(name) {
                return None;
            }
            match val {
                // One more link of the same chain: keep walking, and apply the SAME
                // exclusions to the name it lands on, so a chain that reaches the caller's
                // is still left to the caller.
                Term::Var(next) => name = next,
                landed => return Some(landed),
            }
        }
        None
    }
}

/// Where one node of a backward proof tree sits, as the FINGERPRINT its standardize-apart
/// space is named by ([`rename_vars`]) plus the steps taken since it: [`BwCtx::node`] folds a
/// node's identity to 64 bits and refuses to hand the same fold to two different identities,
/// so a fold names a derivation and nothing else.
///
/// A rule conclusion can bind a goal variable to a quoted formula that still holds a
/// renamed variable. Its escaped spelling reaches a derived fact, where it becomes part
/// of the fact's term identity — its `term_key`, its `why()` string and
/// its `sparq-prov` IRI. So the name has to be a function of the derivation, not of how much
/// proving happened first: a counter bumped once per rule application made every such name
/// depend on the order bindings arrived out of a fact set, and so on insertion history and on
/// the hasher's width (native vs `wasm32`) — GH #6844 item 2.
///
/// A node's identity has three parts, and leaving any one out is a WRONG ANSWER, not a
/// cosmetic defect:
///
/// - **The path**, because applications that coexist must differ. Depth alone does not do it:
///   sibling conjuncts of one premise are evaluated against ONE shared substitution (each
///   atom's bindings seed the next), so a value the first conjunct's proof leaked into it
///   reaches the second's goal, and a sibling standardized apart the same way would unify its
///   own copy of those variables with it. Every descent that can rename pushes a step:
///   resolving premise atom `k` pushes `k` and then the `(rule, conclusion)` SITE index
///   ([`backward_prove`]); a clause inside a scoped operator pushes the enclosing atom's
///   index, and `log:collectAllIn` / `log:forAllIn` also the clause's position in the
///   operator's subject list, so its two clauses (which share a substitution) differ. The
///   steps are counted from the enclosing node's fingerprint ([`BwPath::base`]), which that
///   node's own identity already accounts for, so an identity stays short however deep the
///   proof goes.
/// - **The goal instance**, because applications that prove DIFFERENT goals derive different
///   facts. A quoted formula is opaque to substitution, so a renamed variable survives into
///   the conclusion's value even where the proof bound it; two proofs of `:s0 :has ?f` and
///   `:s1 :has ?f` must therefore not take one name, or their two derived facts merge into
///   one and an answer is LOST. The goal enters the identity as its canonical key
///   ([`serialize::goal_key`]).
/// - **The scope**, so a query's premise evaluation, a top-level closure and a nested
///   `log:conclusion` closure (each of which numbers its rules from zero in its own
///   [`BwCtx`]) cannot collide, together with the SALT that tells two sibling nested
///   closures at one nesting depth apart ([`BwCtx::scope_salt`]): both go into the root
///   identity ([`BwCtx::root_path`]).
///
/// The same goal re-proved at the same node in a later round takes the same name and
/// derives the same fact, so in-run deduplication is stable. Before a result enters the
/// fact store or query output, [`finish_conclusion_names`] moves surviving owned names
/// into the deterministic `__bx<fold>.` namespace. Such a name is an ordinary free variable:
/// [`minted_parts`] and [`live_var`] never recognize it as a live application name, even
/// when a later round proves the same goal at the same node. Nested closures preserve
/// only live names already in their input formula, which an enclosing proof still owns.
///
/// A path is ONE `u64`, not a chain: each step's fingerprint is folded from the step and the
/// fingerprint it is taken from ([`NodeKey::Step`]), and registered like any other, so the
/// whole path above a node is accounted for by one word and nothing is re-encoded as the
/// proof descends.
///
/// The fingerprint renders as one `__bw<n>.` chunk, which [`rename_vars`] prefixes
/// and `serialize::universal_base` reads back. The `.` cannot occur in a source variable
/// name, so application variables have a separate spelling from document variables.
/// A name's length does not grow with proof depth. Two renamed names are equal only if
/// their folds and original variables are equal, and two folds are equal only if the keys
/// behind them are ([`BwCtx::node`] fails the run otherwise).
#[derive(Clone, Copy)]
struct BwPath {
    /// The fingerprint of the proof-tree node this path names.
    fold: u64,
}

/// What a proof-tree node's fingerprint is folded from ([`BwPath`]). Each shape carries the
/// fingerprint of the node it descends from, so a key is fixed-size however deep the proof
/// is, and injectivity over the whole tree follows by induction: a fold names one key, and a
/// key names its parent by that parent's own registered fold.
///
/// It is `Copy` and holds no string, so registering a node costs no allocation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeKey {
    /// The root of rule `rule`'s proof trees in an evaluation of scope `scope` and salt
    /// `salt` ([`BwCtx::root_path`]).
    Root { scope: u64, salt: u64, rule: u64 },
    /// One descent from the node `parent`: a premise atom's index, or a clause's position
    /// inside a scoped operator ([`BwPath::child`]).
    Step { parent: u64, step: u64 },
    /// A rule application: resolving the goal whose key folds to `goal` at the node
    /// `parent`, through the `(rule, conclusion)` pair at index `site` ([`backward_prove`]).
    Site { parent: u64, goal: u64, site: u64 },
}

impl NodeKey {
    /// This key's fold: the fingerprint of the node it names
    /// ([`serialize::fold_key`]). The leading tag separates the three shapes.
    fn fold(&self) -> u64 {
        match *self {
            NodeKey::Root { scope, salt, rule } => serialize::fold_key(1, &[scope, salt, rule]),
            NodeKey::Step { parent, step } => serialize::fold_key(2, &[parent, step]),
            NodeKey::Site { parent, goal, site } => serialize::fold_key(3, &[parent, goal, site]),
        }
    }
}

/// The buffer a node's renaming prefix `__bw<fold>.` is rendered into, on the STACK: the
/// rendering is at most `__bw` plus twenty decimal digits of a `u64` plus `.`, so it has a
/// fixed upper bound and never needed a heap `String` of its own. One per candidate site on
/// the backward path, where `format!` took an allocation and a free each time.
///
/// It renders the same bytes as `format!("__bw{fold}.")`, which `rename_vars` prefixes and
/// `serialize::universal_base` reads back.
struct BwPrefix([u8; 26]);

impl BwPrefix {
    const EMPTY: BwPrefix = BwPrefix([0u8; 26]);

    /// `__bw<fold>.`, borrowed from this buffer.
    fn render(&mut self, fold: u64) -> &str {
        self.rendered(MINTED_VAR, MINTED_VAR_SEPARATOR as u8, fold)
    }

    /// `__bp.<fold>.`, the prefix [`arrived`] renames an arriving formula's own free
    /// variables apart with ([`BOUND_PATTERN_VAR`]).
    fn pattern(&mut self, fold: u64) -> &str {
        self.rendered(BOUND_PATTERN_VAR, b'.', fold)
    }

    /// `<head><fold><tail>`, borrowed from this buffer. The buffer holds the longest
    /// rendering either caller asks for — five bytes of `head`, twenty decimal digits of a
    /// `u64` and one of `tail` — so neither ever needed a heap `String` of its own.
    #[inline]
    fn rendered(&mut self, head: &str, tail: u8, fold: u64) -> &str {
        let h = head.len();
        self.0[..h].copy_from_slice(head.as_bytes());
        let mut at = self.0.len();
        let mut rest = fold;
        loop {
            at -= 1;
            self.0[at] = b'0' + (rest % 10) as u8;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        // The digits were written to the END of the buffer, so shift them up against the
        // head and put the tail after them.
        let digits = self.0.len() - at;
        self.0.copy_within(at.., h);
        self.0[h + digits] = tail;
        // ASCII by construction, so the `from_utf8` cannot fail.
        std::str::from_utf8(&self.0[..h + digits + 1]).unwrap_or_default()
    }
}

/// The common proof path carries only its fingerprint. Backward context is read
/// from the registered ancestry only when a scoped operator needs it.
const _: () = assert!(std::mem::size_of::<BwPath>() == 8);

impl BwPath {
    /// The path that is just the node `fold` names.
    fn at(fold: u64) -> BwPath {
        BwPath { fold }
    }

    /// A scoped operator under any enclosing application needs arriving values prepared.
    /// Forward-only contexts have no registered paths and cannot be inside an application.
    fn in_backward(&self, bw: &BwCtx) -> bool {
        !bw.unnamed() && bw.visited.borrow().live_application(self.fold, None).is_some()
    }

    /// The path one `step` further down, as its own registered node
    /// ([`NodeKey::Step`]). `None` when that registration fails the run, exactly as
    /// [`BwCtx::node`] describes — a step is a node like any other, so a step whose fold
    /// is already another key's is a capture too.
    fn child(&self, bw: &BwCtx, step: u64) -> Option<BwPath> {
        let key = NodeKey::Step { parent: self.fold, step };
        if bw.unnamed() {
            return Some(BwPath::at(key.fold()));
        }
        bw.node(key).map(BwPath::at)
    }
}

/// Resolve `t` through any chain of variable bindings in `s` (bounded against cycles).
///
/// The OWNING form, kept as what this module's tests pin the walk through. No caller in the
/// engine needs it any more: each one only READS the term the walk lands on — to compare it,
/// or to build something else from it — so they all take [`walk_ref`] and none of them copies
/// the resolved term to look at it (GH #7080).
#[cfg(test)]
fn walk(t: &Term, s: &Binding) -> Term {
    walk_ref(t, s).clone()
}

/// [`walk`] without copying anything: the term at the END of `t`'s binding chain in `s`,
/// BORROWED from `t` or from `s`. The same chain, the same cycle bound, the same answer —
/// `walk` is this plus one clone.
///
/// It exists because `walk` cloned at every hop and then again for its result, so a caller
/// that only reads the resolved term (or only needs it to build something else) paid a deep
/// copy of a quoted formula or a list for nothing. That is on the per-goal backward-naming
/// path and on the per-solution projection below (GH #6844 follow-up).
fn walk_ref<'a>(t: &'a Term, s: &'a Binding) -> &'a Term {
    let mut cur = t;
    for _ in 0..s.len() + 1 {
        match cur {
            Term::Var(v) => match s.get(v) {
                Some(next) => cur = next,
                None => break,
            },
            _ => break,
        }
    }
    cur
}

/// Unification where BOTH sides may contain variables (goal ↔ backward-rule conclusion),
/// chain-resolving each side through `s` first. Unbound-vs-unbound binds left → right, so a
/// free goal variable points AT the rule variable and is grounded by the premise proof.
fn unify_walked(a: &Term, c: &Term, s: &mut Binding) -> bool {
    // What the two resolved sides ask for, decided while `s` is only BORROWED. `walk_ref`
    // leaves each side where the walk found it, so the cases that decide the unification on
    // the spot — the two sides already equal, or either one an unbound variable — look at
    // the resolved terms without copying them; only the term that is actually BOUND is
    // copied, as it was before. The compound cases are the exception: the member-wise
    // recursion needs `s` mutable while it reads both sides, so those two own their sides.
    // That is the trade this split exists for — a goal unifying against a rule conclusion is
    // overwhelmingly leaves and variables, and both sides used to be deep-cloned every time
    // (GH #7080).
    enum Next {
        /// The two sides are already equal, or one was bound to the other.
        Done(bool),
        /// Bind this variable to this term.
        Bind(Rc<str>, Term),
        /// Recurse member-wise into these two compounds.
        Deep(Term, Term),
    }
    let next = {
        let aw = walk_ref(a, s);
        let cw = walk_ref(c, s);
        if aw == cw {
            Next::Done(true)
        } else {
            match (aw, cw) {
                (Term::Var(v), _) if !unbindable_var(v) => {
                    if frees_quoted_universal(cw) {
                        Next::Done(false)
                    } else {
                        Next::Bind(Rc::from(v.as_str()), cw.clone())
                    }
                }
                (_, Term::Var(v)) if !unbindable_var(v) => {
                    if frees_quoted_universal(aw) {
                        Next::Done(false)
                    } else {
                        Next::Bind(Rc::from(v.as_str()), aw.clone())
                    }
                }
                // Structural list unification, member by member (either side may hold
                // variables — backward goals over list arguments). Lengths that differ
                // fail here, where the owning form failed on its own `xs.len() == ys.len()`.
                (Term::List(xs), Term::List(ys)) if xs.len() == ys.len() => {
                    Next::Deep(aw.clone(), cw.clone())
                }
                // Structural quoted-triple unification (backward goals over
                // quoted-triple arguments). [FABLE-5]
                (Term::Triple(_), Term::Triple(_)) => Next::Deep(aw.clone(), cw.clone()),
                _ => Next::Done(false),
            }
        }
    };
    match next {
        Next::Done(ok) => ok,
        Next::Bind(v, t) => {
            s.insert(v, t);
            true
        }
        Next::Deep(aw, cw) => match (&aw, &cw) {
            (Term::List(xs), Term::List(ys)) => {
                xs.iter().zip(ys).all(|(x, y)| unify_walked(x, y, s))
            }
            (Term::Triple(xs), Term::Triple(ys)) => {
                xs.iter().zip(ys.iter()).all(|(x, y)| unify_walked(x, y, s))
            }
            // `Next::Deep` is produced by those two arms alone.
            _ => unreachable!("Deep holds two compounds of the same kind"),
        },
    }
}

/// Walk an rdf:first/rest list that lives in the FACT store (a collection
/// asserted in the data, reached through a bound variable) — the complement of
/// [`extract_lists`], which resolves rule-local structure. `rdf:nil` is the
/// empty list.
fn fact_list(head: &Term, facts: &FactIndex, run: &Truncation) -> Bounded<Option<Vec<Term>>> {
    fact_list_refs(head, facts, run).map(|ms| ms.map(|ms| ms.into_iter().cloned().collect()))
}

/// [`fact_list`], borrowing the members from the store (so they can be sized before
/// they are copied). Each cell is counted ([`Truncation::search`]).
fn fact_list_refs<'f>(
    head: &Term,
    facts: &'f FactIndex,
    run: &Truncation,
) -> Bounded<Option<Vec<&'f Term>>> {
    let first = Term::Iri(parser::RDF_FIRST.into());
    let rest = Term::Iri(parser::RDF_REST.into());
    let nil = Term::Iri(parser::RDF_NIL.into());
    let empty = Term::List(Vec::new());
    bounded::walk_list(
        BoundTerm::new(head.clone()),
        |cur| *cur.term() == nil || *cur.term() == empty,
        |cur| {
            if !run.search(1) {
                return None;
            }
            let row = |p: &Term| {
                let pred = facts.p.get(p)?;
                pred.subjects.matching(&pred.rows, cur).next()
            };
            Some((&row(&first)?[2], row(&rest)?.column(2)))
        },
    )
}

/// Rename blank labels per `map` in a conclusion triple (recursing into lists;
/// quoted formulae keep their own existentials as written).
fn rename_blanks(t: &[Term; 3], map: &FxHashMap<String, String>) -> [Term; 3] {
    fn go(t: &Term, map: &FxHashMap<String, String>) -> Term {
        match t {
            Term::Blank(l) => match map.get(l) {
                Some(nl) => Term::Blank(nl.clone()),
                None => t.clone(),
            },
            Term::List(ms) => Term::List(ms.iter().map(|m| go(m, map)).collect()),
            Term::Triple(tr) => {
                Term::Triple(Box::new([go(&tr[0], map), go(&tr[1], map), go(&tr[2], map)]))
            }
            _ => t.clone(),
        }
    }
    [go(&t[0], map), go(&t[1], map), go(&t[2], map)]
}

/// The substitution key for each top-level variable of a premise atom, made at most ONCE
/// per atom however many candidate facts that atom is matched against.
///
/// Binding a variable puts its name in the substitution, and a [`Binding`] holds that name
/// reference-counted. Minting the name per candidate fact allocates and frees it once per
/// bound variable per join row, and that per-row allocation is what a bare forward closure —
/// rules over many facts, no backward rule at all — was paying for the reference-counted key:
/// with the name made once per atom instead, that shape's allocation count, L1 data-read
/// misses and wall clock all fall below what they were before the key was reference-counted.
/// An atom's variable names do not change while its candidates are matched, so each row binds
/// a CLONE of the one key — a reference-count bump, no allocation, and nothing to free while
/// the atom is matched.
///
/// The key is minted on the first row that BINDS its position rather than when the atom is
/// entered: minting all three up front measured as a cost on the recursive backward shape,
/// which enters an atom far more often than the forward shapes do relative to how many rows
/// it binds, and minting lazily per position costs that shape nothing.
///
/// This is only a cache of the name's bytes. A position with no slot — anything that is not a
/// bindable top-level variable, including a variable nested inside a list, a quoted formula
/// or a triple term — is bound from its own name, exactly as it was.
type AtomKeys<'a> = [Option<(&'a str, OnceCell<Rc<str>>)>; 3];

/// [`AtomKeys`] for `pat`: an empty slot for each position holding a bindable top-level
/// variable, which the first row to bind that position fills. Allocates nothing.
fn atom_keys(pat: &[Term; 3]) -> AtomKeys<'_> {
    std::array::from_fn(|i| match &pat[i] {
        Term::Var(v) if !unbindable_var(v) => Some((v.as_str(), OnceCell::new())),
        _ => None,
    })
}

/// Try to unify pattern triple `pat` with ground fact `f`, extending binding `b`. When the
/// unification runs out of steps it fails, and the cut is recorded on `run`.
///
/// `keys` must be [`atom_keys`] of `pat`: a position it has a slot for is a bindable top-level
/// variable, and binds under that slot's shared key instead of a freshly made one. The
/// positions are tried in order and the first failure stops the rest, as matching the three as
/// a whole does.
fn unify(
    pat: &[Term; 3],
    keys: &AtomKeys<'_>,
    f: &SharedFact,
    b: &Binding,
    run: &Truncation,
) -> Option<Binding> {
    let mut nb = b.clone();
    let mut steps = bounded::StepBudget::unification();
    let matched = FormulaMatch::First(&mut steps).atom(pat, keys, f, &mut nb);
    if !run.search(steps.taken()) {
        return None;
    }
    match matched {
        Some(true) => Some(nb),
        Some(false) => None,
        None => {
            bounded::unification_exhausted(run);
            None
        }
    }
}

/// Is `v` a quoted formula's own `@forAll` universal (GH #6754)? Such a variable is bound
/// inside its formula, so matching treats it as a constant (copies of one closed formula
/// carry the same name) and no rule substitution ever reaches it.
pub(crate) fn quoted_universal(v: &str) -> bool {
    v.starts_with(serialize::FORMULA_UNIVERSAL)
}

/// No matcher may bind a quoted universal or an enclosing parameter. A rule premise's own
/// universal (`__up.`) binds like a rule variable while its premise is matched;
/// [`validate_rule_quantifiers`] admits it only where [`premise_universals_matchable`]
/// holds, and a match is kept only if [`independent_match`] accepts its binding.
fn unbindable_var(v: &str) -> bool {
    quoted_universal(v) || v.starts_with(ENCLOSING_UNIVERSAL)
}

/// Would binding a rule variable to `t` take a quoted formula's universal out of the formula
/// that binds it — does `t` mention one whose declaring formula is not inside `t`?
fn frees_quoted_universal(t: &Term) -> bool {
    fn go(t: &Term, depth: usize) -> bool {
        match t {
            Term::Var(v) => serialize::formula_universal(v).is_some_and(|(n, _)| n >= depth),
            Term::Formula(ts) => ts.iter().flatten().any(|m| go(m, depth + 1)),
            Term::List(ms) => ms.iter().any(|m| go(m, depth)),
            Term::Triple(tr) => tr.iter().any(|m| go(m, depth)),
            _ => false,
        }
    }
    go(t, 0)
}

/// The refusal for a rule antecedent no engine can match soundly (GH #6754). A forward
/// rule's own premise universals are supported in the atoms
/// [`premise_universals_matchable`] admits (GH #6882); every other quantified antecedent
/// is refused.
const QUANTIFIED_ANTECEDENT: &str = "N3: universally quantified antecedents are unsupported (@forAll in a rule premise or scoped body pattern)";

/// The prefix a backward application mints its renamed variables with.
const MINTED_VAR: &str = "__bw";
/// The separator cannot occur in a source variable name.
const MINTED_VAR_SEPARATOR: char = '.';

/// The application identity and original name in an exact `__bw<digits>.` prefix.
fn minted_parts(v: &str) -> Option<(&str, &str)> {
    application_parts(v, MINTED_VAR)
}

/// The shared grammar of live and escaped application prefixes.
fn application_parts<'a>(v: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
    let (digits, original) = v.strip_prefix(prefix)?.split_once(MINTED_VAR_SEPARATOR)?;
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())).then_some((digits, original))
}

fn minted_var(v: &str) -> bool {
    minted_parts(v).is_some()
}

/// Escaped application names are ordinary free variables outside their producing proof.
const ESCAPED_VAR: &str = "__bx";

/// Recognize the deterministic escaped spelling for exact output and universal-copy checks.
fn escaped_parts(v: &str) -> Option<(&str, &str)> {
    application_parts(v, ESCAPED_VAR)
}

fn escaped_var(v: &str) -> bool {
    escaped_parts(v).is_some()
}

/// Keep a rule-built variable only while its application is on the live proof path.
fn live_var(v: &str, bw: &BwCtx, path: BwPath) -> bool {
    let Some((digits, original)) = minted_parts(v) else { return false };
    // Require the canonical prefix and an original variable that application renamed.
    if (digits.len() > 1 && digits.starts_with('0')) || quoted_universal(original) {
        return false;
    }
    let Ok(application) = digits.parse::<u64>() else { return false };
    let Some(site) = bw.visited.borrow().live_application(path.fold, Some(application)) else {
        return false;
    };
    let Ok(mut site) = usize::try_from(site) else { return false };
    for rule in bw.rules {
        if site < rule.conclusion.len() {
            return rule.premise.iter().chain(&rule.conclusion).flatten()
                .any(|t| mentions_var(t, &|name| name == original));
        }
        site -= rule.conclusion.len();
    }
    false
}

/// Is `v` a name the ENGINE minted, rather than one a document wrote? Either a backward
/// application's renaming ([`MINTED_VAR`]) or an arriving formula's rename-apart
/// ([`BOUND_PATTERN_VAR`]).
///
/// This is the line the resolution rule for a bound formula is drawn on. A name the engine
/// minted belongs to the proof, which is entitled to substitute what it has bound for it. A
/// name the DOCUMENT wrote belongs to the formula it is written in, and is never looked up:
/// the binding is one flat domain in which a stored formula's own variable and a caller's can
/// be spelled the same, so looking one up would read whichever the document happened to
/// spell, and the answer would turn on a caller's arbitrary choice of name (GH #6943).
fn engine_var(v: &str) -> bool {
    minted_var(v) || v.starts_with(BOUND_PATTERN_VAR)
}

/// The prefix the free variables of an ARRIVING formula are renamed apart with. The `.`
/// cannot occur in a source variable name, exactly as for `serialize::UNIVERSAL_VAR`, so a
/// renamed name collides with nothing the document spells, with no minted name, and with
/// nothing in the data it is matched against.
const BOUND_PATTERN_VAR: &str = "__bp.";

/// Read a binding through names owned by a live backward application, or local pattern
/// names. Resolve each to the end of its chain, leaving a stored formula's free names
/// alone even when the caller binds the same source spelling.
///
/// This is the resolver an arriving formula is instantiated with ([`arrived`]) and the one an
/// aggregation clause is matched through. It drives `bounded::substitute_deep`, so following
/// a chain means following it until it reaches the value and then STOPPING: the value is put
/// in place as the term it is, and nothing is substituted into it.
///
/// Stopping there is what keeps a quoted formula OPAQUE. A stored formula spliced into an
/// inline clause position and then descended into would stop being a term matched by
/// identity and start being a PATTERN of match variables, so
/// `( { :d :has ?f } { :k0 :ok ?f } ) log:forAllIn` would hold of two formulas that are not
/// the same formula. The variables written inside the value belong to it, and [`arrived`]
/// renames them apart ([`rename_free_apart`]) rather than looking them up.
struct Owned<'a, 'r> {
    binding: &'a Binding,
    bw: &'a BwCtx<'r>,
    path: BwPath,
}

impl bounded::Subst for Owned<'_, '_> {
    fn bound(&self, v: &str) -> Option<&Term> {
        if !engine_var(v) {
            return None;
        }
        let mut val = self.binding.get(v)?;
        // A source spelling or completed producer's name must not read a caller's
        // unrelated binding before rename_free_apart has a chance to isolate it.
        if minted_var(v) && !live_var(v, self.bw, self.path) {
            return None;
        }
        // Bound by the binding's own length, so a cycle ends the walk. Once a live
        // variable starts a chain, its aliases may legitimately name caller variables.
        for _ in 0..self.binding.len() + 1 {
            match val {
                Term::Var(next) => val = self.binding.get(next)?,
                landed => return Some(landed),
            }
        }
        None
    }
}

/// A builtin's executable slot — a `log:includes` pattern, an aggregation clause, a
/// `log:collectAllIn` template — prepared for matching inside a backward proof.
enum Arrived {
    /// Left exactly as the document spells it.
    AsWritten,
    /// A value ARRIVED through a variable: the names the surrounding proof owns resolved or
    /// kept, the arriving formula's own free variables renamed apart.
    Local(Term),
}

/// Check an executable value through the same complete chain that arrival follows.
fn quantified_arrival(written: Option<&Term>, slot: &Term, b: &Binding) -> bool {
    !matches!(written, Some(Term::Formula(_) | Term::Lit(..)))
        && quantified_clause(walk_ref(slot, b))
}

/// Prepare an arriving slot: resolve, then rename apart (GH #6943).
///
/// `written` is the slot as the document spells it, `None` when the whole subject list
/// arrived through one variable and `slot` is therefore itself the value that arrived. Three
/// spellings are left [`Arrived::AsWritten`], because nothing arrived through them:
///
/// * a `{ … }` formula (or `{}`) written in place — the rule's own text, renamed with the
///   rest of the rule, so it already shares with the rule correctly;
/// * a variable with no binding entry at all — the ordinary spelling of a `collectAllIn`
///   TEMPLATE (`( ?t { ?t :type :T } ?l )`) and of a clause the rule means its own matching
///   to bind. Renaming it apart would cut it off from the rule that wrote it;
/// * anything that is not a variable — there is no chain to follow.
///
/// Otherwise a value arrived. It is instantiated through [`Owned`], which resolves the names
/// the proof owns and leaves the formula's own, and its remaining free variables are then
/// renamed apart under `prefix` ([`rename_free_apart`]).
///
/// `prefix` is shared by every slot of ONE atom evaluation, so names shared between the
/// arriving values of that atom stay shared — `( ?template ?clause ?list )` whose template
/// and clause both arrive from one configured list, and `( ?clause-a ?clause-b )` whose two
/// clauses come from one list — exactly as they shared before this change, when they shared
/// the one flat binding domain. Containment-local bindings are removed at the atom
/// boundary, so later atoms match afresh even when their prefixes coincide.
fn arrived(
    written: Option<&Term>,
    slot: &Term,
    b: &Binding,
    prefix: &str,
    bw: &BwCtx,
    path: BwPath,
) -> Arrived {
    match written {
        // The rule's own `{ … }` text.
        Some(Term::Formula(_) | Term::Lit(..)) => Arrived::AsWritten,
        // A variable nothing arrived through: the rule's own, for its own matching to bind.
        Some(Term::Var(v)) if b.get(v).is_none() => Arrived::AsWritten,
        // A value arrived through this slot's own variable.
        Some(Term::Var(_)) => prepare(slot, b, prefix, bw, path),
        // Any other spelling: no chain to follow.
        Some(_) => Arrived::AsWritten,
        // The whole subject list arrived through one variable, so `slot` IS the value.
        None => prepare(slot, b, prefix, bw, path),
    }
}

/// The arriving half of [`arrived`]: instantiate, then rename apart.
fn prepare(slot: &Term, b: &Binding, prefix: &str, bw: &BwCtx, path: BwPath) -> Arrived {
    // The instantiation is sized and charged like every other term this module builds. A
    // refused size has already recorded the run's refusal, which fails the run, so the slot
    // is left as it arrived rather than half-prepared.
    match bounded::substitute_deep(slot, &Owned { binding: b, bw, path }, &bw.truncated) {
        None => Arrived::AsWritten,
        Some(inst) => Arrived::Local(rename_free_apart(&inst, prefix, bw, path)),
    }
}

/// Rename an arriving formula's free variables apart. Formula-local binders and
/// variables owned by a current or enclosing application keep sharing with that rule.
/// A name from a completed proof is free here, even if it has the engine's spelling.
fn rename_free_apart(t: &Term, prefix: &str, bw: &BwCtx, path: BwPath) -> Term {
    map_vars(t, &|v| {
        (!unbindable_var(v) && !live_var(v, bw, path)).then(|| prefixed_var(prefix, v))
    })
}

/// The matching clauses of a `log:collectAllIn` / `log:forAllIn` subject list: the
/// clause of `( template clause list )`, both clauses of `( clause-a clause-b )`. The
/// template and the result list are values, not clauses. A subject of another shape
/// yields none (its evaluation fails the premise anyway).
fn aggregation_clauses(op: CollectOp, subject: &Term) -> &[Term] {
    match (op, subject) {
        (CollectOp::CollectAll, Term::List(ms)) if ms.len() == 3 => &ms[1..2],
        (CollectOp::ForAll, Term::List(ms)) if ms.len() == 2 => &ms[..],
        _ => &[],
    }
}

/// Check unsupported quantifiers at every formula depth. A true level rejects
/// universals bound there, even when mentioned in a value several levels below.
/// Quoted values and inline containment patterns keep their own binders rigid.
/// Containment still executes its atoms, so we must check any nested clauses.
struct QuantifierWalk {
    levels: Vec<bool>,
    /// Whether the rule's own premise universals (`__up.`) are matched by the forward
    /// engine (GH #6882): then only the OTHER quantifiers count. The caller has checked
    /// that they sit only where [`premise_universals_matchable`] allows.
    premise_matched: bool,
}

impl QuantifierWalk {
    /// The premise `atoms` of a rule (an executable root; its own universals are the
    /// rule's `__up.` markers, which count unless `premise_matched`).
    fn premise(atoms: &[[Term; 3]], premise_matched: bool) -> bool {
        QuantifierWalk { levels: vec![true], premise_matched }.conjunction(atoms)
    }

    /// A term bound into an executable position at run time: a formula there is a clause.
    fn bound_clause(t: &Term) -> bool {
        QuantifierWalk { levels: Vec::new(), premise_matched: false }.term(t, true)
    }

    /// An executable conjunction at the current level.
    fn conjunction(&mut self, atoms: &[[Term; 3]]) -> bool {
        atoms.iter().any(|[s, p, o]| {
            if scope_op(p).is_some() {
                self.term(s, false)
                    || self.term(p, false)
                    || match o {
                        Term::Formula(pattern) => self.clause(pattern, false),
                        _ => self.term(o, false),
                    }
            } else if let Some(op) = collect_op(p) {
                let subject = match s {
                    Term::List(ms) => {
                        let clauses = aggregation_clauses(op, s);
                        ms.iter().any(|m| self.term(m, clauses.iter().any(|c| std::ptr::eq(c, m))))
                    }
                    other => self.term(other, false),
                };
                subject || self.term(p, false) || self.term(o, false)
            } else {
                [s, p, o].into_iter().any(|t| self.term(t, false))
            }
        })
    }

    fn clause(&mut self, atoms: &[[Term; 3]], reject_own: bool) -> bool {
        self.levels.push(reject_own);
        let found = self.conjunction(atoms);
        self.levels.pop();
        found
    }

    /// `t` at the current level: a formula in an executable position is a clause.
    fn term(&mut self, t: &Term, executable: bool) -> bool {
        match t {
            Term::Var(v) => self.unsupported_binder(v),
            Term::Formula(ts) if executable => self.clause(ts, true),
            Term::Formula(ts) => {
                self.levels.push(false);
                let found = ts.iter().flatten().any(|m| self.term(m, false));
                self.levels.pop();
                found
            }
            Term::List(ms) => ms.iter().any(|m| self.term(m, false)),
            Term::Triple(tr) => tr.iter().any(|m| self.term(m, false)),
            _ => false,
        }
    }

    /// Reject a binder at an unsupported level or outside the walk.
    fn unsupported_binder(&self, v: &str) -> bool {
        if v.starts_with(serialize::PREMISE_UNIVERSAL) {
            // only a rule premise binds one, and it is executable
            return !self.premise_matched;
        }
        if !v.starts_with(serialize::FORMULA_UNIVERSAL) {
            return false;
        }
        let Some((n, _)) = serialize::formula_universal(v) else { return true };
        self.levels.len().checked_sub(n + 1).is_none_or(|binder| self.levels[binder])
    }
}

/// Whether a clause bound at run time (an aggregation clause or a containment pattern
/// reached through a variable) would need quantified matching ([`QuantifierWalk`]).
fn quantified_clause(clause: &Term) -> bool {
    QuantifierWalk::bound_clause(clause)
}

/// Reject antecedent quantifiers that the rule matchers cannot soundly evaluate. This
/// sees the clauses as written, at every nesting depth; a clause reached through a variable
/// is checked again on its bound value when it is evaluated ([`match_premise_seeded`]),
/// by the same walk.
///
/// A FORWARD rule's own premise universals are admitted where
/// [`premise_universals_matchable`] holds and no backward rule of the document can
/// conclude what the premise reads ([`unreachable_by_goals`]). Backward rules' premise
/// universals stay refused.
pub(crate) fn validate_rule_quantifiers(parsed: &parser::Parsed) -> Result<(), String> {
    let matched = |rule: &Rule| {
        !rule.premise.iter().flatten().any(|t| mentions_var(t, &premise_universal))
            || (premise_universals_matchable(&rule.premise)
                && unreachable_by_goals(&rule.premise, &parsed.backward_rules))
    };
    for rule in &parsed.rules {
        if QuantifierWalk::premise(&rule.premise, matched(rule)) {
            return Err(QUANTIFIED_ANTECEDENT.into());
        }
    }
    for rule in &parsed.backward_rules {
        if QuantifierWalk::premise(&rule.premise, false) {
            return Err(QUANTIFIED_ANTECEDENT.into());
        }
    }
    Ok(())
}

/// Does `t` mention a variable `hit` accepts, at any depth (lists, quoted triples,
/// quoted formulae)?
fn mentions_var(t: &Term, hit: &impl Fn(&str) -> bool) -> bool {
    match t {
        Term::Var(v) => hit(v),
        Term::List(ms) => ms.iter().any(|m| mentions_var(m, hit)),
        Term::Triple(tr) => tr.iter().any(|m| mentions_var(m, hit)),
        Term::Formula(ts) => ts.iter().flatten().any(|m| mentions_var(m, hit)),
        _ => false,
    }
}

/// Is `v` a rule premise's own universal (`__up.<iri>`)?
fn premise_universal(v: &str) -> bool {
    v.starts_with(serialize::PREMISE_UNIVERSAL)
}

/// The universals of a rule premise that one of its atoms mentions, and that atom's other
/// variables. Each name is there once, in first-mention order.
#[derive(Debug)]
pub(crate) struct AtomUniversals {
    at: usize,
    names: Vec<String>,
    others: Vec<String>,
}

/// One entry per atom that mentions a universal.
type PremiseUniversals = Box<[AtomUniversals]>;

/// The variables of `atom`, at any depth.
fn variables(atom: &[Term; 3]) -> Vec<String> {
    fn go(t: &Term, out: &mut Vec<String>) {
        match t {
            Term::Var(v) if !out.contains(v) => out.push(v.clone()),
            Term::List(ms) => ms.iter().for_each(|m| go(m, out)),
            Term::Triple(tr) => tr.iter().for_each(|m| go(m, out)),
            Term::Formula(ts) => ts.iter().flatten().for_each(|m| go(m, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    atom.iter().for_each(|t| go(t, &mut out));
    out
}

/// The rule premise's own universals (`__up.<iri>`); `None` when it has none, the common
/// case, which costs a firing nothing (GH #6882).
pub(crate) fn premise_universals(premise: &[[Term; 3]]) -> Option<PremiseUniversals> {
    let quantified = |atom: &[Term; 3]| atom.iter().any(|t| mentions_var(t, &premise_universal));
    let out: PremiseUniversals = premise
        .iter()
        .enumerate()
        .filter(|(_, atom)| quantified(atom))
        .map(|(at, atom)| {
            let (names, others) = variables(atom).into_iter().partition(|v| premise_universal(v));
            AtomUniversals { at, names, others }
        })
        .collect();
    #[cfg(test)]
    tests::COLLECTED_UNIVERSALS
        .set(tests::COLLECTED_UNIVERSALS.get() + out.iter().map(|a| a.names.len()).sum::<usize>());
    (!out.is_empty()).then_some(out)
}

/// Give each atom its own copy of the premise's universals (`__up.<atom>.<iri>`), so that
/// each may be proved by a different stored statement: `∀x. A(x) ∧ B(x)` is `∀x. A(x)` and
/// `∀x. B(x)`, and a statement's universals are bound in that statement alone.
/// [`independent_match`] has the argument for the ordinary variables the atoms share.
/// Returns the renamed groups; a premise with no universal is left alone.
fn split_premise_universals(premise: &mut [[Term; 3]]) -> Option<PremiseUniversals> {
    premise_universals(premise)?;
    for (at, atom) in premise.iter_mut().enumerate() {
        rename_var_prefix(
            std::slice::from_mut(atom),
            serialize::PREMISE_UNIVERSAL,
            &format!("{}{at}.", serialize::PREMISE_UNIVERSAL),
        );
    }
    premise_universals(premise)
}

/// Read a forward rule as the parser does. The empty premise `{}` is
/// represented by true, including when re-quoting an asserted rule.
fn implication_sides([s, p, o]: &[Term; 3]) -> Option<FormulaPair<'_>> {
    let (Term::Iri(i), Term::Formula(right)) = (p, o) else {
        return None;
    };
    if i != parser::LOG_IMPLIES {
        return None;
    }
    let left = match s {
        Term::Formula(rows) => rows.as_slice(),
        Term::Lit(v, _, _) if v == "true" => NO_STATEMENTS,
        _ => return None,
    };
    Some((left, right))
}

/// A nested rule whose two sides are in the scope of a premise binder.
/// Its variables must match across the whole implication in one substitution.
fn quantified_implication(atom: &[Term; 3]) -> bool {
    implication_sides(atom).is_some()
        && (mentions_var(&atom[0], &premise_universal)
            || mentions_var(&atom[2], &premise_universal))
}

/// Recover the asserted implications only for runs that ask for them. Undo
/// rule-side scoping so a candidate's own premise and conclusion binders
/// remain rigid inside their respective formulas.
fn implication_evidence(rules: &[Rule], consumers: &[Rule]) -> Vec<[Term; 3]> {
    if !consumers
        .iter()
        .any(|r| r.premise.iter().any(quantified_implication))
    {
        return Vec::new();
    }
    rules.iter().map(implication_statement).collect()
}

/// Whether every mention of the premise's own universals (GH #6882) is one the forward
/// matcher can prove. A [`quantified_implication`] searches only the asserted rules.
/// Any other atom must be matched against stored statements, with its universals outside
/// quoted formulas; [`independent_match`] checks the resulting binding. Refused:
///
/// * an operand of a builtin or a scoped or aggregated clause, which would be evaluated
///   as one opaque term: `:x log:notEqualTo :c` holds of the name and not of every value;
/// * a mention inside a quoted formula. A derived fact can hold a store universal there
///   (at the triple level it cannot, see [`ground_triple`]), after a builtin accepted it
///   as one opaque term, so such a fact need not hold for every value;
/// * a list term written as the subject of `rdf:first`, `rdf:rest` or a variable
///   predicate, which is computed over and not matched.
///
/// Vacuously true for a premise with none.
fn premise_universals_matchable(premise: &[[Term; 3]]) -> bool {
    fn outside_formulae(t: &Term) -> bool {
        match t {
            Term::Formula(ts) => !ts.iter().flatten().any(|m| mentions_var(m, &premise_universal)),
            Term::List(ms) => ms.iter().all(outside_formulae),
            Term::Triple(tr) => tr.iter().all(outside_formulae),
            _ => true,
        }
    }
    fn has_blank(t: &Term) -> bool {
        match t {
            Term::Blank(_) => true,
            Term::List(ms) => ms.iter().any(has_blank),
            Term::Triple(tr) => tr.iter().any(has_blank),
            Term::Formula(ts) => ts.iter().flatten().any(has_blank),
            _ => false,
        }
    }
    // A premise blank is a constant only in a rule taken from a formula a closure run
    // closes (a document's premise blanks are variables). It would match that formula's
    // own blank, an existential whose witness may depend on the store universal, without
    // reaching the binding [`independent_match`] checks: refused.
    let quantified = premise.iter().flatten().any(|t| mentions_var(t, &premise_universal));
    if quantified && premise.iter().flatten().any(has_blank) {
        return false;
    }
    premise.iter().all(|atom| {
        if quantified_implication(atom) || !atom.iter().any(|t| mentions_var(t, &premise_universal))
        {
            return true;
        }
        is_join_atom(atom) && atom.iter().all(outside_formulae)
    })
}

/// Whether no atom of a quantified `premise` can be resolved against the `backward` rules.
/// A goal's resolution reads a store universal as a variable and may give it a value, so
/// neither the atoms with the universals nor those binding the other variables may be
/// goals: every predicate is an IRI no backward rule concludes, and no clause is evaluated
/// over the store. Vacuously true without backward rules.
fn unreachable_by_goals(premise: &[[Term; 3]], backward: &[Rule]) -> bool {
    backward.is_empty()
        || premise.iter().all(|atom| {
            quantified_implication(atom)
                || (matches!(&atom[1], Term::Iri(_))
                    && relation(&atom[1]).store_read() != StoreRead::Scoped
                    && !backward.iter().flat_map(|r| &r.conclusion).any(|c| {
                        c[1] == atom[1] || !matches!(&c[1], Term::Iri(_))
                    }))
        })
}

/// The name of the universal of this run's store that `t` is, if it is one. Those are the
/// document's `@forAll` and implicit quickvars at top level, and only the lifted formula's
/// own universals (named with the prefix `own`) inside a closure, where an enclosing
/// formula's universal is a free parameter and not a universal of the statements.
fn store_universal<'t>(t: &'t Term, own: &str) -> Option<&'t str> {
    match t {
        // Quickvars quantify the outermost document.
        Term::Var(v)
            if v.starts_with(own) || (own == serialize::UNIVERSAL_VAR && quickvar(v)) =>
        {
            Some(v)
        }
        _ => None,
    }
}

/// Whether a row proves the premise atom `atom` for all values of its universals, once
/// that atom is matched (GH #6882). The binding must send:
///
/// * each universal of the atom to a [`store_universal`]: a ground term proves one
///   instance;
/// * those universals to different store universals: `∀z. z :p z` does not prove
///   `∀x ∀y. x :p y`;
/// * the atom's other variables to values that mention none of those store universals, at
///   any depth: `∀z. z :p z` does not prove `∃y ∀x. x :p y`;
/// * those other variables to values with no blank node in them. A blank is an
///   existential, which N3 scopes inside the universals of its formula (`∀z ∃b`), so its
///   witness may depend on the store universal.
///
/// **Why that is sound.** Let the premise be `∀x̄. A₁ ∧ … ∧ Aₙ`, and let atom `Aᵢ` match the
/// stored statement `Fᵢ` under the binding, with `x̄` sent to the distinct universals `z̄ᵢ`
/// of `Fᵢ`. `Fᵢ` holds for every value of `z̄ᵢ`. The values of the other variables in `Aᵢ`,
/// and the text of `Aᵢ`, do not mention `z̄ᵢ`, so `Fᵢ` with any `c̄` for `z̄ᵢ` is `Aᵢ` with
/// `c̄` for `x̄` and those same values. That holds for each `i` with one common `c̄`, so one
/// choice of the other variables proves the conjunction for every `c̄`. The names `z̄ᵢ` need
/// not agree between atoms ([`split_premise_universals`]). Another atom's variable may be
/// sent to one of `z̄ᵢ`: the binder of `Fᵢ` can be renamed, and that value stays an
/// arbitrary one.
///
/// Each atom is checked by itself, so the order the atoms are matched in does not matter.
fn independent_match(b: &Binding, atom: &AtomUniversals, own: &str) -> bool {
    let mut targets: Vec<&str> = Vec::new();
    for u in &atom.names {
        match b.get(u).and_then(|t| store_universal(t, own)) {
            Some(z) if !targets.contains(&z) => targets.push(z),
            _ => return false,
        }
    }
    fn mentions(t: &Term, targets: &[&str]) -> bool {
        match t {
            // A parsed rule can encode a shared existential as a premise blank.
            Term::Var(v) => {
                v.starts_with(serialize::PREMISE_BLANK_VAR) || targets.contains(&v.as_str())
            }
            Term::Blank(_) => true,
            Term::List(ms) => ms.iter().any(|m| mentions(m, targets)),
            Term::Triple(tr) => tr.iter().any(|m| mentions(m, targets)),
            Term::Formula(ts) => ts.iter().flatten().any(|m| mentions(m, targets)),
            _ => false,
        }
    }
    !atom.others.iter().filter_map(|v| b.get(v)).any(|v| mentions(v, &targets))
}

/// [`FormulaMatch::term`] under a fresh [`bounded::StepBudget::unification`]. When the budget
/// runs out the terms do not unify, and the cut is recorded on `run`.
fn unify_term(pat: &Term, val: &Term, b: &mut Binding, run: &Truncation) -> bool {
    unify_value(pat, val, b, run, None)
}

fn unify_value(
    pat: &Term,
    val: &Term,
    b: &mut Binding,
    run: &Truncation,
    stored: Option<&Rc<SharedTerm>>,
) -> bool {
    let mut steps = bounded::StepBudget::unification();
    let matched = FormulaMatch::First(&mut steps).term(pat, val, b, stored);
    run.search(steps.taken())
        && matched.unwrap_or_else(|| {
            bounded::unification_exhausted(run);
            false
        })
}

/// Unify the BINDABLE variable `v` with `val`, extending `b`: the one place a match binds a
/// variable. `entry` makes the substitution entry, and is called only when the variable is not
/// bound already and the binding is admitted — so a caller holding a ready key spends
/// nothing on the names it does not bind.
fn unify_var_in(
    v: &str,
    val: &Term,
    b: &mut Binding,
    entry: impl FnOnce() -> (Rc<str>, BoundTerm),
) -> bool {
    match b.get(v) {
        Some(existing) => existing == val,
        None => {
            if !v.starts_with(PATTERN_WILDCARD) && frees_quoted_universal(val) {
                return false;
            }
            let (key, value) = entry();
            b.map.insert(key, value);
            true
        }
    }
}

/// Single-result operations take the first matching substitution. Joins
/// queue formulas on one search to revisit choices at any depth.
enum FormulaMatch<'a, 's> {
    First(&'s mut bounded::StepBudget),
    Defer(&'s mut Vec<FormulaPair<'a>>),
}

impl<'a> FormulaMatch<'a, '_> {
    /// Both matching modes retain the stored term and its lazy posting hash
    /// when binding a variable directly or inside a list or triple term.
    fn atom(
        &mut self,
        pat: &'a [Term; 3],
        keys: &AtomKeys<'_>,
        fact: &'a SharedFact,
        b: &mut Binding,
    ) -> Option<bool> {
        for i in 0..3 {
            let value = &fact[i];
            let matched = match (&pat[i], &keys[i]) {
                (Term::Var(v), Some((name, cell))) => unify_var_in(v, value, b, || {
                    (
                        Rc::clone(cell.get_or_init(|| Rc::from(*name))),
                        fact.column(i),
                    )
                }),
                _ => self.term(&pat[i], value, b, fact.shared(i))?,
            };
            if !matched {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Unify ordered structure directly, sharing the formula search policy.
    fn term(
        &mut self,
        pat: &'a Term,
        val: &'a Term,
        b: &mut Binding,
        stored: Option<&Rc<SharedTerm>>,
    ) -> Option<bool> {
        match (pat, val) {
            (Term::Var(v), _) if unbindable_var(v) => Some(pat == val),
            (Term::Var(v), _) => Some(unify_var_in(v, val, b, || {
                let value = if let Some(slot) = stored {
                    slot.value.get_or_init(|| val.clone());
                    BoundTerm::Shared(Rc::clone(slot))
                } else {
                    BoundTerm::new(val.clone())
                };
                (Rc::from(v.as_str()), value)
            })),
            (Term::List(ps), Term::List(vs)) => self.all(ps, vs, b, stored),
            (Term::Triple(ps), Term::Triple(vs)) => self.all(&ps[..], &vs[..], b, stored),
            (Term::Formula(ps), Term::Formula(vs)) => match self {
                Self::First(steps) => {
                    let mut result = None;
                    let found = formula_unify(&[(ps, vs)], b, steps, |nb| {
                        result = Some(nb);
                        true
                    })?;
                    if let Some(nb) = result {
                        *b = nb;
                    }
                    Some(found)
                }
                Self::Defer(pairs) => {
                    pairs.push((ps, vs));
                    Some(ps.len() == vs.len())
                }
            },
            _ => Some(pat == val),
        }
    }

    fn all(
        &mut self,
        ps: &'a [Term],
        vs: &'a [Term],
        b: &mut Binding,
        stored: Option<&Rc<SharedTerm>>,
    ) -> Option<bool> {
        if ps.len() != vs.len() {
            return Some(false);
        }
        for (i, (p, v)) in ps.iter().zip(vs).enumerate() {
            let part = match p {
                Term::Var(_) | Term::List(_) | Term::Triple(_) => {
                    stored.and_then(|s| s.part(vs, i))
                }
                _ => None,
            };
            if !self.term(p, v, b, part)? {
                return Some(false);
            }
        }
        Some(true)
    }
}

/// Extend a fact join (including a delta seed), charging each row before
/// keeping it. A formula can supply several bindings to subsequent atoms.
fn join_fact(
    at: usize,
    pat: &[Term; 3],
    keys: &AtomKeys<'_>,
    fact: &SharedFact,
    seed: &Binding,
    bw: &BwCtx,
    rows: &mut Vec<Binding>,
) -> bool {
    fn has_formula(t: &Term) -> bool {
        match t {
            Term::Formula(_) => true,
            Term::List(ms) => ms.iter().any(has_formula),
            Term::Triple(tr) => tr.iter().any(has_formula),
            _ => false,
        }
    }
    if !pat.iter().any(has_formula) {
        if let Some(b) = unify(pat, keys, fact, seed, &bw.truncated) {
            if !bw.work.charge(1, &bw.truncated) {
                return false;
            }
            rows.push(b);
        }
        return true;
    }
    let mut pairs = Vec::new();
    let mut b = seed.clone();
    if FormulaMatch::Defer(&mut pairs).atom(pat, keys, fact, &mut b) != Some(true) {
        return true;
    }
    join_formulas(&pairs, &b, bw, rows, at, || {
        Evidence::Fact((**fact).clone())
    })
}

/// Only asserted rules are evidence here, even when the store contains a
/// derived log:implies fact with exactly this shape.
fn join_implications(at: usize, pat: &[Term; 3], seeds: &[Binding], bw: &BwCtx) -> Vec<Binding> {
    let mut rows = Vec::new();
    for seed in seeds {
        for rule in &bw.implications {
            let Some(pairs) = implication_pairs(pat, rule) else {
                continue;
            };
            if !join_formulas(&pairs, seed, bw, &mut rows, at, || {
                Evidence::Rule(rule.clone())
            }) {
                return Vec::new();
            }
        }
    }
    rows
}

/// Both sides of the implication must share one substitution and step budget.
fn implication_pairs<'a>(pat: &'a [Term; 3], fact: &'a [Term; 3]) -> Option<[FormulaPair<'a>; 2]> {
    let (pl, pr) = implication_sides(pat)?;
    let (vl, vr) = implication_sides(fact)?;
    Some([(pl, vl), (pr, vr)])
}

/// Keep each match for later joins. Term proofs share the original
/// statement across pairings so its key retains the stored row order.
fn join_formulas(
    pairs: &[FormulaPair<'_>],
    seed: &Binding,
    bw: &BwCtx,
    rows: &mut Vec<Binding>,
    _at: usize,
    _evidence: impl Fn() -> Evidence,
) -> bool {
    #[cfg(feature = "explain")]
    let support = OnceCell::new();
    let mut admitted = true;
    visit_formula_matches(pairs, seed, &bw.truncated, |b| {
        if !bw.work.charge(1, &bw.truncated) {
            admitted = false;
            return true;
        }
        #[cfg(feature = "explain")]
        let mut b = b;
        #[cfg(feature = "explain")]
        if bw.record_evidence {
            let edge = support.get_or_init(|| Rc::new(_evidence()));
            b.support.push((_at, Rc::clone(edge)));
        }
        rows.push(b);
        false
    });
    admitted
}

/// One step allowance covers the whole atom and all nested pairings.
fn visit_formula_matches(
    pairs: &[FormulaPair<'_>],
    seed: &Binding,
    run: &Truncation,
    visit: impl FnMut(Binding) -> bool,
) -> bool {
    let mut steps = bounded::StepBudget::unification();
    let ended = formula_unify(pairs, seed, &mut steps, visit);
    run.search(steps.taken())
        && ended.unwrap_or_else(|| {
            bounded::unification_exhausted(run);
            false
        })
}

type FormulaPair<'a> = (&'a [[Term; 3]], &'a [[Term; 3]]);

fn formula_unify(
    pairs: &[FormulaPair<'_>],
    seed: &Binding,
    steps: &mut bounded::StepBudget,
    mut visit: impl FnMut(Binding) -> bool,
) -> Option<bool> {
    if pairs.iter().any(|(ps, vs)| ps.len() != vs.len()) {
        return Some(false);
    }
    let mut search = FormulaSearch::new(pairs.to_vec(), seed.clone());
    while let Some(b) = search.next(steps).ok()? {
        if visit(b) {
            return Some(true);
        }
    }
    Some(false)
}

/// The statements of `ts` and of every formula nested in them.
fn formula_statements(ts: &[[Term; 3]]) -> usize {
    let mut n = ts.len();
    let mut stack: Vec<&Term> = ts.iter().flatten().collect();
    while let Some(t) = stack.pop() {
        match t {
            Term::Formula(rs) => {
                n = n.saturating_add(rs.len());
                stack.extend(rs.iter().flatten());
            }
            Term::List(ms) => stack.extend(ms),
            Term::Triple(tr) => stack.extend(tr.iter()),
            _ => {}
        }
    }
    n
}

/// The statements of the stored formula `ts` and of every formula nested in it, when it
/// holds no variable at any depth (GH #6936); `None` when it holds one. The walk keeps one
/// iterator frame per open container, so its scratch grows with the term's depth (already
/// within the run's term-depth allowance), not with its size, and it takes no call stack
/// per level.
fn stored_ground_statements(ts: &[[Term; 3]]) -> Option<usize> {
    let mut ground = true;
    let n = stored_statements(ts, &mut ground);
    ground.then_some(n)
}

/// The statements a formula charges to the round's work allowance, counted the way
/// [`stored_ground_statements`] counts them, with `ground` cleared if a variable is reached
/// at any depth. A pattern prepared by [`arrived`] is charged through this: it is matched
/// with its own variables renamed apart, so it does not have to be ground (GH #6943).
fn stored_statements(ts: &[[Term; 3]], ground: &mut bool) -> usize {
    enum Frame<'a> {
        Statements(std::slice::Iter<'a, [Term; 3]>),
        Terms(std::slice::Iter<'a, Term>),
    }
    let mut n = ts.len();
    let mut stack = vec![Frame::Statements(ts.iter())];
    while let Some(top) = stack.last_mut() {
        let t = match top {
            Frame::Statements(it) => match it.next() {
                Some(st) => {
                    stack.push(Frame::Terms(st.iter()));
                    continue;
                }
                None => {
                    stack.pop();
                    continue;
                }
            },
            Frame::Terms(it) => match it.next() {
                Some(t) => t,
                None => {
                    stack.pop();
                    continue;
                }
            },
        };
        match t {
            Term::Var(_) => *ground = false,
            Term::Formula(rs) => {
                n = n.saturating_add(rs.len());
                stack.push(Frame::Statements(rs.iter()));
            }
            Term::List(ms) => stack.push(Frame::Terms(ms.iter())),
            Term::Triple(tr) => stack.push(Frame::Terms(tr.iter())),
            _ => {}
        }
    }
    n
}

/// Group equal statements in first-occurrence order. They must be consumed
/// with their full multiplicity, but permuting identical copies can never
/// produce a different binding.
fn statement_counts(rows: &[[Term; 3]]) -> Vec<(&[Term; 3], usize)> {
    let mut slots = HashMap::new();
    let mut counts = Vec::new();
    for row in rows {
        let i = *slots.entry(row).or_insert_with(|| {
            counts.push((row, 0));
            counts.len() - 1
        });
        counts[i].1 += 1;
    }
    counts
}

/// The unused statements of one formula and where to resume (pair, row)
/// when all of its pattern rows match.
struct FormulaChoices<'a> {
    values: Vec<(&'a [Term; 3], usize)>,
    resume: Option<(usize, usize)>,
}

/// A successful pairing. Undoing it drops exactly the nested formulas it
/// introduced and restores the substitution from before the pairing.
struct Pairing {
    pair: usize,
    row: usize,
    value: usize,
    count: usize,
    before: Binding,
}

/// Depth-first multiset matching. The explicit stack lets both ordinary
/// joins and containment resume at the last choice without recursion.
struct FormulaSearch<'a> {
    pairs: Vec<FormulaPair<'a>>,
    choices: Vec<FormulaChoices<'a>>,
    stack: Vec<Pairing>,
    seed: Option<Binding>,
    free: usize,
}

impl<'a> FormulaSearch<'a> {
    fn new(pairs: Vec<FormulaPair<'a>>, seed: Binding) -> Self {
        // Allow a non-backtracking scan of each outer pair (including its
        // nested formulas) once, never per retry.
        let free = pairs.iter().fold(0usize, |n, (ps, vs)| {
            n.saturating_add(formula_statements(ps).saturating_mul(formula_statements(vs)))
        });
        let mut search = Self {
            pairs,
            choices: Vec::new(),
            stack: Vec::new(),
            seed: Some(seed),
            free,
        };
        search.schedule(None);
        search
    }

    /// Search each newly discovered pair before the next sibling statement.
    /// Indices stay stable while a choice point is live.
    fn schedule(&mut self, resume: Option<(usize, usize)>) {
        for i in self.choices.len()..self.pairs.len() {
            self.choices.push(FormulaChoices {
                values: statement_counts(self.pairs[i].1),
                resume: if i + 1 < self.pairs.len() {
                    Some((i + 1, 0))
                } else {
                    resume
                },
            });
        }
    }

    fn backtrack(&mut self) -> Option<(usize, usize, usize, Binding)> {
        let Pairing {
            pair,
            row,
            value,
            count,
            before,
        } = self.stack.pop()?;
        self.pairs.truncate(count);
        self.choices.truncate(count);
        self.choices[pair].values[value].1 += 1;
        Some((pair, row, value + 1, before))
    }

    /// One substitution, exhaustion, or a cut under the shared step budget.
    fn next(&mut self, steps: &mut bounded::StepBudget) -> Result<Option<Binding>, ()> {
        steps.enter_formula(self.free);
        let result = self.advance(steps);
        self.free = steps.exit_formula();
        result
    }

    fn advance(&mut self, steps: &mut bounded::StepBudget) -> Result<Option<Binding>, ()> {
        if self.pairs.is_empty() {
            return Ok(self.seed.take());
        }
        let mut cursor = self
            .seed
            .take()
            .map(|b| (0, 0, 0, b))
            .or_else(|| self.backtrack());
        'search: while let Some((pair, row, start, b)) = cursor {
            let (ps, _) = self.pairs[pair];
            if row == ps.len() {
                let Some((next, i)) = self.choices[pair].resume else {
                    // A complete match visits every pattern variable. If
                    // none was new, all pairings give the same substitution.
                    if self
                        .stack
                        .first()
                        .is_some_and(|first| first.before.len() == b.len())
                    {
                        self.stack.clear();
                    }
                    return Ok(Some(b));
                };
                cursor = Some((next, i, 0, b));
                continue;
            }
            let count = self.pairs.len();
            for (j, (value, left)) in self.choices[pair].values.iter_mut().enumerate().skip(start) {
                if *left == 0 {
                    continue;
                }
                if !steps.take() {
                    return Err(());
                }
                let mut nb = b.clone();
                let mut formulas = FormulaMatch::Defer(&mut self.pairs);
                if formulas.all(&ps[row], *value, &mut nb, None) == Some(true) {
                    *left -= 1;
                    self.stack.push(Pairing {
                        pair,
                        row,
                        value: j,
                        count,
                        before: b,
                    });
                    cursor = if self.pairs.len() > count {
                        self.schedule(Some((pair, row + 1)));
                        Some((count, 0, 0, nb))
                    } else {
                        Some((pair, row + 1, 0, nb))
                    };
                    continue 'search;
                }
                self.pairs.truncate(count);
            }
            cursor = self.backtrack();
        }
        Ok(None)
    }
}

/// Instantiate a conclusion triple under binding `b` (deeply — variables
/// inside quoted formulae substitute too); `None` if any term stays non-ground.
///
/// A quoted formula is a VALUE: variables remaining inside it after
/// substitution are the formula's OWN quantified variables (e.g. concluding
/// `{ :result :is ?G }` where ?G is bound to a `log:conclusion` closure whose
/// statements include rules — cwm keeps those rule variables quoted in the
/// emitted formula). Only a variable at the triple level (or inside a list)
/// leaves the conclusion genuinely uninstantiated. A nested run's rigid
/// parameters are already values, even in a top-level position in that run.
fn ground_triple(
    t: &[Term; 3],
    b: &Binding,
    run: &Truncation,
    escape: &Escape,
) -> Option<[Term; 3]> {
    fn instantiated(t: &Term) -> bool {
        match t {
            Term::Var(v) => v.starts_with(ENCLOSING_UNIVERSAL),
            Term::List(ms) => ms.iter().all(instantiated),
            Term::Formula(_) => true, // opaque value; inner vars are formula-scoped
            // TRANSPARENT structure (unlike a formula): a variable left inside
            // a concluded triple term leaves the conclusion uninstantiated.
            Term::Triple(tr) => tr.iter().all(instantiated),
            _ => true,
        }
    }
    let mut g = [
        bounded::substitute_deep(&t[0], b, run)?,
        bounded::substitute_deep(&t[1], b, run)?,
        bounded::substitute_deep(&t[2], b, run)?,
    ];
    // The conclusion's own `@forAll` universals, now asserted, are document-level ones
    // (GH #6754). After substitution, so no binding can reach them.
    g.iter_mut().for_each(|t| finish_conclusion_names(t, escape));
    if g.iter().all(instantiated) {
        Some(g)
    } else {
        None
    }
}

/// Include the actual supporting facts, omitting builtins and virtual atoms.
/// Term-level proofs can additionally name asserted rules as formula terms.
fn supporting_premises(
    rule: &Rule,
    b: &Binding,
    quantified: bool,
    facts: &FactIndex,
    bw: &BwCtx,
    escape: &Escape,
) -> Vec<Evidence> {
    (0..rule.premise.len())
        .filter_map(|at| {
            let p = &rule.premise[at];
            // Formula matching ignores statement order, but proof keys preserve it.
            #[cfg(feature = "explain")]
            if let Some((_, edge)) = b.support.iter().find(|(i, _)| *i == at) {
                return Some((**edge).clone());
            }
            if quantified_implication(p) {
                // Dictionary proofs only list ground facts.
                return None;
            }
            let t = if quantified {
                premise_instance(p, b, &bw.truncated, escape)
            } else {
                ground_triple(p, b, &bw.truncated, escape)
            }?;
            #[cfg(feature = "explain")]
            if bw.record_evidence && !facts.contains(&t) && facts.states_rule(&t) {
                return Some(Evidence::Rule(t));
            }
            facts.contains(&t).then_some(Evidence::Fact(t))
        })
        .collect()
}

/// A premise atom instantiated under `b`, left variables and all: with [`ground_triple`]'s
/// substitution but not its groundness test, so a fact that mentions a store universal
/// can be named as a firing's support.
fn premise_instance(
    t: &[Term; 3],
    b: &Binding,
    run: &Truncation,
    escape: &Escape,
) -> Option<[Term; 3]> {
    let mut g = [
        bounded::substitute_deep(&t[0], b, run)?,
        bounded::substitute_deep(&t[1], b, run)?,
        bounded::substitute_deep(&t[2], b, run)?,
    ];
    // Keep store universals intact, but spell free application names as the store does.
    g.iter_mut().for_each(|t| escape.term(t));
    Some(g)
}

/// Which application names still belong to an enclosing proof at this emission boundary.
enum Escape {
    All,
    Except(FxHashSet<String>),
}

impl Escape {
    fn for_formula(ts: &[[Term; 3]]) -> Self {
        let mut live = FxHashSet::default();
        let mut pending: Vec<&Term> = ts.iter().flatten().collect();
        while let Some(t) = pending.pop() {
            match t {
                Term::Var(v) if minted_var(v) => {
                    live.insert(v.clone());
                }
                Term::Formula(rows) => pending.extend(rows.iter().flatten()),
                Term::List(ms) => pending.extend(ms),
                Term::Triple(tr) => pending.extend(tr.iter()),
                _ => {}
            }
        }
        // Ownership is by exact name. A nested application reusing an enclosing fold
        // and original variable is indistinguishable here and would also stay live.
        Self::Except(live)
    }

    fn name(&self, v: &mut String) {
        let keep = match self {
            Self::All => false,
            Self::Except(live) => live.contains(v.as_str()),
        };
        if !keep && minted_var(v) {
            v.replace_range(..MINTED_VAR.len(), ESCAPED_VAR);
        }
    }

    fn term(&self, t: &mut Term) {
        rewrite_vars(t, &|v| self.name(v));
    }
}

/// Rewrite variable names in place without copying the surrounding value.
fn rewrite_vars(t: &mut Term, rewrite: &impl Fn(&mut String)) {
    match t {
        Term::Var(v) => rewrite(v),
        Term::Formula(ts) => ts
            .iter_mut()
            .flatten()
            .for_each(|m| rewrite_vars(m, rewrite)),
        Term::List(ms) => ms.iter_mut().for_each(|m| rewrite_vars(m, rewrite)),
        Term::Triple(tr) => tr.iter_mut().for_each(|m| rewrite_vars(m, rewrite)),
        _ => {}
    }
}

/// Every variable of `stmts` named `from + rest` renamed to `to + rest`, at any depth.
fn rename_var_prefix(stmts: &mut [[Term; 3]], from: &str, to: &str) {
    for t in stmts.iter_mut().flatten() {
        rewrite_vars(t, &|v| {
            if v.starts_with(from) {
                v.replace_range(..from.len(), to);
            }
        });
    }
}

/// Rename a conclusion's own universals (`__uc.<iri>`, [`parser::scope_rule`]) to the
/// document-level `__ua.<iri>` — inside a [`formula_closure`] run (`__uk.<k>.<iri>`), to
/// that run's document level, `__ul.<k>.<iri>`, so the result formula gets them back as its
/// own: asserting `∀x. S(x)` beside a document under `∀x` is the
/// same as conjoining `S(x)` under it, since `x` does not occur in what is already there.
///
/// Top-level fact and query emission escape still-unbound application names to `__bx<fold>.`
/// in this same walk, preserving the fold and original name for deterministic deduplication.
/// Nested closure emission preserves the exact live names found in its input formula,
/// including names in nested formulas, lists and triple terms. Proof supports use the
/// same policy as their store, so their keys match the emitted facts at lookup.
fn finish_conclusion_names(t: &mut Term, escape: &Escape) {
    match t {
        Term::Var(v) => {
            if let Some(iri) = v.strip_prefix(serialize::CONCLUSION_UNIVERSAL) {
                *t = Term::Var(format!("{}{iri}", serialize::UNIVERSAL_VAR));
            } else if let Some(rest) = v.strip_prefix(CLOSURE_CONCLUSION_UNIVERSAL) {
                *t = Term::Var(format!("{LIFTED_UNIVERSAL}{rest}"));
            } else {
                escape.name(v);
            }
        }
        Term::Formula(ts) => ts
            .iter_mut()
            .flatten()
            .for_each(|t| finish_conclusion_names(t, escape)),
        Term::List(ms) => ms.iter_mut().for_each(|t| finish_conclusion_names(t, escape)),
        Term::Triple(tr) => tr.iter_mut().for_each(|t| finish_conclusion_names(t, escape)),
        _ => {}
    }
}

/// What a premise relation reads from the fact store, declared once per registry entry
/// (every builtin, the virtual list relations, and stored predicates). The semi-naive
/// scheduler ([`reads_store_outside_joins`]) and the stratifier
/// ([`strata::stratify`]) derive their store-read facts from this declaration only. Each
/// registry enum declares it in an exhaustive `match` with no wildcard arm, so a new
/// builtin or relation does not compile until it says what it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StoreRead {
    /// Reads only its operands' values.
    Nothing,
    /// Matched against the stored triples of its predicate, through the join (a new
    /// triple is in some round's delta).
    Joins,
    /// Walks the `rdf:first`/`rdf:rest` cells of one operand in the store, unless that
    /// operand is written as a `( … )` list term.
    ListCells(Operand),
    /// Walks the `rdf:first`/`rdf:rest` cells of every member of its subject list, and
    /// those of an object that is a list.
    MemberListCells,
    /// Matched against stored triples AND against list terms bound at its subject
    /// (virtual `rdf:first`/`rdf:rest`); the list-term matches are in no delta.
    VirtualList,
    /// Runs a nested closure over its subject (a formula, or a stored list of formulae).
    Nested,
    /// A formula scope over the store (containment, negation, aggregation).
    Scoped,
}

/// Which operand of a premise atom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operand {
    Subject,
    Object,
}

/// The virtual relations: join atoms that can also match list terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VirtualRel {
    /// `rdf:first`.
    First,
    /// `rdf:rest`.
    Rest,
    /// A variable predicate, which may be bound to `rdf:first` or `rdf:rest`.
    AnyPredicate,
}

/// The registry entry a premise predicate resolves to.
#[derive(Clone, Copy, Debug)]
enum Relation {
    Builtin(Builtin),
    Func(Func),
    Binder(Bidi),
    ListGen(ListGen),
    Scope(ScopeOp),
    Collect(CollectOp),
    Virtual(VirtualRel),
    /// Any other predicate: stored triples only.
    Stored,
}

/// Resolve a premise predicate to its registry entry.
fn relation(p: &Term) -> Relation {
    if let Some(op) = scope_op(p) {
        return Relation::Scope(op);
    }
    if let Some(op) = collect_op(p) {
        return Relation::Collect(op);
    }
    if let Some(g) = list_generator(p) {
        return Relation::ListGen(g);
    }
    if let Some(f) = functional_builtin(p) {
        return Relation::Func(f);
    }
    if let Some(op) = binder_builtin(p) {
        return Relation::Binder(op);
    }
    if let Some(op) = builtin(p) {
        return Relation::Builtin(op);
    }
    match p {
        Term::Iri(i) if i == parser::RDF_FIRST => Relation::Virtual(VirtualRel::First),
        Term::Iri(i) if i == parser::RDF_REST => Relation::Virtual(VirtualRel::Rest),
        Term::Var(_) | Term::Blank(_) => Relation::Virtual(VirtualRel::AnyPredicate),
        _ => Relation::Stored,
    }
}

impl Relation {
    fn store_read(self) -> StoreRead {
        match self {
            Relation::Builtin(op) => op.store_read(),
            Relation::Func(f) => f.store_read(),
            Relation::Binder(op) => op.store_read(),
            Relation::ListGen(g) => g.store_read(),
            Relation::Scope(op) => op.store_read(),
            Relation::Collect(op) => op.store_read(),
            Relation::Virtual(v) => v.store_read(),
            Relation::Stored => StoreRead::Joins,
        }
    }
}

impl VirtualRel {
    fn store_read(self) -> StoreRead {
        match self {
            VirtualRel::First | VirtualRel::Rest | VirtualRel::AnyPredicate => {
                StoreRead::VirtualList
            }
        }
    }
}

impl Builtin {
    fn store_read(self) -> StoreRead {
        match self {
            Builtin::Gt
            | Builtin::Lt
            | Builtin::NotGt
            | Builtin::NotLt
            | Builtin::MathEq
            | Builtin::MathNe
            | Builtin::LogEq
            | Builtin::LogNe
            | Builtin::StrContains
            | Builtin::StrStarts
            | Builtin::StrEnds
            | Builtin::StrGt
            | Builtin::StrLt
            | Builtin::StrMatches
            | Builtin::StrNotMatches
            | Builtin::StrContainsIgnCase
            | Builtin::StrNotGt
            | Builtin::StrNotLt
            | Builtin::StrEqIgnCase
            | Builtin::StrNeIgnCase
            | Builtin::StrContainsRoughly => StoreRead::Nothing,
        }
    }
}

impl Bidi {
    fn store_read(self) -> StoreRead {
        match self {
            Bidi::LogUri => StoreRead::Nothing,
        }
    }
}

impl ListGen {
    fn store_read(self) -> StoreRead {
        match self {
            ListGen::Member | ListGen::Iterate => StoreRead::ListCells(Operand::Subject),
            ListGen::In => StoreRead::ListCells(Operand::Object),
            ListGen::MemberAt => StoreRead::MemberListCells,
        }
    }
}

impl ScopeOp {
    fn store_read(self) -> StoreRead {
        match self {
            ScopeOp::Includes | ScopeOp::NotIncludes | ScopeOp::Supports => StoreRead::Scoped,
        }
    }
}

impl CollectOp {
    fn store_read(self) -> StoreRead {
        match self {
            CollectOp::CollectAll | CollectOp::ForAll => StoreRead::Scoped,
        }
    }
}

impl Func {
    fn store_read(self) -> StoreRead {
        match self {
            // Reads its two literal members before any list walk.
            Func::Dtlit => StoreRead::Nothing,
            Func::Append | Func::Remove => StoreRead::MemberListCells,
            Func::LogConclusion => StoreRead::Nested,
            // Every other functional builtin resolves a subject that is not a `( … )`
            // term as a stored data list (or a single value when it is not a list).
            Func::Sum
            | Func::Difference
            | Func::Product
            | Func::Quotient
            | Func::Remainder
            | Func::IntegerQuotient
            | Func::Max
            | Func::Min
            | Func::Exponentiation
            | Func::Logarithm
            | Func::Atan2
            | Func::MemberCount
            | Func::Concat
            | Func::Format
            | Func::Scrape
            | Func::Length
            | Func::StrLength
            | Func::Replace
            | Func::First
            | Func::Last
            | Func::Conjunction
            | Func::ParsedAsN3
            | Func::Langlit
            | Func::Semantics
            | Func::Content
            | Func::LowerCase
            | Func::UpperCase
            | Func::EncodeForUri
            | Func::EncodeForUriCwm
            | Func::EncodeForFragId
            | Func::Negation
            | Func::AbsoluteValue
            | Func::Rounded
            | Func::Floor
            | Func::Ceiling
            | Func::Sin
            | Func::Cos
            | Func::Tan
            | Func::Asin
            | Func::Acos
            | Func::Atan
            | Func::Sinh
            | Func::Cosh
            | Func::Tanh
            | Func::Asinh
            | Func::Acosh
            | Func::Atanh
            | Func::Degrees
            | Func::Radians
            | Func::Year
            | Func::Month
            | Func::Day
            | Func::Hours
            | Func::Minutes
            | Func::Seconds
            | Func::DayOfWeek
            | Func::TimeZone
            | Func::InSeconds => StoreRead::ListCells(Operand::Subject),
        }
    }
}

/// Declares a builtin registry enum and, for tests, `ALL` (every variant), so a test can
/// walk the whole registry.
macro_rules! registry_enum {
    ($(#[$m:meta])* enum $name:ident { $($(#[$vm:meta])* $v:ident),* $(,)? }) => {
        $(#[$m])*
        enum $name { $($(#[$vm])* $v),* }
        #[cfg(test)]
        impl $name {
            const ALL: &'static [$name] = &[$($name::$v),*];
        }
    };
}

registry_enum! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Builtin {
        // numeric (math:)
        Gt,
        Lt,
        NotGt,
        NotLt,
        MathEq,
        MathNe,
        // term (log:)
        LogEq,
        LogNe,
        // string (string:)
        StrContains,
        StrStarts,
        StrEnds,
        StrGt,
        StrLt,
        StrMatches,        // string:matches (regex)
        StrNotMatches,     // string:notMatches (regex, negated; invalid regex ⇒ premise fails)
        StrContainsIgnCase, // string:containsIgnoringCase
        StrNotGt,           // string:notGreaterThan
        StrNotLt,           // string:notLessThan
        StrEqIgnCase,       // string:equalIgnoringCase
        StrNeIgnCase,       // string:notEqualIgnoringCase
        StrContainsRoughly, // string:containsRoughly — case- and whitespace-insensitive
    }
}

fn builtin(p: &Term) -> Option<Builtin> {
    let Term::Iri(i) = p else { return None };
    if let Some(f) = i.strip_prefix(MATH) {
        return Some(match f {
            "greaterThan" => Builtin::Gt,
            "lessThan" => Builtin::Lt,
            "notGreaterThan" => Builtin::NotGt,
            "notLessThan" => Builtin::NotLt,
            "equalTo" => Builtin::MathEq,
            "notEqualTo" => Builtin::MathNe,
            _ => return None,
        });
    }
    if let Some(f) = i.strip_prefix(LOG) {
        return Some(match f {
            "equalTo" => Builtin::LogEq,
            "notEqualTo" => Builtin::LogNe,
            _ => return None,
        });
    }
    if let Some(f) = i.strip_prefix(STRING) {
        return Some(match f {
            "contains" => Builtin::StrContains,
            "containsIgnoringCase" => Builtin::StrContainsIgnCase,
            "containsRoughly" => Builtin::StrContainsRoughly,
            "equalIgnoringCase" => Builtin::StrEqIgnCase,
            "notEqualIgnoringCase" => Builtin::StrNeIgnCase,
            "startsWith" => Builtin::StrStarts,
            "endsWith" => Builtin::StrEnds,
            "greaterThan" => Builtin::StrGt,
            "lessThan" => Builtin::StrLt,
            "notGreaterThan" => Builtin::StrNotGt,
            "notLessThan" => Builtin::StrNotLt,
            "matches" => Builtin::StrMatches,
            "notMatches" => Builtin::StrNotMatches,
            _ => return None,
        });
    }
    None
}

/// The answer of a filter builtin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Holds,
    Fails,
    /// An operand mentions a variable that no value was given to, and the answer depends on
    /// that value (GH #7733). `∀z. z :k :v` gives `?y log:notEqualTo :m` the term `z`: it
    /// holds for every value but `:m`, so a conclusion drawn from it would claim too much.
    /// The row is dropped, and no negation or aggregation may read its absence.
    Undecided,
}

impl From<bool> for Verdict {
    fn from(holds: bool) -> Self {
        if holds { Verdict::Holds } else { Verdict::Fails }
    }
}

/// Whether giving values to the variables of the two different terms `a` and `b` could make
/// them one term. A quoted formula's own universal is bound inside its formula: it is a
/// constant here, and no value given from outside the formula can mention it.
///
/// `false` is exact and `true` is not: a repeated variable may be given two values, and the
/// statements of a formula are paired without regard to each other. A search that runs out
/// of steps answers `true`, and the cut is recorded on `run`.
fn could_be_equal(a: &Term, b: &Term, run: &Truncation) -> bool {
    fn all(
        a: &[Term],
        b: &[Term],
        steps: &mut bounded::StepBudget,
    ) -> Option<bool> {
        if a.len() != b.len() {
            return Some(false);
        }
        for (x, y) in a.iter().zip(b) {
            if !go(x, y, steps)? {
                return Some(false);
            }
        }
        Some(true)
    }
    fn go(a: &Term, b: &Term, steps: &mut bounded::StepBudget) -> Option<bool> {
        if !steps.take() {
            return None;
        }
        Some(match (a, b) {
            (Term::Var(x), Term::Var(y)) if x == y => true,
            (Term::Var(v), t) | (t, Term::Var(v)) if !quoted_universal(v) => {
                !frees_quoted_universal(t)
            }
            (Term::List(x), Term::List(y)) => all(x, y, steps)?,
            (Term::Triple(x), Term::Triple(y)) => all(&x[..], &y[..], steps)?,
            (Term::Formula(x), Term::Formula(y)) => {
                // Two statements can become one, so the counts need not agree. Every
                // statement of either side needs a possible partner on the other.
                let mut paired = vec![false; y.len()];
                for p in x {
                    let mut found = false;
                    for (q, seen) in y.iter().zip(&mut paired) {
                        if (!found || !*seen) && all(&p[..], &q[..], steps)? {
                            found = true;
                            *seen = true;
                        }
                    }
                    if !found {
                        return Some(false);
                    }
                }
                paired.into_iter().all(|seen| seen)
            }
            _ => a == b,
        })
    }
    let open = |t: &Term| mentions_var(t, &|v: &str| !quoted_universal(v));
    if !open(a) && !open(b) {
        return false;
    }
    let mut steps = bounded::StepBudget::unification();
    let answer = go(a, b, &mut steps);
    if !run.search(steps.taken()) {
        return true;
    }
    answer.unwrap_or_else(|| {
        bounded::unification_exhausted(run);
        true
    })
}

/// Evaluate a filter builtin. Every fallible step inside settles into a local
/// [`bounded::Pending`], so the caller gets a [`Bounded`] it must settle on the run.
/// The variables of one side of a `log:equalTo`, as the rule writes it.
#[derive(Default)]
struct EqualitySide {
    /// One outside of a quoted formula has no value yet.
    free: bool,
    /// One inside a quoted formula has no value yet.
    quoted: bool,
    /// One has a value that mentions a universal, which stands for every value.
    open: bool,
}

impl EqualitySide {
    fn read(t: &Term, b: &Binding) -> Self {
        fn go(t: &Term, b: &Binding, quoted: bool, side: &mut EqualitySide) {
            match t {
                Term::Var(v) => match b.get(v) {
                    Some(value) => side.open |= mentions_var(value, &|v: &str| !quoted_universal(v)),
                    None if unbindable_var(v) => {}
                    None if quoted => side.quoted = true,
                    None => side.free = true,
                },
                Term::List(ms) => ms.iter().for_each(|m| go(m, b, quoted, side)),
                Term::Triple(tr) => tr.iter().for_each(|m| go(m, b, quoted, side)),
                Term::Formula(ts) => ts.iter().flatten().for_each(|m| go(m, b, true, side)),
                Term::Iri(_) | Term::Lit(..) | Term::Blank(_) => {}
            }
        }
        let mut side = EqualitySide::default();
        go(t, b, false, &mut side);
        side
    }
}

/// `log:equalTo` where the rule's variables on one side have no value yet: they get theirs
/// from the other side, whose variables all have one. `None` when that is not the case.
///
/// A formula's statements have no order, so that a variable inside a formula could get
/// several values from one other formula. Such a formula is compared and binds nothing.
fn bind_equal(written: [&Term; 2], values: [&Term; 2], b: &mut Binding, run: &Truncation) -> Option<Verdict> {
    let sides = written.map(|t| EqualitySide::read(t, b));
    if sides.iter().any(|side| side.quoted) {
        return None;
    }
    let (pattern, value) = match (sides[0].free, sides[1].free) {
        (true, false) => (written[0], values[1]),
        (false, true) => (written[1], values[0]),
        _ => return None,
    };
    let mut bound = b.clone();
    if unify_term(pattern, value, &mut bound, run) {
        *b = bound;
        return Some(Verdict::Holds);
    }
    // Two terms that differ may be one term for some value of a universal.
    let decided = !sides.iter().any(|side| side.open);
    decided.then_some(Verdict::Fails)
}

/// Evaluates the filter `op`. `log:equalTo` also binds the variables of one side that have
/// no value yet; every other filter leaves `b` as it is.
fn eval_builtin(op: Builtin, s: &Term, o: &Term, b: &mut Binding, run: &Truncation) -> Bounded<Verdict> {
    let pending = bounded::Pending::default();
    let v = eval_builtin_inner(op, s, o, b, run, &pending);
    pending.finish(v)
}

fn eval_builtin_inner(
    op: Builtin,
    s: &Term,
    o: &Term,
    b: &mut Binding,
    run: &Truncation,
    pending: &bounded::Pending,
) -> Verdict {
    let written = [s, o];
    let (Some(s), Some(o)) = (bounded::substitute(s, b, run), bounded::substitute(o, b, run)) else {
        return Verdict::Fails;
    };
    if op == Builtin::LogEq && s != o {
        if let Some(verdict) = bind_equal(written, [&s, &o], b, run) {
            return verdict;
        }
    }
    if matches!(op, Builtin::LogEq | Builtin::LogNe) {
        return if s == o {
            Verdict::from(op == Builtin::LogEq)
        } else if could_be_equal(&s, &o, run) {
            Verdict::Undecided
        } else {
            Verdict::from(op == Builtin::LogNe)
        };
    }
    // A comparison of values has none to read in a variable.
    if [&s, &o].into_iter().any(|t| matches!(t, Term::Var(v) if !quoted_universal(v))) {
        return Verdict::Undecided;
    }
    Verdict::from(match op {
        Builtin::LogEq | Builtin::LogNe => unreachable!("compared above"),
        Builtin::StrContains
        | Builtin::StrStarts
        | Builtin::StrEnds
        | Builtin::StrGt
        | Builtin::StrLt
        | Builtin::StrNotGt
        | Builtin::StrNotLt
        | Builtin::StrMatches
        | Builtin::StrNotMatches
        | Builtin::StrContainsIgnCase
        | Builtin::StrEqIgnCase
        | Builtin::StrNeIgnCase
        | Builtin::StrContainsRoughly => {
            let (Some(x), Some(y)) = (lex(&s), lex(&o)) else {
                return Verdict::Fails;
            };
            match op {
                Builtin::StrContains => x.contains(y),
                Builtin::StrStarts => x.starts_with(y),
                Builtin::StrEnds => x.ends_with(y),
                Builtin::StrGt => x > y,
                Builtin::StrLt => x < y,
                Builtin::StrNotGt => x <= y,
                Builtin::StrNotLt => x >= y,
                Builtin::StrMatches => {
                    settle(pending, bounded::regex(y, x, run)).is_some_and(|re| re.is_match(x))
                }
                Builtin::StrNotMatches => {
                    settle(pending, bounded::regex(y, x, run)).is_some_and(|re| !re.is_match(x))
                }
                Builtin::StrContainsIgnCase => x.to_lowercase().contains(&y.to_lowercase()),
                Builtin::StrContainsRoughly => {
                    // cwm roughly.n3: case-insensitive, any whitespace run = one space.
                    let norm = |t: &str| {
                        t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
                    };
                    norm(x).contains(&norm(y))
                }
                Builtin::StrEqIgnCase => x.to_lowercase() == y.to_lowercase(),
                Builtin::StrNeIgnCase => x.to_lowercase() != y.to_lowercase(),
                _ => unreachable!(),
            }
        }
        _ => {
            // XPath numeric type promotion by datatype (GH #6745): exact for
            // integer/decimal pairs, IEEE in the float or double tier.
            let (Some(x), Some(y)) = (cmp_num(&s, false), cmp_num(&o, false)) else {
                return Verdict::Fails;
            };
            let ord = cmp_promoted(x, y);
            use std::cmp::Ordering::{Equal, Greater, Less};
            match op {
                Builtin::Gt => ord == Some(Greater),
                Builtin::Lt => ord == Some(Less),
                Builtin::NotGt => matches!(ord, Some(Less | Equal)),
                Builtin::NotLt => matches!(ord, Some(Greater | Equal)),
                Builtin::MathEq => ord == Some(Equal),
                Builtin::MathNe => ord != Some(Equal),
                _ => unreachable!(),
            }
        }
    })
}

registry_enum! {
    /// Bidirectional binary builtins over a SINGLE subject term (not a `( … )` list): either
    /// side may be the unknown, and evaluating binds it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Bidi {
        LogUri, // log:uri — IRI ↔ its text as an xsd:string (either direction)
    }
}

fn binder_builtin(p: &Term) -> Option<Bidi> {
    let Term::Iri(i) = p else { return None };
    match i.strip_prefix(LOG) {
        Some("uri") => Some(Bidi::LogUri),
        _ => None,
    }
}

/// Evaluate a bidirectional builtin: compute the bound side, unify with the other (binding
/// a variable or filtering on equality). `None` ⇒ the premise fails for this binding.
/// Evaluate a bidirectional builtin. It has no fallible step today; it returns a
/// [`Bounded`] like every builtin so that any future one must be settled.
fn eval_binder(op: Bidi, s: &Term, o: &Term, b: Binding, run: &Truncation) -> Bounded<Option<Binding>> {
    let pending = bounded::Pending::default();
    let v = eval_binder_inner(op, s, o, b, run, &pending);
    pending.finish(v)
}

fn eval_binder_inner(
    op: Bidi,
    s: &Term,
    o: &Term,
    b: Binding,
    run: &Truncation,
    pending: &bounded::Pending,
) -> Option<Binding> {
    // Both sides as bound, borrowed: the result is sized from them before it is built.
    fn side<'t>(t: &'t Term, b: &'t Binding) -> &'t Term {
        match t {
            Term::Var(v) => b.get(v).unwrap_or(t),
            other => other,
        }
    }
    let (sv, ov) = (side(s, &b), side(o, &b));
    let result = match op {
        Bidi::LogUri => match (sv, ov) {
            // forward: IRI subject → its text as a string literal
            (Term::Iri(i), _) => {
                if uri_refused(run, pending, i, true) {
                    return None;
                }
                (o, Term::Lit(i.clone(), "http://www.w3.org/2001/XMLSchema#string".into(), None))
            }
            // reverse: string object → the IRI it names
            (Term::Var(_), Term::Lit(v, _, _)) => {
                if uri_refused(run, pending, v, false) {
                    return None;
                }
                (s, Term::Iri(v.clone()))
            }
            _ => return None,
        },
    };
    let mut nb = b;
    unify_term(result.0, &result.1, &mut nb, run).then_some(nb)
}

registry_enum! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ListGen {
        Member,  // ?list list:member ?x
        In,      // ?x list:in ?list
        Iterate, // ?list list:iterate (?index ?value) — 0-based, one binding per member
        MemberAt, // (?list ?index) list:memberAt ?value — the same pairs, written otherwise
    }
}

/// `(list index) list:memberAt value` is `list list:iterate (index value)`: the list and
/// the pair its members are matched with. `None` when `subject` is not written as a pair.
fn member_at<'t>(subject: &'t Term, value: &Term) -> Option<(&'t Term, Cow<'t, Term>)> {
    let Term::List(pair) = subject else { return None };
    let [list, index] = &pair[..] else { return None };
    Some((list, Cow::Owned(Term::List(vec![index.clone(), value.clone()]))))
}

/// The lists that `( … ) list:append ?whole` joins, when the atom `pat` is one that lists
/// them in the rule.
fn append_parts(pat: &[Term; 3]) -> Option<&[Term]> {
    match (&pat[0], functional_builtin(&pat[1])) {
        (Term::List(parts), Some(Func::Append)) => Some(parts),
        _ => None,
    }
}

/// `( … ) list:append whole` with variables in the parts that have no value yet: one row in
/// `rows` for each way to cut the list `whole` into the parts. `false` when the run was
/// refused. A variable without a value in `whole` leaves the row undecided: no list is known
/// that could be cut.
///
/// The parts together grow with the square of the list. They count as one derived term
/// ([`bounded::ClosureLimits::max_term_bytes`]), so that a long list is refused before the
/// parts fill the memory.
fn split_list(
    parts: &[Term],
    whole: &Term,
    b: Binding,
    facts: &FactIndex,
    bw: &BwCtx,
    rows: &mut Vec<Binding>,
) -> bool {
    /// The members of a value that is a list, written as a term or stored as cells.
    fn members(value: Term, facts: &FactIndex, bw: &BwCtx) -> Option<Vec<Term>> {
        match value {
            Term::List(ms) => Some(ms),
            other => bw.settle(fact_list(&other, facts, &bw.truncated)),
        }
    }
    let run = &bw.truncated;
    let side = EqualitySide::read(whole, &b);
    if side.free || side.quoted {
        bw.left_undecided();
        return true;
    }
    let Some(whole) = bounded::substitute(whole, &b, run).and_then(|w| members(w, facts, bw)) else {
        return true;
    };
    let mut built = 0usize;
    // The cuts still to be continued: how many parts are done, how many members are used.
    let mut open = vec![(0usize, 0usize, b)];
    while let Some((done, used, b)) = open.pop() {
        let rest = &whole[used..];
        let Some(part) = parts.get(done) else {
            if rest.is_empty() {
                rows.push(b);
            }
            continue;
        };
        let last = done + 1 == parts.len();
        match part {
            Term::Var(v) if b.get(v).is_none() => {
                // The last part takes all that is left. The shortest cut comes out first.
                let shortest = if last { rest.len() } else { 0 };
                for taken in (shortest..=rest.len()).rev() {
                    built = rest[..taken]
                        .iter()
                        .map(bounded::term_bytes)
                        .fold(built.saturating_add(bounded::TERM_NODE_BYTES), usize::saturating_add);
                    if refused_term(run, run, Derived::Result(Func::Append), built, || built)
                        || !bw.work.charge(1, run)
                    {
                        return false;
                    }
                    let mut nb = b.clone();
                    if unify_term(part, &Term::List(rest[..taken].to_vec()), &mut nb, run) {
                        open.push((done + 1, used + taken, nb));
                    }
                }
            }
            _ => {
                let Some(known) = bounded::substitute(part, &b, run).and_then(|p| members(p, facts, bw)) else {
                    continue;
                };
                if known.len() > rest.len() {
                    continue;
                }
                if !bw.work.charge(1, run) {
                    return false;
                }
                let mut nb = b;
                let odd = known.iter().zip(rest).find(|(item, value)| !unify_term(item, value, &mut nb, run));
                match odd {
                    None => open.push((done + 1, used + known.len(), nb)),
                    // They may be one term for some value of a universal.
                    Some((item, value)) => {
                        let item = bounded::substitute(item, &nb, run);
                        if item.is_none_or(|item| could_be_equal(&item, value, run)) {
                            bw.left_undecided();
                        }
                    }
                }
            }
        }
    }
    true
}

fn list_generator(p: &Term) -> Option<ListGen> {
    let Term::Iri(i) = p else { return None };
    match i.strip_prefix(LIST) {
        Some("member") => Some(ListGen::Member),
        Some("in") => Some(ListGen::In),
        Some("iterate") => Some(ListGen::Iterate),
        Some("memberAt") => Some(ListGen::MemberAt),
        _ => None,
    }
}

registry_enum! {
    /// The formula-scope operators.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ScopeOp {
        Includes,
        NotIncludes,
        Supports, // includes after closing the scope under its own rules
    }
}

fn scope_op(p: &Term) -> Option<ScopeOp> {
    let Term::Iri(i) = p else { return None };
    match i.strip_prefix(LOG) {
        Some("includes") => Some(ScopeOp::Includes),
        Some("notIncludes") => Some(ScopeOp::NotIncludes),
        Some("supports") => Some(ScopeOp::Supports),
        _ => None,
    }
}

registry_enum! {
    /// The scoped AGGREGATION / universal-quantification operators (EYE and the
    /// N3 builtins spec; they share the scope convention of the [`ScopeOp`]s).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum CollectOp {
        /// `( ?template { clause } ?list ) log:collectAllIn ?scope` — findall.
        CollectAll,
        /// `( { clause-a } { clause-b } ) log:forAllIn ?scope` — every solution
        /// of clause-a extends to one of clause-b.
        ForAll,
    }
}

fn collect_op(p: &Term) -> Option<CollectOp> {
    let Term::Iri(i) = p else { return None };
    match i.strip_prefix(LOG) {
        Some("collectAllIn") => Some(CollectOp::CollectAll),
        Some("forAllIn") => Some(CollectOp::ForAll),
        _ => None,
    }
}


/// The prefix of a `log:includes` pattern blank turned wildcard ([`formula_containment`]).
/// Unforgeable (no source variable contains a `.`), and the one variable that may match a
/// scope's own `@forAll` universal: its binding never leaves the containment test.
const PATTERN_WILDCARD: &str = "__w.";

/// SYNTACTIC containment of `pattern` in `scope` (log:includes): every
/// pattern triple must match a scope triple (or be virtual list structure),
/// with pattern blanks as wildcards, pattern variables binding, and scope
/// terms — including its quantified variables — as opaque constants. Returns
/// one binding per complete match.
/// The empty scope.
const NO_STATEMENTS: &[[Term; 3]] = &[];

fn formula_containment<S: std::borrow::Borrow<[Term; 3]>>(
    scope: &[S],
    pattern: &[[Term; 3]],
    seed: &Binding,
    bw: &BwCtx,
) -> Vec<Binding> {
    // An evaluation boundary ([`within_depth`]): a seed or scope past the term-depth
    // limit is not searched.
    if !within_depth(seed, bw)
        || !bw.settle(bounded::generated(&bw.truncated, scope.iter().flat_map(|s| s.borrow().iter())))
    {
        return Vec::new();
    }
    // Pattern existentials (blanks) become wildcard variables.
    let pat: Vec<[Term; 3]> = pattern
        .iter()
        .map(|r| {
            let w = |t: &Term| match t {
                Term::Blank(l) => Term::Var(format!("{PATTERN_WILDCARD}{l}")),
                other => other.clone(),
            };
            [w(&r[0]), w(&r[1]), w(&r[2])]
        })
        .collect();
    let mut out = Vec::new();
    let mut steps = bounded::StepBudget::containment();
    let mut unify = bounded::StepBudget::unification();
    containment_search(&pat, scope, seed.clone(), &mut out, (&mut steps, &mut unify), bw);
    if !bw.truncated.search(steps.taken().saturating_add(unify.taken())) {
        return Vec::new();
    }
    bw.settle(steps.finish(out))
}

/// The depth-first search of [`formula_containment`]: every binding under which each
/// pattern statement matches a scope statement (or virtual list structure), in match
/// order, pushed to `out`. Each step of the search is one visit of a pattern statement,
/// taken from the first budget of `steps`; the unifications it runs share the second
/// (a unification budget). One that runs out spends the first and ends the search at
/// once, as a cut. The search state is an explicit stack (one entry per matched
/// pattern statement), so patterns of any width take no stack per statement. Every
/// binding the search extends is checked against the term-depth limit
/// ([`within_depth`]) before it is carried to the next statement, so every binding it
/// carries, clones and returns is within the limit: virtual list access substitutes the
/// binding into the pattern's own list subject, and can build a deeper value than it
/// read.
fn containment_search<S: std::borrow::Borrow<[Term; 3]>>(
    pat: &[[Term; 3]],
    scope: &[S],
    seed: Binding,
    out: &mut Vec<Binding>,
    (steps, unify): (&mut bounded::StepBudget, &mut bounded::StepBudget),
    bw: &BwCtx,
) {
    /// The order the pattern statements are matched in, as indices into `pat`: as
    /// written, until a statement is deferred behind the others.
    #[derive(Clone)]
    enum Order {
        Written(usize),
        Deferred(std::rc::Rc<[usize]>),
    }
    impl Order {
        fn len(&self) -> usize {
            match self {
                Order::Written(n) => *n,
                Order::Deferred(o) => o.len(),
            }
        }
        fn get(&self, at: usize) -> Option<usize> {
            match self {
                Order::Written(n) => (at < *n).then_some(at),
                Order::Deferred(o) => o.get(at).copied(),
            }
        }
        /// The statements after `at`, then the one at `at`.
        fn defer(&self, at: usize) -> Order {
            let order = (at + 1..self.len()).chain([at]).filter_map(|k| self.get(k));
            Order::Deferred(order.collect())
        }
    }
    /// A visit: the pattern statements still to match (`order` from `at`), the binding
    /// so far, and how many more times a statement whose list subject is unbound may be
    /// deferred behind the others.
    struct Visit {
        order: Order,
        at: usize,
        b: Binding,
        defers_left: usize,
    }
    /// Pattern statement `pi` being matched against the scope: its visit, and the next
    /// scope statement to try.
    struct Scan<'a> {
        visit: Visit,
        pi: usize,
        next: usize,
        nested: Option<Box<FormulaSearch<'a>>>,
    }
    // At most one scan per pattern statement is in progress.
    let mut scans: Vec<Scan> = Vec::with_capacity(pat.len());
    let mut visit = Some(Visit {
        order: Order::Written(pat.len()),
        at: 0,
        b: seed,
        defers_left: pat.len(),
    });
    loop {
        if let Some(Visit {
            order,
            at,
            b,
            defers_left,
        }) = visit.take()
        {
            if !steps.take() {
                return;
            }
            let Some(pi) = order.get(at) else {
                // Each match is a binding row, charged before it is kept
                // ([`bounded::JoinWork`]); a spent allowance ends the search.
                if !bw.work.charge(1, &bw.truncated) {
                    return;
                }
                out.push(b);
                continue;
            };
            let p = &pat[pi];
            let rest = order.len() - at - 1;
            // Virtual rdf:first/rest over a list value — list structure is part of
            // the formula's content for matching purposes (cwm builtins.n3 test2/4).
            if let Term::Iri(pred) = &p[1] {
                if pred == parser::RDF_FIRST || pred == parser::RDF_REST {
                    let Some(subject) = bounded::substitute(&p[0], &b, &bw.truncated) else {
                        continue;
                    };
                    match subject {
                        Term::List(ms) => {
                            if !ms.is_empty() {
                                // The tail is sized before it is built.
                                let val = if pred == parser::RDF_FIRST {
                                    Some(ms[0].clone())
                                } else {
                                    bounded::list_tail(&ms, &bw.truncated)
                                };
                                let mut nb = b.clone();
                                let matched = match val {
                                    Some(val) => match FormulaMatch::First(unify)
                                        .term(&p[2], &val, &mut nb, None)
                                    {
                                        Some(matched) => matched,
                                        // Out of unification steps: the search stops, as a cut.
                                        None => return steps.spend(),
                                    },
                                    None => false,
                                };
                                if matched && within_depth(&nb, bw) {
                                    let (at, defers_left) = (at + 1, rest);
                                    visit = Some(Visit {
                                        order,
                                        at,
                                        b: nb,
                                        defers_left,
                                    });
                                }
                            }
                            continue;
                        }
                        Term::Var(_) if rest > 0 && defers_left > 0 => {
                            // Subject not yet bound — try the other triples first.
                            let order = order.defer(at);
                            let defers_left = defers_left - 1;
                            visit = Some(Visit {
                                order,
                                at: 0,
                                b,
                                defers_left,
                            });
                            continue;
                        }
                        _ => {} // fall through to plain scope matching
                    }
                }
            }
            scans.push(Scan {
                visit: Visit {
                    order,
                    at,
                    b,
                    defers_left,
                },
                pi,
                next: 0,
                nested: None,
            });
        }
        // Try every substitution for this scope statement before moving
        // to the next one. A later pattern may reject the first pairing.
        let Some(scan) = scans.last_mut() else {
            return;
        };
        let v = &scan.visit;
        let p = &pat[scan.pi];
        loop {
            let nb = if let Some(search) = &mut scan.nested {
                match search.next(unify) {
                    Ok(Some(b)) => b,
                    Ok(None) => {
                        scan.nested = None;
                        continue;
                    }
                    Err(()) => return steps.spend(),
                }
            } else {
                let Some(st) = scope.get(scan.next) else {
                    break;
                };
                scan.next += 1;
                if !bw.truncated.search(1) {
                    return steps.spend();
                }
                #[cfg(test)]
                tests::SCOPE_STATEMENTS_TRIED.with(|n| n.set(n.get() + 1));
                let mut nb = v.b.clone();
                let mut pairs = Vec::new();
                if FormulaMatch::Defer(&mut pairs).all(p, st.borrow(), &mut nb, None) != Some(true)
                {
                    continue;
                }
                if !pairs.is_empty() {
                    scan.nested = Some(Box::new(FormulaSearch::new(pairs, nb)));
                    continue;
                }
                nb
            };
            // A match that bound nothing new extends nothing to check.
            if nb.len() == v.b.len() || within_depth(&nb, bw) {
                visit = Some(Visit {
                    order: v.order.clone(),
                    at: v.at + 1,
                    b: nb,
                    defers_left: v.order.len() - v.at - 1,
                });
                break;
            }
        }
        if visit.is_none() {
            scans.pop();
        }
    }
}

fn quote(ts: Vec<[Term; 3]>) -> Term {
    if ts.is_empty() {
        // The empty formula is the literal true.
        Term::Lit("true".into(), parser::XSD_BOOLEAN.into(), None)
    } else {
        Term::Formula(ts)
    }
}

fn implication_statement(rule: &Rule) -> [Term; 3] {
    let r = parser::unscope_rule(rule);
    [
        quote(r.premise),
        Term::Iri(parser::LOG_IMPLIES.into()),
        quote(r.conclusion),
    ]
}

/// A parsed document's statements with rules re-encoded into their surface
/// triple form (log:semantics / log:parsedAsN3 result formulae). The document's universals
/// are already the result formula's own: [`bounded::parse_n3_term`] parses its top level as
/// a formula scope, and [`parser::unscope_rule`] gives each rule side back its own.
fn reencode_statements(parsed: parser::Parsed) -> Vec<[Term; 3]> {
    let mut ts = parsed.facts;
    ts.extend(parsed.rules.iter().map(implication_statement));
    for r in parsed.backward_rules.iter().map(parser::unscope_rule) {
        ts.push([
            quote(r.conclusion),
            Term::Iri(parser::LOG_IMPLIED_BY.into()),
            quote(r.premise),
        ]);
    }
    ts
}

/// A closed formula's own universal while its statements are reasoned over as a document
/// ([`formula_closure`]): `__ul.<k>.<iri>`, unforgeable like every engine-internal name,
/// with `k` the number of closures in progress (this one included), so a nested closure
/// never takes an enclosing closure's universals for its own.
const LIFTED_UNIVERSAL: &str = "__ul.";

/// A declaration inherited from the parent of closure `k`. It is a fixed
/// parameter until we return to that parent, including in deeper closures.
const ENCLOSING_UNIVERSAL: &str = "__ur.";

/// Apply outer bindings throughout a written formula before closing or
/// searching it. A variable supplies one opaque value, borrowed as stored.
fn scope_subject<'a>(
    subject: &'a Term,
    b: &'a Binding,
    run: &Truncation,
) -> Option<std::borrow::Cow<'a, Term>> {
    use std::borrow::Cow;
    match subject {
        Term::Var(v) => Some(Cow::Borrowed(b.get(v).unwrap_or(subject))),
        _ => bounded::substitute_deep(subject, b, run).map(Cow::Owned),
    }
}

/// Every engine-generated name contains a dot, which a source quickvar cannot.
fn quickvar(v: &str) -> bool {
    !v.contains('.')
}

/// Follow the written subject only as far as each substitution site. A
/// quickvar supplied there is an outer value, even if a variable written
/// independently in an inner rule has the same spelling.
fn freeze_supplied(written: &Term, value: &mut Term, b: &Binding, prefix: &str) {
    match (written, value) {
        (Term::Var(v), t) if b.get(v).is_some() => {
            rewrite_vars(t, &|v| {
                if quickvar(v) {
                    v.insert_str(0, prefix);
                }
            });
        }
        (Term::Formula(ps), Term::Formula(ts)) => {
            for (p, t) in ps.iter().flatten().zip(ts.iter_mut().flatten()) {
                freeze_supplied(p, t, b, prefix);
            }
        }
        (Term::List(ps), Term::List(ts)) => {
            for (p, t) in ps.iter().zip(ts) {
                freeze_supplied(p, t, b, prefix);
            }
        }
        (Term::Triple(ps), Term::Triple(ts)) => {
            for (p, t) in ps.iter().zip(ts.iter_mut()) {
                freeze_supplied(p, t, b, prefix);
            }
        }
        _ => {}
    }
}

/// A forward rule's own conclusion universal inside the [`formula_closure`] run `k`:
/// `__uk.<k>.<iri>`, asserted as that run's `__ul.<k>.<iri>`.
const CLOSURE_CONCLUSION_UNIVERSAL: &str = "__uk.";

/// The forward closure of a quoted formula under its own `=>` rules
/// (log:supports / log:conclusion): the original triples plus everything a
/// fixpoint run over them derives.
/// The bytes of a formula holding `statements` ([`bounded::term_bytes`] of each term,
/// plus one node), read from the borrowed statements.
fn formula_bytes<'a>(statements: impl Iterator<Item = &'a [Term; 3]>) -> usize {
    statements
        .flatten()
        .map(bounded::term_bytes)
        .fold(bounded::TERM_NODE_BYTES, usize::saturating_add)
}

/// `f` over the closure of formula `ts` under its own rules: its statements plus their
/// derivations, each once, borrowed (nothing is copied to make the closure's formula).
/// The run's scope salt while one nested closure is being evaluated
/// ([`run_shared::RunShared::scope_salt`]): made by swapping the new salt in, and puts the
/// one it replaced back when it is dropped, on every path out of the closure, an early
/// return included (and, where panics unwind, an unwind). The salt is a stack discipline,
/// so it is a guard and not a restore written out at each exit — one of which the first
/// cut of this missed.
struct ScopeSalt<'a> {
    at: &'a VisitedDocs,
    outer: u64,
}

impl<'a> ScopeSalt<'a> {
    fn swapped_in(at: &'a VisitedDocs, salt: u64) -> ScopeSalt<'a> {
        let outer = at.borrow_mut().swap_scope_salt(salt);
        ScopeSalt { at, outer }
    }
}

impl Drop for ScopeSalt<'_> {
    fn drop(&mut self) {
        self.at.borrow_mut().swap_scope_salt(self.outer);
    }
}

fn with_formula_closure<R>(
    ts: &[[Term; 3]],
    subject: &Term,
    b: &Binding,
    bw: &BwCtx,
    f: impl FnOnce(&[&[Term; 3]]) -> R,
) -> R {
    // Import-cycle guard ([`VisitedDocs`]). If this exact formula's closure is already in
    // progress up the stack, re-closing it would recurse forever (the A→A / A→B→A / diamond
    // re-import non-termination path through a LIVE `log:semantics` resolver). Break the cycle
    // by returning the statements UNCLOSED — their own facts are preserved, no derivation is
    // lost that a finite closure would have added, and reasoning terminates. (No resolver, no
    // cycle: with `bw.resolver` `None` the set stays empty and this is a no-op.)
    // The run's stack allowance, shared by every level: a chain of distinct documents
    // (which the import-cycle guard below does not catch) nests closures, each holding
    // its own frames on the stack. Past it the closure is refused, as a cut, and the
    // error fails the enclosing run. `_frames` holds this closure's units until it ends.
    // An evaluation boundary ([`within_depth`]): statements past the term-depth limit
    // are not admitted as a nested run's facts and rules; the formula is left unclosed,
    // as a cut.
    if !bw.settle(bounded::generated(&bw.truncated, ts.iter().flatten())) {
        return f(&ts.iter().collect::<Vec<_>>());
    }
    let _frames = match bounded::enter_closure(&bw.truncated) {
        Ok(level) => level,
        Err(e) => {
            bw.nested_error.borrow_mut().get_or_insert(e);
            return f(&ts.iter().collect::<Vec<_>>());
        }
    };
    if !bw.truncated.search((ts.len() + 1).saturating_mul(bounded::NESTED_STATEMENT)) {
        return f(&ts.iter().collect::<Vec<_>>());
    }
    let key = formula_key(ts);
    if !bw.visited.borrow_mut().docs.insert(key) {
        bw.settle(Bounded::cut(
            (),
            "a nested closure re-entered a document already being closed and was left unclosed",
        ));
        return f(&ts.iter().collect::<Vec<_>>());
    }
    // This document's own canonical identity salts the root identities the nested closure
    // mints ([`BwCtx::scope_salt`]). Nesting DEPTH alone does not tell two closures apart:
    // two sibling `log:conclusion` formulas of one outer document are closed at the same
    // depth, one after the other, and would otherwise number their rules into the same
    // names while both sets of derived facts reach the outer substitution.
    //
    let mut facts: Vec<[Term; 3]> = Vec::new();
    let mut rules: Vec<Rule> = Vec::new();
    let mut backward: Vec<Rule> = Vec::new();
    // The formula's own `@forAll` universals quantify its statements, rules included, so
    // the run reads them as that document's universals (GH #6754); the derivations get
    // them back named for their place in the result formula.
    let depth = bw.visited.borrow().docs.len();
    let lift = format!("{LIFTED_UNIVERSAL}{depth}.");
    // Freeze the parent's declarations throughout facts and rules. Ancestors
    // above the parent already have their own rigid names. Only this level's
    // prefix is undone when returning the result to the parent.
    let parent = if depth == 1 {
        serialize::UNIVERSAL_VAR.to_owned()
    } else {
        format!("{LIFTED_UNIVERSAL}{}.", depth - 1)
    };
    let rigid = format!("{ENCLOSING_UNIVERSAL}{depth}.");
    let supplied = format!("{ENCLOSING_UNIVERSAL}q{depth}.");
    let mut lifted = ts.to_vec();
    if let Term::Formula(written) = subject {
        for (p, t) in written.iter().flatten().zip(lifted.iter_mut().flatten()) {
            freeze_supplied(p, t, b, &supplied);
        }
    }
    rename_var_prefix(&mut lifted, &parent, &rigid);
    parser::own_universals_to(&mut lifted, &lift);
    for row in lifted {
        if let Some((p, c)) = implication_sides(&row) {
            let mut r = Rule {
                premise: p.to_vec(),
                conclusion: c.to_vec(),
            };
            parser::scope_rule(&mut r);
            rules.push(r);
            continue;
        }
        match &row {
            [Term::Formula(c), Term::Iri(i), Term::Formula(p)] if i == parser::LOG_IMPLIED_BY => {
                let mut r = Rule { premise: p.clone(), conclusion: c.clone() };
                parser::scope_rule(&mut r);
                backward.push(r);
            }
            _ => facts.push(row),
        }
    }
    // This document's own canonical identity salts the root identities the nested closure
    // mints ([`BwCtx::scope_salt`]). Nesting DEPTH alone does not tell two closures apart:
    // two sibling `log:conclusion` formulas of one outer document are closed at the same
    // depth, one after the other, and would otherwise number their rules into the same
    // names while both sets of derived facts reach the outer substitution.
    //
    // It is NOT `key` above. That one is `FxHasher` over `[[Term; 3]]::hash`, whose value
    // depends on the target's pointer width, which is exactly the dependence GH #6844
    // removes — it is fine for the cycle guard, which only has to agree with itself inside
    // one run, and wrong for anything a name is built from. The salt is
    // `serialize::formula_canonical_key`'s fold instead: explicit `u64` arithmetic over
    // `term_key`s, the same on `wasm32` as on a 64-bit target.
    //
    // It is REGISTERED ([`BwCtx::intern`], which refuses a fold a different identity
    // already holds and fails the run) exactly when this nested document has a `<=` rule,
    // and so can mint a name the registration has to keep apart from every other. With no
    // backward rule the closure renames nothing — its `BwCtx` is `unnamed()` and hands its
    // paths out unregistered — so registering the salt only spent the run's backward
    // identity allowance on a purely forward closure, and a run inside its own join-work
    // limit WAS refused for it: each nested closure gets a fresh join/round allowance, but
    // the salts accumulate run-wide against `bounded::proof_nodes`, so a deep CHAIN of
    // forward-only closures was refused with the backward proof-node cut in a document
    // that cannot mint a single name (`a_deep_forward_only_closure_chain_answers_at_a_
    // tight_limit`). The fold is the SAME either way, so what any name minted elsewhere in
    // the run is built from does not move.
    //
    // `_salt` puts the enclosing closure's salt back however this function leaves.
    let canon = serialize::formula_canonical_key(ts);
    let salt = if backward.is_empty() {
        serialize::fnv1a64(&canon)
    } else {
        let Some(salt) = bw.intern(canon) else {
            bw.visited.borrow_mut().docs.remove(&key);
            return f(&ts.iter().collect::<Vec<_>>());
        };
        salt
    };
    let _salt = ScopeSalt::swapped_in(&bw.visited, salt);
    let parsed =
        parser::Parsed { facts, rules, backward_rules: backward, base: bw.base.clone() };
    // Inherit the parent's import-cycle guard ([`VisitedDocs`]) so a `log:semantics` /
    // `log:content` document active up the stack is still recognised when its own closure
    // re-imports it through this nested run.
    // A negation cycle in a nested document is an error unless the top-level run opted in
    // to the legacy single-pass behaviour: an incomplete nested closure would read as
    // evidence of absence to a consumer that negates over it. The builtin cannot return
    // the error, so it is recorded on the context and fails the enclosing run.
    let cycles = match bw.cycles {
        NegationCycles::SinglePass => NegationCycles::SinglePass,
        _ => NegationCycles::Reject,
    };
    let escape = Escape::for_formula(ts);
    let closed = match run_closure_in(
        parsed,
        bw.resolver,
        Some(bw.visited.clone()),
        &bw.truncated,
        StepMode::None,
        cycles,
        None,
        &lift,
        &escape,
    ) {
        Ok(closed) => closed.read_further(&bw.truncated),
        Err(e) => {
            bw.nested_error
                .borrow_mut()
                .get_or_insert(format!("in a nested closure: {e}"));
            bw.visited.borrow_mut().docs.remove(&key);
            return f(&ts.iter().collect::<Vec<_>>());
        }
    };
    // Original statements (including the rule statements, which cwm keeps in
    // log:conclusion output) plus the derivations, each once. The derivations name the
    // formula's own universals for their place in the result formula again.
    bw.visited.borrow_mut().docs.remove(&key);
    let mut derived = closed.into_rows();
    parser::own_universals_from(&mut derived, &lift);
    rename_var_prefix(&mut derived, &rigid, &parent);
    rename_var_prefix(&mut derived, &supplied, "");
    // `closed.all` is a hash set: draining it yields the derivations in an order that
    // depends on the closure's insertion history and on the hasher's word size (native vs
    // `wasm32`). A formula is an ORDERED vector of rows to the engine, so that order is part
    // of the result term's identity — its `term_key`, and every `why()` string and
    // `sparq-prov` IRI built from it. Sort the derivations into `serialize::row_cmp` order,
    // one canonical total order on terms, so the result
    // formula is a function of the closure's CONTENTS (a set) and not of its traversal
    // (GH #6844). The original statements keep the subject formula's own order ahead of them.
    derived.sort_by(serialize::row_cmp);
    let mut seen: FxHashSet<&[Term; 3]> = ts.iter().collect();
    let mut all: Vec<&[Term; 3]> = ts.iter().collect();
    all.extend(derived.iter().filter(|f| seen.insert(f)));
    f(&all)
}

/// The lexical string of a literal term (for `string:` builtins).
fn lex(t: &Term) -> Option<&str> {
    match t {
        Term::Lit(v, _, _) => Some(v.as_str()),
        _ => None,
    }
}

/// RFC 3986 percent-encoding as `string:encodeForUri` computes it: every UTF-8 byte
/// outside the *unreserved* set (`ALPHA / DIGIT / "-" / "." / "_" / "~"`, RFC 3986
/// §2.3) becomes `%XX` with uppercase hex (§2.1's canonical form). This is XPath
/// `fn:encode-for-uri` / SPARQL `ENCODE_FOR_URI`, the strictest of the encoding
/// flavours — reserved delimiters (`/ ? # & = :` …) and spaces are all encoded, so
/// the result is safe to splice into ANY URI component and the encoding is
/// injective (no input can smuggle a delimiter past it).
///
/// Public (not just the builtin's engine room) so callers that must mint the same
/// IRIs OUTSIDE a reasoner run — e.g. `sparq-solid`'s session-side pair-principal
/// minting — share one definition instead of re-implementing it.
///
/// # Examples
///
/// ```
/// use sparq_reason::n3::encode_for_uri;
/// assert_eq!(encode_for_uri("AZaz09-._~"), "AZaz09-._~"); // unreserved: untouched
/// assert_eq!(encode_for_uri("a&b=c"), "a%26b%3Dc");       // delimiters: encoded
/// assert_eq!(encode_for_uri("café"), "caf%C3%A9");        // UTF-8 bytes, uppercase hex
/// ```
pub fn encode_for_uri(s: &str) -> String {
    const UNRESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(s, UNRESERVED).to_string()
}

/// A `math:` comparison operand placed in the XPath numeric type-promotion tower
/// (`op:numeric-equal` / `op:numeric-less-than` / `op:numeric-greater-than`, XPath
/// F&O §4.2 and Appendix B.1): `xsd:integer` (and its derived types) and `xsd:decimal`
/// keep their exact value, `xsd:float` and `xsd:double` their IEEE value (GH #6745).
#[derive(Clone, Copy, Debug)]
enum CmpNum<'a> {
    /// An integer or decimal, held as its validated `[+-]digits[.digits]` lexical form,
    /// so it compares exactly at any precision (no `i128` or `f64` bound).
    Exact(&'a str),
    /// An `xsd:float`.
    Float(f32),
    /// An `xsd:double` (or a double-shaped untyped lexical).
    Double(f64),
}

impl CmpNum<'_> {
    /// The value promoted to `xsd:double`: one correctly-rounded conversion of an exact
    /// value, an exact widening of a float.
    fn promote_double(self) -> Option<f64> {
        match self {
            CmpNum::Exact(lex) => lex.parse::<f64>().ok(), // no-match: ill-typed (validated in `cmp_num`)
            CmpNum::Float(f) => Some(f64::from(f)),
            CmpNum::Double(d) => Some(d),
        }
    }

    /// The value promoted to `xsd:float` (never reached with a double operand).
    fn promote_float(self) -> Option<f32> {
        match self {
            CmpNum::Exact(lex) => lex.parse::<f32>().ok(), // no-match: ill-typed (validated in `cmp_num`)
            CmpNum::Float(f) => Some(f),
            CmpNum::Double(_) => None,
        }
    }
}

/// The promoted value of a `math:` comparison operand, by its DATATYPE: an integer type
/// or `xsd:decimal` is exact, `xsd:float` / `xsd:double` are IEEE (with the XSD `INF` /
/// `-INF` / `NaN` spellings). A literal of any other datatype (a string) is coerced by its
/// lexical shape, as EYE does: an exponent or `INF` / `NaN` reads as a double, a plain
/// `[+-]digits[.digits]` numeral as an exact number. An ill-typed lexical form, or a
/// non-literal, is not numeric (`None`: the builtin does not match).
///
/// Whitespace: the XSD numeric datatypes have `whiteSpace=collapse`, so leading and
/// trailing XML whitespace (space, tab, CR, LF) of a TYPED numeric literal is collapsed
/// before validation (`" 3"^^xsd:integer` is 3; an internal space stays ill-typed). A
/// string operand is trimmed only when `trim_strings` is set — the bound-object value
/// check of a functional builtin (`(1 2) math:sum " 3"` holds); the six comparisons
/// leave it as written, so `" 3"` is not numeric there.
fn cmp_num(t: &Term, trim_strings: bool) -> Option<CmpNum<'_>> {
    use sparq_substrate::numeric::{parse_xsd_f32, parse_xsd_f64, split_decimal};
    let Term::Lit(v, dt, _) = t else { return None };
    // XSD whiteSpace=collapse for the numeric datatypes (leading/trailing XML whitespace).
    let collapsed = v.trim_matches([' ', '\t', '\r', '\n']);
    // An integer type (with its facets, e.g. `xsd:positiveInteger`) or `xsd:decimal`.
    if sparq_core::is_integer_datatype(dt) || dt == parser::XSD_DECIMAL {
        // no-match: ill-typed (not of its integer or decimal type)
        return sparq_core::numeric_literal_valid(collapsed, dt)
            .then_some(CmpNum::Exact(collapsed));
    }
    match dt.as_str() {
        parser::XSD_DOUBLE => parse_xsd_f64(collapsed).map(CmpNum::Double), // no-match: ill-typed (not a double)
        parser::XSD_FLOAT => parse_xsd_f32(collapsed).map(CmpNum::Float), // no-match: ill-typed (not a float)
        _ => {
            // A string is coerced as written, or trimmed as `numval` trims (bound object).
            let v = if trim_strings { v.trim() } else { v.as_str() };
            if !v.contains(['e', 'E']) && v.trim() == v && split_decimal(v).is_some() {
                Some(CmpNum::Exact(v))
            } else {
                parse_xsd_f64(v).map(CmpNum::Double) // no-match: ill-typed (not numeric)
            }
        }
    }
}

/// XPath `op:numeric-*` order of two promoted operands: integer/decimal pairs compare
/// exactly on their digits (any precision); otherwise both are promoted to the least
/// common type — `xsd:float` when neither is a double, else `xsd:double` — and compared
/// as IEEE-754. `None` is unordered (a `NaN` operand), so every comparison but
/// `math:notEqualTo` is false.
fn cmp_promoted(a: CmpNum, b: CmpNum) -> Option<std::cmp::Ordering> {
    use sparq_substrate::numeric::cmp_plain_decimal;
    match (a, b) {
        // not-a-cut: exact-on-digits
        (CmpNum::Exact(x), CmpNum::Exact(y)) => cmp_plain_decimal(x, y),
        // not-a-cut: defined-float (XPath promotes both operands to xsd:double)
        (CmpNum::Double(_), _) | (_, CmpNum::Double(_)) => {
            a.promote_double()?.partial_cmp(&b.promote_double()?)
        }
        // not-a-cut: defined-float (XPath promotes both operands to xsd:float)
        _ => a.promote_float()?.partial_cmp(&b.promote_float()?),
    }
}

/// EXACT numeric tower for the arithmetic `math:` builtins, matching EYE's
/// Prolog rational arithmetic on the cases the suites exercise: integers and
/// decimals compute exactly (scaled i128), doubles (an `e` exponent or
/// INF/NaN) in f64. Strings coerce by lexical shape — `("2.7" "2")
/// math:difference 0.7` must hold EXACTLY (f64 gives 0.700…0002).
///
/// # Seam-2 tower adoption (sq-pbz04.5.1, `research/rif-core-conformance-and-builtins.md` §2)
///
/// The exact add / subtract / multiply / negate / abs arithmetic and the
/// scale-alignment used by the comparison / max-min paths are now DELEGATED to
/// the SHARED `sparq_substrate::numeric::Dec` (the same exact fixed-point
/// `mant * 10^-scale` decimal the SPARQL engine's FILTER / BIND path uses), so
/// the N3 chainer and the engine can never diverge on exact-decimal arithmetic.
/// This enum stays the thin **EYE-compat adapter** over that shared core: the
/// three tiers are exactly EYE's (`Int` in `i128`, exact `Dec`, `f64`) and every
/// EYE-specific edge is preserved byte-for-byte — lexical-shape string coercion
/// ([`numval`]), the `numval_term` result rendering (whole-`f64` → `xsd:integer`,
/// `Dec` normalised via `dec_norm`), `math:remainder`'s divisor-sign integer
/// semantics, `math:integerQuotient`'s aligned-mantissa floor-division, the
/// `math:quotient` scale-34 exactness rule (non-terminating → `f64`, integer /
/// integer exact → `xsd:integer`), integer `math:exponentiation`, and the
/// `Int`-collapse rendering of `floor` / `ceiling`.
///
/// The **i128 ↔ i64 wrinkle** the seam names: the chainer's `Int` tier is `i128`
/// while substrate `Num::Int` is `i64`, so this adapter never carries a substrate
/// `Num::Int` — it converts each exact tier to a substrate `Dec` for the delegated
/// arithmetic (`Int(i)` → `Dec { mant: i, scale: 0 }`, exact for the full `i128`
/// range including `> i64::MAX`; overflow of the `Dec` mantissa falls back to
/// `f64` exactly as the pre-adoption `checked_*` path did). The substrate ops
/// used ([`sparq_substrate::numeric::Dec::checked_add`] / `checked_sub` /
/// `checked_mul` / `cmp`) are the SAME `i128` mantissa operations the private
/// tower had, so the closure is byte-identical (verified by the direct
/// old-vs-substrate differential in the tests below and the unchanged N3/EYE
/// differential + expressivity floors). The EYE-specific ops that the substrate
/// tower deliberately does NOT provide (quotient's scale-34 / type rule,
/// remainder, integer-quotient, exponentiation, floor/ceiling/rounded rendering)
/// keep their EYE algorithm here — reasoned non-adoption of those edges, so the
/// refactor stays behaviour-neutral rather than smuggling a behaviour change
/// through a shared method whose contract differs (e.g. `Dec::checked_div` rounds
/// at scale 18 and always yields a decimal, which EYE's `math:quotient` does not).
#[derive(Clone, Copy, Debug)]
enum NumVal {
    Int(i128),
    /// mantissa, scale: value = mantissa / 10^scale.
    Dec(i128, u32),
    F64(f64),
}

/// EYE-compat bridge to the shared exact-decimal core. The exact tiers (`Int` /
/// `Dec`) map to a substrate [`sparq_substrate::numeric::Dec`]; `F64` has no exact
/// image (returns `None`, so the caller stays on the `f64` fallback path exactly
/// as the private tower did). `Int(i128)` maps to `Dec { mant: i, scale: 0 }` for
/// the FULL `i128` range — this is the i128↔i64 wrinkle: substrate `Num::Int` is
/// `i64`, so an out-of-`i64`-range chainer integer is carried as a scale-0 `Dec`
/// (exact). [OPUS-4.8] sq-pbz04.5.1
#[inline]
fn numval_to_subdec(v: NumVal) -> Option<sparq_substrate::numeric::Dec> {
    match v {
        NumVal::Int(i) => Some(sparq_substrate::numeric::Dec { mant: i, scale: 0 }),
        NumVal::Dec(m, s) => Some(sparq_substrate::numeric::Dec { mant: m, scale: s }),
        NumVal::F64(_) => None,
    }
}

/// EYE `math:negation`, tier-preserving. The exact tiers negate the substrate
/// `Dec` mantissa via `i128::checked_neg` (so `i128::MIN` overflows → `None`, the
/// premise fails, exactly as the private tower did — the substrate `Num::neg`
/// would instead fall back to `Double`, a NON-neutral edge, so negation keeps its
/// EYE None-on-overflow semantics here). [OPUS-4.8] sq-pbz04.5.1
#[inline]
fn numval_negate(v: NumVal) -> Option<NumVal> {
    match v {
        NumVal::Int(i) => Some(NumVal::Int(i.checked_neg()?)), // not-a-cut: settled-by-caller
        NumVal::Dec(m, s) => Some(NumVal::Dec(m.checked_neg()?, s)), // not-a-cut: settled-by-caller
        NumVal::F64(x) => Some(NumVal::F64(-x)),
    }
}

/// EYE `math:absoluteValue`, tier-preserving (`i128::checked_abs`, so `i128::MIN`
/// overflows → `None`; symmetric to [`numval_negate`]). [OPUS-4.8] sq-pbz04.5.1
#[inline]
fn numval_abs(v: NumVal) -> Option<NumVal> {
    match v {
        NumVal::Int(i) => Some(NumVal::Int(i.checked_abs()?)), // not-a-cut: settled-by-caller
        NumVal::Dec(m, s) => Some(NumVal::Dec(m.checked_abs()?, s)), // not-a-cut: settled-by-caller
        NumVal::F64(x) => Some(NumVal::F64(x.abs())),
    }
}

/// The number that a literal is. An `xsd:double` or `xsd:float` is the IEEE value that its
/// text names, also when the text has no exponent; every other literal is read by its text
/// ([`written_number`]).
fn numval(t: &Term) -> Option<NumVal> {
    let Term::Lit(v, datatype, _) = t else { return None };
    match datatype.as_str() {
        // no-match: ill-typed (not a double or a float)
        parser::XSD_DOUBLE => sparq_core::parse_xsd_f64(v.trim()).map(NumVal::F64),
        parser::XSD_FLOAT => {
            let value = sparq_substrate::numeric::parse_xsd_f32(v.trim())?;
            Some(NumVal::F64(f64::from(value)))
        }
        _ => written_number(v),
    }
}

/// The number that the text `v` writes, whatever the literal's datatype.
fn written_number(v: &str) -> Option<NumVal> {
    let v = v.trim();
    // no-match: ill-typed (not numeric). The XSD spellings only: Rust's own parser also
    // reads words such as `nan` and `infinity`.
    let float = || sparq_core::parse_xsd_f64(v).map(NumVal::F64);
    if v.contains(['e', 'E']) {
        return float();
    }
    if let Some((int, frac)) = v.split_once('.') {
        // not-a-cut: settled-by-caller (past i128: f64 image; `numval_in` records the cut)
        if let Some(m) = joined_i128(int, frac) {
            return Some(NumVal::Dec(m, frac.len() as u32));
        }
        return float();
    }
    v.parse::<i128>()
        .ok() // not-a-cut: settled-by-caller (`numval_in` records the cut)
        .map(NumVal::Int)
        .or_else(float)
}

/// `int` and `frac` read as one `i128` numeral, as `format!("{int}{frac}").parse::<i128>()`
/// reads it, without building the joined text: an optional leading sign, then at least one
/// ASCII digit. `None` for any other text, or a value past `i128`.
fn joined_i128(int: &str, frac: &str) -> Option<i128> {
    let mut bytes = int.bytes().chain(frac.bytes()).peekable();
    let neg = match bytes.peek() {
        Some(b'-') => true,
        Some(b'+') => false,
        _ => return digits_i128(bytes, false),
    };
    bytes.next();
    digits_i128(bytes, neg)
}

/// The `i128` the ASCII digits `bytes` spell, negated with `neg` (accumulated toward the
/// sign, so `i128::MIN` reads); `None` for no digits, a non-digit, or a value past `i128`.
fn digits_i128(bytes: impl Iterator<Item = u8>, neg: bool) -> Option<i128> {
    let mut acc: Option<i128> = None;
    for b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        let d = i128::from(b - b'0');
        // not-a-cut: settled-by-caller (past i128: f64 image; `numval_in` records the cut)
        let up = acc.unwrap_or(0).checked_mul(10)?;
        // not-a-cut: settled-by-caller (past i128: f64 image; `numval_in` records the cut)
        acc = Some(if neg { up.checked_sub(d)? } else { up.checked_add(d)? });
    }
    acc
}

/// Whether a literal is an `xsd:double` or an `xsd:float` by its datatype.
fn is_ieee(t: &Term) -> bool {
    matches!(t, Term::Lit(_, datatype, _) if datatype == parser::XSD_DOUBLE || datatype == parser::XSD_FLOAT)
}

/// [`numval`] inside a builtin: an integer or decimal numeral whose exact value is past
/// the `i128` tower is read as its `f64` image, which is a cut (the exact value exists
/// but cannot be represented).
fn numval_in(t: &Term, pending: &bounded::Pending) -> Option<NumVal> {
    let v = numval(t)?;
    if let (NumVal::F64(_), Term::Lit(lex, _, _)) = (v, t) {
        if !is_ieee(t) {
            settle(pending, bounded::exact_numeral(lex.trim()));
        }
    }
    Some(v)
}

/// A number used as a whole `i64` exactly (`time:inSeconds` reverse mode): an integer,
/// a decimal with a zero fraction, or a whole double. A fraction or a value past `i64`
/// would lose precision, which is a cut ([`bounded::whole_i64`]).
fn numval_whole_i64(v: NumVal, pending: &bounded::Pending) -> Option<i64> {
    let whole = match v {
        NumVal::Int(i) => Some(i),
        NumVal::Dec(m, sc) => {
            let p = rep(pending, 10i128.checked_pow(sc))?;
            (m % p == 0).then(|| m / p)
        }
        NumVal::F64(f) => return settle(pending, bounded::whole_i64_of_f64(f)),
    };
    settle(pending, bounded::whole_i64(whole))
}

/// `string:format`'s `%f`: the value with 6 fraction digits, as C printf renders it.
/// An integer or decimal is rendered exactly from its digits (a longer fraction rounds
/// half to even); a double is the double's own value.
fn fixed6(v: NumVal, pending: &bounded::Pending) -> Option<String> {
    let (m, sc) = match v {
        NumVal::Int(i) => (i, 0),
        NumVal::Dec(m, sc) => (m, sc),
        // The double's own value (a numeral past i128 was a cut in `numval_in`).
        NumVal::F64(f) => return Some(format!("{f:.6}")),
    };
    if sc > 6 {
        let p = rep(pending, 10i128.checked_pow(sc - 6))?;
        let (q, r) = (m / p, m % p);
        let twice = r.unsigned_abs() * 2;
        let up = twice > p.unsigned_abs() || (twice == p.unsigned_abs() && q % 2 != 0);
        let q = if up { q + m.signum() } else { q };
        // The sign of a value that rounds to zero survives, as in printf (`-0.000000`).
        return Some(fixed_digits(m < 0, q.unsigned_abs(), 6));
    }
    let digits = fixed_digits(m < 0, m.unsigned_abs(), sc);
    Some(format!("{digits}{}", "0".repeat((6 - sc) as usize)))
}

/// `mag × 10^-scale` as `[-]int.frac` with exactly `scale` fraction digits (no point when
/// `scale` is 0).
fn fixed_digits(neg: bool, mag: u128, scale: u32) -> String {
    let scale = scale as usize;
    let mut d = mag.to_string();
    if d.len() <= scale {
        d = format!("{}{d}", "0".repeat(scale + 1 - d.len()));
    }
    let (int, frac) = d.split_at(d.len() - scale);
    let sign = if neg { "-" } else { "" };
    if scale == 0 {
        format!("{sign}{int}.")
    } else {
        format!("{sign}{int}.{frac}")
    }
}

/// The canonical value string of an integer or decimal numeral (`[+-]digits[.digits]`),
/// computed on the digits, so it is exact past `i128` too: leading zeros and a `+` sign
/// dropped, trailing fraction zeros dropped, a whole value written as an integer — the
/// same string the exact tower renders for a value it can hold. `None` for any other
/// lexical form.
pub(crate) fn big_numeral_canonical(lex: &str) -> Option<String> {
    let (sign, int, frac) = big_numeral_parts(lex)?;
    Some(if frac.is_empty() {
        format!("{sign}{int}")
    } else {
        format!("{sign}{int}.{frac}")
    })
}

/// The length of [`big_numeral_canonical`]'s string, computed without building it.
fn big_numeral_canonical_len(lex: &str) -> Option<usize> {
    let (sign, int, frac) = big_numeral_parts(lex)?;
    let frac = if frac.is_empty() { 0 } else { frac.len() + 1 };
    Some(sign.len() + int.len() + frac)
}

/// The sign, integer digits and fraction digits of [`big_numeral_canonical`]'s string,
/// borrowed from `lex`.
fn big_numeral_parts(lex: &str) -> Option<(&'static str, &str, &str)> {
    let lex = lex.trim();
    let (neg, body) = match lex.as_bytes().first()? {
        b'-' => (true, &lex[1..]),
        b'+' => (false, &lex[1..]),
        _ => (false, lex),
    };
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    if int.is_empty() && frac.is_empty()
        || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let int = int.trim_start_matches('0');
    let frac = frac.trim_end_matches('0');
    let int = if int.is_empty() { "0" } else { int };
    let zero = int == "0" && frac.is_empty();
    let sign = if neg && !zero { "-" } else { "" };
    Some((sign, int, frac))
}

impl NumVal {
    fn to_f64(self) -> f64 {
        match self {
            // The f64 image, for builtins defined over f64; exact callers use the tower.
            // not-a-cut: defined-float
            NumVal::Int(i) => i as f64,
            // not-a-cut: defined-float
            NumVal::Dec(m, s) => m as f64 / 10f64.powi(s as i32),
            NumVal::F64(f) => f,
        }
    }
    /// Both values as scale-aligned (mantissa, scale), when exact.
    fn aligned(a: NumVal, b: NumVal) -> Option<(i128, i128, u32)> {
        let part = |v: NumVal| match v {
            NumVal::Int(i) => Some((i, 0u32)),
            NumVal::Dec(m, s) => Some((m, s)),
            NumVal::F64(_) => None,
        };
        let ((ma, sa), (mb, sb)) = (part(a)?, part(b)?);
        let s = sa.max(sb);
        let up = |m: i128, from: u32| -> Option<i128> {
            m.checked_mul(10i128.checked_pow(s - from)?) // not-a-cut: settled-by-caller
        };
        Some((up(ma, sa)?, up(mb, sb)?, s))
    }
}

/// Drop trailing zero scale: Dec(700, 2) → Dec(7, 1); Dec(30, 1) → Dec(3, 0)
/// stays a Dec (decimal-typed inputs keep the decimal type, lexical `x.0`).
fn dec_norm(m: i128, s: u32) -> (i128, u32) {
    if m == 0 {
        // Every fraction zero drops (without one loop step per zero of a long scale).
        return (0, 0);
    }
    let (mut m, mut s) = (m, s);
    while s > 0 && m % 10 == 0 {
        m /= 10;
        s -= 1;
    }
    (m, s)
}

/// Render a NumVal as an N3 literal, EYE-style: Int → xsd:integer; Dec →
/// xsd:decimal with at least one fraction digit; F64 → integer when whole
/// (matching the old behavior), else decimal lexical.
fn numval_term(v: NumVal) -> Term {
    match v {
        NumVal::Int(i) => {
            Term::Lit(i.to_string(), "http://www.w3.org/2001/XMLSchema#integer".into(), None)
        }
        NumVal::Dec(m, s) => {
            let (m, s) = dec_norm(m, s);
            let neg = m < 0;
            let digits = m.unsigned_abs().to_string();
            let s = s as usize;
            let (int, frac) = if digits.len() > s {
                (digits[..digits.len() - s].to_string(), digits[digits.len() - s..].to_string())
            } else {
                ("0".to_string(), format!("{:0>width$}", digits, width = s))
            };
            let frac = if frac.is_empty() { "0".to_string() } else { frac };
            Term::Lit(
                format!("{}{int}.{frac}", if neg { "-" } else { "" }),
                "http://www.w3.org/2001/XMLSchema#decimal".into(),
                None,
            )
        }
        NumVal::F64(f) => number_term(f),
    }
}

/// A numeric builtin result before its literal is rendered: a value [`numval_term`]
/// renders, or an `f64` [`double_term`] renders. Its size comes from the value (digit
/// count, scale, sign, exponent), so the result is checked against `max_term_bytes`
/// before its lexical form is built (GH #6901).
#[derive(Clone, Copy, Debug)]
enum Numeral {
    Num(NumVal),
    Double(f64),
}

impl Numeral {
    /// A count (a list or string length) as an `xsd:integer`.
    fn count(n: usize) -> Numeral {
        Numeral::Num(NumVal::Int(n as i128))
    }

    /// The datatype IRI of the rendered literal.
    fn datatype(self) -> &'static str {
        match self {
            Numeral::Num(NumVal::Int(_)) => parser::XSD_INTEGER,
            Numeral::Num(NumVal::Dec(..)) => parser::XSD_DECIMAL,
            Numeral::Num(NumVal::F64(f)) if number_is_whole(f) => parser::XSD_INTEGER,
            Numeral::Num(NumVal::F64(_)) => parser::XSD_DECIMAL,
            Numeral::Double(_) => parser::XSD_DOUBLE,
        }
    }

    /// The length of the rendered lexical form, computed without rendering it.
    fn lex_len(self) -> usize {
        match self {
            Numeral::Num(NumVal::Int(i)) => int_lex_len(i),
            Numeral::Num(NumVal::Dec(m, s)) => dec_lex_len(m, s),
            Numeral::Num(NumVal::F64(f)) => number_lex_len(f),
            Numeral::Double(f) => double_lex_len(f),
        }
    }

    /// A cheap upper bound on [`Numeral::lex_len`]: exact for an integer; for a decimal,
    /// the length before trailing fraction zeros are dropped; for an `f64`, the most any
    /// `f64` prints as ([`NUMERAL_TEXT_BYTES`]).
    fn lex_bound(self) -> usize {
        match self {
            Numeral::Num(NumVal::Int(i)) => int_lex_len(i),
            Numeral::Num(NumVal::Dec(m, s)) => digit_count(m.unsigned_abs())
                .max((s as usize).saturating_add(1))
                .saturating_add(3),
            Numeral::Num(NumVal::F64(_)) | Numeral::Double(_) => NUMERAL_TEXT_BYTES,
        }
    }

    /// The [`bounded::term_bytes`] of [`Numeral::term`], computed without building it.
    fn term_bytes(self) -> usize {
        bounded::TERM_NODE_BYTES
            .saturating_add(self.lex_len())
            .saturating_add(self.datatype().len())
    }

    /// A cheap upper bound on [`Numeral::term_bytes`] (every numeric datatype IRI is at
    /// most as long as `xsd:decimal`'s).
    fn term_bound(self) -> usize {
        bounded::TERM_NODE_BYTES
            .saturating_add(self.lex_bound())
            .saturating_add(parser::XSD_DECIMAL.len())
    }

    /// The literal.
    fn term(self) -> Term {
        match self {
            Numeral::Num(v) => numval_term(v),
            Numeral::Double(f) => double_term(f),
        }
    }
}

/// A numeric result of builtin `f`, sized from its value against the run's
/// `max_term_bytes` before its literal is rendered (GH #6901): `None` when it is refused
/// (a cut, and the run's refusal).
fn numeric_result(run: &Truncation, cuts: &impl bounded::Sink, f: Func, n: Numeral) -> Option<Term> {
    (!refused_term(run, cuts, Derived::Result(f), n.term_bound(), || n.term_bytes())).then(|| n.term())
}

/// The number of decimal digits of `u` (`0` has one).
fn digit_count(u: u128) -> usize {
    if u == 0 {
        1
    } else {
        u.ilog10() as usize + 1
    }
}

/// The length of `i.to_string()`.
fn int_lex_len(i: i128) -> usize {
    usize::from(i < 0) + digit_count(i.unsigned_abs())
}

/// The length of [`numval_term`]'s `xsd:decimal` lexical form of `m / 10^s`: trailing
/// fraction zeros dropped, at least one fraction digit, and `0` for an empty integer part.
fn dec_lex_len(m: i128, s: u32) -> usize {
    let (m, s) = dec_norm(m, s);
    let (digits, s) = (digit_count(m.unsigned_abs()), s as usize);
    let body = if digits > s {
        // `int.frac`, or `int.0` when there is no fraction.
        (digits - s).saturating_add(1).saturating_add(s.max(1))
    } else {
        // `0.` then the digits, zero-padded to `s`.
        s.saturating_add(2)
    };
    usize::from(m < 0).saturating_add(body)
}

/// Whether [`number_term`] renders `v` as an `xsd:integer` (whole, below 2^53).
fn number_is_whole(v: f64) -> bool {
    v.fract() == 0.0 && v.abs() < 9.007e15
}

/// The length of [`number_term`]'s lexical form of `v`.
fn number_lex_len(v: f64) -> usize {
    if number_is_whole(v) {
        // not-a-cut: exact-cast (whole, below 2^53)
        lex_len_of(format_args!("{}", v as i64)).len
    } else {
        lex_len_of(format_args!("{v}")).len
    }
}

/// The length of [`double_term`]'s lexical form of `v`.
fn double_lex_len(v: f64) -> usize {
    if v.is_nan() || v == f64::INFINITY {
        3
    } else if v == f64::NEG_INFINITY {
        4
    } else {
        // `{:e}`, with `.0` added to a mantissa that has no fraction digit.
        let n = lex_len_of(format_args!("{v:e}"));
        if n.dot {
            n.len
        } else {
            n.len + 2
        }
    }
}

/// Counts the bytes a formatter writes, without keeping them, and whether one was `.`.
#[derive(Default)]
struct LexLen {
    len: usize,
    dot: bool,
}

impl std::fmt::Write for LexLen {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.len = self.len.saturating_add(s.len());
        self.dot |= s.contains('.');
        Ok(())
    }
}

/// What `args` formats to, counted ([`LexLen`]).
fn lex_len_of(args: std::fmt::Arguments<'_>) -> LexLen {
    let mut n = LexLen::default();
    // Writing to a counter cannot fail.
    let _ = std::fmt::Write::write_fmt(&mut n, args);
    n
}

registry_enum! {
    /// Functional `math:`/`string:`/`list:`/`time:` builtins: the subject is a `( … )` list (or a
    /// single value for the unary ops), and the object is computed.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Func {
        // list-arg
        Sum,
        Difference,
        Product,
        Quotient,
        Remainder,       // math:remainder (a mod b)
        IntegerQuotient, // math:integerQuotient (floor(a/b))
        Max,
        Min,
        Exponentiation,
        Logarithm,   // (x base) math:logarithm log_base(x) — EYE: log(U)/log(V)
        Atan2,       // (x y) math:atan2 — EYE's eye.pl computes atan(x/y), NOT C atan2; we match
        MemberCount, // math:memberCount — list length, or distinct triple count of a formula
        Concat,      // string:concatenation
        Format,      // string:format — ( fmt args… ); %s/%d/%f/%% subset, else premise fails
        Scrape,      // string:scrape — ( str regex ); the FIRST capture group of the first match
        Length,      // list:length
        StrLength,   // string:length (Unicode scalar count)
        Replace,     // string:replace (regex): ( str pattern replacement ) string:replace ?out
        First,       // list:first
        Last,        // list:last
        Append,      // list:append — ( list… ) list:append ?out (first-class list result)
        Remove,      // list:remove — ( list item ) list:remove ?out
        Conjunction, // log:conjunction — merge a list of formulae into one formula
        Dtlit,       // log:dtlit — ( "lex" xsd:dt ) ↔ "lex"^^xsd:dt (both directions)
        LogConclusion, // log:conclusion — a formula's forward closure, as a formula
        ParsedAsN3,    // log:parsedAsN3 — an N3 source string, parsed to a formula
        Langlit,       // log:langlit — ( "lex" "lang" ) → "lex"@lang
        Semantics,     // log:semantics — a document IRI's parsed formula (needs a Resolver)
        Content,       // log:content — a document IRI's source text (needs a Resolver)
        // single-value-arg (string case mapping, Unicode-aware)
        LowerCase,    // string:lowerCase
        UpperCase,    // string:upperCase
        EncodeForUri, // string:encodeForUri — RFC 3986 percent-encoding (see [`encode_for_uri`])
        EncodeForUriCwm, // string:encodeForURI — cwm's URI quoting (keeps #'()~, encodes /)
        EncodeForFragId, // string:encodeForFragID — cwm's fragment quoting (keeps /, encodes #'()~)
        // single-value-arg (unary math)
        Negation,
        AbsoluteValue,
        Rounded,
        Floor,
        Ceiling,
        // single-value-arg trig/hyperbolic (forward direction only; see module doc)
        Sin,
        Cos,
        Tan,
        Asin,
        Acos,
        Atan,
        Sinh,
        Cosh,
        Tanh,
        Asinh,
        Acosh,
        Atanh,
        Degrees, // radians → degrees (x·180/π), matching eye.pl
        Radians, // degrees → radians (x·π/180)
        // single-value-arg (time: components of an xsd:dateTime)
        Year,
        Month,
        Day,
        Hours,
        Minutes,
        Seconds,
        DayOfWeek, // time:dayOfWeek — 0=Sunday … 6=Saturday (cwm)
        TimeZone,  // time:timeZone — the explicit ±hh:mm offset (absent for Z/none)
        InSeconds, // time:inSeconds — epoch seconds (bidirectional, cwm t1)
    }
}

fn functional_builtin(p: &Term) -> Option<Func> {
    let Term::Iri(i) = p else { return None };
    if let Some(f) = i.strip_prefix(MATH) {
        return Some(match f {
            "sum" => Func::Sum,
            "difference" => Func::Difference,
            "product" => Func::Product,
            "quotient" => Func::Quotient,
            "remainder" => Func::Remainder,
            "integerQuotient" => Func::IntegerQuotient,
            "max" => Func::Max,
            "min" => Func::Min,
            "exponentiation" => Func::Exponentiation,
            "logarithm" => Func::Logarithm,
            "atan2" => Func::Atan2,
            "memberCount" => Func::MemberCount,
            "negation" => Func::Negation,
            "absoluteValue" => Func::AbsoluteValue,
            "rounded" => Func::Rounded,
            "floor" => Func::Floor,
            "ceiling" => Func::Ceiling,
            "sin" => Func::Sin,
            "cos" => Func::Cos,
            "tan" => Func::Tan,
            "asin" => Func::Asin,
            "acos" => Func::Acos,
            "atan" => Func::Atan,
            "sinh" => Func::Sinh,
            "cosh" => Func::Cosh,
            "tanh" => Func::Tanh,
            "asinh" => Func::Asinh,
            "acosh" => Func::Acosh,
            "atanh" => Func::Atanh,
            "degrees" => Func::Degrees,
            "radians" => Func::Radians,
            _ => return None,
        });
    }
    if let Some(f) = i.strip_prefix(TIME) {
        return Some(match f {
            "year" => Func::Year,
            "month" => Func::Month,
            "day" => Func::Day,
            // cwm uses the singular forms; EYE the plural — accept both.
            "hour" | "hours" => Func::Hours,
            "minute" | "minutes" => Func::Minutes,
            "second" | "seconds" => Func::Seconds,
            "dayOfWeek" => Func::DayOfWeek,
            "timeZone" => Func::TimeZone,
            "inSeconds" => Func::InSeconds,
            _ => return None,
        });
    }
    if let Some(f) = i.strip_prefix(LOG) {
        return match f {
            "conjunction" => Some(Func::Conjunction),
            "dtlit" => Some(Func::Dtlit),
            "conclusion" => Some(Func::LogConclusion),
            "parsedAsN3" => Some(Func::ParsedAsN3),
            "langlit" => Some(Func::Langlit),
            "semantics" => Some(Func::Semantics),
            "content" => Some(Func::Content),
            _ => None,
        };
    }
    match (i.strip_prefix(STRING), i.strip_prefix(LIST)) {
        (Some("concatenation"), _) => Some(Func::Concat),
        (Some("format"), _) => Some(Func::Format),
        (Some("scrape"), _) => Some(Func::Scrape),
        (Some("length"), _) => Some(Func::StrLength),
        (Some("replace"), _) => Some(Func::Replace),
        (Some("lowerCase"), _) => Some(Func::LowerCase),
        (Some("upperCase"), _) => Some(Func::UpperCase),
        (Some("encodeForUri"), _) => Some(Func::EncodeForUri),
        (Some("encodeForURI"), _) => Some(Func::EncodeForUriCwm),
        (Some("encodeForFragID"), _) => Some(Func::EncodeForFragId),
        (_, Some("length")) => Some(Func::Length),
        (_, Some("first")) => Some(Func::First),
        (_, Some("last")) => Some(Func::Last),
        (_, Some("append")) => Some(Func::Append),
        (_, Some("remove")) => Some(Func::Remove),
        _ => None,
    }
}

/// Text a numeric argument may print as in `string:concatenation` / `string:format`, past
/// its lexical form's length: an `f64` in plain decimal notation takes at most about 330
/// bytes (`1e308`, or the smallest subnormal), an `i128` 40.
const NUMERAL_TEXT_BYTES: usize = 400;

/// The datatype of a language-tagged literal.
const RDF_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";

/// The formula a builtin parses N3 text into (`log:parsedAsN3`, `log:semantics`), sized
/// before it is kept: `None` when the text is not N3 (a no-match; a parser limit is a
/// cut) or when the formula is past the run's term-size limit (a cut, and the run
/// refused). The parser charges what it keeps against the limit before allocating it
/// ([`bounded::parse_n3_term`]), so an expanding parse stops early. Once re-encoded, the
/// formula is sized again at the size it will have with its blanks standardized apart
/// (the parsed statements plus the growth of every blank label), before the run's
/// runtime-document table ([`BwCtx::runtime_formula`]) rewrites any label.
fn parsed_formula(
    f: Func,
    src: &str,
    base: &str,
    bw: &BwCtx,
    pending: &bounded::Pending,
) -> Option<Term> {
    let parse = || {
        // no-match: ill-typed (not N3 text; `parse_n3_term` already recorded a parser limit
        // or the term-size refusal as a cut)
        let parsed = bounded::parse_n3_term(src, base, &bw.truncated, pending)?;
        Some(reencode_statements(parsed))
    };
    let admit = |bytes| !refused_term(&bw.truncated, pending, Derived::Result(f), bytes, || bytes);
    let statements = bw.runtime_formula(src, base, parse, admit, pending)?;
    Some(Term::Formula(statements))
}

/// What a term-size refusal names ([`bounded::derived_term`]).
enum Derived {
    /// The result of a functional builtin.
    Result(Func),
    /// The argument list a functional builtin is evaluated over.
    Arguments(Func),
    /// The list `log:collectAllIn` collects.
    Collected,
    /// The term a list generator binds (`list:member`, `list:in`, `list:iterate`).
    Generated(ListGen),
    /// The term `log:uri` binds.
    Uri,
}

impl std::fmt::Display for Derived {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Derived::Result(b) => write!(f, "the result of the builtin {b:?}"),
            Derived::Arguments(b) => write!(f, "the argument list of the builtin {b:?}"),
            Derived::Collected => write!(f, "the list log:collectAllIn collects"),
            Derived::Generated(g) => write!(f, "the result of the builtin {g:?}"),
            Derived::Uri => write!(f, "the result of the builtin LogUri"),
        }
    }
}

/// The ONE term-size checkpoint of the text engine (GH #6771), over
/// [`bounded::derived_term`]: `true` when the term is refused, its cut recorded on `cuts`
/// and the run refused, which fails every closure of the run ([`Truncation::refusal`]).
fn refused_term(
    run: &Truncation,
    cuts: &impl bounded::Sink,
    what: Derived,
    bound: usize,
    exact: impl FnOnce() -> usize,
) -> bool {
    settle(cuts, bounded::derived_term(run, &what, bound, exact))
}

/// Whether the term `log:uri` binds, built from the borrowed `text`, is refused for its
/// size: with `to_literal`, an IRI's text as an `xsd:string` literal (forward); without,
/// the IRI a string names (reverse). Shared by the text engine, the compiled evaluator
/// and the incremental counting engine.
pub(crate) fn uri_refused(
    run: &Truncation,
    cuts: &impl bounded::Sink,
    text: &str,
    to_literal: bool,
) -> bool {
    let bytes = if to_literal {
        bounded::string_term_bytes(text.len())
    } else {
        bounded::TERM_NODE_BYTES.saturating_add(text.len())
    };
    refused_term(run, cuts, Derived::Uri, bytes, || bytes)
}

/// The string builtins the incremental counting engine behind
/// [`MaterializedN3Graph`](crate::MaterializedN3Graph) evaluates itself (GH #6854).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CountedFunc {
    Concat,
    Scrape,
    EncodeForUri,
}

/// Whether the result of `f` over `args` (its argument list as substituted, or the one
/// subject of a unary builtin) is refused for its size: the text engine's own result
/// checkpoint ([`output_bytes`], a cheap bound and only past the limit the exact size),
/// run before the result is built. The cut and the run's refusal are recorded on `run`.
pub(crate) fn counted_result_refused(run: &Truncation, f: CountedFunc, args: &[Term]) -> bool {
    let f = match f {
        CountedFunc::Concat => Func::Concat,
        CountedFunc::Scrape => Func::Scrape,
        CountedFunc::EncodeForUri => Func::EncodeForUri,
    };
    // These builtins never read the store (only the list builtins walk a data list).
    let facts = FactIndex::default();
    let pending = bounded::Pending::default();
    let refused = refused_term(
        run,
        &pending,
        Derived::Result(f),
        output_bytes(f, args, &facts, (run, &pending), false),
        || output_bytes(f, args, &facts, (run, &pending), true),
    );
    settle(run, pending.finish(refused))
}

/// The [`bounded::term_bytes`] of the literal `true` that `log:conjunction` returns for the
/// empty formula.
fn conjunction_true_bytes() -> usize {
    bounded::TERM_NODE_BYTES + "true".len() + parser::XSD_BOOLEAN.len()
}

/// The [`bounded::term_bytes`] of the list builtin `args` member `a` stands for: a
/// first-class list, or the members of an rdf:first/rest data list walked from the store.
fn list_member_bytes(
    a: &Term,
    facts: &FactIndex,
    (run, pending): (&Truncation, &bounded::Pending),
) -> usize {
    let sum = |it: &mut dyn Iterator<Item = &Term>| {
        it.map(bounded::term_bytes).fold(0usize, usize::saturating_add)
    };
    match a {
        Term::List(ms) => sum(&mut ms.iter()),
        other => settle(pending, fact_list_refs(other, facts, run)).map_or(0, |ms| sum(&mut ms.into_iter())),
    }
}

/// The members of `list` (first-class, or a data list walked from the store) that are not
/// `item`; `None` when it is no list.
fn list_without<'a>(
    list: &'a Term,
    item: &Term,
    facts: &'a FactIndex,
    (run, pending): (&Truncation, &bounded::Pending),
) -> Option<Vec<&'a Term>> {
    let mut members: Vec<&Term> = match list {
        Term::List(ms) => ms.iter().collect(),
        other => settle(pending, fact_list_refs(other, facts, run))?,
    };
    members.retain(|m| *m != item);
    Some(members)
}

/// A sink for the text a string builtin writes: the string itself, or (to size the
/// result without building it) a byte count.
trait TextOut {
    fn put(&mut self, s: &str);
}

impl TextOut for String {
    fn put(&mut self, s: &str) {
        self.push_str(s);
    }
}

/// Counts the bytes a string builtin would write.
#[derive(Default)]
struct TextBytes(usize);

impl TextOut for TextBytes {
    fn put(&mut self, s: &str) {
        self.0 = self.0.saturating_add(s.len());
    }
}

/// Splits the lexical form of a date or a dateTime into what comes before its time zone and
/// the time zone: `Z`, `±hh:mm`, or nothing. The `-` in a date is followed by more than
/// `hh:mm` or by less, so that the last six characters decide. An offset that XSD doesn't
/// have, such as `+15:00` or `+ab:cd`, is no time zone.
fn split_time_zone(s: &str) -> (&str, &str) {
    let offset = match s.as_bytes().last_chunk::<6>() {
        Some(&[b'+' | b'-', h1, h2, b':', m1, m2]) => {
            matches!((h1, h2, m1, m2), (b'0', b'0'..=b'9', b'0'..=b'5', b'0'..=b'9'))
                || matches!((h1, h2, m1, m2), (b'1', b'0'..=b'3', b'0'..=b'5', b'0'..=b'9'))
                || [h1, h2, m1, m2] == *b"1400"
        }
        _ => false,
    };
    let zone = if s.ends_with('Z') {
        1
    } else if offset {
        6
    } else {
        0
    };
    s.split_at(s.len() - zone)
}

/// `time:timeZone`'s result: the explicit numeric offset of a date or a dateTime (`Z` or no
/// offset yields nothing, as in cwm), borrowed from the lexical form.
fn time_zone_offset(s: &str) -> Option<&str> {
    Some(split_time_zone(s).1).filter(|zone| zone.len() == 6)
}

/// The size of the term builtin `f` derives from `args`: with `exact`, its
/// [`bounded::term_bytes`], computed without building it; without, a cheap upper bound on
/// it from the input sizes. Every functional builtin has an entry (the match is
/// exhaustive). 0 for a builtin sized where it builds its result: `log:dtlit`,
/// `log:conclusion`, `log:content`, `log:parsedAsN3` / `log:semantics`, and every numeric
/// result, which is sized from its computed value before its literal is rendered
/// ([`numeric_result`], GH #6901).
fn output_bytes(
    f: Func,
    args: &[Term],
    facts: &FactIndex,
    (run, pending): (&Truncation, &bounded::Pending),
    exact: bool,
) -> usize {
    use bounded::{string_term_bytes, term_bytes, TERM_NODE_BYTES};
    let sum = |it: &mut dyn Iterator<Item = usize>| it.fold(0usize, usize::saturating_add);
    let lex0 = || args.first().and_then(lex).unwrap_or("");
    match f {
        Func::Concat if exact => string_term_bytes(sum(&mut args.iter().map(|a| concat_piece_len(a).unwrap_or(0)))),
        Func::Concat => string_term_bytes(sum(&mut args.iter().map(|a| match a {
            Term::Lit(v, dt, _) => concat_piece_bound(v, Some(dt)),
            Term::Iri(v) => concat_piece_bound(v, None),
            _ => 0,
        }))),
        Func::Format if exact => {
            let mut out = TextBytes::default();
            format_text(args, pending, &mut out).map_or(0, |()| string_term_bytes(out.0))
        }
        // `%d` / `%f` print any member read as a number, whatever its datatype.
        Func::Format => string_term_bytes(sum(&mut args.iter().map(|a| {
            lex(a).map_or(0, str::len).saturating_add(NUMERAL_TEXT_BYTES)
        }))),
        Func::Replace => match args {
            [Term::Lit(s, _, _), Term::Lit(pattern, _, _), Term::Lit(r, _, _)] if exact => {
                // A pattern that does not compile is the builtin's own cut.
                settle(pending, bounded::regex(pattern, s, run))
                    .filter(|re| bounded::regex_replacements(re, s, run))
                    .map_or(0, |re| string_term_bytes(replace_bytes(&re, s, r)))
            }
            // Every match (at most one per position, plus one) is replaced by the
            // replacement's text, and every `$` reference in it expands to text inside a
            // match; matches do not overlap, so each reference adds at most the input.
            [Term::Lit(s, _, _), _, Term::Lit(r, _, _)] => {
                let refs = r.bytes().filter(|&c| c == b'$').count();
                let per_match = s.len().saturating_add(1).saturating_mul(r.len());
                string_term_bytes(
                    s.len()
                        .saturating_add(per_match)
                        .saturating_add(refs.saturating_mul(s.len())),
                )
            }
            _ => 0,
        },
        // Unicode case mapping and %XX-encoding at most triple the bytes.
        Func::LowerCase | Func::UpperCase | Func::EncodeForUri | Func::EncodeForUriCwm
        | Func::EncodeForFragId
            if !exact =>
        {
            string_term_bytes(lex0().len().saturating_mul(3))
        }
        Func::LowerCase => {
            string_term_bytes(sum(&mut lex0().chars().flat_map(char::to_lowercase).map(char::len_utf8)))
        }
        Func::UpperCase => {
            string_term_bytes(sum(&mut lex0().chars().flat_map(char::to_uppercase).map(char::len_utf8)))
        }
        Func::EncodeForUri => string_term_bytes(encode_for_uri_len(lex0())),
        Func::EncodeForUriCwm | Func::EncodeForFragId => {
            let keep_extra = cwm_uri_keeps(f);
            string_term_bytes(sum(&mut lex0().bytes().map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-') || keep_extra.contains(&c) {
                    1
                } else {
                    3
                }
            })))
        }
        // A merge of its members' lists (first-class, or data lists walked from the store).
        Func::Append => sum(&mut args.iter().map(|a| list_member_bytes(a, facts, (run, pending))))
            .saturating_add(TERM_NODE_BYTES),
        // At most the list it is given.
        Func::Remove => match args {
            [list, _] if !exact => {
                list_member_bytes(list, facts, (run, pending)).saturating_add(TERM_NODE_BYTES)
            }
            [list, item] => list_without(list, item, facts, (run, pending))
                .map_or(0, |kept| sum(&mut kept.iter().map(|m| term_bytes(m))).saturating_add(TERM_NODE_BYTES)),
            _ => 0,
        },
        // The distinct triples of its member formulae, or the literal `true` when there are
        // none (the empty formula).
        Func::Conjunction if exact => {
            let mut seen: FxHashSet<&[Term; 3]> = FxHashSet::default();
            let distinct: Vec<&[Term; 3]> = args
                .iter()
                .filter_map(|a| match a {
                    Term::Formula(ts) => Some(ts),
                    _ => None,
                })
                .flatten()
                .filter(|t| seen.insert(t))
                .collect();
            if distinct.is_empty() {
                conjunction_true_bytes()
            } else {
                sum(&mut distinct.into_iter().flatten().map(term_bytes)).saturating_add(TERM_NODE_BYTES)
            }
        }
        // A merged formula is at most its members together; with no triples it is `true`.
        Func::Conjunction => sum(&mut args.iter().map(term_bytes)).max(conjunction_true_bytes()),
        Func::Langlit => match args {
            [Term::Lit(lex, _, _), Term::Lit(lang, _, _)] => TERM_NODE_BYTES
                .saturating_add(lex.len())
                .saturating_add(RDF_LANG_STRING.len())
                .saturating_add(lang.len()),
            _ => 0,
        },
        // Sized where they are built: `log:dtlit` before its own early return,
        // `log:conclusion` from the borrowed closure, the parsed formula once parsed, and
        // `log:content`'s literal once the resolver has supplied its text.
        Func::Dtlit | Func::LogConclusion | Func::ParsedAsN3 | Func::Semantics | Func::Content => 0,
        // A member of the argument list, copied.
        Func::First => args.first().map_or(0, term_bytes),
        Func::Last => args.last().map_or(0, term_bytes),
        // The first capture group of the first match: at most the input; exactly, the
        // capture (the regex is compiled, and run, without building the result).
        Func::Scrape => match args {
            [Term::Lit(s, _, _), Term::Lit(pattern, _, _)] if exact => settle(pending, bounded::regex(pattern, s, run))
                .and_then(|re| re.captures(s).and_then(|c| c.get(1)).map(|m| m.len()))
                .map_or(0, string_term_bytes),
            _ => string_term_bytes(lex0().len()),
        },
        // The time zone offset: at most the input; exactly, the borrowed offset.
        // Six characters at most.
        Func::TimeZone => time_zone_offset(lex0()).map_or(0, |o| string_term_bytes(o.len())),
        // A number, a count or a date part: sized from its value once computed, before its
        // literal is rendered ([`numeric_result`]).
        Func::Length
        | Func::StrLength
        | Func::MemberCount
        | Func::Sum
        | Func::Difference
        | Func::Product
        | Func::Quotient
        | Func::Remainder
        | Func::IntegerQuotient
        | Func::Max
        | Func::Min
        | Func::Exponentiation
        | Func::Logarithm
        | Func::Atan2
        | Func::Negation
        | Func::AbsoluteValue
        | Func::Rounded
        | Func::Floor
        | Func::Ceiling
        | Func::Sin
        | Func::Cos
        | Func::Tan
        | Func::Asin
        | Func::Acos
        | Func::Atan
        | Func::Sinh
        | Func::Cosh
        | Func::Tanh
        | Func::Asinh
        | Func::Acosh
        | Func::Atanh
        | Func::Degrees
        | Func::Radians
        | Func::Year
        | Func::Month
        | Func::Day
        | Func::Hours
        | Func::Minutes
        | Func::Seconds
        | Func::DayOfWeek
        | Func::InSeconds => 0,
    }
}

/// The bytes `regex`'s `replace_all(s, r)` writes, counted without building the output
/// or any expansion: each match is replaced by `r`'s literal text plus the captures it
/// names, under the regex crate's replacement syntax (`$$` is `$`; `$name` / `${name}` a
/// group by index or name, empty if it did not participate; a `$` that starts no
/// reference is literal).
fn replace_bytes<'r>(re: &regex::Regex, s: &str, r: &'r str) -> usize {
    enum Piece<'r> {
        Text(usize),
        Index(usize),
        Name(&'r str),
    }
    let valid = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // A reference by number, else by name.
    let reference = |name: &'r str| name.parse::<usize>().map_or(Piece::Name(name), Piece::Index);
    let mut pieces = Vec::new();
    let mut rest = r;
    while let Some(i) = rest.find('$') {
        pieces.push(Piece::Text(i));
        let after = &rest[i + 1..];
        if let Some(tail) = after.strip_prefix('$') {
            pieces.push(Piece::Text(1));
            rest = tail;
        } else if let Some(braced) = after.strip_prefix('{') {
            match braced.find('}') {
                Some(end) => {
                    pieces.push(reference(&braced[..end]));
                    rest = &braced[end + 1..];
                }
                None => {
                    pieces.push(Piece::Text(1));
                    rest = after;
                }
            }
        } else {
            let end = after.bytes().position(|c| !valid(c)).unwrap_or(after.len());
            if end == 0 {
                pieces.push(Piece::Text(1));
            } else {
                pieces.push(reference(&after[..end]));
            }
            rest = &after[end..];
        }
    }
    pieces.push(Piece::Text(rest.len()));
    let mut out = s.len();
    for caps in re.captures_iter(s) {
        let matched = caps.get(0).map_or(0, |m| m.len());
        let replaced = pieces
            .iter()
            .map(|p| match p {
                Piece::Text(n) => *n,
                Piece::Index(i) => caps.get(*i).map_or(0, |m| m.len()),
                Piece::Name(n) => caps.name(n).map_or(0, |m| m.len()),
            })
            .fold(0usize, usize::saturating_add);
        out = out.saturating_sub(matched).saturating_add(replaced);
    }
    out
}

/// ( fmt args… ) string:format: the honest %s/%d/%f/%% subset, written to `out`; `None`
/// for any other directive or an argument-count mismatch (which EYE throws on).
fn format_text(args: &[Term], pending: &bounded::Pending, out: &mut impl TextOut) -> Option<()> {
    let fmt = lex(args.first()?)?;
    let mut argi = 1;
    let mut chars = fmt.chars();
    let mut buf = [0u8; 4];
    while let Some(c) = chars.next() {
        if c != '%' {
            out.put(c.encode_utf8(&mut buf));
            continue;
        }
        match chars.next()? {
            '%' => out.put("%"),
            's' => {
                out.put(lex(args.get(argi)?)?);
                argi += 1;
            }
            'd' => {
                // The integer part: exact in the exact tower, else from the f64.
                let n = match numval_in(args.get(argi)?, pending)? {
                    NumVal::Int(i) => i,
                    NumVal::Dec(m, sc) => m / rep(pending, 10i128.checked_pow(sc))?,
                    NumVal::F64(f) => i128::from(settle(pending, bounded::int_of_f64(f))?),
                };
                out.put(&n.to_string());
                argi += 1;
            }
            'f' => {
                // C printf's default precision, 6 digits: exact from the exact
                // tower, else from the f64 (a numeral past i128 is a cut).
                out.put(&fixed6(numval_in(args.get(argi)?, pending)?, pending)?);
                argi += 1;
            }
            _ => return None, // unsupported directive: fail, don't mangle
        }
    }
    (argi == args.len()).then_some(())
}

/// The text `string:concatenation` takes from member `a`: cwm coerces typed literals to
/// their canonical VALUE string ("0"^^xsd:boolean → "false", 0E1 → "0") and IRIs to their
/// text (concatenation.n3 s01); `None` for any other member.
fn concat_piece(a: &Term) -> Option<std::borrow::Cow<'_, str>> {
    use std::borrow::Cow;
    Some(match a {
        Term::Lit(v, dt, _) => match dt.strip_prefix("http://www.w3.org/2001/XMLSchema#") {
            Some("boolean") => Cow::Borrowed(if v == "0" || v == "false" { "false" } else { "true" }),
            Some("integer" | "decimal" | "float" | "double") => match written_number(v) {
                // A numeral past i128: its canonical value string, exactly.
                Some(NumVal::F64(_)) if big_numeral_canonical(v).is_some() => {
                    Cow::Owned(big_numeral_canonical(v)?)
                }
                Some(NumVal::Int(i)) => Cow::Owned(i.to_string()),
                Some(NumVal::Dec(m, sc)) => {
                    let (m, sc) = dec_norm(m, sc);
                    if sc == 0 {
                        Cow::Owned(m.to_string())
                    } else {
                        let Term::Lit(lex, _, _) = numval_term(NumVal::Dec(m, sc)) else { return None };
                        Cow::Owned(lex)
                    }
                }
                Some(NumVal::F64(f)) => {
                    if number_is_whole(f) {
                        // not-a-cut: exact-cast (whole, below 2^53)
                        Cow::Owned((f as i64).to_string())
                    } else {
                        Cow::Owned(format!("{f}"))
                    }
                }
                None => Cow::Borrowed(v),
            },
            _ => Cow::Borrowed(v),
        },
        Term::Iri(i) => Cow::Borrowed(i),
        _ => return None,
    })
}

/// A cheap upper bound on the length of [`concat_piece`]'s text for a member with lexical
/// form `lex` and datatype `dt` (`None` for an IRI): a typed literal other than
/// `xsd:string` may print as its canonical value, up to [`NUMERAL_TEXT_BYTES`] past its
/// lexical form. Shared by the text engine and the compiled evaluator.
fn concat_piece_bound(lex: &str, dt: Option<&str>) -> usize {
    match dt.and_then(|dt| dt.strip_prefix("http://www.w3.org/2001/XMLSchema#")) {
        Some(local) if local != "string" => lex.len().saturating_add(NUMERAL_TEXT_BYTES),
        _ => lex.len(),
    }
}

/// The length of [`encode_for_uri`]'s result for `s`, computed without building it.
fn encode_for_uri_len(s: &str) -> usize {
    s.bytes().fold(0usize, |n, c| {
        n.saturating_add(if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') { 1 } else { 3 })
    })
}

/// The length of [`concat_piece`]'s text for member `a`, computed from the value without
/// building it (GH #6901).
fn concat_piece_len(a: &Term) -> Option<usize> {
    Some(match a {
        Term::Lit(v, dt, _) => match dt.strip_prefix("http://www.w3.org/2001/XMLSchema#") {
            Some("boolean") => {
                if v == "0" || v == "false" {
                    5
                } else {
                    4
                }
            }
            Some("integer" | "decimal" | "float" | "double") => match written_number(v) {
                Some(NumVal::F64(f)) => big_numeral_canonical_len(v).unwrap_or_else(|| number_lex_len(f)),
                Some(NumVal::Int(i)) => int_lex_len(i),
                Some(NumVal::Dec(m, sc)) => {
                    let (m, sc) = dec_norm(m, sc);
                    if sc == 0 {
                        int_lex_len(m)
                    } else {
                        dec_lex_len(m, sc)
                    }
                }
                None => v.len(),
            },
            _ => v.len(),
        },
        Term::Iri(i) => i.len(),
        _ => return None,
    })
}

/// The extra bytes cwm's `string:encodeForURI` / `string:encodeForFragID` keep unencoded
/// (uriEncode-out.n3): URI keeps #'()~ but encodes '/'; FragID keeps '/' but encodes #'()~.
fn cwm_uri_keeps(f: Func) -> &'static [u8] {
    if matches!(f, Func::EncodeForUriCwm) {
        b"#'()~"
    } else {
        b"/"
    }
}

/// Evaluate a functional builtin `(members) op object`: resolve the list members under `b`,
/// compute, then either bind the object variable to the result or filter if it is ground.
/// Evaluate a functional builtin. Every fallible step inside settles into a local
/// [`bounded::Pending`], so the caller gets a [`Bounded`] it must settle on the run.
fn eval_functional(
    f: Func,
    subj: &Term,
    obj: &Term,
    facts: &FactIndex,
    bw: &BwCtx,
    b: Binding,
) -> Bounded<Option<Binding>> {
    let pending = bounded::Pending::default();
    let v = eval_functional_inner(f, subj, obj, facts, bw, b, &pending);
    pending.finish(v)
}

fn eval_functional_inner(
    f: Func,
    subj: &Term,
    obj: &Term,
    facts: &FactIndex,
    bw: &BwCtx,
    b: Binding,
    pending: &bounded::Pending,
) -> Option<Binding> {
    const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
    // log:dtlit needs the UNAPPLIED member terms: its reverse mode binds them by
    // decomposing a ground object literal into ( "lexical" datatype-IRI ).
    if let Func::Dtlit = f {
        let Term::List(members) = subj else { return None };
        if members.len() != 2 {
            return None;
        }
        let run = &bw.truncated;
        // The members as bound, borrowed: the forward result is sized before any copy.
        let resolve = |t: &Term| -> Option<(usize, bool)> {
            let r = match t {
                Term::Var(v) => b.get(v)?,
                other => other,
            };
            match r {
                Term::Lit(v, _, _) => Some((v.len(), true)),
                Term::Iri(i) => Some((i.len(), false)),
                _ => None,
            }
        };
        if let (Some((lex, true)), Some((dt, false))) = (resolve(&members[0]), resolve(&members[1])) {
            let bytes = bounded::TERM_NODE_BYTES.saturating_add(lex).saturating_add(dt);
            if refused_term(&bw.truncated, pending, Derived::Result(f), bytes, || bytes) {
                return None;
            }
        }
        let (m0, m1) = (bounded::substitute(&members[0], &b, run)?, bounded::substitute(&members[1], &b, run)?);
        let mut nb = b;
        return match (m0, m1) {
            // forward: ( "lex" xsd:dt ) → "lex"^^xsd:dt (sized above; the parts are moved)
            (Term::Lit(v, _, _), Term::Iri(dt)) => {
                let lit = Term::Lit(v, dt, None);
                unify_term(obj, &lit, &mut nb, &bw.truncated).then_some(nb)
            }
            // reverse: decompose a ground object literal into its parts
            // (each part sized from the borrowed literal before it is copied)
            _ => {
                let bound = match obj {
                    Term::Var(v) => nb.get(v)?,
                    other => other,
                };
                let Term::Lit(v, dt, _) = bound else { return None };
                let bytes = bounded::string_term_bytes(v.len())
                    .max(bounded::TERM_NODE_BYTES.saturating_add(dt.len()));
                if refused_term(run, pending, Derived::Result(f), bytes, || bytes) {
                    return None;
                }
                let (lex, dt) = (Term::Lit(v.clone(), XSD_STRING.into(), None), Term::Iri(dt.clone()));
                (unify_term(&members[0], &lex, &mut nb, &bw.truncated) && unify_term(&members[1], &dt, &mut nb, &bw.truncated))
                    .then_some(nb)
            }
        };
    }
    // Size the result from the borrowed closure before copying its statements.
    if let Func::LogConclusion = f {
        if !matches!(subj, Term::Var(_) | Term::Formula(_)) {
            return None;
        }
        let bound = scope_subject(subj, &b, &bw.truncated)?;
        let Term::Formula(ts) = bound.as_ref() else {
            return None;
        };
        let result = with_formula_closure(ts, subj, &b, bw, |all| {
            let bytes = formula_bytes(all.iter().copied());
            (!refused_term(&bw.truncated, pending, Derived::Result(f), bytes, || bytes))
                .then(|| Term::Formula(all.iter().map(|t| (*t).clone()).collect()))
        })?;
        let mut nb = b;
        return unify_term(obj, &result, &mut nb, &bw.truncated).then_some(nb);
    }
    // math:negation is bidirectional in EYE: `?x math:negation 3` solves
    // ?x = -3 (the one reverse mode the suites rely on).
    if matches!(f, Func::Negation) && !subj.is_ground() && !matches!(subj, Term::List(_)) {
        let s_applied = bounded::substitute(subj, &b, &bw.truncated)?;
        if !s_applied.is_ground() {
            let o_applied = bounded::substitute(obj, &b, &bw.truncated)?;
            if let Some(v) = numval_in(&o_applied, pending) {
                let negated = rep(pending, numval_negate(v))?;
                // Sized from the value before it is rendered.
                let negated = match negated {
                    NumVal::F64(v) => Numeral::Double(v),
                    exact => Numeral::Num(exact),
                };
                let t = numeric_result(&bw.truncated, pending, f, negated)?;
                let mut nb = b;
                return unify_term(subj, &t, &mut nb, &bw.truncated).then_some(nb);
            }
            return None;
        }
    }
    // Reverse (object-bound) modes of the invertible unary builtins:
    // `?y math:sin 0` solves y = asin 0 (cwm trig.n3 test4), and
    // `?t time:inSeconds N` formats the epoch back to a UTC dateTime.
    // The subject with the binding substituted, computed once: it may be a large bound
    // string, and each copy is held while the result is sized.
    let subj_applied = match subj {
        Term::List(_) => None,
        _ => Some(bounded::substitute(subj, &b, &bw.truncated)?),
    };
    if !subj.is_ground() && subj_applied.as_ref().is_some_and(|s| !s.is_ground()) {
        let o_applied = bounded::substitute(obj, &b, &bw.truncated)?;
        if o_applied.is_ground() {
            // Each result below is sized from its value before it is rendered.
            let inverse = |v: f64| -> Option<f64> {
                Some(match f {
                    Func::Sin => v.asin(),
                    Func::Cos => v.acos(),
                    Func::Tan => v.atan(),
                    Func::Asin => v.sin(),
                    Func::Acos => v.cos(),
                    Func::Atan => v.tan(),
                    Func::Sinh => v.asinh(),
                    Func::Cosh => v.acosh(),
                    Func::Tanh => v.atanh(),
                    Func::Asinh => v.sinh(),
                    Func::Acosh => v.cosh(),
                    Func::Atanh => v.tanh(),
                    Func::Degrees => v * std::f64::consts::PI / 180.0,
                    Func::Radians => v * 180.0 / std::f64::consts::PI,
                    _ => return None,
                })
            };
            if let Func::InSeconds = f {
                // Exact: an epoch second count is a whole number, never an f64 image.
                let secs = numval_whole_i64(numval_in(&o_applied, pending)?, pending)?;
                let bytes = bounded::string_term_bytes(epoch_len(secs));
                if refused_term(&bw.truncated, pending, Derived::Result(f), bytes, || bytes) {
                    return None;
                }
                let mut nb = b;
                let lit = Term::Lit(format_epoch(secs), XSD_STRING.into(), None);
                return unify_term(subj, &lit, &mut nb, &bw.truncated).then_some(nb);
            }
            // not-a-cut: defined-float (the inverse trig functions)
            if let Some(x) = numval_in(&o_applied, pending).map(NumVal::to_f64) {
                if let Some(v) = inverse(x) {
                    if v.is_nan() {
                        return None;
                    }
                    let t = numeric_result(&bw.truncated, pending, f, Numeral::Double(v))?;
                    let mut nb = b;
                    return unify_term(subj, &t, &mut nb, &bw.truncated).then_some(nb);
                }
            }
            return None;
        }
    }
    // Arguments: the list members (rule-local structure, a data list walked
    // from the fact store, or `rdf:nil` = the empty list), else a singleton
    // for the unary (math:/string:/time:) ops.
    // A list is sized from the borrowed terms (its members with the binding substituted,
    // or the data list's members in the store) BEFORE it is built: a rule-local list can
    // name a bound term many times, and a data list copies its members (GH #6771).
    let subj_bound = match subj {
        Term::Var(v) => b.get(v).unwrap_or(subj),
        _ => subj,
    };
    let run = &bw.truncated;
    let (args, was_list): (Vec<Term>, bool) = if let Term::List(_) = subj_bound {
        // First-class list value (substituted, and sized first, by `substitute`).
        let applied = match subj_applied {
            Some(t) => t,
            None => bounded::substitute(subj, &b, run)?,
        };
        let Term::List(members) = applied else { return None };
        (members, true)
    } else {
        let subj_applied = subj_applied?;
        // A data list written as rdf:first/rest triples, via a bound variable.
        match settle(pending, fact_list_refs(&subj_applied, facts, run)) {
            Some(members) => {
                let bytes = members
                    .iter()
                    .map(|m| bounded::resolved_bytes(m, &b, false))
                    .fold(bounded::TERM_NODE_BYTES, usize::saturating_add);
                if refused_term(&bw.truncated, pending, Derived::Arguments(f), bytes, || bytes) {
                    return None;
                }
                let members = members
                    .iter()
                    .map(|m| bounded::substitute(m, &b, run))
                    .collect::<Option<Vec<Term>>>()?;
                (members, true)
            }
            None => (vec![subj_applied], false),
        }
    };
    // The list:-namespace ops are only defined ON lists.
    if matches!(f, Func::Length | Func::First | Func::Last | Func::Append | Func::Remove) && !was_list {
        return None;
    }
    if args.is_empty()
        && !matches!(
            f,
            Func::Conjunction
                | Func::MemberCount
                | Func::Length
                | Func::Append
                | Func::Sum
                | Func::Product
                | Func::Concat
        )
    {
        return None;
    }
    // Removal needs a known item even if the list has no members to compare.
    // Quoted universals are rigid values.
    if matches!(f, Func::Remove)
        && matches!(args.as_slice(), [_, item] if mentions_var(item, &|v| !quoted_universal(v)))
    {
        bw.left_undecided();
        return None;
    }
    // The result is sized from the arguments BEFORE it is built, so a term that grows
    // every round is refused (a cut, and an error that fails the closure) instead of
    // exhausting memory (GH #6771).
    if refused_term(
        &bw.truncated,
        pending,
        Derived::Result(f),
        output_bytes(f, &args, facts, (run, pending), false),
        || output_bytes(f, &args, facts, (run, pending), true),
    ) {
        return None;
    }
    let result: Term = match f {
        Func::Conjunction => {
            // Merge a list of formulae (EYE conjoin): duplicates deduped, order preserved.
            // The boolean literal `true` counts as the empty formula (EYE's conjoin(true)).
            let mut merged: Vec<[Term; 3]> = Vec::new();
            for a in &args {
                match a {
                    Term::Formula(ts) => {
                        for t in ts {
                            if !merged.contains(t) {
                                merged.push(t.clone());
                            }
                        }
                    }
                    Term::Lit(v, _, _) if v == "true" => {}
                    _ => return None,
                }
            }
            if merged.is_empty() {
                // the empty formula IS the literal true
                Term::Lit("true".into(), parser::XSD_BOOLEAN.into(), None)
            } else {
                Term::Formula(merged)
            }
        }
        Func::MemberCount => match &args[..] {
            // a `( … )` list: its length; a quoted formula: its DISTINCT triple count
            [Term::Formula(ts)] => {
                let distinct: FxHashSet<&[Term; 3]> = ts.iter().collect();
                numeric_result(run, pending, f, Numeral::count(distinct.len()))?
            }
            _ if was_list => numeric_result(run, pending, f, Numeral::count(args.len()))?,
            _ => return None,
        },
        Func::Format => {
            let mut out = String::new();
            format_text(&args, pending, &mut out)?;
            Term::Lit(out, XSD_STRING.into(), None)
        }
        Func::Scrape => {
            // ( str regex ) string:scrape ?out — first capture group of the first match.
            if args.len() != 2 {
                return None;
            }
            let text = lex(&args[0]);
            let re = settle(pending, bounded::regex(lex(&args[1])?, text.unwrap_or(""), run))?;
            let cap = re.captures(text?)?.get(1)?.as_str().to_string();
            Term::Lit(cap, XSD_STRING.into(), None)
        }
        Func::Concat => {
            let mut s = String::new();
            for a in &args {
                s.push_str(&concat_piece(a)?);
            }
            Term::Lit(s, "http://www.w3.org/2001/XMLSchema#string".into(), None)
        }
        Func::Length => numeric_result(run, pending, f, Numeral::count(args.len()))?,
        Func::StrLength => numeric_result(run, pending, f, Numeral::count(lex(&args[0])?.chars().count()))?,
        Func::LowerCase => {
            Term::Lit(lex(&args[0])?.to_lowercase(), "http://www.w3.org/2001/XMLSchema#string".into(), None)
        }
        Func::UpperCase => {
            Term::Lit(lex(&args[0])?.to_uppercase(), "http://www.w3.org/2001/XMLSchema#string".into(), None)
        }
        Func::EncodeForUri => {
            Term::Lit(encode_for_uri(lex(&args[0])?), "http://www.w3.org/2001/XMLSchema#string".into(), None)
        }
        Func::EncodeForUriCwm | Func::EncodeForFragId => {
            // cwm's quoting pairs (uriEncode-out.n3): URI keeps #'()~ but
            // encodes '/'; FragID keeps '/' but encodes #'()~. Both keep
            // alphanumerics and _.- and use uppercase hex.
            let keep_extra = cwm_uri_keeps(f);
            let mut out = String::new();
            for byte in lex(&args[0])?.bytes() {
                match byte {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' => {
                        out.push(byte as char)
                    }
                    c if keep_extra.contains(&c) => out.push(c as char),
                    c => out.push_str(&format!("%{c:02X}")),
                }
            }
            Term::Lit(out, "http://www.w3.org/2001/XMLSchema#string".into(), None)
        }
        // Evaluated above, from the borrowed subject.
        Func::LogConclusion => return None,
        Func::Semantics | Func::Content => match &args[..] {
            [Term::Iri(doc)] => {
                // No resolver (document access is off for this run) leaves the document's
                // content as unknown as a resolver that cannot supply it: both are cuts.
                let text = settle(pending, bounded::resolved(bw.resolver.and_then(|r| r(doc))))?;
                if matches!(f, Func::Content) {
                    // The text is the resolver's; the literal holding it is sized first.
                    let bytes = bounded::string_term_bytes(text.len());
                    if refused_term(&bw.truncated, pending, Derived::Result(f), bytes, || bytes) {
                        return None;
                    }
                    Term::Lit(text, XSD_STRING.into(), None)
                } else {
                    // cwm-faithful: `log:semantics` returns the document's PARSED statements
                    // (rules re-encoded as `=>` triples), NOT their closure — the closure is
                    // taken later by `log:supports` / `log:conclusion`, which is where the
                    // import-cycle guard ([`VisitedDocs`]) applies. Resolution itself does no
                    // recursion, so no marking is needed here.
                    parsed_formula(f, &text, doc, bw, pending)?
                }
            }
            _ => return None,
        },
        Func::ParsedAsN3 => match &args[..] {
            [Term::Lit(src, _, _)] => {
                parsed_formula(f, src, &bw.base, bw, pending)?
            }
            _ => return None,
        },
        Func::Langlit => match &args[..] {
            [Term::Lit(lex, _, _), Term::Lit(lang, _, _)] => Term::Lit(
                lex.clone(),
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".into(),
                Some(lang.clone()),
            ),
            _ => return None,
        },
        Func::First => args.first()?.clone(),
        Func::Last => args.last()?.clone(),
        Func::Append => {
            // ( l1 l2 … ) list:append ?out — concatenate; every member must
            // itself be a list (first-class, or data first/rest structure).
            let mut merged: Vec<Term> = Vec::new();
            for a in &args {
                match a {
                    Term::List(ms) => merged.extend(ms.iter().cloned()),
                    other => merged.extend(settle(pending, fact_list(other, facts, run))?),
                }
            }
            Term::List(merged)
        }
        Func::Remove => match &args[..] {
            // ( list item ) list:remove ?out — the list without that item, wherever it is.
            [list, item] => {
                let kept = list_without(list, item, facts, (run, pending))?;
                // An unresolved member could still equal the item.
                if kept.iter().any(|member| could_be_equal(member, item, run)) {
                    bw.left_undecided();
                    return None;
                }
                Term::List(kept.into_iter().cloned().collect())
            }
            _ => return None,
        },
        Func::Replace => {
            // ( str pattern replacement ) string:replace ?out — regex replace-all.
            if args.len() != 3 {
                return None;
            }
            let text = lex(&args[0]);
            let re = settle(pending, bounded::regex(lex(&args[1])?, text.unwrap_or(""), run))?;
            let text = text?;
            if !bounded::regex_replacements(&re, text, run) {
                return None;
            }
            let out = re.replace_all(text, lex(&args[2])?).into_owned();
            Term::Lit(out, "http://www.w3.org/2001/XMLSchema#string".into(), None)
        }
        Func::Year
        | Func::Month
        | Func::Day
        | Func::Hours
        | Func::Minutes
        | Func::Seconds
        | Func::DayOfWeek
        | Func::InSeconds => {
            let part = i128::from(datetime_part(lex(&args[0])?, f, pending)?);
            numeric_result(run, pending, f, Numeral::Num(NumVal::Int(part)))?
        }
        Func::TimeZone => {
            // Only an EXPLICIT numeric offset is a time zone (cwm: `Z`/absent
            // yield nothing).
            let off = time_zone_offset(lex(&args[0])?)?;
            Term::Lit(off.to_string(), XSD_STRING.into(), None)
        }
        _ => {
            // Unary numeric/trig/time builtins take a DIRECT value, never a
            // `( … )` list — `(1) math:rounded ?x` must fail (cwm/EYE agree;
            // the suites assert it via :FAILURE rules).
            let unary = matches!(
                f,
                Func::Negation
                    | Func::AbsoluteValue
                    | Func::Rounded
                    | Func::Floor
                    | Func::Ceiling
                    | Func::Sin
                    | Func::Cos
                    | Func::Tan
                    | Func::Asin
                    | Func::Acos
                    | Func::Atan
                    | Func::Sinh
                    | Func::Cosh
                    | Func::Tanh
                    | Func::Asinh
                    | Func::Acosh
                    | Func::Atanh
                    | Func::Degrees
                    | Func::Radians
            );
            if unary && was_list {
                return None;
            }
            // An exact step that overflows is a cut (settled here); the f64 path below
            // still gives the approximate value, as before.
            if let Some(exact) = settle(pending, eval_exact(f, &args)) {
                numeric_result(run, pending, f, Numeral::Num(exact))?
            } else {
                let nvals: Vec<NumVal> = args
                    .iter()
                    .map(|a| numval_in(a, pending))
                    .collect::<Option<_>>()?;
                // Doubles, the trig/log family or a non-terminating quotient; an exact
                // step that overflowed was a cut above.
                // not-a-cut: defined-float
                let nums: Vec<f64> = nvals.iter().map(|v| v.to_f64()).collect();
                // cwm/EYE type discipline: the real-valued (trig/log) family is
                // ALWAYS double; arithmetic is double when any input is.
                let trig_family = matches!(
                    f,
                    Func::Sin
                        | Func::Cos
                        | Func::Tan
                        | Func::Asin
                        | Func::Acos
                        | Func::Atan
                        | Func::Sinh
                        | Func::Cosh
                        | Func::Tanh
                        | Func::Asinh
                        | Func::Acosh
                        | Func::Atanh
                        | Func::Degrees
                        | Func::Radians
                        | Func::Logarithm
                        | Func::Atan2
                );
                let any_double = nvals.iter().any(|v| matches!(v, NumVal::F64(_)));
                // An integer or decimal past `i128` is read as a double too, but it stays a
                // number that has no infinite result.
                let ieee = nvals.iter().zip(&args).any(|(v, a)| {
                    let exact = matches!(a, Term::Lit(text, ..) if bounded::is_exact_numeral(text.trim()));
                    matches!(v, NumVal::F64(_)) && (is_ieee(a) || !exact)
                });
                let two = |n: &[f64]| if n.len() == 2 { Some((n[0], n[1])) } else { None };
                let v = match f {
                    Func::Sum => nums.iter().sum(),
                    Func::Product => nums.iter().product(),
                    Func::Max => nums.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    Func::Min => nums.iter().copied().fold(f64::INFINITY, f64::min),
                    Func::Difference => {
                        let (a, b) = two(&nums)?;
                        a - b
                    }
                    Func::Quotient => {
                        let (a, b) = two(&nums)?;
                        if b == 0.0 && !ieee {
                            return None; // exact-arithmetic division by zero fails
                        }
                        a / b // IEEE for doubles: ±INF / NaN (cwm math/inf.n3 test5)
                    }
                    Func::Exponentiation => {
                        let (a, b) = two(&nums)?;
                        a.powf(b)
                    }
                    Func::Logarithm => {
                        // (x base) → log_base(x); EYE computes log(U)/log(V).
                        let (x, base) = two(&nums)?;
                        if x <= 0.0 || base <= 0.0 || base == 1.0 {
                            return None;
                        }
                        x.ln() / base.ln()
                    }
                    Func::Atan2 => {
                        // EYE's eye.pl: `W is atan(U/V)` — deliberately matched (see module doc).
                        let (x, y) = two(&nums)?;
                        if y == 0.0 {
                            return None;
                        }
                        (x / y).atan()
                    }
                    Func::Remainder => return None, // integer-only (cwm); handled in eval_exact
                    Func::IntegerQuotient => {
                        let (a, b) = two(&nums)?;
                        if b == 0.0 {
                            return None;
                        }
                        (a / b).floor()
                    }
                    Func::Negation => -nums[0],
                    Func::AbsoluteValue => nums[0].abs(),
                    Func::Rounded => {
                        // round-half-UP (suite refs). `(x + 0.5).floor()` would round the sum
                        // first: 0.49999999999999994 to 1, and odd numbers past 2^52 up.
                        let down = nums[0].floor();
                        if nums[0] - down >= 0.5 { down + 1.0 } else { down }
                    }
                    Func::Floor => nums[0].floor(),
                    Func::Ceiling => nums[0].ceil(),
                    Func::Sin => nums[0].sin(),
                    Func::Cos => nums[0].cos(),
                    Func::Tan => nums[0].tan(),
                    Func::Asin => nums[0].asin(),
                    Func::Acos => nums[0].acos(),
                    Func::Atan => nums[0].atan(),
                    Func::Sinh => nums[0].sinh(),
                    Func::Cosh => nums[0].cosh(),
                    Func::Tanh => nums[0].tanh(),
                    Func::Asinh => nums[0].asinh(),
                    Func::Acosh => nums[0].acosh(),
                    Func::Atanh => nums[0].atanh(),
                    Func::Degrees => nums[0] * 180.0 / std::f64::consts::PI,
                    Func::Radians => nums[0] * std::f64::consts::PI / 180.0,
                    _ => unreachable!(),
                };
                if v.is_nan()
                    && !nums.iter().any(|x| x.is_nan() || x.is_infinite())
                    && !(matches!(f, Func::Quotient) && ieee)
                {
                    return None; // domain error (asin 2, acosh 0.5, …): the premise fails
                    // (NaN/INF inputs — and IEEE 0/0 — PROPAGATE instead, cwm math/inf.n3)
                }
                if v.is_infinite() && !trig_family && !ieee {
                    // No integer or decimal is infinite. 0 has no negative power; any other
                    // power exists and is too large to be held, which is a cut.
                    if nums[0] != 0.0 {
                        rep::<()>(pending, None)?;
                    }
                    return None;
                }
                let n = if trig_family || any_double { Numeral::Double(v) } else { Numeral::Num(NumVal::F64(v)) };
                numeric_result(run, pending, f, n)?
            }
        }
    };
    // Bind the object variable; if it is already GROUND, compare NUMERICALLY
    // when both sides are numbers, under the same XPath type promotion as the
    // `math:` comparisons (GH #6745: so `15.5` matches a computed `15.5e0` and
    // exact-decimal results match their reference lexical forms), else
    // structurally.
    let mut nb = b;
    let obj_applied = bounded::substitute(obj, &nb, &bw.truncated)?;
    if obj_applied.is_ground() {
        if let (Some(x), Some(y)) = (cmp_num(&obj_applied, true), cmp_num(&result, true)) {
            return (cmp_promoted(x, y) == Some(std::cmp::Ordering::Equal)).then_some(nb);
        }
        // The list that comes out may be one that the facts describe.
        if matches!(f, Func::Append | Func::Remove) && !matches!(obj_applied, Term::List(_)) {
            let stored = settle(pending, fact_list(&obj_applied, facts, run))?;
            return (Term::List(stored) == result).then_some(nb);
        }
    }
    if unify_term(obj, &result, &mut nb, &bw.truncated) {
        Some(nb)
    } else {
        None
    }
}

/// Exact evaluation of the arithmetic builtins when every argument is an
/// integer or decimal (scaled-i128): returns `None` to fall back to f64
/// (doubles involved, overflow, or a non-exact quotient). The RESULT TYPE
/// follows EYE: all-integer in → integer out; any decimal in → decimal out
/// (with at least one fraction digit in the lexical form).
fn eval_exact(f: Func, args: &[Term]) -> Bounded<Option<NumVal>> {
    let pending = bounded::Pending::default();
    let v = eval_exact_inner(f, args, &pending);
    pending.finish(v)
}

/// One step of exact arithmetic: `None` from a checked operation means the exact value
/// exists but `i128` cannot hold it, which is a cut (see [`bounded::exact`]).
fn rep<T>(pending: &bounded::Pending, step: Option<T>) -> Option<T> {
    settle(pending, bounded::exact(step))
}

fn eval_exact_inner(f: Func, args: &[Term], pending: &bounded::Pending) -> Option<NumVal> {
    let vals: Vec<NumVal> = args
        .iter()
        .map(|a| numval_in(a, pending))
        .collect::<Option<_>>()?;
    if vals.iter().any(|v| matches!(v, NumVal::F64(_))) {
        return None;
    }
    let any_dec = vals.iter().any(|v| matches!(v, NumVal::Dec(_, _)));
    let pair = || -> Option<(i128, i128, u32)> {
        if vals.len() == 2 {
            rep(pending, NumVal::aligned(vals[0], vals[1]))
        } else {
            None
        }
    };
    let renorm = |m: i128, s: u32| -> NumVal {
        if any_dec {
            NumVal::Dec(m, s)
        } else {
            NumVal::Int(m) // s is 0 when no decimals were involved
        }
    };
    // Unary ops: value = m / 10^s; integer-valued results keep the input's
    // numeric type (decimal in → `x.0` out, matching the cwm references).
    let unary_int = |round: fn(i128, i128) -> Option<i128>| -> Option<NumVal> {
        let (m, s) = match vals[0] {
            NumVal::Int(i) => (i, 0u32),
            NumVal::Dec(m, s) => (m, s),
            NumVal::F64(_) => return None,
        };
        let pow = rep(pending, 10i128.checked_pow(s))?;
        let v = rep(pending, round(m, pow))?;
        Some(if s == 0 { NumVal::Int(v) } else { NumVal::Dec(v, 0) })
    };
    // The exact add / subtract / multiply DELEGATE to the shared substrate
    // `Dec` (byte-identical `(mant, scale)`: `+`/`-` keep the max scale, `*` sums
    // the scales — the SAME i128 mantissa ops the private tower did). `renorm`
    // keeps EYE's result-type rule (all-integer in → integer out; any decimal in
    // → decimal out). Every checked step goes through `rep`, so an overflow is a cut.
    use sparq_substrate::numeric::Dec as SubDec;
    let out = match f {
        Func::Sum => {
            let mut acc = SubDec { mant: 0, scale: 0 };
            for &v in &vals {
                acc = rep(pending, acc.checked_add(numval_to_subdec(v)?))?;
            }
            renorm(acc.mant, acc.scale)
        }
        Func::Product => {
            let mut acc = SubDec { mant: 1, scale: 0 };
            for &v in &vals {
                acc = rep(pending, acc.checked_mul(numval_to_subdec(v)?))?;
            }
            renorm(acc.mant, acc.scale)
        }
        Func::Difference => {
            if vals.len() != 2 {
                return None;
            }
            let (x, y) = (numval_to_subdec(vals[0])?, numval_to_subdec(vals[1])?);
            let d = rep(pending, x.checked_sub(y))?;
            renorm(d.mant, d.scale)
        }
        Func::Max | Func::Min => {
            // Compare via the shared substrate `Dec::cmp` (scale-aligned i128 order).
            // The WINNING ORIGINAL operand is returned unchanged (its own scale kept).
            let mut best = vals[0];
            for &v in &vals[1..] {
                let ord = rep(pending, numval_to_subdec(best)?.cmp(numval_to_subdec(v)?))?;
                let take = if matches!(f, Func::Max) {
                    ord == std::cmp::Ordering::Less
                } else {
                    ord == std::cmp::Ordering::Greater
                };
                if take {
                    best = v;
                }
            }
            best
        }
        Func::Quotient => {
            // Long-divide to an exact decimal if one exists within i128 range.
            let (mut a, b, _) = pair()?;
            if b == 0 {
                return None; // division by zero: the builtin is undefined (no-match)
            }
            let mut scale = 0u32;
            // `wrapping_rem` is the exact remainder for every non-zero divisor
            // (`i128::MIN % -1` is 0; only the quotient overflows there).
            while a.wrapping_rem(b) != 0 && scale < 34 {
                a = rep(pending, a.checked_mul(10))?;
                scale += 1;
            }
            if a.wrapping_rem(b) != 0 {
                return None; // a non-terminating decimal: EYE's double result (f64 path)
            }
            let q = rep(pending, a.checked_div(b))?;
            if any_dec || scale > 0 {
                NumVal::Dec(q, scale)
            } else {
                NumVal::Int(q)
            }
        }
        Func::Remainder => {
            // INTEGER-only (cwm remainder.n3: any non-integer operand FAILS),
            // with the sign of the DIVISOR (Python %, matching the cwm refs:
            // -2 mod 4 = 2, 2 mod -4 = -2).
            if vals.len() != 2 {
                return None;
            }
            match (vals[0], vals[1]) {
                (NumVal::Int(a), NumVal::Int(b)) if b != 0 => {
                    // Exact for every non-zero divisor, `i128::MIN % -1` (= 0) included.
                    let r = a.wrapping_rem(b);
                    if r != 0 && (r < 0) != (b < 0) {
                        NumVal::Int(rep(pending, r.checked_add(b))?)
                    } else {
                        NumVal::Int(r)
                    }
                }
                _ => return None,
            }
        }
        Func::IntegerQuotient => {
            let (a, b, _) = pair()?;
            if b == 0 {
                return None;
            }
            // Rounded down, also for a negative divisor: 7 / -2 is -4 and -7 / -2 is 3, so
            // that it goes with `math:remainder`. `div_euclid` rounds the second to 4.
            let q = rep(pending, a.checked_div(b))?;
            let down = a.wrapping_rem(b) != 0 && (a < 0) != (b < 0);
            NumVal::Int(q - i128::from(down))
        }
        // Tier-preserving unary sign ops (i128 `checked_neg`/`checked_abs`; `i128::MIN`
        // has no i128 negation, which is a cut).
        Func::Negation => match vals[0] {
            NumVal::F64(_) => return None,
            v => rep(pending, numval_negate(v))?,
        },
        Func::AbsoluteValue => match vals[0] {
            NumVal::F64(_) => return None,
            v => rep(pending, numval_abs(v))?,
        },
        // round-half-UP: floor(x + 1/2) — what the suite references encode
        // (-2.5 → -2, 0.5 → 1, 2.5 → 3). rounded keeps the decimal TYPE
        // (`-3.0`), while floor/ceiling return integers — both per the cwm
        // reference outputs.
        // not-a-cut: settled-by-caller (`unary_int` settles each rounding step)
        Func::Rounded => unary_int(|m, pow| Some(m.checked_add(pow / 2)?.div_euclid(pow)))?,
        Func::Floor => match unary_int(|m, pow| Some(m.div_euclid(pow)))? {
            NumVal::Dec(m, _) => NumVal::Int(m),
            v => v,
        },
        Func::Ceiling => {
            // not-a-cut: settled-by-caller (`unary_int` settles each rounding step)
            match unary_int(|m, pow| m.checked_neg()?.div_euclid(pow).checked_neg())? {
                NumVal::Dec(m, _) => NumVal::Int(m),
                v => v,
            }
        }
        Func::Exponentiation => {
            // base^exp exactly for an integer exponent ≥ 0 (cwm: 2.7² = 7.29).
            if vals.len() != 2 {
                return None;
            }
            let (NumVal::Int(e), base) = (vals[1], vals[0]) else { return None };
            if e < 0 {
                return None; // a negative exponent: EYE's double result (f64 path)
            }
            let (m, sc) = match base {
                NumVal::Int(i) => (i, 0u32),
                NumVal::Dec(m, sc) => (m, sc),
                NumVal::F64(_) => return None,
            };
            if e > i128::from(u32::MAX) {
                rep::<()>(pending, None)?;
            }
            let e = e as u32;
            let acc = rep(pending, m.checked_pow(e))?;
            let scale = rep(pending, sc.checked_mul(e))?;
            // A decimal result past 34 fraction digits is past the tower's scale: a cut.
            rep(pending, (scale <= 34).then_some(()))?;
            if any_dec {
                NumVal::Dec(acc, scale)
            } else {
                NumVal::Int(acc)
            }
        }
        _ => return None, // trig/log: f64 path
    };
    Some(out)
}

/// Extract a component of an `xsd:dateTime`/`xsd:date` lexical form for `time:` builtins.
/// Lexical: `[-]YYYY-MM-DD[Thh:mm:ss[.sss]][Z|±hh:mm]`.
fn datetime_part(s: &str, f: Func, pending: &bounded::Pending) -> Option<i64> {
    let (body, _) = split_time_zone(s);
    let (date, time) = body.split_once('T').unwrap_or((body, ""));
    let neg = date.starts_with('-');
    let mut dparts = date.trim_start_matches('-').split('-');
    match f {
        Func::Year => {
            settle(pending, bounded::digits_i64(dparts.next()?)).map(|y| if neg { -y } else { y })
        }
        Func::Month => settle(pending, bounded::digits_i64(dparts.nth(1)?)),
        Func::Day => settle(pending, bounded::digits_i64(dparts.nth(2)?)),
        Func::Hours | Func::Minutes | Func::Seconds => {
            let idx = match f {
                Func::Hours => 0,
                Func::Minutes => 1,
                Func::Seconds => 2,
                _ => unreachable!(),
            };
            let part = time.split(':').nth(idx)?;
            settle(
                pending,
                bounded::digits_i64(part.split('.').next().unwrap_or(part)),
            )
        }
        Func::DayOfWeek | Func::InSeconds => {
            let (days, secs, fraction) = epoch_parts(s, pending)?;
            if matches!(f, Func::DayOfWeek) {
                return Some((days + 4).rem_euclid(7)); // 1970-01-01 = Thursday
            }
            // A whole second count: a nonzero fraction it drops is lost precision.
            settle(pending, bounded::dropped_fraction(fraction));
            settle(
                pending,
                bounded::exact(days.checked_mul(86400).and_then(|d| d.checked_add(secs))),
            )
        }
        _ => None,
    }
}

/// Split a `[-]YYYY[-MM[-DD]][Thh[:mm[:ss[.sss]]]][Z|±hh:mm]` lexical form into
/// (days since 1970-01-01, seconds-of-day shifted to UTC) for `time:dayOfWeek` /
/// `time:inSeconds`. Only genuinely ABSENT components take the cwm defaults
/// ("2002" = 2002-01-01T00:00:00Z); a SUPPLIED field that does not parse, is out
/// of range, or names an impossible calendar date declines (`None`) — it must never
/// fall back to a default and so bind a different, valid instant. The timezone
/// suffix is separated first (on a date as well as a dateTime) so it is never read
/// as part of a calendar or clock field. #3804.
fn epoch_parts<'s>(s: &'s str, pending: &bounded::Pending) -> Option<(i64, i64, &'s str)> {
    let field = |x: &str, range: std::ops::RangeInclusive<i64>| -> Option<i64> {
        let v = settle(pending, bounded::digits_i64(x))?;
        range.contains(&v).then_some(v)
    };
    let (body, zone) = split_time_zone(s);
    let offset = if zone.len() == 6 {
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let oh = field(&zone[1..3], 0..=14)?;
        let om = field(&zone[4..6], 0..=59)?;
        sign * (oh * 3600 + om * 60)
    } else {
        0
    };
    let (date, time) = match body.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (body, None),
    };
    let (neg, date) = match date.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, date),
    };
    let mut dp = date.split('-');
    // The year is checked on its digits in bounded.rs (a year past the range, even past
    // i64, is a cut; malformed text is not).
    let y = settle(pending, bounded::epoch_year(dp.next()?))?;
    let y = if neg { -y } else { y };
    let m = dp.next().map(|x| field(x, 1..=12)).unwrap_or(Some(1))?;
    let d = dp.next().map(|x| field(x, 1..=31)).unwrap_or(Some(1))?;
    if dp.next().is_some() || d > days_in_month(y, m)? {
        return None;
    }
    let mut tod = 0i64;
    // The seconds field's fraction, which whole-second results drop.
    let mut dropped = "";
    if let Some(t) = time {
        let mut tp = t.split(':');
        let hh = field(tp.next()?, 0..=24)?;
        let mi = tp.next().map(|x| field(x, 0..=59)).unwrap_or(Some(0))?;
        let ss = match tp.next() {
            None => 0,
            Some(x) => {
                let (whole, frac) = x.split_once('.').unwrap_or((x, "0"));
                if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                dropped = frac;
                field(whole, 0..=59)?
            }
        };
        if tp.next().is_some() || (hh == 24 && (mi, ss) != (0, 0)) {
            return None;
        }
        tod = hh * 3600 + mi * 60 + ss;
    }
    // `epoch_year` bounds the year, so the day number fits an i64.
    let days = sparq_core::civil::days_from_civil(y, m as u32, d as u32) as i64;
    Some((days, tod - offset, dropped))
}

/// Number of days in month `m` (1-12) of proleptic-Gregorian year `y`; `None` for an
/// out-of-range month. #3804.
fn days_in_month(y: i64, m: i64) -> Option<i64> {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    Some(match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    })
}

/// Epoch seconds → `YYYY-MM-DDThh:mm:ssZ` (time:inSeconds reverse mode).
fn format_epoch(secs: i64) -> String {
    let mut s = String::new();
    // Writing to a `String` cannot fail.
    let _ = write_epoch(secs, &mut s);
    s
}

/// The length of [`format_epoch`]'s text, counted without building it.
fn epoch_len(secs: i64) -> usize {
    let mut n = LexLen::default();
    // Writing to a counter cannot fail.
    let _ = write_epoch(secs, &mut n);
    n.len
}

/// Writes [`format_epoch`]'s text to `out`.
fn write_epoch(secs: i64, out: &mut impl std::fmt::Write) -> std::fmt::Result {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = sparq_core::civil::civil_from_days(days);
    write!(
        out,
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Render an `f64` as a cwm-style `xsd:double` literal: `INF`/`-INF`/`NaN`, or
/// e-notation with a fractional digit in the mantissa (`0.0e0`, `7.29e0`).
fn double_term(v: f64) -> Term {
    const XSD_DOUBLE: &str = "http://www.w3.org/2001/XMLSchema#double";
    let lex = if v.is_nan() {
        "NaN".to_string()
    } else if v == f64::INFINITY {
        "INF".to_string()
    } else if v == f64::NEG_INFINITY {
        "-INF".to_string()
    } else {
        let s = format!("{v:e}"); // e.g. "0e0", "7.29e0", "1.23e3"
        match s.split_once('e') {
            Some((m, e)) if !m.contains('.') => format!("{m}.0e{e}"),
            _ => s,
        }
    };
    Term::Lit(lex, XSD_DOUBLE.into(), None)
}

/// Render an `f64` result as an N3 numeric literal (integer when whole, else decimal).
/// The value is finite: no integer or decimal is infinite, so that a builtin without
/// doubles that has no finite result matches nothing.
fn number_term(v: f64) -> Term {
    if number_is_whole(v) {
        // not-a-cut: exact-cast (whole, below 2^53)
        Term::Lit((v as i64).to_string(), "http://www.w3.org/2001/XMLSchema#integer".into(), None)
    } else {
        Term::Lit(format!("{v}"), "http://www.w3.org/2001/XMLSchema#decimal".into(), None)
    }
}

/// Intern an N3 ground term into the dictionary.
fn intern(dict: &mut Dict, t: &Term) -> Result<Id, String> {
    #[cfg(test)]
    tests::INTERN_CALLS.set(tests::INTERN_CALLS.get() + 1);
    Ok(match t {
        Term::Iri(i) => dict.intern_iri(i),
        Term::Lit(v, dt, lang) => dict.intern_lit(v, dt, lang.as_deref()),
        Term::Blank(b) => dict.intern_blank(b),
        // A ground quoted triple interns through `Dict`'s RDF 1.2 triple-term
        // path (content-addressed by component ids), via the same `oxrdf`
        // representation the Turtle/N-Triples loaders use — so an N3-derived
        // `<< s p o >>` and a store-loaded `<<( s p o )>>` share one id. [FABLE-5]
        Term::Triple(_) => dict.intern(&n3_term_to_oxrdf(t)?),
        Term::Var(_) | Term::Formula(_) => return Err("non-ground term in closure".into()),
        Term::List(_) => return Err("unexpanded list term in closure".into()),
    })
}

/// Convert a GROUND N3 term into its `oxrdf` form for dictionary interning of
/// quoted-triple components. Mirrors the acceptance of the component interners
/// exactly (`intern_iri`/`intern_blank` validate nothing, so `new_unchecked` —
/// the SAME strings intern identically inside and outside a quoted triple).
/// RDF 1.2 structural constraints apply: a triple term's subject must be an
/// IRI or blank node and its predicate an IRI — anything else (incl. N3's
/// generalized literal-subject triples, formulae, unexpanded lists) is a loud
/// error, never a silent re-encoding. [FABLE-5]
fn n3_term_to_oxrdf(t: &Term) -> Result<oxrdf::Term, String> {
    Ok(match t {
        Term::Iri(i) => oxrdf::NamedNode::new_unchecked(i).into(),
        Term::Lit(v, dt, lang) => match lang {
            Some(l) => oxrdf::Literal::new_language_tagged_literal_unchecked(v, l).into(),
            None => {
                oxrdf::Literal::new_typed_literal(v, oxrdf::NamedNode::new_unchecked(dt)).into()
            }
        },
        Term::Blank(b) => oxrdf::BlankNode::new_unchecked(b).into(),
        Term::Triple(tr) => {
            let s: oxrdf::NamedOrBlankNode = match &tr[0] {
                Term::Iri(i) => oxrdf::NamedNode::new_unchecked(i).into(),
                Term::Blank(b) => oxrdf::BlankNode::new_unchecked(b).into(),
                other => {
                    return Err(format!(
                        "quoted-triple subject {} is not an IRI or blank node (RDF 1.2 triple terms admit no other subject kind)",
                        serialize::display_lossy(other)
                    ))
                }
            };
            let Term::Iri(p) = &tr[1] else {
                return Err(format!(
                    "quoted-triple predicate {} is not an IRI (RDF 1.2 triple terms admit no other predicate kind)",
                    serialize::display_lossy(&tr[1])
                ));
            };
            let o = n3_term_to_oxrdf(&tr[2])?;
            oxrdf::Term::Triple(Box::new(oxrdf::Triple::new(
                s,
                oxrdf::NamedNode::new_unchecked(p),
                o,
            )))
        }
        Term::Var(_) | Term::Formula(_) | Term::List(_) => {
            return Err(format!("term {} inside a quoted triple has no dictionary representation", serialize::display_lossy(t)))
        }
    })
}

#[cfg(test)]
mod runtime_doc_key_golden {
    use super::run_shared::runtime_doc_key;

    /// The runtime-document key is specified, not build-dependent: these vectors were
    /// computed independently (SHA-256 over the documented encoding, first 8 bytes). A
    /// change here changes exported labels and provenance IRIs.
    #[test]
    fn runtime_doc_key_matches_golden_vectors() {
        let x = "_:x <http://ex/p> <http://ex/o> .";
        for (text, base, key) in [
            ("", "", "80ab39c5ca307a54"),
            (x, "", "36e2d3c73471b49f"),
            (x, "http://ex/doc", "35978aa649d31637"),
            ("ab", "c", "f053a10b92eecfd0"),
            ("a", "bc", "ff5cfd007e1caf6c"),
        ] {
            assert_eq!(runtime_doc_key(text, base), key, "{text:?} {base:?}");
        }
    }

    #[test]
    fn runtime_label_shape() {
        use super::run_shared::is_runtime_label;
        for l in ["__rp0_36e2d3c73471b49f_x", "__rp12_0123456789abcdef_a.b", "__rp0_36e2d3c73471b49f__"] {
            assert!(is_runtime_label(l), "{l}");
        }
        for l in [
            "__rp0_x",
            "__rp_36e2d3c73471b49f_x",
            "__rp0_36E2D3C73471B49F_x",
            "__rp0_36e2d3c73471b49_x",
            "__rp0_36e2d3c73471b49fx",
            "__rp0_36e2d3c73471b49f",
            "_rp0_36e2d3c73471b49f_x",
        ] {
            assert!(!is_runtime_label(l), "{l}");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_carried_namespace_is_one_no_label_of_the_document_starts_with() {
        use super::*;
        for (labels, prefix) in [
            ("_:b", "__st0_"),
            ("_:__st0_b", "__st1_"),
            ("( _:__st0_b _:__st2_b )", "__st1_"),
            ("( _:__st0_b _:__st1_b )", "__st2_"),
            // None of these is a label the engine could make.
            ("( _:__st0 _:__st_b _:__stx_b )", "__st0_"),
        ] {
            let src = format!("@prefix : <http://ex/> . :a :p {labels} .");
            let parsed = bounded::parse_n3(&src, "", &Truncation::top_level()).unwrap();
            assert_eq!(fresh_carry_prefix(&parsed), prefix, "{labels}");
        }
    }

    #[test]
    fn nested_escape_owns_every_input_name_but_no_escaped_name() {
        use super::*;
        let var = |s: &str| Term::Var(s.into());
        let p = Term::Iri("http://ex/p".into());
        let input = vec![[
            var("__bw7.direct"),
            p.clone(),
            Term::List(vec![
                Term::Formula(vec![[var("__bw8.deep"), p.clone(), var("source")]]),
                Term::Triple(Box::new([p.clone(), p.clone(), var("__bw9.triple")])),
                var("__bx10.escaped"),
                var("__bw07.invalid"),
            ]),
        ]];
        let escape = Escape::for_formula(&input);
        let mut output = Term::List(vec![
            Term::Formula(input.clone()),
            var("__bw7.other"),
            var("__bw10.escaped"),
            Term::Formula(vec![[p.clone(), p.clone(), var("__bw11.new")]]),
            Term::Triple(Box::new([p.clone(), p.clone(), var("__bw12.new")])),
        ]);
        let raw = output.clone();
        finish_conclusion_names(&mut output, &escape);
        let expected = Term::List(vec![
            Term::Formula(input),
            var("__bx7.other"),
            var("__bx10.escaped"),
            Term::Formula(vec![[p.clone(), p.clone(), var("__bx11.new")]]),
            Term::Triple(Box::new([p.clone(), p.clone(), var("__bx12.new")])),
        ]);
        assert_eq!(output, expected);
        // Both support arms share the name policy. The universal arm must additionally
        // retain the store universal itself rather than requiring a ground triple.
        let universal = var("__ua.http://ex/u");
        let mut binding = Binding::new();
        binding.insert(Rc::from("value"), raw);
        assert_eq!(
            premise_instance(
                &[universal.clone(), p.clone(), var("value")],
                &binding,
                &Truncation::top_level(),
                &escape,
            ),
            Some([universal, p, expected]),
        );
    }

    // The text parser excludes dots from variable names. Build the two ownership cases
    // through Term so they exercise minted-shaped data, rather than a lexer rejection.
    #[test]
    fn a_live_application_id_does_not_own_unminted_source_names() {
        use super::*;
        let closure = |variable: &str, backward: bool| {
            let data = ":seed :value :g . :cfg :pat { :v0 :inner ?source } .\n\
                        :k :s1 { :v0 :inner :A } . :k :s2 { :v0 :inner :B } .";
            let head = "?q :odd { :tag :v ?z }";
            let body = ":seed :value ?q . :cfg :pat ?f . :k :s1 ?s1 . :k :s2 ?s2 . ?s1 log:includes ?f . ?s2 log:includes ?f";
            let rule = if backward {
                format!("{{ {head} }} <= {{ {body} }} .")
            } else {
                format!("{{ {body} }} => {{ {head} }} .")
            };
            let src = format!("@prefix : <http://ex/> . @prefix log: <{LOG}> .\n\
                               {data} {rule} {{ :g :odd ?r }} => {{ :trace :got ?r . :out :fired :yes }} .");
            let mut parsed = parser::parse(&src).unwrap();
            let pattern = parsed
                .facts
                .iter_mut()
                .find(|t| t[0] == Term::Iri("http://ex/cfg".into()))
                .unwrap();
            let Term::Formula(ts) = &mut pattern[2] else {
                panic!("{pattern:?}")
            };
            ts[0][2] = Term::Var(variable.into());
            let run = Truncation::top_level();
            run_closure(
                parsed,
                None,
                None,
                &run,
                StepMode::None,
                NegationCycles::Reject,
                None,
            )
            .unwrap()
            .top_level()
            .0
        };
        let baseline = closure("source", true);
        let formula = &baseline
            .all
            .iter()
            .find(|t| t[0] == Term::Iri("http://ex/trace".into()))
            .unwrap()[2];
        let Term::Formula(ts) = formula else {
            panic!("{formula:?}")
        };
        let Term::Var(name) = &ts[0][2] else {
            panic!("{formula:?}")
        };
        let (application, _) = name.strip_prefix("__bx").unwrap().split_once('.').unwrap();
        let fired = [
            Term::Iri("http://ex/out".into()),
            Term::Iri("http://ex/fired".into()),
            Term::Iri("http://ex/yes".into()),
        ];
        assert!(
            baseline.contains(&fired),
            "the ordinary pattern is matched afresh"
        );
        for name in [
            format!("__bw0{application}.z"),
            format!("__bw{application}.not_written"),
        ] {
            assert!(
                minted_var(&name),
                "the ownership guard must see a minted-shaped name"
            );
            let forward = closure(&name, false);
            let backward = closure(&name, true);
            assert!(forward.contains(&fired), "forward case {name}");
            assert!(
                backward.contains(&fired),
                "unowned source name {name} matches each scope afresh"
            );
        }
    }

    #[test]
    fn arriving_patterns_keep_only_live_application_names() {
        use super::{
            BwCtx, BwPath, NodeKey, Term, Truncation, rename_free_apart, run_shared::RunShared,
        };
        let rules = vec![super::Rule {
            premise: Vec::new(),
            conclusion: vec![[Term::Var("x".into()), Term::Iri("http://ex/p".into()), Term::Iri("http://ex/o".into())]],
        }];
        let bw = BwCtx::new(&rules, Truncation::top_level(), RunShared::for_sources(&[]));
        let root = bw
            .node(NodeKey::Root {
                scope: 0,
                salt: 0,
                rule: 0,
            })
            .unwrap();
        let outer = bw
            .node(NodeKey::Site {
                parent: root,
                goal: 1,
                site: 0,
            })
            .unwrap();
        let inner = bw
            .node(NodeKey::Site {
                parent: outer,
                goal: 2,
                site: 0,
            })
            .unwrap();
        let step = bw
            .node(NodeKey::Step {
                parent: inner,
                step: 0,
            })
            .unwrap();
        let sibling = bw
            .node(NodeKey::Site {
                parent: root,
                goal: 3,
                site: 0,
            })
            .unwrap();
        assert!(!BwPath::at(root).in_backward(&bw));
        assert!(BwPath::at(outer).in_backward(&bw));
        assert!(BwPath::at(step).in_backward(&bw));
        let names = [
            format!("__bw{outer}.x"),
            format!("__bw{inner}.x"),
            format!("__bw{sibling}.x"),
            format!("__bw{step}.x"),
            "__bwfoo".into(),
            "__uf.0.http://ex/u".into(),
        ];
        let t = Term::List(names.iter().cloned().map(Term::Var).collect());
        let got = rename_free_apart(&t, "__bp.1.", &bw, BwPath::at(step));
        let expected = Term::List(
            names
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    Term::Var(if matches!(i, 0 | 1 | 5) {
                        n.clone()
                    } else {
                        format!("__bp.1.{n}")
                    })
                })
                .collect(),
        );
        assert_eq!(got, expected);
    }

    #[test]
    fn minted_variables_require_digits_and_a_separator() {
        for name in ["__bw1.z", "__bw0.x", "__bw99999999999999999999999.z"] {
            assert!(super::minted_var(name), "{name}");
        }
        for name in [
            "__bw1_z", "__bwfoo", "__bw1", "__bw.x", "__bw-1.x", "__bw1x.z",
        ] {
            assert!(!super::minted_var(name), "{name}");
        }
    }

    #[test]
    fn quantified_arrival_follows_the_entire_alias_chain() {
        use super::{Binding, Term, quantified_arrival};
        let var = |v: &str| Term::Var(v.into());
        let clause = Term::Formula(vec![[var("__uf.0.http://ex/u"), var("p"), var("o")]]);
        let mut b = Binding::default();
        b.insert("first", var("second"));
        b.insert("second", var("third"));
        b.insert("third", clause.clone());
        assert!(quantified_arrival(Some(&var("first")), &var("first"), &b));
        assert!(quantified_arrival(None, &var("second"), &b));
        assert!(!quantified_arrival(Some(&clause), &clause, &b));
        assert!(!quantified_arrival(None, &var("unbound"), &b));
    }

    /// GH #6943: the projection of a backward answer resolves ONLY the names the engine
    /// minted ([`super::engine_var`]). A name a document WROTE belongs to the formula it is
    /// written in, so it is left alone even when the proof's own binding has a value for it.
    ///
    /// This is a direct test because no document can reach the difference: a caller's names
    /// are excluded by [`super::Produced::callers`] as well, and every other name a backward
    /// binding holds is already engine-minted. The check is the projection's own guarantee
    /// rather than a consequence of those two, so it is asserted here rather than left to
    /// hold by accident.
    #[test]
    fn the_projection_resolves_only_names_the_engine_minted() {
        use super::bounded::Subst;
        use super::{Binding, BwPrefix, Produced, Term};
        let iri = |s: &str| Term::Iri(s.into());
        let mut sol = Binding::default();
        // One engine-minted name and one a document wrote, both bound to a value, and
        // neither mentioned by the caller or by the goal.
        let mut pfx = BwPrefix::EMPTY;
        let minted = pfx.render(7).to_string() + "x";
        sol.insert(std::rc::Rc::from(minted.as_str()), iri("http://ex/v"));
        sol.insert(std::rc::Rc::from("y"), iri("http://ex/w"));
        let caller = Binding::default();
        let goal = [iri("http://ex/g"), iri("http://ex/p"), iri("http://ex/o")];
        let p = Produced::new(&sol, &caller, &goal);
        assert_eq!(p.bound(&minted), Some(&iri("http://ex/v")), "a minted name resolves");
        assert_eq!(p.bound("y"), None, "a name the document wrote is left alone");
    }

    /// A chain of aliases is followed to its end even when it runs through every binding of
    /// the proof, and one that comes back to itself has no end.
    #[test]
    fn the_projection_follows_a_chain_through_every_binding() {
        use super::bounded::Subst;
        use super::{Binding, BwPrefix, Produced, Term, Truncation};
        let iri = |s: &str| Term::Iri(s.into());
        let name = |i: u64| {
            let mut pfx = BwPrefix::EMPTY;
            pfx.render(i).to_string() + "x"
        };
        let goal = [iri("http://ex/g"), iri("http://ex/p"), iri("http://ex/o")];
        let caller = Binding::default();
        for n in 1..6 {
            let mut sol = Binding::default();
            for i in 1..n {
                sol.insert(name(i), Term::Var(name(i + 1)));
            }
            let value = Term::Formula(vec![goal.clone()]);
            sol.insert(name(n), value.clone());
            let p = Produced::new(&sol, &caller, &goal);
            assert_eq!(p.bound(&name(1)), Some(&value), "{n} bindings");
            let list = Term::List(vec![Term::Var(name(1))]);
            let resolved = p.resolve(list, &Truncation::top_level());
            assert_eq!(resolved, Some(Term::List(vec![value])), "{n} bindings");
            sol.insert(name(n), Term::Var(name(1)));
            let p = Produced::new(&sol, &caller, &goal);
            assert_eq!(p.bound(&name(1)), None, "a cycle of {n}");
        }
    }

    /// A proof site counts the conclusions of all rules, in order. The names of an
    /// application are the variables of the rule its site belongs to.
    #[test]
    fn an_application_owns_the_names_of_its_own_rule() {
        use super::{BwCtx, BwPath, NodeKey, Term, Truncation, live_var, run_shared::RunShared};
        let p = Term::Iri("http://ex/p".into());
        let rule = |name: &str, conclusions: usize| super::Rule {
            premise: Vec::new(),
            conclusion: vec![[Term::Var(name.into()), p.clone(), p.clone()]; conclusions],
        };
        let rules = [rule("a", 2), rule("b", 1), rule("c", 3)];
        let bw = BwCtx::new(&rules, Truncation::top_level(), RunShared::for_sources(&[]));
        let root = bw.node(NodeKey::Root { scope: 0, salt: 0, rule: 0 }).unwrap();
        for (site, owner) in ["a", "a", "b", "c", "c", "c", "none"].into_iter().enumerate() {
            let at = bw
                .node(NodeKey::Site { parent: root, goal: 1, site: site as u64 })
                .unwrap();
            for name in ["a", "b", "c"] {
                let live = live_var(&format!("__bw{at}.{name}"), &bw, BwPath::at(at));
                assert_eq!(live, name == owner, "{name} at site {site}");
            }
        }
    }

    #[test]
    fn the_statements_of_a_formula_are_counted_at_every_depth() {
        use super::{Term, formula_statements};
        let iri = Term::Iri("http://ex/x".into());
        let row = |o: Term| [iri.clone(), iri.clone(), o];
        let two = Term::Formula(vec![row(iri.clone()), row(iri.clone())]);
        for (o, inside) in [
            (iri.clone(), 0),
            (two.clone(), 2),
            (Term::List(vec![two.clone(), iri.clone(), two.clone()]), 4),
            (Term::Triple(Box::new(row(two.clone()))), 2),
            (Term::Formula(vec![row(Term::List(vec![two.clone()]))]), 3),
        ] {
            let rows = [row(iri.clone()), row(o)];
            assert_eq!(formula_statements(&rows), 2 + inside, "{rows:?}");
        }
    }

    /// GH #6901: the length of a numeral's lexical form, computed from its value, equals
    /// the length of the literal it renders, for every rendering (integer, decimal at any
    /// scale, whole and fractional `f64`, `xsd:double` e-notation, non-finite values), and
    /// the cheap bound is at least it.
    #[test]
    fn numeral_lengths_match_the_rendered_literals() {
        use super::{bounded, NumVal, Numeral, Term};
        let mut cases: Vec<Numeral> = Vec::new();
        let ints = [
            0i128,
            1,
            -1,
            9,
            10,
            -10,
            99,
            100,
            12345,
            -98765,
            i128::from(i64::MAX),
            i128::from(i64::MIN),
            10i128.pow(18),
            10i128.pow(18) - 1,
            10i128.pow(38),
            10i128.pow(38) - 1,
            i128::MAX,
            i128::MIN,
            i128::MIN + 1,
        ];
        for &i in &ints {
            cases.push(Numeral::Num(NumVal::Int(i)));
            for s in [0u32, 1, 2, 3, 5, 17, 18, 19, 37, 38, 39, 40, 41, 64, 200, 1000] {
                cases.push(Numeral::Num(NumVal::Dec(i, s)));
                cases.push(Numeral::Num(NumVal::Dec(i.saturating_mul(10), s)));
                cases.push(Numeral::Num(NumVal::Dec(i.saturating_mul(1000), s)));
            }
        }
        let floats = [
            0.0f64,
            -0.0,
            1.0,
            -1.0,
            0.5,
            -0.25,
            7.29,
            1.0 / 3.0,
            -2.0 / 3.0,
            123456.789,
            9.006e15,
            9.007e15,
            -9.007e15,
            1e16,
            1e21,
            1e22,
            1e100,
            1e300,
            -1e300,
            f64::MAX,
            f64::MIN,
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            5e-324,
            f64::from_bits(0x000f_ffff_ffff_ffff),
            -f64::from_bits(0x0008_1234_5678_9abc),
            f64::from_bits(0x7fef_1234_5678_9abc),
            1e-7,
            1.5e-5,
            std::f64::consts::PI,
            std::f64::consts::E * 1e10,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        for &f in &floats {
            cases.push(Numeral::Num(NumVal::F64(f)));
            cases.push(Numeral::Double(f));
        }
        for n in cases {
            let t = n.term();
            let Term::Lit(lex, dt, None) = &t else { panic!("{n:?}: not a plain literal: {t:?}") };
            assert_eq!(n.lex_len(), lex.len(), "{n:?}: computed length vs rendered {lex:?}");
            assert_eq!(n.datatype(), dt.as_str(), "{n:?}: datatype");
            assert_eq!(n.term_bytes(), bounded::term_bytes(&t), "{n:?}: term bytes");
            assert!(n.term_bound() >= n.term_bytes(), "{n:?}: bound below the exact size");
        }
        // A decimal's length follows its scale without rendering it.
        let long = Numeral::Num(NumVal::Dec(1, u32::MAX));
        assert_eq!(long.lex_len(), u32::MAX as usize + 2);
        assert!(long.term_bound() >= long.term_bytes());
        assert_eq!(Numeral::Num(NumVal::Dec(0, u32::MAX)).lex_len(), "0.0".len());
    }

    /// GH #6901: `string:concatenation`'s numeric pieces are sized from their values, and
    /// the size is the length of the text the builtin writes.
    #[test]
    fn concat_piece_lengths_match_the_pieces() {
        use super::{concat_piece, concat_piece_len, Term};
        const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
        let big = format!("-000{}.{}000", "9".repeat(60), "1".repeat(50));
        let tiny = format!("0.{}1", "0".repeat(400));
        let lits: Vec<(String, &str)> = vec![
            ("0".into(), "boolean"),
            ("true".into(), "boolean"),
            ("false".into(), "boolean"),
            ("1".into(), "boolean"),
            ("42".into(), "integer"),
            ("-0042".into(), "integer"),
            ("+7".into(), "integer"),
            (" 3 ".into(), "integer"),
            ("170141183460469231731687303715884105727".into(), "integer"),
            ("-170141183460469231731687303715884105728".into(), "integer"),
            ("170141183460469231731687303715884105728".into(), "integer"),
            ("1.50".into(), "decimal"),
            ("-0.0".into(), "decimal"),
            ("30.0".into(), "decimal"),
            (".5".into(), "decimal"),
            ("-.5".into(), "decimal"),
            ("5.".into(), "decimal"),
            (big, "decimal"),
            (tiny, "decimal"),
            ("1E300".into(), "double"),
            ("0E1".into(), "double"),
            ("1.5e-7".into(), "double"),
            ("-2.5E3".into(), "float"),
            ("INF".into(), "double"),
            ("-INF".into(), "double"),
            ("NaN".into(), "double"),
            ("abc".into(), "double"),
            ("x".into(), "string"),
            ("é".into(), "string"),
        ];
        let mut terms: Vec<Term> = lits
            .into_iter()
            .map(|(v, local)| Term::Lit(v, format!("{XSD}{local}"), None))
            .collect();
        terms.push(Term::Iri("http://ex/i".into()));
        terms.push(Term::Blank("b".into()));
        terms.push(Term::List(vec![]));
        for t in &terms {
            assert_eq!(concat_piece_len(t), concat_piece(t).map(|p| p.len()), "{t:?}");
        }
    }

    /// GH #6901: a decimal's digits are read without joining them into a new string, with
    /// exactly the result of parsing the joined text.
    #[test]
    fn joined_digits_read_as_the_joined_text_parses() {
        let parts = [
            ("", ""),
            ("", "5"),
            ("1", ""),
            ("12", "34"),
            ("-1", "5"),
            ("+1", "5"),
            ("-", "5"),
            ("+", ""),
            ("-", ""),
            ("", "-5"),
            ("1-", "5"),
            ("--1", "5"),
            ("+-1", "5"),
            ("1_0", "5"),
            (" 1", "5"),
            ("0000000000000000000000000000000000000000000000", "0001"),
            ("17014118346046923173168730371588410572", "7"),
            ("17014118346046923173168730371588410572", "8"),
            ("-17014118346046923173168730371588410572", "8"),
            ("-17014118346046923173168730371588410572", "9"),
            ("99999999999999999999999999999999999999999", "9"),
            ("١", "2"),
        ];
        for (int, frac) in parts {
            let want = format!("{int}{frac}").parse::<i128>().ok();
            assert_eq!(super::joined_i128(int, frac), want, "{int:?} {frac:?}");
        }
    }

    /// GH #6901: `time:inSeconds` reversed is sized from the epoch without formatting it.
    #[test]
    fn epoch_lengths_match_the_formatted_text() {
        for secs in [0i64, 1, -1, 86_399, 86_400, 1_700_000_000, -62_135_596_800, -62_167_219_200, -1_000_000_000_000, 1_000_000_000_000, i64::MAX / 2, i64::MIN / 2] {
            assert_eq!(super::epoch_len(secs), super::format_epoch(secs).len(), "{secs}");
        }
    }

    /// GH #6771 review: the replacement size is counted, not built, and the count is what
    /// `replace_all` writes, under every corner of the replacement syntax.
    #[test]
    fn replace_bytes_counts_what_replace_all_writes() {
        let cases: &[(&str, &str, &str)] = &[
            ("banana", "a", "[$0]"),
            ("banana", "(a)(n)?", "$2$1$$"),
            ("banana", "(?P<v>a)", "${v}-$v-${nope}-$nope"),
            ("banana", "a", "$1a${1}b"),
            ("banana", "a", "$"),
            ("banana", "a", "x$"),
            ("banana", "a", "${unclosed"),
            ("banana", "a", "$-$ $."),
            ("banana", "", "<>"),
            ("ünïcödé", "[öé]", "$0$0"),
            ("", "x*", "y"),
        ];
        for &(s, pattern, r) in cases {
            let re = regex::Regex::new(pattern).expect("pattern");
            let want = re.replace_all(s, r).len();
            assert_eq!(super::replace_bytes(&re, s, r), want, "{s:?} {pattern:?} {r:?}");
        }
    }

    /// GH #6771 review: for each functional builtin whose result `output_bytes` sizes (the
    /// non-numeric ones; a numeric result is sized from its value, see
    /// `numeral_lengths_match_the_rendered_literals`), the exact size equals the
    /// [`bounded::term_bytes`] of the term the builtin actually derives, and the cheap bound
    /// is at least it.
    #[test]
    fn each_sized_result_matches_the_term_the_builtin_derives() {
        use super::{bounded, functional_builtin, output_bytes, FactIndex, Term};
        const STRING: &str = "http://www.w3.org/2000/10/swap/string#";
        const LIST: &str = "http://www.w3.org/2000/10/swap/list#";
        const LOG: &str = "http://www.w3.org/2000/10/swap/log#";
        const TIME: &str = "http://www.w3.org/2000/10/swap/time#";
        // (builtin, subject): each subject is a first-class list or a single value.
        let cases: &[(&str, &str, &str)] = &[
            (STRING, "concatenation", r#"("aÉ" "b" <http://ex/i> true)"#),
            (STRING, "format", r#"("%s and %s %%" "x" "yé")"#),
            (STRING, "replace", r#"("banana" "(an)" "<$1$1>")"#),
            (STRING, "lowerCase", r#""AÉ /#ẞ""#),
            (STRING, "upperCase", r#""aé /#ß""#),
            (STRING, "encodeForUri", r#""a É/#~(x)""#),
            (STRING, "encodeForURI", r#""a É/#~(x)""#),
            (STRING, "encodeForFragID", r#""a É/#~(x)""#),
            (STRING, "scrape", r#"("key=value; rest" "=([a-z]+);")"#),
            (LIST, "append", r#"(("a" "b") ("c") ())"#),
            (LIST, "first", r#"("first" "second")"#),
            (LIST, "last", r#"("first" "second")"#),
            (LOG, "conjunction", r#"({ :s :p "a" } { :s :p "a". :s :q "b" })"#),
            // GH #6901: no triples, so the result is the literal `true`, not a formula.
            (LOG, "conjunction", "(true)"),
            (LOG, "conjunction", "({} true {})"),
            (LOG, "conjunction", "()"),
            (STRING, "concatenation", r#"(1.50 -0042 "1E300"^^<http://www.w3.org/2001/XMLSchema#double> 0.000001 "x")"#),
            (LOG, "langlit", r#"("chat" "fr")"#),
            (TIME, "timeZone", r#""2024-03-15T10:30:45+05:30""#),
            (TIME, "timeZone", r#""2024-03-15T10:30:45-11:00""#),
        ];
        for &(ns, name, subject) in cases {
            let iri = format!("{ns}{name}");
            let src = format!(
                "@prefix : <http://ex/> .\n:in :v {subject} .\n\
                 {{ :in :v ?s . ?s <{iri}> ?o }} => {{ :r :out ?o }} .\n"
            );
            let c = super::reason_n3_terms(&src, None).expect(name);
            let input = &c.facts.iter().find(|t| t[1] == Term::Iri("http://ex/v".into())).expect("input")[2];
            let args: Vec<Term> = match input {
                Term::List(ms) => ms.clone(),
                other => vec![other.clone()],
            };
            let out = c
                .derived
                .iter()
                .find(|t| t[1] == Term::Iri("http://ex/out".into()))
                .unwrap_or_else(|| panic!("{name}: no result"));
            let actual = bounded::term_bytes(&out[2]);
            let func = functional_builtin(&Term::Iri(iri.clone())).expect(name);
            let (facts, pending) = (FactIndex::default(), bounded::Pending::default());
            let run = Truncation::top_level();
            let bound = output_bytes(func, &args, &facts, (&run, &pending), false);
            let exact = output_bytes(func, &args, &facts, (&run, &pending), true);
            let _ = pending.finish(());
            assert_eq!(exact, actual, "{name} {subject}: exact size vs the derived {:?}", out[2]);
            assert!(bound >= actual, "{name} {subject}: bound {bound} < derived {actual}");
        }
    }

    /// #6732: a document nested to the parser's limit is reasoned over on a 2 MiB stack
    /// without overflowing: matching, instantiation, interning, serialization, proofs,
    /// queries, and a `log:parsedAsN3` of the same document inside a rule.
    #[test]
    fn a_document_nested_to_the_parse_limit_reasons_on_a_small_stack() {
        use super::parser::parse_surface_tests::{nested, on_small_stack, PRODUCTIONS};
        let limit = super::bounded::parse_depth();
        let rules = "{ ?s :p ?o } => { ?s :q ?o } .\n\
            { :s :q ?o . :s :p ?o2 } => { :w :same ?o2 } .\n";
        for production in PRODUCTIONS {
            let results = on_small_stack(move || {
                let doc = format!("{}{rules}", nested(production, limit));
                let escaped = nested(production, limit)
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n");
                let parsed_in_rule = format!(
                    "@prefix : <http://ex/> .\n\
                     @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                     {{ \"{escaped}\" log:parsedAsN3 ?f . ?f log:includes {{ :s :p ?o }} }} \
                     => {{ :r :got ?o }} .\n"
                );
                let derives = |src: &str, subject: &str| {
                    super::reason_n3_terms(src, None).map(|c| {
                        let subject = super::Term::Iri(format!("http://ex/{subject}"));
                        c.derived.iter().any(|t| t[0] == subject)
                    })
                };
                let terms = derives(&doc, "w");
                let in_rule = derives(&parsed_in_rule, "r");
                // These may refuse a term shape (e.g. a formula has no dictionary id);
                // what matters is that they return.
                let _ = super::reason_n3(&mut sparq_core::dict::Dict::new(), &doc);
                let _ = super::reason_n3_proof(&mut sparq_core::dict::Dict::new(), &doc);
                let _ = super::reason_n3_pass_all(&doc, super::RuleVars::N3);
                let _ = super::reason_n3_query_terms(&doc, "{ :s :q ?o } => { :s :q ?o } .");
                (terms, in_rule)
            });
            assert_eq!(results, (Ok(true), Ok(true)), "{production}");
        }
    }

    /// The closure of `src` (with `resolver`) on a fresh run: its facts or error, and
    /// the run's cut.
    fn closure_and_cut(
        src: &str,
        resolver: Option<&Resolver>,
    ) -> (Result<Vec<[Term; 3]>, String>, Option<&'static str>) {
        let run = Truncation::top_level();
        let r = reason_n3_terms_in(src, None, resolver, NegationCycles::Reject, &run);
        (r.map(|c| c.facts), run.get())
    }

    /// #6953: a `{ … }` pattern matched against a `{ … }` value backtracks over statement
    /// pairings. A pattern whose last statement matches nothing tries every ordering of
    /// the others first; its budget stops it, as a cut, and the rule does not fire. A
    /// negation in the same run is then refused.
    #[test]
    fn formula_unification_backtracking_is_budgeted() {
        let n = 10;
        let value: String = (0..n).map(|i| format!(":s :p :o{i} . ")).collect();
        let pattern: String = (0..n).map(|i| format!(":s :p ?v{i} . ")).collect();
        let doc = |negation: &str| {
            format!(
                "@prefix : <http://ex/> .\n\
                 @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                 :d :f {{ {value}:t :r :x }} .\n\
                 {{ :d :f {{ {pattern}:t :r :y }} }} => {{ :m :m :m }} .\n\
                 {negation}"
            )
        };
        let (facts, cut) = closure_and_cut(&doc(""), None);
        let facts = facts.expect("a cut alone does not refuse a positive run");
        assert!(!facts.iter().any(|t| t[0] == Term::Iri("http://ex/m".into())));
        assert_eq!(cut, Some("formula unification exhausted its step budget"));

        let negation = "{ ?x log:notIncludes { :m :m :m } } => { :n :n :n } .";
        let (refused, _) = closure_and_cut(&doc(negation), None);
        assert!(refused.is_err(), "{refused:?}");

        // The same match inside a formula-containment search stops that search, as a cut.
        let containment = format!(
            "@prefix : <http://ex/> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             {{ {{ :d :f {{ {value}:t :r :x }} }} log:includes \
             {{ :d :f {{ {pattern}:t :r :y }} }} }} => {{ :m :m :m }} ."
        );
        let (facts, cut) = closure_and_cut(&containment, None);
        assert!(!facts.unwrap().iter().any(|t| t[0] == Term::Iri("http://ex/m".into())));
        assert_eq!(cut, Some("formula containment search exhausted its step budget"));
    }

    std::thread_local! {
        /// Scope statements the formula-containment searches of this thread tried.
        pub(super) static SCOPE_STATEMENTS_TRIED: std::cell::Cell<usize> =
            const { std::cell::Cell::new(0) };
    }

    /// #6953: a containment search whose unification runs out stops there: it does not
    /// go on to try the rest of the scope.
    #[test]
    fn containment_stops_at_an_exhausted_unification() {
        let n = 10;
        let value: String = (0..n).map(|i| format!(":s :p :o{i} . ")).collect();
        let pattern: String = (0..n).map(|i| format!(":s :p ?v{i} . ")).collect();
        let rest: String = (0..1000).map(|i| format!(":e :g {i} . ")).collect();
        let doc = format!(
            "@prefix : <http://ex/> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             {{ {{ :d :f {{ {value}:t :r :x }} . {rest} }} log:includes \
             {{ :d :f {{ {pattern}:t :r :y }} }} }} => {{ :m :m :m }} ."
        );
        SCOPE_STATEMENTS_TRIED.with(|n| n.set(0));
        let (_, cut) = closure_and_cut(&doc, None);
        assert_eq!(cut, Some("formula containment search exhausted its step budget"));
        let tried = SCOPE_STATEMENTS_TRIED.with(std::cell::Cell::get);
        assert!(tried < 100, "the search went on past the exhausted unification: {tried}");
    }

    /// #6953: a match that never backtracks is never refused, however many statements
    /// it pairs (here far more pairings than the backtracking budget), and a match that
    /// backtracks a little still succeeds.
    #[test]
    fn formula_unification_without_backtracking_is_not_budgeted() {
        // The pattern lists the value's statements in reverse, so pairing each one scans
        // past every unused value statement before it: n * (n + 1) / 2 pairings.
        let n = 1000;
        let value: String = (0..n).map(|i| format!(":s :p :o{i} . ")).collect();
        let reversed: String = (0..n).rev().map(|i| format!(":s :p :o{i} . ")).collect();
        let doc = format!(
            "@prefix : <http://ex/> .\n\
             :d :f {{ {value} }} .\n\
             :e :f {{ :a :p :c . :a :p :b . :c :q :z }} .\n\
             {{ :d :f {{ {reversed} }} }} => {{ :m :m :m }} .\n\
             {{ :e :f {{ :a :p ?x . :a :p ?y . ?y :q :z }} }} => {{ :k :k ?x }} ."
        );
        let (facts, cut) = closure_and_cut(&doc, None);
        let facts = facts.unwrap();
        let m = Term::Iri("http://ex/m".into());
        assert!(facts.contains(&[m.clone(), m.clone(), m]));
        let k = Term::Iri("http://ex/k".into());
        assert!(facts.contains(&[k.clone(), k, Term::Iri("http://ex/b".into())]));
        assert_eq!(cut, None);
    }

    /// The deepest nesting of `t`, counted in list, formula and quoted-triple levels.
    fn depth_of(t: &Term) -> usize {
        match t {
            Term::List(ms) => 1 + ms.iter().map(depth_of).max().unwrap_or(0),
            Term::Formula(ts) => 1 + ts.iter().flatten().map(depth_of).max().unwrap_or(0),
            Term::Triple(tr) => 1 + tr.iter().map(depth_of).max().unwrap_or(0),
            _ => 0,
        }
    }

    /// #6732: a rule that wraps a term in one more list each round deepens it without
    /// end, and a chain of premise atoms deepens it within one firing. A generated term
    /// past the term-depth limit is a cut and is dropped, so the closure ends (a negation
    /// over it is refused), on a 2 MiB stack, and every entry point walks what it kept.
    #[test]
    fn rule_generated_nesting_stops_at_the_term_depth_limit_on_a_small_stack() {
        use super::parser::parse_surface_tests::on_small_stack;
        let limit = super::bounded::term_depth();
        let pre = "@prefix : <http://ex/> .\n\
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
            @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n";
        let round = format!("{pre}:s :p :z .\n{{ :s :p ?x }} => {{ :s :p (?x) }} .\n");
        let wrap = 60;
        let wide_wrap = format!(
            "{pre}:s :p :z .\n{{ :s :p ?x }} => {{ :s :p {}?x{} }} .\n",
            "(".repeat(wrap),
            ")".repeat(wrap)
        );
        let chain: String = (0..5_000)
            .map(|i| format!("((?y{i})) rdf:first ?y{} . ", i + 1))
            .collect();
        let firing = format!("{pre}:s :p :z .\n{{ :s :p ?y0 . {chain}}} => {{ :s :q ?y5000 }} .\n");
        let negated = format!(
            "{round}{{ :s :p ?x . ?scope log:notIncludes {{ :s :never ?x }} }} => {{ :s :ok ?x }} .\n"
        );
        let results = on_small_stack(move || {
            let round_trip = closure_and_cut(&round, None);
            let wide = closure_and_cut(&wide_wrap, None);
            let firing = closure_and_cut(&firing, None);
            let negated = closure_and_cut(&negated, None);
            // The other entry points walk every kept term (interning, proofs,
            // serialization, a query's projection) on the same stack.
            let _ = super::reason_n3(&mut sparq_core::dict::Dict::new(), &round);
            let _ = super::reason_n3_proof(&mut sparq_core::dict::Dict::new(), &round);
            let _ = super::reason_n3_pass_all(&round, super::RuleVars::N3);
            let _ = super::reason_n3_query_terms(&round, "{ :s :p ?o } => { :s :p ?o } .");
            (round_trip, wide, firing, negated)
        });
        let (round_trip, wide, firing, negated) = results;
        // One fact per depth up to the limit, each kept term within it, and a cut.
        let (facts, cut) = round_trip;
        let facts = facts.expect("the closure ends at the limit");
        assert_eq!(facts.len(), limit + 1);
        assert_eq!(facts.iter().flatten().map(depth_of).max(), Some(limit));
        assert!(cut.is_some());
        let (facts, cut) = wide;
        let facts = facts.expect("the closure ends at the limit");
        assert_eq!(facts.len(), limit / wrap + 1);
        assert!(cut.is_some());
        let (facts, cut) = firing;
        let facts = facts.expect("the firing is dropped");
        assert_eq!(facts.len(), 1);
        assert!(cut.is_some());
        let (refused, cut) = negated;
        let e = refused.expect_err("a negation over the cut closure is refused");
        assert!(e.contains("refused a negation"), "{e}");
        assert!(cut.is_some());
    }

    /// #6732: a chain of distinct documents, each closing the next one's
    /// `log:semantics` with `log:conclusion`, nests closures without bound, and the
    /// import-cycle guard does not see it. Each level here closes the next from inside a
    /// backward proof `steps` deep, after `scopes` nested store-scoped negations, next to
    /// a fact nested 60 deep. Every level draws on the run's one stack allowance: on a
    /// 2 MiB stack an endless chain is refused (or, when proof steps or scopes spend the
    /// allowance first, cut), never a stack overflow; a short chain closes.
    #[test]
    fn nested_closures_share_the_runs_stack_allowance_on_a_small_stack() {
        use super::parser::parse_surface_tests::on_small_stack;
        let doc = |i: usize, last: usize, steps: usize, scopes: usize| -> String {
            if i == last {
                return "<http://ex/end> <http://ex/is> <http://ex/reached> .".into();
            }
            let mut d = String::from(
                "@prefix : <http://ex/> .\n\
                 @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n",
            );
            d.push_str(&format!(":d :e {}:z{} .\n", "(".repeat(60), ")".repeat(60)));
            for j in 0..steps {
                d.push_str(&format!("{{ :a :p{j} :b }} <= {{ :a :p{} :b }} .\n", j + 1));
            }
            // An odd number of nested negations of a statement never asserted holds.
            let negated = (0..scopes).fold(":q :never :q".to_string(), |inner, _| {
                format!("?x log:notIncludes {{ {inner} }}")
            });
            let negated = if scopes == 0 {
                String::new()
            } else {
                format!("{negated} . ")
            };
            d.push_str(&format!(
                "{{ :a :p{steps} :b }} <= {{ {negated}<http://doc/{}> log:semantics ?f . \
                 ?f log:conclusion ?c }} .\n",
                i + 1
            ));
            d.push_str(&format!("{{ :a :p0 :b }} => {{ :s :p :o{i} }} .\n"));
            d
        };
        // Whether the first document derived its fact, or the error; and the run's cut.
        let run = move |last: usize, steps: usize, scopes: usize| {
            on_small_stack(move || {
                let resolver = move |iri: &str| {
                    let n: usize = iri.strip_prefix("http://doc/")?.parse().ok()?;
                    Some(doc(n, last, steps, scopes))
                };
                let top = doc(0, last, steps, scopes);
                let (facts, cut) = closure_and_cut(&top, Some(&resolver));
                let o0 = Term::Iri("http://ex/o0".into());
                (facts.map(|f| f.iter().any(|t| t[2] == o0)), cut)
            })
        };
        assert_eq!(run(3, 20, 0), (Ok(true), None), "a short chain closes");
        assert_eq!(run(3, 0, 3), (Ok(true), None), "a short chain closes");
        // Closures alone: refused when the allowance is spent.
        let (refused, cut) = run(usize::MAX, 0, 0);
        let e = refused.expect_err("an endless chain is refused");
        assert!(e.contains("nested closures passed"), "{e}");
        assert!(cut.is_some());
        // Deep backward proofs at every level: the allowance is spent by proof steps,
        // which is a cut (the levels above still close, over what was proved).
        for (steps, scopes) in [(20, 0), (60, 0), (0, 31), (30, 31)] {
            let (_, cut) = run(usize::MAX, steps, scopes);
            assert!(cut.is_some(), "{steps} {scopes}");
        }
    }

    /// #6847: nested closures succeed within the stack allowance and fail closed past it.
    #[test]
    fn nested_conclusion_boundary_on_a_two_mib_stack() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                // Each closure holds 8 of the run's 128 stack units. Rule heads repeat
                // an asserted fact, so each document closes without a second round.
                let doc = |i: usize, depth: usize| {
                    let fact = format!("<http://ex/doc{i}> <http://ex/is> <http://ex/present> .");
                    if i == depth {
                        return fact;
                    }
                    format!(
                        "{fact}\n\
                         @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                         {{ <http://doc/{}> log:semantics ?f . ?f log:conclusion ?c }} \
                         => {{ {fact} }} .",
                        i + 1,
                    )
                };
                let run = move |depth: usize| {
                    let fetched = std::rc::Rc::new(std::cell::Cell::new(0));
                    let count = std::rc::Rc::clone(&fetched);
                    let resolver = move |iri: &str| {
                        let i: usize = iri.strip_prefix("http://doc/")?.parse().ok()?;
                        count.set(count.get() + 1);
                        Some(doc(i, depth))
                    };
                    let (result, cut) = closure_and_cut(&doc(0, depth), Some(&resolver));
                    (result, cut, fetched.get())
                };
                let (allowed, cut, fetched) = run(16);
                assert_eq!(
                    allowed.expect("16 nested closures fit the allowance"),
                    vec![[
                        Term::Iri("http://ex/doc0".into()),
                        Term::Iri("http://ex/is".into()),
                        Term::Iri("http://ex/present".into()),
                    ]],
                );
                assert_eq!(cut, None);
                assert_eq!(fetched, 16, "the control reaches every nested closure once");

                let (refused, cut, fetched) = run(17);
                let error = refused.expect_err("17 nested closures exceed the allowance");
                assert!(error.contains("nested closures passed the run's stack allowance"), "{error}");
                assert_eq!(cut, Some("nested closures passed the run's stack allowance"));
                assert_eq!(fetched, 17, "the refusal reaches the first disallowed closure");
            })
            .expect("spawn a 2 MiB stack thread")
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e));
    }

    /// #6732: matching a formula of many statements against another, or checking that
    /// one includes them, takes no stack per statement: thousands of statements match
    /// on a 2 MiB stack.
    #[test]
    fn wide_formulae_match_on_a_small_stack() {
        use super::parser::parse_surface_tests::on_small_stack;
        let n = 20_000;
        let body = ":a :b :c . ".repeat(n);
        let rest = ":a :b :c . ".repeat(n - 1);
        let src = format!(
            "@prefix : <http://ex/> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             :s :p {{ {body} }} .\n\
             :s :q {{ :a :b :c }} .\n\
             {{ :s :p {{ :a :b ?v . {rest} }} }} => {{ :done :unified ?v }} .\n\
             {{ :s :q ?f . ?f log:includes {{ {body} }} }} => {{ :done :included :true }} .\n"
        );
        let (facts, cut) = on_small_stack(move || closure_and_cut(&src, None));
        let facts = facts.expect("closes");
        let done = Term::Iri("http://ex/done".into());
        let derived: Vec<&[Term; 3]> = facts.iter().filter(|t| t[0] == done).collect();
        assert_eq!(derived.len(), 2, "{derived:?}");
        assert_eq!(cut, None);
    }

    /// #6732: the containment search of a formula scope (`log:includes` over a quoted
    /// formula) checks every binding it extends against the term-depth limit before
    /// carrying it on, including the bindings virtual list access builds. A pattern
    /// whose bindings would pass the limit is dropped as a cut, on a 2 MiB stack, and
    /// the run ends.
    #[test]
    fn formula_containment_bindings_stay_within_the_term_depth_limit_on_a_small_stack() {
        use super::parser::parse_surface_tests::on_small_stack;
        let wrap = 60;
        let n = 200;
        let pattern: String = (0..n)
            .map(|i| {
                format!(
                    "{}?y{i}{} rdf:first ?y{} . ",
                    "(".repeat(wrap),
                    ")".repeat(wrap),
                    i + 1
                )
            })
            .collect();
        let src = format!(
            "@prefix : <http://ex/> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
             :s :p :z .\n\
             {{ {{ :a :b :c }} log:includes {{ {pattern}}} }} => {{ :s :q ?y{n} }} .\n"
        );
        let (facts, cut) = on_small_stack(move || {
            let (facts, cut) = closure_and_cut(&src, None);
            (facts.map(|f| f.len()), cut)
        });
        assert_eq!(facts, Ok(1), "only the asserted fact is kept");
        assert!(cut.is_some());
    }

    /// #6732: a backward proof step checks its instantiated goal and the substitution it
    /// carries into the rule's premise against the term-depth limit before it evaluates
    /// that premise. A step past the limit is dropped as a cut, on a 2 MiB stack, and
    /// the run ends.
    #[test]
    fn backward_goals_stay_within_the_term_depth_limit_on_a_small_stack() {
        use super::parser::parse_surface_tests::on_small_stack;
        let wrap = 60;
        let src = format!(
            "@prefix : <http://ex/> .\n\
             :a :s :b .\n\
             {{ ?x :r ?y }} <= {{ {}?x{} :r ?y }} .\n\
             {{ :a :s ?b . :a :r ?y }} => {{ :a :q ?y }} .\n",
            "(".repeat(wrap),
            ")".repeat(wrap)
        );
        let (facts, cut) = on_small_stack(move || {
            let (facts, cut) = closure_and_cut(&src, None);
            (facts.map(|f| f.len()), cut)
        });
        assert_eq!(facts, Ok(1), "only the asserted fact is kept");
        assert!(cut.is_some());
    }

    /// #6732: a nested closure (`log:supports`, `log:conclusion`) checks the statements
    /// it is handed against the term-depth limit before it admits them as facts and
    /// rules. A formula past the limit is not closed: the refusal is a cut, on a 2 MiB
    /// stack, and only the formula's own statements are read.
    #[test]
    fn nested_closure_inputs_stay_within_the_term_depth_limit_on_a_small_stack() {
        use super::parser::parse_surface_tests::on_small_stack;
        let limit = super::bounded::term_depth();
        let (outer, inner) = (limit / 2 - 4, limit / 2 - 4);
        let wrapped = |w: usize, x: &str| format!("{}{x}{}", "(".repeat(w), ")".repeat(w));
        let src = format!(
            "@prefix : <http://ex/> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             :s :p {} .\n\
             {{ :s :p ?x }} => {{ :s :p2 {} }} .\n\
             {{ :s :p2 ?y . {{ :t :r {} . {{ :t :r ?z }} => {{ :u :v :w }} }} log:supports {{ :u :v :w }} }} \
             => {{ :s :ok :yes }} .\n",
            wrapped(outer, ":z"),
            wrapped(inner, "?x"),
            wrapped(limit - outer - inner + 1, "?y"),
        );
        let (facts, cut) = on_small_stack(move || closure_and_cut(&src, None));
        let facts = facts.expect("closes");
        let ok = [
            Term::Iri("http://ex/s".into()),
            Term::Iri("http://ex/ok".into()),
            Term::Iri("http://ex/yes".into()),
        ];
        assert!(!facts.contains(&ok), "the formula is not closed");
        assert!(cut.is_some());
    }

    /// #6732: a top-level run keeps terms as deep as the deepest term it was handed, an
    /// empty innermost list or formula counted as a level of its own, so a rule copying
    /// such a term is not cut.
    #[test]
    fn a_rule_copies_given_terms_ending_in_an_empty_container_uncut() {
        let limit = super::bounded::term_depth();
        let iri = |s: &str| Term::Iri(format!("http://ex/{s}"));
        let outcomes: Vec<(&str, Option<&str>, bool)> = [
            ("empty list", Term::List(Vec::new())),
            ("empty formula", Term::Formula(Vec::new())),
        ]
        .into_iter()
        .map(|(kind, innermost)| {
            let mut deep = innermost;
            for _ in 0..limit {
                deep = Term::List(vec![deep]);
            }
            assert_eq!(depth_of(&deep), limit + 1);
            let run = Truncation::top_level();
            let rules = "{ <http://ex/s> <http://ex/p> ?x } => { <http://ex/s> <http://ex/q> ?x } .";
            let parsed = super::bounded::parse_n3(rules, "", &run).expect("parses");
            let docs = super::RuntimeDocs::for_sources(&[&parsed]);
            let closure = super::reason_n3_terms_with_facts(
                rules,
                [[iri("s"), iri("p"), deep.clone()]],
                NegationCycles::Reject,
                &run,
                &docs,
            )
            .expect("closes");
            (
                kind,
                run.get(),
                closure.facts.contains(&[iri("s"), iri("q"), deep]),
            )
        })
        .collect();
        // Each copy is kept, and nothing is cut.
        assert_eq!(
            outcomes,
            [("empty list", None, true), ("empty formula", None, true)]
        );
    }

    /// Every registry entry's declared store read, walked over the whole registry
    /// (`ALL` is generated with each enum, so a new variant joins this walk) and checked
    /// against the expected table below. A new builtin fails here until the table says
    /// what it reads.
    #[test]
    fn every_registry_entry_declares_its_store_read() {
        let expected: &[(&str, &str)] = &[
            ("Builtin", "Nothing"),
            ("Bidi::LogUri", "Nothing"),
            ("ListGen::Member", "ListCells(Subject)"),
            ("ListGen::Iterate", "ListCells(Subject)"),
            ("ListGen::In", "ListCells(Object)"),
            ("ListGen::MemberAt", "MemberListCells"),
            ("ScopeOp", "Scoped"),
            ("CollectOp", "Scoped"),
            ("Func::Dtlit", "Nothing"),
            ("Func::Append", "MemberListCells"),
            ("Func::Remove", "MemberListCells"),
            ("Func::LogConclusion", "Nested"),
            ("Func", "ListCells(Subject)"),
            ("VirtualRel", "VirtualList"),
        ];
        let want = |enum_name: &str, variant: &str| -> String {
            let full = format!("{enum_name}::{variant}");
            expected
                .iter()
                .find(|(k, _)| *k == full)
                .or_else(|| expected.iter().find(|(k, _)| *k == enum_name))
                .map(|(_, v)| v.to_string())
                .unwrap_or_else(|| panic!("no expected store read for {full}"))
        };
        let mut seen = 0;
        let mut check = |enum_name: &str, variant: String, got: StoreRead| {
            assert_eq!(
                format!("{got:?}"),
                want(enum_name, &variant),
                "{enum_name}::{variant}"
            );
            seen += 1;
        };
        for &v in Builtin::ALL {
            check("Builtin", format!("{v:?}"), v.store_read());
        }
        for &v in Bidi::ALL {
            check("Bidi", format!("{v:?}"), v.store_read());
        }
        for &v in ListGen::ALL {
            check("ListGen", format!("{v:?}"), v.store_read());
        }
        for &v in ScopeOp::ALL {
            check("ScopeOp", format!("{v:?}"), v.store_read());
        }
        for &v in CollectOp::ALL {
            check("CollectOp", format!("{v:?}"), v.store_read());
        }
        for &v in Func::ALL {
            check("Func", format!("{v:?}"), v.store_read());
        }
        for v in [
            VirtualRel::First,
            VirtualRel::Rest,
            VirtualRel::AnyPredicate,
        ] {
            check("VirtualRel", format!("{v:?}"), v.store_read());
        }
        assert!(seen > 90, "the registry walk covered {seen} entries");
        // Predicates resolve to the virtual relations and to stored joins.
        let iri = |i: &str| Term::Iri(i.into());
        assert!(matches!(
            relation(&iri(parser::RDF_FIRST)),
            Relation::Virtual(VirtualRel::First)
        ));
        assert!(matches!(
            relation(&iri(parser::RDF_REST)),
            Relation::Virtual(VirtualRel::Rest)
        ));
        assert!(matches!(
            relation(&Term::Var("p".into())),
            Relation::Virtual(VirtualRel::AnyPredicate)
        ));
        assert_eq!(relation(&iri("http://ex/p")).store_read(), StoreRead::Joins);
    }

    use super::*;

    #[test]
    fn a_long_term_is_checked_once_for_all_rows_that_carry_it() {
        let n = 200;
        let members: String = (0..n).map(|i| format!(":s{i} ")).collect();
        let cells = |open: &str| {
            let head = "@prefix : <urn:> . @prefix list: <http://www.w3.org/2000/10/swap/list#> .";
            let src = format!("{head} :l :items {open} . :x :own :y .\n{{ :l :items ?l .");
            [
                format!("{src} ?l list:member ?m }} => {{ ?m a :Item }} ."),
                format!("{src} ?m list:in ?l }} => {{ ?m a :Item }} ."),
                format!("{src} ?l list:iterate (?i ?m) }} => {{ ?m :index ?i }} ."),
            ]
        };
        let nested = format!("( {members}( {members}) )");
        for list in [format!("( {members})"), nested] {
            for src in cells(&list) {
                let before = bounded::DEPTH_STEPS.get();
                let mut dict = Dict::default();
                assert!(reason_n3(&mut dict, &src).unwrap().len() >= n, "{src}");
                let steps = bounded::DEPTH_STEPS.get() - before;
                assert!(steps < 40 * n, "{steps} steps for {n} members: {src}");
            }
        }

        // An answer holds for the allowance it was given under and for larger ones.
        let run = Truncation::top_level();
        let deep = BoundTerm::new(Term::List(vec![Term::List(vec![Term::List(Vec::new())])]));
        assert!(!deep.known_to_fit(bounded::term_room(&run)));
        deep.remember_fit(3);
        assert!(deep.known_to_fit(3) && deep.known_to_fit(4) && !deep.known_to_fit(2));
        // Rows of one fact share it, a short list or a leaf is checked again.
        let row = SharedFact::new([Term::List(vec![]), deep.term().clone(), deep.term().clone()]);
        row.column(2).remember_fit(3);
        assert!(row.column(2).known_to_fit(3) && !row.column(1).known_to_fit(3));
        row.column(0).remember_fit(3);
        assert!(!row.column(0).known_to_fit(3) && row.0.slots[0].get().is_none());
    }

    thread_local! {
        // Count full hashes of long leaves, including those inside list and triple keys.
        pub(super) static SHARED_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static DELTA_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static DELTA_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static DELTA_CANDIDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static JOIN_CANDIDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn check_join_probes(data: &str, query: &str, expected: &str, rows: usize, hashes: usize) {
        let expected = parser::parse(expected).unwrap().facts;
        let run = |max_join_rows| {
            let limits = ClosureLimits {
                max_join_rows,
                ..Default::default()
            };
            query_terms_in(data, query, Truncation::top_level_with(limits))
        };
        assert!(run(rows - 1).unwrap_err().contains("max_join_rows"));
        let before = SHARED_HASHES.get();
        let visits = JOIN_CANDIDATES.get();
        assert_eq!(run(rows).unwrap(), expected);
        // Every candidate in these joins should match. A scan on a bound
        // object would also visit unrelated rows, even on a posting miss.
        assert_eq!(JOIN_CANDIDATES.get() - visits, rows);
        assert_eq!(SHARED_HASHES.get() - before, hashes);
    }

    #[test]
    fn repeated_posting_hits_and_misses_still_charge_each_join_row() {
        let text = "article ".repeat(2048);
        let data = format!(
            r#"@prefix : <urn:> .
               :a :text "{text}"@en . :a :link :one, :two .
               :b :text "{text}"@fr . :b :link :three, :four .
               :s :approved "{text}"@en . :other :approved :unrelated ."#
        );
        check_join_probes(
            &data,
            "@prefix : <urn:> .
             { ?d :text ?t . ?d :link ?l . ?s :approved ?t } => { ?d :ok ?l } .",
            "@prefix : <urn:> . :a :ok :one, :two .",
            8, // Two text rows, four links and two matches, including the reused hit.
            3, // Each long fact term is hashed once across all lookups.
        );
    }

    #[test]
    fn subject_probes_do_not_hash_compound_objects_per_binding() {
        let value = format!(r#""{}"@en"#, "license ".repeat(128));
        let expected = parser::parse("@prefix : <urn:> . :a :accepted :license .")
            .unwrap()
            .facts;
        for template in ["<<( :license :text ?v )>>", "(:license ?v)"] {
            let object = template.replace("?v", &value);
            let data = format!(
                "@prefix : <urn:> .
                 :license :text {value} . :a a :Article . :b a :Article . :c a :Article .
                 :a :accepts {object} . :b :accepts {} .",
                object.replace("@en", "@fr")
            );
            for pattern in [&object, template] {
                let query = format!(
                    "@prefix : <urn:> .
                     {{ :license :text ?v . ?d a :Article . ?d :accepts {pattern} }}
                     => {{ ?d :accepted :license }} ."
                );
                let before = SHARED_HASHES.get();
                assert_eq!(reason_n3_query_terms(&data, &query).unwrap(), expected);
                // Only subject postings are used, all keyed by short IRIs.
                assert_eq!(SHARED_HASHES.get(), before);
                let limits = ClosureLimits {
                    max_term_bytes: 512,
                    ..Default::default()
                };
                let err =
                    query_terms_in(&data, &query, Truncation::top_level_with(limits)).unwrap_err();
                assert!(
                    err.contains("max_term_bytes") && err.contains("bindings"),
                    "{err}"
                );

                // Without a subject binding the substituted object selects the posting.
                let by_object = query.replace("?d a :Article . ", "");
                let visits = JOIN_CANDIDATES.get();
                assert_eq!(reason_n3_query_terms(&data, &by_object).unwrap(), expected);
                assert_eq!(JOIN_CANDIDATES.get() - visits, 2);

                // An unbound predicate scans even when the object is ground.
                let scan = by_object.replace(":accepts", "?p");
                let before = SHARED_HASHES.get();
                assert_eq!(reason_n3_query_terms(&data, &scan).unwrap(), expected);
                assert_eq!(SHARED_HASHES.get(), before);
            }
        }
    }

    #[test]
    fn unused_nested_bindings_and_delta_constants_skip_fingerprints() {
        let text = "license ".repeat(128);
        let src = format!(
            r#"@prefix : <urn:> .
               :a :license :x . :b :license :y .
               :x :terms (:v1 "{text}" :active) . :y :terms (:v2 "{text}" :expired) .
               {{ ?d :license ?lic . ?lic :terms (?v ?text :active) }} => {{ ?d :ok ?v }} .
               {{ ?d :license ?lic }} => {{ ?d :kind :article }} .
               :a :accepts "{text}" .
               {{ ?d :kind :article . ?d :accepts "{text}" }} => {{ ?d :accepted :yes }} ."#
        );
        let expected = parser::parse(
            "@prefix : <urn:> . :a :ok :v1 . :a :kind :article . :b :kind :article .
             :a :accepted :yes .",
        )
        .unwrap()
        .facts;
        let before = SHARED_HASHES.get();
        let derived = reason_n3_terms(&src, None).unwrap().derived;
        assert_eq!(derived.len(), expected.len());
        assert!(expected.iter().all(|row| derived.contains(row)));
        assert_eq!(SHARED_HASHES.get(), before);
    }

    #[test]
    fn nested_bindings_share_fingerprints_when_selecting_postings() {
        let text = "license ".repeat(128);
        let en = format!(r#""{text}"@en"#);
        for pattern in [
            "(:en ?text)",
            "<<( :en :wording ?text )>>",
            "(:v (<<( :en :p ?text )>>))",
        ] {
            let value = pattern.replace("?text", &en);
            let data = format!(
                "@prefix : <urn:> .
                 :a :license :x . :b :license :y . :c :license :x . :d :license :y .
                 :x :terms {value} . :y :terms {} . :r :flagText {en} .",
                value.replace("@en", "@fr")
            );
            let query = format!(
                "@prefix : <urn:> .
                 {{ ?d :license ?l . ?l :terms {pattern} . ?r :flagText ?text }}
                 => {{ ?d :review ?r }} ."
            );
            let expected = "@prefix : <urn:> . :a :review :r . :c :review :r .";
            // Each license is visited twice. Both the hit and the miss reuse its text.
            check_join_probes(&data, &query, expected, 10, 3);
            let scan = query.replace(":flagText", "?predicate");
            assert_eq!(
                reason_n3_query_terms(&data, &scan).unwrap(),
                parser::parse(expected).unwrap().facts
            );
        }
    }

    #[test]
    fn stored_list_members_share_posting_hashes() {
        let text = "terms ".repeat(128);
        let data = format!(
            r#"@prefix : <urn:> .
               :a :uses :x . :b :uses :x . :x :terms ("{text}") . :r :flags "{text}" ."#
        );
        let expected = parser::parse("@prefix : <urn:> . :a :ok :r . :b :ok :r .").unwrap();
        for access in ["?l rdf:first ?v", "?l list:member ?v", "?v list:in ?l"] {
            let query = format!(
                "@prefix : <urn:> .
                 @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
                 @prefix list: <http://www.w3.org/2000/10/swap/list#> .
                 {{ ?d :uses ?x . ?x :terms ?l . {access} . ?r :flags ?v }} => {{ ?d :ok ?r }} ."
            );
            let before = SHARED_HASHES.get();
            assert_eq!(
                reason_n3_query_terms(&data, &query).unwrap(),
                expected.facts
            );
            assert_eq!(SHARED_HASHES.get() - before, 2, "{access}");
        }
    }

    #[test]
    fn delta_and_scan_bindings_reuse_the_stored_component() {
        let text = "wording ".repeat(128);
        let data = format!(
            r#"@prefix : <urn:> .
               :policy :uses :en . :rule :flags "{text}" .
               {{ :policy :uses ?lang }} => {{ :license :terms (?lang "{text}") }} .
               {{ ?l :terms (:en ?v) . ?r :flags ?v }} => {{ ?l :review ?r }} .
               {{ ?l :terms (:en ?v) . ?r :flags ?v }} => {{ ?r :checks ?l }} ."#
        );
        let query = "@prefix : <urn:> .
            { ?l ?p (:en ?v) . ?r :flags ?v . ?l :review ?r . ?r :checks ?l .
              ?owner :terms (:en ?v) }
            => { ?owner :found ?p } .";
        let expected = parser::parse("@prefix : <urn:> . :license :found :terms .").unwrap();
        let before = SHARED_HASHES.get();
        assert_eq!(reason_n3_query_terms(&data, query).unwrap(), expected.facts);
        // Delta seeds, the closing round, a scan and a whole-list probe share the leaf.
        assert_eq!(SHARED_HASHES.get() - before, 2);
    }

    #[test]
    fn delta_seeds_share_fixed_parts_by_premise_atom() {
        let text = "notice ".repeat(128);
        let src = format!(
            r#"@prefix : <urn:> .
               :image :includes :a, :b, :c .
               :scan :found <<( :a :notice "{text}"@en )>>, <<( :b :notice "{text}"@en )>> .
               :scan :other (:a ("{text}"@fr)) .
               {{ :image :includes ?p }} => {{ ?p a :Component }} .
               {{ ?p a :Component . ?s :found <<( ?p :notice "{text}"@en )>> .
                  ?t :other (?p ("{text}"@fr)) }} => {{ ?p :matched :policy }} ."#
        );
        let expected = parser::parse(
            "@prefix : <urn:> . :a a :Component . :b a :Component . :c a :Component .
             :a :matched :policy .",
        )
        .unwrap()
        .facts;
        let before = SHARED_HASHES.get();
        let derived = reason_n3_terms(&src, None).unwrap().derived;
        assert_eq!(derived.len(), expected.len());
        assert!(expected.iter().all(|row| derived.contains(row)));
        // Three stored notices and one fixed text in each of two distinct atoms.
        assert_eq!(SHARED_HASHES.get() - before, 5);

        // A query forces the closing naive round in both debug and release.
        // The first round charges three rows and three firings. The delta
        // charges three seeds, two first matches, one second and one firing.
        // The closing round repeats both rules over the full store.
        let project = |max_total_join_rows| {
            let limits = ClosureLimits {
                max_total_join_rows,
                ..Default::default()
            };
            query_terms_in(
                &src,
                "@prefix : <urn:> . { ?p :matched :policy } => { ?p :matched :policy } .",
                Truncation::top_level_with(limits),
            )
        };
        let total = 6 + 7 + 13;
        assert!(project(total - 1)
            .unwrap_err()
            .contains("max_total_join_rows"));
        assert_eq!(project(total).unwrap(), expected[3..]);
    }

    #[test]
    fn scoped_joins_share_fixed_parts_across_outer_bindings() {
        let text = "notice ".repeat(128);
        let data = format!(
            r#"@prefix : <urn:> .
               :a :owner :x . :b :owner :y . :c :owner :x . :d :owner :y .
               :r :contains <<( :x :notice "{text}"@en )>>, <<( :y :notice "{text}"@fr )>> ."#
        );
        let clause = format!(r#"{{ ?r :contains <<( ?org :notice "{text}"@en )>> }}"#);
        let hits = "@prefix : <urn:> . :a :ok :x . :c :ok :x .";
        let misses = "@prefix : <urn:> . :b :ok :y . :d :ok :y .";
        let other = clause.replace("?r", "?other").replace("@en", "@fr");
        for (scope, expected, hashes) in [
            (format!("?scope log:includes {clause}"), hits, 3),
            (format!("?scope log:notIncludes {clause}"), misses, 3),
            (format!("?scope log:supports {clause}"), hits, 3),
            (
                format!("(:hit {clause} (:hit)) log:collectAllIn ?scope"),
                hits,
                3,
            ),
            (format!("({{}} {clause}) log:forAllIn ?scope"), hits, 3),
            // No owner has both notices. Only a missing first match satisfies this.
            (format!("({clause} {other}) log:forAllIn ?scope"), misses, 4),
        ] {
            let query = format!(
                "@prefix : <urn:> . @prefix log: <{LOG}> .
                 {{ ?d :owner ?org . {scope} }} => {{ ?d :ok ?org }} ."
            );
            // Four owners and two matches. Hash each stored and fixed text once.
            check_join_probes(&data, &query, expected, 6, hashes);
        }

        // A clause supplied through a variable can change with each outer binding.
        let data = "@prefix : <urn:> . :s :p :yes .
                    :a :test { :s :p :yes } . :b :test { :s :p :no } .";
        let query = format!(
            "@prefix : <urn:> . @prefix log: <{LOG}> .
             {{ ?d :test ?clause . (:hit ?clause (:hit)) log:collectAllIn ?scope }}
             => {{ ?d :ok :yes }} ."
        );
        let expected = parser::parse("@prefix : <urn:> . :a :ok :yes .").unwrap();
        assert_eq!(reason_n3_query_terms(data, &query).unwrap(), expected.facts);
    }

    #[test]
    fn compound_postings_reuse_fixed_parts_across_different_bindings() {
        let text = "agreement ".repeat(128);
        let literal = format!(r#""{text}"@en"#);
        for pattern in [
            format!("<<( ?a :accepts {literal} )>> :source :verified"),
            format!("?who :source (?a ({literal}))"),
            "?who :source (<<( ?a :accepts ?t )>> ?a)".into(),
        ] {
            let row = pattern
                .replace("?a", ":x")
                .replace("?who", ":verified")
                .replace("?t", &literal);
            let data = format!(
                "@prefix : <urn:> .
                 :policy :text {literal} .
                 :a :owner :x . :b :owner :y . :c :owner :x . :d :owner :y .
                 {row} . {} .",
                row.replace(":x", ":y").replace("@en", "@fr")
            );
            let query = format!(
                "@prefix : <urn:> .
                 {{ :policy :text ?t . ?d :owner ?a . {pattern} }} => {{ ?d :ok :yes }} ."
            );
            let expected = "@prefix : <urn:> . :a :ok :yes . :c :ok :yes .";
            // Hash the two stored texts and the constant or shared binding once each.
            check_join_probes(&data, &query, expected, 7, 3);
            // A variable predicate forces a scan. The same rows must match,
            // without hashing either the constant or the bound text.
            let scan = query.replace(":source", "?p");
            let before = SHARED_HASHES.get();
            assert_eq!(
                reason_n3_query_terms(&data, &scan).unwrap(),
                parser::parse(expected).unwrap().facts
            );
            assert_eq!(SHARED_HASHES.get(), before);
        }
    }

    #[test]
    fn delta_rejects_unrelated_predicates_before_binding_compound_subjects() {
        let text = "document ".repeat(128);
        let src = format!(
            r#"@prefix : <urn:> .
               :doc :body "{text}" . :doc :tag :yes .
               {{ ?d :body ?v }} => {{ <<( ?d :body ?v )>> :source ?d }} .
               {{ ?d :tag :yes }} => {{ ?d :category :class }} .
               {{ ?s :source ?d }} => {{ ?d :annotated :yes }} ."#
        );
        let before = DELTA_CANDIDATES.get();
        let closure = reason_n3_terms(&src, None).unwrap();
        assert_eq!(closure.derived.len(), 3);
        let expected = parser::parse("@prefix : <urn:> . :doc :annotated :yes .").unwrap();
        assert!(closure.derived.contains(&expected.facts[0]));
        // Only the matching delta atom should reach unification.
        assert_eq!(DELTA_CANDIDATES.get() - before, 1);
    }

    #[test]
    fn alternating_predicates_share_keys_across_hits_and_misses() {
        let text = "article ".repeat(2048);
        let data = format!(
            r#"@prefix : <urn:> .
               :a :text "{text}"@en . :b :text "{text}"@fr .
               :one :links :a . :two :links :a . :three :links :b . :four :links :b .
               :policy :checks :approved, :accepted .
               :s :approved "{text}"@en . :t :accepted "{text}"@fr ."#
        );
        check_join_probes(
            &data,
            "@prefix : <urn:> .
             { ?d :text ?t . ?l :links ?d . :policy :checks ?p . ?s ?p ?t } => { ?d ?p ?l } .",
            "@prefix : <urn:> . :a :approved :one, :two . :b :accepted :three, :four .",
            18, // Two text rows, four links, eight policy rows and four matches.
            4,  // Only the original text and approval facts hash long values.
        );
    }

    #[test]
    fn cycling_three_long_keys_hashes_only_the_stored_terms() {
        let text = "article ".repeat(2048);
        let data = format!(
            r#"@prefix : <urn:> .
               :a :license :x . :b :license :x . :c :license :x .
               :x :clause "{text}a", "{text}b", "{text}c" .
               :r :disallows "{text}b" ."#
        );
        check_join_probes(
            &data,
            "@prefix : <urn:> .
             { ?d :license ?l . ?l :clause ?c . ?r :disallows ?c } => { ?d :violates ?r } .",
            "@prefix : <urn:> . :a :violates :r . :b :violates :r . :c :violates :r .",
            15, // Three documents, nine clauses and three matches.
            4,  // The three clauses and the disallowed value, regardless of fan-out.
        );
    }

    #[test]
    fn formula_join_reuses_a_long_subject_across_bindings() {
        let name = "letter".repeat(80);
        let data = format!(
            "@prefix : <urn:> .
             :a :group :g . :b :group :g .
             :{name} :claims {{ :g :has :right }} .
             :{name} :permits :right ."
        );
        check_join_probes(
            &data,
            "@prefix : <urn:> .
             { ?d :group ?g . ?c :claims { ?g :has ?x } . ?c :permits ?x } => { ?d :ok ?x } .",
            "@prefix : <urn:> . :a :ok :right . :b :ok :right .",
            6,
            2, // The two long subjects are used as posting keys.
        );
    }

    #[test]
    fn postings_hash_the_fingerprint_and_compare_the_full_term() {
        use std::hash::{BuildHasher, RandomState};

        let text = "article ".repeat(2048);
        let value = |lang: &str| Term::Lit(text.clone(), "urn:text".into(), Some(lang.into()));
        let key = BoundTerm::new(value("en"));
        let BoundTerm::Shared(v) = &key else { panic!() };
        let state = RandomState::new();
        let copy = key.clone();
        assert!(v.hash.get().is_none());
        let hashed = state.hash_one(&copy);
        let hash = *v.hash.get().unwrap();
        assert_eq!(hashed, state.hash_one(hash));
        assert_eq!(key, BoundTerm::new(value("en")));

        // Force a collision between distinct language tags.
        let collision = |value, hash| {
            let key = BoundTerm::new(value);
            let BoundTerm::Shared(v) = &key else { panic!() };
            v.hash.set(hash).unwrap();
            key
        };
        let other = collision(value("fr"), hash);
        let rows = ["en", "fr"].map(|lang| SharedFact::new(std::array::from_fn(|_| value(lang))));
        rows[1].shared(0).unwrap().hash.set(hash).unwrap();
        let postings = Postings::<0>::default();
        assert_eq!(
            postings.index(&rows)[&BoundTerm::new(value("en"))].as_slice(),
            [0]
        );
        assert_eq!(postings.index(&rows)[&other].as_slice(), [1]);

        let list = |lang| Term::List(vec![value(lang)]);
        let probe = BoundTerm::new(list("en"));
        let hash = BoundTerm::fingerprint(probe.term());
        assert_ne!(probe, collision(list("fr"), hash));
    }

    #[test]
    fn a_full_rule_is_skipped_while_nothing_it_reads_changes() {
        let bodies = [
            "?y :args ?l . ?l list:length ?z",
            "?y :args ?l . ?l rdf:first ?z",
            "?s log:notIncludes { ?y :next ?z }",
            "?s log:includes { ?y :next ?z }",
            "( ?v { ?y :next ?v } ?z ) log:collectAllIn ?s",
            "?y :prev ?z",
        ];
        let visits = |body: &str, n: usize| {
            let next: String = (0..n).map(|i| format!(":s{i} :next :s{} .", i + 1)).collect();
            let src = format!(
                "@prefix : <urn:> . @prefix log: <{LOG}> . @prefix list: <{LIST}> . {next}
                 @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
                 :s0 :reached true . :s5 :args ( 1 2 ) .
                 {{ ?a :prev ?b }} <= {{ ?b :next ?a }} .
                 {{ ?x :reached true . ?x :next ?y }} => {{ ?y :reached true }} .
                 {{ ?x :next ?y . {body} }} => {{ ?x :got ?z ; :step ?y }} ."
            );
            let before = JOIN_CANDIDATES.get();
            reason_n3(&mut Dict::default(), &src).unwrap();
            JOIN_CANDIDATES.get() - before
        };
        for body in bodies {
            let (short, long) = (visits(body, 60), visits(body, 240));
            assert!(long < 6 * short, "{short} and {long} candidates: {body}");
        }
    }

    #[test]
    fn join_branches_share_long_literals_but_bind_independently() {
        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        let pat = [
            Term::Var("link".into()),
            iri("links"),
            Term::Var("d".into()),
        ];
        let keys = atom_keys(&pat);
        let run = Truncation::top_level();
        let mut seed = Binding::new();
        seed.insert("d", iri("doc"));
        seed.insert(
            "text",
            Term::Lit("article ".repeat(2048), "urn:text".into(), None),
        );
        for name in ["one", "two"] {
            let fact = [iri(name), iri("links"), iri("doc")];
            let mut row = unify(&pat, &keys, &SharedFact::new(fact), &seed, &run).unwrap();
            assert_eq!(row.get("link"), Some(&iri(name)));
            assert!(std::ptr::eq(
                row.get("text").unwrap(),
                seed.get("text").unwrap()
            ));
            assert!(!std::ptr::eq(row.get("d").unwrap(), seed.get("d").unwrap()));
            row.insert("text", iri("replacement"));
            assert_ne!(row.get("text"), seed.get("text"));
            assert!(seed.get("link").is_none());
        }
    }

    fn candidate_rows(facts: &FactIndex, (s, p, o): (&Term, &Term, &Term)) -> Vec<[Term; 3]> {
        let mut rows = Vec::new();
        let (s, o) = (BoundTerm::new(s.clone()), BoundTerm::new(o.clone()));
        assert!(facts.visit_candidates(
            &s,
            p,
            &o,
            |_, _| {},
            |row| {
                rows.push((**row).clone());
                true
            }
        ));
        rows
    }

    #[test]
    fn duplicate_facts_preserve_set_scan_order_at_capacity_boundaries() {
        let mut facts = FactIndex::default();
        let mut projected = FactSet::default();
        let mut reference = FxHashSet::default();
        let v = Term::Var("v".into());
        for i in 0..128 {
            let row = [
                Term::Iri(format!("urn:s{i}")),
                Term::Iri("urn:p".into()),
                Term::Iri(format!("urn:o{i}")),
            ];
            // Insert individually, as the original fact set did, without preallocation.
            for fact in [row.clone(), row] {
                let hashes = FACT_HASHES.get();
                let fresh = projected.insert_projection(fact.each_ref(), true, None);
                assert_eq!(FACT_HASHES.get() - hashes, 1);
                let expected = reference.insert(fact.clone());
                assert_eq!(fresh.is_some(), expected);
                assert!(projected.iter().map(|r| &**r).eq(reference.iter()));
                assert_eq!(facts.insert(SharedFact::new(fact)), expected);
                assert_eq!(
                    candidate_rows(&facts, (&v, &v, &v)),
                    reference.iter().cloned().collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn duplicate_facts_preserve_collect_all_list_matches() {
        let first = "@prefix : <urn:> . :s0 :p :o0 . :s1 :p :o1 .";
        let asserted = format!("{first} :s2 :p :o2 . :s0 :p :o0 .");
        let derived = format!(
            "{first} {{ :s0 :p :o0 }} => {{ :s2 :p :o2 }} .
                     {{ :s1 :p :o1 }} => {{ :s2 :p :o2 }} ."
        );
        // Use the original set's traversal on this target, independent of FactIndex.
        let mut reference = FxHashSet::default();
        for fact in parser::parse(&asserted).unwrap().facts {
            reference.insert(fact);
        }
        let objects = Term::List(reference.iter().map(|row| row[2].clone()).collect());
        let mut list = String::new();
        serialize::write_term(&objects, &mut list).unwrap();
        let query = format!(
            "@prefix : <urn:> . @prefix log: <{LOG}> .
             {{ (?o {{ ?s ?p ?o }} {list}) log:collectAllIn ?scope }} => {{ :a :result true }} ."
        );
        let expected = parser::parse("@prefix : <urn:> . :a :result true .")
            .unwrap()
            .facts;
        for data in [asserted, derived] {
            assert_eq!(reason_n3_query_terms(&data, &query).unwrap(), expected);
            let mut dict = Dict::new();
            let ids = expected[0]
                .each_ref()
                .map(|t| intern(&mut dict, t).unwrap());
            assert_eq!(reason_n3_query(&mut dict, &data, &query).unwrap(), [ids]);
        }
    }

    #[test]
    fn repeated_posting_probes_match_scans_across_indexes() {
        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        let (p, q, a, b, c) = (iri("p"), iri("q"), iri("a"), iri("b"), iri("c"));
        let v = Term::Var("v".into());
        let rows = [
            [a.clone(), p.clone(), b.clone()],
            [c.clone(), p.clone(), a.clone()],
            [a.clone(), p.clone(), c.clone()],
            [b.clone(), q.clone(), a.clone()],
            [a.clone(), q.clone(), c.clone()],
            [b.clone(), q.clone(), c.clone()],
        ];
        let facts = FactIndex::from_iter(rows.clone());
        let probes = [
            (&a, &p, &v),
            (&a, &p, &c), // same subject posting, different object constraint
            (&v, &p, &a), // same key, opposite direction
            (&v, &q, &a), // same key, different predicate
            (&v, &p, &a), // alternating hits from distinct object indexes
            (&v, &q, &a),
            (&v, &q, &b), // miss
            (&v, &q, &b),
            (&v, &q, &a),
            (&v, &p, &v), // predicate scan
            (&a, &v, &b), // unbound predicate
            (&a, &c, &b), // absent predicate
        ];
        for (s, p, o) in probes {
            let expected = if !p.is_ground() {
                facts.iter().cloned().collect::<Vec<_>>()
            } else {
                rows.iter()
                    .filter(|row| {
                        row[1] == *p
                            && if s.is_ground() {
                                row[0] == *s
                            } else {
                                !o.is_ground() || row[2] == *o
                            }
                    })
                    .cloned()
                    .collect()
            };
            assert_eq!(candidate_rows(&facts, (s, p, o)), expected);
        }
    }

    #[test]
    fn assertion_only_materialization_matches_indexed_scans_and_proofs() {
        let literal = "x".repeat(4096);
        let mut docs = vec![
            String::new(),
            "@prefix : <urn:> . _:a :p :a, 7, \"é\"@fr . :a :q _:a .".into(),
            "@prefix : <urn:> . _:_l1 :p (:x (:y)), () . :a :q << :s :p (:z) >> .".into(),
            "@prefix : <urn:> . (:x) :p :q .".into(),
            "@prefix : <urn:> . :a (:p) :q .".into(),
            "@prefix : <urn:> . :s :p (:x :y), (:x :y), (:z) .".into(),
            format!(r#"@prefix : <urn:> . :s :p "{literal}", "{literal}" ."#),
        ];
        // Include duplicate insertions just as the set fills.
        for n in [3, 7, 14, 33, 2051] {
            let mut doc = String::from("@prefix : <urn:> .");
            for i in 0..n {
                doc.push_str(&format!(" :s{i} :p :o ."));
            }
            docs.push(doc.clone());
            doc.push_str(" :s0 :p :o .");
            docs.push(doc);
        }
        let dict = || {
            let mut dict = Dict::new();
            dict.intern_iri("urn:o");
            dict.intern_blank("a");
            dict
        };
        for doc in docs {
            // The ordinary closure owns rows and indexes every predicate.
            let parsed = parser::parse(&doc).unwrap();
            let assertions = parsed.facts.len();
            let (index, steps, _) = run_closure(
                parsed,
                None,
                None,
                &Truncation::top_level(),
                StepMode::Full,
                NegationCycles::Reject,
                None,
            )
            .unwrap()
            .top_level();
            let mut expected = dict();
            let full = intern_closure::<CollectKeys>(&mut expected, &index, &steps).unwrap();
            // Both routes share the key emitter. Check it independently too.
            let exp = ListExpander::new(index.iter());
            let keys: Vec<_> = index
                .iter()
                .map(serialize::statement_keys)
                .chain(exp.structure().map(|r| serialize::statement_keys(&r)))
                .collect();
            let before = INDEX_BUILDS.get();
            let mut actual = dict();
            let hashes = FACT_HASHES.get();
            let allocations = FACT_ALLOCATIONS.get();
            let ids = reason_n3(&mut actual, &doc).unwrap();
            let hashed = FACT_HASHES.get() - hashes;
            let (proof_ids, proof) = reason_n3_proof(&mut dict(), &doc).unwrap();
            let keyed = reason_n3_proof_run(&mut dict(), &doc).unwrap();
            if assertions == index.all.len() {
                assert_eq!(INDEX_BUILDS.get(), before);
                assert_eq!(FACT_ALLOCATIONS.get(), allocations);
                assert_eq!(hashed, assertions);
            } else {
                assert_eq!(INDEX_BUILDS.get() - before, 3);
            }
            assert_eq!(ids, full.closure);
            assert_eq!(proof_ids, ids);
            assert_eq!(keyed.closure, ids);
            assert_eq!(keyed.closure_keys, keys);
            assert!(proof.is_empty() && keyed.steps.is_empty());
            for id in ids.into_iter().flatten() {
                assert_eq!(actual.term(id), expected.term(id));
            }
        }
    }

    fn check_assertion_limits(facts: &str, duplicate: bool) {
        for (max_rounds, max_facts, allowed) in [(0, 2, false), (1, 1, false), (1, 2, true)] {
            let before = INDEX_BUILDS.get();
            let limits = ClosureLimits {
                max_rounds,
                max_facts,
                ..ClosureLimits::default()
            };
            let mut dict = Dict::new();
            let result = reason_n3_with_limits(&mut dict, facts, NegationCycles::Reject, limits);
            assert_eq!(INDEX_BUILDS.get() - before, usize::from(duplicate));
            if allowed {
                assert_eq!(result.unwrap().len(), 2);
            } else {
                assert!(result.unwrap_err().contains("before reaching a fixpoint"));
                assert!(dict.is_empty());
            }
        }
        for (arrow, count) in [("=>", 4), ("<=", 2)] {
            for s in [":s", "?x"] {
                let doc = format!("{facts} {{ {s} :p ?y }} {arrow} {{ {s} :r ?y }} .");
                let before = INDEX_BUILDS.get();
                assert_eq!(reason_n3(&mut Dict::new(), &doc).unwrap().len(), count);
                assert_eq!(INDEX_BUILDS.get() == before, s == "?x" && arrow == "=>");
            }
        }
    }

    #[test]
    fn assertion_only_materialization_checks_limits_and_declines_rules() {
        check_assertion_limits("@prefix : <urn:> . :s :p :o, :q .", false);
        let before = INDEX_BUILDS.get();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let limits = ClosureLimits {
                deadline: Some(std::time::Instant::now()),
                ..ClosureLimits::default()
            };
            let mut dict = Dict::new();
            let err =
                reason_n3_with_limits(&mut dict, "", NegationCycles::Reject, limits).unwrap_err();
            assert!(err.contains("deadline elapsed"));
            assert!(dict.is_empty());
        }
        assert_eq!(INDEX_BUILDS.get(), before);
    }

    #[test]
    fn duplicate_assertions_decline_at_first_repeat_and_count_distinct_facts() {
        let doc = "@prefix : <urn:> . :s :p :o, :o . :s :p :q .";
        let parsed = parser::parse(doc).unwrap();
        let hashes = FACT_HASHES.get();
        assert!(FactSet::unique_assertions(&parsed.facts).is_none());
        assert_eq!(FACT_HASHES.get() - hashes, 2);
        check_assertion_limits(doc, true);

        let limits = ClosureLimits {
            max_facts: 2,
            ..ClosureLimits::default()
        };
        let before = INDEX_BUILDS.get();
        let ids =
            reason_n3_with_limits(&mut Dict::new(), doc, NegationCycles::Reject, limits).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(INDEX_BUILDS.get(), before + 1);
    }

    #[test]
    fn fact_sets_hash_each_inserted_row_once_across_growth_and_deltas() {
        let iri = |i: usize| Term::Iri(format!("urn:item:{i}"));
        let pred = Term::Iri("urn:p".into());
        for size in [1, 2, 3, 4, 7, 8, 63, 257] {
            let mut doc = String::from("{ ?x <urn:p> ?y } => { ?x <urn:q> ?y } .");
            let mut expected = FxHashSet::default();
            for i in 0..size {
                doc.push_str(&format!(" <urn:item:{i}> <urn:p> <urn:item:{}> .", i + 1));
                expected.insert([iri(i), pred.clone(), iri(i + 1)]);
            }
            let start = FACT_HASHES.get();
            let (facts, steps, _) = run_closure(
                parser::parse(&doc).unwrap(),
                None,
                None,
                &Truncation::top_level(),
                StepMode::Conclusions,
                NegationCycles::Reject,
                None,
            )
            .unwrap()
            .top_level();
            let hashes = FACT_HASHES.get() - start;
            assert_eq!(steps.len(), size);
            for (row, _, _) in steps {
                assert!(expected.insert(row));
            }
            assert!(facts.iter().eq(expected.iter()));
            // Each assertion is inserted once. Every conclusion has one
            // absence probe and one insertion shared with its delta.
            // Debug builds also probe in the closing naive round.
            assert_eq!(hashes, (3 + usize::from(cfg!(debug_assertions))) * size);
        }
    }

    #[test]
    fn round_delta_preserves_set_order_through_growth() {
        let iri = |i| Term::Iri(format!("urn:{i}"));
        let mut random = rng(123);
        for size in [0, 1, 2, 3, 7, 80] {
            let mut delta = RoundDelta::default();
            let rows: Vec<_> = (0..size)
                .map(|i| SharedFact::new([iri(i), iri(99), iri(random(10))]))
                .collect();
            let mut expected = FxHashSet::default();
            for row in &rows {
                expected.insert(&**row);
                delta.push(row.clone().into());
                assert!(delta.iter().map(|f| &**f).eq(expected.iter().copied()));
            }
            assert_eq!(delta.len(), expected.len());
            assert_eq!(delta.many.capacity() == 0, size <= 1);
            assert!(delta
                .iter()
                .zip(expected)
                .all(|(a, b)| std::ptr::eq(&**a, b)));
        }
    }

    const PATH_RULE: &str = "{ ?x :p ?y . ?y :p ?z } => { ?x :p ?z } .";

    // A finite join allowance forces the regular queued evaluator. Compare
    // IDs and their terms, since both allocation and scan order are observable.
    fn check_paths(src: &str, limits: ClosureLimits, borrowed: bool) {
        let run = |dict: &mut Dict, limits| {
            dict.intern_iri("urn:b");
            dict.intern_blank("x");
            reason_n3_with_limits(dict, src, NegationCycles::Reject, limits)
        };
        let mut actual = Dict::new();
        let mut expected = Dict::new();
        let before = INDEX_BUILDS.get();
        let ids = run(&mut actual, limits);
        assert_eq!(INDEX_BUILDS.get() == before, borrowed, "{src}");
        let before = INDEX_BUILDS.get();
        let reference = run(
            &mut expected,
            ClosureLimits {
                max_total_join_rows: 1_000_000,
                ..limits
            },
        );
        assert!(INDEX_BUILDS.get() > before, "{src}");
        assert_eq!(ids, reference, "{src}");
        assert_eq!(actual.len(), expected.len());
        match ids {
            Ok(rows) => {
                for id in rows.into_iter().flatten() {
                    assert_eq!(actual.term(id), expected.term(id), "{src}");
                }
            }
            Err(e) if !borrowed => assert_eq!(e, "non-ground term in closure"),
            Err(e) => {
                assert_ne!(limits, ClosureLimits::default(), "{e}");
                assert_eq!(actual.len(), 2);
            }
        }
    }

    #[test]
    fn borrowed_paths_preserve_order_across_growth_and_duplicate_paths() {
        for rule in [PATH_RULE, "{ ?y :p ?z . ?x :p ?y } => { ?x :p ?z } ."] {
            for facts in [
                "",
                ":a :p :a, :a, :b . :b :p :a, :b .",
                ":a :p :b . :b :p :c . :c :p :d . :d :p :a .",
                "_:x :p :b, :c . :b :p :d . :c :p :d . :d :p 1, 'x'@en .",
                ":a :p :b, :b, :c . :b :p :d, :e . :c :p :d, :f . :d :p :e .",
            ] {
                let mut src = format!("@prefix : <urn:> . {facts} {rule}");
                for i in 0..16 {
                    check_paths(&src, ClosureLimits::default(), !facts.is_empty());
                    src.push_str(&format!(" :s :tag :n{i}, :n{i} ."));
                }
            }
        }
    }

    #[test]
    fn borrowed_paths_respect_closing_round_and_fact_limits() {
        let duplicates = format!("@prefix : <urn:> . :a :p :a, :a . {PATH_RULE}");
        check_paths(
            &duplicates,
            ClosureLimits {
                max_rounds: 1,
                max_facts: 1,
                ..ClosureLimits::default()
            },
            true,
        );
        let src = format!("@prefix : <urn:> . :a :p :b . :b :p :c . :c :p :d . {PATH_RULE}");
        for max_rounds in 0..=5 {
            for max_facts in 2..=6 {
                let limits = ClosureLimits {
                    max_rounds,
                    max_facts,
                    ..ClosureLimits::default()
                };
                check_paths(&src, limits, true);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        check_paths(
            &src,
            ClosureLimits {
                deadline: Some(std::time::Instant::now()),
                ..ClosureLimits::default()
            },
            true,
        );
    }

    #[test]
    fn borrowed_paths_decline_other_readers_and_non_stored_joins() {
        let src = format!(
            "@prefix : <urn:> . :a :p :b . :b :p :c . {PATH_RULE}
             {{ ?x :p ?y }} => {{ ?x :q ?y }} ."
        );
        // Only the grouped evaluator can feed a second reader of the path.
        assert!(PathPlan::detect(&parser::parse(&src).unwrap()).is_none());
        check_paths(&src, ClosureLimits::default(), true);
        let virtual_rel = src.replace(":p ", "<http://www.w3.org/1999/02/22-rdf-syntax-ns#first> ");
        check_paths(&virtual_rel, ClosureLimits::default(), false);
    }

    #[test]
    fn borrowed_paths_decline_compounds_and_non_stored_joins() {
        let facts = "@prefix : <urn:> . :a :p :b . :b :p :c .";
        let src = format!("{facts} {PATH_RULE}");
        check_paths(&src, ClosureLimits::default(), true);
        for extra in [
            ":c :p (:d) .",
            ":c :p << :a :p :b >> .",
            ":c :p { :a :p :b } .",
            "{ ?x :q ?y } <= { ?x :p ?y } .",
        ] {
            check_paths(&format!("{src} {extra}"), ClosureLimits::default(), false);
        }
        for rule in [
            "{ ?x :p ?y . ?y :q ?z } => { ?x :r ?z } .",
            "{ ?x :p ?y . ?y :p ?x } => { ?x :p ?x } .",
            "{ @forAll :mid . ?x :p :mid . :mid :p ?z } => { ?x :p ?z } .",
            "{ ?x :p ?y . ?y :p ?z } => { ?x :q ?z } .",
        ] {
            check_paths(&format!("{facts} {rule}"), ClosureLimits::default(), false);
        }
        let virtual_rel = src.replace(":p ", "<http://www.w3.org/1999/02/22-rdf-syntax-ns#first> ");
        check_paths(&virtual_rel, ClosureLimits::default(), false);
        let before = INDEX_BUILDS.get();
        let proof = reason_n3_proof_run(&mut Dict::new(), &src).unwrap();
        assert_eq!(proof.steps.len(), 1);
        assert_eq!(proof.closure_keys.len(), proof.closure.len());
        let plain = reason_n3_proof(&mut Dict::new(), &src).unwrap();
        assert_eq!(plain, (proof.closure, proof.steps));
        assert_eq!(INDEX_BUILDS.get() - before, 2);
    }

    #[test]
    fn borrowed_projections_keep_rule_and_delta_order() {
        let mut random = rng(270);
        for n in 0..96 {
            let mut src = String::from(
                "@prefix : <urn:> . _:x :p 7, 'abc'@en .
                 { ?x :p ?y } => { ?x :q ?y } .
                 { ?x :q ?y } => { ?y :r ?x } .
                 { ?x :r ?y } => { ?x :p ?y } .",
            );
            for _ in 0..n % 9 {
                let mut pred = || ["p", "q", "r", "s"][random(4) as usize];
                let (input, output) = (pred(), pred());
                let mut term = || ["?x", "?y", ":tag", "'ok'"][random(4) as usize];
                src.push_str(&format!(
                    " {{ ?x :{input} ?y }} => {{ {} :{output} {} }} .",
                    term(),
                    term()
                ));
            }
            for _ in 0..n % 23 {
                let p = ["p", "q", "r", "other"][random(4) as usize];
                let (s, o) = (random(7), random(7));
                src.push_str(&format!(" :n{s} :{p} :n{o}, :n{o} ."));
            }
            check_paths(&src, ClosureLimits::default(), true);
        }
    }

    #[test]
    fn borrowed_projections_charge_rounds_and_keep_proofs_on_the_scheduler() {
        let src = "@prefix : <urn:> . :a :p :b, :b .
            { ?x :p ?y } => { ?x :q ?y } .
            { ?x :p ?y } => { ?x :q :b } .
            { ?x :q ?y } => { ?y :r ?x } .";
        // Both assertions reach insertion. Only the first seeds the two
        // producers of q, and their shared conclusion fires just once.
        let hashes = FACT_HASHES.get();
        assert_eq!(reason_n3(&mut Dict::new(), src).unwrap().len(), 3);
        assert_eq!(FACT_HASHES.get() - hashes, 5);
        for max_rounds in 0..=5 {
            for max_facts in 0..=4 {
                check_paths(
                    src,
                    ClosureLimits {
                        max_rounds,
                        max_facts,
                        ..ClosureLimits::default()
                    },
                    true,
                );
            }
        }
        let before = INDEX_BUILDS.get();
        let proof = reason_n3_proof_run(&mut Dict::new(), src).unwrap();
        assert_eq!(proof.steps.len(), 2);
        assert_eq!(proof.closure_keys.len(), 3);
        let plain = reason_n3_proof(&mut Dict::new(), src).unwrap();
        assert_eq!(plain, (proof.closure, proof.steps));
        assert_eq!(INDEX_BUILDS.get() - before, 2);
    }

    #[test]
    fn borrowed_projections_leave_long_input_predicates_to_the_scheduler() {
        let long = "p".repeat(200);
        let src = format!(
            "@prefix : <urn:> . :a :p :b .
             {{ ?x :p ?y }} => {{ ?x :{long} ?y }} ."
        );
        check_paths(&src, ClosureLimits::default(), true);
        let chain = format!("{src} {{ ?x :{long} ?y }} => {{ ?y :r ?x }} .");
        check_paths(&chain, ClosureLimits::default(), false);

        // A single path seed needs no map growth.
        let seed = format!("{{ ?x :{long} ?y }} => {{ ?x :p ?y }} .");
        for (join, edge) in [(CHAIN_RULE, ":q"), (PATH_RULE, ":p")] {
            let facts = format!("@prefix : <urn:> . :a :{long} :b . :b {edge} :c .");
            let path = format!("{facts} {seed} {join}");
            check_paths(&path, ClosureLimits::default(), true);
            for multi in [
                format!("{path} {START_RULE}"),
                format!("{facts} {START_RULE} {join} {seed}"),
            ] {
                check_paths(&multi, ClosureLimits::default(), false);
            }
        }

        let mut sparse = format!("@prefix : <urn:> . :a :p :b . {PATH_RULE} {seed}");
        for i in 1..128 {
            sparse.push_str(&format!(" {{ ?x :seed{i} ?y }} => {{ ?x :p ?y }} ."));
        }
        check_paths(&sparse, ClosureLimits::default(), false);
    }

    #[test]
    fn borrowed_projections_require_only_simple_stored_atoms() {
        let src = "@prefix : <urn:> . :a :p :b . { ?x :p ?y } => { ?x :q ?y } .";
        check_paths(src, ClosureLimits::default(), true);
        for extra in [
            "{ ?x :q ?x } => { ?x :r ?x } .",
            "{ :a :q ?y } => { :a :r ?y } .",
            "{ ?x ?p ?y } => { ?x :r ?y } .",
            "{ ?x :q ?y } => { ?x ?y ?x } .",
            "{ ?x :q ?y } => { ?x :r ?z } .",
            "{ ?x :q ?y } => { ?x :r _:fresh } .",
            "{ ?x :q ?y } => { ?x :r ?y . ?x :s ?y } .",
            "{ ?x :r ?y } <= { ?x :q ?y } .",
            "{ @forAll :u . :u :q ?y } => { :a :r ?y } .",
            "{ ?x <http://www.w3.org/1999/02/22-rdf-syntax-ns#first> ?y } => { ?x :r ?y } .",
            ":c :p (:a :b) .",
            ":c :p << :a :q :b >> .",
            ":c :p { :d :p :e } .",
        ] {
            check_paths(&format!("{src} {extra}"), ClosureLimits::default(), false);
        }
    }

    const CHAIN_RULE: &str = "{ ?x :p ?y . ?y :q ?z } => { ?x :p ?z } .";
    const START_RULE: &str = "{ ?s :start ?o } => { ?s :p ?o } .";

    #[test]
    fn borrowed_chains_reject_non_copy_seeds_before_collecting_universals() {
        let seed = "{ @forAll :u, :v . (:u :v) <http://www.w3.org/2000/10/swap/math#sum> ?n }
                    => { :s :value ?n } .";
        for (a, b) in [(CHAIN_RULE, seed), (seed, CHAIN_RULE)] {
            let src = format!("@prefix : <urn:> . :a :p :b . :b :q :c . {a} {b}");
            let before = COLLECTED_UNIVERSALS.get();
            let err = reason_n3(&mut Dict::new(), &src).unwrap_err();
            assert_eq!(err, QUANTIFIED_ANTECEDENT);
            assert_eq!(COLLECTED_UNIVERSALS.get(), before);
        }
    }

    #[test]
    fn borrowed_paths_leave_long_index_keys_to_cached_postings() {
        let reverse = "{ ?y :p ?z . ?x :q ?y } => { ?x :p ?z } .";
        let long = "v".repeat(256);
        for (rule, edge, borrowed) in [
            (CHAIN_RULE, format!(":{long} :q :b"), false),
            (reverse, format!(":a :q :{long}"), false),
            (reverse, format!(":a :q 'x'^^:{long}"), false),
            (PATH_RULE, format!(":{long} :p :b"), false),
            (PATH_RULE, format!(":a :p '{long}'"), false),
            (CHAIN_RULE, format!(":b :q :{long}"), true),
            (reverse, format!(":{long} :q :a"), true),
        ] {
            let src = format!("@prefix : <urn:> . {edge} . :a :p :b . :b :q :c . {rule}");
            check_paths(&src, ClosureLimits::default(), borrowed);
        }
    }

    #[test]
    fn borrowed_chains_decline_fixed_edges_first_or_missing_starts() {
        let edges = "@prefix : <urn:> . :b :q :a . :c :q :a .";
        let fixed_first = "{ ?y :q ?z . ?x :p ?y } => { ?x :p ?z } .";
        for doc in [
            format!("{edges} {fixed_first} :i :p :c, :a ."),
            format!("{edges} {fixed_first}"),
            format!("{edges} {CHAIN_RULE}"),
            format!("{edges} {START_RULE} {CHAIN_RULE} :p :other :start ."),
        ] {
            check_paths(&doc, ClosureLimits::default(), false);
        }
    }

    #[test]
    fn borrowed_chains_leave_late_starts_to_the_scheduler() {
        let edges = ":b :q :c . ".repeat(64);
        for start in [
            ":i :p :b .".to_owned(),
            format!("{START_RULE} :i :start :b ."),
        ] {
            for (first, last, borrowed) in [(&start, &edges, true), (&edges, &start, false)] {
                let src = format!("@prefix : <urn:> . {CHAIN_RULE} {first} {last}");
                check_paths(&src, ClosureLimits::default(), borrowed);
            }
        }
    }

    #[test]
    fn borrowed_chains_preserve_firing_order_in_both_directions() {
        // Fill the global set just before the last duplicate arrives.
        // The new conclusion can be inline or in a multi-row delta.
        let mut capacity = FxHashSet::<[Term; 3]>::default();
        capacity.reserve(12);
        for (other, used) in [("", 5), (":a :q :other .", 7)] {
            let mut doc = format!(
                "@prefix : <urn:> . {CHAIN_RULE}
                 :s :p :a, :b . {other} :a :q :z . :b :q :z ."
            );
            for i in used..capacity.capacity() {
                doc.push_str(&format!(" :s :tag :n{i} ."));
            }
            check_paths(&doc, ClosureLimits::default(), true);
        }

        let mut random = rng(265);
        for (path, edge) in [("?x :p ?y", "?y :q ?z"), ("?y :p ?z", "?x :q ?y")] {
            for (a, b, borrowed) in [(path, edge, true), (edge, path, false)] {
                let chain = format!("{{ {a} . {b} }} => {{ ?x :p ?z }} .");
                for i in 0..48 {
                    let mut src = String::from("@prefix : <urn:> . _:x :start :b . :b :q 7 .");
                    let seed = match i % 3 {
                        0 => ":a :p :b .".to_owned(),
                        1 => START_RULE.to_owned(),
                        _ => START_RULE.replace(":start", ":q"),
                    };
                    if i % 2 == 0 {
                        src.push_str(&format!(" {seed} {chain}"));
                    } else {
                        src.push_str(&format!(" {chain} {seed}"));
                    }
                    // Shared endpoints, cycles, assertions also produced by rules,
                    // and duplicate assertions at different table capacities.
                    for _ in 0..(i + 3) {
                        let p = ["p", "q", "q", "start"][random(4) as usize];
                        let (s, o) = (random(8), random(8));
                        src.push_str(&format!(" :n{s} :{p} :n{o}, :n{o} ."));
                    }
                    check_paths(&src, ClosureLimits::default(), borrowed);
                }
            }
        }
    }

    #[test]
    fn borrowed_chains_charge_separate_seed_and_extension_rounds() {
        let src = format!(
            "@prefix : <urn:> . {START_RULE} {CHAIN_RULE}
            :a :start :b, :b . :b :q :c . :c :q :d . :d :q :b ."
        );
        for max_rounds in 1..=6 {
            for max_facts in 4..=7 {
                check_paths(
                    &src,
                    ClosureLimits {
                        max_rounds,
                        max_facts,
                        ..ClosureLimits::default()
                    },
                    true,
                );
            }
        }
        let mut dict = Dict::new();
        let limits = ClosureLimits {
            max_join_rows: 0,
            ..ClosureLimits::default()
        };
        let error =
            reason_n3_with_limits(&mut dict, &src, NegationCycles::Reject, limits).unwrap_err();
        assert!(error.contains("max_join_rows"), "{error}");
        assert!(dict.is_empty());
    }

    #[test]
    fn borrowed_chains_require_fixed_edges_and_simple_seed_copies() {
        check_chain_seeds(
            "@prefix : <urn:> . :a :start :b . :b :q :c . :c :q :d . :s :p :b .",
            true,
        );
    }

    #[test]
    fn borrowed_chains_require_fixed_edges_and_simple_projections() {
        // Only the seed can supply a start in this document.
        check_chain_seeds(
            "@prefix : <urn:> . :a :start :b . :b :q :c . :c :q :d .",
            false,
        );
    }

    fn check_chain_seeds(facts: &str, has_path: bool) {
        let src = format!("{facts} {CHAIN_RULE}");
        check_paths(&src, ClosureLimits::default(), has_path);
        // An identity projection reads the growing path. It cannot seed it.
        let reader = format!("{src} {{ ?s :p ?o }} => {{ ?s :p ?o }} .");
        assert!(PathPlan::detect(&parser::parse(&reader).unwrap()).is_none());
        check_paths(&reader, ClosureLimits::default(), has_path);
        for seed in [
            START_RULE,
            "{ ?s :start ?o } => { ?o :p ?s } .",
            "{ ?s :start ?o } => { ?s :p :constant } .",
        ] {
            check_paths(&format!("{src} {seed}"), ClosureLimits::default(), true);
        }
        for extra in [
            "{ ?s :start ?o } => { ?s :q ?o } .",
            "{ ?s :start ?s } => { ?s :p ?s } .",
            "{ ?s :start ?o } => { ?s :p ?o . ?s :r ?o } .",
            "{ ?s :start :b } => { ?s :p :b } .",
            "{ ?s :p ?o } <= { ?s :start ?o } .",
            "{ ?s :start ?o } => { ?s :p ?o } . :b :q (:c) .",
        ] {
            check_paths(&format!("{src} {extra}"), ClosureLimits::default(), false);
        }
        let transitive = format!("{facts} {START_RULE} {PATH_RULE}");
        check_paths(&transitive, ClosureLimits::default(), true);
        let virtual_edge = src.replace(":q ", "<http://www.w3.org/1999/02/22-rdf-syntax-ns#rest> ");
        check_paths(&virtual_edge, ClosureLimits::default(), false);
    }

    #[test]
    fn seeded_transitive_leaves_long_generator_keys_to_cached_postings() {
        let long = "v".repeat(256);
        for (fact, head) in [
            (format!(":{long} :start :b"), "?s :p ?o".to_owned()),
            (format!(":a :start '{long}'"), "?o :p ?s".to_owned()),
            (":a :start :b".to_owned(), format!("?s :p :{long}")),
        ] {
            let src = format!(
                "@prefix : <urn:> . {fact} . :b :q :c .
                 {{ ?s :start ?o }} => {{ {head} }} ."
            );
            check_paths(
                &format!("{src} {PATH_RULE}"),
                ClosureLimits::default(),
                false,
            );
            // Only the fixed q edges are indexed in a non-transitive chain.
            check_paths(
                &format!("{src} {CHAIN_RULE}"),
                ClosureLimits::default(),
                true,
            );
        }
    }

    #[test]
    fn seeded_transitive_bounds_seed_checks_for_unrelated_long_literals() {
        let description = format!(" :item :label '{}'@en .", "v".repeat(256));
        for (seeds, borrow_with_label) in [(1, true), (2, false), (512, false)] {
            let mut src = format!("@prefix : <urn:> . :a :seed0 :b . :b :p :c . {PATH_RULE}");
            for i in 0..seeds {
                src.push_str(&format!(" {{ ?s :seed{i} ?o }} => {{ ?s :p ?o }} ."));
            }
            check_paths(&src, ClosureLimits::default(), true);
            src.push_str(&description);
            check_paths(&src, ClosureLimits::default(), borrow_with_label);
        }
    }

    #[test]
    fn seeded_transitive_keeps_generator_and_reverse_index_order() {
        let mut random = rng(280);
        for i in 0..144 {
            let mut src = String::from(
                "@prefix : <urn:> . _:a :p :n0 . :n0 :p :n1 .
                 :n1 :p :n2 . :n2 :start :n3 . :n3 :p 2, 'ok'@en .",
            );
            // One edge can be asserted, projected by several rules and
            // derived through a path. Vary which derivation arrives first.
            for _ in 0..i % 31 {
                let p = ["p", "start", "reverse", "other"][random(4) as usize];
                let (s, o) = (random(7), random(7));
                src.push_str(&format!(" :n{s} :{p} :n{o}, :n{o} ."));
            }
            let join = match i % 6 {
                0 => CHAIN_RULE,
                1 => "{ ?y :p ?z . ?x :q ?y } => { ?x :p ?z } .",
                2 => "{ ?y :p ?z . ?x :p ?y } => { ?x :p ?z } .",
                _ => PATH_RULE,
            };
            let mut rules = vec![
                START_RULE,
                "{ ?s :reverse ?o } => { ?o :p ?s } .",
                "{ ?s :other ?o } => { ?s :p :n2 } .",
            ];
            rules.insert(random(4) as usize, join);
            src.push_str(" :n0 :start :n2 . :n2 :reverse :n0 . :n2 :q :n4 . ");
            src.push_str(&rules.join(" "));
            check_paths(&src, ClosureLimits::default(), true);
        }
    }

    #[test]
    fn seeded_transitive_charges_rounds_before_publishing() {
        // The bridge must extend both the asserted and newly derived
        // incoming paths. It cannot do so until the second round.
        let src = format!(
            "@prefix : <urn:> . :a :p :b . :b :p :c . :c :start :d, :d .
             :d :p :e . {PATH_RULE} {START_RULE}"
        );
        for max_rounds in 0..=6 {
            for max_facts in 4..=12 {
                check_paths(
                    &src,
                    ClosureLimits {
                        max_rounds,
                        max_facts,
                        ..ClosureLimits::default()
                    },
                    true,
                );
            }
        }
        let before = INDEX_BUILDS.get();
        let proof = reason_n3_proof_run(&mut Dict::new(), &src).unwrap();
        assert_eq!(proof.steps.len(), 7);
        assert_eq!(proof.closure_keys.len(), 11);
        assert_eq!(INDEX_BUILDS.get() - before, 1);
    }

    #[test]
    fn seeded_transitive_only_reads_fixed_projections() {
        let src = format!("@prefix : <urn:> . :a :start :b . :b :p :c . {START_RULE} {PATH_RULE}");
        check_paths(&src, ClosureLimits::default(), true);
        for extra in [
            "{ ?x :p ?y } => { ?y :p ?x } .",
            "{ ?x :r ?y } => { ?x :start ?y } .",
            "{ ?x :p ?y . ?y :q ?z } => { ?x :p ?z } .",
            "{ ?x :start ?x } => { ?x :p ?x } .",
            "{ ?x :start ?y } => { _:b :p ?x } .",
            "{ ?x :start ?y } <= { ?x :r ?y } .",
            ":s :q (:one :two) .",
        ] {
            check_paths(&format!("{src} {extra}"), ClosureLimits::default(), false);
        }
    }

    #[test]
    fn grouped_paths_leave_long_predicates_and_late_starts_to_the_scheduler() {
        let long = "x".repeat(256);
        let facts = "@prefix : <urn:> . :a :p :b . :b :q :c .";
        let reader = "{ ?s :p ?o } => { ?s :seen ?o } .";
        let src = format!("{facts} {CHAIN_RULE} {reader}");
        check_paths(&src, ClosureLimits::default(), true);
        for doc in [
            format!("{src} {{ ?x :{long} ?y }} => {{ ?x :seen ?y }} ."),
            format!("{facts} {reader} {{ ?x :p ?y . ?y :{long} ?z }} => {{ ?x :p ?z }} ."),
            format!("{facts} {reader} {{ ?y :q ?z . ?x :p ?y }} => {{ ?x :p ?z }} ."),
            format!("{src} {{ ?x :r ?y . ?y :q ?z }} => {{ ?x :r ?z }} ."),
            format!(
                "@prefix : <urn:> . {} :a :p :b . {CHAIN_RULE} {reader}",
                ":b :q :c . ".repeat(16)
            ),
        ] {
            check_paths(&doc, ClosureLimits::default(), false);
        }
    }

    #[test]
    fn grouped_paths_leave_many_inactive_paths_to_the_scheduler() {
        let mut src =
            format!("@prefix : <urn:> . :start :p :a . :a :q :b . :b :q :c . {CHAIN_RULE}");
        for i in 1..=64 {
            src.push(' ');
            src.push_str(&CHAIN_RULE.replace(":q", &format!(":edge{i}")));
            if matches!(i, 1 | 15 | 16 | 64) {
                check_paths(&src, ClosureLimits::default(), i < 16);
            }
        }
        // A late rule can still extend the path after the active rule fires.
        src.push_str(" :c :edge64 :d .");
        check_paths(&src, ClosureLimits::default(), false);
        let (dict, facts) = closure(&src);
        assert!(has(&dict, &facts, "urn:start", "urn:p", "urn:d"));
    }

    #[test]
    fn grouped_paths_reserve_only_after_distinct_index_keys() {
        let nodes: Vec<_> = (0..128).map(|i| Term::Iri(format!("urn:n{i}"))).collect();
        for width in [1, 32, 64] {
            let mut edges = HashMap::new();
            for (i, end) in nodes.iter().enumerate() {
                PathEdges::record(&mut edges, &nodes[i % width], end, nodes.len());
            }
            assert_eq!(edges.len(), width);
            assert_eq!(edges.capacity() >= nodes.len(), width >= 32);
            for (i, start) in nodes[..width].iter().enumerate() {
                let expected: Vec<_> = nodes.iter().skip(i).step_by(width).collect();
                assert_eq!(edges[start].as_slice(), expected);
            }
        }
    }

    #[test]
    fn grouped_paths_match_rule_order_and_both_seed_orders() {
        // On a branching relation the global generator scan and the
        // predicate's insertion order can give different dictionary IDs.
        let mut fan = format!(
            "@prefix : <urn:> . :a :p :b . :b :p :hub . :x :t :a .
             :a :q :b . :b :q :hub . {PATH_RULE}
             {{ ?y :q ?z . ?x :t ?y }} => {{ ?x :t ?z }} ."
        );
        for i in 0..24 {
            fan.push_str(&format!(" :hub :p :leaf{i}, :leaf{i} ."));
            check_paths(&fan, ClosureLimits::default(), true);
        }

        let mut random = rng(290);
        for i in 0..180 {
            let mut src = String::from(
                "@prefix : <urn:> . :a :p :b, :b . :b :q :c . :c :q :d . :d :q 1 .
                 :e :r :f, :g . :f :r :g . :g :r :h . :h :r :i . _:x :r :a .
                 :d :back 'ok'@en . :b :seed :c .",
            );
            for _ in 0..i % 37 {
                let p = ["p", "q", "r", "back", "seed", "unused"][random(6) as usize];
                let (s, o) = (random(8), random(8));
                src.push_str(&format!(" :n{s} :{p} :n{o}, :n{o} ."));
            }
            let mut rules = vec![
                CHAIN_RULE,
                "{ ?x :r ?y . ?y :r ?z } => { ?x :r ?z } .",
                "{ ?x :r ?y } => { ?x :p ?y } .",
                "{ ?x :p ?y } => { ?y :seen :tag } .",
                "{ ?x :seed ?y } => { ?x :p ?y } .",
                "{ ?y :back ?z . ?x :q ?y } => { ?x :back ?z } .",
            ];
            rules.push(match i % 4 {
                0 => "{ ?y :r ?z . ?x :r ?y } => { ?x :r ?z } .",
                1 => "{ ?y :q ?z . ?x :p ?y } => { ?x :p ?z } .",
                2 => "{ ?x :q ?y . ?y :back ?z } => { ?x :back ?z } .",
                _ => "{ ?x :back ?y } => { ?y :p ?x } .",
            });
            for n in (1..rules.len()).rev() {
                rules.swap(n, random((n + 1) as u64) as usize);
            }
            src.push_str(&rules.join(" "));
            check_paths(&src, ClosureLimits::default(), true);
        }
    }

    #[test]
    fn grouped_paths_freeze_all_relations_until_the_next_round() {
        let src = format!(
            "@prefix : <urn:> . :a :r :b . :b :r :c . :c :q :d .
             {{ ?x :r ?y . ?y :r ?z }} => {{ ?x :r ?z }} .
             {{ ?x :r ?y }} => {{ ?x :p ?y }} . {CHAIN_RULE}"
        );
        // Hash each assertion and candidate once. The two directions
        // both derive a-r-c, but later rounds see only the new rows.
        let hashes = FACT_HASHES.get();
        assert_eq!(reason_n3(&mut Dict::new(), &src).unwrap().len(), 9);
        assert_eq!(FACT_HASHES.get() - hashes, 10);
        for max_rounds in 0..=6 {
            for max_facts in 2..=10 {
                check_paths(
                    &src,
                    ClosureLimits {
                        max_rounds,
                        max_facts,
                        ..ClosureLimits::default()
                    },
                    true,
                );
            }
        }
        let before = INDEX_BUILDS.get();
        let proof = reason_n3_proof_run(&mut Dict::new(), &src).unwrap();
        assert_eq!(proof.closure.len(), 9);
        assert_eq!(proof.steps.len(), 6);
        assert_eq!(INDEX_BUILDS.get() - before, 1);
    }

    #[test]
    fn grouped_paths_decline_changing_edges_and_new_generators() {
        let src = format!(
            "@prefix : <urn:> . :a :p :b . :b :q :c . :c :r :d .
             {CHAIN_RULE} {{ ?x :r ?y . ?y :r ?z }} => {{ ?x :r ?z }} ."
        );
        check_paths(&src, ClosureLimits::default(), true);
        let long = "x".repeat(256);
        check_paths(
            &format!("{src} :{long} :q :b ."),
            ClosureLimits::default(),
            false,
        );
        check_paths(
            &format!("{src} {{ ?x :p ?y }} => {{ ?x :{long} ?y }} ."),
            ClosureLimits::default(),
            false,
        );
        for extra in [
            "{ ?x :p ?y } => { ?x :q ?y } .",
            "{ ?x :q ?y . ?y :q ?z } => { ?x :q ?z } .",
            "{ ?x :p ?y } => { ?x :r ?y } .",
            "{ ?x :r ?y . ?y :q ?z } => { ?x :r ?z } .",
            "{ ?x :p ?y . ?y :r ?z } => { ?x :p ?z } .",
            "{ ?x :p ?y . ?y :q ?z } => { ?x :other ?z } .",
            "{ ?x :p ?y . ?y :q ?x } => { ?x :p ?x } .",
            "{ ?s :p ?o } <= { ?s :r ?o } .",
            ":a :q (:b) .",
        ] {
            check_paths(&format!("{src} {extra}"), ClosureLimits::default(), false);
        }
    }

    #[test]
    fn streamed_transitivity_matches_queued_scans_and_predicate_order() {
        let run = |src: &str, limits| {
            let (facts, steps, _) = run_closure(
                parser::parse(src).unwrap(),
                None,
                None,
                &Truncation::top_level_with(limits),
                StepMode::None,
                NegationCycles::Reject,
                None,
            )
            .unwrap()
            .top_level();
            let pred = &facts.p[&Term::Iri("urn:p".into())];
            let indexed = pred.objects.positions.get().is_some();
            let rows = pred.rows.clone();
            ((facts.into_rows(), rows, steps), indexed)
        };
        let metered = ClosureLimits {
            max_total_join_rows: 10_000,
            ..ClosureLimits::default()
        };
        for body in ["?x :p ?y . ?y :p ?z", "?y :p ?z . ?x :p ?y"] {
            for (edges, fresh) in [
                (":a :p :b . :b :p :c .", 1),
                // A repeated path belongs to this round's multi-row delta.
                (":a :p :b . :b :p :c, :d .", 2),
                // The next round reaches :d and :e but :a :p :f was asserted.
                (":a :p :b, :f . :b :p :c . :c :p :d, :e, :f .", 6),
                (":a :p :b . :b :p :c . :c :p :a .", 6),
                (":a :p :b, :c . :b :p :d . :c :p :d . :d :p :e .", 4),
                ("_:x :p (:a) . (:a) :p :b . :b :p 1 .", 3),
                (":a :p :a, :b . :b :p :a, :b .", 0),
            ] {
                // Vary the spare capacity when an old or same-round duplicate arrives.
                let mut src =
                    format!("@prefix : <urn:> . {edges} {{ {body} }} => {{ ?x :p ?z }} .");
                for i in 0..14 {
                    let streamed = STREAMED_ROWS.get();
                    let probes = STREAM_PROBES.get();
                    let (expected, _) = run(&src, metered);
                    assert_eq!(STREAM_PROBES.get(), probes);
                    assert_eq!(STREAMED_ROWS.get(), streamed);
                    let (actual, indexed) = run(&src, ClosureLimits::default());
                    assert_eq!(actual, expected, "{src}");
                    assert_eq!(STREAMED_ROWS.get() - streamed, fresh, "{src}");
                    // Only a full debug closing scan rebuilds the reverse index.
                    assert_eq!(indexed, fresh > 0 && cfg!(debug_assertions));
                    if fresh == 0 {
                        assert!(STREAM_PROBES.get() > probes);
                    }
                    src.push_str(&format!(" :s :tag :n{i} ."));
                }
            }
        }
    }

    #[test]
    fn each_transitive_predicate_has_its_own_paths() {
        // Three transitive predicates over the same nodes, one of them stated twice, with and
        // without a rule that adds edges.
        let rule = |p: &str| format!("{{ ?x :{p} ?y . ?y :{p} ?z }} => {{ ?x :{p} ?z }} .\n");
        let rules = [rule("p"), rule("q"), rule("p"), rule("r")].concat();
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        for round in 0..200 {
            let mut edges = FxHashSet::default();
            for _ in 0..12 {
                state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
                let pick = |shift: u32, n: u64| ((state >> shift) % n) as usize;
                edges.insert((pick(33, 6), pick(40, 4), pick(47, 6)));
            }
            let mut src = format!("@prefix : <urn:> .\n{rules}");
            for (x, p, y) in &edges {
                src += &format!(":n{x} :{} :n{y} .\n", ["p", "q", "r", "s"][*p]);
            }
            let mut expected = edges;
            if round % 2 == 1 {
                src += "{ ?x :s ?y } => { ?x :q ?y } .\n";
                let copies: Vec<_> = expected.iter().filter(|e| e.1 == 3).copied().collect();
                expected.extend(copies.into_iter().map(|(x, _, y)| (x, 1, y)));
            }
            loop {
                let known: Vec<_> = expected.iter().filter(|e| e.1 < 3).copied().collect();
                let steps = known.iter().flat_map(|&(x, p, y)| {
                    known.iter().filter(move |e| (e.0, e.1) == (y, p)).map(move |e| (x, p, e.2))
                });
                let before = expected.len();
                expected.extend(steps);
                if expected.len() == before {
                    break;
                }
            }
            let facts = reason_n3_terms(&src, None).unwrap().facts;
            let name = |t: String| Term::Iri(format!("urn:{t}"));
            for (x, p, y) in &expected {
                let p = name(["p", "q", "r", "s"][*p].into());
                assert!(facts.contains(&[name(format!("n{x}")), p, name(format!("n{y}"))]), "{src}");
            }
            assert_eq!(facts.len(), expected.len(), "{src}");
        }
    }

    #[test]
    fn streamed_transitivity_borrows_shared_paths_only_without_other_readers() {
        let mut src = format!("@prefix : <urn:> . {PATH_RULE}");
        for i in 0..30 {
            src.push_str(&format!(" :a :p :b{i} . :b{i} :p :c ."));
        }
        let streamed = STREAMED_ROWS.get();
        let copies = STREAM_COPIES.get();
        let probes = STREAM_PROBES.get();
        assert_eq!(reason_n3(&mut Dict::new(), &src).unwrap().len(), 61);
        assert_eq!(STREAM_COPIES.get(), copies);
        // An unrelated list keeps the closure on the owned streaming path.
        let mixed = format!("{src} :a :meta () .");
        assert_eq!(reason_n3(&mut Dict::new(), &mixed).unwrap().len(), 62);
        assert_eq!(STREAMED_ROWS.get() - streamed, 1);
        assert!(STREAM_COPIES.get() - copies <= 2);
        assert!((58..=60).contains(&(STREAM_PROBES.get() - probes)));

        let before = STREAM_PROBES.get();
        let limits = ClosureLimits {
            max_join_rows: 59,
            ..ClosureLimits::default()
        };
        assert!(
            reason_n3_with_limits(&mut Dict::new(), &src, NegationCycles::Reject, limits)
                .unwrap_err()
                .contains("max_join_rows")
        );
        for extra in [
            "{ ?x :absent ?y } => { ?x :p ?y } .",
            "{ ?x :q ?y . ?y :q ?z } => { ?x :q ?z } .",
            "{ ?x :q ?y } <= { ?x :missing ?y } .",
        ] {
            let doc = format!("{src} {extra}");
            assert_eq!(reason_n3(&mut Dict::new(), &doc).unwrap().len(), 61);
        }
        let query = "@prefix : <urn:> . { :a :p :c } => { :a :reaches :c } .";
        assert_eq!(reason_n3_query_terms(&src, query).unwrap().len(), 1);
        assert_eq!(reason_n3_terms(&src, None).unwrap().derived.len(), 1);
        assert_eq!(
            reason_n3_proof_run(&mut Dict::new(), &src)
                .unwrap()
                .steps
                .len(),
            1
        );
        assert_eq!(STREAM_PROBES.get(), before);
    }

    // Count actual predicate index probes, including misses, with the same hasher.
    #[derive(Default)]
    pub(super) struct CountPredicateHashes;

    impl std::hash::BuildHasher for CountPredicateHashes {
        type Hasher = rustc_hash::FxHasher;

        fn build_hasher(&self) -> Self::Hasher {
            PREDICATE_HASHES.set(PREDICATE_HASHES.get() + 1);
            Self::Hasher::default()
        }
    }

    #[test]
    fn queued_transitivity_skips_unrelated_predicates() {
        let run = |src: &str| {
            let before = PREDICATE_HASHES.get();
            let closure = reason_n3_terms(src, None).unwrap();
            (closure, PREDICATE_HASHES.get() - before)
        };
        let facts = "@prefix : <urn:> . :root :reaches :a .
                     :a :next :b . :b :next :c . :c :next :d .";
        let rule = "{ ?x :p ?y . ?y :p ?z } => { ?x :p ?z } .";
        // Streaming can stop immediately when the predicate is absent.
        let idle = reason_n3(&mut Dict::new(), &format!("{facts} {rule}")).unwrap();
        assert_eq!(idle.len(), 4);

        // In a mixed program the other rule keeps producing unrelated deltas.
        let src = format!("{facts} {{ ?s :reaches ?x . ?x :next ?y }} => {{ ?s :reaches ?y }} .");
        let (expected, hashes) = run(&src);
        assert_eq!(expected.derived.len(), 3);
        assert!(hashes > 0);
        let (actual, mixed_hashes) = run(&format!("{src} {rule}"));
        assert_eq!(actual.facts, expected.facts);
        assert_eq!(actual.derived, expected.derived);
        assert_eq!(mixed_hashes, hashes);
    }

    #[test]
    fn transitive_deltas_do_not_extend_the_seed_object_index() {
        let run = |src: &str| {
            let before = OBJECT_UPDATES.get();
            let closure = reason_n3_terms(src, None).unwrap();
            (
                OBJECT_UPDATES.get() - before,
                closure.facts,
                closure.derived,
            )
        };
        let path = "@prefix : <urn:ex:> . :a :p :b . :b :p :c . :c :p :d .
                    { ?x :p ?y . ?y :p ?z } => { ?x :p ?z } .";
        for extra in [
            "",
            ":d :p :a .",
            ":a :p :c . :b :p :d .",
            "{ ?y :p ?z . ?x :p ?y } => { ?x :p ?z } .",
            ":x :q :y . :y :q :z . { ?x :q ?y . ?y :q ?z } => { ?x :q ?z } .",
        ] {
            let src = format!("{path} {extra}");
            let (updates, facts, derived) = run(&src);
            let mixed = format!("{src} {{ ?x :absent ?y }} => {{ ?x :p ?y }} .");
            let (maintained, reference, steps) = run(&mixed);
            assert_eq!(facts, reference);
            assert_eq!(derived, steps);
            assert!(maintained > 0);
            assert_eq!(updates, 0, "{src}");
        }

        // The initial round alone must charge both directions.
        let limits = ClosureLimits {
            max_join_rows: 3,
            ..ClosureLimits::default()
        };
        assert!(
            reason_n3_with_limits(&mut Dict::new(), path, NegationCycles::Reject, limits)
                .unwrap_err()
                .contains("max_join_rows")
        );

        // The query forces a full closing round. It charges three forward
        // and three backward matches, extending only the original edges.
        let query = |max_join_rows| {
            let cuts = Truncation::top_level_with(ClosureLimits {
                max_join_rows,
                ..ClosureLimits::default()
            });
            query_terms_in(
                path,
                "@prefix : <urn:ex:> . { ?x :p :d } => { ?x :reaches :d } .",
                cuts,
            )
        };
        let before = OBJECT_UPDATES.get();
        assert_eq!(query(6).unwrap().len(), 3);
        assert!(OBJECT_UPDATES.get() > before);
        assert!(query(5).unwrap_err().contains("max_join_rows"));
    }

    #[test]
    fn transitive_rounds_match_generator_tracking_with_ordered_proofs() {
        let run = |src: &str, mode| {
            let before = GENERATOR_MARKS.get();
            let (facts, steps, _) = run_closure(
                parser::parse(src).unwrap(),
                None,
                None,
                &Truncation::top_level(),
                mode,
                NegationCycles::Reject,
                None,
            )
            .unwrap()
            .top_level();
            (GENERATOR_MARKS.get() - before, (facts.into_rows(), steps))
        };
        let before = DEFERRED_PROBES.get();
        for edges in [
            ":a :p :b . :b :p :c .",
            ":a :p :b . :b :p :c . :c :p :d . :d :p :e . :e :p :f .",
            ":a :p :b, :c . :b :p :d . :c :p :d . :d :p :e .",
            ":a :p :b . :b :p :c . :c :p :a . :x :q :y . :y :q :z .",
        ] {
            let src = format!(
                "@prefix : <urn:ex:> . {edges}
                 {{ ?x :p ?y . ?y :p ?z }} => {{ ?x :p ?z }} .
                 {{ ?y :q ?z . ?x :q ?y }} => {{ ?x :q ?z }} ."
            );
            // The extra producer forces tracking without changing the graph.
            let mixed = format!("{src} {{ ?x :absent ?y }} => {{ ?x :p ?y }} .");
            for mode in [StepMode::None, StepMode::Conclusions, StepMode::Full] {
                let deferred = DEFERRED_PROBES.get();
                let (marked, reference) = run(&mixed, mode);
                assert_eq!(DEFERRED_PROBES.get(), deferred);
                assert!(marked > 0);
                let (marked, actual) = run(&src, mode);
                assert_eq!(marked, 0);
                assert_eq!(actual, reference);
            }
        }
        assert!(DEFERRED_PROBES.get() > before);

        // A generator derived on its own must extend existing paths in
        // both directions when it seeds the next round.
        let src = "@prefix : <urn:ex:> . :a :p :b . :c :p :d . :b :bridge :c .
                   { ?x :p ?y . ?y :p ?z } => { ?x :p ?z } .
                   { ?x :bridge ?y } => { ?x :p ?y } .";
        let (_, (_, steps)) = run(src, StepMode::Full);
        let edge = |s, o| [s, "p", o].map(|v| Term::Iri(format!("urn:ex:{v}")));
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].0, edge("b", "c"));
        assert_eq!(steps[3].0, edge("a", "d"));
        assert_eq!(
            steps[3].2,
            [
                Evidence::Fact(edge("a", "c")),
                Evidence::Fact(edge("c", "d"))
            ]
        );
    }

    #[test]
    fn full_and_predicate_scans_share_asserted_and_derived_rows() {
        let mut src = String::from(
            "@prefix : <http://ex/> . :n0 :edge :n1 . :n0 :tag ( :a :b ) .
             { ?x :edge ?y } => { ?x :path ?y } .
             { ?x :edge ?y . ?y :edge ?z } => { ?x :path ?z } .
             { ?x :path ?y . ?y :path ?z } => { ?x :path ?z } .",
        );
        for i in 0..12 {
            src.push_str(&format!(" :n{i} :edge :n{} .", i + 1));
        }
        let parsed = parser::parse(&src).unwrap();
        let mut inserted = parsed.facts.clone();
        let (index, steps, _) = run_closure(
            parsed,
            None,
            None,
            &Truncation::top_level(),
            StepMode::Conclusions,
            NegationCycles::Reject,
            None,
        )
        .unwrap()
        .top_level();
        assert_eq!(steps.len(), 12 * 13 / 2);
        inserted.extend(steps.into_iter().map(|(row, _, _)| row));

        // Replay the insertion order into an owned set, including the duplicate
        // assertion and enough derived paths to force several table growths.
        let mut owned = FxHashSet::default();
        inserted.retain(|row| owned.insert(row.clone()));
        let v = Term::Var("v".into());
        let scan = |pred: &Term| {
            let mut rows = Vec::new();
            let var = BoundTerm::new(v.clone());
            assert!(index.visit_candidates(
                &var,
                pred,
                &var,
                |_, _| {},
                |row| {
                    rows.push(&**row);
                    true
                }
            ));
            rows
        };
        let full = scan(&v);
        assert!(full.iter().copied().eq(owned.iter()));
        for pred in index.p.keys() {
            let rows = scan(pred);
            assert!(rows
                .iter()
                .copied()
                .eq(inserted.iter().filter(|r| &r[1] == pred)));
            for row in rows {
                assert!(full.iter().any(|&f| std::ptr::eq(f, row)));
            }
        }
        // Taking the closure moves the original strings into the result.
        let predicate_ptr = |row: &[Term; 3]| match &row[1] {
            Term::Iri(iri) => iri.as_ptr(),
            _ => unreachable!(),
        };
        let pointers: Vec<_> = index.iter().map(predicate_ptr).collect();
        let rows = index.into_rows();
        assert!(rows.iter().eq(owned.iter()));
        assert!(rows.iter().map(predicate_ptr).eq(pointers));
    }

    #[test]
    fn posting_keys_borrow_the_first_match_as_fanout_grows() {
        fn check<const C: usize>(index: &Postings<C>, rows: &[SharedFact], term: &Term) {
            let expected: Vec<_> = rows.iter().filter(|r| r[C] == *term).collect();
            let probe = BoundTerm::new(term.clone());
            let mut matches = index.matching(rows, &probe);
            for (i, row) in expected.iter().enumerate() {
                assert_eq!(matches.len(), expected.len() - i);
                assert!(std::ptr::eq(matches.next().unwrap(), *row));
            }
            assert_eq!(matches.next(), None);
            let entry = index.positions.get().unwrap().get_key_value(&probe);
            if let Some(first) = expected.first() {
                let (key, positions) = entry.unwrap();
                let borrowed = key.term();
                assert!(std::ptr::eq(borrowed, &first[C]));
                assert_eq!(matches!(positions, Positions::One(_)), expected.len() == 1);
            } else {
                assert!(entry.is_none());
            }
        }

        let p = Term::Iri("urn:p".into());
        let a = Term::Iri("a".into());
        let b = Term::Blank("a".into());
        let triple = [a.clone(), p.clone(), b.clone()];
        let terms = [
            a.clone(),
            b.clone(),
            Term::Lit("a".into(), "urn:dt".into(), None),
            Term::Lit("a".into(), "urn:dt".into(), Some("fr".into())),
            Term::Var("a".into()),
            Term::List(vec![a, b]),
            Term::Triple(Box::new(triple.clone())),
            Term::Formula(vec![triple]),
        ];
        let mut facts = FactIndex::default();
        for offset in 0..terms.len() {
            for (i, term) in terms.iter().enumerate() {
                let other = &terms[(i + offset) % terms.len()];
                assert!(facts.insert(SharedFact::new([term.clone(), p.clone(), other.clone()])));
            }
            let pred = &facts.p[&p];
            for key in terms.iter().chain([&p]) {
                check(&pred.subjects, &pred.rows, key);
                check(&pred.objects, &pred.rows, key);
            }
        }

        // Delay the first probe until many rows share a single endpoint.
        // This direction should decline the per-row capacity reservation.
        let key = Term::Iri("urn:shared".into());
        let facts = FactIndex::from_iter(
            (0..128).map(|i| [Term::Iri(format!("urn:{i}")), p.clone(), key.clone()]),
        );
        let pred = &facts.p[&p];
        check(&pred.objects, &pred.rows, &key);
        assert!(pred.objects.positions.get().unwrap().capacity() < pred.rows.len());
    }

    #[test]
    fn candidate_probes_borrow_rows_and_track_later_insertions() {
        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        let (p, q, a, b, c) = (iri("p"), iri("q"), iri("a"), iri("b"), iri("c"));
        let v = Term::Var("v".into());
        let probe = |ix: &FactIndex, s: &Term, p: &Term, o: &Term| candidate_rows(ix, (s, p, o));

        let row = |s: &Term, o: &Term| [s.clone(), p.clone(), o.clone()];
        let rows = [
            row(&a, &b),
            row(&c, &b),
            row(&a, &c),
            row(&b, &b),
            row(&a, &a),
        ];
        let mut index = FactIndex::from_iter([rows[0].clone(), [a.clone(), q.clone(), b.clone()]]);
        assert_eq!(probe(&index, &a, &p, &v), rows[..1]);
        assert!(index.p[&p].subjects.positions.get().is_some());
        assert!(index.p[&p].objects.positions.get().is_none());

        for i in 1..rows.len() {
            assert!(index.insert(SharedFact::new(rows[i].clone())));
            assert_eq!(*index.p[&p].rows[i], rows[i]);
            assert!(!index.insert(SharedFact::new(rows[0].clone())));
            // Scan in insertion order. With both ends bound, the subject selects
            // the candidates and unification checks the object.
            let scan = |col: usize, key: &Term| {
                rows[..=i]
                    .iter()
                    .filter(|r| r[col] == *key)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            assert_eq!(probe(&index, &v, &p, &v), rows[..=i]);
            assert_eq!(probe(&index, &a, &p, &b), scan(0, &a));
            assert_eq!(probe(&index, &v, &p, &b), scan(2, &b));
            assert_eq!(probe(&index, &v, &p, &c), scan(2, &c));
        }
        assert!(index.p[&p].objects.positions.get().is_some());
        assert_eq!(
            probe(&index, &a, &v, &b),
            index.iter().cloned().collect::<Vec<_>>()
        );
        assert!(probe(&index, &v, &iri("missing"), &v).is_empty());

        // The same row is visited through each direction. A refused join
        // must stop there even when the posting contains further matches.
        let first = &index.p[&p].rows[0];
        for (s, o) in [(&a, &v), (&v, &b), (&v, &v), (&a, &v), (&v, &b)] {
            let mut visits = 0;
            let (s, o) = (BoundTerm::new(s.clone()), BoundTerm::new(o.clone()));
            assert!(!index.visit_candidates(
                &s,
                &p,
                &o,
                |_, _| {},
                |row| {
                    visits += 1;
                    assert!(std::ptr::eq(row, first));
                    false
                }
            ));
            assert_eq!(visits, 1);
        }
        assert!(index.p[&q].subjects.positions.get().is_none());
        assert!(index.p[&q].objects.positions.get().is_none());
    }

    thread_local! {
        pub(super) static COLLECTED_UNIVERSALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static FACT_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static STAGED_IRIS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static INTERN_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static FACT_ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static STREAM_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static STREAM_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static STREAMED_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static CHAIN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static DEFERRED_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static OBJECT_UPDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static GENERATOR_MARKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static PREDICATE_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static PREDICATE_JOINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static PREDICATE_PAIRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn check_atomic_interning(facts: &FactIndex) -> (usize, usize) {
        let mut actual = Dict::new();
        let mut expected = Dict::new();
        for dict in [&mut actual, &mut expected] {
            dict.intern_iri("urn:b");
            dict.intern_blank("a");
            dict.intern_iri("urn:α1");
        }
        // Keyed materialization always uses the general expander.
        let reference = intern_closure::<CollectKeys>(&mut expected, facts, &[]).unwrap();
        assert_eq!(reference.closure_keys.len(), facts.all.len());
        let before = INTERN_CALLS.get();
        let iris = STAGED_IRIS.get();
        let result = intern_closure::<NoKeys>(&mut actual, facts, &[]).unwrap();
        assert_eq!(actual.len(), expected.len());
        assert_eq!(result.closure, reference.closure);
        assert!(result.closure_keys.is_empty() && result.steps.is_empty());
        for id in result.closure.into_iter().flatten() {
            assert_eq!(actual.term(id), expected.term(id));
        }
        (INTERN_CALLS.get() - before, STAGED_IRIS.get() - iris)
    }

    #[test]
    fn atomic_interning_reuses_predicate_ids_in_global_order() {
        let terms = [
            Term::Iri("urn:a".into()),
            Term::Iri("urn:b".into()),
            Term::Blank("a".into()),
            Term::Lit("a".into(), "urn:dt".into(), None),
            Term::Lit("7".into(), parser::XSD_INTEGER.into(), None),
        ];
        for width in 1..=terms.len() {
            let facts = FactIndex::from_iter((0..80).map(|i| {
                [
                    Term::Iri(format!("urn:s{i}")),
                    terms[i % width].clone(),
                    terms[i % terms.len()].clone(),
                ]
            }));
            let (general, iris) = check_atomic_interning(&facts);
            if width <= 2 {
                assert_eq!(general + iris, 2 * facts.all.len() + width);
            }
        }
    }

    #[test]
    fn atomic_batches_preserve_ids_across_mixed_rows_and_partial_tails() {
        for size in [0, 1, 31, 32, 33, 64, 65, 257] {
            let facts = FactIndex::from_iter((0..size).map(|i| {
                let mut row = [
                    Term::Iri(format!("urn:α{i}")),
                    Term::Iri("urn:p".into()),
                    Term::Iri(format!("urn:α{}", i + 1)),
                ];
                match i % 5 {
                    1 => row[0] = Term::Blank("urn:p".into()),
                    2 => row[1] = Term::Blank("urn:p".into()),
                    3 => row[2] = Term::Lit("7".into(), parser::XSD_INTEGER.into(), None),
                    4 => row[2] = Term::Lit("α".into(), RDF_LANG_STRING.into(), Some("el".into())),
                    _ => {}
                }
                row
            }));
            let (general, iris) = check_atomic_interning(&facts);
            // The blank predicate and non-IRI endpoints still use the general interner.
            let endpoints = (0..size).filter(|i| matches!(i % 5, 1 | 3 | 4)).count();
            assert_eq!(general, endpoints + usize::from(size > 2));
            assert_eq!(iris, 2 * size - endpoints + usize::from(size > 0));
        }
    }

    #[test]
    fn atomic_interning_reuses_repeated_iri_endpoints_only() {
        let iri = |i| Term::Iri(format!("urn:node:{i}"));
        let pred = Term::Iri("urn:edge".into());
        for (n, unique, reuse) in [
            (2047, false, false),
            (2048, false, true),
            (4099, false, true),
            (4099, true, false),
        ] {
            let facts = FactIndex::from_iter((0..n).map(|i| {
                let s = iri(if unique { i } else { i / 64 });
                let o = match i % 64 {
                    0 => Term::Blank("urn:node:1".into()),
                    1 => Term::Lit("urn:node:1".into(), "urn:type".into(), None),
                    j => iri(j),
                };
                [s, pred.clone(), o]
            }));
            let (other, probes) = check_atomic_interning(&facts);
            assert_eq!(other, (0..n).filter(|i| i % 64 < 2).count());
            assert_eq!(other + probes < 2 * n + 1, reuse, "{n}, {unique}");
        }
    }

    #[test]
    fn atomic_iri_collision_requires_an_exact_match() {
        let mut dict = Dict::new();
        let old = dict.intern_iri("urn:old");
        let mut slots = vec![Some(("urn:old", old)); IRI_SLOTS];
        let before = STAGED_IRIS.get();
        let term = StagedTerm::Iri("urn:new");
        let id = term.cached_endpoint(&mut dict, &mut slots).unwrap();
        assert_ne!(id, old);
        assert_eq!(id, dict.intern_iri("urn:new"));
        assert_eq!(term.cached_endpoint(&mut dict, &mut slots).unwrap(), id);
        assert_eq!(STAGED_IRIS.get() - before, 1);
    }

    #[test]
    fn atomic_interning_declines_compounds_and_preserves_proof_lists() {
        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        let row = [Term::Blank("_l0_1".into()), iri("p"), iri("o")];
        let list = Term::List(vec![iri("m")]);
        let triple = Term::Triple(Box::new([iri("s"), iri("p"), list.clone()]));
        for column in 0..3 {
            let mut facts = FactIndex::from_iter([row.clone()]);
            assert!(facts.all_atomic());
            let mut added = row.clone();
            added[column] = triple.clone();
            facts.insert(SharedFact::new(added));
            let mut dict = Dict::new();
            assert!(!facts.all_atomic());
            let before = STAGED_IRIS.get();
            let result = intern_closure::<NoKeys>(&mut dict, &facts, &[]).unwrap();
            assert_eq!(STAGED_IRIS.get(), before);
            assert_eq!(result.closure.len(), 4);
        }

        let facts = FactIndex::from_iter([row.clone()]);
        let steps = [(row, 0, vec![Evidence::Fact([iri("s"), iri("p"), list])])];
        let mut dict = Dict::new();
        let run = intern_closure::<NoKeys>(&mut dict, &facts, &steps).unwrap();
        assert_eq!(run.closure.len(), 3);
        assert_eq!(run.steps[0].conclusion, run.closure[0]);
        assert_eq!(run.steps[0].premises[0][2], run.closure[1][0]);
        assert_ne!(run.closure[0][0], run.closure[1][0]);
    }

    // Keep the input order explicit so a late error also checks the exact
    // prefix of the dictionary written before that error.
    fn check_mixed_interning(rows: &[[Term; 3]], staged: bool, valid: bool) {
        let mut expected = Dict::new();
        let mut actual = Dict::new();
        for dict in [&mut actual, &mut expected] {
            dict.intern_blank("_l0_1");
            dict.intern_iri("urn:p");
        }
        let before = STAGED_IRIS.get();
        let reference = intern_rows::<CollectKeys>(&mut expected, rows.iter(), || false, &[]);
        assert_eq!(STAGED_IRIS.get(), before);
        let result = intern_rows::<NoKeys>(&mut actual, rows.iter(), || false, &[]);
        assert_eq!(STAGED_IRIS.get() > before, staged);
        assert_eq!(result.is_ok(), valid);
        assert_eq!(result.map(|r| r.closure), reference.map(|r| r.closure));
        assert_eq!(actual.len(), expected.len());
        for (id, _) in expected.iter() {
            assert_eq!(actual.term(id), expected.term(id));
        }
    }

    #[test]
    fn mixed_interning_preserves_lists_and_declines_nested_expansion() {
        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        let nil = Term::List(Vec::new());
        let list = Term::List(vec![nil.clone(), Term::List(vec![iri("m")])]);
        let triple = |o| Term::Triple(Box::new([iri("s"), iri("p"), o]));
        for n in [1, 31, 32, 33, 2051] {
            let mut rows: Vec<_> = (0..n)
                .map(|i| {
                    [
                        iri(&format!("s{}", i / 64)),
                        iri("p"),
                        iri(&format!("o{}", i % 64)),
                    ]
                })
                .collect();
            rows[0][0] = Term::Blank("_l0_1".into());
            for col in 0..3 {
                for value in [nil.clone(), list.clone(), triple(iri("x"))] {
                    let mut row = [iri("s"), iri("p"), iri("o")];
                    row[col] = value;
                    rows.push(row);
                    check_mixed_interning(&rows, true, true);
                    rows.pop();
                }
            }
            rows.push([list.clone(), nil.clone(), list.clone()]);
            rows.push([iri("s"), iri("p"), Term::List(vec![triple(list.clone())])]);
            check_mixed_interning(&rows, true, true);
            rows.push([iri("s"), iri("p"), triple(triple(nil.clone()))]);
            check_mixed_interning(&rows, false, true);
        }
    }

    #[test]
    fn mixed_interning_stops_at_the_first_invalid_term() {
        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        for invalid in [
            Term::Formula(Vec::new()),
            Term::Var("x".into()),
            Term::Triple(Box::new([iri("s"), Term::Blank("b".into()), iri("o")])),
            Term::List(vec![Term::Formula(Vec::new())]),
        ] {
            let rows = [
                [iri("s"), iri("p"), Term::List(Vec::new())],
                [iri("a"), invalid, iri("b")],
                [iri("tail"), iri("p"), iri("c")],
            ];
            check_mixed_interning(&rows, true, false);
        }
    }

    #[test]
    fn mixed_interning_batches_the_closure_but_preserves_recursive_proofs() {
        let src = "@prefix : <urn:> .
            :a :edge :b . :b :edge :c . :c :edge :d .
            :meta :fields ( :edge :path ) .
            { ?x :edge ?y } => { ?x :path ?y } .
            { ?x :path ?y . ?y :edge ?z } => { ?x :path ?z } .";
        let mut expected = Dict::new();
        let mut actual = Dict::new();
        let before = STAGED_IRIS.get();
        let (reference, proof) = reason_n3_proof(&mut expected, src).unwrap();
        assert_eq!(proof.len(), 6);
        assert_eq!(STAGED_IRIS.get(), before);
        let ids = reason_n3(&mut actual, src).unwrap();
        assert!(STAGED_IRIS.get() > before);
        assert_eq!(ids, reference);
        for id in ids.into_iter().flatten() {
            assert_eq!(actual.term(id), expected.term(id));
        }
    }

    #[test]
    fn list_cells_preserve_nested_numbering_keys_and_dictionary_order() {
        let iri = |name: &str| Term::Iri(format!("urn:{name}"));
        let node = |n| Term::Blank(format!("_l1_{n}"));
        let triple = |o| Term::Triple(Box::new([iri("s"), iri("p"), o]));
        for width in [1, 2, 11, 101] {
            // The parent sorts first. Its two children must be numbered
            // in encounter order, opposite to their own sort order.
            let members: Vec<_> = (0..width).map(|i| iri(&format!("z{i}"))).collect();
            let child = Term::List(members.clone());
            let outer = Term::List(vec![
                iri("a"),
                triple(child.clone()),
                Term::List(vec![iri("y")]),
            ]);
            let rows = [
                [
                    Term::Blank("_l0_1".into()),
                    iri("p"),
                    Term::List(vec![iri("b")]),
                ],
                [iri("x"), iri("p"), outer.clone()],
                [child, iri("q"), outer],
            ];
            let mut expanded = vec![
                [rows[0][0].clone(), iri("p"), node(width + 5)],
                [iri("x"), iri("p"), node(width + 4)],
                [node(width), iri("q"), node(width + 4)],
            ];
            let mut n = 0;
            for chain in [
                members,
                vec![iri("y")],
                vec![iri("a"), triple(node(width)), node(width + 1)],
                vec![iri("b")],
            ] {
                let mut tail = Term::Iri(parser::RDF_NIL.into());
                for member in chain.into_iter().rev() {
                    n += 1;
                    expanded.push([node(n), Term::Iri(parser::RDF_FIRST.into()), member]);
                    expanded.push([node(n), Term::Iri(parser::RDF_REST.into()), tail]);
                    tail = node(n);
                }
            }
            let mut reference = Dict::new();
            reference.intern_blank("_l1_1");
            let expected: Vec<_> = expanded
                .iter()
                .map(|r| r.each_ref().map(|t| intern(&mut reference, t).unwrap()))
                .collect();
            let keys: Vec<_> = rows
                .iter()
                .chain(&expanded[rows.len()..])
                .map(serialize::statement_keys)
                .collect();
            let mut actual = Dict::new();
            actual.intern_blank("_l1_1");
            let before = INTERN_CALLS.get();
            let plain = intern_rows::<NoKeys>(&mut actual, rows.iter(), || false, &[]).unwrap();
            assert_eq!(plain.closure, expected);
            assert!(INTERN_CALLS.get() - before <= rows.len() * 3 + n);
            let mut keyed = Dict::new();
            keyed.intern_blank("_l1_1");
            let proof = intern_rows::<CollectKeys>(&mut keyed, rows.iter(), || false, &[]).unwrap();
            assert_eq!(proof.closure_keys, keys);
            assert_eq!(proof.closure, expected);
            for (id, _) in reference.iter() {
                assert_eq!(actual.term(id), reference.term(id));
                assert_eq!(keyed.term(id), reference.term(id));
            }
        }
    }

    #[test]
    fn list_cells_stop_before_interning_rest_on_a_bad_member() {
        for suffix in [0, 1, 4] {
            let mut members = vec![Term::Iri("urn:later".into()), Term::Formula(Vec::new())];
            members.extend((0..suffix).map(|_| Term::Iri("urn:ok".into())));
            let row = [
                Term::Iri("urn:s".into()),
                Term::Iri("urn:p".into()),
                Term::List(members),
            ];
            let mut expected = Dict::new();
            expected.intern_iri("urn:s");
            expected.intern_iri("urn:p");
            expected.intern_blank(&format!("_l0_{}", suffix + 2));
            for i in 1..=suffix + 1 {
                expected.intern_blank(&format!("_l0_{i}"));
                expected.intern_iri(parser::RDF_FIRST);
                if i <= suffix {
                    expected.intern_iri("urn:ok");
                    expected.intern_iri(parser::RDF_REST);
                    expected.intern_iri(parser::RDF_NIL);
                }
            }
            let before = INTERN_CALLS.get();
            let mut actual = Dict::new();
            let err =
                intern_rows::<NoKeys>(&mut actual, [&row].into_iter(), || false, &[]).unwrap_err();
            assert_eq!(err, "non-ground term in closure");
            assert_eq!(actual.len(), expected.len());
            for (id, _) in expected.iter() {
                assert_eq!(actual.term(id), expected.term(id));
            }
            assert!(INTERN_CALLS.get() - before <= suffix + 2);
        }
    }

    #[test]
    fn streaming_interning_matches_materialized_expansion() {
        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        let list = Term::List(vec![
            Term::Blank("_l0_1".into()),
            Term::List(vec![iri("m")]),
        ]);
        let triple = Term::Triple(Box::new([iri("a"), iri("p"), list.clone()]));
        let rows = [
            [iri("s"), iri("p"), iri("o")],
            [iri("s"), iri("p"), list.clone()],
            [iri("s"), iri("p"), Term::List(Vec::new())],
            [list, iri("p"), triple],
        ];
        for len in 1..=rows.len() {
            let input = &rows[..len];
            let exp = ListExpander::new(input);
            let mut expanded: Vec<_> = input
                .iter()
                .map(|r| r.each_ref().map(|t| exp.expand(t)))
                .collect();
            expanded.extend(exp.structure());
            let mut expected = Dict::new();
            let ids: Vec<_> = expanded
                .iter()
                .map(|r| r.each_ref().map(|t| intern(&mut expected, t).unwrap()))
                .collect();

            let mut actual = Dict::new();
            let got = ListExpander::new(input)
                .intern_rows(&mut actual, input.iter())
                .unwrap();
            assert_eq!(got, ids);
            for id in ids.into_iter().flatten() {
                assert_eq!(actual.term(id), expected.term(id));
            }
        }

        // An unrepresentable row stops interning before the remaining input
        // is materialized, even though list labels were assigned up front.
        let invalid = [iri("s"), iri("p"), Term::Formula(Vec::new())];
        let input = [invalid, rows[1].clone()];
        let mut visited = 0;
        let exp = ListExpander::new(&input);
        let result = exp.intern_rows(&mut Dict::new(), input.iter().inspect(|_| visited += 1));
        assert_eq!(result.unwrap_err(), "non-ground term in closure");
        assert_eq!(visited, 1);
    }

    /// #6735 review round 4: plain materialization never pays for proof identity — no
    /// statement is keyed on the `reason_n3` / stratified paths; the proof run keys every
    /// closure row.
    #[test]
    fn the_unkeyed_paths_never_compute_identity_keys() {
        let calls = || serialize::KEY_CALLS.with(|c| c.get());
        let src = "@prefix : <http://ex/>. :a :p ( 1 2 ). :b :p :c. { ?x :p ?y } => { ?y :q ?x }.";
        let before = calls();
        let n = reason_n3(&mut Dict::new(), src).expect("reasons").len();
        reason_n3_stratified(&mut Dict::new(), &[src, "@prefix : <http://ex/>. { ?x :q ?y } => { ?x :r ?y }."]).expect("reasons");
        assert_eq!(calls(), before, "the unkeyed paths keyed a statement");
        let (_, steps) = reason_n3_proof(&mut Dict::new(), src).expect("reasons");
        assert_eq!(calls() - before, steps.iter().map(|s| 1 + s.premises.len()).sum::<usize>(), "only the steps are keyed");
        let before = calls();
        let run = reason_n3_proof_run(&mut Dict::new(), src).expect("reasons");
        assert_eq!(run.closure_keys.len(), run.closure.len());
        assert!(calls() - before >= n, "the proof run keys every closure row");
    }

    fn closure(src: &str) -> (Dict, FxHashSet<[Id; 3]>) {
        let mut dict = Dict::new();
        let triples = reason_n3(&mut dict, src).unwrap();
        let set = triples.into_iter().collect();
        (dict, set)
    }
    fn id(dict: &Dict, iri: &str) -> Id {
        use oxrdf::{NamedNode, Term as OT};
        dict.lookup(&OT::NamedNode(NamedNode::new_unchecked(iri.to_string())))
    }
    fn has(dict: &Dict, set: &FxHashSet<[Id; 3]>, s: &str, p: &str, o: &str) -> bool {
        let (a, b, c) = (id(dict, s), id(dict, p), id(dict, o));
        a != 0 && b != 0 && c != 0 && set.contains(&[a, b, c])
    }

    /// The cut a run of `src` records, if any.
    fn run_cut(src: &str, resolver: Option<&Resolver>) -> Option<&'static str> {
        let truncated = Truncation::top_level();
        let parsed = parser::parse(src).expect("parse");
        let _ = run_closure(
            parsed,
            resolver,
            None,
            &truncated,
            StepMode::None,
            NegationCycles::Reject,
            None,
        );
        truncated.get()
    }

    #[test]
    fn an_exponent_is_a_cut_past_u32() {
        for (exponent, cut) in [(u64::from(u32::MAX), false), (1 << 32, true)] {
            let src = format!(
                "@prefix math: <http://www.w3.org/2000/10/swap/math#> . <a:s> <a:p> <a:o> . \
                 {{ ( 1 {exponent} ) math:exponentiation ?x }} => {{ <a:s> <a:is> ?x }} ."
            );
            assert_eq!(run_cut(&src, None).is_some(), cut, "{exponent}");
        }
    }

    /// Every limit kind records a cut on the run, at the top level and from inside a
    /// nested `log:conclusion` / `log:supports` closure (whose run shares the parent's
    /// record), and a document without a limit records none.
    #[test]
    fn every_limit_records_a_cut_on_the_run_including_nested_closures() {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(every_limit_records_a_cut)
            .expect("spawn")
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e));
    }

    fn every_limit_records_a_cut() {
        let pre = "@prefix : <http://ex/> .\n\
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .\n\
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .\n\
            @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n";
        let deep = format!(
            "<http://ex/a> <http://ex/b> {}1{} .",
            "(".repeat(5000),
            ")".repeat(5000)
        );
        let mut backward: String = (0..=64)
            .map(|i| format!("{{ :a :p{i} :b }} <= {{ :a :p{} :b }} .\n", i + 1))
            .collect();
        backward.push_str(":a :p65 :b .\n");
        let big: String = (0..8).map(|i| format!(":s{i} :p :o . ")).collect();
        // (limit, facts and backward rules, trigger premise)
        let cases: Vec<(&str, String, String)> = vec![
            ("backward depth", backward, ":a :p0 :b".into()),
            (
                "containment budget",
                String::new(),
                format!(
                    "{{ {big} }} log:includes {{ ?a :p ?c . ?d :p ?f . ?g :p ?i . ?j :p ?l . \
                     ?m :p ?n . ?o :p ?q . ?r :p :never }}"
                ),
            ),
            (
                "list walk cap",
                ":l rdf:first :x ; rdf:rest :l .\n".into(),
                ":l list:member :never".into(),
            ),
            ("regex", String::new(), "\"a\" string:matches \"(\"".into()),
            (
                "parser nesting in log:parsedAsN3",
                String::new(),
                format!("\"{deep}\" log:parsedAsN3 ?f"),
            ),
            (
                "parser nesting in log:semantics",
                String::new(),
                "<http://ex/deep> log:semantics ?f".into(),
            ),
            (
                "unresolvable log:semantics",
                String::new(),
                "<http://ex/missing> log:semantics ?f".into(),
            ),
            (
                "epoch year",
                String::new(),
                "\"1000000000-01-01T00:00:00Z\" time:inSeconds ?s".into(),
            ),
            (
                "exact arithmetic past i128",
                String::new(),
                format!("({} 1) math:sum ?x", i128::MAX),
            ),
            (
                "a fraction where only a whole number is exact",
                String::new(),
                "?d time:inSeconds 1.5".into(),
            ),
            (
                "epoch year past i64",
                String::new(),
                "\"9223372036854775808-01-01T00:00:00Z\" time:inSeconds ?s".into(),
            ),
        ];
        let resolve = move |iri: &str| (iri == "http://ex/deep").then(|| deep.clone());
        let resolver: &Resolver = &resolve;
        for (limit, facts, trigger) in &cases {
            let rule = format!("{{ {trigger} }} => {{ :a :proved :b }} .");
            let top = format!("{pre}{facts}{rule}");
            let conclusion =
                format!("{pre}{{ {{ {facts}{rule} }} log:conclusion ?c }} => {{ :x :y :z }} .");
            let supports = format!(
                "{pre}{{ {{ {facts}{rule} }} log:supports {{ :a :proved :b }} }} => {{ :x :y :z }} ."
            );
            for (shape, src) in [
                ("top level", top),
                ("log:conclusion", conclusion),
                ("log:supports", supports),
            ] {
                assert!(
                    run_cut(&src, Some(resolver)).is_some(),
                    "{limit} / {shape}: no cut recorded"
                );
            }
        }
        let clean = format!("{pre}:a :p1 :b .\n{{ :a :p1 :b }} => {{ :a :proved :b }} .");
        assert_eq!(run_cut(&clean, None), None);
    }

    #[test]
    fn proof_records_derivations() {
        // Chained rules: each derived triple should have a proof step naming its premise.
        let src = r#"
            @prefix : <http://ex/> .
            :Socrates a :Man .
            { ?x a :Man } => { ?x a :Mortal } .
            { ?x a :Mortal } => { ?x a :Being } .
        "#;
        let mut dict = Dict::new();
        let (_triples, proof) = reason_n3_proof(&mut dict, src).unwrap();
        // Two derivations: Socrates a Mortal (from Socrates a Man), Socrates a Being (from Mortal).
        assert_eq!(proof.len(), 2, "two derivation steps");
        let mortal = dict.intern_iri("http://ex/Mortal");
        let man = dict.intern_iri("http://ex/Man");
        let socrates = dict.intern_iri("http://ex/Socrates");
        let ty = dict.intern_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
        let step = proof.iter().find(|s| s.conclusion == [socrates, ty, mortal]).expect("Mortal step");
        assert_eq!(step.premises, vec![[socrates, ty, man]], "Mortal derived from (Socrates a Man)");
    }

    #[test]
    fn simple_rule_socrates() {
        // The canonical N3 rule: every Man is Mortal.
        let src = r#"
            @prefix : <http://ex/> .
            :Socrates a :Man .
            { ?x a :Man } => { ?x a :Mortal } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/Socrates", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Mortal"));
    }

    #[test]
    fn backward_rule_arrow() {
        // `{ conclusion } <= { premise }` is GOAL-DIRECTED (EYE semantics): it never fires
        // forward on its own; a forward rule whose premise needs the conclusion (here an
        // EYE-style query rule `{goal} => {goal}`) triggers the backward proof.
        let src = r#"
            @prefix : <http://ex/> .
            :Socrates a :Man .
            { ?x a :Mortal } <= { ?x a :Man } .
            { ?x a :Mortal } => { ?x a :Mortal } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/Socrates", ty, "http://ex/Mortal"), "query rule drives backward proof");

        // Without a forward rule posing the goal, the backward rule must NOT materialize
        // anything — EYE outputs no `:Mortal` triple for this document either.
        let src_no_query = r#"
            @prefix : <http://ex/> .
            :Socrates a :Man .
            { ?x a :Mortal } <= { ?x a :Man } .
        "#;
        let (d2, s2) = closure(src_no_query);
        assert!(!has(&d2, &s2, "http://ex/Socrates", ty, "http://ex/Mortal"), "no goal, no backward firing");
    }

    #[test]
    fn backward_rule_builtin_premise() {
        // The eyereasoner/eye reasoning/backward case, inlined: the backward premise is a
        // PURE BUILTIN over the goal's variables — only evaluable once the query rule's
        // goal binds ?X/?Y (a forward reversal of `<=` derives nothing here).
        let src = r#"
            @prefix math: <http://www.w3.org/2000/10/swap/math#>.
            @prefix : <http://example.org/#>.
            { ?X :moreInterestingThan ?Y. } <= { ?X math:greaterThan ?Y. }.
            { 5 :moreInterestingThan 3. } => { 5 :moreInterestingThan 3. }.
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        let (five, three) = (d.intern_lit("5", int, None), d.intern_lit("3", int, None));
        assert!(
            s.contains(&[five, id(&d, "http://example.org/#moreInterestingThan"), three]),
            "5 :moreInterestingThan 3 proven goal-directed"
        );
    }

    #[test]
    fn backward_rule_chained_and_base_case() {
        // Backward rules chaining through other backward rules, plus a `<= true` base case.
        let src = r#"
            @prefix : <http://ex/> .
            :rex a :Dog .
            { ?x a :Animal } <= { ?x a :Dog } .
            { ?x :needs :food } <= { ?x a :Animal } .
            { :water a :Necessity } <= true .
            { ?x :needs :food } => { ?x :gets :food } .
            { :water a :Necessity } => { :water :is :necessary } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/rex", "http://ex/gets", "http://ex/food"), "two-step backward chain");
        assert!(has(&d, &s, "http://ex/water", "http://ex/is", "http://ex/necessary"), "<= true base case");
        // The intermediate backward conclusions are NOT materialized.
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(!has(&d, &s, "http://ex/rex", ty, "http://ex/Animal"), "backward conclusions stay virtual");
    }

    #[test]
    fn backward_rule_recursion_bounded() {
        // A self-referential backward rule must not hang: the depth bound cuts the cycle
        // and the engine still terminates (deriving nothing for the unprovable goal).
        let src = r#"
            @prefix : <http://ex/> .
            :seed :p :o .
            { ?x :loops ?y } <= { ?y :loops ?x } .
            { ?a :loops ?b } => { ?a :looped ?b } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/seed", "http://ex/p", "http://ex/o"), "facts survive");
        assert!(
            !s.iter().any(|[_, p, _]| *p == id(&d, "http://ex/looped")),
            "cyclic backward goal proves nothing"
        );
    }

    fn compare_join_with_metered(src: &str) {
        // Finite join allowances force the general evaluator. Compare even the
        // insertion and evidence order, including ties between paths and rules.
        let run = |src: &str, mode, limits| {
            let cuts = Truncation::top_level_with(limits);
            let parsed = bounded::parse_n3(src, "", &cuts).unwrap();
            let (facts, steps, _) = run_closure(
                parsed,
                None,
                None,
                &cuts,
                mode,
                NegationCycles::Reject,
                None,
            )
            .unwrap()
            .top_level();
            (facts.into_rows(), steps)
        };
        let metered = ClosureLimits {
            max_join_rows: 10_000,
            ..ClosureLimits::default()
        };
        for mode in [StepMode::None, StepMode::Conclusions, StepMode::Full] {
            let before = PREDICATE_JOINS.get();
            let deferred = DEFERRED_PROBES.get();
            let streamed = STREAMED_ROWS.get();
            let steps = CHAIN_STEPS.get();
            let lookups = DELTA_LOOKUPS.get();
            let general = run(src, mode, metered);
            assert_eq!(DELTA_LOOKUPS.get(), lookups);
            assert_eq!(CHAIN_STEPS.get(), steps);
            assert_eq!(STREAMED_ROWS.get(), streamed);
            assert_eq!(PREDICATE_JOINS.get(), before);
            assert_eq!(DEFERRED_PROBES.get(), deferred);
            assert_eq!(run(src, mode, ClosureLimits::default()), general, "{src}");
            if mode != StepMode::None {
                assert_eq!(CHAIN_STEPS.get(), steps);
                assert_eq!(STREAMED_ROWS.get(), streamed);
            }
            if mode == StepMode::Full {
                assert_eq!(DEFERRED_PROBES.get(), deferred);
            }
        }
    }

    #[test]
    fn delta_seeds_filter_before_binding_and_keep_metered_scans() {
        for n in [1, 7, 8, 17] {
            let mut src = String::from(
                "@prefix : <urn:> .
                 { ?x :src ?y } => { ?x :p ?y . ?x :q ?y } .
                 { ?x :p ?y } => { ?x :out ?y } .",
            );
            for i in 0..n {
                src.push_str(&format!(" :s{i} :src :v{i} ."));
            }
            let run = |max_total_join_rows| {
                let before = DELTA_CANDIDATES.get();
                let scanned = DELTA_SCANNED.get();
                let limits = ClosureLimits {
                    max_total_join_rows,
                    ..ClosureLimits::default()
                };
                let ids =
                    reason_n3_with_limits(&mut Dict::new(), &src, NegationCycles::Reject, limits);
                (
                    ids,
                    DELTA_SCANNED.get() - scanned,
                    DELTA_CANDIDATES.get() - before,
                )
            };
            let (general, scanned, matched) = run(10_000);
            // Both rules scan the new p and q facts, then the output facts.
            assert_eq!(scanned, 2 * (2 * n + n));
            // Even metered scans reject unrelated predicates before unification.
            assert_eq!(matched, n);
            assert_eq!(general.as_ref().unwrap().len(), 4 * n);
            let start = DELTA_LOOKUPS.get();
            assert_eq!(run(usize::MAX), (general, scanned, n));
            assert_eq!(DELTA_LOOKUPS.get(), start);

            // Spend the whole allowance producing p and q. The next
            // round scans both for src, then stops at the first p.
            let (cut, scanned, matched) = run(3 * n);
            assert_eq!(matched, 1);
            assert!(cut.unwrap_err().contains("max_total_join_rows"));
            assert!((2 * n + 1..=3 * n + 1).contains(&scanned));
        }
    }

    #[test]
    fn delta_seeds_scan_narrow_recursive_rounds() {
        // Each rule adds one row per round, all with different predicates.
        for (width, indexed) in [(8, false), (31, false), (32, true)] {
            let mut src =
                String::from("@prefix : <urn:> . :a :child :b . :b :child :c . :c :child :d .");
            for i in 0..width {
                src.push_str(&format!(
                    " :s :p{i} :a . {{ ?x :p{i} ?y . ?y :child ?z }} => {{ ?x :p{i} ?z }} ."
                ));
            }
            let start = DELTA_LOOKUPS.get();
            let (dict, facts) = closure(&src);
            assert_eq!(DELTA_LOOKUPS.get() > start, indexed, "width {width}");
            for i in 0..width {
                assert!(has(&dict, &facts, "urn:s", &format!("urn:p{i}"), "urn:d"));
            }
        }
    }

    #[test]
    fn delta_seeds_scan_long_predicates_before_and_after_indexing() {
        let short = Term::Iri("urn:p".into());
        let limit = Term::Iri(format!("urn:{}", "é".repeat(126))); // 256 bytes
        let long = Term::Iri(format!("urn:p{}", "é".repeat(126))); // 257 bytes
        let absent = Term::Iri(format!("urn:{}", "m".repeat(65_536)));
        for (width, index_long) in [(32, false), (33, true)] {
            let mut delta = RoundDelta::default();
            for i in 0..width {
                let p = if i % 2 == 0 { &limit } else { &long };
                let s = Term::Iri(format!("urn:s{i}"));
                delta.push(SharedFact::new([s.clone(), p.clone(), s]).into());
            }
            let seeds = DeltaSeeds::new(&delta);
            for _ in 0..4 {
                assert!(seeds.visit(&short, || true, |_| true));
            }
            // A long miss on the first eligible probe should leave the index lazy.
            assert!(seeds.visit(&absent, || unreachable!(), |_| false));
            assert!(seeds.by_predicate.get().is_none());

            for (predicate, indexed) in [(&limit, true), (&absent, false), (&long, index_long)] {
                let mut scan = delta.iter().filter(|row| &row[1] == predicate);
                let before = DELTA_LOOKUPS.get();
                assert!(seeds.visit(predicate, || true, |row| scan.next() == Some(row)));
                assert!(scan.next().is_none());
                assert_eq!(DELTA_LOOKUPS.get() > before, indexed, "width {width}");
            }
            // Only predicates eligible for lookup belong in the index.
            let groups = seeds.by_predicate.get().unwrap();
            assert_eq!(groups.len(), if index_long { 2 } else { 1 });
        }
    }

    #[test]
    fn delta_seeds_index_preserves_firing_order_and_proofs() {
        for n in [1, 2, 4, 13, 16, 19] {
            for (tail, can_build) in [
                ("?x :missing ?z", false),
                ("?x :p ?y . ?y :q ?z", true),
                ("?y :q ?z . ?x :p ?y", true),
                ("?x :p ?y . ?y :p ?z", true),
                ("?x :q ?y . ?y :p ?z . ?z :tag :end", true),
                (":n0 ?rel ?x . ?x :tag ?z", true),
            ] {
                let mut src = String::from(
                    "@prefix : <urn:> .
                     { ?x :src ?y } => { ?x :p ?y . ?y :q ?x } .
                     { ?x :p ?x } => { ?x :loop :yes } .
                     { ?x :absent ?y } => { ?x :unused ?y } .
                     { ?x :p ?y } => { ?x :seen ?y } .",
                );
                for i in 0..n {
                    src.push_str(&format!(
                        " :n{i} :src :n{} . :n{i} :tag :end .",
                        (i + 1) % n
                    ));
                }
                src.push_str(&format!(" {{ {tail} }} => {{ ?x :out ?z }} ."));
                let start = DELTA_LOOKUPS.get();
                compare_join_with_metered(&src);
                let indexed = can_build && 2 * n >= 32;
                assert_eq!(DELTA_LOOKUPS.get() > start, indexed, "{src}");
            }
        }
    }

    #[test]
    fn predicate_joins_match_general_firings_and_proofs() {
        for atoms in ["?p :map ?v . ?s ?p ?o", "?s ?p ?o . ?p :map ?v"] {
            for head in [
                "?s :kind ?v",
                "?o :kind ?v",
                "?s ?v ?o",
                "?v :from ?p",
                "?s :mark 7",
                "?o :same ?o",
            ] {
                let src = format!(
                    r#"@prefix : <http://ex/> .
                    :p :map :q, :r . :r :map :t . :a :p :b, :c . :b :p :c .
                    <http://www.w3.org/1999/02/22-rdf-syntax-ns#first> :map :r .
                    :x <http://www.w3.org/1999/02/22-rdf-syntax-ns#first> :y .
                    _:node :p "object" . :c :seed :d . :d :other :e . :a :kind :q .
                    {{ ?x :seed ?y }} => {{ ?x :p ?y . :other :map :q . :p :map :t }} .
                    {{ {atoms} }} => {{ {head} }} ."#
                );
                let before = PREDICATE_JOINS.get();
                let deferred = DEFERRED_PROBES.get();
                compare_join_with_metered(&src);
                assert!(PREDICATE_JOINS.get() > before, "{src}");
                assert_eq!(DEFERRED_PROBES.get(), deferred);
            }
        }
    }

    fn predicate_join_growth_cases(mut check: impl FnMut(&str, usize)) {
        for atoms in ["?p :map ?v . ?s ?p ?o", "?s ?p ?o . ?p :map ?v"] {
            // New facts can match old mappings, new mappings can expose old
            // facts, and a pair with both sides new must fire only once.
            for (added, pairs) in [
                (":x :other :y", 2),
                (":x :p :c . :y :p :d", 6),
                (":p :map :C . :other :map :D", 4),
                (":p :map :C . :x :p :c . :z :q :d . :q :map :D", 7),
                (":map :map :C . :q :map :D", 6),
                (":q :map :D, :E . :z :q :d", 4),
            ] {
                let src = format!(
                    "@prefix : <urn:ex:> . :p :map :A, :B . :a :p :b . :u :other :v .
                     {{ :a :p :b }} => {{ {added} }} .
                     {{ {atoms} }} => {{ ?s :out ?v }} ."
                );
                check(&src, pairs);
            }
        }
    }

    #[test]
    fn predicate_joins_project_each_pair_once_before_the_closing_check() {
        predicate_join_growth_cases(|src, pairs| {
            let before = PREDICATE_PAIRS.get();
            compare_join_with_metered(src);
            // Variable predicates rescan the store once per round in each
            // unmetered mode. Only cases adding pairs to the initial two
            // derive more output in round two and require a third scan.
            let rescans = 1 + usize::from(pairs > 2) + usize::from(cfg!(debug_assertions));
            assert_eq!(
                PREDICATE_PAIRS.get() - before,
                3 * (2 + rescans * pairs),
                "{src}"
            );
        });
    }

    #[test]
    fn predicate_joins_project_each_pair_once_per_scan() {
        predicate_join_growth_cases(|src, pairs| {
            // Check the exact pair count once both inputs have grown.
            let parsed = parser::parse(src).unwrap();
            let plan = PredicateJoin::detect(&parsed.rules[1]).unwrap();
            let facts = FactIndex::from_iter(reason_n3_terms(src, None).unwrap().facts);
            let mut seen = FxHashSet::default();
            assert!(plan.visit(&facts, |_, premises| {
                assert!(seen.insert(premises.map(Clone::clone)), "{src}");
            }));
            assert_eq!(seen.len(), pairs, "{src}");
        });
    }

    #[test]
    fn predicate_joins_decline_before_emitting_on_compound_terms() {
        let src = "@prefix : <http://ex/> . :p :map :v . :a :p :b .
                   { ?p :map ?v . ?s ?p ?o } => { ?o :kind ?v } .";
        let parsed = parser::parse(src).unwrap();
        let join = PredicateJoin::detect(&parsed.rules[0]).unwrap();
        for (initial, added) in [
            ("", ":a :p ( :x )"),
            ("", ":p :map ( :x )"),
            (":a :hidden ( :x ) .", ":hidden :map :v"),
        ] {
            // A newly mapped predicate can expose an older compound fact.
            let doc = format!("{src} {initial} {{ :a :p :b }} => {{ {added} }} .");
            compare_join_with_metered(&doc);
            let parsed = parser::parse(&doc).unwrap();
            let mut facts = FactIndex::from_iter(parsed.facts);
            let row = SharedFact::new(parsed.rules[1].conclusion[0].clone());
            let mut fired = 0;
            assert!(join.visit(&facts, |_, _| fired += 1));
            assert_eq!(fired, 1);
            assert!(facts.insert(row));
            assert!(!join.visit(&facts, |_, _| panic!("partial firing")));
        }
        for doc in [
            src.replace("?s ?p ?o", "?o ?p ?o"),
            src.replace("?s ?p ?o", "?s ?q ?o"),
            src.replace("?o :kind ?v", "?other :kind ?v"),
            src.replace(":map", "<http://www.w3.org/1999/02/22-rdf-syntax-ns#first>"),
            src.replace("?o :kind ?v", "_:fresh :kind ?v"),
            src.replace("?o :kind ?v", "?o :kind ( ?v )"),
        ] {
            let parsed = parser::parse(&doc).unwrap();
            assert!(PredicateJoin::detect(&parsed.rules[0]).is_none());
            compare_join_with_metered(&doc);
        }
        let backward = format!("{src} {{ :x :p :y }} <= {{ :a :p :b }} .");
        let before = PREDICATE_JOINS.get();
        compare_join_with_metered(&backward);
        assert_eq!(PREDICATE_JOINS.get(), before);
    }

    #[test]
    fn everyday_leaves_are_copied_on_every_machine() {
        let iri = |n: usize| Term::Iri("i".repeat(n));
        let string = "http://www.w3.org/2001/XMLSchema#string";
        let lit = |n: usize| Term::Lit("l".repeat(n - string.len()), string.into(), None);
        for (term, fits) in [(iri(72), true), (iri(73), false), (lit(72), true), (lit(73), false)] {
            assert_eq!(BoundTerm::fits_inline(&term), fits, "{term:?}");
        }
        assert!(!BoundTerm::fits_inline(&Term::List(Vec::new())));
    }

    #[test]
    fn delta_joins_defer_only_bounded_probes_and_preserve_fact_order() {
        // The second round revisits an asserted fact before deriving a
        // fresh one. A second rule can produce the same row in that round.
        let chain = "{ ?x :p ?y . ?y :q ?z } => { ?x :p ?z } .";
        let transitive = "{ ?x :r ?y . ?y :r ?z } => { ?x :r ?z } .";
        let large = format!("<urn:{}>", "s".repeat(INLINE_TEXT_BYTES));
        for (subject, extra, deferred) in [
            (":s", "", true),
            ("_:s", chain, true),
            (large.as_str(), "", false),
            ("(:s)", "", false),
            (":s", transitive, false),
        ] {
            let src = format!(
                "@prefix : <urn:ex:> . {subject} :p :b .
                 :b :q :c . :c :q :b, :d . :d :q :e . {chain} {extra}"
            );
            let before = DEFERRED_PROBES.get();
            compare_join_with_metered(&src);
            assert_eq!(DEFERRED_PROBES.get() > before, deferred, "{src}");
        }

        // Fill the set exactly before closing the cycle. In the second
        // case an earlier rule in the same round consumes the last slot.
        let mut set = FxHashSet::<[Term; 3]>::default();
        set.reserve(4);
        for earlier in ["", "{ ?x :p :c } => { ?x :r :d } ."] {
            let mut src =
                format!("@prefix : <urn:ex:> . :a :p :b . :b :q :c . :c :q :b . {earlier} {chain}");
            let used = 4 + usize::from(!earlier.is_empty());
            for i in used..set.capacity() {
                src.push_str(&format!(" :s :tag :n{i} ."));
            }
            let before = DEFERRED_PROBES.get();
            compare_join_with_metered(&src);
            assert_eq!(DEFERRED_PROBES.get(), before);
        }
    }

    #[test]
    fn direct_and_general_joins_share_stored_fingerprints() {
        let middle = "component".repeat(128);
        let src = format!(
            "@prefix : <urn:> .
             :a :link :{middle} . :{middle} :label :yes .
             {{ ?x :link ?v . ?v :label ?y }} => {{ ?x :found ?y }} .
             {{ ?x :link ?v . ?v :label :yes }} => {{ ?x :accepted :yes }} ."
        );
        // The chain probes the same long subject as the general join.
        // Hash the two stored endpoints once each, including the closing scan.
        let before = SHARED_HASHES.get();
        let derived = reason_n3_terms(&src, None).unwrap().derived;
        let expected = parser::parse("@prefix : <urn:> . :a :found :yes . :a :accepted :yes .")
            .unwrap()
            .facts;
        assert_eq!(derived, expected);
        assert_eq!(SHARED_HASHES.get() - before, 2);
        compare_join_with_metered(&src);
    }

    #[test]
    fn single_chain_steps_preserve_branches_cycles_and_round_limits() {
        let edges = ":a :q :b . :b :q :c . :c :q :d . :d :q :e . :e :q :f . :f :q :g .";
        for (seed, left, right) in [
            ("_:x :p :a .", "?x :p ?y", "?y :q ?z"),
            (":g :p 7 .", "?x :q ?y", "?y :p ?z"),
        ] {
            for (a, b) in [(left, right), (right, left)] {
                let rule = format!("{{ {a} . {b} }} => {{ ?x :p ?z }} .");
                for (extra, fast) in [
                    ("", true),
                    (":g :q :a .", true),
                    (":d :q :branch . :fork :q :d .", true),
                    (
                        ":a :q :other . :other :q :g . :other :q :a . :g :q :other .",
                        true,
                    ),
                    (":u :q ( :v ) .", false),
                    (":u :p ( :v ) .", false),
                    (":s :p :a . :g :p :t .", false),
                    ("{ ?x :absent ?y } => { ?x :p ?y } .", false),
                ] {
                    let doc = format!("@prefix : <urn:> . {seed} {edges} {rule} {extra}");
                    let before = CHAIN_STEPS.get();
                    compare_join_with_metered(&doc);
                    assert_eq!(CHAIN_STEPS.get() > before, fast, "{doc}");
                }
            }
        }

        let before = CHAIN_STEPS.get();
        compare_join_with_metered(
            "@prefix : <urn:> . :a :p :b . :b :q :c . { ?s :p ?x . ?x :q ?o } => { ?s :r ?o } .",
        );
        assert_eq!(CHAIN_STEPS.get(), before);

        let doc = format!(
            "@prefix : <urn:> . :s :p :a . {edges} {{ ?x :p ?y . ?y :q ?z }} => {{ ?x :p ?z }} ."
        );
        for (max_rounds, max_facts) in [(3, 20), (20, 10), (20, 13)] {
            let run = |max_join_rows| {
                let limits = ClosureLimits {
                    max_rounds,
                    max_facts,
                    max_join_rows,
                    ..ClosureLimits::default()
                };
                reason_n3_with_limits(&mut Dict::new(), &doc, NegationCycles::Reject, limits)
            };
            let general = run(10_000);
            assert_eq!(general.is_ok(), max_facts == 13);
            assert_eq!(run(usize::MAX), general);
        }
    }

    #[test]
    fn wide_chain_bounds_allocations_on_a_precomputed_hierarchy() {
        // The first round reaches every superclass. Later paths only
        // rediscover facts, even with room left in the membership set.
        let doc = "@prefix : <urn:> . :s :type :a .
                   :a :sub :b, :c, :d, :e . :b :sub :c, :d, :e .
                   :c :sub :d, :e . :d :sub :e .
                   { ?x :type ?y . ?y :sub ?z } => { ?x :type ?z } .";
        let before = FACT_ALLOCATIONS.get();
        let rows = reason_n3(&mut Dict::new(), doc).unwrap();
        assert_eq!(rows.len(), 15);
        assert_eq!(FACT_ALLOCATIONS.get(), before);
        // Exercise the indexed scheduler separately from terminal ID output.
        let (facts, _, _) = run_closure(
            parser::parse(doc).unwrap(),
            None,
            None,
            &Truncation::top_level(),
            StepMode::None,
            NegationCycles::Reject,
            None,
        )
        .unwrap()
        .top_level();
        assert_eq!(facts.all.len(), rows.len());
        // The scheduler can defer membership checks for at most the
        // width of the delta (the four types derived in round one).
        assert!((rows.len()..=rows.len() + 4).contains(&(FACT_ALLOCATIONS.get() - before)));
        compare_join_with_metered(doc);
    }

    #[test]
    fn final_chain_borrows_repeated_projections_and_skips_probes_for_fresh_paths() {
        let check = |doc: &str, expected| {
            let counts = || {
                [
                    STREAMED_ROWS.get(),
                    STREAM_COPIES.get(),
                    STREAM_PROBES.get(),
                ]
            };
            let [rows, copies, probes] = counts();
            compare_join_with_metered(doc);
            let [r, c, p] = counts();
            assert_eq!([r - rows, c - copies, p - probes], expected, "{doc}");
        };
        for body in ["?x :p ?y . ?y :q ?z", "?y :q ?z . ?x :p ?y"] {
            // The first rule seeds a whole delta. Only a new predicate may
            // stream. Recursive and already populated outputs stay queued.
            for (target, expected) in [
                (":end", [1, 2, 4]),
                (r#":end, "urn:end", _:end"#, [3, 4, 14]),
                (":out%", [6, 6, 0]),
            ] {
                let mut doc = String::from("@prefix : <urn:> . { ?x :src ?y } => { ?x :p ?y } .");
                for i in 0..6 {
                    let end = target.replace('%', &i.to_string());
                    doc.push_str(&format!(" :s :src :m{i} . :m{i} :q {end} ."));
                }
                for (output, counts) in [(":out", expected), (":p", [0; 3])] {
                    let rule = format!("{{ {body} }} => {{ ?x {output} ?z }} .");
                    check(&format!("{doc} {rule}"), counts);
                    if target == ":end" {
                        check(&format!("{doc} :s {output} :end . {rule}"), [0; 3]);
                    }
                }
            }
        }
    }

    #[test]
    fn final_chain_deduplicates_wide_deltas_in_firing_order() {
        let check = |doc: &str, expected| {
            let before = STREAMED_ROWS.get();
            compare_join_with_metered(doc);
            assert_eq!(STREAMED_ROWS.get() - before, expected, "{doc}");
        };
        let seed = ":s :src :d, :e . { ?x :src ?y } => { ?x :p ?y } .";
        for body in ["?x :p ?y . ?y :q ?z", "?y :q ?z . ?x :p ?y"] {
            // A fresh output can stream. The recursive variant already has
            // p rows and must use the scheduler, even for a wide delta.
            let recursive = ":s :p :b, :c . :b :q :d . :c :q :e .";
            for (input, output, later, stream) in [
                (seed, ":out", "{ :s :out :f } => { :e :q :g } .", true),
                (recursive, ":p", "{ :s :p :f } => { :f :q :g } .", false),
            ] {
                let rule = format!("{{ {body} }} => {{ ?x {output} ?z }} .");
                let paths = format!("@prefix : <urn:> . {input} :d :q :f . :e :q :f .");
                check(&format!("{paths} {later} {rule}"), usize::from(stream));
                for (before, after) in [
                    ("{ ?x :p ?y } <= { ?x :missing ?y } .", ""),
                    (":z :out :other .", ""),
                    (":z :q (:list) .", ""),
                    (":z :p (:list) .", ""),
                    ("{ ?x :p :d } => { ?x :other :y } .", ""),
                    ("{ ?x :t ?y . ?y :t ?z } => { ?x :t ?z } .", ""),
                    ("", "{ ?x :missing ?y } => { ?x :p ?y } ."),
                ] {
                    check(&format!("{paths} {before} {rule} {after}"), 0);
                }

                // Fill the global set before the duplicate. An old fact was
                // filtered before queueing, but a second derivation of a new
                // fact still went through insertion, which can grow the set.
                let mut set = FxHashSet::<[Term; 3]>::default();
                set.reserve(12);
                let asserted = parser::parse(&paths).unwrap().facts.len();
                let old = format!(":s {output} :f .");
                for (extra, added, fresh) in [
                    (old.as_str(), 1, 0),
                    ("", 0, 1),
                    (":d :q :g . :e :q :g .", 2, 2),
                ] {
                    let mut doc = format!("{paths} {extra} {rule}");
                    for i in asserted + added + 2 + fresh..set.capacity() {
                        doc.push_str(&format!(" :pad :tag :n{i} ."));
                    }
                    check(&doc, if stream { fresh } else { 0 });
                }
            }
        }

        // A lone delta continues through the existing scheduler.
        check(
            "@prefix : <urn:> . :s :p :a . :a :q :b . :b :q :c, :d .
             { ?x :p ?y . ?y :q ?z } => { ?x :p ?z } .",
            0,
        );
        check(
            "@prefix : <urn:> . :s :src :b . :b :q :c, :d .
             { ?x :src ?y } => { ?x :p ?y } . { ?x :p ?y . ?y :q ?z } => { ?x :out ?z } .",
            0,
        );

        // Both atoms seed the same pair. The target relation starts empty.
        check(
            "@prefix : <urn:> . :a :src :b . :b :src :c .
             { ?x :src ?y } => { ?x :p ?y } .
             { ?x :p ?y . ?y :p ?z } => { ?x :out ?z } .",
            1,
        );
    }

    #[test]
    fn composition_matches_general_firings_and_proofs() {
        for (p, q, r) in [
            ("p", "q", "p"),
            ("p", "q", "q"),
            ("p", "q", "r"),
            ("p", "p", "r"),
        ] {
            for reverse in [false, true] {
                let mut atoms = [format!("?x :{p} ?y"), format!("?y :{q} ?z")];
                if reverse {
                    atoms.reverse();
                }
                let src = format!(
                    r#"@prefix : <http://ex/> .
                    :a :p :b, :c . :b :q :d . :c :q :d . :d :q :a . :b :p :c .
                    :d :q "value" . _:k :p :a . :d :seed :e . :e :tail :f .
                    {{ ?x :seed ?y }} => {{ ?x :p ?y }} .
                    {{ ?x :tail ?y }} => {{ ?x :q ?y }} .
                    {{ {} . {} }} => {{ ?x :{r} ?z }} .
                    {{ ?x :seed ?y }} => {{ :a :{r} :d }} ."#,
                    atoms[0], atoms[1]
                );
                compare_join_with_metered(&src);
            }
        }
    }

    #[test]
    fn composition_declines_before_emitting_and_preserves_join_limits() {
        use super::*;

        let src = "@prefix : <http://ex/> . :a :p :b . :b :q :c .
                   { ?x :p ?y . ?y :q ?z } => { ?x :r ?z } .";
        let parsed = parser::parse(src).unwrap();
        let rule = &parsed.rules[0];
        let chain = Composition::detect(rule).unwrap();
        let mut facts = FactIndex::from_iter(parsed.facts);
        let mut joined = Vec::new();
        assert!(chain.visit(&facts.p, None, |g, _| joined.push(own_projection(g))));
        let iri = |name: &str| Term::Iri(format!("http://ex/{name}"));
        assert_eq!(joined, [[iri("a"), iri("r"), iri("c")]]);

        // The guard is rechecked each round, including for a delta seed.
        let row = SharedFact::new([iri("b"), iri("q"), Term::List(vec![iri("d")])]);
        assert!(facts.insert(row.clone()));
        let mut delta = RoundDelta::default();
        delta.push(row.into());
        for changes in [None, Some(&DeltaSeeds::new(&delta))] {
            assert!(!chain.visit(&facts.p, changes, |_, _| panic!("partial firing")));
        }
        let mixed = format!("{src} :b :seed :d . {{ :b :seed ?v }} => {{ :b :q ( ?v ) }} .");
        let out = reason_n3_terms(&mixed, None).unwrap();
        assert!(out
            .derived
            .contains(&[iri("a"), iri("r"), Term::List(vec![iri("d")])]));

        for (name, limits) in [
            (
                "max_join_rows",
                ClosureLimits {
                    max_join_rows: 2,
                    ..ClosureLimits::default()
                },
            ),
            (
                "max_total_join_rows",
                ClosureLimits {
                    max_total_join_rows: 2,
                    ..ClosureLimits::default()
                },
            ),
        ] {
            // Two joined rows fit. The firing itself still has to be charged.
            let Err(err) =
                reason_n3_terms_with_limits(src, None, None, NegationCycles::Reject, limits)
            else {
                panic!("ignored {name}")
            };
            assert!(err.contains(name), "{err}");
        }

        // Repeating an endpoint adds an equality constraint.
        let repeated = src.replace("?z", "?x");
        let parsed = parser::parse(&repeated).unwrap();
        assert!(Composition::detect(&parsed.rules[0]).is_none());
        assert!(reason_n3_terms(&repeated, None).unwrap().derived.is_empty());
    }

    #[test]
    fn transitive_via_rule() {
        // Define transitivity with an N3 rule and close a chain.
        let src = r#"
            @prefix : <http://ex/> .
            :a :before :b . :b :before :c . :c :before :d .
            { ?x :before ?y . ?y :before ?z } => { ?x :before ?z } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/a", "http://ex/before", "http://ex/c"));
        assert!(has(&d, &s, "http://ex/a", "http://ex/before", "http://ex/d"));
        assert!(has(&d, &s, "http://ex/b", "http://ex/before", "http://ex/d"));
    }

    #[test]
    fn functional_math_sum_and_product() {
        // (?a ?b) math:sum ?s computes ?s; chained with product.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :rect :width 4 ; :height 5 .
            { ?r :width ?w . ?r :height ?h . (?w ?h) math:product ?area } => { ?r :area ?area } .
            { ?r :width ?w . ?r :height ?h . (?w ?h) math:sum ?half } => { ?r :perimeterHalf ?half } .
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        let area_id = d.intern_lit("20", int, None); // 4*5
        let half_id = d.intern_lit("9", int, None); // 4+5
        assert!(s.contains(&[id(&d, "http://ex/rect"), id(&d, "http://ex/area"), area_id]), "math:product 4*5=20");
        assert!(s.contains(&[id(&d, "http://ex/rect"), id(&d, "http://ex/perimeterHalf"), half_id]), "math:sum 4+5=9");
    }

    #[test]
    fn functional_string_length() {
        // ?w string:length ?n  — Unicode scalar count (T12).
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :word "hello" .
            { ?x :word ?w . ?w string:length ?n } => { ?x :wordLen ?n } .
        "#;
        let (mut d, s) = closure(src);
        let five = d.intern_lit("5", "http://www.w3.org/2001/XMLSchema#integer", None);
        assert!(s.contains(&[id(&d, "http://ex/a"), id(&d, "http://ex/wordLen"), five]), "string:length(hello)=5");
    }

    #[test]
    fn string_matches_regex() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :code "AB-123" . :b :code "xyz" .
            { ?x :code ?c . ?c string:matches "^[A-Z]+-[0-9]+$" } => { ?x a :Valid } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/a", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Valid"));
        assert!(!has(&d, &s, "http://ex/b", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Valid"));
    }

    #[test]
    fn string_replace_regex() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :raw "a1b2c3" .
            { ?x :raw ?r . ( ?r "[0-9]" "_" ) string:replace ?out } => { ?x :clean ?out } .
        "#;
        let (mut d, s) = closure(src);
        let expected = d.intern_lit("a_b_c_", "http://www.w3.org/2001/XMLSchema#string", None);
        assert!(s.contains(&[id(&d, "http://ex/a"), id(&d, "http://ex/clean"), expected]), "replace [0-9]->_ = a_b_c_");
    }

    #[test]
    fn functional_math_remainder_intquotient() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :x :v 17 .
            { ?x :v ?v . (?v 5) math:remainder ?r . (?v 5) math:integerQuotient ?q } => { ?x :rem ?r . ?x :quot ?q } .
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        assert!(s.contains(&[id(&d, "http://ex/x"), id(&d, "http://ex/rem"), d.intern_lit("2", int, None)]), "17 mod 5 = 2");
        assert!(s.contains(&[id(&d, "http://ex/x"), id(&d, "http://ex/quot"), d.intern_lit("3", int, None)]), "17 div 5 = 3");
    }

    #[test]
    fn functional_list_first_last() {
        // ( … ) list:first / list:last over a rule-local collection (T12).
        let src = r#"
            @prefix : <http://ex/> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            { ( :a :b :c ) list:first ?f . ( :a :b :c ) list:last ?z } => { :s :first ?f . :s :last ?z } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/s", "http://ex/first", "http://ex/a"));
        assert!(has(&d, &s, "http://ex/s", "http://ex/last", "http://ex/c"));
    }

    #[test]
    fn path_syntax_forward() {
        // `?x!:mother :knows ?f` — the path ?x!:mother is the mother node; desugars to
        // (?x :mother _m)(_m :knows ?f).
        let src = r#"
            @prefix : <http://ex/> .
            :alice :mother :mary .
            :mary :knows :bob .
            { ?x!:mother :knows ?f } => { ?x :motherKnows ?f } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/alice", "http://ex/motherKnows", "http://ex/bob"), "forward path !");
    }

    #[test]
    fn path_syntax_backward() {
        // `?x^:mother` — the subject whose :mother is ?x (i.e. ?x's children).
        let src = r#"
            @prefix : <http://ex/> .
            :alice :mother :mary .
            { ?child :mother ?m . ?m^:mother :name ?cn } => { ?m :hasChildNamed ?cn } .
            :alice :name "Alice" .
        "#;
        // ?m^:mother is a child of ?m; simpler: verify ^ desugars to a backward triple.
        let (d, s) = closure(src);
        // ?m=mary: mary^:mother = alice (alice :mother mary); alice :name "Alice"
        // ⊢ mary :hasChildNamed "Alice".
        assert!(
            s.iter().any(|[a, p, _]| *a == id(&d, "http://ex/mary") && *p == id(&d, "http://ex/hasChildNamed")),
            "backward path ^ derived mary :hasChildNamed"
        );
    }

    #[test]
    fn scoped_negation_not_includes() {
        // log:notIncludes with an UNBOUND scope — negation as failure against
        // the store (the engine's documented idiom): a Person with no
        // recorded email is :NoEmail.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :alice a :Person .
            :bob a :Person .
            :bob :hasEmail "bob@x" .
            { ?x a :Person . ?store log:notIncludes { ?x :hasEmail ?e } } => { ?x a :NoEmail } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/alice", ty, "http://ex/NoEmail"), "alice has no email → NoEmail");
        assert!(!has(&d, &s, "http://ex/bob", ty, "http://ex/NoEmail"), "bob has email → excluded");
    }

    #[test]
    fn empty_formula_includes_nothing() {
        // `{}` is the EMPTY formula (cwm builtins.n3): it includes nothing —
        // not even true builtin atoms — and notIncludes everything.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :seed :p :o .
            { {} log:includes { :a log:equalTo :a } } => { :s a :Leak } .
            { {} log:notIncludes { :a log:equalTo :a } } => { :s a :Clean } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(!has(&d, &s, "http://ex/s", ty, "http://ex/Leak"), "empty formula includes nothing");
        assert!(has(&d, &s, "http://ex/s", ty, "http://ex/Clean"), "empty formula notIncludes everything");
    }

    /// `rdf:first` in a pattern reads a list that the scope holds, or a statement that the
    /// scope states, in whatever order the pattern names them.
    #[test]
    fn a_list_relation_in_a_pattern_waits_for_its_list_or_reads_the_scope() {
        let first = |scope: &str, pattern: &str| {
            let src = format!(
                "@prefix : <http://ex/> . @prefix log: <{LOG}> . \
                 @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> . :seed :p :o . \
                 {{ {{ {scope} }} log:includes {{ {pattern} }} }} => {{ :out :first ?x }} ."
            );
            let facts = crate::reason_n3_terms(&src, None).unwrap().facts;
            let mut found: Vec<String> = facts
                .into_iter()
                .filter(|f| f[0] == Term::Iri("http://ex/out".into()))
                .map(|f| serialize::display_lossy(&f[2]))
                .collect();
            found.sort();
            found.join(" ")
        };
        let (a, b) = ("<http://ex/a>", "<http://ex/b>");
        assert_eq!(first(":l rdf:first :a", "?l rdf:first ?x"), a);
        assert_eq!(first(":l rdf:first :a . :m rdf:first :b", "?l rdf:first ?x"), format!("{a} {b}"));
        assert_eq!(first(":s :p ( :a :b )", "?l rdf:first ?x"), "");
        assert_eq!(first(":s :p ( :a :b )", "?l rdf:first ?x . :s :p ?l"), a);
        assert_eq!(first(":s :p ( :a :b )", ":s :p ?l . ?l rdf:first ?x"), a);
        let second = "?m rdf:first ?x . ?l rdf:rest ?m . :s :p ?l";
        assert_eq!(first(":s :p ( :a :b )", second), b);
    }

    #[test]
    fn includes_quantifier_matrix() {
        // The cwm quantifiers_limited matrix: pattern existentials are
        // wildcards; scope quantified terms are opaque constants.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :seed :p :o .
            { { :foo :bar :baz } log:includes { @forSome :foo . :foo :bar :baz } } => { :a2 a :S } .
            { { @forAll :foo . :foo :bar :baz } log:includes { @forSome :foo . :foo :bar :baz } } => { :c2 a :S } .
            { { @forSome :foo . :foo :bar :baz } log:includes { :foo :bar :baz } } => { :b1 a :S } .
            { { @forAll :foo . :foo :bar :baz } log:includes { :foo :bar :baz } } => { :c1 a :S } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/a2", ty, "http://ex/S"), "existential pattern matches ground scope");
        assert!(has(&d, &s, "http://ex/c2", ty, "http://ex/S"), "existential pattern matches universal scope");
        assert!(!has(&d, &s, "http://ex/b1", ty, "http://ex/S"), "ground pattern vs existential scope: no");
        assert!(!has(&d, &s, "http://ex/c1", ty, "http://ex/S"), "ground pattern vs universal scope: no (cwm)");
    }

    #[test]
    fn log_supports_closes_scope() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :seed :p :o .
            { { :a :b :c . { :a :b :c } => { :d :e :f } } log:supports { :a :b :c . :d :e :f } }
              => { :q a :S } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/q", ty, "http://ex/S"), "supports = containment in the scope's closure");
    }

    #[test]
    fn string_contains_filter() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :label "hello world" .
            :b :label "goodbye" .
            { ?x :label ?l . ?l string:contains "world" } => { ?x a :Matched } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/Matched"), "string:contains match");
        assert!(!has(&d, &s, "http://ex/b", ty, "http://ex/Matched"), "non-match excluded");
    }

    #[test]
    fn list_member_generator() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            :s :p :o .
            { ( :a :b :c ) list:member ?x } => { ?x a :Listed } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        for m in ["a", "b", "c"] {
            assert!(has(&d, &s, &format!("http://ex/{m}"), ty, "http://ex/Listed"), "list:member {m}");
        }
    }

    #[test]
    fn time_components_and_unary_math() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :e :when "2024-03-15T10:30:45"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
            :e :temp -5 .
            { ?x :when ?d . ?d time:year ?y . ?d time:month ?mo . ?d time:day ?dd } => { ?x :y ?y ; :mo ?mo ; :dd ?dd } .
            { ?x :temp ?t . ?t math:absoluteValue ?a } => { ?x :absTemp ?a } .
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        let lit = |d: &mut Dict, n: &str| d.intern_lit(n, int, None);
        let (y, mo, dd, a) = (lit(&mut d, "2024"), lit(&mut d, "3"), lit(&mut d, "15"), lit(&mut d, "5"));
        let e = id(&d, "http://ex/e");
        assert!(s.contains(&[e, id(&d, "http://ex/y"), y]), "time:year = 2024");
        assert!(s.contains(&[e, id(&d, "http://ex/mo"), mo]), "time:month = 3");
        assert!(s.contains(&[e, id(&d, "http://ex/dd"), dd]), "time:day = 15");
        assert!(s.contains(&[e, id(&d, "http://ex/absTemp"), a]), "math:absoluteValue(-5) = 5");
    }

    #[test]
    fn math_max_and_list_length() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            :d :seed "x" .
            { ( 3 7 2 ) math:max ?m . ( 3 7 2 ) list:length ?n } => { :d :maxVal ?m ; :count ?n } .
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        let seven = d.intern_lit("7", int, None);
        let three = d.intern_lit("3", int, None);
        assert!(s.contains(&[id(&d, "http://ex/d"), id(&d, "http://ex/maxVal"), seven]), "math:max = 7");
        assert!(s.contains(&[id(&d, "http://ex/d"), id(&d, "http://ex/count"), three]), "list:length = 3");
    }

    #[test]
    fn list_member_with_bound_variables() {
        // list:member resolves members THROUGH the current binding: ( ?v :extra ) with ?v
        // joined from data generates one binding per (substituted) member.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            :s :p :o1 . :s :p :o2 .
            { :s :p ?v . ( ?v :extra ) list:member ?m } => { ?m a :Seen } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        for m in ["o1", "o2", "extra"] {
            assert!(has(&d, &s, &format!("http://ex/{m}"), ty, "http://ex/Seen"), "list:member {m}");
        }
    }

    #[test]
    fn list_in_generator() {
        // ?x list:in ( … ) — the inverse direction of list:member.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            :seed :p :o .
            { ?x list:in ( :a :b ) } => { ?x a :InList } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/InList"), "list:in a");
        assert!(has(&d, &s, "http://ex/b", ty, "http://ex/InList"), "list:in b");
        assert!(!has(&d, &s, "http://ex/o", ty, "http://ex/InList"), "non-member excluded");
    }

    #[test]
    fn string_lower_upper_case() {
        // string:lowerCase / string:upperCase — functional, Unicode-aware case mapping.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :word "HeLLo Wörld" .
            { ?x :word ?w . ?w string:lowerCase ?l . ?w string:upperCase ?u } => { ?x :lower ?l ; :upper ?u } .
        "#;
        let (mut d, s) = closure(src);
        let xs = "http://www.w3.org/2001/XMLSchema#string";
        let lo = d.intern_lit("hello wörld", xs, None);
        let up = d.intern_lit("HELLO WÖRLD", xs, None);
        assert!(s.contains(&[id(&d, "http://ex/a"), id(&d, "http://ex/lower"), lo]), "string:lowerCase");
        assert!(s.contains(&[id(&d, "http://ex/a"), id(&d, "http://ex/upper"), up]), "string:upperCase");
    }

    /// #3712 tripwire: every printable ASCII byte + a control + 2-/4-byte UTF-8 — exactly the
    /// RFC 3986 unreserved set passes through; the rest is uppercase `%XX` per UTF-8 byte.
    #[test]
    fn encode_for_uri_pins_the_unreserved_set() {
        let all: String = (0x20u8..0x7f)
            .map(char::from)
            .chain("\t\né😀".chars())
            .collect();
        assert_eq!(
            encode_for_uri(&all),
            "%20%21%22%23%24%25%26%27%28%29%2A%2B%2C-.%2F0123456789%3A%3B%3C%3D%3E%3F%40ABCDEFGHIJKLMNOPQRSTUVWXYZ%5B%5C%5D%5E_%60abcdefghijklmnopqrstuvwxyz%7B%7C%7D~%09%0A%C3%A9%F0%9F%98%80"
        );
    }

    #[test]
    fn string_encode_for_uri() {
        // string:encodeForUri — RFC 3986 percent-encoding (fn:encode-for-uri set):
        // unreserved untouched, delimiters/space encoded, non-ASCII as UTF-8 bytes
        // with uppercase hex. Object-ground use acts as an equality filter.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :raw "AZaz09-._~" .
            :b :raw "https://alice.ex/card#me&client=x" .
            :c :raw "café déjà" .
            { ?x :raw ?r . ?r string:encodeForUri ?e } => { ?x :enc ?e } .
            { ?x :raw ?r . ?r string:encodeForUri "AZaz09-._~" } => { ?x a :Unchanged } .
        "#;
        let (mut d, s) = closure(src);
        let xs = "http://www.w3.org/2001/XMLSchema#string";
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        let ea = d.intern_lit("AZaz09-._~", xs, None);
        let eb = d.intern_lit("https%3A%2F%2Falice.ex%2Fcard%23me%26client%3Dx", xs, None);
        let ec = d.intern_lit("caf%C3%A9%20d%C3%A9j%C3%A0", xs, None);
        assert!(s.contains(&[id(&d, "http://ex/a"), id(&d, "http://ex/enc"), ea]), "unreserved untouched");
        assert!(s.contains(&[id(&d, "http://ex/b"), id(&d, "http://ex/enc"), eb]), "delimiters encoded");
        assert!(s.contains(&[id(&d, "http://ex/c"), id(&d, "http://ex/enc"), ec]), "UTF-8 bytes, uppercase hex");
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/Unchanged"), "ground object: filter passes");
        assert!(!has(&d, &s, "http://ex/b", ty, "http://ex/Unchanged"), "ground object: filter rejects");
        // the helper directly (shared with sparq-solid's session-side pair minting)
        assert_eq!(super::encode_for_uri(" %"), "%20%25", "space and percent themselves");
        assert_eq!(super::encode_for_uri("नमस्ते"), "%E0%A4%A8%E0%A4%AE%E0%A4%B8%E0%A5%8D%E0%A4%A4%E0%A5%87");
    }

    #[test]
    fn string_not_matches_regex() {
        // string:notMatches — negated regex filter.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :code "abc" . :b :code "123" .
            { ?x :code ?c . ?c string:notMatches "^[0-9]+$" } => { ?x a :NonNumeric } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/NonNumeric"), "abc does not match digits");
        assert!(!has(&d, &s, "http://ex/b", ty, "http://ex/NonNumeric"), "123 matches → excluded");
    }

    #[test]
    fn log_includes_ground_formula() {
        // Ground-formula containment: { f } log:includes { pattern } matches the pattern
        // against the SUBJECT formula's triples (not the store) and binds its variables.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :x :q :y .
            { { :a :p :b . :c :p :d } log:includes { ?s :p :b } } => { ?s a :FoundInFormula } .
            { { :a :p :b } log:includes { :x :q :y } } => { :s a :StoreLeak } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/FoundInFormula"), "?s bound inside the formula");
        assert!(!has(&d, &s, "http://ex/c", ty, "http://ex/FoundInFormula"), ":c :p :d does not match ?s :p :b");
        // :x :q :y IS in the store but NOT in the subject formula — must not leak through.
        assert!(!has(&d, &s, "http://ex/s", ty, "http://ex/StoreLeak"), "formula scope must not see the store");
    }

    #[test]
    fn log_not_includes_ground_formula() {
        // notIncludes over a ground subject formula: containment failure, scoped to it.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :seed :p :o .
            { { :a :p :b } log:notIncludes { :a :p :c } } => { :s :notInc :yes } .
            { { :a :p :b } log:notIncludes { :a :p :b } } => { :s :bad :yes } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/s", "http://ex/notInc", "http://ex/yes"), "absent triple → notIncludes holds");
        assert!(!has(&d, &s, "http://ex/s", "http://ex/bad", "http://ex/yes"), "present triple → notIncludes fails");
    }

    #[test]
    fn trig_exact_values() {
        // The EYE trig family at exact points: sin 0 = 0, cos 0 = 1, sin(π/2) = 1, tan 0 = 0,
        // acos 1 = 0, sinh 0 = 0, cosh 0 = 1, tanh 0 = 0 (all exact in IEEE f64).
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :t :seed 0 .
            { ?x :seed ?z .
              ?z math:sin ?s . ?z math:cos ?c . ?z math:tan ?t .
              ?z math:sinh ?sh . ?z math:cosh ?ch . ?z math:tanh ?th .
              1 math:acos ?ac . 1.5707963267948966 math:sin ?shalf }
            => { ?x :sin ?s ; :cos ?c ; :tan ?t ; :sinh ?sh ; :cosh ?ch ; :tanh ?th ;
                    :acos1 ?ac ; :sinHalfPi ?shalf } .
        "#;
        let (mut d, s) = closure(src);
        // The real-valued (trig) family is double-typed, cwm-style e-notation.
        let dbl = "http://www.w3.org/2001/XMLSchema#double";
        let zero = d.intern_lit("0.0e0", dbl, None);
        let one = d.intern_lit("1.0e0", dbl, None);
        let t = id(&d, "http://ex/t");
        for (p, v) in [
            ("sin", zero), ("cos", one), ("tan", zero), ("sinh", zero), ("cosh", one),
            ("tanh", zero), ("acos1", zero), ("sinHalfPi", one),
        ] {
            assert!(s.contains(&[t, id(&d, &format!("http://ex/{p}")), v]), "math:{p} exact value");
        }
    }

    #[test]
    fn trig_domain_error_fails_premise() {
        // asin 2 is NaN — the premise must FAIL (no binding), not emit a NaN literal.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :seed :p :o .
            { 2 math:asin ?x } => { :s :bad ?x } .
        "#;
        let (d, s) = closure(src);
        assert!(!s.iter().any(|[a, p, _]| *a == id(&d, "http://ex/s") && *p == id(&d, "http://ex/bad")));
    }

    #[test]
    fn degrees_radians_roundtrip() {
        // π rad math:degrees 180; 180° math:radians π (both exact in f64, same ops as eye.pl).
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :a :rad 3.141592653589793 . :a :deg 180 .
            { ?x :rad ?r . ?r math:degrees ?d } => { ?x :inDegrees ?d } .
            { ?x :deg ?g . ?g math:radians ?r2 } => { ?x :inRadians ?r2 } .
        "#;
        let (mut d, s) = closure(src);
        let dbl = "http://www.w3.org/2001/XMLSchema#double";
        let deg = d.intern_lit("1.8e2", dbl, None);
        let rad = d.intern_lit("3.141592653589793e0", dbl, None);
        let a = id(&d, "http://ex/a");
        assert!(s.contains(&[a, id(&d, "http://ex/inDegrees"), deg]), "π rad = 180°");
        assert!(s.contains(&[a, id(&d, "http://ex/inRadians"), rad]), "180° = π rad");
    }

    #[test]
    fn logarithm_and_atan2() {
        // (x base) math:logarithm log_base(x); (x y) math:atan2 = atan(x/y) (EYE's impl).
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :seed :p :o .
            { (8 2) math:logarithm ?l . (1024 2) math:logarithm ?k . (0 1) math:atan2 ?a }
            => { :s :log8 ?l ; :log1024 ?k ; :atan ?a } .
            { (5 1) math:logarithm ?bad } => { :s :badLog ?bad } .
        "#;
        let (mut d, s) = closure(src);
        let dbl = "http://www.w3.org/2001/XMLSchema#double";
        let st = id(&d, "http://ex/s");
        let three = d.intern_lit("3.0e0", dbl, None);
        let ten = d.intern_lit("1.0e1", dbl, None);
        let zero = d.intern_lit("0.0e0", dbl, None);
        assert!(s.contains(&[st, id(&d, "http://ex/log8"), three]), "log_2 8 = 3");
        assert!(s.contains(&[st, id(&d, "http://ex/log1024"), ten]), "log_2 1024 = 10");
        assert!(s.contains(&[st, id(&d, "http://ex/atan"), zero]), "atan2(0,1) = 0");
        assert!(!s.iter().any(|[a, p, _]| *a == st && *p == id(&d, "http://ex/badLog")), "base 1 fails");
    }

    #[test]
    fn string_format_subset() {
        // %s / %d / %% work; an unsupported directive fails the premise (no mangling).
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :seed :p :o .
            { ("%s scored %d%%" "alice" 95) string:format ?out } => { :s :msg ?out } .
            { ("%x" 255) string:format ?bad } => { :s :hex ?bad } .
        "#;
        let (mut d, s) = closure(src);
        let msg = d.intern_lit("alice scored 95%", "http://www.w3.org/2001/XMLSchema#string", None);
        let st = id(&d, "http://ex/s");
        assert!(s.contains(&[st, id(&d, "http://ex/msg"), msg]), "%s/%d/%% formatting");
        assert!(!s.iter().any(|[a, p, _]| *a == st && *p == id(&d, "http://ex/hex")), "%x unsupported → fails");
    }

    #[test]
    fn string_scrape_capture_group() {
        // EYE biP.n3 strs1: the FIRST capture group of the first match, as xsd:string.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :seed :p :o .
            { ("http://example.org/1995/manifesto" "http://([^/]+)/([^/]+)") string:scrape ?h }
            => { :s :host ?h } .
        "#;
        let (mut d, s) = closure(src);
        let host = d.intern_lit("example.org", "http://www.w3.org/2001/XMLSchema#string", None);
        assert!(s.contains(&[id(&d, "http://ex/s"), id(&d, "http://ex/host"), host]), "capture group 1");
    }

    #[test]
    fn log_conjunction_merges_formulae() {
        // EYE biP.n3 logc2/logc3 semantics: merge a list of formulae (empties contribute
        // nothing); the result can be a log:includes scope in the same premise.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :seed :p :o .
            { ({} {:u :v :w} {:x :y :z. :j :k :l}) log:conjunction {:u :v :w. :x :y :z. :j :k :l} }
            => { :s :merged :exact } .
            { ( {:a :p :b} {:c :q :d} ) log:conjunction ?F . ?F log:includes { ?s :q :d } }
            => { ?s a :FoundViaConjunction } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/s", "http://ex/merged", "http://ex/exact"), "exact merge (logc2)");
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/c", ty, "http://ex/FoundViaConjunction"), "merged formula as scope");
    }

    #[test]
    fn log_uri_both_directions() {
        // forward: IRI → its text as xsd:string; reverse: string → the IRI it names.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :alice :knows :bob .
            { :alice log:uri ?u } => { :r :uriStr ?u } .
            { ?who log:uri "http://ex/bob" } => { ?who a :Named } .
        "#;
        let (mut d, s) = closure(src);
        let u = d.intern_lit("http://ex/alice", "http://www.w3.org/2001/XMLSchema#string", None);
        assert!(s.contains(&[id(&d, "http://ex/r"), id(&d, "http://ex/uriStr"), u]), "IRI → string");
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/bob", ty, "http://ex/Named"), "string → IRI");
    }

    #[test]
    fn log_dtlit_both_directions() {
        // forward: ( "lex" xsd:dt ) → "lex"^^xsd:dt; reverse: decompose a ground literal.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :e :when "2024-03-15T10:30:45"^^xsd:dateTime .
            { ("2024-01-01" xsd:date) log:dtlit ?lit . ?lit time:year ?y } => { :d :y ?y } .
            { ?x :when ?w . (?lex ?dt) log:dtlit ?w } => { ?x :lexOf ?lex ; :dtOf ?dt } .
        "#;
        let (mut d, s) = closure(src);
        let y = d.intern_lit("2024", "http://www.w3.org/2001/XMLSchema#integer", None);
        assert!(s.contains(&[id(&d, "http://ex/d"), id(&d, "http://ex/y"), y]), "forward dtlit feeds time:year");
        let lex = d.intern_lit("2024-03-15T10:30:45", "http://www.w3.org/2001/XMLSchema#string", None);
        let e = id(&d, "http://ex/e");
        assert!(s.contains(&[e, id(&d, "http://ex/lexOf"), lex]), "reverse: lexical part");
        assert!(
            s.contains(&[e, id(&d, "http://ex/dtOf"), id(&d, "http://www.w3.org/2001/XMLSchema#dateTime")]),
            "reverse: datatype part"
        );
    }

    #[test]
    fn math_member_count() {
        // EYE biP.n3 mathm1/mathm2: list length, or DISTINCT triple count of a formula.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :seed :p :o .
            { (:u :v :u) math:memberCount ?n } => { :s :listCount ?n } .
            { {:s :p :o1. :s :p :o2. :s :p :o1} math:memberCount ?m } => { :s :graphCount ?m } .
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        let st = id(&d, "http://ex/s");
        assert!(s.contains(&[st, id(&d, "http://ex/listCount"), d.intern_lit("3", int, None)]), "list len 3");
        assert!(s.contains(&[st, id(&d, "http://ex/graphCount"), d.intern_lit("2", int, None)]), "2 distinct");
    }

    #[test]
    fn string_contains_ignoring_case() {
        // EYE biP.n3 strci1: "Tim" string:containsIgnoringCase "IM".
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :a :name "Tim" . :b :name "Bob" .
            { ?x :name ?n . ?n string:containsIgnoringCase "IM" } => { ?x a :Match } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/Match"), "case-insensitive hit");
        assert!(!has(&d, &s, "http://ex/b", ty, "http://ex/Match"), "non-match excluded");
    }

    #[test]
    fn first_class_list_unification() {
        // `( ?x )` unifies structurally with a data list `( 17 )` (cwm unify2).
        let src = r#"
            @prefix : <http://ex/> .
            ( 17 ) a :TestCase .
            { ( ?x ) a :TestCase } => { ?x a :RESULT } .
        "#;
        let (mut d, s) = closure(src);
        let i17 = d.intern_lit("17", "http://www.w3.org/2001/XMLSchema#integer", None);
        let ty = id(&d, "http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
        assert!(s.contains(&[i17, ty, id(&d, "http://ex/RESULT")]), "list unification binds ?x=17");
    }

    #[test]
    fn list_append_builtin() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            :seed :p :o .
            { ((1 2) (3)) list:append (1 2 3) } => { :s a :AppendOk } .
            { (() (1)) list:append (1) } => { :s a :EmptyOk } .
            { ((:a) (:b)) list:append ?out . ?out list:member ?m } => { ?m a :Member } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/s", ty, "http://ex/AppendOk"), "append filter");
        assert!(has(&d, &s, "http://ex/s", ty, "http://ex/EmptyOk"), "empty list append");
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/Member"), "constructed list is iterable");
        assert!(has(&d, &s, "http://ex/b", ty, "http://ex/Member"), "constructed list is iterable");
    }

    #[test]
    fn list_iterate_and_virtual_first_rest() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            ((:q)) a :Thing .
            { (:a :b) list:iterate (1 ?v) } => { ?v a :Second } .
            { ?X a :Thing . ?X rdf:rest ?Y } => { ?Y a :Thing } .
            { ?X a :Thing; rdf:first (?B) } => { ?B a :GreatThing } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(has(&d, &s, "http://ex/b", ty, "http://ex/Second"), "list:iterate index/value");
        assert!(has(&d, &s, "http://ex/q", ty, "http://ex/GreatThing"), "virtual rdf:first over list");
    }

    /// GH #6745: the `math:` comparisons and the bound-object value check of a functional
    /// `math:` builtin follow XPath numeric type promotion by DATATYPE — exact for
    /// integer/decimal pairs (past 2^53 and past i128), `xsd:float` when the other side
    /// is integer/decimal/float, `xsd:double` when either side is a double; `NaN` is
    /// unordered; an ill-typed operand never matches.
    #[test]
    fn math_comparisons_follow_xpath_numeric_promotion() {
        let cases: &[(&str, bool)] = &[
            // integer vs integer: exact at arbitrary precision.
            ("9007199254740993 math:equalTo 9007199254740992", false),
            ("9007199254740993 math:greaterThan 9007199254740992", true),
            ("9007199254740993 math:notEqualTo 9007199254740992", true),
            ("170141183460469231731687303715884105728 math:greaterThan 170141183460469231731687303715884105727", true),
            ("170141183460469231731687303715884105728 math:equalTo 170141183460469231731687303715884105727", false),
            // derived integer types are integers.
            ("\"5\"^^xsd:int math:greaterThan \"4\"^^xsd:byte", true),
            ("\"5\"^^xsd:long math:equalTo 5.0", true),
            // integer + decimal -> decimal: exact.
            ("1 math:equalTo 1.0", true),
            ("9007199254740993 math:greaterThan 9007199254740992.5", true),
            ("0.30000000000000000001 math:greaterThan 0.3", true),
            ("0.30000000000000000001 math:equalTo 0.3", false),
            ("0.3 math:lessThan 0.30000000000000000001", true),
            ("0.3 math:notLessThan 0.30000000000000000001", false),
            ("0.30 math:notGreaterThan 0.3", true),
            // decimal / integer + float -> float.
            ("0.1 math:equalTo \"0.1\"^^xsd:float", true),
            ("0.1 math:lessThan \"0.1\"^^xsd:float", false),
            ("16777217 math:equalTo \"16777216\"^^xsd:float", true),
            ("\"1.5\"^^xsd:float math:greaterThan 1.25", true),
            // float + double -> double (the float widens exactly).
            ("\"0.1\"^^xsd:float math:equalTo \"0.1\"^^xsd:double", false),
            ("\"0.1\"^^xsd:float math:greaterThan \"0.1\"^^xsd:double", true),
            ("\"0.5\"^^xsd:float math:equalTo 0.5e0", true),
            // integer / decimal + double -> double.
            ("9007199254740993 math:equalTo 9007199254740992e0", true),
            ("\"1\"^^xsd:double math:equalTo 1.0", true),
            ("0.30000000000000000001 math:equalTo 0.3e0", true),
            // NaN is unordered: only notEqualTo holds.
            ("\"NaN\"^^xsd:double math:equalTo \"NaN\"^^xsd:double", false),
            ("\"NaN\"^^xsd:double math:notEqualTo \"NaN\"^^xsd:double", true),
            ("\"NaN\"^^xsd:float math:notGreaterThan 1", false),
            ("\"NaN\"^^xsd:double math:notLessThan 1", false),
            ("\"INF\"^^xsd:double math:greaterThan 170141183460469231731687303715884105728", true),
            // An ill-typed operand never matches (not even notEqualTo).
            ("\"1.5\"^^xsd:integer math:notEqualTo 2", false),
            ("\"-1\"^^xsd:positiveInteger math:lessThan 0", false),
            ("\"1e0\"^^xsd:decimal math:equalTo 1", false),
            // A plain string is still coerced by its lexical shape (EYE).
            ("\"10\" math:greaterThan 9", true),
            ("\"9007199254740993\" math:greaterThan 9007199254740992", true),
            // The bound-object value check of a functional builtin promotes the same way.
            ("(16777216 1) math:sum \"16777216\"^^xsd:float", true),
            ("(16777216 1) math:sum 16777216", false),
            ("(9007199254740992 1) math:sum \"9007199254740992\"^^xsd:double", true),
            ("(1 2) math:sum \"3\"^^xsd:double", true),
            ("(0.1 0.2) math:sum 0.3", true),
            // XSD whiteSpace=collapse: a typed numeric literal's leading/trailing XML
            // whitespace is collapsed; an internal space stays ill-typed.
            ("(1 2) math:sum \" 3\"^^xsd:integer", true),
            ("(1 2) math:sum \"3\\n\"^^xsd:decimal", true),
            ("\" 3\"^^xsd:integer math:equalTo 3", true),
            ("\"\\t3.0 \"^^xsd:double math:equalTo 3", true),
            ("\" 3\"^^xsd:float math:lessThan 4", true),
            ("\"3 4\"^^xsd:integer math:notEqualTo 3", false),
            ("(1 2) math:sum \"3 4\"^^xsd:integer", false),
            // A string bound object is trimmed as before (numval coercion)...
            ("(1 2) math:sum \" 3\"", true),
            ("(1 2) math:sum \"3 \"", true),
            // ...but a string comparison operand is not: `\" 3\"` is not numeric there.
            ("\" 3\" math:equalTo 3", false),
            ("\" 3\" math:lessThan 4", false),
            ("\" 3\" math:notEqualTo 4", false),
        ];
        let mut src = String::from(
            "@prefix : <http://ex/> .\n@prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
             @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n",
        );
        for (i, (premise, _)) in cases.iter().enumerate() {
            src += &format!("{{ {premise} }} => {{ :t :fired :c{i} }} .\n");
        }
        let (d, s) = closure(&src);
        for (i, (premise, fires)) in cases.iter().enumerate() {
            let got = has(
                &d,
                &s,
                "http://ex/t",
                "http://ex/fired",
                &format!("http://ex/c{i}"),
            );
            assert_eq!(got, *fires, "{premise}");
        }
    }

    /// A `math:` builtin over integers and decimals has no infinite result: a value that is
    /// too large to be held, and a negative power of 0, bind nothing and match nothing, not
    /// even `INF`. Neither `"inf"` nor `"NaN"` is an `xsd:decimal`.
    #[test]
    fn math_without_a_finite_decimal_result_matches_nothing() {
        // 0.5^-1024 = 2^1024 passes the doubles; 10^400 the exact numbers and then the
        // doubles; nine factors of 10^38 likewise.
        let big = "100000000000000000000000000000000000000";
        let product = format!("({}) math:product", [big; 9].join(" "));
        let calls = [
            "(0.5 -1024) math:exponentiation",
            "(-0.5 -1025) math:exponentiation",
            "(10 400) math:exponentiation",
            "(0 -1) math:exponentiation",
            product.as_str(),
        ];
        let mut premises: Vec<String> = calls
            .iter()
            .flat_map(|call| {
                ["?x", "\"INF\"^^xsd:double", "\"-INF\"^^xsd:double", "\"inf\"^^xsd:decimal", "1"]
                    .map(|result| format!("{call} {result}"))
            })
            .collect();
        premises.extend(
            [
                "\"inf\"^^xsd:decimal math:greaterThan 1",
                "\"-inf\"^^xsd:decimal math:lessThan -1",
                "\"NaN\"^^xsd:decimal math:notEqualTo 1",
            ]
            .map(String::from),
        );
        let mut src = String::from(
            "@prefix : <http://ex/> .\n@prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
             @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n{ 1 math:lessThan 2 } => { :t :fired :control } .\n",
        );
        for (i, premise) in premises.iter().enumerate() {
            src += &format!("{{ {premise} }} => {{ :t :fired :c{i} }} .\n");
        }
        let (d, s) = closure(&src);
        assert!(has(&d, &s, "http://ex/t", "http://ex/fired", "http://ex/control"));
        for (i, premise) in premises.iter().enumerate() {
            let fired = has(&d, &s, "http://ex/t", "http://ex/fired", &format!("http://ex/c{i}"));
            assert!(!fired, "{premise}");
        }
    }

    #[test]
    fn math_builtin_filter() {
        // math:greaterThan as a premise filter: adults are people over 17.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :alice :age 30 . :bob :age 12 .
            { ?p :age ?a . ?a math:greaterThan 17 } => { ?p a :Adult } .
        "#;
        let (d, s) = closure(src);
        assert!(has(&d, &s, "http://ex/alice", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Adult"), "alice is adult");
        assert!(!has(&d, &s, "http://ex/bob", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Adult"), "bob is NOT adult");
    }

    // [OPUS-4.8] sq-fodw5 (sq-qcnn): correctness tests for the dark backward-chaining
    // (`<=`) projection + standardize-apart paths and the IEEE INF/NaN math fallback.
    // Every assertion is an EYE-semantics entailment derived by hand, not a line-exercise.

    #[test]
    fn backward_rule_binds_goal_to_list() {
        // A backward (`<=`) rule whose proof binds a GOAL variable to a LIST value, driving
        // the deep-resolve projection in `backward_prove` (walk the chain, then substitute
        // inside list structure) and `rename_vars`/`unify_walked` over `Term::List`.
        // :alice has a children list; the backward rule projects that list onto the query
        // goal's variable, and a forward query rule consumes it.
        let src = r#"
            @prefix : <http://ex/> .
            :alice :childrenList ( :kid1 :kid2 ) .
            { ?p :family ?kids } <= { ?p :childrenList ?kids } .
            { :alice :family ?ks } => { :alice :hasFamily ?ks . :marker a :Proven } .
        "#;
        let (d, s) = closure(src);
        // The backward proof must have bound ?ks to the ( :kid1 :kid2 ) list and projected it,
        // so the forward query rule fires and asserts the marker.
        assert!(
            has(&d, &s, "http://ex/marker", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Proven"),
            "backward rule projects a list-valued binding onto the goal variable"
        );
    }

    #[test]
    fn backward_chain_three_steps_within_depth() {
        // A 3-link backward chain (transitive ancestor) proven goal-directed: each recursive
        // link consumes one of the REMAINING depth budget (`depth - 1`), exercising the
        // depth-decrement path distinctly from the cyclic-cutoff test. Finite, well within
        // the backward depth limit.
        let src = r#"
            @prefix : <http://ex/> .
            :a :parent :b . :b :parent :c . :c :parent :d .
            { ?x :ancestor ?y } <= { ?x :parent ?y } .
            { ?x :ancestor ?y } <= { ?x :parent ?z . ?z :ancestor ?y } .
            { :a :ancestor :d } => { :a :reaches :d } .
        "#;
        let (d, s) = closure(src);
        // a→b→c→d: a is an ancestor of d only via THREE recursive backward applications.
        assert!(
            has(&d, &s, "http://ex/a", "http://ex/reaches", "http://ex/d"),
            "transitive ancestor proven through a 3-deep backward recursion"
        );
    }

    #[test]
    fn backward_premise_reads_fact_store_list() {
        // The backward rule's premise contains a builtin (list:member) over a list that lives
        // in the FACT STORE (asserted as rdf:first/rest data, reached through a bound var) —
        // driving `fact_list`. The goal binds ?item from the data collection.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix list: <http://www.w3.org/2000/10/swap/list#> .
            :bag :holds ( :apple :pear :plum ) .
            { :bag :contains ?item } <= { :bag :holds ?l . ?l list:member ?item } .
            { :bag :contains :pear } => { :pear a :Found } .
        "#;
        let (d, s) = closure(src);
        assert!(
            has(&d, &s, "http://ex/pear", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Found"),
            "backward premise iterates a fact-store list to prove membership"
        );
    }

    #[test]
    fn math_quotient_double_division_propagates_inf_nan() {
        // cwm math/inf.n3 test5: under DOUBLE arithmetic, division by zero does NOT fail — it
        // yields IEEE ±INF (and 0.0/0.0 → NaN), which PROPAGATE as xsd:double literals. The
        // exact-arithmetic path (`b == 0 && !any_double`) would instead fail the premise; the
        // e-notation operands force `any_double`, taking the IEEE branch.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :seed :p :o .
            { ( 1.0e0 0.0e0 ) math:quotient ?pos } => { :s :posInf ?pos } .
            { ( -1.0e0 0.0e0 ) math:quotient ?neg } => { :s :negInf ?neg } .
            { ( 0.0e0 0.0e0 ) math:quotient ?nan } => { :s :nan ?nan } .
        "#;
        let (mut d, s) = closure(src);
        let dbl = "http://www.w3.org/2001/XMLSchema#double";
        let st = id(&d, "http://ex/s");
        let pinf = d.intern_lit("INF", dbl, None);
        let ninf = d.intern_lit("-INF", dbl, None);
        let nan = d.intern_lit("NaN", dbl, None);
        assert!(s.contains(&[st, id(&d, "http://ex/posInf"), pinf]), "1.0/0.0 → INF (double)");
        assert!(s.contains(&[st, id(&d, "http://ex/negInf"), ninf]), "-1.0/0.0 → -INF (double)");
        assert!(s.contains(&[st, id(&d, "http://ex/nan"), nan]), "0.0/0.0 → NaN propagates (not premise failure)");
    }

    #[test]
    fn math_inf_input_propagates_through_sum() {
        // An INF-valued (xsd:double) input propagates through arithmetic without tripping the
        // NaN domain-error guard: INF + 1 = INF (the guard only fires when a NaN result arises
        // from FINITE inputs). Pins the `!nums.iter().any(|x| x.is_nan() || x.is_infinite())`
        // exemption that lets INF/NaN inputs flow through.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :seed :p :o .
            { ( "INF"^^<http://www.w3.org/2001/XMLSchema#double> 1.0e0 ) math:sum ?x }
                => { :s :infPlus ?x } .
        "#;
        let (mut d, s) = closure(src);
        let dbl = "http://www.w3.org/2001/XMLSchema#double";
        let inf = d.intern_lit("INF", dbl, None);
        assert!(
            s.contains(&[id(&d, "http://ex/s"), id(&d, "http://ex/infPlus"), inf]),
            "INF + 1 = INF (infinite input propagates, no domain-error)"
        );
    }

    #[test]
    fn math_finite_nan_result_fails_premise_not_propagated() {
        // The COMPLEMENT of propagation: a NaN arising from FINITE inputs (acos 2, outside
        // [-1,1]) is a domain error — the premise FAILS rather than emitting a NaN literal.
        // This pins the guard's positive case against the INF/NaN-exemption above.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix math: <http://www.w3.org/2000/10/swap/math#> .
            :seed :p :o .
            { 2.0e0 math:acos ?x } => { :s :bad ?x } .
        "#;
        let (d, s) = closure(src);
        assert!(
            !s.iter().any(|[a, p, _]| *a == id(&d, "http://ex/s") && *p == id(&d, "http://ex/bad")),
            "acos 2 (finite NaN) fails the premise — no NaN literal emitted"
        );
    }

    #[test]
    fn includes_virtual_first_rest_over_list() {
        // [OPUS-4.8] sq-fodw5: log:includes containment where the OBJECT pattern probes
        // `rdf:first`/`rdf:rest` of a LIST VALUE that lives in the scope (cwm builtins.n3
        // test2/4 shape). The list structure is virtual — there are no rdf:first/rest triples
        // in the scope — so `containment_search` must synthesise the head/tail from the
        // first-class list term. Drives the `Term::List` virtual-first/rest branch.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
            :seed :p :o .
            { { :s :list ( :a :b :c ) }
              log:includes
              { :s :list ?l . ?l rdf:first ?h . ?l rdf:rest ?t . ?t rdf:first ?h2 } }
            => { ?h a :Head . ?h2 a :Second } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        // head = first member :a ; rest's head = :b — virtual list walk inside containment.
        assert!(has(&d, &s, "http://ex/a", ty, "http://ex/Head"), "virtual rdf:first = list head");
        assert!(has(&d, &s, "http://ex/b", ty, "http://ex/Second"), "virtual rdf:rest then rdf:first = 2nd");
    }

    #[test]
    fn includes_virtual_first_deferred_binding() {
        // Same virtual-first/rest containment, but the list-bearing triple is written BEFORE
        // the triple that binds the list subject — so `containment_search` must DEFER the
        // first/rest pattern (rotate it behind the binding triple) and retry once `?l` is
        // bound. Drives the `Term::Var if defers_left > 0` rotation branch.
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
            :seed :p :o .
            { { :s :list ( :x :y ) }
              log:includes
              { ?l rdf:first ?h . :s :list ?l } }
            => { ?h a :DeferredHead } .
        "#;
        let (d, s) = closure(src);
        let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        assert!(
            has(&d, &s, "http://ex/x", ty, "http://ex/DeferredHead"),
            "first/rest pattern deferred until the list subject binds, then resolved"
        );
    }

    #[test]
    fn forward_rule_existential_conclusion_skolemized_per_firing() {
        // [OPUS-4.8] sq-fodw5: a forward (`=>`) rule whose CONCLUSION introduces a blank node
        // (`[ … ]`) is an EXISTENTIAL — each distinct firing must mint a FRESH skolem, never
        // share one node across firings (cwm/EYE existential-introduction semantics). Drives
        // the per-firing skolemization block (the `__sk{n}_` rename keyed on the firing's
        // distinct binding). Two :Person individuals ⇒ two distinct :Parent blanks.
        let src = r#"
            @prefix : <http://ex/> .
            :alice a :Person . :bob a :Person .
            { ?p a :Person } => { ?p :hasParent [ a :Parent ] } .
        "#;
        let mut dict = Dict::new();
        let triples = reason_n3(&mut dict, src).unwrap();
        let hp = dict.intern_iri("http://ex/hasParent");
        let ty = dict.intern_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
        let parent = dict.intern_iri("http://ex/Parent");
        let alice = dict.intern_iri("http://ex/alice");
        let bob = dict.intern_iri("http://ex/bob");

        // alice and bob each get a :hasParent edge to a node typed :Parent.
        let parent_of = |who: Id| -> Option<Id> {
            triples.iter().find(|[s, p, _]| *s == who && *p == hp).map(|[_, _, o]| *o)
        };
        let (ap, bp) = (parent_of(alice).expect("alice has a parent"), parent_of(bob).expect("bob has a parent"));
        assert!(triples.contains(&[ap, ty, parent]), "alice's parent is typed :Parent");
        assert!(triples.contains(&[bp, ty, parent]), "bob's parent is typed :Parent");
        // The load-bearing existential invariant: the two firings mint DISTINCT blanks.
        assert_ne!(ap, bp, "each rule firing mints a fresh existential, not a shared node");
        // Exactly two :Parent existentials exist (no spurious extra / no collapse to one).
        let n_parents = triples.iter().filter(|[_, p, o]| *p == ty && *o == parent).count();
        assert_eq!(n_parents, 2, "one fresh :Parent per firing — two firings, two parents");
    }

    #[test]
    fn forward_rule_existential_avoids_source_blank_label_collision() {
        // [SONNET-4.6] Issue #3496: the first minted `_:e` used to become
        // `_:__sk1_e`, conflating it with the source node carrying that label.
        let src = r#"
            @prefix : <http://ex/> .
            _:__sk1_e a :Source .
            :alice a :Person .
            { ?p a :Person } => { ?p :hasParent _:e . _:e a :Parent } .
        "#;
        let mut dict = Dict::new();
        let triples = reason_n3(&mut dict, src).unwrap();
        let ty = dict.intern_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
        let source = dict.intern_iri("http://ex/Source");
        let parent = dict.intern_iri("http://ex/Parent");
        let has_parent = dict.intern_iri("http://ex/hasParent");
        let alice = dict.intern_iri("http://ex/alice");
        let source_node =
            triples.iter().find(|[_, p, o]| *p == ty && *o == source).unwrap()[0];
        let parent_node =
            triples.iter().find(|[_, p, o]| *p == ty && *o == parent).unwrap()[0];
        let parent_object =
            triples.iter().find(|[s, p, _]| *s == alice && *p == has_parent).unwrap()[2];

        assert_ne!(
            source_node, parent_node,
            "a minted rule existential must not capture a source blank label"
        );
        assert_eq!(
            parent_node, parent_object,
            "the existential must co-refer across its :hasParent and rdf:type triples"
        );
    }

    /// GH #6749: the documents below hold the same facts; only their order and an unrelated
    /// padding set (which changes the fact sets' capacity, so their traversal order) differ.
    fn skolem_order_variants(n: usize) -> Vec<String> {
        let rules = "{ ?x :p :v } => { ?x :q _:e } .\n{ ?x :q ?e } => { ?e :r _:f } .\n";
        let subj: Vec<String> = (0..n).map(|i| format!(":s{i:02} :p :v .\n")).collect();
        let pad: String = (0..300).map(|i| format!(":pad{i} :unrelated {i} .\n")).collect();
        let head = "@prefix : <http://ex/> .\n";
        let fwd: String = subj.concat();
        let rev: String = subj.iter().rev().cloned().collect();
        let mut mixed = subj.clone();
        mixed.rotate_left(n / 3);
        vec![
            format!("{head}{fwd}{rules}"),
            format!("{head}{rules}{rev}"),
            format!("{head}{pad}{}{rules}", mixed.concat()),
            format!("{head}{rules}{}{pad}", rev),
        ]
    }

    /// subject IRI -> (its `:q` existential's label, that existential's `:r` label).
    fn skolem_labels(src: &str) -> std::collections::BTreeMap<String, (String, String)> {
        let c = reason_n3_terms(src, None).unwrap();
        let find = |s: &Term, p: &str| -> Option<String> {
            c.facts.iter().find_map(|[fs, fp, fo]| match (fp, fo) {
                (Term::Iri(i), Term::Blank(l)) if i == p && fs == s => Some(l.clone()),
                _ => None,
            })
        };
        c.facts
            .iter()
            .filter_map(|[s, p, _]| match (s, p) {
                (Term::Iri(si), Term::Iri(pi)) if pi == "http://ex/p" => {
                    let e = find(s, "http://ex/q")?;
                    let f = find(&Term::Blank(e.clone()), "http://ex/r")?;
                    Some((si.clone(), (e, f)))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn skolem_labels_do_not_depend_on_traversal_order() {
        // GH #6749: a rule existential's label was taken from a counter bumped in the order
        // the delta map yields bindings, so it depended on insertion history and the
        // hasher's word size. The label must be a function of the firing alone.
        let n = 24;
        let runs: Vec<_> = skolem_order_variants(n).iter().map(|d| skolem_labels(d)).collect();
        assert_eq!(runs[0].len(), n, "every subject fires both existential rules");
        for r in &runs[1..] {
            assert_eq!(r, &runs[0], "same facts, different order: same skolem labels");
        }
        // Minted in the canonical order of the firings' bindings: rule order within a
        // round, then the bound terms, so `:s00` takes the first label of its round.
        let first = &runs[0]["http://ex/s00"];
        assert_eq!(first.0, "__sk0_1_e");
        assert_eq!(runs[0]["http://ex/s23"].0, format!("__sk0_{n}_e"));
        // The second round's firings follow, keyed by the first round's labels.
        let mut f: Vec<String> = runs[0].values().map(|(_, f)| f.clone()).collect();
        f.sort();
        let mut want: Vec<String> = (n + 1..=2 * n).map(|k| format!("__sk0_{k}_f")).collect();
        want.sort();
        assert_eq!(f, want);
    }

    /// Direct unit test for the node fingerprints `BwPath` is made of: distinct identities
    /// get distinct fingerprints, one identity always gets the same fingerprint, and two
    /// identities that fold alike FAIL the run rather than share one.
    #[test]
    fn a_node_fingerprint_names_one_identity_or_fails_the_run() {
        use super::{run_shared::RunShared, BwCtx, NodeKey, Truncation};
        let shared = RunShared::for_sources(&[]);
        let bw = BwCtx::new(&[], Truncation::top_level(), shared);
        // The root of one rule's proof trees, and the nodes under it.
        let root = bw.root_path(0).expect("a fresh run hands out a root");
        let other_rule = bw.root_path(1).expect("and another rule's root");
        assert_ne!(root.fold, other_rule.fold, "two rules, two roots");
        let site = |parent: u64, goal: u64, site: u64| NodeKey::Site { parent, goal, site };
        // The evaluation SCOPE is in the root identity, so a query's premise evaluation, a
        // closure and a nested `log:conclusion` closure cannot name one node alike even
        // though each numbers its own rules from zero.
        let mut other_scope =
            BwCtx::new(&[], Truncation::top_level(), RunShared::for_sources(&[]));
        other_scope.scope += 1;
        assert_ne!(
            other_scope.root_path(0).expect("a root").fold,
            root.fold,
            "rule 0 of another evaluation is another node"
        );
        // The SALT is in it too, so two sibling nested closures at ONE nesting depth — same
        // scope number, each numbering its own rules from zero — are still distinct nodes.
        let mut sibling =
            BwCtx::new(&[], Truncation::top_level(), RunShared::for_sources(&[]));
        sibling.scope = other_scope.scope;
        sibling.scope_salt = other_scope.scope_salt ^ 0x9e37_79b9;
        assert_ne!(
            sibling.root_path(0).expect("a root").fold,
            other_scope.root_path(0).expect("a root").fold,
            "a sibling closure at the same depth is another evaluation"
        );
        let a = site(root.fold, 1, 0);
        // Same node, same key, so the same fingerprint — this is what lets a goal re-proved
        // in a later round derive the same fact instead of a new one.
        assert_eq!(bw.node(a), bw.node(a));
        // A different site, a different goal and a different rule are all different nodes.
        let others = [site(root.fold, 1, 1), site(root.fold, 2, 0), site(other_rule.fold, 1, 0)];
        let mut folds = vec![bw.node(a).expect("a fingerprint")];
        for o in others {
            folds.push(bw.node(o).expect("a fingerprint"));
        }
        // A step taken from a node is its own registered node, and two steps do not run
        // together: the pair (1, 2) is not the single step 12.
        let child = root.child(&bw, 1).expect("a step");
        let grand = child.child(&bw, 2).expect("another step");
        folds.push(bw.node(site(grand.fold, 1, 0)).expect("a fingerprint"));
        let wide = root.child(&bw, 12).expect("one wider step");
        folds.push(bw.node(site(wide.fold, 1, 0)).expect("a fingerprint"));
        let mut uniq = folds.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), folds.len(), "{folds:?}");
        assert!(bw.nested_error.borrow().is_none(), "nothing has collided yet");
        // Force the collision a 64-bit fold makes possible: another key is already
        // registered under the fold this one would take. The run is refused rather than let
        // the two share a standardize-apart space.
        let clash = site(root.fold, 99, 99);
        let taken = bw.node(site(root.fold, 98, 98)).expect("a fingerprint");
        bw.visited.borrow_mut().force_node_fold(clash.fold(), site(root.fold, 98, 98));
        assert_ne!(taken, clash.fold(), "the two keys are distinct nodes");
        assert_eq!(bw.node(clash), None);
        assert!(
            bw.nested_error.borrow().as_deref().is_some_and(|e| e.contains("fingerprint")),
            "{:?}",
            bw.nested_error.borrow()
        );
    }

    /// The collision table belongs to the RUN, not to one `BwCtx`: a query's data closure,
    /// the query's own premise evaluation and every nested `log:conclusion` closure share
    /// one run, and their derived facts — and so the renamed variables a quoted-formula
    /// value carries — meet in one substitution and one fact store. A table per context
    /// would leave a collision BETWEEN two of them unchecked, which is the case where the
    /// two sides can come from different parties and a 64-bit fold is searchable.
    #[test]
    fn the_collision_table_spans_every_context_of_one_run() {
        use super::{run_shared::RunShared, BwCtx, NodeKey, Truncation};
        let shared = RunShared::for_sources(&[]);
        // Two contexts of ONE run, as a closure and the query over it are.
        let rules = one_backward_rule();
        let closure = BwCtx::new(&rules, Truncation::top_level(), shared.clone());
        let mut query = BwCtx::new(&rules, Truncation::top_level(), shared.clone());
        query.scope += 1;
        let root = closure.root_path(0).expect("a root");
        let mine = NodeKey::Site { parent: root.fold, goal: 7, site: 0 };
        let fold = closure.node(mine).expect("the closure names its node");
        // The RUN holds what the closure named — the root and the site — so the other
        // context reads the same registration rather than starting a table of its own.
        assert_eq!(shared.borrow().node_count(), 2);
        assert_eq!(query.node(mine), Some(fold), "the other context sees the same node");
        assert_eq!(shared.borrow().node_count(), 2, "and did not register it again");
        // So a DIFFERENT key that folds to that same value is refused in the other context
        // too. A table per context would hand it out.
        let theirs = NodeKey::Site { parent: root.fold, goal: 8, site: 0 };
        query.visited.borrow_mut().force_node_fold(theirs.fold(), mine);
        assert_eq!(query.node(theirs), None, "a cross-context collision is refused");
        assert!(
            query.nested_error.borrow().as_deref().is_some_and(|e| e.contains("fingerprint")),
            "{:?}",
            query.nested_error.borrow()
        );
    }

    /// The tables are charged to an allowance: a run that would register one entry too many
    /// is refused with the cut, rather than letting them grow with the search. The
    /// allowance is `ClosureLimits::max_join_rows`, and its default — the unbounded
    /// sentinel — never refuses, so a large finite backward workload still answers.
    #[test]
    fn registering_more_than_the_allowance_fails_the_run() {
        use super::{run_shared::RunShared, BwCtx, ClosureLimits, NodeKey, Truncation};
        // The allowance is the per-round rows TIMES the rounds the run may take, so a
        // two-entry allowance is two rows in one round.
        let limits =
            ClosureLimits { max_join_rows: 2, max_rounds: 1, ..ClosureLimits::default() };
        // A context with a `<=` rule in it: one with none registers nothing at all, since no
        // name it could mint would ever rename a variable ([`BwCtx::unnamed`]).
        let rules = one_backward_rule();
        let bw =
            BwCtx::new(&rules, Truncation::top_level_with(limits), RunShared::for_sources(&[]));
        // The root is the first entry; one site key is the second.
        let root = bw.root_path(0).expect("a root");
        bw.node(NodeKey::Site { parent: root.fold, goal: 1, site: 0 }).expect("the second");
        assert_eq!(
            bw.node(NodeKey::Site { parent: root.fold, goal: 2, site: 0 }),
            None,
            "the third entry is one too many"
        );
        assert!(
            bw.nested_error.borrow().as_deref().is_some_and(|e| e.contains("proof-node limit")),
            "{:?}",
            bw.nested_error.borrow()
        );
        // An INTERNED identity is charged to the same allowance, not a second one.
        let tight =
            BwCtx::new(&rules, Truncation::top_level_with(limits), RunShared::for_sources(&[]));
        tight.root_path(0).expect("a root");
        tight.intern("G1".to_string()).expect("the second entry");
        assert_eq!(tight.intern("G2".to_string()), None, "interning is charged to the same allowance");
        // The DEFAULT allowance is the unbounded sentinel: nothing is refused.
        let open = BwCtx::new(&rules, Truncation::top_level(), RunShared::for_sources(&[]));
        let open_root = open.root_path(0).expect("a root");
        for g in 0..64 {
            open.node(NodeKey::Site { parent: open_root.fold, goal: g, site: 0 })
                .expect("the default refuses nothing");
            open.intern(format!("G{}", g)).expect("nor any identity");
        }
        assert!(open.nested_error.borrow().is_none());
    }

    /// A `NodeKey` is only as exact as its parts, so the GOAL enters it as an INTERNED id,
    /// not as a bare fold: two different goals that folded alike at one parent and site
    /// would otherwise give the same key and merge silently — the lost row and the capture
    /// this issue is about, reachable with chosen IRIs at about 2^32 work.
    #[test]
    fn a_goal_fold_collision_fails_the_run_instead_of_merging_two_goals() {
        use super::{run_shared::RunShared, BwCtx, Truncation};
        let bw = BwCtx::new(&[], Truncation::top_level(), RunShared::for_sources(&[]));
        let mine = serialize::goal_key(&[
            Term::Iri("http://ex/a".into()),
            Term::Iri("http://ex/p".into()),
            Term::Var("y".into()),
        ]);
        let theirs = serialize::goal_key(&[
            Term::Iri("http://ex/b".into()),
            Term::Iri("http://ex/p".into()),
            Term::Var("y".into()),
        ]);
        assert_ne!(mine, theirs, "two different goals");
        let id = bw.intern(mine.clone()).expect("the first goal interns");
        assert_eq!(bw.intern(mine.clone()), Some(id), "and interns to the same id again");
        // Force the fold collision: the other goal's fold is already taken by this one.
        bw.visited.borrow_mut().force_id_fold(serialize::fnv1a64(&theirs), &mine);
        assert_eq!(bw.intern(theirs.clone()), None, "a goal-fold collision is refused");
        assert!(
            bw.nested_error.borrow().as_deref().is_some_and(|e| e.contains("64-bit fold")),
            "{:?}",
            bw.nested_error.borrow()
        );
    }

    /// The goal reaches a site's key through the run's INTERN table and not as a bare fold,
    /// at the CALL SITE: with the fold this goal's canonical key takes already held by a
    /// different key, `backward_prove` fails the run instead of naming the site — which is
    /// what a goal folded straight into the key would do, merging the two goals.
    #[test]
    fn backward_prove_takes_its_goal_id_from_the_run_table() {
        use super::{run_shared::RunShared, BwCtx, BwPath, FactIndex, Rule, Truncation};
        let iri = |s: &str| Term::Iri(format!("http://ex/{}", s));
        let var = |s: &str| Term::Var(s.to_string());
        let rules = vec![Rule {
            premise: vec![[var("x"), iri("p"), var("y")]],
            conclusion: vec![[var("x"), iri("has"), var("y")]],
        }];
        let facts = FactIndex::from_iter(vec![[iri("a"), iri("p"), iri("v")]]);
        let goal = [iri("a"), iri("has"), var("z")];
        let depth = bounded::backward_depth();
        let prove = |bw: &BwCtx| {
            backward_prove(&goal, &Binding::default(), &facts, bw, depth, BwPath::at(0))
        };

        let bw = BwCtx::new(&rules, Truncation::top_level(), RunShared::for_sources(&[]));
        assert_eq!(prove(&bw).len(), 1, "the rule proves the goal");
        assert!(bw.nested_error.borrow().is_none());

        let bw = BwCtx::new(&rules, Truncation::top_level(), RunShared::for_sources(&[]));
        let taken = serialize::fnv1a64(&serialize::goal_key(&goal));
        bw.visited.borrow_mut().force_id_fold(taken, "another identity entirely");
        assert!(prove(&bw).is_empty(), "the goal's fold is another key's, so it is refused");
        assert!(
            bw.nested_error.borrow().as_deref().is_some_and(|e| e.contains("64-bit fold")),
            "{:?}",
            bw.nested_error.borrow()
        );
    }

    /// A nested closure salts its root identities with the closure's own CANONICAL key,
    /// interned in the run's table — not with the `formula_key` the import-cycle guard uses,
    /// whose `FxHasher` value depends on the target's pointer width — and the enclosing
    /// closure's salt is put back when the closure ends.
    #[test]
    fn a_nested_closure_is_salted_with_its_interned_canonical_key() {
        use super::{run_shared::RunShared, BwCtx, Truncation};
        let iri = |s: &str| Term::Iri(format!("http://ex/{}", s));
        let ts = vec![[iri("s"), iri("p"), iri("o")]];
        let bw = BwCtx::new(&[], Truncation::top_level(), RunShared::for_sources(&[]));
        let outer = bw.visited.borrow().scope_salt();
        let want = serialize::fnv1a64(&serialize::formula_canonical_key(&ts));
        let subject = Term::Formula(ts.clone());
        let inside = with_formula_closure(&ts, &subject, &Binding::new(), &bw, |_| {
            bw.visited.borrow().scope_salt()
        });
        assert_eq!(inside, want, "the salt is the interned canonical key of the closure");
        assert_ne!(
            inside,
            formula_key(&ts),
            "and not the cycle guard's pointer-width-dependent hash"
        );
        assert_eq!(bw.visited.borrow().scope_salt(), outer, "put back on the way out");
    }

    /// GH #6844 review round 4 (independent finding N1): a goal's identity must resolve the
    /// caller's bindings INSIDE a quoted formula too. The proof runs with the caller's whole
    /// binding, and a `log:includes` premise reads the formula through it, so two goals that
    /// differ only inside a quoted formula prove different things — here `{ :a :q :z }` and
    /// `{ :b :q :z }`. Leaving formulas opaque in the identity gave both one name, their two
    /// formula-valued answers became one term, and a row was lost (the base derives two).
    #[test]
    fn a_caller_binding_inside_a_quoted_formula_tells_two_goals_apart() {
        let data = "@prefix : <http://ex/> .\n\
                    @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                    :a :p :va .\n:b :p :vb .\n\
                    { ?f :val { ?m :inner ?w } } <= { ?f log:includes { ?m :q ?n } } .\n";
        let query = "@prefix : <http://ex/> .\n\
                     { ?y :p ?any . { ?y :q :z } :val ?g } => { :all :vals ?g } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(rows.len(), 2, "one row per formula-held binding: {rows:?}");
        assert_ne!(rows[0], rows[1], "{rows:?}");
    }

    /// GH #6844 review round 4 (Codex finding 1), pinned as INTENDED rather than fixed: two
    /// branches that reach the SAME walked goal (`:a :has ?f` under `:s0` and under `:s1`)
    /// share one renaming, so their two formula values are one term and the projection, which
    /// keeps only `?f`, yields ONE row where the counter gave two. The two rows the base
    /// gives are α-variants of each other — the variables inside the quoted formula are bound
    /// by the formula, so the terms are equal up to renaming — and collapsing them is the
    /// same saturation property that makes the GH #6757 programs terminate.
    #[test]
    fn two_branches_proving_one_goal_share_one_renaming() {
        let rows = derived_rows(BRANCHES_DATA, BRANCHES_QUERY_UNPROJECTED);
        assert_eq!(rows.len(), 1, "α-variants of one goal's proof are one row: {rows:?}");
    }

    /// The other half of the condition on sharing: what is shared is the renaming of
    /// variables SCOPED INSIDE the quoted formula, not the branch. Project the branch
    /// (`?s`) and both rows survive — the shared name never merges two answers that differ
    /// outside the formula.
    #[test]
    fn a_shared_renaming_keeps_both_rows_when_the_branch_is_projected() {
        let query = "@prefix : <http://ex/> .\n\
                     { ?s :q :yes . :a :has ?f } => { ?s :vals ?f } .\n";
        let rows = derived_rows(BRANCHES_DATA, query);
        assert_eq!(rows.len(), 2, "one row per branch: {rows:?}");
        assert_ne!(rows[0], rows[1], "{rows:?}");
    }

    /// And the soundness condition on it: a head-only fresh term asserted at TOP level is
    /// not a formula-scoped variable, so sharing a renaming must not make two derivations
    /// share it. Two branches assert the blank of `[ :inner ?y ]`, which the proof projects
    /// out as `?f`: both rows survive, and the term each carries is what the base engine
    /// gives — the blank's label comes from the parser's document-wide table, which no part
    /// of this change touches, and is the same label on both sides of this branch. The test
    /// is here so that making the name part of a blank's identity could not change it
    /// silently.
    #[test]
    fn a_head_only_fresh_term_is_what_the_base_engine_derives() {
        let data = "@prefix : <http://ex/> .\n\
                    :s0 :q :yes .\n:s1 :q :yes .\n:a :p :v .\n\
                    { ?x :has [ :inner ?y ] } <= { ?x :p ?y } .\n";
        let query = "@prefix : <http://ex/> .\n\
                     { ?s :q :yes . :a :has ?f } => { ?s :got ?f } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(rows.len(), 2, "one row per branch: {rows:?}");
        let blank = |r: &str| r.split("Blank(").nth(1).map(str::to_string);
        assert!(blank(&rows[0]).is_some(), "the fresh term is a blank: {rows:?}");
        assert_eq!(blank(&rows[0]), blank(&rows[1]), "the base's label, unchanged: {rows:?}");
    }

    /// Two branches of one query reaching one backward goal, for the three tests above.
    const BRANCHES_DATA: &str = "@prefix : <http://ex/> .\n\
         :s0 :q :yes .\n:s1 :q :yes .\n:a :p :v .\n\
         { ?x :has { ?y :inner ?z } } <= { ?x :p ?y } .\n";
    /// The query of [`BRANCHES_DATA`] that projects only the proved value.
    const BRANCHES_QUERY_UNPROJECTED: &str = "@prefix : <http://ex/> .\n\
         { ?s :q :yes . :a :has ?f } => { :all :vals ?f } .\n";

    /// GH #6844 review round 4 (independent finding N2): the registration allowance is
    /// run-wide while `max_join_rows` bounds one ROUND, so charging the per-round number
    /// refused a program the base answers. This is that program — 40 `<=` sites that cannot
    /// unify, one that can, 200 subjects — and it answers under a `max_join_rows` of 1500,
    /// both because a site is registered only once its conclusion unifies and because the
    /// allowance is now the per-round rows times the rounds the run may take.
    #[test]
    fn a_wide_backward_search_answers_under_a_set_join_row_limit() {
        let mut src = String::from("@prefix : <http://ex/> .\n");
        for i in 0..40 {
            src.push_str(&format!("{{ ?x :has :c{} }} <= {{ ?x :p :nomatch }} .\n", i));
        }
        src.push_str("{ ?x :has ?y } <= { ?x :p ?y } .\n");
        for i in 0..200 {
            src.push_str(&format!(":s{} :q :yes .\n:s{} :p :v .\n", i, i));
        }
        src.push_str("{ ?x :q :yes . ?x :has ?f } => { ?x :d ?f } .\n");
        let limits = bounded::ClosureLimits { max_join_rows: 1500, ..Default::default() };
        let closed = reason_n3_terms_with_limits(&src, None, None, NegationCycles::default(), limits)
            .expect("the run answers instead of being refused");
        let derived = closed
            .derived
            .iter()
            .filter(|t| t[1] == Term::Iri("http://ex/d".into()))
            .count();
        assert_eq!(derived, 200, "one derivation per subject");
    }

    /// One `<=` rule, enough to make a `BwCtx` over it do its node accounting: a context
    /// with no backward rule hands its paths out unregistered (`BwCtx::unnamed`).
    fn one_backward_rule() -> Vec<Rule> {
        vec![Rule { premise: Vec::new(), conclusion: Vec::new() }]
    }

    /// GH #6844 review round 5 (loop finding 2): a forward rule's premise evaluation walks
    /// paths — a root per rule, a step per premise atom — and registered every one of them
    /// whether or not any backward resolution could ever use them, so a forward-only
    /// evaluation spent the backward-proof allowance and grew the run's tables with the
    /// search. An evaluation with no `<=` rule now hands those paths out UNREGISTERED: it
    /// mints no name, so no fold of its can rename a variable and no two of them can alias
    /// a standardize-apart space. The folds are unchanged either way, which is what keeps a
    /// later round naming the same node.
    #[test]
    fn a_forward_only_evaluation_registers_no_proof_nodes() {
        use super::{run_shared::RunShared, BwCtx, Truncation};
        let shared = RunShared::for_sources(&[]);
        let forward = BwCtx::new(&[], Truncation::top_level(), shared.clone());
        let root = forward.root_path(0).expect("a root");
        let step = root.child(&forward, 0).expect("a premise step");
        assert_eq!(shared.borrow().node_count(), 0, "a forward-only evaluation names nothing");
        assert!(forward.nested_error.borrow().is_none());
        // And an evaluation that HAS a backward rule registers the same two paths, under the
        // same folds: what changed is the accounting, not any name.
        let rules = one_backward_rule();
        let named = RunShared::for_sources(&[]);
        let backward = BwCtx::new(&rules, Truncation::top_level(), named.clone());
        let b_root = backward.root_path(0).expect("a root");
        let b_step = b_root.child(&backward, 0).expect("a premise step");
        assert_eq!((b_root.fold, b_step.fold), (root.fold, step.fold), "the same two nodes");
        assert_eq!(named.borrow().node_count(), 2, "registered, because a name can be minted");
    }

    /// The lazy nested-closure salt DOES change which runs are refused, and this pins the
    /// direction: strictly fewer. A document with NO `<=` rule anywhere, built as a CHAIN of
    /// nested forward-only `log:conclusion` closures, used to be refused with the
    /// `backward proof-node limit exceeded` cut and now answers.
    ///
    /// Why a chain and not siblings: each nested closure gets a FRESH join/round allowance
    /// (`bounded::enter_closure`), but the salts every level registered accumulated
    /// RUN-WIDE against `bounded::proof_nodes` — `max_join_rows × max_rounds`. So six
    /// levels of nesting registered six identities against an allowance of three, and were
    /// refused for backward naming in a document that cannot mint a single name. Sibling
    /// closures do not show this, which is why the first version of this work reported the
    /// refusal as unreachable; it is reachable, by depth. A chain evaluates each level again
    /// in every round of the one around it, and all of them share one allowance of
    /// `bounded::SearchWork`, so the depth stays small.
    ///
    /// The answers are unchanged wherever both sides answer — what changes is only that
    /// fewer runs are refused.
    #[test]
    fn a_deep_forward_only_closure_chain_answers_at_a_tight_limit() {
        // Six levels, each wrapping the one below in a `log:conclusion` whose outer rule
        // concludes from it. No `<=` rule at any level.
        let depth = 6;
        let mut inner = format!(":k{depth} :p :v .");
        for k in (0..depth).rev() {
            inner = format!(
                ":k{k} :p :v . {{ {{ {inner} }} log:conclusion ?c{k} }} => {{ :r{k} :is ?c{k} }} ."
            );
        }
        let src = format!(
            "@prefix : <http://ex/> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n{inner}\n"
        );
        // Tight enough that six accumulated salts would exceed the allowance
        // (`proof_nodes` = 1 × 3 = 3), and loose enough for the closure's own forward work.
        let limits =
            ClosureLimits { max_rounds: 3, max_join_rows: 1, ..ClosureLimits::default() };
        let out = reason_n3_terms_with_limits(
            &src,
            None,
            None,
            NegationCycles::Reject,
            limits,
        )
        .expect("a document that can mint no name is not refused for backward naming");
        // The outer rule fired from the nested closure's result, and that result is the
        // formula term the closure built.
        let concluded = out
            .facts
            .iter()
            .find(|[_, p, _]| matches!(p, Term::Iri(i) if i == "http://ex/is"))
            .expect("the outer rule concluded :r0 :is <the nested closure>");
        assert!(
            matches!(&concluded[0], Term::Iri(i) if i == "http://ex/r0"),
            "concluded about :r0, got {:?}",
            concluded[0]
        );
        assert!(
            matches!(&concluded[2], Term::Formula(rows) if !rows.is_empty()),
            "log:conclusion is formula-valued and the closure is not empty: {:?}",
            concluded[2]
        );
        // And the document's own asserted fact is still there, so this is the whole answer
        // and not a truncated one.
        assert!(
            out.facts.iter().any(|[sub, p, o]| matches!((sub, p, o), (Term::Iri(a), Term::Iri(b), Term::Iri(c))
                if a == "http://ex/k0" && b == "http://ex/p" && c == "http://ex/v")),
            "the top-level asserted fact survives"
        );
    }

    /// `walk_ref` resolves the chain `walk` resolved, and `walk` is it plus a clone: the
    /// same answer for an unbound variable, a one-hop chain, a long chain, a chain ending
    /// in a compound, a non-variable, and a CYCLE — where the answer is whatever the
    /// shared iteration bound (`s.len() + 1` hops) lands on, so the two must agree there
    /// too or a cyclic binding would resolve differently than it used to.
    #[test]
    fn walk_ref_resolves_what_walk_resolved() {
        let iri = |s: &str| Term::Iri(s.to_string());
        let var = |s: &str| Term::Var(s.to_string());
        let mut b = Binding::default();
        b.insert("one", iri("http://ex/v"));
        b.insert("two", var("one"));
        b.insert("three", var("two"));
        b.insert("deep", Term::List(vec![var("three"), iri("http://ex/w")]));
        b.insert("toDeep", var("deep"));
        // A two-variable cycle, and a self-cycle.
        b.insert("loopA", var("loopB"));
        b.insert("loopB", var("loopA"));
        b.insert("self", var("self"));
        let probes = vec![
            var("one"),
            var("two"),
            var("three"),
            var("deep"),
            var("toDeep"),
            var("unbound"),
            var("loopA"),
            var("loopB"),
            var("self"),
            iri("http://ex/plain"),
            Term::List(vec![var("two")]),
            Term::Formula(vec![[var("two"), iri("http://ex/p"), var("one")]]),
        ];
        // The reference is the cloning loop `walk` WAS, spelled out: `walk` now delegates
        // to `walk_ref`, so comparing the two against each other would pass whatever
        // `walk_ref` did.
        let reference = |t: &Term| -> Term {
            let mut cur = t.clone();
            for _ in 0..b.len() + 1 {
                match &cur {
                    Term::Var(v) => match b.get(v) {
                        Some(next) => cur = next.clone(),
                        None => break,
                    },
                    _ => break,
                }
            }
            cur
        };
        for t in &probes {
            assert_eq!(walk_ref(t, &b), &reference(t), "walk_ref disagreed on {t:?}");
            assert_eq!(walk(t, &b), reference(t), "walk disagreed on {t:?}");
        }
    }


    /// The substitution answers every question the `HashMap<String, Term>` it replaced
    /// answered, over a randomized sequence of operations.
    ///
    /// The reference is a `HashMap<String, Term>` driven by the operations the REPLACED type
    /// supported directly — `insert` / `get` / `len` / `retain` / `values` on a map keyed by
    /// an owned `String` — not by the new type, which would pass whatever the new type did.
    /// What is compared is every answer AND the whole contents after every step, so a
    /// difference in `insert`'s replace semantics (an existing variable must take the new
    /// value, not keep the old one) or in `retain`'s predicate shows up immediately.
    #[test]
    fn the_substitution_answers_what_the_string_keyed_map_answered() {
        let mut r = rng(0x7080);
        // Names that collide on prefixes, plus the long `__bw<fold>.` shape a backward
        // renaming actually produces, so the keys under test are the keys the engine uses.
        let names: Vec<String> = (0..12)
            .map(|i| match i % 4 {
                0 => format!("x{i}"),
                1 => format!("x{i}x"),
                2 => format!("__bw1844674407370955161{i}.y"),
                _ => format!("__up.{i}"),
            })
            .collect();
        let term = |i: u64| -> Term {
            match i % 5 {
                0 => Term::Iri(format!("http://example.org/shared/path/s{}", i / 5)),
                1 => Term::Blank(format!("b{}", i / 5)),
                2 => Term::Lit(format!("l{}", i / 5), "http://x/dt".into(), None),
                3 => Term::List(vec![Term::Iri(format!("http://x/{}", i / 5))]),
                _ => Term::Formula(vec![[
                    Term::Var(format!("v{}", i / 5)),
                    Term::Iri("http://x/p".into()),
                    Term::Iri("http://x/o".into()),
                ]]),
            }
        };
        // The whole contents, as a sorted list so the comparison does not depend on either
        // table's iteration order (which is what the engine's own encodings do too).
        let sorted = |mut rows: Vec<String>| {
            rows.sort();
            rows
        };
        let mut subst = Binding::new();
        let mut reference: HashMap<String, Term> = HashMap::new();
        for step in 0..4000u64 {
            let v = &names[(r(names.len() as u64)) as usize];
            match r(10) {
                // Bind, including re-binding a variable that is already bound.
                0..=5 => {
                    let t = term(r(20));
                    subst.insert(v.as_str(), t.clone());
                    reference.insert(v.clone(), t);
                }
                // Drop a class of bindings, as a negation's wildcard cleanup does.
                6 => {
                    let drop = names[(r(names.len() as u64)) as usize].clone();
                    subst.retain(|k| k != drop.as_str());
                    reference.retain(|k, _| k != &drop);
                }
                _ => {}
            }
            assert_eq!(subst.get(v), reference.get(v), "step {step}: get({v})");
            assert_eq!(subst.len(), reference.len(), "step {step}: len");
            assert_eq!(subst.is_empty(), reference.is_empty(), "step {step}: is_empty");
            assert_eq!(
                sorted(subst.iter().map(|(k, t)| format!("{k:?}={t:?}")).collect()),
                sorted(reference.iter().map(|(k, t)| format!("{k:?}={t:?}")).collect()),
                "step {step}: the whole contents, as `canonical_new_firings` encodes them"
            );
            assert_eq!(
                sorted(subst.iter().map(|(_, t)| format!("{t:?}")).collect()),
                sorted(reference.values().map(|t| format!("{t:?}")).collect()),
                "step {step}: the values, as `within_depth` reads them"
            );
        }
        // A name that was never bound is unbound in both, and asking does not bind it.
        assert_eq!(subst.get("never-bound"), reference.get("never-bound"));
    }

    /// `unify_walked` decides, and extends the substitution, exactly as the CLONING form it
    /// replaced did.
    ///
    /// The reference below is that form spelled out — `walk`-and-clone both sides, then
    /// match on the two owned terms — because the shipped version decides the common cases
    /// on BORROWED terms and owns only the two compound arms, and comparing it against
    /// itself would pass whatever it did. Both the verdict and the resulting substitution
    /// are compared, over randomized pairs that reach every arm: equal terms, a variable
    /// against a value, a value against a variable, two unbound variables (which bind left
    /// to right), lists of equal and unequal length, triple terms, a quoted formula's own
    /// universal (which no matcher may bind), a value that would free one, and chains and
    /// cycles through the substitution.
    #[test]
    fn unify_walked_decides_what_the_cloning_form_decided() {
        /// The implementation this replaced, verbatim apart from the key type `insert` now
        /// takes: both sides walked to owned terms before anything is matched.
        fn reference(a: &Term, c: &Term, s: &mut Binding) -> bool {
            let aw = walk(a, s);
            let cw = walk(c, s);
            if aw == cw {
                return true;
            }
            match (&aw, &cw) {
                (Term::Var(v), _) if !unbindable_var(v) => {
                    if frees_quoted_universal(&cw) {
                        return false;
                    }
                    s.insert(v.as_str(), cw.clone());
                    true
                }
                (_, Term::Var(v)) if !unbindable_var(v) => {
                    if frees_quoted_universal(&aw) {
                        return false;
                    }
                    s.insert(v.as_str(), aw.clone());
                    true
                }
                (Term::List(xs), Term::List(ys)) => {
                    xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| reference(x, y, s))
                }
                (Term::Triple(xs), Term::Triple(ys)) => {
                    xs.iter().zip(ys.iter()).all(|(x, y)| reference(x, y, s))
                }
                _ => false,
            }
        }
        let iri = |s: &str| Term::Iri(format!("http://ex/{s}"));
        let var = |s: &str| Term::Var(s.to_string());
        // One universal of a quoted formula at nesting depth 0, which `unbindable_var`
        // refuses to bind and `frees_quoted_universal` refuses to let out of its formula.
        let universal = Term::Var(format!("{}0.http://ex/u", serialize::FORMULA_UNIVERSAL));
        let terms: Vec<Term> = vec![
            iri("a"),
            iri("b"),
            var("x"),
            var("y"),
            var("chain"),
            var("mid"),
            var("loopA"),
            var("loopB"),
            var("selfy"),
            universal.clone(),
            Term::Lit("7".into(), "http://x/int".into(), None),
            Term::Blank("bn".into()),
            Term::List(vec![var("x"), iri("a")]),
            Term::List(vec![iri("a"), iri("b")]),
            // A different LENGTH, so the list arm's length check is exercised both ways.
            Term::List(vec![iri("a")]),
            Term::List(vec![Term::List(vec![var("y")]), iri("b")]),
            Term::Triple(Box::new([var("x"), iri("p"), iri("b")])),
            Term::Triple(Box::new([iri("a"), iri("p"), var("y")])),
            Term::Formula(vec![[var("x"), iri("p"), iri("b")]]),
            // A value that would take a quoted universal out of the formula binding it.
            Term::Formula(vec![[universal.clone(), iri("p"), iri("b")]]),
            universal,
        ];
        // The seed substitutions the pairs are unified under: empty, a chain, and a cycle
        // (where the answer is whatever the shared `s.len() + 1` iteration bound lands on).
        let seeds: Vec<Binding> = {
            let mut empty = Binding::new();
            let mut chain = Binding::new();
            chain.insert("chain", var("mid"));
            chain.insert("mid", iri("a"));
            let mut cyclic = Binding::new();
            cyclic.insert("loopA", var("loopB"));
            cyclic.insert("loopB", var("loopA"));
            cyclic.insert("selfy", var("selfy"));
            let mut bound = Binding::new();
            bound.insert("x", iri("a"));
            bound.insert("y", Term::List(vec![iri("b")]));
            empty.retain(|_| true); // keep `empty` mutable-used and genuinely empty
            vec![empty, chain, cyclic, bound]
        };
        let mut r = rng(0x7080_7095);
        let mut reached_bind = 0usize;
        let mut reached_deep = 0usize;
        let mut reached_false = 0usize;
        for case in 0..6000u64 {
            let a = &terms[r(terms.len() as u64) as usize];
            let c = &terms[r(terms.len() as u64) as usize];
            let seed = &seeds[r(seeds.len() as u64) as usize];
            let mut mine = seed.clone();
            let mut theirs = seed.clone();
            let got = unify_walked(a, c, &mut mine);
            let want = reference(a, c, &mut theirs);
            assert_eq!(got, want, "case {case}: verdict on {a:?} vs {c:?} under {seed:?}");
            assert_eq!(
                mine, theirs,
                "case {case}: the substitution after {a:?} vs {c:?} under {seed:?}"
            );
            // Count which arms the corpus actually reached, so a future edit that stops
            // reaching one of them fails here instead of silently testing less.
            if mine.len() > seed.len() {
                reached_bind += 1;
            }
            if matches!((a, c), (Term::List(_), Term::List(_)) | (Term::Triple(_), Term::Triple(_)))
            {
                reached_deep += 1;
            }
            if !got {
                reached_false += 1;
            }
        }
        assert!(reached_bind > 100, "the binding arms are reached: {reached_bind}");
        assert!(reached_deep > 100, "the compound arms are reached: {reached_deep}");
        assert!(reached_false > 100, "the refusing arms are reached: {reached_false}");
    }

    /// Backward proofs preserve the captured substitution results and derivation folds.
    /// Ground answers and proof steps match the `HashMap<String, Term>`-keyed substitution;
    /// surviving unbound names use the current escaped prefix around the captured folds.
    ///
    /// The expected bindings and folds were captured before the substitution representation
    /// changed, not computed from the implementation being tested. The returned-formula
    /// expectations also apply the projection and escaped-name corrections (GH #6943).
    ///
    /// What they pin is exactly the part a representation change could move. A backward
    /// renaming's `__bw<fold>.` name is a function of the goal with its variables resolved
    /// to the END of their binding chains, so it reads the substitution's whole contents;
    /// and a quoted formula is opaque to substitution, so that name survives into a derived
    /// fact, where it becomes part of the fact's term identity, its `why()` string and its
    /// `sparq-prov` IRI (GH #6844 item 2, GH #7095). The twenty-digit folds below are
    /// therefore the sharpest available statement that the substitution holds the same
    /// bindings in the same chains as before: one entry wrong, missing, or resolved one hop
    /// instead of to the end, and these names move.
    ///
    /// The documents cover the arms a substitution is reachable through: a renamed variable
    /// leaked into an answer, a recursive proof deep enough to accumulate a large
    /// substitution, two sites concluding one shape, a goal over a LIST and one over a
    /// TRIPLE TERM (the two compound arms of [`unify_walked`]), a goal whose variables
    /// ALIAS one another, a formula multiset match (which copies the substitution once per
    /// pairing it tries), builtins and a list generator over a backward-proved binding, and
    /// a document that derives NOTHING at all.
    #[test]
    fn a_backward_proof_derives_the_bytes_the_string_keyed_substitution_derived() {
        let recursive_chain = {
            let mut s = String::from("@prefix : <http://ex/> .\n");
            for i in 0..7 {
                s.push_str(&format!(":n{i} :par :n{}.\n", i + 1));
            }
            s.push_str(
                ":n7 :reaches :end .\n{ ?x :reaches ?y } <= { ?x :par ?m . ?m :reaches ?y } .\n",
            );
            s
        };
        let cases: Vec<(&str, &str, &str, &[&str])> = vec![
            (
                // The returned formula carries what the proof BOUND (`?y` = each subject's
                // own object) and still names what it did not (`?z`, which no premise
                // binds): GH #6943 case 1, `Produced`. The subject used to read
                // `Var("__bw<n>.y")` here — a name whose only binding was dropped with the
                // proof's substitution — and that name, not `:v0`, was what the derived
                // fact's identity, its `why()` and its `sparq-prov` IRI were built from.
                // The renaming property this case is in the list for is untouched: one
                // distinct escaped `__bx<n>.` chunk per goal, in `?z`, which is still the
                // fingerprint of the derivation and nothing else.
                "a renamed variable the proof bound, instantiated; one it did not, kept",
                "@prefix : <http://ex/> .\n:s0 :p :v0 .\n:s1 :p :v1 .\n:s2 :p :v2 .\n\
                 { ?x :has { ?y :inner ?z } } <= { ?x :p ?y } .\n",
                "@prefix : <http://ex/> .\n{ ?x :p ?any . ?x :has ?f } => { ?x :vals ?f } .\n",
                &[
                    r#"Iri("http://ex/s0") Iri("http://ex/vals") Formula([[Iri("http://ex/v0"), Iri("http://ex/inner"), Var("__bx13293826320743913544.z")]])"#,
                    r#"Iri("http://ex/s1") Iri("http://ex/vals") Formula([[Iri("http://ex/v1"), Iri("http://ex/inner"), Var("__bx14225706374877674727.z")]])"#,
                    r#"Iri("http://ex/s2") Iri("http://ex/vals") Formula([[Iri("http://ex/v2"), Iri("http://ex/inner"), Var("__bx8776505594191193573.z")]])"#,
                ],
            ),
            (
                "a recursive proof over a chain",
                &recursive_chain,
                "@prefix : <http://ex/> .\n{ ?x :reaches ?y } => { ?x :out ?y } .\n",
                &[
                    r#"Iri("http://ex/n0") Iri("http://ex/out") Iri("http://ex/end")"#,
                    r#"Iri("http://ex/n1") Iri("http://ex/out") Iri("http://ex/end")"#,
                    r#"Iri("http://ex/n2") Iri("http://ex/out") Iri("http://ex/end")"#,
                    r#"Iri("http://ex/n3") Iri("http://ex/out") Iri("http://ex/end")"#,
                    r#"Iri("http://ex/n4") Iri("http://ex/out") Iri("http://ex/end")"#,
                    r#"Iri("http://ex/n5") Iri("http://ex/out") Iri("http://ex/end")"#,
                    r#"Iri("http://ex/n6") Iri("http://ex/out") Iri("http://ex/end")"#,
                    r#"Iri("http://ex/n7") Iri("http://ex/out") Iri("http://ex/end")"#,
                ],
            ),
            (
                "two sites concluding one shape for one goal",
                "@prefix : <http://ex/> .\n:a :p :v .\n:a :q :w .\n\
                 { ?x :has { ?y :inner ?z } } <= { ?x :p ?y } .\n\
                 { ?x :has { ?y :inner ?z } } <= { ?x :q ?y } .\n",
                "@prefix : <http://ex/> .\n{ :a :has ?f } => { :all :vals ?f } .\n",
                &[
                    // Each site's own `?y` instantiated to what THAT site proved
                    // (`:v` / `:w`), its `?z` still the site's own fingerprint: the two
                    // rows this case is about stay two rows, and now differ in what was
                    // proved as well as in the name (GH #6943 case 1, `Produced`).
                    r#"Iri("http://ex/all") Iri("http://ex/vals") Formula([[Iri("http://ex/v"), Iri("http://ex/inner"), Var("__bx17784778144888223834.z")]])"#,
                    r#"Iri("http://ex/all") Iri("http://ex/vals") Formula([[Iri("http://ex/w"), Iri("http://ex/inner"), Var("__bx17784779244399852045.z")]])"#,
                ],
            ),
            (
                "a backward goal over a LIST argument",
                "@prefix : <http://ex/> .\n:a :pair ( :l :r ) .\n\
                 { ?x :swapped ( ?b ?a ) } <= { ?x :pair ( ?a ?b ) } .\n",
                "@prefix : <http://ex/> .\n{ ?x :swapped ?s } => { ?x :out ?s } .\n",
                &[
                    r#"Iri("http://ex/a") Iri("http://ex/out") List([Iri("http://ex/r"), Iri("http://ex/l")])"#,
                ],
            ),
            (
                "a backward goal over a TRIPLE TERM argument",
                "@prefix : <http://ex/> .\n:a :says << :s :p :o >> .\n\
                 { ?x :echo << ?s ?p ?o >> } <= { ?x :says << ?s ?p ?o >> } .\n",
                "@prefix : <http://ex/> .\n{ ?x :echo ?e } => { ?x :out ?e } .\n",
                &[
                    r#"Iri("http://ex/a") Iri("http://ex/out") Triple([Iri("http://ex/s"), Iri("http://ex/p"), Iri("http://ex/o")])"#,
                ],
            ),
            (
                "a goal whose variables alias one another, which derives nothing",
                "@prefix : <http://ex/> .\n:t :p :t .\n\
                 { ( ?a ?b ) :outer { ?a :held ?b } } <= { ?a :p ?b } .\n",
                "@prefix : <http://ex/> .\n{ ( ?x ?y ) :outer ?f } => { ?x :got ?f } .\n",
                &[],
            ),
            (
                "a formula multiset match",
                "@prefix : <http://ex/> .\n:d :says { :a :p :b . :c :q :d } .\n",
                "@prefix : <http://ex/> .\n\
                 { ?d :says { ?x :p ?y . ?u :q ?v } } => { ?d :saw ?x ; :saw ?v } .\n",
                &[
                    r#"Iri("http://ex/d") Iri("http://ex/saw") Iri("http://ex/a")"#,
                    r#"Iri("http://ex/d") Iri("http://ex/saw") Iri("http://ex/d")"#,
                ],
            ),
            (
                "builtins and a list generator over a backward-proved binding",
                "@prefix : <http://ex/> .\n:a :val 3 .\n:a :items ( 1 2 3 ) .\n\
                 { ?x :double ?d } <= { ?x :val ?v . ( ?v 2 ) \
                 <http://www.w3.org/2000/10/swap/math#product> ?d } .\n",
                "@prefix : <http://ex/> .\n\
                 @prefix list: <http://www.w3.org/2000/10/swap/list#> .\n\
                 { ?x :double ?d . ?x :items ?l . ?l list:member ?m } => { ?x :out ( ?d ?m ) } .\n",
                &[
                    r#"Iri("http://ex/a") Iri("http://ex/out") List([Lit("6", "http://www.w3.org/2001/XMLSchema#integer", None), Lit("1", "http://www.w3.org/2001/XMLSchema#integer", None)])"#,
                    r#"Iri("http://ex/a") Iri("http://ex/out") List([Lit("6", "http://www.w3.org/2001/XMLSchema#integer", None), Lit("2", "http://www.w3.org/2001/XMLSchema#integer", None)])"#,
                    r#"Iri("http://ex/a") Iri("http://ex/out") List([Lit("6", "http://www.w3.org/2001/XMLSchema#integer", None), Lit("3", "http://www.w3.org/2001/XMLSchema#integer", None)])"#,
                ],
            ),
        ];
        for (what, data, query, want) in cases {
            assert_eq!(derived_rows(data, query), want, "{what}");
        }

        // And the PROOF a backward derivation records: the rule it fired, the premise facts
        // it rests on, and the term keys of both.
        let proofed = "@prefix : <http://ex/> .\n:a :par :b .\n:b :par :c .\n:c :reaches :end .\n\
                       { ?x :reaches ?y } <= { ?x :par ?m . ?m :reaches ?y } .\n\
                       { ?x :reaches ?y } => { ?x :out ?y } .\n";
        let mut dict = Dict::default();
        let (facts, steps) = reason_n3_proof(&mut dict, proofed).expect("proof");
        assert_eq!(facts.len(), 6, "the facts the proof run closes over");
        let mut rendered: Vec<String> = steps.iter().map(|s| format!("{s:?}")).collect();
        rendered.sort();
        assert_eq!(
            rendered,
            vec![
                r#"ProofStep { conclusion: [1, 2, 3], rule: 0, premises: [[1, 4, 3]], conclusion_key: ["I\"http://ex/c\"", "I\"http://ex/out\"", "I\"http://ex/end\""], premise_keys: [["I\"http://ex/c\"", "I\"http://ex/reaches\"", "I\"http://ex/end\""]] }"#,
                r#"ProofStep { conclusion: [5, 2, 3], rule: 0, premises: [], conclusion_key: ["I\"http://ex/b\"", "I\"http://ex/out\"", "I\"http://ex/end\""], premise_keys: [] }"#,
                r#"ProofStep { conclusion: [6, 2, 3], rule: 0, premises: [], conclusion_key: ["I\"http://ex/a\"", "I\"http://ex/out\"", "I\"http://ex/end\""], premise_keys: [] }"#,
            ],
            "the proof steps, byte for byte"
        );
    }

    /// A premise atom's candidates unify to the SAME binding whether each top-level variable
    /// binds under its [`atom_keys`] key or under a name made per candidate. Randomized over
    /// atoms that exercise both of `unify`'s branches at every position: a key the table has
    /// (a bindable top-level variable, bound and still unbound, the same variable twice so
    /// the second occurrence must compare instead of bind, and a `?_` wildcard) and a
    /// position it declines a key for (a constant, a quoted formula's own universal, a list,
    /// a triple term, and a variable nested inside each of those). The reference is the
    /// implementation this replaced, spelled out: one walk of all three positions through
    /// `FormulaMatch::all` under one budget, on a copy of the inherited binding.
    #[test]
    fn a_keyed_atom_unifies_what_the_unkeyed_atom_unified() {
        fn reference(pat: &[Term; 3], f: &[Term; 3], b: &Binding, run: &Truncation) -> Option<Binding> {
            let mut nb = b.clone();
            let mut steps = bounded::StepBudget::unification();
            match FormulaMatch::First(&mut steps).all(pat, f, &mut nb, None) {
                Some(true) => Some(nb),
                Some(false) => None,
                None => {
                    bounded::unification_exhausted(run);
                    None
                }
            }
        }
        let iri = |s: &str| Term::Iri(format!("http://ex/{s}"));
        let var = |s: &str| Term::Var(s.to_string());
        let names = ["x", "y", "shared"];
        let ground: Vec<Term> = vec![
            iri("a"),
            iri("b"),
            Term::Lit("7".into(), parser::XSD_INTEGER.into(), None),
            Term::List(vec![iri("a")]),
        ];
        let pool: Vec<Term> = vec![
            var("x"),
            var("y"),
            var("shared"),
            Term::Var(format!("{}u", serialize::FORMULA_UNIVERSAL)),
            Term::Var(format!("{PATTERN_WILDCARD}w")),
            iri("a"),
            iri("b"),
            Term::Lit("7".into(), parser::XSD_INTEGER.into(), None),
            Term::List(vec![var("x"), iri("a")]),
            Term::List(vec![iri("a")]),
            Term::Triple(Box::new([var("y"), iri("a"), iri("b")])),
            Term::Formula(vec![[var("x"), iri("a"), iri("b")]]),
        ];
        // A small deterministic generator: equivalence must not depend on a seed.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        let (mut same, mut bound, mut declined, mut matched, mut refused) = (0, 0, 0, 0, 0);
        for _ in 0..6_000 {
            let pat: [Term; 3] = std::array::from_fn(|_| pool[next() % pool.len()].clone());
            // Half the facts are drawn from the pool, which mostly refuse — that is where a
            // key must NOT be spent. Half are built from the pattern by grounding each
            // top-level variable, which reaches the binding branch as often.
            let f: [Term; 3] = if next() % 2 == 0 {
                std::array::from_fn(|_| pool[next() % pool.len()].clone())
            } else {
                std::array::from_fn(|i| match &pat[i] {
                    Term::Var(_) => ground[next() % ground.len()].clone(),
                    t => t.clone(),
                })
            };
            // Inherit a binding sometimes, so the "already bound" compare is reached.
            let mut seed = Binding::new();
            for n in names {
                if next() % 3 == 0 {
                    seed.insert(n, pool[next() % pool.len()].clone());
                }
            }
            let keys = atom_keys(&pat);
            declined += keys.iter().filter(|k| k.is_none()).count();
            bound += keys.iter().filter(|k| k.is_some()).count();
            let run = Truncation::top_level();
            let got = unify(&pat, &keys, &SharedFact::new(f.clone()), &seed, &run);
            let want = reference(&pat, &f, &seed, &Truncation::top_level());
            assert_eq!(got, want, "pat {pat:?} fact {f:?} seed {seed:?}");
            if got.is_some() {
                matched += 1;
            } else {
                refused += 1;
            }
            same += 1;
        }
        assert_eq!(same, 6_000);
        // Both of `unify`'s branches, and both outcomes, reached often.
        assert!(bound > 1_000, "keyed positions reached {bound} times");
        assert!(declined > 1_000, "unkeyed positions reached {declined} times");
        assert!(matched > 100, "unified {matched} times");
        assert!(refused > 100, "refused {refused} times");
    }

    /// An atom's candidates share ONE substitution key per bound position, and that key is
    /// minted only once a row actually binds it. Both halves of what [`AtomKeys`] claims:
    ///
    /// - every row of a 500-candidate atom binds a key POINTER-IDENTICAL to the slot's, so
    ///   the name is allocated once for the whole atom rather than once per row;
    /// - an atom whose candidates all refuse leaves its slots EMPTY, so entering an atom that
    ///   binds nothing allocates no name at all;
    /// - a position that is not a bindable top-level variable gets no slot.
    #[test]
    fn an_atoms_candidates_share_one_key_minted_on_the_first_row_that_binds() {
        let iri = |s: &str| Term::Iri(format!("http://ex/{s}"));
        let run = Truncation::top_level();
        let pat = [Term::Var("a".into()), iri("p"), Term::Var("b".into())];
        let keys = atom_keys(&pat);

        // The constant position is declined a slot; the two variables get an EMPTY one.
        assert!(keys[1].is_none(), "a constant position must not take a key slot");
        for i in [0, 2] {
            let (name, cell) = keys[i].as_ref().expect("a bindable variable takes a slot");
            assert_eq!(*name, if i == 0 { "a" } else { "b" });
            assert!(cell.get().is_none(), "position {i} minted a key before any row bound it");
        }

        // 500 candidates that all match, so both positions bind on every row.
        for i in 0..500 {
            let fact = SharedFact::new([iri(&format!("s{i}")), iri("p"), iri(&format!("o{i}"))]);
            let got = unify(&pat, &keys, &fact, &Binding::new(), &run).expect("must unify");
            for (i, v) in [(0usize, "a"), (2, "b")] {
                let (_, cell) = keys[i].as_ref().unwrap();
                let minted = cell.get().expect("a bound position must have minted its key");
                let (held, _) = got.map.get_key_value(v).expect("the variable must be bound");
                assert!(
                    Rc::ptr_eq(held, minted),
                    "row for {v} allocated its own key instead of sharing the atom's",
                );
            }
        }

        // Laziness is PER POSITION, and the positions are tried in order. On candidates whose
        // predicate does not match, `?a` at position 0 binds and then position 1 refuses, so
        // the object's key is never needed — and is never minted.
        let partial = atom_keys(&pat);
        for i in 0..100 {
            let fact =
                SharedFact::new([iri(&format!("s{i}")), iri("other"), iri(&format!("o{i}"))]);
            assert!(unify(&pat, &partial, &fact, &Binding::new(), &run).is_none());
        }
        assert!(
            partial[0].as_ref().unwrap().1.get().is_some(),
            "the subject bound on every candidate, so its key must have been minted",
        );
        assert!(
            partial[2].as_ref().unwrap().1.get().is_none(),
            "the object never bound, so minting its key is work the atom did not need",
        );

        // An atom that refuses at its FIRST position mints nothing at all, so entering it
        // for a candidate that cannot match allocates no name.
        let lead = [iri("s"), Term::Var("a".into()), Term::Var("b".into())];
        let none = atom_keys(&lead);
        for i in 0..100 {
            let fact = SharedFact::new([iri(&format!("other{i}")), iri("p"), iri("o")]);
            assert!(unify(&lead, &none, &fact, &Binding::new(), &run).is_none());
        }
        for i in [1, 2] {
            assert!(
                none[i].as_ref().unwrap().1.get().is_none(),
                "position {i} minted a key although no candidate ever bound it",
            );
        }
    }

    /// `BwPrefix::render` writes the bytes `format!("__bw{fold}.")` wrote. That rendering is
    /// the one `__bw<n>.` chunk `serialize::universal_base` reads back and that every
    /// renamed variable carries, so a drift here would rename every standardize-apart
    /// space. Checked at the digit-count boundaries and at both extremes of a `u64`.
    #[test]
    fn the_renaming_prefix_renders_what_format_rendered() {
        let mut folds: Vec<u64> = vec![0, 1, 9, 10, 11, 99, 100, 999, 1000, u64::MAX, u64::MAX - 1];
        // A spread of wide values, including one of every digit count.
        let mut at = 1u64;
        while at <= u64::MAX / 10 {
            folds.push(at);
            folds.push(at * 9);
            at *= 10;
        }
        for f in folds {
            let mut pfx = BwPrefix::EMPTY;
            assert_eq!(pfx.render(f), format!("__bw{f}."), "BwPrefix::render({f})");
        }
    }

    /// A purely FORWARD nested closure must not spend the run's backward identity
    /// allowance. `with_formula_closure` interned the nested document's scope salt before
    /// it knew whether that document had a `<=` rule at all, so a forward-only
    /// `log:conclusion` closure registered an identity no name could ever be built from —
    /// charging `bounded::proof_nodes` and growing the run's table — and a run inside its
    /// own join-work limit could be refused for it.
    ///
    /// This is the same shape as `a_forward_only_evaluation_registers_no_proof_nodes` and
    /// asserts the same thing: the ACCOUNTING. What that accounting lets through is pinned
    /// separately, by `a_deep_forward_only_closure_chain_answers_at_a_tight_limit` — the
    /// refusal here is reachable, by nesting DEPTH rather than by sibling count. The salt's
    /// VALUE is unchanged, which is the
    /// other half — a closure that does have a `<=` rule registers that same fold, so no
    /// name minted anywhere in the run moves.
    #[test]
    fn a_forward_only_nested_closure_registers_no_identity() {
        let nested = |rule: &str| {
            format!(
                "@prefix : <http://ex/> .\n\
                 @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                 {{ {{ :a :p :v . {rule} }} log:conclusion ?c }} => {{ :result :is ?c }} .\n"
            )
        };
        // A run's registrations are not reachable from the public entry points, so the
        // closure is driven through one and the table read from the run it was given.
        let registered = |src: &str| {
            let shared = run_shared::RunShared::for_sources(&[]);
            let parsed = bounded::parse_n3(src, "", &Truncation::top_level()).expect("parses");
            let out = run_closure_in(
                parsed,
                None,
                Some(shared.clone()),
                &Truncation::top_level(),
                StepMode::None,
                NegationCycles::Reject,
                None,
                "",
                &Escape::All,
            )
            .expect("closes");
            drop(out);
            // Bound, not returned straight out: the `Ref` has to be dropped before
            // `shared` is.
            let registered = shared.borrow().registered_count();
            registered
        };
        let fwd_src = nested("{ ?x :p :v } => { ?x :q :w } .");
        assert_eq!(registered(&fwd_src), 0, "a forward-only nested closure registers nothing");
        // And it still answers: the closure runs, and the outer rule concludes from it.
        let out = reason_n3_terms(&fwd_src, None).expect("the forward-only document reasons");
        assert!(
            out.facts.iter().any(
                |[_, p, _]| matches!(p, Term::Iri(i) if i == "http://ex/is")
            ),
            "the nested closure's result reached the outer conclusion"
        );
        // The same document with a BACKWARD rule in the nested formula DOES register the
        // salt, because a name can then be minted inside that closure.
        assert!(
            registered(&nested("{ ?x :q :w } <= { ?x :p :v } .")) > 0,
            "a nested closure that can mint a name registers its salt"
        );
    }

    /// The other half of finding R4-1: a goal the walker REFUSES — it has no identity, so
    /// no name can be minted for its proof — fails the run, rather than coming back as an
    /// empty proof that reads as "not provable". The goal here is admitted by the
    /// evaluation boundary, which substitutes ONE binding (`[ ?x1 ]`), and refused by the
    /// walk, which follows the whole chain and so builds a term nested past the walker's
    /// room. That refusal records a cut and nothing else, so the failure is made here.
    #[test]
    fn a_goal_the_walker_refuses_fails_the_run_instead_of_proving_nothing() {
        use super::{run_shared::RunShared, BwCtx, BwPath, FactIndex, Rule, Truncation};
        let iri = |s: &str| Term::Iri(format!("http://ex/{}", s));
        let var = |s: &str| Term::Var(s.to_string());
        let rules = vec![Rule {
            premise: vec![[var("x"), iri("p"), var("y")]],
            conclusion: vec![[var("x"), iri("has"), var("y")]],
        }];
        let facts = FactIndex::from_iter(vec![[iri("a"), iri("p"), iri("v")]]);
        // A chain of 1000 bindings, each one list level deeper than the last.
        let mut chain = Binding::default();
        for i in 0..1_000u32 {
            chain.insert(format!("x{}", i), Term::List(vec![var(&format!("x{}", i + 1))]));
        }
        chain.insert("x1000", iri("a"));
        let goal = [var("x0"), iri("has"), var("z")];
        let bw = BwCtx::new(&rules, Truncation::top_level(), RunShared::for_sources(&[]));
        let proved = backward_prove(
            &goal,
            &chain,
            &facts,
            &bw,
            bounded::backward_depth(),
            BwPath::at(0),
        );
        assert!(proved.is_empty(), "nothing is proved from a goal with no identity");
        assert!(
            bw.nested_error.borrow().as_deref().is_some_and(|e| e.contains("no identity")),
            "and the run fails rather than passing as unprovable: {:?}",
            bw.nested_error.borrow()
        );
    }

    /// GH #6844 review round 5 (loop finding 1): the site's fingerprint renames the
    /// conclusion's variables BEFORE it is registered, so a fold already held by another key
    /// has to be refused at the point of USE. It was not: the renamed variables were the
    /// other key's, the inherited bindings captured them, unification failed and the site
    /// was skipped — the proof lost with no error. Here the fold of the site this proof will
    /// take is forced onto a different key, and the conclusion is one that cannot unify with
    /// the goal (`:b`, not `:a`) — exactly the path that skipped the check.
    #[test]
    fn a_site_fold_collision_fails_the_run_even_when_the_conclusion_cannot_unify() {
        use super::{run_shared::RunShared, BwCtx, BwPath, FactIndex, NodeKey, Rule, Truncation};
        let iri = |s: &str| Term::Iri(format!("http://ex/{}", s));
        let var = |s: &str| Term::Var(s.to_string());
        let rules = vec![Rule {
            premise: vec![[var("x"), iri("p"), var("y")]],
            conclusion: vec![[iri("b"), iri("has"), var("y")]],
        }];
        let facts = FactIndex::from_iter(vec![[iri("a"), iri("p"), iri("v")]]);
        let goal = [iri("a"), iri("has"), var("z")];
        let bw = BwCtx::new(&rules, Truncation::top_level(), RunShared::for_sources(&[]));
        // The key this proof's one site will take: the root path the call is given (0), the
        // goal's interned identity, and site 0.
        let key = NodeKey::Site {
            parent: 0,
            goal: serialize::fnv1a64(&serialize::goal_key(&goal)),
            site: 0,
        };
        let other = NodeKey::Site { parent: 0, goal: 1, site: 1 };
        assert_ne!(key.fold(), other.fold(), "the two keys are distinct nodes");
        bw.visited.borrow_mut().force_node_fold(key.fold(), other);
        let proved = backward_prove(
            &goal,
            &Binding::default(),
            &facts,
            &bw,
            bounded::backward_depth(),
            BwPath::at(0),
        );
        assert!(proved.is_empty(), "the conclusion cannot unify, so nothing is proved");
        assert!(
            bw.nested_error.borrow().as_deref().is_some_and(|e| e.contains("fingerprint")),
            "and the collision fails the run rather than passing as unprovable: {:?}",
            bw.nested_error.borrow()
        );
    }

    /// GH #6844 review round 5 (finding R4-1, new in round 4): a caller variable bound to a
    /// quoted formula that mentions a variable of the SAME NAME. Walking the goal's identity
    /// into the formula resolved that name to the formula again, so the walk went round until
    /// the term-depth room ran out, `walked_atom` refused the goal and the proof came back
    /// EMPTY — the answer was dropped with no error. The occurs check on the walk stack
    /// leaves such a name as the variable it is (it is the formula's own), so the goal walks
    /// to a finite term and the row survives.
    #[test]
    fn a_formula_naming_the_variable_it_is_bound_to_still_answers() {
        let data = "@prefix : <http://ex/> .\n\
                    @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                    :s :p { ?x :q :z } .\n\
                    { ?f :val :ok } <= { ?f log:includes { ?a :q ?b } } .\n";
        let query = "@prefix : <http://ex/> .\n\
                     { :s :p ?x . ?x :val ?g } => { :r :is ?g } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(rows, vec![SELF_NAMING_ROW.to_string()], "the base engine's one row");
    }

    /// The same cycle without a builtin in the premise, and with the name repeated across
    /// two triples of the formula: the walk of `{ ?x :q ?x . ?x :r ?x }` under `?x` bound to
    /// that very formula re-entered it at each of the four occurrences.
    #[test]
    fn a_formula_naming_itself_in_several_places_still_answers() {
        let data = "@prefix : <http://ex/> .\n\
                    :s :p { ?x :q ?x . ?x :r ?x } .\n\
                    { ?f :val :ok } <= true .\n";
        let query = "@prefix : <http://ex/> .\n\
                     { :s :p ?x . ?x :val ?g } => { :r :is ?g } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(rows, vec![SELF_NAMING_ROW.to_string()], "the base engine's one row");
    }

    /// The row both self-naming-formula tests expect, as [`derived_rows`] prints it: the
    /// `:r :is :ok` the base engine derives.
    const SELF_NAMING_ROW: &str = "Iri(\"http://ex/r\") Iri(\"http://ex/is\") Iri(\"http://ex/ok\")";

    /// Every `:derived` row of a query run, as `subject object` debug strings, sorted — so
    /// the comparison is of the derived facts as a SET, not of the projection's row order.
    fn derived_rows(data: &str, query: &str) -> Vec<String> {
        let out = reason_n3_query_terms(data, query).expect("queries");
        let mut rows: Vec<String> =
            out.iter().map(|r| format!("{:?} {:?} {:?}", r[0], r[1], r[2])).collect();
        rows.sort();
        rows
    }

    #[test]
    fn backward_renaming_does_not_depend_on_traversal_order() {
        // GH #6844 item 2: a backward rule's conclusion can bind a goal variable to a
        // QUOTED FORMULA that still holds the rule's freshened variables, and that value
        // reaches a derived fact — where the `__bx<n>.` name is part of the fact's term
        // identity (its `term_key`, its `why()` string, its `sparq-prov` IRI). The name came
        // from a counter bumped once per rule application, and the applications here run one
        // per binding of the preceding conjunct, in the order the fact set yields them: so
        // which subject got the old `__bw0_z` moved with insertion history and hasher width.
        //
        // The variable this reads is `?z`, which NO premise binds. Its sibling `?y` is bound
        // by the premise, so the projection instantiates it (GH #6943 case 1, `Produced`)
        // and it is no longer a name at all; what this case is about — that a surviving
        // name is the derivation's own fingerprint, one chunk, one per goal, and the same
        // whatever order the statements arrive in — is exactly what `?z` still carries.
        let n = 6;
        let prefixes = "@prefix : <http://ex/> .\n{ ?x :has { ?y :inner ?z } } <= { ?x :p ?y } .\n";
        let body: Vec<String> =
            (0..n).map(|i| format!(":s{i:02} :q :yes .\n:s{i:02} :p :v{i:02} .\n")).collect();
        let query = "@prefix : <http://ex/> .\n{ ?x :q :yes . ?x :has ?f } => { ?x :derived ?f } .\n";
        let runs: Vec<Vec<String>> =
            order_variants(prefixes, &body, ":unrelated").iter().map(|d| derived_rows(d, query)).collect();
        assert_eq!(runs[0].len(), n, "every subject derives one row");
        for (i, r) in runs.iter().enumerate().skip(1) {
            assert_eq!(r, &runs[0], "variant {i}: same statements, different order");
        }
        // The name is the derivation's own fingerprint and nothing else: one `__bx<n>.`
        // chunk, so its length does not grow with the depth of the proof that minted it.
        let names: Vec<&str> = runs[0]
            .iter()
            .map(|r| {
                let at = r
                    .find("Var(\"__bx")
                    .expect("the value carries a renamed variable");
                &r[at..]
            })
            .collect();
        for (r, v) in runs[0].iter().zip(&names) {
            assert_eq!(
                r.matches("Var(\"__bx").count(),
                1,
                "one surviving name per row: {r}"
            );
            let rest = v.strip_prefix("Var(\"__bx").expect("a renamed variable");
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            assert!(digits > 0, "{v}");
            assert!(
                rest[digits..].starts_with(".z\")]])"),
                "one chunk, then the rule's own unbound variable, last in the row: {v}"
            );
        }
        // Each subject is a different GOAL, so each takes a name of its own: one derived
        // value per subject, never one value standing for all of them.
        let mut uniq = names.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), n, "one renaming per goal: {names:?}");
    }

    #[test]
    fn two_goals_of_one_site_derive_two_facts() {
        // GH #6844 item 2: naming a node by its PATH alone merges every resolution of that
        // site, whatever it is proving. A quoted formula is opaque to substitution, so a
        // renamed variable survives into the conclusion's value even where the proof bound
        // it: with one name, `:s0`'s `{ ?y :inner ?z }` and `:s1`'s are the SAME term and the
        // two rows collapse into one — an answer is lost. The goal chunk of the name keeps
        // the two applications apart because they prove different goals.
        let data = "@prefix : <http://ex/> .\n:s0 :p :v0 .\n:s1 :p :v1 .\n\
                    { ?x :has { ?y :inner ?z } } <= { ?x :p ?y } .\n";
        let query = "@prefix : <http://ex/> .\n\
                     { ?x :p ?any . ?x :has ?f } => { :all :vals ?f } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(rows.len(), 2, "one row per subject's own value: {rows:?}");
        assert_ne!(rows[0], rows[1], "{rows:?}");
    }

    #[test]
    fn two_sites_proving_one_goal_derive_two_facts() {
        // GH #6844 item 2: one goal can be proved through SEVERAL `(rule, conclusion)` sites,
        // and each application is its own copy of its rule. Both rules here conclude the same
        // shape, so the only thing telling their two derived values apart is which rule
        // proved them: drop the site index from a node's identity and the two applications
        // take one name, their two quoted-formula values become the SAME term, and the two
        // rows collapse into one — an answer is lost, exactly as when two different goals
        // share a name.
        let data = "@prefix : <http://ex/> .\n:a :p :v .\n:a :q :w .\n\
                    { ?x :has { ?y :inner ?z } } <= { ?x :p ?y } .\n\
                    { ?x :has { ?y :inner ?z } } <= { ?x :q ?y } .\n";
        let query = "@prefix : <http://ex/> .\n{ :a :has ?f } => { :all :vals ?f } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(rows.len(), 2, "one row per proof: {rows:?}");
        assert_ne!(rows[0], rows[1], "{rows:?}");
    }

    #[test]
    fn aliased_goal_variables_are_resolved_before_the_goal_is_identified() {
        // GH #6844 item 2: the goal a step is handed is substituted ONE binding deep, while
        // the unification that resolves it follows the whole chain. The repeated `?t` here
        // aliases the first rule's renamed `?x` to its renamed `?y`, so the two goals
        // `(…_x) :has ?f` of the two `?y :p ?z` matches differ only PAST that one binding:
        // identify them from the substituted goal and both resolutions take one name, their
        // two quoted-formula values become the same term, and one of the two rows is lost.
        // Identifying them from the goal with every variable walked to the end of its chain
        // ([`bounded::walked_atom`]) keeps them apart.
        let data = "@prefix : <http://ex/> .\n:s0 :p :v0 .\n:s1 :p :v1 .\n\
                    { (?x ?y) :outer ?f } <= { ?y :p ?z . (?x) :has ?f } .\n\
                    { (?u) :has { ?v :inner ?w } } <= { ?u :p ?v } .\n";
        let query = "@prefix : <http://ex/> .\n{ (?t ?t) :outer ?f } => { :all :vals ?f } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(rows.len(), 2, "one row per aliased subject's own value: {rows:?}");
        assert_ne!(rows[0], rows[1], "{rows:?}");
    }

    #[test]
    fn a_leaked_name_coming_back_through_the_store_does_not_capture() {
        // GH #6844 item 2: the premise substitution is not the only channel a renamed
        // variable travels. A quoted formula holding one is STORED, and a later round pulls
        // it back out (`log:includes` here) into an ordinary bindable variable, which then
        // becomes a goal term. If the name only spelled the proof-tree node, that variable
        // would arrive at the very node that MINTED it: round 2's goal `…_y :has ?f` would
        // unify `…_y` with the node's own freshened `…_x`, so proving the premise would bind
        // the goal's own subject as a side effect, the projection would find it refined to a
        // constant the caller never asked for, and the row would be dropped — silently
        // losing `:k :seed3`. The goal chunk makes a goal carrying a leaked variable a
        // DIFFERENT goal, so it is standardized apart from the node it came from.
        let doc = "@prefix : <http://ex/> .\n\
                   @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                   :a :p :c .\n:k :seed1 { :a :in :zz } .\n\
                   :seed1 :next :seed2 .\n:seed2 :next :seed3 .\n\
                   { ?x :has { ?y :in ?z } } <= { :a :p ?y } .\n\
                   { :k ?sp ?g . ?sp :next ?np . ?g log:includes { ?s :in ?w } . ?s :has ?f }\n\
                     => { :k ?np ?f } .\n";
        let closure = reason_n3_terms(doc, None).expect("the closure saturates");
        let seeds: Vec<String> = closure
            .facts
            .iter()
            .filter_map(|[s, p, _]| match (s, p) {
                (Term::Iri(s), Term::Iri(p)) if s == "http://ex/k" => {
                    Some(p.rsplit('/').next().unwrap_or(p).to_string())
                }
                _ => None,
            })
            .collect();
        for want in ["seed1", "seed2", "seed3"] {
            assert!(seeds.iter().any(|s| s == want), "{want} missing: {seeds:?}");
        }
    }

    #[test]
    fn sibling_backward_proofs_do_not_capture_each_other() {
        // GH #6844 item 2: SIBLING conjuncts of one premise are at the same DEPTH, so depth
        // alone would give them one renaming — and they are not independent of each other:
        // each conjunct's bindings seed the next, so the value the first one's proof leaks
        // into the shared substitution (a quoted formula still holding its freshened
        // variables) reaches the second one's goal. Here both conjuncts resolve the same
        // goal predicate through the same backward rule. Two independent applications of a
        // rule are distinct terms, so `log:equalTo` must NOT hold between the two copies;
        // under one renaming they would be the same term and `:same` would be derived.
        let data = "@prefix : <http://ex/> .\n:a :p :m .\n{ ?x :has { ?y :inner ?z } } <= { ?x :p ?y } .\n";
        let query = "@prefix : <http://ex/> .\n@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                     { ?x :has ?f . ?x :has ?g . ?f log:equalTo ?g } => { ?x :same :yes } .\n";
        let rows = derived_rows(data, query);
        assert!(
            rows.is_empty(),
            "two sibling resolutions of one goal must stay distinct terms, got {rows:?}"
        );
        // The same query over one freshened copy compared with ITSELF does hold, so the
        // emptiness above is the renaming and not a broken `log:equalTo`.
        let one = "@prefix : <http://ex/> .\n@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                   { ?x :has ?f . ?f log:equalTo ?f } => { ?x :same :yes } .\n";
        assert_eq!(derived_rows(data, one).len(), 1, "one copy equals itself");
    }

    #[test]
    fn nested_backward_proofs_do_not_capture_each_other() {
        // GH #6844 item 2: a recursive backward rule applies itself under its own
        // substitution, so an application and its ANCESTOR must not standardize apart into
        // the same names — `?m` at two depths would be forced equal and only the one-step
        // chain would be provable.
        let data = "@prefix : <http://ex/> .\n:a :par :b .\n:b :par :c .\n:c :par :d .\n\
                    { ?x :reaches ?y } <= { ?x :par ?y } .\n\
                    { ?x :reaches ?y } <= { ?x :par ?m . ?m :reaches ?y } .\n";
        let query = "@prefix : <http://ex/> .\n{ :a :reaches ?y } => { :a :got ?y } .\n";
        let rows = derived_rows(data, query);
        assert_eq!(
            rows.len(),
            3,
            "every descendant is reachable through a recursive application, got {rows:?}"
        );
        for want in [":b", ":c", ":d"] {
            let iri = format!("Iri(\"http://ex/{}\")", &want[1..]);
            assert!(rows.iter().any(|r| r.ends_with(&iri)), "{want} missing from {rows:?}");
        }
    }

    /// GH #6844 variants: `body` written in several orders, and with an unrelated padding
    /// set that changes the fact sets' capacity and so their traversal order. Every variant
    /// holds the same statements, so every variant has the same closure as a SET.
    fn order_variants(prefixes: &str, body: &[String], pad_pred: &str) -> Vec<String> {
        let pad: String = (0..300).map(|i| format!(":pad{i} {pad_pred} {i} .\n")).collect();
        let fwd: String = body.concat();
        let rev: String = body.iter().rev().cloned().collect();
        let mut mixed = body.to_vec();
        mixed.rotate_left(body.len() / 3);
        vec![
            format!("{prefixes}{fwd}"),
            format!("{prefixes}{rev}"),
            format!("{prefixes}{}", mixed.concat()),
            format!("{prefixes}{pad}{fwd}"),
            format!("{prefixes}{rev}{pad}"),
            format!("{prefixes}{pad}{}", mixed.concat()),
        ]
    }

    /// The `:q` rows of the `log:conclusion` formula bound to `?c`, IN THE ORDER the result
    /// formula holds them.
    fn nested_closure_row_order(src: &str) -> Vec<String> {
        let c = reason_n3_terms(src, None).expect("reasons");
        let formula = c
            .facts
            .iter()
            .find_map(|[s, p, o]| match (s, p) {
                (Term::Iri(si), Term::Iri(pi))
                    if si == "http://ex/result" && pi == "http://ex/is" =>
                {
                    Some(o.clone())
                }
                _ => None,
            })
            .expect("the rule concluded :result :is <the nested closure>");
        let Term::Formula(rows) = formula else { panic!("log:conclusion is formula-valued") };
        rows.iter()
            .filter(|r| matches!(&r[1], Term::Iri(i) if i == "http://ex/q"))
            .map(|r| format!("{:?}", r[0]))
            .collect()
    }

    #[test]
    fn nested_closure_rows_do_not_depend_on_traversal_order() {
        // GH #6844 item 1: `log:conclusion` built its result formula by draining the nested
        // closure's fact hash SET, so the rows' order — part of a formula term's identity,
        // and so of its `term_key` and of every `why()` string built from it — followed that
        // set's traversal.
        let n = 24;
        let body: Vec<String> = (0..n).map(|i| format!("        :s{i:02} :p :v .\n")).collect();
        let runs: Vec<Vec<String>> = order_variants("", &body, ":unrelated")
            .iter()
            .map(|inner| {
                let src = format!(
                    "@prefix : <http://ex/> .\n\
                     @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                     {{ {{\n{inner}        {{ ?x :p :v }} => {{ ?x :q :w }} .\n\
                     }} log:conclusion ?c }} => {{ :result :is ?c }} .\n"
                );
                nested_closure_row_order(&src)
            })
            .collect();
        assert_eq!(runs[0].len(), n, "every subject's `:q` row is derived in the closure");
        for (i, r) in runs.iter().enumerate().skip(1) {
            assert_eq!(r, &runs[0], "variant {i}: same statements, different order");
        }
    }

    /// subject local name -> the list-cell label its `:has` list value's chain head carries.
    fn list_cell_labels(src: &str, n: usize) -> std::collections::BTreeMap<String, String> {
        let mut dict = Dict::new();
        let triples = reason_n3(&mut dict, src).expect("reasons");
        let has = dict.intern_iri("http://ex/has");
        // Probe the labels the expander can have minted (one cell per member, so `n` lists
        // of two members need at most `2 * n`), AFTER the run so an existing label resolves
        // to the id it was interned under.
        let cells: Vec<(Id, String)> =
            (1..=2 * n).map(|k| (dict.intern_blank(&format!("_l0_{k}")), format!("_l0_{k}"))).collect();
        (0..n)
            .filter_map(|i| {
                let s = dict.intern_iri(&format!("http://ex/a{i:02}"));
                let head = triples.iter().find(|[ts, tp, _]| *ts == s && *tp == has)?[2];
                let label = cells.iter().find(|(id, _)| *id == head)?.1.clone();
                Some((format!("a{i:02}"), label))
            })
            .collect()
    }

    #[test]
    fn list_cell_labels_do_not_depend_on_traversal_order() {
        // GH #6844 item 3: `ListExpander` numbered its cells from a counter bumped as the
        // rows arrived, and the rows are drained from the closure's fact hash SET — so a
        // generated cell's blank label (an RDF node identity, reachable in `why()` output
        // and in `sparq-prov` IRIs) followed that set's traversal order.
        let n = 12;
        let body: Vec<String> =
            (0..n).map(|i| format!(":a{i:02} :raw ( :m{i:02} :n{i:02} ) .\n")).collect();
        // The lists reach the expander through a DERIVED fact, so they are carried by the
        // closure's hash set rather than by the parsed document's statement order.
        let prefixes = "@prefix : <http://ex/> .\n{ ?a :raw ?l } => { ?a :has ?l } .\n";
        let runs: Vec<_> = order_variants(prefixes, &body, ":unrelated")
            .iter()
            .map(|src| list_cell_labels(src, n))
            .collect();
        assert_eq!(runs[0].len(), n, "every subject's list value got a chain head");
        assert_eq!(
            runs[0].values().collect::<std::collections::BTreeSet<_>>().len(),
            n,
            "distinct list values get distinct chain heads"
        );
        for (i, r) in runs.iter().enumerate().skip(1) {
            assert_eq!(r, &runs[0], "variant {i}: same statements, different order");
        }
    }

    /// conclusion key -> the premise keys its ONE proof step records, for every derived fact.
    fn proof_premises(src: &str) -> std::collections::BTreeMap<String, Vec<[String; 3]>> {
        let (_, steps) = reason_n3_proof(&mut Dict::new(), src).expect("reasons");
        steps
            .iter()
            .map(|s| (s.conclusion_key.join("|"), s.premise_keys.clone()))
            .collect()
    }

    #[test]
    fn proof_premises_do_not_depend_on_traversal_order() {
        // GH #6844 item 4: a conclusion with no existentials is instantiated the same way by
        // every binding sharing its firing key, so several bindings derive ONE fact — and
        // only the first to ARRIVE had its premises kept as that fact's proof step. Here
        // `:a<i> :reaches :b<i>` is derivable through either of two intermediates, so which
        // premises `why()` names followed the delta set's traversal order.
        let n = 16;
        // Each statement is its own variant element, so reversing or rotating the document
        // genuinely reorders the two routes `:a<i> -> :b<i>` against each other.
        let mut body: Vec<String> = Vec::new();
        for i in 0..n {
            for m in ["m", "o", "q"] {
                body.push(format!(":a{i:02} :link :{m}{i:02} .\n"));
                body.push(format!(":{m}{i:02} :link :b{i:02} .\n"));
            }
        }
        let prefixes =
            "@prefix : <http://ex/> .\n{ ?x :link ?y . ?y :link ?z } => { ?x :reaches ?z } .\n";
        let runs: Vec<_> =
            order_variants(prefixes, &body, ":link").iter().map(|s| proof_premises(s)).collect();
        // Exactly one step per `i`: `:a<i> :reaches :b<i>`, derivable under three bindings
        // (one per intermediate) in one round, so every recorded step is an ambiguous one.
        assert_eq!(runs[0].len(), n, "one ambiguous step per subject");
        assert_proof_premises_agree(&runs);
        // The derivation kept is the one with the LEAST premise vector of the three, so the
        // proof names `:m00` — not whichever route the delta set happened to yield first.
        let step = &runs[0]["I\"http://ex/a00\"|I\"http://ex/reaches\"|I\"http://ex/b00\""];
        assert!(
            step.iter().any(|p| p[2] == "I\"http://ex/m00\"" || p[0] == "I\"http://ex/m00\""),
            "the least premise vector is recorded: {step:?}"
        );
    }

    /// Every variant's `proof_premises` map, asserted equal to the first variant's, naming
    /// the first disagreeing step. The shared body of the GH #6844 proof determinism tests.
    fn assert_proof_premises_agree(runs: &[std::collections::BTreeMap<String, Vec<[String; 3]>>]) {
        for (i, r) in runs.iter().enumerate().skip(1) {
            let diff: Vec<&String> =
                r.iter().filter(|(k, v)| runs[0].get(*k) != Some(v)).map(|(k, _)| k).collect();
            assert_eq!(r.len(), runs[0].len(), "variant {i} recorded a different step set");
            assert!(
                diff.is_empty(),
                "variant {i} named different premises for {} of {} steps, e.g. {:?} -> {:?} \
                 (was {:?})",
                diff.len(),
                r.len(),
                diff[0],
                r[diff[0]],
                runs[0][diff[0]],
            );
        }
    }

    #[test]
    fn proof_premises_do_not_depend_on_which_firing_key_arrives_first() {
        // GH #6844 review round 1: collapsing a rule's bindings by FIRING KEY is not enough,
        // because one key gives one conclusion but one conclusion can come from many keys. A
        // symmetric conclusion is the clean witness: over `:a :p :b . :b :p :a .` the rule
        // below fires under the two DISTINCT keys (?x=:a, ?y=:b) and (?x=:b, ?y=:a), and each
        // derives BOTH `:a :r :b` and `:b :r :a` — from different premises. The firing-key
        // dedup never sees the collision; only choosing over the round's derivations does.
        let n = 24;
        let mut body: Vec<String> = Vec::new();
        for i in 0..n {
            body.push(format!(":a{i:02} :p :b{i:02} .\n"));
            body.push(format!(":b{i:02} :p :a{i:02} .\n"));
        }
        let prefixes =
            "@prefix : <http://ex/> .\n{ ?x :p ?y } => { ?x :r ?y . ?y :r ?x } .\n";
        let runs: Vec<_> =
            order_variants(prefixes, &body, ":unrelated").iter().map(|s| proof_premises(s)).collect();
        // Two `:r` facts per `i`, each derivable under either key.
        assert_eq!(runs[0].len(), 2 * n, "two ambiguous steps per subject pair");
        assert_proof_premises_agree(&runs);
    }

    #[test]
    fn proof_premises_do_not_depend_on_traversal_order_through_the_transitivity_fast_path() {
        // GH #6844 review round 1: a rule of the exact shape
        // `{?x P ?y. ?y P ?z} => {?x P ?z}` takes the TRANSITIVITY fast path, which is chosen
        // regardless of StepMode and bypasses the binding machinery entirely — it walks the
        // delta set and a `gen_out` adjacency whose own order comes from a hash map, pushing
        // one derivation per intermediate path. So no per-rule binding fix can reach it.
        // Here each `:a<i>` reaches its `:b<i>` through three intermediates.
        let n = 16;
        let mut body: Vec<String> = Vec::new();
        for i in 0..n {
            for m in ["m", "o", "q"] {
                body.push(format!(":a{i:02} :link :{m}{i:02} .\n"));
                body.push(format!(":{m}{i:02} :link :b{i:02} .\n"));
            }
        }
        let prefixes =
            "@prefix : <http://ex/> .\n{ ?x :link ?y . ?y :link ?z } => { ?x :link ?z } .\n";
        let runs: Vec<_> =
            order_variants(prefixes, &body, ":unrelated").iter().map(|s| proof_premises(s)).collect();
        assert!(runs[0].len() >= n, "steps recorded: {}", runs[0].len());
        assert_proof_premises_agree(&runs);
    }

    /// A deterministic xorshift64* stream, for the randomized differentials below.
    fn rng(seed: u64) -> impl FnMut(u64) -> u64 {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        move |m| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % m.max(1)
        }
    }

    /// The STRAIGHTFORWARD ordering GH #6838 shipped, kept as the reference the optimized
    /// ranking (GH #6843) is differentially tested against: one entry per firing key not yet
    /// in `fired`, in arrival order, ranked by sorting those keys.
    fn reference_new_firings(
        bindings: Vec<Binding>,
        concl_vars: &[String],
        fired: &mut FxHashSet<String>,
        tie_break: bool,
    ) -> Vec<(usize, Binding)> {
        let full_encoding = |b: &Binding| -> Vec<String> {
            let mut f: Vec<String> = b.iter().map(|(v, t)| format!("{v:?}={t:?};")).collect();
            f.sort_unstable();
            f
        };
        let mut fresh: Vec<(String, Binding)> = Vec::new();
        let mut full: Vec<Vec<String>> = Vec::new();
        let mut slot: FxHashMap<String, usize> = FxHashMap::default();
        for b in bindings {
            let mut key = String::new();
            firing_key(&b, concl_vars, &mut key);
            if fired.contains(&key) {
                continue;
            }
            match slot.get(&key) {
                None => {
                    slot.insert(key.clone(), fresh.len());
                    full.push(full_encoding(&b));
                    fresh.push((key, b));
                }
                Some(&i) if tie_break => {
                    let f = full_encoding(&b);
                    if f < full[i] {
                        full[i] = f;
                        fresh[i].1 = b;
                    }
                }
                Some(_) => {}
            }
        }
        let mut order: Vec<usize> = (0..fresh.len()).collect();
        order.sort_unstable_by(|&x, &y| fresh[x].0.cmp(&fresh[y].0));
        let mut rank = vec![0; fresh.len()];
        for (r, &i) in order.iter().enumerate() {
            rank[i] = r;
        }
        for (key, _) in &fresh {
            fired.insert(key.clone());
        }
        fresh.into_iter().zip(rank).map(|((_, b), r)| (r, b)).collect()
    }

    /// Random bindings over `concl_vars` plus an extra variable (so proof-mode tie-breaking
    /// has something to break on), with a small term alphabet so keys repeat, share long
    /// prefixes, and sometimes prefix one another.
    fn random_bindings(seed: u64, concl_vars: &[String], n: usize) -> Vec<Binding> {
        let mut r = rng(seed);
        let term = |i: u64| -> Term {
            match i % 5 {
                // Long shared prefixes, and `…s1` is a prefix of `…s1x`: the packed sort
                // word cannot separate these on its leading bytes alone.
                0 => Term::Iri(format!("http://example.org/a/very/long/shared/path/s{}", i / 5)),
                1 => Term::Iri(format!("http://example.org/a/very/long/shared/path/s{}x", i / 5)),
                2 => Term::Blank(format!("b{}", i / 5)),
                // A literal whose Debug escapes a control character, so the key holds `\u{0}`
                // rather than a raw NUL.
                3 => Term::Lit(format!("l\u{0}{}", i / 5), "http://x/dt".into(), None),
                _ => Term::List(vec![Term::Iri(format!("http://x/{}", i / 5))]),
            }
        };
        (0..n)
            .map(|_| {
                let mut b = Binding::new();
                for v in concl_vars {
                    if r(8) > 0 {
                        // Sometimes leave a variable unbound: it keys as unbound.
                        b.insert(v.clone(), term(r(14)));
                    }
                }
                b.insert("other".to_string(), term(r(14)));
                b
            })
            .collect()
    }

    #[cfg(feature = "explain")]
    #[test]
    fn existential_ties_compare_evidence_kind_in_premise_order() {
        let row = ["s", "p", "o"].map(|s| Term::Iri(s.into()));
        let fact = Rc::new(Evidence::Fact(row.clone()));
        let rule = Rc::new(Evidence::Rule(row));
        let mut first = Binding::new();
        first.support = vec![(0, rule.clone()), (1, fact.clone())];
        // A delta seed visits the second atom first. Its rule witness
        // sorts later, but the first atom's fact decides the tie.
        let mut delta = Binding::new();
        delta.support = vec![(1, rule), (0, fact.clone())];
        let result = canonical_new_firings(
            vec![first, delta],
            &[],
            &mut FxHashSet::default(),
            true,
            &mut FiringScratch::default(),
        );
        assert_eq!(result.len(), 1);
        assert!(result[0].1.support.contains(&(0, fact)));
    }

    #[test]
    fn canonical_new_firings_matches_the_reference_ordering() {
        // GH #6843: the optimized ranking must agree with GH #6838's straightforward
        // "sort the round's new keys" ordering on every input — same firings, same ranks,
        // same bindings kept, same `fired` set — in BOTH strategy branches (`tie_break` is
        // the proof-mode branch). Randomized over rule shapes, binding counts and the
        // carried-over `fired` set.
        // Rounds compared, ranked rounds, tie-broken rounds (a later binding of a key the round
        // already keeps reached the comparison), and rounds where that comparison REPLACED
        // the first-arriving binding.
        let mut covered = (0, 0, 0, 0);
        for seed in 0..600u64 {
            let mut r = rng(seed ^ 0x5151);
            let tie_break = seed % 2 == 0;
            let nvars = 1 + r(3) as usize;
            let concl_vars: Vec<String> = (0..nvars).map(|i| format!("v{i}")).collect();
            let mut mine: FxHashSet<String> = FxHashSet::default();
            let mut theirs: FxHashSet<String> = FxHashSet::default();
            let mut scratch = FiringScratch::default();
            // Several rounds, so keys carried over in `fired` are exercised too.
            for round in 0..3 {
                let bindings = random_bindings(seed * 7 + round, &concl_vars, r(12) as usize);
                // What the tie-break saw, measured on the input rather than inferred from the
                // output: the first binding of each fresh key, and whether a later one arrived.
                let mut first: FxHashMap<String, Binding> = FxHashMap::default();
                let mut repeated = false;
                for b in &bindings {
                    let mut key = String::new();
                    firing_key(b, &concl_vars, &mut key);
                    if theirs.contains(&key) {
                        continue;
                    }
                    repeated |= first.contains_key(&key);
                    first.entry(key).or_insert_with(|| b.clone());
                }
                let want =
                    reference_new_firings(bindings.clone(), &concl_vars, &mut theirs, tie_break);
                let got = canonical_new_firings(
                    bindings,
                    &concl_vars,
                    &mut mine,
                    tie_break,
                    &mut scratch,
                );
                let fmt = |f: &[(usize, Binding)]| -> Vec<String> {
                    f.iter()
                        .map(|(rank, b)| {
                            let mut e: Vec<String> =
                                b.iter().map(|(v, t)| format!("{v:?}={t:?}")).collect();
                            e.sort();
                            format!("{rank}:{}", e.join(","))
                        })
                        .collect()
                };
                assert_eq!(
                    fmt(&got),
                    fmt(&want),
                    "seed {seed} round {round} tie_break={tie_break}"
                );
                let mut m: Vec<&String> = mine.iter().collect();
                let mut t: Vec<&String> = theirs.iter().collect();
                m.sort();
                t.sort();
                assert_eq!(m, t, "fired keys diverged (seed {seed} round {round})");
                covered.0 += 1;
                covered.1 += usize::from(got.len() > 1);
                if tie_break && repeated {
                    covered.2 += 1;
                    let replaced = got.iter().any(|(_, b)| {
                        let mut key = String::new();
                        firing_key(b, &concl_vars, &mut key);
                        first.get(&key) != Some(b)
                    });
                    covered.3 += usize::from(replaced);
                }
            }
        }
        // The differential is worthless if the inputs never reach the ranking or the
        // tie-break; pin that they do, and that the tie-break both keeps and replaces.
        assert!(covered.1 > 500, "rounds that actually rank: {}", covered.1);
        assert!(covered.2 > 120, "rounds that reach the tie-break: {}", covered.2);
        assert!(covered.3 > 60, "rounds where the tie-break replaces: {}", covered.3);
    }

    #[test]
    fn rank_keys_matches_sorting_the_keys() {
        // GH #6843: the packed-word ranking, against the plain comparison sort it replaces,
        // on the cases its correctness argument turns on — a long common prefix, keys that
        // differ only past the packed bytes, a key that is a prefix of another, and keys
        // holding an escaped NUL, non-ASCII bytes, very long keys, and index masks of every
        // width a small round reaches. Every set is shuffled first, so the ranking never
        // starts from sorted input.
        let long = "Some(Iri(\"http://example.org/a/very/long/shared/path/s";
        let mut sets: Vec<Vec<String>> = vec![
            vec![format!("{long}1\"));"), format!("{long}10\"));"), format!("{long}2\"));")],
            vec!["ab".into(), "a".into(), "abc".into(), "b".into()],
            vec!["a\\u{0}b".into(), "ab".into(), "a".into()],
            // The common prefix ends at `a` vs `b`, so the `a…` keys are identical for 24 bytes
            // PAST it: their packed words all tie, and only the whole-key re-sort orders them.
            (0..9)
                .map(|i| format!("{long}aaaaaaaaaaaaaaaaaaaaaaaa{i}"))
                .chain([format!("{long}b")])
                .collect(),
            // Multi-byte UTF-8: `é` (C3 A9) and `ê` (C3 AA) share their lead byte, and `€`
            // (E2 82 AC) sorts above both; a split character must not reorder anything.
            ["é", "ê", "e", "€", "éé", "éê", "ée", "z", "\u{10FFFF}", "é€"]
                .iter()
                .map(|t| format!("{long}{t}\"));"))
                .collect(),
            // Very long keys that differ only in their last byte, after 10 KB in common past
            // the common prefix of the whole set.
            (0..6)
                .map(|i| format!("{long}{}{i}", "x".repeat(10_000)))
                .chain([format!("{long}y")])
                .collect(),
        ];
        // Index masks of every width up to 10 bits, at and either side of each power of two.
        // The `Q` key pins the common prefix at `{long}`, so every `P…` key's packed word is
        // `Paaaaaa` plus one varying LAST byte: the mask truncates some or all of what tells
        // those keys apart, and the run re-sort has to finish the job.
        for n in [1usize, 2, 3, 4, 7, 8, 9, 15, 16, 17, 255, 256, 257, 511, 512, 513] {
            sets.push(
                (0..n)
                    .map(|i| format!("{long}Paaaaaa{}{i:04x}", char::from(b'0' + (i % 64) as u8)))
                    .chain([format!("{long}Q")])
                    .collect(),
            );
        }
        let mut r = rng(0xabc);
        for _ in 0..200 {
            let n = 2 + r(20) as usize;
            let mut keys: Vec<String> = (0..n)
                .map(|_| match r(3) {
                    0 => format!("{long}{}\"));", r(40)),
                    1 => format!("{}", r(1000)),
                    _ => format!("Some(Lit(\"l\\u{{0}}{}\"));", r(40)),
                })
                .collect();
            keys.sort();
            keys.dedup(); // the ranking's contract: the round's keys are distinct
            if keys.len() > 1 {
                sets.push(keys);
            }
        }
        for mut keys in sets {
            for i in (1..keys.len()).rev() {
                keys.swap(i, r(i as u64 + 1) as usize);
            }
            let mut want: Vec<usize> = (0..keys.len()).collect();
            want.sort_by(|&x, &y| keys[x].cmp(&keys[y]));
            let mut order = Vec::new();
            let index = rank_keys(&keys, &mut order);
            let got: Vec<usize> = order.iter().map(|e| (e & index) as usize).collect();
            assert_eq!(got, want, "ranking {keys:?}");
        }
    }

    #[test]
    fn random_existential_rule_sets_label_order_independently() {
        // GH #6749/#6843: the closure-level half of the differential — over random
        // existential rule sets, reordering a document (which changes the fact sets'
        // traversal order) must change neither the closure nor one skolem label.
        let mut labelled = 0;
        for seed in 0..120u64 {
            let mut r = rng(seed ^ 0x77);
            let mut rules = String::new();
            for i in 0..1 + r(3) {
                let (p, q) = (r(3), r(3));
                rules.push_str(&match r(3) {
                    0 => format!("{{ ?x :p{p} ?y }} => {{ ?x :c{i} _:e. _:e :k ?y }} .\n"),
                    1 => format!(
                        "{{ ?x :p{p} ?y. ?y :p{q} ?z }} => {{ ?x :c{i} _:e. _:e :k ?z, ?y }} .\n"
                    ),
                    _ => format!("{{ ?x :p{p} ?y }} => {{ _:e :c{i} ?x. _:f :k _:e }} .\n"),
                });
            }
            let facts: Vec<String> = (0..4 + r(14))
                .map(|_| {
                    let (a, b, p) = (r(6), r(6), r(3));
                    if r(5) == 0 {
                        format!(":s{a} :p{p} \"l{b}\" .\n")
                    } else {
                        format!(":s{a} :p{p} :s{b} .\n")
                    }
                })
                .collect();
            let head = "@prefix : <http://ex/> .\n";
            let pad: String = (0..200).map(|i| format!(":pad{i} :unrelated {i} .\n")).collect();
            let rev: String = facts.iter().rev().cloned().collect();
            let docs = [
                format!("{head}{}{rules}", facts.concat()),
                format!("{head}{rules}{rev}"),
                format!("{head}{pad}{rules}{}", facts.concat()),
            ];
            let render = |src: &str| -> Vec<String> {
                let c = reason_n3_terms(src, None).unwrap();
                let mut f: Vec<String> = c
                    .facts
                    .iter()
                    .map(|t| format!("{t:?}"))
                    .filter(|f| !f.contains("/unrelated"))
                    .collect();
                f.sort();
                f
            };
            let base = render(&docs[0]);
            if base.iter().any(|f| f.contains("__sk")) {
                labelled += 1;
            }
            for d in &docs[1..] {
                assert_eq!(render(d), base, "seed {seed}: reordering changed the closure");
            }
        }
        assert!(labelled > 80, "documents that minted a skolem: {labelled}");
    }

    #[test]
    fn skolem_statement_keys_and_proofs_are_reproducible() {
        // GH #6749: the identity keys (and so sparq-prov entity IRIs) and the proof steps
        // carry the skolem labels, so they inherit the labels' order (in)dependence.
        let render = |src: &str| {
            let mut dict = Dict::new();
            let run = reason_n3_proof_run(&mut dict, src).unwrap();
            let mut keys: Vec<String> = run
                .closure_keys
                .iter()
                .map(|k| k.join(" "))
                .filter(|k| !k.contains("/unrelated"))
                .collect();
            keys.sort();
            let mut steps: Vec<String> = run
                .steps
                .iter()
                .map(|st| format!("{} {:?} <= {:?}", st.rule, st.conclusion_key, st.premise_keys))
                .collect();
            steps.sort();
            (keys, steps)
        };
        let docs = skolem_order_variants(12);
        let base = render(&docs[0]);
        for d in &docs[1..] {
            let r = render(d);
            assert_eq!(r.0, base.0, "statement keys are order-independent");
            assert_eq!(r.1, base.1, "proof steps are order-independent");
        }
    }

    #[test]
    fn proof_recording_does_not_change_the_closure() {
        // Review of GH #6749: a variable substituted inside a concluded `{ … }` formula was
        // left out of the firing key, so both bindings below shared one (empty) key. Plain
        // runs kept the first binding to arrive and proof runs the least, so recording a
        // proof changed the derived formula and `why()` could miss a materialized fact.
        // Every variable the conclusion substitutes is now in the key: each binding fires.
        let run = |src: &str, mode: StepMode| {
            let cuts = Truncation::top_level();
            let parsed = bounded::parse_n3(src, "", &cuts).unwrap();
            let (facts, steps, _) =
                run_closure(parsed, None, None, &cuts, mode, NegationCycles::Reject, None)
                    .unwrap()
                    .top_level();
            let mut all: Vec<String> = facts.all.iter().map(|f| format!("{f:?}")).collect();
            all.sort();
            let derived: FxHashSet<String> =
                steps.iter().map(|(g, _, _)| format!("{g:?}")).collect();
            (all, derived)
        };
        let docs = [
            "@prefix : <http://ex/> .\n:b :p :v . :a :p :v .\n\
             { ?x :p :v } => { _:e :q { ?x :r :v } } .\n",
            "@prefix : <http://ex/> .\n:a :p :v . :b :p :v .\n\
             { ?x :p :v } => { _:e :q { ?x :r :v } } .\n",
            // Nested formula, list and quoted triple inside the formula.
            "@prefix : <http://ex/> .\n:b :p :w . :a :p :w . :c :p :w .\n\
             { ?x :p ?y } => { _:e :q { :g :h { ( ?x ) :r << ?y :s :t >> } } } .\n",
        ];
        for src in docs {
            let (plain, _) = run(src, StepMode::None);
            let (proved, derived) = run(src, StepMode::Full);
            assert_eq!(plain, proved, "proof recording changed the closure of {src}");
            let input = bounded::parse_n3(src, "", &Truncation::top_level()).unwrap();
            let n_in = input.facts.len();
            assert_eq!(derived.len() + n_in, proved.len(), "every derived fact has a step");
            let n_fired = proved.iter().filter(|f| f.contains("http://ex/q")).count();
            assert_eq!(n_fired, n_in, "one existential per binding of {src}");
        }
    }

    #[test]
    fn query_existential_labels_do_not_depend_on_traversal_order() {
        // GH #6749, the `--query` projection's own existentials (`__qsk…`).
        let q = "@prefix : <http://ex/> .\n{ ?x :p :v } => { ?x :ans _:a } .\n";
        let label_of = |data: &str| -> std::collections::BTreeMap<String, String> {
            reason_n3_query_terms(data, q)
                .unwrap()
                .into_iter()
                .filter_map(|[s, _, o]| match (s, o) {
                    (Term::Iri(s), Term::Blank(l)) => Some((s, l)),
                    _ => None,
                })
                .collect()
        };
        let docs = skolem_order_variants(16);
        let base = label_of(&docs[0]);
        assert_eq!(base.len(), 16);
        for d in &docs[1..] {
            assert_eq!(label_of(d), base, "same data, different order: same query labels");
        }
    }

    // ---- [OPUS-4.8] sq-qcnn.16: coverage gap tests for uncovered builtin paths ----

    /// `time:hours`, `time:minutes`, `time:seconds` — the H:M:S arm of `datetime_part`.
    /// The existing `time_components_and_unary_math` test only exercises year/month/day.
    #[test]
    fn time_hours_minutes_seconds() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            :e :when "2024-03-15T10:30:45"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
            { ?x :when ?d .
              ?d time:hours ?h .
              ?d time:minutes ?mi .
              ?d time:seconds ?s }
            => { ?x :h ?h ; :mi ?mi ; :s ?s } .
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        let e = id(&d, "http://ex/e");
        assert!(s.contains(&[e, id(&d, "http://ex/h"),  d.intern_lit("10", int, None)]), "time:hours = 10");
        assert!(s.contains(&[e, id(&d, "http://ex/mi"), d.intern_lit("30", int, None)]), "time:minutes = 30");
        assert!(s.contains(&[e, id(&d, "http://ex/s"),  d.intern_lit("45", int, None)]), "time:seconds = 45");
    }

    /// `time:dayOfWeek` and `time:inSeconds` (forward epoch encoding) — exercise the
    /// `DayOfWeek | InSeconds` arm of `datetime_part` and the `days_from_civil` helper.
    /// 1970-01-01 = day 0 (epoch), a Thursday (cwm: 4).
    #[test]
    fn time_day_of_week_and_in_seconds_forward() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            :e :when "1970-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
            { ?x :when ?d . ?d time:dayOfWeek ?dow . ?d time:inSeconds ?secs }
            => { ?x :dow ?dow ; :secs ?secs } .
        "#;
        let (mut d, s) = closure(src);
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        let e = id(&d, "http://ex/e");
        // 1970-01-01 is epoch second 0, and a Thursday = day-of-week 4 (cwm indexing).
        assert!(s.contains(&[e, id(&d, "http://ex/secs"), d.intern_lit("0", int, None)]),
            "1970-01-01T00:00:00Z = epoch 0");
        assert!(s.contains(&[e, id(&d, "http://ex/dow"), d.intern_lit("4", int, None)]),
            "1970-01-01 is Thursday (dayOfWeek=4 in cwm indexing)");
    }

    /// `time:inSeconds` **reverse** mode: an epoch integer → UTC dateTime string.
    /// Drives the `Func::InSeconds` arm inside `eval_functional`'s reverse-mode block.
    #[test]
    fn time_in_seconds_reverse() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            :seed :p :o .
            { ?dt time:inSeconds 0 } => { :r :dt ?dt } .
        "#;
        let (mut d, s) = closure(src);
        let xsd_str = "http://www.w3.org/2001/XMLSchema#string";
        let epoch = d.intern_lit("1970-01-01T00:00:00Z", xsd_str, None);
        assert!(s.contains(&[id(&d, "http://ex/r"), id(&d, "http://ex/dt"), epoch]),
            "reverse time:inSeconds 0 = 1970-01-01T00:00:00Z");
    }

    /// #3804 — `time:inSeconds` / `time:dayOfWeek` must DECLINE (bind nothing) on an
    /// impossible calendar date instead of silently rolling it over (2026-02-29 used
    /// to become 2026-03-01), matching XSD and `sparq_policy`'s `parse_instant`. A real
    /// leap day (2024-02-29) still binds.
    #[test]
    fn time_in_seconds_declines_impossible_calendar_dates() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :bad1 :when "2026-02-29T00:00:00Z"^^xsd:dateTime .
            :bad2 :when "2026-04-31T00:00:00Z"^^xsd:dateTime .
            :bad3 :when "2026-13-01T00:00:00Z"^^xsd:dateTime .
            :bad4 :when "2026-01-00T00:00:00Z"^^xsd:dateTime .
            :bad5 :when "1900-02-29T00:00:00Z"^^xsd:dateTime .
            :ok1 :when "2024-02-29T00:00:00Z"^^xsd:dateTime .
            :ok2 :when "2000-02-29T00:00:00Z"^^xsd:dateTime .
            { ?x :when ?d . ?d time:inSeconds ?secs } => { ?x :secs ?secs } .
            { ?x :when ?d . ?d time:dayOfWeek ?dow } => { ?x :dow ?dow } .
        "#;
        let (d, s) = closure(src);
        let secs = id(&d, "http://ex/secs");
        let dow = id(&d, "http://ex/dow");
        for bad in ["bad1", "bad2", "bad3", "bad4", "bad5"] {
            let e = id(&d, &format!("http://ex/{bad}"));
            assert!(
                !s.iter().any(|t| t[0] == e && (t[1] == secs || t[1] == dow)),
                "{bad}: an impossible calendar date must not bind time:inSeconds/dayOfWeek"
            );
        }
        for ok in ["ok1", "ok2"] {
            let e = id(&d, &format!("http://ex/{ok}"));
            assert!(
                s.iter().any(|t| t[0] == e && t[1] == secs),
                "{ok}: leap day must bind"
            );
            assert!(
                s.iter().any(|t| t[0] == e && t[1] == dow),
                "{ok}: leap day must bind"
            );
        }
    }

    /// A supplied-but-unparsable date field must decline, not fall back to the
    /// cwm default for an ABSENT component: `"2026-02-29Z"^^xsd:date` used to
    /// read its day `29Z` as a parse failure → day 1 (a valid Feb 1), and an
    /// overflowing day did the same. A date's timezone suffix is separated before
    /// the calendar fields are parsed, so valid zoned dates still bind correctly.
    #[test]
    fn time_builtins_decline_unparsable_supplied_date_fields() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :bad1 :when "2026-02-29Z"^^xsd:date .
            :bad2 :when "2026-02-9223372036854775808T00:00:00Z"^^xsd:dateTime .
            :bad3 :when "2026-02-29+05:00"^^xsd:date .
            :bad4 :when "2026-0x-01T00:00:00Z"^^xsd:dateTime .
            :bad5 :when "2026-03-01Tab:00:00Z"^^xsd:dateTime .
            :bad6 :when "9223372036854775807-01-01T00:00:00Z"^^xsd:dateTime .
            :ok1 :when "2026-03-15Z"^^xsd:date .
            :ok2 :when "2026-03-15-05:00"^^xsd:date .
            :ok3 :when "2026-03-15"^^xsd:date .
            :ok4 :when "2026"^^xsd:gYear .
            { ?x :when ?d . ?d time:inSeconds ?secs } => { ?x :secs ?secs } .
            { ?x :when ?d . ?d time:dayOfWeek ?dow } => { ?x :dow ?dow } .
        "#;
        let (mut d, s) = closure(src);
        let secs = id(&d, "http://ex/secs");
        let dow = id(&d, "http://ex/dow");
        for bad in ["bad1", "bad2", "bad3", "bad4", "bad5", "bad6"] {
            let e = id(&d, &format!("http://ex/{bad}"));
            assert!(
                !s.iter().any(|t| t[0] == e && (t[1] == secs || t[1] == dow)),
                "{bad}: an unparsable supplied date field must not bind time builtins"
            );
        }
        let int = "http://www.w3.org/2001/XMLSchema#integer";
        for (ok, want) in [
            ("ok1", "1773532800"), // 2026-03-15T00:00:00Z
            ("ok3", "1773532800"),
            ("ok2", "1773550800"), // midnight at -05:00 is 05:00Z
            ("ok4", "1767225600"), // bare year: ABSENT month/day default to 01-01
        ] {
            let e = id(&d, &format!("http://ex/{ok}"));
            let lit = d.intern_lit(want, int, None);
            assert!(s.contains(&[e, secs, lit]), "{ok}: time:inSeconds must be {want}");
        }
        for ok in ["ok1", "ok2", "ok3"] {
            let e = id(&d, &format!("http://ex/{ok}"));
            assert!(s.iter().any(|t| t[0] == e && t[1] == dow), "{ok}: must bind dayOfWeek");
        }
    }

    /// `time:timeZone` — extracts the explicit ±hh:mm timezone offset from a dateTime.
    /// Drives the `Func::TimeZone` branch of `eval_functional`.
    #[test]
    fn time_timezone_explicit_offset() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix time: <http://www.w3.org/2000/10/swap/time#> .
            :e :when "2024-03-15T10:30:45+05:30"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
            { ?x :when ?d . ?d time:timeZone ?tz } => { ?x :tz ?tz } .
        "#;
        let (mut d, s) = closure(src);
        let xsd_str = "http://www.w3.org/2001/XMLSchema#string";
        let tz = d.intern_lit("+05:30", xsd_str, None);
        let e = id(&d, "http://ex/e");
        assert!(s.contains(&[e, id(&d, "http://ex/tz"), tz]),
            "time:timeZone = +05:30 from explicit offset");
    }

    /// `log:langlit` — constructs a language-tagged literal from (lexical-form, lang-tag).
    /// Drives the `Func::Langlit` branch of `eval_functional`.
    #[test]
    fn log_langlit_construct() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix log: <http://www.w3.org/2000/10/swap/log#> .
            :seed :p :o .
            { ("Hola" "es") log:langlit ?lit } => { :r :greeting ?lit } .
        "#;
        let (mut d, s) = closure(src);
        let lang_string = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
        let greeting = d.intern_lit("Hola", lang_string, Some("es"));
        let r = id(&d, "http://ex/r");
        assert!(s.contains(&[r, id(&d, "http://ex/greeting"), greeting]),
            "log:langlit ( \"Hola\" \"es\" ) = \"Hola\"@es");
    }

    /// `string:encodeForURI` (cwm variant, keeps #'()~ but encodes /) and
    /// `string:encodeForFragID` (keeps / but encodes #'()~). Both drive the
    /// `EncodeForUriCwm | EncodeForFragId` branch of `eval_functional`.
    #[test]
    fn string_encode_for_uri_cwm_and_fragid() {
        let src = r#"
            @prefix : <http://ex/> .
            @prefix string: <http://www.w3.org/2000/10/swap/string#> .
            :seed :p :o .
            { "hello/world#test" string:encodeForURI ?cwm } => { :r :cwm ?cwm } .
            { "hello/world#test" string:encodeForFragID ?frag } => { :r :frag ?frag } .
        "#;
        let (mut d, s) = closure(src);
        let xsd_str = "http://www.w3.org/2001/XMLSchema#string";
        let r = id(&d, "http://ex/r");
        // cwm keeps #'()~ but encodes /; so "hello/world#test" → "hello%2Fworld#test"
        let cwm_enc = d.intern_lit("hello%2Fworld#test", xsd_str, None);
        assert!(s.contains(&[r, id(&d, "http://ex/cwm"), cwm_enc]),
            "string:encodeForURI (cwm) encodes / but keeps #");
        // fragID keeps / but encodes #; so "hello/world#test" → "hello/world%23test"
        let frag_enc = d.intern_lit("hello/world%23test", xsd_str, None);
        assert!(s.contains(&[r, id(&d, "http://ex/frag"), frag_enc]),
            "string:encodeForFragID keeps / but encodes #");
    }
}

/// [OPUS-4.8] sq-pbz04.5.1 — DIRECT differential over the seam-2 tower adoption: the
/// current (substrate-`Dec`-backed) exact-arithmetic core vs a verbatim re-derivation of
/// the OLD private-`NumVal` semantics, plus pinned EYE-edge outputs. The two must agree
/// BYTE-FOR-BYTE (`Term` equality — lexical + datatype). Covers the arithmetic matrix the
/// bead names: `> i64::MAX` integers (the i128↔i64 wrinkle), exact-decimal add/sub/mul
/// (`0.1 + 0.2` = `0.3`), INF/NaN, and the `('2.7' '2') math:difference = 0.7` exactness
/// case. Each assertion pins an EXACT value so a mutation of the arithmetic / rendering /
/// branch logic goes red.
#[cfg(test)]
mod substrate_seam_differential {
    /// The value of [`eval_exact`], settled into a throwaway sink.
    fn exact_value(f: Func, args: &[Term]) -> Option<Term> {
        super::bounded::settle(&std::cell::Cell::new(false), eval_exact(f, args)).map(super::numval_term)
    }

    /// Whether [`eval_exact`] marks a cut.
    fn exact_cut(f: Func, args: &[Term]) -> bool {
        let sink = std::cell::Cell::new(false);
        let _ = super::bounded::settle(&sink, eval_exact(f, args));
        sink.get()
    }

    #[test]
    fn overflow_is_a_cut_and_a_representable_result_is_not() {
        let min = i128::MIN.to_string();
        let max = i128::MAX.to_string();
        // i128::MIN % -1 is exactly 0: computed, no cut.
        assert_eq!(
            exact_value(Func::Remainder, &[plain(&min), plain("-1")]),
            Some(lit("0", XSD_INT))
        );
        assert!(!exact_cut(Func::Remainder, &[plain(&min), plain("-1")]));
        // Results past i128 are cuts.
        for (f, args) in [
            (Func::Sum, vec![plain(&max), plain("1")]),
            (Func::Difference, vec![plain(&min), plain("1")]),
            (Func::Product, vec![plain(&max), plain("2")]),
            (Func::Quotient, vec![plain(&min), plain("-1")]),
            (Func::IntegerQuotient, vec![plain(&min), plain("-1")]),
            (Func::Negation, vec![plain(&min)]),
            (Func::AbsoluteValue, vec![plain(&min)]),
            (Func::Exponentiation, vec![plain("2"), plain("200")]),
            (Func::Sum, vec![plain("1"), plain(&format!("{max}0"))]),
        ] {
            assert!(exact_cut(f, &args), "{:?} {:?} must be a cut", f, args);
        }
        // A non-terminating quotient is EYE's double result, not a cut.
        assert!(!exact_cut(Func::Quotient, &[plain("1"), plain("3")]));
    }

    use super::*;

    const XSD_INT: &str = "http://www.w3.org/2001/XMLSchema#integer";
    const XSD_DEC: &str = "http://www.w3.org/2001/XMLSchema#decimal";
    const XSD_DBL: &str = "http://www.w3.org/2001/XMLSchema#double";

    fn lit(v: &str, dt: &str) -> Term {
        Term::Lit(v.to_string(), dt.into(), None)
    }
    fn plain(v: &str) -> Term {
        // A plain (un-typed) literal — the chainer coerces it by LEXICAL SHAPE via `numval`.
        Term::Lit(v.to_string(), XSD_INT.into(), None)
    }

    // --- The OLD private-`NumVal` exact core, re-derived VERBATIM as the differential
    // oracle (the pre-adoption code the seam replaced). It must produce the identical
    // `(mant, scale)` the current substrate-`Dec`-backed core does for the delegated ops
    // (Sum/Product/Difference/Max/Min/Negation/AbsoluteValue). ---

    #[derive(Clone, Copy)]
    enum OldNum {
        Int(i128),
        Dec(i128, u32),
        // The old tower's `F64` tier: `eval_exact` returns `None` on ANY `F64` input (the
        // exact core is integer/decimal-only), so the payload is never consulted — a unit
        // marker is enough for the oracle and avoids a dead-field lint. [OPUS-4.8]
        F64,
    }
    fn old_parse(t: &Term) -> Option<OldNum> {
        match numval(t)? {
            NumVal::Int(i) => Some(OldNum::Int(i)),
            NumVal::Dec(m, s) => Some(OldNum::Dec(m, s)),
            NumVal::F64(_) => Some(OldNum::F64),
        }
    }
    fn old_aligned(a: OldNum, b: OldNum) -> Option<(i128, i128, u32)> {
        let part = |v: OldNum| match v {
            OldNum::Int(i) => Some((i, 0u32)),
            OldNum::Dec(m, s) => Some((m, s)),
            OldNum::F64 => None,
        };
        let ((ma, sa), (mb, sb)) = (part(a)?, part(b)?);
        let s = sa.max(sb);
        let up = |m: i128, from: u32| -> Option<i128> { m.checked_mul(10i128.checked_pow(s - from)?) };
        Some((up(ma, sa)?, up(mb, sb)?, s))
    }
    /// The pre-adoption `eval_exact` for the DELEGATED arithmetic ops (verbatim i128 algorithm).
    fn old_eval_exact(f: Func, args: &[Term]) -> Option<Term> {
        let vals: Vec<OldNum> = args.iter().map(old_parse).collect::<Option<_>>()?;
        if vals.iter().any(|v| matches!(v, OldNum::F64)) {
            return None;
        }
        let any_dec = vals.iter().any(|v| matches!(v, OldNum::Dec(_, _)));
        let renorm = |m: i128, s: u32| if any_dec { NumVal::Dec(m, s) } else { NumVal::Int(m) };
        let out = match f {
            Func::Sum => {
                let mut acc = OldNum::Int(0);
                for &v in &vals {
                    let (a, b, s) = old_aligned(acc, v)?;
                    acc = OldNum::Dec(a.checked_add(b)?, s);
                }
                let OldNum::Dec(m, s) = acc else { return None };
                renorm(m, s)
            }
            Func::Product => {
                let mut acc = OldNum::Int(1);
                for &v in &vals {
                    let (ma, sa) = match acc {
                        OldNum::Int(i) => (i, 0),
                        OldNum::Dec(m, s) => (m, s),
                        OldNum::F64 => return None,
                    };
                    let (mb, sb) = match v {
                        OldNum::Int(i) => (i, 0),
                        OldNum::Dec(m, s) => (m, s),
                        OldNum::F64 => return None,
                    };
                    acc = OldNum::Dec(ma.checked_mul(mb)?, sa.checked_add(sb)?);
                }
                let OldNum::Dec(m, s) = acc else { return None };
                renorm(m, s)
            }
            Func::Difference => {
                if vals.len() != 2 {
                    return None;
                }
                let (a, b, s) = old_aligned(vals[0], vals[1])?;
                renorm(a.checked_sub(b)?, s)
            }
            Func::Max | Func::Min => {
                let mut best = vals[0];
                for &v in &vals[1..] {
                    let (a, b, _) = old_aligned(best, v)?;
                    let take = if matches!(f, Func::Max) { b > a } else { b < a };
                    if take {
                        best = v;
                    }
                }
                match best {
                    OldNum::Int(i) => NumVal::Int(i),
                    OldNum::Dec(m, s) => NumVal::Dec(m, s),
                    OldNum::F64 => return None,
                }
            }
            Func::Negation => match vals[0] {
                OldNum::Int(i) => NumVal::Int(i.checked_neg()?),
                OldNum::Dec(m, s) => NumVal::Dec(m.checked_neg()?, s),
                OldNum::F64 => return None,
            },
            Func::AbsoluteValue => match vals[0] {
                OldNum::Int(i) => NumVal::Int(i.checked_abs()?),
                OldNum::Dec(m, s) => NumVal::Dec(m.checked_abs()?, s),
                OldNum::F64 => return None,
            },
            _ => return None,
        };
        Some(numval_term(out))
    }

    /// The differential invariant: for the DELEGATED ops the substrate-backed `eval_exact`
    /// equals the old-semantics oracle byte-for-byte.
    fn assert_diff(f: Func, args: &[Term]) {
        assert_eq!(
            exact_value(f, args),
            old_eval_exact(f, args),
            "substrate-backed eval_exact diverged from the old NumVal semantics for {:?} on {:?}",
            f as u8,
            args
        );
    }

    #[test]
    fn diff_sum_difference_product_over_matrix() {
        // Integer, decimal, mixed, multi-arg — the value+scale-preserving delegated ops.
        let cases: &[(Func, Vec<Term>)] = &[
            (Func::Sum, vec![plain("2"), plain("3")]),
            (Func::Sum, vec![lit("0.1", XSD_DEC), lit("0.2", XSD_DEC)]),
            (Func::Sum, vec![plain("1"), lit("0.20", XSD_DEC)]),
            (Func::Sum, vec![plain("1"), plain("2"), plain("3"), lit("0.5", XSD_DEC)]),
            (Func::Difference, vec![lit("2.7", XSD_DEC), plain("2")]),
            (Func::Difference, vec![plain("10"), plain("3")]),
            (Func::Product, vec![lit("2.7", XSD_DEC), lit("2.7", XSD_DEC)]),
            (Func::Product, vec![plain("6"), plain("7")]),
            (Func::Product, vec![lit("0.1", XSD_DEC), lit("0.2", XSD_DEC), plain("2")]),
            (Func::Max, vec![plain("3"), lit("2.9", XSD_DEC), plain("5")]),
            (Func::Min, vec![lit("2.7", XSD_DEC), plain("2"), lit("2.71", XSD_DEC)]),
            (Func::Negation, vec![lit("3.50", XSD_DEC)]),
            (Func::AbsoluteValue, vec![lit("-3.50", XSD_DEC)]),
        ];
        for (f, args) in cases {
            assert_diff(*f, args);
        }
    }

    #[test]
    fn diff_exact_decimal_add_sub_mul_pinned() {
        // 0.1 + 0.2 is EXACTLY 0.3 (the f64 path gets 0.30000000000000004).
        assert_eq!(
            exact_value(Func::Sum, &[lit("0.1", XSD_DEC), lit("0.2", XSD_DEC)]),
            Some(lit("0.3", XSD_DEC))
        );
        // ('2.7' '2') math:difference = 0.7 EXACTLY (f64 gives 0.7000000000000002).
        assert_eq!(
            exact_value(Func::Difference, &[lit("2.7", XSD_DEC), plain("2")]),
            Some(lit("0.7", XSD_DEC))
        );
        // 2.7 * 2.7 = 7.29 exactly (scale 1 * scale 1 → scale 2).
        assert_eq!(
            exact_value(Func::Product, &[lit("2.7", XSD_DEC), lit("2.7", XSD_DEC)]),
            Some(lit("7.29", XSD_DEC))
        );
        // A trailing-zero scale is normalised by numval_term/dec_norm: 1 + 0.20 → "1.2".
        assert_eq!(
            exact_value(Func::Sum, &[plain("1"), lit("0.20", XSD_DEC)]),
            Some(lit("1.2", XSD_DEC))
        );
    }

    #[test]
    fn diff_over_i64_max_integers_i128_wrinkle() {
        // The i128↔i64 wrinkle: chainer Int is i128, substrate Num::Int is i64, so an
        // out-of-i64 integer is carried as substrate Dec { mant, scale: 0 } (EXACT). The
        // sum stays an xsd:integer and is EXACT (no f64 collapse).
        let a = (i64::MAX as i128) + 1; // 9223372036854775808, beyond i64
        let b: i128 = 1000;
        let sum = a + b;
        assert_eq!(
            exact_value(Func::Sum, &[plain(&a.to_string()), plain(&b.to_string())]),
            Some(lit(&sum.to_string(), XSD_INT)),
            "sum of a > i64::MAX integer stays an exact xsd:integer via the substrate Dec carrier"
        );
        // Product of two large integers, still exact within i128.
        let big = 3_037_000_500i128; // ~sqrt(i128::MAX)/... well within i128 when squared? no — pick safe
        let sq = big.checked_mul(big).unwrap();
        assert_eq!(
            exact_value(
                Func::Product,
                &[plain(&big.to_string()), plain(&big.to_string())]
            ),
            Some(lit(&sq.to_string(), XSD_INT))
        );
        // Difference crossing the i64 boundary.
        let hi = (i64::MAX as i128) + 500;
        assert_eq!(
            exact_value(Func::Difference, &[plain(&hi.to_string()), plain("500")]),
            Some(lit(&(i64::MAX).to_string(), XSD_INT))
        );
        // All three delegated ops match the old oracle on the >i64 matrix.
        assert_diff(Func::Sum, &[plain(&a.to_string()), plain(&b.to_string())]);
        assert_diff(Func::Product, &[plain(&big.to_string()), plain(&big.to_string())]);
        assert_diff(Func::Difference, &[plain(&hi.to_string()), plain("500")]);
    }

    #[test]
    fn diff_inf_nan_stay_on_f64_fallback() {
        // INF / NaN have no exact tier: eval_exact returns None (→ the f64 fallback path),
        // identically in both the substrate-backed and old cores.
        for special in ["INF", "-INF", "NaN"] {
            let args = [lit(special, XSD_DBL), plain("2")];
            assert_eq!(
                exact_value(Func::Sum, &args),
                None,
                "{} has no exact tier",
                special
            );
            assert_eq!(old_eval_exact(Func::Sum, &args), None);
        }
        // numval classifies the specials as F64 (the lexical-shape coercion edge).
        assert!(matches!(numval(&lit("INF", XSD_DBL)), Some(NumVal::F64(f)) if f == f64::INFINITY));
        assert!(matches!(numval(&lit("-INF", XSD_DBL)), Some(NumVal::F64(f)) if f == f64::NEG_INFINITY));
        assert!(matches!(numval(&lit("NaN", XSD_DBL)), Some(NumVal::F64(f)) if f.is_nan()));
    }

    #[test]
    fn diff_kept_eye_ops_unchanged() {
        // The EYE-specific ops that KEEP their algorithm (quotient's scale-34 / type rule,
        // remainder's divisor-sign, integer-quotient's floor) are pinned to their EYE output
        // so the refactor cannot have perturbed them.
        // integer / integer exact → xsd:integer (NOT a "N.0" decimal — the seam declines
        // substrate Dec::checked_div here, which would always yield a decimal).
        assert_eq!(
            exact_value(Func::Quotient, &[plain("6"), plain("2")]),
            Some(lit("3", XSD_INT))
        );
        // exact terminating quotient → decimal.
        assert_eq!(
            exact_value(Func::Quotient, &[plain("1"), plain("4")]),
            Some(lit("0.25", XSD_DEC))
        );
        // non-terminating → None (f64 fallback), NOT a rounded decimal.
        assert_eq!(exact_value(Func::Quotient, &[plain("1"), plain("3")]), None);
        // remainder: divisor-sign (Python %): -2 mod 4 = 2, 2 mod -4 = -2.
        assert_eq!(
            exact_value(Func::Remainder, &[plain("-2"), plain("4")]),
            Some(lit("2", XSD_INT))
        );
        assert_eq!(
            exact_value(Func::Remainder, &[plain("2"), plain("-4")]),
            Some(lit("-2", XSD_INT))
        );
        // integerQuotient: floor division.
        assert_eq!(
            exact_value(Func::IntegerQuotient, &[plain("-7"), plain("2")]),
            Some(lit("-4", XSD_INT))
        );
        // floor/ceiling collapse a decimal to an xsd:integer; rounded keeps the "N.0" decimal.
        assert_eq!(
            exact_value(Func::Floor, &[lit("2.7", XSD_DEC)]),
            Some(lit("2", XSD_INT))
        );
        assert_eq!(
            exact_value(Func::Ceiling, &[lit("2.1", XSD_DEC)]),
            Some(lit("3", XSD_INT))
        );
        assert_eq!(
            exact_value(Func::Rounded, &[lit("2.5", XSD_DEC)]),
            Some(lit("3.0", XSD_DEC))
        );
    }

    #[test]
    fn diff_negation_abs_tier_preserving() {
        // Negation / abs preserve the tier and scale (Dec stays Dec with its scale).
        assert_eq!(
            exact_value(Func::Negation, &[plain("5")]),
            Some(lit("-5", XSD_INT))
        );
        assert_eq!(
            exact_value(Func::Negation, &[lit("3.50", XSD_DEC)]),
            Some(lit("-3.5", XSD_DEC))
        );
        assert_eq!(
            exact_value(Func::AbsoluteValue, &[lit("-3.50", XSD_DEC)]),
            Some(lit("3.5", XSD_DEC))
        );
        // A > i64 integer negates exactly (i128 checked_neg on the substrate Dec carrier).
        let big = (i64::MAX as i128) + 7;
        assert_eq!(
            exact_value(Func::Negation, &[plain(&big.to_string())]),
            Some(lit(&(-big).to_string(), XSD_INT))
        );
    }
}

#[cfg(test)]
mod runtime_docs_table {
    /// A run that parses more distinct documents at run time than its table may hold fails
    /// with the runtime-document error and records it as a cut; with room it closes.
    #[test]
    fn a_run_past_the_runtime_document_table_fails_closed() {
        let src = "@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                   <http://ex/a> <http://ex/t> \"_:x <http://ex/p> 1 .\" .\n\
                   <http://ex/b> <http://ex/t> \"_:x <http://ex/p> 2 .\" .\n\
                   { ?d <http://ex/t> ?t . ?t log:parsedAsN3 ?f . \
                     ?f log:includes { ?s <http://ex/p> ?n } } => { ?d <http://ex/n> ?n } .";
        let run = |room: usize| {
            let _room = super::bounded::RuntimeDocsOverride::set(room);
            let limits = super::ClosureLimits::default();
            super::reason_n3_terms_with_limits(src, None, None, Default::default(), limits)
        };
        assert_eq!(run(2).expect("closes").derived.len(), 2);
        let Err(e) = run(1) else { panic!("a second document was taken by a table of one") };
        assert!(e.contains("runtime-document limit exceeded"), "{e}");
    }

    /// Standardizing a runtime document's blanks apart lengthens each label, and that
    /// growth is charged before any label is rewritten: a document that fits
    /// `max_term_bytes` as parsed but not once prefixed is refused, and one whose
    /// standardized formula is exactly the limit is kept.
    #[test]
    fn the_growth_of_standardized_blank_labels_is_charged_before_the_rewrite() {
        let text: String = (0..64).map(|i| format!("_:a{i} <http://ex/p> _:b{i} . ")).collect();
        let src = format!(
            "@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             <http://ex/a> <http://ex/t> \"{text}\" .\n\
             {{ <http://ex/a> <http://ex/t> ?t . ?t log:parsedAsN3 ?f }} => \
             {{ <http://ex/a> <http://ex/out> ?f }} ."
        );
        let run = |max_term_bytes: usize| {
            let limits = super::ClosureLimits { max_term_bytes, ..Default::default() };
            super::reason_n3_terms_with_limits(&src, None, None, Default::default(), limits)
        };
        let closure = run(super::ClosureLimits::default().max_term_bytes).expect("closes");
        let [d] = closure.derived.as_slice() else { panic!("{:?}", closure.derived) };
        let super::Term::Formula(ts) = &d[2] else { panic!("{d:?}") };
        let standardized = super::bounded::term_bytes(&d[2]);
        let labels: Vec<&str> = ts
            .iter()
            .flatten()
            .filter_map(|t| match t {
                super::Term::Blank(l) => Some(l.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 128);
        let prefix = labels[0].len() - "a0".len();
        assert!(labels[0].starts_with("__rp") && labels[0].ends_with("_a0"), "{}", labels[0]);
        let parsed = standardized - labels.len() * prefix;
        // Fits as parsed, not once standardized: refused, naming the builtin.
        let Err(e) = run(standardized - 1) else { panic!("kept a formula past the limit") };
        assert!(e.contains("max_term_bytes") && e.contains("ParsedAsN3"), "{e}");
        assert!(parsed < standardized);
        // Exactly the standardized size: kept, the same formula.
        let at = run(standardized).expect("a formula at the limit is kept");
        assert_eq!(at.derived, closure.derived);
    }
}

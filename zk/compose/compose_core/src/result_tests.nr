//! Whole statements for the three result relations: `result_check`, `result_check_m5` and
//! `result_public_check`. Each repeats the checks of the other two, so each case below runs
//! against all of them. The cases are `unconstrained`, which keeps them fast; the proofs in
//! `crates/sparq-zk-compose/src/result.rs` run the same relations as circuits.
//!
//! The case: two issuers signed one graph each. `workplace` holds the facts of three
//! workers and is full, `places` holds three facts. The query asks for workers between two
//! ages and the city of their employer:
//! `?worker worksFor ?employer . ?worker age ?age . ?employer city ?city`.

use crate::blake3_literal::integer_literal_hs;
use crate::hashes::{
    commit_fold, h2, h3, h4, h5, TYPE_CODE_BLANK_NODE, TYPE_CODE_IRI, TYPE_CODE_LITERAL,
};
use crate::issuer::{BJJ_GX, BJJ_GY, Point, scalar_mul};
use crate::result::{N, P, POLICY_DEPTH, R, result_check, V};
use crate::result_m5::{result_check_m5, SCHEME_STRING_CANONICAL_V1};
use crate::result_public::result_public_check;
use poseidon::poseidon2::Poseidon2;

global K: u32 = 2; // credentials
global F: u32 = 2; // filters
global SD: u32 = 10; // depth of the status list

// The hash domains and the group order once more, so that a change in the relation shows.
global SIGNATURE: Field = 0x5a4b5349475f4331;
global STATUS_REFERENCE: Field = 0x5a4b5349475f5352;
global WITHOUT_METHOD: Field = 0x5a4b5349475f4333;
global WITH_METHOD: Field = 0x5a4b5349475f4d35;
global ACCEPTED_STATUS: Field = 0x5a4b5349475f414c;
global GROUP_ORDER: Field =
    2736030358979909402780800718157159386076813972158567259200215660948447373041;

// Operators: smaller, larger or equal.
global LT: u32 = 0;
global GE: u32 = 3;

// Variables, counted from 1 in patterns and from 0 in rows.
global WORKER: u32 = 1;
global EMPLOYER: u32 = 2;
global CITY: u32 = 4;
global AGE: u32 = 6; // the last one that fits

/// One of the three relations: what an issuer signs, and the check itself.
trait Relation {
    fn message(root: Field, salt: Field, reference: Field) -> Field;
    fn check(case: Case, keys: [[Field; 2]; K], signatures: [[Field; 5]; K]);
}

struct V1 {}

impl Relation for V1 {
    fn message(root: Field, salt: Field, reference: Field) -> Field {
        h4(WITHOUT_METHOD, root, salt, reference)
    }

    fn check(case: Case, keys: [[Field; 2]; K], signatures: [[Field; 5]; K]) {
        result_check::<u64, K, F, SD, 8, 1>(
            case.version_offset + 1,
            case.accepted_root,
            keys,
            case.pattern_count,
            case.pattern_vars,
            case.pattern_constants,
            case.projection,
            case.result_count,
            case.results,
            case.filter_count,
            case.filter_vars,
            case.filter_ops,
            case.filter_bounds,
            case.counts,
            case.salts,
            case.enc,
            case.status_lists,
            case.status_versions,
            case.status_indices,
            case.status_roots,
            case.status_siblings,
            case.policy_indices,
            case.policy_siblings,
            signatures,
            case.selected_graphs,
            case.selected_leaves,
            case.values,
            case.selected_types,
            case.selected_hashes,
            case.filter_values,
        );
    }
}

struct M5 {}

impl Relation for M5 {
    fn message(root: Field, salt: Field, reference: Field) -> Field {
        h5(
            WITH_METHOD,
            root,
            salt,
            reference,
            SCHEME_STRING_CANONICAL_V1,
        )
    }

    fn check(case: Case, keys: [[Field; 2]; K], signatures: [[Field; 5]; K]) {
        result_check_m5::<u64, K, F, SD, 64, 1>(
            case.version_offset + 1,
            case.accepted_root,
            keys,
            case.pattern_count,
            case.pattern_vars,
            case.pattern_constants,
            case.projection,
            case.result_count,
            case.results,
            case.filter_count,
            case.filter_vars,
            case.filter_ops,
            case.filter_bounds,
            case.counts,
            case.salts,
            case.enc,
            case.status_lists,
            case.status_versions,
            case.status_indices,
            case.status_roots,
            case.status_siblings,
            case.policy_indices,
            case.policy_siblings,
            signatures,
            case.selected_graphs,
            case.selected_leaves,
            case.values,
            case.selected_types,
            case.selected_hashes,
            case.filter_values,
        );
    }
}

/// The first pattern is public, and there are no filters.
struct PublicPattern {}

impl Relation for PublicPattern {
    fn message(root: Field, salt: Field, reference: Field) -> Field {
        h4(WITHOUT_METHOD, root, salt, reference)
    }

    fn check(case: Case, keys: [[Field; 2]; K], signatures: [[Field; 5]; K]) {
        result_public_check::<K>(
            case.version_offset + 4,
            case.accepted_root,
            keys,
            case.pattern_count,
            case.pattern_vars,
            case.pattern_constants,
            case.projection,
            case.result_count,
            case.results,
            if case.filter_count == F {
                0
            } else {
                case.filter_count
            },
            case.public_triples,
            case.counts,
            case.salts,
            case.enc,
            case.status_lists,
            case.status_versions,
            case.status_indices,
            case.status_roots,
            case.status_siblings,
            case.policy_indices,
            case.policy_siblings,
            signatures,
            case.selected_graphs,
            case.selected_leaves,
            case.values,
            case.selected_types,
            case.selected_hashes,
        );
    }
}

struct Term {
    kind: u32,
    hash: Field,
}

impl Term {
    fn encoded(self) -> Field {
        h2(self.kind as Field, self.hash)
    }
}

fn iri(number: Field) -> Term {
    Term { kind: TYPE_CODE_IRI as u32, hash: 0x1000 + number }
}

fn integer(value: u64) -> Term {
    Term { kind: TYPE_CODE_LITERAL as u32, hash: integer_literal_hs(value, false) }
}

fn fact(s: Term, p: Term, o: Term) -> [Field; 3] {
    [s.encoded(), p.encoded(), o.encoded()]
}

fn works_for() -> Term {
    iri(1)
}

fn has_age() -> Term {
    iri(2)
}

fn city() -> Term {
    iri(3)
}

fn worker(i: u32) -> Term {
    iri(10 + i as Field)
}

fn employer(i: u32) -> Term {
    iri(20 + i as Field)
}

struct Case {
    version_offset: Field,
    accepted_root: Field,
    secrets: [Field; K],
    pattern_count: u32,
    pattern_vars: [[u32; 3]; P],
    pattern_constants: [[Field; 3]; P],
    projection: [bool; V],
    result_count: u32,
    results: [[Field; V]; R],
    filter_count: u32,
    filter_vars: [u32; F],
    filter_ops: [u32; F],
    filter_bounds: [u64; F],
    public_triples: [[Field; 3]; R],
    counts: [u32; K],
    salts: [Field; K],
    enc: [[[Field; 3]; N]; K],
    status_lists: [Field; K],
    status_versions: [u64; K],
    status_indices: [Field; K],
    status_roots: [Field; K],
    status_siblings: [[Field; SD]; K],
    policy_indices: [Field; K],
    policy_siblings: [[Field; POLICY_DEPTH]; K],
    selected_graphs: [[u32; P]; R],
    selected_leaves: [[u32; P]; R],
    values: [[Field; V]; R],
    selected_types: [[[u32; 3]; P]; R],
    selected_hashes: [[[Field; 3]; P]; R],
    filter_values: [[u64; F]; R],
}

/// The root of a Merkle path; the direction at each level is a bit of `index`.
unconstrained fn fold<let D: u32>(leaf: Field, index: Field, siblings: [Field; D]) -> Field {
    let right: [bool; D] = index.to_le_bits();
    let mut node = leaf;
    for d in 0..D {
        node = if right[d] {
            h2(siblings[d], node)
        } else {
            h2(node, siblings[d])
        };
    }
    node
}

/// A Schnorr signature with a known, small nonce: `s = nonce + e * secret` in the group order.
unconstrained fn sign(secret: Field, message: Field) -> [Field; 5] {
    let g = Point { x: BJJ_GX, y: BJJ_GY };
    let nonce = 5;
    let r = scalar_mul(nonce, g);
    let key = scalar_mul(secret, g);
    let mut e = Poseidon2::hash([SIGNATURE, r.x, r.y, key.x, key.y, message], 6);
    let mut quotient = 0;
    while !e.lt(GROUP_ORDER) {
        e -= GROUP_ORDER;
        quotient += 1;
    }
    let mut s = nonce + e * secret;
    while !s.lt(GROUP_ORDER) {
        s -= GROUP_ORDER;
    }
    [r.x, r.y, s, e, quotient]
}

impl Case {
    unconstrained fn honest() -> Self {
        // Workers 0 to 2 are 17, 30 and 64 years old and work for employers 0, 1 and 1.
        let ages: [u64; 3] = [17, 30, 64];
        let employers: [u32; 3] = [0, 1, 1];
        let mut enc = [[[0; 3]; N]; K];
        for i in 0..3 {
            enc[0][2 * i] = fact(worker(i), works_for(), employer(employers[i]));
            enc[0][2 * i + 1] = fact(worker(i), has_age(), integer(ages[i]));
        }
        // Facts that no pattern matches fill the graph; the last place is used.
        for i in 6..N {
            enc[0][i] = fact(worker(i), iri(4), iri(5));
        }
        let last = enc[0][5];
        enc[0][5] = enc[0][N - 1];
        enc[0][N - 1] = last;
        for i in 0..2 {
            enc[1][i] = fact(employer(i), city(), iri(30 + i as Field));
        }
        enc[1][2] = fact(
            employer(1),
            city(),
            Term { kind: TYPE_CODE_BLANK_NODE as u32, hash: 7 },
        );

        let mut case = Self {
            version_offset: 0,
            accepted_root: 0,
            secrets: [1, 2],
            pattern_count: 3,
            pattern_vars: [[WORKER, 0, EMPLOYER], [WORKER, 0, AGE], [EMPLOYER, 0, CITY]],
            pattern_constants: [
                [0, works_for().encoded(), 0],
                [0, has_age().encoded(), 0],
                [0, city().encoded(), 0],
            ],
            projection: [true, false, false, true, false, false],
            result_count: 2,
            results: [[0; V]; R],
            filter_count: 2,
            filter_vars: [AGE, AGE],
            filter_ops: [GE, LT],
            filter_bounds: [18, 65],
            public_triples: [[0; 3]; R],
            counts: [N, 3],
            salts: [101, 102],
            enc,
            status_lists: [201, 202],
            status_versions: [3, 4],
            status_indices: [5, 1023],
            status_roots: [0; K],
            status_siblings: [[0; SD]; K],
            policy_indices: [4, 5],
            policy_siblings: [[0; POLICY_DEPTH]; K],
            selected_graphs: [[0; P]; R],
            selected_leaves: [[0; P]; R],
            values: [[0; V]; R],
            selected_types: [[[0; 3]; P]; R],
            selected_hashes: [[[0; 3]; P]; R],
            filter_values: [[0; F]; R],
        };
        // Row 0 is worker 1, row 1 is worker 2; both work for employer 1.
        let age_leaves: [u32; 2] = [3, N - 1];
        for r in 0..2 {
            let w = r + 1;
            let terms = [
                [worker(w), works_for(), employer(1)],
                [worker(w), has_age(), integer(ages[w])],
                [employer(1), city(), iri(31)],
            ];
            case.selected_graphs[r] = [0, 0, 1];
            case.selected_leaves[r] = [2 * w, age_leaves[r], 1];
            for p in 0..P {
                for s in 0..3 {
                    case.selected_types[r][p][s] = terms[p][s].kind;
                    case.selected_hashes[r][p][s] = terms[p][s].hash;
                }
            }
            case.values[r][0] = worker(w).encoded();
            case.values[r][1] = employer(1).encoded();
            case.values[r][3] = iri(31).encoded();
            case.values[r][5] = integer(ages[w]).encoded();
            case.results[r][0] = case.values[r][0];
            case.results[r][3] = case.values[r][3];
            case.public_triples[r] = case.enc[0][2 * w];
            case.filter_values[r] = [ages[w]; F];
        }
        for g in 0..K {
            for d in 0..SD {
                case.status_siblings[g][d] = 300 + 20 * g as Field + d as Field;
            }
        }
        case.accept_status();
        case
    }

    /// Both credentials' status lists as neighbours in the policy that the verifier accepts.
    unconstrained fn accept_status(&mut self) {
        let mut leaves = [0; K];
        for g in 0..K {
            self.status_roots[g] = fold(0, self.status_indices[g], self.status_siblings[g]);
            leaves[g] = h4(
                ACCEPTED_STATUS,
                self.status_lists[g],
                self.status_versions[g] as Field,
                self.status_roots[g],
            );
        }
        self.policy_siblings = [[leaves[1], 401, 402, 403], [leaves[0], 401, 402, 403]];
        self.accepted_root = fold(leaves[0], self.policy_indices[0], self.policy_siblings[0]);
    }

    unconstrained fn signatures<T>(self) -> [[Field; 5]; K]
    where
        T: Relation,
    {
        let mut signatures = [[0; 5]; K];
        for g in 0..K {
            let leaves = self.enc[g].map(|t: [Field; 3]| h3(t[0], t[1], t[2]));
            let root = commit_fold(leaves, self.counts[g]);
            let reference = h4(
                STATUS_REFERENCE,
                self.status_lists[g],
                self.status_indices[g],
                self.status_versions[g] as Field,
            );
            signatures[g] = sign(self.secrets[g], T::message(root, self.salts[g], reference));
        }
        signatures
    }

    unconstrained fn check<T>(self)
    where
        T: Relation,
    {
        self.check_signed::<T>(self.signatures::<T>());
    }

    unconstrained fn check_signed<T>(self, signatures: [[Field; 5]; K])
    where
        T: Relation,
    {
        let g = Point { x: BJJ_GX, y: BJJ_GY };
        let keys = self.secrets.map(|secret| {
            let key = scalar_mul(secret, g);
            [key.x, key.y]
        });
        T::check(self, keys, signatures);
    }
}

// ---- true statements --------------------------------------------------------------------

unconstrained fn accepted<T>()
where
    T: Relation,
{
    Case::honest().check::<T>();

    // One pattern and one row, and what lies behind them doesn't matter.
    let mut small = Case::honest();
    small.pattern_count = 1;
    small.result_count = 1;
    small.filter_count = 0;
    small.projection = [true, false, false, false, false, false];
    small.results = [[0; V]; R];
    small.results[0][0] = worker(1).encoded();
    small.public_triples[1] = [0; 3];
    small.selected_leaves[1] = [9, 9, 9];
    small.selected_leaves[0][1] = 9;
    small.selected_types[1] = [[3; 3]; P];
    small.selected_types[0][1] = [3; 3];
    small.values[1] = [77; V];
    small.filter_values = [[99; F]; R];
    small.check::<T>();

    // Every variable is shown, and every row is used.
    let mut full = Case::honest();
    full.projection = [true; V];
    full.result_count = R;
    for r in 0..R {
        let from = r % 2;
        full.results[r] = full.values[from];
        full.values[r] = full.values[from];
        full.public_triples[r] = full.public_triples[from];
        full.selected_graphs[r] = full.selected_graphs[from];
        full.selected_leaves[r] = full.selected_leaves[from];
        full.selected_types[r] = full.selected_types[from];
        full.selected_hashes[r] = full.selected_hashes[from];
        full.filter_values[r] = full.filter_values[from];
    }
    // The third variable is in no pattern: it may be shown with any value.
    full.values[3][2] = 55;
    full.results[3][2] = 55;
    full.check::<T>();
}

#[test]
fn v1_accepts_true_statements() {
    // Safety: a test, no proof depends on it.
    unsafe {
        accepted::<V1>()
    }
}

#[test]
fn m5_accepts_true_statements() {
    // Safety: a test, no proof depends on it.
    unsafe {
        accepted::<M5>()
    }
}

#[test]
fn public_accepts_true_statements() {
    // Safety: a test, no proof depends on it.
    unsafe {
        accepted::<PublicPattern>()
    }
}

// ---- false statements: one change of the true one ---------------------------------------
//
// The attribute makes one test per relation, such as `v1_rejects_no_pattern`, which expects
// this message.

comptime fn rejects(
    case: FunctionDefinition,
    relation: Quoted,
    name: Quoted,
    message: Quoted,
) -> Quoted {
    let case = case.name();
    let test = f"{name}_rejects_{case}".quoted_contents();
    quote {
        #[test(should_fail_with = $message)]
        fn $test() {
            // Safety: a test, no proof depends on it.
            unsafe { $case::<$relation>() }
        }
    }
}

comptime fn hidden_patterns_reject(case: FunctionDefinition, message: Quoted) -> Quoted {
    let v1 = rejects(case, quote { V1 }, quote { v1 }, message);
    let m5 = rejects(case, quote { M5 }, quote { m5 }, message);
    quote { $v1 $m5 }
}

comptime fn public_pattern_rejects(case: FunctionDefinition, message: Quoted) -> Quoted {
    rejects(case, quote { PublicPattern }, quote { public }, message)
}

comptime fn all_reject(case: FunctionDefinition, message: Quoted) -> Quoted {
    let hidden = hidden_patterns_reject(case, message);
    let public = public_pattern_rejects(case, message);
    quote { $hidden $public }
}

#[all_reject(quote { "unsupported successful-result contract" })]
unconstrained fn another_version<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.version_offset = 1;
    case.check::<T>();
}

#[all_reject(quote { "pattern capacity" })]
unconstrained fn no_pattern<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.pattern_count = 0;
    case.check::<T>();
}

#[all_reject(quote { "pattern capacity" })]
unconstrained fn four_patterns<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.pattern_count = P + 1;
    case.check::<T>();
}

#[all_reject(quote { "result capacity" })]
unconstrained fn no_result<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.result_count = 0;
    case.check::<T>();
}

#[all_reject(quote { "result capacity" })]
unconstrained fn five_results<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.result_count = R + 1;
    case.check::<T>();
}

#[hidden_patterns_reject(quote { "filter capacity" })]
unconstrained fn three_filters<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.filter_count = F + 1;
    case.check::<T>();
}

#[public_pattern_rejects(quote { "hidden filters unsupported by public-pattern contract" })]
unconstrained fn a_hidden_filter<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.filter_count = 1;
    case.check::<T>();
}

#[all_reject(quote { "variable capacity" })]
unconstrained fn a_seventh_variable<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.pattern_vars[2][2] = V + 1;
    case.check::<T>();
}

#[hidden_patterns_reject(quote { "filter variable capacity" })]
unconstrained fn a_filter_on_no_variable<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.filter_vars[1] = 0;
    case.check::<T>();
}

#[hidden_patterns_reject(quote { "filter variable capacity" })]
unconstrained fn a_filter_on_a_seventh_variable<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.filter_vars[1] = V + 1;
    case.check::<T>();
}

#[all_reject(quote { "graph capacity" })]
unconstrained fn an_empty_graph<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.counts[1] = 0;
    case.check::<T>();
}

#[all_reject(quote { "noncanonical graph padding" })]
unconstrained fn a_fact_behind_the_graph<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.enc[1][3][2] = 1;
    case.check::<T>();
}

#[all_reject(quote { "credential status outside verifier policy" })]
unconstrained fn another_accepted_policy<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.accepted_root += 1;
    case.check::<T>();
}

#[all_reject(quote { "credential status outside verifier policy" })]
unconstrained fn another_place_in_the_policy<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.policy_indices[1] = 4;
    case.check::<T>();
}

#[all_reject(quote { "credential status outside verifier policy" })]
unconstrained fn a_status_list_that_nobody_accepted<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.status_roots[1] += 1;
    case.check::<T>();
}

#[all_reject(quote { "merkle inclusion does not recompute the committed root" })]
unconstrained fn a_revoked_credential<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    // The verifier accepts the list, but the bit at this index is one.
    let revoked = fold(1, case.status_indices[0], case.status_siblings[0]);
    case.status_roots[0] = revoked;
    let leaf = h4(
        ACCEPTED_STATUS,
        case.status_lists[0],
        case.status_versions[0] as Field,
        revoked,
    );
    case.policy_siblings[1][0] = leaf;
    case.accepted_root = fold(leaf, case.policy_indices[0], case.policy_siblings[0]);
    case.check::<T>();
}

#[all_reject(quote { "projected binding mismatch" })]
unconstrained fn another_shown_value<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.results[1][3] = iri(30).encoded();
    case.check::<T>();
}

#[all_reject(quote { "noncanonical public result padding" })]
unconstrained fn a_value_of_a_variable_that_is_not_shown<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.results[1][5] = case.values[1][5];
    case.check::<T>();
}

#[all_reject(quote { "noncanonical public result padding" })]
unconstrained fn a_value_behind_the_last_row<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.results[2][0] = worker(0).encoded();
    case.check::<T>();
}

#[all_reject(quote { "selected credential out of range" })]
unconstrained fn a_third_credential<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_graphs[3][2] = K;
    case.check::<T>();
}

#[all_reject(quote { "selected credential out of range" })]
unconstrained fn a_third_credential_for_the_first_pattern<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_graphs[3][0] = K;
    case.check::<T>();
}

#[all_reject(quote { "selected leaf out of range" })]
unconstrained fn a_seventeenth_fact<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_leaves[3][2] = N;
    case.check::<T>();
}

#[all_reject(quote { "selected leaf out of range" })]
unconstrained fn a_seventeenth_fact_for_the_first_pattern<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_leaves[3][0] = N;
    case.check::<T>();
}

#[all_reject(quote { "selected padding leaf" })]
unconstrained fn a_fact_from_the_padding<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_leaves[1][2] = 3;
    case.check::<T>();
}

#[all_reject(quote { "selected padding leaf" })]
unconstrained fn a_fact_from_the_padding_for_the_first_pattern<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_graphs[1][0] = 1;
    case.selected_leaves[1][0] = 3;
    case.check::<T>();
}

#[all_reject(quote { "selected blank or unsupported term" })]
unconstrained fn a_blank_node<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_leaves[1][2] = 2;
    case.selected_types[1][2][2] = 3;
    case.selected_hashes[1][2][2] = 7;
    case.check::<T>();
}

#[all_reject(quote { "selected blank or unsupported term" })]
unconstrained fn a_type_that_no_term_has<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_types[1][2][2] = 0;
    case.check::<T>();
}

#[all_reject(quote { "subject and predicate must be IRIs" })]
unconstrained fn a_literal_as_subject<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_types[1][2][0] = 2;
    case.check::<T>();
}

#[all_reject(quote { "subject and predicate must be IRIs" })]
unconstrained fn a_literal_as_predicate<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_types[1][2][1] = 2;
    case.check::<T>();
}

#[all_reject(quote { "selected term type opening mismatch" })]
unconstrained fn a_literal_opened_as_an_iri<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.selected_types[1][1][2] = 1;
    case.check::<T>();
}

#[all_reject(quote { "pattern constant mismatch" })]
unconstrained fn another_predicate<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.pattern_constants[2][1] = iri(4).encoded();
    case.check::<T>();
}

#[all_reject(quote { "joined variable mismatch" })]
unconstrained fn facts_that_do_not_join<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    // The city of employer 0, whom neither worker works for.
    case.selected_leaves[1][2] = 0;
    case.selected_hashes[1][2][0] = employer(0).hash;
    case.selected_hashes[1][2][2] = iri(30).hash;
    case.values[1][3] = iri(30).encoded();
    case.results[1][3] = iri(30).encoded();
    case.check::<T>();
}

#[hidden_patterns_reject(quote { "filter verdict mismatch" })]
unconstrained fn an_age_below_the_first_filter<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.filter_bounds[0] = 31;
    case.check::<T>();
}

#[hidden_patterns_reject(quote { "filter verdict mismatch" })]
unconstrained fn an_age_above_the_second_filter<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.filter_bounds[1] = 64;
    case.check::<T>();
}

#[hidden_patterns_reject(quote { "operand encoding mismatch" })]
unconstrained fn the_age_of_someone_else<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.filter_values[1][0] = 30;
    case.check::<T>();
}

#[public_pattern_rejects(quote { "public triple mismatch" })]
unconstrained fn a_public_triple_that_is_not_the_selected_fact<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.public_triples[1] = case.enc[0][0];
    case.check::<T>();
}

#[public_pattern_rejects(quote { "noncanonical public triple padding" })]
unconstrained fn a_public_triple_behind_the_last_row<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    case.public_triples[2][1] = 1;
    case.check::<T>();
}

// ---- everything that an issuer signs: the signatures of the true statement stay ----------

#[all_reject(quote { "graph capacity" })]
unconstrained fn a_larger_graph_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.counts[0] = N + 1;
    case.check_signed::<T>(signatures);
}

#[all_reject(quote { "challenge reduction not bound to its preimage" })]
unconstrained fn another_fact_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.enc[0][7][2] = iri(6).encoded();
    case.check_signed::<T>(signatures);
}

#[all_reject(quote { "challenge reduction not bound to its preimage" })]
unconstrained fn another_size_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.enc[1][2] = [0; 3];
    case.counts[1] = 2;
    case.check_signed::<T>(signatures);
}

#[all_reject(quote { "challenge reduction not bound to its preimage" })]
unconstrained fn another_salt_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.salts[1] += 1;
    case.check_signed::<T>(signatures);
}

#[all_reject(quote { "challenge reduction not bound to its preimage" })]
unconstrained fn another_status_list_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.status_lists[1] += 1;
    case.accept_status();
    case.check_signed::<T>(signatures);
}

#[all_reject(quote { "challenge reduction not bound to its preimage" })]
unconstrained fn another_status_version_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.status_versions[1] += 1;
    case.accept_status();
    case.check_signed::<T>(signatures);
}

#[all_reject(quote { "challenge reduction not bound to its preimage" })]
unconstrained fn another_status_index_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.status_indices[1] -= 1;
    case.accept_status();
    case.check_signed::<T>(signatures);
}

#[all_reject(quote { "challenge reduction not bound to its preimage" })]
unconstrained fn another_issuer_than_signed<T>()
where
    T: Relation,
{
    let mut case = Case::honest();
    let signatures = case.signatures::<T>();
    case.secrets[1] = 3;
    case.check_signed::<T>(signatures);
}

//! The hypertableau calculus over [DL-clauses](super::clausify) (Motik, Shearer and
//! Horrocks, JAIR 36, 2009, §3).
//!
//! The state is a completion graph: *root* nodes (the ABox individuals, or the test
//! individual of a satisfiability test) and *blockable* nodes created by the `≥`-rule, each
//! with a label of atomic concepts (at-least concepts are atoms too), role edges and
//! inequalities. The rules:
//!
//! - **Hyp**: a clause whose body matches at a central node `x` and whose head does not hold
//!   adds its single head atom, or opens a branch over its disjuncts; an empty head is a
//!   clash.
//! - **≥**: `≥n R.A(x)` on a node that is not blocked, without `n` pairwise-unequal
//!   `R`-neighbours in `A`, creates `n` fresh successors: at one node at a time, in creation
//!   order, with the other rules exhausted in between.
//! - **≈**: `s ≈ t` merges the later node into the earlier one (a blockable node into a root),
//!   pruning the merged node's descendants; `s ≉ s` is a clash.
//! - **o**: a node labelled with the nominal `{a}` is merged into `a`'s node (the ABox
//!   asserts `{a}(a)`). These merges are queued and done before anything else, so none is
//!   pending when a branch point is created.
//!
//! **At-most restrictions are counted.** The clause of `≤n R.A` has a match for every `n + 1`
//! of `x`'s `R`-neighbours in `A`, and `k` neighbours have too many such subsets to list.
//! Its neighbour variables are independent of each other but for the equalities in the head
//! (see [`Factor`]), so an unsatisfied match exists exactly when more than `n` neighbours
//! qualify and no disjunct about `x` holds. Such a clause is therefore queued once per
//! central node, by the gains that can make it apply, and the queue entry stands for all its
//! matches: one match at a time is built and settled, on the graph as it is then, until none
//! is left ([`Tableau::unmet`]). Each settled match merges two counted neighbours, or makes a
//! disjunct hold that satisfies it, so this ends, and it ends with every match satisfied,
//! which is what the Hyp-rule asks for. Each step is the Hyp-rule on one match, with that
//! match's dependencies. Which one is free to choose: the one leaving the fewest
//! alternatives, over the restrictions queued last and the neighbours each counts.
//!
//! **Refuted equalities.** An alternative `s ≈ t` that closes on a clash shows `s ≉ t`,
//! given what the clash depends on. The later alternatives of the branch point get that
//! inequality, and so do those of the branch points below it whose choices the clash does
//! not depend on, so no merge is tried twice in different orders. An equality between nodes
//! known to be unequal, or labelled with two atoms that a clause `A ⊓ B → ⊥` makes disjoint,
//! is not an alternative at all (the instance then depends on what refutes it too).
//!
//! **Nominals and the NI-rule.** A nominal can leave an edge between an individual and a
//! blockable node that is not its child. A complete, clash-free graph is reported
//! satisfiable only when it provably unravels into a model despite such edges (see
//! [`Tableau::unravels`]). Where it does not because an at-most restriction `≤n R.A` at the
//! individual `s` counts the blockable node `w`, the **NI-rule** applies: `w` is one of at
//! most `n` elements, so a branch point chooses which, `i ≤ n`, and merges `w` into a root
//! introduced for (`s`, the restriction, `i`) with the restriction's roles from `s` and its
//! filler. A clause takes part when its head is one at-most restriction and disjuncts at
//! `s` ([`NiShape`]): those disjuncts are further alternatives, since the restriction holds
//! at `s` unless one of them does. Otherwise the branch is closed and, if no branch gives a
//! model, the run returns [`Stop::Unconfirmed`], never a verdict. [`Tableau::run`] takes
//! turns between this plain attempt and an eager one, where the rule also applies as HermiT
//! applies it: where the at-most restriction at `s` would merge `w` with another neighbour
//! (`eager_ni`). The first choice among slots not introduced yet is the only one tried,
//! since they are interchangeable.
//!
//! **Termination.** HermiT's NI-rule (Motik, Shearer and Horrocks, JAIR 36, 2009) fires on
//! an annotated equality: an at-most restriction at a root forcing two nodes to merge. This
//! one fires there in the eager attempt and at completion, on an edge [`Tableau::unravels`]
//! refuses. The roots it introduces can introduce further roots, so the JAIR termination
//! argument does not carry over as it stands. Termination is backed by the [`Budget`]: every
//! rule application and every new node counts against it, and running out is
//! [`Stop::Exhausted`] (`Unknown(ResourceBudget)`), never a verdict.
//!
//! Blocking is pairwise anywhere blocking over full labels, recomputed whenever the `≥`-rule
//! runs, which makes the calculus terminate in the presence of inverse roles and number
//! restrictions. Without nominals a node may be blocked by one in another root's tree.
//! Super-role facts are materialised when a role fact is added.
//!
//! Every fact carries the set of branch points it depends on; a clash backjumps to the
//! latest branch point it depends on (dependency-directed backtracking), and state is
//! restored from an undo trail. An alternative depends on its branch point only; what the
//! branch point's own match depends on counts once every alternative but the last has
//! closed, with what those clashes depended on. Work is bounded by a deterministic step
//! count; running out is reported as [`Stop::Exhausted`], never as a verdict.
//!
//! **Many questions, one graph.** A classification asks the same clauses many times whether
//! some element can be in `A` and outside `B`. The complete graph of one such question is
//! where the next one starts: [`Tableau::ask`] adds a root for the new element, and only what
//! that element causes is left to do. With nominals the first graph is a model of the whole
//! ontology, without them it is empty. The elements asked for need not all fit into one model
//! (`{o} ⊑ A ⊔ B` can hold for `x : ∃r.({o} ⊓ ¬A)` and for `y : ∃r.({o} ⊓ ¬B)`, but not for
//! both), so everything an element causes carries a dependency of its own, next to the branch
//! points. A clash that depends on no branch point but on an earlier element takes that
//! element out again ([`Tableau::withdraw`]), and one that depends on the new element alone
//! is the answer "no". Backtracking to a branch point older than the new element adds the
//! element again behind it. An element taken out is no loss: what its model showed was read
//! when its question was answered ([`Tableau::element_labels`]).
//!
//! **Data.** Data property edges end in *concrete* nodes: a separate sort that is never
//! blocked, never the central node of a clause and has no successors. A concrete node's
//! label is a set of data ranges, and `≉` between concrete nodes means their values differ
//! (from the `≥`-rule, from `DisjointDataProperties`, and between the asserted values of an
//! individual). The **datatype check** runs whenever the concrete part changed, before any
//! branching, expansion or completion. Over each connected component of the `≉` graph it
//! asks whether every node can get a value in all its ranges with `≉`-neighbours apart:
//!
//! 1. a node whose ranges have no common value is a clash (a node with a `OneOf` range has
//!    its candidate values enumerated and tested with [`data_ranges::contains`]);
//! 2. a node with more values than `≉`-neighbours left can always be given a value last, so
//!    it is peeled off, repeatedly;
//! 3. what is left is solved exactly: the enumerated nodes by backtracking, then the rest,
//!    with the values of their enumerated neighbours excluded: a clique of nodes with
//!    identical labels is decided by [`data_ranges::conjunction_satisfiable`] with the
//!    clique size, anything else by backtracking over its nodes' values when those can be
//!    listed ([`data_ranges::conjunction_values`]).
//!
//! A clash depends on the labels and inequalities of the nodes it involves. Anything else,
//! or any `Unknown` from the oracle, leaves the branch *undecided*: it is closed like a
//! clash so the search goes on, and a run whose every branch closed returns
//! [`Stop::Undecided`] instead of "unsatisfiable" when one of them was undecided. Only a
//! clash-free, complete branch whose datatype check succeeded is reported satisfiable.

use super::clausify::{Atom, AtomKind, Clause, Clauses, Head, Key, Role, Var};
use super::data_ranges::{self, DataRangeExpr, Tri};
use super::datatypes::Value;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, RefCell};

pub(crate) type Node = u32;

type Dep = crate::dependency::Dep<u32>;

/// A pseudo branch point no branch has: the dependency of a branch closed without a
/// clash (undecided or unconfirmed). Backtracking never removes it, so whatever is derived
/// on the alternatives after such a close keeps it, and is never read as forced.
const UNCERTAIN: u32 = u32::MAX;

/// How many steps each of the two attempts of [`Tableau::run`] has the first time.
const FIRST_ATTEMPT: u64 = 100_000;

/// Dependencies from here up to [`UNCERTAIN`] are no branch points: `ASKED + i` stands for
/// the `i`-th element [`Tableau::ask`] added to the graph.
const ASKED: u32 = 1 << 31;

/// The latest branch point `d` depends on.
fn latest(d: &Dep) -> Option<u32> {
    let items = d.items();
    items[..items.partition_point(|&b| b < ASKED)]
        .last()
        .copied()
}

/// Deterministic work bounds of one tableau run. The same input and budget always give the
/// same answer; how much work an input takes may change between versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Rule applications (facts added, nodes created, branches opened) and the work of
    /// finding them (matches, neighbours counted, labels compared).
    pub max_steps: u64,
    /// Nodes of the completion graph.
    pub max_nodes: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Budget {
            max_steps: 20_000_000,
            max_nodes: 100_000,
        }
    }
}

/// Why a run gave no verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The run ran out of its [`Budget`].
    Exhausted,
    /// Every branch closed, but at least one only because its datatype check was
    /// undecided. Carries the axioms (indices into the ontology) of the data ranges
    /// involved in the first undecided check.
    Undecided(Vec<u32>),
    /// Every branch closed, but at least one only because its completion graph could not
    /// be confirmed to be a model: nominals connect a copied or blocked part of the graph
    /// to a node whose number restrictions the copies could break, where the NI-rule does
    /// not apply (the clause is not an [`NiShape`], or none counts the node), or two
    /// individuals might share a key's data value that is not fixed.
    Unconfirmed,
}

/// A clause's neighbour variable: its role atoms, its concept atoms, and whether it binds
/// only nodes after the previous variable's.
type YVar = (Vec<Role>, Vec<Atom>, bool);

/// Where the NI-rule applies: a root, a blockable neighbour, the at-most clause counting
/// it (an index into `ClauseIndex::ni`), and what that match depends on.
type NiMatch = (Node, Node, u32, Dep);

/// A question [`Tableau::within`] answers: a label, a data atom, and whether it asks about
/// the atom's complement.
type Within = (Vec<Atom>, Atom, bool);

/// Where the clauses applicable at a central node are found.
#[derive(Debug, Default)]
pub(crate) struct ClauseIndex {
    /// Clauses whose first `A(x)` body atom is the atom.
    by_x_atom: Vec<Vec<u32>>,
    /// Clauses without `A(x)` body atoms, by their first role (or self) body atom.
    by_role: FxHashMap<Role, Vec<u32>>,
    /// Clauses with an empty body.
    unconditional: Vec<u32>,
    /// Clauses with the atom among their `A(x)` body atoms.
    by_x_body: Vec<Vec<u32>>,
    /// Clauses with the atom among their `A(yᵢ)` body atoms.
    by_y_body: Vec<Vec<u32>>,
    /// Clauses with the role among their `R(x, yᵢ)` body atoms.
    by_body_role: FxHashMap<Role, Vec<u32>>,
    /// Per clause, per neighbour variable: its role atoms, its concept atoms, and whether it
    /// binds only nodes after the previous variable's.
    ys: Vec<Vec<YVar>>,
    /// The clauses with two or more neighbour variables (number restrictions).
    multi_y: Vec<u32>,
    /// Per clause with an at-most restriction: its factors, when it is matched by counting.
    counted: Vec<Option<Vec<Factor>>>,
    /// The clauses the NI-rule applies to, in clause order, with their shape.
    ni: Vec<(u32, NiShape)>,
    /// Per atom, the atoms a clause `A ⊓ B → ⊥` makes disjoint with it.
    disjoint: Vec<FxHashSet<Atom>>,
    /// What [`Tableau::within`] answered.
    within_memo: RefCell<FxHashMap<Within, bool>>,
}

/// Pushes clause `i` unless it was the last one pushed (clauses are indexed in order).
fn push_once(v: &mut Vec<u32>, i: u32) {
    if v.last() != Some(&i) {
        v.push(i);
    }
}

/// What a queued node gained since it was last matched, which only the clauses with a
/// matching body atom can use.
#[derive(Clone, Copy, Debug)]
enum Gain {
    /// The node gained the atom.
    Atom(Atom),
    /// A neighbour gained the atom.
    NeighbourAtom(Atom),
    /// An edge to another node with the role (as seen from the node).
    Edge(Role),
}

/// Neighbour variables `first .. first + count` of a clause matched by counting: a variable
/// on its own, or the `n + 1` interchangeable ones of an at-most restriction.
#[derive(Debug, Clone)]
struct Factor {
    first: u16,
    count: u16,
    /// The clause's head disjuncts at each of these variables: a neighbour in one of them
    /// satisfies every match that binds it.
    settled_by: Vec<Atom>,
}

impl Factor {
    /// The factors of `cl`, when it has an at-most restriction and its neighbour variables
    /// are independent of each other but for the restrictions' equalities. A match that no
    /// head disjunct satisfies then exists exactly when no disjunct about `x` holds and each
    /// factor has `count` neighbours that match its body atoms and are in none of
    /// `settled_by`.
    fn of(cl: &Clause, ys: &[YVar]) -> Option<Vec<Factor>> {
        let settled_by = |v: u16| -> Vec<Atom> {
            let at_v = |h: &Head| match *h {
                Head::Concept(a, y) if y == Var::Y(v) => Some(a),
                _ => None,
            };
            cl.head.iter().filter_map(at_v).collect()
        };
        let mut out: Vec<Factor> = Vec::new();
        for (v, (roles, atoms, ordered)) in (0..cl.n_y).zip(ys) {
            let settled_by = settled_by(v);
            match out.last_mut() {
                Some(f) if *ordered => {
                    let first = &ys[f.first as usize];
                    if (&first.0, &first.1, &f.settled_by) != (roles, atoms, &settled_by) {
                        return None;
                    }
                    f.count += 1;
                }
                _ => out.push(Factor {
                    first: v,
                    count: 1,
                    settled_by,
                }),
            }
        }
        // The equalities are those of every two variables of one factor.
        let factor_of = |v: u16| out.iter().rposition(|f| f.first <= v);
        let mut pairs: usize = out
            .iter()
            .map(|f| usize::from(f.count) * usize::from(f.count - 1) / 2)
            .sum();
        for h in &cl.head {
            match *h {
                Head::Eq(Var::Y(a), Var::Y(b)) if a != b && factor_of(a) == factor_of(b) => {
                    pairs = pairs.checked_sub(1)?;
                }
                Head::Eq(..) | Head::Ineq(..) => return None,
                Head::Concept(..) | Head::SelfLoop(_) => {}
            }
        }
        (pairs == 0 && out.iter().any(|f| f.count > 1)).then_some(out)
    }

    fn vars(&self) -> std::ops::Range<u16> {
        self.first..self.first + self.count
    }
}

/// An at-most restriction `≤n R.A` inside a clause: `body → ≤n R.A ∨ D₁(x) ∨ …`, where the
/// body may also bind neighbour variables of its own (context) that no head mentions.
#[derive(Debug, Clone)]
struct NiShape {
    /// The restriction's `n + 1` interchangeable neighbour variables (same roles and atoms).
    group: Vec<u16>,
    /// The other neighbour variables, bound by the body only.
    context: Vec<u16>,
    /// The head disjuncts that are not equalities of the group: concepts or a self-loop at
    /// the central node.
    extra: Vec<Head>,
}

impl NiShape {
    /// The shape of `cl`, when it has exactly one at-most restriction and nothing else in
    /// its head but disjuncts at the central node.
    fn of(cl: &Clause, factors: &[Factor]) -> Option<NiShape> {
        let mut restrictions = factors.iter().filter(|f| f.count > 1);
        let (Some(f), None) = (restrictions.next(), restrictions.next()) else {
            return None;
        };
        if factors.iter().any(|f| !f.settled_by.is_empty()) {
            return None;
        }
        Some(NiShape {
            group: f.vars().collect(),
            context: (0..cl.n_y).filter(|v| !f.vars().contains(v)).collect(),
            extra: cl
                .head
                .iter()
                .filter(|h| !matches!(h, Head::Eq(..)))
                .cloned()
                .collect(),
        })
    }
}

impl ClauseIndex {
    /// Whether a run that gets nowhere starts over with the eager NI-rule
    /// ([`Tableau::run`]).
    pub(crate) fn two_attempts(&self) -> bool {
        !self.ni.is_empty()
    }

    pub(crate) fn new(c: &Clauses) -> ClauseIndex {
        let mut idx = ClauseIndex {
            by_x_atom: vec![Vec::new(); c.atoms.len()],
            by_x_body: vec![Vec::new(); c.atoms.len()],
            by_y_body: vec![Vec::new(); c.atoms.len()],
            disjoint: vec![FxHashSet::default(); c.atoms.len()],
            ..ClauseIndex::default()
        };
        for (i, cl) in c.clauses.iter().enumerate() {
            let i = i as u32;
            if let Some(&a) = cl.body_x.first() {
                idx.by_x_atom[a as usize].push(i);
            } else if let Some(&(r, _)) = cl.body_roles.first() {
                idx.by_role.entry(r).or_default().push(i);
            } else if let Some(&r) = cl.body_self.first() {
                idx.by_role.entry(r).or_default().push(i);
            } else {
                idx.unconditional.push(i);
            }
            if let (&[a, b], [], [], [], None) = (
                &cl.body_x[..],
                &cl.head[..],
                &cl.body_roles[..],
                &cl.body_self[..],
                cl.scoped,
            ) {
                idx.disjoint[a as usize].insert(b);
                idx.disjoint[b as usize].insert(a);
            }
            for &a in &cl.body_x {
                push_once(&mut idx.by_x_body[a as usize], i);
            }
            for &(a, _) in &cl.body_y {
                push_once(&mut idx.by_y_body[a as usize], i);
            }
            for &(r, _) in &cl.body_roles {
                push_once(idx.by_body_role.entry(r).or_default(), i);
            }
            let mut ys = vec![(Vec::new(), Vec::new(), false); cl.n_y as usize];
            for &y in &cl.ordered {
                ys[y as usize].2 = true;
            }
            for &(r, y) in &cl.body_roles {
                ys[y as usize].0.push(r);
            }
            for &(a, y) in &cl.body_y {
                ys[y as usize].1.push(a);
            }
            if cl.n_y >= 2 {
                idx.multi_y.push(i);
            }
            let factors = Factor::of(cl, &ys);
            if let Some(shape) = factors.as_deref().and_then(|fs| NiShape::of(cl, fs)) {
                idx.ni.push((i, shape));
            }
            idx.counted.push(factors);
            idx.ys.push(ys);
        }
        idx
    }
}

/// A blockable node's key in [`Tableau::blocking`]: equal keys are necessary for blocking.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BlockKey {
    /// The node's label as (hash sum, size).
    label: (u64, usize),
    /// The parent's label as (hash sum, size).
    parent_label: (u64, usize),
    /// The roles of the edge from the parent, sorted.
    edge: Vec<u32>,
    /// The parent, when it is a root and there are nominals.
    root: Option<Node>,
}

/// How many equal label pairs [`Tableau::same_label`] remembers before starting afresh.
const SAME_LABELS_KEPT: usize = 1 << 16;

/// A well-mixed hash of an atom (SplitMix64's finaliser), summed into a label's hash.
fn atom_hash(a: Atom) -> u64 {
    let mut z = u64::from(a).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[derive(Clone, Debug)]
struct NodeData {
    parent: Option<Node>,
    root: bool,
    /// A data value (the end of a data property edge).
    concrete: bool,
    active: bool,
    label: FxHashMap<Atom, Dep>,
    /// The sum of [`atom_hash`] over the label's atoms, so equal labels have equal sums.
    label_hash: u64,
    /// A number no other label state (of any node) has had: renewed on every change.
    label_gen: u64,
    /// Whether the node is in [`Tableau::unread`].
    unread: bool,
    /// `adj[n]` = the role expressions `r` with `r(self, n)`.
    adj: FxHashMap<Node, Vec<Role>>,
    /// The nodes created with this one as their parent, oldest first.
    children: Vec<Node>,
}

#[derive(Clone, Debug)]
struct Instance {
    clause: u32,
    /// `x`, then `y₀ … yₖ`.
    nodes: Vec<Node>,
    deps: Dep,
}

#[derive(Clone, Debug)]
enum Undo {
    Concept(Node, Atom),
    Role(u32, Node, Node),
    Ineq(Node, Node),
    NewNode,
    Deactivate(Node),
    Merge(Node),
    PendingPush,
    PendingPop(Instance),
    /// A counted clause joined the end of the queue.
    Queue,
    /// The counted clause at this position left the queue.
    Unqueue(usize, (u32, Node)),
    NiNode(Node, u32, u32),
}

/// What the `≥`-rule knows from its last scan of the nodes, in creation order: each node
/// before `settled` is inactive, blocked, or has its at-least restrictions met, and nothing
/// that could change that has happened since.
#[derive(Clone, Debug, Default)]
struct Scan {
    settled: Node,
    /// The nodes before `settled`.
    nodes: Vec<Scanned>,
    /// The nodes that may block, by key, oldest first.
    blockers: FxHashMap<BlockKey, Vec<Node>>,
    /// How many of `nodes` are blocked directly.
    blocked: usize,
}

/// A node the scan has passed.
#[derive(Clone, Debug, Default)]
struct Scanned {
    /// Whether it is blocked, directly or through its parent.
    blocked: bool,
    /// The node blocking it directly.
    by: Option<Node>,
    /// How many nodes it blocks directly.
    blocks: u32,
    /// Its key, when it may block.
    key: Option<BlockKey>,
}

/// How many of the counted clauses queued last are compared before one is settled.
const COUNTED_COMPARED: usize = 16;

/// Up to how many neighbours one at-most restriction counts are all compared with each other.
const COUNTED_IN_FULL: usize = 64;

/// What a branch point chooses between.
#[derive(Clone, Debug)]
enum Choice {
    /// The disjuncts of a clause's head, by position: the open ones, in the order to try
    /// them. The instance's dependencies include what refutes the others.
    Clause(Instance, Vec<u32>),
    /// The NI-rule: which of root `s`'s at most `n` neighbours that clause `ClauseIndex::ni[ni]`
    /// (an at-most restriction) counts blockable node `w` is, or which of the clause's other
    /// disjuncts holds at `s` instead; `deps` is what the match depends on.
    Ni {
        s: Node,
        w: Node,
        ni: u32,
        deps: Dep,
    },
}

/// Two nodes whose merge closed on a clash, and what the clash depended on.
type Refuted = (Node, Node, Dep);

#[derive(Clone, Debug)]
struct Branch {
    mark: usize,
    choice: Choice,
    alt: usize,
    acc: Dep,
    /// The merges refuted under the earlier alternatives that stay refuted without them.
    apart: Vec<Refuted>,
    /// What the branch points above that ran out of alternatives refuted.
    passed: Vec<Refuted>,
    /// The nodes queued for matching when the branch opened (with what they gained), and
    /// the node being matched then (in full): backtracking empties the queue but keeps
    /// the facts from before the branch, so their matches are queued again.
    queued: Vec<(Node, Option<Vec<Gain>>)>,
    /// The nominal merges queued when the branch opened, queued again the same way.
    nominals: Vec<Node>,
}

/// The state of the graph at some point: enough to go back to it.
#[derive(Clone, Debug)]
struct Back {
    mark: usize,
    /// How many branch points were open.
    level: usize,
    /// What was queued then (see [`Branch`]).
    queued: Vec<(Node, Option<Vec<Gain>>)>,
    nominals: Vec<Node>,
    /// The choice to open again there, if that is where a branch point was.
    choice: Option<Choice>,
}

/// An element [`Tableau::ask`] added to a graph that was complete without it. All it causes
/// depends on [`Asked::dep`], so it can be taken out again.
#[derive(Clone, Debug)]
struct Asked {
    dep: u32,
    class: Atom,
    outside: Option<Atom>,
    /// Its node, and the length of the trail when that was created.
    node: Node,
    mark: usize,
    /// The state that has nothing which depends on the element: the one before it was added,
    /// or before the earliest branch point whose alternatives it refuted.
    back: Back,
}

/// One tableau run over a fixed clause set.
#[derive(Clone)]
pub(crate) struct Tableau<'c> {
    c: &'c Clauses,
    index: &'c ClauseIndex,
    nodes: Vec<NodeData>,
    roles: FxHashMap<(u32, Node, Node), Dep>,
    /// The edges that join a root to a blockable node that is not its child, or two blockable
    /// nodes neither of which is the other's child, oldest first ([`Tableau::unravels`]).
    off_tree: Vec<(Node, Node)>,
    ineq: FxHashMap<(Node, Node), Dep>,
    /// Per node, the nodes `ineq` keeps it apart from.
    ineq_of: FxHashMap<Node, Vec<Node>>,
    /// `t → s` for every merged node `t`, with what the merge depends on.
    merges: FxHashMap<Node, (Node, Dep)>,
    trail: Vec<Undo>,
    pending: Vec<Instance>,
    /// The clauses matched by counting that may have an unsatisfied match, and where.
    queue: Vec<(u32, Node)>,
    /// The entries of `queue`.
    queued: FxHashSet<(u32, Node)>,
    /// How often each head disjunct (clause, position) was refuted in this attempt.
    refuted: FxHashMap<(u32, u32), u32>,
    scan: Scan,
    branches: Vec<Branch>,
    dirty: Vec<Node>,
    in_dirty: Vec<bool>,
    /// The node `match_node` is matching, if any (a branch can open in the middle).
    centre: Option<Node>,
    /// Per queued node: `None` to match every clause again, or what it gained since it was
    /// last matched (only clauses that use one of the gains can have new matches).
    only: Vec<Option<Vec<Gain>>>,
    clash: Option<Dep>,
    /// An atom that is a clash at a node, given what the dependency says.
    forbidden: Option<(Node, Atom, Dep)>,
    /// The elements asked for ([`Tableau::ask`]) that may still be in the graph, oldest
    /// first; while a question is open, the last is the one asked for.
    asked: Vec<Asked>,
    /// How many elements were asked for.
    asks: u32,
    /// The nodes with a label [`Tableau::element_labels`] has not looked at yet.
    unread: Vec<Node>,
    /// Atoms better not chosen for the element asked for, if there is a choice.
    avoid: FxHashSet<Atom>,
    steps: u64,
    /// The last label generation handed out ([`NodeData::label_gen`]).
    gens: u64,
    /// Pairs of label generations found equal, so blocking compares each pair once.
    same_labels: RefCell<FxHashSet<(u64, u64)>>,
    /// Work inside a single rule application (clause matching, clique search), counted
    /// against the same step budget so one application cannot run unbounded.
    probes: Cell<u64>,
    budget: Budget,
    /// `≉` between concrete nodes, as adjacency.
    cineq: FxHashMap<Node, Vec<Node>>,
    /// Concrete nodes changed since the last datatype check.
    touched: Vec<Node>,
    /// Every concrete node must be rechecked (after backtracking).
    recheck_all: bool,
    /// The data labels of the first undecided datatype check, if any.
    undecided: Option<Vec<Atom>>,
    /// `conjunction_satisfiable` answers, by (label, count, excluded values).
    count_memo: FxHashMap<(Vec<Atom>, usize, Vec<Value>), Tri>,
    /// `contains` answers, by (data atom, value).
    contains_memo: FxHashMap<(Atom, Value), Tri>,
    /// Nodes that gained a nominal atom `{a}` and may have to be merged into `a`'s node.
    nominal_todo: Vec<Node>,
    /// A complete, clash-free branch was closed because it could not be confirmed to
    /// be a model ([`Stop::Unconfirmed`]).
    unconfirmed: bool,
    /// The nodes of the named individuals.
    named: Vec<Node>,
    /// The roots the NI-rule introduced, by (root, at-most clause, index).
    ni_nodes: FxHashMap<(Node, u32, u32), Node>,
    /// Whether the NI-rule also applies when an at-most restriction merges (see
    /// [`Tableau::run`]).
    eager_ni: bool,
    /// Whether an at-most filler's superset atom is chosen only where the restriction counts
    /// ([`Clause::scoped`]).
    scoped: bool,
}

/// What the key rule did.
enum KeyStep {
    /// It merged individuals (or the budget ran out).
    Merged,
    /// Nothing to merge, but some pair might share an unfixed data value.
    Unsure,
    Done,
}

/// A node's values on one data property: those fixed to a literal (with what that
/// depends on), and whether some value is not fixed.
type DataValues = (Vec<(Value, Dep)>, bool);

/// A key's members indexed by their values on its first data property.
#[derive(Default)]
struct KeyIndex<'v> {
    by_value: FxHashMap<&'v Value, Vec<usize>>,
    unfixed: Vec<usize>,
}

/// Whether two individuals share a key's values.
enum Shared {
    No,
    Maybe,
    Yes(Dep),
}

/// The outcome of the datatype check of one component.
enum DataOutcome {
    Sat,
    Clash(Dep),
    Undecided(Dep, Vec<Atom>),
}

/// A concrete node as the datatype check sees it.
#[derive(Clone)]
struct CNode {
    node: Node,
    /// Its data atoms, sorted.
    atoms: Vec<Atom>,
    /// The union of their dependencies.
    dep: Dep,
    /// Its candidate values, when one of its ranges is a `OneOf`.
    cands: Option<Vec<Value>>,
}

impl<'c> Tableau<'c> {
    pub(crate) fn new(c: &'c Clauses, index: &'c ClauseIndex, budget: Budget) -> Tableau<'c> {
        Tableau {
            c,
            index,
            nodes: Vec::new(),
            roles: FxHashMap::default(),
            off_tree: Vec::new(),
            ineq: FxHashMap::default(),
            ineq_of: FxHashMap::default(),
            merges: FxHashMap::default(),
            trail: Vec::new(),
            pending: Vec::new(),
            queue: Vec::new(),
            queued: FxHashSet::default(),
            refuted: FxHashMap::default(),
            scan: Scan::default(),
            branches: Vec::new(),
            dirty: Vec::new(),
            in_dirty: Vec::new(),
            centre: None,
            only: Vec::new(),
            clash: None,
            forbidden: None,
            asked: Vec::new(),
            asks: 0,
            unread: Vec::new(),
            avoid: FxHashSet::default(),
            steps: 0,
            gens: 0,
            same_labels: RefCell::default(),
            probes: Cell::new(0),
            budget,
            cineq: FxHashMap::default(),
            touched: Vec::new(),
            recheck_all: false,
            undecided: None,
            count_memo: FxHashMap::default(),
            contains_memo: FxHashMap::default(),
            nominal_todo: Vec::new(),
            unconfirmed: false,
            named: Vec::new(),
            ni_nodes: FxHashMap::default(),
            eager_ni: false,
            scoped: false,
        }
    }

    /// Creates a root node.
    pub(crate) fn add_root(&mut self) -> Node {
        self.new_node(None)
    }

    /// Makes deriving `atom` at `node` a clash (the `¬B` of a subsumption test).
    pub(crate) fn forbid(&mut self, node: Node, atom: Atom) {
        self.forbidden = Some((node, atom, Dep::default()));
    }

    pub(crate) fn assert_concept(&mut self, n: Node, a: Atom) {
        self.add_concept(n, a, &Dep::default());
    }

    pub(crate) fn assert_role(&mut self, r: Role, a: Node, b: Node) {
        self.add_role(r, a, b, &Dep::default());
    }

    pub(crate) fn assert_different(&mut self, a: Node, b: Node) {
        self.add_ineq(a, b, &Dep::default());
    }

    pub(crate) fn assert_same(&mut self, a: Node, b: Node) {
        let (a, b) = (self.canonical(a), self.canonical(b));
        self.merge(a, b, &Dep::default());
    }

    /// Asserts the data property facts `r(a, v)`, given as (role, individual, the
    /// `OneOf(v)` atom, v). Each individual gets one concrete node per distinct value, and
    /// its nodes for different values are unequal.
    pub(crate) fn assert_data(&mut self, facts: &[(Role, Node, Atom, Value)]) {
        let mut nodes: FxHashMap<(Node, &Value), Node> = FxHashMap::default();
        let mut by_ind: FxHashMap<Node, Vec<Node>> = FxHashMap::default();
        for (r, a, atom, v) in facts {
            if self.over_budget() || self.nodes.len() > self.budget.max_nodes {
                return;
            }
            let a = self.canonical(*a);
            let y = match nodes.get(&(a, v)) {
                Some(&y) => y,
                None => {
                    let y = self.new_node_of(None, true);
                    self.add_concept(y, *atom, &Dep::default());
                    nodes.insert((a, v), y);
                    by_ind.entry(a).or_default().push(y);
                    y
                }
            };
            self.add_role(*r, a, y, &Dep::default());
        }
        let mut inds: Vec<Node> = by_ind.keys().copied().collect();
        inds.sort_unstable();
        // The pairwise inequalities are quadratic in an individual's values: charge them
        // before making them (`run` reports the exhaustion before using anything).
        let pairs = inds
            .iter()
            .map(|a| by_ind[a].len().saturating_mul(by_ind[a].len()) / 2)
            .fold(0usize, usize::saturating_add);
        if self.charge(pairs) || self.nodes.len() > self.budget.max_nodes {
            return;
        }
        for a in inds {
            let ys = by_ind[&a].clone();
            for (i, &y) in ys.iter().enumerate() {
                for &z in &ys[i + 1..] {
                    self.add_ineq(y, z, &Dep::default());
                }
            }
        }
    }

    /// After a satisfiable run, the distinct labels of the model's elements: the active
    /// abstract nodes not blocked (a directly blocked node has its blocker's label), each
    /// sorted. Each label state is reported once, the next time this is called.
    pub(crate) fn element_labels(&mut self) -> Vec<Vec<Atom>> {
        let mut out: Vec<Vec<Atom>> = Vec::new();
        for n in std::mem::take(&mut self.unread) {
            let n = n as usize;
            // A node may be in the list twice, or be gone.
            let new = |node: &mut NodeData| std::mem::take(&mut node.unread);
            if !self.nodes.get_mut(n).is_some_and(new) {
                continue;
            }
            let node = &self.nodes[n];
            // The run ended with a scan of every node.
            if node.active && !node.concrete && !self.scan.nodes[n].blocked {
                let mut l: Vec<Atom> = node.label.keys().copied().collect();
                l.sort_unstable();
                out.push(l);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The label of `n` is one [`element_labels`](Self::element_labels) has to look at.
    fn unread(&mut self, n: Node) {
        let node = &mut self.nodes[n as usize];
        if !node.unread {
            node.unread = true;
            self.unread.push(n);
        }
    }

    /// The node of the element asked for last.
    pub(crate) fn asked_node(&self) -> Node {
        self.asked.last().expect("a question was asked").node
    }

    /// The label of a root node after a satisfiable run: each atom, and whether it holds
    /// without depending on any branch choice.
    pub(crate) fn root_label(&self, n: Node) -> Vec<(Atom, bool)> {
        // A root a nominal merged into another node has that node's label; its facts hold
        // of `n` only given the merges on the way.
        let (s, dm) = self.canonical_dep(n);
        // What depends on nothing but the element itself is not a choice.
        let asked = self.asked.last().filter(|a| a.node == n).map(|a| a.dep);
        let given = |d: &Dep| d.items().iter().all(|&b| Some(b) == asked);
        let mut out: Vec<(Atom, bool)> = self.nodes[s as usize]
            .label
            .iter()
            .map(|(&a, d)| (a, given(&dm) && given(d)))
            .collect();
        out.sort_unstable();
        out
    }

    /// The node `n` was (transitively) merged into, or `n` itself.
    fn canonical(&self, mut n: Node) -> Node {
        while let Some((s, _)) = self.merges.get(&n) {
            n = *s;
        }
        n
    }

    /// [`canonical`](Self::canonical), with the branch points the merges on the way depend
    /// on: a fact found at the canonical node holds of `n` only given those merges.
    fn canonical_dep(&self, mut n: Node) -> (Node, Dep) {
        let mut d = Dep::default();
        while let Some((s, dd)) = self.merges.get(&n) {
            d = d.union(dd);
            n = *s;
        }
        (n, d)
    }

    /// Whether the run ended in (or started with) the eager attempt (see [`Tableau::run`]).
    pub(crate) fn eager(&self) -> bool {
        self.eager_ni
    }

    /// Skips the plain attempt: the run starts with the eager one.
    pub(crate) fn start_eager(&mut self) {
        self.eager_ni = true;
        self.scoped = true;
    }

    /// Whether the graph stays a model of the clauses with one more element, in `class` and
    /// not in `outside`. The graph must be one this returned `Ok` for, or [`run`](Self::run)
    /// returned `Ok(true)` for (or empty): a complete graph is where the search goes on, so
    /// that only what the element causes is left to do.
    ///
    /// The elements asked for before may stay in the graph, and each is taken out once the
    /// search shows that something fails because of it: `Ok(false)` depends on the new
    /// element alone. After `Ok(true)` the element is one of the graph's; after `Ok(false)`
    /// it is gone. After an error the graph is of no more use, and the question is open: there
    /// is no second attempt here, and no search for a model that can be confirmed.
    pub(crate) fn ask(
        &mut self,
        class: Atom,
        outside: Option<Atom>,
        avoid: FxHashSet<Atom>,
        max_steps: u64,
    ) -> Result<bool, Stop> {
        (self.steps, self.budget.max_steps) = (0, max_steps);
        self.probes.set(0);
        self.avoid = avoid;
        let back = self.here();
        self.asked.push(Asked {
            dep: ASKED + self.asks,
            class,
            outside,
            node: 0,
            mark: 0,
            back,
        });
        self.asks += 1;
        self.place();
        let r = self.run_inner();
        self.forbidden = None;
        if r == Ok(false) {
            let gone = self.asked.pop().expect("pushed above");
            self.go_back(gone.back);
        }
        r
    }

    /// Whether [`ask`](Self::ask) can go on from this graph: not where a branch was closed
    /// without a clash, since what fails then may fail only because of that.
    pub(crate) fn askable(&self) -> bool {
        !self.unconfirmed
            && self.undecided.is_none()
            && self.nodes.len() < self.budget.max_nodes / 2
    }

    /// Adds the element asked for last.
    fn place(&mut self) {
        let mark = self.trail.len();
        let node = self.add_root();
        let asked = self.asked.last_mut().expect("a question is open");
        (asked.node, asked.mark) = (node, mark);
        let (class, dep) = (asked.class, Dep::single(asked.dep));
        self.forbidden = asked.outside.map(|b| (node, b, dep.clone()));
        self.add_concept(node, class, &dep);
    }

    /// Whether the elements asked for that `d` depends on may still be in the graph.
    fn still_asked(&self, d: &Dep) -> bool {
        let items = d.items().iter();
        let mut asked = items.filter(|&&b| (ASKED..UNCERTAIN).contains(&b));
        asked.all(|&b| self.asked.iter().any(|a| a.dep == b))
    }

    /// Going back to the branch point `at` removed the element asked for last, and maybe others
    /// before it: adds it again. `kept` is what the facts added since depend on.
    fn place_again(&mut self, at: Back, kept: &Dep) {
        let current = self.asked.pop().expect("a question is open");
        let gone = |a: &Asked| a.back.mark > at.mark;
        // Where an element caused some of those facts, only the branch point as it was at first
        // has nothing that depends on it.
        self.asked.retain(|a| !gone(a) || kept.contains(a.dep));
        for a in self.asked.iter_mut().filter(|a| gone(a)) {
            a.back = at.clone();
        }
        let back = match (gone(&current), kept.contains(current.dep)) {
            (false, _) => current.back,
            (true, true) => at,
            (true, false) => self.here(),
        };
        self.asked.push(Asked { back, ..current });
        self.place();
    }

    /// The state now.
    fn here(&self) -> Back {
        Back {
            mark: self.trail.len(),
            level: self.branches.len(),
            queued: self.queued_nodes(),
            nominals: self.nominal_todo.clone(),
            choice: None,
        }
    }

    /// Restores the state `back`.
    fn go_back(&mut self, back: Back) {
        self.branches.truncate(back.level);
        self.undo_to(back.mark);
        self.requeue(back.queued, &back.nominals);
        if let Some(choice) = back.choice {
            self.open(choice);
        }
    }

    /// Takes the latest element out that `clash`, which depends on no branch point, depends
    /// on, but not the one asked for last; `false` when there is none.
    fn withdraw(&mut self, clash: &Dep) -> bool {
        let Some((_, earlier)) = self.asked.split_last() else {
            return false;
        };
        let Some(i) = earlier.iter().rposition(|a| clash.contains(a.dep)) else {
            let asked = self.asked.last().map(|a| a.dep);
            debug_assert!(
                clash
                    .items()
                    .iter()
                    .all(|&b| b == UNCERTAIN || Some(b) == asked),
                "a clash depends on an element that is gone"
            );
            return false;
        };
        let gone = self.asked.remove(i);
        self.asked
            .retain(|a| a.back.mark < gone.back.mark || a.dep == ASKED + self.asks - 1);
        let mark = gone.back.mark;
        self.go_back(gone.back);
        // The element asked for came later: it is added again to what is left.
        let here = self.here();
        let asked = self.asked.last_mut().expect("a question is open");
        if asked.back.mark >= mark {
            asked.back = here;
        }
        self.place();
        true
    }

    /// Runs the calculus to completion: `Ok(true)` when a clash-free complete graph was
    /// built, `Ok(false)` when every branch closed on a clash.
    ///
    /// With nominals and at-most restrictions there are two ways to go about it. The plain
    /// attempt merges the neighbours an at-most restriction at a root counts as usual. The
    /// eager one applies the NI-rule to those merges too (`eager_ni`, as HermiT does), which
    /// settles graphs whose merges at a root would otherwise keep joining parts of the tree,
    /// but slows some that the plain attempt decides. It also chooses an at-most filler's
    /// superset atom only where the restriction counts ([`Clause::scoped`]), and tries
    /// disjuncts in clause order, where the plain one tries those refuted least often first
    /// ([`disjuncts`](Self::disjuncts)): each order gets stuck on ontologies the other
    /// settles. So they take turns, each from the start and with more steps than the last
    /// time, until one has an answer: what the other spends stays in proportion to what the
    /// answer takes, whatever the budget is.
    pub(crate) fn run(&mut self) -> Result<bool, Stop> {
        let full = self.budget.max_steps;
        // A budget already spent (by loading the ABox, say) is left to the run to report.
        if !self.index.two_attempts() || self.eager_ni || self.work() >= full {
            return self.run_inner();
        }
        let start = self.clone();
        let mut steps = FIRST_ATTEMPT;
        // An attempt that could not confirm its model would end the same way again.
        let mut open = [true, true];
        loop {
            for eager in [false, true] {
                if !open[usize::from(eager)] {
                    continue;
                }
                let done = self.work();
                let left = full.saturating_sub(done);
                // With two attempts left, the plain one never gets more than a third.
                let limit = match open {
                    [true, true] if !eager => steps.min(left / 3),
                    [true, true] if steps < left / 2 => steps,
                    _ => left,
                };
                *self = start.clone();
                self.probes.set(self.probes.get() + (done - start.work()));
                self.budget.max_steps = done + limit;
                if eager {
                    self.start_eager();
                }
                let r = self.run_inner();
                self.budget.max_steps = full;
                match r {
                    Err(Stop::Unconfirmed) => open[usize::from(eager)] = false,
                    Err(Stop::Exhausted) if limit < left => {}
                    _ => return r,
                }
                if open == [false, false] {
                    return r;
                }
            }
            steps *= 4;
        }
    }

    fn run_inner(&mut self) -> Result<bool, Stop> {
        loop {
            if self.over_budget() || self.nodes.len() > self.budget.max_nodes {
                return Err(Stop::Exhausted);
            }
            if let Some(d) = self.clash.take() {
                if !self.backtrack(d) {
                    return match self.undecided.take() {
                        Some(atoms) => Err(Stop::Undecided(self.data_axioms(&atoms))),
                        None if self.unconfirmed => Err(Stop::Unconfirmed),
                        None => Ok(false),
                    };
                }
                continue;
            }
            if let Some(n) = self.nominal_todo.pop() {
                self.merge_nominal(n);
                continue;
            }
            if let Some(x) = self.dirty.pop() {
                self.in_dirty[x as usize] = false;
                let only = self.only[x as usize].take();
                if self.nodes[x as usize].active {
                    self.centre = Some(x);
                    self.match_node(x, only.as_deref());
                    self.centre = None;
                }
                continue;
            }
            if self.recheck_all || !self.touched.is_empty() {
                self.datatype_check();
                continue;
            }
            if !self.queue.is_empty() {
                if let Some(choice) = self.fewest_alternatives() {
                    self.open(choice);
                }
                continue;
            }
            if let Some(inst) = self.pending.pop() {
                self.trail.push(Undo::PendingPop(inst.clone()));
                if self.valid(&inst) && !self.satisfied(&inst) {
                    self.branch(inst);
                }
                continue;
            }
            // Every time on a small graph, else every so many nodes, and always on one that is
            // complete: a full check costs as much as the graph is large.
            #[cfg(debug_assertions)]
            let every = self.nodes.len() / 64 + 1;
            #[cfg(debug_assertions)]
            if self.nodes.len().is_multiple_of(every) {
                self.assert_saturated();
            }
            if self.expand() {
                continue;
            }
            #[cfg(debug_assertions)]
            self.assert_saturated();
            match self.apply_keys() {
                KeyStep::Merged => continue,
                KeyStep::Unsure => {
                    self.close_unconfirmed()?;
                    continue;
                }
                KeyStep::Done => {}
            }
            let unravels = self.unravels();
            if self.over_budget() {
                // The confirmation itself ran out: no verdict.
                return Err(Stop::Exhausted);
            }
            match unravels {
                Ok(()) => return Ok(true),
                Err(Some((s, w, ni, deps))) => {
                    self.open(Choice::Ni { s, w, ni, deps });
                }
                Err(None) => self.close_unconfirmed()?,
            }
        }
    }

    /// Closes a complete branch that is not a verdict either way, on every choice made so
    /// far (chronological backtracking), so the search looks for a branch that is.
    fn close_unconfirmed(&mut self) -> Result<(), Stop> {
        if !self.asked.is_empty() {
            return Err(Stop::Unconfirmed);
        }
        self.unconfirmed = true;
        let mut all: Vec<u32> = (0..self.branches.len() as u32).collect();
        all.push(UNCERTAIN);
        self.set_clash(Dep::from_sorted(all));
        Ok(())
    }

    /// Marks `n` as a named individual's node (keys apply to named individuals only).
    pub(crate) fn mark_named(&mut self, n: Node) {
        self.named.push(n);
    }

    /// The key rule, on a complete graph: two named individuals in a key's class that share
    /// a named value on every object property and a value on every data property of the key
    /// are merged. A data value is known only when its node is fixed to one literal; a pair
    /// that might share an unfixed value is [`KeyStep::Unsure`].
    fn apply_keys(&mut self) -> KeyStep {
        if self.c.keys.is_empty() {
            return KeyStep::Done;
        }
        // A named individual's canonical node stands for it only given the merges on the way
        // (one unit per individual and per merge followed).
        let mut named: Vec<(Node, Dep)> = Vec::with_capacity(self.named.len());
        for &n in &self.named {
            let (mut n, mut d) = (n, Dep::default());
            if self.probe() {
                return KeyStep::Merged;
            }
            while let Some((s, ds)) = self.merges.get(&n) {
                if self.probe() {
                    return KeyStep::Merged;
                }
                d = d.union(ds);
                n = *s;
            }
            if self.nodes[n as usize].active {
                named.push((n, d));
            }
        }
        // Sorting, `n log n` units, charged before it runs.
        let m = named.len();
        if self.charge(m.saturating_mul(m.max(2).ilog2() as usize)) {
            return KeyStep::Merged;
        }
        named.sort_unstable_by_key(|&(n, _)| n);
        named.dedup_by_key(|&mut (n, _)| n);
        let (mut unsure, mut merged) = (false, false);
        for key in &self.c.keys {
            // The member scan, one unit per named individual, charged before it runs.
            if self.charge(named.len()) {
                // `run` reports the exhaustion before using anything.
                return KeyStep::Merged;
            }
            let members: Vec<(Node, Dep)> = named
                .iter()
                .filter_map(|(n, dn)| match key.class {
                    None => Some((*n, dn.clone())),
                    Some(a) => self.nodes[*n as usize]
                        .label
                        .get(&a)
                        .map(|d| (*n, d.union(dn))),
                })
                .collect();
            // Each member's values on the key's data properties, read once per key (one unit
            // per entry, besides the scans).
            let mut values: Vec<Vec<DataValues>> = Vec::with_capacity(members.len());
            for &(x, _) in &members {
                let mut row = Vec::with_capacity(key.data.len());
                for &d in &key.data {
                    if self.probe() {
                        return KeyStep::Merged;
                    }
                    row.push(self.data_values(d, x));
                    if self.over_budget() {
                        return KeyStep::Merged;
                    }
                }
                values.push(row);
            }
            let n = members.len();
            let index = self.key_index(&values);
            if self.over_budget() {
                return KeyStep::Merged;
            }
            // Pairs in order, built one `i` at a time. Every identified pair is merged in the
            // same round: the values read stay true of a survivor, and a pair with a member
            // merged away waits for the next round, which rereads the values.
            for i in 0..n {
                if !self.nodes[members[i].0 as usize].active {
                    continue;
                }
                let partners: Box<dyn Iterator<Item = usize>> = match &index {
                    Some(index) => Box::new(self.key_partners(index, &values, i).into_iter()),
                    None => Box::new(i + 1..n),
                };
                if self.over_budget() {
                    return KeyStep::Merged;
                }
                for j in partners {
                    let ((x, dx), (y, dy)) = (&members[i], &members[j]);
                    // A pair scans the named individuals once per object property.
                    if self.charge(1 + key.roles.len() * named.len()) {
                        return KeyStep::Merged;
                    }
                    if !self.nodes[*x as usize].active || !self.nodes[*y as usize].active {
                        continue;
                    }
                    let shared = self.key_shared(key, *x, *y, &named, &values[i], &values[j]);
                    if self.over_budget() {
                        // The value comparisons ran out of budget part way.
                        return KeyStep::Merged;
                    }
                    match shared {
                        Shared::No => {}
                        Shared::Maybe => unsure = true,
                        Shared::Yes(d) => {
                            let d = d.union(dx).union(dy);
                            self.merge(*x, *y, &d);
                            merged = true;
                            if self.clash.is_some() {
                                return KeyStep::Merged;
                            }
                        }
                    }
                }
            }
        }
        if merged {
            KeyStep::Merged
        } else if unsure {
            KeyStep::Unsure
        } else {
            KeyStep::Done
        }
    }

    /// The members by each fixed value of a key's first data property (ascending), and those
    /// with a value not fixed there (ascending). `None` for a key without data properties,
    /// whose every pair is a candidate. One unit per value indexed.
    fn key_index<'v>(&self, values: &'v [Vec<DataValues>]) -> Option<KeyIndex<'v>> {
        if values.first().is_none_or(|v| v.is_empty()) {
            return None;
        }
        let mut index = KeyIndex::default();
        for (i, v) in values.iter().enumerate() {
            let (fixed, open) = &v[0];
            if self.charge(fixed.len()) {
                break;
            }
            for (value, _) in fixed {
                // Once per member, though several neighbours may carry the value.
                let ms = index.by_value.entry(value).or_default();
                if ms.last() != Some(&i) {
                    ms.push(i);
                }
            }
            if *open {
                index.unfixed.push(i);
            }
        }
        Some(index)
    }

    /// The members `j > i`, ascending and once each, that might share a value with member
    /// `i` on the key's first data property: those sharing a fixed value, and those with an
    /// unfixed value on one side and any value on the other. Others share no value there,
    /// so [`key_shared`](Self::key_shared) would answer [`Shared::No`]. One unit per
    /// value of `i` and per partner generated (charged before it is), and `m log m` for sorting `m` of them; empty
    /// once the budget is spent.
    fn key_partners(
        &self,
        index: &KeyIndex<'_>,
        values: &[Vec<DataValues>],
        i: usize,
    ) -> Vec<usize> {
        let mut js = Vec::new();
        let (fixed, open) = &values[i][0];
        let mut seen: FxHashSet<&Value> = FxHashSet::default();
        for (value, _) in fixed {
            // Each distinct value once (a merged individual keeps its duplicates' values).
            if self.probe() {
                return Vec::new();
            }
            if !seen.insert(value) {
                continue;
            }
            let ms = index.by_value.get(value).map_or(&[][..], Vec::as_slice);
            for &j in &ms[ms.partition_point(|&j| j <= i)..] {
                if self.probe() {
                    return Vec::new();
                }
                js.push(j);
            }
        }
        if *open {
            // An unfixed value may equal any value, fixed or not, on the other side.
            for (j, v) in values.iter().enumerate().skip(i + 1) {
                if self.probe() {
                    return Vec::new();
                }
                if v[0].1 || !v[0].0.is_empty() {
                    js.push(j);
                }
            }
        } else if !fixed.is_empty() {
            let us = &index.unfixed[index.unfixed.partition_point(|&j| j <= i)..];
            for &j in us {
                if self.probe() {
                    return Vec::new();
                }
                js.push(j);
            }
        }
        let m = js.len();
        if self.charge(m.saturating_mul(m.max(2).ilog2() as usize)) {
            return Vec::new();
        }
        js.sort_unstable();
        js.dedup();
        js
    }

    /// Whether `x` and `y` share a value on every property of `key`, and on what.
    fn key_shared(
        &self,
        key: &Key,
        x: Node,
        y: Node,
        named: &[(Node, Dep)],
        values_x: &[DataValues],
        values_y: &[DataValues],
    ) -> Shared {
        let mut deps = Dep::default();
        for &r in &key.roles {
            let z = named
                .iter()
                .find(|&&(z, _)| self.has_role(r, x, z) && self.has_role(r, y, z));
            match z {
                Some((z, dz)) => {
                    deps = deps.union(
                        &self
                            .role_dep(r, x, *z)
                            .union(&self.role_dep(r, y, *z))
                            .union(dz),
                    )
                }
                None => return Shared::No,
            }
        }
        let mut maybe = false;
        for ((vx, ux), (vy, uy)) in values_x.iter().zip(values_y) {
            let (ux, uy) = (*ux, *uy);
            // Comparing the two value lists through a hash map of one of them, and one unit
            // for the property itself (its lists may be empty).
            if self.charge(1 + vx.len() + vy.len()) {
                return Shared::Maybe;
            }
            let by_value: FxHashMap<&Value, &Dep> = vx.iter().map(|(v, da)| (v, da)).collect();
            let common = vy
                .iter()
                .find_map(|(w, db)| by_value.get(w).map(|da| da.union(db)));
            match common {
                Some(dv) => deps = deps.union(&dv),
                // An unfixed value on one side may equal any value on the other.
                None if (ux && (uy || !vy.is_empty())) || (uy && !vx.is_empty()) => maybe = true,
                None => return Shared::No,
            }
        }
        if maybe {
            Shared::Maybe
        } else {
            Shared::Yes(deps)
        }
    }

    /// The `d`-values of `x`: those of concrete neighbours fixed to one literal (with what
    /// that depends on), and whether some neighbour's value is not fixed.
    fn data_values(&self, d: Role, x: Node) -> DataValues {
        let mut fixed = Vec::new();
        let mut unfixed = false;
        for &n in self.nodes[x as usize].adj.keys() {
            let node = &self.nodes[n as usize];
            // One unit per neighbour, and one per label entry of a matching one.
            if self.probe() {
                break;
            }
            if !node.active || !node.concrete || !self.has_role(d, x, n) {
                continue;
            }
            if self.charge(node.label.len()) {
                break;
            }
            let one = node
                .label
                .iter()
                .find_map(|(&a, da)| match self.c.atoms[a as usize] {
                    AtomKind::Data(i) => match &self.c.data[i as usize] {
                        DataRangeExpr::OneOf(vs) if vs.len() == 1 => {
                            Some((vs[0].clone(), da.clone()))
                        }
                        _ => None,
                    },
                    _ => None,
                });
            match one {
                Some((v, da)) => fixed.push((v, da.union(&self.role_dep(d, x, n)))),
                None => unfixed = true,
            }
        }
        (fixed, unfixed)
    }

    fn over_budget(&self) -> bool {
        self.steps.saturating_add(self.probes.get()) > self.budget.max_steps
    }

    /// Counts one unit of inner work; `true` when the budget is spent and the caller should
    /// stop (`run` then reports [`Exhausted`] before using any partial result).
    fn probe(&self) -> bool {
        self.charge(1)
    }

    /// Counts `n` units of inner work; `true` when the budget is spent.
    fn charge(&self, n: usize) -> bool {
        self.probes.set(self.probes.get().saturating_add(n as u64));
        self.over_budget()
    }

    /// The work done so far (steps plus inner work), in budget units.
    pub(crate) fn work(&self) -> u64 {
        self.steps.saturating_add(self.probes.get())
    }

    // ---- facts ------------------------------------------------------------------------

    fn new_node(&mut self, parent: Option<Node>) -> Node {
        self.new_node_of(parent, false)
    }

    fn new_node_of(&mut self, parent: Option<Node>, concrete: bool) -> Node {
        let n = self.nodes.len() as Node;
        self.gens += 1;
        self.nodes.push(NodeData {
            parent,
            root: parent.is_none(),
            concrete,
            active: true,
            label: FxHashMap::default(),
            label_hash: 0,
            label_gen: self.gens,
            unread: false,
            adj: FxHashMap::default(),
            children: Vec::new(),
        });
        if let Some(p) = parent {
            self.nodes[p as usize].children.push(n);
        }
        self.in_dirty.push(false);
        self.only.push(None);
        self.trail.push(Undo::NewNode);
        self.steps += 1;
        self.mark(n);
        if concrete {
            self.touched.push(n);
        } else {
            self.unread(n);
        }
        n
    }

    fn mark(&mut self, n: Node) {
        self.only[n as usize] = None;
        if !self.in_dirty[n as usize] {
            self.in_dirty[n as usize] = true;
            self.dirty.push(n);
        }
    }

    /// Queues `n` for the clauses that can use `g`.
    fn mark_for(&mut self, n: Node, g: Gain) {
        if !self.in_dirty[n as usize] {
            self.in_dirty[n as usize] = true;
            self.only[n as usize] = Some(vec![g]);
            self.dirty.push(n);
        } else if let Some(gains) = &mut self.only[n as usize] {
            gains.push(g);
        }
    }

    fn set_clash(&mut self, d: Dep) {
        if self.clash.is_none() {
            self.clash = Some(d);
        }
    }

    fn add_concept(&mut self, n: Node, a: Atom, d: &Dep) {
        let node = &mut self.nodes[n as usize];
        if node.label.contains_key(&a) {
            return;
        }
        node.label.insert(a, d.clone());
        node.label_hash = node.label_hash.wrapping_add(atom_hash(a));
        self.gens += 1;
        node.label_gen = self.gens;
        if node.concrete {
            self.touched.push(n);
        } else {
            self.unread(n);
        }
        self.unsettle(n);
        self.trail.push(Undo::Concept(n, a));
        self.steps += 1;
        if let Some((f, fa, given)) = &self.forbidden {
            let (cf, df) = self.canonical_dep(*f);
            if *fa == a && cf == n {
                self.set_clash(d.union(&df).union(given));
            }
        }
        if matches!(self.c.atoms[a as usize], AtomKind::Nominal(_)) {
            self.nominal_todo.push(n);
        }
        if !self.index.by_x_body[a as usize].is_empty() {
            self.mark_for(n, Gain::Atom(a));
        }
        if self.index.by_y_body[a as usize].is_empty() {
            return;
        }
        let nbs: Vec<Node> = self.nodes[n as usize].adj.keys().copied().collect();
        for m in nbs {
            if self.nodes[m as usize].active {
                self.mark_for(m, Gain::NeighbourAtom(a));
            }
        }
    }

    /// The nominal rule: a node labelled `{a}` is `a`'s node, so it is merged into it.
    fn merge_nominal(&mut self, n: Node) {
        if !self.nodes[n as usize].active {
            // Merged away: its labels moved to the node it was merged into, which is queued
            // in turn if it gained a nominal.
            return;
        }
        let mut found: Option<(Node, Dep)> = None;
        for (&a, d) in &self.nodes[n as usize].label {
            if let AtomKind::Nominal(i) = self.c.atoms[a as usize] {
                let (s, ds) = self.canonical_dep(i as Node);
                if s != n {
                    found = Some((s, d.union(&ds)));
                    break;
                }
            }
        }
        self.charge(self.nodes[n as usize].label.len());
        if let Some((s, d)) = found {
            self.merge(n, s, &d);
            // `n` may have survived (a root with a smaller id) and carry another nominal.
            if self.nodes[n as usize].active {
                self.nominal_todo.push(n);
            }
        }
    }

    /// Whether `a` has an `r`-edge to `b`: one lookup, however many roles the edge carries.
    fn has_role(&self, r: Role, a: Node, b: Node) -> bool {
        let key = if r.inv { (r.idx, b, a) } else { (r.idx, a, b) };
        self.roles.contains_key(&key)
    }

    fn role_dep(&self, r: Role, a: Node, b: Node) -> Dep {
        let key = if r.inv { (r.idx, b, a) } else { (r.idx, a, b) };
        self.roles.get(&key).cloned().unwrap_or_default()
    }

    fn add_role(&mut self, r: Role, a: Node, b: Node, d: &Dep) {
        let supers = self.c.supers(r).to_vec();
        for s in supers {
            self.add_base_role(s, a, b, d);
        }
    }

    fn add_base_role(&mut self, r: Role, a: Node, b: Node, d: &Dep) {
        let (from, to) = if r.inv { (b, a) } else { (a, b) };
        let key = (r.idx, from, to);
        if self.roles.contains_key(&key) {
            return;
        }
        self.roles.insert(key, d.clone());
        let fwd = Role {
            idx: r.idx,
            inv: false,
        };
        if self.joins_trees(from, to) && !self.nodes[from as usize].adj.contains_key(&to) {
            self.off_tree.push((from, to));
        }
        self.nodes[from as usize]
            .adj
            .entry(to)
            .or_default()
            .push(fwd);
        self.nodes[to as usize]
            .adj
            .entry(from)
            .or_default()
            .push(fwd.inverse());
        // An at-least restriction that is met stays met when a node gains a neighbour, and
        // blocking looks at no edges but those between parent and child, for the child.
        let parent = |n: Node| self.nodes[n as usize].parent;
        if parent(from) == Some(to) || parent(to) == Some(from) {
            self.unsettle(from.max(to));
        }
        self.trail.push(Undo::Role(r.idx, from, to));
        self.steps += 1;
        if from == to {
            // A self-loop also matches `R(x, x)` body atoms.
            self.mark(from);
        } else {
            self.mark_for(from, Gain::Edge(fwd));
            self.mark_for(to, Gain::Edge(fwd.inverse()));
        }
    }

    /// Whether an edge between `a` and `b` is neither one of a tree nor one between roots.
    fn joins_trees(&self, a: Node, b: Node) -> bool {
        let (na, nb) = (&self.nodes[a as usize], &self.nodes[b as usize]);
        a != b && na.parent != Some(b) && nb.parent != Some(a) && !(na.root && nb.root)
    }

    fn add_ineq(&mut self, a: Node, b: Node, d: &Dep) {
        if a == b {
            self.set_clash(d.clone());
            return;
        }
        let key = (a.min(b), a.max(b));
        if self.ineq.contains_key(&key) {
            return;
        }
        self.ineq.insert(key, d.clone());
        self.ineq_of.entry(a).or_default().push(b);
        self.ineq_of.entry(b).or_default().push(a);
        if self.nodes[a as usize].concrete {
            self.cineq.entry(a).or_default().push(b);
            self.cineq.entry(b).or_default().push(a);
            self.touched.push(a);
            self.touched.push(b);
        }
        self.trail.push(Undo::Ineq(key.0, key.1));
        self.steps += 1;
    }

    fn merge(&mut self, a: Node, b: Node, d: &Dep) {
        if a == b {
            return;
        }
        let (ra, rb) = (self.nodes[a as usize].root, self.nodes[b as usize].root);
        let (s, t) = match (ra, rb) {
            (true, false) => (a, b),
            (false, true) => (b, a),
            _ => (a.min(b), a.max(b)),
        };
        if let Some(di) = self.ineq.get(&(s.min(t), s.max(t))) {
            let clash = d.union(di);
            self.set_clash(clash);
            return;
        }
        if let Some((f, fa, given)) = &self.forbidden {
            // The forbidden node becomes `s`: a forbidden atom `s` already has is a clash.
            let (cf, df) = self.canonical_dep(*f);
            if cf == t {
                if let Some(ds) = self.nodes[s as usize].label.get(fa) {
                    let clash = d.union(ds).union(&df).union(given);
                    self.set_clash(clash);
                    return;
                }
            }
        }
        self.prune_descendants(t);
        let label: Vec<(Atom, Dep)> = self.nodes[t as usize]
            .label
            .iter()
            .map(|(&a, dd)| (a, dd.union(d)))
            .collect();
        let edges: Vec<(Node, Vec<Role>)> = self.nodes[t as usize]
            .adj
            .iter()
            .map(|(&n, rs)| (n, rs.clone()))
            .collect();
        let apart = self.ineq_of.get(&t).map(Vec::as_slice).unwrap_or(&[]);
        self.charge(apart.len());
        let ineqs: Vec<(Node, Dep)> = apart
            .iter()
            .map(|&n| (n, self.ineq[&(n.min(t), n.max(t))].union(d)))
            .collect();
        self.deactivate(t);
        self.merges.insert(t, (s, d.clone()));
        self.trail.push(Undo::Merge(t));
        for (a, dd) in label {
            self.add_concept(s, a, &dd);
        }
        for (n, rs) in edges {
            if n != t && !self.nodes[n as usize].active {
                continue;
            }
            let target = if n == t { s } else { n };
            for r in rs {
                let dd = self.role_dep(r, t, n).union(d);
                self.add_base_role(r, s, target, &dd);
            }
        }
        for (n, dd) in ineqs {
            if self.nodes[n as usize].active {
                self.add_ineq(s, n, &dd);
            }
        }
        // What `s` and its neighbours can match anew comes from the atoms and edges `s`
        // gained, each queued as it was added: losing `t` matches nothing new.
    }

    fn deactivate(&mut self, n: Node) {
        self.unsettle_around(n);
        self.nodes[n as usize].active = false;
        self.trail.push(Undo::Deactivate(n));
    }

    /// Deactivates `t`'s descendants: work proportional to the subtree.
    fn prune_descendants(&mut self, t: Node) {
        let mut stack = vec![t];
        while let Some(u) = stack.pop() {
            let children = &self.nodes[u as usize].children;
            self.charge(children.len());
            let children: Vec<Node> = children
                .iter()
                .copied()
                .filter(|&n| self.nodes[n as usize].active)
                .collect();
            for n in children {
                self.deactivate(n);
                stack.push(n);
            }
        }
    }

    // ---- Hyp-rule ---------------------------------------------------------------------

    fn candidates(&self, x: Node) -> Vec<u32> {
        let node = &self.nodes[x as usize];
        let mut out: Vec<u32> = self.index.unconditional.clone();
        for &a in node.label.keys() {
            out.extend_from_slice(&self.index.by_x_atom[a as usize]);
        }
        self.charge(out.len());
        if !self.index.by_role.is_empty() {
            for (&n, rs) in &node.adj {
                if !self.nodes[n as usize].active {
                    continue;
                }
                for r in rs {
                    if let Some(cs) = self.index.by_role.get(r) {
                        out.extend_from_slice(cs);
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn match_node(&mut self, x: Node, only: Option<&[Gain]>) {
        // Every clause is about an abstract central node (data facts are read from it).
        if self.nodes[x as usize].concrete {
            return;
        }
        let cands = match only {
            None => self.candidates(x),
            Some(gains) => {
                let mut out: Vec<u32> = Vec::new();
                for g in gains {
                    out.extend_from_slice(match *g {
                        Gain::Atom(a) => &self.index.by_x_body[a as usize],
                        Gain::NeighbourAtom(a) => &self.index.by_y_body[a as usize],
                        Gain::Edge(r) => self.index.by_body_role.get(&r).map_or(&[], |v| v),
                    });
                }
                out.sort_unstable();
                out.dedup();
                self.charge(gains.len() + out.len());
                out
            }
        };
        let mut found = Vec::new();
        let mut counted = Vec::new();
        for ci in cands {
            if self.index.counted[ci as usize].is_none() {
                self.match_clause(ci, x, &mut found);
            } else if !self.queued.contains(&(ci, x)) && self.is_unmet(ci, x) {
                counted.push(ci);
            }
        }
        for ci in counted {
            if self.c.clauses[ci as usize].head.len() > 1 {
                self.queue.push((ci, x));
                self.queued.insert((ci, x));
                self.trail.push(Undo::Queue);
                continue;
            }
            // `≤1 R.A` and nothing else: all the neighbours it counts are merged.
            while !self.over_budget() && self.clash.is_none() {
                let Some(inst) = self.unmet(ci, x) else {
                    break;
                };
                self.apply_only_head(&inst);
            }
        }
        for inst in found {
            if self.clash.is_some() {
                return;
            }
            if !self.valid(&inst) || self.satisfied(&inst) {
                continue;
            }
            let head = &self.c.clauses[inst.clause as usize].head;
            match head.len() {
                0 => self.set_clash(inst.deps.clone()),
                1 => self.apply_only_head(&inst),
                _ => {
                    self.pending.push(inst);
                    self.trail.push(Undo::PendingPush);
                }
            }
        }
    }

    /// Applies a match of a clause with a single head atom.
    fn apply_only_head(&mut self, inst: &Instance) {
        match self.ni_trigger(inst) {
            Some(choice) => self.open(choice),
            None => {
                let h = self.c.clauses[inst.clause as usize].head[0].clone();
                self.apply(inst, &h, &inst.deps.clone());
            }
        }
    }

    /// Debug builds: with nothing queued, a full match at every node, which lists the matches
    /// of counted clauses too, finds none that the queued (delta) matching and the counting
    /// left unsatisfied. The check counts no work, so the budget sees the same run as a
    /// release build.
    #[cfg(debug_assertions)]
    fn assert_saturated(&self) {
        if self.clash.is_some() || !self.dirty.is_empty() || !self.pending.is_empty() {
            return;
        }
        // The check's own work starts from zero, so it is cut off only by a spent step budget.
        let probes = self.probes.replace(0);
        for x in 0..self.nodes.len() as Node {
            let node = &self.nodes[x as usize];
            if !node.active || node.concrete {
                continue;
            }
            let mut found = Vec::new();
            for ci in self.candidates(x) {
                self.match_clause(ci, x, &mut found);
            }
            if self.over_budget() {
                // A cut-off match proves nothing.
                break;
            }
            for inst in found {
                // A data value may be in a range its label only implies.
                let head = &self.c.clauses[inst.clause as usize].head;
                let implied = head.iter().any(
                    |h| matches!(*h, Head::Concept(a, v) if self.is_in(Self::var(&inst, v), a)),
                );
                assert!(
                    !self.valid(&inst) || implied || self.satisfied(&inst),
                    "delta matching missed clause {} at {:?}",
                    inst.clause,
                    inst.nodes
                );
            }
        }
        self.probes.set(probes);
    }

    /// What clause `ci`'s body atoms about the central node alone depend on at `x`; `None`
    /// when one of them fails, or when a head disjunct about `x` alone holds and so satisfies
    /// every match (of a clause with neighbour variables).
    fn match_centre(&self, ci: u32, x: Node) -> Option<Dep> {
        let cl = &self.c.clauses[ci as usize];
        if cl.scoped.is_some_and(|scoped| scoped != self.scoped) {
            return None;
        }
        let node = &self.nodes[x as usize];
        let mut deps = Dep::default();
        for a in &cl.body_x {
            deps = deps.union(node.label.get(a)?);
        }
        for &r in &cl.body_self {
            if !self.has_role(r, x, x) {
                return None;
            }
            deps = deps.union(&self.role_dep(r, x, x));
        }
        let at_x = |h: &Head| match *h {
            Head::Concept(a, Var::X) => node.label.contains_key(&a),
            Head::SelfLoop(r) => self.has_role(r, x, x),
            _ => false,
        };
        (cl.n_y == 0 || !cl.head.iter().any(at_x)).then_some(deps)
    }

    fn match_clause(&self, ci: u32, x: Node, found: &mut Vec<Instance>) {
        if let Some(deps) = self.match_centre(ci, x) {
            self.match_ys(ci, 0, &mut vec![x], deps, found);
        }
    }

    /// The neighbours of `x` that can bind factor `f` of clause `ci` in an unsatisfied match,
    /// oldest first; none when they are too few (one unit per four neighbours looked at).
    fn counted(&self, ci: u32, f: &Factor, x: Node) -> Vec<Node> {
        let (roles, atoms, _) = &self.index.ys[ci as usize][f.first as usize];
        let adj = &self.nodes[x as usize].adj;
        self.charge(1 + adj.len() / 4);
        let mut out: Vec<Node> = adj
            .iter()
            .filter(|&(&n, rs)| {
                let node = &self.nodes[n as usize];
                node.active
                    && roles.iter().all(|r| rs.contains(r))
                    && atoms.iter().all(|a| node.label.contains_key(a))
                    && !f.settled_by.iter().any(|a| node.label.contains_key(a))
            })
            .map(|(&n, _)| n)
            .collect();
        let few = usize::from(f.count);
        if out.len() >= few {
            // Only now, as this asks the datatype oracle.
            out.retain(|&n| !f.settled_by.iter().any(|&a| self.is_in(n, a)));
        }
        if out.len() < few {
            return Vec::new();
        }
        out.sort_unstable();
        out
    }

    /// Whether `n` is in `a`: labelled with it, or a data value whose label implies it.
    fn is_in(&self, n: Node, a: Atom) -> bool {
        let node = &self.nodes[n as usize];
        node.label.contains_key(&a) || (node.concrete && self.within(n, a, false))
    }

    /// Whether every value the label of concrete node `n` allows is in data range `a`
    /// (outside it with `outside`); `false` when the oracle cannot tell. The work counted is
    /// the same whether the answer is remembered or not: a debug check may have asked first.
    fn within(&self, n: Node, a: Atom, outside: bool) -> bool {
        let mut label: Vec<Atom> = self.nodes[n as usize].label.keys().copied().collect();
        label.sort_unstable();
        self.charge(1 + label.len());
        let key = (label, a, outside);
        if let Some(&w) = self.index.within_memo.borrow().get(&key) {
            return w;
        }
        let mut ranges: Vec<DataRangeExpr> = key.0.iter().map(|&b| self.expr(b).clone()).collect();
        let mut without = vec![self.expr(a).clone()];
        if outside {
            ranges.append(&mut without);
        }
        let w = data_ranges::conjunction_satisfiable(&ranges, &without, 1, &[]) == Tri::No;
        self.index.within_memo.borrow_mut().insert(key, w);
        w
    }

    /// Whether counted clause `ci` has an unsatisfied match at `x`.
    fn is_unmet(&self, ci: u32, x: Node) -> bool {
        let factors = self.index.counted[ci as usize].as_deref().unwrap_or(&[]);
        self.match_centre(ci, x).is_some()
            && factors
                .iter()
                .all(|f| self.counted(ci, f, x).len() >= usize::from(f.count))
    }

    /// An unsatisfied match of counted clause `ci` at `x`, if there is one.
    fn unmet(&self, ci: u32, x: Node) -> Option<Instance> {
        if !self.nodes[x as usize].active {
            return None;
        }
        let mut deps = self.match_centre(ci, x)?;
        let mut nodes = vec![x];
        for f in self.index.counted[ci as usize].as_ref()? {
            let cands = self.counted(ci, f, x);
            if cands.len() < usize::from(f.count) {
                return None;
            }
            let (roles, atoms, _) = &self.index.ys[ci as usize][f.first as usize];
            let mut bound = self.most_apart(ci, f, x, cands);
            bound.sort_unstable();
            for &n in &bound {
                for &r in roles {
                    deps = deps.union(&self.role_dep(r, x, n));
                }
                for a in atoms {
                    deps = deps.union(&self.nodes[n as usize].label[a]);
                }
            }
            nodes.extend(bound);
        }
        Some(Instance {
            clause: ci,
            nodes,
            deps,
        })
    }

    /// `f.count` of the neighbours `cands`, picked one after the other to leave few open
    /// disjuncts: each the one with the most among those before it that it cannot be merged
    /// with, counting a disjunct at the neighbour that its label rules out as one more. On a
    /// tie, the one that cannot be merged with the most of `cands` (when they are few), then
    /// the oldest. The first is a neighbour the NI-rule names, if there is one. One unit per
    /// four pairs looked at.
    fn most_apart(&self, ci: u32, f: &Factor, x: Node, cands: Vec<Node>) -> Vec<Node> {
        let (k, count) = (cands.len(), usize::from(f.count));
        if k == count {
            return cands;
        }
        let excluding: Vec<Vec<Atom>> = cands.iter().map(|&n| self.excluding(n)).collect();
        let apart = |i: usize, j: usize| {
            let (a, b) = (cands[i], cands[j]);
            self.ineq.contains_key(&(a.min(b), a.max(b)))
                || self.disjoint_pair(&excluding[i], &excluding[j]).is_some()
        };
        // Per candidate not yet picked: its score, and its score among all of `cands`.
        let mut score: Vec<Option<(usize, usize)>> = cands
            .iter()
            .map(|&n| {
                let ruled_out =
                    |&&a: &&Atom| self.nodes[n as usize].concrete && self.within(n, a, true);
                Some((f.settled_by.iter().filter(ruled_out).count(), 0))
            })
            .collect();
        self.charge(k * count / 4);
        if k <= COUNTED_IN_FULL {
            self.charge(k * k / 8);
            for (i, j) in (1..k).flat_map(|j| (0..j).map(move |i| (i, j))) {
                if apart(i, j) {
                    for s in [i, j] {
                        score[s].iter_mut().for_each(|s| s.1 += 1);
                    }
                }
            }
        }
        let named = self
            .ni_at(ci, x)
            .and_then(|_| cands.iter().position(|&w| self.off_tree(x, w)));
        let mut chosen: Vec<Node> = Vec::with_capacity(count);
        while chosen.len() < count {
            let best = named.filter(|_| chosen.is_empty()).unwrap_or_else(|| {
                let oldest_first = (0..k).rev();
                oldest_first
                    .max_by_key(|&i| score[i])
                    .expect("enough candidates")
            });
            score[best] = None;
            for (i, s) in score.iter_mut().enumerate() {
                if let Some(s) = s {
                    s.0 += usize::from(apart(best, i));
                }
            }
            chosen.push(cands[best]);
        }
        chosen
    }

    /// The atoms `n` is labelled with that are disjoint with some atom, in order.
    fn excluding(&self, n: Node) -> Vec<Atom> {
        let label = self.nodes[n as usize].label.keys().copied();
        let mut out: Vec<Atom> = label
            .filter(|&a| !self.index.disjoint[a as usize].is_empty())
            .collect();
        out.sort_unstable();
        out
    }

    /// The first two disjoint atoms of `a` and `b`.
    fn disjoint_pair(&self, a: &[Atom], b: &[Atom]) -> Option<(Atom, Atom)> {
        let mut pairs = a.iter().flat_map(|&p| b.iter().map(move |&q| (p, q)));
        pairs.find(|(p, q)| self.index.disjoint[*p as usize].contains(q))
    }

    /// Why nodes `a` and `b` cannot be merged, when an inequality or two disjoint atoms of
    /// their labels say so.
    fn apart(&self, a: Node, b: Node) -> Option<Dep> {
        if let Some(d) = self.ineq.get(&(a.min(b), a.max(b))) {
            return Some(d.clone());
        }
        let (p, q) = self.disjoint_pair(&self.excluding(a), &self.excluding(b))?;
        let label = |n: Node| &self.nodes[n as usize].label;
        Some(label(a)[&p].union(&label(b)[&q]))
    }

    /// Of the counted clauses queued last, the choice that settles a match of the one with
    /// the fewest alternatives, the latest on a tie. Clauses met with no unsatisfied match
    /// leave the queue.
    fn fewest_alternatives(&mut self) -> Option<Choice> {
        let mut best: Option<(usize, Choice)> = None;
        let from = self.queue.len().saturating_sub(COUNTED_COMPARED);
        for i in (from..self.queue.len()).rev() {
            let (ci, x) = self.queue[i];
            match self.unmet(ci, x) {
                None => {
                    self.queue.remove(i);
                    self.queued.remove(&(ci, x));
                    self.trail.push(Undo::Unqueue(i, (ci, x)));
                }
                Some(inst) => {
                    let choice = self.choice(inst);
                    let n = self.alternatives(&choice);
                    if best.as_ref().is_none_or(|(least, _)| n < *least) {
                        best = Some((n, choice));
                    }
                    if n <= 1 {
                        break;
                    }
                }
            }
        }
        best.map(|(_, choice)| choice)
    }

    fn match_ys(
        &self,
        ci: u32,
        y: usize,
        nodes: &mut Vec<Node>,
        deps: Dep,
        found: &mut Vec<Instance>,
    ) {
        let ys = &self.index.ys[ci as usize];
        if y == ys.len() {
            found.push(Instance {
                clause: ci,
                nodes: nodes.clone(),
                deps,
            });
            return;
        }
        let x = nodes[0];
        let (roles, atoms, ordered) = &ys[y];
        let after = if *ordered { Some(nodes[y]) } else { None };
        let first = roles[0];
        let mut cands: Vec<Node> = self.nodes[x as usize]
            .adj
            .iter()
            .filter(|(&n, rs)| self.nodes[n as usize].active && rs.contains(&first))
            .map(|(&n, _)| n)
            .collect();
        cands.sort_unstable();
        cands.drain(..cands.partition_point(|&n| after.is_some_and(|p| n <= p)));
        // Each variable ordered after this one needs a later neighbour.
        let later = ys[y + 1..]
            .iter()
            .take_while(|(.., ordered)| *ordered)
            .count();
        cands.truncate(cands.len().saturating_sub(later));
        'cand: for n in cands {
            if self.probe() {
                return;
            }
            let mut d = deps.clone();
            for &r in roles {
                if !self.has_role(r, x, n) {
                    continue 'cand;
                }
                d = d.union(&self.role_dep(r, x, n));
            }
            for a in atoms {
                match self.nodes[n as usize].label.get(a) {
                    Some(da) => d = d.union(da),
                    None => continue 'cand,
                }
            }
            nodes.push(n);
            self.match_ys(ci, y + 1, nodes, d, found);
            nodes.pop();
        }
    }

    fn valid(&self, inst: &Instance) -> bool {
        inst.nodes.iter().all(|&n| self.nodes[n as usize].active)
    }

    fn var(inst: &Instance, v: Var) -> Node {
        match v {
            Var::X => inst.nodes[0],
            Var::Y(i) => inst.nodes[1 + i as usize],
        }
    }

    fn holds(&self, inst: &Instance, h: &Head) -> bool {
        match *h {
            Head::Concept(a, v) => self.nodes[Self::var(inst, v) as usize]
                .label
                .contains_key(&a),
            Head::Eq(u, v) => Self::var(inst, u) == Self::var(inst, v),
            Head::SelfLoop(r) => {
                let x = inst.nodes[0];
                self.has_role(r, x, x)
            }
            Head::Ineq(u, v) => {
                let (a, b) = (Self::var(inst, u), Self::var(inst, v));
                self.ineq.contains_key(&(a.min(b), a.max(b)))
            }
        }
    }

    fn satisfied(&self, inst: &Instance) -> bool {
        self.c.clauses[inst.clause as usize]
            .head
            .iter()
            .any(|h| self.holds(inst, h))
    }

    fn apply(&mut self, inst: &Instance, h: &Head, d: &Dep) {
        match *h {
            Head::Concept(a, v) => self.add_concept(Self::var(inst, v), a, d),
            Head::Eq(u, v) => self.merge(Self::var(inst, u), Self::var(inst, v), d),
            Head::SelfLoop(r) => {
                let x = inst.nodes[0];
                self.add_role(r, x, x, d);
            }
            Head::Ineq(u, v) => self.add_ineq(Self::var(inst, u), Self::var(inst, v), d),
        }
    }

    // ---- branching --------------------------------------------------------------------

    fn branch(&mut self, inst: Instance) {
        let choice = self.choice(inst);
        self.open(choice);
    }

    /// The choice that settles an unsatisfied match.
    fn choice(&self, inst: Instance) -> Choice {
        self.ni_trigger(&inst)
            .unwrap_or_else(|| self.disjuncts(inst))
    }

    /// The choice between the disjuncts of a match, but for those already refuted: the
    /// equality of two nodes known to be unequal, and a data range a neighbour's label rules
    /// out. The plain attempt tries the disjuncts refuted least often so far first; those of
    /// a counted clause differ only in the neighbours they are about, so they keep their
    /// order.
    fn disjuncts(&self, mut inst: Instance) -> Choice {
        let mut alts = Vec::new();
        for (i, h) in self.c.clauses[inst.clause as usize].head.iter().enumerate() {
            match *h {
                Head::Eq(u, v) => {
                    let (a, b) = (Self::var(&inst, u), Self::var(&inst, v));
                    if let Some(d) = self.apart(a, b) {
                        inst.deps = inst.deps.union(&d);
                        continue;
                    }
                }
                Head::Concept(a, v) => {
                    let n = Self::var(&inst, v);
                    let node = &self.nodes[n as usize];
                    if node.concrete && self.within(n, a, true) {
                        inst.deps = node.label.values().fold(inst.deps, |d, l| d.union(l));
                        continue;
                    }
                }
                _ => {}
            }
            alts.push(i as u32);
        }
        if !self.eager_ni && self.index.counted[inst.clause as usize].is_none() {
            let head = &self.c.clauses[inst.clause as usize].head;
            let asked = self.asked.last().map(|a| a.node);
            let avoided = |i: u32| match head[i as usize] {
                Head::Concept(a, v) => {
                    self.avoid.contains(&a) && asked == Some(Self::var(&inst, v))
                }
                _ => false,
            };
            let refuted = |i: u32| self.refuted.get(&(inst.clause, i)).copied().unwrap_or(0);
            alts.sort_by_key(|&i| (avoided(i), refuted(i)));
        }
        Choice::Clause(inst, alts)
    }

    /// The NI-rule where an at-most clause applies at root `s` to a blockable node `w` that
    /// is not `s`'s child: instead of merging `w` with another neighbour, `w` becomes one
    /// of the restriction's at most `n` named neighbours (or another disjunct holds at `s`).
    fn ni_trigger(&self, inst: &Instance) -> Option<Choice> {
        let s = inst.nodes[0];
        let k = self.ni_at(inst.clause, s)?;
        let w = self.index.ni[k]
            .1
            .group
            .iter()
            .map(|&v| inst.nodes[1 + v as usize])
            .find(|&w| self.off_tree(s, w))?;
        // The choice depends on the restriction holding at `s` and counting `w`, not on the
        // other neighbours it counted.
        let (ci, shape) = &self.index.ni[k];
        let (cl, ys) = (&self.c.clauses[*ci as usize], &self.index.ys[*ci as usize]);
        let sn = &self.nodes[s as usize];
        let mut deps = Dep::default();
        for a in &cl.body_x {
            deps = deps.union(sn.label.get(a)?);
        }
        for &r in &cl.body_self {
            deps = deps.union(&self.role_dep(r, s, s));
        }
        for &v in shape.context.iter().chain(&shape.group[..1]) {
            let u = if shape.group[0] == v {
                w
            } else {
                inst.nodes[1 + v as usize]
            };
            let (roles, atoms, _) = &ys[v as usize];
            for &r in roles {
                deps = deps.union(&self.role_dep(r, s, u));
            }
            for a in atoms {
                deps = deps.union(self.nodes[u as usize].label.get(a)?);
            }
        }
        Some(Choice::Ni {
            s,
            w,
            ni: k as u32,
            deps,
        })
    }

    /// The position in [`ClauseIndex::ni`] of at-most clause `ci`, when this attempt applies
    /// the NI-rule to its merges at `s`.
    fn ni_at(&self, ci: u32, s: Node) -> Option<usize> {
        if !self.eager_ni || !self.nodes[s as usize].root {
            return None;
        }
        self.index.ni.binary_search_by_key(&ci, |(c, _)| *c).ok()
    }

    /// Whether root `s`'s neighbour `w` is a blockable node that is not its child.
    fn off_tree(&self, s: Node, w: Node) -> bool {
        let n = &self.nodes[w as usize];
        !n.root && !n.concrete && n.parent != Some(s)
    }

    /// Opens a branch point over `choice` and takes its first alternative (a single
    /// alternative is taken without one, and none is a clash).
    fn open(&mut self, choice: Choice) {
        let level = self.branches.len() as u32;
        self.steps += 1;
        let n_alts = self.alternatives(&choice);
        if n_alts <= 1 {
            let d = Self::choice_deps(&choice).clone();
            if n_alts == 0 {
                self.set_clash(d);
                return;
            }
            self.choose(&choice, 0, &d);
            return;
        }
        // Why there is a choice matters once the last alternative is forced (`backtrack`).
        let d = Dep::single(level);
        let queued = self.queued_nodes();
        self.charge(queued.len() + self.nominal_todo.len());
        self.branches.push(Branch {
            mark: self.trail.len(),
            choice: choice.clone(),
            alt: 0,
            acc: Dep::default(),
            apart: Vec::new(),
            passed: Vec::new(),
            queued,
            nominals: self.nominal_todo.clone(),
        });
        self.choose(&choice, 0, &d);
    }

    /// The nodes queued for matching, and the one being matched ([`Branch::queued`]).
    fn queued_nodes(&self) -> Vec<(Node, Option<Vec<Gain>>)> {
        let queued = self.dirty.iter();
        let mut queued: Vec<_> = queued
            .map(|&n| (n, self.only[n as usize].clone()))
            .collect();
        queued.extend(self.centre.map(|x| (x, None)));
        queued
    }

    /// Queues again what was queued at an earlier state.
    fn requeue(&mut self, queued: Vec<(Node, Option<Vec<Gain>>)>, nominals: &[Node]) {
        self.nominal_todo.extend_from_slice(nominals);
        for (n, only) in queued {
            match only {
                None => self.mark(n),
                Some(gains) => gains.into_iter().for_each(|g| self.mark_for(n, g)),
            }
        }
    }

    fn alternatives(&self, choice: &Choice) -> usize {
        match choice {
            Choice::Clause(_, alts) => alts.len(),
            // `≤n R.A` has `n + 1` neighbour variables.
            Choice::Ni { ni, .. } => {
                let shape = &self.index.ni[*ni as usize].1;
                shape.group.len() - 1 + shape.extra.len()
            }
        }
    }

    fn choice_deps(choice: &Choice) -> &Dep {
        match choice {
            Choice::Clause(inst, _) => &inst.deps,
            Choice::Ni { deps, .. } => deps,
        }
    }

    fn choose(&mut self, choice: &Choice, alt: usize, d: &Dep) {
        match choice {
            Choice::Clause(inst, alts) => {
                let h = self.c.clauses[inst.clause as usize].head[alts[alt] as usize].clone();
                self.apply(inst, &h, d);
            }
            &Choice::Ni { s, w, ni, .. } => {
                let shape = &self.index.ni[ni as usize].1;
                let n = shape.group.len() - 1;
                // Past the restriction's `n` alternatives, a disjunct at `s` holds instead.
                match alt.checked_sub(n).map(|e| shape.extra[e].clone()) {
                    Some(Head::Concept(a, _)) => self.add_concept(s, a, d),
                    Some(Head::SelfLoop(r)) => self.add_role(r, s, s, d),
                    _ => self.ni_merge(s, w, ni, alt as u32, d),
                }
            }
        }
    }

    fn backtrack(&mut self, clash: Dep) -> bool {
        if latest(&clash).is_none() {
            return self.withdraw(&clash);
        }
        // What the branch points passed over refuted, which may not depend on them.
        let mut learned: Vec<Refuted> = Vec::new();
        loop {
            let Some(b) = self.branches.last() else {
                return false;
            };
            let level = (self.branches.len() - 1) as u32;
            let mark = b.mark;
            self.undo_to(mark);
            let b = self.branches.last_mut().expect("checked above");
            learned.append(&mut b.passed);
            if !clash.contains(level) {
                learned.append(&mut b.apart);
                self.branches.pop();
                continue;
            }
            let refuted = clash.without(level);
            // A refuted merge outlives the alternative when both nodes and every choice the
            // clash depended on do.
            let nodes = self.nodes.len() as Node;
            self.steps += learned.len() as u64;
            learned.retain(|(u, v, d)| {
                *u.max(v) < nodes
                    && latest(d).is_none_or(|last| last < level)
                    && self.still_asked(d)
            });
            let b = self.branches.last_mut().expect("checked above");
            b.apart.append(&mut learned);
            if let Choice::Clause(inst, alts) = &b.choice {
                let i = alts[b.alt];
                *self.refuted.entry((inst.clause, i)).or_insert(0) += 1;
                if let Head::Eq(u, v) = self.c.clauses[inst.clause as usize].head[i as usize] {
                    let (u, v) = (Self::var(inst, u), Self::var(inst, v));
                    b.apart.push((u, v, refuted.clone()));
                }
            }
            let apart = b.apart.clone();
            b.acc = b.acc.union(&refuted);
            let acc = b.acc.clone();
            b.alt += 1;
            let choice = b.choice.clone();
            let alt = b.alt;
            let queued = b.queued.clone();
            let nominals = b.nominals.clone();
            // The element asked for is gone when it came after the branch point.
            let gone = self.asked.last().is_some_and(|a| a.mark >= mark);
            let at = gone.then(|| Back {
                mark,
                level: level as usize,
                queued: queued.clone(),
                nominals: nominals.clone(),
                choice: Some(choice.clone()),
            });
            self.requeue(queued, &nominals);
            let n_alts = self.alternatives(&choice);
            let d = if alt + 1 < n_alts {
                Dep::single(level)
            } else {
                let b = self.branches.pop().expect("checked above");
                if let Some(below) = self.branches.last_mut() {
                    below.passed.extend_from_slice(&apart);
                }
                Self::choice_deps(&choice).union(&b.acc)
            };
            let mut kept = acc;
            for (u, v, du) in apart {
                self.add_ineq(u, v, &du);
                if at.is_some() {
                    kept = kept.union(&du);
                }
            }
            self.choose(&choice, alt, &d);
            if let Some(at) = at {
                self.place_again(at, &kept);
            }
            return true;
        }
    }

    fn undo_to(&mut self, mark: usize) {
        while self.trail.len() > mark {
            match self.trail.pop().expect("len > mark") {
                Undo::Concept(n, a) => {
                    self.unsettle_around(n);
                    self.gens += 1;
                    let node = &mut self.nodes[n as usize];
                    node.label.remove(&a);
                    node.label_hash = node.label_hash.wrapping_sub(atom_hash(a));
                    node.label_gen = self.gens;
                    self.unread(n);
                }
                Undo::Role(idx, from, to) => {
                    self.unsettle(from.min(to));
                    self.roles.remove(&(idx, from, to));
                    let fwd = Role { idx, inv: false };
                    remove_role(&mut self.nodes[from as usize].adj, to, fwd);
                    remove_role(&mut self.nodes[to as usize].adj, from, fwd.inverse());
                    if self.joins_trees(from, to)
                        && !self.nodes[from as usize].adj.contains_key(&to)
                    {
                        self.off_tree.pop();
                    }
                }
                Undo::Ineq(a, b) => {
                    self.unsettle_around(a);
                    self.ineq.remove(&(a, b));
                    for (x, y) in [(a, b), (b, a)] {
                        if let Some(ns) = self.ineq_of.get_mut(&x) {
                            if let Some(p) = ns.iter().rposition(|&n| n == y) {
                                ns.remove(p);
                            }
                            if ns.is_empty() {
                                self.ineq_of.remove(&x);
                            }
                        }
                    }
                    if self.nodes[a as usize].concrete {
                        for (x, y) in [(a, b), (b, a)] {
                            if let Some(ns) = self.cineq.get_mut(&x) {
                                if let Some(p) = ns.iter().rposition(|&n| n == y) {
                                    ns.remove(p);
                                }
                                if ns.is_empty() {
                                    self.cineq.remove(&x);
                                }
                            }
                        }
                    }
                }
                Undo::NewNode => {
                    let node = self.nodes.pop().expect("a node per NewNode");
                    self.unsettle(self.nodes.len() as Node);
                    if let Some(p) = node.parent {
                        let child = self.nodes[p as usize].children.pop();
                        debug_assert_eq!(child, Some(self.nodes.len() as Node));
                    }
                    self.in_dirty.pop();
                    self.only.pop();
                    self.unread.pop_if(|n| *n == self.nodes.len() as Node);
                }
                Undo::Deactivate(n) => {
                    self.nodes[n as usize].active = true;
                    // Nothing looked at its label while it was inactive.
                    self.unread(n);
                    self.unsettle(n);
                }
                Undo::Merge(t) => {
                    self.merges.remove(&t);
                }
                Undo::PendingPush => {
                    self.pending.pop();
                }
                Undo::PendingPop(inst) => self.pending.push(inst),
                Undo::Queue => {
                    let entry = self.queue.pop().expect("an entry per Queue");
                    self.queued.remove(&entry);
                }
                Undo::Unqueue(i, entry) => {
                    self.queue.insert(i, entry);
                    self.queued.insert(entry);
                }
                Undo::NiNode(s, clause, i) => {
                    self.ni_nodes.remove(&(s, clause, i));
                }
            }
        }
        for n in self.dirty.drain(..) {
            if let Some(f) = self.in_dirty.get_mut(n as usize) {
                *f = false;
                self.only[n as usize] = None;
            }
        }
        self.touched.clear();
        // A queued nominal merge from before the branch is queued again by `backtrack`.
        self.nominal_todo.clear();
        self.recheck_all = true;
    }

    // ---- ≥-rule and blocking -----------------------------------------------------------

    /// Notes that `n`'s label, edges or state changed: the next expansion looks at it and at
    /// every later node again.
    fn unsettle(&mut self, n: Node) {
        self.scan.settled = self.scan.settled.min(n);
    }

    /// Notes that `n` may no longer be the neighbour an at-least restriction needs.
    fn unsettle_around(&mut self, n: Node) {
        let first = self.nodes[n as usize].adj.keys().copied().min();
        self.unsettle(first.map_or(n, |m| m.min(n)));
    }

    /// Whether `n` is blocked, when the scan has reached it; adds it to the scan.
    fn scan_blocked(&mut self, n: Node) -> bool {
        self.probe();
        let node = &self.nodes[n as usize];
        let mut new = Scanned::default();
        // Concrete nodes are never blocked and never block.
        if node.active && !node.root && !node.concrete {
            let p = node.parent.expect("blockable nodes have a parent");
            new.blocked = self.scan.nodes[p as usize].blocked;
            if !new.blocked {
                let k = self.block_key(n, p);
                // Building and hashing the key is work proportional to its edge.
                self.charge(k.edge.len());
                let cands = self.scan.blockers.get(&k).map_or(&[][..], Vec::as_slice);
                new.by = self.blocker(n, p, cands);
                match new.by {
                    Some(m) => {
                        new.blocked = true;
                        self.scan.nodes[m as usize].blocks += 1;
                        self.scan.blocked += 1;
                    }
                    None => {
                        self.scan.blockers.entry(k.clone()).or_default().push(n);
                        new.key = Some(k);
                    }
                }
            }
        }
        let blocked = new.blocked;
        self.scan.nodes.push(new);
        blocked
    }

    /// Takes the nodes from `settled` on out of the scan.
    fn unscan(&mut self) {
        let scan = &mut self.scan;
        while scan.nodes.len() > scan.settled as usize {
            let last = scan.nodes.pop().expect("longer than `settled`");
            if let Some(m) = last.by {
                scan.nodes[m as usize].blocks -= 1;
                scan.blocked -= 1;
            }
            if let Some(key) = last.key {
                let same = scan.blockers.get_mut(&key);
                same.expect("a list per key in the scan").pop();
            }
        }
    }

    /// The first of `cands`, nodes with the same key as `n` (a child of `p`), that blocks it.
    fn blocker(&self, n: Node, p: Node, cands: &[Node]) -> Option<Node> {
        cands.iter().copied().find(|&m| {
            let q = self.nodes[m as usize]
                .parent
                .expect("blockers have a parent");
            self.same_label(n, m) && self.same_label(p, q)
        })
    }

    /// Per node: whether it is blocked (directly or through its parent), and the node blocking
    /// it directly, found from the start. The scan keeps the same from one expansion to the
    /// next.
    #[cfg(any(test, debug_assertions))]
    fn blocking(&self) -> Vec<(bool, Option<Node>)> {
        let mut out: Vec<(bool, Option<Node>)> = Vec::with_capacity(self.nodes.len());
        // Candidate blockers by key; a key match is confirmed on the labels themselves.
        let mut seen: FxHashMap<BlockKey, Vec<Node>> = FxHashMap::default();
        for (n, node) in self.nodes.iter().enumerate() {
            let n = n as Node;
            // Concrete nodes are never blocked and never block.
            if !node.active || node.root || node.concrete {
                out.push((false, None));
                continue;
            }
            let p = node.parent.expect("blockable nodes have a parent");
            if out[p as usize].0 {
                out.push((true, None));
                continue;
            }
            let cands = seen.entry(self.block_key(n, p)).or_default();
            let by = self.blocker(n, p, cands);
            if by.is_none() {
                cands.push(n);
            }
            out.push((by.is_some(), by));
        }
        out
    }

    /// Whether a complete, clash-free graph is known to unravel into a model.
    ///
    /// Without nominals every edge is a tree edge (parent to child) or joins two roots, and
    /// pairwise blocking unravels the graph: each blocked node is replaced by a copy of its
    /// blocker's subtree. A nominal merges a blockable node into a root, which leaves an edge
    /// between a root and a blockable node that is not its child. Such an edge is copied with
    /// the subtree it hangs from. A child of a root is blocked only by a child of the same
    /// root ([`block_key`](Self::block_key)), so the copy hung from the root in its place
    /// has the blocker's edges to roots and no more. The model is still one as long as
    ///
    /// - a blocked node's edge is kept when its direct blocker has the same edge to the same
    ///   root (the copy of the blocker that takes its place gives the root the same
    ///   neighbour: the two have the same label) and no number restriction at the root
    ///   counts the blocker's copies; any other blocked node's edge is dropped with the
    ///   node, and the root must keep its at-least restrictions without it (dropping a
    ///   neighbour can break nothing else at the root),
    /// - no edge joins two blockable nodes outside the tree (an at-most restriction at a
    ///   root merged nodes of different subtrees), and
    /// - where the blockable end is copied, no number restriction at the root can match two
    ///   of its copies.
    ///
    /// Otherwise the answer is the NI-rule's match where an at-most restriction at the root
    /// counts the blockable end ([`ni_clause`](Self::ni_clause)), else unconfirmed
    /// (`Err(None)`). A graph with no blocked node is a finite model as it stands.
    fn unravels(&self) -> Result<(), Option<NiMatch>> {
        if self.scan.blocked == 0 {
            return Ok(());
        }
        let mut unconfirmed = false;
        // (root, blocked neighbour) edges the unravelling drops.
        let mut dropped: Vec<(Node, Node)> = Vec::new();
        self.charge(self.off_tree.len());
        for &(a, b) in &self.off_tree {
            let (na, nb) = (&self.nodes[a as usize], &self.nodes[b as usize]);
            if !na.active || !nb.active {
                continue;
            }
            // Only a root's edge to a blockable node is understood.
            let (s, w) = match (na.root, nb.root) {
                (true, _) => (a, b),
                (_, true) => (b, a),
                _ => return Err(None),
            };
            if self.nodes[w as usize].concrete {
                return Err(None);
            }
            let scanned = &self.scan.nodes[w as usize];
            if scanned.blocked && !self.same_edge(s, w, scanned.by) {
                // The unravelling drops the edge: the root must not need it.
                dropped.push((s, w));
                continue;
            }
            let counted = if scanned.blocked {
                scanned.by.is_some_and(|b| self.counts_copies(s, b))
            } else {
                self.copied(w) && self.counts_copies(s, w)
            };
            if counted {
                // An at-most restriction at the root that counts the node makes it one of the
                // root's few neighbours: the NI-rule names them.
                match self.ni_clause(s, w) {
                    Some((clause, deps)) => return Err(Some((s, w, clause, deps))),
                    None if self.index.ni.is_empty() => return Err(None),
                    None => unconfirmed = true,
                }
            }
        }
        if unconfirmed || !self.keeps_at_least(&mut dropped) {
            Err(None)
        } else {
            Ok(())
        }
    }

    /// Whether the unravelling copies `w`, a node that is not blocked: it blocks a node, or is
    /// in the subtree of one that does.
    fn copied(&self, w: Node) -> bool {
        let mut n = Some(w);
        while let Some(m) = n {
            self.charge(1);
            let node = &self.nodes[m as usize];
            if !node.active || node.root {
                return false;
            }
            if self.scan.nodes[m as usize].blocks > 0 {
                return true;
            }
            n = node.parent;
        }
        false
    }

    /// Whether every root keeps its at-least restrictions without the blocked neighbours
    /// the unravelling drops (`(root, neighbour)` pairs). Dropping a neighbour removes body
    /// matches of the root's clauses only, so the at-least restrictions are all it can
    /// break.
    fn keeps_at_least(&self, dropped: &mut [(Node, Node)]) -> bool {
        dropped.sort_unstable();
        for group in dropped.chunk_by(|a, b| a.0 == b.0) {
            let s = group[0].0;
            let gone: Vec<Node> = group.iter().map(|&(_, w)| w).collect();
            let mut atoms: Vec<Atom> = self.nodes[s as usize]
                .label
                .keys()
                .copied()
                .filter(|&a| matches!(self.c.atoms[a as usize], AtomKind::AtLeast { .. }))
                .collect();
            atoms.sort_unstable();
            for a in atoms {
                let AtomKind::AtLeast { n: k, role, filler } = self.c.atoms[a as usize] else {
                    unreachable!("filtered");
                };
                if !self.at_least_holds_without(s, k, role, filler, &gone) {
                    return false;
                }
            }
        }
        true
    }

    /// A clause with an at-most restriction `≤n R.A` (see [`NiShape`]) whose body holds at
    /// root `s`, whose other disjuncts do not hold there yet, and whose restriction's
    /// variables match `w`, with what that depends on. Unless another disjunct comes to hold
    /// at `s`, the restriction holds there, so `w` is one of at most `n` elements.
    fn ni_clause(&self, s: Node, w: Node) -> Option<(u32, Dep)> {
        let (sn, wn) = (&self.nodes[s as usize], &self.nodes[w as usize]);
        let rs = sn.adj.get(&w)?;
        'clause: for (k, (ci, shape)) in self.index.ni.iter().enumerate() {
            if self.probe() {
                return None;
            }
            let cl = &self.c.clauses[*ci as usize];
            // A clause of the other attempt is sound to apply but costs branches here.
            if cl.scoped.is_some_and(|scoped| scoped != self.scoped) {
                continue;
            }
            let ys = &self.index.ys[*ci as usize];
            let (roles, atoms, _) = &ys[shape.group[0] as usize];
            if !roles.iter().all(|r| rs.contains(r))
                || !atoms.iter().all(|a| wn.label.contains_key(a))
                || shape.extra.iter().any(|h| match *h {
                    Head::Concept(a, _) => sn.label.contains_key(&a),
                    Head::SelfLoop(r) => self.has_role(r, s, s),
                    _ => false,
                })
            {
                continue;
            }
            let mut d = Dep::default();
            for a in &cl.body_x {
                match sn.label.get(a) {
                    Some(da) => d = d.union(da),
                    None => continue 'clause,
                }
            }
            for &r in &cl.body_self {
                if !self.has_role(r, s, s) {
                    continue 'clause;
                }
                d = d.union(&self.role_dep(r, s, s));
            }
            for &v in &shape.context {
                match self.context_match(s, &ys[v as usize]) {
                    Some(dv) => d = d.union(&dv),
                    None => continue 'clause,
                }
            }
            for &r in roles {
                d = d.union(&self.role_dep(r, s, w));
            }
            for a in atoms {
                d = d.union(&wn.label[a]);
            }
            return Some((k as u32, d));
        }
        None
    }

    /// A neighbour of `s` that body-only variable `y` binds, with what the binding depends on.
    fn context_match(&self, s: Node, (roles, atoms, _): &YVar) -> Option<Dep> {
        let sn = &self.nodes[s as usize];
        for (&u, rs) in &sn.adj {
            self.charge(1);
            let un = &self.nodes[u as usize];
            if roles.iter().all(|r| rs.contains(r))
                && atoms.iter().all(|a| un.label.contains_key(a))
            {
                let mut d = Dep::default();
                for &r in roles {
                    d = d.union(&self.role_dep(r, s, u));
                }
                for a in atoms {
                    d = d.union(&un.label[a]);
                }
                return Some(d);
            }
        }
        None
    }

    /// The NI-rule's `i`-th alternative: `w` is the `i`-th of root `s`'s neighbours that
    /// at-most clause `ClauseIndex::ni[ni]` counts, a root introduced for it (once per
    /// branch) with the restriction's roles from `s` and its filler.
    fn ni_merge(&mut self, s: Node, w: Node, ni: u32, i: u32, d: &Dep) {
        let (clause, ref shape) = self.index.ni[ni as usize];
        let v = shape.group[0];
        // Slots not introduced yet are interchangeable: only the first of them is tried, the
        // others fail as the alternatives before them did.
        let fresh = |k: u32| !self.ni_nodes.contains_key(&(s, clause, k));
        if i > 0 && fresh(i) && fresh(i - 1) {
            self.set_clash(d.clone());
            return;
        }
        let (z, dz) = match self.ni_nodes.get(&(s, clause, i)) {
            Some(&z) => self.canonical_dep(z),
            None => {
                let z = self.new_node(None);
                self.ni_nodes.insert((s, clause, i), z);
                self.trail.push(Undo::NiNode(s, clause, i));
                (z, Dep::default())
            }
        };
        let d = d.union(&dz);
        let (roles, atoms, _) = self.index.ys[clause as usize][v as usize].clone();
        for r in roles {
            self.add_role(r, s, z, &d);
        }
        for a in atoms {
            self.add_concept(z, a, &d);
        }
        self.merge(w, z, &d);
    }

    /// Whether blocked node `w`'s edge to root `s` survives the unravelling: `w` is blocked
    /// directly by a node with the same roles to `s`, whose copy takes `w`'s place (one
    /// unit per role compared).
    fn same_edge(&self, s: Node, w: Node, by: Option<Node>) -> bool {
        let Some(b) = by else {
            return false;
        };
        let (rw, rb) = (
            self.nodes[w as usize].adj.get(&s),
            self.nodes[b as usize].adj.get(&s),
        );
        let (Some(rw), Some(rb)) = (rw, rb) else {
            return false;
        };
        self.charge(rw.len() + rb.len());
        rw.len() == rb.len() && rw.iter().all(|r| rb.contains(r))
    }

    /// Whether a clause with several neighbour variables (a number restriction) can apply
    /// at root `s` with two of its variables bound to copies of `w`.
    fn counts_copies(&self, s: Node, w: Node) -> bool {
        let (sn, wn) = (&self.nodes[s as usize], &self.nodes[w as usize]);
        let Some(rs) = sn.adj.get(&w) else {
            return false;
        };
        for &ci in &self.index.multi_y {
            self.probe();
            let cl = &self.c.clauses[ci as usize];
            // A clause inactive in this attempt counts nothing, nor does one whose body
            // (concepts or self-loops) fails at `s` or whose head already holds there.
            if cl.scoped.is_some_and(|scoped| scoped != self.scoped)
                || !cl.body_x.iter().all(|a| sn.label.contains_key(a))
                || !cl.body_self.iter().all(|&r| self.has_role(r, s, s))
                || cl.head.iter().any(|h| match *h {
                    Head::Concept(a, Var::X) => sn.label.contains_key(&a),
                    Head::SelfLoop(r) => self.has_role(r, s, s),
                    _ => false,
                })
            {
                continue;
            }
            let ys = &self.index.ys[ci as usize];
            let fit = |(roles, atoms, _): &YVar| {
                roles.iter().all(|r| rs.contains(r))
                    && atoms.iter().all(|a| wn.label.contains_key(a))
            };
            // The variables `w` cannot bind need a neighbour of `s` (copies have the labels
            // and edges of the nodes they copy).
            if ys.iter().filter(|y| fit(y)).count() >= 2
                && ys
                    .iter()
                    .all(|y| fit(y) || self.context_match(s, y).is_some())
            {
                return true;
            }
        }
        false
    }

    /// What a blockable node `n` with parent `p` must share with its blocker, the labels
    /// summed up by their hashes ([`same_label`](Self::same_label) confirms them).
    fn block_key(&self, n: Node, p: Node) -> BlockKey {
        let (nd, pd) = (&self.nodes[n as usize], &self.nodes[p as usize]);
        let mut edge: Vec<u32> = pd
            .adj
            .get(&n)
            .map(|rs| rs.iter().map(|r| 2 * r.idx + u32::from(r.inv)).collect())
            .unwrap_or_default();
        edge.sort_unstable();
        BlockKey {
            label: (nd.label_hash, nd.label.len()),
            parent_label: (pd.label_hash, pd.label.len()),
            edge,
            // A root parent itself: the copy of a blocker hangs from the blocked node's
            // parent, so a blocker under another root, or joined to this one off the tree,
            // would gain or merge an edge to a root. Without nominals there are no such edges.
            root: (pd.root && !self.c.nominals.is_empty()).then_some(p),
        }
    }

    /// Whether `a` and `b` have the same label, counting the comparison as work.
    fn same_label(&self, a: Node, b: Node) -> bool {
        if a == b {
            return true;
        }
        let (na, nb) = (&self.nodes[a as usize], &self.nodes[b as usize]);
        let gens = (
            na.label_gen.min(nb.label_gen),
            na.label_gen.max(nb.label_gen),
        );
        self.charge(1);
        if self.same_labels.borrow().contains(&gens) {
            return true;
        }
        let (la, lb) = (&na.label, &nb.label);
        self.charge(la.len());
        let same = la.len() == lb.len() && la.keys().all(|k| lb.contains_key(k));
        if same {
            let mut known = self.same_labels.borrow_mut();
            if known.len() >= SAME_LABELS_KEPT {
                known.clear();
            }
            known.insert(gens);
        }
        same
    }

    /// The `≥`-rule at the first node, in creation order, that is not blocked and lacks
    /// neighbours an at-least restriction asks for; `false` when there is none. Only one
    /// node at a time: what its successors derive may merge, block or close the later ones.
    fn expand(&mut self) -> bool {
        self.unscan();
        for x in self.scan.settled..self.nodes.len() as Node {
            let blocked = self.scan_blocked(x);
            let unmet = if blocked || !self.nodes[x as usize].active {
                Vec::new()
            } else {
                self.unmet_at_least(x)
            };
            if self.over_budget() {
                // `run` reports the exhaustion before using anything.
                return true;
            }
            if !unmet.is_empty() {
                for a in unmet {
                    self.add_successors(x, a);
                }
                return true;
            }
            self.scan.settled = x + 1;
        }
        #[cfg(debug_assertions)]
        self.assert_scanned();
        false
    }

    /// The at-least atoms at `x` without enough neighbours, ascending.
    fn unmet_at_least(&self, x: Node) -> Vec<Atom> {
        let unmet = |a: &Atom| match self.c.atoms[*a as usize] {
            AtomKind::AtLeast { n, role, filler } => !self.at_least_holds(x, n, role, filler),
            _ => false,
        };
        let label = &self.nodes[x as usize].label;
        let mut out: Vec<Atom> = label.keys().copied().filter(unmet).collect();
        out.sort_unstable();
        out
    }

    /// Creates the successors at-least atom `a` asks for at `x`, unless it holds by now.
    fn add_successors(&mut self, x: Node, a: Atom) {
        let AtomKind::AtLeast { n, role, filler } = self.c.atoms[a as usize] else {
            unreachable!("an at-least atom");
        };
        if self.at_least_holds(x, n, role, filler) {
            return;
        }
        let d = self.nodes[x as usize].label[&a].clone();
        let concrete = self.c.is_data(role);
        let ys: Vec<Node> = (0..n)
            .map(|_| self.new_node_of(Some(x), concrete))
            .collect();
        for &y in &ys {
            self.add_role(role, x, y, &d);
            if let Some(f) = filler {
                self.add_concept(y, f, &d);
            }
        }
        for (i, &a) in ys.iter().enumerate() {
            for &b in &ys[i + 1..] {
                self.add_ineq(a, b, &d);
            }
        }
    }

    /// Debug builds: the nodes the scan passed are blocked as a scan from the start finds
    /// them, and none lacks a neighbour. Counts no work, like
    /// [`assert_saturated`](Self::assert_saturated).
    #[cfg(debug_assertions)]
    fn assert_scanned(&self) {
        let (probes, known) = (self.probes.replace(0), self.same_labels.take());
        let blocking = self.blocking();
        for x in 0..self.scan.settled {
            let (blocked, by) = blocking[x as usize];
            let scanned = &self.scan.nodes[x as usize];
            assert_eq!((scanned.blocked, scanned.by), (blocked, by), "{x}");
            let settled =
                blocked || !self.nodes[x as usize].active || self.unmet_at_least(x).is_empty();
            if self.over_budget() {
                // A cut-off check proves nothing.
                break;
            }
            assert!(settled, "{x} lacks a neighbour");
        }
        self.probes.set(probes);
        self.same_labels.replace(known);
    }

    fn at_least_holds(&self, x: Node, k: u32, r: Role, filler: Option<Atom>) -> bool {
        self.at_least_holds_without(x, k, r, filler, &[])
    }

    /// [`at_least_holds`](Self::at_least_holds) with the neighbours `gone` left out.
    fn at_least_holds_without(
        &self,
        x: Node,
        k: u32,
        r: Role,
        filler: Option<Atom>,
        gone: &[Node],
    ) -> bool {
        let mut cands: Vec<Node> = self.nodes[x as usize]
            .adj
            .iter()
            .filter(|(&n, rs)| {
                self.nodes[n as usize].active
                    && !gone.contains(&n)
                    && rs.contains(&r)
                    && filler.is_none_or(|f| self.nodes[n as usize].label.contains_key(&f))
            })
            .map(|(&n, _)| n)
            .collect();
        if (cands.len() as u64) < u64::from(k) {
            return false;
        }
        if k <= 1 {
            return true;
        }
        cands.sort_unstable();
        let mut chosen = Vec::with_capacity(k as usize);
        self.clique(&cands, 0, k as usize, &mut chosen)
    }

    /// `true` when `k` of `cands[from..]` together with `chosen` are pairwise unequal.
    fn clique(&self, cands: &[Node], from: usize, k: usize, chosen: &mut Vec<Node>) -> bool {
        if chosen.len() == k {
            return true;
        }
        if cands.len() - from < k - chosen.len() {
            return false;
        }
        for i in from..cands.len() {
            if self.probe() {
                return false;
            }
            let c = cands[i];
            if chosen
                .iter()
                .all(|&o| self.ineq.contains_key(&(o.min(c), o.max(c))))
            {
                chosen.push(c);
                if self.clique(cands, i + 1, k, chosen) {
                    return true;
                }
                chosen.pop();
            }
        }
        false
    }

    // ---- datatype check ----------------------------------------------------------------

    /// The axioms of the data ranges among `atoms`, sorted and de-duplicated.
    fn data_axioms(&self, atoms: &[Atom]) -> Vec<u32> {
        let mut out: Vec<u32> = atoms
            .iter()
            .filter_map(|&a| match self.c.atoms[a as usize] {
                AtomKind::Data(i) => Some(self.c.data_source[i as usize]),
                _ => None,
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn expr(&self, a: Atom) -> &DataRangeExpr {
        match self.c.atoms[a as usize] {
            AtomKind::Data(i) => &self.c.data[i as usize],
            _ => unreachable!("concrete nodes carry data atoms only"),
        }
    }

    /// Whether `k` pairwise different values outside `excluded` are in every range of
    /// `atoms`.
    fn count(&mut self, atoms: &[Atom], k: usize, excluded: &[Value]) -> Tri {
        let key = (atoms.to_vec(), k, excluded.to_vec());
        if let Some(&t) = self.count_memo.get(&key) {
            self.charge(1);
            return t;
        }
        let exprs: Vec<DataRangeExpr> = atoms.iter().map(|&a| self.expr(a).clone()).collect();
        self.charge(8 * (atoms.len() + excluded.len() + 1));
        let t = data_ranges::conjunction_satisfiable(&exprs, &[], k, excluded);
        self.count_memo.insert(key, t);
        t
    }

    fn contains(&mut self, a: Atom, v: &Value) -> Tri {
        if let Some(&t) = self.contains_memo.get(&(a, v.clone())) {
            self.charge(1);
            return t;
        }
        self.charge(8);
        let t = data_ranges::contains(self.expr(a), v);
        self.contains_memo.insert((a, v.clone()), t);
        t
    }

    /// The datatype check over the components of the concrete nodes changed since the last
    /// check (all of them after backtracking). Sets a clash on the first component without
    /// values; otherwise, on an undecided component, closes the branch as undecided.
    fn datatype_check(&mut self) {
        let seeds: Vec<Node> = if self.recheck_all {
            // Without nominals an element asked for is a tree of its own.
            let asked = self.asked.last().filter(|_| self.c.nominals.is_empty());
            (asked.map_or(0, |a| a.node)..self.nodes.len() as Node)
                .filter(|&n| self.nodes[n as usize].concrete)
                .collect()
        } else {
            std::mem::take(&mut self.touched)
        };
        self.touched.clear();
        self.recheck_all = false;
        let mut seen: FxHashSet<Node> = FxHashSet::default();
        let mut undecided: Option<(Dep, Vec<Atom>)> = None;
        for seed in seeds {
            if !self.nodes[seed as usize].active || !seen.insert(seed) {
                continue;
            }
            let mut comp = vec![seed];
            let mut i = 0;
            while i < comp.len() {
                let n = comp[i];
                i += 1;
                for &m in self.cineq.get(&n).map(Vec::as_slice).unwrap_or(&[]) {
                    if self.nodes[m as usize].active && seen.insert(m) {
                        comp.push(m);
                    }
                }
            }
            self.charge(comp.len());
            match self.solve_component(&comp) {
                DataOutcome::Sat => {}
                DataOutcome::Clash(d) => {
                    self.set_clash(d);
                    return;
                }
                DataOutcome::Undecided(d, atoms) => {
                    undecided.get_or_insert((d, atoms));
                }
            }
            if self.over_budget() {
                // `run` reports the exhaustion before using anything.
                return;
            }
        }
        if let Some((d, atoms)) = undecided {
            self.undecided.get_or_insert(atoms);
            self.set_clash(d.union(&Dep::single(UNCERTAIN)));
        }
    }

    fn cnode(&mut self, n: Node) -> Result<CNode, DataOutcome> {
        let mut atoms: Vec<Atom> = self.nodes[n as usize].label.keys().copied().collect();
        atoms.sort_unstable();
        let mut dep = Dep::default();
        for a in &atoms {
            dep = dep.union(&self.nodes[n as usize].label[a]);
        }
        let smallest = atoms
            .iter()
            .filter_map(|&a| match self.expr(a) {
                DataRangeExpr::OneOf(vs) => Some(vs),
                _ => None,
            })
            .min_by_key(|vs| vs.len())
            .cloned();
        let cands = match smallest {
            None => None,
            Some(mut vs) => {
                vs.sort();
                vs.dedup();
                let mut keep = Vec::with_capacity(vs.len());
                'value: for v in vs {
                    for &a in &atoms {
                        match self.contains(a, &v) {
                            Tri::Yes => {}
                            Tri::No => continue 'value,
                            Tri::Unknown => {
                                return Err(DataOutcome::Undecided(dep.clone(), atoms.clone()))
                            }
                        }
                    }
                    keep.push(v);
                }
                Some(keep)
            }
        };
        let empty = match &cands {
            Some(c) => c.is_empty(),
            None => match self.count(&atoms, 1, &[]) {
                Tri::Yes => false,
                Tri::No => true,
                Tri::Unknown => return Err(DataOutcome::Undecided(dep, atoms)),
            },
        };
        if empty {
            return Err(DataOutcome::Clash(dep));
        }
        Ok(CNode {
            node: n,
            atoms,
            dep,
            cands,
        })
    }

    /// The datatype check of one connected component of the `≉` graph.
    fn solve_component(&mut self, comp: &[Node]) -> DataOutcome {
        let mut cs = Vec::with_capacity(comp.len());
        for &n in comp {
            match self.cnode(n) {
                Ok(c) => cs.push(c),
                Err(out) => return out,
            }
        }
        if cs.len() == 1 {
            return DataOutcome::Sat;
        }
        let pos: FxHashMap<Node, usize> = cs.iter().enumerate().map(|(i, c)| (c.node, i)).collect();
        let adj: Vec<Vec<usize>> = cs
            .iter()
            .map(|c| {
                let mut v: Vec<usize> = self
                    .cineq
                    .get(&c.node)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|m| pos.get(m).copied())
                    .collect();
                v.sort_unstable();
                v.dedup();
                v
            })
            .collect();
        // Peel nodes with more values than live neighbours: they get a value last.
        let mut alive = vec![true; cs.len()];
        loop {
            let mut changed = false;
            for i in 0..cs.len() {
                if !alive[i] {
                    continue;
                }
                let deg = adj[i].iter().filter(|&&j| alive[j]).count();
                let big = match &cs[i].cands {
                    Some(c) => c.len() > deg,
                    None => {
                        let atoms = cs[i].atoms.clone();
                        self.count(&atoms, deg + 1, &[]) == Tri::Yes
                    }
                };
                if big {
                    alive[i] = false;
                    changed = true;
                }
            }
            if !changed || self.over_budget() {
                break;
            }
        }
        let rest: Vec<usize> = (0..cs.len()).filter(|&i| alive[i]).collect();
        if rest.is_empty() || self.over_budget() {
            return DataOutcome::Sat;
        }
        // The dependencies of what is left: its labels and the inequalities among it.
        let mut dep = Dep::default();
        let mut atoms: Vec<Atom> = Vec::new();
        for &i in &rest {
            dep = dep.union(&cs[i].dep);
            atoms.extend_from_slice(&cs[i].atoms);
            for &j in &adj[i] {
                if alive[j] && i < j {
                    let (a, b) = (cs[i].node, cs[j].node);
                    if let Some(d) = self.ineq.get(&(a.min(b), a.max(b))) {
                        dep = dep.union(d);
                    }
                }
            }
        }
        let enumerated: Vec<usize> = rest
            .iter()
            .copied()
            .filter(|&i| cs[i].cands.is_some())
            .collect();
        let open: Vec<usize> = rest
            .iter()
            .copied()
            .filter(|&i| cs[i].cands.is_none())
            .collect();
        let mut assigned: Vec<Option<Value>> = vec![None; cs.len()];
        let mut any_undecided = false;
        let sat = self.assign(
            &cs,
            &adj,
            &enumerated,
            0,
            &mut assigned,
            &open,
            &mut any_undecided,
        );
        if sat {
            DataOutcome::Sat
        } else if any_undecided {
            atoms.sort_unstable();
            atoms.dedup();
            DataOutcome::Undecided(dep, atoms)
        } else {
            DataOutcome::Clash(dep)
        }
    }

    /// Backtracking over the enumerated nodes `enumerated[k..]`; at each full assignment the
    /// open nodes are checked. `true` when some assignment works.
    #[allow(clippy::too_many_arguments)]
    fn assign(
        &mut self,
        cs: &[CNode],
        adj: &[Vec<usize>],
        enumerated: &[usize],
        k: usize,
        assigned: &mut Vec<Option<Value>>,
        open: &[usize],
        any_undecided: &mut bool,
    ) -> bool {
        if self.probe() {
            // Over budget: `run` reports the exhaustion before using the answer.
            return true;
        }
        let Some(&i) = enumerated.get(k) else {
            return match self.open_nodes(cs, adj, assigned, open) {
                Tri::Yes => true,
                Tri::No => false,
                Tri::Unknown => {
                    *any_undecided = true;
                    false
                }
            };
        };
        let cands = cs[i].cands.as_ref().expect("enumerated");
        for v in cands {
            if adj[i].iter().any(|&j| assigned[j].as_ref() == Some(v)) {
                continue;
            }
            assigned[i] = Some(v.clone());
            let ok = self.assign(cs, adj, enumerated, k + 1, assigned, open, any_undecided);
            assigned[i] = None;
            if ok {
                return true;
            }
        }
        false
    }

    /// Whether the open (not enumerated) nodes get values, given the values `assigned` to
    /// the enumerated ones: peel again with those values excluded, then every remaining
    /// component is a clique of identical labels and exclusions, whose values are counted, or
    /// its nodes' values are listed and tried.
    fn open_nodes(
        &mut self,
        cs: &[CNode],
        adj: &[Vec<usize>],
        assigned: &[Option<Value>],
        open: &[usize],
    ) -> Tri {
        if open.is_empty() {
            return Tri::Yes;
        }
        let is_open: FxHashSet<usize> = open.iter().copied().collect();
        let excluded: FxHashMap<usize, Vec<Value>> = open
            .iter()
            .map(|&i| {
                let mut vs: Vec<Value> =
                    adj[i].iter().filter_map(|&j| assigned[j].clone()).collect();
                vs.sort();
                vs.dedup();
                (i, vs)
            })
            .collect();
        let mut alive: FxHashSet<usize> = is_open.clone();
        loop {
            let mut peeled = Vec::new();
            let mut order: Vec<usize> = alive.iter().copied().collect();
            order.sort_unstable();
            for i in order {
                let deg = adj[i].iter().filter(|j| alive.contains(j)).count();
                if self.count(&cs[i].atoms, deg + 1, &excluded[&i]) == Tri::Yes {
                    peeled.push(i);
                }
            }
            if peeled.is_empty() || self.over_budget() {
                break;
            }
            for i in peeled {
                alive.remove(&i);
            }
        }
        let mut left: Vec<usize> = alive.iter().copied().collect();
        left.sort_unstable();
        let mut done: FxHashSet<usize> = FxHashSet::default();
        let mut answer = Tri::Yes;
        for &start in &left {
            if !done.insert(start) {
                continue;
            }
            let mut clique = vec![start];
            let mut i = 0;
            while i < clique.len() {
                for &j in &adj[clique[i]] {
                    if alive.contains(&j) && done.insert(j) {
                        clique.push(j);
                    }
                }
                i += 1;
            }
            let first = clique[0];
            let uniform = clique.iter().all(|&a| {
                cs[a].atoms == cs[first].atoms
                    && excluded[&a] == excluded[&first]
                    && clique
                        .iter()
                        .all(|&b| a == b || adj[a].binary_search(&b).is_ok())
            });
            if !uniform {
                match self.assign_listed(cs, adj, assigned, &excluded, &clique) {
                    Tri::Yes => {}
                    Tri::No => return Tri::No,
                    Tri::Unknown => answer = Tri::Unknown,
                }
                continue;
            }
            match self.count(&cs[first].atoms, clique.len(), &excluded[&first]) {
                Tri::Yes => {}
                Tri::No => return Tri::No,
                Tri::Unknown => answer = Tri::Unknown,
            }
        }
        answer
    }

    /// Whether the open nodes `comp`, a component of what is left, get values, by trying
    /// those each may have; unknown when they cannot be listed. No node has more than it has
    /// neighbours, or it would have been peeled.
    fn assign_listed(
        &mut self,
        cs: &[CNode],
        adj: &[Vec<usize>],
        assigned: &[Option<Value>],
        excluded: &FxHashMap<usize, Vec<Value>>,
        comp: &[usize],
    ) -> Tri {
        let mut cs = cs.to_vec();
        for &i in comp {
            let ranges: Vec<DataRangeExpr> =
                cs[i].atoms.iter().map(|&a| self.expr(a).clone()).collect();
            self.charge(8 * (ranges.len() + excluded[&i].len() + 1));
            cs[i].cands = data_ranges::conjunction_values(&ranges, &excluded[&i], adj[i].len());
            if cs[i].cands.is_none() {
                return Tri::Unknown;
            }
        }
        let mut assigned = assigned.to_vec();
        Tri::from(self.assign(&cs, adj, comp, 0, &mut assigned, &[], &mut false))
    }
}

fn remove_role(adj: &mut FxHashMap<Node, Vec<Role>>, n: Node, r: Role) {
    if let Some(rs) = adj.get_mut(&n) {
        if let Some(pos) = rs.iter().rposition(|&x| x == r) {
            rs.remove(pos);
        }
        if rs.is_empty() {
            adj.remove(&n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::clausify::clausify;
    use super::super::model::Individual;
    use super::*;
    use crate::owl2dl::extract;
    use oxrdf::{NamedNode, Term};
    use sparq_core::Graph;

    /// The NI-rule names a root's neighbours only for an at-most clause of the running
    /// attempt. `≤1 r.(≥2 s.D)` at `o` defines a superset atom of its filler twice: for
    /// the eager attempt where the restriction counts (`∃r⁻.⊤ ⊓ ≥2 s.D`), for the plain one
    /// at every node. Both definitions are at-most clauses `≤1 s.D`, the eager one first.
    /// With an `r`-predecessor of `o` both match an `s`-neighbour of `o`; the plain attempt
    /// must take its own.
    #[test]
    fn the_ni_rule_skips_an_at_most_of_the_other_attempt() {
        let body = r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :D a owl:Class . :r a owl:ObjectProperty . :s a owl:ObjectProperty .
            :q a owl:NamedIndividual ; :r :o .
            :o a owl:NamedIndividual , [ a owl:Restriction ; owl:onProperty :r ;
                owl:maxQualifiedCardinality "1"^^xsd:nonNegativeInteger ; owl:onClass
                [ a owl:Restriction ; owl:onProperty :s ;
                  owl:minQualifiedCardinality "2"^^xsd:nonNegativeInteger ; owl:onClass :D ] ] .
        "#;
        let (d, triples) = Graph::parse_to_triples(body, "turtle").unwrap();
        let onto = extract(&d, &triples).unwrap();
        let c = clausify(
            &d,
            &onto,
            Budget::default().max_steps,
            Default::default(),
            &Cell::new(0),
        )
        .unwrap();
        let index = ClauseIndex::new(&c);
        let id = |frag: &str| {
            d.lookup(&Term::NamedNode(NamedNode::new_unchecked(format!(
                "http://ex/{frag}"
            ))))
        };
        let class = c.classes.iter().find(|&&(i, _)| i == id("D")).unwrap().1;
        let s = Role {
            idx: c.roles.iter().position(|&i| i == id("s")).unwrap() as u32,
            inv: false,
        };
        let scope = |k: usize| c.clauses[index.ni[k].0 as usize].scoped;
        let eager = (0..index.ni.len()).position(|k| scope(k) == Some(true));
        let plain = (0..index.ni.len()).position(|k| scope(k) == Some(false));
        assert!(eager < plain, "{eager:?} {plain:?}");
        let mut t = Tableau::new(&c, &index, Budget::default());
        for _ in &c.abox.individuals {
            t.add_root();
        }
        for &(a, n, _) in &c.abox.concepts {
            t.assert_concept(n, a);
        }
        for &(r, a, b, _) in &c.abox.roles {
            t.assert_role(r, a, b);
        }
        // `w` hangs from another root and joins `o` off the tree.
        let o = c
            .abox
            .individuals
            .iter()
            .position(|i| matches!(i, Individual::Named(n) if *n == id("o")))
            .unwrap() as Node;
        let p = t.add_root();
        let w = t.new_node(Some(p));
        t.add_role(s, o, w, &Dep::default());
        t.add_concept(w, class, &Dep::default());
        let (k, _) = t.ni_clause(o, w).expect("an at-most at o counts w");
        assert_eq!(Some(k as usize), plain);
    }

    /// A blocked child of a root is replaced by a copy of its blocker hung from that root.
    /// A blocker under another root that also joins this one off the tree would give its
    /// copy two edges to the same root collapsed into one, so only children of the same
    /// root block each other where a nominal can join nodes off the tree.
    #[test]
    fn children_of_different_roots_do_not_block_each_other() {
        let body = r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :D a owl:Class . :s a owl:ObjectProperty .
            :E owl:equivalentClass [ owl:oneOf ( :o ) ] . :o a owl:NamedIndividual .
            :E a owl:Class .
            :D owl:equivalentClass [ a owl:Restriction ; owl:onProperty :s ; owl:someValuesFrom :D ] .
        "#;
        let (d, triples) = Graph::parse_to_triples(body, "turtle").unwrap();
        let onto = extract(&d, &triples).unwrap();
        let c = clausify(
            &d,
            &onto,
            Budget::default().max_steps,
            Default::default(),
            &Cell::new(0),
        )
        .unwrap();
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let s = Role { idx: 0, inv: false };
        let (p, q) = (t.add_root(), t.add_root());
        let b = t.new_node(Some(q));
        t.add_role(s, q, b, &Dep::default());
        t.add_role(s, p, b, &Dep::default());
        let w = t.new_node(Some(p));
        t.add_role(s, p, w, &Dep::default());
        assert!(!t.blocking()[w as usize].0);
        let v = t.new_node(Some(p));
        t.add_role(s, p, v, &Dep::default());
        assert!(t.blocking()[v as usize].0, "a sibling still blocks");
    }

    /// As above without a nominal: no edge joins nodes off the tree, so a node under one root
    /// is blocked by its like under another.
    #[test]
    fn without_nominals_children_of_different_roots_block_each_other() {
        let (d, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :D a owl:Class . :s a owl:ObjectProperty .
            :D owl:equivalentClass [ a owl:Restriction ; owl:onProperty :s ; owl:someValuesFrom :D ] .
        "#,
        );
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let s = Role { idx: 0, inv: false };
        let (p, q) = (t.add_root(), t.add_root());
        let b = t.new_node(Some(q));
        t.add_role(s, q, b, &Dep::default());
        let w = t.new_node(Some(p));
        t.add_role(s, p, w, &Dep::default());
        assert!(t.blocking()[w as usize].0);
        t.add_concept(p, class(&d, &c, "D"), &Dep::default());
        assert!(!t.blocking()[w as usize].0, "the parents' labels differ");
    }

    /// The dictionary and clauses of the ontology `body`.
    fn setup(body: &str) -> (sparq_core::dict::Dict, Clauses) {
        let (d, triples) = Graph::parse_to_triples(body, "turtle").unwrap();
        let onto = extract(&d, &triples).unwrap();
        let c = clausify(
            &d,
            &onto,
            Budget::default().max_steps,
            Default::default(),
            &Cell::new(0),
        )
        .unwrap();
        (d, c)
    }

    fn class(d: &sparq_core::dict::Dict, c: &Clauses, frag: &str) -> Atom {
        let id = d.lookup(&Term::NamedNode(NamedNode::new_unchecked(format!(
            "http://ex/{frag}"
        ))));
        c.classes.iter().find(|&&(i, _)| i == id).unwrap().1
    }

    /// Blocking compares labels by hash: the hash of a label does not depend on the order
    /// its atoms came in, and undoing an atom restores it.
    #[test]
    fn labels_gained_in_any_order_block_alike() {
        let (d, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :A a owl:Class . :B a owl:Class . :C a owl:Class . :s a owl:ObjectProperty .
            :A owl:equivalentClass [ a owl:Restriction ; owl:onProperty :s ; owl:someValuesFrom :B ] .
        "#,
        );
        let (a, b, cc) = (class(&d, &c, "A"), class(&d, &c, "B"), class(&d, &c, "C"));
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let s = Role { idx: 0, inv: false };
        let p = t.add_root();
        let (v, w) = (t.new_node(Some(p)), t.new_node(Some(p)));
        for (n, atoms) in [(v, [a, b]), (w, [b, a])] {
            t.add_role(s, p, n, &Dep::default());
            for x in atoms {
                t.add_concept(n, x, &Dep::default());
            }
        }
        assert!(
            t.blocking()[w as usize].0,
            "the same label in another order"
        );
        let mark = t.trail.len();
        t.add_concept(w, cc, &Dep::default());
        assert!(!t.blocking()[w as usize].0, "a larger label");
        t.undo_to(mark);
        assert!(t.blocking()[w as usize].0, "the label as it was");
    }

    /// A merge queues only what the surviving node gains: an atom it takes over still
    /// reaches the clauses of its old neighbours (`∃s.A ⊑ B` at its parent).
    #[test]
    fn a_merged_atom_reaches_the_neighbours_clauses() {
        let (d, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            :A a owl:Class . :B a owl:Class . :s a owl:ObjectProperty .
            [ a owl:Restriction ; owl:onProperty :s ; owl:someValuesFrom :A ] rdfs:subClassOf :B .
        "#,
        );
        let (a, b) = (class(&d, &c, "A"), class(&d, &c, "B"));
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let s = Role { idx: 0, inv: false };
        let (p, q) = (t.add_root(), t.add_root());
        let u = t.new_node(Some(p));
        t.add_role(s, p, u, &Dep::default());
        let w = t.new_node(Some(q));
        t.add_role(s, q, w, &Dep::default());
        t.add_concept(w, a, &Dep::default());
        assert_eq!(t.run(), Ok(true));
        assert!(!t.nodes[p as usize].label.contains_key(&b));
        // `u` survives and gains `A`; its edge from `p` is not new.
        t.merge(u, w, &Dep::default());
        assert_eq!(t.run(), Ok(true));
        assert!(
            t.nodes[p as usize].label.contains_key(&b),
            "p has an s-neighbour in A"
        );
    }

    /// A branch can open while nodes are queued for matching (the NI-rule's choice opens in
    /// the middle of a match). Backtracking empties the queue but keeps the facts from
    /// before the branch: what they match must be queued again. Here `E(x)` is queued when
    /// the branch on `X ⊑ G ⊔ H` opens, and its first alternative clashes.
    #[test]
    fn a_match_queued_when_a_branch_opens_survives_backtracking() {
        let (d, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            :X a owl:Class . :G a owl:Class . :H a owl:Class . :E a owl:Class . :F a owl:Class .
            :X rdfs:subClassOf [ a owl:Class ; owl:unionOf ( :G :H ) ] .
            :E rdfs:subClassOf :F .
        "#,
        );
        let (x_, e, f) = (class(&d, &c, "X"), class(&d, &c, "E"), class(&d, &c, "F"));
        let disj = c
            .clauses
            .iter()
            .position(|cl| cl.head.len() == 2 && cl.body_x == vec![x_])
            .unwrap() as u32;
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let x = t.add_root();
        t.add_concept(x, x_, &Dep::default());
        assert_eq!(t.run(), Ok(true));
        t.add_concept(x, e, &Dep::default());
        let level = t.branches.len() as u32;
        t.open(t.disjuncts(Instance {
            clause: disj,
            nodes: vec![x],
            deps: Dep::default(),
        }));
        t.set_clash(Dep::single(level));
        assert_eq!(t.run(), Ok(true));
        assert!(t.nodes[x as usize].label.contains_key(&f), "E ⊑ F at x");
    }

    const CROWDED: &str = r#"
        @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
        :X a owl:Class . :G a owl:Class . :H a owl:Class . :r a owl:ObjectProperty .
        :X rdfs:subClassOf [ a owl:Class ; owl:unionOf ( :G :H ) ] ,
            [ a owl:Restriction ; owl:onProperty :r ;
              owl:maxCardinality "2"^^xsd:nonNegativeInteger ] .
    "#;

    /// A root in no class with three `r`-neighbours, and the clauses of `:X ⊑ :G ⊔ :H` and
    /// of `:X ⊑ ≤2 :r` ([`CROWDED`]) opened there as a choice.
    fn crowded<'c>(c: &'c Clauses, index: &'c ClauseIndex) -> (Tableau<'c>, [Choice; 2]) {
        let mut t = Tableau::new(c, index, Budget::default());
        let nodes: Vec<Node> = (0..4).map(|_| t.add_root()).collect();
        for &y in &nodes[1..] {
            t.assert_role(Role { idx: 0, inv: false }, nodes[0], y);
        }
        assert_eq!(t.run(), Ok(true));
        let at_most = index.counted.iter().position(Option::is_some).unwrap();
        let union = |cl: &Clause| cl.n_y == 0 && cl.head.len() == 2;
        let union = c.clauses.iter().position(union).unwrap();
        let choices = [(union, 1), (at_most, 4)].map(|(clause, n)| {
            t.disjuncts(Instance {
                clause: clause as u32,
                nodes: nodes[..n].to_vec(),
                deps: Dep::default(),
            })
        });
        (t, choices)
    }

    /// A merge refuted above a branch point stays refuted on its later alternatives, unless
    /// what refuted it depended on the alternative given up.
    #[test]
    fn a_refuted_merge_outlives_the_branch_points_it_does_not_depend_on() {
        let (_, c) = setup(CROWDED);
        let index = ClauseIndex::new(&c);
        for (clash, kept) in [
            (Dep::single(1), true),
            (Dep::from_sorted(vec![0, 1]), false),
        ] {
            let (mut t, [union, merge]) = crowded(&c, &index);
            t.open(union);
            t.open(merge);
            assert!(t.backtrack(clash.clone()));
            assert_eq!(t.ineq.get(&(1, 2)), Some(&clash.without(1)));
            // The merge's last two alternatives close on the union's first.
            assert!(t.backtrack(Dep::single(0)));
            assert_eq!(t.branches.len(), 0);
            assert_eq!(t.ineq.get(&(1, 2)), kept.then_some(&Dep::default()));
        }
    }

    /// The same when the upper branch point ran out of alternatives before the lower one
    /// closes.
    #[test]
    fn a_refuted_merge_outlives_an_exhausted_branch_point() {
        let (_, c) = setup(CROWDED);
        let index = ClauseIndex::new(&c);
        let (mut t, [union, merge]) = crowded(&c, &index);
        t.open(union);
        t.open(merge);
        assert!(t.backtrack(Dep::single(1)));
        assert!(t.backtrack(Dep::from_sorted(vec![0, 1])));
        assert_eq!(t.branches.len(), 1, "the last merge is forced");
        assert!(t.backtrack(Dep::single(0)));
        assert_eq!(t.ineq.get(&(1, 2)), Some(&Dep::default()));
        assert_eq!(t.ineq.get(&(1, 3)), None);
    }

    /// The at-most clauses queued when a branch opens are queued after backtracking, in the
    /// same order, whether they left the queue or joined it since.
    #[test]
    fn the_queue_of_at_most_clauses_is_restored_on_backtracking() {
        let (d, c) = setup(CROWDED);
        let index = ClauseIndex::new(&c);
        let (mut t, [union, _]) = crowded(&c, &index);
        let x_ = class(&d, &c, "X");
        let mut centres = vec![0];
        for _ in 0..2 {
            let x = t.add_root();
            for _ in 0..3 {
                let y = t.add_root();
                t.assert_role(Role { idx: 0, inv: false }, x, y);
            }
            centres.push(x);
        }
        let queue_at = |t: &mut Tableau, x: Node, dep: Dep| {
            t.add_concept(x, x_, &dep);
            t.match_node(x, None);
        };
        queue_at(&mut t, centres[0], Dep::default());
        queue_at(&mut t, centres[1], Dep::default());
        let queue = t.queue.clone();
        let (at_most, _) = queue[0];
        assert_eq!(queue, [(at_most, centres[0]), (at_most, centres[1])]);
        t.open(union);
        // The first centre's neighbours are merged down to two, and a third centre joins.
        let inst = t.unmet(at_most, centres[0]).expect("three neighbours");
        t.open(t.disjuncts(inst));
        queue_at(&mut t, centres[2], Dep::single(0));
        assert!(t.fewest_alternatives().is_some());
        assert_eq!(t.queue, [(at_most, centres[1]), (at_most, centres[2])]);
        assert!(t.backtrack(Dep::single(0)));
        assert_eq!(t.queue, queue);
        assert_eq!(t.queued, queue.into_iter().collect());
    }

    /// The set of neighbours to settle is one with as few open merges as there is.
    #[test]
    fn neighbours_that_cannot_be_merged_are_picked_together() {
        let (_, c) = setup(CROWDED);
        let index = ClauseIndex::new(&c);
        let (mut t, _) = crowded(&c, &index);
        let ys: Vec<Node> = (0..5).map(|_| t.add_root()).collect();
        for (i, j) in [(2, 3), (2, 4), (3, 4)] {
            t.assert_different(ys[i], ys[j]);
        }
        let at_most = index.counted.iter().position(Option::is_some).unwrap();
        let factor = &index.counted[at_most].as_ref().unwrap()[0];
        let picked = t.most_apart(at_most as u32, factor, 0, ys.clone());
        assert_eq!(picked, &ys[2..]);
    }

    /// A nominal merge queued when a branch opens is queued again on backtracking: here
    /// `y` gains `{a}` just before the branch, so it is still `a`'s node afterwards.
    #[test]
    fn a_nominal_merge_queued_when_a_branch_opens_survives_backtracking() {
        let (d, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            :X a owl:Class . :G a owl:Class . :H a owl:Class . :N a owl:Class .
            :a a owl:NamedIndividual , :X .
            :X rdfs:subClassOf [ a owl:Class ; owl:unionOf ( :G :H ) ] .
            :N owl:equivalentClass [ a owl:Class ; owl:oneOf ( :a ) ] .
        "#,
        );
        let x_ = class(&d, &c, "X");
        let nom = c
            .atoms
            .iter()
            .position(|k| matches!(k, AtomKind::Nominal(_)))
            .unwrap() as Atom;
        let disj = c
            .clauses
            .iter()
            .position(|cl| cl.head.len() == 2 && cl.body_x == vec![x_])
            .unwrap() as u32;
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        for _ in &c.abox.individuals {
            t.add_root();
        }
        for &(a, n, _) in &c.abox.concepts {
            t.assert_concept(n, a);
        }
        assert_eq!(t.run(), Ok(true));
        let a = 0;
        let y = t.new_node(Some(a));
        t.add_concept(y, nom, &Dep::default());
        let level = t.branches.len() as u32;
        t.open(t.disjuncts(Instance {
            clause: disj,
            nodes: vec![a],
            deps: Dep::default(),
        }));
        t.set_clash(Dep::single(level));
        assert_eq!(t.run(), Ok(true));
        assert!(!t.nodes[y as usize].active, "y is merged into a");
    }

    /// A branch that opens in the middle of matching a node matches that node again in
    /// full on backtracking: the rest of its matches were never queued anywhere.
    #[test]
    fn the_node_being_matched_when_a_branch_opens_is_matched_again() {
        let (d, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            :X a owl:Class . :G a owl:Class . :H a owl:Class . :E a owl:Class . :F a owl:Class .
            :X rdfs:subClassOf [ a owl:Class ; owl:unionOf ( :G :H ) ] .
            :E rdfs:subClassOf :F .
        "#,
        );
        let (x_, e, f) = (class(&d, &c, "X"), class(&d, &c, "E"), class(&d, &c, "F"));
        let disj = c
            .clauses
            .iter()
            .position(|cl| cl.head.len() == 2 && cl.body_x == vec![x_])
            .unwrap() as u32;
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let x = t.add_root();
        t.add_concept(x, x_, &Dep::default());
        assert_eq!(t.run(), Ok(true));
        t.add_concept(x, e, &Dep::default());
        // `x` is taken off the queue to be matched, as `run` does, and the branch opens
        // before its match of `E ⊑ F` is applied.
        assert_eq!(t.dirty.pop(), Some(x));
        t.in_dirty[x as usize] = false;
        t.only[x as usize] = None;
        t.centre = Some(x);
        let level = t.branches.len() as u32;
        t.open(t.disjuncts(Instance {
            clause: disj,
            nodes: vec![x],
            deps: Dep::default(),
        }));
        t.centre = None;
        t.set_clash(Dep::single(level));
        assert_eq!(t.run(), Ok(true));
        assert!(t.nodes[x as usize].label.contains_key(&f), "E ⊑ F at x");
    }

    /// Label comparisons are remembered per label state: a label that changes after a
    /// comparison is compared afresh.
    #[test]
    fn a_remembered_label_comparison_ends_when_a_label_changes() {
        let (d, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :A a owl:Class . :C a owl:Class .
        "#,
        );
        let (a, cc) = (class(&d, &c, "A"), class(&d, &c, "C"));
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let (v, w) = (t.add_root(), t.add_root());
        t.add_concept(v, a, &Dep::default());
        t.add_concept(w, a, &Dep::default());
        assert!(t.same_label(v, w));
        let mark = t.trail.len();
        t.add_concept(w, cc, &Dep::default());
        assert!(!t.same_label(v, w), "w gained C");
        t.undo_to(mark);
        assert!(t.same_label(v, w), "the undo");
        t.add_concept(v, cc, &Dep::default());
        assert!(!t.same_label(v, w), "v gained C");
        let mark = t.trail.len();
        t.add_concept(w, cc, &Dep::default());
        assert!(t.same_label(v, w), "both have C");
        t.undo_to(mark);
        assert!(!t.same_label(v, w), "w lost C again");
    }

    /// Pruning deactivates a node's whole subtree, found through the children lists, and
    /// undoing it and the nodes' creation leaves the lists as they were.
    #[test]
    fn pruning_reaches_every_descendant() {
        let (_, c) = setup(
            r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :A a owl:Class .
        "#,
        );
        let index = ClauseIndex::new(&c);
        let mut t = Tableau::new(&c, &index, Budget::default());
        let r = t.add_root();
        let start = t.trail.len();
        let u = t.new_node(Some(r));
        let (v, w) = (t.new_node(Some(u)), t.new_node(Some(u)));
        let g = t.new_node(Some(v));
        let mark = t.trail.len();
        t.prune_descendants(u);
        assert!(t.nodes[u as usize].active, "the root of the prune stays");
        for n in [v, w, g] {
            assert!(!t.nodes[n as usize].active, "{n} is a descendant");
        }
        t.undo_to(mark);
        assert!([u, v, w, g].iter().all(|&n| t.nodes[n as usize].active));
        t.undo_to(start);
        assert!(t.nodes[r as usize].children.is_empty());
    }
}

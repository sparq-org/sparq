import Crdt.Mutators

/-! Replicas that mint dots by `CRDT-DOT-1` and exchange fragments over a
network that may lose, duplicate, delay, reorder and group them.

Uniqueness of dots, their freshness and the agreement of any two reachable
states are derived here, not assumed. -/

namespace Crdt
open State

/-- A dot of `CRDT-DOT-1`. The counter is never zero. -/
@[ext] structure Dot (R : Type) where
  replica : R
  counter : Nat
  pos : 0 < counter
deriving DecidableEq

variable {Q R : Type}

/-- The dots that replica `r` mints for `ins` when its counter stands at `n`. -/
def mint (r : R) (n : Nat) (ins : List Q) (q : Q) (d : Dot R) : Prop :=
  ∃ i, ins[i]? = some q ∧ d.replica = r ∧ d.counter = n + 1 + i

theorem mint_one {r : R} {n : Nat} {ins : List Q} {q q' : Q} {d : Dot R}
    (h : mint r n ins q d) (h' : mint r n ins q' d) : q = q' := by
  obtain ⟨i, e, _, c⟩ := h
  obtain ⟨j, e', _, c'⟩ := h'
  obtain rfl : i = j := by omega
  exact Option.some.inj (e ▸ e')

theorem mint_inserted (r : R) (n : Nat) (ins : List Q) (q : Q) :
    Inserted (mint r n ins) q ↔ q ∈ ins := by
  refine ⟨fun ⟨d, i, e, _⟩ => List.mem_of_getElem? e, fun m => ?_⟩
  obtain ⟨i, lt, e⟩ := List.getElem_of_mem m
  exact ⟨⟨r, n + 1 + i, by omega⟩, i, by simp [lt, e], rfl, rfl⟩

/-- `CRDT-MUT-1`: a duplicate-free insertion list mints one dot per quad. -/
theorem mint_unique {r : R} {n : Nat} {ins : List Q} (nd : ins.Nodup) {q : Q} (h : q ∈ ins) :
    ∃ d, ∀ d', mint r n ins q d' ↔ d' = d := by
  obtain ⟨i, lt, e⟩ := List.getElem_of_mem h
  refine ⟨⟨r, n + 1 + i, by omega⟩, fun d' => ⟨?_, ?_⟩⟩
  · rintro ⟨j, e', rfl, c⟩
    obtain ⟨lt', e'⟩ := List.getElem?_eq_some_iff.1 e'
    have ne := List.pairwise_iff_getElem.1 nd
    have : j = i := by
      rcases Nat.lt_trichotomy i j with o | o | o
      · exact (ne i j lt lt' o (e.trans e'.symm)).elim
      · exact o.symm
      · exact (ne j i lt' lt o (e'.trans e.symm)).elim
    exact Dot.ext rfl (this ▸ c)
  · rintro rfl
    exact ⟨i, by simp [lt, e], rfl, rfl⟩

/-- `state` and `count` are what a replica stores. The rest is bookkeeping for
    the theorems: the deltas each replica has incorporated, all deltas created,
    and the fragments in transit with the deltas that they join. -/
structure Sys (Q R : Type) where
  state : R → State Q (Dot R)
  count : R → Nat
  seen : R → State Q (Dot R) → Prop
  made : State Q (Dot R) → Prop
  mail : State Q (Dot R) → (State Q (Dot R) → Prop) → Prop

namespace Sys

def init : Sys Q R := ⟨fun _ => bot, fun _ => 0, fun _ _ => False, fun _ => False, fun _ _ => False⟩

/-- The delta of an operation at `r` with removed quads `del` and inserted quads `ins`. -/
def delta (s : Sys Q R) (r : R) (del : Q → Prop) (ins : List Q) : State Q (Dot R) :=
  update (s.state r) del (mint r (s.count r) ins)

variable [DecidableEq R]

/-- Replica `r` joins a fragment `x` that stands for the deltas `p`. -/
def merge (s : Sys Q R) (r : R) (x : State Q (Dot R)) (p : State Q (Dot R) → Prop) : Sys Q R :=
  { s with
    state := fun r' => if r' = r then s.state r ⊔ x else s.state r'
    seen := fun r' => if r' = r then fun t => s.seen r t ∨ p t else s.seen r' }

def post (s : Sys Q R) (x : State Q (Dot R)) (p : State Q (Dot R) → Prop) : Sys Q R :=
  { s with mail := fun y p' => s.mail y p' ∨ (y = x ∧ p' = p) }

/-- One local operation: mint, join locally and publish the delta. -/
def operate (s : Sys Q R) (r : R) (del : Q → Prop) (ins : List Q) : Sys Q R :=
  let x := s.delta r del ins
  let t := (s.merge r x (· = x)).post x (· = x)
  { t with
    count := fun r' => if r' = r then s.count r + ins.length else s.count r'
    made := fun y => s.made y ∨ y = x }

/-- Fragments stay in `mail`, so they can arrive late, repeatedly or never. -/
inductive Step : Sys Q R → Sys Q R → Prop
  | operate (s) (r : R) (del : Q → Prop) (ins : List Q) : Step s (s.operate r del ins)
  | snapshot (s : Sys Q R) (r : R) : Step s (s.post (s.state r) (s.seen r))
  | group (s : Sys Q R) {x y p p'} : s.mail x p → s.mail y p' →
      Step s (s.post (x ⊔ y) fun t => p t ∨ p' t)
  | receive (s : Sys Q R) (r : R) {x p} : s.mail x p → Step s (s.merge r x p)

inductive Reachable : Sys Q R → Prop
  | init : Reachable init
  | step {s t} : Reachable s → Step s t → Reachable t

structure Inv (s : Sys Q R) : Prop where
  wf : ∀ x, s.made x → x.WF
  bound : ∀ x, s.made x → ∀ d, x.ctx d → d.counter ≤ s.count d.replica
  owner : ∀ x y, s.made x → s.made y → Agree x y
  state : ∀ r, (∀ x, s.seen r x → s.made x) ∧ s.state r = sup (s.seen r)
  mail : ∀ x p, s.mail x p → (∀ y, p y → s.made y) ∧ x = sup p

omit [DecidableEq R] in
theorem Inv.sup_bound {s : Sys Q R} (h : Inv s) {p : State Q (Dot R) → Prop}
    (k : ∀ x, p x → s.made x) (d : Dot R) : (sup p).ctx d → d.counter ≤ s.count d.replica :=
  fun ⟨x, m, c⟩ => h.bound x (k x m) d c

omit [DecidableEq R] in
theorem Inv.sup_agree {s : Sys Q R} (h : Inv s) {p p' : State Q (Dot R) → Prop}
    (k : ∀ x, p x → s.made x) (k' : ∀ x, p' x → s.made x) : Agree (sup p) (sup p') :=
  fun q q' d ⟨⟨x, m, l⟩, _⟩ ⟨⟨y, m', l'⟩, _⟩ => h.owner x y (k x m) (k' y m') q q' d l l'

omit [DecidableEq R] in
theorem Inv.fresh {s : Sys Q R} (h : Inv s) (r : R) (ins : List Q) :
    Fresh (s.state r) (mint r (s.count r) ins) where
  unseen q d := by
    rintro ⟨i, _, rfl, c⟩ m
    rw [(h.state _).2] at m
    have := h.sup_bound (h.state _).1 d m
    omega
  one _ _ _ := mint_one

theorem Inv.merge {s : Sys Q R} (h : Inv s) (r : R) {x p}
    (k : ∀ y, p y → s.made y) (e : x = sup p) : Inv (s.merge r x p) where
  wf := h.wf
  bound := h.bound
  owner := h.owner
  mail := h.mail
  state r' := by
    by_cases e' : r' = r
    · subst e'
      simp only [Sys.merge, if_true]
      refine ⟨fun y => fun | .inl m => (h.state r').1 y m | .inr m => k y m, ?_⟩
      rw [(h.state r').2, e]
      exact sup_or ..
    · simpa [Sys.merge, e'] using h.state r'

omit [DecidableEq R] in
theorem Inv.post {s : Sys Q R} (h : Inv s) {x p}
    (k : ∀ y, p y → s.made y) (e : x = sup p) : Inv (s.post x p) where
  wf := h.wf
  bound := h.bound
  owner := h.owner
  state := h.state
  mail := by
    rintro y p' (m | ⟨rfl, rfl⟩)
    · exact h.mail y p' m
    · exact ⟨k, e⟩

/-- The new delta fits the log: counters move on and the new dots are unused. -/
theorem Inv.log {s : Sys Q R} (h : Inv s) (r : R) (del : Q → Prop) (ins : List Q) :
    Inv { s with
      count := fun r' => if r' = r then s.count r + ins.length else s.count r'
      made := fun y => s.made y ∨ y = s.delta r del ins } := by
  have grow r' : s.count r' ≤ if r' = r then s.count r + ins.length else s.count r' := by
    split <;> simp_all
  have old {x q q' d} (m : s.made x) (l : (s.delta r del ins).live q d) (l' : x.live q' d) :
      False := by
    obtain ⟨i, _, rfl, c⟩ := l
    have := h.bound x m d (h.wf x m q' d l')
    omega
  constructor
  · rintro x (m | rfl)
    · exact h.wf x m
    · exact fun q _ l => .inl ⟨q, l⟩
  · rintro x (m | rfl) d c
    · exact Nat.le_trans (h.bound x m d c) (grow _)
    · rcases c with ⟨q, i, e, rfl, c⟩ | ⟨q, _, l⟩
      · have := (List.getElem?_eq_some_iff.1 e).1
        simp only [if_true]
        omega
      · rw [(h.state r).2] at l
        exact Nat.le_trans (h.sup_bound (h.state r).1 d
          (sup_wf (fun y m => h.wf y ((h.state r).1 y m)) q d l)) (grow _)
  · rintro x y (m | rfl) (m' | rfl) q q' d l l'
    · exact h.owner x y m m' q q' d l l'
    · exact (old m l' l).elim
    · exact (old m' l l').elim
    · exact mint_one l l'
  · exact fun r' => ⟨fun x m => .inl ((h.state r').1 x m), (h.state r').2⟩
  · exact fun x p m => ⟨fun y m' => .inl ((h.mail x p m).1 y m'), (h.mail x p m).2⟩

theorem Reachable.inv {s : Sys Q R} (h : Reachable s) : Inv s := by
  induction h with
  | init => constructor <;> simp [Sys.init, sup_none]
  | @step s _ _ t ih =>
    cases t with
    | operate r del ins =>
      have k y (e : y = s.delta r del ins) : s.made y ∨ y = s.delta r del ins := .inr e
      have e : s.delta r del ins = sup (· = s.delta r del ins) := (sup_one _).symm
      exact ((ih.log r del ins).merge r k e).post (fun y m => .inr m) e
    | snapshot r => exact ih.post (ih.state r).1 (ih.state r).2
    | group m m' =>
      have ⟨k, e⟩ := ih.mail _ _ m
      have ⟨k', e'⟩ := ih.mail _ _ m'
      refine ih.post (fun y => fun | .inl a => k y a | .inr a => k' y a) ?_
      rw [e, e']
      exact sup_or ..
    | receive r m => exact ih.merge r (ih.mail _ _ m).1 (ih.mail _ _ m).2

/-! ## Consequences for reachable systems -/

section
variable {s : Sys Q R} (h : Reachable s)
include h

theorem Reachable.wf (r : R) : (s.state r).WF := by
  rw [(h.inv.state r).2]
  exact sup_wf fun x m => h.inv.wf x ((h.inv.state r).1 x m)

/-- Any two replicas, including one and itself, name the same quad for a dot. -/
theorem Reachable.agree (r r' : R) : Agree (s.state r) (s.state r') := by
  rw [(h.inv.state r).2, (h.inv.state r').2]
  exact h.inv.sup_agree (h.inv.state r).1 (h.inv.state r').1

theorem Reachable.unique (r : R) : (s.state r).Unique := h.agree r r

/-- The same holds against every fragment that a replica may still receive. -/
theorem Reachable.agree_mail (r : R) {x p} (m : s.mail x p) : Agree (s.state r) x := by
  rw [(h.inv.state r).2, (h.inv.mail x p m).2]
  exact h.inv.sup_agree (h.inv.state r).1 (h.inv.mail x p m).1

/-- The next dot of `r` is unknown to every replica and every fragment in transit. -/
theorem Reachable.next_unused (r : R) {d : Dot R} (e : d.replica = r) (c : s.count r < d.counter) :
    (∀ r', ¬(s.state r').ctx d) ∧ ∀ x p, s.mail x p → ¬x.ctx d := by
  subst e
  constructor
  · intro r' m
    rw [(h.inv.state r').2] at m
    exact Nat.not_lt.2 (h.inv.sup_bound (h.inv.state r').1 d m) c
  · intro x p m l
    rw [(h.inv.mail x p m).2] at l
    exact Nat.not_lt.2 (h.inv.sup_bound (h.inv.mail x p m).1 d l) c

/-- The visible effect of an operation at its origin, with no side condition. -/
theorem Reachable.operate_visible (r : R) (del : Q → Prop) (ins : List Q) (q : Q) :
    ((s.operate r del ins).state r).visible q ↔ ((s.state r).visible q ∧ ¬del q) ∨ q ∈ ins := by
  have e : (s.operate r del ins).state r = s.state r ⊔ s.delta r del ins := by
    simp [Sys.operate, Sys.merge, Sys.post]
  rw [e, Sys.delta, visible_update (h.wf r) (h.unique r) (h.inv.fresh r ins), mint_inserted]

/-- `CRDT-SEC-2` for a running system: replicas that have incorporated the same
    deltas, by any route, are in the same state. -/
theorem Reachable.converged {r r' : R} (same : ∀ x, s.seen r x ↔ s.seen r' x) :
    s.state r = s.state r' := by
  rw [(h.inv.state r).2, (h.inv.state r').2]
  exact sup_congr same

/-- Once every delta made has reached every replica, all replicas are equal. -/
theorem Reachable.quiescent (all : ∀ r x, s.made x → s.seen r x) (r r' : R) :
    s.state r = s.state r' :=
  h.converged fun x => ⟨fun m => all r' x ((h.inv.state r).1 x m),
    fun m => all r x ((h.inv.state r').1 x m)⟩

/-- What a replica shows, in terms of the deltas it has incorporated: a quad is
    visible when one of them adds it with a dot that none of them removes or replaces. -/
theorem Reachable.visible_iff (r : R) (q : Q) :
    (s.state r).visible q ↔ ∃ d, (∃ x, s.seen r x ∧ x.live q d) ∧
      ∀ x, s.seen r x → ¬(x.ctx d ∧ ∀ p, ¬x.live p d) := by
  rw [(h.inv.state r).2]
  refine exists_congr fun d => ⟨fun ⟨l, k⟩ => ⟨l, fun x m ⟨c, n⟩ => n q (k x m c)⟩, ?_⟩
  rintro ⟨⟨x, m, l⟩, k⟩
  refine ⟨⟨x, m, l⟩, fun y m' c => ?_⟩
  refine Classical.byContradiction fun n => k y m' ⟨c, fun p l' => n ?_⟩
  rw [h.inv.owner x y ((h.inv.state r).1 x m) ((h.inv.state r).1 y m') q p d l l']
  exact l'

end

omit [DecidableEq R] in
/-- The dots that an operation suppresses are the ones live at its origin under
    the quads that it deletes or inserts. -/
theorem delta_removes (s : Sys Q R) (r : R) (del : Q → Prop) (ins : List Q) (d : Dot R)
    (n : ∀ q, ¬(s.delta r del ins).live q d) :
    (s.delta r del ins).ctx d ↔ ∃ q, (del q ∨ q ∈ ins) ∧ (s.state r).live q d := by
  have e q : Inserted (mint r (s.count r) ins) q ↔ q ∈ ins := mint_inserted r _ ins q
  constructor
  · rintro (⟨q, l⟩ | ⟨q, m, l⟩)
    · exact (n q l).elim
    · exact ⟨q, m.imp id (e q).1, l⟩
  · rintro ⟨q, m, l⟩
    exact .inr ⟨q, m.imp id (e q).2, l⟩

end Sys
end Crdt

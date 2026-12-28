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

/-- The states against which `r` may evaluate an operation: its current state,
    or any state sent before, such as an earlier one of its own. -/
def Basis (s : Sys Q R) (r : R) (x : State Q (Dot R)) : Prop := x = s.state r ∨ ∃ p, s.mail x p

/-- The delta of an operation at `r` that was evaluated against `x`, with removed
    quads `del` and inserted quads `ins`. The dots are minted when it commits. -/
def delta (s : Sys Q R) (r : R) (x : State Q (Dot R)) (del : Q → Prop) (ins : List Q) : State Q (Dot R) :=
  update x del (mint r (s.count r) ins)

variable [DecidableEq R]

/-- Replica `r` joins a fragment `x` that stands for the deltas `p`. -/
def merge (s : Sys Q R) (r : R) (x : State Q (Dot R)) (p : State Q (Dot R) → Prop) : Sys Q R :=
  { s with
    state := fun r' => if r' = r then s.state r ⊔ x else s.state r'
    seen := fun r' => if r' = r then fun t => s.seen r t ∨ p t else s.seen r' }

def post (s : Sys Q R) (x : State Q (Dot R)) (p : State Q (Dot R) → Prop) : Sys Q R :=
  { s with mail := fun y p' => s.mail y p' ∨ (y = x ∧ p' = p) }

/-- Replica `r` reserves `n` counters that it may never use. -/
def skip (s : Sys Q R) (r : R) (n : Nat) : Sys Q R :=
  { s with count := fun r' => if r' = r then s.count r + n else s.count r' }

/-- One local operation: mint, join locally and publish the delta. -/
def operate (s : Sys Q R) (r : R) (x : State Q (Dot R)) (del : Q → Prop) (ins : List Q) :
    Sys Q R :=
  let y := s.delta r x del ins
  let t := ((s.skip r ins.length).merge r y (· = y)).post y (· = y)
  { t with made := fun z => s.made z ∨ z = y }

/-- Fragments stay in `mail`, so they can arrive late, repeatedly or never. -/
inductive Step : Sys Q R → Sys Q R → Prop
  | operate (s : Sys Q R) (r : R) {x} (b : s.Basis r x) (del : Q → Prop) (ins : List Q) :
      Step s (s.operate r x del ins)
  | skip (s : Sys Q R) (r : R) (n : Nat) : Step s (s.skip r n)
  | snapshot (s : Sys Q R) (r : R) : Step s (s.post (s.state r) (s.seen r))
  | group (s : Sys Q R) {x y p p'} : s.mail x p → s.mail y p' →
      Step s (s.post (x ⊔ y) fun t => p t ∨ p' t)
  | receive (s : Sys Q R) (r : R) {x p} : s.mail x p → Step s (s.merge r x p)

inductive Reachable : Sys Q R → Prop
  | init : Reachable init
  | step {s t} : Reachable s → Step s t → Reachable t

/-- `t` is a later point of a run through `s`. -/
inductive Later (s : Sys Q R) : Sys Q R → Prop
  | now : Later s s
  | step {t u} : Later s t → Step t u → Later s u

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

omit [DecidableEq R] in
/-- Whatever a replica evaluates against is itself a join of made deltas. -/
theorem Inv.basis {s : Sys Q R} (h : Inv s) {r : R} {x} (b : s.Basis r x) :
    ∃ p, (∀ y, p y → s.made y) ∧ x = sup p := by
  rcases b with rfl | ⟨p, m⟩
  · exact ⟨_, h.state r⟩
  · exact ⟨p, h.mail x p m⟩

theorem grow (s : Sys Q R) (r r' : R) (n : Nat) : s.count r' ≤ (s.skip r n).count r' := by
  simp only [Sys.skip]
  split <;> simp_all

theorem Inv.skip {s : Sys Q R} (h : Inv s) (r : R) (n : Nat) : Inv (s.skip r n) where
  wf := h.wf
  bound x m d c := Nat.le_trans (h.bound x m d c) (s.grow r _ n)
  owner := h.owner
  state := h.state
  mail := h.mail

/-- The new delta fits the log: counters move on and the new dots are unused. -/
theorem Inv.log {s : Sys Q R} (h : Inv s) (r : R) {x} (b : s.Basis r x) (del : Q → Prop)
    (ins : List Q) :
    Inv { s.skip r ins.length with made := fun y => s.made y ∨ y = s.delta r x del ins } := by
  have old {y q q' d} (m : s.made y) (l : (s.delta r x del ins).live q d) (l' : y.live q' d) :
      False := by
    obtain ⟨i, _, rfl, c⟩ := l
    have := h.bound y m d (h.wf y m q' d l')
    omega
  constructor
  · rintro y (m | rfl)
    · exact h.wf y m
    · exact fun q _ l => .inl ⟨q, l⟩
  · rintro y (m | rfl) d c
    · exact Nat.le_trans (h.bound y m d c) (s.grow r _ _)
    · rcases c with ⟨q, i, e, rfl, c⟩ | ⟨q, _, l⟩
      · have := (List.getElem?_eq_some_iff.1 e).1
        simp only [Sys.skip, if_true]
        omega
      · obtain ⟨p, k, rfl⟩ := h.basis b
        exact Nat.le_trans (h.sup_bound k d (sup_wf (fun y m => h.wf y (k y m)) q d l))
          (s.grow r _ _)
  · rintro y z (m | rfl) (m' | rfl) q q' d l l'
    · exact h.owner y z m m' q q' d l l'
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
    | @operate r x b del ins =>
      have k y (e : y = s.delta r x del ins) : s.made y ∨ y = s.delta r x del ins := .inr e
      have e : s.delta r x del ins = sup (· = s.delta r x del ins) := (sup_one _).symm
      exact ((ih.log r b del ins).merge r k e).post (fun y m => .inr m) e
    | skip r n => exact ih.skip r n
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

/-- A basis agrees with every replica, not only with its own. -/
theorem Reachable.agree_basis {r r' : R} {x} (b : s.Basis r x) : Agree x (s.state r') := by
  obtain ⟨p, k, rfl⟩ := h.inv.basis b
  rw [(h.inv.state r').2]
  exact h.inv.sup_agree k (h.inv.state r').1

omit h in
theorem operate_state (s : Sys Q R) (r : R) (x) (del : Q → Prop) (ins : List Q) :
    (s.operate r x del ins).state r = s.state r ⊔ s.delta r x del ins := by
  simp [Sys.operate, Sys.merge, Sys.post, Sys.skip]

/-- The effect of an operation on the dots at its origin. Dots that arrived
    after its basis `x` stay live: those additions are concurrent with it. -/
theorem Reachable.operate_live {r : R} {x} (b : s.Basis r x) (del : Q → Prop) (ins : List Q)
    (q : Q) (d : Dot R) : ((s.operate r x del ins).state r).live q d ↔
      ((s.state r).live q d ∧ ¬((del q ∨ q ∈ ins) ∧ x.live q d)) ∨
        mint r (s.count r) ins q d := by
  rw [operate_state, Sys.delta, update,
    apply_live (h.wf r) (h.agree_basis b) (h.inv.fresh r ins), mint_inserted]

/-- The visible effect of an operation on the current state of its origin. -/
theorem Reachable.operate_visible (r : R) (del : Q → Prop) (ins : List Q) (q : Q) :
    ((s.operate r (s.state r) del ins).state r).visible q ↔
      ((s.state r).visible q ∧ ¬del q) ∨ q ∈ ins := by
  rw [operate_state, Sys.delta, visible_update (h.wf r) (h.unique r) (h.inv.fresh r ins),
    mint_inserted]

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

theorem Reachable.later {t : Sys Q R} (l : Later s t) :
    Reachable t ∧ ∀ y, s.made y → t.made y := by
  induction l with
  | now => exact ⟨h, fun _ m => m⟩
  | step _ u ih =>
    refine ⟨.step ih.1 u, fun y m => ?_⟩
    have := ih.2 y m
    cases u <;> first | exact this | exact .inl this

/-- The dot checks of `CRDT-WIRE-4` accept the envelope of every operation, at
    every replica and at every later time. Its `adds` are the minted dots, its
    `removes` the dots that the basis `x` has for the deleted and inserted quads. -/
theorem Reachable.wire_checks {r : R} {x} (b : s.Basis r x) (del : Q → Prop) (ins : List Q)
    {t : Sys Q R} (l : Later (s.operate r x del ins) t) :
    let adds := mint r (s.count r) ins
    let removes := fun q d => (del q ∨ q ∈ ins) ∧ x.live q d
    (∀ q d, adds q d → d.replica = r ∧ ¬x.ctx d) ∧
    (∀ q d, removes q d → x.ctx d) ∧
    (∀ q q' d, adds q d → adds q' d → q = q') ∧
    (∀ q q' d, removes q d → removes q' d → q = q') ∧
    ∀ r' q q' d, adds q d ∨ removes q d → (t.state r').live q' d → q = q' := by
  obtain ⟨p, k, e⟩ := h.inv.basis b
  have ⟨ht, mono⟩ := Reachable.later (.step h (.operate s r b del ins)) l
  have ux : x.Unique := e ▸ h.inv.sup_agree k k
  refine ⟨fun q d a => ⟨?_, ?_⟩, fun q d m => ?_, fun _ _ _ => mint_one,
    fun q q' d m m' => ux q q' d m.2 m'.2, fun r' q q' d m a => ?_⟩
  · exact a.choose_spec.2.1
  · obtain ⟨i, _, rfl, c⟩ := a
    intro c'
    have := h.inv.sup_bound k d (e ▸ c')
    omega
  · rw [e] at m ⊢
    exact sup_wf (fun y m => h.inv.wf y (k y m)) q d m.2
  · rw [(ht.inv.state r').2] at a
    obtain ⟨⟨z, mz, lz⟩, _⟩ := a
    have oz := (ht.inv.state r').1 z mz
    rcases m with m | ⟨_, m⟩
    · exact ht.inv.owner _ z (mono _ (.inr rfl)) oz q q' d m lz
    · rw [e] at m
      obtain ⟨⟨y, my, ly⟩, _⟩ := m
      exact ht.inv.owner y z (mono y (.inl (k y my))) oz q q' d ly lz

end

omit [DecidableEq R] in
/-- The dots that an operation suppresses are the ones live in its basis under
    the quads that it deletes or inserts. -/
theorem delta_removes (s : Sys Q R) (r : R) (x) (del : Q → Prop) (ins : List Q) (d : Dot R)
    (n : ∀ q, ¬(s.delta r x del ins).live q d) :
    (s.delta r x del ins).ctx d ↔ ∃ q, (del q ∨ q ∈ ins) ∧ x.live q d := by
  have e q : Inserted (mint r (s.count r) ins) q ↔ q ∈ ins := mint_inserted r _ ins q
  constructor
  · rintro (⟨q, l⟩ | ⟨q, m, l⟩)
    · exact (n q l).elim
    · exact ⟨q, m.imp id (e q).1, l⟩
  · rintro ⟨q, m, l⟩
    exact .inr ⟨q, m.imp id (e q).2, l⟩

end Sys
end Crdt

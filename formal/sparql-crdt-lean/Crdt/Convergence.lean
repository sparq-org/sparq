import Crdt.State

/-! Joins of any collection of states, and `CRDT-SEC-2` for delivery schedules. -/

namespace Crdt
open State
variable {Q D : Type}

/-- The join of a set of states in closed form: a dot is live when some member
    carries it and every member that observed it still carries it. -/
def sup (p : State Q D → Prop) : State Q D where
  live q d := (∃ s, p s ∧ s.live q d) ∧ ∀ s, p s → s.ctx d → s.live q d
  ctx d := ∃ s, p s ∧ s.ctx d

theorem sup_congr {p p' : State Q D → Prop} (h : ∀ s, p s ↔ p' s) : sup p = sup p' :=
  congrArg sup (funext fun s => propext (h s))

theorem sup_wf {p : State Q D → Prop} (h : ∀ s, p s → s.WF) : (sup p).WF := by
  rintro q d ⟨⟨s, m, l⟩, _⟩
  exact ⟨s, m, h s m q d l⟩

theorem sup_none : sup (fun _ : State Q D => False) = bot := by
  ext <;> simp [sup, bot]

theorem sup_one (s : State Q D) : sup (· = s) = s := by
  ext q d
  · simp only [sup]
    grind
  · simp [sup]

theorem sup_or (p p' : State Q D → Prop) : sup p ⊔ sup p' = sup fun s => p s ∨ p' s := by
  ext q d
  · rw [join_live]
    constructor
    · rintro ⟨l, k, k'⟩
      refine ⟨?_, fun s m c => ?_⟩
      · rcases l with ⟨⟨s, m, l⟩, _⟩ | ⟨⟨s, m, l⟩, _⟩
        · exact ⟨s, .inl m, l⟩
        · exact ⟨s, .inr m, l⟩
      · rcases m with m | m
        · exact (k ⟨s, m, c⟩).2 s m c
        · exact (k' ⟨s, m, c⟩).2 s m c
    · rintro ⟨⟨s, m, l⟩, k⟩
      refine ⟨?_, fun ⟨t, n, c⟩ => ⟨⟨t, n, k t (.inl n) c⟩, fun t n => k t (.inl n)⟩,
        fun ⟨t, n, c⟩ => ⟨⟨t, n, k t (.inr n) c⟩, fun t n => k t (.inr n)⟩⟩
      rcases m with m | m
      · exact .inl ⟨⟨s, m, l⟩, fun t n => k t (.inl n)⟩
      · exact .inr ⟨⟨s, m, l⟩, fun t n => k t (.inr n)⟩
  · simp only [join, sup]
    grind

theorem le_sup {p : State Q D → Prop} {s : State Q D} (m : p s) : s ≤ sup p := by
  rw [le_def]
  conv => lhs; rw [← sup_one s]
  rw [sup_or]
  refine sup_congr fun t => ⟨?_, .inr⟩
  rintro (rfl | k)
  · exact m
  · exact k

/-- `sup` is the least upper bound of well-formed states. -/
theorem sup_le {p : State Q D → Prop} (h : ∀ s, p s → s.WF) {b : State Q D} (hb : b.WF)
    (u : ∀ s, p s → s ≤ b) : sup p ≤ b := by
  rw [le_iff (sup_wf h) hb]
  constructor
  · rintro d ⟨s, m, c⟩
    exact ((le_iff (h s m) hb).1 (u s m)).1 d c
  · rintro q d ⟨s, m, c⟩ l
    have k t (m : p t) (c : t.ctx d) := ((le_iff (h t m) hb).1 (u t m)).2 q d c l
    exact ⟨⟨s, m, k s m c⟩, k⟩

/-- How a replica may have come to its state. A leaf is one delta. A node joins
    two partial results, such as a batch, a relay's grouping or the full state
    of another replica, which has a history of its own. -/
inductive Merge (α : Type) where
  | empty
  | delta (s : α)
  | join (a b : Merge α)

namespace Merge
variable {α : Type}

/-- Compute a history with a given empty state and join. -/
def fold (e : α) (f : α → α → α) : Merge α → α
  | empty => e
  | delta s => s
  | join a b => f (a.fold e f) (b.fold e f)

def eval : Merge (State Q D) → State Q D := fold bot State.join

/-- The deltas that a history has incorporated, by whichever route. -/
def Has : Merge α → α → Prop
  | empty, _ => False
  | delta s, t => t = s
  | join a b, t => a.Has t ∨ b.Has t

/-- Histories are finite: `Has` is membership in this list. -/
def deltas : Merge α → List α
  | empty => []
  | delta s => [s]
  | join a b => a.deltas ++ b.deltas

theorem mem_deltas (m : Merge α) (s : α) : s ∈ m.deltas ↔ m.Has s := by
  induction m <;> simp_all [deltas, Has]

/-- Delivery of single deltas in sequence is a left-leaning history. -/
def ofList (ds : List α) : Merge α := ds.foldl (fun m s => m.join (.delta s)) .empty

theorem fold_ofList (e : α) (f : α → α → α) (ds : List α) :
    (ofList ds).fold e f = ds.foldl f e := by
  suffices ∀ m : Merge α, (ds.foldl (fun m s => m.join (.delta s)) m).fold e f =
      ds.foldl f (m.fold e f) from this .empty
  induction ds with
  | nil => intro; rfl
  | cons s ds ih => intro m; exact ih _

theorem has_ofList (ds : List α) (t : α) : (ofList ds).Has t ↔ t ∈ ds := by
  suffices ∀ m : Merge α, (ds.foldl (fun m s => m.join (.delta s)) m).Has t ↔ m.Has t ∨ t ∈ ds by
    simpa [Has] using this .empty
  induction ds with
  | nil => simp
  | cons s ds ih => intro m; simp [ih, Has, or_assoc]

theorem eval_eq_sup (m : Merge (State Q D)) : m.eval = sup m.Has := by
  induction m with
  | empty => exact sup_none.symm
  | delta s => exact (sup_one s).symm
  | join a b iha ihb =>
    show a.eval ⊔ b.eval = _
    rw [iha, ihb, sup_or]; rfl

end Merge

/-- `CRDT-SEC-2`: histories that incorporate the same set of deltas reach the
    same state, whatever the order, grouping, duplication or interleaving of
    state joins. -/
theorem convergence {m m' : Merge (State Q D)} (same : ∀ s, m.Has s ↔ m'.Has s) :
    m.eval = m'.eval := by
  rw [m.eval_eq_sup, m'.eval_eq_sup]
  exact sup_congr same

/-- Equal states materialise the same quads. -/
theorem convergence_visible {m m' : Merge (State Q D)} (same : ∀ s, m.Has s ↔ m'.Has s) (q : Q) :
    m.eval.visible q ↔ m'.eval.visible q := by
  rw [convergence same]

/-- The same statement for two delivery sequences. -/
theorem convergence_seq {ds ds' : List (State Q D)} (same : ∀ s, s ∈ ds ↔ s ∈ ds') :
    ds.foldl join bot = ds'.foldl join bot := by
  rw [← Merge.fold_ofList, ← Merge.fold_ofList]
  apply convergence
  simpa only [Merge.has_ofList] using same

end Crdt

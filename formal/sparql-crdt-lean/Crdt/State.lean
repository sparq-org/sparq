/-! States, the join of `CRDT-JOIN-1`, and its semilattice laws.

Quads `Q` and dots `D` are arbitrary types. A state is represented by what it
denotes, so `=` is the equality that `CRDT-JOIN-1` prescribes: equal observed
dot sets and equal live dots per quad. `Crdt.Rep` refines this to finite data. -/

namespace Crdt
variable {Q D : Type}

/-- `live q d` says that dot `d` is in `store[q]`; `ctx d` that it was observed. -/
@[ext] structure State (Q D : Type) where
  live : Q → D → Prop
  ctx : D → Prop

namespace State

/-- The empty state, which is also the delta of a no-op. -/
def bot : State Q D := ⟨fun _ _ => False, fun _ => False⟩

/-- `both`, `only_a_new` and `only_b_new`, in the order of the specification. -/
def join (a b : State Q D) : State Q D where
  live q d :=
    (a.live q d ∧ b.live q d) ∨ (a.live q d ∧ ¬b.ctx d) ∨ (b.live q d ∧ ¬a.ctx d)
  ctx d := a.ctx d ∨ b.ctx d

@[inherit_doc] infixl:65 " ⊔ " => join

/-- The materialised dataset of `CRDT-STATE-2`. -/
def visible (s : State Q D) (q : Q) : Prop := ∃ d, s.live q d

/-- Every live dot is in the causal context. -/
def WF (s : State Q D) : Prop := ∀ q d, s.live q d → s.ctx d

/-- A dot occurs under at most one quad. -/
def Unique (s : State Q D) : Prop := ∀ q q' d, s.live q d → s.live q' d → q = q'

/-- Two states name the same quad for each dot that is live in both. -/
def Agree (a b : State Q D) : Prop := ∀ q q' d, a.live q d → b.live q' d → q = q'

/-! ## Closure of the invariants -/

theorem bot_wf : (bot : State Q D).WF := fun _ _ h => h.elim
theorem bot_unique : (bot : State Q D).Unique := fun _ _ _ h => h.elim

theorem join_wf {a b : State Q D} (ha : a.WF) (hb : b.WF) : (a ⊔ b).WF := by
  intro q d h
  have := ha q d
  have := hb q d
  simp only [join] at *
  grind

/-- Uniqueness needs no agreement between the operands. What a conflict costs
    is stated by `collision` instead. -/
theorem join_unique {a b : State Q D} (ha : a.WF) (hb : b.WF)
    (ua : a.Unique) (ub : b.Unique) : (a ⊔ b).Unique := by
  intro q q' d h h'
  have := ha q d; have := ha q' d; have := hb q d; have := hb q' d
  have := ua q q' d; have := ub q q' d
  simp only [join] at *
  grind

/-- The join drops a dot reused for a second quad from both. A receiver that
    follows `CRDT-WIRE-4` rejects the second use instead, and then its state
    can depend on the order of arrival. So `CRDT-SEC-2` does need unique dots. -/
theorem collision {a b : State Q D} (ha : a.WF) (hb : b.WF) (ua : a.Unique) (ub : b.Unique)
    {q q' : Q} {d : D} (h : a.live q d) (h' : b.live q' d) (ne : q ≠ q') :
    ∀ p, ¬(a ⊔ b).live p d := by
  intro p hp
  have := ha q d; have := hb q' d
  have := ua q p d; have := ub q' p d
  simp only [join] at *
  grind

/-- Under agreement, a dot that is live on both sides stays live. -/
theorem join_shared {a b : State Q D} (g : Agree a b) {q q' : Q} {d : D}
    (h : a.live q d) (h' : b.live q' d) : (a ⊔ b).live q d :=
  .inl ⟨h, g q q' d h h' ▸ h'⟩

/-! ## Semilattice laws

These hold for all states, because the join is a maximum for each quad and dot. -/

open Classical in
/-- For one quad and dot: unknown, live, then observed without being live. Only
    an ill-formed state is live and unobserved, with rank 1. -/
noncomputable def rank (s : State Q D) (q : Q) (d : D) : Nat :=
  if s.live q d then if s.ctx d then 2 else 1 else if s.ctx d then 3 else 0

theorem join_rank (a b : State Q D) (q : Q) (d : D) :
    (a ⊔ b).rank q d = max (a.rank q d) (b.rank q d) := by
  simp only [rank, join]
  grind

/-- A dot is retained exactly when a side carries it and no side has observed
    it without carrying it. -/
theorem join_live {a b : State Q D} {q : Q} {d : D} :
    (a ⊔ b).live q d ↔
      (a.live q d ∨ b.live q d) ∧ (a.ctx d → a.live q d) ∧ (b.ctx d → b.live q d) := by
  simp only [join]
  grind

theorem join_comm (a b : State Q D) : a ⊔ b = b ⊔ a := by
  ext <;> simp only [join] <;> grind

theorem join_idem (a : State Q D) : a ⊔ a = a := by
  ext <;> simp only [join] <;> grind

theorem join_assoc (a b c : State Q D) : a ⊔ b ⊔ c = a ⊔ (b ⊔ c) := by
  ext <;> simp only [join] <;> grind

theorem join_bot (a : State Q D) : a ⊔ bot = a := by
  ext <;> simp [join, bot]

theorem bot_join (a : State Q D) : bot ⊔ a = a := by rw [join_comm, join_bot]

/-! ## The induced order -/

instance : LE (State Q D) := ⟨fun a b => a ⊔ b = b⟩

theorem le_def {a b : State Q D} : a ≤ b ↔ a ⊔ b = b := Iff.rfl

/-- The order in terms of observations: the larger state has seen every dot, and
    of the dots known to the smaller state it has only removed some. -/
theorem le_iff {a b : State Q D} (ha : a.WF) (hb : b.WF) :
    a ≤ b ↔ (∀ d, a.ctx d → b.ctx d) ∧ ∀ q d, a.ctx d → b.live q d → a.live q d := by
  constructor
  · intro h
    have hc d : (a ⊔ b).ctx d ↔ b.ctx d := by rw [h]
    have hl q d : (a ⊔ b).live q d ↔ b.live q d := by rw [h]
    exact ⟨fun d x => (hc d).1 (.inl x), fun q d x y => (join_live.1 ((hl q d).2 y)).2.1 x⟩
  · rintro ⟨h, k⟩
    show a ⊔ b = b
    ext q d
    · have := ha q d; have := hb q d; have := h d; have := k q d
      rw [join_live]
      grind
    · have := h q
      simp only [join]
      grind

theorem le_refl (a : State Q D) : a ≤ a := join_idem a

theorem le_antisymm {a b : State Q D} (h : a ≤ b) (k : b ≤ a) : a = b := by
  rw [← le_def.1 k, join_comm, le_def.1 h]

theorem le_trans {a b c : State Q D} (h : a ≤ b) (k : b ≤ c) : a ≤ c := by
  rw [le_def, ← le_def.1 k, ← join_assoc, le_def.1 h]

theorem bot_le (a : State Q D) : bot ≤ a := bot_join a

theorem le_join_left (a b : State Q D) : a ≤ a ⊔ b := by
  rw [le_def, ← join_assoc, join_idem]

theorem le_join_right (a b : State Q D) : b ≤ a ⊔ b := by
  rw [join_comm]; exact le_join_left b a

/-- The join is the least upper bound. -/
theorem join_le_iff {a b c : State Q D} : a ⊔ b ≤ c ↔ a ≤ c ∧ b ≤ c :=
  ⟨fun h => ⟨le_trans (le_join_left a b) h, le_trans (le_join_right a b) h⟩,
   fun ⟨h, k⟩ => by rw [le_def, join_assoc, le_def.1 k, le_def.1 h]⟩

end State
end Crdt

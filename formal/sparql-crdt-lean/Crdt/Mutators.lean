import Crdt.Convergence

/-! The delta mutators of `CRDT-MUT-1` to `CRDT-MUT-3` and `CRDT-INTENT-1`. -/

namespace Crdt
open State
variable {Q D : Type}

/-- `add(q)` with its fresh dot `d`, against the origin snapshot `x`. The new
    dot replaces the ones that `x` has for `q`. -/
def add (x : State Q D) (q : Q) (d : D) : State Q D :=
  ⟨fun p e => p = q ∧ e = d, fun e => e = d ∨ x.live q e⟩

/-- `remove(q)` against the origin snapshot `x`: a context and no store. -/
def remove (x : State Q D) (q : Q) : State Q D := ⟨fun _ _ => False, x.live q⟩

/-- A delta that adds `new` and suppresses the dots that `x` has for the quads
    `old`. Here `new q d` says that `q` is inserted with dot `d`. -/
def effect (x : State Q D) (old : Q → Prop) (new : Q → D → Prop) : State Q D where
  live := new
  ctx d := (∃ q, new q d) ∨ ∃ q, old q ∧ x.live q d

def Inserted (new : Q → D → Prop) (q : Q) : Prop := ∃ d, new q d

/-- One atomic operation against `x`, as `DELETE/INSERT` compiles to: it collects
    the dots of the removed quads `del` and of the inserted quads. -/
def update (x : State Q D) (del : Q → Prop) (new : Q → D → Prop) : State Q D :=
  effect x (fun q => del q ∨ Inserted new q) new

/-- The minted dots are unobserved at the origin and each names one quad. -/
structure Fresh (x : State Q D) (new : Q → D → Prop) : Prop where
  unseen : ∀ q d, new q d → ¬x.ctx d
  one : ∀ q q' d, new q d → new q' d → q = q'

theorem add_wf (x : State Q D) (q : Q) (d : D) : (add x q d).WF := fun _ _ h => .inl h.2
theorem add_unique (x : State Q D) (q : Q) (d : D) : (add x q d).Unique :=
  fun _ _ _ h h' => h.1.trans h'.1.symm
theorem remove_wf (x : State Q D) (q : Q) : (remove x q).WF := fun _ _ h => h.elim
theorem remove_unique (x : State Q D) (q : Q) : (remove x q).Unique := fun _ _ _ h => h.elim
theorem update_wf (x : State Q D) (del : Q → Prop) (new : Q → D → Prop) :
    (update x del new).WF := fun q _ h => .inl ⟨q, h⟩
theorem update_unique {x : State Q D} {del : Q → Prop} {new : Q → D → Prop} (f : Fresh x new) :
    (update x del new).Unique := f.one

theorem update_add (x : State Q D) (q : Q) (d : D) :
    update x (fun _ => False) (fun p e => p = q ∧ e = d) = add x q d := by
  ext <;> simp [update, effect, Inserted, add]

theorem update_remove (x : State Q D) (q : Q) :
    update x (· = q) (fun _ _ => False) = remove x q := by
  ext <;> simp [update, effect, Inserted, remove]

/-- Removing an absent quad yields the empty delta. -/
theorem remove_absent {x : State Q D} {q : Q} (h : ¬x.visible q) : remove x q = bot := by
  ext
  · rfl
  · exact ⟨fun l => h ⟨_, l⟩, False.elim⟩

/-- `CRDT-MUT-3`: naming a quad as removed adds nothing if it is also inserted. -/
theorem update_replace (x : State Q D) (del : Q → Prop) (new : Q → D → Prop) :
    update x del new = update x (fun q => del q ∧ ¬Inserted new q) new := by
  ext
  · rfl
  · simp only [update, effect]
    grind

/-- The primitive fragments of one operation. -/
def Fragment (x : State Q D) (del : Q → Prop) (new : Q → D → Prop) (s : State Q D) : Prop :=
  (∃ q d, new q d ∧ s = add x q d) ∨ ∃ q, del q ∧ s = remove x q

/-- The delta of an operation is the join of its `add` and `remove` fragments,
    including when one quad is both removed and inserted. -/
theorem update_eq_sup {x : State Q D} {del : Q → Prop} {new : Q → D → Prop}
    (hx : x.WF) (f : Fresh x new) : update x del new = sup (Fragment x del new) := by
  ext q d
  · constructor
    · refine fun h => ⟨⟨_, .inl ⟨q, d, h, rfl⟩, rfl, rfl⟩, ?_⟩
      rintro s (⟨p, e, m, rfl⟩ | ⟨p, _, rfl⟩) c
      · rcases c with rfl | l
        · exact ⟨f.one q p d h m, rfl⟩
        · exact (f.unseen q d h (hx p d l)).elim
      · exact (f.unseen q d h (hx p d c)).elim
    · rintro ⟨⟨s, ⟨p, e, m, rfl⟩ | ⟨p, _, rfl⟩, l⟩, _⟩
      · obtain ⟨rfl, rfl⟩ := l
        exact m
      · exact l.elim
  · constructor
    · rintro (⟨p, h⟩ | ⟨p, h | ⟨e, h⟩, l⟩)
      · exact ⟨_, .inl ⟨p, _, h, rfl⟩, .inl rfl⟩
      · exact ⟨_, .inr ⟨p, h, rfl⟩, l⟩
      · exact ⟨_, .inl ⟨p, e, h, rfl⟩, .inr l⟩
    · rintro ⟨s, ⟨p, e, m, rfl⟩ | ⟨p, m, rfl⟩, c⟩
      · rcases c with rfl | l
        · exact .inl ⟨p, m⟩
        · exact .inr ⟨p, .inr ⟨e, m⟩, l⟩
      · exact .inr ⟨p, .inl m, c⟩

/-! ## Local effect -/

/-- Joining at `z` a delta that was prepared against `x` drops the dots that `x`
    has for the quads in `old`, keeps the others and adds the new ones. Usually
    `z` is `x`, but `z` may have received other deltas in between. -/
theorem apply_live {x z : State Q D} {old : Q → Prop} {new : Q → D → Prop}
    (hz : z.WF) (g : Agree x z) (f : Fresh z new) (q : Q) (d : D) :
    (z ⊔ effect x old new).live q d ↔ (z.live q d ∧ ¬(old q ∧ x.live q d)) ∨ new q d := by
  rw [join_live]
  constructor
  · rintro ⟨h | h, _, k⟩
    · by_cases m : old q ∧ x.live q d
      · exact .inr (k (.inr ⟨q, m⟩))
      · exact .inl ⟨h, m⟩
    · exact .inr h
  · rintro (⟨h, m⟩ | h)
    · refine ⟨.inl h, fun _ => h, ?_⟩
      rintro (⟨p, n⟩ | ⟨p, n, l⟩)
      · exact (f.unseen p d n (hz q d h)).elim
      · cases g p q d l h
        exact (m ⟨n, l⟩).elim
    · exact ⟨.inr h, fun c => (f.unseen q d h c).elim, fun _ => h⟩

/-- The context only grows by the new dots. -/
theorem apply_ctx {x : State Q D} (old : Q → Prop) (new : Q → D → Prop) (hx : x.WF) (d : D) :
    (x ⊔ effect x old new).ctx d ↔ x.ctx d ∨ ∃ q, new q d := by
  constructor
  · rintro (h | h | ⟨p, _, l⟩)
    · exact .inl h
    · exact .inr h
    · exact .inl (hx p d l)
  · rintro (h | h)
    · exact .inl h
    · exact .inr (.inl h)

section
variable {x : State Q D} {del : Q → Prop} {new : Q → D → Prop}
  (hx : x.WF) (ux : x.Unique) (f : Fresh x new)
include hx ux f

/-- The visible effect is that of a SPARQL Update: delete, then insert. -/
theorem visible_update (q : Q) :
    (x ⊔ update x del new).visible q ↔ (x.visible q ∧ ¬del q) ∨ Inserted new q := by
  simp only [visible, update, apply_live hx ux f, Inserted]
  grind

/-- Replacing the observed dots of inserted quads changes nothing visible at the
    origin: the delta that only suppresses removed quads shows the same dataset
    and leaves the same context. -/
theorem update_plain :
    (∀ q, (x ⊔ update x del new).visible q ↔ (x ⊔ effect x del new).visible q) ∧
    (x ⊔ update x del new).ctx = (x ⊔ effect x del new).ctx := by
  refine ⟨fun q => ?_, funext fun d => propext ?_⟩
  · rw [visible_update hx ux f]
    simp only [visible, apply_live hx ux f, Inserted]
    grind
  · exact (apply_ctx _ new hx d).trans (apply_ctx del new hx d).symm

/-- `CRDT-MUT-1` and `CRDT-MUT-3`: an inserted quad is left with its new dots
    only, whether or not the operation also deletes it. -/
theorem insert_replaces {q : Q} (h : Inserted new q) (d : D) :
    (x ⊔ update x del new).live q d ↔ new q d := by
  simp only [update, apply_live hx ux f]
  grind

end

/-- `CRDT-UPD-BATCH-1`: joining the delta of a second operation, evaluated on the
    result of the first, into one fragment has the effect of the two in order. -/
theorem batch (x : State Q D) (del del' : Q → Prop) (new new' : Q → D → Prop) :
    let a := update x del new
    let b := update (x ⊔ a) del' new'
    x ⊔ a ⊔ b = x ⊔ (a ⊔ b) :=
  join_assoc ..

/-! ## Intention preservation -/

/-- A dot that some incorporated delta observed without carrying stays dead. -/
theorem suppressed {m : Merge (State Q D)} {s : State Q D} (i : m.Has s)
    {q : Q} {d : D} (c : s.ctx d) (n : ¬s.live q d) : ¬m.eval.live q d := by
  rw [m.eval_eq_sup]
  exact fun l => n (l.2 s i c)

/-- An added dot is live as long as no incorporated delta observed and dropped it. -/
theorem retained {m : Merge (State Q D)} {s : State Q D} (i : m.Has s)
    {q : Q} {d : D} (l : s.live q d) (k : ∀ t, m.Has t → t.ctx d → t.live q d) :
    m.eval.live q d := by
  rw [m.eval_eq_sup]
  exact ⟨⟨s, i, l⟩, k⟩

/-- `CRDT-INTENT-1`, observed remove: an addition whose dot is live in the
    snapshot `y` of a removal is absent once both have been merged, in either
    order. So is the quad. -/
theorem observed_remove {x y : State Q D} {q : Q} {d : D} (h : y.live q d) :
    ¬(add x q d ⊔ remove y q).visible q ∧ ¬(remove y q ⊔ add x q d).visible q := by
  simp only [visible, join, add, remove]
  grind

/-- `CRDT-INTENT-1`, add wins: an addition made at `x` that the origin `y` of a
    removal had not observed survives, in either order. -/
theorem add_wins {x y : State Q D} (hy : y.WF) {q : Q} {d : D} (h : ¬y.ctx d) :
    (add x q d ⊔ remove y q).live q d ∧ (remove y q ⊔ add x q d).live q d := by
  have : ¬y.live q d := fun l => h (hy q d l)
  simp [join, add, remove, this]

/-- `CRDT-INTENT-1`, concurrent removals: together they suppress the dots of
    both, and nothing else. By `join_idem` a repeated removal adds nothing. -/
theorem removals (x y : State Q D) (q : Q) :
    remove x q ⊔ remove y q = ⟨fun _ _ => False, fun d => x.live q d ∨ y.live q d⟩ := by
  ext <;> simp [join, remove]

/-- An addition leaves every dot live that its origin had not observed, so
    concurrent additions of one quad are both kept. -/
theorem add_keeps {x z : State Q D} (hx : x.WF) {q p : Q} {d e : D} (l : z.live p e)
    (n : ¬x.ctx e) (ne : e ≠ d) : (z ⊔ add x q d).live p e := by
  have : ¬x.live q e := fun l => n (hx q e l)
  simp [join, add, l, ne, this]

/-- An addition that the origin had observed but that was already removed there
    contributes no dot to a later removal (`CRDT-MUT-2`). It is absent wherever
    the origin's own history has been merged as well. -/
theorem observed_remove_causal {o m : Merge (State Q D)} (past : ∀ s, o.Has s → m.Has s) {q : Q}
    (i : m.Has (remove o.eval q)) {d : D} (c : o.eval.ctx d) : ¬m.eval.live q d := by
  by_cases l : o.eval.live q d
  · exact suppressed i l id
  · rw [o.eval_eq_sup] at c l
    obtain ⟨s, k, c⟩ := c
    intro r
    rw [m.eval_eq_sup] at r
    exact l ⟨⟨s, k, r.2 s (past s k) c⟩, fun t k c => r.2 t (past t k) c⟩

end Crdt

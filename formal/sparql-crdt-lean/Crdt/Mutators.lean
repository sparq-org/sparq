import Crdt.Convergence

/-! The delta mutators of `CRDT-MUT-1` to `CRDT-MUT-3` and `CRDT-INTENT-1`. -/

namespace Crdt
open State
variable {Q D : Type}

/-- `add(q)` with its fresh dot. -/
def add (q : Q) (d : D) : State Q D := ⟨fun p e => p = q ∧ e = d, fun e => e = d⟩

/-- `remove(q)` against the origin snapshot `x`: a context and no store. -/
def remove (x : State Q D) (q : Q) : State Q D := ⟨fun _ _ => False, x.live q⟩

/-- One atomic operation against `x`, as `DELETE/INSERT` compiles to. `new q d`
    says that `q` is inserted with dot `d`; `del` is the set of removed quads. -/
def update (x : State Q D) (del : Q → Prop) (new : Q → D → Prop) : State Q D where
  live := new
  ctx d := (∃ q, new q d) ∨ ∃ q, del q ∧ x.live q d

/-- The minted dots are unobserved at the origin and each names one quad. -/
structure Fresh (x : State Q D) (new : Q → D → Prop) : Prop where
  unseen : ∀ q d, new q d → ¬x.ctx d
  one : ∀ q q' d, new q d → new q' d → q = q'

theorem add_wf (q : Q) (d : D) : (add q d).WF := fun _ _ h => h.2
theorem add_unique (q : Q) (d : D) : (add q d).Unique := fun _ _ _ h h' => h.1.trans h'.1.symm
theorem remove_wf (x : State Q D) (q : Q) : (remove x q).WF := fun _ _ h => h.elim
theorem remove_unique (x : State Q D) (q : Q) : (remove x q).Unique := fun _ _ _ h => h.elim
theorem update_wf (x : State Q D) (del : Q → Prop) (new : Q → D → Prop) :
    (update x del new).WF := fun q _ h => .inl ⟨q, h⟩
theorem update_unique {x : State Q D} {del : Q → Prop} {new : Q → D → Prop} (f : Fresh x new) :
    (update x del new).Unique := f.one

theorem update_add (x : State Q D) (q : Q) (d : D) :
    update x (fun _ => False) (fun p e => p = q ∧ e = d) = add q d := by
  ext <;> simp [update, add]

theorem update_remove (x : State Q D) (q : Q) :
    update x (· = q) (fun _ _ => False) = remove x q := by
  ext <;> simp [update, remove]

/-- Removing an absent quad yields the empty delta. -/
theorem remove_absent {x : State Q D} {q : Q} (h : ¬x.visible q) : remove x q = bot := by
  ext
  · rfl
  · exact ⟨fun l => h ⟨_, l⟩, False.elim⟩

/-- The primitive fragments of one operation. -/
def Fragment (x : State Q D) (del : Q → Prop) (new : Q → D → Prop) (s : State Q D) : Prop :=
  (∃ q d, new q d ∧ s = add q d) ∨ ∃ q, del q ∧ s = remove x q

/-- The delta of an operation is the join of its `add` and `remove` fragments,
    including when one quad is both removed and inserted. -/
theorem update_eq_sup {x : State Q D} {del : Q → Prop} {new : Q → D → Prop}
    (hx : x.WF) (f : Fresh x new) : update x del new = sup (Fragment x del new) := by
  ext q d
  · constructor
    · refine fun h => ⟨⟨_, .inl ⟨q, d, h, rfl⟩, rfl, rfl⟩, ?_⟩
      rintro s (⟨p, e, m, rfl⟩ | ⟨p, _, rfl⟩) c
      · cases (show d = e from c)
        exact ⟨f.one q p d h m, rfl⟩
      · exact (f.unseen q d h (hx p d c)).elim
    · rintro ⟨⟨s, ⟨p, e, m, rfl⟩ | ⟨p, _, rfl⟩, l⟩, _⟩
      · obtain ⟨rfl, rfl⟩ := l
        exact m
      · exact l.elim
  · constructor
    · rintro (⟨p, h⟩ | ⟨p, h, l⟩)
      · exact ⟨_, .inl ⟨p, _, h, rfl⟩, rfl⟩
      · exact ⟨_, .inr ⟨p, h, rfl⟩, l⟩
    · rintro ⟨s, ⟨p, e, m, rfl⟩ | ⟨p, m, rfl⟩, c⟩
      · cases (show _ = e from c)
        exact .inl ⟨p, m⟩
      · exact .inr ⟨p, m, c⟩

/-! ## Local effect -/

/-- Joining the delta at its origin drops every dot of a removed quad, keeps the
    others and adds the new ones. The context only grows by the new dots. -/
theorem apply_update {x : State Q D} {del : Q → Prop} {new : Q → D → Prop}
    (hx : x.WF) (ux : x.Unique) (f : Fresh x new) (q : Q) (d : D) :
    ((x ⊔ update x del new).live q d ↔ (x.live q d ∧ ¬del q) ∨ new q d) ∧
    ((x ⊔ update x del new).ctx d ↔ x.ctx d ∨ ∃ q, new q d) := by
  constructor
  · rw [join_live]
    constructor
    · rintro ⟨h | h, _, k⟩
      · by_cases m : del q
        · exact .inr (k (.inr ⟨q, m, h⟩))
        · exact .inl ⟨h, m⟩
      · exact .inr h
    · rintro (⟨h, m⟩ | h)
      · refine ⟨.inl h, fun _ => h, ?_⟩
        rintro (⟨p, n⟩ | ⟨p, n, l⟩)
        · exact (f.unseen p d n (hx q d h)).elim
        · exact (m (ux p q d l h ▸ n)).elim
      · exact ⟨.inr h, fun c => (f.unseen q d h c).elim, fun _ => h⟩
  · constructor
    · rintro (h | h | ⟨p, _, l⟩)
      · exact .inl h
      · exact .inr h
      · exact .inl (hx p d l)
    · rintro (h | h)
      · exact .inl h
      · exact .inr (.inl h)

/-- The visible effect is that of a SPARQL Update: delete, then insert. -/
theorem visible_update {x : State Q D} {del : Q → Prop} {new : Q → D → Prop}
    (hx : x.WF) (ux : x.Unique) (f : Fresh x new) (q : Q) :
    (x ⊔ update x del new).visible q ↔ (x.visible q ∧ ¬del q) ∨ ∃ d, new q d := by
  simp only [visible, (apply_update hx ux f q _).1]
  grind

/-- `CRDT-MUT-3`: a quad that is both deleted and inserted keeps the new dots only. -/
theorem replace {x : State Q D} {del : Q → Prop} {new : Q → D → Prop}
    (hx : x.WF) (ux : x.Unique) (f : Fresh x new) {q : Q} (h : del q) (d : D) :
    (x ⊔ update x del new).live q d ↔ new q d := by
  simp [(apply_update hx ux f q d).1, h]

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

/-- `CRDT-INTENT-1`, observed remove: an addition that is live in the snapshot
    of a removal is absent once both have been merged, in either order. -/
theorem observed_remove {x : State Q D} {q : Q} {d : D} (h : x.live q d) :
    ¬(add q d ⊔ remove x q).live q d ∧ ¬(remove x q ⊔ add q d).live q d := by
  simp [join, add, remove, h]

/-- `CRDT-INTENT-1`, add wins: an addition that the origin of the removal had not
    observed survives, in either order. -/
theorem add_wins {x : State Q D} (hx : x.WF) {q : Q} {d : D} (h : ¬x.ctx d) :
    (add q d ⊔ remove x q).live q d ∧ (remove x q ⊔ add q d).live q d := by
  have : ¬x.live q d := fun l => h (hx q d l)
  simp [join, add, remove, this]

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

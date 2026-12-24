import Crdt.Context

/-! Finite dot stores, the join as `CRDT-JOIN-1` computes it, and the fragment
that an envelope denotes. -/

namespace Crdt
variable {Q R : Type} [DecidableEq Q] [DecidableEq R]

/-- A finite map from quads to finite sets of dots, with a compact context. -/
structure Rep (Q R : Type) where
  store : List (Q × List (Dot R))
  ctx : Ctx R
deriving DecidableEq

def dedup {α : Type} [DecidableEq α] (l : List α) : List α := l.foldr List.insert []

theorem mem_dedup {α : Type} [DecidableEq α] (l : List α) (x : α) : x ∈ dedup l ↔ x ∈ l := by
  induction l with
  | nil => simp [dedup]
  | cons y l ih => simp only [dedup, List.foldr_cons, List.mem_insert_iff] at *; simp [ih]

theorem dedup_nodup {α : Type} [DecidableEq α] (l : List α) : (dedup l).Nodup := by
  induction l with
  | nil => exact .nil
  | cons y l ih => exact insert_nodup ih y

/-- Collect a nonempty dot set per key. -/
def tabulate (keys : List Q) (f : Q → List (Dot R)) : List (Q × List (Dot R)) :=
  (dedup keys).filterMap fun q => if f q = [] then none else some (q, f q)

theorem lookup_tabulate (keys : List Q) (f : Q → List (Dot R)) (q : Q) :
    ((tabulate keys f).lookup q).getD [] = if q ∈ keys then f q else [] := by
  simp only [← mem_dedup keys, tabulate]
  generalize dedup keys = l
  induction l with
  | nil => simp
  | cons p l ih => grind

theorem tabulate_keys (keys : List Q) (f : Q → List (Dot R)) :
    ((tabulate keys f).map (·.1)).Nodup := by
  have := dedup_nodup keys
  rw [tabulate]
  refine List.Nodup.sublist (l₂ := dedup keys) ?_ this
  generalize dedup keys = l
  induction l with
  | nil => simp
  | cons p l ih =>
    rw [List.filterMap_cons]
    split
    · exact ih.cons _
    · rename_i e
      split at e
      · contradiction
      · cases e; exact ih.cons₂ _

namespace Rep

def dots (s : Rep Q R) (q : Q) : List (Dot R) := (s.store.lookup q).getD []

/-- The state that a representation stands for. -/
def denote (s : Rep Q R) : State Q (Dot R) := ⟨fun q d => d ∈ s.dots q, s.ctx.denote⟩

/-- `both ∪ only_a_new ∪ only_b_new` for one quad. -/
def live (a b : Rep Q R) (q : Q) : List (Dot R) :=
  (a.dots q).filter (fun d => (b.dots q).contains d) ++
  (a.dots q).filter (fun d => !b.ctx.contains d) ++
  (b.dots q).filter (fun d => !a.ctx.contains d)

/-- `CRDT-JOIN-1` as written, over the union of the keys. -/
def join (a b : Rep Q R) : Rep Q R :=
  ⟨tabulate ((a.store ++ b.store).map (·.1)) (live a b), a.ctx.union b.ctx⟩

/-- A map with distinct keys, no empty entry, dot sets without repetition and a
    normalised context that covers them. The remaining invariant of
    `CRDT-STATE-1`, one quad per dot, is `denote.Unique`. -/
structure Canonical (s : Rep Q R) : Prop where
  keys : (s.store.map (·.1)).Nodup
  nonempty : ∀ e ∈ s.store, e.2 ≠ []
  sets : ∀ e ∈ s.store, e.2.Nodup
  ctx : s.ctx.Normal
  wf : s.denote.WF

/-- `CRDT-STATE-2`: the materialised dataset is the key set. -/
def visible (s : Rep Q R) : List Q := s.store.map (·.1)

omit [DecidableEq R] in
theorem dots_absent {s : Rep Q R} {q : Q} (h : q ∉ s.visible) : s.dots q = [] := by
  unfold dots visible at *
  generalize s.store = l at *
  induction l with
  | nil => rfl
  | cons e l ih => grind

omit [DecidableEq R] in
theorem mem_store {s : Rep Q R} (h : (s.store.map (·.1)).Nodup) {q : Q} {l : List (Dot R)}
    (m : (q, l) ∈ s.store) : s.dots q = l := by
  unfold dots
  generalize s.store = st at *
  induction st with
  | nil => contradiction
  | cons e st ih =>
    have : (q, l) ∈ st → q ∈ st.map (·.1) := fun m => List.mem_map.2 ⟨_, m, rfl⟩
    grind

theorem visible_iff {s : Rep Q R} (h : s.Canonical) (q : Q) :
    q ∈ s.visible ↔ s.denote.visible q := by
  constructor
  · intro m
    obtain ⟨⟨_, l⟩, n, rfl⟩ := List.mem_map.1 m
    obtain ⟨d, k⟩ := List.exists_mem_of_ne_nil l (h.nonempty _ n)
    exact ⟨d, show d ∈ s.dots _ from (mem_store h.keys n).symm ▸ k⟩
  · rintro ⟨d, m⟩
    refine Decidable.byContradiction fun n => ?_
    have m : d ∈ s.dots q := m
    rw [dots_absent n] at m
    contradiction

theorem dots_join (a b : Rep Q R) (q : Q) : (a.join b).dots q = live a b q := by
  unfold dots join
  rw [lookup_tabulate]
  split
  · rfl
  · rename_i h
    rw [List.map_append, List.mem_append, not_or] at h
    simp [live, dots_absent h.1, dots_absent h.2]

/-- The computed join refines the abstract join. -/
theorem denote_join {a b : Rep Q R} (ha : a.ctx.Normal) (hb : b.ctx.Normal) :
    (a.join b).denote = a.denote.join b.denote := by
  ext q d
  · show d ∈ (a.join b).dots q ↔ _
    have := Ctx.contains_iff ha.clock d
    have := Ctx.contains_iff hb.clock d
    simp only [dots_join, live, State.join, denote, List.mem_append, List.mem_filter,
      List.contains_iff_mem, Bool.not_eq_true']
    grind
  · show (a.ctx.union b.ctx).denote _ ↔ a.ctx.denote _ ∨ b.ctx.denote _
    rw [← Ctx.contains_iff (Ctx.union_normal ha hb).clock, Ctx.union_contains ha hb,
      Ctx.contains_iff ha.clock, Ctx.contains_iff hb.clock]

theorem dots_nodup {s : Rep Q R} (h : s.Canonical) (q : Q) : (s.dots q).Nodup := by
  by_cases m : q ∈ s.visible
  · obtain ⟨⟨_, l⟩, n, rfl⟩ := List.mem_map.1 m
    rw [mem_store h.keys n]
    exact h.sets _ n
  · rw [dots_absent m]; exact .nil

/-- The computed join preserves canonical form. -/
theorem join_canonical {a b : Rep Q R} (ha : a.Canonical) (hb : b.Canonical) :
    (a.join b).Canonical where
  keys := tabulate_keys ..
  nonempty e m := by
    obtain ⟨q, _, e'⟩ := List.mem_filterMap.1 m
    split at e' <;> simp_all <;> grind
  sets e m := by
    have : ∃ q, e.2 = live a b q := by
      obtain ⟨q, _, e'⟩ := List.mem_filterMap.1 m
      split at e'
      · contradiction
      · exact ⟨q, by cases e'; rfl⟩
    obtain ⟨q, e⟩ := this
    have wa d (m : d ∈ a.dots q) := (Ctx.contains_iff ha.ctx.clock d).2 (ha.wf q d m)
    have wb d (m : d ∈ b.dots q) := (Ctx.contains_iff hb.ctx.clock d).2 (hb.wf q d m)
    have na : (a.dots q).Nodup := dots_nodup ha q
    have nb : (b.dots q).Nodup := dots_nodup hb q
    rw [e, live, List.nodup_append, List.nodup_append]
    refine ⟨⟨na.sublist List.filter_sublist, na.sublist List.filter_sublist, ?_⟩,
      nb.sublist List.filter_sublist, ?_⟩ <;>
    · intro x m y m' e
      subst e
      simp only [List.mem_append, List.mem_filter, List.contains_iff_mem,
        Bool.not_eq_true'] at m m'
      grind
  ctx := Ctx.union_normal ha.ctx hb.ctx
  wf := by rw [denote_join ha.ctx hb.ctx]; exact State.join_wf ha.wf hb.wf

/-- The computed join keeps each dot under at most one quad. -/
theorem join_unique {a b : Rep Q R} (ha : a.Canonical) (hb : b.Canonical)
    (ua : a.denote.Unique) (ub : b.denote.Unique) : (a.join b).denote.Unique := by
  rw [denote_join ha.ctx hb.ctx]
  exact State.join_unique ha.wf hb.wf ua ub

/-- The same map, set by set, and the same context. -/
structure Same (a b : Rep Q R) : Prop where
  visible : a.visible.Perm b.visible
  dots : ∀ q, (a.dots q).Perm (b.dots q)
  ctx : Ctx.Same a.ctx b.ctx

/-- Canonical representations of one state coincide as maps and sets, so
    comparing them decides the equality that `CRDT-JOIN-1` asks for. -/
theorem canonical_unique {a b : Rep Q R} (ha : a.Canonical) (hb : b.Canonical)
    (h : a.denote = b.denote) : Same a b where
  visible := perm_of_nodup ha.keys hb.keys fun q =>
    (visible_iff ha q).trans ((by rw [h] : _ ↔ _).trans (visible_iff hb q).symm)
  dots q := perm_of_nodup (dots_nodup ha q) (dots_nodup hb q) fun d =>
    show a.denote.live q d ↔ b.denote.live q d by rw [h]
  ctx := Ctx.normal_unique ha.ctx hb.ctx fun d =>
    show a.denote.ctx d ↔ b.denote.ctx d by rw [h]

def empty : Rep Q R := ⟨[], ⟨[], []⟩⟩

omit [DecidableEq R] in
theorem denote_empty : (empty : Rep Q R).denote = State.bot := by
  ext <;> simp [empty, denote, dots, State.bot, Ctx.denote]

theorem empty_canonical : (empty : Rep Q R).Canonical where
  keys := .nil
  nonempty := by simp [empty]
  sets := by simp [empty]
  ctx := ⟨Clock.nil_valid, .nil, by simp [empty]⟩
  wf := by rw [denote_empty]; exact State.bot_wf

/-- Every history of canonical deltas computes a canonical representation of
    the abstract state: the closed form of the same deltas' denotations. -/
theorem fold_refines (m : Merge (Rep Q R)) (h : ∀ s, m.Has s → s.Canonical) :
    (m.fold empty join).Canonical ∧
    (m.fold empty join).denote = sup fun t => ∃ s, m.Has s ∧ t = s.denote := by
  induction m with
  | empty => exact ⟨empty_canonical, by simp [Merge.fold, Merge.Has, denote_empty, sup_none]⟩
  | delta s => exact ⟨h s rfl, by simp [Merge.fold, Merge.Has, sup_one]⟩
  | join a b iha ihb =>
    have ⟨ca, ea⟩ := iha fun s m => h s (.inl m)
    have ⟨cb, eb⟩ := ihb fun s m => h s (.inr m)
    refine ⟨join_canonical ca cb, ?_⟩
    rw [Merge.fold, denote_join ca.ctx cb.ctx, ea, eb, sup_or]
    refine sup_congr fun t => ?_
    simp only [Merge.Has, or_and_right, exists_or]

/-- `CRDT-SEC-2` for the computed join: histories with the same deltas end in
    the same store, context and materialised dataset. -/
theorem convergence {m m' : Merge (Rep Q R)} (h : ∀ s, m.Has s → s.Canonical)
    (same : ∀ s, m.Has s ↔ m'.Has s) : Same (m.fold empty join) (m'.fold empty join) := by
  have l := fold_refines m h
  have r := fold_refines m' fun s k => h s ((same s).2 k)
  refine canonical_unique l.1 r.1 ?_
  rw [l.2, r.2]
  exact sup_congr fun t => by simp only [same]

/-! ## Envelopes -/

/-- `delta.store` and `delta.context` of an envelope's `adds` and `removes`. -/
def ofEnvelope (adds : List (Q × Dot R)) (removes : List (Q × List (Dot R))) : Rep Q R :=
  ⟨tabulate (adds.map (·.1)) fun q => dedup ((adds.filter (·.1 = q)).map (·.2)),
   Ctx.normalise ⟨[], adds.map (·.2) ++ removes.flatMap (·.2)⟩⟩

theorem denote_ofEnvelope (adds : List (Q × Dot R)) (removes : List (Q × List (Dot R))) :
    (ofEnvelope adds removes).denote =
      ⟨fun q d => (q, d) ∈ adds, fun d => (∃ q, (q, d) ∈ adds) ∨ ∃ e ∈ removes, d ∈ e.2⟩ := by
  ext q d
  · show d ∈ dots _ _ ↔ _
    simp only [dots, ofEnvelope, lookup_tabulate]
    split
    · simp [mem_dedup]
    · rename_i h
      simp only [List.not_mem_nil, false_iff]
      exact fun m => h (List.mem_map.2 ⟨_, m, rfl⟩)
  · show Ctx.denote _ _ ↔ _
    simp only [ofEnvelope]
    rw [Ctx.normalise_denote Clock.nil_valid]
    simp [Ctx.denote]

/-- The envelope of an operation stands for its delta: `adds` pairs the inserted
    quads with their new dots, `removes` lists the dots that the snapshot `x` has
    for the deleted and the inserted quads. -/
theorem envelope_update (x : Rep Q R) (del : List Q) (adds : List (Q × Dot R)) :
    (ofEnvelope adds ((del ++ adds.map (·.1)).map fun q => (q, x.dots q))).denote =
      update x.denote (· ∈ del) fun q d => (q, d) ∈ adds := by
  rw [denote_ofEnvelope]
  ext
  · rfl
  · simp only [update, effect, Inserted, denote, List.mem_map, List.mem_append]
    grind

theorem ofEnvelope_canonical (adds : List (Q × Dot R)) (removes : List (Q × List (Dot R))) :
    (ofEnvelope adds removes).Canonical where
  keys := tabulate_keys ..
  nonempty e m := by
    obtain ⟨q, _, e'⟩ := List.mem_filterMap.1 m
    split at e' <;> simp_all <;> grind
  sets e m := by
    obtain ⟨q, _, e'⟩ := List.mem_filterMap.1 m
    split at e'
    · contradiction
    · cases e'; exact dedup_nodup _
  ctx := Ctx.normalise_normal Clock.nil_valid
  wf := by
    rw [denote_ofEnvelope]
    exact fun q d m => .inl ⟨q, m⟩

end Rep
end Crdt

import Std

/-! Bags are lists modulo List.Perm. The canonical representative is unique. -/
namespace Sparql
variable {α β : Type}

/-- Lexicographic identity in the node's schema order. -/
structure Code (α : Type) where
  key : α → List Nat
  inj : ∀ {x y}, key x = key y → x = y

def Ordered (k : Code α) (xs : List α) := xs.Pairwise fun a b => k.key a ≤ k.key b

/-- Each live row after the first is compared to its immediate predecessor. -/
def Neighbors (R : α → α → Prop) (xs : List α) :=
  ∀ i (h : i + 1 < xs.length), R xs[i] xs[i + 1]

theorem neighbors_iff {R : α → α → Prop} {xs : List α}
    (tr : ∀ a b c, R a b → R b c → R a c) :
    Neighbors R xs ↔ xs.Pairwise R := by
  rw [List.pairwise_iff_getElem]
  constructor
  · intro h i j hi hj lt
    induction j with
    | zero => omega
    | succ j ih =>
      by_cases e : i = j
      · subst i; exact h j hj
      · exact tr _ _ _ (ih (by omega) (by omega)) (h j hj)
  · exact fun h i hi => h i (i+1) (by omega) hi (by omega)

theorem check_order {k : Code α} {xs : List α} :
    Neighbors (fun a b => ¬ k.key b < k.key a) xs ↔ Ordered k xs := by
  simp only [List.not_lt, Ordered]
  exact neighbors_iff fun _ _ _ => Std.le_trans

/-- On ordered identities an adjacent strict tie-break applies to the
    entire run, including non-neighboring occurrences. -/
theorem run_order {xs : List β} {idOf : β → α} {k : Code α} {R : β → β → Prop}
    (ordered : Ordered k (xs.map idOf))
    (tr : ∀ a b c, R a b → R b c → R a c) :
    Neighbors (fun a b => idOf a = idOf b → R a b) xs ↔
    xs.Pairwise (fun a b => idOf a = idOf b → R a b) := by
  have s := List.pairwise_map.mp ordered
  constructor
  · intro h
    have both : Neighbors (fun a b => k.key (idOf a) ≤ k.key (idOf b) ∧
        (idOf a = idOf b → R a b)) xs :=
      fun i hi => ⟨List.pairwise_iff_getElem.mp s _ _ (by omega) hi (by omega), h i hi⟩
    refine ((neighbors_iff ?_).mp both).imp fun p => p.2
    rintro a b c ⟨ab,f⟩ ⟨bc,g⟩
    refine ⟨Std.le_trans ab bc, fun e => ?_⟩
    have eq := k.inj (Std.le_antisymm ab (by rwa [e]))
    exact tr _ _ _ (f eq) (g (eq.symm.trans e))
  · exact fun p i h => List.pairwise_iff_getElem.mp p _ _ (by omega) h (by omega)

theorem adjacent_unique {xs : List α} {k : Code α} (ordered : Ordered k xs) :
    Neighbors (· ≠ ·) xs ↔ xs.Nodup := by
  have s : Ordered k (xs.map id) := by simpa
  exact run_order (R := fun _ _ => False) s (fun _ _ _ f => f.elim)

def sortBy (key : α → List Nat) (xs : List α) :=
  xs.mergeSort fun a b => decide (key a ≤ key b)

theorem sorted (key : α → List Nat) (xs : List α) :
    (sortBy key xs).Pairwise fun a b => key a ≤ key b := by
  unfold sortBy
  simpa using List.sorted_mergeSort (le := fun a b => decide (key a ≤ key b))
    (by simp only [decide_eq_true_eq]; exact fun _ _ _ => Std.le_trans)
    (by simp only [Bool.or_eq_true, decide_eq_true_eq]; exact fun _ _ => Std.le_total) xs

theorem sort_perm (key : α → List Nat) (xs : List α) : (sortBy key xs).Perm xs :=
  List.mergeSort_perm _ _

theorem ordered_unique {k : Code α} {xs ys : List α}
    (a : Ordered k xs) (b : Ordered k ys) (p : xs.Perm ys) : xs = ys :=
  p.eq_of_sorted (fun _ _ _ _ h g => k.inj (Std.le_antisymm h g)) a b

/-- Physical slots include the inactive suffix. The pad is the all-unbound row. -/
structure Table (α : Type) where
  cap : Nat
  len : Nat
  slots : List α

def Table.live (t : Table α) := t.slots.take t.len

structure Valid (k : Code α) (pad : α) (t : Table α) : Prop where
  width : t.slots.length = t.cap
  bound : t.len ≤ t.cap
  padding : t.slots.drop t.len = List.replicate (t.cap - t.len) pad
  order : Ordered k t.live

variable {k : Code α} {pad : α} {t : Table α} {xs ys : List α}

theorem Valid.length (h : Valid k pad t) : t.live.length = t.len := by
  simp [Table.live, h.width, Nat.min_eq_left h.bound]

def Represents (k : Code α) (pad : α) (t : Table α) (bag : List α) :=
  Valid k pad t ∧ t.live.Perm bag

theorem canonical : Represents k pad t xs ↔
    Valid k pad t ∧ t.live = sortBy k.key xs := by
  refine and_congr_right fun h => ⟨fun p => ?_, fun e => e ▸ sort_perm _ _⟩
  exact ordered_unique h.order (sorted _ _) (p.trans (sort_perm _ _).symm)

theorem Represents.fits (h : Represents k pad t xs) : xs.length ≤ t.cap := by
  rw [← h.2.length_eq, h.1.length]
  exact h.1.bound

/-- A canonical, padded witness exists exactly when every occurrence fits. -/
theorem representable (k : Code α) (pad : α) (cap : Nat) (bag : List α) :
    (∃ t : Table α, t.cap = cap ∧ Represents k pad t bag) ↔ bag.length ≤ cap := by
  constructor
  · rintro ⟨t,rfl,h⟩
    exact h.fits
  · intro h
    let rows := sortBy k.key bag
    let t : Table α := ⟨cap, bag.length, rows ++ List.replicate (cap - bag.length) pad⟩
    have len := (sort_perm k.key bag).length_eq
    have live : t.live = rows := by
      change (rows ++ _).take bag.length = rows
      rw [← show rows.length = bag.length from len, List.take_left]
    refine ⟨t,rfl,⟨?_,h,?_,?_⟩,live ▸ sort_perm _ _⟩
    · simp [t, rows, len, Nat.add_sub_of_le h]
    · change (rows ++ _).drop bag.length = _
      rw [← show rows.length = bag.length from len, List.drop_left, show rows.length = bag.length from len]
    · rw [live]
      exact sorted _ _

/-- assert_table after bounded append, including every inactive slot. -/
def Exact (k : Code α) (pad : α) (t : Table α) (expected : List α) :=
  Valid k pad t ∧ expected.length ≤ t.cap ∧ t.len = expected.length ∧
    t.slots = expected ++ List.replicate (t.cap - t.len) pad

theorem exact_iff : Exact k pad t xs ↔ Valid k pad t ∧ t.live = xs := by
  constructor
  · rintro ⟨h, _, e, s⟩
    exact ⟨h, by simp [Table.live, s, e]⟩
  · rintro ⟨h, rfl⟩
    refine ⟨h, h.length ▸ ?_, h.length.symm, ?_⟩
    · exact h.bound
    · rw [← h.padding]
      exact (List.take_append_drop _ _).symm

theorem ordered_iff (s : Ordered k xs) : Exact k pad t xs ↔ Represents k pad t xs := by
  rw [exact_iff]
  exact and_congr_right fun h => ⟨List.Perm.of_eq, ordered_unique h.order s⟩

/-- Extensional sorting-network contract, including fallback sorting. -/
def Recompute (k : Code α) (pad : α) (t : Table α) (xs : List α) :=
  Exact k pad t (sortBy k.key xs)

theorem recompute_iff : Recompute k pad t xs ↔ Represents k pad t xs := by
  rw [Recompute, exact_iff, canonical]

variable [DecidableEq α]

/-- An independent set representative for scan, grouping and DISTINCT. -/
def unique : List α → List α
  | [] => []
  | x :: rest => if x ∈ rest then unique rest else x :: unique rest

@[simp] theorem mem_unique {x : α} : x ∈ unique xs ↔ x ∈ xs := by
  induction xs with
  | nil => simp [unique]
  | cons a l ih =>
    by_cases h : a ∈ l
    · simp [unique, h, ih]; exact fun e => e ▸ h
    · simp [unique, h, ih]

theorem unique_nodup (xs : List α) : (unique xs).Nodup := by
  induction xs with
  | nil => simp [unique]
  | cons a l ih => by_cases h : a ∈ l <;> simp [unique, h, ih]

/-- Injecting a duplicate-free list into another of the same size covers it. -/
theorem cover (n : xs.Nodup) (sub : xs ⊆ ys) (len : xs.length = ys.length) :
    xs.Perm ys := by
  induction xs generalizing ys with
  | nil => exact List.Perm.of_eq (List.eq_nil_of_length_eq_zero len.symm).symm
  | cons x l ih =>
    have m := sub (List.mem_cons_self ..)
    obtain ⟨fresh, nd⟩ := List.nodup_cons.mp n
    refine (List.Perm.cons x (ih nd (ys := ys.erase x) ?_ ?_)).trans
      (List.perm_cons_erase m).symm
    · intro y hy
      exact (List.mem_erase_of_ne (by rintro rfl; contradiction)).mpr
        (sub (List.mem_cons_of_mem _ hy))
    · rw [List.length_erase_of_mem m, ← len]; simp

theorem set_perm (n : xs.Nodup) (m : ys.Nodup) (same : ∀ x, x ∈ xs ↔ x ∈ ys) :
    xs.Perm ys := by
  induction xs generalizing ys with
  | nil =>
    cases ys with
    | nil => exact .rfl
    | cons y l => exact False.elim (by simpa using same y)
  | cons x l ih =>
    have hit := (same x).mp (by simp)
    have p := List.perm_cons_erase hit
    obtain ⟨a, b⟩ := List.nodup_cons.mp (p.nodup m)
    obtain ⟨c, d⟩ := List.nodup_cons.mp n
    refine (List.Perm.cons x (ih d b ?_)).trans p.symm
    intro y
    by_cases e : y = x
    · subst y; simp [a, c]
    · simpa [e, List.mem_erase_of_ne e] using same y

/-- Core join marks the first unused matching output row as seen. -/
def Consume : List α → List α → Prop
  | [], out => out = []
  | x :: rest, out => x ∈ out ∧ Consume rest (out.erase x)

theorem consume_iff : Consume xs ys ↔ ys.Perm xs := by
  induction xs generalizing ys with
  | nil => simp [Consume]
  | cons x l ih =>
    rw [Consume, ih]
    constructor
    · rintro ⟨m, p⟩
      exact (List.perm_cons_erase m).trans (.cons x p)
    · intro h
      exact ⟨h.mem_iff.mpr (by simp), by simpa using h.erase x⟩

/-- assert_canonicalized finds each input occurrence ordinal in the output run. -/
def Ordinals (xs ys : List α) :=
  xs.length = ys.length ∧ ∀ x i, i < xs.count x → i < ys.count x

theorem ordinals_iff : Ordinals xs ys ↔ ys.Perm xs := by
  constructor
  · rw [← consume_iff]
    induction xs generalizing ys with
    | nil => exact fun h => List.eq_nil_of_length_eq_zero h.1.symm
    | cons x l ih =>
      rintro ⟨len, ord⟩
      have hit : x ∈ ys := List.count_pos_iff.mp (ord x 0 (List.count_pos_iff.mpr (by simp)))
      refine ⟨hit, ih ⟨?_, ?_⟩⟩
      · rw [List.length_erase_of_mem hit, ← len]; simp
      · intro y i hi
        rw [List.count_erase]
        have lt := ord y (i + if x == y then 1 else 0) (by rw [List.count_cons]; omega)
        omega
  · intro h
    exact ⟨h.length_eq.symm, fun x _ p => by rwa [h.count x]⟩

end Sparql

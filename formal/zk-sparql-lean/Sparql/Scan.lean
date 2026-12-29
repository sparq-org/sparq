import Sparql.Table

namespace Sparql
variable {α : Type} [DecidableEq α] {k : Code α} {pad : α} {t : Table α}

/-- Each dataset slot is absent, a non-match, or a projected binding.
    Only hits have an index obligation. The functions are read on the
    respective physical domains, with no restrictions on unused entries. -/
def ScanIndices (hits : List (Option α)) (out : List α) (target source : Nat → Nat) :=
  (∀ i x, hits[i]?.join = some x →
    out[target i]? = some x ∧ source (target i) ≤ i) ∧
  (∀ r x, out[r]? = some x → hits[source r]?.join = some x)

def IndexedScan (k : Code α) (pad : α) (hits : List (Option α)) (out : Table α) :=
  Valid k pad out ∧ Neighbors (· ≠ ·) out.live ∧ ∃ target source, ScanIndices hits out.live target source

private theorem first {α : Type} [BEq α] [LawfulBEq α] {xs : List α} {x : α} {i : Nat} (h : xs[i]? = some x) :
    xs[xs.idxOf x]? = some x ∧ xs.idxOf x ≤ i := by
  induction xs generalizing i with
  | nil => simp at h
  | cons y ys ih =>
    by_cases e : y = x
    · subst y; simp
    · cases i with
      | zero => simp [e] at h
      | succ i =>
        obtain ⟨a,b⟩ := ih (i := i) (by simpa using h)
        simp [List.idxOf_cons, show (y == x) = false by simp [e], a, b]

omit [DecidableEq α] in
private theorem at_hit {hits : List (Option α)} {i : Nat} {x : α} :
    hits[i]?.join = some x ↔ hits[i]? = some (some x) := by
  cases hits[i]? with
  | none => simp
  | some a => simp

def scanBag (hits : List (Option α)) := unique (hits.filterMap id)

@[simp] theorem mem_scan {hits : List (Option α)} {x : α} :
    x ∈ scanBag hits ↔ some x ∈ hits := by simp [scanBag, List.mem_filterMap]

theorem indexed_iff {hits : List (Option α)} :
    IndexedScan k pad hits t ↔ Represents k pad t (scanBag hits) := by
  constructor
  · rintro ⟨v, n, target, source, fwd, back⟩
    refine ⟨v, set_perm ((adjacent_unique v.order).mp n) (unique_nodup _) ?_⟩
    intro x
    rw [mem_scan, List.mem_iff_getElem?, List.mem_iff_getElem?]
    exact ⟨fun ⟨r,h⟩ => ⟨source r, at_hit.mp (back r x h)⟩,
      fun ⟨i,h⟩ => ⟨target i, (fwd i x (at_hit.mpr h)).1⟩⟩
  · rintro ⟨v, p⟩
    let target := fun (i : Nat) => (hits[i]?.join.map t.live.idxOf).getD 0
    let source := fun (r : Nat) => hits.idxOf t.live[r]?
    refine ⟨v, (adjacent_unique v.order).mpr (p.symm.nodup (unique_nodup _)), target, source, ?_, ?_⟩
    · intro i x h
      have hx := at_hit.mp h
      have m := p.mem_iff.mpr (mem_scan.mpr (List.mem_iff_getElem?.mpr ⟨i,hx⟩))
      obtain ⟨r,hr⟩ := List.mem_iff_getElem?.mp m
      have j : target i = t.live.idxOf x := by simp [target, h]
      rw [j]
      exact ⟨(first hr).1, by unfold source; rw [(first hr).1]; exact (first hx).2⟩
    · intro r x h
      have m := mem_scan.mp (p.mem_iff.mp (List.mem_iff_getElem?.mpr ⟨r,h⟩))
      obtain ⟨i,hi⟩ := List.mem_iff_getElem?.mp m
      apply at_hit.mpr
      unfold source
      rw [h]
      exact (first hi).1

/-- Closed scan uses append_match against the accumulated live prefix. -/
def appendMatch (acc : List α) (hit : Option α) : List α :=
  match hit with
  | none => acc
  | some x => if x ∈ acc then acc else acc ++ [x]

private theorem append_matches (hits : List (Option α)) (acc : List α) (n : acc.Nodup) :
    (hits.foldl appendMatch acc).Nodup ∧
    ∀ x, x ∈ hits.foldl appendMatch acc ↔ x ∈ acc ∨ some x ∈ hits := by
  induction hits generalizing acc with
  | nil => simp [n]
  | cons h hs ih =>
    have step : (appendMatch acc h).Nodup ∧
        ∀ x, x ∈ appendMatch acc h ↔ x ∈ acc ∨ h = some x := by
      cases h with
      | none => simp [appendMatch, n]
      | some y =>
        by_cases hy : y ∈ acc
        · simp [appendMatch, hy, n]
        · have nd : (acc ++ [y]).Nodup := by
            rw [List.nodup_iff_pairwise_ne, List.pairwise_append]
            exact ⟨n, by simp, by simp; exact fun a ha e => hy (e ▸ ha)⟩
          simp [appendMatch, hy, nd, eq_comm]
    obtain ⟨nd,mem⟩ := ih _ step.1
    exact ⟨nd, by simp [mem, step.2, or_assoc, eq_comm]⟩

def ClosedScan (k : Code α) (pad : α) (hits : List (Option α)) (out : Table α) :=
  Recompute k pad out (hits.foldl appendMatch [])

theorem closedScan_iff {hits : List (Option α)} :
    ClosedScan k pad hits t ↔ Represents k pad t (scanBag hits) := by
  obtain ⟨n,m⟩ := append_matches hits [] (by simp)
  have p : (hits.foldl appendMatch []).Perm (scanBag hits) :=
    set_perm n (unique_nodup _) (by simp [m])
  rw [ClosedScan, recompute_iff, Represents, Represents, p.congr_right]

/-- DISTINCT compares only with the preceding input row. -/
def adjacent (prev : Option α) : List α → List α
  | [] => []
  | x :: xs => if prev = some x then adjacent (some x) xs else x :: adjacent (some x) xs

private theorem runs {xs : List α} {prev : Option α} (s : Ordered k xs)
    (lower : ∀ a, prev = some a → ∀ b ∈ xs, k.key a ≤ k.key b) :
    (adjacent prev xs).Sublist xs ∧ (adjacent prev xs).Nodup ∧
    ∀ y, y ∈ adjacent prev xs ↔ y ∈ xs ∧ prev ≠ some y := by
  induction xs generalizing prev with
  | nil => simp [adjacent]
  | cons x xs ih =>
    obtain ⟨head,tail⟩ := List.pairwise_cons.mp s
    obtain ⟨sub,n,m⟩ := ih (prev := some x) tail (by simpa using head)
    rw [adjacent]
    split
    · next e =>
      subst prev
      refine ⟨sub.cons _, n, ?_⟩
      intro y
      simp [m, eq_comm]; grind
    · next e =>
      refine ⟨sub.cons₂ _, List.nodup_cons.mpr ⟨by simp [m], n⟩, ?_⟩
      intro y
      have ne : y ∈ xs → prev ≠ some y := by
        intro hy he
        have eq := k.inj (Std.le_antisymm (head y hy) (lower y he x (by simp)))
        exact e (by rwa [eq])
      simp [m]; grind

theorem distinct_iff {xs : List α} (s : Ordered k xs) :
    Exact k pad t (adjacent none xs) ↔ Represents k pad t (unique xs) := by
  obtain ⟨sub,n,m⟩ := runs (prev := none) s (by simp)
  have p := set_perm n (unique_nodup xs) (by simp [m])
  rw [ordered_iff (List.Pairwise.sublist sub s), Represents, Represents, p.congr_right]

end Sparql

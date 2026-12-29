import Sparql.Scan

namespace Sparql

/-- An exhaustive predicate page suffices if every hit belongs to it.
    This preserves the whole list, including occurrence order and copies. -/
theorem page_access {α β : Type} (page : α → Bool) (read : α → Option β)
    (covers : ∀ x, page x = false → read x = none) (rows : List α) :
    (rows.filter page).filterMap read = rows.filterMap read := by
  induction rows with
  | nil => rfl
  | cons x xs ih =>
    cases h : page x with
    | false => simp [h, covers x h, ih]
    | true => simp [h, ih, List.filterMap_cons]

/-- Fuse an ASK over a join and correlated exclusion when the blocking
    predicate depends only on the left occurrence. -/
theorem ask_fusion {α β : Type} (left : List α) (right : List β)
    (matchesPair : α → β → Bool) (blocked : α → Bool) :
    (left.flatMap fun l => right.filter fun r => matchesPair l r && !blocked l).isEmpty = false ↔
      ∃ l ∈ left, blocked l = false ∧ ∃ r ∈ right, matchesPair l r = true := by
  have mem : ∀ xs : List β, xs ≠ [] ↔ ∃ x, x ∈ xs := by
    intro xs
    cases xs <;> simp
  rw [List.isEmpty_eq_false_iff, mem]
  simp only [List.mem_flatMap, List.mem_filter, Bool.and_eq_true, Bool.not_eq_true']
  constructor
  · rintro ⟨r, l, hl, hr, hm, hn⟩
    exact ⟨l, hl, hn, r, hr, hm⟩
  · rintro ⟨l, hl, hn, r, hr, hm⟩
    exact ⟨r, l, hl, hr, hm, hn⟩

end Sparql

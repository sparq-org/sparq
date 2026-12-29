import Sparql.Operators

namespace Sparql

/-- The aggregate columns are functions of the complete group bag.
    Generated plans apply HAVING in a subsequent filter. -/
structure Group (n : Nat) (T : Type) where
  keep : Fin n → Bool
  measures : Bag n T → Row n T
  invariant : ∀ {xs ys}, List.Perm xs ys → measures xs = measures ys

variable {n : Nat} {T : Type} [DecidableEq T]

theorem unique_perm {α : Type} [DecidableEq α] {xs ys : List α} (h : xs.Perm ys) :
    (unique xs).Perm (unique ys) :=
  set_perm (unique_nodup _) (unique_nodup _) (by simp [h.mem_iff])

namespace Group
variable (g : Group n T) (xs : Bag n T)

def key (x : Row n T) := project g.keep x

/-- Empty global aggregation has a synthetic group, empty keyed aggregation has none. -/
def labels : Bag n T :=
  if xs.isEmpty && decide (∀ i, g.keep i = false) then [blank] else xs.map g.key

def row (label : Row n T) : Row n T :=
  let members := xs.filter (fun x => decide (g.key x = label))
  fun v => if g.keep v then label v else g.measures members v

def eval : Bag n T := (unique (g.labels xs)).map (g.row xs)

private theorem recover {label : Row n T} (h : label ∈ g.labels xs) :
    g.key (g.row xs label) = label := by
  unfold labels at h
  split at h
  · simp at h
    subst label
    funext i
    cases e : g.keep i <;> simp [key, project, row, e, blank]
  · obtain ⟨x, _, rfl⟩ := List.mem_map.mp h
    funext i
    cases e : g.keep i <;> simp [key, project, row, e]

private theorem keys_eval : (g.eval xs).map g.key = unique (g.labels xs) := by
  rw [eval, List.map_map]
  conv => rhs; rw [← List.map_id (unique (g.labels xs))]
  exact List.map_inj_left.mpr (fun _ h => g.recover xs (mem_unique.mp h))

/-- Key count is computed independently of output. For each output row
    the gadget takes its key and rescans the full input to recompute it. -/
def Check (k : Code (Row n T)) (t : Table (Row n T)) :=
  Valid k blank t ∧ t.len = (unique (g.labels xs)).length ∧
  (t.live.map g.key).Nodup ∧
  ∀ x ∈ t.live, g.key x ∈ g.labels xs ∧ g.row xs (g.key x) = x

theorem check_iff {k : Code (Row n T)} {t : Table (Row n T)} :
    g.Check xs k t ↔ Represents k blank t (g.eval xs) := by
  constructor
  · rintro ⟨v,len,n,h⟩
    have sub : t.live.map g.key ⊆ unique (g.labels xs) := by
      intro y hy
      obtain ⟨x,hx,rfl⟩ := List.mem_map.mp hy
      exact mem_unique.mpr (h x hx).1
    have p := (cover n sub (by rw [List.length_map, v.length, len])).map (g.row xs)
    have roundtrip : (t.live.map g.key).map (g.row xs) = t.live := by
      rw [List.map_map]
      conv => rhs; rw [← List.map_id t.live]
      exact List.map_inj_left.mpr fun x hx => (h x hx).2
    rw [roundtrip] at p
    exact ⟨v,p⟩
  · rintro ⟨v,p⟩
    have m := p.map g.key
    rw [keys_eval] at m
    refine ⟨v, ?_, m.symm.nodup (unique_nodup _), ?_⟩
    · simpa [v.length] using m.length_eq
    · intro x hx
      obtain ⟨label,mem,rfl⟩ := List.mem_map.mp (p.mem_iff.mp hx)
      rw [g.recover xs (mem_unique.mp mem)]
      exact ⟨mem_unique.mp mem,rfl⟩

theorem perm {a b : Bag n T} (h : a.Perm b) : (g.eval a).Perm (g.eval b) := by
  have labelsPerm : (g.labels a).Perm (g.labels b) := by
    unfold labels
    rw [h.isEmpty_eq]
    split
    · exact .rfl
    · exact h.map _
  have rows : g.row a = g.row b := by
    funext label v
    simp only [row, g.invariant (h.filter (fun x => decide (g.key x = label)))]
  rw [eval, eval, rows]
  exact (unique_perm labelsPerm).map _

end Group
end Sparql

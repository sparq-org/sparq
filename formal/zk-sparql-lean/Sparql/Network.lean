import Sparql.Table

/-! table.nr::canonicalize. Compare the actual wires, including padding.
    A passing check needs only the permutation theorem. Sorting the wires
    on every input is a separate obligation for the converse. -/
namespace Sparql.Network

structure Gate where
  i : Nat
  j : Nat
  ascending : Bool

def schedule (cap len : Nat) : List Gate :=
  if cap = 4 then
    [⟨0,1,true⟩, ⟨2,3,true⟩, ⟨0,2,true⟩, ⟨1,3,true⟩, ⟨1,2,true⟩]
  else if cap = 8 ∨ cap = 16 ∨ cap = 32 then
    (List.range 5).flatMap fun stage =>
      let width := 1 <<< (stage + 1)
      if width ≤ cap then
        (List.range (stage + 1)).flatMap fun pass =>
          let stride := width >>> (pass + 1)
          (List.range cap).filterMap fun i =>
            let j := i ^^^ stride
            if i < j then some ⟨i,j,(i &&& width) == 0⟩ else none
      else []
  else
    (List.range cap).flatMap fun _ =>
      (List.range (len - 1)).map fun i => ⟨i, i + 1, true⟩

variable {α : Type}

/-- The wire ordinal is the original index. Inactive wires compare last. -/
abbrev Wire (α : Type) := α × Nat

def less (k : Code α) (len : Nat) (b a : Wire α) : Bool :=
  decide (b.2 < len ∧ (len ≤ a.2 ∨ k.key b.1 < k.key a.1 ∨
    (k.key b.1 = k.key a.1 ∧ b.2 < a.2)))

def exchange (k : Code α) (len : Nat) (wires : List (Wire α)) (g : Gate) :=
  let gap := g.j - g.i - 1
  match wires.drop g.i with
  | [] => wires
  | a :: rest =>
    match rest.drop gap with
    | [] => wires
    | b :: tail =>
      if less k len b a == g.ascending then
        wires.take g.i ++ b :: (rest.take gap ++ a :: tail)
      else wires

private theorem exchange_perm (k : Code α) (len : Nat) (ws : List (Wire α)) (g : Gate) :
    (exchange k len ws g).Perm ws := by
  unfold exchange
  dsimp only
  split
  · exact .rfl
  · next a rest ha =>
    split
    · exact .rfl
    · next b tail hb =>
      split
      · have p : ∀ l : List (Wire α),
            (b :: (l ++ a :: tail)).Perm (a :: (l ++ b :: tail)) :=
          fun _ => (List.Perm.cons b List.perm_middle).trans
            ((List.Perm.swap _ _ _).trans (List.Perm.cons a List.perm_middle.symm))
        apply (List.Perm.append_left _ (p _)).trans
        rw [← hb, List.take_append_drop, ← ha, List.take_append_drop]
      · exact .rfl

private theorem run_perm (k : Code α) (len : Nat) (gs : List Gate) (ws : List (Wire α)) :
    (gs.foldl (exchange k len) ws).Perm ws := by
  induction gs generalizing ws with
  | nil => exact .rfl
  | cons g rest ih => exact (ih _).trans (exchange_perm k len ws g)

def run (k : Code α) (pad : α) (cap : Nat) (xs : List α) : List α :=
  let slots := xs ++ List.replicate (cap - xs.length) pad
  ((schedule cap xs.length).foldl (exchange k xs.length) slots.zipIdx).map Prod.fst

theorem run_preserves (k : Code α) (pad : α) (cap : Nat) (xs : List α) :
    (run k pad cap xs).Perm (xs ++ List.replicate (cap - xs.length) pad) := by
  unfold run
  apply (List.Perm.map Prod.fst (run_perm ..)).trans
  rw [List.zipIdx_map_fst]

def Compare (k : Code α) (pad : α) (out : Table α) (xs : List α) :=
  Valid k pad out ∧ xs.length ≤ out.cap ∧ out.len = xs.length ∧
    out.slots = run k pad out.cap xs

variable {k : Code α} {pad : α} {out : Table α} {xs : List α}

/-- Cancel the identical inactive suffix, even if a live row is all-unbound. -/
theorem sound (h : Compare k pad out xs) : Represents k pad out xs := by
  obtain ⟨v,_,len,slots⟩ := h
  refine ⟨v, (List.perm_append_right_iff (List.replicate (out.cap - xs.length) pad)).mp ?_⟩
  refine List.Perm.trans ?_ (run_preserves k pad out.cap xs)
  rw [← slots, ← len, ← v.padding, Table.live, List.take_append_drop]

/-- For completeness it suffices that the schedule returns a valid table.
    Its agreement with the algebra follows from permutation and uniqueness. -/
def Sorts (k : Code α) (pad : α) (cap : Nat) (xs : List α) :=
  xs.length ≤ cap → Valid k pad ⟨cap, xs.length, run k pad cap xs⟩

theorem compare_iff (sortedOutput : Sorts k pad out.cap xs) :
    Compare k pad out xs ↔ Recompute k pad out xs := by
  rw [recompute_iff]
  refine ⟨sound, fun h => ?_⟩
  let net : Table α := ⟨out.cap, xs.length, run k pad out.cap xs⟩
  have v : Valid k pad net := sortedOutput h.fits
  have r := sound (out := net) (xs := xs) ⟨v,h.fits,rfl,rfl⟩
  have len := h.1.length.symm.trans h.2.length_eq
  have live := ordered_unique h.1.order v.order (h.2.trans r.2.symm)
  refine ⟨h.1,h.fits,len,?_⟩
  change out.slots = net.slots
  have decompose {t : Table α} (ht : Valid k pad t) :
      t.slots = t.live ++ List.replicate (t.cap - t.len) pad := by
    rw [← ht.padding, Table.live, List.take_append_drop]
  rw [decompose h.1, decompose v, live, len]

end Sparql.Network

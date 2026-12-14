import Sparql.Lower

/-! Concrete regression checks, compiled by the default Lake target. -/
namespace Sparql.Examples

private def numbers : Code Nat := ⟨fun x => [x], by simp⟩

-- The first matching source has index 1. A later duplicate cannot justify it.
example : ¬ ScanIndices [none, some 4, some 4] [4] (fun _ => 0) (fun _ => 2) := by
  intro h
  exact (by decide : ¬ 2 ≤ 1) (h.1 1 4 rfl).2

example : ¬ IndexedScan numbers 0 [none, some 4] ⟨1,0,[0]⟩ := by
  rintro ⟨_,_,target,_,f,_⟩
  have h := (f 1 4 rfl).1
  simp [Table.live] at h

-- Inactive slots and row order remain checked even for a correct live bag.
example : ¬ Valid numbers 0 ⟨2,1,[1,9]⟩ := fun h => by have := h.padding; contradiction
example : ¬ Valid numbers 0 ⟨2,2,[2,1]⟩ := by
  intro h
  have p := (List.pairwise_cons.mp (show Ordered numbers [2,1] from h.order)).1 1 (by simp)
  exact (by decide : ¬ [2] ≤ [1]) p

-- Matching all identities is insufficient. Reusing a pair or its ordinal fails.
example : ¬ Inverse 2 [some 7,some 7] ⟨2,2,[7,7]⟩ [(7,0),(7,0)] [(0,0),(0,0)] := by
  intro h
  exact Nat.lt_irrefl 0 (h.2.2.2.2 0 (by decide) rfl)

example : ¬ Inverse 1 [some 7] ⟨2,1,[7,0]⟩ [(7,0)] [(0,0),(1,0)] := fun h => by
  have := h.2.2.1
  contradiction

example : ¬ Consume [7,7] [7] := by simp [Consume]
example : ¬ Ordinals [3,3,5] [3,5,5] := by
  intro h
  exact (by decide : ¬ 1 < [3,5,5].count 3) (h.2 3 1 (by decide))

-- Cover the dedicated four-wire schedule, all bitonic sizes and fallback.
-- A live zero sorts before every bound value and survives padding.
#guard [4, 8, 16, 32, 6].all fun cap =>
  Network.run numbers 0 cap [4, 2, 0, 2] == [0, 2, 2, 4] ++ List.replicate (cap - 4) 0

-- All binary inputs and active lengths of the smaller networks.
#guard [4,8].all fun cap => (List.range (cap + 1)).all fun len =>
  (List.range (2 ^ len)).all fun bits =>
    let xs := (List.range len).map fun i => (bits >>> i) % 2
    Network.run numbers 0 cap xs == sortBy numbers.key xs ++ List.replicate (cap - len) 0

private def x (t : Nat) : Row 2 Nat := fun i => if i = 0 then some t else none
private def y (t : Nat) : Row 2 Nat := fun i => if i = 1 then some t else none

example : join [x 1,x 1] [y 2,y 2] = List.replicate 4 (merge (x 1) (y 2)) := by decide
example : minus [x 1,x 1] [y 1] = [x 1,x 1] := by decide
example : semi true [x 1,x 1] [y 1] = [] := by decide
example : minus [x 1,x 2] [x 1] = [x 2] := by decide
example : leftJoin (fun _ => none) [x 1,x 1] [y 1] = [x 1,x 1] := by decide
example : restrict (compareKey (some : Nat → Option Nat) .lt 0 3)
    [x 2,y 1,x 3,x 2] = [x 2,x 2] := by decide

example : ¬ Selection (fun i : Nat => decide (i < 4)) [1,5,2,2] [1,2] := by
  simp [Selection]

example : adjacent none [1,1,2,2,3,4,4] = [1,2,3,4] := by decide
example : union [x 1,x 1] [x 1] = [x 1,x 1,x 1] := by decide
example : leftJoin (fun _ => some true) [x 1] [y 1,y 1] =
    [merge (x 1) (y 1),merge (x 1) (y 1)] := by decide

private def layout : Layout 2 Nat :=
  rowCode [0,1] (by decide) id (fun h => h)

private def natural : Codec Nat where
  identity := numbers
  less x y := decide (x < y)
  integer := id
  numeric x := some (x,false)
  encode x d _ := x.toNat / d

private def count (distinct : Bool) : Group 2 Nat :=
  aggregates layout (fun _ => false) natural fun v =>
    if v = 0 then some (.countAll, distinct) else none

example : Aggregate.eval natural true [x 3,x 2,x 3] (.sum 0) = some 5 := by decide
example : Aggregate.eval natural false [x 3,y 1] (.sum 0) = none := by decide
example : Aggregate.eval natural false [y 1] (.avg 0) = some 0 := by decide
example : Aggregate.eval natural false [x 2,x 4] (.avg 0) = some 3 := by decide
#guard Aggregate.eval natural false [x 4,x 2] (.max 0) == some 4
#guard Aggregate.eval natural false [x 4,x 2] (.min 0) == some 2
#guard Aggregate.eval natural false [x 4,y 1,x 2] (.sample 0) == some 2
example : Aggregate.eval natural true [x 4,y 1,x 4] (.count 0) = some 1 := by decide

#guard (count false).eval [] == [x 0]
#guard (count true).eval [x 1,x 1] == [x 1]
#guard (count false).eval [x 1,x 1] == [x 2]

-- Same group count, but one key is duplicated in place of the other.
example : ¬ (aggregates layout (fun i => i == 0) natural (fun _ => none)).Check
    [x 1,x 2] layout ⟨2,2,[x 1,x 1]⟩ := by
  intro h
  exact (List.nodup_cons.mp h.2.2.1).1 (List.mem_singleton_self _)

private def dataRows : Dataset Nat :=
  [some ⟨⟨1,2,1⟩,10,true⟩, none, some ⟨⟨1,2,1⟩,10,true⟩,
   some ⟨⟨1,3,4⟩,11,true⟩, some ⟨⟨5,2,6⟩,10,true⟩]

private def repeated : Atom 2 Nat := ⟨.var 0,.const 2,.var 0⟩
private def nextAtom : Atom 2 Nat := ⟨.var 0,.const 3,.const 4⟩
private def graphBody : Body 2 Nat := .bgp (some (.var 1)) repeated [nextAtom]

-- The shared subject alone would join across graphs. The selector prevents it.
example : (graphBody.lower (fun _ _ => true)).eval dataRows = [] := by decide
example : scan dataRows (⟨repeated,none⟩ : Pattern 2 Nat) = [x 1] := by decide
example : ask ((Query.notExists (.body (.bgp none repeated [])) (.bgp none nextAtom [])).eval
    dataRows) = false := by decide

-- A concrete accepting trace with two nodes and a padded live prefix.
private def table : Witness 2 Nat := ⟨2,1,[x 1,blank]⟩

private theorem valid : Valid layout blank table :=
  ⟨rfl, by decide, rfl, by change Ordered layout [x 1]; simp [Ordered]⟩

example : ¬ AskCheck layout table false := fun h => by have := h.2; contradiction

example : Pass dataRows (.step .distinct (.scan true ⟨repeated,none⟩)) layout table ∧
    AskCheck layout table true := by
  have scanOk : IndexedScan layout blank (hits dataRows ⟨repeated,none⟩) table :=
    indexed_iff.mpr ⟨valid,List.Perm.of_eq (by decide)⟩
  exact ⟨.step (.indexed rfl scanOk) trivial ⟨valid.order,valid,by decide,rfl,rfl⟩,valid,rfl⟩

end Sparql.Examples

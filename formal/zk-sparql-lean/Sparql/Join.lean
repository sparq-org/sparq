import Sparql.Algebra

namespace Sparql
variable {α : Type}

/-- A live pair (i,j) is coded by i * right.len + j. Removing gaps
    between live runs preserves the strict order used by the circuit. -/
def eligible (ps : List (Option α)) :=
  ps.zipIdx.filterMap fun p => p.1.map fun x => (x, p.2)

theorem eligible_rows (ps : List (Option α)) :
    (eligible ps).map Prod.fst = ps.filterMap id := by
  conv => rhs; rw [← List.zipIdx_map_fst 0 ps, List.filterMap_map]
  simp [eligible, List.map_filterMap, Function.comp_def]

theorem eligible_nodup (ps : List (Option α)) : (eligible ps).Nodup := by
  have h : ps.zipIdx.Pairwise (fun a b => a.2 < b.2) := by
    rw [← List.pairwise_map (f := Prod.snd) (R := (· < ·)), List.zipIdx_map_snd]
    exact List.pairwise_lt_range' ..
  apply List.Pairwise.filterMap _ _ h
  rintro ⟨_|a,i⟩ ⟨_|b,j⟩ lt u hu v hv <;> simp at hu hv
  subst u v
  exact fun e => Nat.ne_of_lt lt (Prod.mk.inj e).2

/-- The inverse array is paired with the live rows. Membership checks
    both source indices, compatibility and the complete merged row.
    Only equal-output runs must have increasing source ordinals. -/
def Inverse (width : Nat) (ps : List (Option α)) (out : Table α)
    (live : List (α × Nat)) (indices : List (Nat × Nat)) :=
  out.len = (ps.filterMap id).length ∧ live.map Prod.fst = out.live ∧
  indices = live.map (fun p => (p.2 / width, p.2 % width)) ++
    List.replicate (out.cap - out.len) (0,0) ∧
  live ⊆ eligible ps ∧ Neighbors (fun a b => a.1 = b.1 → a.2 < b.2) live

def PairCheck (width : Nat) (k : Code α) (pad : α) (ps : List (Option α)) (out : Table α) :=
  Valid k pad out ∧ ∃ live indices, Inverse width ps out live indices

private def before (k : Code α) (a b : α × Nat) :=
  k.key a.1 ≤ k.key b.1 ∧ (a.1 = b.1 → a.2 ≤ b.2)

private theorem stable (k : Code α) (xs : List (α × Nat)) (n : xs.Nodup) :
    ∃ ys : List (α × Nat), ys.Perm xs ∧ Ordered k (ys.map Prod.fst) ∧
      ys.Pairwise fun a b => a.1 = b.1 → a.2 < b.2 := by
  classical
  let le := fun a b => decide (before k a b)
  have tr : ∀ a b c, le a b → le b c → le a c := by
    simp only [le, decide_eq_true_eq, before]
    rintro a b c ⟨ab,f⟩ ⟨bc,g⟩
    refine ⟨Std.le_trans ab bc, fun e => ?_⟩
    have eq := k.inj (Std.le_antisymm ab (by rwa [e]))
    exact Nat.le_trans (f eq) (g (eq.symm.trans e))
  have tot : ∀ a b, (le a b || le b a) = true := by
    simp only [le, Bool.or_eq_true, decide_eq_true_eq, before]
    intro a b
    by_cases e : a.1 = b.1
    · simp [e, Std.le_refl]; exact Nat.le_total _ _
    · simp [e, Ne.symm e]; exact Std.le_total
  have s : (xs.mergeSort le).Pairwise (before k) := by
    simpa [le] using List.sorted_mergeSort tr tot xs
  have perm := List.mergeSort_perm xs le
  refine ⟨_, perm, List.pairwise_map.mpr (s.imp fun h => h.1), ?_⟩
  exact (s.and (perm.symm.nodup n)).imp fun ⟨ab,ne⟩ e =>
    Nat.lt_of_le_of_ne (ab.2 e) (fun f => ne (Prod.ext e f))

theorem pair_iff {width : Nat} {k : Code α} {pad : α} {ps : List (Option α)} {out : Table α} :
    PairCheck width k pad ps out ↔ Represents k pad out (ps.filterMap id) := by
  classical
  constructor
  · rintro ⟨v, live, _, len, rows, _, sub, runs⟩
    have order : Ordered k (live.map Prod.fst) := rows.symm ▸ v.order
    have all := (run_order (R := fun x y => x.2 < y.2) order (fun _ _ _ => Nat.lt_trans)).mp runs
    have nd : live.Nodup := all.imp (by
      intro a b lt e
      subst b
      exact Nat.lt_irrefl _ (lt rfl))
    have eq : live.length = (eligible ps).length := by
      rw [← List.length_map (f := Prod.fst), rows, v.length, len,
        ← eligible_rows ps, List.length_map]
    have p := (cover nd sub eq).map Prod.fst
    rw [rows, eligible_rows] at p
    exact ⟨v,p⟩
  · rintro ⟨v,p⟩
    obtain ⟨live,q,s,runs⟩ := stable k _ (eligible_nodup ps)
    have m := q.map Prod.fst
    rw [eligible_rows] at m
    exact ⟨v,live,_, v.length.symm.trans p.length_eq,
      ordered_unique s v.order (m.trans p.symm), rfl, q.subset,
      (run_order (R := fun x y => x.2 < y.2) s (fun _ _ _ => Nat.lt_trans)).mpr runs⟩

variable {n : Nat} {T : Type} [DecidableEq T]
  {k : Code (Row n T)} {out : Table (Row n T)} {a b : Bag n T}

private theorem eligible_at {ps : List (Option α)} {r : α} {m : Nat} :
    (r,m) ∈ eligible ps ↔ ps[m]? = some (some r) := by
  rw [eligible, List.mem_filterMap]
  constructor
  · rintro ⟨⟨_|x,i⟩,mem,h⟩ <;> simp at h
    obtain ⟨rfl,rfl⟩ := h
    have z := List.mem_zipIdx mem
    exact List.getElem?_eq_some_iff.mpr ⟨by simpa using z.2.1, by simpa using z.2.2.symm⟩
  · intro h
    exact ⟨(some r,m),List.mem_iff_getElem?.mpr ⟨m,by simp [h]⟩,rfl⟩

private theorem pair_at (i j : Nat) (hj : j < b.length) :
    (pairs a b)[b.length * i + j]? =
      a[i]?.map (fun x => if compatible x b[j] then some (merge x b[j]) else none) := by
  induction a generalizing i with
  | nil => simp [pairs]
  | cons x xs ih =>
    cases i with
    | zero =>
      simp only [pairs, List.flatMap_cons, Nat.mul_zero, Nat.zero_add]
      rw [List.getElem?_append_left (by simpa using hj)]
      simp [List.getElem?_eq_getElem hj]
    | succ i =>
      rw [pairs, List.flatMap_cons, List.getElem?_append_right (by
        rw [List.length_map, Nat.mul_succ]; omega), List.length_map,
        show b.length * (i + 1) + j - b.length = b.length * i + j by rw [Nat.mul_succ]; omega]
      exact ih i

/-- Decoding the inverse witness checks both live bounds, compatibility and
    the output payload. This includes an empty right side. -/
theorem eligible_iff {r : Row n T} {m : Nat} :
    (r,m) ∈ eligible (pairs a b) ↔ ∃ x y, a[m / b.length]? = some x ∧
      b[m % b.length]? = some y ∧ compatible x y ∧ merge x y = r := by
  rw [eligible_at]
  by_cases h : b.length = 0
  · have e := List.eq_nil_of_length_eq_zero h
    have empty : pairs a [] = [] := by
      induction a with
      | nil => rfl
      | cons x xs ih => exact ih
    simp [e, empty]
  · have j := Nat.mod_lt m (Nat.pos_of_ne_zero h)
    have atPair := pair_at (a := a) (m / b.length) _ j
    rw [Nat.div_add_mod] at atPair
    rw [atPair, List.getElem?_eq_getElem j]
    cases ha : a[m / b.length]? with
    | none => simp
    | some x => cases c : compatible x b[m % b.length] <;> simp [c]

def CoreJoin (k : Code (Row n T)) (a b : Bag n T) (out : Table (Row n T)) :=
  Valid k blank out ∧ Consume ((pairs a b).filterMap id) out.live

theorem coreJoin_iff : CoreJoin k a b out ↔ Represents k blank out (join a b) :=
  and_congr_right fun _ => consume_iff

theorem closedJoin_iff : PairCheck b.length k blank (pairs a b) out ↔
    Represents k blank out (join a b) := pair_iff

end Sparql

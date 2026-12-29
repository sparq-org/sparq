import Sparql.Join
import Sparql.Network

namespace Sparql
variable {α : Type} {xs ys : List α}

/-- assert_selection. The head of the remaining output is the current
    destination rank. No row or rank can be skipped at the end. -/
def Selection (take : α → Bool) : List α → List α → Prop
  | [], out => out.length = 0
  | x :: rest, out =>
    if take x then out.head? = some x ∧ Selection take rest out.tail
    else Selection take rest out

theorem selection_iff {take : α → Bool} :
    Selection take xs ys ↔ ys = xs.filter take := by
  induction xs generalizing ys with
  | nil => simp [Selection]
  | cons x l ih =>
    rw [Selection, List.filter_cons]
    split
    · cases ys <;> simp [ih]
    · exact ih

variable {n : Nat} {T : Type} {k : Code (Row n T)} {out : Table (Row n T)}
  {a b : Bag n T} {p : Predicate n T}

def FilterCheck (k : Code (Row n T)) (p : Predicate n T) (a : Bag n T)
    (out : Table (Row n T)) :=
  Valid k blank out ∧ Selection (accepts p) a out.live

theorem filter_iff (s : Ordered k a) :
    FilterCheck k p a out ↔ Represents k blank out (restrict p a) := by
  rw [FilterCheck, selection_iff, ← exact_iff]
  exact ordered_iff (List.Pairwise.filter _ s)

def AskCheck (k : Code (Row n T)) (t : Table (Row n T)) (bit : Bool) :=
  Valid k blank t ∧ bit = decide (0 < t.len)

theorem ask_iff {bit : Bool} : AskCheck k out bit ↔
    Valid k blank out ∧ bit = ask out.live := by
  refine and_congr_right fun v => ?_
  rw [← v.length]
  cases out.live <;> simp [ask]

variable [DecidableEq T]

/-- Leading columns preserve order. The wiring guarantee is needed only
    on that branch. Other projections use the stable ordinal check. -/
def ProjectCheck (k : Code (Row n T)) (leading : Bool) (keep : Fin n → Bool)
    (a : Bag n T) (out : Table (Row n T)) :=
  let rows := a.map (project keep)
  if leading then Exact k blank out rows
  else Valid k blank out ∧ Ordinals rows out.live


theorem project_iff {leading : Bool} {keep : Fin n → Bool}
    (wiring : leading → Ordered k (a.map (project keep))) :
    ProjectCheck k leading keep a out ↔ Represents k blank out (a.map (project keep)) := by
  unfold ProjectCheck
  dsimp only
  split
  · next h => exact ordered_iff (wiring h)
  · exact and_congr_right fun _ => ordinals_iff

def SemiCheck (k : Code (Row n T)) (neg : Bool) (a b : Bag n T)
    (out : Table (Row n T)) :=
  FilterCheck k (fun x => some (b.any (compatible x) != neg)) a out

theorem semi_iff {neg : Bool} (s : Ordered k a) :
    SemiCheck k neg a b out ↔ Represents k blank out (semi neg a b) := by
  rw [SemiCheck, filter_iff s]
  have h (v : Bool) : (some v == some true) = v := by cases v <;> rfl
  unfold restrict accepts semi
  simp only [h]

def MinusCheck (k : Code (Row n T)) (a b : Bag n T) (out : Table (Row n T)) :=
  Exact k blank out (a.filter fun x => !(b.any fun y => compatible x y && shared x y))

theorem minus_iff (s : Ordered k a) :
    MinusCheck k a b out ↔ Represents k blank out (minus a b) :=
  ordered_iff (List.Pairwise.filter _ s)

omit [DecidableEq T] in
/-- Both arms have already been aligned to the union schema with blank cells. -/
theorem union_iff : Recompute k blank out (a ++ b) ↔ Represents k blank out (union a b) :=
  recompute_iff

def extensions (p : Predicate n T) (x : Row n T) (b : Bag n T) :=
  b.filterMap fun y =>
    if compatible x y && accepts p (merge x y) then some (merge x y) else none

private theorem extensions_eq (p : Predicate n T) (x : Row n T) (b : Bag n T) :
    extensions p x b = restrict p (join [x] b) := by
  simp only [extensions, restrict, join, pairs, List.flatMap_cons, List.flatMap_nil,
    List.append_nil, List.filterMap_map]
  induction b with
  | nil => rfl
  | cons y ys ih =>
    cases h : compatible x y <;> cases g : accepts p (merge x y) <;>
      simp [Function.comp_def, h, g] at ih ⊢ <;> exact ih

def optionalRows (p : Predicate n T) (a b : Bag n T) :=
  a.flatMap fun x =>
    let rows := extensions p x b
    rows ++ if rows.isEmpty then [x] else []

def OptionalCheck (k : Code (Row n T)) (p : Predicate n T) (a b : Bag n T)
    (out : Table (Row n T)) :=
  Recompute k blank out (optionalRows p a b)

theorem optional_iff :
    OptionalCheck k p a b out ↔ Represents k blank out (leftJoin p a b) := by
  rw [OptionalCheck, recompute_iff, optionalRows, leftJoin]
  have fallback (xs : Bag n T) (x : Row n T) :
      xs ++ (if xs.isEmpty then [x] else []) = (if xs.isEmpty then [x] else xs) := by
    cases xs <;> simp
  simp only [extensions_eq, fallback]

section Key
variable {V K : Type} [LE V] [Std.IsLinearOrder V] [DecidableLE V]
  [LE K] [Std.IsLinearOrder K] [DecidableLE K]

omit [DecidableEq T] in
/-- The same ordered class may have different lexical forms for one value.
    Comparison needs reflection as well as preservation of order. -/
theorem key_filter_iff (value : T → Option V) (encode : V → K)
    (order : ∀ x y, encode x ≤ encode y ↔ x ≤ y)
    (op : Comparison) (v : Fin n) (rhs : T) (s : Ordered k a) :
    FilterCheck k (compareKey (fun t => (value t).map encode) op v rhs) a out ↔
      Represents k blank out (restrict (compareKey value op v rhs) a) := by
  have same : compareKey (fun t => (value t).map encode) op v rhs =
      compareKey value op v rhs := by
    funext x
    cases h : x v with
    | none => simp [compareKey, h]
    | some t =>
      cases ht : value t <;> cases hr : value rhs <;> cases op <;>
        simp [compareKey, h, ht, hr, order]
  rw [same, filter_iff s]

end Key
end Sparql

import Sparql.Group

namespace Sparql

/-- Abstract admitted exact arithmetic. The decoder returns a signed scaled
    integer and the decimal flag. The encoder takes the sum, divisor and
    result flag. Range and exact representability are admission conditions. -/
structure Codec (T : Type) where
  identity : Code T
  less : T → T → Bool
  integer : Nat → T
  numeric : T → Option (Int × Bool)
  encode : Int → Nat → Bool → T

inductive Aggregate (n : Nat) where
  | countAll
  | count (v : Fin n)
  | sum (v : Fin n)
  | avg (v : Fin n)
  | min (v : Fin n)
  | max (v : Fin n)
  | sample (v : Fin n)

variable {n : Nat} {T : Type}

/-- For MIN and MAX, discard each candidate blocked by any other member.
    SAMPLE has no blockers. Identity order resolves remaining ties. -/
def extremum (c : Codec T) (blocked : T → T → Bool) (vals : List T) : Option T :=
  (sortBy c.identity.key (vals.filter fun x => !(vals.any fun y => blocked y x))).head?

def total (c : Codec T) (avg missing : Bool) (vals : List T) : Option T := do
  if avg && vals.isEmpty then return c.integer 0
  if missing then return ← none
  let numbers ← vals.mapM c.numeric
  let sum := (numbers.map Prod.fst).sum
  return c.encode sum (if avg then vals.length else 1) (avg || numbers.any Prod.snd)

variable [DecidableEq T]

/-- DISTINCT applies to full mappings for COUNT(*) and to term identities
    for a variable operand. Unbound values propagate except for COUNT,
    SAMPLE and the zero-count AVG rule. -/
def Aggregate.eval (c : Codec T) (distinct : Bool) (xs : Bag n T)
    (spec : Aggregate n) : Option T :=
  let values := fun v =>
    let operands := xs.filterMap (fun r => r v)
    if distinct then unique operands else operands
  let missing := fun v => xs.any fun r => (r v).isNone
  match spec with
  | .countAll => some (c.integer (if distinct then unique xs else xs).length)
  | .count v => some (c.integer (values v).length)
  | .sum v => total c false (missing v) (values v)
  | .avg v => total c true (missing v) (values v)
  | .min v => if missing v then none else extremum c c.less (values v)
  | .max v => if missing v then none else extremum c (fun a b => c.less b a) (values v)
  | .sample v => extremum c (fun _ _ => false) (values v)

/-- Group members inherit input order. Use its unique canonical
    representative so that evaluation is independent of bag presentation. -/
def aggregates (layout : Code (Row n T)) (keep : Fin n → Bool) (c : Codec T)
    (columns : Fin n → Option (Aggregate n × Bool)) : Group n T where
  keep := keep
  measures xs v := (columns v).bind fun (spec, distinct) =>
    spec.eval c distinct (sortBy layout.key xs)
  invariant {xs ys} p := by
    have e := ordered_unique (k := layout) (sorted _ xs) (sorted _ ys)
      ((sort_perm _ _).trans (p.trans (sort_perm _ _).symm))
    simp only [e]

end Sparql

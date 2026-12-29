import Sparql.Scan

namespace Sparql

/-- A finite universe of variables. Missing columns are everywhere unbound. -/
abbrev Row (n : Nat) (T : Type) := Fin n → Option T
abbrev Bag (n : Nat) (T : Type) := List (Row n T)
variable {n : Nat} {T : Type}
def blank : Row n T := fun _ => none

/-- The encoding ranks bound identities by (enc, kind, scope), starting above zero. -/
def rowCode (schema : List (Fin n)) (all : ∀ i, i ∈ schema)
    (rank : T → Nat) (inj : ∀ {x y}, rank x = rank y → x = y) : Code (Row n T) where
  key r := schema.map fun i => ((r i).map (fun x => rank x + 1)).getD 0
  inj {x y} e := by
    funext i
    have h := List.map_inj_left.mp e i (all i)
    cases a : x i <;> cases b : y i <;> simp [a, b] at h ⊢
    exact inj h

def merge (a b : Row n T) : Row n T := fun v => (a v).or (b v)
def project (keep : Fin n → Bool) (a : Row n T) : Row n T :=
  fun v => if keep v then a v else none

def shared (a b : Row n T) : Bool :=
  decide (∃ v, (a v).isSome ∧ (b v).isSome)

inductive Slot (n : Nat) (T : Type) where
  | var (v : Fin n)
  | const (term : T)

structure Triple (α : Type) where
  s : α
  p : α
  o : α

structure Quad (T : Type) extends Triple T where
  graph : T
  inDefault : Bool

/-- Inactive physical slots are retained for SCAN indices. -/
abbrev Dataset (T : Type) := List (Option (Quad T))

structure Pattern (n : Nat) (T : Type) extends Triple (Slot n T) where
  graph : Option (Slot n T)

variable [DecidableEq T]

instance rowDecEq : DecidableEq (Row n T) := fun a b =>
  decidable_of_iff (∀ v, a v = b v) ⟨funext, fun e => congrFun e⟩

/-- Agreement on the intersection of the domains. -/
def compatible (a b : Row n T) : Bool :=
  decide (∀ v, (a v).isSome → (b v).isSome → a v = b v)

def bindSlot (row : Row n T) (slot : Slot n T) (x : T) : Option (Row n T) :=
  match slot with
  | .const c => if x = c then some row else none
  | .var i =>
    if row i = none ∨ row i = some x then
      some fun j => if j = i then some x else row j
    else none

def matchQuad (p : Pattern n T) (q : Quad T) : Option (Row n T) := do
  let r ← bindSlot blank p.s q.s
  let r ← bindSlot r p.p q.p
  let r ← bindSlot r p.o q.o
  match p.graph with
  | none => if q.inDefault then some r else none
  | some g => bindSlot r g q.graph

def hits (d : Dataset T) (p : Pattern n T) := d.map fun q => q.bind (matchQuad p)
def scan (d : Dataset T) (p : Pattern n T) := scanBag (hits d p)

theorem scan_mem {r : Row n T} {d : Dataset T} {p : Pattern n T} :
    r ∈ scan d p ↔ ∃ q, some q ∈ d ∧ matchQuad p q = some r := by
  rw [scan, mem_scan, hits, List.mem_map]
  constructor
  · rintro ⟨_ | q,m,h⟩
    · contradiction
    · exact ⟨q,m,h⟩
  · rintro ⟨q,m,h⟩
    exact ⟨some q,m,h⟩

/-- One entry per pair, including incompatible pairs, in row-major order. -/
def pairs (a b : Bag n T) :=
  a.flatMap fun x => b.map fun y => if compatible x y then some (merge x y) else none

def join (a b : Bag n T) := (pairs a b).filterMap id
def union (a b : Bag n T) := a ++ b
def minus (a b : Bag n T) :=
  a.filter fun x => !(b.any fun y => compatible x y && shared x y)

def semi (negated : Bool) (a b : Bag n T) :=
  a.filter fun x => b.any (compatible x) != negated

/-- none denotes a SPARQL expression error. Only true survives. -/
abbrev Predicate (n : Nat) (T : Type) := Row n T → Option Bool
def accepts (p : Predicate n T) (x : Row n T) := p x == some true
def restrict (p : Predicate n T) (a : Bag n T) := a.filter (accepts p)

inductive Comparison where | eq | ne | lt | le | gt | ge

/-- Value comparison in one admitted ordered class. The key comes from
    the authenticated lexical form. Out-of-class operands return none. -/
def compareKey {K : Type} [LE K] [Std.IsLinearOrder K] [DecidableLE K]
    (key : T → Option K) (op : Comparison) (v : Fin n) (rhs : T) : Predicate n T :=
  fun r => do
    let a ← (r v).bind key
    let b ← key rhs
    return match op with
    | .eq => decide (a ≤ b ∧ b ≤ a)
    | .ne => !decide (a ≤ b ∧ b ≤ a)
    | .lt => !decide (b ≤ a)
    | .le => decide (a ≤ b)
    | .gt => !decide (a ≤ b)
    | .ge => decide (b ≤ a)

/-- Per left occurrence, keep all passing extensions or one unchanged row. -/
def leftJoin (p : Predicate n T) (a b : Bag n T) : Bag n T :=
  a.flatMap fun x =>
    let extensions := restrict p (join [x] b)
    if extensions.isEmpty then [x] else extensions

def ask (xs : List T) := !xs.isEmpty

end Sparql

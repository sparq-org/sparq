import Sparql.Aggregate
import Sparql.Matching

namespace Sparql

inductive Unary (n : Nat) (T : Type) where
  | filter (p : Predicate n T)
  | project (leading : Bool) (keep : Fin n → Bool)
  | distinct
  | group (spec : Group n T)

inductive Binary (n : Nat) (T : Type) where
  | join (inverse : Bool)
  | union
  | minus
  | semi (negated : Bool)
  | optional (p : Predicate n T)

/-- The dependency tree is the unfolding of the plan from its result node. -/
inductive Plan (n : Nat) (T : Type) where
  | scan (indexed : Bool) (pattern : Pattern n T)
  | step (op : Unary n T) (input : Plan n T)
  | fork (op : Binary n T) (left right : Plan n T)

variable {n : Nat} {T : Type} [DecidableEq T]

def Unary.eval (u : Unary n T) (a : Bag n T) : Bag n T :=
  match u with
  | .filter p => restrict p a
  | .project _ keep => a.map (Sparql.project keep)
  | .distinct => unique a
  | .group g => g.eval a

def Binary.eval (op : Binary n T) (a b : Bag n T) : Bag n T :=
  match op with
  | .join _ => Sparql.join a b
  | .union => Sparql.union a b
  | .minus => Sparql.minus a b
  | .semi neg => Sparql.semi neg a b
  | .optional p => leftJoin p a b

def Plan.eval (d : Dataset T) : Plan n T → Bag n T
  | .scan _ pat => Sparql.scan d pat
  | .step u i => u.eval (eval d i)
  | .fork op l r => op.eval (eval d l) (eval d r)

variable {a b a' b' : Bag n T}

theorem Unary.perm (op : Unary n T) (p : a.Perm a') : (op.eval a).Perm (op.eval a') := by
  cases op with
  | filter _ => exact p.filter _
  | project _ _ => exact p.map _
  | distinct => exact unique_perm p
  | group g => exact g.perm p

private theorem flatMap_perm {α β : Type} (xs : List α) (f g : α → List β)
    (h : ∀ x, (f x).Perm (g x)) : (xs.flatMap f).Perm (xs.flatMap g) := by
  induction xs with
  | nil => exact .rfl
  | cons x l ih => exact (h x).append ih

theorem join_perm (p : a.Perm a') (q : b.Perm b') : (join a b).Perm (join a' b') := by
  unfold join pairs
  apply List.Perm.filterMap
  exact (p.flatMap_right _).trans (flatMap_perm _ _ _ fun _ => q.map _)

omit [DecidableEq T] in
private theorem any_perm (q : b.Perm b') (f : Row n T → Bool) : b.any f = b'.any f := by
  apply Bool.eq_iff_iff.mpr
  simp [List.any_eq_true, q.mem_iff]

theorem Binary.perm (op : Binary n T) (p : a.Perm a') (q : b.Perm b') :
    (op.eval a b).Perm (op.eval a' b') := by
  cases op with
  | join _ => exact join_perm p q
  | union => exact p.append q
  | minus =>
    unfold eval Sparql.minus
    simp only [any_perm q]
    exact p.filter _
  | semi _ =>
    unfold eval Sparql.semi
    simp only [any_perm q]
    exact p.filter _
  | optional pred =>
    simp only [eval, leftJoin]
    refine (p.flatMap_right _).trans (flatMap_perm _ _ _ fun x => ?_)
    have h := (join_perm (a := [x]) .rfl q).filter (accepts pred)
    unfold restrict
    rw [h.isEmpty_eq]
    split
    · exact .rfl
    · exact h

abbrev Layout (n : Nat) (T : Type) := Code (Row n T)
abbrev Witness (n : Nat) (T : Type) := Table (Row n T)

/-- Order-preserving nodes reuse the input ordering. A leading projection
    is emitted only for a prefix of the input layout. -/
def Unary.Check (u : Unary n T) (k : Layout n T) (a : Bag n T) (out : Witness n T) :=
  match u with
  | .filter p => Ordered k a ∧ FilterCheck k p a out
  | .project leading keep => ProjectCheck k leading keep a out
  | .distinct => Ordered k a ∧ Exact k blank out (adjacent none a)
  | .group g => g.Check a k out

def Binary.Check (op : Binary n T) (k : Layout n T) (a b : Bag n T) (out : Witness n T) :=
  match op with
  | .join false => CoreJoin k a b out
  | .join true => PairCheck b.length k blank (pairs a b) out
  | .union => Network.Compare k blank out (a ++ b)
  | .minus => Ordered k a ∧ MinusCheck k a b out
  | .semi neg => Ordered k a ∧ SemiCheck k neg a b out
  | .optional p => Network.Compare k blank out (optionalRows p a b)

variable {k : Layout n T} {out : Witness n T} {d : Dataset T} {plan : Plan n T}

theorem Unary.sound {u : Unary n T} (h : u.Check k a out) :
    Represents k blank out (u.eval a) := by
  cases u with
  | filter p => exact (filter_iff h.1).mp h.2
  | project leading keep =>
    apply (project_iff (leading := leading) (keep := keep) (a := a) _).mp h
    intro fast
    simp only [Check, fast, ProjectCheck, ↓reduceIte, exact_iff] at h
    exact h.2 ▸ h.1.order
  | distinct => exact (distinct_iff h.1).mp h.2
  | group g => exact (g.check_iff a).mp h

theorem Binary.sound {op : Binary n T} (h : op.Check k a b out) :
    Represents k blank out (op.eval a b) := by
  cases op with
  | join inverse =>
    cases inverse with
    | false => exact coreJoin_iff.mp h
    | true => exact closedJoin_iff.mp h
  | union => exact Network.sound h
  | minus => exact (minus_iff h.1).mp h.2
  | semi _ => exact (semi_iff h.1).mp h.2
  | optional _ => exact optional_iff.mp (recompute_iff.mpr (Network.sound h))

/-- The conditions needed for the converse. Input checks already establish
    order when a node preserves its schema. -/
def Unary.Ready (u : Unary n T) (k : Layout n T) (a : Bag n T) : Prop :=
  match u with
  | .filter _ | .distinct => Ordered k a
  | .project leading keep => leading → Ordered k (a.map (Sparql.project keep))
  | .group _ => True

def Binary.Ready (op : Binary n T) (k : Layout n T) (a b : Bag n T) (cap : Nat) : Prop :=
  match op with
  | .join _ => True
  | .union => Network.Sorts k blank cap (a ++ b)
  | .minus | .semi _ => Ordered k a
  | .optional p => Network.Sorts k blank cap (optionalRows p a b)

theorem Unary.check_iff {u : Unary n T} (ready : u.Ready k a) :
    u.Check k a out ↔ Represents k blank out (u.eval a) := by
  refine ⟨Unary.sound, fun h => ?_⟩
  cases u with
  | filter _ => exact ⟨ready,(filter_iff ready).mpr h⟩
  | project _ _ => exact (project_iff ready).mpr h
  | distinct => exact ⟨ready,(distinct_iff ready).mpr h⟩
  | group g => exact (g.check_iff a).mpr h

theorem Binary.check_iff {op : Binary n T} (ready : op.Ready k a b out.cap) :
    op.Check k a b out ↔ Represents k blank out (op.eval a b) := by
  refine ⟨Binary.sound, fun h => ?_⟩
  cases op with
  | join inverse =>
    cases inverse with
    | false => exact coreJoin_iff.mpr h
    | true => exact closedJoin_iff.mpr h
  | union => exact (Network.compare_iff ready).mpr (union_iff.mpr h)
  | minus => exact ⟨ready,(minus_iff ready).mpr h⟩
  | semi _ => exact ⟨ready,(semi_iff ready).mpr h⟩
  | optional _ => exact (Network.compare_iff ready).mpr (optional_iff.mpr h)

theorem graphScan_iff {pat : Pattern n T}
    (ready : Network.Sorts k blank out.cap ((hits d pat).foldl appendMatch [])) :
    Network.Compare k blank out ((hits d pat).foldl appendMatch []) ↔
      Represents k blank out (scan d pat) := by
  rw [Network.compare_iff ready]
  exact closedScan_iff

/-- Static input-width restrictions in ops_closed_group and ops_closed_join. -/
def Unary.capacity (u : Unary n T) (input : Witness n T) : Prop :=
  match u with
  | .group _ => input.cap ≤ 32
  | _ => True

def Binary.capacity (op : Binary n T) (l r : Witness n T) : Prop :=
  match op with
  | .join true => l.cap ≤ 32 ∧ r.cap ≤ 32
  | _ => True

/-- Child checks consume the very tables used by their parent. Each node
    has its own physical capacity and schema order. -/
inductive Pass (d : Dataset T) : Plan n T → Layout n T → Witness n T → Prop where
  | indexed {pat k t} (defaultGraph : pat.graph = none)
      (h : IndexedScan k blank (hits d pat) t) : Pass d (.scan true pat) k t
  | closed {pat k t} (h : Network.Compare k blank t ((hits d pat).foldl appendMatch [])) :
      Pass d (.scan false pat) k t
  | step {p u ki i k t} (child : Pass d p ki i) (size : u.capacity i)
      (h : u.Check k i.live t) :
      Pass d (.step u p) k t
  | fork {p q op kl l kr r k t} (left : Pass d p kl l) (right : Pass d q kr r)
      (size : op.capacity l r) (h : op.Check k l.live r.live t) : Pass d (.fork op p q) k t

theorem composition (h : Pass d plan k out) : Represents k blank out (plan.eval d) := by
  induction h with
  | indexed _ h => exact indexed_iff.mp h
  | closed h => exact closedScan_iff.mp (recompute_iff.mpr (Network.sound h))
  | @step _ u _ _ _ _ _ _ h ih =>
    have r := u.sound h
    exact ⟨r.1, r.2.trans (u.perm ih.2)⟩
  | @fork _ _ op _ _ _ _ _ _ _ _ _ h il ir =>
    have r := op.sound h
    exact ⟨r.1, r.2.trans (op.perm il.2 ir.2)⟩

theorem ask_composition {bit : Bool} (h : Pass d plan k out) (check : AskCheck k out bit) :
    out.live = sortBy k.key (plan.eval d) ∧ bit = ask (plan.eval d) := by
  have r := composition h
  exact ⟨(canonical.mp r).2, (ask_iff.mp check).2.trans (congrArg not r.2.isEmpty_eq)⟩

/-- Completeness is relative to the opened dataset, including its active
    masks. The signed universe is supplied independently of the tables. -/
def Complete (d : Dataset T) (signed : Quad T → Prop) :=
  ∀ q, some q ∈ d ↔ signed q

theorem absence {d : Dataset T} {signed : Quad T → Prop} (complete : Complete d signed)
    {pat : Pattern n T} {right : Witness n T} {x : Row n T} {indexed : Bool} {kr : Layout n T}
    (checked : Pass d (.scan indexed pat) kr right)
    (s : Ordered k a) (neg : SemiCheck k true a right.live out) :
    x ∈ out.live ↔ x ∈ a ∧
      ¬ ∃ q y, signed q ∧ solution pat q y ∧ compatible x y := by
  have r : Represents kr blank right (scan d pat) := composition checked
  rw [((semi_iff s).mp neg).2.mem_iff, semi, List.mem_filter]
  unfold Complete at complete
  simp [List.any_eq_false, r.2.mem_iff, scan_solutions, complete]
  grind

end Sparql

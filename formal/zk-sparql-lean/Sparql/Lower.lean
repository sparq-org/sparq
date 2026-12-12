import Sparql.Plan

namespace Sparql

/-- Nonempty basic patterns, natural joins and local filters. A GRAPH block
    supplies a single selector to every triple in its basic pattern. -/
abbrev Atom (n : Nat) (T : Type) := Triple (Slot n T)
inductive Body (n : Nat) (T : Type) where
  | bgp (graph : Option (Slot n T)) (first : Atom n T) (rest : List (Atom n T))
  | join (a b : Body n T)
  | filter (p : Predicate n T) (a : Body n T)

/-- Only a locally evaluable body can occupy the independent inner position. -/
inductive Query (n : Nat) (T : Type) where
  | body (b : Body n T)
  | minus (a b : Query n T)
  | notExists (left : Query n T) (inner : Body n T)

variable {n : Nat} {T : Type} [DecidableEq T]

/-- Compatibility with an outer mapping distributes over a successful merge. -/
theorem compatible_merge (z a b : Row n T) (ab : compatible a b) :
    compatible z (merge a b) = (compatible z a && compatible z b) := by
  apply Bool.eq_iff_iff.mpr
  simp only [compatible, decide_eq_true_eq, Bool.and_eq_true] at ab ⊢
  constructor
  · intro h
    constructor <;> intro i hi hj <;> specialize h i hi <;> specialize ab i <;>
      cases ha : a i <;> cases hb : b i <;> simp [merge, ha, hb] at * <;> grind
  · rintro ⟨l,r⟩ i hi hj
    cases ha : a i with
    | none => simp [merge, ha] at hj ⊢; exact r i hi hj
    | some v => simpa [merge, ha] using l i hi (by simp [ha])

/-- Constraining both leaves with a substitution preserves exactly the
    compatible solutions of the unconstrained join, including duplicates. -/
theorem join_under (z : Row n T) (a b : Bag n T) :
    join (a.filter (compatible z)) (b.filter (compatible z)) =
      (join a b).filter (compatible z) := by
  have one (x : Row n T) :
      join (List.filter (compatible z) [x]) (b.filter (compatible z)) =
        (join [x] b).filter (compatible z) := by
    induction b with
    | nil => cases h : compatible z x <;> simp [join, pairs, h]
    | cons y ys ih =>
      have law := compatible_merge z x y
      cases hx : compatible z x <;> cases hy : compatible z y <;> cases h : compatible x y <;>
        simp [hx, hy, h] at law <;>
        simp [join, pairs, hx, hy, h, List.filter_cons, -List.filter_eq_nil_iff, -List.filterMap_eq_nil_iff] at ih ⊢ <;> grind
  have step (x : Row n T) (xs : Bag n T) (ys : Bag n T) :
      join (x :: xs) ys = join [x] ys ++ join xs ys := by simp [join, pairs]
  induction a with
  | nil => simp [join, pairs]
  | cons x xs ih =>
    rw [step, List.filter_append, ← one, ← ih]
    cases hx : compatible z x
    · simp [hx, show ∀ l : Bag n T, join [] l = [] by intro l; rfl]
    · simp only [List.filter_cons, hx, if_true, List.filter_nil]; exact step _ _ _

namespace Body

/-- A named selector participates as a fourth slot. Constants restrict the
    graph, variables also restrict every subsequent join to the same name. -/
def interpret (leaf : Pattern n T → Bag n T) : Body n T → Bag n T
  | .bgp g first rest =>
    rest.foldl (fun acc t => Sparql.join acc (leaf ⟨t,g⟩)) (leaf ⟨first,g⟩)
  | .join a b => Sparql.join (interpret leaf a) (interpret leaf b)
  | .filter p a => restrict p (interpret leaf a)

def eval (d : Dataset T) := interpret (n := n) (scan d)

/-- Source evaluation with an outer solution restricts each triple match.
    Inner filters read only local bindings. -/
def under (d : Dataset T) (z : Row n T) :=
  interpret (fun p => (scan d p).filter (compatible z))

theorem independent (d : Dataset T) (z : Row n T) (body : Body n T) :
    body.under d z = (body.eval d).filter (compatible z) := by
  unfold under eval
  induction body with
  | bgp g first rest =>
    simp only [interpret]
    generalize scan d (⟨first,g⟩ : Pattern n T) = xs
    induction rest generalizing xs with
    | nil => rfl
    | cons t ts ih =>
      rw [List.foldl_cons, List.foldl_cons, join_under, ih]
  | join a b il ir => rw [interpret, interpret, il, ir, join_under]
  | filter p a ih =>
    rw [interpret, interpret, ih]
    simp [restrict, List.filter_filter, Bool.and_comm]

/-- Join selection is immaterial to evaluation. The compiler can choose
    the inverse-map variant separately at each node after sizing. -/
abbrev Choose (n : Nat) (T : Type) := Plan n T → Plan n T → Bool

def combine (choose : Choose n T) (a b : Plan n T) :=
  Plan.fork (.join (choose a b)) a b

def lower (choose : Choose n T) : Body n T → Plan n T
  | .bgp g first rest =>
    let node := fun t => Plan.scan g.isNone (⟨t,g⟩ : Pattern n T)
    rest.foldl (fun acc t => combine choose acc (node t)) (node first)
  | .join a b => combine choose (lower choose a) (lower choose b)
  | .filter p a => .step (.filter p) (lower choose a)

theorem lowering (choose : Choose n T) (d : Dataset T) (body : Body n T) :
    (body.lower choose).eval d = body.eval d := by
  unfold eval
  induction body with
  | bgp g first rest =>
    simp only [lower, interpret]
    have chain (acc : Plan n T) :
        Plan.eval d (rest.foldl (fun a t => combine choose a (.scan g.isNone ⟨t,g⟩)) acc) =
        rest.foldl (fun a t => Sparql.join a (scan d ⟨t,g⟩)) (acc.eval d) := by
      induction rest generalizing acc with
      | nil => rfl
      | cons t ts ih => rw [List.foldl_cons, List.foldl_cons, ih]; rfl
    exact chain _
  | join a b il ir => simp [lower, combine, Plan.eval, Binary.eval, interpret, il, ir]
  | filter p a ih => simp [lower, Plan.eval, Unary.eval, interpret, ih]

end Body

/-- Every passing merge already extends its originating left row. Joining
    back to just that occurrence preserves every copy, including duplicates. -/
private theorem rejoin_extensions (p : Predicate n T) (x : Row n T) (b : Bag n T) :
    join [x] (restrict p (join [x] b)) = restrict p (join [x] b) := by
  have again (y : Row n T) : merge x (merge x y) = merge x y := by
    funext i
    cases h : x i <;> simp [merge, h]
  have self : compatible x x := by simp [compatible]
  induction b with
  | nil => rfl
  | cons y ys ih =>
    have law := compatible_merge x x y
    cases h : compatible x y <;> cases g : accepts p (merge x y) <;>
      simp [join, pairs, restrict, h, g, law, self, again] at ih ⊢ <;> exact ih

/-- The compiler filters the compatible merges for each left occurrence,
    applies an unconditional OPTIONAL for fallback and unions the branches.
    The predicate may include errors and correlated existence tests. -/
theorem optional_filter (p : Predicate n T) (a b : Bag n T) :
    (a.flatMap fun x =>
      leftJoin (fun _ => some true) [x] (restrict p (join [x] b))) = leftJoin p a b := by
  have allRows (xs : Bag n T) : restrict (fun _ => some true) xs = xs := by
    simp [restrict, accepts]
  simp only [leftJoin, List.flatMap_cons, List.flatMap_nil, List.append_nil,
    allRows, rejoin_extensions]

/-- For a local body the selection can use one compatible-row test, with
    either polarity, on each merged mapping. -/
theorem optional_exists (d : Dataset T) (body : Body n T) (neg : Bool) (a b : Bag n T) :
    (a.flatMap fun x =>
      leftJoin (fun _ => some true) [x] (semi neg (join [x] b) (body.eval d))) =
    leftJoin (fun r => some (ask (body.under d r) != neg)) a b := by
  rw [← optional_filter]
  have hit (r : Row n T) : ask (body.under d r) = (body.eval d).any (compatible r) := by
    apply Bool.eq_iff_iff.mpr
    simp [Body.independent, ask, List.filter_eq_nil_iff, List.any_eq_true]
  have truth (v : Bool) : (some v == some true) = v := by cases v <;> rfl
  unfold semi restrict accepts
  simp only [hit, truth]

namespace Query
def eval (d : Dataset T) : Query n T → Bag n T
  | .body b => b.eval d
  | .minus a b => Sparql.minus (eval d a) (eval d b)
  | .notExists a b => (eval d a).filter fun x => (b.under d x).isEmpty

def lower (choose : Body.Choose n T) : Query n T → Plan n T
  | .body b => b.lower choose
  | .minus a b => .fork .minus (lower choose a) (lower choose b)
  | .notExists a b => .fork (.semi true) (lower choose a) (b.lower choose)

theorem lowering (choose : Body.Choose n T) (d : Dataset T) (q : Query n T) :
    (q.lower choose).eval d = q.eval d := by
  induction q with
  | body b => exact b.lowering choose d
  | minus a b il ir => simp [eval, lower, Plan.eval, Binary.eval, il, ir]
  | notExists a b ih =>
    simp only [eval, lower, Plan.eval, Binary.eval, ih, Body.lowering, semi, Body.independent]
    congr 1
    funext x
    apply Bool.eq_iff_iff.mpr
    simp [List.filter_eq_nil_iff, List.any_eq_false]

theorem lower_ask (choose : Body.Choose n T) (d : Dataset T) (q : Query n T) :
    ask ((q.lower choose).eval d) = ask (q.eval d) := by rw [lowering]

theorem checked_answer {choose : Body.Choose n T} {d : Dataset T} {q : Query n T}
    {k : Layout n T} {out : Witness n T} {bit : Bool}
    (nodes : Pass d (q.lower choose) k out) (answer : AskCheck k out bit) :
    out.live = sortBy k.key (q.eval d) ∧ bit = ask (q.eval d) := by
  simpa only [lowering] using ask_composition nodes answer

end Query
end Sparql

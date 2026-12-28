import Crdt.System

/-! The clock and cloud representation of `CRDT-CTX-1`.

Finite maps and sets are lists compared up to permutation. The pass over the
cloud is the one that needs its dots in counter order for each replica. -/

namespace Crdt

/-- Duplicate-free lists with the same members are permutations of each other. -/
theorem perm_of_nodup {α : Type} [DecidableEq α] {a b : List α} (ha : a.Nodup) (hb : b.Nodup)
    (h : ∀ x, x ∈ a ↔ x ∈ b) : a.Perm b := by
  induction a generalizing b with
  | nil => rw [List.eq_nil_iff_forall_not_mem.2 fun x m => nomatch (h x).2 m]
  | cons x a ih =>
    have ⟨n, ha⟩ := List.nodup_cons.1 ha
    refine .trans (.cons x (ih ha (hb.erase x) fun y => ?_))
      (List.perm_cons_erase ((h x).1 (.head _))).symm
    have := h y
    rw [List.Nodup.mem_erase_iff hb]
    grind

theorem insert_nodup {α : Type} [DecidableEq α] {l : List α} (h : l.Nodup) (x : α) :
    (l.insert x).Nodup := by
  unfold List.insert
  split
  · exact h
  · exact List.nodup_cons.2 ⟨by simp_all, h⟩

variable {R : Type} [DecidableEq R]

abbrev Clock (R : Type) := List (R × Nat)

namespace Clock

/-- A missing entry reads as zero. -/
def get : Clock R → R → Nat
  | [], _ => 0
  | (r', n) :: c, r => if r = r' then n else get c r

def put (c : Clock R) (r : R) (n : Nat) : Clock R := (r, n) :: c.filter (·.1 ≠ r)

/-- A finite map without zero entries. -/
def Valid (c : Clock R) : Prop := (c.map (·.1)).Nodup ∧ ∀ e ∈ c, e.2 ≠ 0

omit [DecidableEq R] in
theorem nil_valid : Valid ([] : Clock R) := ⟨.nil, by simp⟩

theorem get_filter (c : Clock R) (r r' : R) :
    get (c.filter (·.1 ≠ r)) r' = if r' = r then 0 else get c r' := by
  induction c with
  | nil => simp [get]
  | cons e c ih => grind [get]

theorem get_put (c : Clock R) (r r' : R) (n : Nat) :
    get (c.put r n) r' = if r' = r then n else get c r' := by
  simp only [put, get, get_filter]
  grind

theorem put_valid {c : Clock R} (h : c.Valid) (r : R) {n : Nat} (p : n ≠ 0) :
    (c.put r n).Valid := by
  constructor
  · simp only [put, List.map_cons, List.nodup_cons]
    refine ⟨by simp, ?_⟩
    exact h.1.sublist ((List.filter_sublist).map _)
  · intro e m
    rcases List.mem_cons.1 m with rfl | m
    · exact p
    · exact h.2 e (List.mem_filter.1 m).1

theorem get_absent {c : Clock R} {r : R} (h : r ∉ c.map (·.1)) : get c r = 0 := by
  induction c with
  | nil => rfl
  | cons e c ih => grind [get]

theorem mem_iff {c : Clock R} (h : c.Valid) (r : R) (n : Nat) :
    (r, n) ∈ c ↔ get c r = n ∧ n ≠ 0 := by
  obtain ⟨nd, nz⟩ := h
  induction c with
  | nil => simp [get]; omega
  | cons e c ih =>
    have ih := ih (List.nodup_cons.1 nd).2 fun e m => nz e (.tail _ m)
    have ne := (List.nodup_cons.1 nd).1
    have := nz e (.head _)
    have := get_absent ne
    have : (r, n) ∈ c → r ∈ c.map (·.1) := fun m => List.mem_map.2 ⟨_, m, rfl⟩
    grind [get]

/-- The pointwise maximum, entry by entry. -/
def max (a b : Clock R) : Clock R :=
  b.foldl (fun c e => if get c e.1 < e.2 then c.put e.1 e.2 else c) a

theorem max_spec {a b : Clock R} (ha : a.Valid) (hb : b.Valid) :
    (a.max b).Valid ∧ ∀ r, get (a.max b) r = Nat.max (get a r) (get b r) := by
  obtain ⟨nd, nz⟩ := hb
  induction b generalizing a with
  | nil => simp [max, get, ha]
  | cons e b ih =>
    have ne := get_absent (List.nodup_cons.1 nd).1
    have p := nz e (.head _)
    have v : (if get a e.1 < e.2 then a.put e.1 e.2 else a).Valid := by
      split
      · exact put_valid ha _ p
      · exact ha
    have step := ih v (List.nodup_cons.1 nd).2 fun e m => nz e (.tail _ m)
    refine ⟨step.1, fun r => (step.2 r).trans ?_⟩
    have := get_put a e.1 r e.2
    simp only [get, Nat.max_def]
    grind

end Clock

structure Ctx (R : Type) where
  clock : Clock R
  cloud : List (Dot R)
deriving DecidableEq

namespace Ctx

/-- Membership in the denoted set, not merely in the cloud. -/
def contains (c : Ctx R) (d : Dot R) : Bool :=
  d.counter ≤ c.clock.get d.replica || c.cloud.contains d

/-- The set of dots that a context stands for. -/
def denote (c : Ctx R) (d : Dot R) : Prop :=
  (∃ n, (d.replica, n) ∈ c.clock ∧ d.counter ≤ n) ∨ d ∈ c.cloud

theorem contains_iff {c : Ctx R} (h : c.clock.Valid) (d : Dot R) :
    c.contains d = true ↔ c.denote d := by
  have := d.pos
  simp only [contains, denote, Bool.or_eq_true, decide_eq_true_eq, List.contains_iff_mem,
    Clock.mem_iff h]
  refine or_congr ⟨fun l => ⟨_, ⟨rfl, by omega⟩, l⟩, ?_⟩ Iff.rfl
  rintro ⟨_, ⟨rfl, _⟩, l⟩
  exact l

/-- One step of normalisation: drop a covered dot, advance the clock over the
    next one, or keep a dot that lies beyond a gap. -/
def absorb (c : Ctx R) (d : Dot R) : Ctx R :=
  if d.counter ≤ c.clock.get d.replica then c
  else if d.counter = c.clock.get d.replica + 1 then ⟨c.clock.put d.replica d.counter, c.cloud⟩
  else ⟨c.clock, c.cloud.insert d⟩

/-- Each replica's dots occur in counter order. -/
def Ordered (l : List (Dot R)) : Prop :=
  l.Pairwise fun d e => d.replica = e.replica → d.counter ≤ e.counter

/-- Contexts of a finite map and a duplicate-free cloud, with no covered or
    adjacent cloud dot. -/
structure Normal (c : Ctx R) : Prop where
  clock : c.clock.Valid
  nodup : c.cloud.Nodup
  gap : ∀ d ∈ c.cloud, c.clock.get d.replica + 1 < d.counter

theorem absorb_contains (c : Ctx R) (d e : Dot R) :
    (c.absorb d).contains e = true ↔ c.contains e = true ∨ e = d := by
  have := @Dot.ext R e d
  have := Clock.get_put c.clock d.replica e.replica d.counter
  simp only [absorb, contains]
  split
  · simp; grind
  · split
    · simp; grind
    · simp; grind

theorem fold_contains (l : List (Dot R)) (c : Ctx R) (e : Dot R) :
    (l.foldl absorb c).contains e = true ↔ c.contains e = true ∨ e ∈ l := by
  induction l generalizing c with
  | nil => simp
  | cons d l ih => simp [ih, absorb_contains, or_assoc]

theorem fold_normal {l : List (Dot R)} (o : Ordered l) {c : Ctx R} (h : c.Normal)
    (k : ∀ d ∈ c.cloud, ∀ e ∈ l, d.replica = e.replica → d.counter ≤ e.counter) :
    (l.foldl absorb c).Normal := by
  induction l generalizing c with
  | nil => exact h
  | cons d l ih =>
    have ⟨o', o⟩ := List.pairwise_cons.1 o
    have p := d.pos
    refine ih o ?_ ?_
    · unfold absorb
      split
      · exact h
      · split
        · refine ⟨Clock.put_valid h.clock _ (by omega), h.nodup, fun e m => ?_⟩
          have := h.gap e m
          have := k e m d (.head _)
          simp only [Clock.get_put]
          grind
        · refine ⟨h.clock, insert_nodup h.nodup d, fun e m => ?_⟩
          rcases List.mem_insert_iff.1 m with rfl | m
          · simp only; omega
          · exact h.gap e m
    · intro x m e m'
      unfold absorb at m
      split at m
      · exact k x m e (.tail _ m')
      · split at m
        · exact k x m e (.tail _ m')
        · rcases List.mem_insert_iff.1 m with rfl | m
          · exact o' e m'
          · exact k x m e (.tail _ m')

/-- Stable insertion by counter. Any other order that is `Ordered` serves. -/
def place (d : Dot R) : List (Dot R) → List (Dot R)
  | [] => [d]
  | e :: l => if d.counter ≤ e.counter then d :: e :: l else e :: place d l

def sort (l : List (Dot R)) : List (Dot R) := l.foldr place []

omit [DecidableEq R] in
theorem mem_place (d e : Dot R) (l : List (Dot R)) : e ∈ place d l ↔ e = d ∨ e ∈ l := by
  induction l with
  | nil => simp [place]
  | cons x l ih => simp only [place]; split <;> simp [ih, or_left_comm]

omit [DecidableEq R] in
theorem mem_sort (e : Dot R) (l : List (Dot R)) : e ∈ sort l ↔ e ∈ l := by
  induction l with
  | nil => simp [sort]
  | cons x l ih => simp only [sort, List.foldr_cons, mem_place] at *; simp [ih]

omit [DecidableEq R] in
theorem sort_ordered (l : List (Dot R)) : Ordered (sort l) := by
  suffices h : (sort l).Pairwise fun d e => d.counter ≤ e.counter from
    List.Pairwise.imp (fun l => fun _ => l) h
  induction l with
  | nil => exact .nil
  | cons d l ih =>
    show (place d (sort l)).Pairwise _
    generalize sort l = l at ih
    induction l with
    | nil => simp [place]
    | cons e l ih' =>
      have ⟨a, b⟩ := List.pairwise_cons.1 ih
      simp only [place]
      split
      · refine .cons (fun x m => ?_) ih
        rcases List.mem_cons.1 m with rfl | m
        · assumption
        · exact Nat.le_trans ‹_› (a x m)
      · refine .cons (fun x m => ?_) (ih' b)
        rcases (mem_place ..).1 m with rfl | m
        · omega
        · exact a x m

/-- One pass over the cloud in the order `l`. -/
def pass (clock : Clock R) (l : List (Dot R)) : Ctx R := l.foldl absorb ⟨clock, []⟩

/-- Normalisation: a single ordered pass. -/
def normalise (c : Ctx R) : Ctx R := pass c.clock (sort c.cloud)

/-- A single pass in any suitable order reaches normal form. -/
theorem pass_normal {clock : Clock R} (h : clock.Valid) {l : List (Dot R)} (o : Ordered l) :
    (pass clock l).Normal :=
  fold_normal o ⟨h, .nil, by simp⟩ (by simp)

theorem normalise_normal {c : Ctx R} (h : c.clock.Valid) : c.normalise.Normal :=
  pass_normal h (sort_ordered _)

/-- Normalisation preserves the denoted set. -/
theorem normalise_contains (c : Ctx R) (d : Dot R) :
    c.normalise.contains d = true ↔ c.contains d = true := by
  rw [normalise, pass, fold_contains]
  simp [mem_sort, contains]

theorem normalise_denote {c : Ctx R} (h : c.clock.Valid) (d : Dot R) :
    c.normalise.denote d ↔ c.denote d := by
  rw [← contains_iff h, ← contains_iff (normalise_normal h).clock, normalise_contains]

/-- The same finite map and the same finite set. -/
def Same (a b : Ctx R) : Prop := a.clock.Perm b.clock ∧ a.cloud.Perm b.cloud

/-- Equal denotations have one normal form. This also covers any other way of
    normalising, such as repeating the single step until it no longer applies. -/
theorem normal_unique {a b : Ctx R} (ha : a.Normal) (hb : b.Normal)
    (h : ∀ d, a.denote d ↔ b.denote d) : Same a b := by
  have h d : a.contains d = true ↔ b.contains d = true := by
    rw [contains_iff ha.clock, contains_iff hb.clock, h]
  have top {a b : Ctx R} (hb : b.Normal) (h : ∀ d, a.contains d = true → b.contains d = true)
      (r : R) : a.clock.get r ≤ b.clock.get r := by
    refine Nat.le_of_not_lt fun lt => ?_
    have := h ⟨r, b.clock.get r + 1, by omega⟩ (by simp [contains]; omega)
    simp only [contains, Bool.or_eq_true, decide_eq_true_eq, List.contains_iff_mem] at this
    rcases this with l | m
    · omega
    · exact Nat.lt_irrefl _ (hb.gap _ m)
  have eq r : a.clock.get r = b.clock.get r :=
    Nat.le_antisymm (top hb (fun d => (h d).1) r) (top ha (fun d => (h d).2) r)
  constructor
  · have pairs {c : Clock R} (v : (c.map (·.1)).Nodup) : c.Nodup :=
      (List.pairwise_map.1 v).imp fun n e => n (congrArg _ e)
    refine perm_of_nodup (pairs ha.clock.1) (pairs hb.clock.1) fun ⟨r, n⟩ => ?_
    rw [Clock.mem_iff ha.clock, Clock.mem_iff hb.clock, eq]
  · refine perm_of_nodup ha.nodup hb.nodup fun d => ?_
    have := h d
    have e := eq d.replica
    have := ha.gap d
    have := hb.gap d
    simp only [contains, Bool.or_eq_true, decide_eq_true_eq, List.contains_iff_mem] at *
    constructor
    · intro m
      have := ha.gap d m
      grind
    · intro m
      have := hb.gap d m
      grind

/-- Context union: set union followed by normalisation. -/
def union (a b : Ctx R) : Ctx R := normalise ⟨a.clock.max b.clock, a.cloud ++ b.cloud⟩

theorem union_normal {a b : Ctx R} (ha : a.Normal) (hb : b.Normal) : (a.union b).Normal :=
  normalise_normal (Clock.max_spec ha.clock hb.clock).1

theorem union_contains {a b : Ctx R} (ha : a.Normal) (hb : b.Normal) (d : Dot R) :
    (a.union b).contains d = true ↔ a.contains d = true ∨ b.contains d = true := by
  have := (Clock.max_spec ha.clock hb.clock).2 d.replica
  simp only [union, normalise_contains]
  simp only [contains, Bool.or_eq_true, decide_eq_true_eq, List.contains_iff_mem,
    List.mem_append, this, Nat.max_def]
  grind

end Ctx
end Crdt

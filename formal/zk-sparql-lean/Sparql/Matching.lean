import Sparql.Algebra

namespace Sparql
variable {n : Nat} {T : Type}

/-- Declarative pattern semantics. A solution assigns precisely the variables
    needed to satisfy the constants and all occurrences of each variable. -/
def extendsRow (r a : Row n T) := ∀ i t, a i = some t → r i = some t

def agrees (r : Row n T) (slot : Slot n T) (t : T) : Prop :=
  match slot with
  | .const c => t = c
  | .var i => r i = some t

def satisfies (r : Row n T) (p : Pattern n T) (q : Quad T) :=
  agrees r p.s q.s ∧ agrees r p.p q.p ∧ agrees r p.o q.o ∧
    match p.graph with
    | none => q.inDefault = true
    | some g => agrees r g q.graph

def solution (p : Pattern n T) (q : Quad T) (r : Row n T) :=
  satisfies r p q ∧ ∀ r', satisfies r' p q → extendsRow r' r

private def covers (r : Row n T) (a : Option (Row n T)) :=
  ∃ x, a = some x ∧ extendsRow r x

variable [DecidableEq T]

private theorem covers_bind (r : Row n T) (a : Option (Row n T)) (s : Slot n T) (x : T) :
    covers r (a.bind fun row => bindSlot row s x) ↔ covers r a ∧ agrees r s x := by
  cases a with
  | none => simp [covers]
  | some row =>
    cases s with
    | const c =>
      by_cases e : x = c <;> simp [covers, agrees, bindSlot, e]
    | var i =>
      simp only [Option.bind_some, bindSlot, agrees, covers]
      split
      · next h =>
        simp only [Option.some.injEq, exists_eq_left']
        constructor
        · intro g
          have hi := g i x (by simp)
          refine ⟨?_,hi⟩
          intro j y e
          by_cases eq : j = i
          · subst j; grind
          · exact g j y (by simpa [eq])
        · rintro ⟨g,hi⟩ j y e
          by_cases eq : j = i
          · subst j; exact hi.trans (by simpa using e)
          · exact g j y (by simpa [eq] using e)
      · next h =>
        simp only [reduceCtorEq, Option.some.injEq, exists_eq_left', false_and,
          exists_const, false_iff, not_and]
        intro g hi
        cases e : row i with
        | none => exact h (.inl e)
        | some y => exact h (.inr (e.trans ((g _ _ e).symm.trans hi)))

private theorem covers_match (r : Row n T) (p : Pattern n T) (q : Quad T) :
    covers r (matchQuad p q) ↔ satisfies r p q := by
  let a := (some blank : Option (Row n T)).bind fun x => bindSlot x p.s q.s
  let b := a.bind fun x => bindSlot x p.p q.p
  let c := b.bind fun x => bindSlot x p.o q.o
  have base : covers r c ↔ agrees r p.s q.s ∧ agrees r p.p q.p ∧ agrees r p.o q.o := by
    rw [covers_bind r b, covers_bind r a, covers_bind r (some blank)]
    simp [covers, extendsRow, blank, and_assoc]
  have run : matchQuad p q =
      match p.graph with
      | none => if q.inDefault then c else none
      | some g => c.bind fun x => bindSlot x g q.graph := by
    simp only [c, b, a, matchQuad, Option.bind_some, Option.bind_assoc]
    cases p.graph <;> cases q.inDefault <;> simp
  rw [run, satisfies]
  cases p.graph with
  | some g => simp [covers_bind, base, and_assoc]
  | none =>
    cases q.inDefault with
    | false => simp [covers]
    | true => simp [base]

theorem match_iff {r : Row n T} {p : Pattern n T} {q : Quad T} :
    matchQuad p q = some r ↔ solution p q r := by
  constructor
  · intro h
    refine ⟨(covers_match ..).mp ⟨r,h,fun _ _ => id⟩, ?_⟩
    intro y hy
    simpa [covers, h] using (covers_match ..).mpr hy
  · rintro ⟨h,least⟩
    obtain ⟨x,e,hx⟩ := (covers_match ..).mpr h
    have hr := least x ((covers_match ..).mp ⟨x,e,fun _ _ => id⟩)
    rw [e]
    congr 1
    funext i
    cases a : x i with
    | some t => exact (hx i t a).symm
    | none =>
      cases b : r i with
      | none => rfl
      | some t => exact a.symm.trans (hr i t b)

theorem scan_solutions {d : Dataset T} {r : Row n T} {p : Pattern n T} :
    r ∈ scan d p ↔ ∃ q, some q ∈ d ∧ solution p q r := by
  simp only [scan_mem, match_iff]

end Sparql

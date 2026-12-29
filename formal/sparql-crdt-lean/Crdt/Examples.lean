import Crdt.Store

/-! Concrete runs. They evaluate the finite representation and show that the
hypotheses of the general theorems can be met together. -/

namespace Crdt.Examples

def dot (r n : Nat) (h : 0 < n := by decide) : Dot Nat := ⟨r, n, h⟩

/-- Quads are numbers here. Replica 0 adds 7 and replica 1 removes what it saw,
    while replica 0 adds 7 again, replacing its first dot, and replica 2 adds 8. -/
def first := Rep.ofEnvelope [(7, dot 0 1)] []
def removal := Rep.ofEnvelope [] [(7, first.dots 7)]
def again := Rep.ofEnvelope [(7, dot 0 2)] [(7, first.dots 7)]
def other := Rep.ofEnvelope [(8, dot 2 1)] []

def run (ds : List (Rep Nat Nat)) := ds.foldl Rep.join Rep.empty

/-- An observed addition disappears, whichever envelope arrives first. -/
example : (run [first, removal]).visible = [] ∧ (run [removal, first]).visible = [] := by decide

/-- The concurrent addition wins under reordering, duplication and state joins. -/
example : ∀ s ∈ [run [first, removal, again, other], run [other, again, removal, first],
      run [removal, removal, first, other, again, first],
      (run [again, removal]).join ((run [other, first]).join (run [first, again]))],
    s.dots 7 = [dot 0 2] ∧ s.dots 8 = [dot 2 1] ∧ s.visible.Perm [7, 8] ∧
      s.ctx.clock.Perm [(0, 2), (2, 1)] ∧ s.ctx.cloud = [] := by decide

open Merge in
/-- The general theorem applies to such histories. -/
example : Rep.Same (run [first, removal, again])
    ((join (delta again) (join (delta first) (join (delta removal) (delta first)))).fold
      Rep.empty Rep.join) := by
  rw [run, ← fold_ofList]
  refine Rep.convergence (fun s m => ?_) fun s => by simp [has_ofList, Has]; grind
  have : s = first ∨ s = removal ∨ s = again := by simpa [has_ofList] using m
  rcases this with rfl | rfl | rfl <;> exact Rep.ofEnvelope_canonical ..

/-- Deleting and inserting one quad leaves it visible with the new dot. -/
example : ((run [first]).join (Rep.ofEnvelope [(7, dot 1 1)] [(7, first.dots 7)])).dots 7 =
    [dot 1 1] := by decide

/-- Replica 1 receives the second addition alone, removes the quad and only then
    receives the first addition. -/
def late (second : Rep Nat Nat) :=
  run [second, Rep.ofEnvelope [] [(7, (run [second]).dots 7)], first]

/-- The replaced dot is already suppressed when it arrives. If the second
    addition did not list the dot that it replaces, the quad would come back. -/
example : (late again).visible = [] ∧
    (late (Rep.ofEnvelope [(7, dot 0 2)] [])).visible = [7] := by decide

/-- `basis` is not a removal context: joining it would delete quad 8, which the
    operation did not name. -/
example : let s := run [first, other]
    (s.join (Rep.ofEnvelope [(9, dot 1 1)] [])).visible.Perm [7, 8, 9] ∧
    (s.join ⟨[(9, [dot 1 1])], s.ctx.union ⟨[(1, 1)], []⟩⟩).visible = [9] := by decide

/-- The join drops a dot that is used for two quads. -/
example : (run [first, Rep.ofEnvelope [(8, dot 0 1)] []]).visible = [] := by decide

/-- A gap stays in the cloud until the missing dots arrive. -/
example : let a : Ctx Nat := ⟨[(0, 1)], [dot 0 4, dot 0 3]⟩
    a.normalise.clock = [(0, 1)] ∧ a.normalise.cloud.Perm [dot 0 3, dot 0 4] ∧
    a.normalise.contains (dot 0 2) = false ∧
    a.union ⟨[], [dot 0 2]⟩ = ⟨[(0, 4)], []⟩ := by decide

/-- One pass does need the counter order. -/
example : ¬(Ctx.pass [] [dot 0 2, dot 0 1]).cloud = [] := by decide

/-- Well-formedness is needed for uniqueness: two live dots that no context
    covers survive together. -/
example : ∃ a b : State Nat Unit, a.Unique ∧ b.Unique ∧ ¬(a.join b).Unique :=
  ⟨⟨fun q _ => q = 0, fun _ => False⟩, ⟨fun q _ => q = 1, fun _ => False⟩,
    fun _ _ _ h h' => h.trans h'.symm, fun _ _ _ h h' => h.trans h'.symm,
    fun u => absurd (u 0 1 () (by simp [State.join]) (by simp [State.join])) (by decide)⟩

open Sys in
/-- A reachable run in which replica `true` removes 7 while `false` adds it
    again. Both end with every delta and with 7 visible. -/
example : ∃ s : Sys Nat Bool, Reachable s ∧ (∀ r x, s.made x → s.seen r x) ∧
    s.state false = s.state true ∧ ∀ r, (s.state r).visible 7 := by
  let s₁ := (init : Sys Nat Bool).operate false State.bot (fun _ => False) [7]
  let x₁ := (init : Sys Nat Bool).delta false State.bot (fun _ => False) [7]
  let s₂ := s₁.merge true x₁ (· = x₁)
  let x₃ := s₂.delta true (s₂.state true) (· = 7) []
  let s₃ := s₂.operate true (s₂.state true) (· = 7) []
  let x₄ := s₃.delta false (s₃.state false) (fun _ => False) [7]
  let s₄ := s₃.operate false (s₃.state false) (fun _ => False) [7]
  let s₅ := s₄.merge false x₃ (· = x₃)
  let s₆ := s₅.merge true x₄ (· = x₄)
  have r₁ : Reachable s₁ := .step .init (.operate _ _ (.inl rfl) _ _)
  have r₂ : Reachable s₂ := .step r₁ (.receive _ _ (.inr ⟨rfl, rfl⟩))
  have r₃ : Reachable s₃ := .step r₂ (.operate _ _ (.inl rfl) _ _)
  have r₄ : Reachable s₄ := .step r₃ (.operate _ _ (.inl rfl) _ _)
  have r₅ : Reachable s₅ := .step r₄ (.receive _ _ (.inl (.inr ⟨rfl, rfl⟩)))
  have r₆ : Reachable s₆ := .step r₅ (.receive _ _ (.inr ⟨rfl, rfl⟩))
  have all : ∀ r x, s₆.made x → s₆.seen r x := by
    rintro r x (((h | h) | h) | h)
    · exact h.elim
    all_goals
      cases r <;> simp [s₆, s₅, s₄, s₃, s₂, s₁, merge, operate, post, skip, x₁, x₃, x₄, h]
  have eq := r₆.quiescent all false true
  have vis : (s₆.state false).visible 7 := by
    refine (r₆.visible_iff false 7).2 ⟨⟨false, 2, by decide⟩, ⟨x₄, ?_, 0, rfl, rfl, ?_⟩, ?_⟩
    · exact all false x₄ (.inr rfl)
    · simp [s₃, s₂, s₁, operate, merge, post, skip, init]
    · rintro x m ⟨c, n⟩
      rcases (r₆.inv.state false).1 x m with ((h | h) | h) | h
      · exact h
      · subst h
        rcases c with ⟨q, l⟩ | ⟨q, _, l⟩
        · exact n q l
        · exact l
      · subst h
        rcases c with ⟨q, i, e, _⟩ | ⟨q, _, l⟩
        · simp at e
        · refine (r₂.next_unused false rfl ?_).1 true (r₂.wf true q _ l)
          simp [s₂, s₁, operate, merge, post, skip, init]
      · subst h
        rcases c with ⟨q, l⟩ | ⟨q, _, l⟩
        · exact n q l
        · refine (r₃.next_unused false rfl ?_).1 false (r₃.wf false q _ l)
          simp [s₃, s₂, s₁, operate, merge, post, skip, init]
  exact ⟨s₆, r₆, all, eq, fun | false => vis | true => eq ▸ vis⟩

open Sys in
/-- Replica `true` receives an addition of 7, skips three counters and commits a
    removal of 7 that it had evaluated against its earlier, empty state. The
    addition is concurrent with that removal, so 7 stays visible. -/
example : ∃ s : Sys Nat Bool, Reachable s ∧ s.count true = 3 ∧ (s.state true).visible 7 := by
  let s₁ := (init : Sys Nat Bool).post State.bot fun _ => False
  let s₂ := s₁.operate false State.bot (fun _ => False) [7]
  let x₂ := s₁.delta false State.bot (fun _ => False) [7]
  let s₃ := s₂.merge true x₂ (· = x₂)
  let s₄ := s₃.skip true 3
  have r₁ : Reachable s₁ := .step .init (.snapshot _ true)
  have r₂ : Reachable s₂ := .step r₁ (.operate _ _ (.inl rfl) _ _)
  have r₃ : Reachable s₃ := .step r₂ (.receive _ _ (.inr ⟨rfl, rfl⟩))
  have r₄ : Reachable s₄ := .step r₃ (.skip ..)
  have b : s₄.Basis true State.bot := .inr ⟨_, .inl (.inr ⟨rfl, rfl⟩)⟩
  refine ⟨_, .step r₄ (.operate _ _ b (· = 7) []), rfl, ⟨false, 1, by decide⟩, ?_⟩
  refine (r₄.operate_live b _ _ _ _).2 (.inl ⟨?_, fun h => h.2⟩)
  exact .inr (.inr ⟨⟨0, rfl, rfl, rfl⟩, id⟩)

end Crdt.Examples

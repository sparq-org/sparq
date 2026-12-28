import Crdt.Examples
import Lean

#print axioms Crdt.State.join_unique
#print axioms Crdt.State.collision
#print axioms Crdt.State.join_comm
#print axioms Crdt.State.join_assoc
#print axioms Crdt.State.join_idem
#print axioms Crdt.State.le_antisymm
#print axioms Crdt.State.join_le_iff
#print axioms Crdt.update_eq_sup
#print axioms Crdt.visible_update
#print axioms Crdt.update_plain
#print axioms Crdt.insert_replaces
#print axioms Crdt.update_replace
#print axioms Crdt.add_wins
#print axioms Crdt.observed_remove
#print axioms Crdt.removals
#print axioms Crdt.add_keeps
#print axioms Crdt.observed_remove_causal
#print axioms Crdt.convergence
#print axioms Crdt.convergence_seq
#print axioms Crdt.convergence_visible
#print axioms Crdt.Sys.Reachable.agree
#print axioms Crdt.Sys.Reachable.next_unused
#print axioms Crdt.Sys.Reachable.operate_live
#print axioms Crdt.Sys.Reachable.wire_checks
#print axioms Crdt.Sys.Reachable.converged
#print axioms Crdt.Sys.Reachable.quiescent
#print axioms Crdt.Sys.Reachable.visible_iff
#print axioms Crdt.Ctx.normalise_denote
#print axioms Crdt.Ctx.contains_iff
#print axioms Crdt.Ctx.normal_unique
#print axioms Crdt.Rep.denote_join
#print axioms Crdt.Rep.join_canonical
#print axioms Crdt.Rep.join_unique
#print axioms Crdt.Rep.canonical_unique
#print axioms Crdt.Rep.fold_refines
#print axioms Crdt.Rep.convergence
#print axioms Crdt.Rep.envelope_update

/-! The build fails if any declaration in the modules of this project, private
or not, uses another axiom. An `example` leaves no declaration to check. -/
open Lean in
run_cmd
  let env ← getEnv
  for (n, _) in env.constants.toList do
    let m := (env.getModuleIdxFor? n).elim env.mainModule (env.header.moduleNames[·.toNat]!)
    if (`Crdt).isPrefixOf m then
      for a in ← collectAxioms n do
        unless [``propext, ``Classical.choice, ``Quot.sound].contains a do
          throwError "{n} depends on {a}"

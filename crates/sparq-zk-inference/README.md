# sparq-zk-inference

Unpublished crate that turns a proof of `sparq-reason` into the inputs of the zero-knowledge circuits
for inference. With them the holder of a signed graph can prove that a triple follows from it, and
show neither the facts nor the steps.

## 🚀 Quickstart

```rust,ignore
use sparq_zk_inference::{n3, rdfs};

// By the rules of RDFS: `graph` is a `sparq_zk::commit::GraphCommitment`.
let proof = rdfs::explain(&graph, &conclusion).expect("the triple follows");
let inputs = rdfs::inputs(&graph, &proof, challenge)?;

// By rules in Notation3, which their author has signed.
let rules = n3::Rules::parse("{ ?x :renter ?p . ?p :employer ?f } => { ?x :payer ?f } .")?;
let proof = n3::explain(&graph, &rules, &conclusion)?.expect("the triple follows");
let inputs = n3::inputs(&graph, &rules, &proof, challenge)?;
```

`inputs.program` names the package in `zk/compose`, `inputs.prover_toml` is its `Prover.toml`, and
`inputs.public_inputs` is what the proof shows. A verifier builds that list on its own, with
`rdfs::public_inputs` or `n3::public_inputs`.

## ✨ Features

- `rdfs`: the rules `rdfs2`, `rdfs3`, `rdfs5`, `rdfs7`, `rdfs9` and `rdfs11`, also under their names in
  OWL 2 RL, for the circuits `derivation_*`.
- `n3`: rules that join facts, compare whole numbers and calculate with them, for the circuits `n3_*`.
  `Rules::parse` refuses every rule that they do not prove, and says why.
- The smallest circuit with room is chosen. An error says what there is too much of.

## 🔒 Limits

- One graph of up to 16 facts. The compiled circuits take up to 8 steps for RDFS and 4 for Notation3.
- The reasoner gives one derivation, which need not be the shortest one.
- `owl:sameAs` has circuits of its own (`sameas_*`), for which `sparq_zk_compose::sameas` prepares the
  table of names.
- `verify_manifest` of `sparq-zk-compose` does not accept these proofs yet. Whoever checks one compares
  the public inputs and the verification key.
- Research code. The circuits are not externally audited (sq-qhy4).

## 📚 Learn more

- [`skills/zk-query-proofs`](../../skills/zk-query-proofs/SKILL.md): all proofs over signed graphs.
- [`research/zk-inference-and-credentials.md`](../../research/zk-inference-and-credentials.md): the
  design, sections 3 (RDFS) and 4 (Notation3).

## License

MIT OR Apache-2.0, like the workspace.

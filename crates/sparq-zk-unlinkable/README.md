# sparq-zk-unlinkable

Shows claims from a credential so that two visits can't be connected.

Somebody with a card of their city shows `ageOver 18` in a pub. The pub learns that one of the
cities on its list signed this for the holder of some key, that the card is not revoked, and a
number that is the same only if the holder comes back on the same day. It does not learn which
city, which card or which person, and what it sees has nothing in common with what the next
pub sees, except the claim.

The other circuits in [`zk/compose`](../../zk/compose) hide one of these at a time. This crate
makes the inputs for one that hides all of them together,
`unlinkable_claims_n16_c4_i4_d10_a4`, and has the checks of a verifier in the right order
(`admit`). One signature of the issuer serves for every visit.

## 🚀 Quickstart

```rust
let made = inputs(&credential, &holder, &policy, &request)?;   // the holder, then `nargo` and `bb`
admit(&policy, &request, nullifier, &challenges, &visits, |public| /* `bb verify` */)?;
```

## ✨ Features

### Somebody else shows the claims

The module `delegated` is for a program that acts for the holder. The holder signs which key
may show the credential, to which verifier, until when, and which predicates:

```rust
let delegation = Delegation::sign(&credential, &holder, &program.public_key(), terms)?; // once
let made = delegated::inputs(&credential, &delegation, &program, &policy, &request)?;
```

The verifier learns that some holder allowed this visit, but not which holder or which
program. The circuit is `unlinkable_delegated_n16_c4_i4_d10_a4`. A credential has one visit per
period, however many delegates it has, and the issuer and the delegates can recognise its
number.

### Limits

Room: 16 facts in a credential, 4 claims, 16 issuers, 16 status lists with 1,024 places each.

The circuit is a prototype. It is **not externally audited** (sq-qhy4), and nothing in this
repository accepts its proofs by itself.

## 📚 Learn more

- The documentation of the crate has a complete example, and says what a verifier can still
  learn.
- `crates/sparq-zk-compose/tests/unlinkable_claims.rs` makes real proofs.
- [How the circuits are put together](../../research/zk-inference-and-credentials.md), §5 and §6.

## License

MIT OR Apache-2.0, like the workspace.

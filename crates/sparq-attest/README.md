# sparq-attest

Unpublished crate that verifies platform attestation evidence. Two users share it: the attested
key release of the Linked Web Storage server
([#7191](https://github.com/sparq-org/sparq/issues/7191)) and the TEE proof method in
`proof-methods/tee`. It depends on neither, nor on any proof crate.

## 🚀 Quickstart

```rust,ignore
use sparq_attest::nitro;

let document = nitro::verify(&bytes, &nitro::aws_root_g1(), now_ms, 5 * 60 * 1000)?;
// The caller compares what the document must bind.
assert_eq!(document.nonce.as_deref(), Some(&nonce[..]));
```

## ✨ Features

Both are on by default. A user that needs one platform turns the default off.

- `nitro`: `nitro::verify` checks an AWS Nitro Enclaves document: its size and CBOR shape, its age, the
  certificate path to a given root, and the ES384 signature. `certificate` holds the X.509 checks.
- `confidential-space`: `confidential_space::verify_token` checks a Google Confidential Space token
  against a `TrustPolicy`: the RS256 signature, issuer, audience, validity, hardware model, secure
  boot, production image, and container image digest. `TokenRequest` is the request to the launcher.

## 🔒 Limits

- A verifier returns the PCRs, the nonces and the other bound values. It doesn't judge them.
- Nothing is consumed. The same evidence verifies again until it is too old, so a caller that needs single
  use issues a fresh nonce and accepts it once.
- The crate uses no network and reads no clock. The caller supplies the time and the signing keys.
- NitroTPM documents have other measurements and aren't tested yet.
- Not externally audited.

## 📚 Learn more

`cargo test -p sparq-attest` runs the tests. They sign with their own certificate authority and RSA keys.
`tests/support` is also compiled by the tests in `proof-methods`, so format it with this crate's edition.
The [record on running in confidential machines](../../research/lws-confidential-computing.md) says who uses the crate and why.

## License

MIT OR Apache-2.0, like the workspace.

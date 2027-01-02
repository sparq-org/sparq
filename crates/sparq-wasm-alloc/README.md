# sparq-wasm-alloc

The global allocator of sparq's WebAssembly bundles. It is the standard allocator, but the
memory grows in larger steps: a quarter of what there is, at least 1 MiB and at most 64 MiB.

The standard allocator asks the host for one page of 64 KiB at a time. Node counts every growth
as pressure on its own heap and answers many of them with a full garbage collection. A first
query with a large result spent nearly all its time there.

> `publish = false`: a building block of the `-wasm` crates, not a library of its own.

## 🚀 Quickstart

Add the crate to the dependencies for `wasm32` and link it. Nothing has to be called.

```toml
[target.'cfg(target_arch = "wasm32")'.dependencies]
sparq-wasm-alloc = { path = "../sparq-wasm-alloc" }
```

```rust,ignore
#[cfg(target_arch = "wasm32")]
extern crate sparq_wasm_alloc as _;
```

Include `testing/steps.rs` in the wasm tests of the bundle. It fails when the crate isn't linked.

## ✨ Limits

- A program has one global allocator. `sparq-lws-wasm` has its own, which counts the live bytes.
- The memory of a bundle can be up to 64 MiB larger than it has to be. Pages that nobody writes
  to cost no physical memory.
- On other targets the crate is empty.

## 📚 Documentation

- [`src/lib.rs`](./src/lib.rs): the reason and the size of a step.
- [Unsafe register](../../compliance/memsafety/unsafe-register.md): why the allocator is sound.

## License

[MIT](../../LICENSE)

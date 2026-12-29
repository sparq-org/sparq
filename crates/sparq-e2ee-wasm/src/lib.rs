#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

#[cfg(target_arch = "wasm32")]
mod bindings;
#[cfg(any(target_arch = "wasm32", test))]
mod json;

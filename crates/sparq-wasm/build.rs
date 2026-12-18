fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // wasm-ld reserves padded operands for relocations. Pack them once their
    // final values are known. This moves code offsets, so keep debug builds
    // intact and leave target_features available to wasm-opt in the npm build.
    if std::env::var("TARGET").as_deref() == Ok("wasm32-unknown-unknown")
        && std::env::var("PROFILE").as_deref() == Ok("release")
        && std::env::var("DEBUG").as_deref() == Ok("false")
    {
        println!("cargo:rustc-link-arg-cdylib=--strip-debug");
        println!("cargo:rustc-link-arg-cdylib=--compress-relocations");
    }
}

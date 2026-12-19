//! Linker arguments for a VBS enclave DLL, as in the VBS enclave development
//! guide: /ENCLAVE, /INTEGRITYCHECK, /GUARD:MIXED, no default libraries, and
//! the enclave variants of the CRT plus vertdll.lib and bcrypt.lib.
//!
//! `VBS_ENCLAVE_CRT` is the MSVC `lib\x64\enclave` directory and
//! `VBS_UCRT_ENCLAVE` the Windows SDK `ucrt_enclave\x64\ucrt.lib`; `build.ps1`
//! sets both.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    for arg in [
        "/ENCLAVE",
        "/NODEFAULTLIB",
        "/INCREMENTAL:NO",
        "/INTEGRITYCHECK",
        "/GUARD:MIXED",
    ] {
        println!("cargo::rustc-link-arg={arg}");
    }
    // The static enclave CRT first, so that memcpy and friends come from
    // libvcruntime rather than as vertdll imports (both define them).
    let crt = std::env::var("VBS_ENCLAVE_CRT").expect("VBS_ENCLAVE_CRT");
    let ucrt = std::env::var("VBS_UCRT_ENCLAVE").expect("VBS_UCRT_ENCLAVE");
    println!("cargo::rustc-link-arg={crt}\\libvcruntime.lib");
    println!("cargo::rustc-link-arg={crt}\\libcmt.lib");
    println!("cargo::rustc-link-arg={ucrt}");
    println!("cargo::rustc-link-arg=vertdll.lib");
    println!("cargo::rustc-link-arg=bcrypt.lib");
    println!("cargo::rerun-if-env-changed=VBS_ENCLAVE_CRT");
    println!("cargo::rerun-if-env-changed=VBS_UCRT_ENCLAVE");
}

//! Linker arguments for the rung-1 VBS enclave DLL: those of the rung-2
//! enclave (/ENCLAVE, /INTEGRITYCHECK, /GUARD:MIXED, no default libraries,
//! the enclave CRT, vertdll.lib, bcrypt.lib) plus `VBS_SHIM_LIBS`, a
//! directory of import libraries named after the libraries the standard
//! library links (kernel32.lib, ntdll.lib, ...) that resolve to vertdll.dll.
//! Without `VBS_ENCLAVE_CRT` it builds as an ordinary DLL.
fn main() {
    println!("cargo::rerun-if-env-changed=VBS_ENCLAVE_CRT");
    println!("cargo::rerun-if-env-changed=VBS_UCRT_ENCLAVE");
    println!("cargo::rerun-if-env-changed=VBS_SHIM_LIBS");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Ok(crt) = std::env::var("VBS_ENCLAVE_CRT") else {
        return;
    };
    let ucrt = std::env::var("VBS_UCRT_ENCLAVE").expect("VBS_UCRT_ENCLAVE");
    if let Ok(shim) = std::env::var("VBS_SHIM_LIBS") {
        println!("cargo::rustc-link-search=native={shim}");
    }
    for arg in [
        "/ENCLAVE",
        "/NODEFAULTLIB",
        "/INCREMENTAL:NO",
        "/INTEGRITYCHECK",
        "/GUARD:MIXED",
    ] {
        println!("cargo::rustc-cdylib-link-arg={arg}");
    }
    println!("cargo::rustc-cdylib-link-arg={crt}\\libvcruntime.lib");
    println!("cargo::rustc-cdylib-link-arg={crt}\\libcmt.lib");
    println!("cargo::rustc-cdylib-link-arg={ucrt}");
    println!("cargo::rustc-cdylib-link-arg=vertdll.lib");
    println!("cargo::rustc-cdylib-link-arg=bcrypt.lib");
}

//! `sparq-vcq-tee-vbs`: TEE attestation on a Windows VBS enclave attested by
//! Microsoft Azure Attestation. Subcommands: `probe` (platform facts, no
//! network), `bench` (the measurement).

#[cfg(windows)]
mod bench;
#[cfg_attr(not(windows), allow(dead_code))]
mod chain;
#[cfg(windows)]
mod enclave;
#[cfg(windows)]
mod https;
#[cfg(windows)]
mod maa;
#[cfg(windows)]
mod run;
#[cfg(windows)]
mod tpm;

fn main() {
    #[cfg(windows)]
    run::main();
    #[cfg(not(windows))]
    {
        eprintln!("sparq-vcq-tee-vbs runs on Windows only");
        std::process::exit(2);
    }
}

# `azure-vbs`: the TEE method on a Windows VBS enclave attested by Microsoft Azure Attestation

Platform `azure-vbs` of `sparq-vcq-tee`: a virtualisation-based-security (VBS)
enclave on Windows 11 24H2 / Windows Server 2025, attested by Microsoft Azure
Attestation (MAA) through its TPM + VBS protocol (`POST /attest/Tpm`). The
verifier is `sparq_vcq_tee::azure_vbs::verify`.

| Path | What |
|---|---|
| `enclave-std/` | The enclave: a Rust `std` cdylib that runs the whole guest relation (`sparq_vcq_disclosed::evaluate_private`, the statement digest, the check of the attestation request) inside VTL1. Its standard-library imports are bound to `vertdll.dll`; `src/shim.rs` supplies the few functions `vertdll.dll` lacks. |
| `request/` | The attestation request's `report_signed` member: the host builds it, the enclave accepts only its exact encoding. Tested on every platform. |
| `host/` | `sparq-vcq-tee-vbs` (Windows only): loads the enclave, drives the vTPM through TBS and the MAA protocol, verifies tokens. Subcommands `probe`, `attest-once`, `bench`. |
| `build.ps1`, `build-std.ps1` | Build, bind (`veiid`), test-sign and copy the enclaves and host on the Windows machine. |
| `maa/` | The MAA attestation policy used and the script that sets it. |

## What each party trusts

The verifier trusts MAA's signing keys (RS256; chain to Microsoft Root
Certificate Authority 2011, classical RSA throughout; `SigningKeys::from_certs`
drops every key without such a chain), the TPM and its attestation key, the
Windows hypervisor and secure kernel that isolate VTL1, and the holder of the
enclave signing key.

The token names the enclave by author, image and family identifiers and a
security version. It carries no measurement of the image. The signer therefore
vouches that the image runs this relation, and raises `ENCLAVE_SVN` in
`request/src/lib.rs` on every change that affects security. A real enclave
signing key must never be on a holder's machine.

The Microsoft root also certifies keys of other services. Fetch
`<instance>/certs` from the instance over authenticated TLS, never from the
holder. A key is refused once a certificate in its chain has expired.

`verify` consumes nothing: a token verifies again until it is `max_age_ms` old.
Accept each request nonce once where a presentation must be single use.

Two fields of `TrustPolicy` depend on the machine:

- `aik_pub_hashes`: MAA's `/attest/Tpm` endpoint reports `aikValidated: false`
  for the Azure vTPM attestation key. The verifier then accepts only the keys it
  lists here by `aikPubHash`. The TPM quote, and through the measured boot log
  the VBS report's signing key, rest on that key, so the verifier must establish
  that it belongs to a genuine TPM: check the key's certificate up to Azure's
  vTPM certificate authority, or read the key from the Azure control plane. A
  token from the holder is not enough.
- `allow_no_secure_boot`: test only, like `allow_debug_enclave`. A test-signed
  enclave loads only with `bcdedit /set testsigning on`, which needs Secure Boot
  off, and `build-std.ps1` keeps the test signing key on the machine. Whoever
  controls that machine can then attest anything. A production enclave needs
  Microsoft's Trusted Signing for VBS enclaves.

## Running it (Windows, VBS enabled, test signing on)

```powershell
powershell -File build.ps1 -Src <checkout> -Out C:\work\bin       # host
powershell -File build-std.ps1 -Src <checkout> -Out C:\work\bin   # enclave
powershell -File maa\set-policy.ps1 -Instance <MAA URL> -Policy maa\policy-tpm.txt
C:\work\bin\sparq-vcq-tee-vbs.exe bench --enclave C:\work\bin\sparq_vcq_tee_vbs_enclave_std.dll `
  --instance <MAA URL> --policy-hash <x-ms-policy-hash> --out C:\work\out `
  --aik-pub-hash <aikPubHash> --allow-no-secure-boot
```

`attest-once` writes a token whose claims show the machine's `aikPubHash`, which
is enough for a test run on a machine of your own.
The host needs an Azure AD token for the MAA instance (from the VM's managed
identity via IMDS); TPM attestation is not offered in every MAA region.
MAA's documented example request uses `att_type` `vbs`; the service accepts
`vsm`, which the host sends.

The current sources have been type-checked for Windows but not yet run on a VBS
machine. Earlier measurements used images with security version 1, which the
verifier now refuses.

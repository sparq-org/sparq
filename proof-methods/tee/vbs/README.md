# `azure-vbs`: the TEE method on a Windows VBS enclave attested by Microsoft Azure Attestation

Platform `azure-vbs` of `sparq-vcq-tee`: a virtualisation-based-security (VBS)
enclave on Windows 11 24H2 / Windows Server 2025, attested by Microsoft Azure
Attestation (MAA) through its TPM + VBS protocol (`POST /attest/Tpm`). The
verifier is `sparq_vcq_tee::azure_vbs::verify`.

| Path | What |
|---|---|
| `enclave-std/` | Rung-1 enclave: a Rust `std` cdylib that runs the whole guest relation (`sparq_vcq_disclosed::present`, the statement digest, the `rp_data` binding check) inside VTL1. Its standard-library imports are bound to `vertdll.dll`; `src/shim.rs` supplies the few functions `vertdll.dll` lacks. |
| `enclave/` | Rung-2 enclave: `no_std`; recomputes the statement digest from the statement JSON the host evaluated, checks the binding, and reports. |
| `host/` | `sparq-vcq-tee-vbs` (Windows only): loads either enclave, drives the vTPM through TBS and the MAA protocol, verifies tokens. Subcommands `probe`, `attest-once`, `bench`. |
| `build.ps1`, `build-std.ps1` | Build, bind (`veiid`), test-sign and copy the enclaves and host on the Windows machine. |
| `maa/` | The MAA attestation policy used and the script that sets it. |

## What each party trusts

The verifier trusts MAA's signing keys (RS256; chain to Microsoft Root
Certificate Authority 2011 — classical RSA throughout), the TPM and its
attestation key, the Windows hypervisor and secure kernel that isolate VTL1,
and the enclave image named by its author, image and family identifiers.
Two claims are policy switches in `TrustPolicy`:

- `allow_unvalidated_aik`: MAA's `/attest/Tpm` endpoint reports
  `aikValidated: false` for the Azure vTPM attestation key, so the TPM quote
  (and through the measured boot log the VBS report's signing key) is vouched
  for by a key MAA did not validate.
- `allow_no_secure_boot`: a test-signed enclave loads only with
  `bcdedit /set testsigning on`, which needs Secure Boot off. A production
  enclave needs Microsoft's Trusted Signing for VBS enclaves.

## Running it (Windows, VBS enabled, test signing on)

```powershell
powershell -File build.ps1 -Src <checkout> -Out C:\work\bin       # rung-2 enclave + host
powershell -File build-std.ps1 -Src <checkout> -Out C:\work\bin   # rung-1 enclave
powershell -File maa\set-policy.ps1 -Instance <MAA URL> -Policy maa\policy-tpm.txt
C:\work\bin\sparq-vcq-tee-vbs.exe bench --enclave C:\work\bin\sparq_vcq_tee_vbs_enclave_std.dll `
  --instance <MAA URL> --policy-hash <x-ms-policy-hash> --out C:\work\out `
  --allow-unvalidated-aik --allow-no-secure-boot
```

The host needs an Azure AD token for the MAA instance (from the VM's managed
identity via IMDS); TPM attestation is not offered in every MAA region.
MAA's documented example request uses `att_type` `vbs`; the service accepts
`vsm`, which the host sends.

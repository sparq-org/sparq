# Builds the azure-vbs enclave (the Rust std evaluator inside the VBS
# enclave) on the Windows VM, checks its imports, binds them (veiid),
# test-signs it and copies it to $Out.
#
#   powershell -File build-std.ps1 -Src C:\work\src -Out C:\work\bin [-Debuggable]
#
# Test signing: a self-signed certificate with the code-signing, enclave and a
# test author EKU, as in the VBS enclave development guide. Such an enclave
# loads only with `bcdedit /set testsigning on` (and so Secure Boot off).
#
# The standard library links kernel32.lib, ntdll.lib and synchronization.lib.
# An enclave may import only from vertdll.dll, bcrypt.dll and
# ucrtbase_enclave.dll, so a directory ahead of the SDK on the library path
# holds import libraries under those three names generated from vertdll.dll's
# export table: every function vertdll.dll exports then binds to vertdll.dll,
# and the rest are defined in src/shim.rs. The build fails if any other DLL is imported.
param(
    [string]$Src = 'C:\work\src',
    [string]$Out = 'C:\work\bin',
    [string]$Target = 'C:\work\tgt-std',
    [switch]$Debuggable
)
$ErrorActionPreference = 'Continue'  # cargo writes progress to stderr
$env:RUSTUP_HOME = 'C:\rust\rustup'
$env:CARGO_HOME = 'C:\rust\cargo'
$env:Path = "C:\rust\cargo\bin;$env:Path"
New-Item -ItemType Directory -Force $Out | Out-Null

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$vcver = (Get-Content "$vs\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt").Trim()
$kits = (Get-ItemProperty 'HKLM:\SOFTWARE\Wow6432Node\Microsoft\Windows Kits\Installed Roots').KitsRoot10
$sdk = (Get-ChildItem "$kits\Lib" | Where-Object Name -match '^\d' | Sort-Object Name | Select-Object -Last 1).Name
$env:VBS_ENCLAVE_CRT = "$vs\VC\Tools\MSVC\$vcver\lib\x64\enclave"
$env:VBS_UCRT_ENCLAVE = "$kits\Lib\$sdk\ucrt_enclave\x64\ucrt.lib"
$bin = "$kits\bin\$sdk\x64"
$dumpbin = "$vs\VC\Tools\MSVC\$vcver\bin\Hostx64\x64\dumpbin.exe"
"toolchain: MSVC $vcver, Windows SDK $sdk, $(& rustc --version)"

$shim = "$Target\shimlib"
New-Item -ItemType Directory -Force $shim | Out-Null
# The SDK's vertdll.lib lacks some functions vertdll.dll exports (e.g.
# CloseHandle, GetSystemInfo), so the import libraries come from the DLL's
# own export table.
$libexe = "$vs\VC\Tools\MSVC\$vcver\bin\Hostx64\x64\lib.exe"
$exports = & $dumpbin /nologo /exports C:\Windows\System32\vertdll.dll | Out-String
$names = [regex]::Matches($exports, '(?m)^\s+\d+\s+[0-9A-F]+\s+(?:[0-9A-F]{8}\s+)?([A-Za-z_]\w*)') | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique
"vertdll.dll exports $($names.Count) names"
foreach ($name in 'kernel32', 'ntdll', 'synchronization') {
    Set-Content -Encoding ascii "$shim\$name.def" (@('LIBRARY vertdll.dll', 'EXPORTS') + $names)
    & $libexe /nologo /machine:x64 "/def:$shim\$name.def" "/out:$shim\$name.lib" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "lib.exe failed for $name" }
}
$env:VBS_SHIM_LIBS = $shim
$env:CARGO_PROFILE_RELEASE_PANIC = 'abort'
$env:CARGO_PROFILE_RELEASE_LTO = 'fat'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
$env:RUSTFLAGS = '-C target-feature=+crt-static'

Push-Location "$Src\proof-methods"
$features = @()
if ($Debuggable) { $features = @('--features', 'debuggable') }
cmd /c "cargo build --release -p sparq-vcq-tee-vbs-enclave-std $features --target-dir $Target > $Target\build.log 2>&1"
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) {
    Get-Content "$Target\build.log" | Where-Object { $_.Length -lt 600 -and $_ -match 'LNK|error|unresolved|warning: unused' } | Select-Object -First 40
    throw "enclave-std build failed"
}
$dll = "$Target\release\sparq_vcq_tee_vbs_enclave_std.dll"

$imports = & $dumpbin /nologo /imports $dll | Out-String
$dlls = [regex]::Matches($imports, '(?m)^\s{4}(\S+\.dll)\s*$') | ForEach-Object { $_.Groups[1].Value.ToLower() } | Sort-Object -Unique
"imports from: $($dlls -join ', ')"
$extra = $dlls | Where-Object { $_ -notin @('vertdll.dll', 'bcrypt.dll', 'ucrtbase_enclave.dll') }
if ($extra) { $imports | Out-File "$Target\imports.txt"; throw "enclave imports from $($extra -join ', ')" }

& "$bin\veiid.exe" $dll
if ($LASTEXITCODE -ne 0) { throw "veiid failed" }
$cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object Subject -eq 'CN=sparq-vbs-test-enclave' | Select-Object -First 1
if (-not $cert) {
    $cert = New-SelfSignedCertificate -CertStoreLocation Cert:\CurrentUser\My -Subject 'CN=sparq-vbs-test-enclave' `
        -KeyUsage DigitalSignature -KeySpec Signature -KeyLength 2048 -KeyAlgorithm RSA -HashAlgorithm SHA256 `
        -TextExtension '2.5.29.37={text}1.3.6.1.5.5.7.3.3,1.3.6.1.4.1.311.76.57.1.15,1.3.6.1.4.1.311.97.814040577.346743379.4783502.105532346'
}
& "$bin\signtool.exe" sign /ph /fd SHA256 /sha1 $cert.Thumbprint $dll
if ($LASTEXITCODE -eq 1) { throw "signtool failed" }  # 2 = success with warnings
Copy-Item $dll $Out -Force
"enclave-std: $((Get-FileHash -Algorithm SHA256 "$Out\sparq_vcq_tee_vbs_enclave_std.dll").Hash.ToLower()) $((Get-Item "$Out\sparq_vcq_tee_vbs_enclave_std.dll").Length) bytes signer $($cert.Thumbprint)"

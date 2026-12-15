# Builds the azure-vbs enclave DLL and host on the Windows VM, binds the
# enclave's platform imports (veiid), test-signs it, and copies both to $Out.
#
#   powershell -File build.ps1 -Src C:\work\src -Out C:\work\bin [-Debuggable] [-SkipHost]
#
# Test signing: a self-signed certificate with the code-signing, enclave and a
# test author EKU, as in the VBS enclave development guide. Such an enclave
# loads only with `bcdedit /set testsigning on` (and so Secure Boot off).
param(
    [string]$Src = 'C:\work\src',
    [string]$Out = 'C:\work\bin',
    [switch]$Debuggable,
    [switch]$SkipHost,
    [switch]$SkipEnclave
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
"toolchain: MSVC $vcver, Windows SDK $sdk, $(& rustc --version)"

if (-not $SkipEnclave) {
    Push-Location "$Src\proof-methods\tee\vbs\enclave"
    $features = @()
    if ($Debuggable) { $features = @('--features', 'debuggable') }
    & cargo build --release @features 2>&1 | Select-Object -Last 5
    if ($LASTEXITCODE -ne 0) { throw "enclave build failed" }
    $dll = "$Src\proof-methods\tee\vbs\enclave\target\release\sparq_vcq_tee_vbs_enclave.dll"
    Pop-Location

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
    "enclave: $((Get-FileHash -Algorithm SHA256 "$Out\sparq_vcq_tee_vbs_enclave.dll").Hash.ToLower()) signer $($cert.Thumbprint)"
}

if (-not $SkipHost) {
    Push-Location "$Src\proof-methods"
    & cargo build --release -p sparq-vcq-tee-vbs 2>&1 | Select-Object -Last 5
    if ($LASTEXITCODE -ne 0) { throw "host build failed" }
    Pop-Location
    Copy-Item "$Src\proof-methods\target\release\sparq-vcq-tee-vbs.exe" $Out -Force
    "host: $((Get-FileHash -Algorithm SHA256 "$Out\sparq-vcq-tee-vbs.exe").Hash.ToLower())"
}

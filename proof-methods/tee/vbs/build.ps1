# Builds the azure-vbs host on the Windows VM and copies it to $Out.
#
#   powershell -File build.ps1 -Src C:\work\src -Out C:\work\bin
#
# `build-std.ps1` builds, binds and test-signs the enclave.
param(
    [string]$Src = 'C:\work\src',
    [string]$Out = 'C:\work\bin'
)
$ErrorActionPreference = 'Continue'  # cargo writes progress to stderr
$env:RUSTUP_HOME = 'C:\rust\rustup'
$env:CARGO_HOME = 'C:\rust\cargo'
$env:Path = "C:\rust\cargo\bin;$env:Path"
New-Item -ItemType Directory -Force $Out | Out-Null

Push-Location "$Src\proof-methods"
& cargo build --release -p sparq-vcq-tee-vbs 2>&1 | Select-Object -Last 5
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { throw "host build failed" }
Copy-Item "$Src\proof-methods\target\release\sparq-vcq-tee-vbs.exe" $Out -Force
"host: $((Get-FileHash -Algorithm SHA256 "$Out\sparq-vcq-tee-vbs.exe").Hash.ToLower())"

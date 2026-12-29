# Sets the Tpm attestation policy of the MAA instance from the VM, with the
# VM's managed identity (Attestation Contributor on the instance).
#   powershell -File set-policy.ps1 -Instance https://<name>.<region>.attest.azure.net -Policy policy-tpm.txt
param([string]$Instance, [string]$Policy)
$ErrorActionPreference = 'Stop'
function B64Url([byte[]]$b) { [Convert]::ToBase64String($b).TrimEnd('=').Replace('+','-').Replace('/','_') }
$text = [IO.File]::ReadAllText($Policy)
$payload = '{"AttestationPolicy":"' + (B64Url ([Text.Encoding]::UTF8.GetBytes($text))) + '"}'
$jws = (B64Url ([Text.Encoding]::UTF8.GetBytes('{"alg":"none"}'))) + '.' + (B64Url ([Text.Encoding]::UTF8.GetBytes($payload))) + '.'
$token = (Invoke-RestMethod -Headers @{Metadata='true'} -Uri 'http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource=https://attest.azure.net').access_token
try {
    $r = Invoke-RestMethod -Method Put -Uri "$Instance/policies/Tpm?api-version=2022-08-01" -Headers @{Authorization = "Bearer $token"} -ContentType 'text/plain' -Body $jws
} catch {
    $s = $_.Exception.Response.GetResponseStream(); $body = (New-Object IO.StreamReader($s)).ReadToEnd()
    throw "policy PUT failed: $($_.Exception.Message) $body"
}
$parts = $r.token.Split('.')
$p = $parts[1].Replace('-','+').Replace('_','/'); while ($p.Length % 4) { $p += '=' }
"set: " + [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($p))
$sha = [Security.Cryptography.SHA256]::Create()
"expected x-ms-policy-hash: " + (B64Url ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes((B64Url ([Text.Encoding]::UTF8.GetBytes($text)))))))

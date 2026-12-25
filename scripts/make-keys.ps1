# Once per project: the key updates are signed with, kept OUTSIDE the
# repository (default: a Simbol-Keys folder next to it). Never publish it,
# and keep a copy: without it, installed copies can't be updated any more.
#
#   powershell -ExecutionPolicy Bypass -File scripts\make-keys.ps1
#
# Writes the public half, which checks updates, to res\update-key.txt.
param([string]$Keys = (Join-Path (Split-Path (Split-Path $PSScriptRoot)) 'Simbol-Keys'))
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
New-Item -ItemType Directory -Force $Keys | Out-Null

# ECDSA P-256.
$file = Join-Path $Keys 'update-key.txt'
if (-not (Test-Path $file)) {
    $p = New-Object Security.Cryptography.CngKeyCreationParameters
    $p.ExportPolicy = [Security.Cryptography.CngExportPolicies]::AllowPlaintextExport
    $new = [Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::ECDsaP256, $null, $p)
    [IO.File]::WriteAllText($file, [Convert]::ToBase64String($new.Export([Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)))
}
$key = [Security.Cryptography.CngKey]::Import([Convert]::FromBase64String([IO.File]::ReadAllText($file)), [Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)
# Without the blob's 8-byte header: X and Y.
$public = $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)[8..71]
[IO.File]::WriteAllText((Join-Path $root 'res\update-key.txt'), (($public | ForEach-Object { $_.ToString('x2') }) -join ''))
"The key is in $Keys, its public half in res\update-key.txt."

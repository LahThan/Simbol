# Describes a setup file for the app's updater, signed with the update key
# (see make-keys.ps1). The app refuses anything that doesn't match.
param(
    [Parameter(Mandatory)][string]$File,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Out,
    [string]$Keys
)
$ErrorActionPreference = 'Stop'
if (-not $Keys) { $Keys = Join-Path (Split-Path (Split-Path $PSScriptRoot)) 'Simbol-Keys' }
$size = (Get-Item $File).Length
$hash = (Get-FileHash $File -Algorithm SHA256).Hash.ToLower()
$blob = [Convert]::FromBase64String([IO.File]::ReadAllText((Join-Path $Keys 'update-key.txt')))
$key = [Security.Cryptography.CngKey]::Import($blob, [Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)
# With another key, every installed copy would refuse the update.
$public = ($key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)[8..71] | ForEach-Object { $_.ToString('x2') }) -join ''
if ($public -ne [IO.File]::ReadAllText((Join-Path (Split-Path $PSScriptRoot) 'res\update-key.txt')).Trim()) { throw "The key in $Keys isn't the one in res\update-key.txt" }
$ecdsa = New-Object Security.Cryptography.ECDsaCng($key)
$ecdsa.HashAlgorithm = [Security.Cryptography.CngAlgorithm]::Sha256
# The same words as `signed_text` in src/update/offer.rs.
$text = [Text.Encoding]::UTF8.GetBytes("Simbol update`n$Version`n$size`n$hash")
$signature = ($ecdsa.SignData($text) | ForEach-Object { $_.ToString('x2') }) -join ''
[IO.File]::WriteAllText($Out, "{`"version`":`"$Version`",`"size`":$size,`"sha256`":`"$hash`",`"signature`":`"$signature`"}`n")

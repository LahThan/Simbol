# Makes the package for the Microsoft Store: dist\Simbol-Store-<version>.msix.
# The Store signs it, so it isn't signed here and can't be opened as it is.
#
#   powershell -ExecutionPolicy Bypass -File scripts\store.ps1
#
# To try it on this PC (Windows' developer mode must be on; quit Simbol first):
#   Add-AppxPackage -Register dist\store\AppxManifest.xml
#   Get-AppxPackage LahThan.Simbol | Remove-AppxPackage
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
# The owner's Rust; elsewhere the usual one is used.
if (Test-Path 'E:\Rust\cargo\bin') {
    $env:RUSTUP_HOME = 'E:\Rust\rustup'; $env:CARGO_HOME = 'E:\Rust\cargo'
    $env:Path = "E:\Rust\cargo\bin;$env:Path"
    $env:TEMP = Join-Path $root '.tmp'; $env:TMP = $env:TEMP
}
function Step([string]$what, [scriptblock]$do) {
    Write-Host "== $what"
    & $do
    if ($LASTEXITCODE -ne 0) { throw "$what failed" }
}
$kits = @('E:\Windows Kits\10\bin', 'C:\Program Files (x86)\Windows Kits\10\bin') | Where-Object { Test-Path $_ }
$bin = $kits | ForEach-Object { Get-ChildItem $_ -Directory } | Where-Object { Test-Path (Join-Path $_.FullName 'x64\makeappx.exe') } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $bin) { throw 'Windows SDK (makeappx.exe) not found' }
$tools = Join-Path $bin.FullName 'x64'

Push-Location $root
try {
    # A folder of its own, so that this copy never ends up in a release.
    Step 'Tests' { cargo test --quiet --features store --target-dir target\store }
    Step 'Build' { cargo build --release --features store --target-dir target\store }

    $layout = Join-Path $root 'dist\store'
    New-Item -ItemType Directory -Force "$layout\Assets" | Out-Null
    Copy-Item 'target\store\release\simbol.exe' $layout -Force
    Copy-Item 'package\store\Assets\*' "$layout\Assets" -Force
    $version = [regex]::Match([IO.File]::ReadAllText("$root\Cargo.toml"), '(?m)^version = "([^"]*)"').Groups[1].Value
    # The Store keeps the last number for itself: it must be 0.
    $manifest = [IO.File]::ReadAllText("$root\package\store\AppxManifest.xml")
    $new = $manifest.Replace('Version="0.0.0.0"', "Version=`"$version.0`"")
    if ($new -eq $manifest) { throw 'No version to fill in' }
    [IO.File]::WriteAllText("$layout\AppxManifest.xml", $new)

    # Which logo belongs to which size.
    $config = Join-Path $env:TEMP 'priconfig.xml'
    Get-ChildItem $layout -Filter *.pri | Remove-Item
    Step 'Logos' { & "$tools\makepri.exe" createconfig /cf $config /dq en-US /o | Out-Null }
    # All in one file: the separate ones it makes by itself only count in a bundle.
    $xml = [xml](Get-Content $config -Raw)
    $split = $xml.resources.SelectSingleNode('packaging')
    if ($split) { [void]$xml.resources.RemoveChild($split); $xml.Save($config) }
    Step 'Index' { & "$tools\makepri.exe" new /pr $layout /cf $config /mn "$layout\AppxManifest.xml" /of "$layout\resources.pri" /o | Out-Null }
    $out = Join-Path $root "dist\Simbol-Store-$version.msix"
    Step 'Package' { & "$tools\makeappx.exe" pack /d $layout /p $out /o | Out-Null }
    Write-Host "Ready: $out"
} finally { Pop-Location }

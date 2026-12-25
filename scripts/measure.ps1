# Measures Simbol's memory and CPU over a period and appends a row to docs/footprint.md.
#   powershell -File scripts/measure.ps1 -Seconds 60 -Label "collapsed idle"
#
# "TM memory" is private working set: the number Windows Task Manager shows in
# its Memory column. "Private bytes" also counts committed-but-paged-out memory,
# most of which is the graphics driver (Intel's shader compiler alone is large).
param(
    [int]$Seconds = 60,
    [Parameter(Mandatory = $true)][string]$Label,
    [string]$ProcessName = 'simbol'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'docs\footprint.md'

$p = Get-Process $ProcessName -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $p) { throw "$ProcessName is not running" }

$cpus = [Environment]::ProcessorCount
$cpuStart = $p.TotalProcessorTime
$wallStart = Get-Date
$counters = @("\Process($ProcessName)\Working Set - Private", "\Process($ProcessName)\Private Bytes")
$samples = Get-Counter -Counter $counters -SampleInterval 1 -MaxSamples $Seconds
$p.Refresh()
$elapsed = ((Get-Date) - $wallStart).TotalSeconds
$cpuPct = ($p.TotalProcessorTime - $cpuStart).TotalSeconds / ($elapsed * $cpus) * 100

$values = { param($name) $samples.CounterSamples | Where-Object { $_.Path -like "*$name" } | ForEach-Object CookedValue }
$mb = { param($b) [math]::Round($b / 1MB, 1) }
$tm = & $values 'working set - private'
$pb = & $values 'private bytes'
$avgTm = & $mb (($tm | Measure-Object -Average).Average)
$maxTm = & $mb (($tm | Measure-Object -Maximum).Maximum)
$avgPb = & $mb (($pb | Measure-Object -Average).Average)
$cpuText = [math]::Round($cpuPct, 3)

if (-not (Test-Path $out)) {
    @(
        '# Footprint measurements',
        '',
        'TM memory = private working set (what Task Manager shows). Private bytes = committed memory incl. graphics driver. CPU = average over the run, as % of all logical CPUs.',
        '',
        '| Label | Date | Seconds | Avg TM memory MB | Max TM memory MB | Avg private bytes MB | Avg CPU % |',
        '|---|---|---|---|---|---|---|'
    ) | Set-Content -Path $out -Encoding utf8
}
$row = "| $Label | $(Get-Date -Format 'yyyy-MM-dd HH:mm') | $Seconds | $avgTm | $maxTm | $avgPb | $cpuText |"
Add-Content -Path $out -Value $row -Encoding utf8
Write-Host $row

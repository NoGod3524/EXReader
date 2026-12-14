# SPDX-License-Identifier: MIT
param(
    [ValidateSet('smoke','cycles','reading')][string] $Mode = 'smoke',
    [Parameter(Mandatory)][string] $OutputDirectory
)
$ErrorActionPreference = 'Stop'
$node = (Get-Command node.exe -CommandType Application | Select-Object -First 1).Source
$script = 'tools/production_stress/lifecycle.mjs'
if (!(Test-Path -LiteralPath $script)) { throw 'Run from the repository root' }
$folder = (New-Item -ItemType Directory -Path $OutputDirectory).FullName
$raw = Join-Path $folder 'samples.jsonl'
$handles = Join-Path $folder 'process.csv'
$p = Start-Process -FilePath $node -ArgumentList $script,$Mode -PassThru -WindowStyle Hidden `
    -RedirectStandardOutput $raw -RedirectStandardError (Join-Path $folder 'stderr.log')
$timer = [Diagnostics.Stopwatch]::StartNew()
try {
    'elapsedMs,handles,workingSetBytes,privateBytes' | Set-Content -LiteralPath $handles -Encoding ascii
    while (!$p.WaitForExit(1000)) {
        $p.Refresh()
        if ($p.HasExited) { break }
        "$($timer.ElapsedMilliseconds),$($p.HandleCount),$($p.WorkingSet64),$($p.PrivateMemorySize64)" |
            Add-Content -LiteralPath $handles -Encoding ascii
    }
    $p.WaitForExit()
    if ($p.ExitCode -ne 0) { throw "Exit $($p.ExitCode). Inspect $folder" }
    $end = Get-Content -LiteralPath $raw -Tail 1 | ConvertFrom-Json
    if ($end.phase -ne 'finished') { throw 'Missing completion record' }
} finally {
    if (!$p.HasExited) { $p.Kill() }
    $p.Dispose()
}

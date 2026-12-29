# SPDX-License-Identifier: MIT
# Run through tools/exr_guard.py. Keep only the requested UI screenshots.
[CmdletBinding()]
param(
    [string]$Sdk,
    [switch]$AllViews,
    [Parameter(Mandatory)][string]$Evidence,
    [string]$Fonts,
    [string]$Licenses,
    [ValidateRange(1,16)][int]$Jobs = 4
)
$ErrorActionPreference = 'Stop'
if (!$env:EXR_QA_DIR) { throw 'Run this script with tools/exr_guard.py run.' }
$app = Split-Path -Parent $PSScriptRoot
$repo = (Resolve-Path -LiteralPath "$app/../../..").Path
$fixtures = Join-Path $repo 'tests/fixtures'
if (!$Sdk) {
    # Older DLLs can report the same SDK version but lack image lookahead.
    $engine = Join-Path $env:EXR_QA_DIR 'engine'
    cmake -S $repo -B $engine -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=gcc `
        -DEXR_BUILD_SHARED_COMPAT=ON -DEXR_BUILD_TESTS=OFF -DEXR_BUILD_TOOLS=OFF `
        -DEXR_BUILD_INSTANT_READER=OFF -DEXR_BUILD_JNI=OFF -DEXR_REPRODUCIBLE=ON
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cmake --build $engine --target exreader --parallel $Jobs
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $Sdk = Join-Path $engine 'libexreader.dll'
}
$build = Join-Path $env:EXR_QA_DIR 'desktop'
$output = Join-Path $env:EXR_QA_DIR ("screens-" + (New-Guid))
$settings = @('-G', 'Ninja', '-DCMAKE_BUILD_TYPE=Release', "-DEXR_DESKTOP_SDK=$((Resolve-Path -LiteralPath $Sdk).Path)")
if ($Fonts) { $settings += "-DEXR_DESKTOP_FONTS=$((Resolve-Path -LiteralPath $Fonts).Path)" }
if ($Licenses) { $settings += "-DEXR_DESKTOP_LICENSES=$((Resolve-Path -LiteralPath $Licenses).Path)" }
cmake -S $app -B $build @settings
if ($LASTEXITCODE) { exit $LASTEXITCODE }
cmake --build $build --parallel $Jobs
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$null = New-Item -ItemType Directory -Path $output -Force
$readerArgs = '--self-test --output "' + $output + '" --fixtures "' + $fixtures + '"'
$reader = Start-Process -FilePath "$build/bin/EXReader.exe" -WorkingDirectory "$build/bin" -ArgumentList $readerArgs -WindowStyle Hidden -PassThru -Wait
$report = Get-Content -LiteralPath "$output/report.txt" -Encoding utf8
$report | Where-Object { $_ -match '^FAIL|shelf layout|keyboard navigation exposes|shelf reset|adjacent illustrations|oversized chapter|short WebDAV|speech rate track|More menu rows|oversized illustration' }
"Passed $(@($report | Where-Object { $_ -match '^PASS' }).Count) checks. Reader exit code $($reader.ExitCode)."

if ($reader.ExitCode) {
    if ($report -match '^FAIL .*adjacent illustrations') {
        Write-Warning 'EPUB page seeking failed. Rebuild libexreader.dll from this checkout and retest the pair.'
    }
    exit $reader.ExitCode
}
$null = New-Item -ItemType Directory -Path $Evidence -Force
if ($AllViews) {
    $views = @(
        '01-home', '01-home-narrow', '01-home-hidpi', '11-recent',
        '02-reader', '03-outline', '04-search', '10-bookmarks-dark',
        '12-high-dpi', '13-narrow', '14-more-narrow', '14-keys',
        '15-about', '02-shelf-light', '02-shelf-dark', '02-shelf-narrow',
        '02-shelf-edit', '10-cover-narrow-dark', 'stats-home-light', 'stats-home-dark',
        'stats-home-narrow', 'stats-home-hidpi', 'stats-reader-modal', '07-sync-webdav-light',
        '07-sync-result-dark', 'opds-catalog', 'opds-narrow-dark', 'flow-02-typo-panel',
        'flow-07-narrow', 'flow-08-high-dpi', 'flow-plates', 'notes-05-editor',
        'notes-07-pdf-narrow', '05-comic-menu', '05-pdf-dual-dark-hidpi', 'view-03-narrow-panel',
        'view-02-novel', '08-speech-panel', '08-translate-narrow', '08-enhance-panel-dark',
        '07-sync-webdav-short', '08-speech-narrow', 'flow-adjacent-1', 'flow-adjacent-2'
    )
    foreach ($view in $views) {
        Copy-Item -LiteralPath "$output/$view.png" -Destination (Join-Path $Evidence "$view.png")
    }
    return
}
foreach ($name in 'light','narrow','dark','high-dpi','empty','filtered','long-filter','medium') {
    Copy-Item -LiteralPath "$output/02-shelf-$name.png" -Destination (Join-Path $Evidence "$name.png")
}
exit $reader.ExitCode

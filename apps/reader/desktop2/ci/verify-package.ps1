# SPDX-License-Identifier: MIT
# Verify the portable ZIP, PE imports, bundled assets and full hidden acceptance.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$Sha256File,
    [Parameter(Mandatory = $true)][string]$BuildBin,
    [Parameter(Mandatory = $true)][string]$WorkDir,
    [Parameter(Mandatory = $true)][string]$Fixtures,
    [Parameter(Mandatory = $true)][string]$EvidenceDir,
    [Parameter(Mandatory = $true)][string]$LogsDir,
    [Parameter(Mandatory = $true)][string]$AssetVerification,
    [Parameter(Mandatory = $true)][string]$Objdump,
    [string]$RepoRoot = '',
    [string]$Version = '2.0.0'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not $RepoRoot) {
    $RepoRoot = Join-Path $PSScriptRoot '../../../..'
}
$repoFull = (Resolve-Path -LiteralPath $RepoRoot).Path.TrimEnd('\', '/')
$zipFull = (Resolve-Path -LiteralPath $Zip).Path
$shaFull = (Resolve-Path -LiteralPath $Sha256File).Path
$binFull = (Resolve-Path -LiteralPath $BuildBin).Path.TrimEnd('\', '/')
$fixturesFull = (Resolve-Path -LiteralPath $Fixtures).Path.TrimEnd('\', '/')
$logsFull = (Resolve-Path -LiteralPath $LogsDir).Path.TrimEnd('\', '/')
$assetVerificationFull = (Resolve-Path -LiteralPath $AssetVerification).Path
$objdumpFull = (Resolve-Path -LiteralPath $Objdump).Path
$workFull = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDir))
$evidenceFull = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($EvidenceDir))

if (Test-Path -LiteralPath $workFull) {
    throw "WorkDir must be a fresh path: $WorkDir"
}
if (Test-Path -LiteralPath $evidenceFull) {
    throw "EvidenceDir must be a fresh path: $EvidenceDir"
}
New-Item -ItemType Directory -Path $workFull | Out-Null
New-Item -ItemType Directory -Path $evidenceFull | Out-Null
$extractDir = Join-Path $workFull 'extracted'
$acceptanceCwd = Join-Path $workFull 'cwd'
$acceptanceOut = Join-Path $workFull 'acceptance'
New-Item -ItemType Directory -Path $extractDir | Out-Null
New-Item -ItemType Directory -Path $acceptanceCwd | Out-Null
$evidenceLogs = Join-Path $evidenceFull 'logs'
$evidenceShots = Join-Path $evidenceFull 'screenshots'
New-Item -ItemType Directory -Path $evidenceLogs | Out-Null
New-Item -ItemType Directory -Path $evidenceShots | Out-Null

. (Join-Path $PSScriptRoot 'asset-pins.ps1')
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Assert-FileSha256 {
    param([string]$Path, [string]$Expected, [string]$Label)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Missing file for ${Label}: $Path"
    }
    $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $Expected.ToLowerInvariant()) {
        throw "SHA-256 mismatch for ${Label}: expected=$($Expected.ToLowerInvariant()) actual=$actual path=$Path"
    }
}

function Assert-SameFile {
    param([string]$Left, [string]$Right, [string]$Label)
    if (-not (Test-Path -LiteralPath $Left -PathType Leaf)) {
        throw "Missing left file for ${Label}: $Left"
    }
    if (-not (Test-Path -LiteralPath $Right -PathType Leaf)) {
        throw "Missing right file for ${Label}: $Right"
    }
    $leftHash = (Get-FileHash -LiteralPath $Left -Algorithm SHA256).Hash.ToLowerInvariant()
    $rightHash = (Get-FileHash -LiteralPath $Right -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($leftHash -ne $rightHash) {
        throw "File mismatch for ${Label}: left=$leftHash right=$rightHash"
    }
}

function Get-PeImports {
    param([string]$Binary, [string]$ObjdumpPath)
    $hasNativePref = Test-Path Variable:PSNativeCommandUseErrorActionPreference
    if ($hasNativePref) {
        $savedNativePref = $PSNativeCommandUseErrorActionPreference
        $PSNativeCommandUseErrorActionPreference = $false
    }
    try {
        $raw = & $ObjdumpPath -p $Binary 2>&1
        $exitCode = $LASTEXITCODE
    } finally {
        if ($hasNativePref) {
            $PSNativeCommandUseErrorActionPreference = $savedNativePref
        }
    }
    if ($exitCode -ne 0) {
        throw "objdump failed for ${Binary} with exit code $exitCode"
    }
    $imports = @()
    foreach ($line in $raw) {
        $text = [string]$line
        if ($text -match '^\s*DLL Name:\s*(\S+)\s*$') {
            $imports += $Matches[1]
        }
    }
    if ($imports.Count -eq 0) {
        throw "No DLL imports parsed from $Binary"
    }
    return $imports
}

function Assert-PeImports {
    param([string]$Binary, [string]$Label, [bool]$RequireSdk)
    $imports = Get-PeImports -Binary $Binary -ObjdumpPath $objdumpFull
    $system32 = Join-Path $env:SystemRoot 'System32'
    $forbidden = '^(?:libgcc_s.*|libstdc\+\+.*|libwinpthread.*|libssp.*|msys-.*|libiconv.*|libintl.*|zlib.*|libpng.*|libjpeg.*|libfreetype.*|libexpat.*|sqlite.*)\.dll$'
    $sdkImport = $false
    foreach ($dll in $imports) {
        if ($dll -match '[/\\]') {
            throw "Import contains a path separator in ${Label}: $dll"
        }
        if ($dll -match $forbidden) {
            throw "Unexpected non-system runtime import in ${Label}: $dll"
        }
        if ($dll -ieq 'libexreader.dll') {
            $sdkImport = $true
            continue
        }
        if ($dll -match '^(?:api-ms-win-|ext-ms-win-)[A-Za-z0-9-]+\.dll$') {
            continue
        }
        $systemPath = Join-Path $system32 $dll
        if (-not (Test-Path -LiteralPath $systemPath -PathType Leaf)) {
            throw "Missing or non-system runtime dependency in ${Label}: $dll"
        }
    }
    if ($RequireSdk -and -not $sdkImport) {
        throw "EXReader.exe does not import libexreader.dll"
    }
    return $imports
}

$zipLeaf = Split-Path -Leaf $zipFull
$shaText = (Get-Content -LiteralPath $shaFull -Raw).Trim()
if ($shaText -notmatch '^([0-9a-fA-F]{64})[ \t]+\*?(.+)$') {
    throw "Malformed .sha256 file: $shaFull"
}
$expectedZipHash = $Matches[1].ToLowerInvariant()
$shaName = $Matches[2].Trim()
if ($shaName -ne $zipLeaf) {
    throw "SHA-256 file names '$shaName', expected '$zipLeaf'"
}
$actualZipHash = (Get-FileHash -LiteralPath $zipFull -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actualZipHash -ne $expectedZipHash) {
    throw "ZIP SHA-256 mismatch: expected=$expectedZipHash actual=$actualZipHash"
}

$guideName = 'EXReader ' + [char]0x9605 + [char]0x8BFB + [char]0x6307 + [char]0x5357 + '.pdf'
$zipRoot = "EXReader-Desktop-$Version-Windows-x64"
$iconNames = @(
    '7z', 'aac', 'avif', 'azw', 'azw3', 'bmp', 'cbz', 'docx', 'epub', 'fb2',
    'fbz', 'flac', 'gif', 'htm', 'html', 'jpeg', 'jpg', 'kf8', 'm4a', 'm4b',
    'mobi', 'mp3', 'otc', 'otf', 'pdf', 'png', 'ppt', 'pptx', 'prc', 'rtf',
    'svg', 'tif', 'tiff', 'ttc', 'ttf', 'txt', 'wav', 'webp', 'xhtml', 'zip'
)
$expectedRelative = @(
    'EXReader.exe', 'libexreader.dll', 'README.md',
    "assets/$guideName", 'assets/EXReader.ico', 'assets/translate-offline.tsv',
    'assets/translate-offline-LICENSE.txt'
)
foreach ($icon in $iconNames) {
    $expectedRelative += "assets/file-icons/$icon.ico"
}
foreach ($name in $ExrExpectedFontSha256.Keys) {
    $expectedRelative += "assets/fonts/$name"
}
foreach ($name in $ExrExpectedLicenseSha256.Keys) {
    $expectedRelative += "licenses/$name"
}
if ($expectedRelative.Count -ne 75) {
    throw "Internal allowlist count mismatch: expected=75 actual=$($expectedRelative.Count)"
}
$expectedSet = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
$expectedEntries = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
foreach ($relative in $expectedRelative) {
    [void]$expectedSet.Add($relative)
    [void]$expectedEntries.Add("$zipRoot/$relative")
}

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($zipFull)
try {
    if ($archive.Entries.Count -ne $expectedEntries.Count) {
        throw "ZIP entry count mismatch: expected=$($expectedEntries.Count) actual=$($archive.Entries.Count)"
    }
    $seenEntries = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in $archive.Entries) {
        $name = $entry.FullName
        if ($name -match '\\' -or $name.StartsWith('/') -or $name -match '(^|/)\.\.(/|$)') {
            throw "Unsafe ZIP entry path: $name"
        }
        if (-not $seenEntries.Add($name)) {
            throw "Duplicate ZIP entry: $name"
        }
        if (-not $expectedEntries.Contains($name)) {
            throw "Unexpected ZIP entry: $name"
        }
        if ($entry.Length -le 0) {
            throw "Unexpected empty ZIP entry: $name"
        }
    }
    if ($seenEntries.Count -ne $expectedEntries.Count) {
        throw "ZIP entry set is incomplete: expected=$($expectedEntries.Count) actual=$($seenEntries.Count)"
    }
} finally {
    $archive.Dispose()
}

[IO.Compression.ZipFile]::ExtractToDirectory($zipFull, $extractDir)
$portableRoot = Join-Path $extractDir $zipRoot
if (-not (Test-Path -LiteralPath $portableRoot -PathType Container)) {
    throw "Extracted portable root is missing: $zipRoot"
}
$extractPrefix = $portableRoot.TrimEnd('\', '/') + '\'
$extractedFiles = @(Get-ChildItem -LiteralPath $portableRoot -Recurse -File -Force)
if ($extractedFiles.Count -ne $expectedRelative.Count) {
    throw "Extracted file count mismatch: expected=$($expectedRelative.Count) actual=$($extractedFiles.Count)"
}
foreach ($file in $extractedFiles) {
    if (($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Reparse point found in extracted portable: $($file.FullName)"
    }
    $relative = $file.FullName.Substring($extractPrefix.Length).Replace('\', '/')
    if (-not $expectedSet.Contains($relative)) {
        throw "Unexpected extracted file: $relative"
    }
    if ($file.Length -le 0) {
        throw "Extracted file is empty: $relative"
    }
}
if (Test-Path -LiteralPath (Join-Path $portableRoot 'data')) {
    throw 'Portable package contains a forbidden data directory.'
}

foreach ($binaryName in @('EXReader.exe', 'libexreader.dll')) {
    Assert-SameFile -Left (Join-Path $portableRoot $binaryName) -Right (Join-Path $binFull $binaryName) -Label "$binaryName vs staged build"
}
Assert-SameFile -Left (Join-Path $portableRoot 'README.md') -Right (Join-Path $repoFull 'apps\reader\desktop2\README.md') -Label 'README.md vs source'

$exePath = Join-Path $portableRoot 'EXReader.exe'
$dllPath = Join-Path $portableRoot 'libexreader.dll'
$versionInfo = (Get-Item -LiteralPath $exePath).VersionInfo
if ($versionInfo.ProductName -ne 'EXReader Desktop') {
    throw "EXReader.exe ProductName mismatch: $($versionInfo.ProductName)"
}
if ($versionInfo.ProductVersion -ne $Version) {
    throw "EXReader.exe ProductVersion mismatch: expected=$Version actual=$($versionInfo.ProductVersion)"
}
if ($versionInfo.FileVersion -ne "$Version.0" -and $versionInfo.FileVersion -ne $Version) {
    throw "EXReader.exe FileVersion mismatch: expected=$Version.0 actual=$($versionInfo.FileVersion)"
}
$signature = Get-AuthenticodeSignature -LiteralPath $exePath
$signatureStatus = [string]$signature.Status
[IO.File]::WriteAllText((Join-Path $evidenceFull 'authenticode-status.txt'), "$signatureStatus`n", $utf8NoBom)

foreach ($name in $ExrExpectedFontSha256.Keys) {
    Assert-FileSha256 -Path (Join-Path $portableRoot "assets\fonts\$name") -Expected $ExrExpectedFontSha256[$name] -Label "assets/fonts/$name"
}
foreach ($name in $ExrExpectedLicenseSha256.Keys) {
    Assert-FileSha256 -Path (Join-Path $portableRoot "licenses\$name") -Expected $ExrExpectedLicenseSha256[$name] -Label "licenses/$name"
}

Assert-SameFile -Left (Join-Path $portableRoot "assets\$guideName") -Right (Join-Path $repoFull "apps\reader\desktop2\assets\$guideName") -Label 'guide PDF vs source'
Assert-SameFile -Left (Join-Path $portableRoot 'assets\EXReader.ico') -Right (Join-Path $repoFull 'apps\reader\desktop2\assets\EXReader.ico') -Label 'application icon vs source'
Assert-SameFile -Left (Join-Path $portableRoot 'assets\translate-offline.tsv') -Right (Join-Path $repoFull 'apps\reader\desktop2\assets\translate-offline.tsv') -Label 'offline dictionary vs source'
Assert-SameFile -Left (Join-Path $portableRoot 'assets\translate-offline-LICENSE.txt') -Right (Join-Path $repoFull 'apps\reader\desktop2\assets\translate-offline-LICENSE.txt') -Label 'offline dictionary license vs source'
foreach ($icon in $iconNames) {
    Assert-SameFile -Left (Join-Path $portableRoot "assets\file-icons\$icon.ico") -Right (Join-Path $repoFull "apps\reader\file-icons\ico\$icon.ico") -Label "file icon $icon vs source"
}

$exeImports = Assert-PeImports -Binary $exePath -Label 'EXReader.exe' -RequireSdk $true
$dllImports = Assert-PeImports -Binary $dllPath -Label 'libexreader.dll' -RequireSdk $false

$fixtureInputs = [ordered]@{
    "guide PDF" = Join-Path $portableRoot "assets\$guideName"
    'sample.epub' = Join-Path $fixturesFull 'sample.epub'
    'rich.docx' = Join-Path $fixturesFull 'rich.docx'
    'cjk.ppt' = Join-Path $fixturesFull 'ppt-text\cjk.ppt'
    'standard.ppt' = Join-Path $fixturesFull 'ppt-shapes\standard.ppt'
    'hello.pptx' = Join-Path $fixturesFull 'pptx-text\hello.pptx'
    'comic.cbz' = Join-Path $fixturesFull 'comic.cbz'
    'sample.txt' = Join-Path $fixturesFull 'sample.txt'
    'sample.rtf' = Join-Path $fixturesFull 'sample.rtf'
    'sample.html' = Join-Path $fixturesFull 'sample.html'
    'rich.fb2' = Join-Path $fixturesFull 'rich.fb2'
    'sample.mobi' = Join-Path $fixturesFull 'sample.mobi'
    'kf8-basic.azw3' = Join-Path $fixturesFull 'kf8-basic.azw3'
    'cjk.pptx' = Join-Path $fixturesFull 'pptx-text\cjk.pptx'
    'sample.fb2' = Join-Path $fixturesFull 'sample.fb2'
    'pg2701.epub' = (Join-Path (Split-Path -Parent $fixturesFull) 'reading_real_e1\inputs\pg2701.epub')
}
foreach ($entry in $fixtureInputs.GetEnumerator()) {
    if (-not (Test-Path -LiteralPath $entry.Value -PathType Leaf)) {
        throw "Required acceptance input missing for $($entry.Key): $($entry.Value)"
    }
}

$acceptanceScript = Join-Path $repoFull 'apps\reader\desktop2\acceptance.ps1'
$pwshPath = (Get-Command pwsh -ErrorAction Stop).Source
$acceptanceLog = Join-Path $workFull 'acceptance-console.log'
$acceptanceExit = -1
Push-Location -LiteralPath $acceptanceCwd
try {
    $hasNativePref = Test-Path Variable:PSNativeCommandUseErrorActionPreference
    if ($hasNativePref) {
        $savedNativePref = $PSNativeCommandUseErrorActionPreference
        $PSNativeCommandUseErrorActionPreference = $false
    }
    try {
        & $pwshPath -NoProfile -File $acceptanceScript -Bin $portableRoot -Output $acceptanceOut -Fixtures $fixturesFull *>&1 | Tee-Object -FilePath $acceptanceLog
        $acceptanceExit = $LASTEXITCODE
    } finally {
        if ($hasNativePref) {
            $PSNativeCommandUseErrorActionPreference = $savedNativePref
        }
    }
} finally {
    Pop-Location
}
if ($acceptanceExit -ne 0) {
    throw "acceptance.ps1 failed with exit code $acceptanceExit; see $acceptanceLog"
}

$reportPath = Join-Path $acceptanceOut 'report.txt'
if (-not (Test-Path -LiteralPath $reportPath -PathType Leaf)) {
    throw "Acceptance report was not created: $reportPath"
}
$reportLines = @(Get-Content -LiteralPath $reportPath -Encoding UTF8)
if ($reportLines.Count -lt 3) {
    throw "Acceptance report is unexpectedly short: $reportPath"
}
$expectedFirst = "EXReader Desktop $Version, SDK 3.42.0, ABI 1"
if ($reportLines[0].Trim() -ne $expectedFirst) {
    throw "Acceptance report banner mismatch: expected='$expectedFirst' actual='$($reportLines[0].Trim())'"
}
if ($reportLines[-1].Trim() -ne 'Failures 0') {
    throw "Acceptance report does not end with Failures 0: actual='$($reportLines[-1].Trim())'"
}
$errors = @($reportLines | Where-Object { $_ -cmatch '^(FAIL |open status )' })
if ($errors.Count -ne 0) {
    throw "Acceptance report contains $($errors.Count) failure line(s)."
}
$checkingNames = @()
foreach ($line in $reportLines) {
    if ($line -match '^Checking (.+)$') {
        $checkingNames += $Matches[1]
    }
}
$expectedChecks = @(
    $guideName, 'sample.epub', 'rich.docx', 'cjk.ppt', 'standard.ppt',
    'hello.pptx', 'comic.cbz', 'sample.txt', 'sample.rtf', 'sample.html',
    'rich.fb2', 'sample.mobi', 'kf8-basic.azw3', 'cjk.pptx', 'article.HTM',
    'article.xhtml', 'book.KF8', 'book.PRC', 'book.azw', 'fiction.fb2.zip',
    'fiction.fbz', 'pg2701.epub'
)
if ($checkingNames.Count -ne 22) {
    throw "Acceptance input count mismatch: expected=22 actual=$($checkingNames.Count)"
}
for ($index = 0; $index -lt 22; $index++) {
    if ($checkingNames[$index] -ne $expectedChecks[$index]) {
        throw "Acceptance input order mismatch at $($index + 1): expected='$($expectedChecks[$index])' actual='$($checkingNames[$index])'"
    }
}
$passCount = @($reportLines | Where-Object { $_ -match '^PASS ' }).Count
if ($passCount -lt 700) {
    throw "Acceptance PASS count is unexpectedly low: expected>=700 actual=$passCount"
}
$requiredPasses = @(
    "PASS desktop reader $Version version is distinct from SDK 3.42.0",
    'PASS all 40 packaged file icons and primary PDF/EPUB assets present',
    'PASS compatible SDK',
    'PASS open long CJK+Latin EPUB with real reflow',
    'PASS bundled Noto Sans CJK SC independently shapes Chinese, Japanese and Hangul vertically',
    'PASS vertical EPUB upright CJK, Hangul and punctuation, sideways Latin without missing glyphs',
    'PASS vertical TXT continuous right-aligned columns and preserved source spacing',
    'PASS CBZ opens in Single page-at-a-time mode by default',
    'PASS open TXT text-flow document'
)
foreach ($required in $requiredPasses) {
    if ($reportLines -notcontains $required) {
        throw "Required acceptance line missing: $required"
    }
}
$reportHash = (Get-FileHash -LiteralPath $reportPath -Algorithm SHA256).Hash.ToLowerInvariant()
Copy-Item -LiteralPath $reportPath -Destination (Join-Path $evidenceFull 'acceptance-report.txt')
Copy-Item -LiteralPath $acceptanceLog -Destination (Join-Path $evidenceFull 'acceptance.log')

$selectedScreenshots = @(
    '05-cbz-dual-ltr.png',
    'flow-03-sepia.png',
    'view-01-panel.png', 'view-02-novel.png', 'view-07-comic.png',
    'vertical-epub.png', 'vertical-txt.png', 'vertical-dark-dpi.png', 'vertical-panel.png',
    'stats-home-light.png',
    'test-2-first.png',
    'test-7-first.png',
    'test-8-first.png'
)
foreach ($name in $selectedScreenshots) {
    $source = Join-Path $acceptanceOut $name
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Expected acceptance screenshot missing: $name"
    }
    Copy-Item -LiteralPath $source -Destination (Join-Path $evidenceShots $name)
}
Copy-Item -LiteralPath $assetVerificationFull -Destination (Join-Path $evidenceFull 'asset-verification.txt')
foreach ($logFile in (Get-ChildItem -LiteralPath $logsFull -File -Force)) {
    Copy-Item -LiteralPath $logFile.FullName -Destination (Join-Path $evidenceLogs $logFile.Name)
}

$verification = New-Object System.Collections.Generic.List[string]
$verification.Add('EXReader Desktop 2.0.0 portable verification')
$verification.Add("Package: $zipLeaf")
$verification.Add("Package SHA-256: $actualZipHash")
$verification.Add('Package entries: 75 allowlisted files; no extra files or data directory')
$verification.Add('Staged binary match: EXReader.exe and libexreader.dll equal build outputs')
$verification.Add("ProductName: $($versionInfo.ProductName)")
$verification.Add("ProductVersion: $($versionInfo.ProductVersion)")
$verification.Add("FileVersion: $($versionInfo.FileVersion)")
$verification.Add("Authenticode status: $signatureStatus")
$verification.Add('')
$verification.Add('EXReader.exe imports:')
foreach ($dll in $exeImports) {
    $verification.Add("  $dll")
}
$verification.Add('libexreader.dll imports:')
foreach ($dll in $dllImports) {
    $verification.Add("  $dll")
}
$verification.Add('')
$verification.Add("Acceptance exit code: $acceptanceExit")
$verification.Add("Acceptance report SHA-256: $reportHash")
$verification.Add("Acceptance inputs: $($checkingNames.Count)")
$verification.Add("Acceptance PASS lines: $passCount")
$verification.Add('Acceptance final line: Failures 0')
$verification.Add('Evidence screenshots: ' + ($selectedScreenshots -join ', '))
$verification.Add('')
$verification.Add('Acceptance input fixture SHA-256:')
foreach ($entry in $fixtureInputs.GetEnumerator()) {
    $hash = (Get-FileHash -LiteralPath $entry.Value -Algorithm SHA256).Hash.ToLowerInvariant()
    $verification.Add("  $hash  $($entry.Key)")
}
if (Test-Path -LiteralPath (Join-Path $acceptanceOut 'copies') -PathType Container) {
    $verification.Add('')
    $verification.Add('Generated acceptance alias SHA-256:')
    foreach ($copy in (Get-ChildItem -LiteralPath (Join-Path $acceptanceOut 'copies') -File | Sort-Object Name)) {
        $hash = (Get-FileHash -LiteralPath $copy.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $verification.Add("  $hash  $($copy.Name)")
    }
}
[IO.File]::WriteAllText((Join-Path $evidenceFull 'verification.txt'), (($verification -join "`n") + "`n"), $utf8NoBom)

Write-Host "Verified portable archive: $zipLeaf ($actualZipHash)"
Write-Host "PE imports verified; Authenticode status: $signatureStatus"
Write-Host "Full acceptance passed: $($checkingNames.Count) inputs, $passCount PASS lines, Failures 0, exit $acceptanceExit"

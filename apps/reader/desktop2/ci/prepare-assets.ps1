# SPDX-License-Identifier: MIT
# Download and verify pinned public font/license inputs, then stage the exact
# 24 font/license files and 4 license files required by package-portable.ps1.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$OutputDir,
    [Parameter(Mandatory = $true)][string]$DownloadDir,
    [string]$RepoRoot = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

if (-not $RepoRoot) {
    $RepoRoot = Join-Path $PSScriptRoot '../../../..'
}
$repoFull = (Resolve-Path -LiteralPath $RepoRoot).Path.TrimEnd('\', '/')
$outFull = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir))
$dlFull = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($DownloadDir))

if (Test-Path -LiteralPath $outFull) {
    throw "OutputDir must be a fresh path: $OutputDir"
}
if (-not (Test-Path -LiteralPath $dlFull)) {
    New-Item -ItemType Directory -Path $dlFull | Out-Null
}
$dlFull = (Resolve-Path -LiteralPath $dlFull).Path.TrimEnd('\', '/')
New-Item -ItemType Directory -Path $outFull | Out-Null
$fontDir = Join-Path $outFull 'fonts'
$licenseDir = Join-Path $outFull 'licenses'
New-Item -ItemType Directory -Path $fontDir | Out-Null
New-Item -ItemType Directory -Path $licenseDir | Out-Null

. (Join-Path $PSScriptRoot 'asset-pins.ps1')

function Assert-BytesSha256 {
    param([byte[]]$Bytes, [string]$Expected, [string]$Label)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $actual = ([BitConverter]::ToString($sha.ComputeHash($Bytes))).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
    if ($actual -ne $Expected.ToLowerInvariant()) {
        throw "SHA-256 mismatch for ${Label}: expected=$($Expected.ToLowerInvariant()) actual=$actual"
    }
}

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

function Get-VerifiedDownload {
    param([string]$Url, [string]$Name, [string]$Sha256 = '', [string]$Sha512 = '')
    $destination = Join-Path $dlFull $Name
    if (-not (Test-Path -LiteralPath $destination -PathType Leaf)) {
        Write-Host "Downloading $Url"
        for ($attempt = 1; $attempt -le 3; $attempt++) {
            try {
                Invoke-WebRequest -Uri $Url -OutFile $destination -UseBasicParsing -TimeoutSec 180
                break
            } catch {
                if ($attempt -eq 3) {
                    throw "Download failed for ${Name}: $($_.Exception.Message)"
                }
                Write-Warning "Download attempt $attempt failed for ${Name}; retrying."
                Start-Sleep -Seconds 2
            }
        }
    } else {
        Write-Host "Using cached download $Name"
    }
    if ($Sha256) {
        Assert-FileSha256 -Path $destination -Expected $Sha256 -Label $Name
    }
    if ($Sha512) {
        $sha = [Security.Cryptography.SHA512]::Create()
        try {
            $actual512 = [Convert]::ToBase64String($sha.ComputeHash([IO.File]::ReadAllBytes($destination)))
        } finally {
            $sha.Dispose()
        }
        if ($actual512 -ne $Sha512) {
            throw "SHA-512 mismatch for ${Name}: expected=$Sha512 actual=$actual512"
        }
    }
    return $destination
}

function Join-BytesToFile {
    param([string]$Path, [object[]]$Chunks, [string]$Expected, [string]$Label)
    $stream = New-Object System.IO.MemoryStream
    try {
        foreach ($chunk in $Chunks) {
            $bytes = [byte[]]$chunk
            $stream.Write($bytes, 0, $bytes.Length)
        }
        $data = $stream.ToArray()
    } finally {
        $stream.Dispose()
    }
    Assert-BytesSha256 -Bytes $data -Expected $Expected -Label $Label
    [IO.File]::WriteAllBytes($Path, $data)
}

$pdfjsArchive = Get-VerifiedDownload -Url $ExrPdfjsUrl -Name "pdfjs-dist-$ExrPdfjsVersion.tgz" -Sha256 $ExrPdfjsSha256 -Sha512 $ExrPdfjsSha512
$tar = Get-Command tar.exe -ErrorAction SilentlyContinue
if (-not $tar) {
    throw 'tar.exe is required to extract the pinned pdfjs-dist archive.'
}
$extractDir = Join-Path $dlFull ('pdfjs-standard-fonts-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $extractDir | Out-Null
$members = @()
foreach ($name in $ExrPdfjsFiles.Keys) {
    $members += "package/standard_fonts/$name"
}
& $tar.Source -xzf $pdfjsArchive -C $extractDir @members
if ($LASTEXITCODE -ne 0) {
    throw "tar.exe failed to extract the pdfjs-dist archive (exit $LASTEXITCODE)."
}
$pdfjsDir = Join-Path $extractDir 'package\standard_fonts'
foreach ($name in $ExrPdfjsFiles.Keys) {
    $source = Join-Path $pdfjsDir $name
    Assert-FileSha256 -Path $source -Expected $ExrPdfjsFiles[$name] -Label "pdfjs-dist/$name"
    Copy-Item -LiteralPath $source -Destination (Join-Path $fontDir $name)
}

$fontAwesomeFont = Get-VerifiedDownload -Url $ExrFontAwesomeFontUrl -Name "FontAwesome-$ExrFontAwesomeCommit.otf" -Sha256 $ExrFontAwesomeFontSha256
$fontAwesomeLicense = Get-VerifiedDownload -Url $ExrFontAwesomeLicenseUrl -Name "FontAwesome-$ExrFontAwesomeCommit-LICENSE.txt" -Sha256 $ExrFontAwesomeLicenseSha256
Copy-Item -LiteralPath $fontAwesomeFont -Destination (Join-Path $fontDir 'FontAwesome5Free-Solid.otf')

$spdxJsonPath = Get-VerifiedDownload -Url $ExrSpdxOflUrl -Name 'OFL-1.1.json'
$spdxJsonText = [IO.File]::ReadAllText($spdxJsonPath, [Text.Encoding]::UTF8)
$spdxJson = $spdxJsonText | ConvertFrom-Json
$oflText = [string]$spdxJson.licenseText
if (-not $oflText) {
    throw 'SPDX OFL-1.1 JSON has no licenseText field.'
}
$utf8 = New-Object System.Text.UTF8Encoding($false)
$oflBytes = $utf8.GetBytes($oflText)
Assert-BytesSha256 -Bytes $oflBytes -Expected $ExrSpdxOflTextSha256 -Label 'SPDX OFL-1.1 licenseText'

$faHeader = $utf8.GetBytes(
    "Copyright (c) Font Awesome`n" +
    "Font Awesome 5 Free Solid, 5.15.4. Original, unmodified font.`n" +
    "https://github.com/FortAwesome/Font-Awesome/blob/5.15.4/otfs/Font%20Awesome%205%20Free-Solid-900.otf`n`n")
$faUpstream = [IO.File]::ReadAllBytes($fontAwesomeLicense)
Join-BytesToFile -Path (Join-Path $fontDir 'LICENSE_FONTAWESOME') `
    -Chunks @($faHeader, $faUpstream, $utf8.GetBytes("`n"), $oflBytes) `
    -Expected $ExrFontAwesomeLicenseComposedSha256 -Label 'LICENSE_FONTAWESOME'

$cjkFiles = [ordered]@{
    'NotoSansCJKsc-Regular.otf' = 'OTF/SimplifiedChinese/NotoSansCJKsc-Regular.otf'
    'NotoSansCJK-OFL.txt' = 'LICENSE'
}
foreach ($name in $cjkFiles.Keys) {
    $source = Get-VerifiedDownload -Url "$ExrCjkBase/$($cjkFiles[$name])" -Name "$ExrCjkCommit-$name" -Sha256 $ExrExpectedFontSha256[$name]
    Copy-Item -LiteralPath $source -Destination (Join-Path $fontDir $name)
}

$robotoFont = Get-VerifiedDownload -Url $ExrRobotoFontUrl -Name "Roboto-$ExrRobotoCommit-Regular.ttf" -Sha256 $ExrRobotoFontSha256
$robotoLicense = Get-VerifiedDownload -Url $ExrRobotoLicenseUrl -Name "Roboto-$ExrRobotoCommit-LICENSE.txt" -Sha256 $ExrRobotoLicenseSha256
Copy-Item -LiteralPath $robotoFont -Destination (Join-Path $fontDir 'Roboto-Regular.ttf')
$roHeader = $utf8.GetBytes(
    "Copyright 2015 Google Inc. All Rights Reserved.`n" +
    "Roboto Regular, 2.001047. Original, unmodified font.`n" +
    "https://github.com/googlefonts/roboto-2/blob/main/src/hinted/Roboto-Regular.ttf`n`n")
$roUpstream = [IO.File]::ReadAllBytes($robotoLicense)
Join-BytesToFile -Path (Join-Path $fontDir 'LICENSE_ROBOTO') `
    -Chunks @($roHeader, $roUpstream) `
    -Expected $ExrRobotoLicenseComposedSha256 -Label 'LICENSE_ROBOTO'

foreach ($relative in $ExrRepoInputSha256.Keys) {
    $source = Join-Path $repoFull ($relative -replace '/', '\')
    Assert-FileSha256 -Path $source -Expected $ExrRepoInputSha256[$relative] -Label $relative
}
Copy-Item -LiteralPath (Join-Path $repoFull 'bindings\assets\NotoSans-Regular.ttf') -Destination (Join-Path $fontDir 'NotoSans-Regular.ttf')
Copy-Item -LiteralPath (Join-Path $repoFull 'bindings\assets\NotoSans-OFL.txt') -Destination (Join-Path $fontDir 'NotoSans-OFL.txt')
Copy-Item -LiteralPath (Join-Path $repoFull 'LICENSE') -Destination (Join-Path $licenseDir 'LICENSE')
Copy-Item -LiteralPath (Join-Path $repoFull 'LICENSE') -Destination (Join-Path $licenseDir 'EXReader.txt')
Copy-Item -LiteralPath (Join-Path $repoFull 'THIRD_PARTY_NOTICES.md') -Destination (Join-Path $licenseDir 'THIRD_PARTY_NOTICES.md')
Copy-Item -LiteralPath (Join-Path $repoFull 'showcase\runtime\notices.zip') -Destination (Join-Path $licenseDir 'notices.zip')

function Assert-ExactDirectory {
    param([string]$Directory, [object]$ExpectedHashes, [string]$Label)
    $expectedNames = @($ExpectedHashes.Keys | Sort-Object)
    $actualFiles = @(Get-ChildItem -LiteralPath $Directory -File -Force | Sort-Object Name)
    $actualDirs = @(Get-ChildItem -LiteralPath $Directory -Directory -Force)
    if ($actualDirs.Count -ne 0) {
        throw "Unexpected subdirectory in ${Label}: $($actualDirs[0].Name)"
    }
    if ($actualFiles.Count -ne $expectedNames.Count) {
        throw "File count mismatch in ${Label}: expected=$($expectedNames.Count) actual=$($actualFiles.Count)"
    }
    foreach ($name in $expectedNames) {
        Assert-FileSha256 -Path (Join-Path $Directory $name) -Expected $ExpectedHashes[$name] -Label "$Label/$name"
    }
    foreach ($file in $actualFiles) {
        if (-not $ExpectedHashes.Contains($file.Name)) {
            throw "Unexpected file in ${Label}: $($file.Name)"
        }
    }
}

Assert-ExactDirectory -Directory $fontDir -ExpectedHashes $ExrExpectedFontSha256 -Label 'assets/fonts'
Assert-ExactDirectory -Directory $licenseDir -ExpectedHashes $ExrExpectedLicenseSha256 -Label 'licenses'

$verification = New-Object System.Collections.Generic.List[string]
$verification.Add('EXReader Desktop 2.0.0 public asset verification')
$verification.Add("pdfjs-dist $ExrPdfjsVersion sha256=$ExrPdfjsSha256")
$verification.Add("FontAwesome Free 5.15.4 commit=$ExrFontAwesomeCommit font_sha256=$ExrFontAwesomeFontSha256")
$verification.Add("Noto Sans CJK SC commit=$ExrCjkCommit")
$verification.Add("Roboto v2.001047 commit=$ExrRobotoCommit font_sha256=$ExrRobotoFontSha256")
$verification.Add("SPDX OFL-1.1 licenseText sha256=$ExrSpdxOflTextSha256")
$verification.Add('')
foreach ($name in ($ExrExpectedFontSha256.Keys | Sort-Object)) {
    $verification.Add("$($ExrExpectedFontSha256[$name])  assets/fonts/$name")
}
foreach ($name in ($ExrExpectedLicenseSha256.Keys | Sort-Object)) {
    $verification.Add("$($ExrExpectedLicenseSha256[$name])  licenses/$name")
}
$verificationPath = Join-Path $outFull 'asset-verification.txt'
[IO.File]::WriteAllText($verificationPath, (($verification -join "`n") + "`n"), [Text.Encoding]::ASCII)

Write-Host "Staged 24 verified font assets and 4 verified licenses under $outFull"
Write-Host "Asset verification: $verificationPath"

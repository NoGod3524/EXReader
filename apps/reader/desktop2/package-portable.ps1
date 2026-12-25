# SPDX-License-Identifier: MIT
# Build the portable EXReader Desktop 2.0 ZIP from an allowlist only.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Bin,
    [Parameter(Mandatory = $true)][string]$OutputDir,
    [string]$Version = '2.0.0',
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "Version must use MAJOR.MINOR.PATCH form: $Version"
}

$binFull = (Resolve-Path -LiteralPath $Bin).Path.TrimEnd('\', '/')
if (-not (Test-Path -LiteralPath $binFull -PathType Container)) {
    throw "Bin directory not found: $Bin"
}

$outFull = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
if (Test-Path -LiteralPath $outFull) {
    if (-not (Test-Path -LiteralPath $outFull -PathType Container)) {
        throw "OutputDir exists and is not a directory: $OutputDir"
    }
    $outFull = (Resolve-Path -LiteralPath $outFull).Path.TrimEnd('\', '/')
} else {
    New-Item -ItemType Directory -Path $outFull | Out-Null
    $outFull = (Resolve-Path -LiteralPath $outFull).Path.TrimEnd('\', '/')
}

$zipName = "EXReader-Desktop-$Version-Windows-x64.zip"
$zipRoot = "EXReader-Desktop-$Version-Windows-x64"
$zipPath = Join-Path $outFull $zipName
$shaPath = "$zipPath.sha256"
if ((Test-Path -LiteralPath $zipPath) -and -not $Force) {
    throw "Output already exists (pass -Force to replace it): $zipPath"
}
if ((Test-Path -LiteralPath $shaPath) -and -not $Force) {
    throw "SHA256 file already exists (pass -Force to replace it): $shaPath"
}
if ((Test-Path -LiteralPath $zipPath -PathType Container) -or
    (Test-Path -LiteralPath $shaPath -PathType Container)) {
    throw 'Output path must be a file, not a directory.'
}

# The reading guide filename is built from code points so this script remains
# pure ASCII and behaves identically in Windows PowerShell 5.1 and PowerShell 7.
$guideName = 'EXReader ' + [char]0x9605 + [char]0x8BFB + [char]0x6307 + [char]0x5357 + '.pdf'

$topFiles = @('EXReader.exe', 'libexreader.dll', 'README.md')
$assetFiles = @(
    "assets/$guideName",
    'assets/EXReader.ico',
    'assets/translate-offline.tsv',
    'assets/translate-offline-LICENSE.txt'
)
$iconNames = @(
    '7z', 'aac', 'avif', 'azw', 'azw3', 'bmp', 'cbz', 'docx', 'epub', 'fb2',
    'fbz', 'flac', 'gif', 'htm', 'html', 'jpeg', 'jpg', 'kf8', 'm4a', 'm4b',
    'mobi', 'mp3', 'otc', 'otf', 'pdf', 'png', 'ppt', 'pptx', 'prc', 'rtf',
    'svg', 'tif', 'tiff', 'ttc', 'ttf', 'txt', 'wav', 'webp', 'xhtml', 'zip'
)
$iconFiles = @($iconNames | ForEach-Object { "assets/file-icons/$_.ico" })
$fontFiles = @(
    'FontAwesome5Free-Solid.otf', 'FoxitDingbats.pfb', 'FoxitFixed.pfb',
    'FoxitFixedBold.pfb', 'FoxitFixedBoldItalic.pfb', 'FoxitFixedItalic.pfb',
    'FoxitSerif.pfb', 'FoxitSerifBold.pfb', 'FoxitSerifBoldItalic.pfb',
    'FoxitSerifItalic.pfb', 'FoxitSymbol.pfb', 'LiberationSans-Bold.ttf',
    'LiberationSans-BoldItalic.ttf', 'LiberationSans-Italic.ttf',
    'LiberationSans-Regular.ttf', 'LICENSE_FONTAWESOME', 'LICENSE_FOXIT',
    'LICENSE_LIBERATION', 'LICENSE_ROBOTO', 'NotoSans-OFL.txt',
    'NotoSans-Regular.ttf', 'NotoSansCJKsc-Regular.otf', 'NotoSansCJK-OFL.txt', 'Roboto-Regular.ttf'
) | ForEach-Object { "assets/fonts/$_" }
$licenseFiles = @(
    'licenses/EXReader.txt',
    'licenses/LICENSE',
    'licenses/notices.zip',
    'licenses/THIRD_PARTY_NOTICES.md'
)

$allow = @($topFiles + $assetFiles + $iconFiles + $fontFiles + $licenseFiles)
if ($allow.Count -ne 75) {
    throw "Internal allowlist mismatch: expected 75 files, got $($allow.Count)"
}
if (@($iconFiles).Count -ne 40) {
    throw "Internal allowlist mismatch: expected 40 file icons, got $(@($iconFiles).Count)"
}
if (@($allow | Sort-Object -Unique).Count -ne $allow.Count) {
    throw 'Internal allowlist contains duplicate entries.'
}

$caseInsensitive = [StringComparer]::OrdinalIgnoreCase
$allowedSet = [System.Collections.Generic.HashSet[string]]::new($caseInsensitive)
foreach ($relative in $allow) {
    [void]$allowedSet.Add(($relative -replace '\\', '/'))
}

$rootPrefix = $binFull + [IO.Path]::DirectorySeparatorChar
$checkedDirs = [System.Collections.Generic.HashSet[string]]::new($caseInsensitive)
$files = [System.Collections.Generic.List[object]]::new()
foreach ($relative in $allow) {
    $nativeRelative = $relative -replace '/', '\'
    $source = [IO.Path]::GetFullPath([IO.Path]::Combine($binFull, $nativeRelative))
    if (-not $source.StartsWith($rootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Path escapes Bin directory: $relative"
    }
    $dir = [IO.Path]::GetDirectoryName($source)
    while ($dir -and $dir.Length -gt $binFull.Length -and $dir.StartsWith($rootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        if ($checkedDirs.Add($dir)) {
            $dirItem = Get-Item -LiteralPath $dir
            if (($dirItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Refusing reparse-point directory in staging: $dir"
            }
        }
        $dir = [IO.Path]::GetDirectoryName($dir)
    }
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Required allowlisted file is missing: $relative"
    }
    $item = Get-Item -LiteralPath $source
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing reparse-point file in staging: $relative"
    }
    if ($item.Length -le 0) {
        throw "Required allowlisted file is empty: $relative"
    }
    $files.Add([pscustomobject]@{
        Relative = ($relative -replace '\\', '/')
        Source = $source
        Length = [int64]$item.Length
    })
}

$exeItem = Get-Item -LiteralPath (Join-Path $binFull 'EXReader.exe')
$versionInfo = $exeItem.VersionInfo
$fileVersionOk = ($versionInfo.FileVersion -eq $Version) -or ($versionInfo.FileVersion -eq "${Version}.0")
if (-not $fileVersionOk -or $versionInfo.ProductVersion -ne $Version) {
    throw "EXReader.exe version resource mismatch: FileVersion=$($versionInfo.FileVersion) ProductVersion=$($versionInfo.ProductVersion), expected $Version"
}
if ($versionInfo.ProductName -ne 'EXReader Desktop') {
    throw "EXReader.exe ProductName mismatch: $($versionInfo.ProductName)"
}

$textPattern = '(?i)(?:[A-Z]:\\Users\\|/Users/|EXReader-Desktop2-qa)'
foreach ($entry in $files) {
    $ext = [IO.Path]::GetExtension($entry.Source).ToLowerInvariant()
    if ($ext -in @('.md', '.txt', '.tsv')) {
        $text = [IO.File]::ReadAllText($entry.Source, [Text.Encoding]::UTF8)
        if ($text -match $textPattern) {
            throw "Shipped text contains a local absolute path or QA path: $($entry.Relative)"
        }
    }
}

# Inspect the same bytes being packaged. ASCII preserves the drive prefix in
# UTF-8 and all NULs in UTF-16LE, even at odd offsets in a PE section. Match
# only drive-rooted profile paths, not URLs, compiler include dirs or test paths.
$profileMarker = [regex]::new(
    '(?:(?<=[A-Za-z]):[\\/]+Users[\\/]|(?<=[A-Za-z]\x00):\x00(?:[\\/]\x00)+U\x00s\x00e\x00r\x00s\x00[\\/]\x00)',
    [Text.RegularExpressions.RegexOptions]'IgnoreCase, CultureInvariant'
)
$wideUsers = [Text.Encoding]::ASCII.GetString([Text.Encoding]::Unicode.GetBytes('Users'))
function Copy-CheckedReaderBinary([IO.Stream]$SourceStream, [IO.Stream]$Destination, [string]$RelativeName) {
    $buffer = [byte[]]::new(512KB)
    $tail = ''
    while (($read = $SourceStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
        $block = $tail + [Text.Encoding]::ASCII.GetString($buffer, 0, $read)
        if (($block.IndexOf('Users', [StringComparison]::OrdinalIgnoreCase) -ge 0 -or
             $block.IndexOf($wideUsers, [StringComparison]::OrdinalIgnoreCase) -ge 0) -and
            $profileMarker.IsMatch($block)) {
            throw "Shipped binary contains a Windows user profile path: $RelativeName"
        }
        $tail = $block.Substring([Math]::Max(0, $block.Length - 128))
        $Destination.Write($buffer, 0, $read)
    }
}

$extraFiles = [System.Collections.Generic.List[string]]::new()
foreach ($item in Get-ChildItem -LiteralPath $binFull -Recurse -File -Force) {
    $relative = $item.FullName.Substring($rootPrefix.Length) -replace '\\', '/'
    if (-not $allowedSet.Contains($relative)) {
        $extraFiles.Add($relative)
    }
}
if ($extraFiles.Count -gt 0) {
    $preview = ($extraFiles | Select-Object -First 8) -join ', '
    $suffix = if ($extraFiles.Count -gt 8) { ', ...' } else { '' }
    Write-Warning ("Excluded {0} non-allowlisted file(s) from bin: {1}{2}" -f $extraFiles.Count, $preview, $suffix)
}
if (Test-Path -LiteralPath (Join-Path $binFull 'data')) {
    Write-Warning 'bin contains a data directory; it is excluded from the portable package.'
}

$stamp = [DateTimeOffset]::new(2020, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
$nonce = [guid]::NewGuid().ToString('N')
$tempZip = Join-Path $outFull (".$zipName.$PID.$nonce.tmp")
$tempSha = Join-Path $outFull (".$zipName.$PID.$nonce.sha.tmp")

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

try {
    $archive = [IO.Compression.ZipFile]::Open($tempZip, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entry in $files) {
            $entryName = "$zipRoot/$($entry.Relative)"
            $zipEntry = $archive.CreateEntry($entryName, [IO.Compression.CompressionLevel]::Optimal)
            $zipEntry.LastWriteTime = $stamp
            $input = [IO.File]::OpenRead($entry.Source)
            $output = $zipEntry.Open()
            try {
                if ($entry.Relative -in @('EXReader.exe', 'libexreader.dll')) {
                    Copy-CheckedReaderBinary $input $output $entry.Relative
                } else {
                    $input.CopyTo($output)
                }
            } finally {
                $output.Dispose()
                $input.Dispose()
            }
        }
    } finally {
        $archive.Dispose()
    }

    # Verify the archive contains exactly the allowlist with identical bytes.
    $parsedExpected = [System.Collections.Generic.HashSet[string]]::new($caseInsensitive)
    foreach ($entry in $files) {
        [void]$parsedExpected.Add("$zipRoot/$($entry.Relative)")
    }
    $archive = [IO.Compression.ZipFile]::OpenRead($tempZip)
    try {
        $seen = [System.Collections.Generic.HashSet[string]]::new($caseInsensitive)
        foreach ($zipEntry in $archive.Entries) {
            if (-not $seen.Add($zipEntry.FullName)) {
                throw "Duplicate ZIP entry: $($zipEntry.FullName)"
            }
            if (-not $parsedExpected.Contains($zipEntry.FullName)) {
                throw "Unexpected ZIP entry: $($zipEntry.FullName)"
            }
        }
        if ($seen.Count -ne $files.Count) {
            throw "ZIP entry count mismatch: $($seen.Count) != $($files.Count)"
        }
        foreach ($entry in $files) {
            $entryName = "$zipRoot/$($entry.Relative)"
            $zipEntry = $archive.GetEntry($entryName)
            if ($null -eq $zipEntry -or $zipEntry.Length -ne $entry.Length) {
                throw "ZIP entry length mismatch: $entryName"
            }
            $stream = $zipEntry.Open()
            try {
                $packedHash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
            } finally {
                $stream.Dispose()
            }
            $sourceHash = (Get-FileHash -LiteralPath $entry.Source -Algorithm SHA256).Hash
            if ($packedHash -ne $sourceHash) {
                throw "ZIP entry hash mismatch: $entryName"
            }
        }
    } finally {
        $archive.Dispose()
    }

    $zipHash = (Get-FileHash -LiteralPath $tempZip -Algorithm SHA256).Hash
    $zipLength = (Get-Item -LiteralPath $tempZip).Length
    [IO.File]::Copy($tempZip, $zipPath, $true)
    [IO.File]::WriteAllText($tempSha, "$zipHash  $zipName`r`n", [Text.Encoding]::ASCII)
    [IO.File]::Copy($tempSha, $shaPath, $true)
} finally {
    if (Test-Path -LiteralPath $tempZip) { Remove-Item -LiteralPath $tempZip -Force }
    if (Test-Path -LiteralPath $tempSha) { Remove-Item -LiteralPath $tempSha -Force }
}

$signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $binFull 'EXReader.exe')
if ($signature.Status -ne 'Valid') {
    Write-Warning "EXReader.exe is not Authenticode-signed (status: $($signature.Status)); this script never signs or deploys."
}

Write-Host ("Packaged {0} allowlisted files ({1:N0} bytes uncompressed)." -f $files.Count, (($files | Measure-Object -Property Length -Sum).Sum))
Write-Host ("ZIP: {0} ({1:N0} bytes)" -f $zipPath, $zipLength)
Write-Host ("SHA256: {0}" -f $zipHash)
Write-Host ("SHA256 file: {0}" -f $shaPath)

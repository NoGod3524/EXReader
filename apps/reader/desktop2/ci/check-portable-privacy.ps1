# SPDX-License-Identifier: MIT
# Exercise the real packager against an existing clean staging directory.
# Mutations are confined to a fresh copy of its allowlisted archive.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Bin,
    [Parameter(Mandatory)][string]$Scratch
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$pack = Join-Path $PSScriptRoot '..\package-portable.ps1'
$binRoot = (Resolve-Path -LiteralPath $Bin).Path.TrimEnd('\')
$root = [IO.Path]::GetFullPath($Scratch)
if ((Test-Path -LiteralPath $root) -or $root.StartsWith("$binRoot\", [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Provide a fresh scratch directory outside Bin.'
}
$null = New-Item -ItemType Directory -Path $root
$prefix = 'EXReader-Desktop-2.0.0-Windows-x64'
& $pack -Bin $binRoot -OutputDir "$root\positive"
[IO.Compression.ZipFile]::ExtractToDirectory("$root\positive\$prefix.zip", "$root\copy")
$copy = "$root\copy\$prefix"
$exe = 'EXReader.exe'
$dll = 'libexreader.dll'
$utf8 = [Text.Encoding]::UTF8
$utf16 = [Text.Encoding]::Unicode
$synthetic = 'Q:' + '\uSeRs/' + 'synthetic-' + [char]0x4e66 + '\build\sample.c'
$cases = @(
    @{ Name='ascii'; File=$exe; Encoding=[Text.Encoding]::ASCII; Text=$synthetic.Replace('/', '\'); Odd=0 },
    @{ Name='utf8'; File=$dll; Encoding=$utf8; Text=$synthetic.Replace('\', '/'); Odd=1 },
    @{ Name='utf16-even'; File=$exe; Encoding=$utf16; Text=$synthetic; Odd=0 },
    @{ Name='utf16-odd'; File=$dll; Encoding=$utf16; Text=$synthetic.Replace('\uSeRs/', '/Users\'); Odd=1 }
)
foreach ($case in $cases) {
    $path = Join-Path $copy $case.File
    $original = (Get-Item -LiteralPath $path).Length
    $stream = [IO.File]::OpenWrite($path)
    try {
        # Split the profile prefix across a read boundary, at either alignment.
        $stream.Position = ([Math]::Ceiling(($original + 16) / 512KB) * 512KB) - 6 + $case.Odd
        $bytes = $case.Encoding.GetBytes($case.Text)
        $stream.Write($bytes, 0, $bytes.Length)
    } finally { $stream.Dispose() }
    $outDir = Join-Path $root $case.Name
    try {
        & $pack -Bin $copy -OutputDir $outDir
        throw 'Synthetic profile marker was accepted'
    } catch {
        if ($_.Exception.Message -cne "Shipped binary contains a Windows user profile path: $($case.File)") {
            throw 'Unexpected rejection or unsafe diagnostic'
        }
    }
    if (Get-ChildItem -LiteralPath $outDir -File -Force) { throw 'Rejected package left output files' }
    [IO.File]::Copy((Join-Path $binRoot $case.File), $path, $true)
    Write-Output "PASS rejected $($case.Name) without revealing profile text"
}
# Ordinary include strings, URI paths and lookalike component names are safe.
$safe = 'Q:/toolchain/include/c++/vector https://example.invalid/Users/list Q:\Userspace\header.h'
[IO.File]::AppendAllText("$copy\$exe", $safe, $utf16)
[IO.File]::AppendAllText("$copy\$dll", $safe, $utf8)
& $pack -Bin $copy -OutputDir "$root\ordinary"
Write-Output 'PASS packaged ordinary runtime includes and non-profile strings'

# SPDX-License-Identifier: MIT
# Requires a completed Release build with EXR_BUILD_DX_BINDINGS and a private venv.
[CmdletBinding()]
param(
  [Parameter(Mandatory)][string]$Build,
  [Parameter(Mandatory)][string]$Output,
  [Parameter(Mandatory)][string]$Python,
  [Parameter(Mandatory)][string]$NativeCommit
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$env:CMAKE_GENERATOR = 'Ninja'
$env:PYTHONUTF8 = '1'
$env:PYTHONDONTWRITEBYTECODE = '1'
$env:EXREADER_NODE_NATIVE_DIR = $null
$Build = (Resolve-Path -LiteralPath $Build).Path
$Python = (Resolve-Path -LiteralPath $Python).Path
& $Python -c "import sys; sys.exit('Supply a disposable venv interpreter') if sys.prefix == sys.base_prefix else None"
$Output = [IO.Path]::GetFullPath($Output)
$dist = Join-Path $Output 'dist'
$client = Join-Path $Output ('client-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $client | Out-Null
Push-Location "$PSScriptRoot/../.."
try {
  $nativeSha = git rev-parse --verify "$NativeCommit^{commit}"
  $headSha = git rev-parse HEAD
  git diff --exit-code $nativeSha -- src include CMakeLists.txt cmake bindings/node/bridge.c bindings/python/pdf_outline.c
  git diff --exit-code HEAD -- bindings/node bindings/python tools/release tools/release_candidate
  $argsCommon = @('--build-dir', $Build, '--output-dir', $dist, '--reuse-build')
  & $Python tools/release/package-sdk.py @argsCommon > "$Output/sdk.log"
  & $Python bindings/python/build_wheel.py @argsCommon > "$Output/wheel.log"
  & $Python bindings/node/build_package.py @argsCommon --test > "$Output/node.log"
  $wheels = @(Get-ChildItem -LiteralPath $dist -Filter '*.whl')
  if ($wheels.Count -ne 1) { throw 'Expected a single wheel' }
  & $Python -m twine check --strict $wheels[0].FullName
  & $Python -m pip install --no-index --no-deps --force-reinstall $wheels[0].FullName
  & $Python -m pytest -q -p no:cacheprovider bindings/python/tests > "$Output/python-tests.log"
  & $Python tools/check_sdk_docs.py --binary "$Build/libexreader.dll" > "$Output/abi.json"
  & $Python tools/release/verify-dx.py --dist $dist --work-dir "$Output/consumers" > "$Output/dx.json"
  $version = (Get-Content -LiteralPath VERSION -Raw).Trim()
  $package = "$dist/win-x64/exreader-$version.tgz"
  npm.cmd install --prefix $client --offline --no-fund --no-audit --ignore-scripts $package
  node tools/release_candidate/node-cost.mjs $client > "$Output/node-cost.json"
  $hashes = [ordered]@{}
  foreach ($path in @($wheels[0].FullName, $package, "$dist/exreader-sdk-win-x64.zip",
      "$Build/libexreader.dll", "$Build/exreader-node.exe", "$Build/libexreader-outline.dll",
      'bindings/python/tests/bookmarks.pdf', 'bindings/assets/NotoSans-Regular.ttf',
      'tests/fixtures/layout.epub', 'tests/fixtures/pdf-public-text.pdf',
      'tests/fixtures/toc-unicodecase.epub', 'tests/fixtures/font_manager/cjk-serif.ttf',
      'tools/abi/contract.json')) {
    $hashes[(Split-Path -Leaf $path)] = (Get-FileHash -LiteralPath $path).Hash.ToLowerInvariant()
  }
  foreach ($file in 'exreader-node.exe','libexreader.dll','NotoSans-Regular.ttf') {
    if ((Get-FileHash -LiteralPath "$client/node_modules/exreader/native/$file").Hash -ne $hashes[$file]) {
      throw "Native npm file differs from build input: $file"
    }
  }
  foreach ($zip in "$dist/exreader-sdk-win-x64.zip",$wheels[0].FullName) {
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
      $expected = @('libexreader.dll')
      if ($zip.EndsWith('.whl')) { $expected += 'libexreader-outline.dll' }
      foreach ($name in $expected) {
        $matchesFound = @($archive.Entries | Where-Object Name -eq $name)
        if ($matchesFound.Count -ne 1) { throw "Expected one $name in $zip" }
        $stream = $matchesFound[0].Open()
        try {
          if ((Get-FileHash -InputStream $stream).Hash -ne $hashes[$name]) { throw "Mismatched $name in $zip" }
        } finally { $stream.Dispose() }
      }
    } finally { $archive.Dispose() }
  }
  $record = [ordered]@{
    native = $nativeSha; wrappers = $headSha; date = [datetime]::UtcNow.ToString('o')
    platform = [Environment]::OSVersion.VersionString
    cpu = (Get-CimInstance Win32_Processor).Name
    compiler = (gcc --version)[0]; cmake = (cmake --version)[0]; ninja = ninja --version
    node = node --version; npm = npm.cmd --version; python = & $Python --version
    build_tools = @(& $Python -m pip freeze | Select-String '^(twine|setuptools|build|pytest|psutil)==' | ForEach-Object Line)
    features = @(Get-Content "$Build/CMakeCache.txt" | Where-Object {$_ -match '^EXR_.*:BOOL='})
    sha256 = $hashes
    install = Get-Content "$Output/dx.json" -Raw | ConvertFrom-Json
    abi = Get-Content "$Output/abi.json" -Raw | ConvertFrom-Json | Select-Object public_functions,documented_functions,frozen_contract_functions,passed
    node_tests = @(Get-Content "$Output/node.log" -Tail 10)
    python_tests = @(Get-Content "$Output/python-tests.log" -Tail 2)
    calls = Get-Content "$Output/node-cost.json" -Raw | ConvertFrom-Json
  }
  $record | ConvertTo-Json -Depth 9 | Set-Content "$Output/windows.json" -Encoding utf8NoBOM
} finally {
  Pop-Location
}

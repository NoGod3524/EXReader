# SPDX-License-Identifier: MIT
# Windows acceptance suite. Writes only to a new output directory.
param(
    [Parameter(Mandatory)][string]$Bin,
    [Parameter(Mandatory)][string]$Output,
    [string]$Fixtures=(Join-Path $PSScriptRoot '../../../tests/fixtures'),
    [switch]$Quick
)
$ErrorActionPreference="Stop"
$Bin=(Resolve-Path -LiteralPath $Bin).Path
$Fixtures=(Resolve-Path -LiteralPath $Fixtures).Path
if(Test-Path -LiteralPath $Output){throw 'Please specify a fresh verification path.'}
$reportDir=(New-Item -ItemType Directory -Path $Output).FullName
$aliases=(New-Item -ItemType Directory -Path "$reportDir/copies").FullName
$guideDoc=Get-ChildItem -LiteralPath (Join-Path $Bin 'assets') -Filter 'EXReader*.pdf' -File | Select-Object -First 1
if(-not $guideDoc){throw "Missing EXReader guide PDF in $Bin/assets"}
$docs=@($guideDoc.FullName,"$Fixtures/sample.epub","$Fixtures/rich.docx",
    "$Fixtures/ppt-text/cjk.ppt","$Fixtures/ppt-shapes/standard.ppt",
    "$Fixtures/pptx-text/hello.pptx","$Fixtures/comic.cbz",
    "$Fixtures/sample.txt","$Fixtures/sample.rtf","$Fixtures/sample.html","$Fixtures/rich.fb2",
    "$Fixtures/sample.mobi","$Fixtures/kf8-basic.azw3")
if(-not $Quick){
    $docs+="$Fixtures/pptx-text/cjk.pptx"
    foreach($pair in @('sample.html,article.HTM','sample.html,article.xhtml',
            'kf8-basic.azw3,book.KF8','sample.mobi,book.PRC','sample.mobi,book.azw')){
        $a,$b=$pair.Split(',')
        Copy-Item -LiteralPath "$Fixtures/$a" -Destination "$aliases/$b"
        $docs+="$aliases/$b"
    }
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip=[IO.Compression.ZipFile]::Open("$aliases/fiction.fb2.zip",[IO.Compression.ZipArchiveMode]::Create)
    try{[void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,"$Fixtures/sample.fb2","novel.fb2")}finally{$zip.Dispose()}
    Copy-Item -LiteralPath "$aliases/fiction.fb2.zip" -Destination "$aliases/fiction.fbz"
    $docs+=@("$aliases/fiction.fb2.zip","$aliases/fiction.fbz")
    $largeBook=Join-Path $Fixtures '../reading_real_e1/inputs/pg2701.epub'
    if(Test-Path -LiteralPath $largeBook){$docs+=$largeBook}
}
$quoted=($docs|ForEach-Object{'"'+(Resolve-Path -LiteralPath $_).Path+'"'}) -join ' '
$line='--self-test --output "'+$reportDir+'" --fixtures "'+$Fixtures+'" '+$quoted
$job=Start-Process -FilePath "$Bin/EXReader.exe" -ArgumentList $line -WindowStyle Hidden -Wait -PassThru -WorkingDirectory $Bin
$log=Get-Content -LiteralPath "$reportDir/report.txt" -Encoding UTF8
$errors=@($log | Where-Object { $_ -cmatch '^(FAIL |open status )' })
$checked=@($log | Where-Object { $_ -match '^Checking ' }).Count
$passed=@($log | Where-Object { $_ -match '^PASS ' }).Count
Write-Output "Desktop acceptance: $passed checks passed, $checked document inputs, exit $($job.ExitCode)."
if($job.ExitCode -ne 0 -or $errors.Count -or $checked -ne $docs.Count -or $log[-1] -ne 'Failures 0'){
    $errors|Write-Output
    throw "See $reportDir/report.txt"
}

# The runtime is the extracted Windows release. It is not modified.
[CmdletBinding()]
param([string]$Runtime, [string]$Output)
$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $project 'Cargo.toml'
if (!$Output) { $Output = Join-Path $project 'dist' }
if ($Runtime) {
    $Runtime = (Resolve-Path -LiteralPath $Runtime).Path
    if (Test-Path -LiteralPath $Output) { throw 'Choose a new output directory.' }
    foreach ($item in @('icon.ico','sample.png','tesseract50.dll','leptonica-1.82.0.dll','tessdata','paddle','licenses','models')) {
        if (!(Test-Path -LiteralPath (Join-Path $Runtime $item))) { throw "Missing runtime component: $item" }
    }
}
& cargo test --locked --release --manifest-path $manifest
if ($LASTEXITCODE) { throw 'Rust tests failed.' }
$messages = & cargo build --locked --release --manifest-path $manifest --message-format json-render-diagnostics
if ($LASTEXITCODE) { throw 'Rust build failed.' }
$exe = $messages | ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'OneKeyScreenTranslate' -and $_.executable } |
    Select-Object -Last 1 -ExpandProperty executable
if (!$exe) { throw 'No executable found.' }
if (!$Runtime) { Write-Output $exe; return }
New-Item -ItemType Directory -Path $Output | Out-Null
foreach ($item in @('icon.ico','sample.png','tesseract50.dll','leptonica-1.82.0.dll','tessdata','paddle','licenses','models')) {
    Copy-Item -LiteralPath (Join-Path $Runtime $item) -Destination $Output -Recurse
}
Copy-Item -LiteralPath $exe -Destination (Join-Path $Output '启元翻译.exe')
& (Join-Path $PSScriptRoot 'Set-Version.ps1') -Executable (Join-Path $Output '启元翻译.exe')
New-Item -ItemType Directory -Path (Join-Path $Output 'scripts') | Out-Null
Copy-Item -LiteralPath (Join-Path $project 'scripts\Get-Model.ps1') -Destination (Join-Path $Output 'scripts')
Copy-Item -Path (Join-Path $project 'scripts\Download-*.cmd') -Destination $Output
Copy-Item -Path (Join-Path $project '*.md'),(Join-Path $project 'LICENSE'),(Join-Path $project 'docs') -Destination $Output -Recurse
Write-Output $Output

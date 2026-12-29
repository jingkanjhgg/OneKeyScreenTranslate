# The runtime is the extracted Windows release. It is not modified.
[CmdletBinding()]
param([string]$Runtime, [string]$Output)
$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $project 'Cargo.toml'
if (!$Output) { $Output = Join-Path $project 'dist' }
if ($Runtime) {
    $Runtime = (Resolve-Path -LiteralPath $Runtime).Path
    $verify = Join-Path $PSScriptRoot 'Download-Compact.cmd'
    if (Test-Path -LiteralPath $Output) { throw 'Choose a new output directory.' }
    foreach ($item in @('icon.ico','sample.png','tesseract50.dll','leptonica-1.82.0.dll','tessdata','paddle','licenses','models')) {
        if (!(Test-Path -LiteralPath (Join-Path $Runtime $item))) { throw "Missing runtime component: $item" }
    }
    & $verify --verify-only $Runtime
    if ($LASTEXITCODE) { throw 'The runtime must include a valid Compact model.' }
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
foreach ($item in @('icon.ico','sample.png','tesseract50.dll','leptonica-1.82.0.dll','tessdata','paddle','licenses')) {
    Copy-Item -LiteralPath (Join-Path $Runtime $item) -Destination $Output -Recurse
}
# Keep the optional custom-GGUF backend. Never package extra weights or
# download shortcuts that happen to be present in an older runtime.
$backend = 'models\hunyuan-engine'
$inputDir = Join-Path $Runtime $backend
$modelDir = Join-Path $Output $backend
[void][System.IO.Directory]::CreateDirectory($modelDir)
foreach ($file in @(
    'Hy-MT2-1.8B-1.25Bit.gguf','llama-server.exe','llama-server-impl.dll',
    'llama.dll','llama-common.dll','mtmd.dll','libomp.dll','ggml.dll',
    'ggml-base.dll','ggml-vulkan.dll','llama.cpp-LICENSE.txt','LICENSE-LLVM-OpenMP'
)) {
    Copy-Item -LiteralPath (Join-Path $inputDir $file) -Destination $modelDir
}
Get-ChildItem -LiteralPath $inputDir -File -Filter 'ggml-cpu-*.dll' | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination $modelDir
}
& $verify --verify-only $Output
if ($LASTEXITCODE) { throw 'The packaged Compact model failed verification.' }
Copy-Item -LiteralPath $exe -Destination (Join-Path $Output '启元翻译.exe')
& (Join-Path $PSScriptRoot 'Set-Version.ps1') -Executable (Join-Path $Output '启元翻译.exe')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Download-Compact.cmd') -Destination $Output
Copy-Item -Path (Join-Path $project '*.md'),(Join-Path $project 'LICENSE'),(Join-Path $project 'docs') -Destination $Output -Recurse
Write-Output $Output

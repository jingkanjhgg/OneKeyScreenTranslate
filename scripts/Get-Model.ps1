# Run from the extracted Windows release. Only the selected model is fetched.
[CmdletBinding()]
param(
    [ValidateSet('2','3','compact')][string]$Version = '2',
    [string]$Root = (Split-Path -Parent $PSScriptRoot)
)
$ErrorActionPreference = 'Stop'
$models = @{
    '2' = @('a0c709d9fac510f2c807aa3af52872340dc37a4a', 'dc5f44fcf1fa496ee7ad725982c0c8c553a4de00259b53af84c4b89fb0c06699')
    '3' = @('02969629feae5b30a9c084179517a5de188f8862', 'bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942')
    'compact' = @('3f2fe202e781633b8c0210a88e6961719e76213e', 'cc497fe8f033b52b3b8b00a7669e9661435432f9d4cd43f7ed24400c01507a93')
}
$revision, $expected = $models[$Version]
$dir = Join-Path $Root 'models\hunyuan-engine'
if ($Version -eq 'compact') {
    $base = 'Hy-MT2-1.8B-1.25Bit'
    $file = "$base.gguf"
    if (!(Test-Path -LiteralPath (Join-Path $Root 'tesseract50.dll') -PathType Leaf) -or
        !(Test-Path -LiteralPath (Join-Path $Root 'tessdata') -PathType Container)) {
        throw 'Extract the Windows runtime beside the application before installing Compact.'
    }
    [void][System.IO.Directory]::CreateDirectory($dir)
} else {
    $base = "Hy-MT$Version-1.8B"
    $file = "$base-Q4_K_M.gguf"
    if (!(Test-Path -LiteralPath (Join-Path $dir 'llama-server.exe') -PathType Leaf)) {
        throw 'Extract the full Windows release before installing a model.'
    }
}
$target = Join-Path $dir $file
if (Test-Path -LiteralPath $target) {
    if ((Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash -ne $expected) {
        throw "Unexpected existing file. Move it aside first: $target"
    }
    Write-Host "Already installed and verified: $file"
    return
}
$url = "https://huggingface.co/tencent/$base-GGUF/resolve/$revision/$file"
$temp = "$target.$([guid]::NewGuid().ToString('N')).partial"
Write-Host "Downloading $file from Tencent on Hugging Face..."
try {
    & "$env:SystemRoot\System32\curl.exe" --disable --fail --location --proto '=https' --proto-redir '=https' --retry 2 --output $temp $url
    if ($LASTEXITCODE -ne 0) { throw "Download failed. Manual URL: $url" }
    if ((Get-FileHash -LiteralPath $temp -Algorithm SHA256).Hash -ne $expected) { throw 'SHA-256 verification failed.' }
    [System.IO.File]::Move($temp, $target)
    Write-Host "Verified and installed: $file"
} finally {
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
}

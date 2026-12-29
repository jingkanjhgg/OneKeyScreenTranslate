# Rebuild the offline kernels. Normal Cargo builds use the checked-in SPIR-V.
# Reproducible reference compiler from KhronosGroup/glslang v16.7.0, Windows x64.
[CmdletBinding()]
param([string]$Compiler='glslang.exe', [string]$Output, [switch]$Check)
$ErrorActionPreference='Stop'
$root=Join-Path (Split-Path -Parent $PSScriptRoot) 'src\compact\shaders'
$reference=Join-Path $root 'spv'
if (!$Output) {
    if ($Check) { throw 'Provide a separate output directory for -Check.' }
    $Output=$reference
}
$Output=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if ($Check -and $Output.TrimEnd('\') -eq $reference) {throw 'Use a separate output for verification.'}
$tool=(Get-Command -Name $Compiler -CommandType Application -ErrorAction Stop).Source
if (!(Test-Path -LiteralPath $Output)) {New-Item -ItemType Directory -Path $Output | Out-Null}
foreach($shader in (Get-ChildItem -LiteralPath $root -File -Filter '*.comp' | Sort-Object Name)){
    $file=$shader.BaseName + '.spv'
    $target=Join-Path $Output $file
    & $tool -s -V --target-env vulkan1.3 -S comp -o $target $shader.FullName
    if($LASTEXITCODE){throw "Shader build failed for $file"}
    if($Check){
        $a=(Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $reference $file)).Hash
        $b=(Get-FileHash -Algorithm SHA256 -LiteralPath $target).Hash
        if ($a -ne $b) {throw "Shader differs from the embedded version for $file"}
    }
}

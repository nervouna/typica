param(
    [ValidateSet("Debug", "Release")]
    [string]$Configuration = "Release",
    [string]$CargoTarget = "",
    [switch]$SkipRustBuild
)

$ErrorActionPreference = "Stop"

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$windowsRoot = Split-Path -Parent $scriptDir
$repoRoot = Split-Path -Parent $windowsRoot
$coreRoot = Join-Path $repoRoot "core"
$coreManifest = Join-Path $coreRoot "Cargo.toml"
$bindgenManifest = Join-Path $windowsRoot "tools\typica-cs-bindgen\Cargo.toml"
$targetDir = Join-Path $coreRoot "target"

$profileDir = if ($Configuration -eq "Debug") { "debug" } else { "release" }

$isWindowsHost = [System.Runtime.InteropServices.RuntimeInformation]::IsOSPlatform([System.Runtime.InteropServices.OSPlatform]::Windows)
$isMacHost = [System.Runtime.InteropServices.RuntimeInformation]::IsOSPlatform([System.Runtime.InteropServices.OSPlatform]::OSX)

$libFileName = if ($isWindowsHost -or ($CargoTarget -like "*windows*")) {
    "typica_ffi.dll"
} elseif ($isMacHost) {
    "libtypica_ffi.dylib"
} else {
    "libtypica_ffi.so"
}

$exeSuffix = if ($isWindowsHost) { ".exe" } else { "" }

if (-not $SkipRustBuild) {
    $ffiArgs = @("build", "--manifest-path", $coreManifest, "--package", "typica-ffi")
    if ($Configuration -ne "Debug") {
        $ffiArgs += "--release"
    }
    if (-not [string]::IsNullOrWhiteSpace($CargoTarget)) {
        $ffiArgs += @("--target", $CargoTarget)
    }
    & cargo @ffiArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build typica-ffi failed with exit code $LASTEXITCODE"
    }
}

$bindgenArgs = @("build", "--manifest-path", $bindgenManifest, "--target-dir", $targetDir, "--release", "--locked")
& cargo @bindgenArgs
if ($LASTEXITCODE -ne 0) {
    throw "cargo build typica-cs-bindgen failed with exit code $LASTEXITCODE"
}

$builtLibDir = if ([string]::IsNullOrWhiteSpace($CargoTarget)) {
    Join-Path $targetDir $profileDir
} else {
    Join-Path (Join-Path $targetDir $CargoTarget) $profileDir
}
$builtLibPath = Join-Path $builtLibDir $libFileName
if (-not (Test-Path $builtLibPath)) {
    throw "Expected compiled FFI library at $builtLibPath"
}

$bindgenExePath = Join-Path (Join-Path $targetDir "release") ("typica-cs-bindgen" + $exeSuffix)
if (-not (Test-Path $bindgenExePath)) {
    throw "Expected bindgen binary at $bindgenExePath"
}

$generatedCsDir = Join-Path $windowsRoot "src\Typica.Core\Generated"
$generatedNativeDir = Join-Path $windowsRoot "Generated\native"
New-Item -ItemType Directory -Force -Path $generatedCsDir | Out-Null
New-Item -ItemType Directory -Force -Path $generatedNativeDir | Out-Null

$generatedCsPath = Join-Path $generatedCsDir "TypicaFfi.g.cs"
$nativeOutPath = Join-Path $generatedNativeDir $libFileName

Copy-Item -Path $builtLibPath -Destination $nativeOutPath -Force

& $bindgenExePath $builtLibPath $generatedCsPath
if ($LASTEXITCODE -ne 0) {
    throw "typica-cs-bindgen failed with exit code $LASTEXITCODE"
}

Write-Host "Generated $generatedCsPath and staged $nativeOutPath"

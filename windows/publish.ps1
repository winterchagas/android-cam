$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$crate = Join-Path $root "android-cam-rs"
$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Force -Path $dist | Out-Null

Push-Location $crate
try {
    cargo build --release --bin AndroidCam
    if ($LASTEXITCODE -ne 0) {
        throw "Rust release build failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

$out = Join-Path $crate "target\release\AndroidCam.exe"
if (-not (Test-Path $out)) {
    throw "Binary was not built: $out"
}
Copy-Item $out (Join-Path $dist "AndroidCam.exe") -Force
Write-Host "Wrote $(Join-Path $dist 'AndroidCam.exe') ($([math]::Round((Get-Item $out).Length / 1024, 1)) KB)"

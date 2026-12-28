$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Force -Path $dist | Out-Null

if (-not $env:JAVA_HOME -or -not (Test-Path (Join-Path $env:JAVA_HOME "bin\java.exe"))) {
    $jdkCandidates = @(
        "C:\Program Files\Java\jdk-17.0.1",
        (Get-ChildItem "$env:USERPROFILE\java\jdk-17*" -Directory -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName),
        (Get-ChildItem "C:\Program Files\Java\jdk-17*" -Directory -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName),
        (Get-ChildItem "C:\Program Files\Eclipse Adoptium\jdk-17*" -Directory -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName)
    )
    $jdkMatches = @($jdkCandidates | Where-Object { $_ -and (Test-Path (Join-Path $_ "bin\java.exe")) })
    if ($jdkMatches.Count -gt 0) {
        $env:JAVA_HOME = $jdkMatches[0]
    }
}
if (-not $env:JAVA_HOME -or -not (Test-Path (Join-Path $env:JAVA_HOME "bin\java.exe"))) {
    throw "JDK 17 not found. Please set JAVA_HOME."
}
$env:PATH = "$(Join-Path $env:JAVA_HOME 'bin');$env:PATH"
Write-Host "Using JAVA_HOME=$env:JAVA_HOME"

$env:ANDROID_HOME = Join-Path $env:LOCALAPPDATA "Android\Sdk"
$env:ANDROID_SDK_ROOT = $env:ANDROID_HOME

Write-Host "Building Windows exe..."
& (Join-Path $root "windows\publish.ps1")
if ($LASTEXITCODE -ne 0) { throw "Windows publish failed with exit code $LASTEXITCODE" }
Copy-Item (Join-Path $root "windows\dist\AndroidCam.exe") (Join-Path $dist "AndroidCam.exe") -Force

Write-Host "Building Android APK..."
Push-Location (Join-Path $root "android")
try {
    .\gradlew.bat assembleRelease --no-daemon
    if ($LASTEXITCODE -ne 0) { throw "Gradle assembleRelease failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$apk = Join-Path $root "android\app\build\outputs\apk\release\app-release.apk"
if (-not (Test-Path $apk)) {
    throw "APK was not built: $apk"
}
Copy-Item $apk (Join-Path $dist "AndroidCam.apk") -Force

Write-Host ""
Write-Host "Two files ready:"
Get-Item (Join-Path $dist "AndroidCam.apk"), (Join-Path $dist "AndroidCam.exe") | Format-Table Name, Length, LastWriteTime

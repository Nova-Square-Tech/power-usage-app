# Builds dist\Rigjoule.exe. Needs Rust and the Visual Studio C++ build tools with a Windows SDK.
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo test --locked
    if ($LASTEXITCODE -ne 0) { throw 'Tests failed.' }
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Build failed.' }
    New-Item -ItemType Directory -Force dist | Out-Null
    # A running copy saves its history and closes first, then starts again in the tray.
    $new = "$PSScriptRoot\target\release\Rigjoule.exe"; $exe = "$PSScriptRoot\dist\Rigjoule.exe"
    $running = Get-Process Rigjoule -ErrorAction SilentlyContinue | Where-Object Path -eq $exe
    if ($running) { & $new --quit; $running | Wait-Process -Timeout 10 }
    Copy-Item $new $exe
    # The driver installer goes beside it, so Install driver in Settings works offline.
    Copy-Item driver\* dist
    # After changing src\service.rs: Rigjoule.exe --setup-sensors, as administrator, updates the installed service.
    if ($running) { Start-Process $exe --tray }
    Get-Item $exe | Select-Object FullName, Length
} finally { Pop-Location }

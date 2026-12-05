# Builds the app, then the installer that carries it.
# Output: dist\PuirkleCDBurner-Setup.exe
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
cargo build --release -p puirkle-cd-burner
cargo build --release -p puirkle-setup
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\PuirkleCDBurner-Setup.exe dist\ -Force
Write-Host "Done: dist\PuirkleCDBurner-Setup.exe"

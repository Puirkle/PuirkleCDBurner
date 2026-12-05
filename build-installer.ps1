# Builds the app, signs it, packs it into the installer, signs that.
# Output: dist\PuirkleCDBurner-Setup.exe  (publisher: Puirkle)
# Exit codes are checked explicitly (cargo writes progress to stderr, which "Stop" would treat as failure in PowerShell 5.1).
Set-Location $PSScriptRoot

# Code-signing certificate "CN=Puirkle" from your personal certificate store.
$cert = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert | Where-Object Subject -eq "CN=Puirkle" | Sort-Object NotAfter | Select-Object -Last 1
if (-not $cert) { throw "No 'CN=Puirkle' code-signing certificate found in Cert:\CurrentUser\My" }
$signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
if (-not $signtool) { throw "signtool.exe not found (install the Windows SDK)" }

function Sign-File($path, $desc) {
    & $signtool sign /fd SHA256 /sha1 $cert.Thumbprint /s My /d $desc /tr http://timestamp.digicert.com /td SHA256 $path
    if ($LASTEXITCODE -ne 0) { throw "Signing $path failed" }
}

cargo build --release -p puirkle-cd-burner
if ($LASTEXITCODE -ne 0) { throw "App build failed" }
Sign-File target\release\puirkle-cd-burner.exe "Puirkle CD Burner"

cargo build --release -p puirkle-setup
if ($LASTEXITCODE -ne 0) { throw "Installer build failed" }
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\PuirkleCDBurner-Setup.exe dist\ -Force
Sign-File dist\PuirkleCDBurner-Setup.exe "Puirkle CD Burner Setup"

Write-Host "Done: dist\PuirkleCDBurner-Setup.exe (signed by Puirkle)"

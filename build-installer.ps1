# Builds both apps, signs them, packs each into its installer, signs those.
# Output: dist\PuirkleCDBurner-Setup.exe and dist\PuirkleUSBMusic-Setup.exe  (publisher: Puirkle)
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

New-Item -ItemType Directory -Force dist | Out-Null
$apps = @(
    @{ Product = "cd";  Package = "puirkle-cd-burner"; Exe = "puirkle-cd-burner.exe"; Name = "Puirkle CD Burner"; Setup = "PuirkleCDBurner-Setup.exe" },
    @{ Product = "usb"; Package = "puirkle-usb-music"; Exe = "puirkle-usb-music.exe"; Name = "Puirkle USB Music"; Setup = "PuirkleUSBMusic-Setup.exe" }
)
foreach ($a in $apps) {
    cargo build --release -p $a.Package
    if ($LASTEXITCODE -ne 0) { throw "$($a.Name) build failed" }
    Sign-File "target\release\$($a.Exe)" $a.Name

    $env:PUIRKLE_PRODUCT = $a.Product
    cargo build --release -p puirkle-setup
    if ($LASTEXITCODE -ne 0) { throw "$($a.Name) installer build failed" }
    Copy-Item target\release\PuirkleCDBurner-Setup.exe "dist\$($a.Setup)" -Force
    Sign-File "dist\$($a.Setup)" "$($a.Name) Setup"
    Write-Host "Done: dist\$($a.Setup) (signed by Puirkle)"
}
Remove-Item Env:\PUIRKLE_PRODUCT

# Requires PowerShell 7.3+, x64 MSVC Rust and WiX 5.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot/.."
$version = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages[0].version
if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)-alpha\.(\d+)$') { throw 'Expected an alpha version' }
# Reserve 1000 build numbers for each patch (alpha.1 through alpha.999).
$serial = [int]$Matches[4]
$build = [int]$Matches[3] * 1000 + $serial
if ($serial -lt 1 -or $serial -gt 999 -or $build -gt 65535) { throw 'Invalid MSI build number' }
$product = "$($Matches[1]).$($Matches[2]).$build"
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --locked --release --target-dir target --target x86_64-pc-windows-msvc
New-Item -ItemType Directory -Force target/msi, dist | Out-Null
Copy-Item target/x86_64-pc-windows-msvc/release/sill.exe target/msi/sill.exe -Force
python packaging/notices.py target/msi/NOTICES.txt
function Set-SillSignature([string]$Path) {
    & $signTool sign /sha1 $env:WINDOWS_SIGN_THUMBPRINT /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $Path
    & $signTool verify /pa $Path
}
$kind = 'unsigned'
if ($env:WINDOWS_SIGN_THUMBPRINT) {
    $signTool = (Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |
        Sort-Object FullName -Descending | Select-Object -First 1).FullName
    Set-SillSignature target/msi/sill.exe
    $kind = 'signed'
}
$file = "Sill-$version-windows-x64-$kind.msi"
wix build -arch x64 -d "Version=$product" packaging/windows.wxs -o "target/msi/$file"
if ($env:WINDOWS_SIGN_THUMBPRINT) { Set-SillSignature "target/msi/$file" }
Move-Item "target/msi/$file" dist/ -Force

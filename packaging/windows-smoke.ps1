$ErrorActionPreference = 'Stop'
$msi = (Get-Item dist/*.msi).FullName
function Invoke-SillInstaller([string]$Mode) {
    $result = Start-Process msiexec.exe -Wait -PassThru -ArgumentList "$Mode `"$msi`" /qn /norestart"
    if ($result.ExitCode -ne 0) { throw "msiexec returned $($result.ExitCode)" }
}
$folder = "$env:ProgramFiles\Sill"
if (Test-Path $folder) { throw 'Use an isolated Windows runner' }
Invoke-SillInstaller /i
try {
    foreach ($file in 'sill.exe', 'LICENSE', 'NOTICES.txt') {
        if (!(Test-Path "$folder\$file")) { throw "Missing $file" }
    }
    if (!(Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Sill.lnk")) {
        throw 'Missing Start menu shortcut'
    }
} finally {
    Invoke-SillInstaller /x
}
if (Test-Path "$folder\sill.exe") { throw 'Uninstall left the application behind' }

$ErrorActionPreference = 'Stop'
if ($env:SILL_RUNNER -ne 'github-hosted') { throw 'Use an isolated hosted runner' }
if (!$env:WINDOWS_CERTIFICATE -and !$env:WINDOWS_CERT_PASSWORD) {
    & ./packaging/windows.ps1
    exit 0
}
if (!$env:WINDOWS_CERTIFICATE -or !$env:WINDOWS_CERT_PASSWORD) { throw 'Incomplete signing credentials' }
$pfx = Join-Path $env:RUNNER_TEMP 'sill-release.pfx'
try {
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_CERTIFICATE))
    $password = ConvertTo-SecureString $env:WINDOWS_CERT_PASSWORD -AsPlainText -Force
    $cert = Import-PfxCertificate -FilePath $pfx -CertStoreLocation Cert:\CurrentUser\My -Password $password |
        Where-Object HasPrivateKey
    if (@($cert).Count -ne 1) { throw 'Expected a single signing identity' }
    $env:WINDOWS_SIGN_THUMBPRINT = $cert.Thumbprint
    Remove-Item Env:WINDOWS_CERTIFICATE, Env:WINDOWS_CERT_PASSWORD
    & ./packaging/windows.ps1
} finally {
    if ($cert) { Remove-Item $cert.PSPath -DeleteKey }
    Remove-Item $pfx -ErrorAction SilentlyContinue
}

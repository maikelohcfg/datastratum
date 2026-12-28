$ErrorActionPreference = 'Stop'
$testFile = Join-Path $env:RUNNER_TEMP 'test-copy.msix'
$public = Join-Path $env:RUNNER_TEMP 'ephemeral-test.cer'
Copy-Item store/DataStratum_1.1.3.0_x64.msix $testFile
if (Get-AppxPackage -Name $env:IDENTITY_NAME) { throw 'Expected clean runner' }
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $env:PUBLISHER -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddHours(1)
$id = $cert.Thumbprint
try {
  Export-Certificate -Cert $cert -FilePath $public | Out-Null
  Import-Certificate -FilePath $public -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null
  & "$env:SDK\signtool.exe" sign /fd SHA256 /sha1 $id $testFile
  if ($LASTEXITCODE) { throw 'Could not sign test copy' }
  & "$env:SDK\signtool.exe" verify /pa $testFile
  if ($LASTEXITCODE) { throw 'Could not verify test copy' }
  Add-AppxPackage -Path $testFile
  $installed = Get-AppxPackage -Name $env:IDENTITY_NAME
  if (!$installed -or $installed.Version -ne '1.1.3.0' -or $installed.Status -ne 'Ok') { throw 'Registration failed' }
  $installed | Format-List Name, Version, Architecture, Status
  $dir = $installed.InstallLocation
  $env:Path += ";$env:LOCALAPPDATA\Microsoft\WindowsApps"
  $alias = (Get-Command datastratum-mcp.exe -CommandType Application).Source
  Write-Host "Registered MCP alias $alias"
  python scripts/release/installed_sidecars.py $dir
  if ($LASTEXITCODE) { throw 'Installed CLI and MCP smoke failed' }
  python -c 'import sys, tempfile; from pathlib import Path; from scripts.release.installed_sidecars import closed_desktop; tmp = tempfile.TemporaryDirectory(); print(closed_desktop(sys.argv[1], Path(tmp.name)))' $alias
  if ($LASTEXITCODE) { throw 'MCP alias stdio test failed' }
  node apps/desktop/scripts/native-smoke.mjs (Join-Path $dir 'datastratum-desktop.exe')
  if ($LASTEXITCODE) { throw 'Installed desktop smoke failed' }
} finally {
  try {
    if ($installed) { Remove-AppxPackage -Package $installed.PackageFullName }
  } finally {
    Remove-Item "Cert:\LocalMachine\TrustedPeople\$id" -ErrorAction SilentlyContinue
    Remove-Item "Cert:\CurrentUser\My\$id" -DeleteKey
  }
}

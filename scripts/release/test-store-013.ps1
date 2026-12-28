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
  $failures = @()
  try {
    python -c 'import sys, tempfile; from pathlib import Path; from scripts.release.installed_sidecars import closed_desktop; tmp = tempfile.TemporaryDirectory(); print(closed_desktop(sys.argv[1], Path(tmp.name)))' $alias
    if ($LASTEXITCODE) { throw 'MCP alias stdio test failed' }
    Write-Host 'MCP stdio through registered alias passed'
  } catch { $failures += "Alias: $_"; Write-Warning $_ }
  try {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
[ComImport,Guid("45BA127D-10A8-46EA-8AB7-56EA9078943C")]
class AppActivationManager {}
[ComImport,Guid("2E941141-7F97-4756-BA1D-9DECDE894A3D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IApplicationActivationManager {
  void ActivateApplication([MarshalAs(UnmanagedType.LPWStr)] string appId,
      [MarshalAs(UnmanagedType.LPWStr)] string args, uint options, out uint processId);
}
public static class DesktopActivation {
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool GetExitCodeProcess(IntPtr process, out uint code);
  public static int Start(string id) {
    uint pid;
    ((IApplicationActivationManager)new AppActivationManager()).ActivateApplication(id, "--smoke-test", 0, out pid);
    return (int)pid;
  }
}
'@
    foreach ($attempt in 1..2) {
      $appProcess = Get-Process -Id ([DesktopActivation]::Start($installed.PackageFamilyName + '!DataStratum'))
      Write-Host "Launched $($appProcess.ProcessName) via registered application ID"
      $processHandle = $appProcess.Handle
      if (!$appProcess.WaitForExit(60000)) { throw 'Windows activation timed out' }
      $exitCode = [uint32]0
      if (![DesktopActivation]::GetExitCodeProcess($processHandle, [ref]$exitCode)) { throw 'Missing application exit code' }
      Write-Host "Desktop activation $attempt exit $exitCode"
      if ($exitCode -ne 42) { throw 'Desktop smoke exit was not 42' }
    }
  } catch { $failures += "Activation: $_"; Write-Warning $_ }
  try {
    $cli = Join-Path $dir 'datastratum.exe'
    $version = & $cli --version
    if ($version -ne 'datastratum-cli 0.1.3') { throw 'Unexpected CLI version' }
    Write-Host "Direct PowerShell package path $version"
  } catch { Write-Warning "Direct package path unavailable from host PowerShell: $_" }
  try {
    $testPath = Join-Path $env:GITHUB_WORKSPACE 'store-probe.cmd'
    $result = Join-Path $env:GITHUB_WORKSPACE 'result.txt'
    @"
@echo off
cd /d "$env:GITHUB_WORKSPACE"
if not exist "%APPDATA%\Claude" mkdir "%APPDATA%\Claude"
echo synthetic > "%APPDATA%\Claude\datastratum-fixture-test.txt"
echo synthetic > "%LOCALAPPDATA%\org.datastratum.desktop\datastratum-fixture-test.txt"
python scripts\release\installed_sidecars.py "$dir" > "$result.log" 2>&1
echo %errorlevel% > "$result"
"@ | Set-Content $testPath -Encoding ASCII
    Invoke-CommandInDesktopPackage -AppId DataStratum -PackageFamilyName $installed.PackageFamilyName -Command "$env:SystemRoot\System32\cmd.exe" -Args "/d /c $testPath" -PreventBreakaway
    for ($i = 0; $i -lt 40 -and !(Test-Path $result); $i++) { Start-Sleep -Seconds 1 }
    Write-Host "Synthetic Claude path visible outside package: $(Test-Path "$env:APPDATA\Claude\datastratum-fixture-test.txt")"
    Write-Host "Synthetic state file visible outside package: $(Test-Path "$env:LOCALAPPDATA\org.datastratum.desktop\datastratum-fixture-test.txt")"
    Get-ChildItem "$env:LOCALAPPDATA\Packages\$($installed.PackageFamilyName)" -Recurse -File -Filter 'datastratum-fixture-test.txt' | ForEach-Object { Write-Host "Fixture at $($_.FullName)" }
    if (Test-Path "$result.log") { Get-Content "$result.log" }
    if (!(Test-Path $result) -or [int](Get-Content $result) -ne 0) { throw 'Sidecars under package identity failed' }
    Write-Host 'Package identity CLI and companion passed'
  } catch { $failures += "Packaged sidecars: $_"; Write-Warning $_ }
  if ($failures) { throw ($failures -join ', ') }
  $global:LASTEXITCODE = 0
} finally {
  try {
    if ($installed) { Remove-AppxPackage -Package $installed.PackageFullName }
  } finally {
    Remove-Item "Cert:\LocalMachine\TrustedPeople\$id" -ErrorAction SilentlyContinue
    Remove-Item "Cert:\CurrentUser\My\$id" -DeleteKey
  }
}

# Only on a disposable runner. Keep the unsigned Store upload unchanged.
# Running unpackaged smoke tests alone can pick up Visual Studio's system CRT.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
  throw 'This install test requires a disposable GitHub-hosted Windows runner'
}
$msix = "store\DataStratum_$($env:STORE_VERSION)_x64.msix"
if ((Get-FileHash $msix).Hash -ne $env:PACKAGE_DIGEST) { throw 'Unexpected package' }
if (Get-AppxPackage -Name $env:IDENTITY_NAME) { throw 'Expected clean runner' }
$framework = 'Microsoft.VCLibs.140.00.UWPDesktop'
$minimum = [version]'14.0.33728.0'
# The Microsoft Store resolves framework packages automatically. Sideloading
# needs a separate install. Use Microsoft's signed x64 framework from WinGet.
if (!(Get-AppxPackage -Name $framework | Where-Object {
  $_.Architecture -eq 'X64' -and [version]$_.Version -ge $minimum
})) {
  $archive = Join-Path $env:RUNNER_TEMP 'DesktopAppInstaller_Dependencies.zip'
  $appx = Join-Path $env:RUNNER_TEMP 'Microsoft.VCLibs.Desktop.x64.appx'
  $url = 'https://github.com/microsoft/winget-cli/releases/download/v1.30.320/DesktopAppInstaller_Dependencies.zip'
  curl.exe --fail --silent --show-error --location --output $archive $url
  if ($LASTEXITCODE -or (Get-FileHash $archive).Hash -ne '30201a7a84d2204ec2f22729794f86f726cde5c6f33437d1e54a2bc113b500a0') {
    throw 'Unexpected Microsoft dependency archive'
  }
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $zip = [IO.Compression.ZipFile]::OpenRead($archive)
  try {
    $entry = $zip.GetEntry("x64/$($framework)_$($minimum)_x64.appx")
    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $appx)
  } finally { $zip.Dispose() }
  Add-AppxPackage -Path $appx
}

$sdk = (Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\10.*\x64\signtool.exe' |
  Sort-Object FullName | Select-Object -Last 1).FullName
$testFile = Join-Path $env:RUNNER_TEMP 'test-copy.msix'
$public = Join-Path $env:RUNNER_TEMP 'ephemeral-test.cer'
Copy-Item $msix $testFile
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $env:PUBLISHER -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddHours(1)
$id = $cert.Thumbprint
try {
  Export-Certificate -Cert $cert -FilePath $public | Out-Null
  Import-Certificate -FilePath $public -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null
  & $sdk sign /fd SHA256 /sha1 $id $testFile
  if ($LASTEXITCODE) { throw 'Could not sign test copy' }
  Add-AppxPackage -Path $testFile
  $installed = Get-AppxPackage -Name $env:IDENTITY_NAME
  if (!$installed -or $installed.Version -ne $env:STORE_VERSION -or $installed.Status -ne 'Ok') {
    throw 'Registration failed'
  }
  $runtime = @($installed.Dependencies | Where-Object {
    $_.Name -eq $framework -and $_.Architecture -eq 'X64' -and [version]$_.Version -ge $minimum
  })
  if ($runtime.Count -ne 1) { throw "Missing x64 $framework dependency" }
  Write-Host "Registered $($installed.PackageFullName) with $($runtime[0].PackageFullName)"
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
  $process = Get-Process -Id ([DesktopActivation]::Start($installed.PackageFamilyName + '!DataStratum'))
  $handle = $process.Handle
  $loaded = @{}
  $required = 'msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'
  for ($attempt = 0; $attempt -lt 100 -and !$process.HasExited; $attempt++) {
    $process.Refresh()
    foreach ($module in $process.Modules) {
      if ($required -contains $module.ModuleName) { $loaded[$module.ModuleName] = $module.FileName }
    }
    if ($loaded.Count -eq $required.Count) { break }
    Start-Sleep -Milliseconds 50
  }
  if (!$process.WaitForExit(60000)) { throw 'Windows activation timed out' }
  $exitCode = [uint32]0
  if (![DesktopActivation]::GetExitCodeProcess($handle, [ref]$exitCode) -or $exitCode -ne 42) {
    throw "Desktop did not reach WebView2 readiness (exit $exitCode)"
  }
  foreach ($name in $required) {
    Write-Host "$name loaded from $($loaded[$name])"
    if ($loaded[$name] -ne (Join-Path $runtime[0].InstallLocation $name)) {
      throw "$name was not loaded from the registered desktop framework"
    }
  }
} finally {
  try {
    if ($installed) { Remove-AppxPackage -Package $installed.PackageFullName }
  } finally {
    Remove-Item "Cert:\LocalMachine\TrustedPeople\$id" -ErrorAction SilentlyContinue
    Remove-Item "Cert:\CurrentUser\My\$id" -DeleteKey
  }
}
if ((Get-FileHash $msix).Hash -ne $env:PACKAGE_DIGEST) { throw 'Unsigned package changed during test' }

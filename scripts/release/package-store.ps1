# Used both for an optional pre-publication rehearsal and for the actual
# GitHub release. No Partner Center identity is available in this job.
$ErrorActionPreference = 'Stop'
$installer = @(Get-ChildItem windows -Filter *.exe)
if ($installer.Count -ne 1) { throw "Expected one installer, found $($installer.Count)" }
$expected = (Get-Content "$($installer[0].FullName).sha256").Split(' ')[0]
$actual = (Get-FileHash -Algorithm SHA256 $installer[0].FullName).Hash.ToLowerInvariant()
if ($expected -ne $actual) { throw "Installer checksum mismatch" }
$destination = Join-Path $env:RUNNER_TEMP 'datastratum-nsis'
$install = Start-Process -FilePath $installer[0].FullName -ArgumentList '/S', "/D=$destination" -Wait -PassThru
if ($install.ExitCode -ne 0) { throw "Installer exited with $($install.ExitCode)" }
Get-ChildItem $destination | Format-Table Name, Length
pnpm tauri icon (Resolve-Path apps/desktop/src/brand/datastratum-icon.svg) --output (Join-Path $env:RUNNER_TEMP 'store-icons')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
New-Item -ItemType Directory store | Out-Null
python scripts/release/msix.py pack `
  --installed (Join-Path $env:RUNNER_TEMP 'datastratum-nsis') `
  --assets (Join-Path $env:RUNNER_TEMP 'store-icons') `
  --version $env:VERSION --store-version $env:STORE_VERSION `
  --identity-name $env:IDENTITY_NAME --publisher $env:PUBLISHER `
  --publisher-display-name $env:PUBLISHER_DISPLAY_NAME `
  --output "store/DataStratum_$($env:STORE_VERSION)_x64.msix"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$msix = "store/DataStratum_$($env:STORE_VERSION)_x64.msix"
$unpacked = Join-Path $env:RUNNER_TEMP 'msix-check'
$makeappx = python -c "import sys; sys.path.insert(0, 'scripts/release'); import msix; print(msix.find_makeappx())"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $makeappx unpack /p $msix /d $unpacked
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Get-ChildItem -File -Recurse $destination | Where-Object Name -ne uninstall.exe | ForEach-Object {
  $path = [IO.Path]::GetRelativePath($destination, $_.FullName)
  if ((Get-FileHash $_.FullName).Hash -ne (Get-FileHash (Join-Path $unpacked $path)).Hash) {
    throw "Packaged file mismatch for $path"
  }
}
node apps/desktop/scripts/native-smoke.mjs (Join-Path $unpacked 'datastratum-desktop.exe')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
python scripts/release/installed_sidecars.py $unpacked
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
"digest=$((Get-FileHash $msix).Hash.ToLowerInvariant())" >> $env:GITHUB_OUTPUT

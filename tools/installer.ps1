# Builds dist\backseat-setup-<version>.exe from the bundled folder (tools\bundle.ps1).
#   tools\installer.ps1 [-NoBundle] [-Server wss://host/ws]
# -Server fixes the signaling server in the app (no server field).
# makensis: .toolchain\nsis, else PATH, else Program Files. The app draws its own window
# (GPUI), so nothing else is installed with it.
param([switch]$NoBundle, [string]$Server = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
# An app without the key could never take a stable update.
if (-not (Get-Content "$root\crates\backseat-core\update-key.pub" -Raw).Contains('BEGIN PUBLIC KEY')) { throw 'no release key yet: run tools\update-key.ps1 once' }
if (-not $NoBundle) {
  & "$PSScriptRoot\bundle.ps1" -Server $Server
  if ($LASTEXITCODE) { throw 'bundle failed' }
}
$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$src = Join-Path $root 'dist\backseat'
$out = Join-Path $root "dist\backseat-setup-$version.exe"
$sizeKb = [int]((Get-ChildItem $src -Recurse -File | Measure-Object Length -Sum).Sum / 1KB)
$makensis = "$root\.toolchain\nsis\makensis.exe"
if (-not (Test-Path $makensis)) {
  $makensis = (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source
  if (-not $makensis) { $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe" }
  if (-not (Test-Path $makensis)) { throw 'makensis.exe not found (NSIS)' }
}
$numver = ($version -split '-')[0]
& $makensis /V2 "/DVERSION=$version" "/DNUMVER=$numver" "/DSRC=$src" "/DOUT=$out" "/DSIZE_KB=$sizeKb" "$root\installer\backseat.nsi"
if ($LASTEXITCODE) { throw 'makensis failed' }
'installer {0}: {1:N1} MB (folder {2:N1} MB)' -f $out, ((Get-Item $out).Length / 1MB), ($sizeKb / 1KB)
# The symbols of this exact build: a crash record ("app.exe+0x...", a minidump) can be read
# only with them. Kept in dist\symbols\<version> (local, not in git) and zipped for the
# release workflow. The exe goes with them (a debugger wants the image too); app.pdb keeps
# its name (the exe looks for it so).
$pdb = Join-Path $root 'target\release\app.pdb'
if (Test-Path $pdb) {
  $sym = Join-Path $root "dist\symbols\$version"
  New-Item -ItemType Directory $sym -Force | Out-Null
  Copy-Item $pdb $sym -Force
  Copy-Item (Join-Path $src 'backseat.exe') $sym -Force
  $zip = Join-Path $root "dist\backseat-symbols-$version.zip"
  Compress-Archive -Path "$sym\*" -DestinationPath $zip -Force
  'symbols {0}: {1:N1} MB' -f $zip, ((Get-Item $zip).Length / 1MB)
} else {
  Write-Warning "no ${pdb}: this build's crash records cannot be read"
}

# Signs a release's SHA256SUMS.txt: writes <file>.sig (Ed25519, base64 on one line), which
# the app wants before it installs a stable release (crates\backseat-core\src\update.rs).
# The private key: $env:UPDATE_SIGNING_KEY (the release workflow) or -KeyFile. The result is
# checked against the public key built into the app, so a wrong key fails here and not in
# every installed app. -Check: only that the key is there and is the right one.
param([string]$File, [string]$KeyFile, [switch]$Check, [string]$Public = "$PSScriptRoot\..\crates\backseat-core\update-key.pub")
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\openssl.ps1"
if (-not (Get-Content $Public -Raw).Contains('BEGIN PUBLIC KEY')) { throw "$Public holds no key yet: run tools\update-key.ps1" }
$work = Join-Path ([IO.Path]::GetTempPath()) "backseat-sign-$PID"
New-Item -ItemType Directory $work -Force | Out-Null
try {
  if (-not $KeyFile) {
    if (-not $env:UPDATE_SIGNING_KEY) { throw 'no signing key: set the secret UPDATE_SIGNING_KEY (or -KeyFile)' }
    $KeyFile = "$work\key"
    [IO.File]::WriteAllText($KeyFile, $env:UPDATE_SIGNING_KEY.Trim() + "`n")
  }
  if ($Check) { $File = "$work\sums"; [IO.File]::WriteAllText($File, 'check') }
  & $openssl pkeyutl -sign -rawin -inkey $KeyFile -in $File -out "$work\sig"
  if ($LASTEXITCODE) { throw 'signing failed' }
  & $openssl pkeyutl -verify -rawin -pubin -inkey $Public -in $File -sigfile "$work\sig"
  if ($LASTEXITCODE) { throw "the signing key is not the one of $Public" }
  if (-not $Check) { [IO.File]::WriteAllText("$File.sig", [Convert]::ToBase64String([IO.File]::ReadAllBytes("$work\sig")) + "`n") }
} finally {
  Remove-Item $work -Recurse -Force
}

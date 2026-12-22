# Makes the key stable releases are signed with (run once, by the owner). The private half
# goes to -Out, outside the repository, and from there to the repository's secret
# UPDATE_SIGNING_KEY; the public half to crates\backseat-core\update-key.pub, which is
# committed and built into the app. Keep a copy of the private file: installed apps take
# updates signed with this key only, and GitHub never shows a secret again.
#   tools\update-key.ps1 [-Out file]
param([string]$Out = "$env:USERPROFILE\.ssh\backseat-update-key", [string]$Public = "$PSScriptRoot\..\crates\backseat-core\update-key.pub")
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\openssl.ps1"
if (Test-Path $Out) { throw "$Out is there already: a new key would lock out every installed app" }
if ((Test-Path $Public) -and (Get-Content $Public -Raw) -match 'BEGIN PUBLIC KEY') { throw "$Public already holds a key" }
New-Item -ItemType Directory (Split-Path $Out) -Force | Out-Null
& $openssl genpkey -algorithm ed25519 -out $Out
if ($LASTEXITCODE) { throw 'openssl genpkey failed' }
& $openssl pkey -in $Out -pubout -out $Public
if ($LASTEXITCODE) { throw 'openssl pkey failed' }
"private key: $Out (keep a copy; never commit or send it)"
"public key:  $(Resolve-Path $Public)"

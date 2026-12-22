# $openssl: the openssl that comes with Git for Windows, else the one in PATH.
$openssl = "$env:ProgramFiles\Git\usr\bin\openssl.exe"
if (-not (Test-Path $openssl)) { $openssl = (Get-Command openssl.exe -ErrorAction SilentlyContinue).Source }
if (-not $openssl) { throw 'openssl.exe not found (it comes with Git for Windows)' }

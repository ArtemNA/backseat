# Builds the OpenSSL that Backseat ships (libcrypto and libssl) from its official source, into
# .toolchain\openssl-<version>, and prints that folder last. Done once: a finished folder of
# this version is only checked.
#
#   tools\build-openssl.ps1 [-Force]
# Needs Visual Studio (C++), a native Windows Perl (Strawberry; the one of Git for Windows
# gives Unix paths) and NASM: .toolchain\perl and .toolchain\nasm, else PATH, else their usual
# folders. About 10 minutes.
param([switch]$Force)
$ErrorActionPreference = 'Stop'
# A 3.5 release: the ABI of the libraries GStreamer was built with, and a long-term branch.
$version = '3.5.10'
# SHA-256 of openssl-3.5.10.tar.gz (the .sha256 published next to it).
$sha256 = '809c73022dfbda5dc7c6c6908cb838d59cbbace61c02f4e6b5cbf0b3c456ca03'
$dlls = 'libcrypto-3-x64.dll', 'libssl-3-x64.dll'
$tools = Join-Path (Split-Path $PSScriptRoot -Parent) '.toolchain'
$out = Join-Path $tools "openssl-$version"

function Finished {
  foreach ($d in $dlls) {
    $f = Get-Item "$out\$d" -ErrorAction SilentlyContinue
    if (-not $f -or $f.VersionInfo.ProductVersion -ne $version) { return $false }
  }
  $true
}
if (-not $Force -and (Finished)) { return $out }

function Find($name, $places) {
  foreach ($p in $places) { if (Test-Path "$p\$name") { return (Resolve-Path $p).Path } }
  $c = Get-Command $name -ErrorAction SilentlyContinue | Where-Object { $_.Source -notlike '*\Git\*' } | Select-Object -First 1
  if ($c) { return Split-Path $c.Source -Parent }
  throw "$name not found: put it in $($places[0]) or in PATH"
}
$perl = Find 'perl.exe' "$tools\perl\perl\bin", "$tools\perl\bin", 'C:\Strawberry\perl\bin'
$nasm = Find 'nasm.exe' "$tools\nasm", "$env:ProgramFiles\NASM"
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath
$vcvars = "$vs\VC\Auxiliary\Build\vcvars64.bat"
if (-not (Test-Path $vcvars)) { throw 'Visual Studio with the C++ tools not found' }

$work = Join-Path $tools "openssl-build"
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory $work -Force | Out-Null
$tar = "$work\openssl-$version.tar.gz"
curl.exe -fsSL --retry 5 --retry-all-errors -o $tar "https://github.com/openssl/openssl/releases/download/openssl-$version/openssl-$version.tar.gz"
if ($LASTEXITCODE) { throw 'the OpenSSL source could not be downloaded' }
$hash = (Get-FileHash $tar -Algorithm SHA256).Hash.ToLower()
if ($hash -ne $sha256) { throw "OpenSSL source hash $hash, expected $sha256" }
# Windows' own tar: another one in PATH takes "C:" for a host.
& "$env:SystemRoot\System32\tar.exe" -xzf $tar -C $work
if ($LASTEXITCODE) { throw 'the OpenSSL source could not be unpacked' }

# The default algorithms, as GStreamer's own build has. PDBALTPATH: without it each DLL names
# the folder it was built in; so do the texts of its errors (__FILE__ of the headers) without
# d1trimfile, given in CL because CFLAGS would replace OpenSSL's own (/O2). The libraries only:
# no programs, tests or manuals, and no dependency files (a second run of cl for each source).
Set-Content "$work\build.cmd" -Encoding ascii -Value @"
@echo off
call "$vcvars" >nul || exit /b 1
set "PATH=$perl;$nasm;%PATH%"
set "LDFLAGS=/PDBALTPATH:openssl.pdb"
set CL=/d1trimfile:"$work\openssl-$version\\"
cd /d "$work\openssl-$version" || exit /b 1
perl Configure VC-WIN64A shared no-apps no-tests no-docs no-makedepend || exit /b 1
nmake /nologo build_libs || exit /b 1
"@
$log = "$work\build.log"
cmd.exe /c "`"$work\build.cmd`" > `"$log`" 2>&1"
if ($LASTEXITCODE) {
  Get-Content $log -Tail 40 | Out-Host
  throw "the OpenSSL build failed: $log"
}
New-Item -ItemType Directory $out -Force | Out-Null
foreach ($d in $dlls) { Copy-Item "$work\openssl-$version\$d" $out -Force }
if (-not (Finished)) { throw "the OpenSSL build gave no $version libraries" }
Remove-Item $work -Recurse -Force
$out

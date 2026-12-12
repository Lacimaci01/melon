<#
.SYNOPSIS
  Builds Melon in release mode and assembles a distributable folder and zip.

.DESCRIPTION
  Output: dist\melon-<version>-win64\ and dist\melon-<version>-win64.zip with
    melon.exe
    engine\          the engine host (without its development bootstrap folder)
    runtime\gecko\   the Gecko runtime from -GeckoDir, plus the AutoConfig bootstrap
    README.md, docs\

  The runtime must be an unbranded Gecko build made from source (see
  docs\BUILDING.md). Official Mozilla builds are signed by Mozilla Corporation
  and carry Firefox branding, which may not be redistributed; such a runtime is
  refused unless -AllowOfficialBranding is given, for a package you only use
  yourself.

.EXAMPLE
  .\scripts\package.ps1 -GeckoDir C:\src\mozilla-esr153\obj\dist\firefox
#>
param(
    [Parameter(Mandatory = $true)][string]$GeckoDir,
    [switch]$AllowOfficialBranding,
    [switch]$SkipBuild,
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
# Windows PowerShell 5.1 may leave $PSScriptRoot empty in parameter defaults.
$repo = [System.IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $MyInvocation.MyCommand.Path) ".."))
if (-not $OutDir) { $OutDir = Join-Path $repo "dist" }
$GeckoDir = [System.IO.Path]::GetFullPath($GeckoDir)
$OutDir = [System.IO.Path]::GetFullPath($OutDir)

# ---------------- runtime checks ----------------
$firefox = Join-Path $GeckoDir "firefox.exe"
if (-not (Test-Path $firefox)) { throw "No firefox.exe in $GeckoDir" }
$milestone = (Get-Content (Join-Path $GeckoDir "platform.ini") | Where-Object { $_ -like "Milestone=*" }) -replace "^Milestone=", ""
if (-not $milestone) { throw "No Milestone in $GeckoDir\platform.ini" }

# The engine host declares the Gecko versions it was validated against.
$engineIni = Get-Content (Join-Path $repo "engine\application.ini")
$minVersion = ($engineIni | Where-Object { $_ -like "MinVersion=*" }) -replace "^MinVersion=", ""
$maxVersion = ($engineIni | Where-Object { $_ -like "MaxVersion=*" }) -replace "^MaxVersion=", ""
$major = [int]($milestone -split '\.')[0]
if ($major -ne [int]($minVersion -split '\.')[0] -or $major -ne [int]($maxVersion -split '\.')[0]) {
    throw "Gecko $milestone does not match the engine host's supported range $minVersion - $maxVersion"
}

$sig = Get-AuthenticodeSignature $firefox
$official = $sig.Status -eq "Valid" -and $sig.SignerCertificate.Subject -match "Mozilla Corporation"
if ($official) {
    if (-not $AllowOfficialBranding) {
        throw "$firefox is an official Mozilla build (signed by Mozilla Corporation). Its Firefox branding may not be redistributed. Use an unbranded build (docs\BUILDING.md), or pass -AllowOfficialBranding for a package you only use yourself."
    }
    Write-Warning "Packaging an official Mozilla runtime: for your own use only, do not redistribute this package."
}

# ---------------- build ----------------
if (-not $SkipBuild) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    }
    Push-Location $repo
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
    }
    finally { Pop-Location }
}
$exe = Join-Path $repo "target\release\melon.exe"
if (-not (Test-Path $exe)) { throw "No release build at $exe" }

$version = ((Get-Content (Join-Path $repo "Cargo.toml") | Where-Object { $_ -match '^version\s*=' } | Select-Object -First 1) -split '"')[1]
$name = "melon-$version-win64"
$dest = Join-Path $OutDir $name
$zip = "$dest.zip"

# ---------------- assemble ----------------
if (Test-Path $dest) { Remove-Item -Recurse -Force $dest }
if (Test-Path $zip) { Remove-Item -Force $zip }
New-Item -ItemType Directory -Force $dest | Out-Null

Copy-Item $exe $dest
Copy-Item -Recurse (Join-Path $repo "engine") (Join-Path $dest "engine")
Remove-Item -Recurse -Force (Join-Path $dest "engine\bootstrap")

$runtime = Join-Path $dest "runtime\gecko"
New-Item -ItemType Directory -Force (Split-Path $runtime) | Out-Null
Copy-Item -Recurse $GeckoDir $runtime
# Engine host startup hook (see docs\ARCHITECTURE.md, route (a)).
New-Item -ItemType Directory -Force (Join-Path $runtime "defaults\pref") | Out-Null
Copy-Item -Force (Join-Path $repo "engine\bootstrap\autoconfig\melon-autoconfig.js") (Join-Path $runtime "defaults\pref")
Copy-Item -Force (Join-Path $repo "engine\bootstrap\autoconfig\melon.cfg") $runtime

Copy-Item (Join-Path $repo "README.md") $dest
New-Item -ItemType Directory -Force (Join-Path $dest "docs") | Out-Null
Copy-Item (Join-Path $repo "docs\*.md") (Join-Path $dest "docs")

Compress-Archive -Path $dest -DestinationPath $zip -CompressionLevel Optimal

$size = (Get-ChildItem -Recurse -File $dest | Measure-Object Length -Sum).Sum
"Package: $dest ({0:N0} MB, Gecko $milestone)" -f ($size / 1MB)
"Zip:     $zip ({0:N0} MB)" -f ((Get-Item $zip).Length / 1MB)

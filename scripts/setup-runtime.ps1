<#
.SYNOPSIS
  Prepares the Gecko runtime that hosts Melon's engine for local development.

.DESCRIPTION
  1. If runtime\gecko does not exist yet, downloads the official Mozilla Gecko
     ESR build for Windows x64 from archive.mozilla.org, verifies it against
     Mozilla's published SHA256SUMS and unpacks it (no system install).
  2. Installs the engine host's AutoConfig bootstrap into the runtime.

  Official Mozilla builds carry Firefox branding: use them for local development
  only and do not redistribute them. Release packages need an unbranded runtime
  built from source (see docs/BUILDING.md).
#>
param(
    [string]$Version = "153.9.0esr",
    [string]$RuntimeDir = ""
)

$ErrorActionPreference = "Stop"
# Windows PowerShell 5.1 may leave $PSScriptRoot empty in parameter defaults.
$repo = Resolve-Path (Join-Path (Split-Path -Parent $MyInvocation.MyCommand.Path) "..")
if (-not $RuntimeDir) { $RuntimeDir = Join-Path $repo "runtime\gecko" }
$RuntimeDir = [System.IO.Path]::GetFullPath($RuntimeDir)

if (-not (Test-Path (Join-Path $RuntimeDir "firefox.exe"))) {
    $base = "https://archive.mozilla.org/pub/firefox/releases/$Version"
    $name = "Firefox Setup $Version.exe"
    $work = Join-Path ([System.IO.Path]::GetTempPath()) ("melon-runtime-" + [guid]::NewGuid())
    New-Item -ItemType Directory -Force $work | Out-Null
    try {
        $installer = Join-Path $work "setup.exe"
        Write-Host "Downloading $name from archive.mozilla.org ..."
        Invoke-WebRequest -UseBasicParsing -Uri "$base/win64/en-US/$([uri]::EscapeDataString($name))" -OutFile $installer
        $sums = (Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS").Content
        $line = ($sums -split "`n") | Where-Object { $_ -match [regex]::Escape("win64/en-US/$name") + '\s*$' } | Select-Object -First 1
        if (-not $line) { throw "No checksum for $name in SHA256SUMS" }
        $expected = ($line -split '\s+')[0].ToLowerInvariant()
        $actual = (Get-FileHash -Algorithm SHA256 $installer).Hash.ToLowerInvariant()
        if ($expected -ne $actual) { throw "Checksum mismatch: expected $expected, got $actual" }
        Write-Host "Checksum verified ($actual)."

        $extract = Join-Path $work "extract"
        $p = Start-Process -FilePath $installer -ArgumentList "/ExtractDir=$extract" -PassThru -Wait
        if ($p.ExitCode -ne 0 -or -not (Test-Path (Join-Path $extract "core\firefox.exe"))) {
            throw "Extraction failed (exit $($p.ExitCode))"
        }
        New-Item -ItemType Directory -Force (Split-Path $RuntimeDir) | Out-Null
        Move-Item (Join-Path $extract "core") $RuntimeDir
    }
    finally {
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    }
}

# Install the AutoConfig bootstrap (startup hook of the engine host).
$prefDir = Join-Path $RuntimeDir "defaults\pref"
New-Item -ItemType Directory -Force $prefDir | Out-Null
Copy-Item -Force (Join-Path $repo "engine\bootstrap\autoconfig\melon-autoconfig.js") $prefDir
Copy-Item -Force (Join-Path $repo "engine\bootstrap\autoconfig\melon.cfg") $RuntimeDir

$platform = Get-Content (Join-Path $RuntimeDir "platform.ini") | Where-Object { $_ -like "Milestone=*" }
Write-Host "Gecko runtime ready at $RuntimeDir ($platform)."

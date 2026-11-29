<#
.SYNOPSIS
Build unsigned muxt installers on Windows, or inspect packaging prerequisites.
.EXAMPLE
./scripts/package-windows.ps1 -Check
.EXAMPLE
./scripts/package-windows.ps1 -Formats nsis,msi,msix
#>
[CmdletBinding()]
param(
    [switch]$Inspect,
    [switch]$Check,
    [ValidateSet('x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc')]
    [string]$Target,
    [ValidateSet('nsis', 'msi', 'msix')]
    [string[]]$Formats
)

$ErrorActionPreference = 'Stop'
if ($Inspect -and $Check) { throw 'Choose only one mode: -Inspect or -Check.' }
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Windows packaging requires Windows with an MSVC developer environment.'
}
Get-Command cargo -ErrorAction Stop | Out-Null

function Invoke-Guic {
    param([string[]]$GuicArguments)
    & cargo guic @GuicArguments
    if ($LASTEXITCODE -ne 0) {
        throw "cargo guic failed with exit code $LASTEXITCODE."
    }
}

$repositoryRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $repositoryRoot
try {
    Invoke-Guic @('--version')
    $selectors = @('--config', (Join-Path $repositoryRoot 'app/muxt/Guic.toml'))
    if ($Target) { $selectors += @('--target', $Target) }
    if ($Formats) { $selectors += @('--formats', ($Formats -join ',')) }
    if ($Inspect) {
        Invoke-Guic (@('inspect') + $selectors)
    } elseif ($Check) {
        Invoke-Guic (@('doctor') + $selectors)
    } else {
        Invoke-Guic (@('doctor') + $selectors)
        Invoke-Guic (@('build') + $selectors)
    }
} finally {
    Pop-Location
}

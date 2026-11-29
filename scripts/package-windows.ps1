<#
.SYNOPSIS
Build local Windows installers or prepare an x64 MSIX for manual Store submission.
.EXAMPLE
./scripts/package-windows.ps1 -Check
.EXAMPLE
./scripts/package-windows.ps1 -Formats nsis,msi,msix
.EXAMPLE
./scripts/package-windows.ps1 -Store
#>
[CmdletBinding()]
param(
    [switch]$Inspect,
    [switch]$Check,
    [switch]$Store,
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

function Invoke-MakeAppx {
    param([string[]]$SdkArguments)
    & makeappx.exe @SdkArguments
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed with exit code $LASTEXITCODE." }
}

function New-StorePackage {
    param($Report, [string]$Version, [string]$IdentityName)
    $packages = @($Report.outputs | Where-Object { $_.format -eq 'msix' })
    if (!$Report.complete -or $Report.target -ne 'x86_64-pc-windows-msvc' -or $packages.Count -ne 1) {
        throw 'Expected one MSIX from a completed x64 build.'
    }
    $inputPackage = $packages[0].path
    # cargo-guic reports extended-length Windows paths. Use .NET for those paths
    # and keep extracted files in a short directory for Windows PowerShell 5.1.
    $outputDirectory = [IO.Path]::GetDirectoryName($inputPackage)
    $id = [Guid]::NewGuid().ToString()
    $work = Join-Path ([IO.Path]::GetTempPath()) $id
    $packed = [IO.Path]::Combine($outputDirectory, "$id.msix")
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        $payload = Join-Path $work 'payload'
        Invoke-MakeAppx @('unpack', '/p', $inputPackage, '/d', $payload)
        # Let MakeAppx regenerate package metadata for the updated manifest.
        foreach ($file in 'AppxBlockMap.xml', '[Content_Types].xml', 'AppxSignature.p7x') {
            $path = Join-Path $payload $file
            if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
        }
        $path = Join-Path $payload 'AppxManifest.xml'
        $manifest = New-Object System.Xml.XmlDocument
        $manifest.Load($path)
        $identity = $manifest.Package.Identity
        $identity.SetAttribute('Name', $IdentityName)
        $identity.SetAttribute('Publisher', $env:MUXT_STORE_PUBLISHER)
        $identity.SetAttribute('Version', $Version)
        $displayName = 'Muxt'
        $manifest.Package.Properties.DisplayName = $displayName
        $manifest.Package.Applications.Application.VisualElements.SetAttribute('DisplayName', $displayName)
        $manifest.Package.Properties.PublisherDisplayName = $env:MUXT_STORE_PUBLISHER_DISPLAY_NAME
        $manifest.Save($path)

        $name = "muxt-$($Report.version)-x64-store.msix"
        Invoke-MakeAppx @('pack', '/d', $payload, '/p', $packed)
        $destination = [IO.Path]::Combine($outputDirectory, $name)
        [IO.File]::Move($packed, $destination)
        Write-Output "Store MSIX: $destination"
    } finally {
        [IO.File]::Delete($packed)
        Remove-Item -LiteralPath $work -Recurse -Force
    }
}

if ($Store) {
    if (($Target -and $Target -ne 'x86_64-pc-windows-msvc') -or
        ($Formats -and ($Formats -join ',') -ne 'msix')) { throw '-Store requires x64 and MSIX.' }
    $Target = 'x86_64-pc-windows-msvc'
    $Formats = @('msix')
    $storeIdentityName = 'Foctal.Muxt'
    # Store versions require a positive major component and reserve revision zero.
    $storeVersion = '1.0.0.0'
    if ([string]::IsNullOrWhiteSpace($env:MUXT_STORE_PUBLISHER) -or
        [string]::IsNullOrWhiteSpace($env:MUXT_STORE_PUBLISHER_DISPLAY_NAME)) {
        throw 'Set MUXT_STORE_PUBLISHER and MUXT_STORE_PUBLISHER_DISPLAY_NAME from Partner Center Product identity.'
    }
    if (!$Inspect) { Get-Command makeappx.exe -ErrorAction Stop | Out-Null }
    Write-Host "Store identity: $storeIdentityName | $env:MUXT_STORE_PUBLISHER | $env:MUXT_STORE_PUBLISHER_DISPLAY_NAME | $storeVersion | x64"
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
        if ($Store) {
            # cargo-guic emits UTF-8 JSON, including any non-ASCII artifact paths.
            $previousEncoding = [Console]::OutputEncoding
            try {
                [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
                $report = Invoke-Guic (@('build') + $selectors) | Out-String | ConvertFrom-Json
            } finally {
                [Console]::OutputEncoding = $previousEncoding
            }
            New-StorePackage $report $storeVersion $storeIdentityName
        } else {
            Invoke-Guic (@('build') + $selectors)
        }
    }
} finally {
    Pop-Location
}

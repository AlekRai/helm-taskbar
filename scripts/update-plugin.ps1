<#
.SYNOPSIS
Rebuilds one or more plugins and has the running Helm pick up the result.

.DESCRIPTION
Asks Helm to keep the plugin stopped (a hold file Helm watches), waits for it to stop, builds it with
cargo, then releases the hold: Helm re-reads plugin.toml and starts the new exe. Without a running Helm
it just builds. Helm also does this by itself when a plugin's sources change, and its Update button
rebuilds changed plugins too.

.EXAMPLE
scripts\update-plugin.ps1 messenger
.EXAMPLE
scripts\update-plugin.ps1 gmail,teams -DebugBuild
#>
param(
    [Parameter(Mandatory, Position = 0)] [string[]] $Plugin,
    [switch] $DebugBuild,
    [string[]] $CargoArgs = @()
)

$ErrorActionPreference = 'Stop'
$plugins = Join-Path (Split-Path $PSScriptRoot -Parent) 'plugins'
$profileName = if ($DebugBuild) { 'debug' } else { 'release' }
$targetDir = Join-Path $plugins 'target'
New-Item -ItemType Directory -Force -Path $targetDir | Out-Null
$failed = @()

foreach ($name in $Plugin) {
    $dir = Join-Path $plugins $name
    if (-not (Test-Path (Join-Path $dir 'plugin.toml'))) { Write-Warning "$name`: no plugin.toml in $dir"; $failed += $name; continue }
    $id = $name
    $command = "helm-$name.exe"
    foreach ($line in Get-Content -LiteralPath (Join-Path $dir 'plugin.toml')) {
        if ($line -match '^\s*\[') { break }
        if ($line -match '^\s*id\s*=\s*"([^"]*)"') { $id = $Matches[1] }
        if ($line -match '^\s*command\s*=\s*"([^"]*)"') { $command = $Matches[1] }
    }
    $exe = Join-Path $targetDir "$profileName\$command"
    $hold = Join-Path $targetDir ".hold-$id"
    $helm = [bool](Get-Process helm -ErrorAction SilentlyContinue)

    Write-Host "== $id ($profileName)" -ForegroundColor Cyan
    New-Item -ItemType File -Force -Path $hold | Out-Null
    try {
        # Helm notices the hold within ~2 s and stops the plugin.
        $deadline = (Get-Date).AddSeconds(20)
        while ($helm -and (Get-Date) -lt $deadline) {
            $running = Get-Process | Where-Object { $_.Path -eq $exe }
            if (-not $running) { break }
            Start-Sleep -Milliseconds 300
        }
        $cargo = @('build') + $(if ($DebugBuild) { @() } else { @('--release') }) + $CargoArgs
        Push-Location -LiteralPath $dir
        try { & cargo @cargo } finally { Pop-Location }
        if ($LASTEXITCODE -ne 0) { $failed += $id }
    } finally {
        Remove-Item -LiteralPath $hold -Force -ErrorAction SilentlyContinue
    }
}

if ($failed.Count -gt 0) {
    Write-Host "Failed: $($failed -join ', ')" -ForegroundColor Red
    exit 1
}
Write-Host "Updated: $($Plugin -join ', ')" -ForegroundColor Green

<#
.SYNOPSIS
Builds the Helm plugins: every folder with a plugin.toml and a Cargo.toml in the plugins folder.

.DESCRIPTION
Each plugin is its own Cargo project; they share one target folder (plugins\target). When Helm runs from
this repository it finds the plugins and their builds by itself, so building is all development needs.

-Stage copies each built plugin (executable, plugin.toml and icon) to target\<profile>\plugins\<id> beside
helm.exe, for a folder that runs anywhere. -Install copies them to %APPDATA%\Helm\plugins.
When a plugin is found in several places the first wins: beside helm.exe, then the plugins folders of its
parent folders, then %APPDATA%\Helm\plugins, then the folders listed in config.toml.

A plugin that is running cannot be overwritten: disable it in Settings > Services (or quit Helm) first.

.EXAMPLE
scripts\build-plugins.ps1
Release build of every plugin.

.EXAMPLE
scripts\build-plugins.ps1 gmail,teams -DebugBuild
Debug build of two plugins.

.EXAMPLE
scripts\build-plugins.ps1 -Install -CargoArgs --offline
Release build, then install for the current user.
#>
param(
    # Plugin folder names or ids to build (default: all).
    [Parameter(Position = 0)] [string[]] $Only,
    [switch] $DebugBuild,
    [switch] $Stage,
    [switch] $Install,
    # Folder holding the plugins (default: the plugins submodules of this repository).
    [string] $PluginsDir,
    # Extra arguments for cargo build.
    [string[]] $CargoArgs = @()
)

$ErrorActionPreference = 'Stop'
$taskbar = Split-Path $PSScriptRoot -Parent
if (-not $PluginsDir) { $PluginsDir = Join-Path $taskbar 'plugins' }
$PluginsDir = (Resolve-Path $PluginsDir).Path
$profileName = if ($DebugBuild) { 'debug' } else { 'release' }

# Top-level string keys of a plugin.toml (enough for id, command and icon).
function Read-Manifest([string] $dir) {
    $keys = @{}
    foreach ($line in Get-Content -LiteralPath (Join-Path $dir 'plugin.toml')) {
        if ($line -match '^\s*\[') { break }
        if ($line -match '^\s*(\w+)\s*=\s*"((?:[^"\\]|\\.)*)"') {
            $keys[$Matches[1]] = $Matches[2] -replace '\\(["\\])', '$1'
        } elseif ($line -match "^\s*(\w+)\s*=\s*'([^']*)'") {
            $keys[$Matches[1]] = $Matches[2]
        }
    }
    $keys
}

function Copy-Plugin([hashtable] $p, [string] $dest) {
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    Copy-Item -LiteralPath $p.Exe -Destination (Join-Path $dest $p.Command) -Force
    Copy-Item -LiteralPath (Join-Path $p.Dir 'plugin.toml') -Destination $dest -Force
    if ($p.Icon -and -not [IO.Path]::IsPathRooted($p.Icon)) {
        $icon = Join-Path $p.Dir $p.Icon
        if (Test-Path -LiteralPath $icon) {
            $to = Join-Path $dest $p.Icon
            New-Item -ItemType Directory -Force -Path (Split-Path $to -Parent) | Out-Null
            Copy-Item -LiteralPath $icon -Destination $to -Force
        }
    }
}

$plugins = @(
    Get-ChildItem -LiteralPath $PluginsDir -Directory |
        Where-Object { $_.Name -notmatch '^[_.]' -and $_.Name -ne 'target' } |
        Where-Object { (Test-Path (Join-Path $_.FullName 'plugin.toml')) -and (Test-Path (Join-Path $_.FullName 'Cargo.toml')) } |
        ForEach-Object {
            $m = Read-Manifest $_.FullName
            $id = if ($m.id) { $m.id } else { $_.Name }
            $command = if ($m.command) { $m.command } else { "$id.exe" }
            @{ Name = $_.Name; Dir = $_.FullName; Id = $id; Command = $command; Icon = $m.icon; Exe = $null }
        } |
        Where-Object { -not $Only -or $Only -contains $_.Name -or $Only -contains $_.Id }
)
if ($plugins.Count -eq 0) { throw "No plugins to build in $PluginsDir" }

$failed = @()
foreach ($p in $plugins) {
    Write-Host "== $($p.Id) ($profileName)" -ForegroundColor Cyan
    $cargo = @('build') + $(if ($DebugBuild) { @() } else { @('--release') }) + $CargoArgs
    # Run from the plugin folder so cargo picks up plugins\.cargo\config.toml (the shared target folder).
    Push-Location -LiteralPath $p.Dir
    try { & cargo @cargo } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) {
        $failed += $p.Id
        continue
    }
    $p.Exe = @(
        (Join-Path $PluginsDir "target\$profileName\$($p.Command)"),
        (Join-Path $p.Dir "target\$profileName\$($p.Command)")
    ) | Where-Object { Test-Path -LiteralPath $_ } |
        Sort-Object { (Get-Item -LiteralPath $_).LastWriteTime } -Descending |
        Select-Object -First 1
    if (-not $p.Exe) {
        Write-Warning "$($p.Id): built, but $($p.Command) was not found (does the Cargo binary target match the manifest command?)"
        $failed += $p.Id
        continue
    }
    $targets = @()
    if ($Stage) { $targets += Join-Path $taskbar "target\$profileName\plugins\$($p.Id)" }
    if ($Install) { $targets += Join-Path $env:APPDATA "Helm\plugins\$($p.Id)" }
    foreach ($dest in $targets) {
        try {
            Copy-Plugin $p $dest
            Write-Host "   -> $dest"
        } catch {
            Write-Warning "$($p.Id): could not copy to ${dest}: $($_.Exception.Message) (is the plugin running?)"
            $failed += $p.Id
        }
    }
}

$ok = @($plugins | Where-Object { $failed -notcontains $_.Id })
Write-Host ""
Write-Host "Built: $(($ok | ForEach-Object { $_.Id }) -join ', ')" -ForegroundColor Green
if ($failed.Count -gt 0) {
    Write-Host "Failed: $(($failed | Select-Object -Unique) -join ', ')" -ForegroundColor Red
    exit 1
}

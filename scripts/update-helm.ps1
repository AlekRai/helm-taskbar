<#
.SYNOPSIS
Rebuilds Helm itself and starts the new build in place of the running one.

.DESCRIPTION
Moves the running exe aside, builds the workspace, starts the new exe (it waits for the old instance to
exit, as the Update button's restart does), then ends the old instance. If the build fails the old exe is
put back and nothing is restarted. Plugins restart with Helm; rebuild just a plugin with update-plugin.ps1.
Run it from anywhere; it works on the checkout it lives in.

.EXAMPLE
scripts\update-helm.ps1
Release build and restart.
#>
param(
    [switch] $DebugBuild,
    [string[]] $CargoArgs = @()
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$profileName = if ($DebugBuild) { 'debug' } else { 'release' }
$exe = Join-Path $repo "target\$profileName\helm.exe"
$old = Join-Path $repo "target\$profileName\helm.old.exe"

# The main instance (not the --watchdog guardian) running this checkout's exe.
$procs = @(Get-CimInstance Win32_Process -Filter "Name = 'helm.exe'" |
    Where-Object { $_.ExecutablePath -eq $exe -and $_.CommandLine -notmatch '--watchdog' })

if ($procs.Count -gt 0) {
    Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
    Move-Item -LiteralPath $exe -Destination $old -Force
}

Push-Location -LiteralPath $repo
try {
    & cargo build --workspace $(if ($DebugBuild) { @() } else { @('--release') }) @CargoArgs
    $ok = ($LASTEXITCODE -eq 0) -and (Test-Path -LiteralPath $exe)
} finally { Pop-Location }

if (-not $ok) {
    if ($procs.Count -gt 0) {
        Remove-Item -LiteralPath $exe -Force -ErrorAction SilentlyContinue
        Move-Item -LiteralPath $old -Destination $exe -Force
    }
    Write-Host "Build failed; the running Helm was left alone." -ForegroundColor Red
    exit 1
}

$afterPid = if ($procs.Count -gt 0) { $procs[0].ProcessId } else { 0 }
Start-Process -FilePath $exe -ArgumentList @('--after', $afterPid) -WorkingDirectory $repo
foreach ($p in $procs) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }

Start-Sleep -Seconds 4
$now = @(Get-CimInstance Win32_Process -Filter "Name = 'helm.exe'" |
    Where-Object { $_.ExecutablePath -eq $exe -and $_.CommandLine -notmatch '--watchdog' })
if ($now.Count -eq 0) {
    Write-Host "Built, but the new Helm is not running." -ForegroundColor Red
    exit 1
}
Write-Host "Helm rebuilt and restarted (pid $($now[0].ProcessId))." -ForegroundColor Green

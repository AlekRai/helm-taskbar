<#
.SYNOPSIS
Smoke-tests the real Helm plugin host with a copy of an existing legacy configuration.
.DESCRIPTION
Build plugins first with build-plugins.ps1 -DebugBuild. The test redirects APPDATA to a temporary
directory, verifies migration and its backup, then uses isolated WebView2 profiles and local adapter
overrides. No taskbars are hidden, no accounts are accessed, and no RDP connections are launched.
#>
param(
    [Parameter(Mandatory)] [string] $ConfigPath
)

$ErrorActionPreference = 'Stop'
$source = (Resolve-Path -LiteralPath $ConfigPath).Path
$sourceHash = (Get-FileHash -LiteralPath $source).Hash
$root = Join-Path ([IO.Path]::GetTempPath()) ("helm-plugin-smoke-" + [guid]::NewGuid().ToString('N'))
$base = Join-Path $root 'Helm'
New-Item -ItemType Directory -Path $base | Out-Null
Copy-Item -LiteralPath $source -Destination (Join-Path $base 'config.toml')
$oldAppData = $env:APPDATA
$oldSmokeRoot = $env:HELM_PLUGIN_SMOKE_ROOT
$passed = $false
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $env:APPDATA = $root
    $env:HELM_PLUGIN_SMOKE_ROOT = $root
    & cargo test --offline --bin helm plugins::smoke::legacy_config_host_smoke -- --ignored --exact --nocapture --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw "Plugin host smoke test failed (exit $LASTEXITCODE). Logs: $base" }
    $passed = $true
} finally {
    $env:APPDATA = $oldAppData
    $env:HELM_PLUGIN_SMOKE_ROOT = $oldSmokeRoot
    Pop-Location
    if ((Get-FileHash -LiteralPath $source).Hash -ne $sourceHash) {
        throw "Source config changed during the test: $source"
    }
    if ($passed) {
        # WebView2 may finish releasing its isolated profile after the plugin exits.
        for ($attempt = 0; $attempt -lt 10; $attempt++) {
            try {
                Remove-Item -LiteralPath $root -Recurse -Force
                break
            } catch {
                if ($attempt -eq 9) { Write-Warning "Could not remove smoke-test data: $root ($($_.Exception.Message))" }
                else { Start-Sleep -Seconds 1 }
            }
        }
    } else {
        Write-Warning "Smoke-test data retained for diagnosis: $root"
    }
}

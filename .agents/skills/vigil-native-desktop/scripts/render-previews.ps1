<#
.SYNOPSIS
    Runs Vigil's headless Slint rendering tests and saves PNG previews.
.PARAMETER OutDir
    Destination directory for PNG previews (created if missing). Defaults to
    target/slint-previews inside the repository.
.PARAMETER Filter
    Optional cargo test filter (e.g. "compact", "settings", or empty for both).
#>
param(
    [string]$OutDir = "",
    [ValidateSet("both", "compact", "settings")]
    [string]$Filter = "both"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..\..")).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repoRoot "target\slint-previews"
}

if (-not (Test-Path (Join-Path $repoRoot "web\dist\index.html"))) {
    throw "web/dist/index.html is missing. Run 'npm run build-only' in web/ first."
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$resolvedOut = (Resolve-Path $OutDir).Path

Push-Location $repoRoot
try {
    $env:VIGIL_SKIP_WEB_BUILD = "1"
    $env:VIGIL_PREVIEW_DIR = $resolvedOut

    $suites = switch ($Filter) {
        "compact"  { @("compact::tests") }
        "settings" { @("settings::tests") }
        default    { @("compact::tests", "settings::tests") }
    }

    foreach ($suite in $suites) {
        Write-Host "==> cargo test $suite" -ForegroundColor Cyan
        cargo test $suite
        if ($LASTEXITCODE -ne 0) {
            exit $LASTEXITCODE
        }
    }

    Write-Host "`nGenerated previews in ${resolvedOut}:" -ForegroundColor Green
    Get-ChildItem -Path $resolvedOut -Filter "*.png" |
        Sort-Object Name |
        ForEach-Object { Write-Host ("  {0} ({1:N1} KiB)" -f $_.Name, ($_.Length / 1KB)) }
}
finally {
    Remove-Item Env:VIGIL_PREVIEW_DIR -ErrorAction SilentlyContinue
    Pop-Location
}

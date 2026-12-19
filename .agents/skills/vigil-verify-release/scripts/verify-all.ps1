<#
.SYNOPSIS
    Runs Vigil's CI verification suite locally (Web + Rust, plus optional
    Slint previews, Playwright E2E, and release smoke test).
.PARAMETER RustOnly
    Skip web checks and set VIGIL_SKIP_WEB_BUILD=1 (requires existing web/dist).
.PARAMETER WebOnly
    Run only the web/ checks (type-check, Vitest, build-only).
.PARAMETER Previews
    Also dump headless Slint PNG previews to target/slint-previews.
.PARAMETER E2e
    Also run Playwright E2E tests in web/ (stop any dev server on :8888 first).
.PARAMETER Smoke
    Build the release binary and run CI's HTTP smoke test on port 4599.
#>
param(
    [switch]$RustOnly,
    [switch]$WebOnly,
    [switch]$Previews,
    [switch]$E2e,
    [switch]$Smoke
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($RustOnly -and $WebOnly) {
    throw "Cannot combine -RustOnly and -WebOnly."
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..\..")).Path
$webDir = Join-Path $repoRoot "web"

function Invoke-Step {
    param([string]$Title, [scriptblock]$Body)
    Write-Host "`n==> $Title" -ForegroundColor Cyan
    & $Body
    if ($LASTEXITCODE -ne 0) {
        throw "Step failed ($LASTEXITCODE): $Title"
    }
}

Push-Location $repoRoot
try {
    if (-not $RustOnly) {
        Push-Location $webDir
        try {
            if (-not (Test-Path "node_modules")) {
                Invoke-Step "web: npm ci" { npm ci --no-audit --no-fund }
            }
            Invoke-Step "web: npm run type-check" { npm run type-check }
            Invoke-Step "web: vitest unit tests"  { npx vitest run --environment jsdom --root src/ }
            Invoke-Step "web: npm run build-only" { npm run build-only }
            if ($E2e) {
                Invoke-Step "web: playwright E2E" { npm run test:e2e }
            }
        }
        finally {
            Pop-Location
        }
    }

    if (-not $WebOnly) {
        # Web was just built above (or -RustOnly reuses existing web/dist),
        # so skip redundant Vite runs inside build.rs.
        if (-not (Test-Path (Join-Path $webDir "dist\index.html"))) {
            throw "web/dist/index.html is missing. Run without -RustOnly to build it."
        }
        $env:VIGIL_SKIP_WEB_BUILD = "1"

        Invoke-Step "rust: cargo fmt --check" { cargo fmt --check }
        Invoke-Step "rust: cargo clippy"      { cargo clippy --all-targets -- -D warnings }

        if ($Previews) {
            $previewDir = Join-Path $repoRoot "target\slint-previews"
            New-Item -ItemType Directory -Force -Path $previewDir | Out-Null
            $env:VIGIL_PREVIEW_DIR = $previewDir
            try {
                Invoke-Step "rust: cargo test (with Slint previews)" { cargo test }
            }
            finally {
                Remove-Item Env:VIGIL_PREVIEW_DIR -ErrorAction SilentlyContinue
            }
            Write-Host "Slint previews saved to $previewDir" -ForegroundColor Green
        }
        else {
            Invoke-Step "rust: cargo test" { cargo test }
        }

        if ($Smoke) {
            Invoke-Step "rust: cargo build --release" { cargo build --release }

            Write-Host "`n==> release smoke test (port 4599)" -ForegroundColor Cyan
            $bin = Join-Path $repoRoot "target\release\vigil.exe"
            if (-not (Test-Path $bin)) {
                $bin = Join-Path $repoRoot "target\release\vigil"
            }
            $proc = Start-Process -FilePath $bin -ArgumentList "--foreground", "--port", "4599" -PassThru -NoNewWindow
            try {
                $ready = $false
                for ($i = 0; $i -lt 30; $i++) {
                    try {
                        $null = Invoke-WebRequest -Uri "http://127.0.0.1:4599/system" -UseBasicParsing -TimeoutSec 2
                        $ready = $true
                        break
                    }
                    catch {
                        Start-Sleep -Seconds 1
                    }
                }
                if (-not $ready) {
                    throw "Vigil did not become ready on port 4599 within 30s (is another Vigil copy running?)."
                }
                Start-Sleep -Seconds 2

                $sys = Invoke-RestMethod -Uri "http://127.0.0.1:4599/system"
                foreach ($k in @("cpu", "gpu", "mem", "disk", "disks", "disk_io", "network", "user", "platform", "processes", "processes_metric", "processes_by_cpu", "usage_thresholds")) {
                    if (-not ($sys.PSObject.Properties.Name -contains $k)) {
                        throw "/system missing key '$k'"
                    }
                }
                if ($sys.mem.total -le 0) { throw "/system mem.total <= 0" }
                if ($sys.disk.total -le 0) { throw "/system disk.total <= 0" }
                if ($sys.disks.Count -eq 0) { throw "/system disks is empty" }
                if ($sys.processes.Count -eq 0) { throw "/system processes is empty" }

                $net = Invoke-RestMethod -Uri "http://127.0.0.1:4599/network"
                if ($net.interfaces.Count -eq 0) { throw "/network interfaces is empty" }

                $worker = Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:4599/worker"
                if (-not $worker.id -or -not ($worker.url -like "ws://*")) {
                    throw "/worker returned invalid payload"
                }

                $html = (Invoke-WebRequest -Uri "http://127.0.0.1:4599/" -UseBasicParsing).Content
                if ($html -notmatch '<div id="app">') { throw "/ missing #app mount" }
                if ($html -match '(/assets/index-[^"]+\.js)') {
                    $assetResp = Invoke-WebRequest -Uri ("http://127.0.0.1:4599" + $Matches[1]) -UseBasicParsing
                    if ($assetResp.StatusCode -ne 200) { throw "Dashboard JS asset returned $($assetResp.StatusCode)" }
                }
                else {
                    throw "Could not find fingerprinted index-*.js asset in /"
                }

                $controlCode = 0
                try {
                    $r = Invoke-WebRequest -Uri "http://127.0.0.1:4599/control/status" -UseBasicParsing
                    $controlCode = $r.StatusCode
                }
                catch {
                    if ($_.Exception.Response) {
                        $controlCode = [int]$_.Exception.Response.StatusCode
                    }
                }
                if ($controlCode -ne 404) {
                    throw "/control/status on public listener returned $controlCode (expected 404)"
                }

                Write-Host "Smoke test passed!" -ForegroundColor Green
            }
            finally {
                if (-not $proc.HasExited) {
                    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
                }
            }
        }
    }

    Write-Host "`nAll requested checks passed." -ForegroundColor Green
}
finally {
    Remove-Item Env:VIGIL_SKIP_WEB_BUILD -ErrorAction SilentlyContinue
    Pop-Location
}

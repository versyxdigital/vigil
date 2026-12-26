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

        $py = Get-Command python -ErrorAction SilentlyContinue
        if (-not $py) { $py = Get-Command python3 -ErrorAction SilentlyContinue }
        if ($py -and (Test-Path (Join-Path $repoRoot ".github\scripts\test_package_release.py"))) {
            Invoke-Step "packaging: python unittest" {
                & $py.Source -B -m unittest discover -s .github/scripts -p "test_*.py" -v
            }
        }

        if ($Smoke) {
            Invoke-Step "rust: cargo build --release" { cargo build --release }

            $bin = Join-Path $repoRoot "target\release\vigil.exe"
            if (-not (Test-Path $bin)) {
                $bin = Join-Path $repoRoot "target\release\vigil"
            }
            if ($py -and (Test-Path (Join-Path $repoRoot ".github\scripts\smoke_test.py"))) {
                Invoke-Step "release smoke test (port 4599 via smoke_test.py)" {
                    & $py.Source -B .github/scripts/smoke_test.py --binary $bin --port 4599
                }
            }
            else {
                throw "Python is required to run .github/scripts/smoke_test.py for -Smoke."
            }
        }
    }

    Write-Host "`nAll requested checks passed." -ForegroundColor Green
}
finally {
    Remove-Item Env:VIGIL_SKIP_WEB_BUILD -ErrorAction SilentlyContinue
    Pop-Location
}

<#
.SYNOPSIS
    Displays Vigil's local/remote release branch state, planned next SemVer bump,
    open release PR, recent GitHub Actions runs, and published GitHub Releases.

.PARAMETER Fetch
    Run `git fetch origin --tags` before inspecting refs.

.PARAMETER Repo
    GitHub repository slug (default: versyxdigital/vigil).
#>
[CmdletBinding()]
param(
    [switch]$Fetch,
    [string]$Repo = 'versyxdigital/vigil'
)

$ErrorActionPreference = 'Stop'

function Write-Section([string]$Title) {
    Write-Host ""
    Write-Host "=== $Title ===" -ForegroundColor Cyan
}

if ($Fetch) {
    Write-Host "Fetching origin refs and tags..." -ForegroundColor DarkGray
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & git fetch origin --tags 2>&1 | Out-Null
    } finally {
        $ErrorActionPreference = $prevEap
        $global:LASTEXITCODE = 0
    }
}

Write-Section "Git Branch & Working Tree"
$branch = (& git rev-parse --abbrev-ref HEAD).Trim()
$headSha = (& git rev-parse --short HEAD).Trim()
Write-Host "Current branch : $branch ($headSha)"

$dirty = @(& git status --short)
if ($dirty.Count -eq 0) {
    Write-Host "Working tree   : clean" -ForegroundColor Green
} else {
    Write-Host "Working tree   : $($dirty.Count) modified/untracked item(s)" -ForegroundColor Yellow
    $dirty | ForEach-Object { Write-Host "  $_" }
}

foreach ($ref in @('main', 'origin/main', 'develop', 'origin/develop', 'origin/release/next')) {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $line = & git log -n 1 --format="%h  %s" $ref 2>$null
        if ($LASTEXITCODE -eq 0 -and $line) {
            Write-Host ("{0,-20}: {1}" -f $ref, $line)
        }
    } finally {
        $ErrorActionPreference = $prevEap
        $global:LASTEXITCODE = 0
    }
}

Write-Section "Planned Next Release (origin/main..HEAD)"
$py = Get-Command python -ErrorAction SilentlyContinue
if (-not $py) { $py = Get-Command python3 -ErrorAction SilentlyContinue }
if ($py -and (Test-Path '.github/scripts/bump_version.py')) {
    & $py.Source -B .github/scripts/bump_version.py plan --base-ref origin/main --head-ref HEAD
} else {
    Write-Host "Skipped (python or .github/scripts/bump_version.py not found)." -ForegroundColor Yellow
}

$gh = Get-Command gh -ErrorAction SilentlyContinue
if (-not $gh) {
    Write-Host ""
    Write-Host "GitHub CLI (gh) not found; skipping remote PR/Actions/Release checks." -ForegroundColor Yellow
    exit 0
}

Write-Section "GitHub Actions PR Permission"
$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
try {
    $permJson = & gh api "repos/$Repo/actions/permissions/workflow" 2>$null
    if ($LASTEXITCODE -eq 0 -and $permJson) {
        $perm = $permJson | ConvertFrom-Json
        $color = if ($perm.can_approve_pull_request_reviews) { 'Green' } else { 'Yellow' }
        Write-Host "default_workflow_permissions     : $($perm.default_workflow_permissions)"
        Write-Host "can_approve_pull_request_reviews : $($perm.can_approve_pull_request_reviews)" -ForegroundColor $color
    } else {
        Write-Host "Could not query workflow permissions." -ForegroundColor Yellow
    }

    $secrets = @(& gh secret list --repo $Repo 2>$null | Select-String -Pattern '^RELEASE_PR_TOKEN\b')
    Write-Host "RELEASE_PR_TOKEN secret          : $(if ($secrets.Count -gt 0) { 'configured' } else { 'not set (using GITHUB_TOKEN)' })"
} finally {
    $ErrorActionPreference = $prevEap
    $global:LASTEXITCODE = 0
}

Write-Section "Open Release PR (release/next -> main)"
$prJson = & gh pr list --repo $Repo --base main --head release/next --state open --json number,title,url,updatedAt
$prs = $prJson | ConvertFrom-Json
if ($prs.Count -eq 0) {
    Write-Host "None open."
} else {
    foreach ($pr in $prs) {
        Write-Host "#$($pr.number) $($pr.title) — $($pr.url) (updated $($pr.updatedAt))" -ForegroundColor Green
    }
}

Write-Section "Recent Workflow Runs"
& gh run list --repo $Repo --limit 6

Write-Section "Latest GitHub Releases"
& gh release list --repo $Repo --limit 3

exit 0

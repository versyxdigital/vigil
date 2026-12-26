//! Self-updater backed by GitHub Releases.
//!
//! Checks ``versyxdigital/vigil`` on GitHub Releases over pinned HTTPS (with
//! ``ETag`` / ``If-None-Match`` caching so repeated checks stay gentle on the
//! unauthenticated API rate limit), streams ``SHA256SUMS.txt`` and
//! ``vigil.exe`` off the runtime thread with live progress, verifies both the
//! Windows PE ``MZ`` header and constant-time SHA-256 digest before staging,
//! and atomically swaps + relaunches the executable on Windows with automatic
//! rollback if anything fails.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{
    ACCEPT, ETAG, HeaderMap, HeaderName, HeaderValue, IF_NONE_MATCH, RETRY_AFTER, USER_AGENT,
};
use reqwest::redirect;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::{mpsc::UnboundedSender, watch};
use tokio::task::JoinHandle;
use url::Url;

use crate::config::{self, UpdatePrefs};
use crate::supervisor::Command as SupervisorCommand;

pub const DEFAULT_GITHUB_REPO: &str = "versyxdigital/vigil";
pub const DEFAULT_RELEASES_PAGE_URL: &str = "https://github.com/versyxdigital/vigil/releases";
pub const ASSET_NAME: &str = "vigil.exe";
pub const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";
pub const POST_UPDATE_WAIT_PID_FLAG: &str = "--post-update-wait-pid";

pub const MAX_RELEASE_BODY_BYTES: usize = 64 * 1024;
pub const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
pub const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;

const MAX_API_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
const CONNECT_TIMEOUT_SECS: u64 = 10;
const METADATA_TIMEOUT_SECS: u64 = 15;
const DOWNLOAD_TIMEOUT_SECS: u64 = 300;
const PROGRESS_REPORT_STEP_BYTES: u64 = 64 * 1024;
const ENV_UPDATE_URL: &str = "VIGIL_UPDATE_URL";
const ENV_DISABLE_STARTUP_CHECK: &str = "VIGIL_DISABLE_STARTUP_UPDATE_CHECK";
const HANDOFF_WAIT_TIMEOUT_MS: u32 = 15_000;
const OLD_CLEANUP_RETRY_ATTEMPTS: usize = 20;
const OLD_CLEANUP_RETRY_DELAY_MS: u64 = 100;

#[cfg(windows)]
const TRAY_CHILD_ENV: &str = "VIGIL_TRAY_CHILD";
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ─── SemVer 2.0.0 ────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PreReleaseId {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PreReleaseId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for PreReleaseId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Pure-Rust SemVer 2.0.0 version parser and comparator.
///
/// Accepts an optional leading ``v``/``V`` prefix, compares numeric vs.
/// alphanumeric pre-release identifiers according to SemVer 2.0.0 §11, and
/// ignores ``+build`` metadata during comparison.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreReleaseId>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        if stripped.is_empty() || stripped.bytes().any(|b| b.is_ascii_whitespace()) {
            return None;
        }

        let without_build = match stripped.split_once('+') {
            Some((before, build)) => {
                if !is_valid_build_metadata(build) {
                    return None;
                }
                before
            }
            None => stripped,
        };

        let (core, pre_raw) = match without_build.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (without_build, None),
        };

        let mut core_parts = core.split('.');
        let major = parse_semver_numeric(core_parts.next()?)?;
        let minor = parse_semver_numeric(core_parts.next()?)?;
        let patch = parse_semver_numeric(core_parts.next()?)?;
        if core_parts.next().is_some() {
            return None;
        }

        let mut pre = Vec::new();
        if let Some(p) = pre_raw {
            if p.is_empty() {
                return None;
            }
            for seg in p.split('.') {
                if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                if seg.bytes().all(|b| b.is_ascii_digit()) {
                    pre.push(PreReleaseId::Numeric(parse_semver_numeric(seg)?));
                } else {
                    pre.push(PreReleaseId::AlphaNumeric(seg.to_string()));
                }
            }
        }

        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            f.write_str("-")?;
            for (idx, id) in self.pre.iter().enumerate() {
                if idx > 0 {
                    f.write_str(".")?;
                }
                match id {
                    PreReleaseId::Numeric(n) => write!(f, "{n}")?,
                    PreReleaseId::AlphaNumeric(s) => f.write_str(s)?,
                }
            }
        }
        Ok(())
    }
}

fn parse_semver_numeric(segment: &str) -> Option<u64> {
    if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if segment.len() > 1 && segment.starts_with('0') {
        return None;
    }
    segment.parse::<u64>().ok()
}

fn is_valid_build_metadata(build: &str) -> bool {
    if build.is_empty() {
        return false;
    }
    build
        .split('.')
        .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

// ─── Data Types ──────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    pub asset_name: String,
    pub asset_size: u64,
    #[serde(skip_serializing)]
    pub asset_download_url: String,
    #[serde(skip_serializing)]
    pub checksums_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current_version: String,
        latest_version: Option<String>,
    },
    UpdateAvailable(UpdateReleaseInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheckResult {
    pub outcome: UpdateCheckOutcome,
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStage {
    FetchingChecksums,
    DownloadingBinary,
    VerifyingChecksum,
    ReadyToInstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub stage: DownloadStage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StagedUpdate {
    pub version: String,
    pub staged_path: PathBuf,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum InstallEligibility {
    Supported { exe_path: PathBuf },
    CargoCheckout { exe_path: PathBuf },
    ReadOnlyDirectory { exe_path: PathBuf },
    UnsupportedPlatform,
}

impl InstallEligibility {
    pub fn kind(&self) -> EligibilityKind {
        match self {
            Self::Supported { .. } => EligibilityKind::Supported,
            Self::CargoCheckout { .. } => EligibilityKind::CargoCheckout,
            Self::ReadOnlyDirectory { .. } => EligibilityKind::ReadOnlyDirectory,
            Self::UnsupportedPlatform => EligibilityKind::UnsupportedPlatform,
        }
    }

    pub fn is_supported(&self) -> bool {
        matches!(self, Self::Supported { .. })
    }

    pub fn exe_path(&self) -> Option<&Path> {
        match self {
            Self::Supported { exe_path }
            | Self::CargoCheckout { exe_path }
            | Self::ReadOnlyDirectory { exe_path } => Some(exe_path.as_path()),
            Self::UnsupportedPlatform => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EligibilityKind {
    Supported,
    CargoCheckout,
    ReadOnlyDirectory,
    UnsupportedPlatform,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Ready,
    Installing,
    Error,
}

/// Serialisable snapshot of the updater's state shared across the native
/// Settings window, compact banner, tray menu, and ``GET /control/update``.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateSnapshot {
    pub phase: UpdatePhase,
    pub current_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<UpdateReleaseInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<DownloadProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staged: Option<StagedUpdate>,
    pub eligibility: EligibilityKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exe_path: Option<String>,
    pub check_on_launch: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    pub releases_url: String,
}

impl UpdateSnapshot {
    /// True when an update is available and the user has not skipped that
    /// exact version.
    #[allow(dead_code)]
    pub fn has_actionable_update(&self) -> bool {
        match self.phase {
            UpdatePhase::Available => self
                .release
                .as_ref()
                .is_some_and(|r| !self.is_skipped(&r.version)),
            UpdatePhase::Downloading | UpdatePhase::Ready | UpdatePhase::Installing => true,
            _ => false,
        }
    }

    #[allow(dead_code)]
    pub fn is_skipped(&self, version: &str) -> bool {
        let Some(skipped) = self.skipped_version.as_deref() else {
            return false;
        };
        let Some(norm) = UpdatePrefs::normalise_version(version) else {
            return false;
        };
        skipped.eq_ignore_ascii_case(&norm)
    }
}

#[derive(Debug, Deserialize)]
struct GitHubReleasePayload {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAssetPayload>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetPayload {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
}

// ─── URL & Transport Security ────────────────────────────────────────

/// Returns ``true`` when ``VIGIL_DISABLE_STARTUP_UPDATE_CHECK`` is set to a
/// truthy value (``1``, ``true``, ``yes``, or ``on``).
pub fn startup_update_check_disabled() -> bool {
    std::env::var(ENV_DISABLE_STARTUP_CHECK)
        .ok()
        .is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

/// Validates an update metadata, checksum, or binary download URL against our
/// pinned HTTPS GitHub host allowlist (default port 443 only, no trailing dots,
/// no userinfo). Loopback HTTP is permitted strictly when ``allow_loopback_http``
/// is ``true`` (explicit ``VIGIL_UPDATE_URL`` override or isolated tests).
pub fn is_allowed_update_url(url: &Url, allow_loopback_http: bool) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }

    let Some(host_raw) = url.host_str() else {
        return false;
    };
    if host_raw.is_empty() || host_raw.ends_with('.') {
        return false;
    }
    let host = host_raw.to_ascii_lowercase();

    match url.scheme() {
        "https" => url.port().is_none() && is_allowed_github_host(&host),
        "http" => allow_loopback_http && is_loopback_host(&host),
        _ => false,
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost")
}

fn is_allowed_github_host(host: &str) -> bool {
    matches!(
        host,
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

fn is_allowed_release_html_url(url: &Url, allow_loopback_http: bool) -> bool {
    if !is_allowed_update_url(url, allow_loopback_http) {
        return false;
    }
    match url.scheme() {
        "https" => url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("github.com")),
        "http" => allow_loopback_http,
        _ => false,
    }
}

fn default_latest_release_url() -> String {
    format!("https://api.github.com/repos/{DEFAULT_GITHUB_REPO}/releases/latest")
}

fn resolve_update_endpoint_from_env() -> Result<(String, bool), String> {
    match std::env::var(ENV_UPDATE_URL) {
        Ok(raw) if !raw.trim().is_empty() => {
            let trimmed = raw.trim();
            let parsed =
                Url::parse(trimmed).map_err(|e| format!("Invalid {ENV_UPDATE_URL}: {e}"))?;
            if !is_allowed_update_url(&parsed, true) {
                return Err(format!(
                    "{ENV_UPDATE_URL} must use HTTPS on GitHub or loopback HTTP (http://127.0.0.1 or http://localhost)."
                ));
            }
            let allow_loopback = parsed.scheme() == "http"
                && parsed.host_str().is_some_and(|h| {
                    !h.ends_with('.') && is_loopback_host(&h.to_ascii_lowercase())
                });
            Ok((parsed.to_string(), allow_loopback))
        }
        _ => Ok((default_latest_release_url(), false)),
    }
}

fn env_allows_loopback_http() -> bool {
    resolve_update_endpoint_from_env()
        .map(|(_, allow_loopback)| allow_loopback)
        .unwrap_or(false)
}

fn validate_redirect_hop(
    previous: &[Url],
    next: &Url,
    allow_loopback_http: bool,
) -> Result<(), String> {
    if previous.len() >= MAX_REDIRECTS {
        return Err("Too many redirects while contacting the update server.".to_string());
    }
    if previous.iter().any(|u| u.scheme() == "https") && next.scheme() != "https" {
        return Err(format!(
            "Blocked HTTPS-to-{} redirect downgrade (host={}).",
            next.scheme(),
            next.host_str().unwrap_or("<unknown>")
        ));
    }
    if !is_allowed_update_url(next, allow_loopback_http) {
        return Err(format!(
            "Blocked redirect to disallowed update URL (scheme={}, host={}).",
            next.scheme(),
            next.host_str().unwrap_or("<unknown>")
        ));
    }
    Ok(())
}

fn build_http_client(
    allow_loopback_http: bool,
    timeout_secs: u64,
) -> Result<reqwest::Client, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let policy = redirect::Policy::custom(move |attempt| {
        match validate_redirect_hop(attempt.previous(), attempt.url(), allow_loopback_http) {
            Ok(()) => attempt.follow(),
            Err(msg) => attempt.error(msg),
        }
    });

    let mut builder = reqwest::Client::builder()
        .redirect(policy)
        .https_only(!allow_loopback_http)
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_secs(timeout_secs));

    if allow_loopback_http {
        builder = builder.no_proxy();
    }

    builder
        .build()
        .map_err(|e| format!("Couldn't initialise the update HTTP client: {e}"))
}

fn build_user_agent(version: &str) -> String {
    let clean: String = version
        .trim()
        .chars()
        .filter(|c| c.is_ascii_graphic() && !c.is_ascii_whitespace())
        .take(48)
        .collect();
    if clean.is_empty() {
        format!("Vigil/{}", env!("CARGO_PKG_VERSION"))
    } else {
        format!("Vigil/{clean}")
    }
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_string()
}

async fn read_capped_bytes(
    mut response: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(len) = response.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "{label} exceeds the maximum allowed size ({max_bytes} bytes)."
        ));
    }

    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("Failed reading {label}: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "{label} exceeds the maximum allowed size ({max_bytes} bytes)."
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn format_rate_limit_error(status: reqwest::StatusCode, headers: &HeaderMap) -> String {
    let remaining_zero = headers
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "0");
    let retry_after = headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if status == reqwest::StatusCode::TOO_MANY_REQUESTS || remaining_zero || retry_after.is_some() {
        if let Some(secs) = retry_after {
            format!(
                "GitHub API rate limit reached (HTTP {}). Try again in {secs} s or open GitHub Releases manually.",
                status.as_u16()
            )
        } else {
            format!(
                "GitHub API rate limit reached (HTTP {}). Try again later or open GitHub Releases manually.",
                status.as_u16()
            )
        }
    } else {
        format!(
            "GitHub API access denied or rate limited (HTTP {}). Try again later or open GitHub Releases manually.",
            status.as_u16()
        )
    }
}

// ─── Release Metadata Check ──────────────────────────────────────────

/// Checks GitHub Releases (or ``VIGIL_UPDATE_URL`` when overridden to a
/// loopback test server) for a newer stable release containing both
/// ``vigil.exe`` and ``SHA256SUMS.txt``.
pub async fn check_for_update(
    current_version: &str,
    cached_etag: Option<&str>,
    cached_release: Option<&UpdateReleaseInfo>,
) -> Result<UpdateCheckResult, String> {
    let (endpoint, allow_loopback_http) = resolve_update_endpoint_from_env()?;
    check_for_update_with_endpoint(
        &endpoint,
        allow_loopback_http,
        current_version,
        cached_etag,
        cached_release,
    )
    .await
}

/// Explicit-endpoint variant of ``check_for_update`` for race-free tests.
pub async fn check_for_update_with_endpoint(
    endpoint_url: &str,
    allow_loopback_http: bool,
    current_version: &str,
    cached_etag: Option<&str>,
    cached_release: Option<&UpdateReleaseInfo>,
) -> Result<UpdateCheckResult, String> {
    let current_ver = SemVer::parse(current_version)
        .ok_or_else(|| format!("Invalid current version: {current_version}"))?;

    let parsed_endpoint =
        Url::parse(endpoint_url.trim()).map_err(|e| format!("Invalid update endpoint URL: {e}"))?;
    if !is_allowed_update_url(&parsed_endpoint, allow_loopback_http) {
        return Err(format!(
            "Disallowed update endpoint URL (scheme={}, host={}).",
            parsed_endpoint.scheme(),
            parsed_endpoint.host_str().unwrap_or("<unknown>")
        ));
    }

    let client = build_http_client(allow_loopback_http, METADATA_TIMEOUT_SECS)?;

    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_str(&build_user_agent(current_version))
            .unwrap_or_else(|_| HeaderValue::from_static("Vigil")),
    );
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/vnd.github+json"),
    );
    headers.insert(
        HeaderName::from_static("x-github-api-version"),
        HeaderValue::from_static("2022-11-28"),
    );
    if let Some(etag) = cached_etag.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(val) = HeaderValue::from_str(etag)
    {
        headers.insert(IF_NONE_MATCH, val);
    }

    let response = client
        .get(parsed_endpoint)
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("Couldn't check for updates: {e}"))?;

    let status = response.status();
    let response_etag = response
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    if status == reqwest::StatusCode::NOT_MODIFIED {
        let preserved_etag = response_etag.or_else(|| cached_etag.map(str::to_string));
        if let Some(cached) = cached_release
            && let Some(latest_ver) = SemVer::parse(&cached.version)
        {
            if !latest_ver.is_prerelease() && latest_ver > current_ver {
                return Ok(UpdateCheckResult {
                    outcome: UpdateCheckOutcome::UpdateAvailable(cached.clone()),
                    etag: preserved_etag,
                });
            }
            return Ok(UpdateCheckResult {
                outcome: UpdateCheckOutcome::UpToDate {
                    current_version: current_ver.to_string(),
                    latest_version: Some(latest_ver.to_string()),
                },
                etag: preserved_etag,
            });
        }
        return Ok(UpdateCheckResult {
            outcome: UpdateCheckOutcome::UpToDate {
                current_version: current_ver.to_string(),
                latest_version: None,
            },
            etag: preserved_etag,
        });
    }

    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(UpdateCheckResult {
            outcome: UpdateCheckOutcome::UpToDate {
                current_version: current_ver.to_string(),
                latest_version: None,
            },
            etag: response_etag,
        });
    }

    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return Err(format_rate_limit_error(status, response.headers()));
    }

    if !status.is_success() {
        return Err(format!("Update server returned HTTP {}.", status.as_u16()));
    }

    let body_bytes =
        read_capped_bytes(response, MAX_API_RESPONSE_BYTES, "GitHub release metadata").await?;
    let payload: GitHubReleasePayload = serde_json::from_slice(&body_bytes)
        .map_err(|e| format!("Couldn't parse release metadata: {e}"))?;

    if payload.draft || payload.prerelease {
        return Ok(UpdateCheckResult {
            outcome: UpdateCheckOutcome::UpToDate {
                current_version: current_ver.to_string(),
                latest_version: None,
            },
            etag: response_etag,
        });
    }

    let Some(latest_ver) = SemVer::parse(&payload.tag_name) else {
        return Ok(UpdateCheckResult {
            outcome: UpdateCheckOutcome::UpToDate {
                current_version: current_ver.to_string(),
                latest_version: None,
            },
            etag: response_etag,
        });
    };

    if latest_ver.is_prerelease() {
        return Ok(UpdateCheckResult {
            outcome: UpdateCheckOutcome::UpToDate {
                current_version: current_ver.to_string(),
                latest_version: None,
            },
            etag: response_etag,
        });
    }

    if latest_ver <= current_ver {
        return Ok(UpdateCheckResult {
            outcome: UpdateCheckOutcome::UpToDate {
                current_version: current_ver.to_string(),
                latest_version: Some(latest_ver.to_string()),
            },
            etag: response_etag,
        });
    }

    let binary_asset = payload.assets.iter().find(|a| a.name == ASSET_NAME);
    let checksums_asset = payload
        .assets
        .iter()
        .find(|a| a.name == CHECKSUMS_ASSET_NAME);

    // Require BOTH ``vigil.exe`` and ``SHA256SUMS.txt`` before offering an
    // update. Omit ``etag`` here so a retry picks up assets as soon as the
    // release workflow finishes uploading them.
    let (Some(binary_asset), Some(checksums_asset)) = (binary_asset, checksums_asset) else {
        return Ok(UpdateCheckResult {
            outcome: UpdateCheckOutcome::UpToDate {
                current_version: current_ver.to_string(),
                latest_version: Some(latest_ver.to_string()),
            },
            etag: None,
        });
    };

    let binary_url = Url::parse(binary_asset.browser_download_url.trim())
        .map_err(|e| format!("Invalid release asset download URL: {e}"))?;
    if !is_allowed_update_url(&binary_url, allow_loopback_http) {
        return Err(format!(
            "Release binary download URL points to a disallowed host: {}.",
            binary_url.host_str().unwrap_or("<unknown>")
        ));
    }

    let checksums_url = Url::parse(checksums_asset.browser_download_url.trim())
        .map_err(|e| format!("Invalid checksums download URL: {e}"))?;
    if !is_allowed_update_url(&checksums_url, allow_loopback_http) {
        return Err(format!(
            "Release checksums URL points to a disallowed host: {}.",
            checksums_url.host_str().unwrap_or("<unknown>")
        ));
    }

    let html_url = payload
        .html_url
        .as_deref()
        .map(str::trim)
        .and_then(|u| Url::parse(u).ok())
        .filter(|u| is_allowed_release_html_url(u, allow_loopback_http))
        .map(|u| u.to_string())
        .unwrap_or_else(|| DEFAULT_RELEASES_PAGE_URL.to_string());

    let display_name = payload
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(payload.tag_name.trim())
        .to_string();

    let body = truncate_utf8_bytes(
        payload.body.as_deref().unwrap_or_default(),
        MAX_RELEASE_BODY_BYTES,
    );

    Ok(UpdateCheckResult {
        outcome: UpdateCheckOutcome::UpdateAvailable(UpdateReleaseInfo {
            version: latest_ver.to_string(),
            tag_name: payload.tag_name,
            name: display_name,
            body,
            html_url,
            published_at: payload.published_at,
            asset_name: binary_asset.name.clone(),
            asset_size: binary_asset.size,
            asset_download_url: binary_url.to_string(),
            checksums_download_url: checksums_url.to_string(),
        }),
        etag: response_etag,
    })
}

// ─── SHA-256 Parsing & Constant-Time Comparison ──────────────────────

/// Parses ``SHA256SUMS.txt`` (LF or CRLF, optional UTF-8 BOM, optional GNU ``*``
/// binary prefix) and returns the lowercase 64-character hex digest for
/// ``target_asset``. Fails closed if conflicting entries exist.
pub fn parse_sha256sums(content: &str, target_asset: &str) -> Option<String> {
    let cleaned = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let mut matched: Option<String> = None;

    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(split_idx) = line.find([' ', '\t']) else {
            continue;
        };
        let hash_part = &line[..split_idx];
        if hash_part.len() != 64 || !hash_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let rest = line[split_idx..].trim_start_matches([' ', '\t']);
        let filename = rest.strip_prefix('*').unwrap_or(rest).trim();
        if filename == target_asset {
            let lower = hash_part.to_ascii_lowercase();
            if let Some(prev) = &matched {
                if prev != &lower {
                    return None;
                }
            } else {
                matched = Some(lower);
            }
        }
    }

    matched
}

fn hex_to_32_bytes(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn ct_eq_32(a: &[u8], b: &[u8; 32]) -> bool {
    a.len() == 32
        && a.iter()
            .zip(b.iter())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn random_hex_suffix() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        let fallback = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ u64::from(std::process::id());
        bytes = fallback.to_le_bytes();
    }
    bytes_to_hex(&bytes)
}

// ─── Filesystem Safety & Streaming Download ──────────────────────────

fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn reject_symlink_or_reparse_point(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) {
                return Err(format!(
                    "Refusing to follow symlink or reparse point: {}.",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "Failed inspecting path metadata for {}: {e}",
            path.display()
        )),
    }
}

fn reject_ancestors_reparse_points(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        for ancestor in path.ancestors() {
            if ancestor.as_os_str().is_empty() || ancestor.parent().is_none() {
                break;
            }
            reject_symlink_or_reparse_point(ancestor)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // On Unix (notably macOS, where ``/var`` and ``/tmp`` are OS-owned
        // symlinks into ``/private``), walking root ancestors rejects valid
        // directories. Inspect the target path itself; callers also check
        // each Vigil-managed staging directory and file individually.
        reject_symlink_or_reparse_point(path)
    }
}

/// Opens a regular disk file for reading without following NTFS reparse
/// points, preventing symlink TOCTOU and non-disk handle tricks.
fn open_regular_file_no_reparse(path: &Path) -> Result<fs::File, String> {
    reject_symlink_or_reparse_point(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_TYPE_DISK, GetFileInformationByHandle, GetFileType,
        };

        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("Failed opening {}: {e}", path.display()))?;

        let raw = file.as_raw_handle();
        // SAFETY: ``raw`` is a valid open file handle owned by ``file``.
        let file_type = unsafe { GetFileType(raw) };
        if file_type != FILE_TYPE_DISK {
            return Err(format!(
                "Refusing non-disk file handle for {}.",
                path.display()
            ));
        }

        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: ``raw`` is a valid open handle and ``info`` is a valid out-pointer.
        if unsafe { GetFileInformationByHandle(raw, &mut info) } == 0 {
            return Err(format!(
                "Failed inspecting opened file handle for {}.",
                path.display()
            ));
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(format!(
                "Refusing to follow symlink or reparse point: {}.",
                path.display()
            ));
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return Err(format!(
                "Expected regular file, found directory: {}.",
                path.display()
            ));
        }
        Ok(file)
    }

    #[cfg(not(windows))]
    {
        fs::File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))
    }
}

/// Owns the async ``.part`` handle and deletes incomplete files on error,
/// cancellation, or drop.
struct PartFileGuard {
    path: PathBuf,
    file: Option<tokio::fs::File>,
    armed: bool,
}

impl PartFileGuard {
    fn create(path: PathBuf) -> Result<Self, String> {
        reject_symlink_or_reparse_point(&path)?;
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("Failed creating staging file {}: {e}", path.display()))?;
        Ok(Self {
            path,
            file: Some(tokio::fs::File::from_std(file)),
            armed: true,
        })
    }

    async fn write_all(&mut self, bytes: &[u8]) -> Result<(), String> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| "Staging file handle already closed.".to_string())?;
        file.write_all(bytes)
            .await
            .map_err(|e| format!("Failed writing update staging file: {e}"))
    }

    async fn flush_and_close(&mut self) -> Result<(), String> {
        if let Some(mut file) = self.file.take() {
            file.flush()
                .await
                .map_err(|e| format!("Failed flushing update staging file: {e}"))?;
            file.sync_all()
                .await
                .map_err(|e| format!("Failed syncing update staging file: {e}"))?;
        }
        Ok(())
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    async fn cleanup_async(mut self) {
        drop(self.file.take());
        if !self.armed {
            return;
        }
        self.armed = false;
        let path = self.path.clone();
        let _ = tokio::task::spawn_blocking(move || remove_part_file_with_retry(&path)).await;
    }
}

fn remove_part_file_with_retry(path: &Path) {
    for attempt in 0..=5 {
        if fs::remove_file(path).is_ok() || fs::symlink_metadata(path).is_err() {
            break;
        }
        if attempt < 5 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.armed {
            return;
        }
        let path = self.path.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || remove_part_file_with_retry(&path));
        } else {
            remove_part_file_with_retry(&path);
        }
    }
}

/// Downloads ``SHA256SUMS.txt`` and ``vigil.exe`` into
/// ``<data_dir>/updates/v<version>/``, verifies the Windows PE ``MZ`` header
/// and constant-time SHA-256 checksum, and atomically promotes the verified
/// file from ``.part`` to ``vigil.exe``.
pub async fn download_and_verify_update_to_dir<F>(
    release: &UpdateReleaseInfo,
    data_dir: &Path,
    allow_loopback_http: bool,
    on_progress: F,
) -> Result<StagedUpdate, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    let ver = SemVer::parse(&release.version)
        .ok_or_else(|| format!("Invalid release version: {}", release.version))?;

    let checksums_url = Url::parse(release.checksums_download_url.trim())
        .map_err(|e| format!("Invalid checksums URL: {e}"))?;
    if !is_allowed_update_url(&checksums_url, allow_loopback_http) {
        return Err(format!(
            "Blocked checksums download from disallowed host: {}.",
            checksums_url.host_str().unwrap_or("<unknown>")
        ));
    }

    let binary_url = Url::parse(release.asset_download_url.trim())
        .map_err(|e| format!("Invalid binary download URL: {e}"))?;
    if !is_allowed_update_url(&binary_url, allow_loopback_http) {
        return Err(format!(
            "Blocked binary download from disallowed host: {}.",
            binary_url.host_str().unwrap_or("<unknown>")
        ));
    }

    let client = build_http_client(allow_loopback_http, DOWNLOAD_TIMEOUT_SECS)?;
    let ua = HeaderValue::from_str(&build_user_agent(env!("CARGO_PKG_VERSION")))
        .unwrap_or_else(|_| HeaderValue::from_static("Vigil"));

    on_progress(DownloadProgress {
        downloaded_bytes: 0,
        total_bytes: (release.asset_size > 0).then_some(release.asset_size),
        stage: DownloadStage::FetchingChecksums,
    });

    // 1. Download and parse SHA256SUMS.txt (capped at 64 KiB).
    let checksums_resp = client
        .get(checksums_url)
        .header(USER_AGENT, ua.clone())
        .send()
        .await
        .map_err(|e| format!("Failed downloading {CHECKSUMS_ASSET_NAME}: {e}"))?;

    if !checksums_resp.status().is_success() {
        return Err(format!(
            "Failed downloading {CHECKSUMS_ASSET_NAME} (HTTP {}).",
            checksums_resp.status().as_u16()
        ));
    }

    let checksums_bytes =
        read_capped_bytes(checksums_resp, MAX_CHECKSUMS_BYTES, CHECKSUMS_ASSET_NAME).await?;
    let checksums_text = String::from_utf8(checksums_bytes)
        .map_err(|_| format!("{CHECKSUMS_ASSET_NAME} is not valid UTF-8."))?;

    let expected_hex = parse_sha256sums(&checksums_text, ASSET_NAME).ok_or_else(|| {
        format!("{CHECKSUMS_ASSET_NAME} is missing a valid SHA-256 entry for {ASSET_NAME}.")
    })?;
    let expected_digest = hex_to_32_bytes(&expected_hex)
        .ok_or_else(|| format!("Invalid SHA-256 digest for {ASSET_NAME}."))?;

    // 2. Prepare staging directory off the runtime thread.
    let updates_root = data_dir.join("updates");
    let staging_dir = updates_root.join(format!("v{ver}"));
    let final_path = staging_dir.join(ASSET_NAME);
    let part_path = staging_dir.join(format!("{ASSET_NAME}.{}.part", random_hex_suffix()));

    let prep_data_dir = data_dir.to_path_buf();
    let prep_updates_root = updates_root.clone();
    let prep_staging_dir = staging_dir.clone();
    let prep_final_path = final_path.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        reject_ancestors_reparse_points(&prep_data_dir)?;
        reject_symlink_or_reparse_point(&prep_updates_root)?;
        fs::create_dir_all(&prep_updates_root).map_err(|e| {
            format!(
                "Failed creating updates directory {}: {e}",
                prep_updates_root.display()
            )
        })?;
        reject_symlink_or_reparse_point(&prep_updates_root)?;

        reject_symlink_or_reparse_point(&prep_staging_dir)?;
        fs::create_dir_all(&prep_staging_dir).map_err(|e| {
            format!(
                "Failed creating staging directory {}: {e}",
                prep_staging_dir.display()
            )
        })?;
        reject_symlink_or_reparse_point(&prep_staging_dir)?;
        reject_symlink_or_reparse_point(&prep_final_path)?;
        Ok(())
    })
    .await
    .map_err(|e| format!("Failed preparing update staging directory: {e}"))??;

    // 3. Stream binary into unique ``.part`` file with 256 MiB cap.
    let mut binary_resp = client
        .get(binary_url)
        .header(USER_AGENT, ua)
        .send()
        .await
        .map_err(|e| format!("Failed downloading {ASSET_NAME}: {e}"))?;

    if !binary_resp.status().is_success() {
        return Err(format!(
            "Failed downloading {ASSET_NAME} (HTTP {}).",
            binary_resp.status().as_u16()
        ));
    }

    if let Some(cl) = binary_resp.content_length()
        && cl > MAX_BINARY_BYTES
    {
        return Err(format!(
            "Update binary exceeds the maximum allowed size ({MAX_BINARY_BYTES} bytes)."
        ));
    }

    let total_bytes = binary_resp
        .content_length()
        .or_else(|| (release.asset_size > 0).then_some(release.asset_size));

    on_progress(DownloadProgress {
        downloaded_bytes: 0,
        total_bytes,
        stage: DownloadStage::DownloadingBinary,
    });

    let part_path_for_create = part_path.clone();
    let mut part_guard =
        tokio::task::spawn_blocking(move || PartFileGuard::create(part_path_for_create))
            .await
            .map_err(|e| format!("Failed creating update staging file: {e}"))??;

    let stream_and_verify_res: Result<u64, String> = async {
        let mut hasher = Sha256::new();
        let mut downloaded_bytes: u64 = 0;
        let mut last_reported_bytes: u64 = 0;
        let mut magic_buf = [0u8; 2];
        let mut magic_len: usize = 0;

        while let Some(chunk) = binary_resp
            .chunk()
            .await
            .map_err(|e| format!("Download interrupted for {ASSET_NAME}: {e}"))?
        {
            if chunk.is_empty() {
                continue;
            }
            let next_total = downloaded_bytes.saturating_add(chunk.len() as u64);
            if next_total > MAX_BINARY_BYTES {
                return Err(format!(
                    "Update binary exceeds the maximum allowed size ({MAX_BINARY_BYTES} bytes)."
                ));
            }
            if magic_len < 2 {
                let take = (2 - magic_len).min(chunk.len());
                magic_buf[magic_len..magic_len + take].copy_from_slice(&chunk[..take]);
                magic_len += take;
            }
            part_guard.write_all(&chunk).await?;
            hasher.update(&chunk);
            downloaded_bytes = next_total;

            if downloaded_bytes.saturating_sub(last_reported_bytes) >= PROGRESS_REPORT_STEP_BYTES
                || total_bytes == Some(downloaded_bytes)
            {
                last_reported_bytes = downloaded_bytes;
                on_progress(DownloadProgress {
                    downloaded_bytes,
                    total_bytes,
                    stage: DownloadStage::DownloadingBinary,
                });
            }
        }

        if downloaded_bytes != last_reported_bytes {
            on_progress(DownloadProgress {
                downloaded_bytes,
                total_bytes: total_bytes.or(Some(downloaded_bytes)),
                stage: DownloadStage::DownloadingBinary,
            });
        }

        // 4. Verify PE ``MZ`` header and constant-time SHA-256 digest.
        on_progress(DownloadProgress {
            downloaded_bytes,
            total_bytes: Some(downloaded_bytes),
            stage: DownloadStage::VerifyingChecksum,
        });

        if magic_len < 2 || &magic_buf != b"MZ" {
            return Err(format!(
                "Downloaded {ASSET_NAME} is not a valid Windows PE executable (missing 'MZ' header)."
            ));
        }

        let actual_digest = hasher.finalize();
        if !ct_eq_32(actual_digest.as_slice(), &expected_digest) {
            let actual_hex = bytes_to_hex(actual_digest.as_slice());
            return Err(format!(
                "SHA-256 checksum mismatch for {ASSET_NAME} (expected {expected_hex}, got {actual_hex})."
            ));
        }

        // 5. Flush and close before atomic rename.
        part_guard.flush_and_close().await?;
        Ok(downloaded_bytes)
    }
    .await;

    let downloaded_bytes = match stream_and_verify_res {
        Ok(bytes) => bytes,
        Err(err) => {
            part_guard.cleanup_async().await;
            return Err(err);
        }
    };

    let finalize_part_path = part_path.clone();
    let finalize_final_path = final_path.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        reject_symlink_or_reparse_point(&finalize_part_path)?;
        reject_symlink_or_reparse_point(&finalize_final_path)?;
        fs::rename(&finalize_part_path, &finalize_final_path).map_err(|e| {
            format!(
                "Failed finalising verified update at {}: {e}",
                finalize_final_path.display()
            )
        })?;
        part_guard.disarm();
        Ok(())
    })
    .await
    .map_err(|e| format!("Failed finalising verified update: {e}"))??;

    on_progress(DownloadProgress {
        downloaded_bytes,
        total_bytes: Some(downloaded_bytes),
        stage: DownloadStage::ReadyToInstall,
    });

    Ok(StagedUpdate {
        version: ver.to_string(),
        staged_path: final_path,
        sha256_hex: expected_hex,
        size_bytes: downloaded_bytes,
    })
}

// ─── Install Eligibility & Atomic Replacement ────────────────────────

/// Checks whether the executable at ``exe_path`` is eligible for in-place
/// self-updating.
pub fn check_install_eligibility(exe_path: &Path) -> InstallEligibility {
    #[cfg(not(windows))]
    {
        let _ = exe_path;
        InstallEligibility::UnsupportedPlatform
    }

    #[cfg(windows)]
    {
        if is_cargo_checkout_exe(exe_path) {
            return InstallEligibility::CargoCheckout {
                exe_path: exe_path.to_path_buf(),
            };
        }

        let Some(parent) = exe_path.parent() else {
            return InstallEligibility::ReadOnlyDirectory {
                exe_path: exe_path.to_path_buf(),
            };
        };

        if !probe_directory_writable(parent) {
            return InstallEligibility::ReadOnlyDirectory {
                exe_path: exe_path.to_path_buf(),
            };
        }

        InstallEligibility::Supported {
            exe_path: exe_path.to_path_buf(),
        }
    }
}

/// Checks install eligibility for ``std::env::current_exe()``.
pub fn current_install_eligibility() -> InstallEligibility {
    match std::env::current_exe() {
        Ok(exe_path) => check_install_eligibility(&exe_path),
        Err(_) => InstallEligibility::UnsupportedPlatform,
    }
}

#[cfg(any(windows, test))]
fn is_cargo_checkout_exe(exe_path: &Path) -> bool {
    for ancestor in exe_path.ancestors().skip(1).take(5) {
        if ancestor
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("target"))
            && ancestor
                .parent()
                .is_some_and(|p| p.join("Cargo.toml").is_file())
        {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn probe_directory_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe_path = dir.join(format!(".vigil-write-probe-{}.tmp", random_hex_suffix()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_path)
    {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe_path);
            true
        }
        Err(_) => false,
    }
}

pub fn old_executable_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn new_executable_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".new");
    PathBuf::from(os)
}

fn rotated_old_executable_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(format!(".old.{}", random_hex_suffix()));
    PathBuf::from(os)
}

fn failed_executable_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(format!(".failed.{}", random_hex_suffix()));
    PathBuf::from(os)
}

/// Re-verifies a staged binary on disk (PE ``MZ`` header + constant-time SHA-256).
pub fn verify_staged_update(staged: &StagedUpdate) -> Result<(), String> {
    reject_symlink_or_reparse_point(&staged.staged_path)?;
    let expected_digest = hex_to_32_bytes(staged.sha256_hex.trim())
        .ok_or_else(|| "Invalid expected SHA-256 digest.".to_string())?;

    let mut file = open_regular_file_no_reparse(&staged.staged_path).map_err(|e| {
        format!(
            "Failed opening staged update {}: {e}",
            staged.staged_path.display()
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    let mut magic_buf = [0u8; 2];
    let mut magic_len: usize = 0;

    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading staged update: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_BINARY_BYTES {
            return Err(format!(
                "Staged update exceeds the maximum allowed size ({MAX_BINARY_BYTES} bytes)."
            ));
        }
        if magic_len < 2 {
            let take = (2 - magic_len).min(n);
            magic_buf[magic_len..magic_len + take].copy_from_slice(&buf[..take]);
            magic_len += take;
        }
        hasher.update(&buf[..n]);
    }

    if magic_len < 2 || &magic_buf != b"MZ" {
        return Err("Staged update is not a valid Windows PE executable.".to_string());
    }

    let actual_digest = hasher.finalize();
    if !ct_eq_32(actual_digest.as_slice(), &expected_digest) {
        return Err(format!(
            "Staged update failed SHA-256 re-verification (expected {}, got {}).",
            staged.sha256_hex.to_ascii_lowercase(),
            bytes_to_hex(actual_digest.as_slice())
        ));
    }
    Ok(())
}

fn copy_and_sync_file(
    src: &Path,
    dst: &Path,
    expected_sha256_hex: Option<&str>,
) -> Result<(), String> {
    reject_symlink_or_reparse_point(src)?;
    reject_symlink_or_reparse_point(dst)?;

    let expected_digest = match expected_sha256_hex {
        Some(hex) => Some(
            hex_to_32_bytes(hex.trim())
                .ok_or_else(|| "Invalid expected SHA-256 digest.".to_string())?,
        ),
        None => None,
    };

    match fs::symlink_metadata(dst) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) {
                return Err(format!(
                    "Refusing to overwrite symlink or reparse point: {}.",
                    dst.display()
                ));
            }
            if !meta.is_file() {
                return Err(format!(
                    "Replacement path is not a regular file: {}.",
                    dst.display()
                ));
            }
            fs::remove_file(dst).map_err(|e| {
                format!(
                    "Failed removing stale replacement file {}: {e}",
                    dst.display()
                )
            })?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "Failed inspecting replacement path {}: {e}",
                dst.display()
            ));
        }
    }

    let copy_res = (|| -> Result<(), String> {
        let mut reader = open_regular_file_no_reparse(src)?;
        let mut writer = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)
            .map_err(|e| format!("Failed creating replacement file {}: {e}", dst.display()))?;

        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total: u64 = 0;
        let mut magic_buf = [0u8; 2];
        let mut magic_len: usize = 0;

        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Failed reading staged binary: {e}"))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > MAX_BINARY_BYTES {
                return Err(format!(
                    "Staged binary exceeds the maximum allowed size ({MAX_BINARY_BYTES} bytes)."
                ));
            }
            if magic_len < 2 {
                let take = (2 - magic_len).min(n);
                magic_buf[magic_len..magic_len + take].copy_from_slice(&buf[..take]);
                magic_len += take;
            }
            writer
                .write_all(&buf[..n])
                .map_err(|e| format!("Failed writing replacement file: {e}"))?;
            if expected_digest.is_some() {
                hasher.update(&buf[..n]);
            }
        }

        if let Some(expected) = expected_digest {
            if magic_len < 2 || &magic_buf != b"MZ" {
                return Err("Copied update binary is missing the PE 'MZ' header.".to_string());
            }
            let actual = hasher.finalize();
            if !ct_eq_32(actual.as_slice(), &expected) {
                return Err(
                    "Copied update binary failed SHA-256 verification before swap.".to_string(),
                );
            }
        }

        writer
            .flush()
            .map_err(|e| format!("Failed flushing replacement file: {e}"))?;
        writer
            .sync_all()
            .map_err(|e| format!("Failed syncing replacement file: {e}"))?;
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = fs::remove_file(dst);
        return Err(err);
    }
    Ok(())
}

fn rollback_executable_swap(current_exe: &Path, old_path: &Path) -> String {
    let Ok(old_meta) = fs::symlink_metadata(old_path) else {
        return String::new();
    };
    if is_symlink_or_reparse_point(&old_meta) || !old_meta.is_file() {
        return " (automatic rollback skipped: backup path is not a regular file)".to_string();
    }
    let current_is_regular = match fs::symlink_metadata(current_exe) {
        Ok(cur_meta) => {
            if is_symlink_or_reparse_point(&cur_meta) || !cur_meta.is_file() {
                return " (automatic rollback skipped: target path is not a regular file)"
                    .to_string();
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return " (automatic rollback skipped: target path unreadable)".to_string(),
    };
    if fs::rename(old_path, current_exe).is_ok() {
        return " (rolled back previous executable)".to_string();
    }
    if current_is_regular && fs::remove_file(current_exe).is_err() {
        let aside = failed_executable_path(current_exe);
        if reject_symlink_or_reparse_point(&aside).is_ok() {
            let _ = fs::rename(current_exe, &aside);
        }
    }
    if fs::rename(old_path, current_exe).is_ok() {
        return " (rolled back previous executable)".to_string();
    }
    format!(
        " (automatic rollback failed; previous executable remains at {})",
        old_path.display()
    )
}

struct PreparedSwap {
    target_exe: PathBuf,
    new_path: PathBuf,
    armed: bool,
}

impl PreparedSwap {
    fn commit_with<R>(mut self, promote_new_to_current: R) -> Result<PathBuf, String>
    where
        R: FnOnce(&Path, &Path) -> std::io::Result<()>,
    {
        reject_symlink_or_reparse_point(&self.target_exe)?;
        reject_symlink_or_reparse_point(&self.new_path)?;

        let old_path = old_executable_path(&self.target_exe);
        reject_symlink_or_reparse_point(&old_path)?;

        match fs::symlink_metadata(&old_path) {
            Ok(meta) => {
                if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
                    return Err(format!(
                        "Refusing to remove non-regular backup path {}.",
                        old_path.display()
                    ));
                }
                if let Err(remove_err) = fs::remove_file(&old_path) {
                    let rotated = rotated_old_executable_path(&self.target_exe);
                    reject_symlink_or_reparse_point(&rotated)?;
                    fs::rename(&old_path, &rotated).map_err(|rot_err| {
                        format!(
                            "Failed removing stale backup {} ({remove_err}) and failed rotating it aside ({rot_err}).",
                            old_path.display()
                        )
                    })?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "Failed inspecting backup executable {}: {e}",
                    old_path.display()
                ));
            }
        }

        fs::rename(&self.target_exe, &old_path).map_err(|e| {
            format!(
                "Failed moving current executable {} aside: {e}",
                self.target_exe.display()
            )
        })?;

        if let Err(e) = promote_new_to_current(&self.new_path, &self.target_exe) {
            let rollback_note = rollback_executable_swap(&self.target_exe, &old_path);
            return Err(format!(
                "Failed promoting staged executable into {}: {e}{rollback_note}",
                self.target_exe.display()
            ));
        }

        self.armed = false;
        Ok(old_path)
    }
}

impl Drop for PreparedSwap {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.new_path);
        }
    }
}

fn swap_executable_files_internal<R>(
    current_exe: &Path,
    staged_exe: &Path,
    expected_sha256_hex: Option<&str>,
    promote_new_to_current: R,
) -> Result<PathBuf, String>
where
    R: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    reject_ancestors_reparse_points(current_exe)?;
    reject_ancestors_reparse_points(staged_exe)?;

    let same_file = match (fs::canonicalize(current_exe), fs::canonicalize(staged_exe)) {
        (Ok(a), Ok(b)) => a == b,
        _ => current_exe == staged_exe,
    };
    if same_file {
        return Err("Current executable and staged executable paths must differ.".to_string());
    }
    if !current_exe.is_file() {
        return Err(format!(
            "Current executable does not exist: {}.",
            current_exe.display()
        ));
    }
    if !staged_exe.is_file() {
        return Err(format!(
            "Staged executable does not exist: {}.",
            staged_exe.display()
        ));
    }

    let new_path = new_executable_path(current_exe);
    reject_symlink_or_reparse_point(&new_path)?;
    copy_and_sync_file(staged_exe, &new_path, expected_sha256_hex)?;

    let prepared = PreparedSwap {
        target_exe: current_exe.to_path_buf(),
        new_path,
        armed: true,
    };
    prepared.commit_with(promote_new_to_current)
}

/// Atomically swaps ``staged_exe`` into ``target_exe``, verifying PE ``MZ``
/// magic and constant-time SHA-256 on the copied ``<exe>.new`` bytes before
/// moving ``target_exe`` aside.
pub fn swap_executable_files_verified(
    target_exe: &Path,
    staged_exe: &Path,
    expected_sha256_hex: &str,
) -> Result<PathBuf, String> {
    swap_executable_files_internal(
        target_exe,
        staged_exe,
        Some(expected_sha256_hex),
        |src, dst| fs::rename(src, dst),
    )
}

pub fn preflight_staged_update(staged: &StagedUpdate) -> Result<PathBuf, String> {
    let exe_path = match current_install_eligibility() {
        InstallEligibility::Supported { exe_path } => exe_path,
        InstallEligibility::CargoCheckout { exe_path } => {
            return Err(format!(
                "In-place updates are disabled inside a Cargo development checkout ({}).",
                exe_path.display()
            ));
        }
        InstallEligibility::ReadOnlyDirectory { exe_path } => {
            return Err(format!(
                "Cannot update in place because the installation folder is read-only ({}).",
                exe_path.display()
            ));
        }
        InstallEligibility::UnsupportedPlatform => {
            return Err("In-place self-updating is only supported on Windows.".to_string());
        }
    };

    verify_staged_update(staged)?;
    Ok(exe_path)
}

fn filter_relaunch_extra_args(extra_args: &[OsString]) -> Vec<OsString> {
    let mut out = Vec::with_capacity(extra_args.len());
    let mut iter = extra_args.iter();
    while let Some(arg) = iter.next() {
        let lossy = arg.to_string_lossy();
        if lossy == POST_UPDATE_WAIT_PID_FLAG {
            let _ = iter.next();
            continue;
        }
        if lossy.starts_with(POST_UPDATE_WAIT_PID_FLAG)
            && lossy[POST_UPDATE_WAIT_PID_FLAG.len()..].starts_with('=')
        {
            continue;
        }
        out.push(arg.clone());
    }
    out
}

/// Launches the newly replaced ``exe_path`` directly (zero shell scripts) with
/// ``--post-update-wait-pid <current_pid>`` so it waits for this process to
/// release ``Global\VigilCollector`` and the listening port before starting.
fn relaunch_executable_after_update(
    exe_path: &Path,
    extra_args: &[OsString],
    tray_mode: bool,
) -> Result<(), String> {
    reject_symlink_or_reparse_point(exe_path)?;
    if !exe_path.is_file() {
        return Err(format!(
            "Updated executable does not exist at {}.",
            exe_path.display()
        ));
    }

    let current_pid = std::process::id().to_string();
    let safe_extra = filter_relaunch_extra_args(extra_args);
    let mut cmd = Command::new(exe_path);
    cmd.args(&safe_extra)
        .arg(POST_UPDATE_WAIT_PID_FLAG)
        .arg(&current_pid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if tray_mode {
            cmd.env(TRAY_CHILD_ENV, "1");
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        } else {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
    }
    #[cfg(not(windows))]
    let _ = tray_mode;

    cmd.spawn().map_err(|err| {
        format!(
            "Failed launching updated executable {}: {err}",
            exe_path.display()
        )
    })?;
    Ok(())
}

/// Re-verifies ``staged``, swaps it into the currently running executable, and
/// launches the updated executable with ``--post-update-wait-pid``. Rolls back
/// immediately if launching the new binary fails.
pub fn apply_staged_update_and_relaunch(
    staged: &StagedUpdate,
    extra_args: &[OsString],
    tray_mode: bool,
) -> Result<(), String> {
    let exe_path = preflight_staged_update(staged)?;
    let old_path =
        swap_executable_files_verified(&exe_path, &staged.staged_path, &staged.sha256_hex)?;

    if let Err(err) = relaunch_executable_after_update(&exe_path, extra_args, tray_mode) {
        let rollback_note = rollback_executable_swap(&exe_path, &old_path);
        return Err(format!("{err}{rollback_note}"));
    }

    Ok(())
}

// ─── Startup Handoff & Cleanup ───────────────────────────────────────

#[cfg(windows)]
fn wait_for_process_exit(pid: u32, timeout_ms: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    if pid == 0 || pid == std::process::id() {
        return;
    }

    // SAFETY: ``OpenProcess`` / ``WaitForSingleObject`` / ``CloseHandle`` are
    // standard Win32 synchronisation calls; a non-null handle is closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            let res = WaitForSingleObject(handle, timeout_ms);
            CloseHandle(handle);
            if res != WAIT_OBJECT_0 {
                tracing::warn!("Waiting for previous Vigil process (PID {pid}) returned {res}");
            }
        }
    }
}

#[cfg(not(windows))]
fn wait_for_process_exit(_pid: u32, _timeout_ms: u32) {}

/// Best-effort deletion of ``<exe>.old`` and any rotated ``<exe>.old.*`` /
/// ``<exe>.failed.*`` sibling files left by earlier swaps.
pub fn cleanup_old_executables_for(exe_path: &Path, retry: bool) -> usize {
    let mut removed = 0usize;
    let old_path = old_executable_path(exe_path);
    if let Ok(meta) = fs::symlink_metadata(&old_path)
        && !is_symlink_or_reparse_point(&meta)
        && meta.is_file()
    {
        let attempts = if retry { OLD_CLEANUP_RETRY_ATTEMPTS } else { 1 };
        for attempt in 0..attempts {
            match fs::remove_file(&old_path) {
                Ok(()) => {
                    removed += 1;
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => break,
                Err(_) if attempt + 1 < attempts => {
                    std::thread::sleep(Duration::from_millis(OLD_CLEANUP_RETRY_DELAY_MS));
                }
                Err(_) => break,
            }
        }
    }

    let Some(parent) = exe_path.parent() else {
        return removed;
    };
    let Some(base_name) = exe_path.file_name().and_then(|n| n.to_str()) else {
        return removed;
    };
    let old_prefix = format!("{base_name}.old.");
    let failed_prefix = format!("{base_name}.failed.");

    let Ok(entries) = fs::read_dir(parent) else {
        return removed;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(&old_prefix) && !name_str.starts_with(&failed_prefix) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Removes stale version staging folders under ``<data_dir>/updates/`` whose
/// version is ``<= current_version`` (or all of them when ``prune_all`` is
/// ``true`` after a handoff) plus any leftover ``.part`` files.
pub fn prune_stale_staging_dirs(data_dir: &Path, prune_all: bool, current_version: &str) {
    if reject_ancestors_reparse_points(data_dir).is_err() {
        return;
    }
    let updates_root = data_dir.join("updates");
    let Ok(root_meta) = fs::symlink_metadata(&updates_root) else {
        return;
    };
    if is_symlink_or_reparse_point(&root_meta) || !root_meta.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(&updates_root) else {
        return;
    };
    let current_ver = SemVer::parse(current_version);

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse_point(&meta) {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        if meta.is_file() && name_str.ends_with(".part") {
            let _ = fs::remove_file(&path);
            continue;
        }
        if !meta.is_dir() {
            continue;
        }

        let should_remove = prune_all
            || current_ver
                .as_ref()
                .zip(SemVer::parse(&name_str))
                .is_some_and(|(cur, staged)| staged <= *cur);

        if should_remove {
            let _ = fs::remove_dir_all(&path);
        } else if let Ok(sub_entries) = fs::read_dir(&path) {
            for sub in sub_entries.flatten() {
                if sub.file_name().to_string_lossy().ends_with(".part") {
                    let sub_path = sub.path();
                    if let Ok(sub_meta) = fs::symlink_metadata(&sub_path)
                        && !is_symlink_or_reparse_point(&sub_meta)
                        && sub_meta.is_file()
                    {
                        let _ = fs::remove_file(&sub_path);
                    }
                }
            }
        }
    }
}

/// Runs synchronously at the very start of ``main`` before the single-instance
/// mutex is claimed when ``--post-update-wait-pid`` was supplied: waits for the
/// replaced Vigil process to finish exiting so the mutex and listening port are
/// free, then cleans up ``<exe>.old`` and staged binaries.
pub fn handle_post_update_handoff(wait_pid: Option<u32>) {
    let Some(pid) = wait_pid else {
        return;
    };
    wait_for_process_exit(pid, HANDOFF_WAIT_TIMEOUT_MS);
    if let Ok(exe) = std::env::current_exe() {
        let _ = cleanup_old_executables_for(&exe, true);
    }
    prune_stale_staging_dirs(&config::settings_dir(), true, env!("CARGO_PKG_VERSION"));
}

/// Runs once in the background during normal startup to remove any leftover
/// ``.old`` backups or superseded staged folders without delaying boot.
pub fn spawn_startup_cleanup() {
    tokio::task::spawn_blocking(|| {
        if let Ok(exe) = std::env::current_exe() {
            let _ = cleanup_old_executables_for(&exe, false);
        }
        prune_stale_staging_dirs(&config::settings_dir(), false, env!("CARGO_PKG_VERSION"));
    });
}

// ─── Shared UpdateManager ────────────────────────────────────────────

struct InnerState {
    phase: UpdatePhase,
    current_version: String,
    latest_version: Option<String>,
    release: Option<UpdateReleaseInfo>,
    progress: Option<DownloadProgress>,
    staged: Option<StagedUpdate>,
    etag: Option<String>,
    eligibility: InstallEligibility,
    prefs: UpdatePrefs,
    error: Option<String>,
    checked_at: Option<u64>,
    download_task: Option<JoinHandle<()>>,
    /// Non-zero monotonically increasing counter distinguishing active download jobs.
    download_gen: u64,
    data_dir: PathBuf,
    relaunch_args: Vec<OsString>,
    tray_mode: bool,
    endpoint_override: Option<(String, bool)>,
    persist_prefs: bool,
}

impl InnerState {
    fn to_snapshot(&self) -> UpdateSnapshot {
        UpdateSnapshot {
            phase: self.phase,
            current_version: self.current_version.clone(),
            latest_version: self.latest_version.clone(),
            release: self.release.clone(),
            progress: self.progress,
            staged: self.staged.clone(),
            eligibility: self.eligibility.kind(),
            exe_path: self.eligibility.exe_path().map(|p| p.display().to_string()),
            check_on_launch: self.prefs.check_on_launch,
            skipped_version: self.prefs.skipped_version.clone(),
            error: self.error.clone(),
            checked_at: self.checked_at,
            releases_url: self
                .release
                .as_ref()
                .map(|r| r.html_url.clone())
                .unwrap_or_else(|| DEFAULT_RELEASES_PAGE_URL.to_string()),
        }
    }
}

/// Process-wide coordinator for GitHub Release checks, streaming verified
/// downloads, install handoff, and cross-surface notifications.
pub struct UpdateManager {
    inner: Mutex<InnerState>,
    changed: watch::Sender<u64>,
}

impl UpdateManager {
    pub fn new(relaunch_args: Vec<OsString>, tray_mode: bool) -> Arc<Self> {
        let prefs = config::update_prefs();
        let eligibility = current_install_eligibility();
        Self::with_options(
            env!("CARGO_PKG_VERSION").to_string(),
            config::settings_dir(),
            prefs,
            eligibility,
            relaunch_args,
            tray_mode,
            None,
            true,
        )
    }

    /// Lightweight offline instance used by unit tests (never hits the network
    /// or writes ``window.json`` unless explicitly pointed at a local server).
    #[cfg(test)]
    pub fn for_tests() -> Arc<Self> {
        Self::with_options(
            env!("CARGO_PKG_VERSION").to_string(),
            std::env::temp_dir().join("vigil-updater-test"),
            UpdatePrefs::default(),
            InstallEligibility::UnsupportedPlatform,
            Vec::new(),
            false,
            None,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_options(
        current_version: String,
        data_dir: PathBuf,
        prefs: UpdatePrefs,
        eligibility: InstallEligibility,
        relaunch_args: Vec<OsString>,
        tray_mode: bool,
        endpoint_override: Option<(String, bool)>,
        persist_prefs: bool,
    ) -> Arc<Self> {
        let (changed, _) = watch::channel(0u64);
        Arc::new(Self {
            inner: Mutex::new(InnerState {
                phase: UpdatePhase::Idle,
                current_version,
                latest_version: None,
                release: None,
                progress: None,
                staged: None,
                etag: None,
                eligibility,
                prefs,
                error: None,
                checked_at: None,
                download_task: None,
                download_gen: 0,
                data_dir,
                relaunch_args,
                tray_mode,
                endpoint_override,
                persist_prefs,
            }),
            changed,
        })
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .to_snapshot()
    }

    #[cfg(any(windows, test))]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn notify_changed(&self) {
        self.changed.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// Checks GitHub Releases for a newer stable version. Deduplicates when a
    /// check, download, or install is already running.
    pub async fn check(self: &Arc<Self>, manual: bool) -> UpdateSnapshot {
        let (current_version, cached_etag, cached_release, endpoint_override) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(
                guard.phase,
                UpdatePhase::Checking | UpdatePhase::Downloading | UpdatePhase::Installing
            ) {
                return guard.to_snapshot();
            }
            // Don't discard an already verified staged update on a background check.
            if !manual && guard.phase == UpdatePhase::Ready {
                return guard.to_snapshot();
            }
            if manual {
                // Re-probe eligibility in case permissions changed, and clear
                // previous error before retrying.
                guard.error = None;
            }
            guard.phase = UpdatePhase::Checking;
            guard.progress = None;
            let params = (
                guard.current_version.clone(),
                guard.etag.clone(),
                guard.release.clone(),
                guard.endpoint_override.clone(),
            );
            drop(guard);
            self.notify_changed();
            params
        };

        let result = match endpoint_override {
            Some((url, allow_loopback)) => {
                check_for_update_with_endpoint(
                    &url,
                    allow_loopback,
                    &current_version,
                    cached_etag.as_deref(),
                    cached_release.as_ref(),
                )
                .await
            }
            None => {
                check_for_update(
                    &current_version,
                    cached_etag.as_deref(),
                    cached_release.as_ref(),
                )
                .await
            }
        };

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .ok();

        let snap = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            // Only apply if another operation didn't supersede Checking.
            if guard.phase != UpdatePhase::Checking {
                return guard.to_snapshot();
            }
            guard.checked_at = now;
            match result {
                Ok(res) => {
                    guard.etag = res.etag;
                    guard.error = None;
                    match res.outcome {
                        UpdateCheckOutcome::UpToDate { latest_version, .. } => {
                            guard.phase = UpdatePhase::UpToDate;
                            guard.latest_version = latest_version;
                            guard.release = None;
                            guard.staged = None;
                        }
                        UpdateCheckOutcome::UpdateAvailable(info) => {
                            guard.latest_version = Some(info.version.clone());
                            // Keep already staged file if it matches the same version.
                            let already_staged = guard.staged.as_ref().is_some_and(|s| {
                                s.version == info.version && s.staged_path.is_file()
                            });
                            if already_staged {
                                guard.phase = UpdatePhase::Ready;
                            } else {
                                guard.staged = None;
                                guard.phase = UpdatePhase::Available;
                            }
                            if manual && guard.prefs.is_version_skipped(&info.version) {
                                // Explicit manual check surfaces the release again.
                                guard.prefs.skipped_version = None;
                                if guard.persist_prefs {
                                    let prefs = guard.prefs.clone();
                                    tokio::task::spawn_blocking(move || {
                                        config::remember_update_prefs(&prefs);
                                    });
                                }
                            }
                            guard.release = Some(info);
                        }
                    }
                }
                Err(message) => {
                    if !manual && cached_release.is_none() {
                        // Silent startup check failures shouldn't alarm users
                        // with a red banner; log and leave state Idle.
                        tracing::debug!("Startup update check failed: {message}");
                        guard.phase = UpdatePhase::Idle;
                        guard.error = None;
                    } else {
                        guard.phase = UpdatePhase::Error;
                        guard.error = Some(message);
                    }
                }
            }
            guard.to_snapshot()
        };
        self.notify_changed();
        snap
    }

    /// Starts streaming and verifying the currently available release in the
    /// background, returning immediately with the updated ``Downloading``
    /// snapshot.
    pub fn start_download(self: &Arc<Self>) -> Result<UpdateSnapshot, String> {
        let (release, data_dir, allow_loopback, gen_id) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.phase == UpdatePhase::Downloading || guard.phase == UpdatePhase::Installing {
                return Ok(guard.to_snapshot());
            }
            let Some(release) = guard.release.clone() else {
                return Err("No update is currently available to download.".to_string());
            };
            if guard.phase == UpdatePhase::Ready
                && guard
                    .staged
                    .as_ref()
                    .is_some_and(|s| s.version == release.version && s.staged_path.is_file())
            {
                return Ok(guard.to_snapshot());
            }
            if let Some(prev) = guard.download_task.take() {
                prev.abort();
            }
            guard.download_gen = guard.download_gen.wrapping_add(1);
            let gen_id = guard.download_gen;
            guard.phase = UpdatePhase::Downloading;
            guard.error = None;
            guard.staged = None;
            guard.progress = Some(DownloadProgress {
                downloaded_bytes: 0,
                total_bytes: (release.asset_size > 0).then_some(release.asset_size),
                stage: DownloadStage::FetchingChecksums,
            });
            let allow_loopback = guard
                .endpoint_override
                .as_ref()
                .map(|(_, allow)| *allow)
                .unwrap_or_else(env_allows_loopback_http);
            (release, guard.data_dir.clone(), allow_loopback, gen_id)
        };
        self.notify_changed();

        let this = Arc::clone(self);
        let progress_this = Arc::clone(self);
        let handle = tokio::spawn(async move {
            let outcome = download_and_verify_update_to_dir(
                &release,
                &data_dir,
                allow_loopback,
                move |progress| {
                    let mut guard = progress_this
                        .inner
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if guard.download_gen == gen_id && guard.phase == UpdatePhase::Downloading {
                        guard.progress = Some(progress);
                        drop(guard);
                        progress_this.notify_changed();
                    }
                },
            )
            .await;

            let updated = {
                let mut guard = this.inner.lock().unwrap_or_else(PoisonError::into_inner);
                if guard.download_gen != gen_id {
                    false
                } else {
                    guard.download_task = None;
                    match outcome {
                        Ok(staged) => {
                            guard.progress = Some(DownloadProgress {
                                downloaded_bytes: staged.size_bytes,
                                total_bytes: Some(staged.size_bytes),
                                stage: DownloadStage::ReadyToInstall,
                            });
                            guard.staged = Some(staged);
                            guard.phase = UpdatePhase::Ready;
                            guard.error = None;
                        }
                        Err(err) => {
                            guard.progress = None;
                            guard.staged = None;
                            guard.phase = UpdatePhase::Error;
                            guard.error = Some(err);
                        }
                    }
                    true
                }
            };
            if updated {
                this.notify_changed();
            }
        });

        let snap = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.download_gen == gen_id && guard.phase == UpdatePhase::Downloading {
                guard.download_task = Some(handle);
            } else {
                handle.abort();
            }
            guard.to_snapshot()
        };
        Ok(snap)
    }

    /// Cancels an active download and returns to the ``Available`` state.
    pub fn cancel_download(&self) -> UpdateSnapshot {
        let snap = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.phase == UpdatePhase::Downloading {
                guard.download_gen = guard.download_gen.wrapping_add(1);
                if let Some(handle) = guard.download_task.take() {
                    handle.abort();
                }
                guard.progress = None;
                guard.error = None;
                guard.phase = if guard.release.is_some() {
                    UpdatePhase::Available
                } else {
                    UpdatePhase::Idle
                };
            }
            guard.to_snapshot()
        };
        self.notify_changed();
        snap
    }

    /// Applies the verified staged binary, relaunches Vigil, and asks the
    /// supervisor to shut down cleanly. On any error, rolls back automatically
    /// and restores a recoverable state without quitting.
    pub async fn install_and_restart(
        self: &Arc<Self>,
        commands: &UnboundedSender<SupervisorCommand>,
    ) -> Result<UpdateSnapshot, String> {
        let (staged, relaunch_args, tray_mode) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.phase == UpdatePhase::Installing {
                return Ok(guard.to_snapshot());
            }
            let Some(staged) = guard.staged.clone() else {
                return Err("No verified update is ready to install.".to_string());
            };
            if !guard.eligibility.is_supported() {
                return Err(match &guard.eligibility {
                    InstallEligibility::CargoCheckout { .. } => {
                        "In-place updates are disabled in a Cargo development build. Open the downloaded folder to copy the verified binary manually.".to_string()
                    }
                    InstallEligibility::ReadOnlyDirectory { .. } => {
                        "Vigil's installation folder is read-only. Open the downloaded folder to replace vigil.exe manually (with administrator permission if needed).".to_string()
                    }
                    InstallEligibility::UnsupportedPlatform => {
                        "In-place executable replacement is only available on Windows.".to_string()
                    }
                    InstallEligibility::Supported { .. } => unreachable!(),
                });
            }
            guard.phase = UpdatePhase::Installing;
            guard.error = None;
            (staged, guard.relaunch_args.clone(), guard.tray_mode)
        };
        self.notify_changed();

        let apply_result = tokio::task::spawn_blocking(move || {
            apply_staged_update_and_relaunch(&staged, &relaunch_args, tray_mode)
        })
        .await
        .map_err(|e| format!("Update installer task failed: {e}"))
        .and_then(|res| res);

        match apply_result {
            Ok(()) => {
                let snap = self.snapshot();
                let _ = commands.send(SupervisorCommand::Quit);
                Ok(snap)
            }
            Err(err) => {
                {
                    let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.phase = UpdatePhase::Error;
                    guard.error = Some(err.clone());
                }
                self.notify_changed();
                Err(err)
            }
        }
    }

    /// Updates ``check_on_launch`` and/or ``skipped_version`` and persists
    /// them to ``window.json``.
    pub fn update_prefs(
        &self,
        check_on_launch: Option<bool>,
        skip_version: Option<Option<String>>,
    ) -> UpdateSnapshot {
        let (snap, prefs_to_save) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(enabled) = check_on_launch {
                guard.prefs.check_on_launch = enabled;
            }
            if let Some(skip) = skip_version {
                guard.prefs.skipped_version =
                    skip.as_deref().and_then(UpdatePrefs::normalise_version);
            }
            let save = guard.persist_prefs.then(|| guard.prefs.clone());
            (guard.to_snapshot(), save)
        };
        if let Some(prefs) = prefs_to_save {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || config::remember_update_prefs(&prefs));
            } else {
                config::remember_update_prefs(&prefs);
            }
        }
        self.notify_changed();
        snap
    }

    /// Returns the directory containing the currently staged update (or the
    /// base updates directory if present) so the user can inspect or copy the
    /// verified executable manually.
    pub fn staged_folder(&self) -> Option<PathBuf> {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .staged
            .as_ref()
            .and_then(|s| s.staged_path.parent().map(Path::to_path_buf))
    }

    /// Replaces the in-memory snapshot for deterministic headless UI tests.
    #[cfg(test)]
    pub fn set_test_state(
        &self,
        phase: UpdatePhase,
        release: Option<UpdateReleaseInfo>,
        progress: Option<DownloadProgress>,
        staged: Option<StagedUpdate>,
        error: Option<String>,
        eligibility: InstallEligibility,
    ) {
        {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.phase = phase;
            guard.latest_version = release.as_ref().map(|r| r.version.clone());
            guard.release = release;
            guard.progress = progress;
            guard.staged = staged;
            guard.error = error;
            guard.eligibility = eligibility;
        }
        self.notify_changed();
    }
}

/// Formats byte counts cleanly for update progress indicators (e.g. ``16.0 MiB``).
#[cfg(any(windows, test))]
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats a GitHub ISO-8601 ``published_at`` string (``2026-12-20T17:08:44Z``)
/// as a concise ``YYYY-MM-DD`` date label.
#[cfg(any(windows, test))]
pub fn format_release_date(published_at: Option<&str>) -> Option<String> {
    let raw = published_at?.trim();
    let date = raw.split('T').next()?;
    if date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-' {
        Some(date.to_string())
    } else {
        None
    }
}

/// Shortens a 64-character SHA-256 hex digest for compact UI display
/// (``328e1dd0…f1ec0``).
#[cfg(any(windows, test))]
pub fn short_sha256(hex: &str) -> String {
    let trimmed = hex.trim();
    if trimmed.len() >= 16 {
        format!("{}…{}", &trimmed[..8], &trimmed[trimmed.len() - 6..])
    } else {
        trimmed.to_string()
    }
}

// ─── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn semver_parses_and_compares_per_spec() {
        assert_eq!(
            SemVer::parse("v1.2.1"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 1,
                pre: vec![]
            })
        );
        assert_eq!(SemVer::parse("1.2.1+build.42"), SemVer::parse("1.2.1"));
        assert!(SemVer::parse("1.2.1").unwrap() > SemVer::parse("1.2.0").unwrap());
        assert!(SemVer::parse("1.2.0").unwrap() > SemVer::parse("1.2.0-rc.1").unwrap());
        assert!(SemVer::parse("1.2.0-rc.10").unwrap() > SemVer::parse("1.2.0-rc.2").unwrap());
        assert!(
            SemVer::parse("1.2.0-alpha.1").unwrap() < SemVer::parse("1.2.0-alpha.beta").unwrap()
        );
        assert!(SemVer::parse("v01.2.0").is_none());
        assert!(SemVer::parse("1.2").is_none());
        assert!(SemVer::parse("1.2.0-").is_none());
        assert!(SemVer::parse("1.2.0+").is_none());
        assert!(SemVer::parse("1.2.0-rc.1").unwrap().is_prerelease());
    }

    #[test]
    fn url_allowlist_and_redirect_validation_enforce_pinned_https() {
        let ok =
            Url::parse("https://api.github.com/repos/versyxdigital/vigil/releases/latest").unwrap();
        assert!(is_allowed_update_url(&ok, false));

        let cdn = Url::parse("https://objects.githubusercontent.com/some/asset").unwrap();
        assert!(is_allowed_update_url(&cdn, false));

        // Reject custom ports, userinfo, trailing dots, non-GitHub hosts, HTTP.
        for bad in [
            "https://api.github.com:8443/repos/versyxdigital/vigil/releases/latest",
            "https://user:pass@api.github.com/repos/versyxdigital/vigil/releases/latest",
            "https://api.github.com./repos/versyxdigital/vigil/releases/latest",
            "https://evil.example/vigil.exe",
            "http://api.github.com/repos/versyxdigital/vigil/releases/latest",
            "http://127.0.0.1:4500/releases/latest",
        ] {
            let u = Url::parse(bad).unwrap();
            assert!(!is_allowed_update_url(&u, false), "should reject {bad}");
        }

        // Loopback HTTP allowed only when opted in.
        let local = Url::parse("http://127.0.0.1:18080/latest").unwrap();
        assert!(is_allowed_update_url(&local, true));

        // HTTPS -> HTTP downgrade blocked even when loopback HTTP is allowed.
        assert!(validate_redirect_hop(&[ok], &local, true).is_err());
    }

    #[test]
    fn sha256sums_parser_handles_bom_crlf_star_and_conflicts() {
        let hash = "a".repeat(64);
        let upper = "A".repeat(64);
        let other = "b".repeat(64);

        let content = format!("\u{FEFF}# comment\r\n{upper}  *vigil.exe\r\n{other}  other.bin\r\n");
        assert_eq!(parse_sha256sums(&content, "vigil.exe"), Some(hash.clone()));
        assert_eq!(parse_sha256sums(&content, "missing.exe"), None);

        // Duplicate identical entry is fine; conflicting digest fails closed.
        let dup = format!("{hash}  vigil.exe\n{upper}  vigil.exe\n");
        assert_eq!(parse_sha256sums(&dup, "vigil.exe"), Some(hash.clone()));
        let conflict = format!("{hash}  vigil.exe\n{other}  vigil.exe\n");
        assert_eq!(parse_sha256sums(&conflict, "vigil.exe"), None);
    }

    #[test]
    fn cargo_checkout_detection_catches_target_directories() {
        let root = std::env::temp_dir().join(format!("vigil-cargo-check-{}", random_hex_suffix()));
        let bin = root.join("target").join("release").join("vigil.exe");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"vigil\"\n").unwrap();
        assert!(is_cargo_checkout_exe(&bin));

        let standalone = root.join("installed").join("vigil.exe");
        assert!(!is_cargo_checkout_exe(&standalone));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn verified_swap_and_rollback_preserve_executable() {
        let root = std::env::temp_dir().join(format!("vigil-swap-test-{}", random_hex_suffix()));
        fs::create_dir_all(&root).unwrap();

        let current = root.join("vigil.exe");
        let staged = root.join("staged-vigil.exe");
        let old_bytes = b"MZ-old-version-payload";
        let new_bytes = b"MZ-new-version-payload";
        fs::write(&current, old_bytes).unwrap();
        fs::write(&staged, new_bytes).unwrap();

        let expected_hash = bytes_to_hex(Sha256::digest(new_bytes).as_slice());

        // Mismatched hash refuses before moving current aside.
        let wrong_hash = "0".repeat(64);
        assert!(swap_executable_files_verified(&current, &staged, &wrong_hash).is_err());
        assert_eq!(fs::read(&current).unwrap(), old_bytes);
        assert!(!old_executable_path(&current).exists());

        // Simulated promote failure rolls back current executable cleanly.
        let fail_res = swap_executable_files_internal(
            &current,
            &staged,
            Some(&expected_hash),
            |_src, _dst| Err(std::io::Error::other("simulated rename failure")),
        );
        assert!(fail_res.is_err());
        assert_eq!(fs::read(&current).unwrap(), old_bytes);

        // Successful swap promotes new binary and keeps backup at .old.
        let old_path = swap_executable_files_verified(&current, &staged, &expected_hash).unwrap();
        assert_eq!(fs::read(&current).unwrap(), new_bytes);
        assert_eq!(fs::read(&old_path).unwrap(), old_bytes);

        // Cleanup removes .old cleanly.
        assert_eq!(cleanup_old_executables_for(&current, false), 1);
        assert!(!old_path.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filter_relaunch_args_strips_prior_wait_pid() {
        let args = vec![
            OsString::from("--port"),
            OsString::from("4500"),
            OsString::from(POST_UPDATE_WAIT_PID_FLAG),
            OsString::from("1234"),
            OsString::from(format!("{POST_UPDATE_WAIT_PID_FLAG}=5678")),
            OsString::from("--foreground"),
        ];
        let filtered = filter_relaunch_extra_args(&args);
        assert_eq!(
            filtered,
            vec![
                OsString::from("--port"),
                OsString::from("4500"),
                OsString::from("--foreground"),
            ]
        );
    }

    #[test]
    fn prune_stale_staging_dirs_keeps_newer_and_removes_older_or_parts() {
        let root = std::env::temp_dir().join(format!("vigil-prune-test-{}", random_hex_suffix()));
        let updates = root.join("updates");
        fs::create_dir_all(updates.join("v1.1.0")).unwrap();
        fs::create_dir_all(updates.join("v1.2.1")).unwrap();
        fs::create_dir_all(updates.join("v1.3.0")).unwrap();
        fs::write(updates.join("v1.3.0").join("vigil.exe"), b"MZ").unwrap();
        fs::write(
            updates.join("v1.3.0").join("vigil.exe.abc.part"),
            b"partial",
        )
        .unwrap();

        prune_stale_staging_dirs(&root, false, "1.2.1");
        assert!(!updates.join("v1.1.0").exists());
        assert!(!updates.join("v1.2.1").exists());
        assert!(updates.join("v1.3.0").join("vigil.exe").exists());
        assert!(!updates.join("v1.3.0").join("vigil.exe.abc.part").exists());

        prune_stale_staging_dirs(&root, true, "1.2.1");
        assert!(!updates.join("v1.3.0").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn end_to_end_mock_check_etag_and_verified_download() {
        let fake_exe = {
            let mut b = b"MZ".to_vec();
            b.extend(vec![0xABu8; 140 * 1024]);
            b
        };
        let expected_hash = bytes_to_hex(Sha256::digest(&fake_exe).as_slice());
        let checksums = format!("{expected_hash}  vigil.exe\n");

        #[derive(Clone)]
        struct Mock {
            base_url: String,
            exe: Vec<u8>,
            checksums: String,
            hits: Arc<AtomicUsize>,
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let hits = Arc::new(AtomicUsize::new(0));

        let state = Mock {
            base_url: base_url.clone(),
            exe: fake_exe.clone(),
            checksums,
            hits: hits.clone(),
        };

        let app = Router::new()
            .route(
                "/latest",
                get(|State(m): State<Mock>, headers: HeaderMap| async move {
                    m.hits.fetch_add(1, Ordering::Relaxed);
                    if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some("\"etag-1\"")
                    {
                        return (StatusCode::NOT_MODIFIED, [(ETAG, "\"etag-1\"")], "").into_response();
                    }
                    let body = serde_json::json!({
                        "tag_name": "v9.9.9",
                        "name": "Vigil v9.9.9",
                        "body": "### Highlights\n- Faster updates",
                        "html_url": format!("{}/releases/v9.9.9", m.base_url),
                        "published_at": "2026-12-20T17:08:44Z",
                        "draft": false,
                        "prerelease": false,
                        "assets": [
                            {
                                "name": "vigil.exe",
                                "size": m.exe.len(),
                                "browser_download_url": format!("{}/download/vigil.exe", m.base_url),
                            },
                            {
                                "name": "SHA256SUMS.txt",
                                "size": m.checksums.len(),
                                "browser_download_url": format!("{}/download/SHA256SUMS.txt", m.base_url),
                            }
                        ]
                    })
                    .to_string();
                    (StatusCode::OK, [(ETAG, "\"etag-1\"")], body).into_response()
                }),
            )
            .route(
                "/download/vigil.exe",
                get(|State(m): State<Mock>| async move { (StatusCode::OK, m.exe) }),
            )
            .route(
                "/download/SHA256SUMS.txt",
                get(|State(m): State<Mock>| async move { (StatusCode::OK, m.checksums) }),
            )
            .with_state(state);

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let data_dir = std::env::temp_dir().join(format!("vigil-mgr-test-{}", random_hex_suffix()));
        let mgr = UpdateManager::with_options(
            "1.2.1".into(),
            data_dir.clone(),
            UpdatePrefs::default(),
            InstallEligibility::UnsupportedPlatform,
            Vec::new(),
            false,
            Some((format!("{base_url}/latest"), true)),
            false,
        );

        // First check discovers v9.9.9 and caches ETag.
        let s1 = mgr.check(true).await;
        assert_eq!(s1.phase, UpdatePhase::Available);
        assert_eq!(s1.release.as_ref().unwrap().version, "9.9.9");

        // Second check sends If-None-Match and receives 304, preserving v9.9.9.
        let s2 = mgr.check(true).await;
        assert_eq!(s2.phase, UpdatePhase::Available);
        assert_eq!(hits.load(Ordering::Relaxed), 2);

        // Start download and await Ready via watch subscription.
        let mut rx = mgr.subscribe();
        let d0 = mgr.start_download().unwrap();
        assert_eq!(d0.phase, UpdatePhase::Downloading);

        let final_snap = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snap = mgr.snapshot();
                if snap.phase == UpdatePhase::Ready || snap.phase == UpdatePhase::Error {
                    return snap;
                }
                let _ = rx.changed().await;
            }
        })
        .await
        .expect("download finished in time");

        assert_eq!(
            final_snap.phase,
            UpdatePhase::Ready,
            "err={:?}",
            final_snap.error
        );
        let staged = final_snap.staged.as_ref().unwrap();
        assert_eq!(staged.version, "9.9.9");
        assert_eq!(staged.sha256_hex, expected_hash);
        assert_eq!(staged.size_bytes, fake_exe.len() as u64);
        assert!(verify_staged_update(staged).is_ok());

        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn helper_formatters_work() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KiB");
        assert_eq!(format_bytes(16 * 1024 * 1024), "16.0 MiB");
        assert_eq!(
            format_release_date(Some("2026-12-20T17:08:44Z")),
            Some("2026-12-20".into())
        );
        assert_eq!(format_release_date(Some("not-a-date")), None);
        assert_eq!(
            short_sha256("328e1dd0c00dcd789c6225dbcdd502984610d62275fbe21ed9db3f181f8f1ec0"),
            "328e1dd0…8f1ec0"
        );
    }

    #[tokio::test]
    async fn multi_platform_release_assets_and_unified_checksums_select_windows_exe() {
        let fake_exe = {
            let mut b = b"MZ".to_vec();
            b.extend(vec![0x5Au8; 16 * 1024]);
            b
        };
        let win_hash = bytes_to_hex(Sha256::digest(&fake_exe).as_slice());
        let linux_x64_hash = "1".repeat(64);
        let linux_arm64_hash = "2".repeat(64);
        let macos_arm64_hash = "3".repeat(64);
        let macos_x64_hash = "4".repeat(64);
        let deb_amd64_hash = "5".repeat(64);
        let deb_arm64_hash = "6".repeat(64);

        // Matches the sorted, UTF-8 (no BOM), LF layout produced by
        // ``.github/scripts/package_release.py checksums``.
        let unified_checksums = [
            format!("{linux_arm64_hash}  vigil-v9.9.9-linux-aarch64.tar.gz"),
            format!("{linux_x64_hash}  vigil-v9.9.9-linux-x86_64.tar.gz"),
            format!("{macos_arm64_hash}  vigil-v9.9.9-macos-arm64.tar.gz"),
            format!("{macos_x64_hash}  vigil-v9.9.9-macos-x86_64.tar.gz"),
            format!("{win_hash}  vigil.exe"),
            format!("{deb_amd64_hash}  vigil_9.9.9_amd64.deb"),
            format!("{deb_arm64_hash}  vigil_9.9.9_arm64.deb"),
        ]
        .join("\n")
            + "\n";

        assert_eq!(
            parse_sha256sums(&unified_checksums, ASSET_NAME),
            Some(win_hash.clone())
        );

        #[derive(Clone)]
        struct MultiMock {
            base_url: String,
            exe: Vec<u8>,
            checksums: String,
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let state = MultiMock {
            base_url: base_url.clone(),
            exe: fake_exe.clone(),
            checksums: unified_checksums,
        };

        let app = Router::new()
            .route(
                "/latest",
                get(|State(m): State<MultiMock>| async move {
                    let body = serde_json::json!({
                        "tag_name": "v9.9.9",
                        "name": "Vigil v9.9.9",
                        "body": "Multi-platform release",
                        "html_url": format!("{}/releases/v9.9.9", m.base_url),
                        "published_at": "2026-12-26T00:00:00Z",
                        "draft": false,
                        "prerelease": false,
                        "assets": [
                            {
                                "name": "vigil-v9.9.9-linux-x86_64.tar.gz",
                                "size": 9000,
                                "browser_download_url": format!("{}/download/linux-x64.tar.gz", m.base_url),
                            },
                            {
                                "name": "vigil-v9.9.9-linux-aarch64.tar.gz",
                                "size": 9000,
                                "browser_download_url": format!("{}/download/linux-arm64.tar.gz", m.base_url),
                            },
                            {
                                "name": "vigil-v9.9.9-macos-arm64.tar.gz",
                                "size": 9000,
                                "browser_download_url": format!("{}/download/macos-arm64.tar.gz", m.base_url),
                            },
                            {
                                "name": "vigil-v9.9.9-macos-x86_64.tar.gz",
                                "size": 9000,
                                "browser_download_url": format!("{}/download/macos-x64.tar.gz", m.base_url),
                            },
                            {
                                "name": "vigil_9.9.9_amd64.deb",
                                "size": 9000,
                                "browser_download_url": format!("{}/download/vigil_amd64.deb", m.base_url),
                            },
                            {
                                "name": "vigil_9.9.9_arm64.deb",
                                "size": 9000,
                                "browser_download_url": format!("{}/download/vigil_arm64.deb", m.base_url),
                            },
                            {
                                "name": "vigil.json",
                                "size": 512,
                                "browser_download_url": format!("{}/download/vigil.json", m.base_url),
                            },
                            {
                                "name": "vigil.rb",
                                "size": 1024,
                                "browser_download_url": format!("{}/download/vigil.rb", m.base_url),
                            },
                            {
                                "name": "vigil-v9.9.9-winget.zip",
                                "size": 2048,
                                "browser_download_url": format!("{}/download/winget.zip", m.base_url),
                            },
                            {
                                "name": "vigil.exe",
                                "size": m.exe.len(),
                                "browser_download_url": format!("{}/download/vigil.exe", m.base_url),
                            },
                            {
                                "name": "SHA256SUMS.txt",
                                "size": m.checksums.len(),
                                "browser_download_url": format!("{}/download/SHA256SUMS.txt", m.base_url),
                            }
                        ]
                    })
                    .to_string();
                    (StatusCode::OK, body).into_response()
                }),
            )
            .route(
                "/download/vigil.exe",
                get(|State(m): State<MultiMock>| async move { (StatusCode::OK, m.exe) }),
            )
            .route(
                "/download/SHA256SUMS.txt",
                get(|State(m): State<MultiMock>| async move { (StatusCode::OK, m.checksums) }),
            )
            .with_state(state);

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let check = check_for_update_with_endpoint(
            &format!("{base_url}/latest"),
            true,
            "1.12.0",
            None,
            None,
        )
        .await
        .expect("multi-platform release check should succeed");

        let UpdateCheckOutcome::UpdateAvailable(info) = check.outcome else {
            panic!("expected UpdateAvailable");
        };
        assert_eq!(info.asset_name, "vigil.exe");
        assert_eq!(info.version, "9.9.9");

        let data_dir =
            std::env::temp_dir().join(format!("vigil-multi-asset-test-{}", random_hex_suffix()));
        let staged = download_and_verify_update_to_dir(&info, &data_dir, true, |_| {})
            .await
            .expect("multi-platform SHA256SUMS.txt verification should succeed");
        assert_eq!(staged.sha256_hex, win_hash);
        assert_eq!(staged.size_bytes, fake_exe.len() as u64);
        assert!(verify_staged_update(&staged).is_ok());

        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }
}

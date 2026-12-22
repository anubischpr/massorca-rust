//! Cached CLI version detection and upstream update checking (`extensions.program_updates.check`, decision 0265).
//!
//! Inspects installed extension packages (both agent adapters and host programs, including adopted built-in agents
//! whose lockfile `cli` list is empty), detects each installed binary's local version with a short timeout, queries
//! its declared `updateSource` concurrently, and caches the result in memory with a TTL.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use massorca_core_extensions::item::Item;
use massorca_core_extensions::{Error, Extensions};
use massorca_protocol::methods::extensions::{
    ProgramUpdateCheckState, ProgramUpdateStatus, ProgramUpdatesCheckParams,
    ProgramUpdatesCheckResult,
};
use serde::Deserialize;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use ureq::Agent;

/// Default in-memory TTL for cached program update checks (15 minutes).
pub(crate) const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
/// Per-CLI local version command timeout.
const LOCAL_VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Per-source upstream version check timeout.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(8);
/// Maximum number of concurrent version checks.
const MAX_CONCURRENT_CHECKS: usize = 6;
/// Maximum HTTP response body read from an upstream version endpoint (8 MiB, enough for nodejs.org index.json).
const MAX_HTTP_BODY_BYTES: u64 = 8 * 1024 * 1024;
/// Poll interval while waiting for a child process with timeout.
const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Local deserialization mirror of `massorca_ext_package::manifest::agent::UpdateSource`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum UpdateSource {
    Npm {
        package: String,
    },
    #[serde(rename_all = "camelCase")]
    GithubRelease {
        repo: String,
        #[serde(default, alias = "tag_prefix")]
        tag_prefix: Option<String>,
    },
    Winget {
        id: String,
    },
    NodeLts,
}

impl UpdateSource {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Npm { package } => format!("npm:{package}"),
            Self::GithubRelease { repo, .. } => format!("github:{repo}"),
            Self::Winget { id } => format!("winget:{id}"),
            Self::NodeLts => "nodejs.org:lts".to_owned(),
        }
    }
}

/// One installed CLI target extracted from an installed package's manifest + PATH resolution.
#[derive(Debug, Clone)]
pub(crate) struct CheckTarget {
    pub(crate) package_id: String,
    pub(crate) program: String,
    pub(crate) binary: String,
    pub(crate) verify: Option<Vec<String>>,
    pub(crate) detected: bool,
    pub(crate) program_path: Option<PathBuf>,
    pub(crate) installed_by_package: bool,
    pub(crate) has_os_update_step: bool,
    pub(crate) update_source: Option<UpdateSource>,
}

/// Result of querying an upstream version source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpstreamVersion {
    /// A single latest published version string (npm, GitHub Releases, Node LTS).
    Latest(String),
    /// Output from `winget list --id <ID> -e`, which reports installed and optionally available versions.
    Winget {
        installed: String,
        available: Option<String>,
    },
    /// The source is not supported on this OS (for example `winget` on non-Windows).
    Unsupported,
}

/// Injectable probe for local version detection and upstream queries so unit and service tests never hit live
/// networks or host CLIs.
pub(crate) trait ProgramUpdateProbe: Send + Sync + std::fmt::Debug {
    fn detect_local_version(&self, target: &CheckTarget) -> Result<Option<String>, String>;
    fn fetch_upstream(&self, source: &UpdateSource) -> Result<UpstreamVersion, String>;
}

/// Production probe using local CLI execution (`--version`) and `ureq` / `winget`.
#[derive(Debug, Default)]
pub(crate) struct HostProgramUpdateProbe;

impl ProgramUpdateProbe for HostProgramUpdateProbe {
    fn detect_local_version(&self, target: &CheckTarget) -> Result<Option<String>, String> {
        let mut argv = target
            .verify
            .clone()
            .unwrap_or_else(|| vec![target.binary.clone(), "--version".to_owned()]);
        if argv.is_empty() {
            return Ok(None);
        }
        let program: PathBuf = if argv[0] == target.binary
            && let Some(path) = &target.program_path
        {
            path.clone()
        } else {
            PathBuf::from(&argv[0])
        };
        let args = argv.split_off(1);
        let output = run_command_capture(&program, &args, LOCAL_VERSION_TIMEOUT)?;
        let combined = if output.stdout.trim().is_empty() {
            output.stderr
        } else if output.stderr.trim().is_empty() {
            output.stdout
        } else {
            format!("{}\n{}", output.stdout, output.stderr)
        };
        Ok(extract_version(&combined))
    }

    fn fetch_upstream(&self, source: &UpdateSource) -> Result<UpstreamVersion, String> {
        match source {
            UpdateSource::Npm { package } => {
                let url = npm_latest_url(package);
                let body = http_get_text(&url, UPSTREAM_TIMEOUT, &[])?;
                let version = parse_npm_latest_json(&body)?;
                Ok(UpstreamVersion::Latest(version))
            }
            UpdateSource::GithubRelease { repo, tag_prefix } => {
                let url = format!("https://api.github.com/repos/{repo}/releases/latest");
                let body = http_get_text(
                    &url,
                    UPSTREAM_TIMEOUT,
                    &[
                        ("Accept", "application/vnd.github+json"),
                        ("User-Agent", "massorca"),
                    ],
                )?;
                let version = parse_github_release_json(&body, tag_prefix.as_deref())?;
                Ok(UpstreamVersion::Latest(version))
            }
            UpdateSource::NodeLts => {
                let body =
                    http_get_text("https://nodejs.org/dist/index.json", UPSTREAM_TIMEOUT, &[])?;
                let version = parse_node_lts_json(&body)?;
                Ok(UpstreamVersion::Latest(version))
            }
            UpdateSource::Winget { id } => fetch_winget_version(id),
        }
    }
}

/// Closure type for deterministic program update mocks in tests.
pub(crate) type ProgramUpdateMockHandler =
    Arc<dyn Fn(&str, &str, &str) -> ProgramUpdateStatus + Send + Sync>;

/// Closure-backed probe for in-process service integration tests (avoids exposing internal traits outside `server`).
#[derive(Clone)]
pub(crate) struct MockProgramUpdateProbe {
    handler: ProgramUpdateMockHandler,
}

impl std::fmt::Debug for MockProgramUpdateProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockProgramUpdateProbe")
            .finish_non_exhaustive()
    }
}

impl MockProgramUpdateProbe {
    pub(crate) fn new(handler: ProgramUpdateMockHandler) -> Self {
        Self { handler }
    }
}

#[derive(Debug, Clone)]
struct CacheEntry {
    fetched_at: Instant,
    result: ProgramUpdatesCheckResult,
}

#[derive(Debug, Clone)]
enum CheckerBackend {
    Probe(Arc<dyn ProgramUpdateProbe>),
    Mock(MockProgramUpdateProbe),
}

/// In-memory TTL cache and concurrent runner for `extensions.program_updates.check`.
#[derive(Debug)]
pub(crate) struct ProgramUpdateCache {
    ttl: Duration,
    backend: CheckerBackend,
    entries: Mutex<HashMap<Option<String>, CacheEntry>>,
}

impl Default for ProgramUpdateCache {
    fn default() -> Self {
        Self::new(Arc::new(HostProgramUpdateProbe))
    }
}

impl ProgramUpdateCache {
    pub(crate) fn new(probe: Arc<dyn ProgramUpdateProbe>) -> Self {
        Self::with_ttl(probe, DEFAULT_CACHE_TTL)
    }

    pub(crate) fn with_ttl(probe: Arc<dyn ProgramUpdateProbe>, ttl: Duration) -> Self {
        Self {
            ttl,
            backend: CheckerBackend::Probe(probe),
            entries: Mutex::default(),
        }
    }

    pub(crate) fn with_mock(handler: ProgramUpdateMockHandler) -> Self {
        Self {
            ttl: DEFAULT_CACHE_TTL,
            backend: CheckerBackend::Mock(MockProgramUpdateProbe::new(handler)),
            entries: Mutex::default(),
        }
    }

    /// Invalidates all cached update check results (called after install, remove, program_update, program_reinstall).
    pub(crate) fn invalidate(&self) {
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.clear();
    }

    /// Checks installed packages' CLIs against their upstream sources, returning cached results within TTL unless
    /// `params.refresh` is true.
    pub(crate) async fn check(
        &self,
        extensions: Arc<Extensions>,
        params: ProgramUpdatesCheckParams,
    ) -> Result<ProgramUpdatesCheckResult, Error> {
        let filter_id = params.id.clone();
        if !params.refresh
            && let Some(cached) = self.get_cached(filter_id.as_deref())
        {
            return Ok(cached);
        }

        let id_for_list = filter_id.clone();
        let items = tokio::task::spawn_blocking(move || extensions.list())
            .await
            .map_err(|err| Error::Io {
                context: "list installed extensions",
                path: PathBuf::new(),
                source: std::io::Error::other(err.to_string()),
            })??;

        let targets = collect_targets(&items, id_for_list.as_deref(), current_os_name())?;
        let result = self.check_targets(targets).await;
        self.store_cached(filter_id, result.clone());
        Ok(result)
    }

    /// Runs checks directly over `targets` (useful for unit tests without touching the filesystem).
    pub(crate) async fn check_targets(
        &self,
        targets: Vec<CheckTarget>,
    ) -> ProgramUpdatesCheckResult {
        let checked_at_ms = now_epoch_ms();
        if targets.is_empty() {
            return ProgramUpdatesCheckResult {
                checked_at_ms,
                items: Vec::new(),
            };
        }

        let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_CHECKS));
        let mut join_set: JoinSet<(usize, ProgramUpdateStatus)> = JoinSet::new();
        for (index, target) in targets.into_iter().enumerate() {
            let permit = Arc::clone(&semaphore);
            let backend = self.backend.clone();
            join_set.spawn(async move {
                let _held = permit.acquire_owned().await;
                let status = tokio::task::spawn_blocking(move || match backend {
                    CheckerBackend::Probe(probe) => check_one_target(&*probe, &target),
                    CheckerBackend::Mock(mock) => {
                        (mock.handler)(&target.package_id, &target.program, &target.binary)
                    }
                })
                .await
                .unwrap_or_else(|err| ProgramUpdateStatus {
                    id: String::new(),
                    program: String::new(),
                    binary: String::new(),
                    installed_version: None,
                    latest_version: None,
                    status: ProgramUpdateCheckState::Failed,
                    installed_by_package: false,
                    can_update: false,
                    source: None,
                    error: Some(format!("version check task failed: {err}")),
                });
                (index, status)
            });
        }

        let mut indexed = Vec::new();
        while let Some(joined) = join_set.join_next().await {
            if let Ok(pair) = joined {
                indexed.push(pair);
            }
        }
        indexed.sort_by_key(|(index, _)| *index);
        let items = indexed.into_iter().map(|(_, status)| status).collect();
        ProgramUpdatesCheckResult {
            checked_at_ms,
            items,
        }
    }

    fn get_cached(&self, filter_id: Option<&str>) -> Option<ProgramUpdatesCheckResult> {
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|_, entry| now.duration_since(entry.fetched_at) < self.ttl);
        let key = filter_id.map(str::to_owned);
        if let Some(entry) = guard.get(&key) {
            return Some(entry.result.clone());
        }
        // If a package-specific query is requested and a fresh full scan exists, filter it directly.
        if let Some(id) = filter_id
            && let Some(full) = guard.get(&None)
        {
            let matching: Vec<ProgramUpdateStatus> = full
                .result
                .items
                .iter()
                .filter(|item| item.id == id)
                .cloned()
                .collect();
            if !matching.is_empty() {
                return Some(ProgramUpdatesCheckResult {
                    checked_at_ms: full.result.checked_at_ms,
                    items: matching,
                });
            }
        }
        None
    }

    fn store_cached(&self, filter_id: Option<String>, result: ProgramUpdatesCheckResult) {
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = CacheEntry {
            fetched_at: Instant::now(),
            result,
        };
        if filter_id.is_none() {
            guard.clear();
            guard.insert(None, entry);
        } else {
            // Invalidate the full-list cache so subsequent unfiltered checks do not return stale data for this id.
            guard.remove(&None);
            guard.insert(filter_id, entry);
        }
    }
}

/// Collects all CLI check targets from installed items, optionally filtering to one package id.
pub(crate) fn collect_targets(
    items: &[Item],
    filter_id: Option<&str>,
    os_name: Option<&str>,
) -> Result<Vec<CheckTarget>, Error> {
    if let Some(id) = filter_id
        && !items.iter().any(|item| item.id == id)
    {
        return Err(Error::NotInstalled(id.to_owned()));
    }
    let mut targets = Vec::new();
    for item in items {
        if let Some(id) = filter_id
            && item.id != id
        {
            continue;
        }
        if item.problem.is_some() {
            continue;
        }
        for agent in item.agents.iter().chain(&item.programs) {
            let Some(cli) = &agent.cli else {
                continue;
            };
            let update_source: Option<UpdateSource> = cli
                .update_source
                .as_ref()
                .and_then(|src| serde_json::to_value(src).ok())
                .and_then(|val| serde_json::from_value(val).ok());
            let has_os_update_step =
                os_name.is_some_and(|current| cli.update.iter().any(|step| step.os == current));
            targets.push(CheckTarget {
                package_id: item.id.clone(),
                program: agent.id.clone(),
                binary: cli.binary.clone(),
                verify: cli.verify.clone(),
                detected: agent.detected,
                program_path: agent.program_path.clone(),
                installed_by_package: agent.cli_installed_by_package,
                has_os_update_step,
                update_source,
            });
        }
    }
    Ok(targets)
}

/// Evaluates one target using `probe`.
pub(crate) fn check_one_target(
    probe: &dyn ProgramUpdateProbe,
    target: &CheckTarget,
) -> ProgramUpdateStatus {
    let source_label = target.update_source.as_ref().map(UpdateSource::label);
    let can_update = target.has_os_update_step && (target.installed_by_package || target.detected);

    if !target.detected {
        return ProgramUpdateStatus {
            id: target.package_id.clone(),
            program: target.program.clone(),
            binary: target.binary.clone(),
            installed_version: None,
            latest_version: None,
            status: ProgramUpdateCheckState::NotInstalled,
            installed_by_package: target.installed_by_package,
            can_update,
            source: source_label,
            error: None,
        };
    }

    let local_result = probe.detect_local_version(target);
    let (mut installed_version, local_error) = match local_result {
        Ok(version) => (version, None),
        Err(err) => (None, Some(err)),
    };

    let Some(update_source) = &target.update_source else {
        return ProgramUpdateStatus {
            id: target.package_id.clone(),
            program: target.program.clone(),
            binary: target.binary.clone(),
            installed_version,
            latest_version: None,
            status: ProgramUpdateCheckState::Unsupported,
            installed_by_package: target.installed_by_package,
            can_update,
            source: None,
            error: None,
        };
    };

    match probe.fetch_upstream(update_source) {
        Ok(UpstreamVersion::Unsupported) => ProgramUpdateStatus {
            id: target.package_id.clone(),
            program: target.program.clone(),
            binary: target.binary.clone(),
            installed_version,
            latest_version: None,
            status: ProgramUpdateCheckState::Unsupported,
            installed_by_package: target.installed_by_package,
            can_update,
            source: source_label,
            error: None,
        },
        Ok(UpstreamVersion::Winget {
            installed,
            available,
        }) => {
            if installed_version.is_none() {
                installed_version = Some(installed.clone());
            }
            let effective_installed = installed_version.as_deref().unwrap_or(&installed);
            match available {
                Some(latest) => {
                    let status = match compare_versions(effective_installed, &latest) {
                        Ordering::Less => ProgramUpdateCheckState::UpdateAvailable,
                        Ordering::Equal | Ordering::Greater => ProgramUpdateCheckState::UpToDate,
                    };
                    ProgramUpdateStatus {
                        id: target.package_id.clone(),
                        program: target.program.clone(),
                        binary: target.binary.clone(),
                        installed_version,
                        latest_version: Some(latest),
                        status,
                        installed_by_package: target.installed_by_package,
                        can_update,
                        source: source_label,
                        error: None,
                    }
                }
                None => ProgramUpdateStatus {
                    id: target.package_id.clone(),
                    program: target.program.clone(),
                    binary: target.binary.clone(),
                    installed_version: installed_version.clone(),
                    latest_version: installed_version,
                    status: ProgramUpdateCheckState::UpToDate,
                    installed_by_package: target.installed_by_package,
                    can_update,
                    source: source_label,
                    error: None,
                },
            }
        }
        Ok(UpstreamVersion::Latest(latest)) => {
            if let Some(installed) = &installed_version {
                let status = match compare_versions(installed, &latest) {
                    Ordering::Less => ProgramUpdateCheckState::UpdateAvailable,
                    Ordering::Equal | Ordering::Greater => ProgramUpdateCheckState::UpToDate,
                };
                ProgramUpdateStatus {
                    id: target.package_id.clone(),
                    program: target.program.clone(),
                    binary: target.binary.clone(),
                    installed_version,
                    latest_version: Some(latest),
                    status,
                    installed_by_package: target.installed_by_package,
                    can_update,
                    source: source_label,
                    error: None,
                }
            } else {
                ProgramUpdateStatus {
                    id: target.package_id.clone(),
                    program: target.program.clone(),
                    binary: target.binary.clone(),
                    installed_version: None,
                    latest_version: Some(latest),
                    status: ProgramUpdateCheckState::Failed,
                    installed_by_package: target.installed_by_package,
                    can_update,
                    source: source_label,
                    error: Some(
                        local_error
                            .unwrap_or_else(|| "could not determine installed version".to_owned()),
                    ),
                }
            }
        }
        Err(err) => ProgramUpdateStatus {
            id: target.package_id.clone(),
            program: target.program.clone(),
            binary: target.binary.clone(),
            installed_version,
            latest_version: None,
            status: ProgramUpdateCheckState::Failed,
            installed_by_package: target.installed_by_package,
            can_update,
            source: source_label,
            error: Some(err),
        },
    }
}

fn current_os_name() -> Option<&'static str> {
    if cfg!(windows) {
        Some("windows")
    } else if cfg!(target_os = "macos") {
        Some("macos")
    } else if cfg!(target_os = "linux") {
        Some("linux")
    } else {
        None
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

/// Builds the npm registry `/latest` URL for `package` (percent-encoding any unusual characters while preserving
/// `@scope/name` path segments that npm's `/latest` endpoint expects).
pub(crate) fn npm_latest_url(package: &str) -> String {
    let mut encoded = String::with_capacity(package.len());
    for byte in package.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'@' | b'/');
        if safe {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("https://registry.npmjs.org/{encoded}/latest")
}

/// Parses `{"version": "1.2.3"}` from the npm registry `/latest` endpoint.
pub(crate) fn parse_npm_latest_json(body: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|err| format!("invalid npm registry JSON: {err}"))?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "npm registry response missing `version` field".to_owned())?;
    Ok(strip_leading_v(version).to_owned())
}

/// Parses `{"tag_name": "v2.49.0.windows.1"}` from GitHub's `/releases/latest` endpoint.
pub(crate) fn parse_github_release_json(
    body: &str,
    tag_prefix: Option<&str>,
) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|err| format!("invalid GitHub release JSON: {err}"))?;
    let raw_tag = value
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "GitHub release response missing `tag_name` field".to_owned())?;
    let stripped = match tag_prefix {
        Some(prefix) => raw_tag.strip_prefix(prefix).unwrap_or(raw_tag),
        None => strip_leading_v(raw_tag),
    };
    Ok(stripped.to_owned())
}

/// Parses `https://nodejs.org/dist/index.json` and returns the first entry with a truthy `lts` field.
pub(crate) fn parse_node_lts_json(body: &str) -> Result<String, String> {
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(body).map_err(|err| format!("invalid Node.js index JSON: {err}"))?;
    for entry in entries {
        let is_lts = match entry.get("lts") {
            Some(serde_json::Value::Bool(true)) => true,
            Some(serde_json::Value::String(codename)) => !codename.trim().is_empty(),
            _ => false,
        };
        if is_lts
            && let Some(version) = entry
                .get("version")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
        {
            return Ok(strip_leading_v(version).to_owned());
        }
    }
    Err("Node.js index JSON contains no LTS release".to_owned())
}

/// Parses `winget list --id <ID> -e --accept-source-agreements` output without relying on English column headers.
///
/// Windows localizes winget headers (for example Spanish `Nombre / Id / Versión / Disponible / Origen`), so this
/// locates the row containing the exact `<ID>` token and reads the version tokens that follow `<ID>`.
pub(crate) fn parse_winget_list_output(
    output: &str,
    package_id: &str,
) -> Option<(String, Option<String>)> {
    // Winget may emit progress spinner updates separated by `\r` before the table; inspect each segment.
    for raw_line in output.split(['\n', '\r']) {
        let tokens: Vec<&str> = raw_line.split_whitespace().collect();
        let Some(id_pos) = tokens
            .iter()
            .position(|token| token.eq_ignore_ascii_case(package_id))
        else {
            continue;
        };
        let mut versions = Vec::new();
        for token in &tokens[id_pos + 1..] {
            // Winget occasionally emits `< 2.49.0` with a space after `<`.
            if matches!(*token, "<" | ">") {
                continue;
            }
            let cleaned = token.trim_start_matches(['<', '>']);
            if is_version_like(cleaned) {
                versions.push(strip_leading_v(cleaned).to_owned());
            } else if !versions.is_empty() {
                // Non-version token after version columns (e.g. `winget` or `msstore` source name).
                break;
            }
        }
        if let Some(installed) = versions.first().cloned() {
            let available = versions.get(1).cloned();
            return Some((installed, available));
        }
    }
    None
}

fn fetch_winget_version(package_id: &str) -> Result<UpstreamVersion, String> {
    if !cfg!(windows) {
        return Ok(UpstreamVersion::Unsupported);
    }
    let output = run_command_capture(
        Path::new("winget"),
        &[
            "list".to_owned(),
            "--id".to_owned(),
            package_id.to_owned(),
            "-e".to_owned(),
            "--accept-source-agreements".to_owned(),
        ],
        UPSTREAM_TIMEOUT,
    )?;
    let combined = format!("{}\n{}", output.stdout, output.stderr);
    let Some((installed, available)) = parse_winget_list_output(&combined, package_id) else {
        return Err(format!("winget did not report package `{package_id}`"));
    };
    Ok(UpstreamVersion::Winget {
        installed,
        available,
    })
}

/// Extracts the first semver / dotted version token from a CLI `--version` output string.
pub(crate) fn extract_version(output: &str) -> Option<String> {
    for line in output.lines() {
        for raw_token in line.split_whitespace() {
            let trimmed = raw_token.trim_matches(|c: char| {
                matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | ':' | '"' | '\'')
            });
            let candidate = strip_leading_v(trimmed);
            if is_version_like(candidate) {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

fn strip_leading_v(input: &str) -> &str {
    if let Some(rest) = input.strip_prefix(['v', 'V'])
        && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return rest;
    }
    input
}

fn is_version_like(token: &str) -> bool {
    let candidate = strip_leading_v(token);
    let Some((first, rest)) = candidate.split_once('.') else {
        return false;
    };
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let second = rest.split(['.', '-', '+']).next().unwrap_or("");
    !second.is_empty() && second.bytes().all(|b| b.is_ascii_digit())
}

/// Compares two version strings using SemVer ordering with numeric dotted fallback for 4-part Windows versions such
/// as `2.56.1.2` vs `2.49.0.windows.1`.
pub(crate) fn compare_versions(installed: &str, latest: &str) -> Ordering {
    let left = parse_version_parts(installed);
    let right = parse_version_parts(latest);

    let max_len = left.numeric.len().max(right.numeric.len());
    for idx in 0..max_len {
        let l = left.numeric.get(idx).copied().unwrap_or(0);
        let r = right.numeric.get(idx).copied().unwrap_or(0);
        match l.cmp(&r) {
            Ordering::Equal => {}
            non_eq => return non_eq,
        }
    }

    compare_prerelease(left.prerelease.as_deref(), right.prerelease.as_deref())
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedVersion {
    numeric: Vec<u64>,
    prerelease: Option<String>,
}

fn parse_version_parts(raw: &str) -> ParsedVersion {
    let normalized = strip_leading_v(raw.trim());
    let without_build = normalized.split('+').next().unwrap_or(normalized);
    let (core, prerelease) = match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre.to_owned())),
        None => (without_build, None),
    };
    let numeric: Vec<u64> = core
        .split('.')
        .filter_map(|part| part.parse::<u64>().ok())
        .collect();
    ParsedVersion {
        numeric,
        prerelease,
    }
}

fn compare_prerelease(left: Option<&str>, right: Option<&str>) -> Ordering {
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(l), Some(r)) => {
            let mut l_parts = l.split('.');
            let mut r_parts = r.split('.');
            loop {
                match (l_parts.next(), r_parts.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(lp), Some(rp)) => {
                        let ord = match (lp.parse::<u64>(), rp.parse::<u64>()) {
                            (Ok(ln), Ok(rn)) => ln.cmp(&rn),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => lp.cmp(rp),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

struct CommandOutput {
    stdout: String,
    stderr: String,
}

fn run_command_capture(
    program: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to run `{}`: {err}", program.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "`{}` timed out after {}s",
                        program.display(),
                        timeout.as_secs()
                    ));
                }
                thread::sleep(PROCESS_POLL_INTERVAL);
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed waiting for `{}`: {err}", program.display()));
            }
        }
    }

    let stdout = String::from_utf8_lossy(&stdout_thread.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_thread.join().unwrap_or_default()).into_owned();
    Ok(CommandOutput { stdout, stderr })
}

fn http_get_text(url: &str, timeout: Duration, headers: &[(&str, &str)]) -> Result<String, String> {
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build();
    let agent = Agent::new_with_config(config);
    let mut request = agent.get(url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = request
        .call()
        .map_err(|err| format!("HTTP request failed: {err}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("upstream returned HTTP {status}"));
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_HTTP_BODY_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed reading upstream response: {err}"))?;
    String::from_utf8(bytes).map_err(|err| format!("upstream response is not UTF-8: {err}"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    use super::*;

    #[derive(Debug)]
    struct FakeProbe {
        local_version: Option<String>,
        upstream: Result<UpstreamVersion, String>,
        calls: AtomicUsize,
    }

    impl FakeProbe {
        fn new(local: Option<&str>, upstream: Result<UpstreamVersion, String>) -> Self {
            Self {
                local_version: local.map(str::to_owned),
                upstream,
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl ProgramUpdateProbe for FakeProbe {
        fn detect_local_version(&self, _target: &CheckTarget) -> Result<Option<String>, String> {
            self.calls.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(self.local_version.clone())
        }

        fn fetch_upstream(&self, _source: &UpdateSource) -> Result<UpstreamVersion, String> {
            self.upstream.clone()
        }
    }

    #[test]
    fn parses_spanish_localized_winget_list_output_with_update_available() {
        let spanish_output = "\
Nombre   Id                  Versión   Disponible Origen\r\n\
----------------------------------------------------------\r\n\
Git      Git.Git             2.49.0    2.56.1.2   winget\r\n";

        let parsed = parse_winget_list_output(spanish_output, "Git.Git");
        assert_eq!(
            parsed,
            Some(("2.49.0".to_owned(), Some("2.56.1.2".to_owned())))
        );
    }

    #[test]
    fn parses_spanish_localized_winget_list_output_when_up_to_date_and_with_spinner() {
        let spanish_output = "\
- \r\\ \r| \rNombre              Id                     Versión Disponible Origen\n\
------------------------------------------------------------------------\n\
Claude Code         Anthropic.ClaudeCode   1.0.24             winget\n";

        let parsed = parse_winget_list_output(spanish_output, "Anthropic.ClaudeCode");
        assert_eq!(parsed, Some(("1.0.24".to_owned(), None)));
    }

    #[test]
    fn parses_winget_output_with_less_than_prefix() {
        let output = "\
Nombre   Id        Versión    Disponible Origen\n\
-------------------------------------------------\n\
Git      Git.Git   < 2.49.0   2.56.1.2   winget\n";

        let parsed = parse_winget_list_output(output, "Git.Git");
        assert_eq!(
            parsed,
            Some(("2.49.0".to_owned(), Some("2.56.1.2".to_owned())))
        );
    }

    #[test]
    fn compares_four_part_windows_git_versions_and_semver() {
        assert_eq!(
            compare_versions("2.49.0.windows.1", "2.56.1.2"),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("2.56.1.2", "2.49.0.windows.1"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("2.49.0.windows.1", "2.49.0.1"),
            Ordering::Equal
        );
        assert_eq!(
            compare_versions("2.49.0.windows.1", "2.49.0.windows.2"),
            Ordering::Less
        );
        assert_eq!(compare_versions("1.9.0", "1.10.0"), Ordering::Less);
        assert_eq!(compare_versions("1.2.3-beta.1", "1.2.3"), Ordering::Less);
        assert_eq!(compare_versions("1.2.3", "1.2.3-beta.1"), Ordering::Greater);
        assert_eq!(compare_versions("v22.14.0", "22.14.0"), Ordering::Equal);
    }

    #[test]
    fn extracts_versions_from_common_cli_outputs() {
        assert_eq!(
            extract_version("git version 2.49.0.windows.1").as_deref(),
            Some("2.49.0.windows.1")
        );
        assert_eq!(extract_version("v22.14.0\n").as_deref(), Some("22.14.0"));
        assert_eq!(
            extract_version("2.1.3 (Claude Code)").as_deref(),
            Some("2.1.3")
        );
        assert_eq!(
            extract_version(
                "gh version 2.67.0 (2025-02-11)\nhttps://github.com/cli/cli/releases/tag/v2.67.0"
            )
            .as_deref(),
            Some("2.67.0")
        );
        assert_eq!(
            extract_version("codex-cli 0.1.2504172351").as_deref(),
            Some("0.1.2504172351")
        );
    }

    #[test]
    fn parses_npm_github_and_node_lts_json() {
        let npm = r#"{"name":"@anthropic-ai/claude-code","version":"1.0.35"}"#;
        assert_eq!(parse_npm_latest_json(npm).unwrap(), "1.0.35");

        let github = r#"{"tag_name":"v2.49.0.windows.1","name":"Git for Windows"}"#;
        assert_eq!(
            parse_github_release_json(github, Some("v")).unwrap(),
            "2.49.0.windows.1"
        );

        let node = r#"[
            {"version":"v23.9.0","lts":false},
            {"version":"v22.14.0","lts":"Jod"},
            {"version":"v20.18.3","lts":"Iron"}
        ]"#;
        assert_eq!(parse_node_lts_json(node).unwrap(), "22.14.0");
    }

    #[test]
    fn antigravity_without_update_source_reports_unsupported_with_can_update_true() {
        let probe = FakeProbe::new(Some("0.4.2"), Err("never called".to_owned()));
        let target = CheckTarget {
            package_id: "massorca.antigravity".to_owned(),
            program: "antigravity".to_owned(),
            binary: "agy".to_owned(),
            verify: Some(vec!["agy".to_owned(), "--version".to_owned()]),
            detected: true,
            program_path: Some(PathBuf::from("/usr/local/bin/agy")),
            installed_by_package: false,
            has_os_update_step: true,
            update_source: None,
        };

        let status = check_one_target(&probe, &target);
        assert_eq!(status.status, ProgramUpdateCheckState::Unsupported);
        assert_eq!(status.installed_version.as_deref(), Some("0.4.2"));
        assert_eq!(status.latest_version, None);
        assert!(status.can_update);
        assert_eq!(status.source, None);
    }

    #[test]
    fn cache_serves_within_ttl_and_clears_on_invalidate() {
        let probe = Arc::new(FakeProbe::new(
            Some("1.0.0"),
            Ok(UpstreamVersion::Latest("1.2.0".to_owned())),
        ));
        let cache = ProgramUpdateCache::with_ttl(probe, Duration::from_secs(60));
        let result = ProgramUpdatesCheckResult {
            checked_at_ms: 12345,
            items: vec![ProgramUpdateStatus {
                id: "massorca.claude".to_owned(),
                program: "claude".to_owned(),
                binary: "claude".to_owned(),
                installed_version: Some("1.0.0".to_owned()),
                latest_version: Some("1.2.0".to_owned()),
                status: ProgramUpdateCheckState::UpdateAvailable,
                installed_by_package: false,
                can_update: true,
                source: Some("npm:@anthropic-ai/claude-code".to_owned()),
                error: None,
            }],
        };

        cache.store_cached(None, result.clone());
        assert_eq!(cache.get_cached(None), Some(result.clone()));
        assert_eq!(cache.get_cached(Some("massorca.claude")), Some(result));

        cache.invalidate();
        assert_eq!(cache.get_cached(None), None);
        assert_eq!(cache.get_cached(Some("massorca.claude")), None);
    }

    #[test]
    fn cache_expires_after_ttl() {
        let probe = Arc::new(FakeProbe::new(
            Some("1.0.0"),
            Ok(UpstreamVersion::Latest("1.2.0".to_owned())),
        ));
        let cache = ProgramUpdateCache::with_ttl(probe, Duration::from_millis(1));
        cache.store_cached(
            None,
            ProgramUpdatesCheckResult {
                checked_at_ms: 1,
                items: Vec::new(),
            },
        );
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(cache.get_cached(None), None);
    }
}

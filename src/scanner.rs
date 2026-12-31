use crate::config::{AppConfig, WatchKind, WatchTarget, expand_tilde, home_dir};
use chrono::{DateTime, Local};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};
use sysinfo::{DiskRefreshKind, Disks};
use walkdir::WalkDir;

pub const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Ok,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskReport {
    pub name: String,
    pub mount_point: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub used_percent: f64,
    pub severity: Severity,
    /// False when the disk's watch is turned off in its settings: it never alerts.
    #[serde(default = "default_true")]
    pub watched: bool,
    /// Effective thresholds for this disk (its override, or the globals).
    #[serde(default)]
    pub warn_percent: Option<u8>,
    #[serde(default)]
    pub critical_percent: Option<u8>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetHit {
    pub path: PathBuf,
    pub bytes: u64,
    pub modified_at: Option<DateTime<Local>>,
    /// Where the size comes from when the scanner did not measure the folder itself,
    /// for example "docker system df".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// When that source measured the size. A cached value can be old.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Local>>,
}

/// Why a path could not be measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanIssueKind {
    PermissionDenied,
    NotFound,
    Other,
}

impl ScanIssueKind {
    /// The kind of an I/O error, for the scan and the project root check alike.
    fn of(err: &std::io::Error) -> Self {
        match err.kind() {
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            std::io::ErrorKind::NotFound => Self::NotFound,
            // macOS privacy controls (TCC) deny with EPERM, which std maps to "other".
            _ if err.raw_os_error() == Some(1) => Self::PermissionDenied,
            _ => Self::Other,
        }
    }
}

/// A path the scanner could not read. Its size is not included in the totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanIssue {
    pub path: PathBuf,
    pub kind: ScanIssueKind,
    pub message: String,
    /// What the user can do about it, e.g. which macOS privacy permission to give.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Maximum unreadable paths kept per target or per scan; the count is always exact.
pub const MAX_ISSUES_KEPT: usize = 20;

/// Collects unreadable paths during a scan: an exact count and the first few paths.
#[derive(Debug, Default)]
struct IssueLog {
    count: usize,
    kept: Vec<ScanIssue>,
}

impl IssueLog {
    /// Count an issue, and build its sample only while fewer than [`MAX_ISSUES_KEPT`] are
    /// kept.
    fn push_with(&mut self, sample: impl FnOnce() -> ScanIssue) {
        self.count += 1;
        if self.kept.len() < MAX_ISSUES_KEPT {
            self.kept.push(sample());
        }
    }

    fn record_io(&mut self, path: &Path, err: &std::io::Error) {
        let kind = ScanIssueKind::of(err);
        // A file that vanished mid-scan (caches churn) is not a problem worth reporting.
        if kind == ScanIssueKind::NotFound {
            return;
        }
        self.push_with(|| ScanIssue {
            path: path.to_path_buf(),
            kind,
            message: err.to_string(),
            hint: permission_hint(path, kind, is_privacy_block(err)),
        });
    }

    fn record(&mut self, path: &Path, kind: ScanIssueKind, message: String, hint: Option<String>) {
        self.push_with(|| ScanIssue {
            path: path.to_path_buf(),
            kind,
            message,
            hint,
        });
    }

    fn record_walk(&mut self, fallback: &Path, err: &walkdir::Error) {
        let path = err.path().unwrap_or(fallback);
        // Errors without an io::Error (symlink loops) are not access problems.
        if let Some(io) = err.io_error() {
            self.record_io(path, io);
        }
    }
}

/// True when macOS privacy controls (TCC) blocked the access. TCC denies with EPERM
/// ("Operation not permitted"); ordinary Unix permissions deny with EACCES.
fn is_privacy_block(err: &std::io::Error) -> bool {
    cfg!(target_os = "macos") && err.raw_os_error() == Some(1)
}

/// Suggest how to fix a permission error. For a macOS privacy block this names the privacy
/// setting that controls the path; otherwise it suggests checking file permissions.
pub fn permission_hint(path: &Path, kind: ScanIssueKind, privacy_block: bool) -> Option<String> {
    if kind != ScanIssueKind::PermissionDenied {
        return None;
    }
    if privacy_block {
        let home = home_dir().unwrap_or_default();
        let under = |rel: &str| path.starts_with(home.join(rel));
        let files_and_folders = |what: &str| {
            format!(
                "Allow Disk Monitor to access {what}: System Settings > Privacy & Security > \
                 Files and Folders > Disk Monitor."
            )
        };
        Some(if under("Documents") {
            files_and_folders("the Documents folder")
        } else if under("Desktop") {
            files_and_folders("the Desktop folder")
        } else if under("Downloads") {
            files_and_folders("the Downloads folder")
        } else if path.starts_with("/Volumes") {
            files_and_folders("removable and network volumes")
        } else {
            "Give Disk Monitor Full Disk Access: System Settings > Privacy & Security > \
             Full Disk Access, then add Disk Monitor."
                .to_string()
        })
    } else if let Some(hint) = root_only_storage_hint(path) {
        Some(hint.to_string())
    } else {
        Some("Check that your user can read this path (ls -ld, file ownership).".to_string())
    }
}

/// Container engines that run as root keep their storage where only root can read it.
/// Group membership (`docker`) does not help, so the generic hint is wrong there.
fn root_only_storage_hint(path: &Path) -> Option<&'static str> {
    if path.starts_with("/var/lib/docker") {
        Some(
            "Only root can read Docker storage, also for members of the docker group. \
             Run `docker system df` to see its size, then turn off this target if you do \
             not use Podman.",
        )
    } else if path.starts_with("/var/lib/containers") {
        Some(
            "Only root can read the storage of rootful Podman. \
             Run `sudo podman system df` to see its size.",
        )
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetReport {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub enabled: bool,
    pub total_bytes: u64,
    /// The user's limit. `None`: no limit set, so the severity is always `Ok`.
    pub threshold_bytes: Option<u64>,
    pub threshold_gb: Option<f64>,
    pub match_count: usize,
    pub top_hits: Vec<TargetHit>,
    pub severity: Severity,
    /// Number of paths that could not be read; their sizes are missing from `total_bytes`.
    #[serde(default)]
    pub unreadable_count: usize,
    /// The first [`MAX_ISSUES_KEPT`] unreadable paths.
    #[serde(default)]
    pub unreadable: Vec<ScanIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSnapshot {
    pub scanned_at: DateTime<Local>,
    pub duration_ms: u128,
    pub disks: Vec<DiskReport>,
    pub targets: Vec<TargetReport>,
    /// Configured project roots that are missing or cannot be read.
    #[serde(default)]
    pub root_issues: Vec<ScanIssue>,
}

#[derive(Debug, Clone, Copy)]
pub struct ScanOptions {
    /// Maximum individual matched paths to keep per target (`None` = keep all).
    pub max_hits_per_target: Option<usize>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_hits_per_target: Some(5),
        }
    }
}

impl ScanSnapshot {
    pub fn total_watched_bytes(&self) -> u64 {
        self.targets
            .iter()
            .filter(|t| t.enabled)
            .map(|t| t.total_bytes)
            .sum()
    }

    pub fn active_alert_count(&self) -> usize {
        let disk_alerts = self
            .disks
            .iter()
            .filter(|d| d.severity != Severity::Ok)
            .count();
        let target_alerts = self
            .targets
            .iter()
            .filter(|t| t.enabled && t.severity != Severity::Ok)
            .count();
        disk_alerts + target_alerts
    }

    /// Total unreadable paths across enabled targets and project roots.
    pub fn unreadable_count(&self) -> usize {
        self.root_issues.len()
            + self
                .targets
                .iter()
                .filter(|t| t.enabled)
                .map(|t| t.unreadable_count)
                .sum::<usize>()
    }

    /// Distinct fix-it hints across all unreadable paths, in first-seen order.
    pub fn permission_hints(&self) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::new();
        self.root_issues
            .iter()
            .chain(self.targets.iter().filter(|t| t.enabled).flat_map(|t| &t.unreadable))
            .filter_map(|i| i.hint.as_deref())
            .filter(|h| seen.insert(h))
            .map(str::to_string)
            .collect()
    }

    pub fn worst_severity(&self) -> Severity {
        self.disks
            .iter()
            .map(|d| d.severity)
            .chain(
                self.targets
                    .iter()
                    .filter(|t| t.enabled)
                    .map(|t| t.severity),
            )
            .max()
            .unwrap_or(Severity::Ok)
    }
}

/// Path where the latest background scan snapshot is cached as JSON.
pub fn latest_snapshot_path() -> PathBuf {
    if let Some(proj) = ProjectDirs::from("com", "solutionscay", "disk-monitor") {
        proj.cache_dir().join("latest.json")
    } else if let Some(home) = home_dir() {
        home.join(".cache").join("disk-monitor").join("latest.json")
    } else {
        PathBuf::from("disk-monitor-latest.json")
    }
}

pub fn save_latest_snapshot(snapshot: &ScanSnapshot) -> Result<(), String> {
    let path = latest_snapshot_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create cache dir: {e}"))?;
    }
    // Stream the JSON to the file; the snapshot can be large.
    let file = fs::File::create(&path).map_err(|e| format!("write snapshot: {e}"))?;
    let mut out = std::io::BufWriter::new(file);
    serde_json::to_writer_pretty(&mut out, snapshot).map_err(|e| format!("write snapshot: {e}"))?;
    std::io::Write::flush(&mut out).map_err(|e| format!("write snapshot: {e}"))
}

pub fn load_latest_snapshot() -> Result<ScanSnapshot, String> {
    let path = latest_snapshot_path();
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("read cached snapshot {}: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("parse cached snapshot: {e}"))
}

/// Run a full read-only scan of mounted disks and enabled watch targets, with
/// configurable hit limits.
pub fn run_scan_with_options(config: &AppConfig, options: ScanOptions) -> ScanSnapshot {
    let start = Instant::now();
    let disks = scan_disks(config);
    let (roots, root_issues) = resolve_project_roots(config);
    let targets = scan_targets_in_roots(config, &roots, options);
    ScanSnapshot {
        scanned_at: Local::now(),
        duration_ms: start.elapsed().as_millis(),
        disks,
        targets,
        root_issues,
    }
}

fn is_ignored_fs(fs_type: &str, mount_point: &str) -> bool {
    let fs_lower = fs_type.to_ascii_lowercase();
    let ignored_fs = [
        "tmpfs",
        "devtmpfs",
        "proc",
        "sysfs",
        "squashfs",
        "overlay",
        "efivarfs",
        "fuse.portal",
        "fuse.gvfsd-fuse",
        "autofs",
        "cgroup",
        "cgroup2",
        "pstore",
        "debugfs",
        "tracefs",
        "securityfs",
        "configfs",
        "ramfs",
        "nsfs",
    ];
    if ignored_fs.contains(&fs_lower.as_str()) {
        return true;
    }
    mount_point.starts_with("/snap/")
        || mount_point.starts_with("/run/user/")
        || mount_point.starts_with("/var/lib/docker/")
        || is_macos_system_volume(mount_point)
}

/// On macOS the startup disk is a read-only system volume at `/` plus a data volume at
/// `/System/Volumes/Data` (and helper volumes like Preboot and VM) in the same APFS
/// container. They share one pool of space, so listing them would show the startup disk
/// several times. `/` stands for the startup disk.
fn is_macos_system_volume(mount_point: &str) -> bool {
    cfg!(target_os = "macos") && mount_point.starts_with("/System/Volumes/")
}

pub fn scan_disks(config: &AppConfig) -> Vec<DiskReport> {
    // Space only: the scan uses no disk kind and no I/O counters (/proc/diskstats).
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage());
    let mut seen_mounts = HashSet::new();
    let mut reports = Vec::new();

    for disk in disks.list() {
        let total = disk.total_space();
        if total == 0 {
            continue;
        }
        let mount = disk.mount_point().to_string_lossy().to_string();
        let fs_type = disk.file_system().to_string_lossy().to_string();
        if is_ignored_fs(&fs_type, &mount) || !seen_mounts.insert(mount.clone()) {
            continue;
        }

        reports.push(disk_report(
            disk.name().to_string_lossy().to_string(),
            mount,
            fs_type,
            total,
            disk.available_space(),
            config,
        ));
    }

    sort_disks(&mut reports);
    reports
}

/// A disk's report from its measured size and free space, classified with the config.
/// The live scan and demo mode both build disk reports here.
pub fn disk_report(
    name: String,
    mount_point: String,
    file_system: String,
    total_bytes: u64,
    available_bytes: u64,
    config: &AppConfig,
) -> DiskReport {
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let mut report = DiskReport {
        name,
        mount_point,
        file_system,
        total_bytes,
        available_bytes,
        used_bytes,
        used_percent: if total_bytes == 0 {
            0.0
        } else {
            used_bytes as f64 / total_bytes as f64 * 100.0
        },
        severity: Severity::Ok,
        watched: true,
        warn_percent: None,
        critical_percent: None,
    };
    classify_disk(&mut report, config);
    report
}

/// Set a disk's watch, thresholds and severity from the config. Uses the measured
/// `used_percent`; reads nothing from the disk.
fn classify_disk(disk: &mut DiskReport, config: &AppConfig) {
    let settings = config.disk_settings(&disk.mount_point);
    let (warn, critical) = config.disk_limits(&disk.mount_point);
    let over = |limit: Option<u8>| limit.is_some_and(|l| disk.used_percent >= l as f64);
    disk.severity = if !settings.enabled {
        Severity::Ok
    } else if over(critical) {
        Severity::Critical
    } else if over(warn) {
        Severity::Warning
    } else {
        Severity::Ok
    };
    disk.watched = settings.enabled;
    disk.warn_percent = warn;
    disk.critical_percent = critical;
}

/// The order of disks in a snapshot: worst first, then by mount point.
pub fn sort_disks(disks: &mut [DiskReport]) {
    disks.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.mount_point.cmp(&b.mount_point))
    });
}

fn limit_bytes(threshold_gb: Option<f64>) -> Option<u64> {
    threshold_gb.map(|gb| (gb * BYTES_PER_GIB) as u64)
}

/// Warning at the threshold, critical at twice the threshold. No threshold, no alert.
fn target_severity(total_bytes: u64, threshold_bytes: Option<u64>) -> Severity {
    let Some(threshold_bytes) = threshold_bytes else {
        return Severity::Ok;
    };
    if total_bytes >= threshold_bytes.saturating_mul(2) && threshold_bytes > 0 {
        Severity::Critical
    } else if total_bytes >= threshold_bytes && threshold_bytes > 0 {
        Severity::Warning
    } else {
        Severity::Ok
    }
}

/// The order of targets in a snapshot: enabled first, then worst, then largest.
pub fn sort_targets(targets: &mut [TargetReport]) {
    targets.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| b.severity.cmp(&a.severity))
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
    });
}

/// What a scan found for one enabled target.
#[derive(Debug, Default)]
pub struct TargetMeasurement {
    /// The kept hits, largest first.
    pub hits: Vec<TargetHit>,
    /// Size and number of all hits, also those not kept.
    pub total_bytes: u64,
    pub match_count: usize,
    pub unreadable_count: usize,
    pub unreadable: Vec<ScanIssue>,
}

/// A target's report from its measurement, classified with its threshold. A disabled
/// target gets an empty report. The live scan and demo mode both build reports here.
pub fn target_report(target: &WatchTarget, measured: TargetMeasurement) -> TargetReport {
    if !target.enabled {
        return disabled_target_report(target);
    }
    let threshold_bytes = limit_bytes(target.threshold_gb);
    TargetReport {
        id: target.id.clone(),
        name: target.name.clone(),
        category: target.category.clone(),
        description: target.description.clone(),
        enabled: true,
        total_bytes: measured.total_bytes,
        threshold_bytes,
        threshold_gb: target.threshold_gb,
        match_count: measured.match_count,
        top_hits: measured.hits,
        severity: target_severity(measured.total_bytes, threshold_bytes),
        unreadable_count: measured.unreadable_count,
        unreadable: measured.unreadable,
    }
}

fn disabled_target_report(target: &WatchTarget) -> TargetReport {
    TargetReport {
        id: target.id.clone(),
        name: target.name.clone(),
        category: target.category.clone(),
        description: target.description.clone(),
        enabled: false,
        total_bytes: 0,
        threshold_bytes: limit_bytes(target.threshold_gb),
        threshold_gb: target.threshold_gb,
        match_count: 0,
        top_hits: Vec::new(),
        severity: Severity::Ok,
        unreadable_count: 0,
        unreadable: Vec::new(),
    }
}

/// Apply new thresholds and watch settings to the measurements in `snapshot`, without a
/// new scan: disk thresholds and watches, target thresholds, names, disabled and removed
/// targets. Returns false, and changes nothing, if an enabled target has no measurement
/// in the snapshot (it is new or was disabled); that needs a scan.
pub fn reclassify(snapshot: &mut ScanSnapshot, config: &AppConfig) -> bool {
    let measured = |id: &str| snapshot.targets.iter().any(|t| t.id == id && t.enabled);
    if config.targets.iter().any(|t| t.enabled && !measured(&t.id)) {
        return false;
    }
    for disk in &mut snapshot.disks {
        classify_disk(disk, config);
    }
    sort_disks(&mut snapshot.disks);

    let mut old: Vec<TargetReport> = std::mem::take(&mut snapshot.targets);
    snapshot.targets = config
        .targets
        .iter()
        .map(|target| {
            if !target.enabled {
                return disabled_target_report(target);
            }
            let ix = old
                .iter()
                .position(|r| r.id == target.id)
                .expect("checked above: every enabled target is measured");
            let mut report = old.swap_remove(ix);
            report.name = target.name.clone();
            report.category = target.category.clone();
            report.description = target.description.clone();
            report.threshold_gb = target.threshold_gb;
            report.threshold_bytes = limit_bytes(target.threshold_gb);
            report.severity = target_severity(report.total_bytes, report.threshold_bytes);
            report
        })
        .collect();
    sort_targets(&mut snapshot.targets);
    true
}

/// Expand the configured project roots and keep the ones that can be listed. Roots that are
/// missing or unreadable are returned as issues instead of being dropped silently.
fn resolve_project_roots(config: &AppConfig) -> (Vec<PathBuf>, Vec<ScanIssue>) {
    let mut roots = Vec::new();
    let mut issues = Vec::new();
    for raw in &config.project_roots {
        let path = expand_tilde(raw);
        match fs::read_dir(&path) {
            Ok(_) => roots.push(path),
            Err(err) => {
                // A missing root stays visible, unlike a file that vanished mid-scan.
                let kind = ScanIssueKind::of(&err);
                issues.push(ScanIssue {
                    hint: permission_hint(&path, kind, is_privacy_block(&err)).or_else(|| {
                        (kind == ScanIssueKind::NotFound).then(|| {
                            "The project root does not exist. Remove it or mount its volume."
                                .to_string()
                        })
                    }),
                    path,
                    kind,
                    message: err.to_string(),
                });
            }
        }
    }
    (roots, issues)
}

fn scan_targets_in_roots(
    config: &AppConfig,
    roots: &[PathBuf],
    options: ScanOptions,
) -> Vec<TargetReport> {
    // All enabled pattern targets are found in one walk per root.
    let pattern_targets: Vec<(usize, &[String])> = config
        .targets
        .iter()
        .enumerate()
        .filter(|(_, t)| t.enabled)
        .filter_map(|(i, t)| match &t.kind {
            WatchKind::ProjectPattern { dir_names } => Some((i, dir_names.as_slice())),
            WatchKind::Paths { .. } => None,
        })
        .collect();
    let mut found = discover_patterns(
        roots,
        &pattern_targets,
        config.project_scan_max_depth,
        options.max_hits_per_target,
    );

    let mut reports: Vec<TargetReport> = config
        .targets
        .iter()
        .enumerate()
        .map(|(i, target)| {
            let pattern_result = found.iter_mut().find(|(ix, _)| *ix == i).map(|(_, r)| std::mem::take(r));
            scan_single_target(target, pattern_result, options.max_hits_per_target)
        })
        .collect();

    sort_targets(&mut reports);
    reports
}

/// Build a target's report. A pattern target gets its matches from [`discover_patterns`].
fn scan_single_target(
    target: &WatchTarget,
    pattern_result: Option<PatternResult>,
    max_hits: Option<usize>,
) -> TargetReport {
    if !target.enabled {
        return disabled_target_report(target);
    }

    let (collector, issues) = match &target.kind {
        WatchKind::Paths { paths } => {
            let mut issues = IssueLog::default();
            let mut collector = HitCollector::new(max_hits);
            for hit in scan_explicit_paths(paths, &mut issues) {
                collector.push(hit);
            }
            (collector, issues)
        }
        WatchKind::ProjectPattern { .. } => {
            let r = pattern_result.unwrap_or_else(|| PatternResult::new(max_hits));
            (r.hits, r.issues)
        }
    };
    let (hits, total_bytes, match_count) = collector.finish();
    target_report(
        target,
        TargetMeasurement {
            hits,
            total_bytes,
            match_count,
            unreadable_count: issues.count,
            unreadable: issues.kept,
        },
    )
}

fn scan_explicit_paths(paths: &[String], issues: &mut IssueLog) -> Vec<TargetHit> {
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for raw in paths {
        let expanded = expand_tilde(raw);
        // A configured path that does not exist is normal (tool not installed); an
        // existing path we may not look at is not.
        if let Err(err) = fs::symlink_metadata(&expanded) {
            issues.record_io(&expanded, &err);
            continue;
        }
        let canon = fs::canonicalize(&expanded).unwrap_or_else(|_| expanded.clone());
        if !seen.insert(canon) {
            continue;
        }
        if crate::docker::needs_daemon(&expanded) {
            docker_size_from_cache(&expanded, &mut hits, issues);
            continue;
        }
        let (bytes, modified_at) = measure_dir(&expanded, issues);
        if bytes > 0 {
            hits.push(TargetHit {
                path: expanded,
                bytes,
                modified_at,
                source: None,
                measured_at: None,
            });
        }
    }
    hits
}

/// Add the Docker size that the daemon gave (see [`crate::docker`]), or say why there is none.
/// This reads only the cache file, so a slow daemon never makes a scan wait.
fn docker_size_from_cache(path: &Path, hits: &mut Vec<TargetHit>, issues: &mut IssueLog) {
    docker_size_from(&crate::docker::read_cache(), path, hits, issues);
}

fn docker_size_from(
    cache: &crate::docker::DockerCache,
    path: &Path,
    hits: &mut Vec<TargetHit>,
    issues: &mut IssueLog,
) {
    if let Some(usage) = &cache.usage {
        hits.push(TargetHit {
            path: path.to_path_buf(),
            bytes: usage.bytes,
            modified_at: None,
            source: Some("docker system df".into()),
            measured_at: Some(usage.measured_at),
        });
    }
    let refresh_hint = "The app measures it in the background every 10 min. \
                        From the CLI, run: disk-monitor-cli scan --docker-refresh";
    if let Some(err) = &cache.error {
        let message = if cache.usage.is_some() {
            format!("The last Docker size check failed, so the size shown is old. {err}")
        } else {
            err.clone()
        };
        issues.record(path, ScanIssueKind::Other, message, Some(refresh_hint.into()));
    } else if cache.usage.is_none() {
        let message = if crate::docker::is_refreshing() {
            "Docker storage is being measured with docker system df.".to_string()
        } else {
            "Docker storage is not measured yet.".to_string()
        };
        issues.record(path, ScanIssueKind::Other, message, Some(refresh_hint.into()));
    }
}

/// Put a new Docker refresh result into the targets that use the Docker daemon, without a
/// scan: in each such target, only the Docker size and the Docker message change; the
/// target's other paths (for example local Podman storage) keep their measurements. Then
/// severities and order are recomputed. Returns true if a target changed.
pub fn apply_docker_cache(
    snapshot: &mut ScanSnapshot,
    config: &AppConfig,
    cache: &crate::docker::DockerCache,
    max_hits: Option<usize>,
) -> bool {
    let mut changed = false;
    for target in config.targets.iter().filter(|t| t.enabled) {
        let WatchKind::Paths { paths } = &target.kind else {
            continue;
        };
        let docker_paths: Vec<PathBuf> = paths
            .iter()
            .map(|p| expand_tilde(p))
            .filter(|p| crate::docker::needs_daemon(p))
            .collect();
        if docker_paths.is_empty() {
            continue;
        }
        let Some(report) = snapshot
            .targets
            .iter_mut()
            .find(|r| r.id == target.id && r.enabled)
        else {
            continue;
        };
        for path in &docker_paths {
            // Take out the old Docker size and message.
            let is_docker_hit = |h: &TargetHit| &h.path == path && h.source.is_some();
            let old_bytes: u64 = report.top_hits.iter().filter(|h| is_docker_hit(h)).map(|h| h.bytes).sum();
            let old_hits = report.top_hits.iter().filter(|h| is_docker_hit(h)).count();
            report.top_hits.retain(|h| !is_docker_hit(h));
            let is_docker_issue = |i: &ScanIssue| &i.path == path && i.kind == ScanIssueKind::Other;
            let old_issues = report.unreadable.iter().filter(|i| is_docker_issue(i)).count();
            report.unreadable.retain(|i| !is_docker_issue(i));
            report.total_bytes = report.total_bytes.saturating_sub(old_bytes);
            report.match_count = report.match_count.saturating_sub(old_hits);
            report.unreadable_count = report.unreadable_count.saturating_sub(old_issues);

            // Put in the new ones.
            let mut hits = Vec::new();
            let mut issues = IssueLog::default();
            docker_size_from(cache, path, &mut hits, &mut issues);
            report.total_bytes += hits.iter().map(|h| h.bytes).sum::<u64>();
            report.match_count += hits.len();
            report.top_hits.extend(hits);
            report.unreadable_count += issues.count;
            report.unreadable.extend(issues.kept);
        }
        report.top_hits.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        if let Some(limit) = max_hits {
            report.top_hits.truncate(limit);
        }
        report.severity = target_severity(report.total_bytes, report.threshold_bytes);
        changed = true;
    }
    if changed {
        sort_targets(&mut snapshot.targets);
    }
    changed
}

/// One hit in a [`HitCollector`]'s heap: ordered by size, then by discovery order with the
/// earlier hit ranked higher, so a later hit of equal size never pushes out an earlier one.
#[derive(Debug)]
struct RankedHit {
    seq: u64,
    hit: TargetHit,
}

impl Ord for RankedHit {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.hit
            .bytes
            .cmp(&other.hit.bytes)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}
impl PartialOrd for RankedHit {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for RankedHit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for RankedHit {}

/// Collects a target's hits: the total size and count of all of them, and only the largest
/// `limit` hits themselves (all of them without a limit). Equal sizes keep discovery order.
#[derive(Debug, Default)]
struct HitCollector {
    limit: Option<usize>,
    total: u64,
    count: usize,
    next_seq: u64,
    /// Without a limit: every hit, in discovery order.
    all: Vec<TargetHit>,
    /// With a limit: the largest hits so far, smallest on top.
    top: std::collections::BinaryHeap<std::cmp::Reverse<RankedHit>>,
}

impl HitCollector {
    fn new(limit: Option<usize>) -> Self {
        Self {
            limit,
            ..Default::default()
        }
    }

    fn push(&mut self, hit: TargetHit) {
        self.total = self.total.saturating_add(hit.bytes);
        self.count += 1;
        let Some(limit) = self.limit else {
            self.all.push(hit);
            return;
        };
        if limit == 0 {
            return;
        }
        let ranked = RankedHit {
            seq: self.next_seq,
            hit,
        };
        self.next_seq += 1;
        if self.top.len() < limit {
            self.top.push(std::cmp::Reverse(ranked));
        } else if self.top.peek().is_some_and(|smallest| ranked > smallest.0) {
            self.top.pop();
            self.top.push(std::cmp::Reverse(ranked));
        }
    }

    /// The kept hits, largest first (equal sizes in discovery order), the total size and
    /// the number of all hits.
    fn finish(self) -> (Vec<TargetHit>, u64, usize) {
        let hits = match self.limit {
            None => {
                let mut all = self.all;
                all.sort_by(|a, b| b.bytes.cmp(&a.bytes));
                all
            }
            Some(_) => {
                let mut top: Vec<RankedHit> = self.top.into_iter().map(|r| r.0).collect();
                top.sort_by(|a, b| b.cmp(a));
                top.into_iter().map(|r| r.hit).collect()
            }
        };
        (hits, self.total, self.count)
    }
}

/// The matches and unreadable paths of one pattern target.
#[derive(Debug, Default)]
struct PatternResult {
    hits: HitCollector,
    issues: IssueLog,
}

impl PatternResult {
    fn new(limit: Option<usize>) -> Self {
        Self {
            hits: HitCollector::new(limit),
            issues: IssueLog::default(),
        }
    }
}

/// Find the directories of all pattern targets in one depth-limited walk per root.
///
/// `targets` are (target index, directory names). At each directory the walk knows which
/// targets can still match below it: a match ends the search inside that directory for
/// that target only, and the walk does not enter a directory where no target is left.
/// `.git` is never entered. Each matched directory is measured in full, whatever the
/// depth limit. Each target keeps its own deduplication and unreadable paths, as if it
/// had walked alone.
fn discover_patterns(
    roots: &[PathBuf],
    targets: &[(usize, &[String])],
    max_depth: usize,
    max_hits: Option<usize>,
) -> Vec<(usize, PatternResult)> {
    let mut results: Vec<(usize, PatternResult)> = targets
        .iter()
        .map(|(i, _)| (*i, PatternResult::new(max_hits)))
        .collect();
    // A u64 mask holds 64 targets; more than that run in groups.
    for (group_no, group) in targets.chunks(64).enumerate() {
        let base = group_no * 64;
        let all: u64 = if group.len() == 64 { u64::MAX } else { (1u64 << group.len()) - 1 };
        let mut by_name: std::collections::HashMap<&str, u64> = std::collections::HashMap::new();
        for (bit, (_, names)) in group.iter().enumerate() {
            for name in names.iter() {
                *by_name.entry(name.as_str()).or_default() |= 1 << bit;
            }
        }
        let mut seen: Vec<HashSet<PathBuf>> = vec![HashSet::new(); group.len()];
        let record_for = |mask: u64, results: &mut Vec<(usize, PatternResult)>, f: &mut dyn FnMut(&mut IssueLog)| {
            for bit in 0..group.len() {
                if mask & (1 << bit) != 0 {
                    f(&mut results[base + bit].1.issues);
                }
            }
        };

        for root in roots {
            // (directory, targets still searched inside it), one entry per depth.
            let mut open: Vec<(PathBuf, u64)> = vec![(root.clone(), all)];
            let mut iter = WalkDir::new(root)
                .follow_links(false)
                .max_depth(max_depth)
                .into_iter();
            while let Some(entry_res) = iter.next() {
                let entry = match entry_res {
                    Ok(entry) => entry,
                    Err(err) => {
                        // An error reading a directory's contents belongs to the targets
                        // searched inside it; any other error to those searched beside it.
                        let depth = err.depth();
                        let mask = match (err.path(), open.get(depth)) {
                            (Some(p), Some((dir, m))) if p == dir => *m,
                            _ => open.get(depth.saturating_sub(1)).map_or(all, |(_, m)| *m),
                        };
                        record_for(mask, &mut results, &mut |log| log.record_walk(root, &err));
                        continue;
                    }
                };
                if !entry.file_type().is_dir() || entry.depth() == 0 {
                    continue;
                }
                let depth = entry.depth();
                open.truncate(depth);
                let mask = open.last().map_or(0, |(_, m)| *m);
                let name = entry.file_name().to_string_lossy();
                if name == ".git" {
                    iter.skip_current_dir();
                    continue;
                }
                let matched = by_name.get(name.as_ref()).copied().unwrap_or(0) & mask;
                if matched != 0 {
                    let path = entry.path().to_path_buf();
                    let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    for bit in 0..group.len() {
                        if matched & (1 << bit) == 0 || !seen[bit].insert(canon.clone()) {
                            continue;
                        }
                        let result = &mut results[base + bit].1;
                        let (bytes, modified_at) = measure_dir(&path, &mut result.issues);
                        if bytes > 0 {
                            result.hits.push(TargetHit {
                                path: path.clone(),
                                bytes,
                                modified_at,
                                source: None,
                                measured_at: None,
                            });
                        }
                    }
                }
                let inside = mask & !matched;
                if inside == 0 {
                    iter.skip_current_dir();
                } else {
                    open.push((entry.path().to_path_buf(), inside));
                }
            }
        }
    }
    results
}

/// Recursively sum file sizes and find the newest modification time inside `path`,
/// without following symlinks. Records every entry it cannot read in `issues`.
fn measure_dir(path: &Path, issues: &mut IssueLog) -> (u64, Option<DateTime<Local>>) {
    if path.is_file() {
        return match fs::symlink_metadata(path) {
            Ok(m) => (disk_usage(&m), m.modified().ok().map(DateTime::<Local>::from)),
            Err(err) => {
                issues.record_io(path, &err);
                (0, None)
            }
        };
    }
    let mut total: u64 = 0;
    let mut newest: Option<SystemTime> = fs::symlink_metadata(path)
        .ok()
        .and_then(|m| m.modified().ok());

    for entry_res in WalkDir::new(path).follow_links(false) {
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(err) => {
                issues.record_walk(path, &err);
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) => {
                issues.record_walk(entry.path(), &err);
                continue;
            }
        };
        {
            total = total.saturating_add(disk_usage(&meta));
            if let Ok(mtime) = meta.modified()
                && newest.is_none_or(|prev| mtime > prev)
            {
                newest = Some(mtime);
            }
        }
    }
    (total, newest.map(DateTime::<Local>::from))
}

/// Space a file takes on disk. On Unix this is the allocated blocks (like `du`), so sparse
/// files such as VM disk images count with what they use, not their apparent size.
fn disk_usage(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

/// Format bytes as a compact human-readable string (e.g. `14.2 GB`, `820 MB`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;

    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Shorten a path by replacing `$HOME` with `~`.
pub fn display_path(path: &Path) -> String {
    if let Some(home) = home_dir()
        && let Ok(rel) = path.strip_prefix(&home)
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_system_volumes_are_hidden() {
        assert_eq!(
            is_ignored_fs("apfs", "/System/Volumes/Data"),
            cfg!(target_os = "macos")
        );
        assert!(!is_ignored_fs("apfs", "/"));
        assert!(!is_ignored_fs("apfs", "/Volumes/External"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_startup_disk_is_listed_once() {
        let disks = scan_disks(&AppConfig::default());
        assert!(disks.iter().any(|d| d.mount_point == "/"));
        assert!(!disks.iter().any(|d| d.mount_point.starts_with("/System/Volumes/")));
    }

    #[cfg(unix)]
    #[test]
    fn sparse_files_count_allocated_size() {
        let base = std::env::temp_dir().join(format!("disk-monitor-sparse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let f = fs::File::create(base.join("disk.img")).unwrap();
        f.set_len(10 * 1024 * 1024 * 1024).unwrap(); // 10 GiB apparent, nothing written
        drop(f);
        fs::write(base.join("real.bin"), vec![1u8; 64 * 1024]).unwrap();

        let (bytes, _) = measure_dir(&base, &mut IssueLog::default());
        let _ = fs::remove_dir_all(&base);
        assert!(bytes >= 64 * 1024, "real data counted: {bytes}");
        assert!(bytes < 16 * 1024 * 1024, "sparse file counted at apparent size: {bytes}");
    }

    #[test]
    fn format_bytes_scales_cleanly() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    }

    #[test]
    fn scan_project_pattern_finds_and_prunes_nested_dirs() {
        let base = std::env::temp_dir().join(format!("disk-monitor-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let target_dir = base.join("app").join("target");
        let nested_target = target_dir.join("debug").join("target");
        fs::create_dir_all(&nested_target).unwrap();
        fs::write(target_dir.join("a.bin"), vec![0u8; 4096]).unwrap();
        fs::write(nested_target.join("b.bin"), vec![0u8; 2048]).unwrap();
        let expected = on_disk(&target_dir.join("a.bin")) + on_disk(&nested_target.join("b.bin"));

        let hits = scan_project_patterns(
            std::slice::from_ref(&base),
            &["target".into()],
            5,
            &mut IssueLog::default(),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].bytes, expected);
        assert!(hits[0].modified_at.is_some());

        let _ = fs::remove_dir_all(&base);
    }

    /// What the scanner counts for one file (allocated size on Unix).
    fn on_disk(path: &Path) -> u64 {
        disk_usage(&fs::symlink_metadata(path).unwrap())
    }

    #[cfg(unix)]
    fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Root can read everything, so permission tests mean nothing when run as root.
    #[cfg(unix)]
    fn running_as_root() -> bool {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
            .unwrap_or(false)
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_directories_are_reported_not_hidden() {
        if running_as_root() {
            return;
        }
        let base = std::env::temp_dir().join(format!("disk-monitor-perm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let target_dir = base.join("app").join("target");
        let locked = target_dir.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(target_dir.join("ok.bin"), vec![0u8; 1024]).unwrap();
        fs::write(locked.join("secret.bin"), vec![0u8; 4096]).unwrap();
        let expected = on_disk(&target_dir.join("ok.bin"));
        chmod(&locked, 0o000);

        let mut issues = IssueLog::default();
        let hits =
            scan_project_patterns(std::slice::from_ref(&base), &["target".into()], 5, &mut issues);

        chmod(&locked, 0o755);
        let _ = fs::remove_dir_all(&base);

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].bytes, expected, "only the readable file is counted");
        assert_eq!(issues.count, 1);
        assert_eq!(issues.kept[0].path, locked);
        assert_eq!(issues.kept[0].kind, ScanIssueKind::PermissionDenied);
        assert!(issues.kept[0].hint.is_some());
    }

    #[test]
    fn missing_explicit_paths_are_not_issues_but_missing_roots_are() {
        let base = std::env::temp_dir().join(format!("disk-monitor-miss-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let missing = base.join("nope");

        let mut issues = IssueLog::default();
        let hits = scan_explicit_paths(&[missing.display().to_string()], &mut issues);
        assert!(hits.is_empty());
        assert_eq!(issues.count, 0, "a tool that is not installed is not a problem");

        let cfg = AppConfig {
            project_roots: vec![missing.display().to_string()],
            ..AppConfig::default()
        };
        let (roots, root_issues) = resolve_project_roots(&cfg);
        assert!(roots.is_empty());
        assert_eq!(root_issues.len(), 1);
        assert_eq!(root_issues[0].kind, ScanIssueKind::NotFound);
        assert!(root_issues[0].hint.is_some());
    }

    #[test]
    fn issue_log_counts_everything_but_keeps_a_bounded_list() {
        let mut log = IssueLog::default();
        let err = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        for i in 0..(MAX_ISSUES_KEPT + 5) {
            log.record_io(Path::new(&format!("/x/{i}")), &err);
        }
        assert_eq!(log.count, MAX_ISSUES_KEPT + 5);
        assert_eq!(log.kept.len(), MAX_ISSUES_KEPT);

        // EPERM (macOS privacy denial) is classified as a permission problem.
        let mut log = IssueLog::default();
        log.record_io(Path::new("/y"), &std::io::Error::from_raw_os_error(1));
        assert_eq!(log.kept[0].kind, ScanIssueKind::PermissionDenied);
    }

    #[test]
    fn hints_tell_privacy_blocks_from_file_permissions() {
        let home = home_dir().unwrap();
        let docs = home.join("Documents").join("x");
        let docker = permission_hint(
            Path::new("/var/lib/docker"),
            ScanIssueKind::PermissionDenied,
            false,
        )
        .unwrap();
        assert!(docker.contains("docker system df"), "{docker}");
        let eacces = permission_hint(&docs, ScanIssueKind::PermissionDenied, false).unwrap();
        assert!(eacces.contains("ls -ld"), "{eacces}");

        let tcc = permission_hint(&docs, ScanIssueKind::PermissionDenied, true).unwrap();
        assert!(tcc.contains("Documents folder"), "{tcc}");
        let trash = permission_hint(&home.join(".Trash"), ScanIssueKind::PermissionDenied, true)
            .unwrap();
        assert!(trash.contains("Full Disk Access"), "{trash}");
        assert!(permission_hint(&docs, ScanIssueKind::Other, true).is_none());
    }

    #[test]
    fn old_snapshots_without_issue_fields_still_parse() {
        let json = r#"{"scanned_at":"2026-12-30T19:37:32-06:00","duration_ms":1,
            "disks":[],"targets":[{"id":"t","name":"T","category":"c","description":"",
            "enabled":true,"total_bytes":0,"threshold_bytes":1,"threshold_gb":1.0,
            "match_count":0,"top_hits":[],"severity":"ok"}]}"#;
        let snap: ScanSnapshot = serde_json::from_str(json).unwrap();
        assert!(snap.root_issues.is_empty());
        assert_eq!(snap.targets[0].unreadable_count, 0);
    }

    #[test]
    fn reclassify_applies_new_thresholds_without_a_scan() {
        use crate::config::{WatchKind, WatchTarget};
        let dir = std::env::temp_dir().join(format!("disk-monitor-reclass-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("f"), vec![1u8; 10_000]).unwrap();
        let target = |id: &str, enabled: bool, gb: f64| WatchTarget {
            id: id.into(),
            name: id.into(),
            category: String::new(),
            description: String::new(),
            enabled,
            threshold_gb: Some(gb),
            builtin: false,
            kind: WatchKind::Paths { paths: vec![dir.display().to_string()] },
        };
        let mut config = AppConfig::default();
        config.targets = vec![target("t", true, 1.0), target("off", false, 1.0)];
        let mut snap = run_scan_with_options(&config, ScanOptions::default());
        let bytes = snap.targets.iter().find(|t| t.id == "t").unwrap().total_bytes;
        assert!(bytes > 0);

        // A lower threshold, and disk thresholds that every used disk passes.
        config.targets[0].threshold_gb = Some(bytes as f64 / BYTES_PER_GIB * 0.75);
        config.disk_warn_percent = Some(1);
        config.disk_critical_percent = Some(2);
        assert!(reclassify(&mut snap, &config));
        let t = snap.targets.iter().find(|t| t.id == "t").unwrap();
        assert_eq!(t.total_bytes, bytes, "same measurement");
        assert_eq!(t.severity, Severity::Warning);
        for d in snap.disks.iter().filter(|d| d.used_percent >= 2.0) {
            assert_eq!(d.severity, Severity::Critical, "{}", d.mount_point);
        }

        // Disabled and removed targets need no scan.
        config.targets[0].enabled = false;
        config.targets.pop();
        assert!(reclassify(&mut snap, &config));
        assert_eq!(snap.targets.len(), 1);
        assert!(!snap.targets[0].enabled);

        // A newly enabled target has no measurement: that needs a scan.
        config.targets[0].enabled = true;
        assert!(!reclassify(&mut snap, &config));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_target_or_disk_without_a_limit_is_measured_and_never_alerts() {
        use crate::config::{WatchKind, WatchTarget};
        let dir = std::env::temp_dir().join(format!("disk-monitor-nolimit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("f"), vec![1u8; 10_000]).unwrap();
        let mut config = AppConfig::default();
        config.targets = vec![WatchTarget {
            id: "t".into(),
            name: "t".into(),
            category: String::new(),
            description: String::new(),
            enabled: true,
            threshold_gb: None,
            builtin: false,
            kind: WatchKind::Paths { paths: vec![dir.display().to_string()] },
        }];
        let snap = run_scan_with_options(&config, ScanOptions::default());
        assert!(snap.targets[0].total_bytes > 0);
        assert_eq!(snap.targets[0].threshold_bytes, None);
        assert_eq!(snap.targets[0].severity, Severity::Ok);

        let full = disk_report("d".into(), "/full".into(), "ext4".into(), 100, 0, &config);
        assert_eq!((full.warn_percent, full.critical_percent), (None, None));
        assert_eq!(full.severity, Severity::Ok);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Review finding 3: a Docker refresh changes only the Docker part of a target. The
    /// target's local paths keep their measurements, and a failed refresh shows its error.
    #[test]
    fn docker_refresh_updates_only_the_docker_part() {
        use crate::config::{WatchKind, WatchTarget};
        use crate::docker::{DOCKER_ROOT, DockerCache, DockerUsage, needs_daemon};
        if !needs_daemon(Path::new(DOCKER_ROOT)) {
            return; // Only where the daemon is needed: Linux, Docker root not readable.
        }
        let dir = std::env::temp_dir().join(format!("disk-monitor-dockerpart-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("f"), vec![1u8; 10_000]).unwrap();
        let mut config = AppConfig::default();
        config.targets = vec![WatchTarget {
            id: "containers".into(),
            name: "Containers".into(),
            category: String::new(),
            description: String::new(),
            enabled: true,
            threshold_gb: Some(15.0),
            builtin: false,
            kind: WatchKind::Paths {
                paths: vec![dir.display().to_string(), DOCKER_ROOT.into()],
            },
        }];
        let mut snap = run_scan_with_options(&config, ScanOptions::default());
        let local = |s: &ScanSnapshot| {
            s.targets[0].top_hits.iter().filter(|h| h.source.is_none()).map(|h| h.bytes).sum::<u64>()
        };
        let local_bytes = local(&snap);
        assert!(local_bytes > 0);

        let now = Local::now();
        let ok = DockerCache {
            usage: Some(DockerUsage { bytes: 40 * (1 << 30), measured_at: now, parts: vec![] }),
            error: None,
            checked_at: Some(now),
        };
        assert!(apply_docker_cache(&mut snap, &config, &ok, Some(25)));
        let t = &snap.targets[0];
        assert_eq!(local(&snap), local_bytes, "local path kept");
        assert_eq!(t.total_bytes, local_bytes + 40 * (1 << 30));
        assert_eq!(t.severity, Severity::Critical);
        assert!(t.unreadable.iter().all(|i| i.path != Path::new(DOCKER_ROOT)));

        // A failed refresh after a good one keeps the old size and says so.
        let failed = DockerCache { error: Some("daemon down".into()), ..ok.clone() };
        assert!(apply_docker_cache(&mut snap, &config, &failed, Some(25)));
        let t = &snap.targets[0];
        assert_eq!(t.total_bytes, local_bytes + 40 * (1 << 30));
        assert_eq!(t.top_hits.iter().filter(|h| h.source.is_some()).count(), 1, "no double count");
        assert!(t.unreadable.iter().any(|i| i.message.contains("daemon down")));
        assert_eq!(t.unreadable_count, t.unreadable.len());

        // A failed refresh with no size: local bytes only, and the error.
        let none = DockerCache { usage: None, error: Some("no docker".into()), checked_at: Some(now) };
        assert!(apply_docker_cache(&mut snap, &config, &none, Some(25)));
        let t = &snap.targets[0];
        assert_eq!(t.total_bytes, local_bytes);
        assert_eq!(t.severity, Severity::Ok);
        assert_eq!(t.unreadable.iter().filter(|i| i.message.contains("no docker")).count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    /// The walk before review finding 2: one walk per target. Kept here only to check that
    /// the single walk finds the same directories, sizes and unreadable paths.
    fn scan_project_patterns(
        roots: &[PathBuf],
        dir_names: &[String],
        max_depth: usize,
        issues: &mut IssueLog,
    ) -> Vec<TargetHit> {
        let wanted: HashSet<&str> = dir_names.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let mut hits = Vec::new();
    
        for root in roots {
            let mut iter = WalkDir::new(root)
                .follow_links(false)
                .max_depth(max_depth)
                .into_iter();
    
            while let Some(entry_res) = iter.next() {
                let entry = match entry_res {
                    Ok(entry) => entry,
                    Err(err) => {
                        issues.record_walk(root, &err);
                        continue;
                    }
                };
                if !entry.file_type().is_dir() || entry.depth() == 0 {
                    continue;
                }
                let name = entry.file_name().to_string_lossy();
                if name == ".git" {
                    iter.skip_current_dir();
                    continue;
                }
                if wanted.contains(name.as_ref()) {
                    let path = entry.path().to_path_buf();
                    // Do not search inside a matched artifact directory for nested matches.
                    iter.skip_current_dir();
                    let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if !seen.insert(canon) {
                        continue;
                    }
                    let (bytes, modified_at) = measure_dir(&path, issues);
                    if bytes > 0 {
                        hits.push(TargetHit {
                            path,
                            bytes,
                            modified_at,
                            source: None,
                            measured_at: None,
                        });
                    }
                }
            }
        }
    
        hits
    }

    /// Review finding 2: one walk per root finds what one walk per target found.
    #[test]
    fn one_walk_finds_what_per_target_walks_found() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("disk-monitor-onewalk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mk = |rel: &str, bytes: usize| {
            let p = root.join(rel);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("f"), vec![1u8; bytes]).unwrap();
        };
        mk("app/node_modules", 5_000);
        mk("app/node_modules/pkg/target", 7_000); // nested: rust target inside node_modules
        mk("app/node_modules/pkg/node_modules", 3_000); // nested match for the same target
        mk("rs/target", 9_000);
        mk("rs/.git/target", 1_000); // never entered
        mk("py/.venv", 2_000);
        mk("py/.venv/lib/__pycache__", 1_000); // nested match for the same target
        mk("deep/a/b/c/d/e/target", 4_000); // beyond depth 4
        mk("locked/x", 10);
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        std::os::unix::fs::symlink(root.join("rs"), root.join("rs-link")).unwrap();

        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let rust = names(&["target"]);
        let node = names(&["node_modules"]);
        let py = names(&[".venv", "__pycache__"]);
        let targets: Vec<(usize, &[String])> = vec![(0, &rust), (1, &node), (2, &py)];
        let roots = vec![root.clone(), root.join("rs")]; // overlapping roots: dedup
        let new = discover_patterns(&roots, &targets, 4, None);
        for (ix, dirs) in [(0usize, &rust), (1, &node), (2, &py)] {
            let mut old_issues = IssueLog::default();
            let mut old = scan_project_patterns(&roots, dirs, 4, &mut old_issues);
            let mut got = new.iter().find(|(i, _)| *i == ix).unwrap().1.hits.all.clone();
            old.sort_by(|a, b| a.path.cmp(&b.path));
            got.sort_by(|a, b| a.path.cmp(&b.path));
            let paths = |h: &[TargetHit]| h.iter().map(|h| (h.path.clone(), h.bytes)).collect::<Vec<_>>();
            assert_eq!(paths(&got), paths(&old), "target {ix}");
            let issues = &new.iter().find(|(i, _)| *i == ix).unwrap().1.issues;
            assert_eq!(issues.count, old_issues.count, "target {ix} issue count");
            let ip = |l: &IssueLog| l.kept.iter().map(|i| i.path.clone()).collect::<Vec<_>>();
            assert_eq!(ip(issues), ip(&old_issues), "target {ix} issue paths");
        }
        // The nested target inside node_modules is found for the rust target.
        let rust_hits = &new.iter().find(|(i, _)| *i == 0).unwrap().1.hits.all;
        assert!(rust_hits.iter().any(|h| h.path.ends_with("node_modules/pkg/target")));
        assert!(!rust_hits.iter().any(|h| h.path.components().any(|c| c.as_os_str() == ".git")));

        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    /// Review finding 9: with a limit, the collector keeps only the largest hits, but the
    /// result is the same as sorting all hits and cutting the list, ties included.
    #[test]
    fn bounded_hits_match_sort_and_truncate() {
        let hit = |n: usize, bytes: u64| TargetHit {
            path: PathBuf::from(format!("/p{n}")),
            bytes,
            modified_at: None,
            source: None,
            measured_at: None,
        };
        // Sizes with many ties, in a scrambled order.
        let sizes: Vec<u64> = (0..200).map(|n| ((n * 7919) % 13) as u64 * 100 + 1).collect();
        let mut all: Vec<TargetHit> = sizes.iter().enumerate().map(|(n, &b)| hit(n, b)).collect();
        let total: u64 = sizes.iter().sum();
        all.sort_by(|a, b| b.bytes.cmp(&a.bytes)); // stable: ties keep discovery order
        for limit in [None, Some(0), Some(1), Some(5), Some(25), Some(500)] {
            let mut c = HitCollector::new(limit);
            for (n, &b) in sizes.iter().enumerate() {
                c.push(hit(n, b));
            }
            let (kept, t, count) = c.finish();
            let want: Vec<_> = all.iter().take(limit.unwrap_or(usize::MAX)).map(|h| &h.path).collect();
            let got: Vec<_> = kept.iter().map(|h| &h.path).collect();
            assert_eq!(got, want, "limit {limit:?}");
            assert_eq!((t, count), (total, sizes.len()), "limit {limit:?}");
        }
    }
}

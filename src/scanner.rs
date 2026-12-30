use crate::config::{AppConfig, WatchKind, WatchTarget, expand_tilde, home_dir};
use chrono::{DateTime, Local};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};
use sysinfo::Disks;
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetHit {
    pub path: PathBuf,
    pub bytes: u64,
    pub modified_at: Option<DateTime<Local>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetReport {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub enabled: bool,
    pub total_bytes: u64,
    pub threshold_bytes: u64,
    pub threshold_gb: f64,
    pub match_count: usize,
    pub top_hits: Vec<TargetHit>,
    pub severity: Severity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSnapshot {
    pub scanned_at: DateTime<Local>,
    pub duration_ms: u128,
    pub disks: Vec<DiskReport>,
    pub targets: Vec<TargetReport>,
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
    let json =
        serde_json::to_string_pretty(snapshot).map_err(|e| format!("serialize snapshot: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("write snapshot: {e}"))
}

pub fn load_latest_snapshot() -> Result<ScanSnapshot, String> {
    let path = latest_snapshot_path();
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("read cached snapshot {}: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("parse cached snapshot: {e}"))
}

/// Run a full read-only scan of mounted disks and enabled watch targets (keeps top 5 hits/target).
pub fn run_scan(config: &AppConfig) -> ScanSnapshot {
    run_scan_with_options(config, ScanOptions::default())
}

/// Run a full read-only scan with configurable hit limits.
pub fn run_scan_with_options(config: &AppConfig, options: ScanOptions) -> ScanSnapshot {
    let start = Instant::now();
    let disks = scan_disks(config);
    let targets = scan_targets_with_options(config, options);
    ScanSnapshot {
        scanned_at: Local::now(),
        duration_ms: start.elapsed().as_millis(),
        disks,
        targets,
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
}

pub fn scan_disks(config: &AppConfig) -> Vec<DiskReport> {
    let disks = Disks::new_with_refreshed_list();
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

        let available = disk.available_space();
        let used = total.saturating_sub(available);
        let used_percent = (used as f64 / total as f64) * 100.0;

        let severity = if used_percent >= config.disk_critical_percent as f64 {
            Severity::Critical
        } else if used_percent >= config.disk_warn_percent as f64 {
            Severity::Warning
        } else {
            Severity::Ok
        };

        reports.push(DiskReport {
            name: disk.name().to_string_lossy().to_string(),
            mount_point: mount,
            file_system: fs_type,
            total_bytes: total,
            available_bytes: available,
            used_bytes: used,
            used_percent,
            severity,
        });
    }

    reports.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.mount_point.cmp(&b.mount_point))
    });
    reports
}

pub fn scan_targets_with_options(config: &AppConfig, options: ScanOptions) -> Vec<TargetReport> {
    let roots: Vec<PathBuf> = config
        .project_roots
        .iter()
        .map(|r| expand_tilde(r))
        .filter(|p| p.is_dir())
        .collect();

    let mut reports: Vec<TargetReport> = config
        .targets
        .iter()
        .map(|target| {
            scan_single_target(
                target,
                &roots,
                config.project_scan_max_depth,
                options.max_hits_per_target,
            )
        })
        .collect();

    reports.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| b.severity.cmp(&a.severity))
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
    });
    reports
}

fn scan_single_target(
    target: &WatchTarget,
    project_roots: &[PathBuf],
    max_depth: usize,
    max_hits: Option<usize>,
) -> TargetReport {
    let threshold_bytes = (target.threshold_gb * BYTES_PER_GIB) as u64;
    if !target.enabled {
        return TargetReport {
            id: target.id.clone(),
            name: target.name.clone(),
            category: target.category.clone(),
            description: target.description.clone(),
            enabled: false,
            total_bytes: 0,
            threshold_bytes,
            threshold_gb: target.threshold_gb,
            match_count: 0,
            top_hits: Vec::new(),
            severity: Severity::Ok,
        };
    }

    let mut hits: Vec<TargetHit> = match &target.kind {
        WatchKind::Paths { paths } => scan_explicit_paths(paths),
        WatchKind::ProjectPattern { dir_names } => {
            scan_project_patterns(project_roots, dir_names, max_depth)
        }
    };

    hits.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    let total_bytes: u64 = hits.iter().map(|h| h.bytes).sum();
    let match_count = hits.len();
    if let Some(limit) = max_hits {
        hits.truncate(limit);
    }

    let severity = if total_bytes >= threshold_bytes.saturating_mul(2) && threshold_bytes > 0 {
        Severity::Critical
    } else if total_bytes >= threshold_bytes && threshold_bytes > 0 {
        Severity::Warning
    } else {
        Severity::Ok
    };

    TargetReport {
        id: target.id.clone(),
        name: target.name.clone(),
        category: target.category.clone(),
        description: target.description.clone(),
        enabled: true,
        total_bytes,
        threshold_bytes,
        threshold_gb: target.threshold_gb,
        match_count,
        top_hits: hits,
        severity,
    }
}

fn scan_explicit_paths(paths: &[String]) -> Vec<TargetHit> {
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for raw in paths {
        let expanded = expand_tilde(raw);
        if !expanded.exists() {
            continue;
        }
        let canon = fs::canonicalize(&expanded).unwrap_or_else(|_| expanded.clone());
        if !seen.insert(canon) {
            continue;
        }
        let (bytes, modified_at) = dir_size_and_mtime(&expanded);
        if bytes > 0 {
            hits.push(TargetHit {
                path: expanded,
                bytes,
                modified_at,
            });
        }
    }
    hits
}

fn scan_project_patterns(
    roots: &[PathBuf],
    dir_names: &[String],
    max_depth: usize,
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
            let Ok(entry) = entry_res else {
                continue;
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
                let (bytes, modified_at) = dir_size_and_mtime(&path);
                if bytes > 0 {
                    hits.push(TargetHit {
                        path,
                        bytes,
                        modified_at,
                    });
                }
            }
        }
    }

    hits
}

/// Recursively sum file sizes and find the newest modification time inside `path`
/// without following symlinks.
pub fn dir_size_and_mtime(path: &Path) -> (u64, Option<DateTime<Local>>) {
    if path.is_file() {
        return match fs::symlink_metadata(path) {
            Ok(m) => (m.len(), m.modified().ok().map(DateTime::<Local>::from)),
            Err(_) => (0, None),
        };
    }
    let mut total: u64 = 0;
    let mut newest: Option<SystemTime> = fs::symlink_metadata(path)
        .ok()
        .and_then(|m| m.modified().ok());

    for entry in WalkDir::new(path).follow_links(false).into_iter().flatten() {
        if entry.file_type().is_file()
            && let Ok(meta) = entry.metadata()
        {
            total = total.saturating_add(meta.len());
            if let Ok(mtime) = meta.modified()
                && newest.is_none_or(|prev| mtime > prev)
            {
                newest = Some(mtime);
            }
        }
    }
    (total, newest.map(DateTime::<Local>::from))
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

        let hits = scan_project_patterns(&[base.clone()], &["target".into()], 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].bytes, 6144);
        assert!(hits[0].modified_at.is_some());

        let _ = fs::remove_dir_all(&base);
    }
}

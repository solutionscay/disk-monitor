//! Demo mode (`disk-monitor --demo`): a fixed, made-up configuration and scan for README
//! screenshots and trying the UI. Nothing here touches the real disks, `config.toml` or
//! `latest.json`. Paths are built under the current home directory so they display as
//! `~/Code/...` and reveal nothing about the machine.

use chrono::{Duration, Local};
use disk_monitor::config::{AppConfig, NoteKind, NoteSubject, home_dir};
use disk_monitor::scanner::{
    BYTES_PER_GIB, DiskReport, ScanIssue, ScanIssueKind, ScanSnapshot, Severity, TargetHit,
    TargetReport,
};
use std::path::PathBuf;

const GB: f64 = BYTES_PER_GIB;

fn home(rel: &str) -> PathBuf {
    home_dir().unwrap_or_else(|| PathBuf::from("/Users/demo")).join(rel)
}

/// The demo configuration: presets, one project root, an archive disk with its watch off,
/// and notes written by a user and by an agent.
pub fn config() -> AppConfig {
    let mut cfg = AppConfig::with_presets(false);
    cfg.project_roots = vec!["~/Code".into()];
    cfg.desktop_notifications = false;
    cfg.run_in_background = false;
    if let Some(t) = cfg.targets.iter_mut().find(|t| t.id == "rust-target") {
        t.threshold_gb = 10.0;
    }
    if let Some(t) = cfg.targets.iter_mut().find(|t| t.id == "xdg-cache") {
        t.enabled = false;
    }
    cfg.disk_settings_mut("/Volumes/Archive").enabled = false;

    let now = Local::now();
    let mut note = |subject: NoteSubject,
                    kind: NoteKind,
                    title: &str,
                    body: &str,
                    author: &str,
                    pinned: bool,
                    days_ago: i64| {
        let id = cfg.add_note(subject, kind, title.into(), body.into(), author.into(), pinned);
        if let Some(n) = cfg.note_mut(&id) {
            n.created_at = now - Duration::days(days_ago);
            n.updated_at = n.created_at;
        }
    };

    note(
        NoteSubject::disk("/Volumes/Archive"),
        NoteKind::Decision,
        "Archive drive is kept full on purpose",
        "Cold storage for finished projects and raw footage.\nNo alerts needed; check it once a quarter.",
        "user",
        true,
        40,
    );
    note(
        NoteSubject::disk("/"),
        NoteKind::Procedure,
        "When the system disk passes 85%",
        "1. Clean Rust target/ folders in idle projects.\n2. Prune dangling Docker images (not volumes).\n3. Empty the Trash.",
        "agent:sc-disk-cleanup",
        true,
        12,
    );
    note(
        NoteSubject::target("rust-target"),
        NoteKind::Procedure,
        "Safe to clean",
        "Run `cargo clean` in projects idle for 30+ days. Everything rebuilds.",
        "agent:sc-disk-cleanup",
        true,
        12,
    );
    note(
        NoteSubject::target("rust-target"),
        NoteKind::History,
        "Cleaned 9 projects, reclaimed 22.4 GB",
        "Kept atlas and harbor-api: active this week.",
        "agent:sc-disk-cleanup",
        false,
        12,
    );
    note(
        NoteSubject::target("containers"),
        NoteKind::Warning,
        "Do not prune volumes",
        "Local Postgres and Redis data for harbor-api live in Docker volumes.\nUse `docker image prune` only.",
        "user",
        true,
        30,
    );
    note(
        NoteSubject::target("ai-models"),
        NoteKind::Decision,
        "Keep the local models",
        "Needed for offline work on flights. Threshold raised to 20 GB.",
        "user",
        false,
        21,
    );
    note(
        NoteSubject::target("xdg-cache"),
        NoteKind::Decision,
        "Watch off: overlaps the other cache targets",
        "",
        "agent:sc-disk-cleanup",
        false,
        12,
    );
    cfg
}

struct FakeTarget {
    id: &'static str,
    hits: &'static [(&'static str, f64, i64)],
    unreadable: &'static [&'static str],
}

const TARGETS: &[FakeTarget] = &[
    FakeTarget {
        id: "rust-target",
        hits: &[
            ("Code/atlas/target", 6.1, 0),
            ("Code/harbor-api/target", 4.4, 2),
            ("Code/ledger-rs/target", 2.3, 38),
            ("Code/tiny-renderer/target", 1.4, 61),
        ],
        unreadable: &[],
    },
    FakeTarget {
        id: "node-modules",
        hits: &[
            ("Code/harbor-web/node_modules", 2.2, 1),
            ("Code/docs-site/node_modules", 1.6, 19),
            ("Code/atlas/ui/node_modules", 1.3, 0),
            ("Code/old-landing/node_modules", 0.7, 210),
        ],
        unreadable: &[],
    },
    FakeTarget {
        id: "containers",
        hits: &[("Library/Containers/com.docker.docker", 31.5, 0)],
        unreadable: &[],
    },
    FakeTarget {
        id: "ai-models",
        hits: &[(".ollama/models", 13.9, 21), (".cache/huggingface", 4.8, 9)],
        unreadable: &[],
    },
    FakeTarget {
        id: "rustup-toolchains",
        hits: &[(".rustup", 4.1, 3)],
        unreadable: &[],
    },
    FakeTarget {
        id: "cargo-cache",
        hits: &[(".cargo/registry", 2.7, 0), (".cargo/git", 0.3, 14)],
        unreadable: &[],
    },
    FakeTarget {
        id: "web-framework-builds",
        hits: &[
            ("Code/harbor-web/.next", 0.6, 1),
            ("Code/docs-site/.svelte-kit", 0.2, 19),
        ],
        unreadable: &[],
    },
    FakeTarget {
        id: "js-pkg-caches",
        hits: &[(".npm", 1.2, 1), ("Library/pnpm/store", 0.9, 4)],
        unreadable: &[],
    },
    FakeTarget {
        id: "python-venvs",
        hits: &[("Code/notebooks/.venv", 0.8, 33)],
        unreadable: &[],
    },
    FakeTarget {
        id: "system-trash",
        hits: &[(".Trash", 1.1, 2)],
        unreadable: &[".Trash/Photos Library.photoslibrary"],
    },
];

/// A made-up scan of the demo configuration. Disk severities follow the config's
/// thresholds and per-disk settings, so toggling a disk's watch in the UI works.
pub fn snapshot(cfg: &AppConfig) -> ScanSnapshot {
    let disks = vec![
        disk(cfg, "/", "Macintosh HD", "apfs", 994.7, 0.874),
        disk(cfg, "/Volumes/Archive", "Archive", "exfat", 3726.0, 0.931),
        disk(cfg, "/Volumes/Studio SSD", "Studio SSD", "apfs", 1863.0, 0.412),
    ];

    let now = Local::now();
    let mut targets: Vec<TargetReport> = cfg
        .targets
        .iter()
        .map(|t| {
            let threshold_bytes = (t.threshold_gb * GB) as u64;
            let fake = TARGETS.iter().find(|f| f.id == t.id);
            let hits: Vec<TargetHit> = fake
                .map(|f| {
                    f.hits
                        .iter()
                        .map(|(rel, gb, days)| TargetHit {
                            path: home(rel),
                            bytes: (gb * GB) as u64,
                            modified_at: Some(now - Duration::days(*days)),
                            source: None,
                            measured_at: None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let unreadable: Vec<ScanIssue> = fake
                .map(|f| {
                    f.unreadable
                        .iter()
                        .map(|rel| ScanIssue {
                            path: home(rel),
                            kind: ScanIssueKind::PermissionDenied,
                            message: "Operation not permitted (os error 1)".into(),
                            hint: disk_monitor::scanner::permission_hint(
                                &home(rel),
                                ScanIssueKind::PermissionDenied,
                                true,
                            ),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let total: u64 = if t.enabled {
                hits.iter().map(|h| h.bytes).sum()
            } else {
                0
            };
            let severity = if !t.enabled || threshold_bytes == 0 {
                Severity::Ok
            } else if total >= threshold_bytes * 2 {
                Severity::Critical
            } else if total >= threshold_bytes {
                Severity::Warning
            } else {
                Severity::Ok
            };
            TargetReport {
                id: t.id.clone(),
                name: t.name.clone(),
                category: t.category.clone(),
                description: t.description.clone(),
                enabled: t.enabled,
                total_bytes: total,
                threshold_bytes,
                threshold_gb: t.threshold_gb,
                match_count: if t.enabled { hits.len() } else { 0 },
                top_hits: if t.enabled { hits } else { Vec::new() },
                severity,
                unreadable_count: if t.enabled { unreadable.len() } else { 0 },
                unreadable: if t.enabled { unreadable } else { Vec::new() },
            }
        })
        .collect();
    targets.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| b.severity.cmp(&a.severity))
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
    });

    ScanSnapshot {
        scanned_at: now,
        duration_ms: 412,
        disks,
        targets,
        root_issues: Vec::new(),
    }
}

fn disk(
    cfg: &AppConfig,
    mount: &str,
    name: &str,
    fs: &str,
    total_gb: f64,
    used_fraction: f64,
) -> DiskReport {
    let settings = cfg.disk_settings(mount);
    let warn = settings.warn_percent.unwrap_or(cfg.disk_warn_percent);
    let critical = settings.critical_percent.unwrap_or(cfg.disk_critical_percent);
    let total = (total_gb * GB) as u64;
    let used = (total as f64 * used_fraction) as u64;
    let pct = used_fraction * 100.0;
    let severity = if !settings.enabled {
        Severity::Ok
    } else if pct >= critical as f64 {
        Severity::Critical
    } else if pct >= warn as f64 {
        Severity::Warning
    } else {
        Severity::Ok
    };
    DiskReport {
        name: name.into(),
        mount_point: mount.into(),
        file_system: fs.into(),
        total_bytes: total,
        available_bytes: total - used,
        used_bytes: used,
        used_percent: pct,
        severity,
        watched: settings.enabled,
        warn_percent: Some(warn),
        critical_percent: Some(critical),
    }
}

//! Demo mode (`disk-monitor --demo`): a fixed, made-up configuration and scan for README
//! screenshots and trying the UI. Nothing here touches the real disks, `config.toml` or
//! `latest.json`. Paths are built under the current home directory so they display as
//! `~/Code/...` and reveal nothing about the machine.

use chrono::{Duration, Local};
use disk_monitor::config::{AppConfig, NoteKind, NoteSubject, home_dir};
use disk_monitor::scanner::{
    self, BYTES_PER_GIB, DiskReport, ScanIssue, ScanIssueKind, ScanSnapshot, TargetHit,
    TargetMeasurement, TargetReport,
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
    // Made-up limits, so the screenshots show alerts. Real configs start with none.
    cfg.disk_warn_percent = Some(80);
    cfg.disk_critical_percent = Some(90);
    for t in &mut cfg.targets {
        t.threshold_gb = Some(match t.id.as_str() {
            "rust-target" => 10.0,
            "ai-models" => 20.0,
            "containers" | "xdg-cache" => 15.0,
            "cargo-cache" | "rustup-toolchains" => 5.0,
            "web-framework-builds" | "python-venvs" | "system-trash" => 2.0,
            _ => 3.0,
        });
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
    // A long history, as agents leave one `history` note after each cleanup.
    let rust_history: &[(&str, &str, i64)] = &[
        ("Cleaned 4 projects, reclaimed 8.1 GB", "ledger-rs, tiny-renderer, old-cli, wasm-demo. Kept atlas.", 2),
        ("Cleaned 9 projects, reclaimed 22.4 GB", "Kept atlas and harbor-api: active this week.", 12),
        ("Cleaned 3 projects, reclaimed 5.6 GB", "Only idle projects; atlas was mid-build.", 19),
        ("Cleaned 6 projects, reclaimed 14.0 GB", "", 27),
        ("Skipped: all projects active", "Release week. Asked again after the release.", 33),
        ("Cleaned 5 projects, reclaimed 11.2 GB", "", 41),
        ("Cleaned 7 projects, reclaimed 17.9 GB", "harbor-api rebuilt in 4 min afterwards.", 52),
        ("Cleaned 2 projects, reclaimed 3.3 GB", "", 60),
        ("Cleaned 8 projects, reclaimed 19.5 GB", "First run with the 30-day idle rule.", 71),
        ("Cleaned 4 projects, reclaimed 9.0 GB", "", 83),
        ("Cleaned 6 projects, reclaimed 12.7 GB", "", 96),
        ("Cleaned 3 projects, reclaimed 6.4 GB", "", 110),
        ("Cleaned 5 projects, reclaimed 10.8 GB", "", 124),
        ("Cleaned all target/ folders, reclaimed 31.2 GB", "Before the OS upgrade. Everything rebuilt.", 140),
    ];
    // A year of weekly runs before that, so the Notes page pages its history.
    let older: Vec<(String, i64)> = (0..40)
        .map(|i| {
            let projects = 2 + (i * 7) % 6;
            let gb = 3.0 + ((i * 13) % 17) as f64 * 1.1;
            (format!("Cleaned {projects} projects, reclaimed {gb:.1} GB"), 147 + i * 7)
        })
        .collect();
    for (title, days) in &older {
        note(
            NoteSubject::target("rust-target"),
            NoteKind::History,
            title,
            "",
            "agent:sc-disk-cleanup",
            false,
            *days,
        );
    }
    for (title, body, days) in rust_history {
        note(
            NoteSubject::target("rust-target"),
            NoteKind::History,
            title,
            body,
            "agent:sc-disk-cleanup",
            false,
            *days,
        );
    }
    let system_history: &[(&str, &str, &str, i64)] = &[
        ("Disk back to 71% after cleanup", "Rust targets, dangling images, Trash.", "agent:sc-disk-cleanup", 2),
        ("Disk back to 74% after cleanup", "", "agent:sc-disk-cleanup", 12),
        ("Moved 120 GB of footage to Archive", "Done by hand.", "user", 26),
        ("Disk back to 69% after cleanup", "", "agent:sc-disk-cleanup", 41),
        ("Emptied Trash, 14 GB", "", "user", 58),
        ("Disk back to 72% after cleanup", "", "agent:sc-disk-cleanup", 71),
        ("Removed old Xcode simulators, 38 GB", "", "user", 102),
    ];
    for (title, body, author, days) in system_history {
        note(NoteSubject::disk("/"), NoteKind::History, title, body, author, false, *days);
    }
    for (title, days) in [
        ("Pruned dangling images, 6.2 GB", 2),
        ("Pruned dangling images, 4.8 GB", 12),
        ("Pruned dangling images, 9.1 GB", 41),
        ("Pruned dangling images, 3.0 GB", 71),
    ] {
        note(
            NoteSubject::target("containers"),
            NoteKind::History,
            title,
            "Volumes left alone.",
            "agent:sc-disk-cleanup",
            false,
            days,
        );
    }
    note(
        NoteSubject::target("node-modules"),
        NoteKind::Info,
        "old-landing is kept for reference",
        "Its node_modules can go; the source stays.",
        "user",
        false,
        44,
    );
    for (title, days) in [
        ("Removed node_modules in 3 idle projects, 2.9 GB", 12),
        ("Removed node_modules in 2 idle projects, 1.7 GB", 52),
    ] {
        note(
            NoteSubject::target("node-modules"),
            NoteKind::History,
            title,
            "",
            "agent:sc-disk-cleanup",
            false,
            days,
        );
    }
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

/// A made-up scan of the demo configuration. Demo mode supplies only the measurements;
/// the reports, severities and order come from the scanner's shared code, so toggling a
/// disk's watch or a threshold in the UI behaves as in a live scan.
pub fn snapshot(cfg: &AppConfig) -> ScanSnapshot {
    let mut disks = vec![
        disk(cfg, "/", "Macintosh HD", "apfs", 994.7, 0.874),
        disk(cfg, "/Volumes/Archive", "Archive", "exfat", 3726.0, 0.931),
        disk(cfg, "/Volumes/Studio SSD", "Studio SSD", "apfs", 1863.0, 0.412),
    ];
    scanner::sort_disks(&mut disks);

    let now = Local::now();
    let mut targets: Vec<TargetReport> = cfg
        .targets
        .iter()
        .map(|t| {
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
                            hint: scanner::permission_hint(
                                &home(rel),
                                ScanIssueKind::PermissionDenied,
                                true,
                            ),
                        })
                        .collect()
                })
                .unwrap_or_default();
            scanner::target_report(
                t,
                TargetMeasurement {
                    total_bytes: hits.iter().map(|h| h.bytes).sum(),
                    match_count: hits.len(),
                    hits,
                    unreadable_count: unreadable.len(),
                    unreadable,
                },
            )
        })
        .collect();
    scanner::sort_targets(&mut targets);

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
    let total = (total_gb * GB) as u64;
    let used = (total as f64 * used_fraction) as u64;
    scanner::disk_report(name.into(), mount.into(), fs.into(), total, total - used, cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review finding 13: demo reports come from the scanner's shared code, so a demo
    /// snapshot reclassified after threshold edits equals a fresh demo snapshot.
    #[test]
    fn demo_and_reclassify_agree() {
        let mut cfg = config();
        let mut snap = snapshot(&cfg);
        cfg.disk_warn_percent = Some(40);
        cfg.disk_critical_percent = Some(88);
        for t in &mut cfg.targets {
            t.threshold_gb = t.threshold_gb.map(|gb| (gb / 3.0).max(0.1));
        }
        assert!(scanner::reclassify(&mut snap, &cfg));
        let fresh = snapshot(&cfg);
        let key = |s: &ScanSnapshot| {
            (
                s.disks.iter().map(|d| (d.mount_point.clone(), d.severity)).collect::<Vec<_>>(),
                s.targets
                    .iter()
                    .map(|t| (t.id.clone(), t.enabled, t.severity, t.total_bytes))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(key(&snap), key(&fresh));
        // The new thresholds changed something, so the test means something.
        assert_ne!(key(&snap), key(&snapshot(&config())));
    }
}


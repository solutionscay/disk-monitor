use chrono::{DateTime, Local};
use disk_monitor::config::{
    AppConfig, ConfigUpdateError, Note, NoteKind, NoteSubject, WatchKind, WatchTarget, config_path,
    default_watch_targets, detect_default_project_roots, lock_config_file, normalize_mount, notes_label, notes_path,
    update_config_at,
};
use disk_monitor::scanner::{
    ScanIssue, ScanIssueKind, ScanOptions, ScanSnapshot, Severity, display_path, format_bytes,
    latest_snapshot_path,
    load_latest_snapshot, run_scan_with_options, save_latest_snapshot,
};
use serde::Serialize;
use std::env;
use std::fs;
use std::process;

#[derive(Serialize)]
struct CliReport<'a> {
    source: &'static str,
    configured: bool,
    scanned_at: DateTime<Local>,
    duration_ms: u128,
    config_path: String,
    project_roots: Vec<String>,
    summary: CliSummary,
    disks: Vec<CliDisk<'a>>,
    targets: Vec<CliTarget<'a>>,
    /// Project roots that are missing or cannot be read.
    root_issues: Vec<CliIssue>,
}

#[derive(Serialize)]
struct CliIssue {
    path: String,
    display_path: String,
    kind: ScanIssueKind,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

impl From<&ScanIssue> for CliIssue {
    fn from(i: &ScanIssue) -> Self {
        Self {
            path: i.path.display().to_string(),
            display_path: display_path(&i.path),
            kind: i.kind,
            message: i.message.clone(),
            hint: i.hint.clone(),
        }
    }
}

#[derive(Serialize)]
struct CliSummary {
    total_watched_bytes: u64,
    total_watched_human: String,
    active_alert_count: usize,
    worst_severity: Severity,
    over_threshold_target_ids: Vec<String>,
    /// Paths that could not be read (targets and project roots). Sizes under them are missing.
    unreadable_count: usize,
    /// Distinct actions that would let the scanner read those paths.
    permission_hints: Vec<String>,
}

#[derive(Serialize)]
struct CliDisk<'a> {
    name: String,
    mount_point: String,
    file_system: String,
    total_bytes: u64,
    total_human: String,
    used_bytes: u64,
    used_human: String,
    available_bytes: u64,
    available_human: String,
    used_percent: f64,
    severity: Severity,
    /// False when this disk's watch is off; it never alerts.
    watched: bool,
    warn_percent: Option<u8>,
    critical_percent: Option<u8>,
    /// True when neither percentage is set: the disk never alerts.
    no_limit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<Vec<NoteOut<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<HistorySummary<'a>>,
}

/// A note as the JSON output gives it: the stored fields and the derived `standing`.
#[derive(Serialize)]
struct NoteOut<'a> {
    #[serde(flatten)]
    note: &'a Note,
    /// Pinned, or any kind but history: it stays true until someone changes it.
    standing: bool,
}

impl<'a> From<&'a Note> for NoteOut<'a> {
    fn from(note: &'a Note) -> Self {
        NoteOut {
            note,
            standing: note.is_standing(),
        }
    }
}

fn notes_out<'a>(notes: impl IntoIterator<Item = &'a Note>) -> Vec<NoteOut<'a>> {
    notes.into_iter().map(NoteOut::from).collect()
}

/// How many history notes a disk or target has, and the newest one.
#[derive(Serialize)]
struct HistorySummary<'a> {
    count: usize,
    latest: Option<NoteOut<'a>>,
}

/// A history summary for one disk or target, in lists that mix them.
#[derive(Serialize)]
struct SubjectHistory<'a> {
    #[serde(flatten)]
    subject: &'a NoteSubject,
    count: usize,
    latest: NoteOut<'a>,
}

/// What `scan`, `latest`, `targets` and `config disk list` embed: `--notes standing`
/// (default), `all` or `none`.
#[derive(Clone, Copy, PartialEq)]
enum NotesEmbed {
    Standing,
    All,
    None,
}

fn parse_notes_embed(args: &[String]) -> NotesEmbed {
    match parse_string_flag(args, "--notes").as_deref() {
        None | Some("standing") => NotesEmbed::Standing,
        Some("all") => NotesEmbed::All,
        Some("none") => NotesEmbed::None,
        Some(other) => die(&format!("Unknown --notes value: {other} (expected standing, all, none)")),
    }
}

/// The notes and history summary embedded for one disk or target.
fn embed_notes<'a>(
    config: &'a AppConfig,
    subject: &NoteSubject,
    mode: NotesEmbed,
) -> (Option<Vec<NoteOut<'a>>>, Option<HistorySummary<'a>>) {
    if mode == NotesEmbed::None {
        return (None, None);
    }
    let history = config.history_for(subject);
    let notes = if mode == NotesEmbed::All {
        config.notes_for(subject)
    } else {
        config.standing_notes_for(subject)
    };
    (
        Some(notes_out(notes)),
        Some(HistorySummary {
            count: history.len(),
            latest: history.first().map(|n| NoteOut::from(*n)),
        }),
    )
}

/// One summary per disk or target with history among `notes`, newest first.
fn history_summaries<'a>(notes: &[&'a Note]) -> Vec<SubjectHistory<'a>> {
    let mut out: Vec<SubjectHistory<'a>> = Vec::new();
    for n in notes.iter().filter(|n| !n.is_standing()) {
        match out.iter_mut().find(|h| h.subject == &n.subject) {
            Some(h) => {
                h.count += 1;
                if n.created_at > h.latest.note.created_at {
                    h.latest = NoteOut::from(*n);
                }
            }
            None => out.push(SubjectHistory {
                subject: &n.subject,
                count: 1,
                latest: NoteOut::from(*n),
            }),
        }
    }
    out.sort_by(|a, b| b.latest.note.created_at.cmp(&a.latest.note.created_at));
    out
}

#[derive(Serialize)]
struct CliTarget<'a> {
    id: String,
    name: String,
    category: String,
    description: String,
    enabled: bool,
    total_bytes: u64,
    total_human: String,
    threshold_gb: Option<f64>,
    threshold_bytes: Option<u64>,
    /// True when the user set no limit: the target never alerts.
    no_limit: bool,
    severity: Severity,
    match_count: usize,
    hits: Vec<CliHit>,
    unreadable_count: usize,
    unreadable: Vec<CliIssue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<Vec<NoteOut<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<HistorySummary<'a>>,
}

#[derive(Serialize)]
struct CliHit {
    path: String,
    display_path: String,
    bytes: u64,
    human: String,
    modified_at: Option<DateTime<Local>>,
    age_days: Option<i64>,
    /// Set when the size comes from another tool, for example "docker system df".
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    measured_at: Option<DateTime<Local>>,
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.first().is_some_and(|a| a == "-h" || a == "--help") {
        if args.is_empty() {
            // Default command is `scan`.
        } else {
            print_help();
            return;
        }
    }

    let subcmd = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("scan");

    let json = has_flag(&args, "--json") || has_flag(&args, "-j");

    match subcmd {
        "scan" | "latest" => {
            let alerts_only = has_flag(&args, "--alerts-only");
            let include_disabled = has_flag(&args, "--all");
            let limit = parse_usize_flag(&args, "--limit");
            let configured = AppConfig::is_configured();
            let config = AppConfig::load();
            // The Docker size comes from a cache that the app keeps fresh. This flag measures
            // it now instead; that can take many seconds.
            if subcmd == "scan" && has_flag(&args, "--docker-refresh") {
                disk_monitor::docker::refresh_now();
            }
            let (source, snapshot) = snapshot_for(subcmd == "latest", &config, limit);
            if json {
                let embed = parse_notes_embed(&args);
                emit_snapshot_json(source, configured, &snapshot, &config, alerts_only, include_disabled, embed);
            } else {
                print_text_report(source, configured, &snapshot, &config, alerts_only, include_disabled);
            }
        }
        "targets" => {
            let configured = AppConfig::is_configured();
            let config = AppConfig::load();
            if json {
                let mut payload = serde_json::json!({
                    "configured": configured,
                    "config_path": config_path().display().to_string(),
                    "latest_snapshot_path": latest_snapshot_path().display().to_string(),
                    "disk_warn_percent": config.disk_warn_percent,
                    "disk_critical_percent": config.disk_critical_percent,
                    "project_roots": config.project_roots,
                    "targets": targets_json(&config.targets),
                    "disks": config.disks,
                });
                let all: Vec<&Note> = config.notes.iter().collect();
                match parse_notes_embed(&args) {
                    NotesEmbed::None => {}
                    embed => {
                        let notes: Vec<&Note> = if embed == NotesEmbed::All {
                            all.clone()
                        } else {
                            all.iter().copied().filter(|n| n.is_standing()).collect()
                        };
                        payload["notes"] = serde_json::json!(notes_out(notes));
                        payload["history"] = serde_json::json!(history_summaries(&all));
                    }
                }
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                println!(
                    "Config: {} ({})",
                    display_path(&config_path()),
                    if configured {
                        "configured"
                    } else {
                        "unconfigured"
                    }
                );
                println!("Project roots: {}", config.project_roots.join(", "));
                println!(
                    "Disk thresholds: {}\n",
                    disk_limit_text(config.disk_warn_percent, config.disk_critical_percent)
                );
                if config.targets.is_empty() {
                    println!("(no watch targets configured; run `disk-monitor-cli config status`)");
                }
                for t in &config.targets {
                    let status = if t.enabled { "ON " } else { "OFF" };
                    println!(
                        "[{status}] {:<24} {:<16} {:<12}  {}",
                        t.name, t.category, limit_text(t.threshold_gb), t.description
                    );
                }
            }
        }
        "config" => {
            let rest = &args[1..];
            handle_config_cmd(rest, json);
        }
        "notes" => handle_notes_cmd(&args[1..], json),
        other => {
            eprintln!("Unknown subcommand: {other}");
            print_help();
            process::exit(2);
        }
    }
}

fn handle_config_cmd(args: &[String], json: bool) {
    if args.is_empty() || args.first().is_some_and(|a| a == "-h" || a == "--help") {
        print_config_help();
        return;
    }

    match args[0].as_str() {
        "status" => {
            let existing = AppConfig::load_existing();
            let configured = existing.is_some();
            let suggested_roots = detect_default_project_roots();
            let presets = default_watch_targets();
            let needs = needs_limit(&existing.clone().unwrap_or_default());
            if json {
                let payload = serde_json::json!({
                    "configured": configured,
                    "config_path": config_path().display().to_string(),
                    "config": existing.as_ref().map(config_json),
                    "needs_limit": needs,
                    "suggested_project_roots": suggested_roots,
                    "preset_targets": targets_json(&presets),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                println!("Config file: {}", display_path(&config_path()));
                println!(
                    "Status: {}",
                    if configured {
                        "configured"
                    } else {
                        "unconfigured (no config.toml yet)"
                    }
                );
                if let Some(cfg) = &existing {
                    println!(
                        "Disk thresholds: {} | scan every {}m | cooldown {}m",
                        disk_limit_text(cfg.disk_warn_percent, cfg.disk_critical_percent),
                        cfg.scan_interval_minutes,
                        cfg.alert_cooldown_minutes
                    );
                    println!("Project roots: {}", cfg.project_roots.join(", "));
                    println!(
                        "Targets: {} configured ({} enabled)",
                        cfg.targets.len(),
                        cfg.targets.iter().filter(|t| t.enabled).count()
                    );
                } else {
                    println!(
                        "Suggested project roots: {}",
                        if suggested_roots.is_empty() {
                            "(none detected)".to_string()
                        } else {
                            suggested_roots.join(", ")
                        }
                    );
                    println!("Available preset targets: {}", presets.len());
                }
                print_needs_limit(&needs);
            }
        }
        "show" => {
            let existing = AppConfig::load_existing();
            if json {
                let payload = serde_json::json!({
                    "configured": existing.is_some(),
                    "config_path": config_path().display().to_string(),
                    "config": existing.as_ref().map(config_json),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else if let Some(cfg) = existing {
                println!("{}", toml::to_string_pretty(&cfg).unwrap());
            } else {
                println!(
                    "Unconfigured: {} does not exist yet.",
                    display_path(&config_path())
                );
            }
        }
        "init" => {
            let use_presets = has_flag(args, "--presets");
            let detect_roots = has_flag(args, "--detect-roots");
            let force = has_flag(args, "--force");

            let cfg = if use_presets {
                AppConfig::with_presets(detect_roots)
            } else {
                let mut c = AppConfig::default();
                if detect_roots {
                    c.project_roots = detect_default_project_roots();
                }
                c
            };

            {
                // Replace the file as a whole; it may not parse, so do not load it.
                let _lock = lock_config_file(&config_path());
                if AppConfig::is_configured() && !force {
                    die("Config already exists. Pass --force to overwrite or use `config set` / `config target` / `config root`.");
                }
                save_or_die(&cfg);
            }
            emit_config_result("initialized", &cfg, json);
        }
        "reset" => {
            let path = config_path();
            {
                let _lock = lock_config_file(&path);
                for file in [path.clone(), notes_path(&path)] {
                    if file.exists()
                        && let Err(e) = fs::remove_file(&file)
                    {
                        die(&format!("Failed to remove {}: {e}", file.display()));
                    }
                }
            }
            if json {
                let payload = serde_json::json!({
                    "action": "reset",
                    "configured": false,
                    "config_path": path.display().to_string(),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                println!("Removed {} (now unconfigured).", display_path(&path));
            }
        }
        "set" => {
            let (cfg, ()) = update_or_die(|cfg| {
                let mut changed = false;

                for (flag, limit) in [
                    ("--disk-warn", &mut cfg.disk_warn_percent),
                    ("--disk-critical", &mut cfg.disk_critical_percent),
                ] {
                    match parse_string_flag(args, flag).as_deref() {
                        None => continue,
                        Some("none") => *limit = None,
                        Some(_) => *limit = parse_u8_pct(args, flag),
                    }
                    changed = true;
                }
                if let (Some(w), Some(c)) = (cfg.disk_warn_percent, cfg.disk_critical_percent)
                    && w >= c
                {
                    die("--disk-warn must be less than --disk-critical");
                }
                if let Some(v) = parse_u64_flag(args, "--scan-interval") {
                    if v == 0 {
                        die("--scan-interval must be >= 1 minute");
                    }
                    cfg.scan_interval_minutes = v;
                    changed = true;
                }
                if let Some(v) = parse_u64_flag(args, "--alert-cooldown") {
                    if v == 0 {
                        die("--alert-cooldown must be >= 1 minute");
                    }
                    cfg.alert_cooldown_minutes = v;
                    changed = true;
                }
                if let Some(v) = parse_bool_flag(args, "--notifications") {
                    cfg.desktop_notifications = v;
                    changed = true;
                }
                if let Some(v) = parse_bool_flag(args, "--target-notifications") {
                    cfg.target_notifications = v;
                    changed = true;
                }
                if let Some(v) = parse_bool_flag(args, "--background") {
                    cfg.run_in_background = v;
                    changed = true;
                }
                if let Some(v) = parse_usize_flag(args, "--max-depth") {
                    if !(1..=20).contains(&v) {
                        die("--max-depth must be between 1 and 20");
                    }
                    cfg.project_scan_max_depth = v;
                    changed = true;
                }

                if !changed {
                    die("No settings provided to `config set`. See `disk-monitor-cli config --help`.");
                }

            });
            emit_config_result("updated", &cfg, json);
        }
        "root" => handle_root_cmd(&args[1..], json),
        "target" => handle_target_cmd(&args[1..], json),
        "disk" => handle_disk_cmd(&args[1..], json),
        other => {
            eprintln!("Unknown config subcommand: {other}");
            print_config_help();
            process::exit(2);
        }
    }
}

fn handle_root_cmd(args: &[String], json: bool) {
    let action = args.first().map(String::as_str).unwrap_or("list");
    match action {
        "list" => {
            let cfg = load_or_die();
            if json {
                let payload = serde_json::json!({
                    "configured": AppConfig::is_configured(),
                    "project_roots": cfg.project_roots,
                    "suggested_project_roots": detect_default_project_roots(),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else if cfg.project_roots.is_empty() {
                println!("(no project roots configured)");
            } else {
                for r in &cfg.project_roots {
                    println!("{r}");
                }
            }
        }
        "add" => {
            let path = positional_arg(args, 1)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli config root add <path>"));
            let (cfg, ()) = update_or_die(|cfg| {
                if !cfg.project_roots.contains(&path) {
                    cfg.project_roots.push(path);
                }
            });
            emit_config_result("root_added", &cfg, json);
        }
        "remove" => {
            let path = positional_arg(args, 1)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli config root remove <path>"));
            let (cfg, ()) = update_or_die(|cfg| {
                let before = cfg.project_roots.len();
                cfg.project_roots.retain(|r| r != &path);
                if cfg.project_roots.len() == before {
                    die(&format!("Project root not found: {path}"));
                }
            });
            emit_config_result("root_removed", &cfg, json);
        }
        other => die(&format!(
            "Unknown `config root` subcommand: {other} (expected list, add, remove)"
        )),
    }
}

fn handle_target_cmd(args: &[String], json: bool) {
    let action = args.first().map(String::as_str).unwrap_or("list");
    match action {
        "list" => {
            let show_presets = has_flag(args, "--presets");
            let targets = if show_presets {
                default_watch_targets()
            } else {
                load_or_die().targets
            };
            if json {
                let payload = serde_json::json!({
                    "presets": show_presets,
                    "targets": targets_json(&targets),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else if targets.is_empty() {
                println!("(no targets configured; pass --presets to list built-in presets)");
            } else {
                for t in &targets {
                    let status = if t.enabled { "ON " } else { "OFF" };
                    println!(
                        "[{status}] {:<22} {:<24} {:<12}  {}",
                        t.id, t.name, limit_text(t.threshold_gb), t.description
                    );
                }
            }
        }
        "add-preset" => {
            let id = positional_arg(args, 1)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli config target add-preset <id|all>"));
            let presets = default_watch_targets();
            let (cfg, ()) = update_or_die(|cfg| {
                if id == "all" {
                    for preset in presets {
                        if !cfg.targets.iter().any(|t| t.id == preset.id) {
                            cfg.targets.push(preset);
                        }
                    }
                } else {
                    let preset = presets
                        .into_iter()
                        .find(|t| t.id == id)
                        .unwrap_or_else(|| die(&format!("Unknown preset target id: {id}")));
                    if let Some(existing) = cfg.targets.iter_mut().find(|t| t.id == preset.id) {
                        *existing = WatchTarget {
                            threshold_gb: existing.threshold_gb,
                            ..preset
                        };
                    } else {
                        cfg.targets.push(preset);
                    }
                }
            });
            emit_config_result("preset_added", &cfg, json);
        }
        "add" => {
            let id = parse_string_flag(args, "--id")
                .unwrap_or_else(|| die("--id is required for `config target add`"));
            let name = parse_string_flag(args, "--name")
                .unwrap_or_else(|| die("--name is required for `config target add`"));
            let threshold_gb = parse_string_flag(args, "--threshold-gb").map(|raw| {
                parse_gb(&raw).unwrap_or_else(|| die("--threshold-gb must be > 0"))
            });
            let paths = parse_multi_string_flag(args, "--path");
            let patterns = parse_multi_string_flag(args, "--pattern");
            if paths.is_empty() && patterns.is_empty() {
                die("Provide at least one --path <dir> or --pattern <dir_name>");
            }
            if !paths.is_empty() && !patterns.is_empty() {
                die("Use either --path or --pattern, not both");
            }

            let (default_cat, default_desc, kind) = if !paths.is_empty() {
                (
                    "Custom Path".to_string(),
                    paths.join(", "),
                    WatchKind::Paths { paths },
                )
            } else {
                (
                    "Custom Pattern".to_string(),
                    format!("Matches {} under project roots", patterns.join(", ")),
                    WatchKind::ProjectPattern {
                        dir_names: patterns,
                    },
                )
            };

            let category = parse_string_flag(args, "--category").unwrap_or(default_cat);
            let description = parse_string_flag(args, "--description").unwrap_or(default_desc);
            let enabled = !has_flag(args, "--disabled");

            let target = WatchTarget {
                id: id.clone(),
                name,
                category,
                description,
                enabled,
                threshold_gb,
                builtin: false,
                kind,
            };

            let (cfg, ()) = update_or_die(|cfg| {
                if let Some(existing) = cfg.targets.iter_mut().find(|t| t.id == id) {
                    // Redefining a target keeps its limit unless a new one is given.
                    let threshold_gb = target.threshold_gb.or(existing.threshold_gb);
                    *existing = WatchTarget { threshold_gb, ..target };
                } else {
                    cfg.targets.push(target);
                }
            });
            emit_config_result("target_added", &cfg, json);
        }
        "enable" | "disable" => {
            let enable = action == "enable";
            let id = positional_arg(args, 1)
                .unwrap_or_else(|| die(&format!("Usage: disk-monitor-cli config target {action} <id>")));
            let (cfg, ()) = update_or_die(|cfg| {
                let target = cfg
                    .targets
                    .iter_mut()
                    .find(|t| t.id == id)
                    .unwrap_or_else(|| die(&format!("Target not found: {id}")));
                target.enabled = enable;
            });
            emit_config_result(if enable { "target_enabled" } else { "target_disabled" }, &cfg, json);
        }
        "threshold" => {
            let id = positional_arg(args, 1)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli config target threshold <id> <gb|none>"));
            let gb_str = positional_arg(args, 2)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli config target threshold <id> <gb|none>"));
            let gb = match gb_str.as_str() {
                "none" => None,
                raw => Some(parse_gb(raw).unwrap_or_else(|| {
                    die(&format!("Threshold must be a number of GB above 0, or `none`: {raw}"))
                })),
            };
            let (cfg, ()) = update_or_die(|cfg| {
                let target = cfg
                    .targets
                    .iter_mut()
                    .find(|t| t.id == id)
                    .unwrap_or_else(|| die(&format!("Target not found: {id}")));
                target.threshold_gb = gb;
            });
            emit_config_result("target_threshold_updated", &cfg, json);
        }
        "remove" => {
            let id = positional_arg(args, 1)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli config target remove <id>"));
            let (cfg, ()) = update_or_die(|cfg| {
                let before = cfg.targets.len();
                cfg.targets.retain(|t| t.id != id);
                if cfg.targets.len() == before {
                    die(&format!("Target not found: {id}"));
                }
            });
            emit_config_result("target_removed", &cfg, json);
        }
        other => die(&format!(
            "Unknown `config target` subcommand: {other} (expected list, add-preset, add, enable, disable, threshold, remove)"
        )),
    }
}

fn parse_gb(raw: &str) -> Option<f64> {
    raw.parse().ok().filter(|gb: &f64| *gb > 0.0 && gb.is_finite())
}

fn limit_text(gb: Option<f64>) -> String {
    gb.map_or_else(|| "No limit set".into(), |gb| format!("> {gb:.1} GB"))
}

fn disk_limit_text(warn: Option<u8>, critical: Option<u8>) -> String {
    let pct = |v: Option<u8>| v.map_or_else(|| "not set".into(), |v| format!("{v}%"));
    match (warn, critical) {
        (None, None) => "No limit set".into(),
        _ => format!("warn {} / critical {}", pct(warn), pct(critical)),
    }
}

/// Targets as JSON, each with a `no_limit` flag next to its (possibly null) threshold.
fn targets_json(targets: &[WatchTarget]) -> Vec<serde_json::Value> {
    targets
        .iter()
        .map(|t| {
            let mut v = serde_json::json!(t);
            v["no_limit"] = t.threshold_gb.is_none().into();
            v
        })
        .collect()
}

fn config_json(cfg: &AppConfig) -> serde_json::Value {
    let mut v = serde_json::json!(cfg);
    v["targets"] = targets_json(&cfg.targets).into();
    v
}

/// What the user still has to set before it can alert.
#[derive(Serialize)]
struct NeedsLimit {
    /// The global percentage is unset and at least one watched disk has no override.
    disk_warn_percent: bool,
    disk_critical_percent: bool,
    /// Watched disks that miss a percentage, by mount point.
    disks: Vec<String>,
    /// Enabled targets with no limit, by id.
    targets: Vec<String>,
}

fn needs_limit(cfg: &AppConfig) -> NeedsLimit {
    let disks: Vec<_> = disk_monitor::scanner::scan_disks(cfg)
        .into_iter()
        .filter(|d| d.watched)
        .collect();
    NeedsLimit {
        disk_warn_percent: disks.iter().any(|d| d.warn_percent.is_none()),
        disk_critical_percent: disks.iter().any(|d| d.critical_percent.is_none()),
        disks: disks
            .iter()
            .filter(|d| d.warn_percent.is_none() || d.critical_percent.is_none())
            .map(|d| d.mount_point.clone())
            .collect(),
        targets: cfg
            .targets
            .iter()
            .filter(|t| t.enabled && t.threshold_gb.is_none())
            .map(|t| t.id.clone())
            .collect(),
    }
}

fn print_needs_limit(needs: &NeedsLimit) {
    if needs.disks.is_empty() && needs.targets.is_empty() {
        return;
    }
    println!("\nNeeds a limit (measured and shown, but never alerts):");
    if !needs.disks.is_empty() {
        println!("  disks: {}", needs.disks.join(", "));
        let mut flags = String::new();
        if needs.disk_warn_percent {
            flags.push_str(" --disk-warn <pct>");
        }
        if needs.disk_critical_percent {
            flags.push_str(" --disk-critical <pct>");
        }
        println!("    set: disk-monitor-cli config set{flags}");
    }
    if !needs.targets.is_empty() {
        println!("  targets: {}", needs.targets.join(", "));
        println!("    set: disk-monitor-cli config target threshold <id> <gb>");
    }
}

fn emit_config_result(action: &str, cfg: &AppConfig, json: bool) {
    if json {
        let payload = serde_json::json!({
            "action": action,
            "configured": true,
            "config_path": config_path().display().to_string(),
            "config": config_json(cfg),
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
    } else {
        println!(
            "Saved ({action}) -> {} ({} roots, {} targets)",
            display_path(&config_path()),
            cfg.project_roots.len(),
            cfg.targets.len()
        );
    }
}

/// Load the config for a read-only `config` or `notes` command. A file that does not parse
/// stops the command with its error; a missing file is an empty config.
fn load_or_die() -> AppConfig {
    AppConfig::try_load_existing_from(&config_path())
        .unwrap_or_else(|err| die(&format!("config.toml has an error; fix it first: {err}")))
        .unwrap_or_default()
}

/// Change the config for a `config` or `notes` command: lock, load once, apply `edit`,
/// save, unlock. Returns the saved config and the value of `edit`. Read all command
/// input before this, so the lock is not held while waiting for it.
fn update_or_die<T>(edit: impl FnOnce(&mut AppConfig) -> T) -> (AppConfig, T) {
    match update_config_at(&config_path(), AppConfig::default, edit) {
        Ok(update) => (update.config, update.value),
        Err(ConfigUpdateError::Load(err)) => {
            die(&format!("config.toml has an error; fix it first: {err}"))
        }
        Err(ConfigUpdateError::Save { error, .. }) => {
            die(&format!("Failed to save config: {error}"))
        }
    }
}

fn save_or_die(cfg: &AppConfig) {
    if let Err(err) = cfg.save() {
        die(&format!("Failed to save config: {err}"));
    }
}

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    process::exit(1);
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn positional_arg(args: &[String], index: usize) -> Option<String> {
    let mut pos = 0;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if pos == index {
            return Some(a.clone());
        }
        pos += 1;
        i += 1;
    }
    None
}

fn parse_string_flag(args: &[String], flag: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(rest) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(rest.to_string());
        }
    }
    None
}

fn parse_multi_string_flag(args: &[String], flag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            if let Some(v) = iter.next() {
                for part in v.split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_string());
                    }
                }
            }
        } else if let Some(rest) = arg.strip_prefix(&format!("{flag}=")) {
            for part in rest.split(',') {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
            }
        }
    }
    out
}

fn parse_usize_flag(args: &[String], flag: &str) -> Option<usize> {
    parse_string_flag(args, flag).and_then(|v| v.parse::<usize>().ok())
}

fn parse_u64_flag(args: &[String], flag: &str) -> Option<u64> {
    parse_string_flag(args, flag).and_then(|v| v.parse::<u64>().ok())
}

fn parse_bool_flag(args: &[String], flag: &str) -> Option<bool> {
    parse_string_flag(args, flag).and_then(|v| match v.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    })
}

/// Print the full JSON report, streamed to a buffered stdout.
fn emit_snapshot_json(
    source: &'static str,
    configured: bool,
    snapshot: &ScanSnapshot,
    config: &AppConfig,
    alerts_only: bool,
    include_disabled: bool,
    embed: NotesEmbed,
) {
    let now = Local::now();
    let disks: Vec<CliDisk> = snapshot
        .disks
        .iter()
        .filter(|d| !alerts_only || d.severity != Severity::Ok)
        .map(|d| {
            let (notes, history) = embed_notes(config, &NoteSubject::disk(&d.mount_point), embed);
            CliDisk {
            name: d.name.clone(),
            mount_point: d.mount_point.clone(),
            file_system: d.file_system.clone(),
            total_bytes: d.total_bytes,
            total_human: format_bytes(d.total_bytes),
            used_bytes: d.used_bytes,
            used_human: format_bytes(d.used_bytes),
            available_bytes: d.available_bytes,
            available_human: format_bytes(d.available_bytes),
            used_percent: (d.used_percent * 10.0).round() / 10.0,
            severity: d.severity,
            watched: d.watched,
            warn_percent: d.warn_percent,
            critical_percent: d.critical_percent,
            no_limit: d.warn_percent.is_none() && d.critical_percent.is_none(),
            notes,
            history,
        }})
        .collect();

    let targets: Vec<CliTarget> = snapshot
        .targets
        .iter()
        .filter(|t| include_disabled || t.enabled)
        .filter(|t| !alerts_only || t.severity != Severity::Ok)
        .map(|t| {
            let (notes, history) = embed_notes(config, &NoteSubject::target(&t.id), embed);
            CliTarget {
            id: t.id.clone(),
            name: t.name.clone(),
            category: t.category.clone(),
            description: t.description.clone(),
            enabled: t.enabled,
            total_bytes: t.total_bytes,
            total_human: format_bytes(t.total_bytes),
            threshold_gb: t.threshold_gb,
            threshold_bytes: t.threshold_bytes,
            no_limit: t.threshold_gb.is_none(),
            severity: t.severity,
            match_count: t.match_count,
            hits: t
                .top_hits
                .iter()
                .map(|h| CliHit {
                    path: h.path.display().to_string(),
                    display_path: display_path(&h.path),
                    bytes: h.bytes,
                    human: format_bytes(h.bytes),
                    modified_at: h.modified_at,
                    age_days: h
                        .modified_at
                        .map(|m| now.signed_duration_since(m).num_days().max(0)),
                    source: h.source.clone(),
                    measured_at: h.measured_at,
                })
                .collect(),
            unreadable_count: t.unreadable_count,
            unreadable: t.unreadable.iter().map(CliIssue::from).collect(),
            notes,
            history,
        }})
        .collect();

    let over_threshold_target_ids: Vec<String> = snapshot
        .targets
        .iter()
        .filter(|t| t.enabled && t.severity != Severity::Ok)
        .map(|t| t.id.clone())
        .collect();

    let report = CliReport {
        source,
        configured,
        scanned_at: snapshot.scanned_at,
        duration_ms: snapshot.duration_ms,
        config_path: config_path().display().to_string(),
        project_roots: config.project_roots.clone(),
        summary: CliSummary {
            total_watched_bytes: snapshot.total_watched_bytes(),
            total_watched_human: format_bytes(snapshot.total_watched_bytes()),
            active_alert_count: snapshot.active_alert_count(),
            worst_severity: snapshot.worst_severity(),
            over_threshold_target_ids,
            unreadable_count: snapshot.unreadable_count(),
            permission_hints: snapshot.permission_hints(),
        },
        disks,
        targets,
        root_issues: snapshot.root_issues.iter().map(CliIssue::from).collect(),
    };

    print_json(&report);
}

/// The scan snapshot for `scan` (a fresh scan) or `latest` (the cached snapshot, or a fresh
/// scan if there is none). A fresh scan is saved as the latest snapshot.
fn snapshot_for(
    cached: bool,
    config: &AppConfig,
    limit: Option<usize>,
) -> (&'static str, ScanSnapshot) {
    if cached && let Ok(snap) = load_latest_snapshot() {
        return ("cached_snapshot", snap);
    }
    let snap = run_scan_with_options(
        config,
        ScanOptions {
            max_hits_per_target: limit,
        },
    );
    let _ = save_latest_snapshot(&snap);
    (if cached { "live_scan_fallback" } else { "live_scan" }, snap)
}

/// Write `value` as pretty JSON to a buffered stdout, with a final newline.
fn print_json(value: &impl Serialize) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    if serde_json::to_writer_pretty(&mut out, value).is_ok() {
        let _ = writeln!(out);
    }
    let _ = out.flush();
}

/// How many of a target's largest paths the text report shows.
const TEXT_HITS: usize = 5;

/// The text report. It formats only what it prints: five paths per target, and note
/// counts without copying the notes.
fn print_text_report(
    source: &'static str,
    configured: bool,
    snapshot: &ScanSnapshot,
    config: &AppConfig,
    alerts_only: bool,
    include_disabled: bool,
) {
    let now = Local::now();
    let note_count = |subject: &NoteSubject| {
        let standing = config.notes.iter().filter(|n| &n.subject == subject && n.is_standing()).count();
        let all = config.notes.iter().filter(|n| &n.subject == subject).count();
        (standing, all - standing)
    };
    println!(
        "Disk Monitor ({}) — scanned {} ({} ms) | alerts: {} | watched total: {}{}",
        source,
        snapshot.scanned_at.format("%Y-%m-%d %H:%M:%S"),
        snapshot.duration_ms,
        snapshot.active_alert_count(),
        format_bytes(snapshot.total_watched_bytes()),
        if configured { "" } else { " [UNCONFIGURED]" }
    );

    println!("\nMOUNTED DISKS");
    for d in snapshot.disks.iter().filter(|d| !alerts_only || d.severity != Severity::Ok) {
        let subject = NoteSubject::disk(&d.mount_point);
        println!(
            "  [{:<8}] {:<24} {:>5.1}%  {:>9} used / {:>9} total ({:>9} free)  {}{}",
            if d.watched { sev_str(d.severity) } else { "OFF" },
            d.mount_point,
            (d.used_percent * 10.0).round() / 10.0,
            format_bytes(d.used_bytes),
            format_bytes(d.total_bytes),
            format_bytes(d.available_bytes),
            d.file_system,
            note_suffix(note_count(&subject))
        );
        if d.watched && d.warn_percent.is_none() && d.critical_percent.is_none() {
            println!("      No limit set");
        }
        if !d.watched
            && let Some(reason) = config
                .notes_for(&subject)
                .into_iter()
                .find(|n| n.kind == NoteKind::Decision)
        {
            println!("      watch off: {}", reason.title);
        }
    }

    let targets: Vec<_> = snapshot
        .targets
        .iter()
        .filter(|t| include_disabled || t.enabled)
        .filter(|t| !alerts_only || t.severity != Severity::Ok)
        .collect();
    println!("\nWATCH TARGETS (read-only)");
    if targets.is_empty() {
        println!("  (no watch targets configured; run `disk-monitor-cli config status`)");
    }
    for t in targets {
        if t.total_bytes == 0 && t.severity == Severity::Ok && t.unreadable_count == 0 {
            continue;
        }
        println!(
            "  [{:<8}] {:<24} {:>9}  ({}, {} match{}){}",
            sev_str(t.severity),
            t.name,
            format_bytes(t.total_bytes),
            t.threshold_gb
                .map(|gb| format!("limit {gb:>4.1} GB"))
                .unwrap_or_else(|| "No limit set".into()),
            t.match_count,
            if t.match_count == 1 { "" } else { "es" },
            note_suffix(note_count(&NoteSubject::target(&t.id)))
        );
        for h in t.top_hits.iter().take(TEXT_HITS) {
            if let Some(source) = &h.source {
                let age = h
                    .measured_at
                    .map(disk_monitor::docker::age_text)
                    .unwrap_or_else(|| "unknown".into());
                println!(
                    "      {:>9}  {}  (from {source}, measured {age})",
                    format_bytes(h.bytes),
                    display_path(&h.path)
                );
                continue;
            }
            let age = h
                .modified_at
                .map(|m| format!("{}d ago", now.signed_duration_since(m).num_days().max(0)))
                .unwrap_or_else(|| "unknown".into());
            println!(
                "      {:>9}  ({:<8})  {}",
                format_bytes(h.bytes),
                age,
                display_path(&h.path)
            );
        }
        // A size from another tool (Docker) that is missing or old: say why.
        for i in t.unreadable.iter().filter(|i| i.kind == ScanIssueKind::Other) {
            println!("      ! {}", i.message);
        }
        if t.unreadable.iter().any(|i| i.kind != ScanIssueKind::Other) {
            println!(
                "      ! {} path{} could not be read (not counted), e.g. {}",
                t.unreadable_count,
                if t.unreadable_count == 1 { "" } else { "s" },
                t.unreadable
                    .first()
                    .map(|i| display_path(&i.path))
                    .unwrap_or_else(|| "?".into())
            );
        }
    }

    let unreadable = snapshot.unreadable_count();
    if !snapshot.root_issues.is_empty() || unreadable > 0 {
        println!("\nUNREADABLE PATHS ({unreadable})");
        for i in &snapshot.root_issues {
            println!("  project root {}: {}", display_path(&i.path), i.message);
        }
        for hint in snapshot.permission_hints() {
            println!("  -> {hint}");
        }
    }
}

fn note_suffix((standing, history): (usize, usize)) -> String {
    let label = notes_label(standing, history);
    if label.is_empty() {
        label
    } else {
        format!("  [{label}]")
    }
}

/// `notes list|add|edit|rm`: structured notes on disks and watch targets.
fn handle_notes_cmd(args: &[String], json: bool) {
    if args.first().is_some_and(|a| a == "-h" || a == "--help") {
        print_notes_help();
        return;
    }
    let action = args.first().map(String::as_str).unwrap_or("list");
    match action {
        "list" | "ls" => {
            let cfg = load_or_die();
            list_notes(&cfg, args, json);
        }
        "add" => {
            let kind = parse_kind(
                &parse_string_flag(args, "--kind")
                    .unwrap_or_else(|| die("notes add needs --kind (decision, procedure, warning, history, info)")),
            );
            let title = parse_string_flag(args, "--title")
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| die("notes add needs --title <text>"));
            let body = read_body(args).unwrap_or_default();
            let author = parse_string_flag(args, "--author").unwrap_or_else(|| "cli".into());
            let pinned = has_flag(args, "--pinned");
            let (cfg, id) = update_or_die(|cfg| {
                let subject = parse_subject(args, cfg, true)
                    .unwrap_or_else(|| die("notes add needs --disk <mount> or --target <id>"));
                cfg.add_note(subject, kind, title, body, author, pinned)
            });
            emit_note_result("note_added", cfg.notes.iter().find(|n| n.id == id), json);
        }
        "edit" => {
            let id = positional_arg(args, 1)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli notes edit <id> [--title ...]"));
            let kind = parse_string_flag(args, "--kind").map(|k| parse_kind(&k));
            let title = parse_string_flag(args, "--title");
            let body = read_body(args);
            let author = parse_string_flag(args, "--author");
            let pinned = parse_bool_flag(args, "--pinned");
            if kind.is_none() && title.is_none() && body.is_none() && author.is_none() && pinned.is_none() {
                die("notes edit: nothing to change (use --kind, --title, --body, --body-file, --author, --pinned)");
            }
            let (cfg, ()) = update_or_die(|cfg| {
                let note = cfg
                    .note_mut(&id)
                    .unwrap_or_else(|| die(&format!("Note not found: {id}")));
                if let Some(k) = kind {
                    note.kind = k;
                }
                if let Some(t) = title {
                    note.title = t;
                }
                if let Some(b) = body {
                    note.body = b;
                }
                if let Some(a) = author {
                    note.author = a;
                }
                if let Some(p) = pinned {
                    note.pinned = p;
                }
                note.updated_at = Local::now();
            });
            emit_note_result("note_updated", cfg.notes.iter().find(|n| n.id == id), json);
        }
        "rm" | "remove" => {
            let id = positional_arg(args, 1)
                .unwrap_or_else(|| die("Usage: disk-monitor-cli notes rm <id>"));
            update_or_die(|cfg| {
                if !cfg.remove_note(&id) {
                    die(&format!("Note not found: {id}"));
                }
            });
            if json {
                println!("{}", serde_json::json!({ "action": "note_removed", "id": id }));
            } else {
                println!("Removed note {id}");
            }
        }
        other => die(&format!(
            "Unknown `notes` subcommand: {other} (expected list, add, edit, rm)"
        )),
    }
}

/// `notes list`. By default: the standing notes, and one history summary per disk or
/// target. `--history <N|all>` adds the newest N history entries of each; `--kind` and
/// `--all` list every matching note. `--since`, `--search` and `--author` filter all of it.
fn list_notes(cfg: &AppConfig, args: &[String], json: bool) {
    let subject = parse_subject(args, cfg, false);
    let kind = parse_string_flag(args, "--kind").map(|k| parse_kind(&k));
    let all = has_flag(args, "--all");
    let history_n = match parse_string_flag(args, "--history").as_deref() {
        None => 0,
        Some("all") => usize::MAX,
        Some(n) => n
            .parse::<usize>()
            .unwrap_or_else(|_| die(&format!("--history needs a number or all, not {n}"))),
    };
    let since = parse_string_flag(args, "--since").map(|s| parse_since(&s));
    let search = parse_string_flag(args, "--search").map(|s| s.to_lowercase());
    let author = parse_string_flag(args, "--author").map(|s| s.to_lowercase());

    let mut pool: Vec<&Note> = match &subject {
        Some(s) => cfg.notes_for(s),
        None => cfg.notes.iter().collect(),
    };
    pool.retain(|n| {
        kind.is_none_or(|k| n.kind == k)
            && since.is_none_or(|t| n.updated_at >= t)
            && author.as_ref().is_none_or(|a| n.author.to_lowercase().contains(a))
            && search.as_ref().is_none_or(|q| {
                n.title.to_lowercase().contains(q) || n.body.to_lowercase().contains(q)
            })
    });

    let mut listed: Vec<&Note> = if all || kind.is_some() {
        pool.clone()
    } else {
        pool.iter().copied().filter(|n| n.is_standing()).collect()
    };
    if !all && kind.is_none() && history_n > 0 {
        let mut history: Vec<&Note> = pool.iter().copied().filter(|n| !n.is_standing()).collect();
        history.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let mut per_subject: Vec<(&NoteSubject, usize)> = Vec::new();
        for n in history {
            let seen = match per_subject.iter_mut().find(|(s, _)| *s == &n.subject) {
                Some((_, c)) => c,
                None => {
                    per_subject.push((&n.subject, 0));
                    &mut per_subject.last_mut().unwrap().1
                }
            };
            if *seen < history_n {
                *seen += 1;
                listed.push(n);
            }
        }
    }
    let summaries = history_summaries(&pool);

    if json {
        print_json(&serde_json::json!({
            "notes": notes_out(listed),
            "history": summaries,
        }));
        return;
    }
    if listed.is_empty() && summaries.is_empty() {
        println!("(no notes)");
        return;
    }
    for n in &listed {
        print_note(n);
    }
    if !summaries.is_empty() && !all && kind.is_none() {
        println!("\nHISTORY");
        for h in &summaries {
            let flag = match h.subject {
                NoteSubject::Disk(m) => format!("--disk {m}"),
                NoteSubject::Target(id) => format!("--target {id}"),
            };
            println!(
                "  {}: {} entr{}, newest {} \"{}\"  (notes list {flag} --history 5)",
                h.subject.label(),
                h.count,
                if h.count == 1 { "y" } else { "ies" },
                h.latest.note.created_at.format("%Y-%m-%d"),
                h.latest.note.title,
            );
        }
    }
}

/// `--since 2026-12-01` or `--since 30d` (days back from now).
fn parse_since(raw: &str) -> DateTime<Local> {
    let raw = raw.trim();
    if let Some(days) = raw.strip_suffix('d').and_then(|d| d.parse::<i64>().ok()) {
        return Local::now() - chrono::Duration::days(days);
    }
    chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|d| d.and_local_timezone(Local).earliest())
        .unwrap_or_else(|| die(&format!("--since needs YYYY-MM-DD or <N>d, not {raw}")))
}

/// `--disk <mount>` or `--target <id>`. With `require_known`, the target must exist.
fn parse_subject(args: &[String], cfg: &AppConfig, require_known: bool) -> Option<NoteSubject> {
    let disk = parse_string_flag(args, "--disk");
    let target = parse_string_flag(args, "--target");
    match (disk, target) {
        (Some(_), Some(_)) => die("Use either --disk or --target, not both"),
        (Some(d), None) => Some(NoteSubject::disk(&d)),
        (None, Some(t)) => {
            if require_known && !cfg.targets.iter().any(|x| x.id == t) {
                die(&format!(
                    "Target not found: {t} (see `disk-monitor-cli config target list`)"
                ));
            }
            Some(NoteSubject::target(&t))
        }
        (None, None) => None,
    }
}

fn parse_kind(raw: &str) -> NoteKind {
    NoteKind::parse(raw).unwrap_or_else(|| {
        die(&format!(
            "Unknown note kind: {raw} (expected decision, procedure, warning, history, info)"
        ))
    })
}

/// `--body <text>`, or `--body-file <path>` (`-` reads stdin).
fn read_body(args: &[String]) -> Option<String> {
    if let Some(path) = parse_string_flag(args, "--body-file") {
        let text = if path == "-" {
            let mut buf = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
                .unwrap_or_else(|e| die(&format!("read stdin: {e}")));
            buf
        } else {
            fs::read_to_string(&path).unwrap_or_else(|e| die(&format!("read {path}: {e}")))
        };
        return Some(text.trim_end().to_string());
    }
    parse_string_flag(args, "--body")
}

fn print_note(n: &Note) {
    println!(
        "{}  [{}] {}{}  ({}, {}{})",
        n.id,
        n.kind.as_str(),
        n.title,
        if n.pinned { "  [pinned]" } else { "" },
        n.subject.label(),
        n.updated_at.format("%Y-%m-%d %H:%M"),
        if n.author.is_empty() {
            String::new()
        } else {
            format!(", {}", n.author)
        }
    );
    for line in n.body.lines() {
        println!("    {line}");
    }
}

fn emit_note_result(action: &str, note: Option<&Note>, json: bool) {
    let note = note.unwrap_or_else(|| die("note missing after save"));
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "action": action, "note": NoteOut::from(note) }))
                .unwrap()
        );
    } else {
        println!("Saved ({action}) -> {}", display_path(&config_path()));
        print_note(note);
    }
}

/// `config disk list` / `config disk <mount> [--enable|--disable] [--warn N] [--critical N]`.
fn handle_disk_cmd(args: &[String], json: bool) {
    let first = args.first().map(String::as_str).unwrap_or("list");
    if first == "list" {
        let cfg = load_or_die();
        let disks = disk_monitor::scanner::scan_disks(&cfg);
        if json {
            let rows: Vec<_> = disks
                .iter()
                .map(|d| {
                    let subject = NoteSubject::disk(&d.mount_point);
                    let h = cfg.history_for(&subject);
                    let history = serde_json::json!({
                        "count": h.len(),
                        "latest": h.first().map(|n| NoteOut::from(*n)),
                    });
                    serde_json::json!({
                        "mount_point": d.mount_point,
                        "watched": d.watched,
                        "warn_percent": d.warn_percent,
                        "critical_percent": d.critical_percent,
                        "no_limit": d.warn_percent.is_none() && d.critical_percent.is_none(),
                        "used_percent": (d.used_percent * 10.0).round() / 10.0,
                        "notes": notes_out(cfg.standing_notes_for(&subject)),
                        "history": history,
                    })
                })
                .collect();
            let payload = serde_json::json!({ "disks": rows, "overrides": cfg.disks });
            println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        } else {
            for d in &disks {
                println!(
                    "{:<28} {}  {}  ({:.1}% used){}",
                    d.mount_point,
                    if d.watched { "watched" } else { "OFF    " },
                    disk_limit_text(d.warn_percent, d.critical_percent),
                    d.used_percent,
                    note_suffix({
                        let subject = NoteSubject::disk(&d.mount_point);
                        (cfg.standing_notes_for(&subject).len(), cfg.history_for(&subject).len())
                    })
                );
            }
        }
        return;
    }

    let mount = normalize_mount(first);
    let enable = has_flag(args, "--enable");
    let disable = has_flag(args, "--disable");
    let clear = has_flag(args, "--clear-thresholds");
    let warn = parse_u8_pct(args, "--warn");
    let critical = parse_u8_pct(args, "--critical");
    if enable && disable {
        die("Use either --enable or --disable");
    }
    if !(enable || disable || clear || warn.is_some() || critical.is_some()) {
        die("Usage: disk-monitor-cli config disk <mount> [--enable|--disable] [--warn <pct>] [--critical <pct>] [--clear-thresholds]");
    }
    let (cfg, ()) = update_or_die(|cfg| {
        let (global_warn, global_critical) = (cfg.disk_warn_percent, cfg.disk_critical_percent);
        {
            let s = cfg.disk_settings_mut(&mount);
            if enable {
                s.enabled = true;
            }
            if disable {
                s.enabled = false;
            }
            if clear {
                s.warn_percent = None;
                s.critical_percent = None;
            }
            if warn.is_some() {
                s.warn_percent = warn;
            }
            if critical.is_some() {
                s.critical_percent = critical;
            }
            if let (Some(w), Some(c)) = (
                s.warn_percent.or(global_warn),
                s.critical_percent.or(global_critical),
            ) && w >= c
            {
                die(&format!("Warning ({w}%) must be below critical ({c}%) for {mount}"));
            }
        }
        cfg.prune_disk_settings();
    });
    let settings = cfg.disk_settings(&mount);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "action": "disk_updated",
                "disk": settings,
            }))
            .unwrap()
        );
    } else {
        println!(
            "Saved (disk_updated) -> {}: {} warn {} critical {}",
            mount,
            if settings.enabled { "watched" } else { "watch OFF" },
            settings
                .warn_percent
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "global".into()),
            settings
                .critical_percent
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "global".into()),
        );
        if !settings.enabled
            && cfg.latest_decision(&NoteSubject::disk(&mount)).is_none()
        {
            println!(
                "Tip: record why with `disk-monitor-cli notes add --disk {mount} --kind decision --title \"...\"`"
            );
        }
    }
}

fn parse_u8_pct(args: &[String], flag: &str) -> Option<u8> {
    parse_string_flag(args, flag).map(|v| match v.parse::<u8>() {
        Ok(n) if (1..=99).contains(&n) => n,
        _ => die(&format!("{flag} must be a percentage from 1 to 99")),
    })
}

fn print_notes_help() {
    println!(
        "disk-monitor-cli notes — structured notes on disks and watch targets

Notes record decisions (why a disk watch is off, why a target is disabled),
procedures (how to clean a target safely), warnings, and history (what was
done). They are stored in notes.toml next to config.toml and shown in the app.

Standing notes are the pinned notes and every kind but history; they stay true
until someone changes them. History is a log and is never pruned. By default,
`notes list` gives the standing notes and one summary per disk or target with
history (count and newest entry). `scan`, `latest` and `targets --json` embed the
same: standing notes in `notes`, and `history: {{count, latest}}`.

USAGE:
  disk-monitor-cli notes list [--disk <mount> | --target <id>] [--kind <kind>]
                              [--history <N|all>] [--since <YYYY-MM-DD|Nd>]
                              [--search <text>] [--author <who>] [--all] [--json]
  disk-monitor-cli notes add (--disk <mount> | --target <id>) --kind <kind> --title <text>
                             [--body <text> | --body-file <path|->] [--author <who>] [--pinned] [--json]
  disk-monitor-cli notes edit <id> [--kind <kind>] [--title <text>] [--body <text> | --body-file <path|->]
                              [--author <who>] [--pinned <true|false>] [--json]
  disk-monitor-cli notes rm <id> [--json]

LIST OPTIONS:
  --history <N|all>  Also list the newest N history entries of each disk or target
  --kind <kind>      List every note of this kind (--kind history: the full log)
  --since <date>     Only notes changed on or after YYYY-MM-DD, or in the last N days (30d)
  --search <text>    Only notes with this text in the title or body
  --author <who>     Only notes by this author (part of the name is enough)
  --all              List every note, history included

KINDS: decision, procedure, warning, history, info
AUTHOR: e.g. user, agent:sc-disk-cleanup (default: cli)"
    );
}

fn sev_str(sev: Severity) -> &'static str {
    match sev {
        Severity::Ok => "OK",
        Severity::Warning => "WARNING",
        Severity::Critical => "CRITICAL",
    }
}

fn print_help() {
    println!(
        "disk-monitor-cli — read-only disk monitor & configuration CLI

USAGE:
  disk-monitor-cli [COMMAND] [OPTIONS]

COMMANDS:
  scan      Run a fresh read-only scan and print results (default)
  latest    Print the latest cached scan from the background app (falls back to scan)
  targets   Print configured watch targets, thresholds, and project roots
  config    Inspect and manage all disk-monitor settings (`config --help` for details)
  notes     Structured notes on disks and targets (`notes --help` for details)

OPTIONS:
  -j, --json         Emit structured JSON for agents and scripts
  --alerts-only      Include only disks/targets currently at warning or critical
  --all              Include disabled watch targets in output
  --limit <N>        Limit individual matched paths returned per target (default: all)
  --notes <mode>     JSON: standing (default: standing notes and a history summary),
                     all (every note) or none
  --docker-refresh   scan: ask the Docker daemon for its size now (can take many
                     seconds), instead of the size the app measured last
  -h, --help         Show this help"
    );
}

fn print_config_help() {
    println!(
        "disk-monitor-cli config — manage disk-monitor configuration

USAGE:
  disk-monitor-cli config <SUBCOMMAND> [OPTIONS]

SUBCOMMANDS:
  status [--json]
      Show whether disk-monitor is configured, current config, detected project
      roots, available preset targets, and what still needs a limit.

  init [--presets] [--detect-roots] [--force] [--json]
      Create config.toml. Starts empty unless --presets and/or --detect-roots are set.
      Sets no limits.

  show [--json]
      Print the current config.toml.

  set [OPTIONS] [--json]
      --disk-warn <1-99|none>        Disk warning threshold (%); no built-in value
      --disk-critical <1-99|none>    Disk critical threshold (%); no built-in value
      --scan-interval <minutes>      Background scan interval
      --alert-cooldown <minutes>     Notification cooldown
      --notifications <true|false>   Enable/disable desktop notifications
      --target-notifications <true|false>
                                     false: only disks notify and set the tray state
      --background <true|false>      Keep running in tray when window closes
      --max-depth <1-20>             Project root scan depth

  root list [--json]
  root add <path> [--json]
  root remove <path> [--json]

  target list [--presets] [--json]
  target add-preset <id|all> [--json]
  target add --id <id> --name <name> [--threshold-gb <gb>]
             (--path <dir>... | --pattern <dir_name>...)
             [--category <cat>] [--description <desc>] [--disabled] [--json]
  target enable <id> [--json]
  target disable <id> [--json]
  target threshold <id> <gb|none> [--json]
  target remove <id> [--json]

  disk list [--json]
  disk <mount> [--enable | --disable] [--warn <pct>] [--critical <pct>]
               [--clear-thresholds] [--json]
      Per-disk watch settings. A disabled disk is listed but never alerts;
      record why with `disk-monitor-cli notes add --disk <mount> --kind decision`.

  reset [--json]
      Remove config.toml and return to an unconfigured state."
    );
}

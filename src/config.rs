use chrono::{DateTime, Local};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Identifies one version of the config on disk (modification time and size of
/// `config.toml` and of `notes.toml` next to it), so a long-running process can tell when
/// another process (the CLI, an agent) changed the settings or the notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigFingerprint {
    modified: Option<SystemTime>,
    len: u64,
    notes: Option<(Option<SystemTime>, u64)>,
}

impl ConfigFingerprint {
    /// Fingerprint of the config at `path`, or `None` if it does not exist or cannot be read.
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let notes = fs::metadata(notes_path(path))
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
            notes,
        })
    }
}

/// The notes file that belongs to the config at `config`: `notes.toml` in the same folder.
pub fn notes_path(config: &Path) -> PathBuf {
    config.with_file_name("notes.toml")
}

/// The contents of `notes.toml`.
#[derive(Debug, Default, Deserialize)]
struct NotesFile {
    #[serde(default)]
    notes: Vec<Note>,
}

/// How a watch target locates files to measure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchKind {
    /// One or more explicit directory paths (supports leading `~`).
    Paths { paths: Vec<String> },
    /// Directory names to search for under configured `project_roots`
    /// (e.g. `target`, `node_modules`, `.venv`).
    ProjectPattern { dir_names: Vec<String> },
}

/// A monitored developer cleanup target (read-only: never deletes anything).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchTarget {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub enabled: bool,
    /// Alert when total size exceeds this many gigabytes (GiB). `None`: the user set no
    /// limit, so the target is measured and shown but never alerts.
    pub threshold_gb: Option<f64>,
    pub builtin: bool,
    #[serde(flatten)]
    pub kind: WatchKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Disk usage warning threshold (%). `None` until the user sets one.
    pub disk_warn_percent: Option<u8>,
    /// Disk usage critical threshold (%). `None` until the user sets one.
    pub disk_critical_percent: Option<u8>,
    /// Background scan interval in minutes.
    pub scan_interval_minutes: u64,
    /// Minimum minutes between repeated desktop notifications for the same alert.
    pub alert_cooldown_minutes: u64,
    /// Whether to send OS desktop notifications on threshold breaches.
    pub desktop_notifications: bool,
    /// Whether watch targets notify too. When false, only disks send notifications and set
    /// the tray state; targets are still scanned, shown and listed in the alert history.
    #[serde(default = "default_true")]
    pub target_notifications: bool,
    /// Keep running in the background (tray) when the window is closed.
    pub run_in_background: bool,
    /// Max directory depth when scanning `project_roots` for project artifacts.
    pub project_scan_max_depth: usize,
    /// Root folders containing developer projects (e.g. `~/GitHub`, `~/Projects`).
    pub project_roots: Vec<String>,
    /// Monitored developer caches and build artifact targets.
    pub targets: Vec<WatchTarget>,
    /// Per-disk overrides, keyed by mount point. Disks without an entry use the globals.
    #[serde(default)]
    pub disks: Vec<DiskSettings>,
    /// Structured notes on disks and targets: decisions, procedures, warnings, history.
    /// Kept in `notes.toml`, never written to `config.toml`. Read from `config.toml` only
    /// to move notes from older versions into `notes.toml`.
    #[serde(default, skip_serializing)]
    pub notes: Vec<Note>,
}

/// Settings for one disk, identified by its mount point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskSettings {
    pub mount_point: String,
    /// When false the disk is still listed but never alerts.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Overrides `disk_warn_percent` for this disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn_percent: Option<u8>,
    /// Overrides `disk_critical_percent` for this disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_percent: Option<u8>,
}

fn default_true() -> bool {
    true
}

/// What a note records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// Why something is configured the way it is (a target off, a disk not watched).
    Decision,
    /// How to handle this disk or target, e.g. what is safe to delete.
    Procedure,
    /// Something to be careful about.
    Warning,
    /// What was done, e.g. a cleanup and how much it reclaimed.
    History,
    Info,
}

impl NoteKind {
    pub const ALL: [NoteKind; 5] = [
        NoteKind::Decision,
        NoteKind::Procedure,
        NoteKind::Warning,
        NoteKind::History,
        NoteKind::Info,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            NoteKind::Decision => "decision",
            NoteKind::Procedure => "procedure",
            NoteKind::Warning => "warning",
            NoteKind::History => "history",
            NoteKind::Info => "info",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|k| k.as_str().eq_ignore_ascii_case(raw.trim()))
    }
}

/// What a note is attached to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteSubject {
    /// A disk, by mount point.
    Disk(String),
    /// A watch target, by target id.
    Target(String),
}

impl NoteSubject {
    /// Normalize a mount point so `/Volumes/x/` and `/Volumes/x` match.
    pub fn disk(mount_point: &str) -> Self {
        NoteSubject::Disk(normalize_mount(mount_point))
    }

    pub fn target(id: &str) -> Self {
        NoteSubject::Target(id.trim().to_string())
    }

    pub fn label(&self) -> String {
        match self {
            NoteSubject::Disk(m) => format!("disk {m}"),
            NoteSubject::Target(id) => format!("target {id}"),
        }
    }
}

/// "1 note · 14 in history": standing notes, then history entries. Empty when both are 0.
pub fn notes_label(standing: usize, history: usize) -> String {
    let mut parts = Vec::new();
    match standing {
        0 => {}
        1 => parts.push("1 note".to_string()),
        n => parts.push(format!("{n} notes")),
    }
    if history > 0 {
        parts.push(format!("{history} in history"));
    }
    parts.join(" · ")
}

/// Trim whitespace and trailing slashes (but keep `/`).
pub fn normalize_mount(mount_point: &str) -> String {
    let trimmed = mount_point.trim();
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() && trimmed.starts_with('/') {
        "/".to_string()
    } else {
        stripped.to_string()
    }
}

/// A structured note attached to one disk or one watch target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    #[serde(flatten)]
    pub subject: NoteSubject,
    pub kind: NoteKind,
    pub title: String,
    /// Free text; Markdown is fine.
    #[serde(default)]
    pub body: String,
    /// Who wrote it, e.g. `user` or `agent:sc-disk-cleanup`.
    #[serde(default)]
    pub author: String,
    pub created_at: DateTime<Local>,
    pub updated_at: DateTime<Local>,
    /// Pinned notes are listed first.
    #[serde(default)]
    pub pinned: bool,
}

impl Note {
    /// A standing note stays true until someone changes it: every pinned note and every
    /// kind but `history`. History notes are a log; they are read on demand.
    pub fn is_standing(&self) -> bool {
        self.pinned || self.kind != NoteKind::History
    }
}

impl AppConfig {
    /// Effective settings for a disk: its override entry, or the globals.
    pub fn disk_settings(&self, mount_point: &str) -> DiskSettings {
        let key = normalize_mount(mount_point);
        self.disks
            .iter()
            .find(|d| normalize_mount(&d.mount_point) == key)
            .cloned()
            .unwrap_or(DiskSettings {
                mount_point: key,
                enabled: true,
                warn_percent: None,
                critical_percent: None,
            })
    }

    /// The limits that apply to a disk: its override, else the global, else none.
    pub fn disk_limits(&self, mount_point: &str) -> (Option<u8>, Option<u8>) {
        let s = self.disk_settings(mount_point);
        (
            s.warn_percent.or(self.disk_warn_percent),
            s.critical_percent.or(self.disk_critical_percent),
        )
    }

    /// Replace the targets with the presets. A limit the user set on a preset stays.
    pub fn restore_preset_targets(&mut self) {
        let mut presets = default_watch_targets();
        for p in &mut presets {
            if let Some(old) = self.targets.iter().find(|t| t.id == p.id) {
                p.threshold_gb = old.threshold_gb;
            }
        }
        self.targets = presets;
    }

    /// Mutable override entry for a disk, created if missing.
    pub fn disk_settings_mut(&mut self, mount_point: &str) -> &mut DiskSettings {
        let key = normalize_mount(mount_point);
        if let Some(i) = self
            .disks
            .iter()
            .position(|d| normalize_mount(&d.mount_point) == key)
        {
            return &mut self.disks[i];
        }
        self.disks.push(DiskSettings {
            mount_point: key,
            enabled: true,
            warn_percent: None,
            critical_percent: None,
        });
        self.disks.last_mut().unwrap()
    }

    /// Drop override entries that no longer change anything.
    pub fn prune_disk_settings(&mut self) {
        self.disks
            .retain(|d| !d.enabled || d.warn_percent.is_some() || d.critical_percent.is_some());
    }

    /// Notes on one subject: pinned first, then newest first.
    pub fn notes_for(&self, subject: &NoteSubject) -> Vec<&Note> {
        let mut notes: Vec<&Note> = self.notes.iter().filter(|n| &n.subject == subject).collect();
        notes.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        notes
    }

    /// Standing notes on one subject: pinned first, then newest first.
    pub fn standing_notes_for(&self, subject: &NoteSubject) -> Vec<&Note> {
        let mut notes = self.notes_for(subject);
        notes.retain(|n| n.is_standing());
        notes
    }

    /// History notes on one subject, newest first.
    pub fn history_for(&self, subject: &NoteSubject) -> Vec<&Note> {
        let mut notes: Vec<&Note> = self
            .notes
            .iter()
            .filter(|n| &n.subject == subject && !n.is_standing())
            .collect();
        notes.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        notes
    }

    /// The newest `decision` note on a subject, e.g. why a disk is not watched.
    pub fn latest_decision(&self, subject: &NoteSubject) -> Option<&Note> {
        self.notes
            .iter()
            .filter(|n| &n.subject == subject && n.kind == NoteKind::Decision)
            .max_by_key(|n| n.updated_at)
    }

    /// Add a note and return its id.
    pub fn add_note(
        &mut self,
        subject: NoteSubject,
        kind: NoteKind,
        title: String,
        body: String,
        author: String,
        pinned: bool,
    ) -> String {
        let now = Local::now();
        let mut id = format!("n{:x}", now.timestamp_micros());
        while self.notes.iter().any(|n| n.id == id) {
            id.push('x');
        }
        self.notes.push(Note {
            id: id.clone(),
            subject,
            kind,
            title,
            body,
            author,
            created_at: now,
            updated_at: now,
            pinned,
        });
        id
    }

    pub fn note_mut(&mut self, id: &str) -> Option<&mut Note> {
        self.notes.iter_mut().find(|n| n.id == id)
    }

    /// Remove a note; returns true if it existed.
    pub fn remove_note(&mut self, id: &str) -> bool {
        let before = self.notes.len();
        self.notes.retain(|n| n.id != id);
        self.notes.len() != before
    }
}

impl Default for AppConfig {
    /// A brand-new install starts completely unconfigured: no project roots
    /// and no watch targets are assumed until configured by the user or agent.
    fn default() -> Self {
        Self {
            disk_warn_percent: None,
            disk_critical_percent: None,
            scan_interval_minutes: 15,
            alert_cooldown_minutes: 60,
            desktop_notifications: true,
            target_notifications: true,
            run_in_background: true,
            project_scan_max_depth: 5,
            project_roots: Vec::new(),
            targets: Vec::new(),
            disks: Vec::new(),
            notes: Vec::new(),
        }
    }
}

impl AppConfig {
    /// Build a config populated with the built-in developer target presets
    /// and optionally auto-detected project roots.
    pub fn with_presets(detect_roots: bool) -> Self {
        Self {
            project_roots: if detect_roots {
                detect_default_project_roots()
            } else {
                Vec::new()
            },
            targets: default_watch_targets(),
            ..Self::default()
        }
    }
}

/// Expand a leading `~` or `~/` to the current user's home directory.
pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    } else if raw == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    PathBuf::from(raw)
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Auto-detect common developer project roots that exist on this machine.
pub fn detect_default_project_roots() -> Vec<String> {
    let candidates = [
        "~/GitHub",
        "~/Projects",
        "~/projects",
        "~/code",
        "~/Code",
        "~/dev",
        "~/src",
        "~/workspace",
    ];
    let found: Vec<String> = candidates
        .iter()
        .filter(|c| expand_tilde(c).is_dir())
        .map(|s| (*s).to_string())
        .collect();
    found
}

/// Paths of the `containers` preset. On macOS, Docker runs in a VM, and the VM disk is the
/// measurement. The disk images are sparse files; the scanner counts their allocated size.
/// Podman machine disks (`~/.local/share/containers/podman/machine`) are inside the first
/// path: do not list them again, or they count two times.
fn containers_paths(macos: bool) -> Vec<String> {
    let mut paths = vec!["~/.local/share/containers", "/var/lib/docker"];
    if macos {
        paths.extend([
            "~/Library/Group Containers/HUAQ24HBR6.dev.orbstack/data",
            "~/Library/Containers/com.docker.docker/Data",
            "~/.colima",
        ]);
    }
    paths.into_iter().map(String::from).collect()
}

fn containers_description(macos: bool) -> &'static str {
    if macos {
        "Container VM disks, images, and volumes. A VM disk does not shrink right after a prune"
    } else {
        "Container images, layers, and volumes"
    }
}

/// Preloaded common developer cleanup targets (caches, toolchains, build artifacts).
pub fn default_watch_targets() -> Vec<WatchTarget> {
    vec![
        WatchTarget {
            id: "rust-target".into(),
            name: "Rust target/".into(),
            category: "Build Artifacts".into(),
            description: "Cargo build directories across project roots".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::ProjectPattern {
                dir_names: vec!["target".into()],
            },
        },
        WatchTarget {
            id: "node-modules".into(),
            name: "node_modules/".into(),
            category: "Build Artifacts".into(),
            description: "JavaScript/TypeScript dependency trees across projects".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::ProjectPattern {
                dir_names: vec!["node_modules".into()],
            },
        },
        WatchTarget {
            id: "web-framework-builds".into(),
            name: "Web Build Caches".into(),
            category: "Build Artifacts".into(),
            description: ".next, .nuxt, .turbo, .svelte-kit, .parcel-cache".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::ProjectPattern {
                dir_names: vec![
                    ".next".into(),
                    ".nuxt".into(),
                    ".turbo".into(),
                    ".svelte-kit".into(),
                    ".parcel-cache".into(),
                ],
            },
        },
        WatchTarget {
            id: "python-venvs".into(),
            name: "Python Environments".into(),
            category: "Build Artifacts".into(),
            description: ".venv, venv, __pycache__, .pytest_cache across projects".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::ProjectPattern {
                dir_names: vec![
                    ".venv".into(),
                    "venv".into(),
                    "__pycache__".into(),
                    ".pytest_cache".into(),
                ],
            },
        },
        WatchTarget {
            id: "cargo-cache".into(),
            name: "Cargo Cache".into(),
            category: "Package Caches".into(),
            description: "Downloaded crate sources and git checkouts (~/.cargo)".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/.cargo/registry".into(), "~/.cargo/git".into()],
            },
        },
        WatchTarget {
            id: "rustup-toolchains".into(),
            name: "Rustup Toolchains".into(),
            category: "Toolchains".into(),
            description: "Installed Rust toolchains and docs (~/.rustup)".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/.rustup".into()],
            },
        },
        WatchTarget {
            id: "js-pkg-caches".into(),
            name: "npm / pnpm / yarn / bun".into(),
            category: "Package Caches".into(),
            description: "Global JS package manager stores and caches".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec![
                    "~/.npm".into(),
                    "~/.local/share/pnpm/store".into(),
                    "~/.cache/pnpm".into(),
                    "~/.cache/yarn".into(),
                    "~/.bun/install/cache".into(),
                ],
            },
        },
        WatchTarget {
            id: "python-caches".into(),
            name: "pip / uv / poetry Cache".into(),
            category: "Package Caches".into(),
            description: "Python wheel and package download caches".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec![
                    "~/.cache/pip".into(),
                    "~/.cache/uv".into(),
                    "~/.cache/pypoetry".into(),
                ],
            },
        },
        WatchTarget {
            id: "go-caches".into(),
            name: "Go Module & Build Cache".into(),
            category: "Package Caches".into(),
            description: "Go module downloads and compiler cache".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/go/pkg/mod".into(), "~/.cache/go-build".into()],
            },
        },
        WatchTarget {
            id: "jvm-caches".into(),
            name: "Gradle & Maven Cache".into(),
            category: "Package Caches".into(),
            description: "JVM dependency and build caches".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/.gradle/caches".into(), "~/.m2/repository".into()],
            },
        },
        WatchTarget {
            id: "containers".into(),
            name: "Docker / Podman Storage".into(),
            category: "Containers & VMs".into(),
            description: containers_description(cfg!(target_os = "macos")).into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: containers_paths(cfg!(target_os = "macos")),
            },
        },
        WatchTarget {
            id: "ai-models".into(),
            name: "AI / ML Model Caches".into(),
            category: "ML & Models".into(),
            description: "HuggingFace and Ollama downloaded model weights".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec![
                    "~/.cache/huggingface".into(),
                    "~/.ollama/models".into(),
                ],
            },
        },
        WatchTarget {
            id: "system-trash".into(),
            name: "Desktop Trash".into(),
            category: "System".into(),
            description: "Deleted files waiting in ~/.local/share/Trash".into(),
            enabled: true,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/.local/share/Trash".into()],
            },
        },
        WatchTarget {
            id: "xdg-cache".into(),
            name: "All ~/.cache".into(),
            category: "System".into(),
            description: "Catch-all user cache directory (optional)".into(),
            enabled: false,
            threshold_gb: None,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/.cache".into()],
            },
        },
    ]
}

/// What a settings change needs, so a change that does not alter what is measured does not
/// cause a new scan. Notes and app settings (notifications, cooldown, background) need only
/// a redraw, which always happens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangeEffect {
    /// New measurements: project roots, scan depth, target paths or patterns, or a target
    /// that is new or newly enabled.
    pub scan: bool,
    /// Same measurements, new classification: disk thresholds and watches, target
    /// thresholds, names, disabled or removed targets.
    pub reclassify: bool,
    /// The scan interval changed.
    pub reschedule: bool,
}

impl ChangeEffect {
    pub fn between(old: &AppConfig, new: &AppConfig) -> Self {
        let scan = old.project_roots != new.project_roots
            || old.project_scan_max_depth != new.project_scan_max_depth
            || new.targets.iter().filter(|t| t.enabled).any(|t| {
                !old.targets
                    .iter()
                    .any(|o| o.id == t.id && o.enabled && o.kind == t.kind)
            });
        let reclassify = !scan
            && (old.disk_warn_percent != new.disk_warn_percent
                || old.disk_critical_percent != new.disk_critical_percent
                || old.disks != new.disks
                || old.targets != new.targets
                // What notifies decides the tray state.
                || old.target_notifications != new.target_notifications);
        Self {
            scan,
            reclassify,
            reschedule: old.scan_interval_minutes != new.scan_interval_minutes,
        }
    }
}

/// The result of [`update_config_at`]: the config as saved, the fingerprint of the saved
/// file, and the value the edit returned.
#[derive(Debug)]
pub struct ConfigUpdate<T> {
    pub config: AppConfig,
    pub fingerprint: Option<ConfigFingerprint>,
    pub value: T,
}

/// Why [`update_config_at`] saved nothing.
#[derive(Debug)]
pub enum ConfigUpdateError {
    /// `config.toml` exists but cannot be read or parsed. Nothing was changed.
    Load(String),
    /// The edit was applied, but the save failed. `config` holds the edited settings.
    Save { config: AppConfig, error: String },
}

/// Change the config file in one step, for the app and the CLI alike: take the config
/// lock, load the file once, apply `edit`, save, and release the lock. Read any input
/// (stdin, files) before calling this, so the lock is held only for the change itself.
///
/// If the file does not exist, `edit` starts from `if_missing()`.
pub fn update_config_at<T>(
    path: &Path,
    if_missing: impl FnOnce() -> AppConfig,
    edit: impl FnOnce(&mut AppConfig) -> T,
) -> Result<ConfigUpdate<T>, ConfigUpdateError> {
    let _lock = lock_config_file(path);
    let (mut config, existed) = match AppConfig::load_locked(path) {
        Ok(Some(config)) => (config, true),
        Ok(None) => (if_missing(), false),
        Err(err) => return Err(ConfigUpdateError::Load(err)),
    };
    let settings_before = config.settings_toml().ok();
    let notes_before = config.notes.clone();
    let value = edit(&mut config);
    // Write only the file that changed: a settings change never rewrites the notes.
    let settings_changed = !existed || config.settings_toml().ok() != settings_before;
    let notes_changed = !existed || config.notes != notes_before;
    let mut result = Ok(());
    if settings_changed {
        result = config.save_settings_to(path);
    }
    if result.is_ok() && notes_changed {
        result = config.save_notes_to(path);
    }
    if let Err(error) = result {
        return Err(ConfigUpdateError::Save { config, error });
    }
    Ok(ConfigUpdate {
        fingerprint: ConfigFingerprint::of(path),
        config,
        value,
    })
}

/// Hold an exclusive lock on `<config>.lock` while it lives. Take it around every
/// load-change-save of the config, so the app and the CLI never write over each other.
/// The lock is on a sidecar file because a save replaces `config.toml` itself.
/// Returns `None` if the lock file cannot be opened; the caller then works unlocked.
pub fn lock_config_file(path: &Path) -> Option<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok()?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("toml.lock"))
        .ok()?;
    file.lock().ok()?;
    Some(file)
}

pub fn config_path() -> PathBuf {
    if let Some(proj) = ProjectDirs::from("com", "solutionscay", "disk-monitor") {
        proj.config_dir().join("config.toml")
    } else if let Some(home) = home_dir() {
        home.join(".config").join("disk-monitor").join("config.toml")
    } else {
        PathBuf::from("disk-monitor.toml")
    }
}

impl AppConfig {
    /// Returns true if a config file already exists on disk.
    pub fn is_configured() -> bool {
        config_path().is_file()
    }

    /// Load existing config from disk, or `None` if this is a fresh unconfigured install.
    pub fn load_existing() -> Option<Self> {
        let path = config_path();
        Self::load_existing_from(&path)
    }

    pub fn load_existing_from(path: &Path) -> Option<Self> {
        Self::try_load_existing_from(path).ok().flatten()
    }

    /// Like [`Self::load_existing_from`], but tells a missing file (`Ok(None)`) apart from a
    /// file that cannot be read or parsed (`Err`), so a running app can keep its current
    /// settings and report the problem instead of falling back to an empty config.
    ///
    /// Notes come from `notes.toml`. Notes still in `config.toml` (from an older version)
    /// move to `notes.toml` here, once, under the config lock.
    pub fn try_load_existing_from(path: &Path) -> Result<Option<Self>, String> {
        match Self::read_files(path)? {
            Some((_, true)) => {
                let _lock = lock_config_file(path);
                Self::load_locked(path)
            }
            other => Ok(other.map(|(cfg, _)| cfg)),
        }
    }

    /// Load while the caller holds the config lock, and finish a notes move if one is due.
    fn load_locked(path: &Path) -> Result<Option<Self>, String> {
        match Self::read_files(path)? {
            Some((cfg, true)) => {
                // Notes first: if the second write fails, the notes are in both files and
                // the next load merges them again without loss.
                cfg.save_notes_to(path)?;
                cfg.save_settings_to(path)?;
                Ok(Some(cfg))
            }
            other => Ok(other.map(|(cfg, _)| cfg)),
        }
    }

    /// Read `config.toml` and `notes.toml`. The flag is true when `config.toml` still holds
    /// notes; those are merged into the result (by id, the newer edit wins).
    fn read_files(path: &Path) -> Result<Option<(Self, bool)>, String> {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("read {}: {err}", path.display())),
        };
        let mut cfg = toml::from_str::<AppConfig>(&raw)
            .map_err(|err| format!("parse {}: {err}", path.display()))?;
        let inline = std::mem::take(&mut cfg.notes);
        let npath = notes_path(path);
        cfg.notes = match fs::read_to_string(&npath) {
            Ok(raw) => {
                toml::from_str::<NotesFile>(&raw)
                    .map_err(|err| format!("parse {}: {err}", npath.display()))?
                    .notes
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(format!("read {}: {err}", npath.display())),
        };
        let migrate = !inline.is_empty();
        for note in inline {
            match cfg.notes.iter_mut().find(|n| n.id == note.id) {
                Some(n) if n.updated_at >= note.updated_at => {}
                Some(n) => *n = note,
                None => cfg.notes.push(note),
            }
        }
        Ok(Some((cfg, migrate)))
    }

    /// The settings as `config.toml` holds them (no notes).
    fn settings_toml(&self) -> Result<String, String> {
        toml::to_string_pretty(self).map_err(|e| format!("serialize config: {e}"))
    }

    /// Load config from disk, returning an empty unconfigured `AppConfig` if none exists.
    /// Does NOT write a config file on a fresh install.
    pub fn load() -> Self {
        let path = config_path();
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        Self::load_existing_from(path).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        self.save_to(&path)
    }

    /// Save the settings to `path` and the notes to `notes.toml` next to it.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        self.save_settings_to(path)?;
        self.save_notes_to(path)
    }

    /// Save only `config.toml`.
    fn save_settings_to(&self, path: &Path) -> Result<(), String> {
        write_atomic(path, &self.settings_toml()?)
    }

    /// Save only the notes, to `notes.toml` next to the config at `path`.
    fn save_notes_to(&self, path: &Path) -> Result<(), String> {
        #[derive(Serialize)]
        struct Out<'a> {
            notes: &'a [Note],
        }
        let serialized = toml::to_string_pretty(&Out { notes: &self.notes })
            .map_err(|e| format!("serialize notes: {e}"))?;
        write_atomic(&notes_path(path), &serialized)
    }
}

/// Write to a sibling temp file and rename it into place, so a concurrent reader (the
/// running app or the CLI) never sees a half-written file.
fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
    }
    let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
    fs::write(&tmp, contents).map_err(|e| format!("write {}: {e}", path.display()))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("replace {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_default_is_unconfigured_and_empty() {
        let cfg = AppConfig::default();
        assert!(cfg.project_roots.is_empty());
        assert!(cfg.targets.is_empty());
    }

    #[test]
    fn preset_config_roundtrips_toml() {
        let cfg = AppConfig::with_presets(false);
        let encoded = toml::to_string_pretty(&cfg).expect("serialize");
        let decoded: AppConfig = toml::from_str(&encoded).expect("deserialize");
        assert_eq!(cfg.disk_warn_percent, decoded.disk_warn_percent);
        assert_eq!(cfg.disk_critical_percent, decoded.disk_critical_percent);
        assert_eq!(cfg.targets.len(), decoded.targets.len());
    }

    #[test]
    fn load_from_missing_file_does_not_create_file() {
        let missing = std::env::temp_dir().join(format!(
            "disk-monitor-missing-{}.toml",
            std::process::id()
        ));
        let _ = fs::remove_file(&missing);
        let cfg = AppConfig::load_from(&missing);
        assert!(cfg.targets.is_empty());
        assert!(!missing.exists());
    }

    fn temp_config_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "disk-monitor-test-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir.join("config.toml")
    }

    #[test]
    fn fingerprint_changes_when_file_is_rewritten() {
        let path = temp_config_path("fingerprint");
        assert!(ConfigFingerprint::of(&path).is_none());

        AppConfig::default().save_to(&path).expect("save default");
        let first = ConfigFingerprint::of(&path).expect("fingerprint after save");

        let mut cfg = AppConfig::with_presets(false);
        cfg.project_roots.push("/tmp/projects".into());
        cfg.save_to(&path).expect("save presets");
        let second = ConfigFingerprint::of(&path).expect("fingerprint after rewrite");
        assert_ne!(first, second);
        assert_eq!(second, ConfigFingerprint::of(&path).unwrap());

        // No temp files are left next to the config.
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != "config.toml" && e.file_name() != "notes.toml")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn try_load_distinguishes_missing_and_invalid() {
        let path = temp_config_path("tryload");
        assert!(matches!(AppConfig::try_load_existing_from(&path), Ok(None)));

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "this is = = not toml").unwrap();
        assert!(AppConfig::try_load_existing_from(&path).is_err());

        AppConfig::with_presets(false).save_to(&path).unwrap();
        let loaded = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        assert!(!loaded.targets.is_empty());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn notes_and_disk_settings_roundtrip_toml() {
        let mut cfg = AppConfig::with_presets(false);
        cfg.disk_settings_mut("/Volumes/Backup/").enabled = false;
        cfg.disk_settings_mut("/").warn_percent = Some(85);
        let disk_note = cfg.add_note(
            NoteSubject::disk("/Volumes/Backup/"),
            NoteKind::Decision,
            "Backup disk: watch off".into(),
            "Time Machine fills it **on purpose**.\nDo not clean it.".into(),
            "agent:sc-disk-cleanup".into(),
            true,
        );
        cfg.add_note(
            NoteSubject::target("rust-target"),
            NoteKind::Procedure,
            "Safe to delete".into(),
            String::new(),
            "user".into(),
            false,
        );

        let path = temp_config_path("notes-roundtrip");
        cfg.save_to(&path).expect("save");
        let settings = fs::read_to_string(&path).unwrap();
        let notes = fs::read_to_string(notes_path(&path)).unwrap();
        assert!(!settings.contains("[[notes]]"), "{settings}");
        assert!(notes.contains("disk = \"/Volumes/Backup\""), "{notes}");
        let decoded = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        assert_eq!(decoded.notes, cfg.notes);
        assert_eq!(decoded.disks, cfg.disks);

        assert!(!decoded.disk_settings("/Volumes/Backup").enabled);
        assert_eq!(decoded.disk_settings("/").warn_percent, Some(85));
        assert!(decoded.disk_settings("/Volumes/Other").enabled);
        assert_eq!(
            decoded
                .latest_decision(&NoteSubject::disk("/Volumes/Backup"))
                .map(|n| n.id.clone()),
            Some(disk_note.clone())
        );
        assert_eq!(decoded.notes_for(&NoteSubject::target("rust-target")).len(), 1);
    }

    /// Notes in `config.toml` from an older version move to `notes.toml` once, without
    /// loss; later settings saves do not rewrite `notes.toml`.
    #[test]
    fn notes_move_out_of_config_once() {
        let path = temp_config_path("notes-migrate");
        let mut old = AppConfig::with_presets(false);
        for i in 0..3 {
            old.add_note(
                NoteSubject::target("rust-target"),
                NoteKind::History,
                format!("cleanup {i}"),
                String::new(),
                "agent:test".into(),
                false,
            );
        }
        // The old format: notes inline in config.toml.
        #[derive(Serialize)]
        struct Old<'a> {
            #[serde(flatten)]
            cfg: &'a AppConfig,
            notes: &'a [Note],
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, toml::to_string_pretty(&Old { cfg: &old, notes: &old.notes }).unwrap())
            .unwrap();

        let loaded = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        assert_eq!(loaded.notes, old.notes);
        assert!(!fs::read_to_string(&path).unwrap().contains("[[notes]]"));
        assert!(notes_path(&path).is_file());

        let before = fs::read_to_string(notes_path(&path)).unwrap();
        update_config_at(&path, AppConfig::default, |c| c.alert_cooldown_minutes += 1).unwrap();
        assert_eq!(fs::read_to_string(notes_path(&path)).unwrap(), before);
        let again = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        assert_eq!(again.notes.len(), 3);

        // A note change writes notes.toml and leaves config.toml alone.
        let settings = fs::read_to_string(&path).unwrap();
        update_config_at(&path, AppConfig::default, |c| {
            c.notes.pop();
        })
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), settings);
        assert_eq!(AppConfig::load_from(&path).notes.len(), 2);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn configs_without_notes_or_disks_still_load() {
        let old = r#"
disk_warn_percent = 80
disk_critical_percent = 90
scan_interval_minutes = 30
alert_cooldown_minutes = 60
desktop_notifications = true
run_in_background = true
project_scan_max_depth = 4
project_roots = []
targets = []
"#;
        let cfg: AppConfig = toml::from_str(old).expect("old config parses");
        assert!(cfg.target_notifications, "targets notify unless the setting says otherwise");
        assert!(cfg.notes.is_empty());
        assert!(cfg.disks.is_empty());
    }

    #[test]
    fn old_config_limits_stay_and_unset_limits_roundtrip() {
        let old = r#"
disk_warn_percent = 80
disk_critical_percent = 90
scan_interval_minutes = 30
alert_cooldown_minutes = 60
desktop_notifications = true
run_in_background = true
project_scan_max_depth = 4
project_roots = []

[[targets]]
id = "containers"
name = "Docker"
category = "c"
description = ""
enabled = true
threshold_gb = 15.0
builtin = true
kind = "paths"
paths = ["/var/lib/docker"]
"#;
        let mut cfg: AppConfig = toml::from_str(old).expect("old config parses");
        let again: AppConfig = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        for c in [&cfg, &again] {
            assert_eq!((c.disk_warn_percent, c.disk_critical_percent), (Some(80), Some(90)));
            assert_eq!(c.targets[0].threshold_gb, Some(15.0));
        }
        cfg.restore_preset_targets();
        let docker = cfg.targets.iter().find(|t| t.id == "containers").unwrap();
        assert_eq!(docker.threshold_gb, Some(15.0));

        let unset = toml::to_string_pretty(&AppConfig::with_presets(false)).unwrap();
        assert!(!unset.contains("threshold_gb") && !unset.contains("disk_warn"), "{unset}");
        let back: AppConfig = toml::from_str(&unset).unwrap();
        assert_eq!(back.disk_warn_percent, None);
        assert!(back.targets.iter().all(|t| t.threshold_gb.is_none()));
    }

    #[test]
    fn containers_preset_paths_per_platform() {
        let linux = containers_paths(false);
        assert_eq!(linux, ["~/.local/share/containers", "/var/lib/docker"]);

        let mac = containers_paths(true);
        for path in [
            "~/Library/Group Containers/HUAQ24HBR6.dev.orbstack/data",
            "~/Library/Containers/com.docker.docker/Data",
            "~/.colima",
        ] {
            assert!(mac.iter().any(|p| p == path), "{path}");
        }
        // No path inside another one: that would count it two times.
        for a in &mac {
            assert!(!mac.iter().any(|b| a != b && Path::new(a).starts_with(b)), "{a}");
        }

        let preset = default_watch_targets().into_iter().find(|t| t.id == "containers").unwrap();
        let WatchKind::Paths { paths } = preset.kind else { panic!("paths preset") };
        assert_eq!(paths, containers_paths(cfg!(target_os = "macos")));
    }

    #[test]
    fn note_edit_remove_and_prune() {
        let mut cfg = AppConfig::default();
        let id = cfg.add_note(
            NoteSubject::target("x"),
            NoteKind::Info,
            "t".into(),
            String::new(),
            String::new(),
            false,
        );
        cfg.note_mut(&id).unwrap().title = "changed".into();
        assert_eq!(cfg.notes[0].title, "changed");
        assert!(cfg.remove_note(&id));
        assert!(!cfg.remove_note(&id));

        cfg.disk_settings_mut("/a").warn_percent = Some(70);
        cfg.disk_settings_mut("/b");
        cfg.prune_disk_settings();
        assert_eq!(cfg.disks.len(), 1);
        assert_eq!(normalize_mount("/"), "/");
        assert_eq!(normalize_mount(" /Volumes/x/ "), "/Volumes/x");
        assert_eq!(NoteKind::parse("Decision"), Some(NoteKind::Decision));
        assert_eq!(NoteKind::parse("nope"), None);
    }

    #[test]
    fn preloaded_targets_have_unique_ids() {
        let targets = default_watch_targets();
        let mut ids = std::collections::HashSet::new();
        for t in &targets {
            assert!(ids.insert(t.id.clone()), "duplicate target id {}", t.id);
            assert_eq!(t.threshold_gb, None, "presets carry no limit: {}", t.id);
        }
    }

    #[test]
    fn change_effect_scans_only_when_measurements_change() {
        let old = AppConfig::with_presets(false);
        let effect = |edit: &dyn Fn(&mut AppConfig)| {
            let mut new = old.clone();
            edit(&mut new);
            ChangeEffect::between(&old, &new)
        };
        let none = ChangeEffect::default();
        let reclassify = ChangeEffect { reclassify: true, ..none };
        let scan = ChangeEffect { scan: true, ..none };

        // Notes and app settings: redraw only.
        assert_eq!(
            effect(&|c| {
                c.add_note(
                    NoteSubject::target("rust-target"),
                    NoteKind::Info,
                    "t".into(),
                    String::new(),
                    "test".into(),
                    false,
                );
            }),
            none
        );
        assert_eq!(effect(&|c| c.desktop_notifications = !c.desktop_notifications), none);
        assert_eq!(effect(&|c| c.alert_cooldown_minutes += 5), none);
        // Interval: reschedule only.
        assert_eq!(
            effect(&|c| c.scan_interval_minutes += 1),
            ChangeEffect { reschedule: true, ..none }
        );
        // Thresholds, watches, disabled or removed targets: reclassify.
        assert_eq!(effect(&|c| c.disk_warn_percent = Some(75)), reclassify);
        assert_eq!(effect(&|c| c.target_notifications = false), reclassify);
        assert_eq!(effect(&|c| c.disk_settings_mut("/").enabled = false), reclassify);
        assert_eq!(effect(&|c| c.targets[0].threshold_gb = Some(1.0)), reclassify);
        assert_eq!(effect(&|c| c.targets[0].enabled = false), reclassify);
        assert_eq!(effect(&|c| { c.targets.remove(0); }), reclassify);
        // Paths, depth, roots, newly enabled targets: scan.
        assert_eq!(effect(&|c| c.project_roots.push("/tmp".into())), scan);
        assert_eq!(effect(&|c| c.project_scan_max_depth += 1), scan);
        let off = old.targets.iter().position(|t| !t.enabled).expect("a preset is off");
        assert_eq!(effect(&|c| c.targets[off].enabled = true), scan);
        assert_eq!(
            effect(&|c| c.targets[0].kind = WatchKind::Paths { paths: vec!["/tmp".into()] }),
            scan
        );
    }
}

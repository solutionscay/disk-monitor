use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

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
    /// Alert when total size exceeds this many gigabytes (GiB).
    pub threshold_gb: f64,
    pub builtin: bool,
    #[serde(flatten)]
    pub kind: WatchKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Disk usage warning threshold (%).
    pub disk_warn_percent: u8,
    /// Disk usage critical threshold (%).
    pub disk_critical_percent: u8,
    /// Background scan interval in minutes.
    pub scan_interval_minutes: u64,
    /// Minimum minutes between repeated desktop notifications for the same alert.
    pub alert_cooldown_minutes: u64,
    /// Whether to send OS desktop notifications on threshold breaches.
    pub desktop_notifications: bool,
    /// Keep running in the background (tray) when the window is closed.
    pub run_in_background: bool,
    /// Max directory depth when scanning `project_roots` for project artifacts.
    pub project_scan_max_depth: usize,
    /// Root folders containing developer projects (e.g. `~/GitHub`, `~/Projects`).
    pub project_roots: Vec<String>,
    /// Monitored developer caches and build artifact targets.
    pub targets: Vec<WatchTarget>,
}

impl Default for AppConfig {
    /// A brand-new install starts completely unconfigured: no project roots
    /// and no watch targets are assumed until configured by the user or agent.
    fn default() -> Self {
        Self {
            disk_warn_percent: 80,
            disk_critical_percent: 90,
            scan_interval_minutes: 15,
            alert_cooldown_minutes: 60,
            desktop_notifications: true,
            run_in_background: true,
            project_scan_max_depth: 5,
            project_roots: Vec::new(),
            targets: Vec::new(),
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

/// Preloaded common developer cleanup targets (caches, toolchains, build artifacts).
pub fn default_watch_targets() -> Vec<WatchTarget> {
    vec![
        WatchTarget {
            id: "rust-target".into(),
            name: "Rust target/".into(),
            category: "Build Artifacts".into(),
            description: "Cargo build directories across project roots".into(),
            enabled: true,
            threshold_gb: 5.0,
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
            threshold_gb: 3.0,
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
            threshold_gb: 2.0,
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
            threshold_gb: 2.0,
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
            threshold_gb: 5.0,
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
            threshold_gb: 5.0,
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
            threshold_gb: 3.0,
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
            threshold_gb: 3.0,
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
            threshold_gb: 3.0,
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
            threshold_gb: 3.0,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/.gradle/caches".into(), "~/.m2/repository".into()],
            },
        },
        WatchTarget {
            id: "containers".into(),
            name: "Docker / Podman Storage".into(),
            category: "Containers & VMs".into(),
            description: "Container images, layers, and volumes".into(),
            enabled: true,
            threshold_gb: 15.0,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec![
                    "~/.local/share/containers".into(),
                    "/var/lib/docker".into(),
                ],
            },
        },
        WatchTarget {
            id: "ai-models".into(),
            name: "AI / ML Model Caches".into(),
            category: "ML & Models".into(),
            description: "HuggingFace and Ollama downloaded model weights".into(),
            enabled: true,
            threshold_gb: 20.0,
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
            threshold_gb: 2.0,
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
            threshold_gb: 15.0,
            builtin: true,
            kind: WatchKind::Paths {
                paths: vec!["~/.cache".into()],
            },
        },
    ]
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
        let raw = fs::read_to_string(path).ok()?;
        toml::from_str::<AppConfig>(&raw).ok()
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

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
        }
        let serialized =
            toml::to_string_pretty(self).map_err(|e| format!("serialize config: {e}"))?;
        fs::write(path, serialized).map_err(|e| format!("write config: {e}"))
    }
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

    #[test]
    fn preloaded_targets_have_unique_ids() {
        let targets = default_watch_targets();
        let mut ids = std::collections::HashSet::new();
        for t in &targets {
            assert!(ids.insert(t.id.clone()), "duplicate target id {}", t.id);
            assert!(t.threshold_gb > 0.0);
        }
    }
}

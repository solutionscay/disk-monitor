//! State shared by the scanner thread, the config worker and the window, and the worker
//! that does all config file work.
//!
//! File work (load, parse, save, waiting for the config lock) never happens while the
//! monitor mutex is held. The worker copies what it needs out under a short lock, does the
//! file work, and publishes the result under a second short lock.

use crate::alerts::AlertEngine;
use crate::tray::TrayController;
use disk_monitor::config::{AppConfig, ConfigFingerprint, ConfigUpdateError, update_config_at};
use disk_monitor::scanner::ScanSnapshot;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

/// Shared application state accessed by the background threads and GPUI views.
pub struct SharedMonitor {
    pub config: AppConfig,
    pub snapshot: Option<ScanSnapshot>,
    pub scanning: bool,
    /// When the scan in progress started (None when idle).
    pub scan_started_at: Option<std::time::Instant>,
    pub alerts: AlertEngine,
    pub status_message: Option<String>,
    pub tray: Option<Arc<TrayController>>,
    pub scan_trigger: Sender<()>,
    pub generation: Arc<AtomicU64>,
    /// Version of `config.toml` that `config` was last loaded from or saved to.
    pub config_fingerprint: Option<ConfigFingerprint>,
    /// Demo mode: made-up data, and config changes stay in memory.
    pub demo: bool,
    /// The config worker. `None` in demo mode and in tests.
    pub config_jobs: Option<Sender<ConfigJob>>,
}

/// A settings change from the window.
pub type ConfigEdit = Box<dyn FnOnce(&mut AppConfig) + Send>;

pub enum ConfigJob {
    /// Apply an edit on top of the file as it is on disk now, save it, and publish it.
    Apply { edit: ConfigEdit, rescan: bool },
    /// Reload `config.toml` if another process changed it. `done` is told when finished.
    Reload { done: Option<Sender<()>> },
}

impl SharedMonitor {
    pub fn trigger_scan(&self) {
        let _ = self.scan_trigger.send(());
    }

    pub fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Change the settings from the window. The change is saved by the config worker, so
    /// this returns at once; the window redraws when the worker publishes the result. If the
    /// file cannot be read or parsed, nothing is saved and the window shows the error.
    pub fn change_config(&mut self, rescan: bool, edit: impl FnOnce(&mut AppConfig) + Send + 'static) {
        match &self.config_jobs {
            Some(jobs) if !self.demo => {
                let _ = jobs.send(ConfigJob::Apply {
                    edit: Box::new(edit),
                    rescan,
                });
            }
            _ => {
                // Demo mode: the change stays in memory.
                edit(&mut self.config);
                self.bump();
                if rescan {
                    self.trigger_scan();
                }
            }
        }
    }
}

/// Start the config worker for `path` and return its job queue. Jobs run one at a time.
pub fn spawn_config_worker(shared: Arc<Mutex<SharedMonitor>>, path: PathBuf) -> Sender<ConfigJob> {
    let (tx, rx) = mpsc::channel::<ConfigJob>();
    std::thread::Builder::new()
        .name("disk-monitor-config".into())
        .spawn(move || {
            for job in rx {
                match job {
                    ConfigJob::Apply { edit, rescan } => {
                        apply_config_job(&shared, &path, edit, rescan);
                    }
                    ConfigJob::Reload { done } => {
                        if reload_config_job(&shared, &path) {
                            if let Ok(guard) = shared.lock() {
                                guard.trigger_scan();
                            }
                        }
                        if let Some(done) = done {
                            let _ = done.send(());
                        }
                    }
                }
            }
        })
        .expect("failed to spawn config worker");
    tx
}

/// Ask the worker to reload `config.toml` if it changed, and wait until it has. For the
/// scanner thread, which wants the newest settings before it scans.
pub fn reload_config_and_wait(jobs: &Sender<ConfigJob>) {
    let (done_tx, done_rx) = mpsc::channel();
    if jobs.send(ConfigJob::Reload { done: Some(done_tx) }).is_ok() {
        let _ = done_rx.recv();
    }
}

/// Apply `edit` to the file at `path` and publish the result. Returns true if it was saved.
fn apply_config_job(
    shared: &Mutex<SharedMonitor>,
    path: &Path,
    edit: impl FnOnce(&mut AppConfig),
    rescan: bool,
) -> bool {
    // No file: build on the settings in memory and create it.
    let in_memory = match shared.lock() {
        Ok(guard) => guard.config.clone(),
        Err(_) => return false,
    };
    let result = update_config_at(path, || in_memory, edit);
    let Ok(mut state) = shared.lock() else {
        return false;
    };
    let saved = match result {
        Ok(update) => {
            state.config = update.config;
            state.config_fingerprint = update.fingerprint;
            state.status_message = None;
            true
        }
        Err(ConfigUpdateError::Load(err)) => {
            state.status_message = Some(format!("Change not saved. Fix config.toml first: {err}"));
            false
        }
        Err(ConfigUpdateError::Save { config, error }) => {
            state.config = config;
            state.config_fingerprint = ConfigFingerprint::of(path);
            state.status_message = Some(format!("Config save failed: {error}"));
            false
        }
    };
    state.bump();
    if saved && rescan {
        state.trigger_scan();
    }
    saved
}

/// Reload `config.toml` if another process (the CLI, an agent) changed it since it was last
/// loaded or saved here. Returns true if the settings were replaced.
///
/// A file that cannot be read or parsed keeps the current settings and shows the error in
/// the window. A deleted file keeps the current settings.
fn reload_config_job(shared: &Mutex<SharedMonitor>, path: &Path) -> bool {
    let current = ConfigFingerprint::of(path);
    match shared.lock() {
        Ok(guard) if guard.config_fingerprint != current => {}
        _ => return false,
    }
    // Only this worker changes the settings from the file, so no other change can come in
    // between this load and the publish below.
    let loaded = AppConfig::try_load_existing_from(path);
    let Ok(mut state) = shared.lock() else {
        return false;
    };
    state.config_fingerprint = current;
    match loaded {
        Ok(Some(cfg)) => {
            state.config = cfg;
            state.status_message = None;
            state.bump();
            true
        }
        Ok(None) => false,
        Err(err) => {
            state.status_message = Some(format!("Config not reloaded: {err}"));
            state.bump();
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use disk_monitor::config::{NoteKind, NoteSubject, lock_config_file};
    use std::fs;
    use std::time::{Duration, Instant};

    fn monitor(config: AppConfig, fingerprint: Option<ConfigFingerprint>) -> Mutex<SharedMonitor> {
        let (scan_trigger, _rx) = mpsc::channel();
        Mutex::new(SharedMonitor {
            config,
            snapshot: None,
            scanning: false,
            scan_started_at: None,
            alerts: AlertEngine::new(),
            status_message: None,
            tray: None,
            scan_trigger,
            generation: Arc::new(AtomicU64::new(0)),
            config_fingerprint: fingerprint,
            demo: false,
            config_jobs: None,
        })
    }

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("disk-monitor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("config.toml")
    }

    #[test]
    fn window_change_keeps_a_cli_change_made_since_the_last_reload() {
        let path = temp_path("apply");
        AppConfig::with_presets(false).save_to(&path).unwrap();
        let shared = monitor(
            AppConfig::try_load_existing_from(&path).unwrap().unwrap(),
            ConfigFingerprint::of(&path),
        );

        // The CLI adds a note. The window has not reloaded yet.
        let mut cli = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        cli.add_note(
            NoteSubject::target("rust-target"),
            NoteKind::Decision,
            "from the CLI".into(),
            String::new(),
            "agent:test".into(),
            false,
        );
        cli.save_to(&path).unwrap();

        // The user changes a setting in the window: the note survives.
        assert!(apply_config_job(&shared, &path, |c| c.disk_warn_percent = 70, false));
        let on_disk = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        assert_eq!(on_disk.disk_warn_percent, 70);
        assert!(on_disk.notes.iter().any(|n| n.title == "from the CLI"));
        assert_eq!(shared.lock().unwrap().config.disk_warn_percent, 70);

        // A broken file is not written over, and the window says why.
        fs::write(&path, "not = = toml").unwrap();
        assert!(!apply_config_job(&shared, &path, |c| c.disk_warn_percent = 60, false));
        assert_eq!(fs::read_to_string(&path).unwrap(), "not = = toml");
        let state = shared.lock().unwrap();
        assert!(state.status_message.as_deref().unwrap_or("").contains("Change not saved"));
        drop(state);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn reload_picks_up_external_config_changes() {
        let path = temp_path("reload");

        // App starts unconfigured: no file yet.
        let shared = monitor(AppConfig::default(), ConfigFingerprint::of(&path));
        assert!(!reload_config_job(&shared, &path));

        // The CLI writes a configuration.
        let mut external = AppConfig::with_presets(false);
        external.project_roots = vec!["/tmp/projects".into()];
        external.save_to(&path).unwrap();
        assert!(reload_config_job(&shared, &path));
        {
            let state = shared.lock().unwrap();
            assert_eq!(state.config.project_roots, vec!["/tmp/projects".to_string()]);
            assert!(!state.config.targets.is_empty());
            assert!(state.generation.load(Ordering::Relaxed) > 0);
        }

        // Unchanged file: no reload.
        assert!(!reload_config_job(&shared, &path));

        // A broken file keeps the current settings and reports the error.
        fs::write(&path, "not = = toml").unwrap();
        assert!(!reload_config_job(&shared, &path));
        {
            let state = shared.lock().unwrap();
            assert_eq!(state.config.project_roots, vec!["/tmp/projects".to_string()]);
            assert!(state.status_message.as_deref().unwrap_or("").contains("Config not reloaded"));
        }

        // Fixing the file reloads it and clears the error.
        external.project_roots.push("/tmp/more".into());
        external.save_to(&path).unwrap();
        assert!(reload_config_job(&shared, &path));
        {
            let state = shared.lock().unwrap();
            assert_eq!(state.config.project_roots.len(), 2);
            assert!(state.status_message.is_none());
        }

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    /// The fix for review finding 4: while a change waits for the config file lock (here,
    /// held by "the CLI"), the monitor mutex stays free for the window and the scanner.
    #[test]
    fn monitor_mutex_is_free_while_a_change_waits_for_the_file() {
        let path = temp_path("mutex");
        AppConfig::with_presets(false).save_to(&path).unwrap();
        let shared = Arc::new(monitor(
            AppConfig::try_load_existing_from(&path).unwrap().unwrap(),
            ConfigFingerprint::of(&path),
        ));

        let file_lock = lock_config_file(&path).expect("config lock");
        let worker_shared = shared.clone();
        let worker_path = path.clone();
        let worker = std::thread::spawn(move || {
            apply_config_job(&worker_shared, &worker_path, |c| c.disk_warn_percent = 71, false)
        });

        // The change is blocked on the file lock for 300 ms. The mutex must stay free.
        let started = Instant::now();
        let mut longest_wait = Duration::ZERO;
        while started.elapsed() < Duration::from_millis(300) {
            let t = Instant::now();
            drop(shared.lock().unwrap());
            longest_wait = longest_wait.max(t.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(longest_wait < Duration::from_millis(50), "mutex held {longest_wait:?}");
        assert_eq!(shared.lock().unwrap().config.disk_warn_percent, 80, "not saved yet");

        drop(file_lock);
        assert!(worker.join().unwrap());
        assert_eq!(shared.lock().unwrap().config.disk_warn_percent, 71);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}

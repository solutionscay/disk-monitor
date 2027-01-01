mod alerts;
mod demo;
#[cfg(target_os = "macos")]
mod macos_notify;
mod monitor;
mod tray;
mod ui;

use alerts::{AlertEngine, AlertEvent};
use disk_monitor::config::{AppConfig, ConfigFingerprint, config_path};
use disk_monitor::scanner::{
    ScanOptions, ScanSnapshot, Severity, format_bytes, run_scan_with_options, save_latest_snapshot,
};
use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Entity, WindowBackgroundAppearance, WindowBounds, WindowOptions,
    prelude::*, px, size,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tray::{TrayCommand, TrayController};
use monitor::{ConfigJob, ScanRequest, SharedMonitor};
use ui::DiskMonitorView;

type WindowSlot = Arc<Mutex<Option<(AnyWindowHandle, Entity<DiskMonitorView>)>>>;

/// Window size from `--size WxH`, else 780x660.
fn window_size() -> (f32, f32) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    arg_value(&args, "--size")
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
        })
        .filter(|(w, h)| *w >= 620.0 && *h >= 480.0)
        .unwrap_or((780.0, 660.0))
}

/// Value of `--flag value` or `--flag=value`.
fn arg_value(args: &[String], flag: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    args.iter().enumerate().find_map(|(i, a)| {
        if a == flag {
            args.get(i + 1).cloned()
        } else {
            a.strip_prefix(&prefix).map(str::to_string)
        }
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "disk-monitor — GPUI disk and developer artifact monitor

USAGE:
  disk-monitor [--background] [--demo] [--tab <tab>] [--expand <ids>]

OPTIONS:
  -b, --background   Start without a window (menu bar on macOS, tray on Linux)
  --demo             Show made-up data; scan nothing, read and write no files
  --tab <tab>        Start on overview, targets, alerts, notes or settings
  --expand <ids>     Open rows at start: target ids and disk:<mount>, comma-separated.
                     With --tab notes, the first id filters the Notes page
  --compose <id>     Open the note dialog to add a note to a target id or disk:<mount>
  --size <WxH>       Window size in pixels (default 780x660)"
        );
        return;
    }
    let start_in_background = args.iter().any(|a| a == "--background" || a == "-b");
    let demo_mode = args.iter().any(|a| a == "--demo")
        || std::env::var("DISK_MONITOR_DEMO").is_ok_and(|v| v == "1");
    ui::set_initial_view(
        arg_value(&args, "--tab").as_deref(),
        arg_value(&args, "--expand").as_deref(),
        arg_value(&args, "--compose").as_deref(),
    );

    // Fingerprint before loading, so a write that races with startup is picked up later.
    let config_fingerprint = if demo_mode {
        None
    } else {
        ConfigFingerprint::of(&config_path())
    };
    let config = if demo_mode {
        demo::config()
    } else {
        AppConfig::load()
    };
    let (scan_tx, scan_rx) = mpsc::channel::<ScanRequest>();
    let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();
    let generation = Arc::new(AtomicU64::new(0));

    let reopen_tx = tray_tx.clone();
    let tray = Arc::new(TrayController::spawn(tray_tx));
    let tray_main = tray.clone();

    let shared = Arc::new(Mutex::new(SharedMonitor {
        config: Arc::new(config),
        snapshot: None,
        scanning: true,
        scan_started_at: Some(std::time::Instant::now()),
        alerts: AlertEngine::new(),
        status_message: None,
        tray: Some(tray),
        scan_trigger: scan_tx,
        generation: generation.clone(),
        config_fingerprint,
        demo: demo_mode,
        config_jobs: None,
    }));
    // All config file work runs on this worker, never under the monitor mutex.
    let config_jobs = (!demo_mode).then(|| {
        let jobs = monitor::spawn_config_worker(shared.clone(), config_path());
        shared.lock().unwrap().config_jobs = Some(jobs.clone());
        jobs
    });

    if demo_mode {
        spawn_demo_scanner(shared.clone(), scan_rx);
    } else {
        let notify_tx = spawn_notifier(shared.clone());
        let jobs = config_jobs.clone().expect("config worker runs outside demo mode");
        spawn_background_scanner(shared.clone(), scan_rx, notify_tx, jobs);
    }

    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    // macOS: a click on the Dock icon (or opening the app again) shows the window.
    app.on_reopen(move |_| {
        let _ = reopen_tx.send(TrayCommand::ShowWindow);
    });
    app.run(move |cx: &mut App| {
            gpui_kit::init(cx);
            tray_main.install_on_main_thread();
            Theme::change(ThemeMode::Dark, None, cx);
            ui::harbor::install(cx);

            let active_window: WindowSlot = Arc::new(Mutex::new(None));

            if !start_in_background {
                open_monitor_window(cx, shared.clone(), active_window.clone());
                cx.activate(true);
            }

            // Poll tray commands and background scan updates without blocking the UI thread.
            let shared_poll = shared.clone();
            let window_poll = active_window.clone();
            let mut last_seen_gen = generation.load(Ordering::Relaxed);
            let mut ticks: u64 = 0;
            let tray_poll = tray_main.clone();
            let config_jobs_poll = config_jobs.clone();

            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    ticks = ticks.wrapping_add(1);
                    tray_poll.apply_pending();

                    // Every 2 s, pick up config.toml changes made outside the app (CLI, agents)
                    // and rescan with them right away. The worker checks the file; this only
                    // sends it a message, so the UI thread does no file work.
                    if ticks % 8 == 0
                        && let Some(jobs) = &config_jobs_poll
                    {
                        let _ = jobs.send(ConfigJob::Reload { done: None });
                    }

                    // While a long scan runs, redraw once a second so the footer timer moves.
                    // Only when the timer text shows (after LONG_SCAN_SECS) and a window is open.
                    if ticks % 4 == 0
                        && window_poll.lock().is_ok_and(|w| w.is_some())
                        && let Ok(guard) = shared_poll.lock()
                        && guard.scanning
                        && guard
                            .scan_started_at
                            .is_some_and(|t| t.elapsed().as_secs() >= ui::LONG_SCAN_SECS)
                    {
                        guard.bump();
                    }

                    // Drain tray commands.
                    while let Ok(cmd) = tray_rx.try_recv() {
                        match cmd {
                            TrayCommand::ShowWindow => {
                                let shared_open = shared_poll.clone();
                                let win_slot = window_poll.clone();
                                let _ = cx.update(|cx| {
                                    let existing = win_slot.lock().unwrap().clone();
                                    let focused = existing
                                        .and_then(|(handle, view)| {
                                            handle
                                                .update(cx, |_, window, cx| {
                                                    window.activate_window();
                                                    view.update(cx, |_, cx| cx.notify());
                                                })
                                                .ok()
                                        })
                                        .is_some();

                                    if !focused {
                                        open_monitor_window(cx, shared_open, win_slot.clone());
                                    }
                                    cx.activate(true);
                                });
                            }
                            TrayCommand::ScanNow => {
                                if let Ok(guard) = shared_poll.lock() {
                                    guard.trigger_scan();
                                }
                            }
                            TrayCommand::Quit => {
                                let _ = cx.update(|cx| cx.quit());
                                return;
                            }
                        }
                    }

                    // Refresh open window when a background scan completes or config changes.
                    let current_gen = shared_poll
                        .lock()
                        .map(|g| g.generation.load(Ordering::Relaxed))
                        .unwrap_or(last_seen_gen);

                    if current_gen != last_seen_gen {
                        last_seen_gen = current_gen;
                        let win_slot = window_poll.clone();
                        let _ = cx.update(|cx| {
                            let existing = win_slot.lock().unwrap().clone();
                            if let Some((handle, view)) = existing
                                && handle
                                    .update(cx, |_, _, cx| {
                                        view.update(cx, |_, cx| cx.notify());
                                    })
                                    .is_err()
                            {
                                *win_slot.lock().unwrap() = None;
                            }
                        });
                    }
                }
            })
            .detach();
        });
}

/// App id and .desktop file name. Matches the macOS bundle id.
const APP_ID: &str = "com.solutionscay.disk-monitor";

fn window_icon() -> Option<Arc<image::RgbaImage>> {
    let png = include_bytes!("../assets/icons/png/disk-monitor-256.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()
        .map(|img| Arc::new(img.to_rgba8()))
}

fn open_monitor_window(
    cx: &mut App,
    shared: Arc<Mutex<SharedMonitor>>,
    window_slot: WindowSlot,
) {
    let (w, h) = window_size();
    let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(620.0), px(480.0))),
        window_background: WindowBackgroundAppearance::Transparent,
        // Wayland desktops find the icon through the .desktop file with this name.
        app_id: Some(APP_ID.to_string()),
        // X11 takes the icon from the window itself.
        icon: window_icon(),
        ..TitleBar::window_options()
    };

    let shared_close = shared.clone();
    let slot_close = window_slot.clone();
    let open_task = gpui_kit::open_window(options, cx, move |window, cx| {
        window.on_window_should_close(cx, move |_window, cx| {
            // No window: the timer stops redrawing.
            if let Ok(mut slot) = slot_close.lock() {
                *slot = None;
            }
            let keep_bg = shared_close
                .lock()
                .map(|g| g.config.run_in_background)
                .unwrap_or(true);
            if !keep_bg {
                cx.quit();
            }
            true
        });
        cx.new(|cx| DiskMonitorView::new(shared.clone(), window, cx))
    });

    cx.spawn(async move |_cx| {
        if let Ok(pair) = open_task.await {
            *window_slot.lock().unwrap() = Some(pair);
        }
    })
    .detach();
}

/// Delivers desktop notifications on a dedicated thread so a slow or blocked notification
/// backend (for example a macOS system dialog) can never hold the shared state lock or stall
/// the scanner and the UI.
fn spawn_notifier(shared: Arc<Mutex<SharedMonitor>>) -> mpsc::Sender<AlertEvent> {
    let (tx, rx) = mpsc::channel::<AlertEvent>();
    thread::Builder::new()
        .name("disk-monitor-notifier".into())
        .spawn(move || {
            alerts::init_desktop_notifications();
            for event in rx {
                // No lock is held while the notification is shown.
                let shown =
                    alerts::send_desktop_notification(&event.title, &event.detail, event.severity);
                if shown && let Ok(mut guard) = shared.lock() {
                    guard.alerts.mark_notified(&event.id, event.timestamp);
                    guard.bump();
                }
            }
        })
        .expect("failed to spawn notifier thread");
    tx
}

/// Demo mode: answer every scan request with the made-up snapshot for the current config,
/// so settings changed in the window (a disk's watch, a threshold) show up.
fn spawn_demo_scanner(shared: Arc<Mutex<SharedMonitor>>, scan_rx: mpsc::Receiver<ScanRequest>) {
    thread::Builder::new()
        .name("disk-monitor-demo".into())
        .spawn(move || {
            let mut first = true;
            loop {
                if let Ok(mut guard) = shared.lock() {
                    let snapshot = demo::snapshot(&guard.config);
                    let state = &mut *guard;
                    let fired = state.alerts.evaluate(&snapshot, &state.config);
                    for ev in fired {
                        state.alerts.mark_notified(&ev.id, ev.timestamp);
                    }
                    if first {
                        // Older entries, so the Alerts tab has some history.
                        state.alerts.seed_demo_history();
                        first = false;
                    }
                    state.snapshot = Some(Arc::new(snapshot));
                    state.scanning = false;
                    state.scan_started_at = None;
                    state.bump();
                }
                if scan_rx.recv().is_err() {
                    break;
                }
            }
        })
        .expect("failed to spawn demo thread");
}

fn spawn_background_scanner(
    shared: Arc<Mutex<SharedMonitor>>,
    scan_rx: mpsc::Receiver<ScanRequest>,
    notify_tx: mpsc::Sender<AlertEvent>,
    config_jobs: mpsc::Sender<ConfigJob>,
) {
    thread::Builder::new()
        .name("disk-monitor-scanner".into())
        .spawn(move || {
            // Work to do. Kept apart, so a Docker result never stands in for a manual or
            // config scan, and a scan or reclassify never drops a Docker result.
            let mut pending = PendingScan {
                scan: true,
                ..Default::default()
            };
            let mut last_scan = std::time::Instant::now();
            // The newest Docker refresh that the snapshot already contains.
            let mut docker_used: Option<chrono::DateTime<chrono::Local>> = None;
            loop {
                let work = std::mem::take(&mut pending);
                let mut scanned = false;
                if work.scan {
                    scanned = true;
                } else if work.reclassify {
                    // New thresholds or watches: reuse the last measurements. Scan only
                    // if there are none, or an enabled target has none.
                    scanned = !reclassify_last_scan(&shared, &notify_tx);
                }
                if scanned {
                    // The walk reads the Docker cache: whatever is in it now is used.
                    docker_used = disk_monitor::docker::read_cache().checked_at;
                    run_full_scan(&shared, &notify_tx, &config_jobs);
                    last_scan = std::time::Instant::now();
                } else if let Some(id) = work.docker
                    && docker_used.is_none_or(|used| id > used)
                    && apply_docker_refresh(&shared, &notify_tx)
                {
                    docker_used = Some(id);
                }

                let interval = shared
                    .lock()
                    .map(|g| g.config.scan_interval_minutes.max(1) * 60)
                    .unwrap_or(900);
                let wait = (last_scan + Duration::from_secs(interval))
                    .saturating_duration_since(std::time::Instant::now());
                match scan_rx.recv_timeout(wait) {
                    Ok(first) => {
                        pending.add(first);
                        for request in scan_rx.try_iter() {
                            pending.add(request);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => pending.scan = true,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("failed to spawn scanner thread");
}

/// Requests waiting for the scanner thread.
#[derive(Default)]
struct PendingScan {
    scan: bool,
    reclassify: bool,
    /// The newest Docker refresh id received.
    docker: Option<chrono::DateTime<chrono::Local>>,
}

impl PendingScan {
    fn add(&mut self, request: ScanRequest) {
        match request {
            ScanRequest::Scan => self.scan = true,
            ScanRequest::Reclassify => self.reclassify = true,
            // The wait is computed again after every wake-up.
            ScanRequest::Reschedule => {}
            ScanRequest::Docker(id) => {
                self.docker = Some(self.docker.map_or(id, |d| d.max(id)));
            }
        }
    }
}

/// Put the newest Docker refresh result into the Docker targets of the last snapshot and
/// publish it. No walk. Returns false if there is no snapshot yet (the first scan will read
/// the result).
fn apply_docker_refresh(
    shared: &Arc<Mutex<SharedMonitor>>,
    notify_tx: &mpsc::Sender<AlertEvent>,
) -> bool {
    let (cfg, snapshot) = {
        let guard = shared.lock().unwrap();
        (guard.config.clone(), guard.snapshot.clone())
    };
    let Some(mut snapshot) = snapshot.as_deref().cloned() else {
        return false;
    };
    let cache = disk_monitor::docker::read_cache();
    if disk_monitor::scanner::apply_docker_cache(&mut snapshot, &cfg, &cache, Some(SCAN_HITS)) {
        publish_snapshot(shared, notify_tx, snapshot);
    }
    true
}

/// Largest paths kept per target in the app's snapshot.
const SCAN_HITS: usize = 25;

/// Walk the disks and targets with the newest settings, then publish the result.
fn run_full_scan(
    shared: &Arc<Mutex<SharedMonitor>>,
    notify_tx: &mpsc::Sender<AlertEvent>,
    config_jobs: &mpsc::Sender<ConfigJob>,
) {
    // Scan with the newest settings: the worker reloads a changed file first.
    monitor::reload_config_and_wait(config_jobs);
    let cfg = {
        let mut guard = shared.lock().unwrap();
        guard.scanning = true;
        guard.scan_started_at = Some(std::time::Instant::now());
        guard.bump();
        guard.config.clone()
    };

    // Docker storage needs the daemon, which can be slow: measure it in the background.
    // The result updates only the Docker targets (ScanRequest::Docker), never all of them.
    if docker_needs_daemon(&cfg) {
        let requests = shared.lock().unwrap().scan_trigger.clone();
        disk_monitor::docker::refresh_in_background(disk_monitor::docker::MAX_AGE, move |cache| {
            let id = cache.checked_at.unwrap_or_else(chrono::Local::now);
            let _ = requests.send(ScanRequest::Docker(id));
        });
    }

    let snapshot = run_scan_with_options(
        &cfg,
        ScanOptions {
            max_hits_per_target: Some(SCAN_HITS),
        },
    );
    publish_snapshot(shared, notify_tx, snapshot);
}

/// Apply the current settings to the last measurements and publish them. Returns false if
/// that is not possible and a full scan is needed.
fn reclassify_last_scan(
    shared: &Arc<Mutex<SharedMonitor>>,
    notify_tx: &mpsc::Sender<AlertEvent>,
) -> bool {
    let (cfg, snapshot) = {
        let guard = shared.lock().unwrap();
        (guard.config.clone(), guard.snapshot.clone())
    };
    let Some(mut snapshot) = snapshot.as_deref().cloned() else {
        return false;
    };
    if !disk_monitor::scanner::reclassify(&mut snapshot, &cfg) {
        return false;
    }
    publish_snapshot(shared, notify_tx, snapshot);
    true
}

/// Save the snapshot to the cache, evaluate alerts, and update the window and the tray.
fn publish_snapshot(
    shared: &Arc<Mutex<SharedMonitor>>,
    notify_tx: &mpsc::Sender<AlertEvent>,
    snapshot: ScanSnapshot,
) {
    let _ = save_latest_snapshot(&snapshot);

    // The tray call can block (ksni talks to D-Bus), so make it without the lock.
    let (to_notify, tray, tray_summary, tray_severity) = {
        let mut guard = shared.lock().unwrap();
        let state = &mut *guard;
        let fired = state.alerts.evaluate(&snapshot, &state.config);
        let (tray_severity, tray_alerts) = alerts::tray_status(&snapshot, &state.config);
        let tray_summary = format_tray_summary(&snapshot, tray_severity, tray_alerts);
        let tray = state.tray.clone();
        state.snapshot = Some(Arc::new(snapshot));
        state.scanning = false;
        state.scan_started_at = None;
        state.bump();
        let fired = if state.config.desktop_notifications {
            fired
        } else {
            Vec::new()
        };
        (fired, tray, tray_summary, tray_severity)
    };

    if let Some(tray) = tray {
        tray.update(tray_summary, tray_severity);
    }

    // Hand notifications off only after the shared lock is released.
    for event in to_notify {
        let _ = notify_tx.send(event);
    }
}

/// True if an enabled target watches the Docker root and only the daemon can measure it.
fn docker_needs_daemon(cfg: &disk_monitor::config::AppConfig) -> bool {
    cfg.targets.iter().filter(|t| t.enabled).any(|t| match &t.kind {
        disk_monitor::config::WatchKind::Paths { paths } => paths.iter().any(|p| {
            disk_monitor::docker::needs_daemon(std::path::Path::new(p))
        }),
        _ => false,
    })
}

fn format_tray_summary(snap: &ScanSnapshot, severity: Severity, alerts: usize) -> String {
    let watched = format_bytes(snap.total_watched_bytes());
    match severity {
        Severity::Ok => format!("All clear · {watched} watched"),
        Severity::Warning => format!("{alerts} warning(s) · {watched} watched"),
        Severity::Critical => format!("{alerts} critical alert(s) · {watched} watched"),
    }
}

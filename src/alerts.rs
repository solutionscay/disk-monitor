use disk_monitor::config::AppConfig;
use disk_monitor::scanner::{ScanSnapshot, Severity, display_path, format_bytes};
use chrono::{DateTime, Local};
use notify_rust::{Notification, Urgency};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct AlertEvent {
    pub id: String,
    pub timestamp: DateTime<Local>,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub notified: bool,
}

#[derive(Debug, Clone)]
struct AlertRecord {
    last_severity: Severity,
    last_notified_at: Instant,
}

/// Evaluates scan snapshots against thresholds, throttles repeat desktop notifications,
/// and records recent alert history.
#[derive(Debug, Default)]
pub struct AlertEngine {
    seen: HashMap<String, AlertRecord>,
    history: Vec<AlertEvent>,
}

impl AlertEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn history(&self) -> &[AlertEvent] {
        &self.history
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// Evaluate a new scan snapshot and record new/escalated/cooled-down alerts.
    ///
    /// Returns the alerts that just fired. This never sends desktop notifications itself:
    /// the caller hands the returned events to the notifier thread (see
    /// [`send_desktop_notification`]) after it releases any shared lock, so a slow or stuck
    /// notification backend can never block the UI.
    pub fn evaluate(&mut self, snapshot: &ScanSnapshot, config: &AppConfig) -> Vec<AlertEvent> {
        let now = Instant::now();
        let cooldown = Duration::from_secs(config.alert_cooldown_minutes.saturating_mul(60));
        let mut active_ids = std::collections::HashSet::new();
        let mut newly_emitted = Vec::new();

        for disk in &snapshot.disks {
            if disk.severity == Severity::Ok {
                continue;
            }
            let key = format!("disk:{}", disk.mount_point);
            active_ids.insert(key.clone());
            let label = match disk.severity {
                Severity::Critical => "Critical disk space",
                Severity::Warning => "Low disk space",
                Severity::Ok => unreachable!(),
            };
            let title = format!("{label}: {} ({:.1}%)", disk.mount_point, disk.used_percent);
            let detail = format!(
                "{} free of {} ({} used)",
                format_bytes(disk.available_bytes),
                format_bytes(disk.total_bytes),
                format_bytes(disk.used_bytes),
            );
            if let Some(ev) = self.record_alert(
                key,
                disk.severity,
                title,
                detail,
                now,
                cooldown,
            ) {
                newly_emitted.push(ev);
            }
        }

        for target in &snapshot.targets {
            if !target.enabled || target.severity == Severity::Ok {
                continue;
            }
            let key = format!("target:{}", target.id);
            active_ids.insert(key.clone());
            let label = match target.severity {
                Severity::Critical => "Large cleanup target",
                Severity::Warning => "Watch target threshold exceeded",
                Severity::Ok => unreachable!(),
            };
            let title = format!("{label}: {}", target.name);
            let top_hint = target
                .top_hits
                .first()
                .map(|h| {
                    format!(
                        " Largest: {} ({})",
                        display_path(&h.path),
                        format_bytes(h.bytes)
                    )
                })
                .unwrap_or_default();
            let detail = format!(
                "{} used (threshold {:.1} GB across {} location{}).{}",
                format_bytes(target.total_bytes),
                target.threshold_gb.unwrap_or_default(),
                target.match_count,
                if target.match_count == 1 { "" } else { "s" },
                top_hint
            );
            // With target notifications off, the alert is kept in the history (shown as not
            // notified) but is not sent.
            if let Some(ev) = self.record_alert(
                key,
                target.severity,
                title,
                detail,
                now,
                cooldown,
            ) && config.target_notifications
            {
                newly_emitted.push(ev);
            }
        }

        // Clear resolved alerts so if they cross the threshold again later they notify immediately.
        self.seen.retain(|k, _| active_ids.contains(k));

        newly_emitted
    }

    #[allow(clippy::too_many_arguments)]
    fn record_alert(
        &mut self,
        key: String,
        severity: Severity,
        title: String,
        detail: String,
        now: Instant,
        cooldown: Duration,
    ) -> Option<AlertEvent> {
        let should_trigger = match self.seen.get(&key) {
            None => true,
            Some(prev) => {
                severity > prev.last_severity
                    || now.duration_since(prev.last_notified_at) >= cooldown
            }
        };

        if !should_trigger {
            return None;
        }

        self.seen.insert(
            key.clone(),
            AlertRecord {
                last_severity: severity,
                last_notified_at: now,
            },
        );

        let event = AlertEvent {
            id: key,
            timestamp: Local::now(),
            severity,
            title,
            detail,
            notified: false,
        };
        self.history.insert(0, event.clone());
        if self.history.len() > 100 {
            self.history.truncate(100);
        }
        Some(event)
    }

    /// Demo mode only: add a few older, resolved entries to the history.
    pub fn seed_demo_history(&mut self) {
        let now = Local::now();
        let old = [
            (26, Severity::Critical, "Critical disk space: / (91.2%)", "87.5 GB free of 994.7 GB"),
            (27, Severity::Warning, "Low disk space: / (84.0%)", "159.2 GB free of 994.7 GB"),
            (
                50,
                Severity::Warning,
                "Watch target threshold exceeded: Rust target/",
                "24.1 GB used (threshold 10.0 GB across 13 locations).",
            ),
        ];
        for (hours, severity, title, detail) in old {
            self.history.push(AlertEvent {
                id: format!("demo:{hours}"),
                timestamp: now - chrono::Duration::hours(hours),
                severity,
                title: title.into(),
                detail: detail.into(),
                notified: true,
            });
        }
    }

    /// Mark a history entry as delivered once the notifier thread has shown it.
    pub fn mark_notified(&mut self, id: &str, timestamp: DateTime<Local>) {
        if let Some(ev) = self
            .history
            .iter_mut()
            .find(|ev| ev.id == id && ev.timestamp == timestamp)
        {
            ev.notified = true;
        }
    }
}

/// The state the tray shows: the worst severity and the number of active alerts among the
/// things that notify. With target notifications off, that is the disks only.
pub fn tray_status(snapshot: &ScanSnapshot, config: &AppConfig) -> (Severity, usize) {
    if config.target_notifications {
        return (snapshot.worst_severity(), snapshot.active_alert_count());
    }
    let alerting = snapshot.disks.iter().filter(|d| d.severity != Severity::Ok);
    (
        alerting.clone().map(|d| d.severity).max().unwrap_or(Severity::Ok),
        alerting.count(),
    )
}

/// Bundle identifier used for macOS notifications (matches `Disk Monitor.app`).
#[cfg(target_os = "macos")]
const MACOS_BUNDLE_ID: &str = "com.solutionscay.disk-monitor";

/// One-time setup for desktop notifications. Call it before the first notification,
/// off the UI thread.
///
/// On macOS, notify-rust otherwise resolves the sending app with an AppleScript lookup of an
/// app named `use_default`. That lookup makes macOS show a modal "Choose Application" dialog
/// and blocks until the user answers it. Setting the application first skips the lookup for
/// the rest of the process, even if the bundle id is not registered (for example when the
/// bare binary runs via `cargo run`). On other platforms this does nothing.
///
/// On macOS, inside `Disk Monitor.app`, notifications go through `UNUserNotificationCenter`
/// and this asks for permission once (it blocks until the user answers).
pub fn init_desktop_notifications() {
    #[cfg(target_os = "macos")]
    {
        if crate::macos_notify::available() {
            crate::macos_notify::init();
        } else if let Err(err) = notify_rust::set_application(MACOS_BUNDLE_ID) {
            eprintln!("disk-monitor: notifications will use the default sender: {err}");
        }
    }
}

pub fn send_desktop_notification(title: &str, body: &str, severity: Severity) -> bool {
    #[cfg(target_os = "macos")]
    if crate::macos_notify::available() {
        let id = format!("disk-monitor-{}", Local::now().timestamp_nanos_opt().unwrap_or_default());
        return match crate::macos_notify::show(&id, title, body) {
            Ok(()) => true,
            Err(err) => {
                eprintln!("disk-monitor: notification not shown: {err}");
                false
            }
        };
    }
    let urgency = match severity {
        Severity::Critical => Urgency::Critical,
        Severity::Warning => Urgency::Normal,
        Severity::Ok => Urgency::Low,
    };
    let icon = match severity {
        Severity::Critical => "dialog-error",
        Severity::Warning => "dialog-warning",
        Severity::Ok => "drive-harddisk",
    };

    let mut notification = Notification::new();
    notification
        .appname("Disk Monitor")
        .summary(title)
        .body(body)
        .icon(icon);
    // `urgency` is only available on XDG (Linux/BSD) notification backends.
    #[cfg(all(unix, not(target_os = "macos")))]
    notification.urgency(urgency);
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let _ = urgency;
    notification.show().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use disk_monitor::scanner::{DiskReport, TargetReport};

    #[test]
    fn alert_engine_throttles_and_escalates() {
        let mut engine = AlertEngine::new();
        let mut cfg = AppConfig::default();
        cfg.desktop_notifications = false;
        cfg.alert_cooldown_minutes = 60;

        let make_snap = |sev: Severity, pct: f64| ScanSnapshot {
            scanned_at: Local::now(),
            duration_ms: 10,
            disks: vec![DiskReport {
                name: "/dev/nvme0n1".into(),
                mount_point: "/".into(),
                file_system: "ext4".into(),
                total_bytes: 100,
                available_bytes: 15,
                used_bytes: 85,
                used_percent: pct,
                severity: sev,
                watched: true,
                warn_percent: None,
                critical_percent: None,
            }],
            targets: vec![TargetReport {
                id: "rust-target".into(),
                name: "Rust target/".into(),
                category: "Build Artifacts".into(),
                description: String::new(),
                enabled: true,
                total_bytes: 0,
                threshold_bytes: Some(100),
                threshold_gb: Some(5.0),
                match_count: 0,
                top_hits: Vec::new(),
                severity: Severity::Ok,
                unreadable_count: 0,
                unreadable: Vec::new(),
            }],
            root_issues: Vec::new(),
        };

        // First warning triggers.
        let first = engine.evaluate(&make_snap(Severity::Warning, 85.0), &cfg);
        assert_eq!(first.len(), 1);

        // Immediate repeat warning is throttled.
        let second = engine.evaluate(&make_snap(Severity::Warning, 86.0), &cfg);
        assert!(second.is_empty());

        // Escalation to Critical triggers immediately.
        let third = engine.evaluate(&make_snap(Severity::Critical, 92.0), &cfg);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].severity, Severity::Critical);
    }

    #[test]
    fn evaluate_defers_delivery_to_mark_notified() {
        let mut engine = AlertEngine::new();
        let mut cfg = AppConfig::default();
        // Notifications enabled: evaluate must still not send them itself.
        cfg.desktop_notifications = true;

        let snap = ScanSnapshot {
            scanned_at: Local::now(),
            duration_ms: 1,
            disks: vec![DiskReport {
                name: "Macintosh HD".into(),
                mount_point: "/".into(),
                file_system: "apfs".into(),
                total_bytes: 100,
                available_bytes: 15,
                used_bytes: 85,
                used_percent: 85.0,
                severity: Severity::Warning,
                watched: true,
                warn_percent: None,
                critical_percent: None,
            }],
            targets: Vec::new(),
            root_issues: Vec::new(),
        };

        let fired = engine.evaluate(&snap, &cfg);
        assert_eq!(fired.len(), 1);
        assert!(!fired[0].notified);
        assert!(!engine.history()[0].notified);

        // A different timestamp must not match.
        engine.mark_notified(&fired[0].id, fired[0].timestamp - chrono::Duration::seconds(1));
        assert!(!engine.history()[0].notified);

        engine.mark_notified(&fired[0].id, fired[0].timestamp);
        assert!(engine.history()[0].notified);
    }

    /// With target notifications off, a target over its limit sends nothing and does not set
    /// the tray state, but a disk over its warning threshold still does.
    #[test]
    fn target_notifications_off_leaves_only_disks() {
        let snap = ScanSnapshot {
            scanned_at: Local::now(),
            duration_ms: 10,
            disks: vec![DiskReport {
                name: "/dev/nvme0n1".into(),
                mount_point: "/".into(),
                file_system: "ext4".into(),
                total_bytes: 100,
                available_bytes: 15,
                used_bytes: 85,
                used_percent: 85.0,
                severity: Severity::Warning,
                watched: true,
                warn_percent: Some(80),
                critical_percent: Some(90),
            }],
            targets: vec![TargetReport {
                id: "rust-target".into(),
                name: "Rust target/".into(),
                category: "Build Artifacts".into(),
                description: String::new(),
                enabled: true,
                total_bytes: 209 << 30,
                threshold_bytes: Some(40 << 30),
                threshold_gb: Some(40.0),
                match_count: 7,
                top_hits: Vec::new(),
                severity: Severity::Critical,
                unreadable_count: 0,
                unreadable: Vec::new(),
            }],
            root_issues: Vec::new(),
        };

        let mut cfg = AppConfig::default();
        cfg.target_notifications = false;
        let mut engine = AlertEngine::new();
        let fired = engine.evaluate(&snap, &cfg);
        assert_eq!(fired.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["disk:/"]);
        assert_eq!(tray_status(&snap, &cfg), (Severity::Warning, 1));
        // The target alert is still in the history, not notified.
        assert!(engine.history().iter().any(|e| e.id == "target:rust-target" && !e.notified));

        // The default: targets notify and set the tray state too.
        let cfg = AppConfig::default();
        let fired = AlertEngine::new().evaluate(&snap, &cfg);
        assert_eq!(fired.len(), 2);
        assert_eq!(tray_status(&snap, &cfg), (Severity::Critical, 2));
    }
}

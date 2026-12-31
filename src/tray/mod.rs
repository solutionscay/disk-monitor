//! The tray: a StatusNotifierItem on Linux (ksni), a menu bar item on macOS.

#[cfg(target_os = "macos")]
pub use macos::TrayController;
#[cfg(not(target_os = "macos"))]
pub use linux::TrayController;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    ScanNow,
    Quit,
}

/// What the tray is called on this platform, for UI text.
pub const TRAY_NAME: &str = if cfg!(target_os = "macos") {
    "menu bar"
} else {
    "tray"
};

#[cfg(not(target_os = "macos"))]
mod linux {
use super::TrayCommand;
use disk_monitor::scanner::Severity;
use ksni::blocking::TrayMethods;
use std::sync::mpsc::Sender;

macro_rules! tray_pngs {
    ($state:literal) => {
        [
            include_bytes!(concat!("../../assets/icons/png/tray-", $state, "-16.png")).as_slice(),
            include_bytes!(concat!("../../assets/icons/png/tray-", $state, "-22.png")).as_slice(),
            include_bytes!(concat!("../../assets/icons/png/tray-", $state, "-24.png")).as_slice(),
            include_bytes!(concat!("../../assets/icons/png/tray-", $state, "-32.png")).as_slice(),
            include_bytes!(concat!("../../assets/icons/png/tray-", $state, "-48.png")).as_slice(),
        ]
    };
}

/// The tray icon for a severity, at every size, in the ARGB32 (big-endian) format of the
/// StatusNotifierItem protocol. Decoded once.
fn tray_icons(severity: Severity) -> Vec<ksni::Icon> {
    use std::sync::LazyLock;
    fn decode(pngs: [&[u8]; 5]) -> Vec<ksni::Icon> {
        pngs.iter()
            .filter_map(|png| image::load_from_memory_with_format(png, image::ImageFormat::Png).ok())
            .map(|img| {
                let rgba = img.to_rgba8();
                let (width, height) = rgba.dimensions();
                let data = rgba
                    .pixels()
                    .flat_map(|p| [p[3], p[0], p[1], p[2]])
                    .collect();
                ksni::Icon {
                    width: width as i32,
                    height: height as i32,
                    data,
                }
            })
            .collect()
    }
    static OK: LazyLock<Vec<ksni::Icon>> = LazyLock::new(|| decode(tray_pngs!("ok")));
    static WARNING: LazyLock<Vec<ksni::Icon>> = LazyLock::new(|| decode(tray_pngs!("warning")));
    static CRITICAL: LazyLock<Vec<ksni::Icon>> =
        LazyLock::new(|| decode(tray_pngs!("critical")));
    match severity {
        Severity::Ok => OK.clone(),
        Severity::Warning => WARNING.clone(),
        Severity::Critical => CRITICAL.clone(),
    }
}

struct DiskMonitorTray {
    tx: Sender<TrayCommand>,
    status_line: String,
    severity: Severity,
}

impl ksni::Tray for DiskMonitorTray {
    fn id(&self) -> String {
        "disk-monitor".to_string()
    }

    fn title(&self) -> String {
        format!("Disk Monitor — {}", self.status_line)
    }

    // An empty icon name makes the tray host draw `icon_pixmap`: our own gauge icon, with
    // the arc color and fill showing the severity.
    fn icon_name(&self) -> String {
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        tray_icons(self.severity)
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayCommand::ShowWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: self.status_line.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open Disk Monitor".into(),
                icon_name: "drive-harddisk".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ShowWindow);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Scan Now".into(),
                icon_name: "view-refresh".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ScanNow);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct TrayController {
    handle: Option<ksni::blocking::Handle<DiskMonitorTray>>,
}

impl TrayController {
    pub fn spawn(tx: Sender<TrayCommand>) -> Self {
        let tray = DiskMonitorTray {
            tx,
            status_line: "Starting scan…".to_string(),
            severity: Severity::Ok,
        };
        let handle = tray.spawn().ok();
        Self { handle }
    }

    pub fn update(&self, status_line: String, severity: Severity) {
        if let Some(handle) = &self.handle {
            handle.update(move |tray| {
                tray.status_line = status_line;
                tray.severity = severity;
            });
        }
    }

    /// Nothing to do on Linux: ksni runs on its own thread.
    pub fn install_on_main_thread(&self) {}
    pub fn apply_pending(&self) {}
}
}

#[cfg(target_os = "macos")]
mod macos;

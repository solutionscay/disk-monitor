use disk_monitor::scanner::Severity;
use ksni::blocking::TrayMethods;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    ScanNow,
    Quit,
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

    fn icon_name(&self) -> String {
        match self.severity {
            Severity::Ok => "drive-harddisk".to_string(),
            Severity::Warning => "dialog-warning".to_string(),
            Severity::Critical => "dialog-error".to_string(),
        }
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
}

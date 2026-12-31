//! macOS menu bar item: a drive symbol that shows the worst severity, and a menu with the
//! status line, Open Disk Monitor, Scan Now and Quit.
//!
//! AppKit objects live on the main thread only. [`TrayController`] is shared with the
//! scanner thread, so `update` only stores the new state; the UI poll loop on the main
//! thread calls [`TrayController::apply_pending`] to show it.

use super::TrayCommand;
use disk_monitor::scanner::Severity;
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::mpsc::Sender;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength};
use objc2_foundation::NSString;

struct Pending {
    status_line: String,
    severity: Severity,
    dirty: bool,
}

pub struct TrayController {
    tx: Sender<TrayCommand>,
    pending: Mutex<Pending>,
}

/// The AppKit side, created and used on the main thread only.
struct StatusBarItem {
    item: Retained<NSStatusItem>,
    status: Retained<NSMenuItem>,
    _target: Retained<MenuTarget>,
}

thread_local! {
    static ITEM: RefCell<Option<StatusBarItem>> = const { RefCell::new(None) };
}

struct TargetIvars {
    tx: Mutex<Sender<TrayCommand>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and MenuTarget has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DiskMonitorMenuTarget"]
    #[ivars = TargetIvars]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(openWindow:))]
        fn open_window(&self, _sender: Option<&AnyObject>) {
            self.send(TrayCommand::ShowWindow);
        }

        #[unsafe(method(scanNow:))]
        fn scan_now(&self, _sender: Option<&AnyObject>) {
            self.send(TrayCommand::ScanNow);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            self.send(TrayCommand::Quit);
        }
    }
);

impl MenuTarget {
    fn new(tx: Sender<TrayCommand>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars { tx: Mutex::new(tx) });
        // SAFETY: NSObject's init on a newly allocated object.
        unsafe { msg_send![super(this), init] }
    }

    fn send(&self, cmd: TrayCommand) {
        if let Ok(tx) = self.ivars().tx.lock() {
            let _ = tx.send(cmd);
        }
    }
}

impl TrayController {
    pub fn spawn(tx: Sender<TrayCommand>) -> Self {
        Self {
            tx,
            pending: Mutex::new(Pending {
                status_line: "Starting scan…".to_string(),
                severity: Severity::Ok,
                dirty: true,
            }),
        }
    }

    pub fn update(&self, status_line: String, severity: Severity) {
        if let Ok(mut p) = self.pending.lock() {
            p.status_line = status_line;
            p.severity = severity;
            p.dirty = true;
        }
    }

    /// Creates the menu bar item. Call once on the main thread.
    pub fn install_on_main_thread(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        ITEM.with(|slot| {
            if slot.borrow().is_some() {
                return;
            }
            let target = MenuTarget::new(self.tx.clone(), mtm);
            let menu = NSMenu::new(mtm);
            // Keep items enabled by their own flag, not by responder-chain validation.
            menu.setAutoenablesItems(false);

            let status = menu_item("Starting scan…", None, None, mtm);
            status.setEnabled(false);
            menu.addItem(&status);
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            for (title, action, key) in [
                ("Open Disk Monitor", sel!(openWindow:), "o"),
                ("Scan Now", sel!(scanNow:), "r"),
            ] {
                let item = menu_item(title, Some(action), Some(key), mtm);
                // SAFETY: the target outlives the item (kept in ITEM for the process).
                unsafe { item.setTarget(Some(&target)) };
                menu.addItem(&item);
            }
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            let quit = menu_item("Quit Disk Monitor", Some(sel!(quit:)), Some("q"), mtm);
            // SAFETY: as above.
            unsafe { quit.setTarget(Some(&target)) };
            menu.addItem(&quit);

            let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            item.setMenu(Some(&menu));
            *slot.borrow_mut() = Some(StatusBarItem {
                item,
                status,
                _target: target,
            });
        });
        self.apply_pending();
    }

    /// Shows the latest status. Call on the main thread; does nothing elsewhere.
    pub fn apply_pending(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let (line, severity) = {
            let Ok(mut p) = self.pending.lock() else {
                return;
            };
            if !p.dirty {
                return;
            }
            p.dirty = false;
            (p.status_line.clone(), p.severity)
        };
        ITEM.with(|slot| {
            let slot = slot.borrow();
            let Some(bar) = slot.as_ref() else {
                return;
            };
            bar.status.setTitle(&NSString::from_str(&line));
            if let Some(button) = bar.item.button(mtm) {
                let (symbol, fallback) = match severity {
                    Severity::Ok => ("internaldrive", "Disk"),
                    Severity::Warning => ("exclamationmark.triangle", "Disk !"),
                    Severity::Critical => ("exclamationmark.octagon.fill", "Disk !!"),
                };
                let tip = NSString::from_str(&format!("Disk Monitor: {line}"));
                button.setToolTip(Some(&tip));
                match NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(symbol),
                    Some(&tip),
                ) {
                    Some(image) => {
                        image.setTemplate(true);
                        button.setImage(Some(&image));
                        button.setTitle(&NSString::from_str(""));
                    }
                    None => {
                        button.setImage(None);
                        button.setTitle(&NSString::from_str(fallback));
                    }
                }
            }
        });
    }
}

fn menu_item(
    title: &str,
    action: Option<Sel>,
    key: Option<&str>,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    // SAFETY: a plain menu item; the action selector, when given, is implemented by the
    // target set on it.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key.unwrap_or("")),
        )
    }
}

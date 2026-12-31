//! macOS desktop notifications through `UNUserNotificationCenter`.
//!
//! notify-rust uses the old `NSUserNotificationCenter`, which never asks for permission;
//! current macOS refuses its messages for a signed app that has no permission. This module
//! asks once and then posts requests. It needs a `.app` bundle with an identifier: a bare
//! binary (`cargo run`) would stop on the first call, so every entry checks [`available`].

use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationSound,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

/// How long to wait for the user to answer the permission prompt.
const PERMISSION_WAIT: Duration = Duration::from_secs(600);
/// How long to wait for the notification center to accept a request.
const ADD_WAIT: Duration = Duration::from_secs(10);

/// True when this process is a `.app` bundle with an identifier.
pub fn available() -> bool {
    static BUNDLED: OnceLock<bool> = OnceLock::new();
    *BUNDLED.get_or_init(|| {
        let bundle = NSBundle::mainBundle();
        bundle.bundleIdentifier().is_some() && bundle.bundlePath().to_string().ends_with(".app")
    })
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Delegate has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "DiskMonitorNotifyDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// Shows the banner while Disk Monitor is the active app too.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }
    }
);

/// Sets the delegate (the center keeps only a weak reference, so it lives as long as the
/// process) and asks for permission once. Blocks until the user answers; call it off the
/// UI thread. Returns whether notifications are allowed.
pub fn init() -> bool {
    static GRANTED: OnceLock<bool> = OnceLock::new();
    *GRANTED.get_or_init(|| {
        if !available() {
            return false;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        // SAFETY: NSObject's init on a newly allocated object.
        let delegate: Retained<Delegate> =
            unsafe { msg_send![super(Delegate::alloc().set_ivars(())), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        std::mem::forget(delegate);

        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(Some(tx));
        let answer = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
            if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
                let _ = tx.send(granted.as_bool());
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &answer,
        );
        let granted = rx.recv_timeout(PERMISSION_WAIT).unwrap_or(false);
        if !granted {
            eprintln!(
                "disk-monitor: notifications are not allowed. Turn them on in System Settings > Notifications > Disk Monitor."
            );
        }
        granted
    })
}

/// Posts one notification. Returns an error when notifications are not allowed or the
/// center refuses the request.
pub fn show(id: &str, title: &str, body: &str) -> Result<(), String> {
    if !init() {
        return Err("notifications are not allowed".into());
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(id),
        &content,
        None,
    );

    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(Some(tx));
    let added = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: the center passes null or a valid NSError.
        let result = match unsafe { error.as_ref() } {
            None => Ok(()),
            Some(e) => Err(e.localizedDescription().to_string()),
        };
        if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
            let _ = tx.send(result);
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, Some(&added));
    rx.recv_timeout(ADD_WAIT)
        .unwrap_or_else(|_| Err("no answer from the notification center".into()))
}

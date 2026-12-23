//! macOS: `UNUserNotificationCenter`. A delivered notification is removed by
//! its identifier (derived from the request id) when its request ends or the
//! app comes to the front, and a click on it calls
//! `activate_pending_request`. Without a bundle identifier (`cargo run`, dev
//! builds) the center cannot be used (the OS aborts), so the plugin backend
//! shows the notification instead.

use std::sync::atomic::{AtomicBool, Ordering};

use app_logic::pending_request_notifier::PendingRequestId;
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use tauri::AppHandle;

use super::activate_pending_request;
use super::center::{request_id, Center, CenterBackend};
use super::desktop::PluginBackend;
use super::{text, NotificationBackend};
use crate::background_tasks::app_scope;

/// The backend of the app: the notification center when the app has a bundle
/// identifier, else the plugin.
pub(super) fn backend(app: &AppHandle, plugin: PluginBackend) -> Box<dyn NotificationBackend> {
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        tracing::warn!("no bundle identifier, using the plugin backend for notifications");
        return Box::new(plugin);
    }
    let delegate = Delegate::new(app.clone());
    UNUserNotificationCenter::currentNotificationCenter()
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center holds its delegate weakly; this one lives as long as the app.
    std::mem::forget(delegate);
    Box::new(CenterBackend::new(SystemCenter::default()))
}

struct SystemCenter {
    /// The denial was logged already.
    denied_logged: std::sync::Arc<AtomicBool>,
}

impl Default for SystemCenter {
    fn default() -> Self {
        Self {
            denied_logged: std::sync::Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Center for SystemCenter {
    fn request_authorization(&self) {
        let logged = self.denied_logged.clone();
        let handler = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
            // Once per run, without content (Spec 0094); the request flow and
            // the Dock bounce are not affected.
            if !granted.as_bool() && !logged.swap(true, Ordering::Relaxed) {
                tracing::warn!("notification authorization was not granted");
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &handler,
            );
    }

    fn add(&self, identifier: &str, title: &str, body: &str) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(&text::body_for_platform(body)));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(identifier),
            &content,
            None,
        );
        let handler = RcBlock::new(|error: *mut NSError| {
            if !error.is_null() {
                tracing::warn!("a pending request notification could not be shown");
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&handler));
    }

    fn remove(&self, identifiers: &[String]) {
        let ids: Vec<Retained<NSString>> = identifiers
            .iter()
            .map(|id| NSString::from_str(id))
            .collect();
        let ids = NSArray::from_retained_slice(&ids);
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removeDeliveredNotificationsWithIdentifiers(&ids);
        center.removePendingNotificationRequestsWithIdentifiers(&ids);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SmartSshPendingRequestNotificationDelegate"]
    #[ivars = AppHandle]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// In the foreground the user sees the request in the app: show nothing.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion_handler.call((UNNotificationPresentationOptions(0),));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive_response(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &DynBlock<dyn Fn()>,
        ) {
            // SAFETY: a constant of the framework.
            #[expect(unsafe_code, reason = "reads an extern static of the framework")]
            let default_action = unsafe { UNNotificationDefaultActionIdentifier };
            if *response.actionIdentifier() == *default_action {
                let identifier = response.notification().request().identifier().to_string();
                if let Some(id) = request_id(&identifier) {
                    self.activate(id);
                }
            }
            completion_handler.call(());
        }
    }
);

impl Delegate {
    #[expect(unsafe_code, reason = "msg_send! of NSObject's init")]
    fn new(app: AppHandle) -> Retained<Self> {
        let this = Self::alloc().set_ivars(app);
        // SAFETY: `NSObject`'s designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    /// Callbacks arrive on the main thread: the work goes to the runtime.
    fn activate(&self, id: PendingRequestId) {
        let app = self.ivars().clone();
        let scope = app_scope(&app);
        let started = scope.spawn("pending-request-notification-click", async move {
            activate_pending_request(&app, id);
        });
        if !started {
            tracing::warn!(request = %id, "a pending request notification click is not handled");
        }
    }
}

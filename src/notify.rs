//! macOS notifications, for when Gerb is in the background: a reply is
//! ready, a turn failed, or the agent waits for an approval. Clicking one
//! brings Gerb forward on that chat.

use std::sync::atomic::{AtomicU64, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread};
use objc2_foundation::NSString;
use objc2_user_notifications::*;

/// The chat a clicked notification was about, plus one; 0 for none.
static CLICKED: AtomicU64 = AtomicU64::new(0);

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `Listener` has no `Drop`.
    #[unsafe(super = NSObject)]
    struct Listener;

    unsafe impl NSObjectProtocol for Listener {}

    unsafe impl UNUserNotificationCenterDelegate for Listener {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &block2::DynBlock<dyn Fn()>,
        ) {
            let id = response.notification().request().identifier().to_string();
            // "chat-<id>-<n>"
            if let Some(chat) = id.split('-').nth(1).and_then(|c| c.parse::<u64>().ok()) {
                CLICKED.store(chat + 1, Ordering::Relaxed);
            }
            completion.call(());
        }

        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // In front, Gerb shows its own toast instead.
            completion.call((UNNotificationPresentationOptions::empty(),));
        }
    }
);

thread_local! {
    static LISTENER: std::cell::OnceCell<Retained<Listener>> = const { std::cell::OnceCell::new() };
}

/// Asks once for permission to notify, and listens for clicks.
pub fn start() {
    // Notifications need a real app bundle; a bare binary (tests, cargo
    // run) has none, and the call would throw.
    let bundled = objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .is_some();
    if !bundled {
        return;
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();
    LISTENER.with(|cell| {
        let listener = cell.get_or_init(|| {
            let this = Listener::alloc().set_ivars(());
            unsafe { msg_send![super(this), init] }
        });
        center.setDelegate(Some(ProtocolObject::from_ref(&**listener)));
    });
    let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
    center.requestAuthorizationWithOptions_completionHandler(
        options,
        &block2::RcBlock::new(|_granted, _error| {}),
    );
}

/// Posts a notification about a chat.
pub fn post(chat: u64, title: &str, body: &str) {
    if objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .is_none()
    {
        return;
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    // One thread per chat in Notification Center.
    content.setThreadIdentifier(&NSString::from_str(&format!("chat-{chat}")));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&format!("chat-{chat}-{n}")),
        &content,
        None,
    );
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, None);
}

/// The chat whose notification was clicked since the last call.
pub fn clicked() -> Option<u64> {
    match CLICKED.swap(0, Ordering::Relaxed) {
        0 => None,
        chat => Some(chat - 1),
    }
}

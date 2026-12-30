//! macOS' notification centre. It is there only for a program in a bundle: for another one the first question to it would
//! end the process. macOS asks the user once whether Asya Drive may show any.
#![allow(
    unsafe_code,
    reason = "Apple's own calls; the standard library has none for these"
)]

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, PoisonError, mpsc as wait},
    time::Duration,
};

use block2::{DynBlock, RcBlock};
use objc2::{
    AnyThread as _, DefinedClass as _, define_class, msg_send,
    rc::Retained,
    runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{NSArray, NSBundle, NSError, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
    UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tokio::sync::mpsc;

use crate::{
    Unavailable,
    board::{Answers, Board, Screen, Text},
    notifications::{Activated, Notification, NotificationKey, Pressed},
};

const SERVICE: &str = "macOS' notifications";
/// What macOS gives back for the button.
const BUTTON: &str = "button";
/// How long macOS may take to say that it has one: less than the caller waits.
const LONGEST: Duration = Duration::from_secs(8);

/// Shows notifications until it is dropped. Those on the screen then stay there, and pressing
/// them does nothing any more: call [`Notifications::withdraw_all`] before quitting.
pub struct Notifications(Board<Center>);

impl fmt::Debug for Notifications {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Notifications")
    }
}

impl Notifications {
    /// Starts. Nothing is asked of macOS, or of the user, before the first notification.
    #[must_use]
    pub fn start() -> (Self, mpsc::Receiver<Activated>) {
        let (board, answers) = Board::new(Center::default());
        (Self(board), answers)
    }

    /// Shows `notification` under `key`, in place of the one shown there before.
    ///
    /// # Errors
    ///
    /// [`Unavailable`] when macOS shows none. The window shows everything too, so there is nothing else to try.
    pub async fn show(
        &self,
        key: NotificationKey,
        notification: Notification,
    ) -> Result<(), Unavailable> {
        self.0.show(key, &notification).await
    }

    /// Takes the notification under `key` off the screen, if it is there: what it says is settled.
    ///
    /// # Errors
    ///
    /// [`Unavailable`] when it could not be asked for.
    pub async fn withdraw(&self, key: NotificationKey) -> Result<(), Unavailable> {
        self.0.withdraw(key).await
    }

    /// Takes every notification off the screen, before the daemon quits.
    pub async fn withdraw_all(&self) {
        self.0.withdraw_all().await;
    }
}

/// Where the answers go, by the notifications' tags.
type Waiting = Arc<Mutex<HashMap<String, Answers>>>;

define_class!(
    // SAFETY: `NSObject` asks nothing of what is made from it, and this has no `Drop` of its own.
    #[unsafe(super(NSObject))]
    #[name = "AsyaDriveNotificationDelegate"]
    #[ivars = Waiting]
    struct Listener;

    // SAFETY: `NSObjectProtocol` asks for nothing more.
    unsafe impl NSObjectProtocol for Listener {}

    // SAFETY: both have the shape that Apple's header gives them, and call the handler once.
    unsafe impl UNUserNotificationCenterDelegate for Listener {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotification,
            handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // Whether to show one while the window is in front was decided before.
            handler
                .call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            handler: &DynBlock<dyn Fn()>,
        ) {
            let tag = response.notification().request().identifier().to_string();
            let answers = lock(self.ivars()).remove(&tag);
            if let Some(answers) = answers {
                let action = response.actionIdentifier();
                // SAFETY: Apple's own constants, there for as long as the program is.
                let (itself, dismissed) = unsafe {
                    (
                        UNNotificationDefaultActionIdentifier,
                        UNNotificationDismissActionIdentifier,
                    )
                };
                if &*action == dismissed {
                    answers.closed();
                } else if &*action == itself {
                    answers.pressed(Pressed::Notification);
                } else if action.to_string() == BUTTON {
                    answers.pressed(Pressed::Button);
                }
                // macOS takes it away with the answer.
                answers.closed();
            }
            handler.call(());
        }
    }
);

fn lock(waiting: &Waiting) -> std::sync::MutexGuard<'_, HashMap<String, Answers>> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What was set up with the first notification.
struct Ready {
    /// The centre does not keep it.
    _listener: Retained<Listener>,
    /// The buttons it knows, which it has to before a notification has one.
    buttons: Vec<String>,
}

// SAFETY: all that a `Listener` holds is a lock behind an `Arc`, and it may be let go on any thread.
unsafe impl Send for Ready {}

#[derive(Default)]
struct Center {
    waiting: Waiting,
    ready: Mutex<Option<Ready>>,
}

impl Screen for Center {
    fn show(&self, tag: &str, text: &Text, answers: Answers) -> Result<(), Unavailable> {
        let center = self.center(text.button.as_deref())?;
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&text.title));
        content.setBody(&NSString::from_str(&text.body));
        if let Some(button) = &text.button {
            content.setCategoryIdentifier(&NSString::from_str(button));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(tag),
            &content,
            None,
        );
        let before = lock(&self.waiting).insert(tag.to_owned(), answers);
        let (sender, said) = wait::channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: macOS gives an error or nothing, for the length of this call.
            let code = unsafe { error.as_ref() }.map(NSError::code);
            // Nobody waits any more: nobody is to be told.
            let _ = sender.send(code);
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
        let result = match said.recv_timeout(LONGEST) {
            Ok(None) => return Ok(()),
            // The number alone: a text of macOS' could hold what was to be shown.
            Ok(Some(code)) => Unavailable::Refused {
                service: SERVICE,
                error: code.to_string(),
            },
            Err(_) => Unavailable::NotAnswering { service: SERVICE },
        };
        // What was there before is still what the user sees.
        let mut waiting = lock(&self.waiting);
        match before {
            Some(before) => waiting.insert(tag.to_owned(), before),
            None => waiting.remove(tag),
        };
        Err(result)
    }

    fn remove(&self, tag: &str) -> Result<(), Unavailable> {
        lock(&self.waiting).remove(tag);
        let tags = NSArray::from_retained_slice(&[NSString::from_str(tag)]);
        // Only what was shown is removed, so there is a centre.
        self.center(None)?
            .removeDeliveredNotificationsWithIdentifiers(&tags);
        Ok(())
    }
}

impl Center {
    /// The centre, which knows `button`.
    fn center(
        &self,
        button: Option<&str>,
    ) -> Result<Retained<UNUserNotificationCenter>, Unavailable> {
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return Err(Unavailable::Missing { service: SERVICE });
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        let ready = ready.get_or_insert_with(|| {
            let listener = Listener::new(Arc::clone(&self.waiting));
            center.setDelegate(Some(ProtocolObject::from_ref(&*listener)));
            // Those of a daemon before this one: nobody hears their answers.
            center.removeAllDeliveredNotifications();
            // macOS asks the user the first time only, and holds what is shown until they answered.
            let answered = RcBlock::new(|allowed: Bool, _: *mut NSError| {
                tracing::debug!(allowed = allowed.as_bool(), "notifications");
            });
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert,
                &answered,
            );
            Ready {
                _listener: listener,
                buttons: Vec::new(),
            }
        });
        if let Some(button) = button
            && !ready.buttons.iter().any(|known| known == button)
        {
            ready.buttons.push(button.to_owned());
            let categories: Vec<_> = ready.buttons.iter().map(|name| category(name)).collect();
            center.setNotificationCategories(&NSSet::from_retained_slice(&categories));
        }
        Ok(center)
    }
}

/// The kind of notification that has this one button, and is named after it.
fn category(button: &str) -> Retained<UNNotificationCategory> {
    let name = NSString::from_str(button);
    let action = UNNotificationAction::actionWithIdentifier_title_options(
        &NSString::from_str(BUTTON),
        &name,
        UNNotificationActionOptions::empty(),
    );
    UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        &name,
        &NSArray::from_retained_slice(&[action]),
        &NSArray::new(),
        // Else macOS says nothing of one that the user closed.
        UNNotificationCategoryOptions::CustomDismissAction,
    )
}

impl Listener {
    fn new(waiting: Waiting) -> Retained<Self> {
        let this = Self::alloc().set_ivars(waiting);
        // SAFETY: it is `NSObject`'s own `init`.
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sentence;

    #[tokio::test]
    async fn a_program_without_a_bundle_shows_none_and_lives_on() {
        let (notifications, _answers) = Notifications::start();
        let key = NotificationKey::new("a").unwrap();
        let notification = Notification {
            title: Sentence::from("title"),
            body: Sentence::from("body"),
            button: Some("Review".to_owned()),
            quiet: false,
        };
        let refused = notifications.show(key.clone(), notification).await;
        assert_eq!(refused, Err(Unavailable::Missing { service: SERVICE }));
        assert_eq!(notifications.withdraw(key).await, Ok(()));
        notifications.withdraw_all().await;
    }

    #[test]
    fn macos_takes_our_listener_and_our_buttons() {
        let listener = Listener::new(Waiting::default());
        let _: &ProtocolObject<dyn UNUserNotificationCenterDelegate> =
            ProtocolObject::from_ref(&*listener);
        let category = category("Review");
        assert_eq!(category.identifier().to_string(), "Review");
        assert_eq!(category.actions().len(), 1);
    }
}

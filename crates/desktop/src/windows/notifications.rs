//! Windows' toasts. Windows shows them for a program whose name and icon are in the registry under its id, which the
//! installer writes there. An answer reaches the program that showed the toast, for as long as it runs and keeps it.

use std::{
    collections::HashMap,
    fmt,
    sync::{Mutex, PoisonError},
};

use tokio::sync::mpsc;
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        NotificationSetting, ToastActivatedEventArgs, ToastDismissalReason, ToastNotification,
        ToastNotificationManager,
    },
    core::{HSTRING, Interface as _},
};

use crate::{
    APPLICATION_ID, Unavailable,
    board::{Answers, Board, Screen, Text},
    notifications::{Activated, Notification, NotificationKey, Pressed},
};

const SERVICE: &str = "Windows' notifications";
/// All of ours: a tag names one of them.
const GROUP: &str = "asya-drive";
/// What Windows gives back for the button.
const BUTTON: &str = "button";

/// Shows notifications until it is dropped. Those on the screen then stay there, and pressing
/// them does nothing any more: call [`Notifications::withdraw_all`] before quitting.
pub struct Notifications(Board<Toasts>);

impl fmt::Debug for Notifications {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Notifications")
    }
}

impl Notifications {
    /// Starts. Toasts that a daemon before this one left behind are removed: nobody hears their answers.
    #[must_use]
    pub fn start() -> (Self, mpsc::Receiver<Activated>) {
        // Without our id in the registry there are none, and Windows says so.
        let removed = ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupWithId(&HSTRING::from(GROUP), &HSTRING::from(APPLICATION_ID))
        });
        if let Err(error) = removed {
            tracing::debug!(code = error.code().0, "no old notifications were removed");
        }
        let (board, answers) = Board::new(Toasts::default());
        (Self(board), answers)
    }

    /// Shows `notification` under `key`, in place of the one shown there before.
    ///
    /// # Errors
    ///
    /// [`Unavailable`] when Windows shows none. The window shows everything too, so there is nothing else to try.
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

/// The toasts on the screen, by their tags: Windows tells of an answer only while we keep them.
#[derive(Default)]
struct Toasts(Mutex<HashMap<String, ToastNotification>>);

impl Screen for Toasts {
    fn show(&self, tag: &str, text: &Text, answers: Answers) -> Result<(), Unavailable> {
        let notifier =
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APPLICATION_ID))
                .map_err(refused)?;
        let setting = notifier.Setting().map_err(refused)?;
        if setting != NotificationSetting::Enabled {
            return Err(Unavailable::Refused {
                service: SERVICE,
                error: format!("switched off, {}", setting.0),
            });
        }
        let toast = toast(tag, text, answers).map_err(refused)?;
        notifier.Show(&toast).map_err(refused)?;
        self.toasts().insert(tag.to_owned(), toast);
        Ok(())
    }

    fn remove(&self, tag: &str) -> Result<(), Unavailable> {
        self.toasts().remove(tag);
        let history = ToastNotificationManager::History().map_err(refused)?;
        history
            .RemoveGroupedTagWithId(
                &HSTRING::from(tag),
                &HSTRING::from(GROUP),
                &HSTRING::from(APPLICATION_ID),
            )
            .map_err(refused)
    }
}

impl Toasts {
    fn toasts(&self) -> std::sync::MutexGuard<'_, HashMap<String, ToastNotification>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn toast(tag: &str, text: &Text, answers: Answers) -> windows::core::Result<ToastNotification> {
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(xml(text)))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    toast.SetTag(&HSTRING::from(tag))?;
    toast.SetGroup(&HSTRING::from(GROUP))?;
    let pressed = answers.clone();
    toast.Activated(&TypedEventHandler::new(
        move |_, arguments: windows::core::Ref<'_, windows::core::IInspectable>| {
            let arguments = arguments
                .ok()?
                .cast::<ToastActivatedEventArgs>()?
                .Arguments()?;
            pressed.pressed(if arguments == BUTTON {
                Pressed::Button
            } else {
                Pressed::Notification
            });
            Ok(())
        },
    ))?;
    toast.Dismissed(&TypedEventHandler::new(
        move |_,
              dismissed: windows::core::Ref<
            '_,
            windows::UI::Notifications::ToastDismissedEventArgs,
        >| {
            // One whose time is over goes to the notification centre and can still be answered.
            if dismissed.ok()?.Reason()? == ToastDismissalReason::UserCanceled {
                answers.closed();
            }
            Ok(())
        },
    ))?;
    Ok(toast)
}

/// The number alone: a text of Windows' could hold what was to be shown.
#[allow(clippy::needless_pass_by_value, reason = "it is what `map_err` gives")]
fn refused(error: windows::core::Error) -> Unavailable {
    Unavailable::Refused {
        service: SERVICE,
        error: format!("{:#010x}", error.code().0),
    }
}

/// What a toast says, as Windows wants it.
fn xml(text: &Text) -> String {
    let (title, body) = (escaped(&text.title), escaped(&text.body));
    let button = text.button.as_deref().map_or_else(String::new, |button| {
        let button = escaped(button);
        format!(r#"<actions><action content="{button}" arguments="{BUTTON}"/></actions>"#)
    });
    format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{title}</text><text>{body}</text></binding></visual>{button}</toast>"#
    )
}

/// `text` for an element or an attribute, without the characters that XML cannot write: for one of them Windows
/// would refuse all of it.
fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\n' => escaped.push_str("&#10;"),
            '\u{fffe}' | '\u{ffff}' => {}
            other if other.is_control() => {}
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(title: &str, button: Option<&str>) -> Text {
        Text {
            title: title.to_owned(),
            body: "a \"b\"\nc\u{0}\u{ffff}".to_owned(),
            button: button.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn a_name_is_never_markup() {
        assert_eq!(
            xml(&text("<image src='x'/> & co", Some("\"><b>"))),
            "<toast><visual><binding template=\"ToastGeneric\"><text>&lt;image src='x'/&gt; &amp; co</text>\
             <text>a &quot;b&quot;&#10;c</text></binding></visual><actions><action content=\"&quot;&gt;&lt;b&gt;\" \
             arguments=\"button\"/></actions></toast>"
        );
    }

    #[test]
    fn windows_reads_what_we_write() {
        let document = XmlDocument::new().unwrap();
        for button in [None, Some("R&D \"<x>\"")] {
            let said = xml(&text("<b>&amp;</b>", button));
            document.LoadXml(&HSTRING::from(said)).unwrap();
            let root = document.DocumentElement().unwrap();
            assert_eq!(root.InnerText().unwrap(), "<b>&amp;</b>a \"b\"\nc");
        }
    }
}

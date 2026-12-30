//! The desktop's own choosers, through the `FileChooser` portal.

use std::collections::HashMap;

use tracing::{info, warn};
use zbus::{Connection, OwnedVariant, Variant};

use super::{Asked, CLIENT_FILES, PATIENCE, Question};
use crate::accounts::open::portal::{Left, PORTAL, PORTAL_PATH, response};
use asya_drive_log::chain;

/// Opens the desktop's chooser and waits for the user. It is closed when it was open too long, and at `stop`.
pub(super) async fn ask(
    connection: &Connection,
    question: Question,
    stop: impl Future<Output = ()>,
) -> Asked {
    let title = question.title();
    let mut options: HashMap<&str, Variant<'_>> = HashMap::from([
        ("modal", Variant::from(true)),
        ("accept_label", Variant::from(question.accept())),
    ]);
    let method = match question {
        Question::Folder(from) => {
            options.insert("directory", Variant::from(true));
            if let Some(from) = from {
                options.insert("current_folder", Variant::from(zero_ended(from)));
            }
            "OpenFile"
        }
        Question::Several { folders, from } => {
            options.insert("multiple", Variant::from(true));
            options.insert("directory", Variant::from(folders));
            if let Some(from) = from {
                options.insert("current_folder", Variant::from(zero_ended(from)));
            }
            "OpenFile"
        }
        Question::ClientFile => {
            // The portal's glob patterns are number 0.
            let filters = CLIENT_FILES.map(|(name, pattern)| (name, vec![(0_u32, pattern)]));
            options.insert("current_filter", Variant::from(filters[0].clone()));
            options.insert("filters", Variant::from(filters.to_vec()));
            "OpenFile"
        }
        Question::NewFile(name) => {
            options.insert("current_name", Variant::from(name));
            "SaveFile"
        }
    };
    let arguments = ("", title, options);
    let call = connection.call_method(
        Some(PORTAL),
        PORTAL_PATH,
        Some("org.freedesktop.portal.FileChooser"),
        method,
        &arguments,
    );
    let end = async {
        // Whichever comes first.
        let _ = tokio::time::timeout(PATIENCE, stop).await;
        Left::Closed
    };
    match response(connection, call, end).await {
        Ok(Some((0, results))) => addresses(results).map_or(Asked::Failed, Asked::Chosen),
        // 1: closed by the user; none: by Asya Drive.
        Ok(Some((1, _)) | None) => Asked::Closed,
        Ok(Some((code, _))) => {
            warn!(code, "the desktop's file chooser ended without an answer");
            Asked::Failed
        }
        Err(error) => {
            info!(reason = %chain(&error), "the desktop's file chooser did not open");
            Asked::Failed
        }
    }
}

/// A path as the portal takes it: its bytes with a zero at the end.
fn zero_ended(path: String) -> Vec<u8> {
    let mut path = path.into_bytes();
    path.push(0);
    path
}

/// The addresses of what was chosen, one at least.
fn addresses(mut results: HashMap<String, OwnedVariant>) -> Option<Vec<String>> {
    let addresses = results
        .remove("uris")
        .and_then(|uris| Vec::<String>::try_from(uris).ok())
        .filter(|uris| !uris.is_empty());
    if addresses.is_none() {
        warn!("the desktop's file chooser named nothing");
    }
    addresses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_has_every_address_or_is_none() {
        let results = |uris: &[&str]| {
            let uris: Vec<String> = uris.iter().map(ToString::to_string).collect();
            let uris = OwnedVariant::try_from(Variant::from(uris)).unwrap();
            HashMap::from([("uris".to_owned(), uris)])
        };
        let two = addresses(results(&["file:///srv", "file:///home"])).unwrap();
        assert_eq!(two, ["file:///srv", "file:///home"]);
        assert_eq!(addresses(results(&[])), None);
        assert_eq!(addresses(HashMap::new()), None);
    }
}

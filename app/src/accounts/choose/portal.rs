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
                // The portal takes a path as its bytes with a zero at the end.
                let mut path = from.into_bytes();
                path.push(0);
                options.insert("current_folder", Variant::from(path));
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
        Ok(Some((0, results))) => address(results).map_or(Asked::Failed, Asked::Chosen),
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

/// The address of what was chosen.
fn address(mut results: HashMap<String, OwnedVariant>) -> Option<String> {
    let address = results
        .remove("uris")
        .and_then(|uris| Vec::<String>::try_from(uris).ok())
        .and_then(|uris| uris.into_iter().next());
    if address.is_none() {
        warn!("the desktop's file chooser named nothing");
    }
    address
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_address_in_the_answer_counts() {
        let results = |uris: &[&str]| {
            let uris: Vec<String> = uris.iter().map(ToString::to_string).collect();
            let uris = OwnedVariant::try_from(Variant::from(uris)).unwrap();
            HashMap::from([("uris".to_owned(), uris)])
        };
        let one = address(results(&["file:///srv", "file:///home"]));
        assert_eq!(one.as_deref(), Some("file:///srv"));
        assert_eq!(address(results(&[])), None);
        assert_eq!(address(HashMap::new()), None);
    }
}

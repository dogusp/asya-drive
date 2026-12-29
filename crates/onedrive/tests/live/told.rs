//! What the live tests print of an answer. Microsoft's own words may name the account or a file, so only
//! what kind of answer it was is printed, with its HTTP status and its code.

use std::fmt::Debug;

/// The names of the variants `what` is, and the status and the code of Microsoft's answer in it:
/// `Err(Provider, itemNotFound, HTTP 404`; and what our own crate says in fixed words. No text of
/// Microsoft's, no name and no address.
pub(crate) fn told(what: &dyn Debug) -> String {
    let whole = format!("{what:?}");
    let is_name = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '(');
    let word = |text: &str, is_part: fn(char) -> bool| -> String {
        text.chars().take_while(|letter| is_part(*letter)).collect()
    };
    let mut told: String = whole
        .chars()
        .take_while(|letter| is_name(*letter))
        .collect();
    for fixed in [
        "InvalidResponse { reason: \"",
        "InvalidValue { what: \"",
        "Local { context: \"",
    ] {
        if let Some((_, rest)) = whole.split_once(fixed) {
            told = format!("{told}, {}", word(rest, |letter| letter != '"'));
        }
    }
    // `ProviderDetails` begins with its code, so this is before any text of Microsoft's.
    if let Some((_, rest)) = whole.split_once("ProviderDetails { code: \"") {
        let code = word(rest, |letter| {
            letter.is_ascii_alphanumeric() || letter == '_'
        });
        told = format!("{told}, {code}");
    }
    if let Some((_, rest)) = whole.split_once("http_status: Some(") {
        told = format!(
            "{told}, HTTP {}",
            word(rest, |letter| letter.is_ascii_digit())
        );
    }
    told
}

/// These need no account and run with every `cargo test`.
mod tests {
    use asya_drive_onedrive::{Error, ProviderDetails};

    use super::*;

    #[test]
    fn an_answer_is_told_without_microsofts_words() {
        let mut details = ProviderDetails::default();
        details.code = "accessDenied".to_owned();
        details.message = "somebody@example.com may not open \"Taxes\"".to_owned();
        details.http_status = Some(403);
        let refused: Result<(), Error> = Err(Error::Provider {
            details: Box::new(details),
        });
        let text = told(&refused);
        assert_eq!(text, "Err(Provider, accessDenied, HTTP 403");

        let other = Error::DifferentAccount {
            signed_in_as: "somebody@example.com".to_owned(),
        };
        assert_eq!(told(&other), "DifferentAccount");
        assert_eq!(told(&Some("somebody@example.com")), "Some(");

        let unreadable: Result<(), Error> = Err(Error::InvalidResponse {
            reason: "there is no id",
        });
        assert_eq!(told(&unreadable), "Err(InvalidResponse, there is no id");
    }
}

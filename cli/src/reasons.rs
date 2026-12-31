//! Why a sign-in did not work, ended or will end, in DESIGN's words (§7.3, §18.3, §18.5, §18.6),
//! shortened where a terminal has no button to name.

use asya_drive_ipc::types::{
    AccountStatus, ClientDraft, ClientFileProblem, ClientIdProblem, ClientSecretProblem, Expiry,
    GooglePage, SignInError, StatusReason, codes,
};
use asya_drive_log::escape;

use crate::{service::Service, show::wait};

/// What a code of a sign-in means and what to do, without what only its answer says; `None` for one this
/// version does not know.
pub(crate) fn meaning(code: &str, service: Service) -> Option<String> {
    let text = match code {
        codes::NO_SECRET_STORE if cfg!(windows) => {
            "Asya Drive keeps your sign-in in Windows' Credential Manager, and that doesn't answer. Restart \
             the computer, then try again."
        }
        codes::NO_SECRET_STORE if cfg!(target_os = "macos") => {
            "Asya Drive keeps your sign-in in your Mac's keychain, and that can't be used. Open Keychain \
             Access and see whether your login keychain is there, then try again."
        }
        codes::NO_SECRET_STORE => {
            "Asya Drive keeps your sign-in in your system's password store (the Secret Service), and \
             none is running. Install GNOME Keyring, KWallet, or KeePassXC with its Secret Service \
             integration turned on, log out and back in, then try again."
        }
        codes::KEYRING_STILL_LOCKED if cfg!(target_os = "macos") => {
            "The keychain is still locked. Asya Drive can't save your sign-in until it is unlocked."
        }
        codes::KEYRING_STILL_LOCKED => {
            "The keyring is still locked. Asya Drive can't save your sign-in until it is unlocked."
        }
        codes::NO_KEYRING_OPEN => {
            "No keyring is open. Asya Drive can't save your sign-in until your password store has a \
             keyring open."
        }
        codes::NO_DEFAULT_KEYRING => {
            "Your password store has no default keyring, and Asya Drive saves your sign-in there. In \
             the app that manages your passwords, make one of your keyrings the default."
        }
        codes::ADMIN_CONSENT_REQUIRED => "Your organisation has to approve Asya Drive first.",
        codes::BLOCKED_BY_POLICY if service.is_google() => {
            "Your organisation blocked this sign-in: its rules don't allow this client to use Google \
             Drive. Your administrator can allow it and needs the client ID for that."
        }
        codes::BLOCKED_BY_POLICY => "Your organisation's policy blocked this sign-in.",
        codes::CANCELLED_BY_USER | codes::DECLINED => {
            "The sign-in was cancelled on <company>'s page. Nothing was changed."
        }
        codes::TIMED_OUT => "The sign-in page waited too long. Try again.",
        codes::OFFLINE => "<Company> can't be reached. Check the network connection.",
        codes::THROTTLED => "<Company> asked Asya Drive to wait before it asks again.",
        codes::PERMISSIONS_NOT_GRANTED if service.is_google() => {
            "Asya Drive didn't get access to your Drive: Google's page has a box for Google Drive, \
             and it wasn't ticked. Try again and tick it."
        }
        codes::PERMISSIONS_NOT_GRANTED => {
            "The sign-in didn't give Asya Drive every permission it needs."
        }
        codes::ALREADY_ADDED => "This account is added already.",
        codes::DIFFERENT_ACCOUNT => "Another account signed in. Nothing was changed.",
        codes::NO_DRIVE => "This account has no OneDrive yet. Open OneDrive once in a browser.",
        codes::INVALID_RESPONSE => "<Company>'s answer couldn't be read.",
        codes::LOCAL_FAILURE => "Something on this computer failed.",
        codes::PROVIDER_ERROR => "<Company> answered with an error.",
        codes::ABORTED => "The sign-in was stopped.",
        codes::NOT_A_TEST_USER => {
            "Your account isn't on the project's list. The project is still in \"Testing\", where \
             Google lets in only accounts on its list of test users. Select Publish app on the \
             Audience page, or add the account there, then sign in."
        }
        codes::CLIENT_NOT_FOUND => {
            "Google doesn't know this client. Its ID may not have been copied whole, or its project \
             is gone."
        }
        codes::CLIENT_SECRET_WRONG => {
            "The client secret is wrong: Google knows the client and doesn't accept its secret. Add a \
             new secret in the client's page, or use the file of another client."
        }
        codes::CLIENT_DELETED => {
            "This client was deleted. Google also deletes clients that weren't used for six months. \
             It can be restored in the Clients page for 30 days; otherwise make another."
        }
        codes::CLIENT_TYPE_WRONG => {
            "This client isn't for a desktop app, and its type can't be changed. Make another client \
             and choose \"Desktop app\" as its application type."
        }
        codes::CLIENT_OF_ORGANISATION => {
            "This client is for an organisation's members: its project is \"Internal\", and this \
             account isn't a member. Sign in with the organisation's account, or make a client of \
             your own."
        }
        codes::CLIENT_OF_ANOTHER_ACCOUNT => {
            "This client belongs to another account: a client made for personal use works only for \
             the account that made it. Sign in with that account, or make one with this account."
        }
        codes::CLIENT_SECRET_REPLACED_OR_GONE => {
            "Google refuses your client: its secret was replaced or switched off, or the client was \
             deleted. If it is still in the Clients page, give Asya Drive its new secret; otherwise \
             make another client."
        }
        codes::CLIENT_MISSING => {
            "Your password store no longer has the client this account signs in with. Give Asya Drive \
             the client's file, or its ID and a new secret."
        }
        codes::PROVIDER_NOT_OFFERED => {
            "This version of Asya Drive doesn't work with <drive>. Nothing was changed."
        }
        _ => return None,
    };
    Some(service.say(text))
}

/// What the end of a sign-in with a device code means and what to do next, where that is something else than
/// after a page in the browser.
fn after_a_device_code(code: &str, service: Service) -> Option<String> {
    let text = match code {
        codes::TIMED_OUT => {
            "Nobody used the code in time, and it isn't good any more. Run the command again for \
             another one."
        }
        codes::CANCELLED_BY_USER | codes::DECLINED => {
            "The sign-in was refused on <company>'s page. Nothing was changed. If you want it after \
             all, run the command again for another code."
        }
        codes::BLOCKED_BY_POLICY => {
            "Your organisation doesn't allow this sign-in. Many organisations allow no codes: run the \
             command without --device-code, open the address on any device and paste the one its \
             browser ends at. If that is blocked too, your administrator can say why."
        }
        codes::OFFLINE => {
            "<Company> can't be reached. Nothing was changed. Check the network connection, then run \
             the command again."
        }
        _ => return None,
    };
    Some(service.say(text))
}

/// The page of Google's where what a code says is mended.
pub(crate) fn page(code: &str) -> Option<GooglePage> {
    match code {
        codes::NOT_A_TEST_USER => Some(GooglePage::Audience),
        codes::CLIENT_SECRET_WRONG
        | codes::CLIENT_DELETED
        | codes::CLIENT_SECRET_REPLACED_OR_GONE
        | codes::CLIENT_MISSING => Some(GooglePage::Clients),
        codes::CLIENT_TYPE_WRONG => Some(GooglePage::NewClient),
        _ => None,
    }
}

/// Whether the client has to be given again before another sign-in can work.
pub(crate) fn needs_client(code: &str) -> bool {
    matches!(
        code,
        codes::CLIENT_NOT_FOUND
            | codes::CLIENT_SECRET_WRONG
            | codes::CLIENT_DELETED
            | codes::CLIENT_TYPE_WRONG
            | codes::CLIENT_SECRET_REPLACED_OR_GONE
            | codes::CLIENT_MISSING
    )
}

/// Why an attempt failed, with everything its answer says; `device_code` when it was one with such a code.
/// Escaped.
pub(crate) fn failed(error: &SignInError, service: Service, device_code: bool, now: i64) -> String {
    let mut text = match (error.code.as_str(), error.reason) {
        (codes::NO_SECRET_STORE, Some(StatusReason::NotAnswering)) => {
            "Your system's password store didn't answer as expected, so Asya Drive couldn't save your \
             sign-in. If it keeps happening, log out and back in."
                .to_owned()
        }
        (codes::NO_SECRET_STORE, Some(StatusReason::NoEncryption)) => {
            "Your system's password store takes secrets only unencrypted, so Asya Drive doesn't give \
             it your sign-in. Use GNOME Keyring, KWallet or KeePassXC."
                .to_owned()
        }
        (code, _) => device_code
            .then(|| after_a_device_code(code, service))
            .flatten()
            .or_else(|| meaning(code, service))
            .unwrap_or_else(|| {
                "Asya Drive ran into a problem this version can't describe.".to_owned()
            }),
    };
    let mut add = |more: &str| {
        text.push(' ');
        text.push_str(more);
    };
    if let Some(name) = &error.organisation {
        add(&format!("The organisation is {}.", escape(name)));
    }
    if let Some(address) = &error.admin_consent_address {
        add(&format!(
            "An administrator approves it at this address: {}",
            escape(address)
        ));
    }
    if let Some(at) = error.retry_at {
        add(&format!("Try again {}.", wait(at, now)));
    }
    if let Some(missing) = &error.missing {
        add(&format!("Missing: {}.", escape(&missing.join(", "))));
    }
    if let Some(email) = &error.other_email {
        add(&format!("It was {}.", escape(email)));
    }
    if let Some(email) = &error.email {
        add(&format!("The account is {}.", escape(email)));
    }
    for line in error.details.lines().filter(|line| !line.is_empty()) {
        text.push_str("\n  ");
        text.push_str(&escape(line));
    }
    text
}

/// Why an account is signed out, when there is more to say than that.
pub(crate) fn signed_out(status: &AccountStatus, service: Service) -> Option<String> {
    match status.reason? {
        StatusReason::Ended => Some(service.say("<Company> ended the sign-in.")),
        StatusReason::Expired => Some(expired(status.expiry).to_owned()),
        StatusReason::ClientRefused => status
            .client_problem
            .as_deref()
            .and_then(|code| meaning(code, service)),
        StatusReason::PermissionsNotGranted => meaning(codes::PERMISSIONS_NOT_GRANTED, service),
        StatusReason::Missing => Some("Your password store no longer has the sign-in.".to_owned()),
        StatusReason::AccountMismatch => {
            Some("The saved sign-in belongs to another account.".to_owned())
        }
        _ => None,
    }
}

/// Why a sign-in ended by itself.
fn expired(expiry: Option<Expiry>) -> &'static str {
    match expiry {
        Some(Expiry::TimeLimit) => {
            "You allowed the access for a limited time, and that is over. Sign in to allow it again."
        }
        Some(Expiry::TestingOrTimeLimit) => {
            "The sign-in was good for 7 days. Either your project is in \"Testing\", or you allowed \
             the access for a week. If it is the project, select Publish app on its Audience page \
             first; the next sign-in then lasts."
        }
        Some(Expiry::TestingOrTakenBack) => {
            "The sign-in ended after about a week. Either your project is in \"Testing\", where that \
             always happens: select Publish app on its Audience page first. Or the access was taken \
             back, by a new password for example."
        }
        Some(Expiry::Unknown) | None => "The sign-in was good for a limited time, which is over.",
    }
}

/// That a sign-in ends at `at`, seen from `now`, and what to do.
pub(crate) fn will_end(expiry: Option<Expiry>, at: i64, now: i64, service: Service) -> String {
    let left = at.saturating_sub(now) / 3600;
    let when = if left < 48 {
        wait(at, now)
    } else {
        format!("in {} days", left / 24)
    };
    let why = match expiry {
        Some(Expiry::TimeLimit) => " You allowed the access until then.",
        Some(Expiry::TestingOrTimeLimit) => {
            " Your project may be in \"Testing\": select Publish app on its Audience page, then sign \
             in once more with <run sign-in>."
        }
        _ => "",
    };
    service.say(&format!("The sign-in ends {when}.{why}"))
}

/// What is wrong with a client's file.
pub(crate) fn file(draft: &ClientDraft) -> String {
    let text = match draft.problem.unwrap_or(ClientFileProblem::Unknown) {
        ClientFileProblem::NotDesktop => {
            "That client isn't for a desktop app. Make another one and choose \"Desktop app\" as its \
             type."
        }
        ClientFileProblem::OtherFile => {
            "That file isn't a client's. In Google's page choose the application type \"Desktop \
             app\"; not a service account or an API key."
        }
        ClientFileProblem::NoSecret => {
            "That file has no client secret. Make another client and select Download JSON before you \
             close Google's message."
        }
        ClientFileProblem::NotAClient => {
            "Asya Drive can't find a client in that file. Its name usually starts with \
             \"client_secret\"."
        }
        ClientFileProblem::Unreadable => "Asya Drive couldn't read that file.",
        ClientFileProblem::Unknown => {
            "Asya Drive can't use that file, for a reason this version doesn't know."
        }
    };
    match draft.details.as_deref().map(str::trim) {
        Some(details) if !details.is_empty() => format!("{text} {}", escape(details)),
        _ => text.to_owned(),
    }
}

/// What is wrong with a client ID.
pub(crate) fn client_id(problem: ClientIdProblem) -> &'static str {
    match problem {
        ClientIdProblem::Empty => "Enter the client ID.",
        ClientIdProblem::IsTheSecret => {
            "This is the client secret. The ID ends with .apps.googleusercontent.com."
        }
        ClientIdProblem::Quoted => "Leave out the quotation marks around the client ID.",
        ClientIdProblem::NotGoogles => {
            "A client ID ends with .apps.googleusercontent.com. Copy the whole of it."
        }
        ClientIdProblem::Malformed => "This has characters no client ID has. Copy it again.",
        ClientIdProblem::Unknown => "Asya Drive can't use this client ID.",
    }
}

/// What is wrong with a client secret.
pub(crate) fn client_secret(problem: ClientSecretProblem) -> &'static str {
    match problem {
        ClientSecretProblem::Empty => "Enter the client secret.",
        ClientSecretProblem::Quoted => "Leave out the quotation marks around the client secret.",
        ClientSecretProblem::IsTheId => {
            "This is the client ID. The secret is the other value Google shows."
        }
        ClientSecretProblem::Hidden => {
            "Google hides a part of this secret. In the client's page add a new secret and copy it, \
             or make another client."
        }
        ClientSecretProblem::Malformed => {
            "This has characters no client secret has. Copy it again."
        }
        ClientSecretProblem::Unknown => "Asya Drive can't use this client secret.",
    }
}

#[cfg(test)]
mod tests {
    use asya_drive_ipc::types::{AccountState, GOOGLES_PAGE};

    use super::*;

    fn error(code: &str) -> SignInError {
        SignInError {
            code: code.to_owned(),
            details: format!("Asya Drive error: {code}\nx\u{202e}y\n"),
            ..SignInError::default()
        }
    }

    #[test]
    fn what_googles_page_says_has_its_meaning() {
        for (shown, code) in GOOGLES_PAGE {
            let said = meaning(code, Service::GOOGLE);
            assert!(said.is_some_and(|said| !said.contains('<')), "{shown}");
        }
        assert_eq!(meaning("later", Service::GOOGLE), None);
        assert_eq!(
            meaning(codes::PROVIDER_NOT_OFFERED, Service::GOOGLE).as_deref(),
            Some("This version of Asya Drive doesn't work with Google Drive. Nothing was changed.")
        );
    }

    #[test]
    fn a_failure_says_all_there_is_and_nothing_dangerous() {
        let mut one = error(codes::DIFFERENT_ACCOUNT);
        one.other_email = Some("eve\u{1b}@example.com".to_owned());
        assert_eq!(
            failed(&one, Service::GOOGLE, false, 0),
            "Another account signed in. Nothing was changed. It was eve\\u{1b}@example.com.\n  \
             Asya Drive error: different_account\n  x\\u{202e}y"
        );
        let mut one = error(codes::THROTTLED);
        one.retry_at = Some(300);
        let said = failed(&one, Service::GOOGLE, false, 0);
        assert!(
            said.starts_with(
                "Google asked Asya Drive to wait before it asks again. Try again in 5 minutes."
            ),
            "{said}"
        );
        assert!(failed(&error("later"), Service::ONEDRIVE, true, 0).contains("can't describe"));
        let mut one = error(codes::NO_SECRET_STORE);
        one.reason = Some(StatusReason::NoEncryption);
        assert!(failed(&one, Service::ONEDRIVE, true, 0).contains("unencrypted"));
    }

    #[test]
    fn a_device_code_that_leads_nowhere_says_what_to_do() {
        for (code, next) in [
            (codes::TIMED_OUT, "Run the command again"),
            (codes::CANCELLED_BY_USER, "run the command again"),
            (codes::BLOCKED_BY_POLICY, "without --device-code"),
            (codes::OFFLINE, "Check the network connection"),
        ] {
            let said = failed(&error(code), Service::ONEDRIVE, true, 0);
            assert!(said.contains(next) && !said.contains('<'), "{said}");
            // After a page in the browser there is no code to speak of.
            let said = failed(&error(code), Service::ONEDRIVE, false, 0);
            assert!(!said.contains("the command"), "{said}");
        }
        // Who signed in counts here too.
        let said = failed(&error(codes::DIFFERENT_ACCOUNT), Service::ONEDRIVE, true, 0);
        assert!(said.starts_with("Another account signed in."), "{said}");
    }

    #[test]
    fn a_sign_in_that_ends_says_when_and_what_to_do() {
        let day = 24 * 3600;
        let said = will_end(
            Some(Expiry::TestingOrTimeLimit),
            7 * day,
            0,
            Service::ONEDRIVE,
        );
        assert!(said.starts_with("The sign-in ends in 7 days."), "{said}");
        assert!(said.contains("Publish app"), "{said}");
        assert_eq!(
            will_end(None, 3600, 0, Service::ONEDRIVE),
            "The sign-in ends in 60 minutes."
        );
        // A clock that jumped does no harm.
        assert_eq!(
            will_end(None, i64::MIN, i64::MAX, Service::ONEDRIVE),
            "The sign-in ends in a minute."
        );
    }

    #[test]
    fn a_signed_out_account_says_why() {
        let mut one = AccountStatus::new(AccountState::SignedOut, "ada@example.com".to_owned());
        assert_eq!(signed_out(&one, Service::GOOGLE), None);
        one.reason = Some(StatusReason::ClientRefused);
        one.client_problem = Some(codes::CLIENT_DELETED.to_owned());
        let said = signed_out(&one, Service::GOOGLE).unwrap();
        assert!(said.starts_with("This client was deleted."), "{said}");
        one.reason = Some(StatusReason::Expired);
        one.expiry = Some(Expiry::TimeLimit);
        let said = signed_out(&one, Service::GOOGLE).unwrap();
        assert!(said.contains("limited time"), "{said}");
    }

    #[test]
    fn a_file_that_cannot_be_read_says_what_the_system_said() {
        let draft = ClientDraft {
            problem: Some(ClientFileProblem::Unreadable),
            details: Some("System error: denied\n".to_owned()),
            ..ClientDraft::default()
        };
        assert_eq!(
            file(&draft),
            "Asya Drive couldn't read that file. System error: denied"
        );
    }
}

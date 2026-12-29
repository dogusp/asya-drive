//! What the interface carries about a Google account: the client the user makes at Google, how a
//! sign-in with it ends, and the pages of Google's that are named (DESIGN §18).
//!
//! A client's secret is never in here: it reaches the daemon through a file descriptor and leaves it
//! only to the password store and to Google.

use serde::{Deserialize, Serialize};
use zbus::{DeserializeDict, SerializeDict, Type};

use super::codes;

/// Google Drive.
pub const PROVIDER_GOOGLE: &str = "google";

/// Google Drive's name as people read it.
pub const PROVIDER_GOOGLE_NAME: &str = "Google Drive";

/// The largest file `ReadClientFile` reads, in bytes. Google's own is well under 1 KiB.
pub const CLIENT_FILE_MAX: usize = 64 * 1024;

/// The longest secret `CheckClient` reads, in bytes. Google's have 35 characters.
pub const CLIENT_SECRET_MAX: usize = 1024;

/// The longest address `SubmitSignInAddress` takes, in bytes.
pub const PASTED_ADDRESS_MAX: usize = 16 * 1024;

/// What the codes on Google's own error page mean, as [`codes`], in Google's order of the alphabet.
/// Google shows them in the browser and sends nothing back, so the user is asked what the page says
/// (DESIGN §18.4).
pub const GOOGLES_PAGE: [(&str, &str); 8] = [
    ("access_denied", codes::NOT_A_TEST_USER),
    ("admin_policy_enforced", codes::BLOCKED_BY_POLICY),
    ("client_user_mismatch", codes::CLIENT_OF_ANOTHER_ACCOUNT),
    ("deleted_client", codes::CLIENT_DELETED),
    ("invalid_client", codes::CLIENT_NOT_FOUND),
    ("invalid_request", codes::CLIENT_TYPE_WRONG),
    ("org_internal", codes::CLIENT_OF_ORGANISATION),
    ("redirect_uri_mismatch", codes::CLIENT_TYPE_WRONG),
];

/// Why a sign-in at Google ends, or ended, by itself (DESIGN §18.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum Expiry {
    /// The user allowed the access for a limited time.
    TimeLimit,
    /// After 7 days, as Google said: the project is in "Testing", or the access was allowed for a week.
    TestingOrTimeLimit,
    /// After about a week, of which Google had said nothing: the project is in "Testing", or the access
    /// was taken back.
    TestingOrTakenBack,
    /// A cause this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What is wrong with the file given to `ReadClientFile` (DESIGN §18.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum ClientFileProblem {
    /// A client, but not of the type "Desktop app".
    NotDesktop,
    /// Another file of Google's: a service account's or an authorized user's.
    OtherFile,
    /// A desktop client without its secret.
    NoSecret,
    /// Not such a file, too large, or not text.
    NotAClient,
    /// The system refused to read it; [`ClientDraft::details`] says why.
    Unreadable,
    /// A problem this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What is wrong with a client ID as it was typed (DESIGN §18.3, "By hand").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum ClientIdProblem {
    /// Nothing was entered.
    Empty,
    /// It is the client's secret.
    IsTheSecret,
    /// There are quotation marks around it.
    Quoted,
    /// It does not end as Google's do.
    NotGoogles,
    /// It has characters no client ID has.
    Malformed,
    /// A problem this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What is wrong with a client secret as it was typed (DESIGN §18.3, "By hand").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum ClientSecretProblem {
    /// Nothing was entered.
    Empty,
    /// There are quotation marks around it.
    Quoted,
    /// It is the client's ID.
    IsTheId,
    /// Google's page hides a part of it.
    Hidden,
    /// It has characters no client secret has.
    Malformed,
    /// A problem this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// A client the daemon keeps for the caller until it is used, dropped, or the caller leaves the bus:
/// the answer of `ReadClientFile` and `UseClientOf`. Keys with nothing to say are absent; there is
/// either a draft or a problem.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct ClientDraft {
    /// Its id, for `BeginSignInWithClient`, `SetClient`, `GooglePage` and `DropClient`.
    pub draft: Option<String>,
    /// The client's ID, which is no secret.
    pub client_id: Option<String>,
    /// The ID of the project it belongs to, when the file names it.
    pub project: Option<String>,
    /// `ReadClientFile`: what is wrong with the file.
    pub problem: Option<ClientFileProblem>,
    /// [`ClientFileProblem::Unreadable`]: what the system said.
    pub details: Option<String>,
}

/// `CheckClient`'s answer. Only the form is checked; whether Google knows the client shows at the
/// sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct ClientCheck {
    /// The id of the draft, when both are right.
    pub draft: Option<String>,
    /// What is wrong with the ID.
    pub id_problem: Option<ClientIdProblem>,
    /// What is wrong with the secret. [`ClientSecretProblem::Empty`] also when only the ID was given.
    pub secret_problem: Option<ClientSecretProblem>,
}

/// A page of Google's whose address `GooglePage` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum GooglePage {
    /// Where a client for one's own account is made.
    NewClient,
    /// Where the Google Drive API is switched on.
    EnableApi,
    /// The project's clients.
    Clients,
    /// Who may use the project's clients, and **Publish app**.
    Audience,
    /// How the project calls itself at the sign-in.
    Branding,
    /// What the project's clients may ask for.
    DataAccess,
    /// Where an ordinary project is made.
    NewProject,
    /// What has access to the user's Google Account, and where it is taken back. It is about an account
    /// of the browser's, never about a project.
    Connections,
}

/// `SubmitSignInAddress`' answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum PastedAddress {
    /// The sign-in goes on with it.
    Taken,
    /// It is not the address this sign-in ends at. The sign-in goes on waiting.
    NotTheAddress,
    /// The sign-in has its answer already.
    Over,
    /// An answer this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use zbus::wire::{LE, serialized::Context, to_bytes};

    use super::*;

    fn name<T: Serialize + Type>(value: &T) -> String {
        let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
        encoded.deserialize().unwrap().0
    }

    #[test]
    fn the_choices_have_the_names_of_the_design() {
        assert_eq!(name(&Expiry::TestingOrTakenBack), "testing_or_taken_back");
        assert_eq!(name(&ClientFileProblem::NotAClient), "not_a_client");
        assert_eq!(name(&ClientIdProblem::NotGoogles), "not_googles");
        assert_eq!(name(&ClientSecretProblem::IsTheId), "is_the_id");
        assert_eq!(name(&GooglePage::EnableApi), "enable_api");
        assert_eq!(name(&GooglePage::Connections), "connections");
        assert_eq!(name(&PastedAddress::NotTheAddress), "not_the_address");
    }

    #[test]
    fn a_problem_of_a_newer_daemon_is_unknown() {
        let encoded = to_bytes(Context::new(LE, 0), &"later").unwrap();
        let problem: ClientFileProblem = encoded.deserialize().unwrap().0;
        assert_eq!(problem, ClientFileProblem::Unknown);
    }

    #[test]
    fn a_draft_carries_only_what_there_is_to_say() {
        let draft = ClientDraft {
            draft: Some("0123456789abcdef0123456789abcdef".to_owned()),
            client_id: Some("1-a.apps.googleusercontent.com".to_owned()),
            ..ClientDraft::default()
        };
        let encoded = to_bytes(Context::new(LE, 0), &draft).unwrap();
        let read: ClientDraft = encoded.deserialize().unwrap().0;
        assert_eq!(read, draft);
    }

    #[test]
    fn every_code_of_googles_page_is_there_once() {
        let mut codes: Vec<&str> = GOOGLES_PAGE.iter().map(|(code, _)| *code).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), GOOGLES_PAGE.len());
    }
}

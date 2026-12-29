//! The words that are only about a Google account: the client the user makes at Google (DESIGN
//! §18.3, §18.7), how a sign-in with it ends (§18.5), and what an account needs then (§18.6).

use asya_drive_ipc::types::{
    AccountProblem, AccountStatus, ClientFileProblem, ClientIdProblem, ClientSecretProblem, Expiry,
    GOOGLES_PAGE, GooglePage, SignInError, StatusReason, codes,
};

use super::{
    CIRCLE, COPY_DETAILS, Failure, Purpose, SHIELD, SIGN_IN, SignedOut, TRIANGLE, TRY_AGAIN,
};
use crate::{
    accounts::{
        format::{Clock, day_month},
        view::{AccountView, Action, BannerView, Button, GoogleAnswer, Tone},
    },
    text::{from_outside, isolated},
};

/// What every client ID of Google's ends with.
const ID_END: &str = ".apps.googleusercontent.com";

/// What the client secrets Google makes start with.
const SECRET_START: &str = "GOCSPX-";

/// The button that opens a page of Google's.
const OPEN_PAGE: &str = "Open Google's page";

/// The scope Asya Drive asks for, which the longer way of making a client names.
pub const SCOPE: &str = "https://www.googleapis.com/auth/drive";

/// The caption of a client that is ready.
pub const DELETE_THE_FILE: &str =
    "Delete the downloaded file once you're signed in: whoever has it has your secret.";

/// The background service does not have the client any more.
pub const GIVE_AGAIN: &str =
    "Asya Drive doesn't have this client any more. Choose its file again, or enter it again.";

/// How long before a sign-in ends its banner becomes a warning.
const SOON: i64 = 2 * 24 * 60 * 60;

/// **Open Google's page**, for `page`.
#[must_use]
pub fn open(page: GooglePage) -> Button {
    Button::new(OPEN_PAGE, Action::GooglePage(page))
}

fn change() -> Button {
    Button::new("Change client…", Action::ChangeClient)
}

fn try_again() -> Button {
    Button::new(TRY_AGAIN, Action::StartSignIn)
}

/// " {project}" where a sentence may name the user's project; nothing when it is not known.
fn named(project: Option<&str>) -> String {
    project
        .map(str::trim)
        .filter(|project| !project.is_empty())
        .map_or_else(String::new, |project| format!(" {}", isolated(project)))
}

// ---- Giving the client ----------------------------------------------------------------------

/// What the text of the ID field is, before any of it leaves the window. A secret pasted there is
/// known here, so it is never sent or kept as an ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypedId {
    /// Nothing.
    Empty,
    /// It is an ID from its start to its end, without the quotation marks a file has around it.
    Id(String),
    /// It is how an ID starts: somebody types it, or did not copy the whole.
    Started,
    /// It is a client secret.
    Secret,
    /// It has an ID in it, or its end, and more than that. The rest may be the secret.
    Mixed,
    /// Something else. It may be anything, a secret of an older form too.
    Other,
}

impl TypedId {
    /// Looks at `text`.
    #[must_use]
    pub fn of(text: &str) -> Self {
        let text = text
            .trim()
            .trim_matches(['"', '\'', '\u{201c}', '\u{201d}'])
            .trim();
        if text.is_empty() {
            Self::Empty
        } else if text.contains(SECRET_START) {
            Self::Secret
        } else if is_an_id(text) {
            Self::Id(text.to_owned())
        } else if text.contains(ID_END) {
            Self::Mixed
        } else if starts_an_id(text) {
            Self::Started
        } else {
            Self::Other
        }
    }

    /// Whether the text is to be taken out of its field: it is no ID and will not become one, so it may
    /// be a secret.
    #[must_use]
    pub const fn is_out_of_place(&self) -> bool {
        matches!(self, Self::Secret | Self::Mixed | Self::Other)
    }

    /// What is wrong with it, as far as the window knows.
    #[must_use]
    pub const fn problem(&self) -> Option<ClientIdProblem> {
        match self {
            Self::Empty => Some(ClientIdProblem::Empty),
            Self::Id(_) => None,
            Self::Secret => Some(ClientIdProblem::IsTheSecret),
            Self::Mixed => Some(ClientIdProblem::Malformed),
            Self::Started | Self::Other => Some(ClientIdProblem::NotGoogles),
        }
    }
}

/// Whether all of `text` is a client ID. The background service allows a wider form; here a secret may be
/// glued to its front, and what is pasted is judged as what is typed.
fn is_an_id(text: &str) -> bool {
    text.ends_with(ID_END) && starts_an_id(text)
}

/// Whether `text` is how an ID starts: the number of the project, a hyphen, small letters and digits,
/// and as much of the end as is there.
fn starts_an_id(text: &str) -> bool {
    let rest = text.trim_start_matches(|letter: char| letter.is_ascii_digit());
    if rest.len() == text.len() {
        return false;
    }
    let rest = rest.strip_prefix('-').map_or(rest, |rest| {
        rest.trim_start_matches(|letter: char| {
            letter.is_ascii_lowercase() || letter.is_ascii_digit()
        })
    });
    ID_END.starts_with(rest)
}

/// Whether `text` is the whole of a file, pasted into a field.
#[must_use]
pub fn is_a_file(text: &str) -> bool {
    let text = text.trim();
    text.starts_with('{') && text.ends_with('}')
}

/// "Client 123456789012… is ready." It says that the form is right, no more.
#[must_use]
pub fn ready(client_id: &str) -> String {
    let start: String = client_id.chars().take(12).collect();
    format!("Client {}… is ready.", isolated(&start))
}

/// What is wrong with a chosen file.
#[must_use]
pub const fn file_problem(problem: ClientFileProblem) -> &'static str {
    match problem {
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
        ClientFileProblem::NotAClient | ClientFileProblem::Unknown => {
            "Asya Drive can't find a client in that file. Its name usually starts with \
             \"client_secret\"."
        }
        ClientFileProblem::Unreadable => "Asya Drive couldn't read that file.",
    }
}

const QUOTED: &str = "Leave out the quotation marks.";

/// What stands under the ID field.
#[must_use]
pub const fn id_problem(problem: ClientIdProblem) -> &'static str {
    match problem {
        ClientIdProblem::Empty => "Enter the client ID.",
        ClientIdProblem::IsTheSecret => {
            "This is the client secret. The ID ends with .apps.googleusercontent.com."
        }
        ClientIdProblem::Quoted => QUOTED,
        ClientIdProblem::NotGoogles => {
            "A client ID ends with .apps.googleusercontent.com. Copy the whole of it."
        }
        ClientIdProblem::Malformed | ClientIdProblem::Unknown => {
            "This has characters no client ID has. Copy it again."
        }
    }
}

/// What stands under the secret's field.
#[must_use]
pub const fn secret_problem(problem: ClientSecretProblem) -> &'static str {
    match problem {
        ClientSecretProblem::Empty => "Enter the client secret.",
        ClientSecretProblem::IsTheId => {
            "This is the client ID. The secret is the other value Google shows."
        }
        ClientSecretProblem::Quoted => QUOTED,
        ClientSecretProblem::Hidden => {
            "Google hides a part of this secret. In the client's page add a new secret and copy it, \
             or make another client."
        }
        ClientSecretProblem::Malformed | ClientSecretProblem::Unknown => {
            "This has characters no client secret has. Copy it again."
        }
    }
}

/// The third task's words: which project the page has to show.
#[must_use]
pub fn switch_on(project: Option<&str>) -> String {
    let project = named(project);
    let which = if project.is_empty() {
        "the same project".to_owned()
    } else {
        format!("the project{project}")
    };
    format!(
        "Google keeps it off until you do. Check that the page shows {which}, then select Enable."
    )
}

// ---- What Google's page says ------------------------------------------------------------------

const UNVERIFIED: &str = "That is about the client you made yourself: Google hasn't looked at it. If \
                          you made it, go on past the warning with the link in it. If you didn't, \
                          close the page.";

const SOMETHING_ELSE: &str = "Go back in the browser, or select Open it again. If Google keeps \
                              refusing, make another client; the details Google shows help when you \
                              report the problem.";

/// The codes on Google's page in the order of DESIGN §18.4, most likely first.
const ORDER: [&str; 6] = [
    codes::NOT_A_TEST_USER,
    codes::CLIENT_NOT_FOUND,
    codes::CLIENT_OF_ANOTHER_ACCOUNT,
    codes::CLIENT_TYPE_WRONG,
    codes::CLIENT_OF_ORGANISATION,
    codes::BLOCKED_BY_POLICY,
];

/// The rows of **What does Google's page say?**, made from the list both programs share: codes that
/// mean the same share a row, and one this order does not know stands before the last.
#[must_use]
pub fn answers() -> Vec<GoogleAnswer> {
    let mut meanings: Vec<&str> = Vec::new();
    for meaning in ORDER
        .into_iter()
        .chain(GOOGLES_PAGE.iter().map(|(_, meaning)| *meaning))
    {
        if !meanings.contains(&meaning) {
            meanings.push(meaning);
        }
    }
    let note = |name: &str, note| GoogleAnswer {
        key: "",
        name: name.to_owned(),
        note,
    };
    let rows = meanings.into_iter().filter_map(|meaning| {
        let mut codes: Vec<&'static str> = GOOGLES_PAGE
            .iter()
            .filter(|(_, other)| *other == meaning)
            .map(|(code, _)| *code)
            .collect();
        // The one people meet most often is named first.
        codes.sort_by_key(|code| *code != "redirect_uri_mismatch");
        Some(GoogleAnswer {
            key: codes.first()?,
            name: codes.join(", "),
            note: "",
        })
    });
    std::iter::once(note("Google hasn't verified this app", UNVERIFIED))
        .chain(rows)
        .chain(std::iter::once(note("Something else", SOMETHING_ELSE)))
        .collect()
}

/// What `code`, as it stands on Google's page, means: a code of a failed sign-in.
#[must_use]
pub fn meaning(code: &str) -> Option<&'static str> {
    GOOGLES_PAGE
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, meaning)| *meaning)
}

// ---- A sign-in that failed ----------------------------------------------------------------------

/// The titles and sentences about a client Google refuses, shared by the sign-in and the account's
/// page: the title, the sentence, the page of Google's that helps, and whether it is a shield.
struct Refusal {
    title: &'static str,
    body: &'static str,
    page: Option<GooglePage>,
    shield: bool,
}

/// What Google has against a client; `None` for a code that is not about one.
fn refusal(code: &str) -> Option<Refusal> {
    let (title, body, page, shield) = match code {
        codes::CLIENT_NOT_FOUND => (
            "Google doesn't know this client",
            "The client ID may not have been copied whole, or its project is gone. Give Asya Drive \
             the client again.",
            None,
            false,
        ),
        codes::CLIENT_SECRET_WRONG => (
            "The client secret is wrong",
            "Google knows the client and doesn't accept its secret. Add a new secret in the client's \
             page and enter it, or choose the file of another client.",
            Some(GooglePage::Clients),
            false,
        ),
        codes::CLIENT_SECRET_REPLACED_OR_GONE => (
            "Google refuses your client",
            "It worked before: its secret was replaced or switched off, or the client was deleted. \
             If it is still in the Clients page, enter its new secret; otherwise make another \
             client.",
            Some(GooglePage::Clients),
            false,
        ),
        codes::CLIENT_MISSING => (
            "Asya Drive doesn't have your client any more",
            "Your password store has no client for this account. If it is still in the Clients page, \
             add a new secret there and enter it, or choose the file of another client.",
            Some(GooglePage::Clients),
            false,
        ),
        codes::CLIENT_DELETED => (
            "This client was deleted",
            "Google also deletes clients that weren't used for six months. It can be restored in \
             the Clients page for 30 days; otherwise make another.",
            Some(GooglePage::Clients),
            false,
        ),
        codes::CLIENT_TYPE_WRONG => (
            "This client isn't for a desktop app",
            "Its type can't be changed. Make another client and choose \"Desktop app\" as its \
             application type.",
            Some(GooglePage::NewClient),
            false,
        ),
        codes::CLIENT_OF_ORGANISATION => (
            "This client is for an organisation's members",
            "Its project is \"Internal\", and this account isn't a member. Sign in with the \
             organisation's account, or make a client of your own.",
            None,
            true,
        ),
        codes::CLIENT_OF_ANOTHER_ACCOUNT => (
            "This client belongs to another account",
            "A client made for personal use works only for the account that made it. Sign in with \
             that account, or make one with this account.",
            None,
            false,
        ),
        _ => return None,
    };
    Some(Refusal {
        title,
        body,
        page,
        shield,
    })
}

/// The rows of DESIGN §18.5 that are Google's own; `None` where Google's words are the same as every
/// other service's.
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept in the order of DESIGN §18.5 so the two can be compared"
)]
pub(super) fn failure(error: &SignInError, purpose: Purpose<'_>) -> Option<Failure> {
    if let Some(refusal) = refusal(&error.code) {
        return Some(Failure {
            icon: if refusal.shield { SHIELD } else { TRIANGLE },
            tone: Tone::Warning,
            title: refusal.title.to_owned(),
            body: refusal.body.to_owned(),
            secondary: refusal.page.map_or_else(try_again, open),
            primary: Some(change()),
            ..Failure::default()
        });
    }
    let row = |icon, tone, title: &str, body: String| Failure {
        icon,
        tone,
        title: title.to_owned(),
        body,
        ..Failure::default()
    };
    let copy_details = || Button::new(COPY_DETAILS, Action::CopyDetails);
    Some(match error.code.as_str() {
        codes::DECLINED => row(
            SIGN_IN,
            Tone::Muted,
            "Sign-in was cancelled",
            "On Google's page the access wasn't allowed. Nothing was changed.".to_owned(),
        ),
        codes::NOT_A_TEST_USER => Failure {
            secondary: open(GooglePage::Audience),
            ..row(
                SHIELD,
                Tone::Warning,
                "Your account isn't on the project's list",
                format!(
                    "Your project is still in \"Testing\", where Google lets in only accounts on its \
                     list of test users. Select Publish app on the Audience page, or add {} there, \
                     then sign in.",
                    purpose
                        .again
                        .map_or_else(|| "the account".to_owned(), |(_, email)| isolated(email))
                ),
            )
        },
        codes::BLOCKED_BY_POLICY => Failure {
            secondary: copy_details(),
            ..row(
                SHIELD,
                Tone::Warning,
                "Your organisation blocked this sign-in",
                "Its rules don't allow this client to use Google Drive. Your administrator can \
                 allow it: they need the client ID, which is in the details."
                    .to_owned(),
            )
        },
        codes::PERMISSIONS_NOT_GRANTED => row(
            SHIELD,
            Tone::Warning,
            "Asya Drive didn't get access to your Drive",
            "Google's page has a box for Google Drive, and it wasn't ticked. Try again and tick it."
                .to_owned(),
        ),
        codes::PROVIDER_ERROR => Failure {
            secondary: copy_details(),
            ..row(
                CIRCLE,
                Tone::Danger,
                "Sign-in didn't work",
                "Google answered with an error. The details below say what it was.".to_owned(),
            )
        },
        _ => return None,
    })
}

// ---- An account that needs something ----------------------------------------------------------------

/// The rows of DESIGN §18.6 that are Google's own; `None` where §5.2's words hold. `syncs` is whether
/// the account has a folder.
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept in the order of DESIGN §18.6 so the two can be compared"
)]
pub(super) fn signed_out(status: &AccountStatus, email: &str, syncs: bool) -> Option<SignedOut> {
    let ended = if syncs {
        "Sign in to keep syncing"
    } else {
        "You're signed out"
    };
    let row = |icon, title, detail: String| SignedOut {
        icon,
        title,
        detail,
        secondary: Button::default(),
        primary: None,
        report: false,
    };
    let audience = |row: SignedOut| SignedOut {
        secondary: open(GooglePage::Audience),
        ..row
    };
    let mut row = match status.reason? {
        StatusReason::Ended => row(
            SIGN_IN,
            ended,
            format!(
                "Google ended the sign-in for {email}. That happens when the access is taken back, \
                 after a new password, or when it wasn't used for six months."
            ),
        ),
        StatusReason::Expired => match status.expiry {
            Some(Expiry::TimeLimit) => row(
                SIGN_IN,
                ended,
                "You allowed the access for a limited time, and that is over. Sign in to allow it \
                 again."
                    .to_owned(),
            ),
            Some(Expiry::TestingOrTimeLimit) => audience(row(
                SIGN_IN,
                ended,
                format!(
                    "The sign-in for {email} was good for 7 days. Either your project is in \
                     \"Testing\", or you allowed the access for a week. If it is the project, select \
                     Publish app on its Audience page first; the next sign-in then lasts."
                ),
            )),
            Some(Expiry::TestingOrTakenBack) => audience(row(
                SIGN_IN,
                ended,
                format!(
                    "The sign-in for {email} ended after about a week. Either your project is in \
                     \"Testing\", where that always happens: select Publish app on its Audience page \
                     first. Or the access was taken back, by a new password for example."
                ),
            )),
            Some(Expiry::Unknown) | None => row(
                SIGN_IN,
                ended,
                format!("The sign-in for {email} is over. Sign in to allow the access again."),
            ),
        },
        StatusReason::PermissionsNotGranted => row(
            SHIELD,
            "Asya Drive has no access to your Drive",
            "Google's page has a box for Google Drive, and it wasn't ticked. Sign in again and tick \
             it."
                .to_owned(),
        ),
        StatusReason::BlockedByPolicy => SignedOut {
            secondary: Button::new(COPY_DETAILS, Action::CopyDetails),
            ..row(
                SHIELD,
                "Your organisation blocked the sign-in",
                "Its rules don't allow your client to use Google Drive. Your administrator can \
                 allow it: they need the client ID, which is in the details."
                    .to_owned(),
            )
        },
        StatusReason::ClientRefused => {
            let refusal = status
                .client_problem
                .as_deref()
                .and_then(refusal)
                .or_else(|| refusal(codes::CLIENT_SECRET_REPLACED_OR_GONE))?;
            SignedOut {
                secondary: refusal
                    .page
                    .map_or_else(|| Button::new("Sign in", Action::SignIn), open),
                primary: Some(change()),
                ..row(
                    if refusal.shield { SHIELD } else { TRIANGLE },
                    refusal.title,
                    refusal.body.to_owned(),
                )
            }
        }
        _ => return None,
    };
    if syncs {
        row.detail.push_str(" Your files are safe.");
    }
    Some(row)
}

/// The header of an account whose project has the API off (DESIGN §18.6). It waits, and is not
/// signed out.
pub(super) fn api_off(view: &mut AccountView, problem: &AccountProblem) {
    view.icon = TRIANGLE;
    view.tone = Tone::Warning;
    "The Google Drive API is off".clone_into(&mut view.title);
    view.detail = format!(
        "Google switched it off for your project{}, or it was never on. Switch it on, and syncing \
         goes on by itself. Your files are safe.",
        named(problem.project.as_deref())
    );
    view.extra = Button::new("Open folder", Action::OpenFolder);
    view.secondary = open(GooglePage::EnableApi);
    view.primary = Button::new("Check again", Action::CheckNow);
}

/// The body of the page "Switch on the Google Drive API" (DESIGN §18.5).
#[must_use]
pub fn switch_on_page(email: &str, project: Option<&str>) -> String {
    format!(
        "You're signed in as {}. Google only waits for the switch in your project{}. Select Enable \
         on its page; it can take a few minutes until it works.",
        isolated(email),
        named(project)
    )
}

/// That the sign-in will end, for an account that has one with an end (DESIGN §18.6).
#[must_use]
pub fn will_end(status: &AccountStatus, clock: &dyn Clock) -> Option<String> {
    let ends = status.sign_in_ends?;
    let why = match status.expiry {
        Some(Expiry::TimeLimit) => " You allowed the access until then.",
        Some(Expiry::TestingOrTimeLimit | Expiry::TestingOrTakenBack) => {
            " Your project may be in \"Testing\": select Publish app on its Audience page, then sign \
             in once more."
        }
        Some(Expiry::Unknown) | None => "",
    };
    Some(format!(
        "This sign-in ends on {}.{why}",
        day_month(ends, clock)
    ))
}

/// The banner that says so, with the words of its link: a warning once little time is left.
#[must_use]
pub fn ends(status: &AccountStatus, clock: &dyn Clock) -> Option<(BannerView, String)> {
    let text = will_end(status, clock)?;
    let soon = status.sign_in_ends?.saturating_sub(clock.now()) <= SOON;
    let first = match status.expiry {
        Some(Expiry::TestingOrTimeLimit | Expiry::TestingOrTakenBack) => open(GooglePage::Audience),
        _ => Button::default(),
    };
    Some((
        BannerView {
            tone: if soon { Tone::Warning } else { Tone::Accent },
            icon: SIGN_IN,
            text,
            command: String::new(),
            button: Button::new("Sign in", Action::SignIn),
            first,
        },
        "Your sign-in ends soon".to_owned(),
    ))
}

// ---- Changing the client ------------------------------------------------------------------------------

/// The caption of the dialog that changes the client, by what is in its ID field.
#[must_use]
pub fn change_note(same: bool, email: &str) -> String {
    if same {
        "Only the secret changes. You don't have to sign in again.".to_owned()
    } else {
        format!(
            "You'll sign in again with it, as {}. Until that works, Asya Drive keeps using the \
             current client.",
            isolated(email)
        )
    }
}

/// Google did not take the new secret; the old one stays.
pub const SECRET_NOT_TAKEN: &str = "Google doesn't accept this secret. The old one is still saved.";

/// Why the new secret could not be tried; `None` for an error with a page of its own.
#[must_use]
pub fn not_tried(error: &SignInError) -> Option<String> {
    let reason = match error.code.as_str() {
        codes::OFFLINE => "You're offline.",
        codes::THROTTLED => "Google asked Asya Drive to wait.",
        _ => return None,
    };
    Some(format!(
        "Asya Drive couldn't check it with Google, so nothing was changed. {reason}"
    ))
}

/// What the details of a file that could not be opened say; `why` is the system's.
#[must_use]
pub fn unreadable(why: &str) -> String {
    format!("Asya Drive error: unreadable\n{}", from_outside(why))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use asya_drive_ipc::types::AccountState;

    use super::*;
    use crate::accounts::{
        format::tests::{NOW, clock},
        service::Service,
    };

    const DAY: i64 = 24 * 60 * 60;

    fn status(reason: StatusReason) -> AccountStatus {
        AccountStatus {
            reason: Some(reason),
            ..AccountStatus::new(AccountState::SignedOut, "ada@example.com".to_owned())
        }
    }

    fn adding() -> Purpose<'static> {
        Purpose {
            service: Service::GOOGLE_DRIVE,
            again: None,
            added: None,
        }
    }

    fn failed(code: &str) -> Option<Failure> {
        let error = SignInError {
            code: code.to_owned(),
            ..SignInError::default()
        };
        failure(&error, adding())
    }

    #[test]
    fn a_secret_in_the_wrong_field_is_known_before_it_goes_anywhere() {
        let id = "1-a.apps.googleusercontent.com";
        for (text, typed) in [
            ("", TypedId::Empty),
            ("  \n", TypedId::Empty),
            (
                " 1-a.apps.googleusercontent.com ",
                TypedId::Id(id.to_owned()),
            ),
            ("GOCSPX-made-up", TypedId::Secret),
            ("\"GOCSPX-made-up\"", TypedId::Secret),
            // Both in one line: it holds the secret.
            (
                "1-a.apps.googleusercontent.com GOCSPX-made-up",
                TypedId::Secret,
            ),
            ("oldsecretwithoutitsprefix", TypedId::Other),
            ("12OldSecret-startingLikeAnID", TypedId::Other),
            // The same with a secret of an older form.
            ("1-a.apps.googleusercontent.com oldsecret", TypedId::Mixed),
            ("oldsecret\n1-a.apps.googleusercontent.com", TypedId::Mixed),
            (
                "1-a.apps.googleusercontent.com\",\"client_secret\":\"oldsecret",
                TypedId::Mixed,
            ),
            // A client's file cut short, and one with text after it: no whole file, and no ID.
            (
                "{\"client_id\":\"1-a.apps.googleusercontent.com\",\"client_secret\":\"old",
                TypedId::Mixed,
            ),
            (
                "{\"client_id\":\"1-a.apps.googleusercontent.com\",\"client_secret\":\"old\"} x",
                TypedId::Mixed,
            ),
            (".apps.googleusercontent.com", TypedId::Mixed),
            // A secret glued to its front; and what no typing could have led to.
            (
                "oldsecret123-abc.apps.googleusercontent.com",
                TypedId::Mixed,
            ),
            ("12-Old_1.apps.googleusercontent.com", TypedId::Mixed),
            ("1-a-b.apps.googleusercontent.com", TypedId::Mixed),
            // As the file has it.
            (
                "\"1-a.apps.googleusercontent.com\"",
                TypedId::Id(id.to_owned()),
            ),
            // Typed by hand, it is no ID until its last letter.
            ("1", TypedId::Started),
            ("1-", TypedId::Started),
            ("1-a", TypedId::Started),
            ("1.apps", TypedId::Started),
            ("1-a.apps.googleuser", TypedId::Started),
        ] {
            assert_eq!(TypedId::of(text), typed, "{text}");
            assert_eq!(
                typed.problem().is_none(),
                matches!(typed, TypedId::Id(_)),
                "{text}"
            );
            assert_eq!(
                typed.is_out_of_place(),
                matches!(typed, TypedId::Secret | TypedId::Mixed | TypedId::Other),
                "{text}"
            );
        }
        assert!(is_a_file(" {\"installed\": {}}\n"));
        for no in ["", "{", "}{", "1-a.apps.googleusercontent.com"] {
            assert!(!is_a_file(no), "{no}");
        }
    }

    /// The field is looked at whenever the keys rest, so no part of an ID may be taken away.
    #[test]
    fn an_id_can_be_typed_letter_by_letter() {
        for id in [
            "123456789012-abc123def.apps.googleusercontent.com",
            "123456789012.apps.googleusercontent.com",
        ] {
            for end in 1..id.len() {
                assert_eq!(TypedId::of(&id[..end]), TypedId::Started, "{}", &id[..end]);
            }
            assert_eq!(TypedId::of(id), TypedId::Id(id.to_owned()));
        }
    }

    #[test]
    fn every_code_of_googles_page_has_a_row_and_a_page() {
        let rows = answers();
        assert_eq!(rows[0].name, "Google hasn't verified this app");
        assert_eq!(rows.last().unwrap().name, "Something else");
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names[1..names.len() - 1],
            [
                "access_denied",
                "invalid_client",
                "client_user_mismatch",
                "redirect_uri_mismatch, invalid_request",
                "org_internal",
                "admin_policy_enforced",
                "deleted_client",
            ]
        );
        for row in &rows {
            assert_eq!(row.key.is_empty(), !row.note.is_empty(), "{}", row.name);
        }
        for (code, _) in GOOGLES_PAGE {
            assert!(names.iter().any(|name| name.contains(code)), "{code}");
            assert!(failed(meaning(code).unwrap()).is_some(), "{code}");
        }
        assert_eq!(meaning("something_new"), None);
    }

    /// Every row of DESIGN §18.5 that is Google's own.
    #[test]
    fn each_refusal_says_what_helps() {
        let again = Action::StartSignIn;
        let page = Action::GooglePage;
        let cases = [
            (codes::DECLINED, "Sign-in was cancelled", None, None),
            (
                codes::NOT_A_TEST_USER,
                "Your account isn't on the project's list",
                Some(page(GooglePage::Audience)),
                None,
            ),
            (
                codes::CLIENT_NOT_FOUND,
                "Google doesn't know this client",
                Some(again),
                Some(Action::ChangeClient),
            ),
            (
                codes::CLIENT_SECRET_WRONG,
                "The client secret is wrong",
                Some(page(GooglePage::Clients)),
                Some(Action::ChangeClient),
            ),
            (
                codes::CLIENT_DELETED,
                "This client was deleted",
                Some(page(GooglePage::Clients)),
                Some(Action::ChangeClient),
            ),
            (
                codes::CLIENT_MISSING,
                "Asya Drive doesn't have your client any more",
                Some(page(GooglePage::Clients)),
                Some(Action::ChangeClient),
            ),
            (
                codes::CLIENT_TYPE_WRONG,
                "This client isn't for a desktop app",
                Some(page(GooglePage::NewClient)),
                Some(Action::ChangeClient),
            ),
            (
                codes::CLIENT_OF_ORGANISATION,
                "This client is for an organisation's members",
                Some(again),
                Some(Action::ChangeClient),
            ),
            (
                codes::CLIENT_OF_ANOTHER_ACCOUNT,
                "This client belongs to another account",
                Some(again),
                Some(Action::ChangeClient),
            ),
            (
                codes::BLOCKED_BY_POLICY,
                "Your organisation blocked this sign-in",
                Some(Action::CopyDetails),
                None,
            ),
            (
                codes::PERMISSIONS_NOT_GRANTED,
                "Asya Drive didn't get access to your Drive",
                None,
                None,
            ),
            (
                codes::PROVIDER_ERROR,
                "Sign-in didn't work",
                Some(Action::CopyDetails),
                None,
            ),
        ];
        for (code, title, secondary, primary) in cases {
            let row = failed(code).unwrap();
            assert_eq!(row.title, title);
            assert_eq!(row.secondary.action, secondary, "{code}");
            assert_eq!(
                row.primary.and_then(|button| button.action),
                primary,
                "{code}"
            );
            for wrong in ["OneDrive", "Microsoft", "Entra"] {
                assert!(!row.body.contains(wrong), "{code}: {}", row.body);
            }
        }
        // The keyring's, the network's and this computer's have the words of every service.
        for code in [
            codes::OFFLINE,
            codes::LOCAL_FAILURE,
            codes::KEYRING_STILL_LOCKED,
        ] {
            assert!(failed(code).is_none(), "{code}");
        }
    }

    #[test]
    fn signing_in_again_names_the_account_that_is_missing_from_the_list() {
        let error = SignInError {
            code: codes::NOT_A_TEST_USER.to_owned(),
            ..SignInError::default()
        };
        let again = Purpose {
            again: Some(("Personal", "ada@example.com")),
            ..adding()
        };
        assert!(
            failure(&error, again)
                .unwrap()
                .body
                .contains("add \u{2068}ada@example.com\u{2069} there")
        );
    }

    #[test]
    fn why_a_sign_in_is_over_is_said_and_what_lasts_longer() {
        let expired = |expiry| {
            signed_out(
                &AccountStatus {
                    expiry,
                    ..status(StatusReason::Expired)
                },
                "ada@example.com",
                true,
            )
            .unwrap()
        };
        let audience = Some(Action::GooglePage(GooglePage::Audience));
        for (expiry, words, page) in [
            (Some(Expiry::TimeLimit), "for a limited time", None),
            (
                Some(Expiry::TestingOrTimeLimit),
                "good for 7 days",
                audience,
            ),
            (
                Some(Expiry::TestingOrTakenBack),
                "after about a week",
                audience,
            ),
            (Some(Expiry::Unknown), "is over", None),
            (None, "is over", None),
        ] {
            let row = expired(expiry);
            assert_eq!(row.title, "Sign in to keep syncing");
            assert!(row.detail.contains(words), "{}", row.detail);
            assert!(row.detail.ends_with("Your files are safe."));
            assert_eq!(row.secondary.action, page);
            assert!(row.primary.is_none(), "it is Sign in");
        }
        let bare = signed_out(&status(StatusReason::Ended), "ada@example.com", false).unwrap();
        assert_eq!(bare.title, "You're signed out");
        assert!(!bare.detail.contains("files"), "{}", bare.detail);
    }

    #[test]
    fn a_refused_client_can_be_changed_whatever_the_reason() {
        let refused = |problem: Option<&str>| {
            signed_out(
                &AccountStatus {
                    client_problem: problem.map(ToOwned::to_owned),
                    ..status(StatusReason::ClientRefused)
                },
                "ada@example.com",
                true,
            )
            .unwrap()
        };
        for (problem, title) in [
            (
                Some(codes::CLIENT_SECRET_REPLACED_OR_GONE),
                "Google refuses your client",
            ),
            (Some(codes::CLIENT_DELETED), "This client was deleted"),
            (
                Some(codes::CLIENT_TYPE_WRONG),
                "This client isn't for a desktop app",
            ),
            // A newer daemon's, and none.
            (Some("client_something_new"), "Google refuses your client"),
            (None, "Google refuses your client"),
        ] {
            let row = refused(problem);
            assert_eq!(row.title, title);
            assert_eq!(
                row.primary.and_then(|button| button.action),
                Some(Action::ChangeClient)
            );
        }
        assert!(signed_out(&status(StatusReason::Missing), "a", true).is_none());
    }

    #[test]
    fn an_end_is_said_from_the_start_and_warned_of_at_the_last() {
        let ending = |ends, expiry| AccountStatus {
            sign_in_ends: Some(ends),
            expiry: Some(expiry),
            ..AccountStatus::new(AccountState::UpToDate, "ada@example.com".to_owned())
        };
        let clock = clock();
        let (banner, _) = ends(&ending(NOW + 6 * DAY, Expiry::TestingOrTimeLimit), &clock).unwrap();
        assert_eq!(banner.tone, Tone::Accent);
        assert!(banner.text.starts_with("This sign-in ends on "));
        assert!(banner.text.contains("Publish app"));
        assert_eq!(
            banner.first.action,
            Some(Action::GooglePage(GooglePage::Audience))
        );
        let (banner, _) = ends(&ending(NOW + DAY, Expiry::TimeLimit), &clock).unwrap();
        assert_eq!(banner.tone, Tone::Warning);
        assert_eq!(banner.first, Button::default());
        assert_eq!(banner.button.action, Some(Action::SignIn));
        assert!(ends(&status(StatusReason::Ended), &clock).is_none());
    }

    #[test]
    fn every_problem_has_words_of_its_own() {
        let files = [
            ClientFileProblem::NotDesktop,
            ClientFileProblem::OtherFile,
            ClientFileProblem::NoSecret,
            ClientFileProblem::NotAClient,
            ClientFileProblem::Unreadable,
        ]
        .map(file_problem);
        assert_eq!(files.iter().collect::<HashSet<_>>().len(), files.len());
        let ids = [
            ClientIdProblem::Empty,
            ClientIdProblem::IsTheSecret,
            ClientIdProblem::Quoted,
            ClientIdProblem::NotGoogles,
            ClientIdProblem::Malformed,
        ]
        .map(id_problem);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
        let secrets = [
            ClientSecretProblem::Empty,
            ClientSecretProblem::IsTheId,
            ClientSecretProblem::Quoted,
            ClientSecretProblem::Hidden,
            ClientSecretProblem::Malformed,
        ]
        .map(secret_problem);
        assert_eq!(secrets.iter().collect::<HashSet<_>>().len(), secrets.len());
    }

    #[test]
    fn the_project_is_named_where_it_is_known() {
        assert!(switch_on(None).contains("shows the same project,"));
        assert!(switch_on(Some("asya-1")).contains("shows the project \u{2068}asya-1\u{2069},"));
        assert!(switch_on_page("ada@example.com", None).contains("in your project. Select"));
        assert_eq!(
            ready("123456789012-abcdef.apps.googleusercontent.com"),
            "Client \u{2068}123456789012\u{2069}… is ready."
        );
    }
}

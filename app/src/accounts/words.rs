//! The words of the account screens: which row of DESIGN's tables shows for each state, reason,
//! error and result (§5.2, §5.5, §7.3, §9.4, §15). Pure functions from what the daemon said to
//! the [`super::view`] values; the machine decides when they show.

use asya_drive_ipc::types::{
    AccountDetails, AccountKind, AccountProblem, AccountState, AccountStatus, AccountStorage,
    AccountSummary, RenameResult, SignInError, SignOutResult, StatusReason, StorageError,
    StorageLevel, TreeProblem, codes,
};

use super::{
    format::{Clock, Rounding, ago, size, wait_end},
    service::{Service, Words},
    states::{self, Facts},
    system::HERE,
    view::{AccountView, Action, Button, SignInStage, SignInView, StorageView, Tone},
};
use crate::text::{details_from_outside, from_outside, isolated};

pub mod google;

/// The line under **Cancel** while the password store's window is open (DESIGN §7.3).
pub const KEYRING_NOTE: &str = if cfg!(target_os = "linux") {
    "If you cancel, your desktop's window stays open; close it there."
} else {
    "If you cancel, the system's window stays open; close it there."
};

/// What a field says of a text that is no client ID (DESIGN §7.3).
pub const NOT_A_CLIENT_ID: &str =
    "That isn't a client ID. It looks like 1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f.";

const TRY_AGAIN: &str = "Try again";
const COPY_DETAILS: &str = "Copy details";
const UNKNOWN_STATE: &str = "Asya Drive can't show this account's state";
const COPY_REQUEST: &str = "Copy a request for your administrator";

// The icons, by their file names in Lucide 1.92 (DESIGN writes their aliases `shield-alert`,
// `triangle-alert` and `circle-alert`).
const CLOUD: &str = "cloud";
const KEY: &str = "key-round";
const SIGN_IN: &str = "log-in";
const SHIELD: &str = "shield-exclamation-point";
const TRIANGLE: &str = "triangle-exclamation-point";
const CIRCLE: &str = "circle-exclamation-point";

/// Why the background service gave no answer about an account that the window can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// It is of another version: it does not know the call, or its answer cannot be read.
    OtherVersion,
    /// It said that it could not.
    Refused,
}

/// What is said when the background service answers `Busy`: it could not begin, so nothing has
/// changed.
pub const STILL_WORKING: &str = "Asya Drive is still working on this account's files, or a disk with a synced folder doesn't \
     answer. Nothing was changed. Try again in a moment.";

/// What is said when the background service does not offer what was asked for any more.
pub const NOT_OFFERED: &str =
    "The account changed meanwhile, so this isn't possible any more. Nothing was changed.";

/// Whether `text` is a GUID, the shape of a client or tenant id.
#[must_use]
pub fn is_guid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// The client ID in `text`, as typed or pasted: trimmed, lower case. `None` when it is not one.
#[must_use]
pub fn client_id(text: &str) -> Option<String> {
    let text = text.trim();
    is_guid(text).then(|| text.to_ascii_lowercase())
}

/// What stands beside an address: "personal account" or "work or school account" of a `OneDrive`
/// account, and the service of another, which has no such kinds (DESIGN §18.8). Nothing for what
/// this version does not know.
#[must_use]
pub fn kind(summary: &AccountSummary) -> Option<&'static str> {
    let service = Service::of(summary);
    if !service.is_onedrive {
        return service.is_known.then_some(service.name);
    }
    match summary.kind {
        AccountKind::Personal => Some("personal account"),
        AccountKind::Work => Some("work or school account"),
        AccountKind::Unknown => None,
    }
}

/// The identity line: "{email} · personal account" (DESIGN §5.1). The user can select and copy
/// the address there, so isolates stand around it only where they do something: text in ASCII
/// has one direction, and a copied address must not hold characters nobody sees.
#[must_use]
pub fn identity(summary: &AccountSummary) -> String {
    identity_with(summary, kind(summary))
}

/// [`identity`] where accounts of several services can be added: "{email} · OneDrive, personal
/// account" (DESIGN §18.8).
#[must_use]
pub fn identity_among(summary: &AccountSummary) -> String {
    identity_with(summary, service_and_kind(summary).as_deref())
}

fn identity_with(summary: &AccountSummary, kind: Option<&str>) -> String {
    let email = from_outside(&summary.email);
    match kind {
        Some(kind) if email.is_ascii() => format!("{email} · {kind}"),
        Some(kind) => format!("\u{2068}{email}\u{2069} · {kind}"),
        None => email,
    }
}

/// [`kind`] where accounts of several services can be added: "OneDrive, personal account".
#[must_use]
pub fn service_and_kind(summary: &AccountSummary) -> Option<String> {
    let service = Service::of(summary);
    let kind = kind(summary);
    if service.is_onedrive {
        Some(kind.map_or_else(
            || service.name.to_owned(),
            |kind| format!("{}, {kind}", service.name),
        ))
    } else {
        kind.map(ToOwned::to_owned)
    }
}

/// The avatar's letter: the first letter or digit of the name, upper case.
#[must_use]
pub fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

/// The row's accessible name: "{name}, {service}, Up to date" (DESIGN §15.4). The service is left
/// out where the name says it already, and where it is not known.
#[must_use]
pub fn accessible_row(name: &str, service: Service, state: &str) -> String {
    let service = if service.is_known && name != service.name {
        service.name
    } else {
        ""
    };
    [name, service, state]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The status header of `summary`'s account (DESIGN §5.2, §5.6, §5.7, §15.5). Without `facts`
/// (the status was not read yet) the header is not ready.
#[must_use]
pub fn account(
    summary: &AccountSummary,
    facts: Option<Facts<'_>>,
    details: Option<&AccountDetails>,
    problem: &AccountProblem,
) -> AccountView {
    let mut view = named(summary);
    let service = Service::of(summary);
    let Some(facts) = facts else {
        return view;
    };
    view.ready = true;
    view.quiet = states::is_quiet(facts.status.state);
    if facts.status.state == AccountState::Waiting
        && facts.status.problem == Some(TreeProblem::ApiNotEnabled)
    {
        google::api_off(&mut view, problem);
    } else if let Some(header) = states::header(facts) {
        view.icon = header.icon;
        view.spinner = header.spinner;
        view.tone = header.tone;
        view.title = header.title;
        view.detail = header.detail;
        view.secondary = header.secondary;
        view.primary = header.primary;
        if facts.status.state == AccountState::FilesUnavailable {
            view.command = facts
                .status
                .files_command
                .as_deref()
                .map(from_outside)
                .unwrap_or_default();
        }
    } else {
        let folder = summary.setup_finished.then(|| {
            facts
                .path
                .map_or_else(|| service.its_folder(&summary.name), isolated)
        });
        header(
            &mut view,
            facts.status,
            service,
            folder.as_deref(),
            details,
            problem,
        );
    }
    if explains(facts.status.state)
        && let Some(details) = &problem.details
    {
        view.details = details_from_outside(details);
    }
    // Nothing to copy: no button that copies nothing.
    if view.details.is_empty() && view.secondary.action == Some(Action::CopyDetails) {
        view.secondary = Button::default();
    }
    view
}

/// Whether a state comes from an error, so `AccountProblem` has something to say of it and the
/// header has **Show details**.
#[must_use]
pub fn explains(state: AccountState) -> bool {
    matches!(
        state,
        AccountState::SignedOut
            | AccountState::SecretStoreMissing
            | AccountState::NoDefaultKeyring
            | AccountState::DriveReplaced
            | AccountState::Database
            | AccountState::FolderProblem
            | AccountState::FilesUnavailable
            | AccountState::Waiting
    )
}

/// Whether `AccountProblem` has something to say of this status: one that comes from an error, and a
/// project whose API is off, before there is a folder too.
#[must_use]
pub fn has_a_problem(status: &AccountStatus) -> bool {
    explains(status.state) || status.problem == Some(TreeProblem::ApiNotEnabled)
}

/// Whose page it is, without a header.
fn named(summary: &AccountSummary) -> AccountView {
    AccountView {
        id: summary.id.clone(),
        name: from_outside(&summary.name),
        identity: identity(summary),
        ..AccountView::default()
    }
}

/// The header of an account whose status could not be read (DESIGN §15.5); `problem` holds what
/// the background service said.
#[must_use]
pub fn unread_account(
    summary: &AccountSummary,
    unread: Unread,
    problem: &AccountProblem,
) -> AccountView {
    let (detail, primary) = match unread {
        // Asking again would give the same answer.
        Unread::OtherVersion => (
            "The background service is another version than this window. Close this window and \
             open it again; if that doesn't help, log out and back in.",
            Button::default(),
        ),
        Unread::Refused => (
            "The background service couldn't say how this account is. Try again; the details \
             below say what it was.",
            Button::new(TRY_AGAIN, Action::CheckNow),
        ),
    };
    AccountView {
        ready: true,
        icon: CLOUD,
        tone: Tone::Muted,
        title: UNKNOWN_STATE.to_owned(),
        detail: detail.to_owned(),
        primary,
        details: problem
            .details
            .as_deref()
            .map(details_from_outside)
            .unwrap_or_default(),
        ..named(summary)
    }
}

/// Fills in the circle, the texts and the buttons of a state of the sign-in; `folder` is the path
/// of the account's folder, in a sentence, when it has one.
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept in the order of DESIGN §5.2 so the two can be compared"
)]
fn header(
    view: &mut AccountView,
    status: &AccountStatus,
    service: Service,
    folder: Option<&str>,
    details: Option<&AccountDetails>,
    problem: &AccountProblem,
) {
    let email = isolated(&status.email);
    let sign_in = || Button::new("Sign in", Action::SignIn);
    let check = || Button::new(TRY_AGAIN, Action::CheckNow);
    let mut show = |icon, tone, title: &str, detail: String, secondary, primary| {
        view.icon = icon;
        view.tone = tone;
        title.clone_into(&mut view.title);
        view.detail = detail;
        view.secondary = secondary;
        view.primary = primary;
    };
    let none = Button::default;
    match status.state {
        AccountState::KeyringLocked => show(
            KEY,
            Tone::Muted,
            HERE.waiting_for_keyring,
            if folder.is_some() {
                "Unlock it so Asya Drive can keep syncing.".to_owned()
            } else {
                format!(
                    "Asya Drive keeps your sign-in in your {}, and it's locked. Unlock it so Asya Drive can \
                     read and save your sign-in.",
                    HERE.keyring
                )
            },
            none(),
            Button::new("Unlock", Action::Unlock),
        ),
        AccountState::SecretStoreMissing => {
            let (title, detail) = match status.reason {
                Some(StatusReason::NotRunning) => (
                    "Asya Drive can't reach your password store",
                    "Asya Drive keeps your sign-in in your system's password store, and none is \
                     running. Start it, or log out and back in.",
                ),
                Some(StatusReason::NoEncryption) => (
                    "Asya Drive can't use your password store",
                    "The password store running here only takes sign-ins sent unencrypted, which \
                     other programs could read on the way, so Asya Drive won't use it. Switch to \
                     one that encrypts them, such as GNOME Keyring, KWallet or KeePassXC.",
                ),
                _ => HERE.no_store.into(),
            };
            show(
                KEY,
                Tone::Warning,
                title,
                detail.to_owned(),
                none(),
                check(),
            );
        }
        AccountState::NoDefaultKeyring => show(
            KEY,
            Tone::Warning,
            "Asya Drive can't find your keyring",
            format!(
                "Your sign-in for {email} is kept in your password store's default keyring, and \
                 none is set. In the app that manages your passwords, make the keyring that \
                 holds it the default, then try again."
            ),
            none(),
            check(),
        ),
        AccountState::SignedOut => {
            let own = google::signed_out(status, &email, folder.is_some());
            let row = own.filter(|_| service.is_google).unwrap_or_else(|| {
                signed_out(
                    status.reason,
                    service,
                    &email,
                    folder.is_some(),
                    details,
                    problem,
                )
            });
            show(
                row.icon,
                Tone::Warning,
                row.title,
                row.detail,
                row.secondary,
                row.primary.unwrap_or_else(sign_in),
            );
            view.report = row.report;
            if folder.is_some() {
                view.extra = Button::new("Open folder", Action::OpenFolder);
            }
        }
        AccountState::DriveReplaced => show(
            "cloud-exclamation-point",
            Tone::Warning,
            &format!("Your {} was replaced", service.own),
            format!(
                "{email} now has a different {} from the one {} syncs with; your organisation may \
                 have recreated it. Syncing stopped to keep your files safe. Nothing was deleted.",
                service.own,
                folder.map_or_else(|| service.its_folder(""), ToOwned::to_owned)
            ),
            Button::new("Open folder", Action::OpenFolder),
            Button::new(
                &format!("Sync with the new {}…", service.own),
                Action::AdoptDrive,
            ),
        ),
        // The states of the folder and of syncing have their words in `states`; what is left is one
        // a newer daemon sent.
        _ => show(
            CLOUD,
            Tone::Muted,
            UNKNOWN_STATE,
            "The background service is a newer version than this window. Close this window and \
             open it again."
                .to_owned(),
            none(),
            none(),
        ),
    }
}

/// A signed-out row; without `primary`, its action is **Sign in**.
struct SignedOut {
    icon: &'static str,
    title: &'static str,
    detail: String,
    secondary: Button,
    primary: Option<Button>,
    report: bool,
}

#[allow(
    clippy::too_many_lines,
    reason = "one table, kept in the order of DESIGN §15.5 so the two can be compared"
)]
fn signed_out(
    reason: Option<StatusReason>,
    service: Service,
    email: &str,
    syncs: bool,
    details: Option<&AccountDetails>,
    problem: &AccountProblem,
) -> SignedOut {
    let organisation = organisation(problem.organisation.as_deref());
    let company = service.company_start;
    let row = |icon, title, detail| SignedOut {
        icon,
        title,
        detail,
        secondary: Button::default(),
        primary: None,
        report: false,
    };
    // With a folder every row says what became of the files (DESIGN §5.2).
    let stopped = |mut row: SignedOut| {
        if syncs {
            row.detail
                .push_str(" Syncing has stopped; your files are safe.");
        }
        row
    };
    stopped(match (reason, details) {
        (Some(StatusReason::Ended), _) if syncs => {
            return row(
                SIGN_IN,
                "Sign in to keep syncing",
                format!("{company} ended the sign-in for {email}. Your files are safe."),
            );
        }
        (Some(StatusReason::AccountMismatch), _) if syncs => {
            return row(
                SIGN_IN,
                "Sign in to keep syncing",
                format!(
                    "The saved sign-in for {email} belongs to a different account, so Asya Drive \
                     stopped using it. Sign in to keep syncing; your files are safe."
                ),
            );
        }
        (Some(StatusReason::Ended), _) => row(
            SIGN_IN,
            "You're signed out",
            format!("{company} ended the sign-in for {email}. Sign in to continue."),
        ),
        (Some(StatusReason::AccountMismatch), _) => row(
            SIGN_IN,
            "You're signed out",
            format!(
                "The saved sign-in for {email} belongs to a different account, so Asya Drive \
                 stopped using it. Sign in to continue."
            ),
        ),
        (Some(StatusReason::Missing), _) => SignedOut {
            secondary: Button::new(TRY_AGAIN, Action::CheckNow),
            ..row(
                KEY,
                "Asya Drive can't find your sign-in",
                if cfg!(target_os = "linux") {
                    format!(
                        "Your password store's default keyring has no sign-in for {email} that Asya \
                         Drive can use. If you changed your default keyring, make the old one the \
                         default again and try again; otherwise sign in again."
                    )
                } else {
                    format!(
                        "Your {} has no sign-in for {email} that Asya Drive can use. Sign in again to continue.",
                        HERE.keyring
                    )
                },
            )
        },
        // These three are about Microsoft's own things and its built-in client ID (DESIGN §18.9).
        (Some(StatusReason::AdminConsentRequired), _) if service.is_onedrive => SignedOut {
            secondary: Button::new(COPY_REQUEST, Action::CopyRequest),
            ..row(
                SHIELD,
                "Your organisation has to approve Asya Drive",
                format!(
                    "{} now lets only approved apps reach work files, so Asya Drive can't reach \
                     the files of {email}. Ask your IT administrator to approve Asya Drive, then \
                     sign in again.",
                    organisation.start
                ),
            )
        },
        (Some(StatusReason::BlockedByPolicy), _) => SignedOut {
            secondary: Button::new(COPY_DETAILS, Action::CopyDetails),
            ..row(
                SHIELD,
                "Your organisation blocked the sign-in",
                format!(
                    "A rule of {} no longer lets {email} sign in from this app or this device. \
                     Your IT administrator can tell you why, and the details help them; then \
                     sign in again.",
                    organisation.inside
                ),
            )
        },
        (Some(StatusReason::PermissionsNotGranted), _) => row(
            SHIELD,
            "Asya Drive lost permissions it needs",
            format!(
                "The sign-in for {email} no longer gives Asya Drive every permission it needs. \
                 Sign in again and accept every permission Asya Drive asks for. If your \
                 organisation decides which permissions apps get, your IT administrator can \
                 grant them."
            ),
        ),
        (Some(StatusReason::ClientRefused), Some(details))
            if service.is_onedrive && details.builtin_client_id =>
        {
            SignedOut {
                secondary: Button::new("Use your own client ID…", Action::ChangeClientId),
                report: true,
                ..row(
                    SHIELD,
                    "Microsoft refused Asya Drive's sign-in",
                    format!(
                        "Microsoft no longer accepts the sign-in Asya Drive uses for {email}. Sign \
                         in again; if that fails too, use a client ID of your own and report the \
                         problem."
                    ),
                )
            }
        }
        (Some(StatusReason::ClientRefused), Some(_)) if service.is_onedrive => SignedOut {
            secondary: Button::new("Change client ID…", Action::ChangeClientId),
            primary: Some(Button::new(
                "Sign in with the built-in ID",
                Action::SignInBuiltIn,
            )),
            ..row(
                SHIELD,
                "Microsoft refused your client ID",
                format!(
                    "{email} signs in with a client ID of your own, and Microsoft no longer \
                     accepts it: it may have been deleted or changed in the Microsoft Entra \
                     admin center. Sign in with Asya Drive's built-in ID, or change the client ID."
                ),
            )
        },
        // A newer daemon's reason, no reason, or a refused client ID whose kind is not known.
        _ => row(
            SIGN_IN,
            "You're signed out",
            format!("Asya Drive can't use the sign-in for {email} any more. Sign in to continue."),
        ),
    })
}

/// "{Organisation}" at the start of a sentence and inside one (DESIGN §5.2, §7.3).
struct Organisation {
    start: String,
    inside: String,
}

fn organisation(name: Option<&str>) -> Organisation {
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => Organisation {
            start: isolated(name),
            inside: isolated(name),
        },
        None => Organisation {
            start: "Your organisation".to_owned(),
            inside: "your organisation".to_owned(),
        },
    }
}

/// The request **Copy a request for your administrator** copies (DESIGN §7.3). `address` is
/// used only when it is exactly the admin consent address the daemon builds, `client_id` only
/// when it is a client ID; without one, it is read from the address.
#[must_use]
pub fn administrator_request(client_id: Option<&str>, address: Option<&str>) -> String {
    let address = address.and_then(|address| Some((address, consent_client_id(address)?)));
    // The one the administrator approves with the link; never two different ones.
    let client_id = address
        .map(|(_, id)| id)
        .or(client_id.filter(|id| is_guid(id)));
    let who = client_id.map_or_else(String::new, |id| format!(" (client ID {id})"));
    let how = address.map_or_else(
        || {
            "Approve it in the Microsoft Entra admin center under Enterprise applications."
                .to_owned()
        },
        |(address, _)| format!("Approve it here: {address}"),
    );
    format!(
        "Please approve the app Asya Drive{who} for our organisation. It syncs OneDrive files on \
         {} and asks for: read and write the user's files, read the user's profile, stay \
         signed in. {how}",
        HERE.name
    )
}

/// The client ID in `address` when it is
/// `https://login.microsoftonline.com/{tid}/adminconsent?client_id={id}` with two GUIDs, and
/// nothing else.
fn consent_client_id(address: &str) -> Option<&str> {
    let rest = address.strip_prefix("https://login.microsoftonline.com/")?;
    let (tenant, id) = rest.split_once("/adminconsent?client_id=")?;
    (is_guid(tenant) && is_guid(id)).then_some(id)
}

/// **Try again** beside the freshness line.
fn check_again(checking: bool) -> Button {
    Button::new(
        if checking { "Checking…" } else { TRY_AGAIN },
        Action::CheckNow,
    )
    .busy(checking)
}

/// The Storage card (DESIGN §5.5). `unread` says why the last read gave nothing, `storage` is
/// what an earlier one gave, and `checking` is a check or read this window asked for and has not
/// heard of yet.
#[must_use]
pub fn storage(
    storage: Option<&AccountStorage>,
    unread: Option<Unread>,
    checking: bool,
    service: Service,
    clock: &dyn Clock,
) -> StorageView {
    if let Some(unread) = unread {
        return unread_storage(storage, unread, checking, service, clock);
    }
    let Some(storage) = storage else {
        return StorageView::default();
    };
    let checking = checking || storage.checking;
    let retry = match storage.last_error {
        Some(StorageError::Offline | StorageError::Provider) => check_again(checking),
        _ => Button::default(),
    };
    let reason = match storage.last_error {
        Some(StorageError::Offline) => "You're offline.".to_owned(),
        Some(StorageError::Provider) => format!("{} didn't answer.", service.company_start),
        Some(StorageError::Throttled) => format!(
            "{} asked Asya Drive to wait; it tries again by itself.",
            service.company_start
        ),
        Some(StorageError::ProviderNotOffered) => {
            format!("This version of Asya Drive doesn't work with {service}.")
        }
        _ => String::new(),
    };
    let Some(used) = storage.used else {
        return if storage.last_error.is_none() {
            StorageView {
                figure: "Checking storage…".to_owned(),
                first_check: true,
                ..StorageView::default()
            }
        } else {
            StorageView {
                figure: "Couldn't check your storage.".to_owned(),
                freshness: reason,
                retry,
                ..StorageView::default()
            }
        };
    };
    let freshness = match (storage.last_error, storage.updated_at) {
        (Some(_), Some(updated)) => format!("Last updated {}. {reason}", ago(updated, clock))
            .trim_end()
            .to_owned(),
        (Some(_), None) => reason,
        (None, _) => String::new(),
    };
    StorageView {
        known: true,
        freshness,
        retry,
        ..figure(used, storage, service)
    }
}

/// The card when the background service did not say what the storage is: never left out without
/// a word (DESIGN §5.5). A figure it gave before stays, with its age.
fn unread_storage(
    storage: Option<&AccountStorage>,
    unread: Unread,
    checking: bool,
    service: Service,
    clock: &dyn Clock,
) -> StorageView {
    let (reason, retry) = match unread {
        Unread::OtherVersion => (
            "The background service is another version than this window.",
            Button::default(),
        ),
        Unread::Refused => (
            "The background service couldn't say.",
            check_again(checking),
        ),
    };
    let Some((storage, used)) = storage.and_then(|storage| Some((storage, storage.used?))) else {
        return StorageView {
            figure: "Couldn't read your storage.".to_owned(),
            freshness: reason.to_owned(),
            retry,
            ..StorageView::default()
        };
    };
    StorageView {
        known: true,
        freshness: storage.updated_at.map_or_else(
            || reason.to_owned(),
            |updated| format!("Last updated {}. {reason}", ago(updated, clock)),
        ),
        retry,
        ..figure(used, storage, service)
    }
}

/// The figure, the bar and the state line of a level.
fn figure(used: u64, storage: &AccountStorage, service: Service) -> StorageView {
    let (total, level) = (storage.total, storage.level);
    let (own, make_room) = (service.storage, service.make_room);
    let (note, in_bin) = if service.is_google {
        google_counts(storage)
    } else {
        (String::new(), String::new())
    };
    let used_text = size(used, Rounding::Down);
    let total = total.filter(|total| *total > 0);
    let (Some(total), false) = (total, level == StorageLevel::NoLimit) else {
        return StorageView {
            figure: format!("{used_text} used"),
            note: format!(
                "{} doesn't report a storage limit for this account.",
                service.company_start
            ),
            ..StorageView::default()
        };
    };
    let figure = format!("{used_text} of {} used", size(total, Rounding::Nearest));
    // Whole percent, rounded down; the bar takes the same share, exactly enough for its pixels.
    let share = |used: u64| u128::from(used) * 10_000 / u128::from(total);
    let filled = u32::try_from(share(used).min(10_000)).unwrap_or(10_000);
    let filled = f64::from(filled) / 10_000.0;
    let percent = match share(used) / 100 {
        0 if used > 0 => "less than 1 percent".to_owned(),
        percent => format!("{percent} percent"),
    };
    match level {
        StorageLevel::Full => StorageView {
            figure,
            filled: Some(1.0),
            tone: Tone::Danger,
            value_text: "full".to_owned(),
            state: format!("Your {own} is full. {make_room}"),
            note,
            in_bin,
            level: "full",
            ..StorageView::default()
        },
        StorageLevel::Over => StorageView {
            figure,
            filled: Some(1.0),
            tone: Tone::Danger,
            value_text: "over the limit".to_owned(),
            state: format!(
                "Your {own} is {} over its limit. {make_room}",
                size(used.saturating_sub(total), Rounding::Up)
            ),
            note,
            in_bin,
            level: "over",
            ..StorageView::default()
        },
        StorageLevel::NearlyFull => StorageView {
            figure,
            filled: Some(filled),
            tone: Tone::Warning,
            value_text: percent,
            state: format!(
                "Your {own} is almost full: {} left.",
                size(total.saturating_sub(used), Rounding::Down)
            ),
            note,
            in_bin,
            level: "nearlyFull",
            ..StorageView::default()
        },
        // A level this version does not know shows its figures and claims nothing.
        StorageLevel::Normal | StorageLevel::NoLimit | StorageLevel::Unknown => StorageView {
            figure,
            filled: Some(filled),
            tone: Tone::Accent,
            value_text: percent,
            note,
            ..StorageView::default()
        },
    }
}

/// From how much on the trash on Google Drive is worth naming.
const IN_BIN_WORTH_NAMING: u64 = 100 << 20;

/// What Google's figure is made of, and what of it can be freed (DESIGN §18.8): the caption under the
/// bar, and the one for a storage that is nearly full.
fn google_counts(storage: &AccountStorage) -> (String, String) {
    let in_drive = storage.used_in_drive.map_or_else(String::new, |bytes| {
        format!(" {} of it is in Drive.", size(bytes, Rounding::Down))
    });
    let in_bin = storage
        .used_in_trash
        .filter(|bytes| *bytes >= IN_BIN_WORTH_NAMING)
        .map_or_else(String::new, |bytes| {
            format!(
                "{} is in the trash on Google Drive. Emptying it there frees the space.",
                size(bytes, Rounding::Down)
            )
        });
    (
        format!("Google counts Drive, Gmail and Photos together.{in_drive}"),
        in_bin,
    )
}

/// What a sign-in is for, as far as its words depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Purpose<'a> {
    /// What the account's service is called.
    pub service: Service,
    /// The account signed in again: its name and address; `None` when one is added.
    pub again: Option<(&'a str, &'a str)>,
    /// The account `already_added` names, when the window knows it.
    pub added: Option<Added<'a>>,
}

/// An account that is added already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Added<'a> {
    /// Its address.
    pub email: &'a str,
    /// It has a sync folder.
    pub finished: bool,
    /// The folder's path, when the window knows it.
    pub path: Option<&'a str>,
}

/// The state a failed sign-in shows (DESIGN §7.3, "Which row shows"; §5.2 for a busy account).
#[must_use]
pub fn failed_sign_in(error: &SignInError, purpose: Purpose<'_>, clock: &dyn Clock) -> SignInView {
    let row = failure_row(error, purpose, clock);
    let details = if error.details.trim().is_empty() {
        format!("Asya Drive error: {}", error.code)
    } else {
        error.details.clone()
    };
    SignInView {
        stage: SignInStage::Error,
        icon: row.icon,
        tone: row.tone,
        title: row.title,
        body: row.body,
        cancel: row.cancel,
        secondary: row.secondary,
        primary: row
            .primary
            .unwrap_or_else(|| Button::new(TRY_AGAIN, Action::StartSignIn)),
        report: row.report,
        details: details_from_outside(&details),
        advanced: row.advanced && purpose.again.is_none(),
        advanced_open: row.advanced,
        ..SignInView::default()
    }
}

/// One row of the table of errors; without `primary`, its action is **Try again**.
#[derive(Default)]
struct Failure {
    icon: &'static str,
    tone: Tone,
    title: String,
    body: String,
    cancel: bool,
    secondary: Button,
    primary: Option<Button>,
    report: bool,
    advanced: bool,
}

/// `busy`: only the window writes this code, for the D-Bus error `Busy` (DESIGN §5.2).
pub const BUSY: &str = "busy";
/// `too_many_accounts`: the window writes it for the D-Bus error `TooManyAccounts`.
pub const TOO_MANY_ACCOUNTS: &str = "too_many_accounts";
/// `too_many_sign_ins`: the window writes it for the D-Bus error `TooManySignIns`.
pub const TOO_MANY_SIGN_INS: &str = "too_many_sign_ins";

#[allow(
    clippy::too_many_lines,
    reason = "one table, kept in the order of DESIGN §7.3 so the two can be compared"
)]
fn failure_row(error: &SignInError, purpose: Purpose<'_>, clock: &dyn Clock) -> Failure {
    let row = |icon, tone, title: &str, body: &str| Failure {
        icon,
        tone,
        title: title.to_owned(),
        body: body.to_owned(),
        ..Failure::default()
    };
    let copy_details = || Button::new(COPY_DETAILS, Action::CopyDetails);
    let service = purpose.service;
    if service.is_google
        && let Some(row) = google::failure(error, purpose)
    {
        return row;
    }
    let Words {
        company,
        company_start,
        ..
    } = *service;
    match error.code.as_str() {
        codes::NO_SECRET_STORE => match error.reason {
            Some(StatusReason::NotRunning) => row(
                KEY,
                Tone::Warning,
                "Asya Drive needs a password store",
                "To keep you signed in, Asya Drive stores a key in your system's password store \
                 (the Secret Service), and none is running. Install one of these, log out and \
                 back in, then try again: GNOME Keyring (gnome-keyring), KWallet (kwalletd6), or \
                 KeePassXC with its Secret Service integration turned on.",
            ),
            Some(StatusReason::NoEncryption) => row(
                KEY,
                Tone::Warning,
                "Your password store can't take your sign-in safely",
                "Asya Drive sends your sign-in to the password store only encrypted, and the one \
                 running here doesn't accept that: other programs could read an unencrypted one \
                 on its way. Use a password store that does, such as GNOME Keyring, KWallet or \
                 KeePassXC, then try again.",
            ),
            _ if !cfg!(target_os = "linux") => {
                let [title, text] = HERE.no_store;
                row(KEY, Tone::Warning, title, text)
            }
            _ => row(
                KEY,
                Tone::Warning,
                "Asya Drive couldn't use your password store",
                "Your system's password store didn't answer as expected, so Asya Drive couldn't \
                 save your sign-in. Try again; if it keeps happening, log out and back in.",
            ),
        },
        codes::KEYRING_STILL_LOCKED => Failure {
            cancel: true,
            ..row(
                KEY,
                Tone::Warning,
                &format!("The {} is still locked", HERE.keyring),
                "Asya Drive can't save your sign-in until it is unlocked.",
            )
        },
        codes::NO_KEYRING_OPEN => Failure {
            cancel: true,
            ..row(
                KEY,
                Tone::Warning,
                "No keyring is open",
                "Asya Drive can't save your sign-in until your password store has a keyring open.",
            )
        },
        codes::NO_DEFAULT_KEYRING => row(
            KEY,
            Tone::Warning,
            "Choose a default keyring",
            "Asya Drive saves your sign-in in your password store's default keyring, and none is \
             set. In the app that manages your passwords, make one of your keyrings the default, \
             then try again.",
        ),
        codes::ADMIN_CONSENT_REQUIRED if service.is_onedrive => Failure {
            secondary: Button::new(COPY_REQUEST, Action::CopyRequest),
            advanced: true,
            ..row(
                SHIELD,
                Tone::Warning,
                "Your organisation has to approve Asya Drive",
                &format!(
                    "{} lets only approved apps reach work files. Ask your IT administrator to \
                     approve Asya Drive, or use a client ID of your own {}.",
                    organisation(error.organisation.as_deref()).start,
                    if purpose.again.is_some() {
                        "in Settings › Accounts"
                    } else {
                        "under Advanced"
                    }
                ),
            )
        },
        codes::BLOCKED_BY_POLICY => Failure {
            secondary: copy_details(),
            advanced: true,
            ..row(
                SHIELD,
                Tone::Warning,
                "Your organisation blocked this sign-in",
                "Its rules don't allow signing in from this app or this device. Your IT \
                 administrator can tell you why; the details below help them.",
            )
        },
        codes::CANCELLED_BY_USER => row(
            SIGN_IN,
            Tone::Muted,
            "Sign-in was cancelled",
            "Nothing was changed. You can try again whenever you like.",
        ),
        codes::TIMED_OUT => row(
            SIGN_IN,
            Tone::Muted,
            "Sign-in took too long",
            "The sign-in page stopped waiting after 10 minutes. Start again to get a new one.",
        ),
        codes::OFFLINE => row(
            "cloud-off",
            Tone::Muted,
            &format!("Can't reach {company}"),
            "Check your internet connection, then try again.",
        ),
        codes::ALREADY_ADDED => Failure {
            primary: Some(match purpose.added {
                None => Button::default(),
                Some(Added { finished: true, .. }) => {
                    Button::new("Show account", Action::ShowAccount)
                }
                Some(_) => Button::new("Continue setup", Action::ShowAccount),
            }),
            ..row(
                "cloud-check",
                Tone::Muted,
                "This account is already added",
                &purpose.added.map_or_else(
                    || "Asya Drive already has this account.".to_owned(),
                    |added| {
                        let email = isolated(added.email);
                        match added.path {
                            _ if !added.finished => {
                                format!("{email} is already added; its setup isn't finished.")
                            }
                            Some(path) => format!("{email} already syncs to {}.", isolated(path)),
                            None => format!("{email} is already added."),
                        }
                    },
                ),
            )
        },
        codes::NO_DRIVE if service.is_onedrive => row(
            "cloud-exclamation-point",
            Tone::Warning,
            "This account has no OneDrive yet",
            &format!(
                "Microsoft creates a work or school OneDrive the first time it is opened. Open \
                 OneDrive on the web once with {}, then try again. If your organisation doesn't \
                 give you OneDrive, your IT administrator can tell you.",
                error
                    .email
                    .as_deref()
                    .map_or_else(|| "this account".to_owned(), isolated)
            ),
        ),
        codes::DIFFERENT_ACCOUNT => {
            let other = error.other_email.as_deref().map_or_else(
                || "You signed in with another account.".to_owned(),
                |other| format!("You signed in as {}.", isolated(other)),
            );
            let wanted = purpose.again.map_or_else(String::new, |(_, email)| {
                format!(" Sign in as {} to continue.", isolated(email))
            });
            row(
                TRIANGLE,
                Tone::Warning,
                "That's a different account",
                &format!("{other}{wanted}"),
            )
        }
        codes::THROTTLED => row(
            "clock",
            Tone::Muted,
            &format!("{company_start} asked Asya Drive to wait"),
            &format!(
                "{company_start} is handling too many requests and asked Asya Drive to wait before \
                 signing in. {}",
                error.retry_at.map_or_else(
                    || "Try again in a few minutes.".to_owned(),
                    |end| format!("Try again after {}.", wait_end(end, clock))
                )
            ),
        ),
        codes::PERMISSIONS_NOT_GRANTED => Failure {
            secondary: copy_details(),
            ..row(
                SHIELD,
                Tone::Warning,
                "Asya Drive didn't get the permissions it needs",
                &format!(
                    "The sign-in finished without permission to {}. Try again and accept every \
                     permission Asya Drive asks for. If your organisation decides which \
                     permissions apps get, your IT administrator can grant them.",
                    missing_permissions(error.missing.as_deref().unwrap_or_default())
                ),
            )
        },
        codes::INVALID_RESPONSE => Failure {
            secondary: copy_details(),
            report: true,
            ..row(
                CIRCLE,
                Tone::Danger,
                "Sign-in didn't work",
                &format!(
                    "{company_start}'s answer wasn't what Asya Drive expected. Try again; if it \
                     happens again, copy the details and report the problem."
                ),
            )
        },
        codes::LOCAL_FAILURE => Failure {
            secondary: copy_details(),
            report: true,
            ..row(
                CIRCLE,
                Tone::Danger,
                "Sign-in couldn't start",
                &format!(
                    "The problem is on this computer, not at {company}. Try again; if it happens \
                     again, copy the details and report the problem."
                ),
            )
        },
        codes::PROVIDER_ERROR => Failure {
            secondary: copy_details(),
            ..row(
                CIRCLE,
                Tone::Danger,
                "Sign-in didn't work",
                &format!(
                    "{company_start} answered with an error. The details below say what it was."
                ),
            )
        },
        codes::PROVIDER_NOT_OFFERED => Failure {
            // Trying again gives the same answer.
            primary: Some(Button::default()),
            ..row(
                TRIANGLE,
                Tone::Warning,
                &states::not_offered(service),
                if purpose.again.is_some() {
                    states::KEPT_AS_IT_IS
                } else {
                    "Update Asya Drive, or add an account of another service."
                },
            )
        },
        TOO_MANY_ACCOUNTS => row(
            TRIANGLE,
            Tone::Warning,
            "Asya Drive can't add more accounts",
            "Asya Drive keeps at most 1,000 accounts, and that many are added. Sign out of one you \
             no longer use, then try again.",
        ),
        TOO_MANY_SIGN_INS => row(
            SIGN_IN,
            Tone::Muted,
            "Too many sign-ins at once",
            "Other Asya Drive windows or the command line are signing in right now. Finish or \
             cancel one of those sign-ins, then try again.",
        ),
        BUSY => row(
            SIGN_IN,
            Tone::Muted,
            &format!(
                "{} is busy",
                purpose
                    .again
                    .map_or_else(|| "The account".to_owned(), |(name, _)| isolated(name))
            ),
            "Another Asya Drive window or the command line is signing in to this account or \
             signing out of it. Finish or cancel it there, then try again.",
        ),
        _ => Failure {
            secondary: copy_details(),
            ..row(
                CIRCLE,
                Tone::Danger,
                "Sign-in didn't work",
                "Asya Drive ran into a problem it can't describe here. The details below say what \
                 it was.",
            )
        },
    }
}

/// "{what}" of "Permissions missing", in plain words (DESIGN §7.3).
fn missing_permissions(missing: &[String]) -> &'static str {
    let has = |scope: &str| missing.iter().any(|name| name.eq_ignore_ascii_case(scope));
    match (has("Files.ReadWrite.All"), has("User.Read")) {
        (true, true) => "read and change your files, and read your profile",
        (true, false) => "read and change your files",
        (false, true) => "read your profile",
        // Scopes this version does not know; the details name them.
        (false, false) => "do everything it needs",
    }
}

/// The first sentence of "The sign-in couldn't be deleted" (DESIGN §9.4); `None` for a result
/// that has another state.
#[must_use]
pub fn undeletable(result: SignOutResult, reason: Option<StatusReason>) -> Option<&'static str> {
    match (result, reason) {
        (SignOutResult::KeyringStillLocked, _) => Some(HERE.still_locked),
        (SignOutResult::NoSecretStore, Some(StatusReason::NotRunning)) => {
            Some("No password store is running.")
        }
        (SignOutResult::NoSecretStore, _) => Some(HERE.silent_store),
        (SignOutResult::NoDefaultKeyring, _) => Some("Your password store has no default keyring."),
        _ => None,
    }
}

/// The details the window writes for a result that came with none (DESIGN §9.4).
#[must_use]
pub fn sign_out_details(result: SignOutResult, reason: Option<StatusReason>) -> String {
    let code = match result {
        SignOutResult::KeyringStillLocked => "keyring_still_locked",
        SignOutResult::NoSecretStore => "no_secret_store",
        SignOutResult::NoDefaultKeyring => "no_default_keyring",
        SignOutResult::Failed => codes::LOCAL_FAILURE,
        SignOutResult::Ok | SignOutResult::Cancelled | SignOutResult::Unknown => "unknown_result",
    };
    let reason = match (result, reason) {
        (SignOutResult::NoSecretStore, Some(StatusReason::NotRunning)) => "\nReason: not_running",
        (SignOutResult::NoSecretStore, Some(StatusReason::NotAnswering)) => {
            "\nReason: not_answering"
        }
        _ => "",
    };
    format!("Asya Drive error: {code}{reason}")
}

/// What Settings says under a Name field whose text was not taken (DESIGN §9.4); empty when it
/// was.
#[must_use]
pub fn rename(result: RenameResult) -> &'static str {
    match result {
        RenameResult::Ok => "",
        RenameResult::Empty => "Enter a name.",
        RenameResult::TooLong => "Use at most 64 characters.",
        RenameResult::ForbiddenCharacter => {
            "A name can't contain control or text-direction characters."
        }
        RenameResult::Unknown => "Asya Drive can't use this name.",
    }
}

#[cfg(test)]
mod tests {
    use asya_drive_ipc::types::GooglePage;
    use proptest::prelude::*;

    use super::*;
    use crate::accounts::format::tests::{NOW, clock};
    use crate::accounts::system::as_here;

    const TENANT: &str = "11111111-2222-3333-4444-555555555555";
    const CLIENT: &str = "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f";
    const GB: u64 = 1 << 30;

    fn summary() -> AccountSummary {
        AccountSummary {
            id: "a".repeat(32),
            name: "Personal".to_owned(),
            provider: "onedrive".to_owned(),
            kind: AccountKind::Personal,
            email: "ada@example.com".to_owned(),
            state: AccountState::SetupNotFinished,
            setup_finished: false,
        }
    }

    fn shown(
        state: AccountState,
        reason: Option<StatusReason>,
        builtin: bool,
        problem: &AccountProblem,
    ) -> AccountView {
        shown_of(&summary(), state, reason, builtin, problem)
    }

    /// The header of an account that has a folder.
    fn syncing(state: AccountState, reason: Option<StatusReason>) -> AccountView {
        let summary = AccountSummary {
            setup_finished: true,
            ..summary()
        };
        shown_of(&summary, state, reason, true, &with_details())
    }

    fn shown_of(
        summary: &AccountSummary,
        state: AccountState,
        reason: Option<StatusReason>,
        builtin: bool,
        problem: &AccountProblem,
    ) -> AccountView {
        account(
            summary,
            Some(Facts {
                library: None,
                status: &AccountStatus {
                    reason,
                    ..AccountStatus::new(state, "ada@example.com".to_owned())
                },
                service: Service::of(summary),
                kind: summary.kind,
                path: summary.setup_finished.then_some("~/OneDrive"),
                root: None,
                progress: None,
                files: None,
                clock: &clock(),
            }),
            Some(&AccountDetails {
                client_id: CLIENT.to_owned(),
                builtin_client_id: builtin,
                path: None,
            }),
            problem,
        )
    }

    fn with_details() -> AccountProblem {
        AccountProblem {
            details: Some("Asya Drive error: x\nAADSTS1".to_owned()),
            ..AccountProblem::default()
        }
    }

    /// Every row of DESIGN §15.5: its icon, tone, title and buttons.
    #[test]
    #[allow(clippy::too_many_lines, reason = "the table of DESIGN §15.5")]
    fn each_state_has_its_header() {
        use AccountState as State;
        use StatusReason as Reason;
        let cases = [
            (
                State::SetupNotFinished,
                None,
                true,
                "cloud",
                Tone::Muted,
                "Finish setting up",
                "",
                "Continue setup",
            ),
            (
                State::KeyringLocked,
                None,
                true,
                "key-round",
                Tone::Muted,
                "Waiting for your keyring",
                "",
                "Unlock",
            ),
            (
                State::SecretStoreMissing,
                Some(Reason::NotRunning),
                true,
                "key-round",
                Tone::Warning,
                "Asya Drive can't reach your password store",
                "",
                "Try again",
            ),
            (
                State::SecretStoreMissing,
                Some(Reason::NotAnswering),
                true,
                "key-round",
                Tone::Warning,
                "Asya Drive can't reach your password store",
                "",
                "Try again",
            ),
            (
                State::SecretStoreMissing,
                Some(Reason::NoEncryption),
                true,
                "key-round",
                Tone::Warning,
                "Asya Drive can't use your password store",
                "",
                "Try again",
            ),
            (
                State::NoDefaultKeyring,
                None,
                true,
                "key-round",
                Tone::Warning,
                "Asya Drive can't find your keyring",
                "",
                "Try again",
            ),
            (
                State::SignedOut,
                Some(Reason::Ended),
                true,
                "log-in",
                Tone::Warning,
                "You're signed out",
                "",
                "Sign in",
            ),
            (
                State::SignedOut,
                Some(Reason::AccountMismatch),
                true,
                "log-in",
                Tone::Warning,
                "You're signed out",
                "",
                "Sign in",
            ),
            (
                State::SignedOut,
                Some(Reason::Missing),
                true,
                "key-round",
                Tone::Warning,
                "Asya Drive can't find your sign-in",
                "Try again",
                "Sign in",
            ),
            (
                State::SignedOut,
                Some(Reason::AdminConsentRequired),
                true,
                "shield-exclamation-point",
                Tone::Warning,
                "Your organisation has to approve Asya Drive",
                "Copy a request for your administrator",
                "Sign in",
            ),
            (
                State::SignedOut,
                Some(Reason::BlockedByPolicy),
                true,
                "shield-exclamation-point",
                Tone::Warning,
                "Your organisation blocked the sign-in",
                "Copy details",
                "Sign in",
            ),
            (
                State::SignedOut,
                Some(Reason::PermissionsNotGranted),
                true,
                "shield-exclamation-point",
                Tone::Warning,
                "Asya Drive lost permissions it needs",
                "",
                "Sign in",
            ),
            (
                State::SignedOut,
                Some(Reason::ClientRefused),
                false,
                "shield-exclamation-point",
                Tone::Warning,
                "Microsoft refused your client ID",
                "Change client ID…",
                "Sign in with the built-in ID",
            ),
            (
                State::SignedOut,
                Some(Reason::ClientRefused),
                true,
                "shield-exclamation-point",
                Tone::Warning,
                "Microsoft refused Asya Drive's sign-in",
                "Use your own client ID…",
                "Sign in",
            ),
            (
                State::SignedOut,
                Some(Reason::Unknown),
                true,
                "log-in",
                Tone::Warning,
                "You're signed out",
                "",
                "Sign in",
            ),
            (
                State::SignedOut,
                None,
                true,
                "log-in",
                Tone::Warning,
                "You're signed out",
                "",
                "Sign in",
            ),
        ];
        for (state, reason, builtin, icon, tone, title, secondary, primary) in cases {
            let view = shown(state, reason, builtin, &with_details());
            let case = format!("{state:?} {reason:?}");
            assert_eq!(view.icon, icon, "{case}");
            assert_eq!(view.tone, tone, "{case}");
            // Only Linux has a store that is a program of its own, which may not be running, and several keyrings.
            let only_linux = reason == Some(Reason::NotRunning) || state == State::NoDefaultKeyring;
            let title = if only_linux {
                title.to_owned()
            } else {
                as_here(title)
            };
            assert_eq!(view.title, title, "{case}");
            assert_eq!(view.secondary.text, secondary, "{case}");
            assert_eq!(view.primary.text, primary, "{case}");
            assert_eq!(
                view.report,
                reason == Some(Reason::ClientRefused) && builtin,
                "{case}"
            );
            let quiet = matches!(state, State::SetupNotFinished | State::KeyringLocked);
            assert_eq!(view.details.is_empty(), quiet, "{case}");
            assert!(view.ready);
        }
    }

    /// The rows of DESIGN §5.2 that differ once the account has a folder.
    #[test]
    fn a_folder_is_named_and_its_files_are_safe() {
        for reason in [
            StatusReason::Ended,
            StatusReason::AccountMismatch,
            StatusReason::Missing,
            StatusReason::AdminConsentRequired,
            StatusReason::BlockedByPolicy,
            StatusReason::PermissionsNotGranted,
            StatusReason::ClientRefused,
            StatusReason::Unknown,
        ] {
            let view = syncing(AccountState::SignedOut, Some(reason));
            assert!(
                view.detail.ends_with("our files are safe."),
                "{reason:?}: {}",
                view.detail
            );
            assert_eq!(view.extra.action, Some(Action::OpenFolder), "{reason:?}");
            assert_eq!(
                shown(AccountState::SignedOut, Some(reason), true, &with_details()).extra,
                Button::default(),
                "there is no folder to open"
            );
        }
        let view = syncing(AccountState::KeyringLocked, None);
        assert_eq!(view.detail, "Unlock it so Asya Drive can keep syncing.");
        let view = syncing(AccountState::DriveReplaced, None);
        assert_eq!(view.title, "Your OneDrive was replaced");
        assert!(
            view.detail
                .contains("\u{2068}~/OneDrive\u{2069} syncs with")
        );
        assert_eq!(view.secondary.action, Some(Action::OpenFolder));
        assert_eq!(view.primary.action, Some(Action::AdoptDrive));
        assert_ne!(view.details, "");
    }

    #[test]
    fn an_account_that_syncs_already_is_named_with_its_folder() {
        let error = SignInError {
            code: codes::ALREADY_ADDED.to_owned(),
            ..SignInError::default()
        };
        let shown = |path| {
            let added = Added {
                email: "ada@example.com",
                finished: true,
                path,
            };
            let purpose = Purpose {
                service: Service::ONEDRIVE,
                again: None,
                added: Some(added),
            };
            failed_sign_in(&error, purpose, &clock())
        };
        let view = shown(Some("~/OneDrive"));
        assert_eq!(
            view.body,
            "\u{2068}ada@example.com\u{2069} already syncs to \u{2068}~/OneDrive\u{2069}."
        );
        assert_eq!(view.primary.text, "Show account");
        assert_eq!(
            shown(None).body,
            "\u{2068}ada@example.com\u{2069} is already added."
        );
    }

    #[test]
    fn an_error_state_without_details_offers_none() {
        let view = shown(
            AccountState::SignedOut,
            Some(StatusReason::BlockedByPolicy),
            true,
            &AccountProblem::default(),
        );
        assert_eq!(view.details, "");
        assert_eq!(view.secondary, Button::default());
    }

    #[test]
    fn the_organisation_is_named_when_microsoft_named_it() {
        let named = AccountProblem {
            organisation: Some("Contoso\u{202E}".to_owned()),
            ..AccountProblem::default()
        };
        let reason = Some(StatusReason::AdminConsentRequired);
        let view = shown(AccountState::SignedOut, reason, true, &named);
        assert!(
            view.detail
                .starts_with("\u{2068}Contoso\\u{202E}\u{2069} now lets only"),
            "{}",
            view.detail
        );
        let view = shown(
            AccountState::SignedOut,
            reason,
            true,
            &AccountProblem::default(),
        );
        assert!(view.detail.starts_with("Your organisation now lets only"));
        let reason = Some(StatusReason::BlockedByPolicy);
        let view = shown(
            AccountState::SignedOut,
            reason,
            true,
            &AccountProblem::default(),
        );
        assert!(
            view.detail
                .starts_with("A rule of your organisation no longer")
        );
    }

    #[test]
    fn a_status_not_read_yet_shows_no_header() {
        let view = account(&summary(), None, None, &AccountProblem::default());
        assert!(!view.ready);
        assert_eq!(view.identity, "ada@example.com · personal account");
    }

    #[test]
    fn a_status_that_cannot_be_read_says_so() {
        let problem = AccountProblem {
            details: Some("Asya Drive error: x\nmade up\u{202E}".to_owned()),
            ..AccountProblem::default()
        };
        let view = unread_account(&summary(), Unread::Refused, &problem);
        assert!(view.ready);
        assert_eq!(view.title, "Asya Drive can't show this account's state");
        assert_eq!(view.primary, Button::new("Try again", Action::CheckNow));
        assert_eq!(view.details, "Asya Drive error: x\nmade up\\u{202E}");
        assert_eq!(view.identity, "ada@example.com · personal account");
        // The same answer would come again: no button that changes nothing.
        let view = unread_account(&summary(), Unread::OtherVersion, &problem);
        assert!(view.detail.contains("another version than this window"));
        assert_eq!(view.primary, Button::default());
    }

    /// An address that could turn the direction of the line stands in isolates; an ordinary one
    /// is copied from the page as it is.
    #[test]
    fn only_an_address_that_needs_isolates_gets_them() {
        let mut summary = summary();
        assert!(!identity(&summary).contains('\u{2068}'));
        summary.email = "\u{5d0}@example.com".to_owned();
        assert_eq!(
            identity(&summary),
            "\u{2068}\u{5d0}@example.com\u{2069} · personal account"
        );
        // Google doesn't say of which kind an account is.
        summary.email = "ada@example.com".to_owned();
        summary.provider = "google".to_owned();
        assert_eq!(identity(&summary), "ada@example.com · Google Drive");
        summary.provider = "something_new".to_owned();
        assert_eq!(identity(&summary), "ada@example.com");
    }

    #[test]
    fn a_row_is_named_with_its_state() {
        assert_eq!(
            accessible_row("Personal", Service::ONEDRIVE, "Up to date"),
            "Personal, OneDrive, Up to date"
        );
        assert_eq!(
            accessible_row("Work", Service::ONEDRIVE, "Needs attention"),
            "Work, OneDrive, Needs attention"
        );
        assert_eq!(
            accessible_row("Work", Service::ONEDRIVE, ""),
            "Work, OneDrive"
        );
        // Said once where the account is called that, and not at all where it is not known.
        for (service, name) in [
            (Service::GOOGLE_DRIVE, "Google Drive"),
            (Service::UNKNOWN, "Work"),
        ] {
            assert_eq!(
                accessible_row(name, service, "Paused"),
                format!("{name}, Paused")
            );
        }
        assert_eq!(initial("  élan"), "É");
        assert_eq!(initial("…"), "");
    }

    /// What only Microsoft has never shows for an account of another service: its approvals, its
    /// admin center, a built-in client ID, a drive that is made on the first visit.
    #[test]
    fn an_account_of_another_service_is_not_sent_to_microsoft() {
        for provider in ["google", "something_new"] {
            let summary = AccountSummary {
                provider: provider.to_owned(),
                ..summary()
            };
            let service = Service::of(&summary);
            for reason in [
                StatusReason::AdminConsentRequired,
                StatusReason::ClientRefused,
                StatusReason::Ended,
            ] {
                for builtin in [true, false] {
                    let view = shown_of(
                        &summary,
                        AccountState::SignedOut,
                        Some(reason),
                        builtin,
                        &with_details(),
                    );
                    let text = format!("{view:?}");
                    assert!(!text.contains("Microsoft"), "{text}");
                    assert_ne!(view.secondary.action, Some(Action::ChangeClientId));
                    assert_ne!(view.secondary.action, Some(Action::CopyRequest));
                }
            }
            let purpose = Purpose {
                service,
                again: Some(("Work", "ada@example.com")),
                added: None,
            };
            for code in [
                codes::ADMIN_CONSENT_REQUIRED,
                codes::NO_DRIVE,
                codes::OFFLINE,
                codes::THROTTLED,
                codes::INVALID_RESPONSE,
                codes::LOCAL_FAILURE,
                codes::PROVIDER_ERROR,
            ] {
                let view = failed_sign_in(&failure(code), purpose, &clock());
                let text = format!("{view:?}");
                assert!(
                    !text.contains("Microsoft") && !text.contains("OneDrive"),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn google_s_storage_is_more_than_its_drive() {
        let storage = |level, used| {
            super::storage(
                Some(&checked(used, Some(100 << 30), level)),
                None,
                false,
                Service::GOOGLE_DRIVE,
                &clock(),
            )
        };
        assert_eq!(
            storage(StorageLevel::NearlyFull, 97 << 30).state,
            "Your Google storage is almost full: 3 GB left."
        );
        assert_eq!(
            storage(StorageLevel::Full, 100 << 30).state,
            "Your Google storage is full. Free up space in Drive, Gmail or Photos, or get more from \
             Google, to add files."
        );
        assert_eq!(
            storage(StorageLevel::NoLimit, 1 << 30).note,
            "Google doesn't report a storage limit for this account."
        );
    }

    #[test]
    fn what_google_counts_is_said_and_a_large_trash_named_when_space_is_short() {
        let show = |level, used_in_drive, used_in_trash, service| {
            let storage = AccountStorage {
                used_in_drive,
                used_in_trash,
                ..checked(97 << 30, Some(100 << 30), level)
            };
            super::storage(Some(&storage), None, false, service, &clock())
        };
        let google = Service::GOOGLE_DRIVE;
        let view = show(
            StorageLevel::NearlyFull,
            Some(40 << 30),
            Some(2 << 30),
            google,
        );
        assert_eq!(
            view.note,
            "Google counts Drive, Gmail and Photos together. 40 GB of it is in Drive."
        );
        assert_eq!(
            view.in_bin,
            "2 GB is in the trash on Google Drive. Emptying it there frees the space."
        );
        // Google did not say how much, or there is not enough to be worth the trouble.
        let view = show(StorageLevel::Full, None, Some(50 << 20), google);
        assert_eq!(view.note, "Google counts Drive, Gmail and Photos together.");
        assert_eq!(view.in_bin, "");
        // With space left nobody has to empty anything.
        assert_eq!(
            show(StorageLevel::Normal, None, Some(2 << 30), google).in_bin,
            ""
        );
        let view = show(
            StorageLevel::NearlyFull,
            Some(40 << 30),
            Some(2 << 30),
            Service::ONEDRIVE,
        );
        assert_eq!((view.note.as_str(), view.in_bin.as_str()), ("", ""));
    }

    #[test]
    fn beside_accounts_of_another_service_each_names_its_own() {
        let onedrive = summary();
        assert_eq!(identity(&onedrive), "ada@example.com · personal account");
        assert_eq!(
            identity_among(&onedrive),
            "ada@example.com · OneDrive, personal account"
        );
        let google = AccountSummary {
            provider: "google".to_owned(),
            ..summary()
        };
        assert_eq!(identity_among(&google), "ada@example.com · Google Drive");
        assert_eq!(identity_among(&google), identity(&google));
    }

    #[test]
    fn an_api_that_is_off_has_its_header_before_any_other_wait() {
        let google = AccountSummary {
            provider: "google".to_owned(),
            setup_finished: true,
            ..summary()
        };
        // Before there is a folder too.
        let mut status = AccountStatus::new(AccountState::SetupNotFinished, google.email.clone());
        assert!(!has_a_problem(&status));
        status.problem = Some(TreeProblem::ApiNotEnabled);
        assert!(has_a_problem(&status));
        status.state = AccountState::Waiting;
        let problem = AccountProblem {
            project: Some("asya-drive-1".to_owned()),
            ..with_details()
        };
        let view = account(
            &google,
            Some(Facts {
                library: None,
                status: &status,
                service: Service::GOOGLE_DRIVE,
                kind: google.kind,
                path: Some("~/Google Drive"),
                root: None,
                progress: None,
                files: None,
                clock: &clock(),
            }),
            None,
            &problem,
        );
        assert_eq!(view.title, "The Google Drive API is off");
        assert!(view.detail.contains("asya-drive-1"));
        assert_eq!(view.primary.action, Some(Action::CheckNow));
        assert_eq!(
            view.secondary.action,
            Some(Action::GooglePage(GooglePage::EnableApi))
        );
    }

    fn checked(used: u64, total: Option<u64>, level: StorageLevel) -> AccountStorage {
        AccountStorage {
            used: Some(used),
            total,
            level,
            updated_at: Some(NOW - 120),
            checking: false,
            last_error: None,
            used_in_drive: None,
            used_in_trash: None,
        }
    }

    #[test]
    fn each_level_has_its_figure_bar_and_line() {
        let show = |used, total, level| {
            storage(
                Some(&checked(used, total, level)),
                None,
                false,
                Service::ONEDRIVE,
                &clock(),
            )
        };
        let view = show(312 * GB, Some(1024 * GB), StorageLevel::Normal);
        assert_eq!(view.figure, "312 GB of 1 TB used");
        assert_eq!(view.filled, Some(0.3046));
        assert_eq!(view.value_text, "30 percent");
        assert_eq!((view.state.as_str(), view.level), ("", ""));
        assert_eq!(view.freshness, "");
        let view = show(5, Some(5 * GB), StorageLevel::Normal);
        assert_eq!(view.value_text, "less than 1 percent");
        let view = show(0, Some(5 * GB), StorageLevel::Normal);
        assert_eq!(view.value_text, "0 percent");
        let view = show(47 * GB / 10, Some(5 * GB), StorageLevel::NearlyFull);
        assert_eq!(view.tone, Tone::Warning);
        assert_eq!(view.state, "Your OneDrive is almost full: 307 MB left.");
        let view = show(5 * GB, Some(5 * GB), StorageLevel::Full);
        assert_eq!((view.filled, view.tone), (Some(1.0), Tone::Danger));
        assert_eq!(view.value_text, "full");
        let view = show(6 * GB + 1, Some(5 * GB), StorageLevel::Over);
        assert_eq!(
            view.state,
            "Your OneDrive is 1.1 GB over its limit. Free up space or get more storage from \
             Microsoft to add files to it."
        );
        assert_eq!(view.value_text, "over the limit");
        for total in [None, Some(0)] {
            let view = show(3 * GB, total, StorageLevel::NoLimit);
            assert_eq!(view.figure, "3 GB used");
            assert_eq!(view.filled, None);
            assert!(view.note.starts_with("Microsoft doesn't report"));
        }
    }

    #[test]
    fn what_is_not_fresh_says_so() {
        let failed = |last_error| {
            let storage_ = AccountStorage {
                last_error: Some(last_error),
                ..checked(GB, Some(5 * GB), StorageLevel::Normal)
            };
            storage(Some(&storage_), None, false, Service::ONEDRIVE, &clock())
        };
        let view = failed(StorageError::Offline);
        assert_eq!(
            view.freshness,
            "Last updated 2 minutes ago. You're offline."
        );
        assert_eq!(view.retry.text, "Try again");
        let view = failed(StorageError::Provider);
        assert_eq!(
            view.freshness,
            "Last updated 2 minutes ago. Microsoft didn't answer."
        );
        let view = failed(StorageError::Throttled);
        assert!(view.freshness.ends_with("it tries again by itself."));
        assert_eq!(view.retry, Button::default());
        let view = failed(StorageError::ProviderNotOffered);
        assert!(view.freshness.ends_with(" doesn't work with OneDrive."));
        assert_eq!(view.retry, Button::default());
        for error in [
            StorageError::NeedsSignIn,
            StorageError::KeyringLocked,
            StorageError::NoSecretStore,
            StorageError::NoDefaultKeyring,
            StorageError::DriveReplaced,
            StorageError::Unknown,
        ] {
            let view = failed(error);
            assert_eq!(view.freshness, "Last updated 2 minutes ago.", "{error:?}");
            assert_eq!(view.retry, Button::default());
        }
    }

    #[test]
    fn a_sign_in_this_version_has_no_service_for_offers_nothing_that_cannot_help() {
        let error = failure(codes::PROVIDER_NOT_OFFERED);
        let again = Purpose {
            service: Service::GOOGLE_DRIVE,
            again: Some(("Work", "ada@example.com")),
            added: None,
        };
        let view = failed_sign_in(&error, again, &clock());
        assert_eq!(
            view.title,
            "This version of Asya Drive can't sync Google Drive"
        );
        assert!(view.body.contains("are kept as they are"));
        assert_eq!(view.primary, Button::default());
        let view = failed_sign_in(
            &error,
            Purpose {
                again: None,
                ..again
            },
            &clock(),
        );
        assert!(view.body.starts_with("Update Asya Drive"));
    }

    #[test]
    fn a_storage_that_cannot_be_read_says_so() {
        let show = |before: Option<&AccountStorage>, unread, checking| {
            storage(before, Some(unread), checking, Service::ONEDRIVE, &clock())
        };
        let view = show(None, Unread::Refused, false);
        assert_eq!(view.figure, "Couldn't read your storage.");
        assert_eq!(view.freshness, "The background service couldn't say.");
        assert_eq!(view.retry, Button::new("Try again", Action::CheckNow));
        assert!(!view.known && view.filled.is_none());
        assert!(show(None, Unread::Refused, true).retry.busy);
        let view = show(None, Unread::OtherVersion, false);
        assert_eq!(
            view.freshness,
            "The background service is another version than this window."
        );
        assert_eq!(view.retry, Button::default());
        // What it said before stays on screen, with its age.
        let before = checked(GB, Some(5 * GB), StorageLevel::Normal);
        let view = show(Some(&before), Unread::Refused, false);
        assert_eq!(view.figure, "1 GB of 5 GB used");
        assert_eq!(
            view.freshness,
            "Last updated 2 minutes ago. The background service couldn't say."
        );
        assert!(view.known && view.filled.is_some());
    }

    #[test]
    fn a_storage_never_checked_says_what_happens() {
        assert_eq!(
            storage(None, None, false, Service::ONEDRIVE, &clock()),
            StorageView::default()
        );
        let never = AccountStorage {
            used: None,
            total: None,
            level: StorageLevel::Normal,
            updated_at: None,
            checking: true,
            last_error: None,
            used_in_drive: None,
            used_in_trash: None,
        };
        let view = storage(Some(&never), None, false, Service::ONEDRIVE, &clock());
        assert_eq!(view.figure, "Checking storage…");
        assert!(view.first_check && !view.known);
        let offline = AccountStorage {
            checking: false,
            last_error: Some(StorageError::Offline),
            ..never
        };
        let view = storage(Some(&offline), None, false, Service::ONEDRIVE, &clock());
        assert_eq!(view.figure, "Couldn't check your storage.");
        assert_eq!(view.freshness, "You're offline.");
        let view = storage(Some(&offline), None, true, Service::ONEDRIVE, &clock());
        assert_eq!(
            view.retry,
            Button::new("Checking…", Action::CheckNow).busy(true)
        );
    }

    fn failure(code: &str) -> SignInError {
        SignInError {
            code: code.to_owned(),
            details: format!("Asya Drive error: {code}\nmore"),
            ..SignInError::default()
        }
    }

    const ADDING: Purpose<'_> = Purpose {
        service: Service::ONEDRIVE,
        again: None,
        added: None,
    };

    /// Every row of DESIGN §7.3 and §15.1: title, icon, tone and buttons.
    /// The title of a failed sign-in when the place for the sign-ins cannot be used.
    const NO_STORE: &str = if cfg!(target_os = "linux") {
        "Asya Drive couldn't use your password store"
    } else {
        HERE.no_store[0]
    };

    #[test]
    #[allow(clippy::too_many_lines, reason = "the table of DESIGN §7.3")]
    fn each_error_has_its_row() {
        let cases = [
            (
                "no_secret_store",
                NO_STORE,
                "key-round",
                Tone::Warning,
                "",
                false,
            ),
            (
                "keyring_still_locked",
                "The keyring is still locked",
                "key-round",
                Tone::Warning,
                "",
                false,
            ),
            (
                "no_keyring_open",
                "No keyring is open",
                "key-round",
                Tone::Warning,
                "",
                false,
            ),
            (
                "no_default_keyring",
                "Choose a default keyring",
                "key-round",
                Tone::Warning,
                "",
                false,
            ),
            (
                "admin_consent_required",
                "Your organisation has to approve Asya Drive",
                "shield-exclamation-point",
                Tone::Warning,
                "Copy a request for your administrator",
                false,
            ),
            (
                "blocked_by_policy",
                "Your organisation blocked this sign-in",
                "shield-exclamation-point",
                Tone::Warning,
                "Copy details",
                false,
            ),
            (
                "cancelled_by_user",
                "Sign-in was cancelled",
                "log-in",
                Tone::Muted,
                "",
                false,
            ),
            (
                "timed_out",
                "Sign-in took too long",
                "log-in",
                Tone::Muted,
                "",
                false,
            ),
            (
                "offline",
                "Can't reach Microsoft",
                "cloud-off",
                Tone::Muted,
                "",
                false,
            ),
            (
                "no_drive",
                "This account has no OneDrive yet",
                "cloud-exclamation-point",
                Tone::Warning,
                "",
                false,
            ),
            (
                "different_account",
                "That's a different account",
                "triangle-exclamation-point",
                Tone::Warning,
                "",
                false,
            ),
            (
                "throttled",
                "Microsoft asked Asya Drive to wait",
                "clock",
                Tone::Muted,
                "",
                false,
            ),
            (
                "permissions_not_granted",
                "Asya Drive didn't get the permissions it needs",
                "shield-exclamation-point",
                Tone::Warning,
                "Copy details",
                false,
            ),
            (
                "invalid_response",
                "Sign-in didn't work",
                "circle-exclamation-point",
                Tone::Danger,
                "Copy details",
                true,
            ),
            (
                "local_failure",
                "Sign-in couldn't start",
                "circle-exclamation-point",
                Tone::Danger,
                "Copy details",
                true,
            ),
            (
                "provider_error",
                "Sign-in didn't work",
                "circle-exclamation-point",
                Tone::Danger,
                "Copy details",
                false,
            ),
            (
                "too_many_accounts",
                "Asya Drive can't add more accounts",
                "triangle-exclamation-point",
                Tone::Warning,
                "",
                false,
            ),
            (
                "too_many_sign_ins",
                "Too many sign-ins at once",
                "log-in",
                Tone::Muted,
                "",
                false,
            ),
            (
                "from_a_newer_daemon",
                "Sign-in didn't work",
                "circle-exclamation-point",
                Tone::Danger,
                "Copy details",
                false,
            ),
        ];
        for (code, title, icon, tone, secondary, report) in cases {
            let view = failed_sign_in(&failure(code), ADDING, &clock());
            // Only Linux has several keyrings, of which none may be open or the default.
            let only_linux = matches!(code, "no_keyring_open" | "no_default_keyring");
            let title = if only_linux {
                title.to_owned()
            } else {
                as_here(title)
            };
            assert_eq!(view.title, title, "{code}");
            assert_eq!(view.icon, icon, "{code}");
            assert_eq!(view.tone, tone, "{code}");
            assert_eq!(view.secondary.text, secondary, "{code}");
            assert_eq!(view.primary.text, "Try again", "{code}");
            assert_eq!(view.report, report, "{code}");
            assert_eq!(view.details, format!("Asya Drive error: {code}\nmore"));
            let advanced = matches!(code, "admin_consent_required" | "blocked_by_policy");
            assert_eq!(view.advanced, advanced, "{code}");
            let dismissed = matches!(code, "keyring_still_locked" | "no_keyring_open");
            assert_eq!(view.cancel, dismissed, "{code}");
            // Only one row says Microsoft answered with an error.
            assert_eq!(
                view.body.starts_with("Microsoft answered"),
                code == "provider_error"
            );
        }
    }

    #[test]
    fn the_password_store_s_reasons_differ() {
        let body = |reason| {
            let error = SignInError {
                reason,
                ..failure(codes::NO_SECRET_STORE)
            };
            failed_sign_in(&error, ADDING, &clock()).title
        };
        assert_eq!(
            body(Some(StatusReason::NotRunning)),
            "Asya Drive needs a password store"
        );
        assert_eq!(
            body(Some(StatusReason::NoEncryption)),
            "Your password store can't take your sign-in safely"
        );
        assert_eq!(body(None), NO_STORE);
    }

    #[test]
    fn the_words_carry_what_the_daemon_sent() {
        let again = Purpose {
            service: Service::ONEDRIVE,
            again: Some(("Work", "ada@example.com")),
            added: None,
        };
        let error = SignInError {
            other_email: Some("bob@example.com".to_owned()),
            ..failure(codes::DIFFERENT_ACCOUNT)
        };
        assert_eq!(
            failed_sign_in(&error, again, &clock()).body,
            "You signed in as \u{2068}bob@example.com\u{2069}. Sign in as \
             \u{2068}ada@example.com\u{2069} to continue."
        );
        let busy = failed_sign_in(&failure(BUSY), again, &clock());
        assert_eq!(busy.title, "\u{2068}Work\u{2069} is busy");
        let consent = failed_sign_in(&failure(codes::ADMIN_CONSENT_REQUIRED), again, &clock());
        assert!(consent.body.ends_with("in Settings › Accounts."));
        assert!(!consent.advanced, "a dialog has no Advanced section");

        let mut error = failure(codes::THROTTLED);
        assert!(
            failed_sign_in(&error, ADDING, &clock())
                .body
                .ends_with("Try again in a few minutes.")
        );
        error.retry_at = Some(NOW + 3600);
        assert!(
            failed_sign_in(&error, ADDING, &clock())
                .body
                .ends_with("Try again after 11:25.")
        );

        let mut error = failure(codes::PERMISSIONS_NOT_GRANTED);
        for (missing, words) in [
            (
                vec!["Files.ReadWrite.All"],
                "to read and change your files.",
            ),
            (vec!["User.Read"], "to read your profile."),
            (
                vec!["User.Read", "Files.ReadWrite.All"],
                "to read and change your files, and read your profile.",
            ),
            (vec!["Mail.Read"], "to do everything it needs."),
        ] {
            error.missing = Some(missing.into_iter().map(ToOwned::to_owned).collect());
            let body = failed_sign_in(&error, ADDING, &clock()).body;
            assert!(body.contains(words), "{body}");
        }
    }

    #[test]
    fn an_account_already_added_can_be_shown_when_it_is_known() {
        let known = Purpose {
            service: Service::ONEDRIVE,
            again: None,
            added: Some(Added {
                email: "ada@example.com",
                finished: false,
                path: None,
            }),
        };
        let view = failed_sign_in(&failure(codes::ALREADY_ADDED), known, &clock());
        assert_eq!(
            view.body,
            "\u{2068}ada@example.com\u{2069} is already added; its setup isn't finished."
        );
        assert_eq!(view.primary.action, Some(Action::ShowAccount));
        let view = failed_sign_in(&failure(codes::ALREADY_ADDED), ADDING, &clock());
        assert_eq!(view.primary, Button::default());
    }

    #[test]
    fn an_error_without_details_names_its_code() {
        let error = SignInError {
            code: "odd\u{202E}".to_owned(),
            ..SignInError::default()
        };
        assert_eq!(
            failed_sign_in(&error, ADDING, &clock()).details,
            "Asya Drive error: odd\\u{202E}"
        );
    }

    #[test]
    fn client_ids_are_trimmed_and_checked() {
        assert_eq!(
            client_id(&format!("  {}\n", CLIENT.to_uppercase())),
            Some(CLIENT.to_owned())
        );
        for bad in ["", "1a2b", &CLIENT.replace('-', ""), &format!("{CLIENT}0")] {
            assert_eq!(client_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_administrator_s_request_takes_only_the_address_we_know() {
        let good =
            format!("https://login.microsoftonline.com/{TENANT}/adminconsent?client_id={CLIENT}");
        assert_eq!(
            administrator_request(Some(CLIENT), Some(&good)),
            format!(
                "Please approve the app Asya Drive (client ID {CLIENT}) for our organisation. It \
                 syncs OneDrive files on {} and asks for: read and write the user's files, \
                 read the user's profile, stay signed in. Approve it here: {good}",
                HERE.name
            )
        );
        // The client ID of an account not added yet is read from the address.
        assert!(administrator_request(None, Some(&good)).contains(CLIENT));
        for bad in [
            format!("{good}&x=1"),
            good.replace("https", "http"),
            good.replace("microsoftonline", "example"),
            good.replace(TENANT, "common"),
        ] {
            let request = administrator_request(None, Some(&bad));
            assert!(request.ends_with("under Enterprise applications."));
            assert!(!request.contains("http"), "{request}");
            assert!(!request.contains("client ID"), "{request}");
        }
    }

    #[test]
    fn sign_out_results_have_their_sentences_and_details() {
        use SignOutResult as Result;
        assert_eq!(
            undeletable(Result::KeyringStillLocked, None),
            Some(HERE.still_locked)
        );
        assert_eq!(
            undeletable(Result::NoSecretStore, Some(StatusReason::NotRunning)),
            Some("No password store is running.")
        );
        assert_eq!(
            undeletable(Result::NoSecretStore, Some(StatusReason::NotAnswering)),
            Some(HERE.silent_store)
        );
        assert_eq!(
            undeletable(Result::NoDefaultKeyring, None),
            Some("Your password store has no default keyring.")
        );
        assert_eq!(undeletable(Result::Failed, None), None);
        assert_eq!(
            sign_out_details(Result::NoSecretStore, Some(StatusReason::NotRunning)),
            "Asya Drive error: no_secret_store\nReason: not_running"
        );
        assert_eq!(
            sign_out_details(Result::KeyringStillLocked, None),
            "Asya Drive error: keyring_still_locked"
        );
    }

    proptest! {
        /// Whatever text the daemon sends, no view holds a character that could reorder or
        /// break the text around it, apart from our own isolates and the lines of details.
        #[test]
        fn no_text_from_outside_reaches_a_view_unescaped(
            code in ".*",
            details in any::<String>(),
            name in any::<String>(),
        ) {
            let error = SignInError {
                code,
                details,
                organisation: Some(name.clone()),
                other_email: Some(name.clone()),
                email: Some(name.clone()),
                ..SignInError::default()
            };
            let view = failed_sign_in(&error, ADDING, &clock());
            for text in [&view.title, &view.body, &view.details] {
                let opened = text.matches('\u{2068}').count();
                prop_assert_eq!(opened, text.matches('\u{2069}').count());
                let rest = text.replace(['\u{2068}', '\u{2069}', '\n'], "");
                prop_assert!(!rest.chars().any(crate::text::is_escaped));
            }
            let isolates = view.details.contains('\u{2068}');
            prop_assert!(!isolates, "{}", view.details);
        }
    }
}

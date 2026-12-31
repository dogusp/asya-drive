//! `SharePoint` libraries in the window (DESIGN §22): the words of every permission, reason and answer, and what the
//! pages draw, as plain values. Pure functions, as [`super::words`].
//!
//! `machine::libraries` and `machine::finding` say when each of them shows.

use super::format::{Rounding, size, thousands};
use super::view::{Action, BannerView, Button, Mark, Record, Tone, Value};
use super::words::is_guid;
use crate::text::isolated;
use asya_drive_ipc::types::library_name;

const ALLOW: &str = "Allow in browser";
const REQUEST: &str = "Copy a request for your administrator";
const CHECK_AGAIN: &str = "Check again";
const TRY_AGAIN: &str = "Try again";
const COPY_DETAILS: &str = "Copy details";
const OPEN_SITE: &str = "Open in the browser";

/// "{site} - {library}", as its folder is called and as it stands inside a sentence. Both are text from outside.
#[must_use]
pub fn name_of(site: &str, library: &str) -> String {
    isolated(&library_name(Some(site), library))
}

/// Whether what was typed is an address, which is looked up at once, and no words to search for (DESIGN §22.3).
#[must_use]
pub fn is_address(typed: &str) -> bool {
    typed.contains("://") || typed.to_ascii_lowercase().contains(".sharepoint.")
}

/// A button of these pages. The default is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Press {
    /// Its words.
    pub text: &'static str,
    /// What it asks for.
    pub does: Option<Action>,
    /// Its work is under way.
    pub busy: bool,
}

const fn press(text: &'static str, does: Action) -> Press {
    Press {
        text,
        does: Some(does),
        busy: false,
    }
}

impl From<Press> for Button {
    fn from(press: Press) -> Self {
        Self {
            text: press.text.to_owned(),
            action: press.does,
            busy: press.busy,
        }
    }
}

impl Press {
    fn record(self) -> Record {
        vec![
            ("text", self.text.into()),
            ("action", self.does.map_or("", Action::name).into()),
            ("busy", self.busy.into()),
        ]
    }
}

// ---- A permission that is missing (§22.4, §22.12) ---------------------------------------------------------------

/// Why Microsoft gives no token for a permission of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Missing {
    /// The user has not agreed to it.
    Consent,
    /// Only an administrator can.
    Administrator,
    /// The organisation refuses it.
    Refused,
    /// The user's own client ID doesn't have it.
    NotInOwnClient,
    /// The built-in one doesn't.
    NotInBuiltIn,
    /// Something this version doesn't know.
    Unknown,
}

/// The card in the place of the sites while looking for them is not allowed. The default is none.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PermissionView {
    /// Its title.
    pub title: &'static str,
    /// What it means, and what helps.
    pub text: &'static str,
    /// The button that helps most.
    pub primary: Press,
    /// Another one before it.
    pub other: Press,
    /// What **Show details** opens; empty for none.
    pub details: String,
}

impl PermissionView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("title", self.title.into()),
            ("text", self.text.into()),
            ("primary", self.primary.record().into()),
            ("other", self.other.record().into()),
            ("details", (&self.details).into()),
        ]
    }
}

/// The card of §22.4. `details` are what Microsoft said, already safe to show.
#[must_use]
pub fn permission(missing: Missing, details: &str) -> PermissionView {
    let again = press(CHECK_AGAIN, Action::CheckSitesAgain);
    let (title, text, primary, other) = match missing {
        Missing::Consent => (
            "Let Asya Drive look for your sites",
            "Microsoft asks you once, in your browser. Its page says that Asya Drive can read all sites you can \
             open; Asya Drive uses that only to list sites and find them by name. You can do without it: paste the \
             address of a library above.",
            press(ALLOW, Action::AllowSites),
            Press::default(),
        ),
        Missing::Administrator => (
            "Your organisation has to approve looking for sites",
            "Your files go on syncing. Send this request to your administrator, or paste the address of a library \
             above.",
            press(REQUEST, Action::CopySitesRequest),
            again,
        ),
        Missing::Refused => (
            "Your organisation doesn't allow looking for sites",
            "Your files go on syncing. Your administrator can tell you why. You can still paste the address of a \
             library above.",
            again,
            press(COPY_DETAILS, Action::CopySitesDetails),
        ),
        Missing::NotInOwnClient => (
            "This account's client ID can't look for sites",
            "Add the permission Sites.Read.All (delegated) to it in the Microsoft Entra admin center, or paste the \
             address of a library above.",
            again,
            Press::default(),
        ),
        Missing::NotInBuiltIn | Missing::Unknown => (
            "Looking for sites isn't possible now",
            "Paste the address of a library above.",
            again,
            Press::default(),
        ),
    };
    PermissionView {
        title,
        text,
        primary,
        other,
        details: if matches!(missing, Missing::NotInBuiltIn | Missing::Unknown) {
            details.to_owned()
        } else {
            String::new()
        },
    }
}

/// What the group of large files that need a permission says, and its buttons (DESIGN §22.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadsView {
    /// The sentence.
    pub text: String,
    /// The button that helps most.
    pub primary: Press,
    /// Another one.
    pub other: Press,
}

/// What stands at the end of each: where the files are meanwhile.
const UNTIL_THEN: &str = "Until then your changes to them are only on this computer.";

/// The words of §22.12 for a permission that is missing. In a library nobody is asked to agree to anything before it
/// is known which permission helps there.
#[must_use]
pub fn uploads(missing: Missing, in_library: bool) -> UploadsView {
    let again = press(TRY_AGAIN, Action::RetryUploads);
    let (text, primary, other) = if in_library {
        (
            "Asya Drive can't upload files over 250 MB to this library yet. Upload them on the site.",
            press(OPEN_SITE, Action::OpenSite),
            again,
        )
    } else {
        match missing {
            Missing::Consent => (
                "Microsoft wants your permission before Asya Drive may upload files over 250 MB. You give it once, \
                 in your browser.",
                press(ALLOW, Action::AllowUploads),
                Press::default(),
            ),
            Missing::Administrator => (
                "Your organisation has to approve uploads of files over 250 MB. Send this request to your \
                 administrator.",
                press(REQUEST, Action::CopyUploadsRequest),
                again,
            ),
            Missing::NotInOwnClient => (
                "This account's client ID has no permission for files over 250 MB. Add MyFiles.Write (SharePoint, \
                 delegated) to it in the Microsoft Entra admin center, then try again.",
                again,
                Press::default(),
            ),
            Missing::NotInBuiltIn => (
                "Asya Drive can't upload files over 250 MB to your organisation yet. Upload them on OneDrive's \
                 website.",
                again,
                Press::default(),
            ),
            Missing::Refused => (
                "Your organisation doesn't let Asya Drive upload files over 250 MB. Your administrator can tell you \
                 why, and the details help them.",
                again,
                press(COPY_DETAILS, Action::CopyUploadsDetails),
            ),
            Missing::Unknown => (
                "Files over 250 MB need a permission Asya Drive doesn't have.",
                again,
                press(COPY_DETAILS, Action::CopyUploadsDetails),
            ),
        }
    };
    UploadsView {
        text: format!("{text} {UNTIL_THEN}"),
        primary,
        other,
    }
}

/// The permission a request to an administrator is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Wants {
    /// Looking for sites.
    Sites,
    /// Uploads over 250 MB.
    Uploads,
}

impl Wants {
    /// The permission as it stands in the address that approves it.
    const fn scope(self) -> &'static str {
        match self {
            Self::Sites => "https%3A%2F%2Fgraph.microsoft.com%2FSites.Read.All",
            Self::Uploads => "00000003-0000-0ff1-ce00-000000000000%2FMyFiles.Write",
        }
    }
}

/// What **Copy a request for your administrator** copies (DESIGN §22.4, §22.12). `address` is used only when it is
/// exactly the one the background service builds for this permission, `client_id` only when it is a client ID;
/// without one it is read from the address.
#[must_use]
pub fn request(wants: Wants, client_id: Option<&str>, address: Option<&str>) -> String {
    let address = address.and_then(|address| Some((address, approved_client(wants, address)?)));
    // The one the administrator approves with the link; never two different ones.
    let client_id = address
        .map(|(_, id)| id)
        .or(client_id.filter(|id| is_guid(id)));
    let who = client_id.map_or_else(String::new, |id| format!(" (client ID {id})"));
    let what = match wants {
        Wants::Sites => {
            "Sites.Read.All, delegated. With it Asya Drive shows a user the SharePoint sites that user can open \
             anyway, and finds them by name. It can't change anything with it."
        }
        Wants::Uploads => {
            "MyFiles.Write of SharePoint, delegated. SharePoint wants it for uploading files over 250 MB to the \
             user's own OneDrive."
        }
    };
    let how = address.map_or_else(
        || {
            "Approve it in the Microsoft Entra admin center under Enterprise applications."
                .to_owned()
        },
        |(address, _)| format!("Approve it here: {address}"),
    );
    format!(
        "Please approve one more permission for the app Asya Drive{who} for our organisation: {what} {how}"
    )
}

/// The client ID in `address` when that is the one of the background service for this permission
/// (`TenantId::sites_consent_address`, `TenantId::uploads_consent_address`), and nothing else.
fn approved_client(wants: Wants, address: &str) -> Option<&str> {
    let rest = address.strip_prefix("https://login.microsoftonline.com/")?;
    let (tenant, rest) = rest.split_once("/v2.0/adminconsent?client_id=")?;
    let (id, rest) = rest.split_once("&scope=")?;
    let ends = rest.strip_prefix(wants.scope())?;
    (is_guid(tenant) && is_guid(id) && ends == "&redirect_uri=http%3A%2F%2Flocalhost").then_some(id)
}

// ---- What an address leads to (§22.3) ---------------------------------------------------------------------------

/// What came of looking at an address, when that is no row of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AtAddress {
    /// It is being looked at.
    Looking,
    /// A site, and looking for its libraries needs the permission.
    SiteWithoutPermission,
    /// No address of `SharePoint`.
    NotSharePoint,
    /// Somebody's `OneDrive`, or something else that is no library.
    SomethingElse,
    /// The user may not open it.
    NoAccess,
    /// Nothing the user can see.
    Nothing,
}

/// The line under the field. `email` is the account's address, text from outside.
#[must_use]
pub fn address_line(at: AtAddress, email: &str) -> String {
    let email = isolated(email);
    match at {
        AtAddress::Looking => "Looking at this address…".to_owned(),
        AtAddress::SiteWithoutPermission => {
            "This is the address of a site. Open the library in your browser and paste the address of that page, or \
             let Asya Drive look for sites."
                .to_owned()
        }
        AtAddress::NotSharePoint => {
            "This isn't the address of a SharePoint site. Those begin with https:// and have sharepoint.com in them."
                .to_owned()
        }
        AtAddress::SomethingElse => {
            "This doesn't lead to a library of a site. Asya Drive can't sync what is in somebody else's OneDrive."
                .to_owned()
        }
        AtAddress::NoAccess => {
            format!("{email} can't open this. Ask somebody who runs the site to let you in.")
        }
        AtAddress::Nothing => format!(
            "Asya Drive found nothing there that {email} can see. Open it in your browser, then paste the address of \
             that page."
        ),
    }
}

// ---- Libraries that are only read here (§22.8) ------------------------------------------------------------------

/// Why `SharePoint` takes no change in a library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadOnly {
    /// Files have to be checked out first.
    CheckOut,
    /// Details have to be filled in for each file.
    RequiredColumns,
    /// Somebody approves each change.
    Approval,
    /// Each person gets files of their own.
    Protected,
    /// Anything else.
    Other,
}

/// The body of **Why {name} is only read here**.
#[must_use]
pub fn why_read_only(why: ReadOnly) -> String {
    let reason = match why {
        ReadOnly::CheckOut => {
            "This library wants every file checked out before it is changed, and checked in after it. Asya Drive \
             can't do that."
        }
        ReadOnly::RequiredColumns => {
            "This library wants details filled in for every file, and Asya Drive can't ask you for them."
        }
        ReadOnly::Approval => {
            "In this library somebody has to approve each change before others see it. Asya Drive can't hand in \
             changes for that."
        }
        ReadOnly::Protected => {
            "This library protects its files for each person, so what Asya Drive gets can't be sent back."
        }
        ReadOnly::Other => "SharePoint doesn't take changes from Asya Drive in this library.",
    };
    format!(
        "{reason} New versions from the library go on coming. To hand something in, upload it on the site."
    )
}

/// The card "Shared library" on a library's page. The default is none, as on an account's page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SharedView {
    /// Who is concerned, or that files are only read here.
    pub title: &'static str,
    /// What that means.
    pub text: &'static str,
    /// **Open in the browser**.
    pub open: Press,
    /// Where that leads, as the background service checked it.
    pub address: String,
    /// **Why?**
    pub why: Press,
}

impl SharedView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("title", self.title.into()),
            ("text", self.text.into()),
            ("open", self.open.record().into()),
            ("address", (&self.address).into()),
            ("why", self.why.record().into()),
        ]
    }
}

/// The card of a library. `address` is its own page, when there is one; `read_only` is why nothing is sent to it.
#[must_use]
pub fn shared(address: Option<&str>, read_only: Option<ReadOnly>) -> SharedView {
    let (title, text, why) = if read_only.is_some() {
        (
            "Files are only read here",
            "What you change stays on this computer.",
            press("Why?", Action::WhyReadOnly),
        )
    } else {
        (
            "For everyone on this site",
            "What you change or delete here changes for all of them.",
            Press::default(),
        )
    };
    SharedView {
        title,
        text,
        open: address.map_or_else(Press::default, |_| press(OPEN_SITE, Action::OpenSite)),
        address: address.map(ToOwned::to_owned).unwrap_or_default(),
        why,
    }
}

// ---- The sidebar (§22.2) ----------------------------------------------------------------------------------------

/// A library below its account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRow {
    /// Its id.
    pub id: String,
    /// The site's name, safe to show.
    pub site: String,
    /// The library's name, after a state that stays.
    pub line: String,
    /// The mark's shape.
    pub mark: Mark,
    /// The mark's tone.
    pub dot: Tone,
    /// "{site} - {library}" and the state.
    pub tip: String,
    /// All of it in words.
    pub spoken: String,
}

/// The row of a library. `state` are the words of its state, `mark` and `dot` how they are drawn; `account` is the
/// account's name. The names are text from outside, and the site's is empty where Microsoft gave none.
#[must_use]
pub fn row(
    id: &str,
    (site, library): (&str, &str),
    account: &str,
    state: &str,
    (mark, dot): (Mark, Tone),
) -> LibraryRow {
    // Without a site's name its own is the first line.
    let (first, second) = if site.is_empty() {
        (library, "")
    } else {
        (site, library)
    };
    // What comes and goes with every file is told by the mark alone.
    let quiet = matches!(mark, Mark::Done | Mark::Working);
    LibraryRow {
        id: id.to_owned(),
        site: crate::text::from_outside(first),
        line: [
            if quiet { "" } else { state }.to_owned(),
            crate::text::from_outside(second),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · "),
        mark,
        dot,
        tip: [name_of(site, library), state.to_owned()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        spoken: [
            isolated(first),
            if second.is_empty() {
                String::new()
            } else {
                isolated(second)
            },
            format!("SharePoint library of {}", isolated(account)),
            state.to_owned(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", "),
    }
}

/// From how many libraries on they can be hidden.
const FOLDS_FROM: usize = 4;

/// What stands below an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountLibraries {
    /// The account's id.
    pub account: String,
    /// The account's name: text from outside.
    pub name: String,
    /// Its libraries, in the order they were added.
    pub rows: Vec<LibraryRow>,
    /// The user hid them.
    pub hidden: bool,
    /// The account needs something itself, which comes first.
    pub troubled: bool,
}

impl AccountLibraries {
    /// For QML. `first` is how many libraries stand above these.
    fn record(&self, first: usize) -> Record {
        let folds = self.rows.len() >= FOLDS_FROM;
        let folded = folds && self.hidden;
        let name = isolated(&self.name);
        let count = |count: usize, words: [&str; 2]| {
            format!("{count} {}", if count == 1 { words[0] } else { words[1] })
        };
        let troubled = self
            .rows
            .iter()
            .filter(|row| row.mark == Mark::Attention)
            .count();
        // Hidden, they speak through their account.
        let speaks = folded && troubled > 0 && !self.troubled;
        let mut spoken = Vec::new();
        if !self.rows.is_empty() {
            spoken.push(count(self.rows.len(), ["library", "libraries"]));
        }
        if folded {
            spoken.push("hidden".to_owned());
        }
        let mark = |name: &'static str| if speaks { name } else { "" };
        let rows: Vec<Record> = self
            .rows
            .iter()
            .map(|row| {
                vec![
                    ("id", (&row.id).into()),
                    ("site", (&row.site).into()),
                    ("line", (&row.line).into()),
                    ("mark", row.mark.name().into()),
                    ("dot", row.dot.name().into()),
                    ("tip", (&row.tip).into()),
                    ("spoken", (&row.spoken).into()),
                ]
            })
            .collect();
        vec![
            ("account", (&self.account).into()),
            (
                "first",
                f64::from(u32::try_from(first).unwrap_or(u32::MAX)).into(),
            ),
            ("rows", rows.into()),
            ("add", "Add a library".into()),
            ("addSpoken", (&format!("Add a library to {name}")).into()),
            ("folds", folds.into()),
            ("folded", folded.into()),
            (
                "foldText",
                (&format!(
                    "{} the libraries of {name}",
                    if folded { "Show" } else { "Hide" }
                ))
                    .into(),
            ),
            (
                "state",
                if speaks {
                    Value::from(&count(
                        troubled,
                        ["library needs attention", "libraries need attention"],
                    ))
                } else {
                    "".into()
                },
            ),
            ("mark", mark(Mark::Attention.name()).into()),
            ("dot", mark(Tone::Warning.name()).into()),
            ("spoken", (&spoken.join(", ")).into()),
        ]
    }
}

/// The libraries of every work account whose setup is finished; the others have none, and nothing says so.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibrariesView {
    /// The library whose page shows; empty for none.
    pub shown: String,
    /// The account a library is being added to; empty for none.
    pub adding: String,
    /// The work account whose page, or whose library's page, shows: the main menu can add to it.
    pub menu: String,
    /// By account.
    pub of: Vec<AccountLibraries>,
}

impl LibrariesView {
    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let mut above = 0;
        let mut of = Vec::with_capacity(self.of.len());
        for account in &self.of {
            of.push(account.record(above));
            above += account.rows.len();
        }
        vec![
            ("shown", (&self.shown).into()),
            ("adding", (&self.adding).into()),
            ("menu", (&self.menu).into()),
            ("of", of.into()),
        ]
    }
}

// ---- The page that adds one (§22.3) -----------------------------------------------------------------------------

/// What the libraries of a site turned out to be, for its second line and its button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteHas {
    /// Not read yet; **Add** was pressed already, or not.
    Unread {
        /// It waits for the answer.
        pressed: bool,
    },
    /// One, of this name.
    One {
        /// Its name: text from outside.
        library: String,
        /// Whether it is here.
        here: Here,
    },
    /// So many.
    Several {
        /// How many.
        count: usize,
        /// They stand as rows below the site.
        opened: bool,
    },
    /// None the user can see.
    None,
    /// They could not be read.
    Failed,
}

/// Whether a library is on this computer already.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Here {
    /// It isn't.
    #[default]
    No,
    /// It is, for this account, in this folder.
    Added(String),
    /// It is, and its setup isn't finished.
    Unfinished,
    /// Another account of this name syncs it, which is no reason against a second folder.
    Elsewhere(String),
    /// It is being added now.
    Adding,
}

/// A row of the page's list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says how one part of the row is drawn; they are what QML reads, not a state"
)]
pub struct SiteEntry {
    /// Names it, for the model and for what is pressed.
    pub key: String,
    /// It is a heading.
    pub heading: bool,
    /// The first line.
    pub title: String,
    /// The second one.
    pub text: String,
    /// The tooltip.
    pub tip: String,
    /// What a screen reader says after the first line.
    pub description: String,
    /// The words of its button; empty for none.
    pub button: &'static str,
    /// The button's work is under way.
    pub busy: bool,
    /// The button in words.
    pub button_spoken: String,
    /// The library is here: a tick, and "Added".
    pub added: bool,
    /// It opens and closes its libraries.
    pub opens: bool,
    /// They are open.
    pub opened: bool,
    /// It is a library below its site.
    pub child: bool,
}

impl SiteEntry {
    /// The heading above some rows.
    #[must_use]
    pub fn heading(title: String) -> Self {
        Self {
            key: format!("heading {title}"),
            heading: true,
            title,
            ..Self::default()
        }
    }

    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        vec![
            ("key", (&self.key).into()),
            ("kind", if self.heading { "heading" } else { "site" }.into()),
            ("title", (&self.title).into()),
            ("text", (&self.text).into()),
            ("tip", (&self.tip).into()),
            ("description", (&self.description).into()),
            (
                "button",
                vec![
                    ("text", Value::from(self.button)),
                    ("action", "".into()),
                    ("busy", self.busy.into()),
                ]
                .into(),
            ),
            ("buttonSpoken", (&self.button_spoken).into()),
            ("added", self.added.into()),
            ("opens", self.opens.into()),
            ("opened", self.opened.into()),
            ("child", self.child.into()),
        ]
    }
}

/// The line, the button and what is said of a library that is or isn't here.
fn of_library(library: &str, here: &Here, entry: &mut SiteEntry) {
    let shown = crate::text::from_outside(library);
    match here {
        Here::No | Here::Elsewhere(_) => entry.button = "Add",
        Here::Adding => {
            entry.button = "Add";
            entry.busy = true;
        }
        Here::Unfinished => entry.button = "Continue setup",
        Here::Added(path) => {
            entry.added = true;
            entry.description = format!("Added, in {}", isolated(path));
        }
    }
    entry.text = match here {
        Here::Elsewhere(account) => format!("{shown} · also synced with {}", isolated(account)),
        _ => shown,
    };
}

/// The row of a site. `address` is its own without `https://`, `twice` says that another site in the list has the same
/// name. The names are text from outside.
#[must_use]
pub fn site(key: &str, name: &str, address: Option<&str>, twice: bool, has: &SiteHas) -> SiteEntry {
    let mut entry = SiteEntry {
        key: key.to_owned(),
        title: crate::text::from_outside(name),
        ..SiteEntry::default()
    };
    let mut path = None;
    match has {
        SiteHas::Unread { pressed } => {
            "Looking for its libraries…".clone_into(&mut entry.text);
            entry.button = "Add";
            entry.busy = *pressed;
        }
        SiteHas::One { library, here } => {
            of_library(library, here, &mut entry);
            if let Here::Added(folder) = here {
                path = Some(isolated(folder));
            }
        }
        SiteHas::Several { count, opened } => {
            entry.text = format!("{count} libraries");
            entry.button = "Choose…";
            entry.opens = true;
            entry.opened = *opened;
        }
        SiteHas::None => "No library you can see".clone_into(&mut entry.text),
        SiteHas::Failed => {
            "Couldn't look for its libraries".clone_into(&mut entry.text);
            entry.button = TRY_AGAIN;
        }
    }
    let address = address.map(crate::text::from_outside);
    entry.description = [
        entry.text.clone(),
        address.clone().unwrap_or_default(),
        std::mem::take(&mut entry.description),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(", ");
    if twice && let Some(address) = &address {
        entry.text = format!("{} · {address}", entry.text);
    }
    entry.tip = [address, path.map(|path| format!("In {path}"))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    let name = isolated(name);
    entry.button_spoken = match entry.button {
        "" => String::new(),
        "Choose…" => format!("Choose a library of {name}"),
        text => format!("{text} {name}"),
    };
    entry
}

/// The row of a library below its site.
#[must_use]
pub fn library_of(key: &str, name: &str, here: &Here) -> SiteEntry {
    let mut entry = SiteEntry {
        key: key.to_owned(),
        child: true,
        ..SiteEntry::default()
    };
    of_library(name, here, &mut entry);
    // Its name is the first line here; what is beside it stays the second.
    entry.title = crate::text::from_outside(name);
    entry.text = match here {
        Here::Elsewhere(account) => format!("Also synced with {}", isolated(account)),
        _ => String::new(),
    };
    if let Here::Added(path) = here {
        entry.tip = format!("In {}", isolated(path));
    }
    if entry.description.is_empty() {
        entry.description.clone_from(&entry.text);
    }
    if !entry.button.is_empty() {
        entry.button_spoken = format!("{} {}", entry.button, isolated(name));
    }
    entry
}

/// What stands in the place of the rows, or under them. The default is nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InPlace {
    /// Its title; empty for none.
    pub title: String,
    /// What it says.
    pub text: String,
    /// It is under way.
    pub spinner: bool,
    /// What helps.
    pub button: Again,
    /// What **Show details** opens; empty for none.
    pub details: String,
}

/// The button of an [`InPlace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Again {
    /// None.
    #[default]
    None,
    /// **Try again**.
    TryAgain,
    /// **Show account**.
    ShowAccount,
}

/// The states of the list (DESIGN §22.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// The permission is asked for, or the sites are read.
    Loading,
    /// The user follows none, or so Microsoft says.
    NoneFollowed,
    /// Nothing matches these words.
    NoMatch(String),
    /// More rows are being read.
    More,
    /// They could not be.
    MoreFailed,
    /// This computer is offline.
    Offline,
    /// Microsoft asked to wait so many seconds.
    Wait(u64),
    /// No answer, or none that can be read; with the details.
    NoAnswer(String),
    /// The account of this name is not signed in.
    SignedOut(String),
}

/// The words of a state of the list; `email` is the account's address, text from outside.
#[must_use]
pub fn listing(state: &Listing, email: &str) -> InPlace {
    let says = |text: &str| InPlace {
        text: text.to_owned(),
        ..InPlace::default()
    };
    match state {
        Listing::Loading => InPlace {
            spinner: true,
            ..says("Loading your sites…")
        },
        Listing::NoneFollowed => {
            says("No followed sites here. Search for one, or paste its address.")
        }
        Listing::NoMatch(words) => InPlace {
            title: format!("No site matches \"{}\"", isolated(words)),
            text: format!(
                "Only sites that {} can open are found. Try another word, or paste the address of the library.",
                isolated(email)
            ),
            ..InPlace::default()
        },
        Listing::More => InPlace {
            spinner: true,
            ..says("Loading more…")
        },
        Listing::MoreFailed => InPlace {
            button: Again::TryAgain,
            ..says("Couldn't load more")
        },
        Listing::Offline => InPlace {
            button: Again::TryAgain,
            ..says("You're offline. Connect to the internet to find a site.")
        },
        Listing::Wait(seconds) => says(&format!(
            "Microsoft asked Asya Drive to slow down. Trying again in {seconds} {}.",
            if *seconds == 1 { "second" } else { "seconds" }
        )),
        Listing::NoAnswer(details) => InPlace {
            button: Again::TryAgain,
            details: details.clone(),
            ..says("Microsoft didn't answer. Try again in a minute.")
        },
        Listing::SignedOut(account) => InPlace {
            button: Again::ShowAccount,
            ..says(&format!(
                "Asya Drive isn't signed in to {}.",
                isolated(account)
            ))
        },
    }
}

impl InPlace {
    fn record(&self) -> Record {
        let button = match self.button {
            Again::None => Press::default(),
            Again::TryAgain => press(TRY_AGAIN, Action::ReadSitesAgain),
            Again::ShowAccount => press("Show account", Action::ShowOwner),
        };
        vec![
            ("title", (&self.title).into()),
            ("text", (&self.text).into()),
            ("spinner", self.spinner.into()),
            ("button", button.record().into()),
            ("details", (&self.details).into()),
        ]
    }
}

/// The page **Add a SharePoint library**; its rows are a model of their own.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FindView {
    /// The account's address, where there are several work accounts: text from outside.
    pub with: Option<String>,
    /// What the field holds as the page opens.
    pub typed: String,
    /// It can be used.
    pub usable: bool,
    /// The words are being searched for.
    pub searching: bool,
    /// What an address leads to, when that is no row.
    pub line: String,
    /// The permission that is missing.
    pub permission: PermissionView,
    /// What stands in the place of the rows.
    pub in_place: InPlace,
    /// The rows are those of an older question.
    pub dimmed: bool,
    /// What a screen reader is to say.
    pub news: String,
    /// Another number for each of those.
    pub news_serial: u32,
}

impl FindView {
    /// What **Show details** opens on the page: of the permission, or of what stands in the place of the rows.
    #[must_use]
    pub fn shown_details(&self) -> &str {
        if self.permission.details.is_empty() {
            &self.in_place.details
        } else {
            &self.permission.details
        }
    }

    /// For QML.
    #[must_use]
    pub fn record(&self) -> Record {
        let mut body = "It becomes a folder on this computer.".to_owned();
        if let Some(email) = &self.with {
            body = format!("{body} With {}.", isolated(email));
        }
        vec![
            ("title", "Add a SharePoint library".into()),
            ("body", (&body).into()),
            ("typed", (&self.typed).into()),
            ("usable", self.usable.into()),
            ("searching", self.searching.into()),
            ("line", (&self.line).into()),
            ("permission", self.permission.record().into()),
            ("state", self.in_place.record().into()),
            ("dimmed", self.dimmed.into()),
            ("news", (&self.news).into()),
            ("newsSerial", f64::from(self.news_serial).into()),
        ]
    }
}

// ---- Stopping, and deleting for others (§22.9, §22.10) ----------------------------------------------------------

/// The title and the body of a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The title.
    pub title: String,
    /// The body.
    pub body: String,
    /// The line that warns; empty for none.
    pub warning: String,
    /// The action's words.
    pub action: &'static str,
}

/// What is known of the files of libraries that are online only, before the libraries stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnlineOnly {
    /// For certain none.
    None,
    /// So many files, and their bytes where they are known.
    Files(u64, Option<u64>),
    /// Nobody can say, or the figures are of before. Never that nothing leaves, then.
    Unknown,
}

impl OnlineOnly {
    /// Those of two libraries.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::None, one) | (one, Self::None) => one,
            (Self::Files(files, bytes), Self::Files(more, others)) => Self::Files(
                files.saturating_add(more),
                bytes
                    .zip(others)
                    .map(|(bytes, others)| bytes.saturating_add(others)),
            ),
        }
    }

    /// A sentence more: what happens to them. Empty for none.
    fn sentence(self) -> String {
        match self {
            Self::None | Self::Files(0, _) => String::new(),
            Self::Unknown => {
                " Files that are online only leave this computer and stay in the library."
                    .to_owned()
            }
            Self::Files(files, bytes) => {
                let size = bytes
                    .map(|bytes| format!(" ({})", size(bytes, Rounding::Nearest)))
                    .unwrap_or_default();
                if files == 1 {
                    format!(
                        " 1 file{size} is online only. It leaves this computer and stays in the library."
                    )
                } else {
                    format!(
                        " {} files{size} are online only. They leave this computer and stay in the library.",
                        thousands(files)
                    )
                }
            }
        }
    }
}

/// **Stop syncing {name}?** `name` is safe to show, and `path` is its folder, `None` while its setup isn't finished.
/// `online` are the files that leave this computer; `unsent` is how many changes wait to be uploaded.
#[must_use]
pub fn stop_syncing(name: &str, path: Option<&str>, online: OnlineOnly, unsent: u64) -> Question {
    let mut body = path.map_or_else(
        || {
            "Asya Drive forgets this library. It has no folder on this computer yet, and nothing changes on the site."
                .to_owned()
        },
        |path| {
            format!(
                "Asya Drive forgets this library. The files on this computer stay in {} as ordinary files, and \
                 nothing changes on the site.",
                isolated(path)
            )
        },
    );
    // Without a folder there are none.
    if path.is_some() {
        body.push_str(&online.sentence());
    }
    let warning = match unsent {
        0 => String::new(),
        1 => "1 change hasn't been uploaded yet. It stays in the folder but won't reach the site."
            .to_owned(),
        _ => format!(
            "{} changes haven't been uploaded yet. They stay in the folder but won't reach the site.",
            thousands(unsent)
        ),
    };
    Question {
        title: format!("Stop syncing {name}?"),
        body,
        warning,
        action: "Stop syncing",
    }
}

/// What very many files are said to do (DESIGN §22.5).
pub const VERY_MANY: &str = "That is more than 300,000 files and folders. Microsoft advises to sync no more over all \
                             libraries, and it will be slow. Uncheck what you don't need.";

/// The same on the page of the largest library, when it is known only later.
#[must_use]
pub fn very_many() -> BannerView {
    BannerView {
        tone: Tone::Accent,
        icon: "info",
        text: "More than 300,000 files and folders of your libraries sync here. Microsoft advises to sync no more over \
               all libraries, and it is slow. Uncheck what you don't need."
            .to_owned(),
        command: String::new(),
        button: Button::new("Choose folders", Action::ChooseFolders),
        first: Button::default(),
    }
}

/// What is told once when it was found out that a library takes no changes, and the words of its link where there is no
/// room for it.
#[must_use]
pub fn only_read_here(name: &str) -> (BannerView, String) {
    let text = format!("{name} can only be read here");
    let banner = BannerView {
        tone: Tone::Accent,
        icon: "info",
        text: format!("{text}. What you change in its folder stays on this computer."),
        command: String::new(),
        button: Button::new("Got it", Action::DismissReadOnly),
        first: Button::default(),
    };
    (banner, text)
}

/// What **Sign out of {account}?** says of its libraries: how many there are, and what becomes of their files that are
/// online only. Empty without any.
#[must_use]
pub fn sign_out(libraries: usize, online: OnlineOnly) -> String {
    let mut text = match libraries {
        0 => return String::new(),
        1 => "Its library stops syncing too, and its files stay on this computer.".to_owned(),
        _ => format!(
            "Its {libraries} libraries stop syncing too, and their files stay on this computer."
        ),
    };
    text.push_str(&online.sentence());
    text
}

/// When that question was answered, or had to close, after what it was about had changed.
pub const NOTHING_DELETED: &str =
    "The question was out of date, so it was closed. It deleted nothing.";

/// **Delete {n} files for everyone?**: one's own drive has no such question, but here the files are other people's.
#[must_use]
pub fn delete_for_everyone(files: u64, site: &str) -> Question {
    let (count, them) = if files == 1 {
        ("1 file".to_owned(), "it")
    } else {
        (format!("{} files", thousands(files)), "them")
    };
    Question {
        title: format!("Delete {count} for everyone?"),
        body: format!(
            "Everyone who uses {} loses {them}. For up to 93 days {} can be brought back from the site's recycle bin.",
            isolated(site),
            if files == 1 { "it" } else { "they" }
        ),
        warning: String::new(),
        action: "Delete for everyone",
    }
}

#[cfg(test)]
#[path = "libraries_tests.rs"]
mod tests;

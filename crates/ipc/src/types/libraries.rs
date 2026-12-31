//! `SharePoint` libraries: those that are here, finding others, and the permissions that a sign-in of their own asks for
//! (ARCHITECTURE §4 and §5, "SharePoint libraries"; DESIGN §22).
//!
//! A library has an id like an account's. Everything that is shown of an account's files is shown of a library's
//! by the same calls and records, so only what a library alone has is here.
//!
//! Every name, title and address here is text from outside: show it as plain text, escaped.

use serde::{Deserialize, Serialize};
use zbus::{DeserializeDict, SerializeDict, Type};

use super::AccountState;

/// One library: `ListLibraries` gives them in the order they were added.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct LibrarySummary {
    /// Its id: 32 hexadecimal digits, never reused, and never one of an account.
    pub id: String,
    /// The id of the account whose sign-in it uses.
    pub account: String,
    /// The name of its site, as far as it is known.
    pub site: Option<String>,
    /// Its own name.
    pub library: String,
    /// Its state.
    pub state: AccountState,
    /// Whether it has a sync folder. It stays true while the setup has to be done again.
    pub setup_finished: bool,
    /// It takes no changes from here: `LibraryDetails` says why.
    pub read_only: bool,
}

impl LibrarySummary {
    /// "{site} - {library}", as its folder is called and as people read it; the library alone while its site has
    /// no known name.
    #[must_use]
    pub fn name(&self) -> String {
        library_name(self.site.as_deref(), &self.library)
    }
}

/// How the library called `library` in the site `site` is called: "{site} - {library}".
#[must_use]
pub fn library_name(site: Option<&str>, library: &str) -> String {
    match site.filter(|site| !site.is_empty()) {
        Some(site) => format!("{site} - {library}"),
        None => library.to_owned(),
    }
}

/// What a library's page shows besides its status: `LibraryDetails`' answer. How many files it has is in
/// `FolderTreeSummary`.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct LibraryDetails {
    /// Its address for the browser: https, at an organisation's `SharePoint`. Absent when Microsoft gave none.
    pub address: Option<String>,
    /// The name of the organisation, as far as it is known.
    pub organisation: Option<String>,
    /// Whether changes can reach it, and why not.
    pub writing: Writing,
    /// True from when it was found out that it takes no changes until the user has read it (`DismissReadOnly`), also over
    /// restarts; true again when that is found out anew. Absent otherwise.
    pub read_only_news: Option<bool>,
    /// The folder that alone starts checked in its setup, when it was added from the address of a folder or
    /// from a shortcut.
    pub starts_with: Option<StartFolder>,
}

/// Whether a library takes changes from here (DESIGN §22.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum Writing {
    /// Nothing was uploaded to it yet, so nobody knows. It counts as one that does.
    NotKnown,
    /// It does.
    Possible,
    /// It wants every file checked out before it is changed.
    CheckOut,
    /// It wants details filled in for every file.
    RequiredColumns,
    /// Somebody has to approve each change.
    Approval,
    /// It protects its files for each person, so what is downloaded cannot be sent back.
    Protected,
    /// It refuses them, for another reason.
    Refused,
    /// A reason this version does not know (sent by a newer daemon): it takes none.
    #[serde(other)]
    Unknown,
}

impl Writing {
    /// Whether files are only read here.
    #[must_use]
    pub const fn is_read_only(self) -> bool {
        !matches!(self, Self::NotKnown | Self::Possible)
    }
}

/// Why a library cannot be reached though its account can (DESIGN §22.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum OutOfReach {
    /// The user may not open it any more.
    NoAccess,
    /// It is not there, or the user may not see it: Microsoft says the same of both.
    NotFound,
    /// A reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// A folder of a library that alone starts checked in the setup.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct StartFolder {
    /// Its id, as the folder tree has it.
    pub id: String,
    /// Its name when the library was added.
    pub name: Option<String>,
}

/// A permission that is asked for only when it is needed, in a sign-in of its own (`BeginPermission`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Looking for `SharePoint` sites (DESIGN §22.4).
    Sites,
    /// Uploading files of more than 250 MB (DESIGN §22.12).
    Uploads,
    /// A permission this version does not know.
    #[serde(other)]
    Unknown,
}

/// Whether an account has such a permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// It has.
    Granted,
    /// The user was not asked yet: `BeginPermission`.
    ConsentMissing,
    /// Only an administrator of the organisation can agree.
    AdminApproval,
    /// The client ID the account signs in with does not have it.
    NotRegistered,
    /// The organisation refuses it.
    Blocked,
    /// It is a personal account, or one of another service: there is nothing to ask for.
    Personal,
    /// An answer this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// Whether an account has a permission, and what helps when not: `SitesAccess`' answer.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct PermissionAccess {
    /// Whether it has.
    pub access: Access,
    /// The account signs in with a client ID of the user's own, so [`Access::NotRegistered`] is theirs to mend.
    pub own_client: bool,
    /// For [`Access::AdminApproval`]: where an administrator approves it, built from fixed parts and checked
    /// ids. Absent when the organisation is not known.
    pub consent_address: Option<String>,
    /// What Microsoft said, as plain text for **Show details**.
    pub details: Option<String>,
}

/// Why a question about sites has no answer now. It says nothing of the account's syncing.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct SitesTrouble {
    /// Why.
    pub reason: SitesReason,
    /// For [`SitesReason::Permission`]: what is in the way of it.
    pub permission: Option<PermissionAccess>,
    /// For [`SitesReason::Throttled`], when Microsoft said how long: when to ask again, in seconds since 1970.
    pub retry_at: Option<i64>,
    /// For [`SitesReason::NoAnswer`]: what was said, as plain text for **Show details**.
    pub details: Option<String>,
}

impl SitesTrouble {
    /// The trouble `reason` of which nothing more is said.
    #[must_use]
    pub const fn new(reason: SitesReason) -> Self {
        Self {
            reason,
            permission: None,
            retry_at: None,
            details: None,
        }
    }
}

/// See [`SitesTrouble`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum SitesReason {
    /// The account may not look for sites.
    Permission,
    /// The account is signed out, or its sign-in cannot be read now: its status says why.
    NotSignedIn,
    /// Microsoft cannot be reached.
    Offline,
    /// Microsoft asked to wait.
    Throttled,
    /// Microsoft gave no answer that can be used.
    NoAnswer,
    /// The same caller asked for something else meanwhile. Nothing is to be said of it.
    Replaced,
    /// A reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// `SitesAccess`' answer: exactly one of the two.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct SitesAccessAnswer {
    /// Whether the account may look for sites.
    pub access: Option<PermissionAccess>,
    /// Why that is not known.
    pub trouble: Option<SitesTrouble>,
}

/// A site.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct FoundSite {
    /// Its id, for `SiteLibraries`. Not to be shown.
    pub id: String,
    /// Its title. Two sites can have the same one.
    pub name: String,
    /// Its address for the browser.
    pub address: Option<String>,
}

/// `FindSites`' answer. An empty list without [`trouble`](Self::trouble) says that there are none.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct SitePage {
    /// The sites, in Microsoft's order.
    pub sites: Vec<FoundSite>,
    /// What the rest is asked for with, by this caller only; absent when these are all.
    pub next: Option<String>,
    /// Why there is no answer.
    pub trouble: Option<SitesTrouble>,
}

/// A library that can be added.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct FoundLibrary {
    /// The id of its drive, for `AddLibrary`. Not to be shown.
    pub drive: String,
    /// Its title.
    pub name: String,
    /// Its address for the browser.
    pub address: Option<String>,
    /// It is here already, with this account.
    pub added: Option<LibraryHere>,
    /// The names of the other accounts here that have it; absent when none has.
    pub also_with: Option<Vec<String>>,
}

/// A library that is here already.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct LibraryHere {
    /// Its id.
    pub library: String,
    /// Its folder on this computer; absent while its setup is not finished.
    pub path: Option<String>,
}

/// `SiteLibraries`' answer. A site the user may not open has none.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct SiteLibraryPage {
    /// The libraries, in Microsoft's order.
    pub libraries: Vec<FoundLibrary>,
    /// As [`SitePage::next`].
    pub next: Option<String>,
    /// Why there is no answer.
    pub trouble: Option<SitesTrouble>,
}

/// Where a pasted address leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum AddressLeadsTo {
    /// To a library, or to something in one.
    Library,
    /// To a site: `SiteLibraries` has its libraries.
    Site,
    /// To a site, and the account may not look at sites (`SitesAccess`).
    SiteNeedsPermission,
    /// It is no address of an organisation's `SharePoint`. Nobody was asked.
    NotSharepoint,
    /// To somebody's `OneDrive`, or something else that is no library.
    SomethingElse,
    /// The account may not open what is there.
    NoAccess,
    /// Nothing is there that the account can see.
    Nothing,
    /// Something this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// `LookAtAddress`' answer: [`leads_to`](Self::leads_to) or [`trouble`](Self::trouble).
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct AddressAnswer {
    /// Where it leads.
    pub leads_to: Option<AddressLeadsTo>,
    /// For [`AddressLeadsTo::Library`]: the library.
    pub library: Option<FoundLibrary>,
    /// For [`AddressLeadsTo::Library`]: the name of its site, as far as it is known.
    pub site_name: Option<String>,
    /// For [`AddressLeadsTo::Library`]: the folder in it that the address leads to.
    pub folder: Option<AddressFolder>,
    /// For [`AddressLeadsTo::Site`]: the site.
    pub site: Option<FoundSite>,
    /// Why there is no answer.
    pub trouble: Option<SitesTrouble>,
}

impl AddressAnswer {
    /// The answer `leads_to` of which nothing more is said.
    #[must_use]
    pub fn new(leads_to: AddressLeadsTo) -> Self {
        Self {
            leads_to: Some(leads_to),
            ..Self::default()
        }
    }
}

/// The folder an address leads to.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct AddressFolder {
    /// Its id, for `AddLibrary`. Not to be shown.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// The names of the folders down to it, itself the last. Only to show.
    pub path: Option<Vec<String>>,
}

/// A shortcut in the account's `OneDrive` that leads into a library.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct LibraryShortcut {
    /// Its id, which `ListRemoteOthers` has too.
    pub item: String,
    /// Its name.
    pub name: String,
    /// The library, with what is here of it already.
    pub library: FoundLibrary,
    /// The name of the library's site, as far as it is known.
    pub site: Option<String>,
    /// The id of the folder it stands for, for `AddLibrary`.
    pub folder: String,
}

/// `LibraryShortcuts`' answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct LibraryShortcuts {
    /// The shortcuts whose library was seen, in the order of their names.
    pub shortcuts: Vec<LibraryShortcut>,
    /// Why there is no answer.
    pub trouble: Option<SitesTrouble>,
}

/// What came of adding a library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum AddResult {
    /// It is there, and its setup is to be finished.
    Added,
    /// The account had it already.
    AlreadyAdded,
    /// The account may not open it.
    NoAccess,
    /// There is no such library that the account can see.
    Nothing,
    /// A result this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// `AddLibrary`'s answer: [`result`](Self::result) or [`trouble`](Self::trouble).
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct AddLibraryAnswer {
    /// What came of it.
    pub result: Option<AddResult>,
    /// For [`AddResult::Added`] and [`AddResult::AlreadyAdded`]: the library's id.
    pub library: Option<String>,
    /// Why nothing was added.
    pub trouble: Option<SitesTrouble>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::collections::HashMap;

    use zbus::{
        Variant,
        wire::{LE, serialized::Context, to_bytes},
    };

    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn over_the_bus<T, U>(value: &T) -> U
    where
        T: Serialize + Type,
        U: for<'de> Deserialize<'de> + Type,
    {
        let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
        encoded.deserialize().unwrap().0
    }

    /// `value` as the other side reads it.
    fn sent<T>(value: &T) -> T
    where
        T: Serialize + for<'de> Deserialize<'de> + Type,
    {
        over_the_bus(value)
    }

    /// What a daemon that says only `keys` is read as.
    fn from_keys<T>(keys: &[(&str, Variant<'static>)]) -> T
    where
        T: for<'de> Deserialize<'de> + Type,
    {
        let keys: HashMap<&str, &Variant<'static>> =
            keys.iter().map(|(key, value)| (*key, value)).collect();
        over_the_bus(&keys)
    }

    fn found() -> FoundLibrary {
        FoundLibrary {
            drive: "b!abc".to_owned(),
            name: "Documents".to_owned(),
            address: Some("https://example.sharepoint.com/sites/marketing/Documents".to_owned()),
            added: Some(LibraryHere {
                library: ID.to_owned(),
                path: Some("/home/ada/Example/Marketing - Documents".to_owned()),
            }),
            also_with: Some(vec!["Grace's work".to_owned()]),
        }
    }

    fn refused() -> PermissionAccess {
        PermissionAccess {
            access: Access::AdminApproval,
            own_client: true,
            consent_address: Some("https://login.microsoftonline.com/x".to_owned()),
            details: Some("AADSTS90094".to_owned()),
        }
    }

    fn trouble() -> SitesTrouble {
        SitesTrouble {
            permission: Some(refused()),
            retry_at: Some(7),
            details: Some("x".to_owned()),
            ..SitesTrouble::new(SitesReason::Permission)
        }
    }

    #[test]
    fn a_library_is_called_by_its_site_and_its_own_name() {
        let mut library = LibrarySummary {
            id: ID.to_owned(),
            account: "f".repeat(32),
            site: Some("Marketing".to_owned()),
            library: "Documents".to_owned(),
            state: AccountState::UpToDate,
            setup_finished: true,
            read_only: false,
        };
        assert_eq!(library.name(), "Marketing - Documents");
        assert_eq!(sent(&library), library);
        library.site = None;
        assert_eq!(library.name(), "Documents");
        assert_eq!(sent(&library), library);
        assert_eq!(library_name(Some(""), "Documents"), "Documents");
    }

    #[test]
    fn records_are_dictionaries_and_choices_strings() {
        for (signature, expected) in [
            (LibrarySummary::SIGNATURE, "a{sv}"),
            (LibraryDetails::SIGNATURE, "a{sv}"),
            (SitesAccessAnswer::SIGNATURE, "a{sv}"),
            (SitePage::SIGNATURE, "a{sv}"),
            (SiteLibraryPage::SIGNATURE, "a{sv}"),
            (AddressAnswer::SIGNATURE, "a{sv}"),
            (LibraryShortcuts::SIGNATURE, "a{sv}"),
            (AddLibraryAnswer::SIGNATURE, "a{sv}"),
            (Permission::SIGNATURE, "s"),
            (OutOfReach::SIGNATURE, "s"),
        ] {
            assert_eq!(*signature, expected);
        }
    }

    #[test]
    fn every_record_comes_over_whole() {
        let details = LibraryDetails {
            address: Some("https://example.sharepoint.com/sites/marketing".to_owned()),
            organisation: Some("Example".to_owned()),
            writing: Writing::CheckOut,
            read_only_news: Some(true),
            starts_with: Some(StartFolder {
                id: "01A".to_owned(),
                name: Some("Plans".to_owned()),
            }),
        };
        assert_eq!(sent(&details), details);
        let access = SitesAccessAnswer {
            access: Some(refused()),
            trouble: Some(trouble()),
        };
        assert_eq!(sent(&access), access);
        let site = FoundSite {
            id: "example.sharepoint.com,1,2".to_owned(),
            name: "Marketing".to_owned(),
            address: None,
        };
        let sites = SitePage {
            sites: vec![site.clone(), site.clone()],
            next: Some(ID.to_owned()),
            trouble: Some(trouble()),
        };
        assert_eq!(sent(&sites), sites);
        let libraries = SiteLibraryPage {
            libraries: vec![found()],
            next: Some(ID.to_owned()),
            trouble: Some(trouble()),
        };
        assert_eq!(sent(&libraries), libraries);
        let address = AddressAnswer {
            library: Some(found()),
            site_name: Some("Marketing".to_owned()),
            folder: Some(AddressFolder {
                id: "01A".to_owned(),
                name: Some("Plans".to_owned()),
                path: Some(vec!["Work".to_owned(), "Plans".to_owned()]),
            }),
            site: Some(site),
            trouble: Some(trouble()),
            ..AddressAnswer::new(AddressLeadsTo::Library)
        };
        assert_eq!(sent(&address), address);
        let shortcuts = LibraryShortcuts {
            shortcuts: vec![LibraryShortcut {
                item: "01B".to_owned(),
                name: "Plans of Marketing".to_owned(),
                library: found(),
                site: Some("Marketing".to_owned()),
                folder: "01A".to_owned(),
            }],
            trouble: Some(trouble()),
        };
        assert_eq!(sent(&shortcuts), shortcuts);
        let added = AddLibraryAnswer {
            result: Some(AddResult::Added),
            library: Some(ID.to_owned()),
            trouble: Some(trouble()),
        };
        assert_eq!(sent(&added), added);
    }

    #[test]
    fn what_has_nothing_to_say_is_absent() {
        assert_eq!(sent(&SitePage::default()), SitePage::default());
        assert_eq!(sent(&AddressAnswer::default()), AddressAnswer::default());
        let bare = SitesTrouble::new(SitesReason::Offline);
        assert_eq!(sent(&bare), bare);
    }

    /// The words are what older and newer programs understand each other by.
    #[test]
    fn choices_are_words_and_a_new_one_breaks_nothing() {
        fn word<T: Serialize + Type>(value: &T) -> String {
            over_the_bus(value)
        }
        assert_eq!(word(&Writing::RequiredColumns), "required_columns");
        assert_eq!(word(&Permission::Uploads), "uploads");
        assert_eq!(word(&Access::AdminApproval), "admin_approval");
        assert_eq!(word(&SitesReason::NotSignedIn), "not_signed_in");
        assert_eq!(word(&AddressLeadsTo::NotSharepoint), "not_sharepoint");
        assert_eq!(
            word(&AddressLeadsTo::SiteNeedsPermission),
            "site_needs_permission"
        );
        assert_eq!(word(&AddResult::AlreadyAdded), "already_added");
        assert_eq!(word(&OutOfReach::NoAccess), "no_access");

        let details: LibraryDetails =
            from_keys(&[("writing", "on_mondays".into()), ("colour", 7_u32.into())]);
        assert_eq!(details.writing, Writing::Unknown);
        assert!(details.writing.is_read_only());
        assert_eq!(details.read_only_news, None);
        let answer: AddressAnswer = from_keys(&[("leads_to", "the_moon".into())]);
        assert_eq!(answer.leads_to, Some(AddressLeadsTo::Unknown));
        let added: AddLibraryAnswer = from_keys(&[("result", "perhaps".into())]);
        assert_eq!(added.result, Some(AddResult::Unknown));
        let trouble: SitesTrouble = from_keys(&[("reason", "strike".into())]);
        assert_eq!(trouble, SitesTrouble::new(SitesReason::Unknown));
        let access: PermissionAccess =
            from_keys(&[("access", "maybe".into()), ("own_client", false.into())]);
        assert_eq!(access.access, Access::Unknown);
    }

    #[test]
    fn only_what_a_library_was_seen_to_refuse_makes_it_read_only() {
        assert!(!Writing::NotKnown.is_read_only());
        assert!(!Writing::Possible.is_read_only());
        for refused in [
            Writing::CheckOut,
            Writing::RequiredColumns,
            Writing::Approval,
            Writing::Protected,
            Writing::Refused,
        ] {
            assert!(refused.is_read_only(), "{refused:?}");
        }
    }
}

//! What an account's service is called (DESIGN §18.9): the one place that turns a provider into
//! words. A text that names "OneDrive", "Microsoft" or a "recycle bin" by itself is a mistake,
//! unless it is one of the exceptions of §18.9, which show for a `OneDrive` account only.

use std::{fmt, ops::Deref};

use asya_drive_ipc::types::{
    AccountSummary, PROVIDER_GOOGLE, PROVIDER_ONEDRIVE, PROVIDER_ONEDRIVE_NAME,
};

use super::system::HERE;
use crate::text::isolated;

/// What a library's made-up summary has in the place of a provider (`super::machine::libraries`).
pub const OF_LIBRARIES: &str = "sharepoint library";

/// A service, which has [its words](Words) as fields. In a format string it is its name inside a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service(&'static Words);

/// The words for a service.
#[derive(Debug, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says which of a few texts and rules hold; they are no states of one thing"
)]
pub struct Words {
    /// Inside a sentence: "Nothing was deleted on {name}".
    pub name: &'static str,
    /// The same where a sentence starts.
    pub start: &'static str,
    /// After "the new" and "the old", for a drive that replaced another: "Sync with the new {own}".
    pub own: &'static str,
    /// All that is synced, inside a sentence: "your OneDrive", "the library".
    pub drive: &'static str,
    /// The same where a sentence starts.
    pub drive_start: &'static str,
    /// What one is called that syncs with it: an account, or a library.
    pub unit: &'static str,
    /// Who answers, waits and signs in, inside a sentence.
    pub company: &'static str,
    /// The same where a sentence starts.
    pub company_start: &'static str,
    /// What its owner looks for in files.
    pub malware: &'static str,
    /// Where a deletion there ends.
    pub bin: &'static str,
    /// The button that deletes there.
    pub move_to_bin: &'static str,
    /// The activity's words for a file that was deleted there.
    pub binned: &'static str,
    /// Before how long its bin keeps things: nothing where that is certain.
    pub keeps: &'static str,
    /// How many days it keeps them.
    pub days: &'static str,
    /// The trash of this computer. Its place is said where the service has a trash as well.
    pub trash: &'static str,
    /// The button that deletes here.
    pub move_to_trash: &'static str,
    /// The activity's words for a file that was deleted here.
    pub trashed: &'static str,
    /// What is almost full: "Your {storage} is almost full".
    pub storage: &'static str,
    /// What helps against that.
    pub make_room: &'static str,
    /// That nothing more fits, before ", so 3 files wait to be uploaded".
    pub no_space: &'static str,
    /// What helps against that.
    pub free_up: &'static str,
    /// The example of a folder.
    pub folder: &'static str,
    /// It is `OneDrive`, for which the exceptions of DESIGN §18.9 are; its rules for names, notebooks and the
    /// rest hold for a library too.
    pub is_onedrive: bool,
    /// It is a `SharePoint` library, for which DESIGN §22 is.
    pub is_library: bool,
    /// It is Google Drive, for which DESIGN §18.3 to §18.8 are.
    pub is_google: bool,
    /// It is a service this window knows, so its name can stand by itself.
    pub is_known: bool,
}

impl Service {
    /// Microsoft's.
    pub const ONEDRIVE: Self = Self(&Words {
        name: PROVIDER_ONEDRIVE_NAME,
        start: PROVIDER_ONEDRIVE_NAME,
        own: PROVIDER_ONEDRIVE_NAME,
        drive: "your OneDrive",
        drive_start: "Your OneDrive",
        unit: "account",
        company: "Microsoft",
        company_start: "Microsoft",
        malware: "malware",
        bin: "the OneDrive recycle bin",
        move_to_bin: "Move to recycle bin",
        binned: "Moved to recycle bin",
        keeps: "up to ",
        days: "30",
        trash: HERE.trash,
        move_to_trash: HERE.move_to_trash,
        trashed: HERE.trashed,
        storage: PROVIDER_ONEDRIVE_NAME,
        make_room: "Free up space or get more storage from Microsoft to add files to it.",
        no_space: "There is no space left on OneDrive",
        free_up: "Free up space there (the recycle bin counts too), or get more storage.",
        folder: "~/OneDrive",
        is_onedrive: true,
        is_library: false,
        is_google: false,
        is_known: true,
    });

    /// Google's.
    pub const GOOGLE_DRIVE: Self = Self(&Words {
        name: "Google Drive",
        start: "Google Drive",
        own: "Google Drive",
        drive: "your Google Drive",
        drive_start: "Your Google Drive",
        unit: "account",
        company: "Google",
        company_start: "Google",
        malware: "malware or spam",
        bin: "the trash on Google Drive",
        move_to_bin: "Move to trash on Google Drive",
        binned: "Trashed on Google Drive",
        keeps: "",
        days: "30",
        trash: HERE.trash_here,
        move_to_trash: HERE.move_to_trash_here,
        trashed: HERE.trashed_here,
        storage: "Google storage",
        make_room: "Free up space in Drive, Gmail or Photos, or get more from Google, to add files.",
        no_space: "Your Google storage is full",
        free_up: "Free up space in Drive, Gmail or Photos (the trash on Google Drive counts too) \
                  or get more from Google.",
        folder: "~/Google Drive",
        is_onedrive: false,
        is_library: false,
        is_google: true,
        is_known: true,
    });

    /// A `SharePoint` library (DESIGN §22.13). It belongs to a site and not to the user, so a text about one
    /// says {drive} where it would say "your {own}", and names its folder by its name.
    pub const LIBRARY: Self = Self(&Words {
        name: "SharePoint",
        start: "SharePoint",
        own: "library",
        drive: "the library",
        drive_start: "The library",
        unit: "library",
        company: "Microsoft",
        company_start: "Microsoft",
        malware: "malware",
        bin: "the site's recycle bin",
        move_to_bin: "Move to the site's recycle bin",
        binned: "Moved to the site's recycle bin",
        keeps: "up to ",
        days: "93",
        trash: HERE.trash,
        move_to_trash: HERE.move_to_trash,
        trashed: HERE.trashed,
        storage: "the storage of this site",
        make_room: "Somebody who runs the site can free up space; its recycle bin counts too.",
        no_space: "The storage of this site is full",
        free_up: "Somebody who runs the site can free up space; its recycle bin counts too.",
        folder: "~/SharePoint",
        is_onedrive: true,
        is_library: true,
        is_google: false,
        is_known: true,
    });

    /// One this window does not know: a newer background service has it.
    pub const UNKNOWN: Self = Self(&Words {
        name: "your cloud drive",
        start: "Your cloud drive",
        own: "cloud drive",
        drive: "your cloud drive",
        drive_start: "Your cloud drive",
        unit: "account",
        company: "the service",
        company_start: "The service",
        malware: "malware or spam",
        bin: "its trash",
        move_to_bin: "Move to its trash",
        binned: "Moved to its trash",
        keeps: "up to ",
        days: "30",
        trash: HERE.trash_here,
        move_to_trash: HERE.move_to_trash_here,
        trashed: HERE.trashed_here,
        storage: "cloud drive",
        make_room: "Free up space there to add files to it.",
        no_space: "There is no space left on your cloud drive",
        free_up: "Free up space there.",
        folder: "~/Cloud",
        is_onedrive: false,
        is_library: false,
        is_google: false,
        is_known: false,
    });

    /// The service of an account.
    #[must_use]
    pub fn of(summary: &AccountSummary) -> Self {
        Self::named(&summary.provider)
    }

    /// The service the daemon calls `provider`.
    #[must_use]
    pub fn named(provider: &str) -> Self {
        match provider {
            PROVIDER_ONEDRIVE => Self::ONEDRIVE,
            PROVIDER_GOOGLE => Self::GOOGLE_DRIVE,
            OF_LIBRARIES => Self::LIBRARY,
            _ => Self::UNKNOWN,
        }
    }

    /// The folder on this computer, where its path is not known or not said: "your `OneDrive` folder", or "the
    /// folder of {name}" for a library called `name`, text from outside (DESIGN §22.13).
    #[must_use]
    pub fn its_folder(self, name: &str) -> String {
        if self.is_library {
            format!("the folder of {}", isolated(name))
        } else {
            format!("your {} folder", self.own)
        }
    }

    /// The same where a sentence starts.
    #[must_use]
    pub fn its_folder_start(self, name: &str) -> String {
        if self.is_library {
            format!("The folder of {}", isolated(name))
        } else {
            format!("Your {} folder", self.own)
        }
    }

    /// `text` with the words in the places of the tables: `{service}` and, where a sentence
    /// starts, `{Service}`; `{drive}` and `{Drive}`; `{own}`, `{unit}`, `{Company}`, `{malware}`, `{bin}`, `{days}`, `{trash}`, `{binned}` and
    /// `{trashed}`; `{system}` is this computer's, and `{here}` its trash.
    #[must_use]
    pub fn fill(self, text: &str) -> String {
        [
            ("{service}", self.name),
            ("{Service}", self.start),
            ("{own}", self.own),
            ("{unit}", self.unit),
            ("{drive}", self.drive),
            ("{Drive}", self.drive_start),
            ("{Company}", self.company_start),
            ("{malware}", self.malware),
            ("{bin}", self.bin),
            ("{days}", self.days),
            ("{trash}", self.trash),
            ("{binned}", self.binned),
            ("{trashed}", self.trashed),
            ("{system}", HERE.name),
            ("{here}", HERE.trash),
        ]
        .into_iter()
        .fold(text.to_owned(), |text, (place, word)| {
            text.replace(place, word)
        })
    }
}

impl Deref for Service {
    type Target = Words;

    fn deref(&self) -> &Words {
        self.0
    }
}

impl fmt::Display for Service {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name)
    }
}

#[cfg(test)]
mod tests {
    use asya_drive_ipc::types::{AccountKind, AccountState};

    use super::*;
    use crate::accounts::system::as_here;

    fn of(provider: &str) -> Service {
        Service::of(&AccountSummary {
            id: "0".repeat(32),
            name: "Example".to_owned(),
            provider: provider.to_owned(),
            kind: AccountKind::Unknown,
            email: "alex@example.com".to_owned(),
            state: AccountState::UpToDate,
            setup_finished: true,
        })
    }

    fn all(service: Service) -> String {
        format!("{service:?}")
    }

    #[test]
    fn every_provider_has_its_own_words() {
        assert_eq!(of("onedrive"), Service::ONEDRIVE);
        assert_eq!(of("google"), Service::GOOGLE_DRIVE);
        assert_eq!(of("something_new"), Service::UNKNOWN);
        assert!(!all(Service::ONEDRIVE).contains("Google"));
        for service in [Service::GOOGLE_DRIVE, Service::UNKNOWN] {
            let words = all(service);
            for wrong in ["OneDrive", "Microsoft", "recycle bin"] {
                assert!(!words.contains(wrong), "{wrong}: {words}");
            }
        }
        assert!(!all(Service::UNKNOWN).contains("Google"));
    }

    #[test]
    fn a_library_is_nobodys_own() {
        let words = all(Service::LIBRARY);
        for wrong in ["your ", "Your ", "OneDrive", "Google"] {
            assert!(!words.contains(wrong), "{wrong}: {words}");
        }
        let text = "Listing what's in {drive}. {Drive} is full.";
        assert_eq!(
            Service::LIBRARY.fill(text),
            "Listing what's in the library. The library is full."
        );
        assert_eq!(
            Service::ONEDRIVE.fill(text),
            "Listing what's in your OneDrive. Your OneDrive is full."
        );
    }

    #[test]
    fn the_places_of_a_text_are_filled() {
        let text = "{Service} has it; it is on {service}, not in {trash}";
        assert_eq!(
            Service::UNKNOWN.fill(text),
            as_here(
                "Your cloud drive has it; it is on your cloud drive, not in the trash on this computer"
            )
        );
        assert_eq!(Service::GOOGLE_DRIVE.to_string(), "Google Drive");
        assert_eq!(Service::ONEDRIVE.its_folder("Work"), "your OneDrive folder");
        assert_eq!(
            Service::LIBRARY.its_folder("Marketing - Documents"),
            "the folder of \u{2068}Marketing - Documents\u{2069}"
        );
        assert_eq!(
            Service::LIBRARY.its_folder_start("Marketing - Documents"),
            "The folder of \u{2068}Marketing - Documents\u{2069}"
        );
    }
}

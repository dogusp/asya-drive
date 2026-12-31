//! What a provider's things are called in the texts (DESIGN §18.9): the one place with these words, so
//! that nothing said of a Google account speaks of Microsoft. And the one place that writes the commands in them, so that
//! none is about another account than the text.

use std::ops::Deref;

use asya_drive_ipc::types::{AccountSummary, PROVIDER_GOOGLE, PROVIDER_ONEDRIVE, is_id};

/// The provider a `SharePoint` library stands under where it is one of the accounts ([`crate::libraries::places`]). It
/// is a word of this program alone: the background service has no such provider.
pub(crate) const PROVIDER_LIBRARY: &str = "sharepoint";

/// Whether `place` is a library, not an account.
pub(crate) fn is_library(place: &AccountSummary) -> bool {
    place.provider == PROVIDER_LIBRARY
}

/// An account or a library a command is about, among all there are.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    account: &'a AccountSummary,
    /// It is the one that is meant when none is named.
    is_only: bool,
}

impl<'a> Place<'a> {
    /// `account`, which is one of `all`.
    pub(crate) fn new(account: &'a AccountSummary, all: &[AccountSummary]) -> Self {
        let accounts = all.iter().filter(|one| !is_library(one)).count();
        Self {
            account,
            is_only: accounts < 2 && !is_library(account),
        }
    }

    /// The words of its provider, with which printed commands are about this place.
    pub(crate) fn service(&self) -> Service {
        let service = Service::of(&self.account.provider);
        if self.is_only {
            service
        } else {
            service.naming(&self.account.id)
        }
    }
}

impl Deref for Place<'_> {
    type Target = AccountSummary;

    fn deref(&self) -> &AccountSummary {
        self.account
    }
}

/// How a printed command names its account or library.
#[derive(Debug, Clone, Copy)]
enum Named {
    /// Not at all: there is only the one account.
    Not,
    /// By this id. Never by a name: one from outside can hold what a shell carries out (`$(…)`), and what is printed
    /// is copied.
    Id([u8; 32]),
    /// By none, as the service gave no id that is one: the user has to put it in.
    Unknown,
}

/// The words a text about an account takes from its provider, and the commands in it that are about the account.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Service {
    named: Named,
    /// The files and the website: "on OneDrive".
    drive: &'static str,
    /// The account's own drive: "your OneDrive".
    your_drive: &'static str,
    /// Who answers and signs in.
    company: &'static str,
    /// Where a deletion there ends.
    bin: &'static str,
}

impl Service {
    pub(crate) const ONEDRIVE: Self = Self {
        named: Named::Not,
        drive: "OneDrive",
        your_drive: "your OneDrive",
        company: "Microsoft",
        bin: "the recycle bin on OneDrive",
    };
    pub(crate) const GOOGLE: Self = Self {
        named: Named::Not,
        drive: "Google Drive",
        your_drive: "your Google Drive",
        company: "Google",
        bin: "the trash on Google Drive",
    };
    /// Of a library, which is no drive of the user's own (DESIGN §22.13).
    pub(crate) const SHAREPOINT: Self = Self {
        named: Named::Not,
        drive: "SharePoint",
        your_drive: "the library",
        company: "Microsoft",
        bin: "the site's recycle bin",
    };
    /// Of a newer daemon.
    const OTHER: Self = Self {
        named: Named::Not,
        drive: "the cloud drive",
        your_drive: "your cloud drive",
        company: "the service",
        bin: "its trash",
    };

    /// The words of the provider with this id.
    pub(crate) fn of(provider: &str) -> Self {
        match provider {
            PROVIDER_ONEDRIVE => Self::ONEDRIVE,
            PROVIDER_GOOGLE => Self::GOOGLE,
            PROVIDER_LIBRARY => Self::SHAREPOINT,
            _ => Self::OTHER,
        }
    }

    /// The words of the library with this id.
    pub(crate) fn of_library(id: &str) -> Self {
        Self::SHAREPOINT.naming(id)
    }

    /// The same, with commands that name the account or library with this id.
    fn naming(self, id: &str) -> Self {
        let bytes = Some(id).filter(|id| is_id(id));
        let bytes = bytes.and_then(|id| <[u8; 32]>::try_from(id.as_bytes()).ok());
        Self {
            named: bytes.map_or(Named::Unknown, Named::Id),
            ..self
        }
    }

    pub(crate) fn is_google(self) -> bool {
        self.drive == Self::GOOGLE.drive
    }

    /// Whether it is about a library of a site.
    pub(crate) fn is_library(self) -> bool {
        self.drive == Self::SHAREPOINT.drive
    }

    /// The command line `asya-drive-cli {line}`, about the place this is of.
    fn command(self, line: &str) -> String {
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        let mut text = format!("`asya-drive-cli {verb}");
        // A library has no sign-in of its own.
        let is_accounts = self.is_library() && verb == "sign-in";
        match &self.named {
            Named::Id(id) if !is_accounts => {
                text.push(' ');
                text.extend(id.iter().copied().map(char::from));
            }
            Named::Unknown if !is_accounts => text.push_str(" ACCOUNT"),
            _ => {}
        }
        if !rest.is_empty() {
            text.push(' ');
            text.push_str(rest);
        }
        text.push('`');
        text
    }

    /// The drive of the account signed in as `address`, or called that: "the OneDrive of ada@example.com".
    pub(crate) fn drive_of(self, address: &str) -> String {
        let drive = self.drive.strip_prefix("the ").unwrap_or(self.drive);
        format!("the {drive} of {address}")
    }

    /// `text` with the provider's words in the places of `<drive>`, `<your drive>`, `<company>` and
    /// `<bin>`; with a capital, `<Drive>`, where a sentence begins. `<run review --delete>` becomes that command of this
    /// program, about the account or library this is of. Only for texts of our own: a name
    /// from outside could hold such a place.
    pub(crate) fn say(self, text: &str) -> String {
        let mut said = String::with_capacity(text.len());
        let mut rest = text;
        while let Some((before, line, after)) =
            rest.split_once("<run ").and_then(|(before, after)| {
                after
                    .split_once('>')
                    .map(|(line, after)| (before, line, after))
            })
        {
            said.push_str(before);
            said.push_str(&self.command(line));
            rest = after;
        }
        said.push_str(rest);
        [
            ("<drive>", "<Drive>", self.drive),
            ("<your drive>", "<Your drive>", self.your_drive),
            ("<company>", "<Company>", self.company),
            ("<bin>", "<Bin>", self.bin),
        ]
        .into_iter()
        .fold(said, |text, (place, capital, word)| {
            text.replace(place, word)
                .replace(capital, &capitalised(word))
        })
    }
}

/// `text` with its first letter a capital.
pub(crate) fn capitalised(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

#[cfg(test)]
mod tests {
    use asya_drive_ipc::types::{AccountKind, AccountState};

    use super::*;

    fn account(id: &str, provider: &str) -> AccountSummary {
        AccountSummary {
            id: id.to_owned(),
            name: "$(touch x)`id`".to_owned(),
            provider: provider.to_owned(),
            kind: AccountKind::Work,
            email: "`id`@example.com".to_owned(),
            state: AccountState::UpToDate,
            setup_finished: true,
        }
    }

    /// Typed as it is printed, a command is about what its text is about.
    #[test]
    fn a_command_names_its_account_unless_there_is_only_one() {
        let (one, two) = ("1".repeat(32), "2".repeat(32));
        let account = |id: &str| account(id, PROVIDER_ONEDRIVE);
        let library = self::account(&two, PROVIDER_LIBRARY);
        let said = |place: &AccountSummary, all: &[AccountSummary]| {
            let service = Place::new(place, all).service();
            service.say("<run review --delete>, <run status>; <run sign-in>.")
        };
        let only = [account(&one), library.clone()];
        assert_eq!(
            said(&only[0], &only),
            "`asya-drive-cli review --delete`, `asya-drive-cli status`; `asya-drive-cli sign-in`."
        );
        assert_eq!(
            said(&library, &only),
            format!(
                "`asya-drive-cli review {two} --delete`, `asya-drive-cli status {two}`; \
                 `asya-drive-cli sign-in`."
            )
        );
        let several = [account(&one), account(&two)];
        assert_eq!(
            said(&several[0], &several),
            format!(
                "`asya-drive-cli review {one} --delete`, `asya-drive-cli status {one}`; \
                 `asya-drive-cli sign-in {one}`."
            )
        );
        // What is no id gets into no command.
        let wrong = [account("$(x)"), account(&two)];
        assert!(said(&wrong[0], &wrong).contains("review ACCOUNT --delete`"));
    }

    /// Every command about an account comes from [`Service::say`], and names no other.
    #[test]
    fn no_command_about_an_account_is_written_by_hand() {
        const ABOUT_ONE: [&str; 20] = [
            "folders",
            "setup",
            "choose",
            "files",
            "always-keep",
            "download",
            "free-up",
            "status",
            "issues",
            "conflicts",
            "documents",
            "web-page",
            "pause",
            "resume",
            "sync-anyway",
            "review",
            "locate",
            "use-new-drive",
            "stop-library",
            "sign-in",
        ];
        for (name, code) in [
            ("choose", include_str!("choose.rs")),
            ("conflicts", include_str!("conflicts.rs")),
            ("decide", include_str!("decide.rs")),
            ("documents", include_str!("documents.rs")),
            ("file_manager", include_str!("file_manager.rs")),
            ("files", include_str!("files.rs")),
            ("libraries", include_str!("libraries.rs")),
            ("life", include_str!("life.rs")),
            ("reasons", include_str!("reasons.rs")),
            ("removal", include_str!("removal.rs")),
            ("run", include_str!("run.rs")),
            ("show", include_str!("show.rs")),
            ("signin", include_str!("signin.rs")),
            ("sync", include_str!("sync.rs")),
            ("version", include_str!("version.rs")),
            ("words", include_str!("words.rs")),
        ] {
            let code = code
                .split("#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or_default();
            let code = code
                .split("#[cfg(test)]\n#[allow")
                .next()
                .unwrap_or_default();
            let code: Vec<&str> = code
                .lines()
                .map(str::trim)
                .filter(|line| !line.starts_with("//"))
                .collect();
            let code = code.join(" ").replace("\\ ", "");
            for after in code.split("asya-drive-cli ").skip(1) {
                let verb = after
                    .split([' ', '`', '"', '\\'])
                    .next()
                    .unwrap_or_default();
                assert!(
                    !ABOUT_ONE.contains(&verb),
                    "{name}.rs: asya-drive-cli {verb}"
                );
            }
        }
    }

    #[test]
    fn each_provider_has_its_words() {
        let text = "<Company> says <drive> is full; <bin> of <your drive> too. <Your drive>.";
        for (provider, said) in [
            (
                "onedrive",
                "Microsoft says OneDrive is full; the recycle bin on OneDrive of your OneDrive \
                 too. Your OneDrive.",
            ),
            (
                "google",
                "Google says Google Drive is full; the trash on Google Drive of your Google Drive \
                 too. Your Google Drive.",
            ),
            (
                PROVIDER_LIBRARY,
                "Microsoft says SharePoint is full; the site's recycle bin of the library too. The \
                 library.",
            ),
            (
                "later",
                "The service says the cloud drive is full; its trash of your cloud drive too. Your \
                 cloud drive.",
            ),
        ] {
            assert_eq!(Service::of(provider).say(text), said);
        }
        let of = |provider| Service::of(provider).drive_of("a@example.com");
        assert_eq!(of("google"), "the Google Drive of a@example.com");
        assert_eq!(of("later"), "the cloud drive of a@example.com");
    }
}

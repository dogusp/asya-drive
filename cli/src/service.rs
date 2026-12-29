//! What a provider's things are called in the texts (DESIGN §18.9): the one place with these words, so
//! that nothing said of a Google account speaks of Microsoft.

use asya_drive_ipc::types::{PROVIDER_GOOGLE, PROVIDER_ONEDRIVE};

/// The words a text about an account takes from its provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Service {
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
        drive: "OneDrive",
        your_drive: "your OneDrive",
        company: "Microsoft",
        bin: "the recycle bin on OneDrive",
    };
    pub(crate) const GOOGLE: Self = Self {
        drive: "Google Drive",
        your_drive: "your Google Drive",
        company: "Google",
        bin: "the trash on Google Drive",
    };
    /// Of a newer daemon.
    const OTHER: Self = Self {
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
            _ => Self::OTHER,
        }
    }

    /// The drive of the account signed in as `address`, or called that: "the OneDrive of ada@example.com".
    pub(crate) fn drive_of(self, address: &str) -> String {
        let drive = self.drive.strip_prefix("the ").unwrap_or(self.drive);
        format!("the {drive} of {address}")
    }

    /// `text` with the provider's words in the places of `<drive>`, `<your drive>`, `<company>` and
    /// `<bin>`; with a capital, `<Drive>`, where a sentence begins. Only for texts of our own: a name
    /// from outside could hold such a place.
    pub(crate) fn say(self, text: &str) -> String {
        [
            ("<drive>", "<Drive>", self.drive),
            ("<your drive>", "<Your drive>", self.your_drive),
            ("<company>", "<Company>", self.company),
            ("<bin>", "<Bin>", self.bin),
        ]
        .into_iter()
        .fold(text.to_owned(), |text, (place, capital, word)| {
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
    use super::*;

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

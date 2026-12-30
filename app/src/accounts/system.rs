//! What this computer's system calls its own things (DESIGN §14, "Each system's own words"): the one place that turns
//! Linux, Windows and macOS into words. A text that says "Linux", "the trash on this computer" or "keyring" by itself
//! is a mistake, unless it is about what only that system has.

/// The words for a system.
#[derive(Debug, PartialEq, Eq)]
pub struct Words {
    /// The system itself, where it has rules for names: "too long for {name}".
    pub name: &'static str,
    /// Where a deletion on this computer ends.
    pub trash: &'static str,
    /// The same beside a service that has a trash of its own.
    pub trash_here: &'static str,
    /// The button that deletes here.
    pub move_to_trash: &'static str,
    /// The same beside a service that has a trash of its own.
    pub move_to_trash_here: &'static str,
    /// The activity's words for a file that was deleted here.
    pub trashed: &'static str,
    /// The same beside a service that has a trash of its own.
    pub trashed_here: &'static str,
    /// Where sign-ins are kept, after "your" and "the".
    pub keyring: &'static str,
    /// The same inside a sentence, with whose it is.
    pub store: &'static str,
    /// While it is open for the user to unlock.
    pub waiting_for_keyring: &'static str,
    /// The same beside the account's name, where there is little room.
    pub waiting_shortly: &'static str,
    /// That it was not unlocked.
    pub still_locked: &'static str,
    /// That it does not answer.
    pub silent_store: &'static str,
    /// Where a program is allowed to start at login, when the user has turned that off there.
    pub login_denied: &'static str,
    /// That a program that is not installed can't start at login.
    pub not_installed: &'static str,
    /// That the place for the sign-ins cannot be used: the title and what helps.
    pub no_store: [&'static str; 2],
    /// Who reports an error, where a sentence starts.
    pub reports: &'static str,
    /// What a program that shows the files of a folder is called: "in Finder"; empty where there is no
    /// one name.
    pub file_manager: &'static str,
    /// Who opens the window in which it is unlocked.
    pub asks: &'static str,
    /// A disk that is good for a sync folder.
    pub good_disk: &'static str,
    /// Why a disk can be read-only all at once, after "is read-only at the moment"; nothing where no usual reason is known.
    pub read_only_after: &'static str,
    /// The example of a place in the user's own folder, before the folder's name.
    pub home: &'static str,
}

/// Linux.
#[cfg(any(test, target_os = "linux"))]
const LINUX: Words = Words {
    name: "Linux",
    trash: "the trash",
    trash_here: "the trash on this computer",
    move_to_trash: "Move to trash",
    move_to_trash_here: "Move to trash on this computer",
    trashed: "Moved to trash",
    trashed_here: "Trashed on this computer",
    keyring: "keyring",
    store: "your system's password store",
    waiting_for_keyring: "Waiting for your keyring",
    waiting_shortly: "Waiting for keyring",
    still_locked: "Your keyring is still locked.",
    silent_store: "Your password store isn't answering.",
    login_denied: "Your desktop didn't allow Asya Drive to start at login. You can allow it in your desktop's \
                   settings for background apps.",
    not_installed: "This is a development build. Start at login works once Asya Drive is installed.",
    no_store: [
        "Asya Drive can't reach your password store",
        "Asya Drive keeps your sign-in in your system's password store, and it isn't answering. Try again, or \
         log out and back in.",
    ],
    reports: "Your system",
    file_manager: "",
    asks: "your desktop",
    good_disk: "a Linux disk (ext4, Btrfs or XFS)",
    read_only_after: "; Linux does that after a disk error, for example",
    home: "~/",
};

/// Windows.
#[cfg(any(test, windows))]
const WINDOWS: Words = Words {
    name: "Windows",
    trash: "the Recycle Bin",
    trash_here: "the Recycle Bin on this computer",
    move_to_trash: "Move to Recycle Bin",
    move_to_trash_here: "Move to Recycle Bin on this computer",
    trashed: "Moved to Recycle Bin",
    trashed_here: "Moved to Recycle Bin on this computer",
    keyring: "Credential Manager",
    store: "Windows' Credential Manager",
    waiting_for_keyring: "Waiting for your Credential Manager",
    waiting_shortly: "Waiting for sign-in",
    still_locked: "Your Credential Manager is still locked.",
    silent_store: "Credential Manager isn't answering.",
    login_denied: "Start at login is turned off in Windows' settings, and only there it can be turned on again: \
                   Apps, then Startup.",
    not_installed: "This is a development build. Start at login works once Asya Drive is installed.",
    no_store: [
        "Asya Drive can't reach Credential Manager",
        "Asya Drive keeps your sign-in in Windows' Credential Manager, and that isn't answering. Try again, or \
         restart the computer.",
    ],
    reports: "Windows",
    file_manager: "Explorer",
    asks: "Windows",
    good_disk: "a built-in disk with NTFS",
    read_only_after: "",
    home: "C:\\Users\\you\\",
};

/// macOS.
#[cfg(any(test, target_os = "macos"))]
const MACOS: Words = Words {
    name: "macOS",
    trash: "the Trash",
    trash_here: "the Trash on this Mac",
    move_to_trash: "Move to Trash",
    move_to_trash_here: "Move to Trash on this Mac",
    trashed: "Moved to Trash",
    trashed_here: "Moved to Trash on this Mac",
    keyring: "keychain",
    store: "your Mac's keychain",
    waiting_for_keyring: "Waiting for your keychain",
    waiting_shortly: "Waiting for keychain",
    still_locked: "Your keychain is still locked.",
    silent_store: "Your keychain isn't answering.",
    login_denied: "Start at login is turned off in your Mac's settings, and only there it can be turned on again: \
                   General, then Login Items.",
    not_installed: "Asya Drive starts at login only from the Applications folder. Drag it there and open it from there.",
    no_store: [
        "Asya Drive can't use your keychain",
        "Asya Drive keeps your sign-in in your Mac's keychain, and that can't be used. Open Keychain Access and \
         see whether your login keychain is there, then try again.",
    ],
    reports: "macOS",
    file_manager: "Finder",
    asks: "macOS",
    good_disk: "a disk with APFS",
    read_only_after: "",
    home: "~/",
};

/// The system this window was built for.
pub const HERE: Words = {
    #[cfg(windows)]
    let here = WINDOWS;
    #[cfg(target_os = "macos")]
    let here = MACOS;
    #[cfg(target_os = "linux")]
    let here = LINUX;
    here
};

/// What Linux' `text` is on this system: tests say what they expect in Linux' words.
#[cfg(test)]
pub(crate) fn as_here(text: &str) -> String {
    // What is there is not here, though its name begins alike.
    let there = "the trash on Google Drive";
    [
        (there, "{there}"),
        (LINUX.no_store[0], HERE.no_store[0]),
        (LINUX.trash_here, HERE.trash_here),
        (LINUX.move_to_trash_here, HERE.move_to_trash_here),
        (LINUX.trashed_here, HERE.trashed_here),
        (LINUX.trash, HERE.trash),
        (LINUX.move_to_trash, HERE.move_to_trash),
        (LINUX.silent_store, HERE.silent_store),
        (LINUX.keyring, HERE.keyring),
        (LINUX.name, HERE.name),
        ("{there}", there),
    ]
    .into_iter()
    .fold(text.to_owned(), |text, (linux, here)| {
        text.replace(linux, here)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_system_has_the_words_of_another() {
        for (words, wrong) in [
            (LINUX, &["Windows", "Mac", "Recycle Bin", "keychain"][..]),
            (
                WINDOWS,
                &["Linux", "Mac", "trash", "keyring", "keychain", "desktop"],
            ),
            (
                MACOS,
                &[
                    "Linux",
                    "Windows",
                    "Recycle Bin",
                    "the trash",
                    "keyring",
                    "desktop",
                ],
            ),
        ] {
            let text = format!("{words:?}");
            // The names of the fields are not shown to anybody.
            let shown: Vec<&str> = text.split('"').skip(1).step_by(2).collect();
            for word in wrong {
                assert!(
                    !shown.iter().any(|text| text.contains(word)),
                    "{word}: {shown:?}"
                );
            }
        }
        assert!([LINUX, WINDOWS, MACOS].contains(&HERE));
    }
}

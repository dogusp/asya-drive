//! The words of choosing a folder (DESIGN §7.4): what the daemon's check of it found, whether the
//! drive fits, why a folder is refused; and the dialogs about the folder of an account that has
//! one (§5.2, §5.6). Pure functions, as [`super::words`].

use asya_drive_ipc::types::{
    DriveAdoption, FilesMode, FolderCheck, FolderCheckResult, FolderRefusal, Space, codes,
};

use super::{
    format::{Rounding, size, thousands},
    service::Service,
    states::{counted, tilde},
    system::HERE,
    view::{Action, Button, DialogKind, DialogView, Line, Look},
};
use crate::text::{details_from_outside, isolated};

/// What the user agrees to with **Start syncing** (DESIGN §7.4).
#[must_use]
pub fn both_ways(service: Service) -> String {
    if service.is_library {
        return format!(
            "Syncing goes both ways. What you change or delete in this folder is changed or deleted for \
             everyone who uses this site. What is deleted here goes to {}; what is deleted there goes to {}.",
            service.bin, HERE.trash_here
        );
    }
    format!(
        "Syncing goes both ways. What you change or delete in this folder is changed or deleted on \
         {service} too, and the other way round. What is deleted here goes to {}; what is deleted \
         there goes to {}.",
        service.bin, HERE.trash_here
    )
}

/// What the folder is for; `opened`: files download when they are opened.
#[must_use]
pub fn about(service: Service, opened: bool) -> String {
    if opened {
        return format!("{} shows up in this folder.", service.drive_start);
    }
    format!(
        "Asya Drive keeps a copy of {} in this folder.",
        service.drive
    )
}

/// A folder's path inside a sentence, `~` for the home folder.
#[must_use]
pub fn place(path: &str, home: Option<&str>) -> String {
    isolated(&tilde(path, home))
}

/// Whether the folder can be taken as it is. In M3 nothing can be left out, so a drive that does
/// not fit is refused, except for a folder that holds files: most of the drive may be in it.
#[must_use]
pub const fn usable(check: &FolderCheck) -> bool {
    // Whether everything fits is no reason against it: folders can be left out in the next step.
    check.check_token.is_some()
        && matches!(
            check.result,
            FolderCheckResult::New
                | FolderCheckResult::Empty
                | FolderCheckResult::Holds
                | FolderCheckResult::Same
        )
}

/// "12 files", "more than 100,000 files".
fn held(check: &FolderCheck) -> String {
    let files = counted(check.files.unwrap_or(0), "file", "files");
    if check.more == Some(true) {
        format!("more than {files}")
    } else {
        files
    }
}

pub(super) fn holds_files(check: &FolderCheck) -> bool {
    check.files.unwrap_or(0) > 0 || check.more == Some(true)
}

/// Of files a folder holds already, where the others download when they are opened.
const STAY: &str = " Files that are in it already stay on this computer.";

/// The line under the field.
#[must_use]
pub fn result(check: &FolderCheck, home: Option<&str>, opened: bool, service: Service) -> Line {
    let link = check
        .link_to
        .as_deref()
        .filter(|_| check.result != FolderCheckResult::Refused)
        .map(|target| {
            let target = place(target, home);
            format!("This is a link to {target}; Asya Drive will use {target}. ")
        })
        .unwrap_or_default();
    let (look, text) = match check.result {
        FolderCheckResult::New => (
            Look::Plain,
            "Asya Drive will create this folder, readable only by you.".to_owned(),
        ),
        FolderCheckResult::Empty => (Look::Good, "This folder is empty and ready.".to_owned()),
        FolderCheckResult::Holds | FolderCheckResult::Same
            if holds_files(check) && service.is_library =>
        {
            (
                Look::Warning,
                format!(
                    "This folder already holds {}. They will be merged with the library: files that differ are both \
                 kept, and nothing is overwritten. What is only here is uploaded, where everyone who uses this \
                 site can see it.{}",
                    held(check),
                    if opened { STAY } else { "" }
                ),
            )
        }
        FolderCheckResult::Holds | FolderCheckResult::Same if holds_files(check) => (
            Look::Warning,
            format!(
                "This folder already holds {}. They stay as they are: files that differ are both \
                 kept, and nothing is overwritten. What is only here is uploaded to {service}.{}",
                held(check),
                if opened { STAY } else { "" }
            ),
        ),
        FolderCheckResult::Holds | FolderCheckResult::Same => (
            Look::Plain,
            format!(
                "This folder holds folders but no files. They will be merged with {}.",
                service.drive
            ),
        ),
        FolderCheckResult::Refused => (Look::Error, refusal(check, service)),
        FolderCheckResult::Failed => (
            Look::Error,
            "Asya Drive couldn't look at this folder.".to_owned(),
        ),
        FolderCheckResult::Unknown => (
            Look::Error,
            "Asya Drive can't use this folder. Choose another one.".to_owned(),
        ),
    };
    Line::new(look, format!("{link}{text}"))
}

/// The line about space; empty when the folder cannot be used or nothing is known of the disk. `files` is how
/// they are to be kept, where the user can choose.
#[must_use]
pub fn space(check: &FolderCheck, files: Option<FilesMode>, service: Service) -> Line {
    let (drive, start) = (service.drive, service.drive_start);
    let Some(free) = check.free_bytes.filter(|_| check.check_token.is_some()) else {
        return Line::default();
    };
    let free_text = size(free, Rounding::Down);
    if files == Some(FilesMode::WhenOpened) {
        return Line::new(
            Look::Plain,
            format!("Takes almost no space now · {free_text} free on this disk"),
        );
    }
    // The other way is there and takes no space.
    let instead = if check
        .when_opened
        .as_ref()
        .is_some_and(super::files::possible)
    {
        " Or let files download when you open them."
    } else {
        ""
    };
    let (Some(needed), Some(space)) = (check.needed_bytes, check.space) else {
        return Line::new(
            Look::Plain,
            format!(
                "Asya Drive is still listing {drive}, so its size isn't known yet. \
                 {free_text} is free on this disk."
            ),
        );
    };
    let needed_text = size(needed, Rounding::Up);
    // What is in the folder is not taken off, so less may be downloaded.
    let holds = holds_files(check);
    let up_to = if holds { "up to " } else { "" };
    match space {
        Space::Fits | Space::Unknown => Line::new(
            Look::Plain,
            format!("Downloads {up_to}{needed_text} · {free_text} free on this disk"),
        ),
        Space::Tight => Line::new(
            Look::Warning,
            format!(
                "Downloads {up_to}{needed_text}, which leaves only {} free on this disk.",
                size(free.saturating_sub(needed), Rounding::Down)
            ),
        ),
        Space::TooSmall if holds => Line::new(
            Look::Warning,
            format!(
                "{start} needs {needed_text} and only {free_text} is free on this disk. \
                 That is enough only if most of it is in this folder already. You can leave \
                 folders out in the next step.{instead}"
            ),
        ),
        Space::TooSmall => Line::new(
            Look::Warning,
            format!(
                "{start} needs {needed_text} and only {free_text} is free on this disk. \
                 You can leave folders out in the next step.{instead}"
            ),
        ),
    }
}

/// Why the folder is refused (DESIGN §7.4, "Refused because").
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept complete so it can be compared with DESIGN §7.4"
)]
pub fn refusal(check: &FolderCheck, service: Service) -> String {
    let account = || {
        check
            .account_name
            .as_deref()
            .map_or_else(|| "another account".to_owned(), isolated)
    };
    let system = |unknown: &str| {
        check
            .file_system
            .as_deref()
            .map_or_else(|| unknown.to_owned(), isolated)
    };
    let command = check.command.is_some();
    match check.reason {
        Some(FolderRefusal::Home) => {
            return format!(
                "This is your home folder. Choose a folder inside it, such as {}.",
                service.folder
            );
        }
        Some(FolderRefusal::ContainsHome) => {
            "This folder contains your home folder. Choose a folder inside your home folder."
        }
        Some(FolderRefusal::Settings) => {
            "This folder holds settings and programs. Files from the cloud placed here could \
             change what runs when you log in, so Asya Drive won't sync here."
        }
        Some(FolderRefusal::Hidden) if check.link_to.is_some() => {
            "A hidden folder in your home folder leads here, where settings and programs live. \
             Files from the cloud placed here could change what runs on your computer, so Asya \
             Drive won't sync here."
        }
        Some(FolderRefusal::Hidden) => {
            "This is a hidden folder, where settings and programs live. Files from the cloud \
             placed here could change what runs on your computer, so Asya Drive won't sync here."
        }
        Some(FolderRefusal::Programs) => {
            "This folder holds programs you can run by name. Files from the cloud placed here \
             could run in their place, so Asya Drive won't sync here."
        }
        Some(FolderRefusal::Temporary) => {
            "This is a temporary folder that the system empties. Choose a folder that stays."
        }
        Some(FolderRefusal::NotYours) => {
            "This folder belongs to another user. Choose a folder of your own."
        }
        Some(FolderRefusal::OthersAbove) => {
            "Other users can change a folder above this one, so they could swap it for another. \
             Choose a folder inside your home folder."
        }
        Some(FolderRefusal::OthersCanWrite) => {
            "Other users of this computer can write to this folder, so Asya Drive doesn't sync \
             into it. Choose another folder, or let only you change this one in its properties in \
             your file manager."
        }
        Some(FolderRefusal::NoTrash) if command => {
            "Asya Drive removes and replaces files only through the trash, and this disk has none \
             it can use. Choose a folder inside your home folder, or make a trash on this disk \
             with this command, then try again:"
        }
        Some(FolderRefusal::NoTrash) => {
            "Asya Drive removes and replaces files only through the trash, and this disk has none \
             it can use. Choose a folder inside your home folder."
        }
        Some(FolderRefusal::TrashOutOfReach) => {
            "Asya Drive removes and replaces files only through the trash, and files in this place \
             (a Btrfs subvolume) can't be moved there. Choose another folder inside your home \
             folder."
        }
        Some(FolderRefusal::DeadLink) => "This is a link to a place that isn't there.",
        Some(FolderRefusal::ForeignMarker) => {
            "This folder holds a file named .asya-drive-root that Asya Drive can't read, and it \
             needs that name. Choose another folder, or move the file away."
        }
        Some(FolderRefusal::UnusablePath) => {
            "Asya Drive can't use this path: its name isn't valid text, or it is too long. Choose \
             another folder."
        }
        Some(FolderRefusal::Keys) => {
            "This folder holds your private keys. Asya Drive won't sync here: they would be \
             uploaded, and files from the cloud could replace them."
        }
        Some(FolderRefusal::Trash) => "This is a trash folder. Choose another one.",
        Some(FolderRefusal::OwnData) => {
            "Asya Drive keeps its own data here. Choose another folder."
        }
        Some(FolderRefusal::AlreadySynced) => {
            return format!("This folder is already synced for {}.", account());
        }
        Some(FolderRefusal::InsideOther) => {
            return format!("This folder is inside the folder of {}.", account());
        }
        Some(FolderRefusal::ContainsOther) => {
            return format!("This folder contains the folder of {}.", account());
        }
        Some(FolderRefusal::RemoteFileSystem) => {
            return format!(
                "This folder is on a network or virtual drive ({}). Asya Drive can't see changes \
                 made to it from elsewhere, so it couldn't keep it safely in step.",
                system("of an unknown kind")
            );
        }
        Some(FolderRefusal::UnsuitableFileSystem) => {
            return format!(
                "This disk uses {}, where Asya Drive can't sync safely. Choose a folder on {}.",
                system("a file system"),
                HERE.good_disk
            );
        }
        Some(FolderRefusal::AnotherDisk) => {
            "This folder is on another disk. The files are moved, not copied, so choose a folder on the \
             same disk as your home folder."
        }
        Some(FolderRefusal::NotWritable) => "You can't write to this folder.",
        Some(FolderRefusal::AFile) => "This is a file, not a folder.",
        Some(FolderRefusal::NotFullPath) => {
            return format!("Enter a full path, such as {}.", service.folder);
        }
        Some(FolderRefusal::OutsideSandbox) if command => {
            "Asya Drive can reach only your home folder. To use this place, run this command, then \
             try again:"
        }
        Some(FolderRefusal::OutsideSandbox) => {
            "Asya Drive can reach only your home folder, and this path can't be given to Flatpak \
             safely. Choose a folder whose name has no ' \\ : or control characters, or one inside \
             your home folder."
        }
        Some(FolderRefusal::Unknown) | None => {
            "Asya Drive can't use this folder. Choose another one."
        }
    }
    .to_owned()
}

/// The details of a check that failed; empty for another.
#[must_use]
pub fn check_details(check: &FolderCheck) -> String {
    if check.result != FolderCheckResult::Failed {
        return String::new();
    }
    failure_details(check.details.as_deref().unwrap_or_default())
}

/// The details of something about the folder that failed on this computer, in the form every
/// error's have (DESIGN §7.3).
#[must_use]
pub fn failure_details(details: &str) -> String {
    let details = if details.starts_with("Asya Drive error: ") {
        details.to_owned()
    } else {
        format!("Asya Drive error: {}\n{details}", codes::LOCAL_FAILURE)
    };
    details_from_outside(&details)
}

fn dialog(title: &str, body: String) -> DialogView {
    DialogView {
        kind: DialogKind::Folder,
        title: title.to_owned(),
        body,
        cancel: Button::new("Cancel", Action::CloseDialog),
        ..DialogView::default()
    }
}

/// Of files that are only here, in an account that only downloads.
const STAYS_HERE: &str =
    " What is only in this folder stays only here, because this account only downloads.";

/// What becomes of the files a folder already holds.
fn only_here(check: &FolderCheck, service: Service, two_way: bool) -> String {
    if !holds_files(check) {
        String::new()
    } else if two_way {
        format!(
            " What is only in this folder ({} now) is uploaded to {service}{}.",
            held(check),
            if service.is_library {
                ", where everyone who uses this site can see it"
            } else {
                ""
            }
        )
    } else {
        STAYS_HERE.to_owned()
    }
}

/// **Use this folder instead?** (DESIGN §5.2).
#[must_use]
pub fn use_folder(check: &FolderCheck, service: Service, two_way: bool) -> DialogView {
    let files = only_here(check, service, two_way);
    let body = format!(
        "This isn't the folder Asya Drive synced before. Asya Drive will treat it as a new folder \
         and merge it with {service}: nothing on {service} is deleted, and files that differ are \
         both kept. Files deleted since the last sync may come back.{files}"
    );
    DialogView {
        primary: Button::new("Use this folder", Action::ConfirmFolder),
        ..dialog("Use this folder instead?", body)
    }
}

/// **Go on with {path}?** (DESIGN §5.6): the folder lost its marker and holds what `check` counted;
/// `again` when that is another number than the user was asked about.
#[must_use]
pub fn go_on(
    check: &FolderCheck,
    place: &str,
    service: Service,
    two_way: bool,
    again: bool,
) -> DialogView {
    let now = if again {
        format!(
            "Something changed in the folder meanwhile: it holds {} now.",
            held(check)
        )
    } else {
        format!("It holds {} now.", held(check))
    };
    let then = if two_way {
        format!(
            "What was deleted or changed in it since Asya Drive last looked is deleted or changed on \
             {service} too{}; before many files are deleted, Asya Drive asks.",
            if service.is_library {
                ", for everyone who uses this site"
            } else {
                ""
            }
        )
    } else {
        STAYS_HERE.trim_start().to_owned()
    };
    DialogView {
        primary: Button::new("Go on", Action::ConfirmFolder),
        ..dialog(
            &format!("Go on with {place}?"),
            format!(
                "{now} If that looks like the folder you have been syncing, Asya Drive marks it again \
                 and goes on. {then}"
            ),
        )
    }
}

/// The folder chosen instead cannot be used.
#[must_use]
pub fn refused_folder(check: &FolderCheck, home: Option<&str>, service: Service) -> DialogView {
    let title = check.path.as_deref().map_or_else(
        || "Asya Drive can't use this folder".to_owned(),
        |path| format!("Asya Drive can't use {}", place(path, home)),
    );
    DialogView {
        command: check
            .command
            .as_deref()
            .map(crate::text::from_outside)
            .unwrap_or_default(),
        details: check_details(check),
        primary: Button::new("Choose another…", Action::LocateFolder),
        ..dialog(&title, result(check, home, false, service).text)
    }
}

/// **Download again into {path}?** (DESIGN §5.2, §5.6).
#[must_use]
pub fn download_again(path: &str, emptied: bool, service: Service) -> DialogView {
    let body = if emptied {
        format!(
            "Asya Drive downloads your files into {path} again. If you also want them gone from \
             {service}, delete them on {service}'s website."
        )
    } else {
        "Asya Drive creates this folder again and downloads your files into it. If this folder is \
         on a disk that isn't connected, connect it instead."
            .to_owned()
    };
    DialogView {
        careful: true,
        primary: Button::new("Download again", Action::ConfirmFolder),
        ..dialog(&format!("Download again into {path}?"), body)
    }
}

/// **Sync with the new {service}?** (DESIGN §5.2).
#[must_use]
pub fn adopt_drive(
    adoption: &DriveAdoption,
    path: &str,
    service: Service,
    two_way: bool,
) -> DialogView {
    let own = service.own;
    let files = match adoption.files {
        0 => String::new(),
        _ if !two_way => STAYS_HERE.to_owned(),
        1 => format!(" The file in it is uploaded to the new {own}."),
        many => format!(
            " The {} files in it are uploaded to the new {own}.",
            thousands(many)
        ),
    };
    let excluded = if adoption.excluded_folders == 0 {
        String::new()
    } else {
        format!(" Folders you chose not to sync were on the old {own}, so every folder syncs.")
    };
    DialogView {
        careful: true,
        primary: Button::new(&format!("Sync with the new {own}"), Action::ConfirmFolder),
        ..dialog(
            &format!("Sync with the new {own}?"),
            format!(
                "Asya Drive will treat {path} as a new folder and merge it with the new {own}: \
                 nothing is deleted on either side, and files that differ are both kept.{files}\
                 {excluded}"
            ),
        )
    }
}

/// The folder of before can't be taken for a new drive: another one is chosen for it, or that one
/// again, which is then a new folder to Asya Drive (DESIGN §5.2).
#[must_use]
pub fn stuck(path: &str, service: Service, details: &str) -> DialogView {
    let own = service.own;
    DialogView {
        details: failure_details(details),
        primary: Button::new("Choose folder…", Action::LocateFolder),
        ..dialog(
            "Choose the folder to go on with",
            format!(
                "Asya Drive couldn't use {path} with the new {own}: it was moved, copied or \
                 restored, or is another folder now. Choose the folder you want to sync. Your files \
                 stay where they are, and nothing is deleted."
            ),
        )
    }
}

/// **Sync this folder with the new {service}?**: one the user named, for the drive that replaced the
/// account's (DESIGN §5.2).
#[must_use]
pub fn adopt_in_folder(
    check: &FolderCheck,
    home: Option<&str>,
    service: Service,
    two_way: bool,
) -> DialogView {
    let own = service.own;
    let path = check
        .path
        .as_deref()
        .map_or_else(|| "this folder".to_owned(), |path| place(path, home));
    let files = only_here(check, service, two_way);
    DialogView {
        careful: true,
        primary: Button::new("Sync this folder", Action::ConfirmFolder),
        ..dialog(
            &format!("Sync this folder with the new {own}?"),
            format!(
                "Asya Drive will merge {path} with the new {own}: nothing is deleted on either \
                 side, and files that differ are both kept.{files} Files in the folder of before stay \
                 there and no longer sync, if it is another one."
            ),
        )
    }
}

/// **Sync both ways?** for an account that only downloads.
#[must_use]
pub fn ask_both_ways(path: &str, service: Service) -> DialogView {
    DialogView {
        careful: true,
        primary: Button::new("Sync both ways", Action::ConfirmFolder),
        ..dialog(
            "Sync both ways?",
            format!(
                "First both sides are merged: files that are only in {path} are uploaded to \
                 {service}, files that differ are both kept, and nothing is deleted. From then on, \
                 what you change or delete in this folder is changed or deleted on {service} too. \
                 What is deleted there goes to {}.",
                service.bin
            ),
        )
    }
}

/// Asya Drive is busy with the account, and began nothing.
#[must_use]
pub fn busy(service: Service) -> DialogView {
    DialogView {
        cancel: Button::default(),
        primary: Button::new("Close", Action::CloseDialog),
        ..dialog(
            &format!("Asya Drive is still busy with this {}", service.unit),
            super::words::STILL_WORKING.to_owned(),
        )
    }
}

/// Something about the folder went wrong on this computer.
#[must_use]
pub fn failed(details: &str, service: Service) -> DialogView {
    DialogView {
        details: failure_details(details),
        report: true,
        cancel: Button::default(),
        primary: Button::new("Close", Action::CloseDialog),
        ..dialog(
            "Asya Drive couldn't do this",
            format!(
                "Something on this computer failed, and nothing was changed: your files here and on \
                 {service} are as they were. The details below say what it was."
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn check(result: FolderCheckResult) -> FolderCheck {
        FolderCheck {
            check_token: Some("0".repeat(32)),
            ..FolderCheck::new(result)
        }
    }

    fn sized(result: FolderCheckResult, needed: Option<u64>, space: Option<Space>) -> FolderCheck {
        FolderCheck {
            free_bytes: Some(20 * GB),
            needed_bytes: needed,
            space,
            files: (result == FolderCheckResult::Holds).then_some(12),
            ..check(result)
        }
    }

    #[test]
    fn every_result_has_its_line() {
        let line =
            |check: &FolderCheck| super::result(check, Some("/home/ada"), false, Service::ONEDRIVE);
        assert_eq!(line(&check(FolderCheckResult::New)).look, Look::Plain);
        assert_eq!(line(&check(FolderCheckResult::Empty)).look, Look::Good);
        let holds = line(&FolderCheck {
            files: Some(1204),
            ..check(FolderCheckResult::Holds)
        });
        assert_eq!(holds.look, Look::Warning);
        assert!(
            holds
                .text
                .starts_with("This folder already holds 1,204 files.")
        );
        assert!(
            holds
                .text
                .ends_with("What is only here is uploaded to OneDrive."),
            "what starting does to these files is said before"
        );
        let more = line(&FolderCheck {
            files: Some(100_000),
            more: Some(true),
            ..check(FolderCheckResult::Holds)
        });
        assert!(more.text.contains("more than 100,000 files"));
        let folders = line(&FolderCheck {
            files: Some(0),
            folders: Some(3),
            ..check(FolderCheckResult::Holds)
        });
        assert_eq!(folders.look, Look::Plain);
        let linked = line(&FolderCheck {
            link_to: Some("/home/ada/Disk".to_owned()),
            ..check(FolderCheckResult::Empty)
        });
        assert!(
            linked
                .text
                .starts_with("This is a link to \u{2068}~/Disk\u{2069}; Asya Drive will use")
        );
        assert_eq!(line(&check(FolderCheckResult::Failed)).look, Look::Error);
        assert_eq!(line(&check(FolderCheckResult::Unknown)).look, Look::Error);
    }

    #[test]
    fn space_decides_only_where_it_is_certain() {
        use FolderCheckResult::{Empty, Holds};
        let unknown = sized(Empty, None, None);
        assert!(
            super::space(&unknown, None, Service::ONEDRIVE)
                .text
                .contains("isn't known yet. 20 GB is free")
        );
        assert!(usable(&unknown));
        let fits = sized(Empty, Some(4 * GB), Some(Space::Fits));
        assert_eq!(
            super::space(&fits, None, Service::ONEDRIVE),
            Line::new(Look::Plain, "Downloads 4 GB · 20 GB free on this disk")
        );
        let tight = sized(Holds, Some(19 * GB), Some(Space::Tight));
        assert_eq!(
            super::space(&tight, None, Service::ONEDRIVE),
            Line::new(
                Look::Warning,
                "Downloads up to 19 GB, which leaves only 1 GB free on this disk."
            )
        );
        let small = sized(Empty, Some(30 * GB), Some(Space::TooSmall));
        let line = super::space(&small, None, Service::ONEDRIVE);
        assert_eq!(line.look, Look::Warning);
        assert!(
            line.text
                .ends_with("You can leave folders out in the next step.")
        );
        assert!(usable(&small), "folders can be left out");
        // Most of it may be there already.
        let small = sized(Holds, Some(30 * GB), Some(Space::TooSmall));
        assert_eq!(
            super::space(&small, None, Service::ONEDRIVE).look,
            Look::Warning
        );
        assert!(usable(&small));
        let refused = FolderCheck {
            free_bytes: Some(GB),
            ..FolderCheck::refused(FolderRefusal::Home)
        };
        assert_eq!(
            super::space(&refused, None, Service::ONEDRIVE),
            Line::default()
        );
        assert!(!usable(&refused));
        assert!(!usable(&FolderCheck::new(Empty)), "nothing to send back");
    }

    #[test]
    fn every_refusal_says_why() {
        let mut said = std::collections::HashSet::new();
        for reason in [
            FolderRefusal::NotFullPath,
            FolderRefusal::UnusablePath,
            FolderRefusal::OutsideSandbox,
            FolderRefusal::Home,
            FolderRefusal::ContainsHome,
            FolderRefusal::OwnData,
            FolderRefusal::Keys,
            FolderRefusal::Trash,
            FolderRefusal::Settings,
            FolderRefusal::Programs,
            FolderRefusal::Hidden,
            FolderRefusal::Temporary,
            FolderRefusal::AlreadySynced,
            FolderRefusal::InsideOther,
            FolderRefusal::ContainsOther,
            FolderRefusal::AFile,
            FolderRefusal::RemoteFileSystem,
            FolderRefusal::UnsuitableFileSystem,
            FolderRefusal::NotYours,
            FolderRefusal::OthersAbove,
            FolderRefusal::OthersCanWrite,
            FolderRefusal::NotWritable,
            FolderRefusal::NoTrash,
            FolderRefusal::TrashOutOfReach,
            FolderRefusal::DeadLink,
            FolderRefusal::ForeignMarker,
            FolderRefusal::AnotherDisk,
            FolderRefusal::Unknown,
        ] {
            let text = refusal(&FolderCheck::refused(reason), Service::ONEDRIVE);
            assert!(said.insert(text.clone()), "{reason:?} says {text} again");
        }
        let named = FolderCheck {
            account_name: Some("Work\u{202E}".to_owned()),
            ..FolderCheck::refused(FolderRefusal::InsideOther)
        };
        assert_eq!(
            refusal(&named, Service::ONEDRIVE),
            "This folder is inside the folder of \u{2068}Work\\u{202E}\u{2069}."
        );
        for reason in [FolderRefusal::NoTrash, FolderRefusal::OutsideSandbox] {
            let with = FolderCheck {
                command: Some("sudo true".to_owned()),
                ..FolderCheck::refused(reason)
            };
            assert!(
                refusal(&with, Service::ONEDRIVE).ends_with("then try again:"),
                "{reason:?}"
            );
        }
    }

    /// Another drive, with this many files here and folders left out.
    fn adoption(files: u64, excluded_folders: u64) -> DriveAdoption {
        DriveAdoption {
            files,
            excluded_folders,
            drive_token: "0".repeat(32),
            drive: None,
        }
    }

    #[test]
    fn the_dialogs_say_what_happens_to_the_files() {
        let view = use_folder(
            &FolderCheck {
                files: Some(1),
                ..check(FolderCheckResult::Holds)
            },
            Service::ONEDRIVE,
            true,
        );
        assert!(view.body.ends_with("(1 file now) is uploaded to OneDrive."));
        assert!(
            !use_folder(&check(FolderCheckResult::Empty), Service::ONEDRIVE, true)
                .body
                .contains("uploaded")
        );
        let view = download_again("~/OneDrive", false, Service::ONEDRIVE);
        assert!(view.careful, "the focus starts on Cancel");
        assert!(view.body.contains("connect it instead"));
        assert!(
            download_again("~/OneDrive", true, Service::ONEDRIVE)
                .body
                .contains("OneDrive's website")
        );
        let body = |files, excluded| {
            adopt_drive(
                &adoption(files, excluded),
                "~/OneDrive",
                Service::ONEDRIVE,
                true,
            )
            .body
        };
        assert!(body(1200, 1).contains("1,200 files") && body(1200, 1).contains("every folder"));
        assert!(body(1200, 0).contains("are uploaded to the new OneDrive"));
        assert!(body(1, 0).contains("is uploaded to the new OneDrive"));
        assert!(body(0, 0).ends_with("both kept."));
        let one_way = adopt_drive(&adoption(3, 0), "~/OneDrive", Service::ONEDRIVE, false).body;
        assert!(one_way.contains("only downloads") && !one_way.contains("uploaded"));
        assert_eq!(
            failure_details("disk\u{202E}"),
            "Asya Drive error: local_failure\ndisk\\u{202E}"
        );
    }

    #[test]
    fn starting_says_what_a_deletion_does_on_both_sides() {
        let text = both_ways(Service::ONEDRIVE);
        assert!(text.contains("change or delete in this folder"));
        assert!(text.contains("the OneDrive recycle bin"));
        assert!(text.contains(HERE.trash_here));
        assert!(both_ways(Service::GOOGLE_DRIVE).contains("goes to the trash on Google Drive;"));
    }

    #[test]
    fn a_folder_that_cannot_go_on_says_the_way_out() {
        let view = stuck("~/Files", Service::GOOGLE_DRIVE, "moved\u{202E}");
        assert!(view.body.contains("~/Files") && view.body.contains("nothing is deleted"));
        assert_eq!(view.primary.action, Some(Action::LocateFolder));
        assert!(view.details.ends_with("moved\\u{202E}"));
        let check = FolderCheck {
            path: Some("/home/ada/New".to_owned()),
            files: Some(12),
            ..check(FolderCheckResult::Holds)
        };
        let view = adopt_in_folder(&check, Some("/home/ada"), Service::GOOGLE_DRIVE, true);
        assert!(view.careful && view.body.contains("~/New") && view.body.contains("12 files now"));
    }

    #[test]
    fn both_ways_is_asked_with_what_a_deletion_does() {
        let view = ask_both_ways("~/Google Drive", Service::GOOGLE_DRIVE);
        assert!(view.careful, "the focus starts on Cancel");
        assert!(view.body.contains("deleted on Google Drive too"));
    }

    /// An unknown service has no name that could stand after "your".
    #[test]
    fn a_service_without_a_name_reads_well() {
        let unknown = Service::UNKNOWN;
        assert_eq!(
            about(unknown, false),
            "Asya Drive keeps a copy of your cloud drive in this folder."
        );
        let view = adopt_drive(&adoption(3, 0), "~/Cloud", unknown, true);
        assert_eq!(view.title, "Sync with the new cloud drive?");
        assert!(view.body.contains("uploaded to the new cloud drive."));
    }

    #[test]
    fn a_refused_folder_offers_another() {
        let view = refused_folder(
            &FolderCheck {
                path: Some("/mnt/disk".to_owned()),
                command: Some("sudo true".to_owned()),
                ..FolderCheck::refused(FolderRefusal::NoTrash)
            },
            None,
            Service::ONEDRIVE,
        );
        assert_eq!(view.title, "Asya Drive can't use \u{2068}/mnt/disk\u{2069}");
        assert_eq!(view.command, "sudo true");
        assert_eq!(view.primary.action, Some(Action::LocateFolder));
    }

    /// Files that download when they are opened need no space now, whatever the size of the drive; and that is
    /// named where everything doesn't fit.
    #[test]
    fn files_that_download_when_opened_take_no_space() {
        use asya_drive_ipc::types::{WhenOpened, WhenOpenedResult};

        let small = FolderCheck {
            when_opened: Some(WhenOpened::new(WhenOpenedResult::Possible)),
            ..sized(
                FolderCheckResult::Holds,
                Some(300 * GB),
                Some(Space::TooSmall),
            )
        };
        let line = super::space(&small, Some(FilesMode::WhenOpened), Service::ONEDRIVE);
        assert_eq!(line.look, Look::Plain);
        assert_eq!(
            line.text,
            "Takes almost no space now · 20 GB free on this disk"
        );
        let instead = "Or let files download when you open them.";
        let line = super::space(&small, Some(FilesMode::Everything), Service::ONEDRIVE);
        assert!(line.text.ends_with(instead), "{}", line.text);
        let stays = "Files that are in it already stay on this computer.";
        let result = |opened| super::result(&small, None, opened, Service::ONEDRIVE).text;
        assert!(result(true).ends_with(stays) && !result(false).contains(stays));
        assert_eq!(
            about(Service::ONEDRIVE, true),
            "Your OneDrive shows up in this folder."
        );
    }
}

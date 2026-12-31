//! The words of what does not sync: the page "Files that can't sync" (DESIGN §10.6) and the banners
//! that lead to it (§5.3). Pure functions, as [`super::words`].
//!
//! Every group is a row of `GROUPS` and every reason one of `REASONS`: a kind the background
//! service learns to tell is one more row here, and nothing else changes. In their texts
//! `{service}` stands for the name of the account's service.

use asya_drive_ipc::types::{
    AccountState, IssueCount, IssueGroup, IssueItem, IssueReason, IssueSection, SyncIssues,
    SyncRootStatus, TrashProblem, is_relative_path,
};

use super::{
    files,
    format::{Clock, Rounding, size, wait_end},
    service::Service,
    states::{TRASH_WORTH_NAMING, counted},
    view::{Action, BannerView, BannersView, Button, ListRow, RowKind, Tone},
};
use crate::text::{details_from_outside, from_outside, isolated};

const TRIANGLE: &str = "triangle-exclamation-point";

/// The banners with room on the page; the rest are links.
const BANNERS: usize = 2;

/// The sections of the page in their order, with their headings.
pub const SECTIONS: [(IssueSection, &str); 3] = [
    (IssueSection::Fix, "To fix"),
    (IssueSection::Waiting, "Waiting"),
    (IssueSection::Info, "Good to know"),
];

/// What the button of a group does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupButton {
    /// **Try again**.
    Retry,
    /// **Got it**: the user has read it.
    Read,
    /// **Leave them here**: they are to stay on this computer only.
    Leave,
    /// **Bring back all links**: the links to documents that were deleted here are made again.
    BringBack,
    /// **Restore all**: the documents are taken out of the drive's trash.
    Restore,
}

impl GroupButton {
    const fn text(self) -> &'static str {
        match self {
            Self::Retry => "Try again",
            Self::Read => "Got it",
            Self::Leave => "Leave them here",
            Self::BringBack => "Bring back all links",
            Self::Restore => "Restore all",
        }
    }
}

/// The words of a group.
#[derive(Debug, Clone, Copy)]
struct Group {
    of: IssueGroup,
    /// Its title after the count, for one file and for several.
    title: [&'static str; 2],
    /// What happens to the files, and what to do.
    sentence: &'static str,
    /// Its button in every section; a group that waited too long gets **Try again** by itself.
    button: Option<GroupButton>,
}

const fn group(group: IssueGroup, title: [&'static str; 2], sentence: &'static str) -> Group {
    Group {
        of: group,
        title,
        sentence,
        button: None,
    }
}

/// Every group of DESIGN §10.6; the background service gives them in the order they show in.
const GROUPS: &[Group] = &[
    group(
        IssueGroup::RenameHere,
        [
            "name to change on this computer",
            "names to change on this computer",
        ],
        "{Service} can't take these names, or has something else there with the same name, so the \
         files are only on this computer. Rename them, and they sync.",
    ),
    group(
        IssueGroup::LikeUnsynced,
        [
            "folder shares its name with a folder you don't sync",
            "folders share a name with a folder you don't sync",
        ],
        "They are only on this computer. Rename them, and they sync.",
    ),
    Group {
        button: Some(GroupButton::Leave),
        ..group(
            IssueGroup::OnlyHere,
            [
                "file is only on this computer",
                "files are only on this computer",
            ],
            "They are in folders you chose not to sync. Move them elsewhere to sync them.",
        )
    },
    group(
        IssueGroup::StaysHere,
        [
            "file stayed in a folder you don't sync",
            "files stayed in folders you don't sync",
        ],
        "Changes only come from {service}, so these files weren't uploaded and are only on this \
         computer. Move them elsewhere if you need them.",
    ),
    group(
        IssueGroup::NotCompared,
        ["file couldn't be compared", "files couldn't be compared"],
        "They are in folders you chose not to sync. {Service} has a file of the same name but doesn't \
         say whether it is the same, so they weren't removed. Delete them yourself if you don't need \
         them.",
    ),
    group(
        IssueGroup::OnlineUnknown,
        [
            "online-only file isn't known on {service}",
            "online-only files aren't known on {service}",
        ],
        "They look like files that are online only, but Asya Drive doesn't know of which files on \
         {service}, such as copies made by another program. They hold no content and aren't uploaded. \
         Delete them if you don't need them.",
    ),
    group(
        IssueGroup::OnlineGone,
        [
            "online-only file is no longer on {service}",
            "online-only files are no longer on {service}",
        ],
        "What is in them can't be downloaded any more: they were deleted on {service}, or moved there \
         into a folder you chose not to sync. Restore them from {bin}, or move them back, and they open \
         again. If you don't need them, delete them here.",
    ),
    group(
        IssueGroup::TooLarge,
        ["file is too large", "files are too large"],
        "They are larger than {service} takes, so they stay on this computer only.",
    ),
    group(
        IssueGroup::NoPermission,
        [
            "change {service} doesn't allow",
            "changes {service} doesn't allow",
        ],
        "You can't change these files on {service}. Your versions stay on this computer.",
    ),
    Group {
        button: Some(GroupButton::Retry),
        ..group(
            IssueGroup::UploadPermission,
            [
                "large file needs a permission",
                "large files need a permission",
            ],
            // While it is not known who can give it (DESIGN §22.12): the user, an administrator, or nobody.
            // `libraries::uploads` has the words for each.
            "Files over 250 MB need a permission Asya Drive doesn't have. Until then your changes to them \
             are only on this computer.",
        )
    },
    Group {
        button: Some(GroupButton::Retry),
        ..group(
            IssueGroup::Refused,
            ["file {service} won't sync", "files {service} won't sync"],
            "Each file says why, and where its newest version is.",
        )
    },
    group(
        IssueGroup::Locked,
        [
            "file is locked on {service}",
            "files are locked on {service}",
        ],
        "Someone has them open or checked out. Your changes stay on this computer until then.",
    ),
    group(
        IssueGroup::Quota,
        [
            "file waits for space on {service}",
            "files wait for space on {service}",
        ],
        "They're safe on this computer, and are uploaded once there is space.",
    ),
    group(
        IssueGroup::Links,
        ["link isn't synced", "links aren't synced"],
        "The files they point to aren't affected.",
    ),
    group(
        IssueGroup::Special,
        ["system file isn't synced", "system files aren't synced"],
        "Sockets, pipes, and folders such as lost+found.",
    ),
    group(
        IssueGroup::RenameThere,
        [
            "name to change on {service}",
            "names to change on {service}",
        ],
        "This computer can't take these names, so the files are only on {service}. Rename them \
         there, and they sync.",
    ),
    group(
        IssueGroup::NameTakenHere,
        ["file is in the way", "files are in the way"],
        "Something that doesn't sync, such as a link, has the name of a file on {service}. Move it \
         away, and the file comes.",
    ),
    group(
        IssueGroup::Unreadable,
        [
            "file or folder can't be read",
            "files or folders can't be read",
        ],
        "You don't have permission to read them, or the disk reported an error. Nothing in them \
         counts as deleted.",
    ),
    group(
        IssueGroup::NotAsListed,
        [
            "file doesn't arrive complete",
            "files don't arrive complete",
        ],
        "What arrives from {service} isn't the file it lists, so Asya Drive didn't keep it. Open \
         these files on {service}. Asya Drive tries again when they change.",
    ),
    group(
        IssueGroup::StillHere,
        [
            "file couldn't be removed or replaced",
            "files couldn't be removed or replaced",
        ],
        "They were left in place; delete them yourself if you don't need them.",
    ),
    Group {
        button: Some(GroupButton::Read),
        ..group(
            IssueGroup::ChangedInTrash,
            [
                "file was changed as it went to {trash}",
                "files were changed as they went to {trash}",
            ],
            "Your last change to them may be only in {trash}. Restore them from there if you need \
             them.",
        )
    },
    Group {
        button: Some(GroupButton::Read),
        ..group(
            IssueGroup::Overtaken,
            [
                "file changed in two places at the same moment",
                "files changed in two places at the same moment",
            ],
            "Your version from this computer is in place. The other one is in the file's version history \
             on {service}, which usually keeps it for 30 days.",
        )
    },
    Group {
        button: Some(GroupButton::Read),
        ..group(
            IssueGroup::TookAlong,
            [
                "file went to the trash with its folder",
                "files went to the trash with their folder",
            ],
            "Someone added them while the folder was being deleted. They are in {bin} for {days} days; \
             restore them there if you need them.",
        )
    },
    Group {
        button: Some(GroupButton::BringBack),
        ..group(
            IssueGroup::LinkDeleted,
            [
                "link to a Google document was deleted here",
                "links to Google documents were deleted here",
            ],
            "The documents are still on {service}. Nothing of them is on this computer, so Asya Drive \
             asks before it moves them to the trash there, where they stay for 30 days.",
        )
    },
    Group {
        button: Some(GroupButton::Restore),
        ..group(
            IssueGroup::LinkInTrash,
            [
                "link opens a document that is in {bin}",
                "links open documents that are in {bin}",
            ],
            "{Company} deletes them there for good after 30 days. Restore a document to keep it: that \
             also restores its folder, with everything that went to the trash with it. If you don't need \
             it any more, delete the link.",
        )
    },
    Group {
        button: Some(GroupButton::Leave),
        ..group(
            IssueGroup::LeftDrive,
            [
                "file is no longer in {drive}",
                "files are no longer in {drive}",
            ],
            "Your copies stay here and no longer sync. Delete them if you don't need them.",
        )
    },
    group(
        IssueGroup::InUse,
        [
            "file is open in another program",
            "files are open in another program",
        ],
        "They sync once they are saved and closed.",
    ),
    group(
        IssueGroup::TryLater,
        [
            "file isn't ready on {service}",
            "files aren't ready on {service}",
        ],
        "They can't be downloaded from {service} yet. Asya Drive tries again {retry}.",
    ),
    group(
        IssueGroup::LivePhoto,
        [
            "Live Photo has only the still picture here",
            "Live Photos have only the still picture here",
        ],
        "Only that part comes from {service}. The moving part is only there, so don't delete the \
         photos if you want to keep it.",
    ),
    group(
        IssueGroup::AsServed,
        [
            "file differs from what {service} stores",
            "files differ from what {service} stores",
        ],
        "Some files change as they are sent from {service}, protected Office files for example. They \
         open as usual. If you edit one here, Asya Drive keeps your version as a second copy and \
         leaves the one on {service} alone.",
    ),
    group(
        IssueGroup::NotSupported,
        [
            "shared folder or notebook isn't synced",
            "shared folders and notebooks aren't synced",
        ],
        "Asya Drive doesn't sync these yet. They stay on {service} as they are.",
    ),
    group(
        IssueGroup::NoPlace,
        [
            "item has no place on {service}",
            "items have no place on {service}",
        ],
        "The list from {service} doesn't say where they belong, so Asya Drive leaves them alone.",
    ),
    group(
        IssueGroup::OtherDisk,
        ["folder is on another disk", "folders are on another disk"],
        "Another disk or a Btrfs subvolume begins there. Asya Drive syncs only the disk your folder \
         is on.",
    ),
    Group {
        button: Some(GroupButton::Read),
        ..group(
            IssueGroup::MaybeOvertaken,
            [
                "file may have changed at the same moment",
                "files may have changed at the same moment",
            ],
            "Your version is in place. If something is missing in one, look at its version history on \
             {service}.",
        )
    },
    group(
        IssueGroup::NotOffered,
        ["file can't be downloaded", "files can't be downloaded"],
        "Their owners don't allow it. You can open them on {service}.",
    ),
    group(
        IssueGroup::HiddenContents,
        [
            "folder doesn't show what's in it",
            "folders don't show what's in them",
        ],
        "You don't have access to their contents. Asya Drive leaves these folders alone.",
    ),
    group(
        IssueGroup::SeveralFolders,
        [
            "item is in several folders on {service}",
            "items are in several folders on {service}",
        ],
        "Each is shown in one folder here. An edit counts in all of them. To move or delete one, use \
         {service}; if you do it here, Asya Drive puts it back.",
    ),
    group(
        IssueGroup::LinkCopy,
        ["link is a copy", "links are copies"],
        "They open the same document as the first link. Renaming, moving or deleting a copy changes \
         nothing on {service}.",
    ),
    group(
        IssueGroup::Documents,
        [
            "Google document opens in the browser",
            "Google documents open in the browser",
        ],
        "They have no file to download, so this folder holds a link to each. You can move and rename a \
         link. If you delete one, Asya Drive asks before the document goes to {bin}.",
    ),
    group(
        IssueGroup::Encrypted,
        [
            "encrypted file opens only in the browser",
            "encrypted files open only in the browser",
        ],
        "Your organisation encrypts them, and only {Company}'s website can open them. This folder \
         holds a link to each.",
    ),
];

/// The groups that mean something else in a Google account.
const GOOGLES: &[Group] = &[
    group(
        IssueGroup::TryLater,
        [
            "file can't be downloaded now",
            "files can't be downloaded now",
        ],
        "{Service} doesn't give them at the moment, usually because too many people downloaded them \
         lately. Asya Drive tries again {retry}.",
    ),
    group(
        IssueGroup::NotSupported,
        ["shortcut isn't synced", "shortcuts aren't synced"],
        "Asya Drive doesn't follow shortcuts. What they point to isn't affected.",
    ),
];

/// The groups that only a library has, or that mean something else there (DESIGN §22.7, §22.8).
const LIBRARIES: &[Group] = &[
    Group {
        button: Some(GroupButton::Leave),
        ..group(
            IssueGroup::NoAccess,
            [
                "file you can't open any more",
                "files you can't open any more",
            ],
            "{Service} no longer shows them to you. Your copies stay here and no longer sync.",
        )
    },
    Group {
        button: Some(GroupButton::Leave),
        ..group(
            IssueGroup::ReadOnlyHere,
            [
                "change stays on this computer",
                "changes stay on this computer",
            ],
            "This library can only be read here. Where the library has a newer version, it is beside yours. \
             Upload yours on the site to hand it in.",
        )
    },
    Group {
        button: Some(GroupButton::Read),
        ..group(
            IssueGroup::CheckedOutThere,
            [
                "file is still checked out on the site",
                "files are still checked out on the site",
            ],
            "They were uploaded, but nobody else sees them before they are checked in. Open the library and check \
             them in.",
        )
    },
    group(
        IssueGroup::NoPermission,
        [
            "change {service} doesn't allow",
            "changes {service} doesn't allow",
        ],
        "You can't change these files in this library. Your versions stay on this computer.",
    ),
];

/// A group a newer background service tells of.
const UNKNOWN: Group = group(
    IssueGroup::Unknown,
    ["file doesn't sync", "files don't sync"],
    "The background service is newer than this window, which can't say why. Close this window and \
     open it again.",
);

/// Why one file of a group with several reasons does not sync.
const REASONS: &[(IssueReason, &str)] = &[
    (
        IssueReason::Name,
        "The name can't be used on this computer.",
    ),
    (
        IssueReason::Slash,
        "The name has a /, which separates folders on {system}. Rename it on {service}.",
    ),
    (
        IssueReason::Empty,
        "The name is empty. Rename it on {service}.",
    ),
    (
        IssueReason::Dots,
        "{system} uses this name for folders. Rename it on {service}.",
    ),
    (
        IssueReason::Nul,
        "The name has a character no file can have. Rename it on {service}.",
    ),
    (
        IssueReason::TooLong,
        "The name is too long for {system}. Rename it on {service}.",
    ),
    (
        IssueReason::SameName,
        "Another item in this folder has the same name. Rename one of them on {service}.",
    ),
    (
        IssueReason::SameNameAsLink,
        "The link to a document of the same name is called this too. Rename one of them on {service}.",
    ),
    (
        IssueReason::PathTooLong,
        "The folder path is too long for {system}. Move it higher up on {service}.",
    ),
    (
        IssueReason::TrashRefused,
        "It couldn't be moved to {trash}. Delete it yourself if you meant to.",
    ),
    (
        IssueReason::HoldsUnsynced,
        "This folder holds files that don't sync.",
    ),
    (IssueReason::Folder, "It isn't said which folder it is in."),
    (
        IssueReason::FolderMissing,
        "The folder it is in was never listed, or was deleted.",
    ),
    (
        IssueReason::Loop,
        "The folders above it contain each other.",
    ),
    (IssueReason::TooDeep, "It is too many folders deep."),
    (IssueReason::OtherDrive, "It is in another drive."),
    (
        IssueReason::NotRestored,
        "{Service} didn't restore this document. Open its trash and restore it there.",
    ),
    (
        IssueReason::MalwareThere,
        "{Company} says it holds {malware}, so it wasn't downloaded. If there is a copy here, it is an \
         older version.",
    ),
    (
        IssueReason::MalwareHere,
        "{Company} says it holds {malware} and didn't take it. It, or your last change to it, is only \
         on this computer.",
    ),
];

fn words(group: IssueGroup, service: Service) -> &'static Group {
    let own = if service.is_google { GOOGLES } else { &[] };
    let others = if service.is_library { LIBRARIES } else { &[] };
    own.iter()
        .chain(others)
        .chain(GROUPS)
        // What only a library has is told in its words also where nobody can say which service it is.
        .chain(LIBRARIES)
        .find(|words| words.of == group)
        .unwrap_or(&UNKNOWN)
}

/// The user said **Leave them here**, and no file has joined since.
fn left_here(count: &IssueCount) -> bool {
    matches!(
        count.group,
        IssueGroup::OnlyHere | IssueGroup::NoAccess | IssueGroup::ReadOnlyHere
    ) && !count.news
}

/// The section a group is shown in: one this version does not know is only to be known of, and so are
/// files the user wants to stay as they are.
#[must_use]
pub fn section(count: &IssueCount) -> IssueSection {
    match count.section {
        IssueSection::Fix if left_here(count) => IssueSection::Info,
        IssueSection::Unknown => IssueSection::Info,
        known => known,
    }
}

/// A group and the section the background service counts it in: a group can be in two.
pub type Place = (IssueGroup, IssueSection);

/// What names a group's row.
#[must_use]
pub fn group_key((group, section): Place) -> String {
    format!("group {group:?} {section:?}")
}

/// What a group is called, with its count.
#[must_use]
pub fn title(count: &IssueCount, service: Service) -> String {
    let [one, many] = words(count.group, service).title;
    service.fill(&counted(count.count, one, many))
}

/// What happens to the files of a group, and what to do.
#[must_use]
pub fn sentence(count: &IssueCount, service: Service, clock: &dyn Clock) -> String {
    let retry = count.retry_at.map_or_else(
        || "by itself".to_owned(),
        |at| format!("at {}", wait_end(at, clock)),
    );
    let text = service
        .fill(words(count.group, service).sentence)
        .replace("{retry}", &retry);
    if aged(count) {
        format!("For more than a day now. {text}")
    } else {
        text
    }
}

/// Whether the group is of files that waited too long, which moves them to **To fix**.
fn aged(count: &IssueCount) -> bool {
    count.section == IssueSection::Fix
        && matches!(
            count.group,
            IssueGroup::InUse | IssueGroup::TryLater | IssueGroup::Locked
        )
}

/// The button of a group, if it has one. An account whose changes only come from the drive (not
/// `two_way`) changes nothing there.
#[must_use]
pub fn button(count: &IssueCount, two_way: bool) -> Option<GroupButton> {
    if left_here(count) {
        return None;
    }
    // Which service it is changes no button.
    words(count.group, Service::UNKNOWN)
        .button
        .filter(|button| two_way || *button != GroupButton::Restore)
        .or(aged(count).then_some(GroupButton::Retry))
}

/// The buttons of a group beside [`button`].
#[must_use]
pub fn group_more(count: &IssueCount, two_way: bool, service: Service) -> Vec<Button> {
    match count.group {
        IssueGroup::LinkDeleted if two_way => {
            vec![Button::new("Move all to trash…", Action::BinDocuments)]
        }
        IssueGroup::LinkInTrash | IssueGroup::TookAlong if service.is_google => vec![Button::new(
            &service.fill("Open {service}'s trash"),
            Action::SeeWebTrash,
        )],
        IssueGroup::ReadOnlyHere | IssueGroup::CheckedOutThere => {
            vec![Button::new("Open in the browser", Action::OpenSite)]
        }
        _ => Vec::new(),
    }
}

/// Whether the files of a group can be asked for: the background service takes no name that this
/// version does not know.
#[must_use]
pub fn opens(count: &IssueCount) -> bool {
    count.group != IssueGroup::Unknown && count.section != IssueSection::Unknown
}

/// How a group or a file stands on the page.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stands {
    /// Its files, or its details, show.
    pub opened: bool,
    /// What its buttons ask for is being done.
    pub busy: bool,
    /// Changes go both ways.
    pub two_way: bool,
}

/// The row of a group.
#[must_use]
pub fn group_row(
    count: &IssueCount,
    stands: Stands,
    service: Service,
    clock: &dyn Clock,
) -> ListRow {
    let Stands {
        opened,
        busy,
        two_way,
    } = stands;
    let title = title(count, service);
    let text = sentence(count, service, clock);
    ListRow {
        key: group_key((count.group, count.section)),
        kind: RowKind::Group,
        spoken: format!("{title}. {text}"),
        title,
        text,
        opened,
        opens: opens(count),
        button: button(count, two_way)
            .map(|button| named(button.text()).busy(busy))
            .unwrap_or_default(),
        more: group_more(count, two_way, service)
            .into_iter()
            .map(|button| {
                let changes = button.action == Some(Action::BinDocuments);
                button.busy(busy && changes)
            })
            .collect(),
        ..ListRow::default()
    }
}

/// A button whose row says what it is for.
pub(super) fn named(text: &str) -> Button {
    Button {
        text: text.to_owned(),
        ..Button::default()
    }
}

/// What names a file's row.
#[must_use]
pub fn file_key(id: &str) -> String {
    format!("file {id}")
}

/// The path of a file inside the sync folder, when the file manager can show it.
#[must_use]
pub fn file_path(group: IssueGroup, item: &IssueItem) -> Option<String> {
    // At the old place of a file that went to the trash is another one, or none.
    if !item.local || group == IssueGroup::ChangedInTrash {
        return None;
    }
    let path = if item.folder.is_empty() {
        item.name.clone()
    } else {
        format!("{}/{}", item.folder, item.name)
    };
    is_relative_path(&path).then_some(path)
}

/// The folder a file is in, as a line of its own.
#[must_use]
pub fn folder(folder: &str) -> String {
    if folder.is_empty() {
        "Top level".to_owned()
    } else {
        from_outside(folder)
    }
}

fn reason(group: IssueGroup, item: &IssueItem, service: Service) -> String {
    if group == IssueGroup::ChangedInTrash {
        return service.fill(if item.trashed.is_some() {
            "In {trash}:"
        } else {
            "It couldn't be looked at in {trash}."
        });
    }
    // Others with its name were counted.
    if let (Some(IssueReason::SameName), Some(count)) = (item.reason, item.same_name)
        && count > 1
    {
        return service.fill(&format!(
            "{} in this folder have this name. {{system}} allows only one. Rename them on {{service}}.",
            counted(count, "item", "items")
        ));
    }
    let of_its_own = match (group, item.reason) {
        (IssueGroup::LeftDrive, Some(IssueReason::Gone)) => {
            "It was deleted there for good, or you no longer have access to it."
        }
        (IssueGroup::LeftDrive, None) => {
            "It still exists on {service}, but not among your files there."
        }
        (IssueGroup::LinkCopy, Some(IssueReason::Gone)) => {
            "The document this link opens is no longer on {service}."
        }
        (IssueGroup::Refused, None) => {
            "{Service} didn't accept it, so your change to it is only on this computer."
        }
        _ => "",
    };
    if !of_its_own.is_empty() {
        return service.fill(of_its_own);
    }
    REASONS
        .iter()
        .find(|(reason, _)| Some(*reason) == item.reason)
        .map(|(_, text)| service.fill(text))
        .unwrap_or_default()
}

/// Whether the drive's page of the file, or of its folder where the name is the matter, helps with it.
const fn helps_on_web(group: IssueGroup) -> bool {
    matches!(
        group,
        IssueGroup::RenameThere
            | IssueGroup::Overtaken
            | IssueGroup::MaybeOvertaken
            | IssueGroup::LeftDrive
            | IssueGroup::LinkDeleted
            | IssueGroup::LinkInTrash
            | IssueGroup::LinkCopy
            | IssueGroup::NotOffered
            | IssueGroup::SeveralFolders
            | IssueGroup::HiddenContents
            | IssueGroup::Refused
            | IssueGroup::Documents
            | IssueGroup::Encrypted
            | IssueGroup::NotSupported
            | IssueGroup::TryLater
            | IssueGroup::NoPermission
            | IssueGroup::NotAsListed
    )
}

/// What can be done with one file, the button it is most about first.
#[must_use]
pub fn file_buttons(
    group: IssueGroup,
    item: &IssueItem,
    two_way: bool,
    service: Service,
) -> (Option<Action>, Vec<Button>) {
    // Without its id on the drive nothing can be asked for it.
    if item.item.is_none() {
        return (None, Vec::new());
    }
    let main = match group {
        IssueGroup::LinkDeleted => Some(Action::BringBackLink),
        IssueGroup::LinkInTrash if two_way && item.reason != Some(IssueReason::NotRestored) => {
            Some(Action::RestoreDocument)
        }
        _ => None,
    };
    let mut more = Vec::new();
    if group == IssueGroup::LinkDeleted && two_way {
        more.push(Button::new("Move document to trash", Action::BinDocument));
    }
    if service.is_google && helps_on_web(group) && item.reason != Some(IssueReason::Gone) {
        more.push(Button::new(
            &service.fill("Open on {service}"),
            Action::SeeOnWeb,
        ));
    }
    (main, more)
}

/// The row of a file.
#[must_use]
pub fn file_row(group: IssueGroup, item: &IssueItem, stands: Stands, service: Service) -> ListRow {
    let details = stands.opened;
    let text = folder(&item.folder);
    let reason = reason(group, item, service);
    let path = item
        .trashed
        .as_deref()
        .map(from_outside)
        .unwrap_or_default();
    let known = item
        .detail
        .as_deref()
        .filter(|text| !text.trim().is_empty());
    let (main, more) = file_buttons(group, item, stands.two_way, service);
    let main = match main {
        Some(action @ Action::BringBackLink) => Button::new("Bring back link", action),
        Some(action) => Button::new("Restore document", action),
        None => Button::default(),
    };
    let name = isolated(&item.name);
    let spoken = [&name, &text, &reason, &path]
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    ListRow {
        key: file_key(&item.id),
        kind: RowKind::File,
        icon: "file",
        title: from_outside(&item.name),
        text,
        reason,
        spoken,
        opened: details,
        opens: known.is_some(),
        shows: file_path(group, item).is_some(),
        path,
        details: known
            .filter(|_| details)
            .map(details_from_outside)
            .unwrap_or_default(),
        button: main.busy(stands.busy),
        more: more
            .into_iter()
            .map(|button| {
                let changes = button.action == Some(Action::BinDocument);
                button.busy(stands.busy && changes)
            })
            .collect(),
        ..ListRow::default()
    }
}

/// How many files the wanted groups hold.
fn count(issues: &SyncIssues, wanted: impl Fn(&IssueCount) -> bool) -> u64 {
    issues
        .groups
        .iter()
        .filter(|count| wanted(count))
        .fold(0, |sum, count| sum.saturating_add(count.count))
}

fn no_trash(root: &SyncRootStatus, problem: TrashProblem, service: Service) -> BannerView {
    let why = match problem {
        TrashProblem::NoTrash => " The disk has none that can be used.",
        TrashProblem::OutOfReach => {
            " The folder is in a Btrfs subvolume, and nothing can be moved to a trash from there."
        }
        TrashProblem::Failed => " There is one, but it doesn't work.",
        TrashProblem::Unknown => "",
    };
    // A count of 0 may only be one that is not known.
    let waiting = match root.trash_waiting {
        0 => "changes".to_owned(),
        n => counted(n, "change", "changes"),
    };
    let (verb, that) = if root.trash_waiting == 1 {
        ("is waiting", "that would replace or remove a file here")
    } else {
        ("are waiting", "that would replace or remove files here")
    };
    let command = root
        .trash_command
        .as_deref()
        .map(from_outside)
        .unwrap_or_default();
    let run = if command.is_empty() {
        ""
    } else {
        " To make one, run this command:"
    };
    BannerView {
        tone: Tone::Warning,
        icon: "trash",
        text: format!(
            "Asya Drive can't use the trash on this disk, so {waiting} from {service} {that} {verb}. \
             New files still arrive.{why}{run}"
        ),
        command,
        button: Button::new("Check again", Action::CheckNow),
        first: Button::default(),
    }
}

fn little_space(root: &SyncRootStatus, service: Service, frees: bool) -> Option<BannerView> {
    let free = root.free_bytes.filter(|_| root.low_space)?;
    let trashed = root
        .trashed_bytes
        .filter(|bytes| *bytes >= TRASH_WORTH_NAMING)
        .map(|bytes| {
            format!(
                " {} is in {trash} from Asya Drive; emptying {trash} frees it.",
                size(bytes, Rounding::Down),
                trash = service.trash
            )
        })
        .unwrap_or_default();
    Some(BannerView {
        tone: Tone::Warning,
        icon: "hard-drive",
        text: format!(
            "Only {} is left on this disk.{trashed}",
            size(free, Rounding::Down)
        ),
        command: String::new(),
        button: if frees {
            Button::new(files::FREE_UP, Action::ManageFiles)
        } else {
            Button::new("Check again", Action::CheckNow)
        },
        first: Button::default(),
    })
}

/// The drive is full: louder than the group its files are in.
fn drive_full(files: u64, service: Service) -> (BannerView, String) {
    let waiting = counted(files, "file waits", "files wait");
    let banner = BannerView {
        tone: Tone::Warning,
        icon: "cloud-exclamation-point",
        text: format!(
            "{no_space}, so {waiting} to be uploaded. {} safe on this computer, and downloads go \
             on. {free_up}",
            if files == 1 { "It is" } else { "They are" },
            no_space = service.no_space,
            free_up = service.free_up
        ),
        command: String::new(),
        button: Button::new("Check again", Action::CheckNow),
        first: Button::default(),
    };
    (banner, String::new())
}

/// A banner that leads to the page, with the words of its link.
fn review(text: String, rest: &str) -> (BannerView, String) {
    let banner = BannerView {
        tone: Tone::Warning,
        icon: TRIANGLE,
        text: format!("{text}{rest}"),
        command: String::new(),
        button: Button::new("Review", Action::ReviewFiles),
        first: Button::default(),
    };
    (banner, text)
}

/// The groups with a banner of their own, and what it says after their title: nothing of them waits to
/// sync, so they are not among the files that can't.
const TOLD: &[(IssueGroup, &str)] = &[
    (
        IssueGroup::ChangedInTrash,
        ". Your last change may be only there.",
    ),
    (
        IssueGroup::LinkDeleted,
        ". The documents are still on {service}.",
    ),
    (
        IssueGroup::LinkInTrash,
        ". {Company} deletes them there for good after 30 days.",
    ),
    (IssueGroup::Overtaken, ". Both versions exist."),
    (
        IssueGroup::TookAlong,
        ". They can be restored on {service} for {days} days.",
    ),
    (IssueGroup::LeftDrive, ". Your copies stay here."),
    (IssueGroup::NoAccess, ". Your copies stay here."),
    (
        IssueGroup::ReadOnlyHere,
        ". This library can only be read here.",
    ),
    (
        IssueGroup::CheckedOutThere,
        ". Nobody else sees them before they are checked in.",
    ),
];

/// The banners about files, in their order.
fn about_files(issues: &SyncIssues, service: Service) -> Vec<(BannerView, String)> {
    let mut all = Vec::new();
    let fix = count(issues, |count| {
        section(count) == IssueSection::Fix && TOLD.iter().all(|(told, _)| *told != count.group)
    });
    if fix > 0 {
        let text = counted(fix, "file can't sync", "files can't sync");
        all.push(review(text, "."));
    }
    for (group, rest) in TOLD {
        let told = count(issues, |count| count.group == *group && !left_here(count));
        if told > 0 {
            let [one, many] = words(*group, service).title;
            all.push(review(
                service.fill(&counted(told, one, many)),
                &service.fill(rest),
            ));
        }
    }
    all
}

/// The banners that are only news, which come last: they have **Got it**.
fn news(issues: &SyncIssues, service: Service) -> Vec<(BannerView, String)> {
    let mut all = Vec::new();
    let photos = count(issues, |count| {
        count.group == IssueGroup::LivePhoto && count.news
    });
    if photos > 0 {
        let text = counted(photos, "Live Photo", "Live Photos");
        let banner = BannerView {
            tone: Tone::Accent,
            icon: "circle-exclamation-point",
            text: format!(
                "Only the still picture of {text} came from {service}. The moving part is only on \
                 {service}, so don't delete them if you want to keep it."
            ),
            command: String::new(),
            button: Button::new("Got it", Action::DismissPhotos),
            first: Button::default(),
        };
        all.push((banner, format!("{text} with only the still picture")));
    }
    let documents = count(issues, |count| {
        count.group == IssueGroup::Documents && count.news
    });
    if documents > 0 {
        let [one, many] = words(IssueGroup::Documents, service).title;
        let text = counted(documents, one, many);
        let link = if documents == 1 {
            "a link to it"
        } else {
            "a link to each"
        };
        let banner = BannerView {
            tone: Tone::Accent,
            icon: "circle-exclamation-point",
            text: format!("{text}. This folder holds {link}."),
            command: String::new(),
            button: Button::new("Got it", Action::DismissDocuments),
            first: Button::default(),
        };
        all.push((banner, text));
    }
    all
}

/// What files on demand have to say among the banners.
#[derive(Debug, Clone, Default)]
pub struct OnDemand {
    /// Freeing space would bring enough to be offered.
    pub worth_freeing: bool,
    /// The files that could not be opened.
    pub not_opened: Option<BannerView>,
    /// The account has the page "Files on this computer".
    pub has_page: bool,
}

/// Whether syncing goes on in `state`, or will by itself: only then the page has banners.
#[must_use]
pub fn goes_on(state: AccountState) -> bool {
    matches!(
        state,
        AccountState::UpToDate
            | AccountState::Syncing
            | AccountState::GettingReady
            | AccountState::Paused
            | AccountState::Offline
            | AccountState::Metered
            | AccountState::Waiting
    )
}

/// The banners of an account in `state` (DESIGN §5.3): only while syncing goes on, or will by
/// itself. A state that stops it has the header to itself. `conflicts` files changed in two places and wait
/// for a look; `ends` is the banner of a sign-in that will end (DESIGN §18.6).
#[must_use]
pub fn banners(
    state: AccountState,
    root: Option<&SyncRootStatus>,
    issues: Option<&SyncIssues>,
    conflicts: u64,
    ends: Option<(BannerView, String)>,
    service: Service,
    on_demand: OnDemand,
) -> BannersView {
    if !goes_on(state) {
        return BannersView::default();
    }
    let mut all: Vec<(BannerView, String)> = Vec::new();
    let full = issues.map_or(0, |issues| {
        count(issues, |count| count.group == IssueGroup::Quota)
    });
    if full > 0 {
        all.push(drive_full(full, service));
    }
    if let Some(root) = root {
        all.extend(
            root.trash_problem
                .map(|problem| (no_trash(root, problem, service), String::new())),
        );
        all.extend(
            little_space(root, service, on_demand.worth_freeing)
                .map(|banner| (banner, "Little space on this disk".to_owned())),
        );
    }
    if let Some(banner) = on_demand.not_opened {
        let banner = (banner, "Files that couldn't be opened".to_owned());
        // As a link it leads to the page of the account's files. Where there is none it is never one.
        if on_demand.has_page {
            all.push(banner);
        } else {
            all.insert(0, banner);
        }
    }
    all.extend(ends);
    all.extend(
        issues
            .map(|issues| about_files(issues, service))
            .unwrap_or_default(),
    );
    if conflicts > 0 {
        all.push(super::conflicts::banner(conflicts));
    }
    all.extend(
        issues
            .map(|issues| news(issues, service))
            .unwrap_or_default(),
    );
    let also = all
        .iter()
        .skip(BANNERS)
        .map(|(banner, link)| {
            // What the page does not say is looked at again from here.
            let action = match banner.button.action {
                Some(
                    action @ (Action::CheckNow
                    | Action::SignIn
                    | Action::ReviewConflicts
                    | Action::ManageFiles),
                ) => action,
                // Not dismissed before it was read.
                Some(Action::DismissNotOpened) => Action::ManageFiles,
                _ => Action::ReviewFiles,
            };
            Button::new(link, action)
        })
        .collect();
    BannersView {
        rows: all
            .into_iter()
            .take(BANNERS)
            .map(|(banner, _)| banner)
            .collect(),
        also,
    }
}

/// Over the files that are listed while there may be more, and in place of an empty list: before
/// anything synced the account, no files is not "none" (DESIGN §10.6).
pub const NOT_KNOWN: &str = "Asya Drive doesn't know yet which files can't sync. It shows them here \
                             once this {unit} syncs again.";
/// The same above files that are known already.
pub const MORE_UNKNOWN: &str = "There may be more. Asya Drive shows all of them once this {unit} \
                                syncs again.";

/// The link of the Folder card to the page: the way to what is only waiting or only to be known,
/// too.
#[must_use]
pub fn link(issues: Option<&SyncIssues>) -> Button {
    match issues.map_or(0, |issues| count(issues, |_| true)) {
        0 => Button::default(),
        _ => Button::new("See what doesn't sync", Action::ReviewFiles),
    }
}

#[cfg(test)]
#[path = "issues_tests.rs"]
mod tests;

//! What the daemon and the extension say to each other: JSON, with at most one open file beside it.
//!
//! The extension asks ([`Asked`]), the daemon answers ([`Told`]). The Swift side is `macos/file-provider/Messages.swift`;
//! `tests/messages.json` holds one of each, and both sides are tested against it. Names are never in the log.

use serde::{Deserialize, Serialize};

/// Which layout this is. Both sides come in one app, so another one is never understood.
pub const PROTOCOL: u32 = 1;

/// The folder itself, as the extension names it.
pub const ROOT: &str = "root";

/// A question with its number, by which the answer is known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    /// Its number, never used twice on one connection.
    pub n: u64,
    /// What is asked.
    pub ask: Ask,
}

/// What the system wants to know, or did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Ask {
    /// What an item is.
    Item {
        /// Which.
        id: String,
    },
    /// What is in a folder.
    List {
        /// The folder.
        folder: String,
        /// The page that was named last; `None` for the first.
        page: Option<String>,
    },
    /// The name of the state everything is in now.
    Anchor,
    /// What changed since a state.
    Changes {
        /// That state.
        anchor: String,
    },
    /// The content of a file.
    Fetch {
        /// Which.
        id: String,
        /// The file manager asks.
        finder: bool,
    },
    /// The content was copied, or is wanted no more. No answer.
    Finished {
        /// The number of the question for it.
        fetch: u64,
        /// The system has it.
        copied: bool,
    },
    /// Something was made. Its content comes along.
    Create {
        /// What.
        new: New,
        /// The system had it before, and lost the knowledge of what it is.
        may_exist: bool,
    },
    /// Something was changed. A new content comes along.
    Modify {
        /// Which.
        id: String,
        /// The version of the content that the change was made to.
        base: String,
        /// A new name.
        name: Option<String>,
        /// Another folder.
        parent: Option<String>,
        /// When the new content was changed.
        modified: Option<Time>,
        /// There is a new content.
        contents: bool,
    },
    /// Something was deleted.
    Delete {
        /// Which.
        id: String,
        /// The version of the content that was deleted.
        base: String,
        /// With all that is in it.
        recursive: bool,
    },
    /// All items whose content the system has, in parts. Only a list that is whole counts, and only the newest.
    Materialized {
        /// Which list, a later one with a higher number.
        list: u64,
        /// Which part of it, from 0 on.
        part: u32,
        /// How many parts it has.
        of: u32,
        /// Some of them.
        ids: Vec<String>,
    },
    /// The system has offered everything it has: it was asked to, or its folder is a new one.
    Imported,
}

/// A moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Time {
    /// Seconds since 1970.
    pub s: i64,
    /// Nanoseconds after them.
    pub n: u32,
}

/// What kind of item is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A file.
    File,
    /// A folder, also one that the system shows as one thing.
    Folder,
    /// A link or what else does not sync.
    Other,
}

/// What was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct New {
    /// The folder it is in.
    pub parent: String,
    /// Its name.
    pub name: String,
    /// What it is.
    pub kind: Kind,
    /// When its content was changed.
    pub modified: Option<Time>,
    /// Whether a content comes along.
    pub contents: bool,
    /// There is none because it is an empty file.
    pub empty: bool,
}

/// An answer, or a word in between.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    /// The number of the question.
    pub n: u64,
    /// The answer.
    pub tell: Tell,
}

/// What the extension is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Tell {
    /// An item as it is now.
    Item {
        /// It.
        item: Item,
        /// Its content is another than the one that was sent, and has to be asked for.
        fetch: bool,
    },
    /// Some of what is in a folder.
    Page {
        /// Them.
        items: Vec<Item>,
        /// The next page, if there is one.
        next: Option<String>,
    },
    /// The state everything is in now.
    Anchor {
        /// Its name.
        anchor: String,
    },
    /// What changed.
    Changes {
        /// New, or other than before.
        updated: Vec<Item>,
        /// Gone.
        deleted: Vec<String>,
        /// The state after these.
        anchor: String,
        /// There are more.
        more: bool,
    },
    /// The content is in the file beside this. It must be copied, and then [`Ask::Finished`] said.
    Content {
        /// The item this is the content of.
        item: Item,
    },
    /// How much of a content is here. The answer still comes.
    Progress {
        /// Bytes.
        written: u64,
        /// Of so many.
        size: u64,
    },
    /// It was done.
    Done,
    /// It was not done.
    Refused {
        /// Why.
        why: Refusal,
        /// The item that is in the way, or as it stays.
        item: Option<Item>,
    },
}

/// Why something was not done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// There is no such item: the system takes its copy away, unless that has an edit.
    NoSuchItem,
    /// The folder it is to be in is not there: the system makes that one first. It is never taken for the item itself.
    NoSuchFolder,
    /// Something else has the name: the system gives one of the two another.
    Taken,
    /// It is not deleted: the system brings it back.
    NotDeleted,
    /// The folder is not empty: the system brings it back.
    NotEmpty,
    /// The folder holds something that is not shown and only here, such as a link: the system brings it back.
    HoldsOthers,
    /// It can't be synced as it is: the system waits until it is changed.
    CannotSync,
    /// It stays on this computer alone.
    LeftOut,
    /// The drive can't be reached: the system waits until it is told that it can.
    Offline,
    /// The file may not be downloaded.
    NotAllowed,
    /// There is no room on this disk.
    NoRoom,
    /// The user stopped it.
    Stopped,
    /// Not now: the system asks again by itself.
    Later,
}

/// An item, as the system shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Its identifier.
    pub id: String,
    /// That of the folder it is in.
    pub parent: String,
    /// Its name; empty for the folder itself.
    pub name: String,
    /// Whether it is a folder.
    pub folder: bool,
    /// The size of its content.
    pub size: u64,
    /// When that was changed.
    pub modified: Time,
    /// The version of its content.
    pub version: String,
    /// The user keeps it on this computer.
    pub kept: bool,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    #[derive(Deserialize, Serialize, PartialEq, Debug)]
    struct Examples {
        protocol: u32,
        asked: Vec<Asked>,
        told: Vec<Told>,
    }

    /// The Swift side reads the same file (`macos/file-provider/tests`).
    #[test]
    fn the_examples_read_and_write_the_same() {
        let text = include_str!("../tests/messages.json");
        let examples: Examples = serde_json::from_str(text).unwrap();
        assert_eq!(examples.protocol, PROTOCOL);
        // One of each: a new kind of message comes with its example.
        assert_eq!((examples.asked.len(), examples.told.len()), (12, 11));
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_value(&examples).unwrap(), value);
    }
}

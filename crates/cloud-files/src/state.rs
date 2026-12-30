//! What a file is, from what Windows says of it.

use crate::Mark;

/// What Windows says of a file at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// It is a placeholder of the Cloud Files API, whoever's.
    pub is_placeholder: bool,
    /// The identity it was given; empty for none.
    pub identity: Vec<u8>,
    /// The size it shows.
    pub size: u64,
    /// How many bytes of it are on this disk.
    pub on_disk: u64,
    /// How many of these a program wrote since the drive's content came.
    pub edited: u64,
    /// Nothing of it was changed since it was last said to be as on the drive.
    pub is_in_sync: bool,
    /// Its attributes say that reading it fetches something.
    pub is_recalled: bool,
}

/// What a file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marked {
    /// Its content is here.
    No,
    /// Online only.
    OnlineOnly(Mark),
    /// Some of its content is not here, and which content belongs there is not known, or somebody wrote to it. Its bytes
    /// must not be used.
    Damaged,
}

impl Seen {
    /// It was being made to stand for something when a crash came. Whatever is in it is of nobody, and it can't be opened
    /// before that is done to its end.
    #[must_use]
    pub fn is_unsettled(&self) -> bool {
        self.is_placeholder && Mark::from_unsettled(&self.identity).is_some()
    }

    /// Something in it may be on no drive, and it is not a whole content either.
    #[must_use]
    pub fn is_only_here(&self) -> bool {
        match self.marked() {
            Marked::No => false,
            Marked::OnlineOnly(_) => !self.is_nobodys(),
            Marked::Damaged => self.edited > 0 || self.on_disk > 0 && !self.is_in_sync,
        }
    }

    /// Windows itself proves that what is in the marked file is nobody's: nothing at all, or a part of what came from the
    /// drive that no program has touched. That none of it was counted as edited is not enough, as what a program writes
    /// through a map of the file is counted late or never.
    #[must_use]
    pub fn is_nobodys(&self) -> bool {
        self.size == 0
            || matches!(self.marked(), Marked::OnlineOnly(_))
                && (self.on_disk == 0 || self.is_in_sync)
    }

    /// What the file is. In doubt its content is not here: then its bytes are not used, and nothing is lost.
    ///
    /// Only what reading would fetch is online only. How many bytes are on the disk says less: it may be another number than
    /// the size for a file that Windows keeps in its table, or that is compressed or has holes, and a file that is whole must
    /// never be taken for one that has nothing.
    #[must_use]
    pub fn marked(&self) -> Marked {
        if self.is_placeholder
            && let Some(mark) = Mark::from_unsettled(&self.identity)
        {
            // It was being made to stand for this when a crash came. Whatever it holds is of nobody, also when it looks like a
            // whole content, unless somebody wrote to it since.
            return if self.is_in_sync && mark.size() == self.size {
                Marked::OnlineOnly(mark)
            } else {
                Marked::Damaged
            };
        }
        let mark = if self.is_placeholder {
            Mark::from_identity(&self.identity)
        } else {
            None
        };
        if self.is_recalled {
            return match mark {
                // A program that writes gets the whole file first, so this cannot be; it would be an edit.
                Some(_) if self.edited > 0 => Marked::Damaged,
                // Not the size it was given: it was cut or made longer without its content, or the mark is of another file.
                Some(mark) if mark.size() == self.size => Marked::OnlineOnly(mark),
                _ => Marked::Damaged,
            };
        }
        if self.is_placeholder && self.on_disk < self.size {
            // Two things Windows says that do not go together. It is told, and nothing is done with it.
            return Marked::Damaged;
        }
        // Of an empty file all is here from the beginning. What tells that the database does not know it yet is that nobody
        // touched it; whoever did has a file of his own.
        match mark {
            Some(mark) if self.size == 0 && mark.size() == 0 && self.is_in_sync => {
                Marked::OnlineOnly(mark)
            }
            _ => Marked::No,
        }
    }
}

/// What the user wants of a file or a folder, as Explorer's menu writes it and shows it: two attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pin {
    /// Nothing.
    None,
    /// "Always keep on this device".
    Keep,
    /// "Free up space". It stays until somebody carries it out and says so with [`None`](Self::None).
    Free,
}

/// `FILE_ATTRIBUTE_PINNED`.
const PINNED: u32 = 0x0008_0000;
/// `FILE_ATTRIBUTE_UNPINNED`.
const UNPINNED: u32 = 0x0010_0000;

impl Pin {
    /// From a file's attributes. With both, which nobody should set, the file stays.
    pub(crate) fn from_attributes(attributes: u32) -> Self {
        if attributes & PINNED != 0 {
            Self::Keep
        } else if attributes & UNPINNED != 0 {
            Self::Free
        } else {
            Self::None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::Moment;

    fn mark(size: u64) -> Mark {
        let modified = Moment {
            seconds: 1,
            nanos: 0,
        };
        Mark::new("item", "version", size, modified).unwrap()
    }

    /// As it is right after it was made.
    fn made(size: u64) -> Seen {
        Seen {
            is_placeholder: true,
            identity: mark(size).identity(),
            size,
            on_disk: 0,
            edited: 0,
            is_in_sync: true,
            is_recalled: size > 0,
        }
    }

    #[test]
    fn what_is_on_the_disk_decides() {
        let online = Marked::OnlineOnly(mark(10));
        assert_eq!(made(10).marked(), online);
        // A crash in the last step of a download.
        let part = Seen {
            on_disk: 4,
            ..made(10)
        };
        assert_eq!(part.marked(), online);
        // The number alone says too little: it may be a whole file that takes less of the disk.
        let quiet = Seen {
            is_recalled: false,
            ..part.clone()
        };
        assert_eq!(quiet.marked(), Marked::Damaged);
        assert!(!quiet.is_only_here());
        let loud = Seen {
            on_disk: 10,
            ..made(10)
        };
        assert_eq!(loud.marked(), online);
        let whole = Seen {
            is_recalled: false,
            ..loud
        };
        assert_eq!(whole.marked(), Marked::No);
        // An edit of a file that was fetched.
        let edited = Seen {
            size: 12,
            on_disk: 12,
            edited: 12,
            is_in_sync: false,
            ..whole
        };
        assert_eq!(edited.marked(), Marked::No);
    }

    #[test]
    fn zeros_a_file_grew_by_are_no_content() {
        let grew = Seen {
            identity: mark(10).unsettled(),
            on_disk: 10,
            edited: 10,
            is_recalled: false,
            ..made(10)
        };
        assert_eq!(grew.marked(), Marked::OnlineOnly(mark(10)));
        let written = Seen {
            is_in_sync: false,
            ..grew.clone()
        };
        assert_eq!(written.marked(), Marked::Damaged);
        assert!(grew.is_unsettled() && written.is_unsettled());
        assert!(written.is_only_here() && !grew.is_only_here());
        assert!(!made(10).is_unsettled());
        let resized = Seen { size: 11, ..grew };
        assert_eq!(resized.marked(), Marked::Damaged);
    }

    #[test]
    fn bytes_nobody_can_explain_are_never_a_content() {
        let written = Seen {
            edited: 1,
            on_disk: 1,
            ..made(10)
        };
        assert_eq!(written.marked(), Marked::Damaged);
        assert!(written.is_only_here());
        let resized = Seen {
            size: 11,
            ..made(10)
        };
        assert_eq!(resized.marked(), Marked::Damaged);
        assert!(!resized.is_only_here(), "there is nothing in it");
        let foreign = Seen {
            identity: b"OneDrive's".to_vec(),
            ..made(10)
        };
        assert_eq!(foreign.marked(), Marked::Damaged);
        // The registration is lost, or another system fetches it.
        let of_nobody = Seen {
            is_placeholder: false,
            identity: Vec::new(),
            ..made(10)
        };
        assert_eq!(of_nobody.marked(), Marked::Damaged);
    }

    /// Bytes in an online-only file of which Windows counts none as a program's, and does not say that it is as on the drive.
    #[test]
    fn what_nobody_vouches_for_may_be_somebodys() {
        let part = Seen {
            on_disk: 4,
            ..made(10)
        };
        assert!(made(10).is_nobodys() && part.is_nobodys());
        let touched = Seen {
            is_in_sync: false,
            ..part
        };
        assert_eq!(touched.marked(), Marked::OnlineOnly(mark(10)));
        assert!(!touched.is_nobodys());
        assert!(touched.is_only_here());
        // There is nothing in it that could be anybody's.
        let hollow = Seen {
            on_disk: 0,
            ..touched.clone()
        };
        assert!(hollow.is_nobodys() && !hollow.is_only_here());
        // A crash left it half-way to its mark.
        let unsettled = Seen {
            identity: mark(10).unsettled(),
            is_in_sync: true,
            ..touched.clone()
        };
        assert!(unsettled.is_nobodys());
        let edited = Seen {
            edited: 1,
            is_in_sync: true,
            ..touched.clone()
        };
        assert!(!edited.is_nobodys());
        let whole = Seen {
            on_disk: 10,
            is_recalled: false,
            ..touched
        };
        assert!(!whole.is_nobodys() && !whole.is_only_here());
    }

    /// Whatever Windows says of a file with a content, it is not taken for one without.
    #[test]
    fn only_what_would_be_fetched_is_online_only() {
        for on_disk in [0, 4, 10, 4096] {
            for edited in [0, 4] {
                for is_in_sync in [false, true] {
                    let whole = Seen {
                        on_disk,
                        edited,
                        is_in_sync,
                        is_recalled: false,
                        ..made(10)
                    };
                    let marked = whole.marked();
                    assert!(!matches!(marked, Marked::OnlineOnly(_)), "{whole:?}");
                    assert_eq!(marked == Marked::No, on_disk >= 10, "{whole:?}");
                }
            }
        }
    }

    #[test]
    fn an_ordinary_file_has_no_mark() {
        let ordinary = Seen {
            is_placeholder: false,
            identity: Vec::new(),
            size: 5,
            // Windows is not asked.
            on_disk: 0,
            edited: 0,
            is_in_sync: false,
            is_recalled: false,
        };
        assert_eq!(ordinary.marked(), Marked::No);
        let foreign = Seen {
            is_placeholder: true,
            on_disk: 5,
            identity: b"another's".to_vec(),
            ..ordinary
        };
        assert_eq!(foreign.marked(), Marked::No);
    }

    #[test]
    fn an_empty_file_is_online_only_until_somebody_touches_it() {
        assert_eq!(made(0).marked(), Marked::OnlineOnly(mark(0)));
        let touched = Seen {
            is_in_sync: false,
            ..made(0)
        };
        assert_eq!(touched.marked(), Marked::No);
        let fetched = Seen {
            identity: Vec::new(),
            ..made(0)
        };
        assert_eq!(fetched.marked(), Marked::No);
        // One that a program cut to nothing.
        let cut = Seen {
            identity: mark(10).identity(),
            ..made(0)
        };
        assert_eq!(cut.marked(), Marked::No);
    }

    #[test]
    fn a_wish_is_an_attribute() {
        assert_eq!(Pin::from_attributes(0x20), Pin::None);
        assert_eq!(Pin::from_attributes(0x20 | PINNED), Pin::Keep);
        assert_eq!(Pin::from_attributes(UNPINNED), Pin::Free);
        assert_eq!(Pin::from_attributes(PINNED | UNPINNED), Pin::Keep);
    }
}

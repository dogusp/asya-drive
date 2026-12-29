//! Whether a drive is there to be written to by tests, and who may use its account now. **There is one
//! rule for all live tests that write:** `crates/onedrive`, `crates/gdrive` and `crates/engine` include this
//! file. It knows no provider; each gives it what its drive has ([`Listed`]).
//!
//! **The marker is made by hand,** once for each test account: a folder called [`MARKER`] at the top
//! of the drive, made in the provider's own web page. No test makes it. Marking a drive because it is
//! empty would be easier and less safe: a new account is empty too, and would stay marked when its
//! owner fills it with real files.
//!
//! The marker alone would not do, since a folder can be copied. So a drive is refused as well when it is
//! larger than a test drive ever is, or has a file directly at its top.

use std::fs::{File, TryLockError};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

/// The folder that says it, at the top of the drive.
pub(crate) const MARKER: &str = "Asya Drive may delete everything here";

/// More than this is no test drive.
pub(crate) const MOST_ITEMS: usize = 1000;
pub(crate) const MOST_BYTES: u64 = 1024 * 1024 * 1024;

/// How often the drive is read until its list has everything that is at its top, and how long
/// between two times.
const TIMES: usize = 6;
const BETWEEN: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The drive's top folder.
    Top,
    Folder,
    /// Also a document that only the provider's website opens.
    File,
    /// What is never synced: a shortcut, a notebook, something of no known kind.
    Other,
}

/// An item of the drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed<I> {
    pub(crate) id: I,
    /// Its folder, when it is in one alone.
    pub(crate) parent: Option<I>,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) size: Option<u64>,
    /// Whether it belongs to the account, and not to somebody who shares it.
    pub(crate) is_own: bool,
}

/// What a drive has.
#[derive(Debug, Clone)]
pub(crate) struct Contents<I> {
    /// Everything, by the change feed.
    pub(crate) all: Vec<Listed<I>>,
    /// What is directly at the top now, asked for by itself: the feed may be behind.
    pub(crate) at_top: Vec<Listed<I>>,
}

/// The ids of the top folder and of the marker, when the drive that `read` lists is a test drive.
/// **An error means: write nothing.** It says why in a sentence without a name from the drive.
pub(crate) async fn prove<I: Clone + PartialEq>(
    read: impl AsyncFn() -> Result<Contents<I>, String>,
) -> Result<(I, I), String> {
    prove_every(BETWEEN, read).await
}

async fn prove_every<I: Clone + PartialEq>(
    between: Duration,
    read: impl AsyncFn() -> Result<Contents<I>, String>,
) -> Result<(I, I), String> {
    for time in 0..TIMES {
        if time > 0 {
            tokio::time::sleep(between).await;
        }
        let contents = read().await?;
        if is_whole(&contents) {
            return judge(&contents);
        }
    }
    Err(no(
        "the drive's list does not have everything that is at its top. Try again later",
    ))
}

/// Whether `item` is the marker of the drive with this top folder.
pub(crate) fn is_marker<I: PartialEq>(item: &Listed<I>, top: &I) -> bool {
    is_own_folder(item, MARKER, top)
}

/// Whether `item` is the account's own folder called `name` directly in `parent`. The tests' own folder has to
/// be one as well: somebody else's can lie in the tree under the same name.
pub(crate) fn is_own_folder<I: PartialEq>(item: &Listed<I>, name: &str, parent: &I) -> bool {
    item.kind == Kind::Folder
        && item.is_own
        && item.name == name
        && item.parent.as_ref() == Some(parent)
}

fn no(why: &str) -> String {
    format!("nothing was done: {why}. Live tests only write to a drive made for them")
}

/// Whether the list has all that is at the top. What is never synced may be left out of it, as the
/// Personal Vault is.
fn is_whole<I: PartialEq>(contents: &Contents<I>) -> bool {
    let is_listed = |item: &Listed<I>| contents.all.iter().any(|other| other.id == item.id);
    let mut at_top = contents.at_top.iter();
    at_top.all(|item| item.kind == Kind::Other || is_listed(item))
}

fn judge<I: Clone + PartialEq>(contents: &Contents<I>) -> Result<(I, I), String> {
    let Contents { all, at_top } = contents;
    let mut tops = all.iter().filter(|item| item.kind == Kind::Top);
    let (Some(top), None) = (tops.next(), tops.next()) else {
        return Err(no("the drive does not list exactly one top folder"));
    };
    let marker_in = |items: &[Listed<I>]| {
        let mut markers = items.iter().filter(|item| is_marker(item, &top.id));
        match (markers.next(), markers.next()) {
            (Some(marker), None) => Some(marker.id.clone()),
            _ => None,
        }
    };
    // By the list and by the look at the top: neither alone, and the same one.
    let marker = marker_in(all).filter(|marker| marker_in(at_top).as_ref() == Some(marker));
    let Some(marker) = marker else {
        return Err(no(&format!(
            "the drive has no folder of its own \"{MARKER}\" at its top, or several. If everything in this \
             account may be lost, make that folder in the provider's web page"
        )));
    };
    if all.len() > MOST_ITEMS {
        return Err(no(&format!("the drive has more than {MOST_ITEMS} items")));
    }
    // A folder's size is that of what is in it.
    let files = || all.iter().filter(|item| item.kind == Kind::File);
    if files().any(|file| file.size.is_none()) {
        return Err(no("the drive has files without a size"));
    }
    let bytes = files().filter_map(|file| file.size);
    if bytes.fold(0, u64::saturating_add) > MOST_BYTES {
        return Err(no("the drive has more than 1 GiB in it"));
    }
    let is_loose =
        |item: &Listed<I>| item.kind == Kind::File && item.parent.as_ref() == Some(&top.id);
    if all.iter().any(is_loose) || at_top.iter().any(|item| item.kind == Kind::File) {
        return Err(no(
            "the drive has files directly at its top. Move them into a folder",
        ));
    }
    Ok((top.id.clone(), marker))
}

/// Waits until no other program runs live tests with this account, and keeps it until this one ends:
/// all share its stored sign-in, which every refresh changes, and look at the same drive.
pub(crate) fn alone(account: &str) -> Result<(), String> {
    static LOCK: OnceLock<Result<File, String>> = OnceLock::new();
    let lock = LOCK.get_or_init(|| {
        let folder = std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")), PathBuf::from);
        let file = folder.join(format!("asya-drive-live-tests-{account}.lock"));
        locked(&file).map_err(|error| format!("the lock of the live tests: {error}"))
    });
    lock.as_ref().map(drop).map_err(Clone::clone)
}

fn locked(path: &std::path::Path) -> std::io::Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!("other live tests use this account: waiting for them");
            file.lock()?;
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }
    Ok(file)
}

/// These need no account and run with every `cargo test`: the rule has to hold before the first live
/// run.
mod tests {
    use super::*;

    type Item = Listed<String>;

    fn item(name: &str, parent: &str, kind: Kind) -> Item {
        Listed {
            id: format!("{parent}/{name}"),
            parent: (kind != Kind::Top).then(|| parent.to_owned()),
            name: name.to_owned(),
            kind,
            size: (kind == Kind::File).then_some(10),
            is_own: true,
        }
    }

    fn top() -> Item {
        Listed {
            id: "top".to_owned(),
            ..item("root", "", Kind::Top)
        }
    }

    fn drive(all: Vec<Item>) -> Contents<String> {
        let is_at_top = |item: &&Item| item.parent.as_deref() == Some("top");
        let at_top = all.iter().filter(is_at_top).cloned().collect();
        Contents { all, at_top }
    }

    fn test_drive() -> Vec<Item> {
        vec![
            top(),
            item(MARKER, "top", Kind::Folder),
            item("Files", "top", Kind::Folder),
            item("photo.heic", "top/Files", Kind::File),
        ]
    }

    fn is_refused(all: Vec<Item>) -> bool {
        judge(&drive(all)).is_err()
    }

    #[test]
    fn a_marked_drive_is_a_test_drive() {
        let marker = format!("top/{MARKER}");
        assert_eq!(judge(&drive(test_drive())), Ok(("top".to_owned(), marker)));
    }

    #[test]
    fn a_drive_without_the_marker_is_refused_also_an_empty_one() {
        assert!(is_refused(vec![top()]));
        assert!(is_refused(Vec::new()));
        let mut all = test_drive();
        all.remove(1);
        assert!(is_refused(all));
    }

    #[test]
    fn what_only_looks_like_the_marker_is_none() {
        for (name, parent, kind) in [
            // A file, or a shortcut to a folder somebody shared.
            (MARKER, "top", Kind::File),
            (MARKER, "top", Kind::Other),
            // In a copy of a test drive's files.
            (MARKER, "top/Files", Kind::Folder),
            ("asya drive may delete everything here", "top", Kind::Folder),
            (
                "Asya Drive may delete everything here (1)",
                "top",
                Kind::Folder,
            ),
        ] {
            let mut all = test_drive();
            all[1] = item(name, parent, kind);
            assert!(is_refused(all), "{name} in {parent}, {kind:?}");
        }
        let mut of_others = test_drive();
        of_others[1].is_own = false;
        assert!(is_refused(of_others));
        let mut in_several = test_drive();
        in_several[1].parent = None;
        assert!(is_refused(in_several));
        let mut twice = test_drive();
        twice.push(Listed {
            id: "other".to_owned(),
            ..twice[1].clone()
        });
        assert!(is_refused(twice));
    }

    #[test]
    fn the_tests_own_folder_belongs_to_the_account() {
        let top = "top".to_owned();
        let ours = item("runs", "top", Kind::Folder);
        assert!(is_own_folder(&ours, "runs", &top));
        let of_others = Listed {
            is_own: false,
            ..ours
        };
        for other in [
            of_others,
            item("runs", "top", Kind::File),
            item("runs", "top/Files", Kind::Folder),
            item("Runs", "top", Kind::Folder),
        ] {
            assert!(!is_own_folder(&other, "runs", &top), "{other:?}");
        }
    }

    #[test]
    fn a_marked_drive_with_the_files_of_a_real_one_is_refused() {
        let mut many = test_drive();
        many.extend((0..MOST_ITEMS).map(|n| item(&n.to_string(), "top/Files", Kind::File)));
        assert!(is_refused(many));

        // One without a size is refused by itself.
        for size in [Some(MOST_BYTES + 1), None] {
            let mut large = test_drive();
            large[3].size = size;
            assert!(is_refused(large));
        }
        let mut together = test_drive();
        together[3].size = Some(MOST_BYTES);
        assert!(!is_refused(together.clone()));
        together.push(item("one more", "top/Files", Kind::File));
        assert!(is_refused(together));

        let mut loose = test_drive();
        loose.push(item("letter.docx", "top", Kind::File));
        assert!(is_refused(loose));
    }

    #[test]
    fn the_top_is_judged_by_a_look_of_its_own_too() {
        // The feed still has the marker, and it was renamed or replaced since.
        let mut renamed = drive(test_drive());
        renamed.at_top[0].name = "Mine again".to_owned();
        assert!(judge(&renamed).is_err());
        let mut replaced = drive(test_drive());
        replaced.at_top[0].id = "other".to_owned();
        assert!(judge(&replaced).is_err());
        // The feed does not have a file yet, or a folder.
        for kind in [Kind::File, Kind::Folder] {
            let mut newer = drive(test_drive());
            newer.at_top.push(item("new", "top", kind));
            assert!(!is_whole(&newer));
            assert_eq!(judge(&newer).is_err(), kind == Kind::File);
        }
        let mut vault = drive(test_drive());
        vault.at_top.push(item("vault", "top", Kind::Other));
        assert!(is_whole(&vault));
    }

    #[tokio::test]
    async fn a_list_that_is_behind_is_read_again() {
        let mut behind = drive(test_drive());
        behind.at_top.push(item("new", "top", Kind::Folder));
        for (ready_at, is_proven) in [(1, true), (3, true), (TIMES + 1, false)] {
            let times = std::cell::Cell::new(0);
            let read = async || {
                times.set(times.get() + 1);
                Ok::<_, String>(if times.get() < ready_at {
                    behind.clone()
                } else {
                    drive(test_drive())
                })
            };
            let proven = prove_every(Duration::ZERO, read).await;
            assert_eq!(proven.is_ok(), is_proven);
            assert_eq!(times.get(), ready_at.min(TIMES));
        }
        let unreadable = async || Err::<Contents<String>, _>("offline".to_owned());
        let proven = prove_every(Duration::ZERO, unreadable).await;
        assert_eq!(proven, Err("offline".to_owned()));
    }

    #[test]
    fn a_locked_account_is_waited_for() {
        let name = format!("lock-of-a-test-{}", std::process::id());
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let held = locked(&path).unwrap();
        let other = {
            let path = path.clone();
            std::thread::spawn(move || locked(&path).map(drop))
        };
        std::thread::sleep(Duration::from_millis(200));
        assert!(!other.is_finished());
        drop(held);
        other.join().unwrap().unwrap();
        std::fs::remove_file(path).unwrap();
    }
}

//! One run of one test: a new folder on the proven test drive, what is in it, and the end of it.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    future::Future,
    io,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use asya_drive_state::ItemId;
use futures_util::FutureExt as _;

use crate::{
    cloud::{Cloud, Kind, Live, Seen, ensure, told},
    guard::{TestDrive, listed},
    test_drive::is_own_folder,
};

/// The folder of all runs, at the top of the drive.
pub(crate) const HOME: &str = "Asya Drive engine live tests";

/// Files up to this size are compared by what the drive really sends, larger ones by the hash it
/// gives.
const FETCHED: u64 = 64 * 1024;

/// What a folder holds, by path.
pub(crate) type Tree = BTreeMap<String, Node>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Folder,
    File {
        size: u64,
        hash: String,
    },
    /// Nothing these tests ever make.
    Other,
}

impl Node {
    pub(crate) fn file<C: Cloud>(content: &[u8]) -> Self {
        Self::File {
            size: content.len() as u64,
            hash: C::hash(content),
        }
    }
}

/// The account's folder on this computer, below Cargo's own for tests: the sync folders and databases
/// of a run, and the list of what the runs made on the drive. One test at a time has it. (Other programs
/// with live tests wait for the whole program: `test_drive::alone`.)
pub(crate) struct Desk {
    folder: PathBuf,
    _lock: File,
}

impl Desk {
    /// Waits until no other test has it, and removes what a run that broke off left here.
    pub(crate) fn of(account: &str) -> Live<Self> {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("engine-live")
            .join(account);
        let desk = || -> io::Result<Self> {
            fs::create_dir_all(&folder)?;
            let lock = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(folder.join("lock"))?;
            lock.lock()?;
            for entry in fs::read_dir(&folder)? {
                let entry = entry?;
                if entry.file_name().as_encoded_bytes().starts_with(b"run-") {
                    fs::remove_dir_all(entry.path())?;
                }
            }
            Ok(Self {
                folder: folder.clone(),
                _lock: lock,
            })
        };
        desk().map_err(|error| told("the tests' own folder", &error))
    }

    /// A new folder, for one computer of a run.
    pub(crate) fn computer(&self) -> Live<tempfile::TempDir> {
        tempfile::TempDir::with_prefix_in("run-", &self.folder)
            .map_err(|error| told("a new folder", &error))
    }

    /// The runs' folders on the drive that are not cleaned up yet: ids and names. Neither is a secret.
    fn made(&self) -> Live<Vec<Made>> {
        let text = match fs::read_to_string(self.folder.join("made")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            text => text.map_err(|error| told("the list of what was made", &error))?,
        };
        // A line that was cut short is no id, or no name that is found.
        let lines = text.lines().filter_map(|line| line.split_once(' '));
        let made = lines.filter_map(|(id, name)| {
            let id = match id {
                "" => None,
                id => Some(ItemId::new(id).ok()?),
            };
            let name = name.to_owned();
            Some(Made { id, name })
        });
        Ok(made.collect())
    }

    fn keep_made(&self, made: &[Made]) -> Live {
        let lines = made.iter().map(|Made { id, name }| {
            let id = id.as_ref().map_or("", ItemId::as_str);
            format!("{id} {name}\n")
        });
        fs::write(self.folder.join("made"), lines.collect::<String>())
            .map_err(|error| told("the list of what was made", &error))
    }
}

/// The folder of a run on the drive, as the list has it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Made {
    /// `None` before it is known: the run is noted before its folder is made.
    id: Option<ItemId>,
    name: String,
}

/// One run.
pub(crate) struct Bench<C> {
    drive: TestDrive<C>,
    desk: Desk,
    home: ItemId,
    run: ItemId,
    name: String,
    /// The hashes of what was fetched, by the version of the file.
    fetched: RefCell<HashMap<String, String>>,
}

/// Runs `test` in a new folder of the drive that `cloud` signs in to, when that is a test drive. Its
/// folder goes to the recycle bin whatever the test said; what a run that broke off left, with
/// the next one.
pub(crate) async fn run<C: Cloud>(
    desk: Desk,
    cloud: impl Future<Output = Live<C>>,
    name: &str,
    test: impl AsyncFnOnce(&Bench<C>) -> Live,
) -> Live {
    let drive = TestDrive::prove(cloud.await?).await?;
    let bench = Bench::begin(drive, desk, name).await?;
    // The computers of the test have stopped when it is over: they do so when they are dropped.
    let result = to_its_end(Box::pin(test(&bench))).await;
    let untouched = bench.drive.is_untouched(&bench.home).await;
    let cleaned = bench.clean_up().await;
    let all = [result, untouched, cleaned];
    let wrong: Vec<String> = all.into_iter().filter_map(Result::err).collect();
    ensure(wrong.is_empty(), || wrong.join("\n"))
}

/// What `test` said. A panic is an error too, so that the rest of the drive is still compared and the
/// run cleaned up: that matters most when something went wrong.
async fn to_its_end(test: impl Future<Output = Live>) -> Live {
    // Nothing of the test is used after a panic but the bench, which it only reads.
    let end = AssertUnwindSafe(test).catch_unwind().await;
    end.unwrap_or_else(|_| Err("the test panicked: its words are above".to_owned()))
}

/// The folder of all runs among what is at the top; `None` when there is none yet. **Nothing is written into a
/// folder that somebody else shares.** With a second item of that name it could not be synced.
fn home_in(at_top: &[Seen], top: &ItemId) -> Live<Option<ItemId>> {
    let mut called_so = at_top.iter().filter(|item| item.name == HOME);
    match (called_so.next(), called_so.next()) {
        (None, _) => Ok(None),
        (Some(home), None) if is_own_folder(&listed(home), HOME, top) => Ok(Some(home.id.clone())),
        _ => Err(format!(
            "nothing was done: at the top of the drive \"{HOME}\" is not one folder of the account's own"
        )),
    }
}

impl<C: Cloud> Bench<C> {
    async fn begin(drive: TestDrive<C>, desk: Desk, test: &str) -> Live<Self> {
        let cloud = drive.cloud();
        let there = cloud.children(drive.top()).await?;
        let home = match home_in(&there, drive.top())? {
            Some(home) => home,
            None => cloud.make_folder(drive.top(), HOME).await?,
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_err(|error| told("the clock", &error))?;
        let mut bench = Self {
            name: format!("{test} {}", now.as_millis()),
            // Until there is one.
            run: home.clone(),
            home,
            drive,
            desk,
            fetched: RefCell::default(),
        };
        bench.clean_up().await?;
        // Before it is made, so that a run that is killed in between leaves nothing unknown.
        let mut made = Made {
            id: None,
            name: bench.name.clone(),
        };
        bench.desk.keep_made(std::slice::from_ref(&made))?;
        let run = bench.cloud().make_folder(&bench.home, &bench.name).await?;
        made.id = Some(run.clone());
        bench.desk.keep_made(&[made])?;
        bench.run = run;
        Ok(bench)
    }

    /// Moves to the recycle bin what is on the list, when it still has the id, the name and the place
    /// it was made with. Anything else stays, whatever it is called.
    async fn clean_up(&self) -> Live {
        self.drive.still_is().await?;
        let mut left = self.desk.made()?;
        while let Some(Made { id, name }) = left.last() {
            let item = if let Some(id) = id {
                self.cloud().look(id).await?
            } else {
                // The name has the time of the run in it: no other folder has it.
                let runs = self.cloud().children(&self.home).await?;
                runs.into_iter().find(|item| item.name == *name)
            };
            match item {
                Some(item) if is_own_folder(&listed(&item), name, &self.home) => {
                    self.cloud().recycle(&item.id).await?;
                }
                Some(_) => eprintln!("a run's folder was moved or renamed by hand, and stays"),
                None => {}
            }
            left.pop();
            self.desk.keep_made(&left)?;
        }
        Ok(())
    }

    pub(crate) fn drive(&self) -> &TestDrive<C> {
        &self.drive
    }

    pub(crate) fn cloud(&self) -> &C {
        self.drive.cloud()
    }

    pub(crate) fn desk(&self) -> &Desk {
        &self.desk
    }

    /// The folder of all runs.
    pub(crate) fn home(&self) -> &ItemId {
        &self.home
    }

    /// The folder of this run.
    pub(crate) fn folder(&self) -> &ItemId {
        &self.run
    }

    /// Where a computer has the folder of this run, in its sync folder.
    pub(crate) fn path(&self) -> PathBuf {
        Path::new(HOME).join(&self.name)
    }

    /// What the drive has in the run's folder now.
    pub(crate) async fn there(&self) -> Live<Tree> {
        let mut tree = Tree::new();
        let mut folders = vec![(self.run.clone(), String::new())];
        while let Some((folder, above)) = folders.pop() {
            for item in self.cloud().children(&folder).await? {
                let path = format!("{above}{}", item.name);
                let node = match item.kind {
                    Kind::Folder => {
                        folders.push((item.id, format!("{path}/")));
                        Node::Folder
                    }
                    Kind::File => self.file(&item).await?,
                    Kind::Top | Kind::Other => Node::Other,
                };
                ensure(!tree.contains_key(&path), || {
                    format!("the drive has two items at {path}")
                })?;
                tree.insert(path, node);
            }
        }
        Ok(tree)
    }

    async fn file(&self, item: &Seen) -> Live<Node> {
        let size = item.size.unwrap_or(0);
        let hash = match &item.hash {
            Some(hash) if size > FETCHED => hash.clone(),
            _ => {
                let version = format!("{} {:?} {:?} {size}", item.id, item.etag, item.ctag);
                let known = self.fetched.borrow().get(&version).cloned();
                if let Some(hash) = known {
                    hash
                } else {
                    let content = self.cloud().content(item).await?;
                    let hash = C::hash(&content);
                    self.fetched.borrow_mut().insert(version, hash.clone());
                    hash
                }
            }
        };
        Ok(Node::File { size, hash })
    }

    /// What the drive has at `path` in the run's folder.
    pub(crate) async fn find(&self, path: &str) -> Live<Option<Seen>> {
        let mut found: Option<Seen> = None;
        for name in path.split('/') {
            let folder = found.as_ref().map_or(&self.run, |folder| &folder.id);
            let inside = self.cloud().children(folder).await?;
            found = inside.into_iter().find(|item| item.name == name);
            if found.is_none() {
                return Ok(None);
            }
        }
        Ok(found)
    }

    /// The same, where something has to be.
    pub(crate) async fn at(&self, path: &str) -> Live<Seen> {
        let found = self.find(path).await?;
        found.ok_or_else(|| format!("the drive has no {path}"))
    }
}

/// These need no account and run with every `cargo test`.
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_test_that_panics_is_an_error_and_not_the_end() {
        async fn panics() -> Live {
            tokio::task::yield_now().await;
            // Nobody gives a test so many arguments.
            let missing = std::env::args().nth(1_000_000);
            missing.map(drop).expect("on purpose, in a test");
            Ok(())
        }
        assert!(to_its_end(panics()).await.is_err());
        assert_eq!(to_its_end(async { Ok(()) }).await, Ok(()));
        let fails = async { Err("wrong".to_owned()) };
        assert_eq!(to_its_end(fails).await, Err("wrong".to_owned()));
    }

    #[test]
    fn only_one_folder_of_the_accounts_own_is_for_the_runs() {
        let id = |id: &str| ItemId::new(id).unwrap();
        let top = id("top");
        let home = Seen {
            id: id("home"),
            parent: Some(top.clone()),
            name: HOME.to_owned(),
            kind: Kind::Folder,
            size: None,
            hash: None,
            etag: None,
            ctag: None,
            is_own: true,
        };
        let of_others = Seen {
            id: id("theirs"),
            is_own: false,
            ..home.clone()
        };
        let file = Seen {
            kind: Kind::File,
            ..home.clone()
        };
        assert_eq!(home_in(&[], &top), Ok(None));
        assert_eq!(
            home_in(std::slice::from_ref(&home), &top),
            Ok(Some(id("home")))
        );
        for wrong in [vec![of_others.clone()], vec![file], vec![home, of_others]] {
            assert!(home_in(&wrong, &top).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn a_run_is_on_the_list_before_and_after_its_folder_is_made() {
        let folder = tempfile::tempdir().unwrap();
        let desk = Desk {
            folder: folder.path().to_owned(),
            _lock: tempfile::tempfile().unwrap(),
        };
        assert_eq!(desk.made(), Ok(Vec::new()));
        let made = [None, Some("ABC!1")].map(|id| Made {
            id: id.map(|id| ItemId::new(id).unwrap()),
            name: "a test 1700000000000".to_owned(),
        });
        desk.keep_made(&made).unwrap();
        assert_eq!(desk.made(), Ok(made.to_vec()));
        // Cut short in the middle of an id.
        fs::write(folder.path().join("made"), "ABC").unwrap();
        assert_eq!(desk.made(), Ok(Vec::new()));
    }
}

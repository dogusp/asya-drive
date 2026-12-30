//! Tries the whole way through macOS with a folder of its own and made-up files: whether the system takes the extension
//! with the signature it has, whether the two find each other, and whether files go both ways.
//!
//! It has to run as the daemon inside a signed app, so it is no test of `cargo test`: `macos/file-provider/trial.sh`
//! builds that app and starts it. The folder is taken away at the end, also after a failure.
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "it is for reading along"
)]

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    match macos::run() {
        Ok(()) => {
            println!("ALL STEPS PASSED");
            std::process::ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("FAILED: {why}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("this tries macOS' File Provider, and there is none here");
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        fs,
        os::unix::fs::{MetadataExt as _, symlink},
        path::{Path, PathBuf},
        sync::{Arc, mpsc},
        time::{Duration, Instant},
    };

    use asya_drive_engine::{FileKey, Needed, NoContent, OnlineMark, Sink, Standing};
    use asya_drive_file_provider::{
        Contents, Outside as _, Reply, Storage, View,
        macos::{Failed, Link, System, Why, add, find, is_in_this_app, remove, settle, to_trash},
        message::{Ask, Asked, ROOT, Tell},
    };

    const ID: &str = "asya-drive-trial";
    const LONG: Duration = Duration::from_secs(60);
    /// How long the user has to turn the folder on.
    const TO_TURN_ON: Duration = Duration::from_secs(120);

    /// There is no drive: every file is in the storage folder.
    struct NoDrive;

    impl Contents for NoDrive {
        fn knows(&self, _: FileKey, _: &OnlineMark) -> bool {
            false
        }

        fn cutting(&self, _: FileKey, _: &OnlineMark) -> Result<(), NoContent> {
            Ok(())
        }

        fn was_cut(&self, _: FileKey, _: bool) {}

        fn fetch(&self, _: Needed, sink: Box<dyn Sink>) {
            sink.fail(NoContent::Offline);
        }

        fn state(&self, _: &Path) -> Option<Standing> {
            None
        }
    }

    type Answer = Result<Option<String>, Failed>;

    fn wait(ask: impl FnOnce(Box<dyn FnOnce(Answer) + Send>)) -> Result<Option<String>, String> {
        let (sender, answer) = mpsc::channel();
        ask(Box::new(move |answer| {
            let _ = sender.send(answer);
        }));
        let answer = answer
            .recv_timeout(LONG)
            .map_err(|_| "macOS does not answer")?;
        answer.map_err(|failed| format!("{:?}: {}", failed.why, failed.said))
    }

    /// Takes the folder and the files away, whatever happened.
    struct Cleared(PathBuf);

    impl Drop for Cleared {
        fn drop(&mut self) {
            match wait(|then| remove(ID, then)) {
                Ok(None) => println!("the trial's folder is gone from Finder"),
                Ok(Some(kept)) => {
                    println!("the folder is gone; macOS kept unsynced files in {kept}");
                }
                Err(why) => eprintln!("THE TRIAL'S FOLDER MAY STILL BE THERE: {why}"),
            }
            if let Err(error) = fs::remove_dir_all(&self.0) {
                eprintln!("{} stays: {error}", self.0.display());
            }
        }
    }

    fn until(what: &str, mut is_so: impl FnMut() -> bool) -> Result<(), String> {
        let since = Instant::now();
        while !is_so() {
            if since.elapsed() > LONG {
                return Err(format!("{what}: not within {} s", LONG.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        println!("ok   {what} ({} ms)", since.elapsed().as_millis());
        Ok(())
    }

    fn check(what: &str, is_so: bool) -> Result<(), String> {
        if is_so {
            println!("ok   {what}");
            Ok(())
        } else {
            Err(what.to_owned())
        }
    }

    fn said(what: &str) -> impl FnOnce(std::io::Error) -> String {
        move |error| format!("{what}: {error}")
    }

    fn blocks(path: &Path) -> Option<u64> {
        fs::symlink_metadata(path).ok().map(|is| is.blocks())
    }

    fn id_of(view: &Arc<View>, name: &str) -> Option<String> {
        let (sender, answer) = mpsc::channel();
        let reply: Reply = Arc::new(move |tell, _| {
            let _ = sender.send(tell);
        });
        let ask = Ask::List {
            folder: ROOT.to_owned(),
            page: None,
        };
        // The extension has the connection; listing asks nothing of it.
        view.ask(0, Asked { n: 0, ask }, None, &reply);
        match answer.recv_timeout(LONG) {
            Ok(Tell::Page { items, .. }) => items
                .into_iter()
                .find(|item| item.name == name)
                .map(|item| item.id),
            _ => None,
        }
    }

    /// Adds the folder. macOS may want the user to turn it on first, which is asked for here and waited for.
    fn added() -> Result<String, String> {
        let since = Instant::now();
        let mut asked = false;
        loop {
            let (sender, answer) = mpsc::channel();
            let then = Box::new(move |added| {
                let _ = sender.send(added);
            });
            add(ID, "Trial", then);
            match answer.recv_timeout(LONG) {
                Ok(Ok(shown)) => {
                    println!("     it was there after {} ms", since.elapsed().as_millis());
                    return shown.ok_or_else(|| "macOS names no folder".to_owned());
                }
                Ok(Err(failed)) if matches!(failed.why, Why::TurnedOff) => {
                    if since.elapsed() > TO_TURN_ON {
                        return Err(format!("nobody turned it on: {failed}"));
                    }
                    if !asked {
                        println!(
                            "     it is turned off: turn on \"Asya Drive Trial\" in System Settings"
                        );
                        asked = true;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                Ok(Err(failed)) => return Err(failed.to_string()),
                Err(_) => return Err("macOS does not answer".to_owned()),
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one step after another, to be read along"
    )]
    pub(crate) fn run() -> Result<(), String> {
        check("1. the extension is in this app", is_in_this_app())?;
        let home = std::env::var_os("HOME").ok_or("there is no home folder")?;
        // On the disk macOS keeps its copies on, or nothing could be cloned.
        let own = Path::new(&home)
            .join("Library/Application Support")
            .join(format!("asya-drive-trial-{}", std::process::id()));
        let files = own.join("files");
        fs::create_dir_all(&files).map_err(said("the trial's folder"))?;
        let cleared = Cleared(own.clone());
        let big = vec![7_u8; 3_000_000];
        fs::write(files.join("big.bin"), &big).map_err(said("a file"))?;
        fs::write(files.join("a.txt"), "alpha").map_err(said("a file"))?;

        let is_there = || wait(|then| find(ID, then)).map(|found| found.is_some());
        // macOS takes a moment to know an app that has just come.
        until("   macOS knows the extension", || is_there().is_ok())?;
        check("   no folder of an earlier trial is there", !is_there()?)?;
        let storage = Storage::open(&files, &own.join("incoming"), Arc::new(NoDrive), &to_trash);
        let storage = storage.map_err(said("the storage folder"))?;
        let system = Arc::new(System::new(ID));
        let freed = Box::new(|paths: Vec<PathBuf>| println!("     macOS gave up {paths:?}"));
        let view = View::open(
            storage,
            &own.join("index"),
            Arc::clone(&system) as Arc<_>,
            "trial".to_owned(),
            freed,
        );
        let view = view.map_err(|error| error.to_string())?;

        let shown = added()?;
        println!("ok   2. macOS shows the folder at {shown}");
        check("   and says that it is there", is_there()?)?;
        let shown = PathBuf::from(shown);
        let link = Link::start(ID, Arc::clone(&view));
        let look = || view.look().map(drop).map_err(|error| error.to_string());

        until("3. the files are listed", || {
            fs::read_dir(&shown).is_ok_and(|list| list.count() >= 2)
        })?;
        let there = shown.join("big.bin");
        check(
            "4. looking at them downloaded nothing",
            blocks(&there) == Some(0),
        )?;
        let read = fs::read(&there).map_err(said("5. a file cannot be opened"))?;
        check("5. a file downloads when it is opened", read == big)?;

        fs::write(shown.join("a.txt"), "edited").map_err(said("6. an edit"))?;
        until("6. an edit comes to us", || {
            fs::read(files.join("a.txt")).is_ok_and(|now| now == b"edited")
        })?;
        fs::write(shown.join("new.txt"), "new").map_err(said("7. a new file"))?;
        until("7. a new file comes to us", || {
            fs::read(files.join("new.txt")).is_ok_and(|now| now == b"new")
        })?;
        fs::rename(shown.join("new.txt"), shown.join("named.txt")).map_err(said("8. a rename"))?;
        until("8. a new name comes to us", || {
            files.join("named.txt").exists() && !files.join("new.txt").exists()
        })?;
        look()?;
        fs::remove_file(shown.join("named.txt")).map_err(said("9. a deletion"))?;
        until("9. a deletion comes to us", || {
            !files.join("named.txt").exists()
        })?;

        // As the engine does it: another file in its place.
        fs::write(own.join("next"), "from the drive").map_err(said("a file"))?;
        fs::rename(own.join("next"), files.join("a.txt")).map_err(said("a file"))?;
        look()?;
        until("10. a change of the drive's is shown", || {
            fs::read(shown.join("a.txt")).is_ok_and(|now| now == b"from the drive")
        })?;

        let id = id_of(&view, "big.bin").ok_or("big.bin is not known")?;
        until("11. macOS gives up its copy when asked", || {
            system.evict(&id).is_ok()
        })?;
        check("12. and it takes no space then", blocks(&there) == Some(0))?;
        check(
            "13. while ours is whole",
            fs::read(files.join("big.bin")).is_ok_and(|now| now == big),
        )?;

        wait(|then| settle(ID, then))?;
        println!("ok   14. macOS says that nothing is left to tell us");

        // It does not sync. Whether it outlives the end of the folder decides what leaving has to warn of.
        symlink("a.txt", shown.join("a link")).map_err(said("15. a link"))?;
        let left_out = || {
            view.only_in_the_copy(&shown, true)
                .map_err(|error| error.to_string())
        };
        until("15. a link is known to be only there", || {
            left_out().is_ok_and(|count| count == 1)
        })?;
        check(
            "    and is not among our files",
            !files.join("a link").exists(),
        )?;
        link.close().map_err(|error| error.to_string())?;
        match wait(|then| remove(ID, then))? {
            Some(kept) => {
                let link = Path::new(&kept).join("a link");
                let is_kept = fs::symlink_metadata(&link).is_ok();
                println!("     macOS kept a folder at {kept}; the link is in it: {is_kept}");
                println!("     (it is made up: delete it)");
            }
            None => println!("     macOS kept NOTHING: the link is gone with the folder"),
        }
        check("16. the folder is gone", !is_there()?)?;
        drop(cleared);
        Ok(())
    }
}

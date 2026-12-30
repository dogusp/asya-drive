//! Who opens an online-only file, and whether it is somebody the user opened it with.
//!
//! "Looking at a folder downloads nothing" (ARCHITECTURE §7, rule 10): previews, search indexes and guesses of a
//! file's type are refused; who can't be told apart gets the file. All that is decided is in [`Callers::why`], from
//! facts about a process that [`Processes`] gives, so it is tested without a mount and without those programs.
//!
//! # What the file managers do by themselves
//!
//! Read in their sources and compared with what is installed (2026-12-30):
//!
//! - **KDE** (KIO 6.33, `KMountPoint::isOnRemoteStorage`): a mount whose type starts with `fuse.` and whose source is
//!   not below `/dev/` counts as remote. Dolphin then tells a file's type by its name alone and makes no previews,
//!   unless the user allowed them for remote folders (`MaximumRemoteSize`). Our type is `fuse.asya-drive`, so most
//!   of KDE never asks. That is why the mount's type must stay `fuse.` something and its source no path in `/dev`.
//! - **GNOME** and everything with GIO: only `fuse.sshfs` and network file systems count as remote, so Nautilus asks for
//!   previews. GIO reads the start of a file only when its name does not settle the type, and is then the only one
//!   of its readers that opens with `O_NOATIME`; copying does not. It takes any error quietly and keeps the guess.
//!
//! - **`.hidden` and `.directory`** are read as a whole, whatever their size, by the file manager that opens the folder
//!   they are in: the names it is to hide (GIO, KIO) and the folder's icon (KDE). In a folder that others share with the user
//!   they are the others' files. So for these two names the file manager is refused, with or without `O_NOATIME`, and
//!   shows the folder as if they were not there.
//!
//! # Backups
//!
//! Whoever chose "when opened" does not want the whole drive to come down because a backup runs. A backup program is
//! refused, so that it reports the files that it could not read; it must not keep empty files and say nothing. It is known
//! by its name wherever it is installed. `rsync`, `tar`, `cp` and `grep` are tools for much else, and get the file
//! unless a backup program started them.
//!
//! The answer is `EACCES`. `EPERM` would make GIO open the file again without `O_NOATIME`, and that would fetch it.
//!
//! # Who is not in the table, and why
//!
//! - **glycin's loaders** (`/usr/libexec/glycin-loaders`): they get the content from the program that shows the
//!   picture, an image viewer too, and open no file themselves. `glycin-thumbnailer` is refused as a thumbnailer.
//! - **Dolphin itself**: it copies files in its own process, which looks the same as a guess.
//! - **`kioworker` with another library** than `thumbnail.so`: it copies files.

use std::{
    ffi::{OsStr, OsString},
    fmt,
    io::{self, Read as _},
    os::unix::ffi::{OsStrExt as _, OsStringExt as _},
    path::{Path, PathBuf},
    sync::OnceLock,
};

use rustix::fs::OFlags;

/// Why a file is opened, as far as it can be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The user opened it, or it can't be told.
    Opened,
    /// For a preview.
    Preview,
    /// For a search index.
    Index,
    /// To guess its type, or to show the folder it is in.
    Guess,
    /// To put it into a backup.
    Backup,
}

/// A process at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// The file it runs, by the name it has in the process's own view: a sandboxed one may see other folders.
    pub path: PathBuf,
    /// Its command line, the program's own name first. A process can write anything there.
    pub arguments: Vec<OsString>,
    /// When it started, in ticks since the computer did: another process with the same number started later.
    pub started: u64,
    /// The process that started it, or that took it over.
    pub parent: u32,
}

/// Tells about processes.
pub trait Processes: Send + Sync + 'static {
    /// The process or thread `pid`, or `None` when it is gone, may not be looked at, or became another meanwhile.
    fn look(&self, pid: u32) -> Option<Program>;
}

/// `/proc`.
struct Running;

impl Processes for Running {
    fn look(&self, pid: u32) -> Option<Program> {
        let folder = PathBuf::from(format!("/proc/{pid}"));
        let stat = || times(&std::fs::read(folder.join("stat")).ok()?);
        let (parent, started) = stat()?;
        let path = std::fs::read_link(folder.join("exe")).ok()?;
        let arguments = start(&folder.join("cmdline")).ok()?;
        // Between the first and the last question the number may have gone to another process.
        if stat()?.1 != started {
            return None;
        }
        let arguments = arguments.strip_suffix(b"\0").unwrap_or(&arguments);
        Some(Program {
            path: without_deleted(path),
            arguments: arguments
                .split(|byte| *byte == 0)
                .map(|argument| OsString::from_vec(argument.to_vec()))
                .collect(),
            started,
            parent,
        })
    }
}

/// The first 64 KiB of a file in `/proc`: arguments can be megabytes long, and only the first ones matter.
fn start(path: &Path) -> io::Result<Vec<u8>> {
    let mut read = Vec::new();
    std::fs::File::open(path)?
        .take(64 * 1024)
        .read_to_end(&mut read)?;
    Ok(read)
}

/// The parent and the start from `/proc/<pid>/stat`. The name before them is in brackets and may hold anything,
/// brackets and spaces too.
fn times(stat: &[u8]) -> Option<(u32, u64)> {
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    let rest = std::str::from_utf8(stat.get(end + 1..)?).ok()?;
    let mut fields = rest.split_ascii_whitespace();
    // Fields 4 and 22 of proc_pid_stat(5); the first after the name is field 3.
    let parent = fields.nth(1)?.parse().ok()?;
    let started = fields.nth(17)?.parse().ok()?;
    Some((parent, started))
}

/// A program that was updated while it ran has this after its path.
fn without_deleted(path: PathBuf) -> PathBuf {
    match path.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        Some(path) => PathBuf::from(OsStr::from_bytes(path)),
        None => path,
    }
}

/// How an entry of the table knows its program, besides the name.
#[derive(Debug, Clone, Copy)]
enum When {
    /// The name is enough.
    Always,
    /// Its first argument is a file of this name.
    With(&'static str),
    /// It opens without touching the file's access time.
    WithoutAccessTime,
}

struct Known {
    /// The file name of the program, whole.
    name: &'static str,
    when: When,
    why: Why,
}

const fn known(name: &'static str, when: When, why: Why) -> Known {
    Known { name, when, why }
}

/// The programs that open files nobody opened. Names from the packages' file lists (Fedora 45 and its repositories).
const KNOWN: &[Known] = &[
    // KDE: every preview maker is a plug-in (kio-extras, kdegraphics-thumbnailers, ffmpegthumbs) that runs in a KIO
    // worker started for them alone: `kioworker .../kf6/kio/thumbnail.so thumbnail ...`. The second is Frameworks 5.
    known("kioworker", When::With("thumbnail.so"), Why::Preview),
    known("kioslave5", When::With("thumbnail.so"), Why::Preview),
    // KDE's search: the service that walks the folders, and the program it starts to read files.
    known("baloo_file", When::Always, Why::Index),
    known("baloo_file_extractor", When::Always, Why::Index),
    // GNOME's search (localsearch 3.12, Tracker before), and the program it starts to read files.
    known("localsearch-3", When::Always, Why::Index),
    known("localsearch-extractor-3", When::Always, Why::Index),
    // Xfce's preview service, all plug-ins in one process.
    known("tumblerd", When::Always, Why::Preview),
    // gnome-font-viewer's thumbnailer, the one whose name does not end as the others' do.
    known("gnome-thumbnail-font", When::Always, Why::Preview),
    // File managers and file choosers with GIO. They copy files in the same process, so only the guess is refused.
    known("nautilus", When::WithoutAccessTime, Why::Guess),
    known("nemo", When::WithoutAccessTime, Why::Guess),
    known("nemo-desktop", When::WithoutAccessTime, Why::Guess),
    known("caja", When::WithoutAccessTime, Why::Guess),
    known("thunar", When::WithoutAccessTime, Why::Guess),
    known("Thunar", When::WithoutAccessTime, Why::Guess),
    known("pcmanfm", When::WithoutAccessTime, Why::Guess),
    known(
        "xdg-desktop-portal-gtk",
        When::WithoutAccessTime,
        Why::Guess,
    ),
    known(
        "xdg-desktop-portal-gnome",
        When::WithoutAccessTime,
        Why::Guess,
    ),
];

/// Programs made for backups and copies of whole folders, wherever they are: many of them are one file that people put
/// into a folder of their own. Those with a window (Déjà Dup, Vorta, Pika Backup) start one of these.
const BACKUPS: &[&str] = &[
    "attic",
    "borg",
    "borgmatic",
    "bup",
    "duplicity",
    "kopia",
    "rclone",
    "restic",
    "rsnapshot",
    "rustic",
    "tarsnap",
];

/// What file managers read to show the folder it is in.
const OF_THE_FOLDER: &[&str] = &[".directory", ".hidden"];

/// Those of KDE, which are not in the table for anything else. The last one is the file chooser of programs in a sandbox.
const SHOW_FOLDERS: &[&str] = &["dolphin", "plasmashell", "xdg-desktop-portal-kde"];

/// Programs that run a script: what counts is the script. Python is one too, whatever its version.
const INTERPRETERS: &[&str] = &["bash", "dash", "gjs-console", "perl", "sh"];

/// Where programs of the system are. Something of the user's own with the same name is not taken for them.
const SYSTEM: &[&str] = &["/usr", "/bin", "/nix/store", "/gnu/store", "/app"];

/// Where desktops keep the list of their preview makers.
const THUMBNAILERS: &str = "/usr/share/thumbnailers";

/// How far up it is looked who started a program: a preview maker in its sandbox and a shell are three.
const GENERATIONS: usize = 6;

/// Decides why a file is opened.
pub struct Callers {
    processes: Box<dyn Processes>,
    /// The names of the preview makers that are installed, read when the first is needed.
    listed: OnceLock<Vec<OsString>>,
    list: PathBuf,
}

impl fmt::Debug for Callers {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Callers").finish_non_exhaustive()
    }
}

impl Default for Callers {
    fn default() -> Self {
        Self::told_by(Running, THUMBNAILERS)
    }
}

impl Callers {
    /// With other facts about processes, and another folder that lists the preview makers.
    pub fn told_by(processes: impl Processes, thumbnailers: impl Into<PathBuf>) -> Self {
        Self {
            processes: Box::new(processes),
            listed: OnceLock::new(),
            list: thumbnailers.into(),
        }
    }

    /// Why `pid` opens the file `file` with `flags`, and the name of its program when it can be told. `file` is the file's
    /// own name without its folders, `None` when it is not known.
    ///
    /// The process waits in `open` while this is asked, so its number is its own. Of those that started it only what
    /// is older than what it started counts: a younger one got the number of one that is gone.
    #[must_use]
    pub fn why(&self, pid: u32, flags: OFlags, file: Option<&OsStr>) -> (Why, Option<String>) {
        let Some(asks) = self.processes.look(pid) else {
            return (Why::Opened, None);
        };
        let name = script(&asks)
            .or(asks.path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let mut why = self.judge(&asks, flags, file);
        let mut child = asks;
        for _ in 0..GENERATIONS {
            if why != Why::Opened || child.parent <= 1 {
                break;
            }
            let Some(parent) = self.processes.look(child.parent) else {
                break;
            };
            if parent.started > child.started {
                break;
            }
            // What a file manager starts is mostly what the user opened: its own habits are not inherited.
            why = self.judge(&parent, OFlags::empty(), None);
            child = parent;
        }
        (why, name)
    }

    fn judge(&self, program: &Program, flags: OFlags, file: Option<&OsStr>) -> Why {
        let path = script_path(program).unwrap_or(&program.path);
        let is_in = |names: &[&str], name: &OsStr| names.iter().any(|known| name == *known);
        if (path.file_name()).is_some_and(|name| is_in(BACKUPS, name)) {
            return Why::Backup;
        }
        if !SYSTEM.iter().any(|folder| path.starts_with(folder)) {
            return Why::Opened;
        }
        let Some(name) = path.file_name() else {
            return Why::Opened;
        };
        let shows_folders = || {
            let manages =
                |known: &Known| name == known.name && matches!(known.when, When::WithoutAccessTime);
            is_in(SHOW_FOLDERS, name) || KNOWN.iter().any(manages)
        };
        if file.is_some_and(|file| is_in(OF_THE_FOLDER, file)) && shows_folders() {
            return Why::Guess;
        }
        let first = || program.arguments.get(1).map(Path::new)?.file_name();
        let table = KNOWN.iter().find(|known| {
            name == known.name
                && match known.when {
                    When::Always => true,
                    When::With(library) => first() == Some(OsStr::new(library)),
                    When::WithoutAccessTime => flags.contains(OFlags::NOATIME),
                }
        });
        if let Some(known) = table {
            return known.why;
        }
        let listed = self.listed.get_or_init(|| thumbnailers(&self.list));
        if listed.iter().any(|listed| listed == name) {
            return Why::Preview;
        }
        Why::Opened
    }
}

/// The script that an interpreter runs: its first argument that is no option. `None` when the program is given in the
/// command line itself, or by the name of a module.
fn script_path(program: &Program) -> Option<&Path> {
    let name = program.path.file_name()?.to_str()?;
    let python = name.starts_with("python");
    if !INTERPRETERS.contains(&name) && !python {
        return None;
    }
    // Options that say what is run, and those whose value is an argument of its own. Several can be in one: `-Ic`.
    let (instead, with_value) = match name {
        _ if python => ("cm", "WX"),
        "perl" => ("eE", ""),
        "gjs-console" => ("c", "IC"),
        _ => ("c", "oO"),
    };
    let mut arguments = program.arguments.iter().skip(1);
    loop {
        let argument = arguments.next()?;
        let Some(option) = argument.as_bytes().strip_prefix(b"-") else {
            let script = Path::new(argument);
            return script.is_absolute().then_some(script);
        };
        if option == b"-" {
            let script = Path::new(arguments.next()?);
            return script.is_absolute().then_some(script);
        }
        // A long option, whose letters mean nothing.
        if option.starts_with(b"-") {
            continue;
        }
        for (at, letter) in option.iter().enumerate() {
            if instead.as_bytes().contains(letter) {
                return None;
            }
            if with_value.as_bytes().contains(letter) {
                // The rest of this argument is the value, or else the next one.
                if at + 1 == option.len() {
                    arguments.next()?;
                }
                break;
            }
            // Perl's options with a value in the same argument.
            if name == "perl" && b"IMmxiF".contains(letter) {
                break;
            }
        }
    }
}

fn script(program: &Program) -> Option<&OsStr> {
    script_path(program)?.file_name()
}

/// The preview makers that desktops start for files (the `Exec` of `*.thumbnailer`). Some entries name an ordinary
/// program that also shows files; only those whose name says that they make previews are taken.
fn thumbnailers(folder: &Path) -> Vec<OsString> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| {
            let line = text.lines().find_map(|line| line.strip_prefix("Exec="))?;
            let program = line.split_ascii_whitespace().next()?;
            let name = Path::new(program.trim_matches('"')).file_name()?;
            let name = name.to_str()?;
            name.ends_with("thumbnailer").then(|| name.into())
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::collections::HashMap;

    use super::*;

    struct Told(HashMap<u32, Program>);

    impl Processes for Told {
        fn look(&self, pid: u32) -> Option<Program> {
            self.0.get(&pid).cloned()
        }
    }

    fn program(line: &str, started: u64, parent: u32) -> Program {
        let arguments: Vec<OsString> = line.split(' ').map(OsString::from).collect();
        Program {
            path: PathBuf::from(&arguments[0]),
            arguments,
            started,
            parent,
        }
    }

    /// The first asks; each was started by the next.
    fn why_of(lines: &[&str], flags: OFlags) -> Why {
        why_of_file(lines, flags, "letter.txt")
    }

    fn why_of_file(lines: &[&str], flags: OFlags, file: &str) -> Why {
        let list = tempfile::tempdir().unwrap();
        let entry =
            "[Thumbnailer Entry]\nTryExec=x\nExec=/usr/bin/totem-video-thumbnailer -s %s %u %o\n";
        std::fs::write(list.path().join("totem.thumbnailer"), entry).unwrap();
        std::fs::write(list.path().join("f3d.thumbnailer"), "Exec=f3d --input=%i\n").unwrap();
        let told = (lines.iter().zip(10_u32..))
            .map(|(line, pid)| (pid, program(line, u64::from(1000 - pid), pid + 1)))
            .collect();
        let callers = Callers::told_by(Told(told), list.path());
        callers.why(10, flags, Some(OsStr::new(file))).0
    }

    #[test]
    fn preview_makers_and_indexers_are_known() {
        let plug_ins = "/usr/lib64/qt6/plugins/kf6/kio";
        let cases = [
            (
                format!("/usr/libexec/kf6/kioworker {plug_ins}/thumbnail.so thumbnail  local:x"),
                Why::Preview,
            ),
            // Debian keeps it elsewhere.
            (
                format!(
                    "/usr/lib/x86_64-linux-gnu/libexec/kf6/kioworker {plug_ins}/thumbnail.so thumbnail"
                ),
                Why::Preview,
            ),
            (
                "/usr/libexec/kf5/kioslave5 /usr/lib64/qt5/plugins/kf5/kio/thumbnail.so thumbnail"
                    .into(),
                Why::Preview,
            ),
            ("/usr/libexec/kf6/baloo_file".into(), Why::Index),
            ("/usr/libexec/kf6/baloo_file_extractor".into(), Why::Index),
            ("/usr/libexec/localsearch-3".into(), Why::Index),
            ("/usr/libexec/localsearch-extractor-3".into(), Why::Index),
            ("/usr/lib64/tumbler-1/tumblerd".into(), Why::Preview),
            (
                "/usr/bin/gnome-thumbnail-font --size 256 a b".into(),
                Why::Preview,
            ),
            (
                "/usr/bin/totem-video-thumbnailer -s 256 a b".into(),
                Why::Preview,
            ),
            (
                "/usr/bin/python3.14 /usr/bin/totem-video-thumbnailer a b".into(),
                Why::Preview,
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(why_of(&[&line], OFlags::RDONLY), expected, "{line}");
        }
    }

    #[test]
    fn a_file_managers_guess_is_known_and_its_copy_is_not() {
        for name in [
            "nautilus",
            "nemo",
            "nemo-desktop",
            "caja",
            "thunar",
            "Thunar",
            "pcmanfm",
            "xdg-desktop-portal-gtk",
            "xdg-desktop-portal-gnome",
        ] {
            let line = format!("/usr/bin/{name}");
            assert_eq!(why_of(&[&line], OFlags::NOATIME), Why::Guess, "{name}");
            assert_eq!(why_of(&[&line], OFlags::RDONLY), Why::Opened, "{name}");
        }
        // What the file manager starts is what the user opened.
        assert_eq!(
            why_of(&["/usr/bin/loupe", "/usr/bin/nautilus"], OFlags::NOATIME),
            Why::Opened
        );
    }

    #[test]
    fn a_backup_is_refused_and_a_copy_is_not() {
        for name in BACKUPS {
            for folder in ["/usr/bin", "/home/ada/bin", "/opt/x"] {
                let line = format!("{folder}/{name} backup /home/ada");
                assert_eq!(why_of(&[&line], OFlags::RDONLY), Why::Backup, "{line}");
                assert_eq!(why_of(&[&line], OFlags::NOATIME), Why::Backup, "{line}");
            }
        }
        let borg = "/usr/bin/python3.14 -sP /usr/bin/borg create";
        let rsnapshot = "/usr/bin/perl -w /usr/bin/rsnapshot daily";
        for line in [borg, rsnapshot] {
            assert_eq!(why_of(&[line], OFlags::RDONLY), Why::Backup, "{line}");
        }
        // What it starts is for the backup too.
        assert_eq!(
            why_of(&["/usr/bin/rsync -a x y", rsnapshot], OFlags::RDONLY),
            Why::Backup
        );
        for name in ["rsync", "tar", "cp", "grep", "restic-browser", "borgify"] {
            let line = format!("/usr/bin/{name} a b");
            assert_eq!(why_of(&[&line], OFlags::NOATIME), Why::Opened, "{line}");
        }
    }

    #[test]
    fn what_a_folder_says_of_itself_is_not_fetched_to_show_it() {
        let mut managers: Vec<&str> = (KNOWN.iter())
            .filter(|known| matches!(known.when, When::WithoutAccessTime))
            .map(|known| known.name)
            .collect();
        managers.extend(SHOW_FOLDERS);
        assert!(managers.contains(&"nautilus") && managers.contains(&"dolphin"));
        for manager in managers {
            let line = format!("/usr/bin/{manager}");
            for file in [".hidden", ".directory"] {
                for flags in [OFlags::RDONLY, OFlags::NOATIME] {
                    let why = why_of_file(&[&line], flags, file);
                    assert_eq!(why, Why::Guess, "{line} {file}");
                }
            }
            for file in ["hidden", ".hidden.txt", "a.directory"] {
                let why = why_of_file(&[&line], OFlags::RDONLY, file);
                assert_eq!(why, Why::Opened, "{line} {file}");
            }
        }
        // An editor that the file manager started, and everybody else.
        let editor = ["/usr/bin/kate .hidden", "/usr/bin/dolphin"];
        assert_eq!(why_of_file(&editor, OFlags::RDONLY, ".hidden"), Why::Opened);
        assert_eq!(
            why_of_file(&["/home/ada/dolphin"], OFlags::RDONLY, ".hidden"),
            Why::Opened
        );
    }

    #[test]
    fn a_script_is_found_behind_the_options() {
        let script = |line: &str| {
            let program = program(line, 1, 1);
            script_path(&program).map(Path::to_owned)
        };
        for line in [
            "/usr/bin/python3 /usr/bin/x",
            "/usr/bin/python3 -sP /usr/bin/x -c",
            "/usr/bin/python3 -Es -W ignore -X dev /usr/bin/x",
            "/usr/bin/python3 -Wignore /usr/bin/x",
            "/usr/bin/perl -w -Mstrict -I/usr/lib/me /usr/bin/x",
            "/usr/bin/bash --norc -e -o pipefail /usr/bin/x",
            "/usr/bin/sh -- /usr/bin/x",
            "/usr/bin/gjs-console -m /usr/bin/x",
        ] {
            assert_eq!(
                script(line).as_deref(),
                Some(Path::new("/usr/bin/x")),
                "{line}"
            );
        }
        for line in [
            "/usr/bin/python3 -c code /usr/libexec/tumblerd",
            "/usr/bin/python3 -Ic code /usr/libexec/tumblerd",
            "/usr/bin/python3 -m module /usr/libexec/tumblerd",
            "/usr/bin/bash -c code /usr/libexec/tumblerd",
            "/usr/bin/sh -lc code /usr/libexec/tumblerd",
            "/usr/bin/perl -we code /usr/libexec/tumblerd",
            "/usr/bin/python3 -s",
            "/usr/bin/python3 -W",
            "/usr/bin/python3 --",
            "/usr/bin/python3",
            "/usr/bin/python3 -s relative/x",
            "/usr/bin/cat /usr/bin/x",
        ] {
            assert_eq!(script(line), None, "{line}");
        }
    }

    #[test]
    fn every_entry_of_the_table_has_its_case() {
        for entry in KNOWN {
            let (argument, flags) = match entry.when {
                When::Always => (String::new(), OFlags::RDONLY),
                When::With(library) => (format!(" /usr/lib/{library}"), OFlags::RDONLY),
                When::WithoutAccessTime => (String::new(), OFlags::NOATIME),
            };
            let line = format!("/usr/libexec/{}{argument}", entry.name);
            assert_eq!(why_of(&[&line], flags), entry.why, "{line}");
        }
    }

    #[test]
    fn a_similar_name_is_another_program() {
        for line in [
            "/usr/bin/kioworker-viewer /usr/lib/thumbnail.so",
            "/usr/libexec/kf6/kioworker /usr/lib64/qt6/plugins/kf6/kio/kio_file.so file",
            "/usr/libexec/kf6/kioworker /usr/lib/not-thumbnail.so",
            "/usr/libexec/kf6/kioworker",
            "/usr/bin/baloo_file_viewer",
            "/usr/bin/localsearch",
            "/usr/bin/totem",
            "/usr/bin/totem-video-thumbnailer-gui",
            // It also shows files, whatever the list of preview makers says.
            "/usr/bin/f3d --input=a",
            // The pictures of an image viewer come through these.
            "/usr/libexec/glycin-loaders/2+/glycin-image-rs",
            // Somebody's own.
            "/home/ada/bin/baloo_file",
            "/usr/bin/python3 /home/ada/tumblerd",
            "/usr/bin/python3 tumblerd",
            "/usrlocal/tumblerd",
        ] {
            assert_eq!(why_of(&[line], OFlags::RDONLY), Why::Opened, "{line}");
        }
    }

    #[test]
    fn what_a_preview_maker_starts_is_a_preview() {
        let worker =
            "/usr/libexec/kf6/kioworker /usr/lib64/qt6/plugins/kf6/kio/thumbnail.so thumbnail";
        assert_eq!(
            why_of(
                &["/usr/bin/gs -q", worker, "/usr/bin/dolphin"],
                OFlags::RDONLY
            ),
            Why::Preview
        );
        let sandboxed = [
            "/usr/bin/bwrap a",
            "/usr/bin/bwrap a",
            "/usr/bin/totem-video-thumbnailer a",
        ];
        assert_eq!(why_of(&sandboxed, OFlags::RDONLY), Why::Preview);
    }

    #[test]
    fn who_is_gone_gets_the_file() {
        assert_eq!(why_of(&[], OFlags::RDONLY), Why::Opened);
        let callers = Callers::told_by(Told(HashMap::new()), "/nowhere");
        assert_eq!(callers.why(10, OFlags::NOATIME, None), (Why::Opened, None));
    }

    #[test]
    fn a_reused_number_is_not_the_one_that_started_it() {
        let indexer = |started| program("/usr/libexec/kf6/baloo_file", started, 1);
        for (started, expected) in [(5, Why::Index), (10, Why::Index), (11, Why::Opened)] {
            let reader = program("/usr/bin/cat a", 10, 20);
            let told = HashMap::from([(30, reader), (20, indexer(started))]);
            let callers = Callers::told_by(Told(told), "/nowhere");
            assert_eq!(
                callers.why(30, OFlags::RDONLY, None),
                (expected, Some("cat".into()))
            );
        }
    }

    #[test]
    fn a_ring_of_parents_ends() {
        let told = HashMap::from([(10, program("/usr/bin/cat", 5, 10))]);
        let callers = Callers::told_by(Told(told), "/nowhere");
        assert_eq!(callers.why(10, OFlags::RDONLY, None).0, Why::Opened);
    }

    #[test]
    fn this_very_process_is_read_from_proc() {
        let found = Running.look(std::process::id()).unwrap();
        assert_eq!(found.path, std::env::current_exe().unwrap());
        assert_eq!(found.arguments, std::env::args_os().collect::<Vec<_>>());
        assert!(found.started > 0 && found.parent > 0);
        // No process has this number (the kernel's limit is 2^22).
        assert_eq!(Running.look(u32::MAX), None);
    }

    #[test]
    fn a_name_full_of_brackets_does_not_move_the_fields() {
        let stat = b"7 (a) S 1 (b) S 42 7 7 0 -1 4 1 0 0 0 3 4 0 0 20 0 1 0 987 1 1";
        assert_eq!(times(stat), Some((42, 987)));
        assert_eq!(times(b"7 (a) S 42"), None);
        assert_eq!(times(b""), None);
    }

    #[test]
    fn an_updated_program_keeps_its_name() {
        let path = without_deleted("/usr/libexec/kf6/baloo_file (deleted)".into());
        assert_eq!(path, Path::new("/usr/libexec/kf6/baloo_file"));
    }
}

//! Which folders can be a sync root, and knowing a sync root again.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use std::{ffi::OsStr, fs, path::Path};

use asya_drive_local::*;
use common::*;

/// Where programs keep the user's settings.
const SETTINGS: &str = if cfg!(windows) { "AppData" } else { ".config" };

fn refusal(path: impl AsRef<Path>, places: &Places) -> Refusal {
    match check(path.as_ref(), places, &[]) {
        Err(CheckError::Refused(refusal)) => refusal,
        other => panic!("{}: {other:?}", path.as_ref().display()),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn folders_that_hold_something_else_are_refused() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let mut places = places(dir.path());
    places.programs.push(home.join("work/tools"));
    for folder in [
        ".config",
        ".ssh",
        "work/tools",
        ".local/share/Trash",
        "Documents",
    ] {
        fs::create_dir_all(home.join(folder)).unwrap();
    }
    // Whether or not they exist.
    for (path, expected) in [
        ("", Refusal::Home),
        ("..", Refusal::ContainsHome),
        ("../..", Refusal::ContainsHome),
        (".config", Refusal::Settings),
        (".config/autostart", Refusal::Settings),
        (".local/share/fonts", Refusal::Settings),
        (".local", Refusal::Settings),
        (".local/state/asya-drive/state", Refusal::OwnData),
        (".cache/x", Refusal::Settings),
        (".local/bin", Refusal::Settings),
        (".var/app", Refusal::Settings),
        (".ssh", Refusal::Keys),
        (".ssh/new", Refusal::Keys),
        (".gnupg", Refusal::Keys),
        (".local/share/Trash/files/x", Refusal::Trash),
        ("Documents/.Trash-1000", Refusal::Trash),
        (".bashrc.d", Refusal::Hidden),
        (".mozilla/x", Refusal::Hidden),
        ("bin", Refusal::Programs),
        ("bin/x", Refusal::Programs),
        ("work/tools", Refusal::Programs),
        ("work", Refusal::Programs),
        ("../temporary/x", Refusal::Temporary),
    ] {
        assert_eq!(refusal(home.join(path), &places), expected, "{path:?}");
    }
    for path in ["Documents", "Documents/.hidden", "OneDrive", "a/b/c"] {
        check(&home.join(path), &places, &[]).unwrap();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn folders_that_hold_something_else_are_refused_on_a_mac() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let places = places(dir.path());
    for (path, expected) in [
        ("", Refusal::Home),
        ("..", Refusal::ContainsHome),
        ("Library", Refusal::Settings),
        ("library/Preferences", Refusal::Settings),
        ("Library/CloudStorage/OneDrive", Refusal::Settings),
        (
            "Library/Application Support/Asya Drive/state",
            Refusal::OwnData,
        ),
        (".ssh/new", Refusal::Keys),
        (".Trash/x", Refusal::Trash),
        ("Documents/.Trashes", Refusal::Trash),
        (".zsh/x", Refusal::Hidden),
        ("Applications/x", Refusal::Programs),
        ("../temporary/x", Refusal::Temporary),
    ] {
        // The one that is written in another way has to be there to be known.
        fs::create_dir_all(home.join("Library")).unwrap();
        assert_eq!(refusal(home.join(path), &places), expected, "{path:?}");
    }
    check(&home.join("OneDrive"), &places, &[]).unwrap();
}

#[cfg(windows)]
#[test]
fn folders_that_hold_something_else_are_refused_on_windows() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let mut places = places(dir.path());
    fs::create_dir_all(home.join("AppData")).unwrap();
    for (path, expected) in [
        ("", Refusal::Home),
        ("..", Refusal::ContainsHome),
        ("AppData", Refusal::Settings),
        ("appdata/Roaming/x", Refusal::Settings),
        ("AppData/Local/Asya Drive/state", Refusal::OwnData),
        (".ssh/new", Refusal::Keys),
        ("Documents/$Recycle.Bin", Refusal::Trash),
        (".vscode/x", Refusal::Hidden),
        ("../temporary/x", Refusal::Temporary),
    ] {
        assert_eq!(refusal(home.join(path), &places), expected, "{path:?}");
    }
    check(&home.join("Documents"), &places, &[]).unwrap();
    // Another program's.
    places.clouds.push(OtherRoot {
        account: "OneDrive".into(),
        path: home.join("OneDrive - Work"),
    });
    fs::create_dir(home.join("OneDrive - Work")).unwrap();
    let account = || "OneDrive".to_owned();
    let synced = Refusal::AlreadySynced { account: account() };
    assert_eq!(refusal(home.join("onedrive - work"), &places), synced);
    let inside = Refusal::InsideOther { account: account() };
    assert_eq!(refusal(home.join("OneDrive - Work/x"), &places), inside);
}

#[test]
fn a_link_to_a_refused_folder_is_refused() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let places = places(dir.path());
    // Settings kept elsewhere and linked, and a harmless name that leads to them.
    let elsewhere = dir.path().join("dotfiles/config");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, home.join(SETTINGS)).unwrap();
    symlink(home.join(SETTINGS), home.join("Harmless")).unwrap();
    symlink("..", home.join("up")).unwrap();
    assert_eq!(refusal(&elsewhere, &places), Refusal::Settings);
    assert_eq!(
        refusal(dir.path().join("dotfiles"), &places),
        Refusal::Settings
    );
    assert_eq!(refusal(home.join("Harmless"), &places), Refusal::Settings);
    assert_eq!(
        refusal(home.join("Harmless/new"), &places),
        Refusal::Settings
    );
    assert_eq!(refusal(home.join("up"), &places), Refusal::ContainsHome);
}

#[test]
fn what_a_hidden_name_leads_to_is_refused() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let elsewhere = dir.path().join("elsewhere");
    let places = places(dir.path());
    for folder in ["mozilla/profile", "dotfiles", "app/data", "free"] {
        fs::create_dir_all(elsewhere.join(folder)).unwrap();
    }
    fs::write(elsewhere.join("dotfiles/bashrc"), "").unwrap();
    fs::create_dir_all(home.join(SETTINGS)).unwrap();
    symlink(elsewhere.join("mozilla"), home.join(".mozilla")).unwrap();
    symlink(elsewhere.join("dotfiles/bashrc"), home.join(".bashrc")).unwrap();
    symlink(elsewhere.join("app"), home.join(SETTINGS).join("app")).unwrap();
    // On a disk that is not mounted now.
    symlink("../elsewhere/away/x", home.join(".thunderbird")).unwrap();
    // These say nothing about other folders.
    symlink("/", home.join(".wine-root")).unwrap();
    symlink(".", home.join(".here")).unwrap();
    for (path, expected) in [
        (home.join(".mozilla"), Refusal::Hidden),
        (home.join(".mozilla/profile"), Refusal::Hidden),
        // Harmless where it leads, but not by the name it was given.
        (home.join(".here/OneDrive"), Refusal::Hidden),
        (elsewhere.join("mozilla"), Refusal::Hidden),
        (elsewhere.join("mozilla/profile"), Refusal::Hidden),
        (elsewhere.join("mozilla/new"), Refusal::Hidden),
        (elsewhere.join("dotfiles"), Refusal::Hidden),
        (elsewhere.join("away"), Refusal::Hidden),
        (elsewhere.join("away/x/y"), Refusal::Hidden),
        (elsewhere.join("app"), Refusal::Settings),
        (elsewhere.join("app/data"), Refusal::Settings),
        (elsewhere.clone(), Refusal::Hidden),
    ] {
        let found = refusal(&path, &places);
        // The folder above them all holds both kinds.
        let either = path == elsewhere && found == Refusal::Settings;
        assert!(found == expected || either, "{}: {found:?}", path.display());
    }
    check(&elsewhere.join("free"), &places, &[]).unwrap();
    check(&home.join("OneDrive"), &places, &[]).unwrap();
}

#[test]
fn a_folder_others_can_write_to_is_refused_and_stops_being_a_root() {
    let world = World::new();
    let places = places(world.dir.path());
    let folder = world.dir.path().join("home/shared");
    fs::create_dir(&folder).unwrap();
    #[cfg(unix)]
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    };
    #[cfg(unix)]
    let sticky = |path: &Path| mode(path, 0o1777);
    // Somebody the access list names. (Those of macOS and Windows are looked at in their own parts.)
    #[cfg(target_os = "linux")]
    let acl = "system.posix_acl_access";
    #[cfg(target_os = "linux")]
    let listed = |path: &Path| set_attribute(path, acl, &access_list(0));
    let make: &[&dyn Fn(&Path)] = &[
        &open_to_all,
        #[cfg(unix)]
        &sticky,
        #[cfg(target_os = "linux")]
        &listed,
    ];
    for others in make {
        others(&folder);
        assert_eq!(refusal(&folder, &places), Refusal::OthersWrite);
        others(world.root.path());
        let open = SyncRoot::open(world.root.path(), world.root.record());
        assert!(matches!(open, Err(RootProblem::OthersWrite)), "{open:?}");
        assert!(world.root.still_there().is_err());
        open_to_the_user(world.root.path());
        open_to_the_user(&folder);
    }
    #[cfg(target_os = "linux")]
    let _ = rustix::fs::removexattr(world.root.path(), acl);
    world.root.still_there().unwrap();
    // Readable for others is the user's choice.
    #[cfg(unix)]
    mode(world.root.path(), 0o755);
    world.root.still_there().unwrap();
}

#[test]
fn paths_that_cannot_be_used_are_refused() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let places = places(dir.path());
    assert_eq!(refusal("OneDrive", &places), Refusal::NotFullPath);
    // Nobody knows where `x` will lead. Windows does not ask, and takes both away.
    if cfg!(windows) {
        let checked = check(&home.join("x/../y"), &places, &[]).unwrap();
        assert_eq!(checked.token.path(), resolved(&home).join("y"));
    } else {
        assert_eq!(refusal(home.join("x/../y"), &places), Refusal::NotFullPath);
    }
    assert_eq!(
        refusal(home.join(odd_name()), &places),
        Refusal::UnusablePath
    );
    assert_eq!(
        refusal(home.join("x".repeat(256)), &places),
        Refusal::UnusablePath
    );
    assert_eq!(
        refusal(
            home.join("x/".repeat(if cfg!(windows) { 16_384 } else { 2048 })),
            &places
        ),
        Refusal::UnusablePath
    );
    fs::write(home.join("file"), "").unwrap();
    assert_eq!(refusal(home.join("file"), &places), Refusal::AFile);
    assert_eq!(refusal(home.join("file/x"), &places), Refusal::AFile);
    symlink("nothing", home.join("dangling")).unwrap();
    assert!(matches!(
        check(&home.join("dangling"), &places, &[]),
        Err(CheckError::Failed(Error::NotFound))
    ));
}

#[cfg(windows)]
#[test]
fn system_and_other_peoples_folders_are_refused_on_windows() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let places = places(dir.path());
    // The installer's of Windows.
    assert_eq!(refusal(r"C:\Windows", &places), Refusal::NotYours);
    let folder = home.join("closed");
    fs::create_dir(&folder).unwrap();
    close(&folder, Closed::ToWriting);
    for path in [folder.clone(), folder.join("new")] {
        assert_eq!(refusal(path, &places), Refusal::NotWritable);
    }
    close(&folder, Closed::No);
    check(&folder, &places, &[]).unwrap();
}

#[cfg(unix)]
#[test]
fn system_and_other_peoples_folders_are_refused() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let mut places = places(dir.path());
    let of_the_system = if cfg!(target_os = "linux") {
        "/proc/self"
    } else {
        "/dev"
    };
    assert!(matches!(
        refusal(of_the_system, &places),
        Refusal::Remote(_)
    ));
    // The tests do not run as root. In a container `/usr` is on an overlay, which is refused first.
    match refusal("/usr", &places) {
        Refusal::Unsuitable(system) => assert_eq!(system, "OverlayFS"),
        refusal => assert_eq!(refusal, Refusal::NotYours),
    }
    match refusal("/usr/new", &places) {
        Refusal::Unsuitable(system) => assert_eq!(system, "OverlayFS"),
        refusal => assert_eq!(refusal, Refusal::NotWritable),
    }

    fs::create_dir_all(home.join("open/inside")).unwrap();
    let mode = |path: &str, mode| {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        fs::set_permissions(home.join(path), mode).unwrap();
    };
    mode("open", 0o777);
    assert_eq!(
        refusal(home.join("open/inside"), &places),
        Refusal::OthersAbove
    );
    assert_eq!(
        refusal(home.join("open/new"), &places),
        Refusal::OthersAbove
    );
    // Sticky, but not the system's.
    mode("open", 0o1777);
    assert_eq!(
        refusal(home.join("open/inside"), &places),
        Refusal::OthersAbove
    );
    mode("open", 0o755);
    mode("open/inside", 0o500);
    assert_eq!(
        refusal(home.join("open/inside"), &places),
        Refusal::NotWritable
    );
    assert_eq!(
        refusal(home.join("open/inside/x"), &places),
        Refusal::NotWritable
    );
    mode("open/inside", 0o700);

    places.sandbox = Some(Sandbox {
        app_id: "app".into(),
        granted: vec![home.join("open")],
    });
    check(&home.join("x"), &places, &[]).unwrap();
    let outside = dir.path().join("outside");
    assert_eq!(
        refusal(&outside, &places),
        Refusal::OutsideSandbox {
            command: Some(format!(
                "flatpak override --user --filesystem='{}' app",
                outside.display()
            ))
        }
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_system_in_memory_is_a_temporary_folder() {
    let shm = Path::new("/dev/shm");
    let dir = tempfile::tempdir_in(shm).unwrap();
    let mut places = places(dir.path());
    fs::create_dir(dir.path().join("home")).unwrap();
    places.refuse_memory = true;
    assert_eq!(
        refusal(dir.path().join("home/x"), &places),
        Refusal::Temporary
    );
}

#[test]
fn roots_do_not_overlap() {
    let world = World::new();
    let home = world.dir.path().join("home");
    let places = places(world.dir.path());
    fs::create_dir(world.path("inside")).unwrap();
    symlink(world.path("inside"), home.join("link")).unwrap();
    let others = [OtherRoot {
        account: "a".into(),
        path: world.root.path().to_owned(),
    }];
    let account = || "a".to_owned();
    let refused = |path: &Path| match check(path, &places, &others) {
        Err(CheckError::Refused(refusal)) => refusal,
        other => panic!("{other:?}"),
    };
    let synced = Refusal::AlreadySynced { account: account() };
    assert_eq!(refused(world.root.path()), synced);
    let inside = Refusal::InsideOther { account: account() };
    assert_eq!(refused(&world.path("inside")), inside);
    assert_eq!(refused(&world.path("new")), inside);
    assert_eq!(refused(&home.join("link")), inside);

    let deep = [OtherRoot {
        account: "a".into(),
        path: home.join("work/not there now"),
    }];
    let result = check(&home.join("work"), &places, &deep);
    assert!(matches!(
        result,
        Err(CheckError::Refused(Refusal::ContainsOther { .. }))
    ));
}

#[test]
fn a_check_says_what_is_there() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let places = places(dir.path());
    let found = |path: &str| check(&home.join(path), &places, &[]).unwrap();
    let new = found("a/b");
    assert_eq!(new.found, Found::New);
    assert_eq!(new.token.path(), resolved(&home).join("a/b"));
    assert_eq!(new.link_to, None);
    assert!(!home.join("a").exists(), "a check changes nothing");
    fs::create_dir(home.join("a")).unwrap();
    assert_eq!(found("a").found, Found::Empty);
    fs::create_dir(home.join("a/b")).unwrap();
    fs::write(home.join("a/b/c"), "").unwrap();
    symlink("x", home.join("a/d")).unwrap();
    let holds = Found::Holds(Contents {
        files: 1,
        folders: 1,
        others: 1,
        more: false,
    });
    assert_eq!(found("a").found, holds);
    symlink("a", home.join("link")).unwrap();
    for path in ["link", "link/"] {
        let link = found(path);
        assert_eq!(link.link_to.as_deref(), Some(link.token.path()), "{path}");
        assert_eq!(link.token.path().file_name(), Some(OsStr::new("a")));
    }
}

#[test]
fn a_folder_is_bound_only_as_it_was_checked() {
    let dir = folder_here();
    let home = dir.path().join("home");
    let places = places(dir.path());
    let path = home.join("a/b");
    let checked = check(&path, &places, &[]).unwrap();
    // Made by somebody else in between.
    fs::create_dir_all(&path).unwrap();
    let result = bind(&checked.token, &checked.found, &places, &[]);
    let Err(CheckError::Changed(now)) = result else {
        panic!("{result:?}")
    };
    assert_eq!(now.found, Found::Empty);
    // Another folder of the same name.
    fs::rename(&path, home.join("old")).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        bind(&now.token, &now.found, &places, &[]),
        Err(CheckError::Changed(_))
    ));
    // Files that came in: the user has not agreed to merge them.
    let checked = check(&path, &places, &[]).unwrap();
    fs::write(path.join("x"), "").unwrap();
    assert!(matches!(
        bind(&checked.token, &checked.found, &places, &[]),
        Err(CheckError::Changed(_))
    ));
    let checked = check(&path, &places, &[]).unwrap();
    bind(&checked.token, &checked.found, &places, &[]).unwrap();
    // The marker alone does not make a folder full.
    fs::remove_file(path.join("x")).unwrap();
    assert_eq!(check(&path, &places, &[]).unwrap().found, Found::Empty);
}

#[test]
fn a_new_root_is_only_the_users() {
    let dir = folder_here();
    let path = dir.path().join("home/a/b");
    bind_at(dir.path(), &path);
    for folder in [path.as_path(), path.parent().unwrap()] {
        expect_private(folder, 0o700);
    }
    assert_eq!(
        fs::read_dir(&path).unwrap().count(),
        1,
        "only the marker is left"
    );
}

#[test]
fn a_root_is_known_again_and_nothing_else_is_taken_for_it() {
    let world = World::new();
    let (path, record) = (world.root.path().to_owned(), world.root.record());
    let moved = path.with_extension("moved");
    let marker = path.join(".asya-drive-root");
    let same = || SyncRoot::open(&path, record);
    let check = |expected: fn(&RootProblem) -> bool| {
        let problem = same().unwrap_err();
        assert!(expected(&problem), "{problem:?}");
        let problem = world.root.still_there().unwrap_err();
        assert!(expected(&problem), "{problem:?}");
    };
    assert_eq!(same().unwrap().record(), record);
    world.root.still_there().unwrap();

    fs::rename(&path, &moved).unwrap();
    check(|problem| matches!(problem, RootProblem::Missing));
    // The empty folder a disk is mounted on.
    fs::create_dir(&path).unwrap();
    check(|problem| matches!(problem, RootProblem::Replaced));
    // A copy, marker included.
    fs::copy(moved.join(".asya-drive-root"), &marker).unwrap();
    check(|problem| matches!(problem, RootProblem::Replaced));
    fs::remove_dir_all(&path).unwrap();
    symlink(&moved, &path).unwrap();
    check(|problem| matches!(problem, RootProblem::NotAFolder));
    remove_link(&path);
    fs::write(&path, "").unwrap();
    check(|problem| matches!(problem, RootProblem::NotAFolder));
    fs::remove_file(&path).unwrap();
    fs::rename(&moved, &path).unwrap();
    same().unwrap();

    // Emptied.
    fs::remove_file(&marker).unwrap();
    check(|problem| matches!(problem, RootProblem::Unmarked));
    SyncRoot::mark_again(&path, record).unwrap();
    world.root.still_there().unwrap();
    fs::write(&marker, "my notes").unwrap();
    check(|problem| matches!(problem, RootProblem::OtherMarker));
    assert!(SyncRoot::mark_again(&path, record).is_err());
    assert_eq!(fs::read_to_string(&marker).unwrap(), "my notes");
}

#[test]
fn an_older_copy_of_the_root_is_not_taken_for_it() {
    let mut world = World::new();
    let path = world.root.path().to_owned();
    let marker = path.join(".asya-drive-root");
    let open = |record| SyncRoot::open(&path, record);
    let first = world.root.record();
    let clone = fs::read(&marker).unwrap();
    // The program stopped before it had stored what the marker says by then.
    let second = world.root.begin_cycle().unwrap();
    assert_eq!((second.round, second.id), (first.round + 1, first.id));
    assert_eq!(open(first).unwrap().record(), second);
    world.root.still_there().unwrap();
    assert_eq!(
        walk(&path),
        std::slice::from_ref(&marker),
        "nothing else is left"
    );
    assert_eq!(world.root.begin_cycle().unwrap(), second, "once in a cycle");
    let third = world.root.end_cycle().unwrap();
    assert_eq!(third.round, second.round + 1);
    assert_eq!(world.root.end_cycle().unwrap(), third);
    // A database from a backup.
    assert!(matches!(open(first), Err(RootProblem::Newer)));
    assert!(matches!(
        SyncRoot::mark_again(&path, first),
        Err(RootProblem::Newer)
    ));
    // The disk's clone from before.
    fs::write(&marker, &clone).unwrap();
    for record in [second, third] {
        assert!(matches!(open(record), Err(RootProblem::Older)));
        assert!(matches!(
            SyncRoot::mark_again(&path, record),
            Err(RootProblem::Older)
        ));
    }
    assert!(matches!(world.root.still_there(), Err(RootProblem::Older)));
    // Marked again it is where the database is.
    fs::remove_file(&marker).unwrap();
    assert_eq!(SyncRoot::mark_again(&path, third).unwrap().record(), third);
    open(third).unwrap();
}

/// The disk's clone is made in the middle of a cycle that a crash ends: it lacks what was synced
/// after it, and nothing tells it from the root.
#[test]
fn after_a_cycle_that_did_not_finish_nothing_is_absent() {
    let mut world = World::new();
    let path = world.root.path().to_owned();
    let absent = |root: &SyncRoot| {
        let (_, scanned) = world_scan(root);
        root.absent(&scanned, [missing("synced since", NOBODY)])
    };
    assert_eq!(absent(&world.root).unwrap().len(), 1);
    let begun = world.root.begin_cycle().unwrap();
    assert!(!world.root.is_unfinished(), "it is under way");
    assert_eq!(absent(&world.root).unwrap().len(), 1);

    let mut root = SyncRoot::open(&path, begun).unwrap();
    assert!(root.is_unfinished());
    assert!(matches!(absent(&root), Err(NoAbsence::Unfinished)));
    // In all of the next cycle.
    assert_eq!(root.begin_cycle().unwrap(), begun);
    assert!(matches!(absent(&root), Err(NoAbsence::Unfinished)));
    assert!(SyncRoot::open(&path, begun).unwrap().is_unfinished());
    let ended = root.end_cycle().unwrap();
    assert_eq!(absent(&root).unwrap().len(), 1);
    // Also when the end was not stored.
    for record in [begun, ended] {
        let root = SyncRoot::open(&path, record).unwrap();
        assert_eq!(root.record(), ended);
        assert_eq!(absent(&root).unwrap().len(), 1);
    }
}

/// Windows takes every online-only file away when the folder is registered anew: that is no deletion of the user's.
#[test]
fn what_is_about_to_go_is_made_known_first() {
    let mut world = World::new();
    let path = world.root.path().to_owned();
    let bound = world.root.record();
    SyncRoot::leave_unfinished(&path).unwrap();
    let mut root = SyncRoot::open(&path, bound).unwrap();
    assert!(root.is_unfinished());
    let (_, scanned) = world_scan(&root);
    let absent = root.absent(&scanned, [missing("online only", NOBODY)]);
    assert!(matches!(absent, Err(NoAbsence::Unfinished)));
    let ended = root.end_cycle().unwrap();
    assert!(!SyncRoot::open(&path, ended).unwrap().is_unfinished());

    // Once more changes nothing, nor does it for a cycle a crash ended.
    let begun = root.begin_cycle().unwrap();
    SyncRoot::leave_unfinished(&path).unwrap();
    SyncRoot::leave_unfinished(&path).unwrap();
    assert_eq!(SyncRoot::open(&path, begun).unwrap().record(), begun);

    // With an end that was not stored the root stops instead.
    world.root = root;
    world.root.end_cycle().unwrap();
    SyncRoot::leave_unfinished(&path).unwrap();
    let open = SyncRoot::open(&path, begun);
    assert!(matches!(open, Err(RootProblem::Newer)));

    let other = path.join("not a root");
    let missing = SyncRoot::leave_unfinished(&other);
    assert!(matches!(missing, Err(RootProblem::Missing)));
    fs::create_dir(&other).unwrap();
    SyncRoot::leave_unfinished(&other).unwrap();
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
}

fn world_scan(root: &SyncRoot) -> (Seen, Scanned) {
    let mut seen = Seen::default();
    let scanned = root.scan(&rel(""), ScanOptions::default(), &mut |event| {
        seen.take(event);
        std::ops::ControlFlow::Continue(())
    });
    (seen, scanned.unwrap())
}

#[test]
fn a_round_nobody_can_have_counted_gives_a_new_marker() {
    for (round, is_kept) in [
        (0, true),
        (7, true),
        ((1 << 48) - 1, true),
        (1 << 48, false),
        (u64::MAX, false),
    ] {
        let world = World::new();
        let marker = world.path(".asya-drive-root");
        let text = fs::read_to_string(&marker).unwrap();
        let text = text.replace(&format!(" {:016x}", 0), &format!(" {round:016x}"));
        fs::write(&marker, &text).unwrap();
        let old = world.root.record();
        let mut root = bind_at(world.dir.path(), world.root.path());
        assert_eq!(root.record().id == old.id, is_kept, "{round}");
        assert_eq!(root.record().round, if is_kept { round } else { 0 });
        if is_kept {
            assert_eq!(fs::read_to_string(&marker).unwrap(), text);
        }
        let record = root.begin_cycle().unwrap();
        SyncRoot::open(root.path(), record).unwrap();
        assert_eq!(walk(root.path()).len(), 1);
    }
}

#[test]
fn a_copy_of_a_root_gets_a_marker_of_its_own() {
    let world = World::new();
    let places = places(world.dir.path());
    let original = world.root.record();
    let copy = world.dir.path().join("home/Copy");
    let marker = ".asya-drive-root";
    let make_copy = || {
        let _ = fs::remove_dir_all(&copy);
        fs::create_dir(&copy).unwrap();
        fs::copy(world.path(marker), copy.join(marker)).unwrap();
    };
    let as_copy = |path: &Path, original: &RootRecord| {
        let checked = check(path, &places, &[]).unwrap();
        bind_copy(&checked.token, &checked.found, &places, &[], original)
    };
    make_copy();
    // Bound as usual it keeps the marker, which the database then refuses.
    assert_eq!(bind_at(world.dir.path(), &copy).record().id, original.id);
    let steps = count_steps(|| {
        let root = as_copy(&copy, &original).unwrap();
        assert_ne!(root.record().id, original.id);
        assert_eq!(root.record().round, 0);
        SyncRoot::open(&copy, root.record()).unwrap();
    });
    assert!(steps >= 6, "{steps}");
    // Whenever it is cut short, it can be done again.
    for at in 0..steps {
        make_copy();
        at_steps(once_at(at, || crash()), || {
            drop(as_copy(&copy, &original));
        });
        assert_ne!(as_copy(&copy, &original).unwrap().record().id, original.id);
        assert_eq!(walk(&copy).len(), 1, "step {at}");
    }
    // The root itself, also when it was moved, keeps its own.
    let before = fs::read(world.path(marker)).unwrap();
    let is_original = |path: &Path| {
        assert!(matches!(
            as_copy(path, &original),
            Err(CheckError::Root(RootProblem::Original))
        ));
        assert_eq!(fs::read(path.join(marker)).unwrap(), before);
    };
    is_original(world.root.path());
    let moved = world.dir.path().join("home/Moved");
    fs::rename(world.root.path(), &moved).unwrap();
    is_original(&moved);
    // The same inode, but behind: a clone of the whole disk.
    let ahead = RootRecord {
        round: original.round + 1,
        ..original
    };
    assert_ne!(as_copy(&moved, &ahead).unwrap().record().id, original.id);
    // Another root's marker is not this one's business.
    let other = bind_at(world.dir.path(), &world.dir.path().join("home/Other"));
    let kept = as_copy(other.path(), &original).unwrap();
    assert_eq!(kept.record(), other.record());
}

#[test]
fn a_root_on_another_disk_is_another_root() {
    let world = World::new();
    let record = world.root.record();
    let open = |disk| {
        let record = RootRecord { disk, ..record };
        SyncRoot::open(world.root.path(), record)
    };
    // A kernel that does not say, now or then.
    open(None).unwrap();
    if let Some(disk) = record.disk {
        let mut other = disk.to_bytes();
        other[15] ^= 1;
        let other = open(Some(DiskId::from_bytes(other)));
        assert!(matches!(other, Err(RootProblem::Replaced)));
        assert_eq!(DiskId::from_bytes(disk.to_bytes()), disk);
    }
}

#[test]
fn a_crash_or_failure_while_counting_a_round_leaves_a_root_that_opens() {
    let steps = {
        let mut world = World::new();
        count_steps(|| assert!(world.root.begin_cycle().is_ok()))
    };
    assert!(steps >= 4, "{steps}");
    let mut rounds = std::collections::BTreeSet::new();
    for crashes in [true, false] {
        for at in 0..steps {
            let mut world = World::new();
            let record = world.root.record();
            let hook = once_at(at, move || {
                if crashes {
                    crash()
                }
                Err(Failure::NoSpace.into())
            });
            let result = at_steps(hook, || world.root.begin_cycle());
            assert!(!matches!(result, Some(Ok(_))));
            let mut root = SyncRoot::open(world.root.path(), record).unwrap();
            rounds.insert(root.record().round - record.round);
            root.begin_cycle().unwrap();
            let next = root.end_cycle().unwrap();
            assert_eq!(next, SyncRoot::open(root.path(), next).unwrap().record());
            assert_eq!(walk(root.path()).len(), 1, "step {at}");
        }
    }
    assert_eq!(rounds.into_iter().collect::<Vec<_>>(), [0, 1]);
}

#[test]
fn the_marker_never_overwrites_a_file_of_the_users() {
    // Empty, zeros, and what looks like the beginning of a marker.
    for content in ["", "\0\0\0\0", "asya-drive sync root 1\n"] {
        let dir = folder_here();
        let path = dir.path().join("home/OneDrive");
        fs::create_dir(&path).unwrap();
        fs::write(dir.path().join("precious"), content).unwrap();
        for name in [
            ".asya-drive-root",
            ".asya-drive-root-new",
            ".asya-drive-root-try",
        ] {
            fs::hard_link(dir.path().join("precious"), path.join(name)).unwrap();
            let places = places(dir.path());
            let checked = check(&path, &places, &[]).unwrap();
            let bound = bind(&checked.token, &checked.found, &places, &[]);
            assert!(bound.is_err(), "{name}");
            assert_eq!(
                fs::read_to_string(dir.path().join("precious")).unwrap(),
                content
            );
            fs::remove_file(path.join(name)).unwrap();
        }
    }
    // One that takes the marker's name at the last moment is put back.
    let mut world = World::new();
    let marker = world.path(".asya-drive-root");
    let hook = move |step: &'static str| {
        if step == "place the marker" {
            save_by_rename(&marker, "mine");
        }
        Ok(())
    };
    let result = at_steps(hook, || world.root.begin_cycle());
    assert!(matches!(
        result,
        Some(Err(Error::Changed(Unexpected::Other)))
    ));
    assert_eq!(world.read(".asya-drive-root"), "mine");
    assert_eq!(walk(world.root.path()).len(), 1);
}

#[test]
fn a_crash_while_binding_leaves_a_folder_that_can_be_bound() {
    let bind = |dir: &Path| bind_at(dir, &dir.join("home/OneDrive"));
    let steps = {
        let dir = folder_here();
        count_steps(|| drop(bind(dir.path())))
    };
    assert!(steps >= 6, "{steps}");
    for at in 0..steps {
        let dir = folder_here();
        at_steps(once_at(at, || crash()), || drop(bind(dir.path())));
        let root = bind(dir.path());
        SyncRoot::open(root.path(), root.record()).unwrap();
        // Bound again, it keeps its number.
        assert_eq!(bind(dir.path()).record(), root.record());
        assert_eq!(
            walk(root.path()),
            [root.path().join(".asya-drive-root")],
            "no file is left, step {at}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_places_follow_the_environment() {
    let home = Path::new("/home/u");
    let places = Places::new(
        home,
        |name| match name {
            "XDG_CONFIG_HOME" => Some(std::ffi::OsString::from("/data/config")),
            "XDG_STATE_HOME" => Some(std::ffi::OsString::from("relative")),
            _ => None,
        },
        OsStr::new("/usr/bin:/home/u/tools::relative:/:/home/u"),
    );
    let has =
        |list: &[std::path::PathBuf], path: &str| list.iter().any(|item| item == Path::new(path));
    assert!(has(&places.settings, "/data/config"));
    assert!(has(&places.settings, "/home/u/.config"));
    assert!(has(&places.own, "/data/config/asya-drive"));
    assert!(!has(&places.settings, "relative"));
    assert_eq!(
        places.programs,
        ["/home/u/bin", "/usr/bin", "/home/u/tools"].map(std::path::PathBuf::from)
    );
}

#[test]
fn names_that_cannot_be_used_in_a_folder_are_refused() {
    let world = World::new();
    let name = |folder: &str, name: &str| world.root.new_name(&rel(folder), name);
    assert!(name("", "x").is_ok());
    let systems = if cfg!(target_os = "linux") {
        [".Trash-1000", "lost+found"]
    } else if cfg!(windows) {
        ["$RECYCLE.BIN", "System Volume Information"]
    } else {
        [".Trashes", ".fseventsd"]
    };
    for system in systems {
        assert_eq!(name("", system), Err(NameProblem::System));
    }
    assert!(name("a", ".Trash-1000").is_ok());
    assert!(name("", ".Trash-old").is_ok());
    let deep = vec!["x".repeat(250); if cfg!(windows) { 130 } else { 16 }].join("/");
    assert_eq!(name(&deep, "x"), Err(NameProblem::PathTooLong));
}

/// The disk itself is asked: what it finds under another spelling has to be known as the same name.
#[test]
fn the_names_a_disk_takes_for_one_are_known() {
    let world = World::new();
    let written = "Plan é";
    std::fs::write(world.root.path().join(written), "x").unwrap();
    let key = |name: &str| {
        let key = world.root.same_name_key(name);
        key.unwrap_or_else(|| name.to_owned())
    };
    for other in [
        written,
        "plan é",
        "PLAN É",
        "Plan e\u{301}",
        "pLAN E\u{301}",
        "Plan e",
    ] {
        let is_found = world.root.path().join(other).exists();
        assert_eq!(key(other) == key(written), is_found, "{other:?}");
    }
}

/// Only a folder that is certainly gone is given up. One that is only out of reach comes back.
#[test]
fn a_root_is_gone_only_where_its_place_can_be_seen() {
    // Windows moves no folder that is open.
    let World {
        dir: _dir, root, ..
    } = World::new();
    let (path, bound) = (root.path().to_owned(), root.record());
    drop(root);
    assert!(!bound.is_gone_from(&path));
    // The folder above is not there: a disk that is not connected looks the same.
    assert!(!bound.is_gone_from(&path.join("no/such/folder")));
    assert!(bound.is_gone_from(&path.with_file_name("another name")));
    let away = path.with_file_name("moved away");
    fs::rename(&path, &away).unwrap();
    assert!(bound.is_gone_from(&path));
    assert!(!bound.is_gone_from(&away));
    // Another folder in its place is not it.
    fs::create_dir(&path).unwrap();
    assert!(bound.is_gone_from(&path));
}

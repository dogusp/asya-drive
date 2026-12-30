//! Which programs have files of a folder open (DESIGN §20.4): they are asked to close them before the folder is
//! moved, as what they have open would go on in the storage folder, past the mount.
//!
//! Only the user's own processes can be looked into. What belongs to another user has nothing in a folder of the
//! user's that others cannot write to, and it is not named.

use std::{collections::BTreeSet, fs, os::unix::ffi::OsStrExt as _, path::Path};

use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

/// The most programs that are named.
const NAMED: usize = 20;

/// The names of the programs that have something in `folder` open, run from there or stand in it. Not this one.
/// **This blocks.**
pub(super) fn programs_in(folder: &Path) -> Vec<String> {
    let leads_there = |link: &Path| fs::read_link(link).is_ok_and(|to| to.starts_with(folder));
    let is_mapped = |line: &[u8]| {
        let at = line.iter().position(|byte| *byte == b'/');
        at.is_some_and(|at| Path::new(std::ffi::OsStr::from_bytes(&line[at..])).starts_with(folder))
    };
    named(|process| uses(process, &leads_there, &is_mapped))
}

/// The same for the file system with the device number `device`, also when it is no longer in view: what is open there has
/// no path any more. The file systems themselves are asked nothing. **This blocks.**
pub(super) fn programs_on(device: (u32, u32)) -> Vec<String> {
    let leads_there = |link: &Path| {
        let found = statx(CWD, link, AtFlags::STATX_DONT_SYNC, StatxFlags::empty());
        found.is_ok_and(|found| (found.stx_dev_major, found.stx_dev_minor) == device)
    };
    // `proc_pid_maps(5)`: the addresses, the permissions, the offset, the device.
    let number = format!("{:02x}:{:02x}", device.0, device.1);
    let is_mapped =
        |line: &[u8]| line.split(|byte| *byte == b' ').nth(3) == Some(number.as_bytes());
    named(|process| uses(process, &leads_there, &is_mapped))
}

/// The names of the processes that `is_one` says yes to, by their folders in `/proc`.
fn named(is_one: impl Fn(&Path) -> bool) -> Vec<String> {
    let Ok(processes) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let own = std::process::id();
    let mut names = BTreeSet::new();
    for process in processes.flatten() {
        let number = process.file_name();
        let Some(number) = number.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let process = process.path();
        if number != own && is_one(&process) {
            // The kernel cuts a long name, also within a character: it is a program all the same.
            let name = fs::read(process.join("comm")).unwrap_or_default();
            let name = String::from_utf8_lossy(&name);
            let name = name.trim();
            // A process that ended in this moment has none, and has nothing open any more either.
            if !name.is_empty() {
                names.insert(name.to_owned());
            }
        }
    }
    names.into_iter().take(NAMED).collect()
}

/// Whether the process whose folder in `/proc` is `process` uses something that `leads_there`, or has it mapped, as a
/// line of its table says.
fn uses(
    process: &Path,
    leads_there: &dyn Fn(&Path) -> bool,
    is_mapped: &dyn Fn(&[u8]) -> bool,
) -> bool {
    if ["cwd", "root", "exe"]
        .iter()
        .any(|link| leads_there(&process.join(link)))
    {
        return true;
    }
    let Ok(open) = fs::read_dir(process.join("fd")) else {
        return false;
    };
    if open.flatten().any(|file| leads_there(&file.path())) {
        return true;
    }
    // A file that is mapped needs no descriptor.
    let maps = fs::read(process.join("maps")).unwrap_or_default();
    maps.split(|byte| *byte == b'\n').any(is_mapped)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::{
        io::{BufRead as _, BufReader},
        process::{Command, Stdio},
    };

    use super::*;

    #[test]
    fn a_program_with_a_file_open_is_named() {
        let dir = crate::testing::temporary_folder();
        let folder = dir.path().join("OneDrive");
        let other = dir.path().join("OneDrive2");
        for folder in [&folder, &other] {
            fs::create_dir(folder).unwrap();
            fs::write(folder.join("a.txt"), "a").unwrap();
        }
        assert_eq!(programs_in(&folder), Vec::<String>::new());
        let mut program = Command::new("/bin/sh")
            .args(["-c", "exec 3<\"$1\"; echo ready; read -r _", "sh"])
            .arg(folder.join("a.txt"))
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut said = BufReader::new(program.stdout.take().unwrap());
        said.read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n");
        assert_eq!(programs_in(&folder).len(), 1);
        // Compared name by name.
        assert_eq!(programs_in(&other), Vec::<String>::new());
        drop(program.stdin.take());
        program.wait().unwrap();
        assert_eq!(programs_in(&folder), Vec::<String>::new());
    }

    /// The kernel keeps 15 bytes of a name, which can end within a character.
    #[test]
    fn a_program_whose_name_was_cut_is_named_too() {
        let dir = crate::testing::temporary_folder();
        let tools = dir.path().join("tools");
        let folder = dir.path().join("OneDrive");
        fs::create_dir(&tools).unwrap();
        fs::create_dir(&folder).unwrap();
        // The second byte of the last letter is the 16th.
        let program = tools.join("abcdefghijklmn\u{e9}");
        // Not a copy: a program that another test starts meanwhile has it open for writing for a moment, and then it can't run.
        std::os::unix::fs::symlink("/bin/sh", &program).unwrap();
        let mut running = Command::new(&program)
            .args(["-c", "read -r _"])
            .current_dir(&folder)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let named = programs_in(&folder);
        drop(running.stdin.take());
        running.wait().unwrap();
        assert_eq!(named, ["abcdefghijklmn\u{fffd}"]);
    }

    #[test]
    fn what_this_program_has_open_does_not_count() {
        let dir = crate::testing::temporary_folder();
        let file = dir.path().join("a.txt");
        fs::write(&file, "a").unwrap();
        let _open = fs::File::open(&file).unwrap();
        assert_eq!(programs_in(dir.path()), Vec::<String>::new());
    }
}

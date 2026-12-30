//! Mounting and unmounting through the system's `fusermount3`, the one program that a user without rights may do it
//! with. It is setuid root, so it cannot run below a process with `NoNewPrivileges`: this is for `asya-drive-mount`.

use std::{
    collections::BTreeSet,
    io::{self, IoSliceMut},
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};

use crate::{
    mounts::{MountId, SUBTYPE, Table, There, located, mount_of, mounted_at},
    place::{PlaceProblem, Ready},
};

/// Where it is looked for. Not in `PATH`: whoever starts this program sets that.
const PROGRAMS: [&str; 4] = [
    "/usr/bin/fusermount3",
    "/bin/fusermount3",
    "/usr/sbin/fusermount3",
    // NixOS, where setuid programs are nowhere else.
    "/run/wrappers/bin/fusermount3",
];

/// How long it may take. It asks only the disk of the place.
const PATIENCE: Duration = Duration::from_secs(20);

/// How many mounts may lie over each other at one place: what is left of daemons that crashed.
const LAYERS: usize = 16;

/// Why there is no mount, or why it is still there.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MountProblem {
    /// `fusermount3` is not installed (the package `fuse3`).
    #[error("fusermount3 is not installed")]
    NoFuse,
    /// The place is not one for a mount.
    #[error(transparent)]
    Place(#[from] PlaceProblem),
    /// `fusermount3` refused, with what it said.
    #[error("fusermount3 refused: {0}")]
    Refused(String),
    /// The system reported an error.
    #[error("mounting failed")]
    System(#[from] io::Error),
}

/// Whether a mount of ours is at `place`, also one that no longer answers. One that something else lies over is not: who
/// goes there does not come to it.
///
/// # Errors
///
/// What the system says of the folders above it or of its table of mounts.
pub fn is_mounted(place: &Path) -> io::Result<bool> {
    Ok(mounted_at(place)?.is_some())
}

/// Mounts our file system at `place` and returns the open `/dev/fuse` that answers for it. The mount is there from
/// now on, but every question to it waits until somebody serves it ([`serve`](crate::serve)).
///
/// What an earlier daemon left there is unmounted first.
///
/// # Errors
///
/// [`MountProblem`]. Nothing is mounted then.
pub fn mount(place: &Path) -> Result<OwnedFd, MountProblem> {
    unmount(place)?;
    let ready = Ready::check(place)?;
    let before = Table::now()?;
    let options =
        format!("rw,nosuid,nodev,default_permissions,fsname=asya-drive,subtype={SUBTYPE}");
    let (ours, theirs) = UnixStream::pair()?;
    ours.set_read_timeout(Some(PATIENCE))?;
    let mut child = fusermount()?
        .args(["-o", options.as_str(), "--"])
        .arg(&ready.path)
        // It sends the open device through this socket, which is its standard input.
        .env("_FUSE_COMMFD", "0")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .spawn()?;
    let device = receive(&ours);
    drop(ours);
    if device.is_err() {
        // It hangs on something.
        let _ = child.kill();
    }
    let number = device.as_ref().ok().and_then(Option::as_ref);
    let number = number.and_then(mount_of);
    let done = finished(child).and_then(|output| match device {
        Ok(Some(device)) if output.status.success() => {
            let here = mounted_at(&ready.path)?;
            // It is over the folder that was looked at, and over no other that got its name in this moment.
            if here.is_none() || number.is_some_and(|id| here != Some(id)) || !ready.is_there()? {
                return Err(MountProblem::Refused("the folder was moved".into()));
            }
            // First closed, then looked at: what is not in there now does not come any more.
            ready.close()?;
            if !ready.is_empty()? {
                return Err(PlaceProblem::Taken.into());
            }
            Ok(device)
        }
        Ok(_) => Err(refused(&output, &ready.path)),
        Err(problem) => Err(problem.into()),
    });
    if done.is_err() {
        // It may be mounted all the same, and without its device it is dead.
        if let Err(problem) = take_back(&ready, &before, number) {
            tracing::warn!(error = %problem, "a mount that failed may still be there");
        }
    }
    done
}

/// Unmounts what has just been mounted, wherever it went.
fn take_back(ready: &Ready, before: &Table, number: Option<MountId>) -> Result<(), MountProblem> {
    if let Some(id) = number {
        return unmount_all_of(id);
    }
    // The device did not come, or the kernel does not say its number: then only what is new at the two places where it
    // can be is known to be this one.
    let known: BTreeSet<u64> = before.ours().map(|entry| entry.mount).collect();
    let places = [ready.path.clone(), ready.now_at()?];
    let new: BTreeSet<MountId> = (Table::now()?.ours())
        .filter(|entry| !known.contains(&entry.mount) && places.contains(&entry.place))
        .map(|entry| entry.id)
        .collect();
    new.into_iter().try_for_each(unmount_all_of)
}

/// Waits for `fusermount3`, but not for ever.
fn finished(mut child: Child) -> Result<Output, MountProblem> {
    let begun = Instant::now();
    while child.try_wait()?.is_none() {
        if begun.elapsed() > PATIENCE {
            let _ = child.kill();
            // Whatever it hangs on: it is not waited for here.
            let _ = thread::Builder::new().spawn(move || child.wait());
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(child.wait_with_output()?)
}

/// Takes our mounts at `place` away. Files that are open stay usable for those who have them, as long as the daemon
/// serves them. Nothing happens where none is; what others mounted is left alone, also when one of ours lies below it.
///
/// # Errors
///
/// [`MountProblem`] when it is still mounted.
pub fn unmount(place: &Path) -> Result<(), MountProblem> {
    let place = located(place)?;
    for _ in 0..LAYERS {
        match Table::now()?.at(&place) {
            There::None => return Ok(()),
            There::Covered => return Err(covered()),
            There::Ours(_) => take_off(&place)?,
        }
    }
    Err(again_and_again())
}

/// Takes the mount `id` away, wherever it is now: a folder above it can have another name since. Nothing happens when it is
/// not mounted any more. Other mounts of ours at the same place stay, unless they lie over it.
///
/// # Errors
///
/// [`MountProblem`] when it is still mounted.
pub fn unmount_all_of(id: MountId) -> Result<(), MountProblem> {
    // The kernel gives the number to the next mount as soon as this one is gone, and that can be another folder's. So
    // only what is there now is meant, and each of them is taken away once.
    let mut left = Table::now()?.mounts_of(id);
    let mut last = None;
    for _ in 0..LAYERS {
        let table = Table::now()?;
        left.retain(|mount| table.has(*mount, id));
        if left.is_empty() {
            return Ok(());
        }
        let top = table.top_over(&left).ok_or_else(covered)?;
        match take_off(&top.place) {
            Ok(()) => {
                left.remove(&top.mount);
            }
            // Perhaps the folder was renamed in this moment.
            Err(problem @ MountProblem::Refused(_)) => last = Some(problem),
            Err(problem) => return Err(problem),
        }
    }
    if left.is_empty() {
        return Ok(());
    }
    Err(last.unwrap_or_else(again_and_again))
}

/// Takes one mount off a place. `fusermount3` knows it only by its path, so what lies on top there has to be ours.
fn take_off(place: &Path) -> Result<(), MountProblem> {
    // Lazily: an unmount that waits for open files would never come to an end while a program sits in the folder.
    let child = fusermount()?
        .args(["-u", "-z", "--"])
        .arg(place)
        .stdin(Stdio::null())
        .spawn()?;
    let output = finished(child)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(refused(&output, place))
    }
}

fn covered() -> MountProblem {
    MountProblem::Refused("something else is mounted over the folder".into())
}

fn again_and_again() -> MountProblem {
    MountProblem::Refused("it is mounted again and again".into())
}

fn fusermount() -> Result<Command, MountProblem> {
    let program = PROGRAMS.iter().find(|program| Path::new(program).is_file());
    let mut command = Command::new(program.ok_or(MountProblem::NoFuse)?);
    command
        .env_clear()
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    Ok(command)
}

fn refused(output: &Output, place: &Path) -> MountProblem {
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said.trim();
    tracing::debug!(said, "fusermount3 refused");
    MountProblem::Refused(without_place(said, place))
}

/// What `fusermount3` said without the name of the folder, which can hold the name of an organisation: this text goes to
/// the log and to the window.
fn without_place(said: &str, place: &Path) -> String {
    let mut said = said.replace(&*place.to_string_lossy(), "the folder");
    if let Some(name) = place.file_name() {
        said = said.replace(&*name.to_string_lossy(), "the folder");
    }
    said.chars().take(400).collect()
}

/// The open file that comes through a socket; `None` when it was closed without one.
fn receive(socket: &UnixStream) -> io::Result<Option<OwnedFd>> {
    let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut byte = [0_u8; 1];
    loop {
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let mut data = [IoSliceMut::new(&mut byte)];
        match recvmsg(socket, &mut data, &mut control, RecvFlags::CMSG_CLOEXEC) {
            Err(rustix::io::Errno::INTR) => continue,
            done => done?,
        };
        let sent = control.drain().find_map(|message| match message {
            RecvAncillaryMessage::ScmRights(mut files) => files.next(),
            _ => None,
        });
        return Ok(sent);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn only_a_prepared_place_is_tried() {
        let folder = tempfile::tempdir().unwrap();
        let refused = mount(folder.path()).unwrap_err();
        assert!(
            matches!(refused, MountProblem::Place(PlaceProblem::NotMeant)),
            "{refused:?}"
        );
        assert!(!is_mounted(folder.path()).unwrap());
        unmount(folder.path()).unwrap();
        unmount_all_of(MountId::new(0, u32::MAX)).unwrap();
    }

    #[test]
    fn what_is_said_does_not_name_the_folder() {
        let place = Path::new("/home/ada/OneDrive - Example");
        let said =
            "fusermount3: user has no write access to mountpoint /home/ada/OneDrive - Example";
        let text = without_place(said, place);
        assert_eq!(
            text,
            "fusermount3: user has no write access to mountpoint the folder"
        );
        assert!(!without_place("bad mount point 'OneDrive - Example'", place).contains("Example"));
    }

    #[test]
    fn a_program_that_ends_is_waited_for() {
        let child = (Command::new("/bin/sh").args(["-c", "echo no >&2; exit 3"]))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = finished(child).unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stderr, b"no\n");
    }

    #[test]
    fn a_closed_socket_brings_nothing() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        drop(theirs);
        assert!(receive(&ours).unwrap().is_none());
    }
}

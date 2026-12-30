//! A program that writes through a memory map. The first write to a page moves the file's times, and
//! every later one, until the system has written the page to the disk, moves nothing at all.

#![allow(
    unsafe_code,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails; a memory map has no safe interface"
)]

mod common;

use std::{fs::File, path::Path};

use asya_drive_local::*;
use common::*;
#[cfg(unix)]
use rustix::mm::{MapFlags, ProtFlags};

const LEN: usize = 8192;

/// A shared map of a file of [`LEN`] bytes, which is closed.
#[derive(Clone, Copy)]
struct Map(*mut u8);

// SAFETY: only one thread at a time writes through it, and not after it was unmapped.
unsafe impl Send for Map {}

impl Map {
    #[cfg(windows)]
    fn of(path: &Path) -> Self {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE},
        };
        let file = File::options().read(true).write(true).open(path).unwrap();
        // SAFETY: a new map at an address the system chooses, of a file that keeps its length; the view keeps the
        // map when its handle is closed.
        let map = unsafe {
            let map = CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                0,
                std::ptr::null(),
            );
            assert!(!map.is_null(), "{}", std::io::Error::last_os_error());
            let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, LEN);
            CloseHandle(map);
            view.Value
        };
        assert!(!map.is_null(), "{}", std::io::Error::last_os_error());
        Self(map.cast())
    }

    #[cfg(unix)]
    fn of(path: &Path) -> Self {
        let file = File::options().read(true).write(true).open(path).unwrap();
        // SAFETY: a new map at an address the system chooses, of a file that keeps its length.
        let map = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                LEN,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::SHARED,
                &file,
                0,
            )
        };
        Self(map.unwrap().cast())
    }

    #[cfg(target_os = "macos")]
    fn write_to_the_disk(self) {
        // SAFETY: the whole map, which is never unmapped.
        unsafe { rustix::mm::msync(self.0.cast(), LEN, rustix::mm::MsyncFlags::SYNC) }.unwrap();
    }

    fn write(self, at: usize, byte: u8) {
        assert!(at < LEN);
        // SAFETY: inside the map, which is there until its last use; nothing in this process holds a
        // reference to it.
        unsafe { self.0.add(at).write_volatile(byte) }
    }
}

/// A file system in memory writes nothing to a disk, so there nothing can be done about this; no
/// sync root is ever on one.
#[cfg(target_os = "macos")]
fn in_memory(_world: &World) -> bool {
    false
}

/// As above.
#[cfg(target_os = "linux")]
fn in_memory(world: &World) -> bool {
    rustix::fs::statfs(world.root.path()).unwrap().f_type == 0x0102_1994
}

fn hash(world: &World, content: &mut Vec<u8>) -> Result<Synced, Error> {
    content.clear();
    world.root.hash_file(&rel("x"), None, content)
}

#[cfg(unix)]
#[test]
fn a_write_through_a_memory_map_is_seen_after_the_file_was_read() {
    let world = World::new();
    if in_memory(&world) {
        return;
    }
    world.write("x", vec![b'.'; LEN]);
    let map = Map::of(&world.path("x"));
    map.write(0, b'1');
    tick();
    let mut content = Vec::new();
    let synced = hash(&world, &mut content).unwrap();
    assert_eq!(content[0], b'1');
    assert_eq!(*synced.state(), world.state("x"));
    // The page was written to before, and is still mapped.
    for (at, byte) in [(1, b'2'), (4096, b'3')] {
        let before = hash(&world, &mut content).unwrap();
        tick();
        map.write(at, byte);
        // A Mac tells it when the page is written to the disk.
        #[cfg(target_os = "macos")]
        map.write_to_the_disk();
        assert!(
            !world.state("x").same_content(before.state()),
            "a write at {at} shows"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_write_through_a_memory_map_at_any_moment_of_reading_is_read_or_noticed() {
    let mut noticed = 0;
    for at in 0.. {
        let world = World::new();
        if in_memory(&world) {
            return;
        }
        world.write("x", vec![b'.'; LEN]);
        let map = Map::of(&world.path("x"));
        // The page waits to be written: without more ado no write to it would show.
        map.write(0, b'1');
        tick();
        let (reached, reach) = flag();
        let hook = once_at(at, move || {
            reach.set(true);
            map.write(1, b'2');
            Ok(())
        });
        let mut content = Vec::new();
        let result = at_steps(hook, || hash(&world, &mut content)).unwrap();
        if !reached.get() {
            break;
        }
        let now = std::fs::read(world.path("x")).unwrap();
        match result {
            Ok(synced) => {
                let same = world.state("x").same_content(synced.state());
                assert!(content == now || !same, "step {at}");
            }
            Err(Error::Changed(_)) => noticed += 1,
            Err(error) => panic!("step {at}: {error:?}"),
        }
    }
    assert!(noticed > 0);
}

/// Windows knows of the map, also when the program has closed the file: it is not even read.
#[cfg(windows)]
#[test]
fn a_file_that_is_mapped_for_writing_is_not_read() {
    let world = World::new();
    world.write("x", vec![b'.'; LEN]);
    let map = Map::of(&world.path("x"));
    map.write(0, b'1');
    let result = hash(&world, &mut Vec::new());
    assert!(matches!(result, Err(Error::InUse)), "{result:?}");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn a_file_that_is_mapped_for_writing_is_in_use() {
    let world = World::new();
    let old = world.write("x", vec![b'.'; LEN]);
    let _map = Map::of(&world.path("x"));
    let ready = world.ready("", "new");
    let result = world.root.replace(&ready, &name("x"), &old);
    assert!(matches!(result, Err(Error::InUse)), "{result:?}");
}

/// A Mac tells nothing of a write while the program has the map, unless the program asks for it to be written to
/// the disk; at the latest when the map goes, `ctime` moves, and the file is read again.
#[cfg(target_os = "macos")]
#[test]
fn a_write_through_a_memory_map_is_seen_when_the_map_goes() {
    for was_written in [false, true] {
        let world = World::new();
        world.write("x", vec![b'.'; LEN]);
        let map = Map::of(&world.path("x"));
        map.write(0, b'1');
        if was_written {
            map.write_to_the_disk();
        }
        tick();
        let before = hash(&world, &mut Vec::new()).unwrap();
        tick();
        map.write(1, b'2');
        // SAFETY: the whole map, which is not used after this.
        unsafe { rustix::mm::munmap(map.0.cast(), LEN) }.unwrap();
        assert!(
            !world.state("x").is_untouched(before.state()),
            "{was_written}"
        );
    }
}

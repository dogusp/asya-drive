//! Writing to the disk what programs changed in a file through memory maps.
#![allow(
    unsafe_code,
    reason = "a memory map has no safe interface; nothing is read or written through this one"
)]

use std::{os::fd::AsFd, ptr};

use rustix::{
    io::Errno,
    mm::{MapFlags, MsyncFlags, ProtFlags},
};

/// Has the system write every changed page of `file` to the disk, whichever program changed it. `fsync` does not
/// ask the memory maps.
pub(super) fn write_pages(file: impl AsFd) -> Result<(), Errno> {
    let size = rustix::fs::fstat(&file)?.st_size;
    let size = usize::try_from(size).map_err(|_| Errno::OVERFLOW)?;
    if size == 0 {
        return Ok(());
    }
    // SAFETY: a new map at an address the system chooses. Nobody gets the address: no byte of it is touched, so it
    // does not matter who changes the file or makes it shorter. It is given back once, with the length it has.
    unsafe {
        let map = rustix::mm::mmap(
            ptr::null_mut(),
            size,
            ProtFlags::READ,
            MapFlags::SHARED,
            file,
            0,
        )?;
        let written = rustix::mm::msync(map, size, MsyncFlags::SYNC);
        rustix::mm::munmap(map, size)?;
        written
    }
}

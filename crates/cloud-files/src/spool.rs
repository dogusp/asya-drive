//! Where a content waits until all of it is here and proven: in memory while it is small, then in a file that only this
//! program has open and that Windows deletes when it is closed, also by a crash.

use std::{
    io::{self, Read as _, Seek as _, SeekFrom, Write as _},
    path::Path,
};

use tempfile::SpooledTempFile;

/// What stays in memory.
const SMALL: usize = 1024 * 1024;

pub(crate) struct Spool {
    file: SpooledTempFile,
    written: u64,
}

impl Spool {
    /// An empty one, for whose content there is room in `folder`.
    pub(crate) fn new(folder: &Path) -> Self {
        Self {
            file: tempfile::spooled_tempfile_in(SMALL, folder),
            written: 0,
        }
    }

    pub(crate) fn written(&self) -> u64 {
        self.written
    }

    pub(crate) fn write(&mut self, piece: &[u8]) -> io::Result<()> {
        self.file.write_all(piece)?;
        self.written += piece.len() as u64;
        Ok(())
    }

    pub(crate) fn restart(&mut self) -> io::Result<()> {
        self.file.set_len(0)?;
        self.file.rewind()?;
        self.written = 0;
        Ok(())
    }

    /// Fills `piece` with what begins at `at`; all of it was written.
    pub(crate) fn read(&mut self, at: u64, piece: &mut [u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(piece)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn it_gives_back_what_was_written_last_also_when_that_is_large() {
        let folder = tempfile::tempdir().unwrap();
        let mut spool = Spool::new(folder.path());
        spool.write(b"what came first").unwrap();
        spool.restart().unwrap();
        assert_eq!(spool.written(), 0);
        for number in 0..5_u8 {
            spool.write(&vec![number; SMALL / 2]).unwrap();
        }
        assert_eq!(spool.written(), SMALL as u64 / 2 * 5);
        let mut piece = [9; 2];
        for number in [4, 0, 2_u8] {
            let at = SMALL as u64 / 2 * u64::from(number);
            spool.read(at, &mut piece).unwrap();
            assert_eq!(piece, [number; 2]);
        }
        assert!(spool.read(spool.written() - 1, &mut piece).is_err());
        drop(spool);
        assert_eq!(folder.path().read_dir().unwrap().count(), 0);
    }
}

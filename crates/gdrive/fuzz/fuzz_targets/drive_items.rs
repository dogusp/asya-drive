//! The parsers of Google's answers about items (pages of a listing and of the change log, one
//! item, errors, the headers of downloads and uploads, stored cursors), fed any bytes: none may
//! panic, and what comes out must hold what the parsers guarantee
//! (`asya_drive_gdrive::fuzzing::drive_items` checks it). The same bytes are read as an answer of the
//! token endpoint too, and as a file on the disk that may be a link file.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|body: &[u8]| {
    asya_drive_gdrive::fuzzing::drive_items(body);
    asya_drive_gdrive::fuzzing::token_answer(body);
    asya_drive_gdrive::fuzzing::link_file(body);
});

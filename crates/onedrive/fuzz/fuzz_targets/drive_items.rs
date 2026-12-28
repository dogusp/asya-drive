//! The parsers of drive items and their pages (delta and children pages, resync errors,
//! timestamps, links, names), fed any bytes: none may panic, and a page that parses must hold
//! what the parser guarantees (`asya_drive_onedrive::fuzzing::drive_items` checks it).

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|body: &[u8]| {
    asya_drive_onedrive::fuzzing::drive_items(body);
});

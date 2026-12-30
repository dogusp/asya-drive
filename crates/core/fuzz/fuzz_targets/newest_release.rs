//! GitHub's answer about the newest release, fed any bytes: it may not panic, and only what has the shape of a
//! version or a date may get through.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let _ = asya_drive_core::fuzzing::newest_release(bytes);
});

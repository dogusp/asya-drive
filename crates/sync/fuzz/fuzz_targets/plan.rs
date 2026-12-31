//! Courses of events on a small disk and a small drive, planned and carried out with crashes,
//! refusals and stale observations. Nothing may panic, no content may be lost, and both sides must
//! agree once nothing changes any more, without and with files on demand (`asya_drive_sync::simulation`).

#![no_main]

use asya_drive_sync::simulation::{Bug, run, run_online, run_online_on, run_read_only};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if let Err(error) = run(bytes, Bug::None) {
        panic!("{error}");
    }
    if let Err(error) = run_online(bytes, Bug::None) {
        panic!("with files on demand: {error}");
    }
    if let Err(error) = run_online_on(bytes, Bug::None, true) {
        panic!("with files on demand, ignoring capitals: {error}");
    }
    for online in [false, true] {
        if let Err(error) = run_read_only(bytes, Bug::None, online) {
            panic!("with a drive that takes no changes: {error}");
        }
    }
});

//! The loopback listener's request parser and the one of pasted addresses, fed any bytes: they
//! must never panic, and may accept only something carrying the expected `state`.

#![no_main]

use asya_drive_auth::fuzzing::{STATE, pasted_address, redirect_request};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|head: &[u8]| {
    if redirect_request(head) | pasted_address(head) {
        let text = String::from_utf8_lossy(head);
        assert!(text.contains(STATE) || text.contains('%') || text.contains('+'));
    }
});

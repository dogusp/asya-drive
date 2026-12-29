//! Every parser of a sign-in endpoint's answers (tokens, OAuth errors, device codes, ID tokens),
//! fed any bytes: none may panic, and no error may keep a secret that was sent.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|body: &[u8]| {
    asya_drive_auth::fuzzing::oauth_json(body);
});

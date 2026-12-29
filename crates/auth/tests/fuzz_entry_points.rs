//! The fuzz targets' entry points (`fuzz/`) under `proptest`, so `cargo test` exercises them too.

use asya_drive_auth::fuzzing::{PORT, STATE, oauth_json, pasted_address, redirect_request};
use proptest::prelude::*;

#[test]
fn the_redirect_parser_accepts_the_real_thing() {
    let head = format!("GET /?code=abc&state={STATE} HTTP/1.1\r\nHost: localhost:{PORT}");
    assert!(redirect_request(head.as_bytes()));
    assert!(!redirect_request(b"GET / HTTP/1.1\r\nHost: localhost:1"));
}

#[test]
fn the_pasted_address_parser_accepts_the_real_thing() {
    let address = format!("http://127.0.0.1:{PORT}/?code=abc&state={STATE}");
    assert!(pasted_address(address.as_bytes()));
    assert!(!pasted_address(b"http://127.0.0.1:1/?code=abc"));
}

proptest! {
    #[test]
    fn the_redirect_parser_never_panics(head in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = redirect_request(&head);
        let _ = pasted_address(&head);
    }

    /// Whatever stands around the parts of an address, only one with the `state` and this
    /// attempt's own host is taken.
    #[test]
    fn a_pasted_address_needs_its_state_and_host(
        before in "[ -~\u{e0}-\u{ff}]{0,12}",
        host in prop_oneof![Just("127.0.0.1:41234"), Just("evil.example:41234"), Just("127.0.0.1")],
        path in prop_oneof![Just("/".to_owned()), Just(String::new()), "[!-~]{0,6}"],
        state in prop_oneof![Just(STATE.to_owned()), "[a-z]{0,9}"],
        after in "[!-~]{0,12}",
    ) {
        let address = format!("{before}{host}{path}?code=c&state={state}{after}");
        if pasted_address(address.as_bytes()) {
            prop_assert!(host == "127.0.0.1:41234" && state == STATE, "{}", address);
        }
    }

    #[test]
    fn the_json_parsers_never_panic(body in proptest::collection::vec(any::<u8>(), 0..2048)) {
        oauth_json(&body);
    }

    #[test]
    fn the_json_parsers_never_panic_on_near_answers(
        keys in proptest::collection::vec(
            prop_oneof![
                "[a-z_]{1,20}",
                Just("error".to_owned()),
                Just("error_description".to_owned()),
                Just("access_token".to_owned()),
                Just("token_type".to_owned()),
                Just("expires_in".to_owned()),
                Just("id_token".to_owned()),
                Just("device_code".to_owned()),
                Just("user_code".to_owned()),
            ],
            0..8,
        ),
        values in proptest::collection::vec(prop_oneof![
            Just("null".to_owned()),
            Just("\"bearer\"".to_owned()),
            any::<i64>().prop_map(|n| n.to_string()),
            "[ -~]{0,40}".prop_map(|s| serde_json::to_string(&s).unwrap()),
            "[ -~]{0,9}".prop_map(|s| {
                serde_json::to_string(&format!("{s}FAKE/SECRET+0123456789{s}")).unwrap()
            }),
        ], 0..8),
    ) {
        let fields: Vec<String> = keys
            .iter()
            .zip(values.iter())
            .map(|(key, value)| format!("\"{key}\":{value}"))
            .collect();
        oauth_json(format!("{{{}}}", fields.join(",")).as_bytes());
    }
}

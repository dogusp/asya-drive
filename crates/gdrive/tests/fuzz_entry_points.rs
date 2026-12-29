//! The fuzz target's entry point (`fuzz/`) under `proptest`, so `cargo test` exercises it too.

use asya_drive_gdrive::fuzzing::{CLIENT_ID, drive_items, link_file, token_answer};
use asya_drive_gdrive::{ItemId, NativeKind, link_file_content};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use proptest::prelude::*;
use serde_json::{Value, json};

/// A value that is right, or nearly.
fn value() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        "[0-9]{0,20}".prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        prop_oneof![Just("A"), Just("ROOT"), Just("root"), Just("a/b"), Just("")]
            .prop_map(Value::from),
        prop_oneof![
            Just("application/vnd.google-apps.folder"),
            Just("application/vnd.google-apps.document"),
            Just("application/vnd.google-apps.shortcut"),
            Just("text/plain"),
        ]
        .prop_map(Value::from),
        Just(json!("900150983cd24fb0d6963f7d28e17f72")),
        proptest::collection::vec("[ABa/]{0,2}", 0..4).prop_map(Value::from),
    ]
}

fn item() -> impl Strategy<Value = Value> {
    let keys = prop_oneof![
        Just("name"),
        Just("mimeType"),
        Just("parents"),
        Just("size"),
        Just("md5Checksum"),
        Just("version"),
        Just("headRevisionId"),
        Just("modifiedTime"),
        Just("trashed"),
        Just("driveId"),
        Just("shortcutDetails"),
        Just("capabilities"),
    ];
    let id = prop_oneof![4 => "[AB]", 1 => Just("ROOT".to_owned()), 1 => any::<String>()];
    (id, proptest::collection::btree_map(keys, value(), 0..10)).prop_map(|(id, fields)| {
        let mut item = json!({ "id": id, "name": "n", "parents": ["P"] });
        for (key, value) in fields {
            item[key] = value;
        }
        item
    })
}

proptest! {
    #[test]
    fn any_bytes_are_read_or_refused(body in proptest::collection::vec(any::<u8>(), 0..1024)) {
        drive_items(&body);
        token_answer(&body);
        link_file(&body);
    }

    #[test]
    fn a_damaged_link_file_is_read_or_refused(
        name in ".{0,20}",
        at in any::<prop::sample::Index>(),
        by in any::<u8>(),
        is_cut in any::<bool>(),
    ) {
        let id = ItemId::new("1AbC-_x").unwrap();
        let mut page = link_file_content(NativeKind::Document, &id, &name).into_bytes();
        let at = at.index(page.len());
        page[at] = by;
        if is_cut {
            page.truncate(at);
        }
        link_file(&page);
    }

    #[test]
    fn token_answers_are_read_or_refused(
        lifetime in value(),
        scope in prop_oneof![
            Just("openid https://www.googleapis.com/auth/drive".to_owned()),
            any::<String>(),
        ],
        subject in value(),
        audience in prop_oneof![3 => Just(json!(CLIENT_ID)), 1 => value()],
        email in value(),
    ) {
        let claims = json!({
            "iss": "accounts.google.com", "aud": audience, "sub": subject, "email": email,
        });
        let answer = json!({
            "access_token": "a",
            "expires_in": 3599,
            "scope": scope,
            "token_type": "Bearer",
            "id_token": format!("e30.{}.x", URL_SAFE_NO_PAD.encode(claims.to_string())),
            "refresh_token_expires_in": lifetime,
        });
        token_answer(answer.to_string().as_bytes());
    }

    #[test]
    fn items_keep_their_rules(items in proptest::collection::vec(item(), 0..6), next in value()) {
        let list = json!({ "files": items, "nextPageToken": next });
        drive_items(list.to_string().as_bytes());
        let changes: Vec<_> = (items.iter())
            .map(|item| json!({ "fileId": item["id"], "file": item, "removed": false }))
            .collect();
        let changes = json!({ "changes": changes, "newStartPageToken": "7" });
        drive_items(changes.to_string().as_bytes());
        for item in items {
            drive_items(item.to_string().as_bytes());
        }
    }

    #[test]
    fn headers_and_cursors_are_read_or_refused(
        text in "(bytes[ =]|list:|changes:)?[0-9*:/-]{0,30}",
    ) {
        drive_items(text.as_bytes());
    }
}

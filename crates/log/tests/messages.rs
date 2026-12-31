//! The rule for callers (the crate's documentation): a message is a fixed sentence, and what comes from
//! outside is in fields. "Save diagnostics" relies on it: it shows the messages, and leaves out the fields
//! it does not know (DESIGN §9.5).

#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// The sources of the programs and their crates, without their tests.
fn sources(folder: &Path, found: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|end| end == "rs") && !name.ends_with("tests.rs") {
            let text = fs::read_to_string(&path).unwrap();
            // The unit tests are the last part of a file.
            let code = text.split("\nmod tests {").next().unwrap();
            let lines = code
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"));
            let code: Vec<&str> = lines.collect();
            found.push((path.display().to_string(), code.join("\n")));
        }
    }
}

/// The macros that log.
const LOGGING: [&str; 6] = ["trace!", "debug!", "info!", "warn!", "error!", "event!"];

/// What each logging macro in `code` has between its brackets, of whatever kind they are, with its name.
fn logged(code: &str) -> Vec<(&'static str, &str)> {
    let mut found = Vec::new();
    for name in LOGGING {
        for (at, _) in code.match_indices(name) {
            let part_of_a_name = code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            let body = code[at + name.len()..].trim_start();
            if part_of_a_name || !body.starts_with(['(', '[', '{']) {
                continue;
            }
            let end = pieces(body)
                .find(|(_, c, depth)| *depth == 0 && matches!(*c, ')' | ']' | '}'))
                .map(|(at, ..)| at);
            found.push((name, &body[1..end.unwrap()]));
        }
    }
    found
}

/// The characters of `code` outside of texts and character literals, with where they are and how many
/// brackets are open after them.
fn pieces(code: &str) -> impl Iterator<Item = (usize, char, usize)> {
    let mut depth = 0_usize;
    // Up to here it was looked at.
    let mut skipped = 0;
    code.char_indices().filter_map(move |(at, c)| {
        if at < skipped {
            return None;
        }
        match c {
            '"' => {
                skipped = at + 1 + text_end(&code[at + 1..]) + 1;
                return None;
            }
            '\'' => {
                // A lifetime has no second quotation mark after one character.
                let mut rest = code[at + 1..].chars();
                let first = rest.next()?;
                if first == '\\' {
                    let escaped = rest.next()?;
                    let after = at + 2 + escaped.len_utf8();
                    skipped = after + code[after..].find('\'')? + 1;
                    return None;
                }
                if rest.next() == Some('\'') {
                    skipped = at + 1 + first.len_utf8() + 1;
                    return None;
                }
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        Some((at, c, depth))
    })
}

/// Where a text that began before `rest` ends: at its quotation mark.
fn text_end(rest: &str) -> usize {
    let mut escaped = false;
    let end = rest.find(|c: char| {
        let ends = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        ends
    });
    end.unwrap()
}

/// The arguments of a macro, one by one.
fn split(arguments: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut from = 0;
    for (at, c, depth) in pieces(arguments) {
        if c == ',' && depth == 0 {
            parts.push(arguments[from..at].trim());
            from = at + 1;
        }
    }
    parts.push(arguments[from..].trim());
    parts.retain(|part| !part.is_empty());
    parts
}

/// The name and the value of a field, in one line; `None` for the message.
fn field(argument: &str) -> Option<(String, String)> {
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let is_name = |name: &str| {
        let is_part = |c: char| c.is_alphanumeric() || "_.#".contains(c);
        !name.is_empty() && name.chars().all(is_part)
    };
    if let Some((name, value)) = argument.split_once('=') {
        // `"name" = value` is allowed too.
        let name = name.trim();
        let quoted = name
            .strip_prefix('"')
            .and_then(|name| name.strip_suffix('"'));
        let name = quoted.unwrap_or(name);
        if is_name(name) {
            return Some((name.trim_start_matches("r#").to_owned(), one_line(value)));
        }
    }
    let name = argument.trim_start_matches(['?', '%']);
    is_name(name).then(|| (name.trim_start_matches("r#").to_owned(), one_line(argument)))
}

/// The message among the arguments of a macro: its last text that is not a field's value.
fn message(arguments: &str) -> Option<&str> {
    split(arguments)
        .into_iter()
        .rfind(|argument| argument.starts_with('"') && field(argument).is_none())
        .and_then(|text| text.strip_prefix('"')?.strip_suffix('"'))
}

/// What `message` puts in: the names between its braces.
fn put_in(message: &str) -> Vec<String> {
    let message = message.replace("{{", "").replace("}}", "");
    let parts = message.split('{').skip(1);
    parts
        .map(|part| {
            let inside = part.split('}').next().unwrap();
            inside.split(':').next().unwrap().to_owned()
        })
        .collect()
}

/// The repository.
fn root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap()
}

/// The sources that are looked at: their paths in the repository, and their code.
fn all_sources() -> Vec<(String, String)> {
    let root = root();
    let mut files = Vec::new();
    for entry in fs::read_dir(root.join("crates")).unwrap() {
        let folder = entry.unwrap().path().join("src");
        if folder.is_dir() {
            sources(&folder, &mut files);
        }
    }
    sources(&root.join("daemon/src"), &mut files);
    for (path, _) in &mut files {
        let inside = Path::new(path.as_str()).strip_prefix(&root).unwrap();
        // As the list has them, on every system.
        *path = inside.to_str().unwrap().replace('\\', "/");
    }
    files
}

#[test]
fn messages_hold_nothing_but_constants() {
    let mut seen = 0;
    for (path, code) in &all_sources() {
        for (name, arguments) in logged(code) {
            seen += 1;
            // Its level is not in its name, and its fields may stand in brackets of their own.
            assert_ne!(name, "event!", "{path}: use the macro of the level");
            assert!(
                !arguments.trim_start().starts_with('{'),
                "{path}: {arguments}"
            );
            let Some(message) = message(arguments) else {
                panic!("{path}: no message in {arguments:?}");
            };
            for name in put_in(message) {
                assert!(
                    !name.is_empty() && name.chars().all(|c| c.is_ascii_uppercase() || c == '_'),
                    "{path}: {name:?} belongs in a field of {message:?}"
                );
            }
        }
    }
    // The scan sees them at all.
    assert!(seen > 150, "{seen}");
}

/// The fields a report shows without the names, as long as their value looks like one word: `WORDS` of
/// `crates/core/src/diagnostics/log.rs`.
fn words() -> Vec<String> {
    let path = root().join("crates/core/src/diagnostics/log.rs");
    let source = fs::read_to_string(path).unwrap();
    let (_, list) = source.split_once("\nconst WORDS: &[&str] = &[").unwrap();
    let (list, _) = list.split_once("];").unwrap();
    let words: Vec<String> = list
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect();
    assert!(words.iter().any(|word| word == "reason"), "{words:?}");
    words
}

/// Each value a report shows by default although it is text: the file, the field, and what is logged as it.
/// **A new one is added here only when it can never be a name of the user's**, of a file, a folder, an account
/// or a computer: a variant of ours, a fixed text, a code of a provider. One word would be shown. Any other
/// belongs in a field that is not in `WORDS`, such as `error`.
const SHOWN: &[(&str, &str, &str)] = &[
    ("crates/core/src/account.rs", "code", "error.code()"),
    ("crates/core/src/account.rs", "reason", "?reason"),
    ("crates/core/src/env.rs", "reason", "%not_opened"),
    ("crates/core/src/env.rs", "reason", "%refused"),
    ("crates/core/src/feed.rs", "problem", "?problem"),
    ("crates/core/src/lib.rs", "how", "?how"),
    ("crates/core/src/life/network.rs", "metered", "?now.metered"),
    ("crates/core/src/new_version.rs", "result", "?ended.result"),
    ("crates/core/src/provider/drive.rs", "reason", "%reason"),
    ("crates/core/src/signin.rs", "code", "%error.code"),
    ("crates/core/src/signout.rs", "result", "?outcome.result"),
    ("crates/core/src/syncing/calls.rs", "choice", "?choice"),
    ("crates/core/src/tree.rs", "reason", "%reason"),
    ("crates/core/src/tree.rs", "what", "?what"),
    ("crates/desktop/src/linux/browser.rs", "reason", "%failure"),
    ("crates/desktop/src/linux/browser.rs", "reason", "%portal"),
    ("crates/desktop/src/board.rs", "reason", "%reason"),
    (
        "crates/desktop/src/linux/notifications.rs",
        "reason",
        "%reason",
    ),
    ("crates/desktop/src/linux/sleep.rs", "reason", "%reason"),
    ("crates/desktop/src/linux/tray/mod.rs", "reason", "%reason"),
    ("crates/engine/src/engine.rs", "halt", "?halt"),
    ("crates/engine/src/engine.rs", "mode", "?mode"),
    ("crates/engine/src/engine.rs", "pause", "?pause"),
    ("crates/engine/src/engine.rs", "reason", "%reason"),
    ("crates/engine/src/execute.rs", "what", "what"),
    ("crates/engine/src/journal.rs", "reason", "reason"),
    ("crates/engine/src/journal.rs", "table", "table"),
    ("crates/engine/src/trash.rs", "what", "what"),
    ("crates/engine/src/under_way.rs", "what", "what"),
    ("crates/engine/src/worker.rs", "what", "what"),
    ("crates/gdrive/src/my_drive.rs", "reason", "?reason"),
    ("crates/ipc/src/server.rs", "reason", "%reason"),
    ("crates/log/src/lib.rs", "problem", "%problem"),
    (
        "crates/onedrive/src/item.rs",
        "code",
        "details.code.as_str()",
    ),
    ("crates/onedrive/src/items.rs", "reason", "reason"),
    ("crates/onedrive/src/items.rs", "reason", "reason.as_str()"),
    ("crates/onedrive/src/listing.rs", "code", "code"),
    ("crates/onedrive/src/listing.rs", "kind", "?kind"),
    ("crates/onedrive/src/session.rs", "code", "error.code()"),
    ("crates/state/src/delta.rs", "failure", "?failure"),
    ("crates/state/src/delta.rs", "step", "?step"),
    ("crates/state/src/store.rs", "event", "?event"),
    ("crates/state/src/store.rs", "mode", "%mode"),
    ("crates/state/src/store.rs", "reason", "%reason"),
    ("crates/engine/src/one_drive.rs", "code", "?error.code()"),
    ("crates/engine/src/worker.rs", "halt", "?halt"),
    ("crates/watch/src/watcher.rs", "reason", "%stopped"),
    (
        "crates/watch/src/linux/worker.rs",
        "setting",
        "kind.setting()",
    ),
    ("daemon/src/service.rs", "reason", "?reason"),
];

#[test]
fn every_word_a_report_shows_was_looked_at() {
    let words = words();
    let mut found = BTreeSet::new();
    for (path, code) in &all_sources() {
        for (name, arguments) in logged(code) {
            // A report has no lines below `info`.
            if matches!(name, "trace!" | "debug!") {
                continue;
            }
            for (field, value) in split(arguments).into_iter().filter_map(field) {
                if words.contains(&field) {
                    found.insert((path.clone(), field, value));
                }
            }
        }
    }
    let list = SHOWN.iter();
    let listed: BTreeSet<_> = list
        .map(|(path, field, value)| ((*path).to_owned(), (*field).to_owned(), (*value).to_owned()))
        .collect();
    let new: Vec<_> = found.difference(&listed).collect();
    assert!(new.is_empty(), "read the comment of `SHOWN`: {new:#?}");
    let gone: Vec<_> = listed.difference(&found).collect();
    assert!(gone.is_empty(), "no longer in the code: {gone:#?}");
}

#[test]
fn the_scan_finds_a_name_in_a_message() {
    let code = "warn!(error = %chain(&error), why = \"a, b\", \"cannot (now) read {name:?}\");";
    let [(_, arguments)] = logged(code)[..] else {
        panic!("{:?}", logged(code));
    };
    assert_eq!(message(arguments), Some("cannot (now) read {name:?}"));
    assert_eq!(
        put_in("cannot read {name:?}, {} and {{this}}"),
        ["name", ""]
    );
    assert_eq!(put_in("serving as {BUS_NAME}"), ["BUS_NAME"]);
}

/// Whatever brackets a macro has, and whatever stands in its texts and characters.
#[test]
fn the_scan_finds_every_kind_of_call() {
    let code = r#"
        tracing::info!["a ] b {x}"];
        warn! { reason = text.trim_matches('"'), "said \" {y}" }
        error!(what = find(&all, ')', '\''), item = &'a one[(1, 2).0], "z");
        my_info!("not ours"); info != 3; event!(Level::INFO, "w");
    "#;
    let found = logged(code);
    let names: Vec<&str> = found.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, ["info!", "warn!", "error!", "event!"]);
    let messages: Vec<_> = found
        .iter()
        .map(|(_, body)| message(body).unwrap())
        .collect();
    assert_eq!(messages, ["a ] b {x}", r#"said \" {y}"#, "z", "w"]);
}

#[test]
fn the_scan_finds_the_fields_and_what_is_logged_as_them() {
    let arguments = r#"target: "a", %reason, ?what, code, how = ?one(
            a, b), "kind" = x == y, self.state, r#type = 1, "a = b""#;
    let fields = split(arguments).into_iter().filter_map(field);
    let fields: Vec<(String, String)> = fields.collect();
    let expected = [
        ("reason", "%reason"),
        ("what", "?what"),
        ("code", "code"),
        ("how", "?one( a, b)"),
        ("kind", "x == y"),
        ("self.state", "self.state"),
        ("type", "1"),
    ];
    assert_eq!(
        fields,
        expected.map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
}

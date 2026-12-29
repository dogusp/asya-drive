//! The log lines of a report. A line is put together anew from its parts: its message, which is a fixed
//! sentence, and of its fields those listed here. Any other is only named, so a field that is added to a
//! line some day is left out until somebody decided about it.
//!
//! The time of a line is how long before the newest one it was logged, with the names too: a problem shows
//! in what happened how long after what, and the hours at which somebody was at the computer are nobody's
//! business.

use std::{collections::HashMap, fmt::Write as _, sync::Arc, time::SystemTime};

use asya_drive_log::{Entry, Value, escape};

use super::{TEXT_MAX, clean::Private, is_word};

/// The fields with numbers, and with yes or no, that say nothing of anybody.
const COUNTS: &[&str] = &[
    "accounts",
    "asked",
    "attempt",
    "complete",
    "completed",
    "current",
    "deleted",
    "described",
    "failures",
    "files",
    "folders",
    "found",
    "give_up",
    "gone",
    "items",
    "last",
    "length",
    "on",
    "outdated",
    "paused",
    "present",
    "prompts",
    "questions",
    "queued_deletions",
    "received",
    "refused",
    "served",
    "stalls",
    "status",
    "unusable",
    "wait_ms",
];

/// The fields that name one of a few things Asya Drive or a provider knows. They are shown while they
/// have the shape of such a name.
const WORDS: &[&str] = &[
    "choice", "code", "event", "failure", "halt", "how", "kind", "metered", "mode", "pause",
    "problem", "reason", "result", "setting", "state", "step", "table", "there", "what",
];

/// The fields that may name files, folders and accounts: shown with the names only.
const NAMES: &[&str] = &[
    "code", "details", "error", "file", "path", "problem", "reason", "what", "why",
];

/// The first line: what the times mean.
const TIMES: &str = "Times are hours:minutes:seconds before the newest line.\n";

/// The accounts by their ids, as the rest of the report numbers them.
pub(super) type Numbers = HashMap<String, usize>;

/// The newest of `entries` that fit, the oldest first.
pub(super) fn text(
    entries: &[Arc<Entry>],
    accounts: &Numbers,
    private: &Private,
    names: bool,
) -> String {
    let Some(newest) = entries.last().map(|entry| entry.time) else {
        return "No lines were kept.\n".to_owned();
    };
    let mut lines = Vec::new();
    let mut left = TEXT_MAX;
    for entry in entries.iter().rev() {
        let line = line(entry, newest, accounts, private, names);
        if line.len() > left {
            break;
        }
        left -= line.len();
        lines.push(line);
    }
    let older = entries.len() - lines.len();
    let mut text = TIMES.to_owned();
    if older > 0 {
        // Writing to a `String` cannot fail.
        let _ = writeln!(text, "{older} older lines are left out.");
    }
    text.extend(lines.into_iter().rev());
    text
}

/// How long before `newest` a line of `time` was logged: `-0:01:02.345`. With a `+` it says a later time,
/// which happens when the clock was set back.
fn before(newest: SystemTime, time: SystemTime) -> String {
    let (sign, apart) = match newest.duration_since(time) {
        Ok(before) => ('-', before),
        Err(later) => ('+', later.duration()),
    };
    let seconds = apart.as_secs();
    format!(
        "{sign}{}:{:02}:{:02}.{:03}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        apart.subsec_millis()
    )
}

/// One line, with its end.
fn line(
    entry: &Entry,
    newest: SystemTime,
    accounts: &Numbers,
    private: &Private,
    names: bool,
) -> String {
    let mut line = format!(
        "{} {:>5} {}:",
        before(newest, entry.time),
        entry.level(),
        entry.metadata.target()
    );
    let mut left_out = Vec::new();
    if entry.is_ours() {
        line.push(' ');
        line.push_str(&escape(&private.clean(&entry.message)));
        for (name, value) in &entry.fields {
            match shown(name, value, accounts, private, names) {
                Some(value) => {
                    let _ = write!(line, " {name}=\"{}\"", escape(&value));
                }
                None => left_out.push(*name),
            }
        }
    } else {
        // What the libraries write follows no rule of ours.
        left_out.push("message");
    }
    if !left_out.is_empty() {
        let _ = write!(line, " [left out: {}]", left_out.join(", "));
    }
    line.push('\n');
    line
}

/// The value of field `name` as a report may show it.
fn shown(
    name: &str,
    value: &Value,
    accounts: &Numbers,
    private: &Private,
    names: bool,
) -> Option<String> {
    match value {
        Value::Number(number) => COUNTS.contains(&name).then(|| number.clone()),
        Value::Flag(flag) => (COUNTS.contains(&name) || WORDS.contains(&name))
            .then(|| if *flag { "yes" } else { "no" }.to_owned()),
        Value::Text(id) if name == "account" => Some(
            accounts
                .get(id)
                .map_or_else(|| "another".to_owned(), ToString::to_string),
        ),
        Value::Text(text) => {
            let is_word = WORDS.contains(&name) && is_word(text) && private.clean(text) == *text;
            if is_word {
                Some(text.clone())
            } else {
                (names && NAMES.contains(&name)).then(|| private.clean(text))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, time::Duration};

    use asya_drive_log::Recent;

    use super::*;

    const ACCOUNT: &str = "0123456789abcdef0123456789abcdef";

    fn rendered(names: bool, log: impl FnOnce()) -> String {
        let accounts = Numbers::from([(ACCOUNT.to_owned(), 2)]);
        let private = Private::new(Path::new("/home/anna"), "annas-laptop", "annas-laptop");
        text(&Recent::of(log), &accounts, &private, names)
    }

    fn logged() {
        tracing::info!(
            target: "asya_drive_core::test",
            account = %ACCOUNT,
            files = 3_u64,
            paused = true,
            reason = ?Some(1),
            inode = 77_u64,
            item = "SECRET!1",
            error = %"cannot read /home/anna/Budget.xlsx",
            "a sentence"
        );
    }

    #[test]
    fn a_line_shows_what_is_listed_and_names_the_rest() {
        let text = rendered(false, logged);
        assert!(
            text.ends_with(
                " INFO asya_drive_core::test: a sentence account=\"2\" files=\"3\" \
                 paused=\"yes\" reason=\"Some(1)\" [left out: inode, item, error]\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn with_the_names_texts_come_too_and_ids_do_not() {
        let text = rendered(true, logged);
        assert!(
            text.ends_with(
                " reason=\"Some(1)\" error=\"cannot read ~/Budget.xlsx\" [left out: inode, item]\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn a_name_in_the_place_of_a_word_is_left_out() {
        let text = rendered(false, || {
            for reason in ["Budget.xlsx", "Anna Example", "a/b", "0123456789abcdef", ""] {
                tracing::info!(target: "asya_drive_test", reason, account = "x", "said");
            }
        });
        for line in text.lines().skip(1) {
            assert!(
                line.ends_with(" said account=\"another\" [left out: reason]"),
                "{line}"
            );
        }
        assert_eq!(text.lines().count(), 6);
    }

    #[test]
    fn a_time_is_how_long_before_the_newest_line_it_was() {
        let newest = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        for (ago, said) in [
            (Duration::ZERO, "-0:00:00.000"),
            (Duration::from_millis(62_345), "-0:01:02.345"),
            (Duration::from_secs(100 * 3600 + 59), "-100:00:59.000"),
        ] {
            assert_eq!(before(newest, newest - ago), said);
        }
        // The clock was set back.
        let later = newest + Duration::from_secs(3);
        assert_eq!(before(newest, later), "+0:00:03.000");
    }

    /// Neither with the names nor without does the log say when it was.
    #[test]
    fn no_line_says_what_time_it_was() {
        for names in [false, true] {
            let text = rendered(names, || {
                logged();
                std::thread::sleep(Duration::from_millis(20));
                logged();
            });
            let lines: Vec<&str> = text.lines().collect();
            let [times, first, last] = lines[..] else {
                panic!("{text}");
            };
            assert_eq!(format!("{times}\n"), TIMES);
            assert!(
                first.starts_with("-0:0") && !first.starts_with("-0:00:00.00"),
                "{first}"
            );
            assert!(
                last.starts_with("-0:00:00.000  INFO asya_drive_core::test: "),
                "{last}"
            );
        }
    }

    #[test]
    fn libraries_are_only_named() {
        for names in [false, true] {
            let text = rendered(names, || {
                tracing::warn!(target: "zbus::connection", status = 1, "lost Budget.xlsx");
            });
            assert!(
                text.ends_with(" WARN zbus::connection: [left out: message]\n"),
                "{text}"
            );
        }
    }

    #[test]
    fn the_newest_lines_that_fit_are_shown() {
        let word = "word ".repeat(50);
        let lines = asya_drive_log::KEPT_LINES;
        let text = rendered(true, || {
            for n in 0..lines {
                tracing::info!(target: "asya_drive_test", files = n, error = %word, "said");
            }
        });
        assert!(text.len() < TEXT_MAX + 100, "{}", text.len());
        let shown = text.lines().count() - 2;
        let first = format!("{} older lines are left out.", lines - shown);
        assert_eq!(text.lines().nth(1), Some(first.as_str()));
        let last = text.lines().next_back().unwrap();
        assert!(last.contains(&format!("files=\"{}\"", lines - 1)), "{last}");
        assert_eq!(rendered(false, || ()), "No lines were kept.\n");
    }
}
